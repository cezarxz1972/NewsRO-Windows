// Drives the real NewsRO.exe (real WebView2, real Rust backend, live news sites) through the
// DevTools protocol and checks each feature. Usage: node smoke.mjs <NewsRO.exe> <output dir>
// Port 9333 is opened by a machine policy that features.ps1 sets, not by the app.
import { spawn, spawnSync } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:https';
import { dirname, join, resolve } from 'node:path';
import { chromium } from 'playwright-core';

// NEWSRO_CERT names a folder with key.pem and cert.pem: *.google.com is then answered by this
// script, never by Google (see the policy in features.ps1).
const [exe, out] = process.argv.slice(2);
const PORT = 9333, GOOGLE = 8443;
mkdirSync(out, { recursive: true });

const results = [];
const errors = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let app, browser, page;

/** An outlet's or Facebook's player logs its own errors in its frame: they are not the app's. */
const ownScript = (url) => !url || /^https?:\/\/tauri\.localhost\//.test(url) || !/^https?:/.test(url);

async function launch() {
  app = spawn(exe, [], { stdio: 'ignore' });
  for (let i = 0; i < 80; i++) {
    if (app.exitCode !== null) throw new Error(`NewsRO exited with ${app.exitCode}`);
    try { browser = await chromium.connectOverCDP(`http://127.0.0.1:${PORT}`); break; } catch { await sleep(500); }
  }
  if (!browser) throw new Error('WebView2 did not open its debugging port');
  for (let i = 0; i < 40 && !page; i++) {
    page = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes('tauri'));
    if (!page) await sleep(250);
  }
  if (!page) throw new Error('No NewsRO page in WebView2');
  page.setDefaultTimeout(20000);
  page.on('pageerror', (e) => errors.push(`exception: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error' && ownScript(m.location().url) && !/Failed to load resource/.test(m.text())) errors.push(`console: ${m.text()}`); });
}

async function quit() {
  await browser?.close().catch(() => {});
  const gone = new Promise((r) => app.once('exit', r));
  closeWindow();
  await Promise.race([gone, sleep(10000)]);
  if (app.exitCode === null) spawn('taskkill', ['/F', '/T', '/PID', String(app.pid)], { stdio: 'ignore' });
  await sleep(3000);
  browser = page = null;
}

let shots = 0;
const shot = (name) => page.screenshot({ path: join(out, `${String(++shots).padStart(2, '0')}-${name}.png`) }).catch(() => {});
const view = (v) => page.click(`[data-view="${v}"]`);
/** Windows PowerShell 5.1: the version that can still talk to WinRT. */
const powershell = (script) => { const r = spawnSync('powershell.exe', ['-NoProfile', '-Command', script], { encoding: 'utf8', timeout: 30000 }); return (r.stdout + r.stderr).trim(); };
/** By title: the process also owns an invisible helper window that Windows counts as shown. */
const windowShown = (title = 'NewsRO') => powershell(`Add-Type -Namespace N -Name W -MemberDefinition '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(IntPtr c, string t); [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);'; [N.W]::IsWindowVisible([N.W]::FindWindowW([IntPtr]::Zero, '${title}'))`) === 'True';
/** What the X button does. taskkill may pick another window of the process. */
const closeWindow = () => powershell(`Add-Type -Namespace N -Name C -MemberDefinition '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(IntPtr c, string t); [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);'; [N.C]::PostMessageW([N.C]::FindWindowW([IntPtr]::Zero, 'NewsRO'), 16, [IntPtr]::Zero, [IntPtr]::Zero)`);
const registered = () => spawnSync('reg', ['query', 'HKCU\\Software\\Classes\\AppUserModelId\\ro.newsro.portable']).status === 0;
/** Answers NewsRO's own "Salvează ca" or "Alege fișierul" window with a whole path. */
async function answerFiles(path) {
  await page.waitForSelector('#file-window[open]');
  await page.fill('#file-name', path);
  await page.click('#file-ok');
  await page.waitForSelector('#file-window', { state: 'hidden' });
}
/** Windows lets no program bring another one in front, but a click on the title bar does. */
const bringForward = () => powershell(`Add-Type -Namespace N -Name F -MemberDefinition '[StructLayout(LayoutKind.Sequential)] public struct Box { public int L, T, R, B; } [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(IntPtr c, string t); [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int t, uint f); [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Box b); [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e); [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();';
  $w = [N.F]::FindWindowW([IntPtr]::Zero, 'NewsRO'); $b = New-Object N.F+Box;
  [N.F]::SetWindowPos($w, [IntPtr](-1), 0, 0, 0, 0, 3) | Out-Null; [N.F]::GetWindowRect($w, [ref]$b) | Out-Null;
  [N.F]::SetCursorPos($b.L + 260, $b.T + 16) | Out-Null; [N.F]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [N.F]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 700;
  [N.F]::SetWindowPos($w, [IntPtr](-2), 0, 0, 0, 0, 3) | Out-Null; [N.F]::GetForegroundWindow() -eq $w`) === 'True';
const invoke = (cmd, args = {}) => page.evaluate(([c, a]) => window.__TAURI__.core.invoke(c, a), [cmd, args]);
function need(ok, message) { if (!ok) throw new Error(message); }

/** `required: false` = depends on a site answering this machine; reported, never fails the run. */
async function check(name, fn, { required = true } = {}) {
  const t = Date.now();
  try {
    const detail = await fn();
    results.push({ name, ok: true, required, detail: detail ?? '', ms: Date.now() - t });
  } catch (e) {
    results.push({ name, ok: false, required, detail: String(e.message ?? e).split('\n')[0], ms: Date.now() - t });
    if (page) {
      await shot(`FAIL-${name.replace(/[^a-z0-9]+/gi, '-')}`);
      // A window left open would fail every check after this one.
      await page.evaluate(() => document.querySelectorAll('dialog[open]').forEach((d) => d.close())).catch(() => {});
    }
  }
  const r = results.at(-1);
  console.log(`${r.ok ? 'ok  ' : 'FAIL'} ${name} (${r.ms} ms) ${r.detail}`);
}

async function closeReader() {
  await page.keyboard.press('Escape');
  await page.waitForSelector('#reader', { state: 'hidden' });
}

await check('App starts', launch);
if (!page) finish();
// Reads the outlets' lists in the background: it has a check of its own.
await invoke('set_gathering', { kind: 'titles', isOn: false }).catch(() => {});

await check('Astăzi shows stories', async () => {
  await page.waitForSelector('#page .card', { timeout: 60000 });
  await page.waitForFunction(() => !state.loadingFeed, null, { timeout: 60000 });
  const n = await page.locator('#page [data-id]').count();
  await sleep(4000);
  await shot('astazi');
  need(n >= 10, `only ${n} stories`);
  return `${n} stories on screen`;
});

const failed = await page.evaluate(() => [...state.failed]).catch(() => []);
for (const s of ['digi24', 'protv', 'observator', 'agerpres', 'kanald', 'hotnews']) {
  await check(`Source answers: ${s}`, async () => { need(!failed.includes(s), 'no articles from this machine'); }, { required: false });
}

await check('Pictures load', async () => {
  const r = await page.evaluate(() => {
    const seen = [...document.querySelectorAll('#page .media img')].filter((i) => i.getBoundingClientRect().top < innerHeight);
    return { all: seen.length, ok: seen.filter((i) => i.naturalWidth > 100).length };
  });
  need(r.all && r.ok / r.all >= 0.6, `${r.ok} of ${r.all}`);
  return `${r.ok} of ${r.all} visible`;
});

await check('Article opens as clean text', async () => {
  const ids = await page.$$eval('#page .card[data-id]', (els) => els.slice(0, 5).map((e) => e.dataset.id));
  const tried = [];
  for (const id of ids) {
    await page.click(`#page [data-id="${id}"]`);
    await page.waitForFunction(() => state.reader?.content, null, { timeout: 20000 });
    const words = await page.evaluate(() => document.querySelector('.reader-text').innerText.split(/\s+/).length);
    tried.push(words);
    if (words > 80) { await sleep(1500); await shot('articol'); return `${words} words`; }
    await closeReader();
  }
  throw new Error(`words per article: ${tried}`);
});

