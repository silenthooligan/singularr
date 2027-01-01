# Services to connect

Singularr manages movies and shows by itself: it finds releases, imports and upgrades files, takes requests, cleans up and keeps the history. Some work needs a program made for it. Singularr does not contain these programs. It connects to the ones you run, so nothing has to be scripted between them.

Connect them in **Settings → Integrations**. Each has a place there that says what it adds, also while nothing is connected.

## What each one adds

| Service | Programs | What it adds | Without it |
| --- | --- | --- | --- |
| Download client | qBittorrent, Transmission, Deluge, SABnzbd, NZBGet | Downloads the releases Singularr chooses | Nothing is downloaded |
| Indexer manager | Prowlarr, Jackett | Search of all the indexers it keeps, and their new releases | Newznab and Torznab indexers can be added directly |
| Media server | Plex, Jellyfin, Emby | Plays your files, and says what was watched | Libraries are read from their folders. There are no plays and no cleanup by plays |
| Processing | Tdarr | Converts files: smaller video, fewer tracks, other sound | Files stay as they were downloaded |
| Subtitles | OpenSubtitles.com | Finds and downloads missing subtitles | Subtitles of a download are still taken along |
| Speech recognition | whisper-asr-webservice, Speaches, faster-whisper-server, LocalAI | Makes the subtitles nobody offers, and names the language of an audio track | Only subtitles that exist are used, and tracks are known by their tags |
| AI | Ollama, LM Studio, llama.cpp, vLLM, LiteLLM, LocalAI, OpenRouter, OpenAI's own | Translates a subtitle a video already has | Nothing is translated |
| Metadata | TMDB, TVDB, TVmaze | Search for new titles, and their descriptions, artwork, ratings and episodes | New titles cannot be looked up, and title pages show little |

Radarr, Sonarr, Seerr and Tautulli can stay connected while you move over. None of them is needed afterwards.

## Connect a subtitle, speech or AI service

On the page, as the owner (an API key with **Full control** can do it too):

1. In **Settings → Integrations** choose the service and select **Connect**.
2. Fill in its form:
   - **OpenSubtitles.com:** the user name and password of your account there. The account sets how many subtitles a day can be downloaded. An API key of your own is optional.
   - **Whisper service** or **AI service:** its address as the server running Singularr reaches it. A key and a model only when the service asks for them.
3. Select **Test and connect**. Singularr tries the service first. When something is wrong, nothing is saved, and the field to correct says why.
4. Allow what it may do under **Access**. A new connection is read-only.

It is in use at once, without a restart. **Disconnect** in the same form removes the saved key and password.

- Keys and passwords are encrypted with the key of your installation and never shown again. A key stays with the address it was entered for, and a password with its user name.
- A [backup](backup.md) holds the connections. They open again only with the key of the same installation.
- The environment comes first. When it names a service, the page shows the connection and does not change it. The variables are listed in the [configuration](configuration.md).

## When TMDB does not have a title

TMDB is the main source. A title is not lost when TMDB lacks it:

- **TMDB removes a title:** Singularr keeps the last details and goes on searching. The title page shows since when it is gone. If the title is there under a new number, found by its IMDb or TVDB ID, everything moves to that number: files, monitoring, editions, requests and history.
- **TMDB never had a show, or splits it into two:** the details, seasons and episodes come from TVDB, or from TVmaze when no TVDB key is set or TVDB lacks the show too. The title page shows the source under **Details from**. Singularr looks at TMDB again every week and changes over when a record fits.
- **Radarr or Sonarr has a wrong number:** Singularr compares the IMDb and TVDB IDs and the seasons you have before it uses one.

TVmaze needs no key. For TVDB, set `SINGULARR_TVDB_KEY`.

A movie has no second source for its details. One that TMDB never had is not added.

## What leaves your network

| Service | What is sent |
| --- | --- |
| OpenSubtitles.com | The number of the title, the episode, the languages and a checksum of the file. No file names |
| Whisper service | Parts of the sound of a video, to the address you entered |
| AI service | The lines of a subtitle, to the address you entered |

With a Whisper or an AI service in your own network, its part stays there.
