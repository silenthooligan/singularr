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
