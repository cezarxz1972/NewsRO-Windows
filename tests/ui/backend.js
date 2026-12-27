// A stand-in for the Rust side: the page runs against it in tests/ui/ui.mjs. Runs in the page,
// before its own scripts. `backend.calls` lists what the page asked; `backend.answers` can be
// replaced by a test.
(() => {
  const HOUR = 3600000;
  const now = Date.now();
  const outlets = ['digi24', 'protv', 'observator', 'agerpres', 'kanald', 'hotnews'];
  const hosts = { digi24: 'www.digi24.ro', protv: 'stirileprotv.ro', observator: 'observatornews.ro', agerpres: 'agerpres.ro', kanald: 'www.stirilekanald.ro', hotnews: 'hotnews.ro' };
  const categories = ['politica', 'economie', 'extern', 'actualitate', 'sport', 'sanatate'];

  const article = (n, source = outlets[n % 6], change = {}) => ({
    id: `https://${hosts[source]}/stire-${n}`, source, title: `Știrea numărul ${n} despre buget, „ape” și <drumuri>`, summary: `Rezumatul știrii ${n}.`,
    url: `https://${hosts[source]}/stire-${n}`, imageUrl: n % 5 === 4 ? null : `https://${hosts[source]}/${n % 7 === 3 ? 'lipsa' : 'poza'}-${n}.jpg`,
    publishedAt: now - n * 0.4 * HOUR, category: categories[n % 6], isNoise: false, author: n % 3 ? `Ana Pop ${n}` : null, video: n % 6 === 1, hasVideo: n % 6 === 1, precision: 'minute', ...change,
  });
  const story = (n, others = 0) => ({ lead: article(n), related: Array.from({ length: others }, (_, i) => article(100 * (i + 1) + n, outlets[(n + i + 1) % 6])), sourceCount: others + 1, score: 100 - n });
  const stories = Array.from({ length: 40 }, (_, n) => story(n, n % 4 === 0 ? 3 : 0));
  const items = stories.map((s) => s.lead);

  const text = (a) => ({
    title: a.title, author: a.author, publishedAt: a.publishedAt, leadImage: a.imageUrl, gallery: [], method: 'site',
    blocks: [{ type: 'paragraph', text: 'Primul paragraf vorbește despre buget.' }, { type: 'heading', text: 'Ce urmează' }, ...Array.from({ length: 12 }, (_, i) => ({ type: 'paragraph', text: `Paragraful ${i + 2} continuă explicația despre buget și despre drumuri, cu destule cuvinte ca textul să treacă de marginea ferestrei.` }))],
    video: a.hasVideo ? { kind: 'hls', url: 'https://media.example/v.m3u8', posterUrl: a.imageUrl, embedUrl: null } : null,
  });

  const part = (id, displayName, category, group, path, within = []) => ({ id, displayName, category, group, within, pathPrefixes: [path], hosts: [], isLegacy: false, isVideoVertical: false });
  const parts = [part('politic', 'Politic', 'news', 'Știri', '/stiri/politic'), part('inspectorul-pro', 'Inspectorul PRO', 'show', 'Emisiuni', '/stiri/inspectorul-pro'),
    part('romania-te-iubesc', 'România, te iubesc!', 'show', 'Emisiuni', '/stiri/romania-te-iubesc'), part('show-buzz', 'Show Buzz', 'lifestyle', 'Magazin', '/show-buzz'), part('horoscop', 'Horoscop', 'lifestyle', 'Magazin', '/show-buzz/horoscop', ['show-buzz'])];
  /** ProTV stories are spread over the site's parts. */
  for (const a of stories.flatMap((s) => [s.lead, ...s.related])) {
    if (a.source !== 'protv') continue;
    const n = Number(a.id.match(/\d+$/)[0]);
    a.url = a.id = `https://stirileprotv.ro${parts[n % 5].pathPrefixes[0]}/stire-${n}.html`;
  }
  const counts = (list) => list.reduce((all, a) => {
    const p = a.source === 'protv' && parts.find((x) => a.url.includes(`${x.pathPrefixes[0]}/stire`));
    if (p) all[p.id] = (all[p.id] ?? 0) + 1;
    return all;
  }, {});

  const briefing = ({ question: { day, period, sources, subsites } }) => ({
    markdown: '# Briefing', isInterrupted: false,
    briefing: { day: day ?? new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/Bucharest' }).format(now), dateTitle: `Ziua ${day}`, period, periodLabel: { morning: 'Dimineața', evening: 'Seara', allDay: 'Toată ziua' }[period], generatedAt: now + backend.calls.length, storyCount: 2, silent: [],
      scope: subsites.map((id) => parts.find((p) => p.id === id).displayName).join(', ') || null, subsiteCounts: { politic: 4, 'inspectorul-pro': 2 }, isLoading: false, progress: null,
      sections: [{ domain: 'politic', title: 'Politic', items: [
        { article: items[0], headline: items[0].title, summary: 'Pe scurt.', publishedAt: items[0].publishedAt, time: '14:05', sources: sources?.length ? sources : ['digi24', 'protv'], sourceCount: sources?.length || 2 },
        { article: items[1], headline: 'O știre veche fără oră', summary: '', publishedAt: items[1].publishedAt, time: null, sources: ['protv'], sourceCount: 1 }] }] },
  });

  const day = ({ query, sources }) => {
    const chosen = sources?.length ? sources : outlets;
    const list = stories.filter((s) => chosen.includes(s.lead.source));
    const articles = list.flatMap((s) => [s.lead, ...s.related]).filter((a) => chosen.includes(a.source));
    return { day: query, stories: list, referenceTime: now, title: `Ziua ${query}`, queryText: query, previousQuery: '', nextQuery: null, keywords: '', articles, statuses: Object.fromEntries(chosen.map((s) => [s, { state: 'found', count: 5 }])),
      subsiteCounts: counts(articles), isLoading: false, progress: null, isInterrupted: false };
  };

  /** The day as it is while Știrile ProTV is still being read; `finish` or "Oprește" ends it. */
  const slowDay = (args) => {
    const found = day(args);
    const halfway = structuredClone(found);
    halfway.isLoading = true;
    halfway.progress = 'Arhivă Știrile ProTV · 14 mai 2012 · pagina 10118 · 18 articole găsite';
    halfway.statuses.protv = { state: 'loading' };
    setTimeout(() => backend.emit('day', { token: args.token, data: halfway }), 20);
    return new Promise((done) => {
      backend.finish = () => done(found);
      backend.interrupt = () => done({ ...halfway, isLoading: false, progress: null, isInterrupted: true, statuses: { ...halfway.statuses, protv: { state: 'partial', count: 5 } } });
      answers.day_stop = ({ token }) => { if (token === args.token) done({ ...halfway, isLoading: false, progress: null, statuses: { ...halfway.statuses, protv: { state: 'partial', count: 5 } } }); };
    });
  };

  // The portable app's own "Salvează ca".
  const entry = (name, path) => ({ name, path });
  const folderAt = (path) => ({
    path, parent: path === 'D:\\' ? null : 'D:\\', more: false,
    folders: path.includes('gol') ? [] : [entry('Arhivă 2026', 'D:\\Arhivă 2026'), entry('gol', 'D:\\gol'), entry('Ședințe', 'D:\\Ședințe')], files: path.includes('gol') ? [] : [entry('revista.csv', 'D:\\revista.csv')],
    places: [entry('Desktop', 'C:\\Users\\a\\Desktop'), entry('Documente', 'D:\\Documente'), entry('Folderul NewsRO', 'D:\\NewsRO'), entry('Disc (C:)', 'C:\\'), entry('Stick sau card (D:)', 'D:\\')],
  });

  const settings = new Map();
  let sync = { folder: null, automatic: true, running: false, lastAt: null, lastSummary: null, error: null };
  let gathered = {
    titlesOn: true, titles: { stories: 412345, bytes: 9.1e7, done: 131, total: 652, current: 'Știrile ProTV, Ultimele știri, pagina 7420' },
    namesOn: false, names: { stories: 0, bytes: 0, oldest: null },
  };
  const saved = new Set();
  const read = new Set();

  /** What Google News finds: `n` stories of a year, from an outlet NewsRO follows and from others. */
  const onlineStories = (words, year, n) => Array.from({ length: n }, (_, i) => ({
    id: `CBMi-${year}-${i}`, title: `Știrea ${i} despre ${words} din ${year}`, sourceName: i % 3 ? `Ziarul ${i} & <fiii>` : 'Stirile ProTV', domain: i % 3 ? `ziar${i}.ro` : 'stirileprotv.ro', source: i % 3 ? `web:ziar${i}.ro` : 'protv',
    publishedAt: Date.UTC(year, 5, 20, 9) - i * HOUR, precision: i % 2 ? 'day' : 'second', summary: i === 1 ? 'Un rezumat care spune ceva nou.' : null, imageUrl: null, link: `https://news.google.com/rss/articles/CBMi-${year}-${i}?oc=5`,
  }));

  const answers = {
    online_search: ({ token, text: words }) => new Promise((done) => {
      setTimeout(() => backend.emit('online-local', { token, articles: words === 'nimic' ? [] : items.slice(0, 8) }), 10);
      setTimeout(() => done({ stories: words === 'nimic' ? [] : onlineStories(words, 2026, 40), failure: null, browserUrl: `https://news.google.com/search?q=${encodeURIComponent(words)}&hl=ro&gl=RO&ceid=RO:ro` }), 60);
    }),
    online_all_years: ({ token }) => {
      const step = (done, stories, change = {}) => backend.emit('online-years', { token, isRunning: true, done, total: 19, texts: { state: 'searching' }, hasFailed: false, stories, ...change });
      step(1, []);
      step(2, onlineStories('buget', 2025, 3));
      backend.lastYears = () => { step(2, onlineStories('buget', 2009, 2), { texts: { state: 'found', count: 2 } }); step(19, [], { isRunning: false, texts: { state: 'found', count: 2 } }); };
    },
    qr_code: ({ text: address }) => (address.length > 2331 ? null : '<svg class="qr" viewBox="0 0 41 41" role="img" aria-label="Cod QR"><path fill="#fff" d="M0 0h41v41H0z"/><path d="M4 4h7v7H4z"/></svg>'),
    follow_link: () => 'https://ziar1.ro/articol', open_link: () => items[2],
    get_feed: () => ({ generatedAt: now, failed: [], needsCheck: [], stories, spikes: [], topics: [] }),
    get_latest: () => ({ generatedAt: now, failed: [], needsCheck: [], items: structuredClone(items) }),
    get_article: ({ url }) => {
      const a = stories.flatMap((s) => [s.lead, ...s.related]).find((x) => x.url === url);
      return { content: text(a), updated: null, saved: false, offline: false };
    },
    get_briefing: briefing, date_archive: day, protv_parts: () => parts,
    app_info: () => ({ mica: false }), startup_notice: () => null, power_status: () => ({ onBattery: false, batterySaver: false, percent: null }),
    get_setting: ({ key }) => settings.get(key) ?? null, set_setting: ({ key, value }) => { settings.set(key, value); },
    library_list: () => items.filter((a) => saved.has(a.id)), library_is_saved: ({ id }) => saved.has(id),
    library_toggle_saved: ({ article: a }) => (saved.delete(a.id) ? false : (saved.add(a.id), true)),
    read_ids: () => [...read], set_read: ({ id, read: on }) => { if (on) read.add(id); else read.delete(id); },
    list_sources: () => [], list_folders: () => [{ id: 'f1', name: 'Buget', query: 'buget', author: null, sources: [], categories: [], unread: 4 }],
    folder_articles: () => ({ total: 3, items: items.slice(0, 3) }), mark_folder_read: () => items.slice(0, 3).map((a) => a.id),
    get_alert_settings: () => ({ isEnabled: false, keywords: [], sources: [], mode: 'keywordOrSource', backgroundMinutes: 0, quiet: null }),
    soft_ids: () => [], clickbait_ids: () => [], article_dossiers: () => [], article_quotes: () => ({ quotes: [] }), article_changes: () => null, find_dossier: () => null,
    compare_story: ({ articles }) => ({ summary: `${articles.length} redacții`, markdown: '', rows: articles.map((a, i) => ({ article: a, isFirst: !i, timeText: '12:00', author: a.author })) }),
    resolve_video: () => ({ src: null, hls: false, embed: null, page: '' }),
    storage_usage: () => ({ databaseBytes: 1e7, imageBytes: 2e6, archiveBytes: 1e6, webBytes: 1e6, totalBytes: 1.4e7, limitMb: 60, interval: 'daily', lastCleanup: now, index: { ftsBytes: 1e6, articles: 100, withBody: 20, saved: 1, perSource: { digi24: 50 } } }),
    source_health: () => outlets.map((source) => ({ source, level: 'healthy', items: 30, strategy: 'RSS', checkedAt: now, details: [] })),
    citation: ({ kind }) => `citare ${kind}`, export_collection: () => '# Lista', save_markdown: () => 'C:\\f.md', export_review: () => 'C:\\r.csv', export_briefing: () => 'C:\\b.html',
    toggle_fullscreen: () => (backend.fullscreen = !backend.fullscreen),
    gathered: () => gathered,
    set_gathering: ({ kind, isOn }) => (gathered = { ...gathered, [`${kind}On`]: isOn }),
    delete_gathered: ({ kind }) => (gathered = { ...gathered, [`${kind}On`]: false, [kind]: { stories: 0, bytes: 0, done: 0, total: 0, current: null, oldest: null } }),
    sync_status: () => sync, sync_choose_folder: () => (sync = { ...sync, folder: 'C:\\Users\\Ana\\OneDrive\\Știri', lastAt: now, lastSummary: '3 preluate, 5 trimise' }),
    sync_disconnect: () => (sync = { ...sync, folder: null, lastAt: null, lastSummary: null }), sync_now: () => (sync = { ...sync, error: 'Folderul nu poate fi găsit.' }),
    sync_set_automatic: ({ on }) => (sync = { ...sync, automatic: on }),
    files_list: ({ folder }) => { if (folder.includes('Ședințe')) throw 'Folderul nu poate fi deschis: Acces refuzat. (os error 5)'; return folderAt(folder); },
    files_new_folder: ({ name }) => `D:\\${name}`, files_cancel: () => null,
    files_choose: ({ name, replace }) => (name === 'D:\\gol' ? { folder: name } : name === 'revista.csv' && !replace ? 'exists' : 'done'),
    period_years: () => ({ recent: [2026, 2025, 2024], older: [2023, 2019, 2014, 2009] }), read_search: ({ query }) => {
      const month = query.match(/^(.*?) ?mai 2012$/);
      return { day: null, period: month && { period: { kind: 'range', from: { year: 2012, month: 5, day: 1 }, to: { year: 2012, month: 5, day: 31 } }, label: '1 mai 2012 – 31 mai 2012', title: 'Mai 2012' }, words: month ? month[1] : query };
    },
    research_start: ({ token }) => {
      setTimeout(() => backend.emit('research', { token, articles: items.slice(0, 20), found: 20, total: 20, videoCount: 4, checking: 0, summary: '20 de articole', progress: null, isDeep: false, isLoadingOlder: false, canLoadOlder: true, outlets: outlets.map((source) => ({ source, state: 'done', text: 'gata', count: 3 })) }), 20);
    },
  };

  const listeners = {};
  const backend = window.backend = {
    calls: [], answers, folderAt, stories, items, article, read, slowDay, fullscreen: false,
    asked: (cmd) => backend.calls.filter((c) => c.cmd === cmd).map((c) => c.args),
    emit: (event, payload) => (listeners[event] ?? []).forEach((fn) => fn({ event, payload })),
  };
  window.__TAURI__ = {
    core: { invoke: async (cmd, args = {}) => {
      backend.calls.push({ cmd, args: structuredClone(args) });
      const answer = await answers[cmd]?.(args);
      return answer === undefined ? null : structuredClone(answer);
    } },
    event: { listen: async (event, fn) => { (listeners[event] ??= []).push(fn); return () => {}; } },
  };
})();
