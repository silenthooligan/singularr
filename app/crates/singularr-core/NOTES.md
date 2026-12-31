# singularr-core working notes

Notes from the parser, policy and corpus work on branch `core` (22 Nov 2026). They record what was found and decided, so the next change starts from facts.

## How to check

```
cargo test -p singularr-core
cargo clippy -p singularr-core --all-targets -- -D warnings
cargo fmt --all -- --check
cargo build -p singularr-core --target wasm32-unknown-unknown   # a step of tools/gate.sh
cargo run -p singularr-core --example corpus_report        # rewrites .agent/raw/corpus-report.md, a few minutes in a debug build
cargo run -p singularr-core --example parse_name -- "Cam.2018.1080p.NF.WEB-DL.DDP5.1.x264-NTG"
cargo run -p singularr-core --example guide_sample        # rewrites web/data/guides.json and its reduced copy; --check compares
```

`corpus_report --dump <dir>` also writes every disagreement as TSV (`parse.tsv`, `scores.tsv`, `replay.tsv`).

## Results on 22 Nov 2026 (.agent/raw/corpus-report.md has the detail)

- Parse, raw agreement with the arr record: movies quality 96.4%, group 74.1%, edition 97.8%; episodes quality 81.0%, group 100%, season and episode 100%. Every disagreement is in a bucket where Singularr is right or the name is ambiguous. None is left as a parser miss.
- Scene names only (Radarr): quality 99.5%, group 93.3%. The low movie group rate comes from the pipeline's relabeled files.
- Episode scores against Sonarr's own: 87.1% exact with media info, 99.8% within 100. 300 files were scored by Sonarr from a name the export lacks. Without them: 2,173 of 2,194, 99.0%.
- The replay of the arrs' custom formats gives Sonarr's real score for all 2,224 episode files whose scored name the export carries.
- Movie scores against that replay, as recorded: movies-hd 97.0% exact (99.7% within 100), movies-uhd 97.6%, jellyfin-movies 98.8%. All 131 differing files are explained: 123 by faults or gaps in the arr's patterns, 8 by a name that disagrees with the file or has no anchor.

## Corpus facts (fixtures/)

- `radarr_movies.jsonl`: 4,470 movies, 4,328 with a file. 2,480 have `sceneName`, 1,750 only `originalFilePath`, 98 neither.
- Every Radarr and Radarr (Jellyfin) movie file has `customFormats: []` and `customFormatScore: null`. Movie scores cannot be compared with Radarr's own numbers. The report replays Radarr's custom formats instead (see below).
- `sonarr_episodefiles_sample.jsonl`: 2,494 files, 966 with `sceneName`, none with `originalFilePath` (the Sonarr API does not return it). All carry scores.
- The arr scores a held file's title rules against the scene name, else the original file name, else the current file name, and also against the current file name. The current file name carries media info tokens (`[EAC3 5.1][x265]`), which is how a silent scene name still earns "5.1 Surround".
- Source, resolution and remux rules use the file's recorded quality, not the title. Group rules use the recorded group.
- Custom format logic: specs are grouped by type. In each group every required spec must pass and at least one spec must pass. All groups must pass. So "title X" plus "group X" (both optional) means title AND group.
- 300 Sonarr files with no scene name match a streaming service that their library name does not show: Sonarr scored them from the original file name, which the export lacks. No reader of the export can reproduce those scores.
- About 930 movie files have a pipeline name (`-[SHB]`, `-[SHR]`, `-[SHT]`) whose group the record no longer has (relabels of 12 Oct and 1 Nov 2026). 128 pipeline names state `BluRay` for a file the record has as WEB or Remux.
- 105 scene names end `x265 RARBG ORARBG` (an indexer rewrote `x265-RARBG`). `ORARBG` is treated as an uploader tag.

## Faults found in the arrs' own rules (worth telling the owner)

