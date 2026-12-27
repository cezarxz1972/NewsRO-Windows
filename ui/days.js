// Briefing and Ediție pe dată: one day of the archives, from any outlets. Rust reads the day and
// sends what it found so far (`day` events, numbered by the page); this file draws it and keeps
// what the person chose. Also the parts of the Știrile ProTV site: their filter and their tag.
// Loaded BEFORE app.js, like views.js.
'use strict';

const FIRST_DAY = '2008-01-01';
const FIRST_YEAR = Number(FIRST_DAY.slice(0, 4));
const PERIODS = [['morning', 'Dimineața'], ['evening', 'Seara'], ['allDay', 'Toată ziua']];
const EDITION_DAYS = [['Ieri', 1, 0], ['Acum o săptămână', 7, 0], ['Acum un an', 0, 1], ['Acum 10 ani', 0, 10]];
const hourFmt = new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/Bucharest', hour: '2-digit', hourCycle: 'h23' });
const monthLong = new Intl.DateTimeFormat('ro-RO', { month: 'long', timeZone: 'UTC' });
const currentPeriod = () => (Number(hourFmt.format(Date.now())) < 13 ? 'morning' : 'evening');
const shiftDay = (iso, days) => {
  const [y, m, d] = iso.split('-').map(Number);
  return new Date(Date.UTC(y, m - 1, d + days)).toISOString().slice(0, 10);
};
/** The same day in another year; 28 February for a 29th that year does not have. */
const inYear = (iso, year) => {
  const [, m, d] = iso.split('-').map(Number);
  return new Date(Date.UTC(year, m - 1, Math.min(d, new Date(Date.UTC(year, m, 0)).getUTCDate()))).toISOString().slice(0, 10);
};
const clampDay = (day) => [FIRST_DAY, day, isoDay(Date.now())].sort()[1];
const names = (sources) => sources.map((s) => SOURCES[s]?.name ?? s).join(', ');

// ---------- Parts of the Știrile ProTV site ----------

/** Sections, shows and older corners of the site, as Rust knows them. */
const parts = { all: [], byPath: new Map() };

async function loadParts() {
  parts.all = await invoke('protv_parts').catch(() => null) ?? [];
  parts.byPath = new Map(parts.all.flatMap((p) => p.pathPrefixes.map((path) => [path, p])).reverse());
}

/** The part a story was published in: the longest address that fits. None for the site's front row. */
function partOf(a) {
  if (a.source !== 'protv' || !parts.all.length) return null;
  let url;
  try { url = new URL(a.url); } catch { return null; }
  const steps = url.pathname.toLowerCase().split('/').filter(Boolean);
  if (steps.at(-1)?.endsWith('.html')) steps.pop();
  for (; steps.length; steps.pop()) {
    const found = parts.byPath.get(`/${steps.join('/')}`);
    if (found) return found;
  }
  return parts.all.find((p) => p.hosts.includes(url.hostname)) ?? null;
}

const isInParts = (a, ids) => {
  const part = partOf(a);
  return !!part && [part.id, ...part.within].some((id) => ids.has(id));
};

/** "· Inspectorul PRO"; everyday news sections carry no tag. */
const partTag = (a) => {
  const part = partOf(a);
  return part && part.category !== 'news' ? `<span class="part-tag">· ${esc(part.displayName)}</span>` : '';
};

/** The story led by an article of the chosen parts, other outlets as its coverage; null when none of them wrote about it. */
function focusOnParts(story, ids) {
  if (!ids.size) return story;
  const all = [story.lead, ...story.related];
  const lead = all.find((a) => isInParts(a, ids));
  return lead ? { ...story, lead, related: all.filter((a) => a !== lead) } : null;
}

const partsTitle = (ids) => {
  const chosen = parts.all.filter((p) => ids.has(p.id)).map((p) => p.displayName);
  return !chosen.length ? 'Tot site-ul' : chosen.length > 2 ? `${chosen.length} microsite-uri` : chosen.join(', ');
};

/** Beside the outlets while Știrile ProTV is one of them. `scope`: the page that owns the choice. */
const partsButton = (scope, sources, ids) => (sources.has('protv') && parts.all.length
  ? `<button class="pill ${ids.size ? 'active' : ''}" data-parts="${scope}" aria-haspopup="menu" title="Alege emisiuni, secțiuni sau microsite-uri Știrile ProTV">${esc(partsTitle(ids))} ▾</button>` : '');

