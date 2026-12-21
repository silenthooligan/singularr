# Receive webhook events

Choose the events for a Webhook channel in Settings. A delivery sends one JSON document by HTTP POST. For example, a file upgrade has `event` set to `file.upgraded`. Its title, subject, summary and journal record describe what changed.

## Identify the message

| Value | Meaning |
| --- | --- |
| `schemaVersion` in the body | Version 1 of the document. Ignore additional fields in this version. Older senders omit this field. |
| `eventId` in the body | The original journal ID as a string, for example `e-42`. Deliveries of one event to different channels share this ID on one installation. Tests and notices without a journal sequence send null. |
| `Singularr-Delivery` header | One delivery to one channel. Normal retries keep this value. A separate delivery can have a different ID for the same event. |
| `at` in the body | When the original event occurred. |
| `Singularr-Timestamp` header | Unix seconds for this signed delivery attempt. It can change on retry. |

Keep IDs as strings. Scope them to the sending installation. A receiver that handles each subscription separately should also include its channel identity in its records. An unsaved signed test has a delivery ID beginning with `test-`. Unsigned previews can omit the delivery ID. When `test` is true, return a test result without starting work.

## Check a signed delivery

Configure a separate signing secret on the channel and receiver. A bearer token is optional and distinct. For signed events the `Singularr-Signature` header starts with `v1=` and contains the hexadecimal HMAC-SHA256 tag.

1. Read the delivery ID, timestamp and unchanged request bytes. Reject missing or malformed signed headers when the receiver requires signing.
2. Use the signing secret and the exact UTF-8 prefix `v1.<delivery>.<timestamp>.` followed by the original body bytes. Include the final period. Verify the tag with the receiver's HMAC library before parsing or reformatting JSON.
3. Check the attempt timestamp against the receiver's freshness window. Verify the event type from the signed body. Only process a supported schema. Decide explicitly whether to accept old unversioned events.
4. Save the delivery ID and the work to perform in the same transaction. A duplicate delivery that was already accepted can return success. When one action should happen only once across channels, also deduplicate by installation, event ID and action. A missing event ID cannot identify the original event.
5. Return a 2xx response after durable acceptance. Keep the signing secret, authorization header and raw delivery data out of logs.

## Retries

Automatic delivery can try twice more after a failure. The first retry becomes due after 30 seconds and the next after two minutes. A refused destination stops delivery. A lost acknowledgement can cause another attempt even when the receiver already accepted the message. Deduplicate before starting work and keep any external action idempotent.

## Replay a delivery

After an outage, check whether the receiver already accepted the event. In Settings, open Notifications and find the delivery. Choose Replay, check the receiver and delivery ID, then choose Queue replay. Refresh the delivery log to check the result. A queued replay has not yet reached the receiver.

Only the owner can request a replay. It is available once after delivery succeeds or the automatic attempts end. The original webhook must still be enabled, signed and unchanged. A different destination, an edited subscription, a test, an unsigned message or an old delivery without subscription information cannot be replayed. Changing the subscription before the worker picks up a queued replay prevents the attempt.

For the API, get the delivery from `GET /api/v1/notifications/deliveries`. When a `replay` object is present, post that object unchanged to `/api/v1/notifications/deliveries/{id}/replay`. Use the exact string in `replay.deliveryId` for `{id}`. A 202 response means queued. On a 409, refresh the log. If a restore is on hold, review the restore before resuming.

Replay keeps the delivery ID and event ID and signs the new attempt. It does not start a new series of retries. When two workers overlap, only one can claim the attempt. If that worker loses its connection or stops before recording the reply, the receiver might still have accepted the request. Use the same deduplication record as for automatic retries.

Only workers with replay support can pick up a manual attempt. If the service rolls back while a replay is queued, it waits for a compatible worker. A replay already in progress at rollback ends in failure if its claim expires. Check the receiver before taking further action. Before a database rollback, let queued and active replays settle on the current version. The rollback stops if either state remains.

