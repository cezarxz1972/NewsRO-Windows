//! The company's proxy, found the way Windows programs find it: automatic detection (WPAD), then
//! the setup script (PAC), then the fixed address. reqwest reads only the last, once.
//!
//! A laptop changes networks while NewsRO stays open, so an answer is asked again after a few
//! minutes, and at once when a connection fails. On networks without a proxy this costs one
//! detection, waited for at most [`PATIENCE`].

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long an answer is good for, and one given while the script could not be read.
const ANSWER_TTL: Duration = Duration::from_secs(5 * 60);
const FAILURE_TTL: Duration = Duration::from_secs(60);
const DETECTION_TTL: Duration = Duration::from_secs(30 * 60);
/// The first request goes without a proxy rather than wait longer for the detection.
const PATIENCE: Duration = Duration::from_millis(1500);
/// A failed connection says nothing about an answer newer than this.
const JUST_ASKED: Duration = Duration::from_secs(30);

/// The proxy settings of the account, as Windows keeps them.
#[derive(Debug, Clone, Default)]
struct Settings {
    detect: bool,
    script: Option<String>,
    fixed: Option<String>,
    bypass: Option<String>,
}

/// What only Windows can answer.
trait System: Send + Sync + 'static {
    fn settings(&self) -> Settings;
    /// The address of the script that the network announces.
    fn detect(&self) -> Option<String>;
    /// The script's answer for an address: a list of proxies, empty for none; None when the script
    /// could not be read.
    fn run(&self, script: &str, address: &str) -> Option<String>;
}

struct Answer {
    proxy: Option<url::Url>,
    asked: Instant,
    ttl: Duration,
}

#[derive(Default)]
struct State {
    answers: HashMap<String, Answer>,
    detected: Option<(Instant, Option<String>)>,
    detecting: bool,
}

struct Proxies<S> {
    system: S,
    state: Mutex<State>,
    detection_ended: Condvar,
}

impl<S: System> Proxies<S> {
    fn new(system: S) -> Arc<Proxies<S>> {
        Arc::new(Proxies { system, state: Mutex::default(), detection_ended: Condvar::new() })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The proxy for a site, given as `https://host`. May wait for Windows.
    fn proxy_for(self: &Arc<Self>, site: &str) -> Option<url::Url> {
        if let Some(known) = self.state().answers.get(site).filter(|a| a.asked.elapsed() < a.ttl) {
            return known.proxy.clone();
        }
        let asked = Instant::now();
        let settings = self.system.settings();
        let detected = if settings.detect { self.detected() } else { None };
        let mut ttl = ANSWER_TTL;
        let mut list = None;
        for script in [detected, settings.script].into_iter().flatten() {
            list = self.system.run(&script, &format!("{site}/"));
            if list.is_some() {
                break;
            }
            ttl = FAILURE_TTL;
        }
        let proxy = match list {
            Some(list) => first_proxy(&list, site),
            None if settings.bypass.is_some_and(|b| is_bypassed(site, &b)) => None,
            None => settings.fixed.and_then(|list| first_proxy(&list, site)),
        };
        self.state().answers.insert(site.to_string(), Answer { proxy: proxy.clone(), asked, ttl });
        proxy
    }

    /// One detection at a time, on its own thread: without a WPAD server it may take seconds.
    fn detected(self: &Arc<Self>) -> Option<String> {
        let mut state = self.state();
        let is_known = state.detected.as_ref().is_some_and(|(at, _)| at.elapsed() < DETECTION_TTL);
        if !is_known && !state.detecting {
            state.detecting = true;
            let this = self.clone();
            std::thread::spawn(move || {
                let found = this.system.detect();
                let mut state = this.state();
                if found.is_some() {
                    // Answers given meanwhile did not know about it.
                    state.answers.clear();
                }
                state.detected = Some((Instant::now(), found));
                state.detecting = false;
                this.detection_ended.notify_all();
            });
        }
        if !is_known {
            state = self.detection_ended.wait_timeout_while(state, PATIENCE, |s| s.detecting).unwrap_or_else(|e| e.into_inner()).0;
        }
        state.detected.as_ref().and_then(|(_, found)| found.clone())
    }

    /// After a failed connection: whether anything was forgotten, so that a second try may differ.
    fn forget(&self) -> bool {
        let mut state = self.state();
        let before = state.answers.len();
        state.answers.retain(|_, a| a.asked.elapsed() < JUST_ASKED);
        if state.detected.as_ref().is_some_and(|(at, _)| at.elapsed() >= JUST_ASKED) {
            state.detected = None;
        }
        state.answers.len() < before
    }
}

/// The first usable proxy of `a:8080;b:8080` or `http=a:80;https=b:443`, for this site.
fn first_proxy(list: &str, site: &str) -> Option<url::Url> {
    let scheme = site.split("://").next().unwrap_or_default();
    let first = list.split([';', ' ']).map(str::trim).filter(|s| !s.is_empty()).find_map(|entry| match entry.split_once('=') {
        Some((only, address)) => only.trim().eq_ignore_ascii_case(scheme).then_some(address.trim()),
        None => Some(entry),
    })?;
    if first.eq_ignore_ascii_case("direct") {
        return None;
    }
    let text = if first.contains("://") { first.to_string() } else { format!("http://{first}") };
    url::Url::parse(&text).ok()
}

/// Whether the settings say to reach this site without the proxy: `*.firma.ro;10.*;<local>`.
fn is_bypassed(site: &str, list: &str) -> bool {
    let host = site.split("://").last().unwrap_or(site).to_lowercase();
    list.split([';', ' ', '\t', '\n']).map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).any(|pattern| {
        let pattern = pattern.split("://").last().unwrap_or_default();
        if pattern == "<local>" { !host.contains('.') } else { matches(pattern, &host) }
    })
}