/** `countsNow`: gives the stories of each part, once the day is known. `group`: the heading opened. */
function openPartsMenu(anchor, ids, countsNow, onChange, group = null) {
  const counts = countsNow();
  const again = (at) => { const place = $(`[data-parts="${anchor.dataset.parts}"]`) ?? anchor; hideMenu(); openPartsMenu(place, ids, countsNow, onChange, at); };
  const item = (p) => ({ label: counts?.[p.id] ? `${p.displayName} (${counts[p.id]})` : p.displayName, checked: ids.has(p.id), stay: true, run: () => {
    if (!ids.delete(p.id)) ids.add(p.id);
    onChange();
    again(group);
  } });
  const groups = [...new Set(parts.all.map((p) => p.group))];
  const present = parts.all.filter((p) => counts?.[p.id]).sort((a, b) => counts[b.id] - counts[a.id]).slice(0, 10);
  openMenuUnder(anchor, group
    ? [{ label: `‹ ${group}`, stay: true, run: () => again(null) }, '-', ...parts.all.filter((p) => p.group === group).map(item)]
    : [{ label: 'Tot site-ul', checked: !ids.size, run: () => { ids.clear(); onChange(); } },
      ...(present.length ? ['-', { label: 'În această zi', disabled: true }, ...present.map(item)] : []), '-',
      ...groups.map((g) => ({ label: g, hint: '›', stay: true, run: () => again(g) }))]);
}

// ---------- Reading a day ----------

let lastReading = 0;
const readings = new Map();
const isFailure = (status) => ['failed', 'partial', 'stopped', 'refused'].includes(status?.state);
/** Outlets to ask again: those that did not answer, or not to the end. */
const unfinished = (p) => p.data?.briefing?.silent ?? Object.keys(p.data?.statuses ?? {}).filter((s) => isFailure(p.data.statuses[s]));
/** Those of them that "Oprește" ended: only "Reîncearcă" asks them again. */
const stoppedIn = (p) => p.data?.briefing?.stopped ?? Object.keys(p.data?.statuses ?? {}).filter((s) => p.data.statuses[s].state === 'stopped');

function stopReading(p) {
  if (!p.reading) return;
  invoke('day_stop', { token: p.reading }).catch(() => {});
}

/**
 * Asks Rust for a day. `p` holds what is on screen: every step replaces `p.data`, and only the
 * answer to the last question is shown. `draw`: draws the page, when it is the one on screen.
 */
async function readDay(p, command, args, draw) {
  stopReading(p);
  const token = p.reading = ++lastReading;
  const show = (found) => {
    if (p.reading !== token) return;
    Object.assign(p, { error: null }, found);
    draw();
  };
  let waiting = null;
  // While the page is scrolled only the newest step waits to be drawn.
  readings.set(token, (data) => {
    const isFirst = !waiting;
    waiting = data;
    if (isFirst) atRest(() => { const newest = waiting; waiting = null; if (readings.has(token)) show({ data: newest }); });
  });
  let found;
  try { found = { data: await invoke(command, { token, ...args }) }; } catch (e) { found = { error: String(e) }; }
  readings.delete(token);
  if (p.reading !== token) return;
  show(found);
  p.reading = null;
  // The computer went to sleep in the meantime: the day goes on where it was left.
  p.mustGoOn = !!found.data?.isInterrupted;
  if (!p.mustGoOn) p.stopped = stoppedIn(p);
  if (p.mustRetry) retryMissing(p);
}

const onDay = ({ token, data }) => readings.get(token)?.(data);

/** What is asked of Rust about a day already on screen. */
const again = (p, fresh) => ({ fresh, stopped: p.stopped ?? [] });

function askMissing(p) {
  p.mustGoOn = p.mustRetry = false;
  const missing = unfinished(p).filter((s) => !p.stopped?.includes(s));
  if (missing.length) p.ask(missing);
}

/** "Reîncearcă" and F5: also what was stopped. */
function askFresh(p, sources) {
  p.stopped = [];
  p.ask(sources);
}

/** Online again: outlets that did not answer are asked once more, after the day is read if it still is. */
function retryMissing(p) {
  p.mustRetry = !!p.reading || !!p.mustGoOn;
  // Today's Briefing is made of the feed, which is read again on its own.
  if (!p.mustRetry && !(p === state.briefing && briefingDay() === isoDay(Date.now()))) askMissing(p);
}

