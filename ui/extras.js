// "Revista presei" (multi-select export), "Statistici redacții", "Stare surse", "Deschide link în
// Reader", the Wayback Machine, "ACTUALIZAT" and the backup file.
// Loaded BEFORE app.js, like views.js: everything here runs only after app.js defined its helpers.
'use strict';

const extras = { period: 30, stats: null, health: null, checking: false, sync: null, backup: { text: '', error: false, busy: false } };

// ---------- Revista presei: pick articles, then export ----------

const picking = { on: false, articles: new Map() };
const pickable = () => state.view === 'saved' || state.view === 'date' || (state.view === 'search' && !search.timeline);
const shownIds = () => [...new Set($$('#page [data-id]').map((el) => el.dataset.id))];

/** Called after every render: the bar and the ticks follow the new page. */
function drawPicking() {
  if (picking.on && !pickable()) { picking.on = false; picking.articles.clear(); }
  $('#page').classList.toggle('picking', picking.on);
  drawTicks();
}

function togglePicking() {
  picking.on = !picking.on;
  picking.articles.clear();
  drawPicking();
}

function drawTicks() {
  const bar = $('#pick-bar');
  bar.hidden = !picking.on;
  $$('#page .picked').forEach((el) => el.classList.remove('picked'));
  if (!picking.on) return;
  $$('#page [data-id]').forEach((el) => el.classList.toggle('picked', picking.articles.has(el.dataset.id)));
  const n = picking.articles.size;
  const ids = shownIds();
  const all = ids.length > 0 && ids.every((id) => picking.articles.has(id));
  const formats = [['csv', 'CSV (Excel)'], ['html', 'HTML / PDF'], ['markdown', 'Markdown']];
  bar.innerHTML = `<strong>${n === 1 ? '1 selectat' : `${n} selectate`}</strong>
    <button class="btn" id="pick-all">${all ? 'Deselectează tot' : 'Selectează tot'}</button>
    ${formats.map(([k, label]) => `<button class="btn primary" data-review="${k}" ${n ? '' : 'disabled'}>${label}</button>`).join('')}
    <button class="btn" id="pick-done">Gata</button>`;
}

function pick(id) {
  if (picking.articles.has(id)) picking.articles.delete(id);
  else {
    const a = state.lookup.get(id)?.article;
    if (a) picking.articles.set(id, a);
  }
  drawTicks();
}

function pickAll() {
  const ids = shownIds();
  if (ids.every((id) => picking.articles.has(id))) picking.articles.clear();
  else for (const id of ids) { const a = state.lookup.get(id)?.article; if (a) picking.articles.set(id, a); }
  drawTicks();
}

const exportReview = (format) => exported(() => invoke('export_review', { articles: [...picking.articles.values()], format, day: null }));

// ---------- Statistici redacții ----------

const STAT_PERIODS = [[7, 'Ultimele 7 zile'], [30, 'Ultimele 30 de zile'], [0, 'Toată arhiva']];
const minutesText = (m) => (m >= 90 ? `${(m / 60).toFixed(1).replace('.', ',')} h` : `${Math.round(m)} min`);
const percent = (part, whole) => Math.round((100 * part) / Math.max(1, whole));

