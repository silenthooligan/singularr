# The web client

This folder is Singularr's interface: static pages that read `/api/v1` and nothing else. The server hands them out at clean addresses (`server/src/client.rs`); there is one interface and no preview beside it. `DESIGN.md` ("Product and instance", "Web app", "Two faces") is the contract; this file says how the client is put together.

## Live and demo

A page asks `GET /api/v1/whoami` before it draws (`findServer` in `js/core.js`).

- A JSON answer: a server is behind the page. `MQ.live` is true and data comes from `/api/v1`.
- A 401 or 403 in JSON: the page says "Not signed in".
- Anything else (a static host, a file): the demo. Data comes from the sample set in `data/`.

A page asks for a record by name, `MQ.data('activity.json')`, and never knows which source answered. `ROUTES` in `js/core.js` maps each name to its route and holds a mark that tells this client's shape from an older answer. While a record's route is missing or answers another shape, the page gets the sample record and a note under the top bar says "Snapshot data on this page". **Each sample file is the contract of one route**: same shape, same field names.

| Record | Route |
|---|---|
| `workspace.json` | `GET /api/v1/workspace` (until it exists the client composes it from `/whoami`, `/integrations`, `/libraries`, `/summary`) |
| `home.json` | `GET /api/v1/home` |
| `discover.json`, `browse/<key>.json` | `GET /api/v1/discover`, `GET /api/v1/discover/<key>` |
| `library-movies.json`, `library-shows.json` | `GET /api/v1/library/movies`, `/library/shows` |
| a title, a season | `GET /api/v1/metadata/titles/{kind}/{tmdb}`, `/metadata/shows/{tmdb}/seasons/{n}`, `/metadata/titles/{kind}/{tmdb}/credits` |
| a person, a collection, `collections.json` | `GET /api/v1/metadata/people/{id}`, `/metadata/collections/{id}`, `/collections` |
| `requests.json` | `GET /api/v1/requests` |
| `activity.json` | `GET /api/v1/activity/queue` (the Activity page reads `/activity/wanted` itself; `js/history.js` asks `/activity/history` for each page and filter, and the demo filters the sample the same way) |
| `calendar.json` | `GET /api/v1/calendar?from=&to=` |
| `music.json`, an album | `GET /api/v1/music`, `/music/albums/{id}` |
| `homevideo.json` | `GET /api/v1/library/videos?id=` |
| `rules.json` | `GET /api/v1/rules` (More reads its editions, protections and request rules) |
| `profiles.json`, `lists.json`, `lists-unlisted.json` | `GET /api/v1/profiles`, `/lists`, `/lists/unlisted`; the editors write with `PUT /api/v1/profiles/<id>`, `POST /api/v1/lists`, `PUT /api/v1/lists/<id>` and rank with `POST /api/v1/profiles/preview` |
| `naming.json` | `GET /api/v1/naming` |
| `guides.json` | `GET /api/v1/guides`, `/guides/items?app=&kind=`, `/guides/items/{app}/{kind}/{key}`: one file, each route's answer under a key of its own (Guides, below) |
| `journal.json` | `GET /api/v1/journal` |
| `settings.json` and its panels | `GET /api/v1/settings`, `PATCH /api/v1/settings`, `/integrations`, `/libraries`, `/people`, `/jobs`, `/system`, `/keys` (`keys.json`, each key with its grants), `/keys/grants` (`key-grants.json`: what a key can be granted, area by area) |
| search | `GET /api/v1/search?q=` (the demo searches `data/search.json`) |
| the processing page | `GET /api/v1/processing` (`processing.json`), `/processing/flows` (`processing-flows.json`), the form of every flow `/processing/flows/schema` (`processing-flow-schema.json`), a flow's runs `/processing/runs?flow=<workerFlow>` (the demo filters `processing.json`), a flow's own `/processing/flows/{key}` (`processing-flow.json`), its `/tdarr` (`processing-flow-tdarr.json`), `/parity` (`processing-flow-parity.json`), `/versions` (`processing-flow-versions.json`) and `/export` (`processing-flow-export.toml`), and live only: `PUT /processing/flows/{key}`, `DELETE /processing/flows/{key}`, `POST /processing/flows/import`, `POST /processing/flows/{key}/apply` and `/restore`, `/processing/workers/{id}` (the worker: nodes, queue, libraries, flows, resources, history; its changes are POSTs below it), `/processing/rules` (rules, `preview`, `{id}/log`, `{id}/run`); the Send to processing dialog: `/processing/options?title=&file=` (the bridge) and `&service=<worker>` (the processing controller's flows), `POST /processing/plans` (`processing-options.json`), and live only `POST /processing/runs` |
| a title's releases (live only) | `GET /api/v1/titles/{id}/releases?season=&episode=`: a manager's interactive search with Singularr's verdict beside the manager's (`js/releases.js`); the acts `POST /api/v1/titles/{id}/grab`, `/titles/{id}/search`, `/activity/queue/{id}/import`, `DELETE /activity/queue/{id}?blocklist=`, `POST /api/v1/search` (the wanted list) |
| a title's monitoring, `monitoring/<id>.json` | `GET /api/v1/titles/{id}/monitoring?library=&season=`: each Native library's choice for the movie or the show and its seasons, with `season` that season's episodes, and the state each reads; the title page reads it for a title no manager holds. `PUT /api/v1/titles/{id}/monitoring` (live only, the owner) changes the choices in one library and answers that library's view; `DELETE /api/v1/titles/{id}/monitoring?library=` (live only, the owner, asked first) is Remove from library: that library's choices go, and the title leaves the catalog when nothing else holds it |

Writes go through `MQ.send(method, path, body)`. A control that cannot act (its service is read-only, absent, or there is no service behind it) is drawn with `MQ.act(label, { needs, kind })`: a disabled button (`aria-disabled="true"`, never the `disabled` attribute, so its tooltip still shows) whose tooltip says what it needs, "Needs write access to Radarr" or "Not available" (`MQ.needTip(needs, kind)`, the name taken from the workspace's integrations). `needs` is `'manager'` (with `kind` `'movie'` or `'show'` where the page knows it), `'requests'`, `'downloads'`, `'server'` or `'processing'`. A menu entry takes `disabled: true, tip: MQ.needTip(...)`; a button a page writes itself takes `MQ.off(needs, kind)`; a table's bulk item without `onClick` takes `needs` and `kind`. Pressing such a control does nothing, and no toast explains it. Only what Singularr owns is saved for real.

A control that acts once its service may be acted on is drawn with `MQ.actBtn(label, { needs, kind, data })`: a live button carrying `data` (the attribute the page's click handler finds it by) while `MQ.mayAct(needs, kind)` holds (a server is behind the page and the integration's `access` is `act`), else the same control as `MQ.act` draws it. An act that changes or removes something asks first with `MQ.ask(title, line, verb, { danger })` (the title a question, one line of consequence, Cancel and the verb). A read that takes long (a manager's search asks every indexer) passes `MQ.fetchJson(path, { timeout, tries: 1 })`, so it waits and is not asked twice.

## Layout

```
web/
  *.html              one small file per page; the shell and the content are rendered by scripts
  404.html            the page of an unknown address (its files are named from the root)
  css/singularr.css   the design system (tokens, shell, table, cards, title page, forms); css/pages/<page>.css for one page
  css/fonts/          DM Sans and IBM Plex Mono, each with its OFL notice
  brand/              the identity's marks (horizon symbol, Singularr Requests lockup, each for a dark and a light surface), icons and share card
  singularr.webmanifest  the workspace as an app; portal/requests.webmanifest is the portal's
  js/core.js          MQ: the two data sources, the shell (sidebar tree, search), drawer, menus, formats, shared pieces
  js/table.js         MQ.table: the one table
  js/request.js       MQ.request: the request dialog with the season and episode picker
  js/processing.js    MQ.proc: what processing did to a file (a run in words, its drawer, the table columns) and the hand-off dialog
  js/flows.js         MQ.flows: the processing controller's Flows table and a flow's page (Steps, the editor drawn from the form the server describes; Runs; Tdarr; History)
  js/releases.js      MQ.releases: the interactive search (the file in the library, then every release with both verdicts and Grab), and the search asks of a title
  js/profiles.js      MQ.profiles: quality profile cards and the editor of five answers with the live ranking (Rules)
  js/lists.js         MQ.lists: lists of release groups and services as cards of chips, and Unlisted (Rules)
  js/naming.js        MQ.naming: naming conventions with the token picker and the live preview (Rules)
  js/guides.js        MQ.guides: the guide catalog, read: a table per kind of item for movies and for shows, an item in the drawer (Rules)
  js/pages/<page>.js  one file per page
  data/, art/         the demo's sample set (not in the image): records in the routes' shapes, and images with no public address
  portal/             the request portal's pages with their own copies of the shared files (tools/sync_portal.py); demo only until the request face serves them
  tools/              build_data.py and its parts: they build the sample set from fixtures and the metadata providers; check_guides.py checks the Guides tab in a browser, check_process.py the Send to processing dialog
```

Pages (addresses without `.html` when a server hands them out): Home (`index`), `discover`, `browse?key=<list>`, `search?q=`, `movies`, `shows`, `title?id=movie-<tmdb>|show-<tmdb>`, `person?id=person-<tmdb>`, `collection?id=collection-<tmdb>`, `music`, `album?id=`, `artist?id=`, `library?id=<library id>` (a plain video library), `requests`, `activity`, `processing` (where a processing service is configured), `calendar`, `rules`, `lab`, `journal`, `settings`, `setup`.

The sidebar's sections open into sub-pages (`navTree` in `js/core.js`). A sub-page is a state of its page, kept after the `#`: Discover, Requests and Activity by kind (`#kind=movie`, `#kind=show`), Requests also `#tab=people`, Rules by `#tab=profiles|lists|naming|guides|more` (a quality profile's editor by `#profile=<id>`; the guide catalog by `#app=radarr|sonarr`, `#kind=custom_format|quality_profile|size_table|naming` and `#set=<score set>`; an older `#tab=traits` or `#open=profile:<id>` still lands) plus the Release Lab, Settings by `#tab=<section>`.

Rules for page code:

- Classic scripts with `defer`, in this order: `js/core.js`, `js/table.js` (and `js/request.js` where a page asks), the page script. No modules, no build step, no dependencies. Everything hangs off `window.MQ`.
- A page script calls `MQ.page({ id, title, render })`. `render(root, workspace)` fills the page; the shell, the search and the drawer already exist.
- Addresses come from `MQ.to(page, query, hash)` and `MQ.link(id)`, never from a file name written out. State that should survive a reload or be linked (sub-page, tab, view, filters, sort) lives in the address after `#`.
- A page works on both sources and tolerates a missing optional field: it never prints "undefined", "null" or an empty label.
- Movies and shows are told apart: where both appear, each kind has a block, tab or table of its own.
- Words: file, files, "in the library", "not in the library", "missing". Never copy or held. What a file is (`WEB-DL`, `HEVC`, `AAC 5.1`, `DV HDR10`) comes worded from the server, the same in every table and record; a page words only language codes (`MQ.fmt.langs`). The names of what a file is are the core's (`singularr_core::media`, below): a page joins them with `MQ.media` and never names a codec itself.
- A block stands off the page by its tone: what sits on the page (a panel, a table, a row of tiles, a group of settings) is filled with `--panel`, its head with `--head`, the fields in it with `--sunk`. A page never fills a block with `--bg`, or the page reads as one flat sheet.
- A row of tiles (`mq-stats`) is three rows per tile: label, value, a line under it. A value that is a word takes `mq-stat-value--word`. No inline sizes.
- A file's name is shown where the file is listed, written out in full (the `mq-files` table of a movie's title page puts it under the file's cells).
- A form counts a field as changed only when its control no longer reads what it read when it was drawn (`MQ.cfg.wire`), and a select always holds the value it was given, in the list or not. A page that warns of unsaved changes has to be checked untouched.
- No wording of one installation in code or markup: names of libraries, integrations, profiles and people come from data.
- No em dashes or en dashes anywhere, US English, sentence case for labels.
- The brand marks come from `MQ.mark('horizon' | 'requests', alt)`: both files, the theme shows the one for its surface (`--mark-dark`, `--mark-light`). An episode coordinate (S02E03) drawn as markup takes `mq-coord`, a timestamp `mq-time` (a table's `date` cells have it): IBM Plex Mono.
- Schemes: one look, dark on `:root` and light under `data-scheme="light"`, which core.js sets for Light, or for System (the default; nothing is kept) when `prefers-color-scheme` asks for light, and again when the device changes. A choice of Dark or Light is kept in `mq:scheme`. The themes are retired: a theme a browser kept (`mq:theme`) is cleared at start. The scheme changes tokens only; light also swaps the marks and takes Ink violet `#5b3d92` as its accent.

## What a page is made of

`activity.html` with `js/pages/activity.js` (a block per kind) and `title.html` with `js/pages/title.js` (one page in sections) are the reference pages: copy their structure. The helpers, all on `MQ` (each is documented where it is defined in `js/core.js`, `js/table.js`, `js/request.js`):

| Need | Use |
|---|---|
| Markup | `MQ.html` (a tagged template that escapes every value; nest templates and arrays freely), `MQ.raw`, `MQ.join(list, separator)`, `MQ.el(markup)` |
| Data | `MQ.data('activity.json')`, `MQ.maybe(path)`, `MQ.rows(table)` for `{columns, rows}` files, `MQ.title(id)`, `MQ.person(id)`, `MQ.collection(id)`, `MQ.album(id)`, `MQ.param('id')` |
| Page | `MQ.page({id, title, flush, render(root, workspace)})`, `MQ.head({title, meta, sub, crumbs, actions})` |
| Lists | `MQ.table(host, config)`: views, one search and one Filter button (its panel holds every facet, each value with its count; the chosen values stay under the toolbar as chips, each with its x, and Clear filters), sort, columns, density, paging, selection, the API button, and a posters mode (`grid`). `toolbar: 'mini'` for several tables under one control row. A list a page draws itself filters with `MQ.table.filters` (the episodes of a show) |
| Media | `MQ.card(card, opts)`, `MQ.slider(title, items, opts)`, `MQ.personCard(person)`, `MQ.art(path, size, label, cls)`, `MQ.img(path, size)`, `MQ.titleCell(card, secondLine, opts)` |
| Facts | `MQ.facts(pairs)`, `MQ.kv(pairs)`, `MQ.metaline(parts)`, `MQ.ratings(ratings)`, `MQ.quality(file)`, `MQ.trace(trace, total)`, `MQ.what(request.what)` |
| Status | `MQ.stateDot(key, label)` in tables and text, `MQ.badge(key, label)` on artwork and in headers, `MQ.progress(percent, tone, label)`, `MQ.steps(status, mini)` |
| Overlays | `MQ.drawer({...})`, `MQ.dialog({...})`, `MQ.menu(button, items)`, `MQ.toast(text, tone)`, `data-tip="..."` on any element |
| Controls | `MQ.tabs.mount(host, tabs, onChange)`, `MQ.seg(options, value, onChange)`, `MQ.act(label, opts)` for a control that cannot act (disabled, its tooltip says what it needs), `MQ.hash.get/set` for state in the address |
| Text | `MQ.fmt`: `date`, `day`, `time`, `datetime`, `rel`, `size`, `speed`, `dur`, `eta`, `clock`, `num`, `money`, `ep`, `lang`, `langs` (a list of language codes in words), `country`, `cap`; `MQ.plural`; `MQ.icon(name)`; `MQ.copy(text, what)` and `data-copy="text" data-copied="what"` on a button that copies |
| Requests | `MQ.request.open(record, opts)`: the dialog with the season and episode picker |
| What a file is | `MQ.media.video(media)` (`HEVC · 10-bit · DV HDR10`), `MQ.media.audio(media)` (`EAC3 Atmos 5.1`), `MQ.media.cell(list, 'video' \| 'audio')` (a table cell of a title's files), `MQ.media.facets(of)` (Video codec, Bit depth, Dynamic range, Audio codec, Channels), `MQ.media.text(list, words)` (what a search reads) |
| Processing | `MQ.proc.summary()`, `MQ.proc.runs(query)`, `MQ.proc.mark(run)`, `MQ.proc.sentence(run)`, `MQ.proc.drawer(run)`, `MQ.proc.send(title, file)`, `MQ.proc.columns(kind)` (pages that load `js/processing.js`) |

The classes are in `css/singularr.css`, grouped by layer: page furniture (`mq-head`, `mq-tabs`, `mq-section`, `mq-panel`, `mq-stats`, `mq-grid-2`, `mq-empty`), controls (`mq-btn`, `mq-seg`, `mq-chip`, `mq-tag`, `mq-input`, `mq-select`, `mq-check`, `mq-switch`, `mq-badge`, `mq-state`, `mq-progress`, `mq-steps`), table, media (`mq-card`, `mq-grid`, `mq-slider`, `mq-person`, `mq-tile`, `mq-billboard`, `mq-ratings`), title page (`mq-hero`, `mq-facts`, `mq-season`, `mq-files` for a movie's files with each file's name under its cells, `mq-folder`), overlays, and pieces (`mq-list`, `mq-timeline`, `mq-trace`, `mq-kv`, `mq-code`, `mq-callout`, `mq-meter`). A page that needs a layout of its own puts it in `css/pages/<page>.css` and links that file after `singularr.css`.

## Status vocabulary

One list, one tone each, through `MQ.state(key)`:

| Key | Label | Tone |
|---|---|---|
| `available` | Available | ok (olive) |
| `partial` | Partial | ok, outlined |
| `requested` | Requested | warn (amber) |
| `approved` | Approved | info (blue) |
| `searching` | Searching | info |
| `downloading` | Downloading | info |
| `importing` | Importing | info |
| `processing` | Processing | proc (violet) |
| `seeding` | Seeding | mute |
| `missing` | Missing | mute, outlined |
| `unaired` | Not aired (episodes) | mute |
| `unreleased` | Not released (movies) | mute |
| `inPlex` | In the library (a movie a library holds, its file not read) | ok |
| `unverified` | Unverified (an episode a library holds, its file not read) | mute, outlined |
| `upgrade` | Can be upgraded (below the quality profile's cutoff) | warn |
| `unmonitored` | Unmonitored | mute, outlined |
| `attention` | Needs attention | bad (red) |
| `failed` | Failed | bad |
| `declined` | Declined | mute |

## Data

Every file under `data/` has the shape its route answers (the table above). Images from TMDB are stored as paths (`/abc.jpg`); `MQ.img(path, size)` builds the address. Sizes are in bytes, times are ISO 8601, durations are minutes unless named otherwise.

Identifiers: `movie-<tmdb>`, `show-<tmdb>`, `person-<tmdb>`, `collection-<tmdb>`, `album-<n>`, `artist-<n>`, `r-<n>` (request), `q-<n>` (queue item).

**card** (every poster in a row or grid): `{id, kind, title, year, poster, rating, state?}`. `state` is absent for a title outside the library with no request.

**`workspace.json`**: `{name, portal, server:{name, version}, user:{name, role, initials}, libraries:[{id, name, kind: movie|show|music|homevideo, titles, episodes?, albums?, artists?, size}], counts:{requestsPending, queue, attention, wanted}, integrations:[{id, type, name, role, state: ok|warn|down, version, detail}], storage:[{name, path, used, total}], profiles:[{id, name, kind}], generated}`.

**`library-movies.json`**: `{columns:[names], rows:[[values]], words}`, one row per movie, columns: `id, title, year, poster, rating, imdb, certification, runtime, genres[], studio, collection, state, monitored, library, profile, resolution, source, codec, hdr, audio, group, editions[], files, size, added, score, cutoffMet, released, collectionId, plays, rt, media`.

**`library-shows.json`**: same form, columns: `id, title, year, poster, rating, certification, network, status (continuing|ended|upcoming), genres[], seasons, episodes, have, nextAir, library, profile, size, added, monitored, state, plays, media`.

**What a file is.** The managers name one codec several ways (`x265`, `h265` and `HEVC`; `x264`, `h264` and `AVC`). `singularr_core::media` reads a manager's media info into one name per fact: video codec (`H.264`, `HEVC`, `AV1`, `VC-1`, `MPEG-2`, `MPEG-4 Part 2`, `VP9`, or the manager's word for another), bit depth, dynamic range (`SDR`, `HDR10`, `HDR10+`, `HLG`, `PQ`, `DV HDR10`, `DV HDR10+`, `DV`, ...; a Dolby Vision profile where a probe gives it, `DV P8 HDR10`), the main audio track's codec with its object format (`TrueHD Atmos`, `EAC3 Atmos`, `DTS:X`, `AAC`), its channels (`5.1`, `2.0`, `7.1`, a count without a layout `8 ch`) and the languages. Every file of a title record carries them as `media: {video, bitDepth, range, audio, channels, languages}` (null where the manager's probe does not say); the library tables carry `media` as a title's sets of names, each with its count of files (`[{video, bitDepth, range, audio, channels, files}]`, the most files first: a movie's files, a show's episode files), and `words`, the other words a search finds each name by (`"H.264": ["h264", "x264", "avc"]`). The Filter panels of Movies, Shows and a show's episodes filter by them (a title matches when any of its files does), the searches read them with their words (a word of a name or another word for it is found at the start of a word only, so `dv` finds Dolby Vision and not adventure; the table's `terms`), and the Video and Audio columns show them. The cases of every value the catalog held, with their names and the words, are `crates/singularr-core/tests/data/media.json`; `web/tools/fx.py` reads the same file, and its port of the reading is held to it (`check_media`) whenever the sample set is built.

**`titles/<0..63>.json`**: `{id: record}`; the bucket is the sum of the id's character codes modulo 64. A record for every library title and every title a page links to.

- All records: `id, kind, tmdb, imdb, tvdb?, title, year, overview, certification, runtime, genres[], poster, backdrop, ratings:{tmdb:{score, votes}, imdb?:{score, votes}, rt?:{critics, audience?}, metacritic?}, links:{tmdb, imdb?, tvdb?, trakt?, letterboxd?, homepage?}, rich: bool, library: {...} | null`.
- Rich records add: `originalTitle?, tagline, status, dates:{theatrical?, digital?, physical?}` (movie) or `dates:{first, last?, next?}` (show), `budget?, revenue?, language, countries[], studios:[{id, name, logo?}], networks?:[{id, name, logo?}], keywords[], collection?:{id, name, poster, backdrop}, logo?, videos:[{site, key, name, type}], watch:[{name, logo}], crew:[{id, name, job, dept, photo?}], creators?:[{id, name, photo?}], cast:[{id, name, role, photo?}], recommendations:[card], similar:[card]`.
- `library` (movie): `{state, monitored, library, profile, path, added, editions:[{key, label, default, wanted, files:[{library, resolution, source, quality, codec, bitDepth, hdr, audio, audioLangs, subs[], size, runtime, fps, group, fileName, sceneName, added, score, formats[], cutoffMet, trace:[{label, points, why}]}]}]}`.
- `library` (show): `{state, monitored, library, profile, path, added, size, have, total}` and the record carries `seasons:[{number, name, airDate, poster?, have, total, episodes:[{number, title, airDate, runtime, overview, still?, state, file?:{quality, resolution, source, codec, hdr?, audio, size, group, score, added, fileName}}]}]`. A record that is not rich has seasons with counts and the inLibrary episode numbers only.
- Showcase records also carry `requests:[...]`, `history:[{at, event, detail, quality?, source?}]` and `queue:[q ids]`.

**`people/<0..15>.json`**: `{id: {id, name, photo, knownFor, born?, died?, birthplace?, biography?, aka[], links:{tmdb, imdb?}, credits:{cast:[card + role], crew:[card + job]}, rich}}`. A person who appears in any rich title has at least a light record built from those titles.

**`collections.json`**: `{id: {id, name, overview, poster, backdrop, parts:[card]}}`.

**`discover.json`**: `{billboard:[card + backdrop, overview, certification, runtime, genres, tagline], rows:[{id, title, items:[card]}], genres:{movie:[{id, name, backdrop}], show:[...]}, studios:[{id, name, logo}], networks:[{id, name, logo}]}`. **`browse/<key>.json`**: `{title, kind, items:[card]}` for each genre, studio and network.

**`requests.json`**: `{requests:[{id, title: card, what:{type: movie} | {type: seasons, seasons[]} | {type: episodes, items:[{season, episodes[]}]}, target: HD|4K, by:{id, name}, at, status, progress?, note?, decided?:{by, at, reason?}, rules:[{label, result, detail}], queue?:[q ids]}], people:[{id, name, role, requests, quota:{movies:{used, limit, days}, seasons:{used, limit, days}}, autoApprove, lastSeen}]}`.

**`activity.json`**: `{queue:[{id, kind, title: card, episode?:{season, number, title}, pack?:{season}, edition?, release, quality, resolution, source, codec, hdr?, group, indexer, client, manager, stage, attention?:{reason, since, fix}, progress, size, done, speed, eta, seeds?, peers?, added, profile, score, trace:[{label, points, why}], timeline:[{at, stage, detail}], request?}], history:[{id, at, kind, title, episode?, event: grabbed|imported|upgraded|processed|changed|renamed|moved|removed|restored|found|read|taken|returned|failed, by: download|person|flow|cleanup|outside|manager, via?, library?, quality, from?, source, detail, files?:[{name, to?}], size?, group?, act?}], wanted:[{id, kind, title, episode?, why: missing|upgrade, released, profile, have?, want, lastSearch, monitored}]}`.

**`processing.json`** (`GET /api/v1/processing`): `{services:[{id, type, name, role: bridge|worker, state, detail, version, lastSync, facts?, nodes?}], workers:[{service, node, file, percent, fps, eta, status, kind, startedAt, run}], counts:{open, working, waiting, verifying, stuck, imported, failed, refused, pruned, superseded, total, savedBytes, since}, flows:[{id, modes[], label, about, service, tag?, needs?:{minResolution?, notCodec?[]}, runs, imported, lastRun, savedPercent, medianSeconds}], open:[run], recent:[run]}`. A **run** is one file sent through one flow: `{id, service, flow, flowLabel, trigger:{kind, label, raw}, state: staged|working|verifying|imported|failed|refused|pruned|superseded, at, updated, finished, took, title?: card, episode?:{season, number}, source:{file, path, size}, output?, result?, saved, replaced:[{file, path, size, stillThere}], detail, stuck, worker, events:[{at, event, actor, note}]}`. `GET /api/v1/processing/runs` pages through them and `/processing/runs/<id>` adds `raw`, the record exactly as the service gave it. A title record carries `processing:{runs, open, total}` (null when the installation reads no processing service) and each of its files `processing:{state: processed|processing, run}`. A page shows processing only where these are present: an installation without a processing service has no trace of it.

**`processing-options.json`**: what the Send to processing dialog (`MQ.proc.send`) reads in the demo, by `<title id>|<file name>`: `options`, the answer of `GET /api/v1/processing/options?title=&file=&service=tdarr` (the processing controller's flows in force for the file: `{title, file, service, canSend, why, options:[flow option], dualAudio}`, a **flow option** `{flow, label, about, fits, unfit, mode, wouldSend, reason, why, openRun, queue, worker, runs, savedPercent, medianSeconds, lastRun, version, steps[], audio:{languages}}`), and `plans`, the answer of `POST /api/v1/processing/plans` for each flow a run of would start. Live, the dialog asks the bridge (no `service`) and each worker (`service=<id>`, a worker the controller does not write to answers 404): a group each, named by the service, the controller's first. The flow picked first is a controller flow whose `wouldSend` holds, else the bridge's as before; a flow that cannot be picked says why in its row (`unfit`, else `why`, `Already queued` with View run for `openRun`), and such rows fold under one line at their group's end ("5 more flows", a `details` that opens to them), so the dialog shows the flows that can run; the flow picked stays in view. A picked controller flow asks its plan and shows it in its row; Dual audio, offered where the flow's audio step sets its languages, asks it again with `settings` `{audio: {languages: {original_and: dualAudio}}}`. Send posts `/processing/runs` with `service` and `settings` and opens the run's drawer; a bridge's flow is sent as before. The demo answers for two files: The Day After Tomorrow (Convert to HEVC takes it) and Master and Commander (its title protected); every other file shows the bridge's flows alone. `python web/tools/check_process.py` checks the dialog in a browser, on the demo and on answers of the routes, as `check_guides.py` does for the Guides.

**`processing-flows.json`** (`GET /api/v1/processing/flows`): `{flows:[{key, name, version, source: file|import|saved, file, applies (in words), condition (the same as `PUT` takes it), steps[], stepsHash, workerFlow (the Tdarr flow its runs name), roots[], runs:{runs, savedBytes, failed} (the controller's runs of 30 days), tdarr: missing|available|degraded|unknown, draft (a step of it needs the step runner, which no node runs: it saves, and Apply refuses it with "Needs the step runner"), updatedAt, updatedBy}], source:{kind: file|saved, folder, folderEnv, settingSource, settingEnv, problems:[{file, what, detail}]}, controller:{launcher, runner (a node runs the step runner: today the toolkit, through its launcher), roots:[{id, path, cache}], template}}`. A **flow** is the processing controller's (`.agent/topics/processing-controller.md`): what a person edits to say what processing does to a file. `processing-flow.json` (`/processing/flows/{key}`) adds `flow` (its JSON form, as `PUT` takes it), `cards:[{number, kind, label, smart, runs: singularr|tdarr|runner (where it runs, by its settings), settings:[{key, value}], variants:[{when, settings}]}]`, `output:[{key, value}]` and `editable`. `processing-flow-tdarr.json` (`/tdarr`): `{key, worker:{id, name}, read, state: missing|available|degraded|unknown, appliedVersion, applied:{id, version, kind: apply|restore, state, hash, at, by, acts[], removed[]}, pending (an apply on its way, the same shape), failed:{id, version, kind, at, by, act, label, reason} (the last apply that failed, while none went through after it), difference:[{document: flow|library, id, root, inTdarr, written, counted, changes:[{at, written, live, counts}], more}] (Tdarr against what was last applied: Show difference), apply:{enabled, reason, needed, hash, difference} (what Apply writes, Tdarr against the documents now), restore:{enabled, reason}, open (Tdarr's own screen), written:{flow, libraries:[{root, library}], steps_hash}, writtenError, live:{id, flow, libraries:[{root, id, document}]} (the roots the flow serves, and another root's library only while Tdarr holds it), replaces:[{folder, library, flow}]}`; `read` is false and `state` `unknown` while Tdarr cannot be read now. Live only: `POST /processing/flows/{key}/apply` (`{hash}`) and `/restore`, each answering `{key, apply, state, readBack}` (`state` `unknown` when Tdarr could not be read back; the toast says the state in the card's words), and `DELETE /processing/flows/{key}` (Delete flow, the owner's while the saved flows are the source), answering `{key, worker, read, tdarr:[{document, id, step: off|removing|waiting, act, reason}]}`. The sample is a flow changed in Tdarr: a node moved in its flow editor. `processing-flow-parity.json` (`/parity`): `{key, version, worker, read, compared, libraries:[{folder, kind, height, library, flow, settings:[{key, flow, live, node, same, why}], differences, unexplained}], differences, unexplained}`. `processing-flow-versions.json` (`/versions`): `{key, versions:[{version, at, author, stepsHash, flow}]}`. `processing-flow-export.toml` (`/export`) is a flow file. The one sample flow (Convert to HEVC) stands for every flow of the demo.

**`processing-flow-schema.json`** (`GET /api/v1/processing/flows/schema`, made from the model in `singularr_core::flow::schema`): the form of every flow. `{flow:[field], applies:[field], steps:[{kind, label, most, makes, runs, moves:[{path[], values[], except[], runs}], start, groups:[{at, label, columns, fields:[field]}], summary[]}], added:[{kind, label, when, runs}], columns:[{id, label, height, kind, path[], always}], output:[field], condition:[field], tokens[], languages:[{value, label}]}`. A step kind `runs` on `singularr`, `tdarr` or `runner` (the step runner) while none of its `moves` holds; a move holds where the setting at its `path` is one of `values`, or, with none, set to anything but one of `except`, in the step's own settings or, for a group with `columns`, in any column or override by condition; the first that holds says where the step runs, as the model's `Step::runs` does. A **field** is `{key, label, type, choices:[{value, label}], min, max, step, unit, pattern, fields[], forms:[{id, label, value, bare, fields[]}], required, negate, from, with:{key, values[]}, unset, help}`, its `type` one of `choice`, `choices`, `number`, `share`, `text`, `words`, `one_of`, `parts`, `map`, `list`, `condition`, `template`, `groups`, `range`, `flag` (the module's documentation says each one's value). A `key` is the member in the flow's JSON form, so the editor reads and writes the flow as `PUT` takes it; a group with `columns` takes each column's settings again at the column's `path` (`by_height`, `by_kind`), and a file takes them in the columns' order; it takes overrides by condition too, `by_condition: [{when, ...settings}]`, eight at most, the first whose `when` holds for a file laid over every other column (a refusal names one `condition 1`, `condition 2`). A field with `from: languages` holds ISO 639-2 codes of `languages`. The sample is the server's, held to it by a test through `server/tests/fixtures/contract_flow_schema.json`: change the form and both files follow. A `PUT` the checks refuse answers its problem with `spot: {step, part, over, field}`, where it lies, and the editor shows it there.

The flow's page edits a draft of the flow: Save sends it whole as the next version. A draft with changes stays in the page (not in storage) while the processing page shows another tab or the table, which marks the flow "Unsaved changes"; the back link asks before it discards it, and closing the page asks the browser's question. A newer saved version of the flow lets the draft go. The demo edits the draft in the browser and saves nothing: Save, Apply, Restore and New flow are controls that cannot act there. The demo's flows are the saved flows (the state after Edit in Singularr); the flows folder's pinned state is the same pages read-only.

**`calendar.json`**: `{from, to, items:[{date, time?, kind, title, episode?, release?: theaters|digital|physical, state}]}`.

**`music.json`**: `{albums:[{id, title, artist, artistId, year, genre?, tracks, duration?, format, quality, size, cover:{local?}, released?, label?, added, plays, problems[]}], artists:[{id, name, albums, tracks, size, photo?, genre?, country?, summary?}], problemLabels}`. **`albums/<0..15>.json`**: `{id: {...album, tracks:[{n, disc, title, artist?, duration, format, bitrate?, size}]}}`. Durations are minutes.

**`profiles.json`**: `{source:{kind: file|saved, file, fileEnv, settingSource, settingEnv, version, savedAt, savedBy}, editable, version, profiles:[profile + summary, titles], lists:[{id, name, kind, members}], rules:[{id, name, category, why, when}], options:{groups:[{id, answer, label, choices:[{key, label}]}], sources:[{key, label}], resolutions, stances}}`. A **profile**: `{id, name, rev, managerProfiles[], target:{kind, resolution, sources:[[source]], acceptFrom, stopAt}, picture:{range, codec}, sound:{formats, channels, languages}, lists:{ranked, unlisted, crossing}, size:{minPerHour?, maxPerHour?, smallerWinsTie}, upgrades:{when}, more:{release, editions, rules}, scores?}`, each answer a list of picks `{key, stance: prefer|allow|avoid|block, required?, points?}` in order, the strongest first. `points` and `scores` are numbers an imported profile keeps; a change of order or stance drops them. **`lists.json`**: `{source, editable, version, lists:[{id, name, kind: group|service, members[], only?, rev, files, library:[{name, files}], usedBy:[{profile, name, stance}]}]}`. **`lists-unlisted.json`**: `{groups:[{name, files, downloads}], services:[...]}`.

**`homevideo.json`**, **`rules.json`**, **`journal.json`**, **`settings.json`**, **`home.json`**, **`search.json`**: see `tools/build_data.py`, which documents each next to the code that writes it.

`portal/data/` holds the same files reduced to public fields: no `library` object, no files, scores, requesters or activity. A show keeps each episode's `state` so a person can see what is missing.

## What is real and what is sample

Real: the movie and show libraries with their files and media details (exported from the managers), ratings and plays from Plex, all TMDB metadata, artwork, cast and crew, the calendar, the music library as Plex holds it with its covers and artist photos, the home video recordings (the people in their names invented, no stills), the titles of the requests and of the queue, and the imports of the last 14 days in History.

Sample: the people who request (names, limits, automatic approval), 19 of the 49 requests, the queue's release names, progress, speeds and indexers, grabs, failures and removals in History, most of the Journal, what is playing, storage, addresses and keys in Settings, the request, retention, processing and naming rules, the notes on five home video recordings, two of Avatar's three copies, and every candidate on a title's Releases tab. Pages mark sample parts where they show them.

323 titles and 250 people of the sample set carry their full record; the other titles carry a shorter one. With a server behind the page every title and person is read from it in full.

## Rebuild

`python web/tools/build_data.py` from the repository root (Python 3.11 or later). It reads `fixtures/`, asks TMDB with the token in `.env` (never printed; answers are cached in `web/tools/.cache/`, which git ignores) and writes `data/`, `portal/data/` and `art/`. After a change to a shared file (`css/singularr.css`, `js/core.js`, `js/table.js`, `js/request.js`) run `python web/tools/sync_portal.py` so the portal's copies follow.

## Notifications

`js/notify.js` draws the Notifications panel of Settings from `GET /api/v1/notifications` (the demo reads `data/notify.json`). The form of a channel is drawn from its type's own field list, so a new type needs no client change. `data/notify.json` must match `server/tests/fixtures/contract_notify.json`: a server test compares them, and `web/data` is not in the image. The older `data/notifications.json` is no longer read.

## Statistics

`stats.html` with `js/pages/stats.js` draws play statistics from `/api/v1/stats/*`; the demo reads `data/stats.json`, which holds each route's answer in that route's shape (invented people and devices, made once by a script outside the repository). Charts are inline SVG drawn by the page, in the page's tokens.

## Search, grab and import

The managers search, grab and import while Singularr may act on them (Settings, Integrations). Live only; the demo
draws each control as one that cannot act.

- **Title page.** Search asks the title's manager to search (a movie, a whole show; on a show's episodes and in the
  episode drawer, those episodes; for picked episodes, a season at a time). Interactive search (a movie in the
  header and its file drawer; an episode in its drawer; the picked episodes of one season) opens `MQ.releases`: the
  file in the library with its score both ways, then every release in one table (release name, quality, size, age,
  peers, indexer, languages, the verdict with its reasons as chips, the score, the manager's score and word), views
  All, Accepted and Accepted by the manager, a row's reasons and score lines in a dialog, Grab on each row. The
  search is a read: it answers under read access too, and Grab is then drawn as a control that cannot act.
- **Activity, Queue.** A download its manager refused to import carries `refusal`; its attention reads in Singularr's
  words (`Radarr refused the import · 300 against 600`) with the manager's sentence behind Details, and the drawer
  and the row menu offer Import anyway, Remove and Remove and blocklist. A download any manager owns offers Remove.
- **Activity, Wanted.** Each row's Search and the bulk Search ask the managers (`POST /api/v1/search`, at most 50 at
  a time). The header's Search missing stays a control that cannot act: it would search every wanted title at once.

## Guides

`js/guides.js` draws the Guides tab of Rules: the guide catalog, read. Movies hold Radarr's items, shows Sonarr's. One table at a time, by kind: custom formats, quality profiles, sizes, naming. A row of the first three opens the item in the drawer. The tables are in the guide's own order until a column head is pressed.

- **Records.** `GET /api/v1/guides` (the source, the counts, the score sets), `/guides/items?app=&kind=` (a table's rows) and `/guides/items/{app}/{kind}/{key}` (an item). `POST /api/v1/guides/check` asks for a check and names its run: the page reads `/guides/check/{run}` until the run ends, then the source again. The table follows when the revision moved. The rows and an item name their revision: one of another revision than the head's draws the head and the table again. The demo reads `data/guides.json`: `guides`, `items.<app>.<kind>` and `item.<app>.<kind>.<key>`, each the answer of its route.
- **The sample.** `cargo run -p singularr-core --example guide_sample` writes `data/guides.json`, its reduced copy `server/tests/fixtures/contract_guides.json` and its SHA-1 (`server/tests/fixtures/guides_sample.sha1`) from `third_party/trash-guides`, through the functions the routes answer with. `--check` compares the files with what it would write. The gate runs it. A server test holds the routes to the reduced copy. Run the example after a change to a view of `singularr_core::guide::view` or to the pinned copy. Run it after `tools/build_data.py` too: that tool writes `data/` anew.
- **Guide text is data.** Names, descriptions, patterns, reasons, the names of schemes and of score sets come from files outside. Each is drawn as text through `MQ.html`: the server's reducer of descriptions is no sanitizer. An address is a link only where the server marks it `open` (github.com, trash-guides.info, regex101.com) and it starts `https://`. Any other address is shown as text.
- **Status.** `Available`, or `Refused` for a file that does not read as its kind or was not read for its name. Its reason stands under the status in a few words (`problem`). What is behind them is their tooltip (`problemDetail`). The row shows the file's name and its whole path. The drawer names the reason and the path. `Details` opens the rest. The source shows `Failed` after a failed check: a press or Enter opens the reason.
- **One way to write markup.** `String(html`...`)`, for every `innerHTML`. A value in `raw(...)` goes through `esc(...)`. The page lists the fields it reads of each answer (`READS`). A column or a facet names its value with a function: its key alone names no read. Server tests read the script for all three (`api::guides`): a new name read after a dot goes into `READS`, or into the test's `HOUSE` if it is no field of an answer.
- **Late answers.** Each draw of a tab of Rules gets a view of its own (`pages/rules.js`): an answer that comes after the person went on is written to a view nobody sees. A table and an item carry a number: the answer asked for last is the one drawn.
- **Facets.** A value may hold any character: `table.js` writes a value's own `|` and `%` as `%7C` and `%25` in the address. A label is looked up among the facet's own labels alone. Rows in no group carry a value no guide's name can be: a group named Ungrouped is a group of its own.
- **State.** `#app`, `#kind` and `#set` beside the table's own keys (`cf.`, `qp.`, `sz.`, `nm.`). Another manager ends the choice of a format group and of a score set: its groups and its sets are others.
- **The check.** `python web/tools/check_guides.py` drives a browser over the demo and over the routes answered from the sample (it needs Python's playwright package and a browser): sort, filter, facets, the score set, each drawer, the address after a reload, a phone's width, answers that come late, markup in every text of a guide, facet values with odd names, Check now in each of its cases, each failure with its Retry. A description of `<img src=x onerror=alert(1)>` must appear as text and run nothing. It serves the page without the product's Content-Security-Policy: it holds the escaping itself. Run it after a change to `js/guides.js`, `js/table.js`, `js/pages/rules.js`, to the page's styles or to the sample. No browser runs in the gate.