## Report demand for a title

Give a worker its own API key with the Processing grant narrowed to **Report title demand** (`singularr` action `demand`). Treat the key as a secret. Send it as a bearer token over HTTPS. The worker can report one observation at a time for a movie or show already in the catalog. This action grants no permission to change rules or run a processor.

Send a JSON object to `POST /api/v1/processing/demand`. Use the title ID from a title page or a webhook's `title.id`, for example `movie-42` or `show-12`. Create a fresh lowercase UUID v4 for each observation. Set `observedAt` to the time of the observation in RFC 3339 format, with at most millisecond precision. Replace both the example UUID and the example time before sending.

```json
{
  "schemaVersion": 1,
  "deliveryId": "5437ab20-331f-442b-993b-609e9c4816a2",
  "title": "movie-42",
  "observedAt": "2026-12-21T15:00:00.000Z"
}
```

A 201 response records one observation. If a reply is lost, retry with the same key, delivery ID, title and time. An identical retry returns 200 with `duplicate` set to true. The service accepts observations within five minutes of its clock. Stop retrying when that window ends. A stale report or invalid field returns 400. Check the report and the clocks before submitting a new observation.

On a 401 or 403, check the key and its grants. For a new observation, a 404 means the catalog has no matching title. A timely retry keeps its receipt after a catalog change. Each key can report up to 120 new observations per rolling minute. The owner shares a separate limit across sessions. On a 429, wait one minute and retry within the original five-minute window. A 409 means the delivery ID was used by another caller or for a different report, the title is ambiguous, or a restore is on hold. Read the problem detail before taking further action. Receipts are eligible for cleanup after 31 days. Keep delivery IDs unique across workers and key rotations.

In Settings, open Notifications and choose **Title demand reported** under Processing to receive `demand.reported`. Existing subscriptions keep their selections. The notification has its own signed delivery ID and the journal's event ID. It preserves the title as reported and omits the reporting identity, incoming delivery ID and bearer token. Reporting demand alone starts no processing work.

Before downgrading past migration 0112, remove the demand condition from every remaining rule, including disabled rules, or remove those rules. Stop both services before rollback. The rollback refuses to discard recorded demand or delivery receipts.

## Filter a processing rule by demand

In Processing, open Rules and choose **Add rule**. Pick a flow and choose **On request** for a manual run or **On import** for newly imported copies. Add **Minimum demand reports**. Set a positive whole number, such as 3, and add any file conditions, such as H.264. Open the preview to inspect the titles, filenames and report counts before saving.

Each title needs that many accepted observations in the preceding 168 hours. Multiple copies share the title's count. A duplicate delivery counts once. A single viewer can generate several reports. Future observations start counting at their recorded time. An observation exactly seven days old has expired. Counts are checked again before a claim.

For the API, send the same conditions to `POST /api/v1/processing/rules/preview` and in a saved rule.

```json
{"conditions":{"minDemand":3,"file":{"video_codec":["H264"]}}}
```

Omit `minDemand` to remove the threshold. Zero and null are invalid. A matching file can still be protected, already claimed or waiting for write access. Controller runs wait for worker capacity. Turn the rule on and save it to allow work. For an on-request rule, choose **Run now**. Check the rule log for decisions and Runs for queued work. Turning a rule off prevents new claims. It does not cancel work already queued.

## Turn signed requests into demand reports

The optional Python example counts each new request event for a catalog title once. It runs outside the application. Reporting a request does not approve it, start processing or grant access to files.

