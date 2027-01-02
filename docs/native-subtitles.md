# Subtitles in Singularr

On desktop open **Subtitles** in the sidebar. Choose a movie or show library managed by Singularr with a linked media server section. This view lists server catalog copies, including separate editions, episode files and multi-episode files. It does not inventory an unlinked folder, an unmanaged section, or a download awaiting catalog discovery. The title page can show pending placement evidence separately.

Search by title, then use the filters on each page of up to 25 files. Use **Details** to keep a link to that library and copy. The episode numbers and edition travel with the file. A changed edition, reassigned episode or retired file requires a fresh selection. **Open title** opens the corresponding season or movie. When title details also contain that copy, its file drawer opens. If the title page shows a different version, use **Review subtitles for copy** to return to the selected file.

| Result | How to interpret it |
| --- | --- |
| Preferred | A track on this copy matches the language and selected flags. No timing check is implied. |
| Present | Other tracks are present. Review the language and flags. |
| Missing | The media server explicitly reported an empty track list and the folder check found no matching files. |
| Unknown | A server report, language, origin or accessibility flag is incomplete or unverified. |
| Unreadable | The configured folder or video could not be checked safely. Review the path, access, file size and possible name collisions. |

**Check for** above the list sets the language and the kind of subtitle the results refer to, for one library in the current browser tab. It changes nothing in the library: what Singularr looks for is set under **Automatic search**. A dialect requires a regional match. Full dialogue requires a track explicitly marked as non-forced. An unreported flag stays unknown. SDH means subtitles for deaf and hard of hearing viewers. A plain subtitle listing with no SDH information cannot prove an SDH match. A separately named file shows what the folder contains, independently of what Plex last reported. No file content or timing is inferred from its name.

**File details** shows one file: its tracks, the subtitles Singularr wrote beside it and, for the owner, a search for more.

## Find missing subtitles

The owner can let Singularr look for missing subtitles on OpenSubtitles.com and save them beside the videos. It is off in every library until you turn it on. [Services to connect](connected-services.md) says what else can help.

### Set it up

1. Create an account on OpenSubtitles.com. It sets how many subtitles a day can be downloaded.
2. In **Settings → Integrations** choose **OpenSubtitles.com**, select **Connect** and enter the user name and password. An API key is optional: Singularr brings one, and your own takes its place when you enter it.
3. Open **Subtitles → Automatic search**, add the languages every video should have, choose **Trial** and save.
4. Check the choices after a while. To let Singularr download, allow **Download subtitles within the account's daily allowance** on OpenSubtitles.com and **Write subtitles beside a library's videos** on the placement worker, then choose **On**.

### Settings of a library

| Setting | Meaning |
| --- | --- |
| Off, Trial, On | A trial searches and records its choice. It downloads nothing and uses none of the account's downloads. |
| Languages | Up to 10. Each is full dialogue, SDH for deaf and hard of hearing viewers, or forced only. |
| Tracks inside the video | Whether a track in the video counts as its subtitle: every track, text tracks alone, or none. PGS and VobSub are pictures, not text. |
| Minimum score | The lowest score taken without asking. 72 means the right title from the same source. |
| Subtitles per day | Downloaded or made in any 24 hours, for this library. The account has its own limit as well. |
| Machine translations | Left out unless you allow them. |
| Timing | Whether a found subtitle is compared with the sound of its video and corrected. On by default. |
| Replace weak ones for | How many days a better one is looked for, 7 by default. 0 keeps the first one. |
| Make with Whisper | Off, in the language spoken, or also translated into English. |
| Translate with AI | Off or on: whether a missing one is translated from another text subtitle of the video. |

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

The best one at or above the minimum is taken. Otherwise nothing is, and the list says why. A high score is a good sign for the timing and no proof of it. The sound decides that.

### Descriptions for the hard of hearing

A subtitle for full dialogue is written without them: sounds in brackets, music notes and the names of speakers in capitals are taken out, and lines with nothing else go. To keep them, choose SDH for the language. A subtitle made up mostly of descriptions stays as it is.

### Timing

Before a found subtitle is written, Singularr compares when its lines appear with when somebody speaks in the video. The list and **File details** show the result:

| Result | What happens |
| --- | --- |
| Timing matches the sound | It is written as it is. |
| Moved, with the seconds | It runs early or late, or was timed for another frame rate. The times are corrected, the words are not touched. |
| Timed for another cut | Scenes are missing or added, so no single correction fits. It is not written, and the next best is tried. One you chose by hand is written and marked. |
| Timing not checked | It has fewer than 60 lines, or its lines do not follow the sound clearly. It is written as found. |

The comparison needs no service and no language. It reads the whole soundtrack once, which takes some seconds to a few minutes for a movie, depending on the disk.

