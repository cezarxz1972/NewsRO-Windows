// NewsRO views and helpers that sit on top of app.js: quick filters, hydration events, Briefing,
// Ediție pe dată, Settings, the Reader's find bar and the copy / context menus.
// Loaded BEFORE app.js; everything here only runs on events, after app.js has defined its helpers.
'use strict';

// ---------- Quick filters + read state ----------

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

function hydrationTargets() {
  const v = state.view;
  // Rust reads the rows of an archive search itself.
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
  const args = { articles: fresh.slice(0, 400), wanted: null, reset: hydrateReset };
  hydrateReset = false;
  invoke('hydrate_visible', args).catch(() => {});
}

function patchLists(id, fn) {
  const lists = [state.latest?.items, search.data?.articles, search.date?.articles, state.edition.data?.articles];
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
    if (search.data) search.data.articles = search.data.articles.filter((a) => a.id !== id);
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
    hasVideo: article.hasVideo ?? a.hasVideo,
    videoDuration: article.videoDuration ?? a.videoDuration,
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

/** The Reader learns the byline from the opened page. */
function applyAuthor(id, author) {
  const known = state.lookup.get(id);
  if (known) applyHydrated({ article: { ...known.article, author }, evicted: false });
}

// ---------- Pictures that cannot be shown ----------

/** No empty boxes: a row closes over its picture, a card shows the outlet's mark instead. */
function pictureFailed(img) {
  const small = img.closest('.thumb, .wire-thumb');
  const media = img.closest('.card .media');
  if (small) {
    small.closest('[data-id]')?.classList.add('no-thumb');
    small.remove();
  } else if (media) {
    const source = state.lookup.get(media.closest('[data-id]')?.dataset.id)?.article.source;
    media.classList.add('blank');
    img.outerHTML = mark(source);
  } else if (img.matches('.reader-hero, .poster')) img.remove();
  else if (img.closest('.reader-text figure')) img.closest('figure').remove();
  else img.style.visibility = 'hidden';
}

// ---------- Menus: "•••", copy, right click ----------

/** Items: '-' or { label, run, hint, checked, disabled, stay }. `stay`: the menu remains open. */
const menu = { items: [], anchor: null, back: null, closedBy: null };

function showMenu(items, x, y, anchor = null) {
  const m = $('#menu');
  Object.assign(menu, { items, anchor, back: m.hidden ? document.activeElement : menu.back });
  const isCheckable = items.some((i) => i.checked != null);
  m.innerHTML = items.map((i, n) => (i === '-' ? '<hr>' : `<button role="${i.checked == null ? 'menuitem' : 'menuitemcheckbox'}" ${i.checked == null ? '' : `aria-checked="${!!i.checked}"`} ${i.id ? `id="${i.id}"` : ''} data-menu="${n}" ${i.disabled ? 'disabled' : ''}>
    ${isCheckable ? `<span class="menu-check" aria-hidden="true">${i.checked ? '✓' : ''}</span>` : ''}${i.icon ?? ''}<span class="menu-label">${esc(i.label)}</span>${i.hint ? `<kbd>${esc(i.hint)}</kbd>` : ''}</button>`)).join('');
  m.hidden = false;
  const w = m.offsetWidth, h = m.offsetHeight;
  m.style.left = `${Math.max(8, Math.min(x, innerWidth - w - 8))}px`;
  m.style.top = `${Math.max(8, Math.min(y, innerHeight - h - 8))}px`;
  m.focus({ preventScroll: true });
}

/** Right-aligned under its button; a second click on the button closes it. */
function openMenuUnder(anchor, items) {
  if (!items.length || menu.closedBy === anchor) return;
  const box = anchor.getBoundingClientRect();
  showMenu(items, 0, box.bottom + 6, anchor);
  const m = $('#menu');
  m.style.left = `${Math.max(8, Math.min(box.right - m.offsetWidth, innerWidth - m.offsetWidth - 8))}px`;
}

function hideMenu(e) {
  const m = $('#menu');
  menu.closedBy = null;
  if (m.hidden || e?.target.closest?.('#menu')) return;
  if (menu.anchor && e?.target.closest?.('button') === menu.anchor) menu.closedBy = menu.anchor;
  if (m.contains(document.activeElement)) menu.back?.focus?.({ preventScroll: true });
  m.hidden = true;
  Object.assign(menu, { items: [], anchor: null, back: null });
}

function bindMenu() {
  const m = $('#menu');
  m.addEventListener('click', (e) => {
    e.stopPropagation();
    const item = menu.items[e.target.closest('[data-menu]')?.dataset.menu];
    if (!item) return;
    if (!item.stay) hideMenu();
    item.run();
  });
  m.addEventListener('keydown', (e) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const list = $$('button:not(:disabled)', m);
    const at = list.indexOf(document.activeElement);
    list[at < 0 && step < 0 ? list.length - 1 : (at + step + list.length) % list.length]?.focus();
  });
}

