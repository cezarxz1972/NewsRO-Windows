// NewsRO views and helpers that sit on top of app.js: quick filters, hydration events, Briefing,
// Ediție pe dată, Settings, the Reader's find bar and the copy / context menus.
// Loaded BEFORE app.js; everything here only runs on events, after app.js has defined its helpers.
'use strict';

// ---------- Quick filters + read state ----------

/** Real ISO date (yyyy-mm-dd) in Bucharest time, for <input type=date> and the archive. */
const isoDate = (ms) => new Intl.DateTimeFormat('en-CA', { timeZone: TZ, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(ms));

const softChecked = new Set();

async function refreshSoft(articles) {
  const fresh = articles.filter((a) => !softChecked.has(a.id));
  if (!fresh.length) return;
  fresh.forEach((a) => softChecked.add(a.id));
  try {
    const [soft, bait] = await Promise.all([invoke('soft_ids', { articles: fresh }), invoke('clickbait_ids', { articles: fresh })]);
    soft.forEach((id) => state.soft.add(id));
    bait.forEach((id) => state.clickbait.add(id));
  } catch { /* the filter simply shows everything */ }
}

function toggleFilter(key) {
  state.filters[key] = !state.filters[key];
  invoke('set_setting', { key: 'quickFilters', value: JSON.stringify(state.filters) }).catch(() => {});
  render();
}

function markRead(id, read) {
  if (read === state.read.has(id)) return;
  if (read) state.read.add(id); else state.read.delete(id);
  invoke('set_read', { id, read }).catch(() => {});
  refreshFoldersSoon();
  $$(`[data-id="${CSS.escape(id)}"]`).forEach((el) => el.classList.toggle('read', read));
}

// ---------- Hydration (authors + exact dates), pushed live ----------

const hydrateSent = new Set();
let hydrateReset = true;

function resetHydration() { hydrateReset = true; hydrateSent.clear(); }

const looksLikePerson = (q) => {
  const words = q.trim().split(/\s+/);
  return words.length >= 2 && words.length <= 4 && words.every((w) => /^\p{Lu}[\p{L}'-]+$/u.test(w));
};

function hydrationTargets() {
  const v = state.view;
  if (v === 'search' && !search.date) return [...search.local, ...search.remote];
  if (v === 'search') return search.date?.articles ?? [];
  if (v === 'date') return state.edition.data?.articles ?? [];
  if (v === 'latest') return (state.latest?.items ?? []).slice(0, state.latestShown);
  return $$('#page [data-id]').slice(0, 60).map((el) => state.lookup.get(el.dataset.id)?.article).filter(Boolean);
}

/** PRIORITY 1: every loaded search / date-edition result and the visible cards. */
function hydrateVisible(reset = false) {
  if (!state.active || document.visibilityState !== 'visible') return;
  if (reset === true) resetHydration();
  const fresh = hydrationTargets().filter((a) => !hydrateSent.has(a.id) && (!a.author || !hasTime(a)));
  if (!fresh.length) return;
  fresh.forEach((a) => hydrateSent.add(a.id));
  let wanted = null;
  if (state.view === 'search' && !search.date) {
    if (search.mode === 'author' || looksLikePerson(search.query)) wanted = { kind: 'author', text: search.query };
    else if (search.mode !== 'title') wanted = { kind: 'topic', text: search.query };
  }
  const args = { articles: fresh.slice(0, 400), wanted, reset: hydrateReset };
  hydrateReset = false;
  invoke('hydrate_visible', args).catch(() => {});
}

function patchLists(id, fn) {
  const lists = [state.latest?.items, search.local, search.remote, search.date?.articles, state.edition.data?.articles];
  for (const list of lists) list?.filter((x) => x.id === id).forEach(fn);
  for (const st of [...(state.feed?.stories ?? []), ...(state.edition.data?.stories ?? [])]) {
    for (const a of [st.lead, ...st.related]) if (a.id === id) fn(a);
  }
  const known = state.lookup.get(id);
  if (known) fn(known.article);
  if (state.reader?.article.id === id) fn(state.reader.article);
}

function applyHydrated({ article, evicted }) {
  const id = article.id;
  const sel = `[data-id="${CSS.escape(id)}"]`;
  if (evicted) {
    search.local = search.local.filter((a) => a.id !== id);
    search.remote = search.remote.filter((a) => a.id !== id);
    $$(`#page ${sel}`).forEach((el) => el.remove());
    return;
  }
  const row = state.latest?.items.find((x) => x.id === id);
  const before = row && `${row.publishedAt}|${isUndated(row)}`;
  patchLists(id, (a) => Object.assign(a, {
    author: article.author ?? a.author,
    publishedAt: article.publishedAt,
    precision: article.precision ?? a.precision,
    outletUpdatedAt: article.outletUpdatedAt ?? a.outletUpdatedAt,
    contentUpdatedAt: article.contentUpdatedAt ?? a.contentUpdatedAt,
    previousTitle: article.previousTitle ?? a.previousTitle,
    previousSummary: article.previousSummary ?? a.previousSummary,
    title: article.title || a.title,
    summary: article.summary || a.summary,
    imageUrl: article.imageUrl ?? a.imageUrl,
  }));
  const a = article;
  const aid = CSS.escape(id);
  if (a.author) {
    $$(`[data-aid="${aid}"]`).forEach((el) => {
      el.textContent = a.author;
      el.dataset.author = a.author;
      el.title = 'Toate articolele autorului';
      el.classList.add('link');
    });
    $$(`[data-aid-sep="${aid}"]`).forEach((el) => { el.hidden = false; });
  }
  $$(`[data-when="${aid}"]`).forEach((el) => {
    if (el.classList.contains('wire-time')) {
      el.innerHTML = wireTime(a);
    } else {
      el.innerHTML = a.precision === 'unknown' ? '<span class="verifying">Se verifică data…</span>' : exactView() ? esc(exactWhen(a)) : a.precision === 'day' ? esc(monthShort.format(a.publishedAt)) : esc(ago(a.publishedAt));
    }
  });
  $$(`[data-wire-meta="${aid}"]`).forEach((el) => { el.innerHTML = wireMeta(row ?? a); });
  $$(`[data-updated="${aid}"]`).forEach((el) => { el.innerHTML = updatedPill(row ?? a); });
  // A corrected time moves the row to its place.
  if (row && before !== `${row.publishedAt}|${isUndated(row)}`) replaceLatestSoon();
  $$(`#page ${sel} .title, #page ${sel} .wire-title`).forEach((el) => { if (a.title && el.textContent !== a.title && !el.querySelector('mark')) el.textContent = a.title; });
}

function replaceLatestSoon() {
  clearTimeout(replaceLatestSoon.timer);
  replaceLatestSoon.timer = setTimeout(() => {
    if (!state.latest) return;
    sortWire(state.latest.items);
    if (state.view === 'latest') atRest(() => { if (state.view === 'latest') renderLatest(); });
  }, 400);
}

// ---------- Edits of the Latest rows on screen ----------

const EDITS_ON_PAGE = new Set(['protv', 'observator', 'kanald']);

/** These outlets print their edit time only on the article page; Rust reads each at most once in 15 minutes. */
function checkEditsSoon() {
  if (state.view !== 'latest') return;
  clearTimeout(checkEditsSoon.timer);
  checkEditsSoon.timer = setTimeout(() => {
    if (state.view !== 'latest' || !state.active || document.visibilityState !== 'visible') return;
    const articles = $$('#page .wire-item').filter((el) => {
      const box = el.getBoundingClientRect();
      return box.bottom > 0 && box.top < innerHeight;
    }).map((el) => state.lookup.get(el.dataset.id)?.article)
      .filter((a) => a && EDITS_ON_PAGE.has(a.source) && hasTime(a) && Date.now() - a.publishedAt < 86400000);
    if (articles.length) invoke('check_edits', { articles }).catch(() => {});
  }, 600);
}

// ---------- An outlet that asks for a check in a browser ----------

function onSiteImported({ source, count }) {
  toast(`${SOURCES[source]?.name ?? ''}: am preluat ${count} ${count === 1 ? 'știre' : count % 100 > 0 && count % 100 < 20 ? 'știri' : 'de știri'} din pagina deschisă.`);
  loadFeed(false);
  if (state.latest) loadLatest();
}

// Kept for the Reader (it learns the byline from the opened page).
function applyAuthor(id, author) {
  const known = state.lookup.get(id);
  if (known) applyHydrated({ article: { ...known.article, author }, evicted: false });
}

function searchAuthor(name) {
  search.mode = 'author';
  search.sort = 'newest';
  $('#search-input').value = name;
  runSearch();
}

function onScanProgress(p) {
  if (!search.scan?.running) return;
  search.scan = { ...search.scan, page: p.page, maxPages: p.maxPages, found: p.found };
  const el = $('#scan-text');
  if (el) el.textContent = `Se scanează arhiva: pagina ${p.page}/${p.maxPages} · ${p.found} rezultate`;
}

// ---------- Context menu + copy menu ----------

function showMenu(items, x, y) {
  const m = $('#menu');
  m.innerHTML = items.map((i) => (i === '-' ? '<hr>' : `<button role="menuitem" data-menu="${i.id}">${esc(i.label)}</button>`)).join('');
  m.hidden = false;
  const w = m.offsetWidth, h = m.offsetHeight;
  m.style.left = `${Math.max(8, Math.min(x, innerWidth - w - 8))}px`;
  m.style.top = `${Math.max(8, Math.min(y, innerHeight - h - 8))}px`;
}

function hideMenu(e) {
  const m = $('#menu');
  if (m.hidden || e?.target.closest?.('#menu')) return;
  m.hidden = true;
  state.menuTarget = null;
}

async function openContextMenu(id, x, y) {
  const found = state.lookup.get(id) ?? (state.reader?.article.id === id ? { article: state.reader.article } : null);
  if (!found) return;
  const saved = await invoke('library_is_saved', { id }).catch(() => false);
  state.menuTarget = found.article;
  const read = state.read.has(id);
  showMenu([
    { id: 'open', label: 'Deschide' },
    { id: read ? 'unread' : 'read', label: read ? 'Marchează ca necitit' : 'Marchează ca citit' },
    { id: 'save', label: saved ? 'Elimină din salvate' : 'Salvează' },
    '-',
    ...((found.story?.sourceCount ?? 0) > 1 ? [{ id: 'compare', label: `Compară relatările: ${found.story.sourceCount} surse` }] : []),
    { id: 'timeline', label: 'Evoluția subiectului' },
    '-',
    { id: 'c-reference', label: 'Copiază citarea' },
    { id: 'c-link', label: 'Copiază linkul Markdown' },
    { id: 'browser', label: 'Deschide în browser' },
  ], x, y);
}

function openCopyMenu() {
  const r = state.reader;
  if (!r) return;
  state.menuTarget = r.article;
  const box = $('#reader-copy').getBoundingClientRect();
  showMenu([
    { id: 'c-reference', label: 'Citare: Titlu — Autor, Sursă (DD.MM.YYYY HH:mm) | URL' },
    { id: 'c-link', label: 'Link Markdown' },
    { id: 'c-text', label: 'Text curat' },
    '-',
    { id: 'export', label: 'Exportă Markdown (.md)…' },
    '-',
    { id: 'wayback', label: 'Arhivă Wayback' },
  ], box.left - 260, box.bottom + 6);
}

async function copyText(text, done) {
  try { await navigator.clipboard.writeText(text); toast(done); } catch { toast('Nu am putut copia în clipboard.'); }
}

async function menuAction(action) {
  const a = state.menuTarget;
  $('#menu').hidden = true;
  if (!a) return;
  try {
    if (action === 'open') openArticle(a.id);
    else if (action === 'read') markRead(a.id, true);
    else if (action === 'unread') markRead(a.id, false);
    else if (action === 'browser') openExternal(a.url);
    else if (action === 'compare') openComparison(a.id);
    else if (action === 'timeline') openTimeline(a);
    else if (action === 'wayback') { $('#wayback')?.scrollIntoView({ block: 'center' }); findArchived(); }
    else if (action === 'save') {
      const saved = await invoke('library_toggle_saved', { article: a });
      state.savedCount += saved ? 1 : -1;
      $('#saved-count').textContent = state.savedCount > 0 ? state.savedCount : '';
      if (state.reader?.article.id === a.id) setSaved(saved);
      toast(saved ? 'Salvat în Bibliotecă' : 'Eliminat din salvate');
      if (state.view === 'saved') render();
    } else if (action.startsWith('c-')) {
      const kind = { 'c-reference': 'reference', 'c-link': 'link', 'c-text': 'text' }[action];
      copyText(await invoke('citation', { kind, article: a }), 'Copiat');
    } else if (action === 'export') {
      const text = await invoke('citation', { kind: 'text', article: a });
      const path = await invoke('save_markdown', { name: a.title.slice(0, 80), content: text });
      if (path) toast('Exportat: ' + path);
    }
  } catch (e) { toast(String(e)); }
}

// ---------- Reader: find in article (Ctrl+F) ----------

const find = { matches: [], index: -1, marks: [], originals: new Map(), timer: null };

function openFind() {
  if (!state.reader) return;
  const bar = $('#find-bar');
  bar.hidden = false;
  const input = $('#find-input');
  const sel = String(getSelection?.() ?? '').trim();
  if (sel && sel.length < 80) input.value = sel;
  input.focus();
  input.select();
  runFind();
}

function clearHighlights() {
  for (const [el, text] of find.originals) el.textContent = text;
  find.originals.clear();
  find.marks = [];
}

function closeFind() {
  const bar = $('#find-bar');
  if (bar.hidden) return;
  bar.hidden = true;
  clearHighlights();
  Object.assign(find, { matches: [], index: -1 });
  $('#find-count').textContent = '';
}

function segElement(seg) {
  const key = seg.kind === 'title' ? 't' : seg.kind === 'lead' ? 'l' : `b${seg.index}`;
  return $(`#reader-body [data-seg="${key}"]`);
}

async function runFind() {
  clearTimeout(find.timer);
  const r = state.reader;
  const q = $('#find-input').value;
  clearHighlights();
  find.matches = [];
  find.index = -1;
  if (!r || !q) { $('#find-count').textContent = ''; return; }
  let matches = [];
  try { matches = await invoke('find_in_article', { url: r.archived?.url ?? r.article.url, query: q, exact: $('#find-exact').checked, title: r.article.title, summary: r.article.summary }); } catch { /* none */ }
  if (state.reader !== r || $('#find-input').value !== q) return;
  find.matches = matches;
  // Wrap matches segment by segment; UTF-16 offsets from Rust equal JS string indices.
  const bySeg = new Map();
  for (const m of matches) {
    const el = segElement(m.segment);
    if (!el) continue;
    if (!bySeg.has(el)) bySeg.set(el, []);
    bySeg.get(el).push(m);
  }
  for (const [el, list] of bySeg) {
    const text = el.textContent;
    find.originals.set(el, text);
    let html = '', at = 0;
    for (const m of list.sort((a, b) => a.start - b.start)) {
      html += esc(text.slice(at, m.start)) + `<mark class="find">${esc(text.slice(m.start, m.start + m.len))}</mark>`;
      at = m.start + m.len;
    }
    el.innerHTML = html + esc(text.slice(at));
  }
  find.marks = $$('#reader-body mark.find');
  if (find.marks.length) stepFind(1, true);
  else $('#find-count').textContent = '0 / 0';
}

function stepFind(dir, first = false) {
  const n = find.marks.length;
  if (!n) return;
  find.index = first ? 0 : (find.index + dir + n) % n;
  find.marks.forEach((m, i) => m.classList.toggle('cur', i === find.index));
  find.marks[find.index].scrollIntoView({ block: 'center', behavior: 'auto' });
  $('#find-count').textContent = `${find.index + 1} / ${n}`;
}

function bindFind() {
  const input = $('#find-input');
  input.addEventListener('input', () => { clearTimeout(find.timer); find.timer = setTimeout(runFind, 120); });
  $('#find-exact').addEventListener('change', runFind);
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); stepFind(e.shiftKey ? -1 : 1); }
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeFind(); }
  });
}