- **Unanchored group patterns.** `ImE` (a QxR member) is a bare pattern, so the QxR format also matches the groups SHOWTiME, OLDTiME and Anime Land. Six Warehouse 13 episodes score 1550 in Sonarr instead of 50, and movies from those groups get QxR's 1500 in Radarr.
- **The low channel count exclusion** of the surround formats, `[^0-9][1-4][ .][0-1]`, matches `AV1 10bit`. Every AV1 pipeline file loses its 5.1 or 7.1 points in Radarr (93 files). It also hits a sequel number in front of a resolution (`Taken 3 1080p`).
- **Title words.** "Special Edition" matches `Special` in Midnight Special, "IMAX" matches Climax.
- Radarr stores the DirtyHippie group as `60fps-DirtyHippie`. The policy lists both spellings in the trait and in the protection.

## Parser decisions

- The title ends at the last year before the first strong technical token, or at an episode marker, or at the first strong technical token. Strong tokens are resolutions, unambiguous sources and video codecs. Words such as Cam, TS, Screener, Proper, Extended, Web are never strong.
- Offsets in `ParseNote.at` index `ParsedRelease.raw` (the trimmed input). The token is the text as written at that offset. A test checks this for every note of every test name.
- `HDR` alone reads as `HdrFormat::Hdr` (new variant), `HDR10` as `Hdr10`. The arr scores them differently (100 against 500 in the 1080p movie lane).
- DVD and SDTV imply 480p, a service tag with no source implies WEBDL. Each carries a note that says "implied".
- A name with a resolution and no source keeps `source = None`. Sonarr and Radarr assume HDTV there.
- RM4K and "4K Remaster" give editions `Remastered` and `4K Remaster`, never 2160p. `UHD` and `4K` give 2160p only when no `NNNNp` token is present.
- Group rules, in order: `-[GROUP]`, the text after the last dash (also spaced and long dashes), the last word of the last technical `( .. )` block, a trailing word after technical tokens, a trailing `[TAG]`, a leading `[TAG]`. A trailing `[TAG]` after a group is the collective. Two trailing bare words are group and collective (`Tigole QxR`).
- Not taken for a group: technical words, compound tails (`DL`, `HD`, `Ray`), a single letter, a word cut by `...`, the beginning of a technical word (`Com`, `10bi`), a site suffix (`.nu`), `RG`.
- Known hyphenated groups are a list (`D-Z0N3`, `UTR-HD`, `Fight-BB`, `Blu-Bits`), as are two-word groups (`Anime Land`).
- Before the year every word is a title word, so `Doctor Sleep Directors Cut 2019` has no edition. A name with no year and no technical token (`Skyfall IMAX Open Matte.mkv`) is all title.
- Anime absolute numbering is out of scope: `Show - 12 [1080p]` stays kind Unknown.

## Policy decisions

- `rules/policy.toml` was generated once from `fixtures/arr_config.json` by a script that is not in the repository. The file is now edited by hand. `tests/policy_file.rs` checks every lane's points against the arr export, so a drift from the arrs shows as a test failure until the arrs are retired.
- One trait per custom format, shared by the arrs where the meaning is the same. Where the arrs differ, the traits are split so each lane can reproduce its arr: `group.afm72` (in Radarr's QxR, Sonarr's own format, the Jellyfin UTR), the TRaSH tiers for movies and for TV, `video.hdr` (Radarr, HDR with no format named) and `video.hdr-any` (Sonarr).
- The quality groups `HQ-1080p` and `2160p` are exported by name only. Their members in the ladders are an assumption: the 1080p (or 2160p) Remux, Bluray, WEBDL, WEBRip and HDTV qualities.
- `Lane.cutoff_quality` carries the arr's cutoff quality for the two Jellyfin lanes. A held copy at that step or better whose score reached `cutoff_score` is final.
- Media info: conditions read the name first and the probe where the name is silent. For HDR each format is a fact of its own, so the probe adds formats the name does not mention. For the audio codec and channels the name wins. The arrs in effect take the union for every rule, so a held file whose name and probe disagree about the audio scores differently here.
- `language` matches only what the name states. `original_language` falls back to `EvalContext::languages`.
- Protections apply only when something is held. Radarr's required-term release profiles (DirtyHippie, open matte) also restrict a first grab for a tagged title with no file. The two ignored-term profiles are traits with -10000, which do stop a first grab.