const dayPages = () => [state.briefing, state.edition, search.day];
/** The computer is awake again. */
const goOnReading = () => dayPages().filter((p) => p.mustGoOn).forEach(askMissing);

/** What was read no longer answers the question: the answer still on its way is dropped too. */
function forget(p) {
  stopReading(p);
  clearTimeout(p.timer);
  Object.assign(p, { reading: null, data: null, error: null, isAsked: false, mustGoOn: false, mustRetry: false, stopped: [] });
}

/** Asks once, a moment later when several outlets are picked in a row. */
function askSoon(p) {
  if (p.isAsked) return;
  p.isAsked = true;
  clearTimeout(p.timer);
  p.timer = setTimeout(() => p.ask([]), p.isPicking ? 450 : 0);
  p.isPicking = false;
}

function pickOutlet(p, source) {
  if (source === 'all') p.sources.clear(); else if (!p.sources.delete(source)) p.sources.add(source);
  if (!p.sources.has('protv')) p.parts.clear();
  forget(p);
  p.isPicking = true;
  render();
}

// ---------- Shared pieces ----------

/** "◀ [day] ▶ [year]" */
const dayPicker = (name, day) => `<span class="day-nav"><button class="btn" id="${name}-prev" title="Ziua anterioară" aria-label="Ziua anterioară" ${day <= FIRST_DAY ? 'disabled' : ''}>◀</button>
  <span class="date-pill"><input type="date" id="${name}-day" value="${day}" min="${FIRST_DAY}" max="${isoDay(Date.now())}" aria-label="Alege ziua"></span>
  <button class="btn" id="${name}-next" title="Ziua următoare" aria-label="Ziua următoare" ${day >= isoDay(Date.now()) ? 'disabled' : ''}>▶</button>
  <select class="select pill-select" id="${name}-year" title="Aceeași zi, în alt an" aria-label="Aceeași zi, în alt an">${yearsSince(FIRST_YEAR).map((y) => `<option ${day.startsWith(y) ? 'selected' : ''}>${y}</option>`).join('')}</select></span>`;

const yearsSince = (first) => {
  const now = Number(isoDay(Date.now()).slice(0, 4));
  return Array.from({ length: now - first + 1 }, (_, i) => now - i);
};

const retryNotice = (text) => `<p class="notice">${esc(text)} <button class="btn" id="page-retry">Reîncearcă</button></p>`;

/** "Arhivă Știrile ProTV · 14 mai 2012 · pagina 10118 · 18 articole găsite", with "Oprește". */
const progressStrip = (text) => `<div class="scan"><span class="spinner small"></span><span role="status">${esc(text)}</span><button class="btn" id="day-stop" title="Rezultatele găsite până acum rămân">Oprește</button></div>`;

/** Fixed places, so a day that is still being read never takes the date field from under the keyboard. */
function dayPage(when, which, status, body) {
  if (!$('#day-body')) $('#page').innerHTML = '<div class="search-head" id="day-when"></div><div id="day-which"></div><div id="day-status"></div><div id="day-body"></div>';
  fill('#day-when', when);
  fill('#day-which', which);
  fill('#day-status', status);
  fill('#day-body', body);
}

// ---------- Briefing ----------

const briefingDay = () => state.briefing.day ?? isoDay(Date.now());

function askBriefing(fresh) {
  const b = state.briefing;
  const question = { day: b.day, period: b.period, sources: [...b.sources], subsites: [...b.parts], again: again(b, fresh) };
  return readDay(b, 'get_briefing', { question }, () => { if (state.view === 'briefing') render(); });
}

function setBriefing(change) {
  const today = isoDay(Date.now()), wasToday = briefingDay() === today;
  Object.assign(state.briefing, change);
  // "Seara" is about now: another day opens whole, and today comes back at this hour.
  if (wasToday !== (briefingDay() === today)) state.briefing.period = wasToday ? 'allDay' : currentPeriod();
  forget(state.briefing);
  if (state.view === 'briefing') render();
}