1. Create a separate signed webhook for **Request created** in Settings. Use one local database per installation and keep the signing secret separate from the reporting key.
2. Set `SINGULARR_WEBHOOK_SIGNING_SECRET` for the receiver. Create a protected database directory outside the checkout so only the receiver and worker accounts can read and write it. The database contains private event bodies. Keep it on a local disk shared by both processes.
3. Run `python examples/webhook_receiver.py --db /var/lib/request-worker/events.sqlite3 --port 8088 --queue-demand` with Python 3.9 or later. Forward HTTPS POST requests for `/singularr` through a reverse proxy to the loopback listener. Set a request timeout and a 1 MiB body limit at the proxy. The listener checks the signature before opening the message.
4. Give the worker a separate API key with only **Report title demand** in Processing. Set it as `SINGULARR_DEMAND_TOKEN` in the worker environment. Keep the signing secret out of the worker and the reporting key out of the receiver.
5. Run `python examples/demand_worker.py --db /var/lib/request-worker/events.sqlite3 --origin https://media.example.org --send` on a schedule. Replace the origin with the installation that sent the events. The worker handles one due observation per invocation. Run it often enough to drain the queue within five minutes. Keep the account and origin fixed for the life of the queue.

The receiver without `--queue-demand` only records deliveries. Enabling it does not backfill prior deliveries. Only signed version 1 request creations with a journal event ID, a public movie or show ID and a recent event time can queue a report. The request journal and title card must agree on the media type and TMDB ID. Initial imports, tests, missing IDs and demand notifications are ignored. The receiver saves the observation ID and original time with the delivery. Multiple channels reporting one journal event share one observation.

A request can supply its own public title ID before the title appears in the catalog. The worker can queue that event. If the title is still missing when the API receives it, the API returns 404 and the worker marks the observation as refused. If the title appears before the deadline, follow the retry procedure below using the same observation ID.

### Delivery ownership and recovery

The worker claims a row for 45 seconds. An interrupted attempt becomes eligible again after that lease. A late reply cannot replace a newer result. Requests use a ten-second socket timeout. Set a 30-second process deadline in the scheduler. An interruption during a send can leave the outcome unknown.

The worker retries temporary failures after 15 and 45 seconds. A rate limit pauses new claims for 60 seconds across every worker sharing this queue. Use a single queue per reporting key. Each attempt keeps the original observation ID and timestamp. After three claims or five minutes, check the Journal and receiver before intervening. No redirect or event link is followed. A 401 or 403 stops that observation. Check the reporting key and its grants.

Read counts with `SELECT state, count(*) FROM observations GROUP BY state` in the receiver database. Check refused, unconfirmed and expired reports against the Journal. Stop the schedule to pause sending. Remove `--queue-demand` and restart the listener to stop new observations. To cancel outstanding work, stop the workers, check for a final in-flight report and then run `UPDATE observations SET state='canceled', lease=NULL WHERE state IN ('ready','sending')`. Keep the IDs for deduplication. Revoke the key when retiring the worker.

For a custom script, keep the receiver's signature check, event selection and duplicate handling. Use a separate key restricted to the intended action. Never run commands from a message or use its links as API destinations.

### Retry a refused report

Stop the workers first. Open the receiver database locally and inspect the event with `SELECT event_id, state, attempts, datetime(expires,'unixepoch') AS expires_utc FROM observations WHERE event_id='e-42'`. Replace the example ID in both statements. Confirm the original event and destination. After a 401 or 403, retry only if the worker had a configuration error and the original reporting key is still valid and authorized. Restore that key in the worker environment first.

A revoked key cannot be restored, and a key's grants cannot be edited. If the key was revoked or lacks reporting access, retire its queue. Cancel outstanding work as described above and retain the receiver database for deduplication. Use a new reporting key only for future observations. Never replay the old queue under a different key.

For a retry with the original valid key, run the following statement.

```sql
UPDATE observations SET state='ready', due=strftime('%s','now')
WHERE event_id='e-42' AND state='refused' AND attempts<3
  AND expires>CAST(strftime('%s','now') AS INTEGER);
```

Check that exactly one row changed, then restart the workers. If no row changed, inspect its state and deadline. Keep the original observation ID, timestamp, attempt count and cooldown. Never reset expired or unconfirmed reports.
