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
/** Pictures as wide as the text stay sharp on scaled screens. */
const wideThumb = (url) => thumb(url, devicePixelRatio > 1.3 ? 1440 : 960);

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
  wasOffline: false, // the network came back while the window was hidden
  focused: document.hasFocus(),
  power: { onBattery: false, batterySaver: false, percent: null },
  loadingFeed: false,
  loadingLatest: false,
  reader: null,
  read: new Set(),
  soft: new Set(),
  clickbait: new Set(),
  filters: { hardNews: false, hideRead: false, clickbait: false },
  // `parts`: of the Știrile ProTV site. `ask`: reads the day; the outlets named are asked again.
  briefing: { period: null, day: null, sources: new Set(), parts: new Set(), data: null, error: null, ask: (fresh) => askBriefing(fresh) },
  edition: { day: null, sources: new Set(), parts: new Set(), data: null, error: null, shown: 120, ask: (fresh) => askEdition(fresh) },
  serif: false,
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
const isoFmt = new Intl.DateTimeFormat('en-CA', { timeZone: TZ, year: 'numeric', month: '2-digit', day: '2-digit' });
/** "2026-12-21" in Bucharest: what the day fields and the archive use. */
const isoDay = (ms) => isoFmt.format(ms);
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

/** Exact Romanian stamp: "13 dec. 2026 · 21:37" (date only when the outlet gave no time). */
function exactWhen(a) {
  if (a.precision === 'unknown') return '';
  const day = shortFmt.format(a.publishedAt);
  return a.precision === 'day' ? day : `${day} · ${timeFmt.format(a.publishedAt)}`;
}
/** The outlet's hour of publication is known (not just the day, or nothing). */
const hasTime = (a) => a.precision !== 'unknown' && a.precision !== 'day';
/** "14:09" today, "23 dec., 14:09" earlier, "23 dec. 2014, 14:09" in another year. */
const stampDay = fmt({ day: 'numeric', month: 'short' });
function stamp(ms) {
  const [day, today] = [isoDay(ms), isoDay(Date.now())];
  return day === today ? timeFmt.format(ms) : `${(day.slice(0, 4) === today.slice(0, 4) ? stampDay : shortFmt).format(ms)}, ${timeFmt.format(ms)}`;
}
/** When the outlet itself last edited the story (changes in the first five minutes are still publishing). */
const outletEdit = (a) => (a.outletUpdatedAt && a.precision !== 'unknown' && a.outletUpdatedAt - a.publishedAt >= 300000 ? a.outletUpdatedAt : null);
const timesTooltip = (a) => [`Publicat: ${hasTime(a) ? stamp(a.publishedAt) : exactWhen(a) || 'dată necunoscută'}`, outletEdit(a) ? `Actualizat de redacție: ${stamp(outletEdit(a))}` : ''].filter(Boolean).join(' · ');
const exactView = () => ['search', 'date', 'online'].includes(state.view);
/** Never prints a fake "chiar acum": unverified dates say so, day-only dates stay dates. */
function whenHtml(a) {
  let text;
  if (a.precision === 'unknown') text = '<span class="verifying">Se verifică data…</span>';
  else if (exactView()) text = esc(exactWhen(a));
  else if (a.precision === 'day') text = esc(shortFmt.format(a.publishedAt));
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
  return `<span class="coverage"><span class="stack">${sources.map(mark).join('')}</span>${counted(story.sourceCount, 'sursă', 'surse')}</span>`;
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
/** What the page said about a video, else what the headline says. */
const showsVideo = (a) => a.hasVideo ?? a.video;
/** 165 → "02:45", 3725 → "1:02:05" */
const videoLength = (s) => [...(s >= 3600 ? [Math.floor(s / 3600)] : []), ...[Math.floor(s / 60) % 60, s % 60].map((n) => String(n).padStart(2, '0'))].join(':');
const videoBadge = (a, label = true) => (showsVideo(a) ? `<span class="video-badge">${PLAY}${a.videoDuration ? videoLength(a.videoDuration) : label ? 'Video' : ''}</span>` : '');

/** Second line of a Latest row: outlet, author, how long ago and the outlet's last edit. */
const wireMeta = (a) => `${mark(a.source)}<span>${esc(SOURCES[a.source]?.name)}</span>${partTag(a)}${authorSpan(a)}
  <span title="${esc(timesTooltip(a))}">· ${hasTime(a) ? `Publicat ${esc(ago(a.publishedAt))}` : '<span class="verifying">Se verifică ora publicării…</span>'}${outletEdit(a) ? ` · Actualizat ${esc(stamp(outletEdit(a)))}` : ''}</span>
  ${showsVideo(a) ? '<span>· ▶ Video</span>' : ''}${updatedPill(a)}${a.isNew ? '<span class="new-badge">NOU</span>' : ''}`;
const wireTime = (a) => (hasTime(a) ? timeFmt.format(a.publishedAt) + (a.precision === 'second' ? `<small>:${secFmt.format(a.publishedAt).padStart(2, '0')}</small>` : '') : '<span class="verifying">…</span>');
/** A story no outlet gave any time for waits at the end until its page is read. */
const isUndated = (a) => a.precision === 'unknown' && !a.outletUpdatedAt;
const sortWire = (items) => items.sort((a, b) => isUndated(a) - isUndated(b) || b.publishedAt - a.publishedAt || (a.id < b.id ? -1 : 1));

function remember(a, story = null) {
  const known = state.lookup.get(a.id);
  state.lookup.set(a.id, { article: a, story: story ?? known?.story ?? null });
}

const cardPicture = (a, isHero) => (a.imageUrl ? `<div class="media"><img src="${isHero ? wideThumb(a.imageUrl) : thumb(a.imageUrl)}" alt="" loading="lazy" decoding="async">${videoBadge(a)}</div>` : '');
const rowPicture = (a) => (a.imageUrl ? `<div class="thumb"><img src="${thumb(a.imageUrl, 240)}" alt="" loading="lazy" decoding="async">${videoBadge(a, false)}</div>` : '');

function card(a, story, hero = false) {
  remember(a, story);
  const img = cardPicture(a, hero);
  return `<button class="card ${hero ? 'hero' : ''} ${state.read.has(a.id) ? 'read' : ''}" data-id="${esc(a.id)}">${img}
    <div class="body"><div class="from">${logo(a.source, hero ? 1.1 : 0.9)}${partTag(a)}</div><h2 class="title">${esc(a.title)}</h2>
    ${a.summary ? `<p class="summary">${esc(a.summary)}</p>` : ''}${metaLine(a, story)}</div></button>`;
}

function row(a, story = null, highlight = '') {
  remember(a, story);
  const title = highlight ? highlightTerms(a.title, highlight) : esc(a.title);
  const pic = rowPicture(a);
  return `<button class="row ${a.imageUrl ? '' : 'no-thumb'} ${state.read.has(a.id) ? 'read' : ''}" data-id="${esc(a.id)}">
    <div><div class="from">${logo(a.source, 0.8)}${partTag(a)}</div><h3 class="title">${title}</h3>${!pic && showsVideo(a) ? `<div class="meta">▶ Video${a.videoDuration ? ` · ${videoLength(a.videoDuration)}` : ''}</div>` : ''}${metaLine(a, story)}</div>${pic}</button>`;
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
  closeQuick();
  quick.id = null;
  if (view !== 'search') { $('#search-input').value = ''; endSearch(); }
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
  $('#view-more').hidden = !viewMenu().length;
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
  else if (v === 'online') renderOnline();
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
    // Today's Briefing is made of the stories just read.
    if (!state.briefing.day || state.briefing.day === isoDay(Date.now())) forget(state.briefing);
    if (state.view.startsWith('folder:')) { if (folderView.items.length <= 60) loadFolder(state.view.slice(7)); }
    else if (!['latest', 'search', 'saved', 'history', 'settings', 'date'].includes(state.view)) render();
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
  $('#toolbar-actions').innerHTML = state.autoRefresh ? '<span class="status-note plain">Se actualizează la 60 s</span>' : '';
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

function toggleAutoRefresh() {
  state.autoRefresh = !state.autoRefresh;
  invoke('set_setting', { key: 'autoRefresh', value: state.autoRefresh ? '1' : '0' }).catch(() => {});
  if (state.autoRefresh && state.power.batterySaver) toast('Battery Saver este activ: auto-refresh rămâne în pauză.');
  updateAutoRefresh();
  if (state.view === 'latest') renderLatestHeader();
}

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

const freshReader = ({ article, story }) => ({ article, story, content: null, hls: null, video: null, playable: null });

function openArticle(id) {
  const found = state.lookup.get(id);
  if (!found) return;
  // One tab for each story: with the tabs on screen, its own comes in front.
  const tab = tabs.isShown && tabOf(id);
  if (tab) { showTab(tab.id); return; }
  putAway();
  loadReader(freshReader(found));
}

/** Stops what the Reader plays, compares and searches, before it shows something else. */
function putAway() {
  keepVideoPlace();
  teardownMedia();
  closeSplit();
  closeFind();
}

/** Shows what the Reader holds: headline and summary at once, the text when it is there. */
function showReader() {
  const { article } = state.reader;
  const reader = $('#reader');
  closeQuick();
  reader.hidden = false;
  // Escape may come before the first frame.
  requestAnimationFrame(() => { if (state.reader) reader.classList.add('open'); });
  $('#reader-logo').innerHTML = logo(article.source, 1.1);
  renderReader();
  if (state.split) showSplit();
  drawTabs();
  invoke('library_is_saved', { id: article.id }).then((saved) => { if (state.reader?.article.id === article.id) setSaved(saved); }).catch(() => {});
}

/** The answer belongs to `r` even when another tab is in front by then: it is drawn when shown. */
async function loadReader(r) {
  const { article } = r;
  state.reader = r;
  const tab = activeTab();
  if (tab) tab.reader = r;
  showReader();
  $('#reader-scroll').scrollTop = 0;
  markRead(article.id, true);
  invoke('library_add_history', { article }).catch(() => {});
  try {
    const opened = await invoke('get_article', { url: article.url, title: article.title, summary: article.summary });
    const { content } = opened;
    Object.assign(r, { content, offline: opened.offline, archived: opened.archived });
    if (opened.updated) Object.assign(article, opened.updated);
    if (content.author && !article.author) applyAuthor(article.id, content.author);
  } catch (e) {
    Object.assign(r, { content: { error: String(e) }, wayback: { lost: true } });
  }
  if (state.reader === r) renderReader();
}

function setSaved(saved) {
  $('#reader-save').classList.toggle('on', saved);
  $('#reader-save .bm').setAttribute('d', saved ? 'M6 3h12a1 1 0 0 1 1 1v17l-7-4-7 4V4a1 1 0 0 1 1-1Z' : 'M6 3h12a1 1 0 0 1 1 1v17l-7-4-7 4V4a1 1 0 0 1 1-1Zm1 2v12.6l5-2.9 5 2.9V5H7Z');
}

async function toggleSaved(article) {
  try {
    const saved = await invoke('library_toggle_saved', { article });
    if (state.reader?.article.id === article.id) setSaved(saved);
    state.savedCount = Math.max(0, state.savedCount + (saved ? 1 : -1));
    $('#saved-count').textContent = state.savedCount || '';
    toast(saved ? 'Salvat în Bibliotecă' : 'Eliminat din salvate');
    if (state.view === 'saved') render();
  } catch (e) { toast(String(e)); }
}

const PLATFORMS = { youtube: 'YouTube', facebook: 'Facebook', x: 'X (Twitter)', instagram: 'Instagram', tiktok: 'TikTok' };
const FIGURE = /^[+\-−#]?\d[\d.,\s:/]*\s*(?:%|lei|euro|€|\$)?$/;
/** A part of a table, box or post, numbered as `Block::text_parts` does: the find bar marks it. */
const part = (i, n) => `data-seg="b${i}.${n}"`;

function blockWords(b) {
  const parts = b.type === 'image' ? [] : b.type === 'table' ? [...b.headers, ...b.rows.flat()] : b.type === 'callout' ? [b.title, ...b.lines] : b.type === 'embedCard' ? [b.title, b.excerpt] : [b.text];
  return parts.reduce((n, t) => n + (t ? t.split(/\s+/).length : 0), 0);
}

function tableHtml({ headers, rows }, i) {
  const width = rows[0].length;
  // Columns of figures read best aligned to the right.
  const isFigures = Array.from({ length: width }, (_, c) => {
    const values = rows.map((r) => r[c]).filter(Boolean);
    return values.length > 0 && values.filter((v) => FIGURE.test(v)).length * 5 >= values.length * 4;
  });
  const row = (cells, tag, first) => `<tr>${cells.map((t, c) => `<${tag}${isFigures[c] ? ' class="num"' : ''}${tag === 'th' ? ' scope="col"' : ''} ${part(i, first + c)}>${esc(t)}</${tag}>`).join('')}</tr>`;
  const head = headers.length ? `<thead>${row(headers, 'th', 0)}</thead>` : '';
  return `<div class="table-box" tabindex="0" role="region" aria-label="Tabel cu ${rows.length} rânduri și ${width} coloane"><table>${head}<tbody>${rows.map((r, n) => row(r, 'td', headers.length + n * width)).join('')}</tbody></table></div>`;
}

function calloutHtml({ title, lines }, i) {
  return `<aside class="info">${title ? `<strong ${part(i, 0)}>${esc(title)}</strong>` : ''}${lines.map((l, n) => `<p ${part(i, n + (title ? 1 : 0))}>${esc(l)}</p>`).join('')}</aside>`;
}

/** Somebody else's post: a static card, nothing is loaded from the platform. */
function postHtml({ platform, title, excerpt, url }, i) {
  return `<div class="post"><span class="post-from">${esc(PLATFORMS[platform] ?? platform)}</span><strong ${part(i, 0)}>${esc(title)}</strong>${excerpt ? `<p ${part(i, 1)}>${esc(excerpt)}</p>` : ''}<button class="btn" data-out="${esc(url)}">Deschide pe ${esc(PLATFORMS[platform] ?? 'site')} ↗</button></div>`;
}

/** Headline, byline and text of an opened article: the Reader shows it, and so does the pane beside it. */
function articleParts({ article, content }) {
  const loading = content == null;
  const failed = content?.error || (content?.method === 'feedSummary' && !(content.blocks?.length > 1));
  const author = content?.author || article.author;
  // The article's own time is the settled one: a page dated again keeps its first publication.
  const published = hasTime(article) ? article.publishedAt : content?.publishedAt || article.publishedAt;
  const dateKnown = article.precision !== 'unknown' || !!content?.publishedAt;
  const dateText = !dateKnown ? (loading ? 'Se verifică data…' : 'Ora publicării nu este afișată de sursă') : article.precision === 'day' && !content?.publishedAt ? cap(weekdayFmt.format(published)) : cap(longFmt.format(published));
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
        case 'image': return `<figure><img src="${wideThumb(b.url)}" alt="" loading="lazy" decoding="async">${b.caption ? `<figcaption data-seg="b${i}">${esc(b.caption)}</figcaption>` : ''}</figure>`;
        case 'table': return tableHtml(b, i);
        case 'callout': return calloutHtml(b, i);
        case 'embedCard': return postHtml(b, i);
        default: return '';
      }
    }).join('');
  }
  const minutes = content?.blocks ? Math.max(1, Math.round(content.blocks.reduce((n, b) => n + blockWords(b), 0) / 220)) : 0;
  const edited = outletEdit(article);
  const head = `<h1 data-seg="t">${esc(content?.title || article.title)}</h1>
    <div class="byline">${author ? `<span class="author link" data-author="${esc(author)}" title="Toate articolele autorului">${esc(author)}</span><span>·</span>` : ''}<span title="${esc(timesTooltip(article))}">${esc(dateText)}</span>${edited ? `<span>· Actualizat ${esc(stamp(edited))}</span>` : ''}${minutes ? `<span>· ${minutes} min</span>` : ''}</div>`;
  return { head, body, picture: content?.leadImage || article.imageUrl };
}

