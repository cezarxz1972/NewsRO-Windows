// "Breaking acum", "Subiectele zilei", "Cine a dat primul", "Citate", "Cronologie" and „Dosar: [Nume]".
// Loaded BEFORE app.js, like views.js: everything here runs only after app.js defined its helpers.
'use strict';

const editorial = {
  /** Article ids of the "Breaking acum" stories closed in this session. */
  dismissed: new Set(),
  topic: null,
  /** Articles shown in a sheet or under the open article: they stay openable when the page behind is redrawn. */
  known: new Map(),
};

/** "1 articol", "14 articole", "20 de articole". */
const counted = (n, one, many) => (n === 1 ? `1 ${one}` : n && (n % 100 === 0 || n % 100 >= 20) ? `${n} de ${many}` : `${n} ${many}`);
function keep(a, story = null) {
  editorial.known.delete(a.id);
  editorial.known.set(a.id, { article: a, story });
  // More than any panel shows: the ones seen first leave.
  if (editorial.known.size > 1000) editorial.known.delete(editorial.known.keys().next().value);
}
const storyOf = (id) => (state.feed?.stories ?? []).find((s) => s.lead.id === id || s.related.some((a) => a.id === id)) ?? null;
const wideButton = (id, label) => `<button class="btn" id="${id}">${label}</button>`;

// ---------- Breaking acum + Subiectele zilei ----------

function trendsHtml() {
  const spikes = (state.feed?.spikes ?? []).filter((s) => !s.articleIds.some((id) => editorial.dismissed.has(id)));
  const topics = state.feed?.topics ?? [];
  const chosen = editorial.topic;
  const banner = spikes.map((s) => {
    remember(s.lead, storyOf(s.lead.id));
    const minutes = Math.max(1, Math.round((s.windowEnd - s.windowStart) / 60000));
    return `<section class="breaking" aria-label="Breaking acum"><div class="breaking-text">
      <p class="breaking-head"><strong>⚡ Breaking acum</strong> · ${counted(s.sources.length, 'redacție', 'redacții')} în ${minutes} min · ultima la ${timeFmt.format(s.latestUpdate)}</p>
      <h3>${esc(s.lead.title)}</h3>
      <p class="breaking-head"><span class="stack">${s.sources.map(mark).join('')}</span> prima la ${timeFmt.format(s.windowStart)}</p></div>
      <button class="btn primary" data-id="${esc(s.lead.id)}">Citește</button>
      ${s.other ? `<button class="btn" data-compare="${esc(s.lead.id)}">Compară</button>` : ''}
      <button class="icon-btn text" data-dismiss="${esc(s.lead.id)}" title="Ascunde pentru această sesiune" aria-label="Închide">✕</button></section>`;
  }).join('');
  const pills = [...topics, ...(chosen && !topics.some((t) => t.key === chosen.key) ? [chosen] : [])].map((t) =>
    `<button class="pill ${chosen?.key === t.key ? 'active' : ''}" data-topic="${esc(t.key)}" title="${esc(t.display)}: ${counted(t.articleIds.length, 'articol', 'articole')} de la ${counted(t.outletCount, 'redacție', 'redacții')}, în ultimele 24 de ore">${esc(t.display)}</button>`).join('');
  return banner + (pills ? `<div class="pills topics"><strong>Subiectele zilei:</strong>${pills}</div>` : '');
}

/** Astăzi filtered to one topic. */
function topicHtml() {
  // A refresh may have found more articles of the same topic.
  const t = editorial.topic = (state.feed.topics ?? []).find((x) => x.key === editorial.topic.key) ?? editorial.topic;
  const ids = new Set(t.articleIds);
  const stories = visibleStories().filter((s) => [s.lead, ...s.related].some((a) => ids.has(a.id)));
  dossierButton(t.display, '#topic-dossier');
  return `<h2 class="section-title">${esc(t.display)} <small>${counted(t.articleIds.length, 'articol', 'articole')} · ${counted(t.outletCount, 'redacție', 'redacții')} · ultimele 24 de ore</small>
    <span class="title-actions"><span id="topic-dossier"></span><button class="btn" id="topic-clear">✕ Toate știrile</button></span></h2>
    ${stories.length ? `<div class="grid">${stories.map((s) => card(s.lead, s)).join('')}</div>`
    : '<div class="empty"><strong>Niciun articol vizibil</strong>Articolele acestui subiect sunt ascunse de filtre.</div>'}`;
}

