// "Salvează ca" and "Alege fișierul" in NewsRO's own window: the one from Windows writes in the
// registry every time it opens. Rust lists the folders and decides what a typed name means.
'use strict';

const files = { shown: null, folder: null, replace: null };

function filesWindow() {
  let box = $('#file-window');
  if (box) return box;
  box = document.createElement('dialog');
  box.id = 'file-window';
  box.className = 'sheet wide files';
  box.innerHTML = `<h2 id="file-title"></h2>
    <div class="pills" id="file-places"></div>
    <div class="file-path"><button class="btn" id="file-up" title="Folderul de deasupra" aria-label="Folderul de deasupra">↑</button><span id="file-folder"></span><button class="btn" id="file-new">Folder nou</button></div>
    <div class="file-list" id="file-list" tabindex="-1"></div>
    <label><span>Nume</span><input class="field" id="file-name" type="text" spellcheck="false" autocomplete="off"></label>
    <p class="notice warn" id="file-note" role="status"></p>
    <div class="sheet-actions"><button class="btn" id="file-cancel">Renunță</button><button class="btn primary" id="file-ok"></button></div>`;
  document.body.append(box);
  box.addEventListener('cancel', () => invoke('files_cancel'));
  box.addEventListener('keydown', (e) => {
    // The shortcuts of the page behind must not run.
    e.stopPropagation();
    if (e.key !== 'Enter' || e.target.tagName !== 'INPUT') return;
    e.preventDefault();
    if (e.target.id === 'file-name') chooseFile(); else newFolder(e.target.value);
  });
  box.addEventListener('input', () => fileNote(''));
  box.addEventListener('click', (e) => {
    const t = e.target.closest('button');
    if (!t) return;
    e.stopPropagation();
    if (t.dataset.folder) openFolder(t.dataset.folder);
    else if (t.dataset.file) { $('#file-name').value = t.dataset.file; fileNote(''); if (files.shown.mode === 'open') chooseFile(); }
    else if (t.id === 'file-up') openFolder(files.folder.parent);
    else if (t.id === 'file-new') {
      if (!$('#file-new-name')) $('#file-list').insertAdjacentHTML('afterbegin', '<input class="field" id="file-new-name" type="text" placeholder="Numele folderului nou, apoi Enter" aria-label="Numele folderului nou" spellcheck="false" autocomplete="off">');
      $('#file-list').scrollTop = 0;
      $('#file-new-name').focus();
    } else if (t.id === 'file-ok') chooseFile();
    else if (t.id === 'file-cancel') { invoke('files_cancel'); box.close(); }
  });
  return box;
}

function fileNote(text, replace = null) {
  files.replace = replace;
  $('#file-note').textContent = text;
  $('#file-ok').textContent = replace ? 'Înlocuiește' : { save: 'Salvează', open: 'Deschide', folder: 'Alege acest folder' }[files.shown.mode];
}

function showFolder(folder) {
  files.folder = folder;
  const row = (kind, icon, e) => `<button class="file-row" data-${kind}="${esc(kind === 'file' ? e.name : e.path)}"><span aria-hidden="true">${icon}</span>${esc(e.name)}</button>`;
  $('#file-places').innerHTML = folder.places.map((p) => `<button class="pill ${p.path === folder.path ? 'active' : ''}" data-folder="${esc(p.path)}">${esc(p.name)}</button>`).join('');
  $('#file-folder').textContent = folder.path;
  $('#file-up').disabled = !folder.parent;
  $('#file-list').innerHTML = folder.folders.map((e) => row('folder', '📁', e)).join('') + folder.files.map((e) => row('file', '📄', e)).join('')
    || `<p class="notice">${files.shown.mode === 'open' ? 'Niciun fișier potrivit aici.' : 'Folderul este gol.'}</p>`;
  $('#file-list').scrollTop = 0;
  fileNote(folder.more ? 'Folderul are prea multe fișiere ca să fie arătate toate. Scrie numele.' : '');
}

async function openFolder(folder) {
  try { showFolder(await invoke('files_list', { folder })); } catch (e) { fileNote(String(e)); }
}

async function newFolder(name) {
  try {
    await openFolder(await invoke('files_new_folder', { folder: files.folder.path, name }));
    $('#file-name').focus();
  } catch (e) { fileNote(String(e)); }
}

async function chooseFile() {
  const name = $('#file-name').value;
  try {
    const answer = await invoke('files_choose', { folder: files.folder.path, name, replace: files.replace === name });
    if (answer === 'done') filesWindow().close();
    else if (answer === 'exists') fileNote('Există deja un fișier cu acest nume.', name);
    else { if (files.shown.mode !== 'save') $('#file-name').value = ''; await openFolder(answer.folder); }
  } catch (e) { fileNote(String(e)); }
}

listen('file-window', ({ payload }) => {
  const box = filesWindow();
  files.shown = payload;
  $('#file-title').textContent = { save: `Salvează ca ${payload.kind}`, open: `Alege fișierul ${payload.kind}`, folder: 'Alege folderul' }[payload.mode];
  $('label span', box).textContent = payload.mode === 'folder' ? 'Cale' : 'Nume';
  $('#file-name').placeholder = payload.mode === 'folder' ? 'Poți lipi aici calea unui folder' : '';
  $('#file-new').hidden = payload.mode === 'open';
  const name = $('#file-name');
  name.value = payload.name;
  if (!box.open) box.showModal();
  showFolder(payload.folder);
  name.focus();
  const dot = payload.name.lastIndexOf('.');
  name.setSelectionRange(0, dot > 0 ? dot : payload.name.length);
});