await check('Ctrl+F finds a word in the article', async () => {
  const word = await page.evaluate(() => state.reader.content.blocks.flatMap((b) => (b.text ?? '').split(/[^\p{L}]+/u)).find((w) => w.length > 5));
  await page.keyboard.press('Control+f');
  await page.fill('#find-input', word);
  await page.waitForFunction(() => /^[1-9]\d* \/ [1-9]/.test(document.querySelector('#find-count').textContent));
  const count = await page.textContent('#find-count');
  await page.keyboard.press('Escape');
  return count;
});

let savedId;
await check('Article is saved and listed', async () => {
  savedId = await page.evaluate(() => state.reader.article.id);
  if (!(await invoke('library_is_saved', { id: savedId }))) await page.keyboard.press('Control+s');
  await page.waitForFunction(() => document.querySelector('#reader-save').classList.contains('on'));
  await closeReader();
  await view('saved');
  await page.waitForSelector(`#page [data-id="${savedId}"]`);
});

await check('Latest', async () => {
  await view('latest');
  await page.waitForFunction(() => state.latest && !state.loadingLatest, null, { timeout: 60000 });
  await sleep(2000);
  await shot('latest');
  const n = await page.evaluate(() => state.latest.items.length);
  need(n > 20, `only ${n}`);
  return `${n} items`;
});