// ---------- Briefing ----------

const PERIODS = [['morning', 'Dimineața'], ['evening', 'Seara'], ['allDay', 'Toată ziua']];

function currentPeriod() {
  return Number(new Intl.DateTimeFormat('en-GB', { timeZone: TZ, hour: '2-digit', hourCycle: 'h23' }).format(Date.now())) < 13 ? 'morning' : 'evening';
}

async function renderBriefing() {
  const b = state.briefing;
  b.period ??= currentPeriod();
  setTitle('Briefing', b.data ? `${b.data.briefing.dateTitle} · ${b.data.briefing.periodLabel}` : '', true);
  $('#toolbar-actions').innerHTML = `<button class="btn" id="brief-copy" ${b.data ? '' : 'disabled'}>Copiază briefing (Markdown)</button>
    <button class="btn" id="brief-export" ${b.data ? '' : 'disabled'}>Exportă Markdown (.md)</button>`;
  const tabs = `<div class="pills">${PERIODS.map(([k, label]) => `<button class="pill ${b.period === k ? 'active' : ''}" data-period="${k}">${label}</button>`).join('')}
    <input type="date" class="select" id="brief-day" value="${b.day ?? isoDate(Date.now())}" max="${isoDate(Date.now())}" aria-label="Ziua briefingului"></div>`;
  const page = $('#page');
  if (b.loading || !b.data) {
    page.innerHTML = tabs + '<div class="skeleton sk-line"></div>'.repeat(8);
    if (!b.loading) loadBriefing();
    return;
  }
  const sections = b.data.briefing.sections;
  if (!sections.length) { page.innerHTML = tabs + '<div class="empty"><strong>Nicio știre în acest interval</strong>Alege altă perioadă sau altă zi.</div>'; return; }
  page.innerHTML = tabs + sections.map((s) => `<h2 class="section-title">${esc(s.title)}</h2><div class="brief">${s.items.map((it) => {
    remember(it.article);
    return `<button class="brief-item" data-id="${esc(it.article.id)}"><span class="brief-time">${timeFmt.format(it.publishedAt)}</span>
      <span><strong>${esc(it.headline)}</strong>${it.summary ? `<span class="brief-sum">${esc(it.summary)}</span>` : ''}
      <span class="brief-src">${it.sources.map(mark).join('')}${it.sourceCount > 1 ? `${it.sourceCount} surse` : esc(SOURCES[it.sources[0]]?.name ?? '')}</span></span></button>`;
  }).join('')}</div>`).join('');
}

