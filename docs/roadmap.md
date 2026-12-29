# Roadmap

Singularr is built to manage a media library from one application. It manages libraries for Plex, reads Jellyfin and Emby beside it, and connects to the managers, indexers and download clients a household already runs.

## Two ways to run a library

**Singularr** manages a movie or show library using Plex, indexers and external download clients. Automatic placement needs its own worker and permissions. **Radarr or Sonarr** can keep managing selected libraries. Review each assignment in **Settings → Libraries** before changing the service that acts.

## Releases

### 0.4.3 beta

Set [household rules](household-requests.md#apply-household-rules) for approvals, season limits and quotas, and choose separate libraries for HD and 4K requests. Preview and roll back a move from Seerr. Viewers can follow, withdraw and report on their own requests.

### 0.4.2 beta

Choose [Plex share enrollment or individual invitations](household-requests.md) for Singularr Requests. Review direct indexer coverage, switch an eligible library between managers and transfer monitoring choices with recovery. Verify one complete delivery before retiring services.

### 0.4.0 beta

The desktop library editor shows which service owns the work. Owners can browse destinations and review supported Radarr changes. The quality editor compares saved and draft rules against releases and held files. Contributions are welcome, especially real-world compatibility reports with private details removed.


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
- **[Jellyfin and Emby](https://github.com/silenthooligan/singularr/milestone/6)** are read beside Plex. Libraries managed for them, and sign-in to Singularr Requests with their accounts, come later.

## Principles

- **Built in:** logic over the library. Profiles and naming, requests, statistics, subtitles,
  retention, download cleanup, notifications and processing rules.
- **Integrated:** engines that run as their own services. Media servers, download clients, the indexer
  manager (Prowlarr or Jackett) and the transcoder (Tdarr). Singularr reads their state and configures and drives
  them through their APIs. Daily work does not need their own interfaces.
- **Access:** every integration starts with read access. A feature that changes a service needs write
  access for that integration (Settings, Integrations). That page lists each kind of change.
- **Adapters:** one layer per kind of service and one adapter per service.
- **Interface text:** [docs/copy.md](copy.md).

## Jobs

Singularr takes over each job separately. Run Singularr beside an existing setup and retire one app at
a time.

| Job | Available in 0.4.3 | Next checks |
|---|---|---|
| Catalog and playback | Plex libraries, movie editions, episode files, sessions and play history. Jellyfin and Emby libraries and sessions | More layouts, managed libraries for Jellyfin and Emby |
| Quality | Profile editor, format and list weights, release comparison, file score and upgrade decision | Verify more release names against owner expectations |
| Search and download | Direct indexers, supported external clients and optional managers | More provider and client combinations |
| Import | Destination mapping, placement checks and recovery for supported movie and episode imports | Large libraries, path mapping and duplicate editions |
| Requests | Plex sign-in, household rules, HD and 4K destinations, viewer updates, a move from Seerr and optional Seerr | Watchlist checks between sign-ins, help from a second person with reports |
| Subtitles | Embedded tracks, separate files and simulated provider results | Language coverage and provider workflows |
| Processing | Manage supported workflows on a separate Tdarr server and node | Validate more worker environments and outputs |
| Manager access | Library switching, monitoring transfer and limited Radarr folder changes | Expand supported edits with review and verification |

## Services

Plex supplies media and playback, and Jellyfin and Emby can be read beside it. TMDB and TVDB can supply metadata. Use an external client such as qBittorrent for downloads. Direct Torznab and Newznab sources can run without Prowlarr or Jackett. Radarr, Sonarr and Seerr remain optional. Tdarr is required only for Tdarr processing features.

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