### Better ones

A subtitle below 90 points, or one made with Whisper or AI, is looked for again for the days you set. It is replaced only by one that is at least 10 points better and passes the same checks. One you chose by hand stays, and so does a file that was edited.

### What it does

- Videos are read one after the other, so a large library takes a while. New files come first.
- After a search without a match, the next one waits 6 hours, then longer each time, up to 30 days.
- A subtitle that is no text file, runs longer than its video or ends long before it is not written and not taken again. The same goes for one you remove.
- A file with several episodes, or with a track that names no language, is not searched for. It is listed under **Not read** with the reason.
- When the account has no downloads left, nothing is asked before the time the provider names. After a refused sign-in it waits an hour.
- Only the title's number, the episode, the languages and a checksum of the file are sent to OpenSubtitles.com. No file names.

### Search by hand

Select **Search** in the list or open **File details**. Every offer is shown with its score, and why it would be left out. You can download one below the minimum. One for another title cannot be chosen. A download by hand uses the account's downloads and is not part of the library's daily limit.

## Make subtitles with Whisper

Singularr has no speech recognition of its own. Connect a Whisper service you run, or one you trust, and it writes down what is said when nobody offers a subtitle. No extra container or script sits between them.

1. Run a service. Either interface works, and Singularr finds out which one it is:
   - `whisper-asr-webservice`, with `/asr` and `/detect-language`
   - OpenAI's transcription interface, which speaches, faster-whisper-server and LocalAI also have
2. In **Settings → Integrations** choose **Whisper service**, select **Connect** and enter its address. Add a key when it asks for one, and a model when it has another name than `whisper-1`.
3. Allow **Make subtitles from a video's sound** there. The placement worker needs **Write subtitles beside a library's videos** as well.
4. Choose what to make in **Subtitles → Automatic search**, or select **Make with Whisper** in a search by hand.

- It is asked after two searches without a match. Without an OpenSubtitles.com account it is asked at once.
- The sound goes up in parts of about ten minutes, one at a time. The list shows the part. After a restart or a failed answer, only what is missing is asked for again.
- The language is taken from the sound at three places, not from the track's label alone. A video in another language than the wanted one is left out, unless you allow translations. Whisper translates into English only.
- A subtitle made this way counts for the library's daily limit. One made by hand does not.
- **The sound of your videos goes to the address you set.** With a service in your own network, nothing leaves it.
- The same service can confirm the language of an audio track before a file is processed: **Language by speech** in a processing flow's **Audio** step.

What Whisper writes can contain mistakes, most often in names, songs and quiet scenes.

## Translate subtitles with AI

Singularr has no language model of its own. Connect an AI service you run, or one you trust, and it translates a subtitle the video already has when nobody offers one in the language you want.

1. Run a service with OpenAI's chat interface. Ollama, LM Studio, llama.cpp, vLLM, LocalAI, LiteLLM and OpenRouter have it.
2. In **Settings → Integrations** choose **AI service**, select **Connect** and enter its address. Add a key when it asks for one, and a model when it has more than one.
3. Allow **Translate subtitles** there. The placement worker needs **Write subtitles beside a library's videos** as well.
4. Turn on **Translate with AI** in **Subtitles → Automatic search**, or select **Translate with AI** in a search by hand.

- It is asked after two searches without a match. Without an OpenSubtitles.com account it is asked at once.
- The source is a text subtitle inside the video or beside it: one in the language spoken first, then an English one, then any other. PGS and VobSub are pictures and cannot be read. A track that holds only signs is left out, and a translation is never translated again.
- When the video is spoken in the wanted language and Whisper may make subtitles, Whisper goes first. It hears the words themselves.
- The lines go out in groups of 40 with the few before them. Each line keeps its time. An answer that lacks a line is not used, and fewer lines are asked for. After a restart, only what is missing is asked for again.
- A model that does not give a usable answer in four tries is left alone for that subtitle for 30 days.
- A subtitle translated this way counts for the library's daily limit. One translated by hand does not.
- **The dialogue and the title go to the address you set.** With a service in your own network, nothing leaves it.

How good a translation is depends on the model. Small ones often miss jokes, forms of address and who is speaking.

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

Singularr writes a subtitle only while **Write subtitles beside a library's videos** is on: those of a download, and those it finds or makes while a library's search is **On**, and those you choose or have made by hand. A trial and the inventory change nothing.

## What is not covered

- OpenSubtitles.com is the only provider.
- The timing of subtitles that came with a download, or that another tool wrote, is not checked.
- Forced and SDH subtitles are not made from the sound.

Keep your existing subtitle tool while you need any of these. Two tools that write into the same library can both add a file for the same language.