async function loadBriefing() {
  const b = state.briefing;
  b.loading = true;
  try {
    b.data = await invoke('get_briefing', { day: b.day, period: b.period });
  } catch (e) { toast(String(e)); b.data = null; }
  b.loading = false;
  if (state.view === 'briefing') renderBriefing();
}

// ---------- Ediție pe dată ----------

const SHORTCUTS = [['Ieri', 1], ['Acum o săptămână', 7], ['Acum un an', 365]];
const shiftDay = (iso, delta) => {
  const [y, m, d] = iso.split('-').map(Number);
  return new Date(Date.UTC(y, m - 1, d + delta)).toISOString().slice(0, 10);
};

function setEdition(day) {
  const today = isoDate(Date.now());
  state.edition = { day: day > today ? today : day, data: null, loading: false, error: null };
  loadEdition();
  render();
}

async function loadEdition() {
  const e = state.edition;
  if (!e.day || e.loading) return;
  const day = e.day;
  e.loading = true;
  e.error = null;
  try {
    const data = await invoke('date_archive', { query: day, sources: [] });
    if (state.edition.day !== day) return;
    await refreshSoft(data.stories.flatMap((s) => [s.lead, ...s.related]));
    e.data = data;
  } catch (err) {
    if (state.edition.day !== day) return;
    e.error = String(err);
  }
  e.loading = false;
  if (state.view === 'date') { render(); resetHydration(); hydrateVisible(true); }
}