/** The picture with the Play button: before the first Play, and again once a player was closed. */
function posterHtml(r) {
  const poster = r.content.video.posterUrl || r.content.leadImage || r.article.imageUrl;
  return `${poster ? `<img class="poster" src="${wideThumb(poster)}" alt="">` : ''}<button class="play-btn" id="play-btn" aria-label="Redă videoclipul"><span>${PLAY}</span></button>`;
}
const VIDEO_NOTE = 'Videoclipul pornește doar când apeși Play.';

function renderReader() {
  const r = state.reader;
  if (!r) return;
  const { article, story, content } = r;
  const { head, body, picture } = articleParts(r);
  const updatedNote = `<div class="updated-note" id="reader-updated" ${article.contentUpdatedAt ? '' : 'hidden'}>${article.contentUpdatedAt ? `<span class="updated-pill">ACTUALIZAT</span> ${esc(changeText(article))}` : ''}</div>`;
  let media = '';
  if (content?.video) {
    media = `<div class="player" id="player">${posterHtml(r)}</div>
      <div class="video-fallback"><span id="video-note">${VIDEO_NOTE}</span><span class="video-actions"><button id="video-clean">Mod web curat</button><button id="video-browser">Deschide video pe ${esc(hostOf(article.url))} ↗</button></span></div>`;
  } else if (picture) {
    media = `<img class="reader-hero" src="${wideThumb(picture)}" alt="">`;
  }
  const cov = story?.related.length ? '<section class="coverage-list" id="compare"></section>' : '';
  $('#reader-body').innerHTML = `${media}<div class="reader-text">${head}${copyBanner(r)}${updatedNote}
    ${body}<div id="wayback">${waybackHtml()}</div></div><div class="reader-links"><button class="btn" id="reader-open-inline">Deschide pe ${esc(SOURCES[article.source]?.name ?? 'site')} ↗</button>
    <button class="btn" id="reader-topic">Evoluția subiectului</button><button class="btn" id="reader-quotes" hidden></button></div>
    <section class="coverage-list" id="reader-names"></section>${cov}`;
  readerExtras();
}

