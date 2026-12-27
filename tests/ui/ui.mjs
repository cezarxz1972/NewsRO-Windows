// The interface against a stand-in backend (backend.js), in a real browser and under the app's own
// content security policy. Usage: node tests/ui/ui.mjs [folder for pictures]
// Needs playwright or playwright-core; UI_BROWSER=chrome uses the Chrome already installed.
import { createServer } from 'node:http';
import { mkdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const { chromium } = (() => { try { return require('playwright'); } catch { return require('playwright-core'); } })();
const root = fileURLToPath(new URL('../../', import.meta.url));
const out = process.argv[2];
if (out) mkdirSync(out, { recursive: true });

const csp = JSON.parse(readFileSync(join(root, 'src-tauri/tauri.conf.json'), 'utf8')).app.security.csp;
const types = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.css': 'text/css; charset=utf-8', '.png': 'image/png', '.svg': 'image/svg+xml' };
const server = createServer((request, response) => {
  const path = normalize(decodeURIComponent(new URL(request.url, 'http://x').pathname)).replace(/^[\\/]+/, '') || 'index.html';
  try {
    const body = readFileSync(join(root, 'ui', path));
    response.writeHead(200, { 'content-type': types[extname(path)] ?? 'application/octet-stream', 'content-security-policy': csp }).end(body);
  } catch { response.writeHead(404).end(); }
});
await new Promise((r) => { server.listen(0, '127.0.0.1', r); });
const address = `http://127.0.0.1:${server.address().port}/`;

const browser = await chromium.launch(process.env.UI_BROWSER ? { channel: process.env.UI_BROWSER } : {});
const picture = readFileSync(join(root, 'ui/icons/icon-192.png'));
let failures = 0;

async function open({ dark = false, width = 1280, height = 840, before = null } = {}) {
  const context = await browser.newContext({ viewport: { width, height }, colorScheme: dark ? 'dark' : 'light', deviceScaleFactor: out ? 1.5 : 1, permissions: ['clipboard-read', 'clipboard-write'],
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36' });
  const page = await context.newPage();
  page.errors = [];
  page.on('pageerror', (e) => page.errors.push(`exception: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) page.errors.push(`console: ${m.text()}`); });
  await page.route('http://thumb.localhost/**', (route) => (route.request().url().includes('lipsa') ? route.fulfill({ status: 404 }) : route.fulfill({ body: picture, contentType: 'image/png' })));
  await page.route('https://embed.example/**', (route) => route.fulfill({ body: '<p>player</p>', contentType: 'text/html' }));
  await page.addInitScript({ path: fileURLToPath(new URL('backend.js', import.meta.url)) });
  if (before) await page.addInitScript(before);
  page.setDefaultTimeout(5000);
  await page.goto(address);
  await page.waitForSelector('#page .card');
  return page;
}

async function check(name, run, options) {
  const at = Date.now();
  let page;
  try {
    page = await open(options);
    await run(page);
    need(!page.errors.length, page.errors.join(' | '));
    console.log(`ok   ${name} (${Date.now() - at} ms)`);
  } catch (e) {
    failures++;
    console.log(`FAIL ${name}: ${String(e.message ?? e).split('\n').slice(0, 3).join(' ')}`);
    if (out && page) await page.screenshot({ path: join(out, `FAIL-${name.replace(/[^\p{L}\d]+/gu, '-')}.png`) }).catch(() => {});
  } finally { await page?.context().close(); }
}
function need(ok, message) { if (!ok) throw new Error(message); }
const same = (a, b, what) => need(JSON.stringify(a) === JSON.stringify(b), `${what}: ${JSON.stringify(a)}, not ${JSON.stringify(b)}`);
const shot = (page, name) => (out ? page.screenshot({ path: join(out, `${name}.png`) }) : null);
const view = (page, v) => page.click(`.sidebar [data-view="${v}"]`);
const asked = (page, cmd) => page.evaluate((c) => backend.asked(c), cmd);
/** Opens a "•••" menu and clicks the item that starts with these words. */
async function choose(page, button, label) {
  await page.click(button);
  await page.click(`#menu button:has-text("${label}")`);
}
const openStory = async (page, n) => {
  await page.evaluate((i) => { const s = backend.stories[i]; remember(state.feed.stories[i].lead, state.feed.stories[i]); openArticle(s.lead.id); }, n);
  await page.waitForFunction(() => state.reader?.content);
};
const until = (page, fn, arg) => page.waitForFunction(fn, arg);

await check('Pictures that are missing leave no empty box', async (page) => {
  await page.evaluate(() => { document.querySelectorAll('#page img').forEach((i) => { i.loading = 'eager'; }); });
  await until(page, () => document.querySelector('.card .media.blank .mark') && [...document.querySelectorAll('#page img')].every((i) => i.complete));
  same(await page.$$eval('#page .thumb', (all) => all.filter((t) => !t.querySelector('img')).length), 0, 'empty thumbnails');
  need(await page.locator('.card .media.blank .video-badge, .card .media.blank').count(), 'no mark instead of the picture');
  await shot(page, 'astazi');
});

await check('A Briefing of any day, from any outlets', async (page) => {
  await view(page, 'briefing');
  await page.waitForSelector('.brief-item');
  same(await page.$$eval('.brief-time', (all) => all.map((x) => x.textContent)), ['14:05', '—'], 'hours');
  await page.fill('#brief-day', '2014-05-03');
  await page.click('[data-period="allDay"]');
  await page.click('[data-bsrc="protv"]');
  await page.click('[data-bsrc="hotnews"]');
  await until(page, () => document.querySelector('.brief-item') && backend.asked('get_briefing').at(-1).question.sources.length === 2);
  same((await asked(page, 'get_briefing')).at(-1).question, { day: '2014-05-03', period: 'allDay', sources: ['protv', 'hotnews'], subsites: [], again: { fresh: [], stopped: [] } }, 'question');
  same((await asked(page, 'get_briefing')).filter(({ question }) => question.sources.length === 1).length, 0, 'questions while still choosing');
  await shot(page, 'briefing');
  await choose(page, '#view-more', 'Exportă pentru Excel');
  const { generatedAt } = await page.evaluate(() => state.briefing.data.briefing);
  same(await asked(page, 'export_briefing'), [{ day: '2014-05-03', period: 'allDay', generatedAt, format: 'csv' }], 'export');
});

await check('A Briefing that fails says so and asks again only when told', async (page) => {
  await page.evaluate(() => { backend.working = backend.answers.get_briefing; backend.answers.get_briefing = () => { throw 'Arhiva nu răspunde.'; }; });
  await view(page, 'briefing');
  await page.waitForSelector('#page-retry');
  await page.waitForTimeout(300);
  same((await asked(page, 'get_briefing')).length, 1, 'requests');
  await page.evaluate(() => { backend.answers.get_briefing = backend.working; });
  await page.click('#page-retry');
  await page.waitForSelector('.brief-item');
});

await check('A slow old answer never replaces the newest', async (page) => {
  await page.evaluate(() => { const real = backend.answers.date_archive; backend.answers.date_archive = async (q) => { if (q.query === '2012-01-01') await new Promise((r) => { setTimeout(r, 500); }); return real(q); }; });
  await view(page, 'date');
  await page.waitForSelector('#page .card');
  await page.evaluate(() => { setEdition('2012-01-01'); setEdition('2013-02-02'); });
  await until(page, () => state.edition.data?.day === '2013-02-02');
  await page.waitForTimeout(700);
  same(await page.evaluate(() => [state.edition.data.day, document.querySelector('#view-title').textContent]), ['2013-02-02', 'Știri 2 Februarie 2013'], 'edition');
});

await check('An edition of any day, from any outlets', async (page) => {
  await page.evaluate(() => { const real = backend.answers.date_archive; backend.answers.date_archive = (q) => { const d = real(q); d.statuses.agerpres &&= { state: 'failed' }; return d; }; });
  await view(page, 'date');
  await page.waitForSelector('#page .card');
  await page.click('[data-years="10"]');
  await until(page, () => state.edition.data?.day.startsWith('2016'));
  need((await page.textContent('#page')).includes('Nu a răspuns: Agerpres.'), 'the silent outlet is not named');
  await page.click('[data-esrc="protv"]');
  await until(page, () => state.edition.data && backend.asked('date_archive').at(-1).sources.length === 1);
  need(await page.evaluate(() => state.edition.data.articles.every((a) => a.source === 'protv')), 'another outlet is shown');
  await shot(page, 'editie');
  await choose(page, '#view-more', 'Exportă pagină');
  const [e] = await asked(page, 'export_review');
  need(e.format === 'html' && e.day.startsWith('2016') && e.articles.length > 3, 'the edition was not exported');
  // A year typed digit by digit asks for no year in between.
  const before = (await asked(page, 'date_archive')).length;
  await page.evaluate(() => { const f = document.querySelector('#edition-day'); f.value = '0201-05-03'; f.dispatchEvent(new Event('change', { bubbles: true })); });
  same((await asked(page, 'date_archive')).length, before, 'requests for year 201');
});

await check('A day is shown while it is read, and "Oprește" keeps what was found', async (page) => {
  await page.evaluate(() => { backend.answers.date_archive = backend.slowDay; });
  await view(page, 'date');
  await page.waitForSelector('#day-stop');
  await page.waitForSelector('#page .card');
  same(await page.textContent('#day-status [role="status"]'), 'Arhivă Știrile ProTV · 14 mai 2012 · pagina 10118 · 18 articole găsite', 'progress');
  await shot(page, 'editie-se-citeste');
  // The date can be changed from the keyboard meanwhile.
  await page.focus('#edition-prev');
  await page.keyboard.press('Enter');
  await until(page, () => backend.asked('date_archive').length === 2);
  same(await page.evaluate(() => document.activeElement.id), 'edition-prev', 'focus');
  await page.waitForSelector('#day-stop');
  await page.click('#day-stop');
  await page.waitForSelector('#page-retry');
  same([await page.locator('#day-stop').count(), await page.textContent('#day-status .notice')], [0, 'Citită doar în parte: Știrile ProTV. Reîncearcă'], 'after the stop');
  await page.click('#page-retry');
  await until(page, () => backend.asked('date_archive').length === 3);
  same((await asked(page, 'date_archive')).at(-1).again, { fresh: ['protv'], stopped: [] }, 'asked again');
});

await check('A day is read behind a hidden window, and goes on after the computer slept', async (page) => {
  await page.evaluate(() => { backend.answers.date_archive = backend.slowDay; });
  await view(page, 'date');
  await page.waitForSelector('#day-stop');
  await page.evaluate(() => { backend.emit('app-active', false); backend.finish(); });
  await until(page, () => !state.edition.reading && !state.edition.data.isLoading);
  same([(await asked(page, 'date_archive')).length, (await asked(page, 'day_stop')).length], [1, 0], 'hidden');
  await page.evaluate(() => backend.emit('app-active', true));
  same((await asked(page, 'date_archive')).length, 1, 'read once');
  await page.click('#edition-prev');
  await until(page, () => state.edition.data?.isLoading);
  await page.evaluate(() => backend.interrupt());
  await until(page, () => state.edition.mustGoOn);
  same((await asked(page, 'date_archive')).length, 2, 'requests while asleep');
  await page.evaluate(() => backend.emit('awake', null));
  await until(page, () => backend.asked('date_archive').length === 3);
  same((await asked(page, 'date_archive')).at(-1).again, { fresh: ['protv'], stopped: [] }, 'only what is missing');
});

await check('An outlet that refuses says why, and is asked again', async (page) => {
  await page.evaluate(() => {
    const whole = backend.answers.date_archive;
    backend.answers.date_archive = (args) => ({ ...whole(args), statuses: { digi24: { state: 'found', count: 5 }, protv: { state: 'refused', reason: 'site-ul cere o verificare în browser; NewsRO revine după 05:53', count: 3 } } });
  });
  await view(page, 'date');
  await page.waitForSelector('#page-retry');
  same(await page.textContent('#day-status .notice'), 'Știrile ProTV: site-ul cere o verificare în browser; NewsRO revine după 05:53. Reîncearcă', 'the reason');
  await page.click('#page-retry');
  await until(page, () => backend.asked('date_archive').length === 2);
  same((await asked(page, 'date_archive')).at(-1).again.fresh, ['protv'], 'asked again');
});

await check('Outlets that did not answer are asked again once the network is back, not those that were stopped', async (page) => {
  const online = () => page.evaluate(() => { window.dispatchEvent(new Event('online')); });
  await page.evaluate(() => {
    const whole = backend.answers.date_archive;
    const saying = (states) => (args) => ({ ...whole(args), statuses: Object.fromEntries(Object.entries(states).map(([source, state]) => [source, { state, count: 2 }])) });
    backend.says = (states) => { backend.answers.date_archive = saying(states); };
    backend.says({ digi24: 'failed', agerpres: 'partial', hotnews: 'found', protv: 'stopped' });
    // The Briefing of a past day.
    const today = backend.answers.get_briefing;
    backend.answers.get_briefing = async (args) => { const b = await today(args); return { ...b, briefing: { ...b.briefing, silent: ['kanald', 'protv'], stopped: ['protv'] } }; };
  });
  await view(page, 'date');
  await page.waitForSelector('#page-retry');
  same(await page.textContent('#day-status .notice'), 'Nu a răspuns: Digi24. Citite doar în parte: Agerpres, Știrile ProTV. Reîncearcă', 'after the first reading');
  await page.evaluate(() => backend.says({ digi24: 'found', agerpres: 'found', hotnews: 'found', protv: 'stopped' }));
  await online();
  await until(page, () => backend.asked('date_archive').length === 2);
  same((await asked(page, 'date_archive')).at(-1).again, { fresh: ['digi24', 'agerpres'], stopped: ['protv'] }, 'asked on its own');
  await until(page, () => !state.edition.reading);
  await online();
  await until(page, () => backend.asked('network_returned').length === 2);
  same((await asked(page, 'date_archive')).length, 2, 'nothing is missing');

  // Back while the day is still read: once more after its end.
  await page.evaluate(() => { backend.answers.date_archive = backend.slowDay; });
  await page.click('#edition-prev');
  await until(page, () => state.edition.data?.isLoading);
  await online();
  await until(page, () => state.edition.mustRetry);
  same((await asked(page, 'date_archive')).length, 3, 'while it is read');
  await page.evaluate(() => { backend.says({ digi24: 'found', protv: 'failed' }); backend.fail(); });
  await until(page, () => backend.asked('date_archive').length === 4);
  same((await asked(page, 'date_archive')).at(-1).again, { fresh: ['protv'], stopped: [] }, 'after its end');
  await until(page, () => !state.edition.reading);
  same((await asked(page, 'date_archive')).length, 4, 'only once');

  await view(page, 'briefing');
  await page.click('#brief-prev');
  await page.waitForSelector('#page-retry');
  const before = (await asked(page, 'get_briefing')).length;
  await online();
  await until(page, (n) => backend.asked('get_briefing').length === n + 1, before);
  same((await asked(page, 'get_briefing')).at(-1).question.again, { fresh: ['kanald'], stopped: ['protv'] }, 'briefing');
});

await check('Outlets a search could not read are asked again once the network is back', async (page) => {
  await page.evaluate(() => {
    const start = backend.answers.research_start;
    backend.answers.research_start = (args) => {
      const { emit } = backend;
      backend.emit = (event, payload) => emit(event, event === 'research' ? { ...payload, outlets: payload.outlets.map((o, i) => (i ? o : { ...o, state: 'failed', text: 'nu a răspuns' })) } : payload);
      return start(args);
    };
  });
  await page.keyboard.press('Control+k');
  await page.keyboard.type('buget');
  await until(page, () => search.data?.outlets[0].state === 'failed');
  await page.evaluate(() => { window.dispatchEvent(new Event('online')); });
  await until(page, () => backend.asked('research_command').some((c) => c.command.kind === 'retry'));
  const retried = (await asked(page, 'research_command')).filter((c) => c.command.kind === 'retry').map((c) => c.command.source);
  same(retried, [await page.evaluate(() => search.data.outlets[0].source)], 'only the one that failed');
});

await check('Pictures that failed are tried again once the network is back', async (page) => {
  let isOffline = true;
  await page.route('http://thumb.localhost/**', (route) => (isOffline ? route.fulfill({ status: 404 }) : route.fallback()));
  await view(page, 'latest');
  await page.waitForSelector('#page .wire-item.no-thumb');
  await view(page, 'today');
  await page.waitForSelector('#page .card .media.blank');
  isOffline = false;
  await page.evaluate(() => { backend.emit('app-active', false); window.dispatchEvent(new Event('online')); });
  need(await page.locator('#page .media.blank').count(), 'asked behind a hidden window');
  await page.evaluate(() => backend.emit('app-active', true));
  await until(page, () => !document.querySelector('#page .media.blank') && [...document.querySelectorAll('#page .card .media img')].some((i) => i.complete && i.naturalWidth));
  same((await asked(page, 'network_returned')).length, 1, 'told once');
});

await check('The parts of the Știrile ProTV site', async (page) => {
  await view(page, 'date');
  await page.waitForSelector('#page .card');
  need(!(await page.locator('[data-parts]').count()), 'the parts are offered without their outlet');
  await page.click('[data-esrc="protv"]');
  await until(page, () => state.edition.data);
  await page.click('[data-parts="edition"]');
  await page.waitForSelector('#menu button:has-text("Emisiuni")');
  await shot(page, 'microsite-uri');
  await page.click('#menu button:has-text("Emisiuni")');
  await page.click('#menu button:has-text("Inspectorul PRO")');
  same((await page.locator('#menu button').allTextContents()).map((t) => t.trim()), ['‹ Emisiuni', '✓Inspectorul PRO (2)', 'România, te iubesc! (2)'], 'the menu stays open');
  await page.click('#menu button:has-text("te iubesc")');
  await page.keyboard.press('Escape');
  need(await page.evaluate(() => editionArticles().length && editionArticles().every((a) => /inspectorul|iubesc/.test(a.url))), 'another part is shown');
  need((await page.$$eval('#page .part-tag', (all) => all.map((t) => t.textContent))).includes('· Inspectorul PRO'), 'no tag');
  same(await page.textContent('#view-subtitle'), 'Știrile ProTV · Inspectorul PRO, România, te iubesc!', 'subtitle');
  await shot(page, 'editie-emisiuni');
  await view(page, 'briefing');
  await page.click('[data-bsrc="protv"]');
  await page.click('[data-parts="briefing"]');
  await page.click('#menu button:has-text("Emisiuni")');
  await page.click('#menu button:has-text("Inspectorul PRO")');
  await until(page, () => backend.asked('get_briefing').at(-1)?.question.subsites.length === 1);
  await page.click('[data-bsrc="protv"]');
  same(await page.evaluate(() => state.briefing.parts.size), 0, 'parts without their outlet');
});

await check('The same day in another year', async (page) => {
  await view(page, 'date');
  await page.fill('#edition-day', '2024-02-29');
  await page.selectOption('#edition-year', '2009');
  same(await page.inputValue('#edition-day'), '2009-02-28', 'day');
  same(await page.locator('#edition-year option').last().textContent(), '2008', 'the first year');
});

await check('Picking for the press review', async (page) => {
  await view(page, 'date');
  await page.waitForSelector('#page .card');
  await choose(page, '#view-more', 'Selectează articole');
  await page.click('#page .card');
  await page.click('[data-review="csv"]');
  const [e] = await asked(page, 'export_review');
  same([e.articles.length, e.day, e.format], [1, null, 'csv'], 'export');
  await page.click('#pick-done');
  need(!(await page.locator('.picking').count()), 'still picking');
});

await check('A closed player gives its Play button back', async (page) => {
  await openStory(page, 1);
  await shot(page, 'articol-video');
  await page.evaluate(() => { backend.answers.resolve_video = () => ({ src: null, hls: false, embed: 'https://embed.example/p', page: '' }); });
  await page.click('#play-btn');
  await page.waitForSelector('#player iframe');
  same((await asked(page, 'set_video_active')).at(-1), { active: true }, 'the player counts as playing');
  await page.evaluate(() => backend.emit('app-active', false));
  need(await page.locator('#player #play-btn').count() && !(await page.locator('#player iframe').count()), 'a black box was left');
  same((await asked(page, 'set_video_active')).at(-1), { active: false }, 'after hiding');
  await page.evaluate(() => { backend.emit('app-active', true); state.reader.content.video.embedUrl = null; backend.answers.resolve_video = () => ({ src: null, hls: false, embed: null, page: '' }); });
  await page.click('#play-btn');
  await page.click('#video-outside');
  same(await asked(page, 'open_external'), [{ url: await page.evaluate(() => backend.items[1].url) }], 'the way out');
  await shot(page, 'video-indisponibil');
});

await check('A video that fails after the article was closed changes nothing', async (page) => {
  await page.evaluate(() => { backend.answers.resolve_video = async () => { await new Promise((r) => { setTimeout(r, 200); }); return { src: 'http://media.localhost/none.mp4', hls: false, embed: 'https://embed.example/p', page: '' }; }; });
  await openStory(page, 1);
  await page.click('#play-btn');
  await page.keyboard.press('Escape');
  await openStory(page, 2);
  await page.waitForTimeout(500);
  same(await page.locator('#reader iframe, #reader video').count(), 0, 'players in another article');
});

await check('Two versions side by side', async (page) => {
  await openStory(page, 0);
  await page.keyboard.press('Control+\\');
  await page.waitForSelector('#side-body h1');
  await until(page, () => document.querySelectorAll('#side-body p').length > 5);
  await shot(page, 'alaturi');
  const ids = () => page.evaluate(() => [state.reader.article.id, state.split.article.id]);
  const [left, right] = await ids();
  await page.click('#side-swap');
  same(await ids(), [right, left], 'swapped');
  await page.click('#side-source');
  same(await page.locator('#menu button').count(), 2, 'other outlets to choose');
  await page.locator('#menu button').first().click();
  need((await ids())[1] !== left, 'the outlet did not change');
  await page.keyboard.press('Escape');
  need(await page.isHidden('#reader-side') && await page.isVisible('#reader'), 'Esc closes only the pane');
  await page.keyboard.press('Escape');
  await page.waitForSelector('#reader', { state: 'hidden' });
});

await check('A copy from the archive says that it is one, and dates of other years show their year', async (page) => {
  await page.evaluate(() => {
    const real = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (name, args) => {
      const answer = await real(name, args);
      return name === 'get_article' ? { ...answer, archived: { url: 'https://web.archive.org/web/20120514210000/http://www.stirileprotv.ro/x.html', timestamp: '20120514210000', day: '15 mai 2012' } } : answer;
    };
  });
  await openStory(page, 0);
  await page.waitForSelector('#wayback-site');
  need(/Copie arhivată din Wayback Machine · 15 mai 2012/i.test(await page.innerText('#reader')), 'the copy is not named');
  await shot(page, 'copie-arhivata');
  const read = await page.evaluate(() => {
    const at = Date.parse('2014-05-26T23:48:00+03:00');
    return [stamp(at), timesTooltip({ publishedAt: at, precision: 'day' }), timesTooltip({ publishedAt: at, precision: 'unknown' }), /^\d\d:\d\d$/.test(stamp(Date.now()))];
  });
  same(read, ['26 mai 2014, 23:48', 'Publicat: 26 mai 2014', 'Publicat: dată necunoscută', true], 'dates');
});

await check('The Reader menu', async (page) => {
  await openStory(page, 0);
  await choose(page, '#reader-more', 'Font cu serife');
  same((await asked(page, 'set_setting')).at(-1), { key: 'readerSerif', value: '1' }, 'serif');
  await page.click('#reader-more');
  await shot(page, 'meniu-articol');
  await page.click('#menu button:has-text("Text mai mare")');
  await page.click('#menu button:has-text("Text mai mare")');
  same((await asked(page, 'set_setting')).at(-1), { key: 'readerSize', value: '21' }, 'size after two clicks');
  await page.click('#reader-more');
  need(await page.isHidden('#menu'), 'a second click on ••• closes the menu');
  await page.keyboard.press('Control+Shift+C');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await until(page, () => backend.asked('citation').length);
  same((await asked(page, 'citation'))[0].kind, 'link', 'chosen with the keyboard');
  same(await page.evaluate(() => navigator.clipboard.readText()), 'citare link', 'clipboard');
  await page.keyboard.press('Control+Shift+U');
  same((await asked(page, 'set_read')).at(-1).read, false, 'unread');
  await page.keyboard.press('Control+s');
  await until(page, () => document.querySelector('#reader-save').classList.contains('on'));
});

await check('Tables, boxes and posts are part of the text', async (page) => {
  await page.evaluate(() => {
    const content = backend.answers.get_article({ url: backend.stories[0].lead.url }).content;
    content.blocks.splice(1, 0,
      { type: 'table', headers: ['Județ', 'Sumă'], rows: [['Cluj', '12,5 lei'], ['Iași <1>', '9 lei']] },
      { type: 'callout', title: 'De știut', lines: ['Plata se face online.'] },
      { type: 'embedCard', platform: 'x', title: 'Ion Pop (@ionpop)', excerpt: 'Un mesaj „public”.', url: 'https://x.com/ionpop/status/1' });
    backend.answers.get_article = () => ({ content, updated: null, saved: false, offline: false });
    backend.answers.find_in_article = () => [{ segment: { kind: 'part', index: [1, 4] }, start: 0, len: 4 }, { segment: { kind: 'part', index: [2, 1] }, start: 0, len: 5 }];
  });
  await openStory(page, 0);
  same(await page.$$eval('#reader-body th, #reader-body td', (all) => all.map((c) => c.textContent)), ['Județ', 'Sumă', 'Cluj', '12,5 lei', 'Iași <1>', '9 lei'], 'cells');
  same(await page.$$eval('#reader-body tr > .num', (all) => all.length), 3, 'the column of figures');
  await page.keyboard.press('Control+f');
  await page.fill('#find-input', 'iasi');
  await until(page, () => document.querySelectorAll('#reader-body mark').length === 2);
  same(await page.$$eval('#reader-body mark', (all) => all.map((m) => m.textContent)), ['Iași', 'Plata'], 'words found');
  await page.locator('.post').scrollIntoViewIfNeeded();
  await shot(page, 'tabel-si-postare');
  await page.click('.post button');
  same(await asked(page, 'open_external'), [{ url: 'https://x.com/ionpop/status/1' }], 'the post opens outside');
});

await check('Shortcuts move between pages', async (page) => {
  for (const [key, v] of [['2', 'briefing'], ['5', 'latest'], ['6', 'saved'], [',', 'settings'], ['1', 'today']]) {
    await page.keyboard.press(`Control+${key}`);
    same(await page.evaluate(() => state.view), v, `Ctrl+${key}`);
  }
  await page.keyboard.press('F1');
  await page.waitForSelector('.keys');
  await shot(page, 'scurtaturi');
  await page.click('#panel-close');
  await page.keyboard.press('F11');
  await until(page, () => document.body.classList.contains('fullscreen'));
  await page.keyboard.press('Escape');
  await until(page, () => !document.body.classList.contains('fullscreen'));
});

await check('Latest refreshes itself only when asked', async (page) => {
  await view(page, 'latest');
  await page.waitForSelector('.wire-item');
  await choose(page, '#view-more', 'Actualizează singur');
  same((await asked(page, 'set_setting')).filter((s) => s.key === 'autoRefresh'), [{ key: 'autoRefresh', value: '1' }], 'setting');
  need((await page.textContent('#toolbar-actions')).includes('60 s'), 'not said in the header');
  await shot(page, 'latest');
});

await check('Sync through a folder', async (page) => {
  await view(page, 'settings');
  await page.click('#sync-choose');
  await page.waitForSelector('#sync-now');
  await page.click('#sync-now');
  await page.waitForSelector('#sync-box .warn');
  await page.locator('#sync-box').scrollIntoViewIfNeeded();
  await shot(page, 'sincronizare');
  await page.click('#sync-auto');
  same(await asked(page, 'sync_set_automatic'), [{ on: false }], 'automatic');
  await view(page, 'today');
  await page.evaluate(() => { backend.read.add(backend.items[0].id); backend.emit('sync', { status: { folder: 'C:\\x', automatic: true, running: false, lastAt: 1, lastSummary: '', error: null }, changes: { library: true, reads: true, folders: false, sources: false, alerts: false, settings: false } }); });
  await until(page, () => document.querySelector(`#page [data-id="${CSS.escape(backend.items[0].id)}"]`).classList.contains('read'));
  await view(page, 'settings');
  await page.click('#sync-off');
  await page.waitForSelector('#sync-choose:has-text("Alege folderul")');
});

await check('What is gathered little by little, in Settings', async (page) => {
  await view(page, 'settings');
  await page.waitForSelector('#gathered-titles-facts');
  same(await page.locator('#gathered-titles-facts p').allTextContents(), ['Titluri: 412.345, 87 MB', 'Citit: 131 din 652 de liste', 'Acum: Știrile ProTV, Ultimele știri, pagina 7420'], 'headlines');
  await page.locator('#gathered-names').scrollIntoViewIfNeeded();
  await shot(page, 'arhive-adunate');
  await page.click('[data-gather="names"]');
  same(await asked(page, 'set_gathering'), [{ kind: 'names', isOn: true }], 'switched on');
  need(await page.locator('[data-gather="names"]').isChecked(), 'the switch stays on');
  // Deleting asks once more.
  await page.click('[data-gather-delete="titles"]');
  same(await asked(page, 'delete_gathered'), [], 'not deleted at the first click');
  await page.click('[data-gather-delete="titles"]:has-text("Sigur o ștergi?")');
  await page.waitForSelector('#gathered-titles-facts', { state: 'detached' });
  need(!(await page.locator('[data-gather="titles"]').isChecked()), 'nothing more is gathered');
});

await check('Folders and lists keep their actions in the menu', async (page) => {
  await view(page, 'folder:f1');
  await page.waitForSelector('#page .row');
  await choose(page, '#view-more', 'Marchează toate');
  await until(page, () => backend.asked('mark_folder_read').length === 1);
  await choose(page, '#view-more', 'Editează dosarul');
  await page.click('#sheet-cancel');
  await openStory(page, 0);
  await page.keyboard.press('Control+s');
  await page.keyboard.press('Escape');
  await view(page, 'saved');
  await page.waitForSelector('#page .row');
  await choose(page, '#view-more', 'Exportă toată lista');
  same((await asked(page, 'export_collection'))[0], { shelf: 'saved', title: 'Articole salvate' }, 'export');
});

await check('Search shows its filters and its menu', async (page) => {
  await page.keyboard.press('Control+k');
  await page.keyboard.type('buget');
  await page.waitForSelector('#search-list .row');
  await shot(page, 'cautare');
  await choose(page, '#view-more', 'Salvează ca dosar');
  same(await page.inputValue('#folder-query'), 'buget', 'folder words');
});

await check('A period typed among the words, and parts of the Știrile ProTV site', async (page) => {
  const type = async (text) => { await page.fill('#search-input', text); await until(page, (t) => search.read?.query === t && !!search.data, text); };
  const last = async () => { const { text, period, sources, subsites, sort } = (await asked(page, 'research_start')).at(-1).query; return { text, kind: period.kind, sources, subsites, sort }; };
  await page.keyboard.press('Control+k');
  await type('inundații mai 2012');
  same(await last(), { text: 'inundații', kind: 'range', sources: [], subsites: [], sort: 'relevance' }, 'words and period');
  // A month alone: everything published in it, and nothing that needs words.
  await type('mai 2012');
  same(await last(), { text: '', kind: 'range', sources: [], subsites: [], sort: 'newest' }, 'a month alone');
  same(await page.locator('#view-title').innerText(), 'Mai 2012', 'title');
  same(await page.locator('[data-smode], [data-layout], [data-dossier]').count(), 0, 'nothing about words');
  await page.click('[data-ssrc="protv"]');
  await page.click('[data-parts="search"]');
  await page.click('#menu >> text=Emisiuni');
  await page.click('#menu >> text=Inspectorul PRO');
  await until(page, () => backend.asked('research_start').at(-1).query.subsites.length === 1);
  same(await last(), { text: '', kind: 'range', sources: ['protv'], subsites: ['inspectorul-pro'], sort: 'newest' }, 'one part');
  await page.keyboard.press('Escape');
  await shot(page, 'cautare-luna');
  // Another outlet was never asked for that part: the search starts again.
  await page.click('[data-ssrc="digi24"]');
  await until(page, () => backend.asked('research_start').at(-1).query.subsites.length === 0);
  // Without the period in the text the search is about any time again.
  await type('inundații');
  same((await last()).kind, 'all', 'any time');
});

await check('A day typed in the search field', async (page) => {
  await page.evaluate(() => { backend.answers.read_search = ({ query }) => ({ day: query === '14 mai 2012' ? { title: '14 mai 2012', keywords: '' } : null, period: null, words: query }); backend.answers.date_archive = backend.slowDay; });
  await page.keyboard.press('Control+k');
  await page.keyboard.type('14 mai 2012');
  await page.waitForSelector('#day-stop');
  await page.waitForSelector('#day-body .row');
  await shot(page, 'cautare-zi');
  await page.evaluate(() => backend.finish());
  await page.waitForSelector('#day-stop', { state: 'detached' });
  same(await page.locator('#page-retry').count(), 0, 'nothing to try again');
});

await check('Online search asks once per pause, on Enter and for another outlet', async (page) => {
  await page.keyboard.press('Control+Shift+F');
  same(await page.evaluate(() => [state.view, document.activeElement.id]), ['online', 'online-input'], 'page and field');
  same((await asked(page, 'online_search')).length, 0, 'nothing is asked on its own');
  await page.keyboard.type('bugetul  statului', { delay: 15 });
  await page.waitForSelector('#online-local .row');
  await page.waitForSelector('#online-stories .row');
  same((await asked(page, 'online_search')).map(({ text, source, isExplicit }) => [text, source, isExplicit]), [['bugetul statului', null, false]], 'one request');
  same(await page.evaluate(() => [document.querySelectorAll('#online-local .row').length, document.querySelectorAll('#online-stories .row').length]), [5, 30], 'rows');
  same(await page.locator('#online-stories .from').nth(1).innerText(), 'Ziarul 1 & <fiii>', 'another outlet');
  same(await page.evaluate(() => [...document.querySelectorAll('#online-stories .meta')].slice(0, 2).map((m) => /·/.test(m.textContent))), [true, false], 'an hour only where it is known');
  await shot(page, 'cautare-online');
  // The same search again, however it is asked, makes no request.
  await page.keyboard.type(' ');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(500);
  same((await asked(page, 'online_search')).length, 1, 'the same search');
  await page.click('#online-more');
  await page.click('#online-more-local');
  same(await page.evaluate(() => [document.querySelectorAll('#online-local .row').length, document.querySelectorAll('#online-stories .row').length]), [8, 40], 'more rows');
  await page.selectOption('#online-source', 'protv');
  await until(page, () => backend.asked('online_search').length === 2);
  same((await asked(page, 'online_search')).at(-1), { token: await page.evaluate(() => onlineSearch.token), text: 'bugetul statului', source: 'protv', isExplicit: true }, 'the outlet');
  // The page is as it was left.
  await until(page, () => onlineSearch.shown?.source === 'protv');
  await view(page, 'today');
  await view(page, 'online');
  same(await page.evaluate(() => [document.querySelector('#online-input').value, document.querySelector('#online-source').value, document.querySelectorAll('#online-stories .row').length]), ['bugetul  statului ', 'protv', 30], 'kept');
  await page.click('#online-clear');
  same(await page.locator('#page .row').count(), 0, 'cleared');
});

await check('An online answer that comes too late never shows', async (page) => {
  await page.evaluate(() => {
    const real = backend.answers.online_search;
    backend.answers.online_search = (args) => (args.text === 'vechi' ? new Promise((done) => { backend.late = () => { backend.emit('online-local', { token: args.token, articles: backend.items.slice(0, 2) }); done({ stories: [], failure: 'Prea târziu.', browserUrl: '' }); }; }) : real(args));
  });
  await view(page, 'online');
  await page.fill('#online-input', 'vechi');
  await until(page, () => backend.late);
  await page.fill('#online-input', 'nou');
  await page.waitForSelector('#online-stories .row');
  same((await asked(page, 'online_stop')).length, 1, 'the old one is called off');
  await page.evaluate(() => backend.late());
  await page.waitForTimeout(100);
  same(await page.evaluate(() => [onlineSearch.shown.words, onlineSearch.failure, document.querySelectorAll('#online-local .row').length]), ['nou', null, 5], 'what is shown');
});

await check('Local results stay when the online search fails, and empty answers say what to try', async (page) => {
  await page.evaluate(() => {
    backend.working = backend.answers.online_search;
    backend.answers.online_search = async (args) => ({ ...await backend.working(args), stories: [], failure: 'Google News nu acceptă acum căutări din aplicație. Încearcă peste câteva minute sau în browser.' });
  });
  await view(page, 'online');
  await page.fill('#online-input', 'buget');
  await page.waitForSelector('#online-retry');
  same(await page.locator('#online-local .row').count(), 5, 'local rows');
  same(await page.locator('#online-years').count(), 0, 'no search of all years after a failure');
  await shot(page, 'cautare-online-refuz');
  await page.click('#online-browser');
  same(await asked(page, 'open_external'), [{ url: 'https://news.google.com/search?q=buget&hl=ro&gl=RO&ceid=RO:ro' }], 'browser');
  await page.evaluate(() => { backend.answers.online_search = backend.working; });
  await page.click('#online-retry');
  await page.waitForSelector('#online-stories .row');
  await page.selectOption('#online-source', 'digi24');
  await page.fill('#online-input', 'nimic');
  await page.waitForSelector('.empty >> text=Digi24 nu are nimic');
  await page.click('#online-any');
  await page.waitForSelector('.empty >> text=Încearcă mai puține cuvinte');
  same((await asked(page, 'online_search')).at(-1).source, null, 'without the outlet');
});

await check('"Caută în toți anii" adds what it finds, newest first, and can be stopped', async (page) => {
  await view(page, 'online');
  await page.fill('#online-input', 'buget');
  await page.click('#online-years');
  await page.waitForSelector('#online-years-stop');
  await until(page, () => onlineSearch.stories.length === 43);
  same(await page.locator('#online-head .scan').innerText().then((t) => t.replace(/\s+/g, ' ')), 'Google News: 2 din 19 intervale · se caută și în textul știrilor Oprește', 'progress');
  await shot(page, 'cautare-toti-anii');
  await page.evaluate(() => backend.lastYears());
  await page.waitForSelector('#online-years-stop', { state: 'detached' });
  same(await page.evaluate(() => [onlineSearch.stories.length, onlineSearch.stories.every((s, i, all) => !i || all[i - 1].publishedAt >= s.publishedAt), onlineSearch.stories.at(-1).title.slice(-4)]), [45, true, '2009'], 'all of them');
  same(await page.locator('#online-head .scan').innerText(), 'Google News: 19 din 19 intervale · 2 știri găsite după text', 'the end');
  // Stopped: what was found stays, and what still arrives is not added.
  await page.fill('#online-input', 'cutremur');
  await until(page, () => onlineSearch.shown?.words === 'cutremur' && !onlineSearch.years);
  await page.click('#online-years');
  await page.click('#online-years-stop');
  same((await asked(page, 'online_stop')).length, 1, 'stopped');
  await page.evaluate(() => backend.lastYears());
  same(await page.evaluate(() => onlineSearch.stories.length), 43, 'kept');
});

await check('A Reader closed at once stays closed', async (page) => {
  await page.evaluate(() => { const [s] = backend.stories; remember(state.feed.stories[0].lead, state.feed.stories[0]); openArticle(s.lead.id); closeReader(); });
  await page.waitForTimeout(400);
  same(await page.evaluate(() => [state.reader, document.querySelector('#reader').hidden]), [null, true], 'reader');
});

await check('An online result opens in the Reader once its page is known', async (page) => {
  await view(page, 'online');
  await page.fill('#online-input', 'buget');
  await page.locator('#online-stories .row').nth(1).click();
  const isOpen = () => !document.querySelector('#sheet').open && state.reader?.content && state.reader.article.id === backend.items[2].id;
  await until(page, isOpen);
  same(await asked(page, 'open_link'), [{ url: 'https://ziar1.ro/articol', save: false }], 'opened');
  same(await asked(page, 'follow_link'), [{ url: 'https://news.google.com/rss/articles/CBMi-2026-1?oc=5' }], 'followed');
  await page.keyboard.press('Escape');
  await until(page, () => !state.reader);
  await page.locator('#online-stories .row').nth(1).click();
  await until(page, () => backend.asked('open_link').length === 2);
  await until(page, isOpen);
  same((await asked(page, 'follow_link')).length, 1, 'the page is remembered');
  await page.keyboard.press('Escape');
  // "Renunță" while the link is being followed.
  await page.evaluate(() => { backend.answers.follow_link = () => new Promise(() => {}); });
  await page.locator('#online-stories .row').nth(2).click();
  await page.waitForSelector('#sheet[open] >> text=Se deschide articolul…');
  await shot(page, 'cautare-online-deschidere');
  await page.click('#sheet-cancel');
  await until(page, () => backend.asked('close_link').length === 1);
  await page.locator('#online-stories .row').nth(3).click({ button: 'right' });
  await page.click('#menu button:has-text("Copiază linkul")');
  same(await page.evaluate(() => navigator.clipboard.readText()), 'https://news.google.com/rss/articles/CBMi-2026-3?oc=5', 'link');
});

const inTab = (page, n) => page.locator('#page [data-id]').nth(n).click({ modifiers: ['Control'] });
const tabTitles = (page) => page.$$eval('#tab-bar .tab-name span:last-of-type', (all) => all.map((x) => x.textContent));
const front = (page) => page.textContent('#reader-body h1');
const readerGone = (page) => until(page, () => document.querySelector('#reader').hidden);

await check('Tabs: each keeps its text, its place and its comparison', async (page) => {
  await openStory(page, 0);
  const first = await front(page);
  await page.evaluate(() => { document.querySelector('#reader-scroll').scrollTop = 420; });
  await page.evaluate(() => openInTab(backend.stories[1].lead.id));
  await until(page, () => state.reader.content && document.querySelectorAll('.tab').length === 2);
  const second = await front(page);
  same(await tabTitles(page), [first, second], 'tabs');
  same(await page.evaluate(() => document.querySelector('#reader-scroll').scrollTop), 0, 'the new tab starts at its top');
  await page.waitForTimeout(out ? 400 : 0);
  await shot(page, 'taburi');
  await page.keyboard.press('Control+Backslash');
  await until(page, () => state.split?.content);
  await page.keyboard.press('Control+Tab');
  same(await front(page), first, 'after Ctrl+Tab');
  need(await page.isHidden('#reader-side'), 'the comparison belongs to the other tab');
  const place = await page.evaluate(() => document.querySelector('#reader-scroll').scrollTop);
  need(Math.abs(place - 420) < 3, `place ${place}`);
  await page.keyboard.press('Control+2');
  same(await front(page), second, 'after Ctrl+2');
  need(await page.isVisible('#side-body h1'), 'the comparison came back');
  same((await asked(page, 'get_article')).length, 3, 'pages asked for: two stories and a comparison');
  // Escape closes the comparison, then nothing: two tabs are open.
  await page.keyboard.press('Escape');
  need(await page.isHidden('#reader-side'), 'the comparison stays');
  await page.keyboard.press('Escape');
  same((await tabTitles(page)).length, 2, 'tabs after Escape');
  await page.click('#reader-back');
  await readerGone(page);
  await page.click('#tabs-btn:has-text("Taburi (2)")');
  same(await front(page), second, 'back to the tabs');
  need(await page.isHidden('#tabs-btn'), 'the button stays over the tabs');
  await page.keyboard.press('Control+w');
  same(await front(page), first, 'after Ctrl+W');
  need(await page.isHidden('#tab-bar'), 'one story needs no tabs');
  await page.keyboard.press('Escape');
  await readerGone(page);
  need(await page.isHidden('#tabs-btn'), 'a closed tab is still counted');
});

await check('Tabs open with Ctrl+click and the middle button, at most eight', async (page) => {
  await view(page, 'latest');
  await page.waitForSelector('.wire-item');
  for (let i = 0; i < 9; i++) {
    if (i % 2) await page.locator('#page [data-id]').nth(i).click({ button: 'middle' }); else await inTab(page, i);
    await until(page, (id) => state.reader?.article.id === id && state.reader.content, await page.locator('#page [data-id]').nth(i).getAttribute('data-id'));
    if (i < 8) { await page.click('#reader-back'); await readerGone(page); }
  }
  same(await page.locator('.tab').count(), 8, 'tabs');
  need(/Cel mult 8 taburi/.test(await page.textContent('#toast')), 'nobody says which tab was closed');
  const ids = await page.evaluate(() => tabs.list.map((t) => t.reader.article.id));
  const listed = await page.$$eval('#page [data-id]', (all) => all.slice(0, 9).map((x) => x.dataset.id));
  same(ids, listed.slice(1), 'the oldest tab went');
  // A story that is open comes in front instead of opening twice.
  await page.click('#reader-back');
  await readerGone(page);
  await inTab(page, 3);
  same(await page.evaluate(() => [tabs.list.length, state.reader.article.id]), [8, listed[3]], 'open already');
  await page.locator('.tab').nth(5).click({ button: 'middle' });
  same(await page.locator('.tab').count(), 7, 'after the middle button');
  await page.locator('.tab.active').click({ button: 'right' });
  await page.click('#menu button:has-text("Închide celelalte taburi")');
  same(await page.evaluate(() => [tabs.list.length, state.reader.article.id]), [1, listed[3]], 'the others closed');
});

await check('A page that comes late is drawn only in its own tab', async (page) => {
  await page.evaluate(() => {
    const answer = backend.answers.get_article;
    const slow = backend.stories[0].lead.url;
    backend.answers.get_article = (args) => (args.url === slow ? new Promise((done) => { backend.arrive = () => done(answer(args)); }) : answer(args));
    openInTab(backend.stories[0].lead.id);
    openInTab(backend.stories[1].lead.id);
  });
  await until(page, () => state.reader.content && backend.arrive);
  const shown = await page.innerHTML('#reader-body');
  await page.evaluate(() => backend.arrive());
  await until(page, () => tabs.list[0].reader.content);
  same(await page.innerHTML('#reader-body'), shown, 'the tab in front');
  await page.keyboard.press('Control+1');
  need(await page.locator('#reader-body [data-seg="b0"]').count(), 'the text is missing');
  same(await page.locator('#reader-body .skeleton').count(), 0, 'placeholders');
});

await check('A video stops with its tab and goes on from there', async (page) => {
  await page.evaluate(() => {
    openInTab(backend.stories[0].lead.id);
    openInTab(backend.stories[1].lead.id);
    showTab(tabs.list[0].id);
    const v = document.createElement('video');
    Object.defineProperty(v, 'currentTime', { value: 42 });
    document.querySelector('#reader-body').append(v);
    state.reader.video = v;
    showTab(tabs.list[1].id);
  });
  same(await page.locator('#reader video').count(), 0, 'players left');
  same(await page.evaluate(() => [tabs.list[0].reader.stoppedAt, tabs.list[0].reader.video]), [42, null], 'where it stopped');
});

await check('Space shows a story without leaving the list', async (page) => {
  await view(page, 'latest');
  await page.waitForSelector('.wire-item');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('j');
  const focused = () => page.evaluate(() => document.activeElement.dataset.id);
  const ids = await page.$$eval('#page [data-id]', (all) => all.map((x) => x.dataset.id));
  same(await focused(), ids[1], 'selection');
  await page.keyboard.press('Space');
  need(await page.isVisible('#quick') && await page.isHidden('#reader'), 'Space opened something else');
  await until(page, () => document.querySelectorAll('#quick-body p:not(.lead)').length >= 1 && !document.querySelector('#quick-body .spinner'));
  need(await page.locator('#quick-body p:not(.lead)').count() <= 2, 'more than two paragraphs');
  await shot(page, 'previzualizare');
  const before = (await asked(page, 'get_article')).length;
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await page.waitForTimeout(400);
  same(await page.evaluate(() => quick.id), ids[3], 'the preview follows the selection');
  same((await asked(page, 'get_article')).length - before, 1, 'pages asked for while passing');
  await page.keyboard.press('s');
  await page.waitForSelector('#quick-save:has-text("Salvat")');
  same((await asked(page, 'library_toggle_saved')).length, 1, 'saved once');
  await page.keyboard.press('Escape');
  need(await page.isHidden('#quick') && await page.isHidden('#reader'), 'Escape');
  await page.keyboard.press('k');
  same(await focused(), ids[2], 'the list keeps its place');
  await page.keyboard.press('Space');
  await page.keyboard.press('Enter');
  await until(page, () => state.reader?.content);
  same(await page.evaluate(() => state.reader.article.id), ids[2], 'opened');
  need(await page.isHidden('#quick'), 'the preview stays over the Reader');
  await page.keyboard.press('Escape');
  await readerGone(page);
  // While typing, the letters and the space are text.
  await page.focus('#search-input');
  await page.keyboard.type('jk s');
  same(await page.inputValue('#search-input'), 'jk s', 'typed');
  need(await page.isHidden('#quick'), 'a preview while typing');
});

await check('The address for the phone, as a QR code', async (page) => {
  await openStory(page, 0);
  await choose(page, '#reader-more', 'Cod QR');
  await page.waitForSelector('#sheet svg.qr');
  await shot(page, 'cod-qr');
  const { width, height } = await page.locator('#sheet svg.qr').boundingBox();
  need(width >= 200 && Math.abs(width - height) < 1, `the code is ${width} × ${height}`);
  same((await asked(page, 'qr_code')).map((a) => a.text), [await page.evaluate(() => state.reader.article.url)], 'address');
});

await check('A problem at launch stays on screen', async (page) => {
  await page.waitForSelector('#sheet[open] >> text=Baza de date a fost refăcută.');
}, { before: () => { backend.answers.startup_notice = () => 'Baza de date a fost refăcută.'; } });

for (const dark of [false, true]) {
  await check(`Letters are readable, ${dark ? 'dark' : 'light'}`, async (page) => {
    const poor = [];
    for (const v of ['today', 'briefing', 'date', 'latest', 'settings']) {
      await view(page, v);
      await page.waitForTimeout(150);
      poor.push(...await page.evaluate(worstContrast, v));
      if (dark) await shot(page, `intunecat-${v}`);
    }
    await view(page, 'online');
    await page.fill('#online-input', 'buget');
    await page.waitForSelector('#online-stories .row');
    poor.push(...await page.evaluate(worstContrast, 'online'));
    if (dark) await shot(page, 'intunecat-online');
    await openStory(page, 0);
    poor.push(...await page.evaluate(worstContrast, 'reader'));
    same([...new Set(poor)], [], 'below 4.5:1');
  }, { dark });
}

/** Every visible piece of text against the solid colour behind it. */
function worstContrast(where) {
  const parse = (c) => { const n = c.match(/[\d.]+/g).map(Number); return { r: n[0], g: n[1], b: n[2], a: n[3] ?? 1 }; };
  const over = (top, under) => ({ r: top.r * top.a + under.r * (1 - top.a), g: top.g * top.a + under.g * (1 - top.a), b: top.b * top.a + under.b * (1 - top.a), a: 1 });
  const light = ({ r, g, b }) => [r, g, b].map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)).reduce((s, v, i) => s + v * [0.2126, 0.7152, 0.0722][i], 0);
  const found = new Set();
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const el = walker.currentNode.parentElement;
    if (!walker.currentNode.textContent.trim() || !el.checkVisibility() || el.closest('.video-badge, .play-btn, .mark, option, :disabled, .read, script, style')) continue;
    const layers = [];
    for (let e = el; e; e = e.parentElement) { const c = parse(getComputedStyle(e).backgroundColor); if (c.a) layers.push(c); if (c.a === 1) break; }
    const back = layers.reverse().reduce((under, top) => over(top, under), { r: 255, g: 255, b: 255, a: 1 });
    const [a, b] = [light(over(parse(getComputedStyle(el).color), back)), light(back)].sort((x, y) => y - x);
    const ratio = (a + 0.05) / (b + 0.05);
    if (ratio < 4.5) found.add(`${where} ${el.className || el.tagName} „${el.textContent.trim().slice(0, 24)}” ${ratio.toFixed(1)}`);
  }
  return [...found];
}

await browser.close();
server.close();
console.log(failures ? `${failures} failed` : 'all passed');
process.exit(failures ? 1 : 0);
