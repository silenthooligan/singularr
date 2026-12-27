# Back up and restore

Singularr records everything it knows in its PostgreSQL database. A backup is one consistent copy of that database, made while Singularr runs. `singularrd backup` makes it, `singularrd restore` loads it into an empty database, and `singularrd restore-check` proves that it restores. The files of your deployment and its secrets are not in a backup: keep them yourself.

## What to keep

| What | Where | Kept by |
|---|---|---|
| The workspace: settings, integrations and their permissions, API keys, rules, requests, history, the journal and its acts, the owner account with its second factor and recovery codes | The PostgreSQL database | `singularrd backup` |
| Media files and subtitles | Library roots and any separate subtitle folders | You, in a separate file backup |
| The deployment | `.env`, the instance file (`SINGULARR_INSTANCE`), a pinned policy file (`SINGULARR_POLICY`), a flows folder (`SINGULARR_FLOWS`), the placement worker's configuration (`SINGULARR_PLACEMENT_CONFIG`) | You, with your Compose files |
| The connection key | `connection.key` in the `data` volume (mode 0600, owned by uid 10001), or `SINGULARR_CONNECTION_KEY` | You, apart from the backups |
| The other secrets | The integrations' keys and passwords in `.env`, `POSTGRES_PASSWORD`, `MEILI_MASTER_KEY`, the edge token (`SINGULARR_EDGE_TOKEN`), the portal's database password (`SINGULARR_REQUESTS_DB_PASSWORD`) and session secret (`SINGULARR_REQUESTS_SESSION_SECRET`) | You, apart from the backups |
| Rebuilt by Singularr | The `search` volume (the first start gives it every title again, and the release search follows within a day), the location database and the scratch folder under `/data`, and the built-in search index | Nothing to keep |

A backup leaves out the rows of seven tables, and its manifest names them. The first start after a restore writes the built-in search index (`search_documents`, `search_state`) again. `backups` and `restore_checks` record the backups and checks of the host that made them. `owner_sessions`, `owner_devices` and `owner_codes` hold the built-in sign-in's sessions, the browsers it knows and the pending setup and reset codes: after a restore no session is signed in, and you sign in again with your password and, when it is on, the second factor. You can restore an older backup that includes these rows. Restore discards its sessions, remembered browsers and pending codes. Your account and unused recovery codes stay in place.

The database holds saved Radarr and Sonarr credentials, the Plex connection, the indexers' keys, the release links and the authenticator key of the second factor sealed with the connection key. They open only with the original key. If it is missing, stop and recover the key before restoring. The `--unverified-source` option cannot decrypt saved credentials. Re-entering a manager credential cannot replace a saved one that Singularr cannot open. With no connection key in place, a backup of a database that holds sealed values stops and names the key: put `connection.key` or `SINGULARR_CONNECTION_KEY` back first. A new key would open none of them.

A backup also holds, in clear as the database does, what is not sealed: the notification channels' secrets (webhook addresses, tokens and passwords), the viewers' play history with their network addresses, the requests and the journal. Keep every backup and every copy of it as private as the database itself. Singularr does not encrypt backups yet: encrypt a copy before it leaves the host.

## Back up

```sh
docker compose exec singularr /app/singularrd backup
```

The backup goes to the `backups` volume, which the compose file mounts at `/backups` in the container. The container's root is read-only: with a compose file that lacks the volume, `singularrd backup` stops and says the folder is not writable. `SINGULARR_BACKUP_DIR` names another folder. Each backup is a folder `singularr-<UTC time>` (mode 0700) with two files (mode 0600):

- `database.dump`: the database from one snapshot, as `pg_dump --format=custom` writes it.
- `manifest.json`: what the dump holds. It names the program, every migration, each table's row count and digest, and the dump's size and digest. It is sealed with a key derived from the connection key. A restore checks the seal before it loads anything.

The connection key is never in a backup. Copy backups off the host, encrypted, and keep the key in another place. Singularr does not make backups on a schedule: run the command from the host's scheduler.

A backup that is stopped before it finishes leaves a folder `.singularr-<UTC time>.partial`. The next backup removes those older than a day, unless one holds a `manifest.json`: that is a finished backup under another name, and it stays.

