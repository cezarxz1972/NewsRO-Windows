'use strict';
// Reader tabs: Ctrl+click opens a story beside the one being read. Only the tab in front has a page
// and a player; the others keep their text and the paragraph being read, so they come back at once.

const MAX_TABS = 8;
/** `list`: `{ id, reader, split, place, sidePlace }`. `recent`: ids, the last one shown at the end.
 *  `isShown`: the Reader shows a tab, not a story opened from the list on its own. */
const tabs = { list: [], active: 0, recent: [], isShown: false, next: 1 };

const tabOf = (articleId) => tabs.list.find((t) => t.reader.article.id === articleId);
const activeTab = () => (tabs.isShown ? tabs.list.find((t) => t.id === tabs.active) : null);

/** The first paragraph on screen and how much of it is above the edge: pictures may load later. */
function placeIn(scroller) {
  const top = scroller.getBoundingClientRect().top;
  const el = scroller.scrollTop > 0 && $$('[data-seg]', scroller).find((p) => p.getBoundingClientRect().bottom > top);
  return el ? { seg: el.dataset.seg, by: top - el.getBoundingClientRect().top } : null;
}

function goTo(scroller, place) {
  scroller.scrollTop = 0;
  const el = place && $(`[data-seg="${place.seg}"]`, scroller);
  if (el) scroller.scrollTop = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top + place.by;
}

/** What is on screen goes back into its tab. */
function keepTab() {
  const tab = activeTab();
  if (tab && state.reader) Object.assign(tab, { reader: state.reader, split: state.split, place: placeIn($('#reader-scroll')), sidePlace: placeIn($('#side-scroll')) });
}

/** The new tab stands after the last one shown. */
function addTab(reader) {
  if (tabs.list.length >= MAX_TABS) {
    const oldest = tabs.list.find((t) => t.id === tabs.recent[0]);
    dropTab(oldest.id);
    toast(`Cel mult ${MAX_TABS} taburi: s-a închis „${oldest.reader.article.title.slice(0, 40)}…”`);
  }
  const tab = { id: tabs.next++, reader, split: null, place: null, sidePlace: null };
  tabs.list.splice(tabs.list.findIndex((t) => t.id === tabs.active) + 1 || tabs.list.length, 0, tab);
  bringForward(tab.id);
}

function bringForward(id) {
  Object.assign(tabs, { active: id, isShown: true, recent: [...tabs.recent.filter((x) => x !== id), id] });
}

function dropTab(id) {
  tabs.list = tabs.list.filter((t) => t.id !== id);
  tabs.recent = tabs.recent.filter((x) => x !== id);
}

/** Ctrl+click, the middle button or "Deschide în tab nou". The story already on screen becomes the
 *  first tab; one that is open somewhere comes in front. */
function openInTab(id) {
  const found = state.lookup.get(id);
  if (!found) return;
  if (!tabs.isShown && state.reader && !tabOf(state.reader.article.id)) addTab(state.reader);
  keepTab();
  const open = tabOf(id);
  if (open) { showTab(open.id); return; }
  putAway();
  const reader = freshReader(found);
  addTab(reader);
  loadReader(reader);
}

/** An article read from an address: beside the others when tabs are on screen. */
function openRead(article, inTab = false) {
  remember(article);
  if (inTab || tabs.isShown) openInTab(article.id); else openArticle(article.id);
}

function showTab(id) {
  const tab = tabs.list.find((t) => t.id === id);
  if (!tab || (tabs.isShown && tabs.active === id)) return;
  keepTab();
  putAway();
  bringForward(id);
  state.reader = tab.reader;
  state.split = tab.split;
  showReader();
  goTo($('#reader-scroll'), tab.place);
  if (tab.split) goTo($('#side-scroll'), tab.sidePlace);
}

/** The right neighbour comes in front, else the left one; the last one leads back to the list. */
function closeTab(id = tabs.active) {
  const at = tabs.list.findIndex((t) => t.id === id);
  if (at < 0) return;
  const isInFront = tabs.isShown && tabs.active === id;
  dropTab(id);
  const next = tabs.list[Math.min(at, tabs.list.length - 1)];
  if (!isInFront) drawTabs();
  else if (next) showTab(next.id);
  else closeReader();
}