function statsHtml() {
  const s = extras.stats;
  const head = `<h2>Statistici redacții</h2><p class="notice">Din arhiva locală NewsRO · nimic nu rulează în fundal</p>
    <div class="pills">${STAT_PERIODS.map(([d, label]) => `<button class="pill ${extras.period === d ? 'active' : ''}" data-stats="${d}">${label}</button>`).join('')}</div>`;
  if (!s) return `${head}<p class="notice">Se calculează statisticile…</p>${'<div class="skeleton sk-line"></div>'.repeat(6)}`;
  const line = (icon, name, share, text) => `<div class="bar stat">${icon}<span>${name}</span><span class="track"><span style="width:${share}%"></span></span><strong>${text}</strong></div>`;
  const most = Math.max(1, ...s.speed.map((x) => x.firsts));
  const speed = s.speed.map((x) => line(mark(x.source), esc(SOURCES[x.source]?.name), percent(x.firsts, most), `Primul de ${x.firsts}× · ${percent(x.firsts, x.stories)}%`)
    + `<p class="stat-note">din ${counted(x.stories, 'subiect', 'subiecte')}${x.medianBehind == null ? '' : ` · în urmă: median ${minutesText(x.medianBehind)} · medie ${minutesText(x.averageBehind)}`}</p>`).join('');
  const total = s.categories.reduce((n, c) => n + c.count, 0);
  const top = Math.max(1, ...s.categories.map((c) => c.count));
  const people = s.reporters.map((p, i) => `<div class="person"><span>${i + 1}.</span>${mark(p.source)}<button class="author link" data-author="${esc(p.name)}" title="Toate articolele de ${esc(p.name)}">${esc(p.name)}</button><span>${counted(p.count, 'articol', 'articole')}</span></div>`).join('');
  return `${head}<h3>Scorul de viteză al redacțiilor</h3>
    <p class="notice">${s.compared ? `Din ${counted(s.compared, 'subiect comun', 'subiecte comune')} cu ora publicării verificată: de câte ori a publicat fiecare redacție prima.` : 'Nicio știre preluată de mai multe surse, cu oră verificată, în această perioadă.'}</p>${speed}
    <h3>Distribuție pe categorii</h3>${s.categories.map((c) => line('<span></span>', esc(c.label), percent(c.count, top), `${c.count} · ${percent(c.count, total)}%`)).join('')}
    <h3>Top jurnaliști indexați</h3><p class="notice">${s.reporters.length ? 'Clic pe un nume pentru toate articolele sale.' : 'Niciun jurnalist cu semnătură în această perioadă.'}</p>${people}
    <p class="notice">Calculat local din ${counted(s.articles, 'articol indexat', 'articole indexate')}.</p>`;
}

async function openStats(period = extras.period) {
  Object.assign(extras, { period, stats: null });
  openPanel(`<div id="stats">${statsHtml()}</div>`);
  try { extras.stats = await invoke('pressroom_stats', { days: period || null }); } catch (e) { toast(String(e)); }
  if (extras.period === period && $('#stats')) $('#stats').innerHTML = statsHtml();
}

// ---------- Settings: source health and backup ----------

const HEALTH = { healthy: 'Funcționează', degraded: 'Pe rută de rezervă', down: 'Indisponibilă' };

function healthHtml() {
  const list = (extras.health ?? []).map((h) => `<div class="health" title="${esc(h.details.join('\n') || 'Încă nu a fost încărcată.')}">
    <span class="dot ${h.level ?? ''}" role="img" aria-label="${HEALTH[h.level] ?? 'Neverificată'}"></span>${mark(h.source)}<strong>${esc(SOURCES[h.source]?.name)}</strong>
    <span>${h.items == null ? '—' : counted(h.items, 'știre', 'știri')}</span><span>${esc(h.strategy ?? 'Neverificată')}</span><span>${h.checkedAt ? clockFmt.format(h.checkedAt) : '—'}</span></div>`).join('');
  return `${list}<div><button class="btn" id="health-check" ${extras.checking ? 'disabled' : ''}>${extras.checking ? 'Se verifică…' : 'Verifică toate sursele acum'}</button></div>
    <p class="notice">Verde: sursa principală funcționează. Galben: s-a folosit o rută de rezervă. Roșu: nicio rută nu a adus știri. Starea se actualizează singură la fiecare reîmprospătare, fără cereri în plus.</p>`;
}

function backupHtml() {
  const b = extras.backup;
  return `<p class="notice">Un singur fișier cu articolele salvate (inclusiv textul offline), site-urile adăugate, dosarele, alertele, setările și ultimele 2.000 de articole citite. Același fișier merge și în NewsRO pentru Mac.</p>
    <div class="scan"><button class="btn" id="backup-export" ${b.busy ? 'disabled' : ''}>Exportă backup…</button><button class="btn" id="backup-import" ${b.busy ? 'disabled' : ''}>Importă backup…</button></div>
    ${b.text ? `<p class="notice ${b.error ? 'warn' : ''}" role="status">${esc(b.text)}</p>` : ''}`;
}

