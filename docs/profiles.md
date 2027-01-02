# Quality profiles, lists and naming

## Try a decision before saving

Open **Rules → Quality profiles** and choose a profile. Use **Try two examples** to start, or enter one release name per line. For an upgrade decision, choose a library title and paste a matching movie or single episode. The preview never downloads, imports or replaces a file.

1. Check eligibility. The release must have an allowed quality, meet the minimum and clear any missing facts that could put it below the minimum. A configured size restriction needs size evidence.
2. Compare quality steps. A lower step number wins. Within one step, add matching points and account for possible penalties. A release scoring 125 with 30 points at risk ranks behind a known 110. Open **Score and reasons** to reach the contributing preference.
3. Check the current file. A score of 115 with a 25 point upgrade step needs at least 140 at the same rank, or more if the minimum is higher. The score cutoff stops further score upgrades. With a quality cutoff too, reaching both stops a better quality. A different cut, unknown identity or protection can still prevent replacement.

Use **Edit score limits** or **Custom formats and editions** to change a draft. Clear a fixed point value to use the preference again. A preference included in the cutoff helps set the score target. Other matches may also reach that target. A list groups names, and ranking it in a profile gives matching names a weight. Saved and draft values use the same release evidence. A sample illustrates the effect on those files only.

## Compare a manager with Singularr

On desktop, the owner can open **Review management impact** in setup or in the management paths view of Integrations. Pick a manager library, choose **Compare with Singularr**, then choose the Plex section. The overview counts all server sections. The comparison checks only the selected one. A stale read cannot prove absence. Select a count to inspect its titles. **Simulate manager removal** checks whether another catalog source would retain the title. This preview leaves files, jobs, settings and permissions unchanged.

Expand **Monitoring and files** on a title. A missing explicit choice may inherit a broader one. Verify manager exclusions and exceptions separately. A profile link requires one explicit binding to this manager. Review it in **Rules**, then use Back to return. Matching names alone do not establish equivalent rules.

For an identified movie file or single episode with a bound profile, choose **Compare scores**. The manager supplies totals, formats and rejection reasons. Singularr uses the destination's configured profile when available. Without a selected Singularr destination, only a simulation under an explicit manager profile binding is shown. A missing or incomplete Plex snapshot cannot prove a title is absent. An accepted listing keeps up to 5,000 unlinked observations per section outside the catalog. To supply candidates, run an interactive search with the external manager for that file and scope first. The preview reuses up to 20 recent results for 30 minutes, skips unsafe response text and never searches or sends a grab. A restart clears the sample. Review competing queue claims, active schedules, category and destination ownership before changing anything.

### After the titles moved

A manager can stay connected for a while and only show what it would have done:

1. In Radarr or Sonarr, switch off its download client and add **Torrent Blackhole** or **Usenet Blackhole** with an empty folder that no download client watches. Switch on **Save Magnet Files** for torrents. Give the manager's container read-only access to the media folders. It then takes releases, but nothing is downloaded, renamed or deleted.
2. Switch off **Completed Download Handling**, its import lists and its notifications. With the first one on, it takes a release of the same quality again after 12 hours, because nothing ever arrived. With the others on, it still adds titles and reports downloads that never happened.
3. Open **Downloads → Compare**. The tab is there once a title has moved and its manager is still connected.

Each movie and episode shows the newest release either side took since the move, with its quality and its points in the title's quality profile. A title the library is given later counts as soon as the manager lists it too.

| Result | What it means |
| --- | --- |
| Same release | Both took the same one |
| Same worth | Another release of the same quality and points |
| Singularr better, Manager better | One is of a better quality, or has more points |
| Manager only | Singularr took nothing. **Reason** says what its profile or its last search found |
| Singularr only | The manager took nothing |

A manager reads its folders on its own schedule, so it can take a release that Singularr has already imported. A search started by hand can take the same release again; the drawer says how often. The line above the list says when each manager's history was last read. Scripts can read `GET /api/v1/activity/compared?days=30`.

Remove the manager when the list holds no surprises. Its history stays.

## Rehearse a return to the previous manager

Under **Compare with Singularr**, select one Plex section and open **Monitoring transfer**. Read the workflow checks for the saved mode. A successful search says nothing about download, import or playback. Missing credentials, unreadable files and delegated steps need separate attention. Counts in this panel describe the current selection on this page. A single matching identifier is only a starting point.