## Editions (branch `next`, 22 Nov 2026)

- `rules/editions.toml` is the closed list: key, label, aliases, one default (`theatrical`), and `others_before`. `edition::EditionList::shipped()` is that file compiled in; the server reads the file at run time. A test checks that every name the parser can give (`release::EDITIONS`) has a key, so the two cannot drift.
- The parser still finds the edition words (after the title only, which is what keeps "Midnight Special", "The Final Cut (2004)", "Directors Cut (2016)" and "DC League of Super-Pets" out). The list decides which edition they are. `read_release` for a parsed name, `read_text` for Radarr's edition field and `{edition-..}` labels, `read_copy` for a held copy (the name with the arr's edition, the arr's text where the name reads to nothing).
- One edition per copy. With several names the list's order decides: cuts, then an unknown named cut (`other:<slug>`, label as written), then presentations, transfers, labels, the default last. `DC RM4K` is a Director's Cut that is also `remastered`; `Ulysses Cut RM4K` is `other:ulysses-cut`. Remastered and Criterion are editions of their own, as Radarr and Plex treat them, so a plain copy does not compete with a held remaster.
- New parser case: `Black and Chrome`, `Black & Chrome Edition`.
- `policy::decide_edition`: a lane holds one copy per wanted edition; the candidate is compared with the held copy of its own edition through `decide`, so protections still apply. A candidate of an edition the title does not want is held with that reason. `wanted = None` means the editions held. The open matte protection in `rules/policy.toml` stays, and `decide` keeps honoring it; `open_matte_is_kept_by_the_edition_rule_alone` shows the edition rule gives the same answer without it.
- `naming::LibraryNaming`: Plex `{edition-Label}` after the ids, Jellyfin ` - Label` after the year. `parse_library_name` reads the Jellyfin form back when the label reads as an edition.
- Corpus (.agent/raw/corpus-report.md, Editions): 600 of 4,409 movie files carry an edition (596 Radarr, 4 Radarr Jellyfin); Singularr's reading of the name alone agrees with Radarr's field on 4,324 of 4,409 files (98.1%).

## Guide data

`guide` reads the files of a guide repository in the TRaSH layout: `metadata.json`, one folder per kind of file and per manager, a folder of descriptions. It fetches nothing and stores nothing. The server's catalog job does both and answers a page from what these readers give. Every text of a guide is data from outside: no path, key, name or size in it is trusted.

The copy and its tests:

- `third_party/trash-guides` is a copy of those files at one commit. Its `SOURCE.txt` names the commit and the two addresses the copy came from. `tests/guide_snapshot.rs` reads every file of it. Every count in that test is a count of the copy and moves with a newer copy.
- `hostile.rs` holds what the readers do with a repository that is broken or hostile, case by case: files built to be slow, a `metadata.json` that changes, markup put together to pass the reducer, characters nobody sees, file names outside the alphabet, files over a limit. Each of its tests fails when the fix it holds is taken out, in an optimized build too.

Files and keys:

