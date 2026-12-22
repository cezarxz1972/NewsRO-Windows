// Drives the real NewsRO.exe (real WebView2, real Rust backend, live news sites) through the
// DevTools protocol and checks each feature. Usage: node smoke.mjs <NewsRO.exe> <output dir>
import { spawn } from 'node:child_process';
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { chromium } from 'playwright-core';

const [exe, out] = process.argv.slice(2);
const PORT = 9333;
mkdirSync(out, { recursive: true });

const results = [];
const errors = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let app, browser, page;

async function launch() {
  app = spawn(exe, [], { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}` }, stdio: 'ignore' });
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
  page.on('console', (m) => { if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) errors.push(`console: ${m.text()}`); });
}

async function quit() {
  await browser?.close().catch(() => {});
  const gone = new Promise((r) => app.once('exit', r));
  spawn('taskkill', ['/PID', String(app.pid)], { stdio: 'ignore' }); // a polite WM_CLOSE
  await Promise.race([gone, sleep(10000)]);
  if (app.exitCode === null) spawn('taskkill', ['/F', '/T', '/PID', String(app.pid)], { stdio: 'ignore' });
  await sleep(3000);
  browser = page = null;
}

let shots = 0;
const shot = (name) => page.screenshot({ path: join(out, `${String(++shots).padStart(2, '0')}-${name}.png`) }).catch(() => {});
const view = (v) => page.click(`[data-view="${v}"]`);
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
    if (page) await shot(`FAIL-${name.replace(/[^a-z0-9]+/gi, '-')}`);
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

await check('Briefing', async () => {
  await view('briefing');
  await page.click('[data-period="allDay"]');
  await page.waitForSelector('.brief-item', { timeout: 60000 });
  await shot('briefing');
  return `${await page.locator('.brief-item').count()} items`;
});

await check('Search', async () => {
  await page.keyboard.press('Control+k');
  await page.keyboard.type('guvern');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => search.query === 'guvern' && !search.loading, null, { timeout: 90000 });
  await shot('cautare');
  const r = await page.evaluate(() => ({ local: search.local.length, remote: search.remote.length, failed: search.failed }));
  need(r.local > 0 && r.remote > 0, JSON.stringify(r));
  return `${r.local} local, ${r.remote} from archives${r.failed.length ? `, silent: ${r.failed}` : ''}`;
});

await check('Edition of a past day', async () => {
  await view('date');
  await page.click('[data-edition-shift="7"]');
  await page.waitForFunction(() => !state.edition.loading && (state.edition.data || state.edition.error), null, { timeout: 90000 });
  await sleep(1500);
  await shot('editie-pe-data');
  const n = await page.evaluate(() => state.edition.data?.articles.length ?? 0);
  need(n > 20, `only ${n} articles`);
  return `${n} articles`;
});

await check('Video starts', async () => {
  const candidates = await page.evaluate(() => {
    const all = [...(state.latest?.items ?? []), ...(state.feed?.stories ?? []).flatMap((s) => [s.lead, ...s.related])];
    const seen = new Set();
    return all.filter((a) => a.video && !seen.has(a.id) && seen.add(a.id)).slice(0, 8);
  });
  need(candidates.length, 'no article marked as video right now');
  await view('today');
  const why = [];
  for (const a of candidates) {
    await page.evaluate((x) => { remember(x); openArticle(x.id); }, a);
    await page.waitForFunction(() => state.reader?.content, null, { timeout: 20000 });
    if (await page.locator('#play-btn').count()) {
      await page.click('#play-btn');
      const played = await page.waitForFunction(() => { const v = document.querySelector('#player video'); return v && v.currentTime > 1; }, null, { timeout: 25000 }).then(() => true, () => false);
      await shot('video');
      const embed = await page.locator('#player iframe').count();
      await closeReader();
      if (played) return `${a.source}, native player`;
      why.push(`${a.source}: ${embed ? 'outlet player shown instead' : 'did not start'}`);
    } else await closeReader();
  }
  throw new Error(why.join('; ') || 'no candidate page had a video');
}, { required: false });

await check('Settings', async () => {
  await view('settings');
  await page.waitForSelector('#clean-now');
  await shot('setari');
});

await check('Saved article and settings survive a restart', async () => {
  await invoke('set_setting', { key: 'readerSize', value: '21' });
  await quit();
  await launch();
  await page.waitForSelector('#page .card', { timeout: 60000 });
  need(await invoke('library_is_saved', { id: savedId }), 'saved article is gone');
  need((await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--reader-size'))).trim() === '21px', 'text size was not kept');
});

await check('No errors inside the interface', async () => { need(!errors.length, errors.slice(0, 5).join(' | ')); });
await quit().catch(() => {});
finish();

function finish() {
  writeFileSync(join(out, 'smoke.json'), JSON.stringify({ results, errors }, null, 2));
  if (process.env.GITHUB_STEP_SUMMARY) {
    const lines = results.map((r) => `| ${r.ok ? '✅' : r.required ? '❌' : '⚠️'} | ${r.name} | ${String(r.detail).replaceAll('|', '/')} |`);
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, `\n### Features\n\n| | Check | Detail |\n|---|---|---|\n${lines.join('\n')}\n`);
  }
  process.exit(results.some((r) => !r.ok && r.required) ? 1 : 0);
}