**Rehearse transfer** uses a fictional library. Try movies and series separately. Observe the original monitoring settings, watch list entries, exclusions and history. A manager-only record can disappear with its source even though the file remains on disk. **Rehearse return** recovers the original choices in the exercise. **Simulate a later edit** shows why returning becomes unsafe when someone changes monitoring in Singularr. Review the changed choice, restore it in the example and check the return again. Resetting or closing the comparison discards the exercise.

There is no live cutover here. To decide whether you could move one library, check these items first.

| Check | Evidence to keep | What still needs a person |
| --- | --- | --- |
| Identity | Manager instance, library and title identifiers, media kind, TMDB identity and destination library | Resolve duplicate titles, conflicting provider numbers and unmatched catalog entries. Never match by name alone. |
| Movies | Each physical file and edition, including same-year versions | Verify every cut and compare profile rules, minimum gain, cutoff and score. Two files with the same edition need individual review. |
| Series | The full series choice, season overrides, episode numbers and provider episode identities | Obtain episode overrides from the manager. Check Specials and numbering changes. Preserve explicit off choices and monitor upcoming titles even before Plex sees a file. |
| Lists and exclusions | Separate exports of list membership, subscriptions and do-not-add exclusions | Deduplicate by stable identity. Keep exclusions separate from an unmonitored title. Singularr list preview does not subscribe to the old lists. |
| Ownership | Mount identity, destination folders, client identity, download category, current jobs and history | A matching path string cannot prove shared storage. Resolve aliases and nested roots. A folder and each client category must have a single importer. |
| Return | Prior manager settings, independent backups, Singularr choices before the move, a time-stamped ledger of newer events | Compare new arrivals, failed releases, later edits, upgrades, exclusions and cancellations. Preserve both histories. Resolve differences before any change in ownership. |

For a real return plan, account for all work in flight, pause new decisions and drain both sides before changing the importer. Re-read the client and Plex. Reconcile each file against the saved identities, including unexpected new files. Confirm the old manager would see the same content and resume only its intended scopes. Keep both sides paused when observations conflict. The rehearsal cannot authorize or perform any of these operations.

### What happens after a title is monitored