function renderBriefing() {
  const b = state.briefing;
  b.period ??= currentPeriod();
  const found = b.data?.briefing;
  setTitle('Briefing', found ? [found.dateTitle, found.periodLabel, found.scope].filter(Boolean).join(' · ') : '', true);
  let status = '', body = '';
  if (b.error) status = retryNotice(b.error);
  else if (!found) { body = '<div class="skeleton sk-line"></div>'.repeat(8); askSoon(b); }
  else {
    if (found.isLoading) status = progressStrip(found.progress ?? 'Se citesc arhivele zilei…');
    else if (found.silent.length) status = retryNotice(`${found.silent.length === 1 ? 'Nu a răspuns până la capăt' : 'Nu au răspuns până la capăt'}: ${names(found.silent)}.`);
    body = briefingHtml(found);
  }
  dayPage(`${dayPicker('brief', briefingDay())}<div class="pills">${PERIODS.map(([k, label]) => pill(`data-period="${k}"`, b.period === k, label)).join('')}</div>`,
    outletChips('bsrc', b.sources, null, undefined, undefined, partsButton('briefing', b.sources, b.parts)), status, body);
}

function briefingHtml(found) {
  if (!found.sections.length) {
    return found.isLoading ? '<div class="skeleton sk-line"></div>'.repeat(8) : '<div class="empty"><strong>Nicio știre în acest interval</strong>Alege altă perioadă, altă zi sau alte surse.</div>';
  }
  return found.sections.map((s) => `<h2 class="section-title">${esc(s.title)}</h2><div class="brief">${s.items.map((it) => {
    remember(it.article);
    return `<button class="brief-item ${state.read.has(it.article.id) ? 'read' : ''}" data-id="${esc(it.article.id)}"><span class="brief-time">${esc(it.time ?? '—')}</span>
      <span><strong>${esc(it.headline)}</strong>${it.summary ? `<span class="brief-sum">${esc(it.summary)}</span>` : ''}
      <span class="brief-src">${it.sources.map(mark).join('')}${it.sourceCount > 1 ? counted(it.sourceCount, 'sursă', 'surse') : esc(SOURCES[it.sources[0]]?.name ?? '')}${partTag(it.article)}</span></span></button>`;
  }).join('')}</div>`).join('');
}

// ---------- Ediție pe dată ----------

const firstShown = 120;

function askEdition(fresh) {
  const e = state.edition;
  resetHydration();
  return readDay(e, 'date_archive', { query: e.day, sources: [...e.sources], again: again(e, fresh) }, () => {
    const all = (e.data?.stories ?? []).flatMap((s) => [s.lead, ...s.related]);
    const draw = () => { if (state.view === 'date') render(); };
    draw();
    refreshSoft(all).then((isNew) => { if (isNew && Object.values(state.filters).some(Boolean)) draw(); });
  });
}

function setEdition(day) {
  state.edition.day = clampDay(day);
  state.edition.shown = firstShown;
  forget(state.edition);
  if (state.view === 'date') render();
}

/** The day's articles, or those of the chosen parts of the Știrile ProTV site. */
const editionArticles = () => (state.edition.data?.articles ?? []).filter((a) => !a.isNoise && (!state.edition.parts.size || isInParts(a, state.edition.parts)));

/** What outlets still say about a day that was read. */
function dayNotes(statuses) {
  const of = (state) => Object.keys(statuses).filter((s) => statuses[s].state === state);
  const failed = of('failed'), partial = [...of('partial'), ...of('stopped')];
  const said = [
    failed.length ? `${failed.length === 1 ? 'Nu a răspuns' : 'Nu au răspuns'}: ${names(failed)}.` : '',
    partial.length ? `${partial.length === 1 ? 'Citită doar în parte' : 'Citite doar în parte'}: ${names(partial)}.` : '',
  ].filter(Boolean);
  for (const s of of('refused')) said.push(`${SOURCES[s]?.name}: ${statuses[s].reason}.`);
  const absent = of('unavailable').map((s) => `${SOURCES[s]?.name}: ${statuses[s].reason}`);
  return (said.length ? retryNotice(said.join(' ')) : '') + (absent.length ? `<p class="notice">${esc(absent.join(' · '))}</p>` : '');
}

/** What is read right now, else what stayed unread. */
const dayStatus = (d) => (d.isLoading
  ? progressStrip(d.progress ?? `Se citesc arhivele: ${names(Object.keys(d.statuses).filter((s) => d.statuses[s].state === 'loading'))}`)
  : dayNotes(d.statuses));