async function openContextMenu(id, x, y) {
  const found = state.lookup.get(id);
  if (!found) return;
  const { article: a, story } = found;
  const saved = await invoke('library_is_saved', { id }).catch(() => false);
  const outlets = story?.sourceCount ?? 0;
  showMenu([
    { label: 'Deschide', run: () => openArticle(id) },
    { label: state.read.has(id) ? 'Marchează ca necitit' : 'Marchează ca citit', run: () => markRead(id, !state.read.has(id)) },
    { label: saved ? 'Elimină din salvate' : 'Salvează', run: () => toggleSaved(a) },
    '-',
    ...(outlets > 1 ? [{ label: `Compară relatările: ${outlets} surse`, run: () => openComparison(id) }] : []),
    { label: 'Evoluția subiectului', run: () => openTimeline(a) },
    '-',
    { label: 'Copiază citarea', run: () => copyCitation('reference', a) },
    { label: 'Copiază linkul Markdown', run: () => copyCitation('link', a) },
    { label: 'Deschide în browser', run: () => openExternal(a.url) },
  ], x, y);
}

function openCopyMenu() {
  const a = state.reader?.article;
  if (!a) return;
  openMenuUnder($('#reader-copy'), [
    { label: 'Citare: Titlu — Autor, Sursă (DD.MM.YYYY HH:mm) | URL', run: () => copyCitation('reference', a) },
    { label: 'Link Markdown', hint: 'Ctrl+Shift+L', run: () => copyCitation('link', a) },
    { label: 'Text curat', run: () => copyCitation('text', a) },
  ]);
}

/** Everything about the open article that is not needed at every reading. */
function openReaderMenu() {
  const r = state.reader;
  if (!r) return;
  const a = r.article;
  openMenuUnder($('#reader-more'), [
    { label: 'Caută în articol', hint: 'Ctrl+F', run: openFind },
    { label: state.split ? 'Închide comparația' : 'Compară alături', hint: 'Ctrl+\\', disabled: !state.split && !splitChoices().length, run: () => (state.split ? closeSplit() : openSplit()) },
    { label: 'Evoluția subiectului', run: () => openTimeline(a) },
    { label: 'Caută în Wayback Machine', run: () => { $('#wayback')?.scrollIntoView({ block: 'center' }); findArchived(); } },
    '-',
    { label: 'Text mai mare', hint: 'Ctrl +', stay: true, run: () => setReaderSize(1) },
    { label: 'Text mai mic', hint: 'Ctrl −', stay: true, run: () => setReaderSize(-1) },
    { label: 'Font cu serife', checked: state.serif, run: toggleSerif },
    '-',
    { label: state.read.has(a.id) ? 'Marchează ca necitit' : 'Marchează ca citit', hint: 'Ctrl+Shift+U', run: () => toggleRead(a.id) },
    { label: 'Exportă Markdown (.md)…', run: () => exportArticle(a) },
  ]);
}

function openSplitPicker() {
  openMenuUnder($('#side-source'), splitChoices().map((a) => ({ icon: mark(a.source), label: `${SOURCES[a.source]?.name}: ${a.title}`, run: () => openSplit(a) })));
}

