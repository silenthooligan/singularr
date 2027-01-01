# Use the API from another tool

Singularr's workspace runs on its own API. A dashboard, a home automation, a script or a phone shortcut can use the same calls, so a tool needs no bridge between it and Singularr. Every call is listed at `/api/docs` on your installation, with the grant it needs.

## Make a key

1. Open **Settings → API** and select **Create key**. Use one key for each tool.
2. Choose its grants. A key without grants reads the catalog, the queue and the journal, and changes nothing.
3. Copy the key. It is shown once.

Send it with every call as a bearer token over HTTPS:

```sh
curl -H "Authorization: Bearer $SINGULARR_KEY" https://singularr.example.com/api/v1/whoami
```

The answer names the key and its grants. **Revoke** ends a key at once.

## Choose the grants

A grant covers a whole area, or only the actions you select in it.

| Grant | What it opens |
| --- | --- |
| Acquire | Search for releases, send one to a download client, import and remove downloads |
| Library files | Read what is wanted, replaced and deleted. Change when a library searches by itself, rename, delete and restore files, find subtitles, keep titles on the Cleanup list |
| Requests | Approve, decline and retry requests, settle viewer reports, change the policies |
| Processing | Processing flows, runs and the queue |
| Library | Folder scans, jobs and home movies |
| Settings | Settings, integration access, profiles, naming, indexers and notifications |
| Statistics | Who played what |
| All | Every area above |
| Full control | Everything you can do in Singularr, with the exceptions below |

**Library files** and **Requests** are never part of a key made before they existed, unless that key has every area. A service's own access still decides: a key cannot delete a file while the placement worker may not.

**Full control** is for a program that sets Singularr up or runs it for you. It adds what every other key is refused: setup, adding libraries and moving them over from Radarr and Sonarr, connecting services, who may use the viewer portal, importing by hand, and confirming a replacement. Give it only to something you trust as much as yourself, and revoke the key when the work is done. No key made earlier has it, not even one with every area.

Some things need you, signed in, whatever a key holds: API keys, your account and sessions, stored passwords, notifications on your devices, and resuming after a restore.

## Find what is wanted, and search for it

`GET /api/v1/acquire/backlog?library=films` lists the movies a library lacks, and `GET /api/v1/acquire/series-backlog` the episodes. Both need **Library files**.

Search one title and send the best release, with **Acquire** and its `grab` action:

```sh
curl -X POST -H "Authorization: Bearer $SINGULARR_KEY" -H "Content-Type: application/json" \
  -d '{"library": "films", "revision": 3, "source": "prowlarr"}' \
  https://singularr.example.com/api/v1/titles/movie-603/native-search
```

`revision` is the library's, from the list above. Without `source`, only releases already collected are considered. The answer holds a run. Read `GET /api/v1/titles/movie-603/native-search/{run}` until it ends.

## Decide a request

`GET /api/v1/requests/intents?scope=native` lists the requests, the newest first. One with `nativeState` set to `requested` waits for a decision. With **Requests** and its `decisions` action:

```sh
curl -X POST -H "Authorization: Bearer $SINGULARR_KEY" \
  https://singularr.example.com/api/v1/requests/intents/42/approve
```

To decline, post `{"reason": "Already on its way"}` to `/api/v1/requests/intents/42/decline`. The viewer reads that reason. The journal names the key that decided.

## Delete files and bring them back

1. Read the title's files with `GET /api/v1/acquire/libraries/films/files?kind=movie&tmdb=603`.
2. Post the files you choose to `/api/v1/acquire/libraries/films/files/changes`, each with the `path` and `review` of that answer, and `"action": "delete"`. A file that changed since is refused.
3. To undo it, post to `/api/v1/acquire/file-changes/{id}/undo`. This works for as long as the library keeps deleted files.

## Start a processing rule

A rule set to **On request** waits for a call. A home automation, a script or a phone shortcut can start it:

```sh
curl -X POST -H "Authorization: Bearer $SINGULARR_KEY" \
  https://singularr.example.com/api/v1/processing/rules/7/run
```

The number is the rule's. **Automations** shows the finished call for each rule, ready to copy. The key needs **Processing**. A narrower key needs the rule's own access, `runs` for Singularr and `enqueue` for the processor.

One call starts up to 50 files. The answer counts what matched, what was started (`sent`), what was skipped or held and why, and what is left to check (`left`). Call again to go on. A file that is already being processed is not started twice.

## Hear about changes

Do not poll for events. Two ways tell a tool what happened:

- **Webhook**: Singularr calls the tool. Add a **Webhook** channel in **Settings → Notifications** and choose the events. [Receive webhook events](webhooks.md) describes the message and its signature.
- **Event stream**: the tool stays connected. `GET /api/v1/events/stream` sends every new journal entry as a server-sent event. After a break, send the last event's id as `Last-Event-ID`, and the stream goes on from there.

## When a call is refused

| Answer | Meaning |
| --- | --- |
| 401 | The key is missing, wrong or revoked |
| 403 | `detail` names the grant the key lacks, or the service that may not act |
| 409 | Something changed since it was read, or a restore is on hold. Read it again |
| 429 | Too many calls at once. Wait and retry |
