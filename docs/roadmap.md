# Roadmap

Singularr is built to manage a media library from one application. It manages libraries for Plex, Jellyfin and Emby, and connects to the managers, indexers and download clients a household already runs.

## Two ways to run a library

**Singularr** manages a movie or show library using a media server, indexers and external download clients. Automatic placement needs its own worker and permissions. **Radarr or Sonarr** can keep managing selected libraries. Review each assignment in **Settings → Libraries** before changing the service that acts.

## Releases

### 0.4.4 beta

A library Singularr manages can now run by itself: it searches for what is missing, takes better files within a daily limit, imports, renames, finds subtitles and cleans up. Everything automatic starts off, library by library, and a replaced or deleted file can be brought back. Libraries can stand on Plex, Jellyfin or Emby. Move a whole library from Radarr or Sonarr after one review, leave them on, and **Downloads → Compare** shows what they would have taken. Tdarr processes files by rules, with one plugin and no scripts. [Services to connect](connected-services.md) lists what each outside service adds.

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

- The Tdarr controller, second half: processing rules start runs; batches; protection
  ([#43](https://github.com/silenthooligan/singularr/issues/43)).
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
- **[Jellyfin and Emby](https://github.com/silenthooligan/singularr/milestone/6)** can hold managed libraries since 0.4.4. Sign-in to Singularr Requests with their accounts comes later. Emby was not tried with a real server.

## Principles

- **Built in:** logic over the library. Profiles and naming, requests, statistics, subtitles,
  retention, download cleanup, notifications and processing rules.
- **Integrated:** engines that run as their own services. Media servers, download clients, the indexer
  manager (Prowlarr or Jackett), the transcoder (Tdarr), and a Whisper or AI service for subtitles. Singularr reads their state and configures and drives
  them through their APIs. Daily work does not need their own interfaces.
- **Access:** every integration starts with read access. A feature that changes a service needs write
  access for that integration (Settings, Integrations). That page lists each kind of change.
- **Adapters:** one layer per kind of service and one adapter per service.
- **Interface text:** [docs/copy.md](copy.md).

## Jobs

Singularr takes over each job separately. Run Singularr beside an existing setup and retire one app at
a time.

| Job | Available in 0.4.6 | Next checks |
|---|---|---|
| Catalog and playback | Libraries, episode files, sessions and play history of Plex, Jellyfin and Emby. Editions with a profile and upgrades of their own. Shows TMDB does not list | A match corrected by hand, more layouts, a real Emby server, notifications on playback |
| Quality | Profile editor, a profile for one title, format and list weights, release comparison, automatic upgrades within a daily limit. Profiles taken over from Radarr or Sonarr with their exact points | Verify more release names against owner expectations |
| Search and download | Search on request, by schedule and as releases appear, through Prowlarr, Jackett or direct indexers, also for several editions of a movie, and import lists. qBittorrent, Transmission, Deluge, SABnzbd and NZBGet. Another release after a failed or refused download | A delay before a download |
| Import | Checked imports of movies and episodes by copy, hard link, symbolic link or move, from a download client or any folder. Rename, move and delete, each with a way back | Duplicate editions |
| Requests | Plex sign-in, household rules, HD and 4K destinations, updates by email or on a person's own device, a move from Seerr and optional Seerr | Watchlist checks between sign-ins, help from a second person with reports |
| Subtitles | From the download, OpenSubtitles.com, Whisper or an AI service, timed to the sound, replaced when better | More providers, files other tools wrote |
| Cleanup | Rules for watched and unplayed titles, and for stuck, failed and finished torrents. Rules taken over from Maintainerr and Cleanuparr | Rules by rating, a collection of what leaves, usenet downloads |
| Processing | Flows on a separate Tdarr server and node, started on import, through a library, on request or from another tool. The step runner, trials, and a track's language confirmed by its speech | Encoders other than NVENC and software, more worker environments |
| Other services | Each can keep its job. A guide for each of the seven to take it over, with a way back. Connected on the page, found on your own network | Change their settings from Singularr |

## Services

Plex, Jellyfin and Emby supply media and playback. TMDB supplies metadata. TVDB or TVmaze stands in for a show TMDB does not list. Use an external client such as qBittorrent for downloads. Direct Torznab and Newznab sources can run without Prowlarr or Jackett. Radarr, Sonarr and Seerr remain optional. Tdarr is required only for Tdarr processing features.

## Features to match

Still open, by the application a household may run today:

- **Tautulli:** newsletters and notifications on playback.
- **Radarr and Sonarr:** a delay before a download, changes to several titles at once.
- **Bazarr:** more providers; the timing of subtitles other tools wrote.
- **Maintainerr:** rules by rating or size; a media server collection of the titles about to leave.
- **Cleanuparr:** a least speed; seeding rules by tracker; usenet downloads.
