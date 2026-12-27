// "Căutare online": what this computer has about a subject, then what Google News finds, and, only
// after a click, every year since 2008. Searches when something is typed, on Enter or when the outlet
// changes. Rust asks the sites; this file keeps the page.
// Loaded BEFORE app.js, like views.js: everything here runs only after app.js defined its helpers.
'use strict';

/** Typing rests this long before anything is asked; shorter texts are searched only on Enter. */
const ONLINE_PAUSE = 400;
const ONLINE_MIN = 2;
const ONLINE_PAGE = 30;
/** Few of these at first, so the online section stays in reach. */
const LOCAL_PREVIEW = 5;

/**
 * `pending`: the search being typed or asked, { words, source }. `shown`: the one the lists belong
 * to, with its number `shownToken`. `years`: how far "Caută în toți anii" got. `pages`: outlets'
 * pages found behind Google's links, so a second click opens at once.
 */
const onlineSearch = {
  text: '', source: '', token: 0, timer: null, pending: null, isAsking: false, shown: null, shownToken: 0,
  local: [], stories: [], localShown: LOCAL_PREVIEW, storiesShown: ONLINE_PAGE, failure: null, browserUrl: null, years: null, pages: new Map(), opening: null,
};

const typedOnline = () => ({ words: onlineSearch.text.split(/\s+/).filter(Boolean).join(' '), source: onlineSearch.source });
const isSameSearch = (a, b) => !!a && !!b && a.words === b.words && a.source === b.source;

// ---------- Searching ----------

function stopYears() {
  if (onlineSearch.years?.isRunning) onlineSearch.years = { ...onlineSearch.years, isRunning: false };
}

function cancelOnline() {
  const o = onlineSearch;
  const wasBusy = o.isAsking || o.years?.isRunning;
  o.token++;
  clearTimeout(o.timer);
  stopYears();
  Object.assign(o, { pending: null, isAsking: false });
  if (wasBusy) invoke('online_stop').catch(() => {});
}

function startOnline(asked, pause = 0, isExplicit = false) {
  const o = onlineSearch;
  cancelOnline();
  o.pending = asked;
  const { token } = o;
  o.timer = setTimeout(async () => {
    o.isAsking = true;
    const request = { token, text: asked.words, source: asked.source || null, isExplicit };
    const answer = await invoke('online_search', request).catch((e) => ({ stories: [], failure: String(e), browserUrl: null }));
    if (token !== o.token) return;
    Object.assign(o, { pending: null, isAsking: false });
    if (answer) Object.assign(o, { shown: asked, shownToken: token, stories: answer.stories, failure: answer.failure, browserUrl: answer.browserUrl });
    atRest(drawOnline);
  }, pause);
  drawOnline();
}

/** What this computer has arrives before the online answer, and takes the place of the old lists. */
function onOnlineLocal({ token, articles }) {
  const o = onlineSearch;
  if (token !== o.token || !o.pending) return;
  Object.assign(o, { shown: null, local: articles, stories: [], failure: null, years: null, localShown: LOCAL_PREVIEW, storiesShown: ONLINE_PAGE });
  atRest(drawOnline);
}

function typeOnline(text) {
  const o = onlineSearch;
  if (text === o.text) return;
  o.text = text;
  const asked = typedOnline();
  // A space at the end, or a letter typed and deleted, is the same search.
  if (isSameSearch(asked, o.pending)) { drawOnline(); return; }
  cancelOnline();
  if (!asked.words) Object.assign(o, { shown: null, local: [], stories: [], failure: null, years: null });
  else if (!isSameSearch(asked, o.shown) && [...asked.words].length >= ONLINE_MIN) startOnline(asked, ONLINE_PAUSE);
  drawOnline();
}

/** Enter: no waiting. The same search is asked again only if it failed. */
function submitOnline() {
  const o = onlineSearch;
  const asked = typedOnline();
  if (!asked.words || (isSameSearch(asked, o.pending) && o.isAsking)) return;
  if (isSameSearch(asked, o.shown) && !o.failure && !o.pending) return;
  startOnline(asked, 0, true);
}

function pickOnlineOutlet(source) {
  const o = onlineSearch;
  if (source === o.source) return;
  o.source = source;
  cancelOnline();
  const asked = typedOnline();
  if (asked.words && !isSameSearch(asked, o.shown)) startOnline(asked, 0, true);
  drawOnline();
}

/** Google News gives at most 100 stories per question: the same search, year by year. */
function searchAllYears() {
  const o = onlineSearch;
  if (!o.shown || o.pending || o.years) return;
  o.years = { isRunning: true, done: 0, total: 0, texts: { state: 'searching' }, hasFailed: false };
  invoke('online_all_years', { token: o.shownToken }).catch((e) => { stopYears(); toast(String(e)); });
  drawOnline();
}

