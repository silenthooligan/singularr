# Roadmap

Singularr is built to manage a media library as one application in place of a set of single-purpose
apps. It is designed for any media server (Plex, Jellyfin, Emby, Kodi) and any download client.

<!-- draft: 0.2.0 counts the Flows pages and the Guides tab as done. Check both once they merge, then remove every draft comment. -->

## Releases

**[0.2.0](https://github.com/silenthooligan/singularr/milestone/3), done:**

- The act outbox: every change Singularr asks of a service is written down first, sent once and
  confirmed by reading the service ([#25](https://github.com/silenthooligan/singularr/issues/25)).
- The Tdarr controller, first half: flows built in Singularr and run on Tdarr, Apply, runs, and the
  output handed back through the title's manager, with the Flows pages
  ([#39](https://github.com/silenthooligan/singularr/issues/39)).
- The TRaSH Guides catalog and a read-only Guides tab
  ([#26](https://github.com/silenthooligan/singularr/issues/26)).
- The dependency audit in CI ([#29](https://github.com/silenthooligan/singularr/issues/29)).
- Signed release images with a record of their build
  ([#28](https://github.com/silenthooligan/singularr/issues/28)).

**[0.3.0](https://github.com/silenthooligan/singularr/milestone/4), next:**

- The Tdarr controller, second half: processing rules start runs and take over from the processing
  bridge one flow at a time, each after a week in shadow; batches; protection. The processing bridge
  is retired then ([#43](https://github.com/silenthooligan/singularr/issues/43)).
- Import checks as Singularr rules, each in shadow before it acts: wrong movie, folder follows
  profile, release profile tags, 4K request
  ([#40](https://github.com/silenthooligan/singularr/issues/40)).
- Processing for every manager integration and for the folders no manager tracks
  ([#41](https://github.com/silenthooligan/singularr/issues/41)).
- Basic steps for a stock Tdarr, built from Tdarr's Community plugins, beside the smart steps that
  need the processing toolkit on the node ([#42](https://github.com/silenthooligan/singularr/issues/42)).

## Milestones

- **[MVP](https://github.com/silenthooligan/singularr/milestone/1):** Singularr runs a library without
  Radarr, Sonarr and Seerr. Native search, grab and import, requests fulfilled by Singularr, its own
  catalog, built-in sign-in and first-run setup, and viewer sign-in on every supported media server. A
  new install needs no sign-in proxy.
- **[Product launch](https://github.com/silenthooligan/singularr/milestone/2):** every job on the roadmap
  is native: subtitles, retention, download cleanup, collections and gaps. Kodi as a player and a light
  theme.

## Principles

- **Built in:** logic over the library. Profiles and naming, requests, statistics, subtitles,
  retention, download cleanup, notifications and processing rules.
- **Integrated:** engines that run as their own services. Media servers, download clients, the indexer
  manager (Prowlarr) and the transcoder (Tdarr). Singularr reads their state and configures and drives
  them through their APIs. Daily work does not need their own interfaces.
- **Access:** every integration starts with read access. A feature that changes a service needs write
  access for that integration (Settings, Integrations). That page lists each kind of change.
- **Adapters:** one layer per kind of service and one adapter per service.
- **Interface text:** [docs/copy.md](copy.md).

## Jobs

Singularr takes over each job separately. Run Singularr beside an existing setup and retire one app at
a time.

| Job | Done today by | 0.2.0 (beta) | Planned |
|---|---|---|---|
| Library: titles, editions, copies | Radarr, Sonarr | read from the managers and the media server | Singularr's own catalog (stage 3) |
| Quality profiles, lists and naming ([profiles.md](profiles.md)) | custom formats, profiles, naming screens | Singularr's rules score every release; the managers apply their own; the TRaSH Guides read in Rules, Guides | the guide's items imported into Singularr's rules; Singularr's rules only (stage 3) |
| Search and grab | Radarr, Sonarr | through the managers, with Singularr's verdict beside theirs | through indexers and download clients directly (stage 2) |
| Import, renaming and upgrades | Radarr, Sonarr, import scripts | the managers | Singularr places, names, verifies and upgrades files (stage 2) |
| Requests | Seerr, Jellyseerr | Singularr Requests in front of Seerr | Singularr fulfills them (stage 3) |
| Play statistics | Tautulli | recorded from each media server's sessions, with a Tautulli import | |
| Notifications | Notifiarr, Apprise | in 0.1 | |
| Processing | import scripts, Tdarr's own screens | flows built in Singularr and run on Tdarr: Apply, runs started by hand, the output handed back through the managers. Rules send through the processing bridge | rules start runs, import checks as rules, every manager and plain folders, basic steps for a stock Tdarr (0.3.0) |
| Subtitles | Bazarr | | stage 4 |
| Retention | Maintainerr | | stage 4 |
| Download cleanup | Cleanuparr | reported | acted on (stage 4) |
| Collections and gaps | Gaps | | stage 4 |
| Sign-in and first-run setup | an authenticating proxy | | built in (before 1.0) |

## Services

| Kind | 0.2.0 (beta) | Next |
|---|---|---|
| Media servers and players | Plex: libraries, items, sessions, plays, images, viewer sign-in; Jellyfin and Emby: libraries, items, sessions, plays, images (read only; Emby untested against a real server) | Kodi as a player; viewer sign-in with Jellyfin and Emby |
| Download clients | qBittorrent, Transmission, Deluge, SABnzbd, NZBGet (read only) | write actions for download cleanup (stage 4) |
| Indexers | through the managers | Prowlarr, Jackett, Torznab and Newznab (stage 2) |
| Transcoders | Tdarr: Singularr's own flows and libraries, runs, workers and libraries. Smart steps need the processing toolkit on the node | basic steps for a stock Tdarr (0.3.0); others on the same layer |
| Requests | Seerr | Singularr (stage 3) |
| Metadata | TMDB, TVDB | |

## Features to match

- **Tautulli:** history per person with pauses and percent watched; delivery per stream (direct play,
  direct stream, transcode); platforms and players; home network or outside; concurrent streams;
  graphs by day, hour and weekday; newsletters and notifications on playback.
- **Bazarr:** wanted subtitles per file and language; providers with scores and a minimum score; forced
  and hearing-impaired handling; sync to the audio; upgrades of earlier subtitles; a blocklist.
- **Maintainerr:** rules over plays, age, ratings and requester; a media server collection of the
  titles about to leave; a grace period; exclusions; the action on removal.
- **Cleanuparr:** strikes for stalled, slow, failed-import and metadata-stuck downloads; detection of
  fake or unwanted files in a torrent; removal with or without a blocklist entry; a new search after
  removal; seeding rules by tracker.