await check('Comparison, topics, timeline and dossier', async () => {
  await view('today');
  const topics = await page.locator('[data-topic]').count();
  const id = await page.evaluate(() => state.feed.stories.find((s) => s.sourceCount > 2)?.lead.id);
  need(id, 'no story from three outlets');
  await page.evaluate((lead) => openComparison(lead), id);
  await page.waitForFunction(() => document.querySelectorAll('#sheet .coverage-item').length > 2);
  // The texts are read one by one, some outlets may not answer.
  await page.waitForSelector('#sheet .coverage-item .m:last-child >> text=cuv.', { timeout: 60000 }).catch(() => {});
  await shot('cine-a-dat-primul');
  await page.click('#panel-close');
  await page.evaluate((lead) => openTimeline(state.feed.stories.find((s) => s.lead.id === lead).lead), id);
  await page.waitForSelector('#sheet .line-day');
  await shot('cronologie');
  await page.click('#panel-close');
  const names = await page.evaluate(async () => {
    const found = await Promise.all(state.feed.stories.slice(0, 30).map((s) => window.__TAURI__.core.invoke('article_dossiers', { article: s.lead })));
    return found.flat().map((e) => e.norm);
  });
  need(names.length > 0, 'no name appears in two articles');
  await page.evaluate((norm) => openDossier(norm), names[0]);
  await page.waitForSelector('#sheet .bar');
  await shot('dosar');
  await page.click('#panel-close');
  return `${topics} topics, ${names.length} names`;
});

/** Waits until a day page (`name` in `state`) has read all its outlets. */
// Știrile ProTV answers 32 pages in five minutes; a reading that has used them waits and goes on.
const dayRead = (name) => page.waitForFunction((n) => !state[n].reading && (state[n].data || state[n].error), name, { timeout: 420000 });

await check('Briefing', async () => {
  await view('briefing');
  await page.click('[data-period="allDay"]');
  await dayRead('briefing');
  // Just after midnight in Bucharest today is still empty.
  if (!(await page.locator('.brief-item').count())) { await page.click('#brief-prev'); await dayRead('briefing'); }
  await shot('briefing');
  const n = await page.locator('.brief-item').count();
  need(n > 5, `only ${n} items`);
  return `${n} items`;
});

// Before the searches: after three deep ones in a minute ProTV asks test machines for its check.
for (const [year, address] of [
  [2019, 'https://stirileprotv.ro/show-buzz/entertainment/vedeta-care-a-furat-toate-privirile-la-festivalul-de-film-de-la-cannes.html'],
  [2021, 'https://stirileprotv.ro/stiri/actualitate/tragedie-pe-drumul-european-584-in-apropiere-de-braila-doi-barbati-si-au-pierdut-viata.html'],
]) {
  await check(`ProTV report from ${year} plays`, async () => {
    await page.keyboard.press('Control+Shift+O');
    await page.fill('#link-address', address);
    await page.click('#sheet .btn.primary');
    await page.waitForFunction((u) => state.reader?.content && state.reader.article.url.includes(u), address.split('/').at(-1), { timeout: 30000 });
    try {
      need(await page.locator('#play-btn').count(), 'no video found on the page');
      await page.click('#play-btn');
      const ran = await page.waitForFunction(() => document.querySelector('#player video')?.currentTime > 1, null, { timeout: 25000 }).then(() => true, () => false);
      await shot(`protv-${year}`);
      need(ran, (await page.locator('#player iframe').count()) ? "outlet's player shown instead" : `did not start: ${await page.textContent('#video-note')}`);
      return 'native player';
    } finally { await closeReader(); }
  }, { required: false });
}
/** A past day of Știrile ProTV, the way the person asks for it: year, outlet, then the whole reading. */
for (const day of ['2018-03-14', '2009-05-14']) {
  await check(`Briefing of ${day}, from Știrile ProTV`, async () => {
    await view('briefing');
    await page.evaluate((d) => { state.briefing.sources = new Set(['protv']); setBriefing({ day: d, period: 'allDay' }); }, day);
    await dayRead('briefing');
    await shot(`briefing-${day}`);
    const { briefing, error } = await page.evaluate(() => ({ briefing: state.briefing.data?.briefing, error: state.briefing.error }));
    const all = briefing?.sections.flatMap((s) => s.items) ?? [];
    const told = `${all.length} items${briefing?.silent.length ? ', the site did not answer to the end' : ''}`;
    need(all.length > 5 && all.every((i) => i.sources.every((s) => s === 'protv')), error ?? told);
    const inBucharest = new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/Bucharest' });
    need(all.every((i) => inBucharest.format(new Date(i.publishedAt)) === day), 'an item of another day');
    need(all.every((i) => !/protv\.md/i.test(i.article.url)), 'a story of protv.md');
    return told;
  }, { required: false });
}
await page.evaluate(() => { state.briefing.sources.clear(); setBriefing({ day: null }); });