function onOnlineYears({ token, stories, ...progress }) {
  const o = onlineSearch;
  if (token !== o.shownToken || !o.years?.isRunning) return;
  o.years = progress;
  if (stories.length) o.stories = [...o.stories, ...stories].sort((a, b) => (b.publishedAt ?? -Infinity) - (a.publishedAt ?? -Infinity));
  atRest(drawOnline);
}

// ---------- Drawing ----------

function renderOnline() {
  const o = onlineSearch;
  if (o.source && !SOURCE_IDS.includes(o.source)) o.source = '';
  setTitle('Căutare online', 'Arhiva locală și Google News', true);
  if (!$('#online-form')) {
    $('#page').innerHTML = `<form id="online-form" class="online-bar" role="search" autocomplete="off">
        <input class="field" id="online-input" type="text" maxlength="120" placeholder="Caută articole și subiecte" aria-label="Caută articole și subiecte" spellcheck="false" value="${esc(o.text)}">
        <span class="spinner" id="online-spinner"></span>
        <button type="button" class="icon-btn text" id="online-clear" title="Golește căutarea" aria-label="Golește căutarea">✕</button>
        <select class="select" id="online-source" title="Caută doar pe site-ul unei surse" aria-label="Sursa"></select></form>
      <div id="online-local"></div><div id="online-head"></div><div id="online-stories"></div>`;
    $('#online-source').innerHTML = `<option value="">Toate sursele</option>${SOURCE_IDS.map((s) => `<option value="${esc(s)}" ${s === o.source ? 'selected' : ''}>${esc(SOURCES[s].name)}</option>`).join('')}`;
    $('#online-input').focus({ preventScroll: true });
  }
  drawOnline();
}

/** Ctrl+Shift+F. Nothing is searched until something is typed. */
function showOnline() {
  if (state.view === 'online') closeReader(); else setView('online');
  $('#online-input').focus({ preventScroll: true });
  $('#online-input').select();
}

const onlineHeading = (title, count) => `<h2 class="section-title">${title}${count ? ` <small>${count.toLocaleString('ro-RO')}</small>` : ''}</h2>`;
const onlineNotice = (text, buttons) => `<div class="card-flat online-notice"><p role="status">${esc(text)}</p><div>${buttons}</div></div>`;
const ONLINE_BROWSER = '<button class="btn" id="online-browser">Deschide căutarea în browser</button>';
const ONLINE_ANY = '<button class="btn" id="online-any">Caută fără filtru de sursă</button>';

function yearsHtml() {
  const { years: y, shown, failure } = onlineSearch;
  if (!y) {
    return shown && !failure ? '<div class="scan"><button class="btn" id="online-years" title="Întreabă Google News an cu an și GDELT, care caută și în textul știrilor din 2017 încoace">Caută în toți anii, din 2008</button></div>' : '';
  }
  const texts = {
    searching: y.isRunning ? 'se caută și în textul știrilor' : 'căutarea în text a fost oprită',
    found: `${counted(y.texts.count ?? 0, 'știre găsită', 'știri găsite')} după text`,
    unavailable: 'căutarea în text (GDELT) nu răspunde acum',
  }[y.texts.state];
  return `<div class="scan">${y.isRunning ? '<span class="spinner small"></span>' : ''}<span role="status">Google News: ${y.done} din ${counted(y.total, 'interval', 'intervale')}${y.hasFailed ? ', apoi nu a mai răspuns' : ''} · ${texts}</span>
    ${y.isRunning ? '<button class="btn" id="online-years-stop">Oprește</button>' : ''}</div>`;
}

/** A result: outlet, headline and date. Nothing is loaded until it is opened. */
function onlineRow(s) {
  const when = exactWhen(s);
  return `<button class="row no-thumb" data-online="${esc(s.id)}"><div><div class="from">${s.source.startsWith('web:') ? `<strong>${esc(s.sourceName)}</strong>` : logo(s.source, 0.8)}</div>
    <h3 class="title">${highlightTerms(s.title, onlineSearch.shown?.words ?? '')}</h3>${s.summary ? `<p class="summary">${esc(s.summary)}</p>` : ''}${when ? `<div class="meta"><span>${esc(when)}</span></div>` : ''}</div></button>`;
}