// ---------- Settings: one folder for all computers ----------

function syncHtml() {
  const s = extras.sync;
  if (!s) return '<div class="skeleton sk-line"></div>';
  const off = s.running ? 'disabled' : '';
  const folder = s.folder
    ? `<div class="stor-row"><span>Folder conectat</span><span class="path" title="${esc(s.folder)}">${esc(s.folder)}</span></div>
      <div class="scan"><button class="btn" id="sync-choose" ${off}>Alege alt folder…</button><button class="btn" id="sync-reveal">Arată în Explorer</button><button class="btn danger end" id="sync-off" ${off}>Deconectează folderul</button></div>`
    : `<div><button class="btn primary" id="sync-choose" ${off}>Alege folderul de sincronizare…</button></div>`;
  const status = s.folder ? `<label class="toggle wide"><span>Sincronizează automat</span><input type="checkbox" id="sync-auto" ${s.automatic ? 'checked' : ''}></label>
    <p class="notice">La pornire și la câteva secunde după o modificare. Nu există verificări periodice în fundal.</p>
    <div class="stor-row"><span>Ultima sincronizare</span><span>${s.lastAt ? esc(cap(longFmt.format(s.lastAt))) : 'niciodată'}</span></div>
    ${s.lastSummary ? `<div class="stor-row"><span>Rezultat</span><span>${esc(s.lastSummary)}</span></div>` : ''}
    ${s.error ? `<p class="notice warn" role="alert">⚠ ${esc(s.error)}</p>` : ''}
    <div class="scan"><button class="btn primary" id="sync-now" ${off}>Sincronizează acum</button>${s.running ? '<span class="spinner small"></span><span role="status">Se sincronizează…</span>' : ''}</div>` : '';
  return `${folder}<p class="notice">Alege același folder (OneDrive, iCloud Drive, Dropbox, disc partajat) pe fiecare calculator, Windows sau Mac. NewsRO păstrează acolo un singur fișier, NewsRO-Sync.json, care este și copia ta de siguranță.</p>${status}
    <p class="notice">Se sincronizează articolele salvate cu textul lor offline, ultimele 2.000 de articole citite, site-urile adăugate, dosarele, alertele și preferințele. Când același lucru a fost schimbat pe două calculatoare, rămâne ultima modificare.</p>`;
}

function drawSync() {
  const box = $('#sync-box');
  if (box) box.innerHTML = syncHtml();
}

async function steerSync(command, args) {
  try { extras.sync = await invoke(command, args) ?? extras.sync; } catch (e) { toast(String(e)); }
  drawSync();
}

/** A run began or ended. `changes`: what came from the other computers. */
async function onSync({ status, changes }) {
  extras.sync = status;
  drawSync();
  if (!Object.values(changes).some(Boolean)) return;
  await reloadKept();
  $$('[data-id]').forEach((el) => el.classList.toggle('read', state.read.has(el.dataset.id)));
  if (changes.sources) { sourcesChanged(personal.sources); return; }
  // What is being typed stays: Settings catches up when it is opened again.
  if (state.view === 'settings') { if (changes.alerts && document.activeElement?.id !== 'al-word') renderAlerts(); }
  else if (state.view.startsWith('folder:')) loadFolder(state.view.slice(7));
  else if (state.view === 'saved' || state.view === 'history') atRest(render);
}

const extraSettings = () => `<h2 class="section-title">Sincronizare</h2><div class="card-flat form" id="sync-box">${syncHtml()}</div>
  <h2 class="section-title">Copie de rezervă într-un fișier</h2><div class="card-flat form" id="backup-box">${backupHtml()}</div>
  <h2 class="section-title">Statistici redacții</h2><div class="card-flat form"><p class="notice">Cine publică primul, despre ce se scrie și cine semnează cel mai des, din arhiva de pe acest calculator.</p>
    <div><button class="btn" id="stats-open">Deschide statisticile</button></div></div>
  <h2 class="section-title">Stare surse &amp; endpoint-uri</h2><div class="card-flat form" id="health-box">${healthHtml()}</div>
  <h2 class="section-title">Tastatură</h2><div class="card-flat form"><div><button class="btn" id="shortcuts-open">Vezi scurtăturile (F1)</button></div></div>`;

