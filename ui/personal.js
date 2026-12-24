// What the user adds to NewsRO: own sites, folders ("Dosare") and alerts, with their screens.
// Loaded BEFORE app.js, like views.js: everything here runs only after app.js defined its helpers.
'use strict';

const PRESET_SITES = [['G4Media', 'g4media.ro'], ['Euronews România', 'euronews.ro'], ['Economedia', 'economedia.ro'], ['SpotMedia', 'spotmedia.ro']];
const PLUS = '<span class="ico" aria-hidden="true"><svg viewBox="0 0 24 24"><path fill="currentColor" d="M11 5h2v6h6v2h-6v6h-2v-6H5v-2h6V5Z"/></svg></span>';
const FOLDER = '<span class="ico accent" aria-hidden="true"><svg viewBox="0 0 24 24"><path fill="currentColor" d="M3 5a1 1 0 0 1 1-1h6l2 2h8a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5Z"/></svg></span>';

const personal = { sources: [], folders: [], alerts: null, importing: '' };
const hostOf = (url) => { try { return new URL(url).hostname.replace(/^www\./, ''); } catch { return ''; } };

// ---------- Own sites ----------

/** Puts the user's sites next to the built-in ones; a switched-off site keeps only its name. */
function applySources(list) {
  personal.sources = list;
  for (const id of Object.keys(SOURCES)) if (SOURCES[id].custom) delete SOURCES[id];
  SOURCE_IDS.length = 0;
  SOURCE_IDS.push(...Object.keys(SOURCES));
  for (const c of list) {
    SOURCES[c.id] = { name: c.name, custom: true, data: c.logo, light: c.logoIsLight };
    if (c.isEnabled) SOURCE_IDS.push(c.id);
  }
  for (const id of search.sources) if (!SOURCE_IDS.includes(id)) search.sources.delete(id);
  if (state.latestFilter !== 'all' && !SOURCE_IDS.includes(state.latestFilter)) state.latestFilter = 'all';
}

function customMark(s) {
  if (s.data) return `<span class="mark pad ${s.light ? 'on-dark' : ''}" role="img" aria-label="${esc(s.name)}" style="background-image:url(${esc(s.data)})"></span>`;
  return `<span class="mark mono" role="img" aria-label="${esc(s.name)}">${esc([...s.name][0]?.toUpperCase() ?? '?')}</span>`;
}
const customLogo = (s) => `<span class="logo named">${customMark(s)}${esc(s.name)}</span>`;

async function sourcesChanged(list) {
  applySources(list);
  if (state.view.startsWith('source:') && !SOURCE_IDS.includes(state.view.slice(7))) setView('today');
  renderSidebar();
  if (state.view === 'settings') renderSettings();
  // A refresh already on its way does not know the new list.
  while (state.loadingFeed) await new Promise((r) => { setTimeout(r, 200); });
  await loadFeed(false);
  if (state.latest) loadLatest();
}

function openAddSite() {
  const known = new Set(personal.sources.map((c) => hostOf(c.siteUrl)));
  const presets = PRESET_SITES.filter(([, host]) => !known.has(host));
  openSheet(`<h2>Adaugă site</h2>
    <p class="notice">Scrie adresa site-ului. NewsRO găsește singură știrile, numele și sigla.</p>
    <input class="field" id="site-address" type="text" placeholder="www.site.ro" aria-label="Adresa site-ului" spellcheck="false" autocomplete="off">
    ${presets.length ? `<div class="pills">${presets.map(([name, host]) => `<button type="button" class="pill" data-preset="${host}">${esc(name)}</button>`).join('')}</div>` : ''}`,
  'Adaugă', async () => {
    const address = $('#site-address').value.trim();
    if (!address) throw 'Scrie adresa site-ului.';
    sheetStatus('Caut știrile site-ului…');
    const added = await invoke('add_source', { address });
    toast(`${added.name} a fost adăugat`);
    sourcesChanged(await invoke('list_sources')).then(() => { if (state.view === 'today') setView(`source:${added.id}`); });
  });
}

function openRenameSite(id) {
  const c = personal.sources.find((x) => x.id === id);
  if (!c) return;
  openSheet(`<h2>Redenumește</h2><input class="field" id="site-name" type="text" maxlength="60" value="${esc(c.name)}" aria-label="Numele site-ului">`, 'Salvează', async () => {
    applySources(await invoke('update_source', { id, name: $('#site-name').value }));
    renderSidebar();
    render();
  });
}