A restore and a check read a backup only when its folder and files belong to the account that runs them (uid 10001 in the container) and no other account may write them: modes 0700 and 0600, as `singularrd backup` makes them and `cp -a` keeps them. They read the dump once: the bytes they load are the bytes whose digest they checked. `singularrd backup` holds the backup folder itself to the same rule: the folder must belong to the account that backs up, and no other account may write it. Give `SINGULARR_BACKUP_DIR` a directory path. A symbolic link in place of that directory is refused. If the directory is missing, the first backup or doctor check creates it with mode 0700. Neither changes the permissions of an existing directory.

On a network share the owner and modes shown are the mount's, not the files' own, and another client of the share can change a backup while it loads: restore from a local copy.

`singularrd doctor` (`docker compose exec singularr /app/singularrd doctor`) shows `pg_dump` and `pg_restore` with their versions (Backup tools), and the last backup and the last check (Backups). It warns when the backup directory is a symbolic link, belongs to another account, takes no file or lets another account write, when no backup is younger than 7 days, when an attempt failed after the last backup, when the last check failed, and when a partial folder is older than an hour. A third line, Hold after a restore, warns while the workspace is held, and after a restore whose hold the next start will set.

The packaged server defaults to PostgreSQL 18. The application image contains PostgreSQL 19's `pg_dump` and `pg_restore`. A database server of a later major version needs its own client programs: set `SINGULARR_PG_BIN` to their folder. The commands refuse programs older than the server and name both versions.

## Move to a new host

The commands below copy through a folder `move` beside your Compose files. It holds the connection key: it belongs to uid 10001, the user Singularr runs as, and only that user reads it.

1. On the old host, stop Singularr and the portal, keep the database running, and back up. Copy the backup and the connection key into `move`. Leave the old installation stopped: nothing it does after the backup is in it.

   ```sh
   docker compose stop singularr requests
   docker compose run --rm --no-deps singularr /app/singularrd backup
   sudo install -d -o 10001 -g 10001 -m 0700 move
   docker compose run --rm --no-deps -v "$PWD/move:/move" singularr \
     sh -c 'cp -a /backups/singularr-20261207T031500Z /data/connection.key /move/'
   ```

   Use the folder name the backup printed. With `SINGULARR_CONNECTION_KEY` in `.env`, leave out `/data/connection.key` here and omit `&& cp -p /move/connection.key /data/` on the new host. Keep the same key on both hosts.
2. Copy your Compose files, `.env`, the files of the deployment and the `move` folder to the new host, with their owners (`sudo rsync -a`, for example).
3. On the new host, start the database alone. Do not start Singularr yet: its first start makes the database's tables, and a restore goes only into an empty database. Then put the backup and the key in their volumes, and restore:

   ```sh
   docker compose up -d db
   docker compose run --rm --no-deps -v "$PWD/move:/move:ro" singularr \
     sh -c 'cp -a /move/singularr-20261207T031500Z /backups/ && cp -p /move/connection.key /data/'
   docker compose run --rm --no-deps singularr /app/singularrd restore /backups/singularr-20261207T031500Z
   ```

   The restore checks the manifest's seal and the dump's digest, loads the dump in one transaction, then holds each table to the manifest's row count and digest. When anything differs it stops and leaves the database empty. It refuses a backup sealed under another connection key: `--unverified-source` restores it anyway. Use that only for a backup you know, because the dump runs with the rights of the database's login. It refuses a template database and the server's maintenance databases (`postgres`, `template0`, `template1`).

   A restore that is stopped after the load, before it finishes, leaves the database marked: Singularr refuses to start on it, so nothing that waited to go out at the backup is sent. Keep the source untouched. Retry the same backup in a fresh, empty database. Never clear the marker by hand.
4. Check the backup (below), then start everything: `docker compose up -d`. Delete the `move` folder on both hosts.

The first start applies the migrations newer than the backup, gives the portal's role its permissions again and writes the search index. An act that was waiting to go out, or going out, when the backup was made is marked unknown: it may have gone out after the backup. Singularr settles it when it finds the result at the service. Otherwise it waits for you. From that first start the workspace is held until you resume it: see [The hold after a restore](#the-hold-after-a-restore).

## Check a backup

`singularrd restore-check` restores a backup into a scratch database and reads it back. It holds each table to the manifest, opens the saved credentials with the connection key in force and checks the database permissions. It contacts no service. Make an empty database for it, check, then drop the database:

```sh
docker compose exec db createdb -U singularr singularr_check
docker compose run --rm --no-deps singularr sh -c \
  'SINGULARR_RESTORE_CHECK_DATABASE_URL="${DATABASE_URL%/*}/singularr_check" exec /app/singularrd restore-check /backups/singularr-20261207T031500Z'
docker compose exec db dropdb -U singularr singularr_check
```

