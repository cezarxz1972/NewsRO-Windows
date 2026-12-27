# NewsRO for Windows

A native Windows 10/11 news reader for the six big Romanian outlets (Digi24, Știrile ProTV, Observator, Agerpres, Kanal D, HotNews). It is the Windows sibling of the NewsRO macOS app and is built with **Tauri v2**: a small Rust backend and a plain HTML/CSS/JS interface rendered by the system WebView2. No Electron, no frontend framework, no bundled Node.js.

## Download

Every push to `main`, every pull request and every manual run of **Build Windows** produces two downloads:

1. Open the repository's **Actions** tab and pick the latest green **Build Windows** run.
2. Under **Artifacts**, download one of:
   - **NewsRO-Installer**: `NewsRO-Setup.exe`, a per-user NSIS installer (no admin rights). It installs the WebView2 runtime silently if it is missing.
   - **NewsRO-Portable**: a zip holding `NewsRO.exe`. Unzip and run. It needs the WebView2 runtime, which Windows 11 and up-to-date Windows 10 already have.

The executables are not code-signed yet, so SmartScreen may ask for confirmation the first time ("More info" → "Run anyway").

## Features

- **Astăzi / Cele mai importante**: stories from all six outlets clustered and ranked (same algorithm as the macOS app), with source pills and coverage lists.
- **Latest** (pinned above "Actualizat HH:mm:ss"): a newest-first wire from the RSS feeds plus each outlet's "latest" page, with seconds where the outlet publishes them, `NOU` badges, an unread badge and source filters. **Ctrl+R / F5** forces a full refresh that skips every cache. "Auto-refresh 60s" is off by default.
- **Search in every year**: what is stored locally shows at once, then each outlet's own archive is read (search pages, author pages, topics, sitemaps of past years). "Oricând", any year or a range (`mai 2022`, `1.03.2021 - 15.03.2021`), also typed among the words (`inundații mai 2012`), **Autori** for everything a journalist signed, **Doar video** with the clip's length, filter chips with counts, Relevanță / Cele mai noi / Cele mai vechi, and "Încarcă articole mai vechi".
- **Cercetare profundă**: reads further into the archives, with live progress, "Oprește", the state of each outlet and "Reîncearcă". It turns itself on for journalists and past years.
- **Date search**: type `5 dec 2023`, `05.12.2023`, `5 decembrie 2023`, `2023-12-05`, `ieri` or `alaltăieri`, optionally followed by keywords. NewsRO reads the outlets' day archives (sitemaps, WordPress API, lists, Agerpres digests) and shows a "📅 Arhiva: <data>" pill with "◀ Ziua anterioară / Ziua următoare ▶".
- **Știrile ProTV back to July 2008**, by day, period, reporter, clip or **microsite** (România, te iubesc!, Inspectorul PRO, I Like IT, iBani, Doctor de Bine, bulletins and every section: see `subsites.rs`). A day is looked up on this computer, in the site's monthly sitemaps (from 2017), in its full list ("Ultimele știri"), then among copies in the Wayback Machine for stories the site lost: the live page first, the copy only when the page is gone. Copies are marked as such.
- **Căutare online** (`Ctrl+Shift+F`): what this computer has, then Google News, and "Caută în toți anii" year by year. Google is asked only when you search. A result opens in the Reader.
- **Arhivă de titluri** and **Arhivă după nume** (Setări, both off until turned on; searches ask the sites themselves): the headlines of all years, and the names in Știrile ProTV's stories, gathered slowly while NewsRO is the window in front (long lists only on mains power). Searches then answer from them at once.
- **Reader View**: clean, ad-free article text with author, reading time, text size and serif controls. Authors are found in the background and saved, so they show everywhere.
- **Video**: nothing is preloaded; lists only show a ▶ Video badge. In the reader, HLS/MP4 plays in a native `<video>` (hls.js is loaded only on demand) through a Rust proxy that sends the right Referer. Observator streams are resolved with the Observator Referer, with an embedded-player fallback and a "Deschide videoclipul în browser" link. Closing the reader tears down every player.
- **Saved articles and history**, stored locally.
- Windows 11 look: Mica backdrop (Windows 11 only), light/dark following the system, Segoe UI Variable.