function renderEdition() {
  const e = state.edition;
  const today = isoDate(Date.now());
  if (!e.day) e.day = today;
  const d = e.data;
  const [yy, mm, dd] = e.day.split('-').map(Number);
  const monthName = new Intl.DateTimeFormat('ro-RO', { month: 'long', timeZone: 'UTC' }).format(new Date(Date.UTC(yy, mm - 1, dd)));
  setTitle(`Știri ${dd} ${cap(monthName)} ${yy}`, d ? d.title : '', true);
  const nav = `<div class="search-head"><span class="date-pill">📅 <input type="date" id="edition-day" value="${e.day}" max="${today}" aria-label="Alege ziua"></span>
    <span class="day-nav"><button class="btn" id="edition-prev">◀ Ziua anterioară</button>
    <button class="btn" id="edition-next" ${e.day >= today ? 'disabled' : ''}>Ziua următoare ▶</button></span>
    ${SHORTCUTS.map(([label, n]) => `<button class="pill" data-edition-shift="${n}">${label}</button>`).join('')}</div>`;
  const page = $('#page');
  if (e.loading || (!d && !e.error)) {
    page.innerHTML = nav + skeleton();
    if (!e.loading && !e.error) loadEdition();
    return;
  }
  if (e.error || !d) { page.innerHTML = nav + `<p class="notice">${esc(e.error ?? 'Nu am găsit știri.')} <button class="btn" id="edition-retry">Reîncearcă</button></p>`; return; }
  const counts = {};
  for (const a of d.articles) counts[a.source] = (counts[a.source] ?? 0) + 1;
  const status = Object.entries(d.statuses ?? {}).map(([s, st]) => {
    const text = st.state === 'found' ? `${counts[s] ?? st.count}` : st.state === 'empty' ? 'nimic' : st.state === 'failed' ? 'nu a răspuns' : (st.reason ?? '');
    return `<span class="status-note" title="${esc(SOURCES[s]?.name)}">${mark(s)}${esc(SOURCES[s]?.name)} · ${esc(text)}</span>`;
  }).join('');
  const failed = Object.values(d.statuses ?? {}).some((st) => st.state === 'failed');
  const stories = d.stories.filter((s) => !s.lead.isNoise && passes(s.lead));
  let html = nav + filterBar() + `<div class="status-notes">${status}${failed ? '<button class="btn" id="edition-retry">Reîncearcă</button>' : ''}</div>`;
  if (!stories.length) { page.innerHTML = html + '<div class="empty"><strong>Nicio știre găsită</strong>Încearcă altă zi.</div>'; return; }
  const used = new Set();
  const top = stories.slice(0, 7);
  top.forEach((s) => used.add(s));
  html += `<h2 class="section-title accent">Cele mai importante</h2><div class="top-grid">${card(top[0].lead, top[0], true)}<div class="side">${top.slice(1, 3).map((s) => card(s.lead, s)).join('')}</div></div>`;
  if (top.length > 3) html += `<div class="grid" style="margin-top:16px">${top.slice(3, 7).map((s) => card(s.lead, s)).join('')}</div>`;
  for (const [cat, label] of Object.entries(CATEGORIES)) {
    const list = stories.filter((s) => !used.has(s) && s.lead.category === cat).slice(0, 4);
    if (!list.length) continue;
    list.forEach((s) => used.add(s));
    html += `<h2 class="section-title">${esc(label)}</h2><div class="grid">${list.map((s) => card(s.lead, s)).join('')}</div>`;
  }
  const rest = stories.filter((s) => !used.has(s)).slice(0, 120);
  if (rest.length) html += `<h2 class="section-title">Toate știrile zilei</h2>${rows(rest.map((s) => row(s.lead, s)).join(''))}`;
  page.innerHTML = html;
}

