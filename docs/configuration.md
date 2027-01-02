# Configuration

Singularr reads its settings from the environment. With Docker Compose they are in `.env` (start from
`.env.example`). An empty value counts as unset. An integration without its key is skipped with a
warning. Settings that have a place on the Settings page are saved there when the environment leaves
them unset.

## First visit

Sign in as the owner and open Home. On a new installation Setup opens automatically. A saved step is available when you return. Existing installations keep their usual start page. Viewers use the Requests portal.

Choose **Manage with Singularr** for a new workspace. Connect an external download client and at least one indexer, and a media server for playback. Configure each library and review the result. Choose **Keep Radarr or Sonarr** to start with existing managers. Add the relevant instances in **Settings → Integrations** and leave writes disabled while comparing results.

The owner session can read progress at `GET /api/v1/setup`. To save a step, send the last observed step and the new step in `PATCH /api/v1/setup`, for example `{"from":"server","step":"downloads"}` (Singularr) or `{"from":"server","step":"integrations"}` (Radarr or Sonarr). When leaving Management, you can save the choice in that same request with `{"from":"path","step":"server","managementPath":"native"}`. Omit `managementPath` to keep the active choice. Without a configured Radarr or Sonarr, `"managementPath":"connected"` returns HTTP 422 and saves neither the path nor the step. A conflicting update from another browser returns HTTP 409 with the current step and preserves the accepted choice. Completing the wizard leaves the manual Setup page available.

### Check one title on desktop