/** Fills the search box and waits until the archives were read as far as this search goes. */
async function searchFor(text) {
  await page.keyboard.press('Control+k');
  await page.fill('#search-input', text);
  await page.keyboard.press('Enter');
  await page.waitForFunction((q) => search.query === q && search.data, text, { timeout: 30000 });
  await archivesRead();
}
async function archivesRead() {
  await sleep(1500);
  await page.waitForFunction(() => search.data && !search.data.progress, null, { timeout: 330000 });
  return page.evaluate(() => ({ found: search.data.found, video: search.data.videoCount, silent: search.data.outlets.filter((o) => o.state === 'failed').map((o) => `${o.source} (${o.text})`) }));
}
const told = (r) => `${r.found} articles, ${r.video} with video${r.silent.length ? `, silent: ${r.silent}` : ''}`;

await check('Search', async () => {
  await searchFor('guvern');
  await shot('cautare');
  const r = await archivesRead();
  need(r.found > 20, told(r));
  return told(r);
});

await check('Search in a past year, video only', async () => {
  await page.selectOption('#search-year', '2019');
  await page.waitForFunction(() => search.when.label === '2019' && search.data, null, { timeout: 30000 });
  // Research of a whole year takes a while; "Oprește" keeps what was found.
  await page.waitForFunction(() => search.data.found > 0 || !search.data.progress, null, { timeout: 90000 });
  if (await page.locator('#search-stop').count()) await page.click('#search-stop').catch(() => {});
  const r = await archivesRead();
  const years = await page.evaluate(() => [...new Set(search.data.articles.map((a) => new Date(a.publishedAt).getUTCFullYear()))]);
  need(r.found > 0 && years.every((y) => y === 2019 || y === 2018), `${told(r)}, years: ${years}`);
  await page.click('#search-video');
  await sleep(1500);
  await shot('cautare-2019-video');
  need(await page.evaluate(() => search.data.articles.every((a) => showsVideo(a))), 'a story without video is listed');
  return told(r);
});

await check('Everything a journalist signed', async () => {
  await page.evaluate(() => searchAuthor('Paula Herlo'));
  // Știrile ProTV is read at the pace it accepts: a career takes longer than this check waits.
  await sleep(1500);
  await page.waitForFunction(() => search.data && !search.data.progress, null, { timeout: 110000 }).catch(() => {});
  if (await page.locator('#search-stop').count()) await page.click('#search-stop').catch(() => {});
  const r = await archivesRead();
  await shot('autor');
  need(r.found > 20, told(r));
  return told(r);
}, { required: false });

await check('Leaving the search ends it', async () => {
  await view('latest');
  need(await page.evaluate(() => !search.query && !search.data && search.mode === 'all'), 'the filters stayed');
});

await check('Edition of a past day', async () => {
  await view('date');
  await page.click('[data-edition-shift="7"]');
  await dayRead('edition');
  await sleep(1500);
  await shot('editie-pe-data');
  const { n, silent } = await page.evaluate(() => ({ n: state.edition.data?.articles.length ?? 0, silent: unfinished(state.edition) }));
  need(n > 20, `only ${n} articles`);
  return `${n} articles${silent.length ? `, silent: ${silent}` : ''}`;
});

await check('Știrile ProTV on a day of 2012, by microsite', async () => {
  await page.evaluate(() => { state.edition.sources = new Set(['protv']); setEdition('2012-07-29'); });
  await dayRead('edition');
  const d = await page.evaluate(() => ({ dates: state.edition.data?.articles.map((a) => a.publishedAt) ?? [], parts: Object.keys(state.edition.data?.subsiteCounts ?? {}).length, status: state.edition.data?.statuses.protv }));
  await shot('protv-2012');
  await page.evaluate(() => { state.edition.sources.clear(); state.edition.day = null; forget(state.edition); });
  need(d.dates.length > 50, `${d.dates.length} stories, ${JSON.stringify(d.status)}`);
  need(d.dates.every((t) => new Date(t + 3 * 3600e3).toISOString().startsWith('2012-07-29')), 'a story of another day');
  return `${d.dates.length} stories in ${d.parts} parts of the site`;
}, { required: false });