| Situation | Singularr behavior | Check next |
| --- | --- | --- |
| A movie releases or an episode airs | Saved choices and dated metadata feed Wanted and the calendar. [Automatic search](#search-for-missing-titles-automatically) looks for it when the library has it on. Explicit overrides take precedence. | Check the exact episode and season, especially after delays or a numbering change. |
| A feed stops or a provider limits requests | Polling and searches share the configured provider budget. A missed window can leave a gap. | Check the account, wait for recovery and run a targeted search for missed titles. A feed entry alone proves no grab. |
| Several offers describe the same work | A decision can reject an offer. Singularr checks existing work before submitting to the external client. | Inspect source, release, selected route, rejection and client evidence before retrying. |
| A better copy appears | It waits for your confirmation, or replaces the file when the library [replaces automatically](#replace-files-automatically). Permissions and file protections apply both ways. | Review the same cut or exact episode. Check **Replaced files** and bring an original back if the new one is wrong. |
| A client response or Plex listing is late | Missing confirmation stays pending. Recovery rechecks recorded work after a restart. | Reconcile the client identity, import receipt, disk and readable Plex part. Avoid a second submission. |
| A household member requested the title | Approval and fulfillment use the selected scope. A sibling episode cannot prove delivery. | Verify access and the viewer's own receipt. Prior request history is separate. |
| A language is missing | [Subtitle inventory](native-subtitles.md) checks track evidence. Singularr can [look for missing ones](native-subtitles.md#find-missing-subtitles) on OpenSubtitles.com. | The timing is not adjusted to the sound. Keep any required subtitle workflow available. |

Download clients and Plex stay external. Processing depends on a separately installed worker when used. None of these checks requires disconnecting a working manager.

## Add TRaSH Guides to a quality profile

Open **Rules → Guides** and choose **Movies** or **Shows**. Under **Custom formats**, check one or more rows, choose a score set, then select **Add selected**. The **Add to** menu lets you create reusable rules or attach the selection to an existing profile. Review the points and confirm. The selection can span table pages. Repeating the same import leaves matching rules and scores in place.

For an owner-defined Singularr movie or show library, open a title and choose **Search with Singularr**. Select the library and, for a show, one episode. An optional movie edition restricts which cuts are taken; without one, a release must be the cut of the current file. Each release shows its match (by provider ID or by name), the episode and cut its name gives with the words that name them, its score in the selected profile with every part named, and every reason it is refused. The release the automatic search would take is marked; when it would take none, the reason stands above the list. Open a release for its details. Open the source summary to see empty responses, unavailable sources and result limits.

Scripts can make the same read with `GET /api/v1/titles/{id}/native-releases`. Supply `library` and its `nativeSearchRevision` from `GET /api/v1/workspace` as `revision`. Include `season` and `episode` for a show, or optionally `edition` for a movie. A changed library requires a new revision. Use **Grab** to submit an eligible release to a supported external download client when its permissions allow it.

The answer carries each offer's `accepted`, `reasons`, `parts` and `outcome`, the library's `current` file, and the automatic `decision`: `take` with the offer's place in `results.offers`, or `hold` with its reason. Among the accepted releases the automatic search takes the one the profile ranks first: its quality step, then its score with the penalties its name leaves open counted against it, then the source's priority and the seeders. It takes none while the quality profile is unavailable or was edited since the search, the library or its current file changed, the current file was not read, a protection keeps the current file (the title's tags in its managers apply, as for a library managed by Radarr or Sonarr), or the first release's episode, cut or title is not confirmed. A release matched by name is compared with every name TMDB lists for the title, without accents, apostrophes, `and` and `the`. A movie's release needs a year of its own: that of the title or of one of its releases, or one beside it when no other known movie of the name came out then. An episode's needs none, unless TMDB lists another show of that name with at least a tenth of its votes; then the year or the country must stand in the name. A provider ID from another source that offers the same release confirms it. Without an answer from TMDB both need the year. A fact a release name does not state, such as its codec or size, earns no points, and a rule that refuses a codec, a source or a size refuses such a release; small penalties a name leaves open count together, against the minimum and against the margin over the current file. A name that states no language is read as no dub, and one with no HDR word as SDR.

**FreeLeech** and **P2P Internal** use the flags reported by the indexer. The movie format **126811** also checks the group and release name. In **Interactive search**, open a release to see its flags or filter the list by a flag name. A missing report earns no flag points. Existing library copies use the flags supplied during manager sync.

To start with a guide’s complete quality ladder, select one or more rows under **Quality profiles**. Review the included format counts and confirm. The new profiles appear under **Rules → Quality profiles**. Existing manager assignments stay in place. A policy pinned to a file can be imported into the editor before making changes.

API clients can preview a selection with `POST /api/v1/profiles/guide-import`. Send the guide revision, app, kind and keys, and optionally a profile ID and score set. To save that selection, include `apply: true` and the preview’s `version` as `policyVersion`. A changed policy or guide revision requires another preview.

## The old shape

A profile in the managers is a quality ladder plus a score for every custom format. Every release group is its own custom format. A policy built that way has 113 traits, most of them one release group each, each with points in four profiles. It is hard to read. Changing a preference means editing numbers in many rows.

## What a person edits

Three things: lists, quality profiles and naming conventions.

### 1. Lists

A **list** is a named set of release groups or streaming services that are treated alike. "Remux, tier 1" contains FraMeSToR, CiNEPHiLES, TRiToN and others of that standing. A change to a list applies to every profile that ranks it.

- Members are chips: type to add, click to remove, drag from one list to another.
- A list shows its effect on the library: how many files come from its members and which members have none.
- "Unlisted" shows the groups seen in the library and in the managers' history that are in no list. The most frequent come first. Lists are built from the groups that actually appear.
- Lists ship with defaults. They are data and can be edited or removed.

### 2. Quality profiles

A **quality profile** consists of the answers to five questions. Each question is one compact control. None of them asks for a number.

1. **Target.** Movies or shows; the resolution (720p, 1080p, 2160p); the sources in order of preference as a strip of chips (Remux, Blu-ray, WEB-DL, WEBRip, HDTV), reordered by dragging. Two markers sit on the strip: **Accept from** (nothing below it is taken) and **Stop at** (a file at or above it that also meets every preference marked "required" is final).
2. **Picture.** Dynamic range (Dolby Vision, HDR10+, HDR10, SDR) and codec (HEVC, AV1, H.264). Each has one of four stances: **Prefer**, **Allow**, **Avoid**, **Block**.
3. **Sound.** Formats (Atmos, TrueHD, DTS-HD MA, DTS, E-AC-3, AAC, Opus), channels and languages (original language, others). The same four stances apply.
4. **Release groups and services.** The lists, ranked by dragging. A higher list means a stronger preference. A list can also be set to Avoid or Block. Releases from no list rank between the last preferred list and the first avoided one.
5. **Size and upgrades.** A size range per hour of runtime on a two-handle slider; **Upgrade until** (the Stop at marker); **Upgrade when** (any better release, or only a clearly better one); and whether a smaller file wins a tie.

Every other property of a release (an edition, a repack, an AI upscale, a hardcoded subtitle, a sample) has a default stance. These properties are listed under **More** in the same four-stance form. More is closed by default. A sign language version, with an interpreter in the picture, is blocked unless you choose otherwise, in every profile you make or import.

A profile has a one-line summary made from these answers. Its card shows the summary: "1080p, Remux to WEB-DL, prefers Dolby Vision and Atmos, tier 1 groups first, 4 to 30 GB per hour".

### 3. Naming

A **naming convention** has a template for each named thing: movie folder, movie file, series folder, season folder and episode file. A template is built from tokens picked from a list (title, year, edition, quality, dynamic range, audio, codec, release group, the ids), with literal text between them.

- On a movie or show, open **Files** and choose **Preview names**. Select all files, one season or one file. The preview uses the saved local file rule. Without one, it identifies the Detailed preset as an example. It never reads a manager's settings. A rule that needs manager format settings shows why the file was skipped. Files found by a folder scan count toward conflicts and appear as Untracked. The preview changes nothing. In a library Singularr manages, [Rename or delete](#rename-or-delete-files) applies the rule.
- Each row shows a file's current and proposed names without its folder. Shared episode files appear once with all episode numbers. Movie editions and file extensions stay in the name. Conflicts include another catalog file in the same folder on that title or two files that would get the same name, even outside the selection.
- **Copy name** copies a changed name. **Cancel** closes the preview. Neither action moves a file or saves a rule. The preview checks up to 2,000 catalog files for this title. If the list is incomplete, it marks changed names as skipped. Files outside the title or absent from the catalog are outside this check.
- The preview in Rules is live and uses real files from the library. It shows the current name beside the template's name for a handful of titles. The titles can be changed.
- A preview reads at most 2,000 of the library's names. A larger library is checked on a sample spread over it; **Check all** checks the whole library a part at a time, each part after the last file read. One preview per template is asked at a time, and at most six run at once on the server; a template is at most 1,024 characters.
- A library with no file of a kind previews sample titles that ship with the product, and says so.
- A preview that cannot answer says why under its field: a token that does not exist, a library that could not be read, a manager whose custom formats could not be read, a server busy with other previews, no answer in time, or a session that expired. A manager's naming and its custom formats are asked apart, each with a 3 second limit, and at most once every 10 seconds whoever asks; an answer that comes later is kept for the next preview. An answer serves a minute without asking again; after that, while the manager does not answer, its last answer is used however old, and the page says when it was read.
- A save asks the managers afresh: the kinds not saved yet are saved as the manager names them, so a save waits for that manager. One that does not answer now is taken at its last answer; a save that needs one that has never answered is refused.
- An import, a replacement and a rename name files by the same conventions as this page shows. A kind not saved yet is named as the first connected manager of its side names it (Radarr for movies, Sonarr for shows). Singularr saves that the first time it names such a file, and when a library of that side moves to it, so disconnecting the manager later changes no name. While that manager does not answer, the import waits with "Radarr naming unavailable" and is named when it answers. With no manager connected, the Detailed preset names the file and nothing is saved.
- Each template has a **colon rule**: what a colon in a title becomes in the name. The five rules are the managers' own. **Smart** writes a colon before a space as ` - ` and any other as `-`. **Remove** leaves it out. **Dash**, **Space dash** and **Space dash space** write `-`, ` -` and ` - `. "Mission: Impossible" is named `Mission - Impossible` by Smart and `Mission Impossible` by Remove. Remove also joins what stood around a colon with no space after it: "3:10 to Yuma" is named `310 to Yuma`, as Radarr names it.
- A manager's preset brings the manager's colon rule, and a kind named as its manager names it uses that rule too. One of Singularr's presets keeps the rule chosen. A manager that writes colons with a text of its own is taken as Smart, and the page says so. A manager set to leave out the characters a file system refuses leaves out the colon; the other such characters are still written Singularr's way (`/` as `+`, `?` as `!`). The rule is not shown for a template that writes no title or edition, such as the season folder's.
- Presets cover the common conventions: the connected managers, Plex, and a detailed convention for movies and episodes.
- "Does not match" lists the files whose names differ from the convention.

## Explanations

- **Live ranking.** Paste one release name per line in Ranking. Compare the first two side by side. A quality step takes priority over points. On the same step, the higher score wins. Equal scores on the same step give a tie. Expand Score and reasons for the points behind each result.
- **Current file.** Enter a title such as `movie-603` to check the first two releases against its files. If two titles share a provider ID, enter the local title number. Include the release year and, for a show, one season and episode. A cutoff or protection can keep the current file even when a release ranks first. The preview checks up to 12 files in the editor. A missing match, multiple matching files or a shared episode file leaves the upgrade uncertain. With both fields empty, Ranking shows sample files. A preview never saves a draft or asks a manager to change a file.
- **Verdict traces.** A verdict names the answer that earned or cost a release its place ("Release groups: Remux, tier 1", "Picture: Dolby Vision preferred"). Trait ids and numbers appear on request.
- **Advanced rules.** A condition outside the five questions (the engine's full condition language) can be written as a rule with a stance under More. On import, the unusual traits of an existing policy become advanced rules. Most profiles have none.

## The score of a file you already have

A release on offer has one name. A file in the library has more behind it, and Singularr scores it the way Radarr and Sonarr do:

| What a rule looks at | For a file you have | For a release on offer |
| --- | --- | --- |
| Words in the name | The name the file had in its download, or the name it has now. One of them is enough | Its name, without the movie's own title |
| Languages | Those of its sound tracks, and those Radarr or Sonarr recorded. Without either, what its name says | What its name says, else the title's original language |
| Release group, edition | What is on record, else what the name says | What its name says |
| The profile's language, and words a release profile refuses or requires | Nothing. They never lower the score of a file you have | The release is refused |

The name in the download comes from the history of Radarr or Sonarr, so it stays known after a file was renamed. An "except" language rule holds when the file has any other language.

A rule of your own that blocks something still shows on a file you have. Only the refusals that came over from a manager's profile count for releases alone.

## Compilation

The authoring model compiles to the engine's policy. Scoring, verdict traces and the shadow comparison with the managers are unchanged.

- A list becomes one trait whose condition names all its members.
- A stance on a built-in attribute becomes points on that attribute's trait. Prefer and Avoid get a weight from their position (earlier in a ranked group is stronger). Allow is zero. Block rejects.
- The ranked lists get descending weights. No combination of smaller preferences reorders two adjacent lists. The one exception is a profile that upgrades for a clearly better release.
- The source strip is the ladder. Accept from is the minimum and Stop at is the cutoff.
- The compiler is a pure function with its own tests. The compiled policy is shown read-only for anyone who wants the numbers.

## Storage

- Profiles, lists and naming conventions are Singularr's own data. Every change is in the journal. Earlier versions are kept for comparison and undo.
- An installation can still pin its policy in a file. The pages then show the policy read-only with its source and offer to import it. Import turns a file's traits into this model. Traits that only name groups become lists (groups with the same points in every profile go into the same list), so every release scores exactly as in the file. **Fewer lists** also puts groups with close points together and gives them their average. That is easier to read, but a release then scores near the file's points instead of at them, and a file the old points would have kept can be replaced. Attribute traits become stances. The rest become advanced rules.
- Export returns the same file form.

## Effects

- A preview tests a draft without changing a library. Saving changes the profile in Singularr. A library that uses the profile applies it to subsequent decisions. Saving alone does not grab a release or replace a file.
- Radarr and Sonarr retain their quality profiles, format scores and naming settings. Compare the same releases with their results before switching managers.

## API

- `GET /api/v1/profiles`, `POST`, `GET /{id}`, `PUT /{id}`, `DELETE /{id}`, `POST /{id}/duplicate`. A profile's body is the five answers plus More and advanced rules.
- `GET /api/v1/lists`, `POST`, `PUT /{id}`, `DELETE /{id}`; `GET /api/v1/lists/unlisted` (groups and services seen and in no list, with counts).
- `GET /api/v1/titles/{id}/rename-preview` returns the rule source, number checked, whether the result is partial and the file names with their status.
- `GET /api/v1/naming`, `PUT /api/v1/naming/{kind}` (a template, and `colon`: `smart`, `delete`, `dash`, `spaceDash` or `spaceDashSpace`; left out, the rule saved stays); `POST /api/v1/naming/preview` (a template, `colon`, titles, `after` to check the whole library a part at a time, and `fresh` to ask the managers again; returns the current and resulting names, the count of names that differ among those checked, and whether the managers' custom formats were read); `GET /api/v1/naming/presets`.
- `POST /api/v1/profiles/preview`: a draft profile and a title (or a set of release names). Returns the ranking with reasons without saving.
- `GET /api/v1/policy` returns the compiled policy and its source (file, or saved with its version).
- `POST /api/v1/policy/import` (the pinned file into the model) and `GET /api/v1/policy/export`.

## Pages

In **Rules**, open **Quality profiles** to test a profile and **Custom formats** to inspect the matches. **How scoring works** explains the quality order, minimum and upgrade rules. **Lists** groups services and release groups. **Naming** previews file names. **Guides** lets you review supported TRaSH Guides imports. **More** includes editions, protections, request rules and the compiled policy.

## Search with Singularr

In **Indexers**, choose **Add indexer**. Enter the provider's Newznab (Usenet) or Torznab (torrents) API endpoint and its key if required. Use **Test** to see whether it supports movies and individual episodes. You can pause a source from **Edit**. Register the provider's actual feed URL. A tracker website or a Prowlarr indexer definition needs its own compatible API or a provider-specific adapter.

On a title, choose **Search with Singularr**, select a Singularr library with a quality profile, and choose an edition or a single episode as appropriate. Singularr queries enabled direct providers, displays which ones answered, and scores candidates against the selected library profile. A configured Prowlarr connection is an optional choice in **Search with**. This search is read-only.

API clients can manage sources at `/api/v1/indexers` and test a saved source at `/api/v1/indexers/{id}/capabilities`. Use the returned revision when updating or removing a source. Omit `apiKey` on an edit to keep the current key, or supply an empty value to clear it. Changing a credentialed endpoint requires an explicit key decision. Singularr release lookup defaults to `source=direct` and accepts `source=prowlarr` for connected installations.

## Search for missing titles automatically

Open **Downloads → Wanted**. **Automatic search** has one row per library Singularr manages: its mode, what it did lately, and buttons for its results, its files and its **Settings**. Every library starts at **Off**. Below it stands every title that is wanted, from Singularr's own libraries and from a connected Radarr or Sonarr.

1. Choose **Trial**, which opens the library's settings. Singularr looks for monitored movies that are out and monitored episodes that have aired, with no file in the library. It makes the full decision and records the release it would take. Nothing goes to a download client.
2. Pick a **Live source** if one is set up: your direct indexers, Prowlarr or Jackett. Set **Live searches per day** and **Hours between repeats**, then **Save**.
3. Open **Results** after a day. **Trial choice** shows the release for each title. **No match** and **Held** give the reason.
4. Choose **On** and **Save** when the choices are right. Later choices go to the library's download client.

| Setting | What it does |
| --- | --- |
| Live source | Asked when no collected release fits. New releases from your feeds and from the indexers chosen in Prowlarr or Jackett are always checked first and use no live search. An episode's is taken from the start of its air date. Requests and failed downloads also use this source once, in every mode. |
| Live searches per day | The limit in any 24 hours, spread over the day. A restart does not reset it. A source that does not answer uses a search. |
| Hours between repeats | The shortest wait before the live source is asked for the same title again. Titles out for up to three days repeat after 6 hours, and up to two weeks after 24 hours, unless your setting is shorter. |
| Search for | Missing titles alone, or upgrades too: held movies and episodes below the cutoff quality or the cutoff score of the library's quality profile. A profile with no cutoff looks for its best quality only. A file whose quality is not in the profile counts when its resolution is below every quality in it. Missing titles always go first. Protected titles are never searched for upgrades. |

When a season has aired and the library lacks two or more of its episodes, releases of the whole season are judged too. The best one is taken once and brings every episode the library lacks. Episodes it already has stay as they are, unless the release is better and may replace them. While a season is still running, its episodes are looked for one at a time.

A search never replaces a file. A better file waits until you confirm it, or the library [replaces it automatically](#replace-files-automatically). A title already in the queue, sent within a day or just imported is skipped. So is a release that was taken before and refused, failed or removed at import. Searches stop while integration sync is off, after a restore until you resume the workspace, and for an archived library. Choosing **Off** also stops a search that is on its way before it sends anything.

Scripts can read `GET /api/v1/acquire/schedules` and `GET /api/v1/acquire/schedules/{library}/results`, and save with `PUT /api/v1/acquire/schedules/{library}` and the revision last read. An API key needs the `files` grant for them.

## Replace files automatically

A better file for a movie or episode you already hold waits as **Upgrade held** until you confirm it in the import's details. A library can also do this itself. Both ways need **place** and **replace-import** switched on for the placement worker, in **Settings → Integrations**.

1. In **Downloads → Wanted**, find the library under **Automatic search** and open its **Settings**.
2. Set **Better files** to **Replace automatically** and choose **Replacements per day**.
3. Choose how long to **Keep replaced and deleted files**, then **Save** and confirm.

| Setting | What it does |
| --- | --- |
| Better files | **Confirm each one** leaves each better file waiting for you. **Replace automatically** runs the same checks as your own confirmation: the same cut or the same single episode, a better result in the quality profile, unchanged files and no protection. A file that does not pass keeps waiting, and the import says why. |
| Replacements per day | The limit in any 24 hours. The rest wait for room. A restart does not reset it. |
| Keep replaced and deleted files | **No limit** removes nothing. With a number of days, a replaced original or a [deleted file](#rename-or-delete-files) is removed for good once they pass. A new number counts from the day you save it, for the files already kept too. |

Each file is kept in `.singularr-recovery` below the library's folder, on the same disk, until it is removed. Check free space before choosing a long time or a high limit.

**Replaced files** lists each replacement with its original. **Bring back** returns the original to its name and moves the file in its place aside, where it is kept for the same number of days. It does not matter whether Tdarr or another tool re-encoded or renamed that file since, or deleted it. If the folder has several files of the same movie or episode, keep one first. That title is not replaced automatically again until you confirm a replacement yourself.

After its days, an original is removed only while the title still has a file. Otherwise it stays, and the row says why.

Every kept file is checked about every 6 hours. One that is missing or damaged shows **Cannot be restored** here, in **Activity** and in the [metrics](configuration.md#metrics).

Setting the library back to **Confirm each one** also stops a replacement that has not reached the placement worker.

Scripts can read `GET /api/v1/acquire/schedules/{library}/replacements` and bring an original back with `POST /api/v1/acquire/replacements/{act}/undo`, with the owner's session or a key with the `files` grant.

## Rename or delete files

In a library Singularr manages, open the title and choose **Rename, move or delete** beside **Files**. The placement worker makes the change. Switch on its **Rename a library's files** or **Delete a library's files** in **Settings → Integrations** first. Both are off until you do.

1. Choose **Rename** or **Delete**. For a show, choose the season.
2. Check the list and select the files. **Rename** starts with every file whose name differs from your saved file rule. **Delete** starts with none.
3. When deleting, leave **Unmonitor this movie** or **Unmonitor these episodes** on unless you want them searched for again.
4. Confirm with the button at the bottom. **Changes** shows when it is done.

- Subtitles, artwork and other files that start with the video's name go with it, [those Singularr wrote](native-subtitles.md#subtitles-from-a-download) too. The list names them. Everything else in the folder stays.
- A renamed file stays in its folder. A name already in use is a conflict and is not overwritten.
- If a file changed after the list was read, nothing in its set moves. A change covers up to 40 files at a time, so a long season can take several.
- A deleted file moves to `.singularr-recovery` and still takes up space. **Restore** brings it back, with its folder and its monitoring. It is removed for good after the days set for **Keep replaced and deleted files**. With **No limit** it stays.
- A protected title cannot be deleted. Neither can a file with an import under way, or one whose replaced original is still kept.
- The media server is asked to look at the folder when its scan action is on. Otherwise it notices at its own next scan.

**Downloads → Wanted → Deleted files** lists every deletion a library still keeps.

### A file that holds several episodes

One file can hold several episodes while its name says one. Singularr then counts the others as missing and searches for them. When the file runs as long as several episodes in a row, and the following ones have no file, the show's page says so below the file: **Runs as long as S01E01-E03**.

1. Choose **Set episodes** there. The dialog opens with these episodes chosen and shows the new name.
2. To give it others, choose **Change episodes** and set the first and the last one.
3. Confirm with **Rename 1 file**. The season then counts them all, and the search for them ends.

An episode that has a file of its own cannot be given. **Undo rename** under **Changes** brings the old name back. Singularr never changes a file because of its length alone.

Scripts can read `GET /api/v1/acquire/libraries/{library}/files` and send the files with their `review` to `POST /api/v1/acquire/libraries/{library}/files/changes`, with the owner's session or a key with the `files` grant. `POST /api/v1/acquire/file-changes/{id}/undo` takes a change back.

### Keep a folder for a quality profile

One library can hold HD and 4K titles in separate folders. In **Settings → Libraries**, open the library and give each folder its **Titles**: any quality profile, or one of them.

- A new title is made in the folder of its profile. Without one, it goes to a folder for any profile.
- When a title takes another profile, its folder moves. Switch on **Move a title's folder to another folder of its library** under the placement worker for that.
- A title with a folder chosen for it alone stays there.
- A folder kept for a 4K profile lets the library take [4K requests](household-requests.md#choose-separate-hd-and-4k-libraries) beside HD ones.

### Move a title to another folder

A library with several folders, such as one for HD and one for 4K, can move a title from one to the other. Switch on **Move a title's folder to another folder of its library** under the placement worker first. Then choose **Move** in the same window, and the folder it goes to.

- The title's whole folder moves in one step, with everything in it. If a folder of the same name is already there, nothing moves.
- **Undo move** takes it back. A file replaced or deleted before the move returns only once the folder is back.
- An open import of the title, or a file of it in processing, holds the move until it is done.
- Both folders must lie under one mount of the placement worker. Two mounts count as two disks, even when they are folders of the same one. Mount their common parent once.
- A flow that [gives a movie another quality profile](configuration.md#a-smaller-file-under-another-quality-profile) moves its folder too, when that profile has a folder of its own.
- Scripts send `action` as `move`, with the `folder` and one of the `folders` the files' list gives as `to`.

## Import a finished download by hand

A download that Singularr did not start, or whose files it could not tell, can still go into a library Singularr manages. Open its menu or its details on **Downloads** and select **Import manually**, or **Match files** when the import waits for a match. Only the owner can.

1. Choose the library, the title and, for a show, the season. **Read files** looks at the download and changes nothing.
2. Check what each video is: its edition, or its episode. Choose the last episode too when one file holds several. Every file shows its new name, or why it cannot go in.
3. **Import** places the selected files. The others stay in the download.

- A file the quality profile refuses can go in with **Import anyway**, while the library holds no file in its place.
- A file that is better than the one held is a replacement. It is imported by itself and reviewed like any other replacement.
- A file that is no better than the one held stays out.
- Executables, disc images and files that cannot be read are never imported.

The download must be finished, in the download folder, and in no manager's queue. The placement worker copies the files, so a torrent keeps seeding.

A download that holds only archives waits ten minutes for another tool to unpack them. A torrent unpacked in its own folder is imported from there.

## Following a series without Sonarr

On desktop, open **All monitored titles** at the end of **Downloads → Wanted**. Under **Shows** pick the series and season, and the library when there is more than one. A series choice covers later regular seasons. Specials start off. A season choice overrides the series and an episode choice overrides both. Changing a broader choice replaces the narrower choices beneath it, so review exceptions before changing a whole season.

**Open series** shows the Singularr monitoring controls for the selected library. A Radarr or Sonarr badge summarizes monitoring by that service. Use the season on the series page to refresh episode details, then refresh Wanted. Wanted reads saved observations only. If the schedule is stale or the episode count changed, check the series page before searching.

| What you see | What to do |
| --- | --- |
| Missing | An aired episode has no known file here. After a feed gap, review direct search on the exact episode or search the season's missing episodes. Automatic search can send a release to the external client. |
| Upcoming or unscheduled | Wait for an air date and refresh. A delay or hiatus leaves your saved choices in place. |
| Check server files | Read the library again. A show listing with incomplete file evidence cannot establish which episodes are missing. |
| Review episode order | Compare the current episode and its original provider identity. Confirm the intended overrides again. A saved override stays on its numbered slot. Automatic episode search holds a conflicting order. |
| Below target | A file is present. Review the individual release, score and protections. Season catch-up skips held files. |
| Upgrade held | Review the exact episode in Imports. Replacement needs permission and your confirmation, or a library that [replaces automatically](#replace-files-automatically). Verify the new item in Plex. |

A file covering two episodes counts once for each named episode. The pack title alone proves no coverage. Review failures separately from successful siblings in Activity. A failed download can retry its own scope. An existing verified file prevents automatic failure recovery from replacing it. A shared file, ambiguous numbering and an absolute number without a verified season mapping need manual review. Singularr does not convert alternate numbering schemes. To return to an original, use **Bring back** in **Replaced files**.