// ---------- „Compară alături": two outlets' versions of one story, side by side ----------

/** The other outlets that covered the open story, then the other tabs, without the two articles on screen. */
function splitChoices() {
  const r = state.reader;
  const story = r && (r.story ?? storyOf(r.article.id));
  const seen = new Set([r?.article.id, state.split?.article.id]);
  const open = tabs.isShown ? tabs.list.map((t) => t.reader.article) : [];
  return [...(story ? [story.lead, ...story.related] : []), ...open].filter((a) => !seen.has(a.id) && seen.add(a.id));
}

async function openSplit(article = splitChoices()[0]) {
  const r = state.reader;
  if (!r) return;
  if (!article) { toast('Nicio altă sursă de comparat pentru acest subiect.'); return; }
  const split = state.split = { article, content: null };
  showSplit();
  drawTabs();
  markRead(article.id, true);
  invoke('library_add_history', { article }).catch(() => {});
  try {
    const opened = await invoke('get_article', { url: article.url, title: article.title, summary: article.summary });
    split.content = opened.content;
    if (opened.updated) Object.assign(article, opened.updated);
  } catch (e) { split.content = { error: String(e) }; }
  if (state.split === split) drawSplit();
}

function showSplit() {
  $('#app').classList.add('split');
  $('#reader-side').hidden = false;
  drawSplit();
}

