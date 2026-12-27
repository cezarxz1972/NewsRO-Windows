// All-time search: period, outlets, video and "Cercetare profundă". Rust runs the search and sends
// what to show (`research` events); this file only draws it and passes on what is clicked.
// Loaded BEFORE app.js, like views.js: everything here runs only after app.js defined its helpers.
'use strict';

const ALL_TIME = { period: { kind: 'all' }, label: 'Oricând' };
/** `parts`: the chosen parts of the Știrile ProTV site. `typed`: the period read from the text, while the search keeps to it. */
const freshFilters = () => ({ sources: new Set(), parts: new Set(), mode: 'all', sort: 'relevance', when: ALL_TIME, typed: null, videoOnly: false, deep: null, timeline: false, showsOutlets: false });
/**
 * `query`: the text of the field. `words`: what is searched for, without a typed period ("inundații
 * mai 2012"); none means everything published in it. `read`: what Rust read in the text.
 * `data`: the last snapshot. `asked`: rows asked for. `appeared`: rows already reported as seen.
 * `date`: the single day typed instead of words, read by `day` (see days.js).
 */
const search = { query: '', words: '', read: null, token: 0, date: null, day: { data: null, error: null, ask: (fresh) => askTypedDay(fresh) }, data: null, asked: 0, appeared: new Set(), footSeen: false, years: null, ...freshFilters() };
const MODES = [['all', 'Toate'], ['title', 'După titlu'], ['author', 'Autori']];
const SORTS = [['relevance', 'Relevanță'], ['newest', 'Cele mai noi'], ['oldest', 'Cele mai vechi']];
let searchDebounce = null;

/** Rust waits a little more before it asks any archive. */
function scheduleSearch() {
  clearTimeout(searchDebounce);
  searchDebounce = setTimeout(runSearch, 200);
}

const selectedSources = () => [...search.sources];
const searchArgs = () => ({ text: search.words, mode: search.mode, period: search.when.period, sort: search.sort, sources: selectedSources(), videoOnly: search.videoOnly, subsites: [...search.parts] });
const steer = (command) => invoke('research_command', { token: search.token, command }).catch((e) => toast(String(e)));

/** Online again: outlets that could not be read go on from where they were. */
function retryOutlets() {
  for (const { source, state: said } of search.data?.outlets ?? []) if (said === 'failed') steer({ kind: 'retry', source });
}

async function runSearch() {
  clearTimeout(searchDebounce);
  const query = $('#search-input').value.trim();
  if (!query) { if (state.view === 'search') setView(state.lastView); return; }
  const token = ++search.token;
  if (query !== search.query) search.deep = null;
  search.appeared.clear();
  forget(search.day);
  Object.assign(search, { query, date: null, data: null, asked: 0 });
  invoke('research_end').catch(() => {});
  if (state.view !== 'search') { state.view = 'search'; highlightNav(); closeReader(); updateAutoRefresh(); }
  $('#scroller').scrollTop = 0;
  const known = search.read?.query === query ? search.read : null;
  const [read, years] = await Promise.all([known ?? invoke('read_search', { query }).catch(() => ({ day: null, period: null, words: query })), search.years ?? invoke('period_years').catch(() => null)]);
  if (token !== search.token) return;
  search.years = years;
  if (!known) takeText({ ...read, query });
  if (read.day) {
    search.date = { ...read.day };
    if (search.sort === 'relevance' && !read.day.keywords) search.sort = 'newest';
    render();
    search.day.ask([]);
    return;
  }
  render();
  // A period without words is about nothing in particular.
  if (search.words) dossierButton(search.words, '#search-dossier');
  invoke('research_start', { token, query: searchArgs(), deep: search.deep }).catch((e) => toast(String(e)));
}

/** A period typed among the words replaces the chosen one, and goes when it is deleted. */
function takeText(read) {
  if (read.period) search.when = read.period;
  else if (search.when === search.typed) search.when = ALL_TIME;
  Object.assign(search, { read, typed: read.period, words: read.words });
  // Without words nothing is more relevant than the rest.
  if (!search.words && search.sort === 'relevance') search.sort = 'newest';
}

/** A typed day ("14 august 2023") opens the archives of that day. */
function askTypedDay(fresh) {
  const { day } = search;
  return readDay(day, 'date_archive', { query: search.query, sources: selectedSources(), again: again(day, fresh) }, () => {
    search.date = day.data ?? { ...search.date, error: day.error };
    if (state.view === 'search') render();
  });
}