/** What the page on screen can do beyond showing its stories. */
function viewMenu() {
  const v = state.view;
  const select = { id: 'pick-start', label: picking.on ? 'Încheie selecția' : 'Selectează articole…', run: togglePicking };
  const exports = (run) => [['csv', 'Exportă pentru Excel (CSV)…'], ['html', 'Exportă pagină de tipărit (HTML, PDF)…'], ['markdown', 'Exportă Markdown (.md)…']]
    .map(([format, label]) => ({ id: `export-${format}`, label, run: () => run(format) }));
  if (v === 'briefing') return state.briefing.data?.briefing.sections.length ? [{ label: 'Copiază ca Markdown', run: () => copyText(state.briefing.data.markdown, 'Briefing copiat (Markdown)') }, '-', ...exports(exportBriefing)] : [];
  if (v === 'date') return state.edition.data?.articles.length ? [select, '-', ...exports(exportEdition)] : [];
  if (v === 'saved' || v === 'history') {
    return [...(v === 'saved' ? [select] : []), { label: 'Exportă toată lista (Markdown)…', run: () => exportShelf(v) },
      ...(v === 'history' ? ['-', { label: 'Șterge istoricul', run: () => invoke('library_clear', { shelf: 'history' }).then(render).catch((err) => toast(String(err))) }] : [])];
  }
  if (v === 'search') return [...(search.timeline ? [] : [select]), ...(search.date ? [] : [{ label: 'Salvează ca dosar…', run: folderFromSearch }])];
  if (v === 'latest') return [{ label: 'Actualizează singur la 60 s', checked: state.autoRefresh, run: toggleAutoRefresh }];
  if (v.startsWith('folder:')) {
    const f = personal.folders.find((x) => x.id === folderView.id);
    return f ? [{ id: 'folder-read', label: 'Marchează toate ca citite', disabled: !f.unread, run: readFolder }, { id: 'folder-edit', label: 'Editează dosarul…', run: () => openFolderEditor(f) }] : [];
  }
  return [];
}

function toggleRead(id) {
  const isRead = !state.read.has(id);
  markRead(id, isRead);
  toast(isRead ? 'Marcat ca citit' : 'Marcat ca necitit');
}

async function copyText(text, done) {
  try { await navigator.clipboard.writeText(text); toast(done); } catch { toast('Nu am putut copia în clipboard.'); }
}

/** `kind`: "reference", "link" or "text". */
async function copyCitation(kind, article) {
  try { await copyText(await invoke('citation', { kind, article }), 'Copiat'); } catch (e) { toast(String(e)); }
}

/** Runs a save dialog and says where the file went. */
async function exported(job) {
  try {
    const path = await job();
    if (path) toast(`Exportat: ${path}`);
  } catch (e) { toast(String(e)); }
}

const exportArticle = (article) => exported(async () => invoke('save_markdown', { name: article.title.slice(0, 80), content: await invoke('citation', { kind: 'text', article }) }));

const exportShelf = (shelf) => exported(async () => {
  const title = shelf === 'saved' ? 'Articole salvate' : 'Istoric';
  return invoke('save_markdown', { name: `${title} ${isoDay(Date.now())}`, content: await invoke('export_collection', { shelf, title }) });
});

const exportBriefing = (format) => exported(() => {
  const { day, period, generatedAt } = state.briefing.data.briefing;
  return invoke('export_briefing', { day, period, generatedAt, format });
});

/** The day as it is on screen: without what the quick filters hide. */
const exportEdition = (format) => exported(() => invoke('export_review', { articles: state.edition.data.articles.filter((a) => !a.isNoise && passes(a)), format, day: state.edition.day }));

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
  const key = seg.kind === 'title' ? 't' : seg.kind === 'lead' ? 'l' : `b${[seg.index].flat().join('.')}`;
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

// ---------- Briefing and Ediție pe dată: any day, any outlets ----------

const FIRST_DAY = '2008-01-01';
const PERIODS = [['morning', 'Dimineața'], ['evening', 'Seara'], ['allDay', 'Toată ziua']];
const EDITION_DAYS = [['Ieri', 1, 0], ['Acum o săptămână', 7, 0], ['Acum un an', 0, 1], ['Acum 10 ani', 0, 10]];
const hourFmt = new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/Bucharest', hour: '2-digit', hourCycle: 'h23' });
const currentPeriod = () => (Number(hourFmt.format(Date.now())) < 13 ? 'morning' : 'evening');
const shiftDay = (iso, days, years = 0) => {
  const [y, m, d] = iso.split('-').map(Number);
  return new Date(Date.UTC(y - years, m - 1, d + days)).toISOString().slice(0, 10);
};
const clampDay = (day) => [FIRST_DAY, day, isoDay(Date.now())].sort()[1];

/** What was read no longer answers the question: the answer still on its way is dropped too. */
function forget(p) {
  p.token++;
  Object.assign(p, { data: null, error: null });
}

/** `p`: state.briefing or state.edition. Only the answer to the last question is shown. */
async function loadPage(p, view, ask) {
  if (p.loading === p.token) return;
  const token = p.loading = p.token;
  // Several outlets picked in a row are asked for once.
  if (p.isPicking) {
    p.isPicking = false;
    await new Promise((r) => { setTimeout(r, 450); });
    if (p.token !== token) return;
  }
  let found;
  try { found = { data: await ask() }; } catch (e) { found = { error: String(e) }; }
  if (p.token !== token) return;
  p.loading = null;
  Object.assign(p, found);
  if (state.view === view) render();
}