/** „Dosar: …" for a topic or a search: appears only when the archive has one. */
async function dossierButton(text, where) {
  const found = await invoke('find_dossier', { text }).catch(() => null);
  const box = $(where);
  if (found?.norm && box) box.innerHTML = `<button class="btn" data-dossier="${esc(found.norm)}" title="Tot ce există în arhiva locală despre ${esc(found.display)}">Dosar: ${esc(found.display)}</button>`;
}

// ---------- Wide sheet ----------

function openPanel(html, actions = '') {
  const sheet = $('#sheet');
  sheet.classList.add('wide');
  sheet.innerHTML = `${html}<div class="sheet-actions">${actions}<button class="btn primary" id="panel-close">Gata</button></div>`;
  if (!sheet.open) sheet.showModal();
  sheet.scrollTop = 0;
}

// ---------- „Cine a dat primul & ce unghi are" ----------

function comparisonHtml(c, currentId) {
  return `<header><div><h3>Cine a dat primul &amp; ce unghi are</h3><p>${esc(c.summary)}</p></div><span class="header-actions">${currentId && splitChoices().length ? '<button class="btn" id="split-open">Compară alături</button>' : ''}<button class="btn" id="compare-copy">Copiază comparația (MD)</button></span></header>
    ${c.rows.map((r) => {
      const a = r.article;
      const facts = [r.wordText, r.quoteText].filter(Boolean).join(' · ');
      return `<button class="coverage-item ${a.id === currentId ? 'current' : ''}" data-id="${esc(a.id)}">${mark(a.source)}<div>
        <div class="m"><strong>${esc(SOURCES[a.source]?.name)}</strong>${r.isFirst ? '<span class="tag first">Primul</span>' : r.lagText ? `<span title="După prima redacție">${esc(r.lagText)}</span>` : ''}<span class="at">${esc(r.timeText)}</span></div>
        <div class="t">${esc(a.title)}</div>
        <div class="m">${[r.author ? esc(r.author) : '', facts].filter(Boolean).join(' · ')}${r.badge ? `<span class="tag ${r.badge.toLowerCase()}" title="${esc(r.badgeReason)}">${r.badge}</span>` : ''}</div></div></button>`;
    }).join('')}`;
}

/** What is known shows at once; the texts not read yet are fetched only once the list is on screen. */
async function fillComparison(box, story, currentId = null) {
  const articles = [story.lead, ...story.related];
  articles.forEach((a) => keep(a, story));
  const show = async (load) => {
    const c = await invoke('compare_story', { articles, load });
    if (!box.isConnected || !c?.rows) return;
    box.innerHTML = comparisonHtml(c, currentId);
    box.markdown = c.markdown;
  };
  try {
    await show(false);
    if (!box.isConnected) return;
    const seen = new IntersectionObserver((entries) => {
      if (!entries.some((e) => e.isIntersecting)) return;
      seen.disconnect();
      show(true).catch(() => {});
    });
    seen.observe(box);
  } catch (e) { toast(String(e)); }
}

function openComparison(id) {
  const story = state.lookup.get(id)?.story ?? storyOf(id);
  if (!story) return;
  openPanel('<section class="coverage-list" id="compare"></section>');
  fillComparison($('#sheet #compare'), story);
}

// ---------- Under the open article ----------

function readerExtras() {
  const r = state.reader;
  const box = $('#reader-body #compare');
  if (box) fillComparison(box, r.story, r.article.id);
  if (!r.content) return;
  if (!r.content.error && !r.archived) loadChanges(r);
  invoke('article_dossiers', { article: r.article }).then((names) => {
    const strip = $('#reader-names');
    if (state.reader !== r || !strip || !names?.length) return;
    strip.innerHTML = `<h3>Persoane &amp; Instituții</h3><div class="pills">${names.map((e) =>
      `<button class="pill" data-dossier="${esc(e.norm)}" title="Deschide dosarul: ${esc(e.display)}">${esc(e.display)}</button>`).join('')}</div>`;
  }).catch(() => {});
  invoke('article_quotes', { article: r.archived ? { ...r.article, url: r.archived.url } : r.article }).then((found) => {
    const button = $('#reader-quotes');
    if (state.reader !== r || !button || !found?.quotes?.length) return;
    r.quotes = found;
    button.textContent = `Citate (${found.quotes.length})`;
    button.hidden = false;
  }).catch(() => {});
}