- **Briefing** (Dimineața 00–13, Seara 13–24, Toată ziua) with "Copiază briefing (Markdown)" and exports (CSV, a page to print or save as PDF, Markdown). Any day, any outlets, any microsites.
- **Ediție pe dată** (right under Briefing): `Știri 15 Februarie 2023` with the Astăzi layout, ranked with that day as the reference time; native date picker, ◀ / ▶ day buttons, the same day in another year, shortcuts Ieri / Acum o săptămână / Acum un an / Acum 10 ani, per-source counts, live progress with **Oprește** and **Reîncearcă**. Outlets differ in how far back they go: Știrile ProTV July 2008, HotNews every day since 2008, Digi24 16 September 2012, Kanal D 2017, Agerpres December 2017, Observator 2020 (its topics and authors, in search, from 2014).
- **ACTUALIZAT** pill when an outlet edits a headline on the same URL (tooltip shows the previous title); **"Se verifică data…"** instead of a guessed "chiar acum"; exact `15 dec. 2026 · 21:37` stamps in search and date editions.
- **Publication vs edit time**: Latest shows when a story was first published and, separately, "Actualizat HH:mm" when the outlet edited it. Digi24's feed only gives the last edit, so its publication times come from the outlet's news sitemap or the article page. A corrected time moves the row to its place; stories without any date wait at the end.
- **Sites that ask for a browser check** (Agerpres on some networks): NewsRO stops asking for 30 minutes (doubling up to 6 h) and starts again when the PC joins another network. "Deschide Agerpres" opens the outlet in a window where the person passes the check; the headlines of that page are then added. Cookies are never copied.
- **Authors**: fetched on demand for visible cards and all search results (4 concurrent, 6 s, cancellable), then swept in the background; clickable to list a journalist's articles.
- **Search**: SQLite FTS5 (diacritic folding incl. ş/ţ, prefix, phrase, substring, multi-word AND) next to the archives (`research.rs` owns a search; `plan.rs` knows each outlet's routes). Requests respect each outlet's robots.txt and are paced per outlet; past sitemaps stay on disk (at most 12 MB, in the app's cache folder); while the window is hidden nothing is asked and no timer runs. The `protv.md` site is never read.
- **Reader**: `Ctrl+F` find bar (Exact toggle, `3 / 17`), `Ctrl+Shift+C` copy menu (citation, Markdown link, clean text, export), "Mod web curat" and "Deschide în browser" for videos, stall recovery.
- **Stocare & Curățare automată** (Setări): live MB breakdown, 40/60/100 MB cap, Zilnic / La 3 zile / Săptămânal / Doar manual, "Curăță cache-ul acum", "Extinde indexul local". Saved articles, custom logos/sources, alert rules and settings are never deleted.
- **Breaking acum / Subiectele zilei** (Astăzi): stories that at least four outlets published within 45 minutes, and the topics most outlets wrote about in the last 24 hours; a topic filters the page. Computed locally after each refresh.
- **Cine a dat primul & ce unghi are** (under an article, or right-click > "Compară relatările"): the outlets in the order they published, with delay, length, quotes and a label (Clickbait / Documentat / Scurt), copied as Markdown. The other texts are read only while the list is on screen, two at a time.
- **Alături** (`Ctrl+\`): two outlets' texts about the same story, side by side; with tabs open, any two articles.
- **Taburi**: `Ctrl`+click, the middle button or "Deschide în tab nou" opens a story beside the one being read, up to 8. Each tab keeps its place and its comparison; only the one in front has a page and a player. `Ctrl+Tab`, `Ctrl+1…8`, `Ctrl+W`, and `Ctrl+T` for a link.
- **Previzualizare** (`Space`): `J` / `K` or the arrows go down a list, `Space` shows the first paragraphs, `Enter` opens, `S` saves.
- **Cod QR pentru telefon** (the Reader's ••• menu): drawn on this computer, nothing is sent anywhere.
- **Citate**, **Evoluția subiectului** (and "Cronologie" in search), **„Dosar: [Nume]"** (quotes, coverage per outlet and every article about a person or institution, exported as Markdown) and the **Fără clickbait** filter: all from the local archive, no AI service.
- **Revista presei**: "Selectează" in search, Ediție pe dată and Articole salvate picks articles and exports them as CSV (opens correctly in Excel), a page to print or save as PDF, or Markdown.
- **ACTUALIZAT > "Vezi ce s-a schimbat"**: the headline, the summary and the text before and after an outlet's edit, paragraph by paragraph and word by word, for articles that were open before the edit.
- **Deschide link…** (`Ctrl+Shift+O`): any article on the web in the Reader, optionally saved offline. Saved articles keep their full text and open without a connection.
- **Arhivă Wayback**: when a page is gone, one click looks for an archived copy on archive.org and opens it in the Reader. Nothing is asked without a click.
- **Copie de rezervă** (Setări): one JSON file with saved articles and their text, own sites, folders, alerts, settings and read marks, in the same format as NewsRO for Mac. An import adds to what is there; it never deletes saved articles.
- **Sincronizare** (Setări): one file (`NewsRO-Sync.json`) in a folder of yours that OneDrive, iCloud Drive or Dropbox already copies keeps saved articles, folders, own sites, alerts and read marks the same on every computer, Mac included. The latest change wins, and a removal travels too. No account, no server.
- **Statistici redacții** and **Stare surse & endpoint-uri** (Setări): who publishes first, categories and top reporters from the local archive; and how each outlet answered last (main route, backup route or none), without extra requests.
- **Own sites** ("Adaugă site…"): any site with an RSS/Atom feed, found from its address with its name and icon; shown in Astăzi, Latest, search and (WordPress) day archives. OPML import and export in Setări.
- **Dosare**: saved filters (words, `"exact phrases"`, `SAU`, author, sources, categories) in the sidebar with an unread count, evaluated in the local index only. "Salvează ca dosar" makes one from a search.
- **Alerte** (Setări, off by default): Windows notifications for watched words and sources, quiet hours, each story once, one summary above 3 at once. With a background check chosen (15/30/60 min) closing the window keeps NewsRO in the notification area; otherwise it exits as before.

Keyboard (`F1` shows all): `Ctrl+K` search, `Ctrl+Shift+F` online search, `Ctrl+F` find in the open article, `F5`/`Ctrl+R` refresh, `Ctrl+S` save, `Ctrl +`/`Ctrl -` text size, `Ctrl+Tab`/`Ctrl+W` next tab and close tab, `Space` quick look, `Esc` or `Alt+←` close the reader.

## Memory and battery design

Aim: about 100 MB of memory. Measured on clean machines (Windows Server 2025 x64 and Windows 11 ARM, private working set of NewsRO and all its WebView2 processes): 114–162 MB with the news open, 92–130 MB minimized. Most of it is WebView2 itself. The window opens in 0.3–0.5 s.

- **Thumbnails** are downloaded and downsampled in Rust (240, 640 or 960 px edge, JPEG q78) and served through a custom `thumb` protocol, so the WebView never decodes full-size images. A 15 MB in-memory LRU and a 50 MB on-disk LRU hold them.
- Lists use lazy images, `content-visibility` and a capped DOM.
- **Scrolling**: pictures just below the screen are put on disk before their rows arrive; one slow outlet never takes every download, and a host that keeps refusing pictures is left alone for 2 to 30 minutes. Bylines and dates found in the background change the page once it stands still.
- WebView2 starts with background networking, sync, component updates, translation, crash reporting and other services disabled, and at most two renderer processes.
- **Minimized**: timers stop, background author lookups are cancelled, the WebView is hidden, its memory target is set to low and it is suspended (`TrySuspend`). Restoring the window resumes it.
- **Battery**: power state comes from `GetSystemPowerStatus`. Nothing polls while the window is minimized or unfocused (unless background alerts were chosen), or while Battery Saver is on; auto-refresh pauses itself. None of it stops a refresh or an archive search that you started. Requests time out after 8 s, at most 4 enrichment fetches run at once, and only one instance of the app can run.
- **Pace**: a site gets at most eight pages at once, then four a second; Știrile ProTV at most 32 in five minutes; Agerpres and Kanal D the pause their robots.txt asks for. The story you open never waits in that queue. A host that keeps failing is left alone for a while, and a feed that did not change is not downloaded again where the outlet can tell (`304`).

## Architecture

```
crates/newsro-core   pure Rust, no Tauri: networking, parsing, ranking, archives, SQLite, images
src-tauri            the Tauri shell: commands, thumb/media protocols, power, WebView2 tuning
ui                   index.html, styles.css, app.js, views.js, days.js (Briefing, Ediție pe dată, microsites), search.js, online.js, gathered.js (headline archive, name index), personal.js (own sites, folders, alerts, sync), editorial.js (topics, comparison, quotes, timeline, dossiers), tabs.js, quicklook.js, extras.js, outlet logos, icons, hls.js (vendored)
```

- `newsro-core` uses reqwest (rustls with ring, gzip, brotli, HTTP/2), quick-xml, scraper, rusqlite (bundled SQLite), image and chrono-tz (all dates are Europe/Bucharest).
- Everything the UI does goes through typed `#[tauri::command]`s: `get_feed`, `get_latest`, `get_briefing`, `date_archive`, `research_start`, `research_command`, `online_search`, `get_article`, `resolve_video`, the library commands, `power_status` and `app_info`.
- Data lives in `%APPDATA%\ro.newsro.windows\newsro.sqlite` (articles, authors, saved, history, settings); thumbnails, past sitemaps and the headline archive in `%LOCALAPPDATA%\ro.newsro.windows`.

## Building locally

On Windows 10/11:

1. Install the [Rust toolchain](https://rustup.rs) (stable, MSVC) and the Visual Studio Build Tools with "Desktop development with C++".
2. Install the Tauri CLI: `cargo install tauri-cli --version "^2" --locked`
3. From the repository root:

```powershell
cargo test -p newsro-core          # core tests (also run on Linux/macOS)
cd src-tauri
cargo tauri dev                    # run with hot reload of ui/
cargo tauri build --bundles nsis   # target\release\NewsRO.exe + target\release\bundle\nsis\*-setup.exe
```

No Node.js is needed: the UI is static files in `ui/`.

## Tests

`cargo test` runs the core suite: unit tests for text folding, Romanian date parsing, feed and sitemap parsing, clustering, search, the SQLite store and image caches, plus integration tests on real captures of all six outlets (feeds, homepages and articles in `crates/newsro-core/tests/fixtures`). The CI workflow runs them on Linux before building on Windows, with `node tests/ui/ui.mjs`, which uses the whole interface in Chrome against a stand-in backend.

`cargo run --release -p newsro-core --example archive_days -- protv out.json 2009-03-17 2012-07-29` reads days of an outlet's archive from the live site with the app's own engine and prints what it found.

Then `try-it` installs the finished `NewsRO-Setup.exe` on fresh Windows Server 2025 and Windows 11 machines: `tests/windows/launch.ps1` starts it like a person would (window, memory, second launch, minimize) and `tests/windows/smoke.mjs` uses every view against the live sites. The run's summary shows the results; screenshots are in the `Test-report-*` artifacts.

## Credits

Outlet names and logos belong to their owners and are shown only to identify the source of each article. hls.js is © its authors, Apache-2.0 (see `ui/vendor/hls.js-LICENSE.txt`).