Start with a single library and a title you know. Keep a [verified backup](backup.md#check-a-backup) and a separate copy of the files before changing who manages the library.

| Task | Singularr | Radarr or Sonarr |
|---|---|---|
| Choose a profile | Open **Settings → Libraries** and select **Edit library** or **Use Singularr**. Choose a destination and a default quality profile. | Choose **Edit assignment**, the exact manager and its profile. Review the manager's own cutoff and permissions before sending work. |
| Find a missing episode | Open **Downloads → Wanted**. Open the show and check the season, episode and monitoring state. | Open **Downloads → Wanted**, which lists the manager's titles too. Check the same episode in the mapped library. |
| Inspect subtitles | Open the file details. Check embedded tracks and separate subtitle files independently. | Check the same details. Missing track information can mean the file has not been inspected. |
| Understand a rejection | In interactive search open the release details. Check the failed condition, then **Rules → How scoring works**. A high score cannot override a failed requirement. | Compare the manager's verdict with the Singularr score. Changing a local rule does not change the manager's rules. |
| Find a failed delivery | Open **Requests → Needs attention** and select **Manage**. Follow the attempt into **History**. | Open the receipt under **Requests → Needs attention**. Check the decision in Seerr and the job in the responsible manager before attempting another request. |
| Locate a viewer | **Playback → Now playing** shows current viewers. From a delivery use the watch history link for a single episode or the whole show. | The same playback views use media server data. An empty watch history says nothing about whether the library has a file. |

**Retry import** checks the existing download again and may place missing files. **Retry request** checks for a failed import first and may start a new search. **Search again** looks for another release. Check the destination and existing attempts first. Available actions depend on the state of the job and the caller's permissions.

### Connect Plex from setup

Open the **Media server** step and enter the server address as Singularr reaches it and a Plex token. Save the connection, then test it. Library sections appear after a successful sync. Both management paths use the same connection. The owner can return to **Settings → Integrations** to update or disconnect it.

The owner API exposes `GET`, `PUT` and `DELETE` on `/api/v1/integrations/plex/connection`. Read the current revision before a change and include it in the write. If another session has edited the connection, reload its current values before retrying. Responses report whether a token is present. Enter a new token when changing the server address.

A connection defined in the environment or instance file stays under the deployment's control, including a partially configured entry. To let Setup manage a previously pinned connection, clear its Plex connection variables or remove its instance-file entry and recreate the owner service. Older sample environments prefilled `PLEX_URL`; on a new installation using that sample, clear it before the first start if you want to use the editor.

<a id="browse-a-native-plex-library"></a>

### Browse a Plex library managed by Singularr

After connecting Plex to Singularr, open **Movies** or **Shows**. Titles with a TMDB identity appear after the first full library sync. Use the library filter to select a section. The same holds for a Jellyfin or Emby server when no Plex server is connected. A title held in two sections appears once and lists both locations.

Until Singularr has read a library's own folders, its files are listed as the server reported them. A series may be present while individual episodes still need verification. Viewers can open the episode picker and request a specific episode. A library that Radarr or Sonarr manages keeps using that manager for monitoring and file information, also when Singularr manages another library beside it.

When Singularr manages your media, each library keeps its own monitoring for a movie, a whole show, a season or an episode. The owner sets it on the title page: **Monitor** for a title outside the catalog, then the **Monitored** switch beside each library, season and episode. A choice for a show covers its regular seasons, and a choice for a season covers its episodes, until a narrower choice replaces it. Specials stay unmonitored until you choose them. Each scope reads one state: Unmonitored, Not released or Not aired, Missing, In Plex or Unverified when Plex holds it and its file has not been read, Can be upgraded, or Available. A change records the choice in the journal and starts no search or download. The owner API exposes `GET` and `PUT` on `/api/v1/titles/{id}/monitoring`, where `{id}` is `movie-<tmdb>` or `show-<tmdb>`. Choose **Unmonitored** on Movies or Shows to list the titles no library monitors.

A title can have its own quality profile in a library. Choose it under **Profile** beside its switch, or together with the library when you press **Monitor**. Searches, upgrades and imports of that title then use it, and every other title keeps the library's. A library with several folders also offers **Folder**: where a new folder for the title is made. An existing title folder stays where it is, and changing either setting moves and downloads nothing. This is how one media server library holds an HD and a 4K folder. The owner API takes both on `PUT /api/v1/titles/{id}/profile`. An API key can change the profile but not the folder.

### Back up a saved connection

PostgreSQL holds the encrypted Plex credential. By default the owner service keeps its encryption key at `/data/connection.key` in the `data` volume. Back up that key with the database and restore the original key before starting a recovered installation. Configure all owner replicas with the same Plex deployment settings. When owner replicas use separate data volumes, provide the same `SINGULARR_CONNECTION_KEY` to each. The value is a 32-byte key represented by 64 hexadecimal characters. Back up that deployment key when you supply it yourself.

[Back up and restore](backup.md) lists what else to keep and gives the steps: a backup, a move to a new host, a restore and its check.

## Management path

**Setup → Management** and **Settings → General** set the workspace default. An installation with no manager starts with Singularr. A configured Radarr or Sonarr selects external managers by default. A saved choice can outlast a connection. If you see **Needs a configured Radarr or Sonarr**, configure one or review the default. Only an owner can change it.

Open **Settings → Libraries** to verify the manager of each library. Movies can use Singularr or Radarr. Shows can use Singularr or Sonarr. You can keep one manager while you evaluate another library in Singularr. A change of default leaves library assignments, files and permissions in place. Review any pending jobs, monitoring and overlaps before a switch. Do not run competing automation against the same folder.

### Add, arrange and archive libraries

Each library has its own entry in the sidebar, under the name you give it. **Add library** under **Settings → Libraries** makes one for movies, shows, music, home videos or other videos. You can have several of each, apart from music, which has one. **Manage library** under an entry opens its settings.

**Arrange sidebar** on the same page sets the order and which libraries show. It is the same in every browser. A hidden library keeps working.

**Archive library**, in a library's details, takes it out of Singularr without touching a file:

- Movies and shows that no other library or service has leave the catalog, and Singularr stops following them. Searching, upgrades, subtitles and imports stop for that library. The confirmation gives the numbers first and asks for the library's name.
- Files, folders, the media server and your notes on recordings stay as they are. A download under way finishes in the download client and waits there.
- The library moves to **Archived libraries** at the end of the page. **Bring back** returns it with its folders, profile, titles, tags, release records and history. It is refused when another library uses its folder or its media server section by then.

### Switch a library between Singularr and Radarr or Sonarr

**Singularr** is the built-in manager. Earlier versions called it Native. Choose **Settings → Libraries → Switch manager** under the current manager, or expand a library in the sidebar and choose **Manage library → Switch manager**. This choice applies to one movie or show library.

1. Back up both setups. Check downloads and imports in both apps. For a linked section, use **Compare** to review available inventory and monitoring differences. Pause competing automation before enabling a second importer.
2. Choose **Use Singularr** to pick a local quality profile, download category and destination. Confirm the server folder mapping. Check **Indexers**, **Download clients** and the placement worker before starting any work.
3. For the reverse direction, choose **Use Radarr** for movies or **Use Sonarr** for shows. Connect the service if prompted, then return to the same library. Choose the exact instance and its mapped profile. If no matching profile is available, open **Rules → Quality profiles**, edit the matching profile and find **Target → Manager profiles**. Saved Singularr destinations and download category stay inactive while the external manager handles imports.
4. Choose **Review switch** and verify the library, manager, profile and destination. Confirm the switch, then check **Managed by**. To reverse it, repeat the steps with the previous manager and profile.

The assignment changes inside Singularr. Files and existing title records stay in place. Singularr reads the library from its own folders as soon as you save it, whatever the workspace default is. It knows then what the library holds, what is missing and what can be upgraded. While the previous manager still lists the same files, the totals count each file once. Wait until that first reading is complete before turning on scheduled search. A search for a title or file from another manager is unavailable in the selected library. Check the destination manager's catalog before relying on it. Switching managers alone leaves rules, monitoring, history, permissions and automation unchanged. Verify monitoring and folder ownership before resuming automation. Keep the previous manager available for recovery.

**Set up Singularr** on an external catalog creates a separate library. If the matching media server section already appears in Libraries, switch that section instead. A separate library does not transfer the catalog.

### Move monitoring to Singularr

1. Keep the manager connected for read access. Back up first and pause competing importers and automation. Switch one library to Singularr, or create a separate Singularr library for a trial. Give it the folders that hold its files, link it to its library on the media server if there is one, and wait for its files to appear under **Libraries**.
2. Under **Settings → Libraries**, select the Singularr library and choose **Move monitoring**. Pick the source instance and library.
3. Choose **Review the whole library**. Singularr reads every title from the manager in batches of 500 movies or 10 shows and changes nothing. The review shows how many titles can move, how many of them are monitored, and three lists:
   - **Without a file here:** monitored titles the new library has no file for. They count as missing once automatic searches are on. If most titles are listed, the library reads another folder than the manager does: correct that first.
   - **Staying with the manager:** titles that cannot move now, each with the reason. A title that is still downloading or importing stays. A finished torrent that only seeds does not hold anything up.
   - **Changes to know about:** for example specials that stay off because the two databases number them differently.
   Under **Quality profiles**, each profile of the manager is matched with one here. Titles whose profile differs from the library's get it as their own, and titles outside the library's first folder keep their folder. A profile left at the library's follows the library.
4. Once competing automation is paused, confirm **Move**. Each batch is saved on its own. You can stop after a batch, and a lost connection does no harm: what moved stays moved, and the next review takes the rest. A title that changed since the review stays and is counted.
5. To move only some titles, filter by title or TMDB ID under **Or choose titles** and use **Review choices**, up to 500 movies or 10 shows together.
6. Only monitoring, profiles and folders of titles in the selected Singularr library change. The history of Radarr and Sonarr is copied while they are connected and stays under **Downloads → History** afterwards. Review lists, exclusions, custom formats, naming rules, cutoffs, files and requests separately. Then turn off automatic searches in the manager before you turn them on in Singularr, so that one of the two downloads and not both.

A disabled series stays off. Future regular seasons turn on only when Sonarr explicitly monitors all new items. Sonarr counts episodes by TVDB and Singularr by TMDB. The numbers have to match only where they decide something: a season switched differently from its show, or episodes switched one by one. Those episodes each need matching TMDB and TVDB identities. A show monitored as a whole moves without them.

**Recovery** lists every saved batch. **Review recovery** returns one batch to the previous Singularr choices, profiles and folders, including the absence of a choice, and **Restore every batch** does so for everything moved from the selected manager. Later edits prevent a restore from overwriting newer decisions. Choose **End recovery** and confirm **Keep current choices** to retire an obsolete batch and allow another transfer. This permanently removes its undo option. Recovery can run without the old manager. It cannot undo downloads or file changes.

### Browse and change a folder

**Singularr** uses mounted paths. In the library editor, choose **Browse folders** and a destination. Where a media server plays the library, confirm the folder as that server sees it. **Save in Singularr** saves the local library definition. A container administrator must mount additional roots before you can select them.

**Radarr folders** and **Sonarr folders** read from the selected service. A path in one container can mean something different in another. Sonarr folder access is read-only. To register an existing folder in Radarr, the owner needs the `manage-folders` grant for that instance. Browse outside existing roots and review the path before choosing **Save to Radarr**. This adds a root and leaves existing assignments in place.

For a missing movie, open the title from the specific Radarr library and choose **Change movie folder**. Select another accessible root. This also requires `edit`. Singularr checks identity, occupancy and the movie record before saving and reads the result back. The action changes the future import path for that movie only. It does not move files, rename an existing root or migrate a collection. If confirmation fails, refresh the manager before attempting another change.

Before disconnecting Prowlarr or Jackett, open **Indexers → Review coverage** on desktop. Choose **Compare** at the manager to read enabled sources. Pair each one with a replacement using the same protocol. Name matches alone do not choose a replacement. Use **Check** on each direct provider to read its advertised movie and episode modes. These checks consume provider allowance. Custom Torznab and Newznab endpoints require separate verification because the address may forward to another service.

The built-in provider adapters supply search results only. Keep a working source for downloads until you verify a grab through a direct endpoint. Try a movie and an individual episode in each library. Check automated searches, collection limits, category filters and the external download client separately. Closing the comparison discards the temporary matches. It never changes a provider, manager or library.

Both paths include Plex playback statistics. Choose **Integrations → Playback history** to import earlier plays from Tautulli with its read-only connector. Both paths can read which indexers support movies and episodes, their Prowlarr sync profiles and any temporary outage. Byparr and FlareSolverr are external indexer helpers managed by their own stack.

### Check storage before an import

Open **Settings → Libraries** or **Downloads → Storage** to check folder visibility. For a Singularr-managed library, set the movie and show mounts and the source of completed downloads in `.env`, then choose each library's destination folders under its mount in **Settings → Libraries**. The completed downloads folder shows on each download client. Each value is an absolute path as seen by the Singularr workspace container.

A kind with several folders on different mounts lists them all, separated by commas. For example, `SINGULARR_NATIVE_MOVIE_ROOT=/library/movies,/library/movies-4k` lets one movie library take folders from both. No folder in the list may lie inside another. Mount each one as below and add it to the worker's `roots.json`.

```dotenv
SINGULARR_NATIVE_MOVIE_ROOT=/library/movies
SINGULARR_NATIVE_SHOW_ROOT=/library/shows
SINGULARR_NATIVE_DOWNLOAD_ROOT=/downloads/complete
```

To import videos no download client brought, such as ripped discs or files from another machine, name their folders in `SINGULARR_NATIVE_IMPORT_ROOT`, separated by commas. See [Import files from any folder](#import-files-from-any-folder).

A download client in a container of its own can name the same folder by another path, `/data/complete` for example. Leave it as it is. The first finished download shows Singularr where the client's folder lies, by its name and size, and the pair then stands on the client in **Settings → Integrations**. The files must be in the completed downloads folder or in a folder directly below it.

Mount those folders into the `singularr` service. For example, place the following in `compose.storage.yml` alongside the standard `docker-compose.yml`. Replace the three source paths with existing host directories. Singularr only reads them: the [placement worker](#place-a-native-import) is the one process that writes in a library managed by Singularr, so mount all three read-only. Give the container user (UID 10001 in the standard image) read access to those host folders.

```yaml
services:
  singularr:
    volumes:
      - type: bind
        source: /srv/media/movies
        target: /library/movies
        read_only: true
        bind: { create_host_path: false }
      - type: bind
        source: /srv/media/shows
        target: /library/shows
        read_only: true
        bind: { create_host_path: false }
      - type: bind
        source: /srv/downloads/complete
        target: /downloads/complete
        read_only: true
        bind: { create_host_path: false }
```

Apply the selected files with `docker compose -f docker-compose.yml -f compose.storage.yml up -d`. A Connected installation can use the same check to see what each configured service reports in its own container. When a manager's remote path mapping identifies one configured download client by host, Singularr checks whether the remote prefix covers that client's default download folder. Jobs can use another folder. Shared hosts and unresolved aliases leave the association unknown. Compare the physical volumes on the host to confirm both services can reach a completed file. Music, home video, edition scans and Plex library locations are informational.

Use the owner session or an API key with the **Library** read grant for `GET /api/v1/storage/preflight`. To check a specific import size in bytes, use `GET /api/v1/storage/preflight?requiredBytes=1073741824`. The response gives the library, folder purpose and observing service for each entry, plus the available evidence and any next action. Capacity is checked against the library destination. A successful check describes the folder at that instant and does not reserve space.

A manager mapping row includes `mappingAssessment`. Automations can use these stable values. Other rows return `null`.

| Value | Meaning |
| --- | --- |
| `coversDefault` | The manager's remote prefix equals or contains the client's default completed folder. |
| `subfolder` | The prefix covers only a child of the default folder. Check the job's actual folder. |
| `disjoint` | The paths lie on different branches. Check other mappings and job-specific destinations. |
| `unresolvedClient` | The manager's download host could not be linked to a configured client. |
| `ambiguousClient` | Multiple potential clients or completed folders share that host. |
| `uncomparablePath` | A client was identified, but either path was unavailable, invalid or in a different path format. |


<a id="place-a-native-import"></a>

### Place an import with Singularr

Singularr examines a completed download, matches and decides each file and names its slot in the library. The placement worker then places each file. It makes a missing title or season folder (with the worker's group, and as open to others as the folder it goes into), copies the download's file into the empty slot (a clone where the filesystem can make one) and never changes the download. Singularr then reads the placed file back through its own read-only mount: it must be a regular file of the download's size whose sampled print (sixteen blocks of 1 MiB) matches the download's. It records the worker's receipt, which holds the SHA-256 the worker verified before installing the file. Activity shows the import as Importing, with the file at Placing and then Placed.

The worker sees the download root and the movie and show mounts at the same container paths as the workspace: the values of `SINGULARR_NATIVE_DOWNLOAD_ROOT`, `SINGULARR_NATIVE_MOVIE_ROOT` and `SINGULARR_NATIVE_SHOW_ROOT`, so each library's destination folders lie under its mount for both. List the mounts as `libraries` and the download root as `staging` in the worker's `roots.json`:

```json
{"libraries":["/library/movies","/library/shows"],"staging":["/downloads/complete"]}
```

For example, place the following in `compose.native.yml` with the `compose.storage.yml` above, and apply both with `docker compose -f docker-compose.yml -f compose.storage.yml -f compose.native.yml up -d`. The worker mounts the libraries with write access and the downloads read-only. Set `SINGULARR_PLACEMENT_UID` and `SINGULARR_PLACEMENT_GID` in `.env` to the library's owner and group. Singularr joins that group to read the placed files, and Plex and every other reader of the libraries need it too. The worker also joins group `10001`: the image gives its socket folder, `/run/singularr-placement`, to that group with mode `2770`, so the worker can create its socket there whatever user it runs as.

```yaml
services:
  singularr:
    group_add: ["${SINGULARR_PLACEMENT_GID:-10001}"]
    environment:
      SINGULARR_PLACEMENT_SOCKET: /run/singularr-placement/worker.sock
    volumes:
      - placement-ipc:/run/singularr-placement:ro

  placement-worker:
    image: ghcr.io/silenthooligan/singularr:${SINGULARR_VERSION:-beta}
    command: [/app/singularrd, placement-worker]
    restart: unless-stopped
    read_only: true
    network_mode: none
    user: "${SINGULARR_PLACEMENT_UID:-10001}:${SINGULARR_PLACEMENT_GID:-10001}"
    group_add: ["10001"]
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    environment:
      SINGULARR_PLACEMENT_CONFIG: /etc/singularr-placement/roots.json
      SINGULARR_PLACEMENT_SOCKET: /run/singularr-placement/worker.sock
    configs:
      - source: placement-roots
        target: /etc/singularr-placement/roots.json
    volumes:
      - placement-ipc:/run/singularr-placement
      - type: bind
        source: /srv/media/movies
        target: /library/movies
        bind: { create_host_path: false }
      - type: bind
        source: /srv/media/shows
        target: /library/shows
        bind: { create_host_path: false }
      - type: bind
        source: /srv/downloads/complete
        target: /downloads/complete
        read_only: true
        bind: { create_host_path: false }
    healthcheck:
      test: [CMD, /app/singularrd, placement-health]
      interval: 30s
      timeout: 5s
      retries: 3

configs:
  placement-roots:
    file: ./roots.json

volumes:
  placement-ipc:
```

Then open **Settings → Integrations → Placement worker** and select **Test**. The list asks the worker each time it is read, so the worker shows as down while it does not answer. Its action **Place a download's file in a library** is read-only until you switch it to write access. Only the owner can switch it on, or `SINGULARR_PLACEMENT_ACCESS=place` in the environment; an API key with settings access cannot. Until then each import waits at Named with the reason Read-only.

- A movie file with less than 70% of the movie's running time is refused. The release is blocked for that movie, another one is looked for, and the notice gives both times. Movies under an hour are not checked.
- An episode whose title is still **TBA** gets a name without one. The rename review offers the title once it is known.
- A file goes only into an empty slot. An import whose slot another file holds waits with **Name in use**.
- Before each placement, the worker checks that it can read the download and write to the library, that the volume has room for the file and that at most the title and season folders are missing. A refusal holds the import with the worker's reason and nothing is written.
- Keep the destination on the same mount as its library root. If a folder inside the library is mounted separately, add that mount as a separate library root. The worker checks mount IDs when Linux provides them, including for bind mounts. Without mount IDs it checks device numbers only, so a bind mount on the same device can pass this check and fail when the worker links the file.
- If the worker reports **Placement mount changed**, verify the library and its recovery folder point to the intended mount. Restore that mount before restarting the worker. A pending job stays in its journal while the mounts disagree. Restart can recognize a published copy or resume recovery after displacement. For an unpublished file the controller can retry automatically. After three refusals, review the cause before selecting Retry. Keep the source and journal intact.
- The placement is sent once. After a restart of either process, Singularr asks the worker for the same placement's receipt, and the worker answers with the file it placed: one file and one receipt, whichever process stopped.
- The placed file has one name. The worker keeps a small record of each placement in `.singularr-recovery` inside the library, but no second name or copy of the file, so deleting the file from the library frees its space. A hard link or a symbolic link is the exception: the space is free once the download client has deleted its file too.
- A download that changed after it was examined is examined again and placed as it is. Each file stands for itself: a file already placed keeps its place and its receipt, and only the files that changed are examined again. When the download is then removed, the import fails with **Download removed** and its timeline says which files were placed and which were not; the placed files stay in the library.
- A placed file that reads back otherwise stays where it is, and the import fails with **Placed file differs** once no other file of it is being placed. The files placed beside it keep their receipts.
- A grab asked for with an API key is placed only while the key's **Acquire** grant includes the placement worker's `place` action. A key that lacks it leaves the import waiting with **Not in the key's grants**. A key's Retry of an import needs that action too, unless the import is already placed, and so does a key's **Use current settings** while the import is Decided or Named.
- Mount the downloads and the library at the same paths in Singularr and in the worker. The download client may use other paths.

<a id="copy-or-hard-link"></a>

#### Import methods

**Settings → Libraries → Imported files** says how files get into the library. The form says when a method is not possible for the folders you chose, and from where. If a method turns out not to be possible, the import waits and says so. Singularr never uses another one instead.

| Method | Space while a torrent is shared | The download's file | Choose it when |
| --- | --- | --- | --- |
| **Copy** (default) | Twice. Once on ZFS, Btrfs and XFS where the file system can share the data blocks | Stays | Downloads and library are on different disks, or you are not sure |
| **Hard link** | Once, on every Linux file system | Stays, and is the same file | Both are on one file system and you share torrents |
| **Symbolic link** | Once, across disks and servers | Stays, and must never go | The downloads stay where they are for good, such as on a large archive or a remote mount |
| **Move** | Once | Leaves the download folder | You do not share, or the files are your own |

**Hard link** has two conditions:

- The downloads and the library are one mount in the worker. Two mounts of the same disk count as two, so mount their common parent once. The worker then needs write access to that parent. For example, mount `/srv/media` at `/media` and list the folders in `roots.json`:

  ```json
  {"libraries": ["/media/movies", "/media/shows"], "staging": ["/media/downloads"]}
  ```

- The worker owns the downloaded files, or may read and write them. The simplest way is to run it as the user of the download client.

Both names are one file. The library's file keeps the owner and permissions the download client gave it, so Plex and the other readers need access to those. Whatever changes the file under one name changes it under the other. Do not let another program edit the library's files in place while the torrent is shared. Singularr always puts a new file in place of the old one, so its own processing and upgrades leave the torrent as it was. The file it replaces is kept as a copy of its own, and that copy is what comes back if you undo the replacement.

**Symbolic link** puts a link in the library that holds the download's full path, as the worker sees it:

- Everything that reads the library must see the downloads at that same path: Singularr, Plex, Jellyfin or Emby, and Tdarr. Mount the downloads folder into each of them, read-only is enough. A program without it shows the title as missing.
- The download is the only copy. Singularr's own cleanup keeps a download while the library links to it or a replaced link is still kept. A download removed in the client itself, or by another program, leaves a **Broken link**. The library lists it, and a new import may take its place.
- Singularr follows only links to files below the folders it is given.

**Move** takes the file out of the folder it came from:

- The worker needs write access to that folder. Mount it without `read_only` in the worker. Singularr itself still only reads.
- A torrent that still seeds is not touched. The import waits with **Moved once the torrent stops seeding**.
- Between two mounts the worker copies the file, checks the copy in the library and only then removes the source.
- Only the video leaves. Its subtitles are copied. They, other files and empty folders stay behind.

<a id="import-files-from-any-folder"></a>

#### Import files from any folder

**History → Import files** brings in videos whatever put them there: a ripped disc, a folder from another machine, or a download Singularr did not ask for. No download client is needed. Only the owner sees the page.

1. Name the folders in `.env`. The completed downloads folder is always offered.

   ```dotenv
   SINGULARR_NATIVE_IMPORT_ROOT=/import/ripped,/import/old-disk
   ```

2. Mount each one at the same path in Singularr, read-only, and in the placement worker. The worker needs write access only if you want to move files. Add each folder to `staging` in the worker's `roots.json`:

   ```json
   {"libraries":["/library/movies","/library/shows"],"staging":["/downloads/complete","/import/ripped","/import/old-disk"]}
   ```

3. Open **History → Import files** and go to the folder. Each title is listed with its files, by what their names say. Tick the titles and choose **Import**. **Match files** or **Choose title** is there for a name that does not say enough.

You can choose another method for these files than their library has. **Source, if no name says it** tells Singularr where files with plain names came from, for example **Blu-ray** for your own rips. Files you import this way go in even if the library's quality profile would not download them, but never in place of a file the library already has. A better one waits for your review. A file that changed within the last minute counts as still being copied. Files a client is still downloading cannot be imported.

#### After the import

Once each file is placed, Singularr reads it in the library's folder: what is in it, which title it is and the subtitle files beside it. The import then closes as **In the library** and its request is Available. No media server is needed for that. When the library is linked to one (Plex, Jellyfin or Emby), Singularr asks it to scan the new file's folder, once the integration's action **Scan a library folder** has write access in **Settings → Integrations**. Jellyfin and Emby do not know the folder of a library that never held a title: for its first files, all of the server's libraries are scanned.

### How a library is read

Singularr reads the folders of every movie and show library it manages itself: when a library is saved, after its own changes, and every hour (`SINGULARR_LIBRARY_SCAN_SECS`, 600 seconds or more). Each video is opened once, and again only when it changes. The first reading of a large library takes a while. Until it is complete, the library shows what Radarr, Sonarr or the linked media server reported.

- **Which title a folder is** comes from an ID in its name such as `{tmdb-603}`, from Radarr or Sonarr where one lists the same file, from its name and year, and at last from TMDB. A folder that stays without a title is listed at the library in **Settings → Libraries**. Choose its title there, or leave the folder out. The files are not touched.
- **A file that cannot be read**, because it is damaged or its permissions do not allow it, is listed at the library with the reason.
- **Extras** in folders such as `Featurettes`, `Trailers` or `Extras`, samples and hidden folders are left out.
- **A folder that is suddenly empty**, as when its disk is not mounted, takes nothing away. The library then shows **Scan not applied** with the counts. Choose **Apply scan** when the files are really gone.
- **A linked media server** plays the files and says what was watched. It does not decide what a file is.

The media server often sees the library under another path than Singularr does, for example when it runs in its own container. So each destination folder of a movie or show library names its **server folder**: the same folder as the media server sees it. In **Settings → Libraries**, open the library, link its media server section if it has one, and choose each destination's server folder from the section's folders. The list holds the destination's own path when the server lists it, and that is the default. A scan then asks for the folder below the server folder, such as `/data/movies/Film (1999)` for a file Singularr placed in `/library/movies/Film (1999)`. A server folder outside the section's folders is refused when you save. A destination without a server folder (**Whole section**) has the server scan the whole section. An API key's **Scan again** needs its **Acquire** grant to include the server's `scan` action.

A library on Jellyfin or Emby differs in two points. A server that only plays files another server's library already holds brings in no titles of its own: with Plex connected, link a library to the Jellyfin or Emby section to have it read. Posters and the household's sign-in to Requests come from Plex only.

### Connect an external download client

Open **Download clients** in the sidebar and choose **Add download client** beside the heading. Enter its address as Singularr reaches it, with its user name and password or its API key, and select **Test and connect**. [What each service asks for](connected-services.md#connect-a-service) is listed with the other services. An existing connection keeps its queue identity, so edit it in place when changing credentials.

The page connects one client of each kind. A second qBittorrent, for example, is added in the instance file.

| What you want | Where to do it | How to check it |
| --- | --- | --- |
| Send a torrent or Usenet download | Run qBittorrent, Transmission or Deluge for torrents, SABnzbd or NZBGet for Usenet, and enable its web interface. Connect it on the page, then allow **Submit a release** under **Access**. | Open the service under **Settings → Integrations** and run **Test**. |
| Read an existing queue | Choose the matching client and leave its actions off: Singularr shows the queue and sends nothing. | Confirm the service reports the expected queue. |
| Configure a client on the server instead | Its variables are listed under [Integrations](#integrations), and a second client of a kind goes into the instance file. Set the real address, uncomment the user line if needed and keep the credential in the workspace environment. Recreate the workspace with its usual Compose files. | Confirm the service appears with the expected ID. Test checks the connection. Send access is a separate choice. |
| Verify a Singularr library | Under **Who handles downloads?**, select the library. Check the protocol, category and completed folder. Review the import destination and placement worker. | Confirm that one importer owns the destination. Try a single approved release in an isolated library. |
| Keep Radarr or Sonarr | Set up the download client in that manager. A direct Singularr connection can show the queue. | Check **Managed by** before enabling automation. |

Use a fresh ID when adding a new service. The desktop configuration example fixes access to read-only. Before changing that setting, check saved permissions for the ID. Reusing an ID can restore previous permissions. If adding Radarr or Sonarr, remove an explicit `SINGULARR_MANAGEMENT_PATH=native` from the server or change it to `connected` before restarting. A default saved in the workspace can stay in place.

### Give someone access to Requests

For an independent portal, set the viewer site's `SINGULARR_TMDB_TOKEN` for search and episode selection. To move from Seerr, [follow the guide](household-requests.md#move-requests-from-seerr). In **Requests > Request site**, choose **Singularr, for everyone on your Plex server** or **Singularr, for people you allow**. Both stop new portal requests from going to Seerr. [Check movie and series destinations](household-requests.md#check-request-destinations) before enabling delivery. Review inherited access and existing individual approvals before confirming. Changing the policy ends current viewer sessions.

To enroll viewers automatically, connect Plex, sync a movie or show library and confirm the server under Request site. Choose **Copy link** and share the separate HTTPS viewer site. Each viewer chooses **Sign in with Plex**. A verified server share starts a session for up to one hour. Shared viewers start with manual approval. When the owner enables [household rules](household-requests.md#apply-household-rules), those rules govern new Singularr requests from shared and invited viewers. Individual grants bypass the share check and can retain automatic approval and sessions of up to 30 days even if the share is removed. Blocks take precedence. Use **Revoke access** to block someone immediately. With automatic enrollment off, the portal shows the viewer their numeric account ID so the owner can grant access individually.

Choose **Seerr** to keep requests there. While it takes them, **Keep access without Seerr** gives the chosen viewer an independent grant and leaves existing forwarding permissions unchanged. Follow the [household checks](household-requests.md#invite-one-plex-viewer) before retiring a service.

The workspace owner can list access with `GET /api/v1/requests/viewers` and update one Plex account with `PUT /api/v1/requests/viewers/{plex_account_id}`. Send `{"allowed":true,"displayName":"Movie fan"}` to grant access or `{"allowed":false}` to revoke it. The display name is optional. These routes require the owner session.

### Handle an episode request

A viewer can choose an individual episode from its season page and track it in **My Requests**. With a connected Sonarr, open **Requests → Shows**, review the episode, and select a completed download. Sonarr needs import permission and a matching TVDB episode identifier. Singularr checks the file, its source download and its native episode identity before reporting the import. **Check Plex availability** verifies the episode in the connected library, including when the server uses a different episode order. Owners can use the same Plex check for media they already hold.

For the equivalent API flow, read `GET /api/v1/requests/intents?scope=episode`, then `GET /api/v1/requests/intents/{id}/episode`. The detail returns the current state and permitted actions. Post to its `/approve`, `/import` or `/verify` endpoint. Send the selected candidate’s `downloadId` and `selection` to import. A changed offer returns HTTP 409 and requires the owner to review the new choice.

A Radarr or Sonarr connection with its required address and credentials selects external managers by default, including a named connection in the instance file. Seerr selects no path: it supplies requests and publisher ratings on either one. Existing instances retain their connections and permissions. To pin either path, set `SINGULARR_MANAGEMENT_PATH=native` or `connected` in `.env` and recreate the workspace service. An explicit native pin with a manager configuration stops startup and reports the conflict before any jobs start.

`GET /api/v1/settings` returns `general.managementPath` with its active value, source and editability. On an editable installation, the owner can send `{"values":{"general.managementPath":"native"}}` to `PATCH /api/v1/settings`. An API key receives HTTP 403 for this field, on any installation. A change to `connected` without a configured Radarr or Sonarr returns HTTP 422; the active value sent again is accepted. `GET /api/v1/integrations` lists the installed services and the actions available to the caller.

## The server

| Setting | Default | Meaning |
|---|---|---|
| `POSTGRES_PASSWORD` | required | Password for the database created by Compose. Generate it with `openssl rand -hex 32` to get a value that can be inserted directly into the connection URL. Singularr connects to the `db` service and applies migrations at startup. |
| `SINGULARR_DB_MAX_CONNECTIONS` | 10 | the size of two of the server's pools, `main` and `fenced`. Every pool and the most connections the server holds: Database connections, below |
| `SINGULARR_REQUESTS_DB_PASSWORD` | unset | the password of the portal's database role, letters and digits only (`openssl rand -hex 32`). Set, each start creates the role when it is missing and gives it the grants of `app/deploy/requests-role.sql` again, and with the portal's address (`SINGULARR_REQUESTS_PUBLIC_URL`) the server serves the portal itself, signed in to its database as that role ([Singularr Requests](#singularr-requests)). The password reaches PostgreSQL as a SCRAM-SHA-256 verifier. No statement holds the password itself. Creating the role needs CREATEROLE (the compose file's database user has it). Without it the start logs one warning naming the script and goes on. Unset, a role that already serves the site gets the grants of the running version at each start and keeps its password. No other role is touched |
| `SINGULARR_REQUESTS_DB_ROLE` | `singularr_requests`, or the login of `SINGULARR_REQUESTS_DATABASE_URL` | the portal role's name: lowercase letters, digits and `_`. The server signs the portal in as this role. An existing role is taken only when it looks like a portal role: it logs in, holds no power and no membership, has no member but Singularr's login, and owns neither the database nor anything in the schema `public`. Otherwise the start logs one warning and leaves it alone |
| `SINGULARR_LISTEN` | `0.0.0.0:3000` | the address the server listens on |
| `SINGULARR_REQUESTS_LISTEN` | `0.0.0.0:3001` | the address the server serves Singularr Requests on: a port of its own, with the portal's routes alone. `off`: this process does not serve the portal. The compose file publishes it as `SINGULARR_REQUESTS_PORT` (7302). A value that is neither an address nor `off` stops the start |
| `SINGULARR_HOME_NETWORKS` | unset | the home's own networks beyond the private ranges, separated by commas: a global IPv6 prefix such as `2001:db8:5:6::/64`, a public IPv4 address or range of the home's own. A notification destination there counts as one on the home network (Notifications, below). A network that cannot be read stops the start; `singularrd doctor` names it |
| `SINGULARR_FACE` | `owner` | `requests` starts Singularr Requests alone, as a process of its own ([below](#singularr-requests)). The server serves the portal itself without it |
| `SINGULARR_WORKSPACE_NAME`, `SINGULARR_PORTAL_NAME` | `Singularr`, `Singularr Requests` | the names shown in the workspace and the portal |
| `SINGULARR_OWNER_URL` | unset | the workspace's public address, linked for the owner on the portal |
| `SINGULARR_REQUESTS_PUBLIC_URL` | unset | the portal's public address: linked from the workspace, and the address the server serves the portal for. An `https://` origin without a path. An address saved in Settings alone links the portal and serves nothing |
| `SINGULARR_SIGN_OUT_URL` | unset | the target of the workspace's Sign out (the sign-in proxy's sign-out address) |
| `SINGULARR_INSTANCE` | unset | an instance file (`singularr.toml`) with workspace names and integrations beyond the environment's (below) |
| `SINGULARR_DATA_DIR` | `/data` | the owner data folder. It contains the local connection encryption key when generated, the downloaded location database and the media tools' scratch files (`scratch`). The compose file mounts the volume `data` there. The image creates `/data` owned by uid 10001: a new volume starts out writable. `singularrd doctor` writes a file there and removes it (`Data folder`). No [queue root](#check-file-health-with-stock-tdarr) lies inside it on its own volume or holds it; a volume mounted below it is apart |
| `SINGULARR_BACKUP_DIR` | `/backups` | the folder `singularrd backup` writes each backup to, as a folder of its own ([Back up and restore](backup.md)). The compose file mounts the volume `backups` there. The image creates `/backups` owned by uid 10001: a new volume starts out writable. `singularrd doctor` writes a file there and removes it (`Backups`). No [queue root](#check-file-health-with-stock-tdarr) lies inside it on its own volume or holds it; a volume mounted below it is apart |
| `SINGULARR_PG_BIN` | unset | the folder of `pg_dump` and `pg_restore` for `singularrd backup`, `restore` and `restore-check`. Unset, they are found on `PATH`: the image carries PostgreSQL 19's at `/usr/local/bin`. A database server of a later major version needs its own |
| `RUST_LOG` | `info` | log filter |
| `TZ` | `UTC` | time zone of the container |

The image's health check is the binary's own: `singularrd health` asks `/readyz` at
`SINGULARR_LISTEN`. It exits 0 when the server is ready, else 1. Singularr is ready when the database
answers and the migrations are applied, and, while it serves Singularr Requests, when the portal's
database role can read its views. Singularr Requests as a process of its own
(`SINGULARR_FACE=requests`) is ready when its database role can read its views. The call goes straight to the listen address: a proxy set in
the environment (`HTTP_PROXY`, `ALL_PROXY`) does not carry it. The image holds no curl.
`docker exec <container> /app/singularrd health` asks the same.

`/healthz`, `/readyz` and `GET /api/v1/health` need no sign-in, so they answer in fixed words and
numbers: `/readyz` says `ready` or `not ready` (the reason goes to the log), and the health answer
without a sign-in or a key gives each part's state and its counts, with each integration's id and
times of its last pass. The owner or any key, one without grants too, also reads the version, the
policy and each integration's version, library and server name. No one reads why a call failed
there.

### Database connections

Singularr connects to PostgreSQL through pools, each with a most it never passes. The start prints
each pool's most and their sum. For a default install without a Plex server:

```
database pools: main 10, fenced 10, authority 1, runtime 16; at most 37 connections
```

The server's `/metrics` carries one gauge for each pool of the server, 0 for a pool not open now:
`singularr_db_pool_max_connections{pool="main"}`. Singularr Requests serves no `/metrics`. Served by
the server, its pool is the server's `requests` pool, in the server's line and gauge. As a process of
its own, its start prints its line, `database pools: requests 5; at most 5 connections` at the default.

| Pool | Most connections | Serves |
|---|---|---|
| `main` | 10 | `SINGULARR_DB_MAX_CONNECTIONS`. The start, the migrations, the checks of the database and of the Plex connection |
| `fenced` | 10 | `SINGULARR_DB_MAX_CONNECTIONS`. The workspace's requests and the jobs' work. The request intents' listener holds one while it listens |
| `authority` | 1 | the session that holds the workspace's authority over its data |
| `runtime` | 16 | the job runtime: its listener, its tick, its reaper, and 13 connections its workers take turns on. An integration adds workers and no connections |
| `plex-permits` | 16 | with a Plex server: one for each call to Plex at once |
| `requests` | 5 | `SINGULARR_REQUESTS_DB_MAX_CONNECTIONS`: the request site's own pool, as its own database role. In the server's process when it serves the site, or in Singularr Requests' own process, which has no gauge |

The server holds 2 x `SINGULARR_DB_MAX_CONNECTIONS` + 17, and 16 more with a Plex server: 37 at the
defaults, 53 with a Plex server; with Singularr Requests 42 and 58. Integrations added later do not
change these numbers.

On a PostgreSQL that other applications share, set `max_connections` to at least the sum of every
application's most, plus `superuser_reserved_connections` (3 by default) and a few for a backup or
a `psql` session. PostgreSQL's default of 100 leaves 39 for the rest after Singularr and Singularr
Requests at the defaults with a Plex server and the 3 reserved. A pool opens its connections as
they are needed and closes one idle for 10 minutes, so the server holds fewer most of the time.
`singularrd doctor` is a process of its own and opens its own connections while it runs.

## Notifications

Before each message Singularr resolves the channel's destination, checks every address it gets, and sends to
those addresses only. It follows no redirect, and a proxy set in the environment (`HTTP_PROXY`, `HTTPS_PROXY`,
`ALL_PROXY`) does not carry notifications. Where only a proxy reaches the internet, deliveries fail and say that
notifications do not go through the proxy; `singularrd doctor` warns when such a variable is set.

- **Never, whoever sets it:** loopback (`localhost`), link-local, multicast and reserved addresses, the cloud
  platforms' metadata addresses, Singularr's own listening address, and an integration's address and port. A
  name that resolves to no address is refused too.
- **The home network:** the private ranges of RFC 1918, the shared range of RFC 6598, unique local IPv6
  addresses, every address of the server itself at any port, and the networks of `SINGULARR_HOME_NETWORKS`.
  Only a destination the owner set may be there. A destination an API key set, and an API key's test, reach
  public addresses only. A channel shows who set its destination: **Allow private addresses** on the channel (or,
  for a URL kept secret, the URL typed again) saves the destination as the owner's. Enabling, disabling or renaming
  a channel and changing its events keep who set it.
- **Every other address:** anyone who may change notifications.

A destination refused for its address fails its delivery at once, with the reason on the channel. A change is
checked against these rules only when it moves the destination, changes who set it or turns the channel on:
turning a channel off, renaming it or changing its events is never refused. Changing a channel's server, host,
port, security or URL asks for its saved secrets again; for an API key, so does changing an email's user, sender
or recipients, the topic, the chat or Pushover's user key. These are compared as written (`Media` is another topic
than `media`), an email address's domain in any case. A test sends one message: six a minute per caller, and an
API key's email test names at most five recipients. A delivery round starts no new delivery after 15 s; the rest
waits for the next round, with no attempt counted.

What the server cannot see for itself:

- In a container on a bridge network, Singularr sees its container address only, not the host's global IPv6
  prefix or the home's public IPv4 address. List those in `SINGULARR_HOME_NETWORKS`, and update the list when the
  provider changes them; until then, a destination at one of them counts as public.
- An integration at a public name is recognized by its name and port. The same service under its IP address or
  another name counts as any public destination.

## Check file health with stock Tdarr

In **Processing → Flows**, choose **New flow → Stock Tdarr health check**. Quick scans the file with HandBrake. Thorough decodes FFmpeg's selected streams on the CPU. Both modes keep the original file and record a per-file verdict. Without a toolkit launcher, a flow whose steps Tdarr's own plugins can make also converts files: see [Convert with Tdarr's own plugins](#convert-with-tdarrs-own-plugins).

1. Connect Tdarr in Settings. Enable sync and at least one CPU transcode worker on a node. The native health plugin runs inside a transcode flow. Singularr verifies the installed Community `inputFile` and `runHealthCheck` plugins, their input choices, output port, and minimum server version. The tested combination is Tdarr 3.10.00 with both plugins at 1.0.0.
2. Mount source media read-only at the same absolute paths in Singularr and the Tdarr node. Give Singularr a writable queue directory on the same filesystem as the media. Mount that queue at the same path in the Tdarr server and node. Set up the node's cache directory with write access, and mount it at the same path in Singularr so it can be checked. The queue holds links to source media.
3. In **Settings → Integrations → Processing**, add a queue root: an ID, the queue path and the node's cache path. Each path is absolute, with no `.` or `..` part, on a volume mounted in Singularr; the queue path's volume is writable. Neither path lies inside Singularr's data, backups or flows folder on that folder's own volume, or holds one of those folders; a volume mounted below one of them, such as media mounted under `/data`, is apart from it. `SINGULARR_DATA_DIR`, `SINGULARR_BACKUP_DIR` and `SINGULARR_FLOWS` move the folders. Only the owner changes queue roots. Set the library defaults there too: the containers scanned, scanner threads and the ExifTool, MediaInfo and closed caption scans. They make the library Singularr creates in Tdarr. `singularrd doctor` checks each queue root and cache in force and names the setting or file that set it. No flows folder is needed.
4. Save the flow and open its **Tdarr** tab. Review the plugin graph and the library changes before choosing **Apply**. Preview the plan from a title's file before starting. Grant Tdarr the configuration and queue actions requested in the workspace. Singularr checks the plugin contracts again for each file plan and start.
5. A successful run shows **Tdarr check passed**. Open the run for its Verify step and Tdarr job reference. Tdarr uses the decoder's exit status. FFmpeg can recover from damaged packets and return success. A failed native job or a finished job without an explicit successful health result closes as failed.

Name the actual queue folder. A symbolic link as the queue root is refused. A link inside the path is resolved before checking whether queues, caches and application folders overlap. Mounting the same storage at another path does not make it separate. Some NFS exports share a device and report the same filesystem root. If a separate media export appears to overlap the data folder, move the data folder to a different volume with `SINGULARR_DATA_DIR`.

Choose up to 64 distinct container extensions. A leading dot and differences in case do not count. The first occurrence sets the order.

To pin the setup in files instead, set `SINGULARR_FLOWS` to a mounted directory and add the two files below there. The roots and template a controller file names are in force; Settings shows their values as set in the flows folder, read only. What the file leaves out comes from Settings. Singularr reads the controller and its library template before reusing any cached flows. If the controller file or the flows folder cannot be read, no queue root is in force. A missing or unreadable pinned template stays unavailable. Restore access, fix the file or remove the broken pin. The next successful read picks up the available configuration. Set `SINGULARR_FLOWS_SOURCE=saved` to edit flows in the app with a folder set. When using Docker Compose, add the environment and mount entries to the Singularr service in a Compose override, then run `docker compose up -d`.

`_controller.toml`

```toml
library_template = "_library.json"

[[root]]
id = "media"
path = "/media/queue"
cache = "/media/transcode-cache"
```

`_library.json`

```json
{"containerFilter":"mkv,mp4","scannerThreadCount":1,"scanButtons":true,"priority":1,"exifToolScan":true,"mediaInfoScan":true}
```

To exercise both modes against the built image, run `python3 app/tools/test_stock_tdarr.py singularr:local` from the repository on a Linux Docker host. The check creates a temporary catalog, node and synthetic files. It verifies both passing modes, a hard decoding failure, the job reports and the original file digests, a native conversion and a flow of two variants, then removes its containers and volumes.

## See everything that runs by itself

**Automations** in the desktop menu lists what Singularr does without being asked: the automatic searches, import lists, subtitles, processing rules, cleanup and what becomes of downloads. Each row shows its state, when it works, what it does and what it did lately. **Needs attention** shows what is turned on and cannot work, with the reason. A row opens its page. Only the owner sees Automations.

A processing rule can be turned on and off there. A rule set to **On request** shows the call another tool sends to start it, such as a home automation or a script. The API guide has the details.

## Convert with Tdarr's own plugins

Without a toolkit launcher, Singularr writes a flow of Tdarr's Community plugins when every step can be made with them. The flow is no draft, and Apply writes it like any other.

| Step | What Tdarr's plugins do |
|---|---|
| Video | Encode HEVC, H.264 or AV1 at a constant quality on the node's CPU, with a preset where the codec has one (HEVC and H.264: `ultrafast` to `veryslow`), and 10 bits for HEVC and AV1. A scale to 1080p set for 2160p files alone. Copy leaves the video as it is. |
| Audio | Copy the tracks, add one compatible track (its codec, channels and bitrate), and drop lossless tracks by codec and by the DTS-HD MA profile. The added track is made from English audio, else from untagged audio; a file with neither gets none, and its plan says so. |
| Subtitles | Drop image subtitles, or text subtitles, by codec. |
| Container | Write MKV or MP4. |
| Verify | Tdarr's health check, quick or thorough, on the output. |

A setting outside the table needs the [step runner](#add-the-step-runner-to-tdarr), and the flow stays a draft until Tdarr has it: a bitrate cap, a constant QP or a variable bitrate, Dolby Vision kept or with its RPU dropped, an encoder preset of another codec, 10 bits with H.264, a scale for files of 1080p and below (Tdarr's resolution plugin scales a smaller picture up), Opus, audio by language, commentary dropped, a language confirmed by speech, subtitles kept by language, a probe choice and a quality search. A file with Dolby Vision stops a run that encodes its video, unless the step keeps or drops Dolby Vision in the step runner. A run takes no settings chosen for it: change the flow and apply it. The flow editor shows each step as Tdarr's, Singularr's or as needing the step runner; the join of a native flow is Tdarr's.

Apply reads Tdarr's plugin catalog first. Each plugin node takes the newest version this Tdarr runs, and the apply records the Tdarr version and every plugin version. A plugin Tdarr does not offer stops the apply with **Needs the Tdarr plugin** and its name. Each input Singularr writes is held to what the plugin declares at that version, its name, its type and its choices: an input a newer plugin renamed or dropped stops the apply, naming the plugin and the input. The settings are part of what Apply wrote: a flow saved with another setting since needs Apply before it runs again.

Video settings that differ by height, kind or condition make variants: one Tdarr flow per distinct video setting, each with its own library on every queue root, named `singularr-<key>-<variant>` and `singularr-<key>-<variant>-<root>`. A flow of one variant keeps the plain ids. A run is handed to the library of its file's variant. A flow saves with at most 8 variants: more is refused with **Too many variants: use the step runner**. Apply removes only the documents of variants the flow no longer makes. The Tdarr tab compares and restores every variant.

Each run's queue file is named `<name>.source`; a TS, AVI or MPG source keeps its own name, so Tdarr reads its container and gives it timestamps. The graph ends by moving the output beside it, as `<name>.mkv` or `<name>.mp4`, so the output never replaces the queue file. Once Tdarr is done with the file, Singularr writes the run's `result.json` from that output, and the hand-back takes it from there. A retry removes the result and the output of the attempt before it.

A flow saved before these checks can hold a value a save now refuses, such as a preset typed by hand. Plans and Apply refuse it, naming the flow's setting: edit the flow and save it again.

### A smaller file under another quality profile

A movie scaled down to 1080p stays below the cutoff of its 4K profile, and the automatic search would download it in 4K again. In the flow's **Output**, add a quality profile under **After import**. The movie takes that profile with its new file, by the profile's name in Radarr or in Singularr. A plan stops when no such profile exists.

In a library Singularr manages, the change is in **History**. When the profile has a folder of its own there, the movie moves to it, where the placement worker may [move folders](profiles.md#move-a-title-to-another-folder). When you bring the original back, the movie gets the profile it had, unless you chose another one since. Undo the move first. Episodes leave their show's profile as it is.

## Add the step runner to Tdarr

The step runner is one Tdarr plugin that comes with Singularr. It makes the steps Tdarr's own plugins cannot: a video encode with a bitrate cap or by probe, Dolby Vision kept or dropped, Opus, tracks chosen by language, a second track for players that cannot decode the first, commentary dropped, and forced subtitles flagged. It uses the `ffmpeg`, `ffprobe` and `mkvmerge` of the Tdarr node, which Tdarr's own image has. It needs no other container.

1. In **Processing → Flows**, open **More → Step runner** and choose **Download**.
2. Save the file as `index.js` at the path the dialog shows, below the `Plugins` folder of the Tdarr server. In Tdarr's image that is `/app/server/Tdarr/Plugins/FlowPlugins/LocalFlowPlugins/User/singularrStep/1.0.0/index.js`. Tdarr's user must be able to read it.
3. The dialog says **Installed** once Singularr has read Tdarr again. Tdarr finds the file without a restart; if it does not, restart the Tdarr server.
4. Open the flow's **Tdarr** tab and choose **Apply**. Singularr then has every Tdarr node copy the plugin from the server. A node that was off copies it when it starts.

| Topic | What the step runner does |
|---|---|
| Encoder | With hardware `auto` it encodes one frame with NVENC, and uses the CPU when that fails. Quick Sync and VA-API are not used. |
| Output | Matroska. A flow that writes MP4 uses Tdarr's own plugins. |
| Files | It reads the original and writes only in the folder of the run. Singularr places the result. |
| Not made | A quality search. A flow with one needs a launcher in the flows folder. |

To see what a flow makes of a file before it touches the library, choose **Start trial** in **Send to processing**. Singularr encodes and verifies a separate copy, and shows it beside the source and the file in the library now. The copy stays in its run folder, with the parts it was made of, until you choose **Remove files** on the trial. The measurements stay. Only the owner can start a trial, for a flow made with Tdarr's own plugins or with the step runner.

### Drop dubs and keep the original

In a flow that copies the sound, set **Dubs** to **Drop** in the **Audio** step. The original language and the commentary stay, tracks in other languages go. A file whose original language is not known, or not among its tracks, keeps them all.

A flow that finds nothing to change leaves the file alone. The run closes as **Not needed**.

### Choose files with rules

**Processing → Rules** sends files to a flow: on import, or when you run the rule over a library. A rule can ask for the resolution, size, codec, HDR format, release group, profile and these:

| Condition | What it finds |
|---|---|
| Any audio track | A codec on any track but commentary, not only on the default one |
| Extra dubs | A track in another language beside the original |
| Unmarked forced subtitles | A forced subtitle by its name or its few lines, without the forced flag |

Several rules can fit one import. They are tried in the order they were made, and the first that fits takes the file.

### Confirm a language by its speech

A dub is sometimes tagged as the original language, and the original then gets dropped. With **Language by speech** in the flow's **Audio** step, Singularr listens before it hands the file to Tdarr.

1. Connect a [Whisper service](connected-services.md) in **Settings → Integrations**. The integration needs no permission for this: it names a language and writes nothing.
2. Turn on **Language by speech** in the flow and choose **Apply**. Without a connected service the flow stays a draft.

- Three samples of 30 seconds are taken from a track. Singularr listens to as few tracks as the choice needs, and to none when their tags leave no choice.
- What is heard goes before the tag. Where nothing is heard, or the service does not answer, the tag decides and the run goes on.
- The run's **Audio** step shows each track's tag beside what was heard.
- The samples go to the address you set, and nowhere else.

A flow Tdarr's own plugins can make keeps using them. The step runner has a version of its own. The dialog says **Update from** when a flow needs a newer one; download it again and apply the flow.

On a node whose programs are not Tdarr's own, set `SINGULARR_FFMPEG`, `SINGULARR_FFPROBE` or `SINGULARR_MKVMERGE` to their paths in the node's environment. `SINGULARR_ENCODER` set to `nvenc` or `software` skips the trial encode.

## Sign-in

The owner signs in with an email address and a password (built-in sign-in), or through a sign-in proxy.

At the first start, while no owner account exists and no edge token is set, the server prints a setup code in its
log (`docker compose logs singularr`). Open the workspace and enter the code with an email address and a password of
12 characters or more: that makes the owner account and signs in. The code works once. `docker compose exec singularr
/app/singularrd setup-code` prints a new one. For a lost password, `docker compose exec singularr /app/singularrd
reset-password` prints a reset code, valid 30 minutes: on the sign-in page, **Reset password** takes it with a new
password, ends every session and turns the second factor off. Both commands need a database the server of the same
version has started on once; they apply no migration.

The password and every code cross HTTPS, or plain HTTP from the same host or a private network: the sign-in, the
setup and the reset, and on **Account** the password change, the second factor's steps and new recovery codes.
Anything else answers 403 (`singularr.insecure`). Behind a TLS proxy, list the proxy in
`SINGULARR_TRUSTED_PROXY_IPS`. Singularr believes a listed proxy's `X-Forwarded-Proto` for the scheme and the last
address of its `X-Forwarded-For` for the client, so list only a proxy that sets both headers itself. The proxy must
send `X-Forwarded-For`: a listed proxy is never taken for the browser, and without the header sign-in answers 403
(`singularr.insecure`) and says the proxy must send it. A request from a proxy that is not listed cannot be placed,
and sign-in answers 403 too. Without the edge token, a listed proxy's identity headers are refused, and
`singularrd doctor` warns about the missing token.

Repeated wrong attempts slow further attempts from that browser and on the account, up to a bound: nothing locks the
owner out, and a browser that signed in before is not slowed by other people's attempts. Sign-out ends the session on
the server at once. **Account** lists every signed-in session and ends any of them, changes the password (every other
session ends), and turns on a second factor: an authenticator app, with ten recovery codes that each work once. The
sign-in page always shows the optional Code field: enter a code when the second factor is on. The authenticator key
is stored sealed with the connection key (`connection.key` in the data volume, or `SINGULARR_CONNECTION_KEY`), like
the saved credentials. With another connection key in place, a code from the app is refused with that reason; sign
in with a recovery code, or reset the password, then turn the second factor on again.

With `SINGULARR_EDGE_TOKEN` set, the proxy signs the owner in as before: no setup code is made and the pages do not ask
for the password.

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_PASSWORD_SIGN_IN` | `on` | `off` turns the built-in sign-in off: no setup code, and only a sign-in proxy with the edge token or an API key reaches the workspace. Read at the start |
| `SINGULARR_SESSION_IDLE_SECS` | `43200` (12 hours) | a signed-in session ends after this long without use. At least 300 |
| `SINGULARR_SESSION_MAX_SECS` | `2592000` (30 days) | a signed-in session ends this long after sign-in, used or not. At least 3600 |
| `SINGULARR_OWNER_EMAILS` | unset | comma-separated addresses of the owner, for a sign-in proxy |
| `SINGULARR_TRUSTED_PROXY_IPS` | unset | the addresses of the proxy in front of Singularr, each a single address (a range or a host name is skipped). Identity headers from any other peer are ignored. With none set, no identity header is trusted. A listed proxy is believed for `X-Forwarded-For` and `X-Forwarded-Proto`. A TLS proxy in front of the built-in sign-in must be listed and send `X-Forwarded-For`, or sign-in answers 403 (`singularr.insecure`) |
| `SINGULARR_EDGE_TOKEN` | unset | required with a trusted proxy: a shared secret (`openssl rand -hex 32`) the proxy sends as `X-Edge-Token` with every request, replacing any value a client sent. Unset while a proxy is listed, the identity headers are refused: nobody signs in as the owner through the proxy, the start logs it and `singularrd doctor` fails "Edge token" (warns while password sign-in is on). `CHANGEME`, in any case, stops the start |
| `SINGULARR_METRICS_TOKEN` | unset | the bearer token `/metrics` answers to (`Authorization: Bearer <token>`). Unset, `/metrics` answers anyone who reaches the port and `singularrd doctor` warns. `CHANGEME`, in any case, stops the start. Give it a value of its own: the doctor fails the edge token's value here |
| `SINGULARR_BIND` | `127.0.0.1` | read by the compose file, not by Singularr: the host address the workspace's port is published on. Set it to the address a proxy on another host reaches; an IPv6 address goes in brackets (`[::1]`) |

The proxy signs the person in and passes the address in `X-Auth-Request-Email`. That is
oauth2-proxy's header. Authelia, Authentik and Caddy's `forward_auth` can set it too. Programs use API
keys from Settings, API, sent as `Authorization: Bearer <key>`. A key reads. Its grants, chosen when
the owner makes it, say what more it may do: the areas `acquire`, `processing`, `library`, `settings`
and `stats`, or `all`, each whole or narrowed to listed actions of its integrations. Each operation
of the API reference names the grant it needs. A key never makes, widens or revokes a key. A key
made before 0.2.0 keeps what it could do: its `library` scope is the `library` grant, its `settings`
scope the saving of settings.

## Integrations

Start with read access. Review the actions for each instance in **Settings → Integrations**. A setting in the environment or instance file can fix its permissions. Check the active permissions before allowing a viewer's requests to proceed automatically. An approved request can trigger search, download and import without another owner click.

Use a comma-separated list to grant only the actions you need. The broad `act` setting excludes the following actions, which require explicit grants.

- Seerr requires `request` to send a request.
- Radarr requires `manage-folders` to register a root. Changing the destination of one missing movie also needs `edit`. Neither folder action moves files.
- Radarr import rules require `import-edit` and `edit` to change a movie, `delete-file` to recycle its file, or `mark-failed` to mark a grab failed. Recycling can remove media permanently. Check the manager's recycling settings and your backup first.
- qBittorrent, Transmission and Deluge require `remove-download` to delete a torrent Singularr added, with its files, by the rules of [Download cleanup](#download-cleanup).
- The placement worker requires `replace-import` and `place` for an owner-confirmed replacement of the same movie cut or exact episode. It retains the original. `rename-files` and `delete-files` let the owner [rename or delete a title's files](profiles.md#rename-or-delete-files) in a library Singularr manages. `move-folders` [moves a title to another folder](profiles.md#move-a-title-to-another-folder) of its library, for the owner or after a flow. `write-subtitles` writes [a download's text subtitles](native-subtitles.md#subtitles-from-a-download) beside its video, and [those Singularr finds](native-subtitles.md#find-missing-subtitles), and lets the owner remove them. `replace-processed` with `place` puts a file Tdarr processed in the place of the original in a library Singularr manages, and keeps the original. `export-recording` and `replace-recording` cover recording outputs and in-place replacement respectively.

| Setting | Meaning |
|---|---|
| `PLEX_URL`, `PLEX_TOKEN` | the Plex server (id `plex`): libraries, ratings, plays, music, sessions and images. An optional scan can refresh a library after import. |
| `JELLYFIN_URL`, `JELLYFIN_API_KEY` | a Jellyfin server (id `jellyfin`): libraries, ratings, music, sessions, users and images. The key comes from the server's dashboard. Its one action, **Scan a library folder**, starts read-only |
| `EMBY_URL`, `EMBY_API_KEY` | an Emby server (id `emby`), read the same way, with the same action. Tested with answers made from Emby's API reference, not with a real server |
| `JELLYFIN_WEB_URL`, `EMBY_WEB_URL` | where people open that server in a browser, for the links to its titles, when it is not the address Singularr reads. Default: the server's address |
| `TDARR_WEB_URL` | Tdarr's own screen, where a processing flow's Open in Tdarr goes, when Singularr reads Tdarr at another address (its server port). Default: Tdarr's address |
| `RADARR_URL`, `RADARR_API_KEY`, `RADARR_NAME` | Radarr (id `radarr`). With write access: search, grab, import a refused download, remove a download, import a processed file and the Radarr actions below |
| `SONARR_URL`, `SONARR_API_KEY`, `SONARR_NAME` | Sonarr (id `sonarr`), the shared manager actions below. Folder browsing is read-only |
| `QBIT_URL`, `QBIT_USER`, `QBIT_PASS` | qBittorrent (id `qbittorrent`). Without a user and password Singularr does not sign in |
| `TRANSMISSION_URL`, `TRANSMISSION_USER`, `TRANSMISSION_PASS` | Transmission (id `transmission`): its torrents through its RPC. The user and password are needed only when its RPC asks for them. A download's category becomes its first label, which needs Transmission 3 or later |
| `DELUGE_URL`, `DELUGE_PASS` | Deluge (id `deluge`): its torrents through its Web UI, signed in with the web password. The Web UI must be connected to its daemon. The category is the Label plugin's label, in lower case. A download with a category needs that plugin |
| `SABNZBD_URL`, `SABNZBD_API_KEY` | SABnzbd (id `sabnzbd`): its queue and the jobs of its history that finished in the last 7 days, at most 100 |
| `NZBGET_URL`, `NZBGET_USER`, `NZBGET_PASS` | NZBGet (id `nzbget`): its queue, the jobs of its history that finished in the last 7 days (at most 100) and its download rate |
| `SEERR_URL`, `SEERR_API_KEY` | Seerr (id `seerr`) supplies requests, accounts, discovery lists and publisher ratings. Without it the lists on Singularr Requests come from TMDB |
| `TAUTULLI_URL`, `TAUTULLI_API_KEY` | Tautulli (id `tautulli`): its play history imports into Statistics |
| `BAZARR_URL`, `BAZARR_API_KEY` | Bazarr (id `bazarr`): how it fetches subtitles and what it fetched last. Read-only |
| `MAINTAINERR_URL`, `MAINTAINERR_API_KEY` | Maintainerr (id `maintainerr`): its rules, the titles it keeps and what it removed last. Read-only. The key is needed only when Maintainerr asks for one |
| `CLEANUPARR_URL`, `CLEANUPARR_API_KEY` | Cleanuparr (id `cleanuparr`): which downloads it clears and what it cleared last. Read-only |
| `TDARR_URL`, `TDARR_API_KEY` | Tdarr (id `tdarr`): nodes, workers, libraries, flows and reports. With write access: worker limits, pause, cancel, requeue, scan, a library's flow, and Singularr's own flows and libraries (write, remove, queue a file, clear a file's record) |
| `PROWLARR_URL`, `PROWLARR_API_KEY` | Prowlarr indexers, search capabilities, sync profiles and current availability. Open Settings → Integrations → Indexers and select the connection. |
| `JACKETT_URL`, `JACKETT_API_KEY` | Jackett's configured indexers and what each can search. Every configured indexer is searched, on request and by schedule: Jackett has no such setting of its own. A tracker that answers with an error page counts as one without releases, because Jackett reports it so. The key is at the top of Jackett's page |
| `SINGULARR_PLACEMENT_ACCESS`, `SINGULARR_OPENSUBTITLES_ACCESS`, `SINGULARR_WHISPER_ACCESS` | the same for the placement worker, OpenSubtitles.com and Whisper. Unset: read-only until the owner allows an action in Settings, Integrations |
| `<TYPE>_ACCESS` | with the prefix of the address (`RADARR_ACCESS`, `QBIT_ACCESS`): `read`, `act` (except the explicit opt-ins above) or a comma list of its action ids (`grab,search`), set by the environment. Without it, the switches in Settings, Integrations decide, one per action |

The actions of each type, by the ids `<TYPE>_ACCESS` and the instance file's `access` take:

| Type | Actions |
|---|---|
| Radarr, Sonarr | `search` Search for releases, `grab` Grab a release, `import` Import a refused download, `remove` Remove a download, `import-file` Import a processed file |
| Plex | `scan` Refresh a library folder after import. |
| Seerr | `request` Submit a request to Seerr. |
| qBittorrent, Transmission, Deluge, SABnzbd, NZBGet | `grab` Submit a release to the external client. |
| qBittorrent, Transmission, Deluge | `remove-download` Remove a download Singularr added, with its files. Only the owner or the environment can allow it. |
| Radarr | `edit` Change a movie's profile and folder. `manage-folders` Register an existing root, or with `edit` change the next destination of one missing movie. `import-edit`, `delete-file` and `mark-failed` control the import actions above. |
| Tdarr | `limits` Change worker limits, `pause` Pause and resume nodes, `cancel` Cancel a worker's file, `requeue` Requeue a file, `scan` Scan a library, `watch` Switch folder watching, `flow` Assign a flow to a library, `flow-write` Write Singularr's flows, `library-write` Write Singularr's libraries, `flow-remove` Remove Singularr's flows, `library-remove` Remove Singularr's libraries, `enqueue` Queue files in Singularr's libraries, `record-remove` Clear file records in Singularr's libraries |
| OpenSubtitles.com (id `opensubtitles`) | `download-subtitles` Download subtitles within the account's daily allowance. Only the owner or the environment can allow it. |
| Whisper (id `whisper`) | `make-subtitles` Make subtitles from a video's sound. Only the owner or the environment can allow it. |
| The placement worker (id `placement`, listed when `SINGULARR_PLACEMENT_SOCKET` is set) | `place` Place an imported file. `replace-import`, `replace-processed`, `rename-files`, `delete-files`, `move-folders`, `write-subtitles`, `export-recording` and `replace-recording` control replacement, processed files, changes to library files, subtitles and recording outputs as described above. |

### Download cleanup

**Settings → Integrations → Download cleanup** removes torrents Singularr added to qBittorrent, Transmission or Deluge. Every rule starts off, and the client needs its `remove-download` permission.

- **Give up on stuck downloads** after a number of hours without progress. The release is refused for its title, another one is searched, and then the torrent is removed. Paused and queued time does not count, nor does time in which qBittorrent has no network. Transmission and Deluge do not tell. A gain below half a percent of the size is no progress.
- **Remove failed downloads** once the search for another release has run. A download that holds a program, no video or one that cannot be played counts as failed. A disc image, an archive or a container the library does not accept stays until it seeded like a finished one.
- **Remove finished downloads** once the library has its own copy, and the torrent seeded for the days or to the ratio you set or the client stopped it. A season pack stays until every episode it was added for is done.

A removal deletes the torrent's files from the download folder, never a file in a library. Nothing is removed when most of Singularr's downloads in a client fail at once, when you moved the torrent to another category, or when it was added again. Torrents from other programs are never touched. SABnzbd and NZBGet are not cleaned up yet.

With Seerr connected, **Jobs → Publisher ratings** shows the result of the latest batch.
Singularr checks up to 12 titles per site every two minutes across movies, shows and Discover.
A title page can also refresh a due score. A provider that returns no scores gets another check
in seven days. Movies and Shows display available RT critics scores by default. Use **Columns**
to add RT audience or change a saved table view.

Check the instance in **Settings → Integrations** for its effective actions. An API key is also limited by its own grants.

A download client the configuration stops listing (its variables lost, its id renamed) keeps its
downloads for 30 days, out of every list. Its return finds them as they were. Two download
clients at one address are one client: the first is read.

A setup with more than one integration of a type (a second Radarr for 4K, for example) lists its
integrations in the instance file named by `SINGULARR_INSTANCE`:

```toml
[workspace]
name = "Singularr"
portal = "Singularr Requests"
url = "https://singularr.example.org"
portal_url = "https://requests.example.org"

[[integration]]
id = "radarr-4k"             # a-z, 0-9 and -, unique; also the id of its library
type = "radarr"              # plex, radarr, sonarr, qbittorrent, transmission,
                             # deluge, sabnzbd, nzbget, prowlarr, tdarr, seerr, tautulli,
                             # bazarr, maintainerr, cleanuparr
name = "Radarr 4K"
url = "http://radarr-4k:7878"
secret = "RADARR_4K_API_KEY" # the variable with the key (default <ID>_API_KEY)
```

With the public Compose install, save the file as `singularr.toml` beside `docker-compose.yml`.
Put the secret in the adjacent `.env` using the variable named by `secret`. For the example
above, the variable is `RADARR_4K_API_KEY`. The optional `examples/compose.instance.yml` mounts
`./singularr.toml` read-only at `/etc/singularr/instance.toml` and sets
`SINGULARR_INSTANCE=/etc/singularr/instance.toml` in the workspace container. The
requests container receives neither the mount nor the credential.

Apply the file and environment together whenever you change either one. Run the command from
the Compose directory and include the same two files in subsequent Compose commands for the workspace.

```sh
docker compose -f docker-compose.yml -f examples/compose.instance.yml up -d --force-recreate singularr
```

Open **Settings / Integrations** and find the ID from the file. A missing credential appears
on that connector's detail page.

The file contains no secrets: `secret` names the environment variable. Unknown keys and types stop the
start.

Singularr reads one Plex, one Jellyfin and one Emby server at the same time. The sections, items,
sessions and plays of each appear under its integration's ID. A second server of one type is named
in a warning and not read. The libraries Singularr manages and the sign-in of Singularr Requests use
Plex. Give each Radarr or Sonarr its own ID to keep separate libraries and quality profiles. Keep a
database backup when changing integration IDs, as the workspace reconciles its catalog to the
configured IDs.

## Cleanup

**Cleanup** in the sidebar removes movies and whole seasons from a library Singularr manages, by rules you set for that library. Every library starts off. A trial lists titles and removes nothing. The placement worker needs its `delete-files` permission.

- **Titles:** what viewers requested, or everything. With the first choice, a title you requested yourself stays.
- **Days after watched:** a movie, or a season with every episode played to 90% or marked as watched, by anyone, since it was added. The days count from the last play.
- **Days without a play:** the days count from the last play of any season of the show, or from when the title was added. Leave either field empty to turn that rule off.
- **Days of notice:** a title is listed at least this long before it goes. **Keep** takes it off the list for good.
- **Removals per day:** in any 24 hours.

A removal moves the files to the library's recovery folder and stops looking for the title. **Restore** brings both back for as long as the library keeps deleted files, and a restored title is kept from then on. A kept title follows the rules again after **Stop keeping**.

Plays of every connected media server count. Jellyfin and Emby keep no play history Singularr can read, so it knows their plays from the day it first read them: until then plus the days without a play, only watched titles are listed. A title stays while it is protected or was just played. A watched season also stays while episodes are still to come or missing. Nothing is removed when the play history was not read completely in the last two days, when a Jellyfin or Emby server was not read for as long, when plays are kept for a shorter time than the rules look back, or when a folder holds files Plex does not list.

## Statistics

Statistics counts every play of every media server: each server's sessions, a Plex server's own
history, and Tautulli's history when one is configured. Jellyfin and Emby plays are recorded while
Singularr runs, from the day the server is connected. Each play records the media server, the
player (the app and its version, the platform and its version, the device), the client's address
with its location, and how the stream was delivered. Owners and keys with the statistics grant can
read playback statistics. Only owners can see viewer addresses and locations.

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_GEOIP_DOWNLOAD` | unset (on) | DB-IP's IP to City Lite database is downloaded once a month into the data folder. `off` turns the download off. `on` fixes it on. Unset, the switch in Settings, Jobs, Play history decides, on by default |
| `SINGULARR_GEOIP_PATH` | unset | a location database the operator provides: a MaxMind DB file with city records, such as DB-IP's City Lite or MaxMind's GeoLite2 City. Set, nothing is downloaded |

Locations are looked up on this machine. No address is sent to any service. The download is one
GET of `https://download.db-ip.com/free/dbip-city-lite-YYYY-MM.mmdb.gz` (some 60 MB), the only
address on that host Singularr may call. The database takes some 130 MB of memory while in use.
Without a database, Statistics shows each address without a location. A private, loopback or
link-local address reads Local network.

The players' addresses are kept by default (Settings, Jobs, Play history, Keep IP addresses).
Turned off, the plays keep only home network or outside. The addresses already kept are removed.
An address is never written to the log.

IP geolocation by [DB-IP](https://db-ip.com), licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

## Metrics

`/metrics` answers in the Prometheus text format. Set `SINGULARR_METRICS_TOKEN` to ask for a bearer token. These describe what Singularr does to your files, from its own records, so a restart loses no count:

| Metric | Labels | What it says |
|---|---|---|
| `singularr_library_files_total` | `library`, `change` | files `placed` (replacements included), `replaced`, `renamed`, `deleted`, `restored`, `removed` for good, and each `subtitle` written |
| `singularr_file_acts` | `action`, `state` | changes `under_way`, and those the placement worker has not answered (`unanswered`) |
| `singularr_file_acts_oldest_seconds` | | the age of the oldest of them. 0: none |
| `singularr_file_acts_failed_total` | `action` | changes that failed |
| `singularr_kept_files`, `singularr_kept_bytes` | `library` | replaced originals and deleted files that can be restored, and their size |
| `singularr_kept_lost` | `library` | kept files that are missing or damaged. Anything above 0 needs a look |
| `singularr_kept_stuck` | `library` | kept files past their days that could not be removed |
| `singularr_kept_checked_seconds` | `library` | the longest time since a kept file was checked. Each is due every 6 hours |
| `singularr_placement_up` | | 1 while the placement worker answers. Absent without one |
| `singularr_automatic` | `library`, `work` | 1 where `search`, `upgrades`, `replace`, `subtitles` or `retention` runs by itself |
| `singularr_replacements_day`, `singularr_replacements_day_limit` | `library` | files replaced automatically in the last 24 hours, and the limit |
| `singularr_titles_leaving`, `singularr_titles_leaving_bytes` | `library` | titles on the Cleanup list, and their size |
| `singularr_imports`, `singularr_imports_waiting` | `state`, `why` | open imports, and what they wait for |
| `singularr_subtitle_work` | `task` | subtitles being compared with the sound (`time`) or written by Whisper (`make`) |

## Guides

Singularr reads the whole TRaSH Guides catalog for Radarr and Sonarr: custom formats, format
groups, quality profiles, size tables and naming templates. A job asks GitHub once a day which
commit the guide's branch is at. Nothing more is asked while that commit is the one it has.
Otherwise it lists the commit's files and fetches the ones it lacks. Each file must have the git
blob id the listing gives it. The files are kept in the database and listed under Rules, Guides.
Nothing is imported: the catalog is read.

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_GUIDES_DOWNLOAD` | unset (on) | the catalog is read from GitHub once a day. `off` turns the download off. `on` fixes it on. Unset, the switch in Settings, Jobs, Guides decides, on by default |
| `SINGULARR_GUIDES_REPOSITORY` | `TRaSH-Guides/Guides` | the owner and the repository on GitHub: a fork in the same layout. A value that is no `owner/repository` turns the catalog off |
| `SINGULARR_GUIDES_BRANCH` | `master` | the branch whose commit is read. A value that is no branch name turns the catalog off |
| `SINGULARR_GUIDES_PATH` | unset | a folder that holds `metadata.json` at its root in the guide's layout, such as a checkout of the repository. Set, nothing is downloaded: for an installation without internet. An absolute path of a folder that is there at the start: any other value turns the catalog off. Check the repository out without line ending conversion (`git -c core.autocrlf=false clone`): a converted checkout has other blob ids than GitHub's |

The calls are GETs to `api.github.com` (the branch's commit and that commit's listing) and to
`raw.githubusercontent.com` (the files, each asked by the commit's id). No token, no cookie and
nothing about the installation is sent. The first pass fetches 904 files, 1.3 MB. A pass that
finds no new commit is one call. A folder is read in place: a path that leads out of it is refused.

The catalog is [TRaSH Guides](https://github.com/TRaSH-Guides/Guides), licensed under the MIT
License, Copyright (c) 2021 TRaSH.

## Metadata and search

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_TMDB_TOKEN` | unset | a TMDB API Read Access Token. It can be [connected on the page](connected-services.md#connect-a-service) instead. |
| `SINGULARR_TVDB_KEY` | unset | a TVDB v4 API key. It can be connected on the page instead. |
| `SINGULARR_OPENSUBTITLES_USER`, `SINGULARR_OPENSUBTITLES_PASSWORD`, `SINGULARR_OPENSUBTITLES_API_KEY` | unset | an OpenSubtitles.com account, to [find missing subtitles](native-subtitles.md#find-missing-subtitles), and an API key of your own if you want one. It can be [connected on the page](connected-services.md) instead, as can a Whisper and an AI service. |
| `SINGULARR_WHISPER_URL` | unset | the address of your Whisper service, to [make missing subtitles](native-subtitles.md#make-subtitles-with-whisper) and to [confirm a track's language](#confirm-a-language-by-its-speech). The sound of the videos goes there. |
| `SINGULARR_WHISPER_API_KEY` | unset | its key, if it asks for one |
| `SINGULARR_WHISPER_MODEL` | `whisper-1` | the model asked for, where a server has OpenAI's interface |
| `SINGULARR_WATCH_REGION` | `US` | the region of release dates, certifications and where to watch |
| `MEILI_MASTER_KEY` | required | Key for the bundled Meilisearch service. Generate at least 16 characters with `openssl rand -hex 32`. |
| `SINGULARR_PLEX_WEB_URL` | `https://app.plex.tv/desktop` | Plex's web app, for a title's Plex link |

Compose creates PostgreSQL (`db`) and Meilisearch (`meilisearch`) on the application network.
The `db` volume holds the catalog. The `search` volume holds the rebuildable search index.
If Meilisearch becomes unavailable, the workspace searches PostgreSQL and reports the fallback
at `GET /api/v1/search/status`.

## Policy and editions

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_POLICY` | `/app/rules/policy.toml` | the policy file. A missing file falls back to the built-in policy with a warning. An invalid file stops the start |
| `SINGULARR_POLICY_SOURCE` | `file` when `SINGULARR_POLICY` is set, else `saved` | the source of the policy in force: the file (read only in Rules, with Import) or the saved quality profiles and lists |
| `SINGULARR_PLACEMENT_SOCKET` | unset | Unix socket shared with the optional [library placement worker](placement-worker.md) |
| `SINGULARR_FLOWS` | unset | the folder that pins the processing flows: one file per flow, beside the controller's `_controller.toml` and the library template it names. The queue roots and library template the controller file names pin those settings (Settings, Integrations, Processing); unset, or where the file names none, the settings are in force. No queue root lies inside the folder on its own volume or holds it; a volume mounted below it is apart |
| `SINGULARR_FLOWS_SOURCE` | `file` when `SINGULARR_FLOWS` is set, else `saved` | the source of the processing flows in force: the folder (read only, with Import) or the saved flows |
| `SINGULARR_EDITIONS` | `/app/rules/editions.toml` | the list of editions |
| `SINGULARR_LIBRARY_SCAN_SECS` | 3600 | how often the folders of the movie and show libraries Singularr manages are read for new, changed and removed files. An import, a rename and a change of a library are read at once. At least 600 |
| `SINGULARR_MOVIE_ROOTS`, `SINGULARR_MOVIE_SCAN_SECS` | unset, 21600 | movie folders mounted read only at Radarr's paths. Singularr scans them for files Radarr does not track |

## Requests

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_REQUEST_OWNERS` | `1` | the owner's Seerr user ids, exempt from the season limit |
| `SINGULARR_REQUEST_MAX_SEASONS` | 2 | the number of seasons of a show a viewer may have at a time |
| `SINGULARR_REQUEST_SEASON_GATE` | on | `off` turns the season limit off |

## Library mounts

A library's folders are chosen on the library (**Settings → Libraries**), under the mount its type declares. Each mount
shows on the library editor with where it comes from.

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_MUSIC_ROOT`, `SINGULARR_MUSIC_SCAN_SECS` | `/media/music`, 21600 | the mount of music libraries and their scan interval |
| `SINGULARR_HOME_MOVIES_ROOT`, `SINGULARR_HOME_MOVIES_SCAN_SECS` | `/media/homemovies`, 21600 | the mount of home video libraries, and the scan interval of home video and other video libraries |
| `SINGULARR_VIDEOS_ROOT` | `/media/videos` | the mount of other video libraries |

## Sync intervals

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_SYNC_ENABLED` | true | `false` serves the stored data and reads no service |
| `SINGULARR_SYNC_TITLES_SECS` | 900 | movie and series lists |
| `SINGULARR_SYNC_FILES_FULL_SECS` | 21600 | a full pass over every show's episode files |
| `SINGULARR_SYNC_FILES_CONCURRENCY` | 2 | shows read at once (1 to 4) |
| `SINGULARR_SYNC_QUEUE_SECS` | 60 | the managers' queues |
| `SINGULARR_SYNC_DOWNLOADS_SECS` | 30 | every download client, each read on its own. `SINGULARR_SYNC_QBIT_SECS` is the older name |
| `SINGULARR_SYNC_HISTORY_SECS` | 900 | the newest page of each manager's grab history |
| `SINGULARR_SYNC_HISTORY_MAX_PAGES` | 40 | pages of history read at the first start |
| `SINGULARR_SYNC_REQUESTS_SECS` | 300 | Seerr's requests |
| `SINGULARR_SYNC_SERVER_SECS` | 3600 | each media server's libraries, items and music |
| `SINGULARR_SYNC_PROCESSING_SECS` | 60 | the processing services |
| `SINGULARR_SYNC_JITTER_SECS` | 20 | a random delay before each loop's first pass |
| `SINGULARR_HTTP_TIMEOUT_SECS` | 30 | the time limit of an outbound call |

## Singularr Requests

The server serves the portal itself, in the same container, on a port of its own
(`SINGULARR_REQUESTS_LISTEN`, published by the compose file as `SINGULARR_REQUESTS_PORT`). It starts
once it has its address (`SINGULARR_REQUESTS_PUBLIC_URL`) and its database login
(`SINGULARR_REQUESTS_DB_PASSWORD`). Point the address at that port with a TLS proxy. Until then
nothing answers on the port.

What the port keeps apart from the workspace:

- It holds the portal's routes alone. No page or API of the workspace answers there, and none of
  the portal's answers on the workspace's port.
- A visitor is known by the portal's own session cookie. A proxy's sign-in headers, the edge token
  and API keys are not read there.
- The portal reads the database through a pool of its own, as the role of
  `app/deploy/requests-role.sql`, never as Singularr's own login. A login that may do more than that
  role is refused: the portal answers that it is not ready and its log says why.
- It reaches TMDB and plex.tv only.

What one container does not keep apart: the process that answers the portal's visitors holds the
integrations' keys in its memory. To keep them out of that process, run the portal as a process of
its own: a second container of the same image with `SINGULARR_FACE=requests` and the settings below,
and `SINGULARR_REQUESTS_LISTEN=off` for the server. That process refuses
to start when a setting of the full process is present: `DATABASE_URL`, `SINGULARR_INSTANCE`,
`SINGULARR_TVDB_KEY`, `SINGULARR_SEARCH_KEY`, `SINGULARR_EDGE_TOKEN`, `SINGULARR_OWNER_EMAILS`, or any
variable whose name ends `_API_KEY`, `_TOKEN` or `_PASS` (every integration secret does) other than
`SINGULARR_TMDB_TOKEN`.

| Setting | Default | Meaning |
|---|---|---|
| `SINGULARR_REQUESTS_DATABASE_URL` | required for a process of its own | the login of the role `singularr_requests`. Singularr creates the role when `SINGULARR_REQUESTS_DB_PASSWORD` is set (above). The server needs no address for the portal it serves: it signs the portal in as that role with that password, in its own database, and the compose file keeps this setting empty for it. Without that password, run `app/deploy/requests-role.sql` as a role that may create roles and give the role its password with psql's `\password singularr_requests`, and the script need not run again: each start of Singularr gives a role that already serves the portal the grants of its version, and the portal does not start while one is missing. Run it as `postgres` to take the advisory locks, temporary tables, large objects and, on a database made before PostgreSQL 15, new tables in `public` from every login of the database but Singularr's. After that only the login that owns Singularr's tables, a login that is a member of that role, or a superuser may run Singularr: another login is told so at the start |
| `SINGULARR_REQUESTS_TRUSTED_PROXY_IPS` | unset | the addresses of the proxies in front of the portal, comma separated. Behind one of them the sign-in limits count the address it added last to `X-Forwarded-For`. Any other peer counts as itself and its `X-Forwarded-For` is not read. A proxy in front of the portal must be listed: behind a proxy that is not, every visitor counts as one, with one allowance of sign-ins for all (five starts every ten minutes) and 32 connections for all, so one person who starts sign-ins can keep everyone else from signing in. The portal names such a proxy in its log once. Each listed proxy must append the client's address to `X-Forwarded-For` (or set the header to it), and should keep its idle connections to the portal under 150 s, the time the portal waits for a kept-alive connection's next request. Unset, the portal the server serves believes the workspace's proxies (`SINGULARR_TRUSTED_PROXY_IPS`). `singularrd doctor` shows the list |
| `SINGULARR_REQUESTS_SESSION_SECRET` | required for a process of its own | at least 32 characters. Signs the Plex sign-in cookie. Unset for the portal the server serves, the secret is derived from the installation's connection key, and so is one shorter than 32 characters, with a warning. A changed secret signs every viewer out |
| `SINGULARR_REQUESTS_PUBLIC_URL` | required | the portal's own address. Plex returns the sign-in to it, and a change must come from it |
| `SINGULARR_TMDB_TOKEN` | unset | for search and title pages |
| `SINGULARR_REQUESTS_DB_MAX_CONNECTIONS` | 5 | pool size |