function openQuotes() {
  const { quotes } = state.reader.quotes;
  openPanel(`<h2>Citate</h2>${quotes.map((q, i) => `<div class="said"><p>„${esc(q.text)}”</p><div class="m">${esc(q.speaker ?? '')}<button class="btn" data-quote="${i}">Copiază</button></div></div>`).join('')}`,
    wideButton('quotes-copy', 'Copiază toate (Markdown)'));
}

// ---------- Cronologie ----------

const line = { data: null, oldest: false, query: null };

function timelineHtml() {
  const { data, oldest } = line;
  if (!data) return '<div class="skeleton sk-line"></div>'.repeat(5);
  if (!data.days?.length) return '<div class="empty"><strong>Niciun articol în arhiva locală</strong>Subiectul nu apare încă în alte zile salvate local.</div>';
  const turned = (list) => (oldest ? [...list].reverse() : list);
  const item = (a, i, cluster) => {
    keep(a, storyOf(a.id));
    const first = i === 0 && new Set(cluster.map((x) => x.source)).size > 1;
    return `<button class="line-item" data-id="${esc(a.id)}"><span class="${i ? '' : 'lead'}">${hasTime(a) ? timeFmt.format(a.publishedAt) : '—'}</span><div>
      <div class="m">${mark(a.source)}<strong>${esc(SOURCES[a.source]?.name)}</strong>${a.author ? ` · ${esc(a.author)}` : ''}${first ? '<span class="tag first">Primul</span>' : ''}</div>
      <div class="t">${esc(a.title)}</div>${!i && a.summary ? `<p class="summary">${esc(a.summary)}</p>` : ''}</div></button>`;
  };
  return `<div class="line-head"><span>${counted(data.days.length, 'zi', 'zile')} · ${counted(data.count, 'articol', 'articole')}</span>
    <div class="pills"><button class="pill ${oldest ? '' : 'active'}" data-order="new">Cele mai noi întâi</button><button class="pill ${oldest ? 'active' : ''}" data-order="old">Cele mai vechi întâi</button></div></div>
    ${turned(data.days).map((d) => `<section class="line-day"><h3>${esc(d.title)} <small>${counted(d.count, 'articol', 'articole')}</small></h3>
      ${turned(d.clusters).map((c) => `<div class="line-story">${c.map(item).join('')}</div>`).join('')}</section>`).join('')}
    ${data.isTruncated ? `<p class="notice">${line.query ? `Se afișează cele mai ${oldest ? 'vechi' : 'recente'} 200 de articole.` : 'Se afișează cele 200 de articole cele mai apropiate în timp de acesta.'}</p>` : ''}`;
}

const drawTimeline = () => { const box = $('#timeline'); if (box) box.innerHTML = timelineHtml(); };

async function loadTimeline(what) {
  line.data = null;
  drawTimeline();
  const token = loadTimeline.token = {};
  const data = await invoke('get_timeline', what).catch((e) => { toast(String(e)); return { days: [] }; });
  if (loadTimeline.token !== token) return;
  line.data = data;
  drawTimeline();
}

function openTimeline(article) {
  line.query = null;
  openPanel(`<h2>Evoluția subiectului</h2><p class="notice">${esc(article.title)}</p><div id="timeline"></div>`);
  loadTimeline({ article });
}

// ---------- „Dosar: [Nume]" ----------

const QUOTES_SHOWN = 5;

