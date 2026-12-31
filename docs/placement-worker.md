# Library placement worker

The workspace approves a file and the placement worker installs it. This overlay requires an image built with the placement worker. Only the worker mounts the selected library with write access. It receives work over a Unix socket and requires no network, database password or manager API key. Singularr asks Radarr or Sonarr to rescan the specific movie or series and verifies the manager's resulting file.

When Singularr manages a library, the same worker places each imported download's file into its library. Its mounts and roots for that are in [Configuration, Place an import with Singularr](configuration.md#place-a-native-import). Hard links need the downloads and the library in one mount, and moving files needs write access to the folder they come from: see [Import methods](configuration.md#import-methods). To [import files from any folder](configuration.md#import-files-from-any-folder), mount that folder into the worker too and add it to `staging` in `roots.json`.

## Mount one library

1. Choose a library directory and a separate processing queue on the same filesystem. The controller uses that filesystem to select the queue for an existing flow. Use the same absolute container paths that your manager and processing service report. Singularr stages a read-only copy of the approved input in the processing queue. Copy-on-write filesystems can share its data blocks. Allow space for a full source copy on other filesystems.
2. Create a `roots.json` file for the worker. For example:

   ```json
   {"libraries":["/media/movies"],"staging":["/processing/queue"]}
   ```

3. Set the following values in your Compose environment:

   ```dotenv
   SINGULARR_PLACEMENT_LIBRARY_HOST=/srv/movies
   SINGULARR_PLACEMENT_LIBRARY_PATH=/media/movies
   SINGULARR_PLACEMENT_STAGING_HOST=/srv/processing/queue
   SINGULARR_PLACEMENT_STAGING_PATH=/processing/queue
   SINGULARR_PLACEMENT_ROOTS_FILE=./roots.json
   ```

   Set `SINGULARR_PLACEMENT_UID` and `SINGULARR_PLACEMENT_GID` to the library's file owner and group. The overlay adds this group to the Singularr web service. Add the same group to external readers such as Radarr, Sonarr, and Plex. Replacements retain the original file's permissions. A new file or folder uses the worker's owner and group, and is as open as the folder it goes into: in a library of mode `2775` a file gets `0664` and a folder `2775`, in one of `0750` a file gets `0640` and a folder `0750`. A media server outside the group needs a library folder that others may read, such as `0755` or `2775`. The worker must be able to create `.singularr-recovery` inside the selected library. For additional libraries, explicitly add their bind mounts and configuration entries. Disks containing nested mounts may need a separately selected root on each filesystem.

   Configure the queue root with a shared setgid group. Singularr and Tdarr need directory access, and Tdarr needs the queue group to read staged inputs (mode `0440`). Include the placement worker in the queue reader group if it differs from the library group.

4. Run `docker compose -f docker-compose.yml -f examples/compose.placement.yml config` and inspect the mounts. Then use the same files with `up -d`. Grant the processing import action on the intended manager. In the Radarr or Sonarr deployment, mount this library read-only at its existing path so the manager can rescan the placed title. Apply the same read-only mount to Tdarr nodes, Plex, and any other service with access to this directory. Check for a writable parent mount or a second path to the same files. The overlay controls Singularr's containers. Each external service has its own mount configuration.

   A connected manager that ordinarily imports downloads, renames files or upgrades titles will lose those writes on this selected root. Give manager-owned libraries a separate writable root if you want those operations to continue. To inspect a running container's mounts, run `docker inspect --format '{{range .Mounts}}{{println .Source .Destination .RW}}{{end}}' CONTAINER`. The selected library should show `true` for the placement worker and `false` for each reader.

## Placement and recovery

When you preview a conversion, the worker checks that it can read the source and queue and that any export folder exists under its selected libraries. The preview explains a missing mount before you start the encode. Check-only flows can run with their existing Tdarr setup.

The worker compares whole-file SHA-256 digests and makes an independent recovery copy of every original before moving the library file. A download can keep the old file open or share it through a hard link. Later writes through either handle leave the recovery copy intact at `.singularr-recovery/<placement-id>/original`. On filesystems without copy-on-write cloning, each replacement or move needs temporary space for one full additional original on the source volume, plus space for the processed output on the destination volume. The worker keeps a second private name, `original.verified`, for the same recovery copy. This lets it confirm a placement after a restart even when another copy would exceed the free space. Keep both names together when archiving the recovery directory. Placements completed by older workers remain readable. Older interrupted placements may still need space for a new copy. Retained originals occupy space after placement until they are released. The processing queue lists them with their size. Set **Replaced originals kept** (`jobs.processing.keepOriginals`) to release each one that long after the manager confirmed its replacement. The worker releases an original only while the library file is still the one it placed; otherwise it keeps the files for review. With the default of 0 nothing is released. The worker publishes the checked output only into an empty destination. A later edition or occupied destination requires review.

Staging measures the playable video packets in the approved file. Before placement, Singularr measures the output the same way. It keeps the output for review when the picture falls short, even if its audio plays to the end.

Sonarr must still map the file to the same episodes at placement and confirmation. Consecutive episodes within a season can share a file. Planning flags files that span seasons or skip episode numbers because a range filename would change the mapping.

A rescan and a verified movie or episode file are required to finish hand-back. Keep the recovery directory intact while investigating a pending run. A disconnected worker, unsupported filesystem operation or interrupted transfer leaves evidence for reconciliation.

## Upgrading existing flows

Each conversion flow needs a Verify step. If an installed flow has none, add a Verify step after the steps that make the media, choose its checks, and apply the flow before starting a new plan.

Finish or inspect any previously submitted processing runs before switching writers. Mount the library read-only in the processing nodes too. Keep the queue and transcode cache writable. Reapply each flow that previously wrote in place or exported to a folder. The updated processing graph ends at Result. Singularr checks the resulting media, asks the placement worker to install it, and requests a scan of the affected movie or series.

For a folder export, mount the destination in the writer and list it in its selected roots. A copy keeps the source file. A move retains its original on the source filesystem. The target folder must already exist. When the export is outside the manager’s library, the placement receipt records the export separately from the manager’s catalog.

A Radarr profile follow-up updates the quality profile in its current library. When the profile specifies another root, the run lists the suggested folder for a separate title move.

For an older failed import with an empty library slot, Retry checks the old manager command and the title’s current directory. It compares the saved source runtime, including the original duration recorded by a successful video coverage check, with a fresh probe of the retained output. If the original runtime cannot be established, the run retains the output for inspection.
