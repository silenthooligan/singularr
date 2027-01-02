# Services to connect

Singularr manages movies and shows by itself: it finds releases, imports and upgrades files, takes requests, cleans up and keeps the history. Some work needs a program made for it. Singularr does not contain these programs. It connects to the ones you run, so nothing has to be scripted between them.

Connect them in **Settings → Integrations**. Each has a place there that says what it adds, also while nothing is connected.

## Find the services that run already

**Find services** under **Settings → Integrations** looks for the services you run and lists what it found, ready to be connected. Setup offers the same at its steps for the download client and the indexers.

- It runs only when the owner presses it, and takes a few seconds.
- It asks the usual names and ports of the services on this page: on the network Singularr is on, on the machine it runs on, and on the hosts of the page and of the services you have connected. An address outside your own network is not asked.
- A service is known by what it answers, and no key is sent. Access to Docker is not needed.
- A connected Radarr, Sonarr, Prowlarr, Seerr or Bazarr names the services it uses itself, such as its download clients. They are listed with the address it uses.
- Nothing is saved by looking. **Connect** opens the form with the address filled in.

A service with a name or a port of its own is added with **Add integration**.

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

## Who does what

**Settings → Integrations → Who does what** lists every job and who does it: Singularr itself, or a service you run. A service you would rather keep for a job stays connected and keeps doing it. Singularr then shows its work beside everything else.

These services do a job Singularr can also do itself. Each can be connected on the page, with its address and its API key:

| Service | The job |
| --- | --- |
| Radarr, Sonarr | Movies and shows |
| Seerr | Requests |
| Bazarr | Subtitles |
| Maintainerr | Library cleanup |
| Cleanuparr | Download cleanup |
| Tautulli | Play history |

The page connects one of each. A second Radarr or Sonarr is added in the instance file ([configuration](configuration.md)). Connecting a service allows nothing: Singularr reads it and changes nothing there until you say so in a guide. **Settings → Integrations → Services** shows what each does here, and what Bazarr, Maintainerr and Cleanuparr did last.

## Take a job over from another service

Connect the service that does the job today. Singularr says so once, and **Switch to Singularr** beside the job opens a guide. Its steps are the same for every service:

1. **Connected.** Singularr reads the service through its API. Nothing in it is changed.
2. **What comes over,** what Singularr has of its own, and what stays with the service and why.
3. **Try it side by side,** while the service still does the work.
4. **Switch.** Singularr does the job, and turns it off in the service. You choose what goes off, and the guide asks there for the permission it needs.
5. **Way back,** at any time. The service gets back on exactly what was on before.

The guide reads where things stand each time it is opened, so you can stop and go on later. It needs the owner, signed in on a desktop browser.

