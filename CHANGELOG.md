# Changelog

Versions follow semantic versioning. Releases before 1.0 are betas. A minor release before 1.0 may
change settings or behavior.

## 0.4.6 (beta)

### Before upgrading

- Back up PostgreSQL, your connection key and your files. Going back means restoring that backup.

### Your files and data

- Your titles, requests and history stay when you disconnect an old service or archive a library ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Archiving a library says first what stays on disk, who manages its titles afterwards, and what stops ([#187](https://github.com/silenthooligan/singularr/pull/187))
- Singularr changes a setting in another service only after you allow it ([#186](https://github.com/silenthooligan/singularr/pull/186))
- **Find services** looks only on Singularr's own network, when you press it. Nothing connects by itself ([#190](https://github.com/silenthooligan/singularr/pull/190))

### New

- **Who does what**: for every job, whether Singularr does it or the service you connected, and how to change that ([#183](https://github.com/silenthooligan/singularr/pull/183))
- A guide to take over from Radarr, Sonarr, Seerr, Bazarr, Maintainerr, Cleanuparr or Tautulli, and a way back. Any of them can keep its job ([#183](https://github.com/silenthooligan/singularr/pull/183))
- The guide turns the old service's own work off and on ([#186](https://github.com/silenthooligan/singularr/pull/186))
- Quality profiles with exactly the points of Radarr or Sonarr, compared for every file first ([#186](https://github.com/silenthooligan/singularr/pull/186), [#189](https://github.com/silenthooligan/singularr/pull/189))
- Connect every service in setup or **Settings → Integrations**, and let Singularr find the ones that already run ([#190](https://github.com/silenthooligan/singularr/pull/190))
- Archive a library, bring it back with its titles, tags and requests, and arrange the sidebar ([#187](https://github.com/silenthooligan/singularr/pull/187))
- A file that runs as long as several episodes can be named for all of them ([#188](https://github.com/silenthooligan/singularr/pull/188))
- The search trial lists the files that would be replaced, before you turn search on ([#185](https://github.com/silenthooligan/singularr/pull/185))
- The files of a failed processing run can be removed on its page ([#185](https://github.com/silenthooligan/singularr/pull/185))
- The settings of the request site and of notifications each have one place ([#183](https://github.com/silenthooligan/singularr/pull/183))

### Fixed

- A search lists every release your indexers send, and the automatic search chooses from all of them. It used to keep 15 per indexer and 60 in all ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Indexers are asked by the title's IMDb, TMDB or TVDB number too, and page by page when they have more ([#191](https://github.com/silenthooligan/singularr/pull/191))
- A download leaves the queue once its import is over. **History** has it, says while it still seeds, and lists imports that were canceled or not needed ([#191](https://github.com/silenthooligan/singularr/pull/191))
- **History** no longer says a file was removed when Radarr or Sonarr only misses it under its old name in a library Singularr manages ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Wanted lists what is missing. What could be better is under **Can be upgraded** ([#191](https://github.com/silenthooligan/singularr/pull/191))
- **Downloads → Wanted** shows the titles of Singularr's own libraries too. It used to say that nothing was wanted. Automatic search takes one row per library, with its settings behind a button ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Buttons, menu entries and checkboxes that could not do anything are gone. A request that waits in Seerr has a button that opens Seerr ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Beside a connected Radarr or Sonarr, each title and file counts once ([#191](https://github.com/silenthooligan/singularr/pull/191))
- **Processing** counts what Singularr's own conversions saved, and says who started each run ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Pages that told you to edit files on the server now lead to the form that connects the service ([#191](https://github.com/silenthooligan/singularr/pull/191))
- **Settings → Integrations → Configuration** no longer says "Not set" for a service you connected on the page ([#191](https://github.com/silenthooligan/singularr/pull/191))
- **Subtitles** has its language choice above the list. The requests overview, People and the sidebar are shorter ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Dates and times follow the format you chose on every page ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Singularr's own requests count in the sidebar, on Home and on a title's page ([#191](https://github.com/silenthooligan/singularr/pull/191))
- A request goes to the only library that can take it. A second library without a folder no longer makes it wait, and approving one no longer asks for a storage check first ([#191](https://github.com/silenthooligan/singularr/pull/191))
- A connected service shows whether it answers ([#191](https://github.com/silenthooligan/singularr/pull/191))
- Files with TrueHD or VC-1 pass the check after processing ([#182](https://github.com/silenthooligan/singularr/pull/182))
- Processed files and new episodes get the right name, and editions keep theirs ([#185](https://github.com/silenthooligan/singularr/pull/185))
- Sign language versions are left out unless a profile wants them ([#184](https://github.com/silenthooligan/singularr/pull/184))
- A file imported while its library is being read stays in the catalog ([#184](https://github.com/silenthooligan/singularr/pull/184))
- A restart keeps the permissions of subtitle services ([#184](https://github.com/silenthooligan/singularr/pull/184))
- A download client no longer needs a way to the indexer ([#185](https://github.com/silenthooligan/singularr/pull/185))
- A release a title already had is not fetched again ([#185](https://github.com/silenthooligan/singularr/pull/185))
- Feeds return to their newest releases, and say so when a source brings nothing for a day ([#185](https://github.com/silenthooligan/singularr/pull/185))
- Languages in episode names count ([#185](https://github.com/silenthooligan/singularr/pull/185))
- A show counts its episodes the same on its card and on its page ([#183](https://github.com/silenthooligan/singularr/pull/183))
- Saving many tags or profiles in a row no longer runs out of memory ([#185](https://github.com/silenthooligan/singularr/pull/185))
- Request emails load a small poster ([#185](https://github.com/silenthooligan/singularr/pull/185))

### Removed

- The built-in bridge to an outside processing script. Use your own Tdarr with the rules in Singularr ([#186](https://github.com/silenthooligan/singularr/pull/186))

## 0.4.5 (beta)

- An API key can have **Full control**: everything the owner can do, including setup, adding libraries, moving them over from Radarr and Sonarr, connecting services, and importing by hand. ([#181](https://github.com/silenthooligan/singularr/pull/181))
- Choose it when you create a key. Keys you already have stay as they are, including those with every area. ([#181](https://github.com/silenthooligan/singularr/pull/181))
- API keys, your sign-in, saved passwords, notifications on your devices and resuming after a restore still need you, signed in. ([#181](https://github.com/silenthooligan/singularr/pull/181))

## 0.4.4 (beta)

### Before upgrading

- Back up PostgreSQL, your connection key and your files. Going back means restoring that backup.
- Singularr Requests now runs in the main container. Take the new `docker-compose.yml`, drop `--profile requests` and run `docker compose up -d --remove-orphans` once. ([#175](https://github.com/silenthooligan/singularr/pull/175))
- The optional Compose files moved to `examples/`: change your command or `COMPOSE_FILE`. ([#179](https://github.com/silenthooligan/singularr/pull/179))

### Your files and data

- Everything automatic starts off. Search has a trial mode. ([#168](https://github.com/silenthooligan/singularr/pull/168))
- Each kind of file change needs its own placement worker switch. ([#168](https://github.com/silenthooligan/singularr/pull/168))
- Replaced and deleted files are kept, for good or for days you set. ([#168](https://github.com/silenthooligan/singularr/pull/168))
- An API key with every area can now change library files and decide requests. ([#171](https://github.com/silenthooligan/singularr/pull/171))

### New

- Automatic search and upgrades within daily limits ([#168](https://github.com/silenthooligan/singularr/pull/168))
- New Prowlarr and Jackett releases, taken as they appear ([#171](https://github.com/silenthooligan/singularr/pull/171), [#172](https://github.com/silenthooligan/singularr/pull/172))
- Import lists ([#172](https://github.com/silenthooligan/singularr/pull/172))
- Move a whole library from Radarr or Sonarr, and back ([#172](https://github.com/silenthooligan/singularr/pull/172))
- Import from any folder, by copy, hard link, symbolic link or move ([#176](https://github.com/silenthooligan/singularr/pull/176))
- **History**: what came in, changed and left ([#176](https://github.com/silenthooligan/singularr/pull/176))
- People who request hear by phone or email, also in your own HTML ([#176](https://github.com/silenthooligan/singularr/pull/176), [#177](https://github.com/silenthooligan/singularr/pull/177))
- Notifications on your devices, Teams, Matrix, Pushbullet and Apprise, with quiet hours and daily summaries ([#175](https://github.com/silenthooligan/singularr/pull/175), [#177](https://github.com/silenthooligan/singularr/pull/177))
- Editions side by side, each with its own profile and upgrades ([#173](https://github.com/silenthooligan/singularr/pull/173), [#177](https://github.com/silenthooligan/singularr/pull/177))
- HD and 4K in one library ([#172](https://github.com/silenthooligan/singularr/pull/172), [#174](https://github.com/silenthooligan/singularr/pull/174))
- Shows missing from TMDB ([#177](https://github.com/silenthooligan/singularr/pull/177))
- Libraries and plays of Jellyfin and Emby (Emby untested) ([#171](https://github.com/silenthooligan/singularr/pull/171), [#172](https://github.com/silenthooligan/singularr/pull/172))
- Subtitles from downloads, OpenSubtitles.com, or your own Whisper or AI service ([#169](https://github.com/silenthooligan/singularr/pull/169), [#170](https://github.com/silenthooligan/singularr/pull/170))
- Processing with Tdarr, on import or by rule, keeping the original ([#172](https://github.com/silenthooligan/singularr/pull/172), [#174](https://github.com/silenthooligan/singularr/pull/174))
- Rules that remove watched or unplayed titles, listed days before ([#170](https://github.com/silenthooligan/singularr/pull/170))
- Cleanup of failed and fake torrents ([#170](https://github.com/silenthooligan/singularr/pull/170), [#171](https://github.com/silenthooligan/singularr/pull/171))

### Fixed

- Sign-in to Singularr Requests failed in Chrome and Edge ([#176](https://github.com/silenthooligan/singularr/pull/176))
- Discover: missing networks, repeated pictures, unreadable logos in light theme ([#178](https://github.com/silenthooligan/singularr/pull/178))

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
