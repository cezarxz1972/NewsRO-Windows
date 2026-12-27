//! Notifications of the portable app. A Windows toast needs a name registered in the registry, and
//! the portable app writes nothing there. A notification-area icon needs no registration: it is
//! added for the few seconds the message is on screen and then removed. Windows 10 and 11 draw it
//! like any other notification.

/// Windows cuts longer texts (in UTF-16 units, without the final NUL).
const TITLE_MAX: usize = 63;
const BODY_MAX: usize = 255;

/// At most `max` UTF-16 units, cut at a word when possible.
fn cut(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    let mut units = 0;
    let kept: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units < max
        })
        .collect();
    let at_word = kept.rfind(' ').filter(|i| *i > kept.len() / 2).unwrap_or(kept.len());
    format!("{}…", kept[..at_word].trim_end())
}

/// Headlines rarely fit in the title line; the text line has room for them, so the two swap.
pub fn fit(title: &str, body: &str) -> (String, String) {
    let long = title.encode_utf16().count() > TITLE_MAX;
    let (title, body) = if long && !body.contains('\n') { (body, title) } else { (title, body) };
    // Without a text Windows shows nothing at all.
    let body = if body.trim().is_empty() { " " } else { body };
    (cut(title, TITLE_MAX), cut(body, BODY_MAX))
}

#[cfg(windows)]
pub use shell::show;

#[cfg(windows)]
mod shell {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, Sender};
    use std::sync::Mutex;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const FROM_SHELL: u32 = WM_APP + 1;
    const EVENT: u32 = WM_APP + 2;
    /// The icon never stays longer than this, even if Windows reports nothing.
    const LONGEST_MS: u32 = 15_000;

    struct Request {
        title: String,
        body: String,
        clicked: Box<dyn FnOnce() + Send>,
        accepted: Sender<bool>,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn put<const N: usize>(field: &mut [u16; N], text: &str) {
        for (slot, unit) in field[..N - 1].iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    unsafe extern "system" fn window_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if message == FROM_SHELL {
            // Sent, not posted: hand it to the loop below.
            PostMessageW(window, EVENT, l as usize & 0xFFFF, 0);
            return 0;
        }
        DefWindowProcW(window, message, w, l)
    }

    /// Shows the notification and waits only until Windows took it, not until it disappears.
    pub fn show(title: &str, body: &str, clicked: impl FnOnce() + Send + 'static) -> Result<(), String> {
        static WORKER: Mutex<Option<Sender<Request>>> = Mutex::new(None);
        static BUSY: AtomicBool = AtomicBool::new(false);
        let (accepted, answer) = channel();
        let (title, body) = super::fit(title, body);
        let request = Request { title, body, clicked: Box::new(clicked), accepted };
        // Behind another notification it waits its turn, but the caller doesn't.
        let waits;
        {
            let mut worker = WORKER.lock().unwrap_or_else(|e| e.into_inner());
            let queue = worker.get_or_insert_with(|| {
                // One thread, asleep until the next notification; several are shown in turn.
                let (queue, requests) = channel::<Request>();
                std::thread::spawn(move || {
                    while let Ok(request) = requests.recv() {
                        BUSY.store(true, Ordering::SeqCst);
                        run(request);
                        BUSY.store(false, Ordering::SeqCst);
                    }
                });
                queue
            });
            waits = BUSY.load(Ordering::SeqCst);
            if queue.send(request).is_err() {
                *worker = None;
                return Err("Windows nu a afișat notificarea.".into());
            }
        }
        if waits {
            return Ok(());
        }
        match answer.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(false) => Err("Windows nu a afișat notificarea.".into()),
            _ => Ok(()),
        }
    }

    fn run(request: Request) {
        // SAFETY: every string is a NUL-terminated buffer that outlives its call, the window and
        // the icon are created, used and removed on this thread only.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = wide("NewsRO.Notificare");
            let mut definition: WNDCLASSW = std::mem::zeroed();
            definition.lpfnWndProc = Some(window_proc);
            definition.hInstance = instance;
            definition.lpszClassName = class.as_ptr();
            // Fails harmlessly from the second notification on: the class exists.
            RegisterClassW(&definition);
            let window = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), instance, std::ptr::null());
            if window.is_null() {
                let _ = request.accepted.send(false);
                return;
            }
            let mut icon: NOTIFYICONDATAW = std::mem::zeroed();
            icon.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            icon.hWnd = window;
            icon.uID = 1;
            icon.uCallbackMessage = FROM_SHELL;
            // 32512 is the icon tauri-build puts into NewsRO.exe.
            icon.hIcon = LoadIconW(instance, 32512 as *const u16);
            icon.hBalloonIcon = icon.hIcon;
            icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            put(&mut icon.szTip, "NewsRO");
            let mut shown = Shell_NotifyIconW(NIM_ADD, &icon) != 0;
            if shown {
                icon.uFlags = NIF_INFO;
                icon.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
                put(&mut icon.szInfoTitle, &request.title);
                put(&mut icon.szInfo, &request.body);
                shown = Shell_NotifyIconW(NIM_MODIFY, &icon) != 0;
            }
            let _ = request.accepted.send(shown);
            if shown {
                SetTimer(window, 1, LONGEST_MS, None);
                let mut clicked = Some(request.clicked);
                let mut message: MSG = std::mem::zeroed();
                while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                    match (message.message, message.wParam as u32) {
                        (EVENT, NIN_BALLOONUSERCLICK) => {
                            if let Some(clicked) = clicked.take() {
                                clicked();
                            }
                            break;
                        }
                        (EVENT, NIN_BALLOONTIMEOUT | NIN_BALLOONHIDE) | (WM_TIMER, _) => break,
                        _ => {
                            DispatchMessageW(&message);
                        }
                    }
                }
            }
            Shell_NotifyIconW(NIM_DELETE, &icon);
            DestroyWindow(window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_headline_moves_to_the_line_that_has_room() {
        let headline = "Guvernul a aprobat bugetul pentru anul viitor după o ședință care a durat mai bine de nouă ore";
        assert_eq!(fit(headline, "Digi24 · guvern"), ("Digi24 · guvern".into(), headline.into()));
        assert_eq!(fit("Titlu scurt", "Text"), ("Titlu scurt".into(), "Text".into()));
        assert_eq!(fit("Titlu", "").1, " ", "an empty text would hide the notification");
    }

    #[test]
    fn texts_stay_inside_what_windows_accepts() {
        let (title, body) = fit(&"știre 📰 ".repeat(60), &"rând\n".repeat(90));
        assert!(title.encode_utf16().count() <= TITLE_MAX && title.ends_with('…'));
        assert!(body.encode_utf16().count() <= BODY_MAX && body.ends_with('…'));
    }
}
