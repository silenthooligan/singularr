# Changelog

Versions follow semantic versioning. Releases before 1.0 are betas. A minor release before 1.0 may
change settings or behavior.

## Unreleased

### Notifications

- Late replies can no longer change a delivery after its two-minute attempt expires. Retried webhooks keep the same delivery ID. The Journal and the saved channel test agree when a reply arrives too late.

### Backups

- The first backup or doctor check creates a missing backup directory with mode 0700. Existing permissions stay unchanged. A restore report keeps an unexpected table name on one line.

### Connector SDK

- `OutRequest` and `OutboundError::CircuitOpen` now include a `kind` field. Update struct literals and exhaustive patterns. Use `CallKind::Ratings` for publisher ratings and `CallKind::Other` for other calls. The request constructors default to `Other`.

## 0.3.0 (beta)

**Before upgrading**, back up PostgreSQL, keep the connection key separately and take the updated Compose file. This version adds database migrations and a volume for backups. To roll back after migrating, restore your pre-upgrade database. See [Back up and restore](docs/backup.md).

### Desktop and processing

- In **Processing**, choose **New flow** to start from a quick health check, HEVC or AV1 conversion, a 1080p downscale or image subtitle removal. Review the steps before choosing **Apply**. Each template uses stock Tdarr plugins. The editor checks the installed catalog and identifies steps that still require the step runner.
- A flow can select different settings for different files. Singularr builds each variant with its own worker library. The conversion templates check the actual video codec before encoding again, even if the filename still describes the old codec.
- If the applied flow changes in Tdarr, new files wait. Choose **Review flow**, then **More** and **Show difference** to compare versions. Restore the applied version to continue a held run. To keep a supported edit, let open runs finish or cancel them, confirm **Adopt** and plan again. Unsupported edits stay on hold.
- Saving a new flow twice in quick succession creates one copy. Cancel works while the source of a copy is loading. After an interrupted save, **View flows** lets you check what was saved.
- Title details show the files Plex reports and the library settings used for each grab and import. Episode availability and automatic search agree on air dates. An episode search menu stays open when the page scrolls to bring it into view.
- After restoring a backup, sign in and review the pending work and API keys before choosing **Resume**. Outgoing actions and API key access stay paused until then. A normal upgrade does not pause the workspace.

### Sign-in, library and backup changes