function drawOnline() {
  if (state.view !== 'online' || !$('#online-form')) return;
  const o = onlineSearch;
  const isWorking = !!o.pending;
  $('#online-spinner').classList.toggle('off', !isWorking);
  $('#online-clear').hidden = !o.text;
  const more = (id, all, shown) => (all.length > shown ? `<button class="more-btn" id="${id}">Arată mai multe</button>` : '');
  fill('#online-local', o.local.length ? `${onlineHeading('Arhiva locală', o.local.length)}${rows(o.local.slice(0, o.localShown).map((a) => row(a, null, (o.shown ?? o.pending)?.words ?? '')).join(''))}${more('online-more-local', o.local, o.localShown)}` : '');
  let head = '', stories = '';
  if (o.shown && !isWorking && !o.failure && !o.local.length && !o.stories.length) {
    const name = SOURCES[o.shown.source]?.name;
    head = `<div class="empty"><strong>Niciun rezultat</strong>${name ? `${esc(name)} nu are nimic pentru această căutare.` : 'Încearcă mai puține cuvinte sau altă formă a lor.'}<br>${name ? ONLINE_ANY : ''} ${ONLINE_BROWSER}</div>${yearsHtml()}`;
  } else if (o.shown || isWorking) {
    head = onlineHeading('Rezultate online', o.stories.length) + yearsHtml();
    if (o.failure) stories = onlineNotice(o.failure, `${ONLINE_BROWSER} <button class="btn" id="online-retry">Reîncearcă</button>`);
    else if (!o.shown) stories = '<div class="scan"><span class="spinner small"></span><span role="status">Se caută online…</span></div>';
    else if (!o.stories.length) stories = onlineNotice('Nimic în plus online pentru această căutare.', `${o.shown.source ? ONLINE_ANY : ''} ${ONLINE_BROWSER}`);
    else stories = rows(o.stories.slice(0, o.storiesShown).map(onlineRow).join('')) + more('online-more', o.stories, o.storiesShown);
  } else head = '<div class="empty"><strong>Caută orice știre</strong>Rezultatele vin din arhiva locală și din Google News, doar când cauți.</div>';
  fill('#online-head', head);
  fill('#online-stories', stories);
  hydrateVisible();
}

// ---------- Opening a result ----------

/** Google's links lead on only inside a browser: Rust follows them, then the story opens in the Reader. */
async function openOnline(story, inTab = false) {
  const o = onlineSearch;
  const turn = o.opening = {};
  const isOver = () => o.opening !== turn;
  openSheet(`<p class="notice">${esc(story.sourceName)}</p><h2>${esc(story.title)}</h2>`, 'Deschide în browser', async () => { openExternal(o.pages.get(story.id) ?? story.link); });
  $('#sheet').addEventListener('close', () => {
    if (isOver()) return;
    o.opening = null;
    invoke('close_link').catch(() => {});
  }, { once: true });
  sheetStatus('Se deschide articolul…');
  try {
    const page = o.pages.get(story.id) ?? await invoke('follow_link', { url: story.link });
    if (isOver()) return;
    // The person closed the window in which Google asked something.
    if (!page) { $('#sheet').close(); return; }
    o.pages.set(story.id, page);
    const article = await invoke('open_link', { url: page, save: false });
    if (isOver()) return;
    o.opening = null;
    $('#sheet').close();
    openRead(article, inTab);
  } catch (e) { if (!isOver()) sheetStatus(String(e), true); }
}

const onlineStory = (el) => onlineSearch.stories.find((s) => s.id === el?.dataset.online);

function bindOnline() {
  const o = onlineSearch;
  document.addEventListener('input', (e) => { if (e.target.id === 'online-input') typeOnline(e.target.value); });
  document.addEventListener('submit', (e) => { if (e.target.id === 'online-form') { e.preventDefault(); submitOnline(); } });
  document.addEventListener('change', (e) => { if (e.target.id === 'online-source') pickOnlineOutlet(e.target.value); });
  document.addEventListener('contextmenu', (e) => {
    const story = onlineStory(e.target.closest('[data-online]'));
    if (!story) return;
    e.preventDefault();
    const link = o.pages.get(story.id) ?? story.link;
    showMenu([{ label: 'Deschide în Reader', run: () => openOnline(story) }, { label: 'Deschide în tab nou', hint: 'Ctrl+clic', run: () => openOnline(story, true) }, { label: 'Deschide în browser', run: () => openExternal(link) }, { label: 'Copiază linkul', run: () => copyText(link, 'Link copiat') }], e.clientX, e.clientY);
  });
  document.addEventListener('click', (e) => {
    const t = e.target.closest('button');
    if (!t) return;
    if (t.dataset.online) { const story = onlineStory(t); if (story) openOnline(story, e.ctrlKey); return; }
    switch (t.id) {
      case 'online-clear': $('#online-input').value = ''; typeOnline(''); $('#online-input').focus(); break;
      case 'online-any': $('#online-source').value = ''; pickOnlineOutlet(''); break;
      case 'online-retry': startOnline(typedOnline(), 0, true); break;
      case 'online-browser': if (o.browserUrl) openExternal(o.browserUrl); break;
      case 'online-years': searchAllYears(); break;
      case 'online-years-stop': stopYears(); invoke('online_stop').catch(() => {}); drawOnline(); break;
      case 'online-more': o.storiesShown += ONLINE_PAGE; drawOnline(); break;
      case 'online-more-local': o.localShown += ONLINE_PAGE; drawOnline(); break;
      default: break;
    }
  });
}
