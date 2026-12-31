# Changelog

Versions follow semantic versioning. Releases before 1.0 are betas. A minor release before 1.0 may
change settings or behavior.

## Unreleased

### Before upgrading

- Singularr Requests moved into the main container. Take the new `docker-compose.yml`, drop `--profile requests` from your commands and start once with `docker compose up -d --remove-orphans`: the old `requests` container holds the portal's port until it is removed. The portal's address, port and password stay as they are.

### Your files and data

- Automatic search, the search for subtitles, automatic replacement, the removal of watched or unplayed titles and the removal of replaced files are off until you turn them on, library by library. Renaming, deleting, moving, replacing with a processed file and writing subtitles each need a new switch of the placement worker.
- Every replaced or deleted file is kept until you set a number of days. Then it is removed for good once they pass, and can no longer be brought back.
- An API key with every area can now also change library files and decide requests. Make it a narrower key if it should not.
- `act` access to Transmission, Deluge or NZBGet now lets Singularr send downloads, and remove those it added to Transmission or Deluge. Set `read` to prevent that.

### New

- Singularr serves Singularr Requests itself: one container, with the portal on a port of its own that holds the portal's routes alone and reads the database as the portal's own role. The portal can still run as a process of its own (`SINGULARR_FACE=requests`).
- Singularr reads the folders and files of the libraries it manages itself. A media server is optional: Plex, Jellyfin or Emby play the files and say what was watched. Folders without a title and damaged files are listed at the library.
- A processing rule can work **Through the library**: it takes the files already there, a few at a time, and starts the next one when one is done. A title that gets a tag later is found too.
- A processing rule can ask for files where a dub plays first although the original language is there, and for files with image subtitles
- **Start trial** also works for flows the step runner makes: a separate copy is encoded, verified and shown beside the file in the library, which stays as it is.
- **Language by speech** in a flow listens to a file's audio tracks with your Whisper service, so a dub tagged as the original does not replace it. The run shows each track's tag beside what was heard.
- **Services to connect**: OpenSubtitles.com, a Whisper service and an AI service each have a place under **Settings → Integrations** that says what they add. The owner connects them on the page, tried before they are saved and without a restart. OpenSubtitles.com needs only a user name and password; an API key of your own is optional.
- A title moves to another folder of its library from its page, with everything in it, and back. After a flow gives a movie a profile with a folder of its own, the movie moves there by itself.
- **Automations** lists everything Singularr does by itself on one page: what is on, on trial or off, what it did lately and what needs attention. A rule on request shows the call that starts it from another tool.
- **Step runner**: one plugin for Tdarr, downloaded from **Processing → Flows**, makes the steps Tdarr's own plugins cannot, such as a bitrate cap, a choice by probe, Opus, and tracks by language. It needs no other container.
- Singularr sends downloads to Transmission, Deluge and NZBGet, as it does to qBittorrent and SABnzbd. Download cleanup works with Transmission and Deluge too.
- A library Singularr manages names its files as your Radarr or Sonarr does, colons included, and saves that the first time. Disconnecting the manager later changes no name. **Rules → Naming** shows each template's colon rule.
- **Import methods**: each library takes its files by copy, hard link, symbolic link or move. The library's form says which ones your folders allow. Singularr keeps a download while the library links to it.
- **Import files**, under **History**, brings in videos from any folder you name in `SINGULARR_NATIVE_IMPORT_ROOT`, such as ripped discs. No download client is needed. A title goes in by its files' names, or you match them.
- A download client may name its folders by other paths than Singularr. The first finished download shows where they are, with nothing to set up.
- Finished downloads of Transmission, Deluge and NZBGet can be imported by hand
- Automatic search for missing movies and episodes in libraries Singularr manages, on **Downloads → Wanted**. Each library starts off. A trial records its choices and sends nothing.
- Jackett connects as an indexer manager with `JACKETT_URL` and `JACKETT_API_KEY`. All of its indexers can be searched, on request and by schedule.
- A torrent from Prowlarr or Jackett that nobody shares is not taken.
- Releases are found by every name TMDB lists for a title, however they write its accents, `&` or part number. An episode needs no year unless another known show has the same name.
- **History** has its own place in the sidebar. One list shows what came into your libraries, what changed and what left: downloads, imports by hand, processing, cleanup, Radarr and Sonarr, and files somebody added, renamed or removed in the folders. Each row says how it came about. Filter by event, way and library, and load as far back as it goes.
- **Wanted** and the start page include the libraries Singularr manages, also on a phone and without Radarr or Sonarr
- **Notifications on this device** sends Singularr's notifications straight to a phone, tablet or computer, without Slack or another service. Turn each one on under **Settings → Notifications**. An iPhone or iPad needs Singularr on its Home Screen first. Messages are encrypted for the device.
- People who request can turn on their own devices too, under **My requests** on Singularr Requests. They hear when a request is answered and when it is ready to watch.
- People who request get an email when a request is answered and when it is ready to watch, at the address of their Plex account. Under **Settings → Notifications**, choose the mail server, which updates are told by email and on devices, one of three looks or a template of your own, and the words. Each person can turn it off.
- **Notification rules**: a channel can keep to some libraries or to some people's requests, stay quiet at night, or send one message a day. Problems still arrive at once unless you say otherwise. Microsoft Teams, Matrix, Pushbullet and Apprise are new channels.
- Notifications tell what Singularr itself imported, upgraded or deleted, once per download, and which download needs a hand. **Download failed** is new in a channel's events.
- The automatic search uses its daily searches for missing titles and files below the cutoff quality. A better score alone comes from new releases.
- What a trial of the automatic search chose is asked for at once when the search is turned on, within the daily limit
- **Import lists** adds the missing parts of your collections, TMDB's popular and coming titles, a genre or studio, and public lists of StevenLu and MDBList, within a daily limit. Each library starts off. Excluded titles stay out, and those of Radarr and Sonarr can be taken over.
- A movie can be wanted in several editions, such as Theatrical and Director's Cut. Each is searched for, kept and upgraded by itself, and none replaces another. Choose them on the movie's page.
- A title can have its own quality profile and folder in a library, and a library takes folders from several mounts. One Plex, Jellyfin or Emby library can hold HD and 4K folders.
- Move a whole library's monitoring from Radarr or Sonarr after one review, with each title's profile and folder. Titles that cannot move are listed with the reason, and everything moved can be restored in one step.
- **Discover** on Singularr Requests works without Seerr: its lists come from TMDB
- A title keeps its genres, collection, dates and episode counts without Radarr or Sonarr, and the calendar shows what a library here monitors. TMDB gives them.
- A title keeps the tags Radarr or Sonarr gave it when it moves. **Edit tags** on its page changes them, also those that protect its files from replacement.
- A file keeps the release name, quality and group Radarr or Sonarr recorded after they are disconnected, and with them its score and its protection
- The history of Radarr and Sonarr stays in **History** after they are disconnected
- A title keeps its plays and the day it was added after the media server is disconnected, and a better file does not make it new
- A library Singularr manages has its files read while Radarr or Sonarr stay connected beside it
- New releases of the indexers in Prowlarr or Jackett are read every 10 minutes to once a day and taken as they appear, also on an episode's air date. Choose the indexers under **Integrations → Indexers**.
- A request or a failed download asks the library's live source when no collected release fits, within a daily limit you set
- Automatic search for upgrades, and automatic replacement of a movie or episode file with a better one, within a daily limit
- **Replaced files** lists each original and can bring it back, also after Tdarr or another tool re-encoded or renamed the new file
- Tdarr can process the files of a library Singularr manages, by hand or on each import. The result replaces the file, and the original can be brought back. It needs a new switch of the placement worker.
- A flow can give a movie another quality profile once its file is processed, such as a 1080p profile after scaling down from 4K, in libraries Singularr manages too. It returns with the original file.
- The media server is read again within minutes after Singularr changed its files, not only once an hour
- Kept originals and deleted files are checked every few hours. One that can no longer be restored is shown at once.
- `/metrics` counts every change to your library files, what is kept for recovery, and changes that failed or still wait
- Import a finished download by hand from **Downloads**, or say what its files are when they could not be matched
- A torrent that another tool unpacked in its folder is imported. One with only archives waits ten minutes for that.
- Rename a title's files to your file rule, or delete them, from its page in a library Singularr manages. Subtitles go with their video, and each change can be taken back.
- Write the text subtitles of a download beside its video, named by language. They stay with it when it is renamed or replaced.
- Find missing subtitles on OpenSubtitles.com, by language and minimum score, and download one by hand. Each library starts off. A trial downloads nothing.
- Subtitles found there are compared with the sound of their video. One that runs early or late is corrected, and one for another cut is not taken.
- Read a Jellyfin and an Emby server beside Plex: their libraries, what plays now, and their plays in Statistics from the day they are connected. Each needs an address and an API key. Emby was not tried with a real server.
- **Playback** shows when each running stream started
- Subtitle files are found beside a video whose folder the media server sees under another name
- Connect a Whisper service of your own to make the subtitles nobody offers. It needs only an address.
- Connect an AI service of your own, such as Ollama, to translate a subtitle nobody offers from another one the video has
- The environment can fix what the placement worker, OpenSubtitles.com, Whisper and the AI service may do
- New files and folders are as open as the folder they go into, so a media server outside the worker's group can read them
- An import cut short by a restart starts again by itself when the library was not changed yet
- A weak subtitle is replaced when a clearly better one appears
- A download that turns out to hold a program, no playable video, a disc image or an archive is refused for its title, and another release is searched at once.
- Download cleanup for qBittorrent: give up on stuck torrents and search for another release, and remove failed and finished ones. Each rule starts off.
- An API key can manage library files and decide requests, with two new grants. Other keys made before do not gain them.
- **Cleanup** removes movies and seasons that were watched or not played for a while, by rules you set. Each title is listed days before it goes, can be kept, and can be restored afterwards.