- Built-in sign-in: the owner signs in with an email address and a password, with no sign-in proxy. The first start prints a setup code in the log; the code with an email address and a password of 12 characters or more makes the owner account, once. `singularrd setup-code` prints a new setup code, and `singularrd reset-password` a reset code, valid 30 minutes, that sets a new password, ends every session and turns the second factor off. Both need a database the server has started on once and apply no migration; the journal records each code made, without the code. The password is stored as an Argon2id hash and crosses HTTPS, or plain HTTP from the same host or a private network, at sign-in and at every step of **Account** that asks for it: list a TLS proxy in front of Singularr in `SINGULARR_TRUSTED_PROXY_IPS` and have it send `X-Forwarded-For`, or sign-in answers 403 (`singularr.insecure`). A listed proxy is believed for `X-Forwarded-For` and `X-Forwarded-Proto`. A session ends after 12 hours without use (`SINGULARR_SESSION_IDLE_SECS`) and 30 days after sign-in (`SINGULARR_SESSION_MAX_SECS`), and sign-out ends it on the server at once. Repeated wrong attempts slow further attempts from that browser and on the account; a browser that signed in before is not slowed by other people's attempts, and nothing locks the owner out. **Account** lists every session and ends any, changes the password (every other session ends), and turns on a second factor with an authenticator app and ten one-time recovery codes. The authenticator key is stored sealed with the connection key, and the sign-in page always shows the optional Code field. An API key reads none of the sign-in's events. `SINGULARR_PASSWORD_SIGN_IN=off` turns password sign-in off. With `SINGULARR_EDGE_TOKEN` set, the proxy signs the owner in as before, and `singularrd doctor` warns, no longer fails, on a listed proxy without the edge token while password sign-in is on. Upgrade: an installation without the edge token prints a setup code at its next start, and its pages ask for the sign-in.
- Memory: the server uses the mimalloc allocator, which gives freed memory back to the system where glibc's malloc kept what it once held. The location database of Statistics is read when a lookup needs it and let go after 10 minutes without one, instead of staying in memory. `/metrics` reports the process's memory: `process_resident_memory_bytes`, `process_resident_memory_anonymous_bytes` and `process_resident_memory_peak_bytes`.
- A ratings outage no longer pauses request and account updates from the same service. The ratings job shows when it can try again. A service-wide rate limit still applies to all reads.
- Scroll through Movies and Shows without paging. The Movies page loads more titles as you scroll.
- If the download client reports a Native download as failed twice at least five minutes apart, automatic search skips that release for the affected movie or episode. The download stays in the client. For a missing title that is still wanted, failures can trigger up to three new searches in 24 hours. After that, search by hand. Choose **Allow again** on the title page to put the release back in consideration.
- Native imports check Plex after placing a file. An open request becomes **Available** once Plex confirms it can open the matching file. If the import is waiting for Plex, choose **Check again** in Activity. With write access to Plex, choose **Scan again** to rescan the folder.
- Native import places files: a completed download of a Native grab is examined, each file is matched, decided and named, and the placement worker copies it into its empty slot in the library (a clone where the filesystem can make one) once the owner switches the worker's **Place a download's file in a library** to write access. The download is never changed, an occupied slot is never written, and Activity follows each file through Placing and Placed. An API key's grab, Retry or Use current settings needs its `acquire` grant to include the worker's `place` action, and only the owner can switch Place on. The mounts and the worker's Compose service are in Configuration, Place a Native import.
- Backups: `singularrd backup` writes one consistent copy of the database, taken while Singularr runs, to a folder of its own in `/backups` (`SINGULARR_BACKUP_DIR`), with a manifest sealed with a key derived from the connection key. `singularrd restore <folder>` loads a backup into an empty database, and `singularrd restore-check <folder>` proves that one restores, in a scratch database, contacting no service. The connection key is never in a backup: keep it apart. The image carries PostgreSQL 18's `pg_dump` and `pg_restore`; `SINGULARR_PG_BIN` names those of a later server. The backup directory must belong to the backup account and refuse writes from other accounts. A symbolic link cannot serve as that directory. The compose file mounts the volume `backups` at `/backups`: take the new compose file, since the container's root is read-only and a backup needs that folder. `singularrd doctor` shows the backup tools with their versions and warns when `/backups` takes no file, belongs to another account or allows another account to write, when no backup is younger than 7 days or the last attempt failed, when the last check failed, and when a partial folder of a backup that did not finish is older than an hour. A restore and a check read a backup only when its folder and files are the restoring account's alone, and load the very bytes whose digest they checked. A restore stopped before it finishes leaves the database refused at the next start. A check of a backup whose seal does not verify fails. A backup holds the notification channels' secrets and the viewers' history in clear: keep it as private as the database. It keeps the owner account, its second factor and recovery codes, and leaves out the built-in sign-in's sessions, known browsers and pending codes: after a restore, the owner signs in again. [Back up and restore](docs/backup.md) lists what to keep and gives the steps.

## 0.2.3 (beta)

0.2.3 is cut from the development line, not from the 0.2 maintenance line. Besides its security fixes (under Security below) it carries every change made since 0.2.2, listed here, with their database migrations: back up the database before upgrading, and read the lines that begin with Upgrade.

