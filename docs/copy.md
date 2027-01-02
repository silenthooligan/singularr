# Interface copy

Rules for every string a person sees in Singularr: the web client and anything the server sends for display (setting labels, check names, job lines, attention items, problem titles). The interface is a product for a worldwide audience. It uses the standard terms of its field and says as little as possible. It never explains itself, narrates, or addresses the reader in prose.

## Reviewing a screen

Start with the decision a person came to make. On a title page, show the exact filename alongside the edition, picture, sound, size and upgrade status. Show matched formats and companion filenames in place. Keep the full path, scoring breakdown and library settings together in file details.

Read the screen with a single item, with several similar items, and with information missing. Check that the next action is recognizable by its label and works with a keyboard and on a phone. An unavailable reading should be distinguishable from a confirmed empty result.

## Rules

1. **Labels are noun phrases** in the field's standard terms: Quality profile, Root folder, Release group, Indexer, Download client, Media server, Library, Subtitles, Notifications, Webhook, API key, Queue, History, Wanted, Monitored, Cutoff. Never a pronoun label (Its profile), never a sentence.
2. **Sentence case** everywhere. No period at the end of a label, button, column header, tab, badge, empty state or one-clause toast.
3. **Empty states are two to four words**: No pending requests. Queue is empty. No results. At most one action button. No reason, no reassurance, no instructions.
4. **Buttons are verbs**: Save, Test, Retry, Add channel, Clear filters, Send. A destructive button names what it destroys: Delete file.
5. **Errors are short and offer the way on**: Couldn't load Activity, with Retry. No route path, status code or internal name in the visible line. The technical detail may sit in a tooltip or a disclosure.
6. **Help text only where a control needs it**: one line, twelve words at most, about the setting. Not about how the product works, what it used to do, or what it will do later.
7. **Status is one or two words** from a fixed set: Available, Missing, Partial, Downloading, Importing, Processing, Queued, Working, Waiting, Stuck, Failed, Refused, Unconfirmed, Sent, Grabbed, Imported, Completed, Canceled, Requested, Approved, Declined, Healthy, Degraded, Offline; for a role of the product stack also Built in, Not configured, Read-only, Paused and Off; for what a library wants of a title also Monitored, Unmonitored, Not released, Not aired, In the library, Unverified and the glossary's Can be upgraded. A count is no status: it goes in the line beside it.
8. **Tooltips name the control** in six words or fewer: Row height, Columns, API request.
9. **Confirmations**: the title is the action as a question (Remove this request?), one line of consequence at most, buttons Cancel and the verb.
10. **A control that cannot act now** is disabled and its tooltip says what it needs in a few words: Needs write access to Radarr. It does not open a toast that explains. A control for something Singularr does not do is not drawn.
11. **Numbers and units**: 4.30 GB, 24%, 20 min, 3 d. Dates and times follow the workspace setting.
12. **One term per thing**, on every page. The glossary below is the list.

## Never

- "Singularr" as the subject of a sentence, outside About and permission dialogs.
- First or second person, questions to the reader outside confirmations, apologies, reassurance.
- "yet", "for now", "in this version", "stage", "round", "observing", "this installation".
- Explaining a number, a state or an empty list in a sentence under it.
- The name of this installation's own programs in product strings. A bridge is "the processing service" unless its configured name is shown as data.

## Glossary

| Use | Not |
|---|---|
| Quality profile | Profile, lane, its profile |
| Custom format | CF, format (as a label) |
| Format group | CF group, category |
| Score set | Score profile, scoring |
| Release group | Group, team |
| Media server | Server, Plex (unless shown as data) |
| Download client | Downloader, torrent client |
| Processing | Transcoding, conversion (as the section name) |
| Flow | Pipeline, job type |
| Run | Job (in processing) |
| Read-only | Observing |
| Write access | Act, acting |
| Partial write access | Mixed access, some access |
| Request | Ask |
| Can be upgraded | Can be better, below the profile |
| Not released | Not out yet |
| Recording | Tape |
| Retention | Cleanup rules, lifecycle |
| Replaced original | Recovery copy, backup (the original a placement displaced, kept by the placement worker) |
| Kept output | Leftover, orphan output (the output a failed, refused or canceled run keeps) |
| Built in | Native catalog, Managed by Singularr (a role Singularr fills itself) |
| Not configured | Not connected (a role or an integration with nothing set) |
| Optional integrations | Recommended, suggested (the integrations a role Singularr fills can take) |
| Off | Disabled, inactive, Not connected (an optional role with nothing in it, or an integration not configured in a role that does not require it) |
| Connected stack | Connected path (the management path where managers keep the catalog, search and import) |
| Singularr Native | Native alone, Native path (the management path where Singularr keeps the catalog, search and grabs) |
| In the library | Not managed, Unmanaged (a title Plex lists and no manager links) |

## Before and after

| Before | After |
|---|---|
| No request is waiting for a decision. | No pending requests |
| Its profile | Quality profile |
| The server did not answer /activity. | Couldn't load Activity (Retry) |
| Singularr reads your services and changes nothing on them yet. | Read-only |
| Nothing is done until a person asks for it. | (removed) |
| Send stages this file with this service. What the flow makes replaces it after the service's own checks. | Replaces the file when processing completes |
| Every event back to 22 Nov, 20:23 is loaded. | Loaded through 22 Nov 20:23 (Load older) |
| The newest 484 of 985 runs are loaded. | 484 of 985 loaded (Load all) |
| No library of the worker watches the queue this flow uses, so the file would only wait there. | No worker library for this flow |
| This title carries the tag keep in its manager, which protects it from processing. | Protected by tag keep |
| Rebuild audio has been waiting 8 d. No worker has a record of this file, so it can never finish. | Stuck 8 d, not in worker queue |
| The processing service answers | Processing service |
| Read the whole ledger: 1,019 jobs. | 1,019 runs |

## Processing run details

**Suggested library root** appears when the Radarr profile names a different folder from the movie's verified location. The run shows the configured path and the instruction “Move the title separately to use this folder.”
