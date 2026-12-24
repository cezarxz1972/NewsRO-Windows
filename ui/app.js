// NewsRO for Windows: vanilla JS frontend. All data comes from typed Rust commands; this file
// only renders, and it stops every timer and animation while the window is hidden or minimized.
'use strict';

const TAURI = window.__TAURI__;
const invoke = (cmd, args) => TAURI.core.invoke(cmd, args);
const listen = (evt, fn) => TAURI.event.listen(evt, fn);

const IS_WINDOWS = navigator.userAgent.includes('Windows');
const scheme = (name) => (IS_WINDOWS ? `http://${name}.localhost/` : `${name}://localhost/`);
/** Downsampled thumbnail served by Rust (never the multi-megabyte original). */
const thumb = (url, w = 640) => (url ? `${scheme('thumb')}?u=${encodeURIComponent(url)}&w=${w}` : '');

const SOURCES = new Proxy({
  digi24: { name: 'Digi24', logo: 'digi24.png', mark: 'digi24.png', square: true, h: 22, fit: 'bleed', color: '#2B3FC4' },
  protv: { name: 'Știrile ProTV', logo: 'protv.png', mark: 'protv.png', square: true, h: 22, fit: 'bleed', color: '#C8102E' },
  observator: { name: 'Observator', logo: 'observator.png', mark: 'observator-mark.png', markBg: '#E2231A', h: 13, plate: true, fit: 'pad', color: '#E2231A' },
  agerpres: { name: 'Agerpres', logo: 'agerpres.png', dark: 'agerpres-dark.png', mark: 'agerpres-mark.png', h: 19, fit: 'pad', color: '#1F3A8A' },
  kanald: { name: 'Kanal D', logo: 'kanald.png', mark: 'kanald.png', square: true, h: 22, plate: true, fit: 'bleed', color: '#5A5A5A' },
  hotnews: { name: 'HotNews', logo: 'hotnews.png', mark: 'hotnews-mark.png', h: 14, plate: true, fit: 'pad', color: '#2145AC' },
}, {
  // A page opened by its link belongs to its own site: "web:nytimes.com".
  get: (all, id) => all[id] ?? (typeof id === 'string' && id.startsWith('web:') ? { name: id.slice(4), custom: true } : undefined),
});
const SOURCE_IDS = Object.keys(SOURCES);

const ICON = {
  politica: '<path fill="currentColor" d="M12 2 3 6v2h18V6l-9-4ZM5 10v7h2v-7H5Zm4 0v7h2v-7H9Zm4 0v7h2v-7h-2Zm4 0v7h2v-7h-2ZM3 19v2h18v-2H3Z"/>',
  economie: '<path fill="currentColor" d="M3 17 9 11l4 4 8-8v4h2V4h-7v2h4l-7 7-4-4-7 7 1 1Z"/>',
  extern: '<path fill="currentColor" d="M12 2a10 10 0 1 1 0 20 10 10 0 0 1 0-20Zm6.9 9a7 7 0 0 0-3-5.2c.6 1.4 1 3.2 1.1 5.2h1.9ZM12 4.2c-.7.8-1.6 3-1.8 6.8h3.6C13.6 7.2 12.7 5 12 4.2ZM8 11c.1-2 .5-3.8 1.1-5.2A7 7 0 0 0 5.1 11H8Zm-2.9 2a7 7 0 0 0 4 5.2C8.5 16.8 8.1 15 8 13H5.1Zm5.1 0c.2 3.8 1.1 6 1.8 6.8.7-.8 1.6-3 1.8-6.8h-3.6Zm5.8 0c-.1 2-.5 3.8-1.1 5.2a7 7 0 0 0 3-5.2H16Z"/>',
  actualitate: '<path fill="currentColor" d="M4 4h16v12H5.2L4 17.2V4Zm2 2v6.8L6.8 12H18V6H6Zm-3 14h18v2H3v-2Z"/>',
  sport: '<path fill="currentColor" d="M12 2a10 10 0 1 1 0 20 10 10 0 0 1 0-20Zm0 4.3-3.3 2.4 1.3 3.9h4l1.3-3.9L12 6.3Z"/>',
  sanatate: '<path fill="currentColor" d="M10 3h4v7h7v4h-7v7h-4v-7H3v-4h7V3Z"/>',
  educatie: '<path fill="currentColor" d="M12 3 1 9l11 6 9-4.9V17h2V9L12 3Zm-6 9.2v4L12 20l6-3.8v-4L12 15.5l-6-3.3Z"/>',
  techStiinta: '<path fill="currentColor" d="M7 3h10v2h2v2h2v2h-2v2h2v2h-2v2h2v2h-2v2h-2v2H7v-2H5v-2H3v-2h2v-2H3v-2h2V9H3V7h2V5h2V3Zm0 4v10h10V7H7Zm2 2h6v6H9V9Z"/>',
};
const CATEGORIES = { politica: 'Politică', economie: 'Economie', extern: 'Extern', actualitate: 'Actualitate', sport: 'Sport', techStiinta: 'Tech & Știință', sanatate: 'Sănătate', educatie: 'Educație' };
const PLAY = '<svg viewBox="0 0 24 24"><path fill="currentColor" d="M8 5v14l11-7z"/></svg>';

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const fold = (s) => String(s ?? '').toLowerCase().normalize('NFD').replace(/[̀-ͯ]/g, '').replace(/[^a-z0-9]+/g, ' ').trim();

const state = {
  view: 'today',
  lastView: 'today',
  feed: null,
  failed: new Set(),
  needsCheck: new Set(), // failed outlets whose site wants a check passed in a browser
  lookup: new Map(), // id → { article, story }
  latest: null,
  latestSeen: new Set(),
  latestFilter: 'all',
  latestShown: 120,
  autoRefresh: false,
  savedCount: 0,
  active: true,
  focused: document.hasFocus(),
  power: { onBattery: false, batterySaver: false, percent: null },
  loadingFeed: false,
  loadingLatest: false,
  reader: null,
  read: new Set(),
  soft: new Set(),
  clickbait: new Set(),
  filters: { hardNews: false, hideRead: false, clickbait: false },
  briefing: { period: null, day: null, data: null, loading: false },
  edition: { day: null, data: null, loading: false, error: null },
  storage: null,
};

// ---------- Formatting (Bucharest time) ----------