/** Settings are on screen: what they show is read now. */
function refreshSettings() {
  refreshHealth();
  steerSync('sync_status');
  refreshGathered();
}

async function refreshHealth() {
  extras.health = await invoke('source_health').catch(() => extras.health);
  const box = $('#health-box');
  if (box) box.innerHTML = healthHtml();
}

async function checkSources() {
  extras.checking = true;
  refreshHealth();
  await Promise.all([loadFeed(true), loadLatest()]);
  extras.checking = false;
  refreshHealth();
}

function backupSays(text, error = false, busy = false) {
  extras.backup = { text, error, busy };
  const box = $('#backup-box');
  if (box) box.innerHTML = backupHtml();
}

async function exportBackup() {
  backupSays('Se pregătește fișierul…', false, true);
  try { backupSays((await invoke('export_backup')) ?? ''); } catch (e) { backupSays(String(e), true); }
}

async function importBackup() {
  let file;
  try { file = await invoke('choose_backup'); } catch (e) { backupSays(String(e), true); return; }
  if (!file) return;
  openPanel(`<h2>Importă „${esc(file.name)}”</h2>
    <p class="notice">Creat pe ${esc(longFmt.format(file.exportedAt))} pe ${file.platform === 'windows' ? 'Windows' : 'Mac'}. Conține: ${esc(file.contents)}.</p>
    <p><strong>Îmbină</strong> adaugă ce lipsește. Setările și site-urile de pe acest calculator rămân cum sunt.</p>
    <p><strong>Înlocuiește setările</strong> preia și setările, alertele și numele site-urilor din fișier. Articolele salvate aici nu se șterg.</p>`,
  '<button class="btn" data-restore="replaceSettings">Înlocuiește setările</button><button class="btn primary" data-restore="merge">Îmbină cu datele existente (recomandat)</button>');
  $('#panel-close').textContent = 'Renunță';
  $('#panel-close').classList.remove('primary');
}

async function restoreBackup(mode) {
  $('#sheet').close();
  backupSays('Se importă…', false, true);
  try {
    const summary = await invoke('import_backup', { mode });
    await reloadKept();
    backupSays(summary);
    sourcesChanged(personal.sources);
  } catch (e) { backupSays(String(e), true); }
}

/** What the page keeps in memory, read again after an import. */
async function reloadKept() {
  await startPersonal();
  const [ids, saved, size, filters] = await Promise.all([
    invoke('read_ids'), invoke('library_list', { shelf: 'saved' }), invoke('get_setting', { key: 'readerSize' }), invoke('get_setting', { key: 'quickFilters' }),
  ]);
  state.read = new Set(ids);
  state.savedCount = saved.length;
  state.storage = null;
  if (size) document.documentElement.style.setProperty('--reader-size', `${size}px`);
  try { Object.assign(state.filters, JSON.parse(filters ?? '{}')); } catch { /* defaults */ }
  renderSidebar();
}

// ---------- Deschide link în Reader ----------

function openLinkSheet(inTab = false) {
  openSheet(`<h2>Deschide link în Reader</h2><p class="notice">Orice articol de pe web, fără reclame, în cititorul NewsRO.</p>
    <div class="add-line"><input class="field" id="link-address" type="text" placeholder="https://…" aria-label="Adresa articolului" spellcheck="false" autocomplete="off"><button type="button" class="btn" id="link-paste">Lipește</button></div>
    <label class="toggle wide"><span>Salvează offline în Articole salvate</span><input type="checkbox" id="link-save"></label>`, 'Deschide în Reader', async () => {
    const url = $('#link-address').value.trim();
    if (!url) throw 'Introdu o adresă http:// sau https://';
    const save = $('#link-save').checked;
    sheetStatus('Se încarcă pagina…');
    const article = await invoke('open_link', { url, save });
    if (save) {
      state.savedCount = (await invoke('library_list', { shelf: 'saved' }).catch(() => [])).length;
      $('#saved-count').textContent = state.savedCount || '';
      if (state.view === 'saved') render();
    }
    openRead(article, inTab);
  });
}