- A reader asks an object for every key it knows. A key nobody asked for refuses the file by its name (`Unknown field: specifications[0].weight`). A key of the managers that this build cannot read may change what the item means. Two keys at the top of a file are excepted. `$schema` is skipped. A key that starts `trash_` is the guide's own note: it is noted as unread and the file still reads. The snapshot test asserts that no file has an unread key. A newer copy then shows a new key by its name.
- Unread keys are text from outside (`UnreadKeys`). A key is kept by name only if it keeps the rule of keys. Eight names are kept at most, for one file and for a whole catalog. Every other one is counted.
- A key is 1 to 64 characters of `A-Z a-z 0-9 . _ -`. A file that carries a `trash_id` that reads is keyed by it. Every other file is keyed by the token of its path (`path_key`): `~` and twenty hexadecimal digits of the SHA-1 of the whole path. A kind without a `trash_id`, a file that is no JSON, a file whose name is not read: each has such a key. A key is one plain segment of an address either way. No key of a guide can equal a token.
- A file that does not read stays in the catalog under its key, beside its path and a name: its own where that reads, else its file name. The readers take bytes: a file that is no UTF-8 text, or holds a NUL, is refused by that name.
- A reason opens with its words: a few, the first with a capital, none of them a place in the file. A place or a value follows a colon (`Missing field: trash_id`, `Not UTF-8 text`). A page shows the words (`Problem::words`). The rest is the detail behind them (`Problem::detail`). A reason is one line of 160 bytes at most without a control character (`Problem::new`): it can quote a key of the file. A test reads the readers' own source and holds every reason to the form.
- The reader's JSON value (`guide::json`) keeps the order of an object's keys and refuses a key written twice. `formatItems`, the naming schemes and the profile groups are ordered data. `serde_json::Value` keeps the order only under a feature that changes the key order of every JSON value in the workspace.
- `trash_scores` is walked once (`Fields::ints_opt`). A test counts the lookups by name of one read: they do not grow with the number of score sets.

Names, patterns and what is shown:

- A name, a label, the name of a score set, of a scheme, of a quality has 1 to 200 characters without its outer spaces (`item::name_rule`). It shows something: at least one character that is no space. It holds no control character (`is_control`: C0, DEL, C1, the bidirectional overrides and isolates, the two line separators) and no other character nobody sees (`is_unseen`: the characters of no width, the marks of direction, the soft hyphen, the fillers, the tag characters). The two joiners stay (`is_joiner`): Persian, the Indic scripts and emoji are written with them.
- A template or an address has 1 to 4,096 characters and no control character. Whether a page may open an address is another rule (`text::is_link`).
- A pattern is kept as written, 4,096 characters at most. It may hold a backspace and no other control character: `anime-web-tier-05.json` of both managers writes a backspace where a word boundary was meant (one backslash in JSON). A NUL written as a JSON escape would be such a character. No saved model holds one.
- `text::escaped` shows a pattern with every character nobody sees written out as the escape a .NET pattern reads as that same character: a backslash, `u` and four hexadecimal digits. A backspace never shows as a backslash and `b`: that reads as the edge of a word. A backslash that only made such a character a literal one is left out. `text::visible` writes the same characters out in a path and leaves its backslashes.
- `tables` names the managers' numbers. A reader checks no number against its table. A number without a name is shown as a number. A test pins every number beside its name.

The layout and its limits:

- A path segment of a file to read is 1 to 128 characters of `A-Z a-z 0-9 . _ -`. `metadata.json` may name `docs/json/<a>/<b>` alone: a folder, or one `.json` file.
- `metadata.json` decides which files a catalog has. Its entry in the listing is checked before it is fetched (`layout::metadata_file`): once, a blob id, 64 KiB at most. A file that names no path is refused. A path it names that the listing lacks refuses the listing.
- A key of `metadata.json` this build does not know is noted and what it names is left unread (`Metadata::unknown`): an app, a kind of an app, a key at the top. A new section of the guide stops no pass. The other direction is the refusal: `Catalog::dropped_by` names each kind a catalog has items of that a newer `metadata.json` no longer names.
- `layout::wanted` picks the files and checks the limits of the whole on the listing: 4,000 readings, 32 MiB in all. A file read as two kinds counts twice and is fetched once (`Wanted::to_fetch`). The copy has 904 files, 28,040 bytes in the largest, 1,319,896 in all.
- One file of a named folder that is not read is one `layout::Unread` with its reason. The other files are read. A name outside the letters this build takes or too long, an ending written another way (`X.JSON`), a file over 512 KiB: an item's file and a description alike. Its path is kept whole. A page shows it with each character nobody sees written out, 1,024 characters at most (`Unread::shown`). A license over the limit of one file is left out.
- A custom format's description is looked for under `<name>-<app>.md` first, then under `<name>.md` (`layout::description_paths`). 221 of 242 Radarr formats and 223 of 235 Sonarr formats have one.