function confirmRemoveSite(id) {
  const c = personal.sources.find((x) => x.id === id);
  if (!c) return;
  openSheet(`<h2>Elimini ${esc(c.name)}?</h2><p class="notice">Știrile lui dispar din aplicație. Articolele salvate rămân.</p>`, 'Elimină', async () => {
    sourcesChanged(await invoke('remove_source', { id }));
  });
}

async function importOpml() {
  try {
    const r = await invoke('import_opml');
    personal.importing = '';
    if (!r) return;
    const parts = [`${r.added} adăugate`];
    if (r.already) parts.push(`${r.already} existau deja`);
    if (r.failed.length) parts.push(`nu răspund: ${r.failed.slice(0, 4).join(', ')}${r.failed.length > 4 ? '…' : ''}`);
    toast(parts.join(' · '));
    if (r.added) sourcesChanged(await invoke('list_sources'));
  } catch (e) { toast(String(e)); }
  personal.importing = '';
  if (state.view === 'settings') renderSettings();
}

// ---------- Folders ("Dosare") ----------

const folderView = { id: null, items: [], total: 0, loading: false };
let folderTimer = null;

function renderFolderNav() {
  $('#nav-folders').innerHTML = personal.folders.map((f) => `<button class="nav-item" data-view="folder:${esc(f.id)}" title="${esc(f.name)}">${FOLDER}<span class="nav-name">${esc(f.name)}</span><span class="count">${f.unread || ''}</span></button>`).join('')
    + `<button class="nav-item quiet" id="new-folder">${PLUS}Dosar nou…</button>`;
  highlightNav();
}

async function refreshFolders() {
  personal.folders = await invoke('list_folders').catch(() => personal.folders);
  renderFolderNav();
}

/** Reading several articles in a row recounts once. */
function refreshFoldersSoon() {
  clearTimeout(folderTimer);
  if (personal.folders.length) folderTimer = setTimeout(refreshFolders, 400);
}

async function loadFolder(id, more = false) {
  if (folderView.loading) return;
  folderView.loading = true;
  try {
    const page = await invoke('folder_articles', { id, offset: more ? folderView.items.length : 0 });
    Object.assign(folderView, { id, total: page.total, items: more ? [...folderView.items, ...page.items] : page.items });
    await refreshSoft(page.items);
  } catch (e) {
    Object.assign(folderView, { id, total: 0, items: [] });
    toast(String(e));
  }
  folderView.loading = false;
  if (state.view === `folder:${id}`) render();
  else if (state.view.startsWith('folder:')) loadFolder(state.view.slice(7));
}

function renderFolder(id) {
  const f = personal.folders.find((x) => x.id === id);
  if (!f) { setView('today'); return; }
  const ready = folderView.id === id;
  setTitle(f.name, ready ? `${folderView.total} ${folderView.total === 1 ? 'articol' : 'articole'}` : '', true);
  $('#toolbar-actions').innerHTML = `<button class="btn" id="folder-read" ${f.unread ? '' : 'disabled'}>Marchează toate ca citite</button><button class="btn" id="folder-edit">Editează</button>`;
  const page = $('#page');
  if (!ready) { page.innerHTML = '<div class="skeleton sk-line"></div>'.repeat(8); loadFolder(id); return; }
  if (!folderView.items.length) { page.innerHTML = '<div class="empty"><strong>Încă nimic aici</strong>Știrile care se potrivesc apar singure, pe măsură ce sunt publicate.</div>'; return; }
  const items = folderView.items.filter(passes);
  page.innerHTML = filterBar() + rows(items.map((a) => row(a, null, f.query.replace(/\b(OR|SAU)\b/g, ' '))).join(''))
    + (folderView.items.length < folderView.total ? '<button class="more-btn" id="folder-more">Mai multe</button>' : '');
}

