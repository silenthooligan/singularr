# Household requests

The Requests portal is a separate process with a limited database login. Give each household member access under their own Plex identity. A matching display name never grants access. The sign-in account identifies the requester. Plex still controls which libraries that account can stream.

## Move requests from Seerr

Open **Requests > Migration** on the desktop. From **Settings > Integrations > All roles > Request sources**, choose **Move from Seerr** to reach the same page. You can start with a blank policy or [compare an existing setup](#bring-approval-rules-over-from-seerr). Selecting a file and previewing a change leave sign-in, requests and settings alone.

| Before you switch | What to verify |
| --- | --- |
| Viewer sign-in | The workspace stays private. The viewer address uses a different HTTPS host. Configure the same viewer origin in both processes. Test the return from Plex at `/signin/plex` in a separate browser. |
| Viewer access | Check inherited accounts and independent grants in **People**. An imported policy never grants access. Choose the Plex server whose shares you trust or invite viewers individually. |
| Approvals | In **Policies**, test a normal viewer and an exception. Try three seasons under a two-season cap, an exact episode, and each 4K choice. Review existing reservations and rolling charges. |
| Delivery destinations | In **Overview**, check every offered format. Save a specific target for 4K. While household rules are off, saved bindings are inactive. HD can use one compatible library by default. Verify the indexer, external downloader, download folder, placement worker and Plex library. Run the storage check again if the evidence has expired. |
| Notifications | Confirm the inbox and review unsent mail. Switching ends viewer sessions and requires fresh email verification and Watchlist consent. |
| Outstanding work | Pause intake on the old site. Compare the last mirror with Seerr itself. Check confirmed requests missing from the mirror and any episode jobs still waiting for Plex. Resolve uncertain submissions directly and let downloads finish. A zero count may mean the mirror has never synced. |

1. Back up the database, connection key and files. Test the restore separately. Keep the old service and its configuration available. Avoid running two approval systems on the same queue.
2. In **Portal settings**, choose **Singularr · Invited viewers** for a limited pilot, or **Singularr · Plex shares** for automatic enrollment. Review the impact and confirm. The change applies to the entire portal. Active downloads continue. Queued Seerr submissions may fail and confirmation of sent requests may pause. Check pending approvals again after switching.
3. Use a fresh viewer session to submit a movie and an episode. Verify the rule and receipt, approve if needed and check the viewer's updates. Confirm playback from that viewer's Plex library. Check the actual cut, resolution and episodes. A completed download alone cannot establish availability. A specific quality may need the next Plex sync.
4. Test a declined request, a withdrawn request, a report and a notification. Try a second viewer to check privacy. Only share the separate viewer link once the checks pass. Retain an owner session on the private workspace for recovery.

**Return to Seerr.** Pause submissions and reconcile any new jobs first. Restore the Seerr connection and sync. In **Portal settings**, choose **Seerr when linked**. Confirm linked accounts, blocks and forwarding permissions. Sign in again and test before reopening the old site. Unlinked viewers can still use Singularr. This switch leaves grants and saved rules in place. Use the [transfer receipt](#preview-confirm-and-recover) separately to undo imported rules when eligible. Returning does not move jobs, copy new requests to Seerr or undo file changes.

**Owner API.** Read `GET /api/v1/requests/cutover` using an owner session. A key cannot read the report. It summarizes local evidence for the portal, policy revision, groups, personal rules, account and queue counts, four destination choices, notifications and recovery. The forwarding flag checks the local service, active worker and request permission for linked mode. A retained viewer can keep an individual grant and still count as linked. A 409 means settings changed during the check. Refresh and review again. The report never tests a remote URL or starts a sync. It cannot prove a working sign-in, current Seerr queue, viewer playback or mail delivery. To confirm an access change, use the current revisions from `GET /api/v1/requests/viewers/policy` with `PUT /api/v1/requests/viewers/policy`. Verify the result with a fresh read. Never retry a stale change automatically.

## Invite one Plex viewer

Open **Requests > Portal settings** in the owner workspace. Manage individual invitations and blocks under **Requests > People**. Choose how to handle new requests. Changing this setting signs everyone out of Requests. Existing individual grants, approval choices and blocks stay in effect.

| Choice | Who can sign in | Where new requests go |
| --- | --- | --- |
| **Singularr · Plex shares** | Viewers who accept a share on the synced Plex server and sign in with their own Plex account. Individual grants also work. | Singularr. Shared viewers start with manual review. The owner can enable household rules. |
| **Singularr · Invited viewers** | Only Plex accounts the owner explicitly allows. | Singularr. The owner chooses approvals individually or through household rules. |
| **Seerr when linked** | Individually allowed viewers and synced Seerr accounts. This preserves the previous behavior. | Eligible requests can go to Seerr under existing permissions. Other viewers use Singularr. |

1. Connect Plex and sync a movie or series library. Set up the separate HTTPS Requests site and its search credentials using the [installation guide](configuration.md#singularr-requests). Check the target library, indexer, downloader and import destination.
2. Review **Synced from Seerr** accounts first. Use **Keep access without Seerr** only for people who should have an individual grant even if they lose the server share. Review any existing automatic approvals. Switching to either Singularr option removes inherited access and prevents new portal requests from going to Seerr. Check previously submitted jobs separately.
3. For automatic enrollment, choose **Singularr · Plex shares** and confirm **Enable automatic enrollment**. Check the Plex machine ID. If the binding changes, sync again and use **Verify server**. Leave shared access off if you want to approve each viewer individually.
4. Choose **Copy portal link** and share only the viewer site. Ask the viewer to choose **Sign in with Plex**. If admission depends on a share, Singularr checks the server shares returned by Plex at each sign-in. It discards the token. An individual grant bypasses the share check, can retain automatic approval and allows sessions of up to 30 days even after the share is removed. Each shared session lasts at most one hour. A viewer who loses a share may keep using an existing session until it expires. **Revoke access** blocks the account immediately, including future shared sign-ins. To block someone after sign-out, enter their numeric Plex ID and choose **Block by ID**.
5. A viewer with no matching share can send the numeric ID shown after sign-in. Verify it before using **Allow viewer**. This creates independent access. Never ask for passwords or tokens.
6. Try one movie and one exact episode. Check approval, delivery, Plex availability and playback as the viewer. A server share is distinct from access to a particular library. The portal does not copy Seerr history or grant streaming rights.

## First visit

1. Sign in with Plex, open Discover or Search and select a movie or show. Discovery describes what the server knows about the title. Check the exact edition or episode before requesting.
2. Choose the movie, the listed seasons or an episode on its season page. Confirm the episode title if asked. The portal starts in HD. Choose **Switch to 4K** when available. Review the quality and scope before submitting. An owner can select a movie cut at approval.
3. Open **My requests** to follow the result. Follow **Older requests** to see more than the first 40. Status changes appear when the page is refreshed. Requests show their own episode or approved seasons. Someone else's download and failure details stay private.
4. A decline includes the viewer-facing reason when one can be shown safely. Ask the owner about a failed or incorrect request. In **My requests**, choose **Withdraw request** while a Singularr request is waiting for approval. This leaves active downloads alone. The owner can review pending and failed work under **Requests**.

## Owner checks

| Stage | What Singularr checks |
| --- | --- |
| Admission | The web portal permits 10 new requests per person per rolling hour. Parallel submissions share the same limit. The database also has a separate ceiling of 30. An identity confirmation updates the existing request. |
| Scope | The default season rule allows two seasons per show for one viewer. It counts other reserved seasons and can trim a selection. A linked owner exemption uses the configured site user ID. A Singularr viewer with the same numeric ID does not inherit it. |
| Decision | Singularr checks the active household rules for automatic approval, review or refusal. When rules are off, the per-viewer approval switch applies. A title or season missing from the provider requires review. Recheck identity after a schedule correction. |
| Search | Approval can start a search of collected releases. When none fits, the library's [live source](profiles.md#search-for-missing-titles-automatically) is asked once, within its daily limit. Direct search can help after a missed feed. Review the selected Singularr library, client and permissions before approving. |
| Delivery | The external client downloads the release. Import and library verification are separate steps. A held import requires owner review. A shared copy can fulfill two eligible requests, each checked against its own scope. A requested future season keeps a combined request open. |
| Notifications | Viewers can follow their own inbox, verify a private email address and choose updates. Owners can connect signed events and review delivery under **Notifications**. |

## Connected installations

A linked site account can supply history and season reservations. An eligible movie or season can be sent to the linked request service only with the appropriate saved permission. A queued or unconfirmed send is distinct from an approval. A single episode uses its separate fulfillment path. The owner can review the history and pending decisions without exposing service settings to a viewer.

Singularr can accept household requests without Seerr. Moving an account between modes does not migrate its prior history into new requests. Choosing a preferred movie edition sends the request to the owner for review. Only the owner can select the edition for a search. Keep the owner workspace private and confirm access to the intended Plex library separately.

## Preview a request policy

Use an owner session to send a draft to `POST /api/v1/requests/policies/simulate`. The API accepts sample data. It does not look up any viewer, save the draft, reserve a season, send a message or start a download. A successful preview does not establish that the library can deliver a particular edition or quality.

For example, a viewer with a Plex share asks for five seasons of one show.

```json
{
  "policy": {
    "defaults": {
      "movies": "automatic",
      "seasons": "automatic",
      "episodes": "review",
      "seasonsPerShow": 2,
      "seasonQuota": { "limit": 6, "days": 7 }
    }
  },
  "scenario": {
    "plexAccountId": "101",
    "admission": "plexShare",
    "at": "2026-05-01T12:00:00Z",
    "media": "seasons",
    "quality": "hd",
    "seasons": [1, 2, 3, 4, 5]
  }
}
```

The decision keeps seasons 1 and 2, declines 3 through 5 and charges two of six seasons in the rolling week. It returns `automatic` with reasons `seasonLimit` and `automaticApproval`. Add `"heldSeasons": [1, 2]` to the scenario to see the refusal when the show has no room. An episode from a held season uses the episode rule and costs no extra season.

### Which rule wins?

For each setting Singularr uses the viewer override first, then that viewer's group, then the household default. If none applies, HD requests need review, 4K requests are disabled, the show limit is two and rolling quotas are unlimited. An exception uses the viewer's decimal Plex ID. It grants no access by itself. A blocked or unverified viewer cannot receive approval. A linked Seerr request returns `external` and consumes no local quota.

| Setting | Meaning |
| --- | --- |
| `movies`, `seasons`, `episodes` | Set each HD action to `automatic`, `review` or `deny`. |
| `movies4k`, `seasons4k`, `episodes4k` | Set each 4K action independently of the HD choice. |
| `seasonsPerShow` | Simultaneous reservations for one show. Zero removes this cap. |
| `movieQuota`, `seasonQuota` | A count and a rolling number of days. Zero for `limit` removes that quota. The portal's separate submission rate limit still applies. |

Give a group an `id`, a `name` and a `rules` object in `policy.groups`. A record in `policy.viewers` has a `plexAccountId`, an optional `groupId` and a `rules` object. Omit fields to inherit them. A viewer can have one group. Duplicate assignments and dangling references are rejected.

For a movie, omit seasons. For an episode, use `"media": "episode"`, one season and a positive `episodeNumber`. Include any current reservations for that show and quality in `heldSeasons`. For `usage`, supply this viewer's earlier charges across all titles and qualities of the same type, for example `[{"at":"2026-04-29T12:00:00Z","units":2}]` for TV. A charge expires exactly at the end of its rolling window. The result reports usage before and after, the first expiry including any projected charge, the exact scope and the source of each rule. An `external` verdict leaves the decision to Seerr. It makes no promise that Seerr supports the selected scope or will receive a request. See the OpenAPI schemas `RequestSimulation` and `RequestDecision` for all fields.

## Apply household rules

Use an owner session on the private workspace. These settings control what happens after someone signs in. They never invite, block or enroll a viewer. Linked Seerr requests continue to follow the linked service's path.

1. Read `GET /api/v1/requests/policies` and keep a copy of the response. The initial `enabled` value is false. With rules off, each invited viewer's automatic approval switch and the existing season settings apply.
2. Test the proposed policy with the [preview](#preview-a-request-policy). Include a new Plex viewer, an exception, a full allowance and an episode from an already reserved season. A default applies to every admitted viewer without a more specific rule, including new Plex shares. Use a group or a viewer override for a narrower exception.
3. Send the complete replacement to `PUT /api/v1/requests/policies` with the current revision. Saving a draft with `enabled` false is possible while rules are off. While rules are active, use simulation for drafts. Changing active settings or switching them on or off requires `confirm` set to true. A 409 means you need to check confirmation or reload and compare the current revision.
4. Check `GET /api/v1/requests/policies/decisions/{id}` with the receipt ID. The decision records what the policy allowed at submission. `automaticPending` says whether automatic approval can still run. A newer active revision, a change of portal routing or a revoked grant prevents a stale automatic decision. Review any outstanding requests individually. Automatic approval still requires metadata and a suitable library.

For example, this replacement would automatically approve movies, keep up to two seasons per show for approval and send single episodes to the owner. Use your current revision. The example leaves the rules off.

```json
{
  "revision": 1,
  "enabled": false,
  "policy": {
    "defaults": {
      "movies": "automatic",
      "seasons": "automatic",
      "episodes": "review",
      "seasonsPerShow": 2,
      "movieQuota": { "limit": 5, "days": 7 }
    }
  }
}
```

The rolling allowance counts accepted Singularr requests across titles, including earlier requests still in the window. A season counts once per show and quality while reserved. Episodes in that season share its slot. A refusal or intake failure consumes no slot. A failed download stays reserved because the same request can retry. Available seasons still occupy a slot. A rolling allowance can renew while those slots remain occupied. Older Seerr history is separate. A 4K rule alone cannot create a 4K destination.

To undo an edit, preview the saved copy and submit its policy with the **current** revision and confirmation. To return to the older switches, check the automatic approvals on invited viewers first, then set `enabled` to false with confirmation. These actions leave finished decisions, downloads and existing viewer access in place. For a database downgrade, back up the database, stop new portal submissions, disable active rules and let intake finish before stopping the worker. The rollback refuses to discard active rules or unprocessed requests governed by them.

## Check request destinations

The owner can read `GET /api/v1/requests/targets` to check the available Singularr movie and show libraries without starting a search. Each entry includes the library ID and revision, profile, quality and the steps needed before choosing a destination. If several libraries could accept the request, Singularr leaves it for a choice. It never resolves a tie by folder or library name.

- A 4K library uses a profile whose allowed qualities are all 2160p. A standard library can include lower resolution fallbacks. A mixed ladder cannot confirm which resolution the search will choose.
- Check the matching Plex section, monitoring access and indexer first. A torrent source needs a torrent client. A Usenet source needs a Usenet client with a category. An external downloader that is visible in the queue can still lack permission to accept a grab.
- Check the completed downloads mount and the destination. Fresh folder observations, placement access and a configured worker are separate checks. A route check cannot prove that an exact release is available, how large it will be or whether a future write will succeed.

To approve a standard request for a particular ready library, use `POST /api/v1/requests/intents/{id}/approve?library=films&revision=3` with the ID and revision you just checked. A changed library or missing evidence returns a conflict. Review the destination again before retrying. A movie edition still requires the current edition key and label.

### Choose separate HD and 4K libraries

One library can also take both. [Keep a folder for its 4K profile](profiles.md#keep-a-folder-for-a-quality-profile), and it is offered for HD and for 4K. A 4K request gives the title that profile, moves its folder and looks for a 4K release. The library keeps one file of a title, so its 4K file also counts for a viewer who asks for HD.

1. In the owner workspace, check your storage and refresh the download client. A client can report its download path without proving Singularr sees the same files. Confirm the completed download mapping on a test item. The request worker refreshes observations for configured routes when the stored evidence expires.
2. As the owner, use `GET /api/v1/storage/preflight` followed by `GET /api/v1/requests/targets`. Resolve each item in `problems`. Confirm the intended library, profile and Plex section. The target list uses recorded evidence and never starts a search.
3. Read `GET /api/v1/requests/targets/bindings`. Movies and shows each have an HD and a 4K choice. All four are empty after an upgrade. Copy the current binding revision and the chosen library's ID, revision and profile hash. Only the signed-in owner may read or change these settings.
4. Send a confirmed `PUT /api/v1/requests/targets/bindings` for one choice at a time. This example uses placeholder values.

```json
{
  "kind": "movie",
  "quality": "4k",
  "revision": 1,
  "selection": {
    "library": "films-uhd",
    "revision": 3,
    "profileHash": "replace-with-the-value-from-targets"
  },
  "confirm": true
}
```

5. Preview and enable the corresponding household action. The 4K actions are `movies4k`, `seasons4k` and `episodes4k`. Start with `review` on one test account. Open a title on the viewer site and choose **Switch to 4K**. If only episodes are allowed, choose one episode instead of an entire season. A Seerr-linked account continues to use the existing route. It never sends a new 4K request through Seerr.
6. In **Requests**, check the target and open the request. When a standard request has several possible destinations, choose a verified library before approval. Two viewers can follow the same download on separate receipts. For a saved destination, Singularr waits for a readable Plex file in the right section, at the requested quality and matching the chosen cut or episode. A Plex listing describes server inventory. Each viewer still needs access to that library in Plex.

A changed route, revision or policy can prevent a pending request from proceeding. Refresh the evidence first. If its original destination is no longer valid, decline the request with an explanation and ask the viewer to submit a new one after setup. To clear one route, send its current kind, quality and binding revision with `"clear": true` and `"confirm": true`, omitting `selection`. This does not recall downloads or delete receipts. The database rollback refuses to erase configured routes and saved receipts. Restore a verified backup from before the change if a downgrade is necessary.

## Follow a request

**Before upgrading**, check Notifications and let pending email finish. Older queued emails have no saved channel revision. The new worker refuses to send them because it cannot confirm the destination is still the one the owner approved. Review any refused messages after the upgrade.

Sign in with Plex and open **My requests → Updates and notifications**. Updates show when Singularr received a request, which seasons it kept, and what happens next. If a request needs attention, open **My requests** for the owner's explanation. A server error stays with the owner. Availability means the server lists the selection. Plex library sharing still determines who can play it.

The inbox starts with new Singularr requests. Seerr keeps sending its own notifications while it manages a request. No webhook, mail server or approval bridge is needed for the inbox. A change of account access or portal revision can hide an earlier timeline. Upgrading an existing portal also requires applying the supplied Requests role script again so the restricted login can read the two new views and submit preferences.

### Get notices on a phone or computer

1. Open **My requests → Updates and notifications** on the device.
2. On an iPhone or iPad, tap **Share**, then **Add to Home Screen**, and open Requests from there first.
3. Choose **Turn on for this device** and allow notifications.

The device then hears when a request is approved or declined, when only part of it was accepted, when it is ready to watch and when a reported problem is resolved. Requests that approve themselves send no approval. A device hears nothing from before it was turned on, and only of its own person's requests. **Send a test** and **Turn off** are beside each device. A person can have ten.

The owner sets nothing up: the portal needs an `https` address, and Singularr sends the notices itself. While Seerr manages the requests, the devices are not offered. A person whose access ends gets no more notices. After a restore from a backup, each person turns their devices on again.

### Get email

A person who requests gets an email when a request is answered and when it is ready to watch. The owner turns it on once, for everyone:

1. Under **Settings → Notifications**, add an email channel with your mail server. Give it your own address as the recipient. Tests go there.
2. Under **People who request**, choose that channel at **Send email with** and save.

Each person's address comes with their Plex sign-in. Plex has to have confirmed it, and nobody has to enter it. Somebody who was signed in before email was on gets it from their next sign-in. A signed-in person sees where their email goes under **My requests → Updates and notifications**, and can turn off the answers, the ready notices or both.

The owner decides what is told and how it looks:

- **Tell them when** has a box for email and one for devices beside each kind of update. Received, approved by a rule, could not be delivered and no longer in the library are off at first.
- **Email** offers three looks: **Poster**, **Compact** and **Plain**. The preview beside them shows the letter for a computer and a phone, in light and dark.
- **Words** changes the subject, the heading and the message of each kind. An empty field keeps the text shown in it.
- **Your own** takes a template in HTML, typed or loaded from a file of up to 64 KB. Start it from one of the looks. **Fields** lists what it can hold, such as `{{title}}` and `{{poster}}`. Scripts, forms and frames are refused. If a template leaves out the link to a person's email choices, Singularr adds it at the end.
- **Send a test** sends the shown letter to the channel's recipients.

A letter goes once. If the mail server refuses it, it is tried again after 5 minutes, an hour and 6 hours. If it may have arrived, it is not sent again. A later update of the same request replaces one that still waits.

Singularr stores an address sealed with a key of the installation. The request site can write it and cannot read it back. The site shows its first letter and its domain to that person alone. No log, journal entry or API answer holds it. A person whose access ends gets no more email, and after a restore from a backup the addresses come again with the next sign-ins. While Seerr manages a person's requests, Seerr sends their email.

### Send a person's email to another address

This is for a person who wants email at another address than that of their Plex account. Try it with a disposable mailbox first.

1. Create a dedicated email channel under Notifications with one recipient and **no event subscriptions**. Enable it. Keep the household's normal notification channels separate. Use a separate channel for each viewer.
2. In the owner API, find the viewer's Plex account number in `GET /api/v1/requests/viewers` and the channel's `id` and `updatedAt` in `GET /api/v1/notifications`. The owner must have configured the destination.
3. Send `POST /api/v1/requests/recipients/{account}/invite` with `channelId`, `revision` set to that exact timestamp, and `confirm` set to true. This sends a code immediately. It expires after 15 minutes. Once verified, this address is used and the one of the Plex account is not.
4. The recipient signs in with the matching Plex account, opens **My requests → Updates and notifications**, pastes the code and chooses **Approvals** or **Ready to watch**, or both. Clearing both stops email. This applies to future updates only.
5. Check `GET /api/v1/requests/recipients` as the owner. A changed channel or stale Plex access invalidates delivery. To replace an invitation, remove the old recipient with `DELETE /api/v1/requests/recipients/{id}` and verify again. Use the recipient number from the list for deletion.

A restored workspace cancels unsent private mail and clears recipient verification. Review access and invite recipients again after recovery. This prevents an old backup from repeating mail the original server may already have delivered.

### Read updates from another application

Use a key with a settings read grant for `GET /api/v1/requests/updates?after=0`. The response contains up to 100 entries in ascending cursor order. Save each cursor after processing it and request the next batch using `after`. Within this installation, deduplicate by `id` and retain the largest cursor seen per `requestId` when displaying the current state. Process older deliveries for history only. Delivery status can change without a new cursor. Read the same page again to refresh the audit.

Each version 1 entry identifies the media kind, TMDB number, quality, selection, kept seasons, request number, event time and delivery status. It contains no viewer name, account number, server address, message body or transport response.

| Event | Meaning |
| --- | --- |
| `request.created` | Intake recorded the request. |
| `request.scopeChanged` | Only the seasons listed in `kept` remain. |
| `request.approved`, `request.declined`, `request.withdrawn` | A decision was recorded. Retrying a search does not approve twice. |
| `request.reopened` | An approved request can be searched again. This does not send a second approval. |
| `request.downloading`, `request.importing` | The approved selection is on its way. |
| `request.available`, `request.unavailable` | The server lists the selection or no longer lists it in full. |
| `request.issueOpened`, `request.issueResolved` | A viewer reported a problem or the owner closed it. These updates appear in the inbox and the signed feed. |
| `request.failed` | The owner needs to check fulfillment. This is separate from an email failure. |

A local episode fulfilled through Sonarr also records approval, import and Plex verification. Withdrawal is reserved for the viewer cancellation workflow. A failed recheck of a previously confirmed episode can report unavailable. For Singularr libraries, see **Check for missing files** below.

To hear of requests on your phone or computer, turn it on under **Settings → Notifications**. For Slack, Discord, email or a webhook, subscribe a channel to **Request created**, **Request approved** and the other request events in **Settings → Notifications**. A request that waits for a decision and one that is approved are each reported once, with who asked, the seasons and 4K.

For optional push delivery, subscribe a signed webhook to **Singularr request updates** (`request.updates`). Its version 1 envelope carries the same entries in `journal.updates`. A single decision can create two entries, such as received and declined. A channel subscribed to both the timeline and an overlapping request notification receives one timeline delivery for that journal event. The saved webhook can be replayed independently. Neither notification route starts fulfillment.

### Diagnose an email

The owner can preview the subject and body with `GET /api/v1/requests/updates/{id}/preview`. Use the numeric cursor in the URL. Preview sends nothing.

| Mail state | Next step |
| --- | --- |
| `off` | The rules, the person or a missing address left this event out. |
| `pending` | Wait for the notification worker. |
| `sent` | The SMTP server accepted the message. Delivery to an inbox can take longer. |
| `refused` | The mail server refused it several times. Check the server. The owner can retry the latest refused update with `POST /api/v1/requests/updates/{id}/replay`, the current `attempts` count and `confirm` set to true. |
| `uncertain` | A send started and its final answer has not been recorded. Check the mail server. Singularr will not resend this message. |
| `cancelled` | The recipient, channel, permission or preference changed, or a backup was restored. |

For a database downgrade, make a verified backup before stopping both services. The rollback removes the private timeline and refuses to drop configured recipients or attempted deliveries. Use a verified backup from before the change when the rollback refuses.

## Bring approval rules over from Seerr

Keep the old service running until you have compared rules, checked access,
and accounted for unfinished requests. Only the owner can use these routes.
A transfer changes Singularr approval settings and saves local history. It
leaves sign-in, server access, the portal address, managers, Seerr, and
notification destinations alone.

### Prepare a private preview file

Work in a private directory on your own machine. Save a copy of Seerr's
`settings.json` or the main settings object, and every page of the authorized
`GET /api/v1/user` result. Include the page information or use one complete
JSON array. These files can contain secrets. Never upload them to Singularr,
attach them to an issue, or put them in a shared folder.

```sh
python app/tools/prepare_seerr_import.py --settings settings.json --users users-1.json users-2.json --output preview.json
```

The helper works offline and requires a new output path. Only the reduced
`preview.json` belongs in the preview form. It still contains personal account
numbers. Protect the directory and remove copies after you finish. Check the
source user count if you supplied a combined array.

| Choice | Effect on the proposal |
| --- | --- |
| No optional flags | Keep existing personal rules and household defaults. Stage the proposed settings with enforcement off. |
| `--bridge-limit 2 --approve-pending --exempt-user 1` | Example for a household that approves up to two HD seasons per show per viewer, lowest first. Exempt Seerr user 1 from the cap. Leave out `--approve-pending` to keep manual review. |
| `--blocked-user 7` | Deny this Seerr user's requests under the new rules. Change sign-in separately if needed. |
| `--replace-account 123` | Replace personal settings for this **Plex account**, including its group. Repeat only for reviewed accounts. |
| `--use-defaults` | Change defaults for everyone, including future viewers and existing viewers who inherit these fields. |
| `--enable` | Propose enforcing the rules when applied. Required if enforcement is already on. |

Verify numeric IDs in your own installation. The numbers above are examples.
Only exact Plex account numbers match. Unlinked members are skipped. Duplicate
and conflicting identities block the transfer. Check the existing Plex share or
individual admission separately. Access inherited from Seerr may disappear
when you disconnect it.

### Understand the differences

Compare [Seerr permissions](https://github.com/seerr-team/seerr/blob/develop/server/lib/permissions.ts)
and [user quotas](https://github.com/seerr-team/seerr/blob/develop/server/entity/User.ts)
against the proposal. Movies, TV, and their 4K permissions are independent.
Request permission is required before automatic approval can take effect.
Administrators receive manual review. No one gains owner privileges. Members
with the same rules can share the **Seerr viewers** group. Existing exceptions
keep their personal settings unless explicitly selected for replacement.

Exact episode requests start disabled for imported accounts. Review these
separately. The imported season cap and automatic approval of pending seasons
apply only to eligible HD series. Already automatic series, 4K and exempt
members bypass the imported cap. For your own rules use `seasonsPerShow4k`
to override a layer's normal cap specifically for 4K. Check large requests and quota windows. Singularr can
keep the seasons that fit and explain which were declined. Seerr issue
permissions, watchlist choices and notification settings are flagged for
review. Verify each recipient again before sending email.

### Preview, confirm and recover

Use the signed-in owner session. All paths below start at
`/api/v1/requests/migrations/seerr`.

1. Send the reduced file to `POST /preview`. Review the current enablement,
   proposed rules, group assignments, blockers and each warning. Sample
   decisions compare the Seerr permission mapping before the season gate,
   the saved Singularr policy and the proposal. These are simulations with
   fictional admission and usage. They do not test Plex access or send a request.
2. Reconcile the counts with the old queue. History comes from the last
   authorized Plex site sync. Without that sync only settings are available.
   Check skipped rows and outstanding work before proceeding. Finish or
   cancel unmatched work at the old service first.
3. Send `POST /apply` with the exact preview input in `input`, the returned
   `previewHash` and `revision`, the reviewed warning codes in `acknowledge`
   and `confirm: true`. Preview again if anything changed. A lost response
   can be retried with the same body. Keep the transfer ID.
4. Read `GET /{id}` and `GET /{id}/history?after=0`. Use the last request ID
   to fetch the next 100 entries. Imported work stays with the previous
   service. It creates no jobs, emails, requests, or grants. While the policy
   is enforced, overlapping in-flight work is reserved across the household.
   Quotas and season limits are personal. History is a snapshot.
5. Once you have verified a reservation is no longer needed, use
   `POST /{id}/history/{request}/release` with the current approval
   `revision` and `confirm: true`. This changes local accounting for future
   requests. It does not cancel anything in the old service.
6. To restore the earlier settings, use `POST /{id}/rollback` with the
   current `revision` and `confirm: true`. This preserves original decisions
   and real work. Later manual policy edits prevent automatic rollback.
   Compare the saved receipt with current settings and reconcile manually
   in that case. Restore routing separately if you changed it.

If you enabled a staged policy or made later edits, choose **End transfer
and keep rules** after reconciling outstanding work. `POST /{id}/retire`
requires the current `revision` and `confirm: true`. This ends all imported
reservations for future requests, preserves the current rules and allows
another preview and import. A retired receipt has `keptPolicy: true`.
Neither option rewrites existing decisions or deletes audit data. The
database retains the account numbers, policy mappings and copied request
history after both retirement and rollback. Treat backups as private.

Take and verify a database backup **before** applying a transfer or setting
a separate 4K cap. To return to the software version before this feature
after either change, restore that backup. The older version cannot interpret
imported decisions, outstanding reservations or separate 4K limits. A
database restore discards changes since the backup. Use the policy rollback
above for normal recovery.

## Manage requests on the desktop

Expand **Requests** in the sidebar. Sign in as the owner to see all controls.

| Destination | What to do there |
| --- | --- |
| Overview | Check who handles requests and which HD and 4K libraries will receive movies and shows. Review library problems before binding a destination. |
| Pending approval | Review a requested title, scope and viewer before deciding. |
| All requests | Follow delivery, filter by title or requester and open receipts. Use **Needs attention** for stalled work. |
| Issues | Check an open viewer report, verify the fix and mark the report resolved. |
| People | Manage Watchlist permission. Allow or block a Plex account and keep a synced viewer's access before removing Seerr. **Request history** opens the activity directory. |
| Policies | Edit household defaults, create groups and assign personal exceptions. Test the draft and review changes before saving. |
| Notifications | Send a verification code, review consent, preview a message or retry a confirmed refusal. |
| Portal settings | Choose linked accounts, invitations or automatic Plex enrollment and check the viewer URL. |
| Migration | Rehearse a switch, check outstanding work, preview a reduced Seerr file, compare decisions and open a receipt to release reservations, roll back or end the transfer. |

For a two-season approval rule, choose **Policies**, select **Household
defaults** and choose **Approve automatically** under Seasons and HD.
Set **Seasons per show** to 2. For an exception choose a viewer and set
that field to 0. Leave **4K seasons per show** empty to follow the regular
cap on that layer, or enter an explicit override. Test three seasons as
the viewer and compare them with the household example. The preview uses
the usage you enter. No download starts during the test.

Review the proposed changes and check whether **Use household policies**
is selected before confirming. A saved but disabled policy has no effect on
new approvals. If another owner session saves first, refresh and review its
changes before reapplying your edits. Keep viewer access and library
routing separate when you switch the request service.

The owner's viewer list includes `seerrLinked`. A local access grant can
coexist with a Seerr request route until you switch. For invitations the
owner's notification channel includes `requesterMail` when it qualifies
as a dedicated channel. Remove an existing invitation before replacing
it. Add `?include_replay=true` to the owner update feed to see current
`canReplay` eligibility. The normal feed and signed events omit this
temporary field. A retry rechecks the latest update and recipient consent.

An unbound 4K destination is off. Implicit HD selection requires exactly
one compatible active Singularr library of that kind with no other
Singularr library of the same kind. Bind each format explicitly in mixed
libraries. A changed destination can require review of earlier approvals.

### Correct a single approval safely

When shared rules are off, **Requests > People** can change automatic approval for someone who already has access through Singularr. Integrations can use `PUT /api/v1/requests/viewers/{plex_account_id}` with `{"allowed":true,"autoApprove":true,"onlyApproval":true}` or set `autoApprove` to false. The owner must sign in. A conflicting block, inherited account, missing grant or active household policy returns 409. Refresh People and check the current manager and rule. A stale approval control cannot admit a viewer.

### View or withdraw a personal request

In **My requests**, check the title, HD or 4K, season range or exact episode, and the decision. When household rules are on, a receipt shows the allowance used at submission and the limit for that show. Other requests and expirations can change the current allowance. **Updates** contains personal status changes and email preferences. Email is optional and requires verification.

For a movie, **Prefer a specific edition?** lets a viewer ask for a cut. Choosing a preference requires owner review, including for someone who normally receives automatic approvals. The owner sees the preference alongside the edition selector. Only the final approval controls the search. Leave the preference empty for normal processing.

To stop a request still waiting for Singularr approval, expand **Withdraw request** and confirm. If the owner or the automatic worker has already approved it, refresh the list. The first saved decision wins. A withdrawal leaves other viewers' requests, downloads, monitoring and files intact. The worker returns the allowance and records one `request.withdrawn` update. After it finishes, the viewer can submit a fresh request. A linked Seerr request still belongs to Seerr.

The same-origin viewer form posts to `/requests/withdraw` with a current session, receipt number and confirmation. A receipt from another viewer or a stale decision returns a conflict. The owner's `GET /api/v1/requests?view=window&native=true&status=withdrawn` lists withdrawn receipts. `withdrawn` takes priority over the internal delivery state, which settles to declined. The decision at `GET /api/v1/requests/policies/decisions/{id}` preserves the rule outcome and reports withdrawal separately. Movie receipts distinguish `preferredEdition` from `nativeEdition`. No additional automation access is required.

Before upgrading, back up the database. For a downgrade, stop both services after the intake worker has settled all withdrawals. Once a viewer has used an edition preference, recover from the backup taken before the upgrade. Older workers cannot preserve the review requirement or interpret its saved reason. The rollback script refuses to discard this information.

## Check for missing files

A delivered request can return to **Needs attention**. Singularr records the files Plex could read for the requested quality and edition, including the episode numbers for each granted season. After this first observation, two fresh complete passes that no longer show the full selection trigger one `request.unavailable` update. A repeated pass, another server or section, an incomplete inventory or an unknown resolution cannot prove removal. An empty library needs manual verification. The owner API reports `nativeState` as `removed` and the viewer can request missing items. If another edition or library prevents a new request, choose **Report a problem** on the original receipt.

A missing season releases its reservation. The rolling charge still expires on its original schedule. Reappearance sends one availability update without charging again, reopening a job or reinstating the old reservation. A different resolution or movie cut cannot satisfy a specific target. Monitoring and the library quality profile still govern upgrades. Losing a file alone never authorizes a replacement.

## Report a playback problem

In **My requests**, expand **Report a problem** on a delivered or failed Singularr request. Choose video, audio, subtitles, the wrong title or a missing file. One report may be open per request. You can submit up to ten per hour. Check **Updates** for a reply. After the owner closes the report, try the title again. You can report it again if necessary.

Owners use **Requests > Issues**. Confirm the file and playback before marking a problem resolved. This records the decision without modifying a file or starting a download. The viewer form posts to `/requests/report` and accepts only that viewer's receipt. There is no public discussion or delegated moderator role.

- List open reports with the owner session at `GET /api/v1/requests/issues?after=0`. Continue with the last report ID when the page contains 100 items.
- Send `{"requestId":42,"confirm":true}` to `POST /api/v1/requests/issues/{id}/resolve` using the report ID in the URL and its request number in the body. On 409, refresh the list. Each report has one opening and one resolution in the request timeline. Issue updates do not change email preferences or send email.

## Follow a Plex Watchlist

1. The owner enables household rules in **Requests > Policies** and selects an explicit HD destination in **Overview**. In **People**, choose a Singularr viewer under **Plex Watchlist**. Allow movies or series and save the permission.
2. The viewer opens **My requests → Updates and notifications**, checks the desired types and saves. Sign in with Plex again to establish the starting list. Existing titles are skipped.
3. Add a movie or series to the Plex Watchlist. At the next Plex sign-in Singularr checks up to five additions. It requests a missing HD movie or missing regular seasons using the same approvals, limits and receipts as an interactive request. Clear both choices to stop. Removing a title from Plex does not withdraw a request.
4. Check the last result in **People** or **Updates**. A paused or incomplete check calls for reviewing access, Plex availability, title identity and the selected HD library. Wait for a complete, nonempty Plex scan of the selected library within the last two hours and try another sign-in. A failed scan pauses automatic requests. No Watchlist access token is retained. Unlike [Seerr's periodic check](https://docs.seerr.dev/using-seerr/plex/watchlist-auto-request/), this checks only at sign-in. There is no background polling, 4K choice or episode subscription. Lists over 500 entries need manual requests. After 2,000 distinct followed items, save choices again to reset the starting list.

The owner's `GET /api/v1/requests/watchlists` returns permissions and last check results. Use `PUT /api/v1/requests/watchlists/{account}` with a Plex account number and `{"revision":0,"movies":true,"shows":false,"confirm":true}` for a first permission. For updates, use the current revision. Both flags false revoke permission. On conflict, refresh People. The viewer chooses independently through the signed-in form at `/requests/watchlist`. Changing permissions or admission requires fresh consent. Historical Seerr preferences cannot grant access.

Back up before upgrade. Reapply the supplied portal role script after migration or recovery. A database restore clears Watchlist permissions. The owner and viewer must opt in again. For a downgrade after a report or a released reservation, restore the verified pre-upgrade backup. Stop both services before attempting recovery.