await check('Video starts', async () => {
  const candidates = await page.evaluate(() => {
    const all = [...(state.latest?.items ?? []), ...(state.feed?.stories ?? []).flatMap((s) => [s.lead, ...s.related])];
    const seen = new Set();
    const tried = {};
    return all.filter((a) => (a.hasVideo || a.video) && !seen.has(a.id) && seen.add(a.id) && (tried[a.source] = (tried[a.source] ?? 0) + 1) <= 6);
  });
  need(candidates.length, 'no article marked as video right now');
  await view('today');
  const why = [];
  let opened = 0;
  for (const a of candidates) {
    // A clip of the outlet's own, not a YouTube or Facebook post inside the story.
    const kind = await invoke('get_article', { url: a.url, title: a.title, summary: a.summary }).then((r) => r.content.video?.kind ?? 'none', () => 'no answer');
    if (kind !== 'stream') { why.push(`${a.source}: ${kind}`); continue; }
    if (++opened > 4) break;
    await page.evaluate((x) => { remember(x); openArticle(x.id); }, a);
    await page.waitForFunction(() => state.reader?.content, null, { timeout: 20000 });
    await page.click('#play-btn');
    const played = await page.waitForFunction(() => { const v = document.querySelector('#player video'); return v && v.currentTime > 1; }, null, { timeout: 25000 }).then(() => true, () => false);
    await shot('video');
    const embed = await page.locator('#player iframe').count();
    await closeReader();
    if (played) return `${a.source}, native player`;
    why.push(`${a.source}: ${embed ? 'outlet player shown instead' : 'did not start'}`);
  }
  throw new Error(why.join('; '));
}, { required: false });

await check('Settings', async () => {
  await view('settings');
  await page.waitForSelector('#clean-now');
  await shot('setari');
});

await check('Statistics, source health and picking for the press review', async () => {
  await view('settings');
  await page.waitForSelector('.health .dot.healthy');
  const healthy = await page.locator('.health .dot.healthy').count();
  await page.locator('#health-box').scrollIntoViewIfNeeded();
  await shot('stare-surse');
  await page.click('#stats-open');
  await page.waitForSelector('#sheet .bar.stat');
  await shot('statistici');
  await page.click('#panel-close');
  await view('saved');
  await page.click('#view-more');
  await page.click('#pick-start');
  await page.click('#page .row');
  need(await page.isEnabled('[data-review="csv"]'), 'nothing was picked');
  await shot('revista-presei');
  const csv = join(resolve(out), 'revista-presei.csv');
  await page.click('[data-review="csv"]');
  await page.waitForSelector('#file-window[open]');
  await page.waitForSelector('#file-list .file-row');
  await shot('salveaza-ca');
  await answerFiles(csv);
  await page.waitForFunction(() => /revista-presei/.test(document.querySelector('#toast').textContent));
  need(readFileSync(csv).subarray(0, 3).equals(Buffer.from([0xef, 0xbb, 0xbf])), 'Excel would not see the diacritics');
  await page.click('#pick-done');
  return `${healthy} healthy outlets`;
});

await check('Any link opens in the Reader', async () => {
  await page.keyboard.press('Control+Shift+O');
  await page.fill('#link-address', 'https://en.wikipedia.org/wiki/Bucharest');
  await page.click('#sheet .btn.primary');
  await page.waitForFunction(() => state.reader?.article.source === 'web:en.wikipedia.org' && state.reader.content, null, { timeout: 30000 });
  await sleep(500);
  await shot('link');
  await closeReader();
}, { required: false });

await check('Agerpres articles have their full text', async () => {
  const list = await page.evaluate(() => (state.latest?.items ?? []).filter((a) => a.source === 'agerpres').slice(0, 12));
  need(list.length, 'no Agerpres article right now');
  const got = [];
  for (const a of list) {
    const { content } = await invoke('get_article', { url: a.url, title: a.title, summary: a.summary });
    got.push(content.method === 'feedSummary' ? 0 : content.blocks.map((b) => b.text ?? '').join(' ').split(/\s+/).length);
  }
  // Agerpres keeps some stories for subscribers: those have only their first paragraph.
  need(got.filter((n) => n > 60).length >= got.length / 2, `words per article: ${got}`);
  return `words per article: ${got}`;
}, { required: false });