/** The address of the open story, for the phone's camera. */
async function openQr(a) {
  const code = await invoke('qr_code', { text: a.url }).catch(() => null);
  if (!code) { toast('Adresa este prea lungă pentru un cod QR.'); return; }
  openPanel(`<h2>Scanează cu camera telefonului</h2>${code}<div class="qr-of"><strong>${esc(a.title)}</strong><p class="notice">${esc(hostOf(a.url))} · Generat local, fără internet.</p></div>`);
}

async function pasteLink() {
  try {
    $('#link-address').value = (await navigator.clipboard.readText()).trim();
  } catch { sheetStatus('Apasă Ctrl+V în câmp pentru a lipi adresa.'); }
  $('#link-address')?.focus();
}

// ---------- Wayback Machine (only after a click) ----------

function waybackHtml() {
  const w = state.reader?.wayback;
  if (!w) return '';
  let inside;
  if (w.busy) inside = `<p><span class="spinner small"></span> ${w.busy}</p>`;
  else if (w.snapshot) inside = `<p>Există o copie din <strong>${esc(w.snapshot.day)}</strong>.</p><div class="scan"><button class="btn primary" id="wayback-read">Citește copia în Reader</button><button class="btn" id="wayback-site">Deschide pe web.archive.org ↗</button></div>`;
  else if (w.none) inside = '<p>Wayback Machine nu are nicio copie arhivată a acestei pagini.</p>';
  else inside = `<p>${w.error ? esc(w.error) : 'Wayback Machine (archive.org) păstrează copii ale multor articole.'}</p><div class="scan"><button class="btn primary" id="wayback-find">Caută în Wayback Machine</button></div>`;
  return `<div class="card-flat wayback">${w.lost ? '<strong>Pagina nu mai poate fi citită (ștearsă, mutată sau indisponibilă).</strong>' : '<strong>Arhivă Wayback</strong>'}${inside}${w.snapshot && w.error ? `<p class="notice warn">${esc(w.error)}</p>` : ''}</div>`;
}

function setWayback(r, change) {
  r.wayback = { ...r.wayback, ...change };
  if (state.reader !== r) return;
  const box = $('#wayback');
  if (box) box.innerHTML = waybackHtml();
}

async function findArchived() {
  const r = state.reader;
  if (!r) return;
  setWayback(r, { busy: 'Se caută în Wayback Machine…', error: null, none: false });
  try {
    const snapshot = await invoke('find_archived', { url: r.article.url });
    setWayback(r, { busy: null, snapshot, none: !snapshot });
  } catch (e) { setWayback(r, { busy: null, error: String(e) }); }
}

async function readArchived() {
  const r = state.reader;
  const { snapshot } = r.wayback;
  setWayback(r, { busy: 'Se încarcă copia arhivată…', error: null });
  try {
    const content = await invoke('read_archived', { url: r.article.url, snapshot: snapshot.url, timestamp: snapshot.timestamp, title: r.article.title });
    Object.assign(r, { content, archived: snapshot, wayback: null });
    if (state.reader !== r) return;
    closeFind();
    teardownMedia();
    renderReader();
    $('#reader-scroll').scrollTop = 0;
  } catch (e) { setWayback(r, { busy: null, error: String(e) }); }
}

/** Above the text: where this copy comes from, when it is not the live page. */
function copyBanner(r) {
  if (r.archived) return `<div class="updated-note"><strong>Copie arhivată din Wayback Machine · ${esc(r.archived.day)}</strong><button class="btn" id="wayback-site">Deschide pe web.archive.org ↗</button></div>`;
  return r.offline ? '<div class="updated-note">Pagina nu răspunde acum. Citești copia salvată pe acest calculator.</div>' : '';
}

// ---------- ACTUALIZAT: what the newsroom changed ----------

async function loadChanges(r) {
  const found = await invoke('article_changes', { id: r.article.id }).catch(() => null);
  const note = $('#reader-updated');
  if (state.reader !== r || !note || !found) return;
  r.changes = found;
  if (note.hidden && found.body) note.innerHTML = `<span class="updated-pill">ACTUALIZAT</span> Textul a fost modificat (văzut la ${esc(stamp(found.body.at))})`;
  note.hidden = false;
  note.insertAdjacentHTML('beforeend', '<button class="btn" id="changes-open">Vezi ce s-a schimbat</button>');
}