/** The search view was left: nothing goes on behind it, and the next search starts unfiltered. */
function endSearch() {
  if (!search.query) return;
  clearTimeout(searchDebounce);
  search.token++;
  search.appeared.clear();
  forget(search.day);
  Object.assign(search, { query: '', words: '', read: null, date: null, data: null }, freshFilters());
  invoke('research_end').catch(() => {});
}

function onResearch(update) {
  if (update.token !== search.token) return;
  search.latest = update;
  if (search.isWaiting) return;
  search.isWaiting = true;
  // Only the newest snapshot is drawn once the page stands still.
  atRest(() => {
    search.isWaiting = false;
    if (search.latest?.token !== search.token) return;
    search.data = search.latest;
    if (state.view === 'search' && !search.date) drawSearch();
  });
}

/** Outlet, order and "Doar video" only change what is shown of the running search. */
function filterSearch() {
  drawSearch();
  steer({ kind: 'filter', sort: search.sort, sources: selectedSources(), videoOnly: search.videoOnly });
}

function setPeriod(when) {
  search.when = when;
  // "decembrie 2014" at any time: the words themselves are all there is to look for.
  if (when === ALL_TIME && !search.words) search.words = search.query;
  runSearch();
}

function pickSearchOutlet(source) {
  if (source === 'all') search.sources.clear(); else if (!search.sources.delete(source)) search.sources.add(source);
  // The archives were asked only for the chosen parts of one site: other outlets need a new search.
  const isOther = search.parts.size && (search.sources.size !== 1 || !search.sources.has('protv'));
  if (isOther) search.parts.clear();
  if (search.date || isOther) runSearch(); else filterSearch();
}

/** The archives of the chosen parts are read on their own; a typed day is already here whole. */
function pickSearchParts() {
  if (search.date) { render(); return; }
  if (search.parts.size) search.sources = new Set(['protv']);
  drawSearch();
  clearTimeout(searchDebounce);
  searchDebounce = setTimeout(runSearch, 450);
}

const searchTitle = () => (search.words ? `„${search.words}”` : search.when.title ?? `Anul ${search.when.label}`);

/** Everything a journalist signed, at any time. */
function searchAuthor(name) {
  Object.assign(search, freshFilters(), { mode: 'author', sort: 'newest' });
  search.query = '';
  $('#search-input').value = name;
  runSearch();
}

// ---------- Drawing ----------

/** Untouched parts stay as they are: an open menu or a picture is not rebuilt at every snapshot. */
function fill(selector, html) {
  const el = $(selector);
  if (!el || el.drawn === html) return;
  const at = el.contains(document.activeElement) ? document.activeElement.id : '';
  el.innerHTML = html;
  el.drawn = html;
  // The keyboard stays on the button or field it was on.
  if (at) document.getElementById(at)?.focus({ preventScroll: true });
}

const pill = (attributes, isOn, html) => `<button class="pill ${isOn ? 'active' : ''}" aria-pressed="${!!isOn}" ${attributes}>${html}</button>`;

/** One pill per outlet; none chosen means all of them. `name`: the data attribute that is clicked. `parts`: the menu beside Știrile ProTV. */
function outletChips(name, chosen, total = null, count = () => null, isFailed = () => false, parts = '') {
  const n = (x) => (x == null ? '' : ` (${x})`);
  return `<div class="pills" role="group" aria-label="Surse">${pill(`data-${name}="all"`, !chosen.size, `Toate${n(total)}`)}${SOURCE_IDS.map((s) =>
    pill(`data-${name}="${esc(s)}"${isFailed(s) ? ' title="Arhiva nu a răspuns"' : ''}`, chosen.has(s), `${mark(s)}${esc(SOURCES[s].name)}${n(count(s))}${isFailed(s) ? ' ⚠' : ''}`) + (s === 'protv' ? parts : '')).join('')}</div>`;
}

const sortMenu = () => `<select class="select" id="search-sort" aria-label="Sortare">${SORTS.map(([k, label]) => `<option value="${k}" ${search.sort === k ? 'selected' : ''}>${label}</option>`).join('')}</select>`;