await check('A Google News link leads to the outlet, unseen unless Google asks something', async () => {
  const folder = process.env.NEWSRO_CERT;
  need(folder, 'no certificate for the stand-in');
  const TITLE = 'Dacă Google cere acordul, alege o opțiune. Articolul se deschide apoi singur.';
  const story = (n) => `https://www.hotnews.ro/stire-de-proba-${n}-1000000${n}`;
  const go = (url) => `<!doctype html><title>x</title><script>setTimeout(() => location.replace(${JSON.stringify(url)}), 400)</script>`;
  const asked = [];
  const google = createServer({ key: readFileSync(join(folder, 'key.pem')), cert: readFileSync(join(folder, 'cert.pem')) }, (request, answer) => {
    asked.push(`${request.headers.host}${request.url}`);
    answer.setHeader('content-type', 'text/html; charset=utf-8');
    if (request.headers.host.startsWith('consent.')) answer.end(`<!doctype html><title>Acord</title><a id="yes" href="${story(2)}">Accept</a>`);
    else answer.end(go(request.url.includes('consent') ? 'https://consent.google.com/m' : story(1)));
  });
  await new Promise((resolve, reject) => { google.once('error', reject); google.listen(GOOGLE, '127.0.0.1', resolve); });
  try {
    // Straight on: the window is never shown.
    const first = invoke('follow_link', { url: 'https://news.google.com/rss/articles/CBMiproba?oc=5' });
    await sleep(100);
    const wasSeen = windowShown(TITLE);
    need(await first === story(1), `led to ${await first}`);
    need(!wasSeen, 'the window showed');
    // Google asks for consent: the window shows, and goes once the person answered.
    const second = invoke('follow_link', { url: 'https://news.google.com/rss/articles/CBMiconsent' });
    let consent;
    for (let i = 0; i < 60 && !consent; i++) {
      consent = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes('consent.google.com'));
      if (!consent) await sleep(250);
    }
    need(consent, `no consent page; asked: ${asked}`);
    await consent.waitForSelector('#yes');
    await sleep(700);
    need(windowShown(TITLE), 'the window with the question is not visible');
    await consent.screenshot({ path: join(out, 'acord-google.png') }).catch(() => {});
    await consent.click('#yes', { noWaitAfter: true });
    need(await second === story(2), `led to ${await second}`);
    await sleep(500);
    need(!windowShown(TITLE), 'the window stayed');
    return `${asked.length} pages asked of the stand-in`;
  } finally {
    await invoke('close_link').catch(() => {});
    google.close();
  }
});

let outletPage = null;
await check('Outlet window opens and cannot call the app', async () => {
  await page.evaluate(() => { window.imported = null; window.__TAURI__.event.listen('site-imported', (e) => { window.imported = e.payload; }); });
  await invoke('open_site_check', { source: 'agerpres' });
  for (let i = 0; i < 60 && !outletPage; i++) {
    outletPage = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes('agerpres.ro'));
    if (!outletPage) await sleep(250);
  }
  need(outletPage, 'no Agerpres window');
  const answer = await outletPage.evaluate(async () => {
    try { return `answered: ${JSON.stringify(await window.__TAURI_INTERNALS__.invoke('get_setting', { key: 'latestSeen' }))}`; } catch (e) { return `refused: ${e}`; }
  });
  need(answer.startsWith('refused'), answer);
  return answer;
});

await check('Headlines are read from the opened homepage', async () => {
  const seen = await page.waitForFunction(() => window.imported, null, { timeout: 30000 }).then((h) => h.jsonValue());
  await outletPage.screenshot({ path: join(out, 'fereastra-agerpres.png') }).catch(() => {});
  need(seen.count > 5, `only ${seen.count}`);
  return `${seen.count} stories`;
}, { required: false });
await outletPage?.close().catch(() => {});