`SINGULARR_RESTORE_CHECK_DATABASE_URL` names the scratch database and keeps its password out of the process list; `--database-url <address>` names it on the command line instead, and the command warns when that address holds a password. It prints the rows of each group of tables (settings, keys and grants, rules, requests and their scopes, history), then a verdict: `Verified`, or `Failed` with the reason, such as `2 of 3 sealed values open with the connection key in force`. A backup whose seal does not verify is never `Verified`: with `--unverified-source` the check loads it and reports what holds, then fails, since nothing shows where the backup came from. Singularr records the result in its database, with whether the seal verified.

## Rehearse an upgrade

1. Record the running version, database major, library mounts and active configuration. Keep the previous image, configuration and connection key together with a way to recover the original storage. Store the key separately from the dump.
2. Stop all writers for the final backup. Budget space for the dump, a scratch database, an independent restore and rebuilt indexes while retaining the source. Run [Check a backup](#check-a-backup) first. A failed check stops the move.
3. Restore into a different empty database with client tools at least as new as the server and the tools that made the dump. Keep the same integration definitions and IDs. Block outbound access to services at the network boundary and mount a separate copy of the library read-only. Start the new version there. Leave the workspace on hold.
4. Compare profiles, lists, library roots, requests, history and permissions with the source. Check pending work for uncertain outcomes. Open a sample from each root and check picture, sound and subtitles. A verified database cannot recover a missing file.
5. To abandon the trial before cutover, stop the trial and return to the previous image, configuration and untouched database. Keep only one installation active. Once work resumes, reconcile any new files, requests and actions before going back. Restoring an older snapshot loses later changes.

| Change | Recovery boundary |
|---|---|
| Restore with the packaged PostgreSQL 18 server and version 19 client tools | Use a separate empty target on the same major. Keep the original storage. |
| Application schema 0112 to 0113 | The reverse script requires 0113 to be the last migration and the manager credential table to be empty. It refuses to discard a saved key. Never remove credentials to force a rollback. |
| Database major change | Requires a separate migration plan and compatible tools. Changing the database image alone cannot upgrade a populated volume. |

## The hold after a restore

A restore brings back the workspace as it was when the backup was taken. Requests, rules and acts that the services have since seen could go out a second time, and a key you revoked after the backup is valid again. So a restored workspace sends nothing until you have looked at it.

The restore's last step ends every session, yours and every viewer's: everyone signs in again. From the first start after it, the workspace is held:

- Acts that wait to go out (grabs, searches, imports, removals, the processing service's and the workers' acts) stay pending. Nothing new is sent either: a new act waits with them.
- Notifications are written and wait. Test messages are refused.
- The processing controller starts no run, hands nothing over or back, and releases no kept original.
- Grabs keep their marks in the download client.
- Saving or testing a tracker account is refused.
- Every API key is refused, reads included. The answer is `409` with the code `singularr.held` and names the backup.

Everything else works: pages, searches, reads of your services, and changes to settings.

While the workspace is held, a banner sits at the top of every owner page. Its **Review and resume** opens the Resume page, which is also at the address `/resume`; Settings has no entry for it. The page shows:

- the backup (when it was taken, its digest) and since when the workspace is held;
- what waits: acts, notifications, queued processing runs and API keys;
- a reminder to check viewer access. Viewers removed after the backup have access again. Use **Review viewers** to check who can make requests before you resume.
- every API key with its creation time and last use, and **Revoke** beside each one. A key you revoked after the backup was taken is active again: revoke it here before you resume;
- a note that the owner password, two-factor authentication and sign-in settings are the backup's.

**Resume** asks first, then ends the hold. Waiting acts and notifications then go by their usual rules, and API keys work again. The journal records `workspace_resumed` with who resumed and when. An act left unknown by the restore (`restored`) stays unknown until it is settled. Only you can resume, signed in; an API key cannot. The Resume page sends back the backup time it showed: if the hold names another backup by then, nothing changes and the page asks for a reload. A resume when nothing is held changes nothing and succeeds.

The API has the same two steps, for you signed in: `GET /api/v1/hold` and `POST /api/v1/hold/resume` with `{"backupTakenAt": "<the time GET gave>"}`.

`singularrd doctor` shows the hold (Hold after a restore). A fresh install and an upgrade are never held.