const TZ = 'Europe/Bucharest';
const fmt = (o) => new Intl.DateTimeFormat('ro-RO', { timeZone: TZ, ...o });
const clockFmt = fmt({ hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });
const timeFmt = fmt({ hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
const secFmt = fmt({ second: '2-digit' });
const dayFmt = fmt({ day: 'numeric', month: 'long' });
const shortFmt = fmt({ day: 'numeric', month: 'short', year: 'numeric' });
const longFmt = fmt({ weekday: 'long', day: 'numeric', month: 'long', year: 'numeric', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
const weekdayFmt = fmt({ weekday: 'long', day: 'numeric', month: 'long' });
const isoDay = (ms) => fmt({ year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(ms));
const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1);

function ago(ms) {
  const min = Math.round((Date.now() - ms) / 60000);
  if (min < 1) return 'acum';
  if (min < 60) return `acum ${min} min`;
  const h = Math.floor(min / 60);
  if (h < 24 && isoDay(ms) === isoDay(Date.now())) return h === 1 ? 'acum o oră' : `acum ${h} ${h < 20 ? 'ore' : 'de ore'}`;
  if (isoDay(ms) === isoDay(Date.now() - 86400000)) return `ieri, ${timeFmt.format(ms)}`;
  return shortFmt.format(ms);
}

const monthShort = fmt({ day: 'numeric', month: 'short', year: 'numeric' });
/** Exact Romanian stamp: "13 dec. 2026 · 21:37" (date only when the outlet gave no time). */
function exactWhen(a) {
  if (a.precision === 'unknown') return '';
  const day = monthShort.format(a.publishedAt);
  return a.precision === 'day' ? day : `${day} · ${timeFmt.format(a.publishedAt)}`;
}
/** The outlet's hour of publication is known (not just the day, or nothing). */
const hasTime = (a) => a.precision !== 'unknown' && a.precision !== 'day';
/** "14:09" today, "23 dec., 14:09" earlier. */
const stampDay = fmt({ day: 'numeric', month: 'short' });
const stamp = (ms) => (isoDay(ms) === isoDay(Date.now()) ? timeFmt.format(ms) : `${stampDay.format(ms)}, ${timeFmt.format(ms)}`);
/** When the outlet itself last edited the story (changes in the first five minutes are still publishing). */
const outletEdit = (a) => (a.outletUpdatedAt && a.precision !== 'unknown' && a.outletUpdatedAt - a.publishedAt >= 300000 ? a.outletUpdatedAt : null);
const timesTooltip = (a) => [hasTime(a) ? `Publicat: ${stamp(a.publishedAt)}` : '', outletEdit(a) ? `Actualizat de redacție: ${stamp(outletEdit(a))}` : ''].filter(Boolean).join(' · ');
const exactView = () => state.view === 'search' || state.view === 'date';
/** Never prints a fake "chiar acum": unverified dates say so, day-only dates stay dates. */
function whenHtml(a) {
  let text;
  if (a.precision === 'unknown') text = '<span class="verifying">Se verifică data…</span>';
  else if (exactView()) text = esc(exactWhen(a));
  else if (a.precision === 'day') text = esc(monthShort.format(a.publishedAt));
  else text = esc(ago(a.publishedAt));
  return `<span data-when="${esc(a.id)}">${text}</span>`;
}

// ---------- Building blocks ----------

function logo(source, scale = 1) {
  const s = SOURCES[source];
  if (!s) return '';
  if (s.custom) return customLogo(s);
  const h = Math.round(s.h * scale);
  const img = `<img src="logos/${s.logo}" alt="${esc(s.name)}" style="height:${h}px">`;
  const pic = s.dark ? `<picture><source srcset="logos/${s.dark}" media="(prefers-color-scheme: dark)">${img}</picture>` : img;
  return `<span class="logo ${s.square ? 'square' : ''} ${s.plate ? 'plate' : ''}">${pic}</span>`;
}

const mark = (source) => {
  const s = SOURCES[source];
  if (s?.custom) return customMark(s);
  return s ? `<span class="mark ${s.fit}" role="img" aria-label="${esc(s.name)}" style="background-image:url(logos/${s.mark})${s.markBg ? `;background-color:${s.markBg}` : ''}"></span>` : '';
};

function coverage(story) {
  if (!story || story.sourceCount < 2) return '';
  const sources = [...new Set([story.lead, ...story.related].map((a) => a.source))].slice(0, 6);
  return `<span class="coverage"><span class="stack">${sources.map(mark).join('')}</span>${story.sourceCount} surse</span>`;
}

const authorSpan = (a, after = false) => {
  const sep = `<span class="sep" ${a.author ? '' : 'hidden'} data-aid-sep="${esc(a.id)}"></span>`;
  const who = `<span class="author ${a.author ? 'link' : ''}" data-aid="${esc(a.id)}" ${a.author ? `data-author="${esc(a.author)}" title="Toate articolele autorului"` : ''}>${esc(a.author ?? '')}</span>`;
  return after ? who + sep : sep + who;
};
/** ACTUALIZAT: the outlet edited the headline/summary on the same URL. */
const changeText = (a) => `${a.previousTitle ? `Titlu anterior: „${a.previousTitle}”` : 'Rezumat modificat'} (actualizat la ${stamp(a.contentUpdatedAt)})`;
const updatedTooltip = (a) => [timesTooltip(a), a.contentUpdatedAt ? changeText(a) : ''].filter(Boolean).join(' · ');
const updatedPill = (a) => (a.contentUpdatedAt || outletEdit(a) ? `<span class="updated-pill" title="${esc(updatedTooltip(a))}">ACTUALIZAT</span>` : '');
// Author first when known (cards), then the time, then coverage.
const metaLine = (a, story) => `<div class="meta">${authorSpan(a, true)}${whenHtml(a)}<span data-updated="${esc(a.id)}">${updatedPill(a)}</span>${coverage(story)}</div>`;
const videoBadge = (a, label = true) => (a.video ? `<span class="video-badge">${PLAY}${label ? 'Video' : ''}</span>` : '');

/** Second line of a Latest row: outlet, author, how long ago and the outlet's last edit. */
const wireMeta = (a) => `${mark(a.source)}<span>${esc(SOURCES[a.source]?.name)}</span>${authorSpan(a)}
  <span title="${esc(timesTooltip(a))}">· ${hasTime(a) ? `Publicat ${esc(ago(a.publishedAt))}` : '<span class="verifying">Se verifică ora publicării…</span>'}${outletEdit(a) ? ` · Actualizat ${esc(stamp(outletEdit(a)))}` : ''}</span>
  ${a.video ? '<span>· ▶ Video</span>' : ''}${updatedPill(a)}${a.isNew ? '<span class="new-badge">NOU</span>' : ''}`;
const wireTime = (a) => (hasTime(a) ? timeFmt.format(a.publishedAt) + (a.precision === 'second' ? `<small>:${secFmt.format(a.publishedAt).padStart(2, '0')}</small>` : '') : '<span class="verifying">…</span>');
/** A story no outlet gave any time for waits at the end until its page is read. */
const isUndated = (a) => a.precision === 'unknown' && !a.outletUpdatedAt;
const sortWire = (items) => items.sort((a, b) => isUndated(a) - isUndated(b) || b.publishedAt - a.publishedAt || (a.id < b.id ? -1 : 1));

function remember(a, story = null) {
  const known = state.lookup.get(a.id);
  state.lookup.set(a.id, { article: a, story: story ?? known?.story ?? null });
}

function card(a, story, hero = false) {
  remember(a, story);
  const img = a.imageUrl ? `<div class="media"><img src="${thumb(a.imageUrl, hero ? 960 : 640)}" alt="" loading="lazy" decoding="async">${videoBadge(a)}</div>` : '';
  return `<button class="card ${hero ? 'hero' : ''} ${state.read.has(a.id) ? 'read' : ''}" data-id="${esc(a.id)}">${img}
    <div class="body">${logo(a.source, hero ? 1.1 : 0.9)}<h2 class="title">${esc(a.title)}</h2>
    ${a.summary ? `<p class="summary">${esc(a.summary)}</p>` : ''}${metaLine(a, story)}</div></button>`;
}

function row(a, story = null, highlight = '') {
  remember(a, story);
  const title = highlight ? highlightTerms(a.title, highlight) : esc(a.title);
  const pic = a.imageUrl ? `<div class="thumb"><img src="${thumb(a.imageUrl, 240)}" alt="" loading="lazy" decoding="async">${videoBadge(a, false)}</div>` : '';
  return `<button class="row ${a.imageUrl ? '' : 'no-thumb'} ${state.read.has(a.id) ? 'read' : ''}" data-id="${esc(a.id)}">
    <div>${logo(a.source, 0.8)}<h3 class="title">${title}</h3>${metaLine(a, story)}</div>${pic}</button>`;
}

const rows = (html) => (html ? `<div class="rows">${html}</div>` : '');
const skeleton = () => `<div class="top-grid"><div class="skeleton sk-card" style="height:420px"></div><div class="side"><div class="skeleton sk-card"></div><div class="skeleton sk-card"></div></div></div>`;

function highlightTerms(text, query) {
  const terms = fold(query).split(' ').filter(Boolean);
  if (!terms.length) return esc(text);
  return String(text).split(/(\s+)/).map((w) => {
    const f = fold(w);
    return f && terms.some((t) => f.split(' ').some((p) => p.startsWith(t))) ? `<mark class="hl">${esc(w)}</mark>` : esc(w);
  }).join('');
}

function toast(message) {
  const el = $('#toast');
  el.textContent = message;
  el.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => { el.hidden = true; }, 3200);
}

// ---------- Sidebar ----------

function renderSidebar() {
  $('#nav-sources').innerHTML = SOURCE_IDS.map((s) => `<button class="nav-item" data-view="source:${s}">${mark(s)}${esc(SOURCES[s].name)}
    ${state.failed.has(s) ? '<span class="offline" title="Nu s-a putut actualiza">⚠</span>' : ''}</button>`).join('')
    + `<button class="nav-item quiet" id="nav-add-site">${PLUS}Adaugă site…</button>`;
  $('#nav-categories').innerHTML = Object.entries(CATEGORIES).map(([k, v]) => `<button class="nav-item" data-view="category:${k}">
    <span class="ico tile"><svg viewBox="0 0 24 24">${ICON[k]}</svg></span>${esc(v)}</button>`).join('');
  $('#saved-count').textContent = state.savedCount || '';
  renderFolderNav();
}

function highlightNav() {
  $$('[data-view]').forEach((b) => b.classList.toggle('active', b.dataset.view === state.view));
}

function updateFooter() {
  const busy = state.loadingFeed || state.loadingLatest;
  $('#footer-spinner').hidden = !busy;
  const last = Math.max(state.feed?.generatedAt ?? 0, state.latest?.generatedAt ?? 0);
  $('#footer-text').textContent = busy ? 'Se actualizează…' : last ? `Actualizat ${clockFmt.format(last)}` : '';
}

function updateLatestBadge() {
  const items = state.latest?.items ?? [];
  const unread = state.latestSeen.size ? items.filter((a) => !state.latestSeen.has(a.id)).length : 0;
  const badge = $('#latest-badge');
  badge.hidden = !unread || state.loadingLatest;
  badge.textContent = unread > 99 ? '99+' : String(unread);
  $('#latest-btn').classList.toggle('unread', unread > 0);
  $('#latest-spinner').hidden = !state.loadingLatest;
}

// ---------- Views ----------

function setView(view, { keepScroll = false } = {}) {
  if (view !== 'search') state.lastView = view;
  state.view = view;
  folderView.id = null;
  resetHydration();
  if (view !== 'search') $('#search-input').value = '';
  closeReader();
  highlightNav();
  render();
  if (!keepScroll) $('#scroller').scrollTop = 0;
  updateAutoRefresh();
}

function setTitle(title, subtitle = '', small = false) {
  $('#view-title').textContent = title;
  const sub = $('#view-subtitle');
  sub.textContent = subtitle;
  sub.classList.toggle('small', small);
}

function render() {
  state.lookup.clear();
  $('#toolbar-actions').innerHTML = '';
  const v = state.view;
  if (v === 'today') renderToday();
  else if (v === 'top') renderTop();
  else if (v === 'latest') renderLatest();
  else if (v === 'saved' || v === 'history') renderLibrary(v);
  else if (v === 'search') renderSearch();
  else if (v.startsWith('source:')) renderSource(v.slice(7));
  else if (v.startsWith('folder:')) renderFolder(v.slice(7));
  else if (v.startsWith('category:')) renderCategory(v.slice(9));
  else if (v === 'briefing') renderBriefing();
  else if (v === 'date') renderEdition();
  else if (v === 'settings') renderSettings();
  drawPicking();
  queueMicrotask(hydrateVisible);
}

const passes = (a) => !(state.filters.hardNews && state.soft.has(a.id)) && !(state.filters.clickbait && state.clickbait.has(a.id)) && !(state.filters.hideRead && state.read.has(a.id));
const visibleStories = () => (state.feed?.stories ?? []).filter((s) => !s.lead.isNoise && passes(s.lead));
/** Quick filters above Astăzi, Latest, categories and sources (there is no video filter). */
const filterBar = () => `<div class="pills quick"><button class="pill ${state.filters.hardNews ? 'active' : ''}" data-filter="hardNews">Fără advertoriale / monden</button>
  <button class="pill ${state.filters.clickbait ? 'active' : ''}" data-filter="clickbait">Fără clickbait</button>
  <button class="pill ${state.filters.hideRead ? 'active' : ''}" data-filter="hideRead">Ascunde citite</button></div>`;
const updatedNote = () => (state.feed ? `<p class="notice updated">Actualizat la ${clockFmt.format(state.feed.generatedAt)}</p>` : '');

function renderToday() {
  setTitle('Astăzi', cap(dayFmt.format(Date.now())));
  const page = $('#page');
  if (!state.feed) { page.innerHTML = skeleton(); return; }
  const stories = visibleStories();
  if (!stories.length) { page.innerHTML = '<div class="empty"><strong>Nu există știri</strong>Verifică conexiunea și apasă Ctrl+R.</div>'; return; }
  if (editorial.topic) { page.innerHTML = trendsHtml() + topicHtml(); return; }
  const used = new Set();
  const top = stories.slice(0, 7);
  top.forEach((s) => used.add(s));
  let html = trendsHtml() + filterBar() + `<h2 class="section-title accent">Cele mai importante</h2>`;
  html += `<div class="top-grid">${card(top[0].lead, top[0], true)}<div class="side">${top.slice(1, 3).map((s) => card(s.lead, s)).join('')}</div></div>`;
  if (top.length > 3) html += `<div class="grid" style="margin-top:16px">${top.slice(3, 7).map((s) => card(s.lead, s)).join('')}</div>`;
  for (const [cat, label] of Object.entries(CATEGORIES)) {
    const list = stories.filter((s) => !used.has(s) && s.lead.category === cat).slice(0, 4);
    if (!list.length) continue;
    list.forEach((s) => used.add(s));
    html += `<h2 class="section-title">${esc(label)}</h2><div class="grid">${list.map((s) => card(s.lead, s)).join('')}</div>`;
  }
  const rest = stories.filter((s) => !used.has(s)).slice(0, 30);
  if (rest.length) {
    const half = Math.ceil(rest.length / 2);
    html += `<h2 class="section-title">Mai multe știri</h2><div class="rows-2">${rows(rest.slice(0, half).map((s) => row(s.lead, s)).join(''))}${rows(rest.slice(half).map((s) => row(s.lead, s)).join(''))}</div>`;
  }
  page.innerHTML = html + updatedNote();
}

function renderTop() {
  setTitle('Cele mai importante', 'acoperite de mai multe surse', true);
  const page = $('#page');
  if (!state.feed) { page.innerHTML = skeleton(); return; }
  const stories = visibleStories().slice(0, 40);
  page.innerHTML = filterBar() + `<div class="top-grid" style="margin-top:8px">${stories[0] ? card(stories[0].lead, stories[0], true) : ''}<div class="side">${stories.slice(1, 3).map((s) => card(s.lead, s)).join('')}</div></div>
    <div style="height:16px"></div>${rows(stories.slice(3).map((s) => row(s.lead, s)).join(''))}${updatedNote()}`;
}

function renderCategory(cat) {
  setTitle(CATEGORIES[cat] ?? 'Categorie');
  const page = $('#page');
  if (!state.feed) { page.innerHTML = skeleton(); return; }
  const list = visibleStories().filter((s) => s.lead.category === cat).slice(0, 60);
  if (!list.length) { page.innerHTML = '<div class="empty"><strong>Nicio știre acum</strong>Revino mai târziu.</div>'; return; }
  page.innerHTML = filterBar() + `<div class="top-grid" style="margin-top:8px">${card(list[0].lead, list[0], true)}<div class="side">${list.slice(1, 3).map((s) => card(s.lead, s)).join('')}</div></div>
    <div style="height:16px"></div>${rows(list.slice(3).map((s) => row(s.lead, s)).join(''))}${updatedNote()}`;
}

/** The outlet wants a check that only a person can pass: they can open it and pass it there. */
const checkNotice = (source) => `<p class="notice">${esc(SOURCES[source].name)} cere o verificare în browser, așa că NewsRO nu poate aduce știri și poze noi. Se afișează ce e salvat local.
  <button class="btn" data-site-check="${esc(source)}">Deschide ${esc(SOURCES[source].name)}</button></p>`;

function renderSource(source) {
  setTitle(SOURCES[source]?.name ?? source);
  $('#toolbar-actions').innerHTML = logo(source, 1.2);
  const page = $('#page');
  if (!state.feed) { page.innerHTML = skeleton(); return; }
  const list = (state.feed.stories ?? []).flatMap((s) => {
    const a = [s.lead, ...s.related].find((x) => x.source === source && !x.isNoise);
    return a && passes(a) ? [{ a, s }] : [];
  }).sort((x, y) => y.a.publishedAt - x.a.publishedAt).slice(0, 80);
  let html = filterBar() + (state.needsCheck.has(source) ? checkNotice(source) : state.failed.has(source) ? `<p class="notice">${esc(SOURCES[source].name)} nu a putut fi actualizată acum; se afișează ultimele știri primite.</p>` : '');
  if (!list.length) { page.innerHTML = html + '<div class="empty"><strong>Nicio știre</strong>Sursa nu a răspuns.</div>'; return; }
  html += `<div class="grid" style="margin-top:8px">${list.slice(0, 6).map(({ a, s }) => card(a, s)).join('')}</div><div style="height:16px"></div>`;
  html += rows(list.slice(6).map(({ a, s }) => row(a, s)).join(''));
  page.innerHTML = html + updatedNote();
}

async function renderLibrary(shelf) {
  setTitle(shelf === 'saved' ? 'Articole salvate' : 'Istoric');
  const page = $('#page');
  const list = await invoke('library_list', { shelf }).catch(() => []);
  if (state.view !== shelf) return;
  if (shelf === 'saved') { state.savedCount = list.length; $('#saved-count').textContent = list.length || ''; }
  if (!list.length) {
    page.innerHTML = shelf === 'saved'
      ? '<div class="empty"><strong>Niciun articol salvat</strong>Apasă semnul de carte din articol (Ctrl+S) pentru a-l păstra aici.</div>'
      : '<div class="empty"><strong>Istoricul este gol</strong>Articolele citite apar aici.</div>';
    return;
  }
  if (shelf === 'history') $('#toolbar-actions').innerHTML = '<button class="btn" id="clear-history">Șterge istoricul</button>';
  page.innerHTML = `<div style="height:8px"></div>${rows(list.map((a) => row(a, state.lookup.get(a.id)?.story)).join(''))}`;
  drawPicking();
}

// ---------- Feed ----------

async function loadFeed(force = false) {
  if (state.loadingFeed) return;
  state.loadingFeed = true;
  $('#refresh-btn').classList.add('spinning');
  updateFooter();
  try {
    const feed = await invoke('get_feed', { force });
    state.feed = feed;
    state.failed = new Set(feed.failed);
    state.needsCheck = new Set(feed.needsCheck);
    await refreshSoft(feed.stories.flatMap((s) => [s.lead, ...s.related]));
    renderSidebar();
    if (state.view.startsWith('folder:')) { if (folderView.items.length <= 60) loadFolder(state.view.slice(7)); }
    else if (!['latest', 'search', 'saved', 'history', 'settings'].includes(state.view)) render();
    refreshFoldersSoon();
    // An outlet waiting for a browser check says so in its own list.
    const silent = feed.failed.filter((s) => !state.needsCheck.has(s));
    if (silent.length && feed.failed.length < SOURCE_IDS.length) toast(`Nu s-au putut actualiza: ${silent.map((s) => SOURCES[s]?.name).join(', ')}`);
    if (feed.failed.length === SOURCE_IDS.length) toast('Fără conexiune la surse. Încearcă din nou cu Ctrl+R.');
  } catch (e) {
    toast(`Eroare: ${e}`);
  } finally {
    state.loadingFeed = false;
    $('#refresh-btn').classList.remove('spinning');
    updateFooter();
  }
}

// ---------- Latest ----------

async function loadLatest() {
  if (state.loadingLatest) return;
  state.loadingLatest = true;
  updateLatestBadge();
  updateFooter();
  if (state.view === 'latest' && !state.latest) render();
  try {
    const data = await invoke('get_latest');
    const firstLoad = state.latestSeen.size === 0;
    // A story brought back on the page after a day is not news.
    data.items.forEach((a) => { a.isNew = !firstLoad && !state.latestSeen.has(a.id) && !isUndated(a) && Date.now() - a.publishedAt < 86400000; });
    for (const s of SOURCE_IDS) if (!data.failed.includes(s)) state.needsCheck.delete(s);
    (data.needsCheck ?? []).forEach((s) => state.needsCheck.add(s));
    state.latest = data;
    await refreshSoft(data.items);
    refreshFoldersSoon();
    if (firstLoad) markLatestSeen();
    if (state.view === 'latest') { render(); markLatestSeen(); }
  } catch (e) {
    toast(`Latest: ${e}`);
  } finally {
    state.loadingLatest = false;
    updateLatestBadge();
    updateFooter();
    if (state.view === 'latest') renderLatestHeader();
  }
}

function markLatestSeen() {
  const ids = (state.latest?.items ?? []).map((a) => a.id);
  for (const id of ids) state.latestSeen.add(id);
  const keep = [...state.latestSeen].slice(-600);
  state.latestSeen = new Set(keep);
  invoke('set_setting', { key: 'latestSeen', value: JSON.stringify(keep) }).catch(() => {});
  updateLatestBadge();
}

function renderLatestHeader() {
  const data = state.latest;
  const sub = data ? `Actualizat ${clockFmt.format(data.generatedAt)}${data.failed.length ? ` · indisponibil: ${data.failed.map((s) => SOURCES[s]?.name).join(', ')}` : ''}` : 'Toate sursele, la secundă';
  setTitle('Latest', sub, true);
  $('#toolbar-actions').innerHTML = `<label class="toggle" title="Oprit implicit. Se oprește automat la minimizare, pierderea focusului, schimbarea paginii sau Battery Saver.">
    <input type="checkbox" id="auto-refresh" ${state.autoRefresh ? 'checked' : ''}>Auto-refresh 60s</label>`;
}

function renderLatest() {
  renderLatestHeader();
  const page = $('#page');
  const data = state.latest;
  if (!data) { page.innerHTML = '<div class="skeleton sk-line"></div>'.repeat(10); return; }
  const items = data.items.filter((a) => (state.latestFilter === 'all' || a.source === state.latestFilter) && passes(a));
  let html = filterBar() + `<div class="pills"><button class="pill ${state.latestFilter === 'all' ? 'active' : ''}" data-lfilter="all">Toate sursele</button>${SOURCE_IDS.map((s) =>
    `<button class="pill ${state.latestFilter === s ? 'active' : ''}" data-lfilter="${s}">${mark(s)}${esc(SOURCES[s].name)}</button>`).join('')}</div>`;
  if (state.needsCheck.has(state.latestFilter)) html += checkNotice(state.latestFilter);
  if (!items.length) { page.innerHTML = html + '<div class="empty"><strong>Nimic nou</strong>Apasă Ctrl+R pentru a verifica din nou.</div>'; return; }
  const today = isoDay(Date.now());
  let lastDay = today;
  html += '<div class="wire">';
  for (const a of items.slice(0, state.latestShown)) {
    remember(a);
    const day = isUndated(a) ? 'undated' : isoDay(a.publishedAt);
    if (day !== lastDay) {
      html += `</div><div class="wire-day">${esc(isUndated(a) ? 'Se verifică data' : cap(weekdayFmt.format(a.publishedAt)))}</div><div class="wire">`;
      lastDay = day;
    }
    const pic = a.imageUrl ? `<div class="wire-thumb"><img src="${thumb(a.imageUrl, 240)}" alt="" loading="lazy" decoding="async"></div>` : '';
    html += `<button class="wire-item ${pic ? '' : 'no-thumb'} ${state.read.has(a.id) ? 'read' : ''}" data-id="${esc(a.id)}"><div class="wire-time" data-when="${esc(a.id)}">${wireTime(a)}</div>
      <div><p class="wire-title">${esc(a.title)}</p><div class="wire-meta" data-wire-meta="${esc(a.id)}">${wireMeta(a)}</div></div>${pic}</button>`;
  }
  html += '</div>';
  if (items.length > state.latestShown) html += `<button class="more-btn" id="latest-more">Mai multe (${items.length - state.latestShown})</button>`;
  page.innerHTML = html.replace('<div class="wire"></div>', '');
  checkEditsSoon();
}

// ---------- Smooth scrolling ----------

const scrollWork = { timer: null, waiting: [] };

function scrolled() {
  clearTimeout(scrollWork.timer);
  scrollWork.timer = setTimeout(() => {
    scrollWork.timer = null;
    for (const work of scrollWork.waiting.splice(0)) work();
  }, 200);
}

/** Bylines, dates and edits found in the background change the page only while it stands still. */
function atRest(work) {
  if (scrollWork.timer) scrollWork.waiting.push(work); else work();
}

/** Rows below the screen get their pictures on disk before they arrive (this decodes nothing in the page). */
function watchPictures() {
  let near = [];
  let asked = '';
  const watched = new WeakSet();
  const ahead = new IntersectionObserver((entries) => {
    const left = new Set(entries.filter((e) => !e.isIntersecting).map((e) => e.target));
    near = near.filter((el) => el.isConnected && !left.has(el)).concat(entries.filter((e) => e.isIntersecting).map((e) => e.target));
    const pictures = [];
    for (const el of near) {
      const img = el.querySelector('img[loading="lazy"]');
      if (!img || img.complete) continue;
      const q = new URL(img.src).searchParams;
      if (q.get('u')) pictures.push([q.get('u'), Number(q.get('w'))]);
    }
    const next = JSON.stringify(pictures);
    if (!pictures.length || next === asked) return;
    asked = next;
    invoke('prefetch_thumbnails', { pictures: pictures.slice(0, 40) }).catch(() => {});
  }, { root: $('#scroller'), rootMargin: '0px 0px 1200px 0px' });
  let planned = false;
  new MutationObserver(() => {
    if (planned) return;
    planned = true;
    requestAnimationFrame(() => {
      planned = false;
      for (const el of $$('#page [data-id]')) if (!watched.has(el)) { watched.add(el); ahead.observe(el); }
    });
  }).observe($('#page'), { childList: true, subtree: true });
}

// ---------- Auto-refresh (Latest only, off by default, never in the background) ----------

let autoTimer = null;

function autoRefreshAllowed() {
  return state.autoRefresh && state.view === 'latest' && state.active && state.focused
    && document.visibilityState === 'visible' && !state.power.batterySaver;
}

function updateAutoRefresh() {
  clearInterval(autoTimer);
  autoTimer = null;
  if (!autoRefreshAllowed()) return;
  autoTimer = setInterval(async () => {
    state.power = await invoke('power_status').catch(() => state.power);
    if (!autoRefreshAllowed()) {
      updateAutoRefresh();
      if (state.power.batterySaver) toast('Auto-refresh oprit: Battery Saver este activ.');
      return;
    }
    loadLatest();
  }, 60000);
}

function setIdle() {
  document.body.classList.toggle('idle', !(state.active && document.visibilityState === 'visible'));
}

// ---------- Search ----------

const search = { query: '', token: 0, date: null, local: [], localMore: false, remote: [], page: 1, withMore: [], failed: [], loading: false, sources: new Set(), mode: 'all', sort: 'relevance', scan: null };
const LOCAL_PAGE = 60;
let searchDebounce = null;

function scheduleSearch() {
  clearTimeout(searchDebounce);
  searchDebounce = setTimeout(runSearch, 380);
}

const selectedSources = () => [...search.sources];

async function runSearch() {
  clearTimeout(searchDebounce);
  const query = $('#search-input').value.trim();
  if (!query) { if (state.view === 'search') setView(state.lastView); return; }
  const token = ++search.token;
  Object.assign(search, { query, date: null, local: [], localMore: false, remote: [], page: 1, withMore: [], failed: [], loading: true, scan: null });
  invoke('deep_scan_cancel').catch(() => {});
  if (state.view !== 'search') { state.view = 'search'; highlightNav(); closeReader(); updateAutoRefresh(); }
  render();
  const detected = await invoke('detect_date', { query }).catch(() => null);
  if (token !== search.token) return;
  if (detected) {
    search.date = { title: detected.title, keywords: detected.keywords, loading: true };
    if (search.sort === 'relevance' && !detected.keywords) search.sort = 'newest';
    render();
    try {
      const res = await invoke('date_archive', { query, sources: selectedSources() });
      if (token !== search.token) return;
      search.date = res;
    } catch (e) {
      if (token !== search.token) return;
      search.date = { title: detected.title, error: String(e) };
    }
    search.loading = false;
    render();
    return;
  }
  search.local = await invoke('search_local', { query, mode: search.mode, sort: search.sort, sources: selectedSources(), offset: 0 }).catch(() => []);
  search.localMore = search.local.length >= LOCAL_PAGE;
  if (token !== search.token) return;
  render();
  hydrateVisible(true);
  await fetchRemote(1, token);
}

async function fetchRemote(page, token = search.token, only = null) {
  const targets = only ?? (page > 1 ? search.withMore : selectedSources());
  search.loading = true;
  render();
  try {
    const res = await invoke('search_archives', { query: search.query, page, sources: targets });
    if (token !== search.token) return;
    const seen = new Set(search.remote.map((a) => a.id));
    search.remote.push(...res.articles.filter((a) => !seen.has(a.id)));
    if (only) { search.failed = search.failed.filter((s) => !only.includes(s)).concat(res.failed); search.withMore = [...new Set([...search.withMore, ...res.withMore])]; }
    else { search.withMore = res.withMore; search.failed = res.failed; search.page = page; }
  } catch (e) {
    if (token !== search.token) return;
    search.failed = targets.length ? targets : SOURCE_IDS;
  }
  search.loading = false;
  render();
  hydrateVisible(false);
}

async function deepScan() {
  const token = search.token;
  search.scan = { page: 3, maxPages: 15, found: search.remote.length, running: true };
  render();
  try {
    const res = await invoke('deep_scan_start', { query: search.query, sources: selectedSources() });
    if (token !== search.token) return;
    const seen = new Set(search.remote.map((a) => a.id));
    search.remote.push(...res.articles.filter((a) => !seen.has(a.id)));
    search.failed = res.failed;
  } catch (e) { toast(String(e)); }
  if (token !== search.token) return;
  search.scan = { ...search.scan, running: false, done: true };
  render();
  hydrateVisible(false);
}

async function loadMoreLocal() {
  const token = search.token;
  const more = await invoke('search_local', { query: search.query, mode: search.mode, sort: search.sort, sources: selectedSources(), offset: search.local.length }).catch(() => []);
  if (token !== search.token) return;
  const seen = new Set(search.local.map((a) => a.id));
  search.local.push(...more.filter((a) => !seen.has(a.id)));
  search.localMore = more.length >= LOCAL_PAGE;
  render();
  hydrateVisible(false);
}

function matches(a, query, mode) {
  const terms = fold(query).split(' ').filter(Boolean);
  if (!terms.length) return true;
  const field = mode === 'title' ? a.title : mode === 'author' ? (a.author ?? '') : `${a.title} ${a.summary} ${a.author ?? ''} ${SOURCES[a.source]?.name ?? ''}`;
  const words = fold(field).split(' ');
  return terms.every((t) => words.some((w) => w.startsWith(t)));
}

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

function searchControls() {
  const all = search.date ? (search.date.articles ?? []) : [...search.local, ...search.remote];
  const counts = {};
  const seenIds = new Set();
  for (const a of all) if (!seenIds.has(a.id)) { seenIds.add(a.id); counts[a.source] = (counts[a.source] ?? 0) + 1; }
  const n = (s) => (counts[s] ? `<span class="n">${counts[s]}</span>` : '');
  const chips = `<div class="pills"><button class="pill ${search.sources.size ? '' : 'active'}" data-ssrc="all">Toate sursele<span class="n">${seenIds.size || ''}</span></button>${SOURCE_IDS.map((s) =>
    `<button class="pill ${search.sources.has(s) ? 'active' : ''}" data-ssrc="${s}">${mark(s)}${esc(SOURCES[s].name)}${n(s)}</button>`).join('')}</div>`;
  const mode = search.date ? '' : `<select class="select" id="search-mode" aria-label="Potrivire">
      <option value="all" ${search.mode === 'all' ? 'selected' : ''}>Toate</option>
      <option value="title" ${search.mode === 'title' ? 'selected' : ''}>După titlu</option>
      <option value="author" ${search.mode === 'author' ? 'selected' : ''}>După autor</option></select>`;
  const sort = `<select class="select" id="search-sort" aria-label="Sortare">
      <option value="relevance" ${search.sort === 'relevance' ? 'selected' : ''}>Relevanță</option>
      <option value="newest" ${search.sort === 'newest' ? 'selected' : ''}>Cele mai noi</option>
      <option value="oldest" ${search.sort === 'oldest' ? 'selected' : ''}>Cele mai vechi</option></select>`;
  return { chips, selects: mode + sort };
}

function renderSearch() {
  const q = search.query;
  const page = $('#page');
  const { chips, selects } = searchControls();
  $('#toolbar-actions').innerHTML = selects;
  if (search.date) { renderDateSearch(chips); return; }
  $('#toolbar-actions').insertAdjacentHTML('beforeend', '<button class="btn" id="search-folder">Salvează ca dosar</button>');
  setTitle(`„${q}”`, 'în toate arhivele, fără limită de dată', true);
  const inSources = (a) => !search.sources.size || search.sources.has(a.source);
  const local = sortList(search.local.filter((a) => inSources(a) && matches(a, q, search.mode)), q).slice(0, 40);
  const localIds = new Set(local.map((a) => a.id));
  const remote = sortList(search.remote.filter((a) => inSources(a) && !localIds.has(a.id) && (search.mode === 'all' || matches(a, q, search.mode))), q);
  let html = searchLayout() + chips;
  dossierButton(q, '#search-dossier');
  if (search.timeline) { page.innerHTML = searchLayout() + '<div id="timeline"></div>'; showSearchTimeline(); return; }
  if (local.length) html += `<div class="search-section"><span>Din știrile salvate local</span><span>${local.length}</span></div>${rows(local.map((a) => row(a, null, q)).join(''))}`;
  html += `<div class="search-section"><span>Din arhivele publicațiilor</span><span>${search.loading ? 'se caută…' : remote.length}</span></div>`;
  if (remote.length) html += rows(remote.map((a) => row(a, null, q)).join(''));
  else if (!search.loading) html += `<p class="notice">Niciun rezultat în arhive${search.mode !== 'all' ? ' pentru acest filtru' : ''}.</p>`;
  if (search.loading) html += '<div class="skeleton sk-line"></div><div class="skeleton sk-line"></div><div class="skeleton sk-line" style="width:60%"></div>';
  if (!search.loading && search.failed.length) html += `<p class="notice">Nu au răspuns: ${search.failed.map((s) => SOURCES[s]?.name).join(', ')} <button class="btn" id="search-retry">Reîncearcă</button></p>`;
  if (!search.loading && search.localMore) html += '<button class="more-btn" id="local-more">Mai multe din indexul local</button>';
  if (!search.loading && search.withMore.length) html += '<button class="more-btn" id="search-more">Încarcă mai multe rezultate</button>';
  const sc = search.scan;
  if (sc?.running) html += `<div class="scan"><span class="spinner small"></span><span id="scan-text">Se scanează arhiva: pagina ${sc.page}/${sc.maxPages} · ${sc.found} rezultate</span><button class="btn" id="scan-stop">Oprește scanarea</button></div>`;
  else if (!search.loading && !sc?.done) html += '<button class="more-btn" id="deep-scan">Scanează profund arhiva (toate paginile)</button>';
  else if (sc?.done) html += `<p class="notice">Scanare completă: ${search.remote.length} rezultate din arhive.</p>`;
  page.innerHTML = html;
}

const STATUS_TEXT = { found: (s) => `${s.count}`, empty: () => 'nimic', failed: () => 'nu a răspuns', unavailable: (s) => s.reason };

function renderDateSearch(chips) {
  const d = search.date;
  setTitle('Arhivă', d.keywords?.length ? `„${[].concat(d.keywords).join(' ')}”` : '', true);
  let html = `<div class="search-head"><span class="date-pill">📅 Arhiva: ${esc(d.title)}</span>
    <span class="day-nav"><button class="btn" id="day-prev" ${d.previousQuery ? '' : 'disabled'}>◀ Ziua anterioară</button>
    <button class="btn" id="day-next" ${d.nextQuery ? '' : 'disabled'}>Ziua următoare ▶</button></span></div>${chips}`;
  if (d.loading || search.loading) { $('#page').innerHTML = html + '<div class="skeleton sk-line"></div>'.repeat(8); return; }
  if (d.error) { $('#page').innerHTML = html + `<p class="notice">${esc(d.error)}</p>`; return; }
  const notes = Object.entries(d.statuses ?? {}).map(([s, st]) => `<span class="status-note" title="${esc(SOURCES[s]?.name)}">${mark(s)}${esc(STATUS_TEXT[st.state]?.(st) ?? '')}</span>`).join('');
  html += `<div class="status-notes">${notes}</div>`;
  const list = sortList(d.articles.filter((a) => !search.sources.size || search.sources.has(a.source)), d.keywords || '');
  html += `<div class="search-section"><span>${list.length} articole</span><span>${esc(d.title)}</span></div>`;
  html += list.length ? rows(list.slice(0, 400).map((a) => row(a, null, d.keywords)).join('')) : '<div class="empty"><strong>Niciun articol găsit</strong>Încearcă altă zi sau alte surse.</div>';
  $('#page').innerHTML = html;
}

// ---------- Reader View ----------

let hlsLoader = null;

function loadHls() {
  // hls.js is loaded only when the user presses Play on an HLS stream, never at startup.
  hlsLoader ??= new Promise((resolve, reject) => {
    const s = document.createElement('script');
    s.src = 'vendor/hls.light.min.js';
    s.onload = () => resolve(window.Hls);
    s.onerror = () => { hlsLoader = null; reject(new Error('hls.js')); };
    document.head.appendChild(s);
  });
  return hlsLoader;
}

async function openArticle(id) {
  const found = state.lookup.get(id);
  if (!found) return;
  const { article, story } = found;
  teardownMedia();
  state.reader = { article, story, content: null, hls: null, video: null, playable: null };
  closeFind();
  markRead(article.id, true);
  const reader = $('#reader');
  reader.hidden = false;
  requestAnimationFrame(() => reader.classList.add('open'));
  $('#reader-logo').innerHTML = logo(article.source, 1.1);
  $('#reader-scroll').scrollTop = 0;
  renderReader();
  invoke('library_add_history', { article }).catch(() => {});
  invoke('library_is_saved', { id: article.id }).then((saved) => setSaved(saved)).catch(() => {});
  try {
    const opened = await invoke('get_article', { url: article.url, title: article.title, summary: article.summary });
    if (state.reader?.article.id !== article.id) return;
    const content = opened.content;
    Object.assign(state.reader, { content, offline: opened.offline });
    if (opened.updated) Object.assign(article, opened.updated);
    if (content.author && !article.author) applyAuthor(article.id, content.author);
  } catch (e) {
    if (state.reader?.article.id !== article.id) return;
    Object.assign(state.reader, { content: { error: String(e) }, wayback: { lost: true } });
  }
  renderReader();
}

function setSaved(saved) {
  $('#reader-save').classList.toggle('on', saved);
  $('#reader-save .bm').setAttribute('d', saved ? 'M6 3h12a1 1 0 0 1 1 1v17l-7-4-7 4V4a1 1 0 0 1 1-1Z' : 'M6 3h12a1 1 0 0 1 1 1v17l-7-4-7 4V4a1 1 0 0 1 1-1Zm1 2v12.6l5-2.9 5 2.9V5H7Z');
}

function renderReader() {
  const r = state.reader;
  if (!r) return;
  const { article, story, content } = r;
  const loading = content == null;
  const failed = content?.error || (content?.method === 'feedSummary' && !(content.blocks?.length > 1));
  const title = content?.title || article.title;
  const author = content?.author || article.author;
  // The article's own time is the settled one: a page dated again keeps its first publication.
  const published = hasTime(article) ? article.publishedAt : content?.publishedAt || article.publishedAt;
  const dateKnown = article.precision !== 'unknown' || !!content?.publishedAt;
  const dateText = !dateKnown ? (loading ? 'Se verifică data…' : 'Ora publicării nu este afișată de sursă') : article.precision === 'day' && !content?.publishedAt ? cap(weekdayFmt.format(published)) : cap(longFmt.format(published));
  const updatedNote = `<div class="updated-note" id="reader-updated" ${article.contentUpdatedAt ? '' : 'hidden'}>${article.contentUpdatedAt ? `<span class="updated-pill">ACTUALIZAT</span> ${esc(changeText(article))}` : ''}</div>`;
  const lead = content?.leadImage || article.imageUrl;
  let media = '';
  if (content?.video) {
    const poster = content.video.posterUrl || lead;
    media = `<div class="player" id="player">${poster ? `<img class="poster" src="${thumb(poster, 960)}" alt="">` : ''}
      <button class="play-btn" id="play-btn" aria-label="Redă videoclipul"><span>${PLAY}</span></button></div>
      <div class="video-fallback"><span id="video-note">Videoclipul pornește doar când apeși Play.</span><span class="video-actions"><button id="video-clean">Mod web curat</button><button id="video-browser">Deschide în browser ↗</button></span></div>`;
  } else if (lead) {
    media = `<img class="reader-hero" src="${thumb(lead, 960)}" alt="">`;
  }
  let body;
  if (loading) {
    body = (article.summary ? `<p class="lead" data-seg="l">${esc(article.summary)}</p>` : '') + '<div class="skeleton sk-line"></div>'.repeat(3) + '<div class="skeleton sk-line" style="width:70%"></div>';
  } else if (failed) {
    const own = content.blocks?.[0]?.text;
    const text = own ?? article.summary;
    body = (text ? `<p class="lead" data-seg="${own ? 'b0' : 'l'}">${esc(text)}</p>` : '') +
      `<p class="notice">${content.error ? esc(content.error) : 'Acest articol are doar un rezumat.'}</p>`;
  } else {
    let first = true;
    body = content.blocks.map((b, i) => {
      switch (b.type) {
        case 'paragraph': { const cls = first ? ' class="lead"' : ''; first = false; return `<p${cls} data-seg="b${i}">${esc(b.text)}</p>`; }
        case 'heading': return `<h2 data-seg="b${i}">${esc(b.text)}</h2>`;
        case 'quote': return `<blockquote data-seg="b${i}">${esc(b.text)}</blockquote>`;
        case 'listItem': return `<li data-seg="b${i}">${esc(b.text)}</li>`;
        case 'image': return `<figure><img src="${thumb(b.url, 960)}" alt="" loading="lazy" decoding="async">${b.caption ? `<figcaption data-seg="b${i}">${esc(b.caption)}</figcaption>` : ''}</figure>`;
        default: return '';
      }
    }).join('');
  }
  const cov = story?.related.length ? '<section class="coverage-list" id="compare"></section>' : '';
  const minutes = content?.blocks ? Math.max(1, Math.round(content.blocks.reduce((n, b) => n + (b.text ? b.text.split(/\s+/).length : 0), 0) / 220)) : 0;
  $('#reader-body').innerHTML = `${media}<div class="reader-text"><h1 data-seg="t">${esc(title)}</h1>
    <div class="byline">${author ? `<span class="author link" data-author="${esc(author)}" title="Toate articolele autorului">${esc(author)}</span><span>·</span>` : ''}<span title="${esc(timesTooltip(article))}">${esc(dateText)}</span>${outletEdit(article) ? `<span>· Actualizat ${esc(stamp(outletEdit(article)))}</span>` : ''}${minutes ? `<span>· ${minutes} min</span>` : ''}</div>${copyBanner(r)}${updatedNote}
    ${body}<div id="wayback">${waybackHtml()}</div></div><div class="reader-links"><button class="btn" id="reader-open-inline">Deschide pe ${esc(SOURCES[article.source]?.name ?? 'site')} ↗</button>
    <button class="btn" id="reader-topic">Evoluția subiectului</button><button class="btn" id="reader-quotes" hidden></button></div>
    <section class="coverage-list" id="reader-names"></section>${cov}`;
  readerExtras();
}

async function playVideo() {
  const r = state.reader;
  const video = r?.content?.video;
  const player = $('#player');
  if (!video || !player) return;
  player.innerHTML = '<div class="loading"><span class="spinner"></span></div>';
  let playable;
  try {
    playable = await invoke('resolve_video', { video, page: r.article.url });
  } catch {
    playable = { src: null, embed: null };
  }
  if (state.reader !== r) return;
  r.playable = playable;
  invoke('set_video_active', { active: true }).catch(() => {});
  const note = $('#video-note');
  const embedFallback = () => {
    teardownMedia();
    if (playable.embed) {
      // Loaded as-is (no script blocking), so players with anti-adblock checks still work.
      player.innerHTML = `<iframe src="${esc(playable.embed)}" allow="autoplay; fullscreen; picture-in-picture; encrypted-media" allowfullscreen referrerpolicy="strict-origin-when-cross-origin"></iframe>`;
      if (note) note.textContent = 'Player-ul publicației. Dacă nu pornește, deschide videoclipul în browser.';
    } else {
      player.innerHTML = '<div class="loading" style="color:#fff">Videoclipul nu poate fi redat aici.</div>';
      if (note) note.textContent = 'Deschide videoclipul în browser.';
    }
  };
  if (!playable.src) { embedFallback(); return; }
  const v = document.createElement('video');
  v.controls = true;
  v.autoplay = true;
  v.playsInline = true;
  v.preload = 'metadata';
  player.innerHTML = '';
  player.appendChild(v);
  r.video = v;
  v.addEventListener('error', embedFallback, { once: true });
  watchStall(v, r, embedFallback);
  if (playable.hls && !v.canPlayType('application/vnd.apple.mpegurl')) {
    try {
      const Hls = await loadHls();
      if (state.reader !== r) return;
      if (!Hls.isSupported()) { embedFallback(); return; }
      const hls = new Hls({ maxBufferLength: 20, maxMaxBufferLength: 30, backBufferLength: 10, enableWorker: true, lowLatencyMode: false });
      r.hls = hls;
      let recovered = 0;
      hls.on(Hls.Events.ERROR, (_, data) => {
        if (!data.fatal) return;
        // One media / network recovery attempt before the publisher's own player takes over.
        if (recovered++ < 2 && data.type === Hls.ErrorTypes.MEDIA_ERROR) hls.recoverMediaError();
        else if (recovered < 3 && data.type === Hls.ErrorTypes.NETWORK_ERROR) hls.startLoad();
        else embedFallback();
      });
      hls.loadSource(playable.src);
      hls.attachMedia(v);
    } catch {
      embedFallback();
      return;
    }
  } else {
    v.src = playable.src;
  }
  v.play().catch(() => {});
  if (note) note.textContent = 'Redare fără reclame.';
}

/** Stall recovery (Digi24 originals stall after ~1 s): reload from the current position once,
 *  then fall back to the publisher's player. */
function watchStall(v, r, fallback) {
  let timer = null;
  let retried = false;
  const clear = () => { clearTimeout(timer); timer = null; };
  const arm = () => {
    if (timer || v.paused || v.ended) return;
    timer = setTimeout(() => {
      timer = null;
      if (state.reader !== r || r.video !== v || v.readyState >= 3) return;
      if (!retried && !r.hls) {
        retried = true;
        const t = v.currentTime;
        v.load();
        v.currentTime = t;
        v.play().catch(() => {});
        arm();
      } else if (!r.hls || retried) {
        fallback();
      }
    }, 9000);
  };
  v.addEventListener('waiting', arm);
  v.addEventListener('stalled', arm);
  for (const e of ['playing', 'canplay', 'pause', 'ended']) v.addEventListener(e, clear);
}

/** "Mod web curat": the publisher's own player page in an iframe, nothing else of the site. */
async function cleanWebMode() {
  const r = state.reader;
  const video = r?.content?.video;
  const player = $('#player');
  if (!video || !player) { openExternal(r?.article.url); return; }
  let playable = r.playable;
  if (!playable) {
    try { playable = await invoke('resolve_video', { video, page: r.article.url }); } catch { playable = null; }
    if (state.reader !== r) return;
    r.playable = playable;
  }
  const embed = playable?.embed ?? video.embedUrl;
  if (!embed) { toast('Nu există un player curat pentru acest videoclip. Deschid în browser.'); openExternal(r.article.url); return; }
  teardownMedia();
  invoke('set_video_active', { active: true }).catch(() => {});
  player.innerHTML = `<iframe src="${esc(embed)}" allow="autoplay; fullscreen; picture-in-picture; encrypted-media" allowfullscreen referrerpolicy="strict-origin-when-cross-origin"></iframe>`;
  const note = $('#video-note');
  if (note) note.textContent = 'Mod web curat: doar player-ul publicației.';
}

const openExternal = (url) => url && invoke('open_external', { url }).catch((err) => toast(String(err)));

/** Full media teardown: memory goes back to baseline as soon as the reader closes. */
/** Stops and removes every player in the reader; `closing` also forgets the open article. */
function teardownMedia(closing = false) {
  const r = state.reader;
  if (r?.hls) { try { r.hls.destroy(); } catch { /* already gone */ } r.hls = null; }
  $$('#reader video').forEach((v) => { v.pause(); v.removeAttribute('src'); v.load(); v.remove(); });
  $$('#reader iframe').forEach((f) => { f.src = 'about:blank'; f.remove(); });
  if (r) r.video = null;
  if (closing) state.reader = null;
  invoke('set_video_active', { active: false }).catch(() => {});
}

function closeReader() {
  const reader = $('#reader');
  if (reader.hidden) return;
  teardownMedia(true);
  reader.classList.remove('open');
  setTimeout(() => { if (!reader.classList.contains('open')) { reader.hidden = true; $('#reader-body').innerHTML = ''; } }, 230);
}

async function setReaderSize(delta) {
  const current = parseInt(getComputedStyle(document.documentElement).getPropertyValue('--reader-size'), 10) || 19;
  const size = Math.min(28, Math.max(14, current + delta));
  document.documentElement.style.setProperty('--reader-size', `${size}px`);
  invoke('set_setting', { key: 'readerSize', value: String(size) }).catch(() => {});
}

function setSerif(on) {
  document.documentElement.style.setProperty('--reader-font', on ? '"Georgia", "Cambria", serif' : 'var(--font)');
  $('#text-serif').classList.toggle('on', on);
}

// ---------- Authors (background enrichment results) ----------

function applyAuthor(id, author) {
  const entry = state.lookup.get(id);
  if (entry && !entry.article.author) entry.article.author = author;
  for (const list of [state.latest?.items, search.local, search.remote, search.date?.articles]) {
    const a = list?.find((x) => x.id === id);
    if (a && !a.author) a.author = author;
  }
  for (const st of state.feed?.stories ?? []) {
    for (const a of [st.lead, ...st.related]) if (a.id === id && !a.author) a.author = author;
  }
  const sel = CSS.escape(id);
  $$(`[data-aid="${sel}"]`).forEach((el) => { if (!el.textContent) el.textContent = author; });
  $$(`[data-aid-sep="${sel}"]`).forEach((el) => { el.hidden = false; });
}

// ---------- Refresh ----------

async function forceRefresh() {
  if (state.view === 'search' && search.query) { runSearch(); return; }
  await Promise.all([loadFeed(true), loadLatest()]);
}

// ---------- Events ----------

function bind() {
  document.addEventListener('error', (e) => {
    if (e.target?.tagName === 'IMG') { e.target.style.visibility = 'hidden'; }
  }, true);

  document.addEventListener('click', (e) => {
    hideMenu(e);
    const au = e.target.closest('[data-author]');
    if (au) { e.stopPropagation(); searchAuthor(au.dataset.author); return; }
    const flt = e.target.closest('[data-filter]');
    if (flt) { toggleFilter(flt.dataset.filter); return; }
    const mi = e.target.closest('[data-menu]');
    if (mi) { menuAction(mi.dataset.menu); return; }
    const nav = e.target.closest('[data-view]');
    if (nav) { setView(nav.dataset.view); if (nav.dataset.view === 'latest') loadLatestIfStale(); return; }
    const item = e.target.closest('[data-id]');
    if (item) { openArticle(item.dataset.id); return; }
    const lf = e.target.closest('[data-lfilter]');
    if (lf) { state.latestFilter = lf.dataset.lfilter; state.latestShown = 120; render(); return; }
    const ss = e.target.closest('[data-ssrc]');
    if (ss) {
      const s = ss.dataset.ssrc;
      if (s === 'all') search.sources.clear(); else if (search.sources.has(s)) search.sources.delete(s); else search.sources.add(s);
      runSearch();
      return;
    }
    const id = e.target.closest('button')?.id;
    switch (id) {
      case 'refresh-btn': forceRefresh(); break;
      case 'latest-more': state.latestShown += 130; render(); break;
      case 'search-more': fetchRemote(search.page + 1); break;
      case 'search-retry': fetchRemote(1, search.token, [...search.failed]); break;
      case 'deep-scan': deepScan(); break;
      case 'scan-stop': invoke('deep_scan_cancel').catch(() => {}); break;
      case 'local-more': loadMoreLocal(); break;
      case 'day-prev': $('#search-input').value = search.date.previousQuery; runSearch(); break;
      case 'day-next': if (search.date.nextQuery) { $('#search-input').value = search.date.nextQuery; runSearch(); } break;
      case 'clear-history': invoke('library_clear', { shelf: 'history' }).then(() => render()); break;
      case 'reader-back': closeReader(); break;
      case 'play-btn': playVideo(); break;
      case 'video-clean': cleanWebMode(); break;
      case 'video-browser': case 'reader-open': case 'reader-open-inline':
        if (state.reader) invoke('open_external', { url: state.reader.archived?.url ?? state.reader.article.url }).catch((err) => toast(String(err)));
        break;
      case 'reader-find': openFind(); break;
      case 'reader-copy': openCopyMenu(); break;
      case 'find-close': closeFind(); break;
      case 'find-next': stepFind(1); break;
      case 'find-prev': stepFind(-1); break;
      case 'reader-save':
        if (state.reader) {
          invoke('library_toggle_saved', { article: state.reader.article }).then((saved) => {
            setSaved(saved);
            state.savedCount += saved ? 1 : -1;
            $('#saved-count').textContent = state.savedCount > 0 ? state.savedCount : '';
            toast(saved ? 'Salvat în Bibliotecă' : 'Eliminat din salvate');
          }).catch((err) => toast(String(err)));
        }
        break;
      case 'text-smaller': setReaderSize(-1); break;
      case 'text-larger': setReaderSize(1); break;
      case 'text-serif': {
        const on = !$('#text-serif').classList.contains('on');
        setSerif(on);
        invoke('set_setting', { key: 'readerSerif', value: on ? '1' : '0' }).catch(() => {});
        break;
      }
      default: break;
    }
  });

  document.addEventListener('change', (e) => {
    if (e.target.id === 'auto-refresh') {
      state.autoRefresh = e.target.checked;
      invoke('set_setting', { key: 'autoRefresh', value: state.autoRefresh ? '1' : '0' }).catch(() => {});
      if (state.autoRefresh && state.power.batterySaver) toast('Battery Saver este activ: auto-refresh rămâne în pauză.');
      updateAutoRefresh();
    } else if (e.target.id === 'search-mode') {
      search.mode = e.target.value;
      if (!search.date) runSearch();
    } else if (e.target.id === 'search-sort') {
      search.sort = e.target.value;
      render();
    }
  });

  document.addEventListener('contextmenu', (e) => {
    const item = e.target.closest('[data-id]');
    if (!item || item.closest('#reader')) return;
    e.preventDefault();
    openContextMenu(item.dataset.id, e.clientX, e.clientY);
  });
  bindFind();
  bindViewControls();
  bindPersonal();
  bindEditorial();
  bindExtras();

  const input = $('#search-input');
  input.addEventListener('input', scheduleSearch);
  $('#search-form').addEventListener('submit', (e) => { e.preventDefault(); runSearch(); });

  document.addEventListener('keydown', (e) => {
    const ctrl = e.ctrlKey || e.metaKey;
    if (e.key === 'F5' || (ctrl && e.key.toLowerCase() === 'r')) { e.preventDefault(); forceRefresh(); return; }
    if (ctrl && e.shiftKey && e.key.toLowerCase() === 'o') { e.preventDefault(); if (!$('#sheet').open) openLinkSheet(); return; }
    if (ctrl && e.shiftKey && e.key.toLowerCase() === 'c' && state.reader) { e.preventDefault(); openCopyMenu(); return; }
    if (ctrl && e.key.toLowerCase() === 'f' && state.reader) { e.preventDefault(); openFind(); return; }
    if (ctrl && (e.key.toLowerCase() === 'k' || e.key.toLowerCase() === 'f')) { e.preventDefault(); input.focus(); input.select(); return; }
    if (ctrl && e.key.toLowerCase() === 's' && state.reader) { e.preventDefault(); $('#reader-save').click(); return; }
    if (ctrl && (e.key === '+' || e.key === '=') && state.reader) { e.preventDefault(); setReaderSize(1); return; }
    if (ctrl && e.key === '-' && state.reader) { e.preventDefault(); setReaderSize(-1); return; }
    if (e.key === 'Escape') {
      if (!$('#menu').hidden) { hideMenu(); return; }
      if (!$('#find-bar').hidden) { closeFind(); return; }
      if (!$('#reader').hidden) closeReader();
      else if (picking.on) $('#pick-done').click();
      else if (document.activeElement === input && input.value) { input.value = ''; runSearch(); }
      else if (state.view === 'search') { input.value = ''; runSearch(); }
    }
    if (e.altKey && e.key === 'ArrowLeft' && !$('#reader').hidden) closeReader();
  });

  document.addEventListener('visibilitychange', () => { setIdle(); updateAutoRefresh(); });
  $('#scroller').addEventListener('scroll', () => { scrolled(); checkEditsSoon(); }, { passive: true });
  // Back on a network (maybe another one): ask the outlets that did not answer again.
  window.addEventListener('online', () => {
    if (!state.active || !(state.failed.size || state.latest?.failed.length)) return;
    loadFeed(true);
    if (state.latest) loadLatest();
  });
}

function loadLatestIfStale() {
  if (!state.latest || Date.now() - state.latest.generatedAt > 30000) loadLatest();
  else markLatestSeen();
}

async function onFocusReturn() {
  state.power = await invoke('power_status').catch(() => state.power);
  // One catch-up refresh when coming back after a while (never polled in the background).
  if (!state.power.batterySaver && state.feed && Date.now() - state.feed.generatedAt > 15 * 60000) {
    loadFeed(false);
    if (state.latest) loadLatest();
  }
}

// ---------- Start ----------

async function start() {
  if (!TAURI) { document.body.innerHTML = '<p style="padding:40px">NewsRO trebuie pornit din aplicația Windows.</p>'; return; }
  bind();
  const [info, size, serif, auto, seen, saved, power, readIds, filters] = await Promise.all([
    invoke('app_info').catch(() => ({ mica: false })),
    invoke('get_setting', { key: 'readerSize' }).catch(() => null),
    invoke('get_setting', { key: 'readerSerif' }).catch(() => null),
    invoke('get_setting', { key: 'autoRefresh' }).catch(() => null),
    invoke('get_setting', { key: 'latestSeen' }).catch(() => null),
    invoke('library_list', { shelf: 'saved' }).catch(() => []),
    invoke('power_status').catch(() => state.power),
    invoke('read_ids').catch(() => []),
    invoke('get_setting', { key: 'quickFilters' }).catch(() => null),
    startPersonal(),
  ]);
  state.read = new Set(readIds);
  try { Object.assign(state.filters, JSON.parse(filters ?? '{}')); } catch { /* defaults */ }
  document.body.classList.toggle('mica', !!info.mica);
  if (size) document.documentElement.style.setProperty('--reader-size', `${size}px`);
  setSerif(serif === '1');
  state.autoRefresh = auto === '1';
  try { state.latestSeen = new Set(JSON.parse(seen ?? '[]')); } catch { state.latestSeen = new Set(); }
  state.savedCount = saved.length;
  state.power = power;

  listen('hydrated', (e) => atRest(() => applyHydrated(e.payload)));
  watchPictures();
  listen('site-imported', (e) => onSiteImported(e.payload));
  listen('scan-progress', (e) => onScanProgress(e.payload));
  listen('extend-progress', (e) => onExtendProgress(e.payload));
  listen('app-active', (e) => {
    state.active = !!e.payload;
    setIdle();
    if (!state.active) teardownMedia();
    updateAutoRefresh();
  });
  listen('app-focus', (e) => {
    state.focused = !!e.payload;
    updateAutoRefresh();
    if (state.focused) onFocusReturn();
  });

  renderSidebar();
  setView('today');
  updateFooter();
  await loadFeed(false);
  loadLatest();
}

start();