function closeOtherTabs(id) {
  tabs.list.filter((t) => t.id !== id).forEach((t) => dropTab(t.id));
  showTab(id);
  drawTabs();
}

function stepTab(by) {
  const at = tabs.list.findIndex((t) => t.id === tabs.active);
  showTab(tabs.list[(at + by + tabs.list.length) % tabs.list.length].id);
}

/** The strip shows from two tabs on; over a list, a button leads back to them. */
function drawTabs() {
  const strip = $('#tab-bar');
  strip.hidden = !tabs.isShown || tabs.list.length < 2;
  strip.innerHTML = strip.hidden ? '' : `${tabs.list.map((t, i) => {
    const { article } = t.reader;
    const isActive = t.id === tabs.active;
    const isSplit = isActive ? state.split : t.split;
    return `<div class="tab ${isActive ? 'active' : ''}" role="presentation" data-tab="${t.id}"><button class="tab-name" role="tab" aria-selected="${isActive}" title="${esc(article.title)} (Ctrl+${i + 1})">${mark(article.source)}<span>${esc(article.title)}</span>${isSplit ? '<small aria-label="Două surse alături">⇄</small>' : ''}</button><button class="tab-close" title="Închide tabul (Ctrl+W)" aria-label="Închide tabul">✕</button></div>`;
  }).join('')}<button class="icon-btn text" id="tab-new" title="Tab nou: deschide un link în Reader (Ctrl+T)" aria-label="Tab nou">+</button>`;
  $('.tab.active', strip)?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  const back = $('#tabs-btn');
  back.hidden = tabs.isShown || !tabs.list.length;
  back.textContent = `Taburi (${tabs.list.length})`;
}

/** Ctrl and a key; returns true when it was used here. */
function tabKey(e, key) {
  if ($('#sheet').open) return false;
  if (key === 't' && !e.shiftKey) { openLinkSheet(true); return true; }
  if (key === 'w' && !e.shiftKey && state.reader) { if (tabs.isShown) closeTab(); else closeReader(); return true; }
  if (!tabs.isShown || tabs.list.length < 2) return false;
  if (e.key === 'Tab') { stepTab(e.shiftKey ? -1 : 1); return true; }
  const digit = !e.shiftKey && /^Digit([1-8])$/.exec(e.code);
  if (digit) showTab(tabs.list[digit[1] - 1]?.id);
  return !!digit;
}

function bindTabs() {
  $('#tabs-btn').addEventListener('click', () => showTab(tabs.active));
  const strip = $('#tab-bar');
  const at = (e) => Number(e.target.closest('[data-tab]')?.dataset.tab);
  strip.addEventListener('click', (e) => {
    if (e.target.closest('#tab-new')) openLinkSheet(true);
    else if (e.target.closest('.tab-close')) closeTab(at(e));
    else showTab(at(e));
  });
  strip.addEventListener('contextmenu', (e) => {
    const tab = tabs.list.find((t) => t.id === at(e));
    if (!tab) return;
    e.preventDefault();
    showMenu([
      { label: 'Închide tabul', hint: 'Ctrl+W', run: () => closeTab(tab.id) },
      { label: 'Închide celelalte taburi', run: () => closeOtherTabs(tab.id) },
      '-',
      { label: 'Deschide în browser', run: () => openExternal(tab.reader.article.url) },
    ], e.clientX, e.clientY);
  });
  // The middle button: a story opens in a tab, a tab closes. Without the first line it scrolls the page.
  document.addEventListener('mousedown', (e) => { if (e.button === 1 && e.target.closest('[data-id], [data-online], [data-tab]')) e.preventDefault(); });
  document.addEventListener('auxclick', (e) => {
    if (e.button !== 1) return;
    if (at(e)) { closeTab(at(e)); return; }
    const story = e.target.closest('[data-id]');
    if (story) openInTab(story.dataset.id);
    const online = onlineStory(e.target.closest('[data-online]'));
    if (online) openOnline(online, true);
  });
}