function renderEdition() {
  const e = state.edition;
  e.day ??= isoDay(Date.now());
  const d = e.data;
  const [yy, mm, dd] = e.day.split('-').map(Number);
  setTitle(`Știri ${dd} ${cap(monthLong.format(Date.UTC(yy, mm - 1, dd)))} ${yy}`, e.parts.size ? `Știrile ProTV · ${partsTitle(e.parts)}` : '', true);
  const statuses = d?.statuses ?? {};
  const counts = {};
  for (const a of d?.articles ?? []) if (!a.isNoise) counts[a.source] = (counts[a.source] ?? 0) + 1;
  let status = '', body = '';
  if (e.error) status = retryNotice(e.error);
  else if (!d) { body = skeleton(); askSoon(e); }
  else { status = dayStatus(d); body = editionHtml(d); }
  dayPage(`${dayPicker('edition', e.day)}
    <div class="pills">${EDITION_DAYS.map(([label, days, years]) => `<button class="pill" data-edition-shift="${days}" data-years="${years}">${label}</button>`).join('')}</div>`,
  outletChips('esrc', e.sources, d && Object.values(counts).reduce((n, x) => n + x, 0), (s) => (statuses[s] ? counts[s] ?? 0 : null), (s) => isFailure(statuses[s]), partsButton('edition', e.sources, e.parts)) + (d ? filterBar() : ''),
  status, body);
}

function editionHtml(d) {
  const e = state.edition;
  const stories = d.stories.map((s) => focusOnParts(s, e.parts)).filter((s) => s && !s.lead.isNoise && passes(s.lead));
  if (!stories.length) return d.isLoading ? skeleton() : '<div class="empty"><strong>Nicio știre găsită</strong>Încearcă altă zi sau alte surse.</div>';
  const top = stories.slice(0, 7);
  const used = new Set(top);
  let html = `<h2 class="section-title accent">Cele mai importante</h2><div class="top-grid">${card(top[0].lead, top[0], true)}<div class="side">${top.slice(1, 3).map((s) => card(s.lead, s)).join('')}</div></div>`;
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
  return html;
}

// ---------- Controls ----------

/** The day page on screen: a typed day in search is one too. */
const dayOnScreen = () => ({ briefing: state.briefing, date: state.edition, search: search.day }[state.view]);

/** F5: every outlet is asked again. */
function reloadDay() {
  const p = dayOnScreen();
  if (p) askFresh(p, p.sources.size ? [...p.sources] : SOURCE_IDS);
}

function bindDays() {
  document.addEventListener('click', (event) => {
    const t = event.target.closest('button');
    if (!t) return;
    const d = t.dataset, b = state.briefing, e = state.edition;
    if (d.period) setBriefing({ period: d.period });
    else if (d.editionShift) setEdition(shiftDay(inYear(isoDay(Date.now()), Number(isoDay(Date.now()).slice(0, 4)) - Number(d.years)), -Number(d.editionShift)));
    else if (d.bsrc) pickOutlet(b, d.bsrc);
    else if (d.esrc) pickOutlet(e, d.esrc);
    else if (d.parts === 'briefing') openPartsMenu(t, b.parts, () => b.data?.briefing.subsiteCounts, () => setBriefing({}));
    else if (d.parts === 'edition') openPartsMenu(t, e.parts, () => e.data?.subsiteCounts, () => { e.shown = firstShown; render(); });
    else switch (t.id) {
      case 'brief-prev': setBriefing({ day: clampDay(shiftDay(briefingDay(), -1)) }); break;
      case 'brief-next': setBriefing({ day: clampDay(shiftDay(briefingDay(), 1)) }); break;
      case 'edition-prev': setEdition(shiftDay(e.day, -1)); break;
      case 'edition-next': setEdition(shiftDay(e.day, 1)); break;
      case 'edition-more': e.shown += 200; render(); break;
      case 'day-stop': stopReading(dayOnScreen()); break;
      case 'page-retry': { const p = dayOnScreen(); askFresh(p, unfinished(p)); break; }
      default: break;
    }
  });
  document.addEventListener('change', ({ target }) => {
    const { id, value } = target;
    // A year typed digit by digit is a real date long before it is the wanted one.
    if ((id === 'brief-day' || id === 'edition-day') && (!value || !target.validity.valid)) return;
    if (id === 'brief-day') setBriefing({ day: value });
    else if (id === 'edition-day') setEdition(value);
    else if (id === 'brief-year') setBriefing({ day: clampDay(inYear(briefingDay(), Number(value))) });
    else if (id === 'edition-year') setEdition(inYear(state.edition.day, Number(value)));
  });
}