/// `*` stands for anything.
fn matches(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((start, rest)) => {
            let Some(after) = text.strip_prefix(start) else { return false };
            rest.is_empty() || after.char_indices().any(|(i, _)| matches(rest, &after[i..]))
        }
    }
}

#[cfg(windows)]
pub use windows::{forget, proxy};

#[cfg(windows)]
mod windows {
    use std::ptr::null;
    use std::sync::{Arc, OnceLock};

    use windows_sys::Win32::Foundation::{GetLastError, GlobalFree};
    use windows_sys::Win32::Networking::WinHttp::*;

    use super::{Proxies, Settings, System};

    static PROXIES: OnceLock<Arc<Proxies<Windows>>> = OnceLock::new();

    /// The proxy rule for every request, or None when the environment names a proxy (which reqwest
    /// then reads by itself).
    pub fn proxy() -> Option<reqwest::Proxy> {
        if ["HTTPS_PROXY", "ALL_PROXY"].iter().any(|name| std::env::var_os(name).is_some()) {
            return None;
        }
        // SAFETY: no name or bypass list is passed; the session lives as long as the program.
        let session = unsafe { WinHttpOpen(null(), WINHTTP_ACCESS_TYPE_NO_PROXY, null(), null(), 0) };
        if session.is_null() {
            return None;
        }
        // A script on a server of another network must not hold a request for long.
        // SAFETY: the session was opened above.
        unsafe { WinHttpSetTimeouts(session, 3000, 3000, 3000, 3000) };
        let proxies = PROXIES.get_or_init(|| Proxies::new(Windows(session as usize)));
        Some(reqwest::Proxy::custom(move |target| {
            let site = format!("{}://{}", target.scheme(), target.host_str()?);
            let ask = || proxies.proxy_for(&site);
            // Windows may take a while: other work of this thread moves to the next one.
            match tokio::runtime::Handle::try_current().map(|h| h.runtime_flavor()) {
                Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(ask),
                _ => ask(),
            }
        }))
    }

    /// A connection failed: the network may be another one now. True when trying again makes sense.
    pub fn forget() -> bool {
        PROXIES.get().is_some_and(|p| p.forget())
    }