async function openDossier(norm) {
  const d = await invoke('get_dossier', { norm }).catch((e) => { toast(String(e)); return null; });
  if (!d?.entity) { toast('Numele nu mai apare în arhiva locală.'); return; }
  editorial.dossier = d;
  const most = Math.max(...d.outlets.map((o) => o.count));
  d.articles.forEach((a) => keep(a, storyOf(a.id)));
  const said = d.quotes.map((q, i) => `<button class="said" data-id="${esc(q.article.id)}" ${i >= QUOTES_SHOWN ? 'hidden' : ''}><p>„${esc(q.quote.text)}”</p>
    <div class="m">${mark(q.article.source)}${esc(SOURCES[q.article.source]?.name)} · ${esc(exactWhen(q.article))}</div></button>`).join('');
  openPanel(`<h2>Dosar: ${esc(d.entity.display)}</h2><p class="notice"><span class="tag first">${esc(d.typeLabel)}</span> ${counted(d.total, 'articol', 'articole')} · ${esc(d.span)}</p>
    ${said ? `<h3>Declarații &amp; Citate atribuite (${d.quotes.length})</h3>${said}` : ''}
    ${d.quotes.length > QUOTES_SHOWN ? `<button class="btn" id="dossier-quotes">Arată toate cele ${counted(d.quotes.length, 'citat', 'citate')}</button>` : ''}
    <h3>Acoperire pe redacții</h3>${d.outlets.map((o) => `<div class="bar">${mark(o.source)}<span>${esc(SOURCES[o.source]?.name)}</span><span class="track"><span style="width:${Math.max(2, (100 * o.count) / most)}%"></span></span><strong>${o.count}</strong></div>`).join('')}
    <h3>Cronologie articole (${d.total})</h3>${d.articles.map((a) => `<button class="line-item flat" data-id="${esc(a.id)}"><span>${esc(exactWhen(a) || 'dată necunoscută')}</span><div class="t">${mark(a.source)} ${esc(a.title)}</div></button>`).join('')}
    ${d.total > d.articles.length ? `<p class="notice">Sunt afișate cele mai noi ${d.articles.length} din ${d.total}.</p>` : ''}`,
  wideButton('dossier-export', 'Exportă dosarul (MD)'));
}

// ---------- Wiring ----------

function bindEditorial() {
  // Before the page's own handler: an article opened from a sheet closes it.
  document.addEventListener('click', (e) => {
    const item = e.target.closest('#sheet [data-id], #reader [data-id]');
    if (!item) return;
    const known = editorial.known.get(item.dataset.id);
    if (known) remember(known.article, known.story);
    if ($('#sheet').open) $('#sheet').close();
  }, true);
  $('#sheet').addEventListener('close', () => {
    // The event comes a moment after closing: another panel may already be open.
    if ($('#sheet').open) return;
    // The panel's rows leave the memory with it.
    if ($('#sheet').classList.contains('wide')) { $('#sheet').innerHTML = ''; $('#sheet').classList.remove('wide'); }
  });
  document.addEventListener('click', (e) => {
    const t = e.target.closest('button');
    if (!t) return;
    const d = t.dataset;
    if (d.dismiss) {
      const spike = state.feed.spikes.find((s) => s.lead.id === d.dismiss);
      spike?.articleIds.forEach((id) => editorial.dismissed.add(id));
      render();
    } else if (d.topic) {
      editorial.topic = editorial.topic?.key === d.topic ? null : state.feed.topics.find((x) => x.key === d.topic) ?? null;
      render();
    } else if (d.compare) openComparison(d.compare);
    else if (d.dossier) openDossier(d.dossier);
    else if (d.order) {
      line.oldest = d.order === 'old';
      // A search with more stories than fit begins at its other end.
      if (line.query && line.data?.isTruncated) showSearchTimeline(); else drawTimeline();
    }
    else if (d.quote) copyText(state.reader?.quotes?.quotes[d.quote].citation ?? '', 'Citatul a fost copiat');
    else switch (t.id) {
      case 'topic-clear': editorial.topic = null; render(); break;
      case 'panel-close': $('#sheet').close(); break;
      case 'compare-copy': copyText(t.closest('.coverage-list').markdown, 'Comparația a fost copiată'); break;
      case 'reader-topic': openTimeline(state.reader.article); break;
      case 'reader-quotes': openQuotes(); break;
      case 'quotes-copy': copyText(state.reader?.quotes?.markdown ?? '', 'Citatele au fost copiate (Markdown)'); break;
      case 'dossier-quotes': $$('#sheet .said').forEach((el) => { el.hidden = false; }); t.remove(); break;
      case 'dossier-export':
        invoke('save_markdown', { name: `Dosar ${editorial.dossier.entity.display}`, content: editorial.dossier.markdown })
          .then((path) => path && toast(`Exportat: ${path}`)).catch((err) => toast(String(err)));
        break;
      default: break;
    }
  });
}