function periodBar() {
  const { period, label } = search.when;
  const { recent = [], older = [] } = search.years ?? {};
  const chosen = period.kind === 'year' ? period.year : null;
  return `<div class="pills" role="group" aria-label="Perioada">${pill('data-year="all"', period.kind === 'all', 'Oricând')}${recent.map((y) => pill(`data-year="${y}"`, chosen === y, y)).join('')}
    <select class="select pill-select ${older.includes(chosen) ? 'active' : ''}" id="search-year" aria-label="Alt an"><option value="">Alt an…</option>${older.map((y) => `<option value="${y}" ${chosen === y ? 'selected' : ''}>${y}</option>`).join('')}</select>
    ${pill('id="search-range"', period.kind === 'range', period.kind === 'range' ? `${esc(label)} ✎` : 'Interval de date…')}</div>`;
}

function renderSearch() {
  $('#toolbar-actions').innerHTML = sortMenu();
  if (search.date) { renderDateSearch(); return; }
  if (!$('#search-list')) {
    $('#page').innerHTML = `<div class="pills"><span class="group" id="search-kind"></span><span id="search-dossier"></span></div>
      <div id="search-filters"></div><div id="search-status"></div><div id="timeline"></div><div class="rows" id="search-list"></div><div id="search-foot"></div>`;
    search.footSeen = false;
    seenRows.disconnect();
    seenRows.observe($('#search-foot'));
  }
  drawSearch();
}

function drawSearch() {
  const d = search.data;
  const byAuthor = !!search.words && search.mode === 'author';
  const where = search.parts.size ? `Știrile ProTV · ${partsTitle(search.parts)}` : !search.words ? 'tot ce s-a publicat' : byAuthor ? 'articolele semnate' : 'în toate arhivele';
  setTitle(byAuthor ? search.words : searchTitle(), search.words ? `${where} · ${search.when.label}` : where, true);
  // Without words there is nothing to match, and no single subject to follow day by day.
  fill('#search-kind', !search.words ? '' : `${byAuthor ? `<span class="date-pill">Autor: ${esc(search.words)}<button id="search-clear" title="Închide filtrul" aria-label="Închide filtrul">✕</button></span>` : ''}${MODES.map(([k, label]) => pill(`data-smode="${k}"`, search.mode === k, label)).join('')}
    <span class="divider"></span>${pill('data-layout="list"', !search.timeline, 'Listă')}${pill('data-layout="timeline"', search.timeline, 'Cronologie')}`);
  const outlet = (s) => d?.outlets.find((o) => o.source === s);
  fill('#search-filters', `${periodBar()}<div class="pills">${pill('id="search-video"', search.videoOnly, `${PLAY}Doar video`)}${pill('id="search-deep" title="Citește mai adânc în arhive: mai multe pagini și anii trecuți"', d?.isDeep ?? search.deep, 'Cercetare profundă')}</div>
    ${outletChips('ssrc', search.sources, d?.total, (s) => outlet(s)?.count, (s) => outlet(s)?.state === 'failed', partsButton('search', search.sources, search.parts))}`);
  fill('#search-status', statusHtml(d));
  const isTimeline = search.timeline && !!search.words;
  $('#search-list').hidden = $('#search-foot').hidden = isTimeline;
  $('#timeline').hidden = !isTimeline;
  if (isTimeline) { showSearchTimeline(); return; }
  drawRows($('#search-list'), d?.articles ?? []);
  fill('#search-foot', footHtml(d));
  if (picking.on) drawTicks();
  askForMore();
}

function statusHtml(d) {
  if (!d) return '';
  const failed = d.outlets.filter((o) => o.state === 'failed').length;
  const label = !failed ? 'Pe surse' : failed === 1 ? '⚠ O sursă nu a răspuns' : `⚠ ${failed} surse nu au răspuns`;
  const checking = d.checking ? `<span>${d.checking === 1 ? 'încă una se verifică' : `încă ${d.checking} se verifică`}</span>` : '';
  const outlets = search.showsOutlets ? `<div class="card-flat outlets">${d.outlets.map((o) => `<div class="outlet">${mark(o.source)}<strong>${esc(SOURCES[o.source]?.name)}</strong><span class="grow">${esc(o.text)}</span><span>${o.count}</span>
    ${o.state === 'failed' ? `<button class="btn" data-sretry="${esc(o.source)}">Reîncearcă</button>` : ''}</div>`).join('')}</div>` : '';
  return `<div class="scan">${d.progress ? `<span class="spinner small"></span><span role="status">${esc(d.progress)}</span><button class="btn" id="search-stop">Oprește</button>` : d.found ? `<span role="status">${esc(d.summary)}</span>` : ''}${checking}
    <button class="btn end" id="search-outlets" aria-expanded="${search.showsOutlets}">${label}</button></div>${outlets}`;
}

