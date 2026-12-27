# Subtitles in Singularr

On desktop open **Subtitles** in the sidebar. Choose a movie or show library managed by Singularr with a linked Plex section. This view lists server catalog copies, including separate editions, episode files and multi-episode files. It does not inventory an unlinked folder, an unmanaged section, or a download awaiting catalog discovery. The title page can show pending placement evidence separately.

Search by title, then use the filters on each page of up to 25 files. Use **Details** to keep a link to that library and copy. The episode numbers and edition travel with the file. A changed edition, reassigned episode or retired file requires a fresh selection. **Open title** opens the corresponding season or movie. When title details also contain that copy, its file drawer opens. If the title page shows a different version, use **Review subtitles for copy** to return to the selected file.

| Result | How to interpret it |
| --- | --- |
| Preferred | A track on this copy matches the language and selected flags. No timing check is implied. |
| Present | Other tracks are present. Review the language and flags. |
| Missing | Plex explicitly reported an empty track list and the folder check found no matching files. |
| Unknown | A server report, language, origin or accessibility flag is incomplete or unverified. |
| Unreadable | The configured folder or video could not be checked safely. Review the path, access, file size and possible name collisions. |

**Preferences** is a preview for one library in the current browser tab. A dialect requires a regional match. Full dialogue requires a track explicitly marked as non-forced. An unreported flag stays unknown. SDH means subtitles for deaf and hard of hearing viewers. A plain subtitle listing with no SDH information cannot prove an SDH match. A separately named file shows what the folder contains, independently of what Plex last reported. No file content or timing is inferred from its name.

**Provider preview** uses examples. No provider is contacted, no account allowance is spent and no subtitle is downloaded. An exact edition or episode and version match, language, flags, provider availability and timing all need evidence before a candidate could be used. Keep unsupported providers distinct from a search returning no matches. Bazarr remains optional and independent.

## What changes on disk

The inventory and preview are read-only. Keep your existing subtitle workflow for searches, downloads, timing and placement.

## Comparing example results

From **Subtitles**, choose **Details** for one file. The example panel uses the selected library, version and preview preferences. The timings, sources, budgets and releases are examples. They say nothing about the actual video or the availability of a matching download.

- Require the same movie edition or exact episode set, file version and release. A release name is never proof of timing.
- Require compatible language and explicit dialogue flags. Regional preferences are strict. A forced-only track cannot fill a full dialogue request.
- Skip an unsupported provider, an exhausted allowance or an unhealthy service. **Do not retry** remembers the example on this browser for this file version and preference. **Allow again** clears that exclusion. Clearing site data resets the choices.
- In the simulation, the duration may differ by at most 0.5%. Require at least 90 of 100 confidence points. An upgrade needs five points above the previous result. Hold equal leaders for review.
- Compare at least three cues covering the beginning, middle and end. Model either a fixed delay or steady clock drift. Hold results with over 80 ms of residual error, more than 3 seconds of offset, or a clock change above 5%. These are fixture thresholds. They have no effect on playback.

## What is covered

| Stage | Evidence | Boundary |
| --- | --- | --- |
| Inventory and preferences | Catalog reads, folder checks and desktop tests | A missing flag stays unknown. |
| Ranking and timing | Browser code compares example results. A generated WAV and in-memory SRT cues exercise delay, drift and a bad match. | No live provider query, speech matching or media alignment. |
| Collision and recovery | A test-only journal models a new file and replacement of a managed sidecar. The fixture restarts between placement and recording the result. | Disk, restoration and Plex confirmation are simulated. |
| Live acquisition | Planned separately | Requires owner authorization and end-to-end checks before a replacement claim. |