const TAGS = { removed: 'del', added: 'ins' };
const diffText = (segments) => segments.map((s) => (TAGS[s.kind] ? `<${TAGS[s.kind]}>${esc(s.text)}</${TAGS[s.kind]}>` : esc(s.text))).join('');

function openChanges() {
  const { changes: c, article } = state.reader;
  const at = c.headlineAt ? ` <small>${esc(stamp(c.headlineAt))}</small>` : '';
  const text = c.body && (c.body.summary
    ? `<h3>Text <small>${esc(stamp(c.body.at))}</small></h3><p class="notice">${esc(c.body.summary)}</p>
      <label class="toggle"><input type="checkbox" id="changes-all">Arată paragrafele nemodificate</label>
      <div class="changes" id="changes-text">${c.body.paragraphs.map((p) => `<p class="${p.kind}">${diffText(p.segments)}</p>`).join('')}</div>`
    : `<h3>Text anterior <small>${esc(stamp(c.body.at))}</small></h3><p class="notice">Versiunea curentă a textului nu mai este în cache; iată textul de dinainte de modificare.</p>${c.body.paragraphs.map((p) => `<p>${esc(p.segments.map((s) => s.text).join(''))}</p>`).join('')}`);
  openPanel(`<h2>ACTUALIZAT</h2><p class="notice">${esc(SOURCES[article.source]?.name)} · modificările făcute de redacție după publicare · <del>text eliminat</del> <ins>text adăugat</ins></p>
    ${c.title ? `<h3>Titlu${at}</h3><p>${diffText(c.title)}</p>` : ''}${c.summary ? `<h3>Rezumat${at}</h3><p>${diffText(c.summary)}</p>` : ''}
    ${text || '<p class="notice">Doar titlul sau rezumatul au fost modificate. Textul articolului nu are o versiune anterioară salvată.</p>'}`);
}

// ---------- Wiring ----------

function bindExtras() {
  // While picking, a click on an article ticks it and opens nothing.
  document.addEventListener('click', (e) => {
    const item = picking.on && e.target.closest('#page [data-id]');
    if (!item) return;
    e.preventDefault();
    e.stopPropagation();
    pick(item.dataset.id);
  }, true);
  document.addEventListener('click', (e) => {
    if (e.target.closest('#sheet [data-author]')) { $('#sheet').close(); return; }
    const t = e.target.closest('button');
    if (!t) return;
    const d = t.dataset;
    if (d.review) exportReview(d.review);
    else if (d.stats) openStats(Number(d.stats));
    else if (d.restore) restoreBackup(d.restore);
    else switch (t.id) {
      case 'pick-done': togglePicking(); break;
      case 'pick-all': pickAll(); break;
      case 'stats-open': openStats(); break;
      case 'health-check': checkSources(); break;
      case 'sync-choose': steerSync('sync_choose_folder'); break;
      case 'sync-off': steerSync('sync_disconnect'); break;
      case 'sync-now': steerSync('sync_now'); break;
      case 'sync-reveal': steerSync('sync_reveal'); break;
      case 'shortcuts-open': openShortcuts(); break;
      case 'backup-export': exportBackup(); break;
      case 'backup-import': importBackup(); break;
      case 'nav-open-link': openLinkSheet(); break;
      case 'link-paste': pasteLink(); break;
      case 'wayback-find': findArchived(); break;
      case 'wayback-read': readArchived(); break;
      case 'wayback-site': openExternal((state.reader.archived ?? state.reader.wayback.snapshot).url); break;
      case 'changes-open': openChanges(); break;
      default: break;
    }
  });
  document.addEventListener('change', (e) => {
    if (e.target.id === 'changes-all') $('#changes-text').classList.toggle('all', e.target.checked);
    else if (e.target.id === 'sync-auto') steerSync('sync_set_automatic', { on: e.target.checked });
  });
}