function pickOutlet(p, source) {
  if (source === 'all') p.sources.clear(); else if (!p.sources.delete(source)) p.sources.add(source);
  forget(p);
  p.isPicking = true;
  render();
}

/** "◀ [day] ▶" */
const dayPicker = (name, day) => `<span class="day-nav"><button class="btn" id="${name}-prev" title="Ziua anterioară" aria-label="Ziua anterioară" ${day <= FIRST_DAY ? 'disabled' : ''}>◀</button>
  <span class="date-pill"><input type="date" id="${name}-day" value="${day}" min="${FIRST_DAY}" max="${isoDay(Date.now())}" aria-label="Alege ziua"></span>
  <button class="btn" id="${name}-next" title="Ziua următoare" aria-label="Ziua următoare" ${day >= isoDay(Date.now()) ? 'disabled' : ''}>▶</button></span>`;

const names = (sources) => sources.map((s) => SOURCES[s]?.name ?? s).join(', ');
const retryNotice = (text) => `<p class="notice">${esc(text)} <button class="btn" id="page-retry">Reîncearcă</button></p>`;

const briefingDay = () => state.briefing.day ?? isoDay(Date.now());

function reloadBriefing() {
  forget(state.briefing);
  if (state.view === 'briefing') render();
}

function renderBriefing() {
  const b = state.briefing;
  b.period ??= currentPeriod();
  const found = b.data?.briefing;
  setTitle('Briefing', found ? `${found.dateTitle} · ${found.periodLabel}` : '', true);
  const head = `<div class="search-head">${dayPicker('brief', briefingDay())}<div class="pills">${PERIODS.map(([k, label]) => pill(`data-period="${k}"`, b.period === k, label)).join('')}</div></div>
    ${outletChips('bsrc', b.sources)}`;
  const page = $('#page');
  if (b.error) { page.innerHTML = head + retryNotice(b.error); return; }
  if (!found) {
    page.innerHTML = head + '<div class="skeleton sk-line"></div>'.repeat(8);
    loadPage(b, 'briefing', () => invoke('get_briefing', { day: b.day, period: b.period, sources: [...b.sources] }));
    return;
  }
  const silent = found.silent.length ? retryNotice(`${found.silent.length === 1 ? 'Nu a răspuns' : 'Nu au răspuns'}: ${names(found.silent)}.`) : '';
  const hourless = found.withoutHour && b.period !== 'allDay'
    ? `<p class="notice">${counted(found.withoutHour, 'știre din această zi nu are', 'știri din această zi nu au')} ora publicării. <button class="btn" data-period="allDay">Arată toată ziua</button></p>` : '';
  if (!found.sections.length) { page.innerHTML = `${head}${silent}${hourless}<div class="empty"><strong>Nicio știre în acest interval</strong>Alege altă perioadă, altă zi sau alte surse.</div>`; return; }
  page.innerHTML = head + silent + found.sections.map((s) => `<h2 class="section-title">${esc(s.title)}</h2><div class="brief">${s.items.map((it) => {
    remember(it.article);
    return `<button class="brief-item ${state.read.has(it.article.id) ? 'read' : ''}" data-id="${esc(it.article.id)}"><span class="brief-time">${esc(it.time ?? '—')}</span>
      <span><strong>${esc(it.headline)}</strong>${it.summary ? `<span class="brief-sum">${esc(it.summary)}</span>` : ''}
      <span class="brief-src">${it.sources.map(mark).join('')}${it.sourceCount > 1 ? `${it.sourceCount} surse` : esc(SOURCES[it.sources[0]]?.name ?? '')}</span></span></button>`;
  }).join('')}</div>`).join('') + hourless;
}

function setEdition(day) {
  state.edition.day = clampDay(day);
  reloadEdition();
}

function reloadEdition() {
  forget(state.edition);
  state.edition.shown = 120;
  if (state.view === 'date') render();
}

async function askEdition() {
  const { day, sources } = state.edition;
  const data = await invoke('date_archive', { query: day, sources: [...sources] });
  await refreshSoft(data.stories.flatMap((s) => [s.lead, ...s.related]));
  if (state.view === 'date') resetHydration();
  return data;
}

const monthLong = new Intl.DateTimeFormat('ro-RO', { month: 'long', timeZone: 'UTC' });