    /// The WinHTTP session, kept as a number so that every thread may use it.
    struct Windows(usize);

    /// Copies and frees a string that WinHTTP allocated.
    ///
    /// # Safety
    /// `p` must be null or a NUL-terminated string from WinHTTP that nobody else frees.
    unsafe fn take(p: *mut u16) -> Option<String> {
        if p.is_null() {
            return None;
        }
        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        GlobalFree(p.cast());
        (!text.trim().is_empty()).then_some(text)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    impl System for Windows {
        fn settings(&self) -> Settings {
            // SAFETY: the struct is plain data; WinHTTP fills it and hands over the strings.
            unsafe {
                let mut config: WINHTTP_CURRENT_USER_IE_PROXY_CONFIG = std::mem::zeroed();
                if WinHttpGetIEProxyConfigForCurrentUser(&mut config) == 0 {
                    return Settings::default();
                }
                Settings {
                    detect: config.fAutoDetect != 0,
                    script: take(config.lpszAutoConfigUrl),
                    fixed: take(config.lpszProxy),
                    bypass: take(config.lpszProxyBypass),
                }
            }
        }

        fn detect(&self) -> Option<String> {
            let mut address = std::ptr::null_mut();
            // SAFETY: WinHTTP writes one string pointer, freed by `take`.
            unsafe {
                if WinHttpDetectAutoProxyConfigUrl(WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A, &mut address) == 0 {
                    return None;
                }
                take(address)
            }
        }

        fn run(&self, script: &str, address: &str) -> Option<String> {
            let (script, address) = (wide(script), wide(address));
            // First without the account's sign-in, as Microsoft asks: that answer is shared.
            for sign_in in [0, 1] {
                // SAFETY: every pointer refers to a buffer that outlives the call; results are freed by `take`.
                unsafe {
                    let mut options: WINHTTP_AUTOPROXY_OPTIONS = std::mem::zeroed();
                    options.dwFlags = WINHTTP_AUTOPROXY_CONFIG_URL;
                    options.lpszAutoConfigUrl = script.as_ptr();
                    options.fAutoLogonIfChallenged = sign_in;
                    let mut info: WINHTTP_PROXY_INFO = std::mem::zeroed();
                    if WinHttpGetProxyForUrl(self.0 as *mut _, address.as_ptr(), &mut options, &mut info) != 0 {
                        take(info.lpszProxyBypass);
                        let list = take(info.lpszProxy);
                        return Some(list.filter(|_| info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY).unwrap_or_default());
                    }
                    if GetLastError() != ERROR_WINHTTP_LOGIN_FAILURE {
                        return None;
                    }
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Fake {
        settings: Settings,
        announced: Mutex<Option<String>>,
        detection: Duration,
        detections: AtomicUsize,
        /// Script address → its answer; a missing one cannot be read.
        scripts: Mutex<HashMap<&'static str, &'static str>>,
        runs: AtomicUsize,
    }

    impl System for Fake {
        fn settings(&self) -> Settings {
            self.settings.clone()
        }
        fn detect(&self) -> Option<String> {
            self.detections.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.detection);
            self.announced.lock().unwrap().clone()
        }
        fn run(&self, script: &str, _: &str) -> Option<String> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            self.scripts.lock().unwrap().get(script).map(|s| s.to_string())
        }
    }

    const SITE: &str = "https://www.digi24.ro";

    fn shown(proxy: Option<url::Url>) -> String {
        proxy.map_or("direct".into(), |u| u.to_string())
    }

    #[test]
    fn lists_are_read_as_windows_writes_them() {
        let first = |list: &str| shown(first_proxy(list, SITE));
        assert_eq!(first("proxy.firma.ro:8080;rezerva:8080"), "http://proxy.firma.ro:8080/");
        assert_eq!(first("http=a:80;https=b:8443"), "http://b:8443/");
        assert_eq!(first("http=a:80"), "direct", "that proxy is for other addresses");
        assert_eq!(first("DIRECT"), "direct");
        assert_eq!(first(""), "direct");
        assert_eq!(shown(first_proxy("http=a:81;https=b:8443", "http://feed.ro")), "http://a:81/");
    }

    #[test]
    fn exceptions_go_without_the_proxy() {
        let is = |site: &str| is_bypassed(site, "*.firma.ro; 10.*;intranet <local>");
        assert!(is("https://stiri.firma.ro") && is("http://10.1.2.3") && is("http://intranet") && is("http://altceva"));
        assert!(!is("https://firma.ro") && !is(SITE) && !is("http://110.1.2.3"));
    }

    #[test]
    fn detection_comes_before_the_script_and_the_script_before_the_fixed_address() {
        let settings = Settings { detect: true, script: Some("http://s/pac".into()), fixed: Some("fix:1".into()), bypass: Some("*.digi24.ro".into()) };
        let with = |announced: Option<&str>, scripts: &[(&'static str, &'static str)]| {
            let fake = Fake { settings: settings.clone(), announced: Mutex::new(announced.map(Into::into)), scripts: Mutex::new(scripts.iter().copied().collect()), ..Default::default() };
            Proxies::new(fake)
        };
        assert_eq!(shown(with(Some("http://wpad/x"), &[("http://wpad/x", "wpad:1"), ("http://s/pac", "pac:1")]).proxy_for(SITE)), "http://wpad:1/");
        assert_eq!(shown(with(None, &[("http://s/pac", "pac:1")]).proxy_for(SITE)), "http://pac:1/");
        assert_eq!(shown(with(None, &[("http://s/pac", "")]).proxy_for(SITE)), "direct", "the script says so");
        let away = with(None, &[]);
        assert_eq!(shown(away.proxy_for("https://hotnews.ro")), "http://fix:1/");
        assert_eq!(shown(away.proxy_for(SITE)), "direct", "an exception of the fixed address");
    }

    #[test]
    fn a_slow_detection_never_holds_the_news_and_counts_when_it_ends() {
        let fake = Fake {
            settings: Settings { detect: true, ..Default::default() },
            announced: Mutex::new(Some("http://wpad/x".into())),
            detection: PATIENCE + Duration::from_millis(400),
            scripts: Mutex::new([("http://wpad/x", "wpad:1")].into()),
            ..Default::default()
        };
        let proxies = Proxies::new(fake);
        let start = Instant::now();
        std::thread::scope(|s| {
            for site in ["https://a.ro", "https://b.ro", "https://c.ro"] {
                let proxies = &proxies;
                s.spawn(move || assert_eq!(shown(proxies.proxy_for(site)), "direct"));
            }
        });
        assert!(start.elapsed() < PATIENCE + Duration::from_millis(350));
        assert_eq!(proxies.system.detections.load(Ordering::SeqCst), 1, "one detection for all");
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(shown(proxies.proxy_for("https://a.ro")), "http://wpad:1/");
    }

    #[test]
    fn another_network_is_noticed_after_a_failed_connection() {
        let fake = Fake { settings: Settings { script: Some("http://s/pac".into()), ..Default::default() }, scripts: Mutex::new([("http://s/pac", "pac:1")].into()), ..Default::default() };
        let proxies = Proxies::new(fake);
        assert_eq!(shown(proxies.proxy_for(SITE)), "http://pac:1/");
        // At home: the script cannot be read. A fresh answer is not doubted, an older one is.
        proxies.system.scripts.lock().unwrap().clear();
        assert!(!proxies.forget());
        assert_eq!(shown(proxies.proxy_for(SITE)), "http://pac:1/");
        proxies.state().answers.get_mut(SITE).unwrap().asked = Instant::now().checked_sub(JUST_ASKED).unwrap();
        assert!(proxies.forget());
        assert_eq!(shown(proxies.proxy_for(SITE)), "direct");
        let runs = proxies.system.runs.load(Ordering::SeqCst);
        proxies.proxy_for(SITE);
        assert_eq!(proxies.system.runs.load(Ordering::SeqCst), runs, "an unreadable script is not asked for every request");
    }
}
