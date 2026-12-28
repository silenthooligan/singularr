# Household requests

The Requests portal is a separate process with a limited database login. Give each household member access under their own Plex identity. A matching display name never grants access. The sign-in account identifies the requester. Plex still controls which libraries that account can stream.

## Invite one Plex viewer

Open **Requests → Viewer access** in the owner workspace. Choose how to handle new requests. Changing this setting signs everyone out of Requests. Existing individual grants, approval choices and blocks stay in effect.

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
2. Choose the movie, the listed seasons or an episode on its season page. Confirm the episode title if asked. The portal accepts HD requests. A separate 4K request and an edition picker for viewers are unavailable. An owner can select a movie cut at approval.
3. Open **My requests** to follow the result. Follow **Older requests** to see more than the first 40. Status changes appear when the page is refreshed. Requests show their own episode or approved seasons. Someone else's download and failure details stay private.
4. A decline includes the viewer-facing reason when one can be shown safely. Ask the owner about a failed or incorrect request. A viewer cannot withdraw a submitted request or cancel a download here. The owner can decline a pending request and review a failed one in Activity.

## Owner checks

| Stage | What Singularr checks |
| --- | --- |
| Admission | The web portal permits 10 new requests per person per rolling hour. Parallel submissions share the same limit. The database also has a separate ceiling of 30. An identity confirmation updates the existing request. |
| Scope | The default season rule allows two seasons per show for one viewer. It counts other reserved seasons and can trim a selection. A linked owner exemption uses the configured site user ID. A Singularr viewer with the same numeric ID does not inherit it. |
| Decision | Singularr checks the active household rules for automatic approval, review or refusal. When rules are off, the per-viewer approval switch applies. A title or season missing from the provider requires review. Recheck identity after a schedule correction. |
| Search | Approval can start a search of collected releases. Direct search can help after a missed feed. Review the selected Singularr library, client and permissions before approving. |
| Delivery | The external client downloads the release. Import and library verification are separate steps. A held import requires owner review. A shared copy can fulfill two eligible requests, each checked against its own scope. A requested future season keeps a combined request open. |
| Notifications | Review status in My requests. Existing owner notification rules may receive status events. There is no new outbound household notification service. |

## Connected installations

A linked site account can supply history and season reservations. An eligible movie or season can be sent to the linked request service only with the appropriate saved permission. A queued or unconfirmed send is distinct from an approval. A single episode uses its separate fulfillment path. The owner can review the history and pending decisions without exposing service settings to a viewer.

Singularr can accept household requests without Seerr. Moving an account between modes does not migrate its prior history into new requests. Viewer withdrawal, automatic cut selection by a viewer, and independent streaming permission checks require separate work. Keep the owner workspace private and confirm access to the intended Plex library separately.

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