function openFolderEditor(folder) {
  const f = { id: '', name: '', query: '', author: null, sources: [], categories: [], ...folder };
  const pills = (key, list) => `<div class="pills" data-pick="${key}">${list.map(([id, html]) => `<button type="button" class="pill ${f[key].includes(id) ? 'active' : ''}" data-value="${esc(id)}" aria-pressed="${f[key].includes(id)}">${html}</button>`).join('')}</div>`;
  openSheet(`<h2>${f.id ? 'Editează dosarul' : 'Dosar nou'}</h2>
    <p class="notice">Un dosar strânge singur știrile care se potrivesc.</p>
    <label>Nume<input class="field" id="folder-name" type="text" maxlength="60" value="${esc(f.name)}" placeholder="Se completează singur"></label>
    <label>Cuvinte<input class="field" id="folder-query" type="text" value="${esc(f.query)}" placeholder="buget pensii" spellcheck="false" autocomplete="off"></label>
    <p class="notice hint">„expresie exactă” între ghilimele; SAU între variante: spital SAU clinică</p>
    <label>Autor<input class="field" id="folder-author" type="text" value="${esc(f.author ?? '')}" placeholder="Oricine" spellcheck="false" autocomplete="off"></label>
    <h3>Surse</h3>${pills('sources', SOURCE_IDS.map((s) => [s, mark(s) + esc(SOURCES[s].name)]))}
    <h3>Categorii</h3>${pills('categories', Object.entries(CATEGORIES).map(([k, v]) => [k, esc(v)]))}`,
  'Salvează', async () => {
    const picked = (key) => $$(`#sheet [data-pick="${key}"] .active`).map((b) => b.dataset.value);
    const saved = await invoke('save_folder', { folder: { id: f.id, name: $('#folder-name').value, query: $('#folder-query').value, author: $('#folder-author').value || null, sources: picked('sources'), categories: picked('categories') } });
    await refreshFolders();
    setView(`folder:${saved.id}`);
  }, f.id ? async () => {
    await invoke('delete_folder', { id: f.id });
    await refreshFolders();
    setView('today');
  } : null);
}

function folderFromSearch() {
  const byAuthor = search.mode === 'author';
  openFolderEditor({ name: search.query, query: byAuthor ? '' : search.query, author: byAuthor ? search.query : null, sources: selectedSources() });
}

// ---------- Alerts ----------

const CHECKS = [[0, 'Doar când actualizez știrile'], [15, 'La 15 minute, și cu fereastra închisă'], [30, 'La 30 de minute, și cu fereastra închisă'], [60, 'La o oră, și cu fereastra închisă']];
const options = (list, current) => list.map(([v, label]) => `<option value="${v}" ${v === current ? 'selected' : ''}>${label}</option>`).join('');
const HOURS = Array.from({ length: 24 }, (_, h) => [h, `${String(h).padStart(2, '0')}:00`]);

function alertsHtml() {
  const a = personal.alerts;
  if (!a) return '';
  const head = `<label class="toggle wide"><span>Anunță-mă când apar știri care mă interesează</span><input type="checkbox" id="al-on" ${a.isEnabled ? 'checked' : ''}></label>`;
  if (!a.isEnabled) return head;
  const empty = !a.keywords.length && (!a.sources.length || a.mode === 'keywordInSources');
  return `${head}
    <h3>Cuvinte urmărite</h3>
    <form class="add-line" id="al-form"><input class="field" id="al-word" type="text" maxlength="60" placeholder="ex.: buget" aria-label="Cuvânt urmărit" spellcheck="false" autocomplete="off"><button class="btn">Adaugă</button></form>
    ${a.keywords.length ? `<div class="pills">${a.keywords.map((k) => `<button type="button" class="pill active" data-al-remove="${esc(k)}" title="Elimină" aria-label="Elimină ${esc(k)}">${esc(k)} ✕</button>`).join('')}</div>` : ''}
    <h3>Surse urmărite</h3>
    <div class="pills">${SOURCE_IDS.map((s) => `<button type="button" class="pill ${a.sources.includes(s) ? 'active' : ''}" data-al-source="${esc(s)}" aria-pressed="${a.sources.includes(s)}">${mark(s)}${esc(SOURCES[s].name)}</button>`).join('')}</div>
    ${empty ? '<p class="notice warn">Adaugă un cuvânt sau alege o sursă, altfel nu ai ce alerte primi.</p>' : ''}
    <label>Te anunț pentru <select class="select" id="al-mode">${options([['keywordOrSource', 'cuvintele urmărite, plus tot ce publică sursele alese'], ['keywordInSources', 'cuvintele urmărite, doar în sursele alese']], a.mode)}</select></label>
    <label>Verifică știrile <select class="select" id="al-check">${options(CHECKS, a.backgroundMinutes)}</select></label>
    ${a.backgroundMinutes ? '<p class="notice">Când închizi fereastra, NewsRO rămâne lângă ceas. Ca s-o închizi de tot: click dreapta pe iconiță, apoi „Închide NewsRO”. După o repornire a calculatorului trebuie deschisă din nou.</p>' : ''}
    <label class="toggle wide"><span>Liniște noaptea</span><input type="checkbox" id="al-quiet" ${a.quiet ? 'checked' : ''}></label>
    ${a.quiet ? `<label>Fără alerte între <span><select class="select" id="al-from" aria-label="De la ora">${options(HOURS, a.quiet.start)}</select> și <select class="select" id="al-to" aria-label="Până la ora">${options(HOURS, a.quiet.end)}</select></span></label>` : ''}
    <div><button class="btn" id="al-test">Trimite o alertă de probă</button></div>`;
}

