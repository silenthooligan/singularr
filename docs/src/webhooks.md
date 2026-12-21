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

A failed delivery can be tried twice more. The first retry becomes due after 30 seconds and the next after two minutes. A refused destination stops delivery. A lost acknowledgement can cause another attempt even when the receiver already accepted the message. Deduplicate before starting work and keep any external action idempotent.