await check('Own site is added from its address', async () => {
  const tried = [];
  // Romanian sites may refuse machines abroad; the last one answers anywhere.
  for (const host of ['g4media.ro', 'economedia.ro', 'spotmedia.ro', 'blog.rust-lang.org']) {
    await page.click('#nav-add-site');
    await page.fill('#site-address', host);
    await page.keyboard.press('Enter');
    const status = await page.waitForFunction(() => !document.querySelector('#sheet').open || document.querySelector('#sheet-status.warn')?.textContent, null, { timeout: 90000 }).then((h) => h.jsonValue());
    if (status === true) {
      const site = (await invoke('list_sources')).at(-1);
      await page.click(`[data-view="source:${site.id}"]`);
      await page.waitForSelector('#page [data-id]', { timeout: 60000 });
      await sleep(1500);
      await shot('site-propriu');
      return `${site.name}, ${await page.locator('#page [data-id]').count()} stories, logo: ${site.logo ? 'yes' : 'no'}${tried.length ? `; refused: ${tried.join(' | ')}` : ''}`;
    }
    tried.push(`${host}: ${status}`);
    await page.click('#sheet-cancel');
  }
  throw new Error(tried.join(' | '));
});

await check('Folder gathers matching stories', async () => {
  await page.click('#new-folder');
  await page.fill('#folder-query', 'guvern SAU ministrul');
  await page.click('#sheet .btn.primary');
  await page.waitForSelector('#page .row');
  await shot('dosar');
  return page.textContent('#view-subtitle');
});

await check('Backup file is written and read back', async () => {
  const file = join(resolve(out), 'copie-de-rezerva.json');
  const begin = (cmd) => page.evaluate((c) => { window.answer = null; window.__TAURI__.core.invoke(c).then((r) => { window.answer = { r }; }, (e) => { window.answer = { e: String(e) }; }); }, cmd);
  const end = () => page.waitForFunction(() => window.answer, null, { timeout: 15000 }).then((h) => h.jsonValue());
  await begin('export_backup');
  await answerFiles(file);
  const written = await end();
  need(existsSync(file) && written.r, `not written: ${JSON.stringify(written)}`);
  await begin('choose_backup');
  await answerFiles(file);
  const read = await end();
  need(read.r?.contents, `not read: ${JSON.stringify(read)}`);
  return read.r.contents;
});

await check('One file in a shared folder keeps the computers together', async () => {
  const folder = join(resolve(out), 'sincronizare');
  mkdirSync(folder, { recursive: true });
  const chosen = invoke('sync_choose_folder');
  await page.waitForSelector('#file-window[open]');
  await page.fill('#file-name', folder);
  await page.click('#file-ok');
  await page.waitForFunction((f) => document.querySelector('#file-folder').textContent === f, folder);
  await page.click('#file-ok');
  const status = await chosen;
  need(!status.error && status.folder === folder, JSON.stringify(status));
  const file = JSON.parse(readFileSync(join(folder, 'NewsRO-Sync.json'), 'utf8'));
  await view('settings');
  await page.waitForSelector('#sync-now');
  await page.locator('#sync-box').scrollIntoViewIfNeeded();
  await shot('sincronizare');
  await page.click('#sync-off');
  return `${status.lastSummary}, format ${file.formatVersion ?? file.version ?? '?'}`;
});

await check('Two outlets side by side', async () => {
  await view('today');
  const id = await page.evaluate(() => state.feed.stories.find((s) => s.sourceCount > 1)?.lead.id);
  need(id, 'no story from two outlets');
  await page.evaluate((lead) => { const s = storyOf(lead); remember(s.lead, s); openArticle(lead); openSplit(); }, id);
  await page.waitForFunction(() => state.split?.content && state.reader?.content, null, { timeout: 40000 });
  await sleep(800);
  await shot('alaturi');
  await page.keyboard.press('Escape');
  await closeReader();
});

await check('Tabs keep their articles, and the phone gets a QR code', async () => {
  await view('latest');
  await page.waitForSelector('.wire-item');
  for (const n of [0, 1, 2]) {
    await page.locator('.wire-item').nth(n).click({ modifiers: ['Control'] });
    await page.waitForFunction((k) => tabs.list.length === k && state.reader?.content, n + 1, { timeout: 40000 });
    if (n < 2) { await page.click('#reader-back'); await page.waitForSelector('#reader', { state: 'hidden' }); }
  }
  await sleep(600);
  await shot('taburi');
  await page.keyboard.press('Control+1');
  need(await page.evaluate(() => state.reader === tabs.list[0].reader && !!document.querySelector('#reader-body h1')), 'Ctrl+1 did not bring the first tab');
  await page.click('#reader-more');
  await page.click('#menu button:has-text("Cod QR")');
  await page.waitForSelector('#sheet svg.qr');
  await shot('cod-qr');
  await page.click('#panel-close');
  for (let i = 0; i < 3; i++) await page.keyboard.press('Control+w');
  await page.waitForSelector('#reader', { state: 'hidden' });
});