function drawSplit() {
  const { article, content } = state.split;
  const { head, body, picture } = articleParts(state.split);
  $('#side-source').innerHTML = `${mark(article.source)}<strong>${esc(SOURCES[article.source]?.name)}</strong>${splitChoices().length ? '<span aria-hidden="true">▾</span>' : ''}`;
  $('#side-body').innerHTML = `${picture ? `<img class="reader-hero" src="${thumb(picture, 960)}" alt="">` : ''}<div class="reader-text">${content?.video ? '<p class="notice">Relatarea are și un videoclip. Apasă ⇄ ca să îl vezi.</p>' : ''}${head}${body}</div>`;
  if (!content) $('#side-scroll').scrollTop = 0;
}

function closeSplit() {
  if (!state.split) return;
  state.split = null;
  $('#app').classList.remove('split');
  $('#reader-side').hidden = true;
  $('#side-body').innerHTML = '';
  drawTabs();
}

/** The article on the right moves to the left, where it has its video, its edits and its quotes. */
function swapSplit() {
  const { split, reader } = state;
  if (!split || !reader) return;
  putAway();
  loadReader(freshReader({ article: split.article, story: reader.story ?? storyOf(reader.article.id) }));
  openSplit(reader.article);
}

const embedHtml = (url) => `<iframe src="${esc(url)}" allow="autoplay; fullscreen; picture-in-picture; encrypted-media" allowfullscreen referrerpolicy="strict-origin-when-cross-origin"></iframe>`;
const videoNote = (text) => { const note = $('#video-note'); if (note) note.textContent = text; };