function renderEdition() {
  const e = state.edition;
  e.day ??= isoDay(Date.now());
  const d = e.data;
  const [yy, mm, dd] = e.day.split('-').map(Number);
  setTitle(`Știri ${dd} ${cap(monthLong.format(Date.UTC(yy, mm - 1, dd)))} ${yy}`, d ? d.title : '', true);
  const statuses = d?.statuses ?? {};
  const counts = {};
  for (const a of d?.articles ?? []) if (!a.isNoise) counts[a.source] = (counts[a.source] ?? 0) + 1;
  const head = `<div class="search-head">${dayPicker('edition', e.day)}
    <div class="pills">${EDITION_DAYS.map(([label, days, years]) => `<button class="pill" data-edition-shift="${days}" data-years="${years}">${label}</button>`).join('')}</div></div>
    ${outletChips('esrc', e.sources, d && Object.values(counts).reduce((n, x) => n + x, 0), (s) => (statuses[s] ? counts[s] ?? 0 : null), (s) => statuses[s]?.state === 'failed')}`;
  const page = $('#page');
  if (e.error) { page.innerHTML = head + retryNotice(e.error); return; }
  if (!d) { page.innerHTML = head + skeleton(); loadPage(e, 'date', askEdition); return; }
  const failed = Object.keys(statuses).filter((s) => statuses[s].state === 'failed');
  const silent = failed.length ? retryNotice(`${failed.length === 1 ? 'Nu a răspuns' : 'Nu au răspuns'}: ${names(failed)}.`) : '';
  const partial = Object.keys(statuses).filter((s) => statuses[s].state === 'unavailable').map((s) => `${SOURCES[s]?.name}: ${statuses[s].reason}`);
  const notes = silent + (partial.length ? `<p class="notice">${esc(partial.join(' · '))}</p>` : '');
  const stories = d.stories.filter((s) => !s.lead.isNoise && passes(s.lead));
  let html = head + filterBar() + notes;
  if (!stories.length) { page.innerHTML = html + '<div class="empty"><strong>Nicio știre găsită</strong>Încearcă altă zi sau alte surse.</div>'; return; }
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
  const rest = stories.filter((s) => !used.has(s));
  if (rest.length) {
    html += `<h2 class="section-title">Toate știrile zilei</h2>${rows(rest.slice(0, e.shown).map((s) => row(s.lead, s)).join(''))}`;
    if (rest.length > e.shown) html += `<button class="more-btn" id="edition-more">Mai multe (${rest.length - e.shown})</button>`;
  }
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
      ${bar('Arhivele publicațiilor (cuprins)', u.archiveBytes)}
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
  refreshSettings();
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
  bindMenu();
  document.addEventListener('click', async (e) => {
    const t = e.target.closest('button, [data-period], [data-edition-shift]');
    if (!t) return;
    if (t.dataset.siteCheck) { invoke('open_site_check', { source: t.dataset.siteCheck }).catch((err) => toast(String(err))); return; }
    if (t.dataset.period) { state.briefing.period = t.dataset.period; reloadBriefing(); return; }
    if (t.dataset.editionShift) { setEdition(shiftDay(isoDay(Date.now()), -Number(t.dataset.editionShift), Number(t.dataset.years))); return; }
    if (t.dataset.bsrc) { pickOutlet(state.briefing, t.dataset.bsrc); return; }
    if (t.dataset.esrc) { pickOutlet(state.edition, t.dataset.esrc); return; }
    switch (t.id) {
      case 'brief-prev': case 'brief-next': state.briefing.day = clampDay(shiftDay(briefingDay(), t.id === 'brief-next' ? 1 : -1)); reloadBriefing(); break;
      case 'edition-prev': setEdition(shiftDay(state.edition.day, -1)); break;
      case 'edition-next': setEdition(shiftDay(state.edition.day, 1)); break;
      case 'edition-more': state.edition.shown += 200; render(); break;
      case 'page-retry': if (state.view === 'date') reloadEdition(); else reloadBriefing(); break;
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
    // A year typed digit by digit is a real date long before it is the wanted one.
    if (id === 'brief-day' || id === 'edition-day') {
      if (!e.target.value || !e.target.validity.valid) return;
      if (id === 'edition-day') setEdition(e.target.value);
      else { state.briefing.day = e.target.value; reloadBriefing(); }
    }
    else if (id === 'set-interval') state.storage = await invoke('set_storage_settings', { interval: e.target.value }).catch(() => state.storage);
    else if (id === 'set-limit') { state.storage = await invoke('set_storage_settings', { limitMb: Number(e.target.value) }).catch(() => state.storage); renderSettings(); }
  });
}