- Memory: the image limits glibc's malloc to two arenas (`MALLOC_ARENA_MAX=2`). On a library of about 5,000 titles the process held about 900 MiB after a day, growing one 64 MiB arena at a time; with the limit it holds under 400 MiB. An installation that sets `MALLOC_ARENA_MAX` itself keeps its value.
- Upgrade, Compose: Meilisearch upgrades its data in place when its image changes (`MEILI_UPGRADE_DB` in `docker-compose.yml`). This release moves Meilisearch from 1.58 to 1.60, and 1.60 refuses 1.58's data without it: take the new `docker-compose.yml` with the new image. A compose file kept from 0.2.2 leaves search on Singularr's built-in index until the `search` volume is removed, after which the next index pass refills it.
- Notification channels: a saved password, token or secret goes only to the destination it was saved for. Changing a channel's server, host, port, security or URL asks for its saved secrets again; for an API key, so does changing an email's user, sender or recipients, an ntfy topic, a Telegram chat or Pushover's user key, each as written (`Media` is another topic than `media`; an email domain may differ in case). A host name with a closing dot counts as another destination.
- Notifications resolve their destination before each message and go to the addresses checked, never to loopback, link-local or reserved addresses, Singularr's own listening address or an integration's address and port. A destination on the home network (the private ranges, the server's own addresses and the networks listed in `SINGULARR_HOME_NETWORKS`) is sent to only when the owner set it: a destination an API key set reaches public addresses only, until the owner allows private addresses on the channel. Enabling, renaming or changing the events of a channel keeps who set its destination. A change is checked only when it moves the destination, changes who set it or turns the channel on: turning a channel off, renaming it or changing its events is never refused. See Notifications in the configuration guide.
- Notifications do not go through `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY`. Where only a proxy reaches the internet, deliveries fail and say so, and `singularrd doctor` warns when a proxy variable is set.
- Upgrade: each channel's destination counts as set by whoever added the channel or last changed its destination, as the journal records it. After the upgrade, a channel at a home address whose destination an API key set stops sending until the owner allows private addresses on it, and a channel at loopback (`localhost`), at Singularr's own port or at an integration's address and port stops sending until its destination moves. Such a channel's next delivery fails at once, with the reason on the channel. An ntfy or Gotify server saved with a user or password in its address should be saved again without them: a change that gives such an address is refused.
- Test messages: at most six a minute per caller, and an API key's email test names at most five recipients. An API key reads whether a delivery was sent and when, not the destination's answer. A destination that asks to wait delays its own channel only, and a delivery round starts no new delivery after 15 s.

- A Plex movie or show whose Plex entry lists two ids for one provider (Plex can merge two TMDB entries into one) links to its title again. Any of its ids can find the title, and a title with an id for that provider must hold one of the listed ones. When its ids find two titles it links to neither, and such an item never adds a title or changes a title's details. Before, every id of such an item was ignored, so its title did not read In Plex.

- Processing places files only through the placement worker. An import an earlier version sent to Radarr or Sonarr and that has not run yet is withdrawn after the upgrade, also when Tdarr does not answer, and its run needs a new plan. Without the placement worker, flows that replace or move a file do not start and nothing replaces a library file.
- A plan is refused when its output name gives Radarr or Sonarr no quality, or another than planned, and a run completes once the manager records the planned quality. Output running time must match the source's within 0.1%, at most two seconds.
- Retry waits while a Tdarr worker is on the file, and a retry of an import needs no Tdarr. A processing import cannot be settled by hand, and a queued file cannot be settled by hand while its check is pending.
- The processing queue lists the replaced originals the placement worker keeps and the outputs of failed runs, with their size. Set **Replaced originals kept** to release each original that long after the manager confirmed its replacement. A file date or permission change on a placed file no longer holds its run open, and a run waiting for write access or the placement worker reads its whole output once, not at every pass.

- Download clients: `QBIT_ACCESS=act` or `SABNZBD_ACCESS=act` (or `access: act` on the client in the instance file), which changed nothing before, now allows Add a release (`grab`): a release chosen in a Native search is sent to that client. A grab follows a search of the title within 15 minutes; an API key sends only a release the search accepted, and the owner confirms any other. Set `read`, or list the client's actions without `grab`, to keep it read-only.
- Native automatic search on a movie, an episode or a season's wanted episodes: the Native search of the chosen library and source, the decision's automatic choice, and that release sent to the download client as a grab (`POST /api/v1/titles/{id}/native-search`, for an API key the `acquire` grant with the client's `grab`). The press answers at once with its run, which the page follows (`GET /api/v1/titles/{id}/native-search/{run}`); the run goes on when the page is closed, and the journal keeps each decision. When the decision takes nothing, nothing is sent and the reason is shown. A movie or episode is not searched while a grab of it is open, or while its download client lists the download of a grab of it or cannot be read; the result names that download, with a link to it in Activity. An episode is searched only once it has aired. Prowlarr's indexers are asked as Prowlarr sets them for automatic search.

- Singularr Requests gives each Plex sign-in a client identifier of its own and signs the Plex token out once the account is read. A sign-in starts one session, and sign-out ends only a session that exists. The sign-in limits count each visitor and each IPv6 /48. List every proxy in front of the portal in `SINGULARR_REQUESTS_TRUSTED_PROXY_IPS`: behind a proxy that is not listed, every visitor counts as one, with one allowance of sign-ins and 32 connections for all, so one person who starts sign-ins can keep everyone else from signing in. The portal names such a proxy in its log once. The portal reads a request's form only after checking where it comes from and who sends it.

- Both servers close a connection that sends no first request within 20 s, wait 150 s for a kept-alive connection's next request, give a request's body 20 s (the workspace 60 s), and close a connection whose answer makes no progress for 20 s. They hold at most 32 connections from one address or IPv6 /64, 64 from one IPv6 /48 and 256 from the listed proxies together; when a share or the server is full, a connection that waits between answers gives its place to the new one. A proxy in front of Singularr should keep its idle connections to Singularr under 150 s, and every proxy listed in `SINGULARR_REQUESTS_TRUSTED_PROXY_IPS` must append the client's address to `X-Forwarded-For` or set the header to it.

- On upgrade, run `deploy/requests-role.sql` again (as `postgres`) unless Singularr holds the portal's password: until then the portal does not start. As `postgres` it also takes from every login but Singularr's the advisory locks, temporary tables, large objects and, on a database made before PostgreSQL 15, new tables in `public`. After that only the owner of Singularr's tables, a login that is a member of that role, or a superuser may run Singularr: another login's start stops and says so. A migration's wait for a table another session holds ends after 60 s with a message, and the next start applies it. `singularrd doctor` shows the portal role's state and the listed proxies.

- The owner can approve an individual viewer episode request, import a matching completed Sonarr download, and check when Plex can play it. Requests and Activity identify the episode, and the viewer can follow it in My Requests.

- A fresh owner workspace opens guided setup automatically and remembers the current step across devices. Upgrades keep their usual landing page.
- Owners can save, test, update or disconnect Plex from setup and Settings. The workspace uses the saved connection immediately and retains it across restarts. Deployment-managed connections show their source and remain read-only in the editor.
- Home and Settings open management setup. Choose Singularr Native for the built-in library tools or Connected stack to configure existing services. Each path explains who performs acquisition, what works on a fresh installation, and which capabilities are planned.
- A change of management path keeps every title with its seasons, episodes, editions, requests, plays and processing runs. On the Connected stack, a title Plex lists and no manager tracks stays in the catalog and reads In Plex, also when a manager stops tracking it or the Plex token or address changes. Only the owner can change the path, after a confirmation in Setup or Settings, and the Connected stack needs a configured Radarr or Sonarr.
- Upgrade: Seerr no longer selects the Connected stack; only Radarr or Sonarr does. An installation with Seerr and neither Radarr nor Sonarr moves to Singularr Native, unless a path saved in Setup or Settings or `SINGULARR_MANAGEMENT_PATH` keeps it on the Connected stack. The next Plex pass adds its Plex titles to Singularr's catalog and removes nothing. Singularr keeps the catalog and searches, Seerr still adds its requests and publisher ratings, and Home asks for a download client and an indexer. With `SINGULARR_MANAGEMENT_PATH=connected` or a saved Connected stack and neither Radarr nor Sonarr, Singularr starts and its configuration check says that the Connected stack needs one; Home and Settings link to adding one.
- The workspace opens the Plex request portal at the selected HD movie or individual episode. Unsupported scopes keep their selection and explain how to proceed. An owner can review the request before confirming it in the portal.
- The native viewer title page brings together certification, runtime, cast roles, related titles, ratings and episode availability. Missing artwork keeps the primary action near the top on phones.
- The processing controller supports a stock Tdarr health-check flow. The result names the worker that reported it and preserves the original file.
- Webhook channels support optional HMAC signing and stable delivery identifiers. An example external script verifies delivery signatures and handles retries.

- Movie and show pages, library views, Discover and Requests can show ratings from native data sources, with distinct critic and audience scores. Source selection, rating filters and keyboard-accessible view switches are available in the workspace.
- Processing rules show the files and evidence behind a preview. Manual batches retain progress past protected files, report what was queued, and link to the rule log.
- Webhook retries retain their delivery identifier. A late acknowledgement cannot overwrite a newer attempt.
- Tautulli playback history uses a standalone connector crate. A malformed entry on a full page no longer hides older plays.

- Releases: a version is published once, from `main` or its maintenance line. A release run for a version whose image is in the registry, or whose GitHub release exists, stops before it pushes anything, also when the tag is pushed again on another commit. Each job that pushes or publishes works only with the plan of its own attempt of the run, so a partial re-run stops with "Re-run all jobs", which plans again. A run started by hand on the version's tag with `replace` and a reason publishes it again from the same commit, and the release notes keep the reason with the digest and commit of the image it replaced. In the workflow of a tagged commit that carries these checks, a tag on a commit of neither `main` nor `maintenance/X.Y` is refused before any job may write to the registry; a tag ruleset keeps everyone else's release tags out, and write access to the repository, which is release access, stays with its owner. The dependency audit is a job of every release, and no image is pushed until it passes. The release scripts' and workflows' tests run in CI on every change. [Releases](https://github.com/silenthooligan/singularr/blob/main/docs/releases.md) describes the channels, the maintenance lines and the repository's settings.

### Security

- Upgrade: a proxy listed in `SINGULARR_TRUSTED_PROXY_IPS` now needs `SINGULARR_EDGE_TOKEN`. An installation that runs without the token finds the owner signed out after the upgrade: the workspace shows Sign in, the API answers 401 to the owner, the start logs one line and `singularrd doctor` fails "Edge token". API keys keep working. To sign in again, set `SINGULARR_EDGE_TOKEN` (`openssl rand -hex 32`) and have the proxy send it as `X-Edge-Token` on every request it forwards, replacing any value a client sent.
- Upgrade: the proxy must remove `X-Auth-Request-Email` and `X-Auth-Request-User` from every request it does not sign in itself, such as preflights and a path that lets API keys past its sign-in, and such a path must match `Authorization: Bearer mq_`. Singularr ignores identity headers on OPTIONS, and a request that sends `Authorization` or an identity header twice is no one's.
- Upgrade: the compose file publishes the workspace on `127.0.0.1`. For a proxy on another host, set `SINGULARR_BIND` to the address it reaches. A proxy container of another compose project that reached the port through the host no longer does: join it to Singularr's network or set `SINGULARR_BIND`, then list the address it arrives from. `SINGULARR_TRUSTED_PROXY_IPS` takes single addresses, and the compose network's gateway address can change when the network is made again.
- Upgrade: a change made with the owner's sign-in must come from the workspace's own pages: a browser's write from another site is refused with 403 `singularr.cross_origin`. API keys are not held to this. The proxy passes `Origin` and `Sec-Fetch-Site` through; over plain HTTP behind a proxy that rewrites `Host`, set `SINGULARR_OWNER_URL` to the address the browser uses.
- Upgrade: who is watching now (`GET /api/v1/server/sessions`, and the person and player on Home) needs the `stats` grant. A key that shows it on a dashboard needs that grant.
- Upgrade: `/readyz` answers `ready` or `not ready`, and the health answer without a sign-in holds states and counts only. A monitor that reads the version or the servers' names uses an API key.
- Upgrade: a database address whose query holds a parameter the driver does not read (`sslpassword`, `connect_timeout`) stops the start, which names the parameter. Remove it from the address.
- `SINGULARR_METRICS_TOKEN` makes `/metrics` answer only to that bearer token. Requests to unknown addresses are counted under one label. `CHANGEME`, in any case, stops the start for this token and the edge token, and `singularrd doctor` fails one value for both.
- Only the owner saves the portal's address (`portal.url`).
- Addresses are shown without their user, password or query: in the start's printout, the doctor, Settings and the integrations. A mistyped address is not shown.
- Only a bearer token with the key prefix (`mq_`) is taken for a key; any other leaves the owner's sign-in in force.
- An address that begins with `//` or holds a backslash is no longer redirected.

## 0.2.2 (beta)

- A dedicated placement worker can install verified processing output in selected libraries. The web service reads the library, the worker retains the original, and Radarr or Sonarr rescans the affected title. Existing conversion flows require the [worker setup and flow upgrade](https://github.com/silenthooligan/singularr/blob/v0.2.2/docs/placement-worker.md).
- Processing checks the approved source before staging and compares the primary video packets in the approved source and output before replacement. Audio and cover art cannot extend picture coverage. A separate profile change updates the Radarr quality profile in the current folder.
- Requests to unrecognized API routes now share one HTTP metrics label.
- Maintenance releases publish their versioned images while preserving newer release channels.


## 0.2.1 (beta)

- Search from the movie, show, season, episode or file you are viewing. Choose an automatic manager search or compare releases for that selection.
- Compare results with the selected file. Sort and filter by release facts, inspect the manager's reasons, and follow an accepted grab into the download queue when the client can be identified.
- Record a request for one episode using Plex sign-in. The portal shows partial seasons and identifies each episode in the viewer's history. Episode requests stay scoped to that episode throughout the API and worker.
- The default distribution exposes Plex and its management integrations. Compose creates PostgreSQL and Meilisearch on the application network and keeps their data in the installation's own volumes.
- The workspace searches its PostgreSQL catalog if the search index becomes unavailable and reports the fallback in search status.
- Keyboard users can navigate dialogs and nested menus and return to the originating control. After creating an API key, use **Copy key**, then **Done**. An uncertain response directs you to check the key list before retrying.

## 0.2.0 (beta)

- Processing controller for Tdarr, its first half (#39): flows edited in Singularr (what they apply to, their steps, their output) and written to Tdarr as one flow and one library per queue root, their ids beginning with `singularr-`. Nothing else in Tdarr changes. Apply shows the difference first. A flow changed in Tdarr's screens is Degraded, with Show difference and Restore.
- Runs: a plan with each check's value and verdict, a queue with classes and limits, a folder per run (its `run.json`, the evidence of each step, the result), Retry and Cancel. A run's settings travel in its `run.json`: a new setting needs no Apply, a new step does. The output goes back through the title's manager: an identity check, then an import under the planned name and release group (the name's stream parts read from the output), then the movie's quality profile and root folder where the flow asks. One notification per failed run.
- The controller's smart steps run through a processing toolkit on the Tdarr node, which is not published yet. Basic steps for a stock Tdarr come in 0.3.0 (#42). Runs start from Process; processing rules send through the processing bridge as before.
- Send to processing offers the processing controller's flows beside the bridge's, a group each. Every flow says whether it fits the file and, when it does not, why (its conditions, a check, Needs Apply, an open run of the file); the ones that cannot run fold under one line. The picked flow shows its plan: each check with the file's value, the steps, the output's name and release group, Dual audio. Send starts the run and opens it. `GET /api/v1/processing/options` with the Tdarr worker as `service` answers for the controller's flows.
- Flows pages: one table of every flow (what it applies to, its steps, its state in Tdarr, its runs in 30 days, the size saved) with New flow, Import and Export; a page per flow with Steps, Runs, Tdarr and History. The step editor is drawn from the model, with a setting's overrides by height and kind in one table; a refusal shows at its step, column and field. Save makes a version; History compares the versions and restores one as a new version. Changes not saved stay until saved or discarded. Flows pinned by a folder (`SINGULARR_FLOWS`) are edited after one Import. `GET /api/v1/processing/flows/schema` serves the form.
- TRaSH Guides (#26): the whole catalog for Radarr and Sonarr (custom formats, format groups, quality profiles, size tables, naming) read from the guide repository once a day, each file checked against its git blob id, the last good catalog kept when a read fails. Rules, Guides lists it, read only: a table each, and a drawer per item with its description, specifications, scores, the groups and profiles that hold it and a link to its file. Nothing is imported. Settings `SINGULARR_GUIDES_DOWNLOAD`, `SINGULARR_GUIDES_REPOSITORY`, `SINGULARR_GUIDES_BRANCH`, `SINGULARR_GUIDES_PATH`; routes under `/api/v1/guides`.
- Act outbox: every change Singularr asks of a service (a send to processing, a grab, a search, an import, a removal, a change in Tdarr) is written down before it is sent, sent once and confirmed by reading the service. A double click, a second tab, a retry or a restart sends nothing twice. Write access is checked again at the send.
- A change without a clear answer is Unconfirmed: its release, download or file stays held until the owner marks it done or not sent (attention list). A read that cannot tell decides nothing. A sweep settles a change whose jobs ended without settling it.
- API: `Idempotency-Key` names a change; a repeat under the key answers with that change. `GET /api/v1/acts/{id}`, and `POST` on its `cancel`, `done` and `not-sent`.
- API keys can run authorized actions on acquisitions, processing, libraries and settings. Owners choose grants when creating a key and can narrow each grant by integration and action. The controller verifies delegated authority again when it sends queued work. Retries and manual rule runs record the caller.
- Viewer IP addresses, locations and home or remote network information are available only to the owner. Revoking a key closes its live journal stream. Existing keys retain their prior read and settings access where applicable. Owners manage keys from the API page. The key creation API now accepts `grants` in place of `scopes`.
- Write actions, each read only until allowed: `import-file` (Radarr, Sonarr), `edit` (Radarr); `flow-write`, `library-write`, `flow-remove`, `library-remove`, `enqueue` and `record-remove` (Tdarr, on Singularr's own flows and libraries).
- Failure messages: a refusal shows the service's own words on one line, every other failure one short sentence (No connection, Read-only, Not configured). A down integration says why the same way. No host, status code or path in a toast, a page or a notification: the full error stays on the act and in the log.
- Library by codec: one name per codec from the managers' media info (x265, h265 and HEVC are HEVC; x264, h264 and AVC are H.264), with the bit depth, the dynamic range, the main audio track with its object format (TrueHD Atmos, EAC3 Atmos, DTS:X) and its channels. Movies, Shows and a show's episodes filter by them (a title matches when any of its files does), their searches find them by the other words too (x264, avc, dovi, ddp), and the Video and Audio columns show them. The API's library tables and file records carry them as `media`.
- Tables: one search and one Filter button. The Filter panel holds every facet, each value with its count; the chosen values stay under the toolbar, each cleared by its x.
- Settings: `SINGULARR_FLOWS`, `SINGULARR_FLOWS_SOURCE`, `TDARR_WEB_URL`.
- Dependency audit: cargo-deny checks every crate of `Cargo.lock` each morning and on every change of the dependencies (RustSec advisories, licenses, sources, version requirements). `bash tools/deps-audit.sh` runs the same check.
- Release images signed with Sigstore (keyless), with SLSA build provenance (README, Verify an image). The release with the highest version is the repository's latest release; a version with a suffix (0.2.0-rc.1) is a pre-release and never the latest.
- Migrations 0029 to 0036. An older build does not start on a database that ran them: restore a backup to go back.

## 0.1.3 (beta)

- Job runtime in PostgreSQL: schedules, jobs under leases, markers. Every background pass runs on it. Last runs and results survive a restart. A failing schedule backs off five intervals at most.
- Write access per action of an integration: `<TYPE>_ACCESS` takes `read`, `act` or a list of actions. Integrations show partial write access.
- Health per integration and pass.
- Outbound calls: reads retried with backoff, `Retry-After` honored, a limit of calls in flight per host, a circuit breaker, a size limit per answer.
- Processing rules send a file at most once. A send with no clear answer shows as Unconfirmed.
- Plays: one play per item in a session (autoplay, the next track). A failed reading of the sessions is tried again after 10 s while something plays.
- Download ownership and Radarr's custom formats kept across restarts. A grab history read stops at the records it has.
- Image: `singularrd health` as the health check; ffmpeg and ffprobe (LGPL build, the source as a release of this repository). Compose: Meilisearch as the search.
- Singularr Requests: the portal's database role created from `SINGULARR_REQUESTS_DB_PASSWORD`.
- Crates `singularr-sdk` (connector kinds, manifests, the HTTP layer) and `singularr-platform` (database, journal, job runtime, settings, access).
- Migrations 0022 to 0028. An older build does not start on a database that ran them: restore a backup to go back.

## 0.1.2 (beta)

- Statistics: Overview, History, Users, Libraries, Players, Graphs; shared filters (dates, kind, library, person, media server, player, app, platform, delivery); History sorts every column; a drawer per play.
- Plays record media server and kind, player app and platform with versions, device id, client address, secure and relayed (Plex), bandwidth, source and sent codecs, channels and container, transcode reasons (Jellyfin, Emby).
- Addresses kept by default (Settings, Jobs, Play history, Keep IP addresses); owner only; never logged. Turning the setting off removes them at once. The first full Tautulli read refills past plays' addresses.
- Locations from DB-IP IP to City Lite, looked up on the server. Monthly download on by default (`SINGULARR_GEOIP_DOWNLOAD=off` turns it off); `SINGULARR_GEOIP_PATH` for an operator's file. Without a database: addresses only.
- Settings: `SINGULARR_GEOIP_DOWNLOAD`, `SINGULARR_GEOIP_PATH`, `SINGULARR_DATA_DIR` (default `/data`). Compose: volume `data` at `/data`.
- Migration 0021 (players and streams), backfilled from Tautulli history.

## 0.1.1 (beta)

- Media server layer: Plex, Jellyfin and Emby behind one port; read only; plays recorded from each server's sessions. Emby untested against a real server.
- Download client layer: qBittorrent, Transmission, Deluge, SABnzbd and NZBGet behind one port; read only; usenet jobs in Activity and matched to the managers' queues.
- Settings: `JELLYFIN_*`, `EMBY_*`, `TRANSMISSION_*`, `DELUGE_*`, `SABNZBD_*`, `NZBGET_*`; `SINGULARR_SYNC_DOWNLOADS_SECS` (the older `SINGULARR_SYNC_QBIT_SECS` still works).
- Outbound allowlist: rules per origin and base path; GETs restricted per adapter; strict JSON bodies.
- Singularr Requests refuses to start with any variable named like a secret (`*_API_KEY`, `*_TOKEN`, `*_PASS`).
- Migrations 0019 (download clients) and 0020 (open plays).

## 0.1.0 (beta)

First public release.

- Library: movies, shows, music and home videos; editions and copies; title pages with files, cast and
  crew; calendar of air and release dates.
- Activity: download queue with stage and stuck reason; manager history; wanted list.
- Search and grab through Radarr and Sonarr: Singularr verdict and score beside the manager's; grab;
  import a refused download; remove and blocklist.
- Quality profiles: grouped lists of release groups and traits; release lab; naming previews in the
  managers' conventions.
- Singularr Requests introduced the viewer portal and Plex sign-in. The demo included a single-episode selector.
- Processing: Tdarr flows, workers and libraries; rules that pick files for a flow.
- Statistics: plays from Plex; Tautulli import.
- Notifications per event: Slack, Discord, email, webhooks, ntfy, Telegram, Pushover, Gotify.
- Journal: every change and decision with its actor.
- Access: integrations read only until write access is granted; each adapter sends only its declared
  calls.