/** The outlet's own player, as it is (no script blocking), so its checks still work. */
function showEmbed(url, text) {
  teardownMedia();
  $('#player').innerHTML = embedHtml(url);
  invoke('set_video_active', { active: true }).catch(() => {});
  videoNote(text);
}

/** Nothing here can play it: the picture stays, with the way out. */
function videoLost(r) {
  teardownMedia();
  const poster = r.content.video.posterUrl || r.content.leadImage || r.article.imageUrl;
  $('#player').innerHTML = `${poster ? `<img class="poster" src="${wideThumb(poster)}" alt="">` : ''}<div class="player-lost"><p>Videoclipul nu poate fi redat aici.</p><button class="btn primary" id="video-outside">Deschide video pe ${esc(hostOf(r.article.url))} ↗</button></div>`;
  videoNote('');
}

async function playVideo() {
  const r = state.reader;
  const video = r?.content?.video;
  const player = $('#player');
  if (!video || !player) return;
  player.innerHTML = '<div class="loading"><span class="spinner"></span></div>';
  // The Reader may show something else, or nothing, by the time an answer or an error comes.
  const isHere = () => state.reader === r && player.isConnected;
  let playable;
  try {
    playable = await invoke('resolve_video', { video, page: r.article.url });
  } catch {
    playable = { src: null, embed: null };
  }
  if (!isHere()) return;
  r.playable = playable;
  const embedFallback = () => {
    if (!isHere()) return;
    if (playable.embed) showEmbed(playable.embed, 'Player-ul publicației. Dacă nu pornește, deschide videoclipul în browser.');
    else videoLost(r);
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
  invoke('set_video_active', { active: true }).catch(() => {});
  // A player taken down on purpose may still report an error: only the one on screen counts.
  const failed = () => { if (r.video === v) embedFallback(); };
  v.addEventListener('error', failed, { once: true });
  // Closed with the window or its tab: Play goes on from there.
  if (r.stoppedAt) v.addEventListener('loadedmetadata', () => { v.currentTime = r.stoppedAt; r.stoppedAt = 0; }, { once: true });
  watchStall(v, r, failed);
  if (playable.hls && !v.canPlayType('application/vnd.apple.mpegurl')) {
    try {
      const Hls = await loadHls();
      if (r.video !== v || !isHere()) return;
      if (!Hls.isSupported()) { embedFallback(); return; }
      const hls = new Hls({ maxBufferLength: 20, maxMaxBufferLength: 30, backBufferLength: 10, enableWorker: true, lowLatencyMode: false });
      r.hls = hls;
      let recovered = 0;
      hls.on(Hls.Events.ERROR, (_, data) => {
        if (!data.fatal) return;
        // One media / network recovery attempt before the publisher's own player takes over.
        if (recovered++ < 2 && data.type === Hls.ErrorTypes.MEDIA_ERROR) hls.recoverMediaError();
        else if (recovered < 3 && data.type === Hls.ErrorTypes.NETWORK_ERROR) hls.startLoad();
        else failed();
      });
      hls.loadSource(playable.src);
      hls.attachMedia(v);
    } catch {
      failed();
      return;
    }
  } else {
    v.src = playable.src;
  }
  v.play().catch(() => {});
  videoNote('Redare fără reclame.');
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
  if (!video || !$('#player')) { openExternal(r?.article.url); return; }
  let playable = r.playable;
  if (!playable) {
    try { playable = await invoke('resolve_video', { video, page: r.article.url }); } catch { playable = null; }
    if (state.reader !== r) return;
    r.playable = playable;
  }
  const embed = playable?.embed ?? video.embedUrl;
  if (!embed) { toast('Nu există un player curat pentru acest videoclip. Deschid în browser.'); openExternal(r.article.url); return; }
  showEmbed(embed, 'Mod web curat: doar player-ul publicației.');
}

const openExternal = (url) => url && invoke('open_external', { url }).catch((err) => toast(String(err)));

/** Stops and removes every player in the Reader, so memory goes back to its baseline. */
function teardownMedia() {
  const r = state.reader;
  const hls = r?.hls;
  if (r) { r.hls = null; r.video = null; }
  if (hls) { try { hls.destroy(); } catch { /* already gone */ } }
  $$('#reader video').forEach((v) => { v.pause(); v.removeAttribute('src'); v.load(); v.remove(); });
  $$('#reader iframe').forEach((f) => { f.src = 'about:blank'; f.remove(); });
  invoke('set_video_active', { active: false }).catch(() => {});
}

/** Play goes on from there. */
function keepVideoPlace() {
  const r = state.reader;
  if (r?.video?.currentTime > 1 && !r.video.ended) r.stoppedAt = r.video.currentTime;
}

/** The window was hidden: the player goes, the picture and its Play button come back. */
function stopVideo() {
  const r = state.reader;
  const player = $('#player');
  const isOpen = player?.querySelector('video, iframe, .loading');
  keepVideoPlace();
  teardownMedia();
  if (!isOpen || !r?.content?.video) return;
  player.innerHTML = posterHtml(r);
  videoNote(VIDEO_NOTE);
}

/** Back to the list; the tabs wait behind their button. */
function closeReader() {
  const reader = $('#reader');
  if (reader.hidden) return;
  keepTab();
  tabs.isShown = false;
  putAway();
  state.reader = null;
  drawTabs();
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
  state.serif = on;
  document.documentElement.style.setProperty('--reader-font', on ? '"Georgia", "Cambria", serif' : 'var(--font)');
}

function toggleSerif() {
  setSerif(!state.serif);
  invoke('set_setting', { key: 'readerSerif', value: state.serif ? '1' : '0' }).catch(() => {});
}

// ---------- Refresh ----------

async function forceRefresh() {
  if (state.view === 'search' && search.query) { runSearch(); return; }
  if (state.view === 'online' && onlineSearch.failure) { startOnline(typedOnline(), 0, true); return; }
  if (state.view === 'date' || (state.view === 'briefing' && briefingDay() !== isoDay(Date.now()))) { reloadDay(); return; }
  await Promise.all([loadFeed(true), loadLatest()]);
}

// ---------- Events ----------

function bind() {
  document.addEventListener('error', (e) => { if (e.target?.tagName === 'IMG') pictureFailed(e.target); }, true);

  document.addEventListener('click', (e) => {
    hideMenu(e);
    const au = e.target.closest('[data-author]');
    if (au) { e.stopPropagation(); searchAuthor(au.dataset.author); return; }
    const out = e.target.closest('[data-out]');
    if (out) { openExternal(out.dataset.out); return; }
    const flt = e.target.closest('[data-filter]');
    if (flt) { toggleFilter(flt.dataset.filter); return; }
    const nav = e.target.closest('[data-view]');
    if (nav) { setView(nav.dataset.view); if (nav.dataset.view === 'latest') loadLatestIfStale(); return; }
    const item = e.target.closest('[data-id]');
    if (item) { if (e.ctrlKey) openInTab(item.dataset.id); else openArticle(item.dataset.id); return; }
    const lf = e.target.closest('[data-lfilter]');
    if (lf) { state.latestFilter = lf.dataset.lfilter; state.latestShown = 120; render(); return; }
    const id = e.target.closest('button')?.id;
    switch (id) {
      case 'refresh-btn': forceRefresh(); break;
      case 'latest-more': state.latestShown += 130; render(); break;
      case 'view-more': openMenuUnder($('#view-more'), viewMenu()); break;
      case 'reader-back': closeReader(); break;
      case 'play-btn': playVideo(); break;
      case 'video-clean': cleanWebMode(); break;
      case 'video-browser': case 'video-outside': case 'reader-open': case 'reader-open-inline':
        if (state.reader) openExternal(state.reader.archived?.url ?? state.reader.article.url);
        break;
      case 'reader-copy': openCopyMenu(); break;
      case 'reader-more': openReaderMenu(); break;
      case 'side-source': openSplitPicker(); break;
      case 'side-swap': swapSplit(); break;
      case 'side-close': closeSplit(); break;
      case 'split-open': openSplit(); break;
      case 'find-close': closeFind(); break;
      case 'find-next': stepFind(1); break;
      case 'find-prev': stepFind(-1); break;
      case 'reader-save': if (state.reader) toggleSaved(state.reader.article); break;
      default: break;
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
  bindDays();
  bindPersonal();
  bindEditorial();
  bindExtras();
  bindGathered();
  bindSearch();
  bindOnline();
  bindTabs();
  bindQuick();

  const input = $('#search-input');
  input.addEventListener('input', scheduleSearch);
  $('#search-form').addEventListener('submit', (e) => { e.preventDefault(); runSearch(); });

  document.addEventListener('keydown', (e) => { if (shortcut(e)) e.preventDefault(); });

  document.addEventListener('visibilitychange', () => { setIdle(); updateAutoRefresh(); });
  $('#scroller').addEventListener('scroll', () => { scrolled(); checkEditsSoon(); }, { passive: true });
  window.addEventListener('online', connectionReturned);
}

// ---------- Keyboard ----------

const VIEW_KEYS = ['today', 'briefing', 'date', 'top', 'latest', 'saved', 'history'];

/** Returns true when the key was used here. By `code` where Romanian layouts print another letter. */
function shortcut(e) {
  const r = state.reader;
  const input = $('#search-input');
  const key = e.key.toLowerCase();
  // Ctrl+Alt is AltGr: it types „ ” and other signs.
  if ((e.ctrlKey || e.metaKey) && !e.altKey) {
    if (tabKey(e, key)) return true;
    if (e.shiftKey) {
      if (key === 'o') { if (!$('#sheet').open) openLinkSheet(); return true; }
      if (key === 'f') { if (!$('#sheet').open) showOnline(); return true; }
      if (key === 'c' && r) { openCopyMenu(); return true; }
      if (key === 'l' && r) { copyCitation('link', r.article); return true; }
      if (key === 'u' && r) { toggleRead(r.article.id); return true; }
    }
    if (key === 'r') { forceRefresh(); return true; }
    if (key === 'f' && r) { openFind(); return true; }
    if (key === 'k' || key === 'f') { input.focus(); input.select(); return true; }
    if (key === 's' && r) { toggleSaved(r.article); return true; }
    if ((key === '+' || key === '=') && r) { setReaderSize(1); return true; }
    if (key === '-' && r) { setReaderSize(-1); return true; }
    if (e.code === 'Backslash' && r) { if (state.split) closeSplit(); else openSplit(); return true; }
    if (key === ',') { setView('settings'); return true; }
    const view = !e.shiftKey && VIEW_KEYS[Number(/^Digit([1-9])$/.exec(e.code)?.[1]) - 1];
    if (view) { setView(view); if (view === 'latest') loadLatestIfStale(); return true; }
    return false;
  }
  if (e.key === 'F5') { forceRefresh(); return true; }
  if (e.key === 'F11') { toggleFullscreen(); return true; }
  if (e.key === 'F1') { openShortcuts(); return true; }
  if (e.altKey && e.key === 'ArrowLeft' && r) { closeReader(); return true; }
  if (quickKey(e)) return true;
  if (e.key !== 'Escape') return false;
  if (!$('#menu').hidden) hideMenu();
  else if (quick.isOpen) closeQuick();
  else if (!$('#find-bar').hidden) closeFind();
  else if (state.split) closeSplit();
  else if (tabs.isShown && tabs.list.length === 1) closeTab();
  // Among several tabs, Escape closes none of them.
  else if (state.reader && !tabs.isShown) closeReader();
  else if (picking.on && !state.reader) $('#pick-done').click();
  else if (state.view === 'search' && !state.reader) { input.value = ''; runSearch(); }
  else if (state.fullscreen) toggleFullscreen();
  else return false;
  return true;
}

async function toggleFullscreen() {
  try { state.fullscreen = await invoke('toggle_fullscreen'); } catch (e) { toast(String(e)); return; }
  document.body.classList.toggle('fullscreen', state.fullscreen);
}

const SHORTCUTS = [
  ['Oriunde', [['Caută', 'Ctrl+K'], ['Reîmprospătează', 'Ctrl+R sau F5'], ['Căutare online', 'Ctrl+Shift+F'], ['Deschide un link în Reader', 'Ctrl+Shift+O'], ['Ecran complet', 'F11'], ['Setări', 'Ctrl+,'], ['Înapoi, închide', 'Esc']]],
  ['Într-o listă', [['Știrea următoare, anterioară', 'J și K sau ↓ și ↑'], ['Previzualizare', 'Space'], ['Deschide', 'Enter'], ['Salvează din previzualizare', 'S'], ['Deschide în tab nou', 'Ctrl+clic']]],
  ['Pagini', [['Astăzi', 'Ctrl+1'], ['Briefing', 'Ctrl+2'], ['Ediție pe dată', 'Ctrl+3'], ['Cele mai importante', 'Ctrl+4'], ['Latest', 'Ctrl+5'], ['Articole salvate', 'Ctrl+6'], ['Istoric', 'Ctrl+7']]],
  ['Într-un articol', [['Caută în articol', 'Ctrl+F'], ['Salvează', 'Ctrl+S'], ['Copiază citarea sau textul', 'Ctrl+Shift+C'], ['Copiază linkul Markdown', 'Ctrl+Shift+L'], ['Compară alături', 'Ctrl+\\'], ['Citit sau necitit', 'Ctrl+Shift+U'], ['Text mai mare, mai mic', 'Ctrl + și Ctrl −']]],
  ['Taburi', [['Tab nou, dintr-un link', 'Ctrl+T'], ['Închide tabul', 'Ctrl+W'], ['Tabul următor, anterior', 'Ctrl+Tab și Ctrl+Shift+Tab'], ['Tabul 1–8', 'Ctrl+1 … Ctrl+8']]],
];

const openShortcuts = () => openPanel(`<h2>Scurtături de tastatură</h2><div class="keys">${SHORTCUTS.map(([title, list]) => `<section><h3>${title}</h3>${list.map(([name, keys]) => `<div><span>${name}</span><kbd>${keys}</kbd></div>`).join('')}</section>`).join('')}</div>`);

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
    loadParts(),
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
  listen('research', (e) => onResearch(e.payload));
  listen('day', (e) => onDay(e.payload));
  listen('online-local', (e) => onOnlineLocal(e.payload));
  listen('online-years', (e) => onOnlineYears(e.payload));
  listen('awake', goOnReading);
  listen('extend-progress', (e) => onExtendProgress(e.payload));
  listen('sync', (e) => onSync(e.payload));
  listen('app-active', (e) => {
    state.active = !!e.payload;
    setIdle();
    if (!state.active) stopVideo();
    else {
      rowsAskedAgain();
      goOnReading();
      if (state.view === 'settings') refreshGathered();
      if (state.wasOffline) connectionReturned();
    }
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
  // Something happened to the database at launch: it stays on screen until it is read.
  invoke('startup_notice').then((text) => { if (text) openPanel(`<h2>NewsRO a pornit cu o problemă</h2><p>${esc(text)}</p>`); }).catch(() => {});
  await loadFeed(false);
  loadLatest();
}

start();
