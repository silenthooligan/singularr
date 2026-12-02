# Movie editions on disk

A file named `Movie (2010) {edition-Unrated Extended} [1080p].mkv` carries its cut through a library rebuild. Use one marker per file. A numbered anniversary or a combined cut belongs in that marker. Leave an ordinary, unmarked release unlabelled.

## Singularr

On a processed movie, the selected copy's edition follows the output through naming and placement, including a custom template using `{name}`. In Connected import, choose the edition on the import preview. Singularr checks the manager's naming configuration and verifies the resulting filename when it confirms the import. If Radarr only recognized part of the cut, check the file's Edition field and preview its rename.

## Radarr

Enable **Settings → Media Management → Rename Movies** and include `{edition-{Edition Tags}}` in **Standard Movie Format**. For example, use `{Movie CleanTitle} ({Release Year}) {edition-{Edition Tags}} [{Quality Full}]`. Radarr owns the file move and its recognized companion files.

For automatic correction of shortened editions, mount [the import script](../tools/radarr_editions.py) as an executable in the Radarr container or installation. It requires Python 3 in the environment that runs Radarr. In **Settings → Connect → Custom Script**, select **On File Import** and **On File Upgrade** and provide the script path. The script reads Radarr's local configuration or the supplied `RADARR_URL` and `RADARR_API_KEY`. If available, `ffprobe` can recover a same-movie edition from the container title. Conflicting cuts and occupied destinations stop the rename for review.

## Tdarr

For a movie flow that writes directly to a library, copy [Preserve Movie Edition](../tools/tdarr/PreserveMovieEdition/1.0.0/index.js) into `LocalFlowPlugins/User/PreserveMovieEdition/1.0.0/index.js`. Add it after the last encode or rename step, immediately before **Replace Original File** or a move that retains the working filename. Run it on a completed file in the job cache. When the source filename has lost its edition, the plugin can recover a compound cut or numbered anniversary from a scanned container title that matches the movie and year. It keeps the output extension, checks for a conflicting cut or occupied filename, and can retry using the same cache file. A later step configured to generate a new filename must also preserve the edition.
