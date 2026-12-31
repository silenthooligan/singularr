# Movie editions on disk

A file named `Movie (2010) {edition-Unrated Extended} [1080p].mkv` carries its cut through a library rebuild. Use one marker per file. A numbered anniversary or a combined cut belongs in that marker. Leave an ordinary, unmarked release unlabelled.

## Review the Native movie backlog

On desktop, open **Wanted** and choose a Native movie library. Filter saved choices by title or TMDB ID. Two libraries can make different choices for the same film. A movie can be monitored before Plex lists it. Turning monitoring off keeps the title in the library.

| Task | Evidence in Singularr | Owner follow-up |
| --- | --- | --- |
| Check release dates | Digital and disc dates take priority. Without either date, allow 90 days from the theatrical or general release. | Refresh stale metadata before relying on release dates. |
| Find outside imports | A successful Plex read can detect arrivals, changes and disappearances. | Check access and section mapping for unreadable files. |
| Compare a list | **Check a movie list** compares up to 100 TMDB IDs, removes duplicates and respects off choices. | Apply choices individually. List synchronization and persistent do-not-add rules remain manual. |
| Recover a feed gap | The backlog shows collection gaps and the last automatic search outcome. | Check limits, search the missing interval and verify download and import separately. |
| Review an upgrade | Each file has a score and protections. The movie status uses the highest score. The candidate still needs the right cut, quality, required formats and improvement. | Check naming, free space for both files and destination conflicts. A score alone cannot authorize replacement. |
| Reorganize files | The title page can preview names. | Bulk moves, renames and replacements are outside this workflow. |
| Recover an original | Same-cut replacement requires both placement permissions and owner confirmation, or a library set to [replace automatically](profiles.md#replace-files-automatically). **Downloads → Wanted → Replaced files** lists each original and can bring it back. | Without Singularr, restore by hand. Pause changes, preserve both files, verify identities, restore to an empty slot, rescan and check the exact Plex movie, cut and file. Leave the seeding source intact. |

The backlog does not schedule searches, subscribe to lists, change permissions or start replacements.

## Singularr

On a processed movie, the selected copy's edition follows the output through naming and placement, including a custom template using `{name}`. In Connected import, choose the edition on the import preview. Singularr checks the manager's naming configuration and verifies the resulting filename when it confirms the import. If Radarr only recognized part of the cut, check the file's Edition field and preview its rename.

## Radarr

Enable **Settings → Media Management → Rename Movies** and include `{edition-{Edition Tags}}` in **Standard Movie Format**. For example, use `{Movie CleanTitle} ({Release Year}) {edition-{Edition Tags}} [{Quality Full}]`. Radarr owns the file move and its recognized companion files.

For automatic correction of shortened editions, mount [the import script](../tools/radarr_editions.py) as an executable in the Radarr container or installation. It requires Python 3 in the environment that runs Radarr. In **Settings → Connect → Custom Script**, select **On File Import** and **On File Upgrade** and provide the script path. The script reads Radarr's local configuration or the supplied `RADARR_URL` and `RADARR_API_KEY`. If available, `ffprobe` can recover a same-movie edition from the container title. Conflicting cuts and occupied destinations stop the rename for review.

## Tdarr

For a movie flow that writes directly to a library, copy [Preserve Movie Edition](../tools/tdarr/PreserveMovieEdition/1.0.0/index.js) into `LocalFlowPlugins/User/PreserveMovieEdition/1.0.0/index.js`. Add it after the last encode or rename step, immediately before **Replace Original File** or a move that retains the working filename. Run it on a completed file in the job cache. When the source filename has lost its edition, the plugin can recover a compound cut or numbered anniversary from a scanned container title that matches the movie and year. It keeps the output extension, checks for a conflicting cut or occupied filename, and can retry using the same cache file. A later step configured to generate a new filename must also preserve the edition.