// ---------- Settings: Stocare & Curățare automată ----------

const mb = (b) => `${(b / 1048576).toFixed(b < 10485760 ? 1 : 0)} MB`;
const INTERVALS = [['daily', 'Zilnic'], ['every3Days', 'La 3 zile'], ['weekly', 'Săptămânal'], ['manual', 'Doar manual']];
const LIMITS = [40, 60, 100];
const extend = { running: false, text: '' };

async function renderSettings() {
  setTitle('Setări');
  const page = $('#page');
  if (!state.storage) {
    page.innerHTML = '<div class="skeleton sk-line"></div>'.repeat(6);
    state.storage = await invoke('storage_usage').catch(() => null);
    if (state.view !== 'settings') return;
  }
  const u = state.storage;
  if (!u) { page.innerHTML = '<p class="notice">Nu pot citi starea stocării.</p>'; return; }
  const perSource = Object.entries(u.index.perSource ?? {}).map(([s, n]) => `<span class="status-note">${mark(s)}${esc(SOURCES[s]?.name ?? s)} · ${n}</span>`).join('');
  const bar = (label, bytes) => `<div class="stor-row"><span>${label}</span><span>${mb(bytes)}</span></div>`;
  page.innerHTML = `<section class="settings">
    ${personalSettings()}
    ${extraSettings()}
    <h2 class="section-title">Stocare</h2>
    <div class="card-flat">
      ${bar('Baza de date (articole, autori, căutare)', u.databaseBytes)}
      ${bar('&nbsp;&nbsp;din care indexul de căutare (FTS5)', u.index.ftsBytes)}
      ${bar('Imagini (miniaturi)', u.imageBytes)}
      ${bar('Cache WebView2', u.webBytes)}
      <div class="stor-row total"><span>Total</span><span>${mb(u.totalBytes)} din ${u.limitMb} MB</span></div>
      <div class="stor-meter"><span style="width:${Math.min(100, (u.totalBytes / (u.limitMb * 1048576)) * 100).toFixed(1)}%"></span></div>
      <p class="notice">${u.index.articles} articole indexate · ${u.index.withBody} cu text integral · ${u.index.saved} salvate (nu se șterg niciodată)</p>
      <div class="status-notes">${perSource}</div>
    </div>
    <h2 class="section-title">Curățare automată</h2>
    <div class="card-flat form">
      <label>Curățare automată cache <select class="select" id="set-interval">${INTERVALS.map(([k, l]) => `<option value="${k}" ${u.interval === k ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
      <label>Limită maximă storage <select class="select" id="set-limit">${LIMITS.map((n) => `<option value="${n}" ${u.limitMb === n ? 'selected' : ''}>${n} MB</option>`).join('')}</select></label>
      <p class="notice">Se rulează la pornire (după 5 secunde) și când fereastra se ascunde sau se închide; nu rulează în Battery Saver decât peste 120% din limită. Articolele salvate, siglele proprii, sursele proprii, regulile de alertă și setările nu se șterg niciodată.${u.lastCleanup ? ` Ultima curățare: ${esc(cap(longFmt.format(u.lastCleanup)))}.` : ''}</p>
      <div><button class="btn primary" id="clean-now">Curăță cache-ul acum</button></div>
    </div>
    <h2 class="section-title">Index local</h2>
    <div class="card-flat form">
      <p class="notice">Adaugă în indexul local titlurile ultimelor 14 zile din arhivele publicațiilor, pentru căutare offline mai departe în timp.</p>
      <div class="scan"><button class="btn" id="extend-start" ${extend.running ? 'disabled' : ''}>Extinde indexul local (ultimele pagini)</button>
        ${extend.running ? '<button class="btn" id="extend-stop">Anulează</button>' : ''}<span id="extend-text">${esc(extend.text)}</span></div>
    </div>
  </section>`;
  refreshHealth();
}

function onExtendProgress(p) {
  extend.running = !p.done;
  extend.text = p.done ? `Gata: ${p.added} titluri noi.` : `Ziua ${p.day}/${p.days} · ${p.added} titluri noi`;
  const el = $('#extend-text');
  if (el) el.textContent = extend.text;
  if (p.done) { state.storage = null; if (state.view === 'settings') renderSettings(); }
}

// ---------- Controls inside the views ----------

function bindViewControls() {
  document.addEventListener('click', async (e) => {
    const t = e.target.closest('button, [data-period], [data-edition-shift]');
    if (!t) return;
    if (t.dataset.siteCheck) { invoke('open_site_check', { source: t.dataset.siteCheck }).catch((err) => toast(String(err))); return; }
    if (t.dataset.period) { state.briefing.period = t.dataset.period; state.briefing.data = null; render(); return; }
    if (t.dataset.editionShift) { setEdition(shiftDay(isoDate(Date.now()), -Number(t.dataset.editionShift))); return; }
    switch (t.id) {
      case 'brief-copy': if (state.briefing.data) copyText(state.briefing.data.markdown, 'Briefing copiat (Markdown)'); break;
      case 'brief-export': {
        const b = state.briefing.data;
        if (!b) break;
        const path = await invoke('save_markdown', { name: `Briefing NewsRO ${b.briefing.day} ${b.briefing.periodLabel}`, content: b.markdown }).catch((err) => { toast(String(err)); return null; });
        if (path) toast('Exportat: ' + path);
        break;
      }
      case 'edition-prev': setEdition(shiftDay(state.edition.day, -1)); break;
      case 'edition-next': setEdition(shiftDay(state.edition.day, 1)); break;
      case 'edition-retry': state.edition.data = null; state.edition.error = null; loadEdition(); render(); break;
      case 'clean-now': {
        t.disabled = true;
        const r = await invoke('clean_cache_now').catch((err) => { toast(String(err)); return null; });
        state.storage = null;
        if (r) toast(`Curățat: ${mb(Math.max(0, r.bytesBefore - r.bytesAfter))} eliberați`);
        if (state.view === 'settings') renderSettings();
        break;
      }
      case 'extend-start': extend.running = true; extend.text = 'Se pornește…'; renderSettings(); invoke('extend_index_start', { days: 14 }).catch((err) => { extend.running = false; toast(String(err)); }); break;
      case 'extend-stop': invoke('extend_index_cancel').catch(() => {}); break;
      default: break;
    }
  });
  document.addEventListener('change', async (e) => {
    const id = e.target.id;
    if (id === 'brief-day') { state.briefing.day = e.target.value || null; state.briefing.data = null; render(); }
    else if (id === 'edition-day' && e.target.value) setEdition(e.target.value);
    else if (id === 'set-interval') state.storage = await invoke('set_storage_settings', { interval: e.target.value }).catch(() => state.storage);
    else if (id === 'set-limit') { state.storage = await invoke('set_storage_settings', { limitMb: Number(e.target.value) }).catch(() => state.storage); renderSettings(); }
  });
}
