'use strict';
// A quick look at a story without leaving the list: J / K (and the arrows in lists of rows) go from
// story to story, Space shows the first paragraphs, Enter opens, S saves. Never while typing.

const quick = { id: null, found: null, isOpen: false, timer: null, content: null };
/** Where the arrows go from story to story; elsewhere they scroll the page. */
const ROW_VIEWS = ['latest', 'search', 'saved', 'history'];

const quickRows = () => $$('#page [data-id]').filter((el) => el.offsetParent);
const isPageStory = (el) => !!el?.closest('#page [data-id]');

function quickRow(list = quickRows()) {
  return list.find((el) => el === document.activeElement) ?? list.find((el) => el.dataset.id === quick.id);
}

function firstRowOnScreen(list) {
  const { top } = $('#scroller').getBoundingClientRect();
  return list.find((el) => el.getBoundingClientRect().top >= top) ?? list[0];
}

/** Returns true when the key was used here. */
function quickKey(e) {
  if (e.ctrlKey || e.altKey || e.metaKey || picking.on || !$('#reader').hidden || $('#sheet').open || !$('#menu').hidden) return false;
  const focus = document.activeElement;
  if (focus?.closest('input, textarea, select, [contenteditable]')) return false;
  const key = e.key.toLowerCase();
  const step = { j: 1, k: -1, ...(quick.isOpen || ROW_VIEWS.includes(state.view) ? { arrowdown: 1, arrowup: -1 } : {}) }[key];
  if (step) return quickStep(step);
  if (key === ' ') {
    if (quick.isOpen) { closeQuick(); return true; }
    // Elsewhere Space presses the button it stands on.
    if (focus?.closest('button') && !isPageStory(focus)) return false;
    const row = quickRow();
    if (row) openQuick(row.dataset.id);
    return !!row;
  }
  if (!quick.isOpen) return false;
  if (key === 'enter') { openFromQuick(); return true; }
  if (key === 's') { toggleQuickSaved(); return true; }
  return false;
}

function quickStep(by) {
  const list = quickRows();
  if (!list.length) return false;
  const at = list.indexOf(quickRow(list));
  const row = at < 0 ? (by > 0 ? firstRowOnScreen(list) : list.at(-1)) : list[Math.min(Math.max(at + by, 0), list.length - 1)];
  row.focus({ preventScroll: true });
  row.scrollIntoView({ block: 'nearest' });
  if (quick.isOpen && row.dataset.id !== quick.id) openQuick(row.dataset.id);
  quick.id = row.dataset.id;
  return true;
}

function openQuick(id) {
  const found = state.lookup.get(id);
  if (!found) return;
  Object.assign(quick, { id, found, isOpen: true, content: null });
  $('#quick').hidden = false;
  quickSaved(false);
  drawQuick();
  $('#quick-body').scrollTop = 0;
  const isHere = () => quick.isOpen && quick.found === found;
  invoke('library_is_saved', { id }).then((saved) => { if (isHere()) quickSaved(saved); }).catch(() => {});
  // Going down the list quickly asks for no page on the way.
  clearTimeout(quick.timer);
  quick.timer = setTimeout(async () => {
    const { article: a } = found;
    const content = await invoke('get_article', { url: a.url, title: a.title, summary: a.summary }).then((r) => r.content, () => ({ blocks: [] }));
    if (!isHere()) return;
    quick.content = content;
    drawQuick();
  }, 250);
}

/** The first two paragraphs that say more than the lead already above them. */
function quickParagraphs(blocks, lead) {
  return blocks.filter((b) => b.type === 'paragraph' && b.text.trim().length >= 25 && fold(b.text) !== fold(lead)).slice(0, 2);
}

function drawQuick() {
  const { found: { article: a }, content } = quick;
  const author = content?.author || a.author;
  const picture = content?.leadImage || a.imageUrl;
  const when = isUndated(a) ? '' : exactWhen(a);
  $('#quick').setAttribute('aria-label', `Previzualizare: ${a.title}`);
  $('#quick-body').innerHTML = `<div class="from">${logo(a.source, 1)}</div><h2>${esc(content?.title || a.title)}</h2>
    <div class="byline">${author ? `<span class="author">${esc(author)}</span>` : ''}${author && when ? '<span>·</span>' : ''}<span>${esc(when)}</span></div>
    ${picture ? `<img src="${wideThumb(picture)}" alt="">` : ''}${a.summary ? `<p class="lead">${esc(a.summary)}</p>` : ''}
    ${content ? quickParagraphs(content.blocks ?? [], a.summary).map((b) => `<p>${esc(b.text)}</p>`).join('') : '<p class="notice"><span class="spinner small"></span> Se încarcă primele paragrafe…</p>'}`;
}

function quickSaved(saved) {
  $('#quick-save').textContent = saved ? 'Salvat (S)' : 'Salvează (S)';
}

async function toggleQuickSaved() {
  const { found } = quick;
  await toggleSaved(found.article);
  const saved = await invoke('library_is_saved', { id: found.article.id }).catch(() => false);
  if (quick.found === found) quickSaved(saved);
}

function openFromQuick() {
  const { found } = quick;
  closeQuick();
  // The list may have been drawn again without this story.
  remember(found.article, found.story);
  openArticle(found.article.id);
}

function closeQuick() {
  if (!quick.isOpen) return;
  clearTimeout(quick.timer);
  Object.assign(quick, { isOpen: false, found: null, content: null });
  $('#quick').hidden = true;
  $('#quick-body').innerHTML = '';
}

function bindQuick() {
  $('#quick').addEventListener('click', (e) => {
    switch (e.target.closest('button')?.id ?? e.target.id) {
      case 'quick-save': toggleQuickSaved(); break;
      case 'quick-open': openFromQuick(); break;
      case 'quick': case 'quick-close': closeQuick(); break;
      default: break;
    }
  });
}