const renderAlerts = () => { const box = $('#alerts-box'); if (box) box.innerHTML = alertsHtml(); };

async function changeAlerts(change) {
  try { personal.alerts = await invoke('set_alert_settings', { settings: { ...personal.alerts, ...change } }); } catch (e) { toast(String(e)); }
  renderAlerts();
}

// ---------- Settings sections ----------

function personalSettings() {
  const list = personal.sources.map((c) => `<div class="site-row">${mark(c.id)}<div class="site-name"><strong>${esc(c.name)}</strong><span>${esc(hostOf(c.siteUrl))}</span></div>
    <button class="btn" data-site-rename="${esc(c.id)}">Redenumește</button><button class="btn" data-site-remove="${esc(c.id)}">Elimină</button>
    <label class="toggle"><input type="checkbox" data-site-toggle="${esc(c.id)}" ${c.isEnabled ? 'checked' : ''} aria-label="Afișează ${esc(c.name)}"></label></div>`).join('');
  return `<h2 class="section-title">Alerte</h2><div class="card-flat form" id="alerts-box">${alertsHtml()}</div>
    <h2 class="section-title">Site-urile mele</h2>
    <div class="card-flat">${list || '<p class="notice">Adaugă orice site de știri: apare lângă celelalte surse, în Astăzi, Latest și căutare.</p>'}
      <div class="scan"><button class="btn primary" id="add-site">Adaugă site…</button><button class="btn" id="opml-import">Importă listă (OPML)</button>
      ${list ? '<button class="btn" id="opml-export">Exportă listă (OPML)</button>' : ''}<span id="import-text">${esc(personal.importing)}</span></div></div>`;
}

// ---------- Sheet (small modal window) ----------

function sheetStatus(text, isError = false) {
  const el = $('#sheet-status');
  if (!el) return;
  el.textContent = text;
  el.classList.toggle('warn', isError);
}

/** `submit` / `remove` keep the sheet open by throwing the sentence to show. */
function openSheet(html, action, submit, remove = null) {
  const sheet = $('#sheet');
  sheet.classList.remove('wide');
  sheet.innerHTML = `<form>${html}<p class="notice" id="sheet-status" role="status"></p><div class="sheet-actions">${remove ? '<button type="button" class="btn danger" id="sheet-remove">Șterge dosarul</button>' : ''}
    <button type="button" class="btn" id="sheet-cancel">Renunță</button><button class="btn primary">${action}</button></div></form>`;
  const run = async (job) => {
    const buttons = $$('.btn', sheet).filter((b) => b.id !== 'sheet-cancel');
    buttons.forEach((b) => { b.disabled = true; });
    try { await job(); sheet.close(); } catch (e) { sheetStatus(String(e), true); buttons.forEach((b) => { b.disabled = false; }); }
  };
  $('form', sheet).addEventListener('submit', (e) => { e.preventDefault(); run(submit); });
  $('#sheet-cancel').addEventListener('click', () => sheet.close());
  const removeButton = $('#sheet-remove');
  removeButton?.addEventListener('click', () => {
    if (removeButton.dataset.sure) run(remove);
    else { removeButton.dataset.sure = '1'; removeButton.textContent = 'Sigur îl ștergi?'; }
  });
  sheet.showModal();
  $('input', sheet)?.focus();
}