function footHtml(d) {
  const waiting = '<div class="skeleton sk-line"></div>'.repeat(4);
  if (!d) return waiting;
  const isBusy = d.progress || d.checking;
  if (!d.found && isBusy) return waiting;
  const older = d.canLoadOlder && d.articles.length >= d.found
    ? `<button class="more-btn" id="search-older" ${d.isLoadingOlder ? 'disabled' : ''}>${d.isLoadingOlder ? 'Se încarcă…' : 'Încarcă articole mai vechi'}</button>` : '';
  return (d.found ? '' : emptyHtml(d)) + older;
}

/** An empty list proves nothing about an outlet that could not be read. */
function emptyHtml(d) {
  const failed = d.outlets.filter((o) => o.state === 'failed').map((o) => o.source);
  const unread = failed.length ? ` Nu au putut fi citite acum: ${failed.map((s) => SOURCES[s]?.name).join(', ')}.` : '';
  const empty = (title, text, action, label) => `<div class="empty"><strong>${esc(title)}</strong>${esc(text)}<br><button class="btn" ${action}>${label}</button></div>`;
  const silent = failed.find((s) => search.sources.has(s));
  if (silent) return empty(`${SOURCES[silent]?.name} nu a răspuns`, 'Arhiva acestei surse nu a putut fi citită acum.', `data-sretry="${esc(silent)}"`, 'Reîncearcă');
  if (search.parts.size) return empty('Niciun rezultat', `${partsTitle(search.parts)} nu are nimic pentru această căutare.`, 'id="search-whole-site"', 'Caută pe tot site-ul Știrile ProTV');
  if (search.sources.size) return empty('Niciun rezultat', 'Sursa aleasă nu are nimic pentru această căutare.', 'data-ssrc="all"', 'Caută în toate sursele');
  if (search.videoOnly) return empty('Niciun videoclip', `Nicio știre găsită nu are un videoclip al ei.${unread}`, 'id="search-any"', 'Arată toate știrile');
  if (search.when.period.kind !== 'all') return empty('Niciun rezultat', `Nu am găsit nimic în perioada ${search.when.label}.${unread}`, 'data-year="all"', 'Caută oricând');
  if (search.mode === 'author') return empty('Niciun rezultat', `Nicio știre semnată cu acest nume.${unread}`, 'data-smode="all"', 'Caută peste tot');
  return empty('Niciun rezultat', `Încearcă mai puține cuvinte sau altă formă a lor.${unread}`, 'id="search-clear"', 'Șterge căutarea');
}

/** Rows that did not change keep their element (picture, focus, place under the pointer). */
function drawRows(box, articles) {
  const wanted = new Set(articles.map((a) => a.id));
  const known = new Map();
  for (const el of [...box.children]) if (wanted.has(el.dataset.id)) known.set(el.dataset.id, el); else el.remove();
  const template = document.createElement('template');
  let next = box.firstElementChild;
  for (const a of articles) {
    const html = row(a, null, search.words);
    let el = known.get(a.id);
    if (el?.drawn !== html) {
      template.innerHTML = html;
      const fresh = template.content.firstElementChild;
      fresh.drawn = html;
      seenRows.observe(fresh);
      if (el) {
        if (next === el) next = fresh;
        seenRows.unobserve(el);
        el.replaceWith(fresh);
      }
      el = fresh;
    }
    if (el === next) next = next.nextElementSibling; else box.insertBefore(el, next);
  }
}

// ---------- What scrolls into view ----------

let reportTimer = null;
const newlySeen = new Set();
/** Rows on screen are read first (exact date, byline, video); the end of the list asks for more. */
const seenRows = new IntersectionObserver((entries) => {
  for (const e of entries) {
    if (e.target.id === 'search-foot') { search.footSeen = e.isIntersecting; askForMore(); continue; }
    const id = e.target.dataset.id;
    if (e.isIntersecting && !search.appeared.has(id)) { search.appeared.add(id); newlySeen.add(id); }
  }
  if (!newlySeen.size) return;
  clearTimeout(reportTimer);
  reportTimer = setTimeout(() => {
    const ids = [...newlySeen];
    newlySeen.clear();
    if (state.view === 'search' && search.data) steer({ kind: 'appeared', ids });
  }, 250);
}, { root: document.querySelector('#scroller'), rootMargin: '300px 0px' });