Description text:

- `text::plain` drops the markup it knows and renders nothing. The result is `text::Plain`: text from outside, to be escaped where it is drawn. It is no sanitizer: a tag never closed stays text. Every description goes through it as it is read: a description file and the `trash_description` of a format, a group or a profile, a note of the conflicts.
- Tags, comments, includes, statements, macros and attribute lists go over the whole text, round after round, until a round changes nothing: eight rounds at most (`ROUNDS`). The text is stripped twice, before its markdown is read and after it: a mark is followed through sixteen rounds. One nested deeper stays in the text.
- The entities are decoded once, last, after every tag is gone. Nothing reads what they wrote. An author who wrote a tag by its entities gets that tag as text. No depth of nesting makes a tag that is then taken for markup. A number of a control character writes nothing.
- The title of an admonition stays as a line. A head without a title in quotes leaves its own words (`!!! warning` leaves `Warning`). A macro of the guide's site that asks for a format's name is replaced by the file's name (`{{ radarr['cf']['sdr']['name'] }}` gives `sdr`). Any other macro is dropped. A line that would end in the place of such a macro is dropped whole. An image leaves nothing. An asterisk marks emphasis only around words (`*.mkv` and `2*3*4` stay). The include mark of the guide's site counts at the start of a line or after a space (`5-8<-10` stays).
- A title and the line under a name have 200 characters at most (`text::LINE_MAX`). A longer one is cut after a whole word and ends in an ellipsis.
- A format's row carries `text::summary`: the first sentence of its description. A first line that ends with a colon takes the first item of the list under it (`Groups that: Have built a strong reputation ...`). 19 formats of the copy open that way. A text that opens with the head of an admonition without a title has its first sentence in the body under that head.
- `text::is_link` decides whether a page may open an address of the guide: `https` on github.com, trash-guides.info or regex101.com, no user, no port, no quote or angle bracket. Any other address is shown as text.

The catalog and what a page asks:

- `catalog` holds the items of one revision by app, kind and key. It answers what a page asks across files: the groups that hold a format, the profiles that use it (by their own file, or through a group that names them), its description, what it excludes. Of two files that carry one key the first by path is kept. `twice` names the other.
- `view` holds the rows and the items the server's routes answer. They are serialized as they are. `view::Tables` computes the rows of every table and the summary once for a catalog: a row of a format looks through every group and every profile. A row and an item carry the file's path, the reason of a refused file in its words and the detail behind them.
- The link to an item's file is built from its path with each segment percent-encoded. No link is built for a path that cannot be one: a backslash or a character nobody sees in it, a path cut for showing, an address `text::is_link` refuses.
- The example `guide_sample` writes the Guides tab's sample (`web/data/guides.json`) and its reduced copy (`server/tests/fixtures/contract_guides.json`) from the copy through `view`. Run it after a change to `view` or to the copy.
- The blob id comes from the `sha1` crate. The lock file held it before through sqlx. The core builds for `wasm32-unknown-unknown`: `tools/gate.sh` builds it.

## Open items

- Decide whether a held copy should be scored probe first (the file is the truth) instead of name first. The report's "name and file disagree" buckets are the cost of name first.
- The server must take a held copy's group, quality, revision and edition from the arr's record, not from the pipeline's file name. The report's "as recorded" column does this.
- Radarr's scores were not exported. Export `customFormats` and `customFormatScore` for movie files and the movie comparison becomes direct.
- Sonarr's original file names are not exported, which leaves 300 scores unexplained by any name in the fixtures.