await check('The headline archive reads while NewsRO is in front, and only then', async () => {
  const figures = async () => { const { titles } = await invoke('gathered'); return `${titles.stories}/${titles.done}`; };
  // The windows opened by the checks before this one are gone: NewsRO comes in front again. When
  // a window of the administrator's stands before it, features.ps1 does that.
  let isInFront = bringForward();
  if (!isInFront) {
    writeFileSync(join(out, 'in-fata'), '');
    for (let i = 0; i < 20 && existsSync(join(out, 'in-fata')); i++) await sleep(500);
    await sleep(1000);
    isInFront = 'brought by features.ps1';
  }
  await invoke('set_gathering', { kind: 'titles', isOn: true });
  await view('settings');
  const before = await figures();
  let now = before;
  // Știrile ProTV, read first, may still ask for a pause of up to five minutes after the searches.
  for (let i = 0; i < 170 && now === before; i++) { await sleep(2000); now = await figures(); }
  const reading = (await invoke('gathered')).titles.current ?? 'nothing';
  await page.locator('#gathered-titles').scrollIntoViewIfNeeded();
  await shot('arhiva-de-titluri');
  await invoke('set_gathering', { kind: 'titles', isOn: false });
  need(now !== before, `nothing was read (${now}; in front: ${isInFront}; reading: ${reading})`);
  await sleep(5000);
  const stopped = await figures();
  await sleep(6000);
  need(await figures() === stopped, 'it reads although it is switched off');
  return `${before} → ${stopped} (headlines/lists)`;
}, { required: false });

await check('Notification reaches Windows', async () => {
  await view('settings');
  await page.click('#al-on');
  await page.fill('#al-word', 'guvern');
  await page.keyboard.press('Enter');
  await page.waitForSelector('[data-al-remove="guvern"]');
  await page.click('#al-test');
  await sleep(1500);
  await shot('alerte');
  // Test machines draw no banner (Do not disturb): the interface says whether Windows took it.
  const said = await page.evaluate(() => document.body.innerText);
  need(said.includes('Alerta de probă a fost trimisă'), 'Windows refused the notification');
  need(!registered(), 'the notification needed a name in the registry');
});

await check('With background alerts, closing hides the window and opening brings it back', async () => {
  need(windowShown(), 'the window was not visible to begin with');
  await page.selectOption('#al-check', '15');
  await sleep(1000);
  closeWindow();
  await sleep(4000);
  need(app.exitCode === null, 'NewsRO closed completely');
  need(!windowShown(), 'the window is still visible');
  spawnSync(exe, [], { timeout: 15000 });
  await sleep(3000);
  need(windowShown(), 'the window did not come back');
  await page.waitForFunction(() => state.active, null, { timeout: 15000 });
  await page.selectOption('#al-check', '0');
  await sleep(1000);
});

await check('Saved article and settings survive a restart', async () => {
  await invoke('set_setting', { key: 'readerSize', value: '21' });
  await quit();
  await launch();
  await page.waitForSelector('#page .card', { timeout: 60000 });
  need(await invoke('library_is_saved', { id: savedId }), 'saved article is gone');
  need((await invoke('list_sources')).length && (await invoke('list_folders')).length, 'own site or folder is gone');
  need((await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--reader-size'))).trim() === '21px', 'text size was not kept');
});

await check('No errors inside the interface', async () => { need(!errors.length, errors.slice(0, 5).join(' | ')); });
await quit().catch(() => {});

await check('Nothing is left outside the portable folder', () => {
  for (const part of ['newsro.sqlite', 'cache/thumbs', 'cache/sitemaps', 'cache/index', 'web/EBWebView', 'temp']) need(existsSync(join(dirname(exe), 'data', part)), `${part} is not next to NewsRO.exe`);
  for (const base of [process.env.APPDATA, process.env.LOCALAPPDATA]) {
    for (const id of ['ro.newsro.portable', 'ro.newsro.windows']) need(!existsSync(join(base, id)), `${base}\\${id} exists`);
  }
  need(!registered(), 'a name is in the registry');
});
finish();

function finish() {
  writeFileSync(join(out, 'smoke.json'), JSON.stringify({ results, errors }, null, 2));
  if (process.env.GITHUB_STEP_SUMMARY) {
    const lines = results.map((r) => `| ${r.ok ? '✅' : r.required ? '❌' : '⚠️'} | ${r.name} | ${String(r.detail).replaceAll('|', '/')} |`);
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, `\n### Features\n\n| | Check | Detail |\n|---|---|---|\n${lines.join('\n')}\n`);
  }
  process.exit(results.some((r) => !r.ok && r.required) ? 1 : 0);
}
