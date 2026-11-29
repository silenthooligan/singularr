# Roadmap

Singularr is built to manage a media library from one application. The public edition targets Plex, its managers and download clients. The engine uses service connectors so other editions can select their own services.

## Two ways to run a library

**Singularr Native** starts with Plex and the built-in library tools. On development builds, the first Plex sync populates Movies and Shows from identifiable titles and retains the sections that hold them. Native search, grab, import and request fulfillment are tracked separately from request intake. Owners can grant Requests access to individual Plex accounts on the development build. Native subtitle acquisition, retention and cleanup are later milestones. [Music acquisition without Lidarr](https://github.com/silenthooligan/singularr/issues/68) has its own acceptance criteria.

**Connected stack** brings supported managers, clients and processing workers into the same workspace. Each service owns its files and exposes its supported actions. The same API powers both paths. [Setup and management paths](https://github.com/silenthooligan/singularr/issues/66)

## Releases

**[0.2.0](https://github.com/silenthooligan/singularr/milestone/3) beta**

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
- Scoped program keys for reading and acting through the API. Viewer addresses and locations stay owner-only. [API key grants](https://github.com/silenthooligan/singularr/issues/50)

**[0.2.1](https://github.com/silenthooligan/singularr/milestone/5)**

- Ship the Plex media-server connector and supported management services in the default edition. Record a request for an individual missing episode from the Plex viewer portal. [Plex edition](https://github.com/silenthooligan/singularr/issues/56)
- Find a title's files in one place and inspect release facts during interactive search. [File search](https://github.com/silenthooligan/singularr/issues/45) and [release search](https://github.com/silenthooligan/singularr/issues/46)
- Complete API key creation with a one-time copy screen and a keyboard-accessible return to the key list. [Key creation](https://github.com/silenthooligan/singularr/issues/58)
- Keep catalog searches available during index failures and make dialogs keyboard accessible. [Search fallback](https://github.com/silenthooligan/singularr/issues/51) and [dialog navigation](https://github.com/silenthooligan/singularr/issues/52)

### 0.3.0 is the Plex MVP

The release milestone covers both installation paths. A new owner should be able to sign in and connect Plex, a viewer should be able to request exactly one episode, and the owner should be able to follow it through import to playback. Verify the following journeys on the standard Compose package. [0.3.0 milestone](https://github.com/silenthooligan/singularr/milestone/4)

- **Set up a new library.** Sign in without requiring an authentication proxy, connect Plex from the wizard, and admit or revoke a Plex viewer. [Owner sign-in](https://github.com/silenthooligan/singularr/issues/18) · [Connection editor](https://github.com/silenthooligan/singularr/issues/76) · [Viewer access](https://github.com/silenthooligan/singularr/issues/67)
- **Run Native.** Catalog movies and shows, search indexers, download, verify and import a file, then fulfill the original request. Exercise this path with Plex and a download client, with no movie, show or request manager installed. [Catalog](https://github.com/silenthooligan/singularr/issues/20) · [Search](https://github.com/silenthooligan/singularr/issues/12) · [Import](https://github.com/silenthooligan/singularr/issues/13) · [Fulfillment](https://github.com/silenthooligan/singularr/issues/14)
- **Run Connected.** Follow the same request through the service responsible for each step. Keep movie and show Activity distinguishable, preserve the episode selection and display the upstream result. [Requests](https://github.com/silenthooligan/singularr/issues/47)
- **Recover the installation.** Review each service’s media paths and capacity in **Activity → Storage** before an import. The remaining recovery check is to restore a backup on a clean installation and verify its contents. [Storage checks](https://github.com/silenthooligan/singularr/issues/74) · [Verified restore](https://github.com/silenthooligan/singularr/issues/73)

The milestone also includes the existing processing, metadata and platform work.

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
- Show Rotten Tomatoes critics and audience, IMDb, TMDB, and other supplied ratings on movies and shows. Include provider attribution on title details, poster preferences, sortable and filterable library columns, Discover and the viewer portal. [Ratings](https://github.com/silenthooligan/singularr/issues/48)
- Guide new owners through a resumable setup, from the management choice to a review of their actual connections. [First-run wizard](https://github.com/silenthooligan/singularr/issues/72)
- Follow a requested movie, season or single episode through approval, acquisition and availability. [Request fulfillment](https://github.com/silenthooligan/singularr/issues/47)
- Review the owner and viewer journeys, automation and connector boundaries against runnable builds. [Product review and verification](https://github.com/silenthooligan/singularr/issues/62)
- Connect demand-based triggers, signed webhooks and optional user scripts to the same actions exposed by the API. [Automation](https://github.com/silenthooligan/singularr/issues/53) and [webhook delivery ownership](https://github.com/silenthooligan/singularr/issues/55)

## Milestones

- **[Product launch](https://github.com/silenthooligan/singularr/milestone/2):** every job on the roadmap
  is native: subtitles, retention, download cleanup, collections and gaps. A light theme and documentation at singularr.org. [Documentation](https://github.com/silenthooligan/singularr/issues/49)
- **[Alternate media server editions](https://github.com/silenthooligan/singularr/milestone/6)** tracks separate distributions.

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

| Job | Done today by | 0.2.1 (beta) | Planned |
|---|---|---|---|
| Library: titles, editions, copies | Radarr, Sonarr | read from the managers and the media server | Singularr's own catalog (stage 3) |
| Quality profiles, lists and naming ([profiles.md](profiles.md)) | custom formats, profiles, naming screens | Singularr's rules score every release; the managers apply their own; the TRaSH Guides read in Rules, Guides | the guide's items imported into Singularr's rules; Singularr's rules only (stage 3) |
| Search and grab | Radarr, Sonarr | through the managers, with Singularr's verdict beside theirs | through indexers and download clients directly (stage 2) |
| Import, renaming and upgrades | Radarr, Sonarr, import scripts | the managers | Singularr places, names, verifies and upgrades files (stage 2) |
| Requests | Seerr | The portal records movies, seasons and individual episodes. Owners can import a matching Sonarr episode and confirm availability in Plex | Fulfillment from Singularr (stage 3) |
| Play statistics | Tautulli | recorded from each media server's sessions, with a Tautulli import | |
| Notifications | Notifiarr, Apprise | built in since 0.1 | |
| Processing | import scripts, Tdarr's own screens | flows built in Singularr and run on Tdarr: Apply, runs started by hand, the output handed back through the managers. Rules send through the processing bridge | rules start runs, import checks as rules, every manager and plain folders, basic steps for a stock Tdarr (0.3.0) |
| Subtitles | Bazarr | | stage 4 |
| Retention | Maintainerr | | stage 4 |
| Download cleanup | Cleanuparr | reported | acted on (stage 4) |
| Collections and gaps | Gaps | | stage 4 |
| Sign-in and first-run setup | an authenticating proxy | | built in (before 1.0) |

## Services

| Kind | Current beta | Next |
|---|---|---|
| Media servers and players | The published image ships Plex for libraries, items, sessions, plays, images and viewer sign-in. | Additional media servers can use the same port in separate distributions. |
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