// ---------- Wiring ----------

function bindPersonal() {
  $('#sheet').addEventListener('keydown', (e) => e.stopPropagation());
  document.addEventListener('click', (e) => {
    const t = e.target.closest('button');
    if (!t) return;
    const d = t.dataset;
    if (d.preset) { $('#site-address').value = d.preset; $('#sheet form').requestSubmit(); return; }
    if (d.value && t.closest('[data-pick]')) { t.setAttribute('aria-pressed', t.classList.toggle('active')); return; }
    if (d.siteRename) { openRenameSite(d.siteRename); return; }
    if (d.siteRemove) { confirmRemoveSite(d.siteRemove); return; }
    if (d.alRemove) { changeAlerts({ keywords: personal.alerts.keywords.filter((k) => k !== d.alRemove) }); return; }
    if (d.alSource) {
      const { sources } = personal.alerts;
      changeAlerts({ sources: sources.includes(d.alSource) ? sources.filter((s) => s !== d.alSource) : [...sources, d.alSource] });
      return;
    }
    switch (t.id) {
      case 'add-site': case 'nav-add-site': openAddSite(); break;
      case 'new-folder': openFolderEditor({}); break;
      case 'search-folder': folderFromSearch(); break;
      case 'folder-edit': openFolderEditor(personal.folders.find((f) => `folder:${f.id}` === state.view)); break;
      case 'folder-more': loadFolder(folderView.id, true); break;
      case 'folder-read':
        invoke('mark_folder_read', { id: folderView.id }).then((ids) => { ids.forEach((id) => state.read.add(id)); return refreshFolders(); }).then(render).catch((err) => toast(String(err)));
        break;
      case 'opml-import': importOpml(); break;
      case 'opml-export': invoke('export_opml').then((path) => path && toast(`Exportat: ${path}`)).catch((err) => toast(String(err))); break;
      case 'al-test': invoke('test_alert').then(() => toast('Alerta de probă a fost trimisă. Dacă nu apare, verifică Setări Windows > Sistem > Notificări.')).catch((err) => toast(String(err))); break;
      default: break;
    }
  });
  document.addEventListener('submit', async (e) => {
    if (e.target.id !== 'al-form') return;
    e.preventDefault();
    const word = $('#al-word').value.trim();
    if (!word) return;
    await changeAlerts({ keywords: [...personal.alerts.keywords, word] });
    $('#al-word')?.focus();
  });
  document.addEventListener('change', (e) => {
    const { id, checked, value, dataset } = e.target;
    if (dataset.siteToggle) invoke('update_source', { id: dataset.siteToggle, enabled: checked }).then(sourcesChanged).catch((err) => toast(String(err)));
    else if (id === 'al-on') changeAlerts({ isEnabled: checked });
    else if (id === 'al-mode') changeAlerts({ mode: value });
    else if (id === 'al-check') changeAlerts({ backgroundMinutes: Number(value) });
    else if (id === 'al-quiet') changeAlerts({ quiet: checked ? { start: 23, end: 7 } : null });
    else if (id === 'al-from') changeAlerts({ quiet: { ...personal.alerts.quiet, start: Number(value) } });
    else if (id === 'al-to') changeAlerts({ quiet: { ...personal.alerts.quiet, end: Number(value) } });
  });
  listen('import-progress', ({ payload: p }) => {
    personal.importing = `Se adaugă ${p.done + 1} din ${p.total}…`;
    const el = $('#import-text');
    if (el) el.textContent = personal.importing;
  });
  // A clicked notification.
  listen('open-article', ({ payload }) => { closeReader(); remember(payload); openArticle(payload.id); });
  listen('open-view', ({ payload }) => { setView(payload); if (payload === 'latest') loadLatestIfStale(); });
}

async function startPersonal() {
  const [sources, folders, alerts] = await Promise.all([
    invoke('list_sources').catch(() => []),
    invoke('list_folders').catch(() => []),
    invoke('get_alert_settings').catch(() => null),
  ]);
  applySources(sources);
  Object.assign(personal, { folders, alerts });
}