function askForMore() {
  const d = search.data;
  if (!d || !search.footSeen || (search.timeline && search.words) || d.articles.length >= d.found || search.asked > d.articles.length) return;
  search.asked = d.articles.length + 60;
  steer({ kind: 'show', count: search.asked });
}

/** The app was hidden: what was on screen may still wait to be read. */
function rowsAskedAgain() {
  search.appeared.clear();
  for (const el of $$('#search-list > .row')) { seenRows.unobserve(el); seenRows.observe(el); }
}

function showSearchTimeline() {
  // Asked again once the archives are read: they brought more articles.
  const query = { ...searchArgs(), sort: line.oldest ? 'oldest' : 'newest' };
  const key = JSON.stringify([query, !!search.data?.progress]);
  if (line.query === key && line.data) { if (!$('#timeline').firstElementChild) drawTimeline(); return; }
  if (line.query === key) return;
  line.query = key;
  loadTimeline({ query });
}

// ---------- "Interval de date…" ----------

const UNKNOWN_PERIOD = 'Nu am recunoscut perioada. Încearcă „mai 2022”, „14.08.2023” sau „1.03.2021 - 15.03.2021”.';

function openPeriodSheet() {
  const { period } = search.when;
  const iso = (d) => `${d.year}-${String(d.month).padStart(2, '0')}-${String(d.day).padStart(2, '0')}`;
  const today = isoDay(Date.now());
  const from = period.kind === 'range' ? iso(period.from) : period.kind === 'year' ? `${period.year}-01-01` : '';
  const to = period.kind === 'range' ? iso(period.to) : period.kind === 'year' ? `${period.year}-12-31` : '';
  const isDay = period.kind === 'range' && from === to;
  openSheet(`<h2>Interval de date</h2>
    <input class="field" id="period-text" type="text" maxlength="80" placeholder="Scrie o perioadă: mai 2022 sau 14.08.2023" aria-label="Scrie o perioadă" spellcheck="false" autocomplete="off">
    <label class="toggle"><span>O singură zi</span><input type="checkbox" id="period-day" ${isDay ? 'checked' : ''}></label>
    <label><span id="period-from-label">${isDay ? 'Ziua' : 'De la'}</span><input class="field" id="period-from" type="date" min="${FIRST_DAY}" max="${today}" value="${from}"></label>
    <label id="period-to-row" ${isDay ? 'hidden' : ''}>Până la<input class="field" id="period-to" type="date" min="${FIRST_DAY}" max="${period.kind === 'year' && to > today ? to : today}" value="${to}"></label>`,
  'Aplică', async () => {
    const day = (id) => $(id).value.split('-').reverse().join('.');
    const [first, last] = [day('#period-from'), $('#period-day').checked ? '' : day('#period-to')];
    const text = $('#period-text').value.trim() || [first, last].filter(Boolean).join(' - ');
    const found = text && await invoke('parse_period', { text });
    if (!found) throw UNKNOWN_PERIOD;
    setPeriod(found);
  });
  $('#period-day').addEventListener('change', (e) => {
    $('#period-to-row').hidden = e.target.checked;
    $('#period-from-label').textContent = e.target.checked ? 'Ziua' : 'De la';
  });
  // The last thing filled in counts.
  for (const id of ['#period-from', '#period-to']) $(id).addEventListener('input', () => { $('#period-text').value = ''; });
}

// ---------- Wiring ----------

