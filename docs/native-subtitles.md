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

**File details** shows one file: its tracks, the subtitles Singularr wrote beside it and, for the owner, a search for more.

## Find missing subtitles

The owner can let Singularr look for missing subtitles on OpenSubtitles.com and save them beside the videos. It is off in every library until you turn it on.

### Set it up

1. Create an account on OpenSubtitles.com and an API key under **API consumers** in its profile.
2. Set `SINGULARR_OPENSUBTITLES_API_KEY`, `SINGULARR_OPENSUBTITLES_USER` and `SINGULARR_OPENSUBTITLES_PASSWORD` in the application environment, then restart Singularr.
3. In **Settings → Integrations** open **OpenSubtitles.com** and select **Test**. It shows the downloads left.
4. Open **Subtitles → Automatic search**, add the languages every video should have, choose **Trial** and save.
5. Check the choices after a while. To let Singularr download, allow **Download subtitles within the account's daily allowance** on OpenSubtitles.com and **Write subtitles beside a library's videos** on the placement worker, then choose **On**.

### Settings of a library

| Setting | Meaning |
| --- | --- |
| Off, Trial, On | A trial searches and records its choice. It downloads nothing and uses none of the account's downloads. |
| Languages | Up to 10. Each is full dialogue, SDH for deaf and hard of hearing viewers, or forced only. |
| Tracks inside the video | Whether a track in the video counts as its subtitle: every track, text tracks alone, or none. PGS and VobSub are pictures, not text. |
| Minimum score | The lowest score taken without asking. 72 means the right title from the same source. |
| Downloads per day | In any 24 hours, for this library. The account has its own limit as well. |
| Machine translations | Left out unless you allow them. |

### How a subtitle is chosen

The title or the exact episode must be the one of the file. Each offer then gets a score out of 100:

| Part | Points |
| --- | --- |
| Uploaded for this very file | 98 |
| The title or episode | 60 |
| The same release group | 15 |
| The same source, such as BluRay or WEB | 12 |
| The same frame rate, or another one | 5, or -15 |
| The same resolution | 3 |
| A trusted uploader | 3 |
| Captions as wanted | 2 |
| Another cut | -20 |

The best one at or above the minimum is taken. Otherwise nothing is, and the list says why. A high score is a good sign for the timing and no proof of it: the timing is not compared with the sound.

### What it does

- Videos are read one after the other, so a large library takes a while. New files come first.
- After a search without a match, the next one waits 6 hours, then longer each time, up to 30 days.
- A subtitle that is no text file, runs longer than its video or ends long before it is not written and not taken again. The same goes for one you remove.
- A file with several episodes, or with a track that names no language, is not searched for. It is listed under **Not read** with the reason.
- When the account has no downloads left, nothing is asked before the time the provider names. After a refused sign-in it waits an hour.
- Only the title's number, the episode, the languages and a checksum of the file are sent to OpenSubtitles.com. No file names.

### Search by hand

Select **Search** in the list or open **File details**. Every offer is shown with its score, and why it would be left out. You can download one below the minimum. One for another title cannot be chosen. A download by hand uses the account's downloads and is not part of the library's daily limit.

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

Singularr writes a subtitle only while **Write subtitles beside a library's videos** is on: those of a download, and those it finds while a library's search is **On** or that you choose by hand. A trial and the inventory change nothing.

## What is not covered

- The timing is not adjusted to the sound.
- A subtitle already written is not replaced when a better one appears.
- OpenSubtitles.com is the only provider, and speech is not transcribed.

Keep your existing subtitle tool while you need any of these. Two tools that write into the same library can both add a file for the same language.
