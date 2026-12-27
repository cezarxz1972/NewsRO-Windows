// What NewsRO gathers little by little: the headlines of all years, and the names in Știrile
// ProTV's stories. Its two boxes in Settings.
// Loaded BEFORE app.js, like views.js: everything here runs only after app.js defined its helpers.
'use strict';

const gatheredState = { data: null, timer: null, sure: '' };
const GATHERED = {
  titles: {
    label: 'Adună titlurile din toți anii',
    remove: 'Șterge arhiva de titluri',
    sure: 'Sigur o ștergi?',
    about: 'Căutarea găsește știrile vechi și fără ea: întreabă direct site-urile. Pornită, adună pe acest calculator titlul, linkul și data știrilor din toți anii, ca să apară imediat. Citește încet și doar cât NewsRO e fereastra din față, iar listele lungi doar la priză.',
  },
  names: {
    label: 'Indexează arhiva Știrile ProTV',
    remove: 'Șterge indexul',
    sure: 'Sigur îl ștergi?',
    about: 'Citește încet, doar la priză și doar cât NewsRO e fereastra din față. Ține numai titlul, linkul și numele din fiecare știre, nu textul. Un an înseamnă vreo 35.000 de pagini, aproape 200 de ore în ritmul acceptat de site.',
  },
};

function gatheredFacts(kind, s) {
  if (kind === 'names') {
    return s.stories ? [`Indexate: ${counted(s.stories, 'știre', 'știri')}, ${mb(s.bytes)}${s.oldest ? `, din ${esc(s.oldest)}` : ''}`] : [];
  }
  const lines = [];
  if (s.stories) lines.push(`Titluri: ${s.stories.toLocaleString('ro-RO')}, ${mb(s.bytes)}`);
  if (s.total) lines.push(`Citit: ${s.done} din ${counted(s.total, 'listă', 'liste')}`);
  if (s.current) lines.push(`Acum: ${esc(s.current)}`);
  return lines;
}

function gatheredBox(kind) {
  const { data } = gatheredState;
  const { label, remove, sure, about } = GATHERED[kind];
  if (!data) return '<div class="skeleton sk-line"></div>';
  const status = data[kind];
  const facts = gatheredFacts(kind, status).map((line) => `<p>${line}</p>`).join('');
  return `<label class="toggle wide"><span>${label}</span><input type="checkbox" data-gather="${kind}" ${data[`${kind}On`] ? 'checked' : ''}></label>
    ${facts ? `<div class="facts" id="gathered-${kind}-facts">${facts}</div>` : ''}<p class="notice">${about}</p>
    ${status.stories ? `<div><button class="btn danger" data-gather-delete="${kind}">${gatheredState.sure === kind ? sure : remove}</button></div>` : ''}`;
}

const gatheredSettings = () => `<h2 class="section-title">Arhivă de titluri</h2><div class="card-flat form" id="gathered-titles">${gatheredBox('titles')}</div>
  <h2 class="section-title">Arhivă după nume</h2><div class="card-flat form" id="gathered-names">${gatheredBox('names')}</div>`;

function showGathered(data) {
  gatheredState.data = data;
  for (const kind of Object.keys(GATHERED)) {
    const box = $(`#gathered-${kind}`);
    const html = gatheredBox(kind);
    // Unchanged, it stays: a box drawn again would take the focus from what is in it.
    if (box && box.dataset.drawn !== html) {
      const had = box.contains(document.activeElement);
      box.innerHTML = html;
      box.dataset.drawn = html;
      if (had) ($('.btn', box) ?? $('input', box)).focus();
    }
  }
}

/** Reads the figures now and every ten seconds while Settings are on screen. */
async function refreshGathered() {
  clearTimeout(gatheredState.timer);
  const data = await invoke('gathered').catch(() => null);
  if (data) showGathered(data);
  clearTimeout(gatheredState.timer);
  if (state.view === 'settings' && state.active) gatheredState.timer = setTimeout(refreshGathered, 10_000);
}

function bindGathered() {
  document.addEventListener('change', (e) => {
    const kind = e.target.dataset.gather;
    if (kind) invoke('set_gathering', { kind, isOn: e.target.checked }).then(showGathered).catch((err) => toast(String(err)));
  });
  document.addEventListener('click', (e) => {
    const kind = e.target.closest('button')?.dataset.gatherDelete;
    if (!kind) return;
    const isSure = gatheredState.sure === kind;
    gatheredState.sure = isSure ? '' : kind;
    if (isSure) invoke('delete_gathered', { kind }).then(showGathered).catch((err) => toast(String(err)));
    else showGathered(gatheredState.data);
  });
}