function bindSearch() {
  document.addEventListener('click', (e) => {
    const t = e.target.closest('button');
    if (!t) return;
    const d = t.dataset;
    if (d.smode) {
      if (d.smode === search.mode) return;
      search.mode = d.smode;
      if (d.smode === 'author' && search.sort === 'relevance') search.sort = 'newest';
      runSearch();
    } else if (d.year) setPeriod(d.year === 'all' ? ALL_TIME : { period: { kind: 'year', year: Number(d.year) }, label: d.year });
    else if (d.layout) { search.timeline = d.layout === 'timeline'; render(); }
    else if (d.ssrc) pickSearchOutlet(d.ssrc);
    else if (d.parts === 'search') openPartsMenu(t, search.parts, () => search.date?.subsiteCounts, pickSearchParts);
    else if (d.sretry) steer({ kind: 'retry', source: d.sretry });
    else switch (t.id) {
      case 'search-range': openPeriodSheet(); break;
      case 'search-video': search.videoOnly = !search.videoOnly; filterSearch(); break;
      case 'search-whole-site': search.parts.clear(); runSearch(); break;
      case 'search-any': search.videoOnly = false; filterSearch(); break;
      case 'search-deep':
        search.deep = !(search.data?.isDeep ?? search.deep);
        steer({ kind: 'deep', isOn: search.deep });
        break;
      case 'search-stop': steer({ kind: 'stop' }); break;
      case 'search-older': steer({ kind: 'older' }); break;
      case 'search-outlets': search.showsOutlets = !search.showsOutlets; drawSearch(); break;
      case 'search-clear': $('#search-input').value = ''; runSearch(); break;
      case 'day-prev': $('#search-input').value = search.date.previousQuery; runSearch(); break;
      case 'day-next': if (search.date.nextQuery) { $('#search-input').value = search.date.nextQuery; runSearch(); } break;
      default: break;
    }
  });
  document.addEventListener('change', (e) => {
    if (e.target.id === 'search-sort') {
      search.sort = e.target.value;
      if (search.date) render(); else filterSearch();
    } else if (e.target.id === 'search-year' && e.target.value) setPeriod({ period: { kind: 'year', year: Number(e.target.value) }, label: e.target.value });
  });
}

// ---------- A single day ----------

function score(a, query) {
  const terms = fold(query).split(' ').filter(Boolean);
  const title = fold(a.title), author = fold(a.author ?? ''), summary = fold(a.summary);
  const phrase = terms.join(' ');
  let s = (title.includes(phrase) ? 6 : 0) + (author.includes(phrase) ? 5 : 0);
  for (const t of terms) s += (title.includes(t) ? 2 : 0) + (author.includes(t) ? 1.5 : 0) + (summary.includes(t) ? 0.5 : 0);
  return s;
}

function sortList(list, query) {
  const copy = [...list];
  if (search.sort === 'newest') return copy.sort((a, b) => b.publishedAt - a.publishedAt);
  if (search.sort === 'oldest') return copy.sort((a, b) => a.publishedAt - b.publishedAt);
  return copy.sort((a, b) => score(b, query) - score(a, query) || b.publishedAt - a.publishedAt);
}

function renderDateSearch() {
  const d = search.date;
  const articles = d.articles && (search.parts.size ? d.articles.filter((a) => isInParts(a, search.parts)) : d.articles);
  const counts = {};
  for (const a of d.articles ?? []) counts[a.source] = (counts[a.source] ?? 0) + 1;
  setTitle('Arhivă', [d.keywords && `„${d.keywords}”`, search.parts.size && `Știrile ProTV · ${partsTitle(search.parts)}`].filter(Boolean).join(' · '), true);
  const when = `<span class="date-pill">📅 Arhiva: ${esc(d.title)}</span>
    <span class="day-nav"><button class="btn" id="day-prev" ${d.previousQuery ? '' : 'disabled'}>◀ Ziua anterioară</button>
    <button class="btn" id="day-next" ${d.nextQuery ? '' : 'disabled'}>Ziua următoare ▶</button></span>`;
  const chips = outletChips('ssrc', search.sources, d.articles?.length, (s) => (d.articles ? counts[s] ?? 0 : null), (s) => isFailure(d.statuses?.[s]), partsButton('search', search.sources, search.parts));
  let status = '', body = '';
  if (d.error) status = retryNotice(d.error);
  else if (!d.articles) body = '<div class="skeleton sk-line"></div>'.repeat(8);
  else {
    const list = sortList(articles, d.keywords || '');
    status = `${dayStatus(d)}
      <div class="search-section"><span>${counted(list.length, 'articol', 'articole')}</span><span>${esc(d.title)}</span></div>`;
    body = list.length ? rows(list.slice(0, 400).map((a) => row(a, null, d.keywords)).join(''))
      : d.isLoading ? '<div class="skeleton sk-line"></div>'.repeat(8) : '<div class="empty"><strong>Niciun articol găsit</strong>Încearcă altă zi sau alte surse.</div>';
  }
  dayPage(when, chips, status, body);
}
