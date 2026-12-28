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

## Subtitles from a download

Singularr can write the text subtitles of a download beside the video it imports. The placement worker does it. Switch on **Write subtitles beside a library's videos** in **Settings → Integrations** first. It is off until you do, and videos imported before then are not looked at again.

- SRT, WebVTT, SSA and ASS files up to 5 MB are written, up to 40 for a video. Picture subtitles such as VobSub and PGS stay in the download.
- Each is named after its video with its language, then `sdh` or `forced` when its own name says so: `Film (2001) [WEBDL-1080p]-GRP.en.sdh.srt`. A second one of the same kind gets a number: `.2.en.srt`.
- A file in UTF-16 is written as UTF-8. Nothing else in it changes, and the timing is not checked. The download keeps its own files.
- A subtitle whose video cannot be told from its name or folder is left out.
- A file Singularr did not write is never replaced or removed. One of its own that was edited since stays too.

A download's details on **Downloads** list each subtitle as written, or left out with the reason. **Details** on this page lists those beside a file, and **Remove** takes one away for good.

They stay with their video:

| Change | What happens to its subtitles |
| --- | --- |
| Renamed | They take the new name. |
| Deleted, or restored | They go and return with it. |
| Replaced by a better file | Those the new download brings take their place. The others move beside the new file. |
| Original brought back | Its own subtitles return. |

## What changes on disk

Only the switch above lets Singularr write a subtitle. The inventory and the provider preview change nothing. Keep your existing subtitle workflow for searches, provider downloads and timing.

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
| Subtitles of a download | Tests against the real placement worker cover writing, replacing, renaming, deleting and the ways back, with a stop between any two steps. | Languages come from file names. Timing is not checked. |
| Live acquisition | Planned separately | Requires owner authorization and end-to-end checks before a replacement claim. |