### Fixed

- Singularr Requests takes its own forms again in Chrome and Edge. Signing in, requesting and every other form ended on an empty page (error 403).
- A menu near the edge of the window opens inside it
- A show's monitoring can be moved from Sonarr. Every show was refused before.
- One show that Sonarr gives no complete answer for no longer stops the review of the others. It is listed with the reason.

## 0.4.3 (beta)

### Before upgrading

- Back up PostgreSQL, your connection key and your files. Check that you can restore them. This release changes the schema. Going back means restoring that backup.
- If you manage the Requests database role yourself, reapply [the role grants](https://github.com/silenthooligan/singularr/blob/v0.4.3/deploy/requests-role.sql) after migration. Automatic setup refreshes them at startup.
- Let queued notification email finish first. Email still waiting from an older version is refused and stays in the delivery log.

### Your files and data

- Household rules, 4K requests, email to viewers and Plex Watchlist requests stay off until you set them up. Existing access and approvals stay as they are.
- A delivered request returns to **Needs attention** when Plex no longer lists its files. No replacement is downloaded by itself.
- A move from Seerr copies rules, account numbers and request history into Singularr's database. It leaves Seerr and its queue alone.
- Restoring a backup cancels unsent viewer email. Viewers verify their address and turn on Watchlist requests again.

### New

- Rules for approval, season limits and quotas, for the household, a group or one person
- Separate libraries for HD and 4K requests
- A move from Seerr that you can preview and roll back
- For viewers: updates, email, withdrawing a request, asking for a movie edition, reporting a problem and requests from a Plex Watchlist at sign-in
- **Requests** in the sidebar holds rules, people, reports and settings. Test a rule before you save it.
- Request updates for other applications, through the API or signed webhooks

[Set up household requests](https://github.com/silenthooligan/singularr/blob/v0.4.3/docs/household-requests.md)

## 0.4.2 (beta)

### Before upgrading

- Back up PostgreSQL, your connection key and your files. Check that you can restore them. This release changes the schema. Rolling back requires the matching database backup.
- If you manage the Requests database role yourself, reapply [the role grants](https://github.com/silenthooligan/singularr/blob/v0.4.2/deploy/requests-role.sql) after migration. Automatic setup refreshes them at startup.

### Your files and data

- Open **Requests → Viewer access** to choose who can sign in and where new requests go. Automatic Plex enrollment is off by default.
- Choose **Singularr · Plex shares** to admit viewers who have accepted a share on your synced server. Singularr checks the server at each share-based sign-in. These sessions last up to one hour and requests need manual approval.
- Review inherited Seerr access first. Switching modes signs viewers out. Choosing Singularr stops forwarding new portal requests to Seerr. Removing a Plex share leaves individual grants, approval settings and blocks in effect. Existing Seerr history stays there.

### New

- Open **Settings → Libraries** to switch an eligible library between Singularr and Radarr or Sonarr. Preview **Move monitoring** separately to bring over movie, show, season and episode choices. You can recover the previous choices before editing them.
- Switching does not move files, stop another manager or import its lists, profiles and history. Pause competing automation before transferring control.
- Use **Indexers → Review coverage** to compare movie and episode search support with Prowlarr. Test delivery to your external download client before retiring a source.

[Set up Plex sign-in](https://github.com/silenthooligan/singularr/blob/v0.4.2/docs/household-requests.md)

## 0.4.0 (beta)

### Before upgrading

- Back up PostgreSQL, the connection key and your files. Check that you can restore them. The schema changes. Rolling back requires the matching database backup.
- Review the Compose and [configuration changes](https://github.com/silenthooligan/singularr/blob/v0.4.0/docs/configuration.md). Keep existing managers available while testing one library.

### Your files and data

- Check **Settings → Libraries** to see whether Singularr, Radarr or Sonarr manages each library. Browse folders on the service that owns them.
- With explicit permission, the owner can register an existing Radarr root or change the next destination for one missing movie. Neither action moves existing media. Sonarr folders are read-only.
- File placement and replacement require separate permissions. Review the destination, original and recovery path before confirming a replacement.

### New

- Test a quality profile against two releases or an existing file. See format points, unknown facts, minimums and cutoff decisions before saving.
- Follow movie and episode requests through search, an external download client and import. Inspect subtitles beside each file. Review playback and manage optional Tdarr processing from the workspace.
- Connector authors should supply `kind` on `OutRequest` and `OutboundError::CircuitOpen`. Constructors default to `CallKind::Other`.

### Fixed

- Late webhook replies no longer change expired attempts. Retries keep the delivery ID.
- Backup and doctor create missing backup directories with private permissions.

[Contribute a test or compatibility report](https://github.com/silenthooligan/singularr/blob/v0.4.0/CONTRIBUTING.md).

## 0.3.0 (beta)

### Before upgrading

- Back up PostgreSQL and keep the connection key somewhere else. The database changes, and going back means restoring that backup.
- Take the new Compose file. It adds a volume for backups.
- Unless you sign in through a proxy with `SINGULARR_EDGE_TOKEN`, the next start prints a setup code in the log. You need it to create the owner account.

[All upgrade steps](https://github.com/silenthooligan/singularr/blob/v0.3.0/CHANGELOG.md#030-beta)

### Your files and data

- Singularr can place a finished download in your library. This is off until you allow it. The download stays as it is, and an existing file is never overwritten.
- New commands back up, check and restore the database. A backup is not encrypted: it holds notification secrets and viewing history with network addresses, so keep it private. The connection key is never in it.
- After a restore, nothing is sent to other services until you choose **Resume**. Check the API keys first: one you revoked since the backup works again.
- If a flow was changed in Tdarr, new files wait until you review it.

### Security

- Built-in sign-in with a password and an optional second factor
- Sessions expire, and you can end any of them under **Account**

### New

- Ready-made processing flows for a standard Tdarr
- Requests become **Available** once Plex can open the file
- Automatic search skips a release that failed twice

### Fixed

- Lower memory use
- Smaller fixes to requests, ratings and title pages

## 0.2.3 (beta)

A security release. It also holds everything finished since 0.2.2.

### Before upgrading

- Back up the database. Going back means restoring that backup.
- Take the new Compose file. Search needs it.
- If you sign in through a proxy, set `SINGULARR_EDGE_TOKEN` on both sides, or you will be signed out. API keys keep working.
- The workspace now answers only on its own host. For a proxy on another host, set `SINGULARR_BIND`.
- Run `deploy/requests-role.sql` again unless Singularr holds the portal's password. The request portal does not start without it.
- Notification channels that send to a local address may stop until you review them.

[All upgrade steps](https://github.com/silenthooligan/singularr/blob/v0.2.3/CHANGELOG.md#023-beta)

### Your files and data

- Only the placement worker can replace a library file. Without it, no library file is replaced.
- Imports that were still waiting are withdrawn. Plan them again.
- You choose how long replaced originals are kept.
- `act` access to qBittorrent or SABnzbd now lets Singularr send downloads. Set `read` to prevent that.
- Who is watching now is visible only to you and to API keys with the `stats` grant.

### Security

- Fixes to owner sign-in, notification channels, the request portal and exposed details ([advisories](https://github.com/silenthooligan/singularr/security/advisories))
- Saved passwords and tokens go only to the destination they were saved for
- Limits on slow and excessive connections

### New

- Guided setup, with a choice between Singularr's own tools and your Radarr and Sonarr
- Automatic search without Radarr or Sonarr
- Requests for single episodes, from approval to Plex
- Critic and audience ratings

### Fixed

- Lower memory use
- Smaller fixes to Plex matching, processing and webhooks

## 0.2.2 (beta)

### Your files and data

- A separate placement worker can put processed files in the libraries you choose. It keeps the original.
- Source and output are compared before anything is replaced.
- Existing conversion flows need the [worker setup](https://github.com/silenthooligan/singularr/blob/v0.2.2/docs/placement-worker.md).

### Fixed

- Smaller fixes to metrics and release channels

## 0.2.1 (beta)

### New

- Search from any movie, show, season, episode or file, and compare the results with what you have
- Requests for single episodes
- Compose sets up the database and search, with your data in their own volumes

### Fixed

- Search keeps working when its index is unavailable
- Better keyboard navigation

## 0.2.0 (beta)

### Before upgrading

- Back up the database. Going back means restoring that backup.

### Your files and data

- Singularr records every change to another service first and sends it once. After an unclear answer, the item is held until you decide.
- Changes stay off until you allow them for each service.
- Processed files are checked, then go back to your library through Radarr or Sonarr.
- In Tdarr, Singularr changes only its own flows and libraries.
- Viewers' addresses and locations are visible only to the owner.

### Security

- API keys can be limited to single actions
- Release images are signed, and dependencies are checked daily

### New

- Processing flows for Tdarr, with the plan shown first
- The TRaSH Guides catalog, read only
- Filters by video and audio format

### Fixed

- Shorter, clearer error messages

## 0.1.3 (beta)

### Before upgrading

- Back up the database. Going back means restoring that backup.

### Your files and data

- Processing rules send a file at most once. An unclear answer is shown as **Unconfirmed**.
- You can allow changes one action at a time for each service.

### New

- Background work and its results survive a restart
- A health status for every service

### Fixed

- More reliable connections to other services
- More accurate play history

## 0.1.2 (beta)

### Your data

- Plays now record the player, app, device, network address and stream details.
- Viewers' addresses are kept by default. Only the owner sees them, and they are never logged. Turning off **Keep IP addresses** deletes them at once.
- Locations are looked up on your own server, with a database it downloads monthly. You can turn the download off.

### New

- Statistics for history, users, libraries and players

## 0.1.1 (beta)

### Your files and data

- All media servers and download clients are read only.

### Security

- Singularr can reach only the addresses its connections need
- The request portal does not start if it is given another service's keys

### New

- Jellyfin and Emby beside Plex. Emby is not tested against a real server yet.
- Transmission, Deluge, SABnzbd and NZBGet beside qBittorrent

## 0.1.0 (beta)

The first public release.

### Your files and data

- Every service is read only until you allow changes.
- Every change and decision is recorded, with who made it.

### New

- One library for movies, shows, music and home videos
- Search and grab through Radarr and Sonarr
- Quality profiles
- A request portal with Plex sign-in
- Processing through Tdarr
- Play statistics and notifications
