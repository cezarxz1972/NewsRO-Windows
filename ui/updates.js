// In-app updates: one check a few seconds after launch (at most once a day) and a block in Setări.
// Nothing is downloaded or installed until the person presses the button. Loaded before views.js.

const updates = { enabled: false, version: '', available: null, busy: '', message: '' };
const UPDATE_CHECK_EVERY = 24 * 3600 * 1000;

function updatesSection() {
  if (!updates.enabled) return '';
  const action = updates.available
    ? `<button class="btn primary" id="update-install" ${updates.busy ? 'disabled' : ''}>Instalează versiunea ${esc(updates.available)}</button>`
    : `<button class="btn" id="update-check" ${updates.busy ? 'disabled' : ''}>Caută actualizări</button>`;
  return `<h2 class="section-title">Actualizări</h2>
    <div class="card-flat form">
      <p class="notice">Versiunea ${esc(updates.version)}. ${esc(updates.busy || updates.message)}</p>
      <div>${action}</div>
    </div>`;
}

function showUpdates(patch) {
  Object.assign(updates, patch);
  if (state.view === 'settings') renderSettings();
}

async function checkForUpdate(byHand) {
  if (byHand) showUpdates({ busy: 'Se caută…', message: '' });
  try {
    const available = await invoke('check_update');
    localStorage.setItem('updateCheckedAt', String(Date.now()));
    showUpdates({ busy: '', available, message: available ? 'Este disponibilă o versiune nouă.' : 'Ai cea mai nouă versiune.' });
    if (available && !byHand) toast(`Versiunea ${available} e disponibilă în Setări`);
  } catch {
    showUpdates({ busy: '', message: byHand ? 'Nu am putut verifica. Încearcă din nou mai târziu.' : '' });
  }
}

async function installUpdate() {
  showUpdates({ busy: 'Se descarcă. Aplicația se va reporni singură.' });
  try {
    await invoke('install_update');
  } catch {
    showUpdates({ busy: '', message: 'Actualizarea nu a reușit. Încearcă din nou mai târziu.' });
  }
}

async function startUpdates(version) {
  updates.enabled = await invoke('updates_enabled').catch(() => false);
  updates.version = version ?? '';
  if (!updates.enabled) return;
  document.addEventListener('click', (e) => {
    if (e.target.closest('#update-check')) checkForUpdate(true);
    else if (e.target.closest('#update-install')) installUpdate();
  });
  const last = Number(localStorage.getItem('updateCheckedAt')) || 0;
  if (Date.now() - last > UPDATE_CHECK_EVERY) setTimeout(() => checkForUpdate(false), 8000);
}