| Service | What comes over |
| --- | --- |
| Radarr, Sonarr | Titles with what is monitored, folders, quality profiles, exclusions and the release history. Files stay where they are |
| Seerr | People and what each may ask for, who asked for what, and the open requests. [More about it](household-requests.md#move-requests-from-seerr) |
| Bazarr | Languages, the least score, which subtitles inside a video count, and how long a better one replaces a weak one. Subtitles you have stay and count |
| Maintainerr | Rules for watched titles and for titles nobody plays, with their waiting time and the titles it never removes. A rule with a condition Singularr does not have stays there, and the guide names the condition |
| Cleanuparr | Removing stalled, failed and finished downloads, with the time and ratio to share. Singularr clears only the downloads it added itself, so there is no trial |
| Tautulli | The play history. Singularr records new plays by itself |

With Radarr and Sonarr, the guide also compares points. It shows how many of your files score the same in Singularr, and the largest differences with both numbers. A file that scores lower here can be replaced by a release Radarr would have left alone, so the guide leaves replacing files by itself off while more than one file in a hundred differs. **Take Radarr's points over exactly** writes Radarr's points over the quality profile your library uses. The profile keeps its name and everything you blocked yourself. [How a file you already have is scored](profiles.md#the-score-of-a-file-you-already-have)

What the switch turns off, and the way back turns on again:

| Service | Goes off there |
| --- | --- |
| Radarr, Sonarr | Searching by itself, for every indexer. Searching by hand goes on working |
| Seerr | Asking, for each person and for new accounts. Administrators can always ask, and everyone can still look at what they asked for |
| Bazarr | The subtitle sources you choose. Without a source, searching by hand finds nothing there either |
| Maintainerr | The rules you choose. The collection of a rule on the media server goes with it, and Maintainerr makes it again on the way back |
| Cleanuparr | The cleaners you choose. Its malware blocker is not touched |
| Tautulli | Nothing. Both can record plays |

<a id="connect-a-subtitle-speech-or-ai-service"></a>

## Connect a service

On the page, as the owner (an API key with **Full control** can do it too):

1. In **Settings → Integrations** choose the service and select **Connect**, or find it with **Find services**.
2. Fill in its form. An address is the one the server running Singularr reaches.

   | Service | What it asks for | Where to find it |
   | --- | --- | --- |
   | Radarr, Sonarr, Prowlarr, Seerr | Address and API key | Its **Settings → General** |
   | Bazarr | Address and API key | **Settings → General → Security** |
   | Cleanuparr | Address and API key | **Settings → Account** |
   | Tautulli | Address and API key | **Settings → Web Interface** |
   | Maintainerr, Tdarr | Address. A key only when it asks for one | |
   | SABnzbd | Address and API key | **Config → General** |
   | Jackett | Address and API key | At the top of its page |
   | qBittorrent, Transmission, NZBGet | Address, user name and password. Leave both blank when it asks for no sign-in | Its settings for the web interface |
   | Deluge | Address and the password of its web page | |
   | Jellyfin | Address and API key | **Dashboard → API Keys** |
   | Emby | Address and API key | **Manage Emby Server → Advanced → API Keys** |
   | OpenSubtitles.com | User name and password of your account there. An API key of your own is optional | The account sets how many subtitles a day can be downloaded |
   | Whisper service, AI service | Address. A key and a model only when the service asks for them | |
   | TMDB | API Read Access Token, the longer of the two TMDB shows | Your account at themoviedb.org: **Settings → API** |
   | TVDB | API key for version 4, of the kind that works without a subscriber PIN | Your account at thetvdb.com |

3. Select **Test and connect**. Singularr tries the service first. When something is wrong, nothing is saved, and the field to correct says why.
4. Allow what it may do under **Access**. A new connection is read-only.

It is in use at once, without a restart. **Disconnect** in the same form removes the saved key and password. Plex has a form of its own, in the **Media server** step of setup and under **Settings → General**.

- Keys and passwords are encrypted with the key of your installation and never shown again. A key stays with the address it was entered for, and a password with its user name.
- A [backup](backup.md) holds the connections. They open again only with the key of the same installation.
- The environment comes first. When it names a service, the page shows the connection and does not change it. The variables are listed in the [configuration](configuration.md).

## When TMDB does not have a title

TMDB is the main source. A title is not lost when TMDB lacks it:

- **TMDB removes a title:** Singularr keeps the last details and goes on searching. The title page shows since when it is gone. If the title is there under a new number, found by its IMDb or TVDB ID, everything moves to that number: files, monitoring, editions, requests and history.
- **TMDB never had a show, or splits it into two:** the details, seasons and episodes come from TVDB, or from TVmaze when no TVDB key is set or TVDB lacks the show too. The title page shows the source under **Details from**. Singularr looks at TMDB again every week and changes over when a record fits.
- **Radarr or Sonarr has a wrong number:** Singularr compares the IMDb and TVDB IDs and the seasons you have before it uses one.

TVmaze needs no key. TVDB needs one: [connect it](#connect-a-service) under **Settings → Integrations**, or in the **Libraries** step of setup.

A movie has no second source for its details. One that TMDB never had is not added.

## What leaves your network

| Service | What is sent |
| --- | --- |
| OpenSubtitles.com | The number of the title, the episode, the languages and a checksum of the file. No file names |
| Whisper service | Parts of the sound of a video, to the address you entered |
| AI service | The lines of a subtitle, to the address you entered |

With a Whisper or an AI service in your own network, its part stays there.
