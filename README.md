<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/Compact/Singularr%20-%20dark.svg">
    <img alt="Singularr" width="440" src="docs/brand/Compact/Singularr%20-%20light.svg">
  </picture>
</p>

<p align="center">
<a href="#install">Install</a> ·
<a href="docs/configuration.md">Configuration</a> ·
<a href="docs/roadmap.md">Roadmap</a> ·
<a href="https://github.com/users/silenthooligan/projects/2">Project board</a> ·
<a href=".github/CONTRIBUTING.md">Contributing</a> ·
<a href="https://singularr.org">singularr.org</a>
</p>
<p align="center">
<a href="https://github.com/silenthooligan/singularr/releases"><img src="docs/assets/badges/release.svg" alt="Latest beta"></a>
<a href="https://github.com/silenthooligan/singularr/actions/workflows/ci.yml"><img src="https://github.com/silenthooligan/singularr/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
<a href="LICENSE"><img src="docs/assets/badges/license.svg" alt="Apache 2.0 license"></a>
</p>

Singularr is a self-hosted media manager for Plex, Jellyfin and Emby. Manage movies and shows, review requests, compare releases, follow downloads, find subtitles and see what is playing in one desktop workspace.

## Who manages my library?

Open **Settings → Libraries**. The **Managed by** column and the label below each movie or show library in the expanded sidebar tell you which system makes decisions. The **Manage library** shortcut under a movie or show library takes you to the same editor.

| Task | Singularr manages the library | Keep Radarr or Sonarr |
|---|---|---|
| Choose a library | Add a library or select a media server section and choose **Use Singularr**. | Use **Switch manager** on an existing library to review its manager and profile. |
| Quality and upgrades | Pick a profile for the library, or for one title. In **Rules → Quality profiles**, test a release name and see which rules add points, which subtract them and whether the file would change. Better files are offered to you, or taken within a daily limit once you turn that on. | The manager keeps its profiles and cutoffs. A mapping lets you compare the Singularr score. |
| Search and import | Connect Prowlarr, Jackett or an indexer, and an external download client. Configure the [placement worker](docs/placement-worker.md) for imports. Automatic search starts off, and a trial shows its choices first. | The assigned manager searches and imports. Singularr can send the actions you explicitly allow. |
| Folders | Browse a configured mount and pick the destination. A server folder describes what the media server sees. | Inspect manager roots. An owner can register an existing Radarr folder and change the next import for a missing movie. Sonarr folder browsing is read-only. |

## Status

**0.4.6 is a beta.** Start with [one familiar title](docs/configuration.md#check-one-title-on-desktop). Check its folder, profile, download route and playback before switching another library. Keep a [tested backup](docs/backup.md) and leave existing managers available until you have checked recovery. See the [changelog](CHANGELOG.md) for upgrade notes and the [roadmap](docs/roadmap.md) for coverage.

## Contributing

Try the [desktop setup](#check-your-first-library) or run a [disposable test](.github/CONTRIBUTING.md). Useful contributions include a release name that scores unexpectedly, an ambiguous episode match, an inaccessible control or a reproducible client compatibility problem. Use synthetic examples and remove private details. The [project board](https://github.com/users/silenthooligan/projects/2) tracks work. Use [Discussions](https://github.com/silenthooligan/singularr/discussions) for ideas.

## Workspace and portal

**Singularr** is the workspace for the people who run the library. Movies and shows have separate
views. Each title lists its files, editions and copies. The activity queue shows each item's title,
edition or episode, the service handling it and its state.

**Singularr Requests** lets viewers sign in with Plex, browse titles, and record a request for a
movie, selected seasons, or one episode. Open **Choose an episode** on a season to see individual
episodes and their availability. Your request history shows the exact episode you chose. Owners manage invitations in **Requests > People** and choose who takes new requests in **Requests > Request site**. [Move requests from Seerr](docs/household-requests.md#move-requests-from-seerr). Viewers sign in with Plex. A connected Sonarr can import a completed episode download, and Singularr can confirm an existing episode directly in Plex. [Request fulfillment in Singularr](https://github.com/silenthooligan/singularr/issues/47)

## Features

- **Library:** movies, shows, music and home videos. Editions of one title (a theatrical cut and an
  open matte copy) appear side by side, and a library Singularr manages can look for each edition
  you choose. Movies searches, filters and sorts across the entire library
  and sends one page of results at a time. PostgreSQL keeps the browse index current in the
  background. Scores and links to their publishers travel with each movie. The full observations
  are available in its details. In Settings → Libraries, configure a discovered Plex movie
  or show section to choose its workspace name, sidebar visibility, management mode and default
  quality profile. Singularr remembers those choices across discovery runs. **Add library** creates
  an independent movie or show library. Choose its management mode and optional ordered folders
  inside the configured movie or show mount. Storage observations identify the workspace. The
  placement worker must verify a destination before import. Archiving retains the definition
  and its revisions. You can read one with `GET /api/v1/libraries/{id}?revision=1`. A library
  Singularr manages is read from its own folders, not from the media server.
- **Downloads** shows the queue, client, import progress and recovery actions. Check Wanted for missing titles and potential upgrades.
- **Search** uses direct indexers or a supported manager. Inspect a release before sending it to the selected external client, or let a library search for what is missing by itself.
- **Files:** import from a download client or any folder, by copy, hard link, symbolic link or move. Rename, move or delete a title's files. **Replaced files** lists every original and brings it back. **History** shows what came in, changed and left.
- **Subtitles** come with a download, from OpenSubtitles.com, or from a Whisper or AI service of your own. They are timed to the sound of the video. [Subtitles](docs/native-subtitles.md)
- **Who does what** lists every job, who does it here, Singularr or a service you connected, and where to change that. A guide takes a job over from Radarr, Sonarr, Seerr, Bazarr, Maintainerr, Cleanuparr or Tautulli, with a way back. Each of them can also stay.
- **Services to connect:** download clients, indexer managers, media servers, Tdarr, TMDB, TVDB, OpenSubtitles.com, Whisper and AI are connected on the page, tried before they are saved. Singularr can look for the ones that already run. What each outside service adds, and what works without it, is in the [guide](docs/connected-services.md).
- **Cleanup** removes movies and seasons by rules you set. Each title is listed days before it goes and can be kept or restored. Stuck, failed and finished torrents have rules of their own.
- **Quality profiles** explain accepted qualities, format scores, ranked lists and upgrade limits. Try two names or compare a candidate to a library file. The [scoring guide](docs/profiles.md) walks through an example.
- **Guides:** the whole [TRaSH Guides](https://github.com/TRaSH-Guides/Guides) catalog for Radarr
  and Sonarr, read once a day unless the owner turns that off. Custom formats with their
  specifications, scores and descriptions, quality profiles, size tables and naming templates,
  each in a table to sort and filter. Review supported additions before saving a profile or format.
- **Requests:** requests from the portal and from Seerr in one list. Each viewer may have a limited
  number of seasons of a show at a time.
- **Processing** uses a separately installed Tdarr server and node. Configure the connection and use **Processing → Setup and guide** to test a disposable file. Rules start a flow on import, through a whole library, on request or from another tool. Steps that Tdarr's own plugins cannot make run in the step runner, one plugin that Singularr offers for download.
- **Flows:** one table of every flow, and a page per flow with its steps, runs, state in Tdarr and
  history. The step editor puts a setting's overrides by height and kind in one table. Save makes a
  version; History compares the versions and restores one.
- **Playback** shows who is watching, the title, the player and how the stream is delivered. Inspect the session for transcoding details when the server supplies them. Use **Watch history** to review past sessions. The owner can see client addresses and estimated locations. Singularr updates the DB-IP IP to City Lite database monthly unless disabled. IP geolocation by [DB-IP](https://db-ip.com).
- **Calendar:** episodes and movies by air and release date.
- **Notifications** reach your phone or computer from Singularr itself, once you turn the device on. People who
  request hear of their own requests by email or on their own device. Other channels, chosen per event: Slack, Discord,
  Microsoft Teams, Matrix, email, webhooks, ntfy, Telegram, Pushover, Pushbullet, Gotify and Apprise. Each can keep to
  some libraries or people, stay quiet at night, or send one message a day. Webhooks use at-least-once delivery. If a receiver acts but its reply
  arrives after the two-minute attempt expires, Singularr can send the same event again.
  All three attempts use the same `Singularr-Delivery` header. Commit that identifier with
  local changes in one transaction, or pass it as an idempotency key to the service you call.
  Return success for an event you already handled. Configure an
  optional signing secret in Settings → Notifications to authenticate deliveries with HMAC-SHA256.
  The [Python receiver](examples/webhook_receiver.py) verifies signatures and records each
  delivery once in SQLite. It accepts a five-minute clock difference. Use a separate receiver
  database for each installation.
- **Automations:** one page of everything that runs by itself, what it did lately and what needs attention.
- **Journal:** every change and decision and the person or job behind it.
- **API:** every action in the interface is available under `/api/v1`. The OpenAPI description is at
  `/api/v1/openapi.json`.

## Install

Start with Docker Compose. Singularr reads the libraries it manages from their own folders. A media server is optional: it plays the files and says what was watched. Plex, Jellyfin and Emby can run side by side in one installation. Viewers sign in to Singularr Requests with Plex. The owner signs in with an email address and a password, or through a sign-in proxy such as oauth2-proxy, Authelia or Authentik (Sign-in, below). Add an external download client for acquisition. Radarr and Sonarr are optional. Compose starts a dedicated PostgreSQL database and Meilisearch index for this installation.

```bash
git clone https://github.com/silenthooligan/singularr.git
cd singularr
cp .env.example .env    # database password, search key, sign-in, integrations
docker compose up -d
```

Compose pulls the beta image from `ghcr.io/silenthooligan/singularr`. `docker compose up -d --build`
builds the development version from the checkout. Compose publishes the workspace on `127.0.0.1:7300`, so only this host reaches it: open it there and enter the setup code from the log (`docker compose logs singularr`), or point a proxy there and give it the edge token (Sign-in, below). In Setup, connect Plex at the **Media server** step. The `db` volume holds the catalog and encrypted connection settings. Back it up with the owner’s `data` volume or the deployment key you supplied. `singularrd backup` writes backups of the database to the `backups` volume ([Back up and restore](docs/backup.md)). The `search` volume holds a rebuildable index.
[docs/configuration.md](docs/configuration.md) describes every setting.

To run Singularr indexer searches through a WireGuard VPN, add the optional acquisition Compose overlay. It supports multiple provider endpoints and a shared VPN namespace for acquisition clients. [Optional acquisition VPN](docs/acquisition-vpn.md)

### Verify an image

From 0.2.0 on, the release workflow of this repository signs every release image with
[Sigstore](https://www.sigstore.dev) (keyless) and attests where it was built: the workflow, the
commit and the runner (SLSA build provenance). Both are made by `.github/workflows/docker.yml` at the
release's tag. Either command below checks an image before it runs: the first needs cosign 3 or
later, the second the GitHub CLI.

```bash
cosign verify ghcr.io/silenthooligan/singularr:0.4.6 \
  --certificate-identity https://github.com/silenthooligan/singularr/.github/workflows/docker.yml@refs/tags/v0.4.6 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
gh attestation verify oci://ghcr.io/silenthooligan/singularr:0.4.6 \
  --repo silenthooligan/singularr \
  --signer-workflow silenthooligan/singularr/.github/workflows/docker.yml \
  --source-ref refs/tags/v0.4.6
```

For another release, change the version in the image, in the identity (`@refs/tags/v<version>`) and
in the source ref (`refs/tags/v<version>`).
A tag that moves from release to release, such as `beta`, is checked against any release tag of the
workflow:

```bash
cosign verify ghcr.io/silenthooligan/singularr:beta \
  --certificate-identity-regexp '^https://github\.com/silenthooligan/singularr/\.github/workflows/docker\.yml@refs/tags/v' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

### Sign-in

The owner signs in with an email address and a password: the first start prints a setup code in the
log that makes the owner account. [Configuration, Sign-in](docs/configuration.md#sign-in) gives the
steps, the session limits, `singularrd setup-code` and `singularrd reset-password`. A TLS proxy in
front of it must be listed in `SINGULARR_TRUSTED_PROXY_IPS` and send `X-Forwarded-For`, or sign-in
answers 403. A listed proxy is believed for `X-Forwarded-For` and `X-Forwarded-Proto`.

A reverse proxy can sign the owner in instead and pass the owner's address in
`X-Auth-Request-Email`. Singularr accepts that header only when:

- the request comes from an address in `SINGULARR_TRUSTED_PROXY_IPS`;
- `X-Edge-Token` matches `SINGULARR_EDGE_TOKEN`;
- the address is in `SINGULARR_OWNER_EMAILS`.

The edge token is required. Any program on the host that calls the published port arrives from the
same address as a proxy on that host, so the address alone proves nothing. Generate the token with
`openssl rand -hex 32`, set it as `SINGULARR_EDGE_TOKEN`, and have the proxy send it as
`X-Edge-Token` on every request it forwards, replacing any value a client sent. With Caddy:
`header_up X-Edge-Token {env.EDGE_TOKEN}`. While a proxy is listed without the token, Singularr
refuses the identity headers: the workspace shows Sign in, the start logs one line and
`singularrd doctor` fails "Edge token". A proxy on the same host connects to `127.0.0.1:7300` and
arrives from the gateway address of the compose network; a proxy container on the compose network
arrives from its own address. A proxy container of another compose project joins Singularr's
network, or reaches the port through `SINGULARR_BIND`. For a proxy on another host, set
`SINGULARR_BIND` to the address of this host's interface the proxy reaches; write an IPv6 address
in brackets (`[::1]`). List single addresses: a range or a host name in
`SINGULARR_TRUSTED_PROXY_IPS` is skipped. The gateway address can change when the network is made
again; `docker inspect -f '{{range .NetworkSettings.Networks}}{{.Gateway}} {{end}}' "$(docker compose ps -q singularr)"`
prints it, whatever the project's name. This is rootful Docker: rootless Docker and Docker Desktop
show Singularr other source addresses.

The proxy must remove `X-Auth-Request-Email` and `X-Auth-Request-User` from every request it does
not sign in itself, such as preflights and a path that lets API keys past its sign-in, and such a
path must match `Authorization: Bearer mq_`. Singularr ignores identity headers on OPTIONS, and a
request that sends `Authorization` or an identity header twice is no one's.

Singularr trusts no identity header while `SINGULARR_TRUSTED_PROXY_IPS` is empty. Programs use API keys
from Settings, API. A key reads; its grants say what more it may do (an area whole, or listed actions of it), and a key never makes another.
Who is watching now needs the `stats` grant. Without a sign-in, `/api/v1/health` gives states and
counts only; any key reads it whole but for why a call failed.
A change made with the owner's sign-in must come from the workspace's own pages: a browser's write
from another site is refused. The proxy passes `Origin` and `Sec-Fetch-Site` through. Over plain
HTTP behind a proxy that rewrites `Host`, set `SINGULARR_OWNER_URL` to the address the browser
uses, or the owner's changes are refused.

### Check your first library

1. Open **Settings → Libraries**. Choose **Add library** or select a movie or show section of the media server. Review **Managed by** before saving.
2. For Singularr, choose a default profile, browse the destination and confirm the server folder. Check **Indexers** and **Download clients** for the same library. Check the completed downloads mount and placement worker before importing.
3. For Radarr or Sonarr, verify the service name and access. **Save in Singularr** changes the assignment. **Save to Radarr** sends the reviewed folder change to that Radarr instance.
4. Open a title and check its file score and subtitles. Follow a test delivery in **Downloads** and confirm playback on the media server.

Processing is optional. If you want it, open **Processing** and choose **Setup and guide**. Provide your own Tdarr server and node. Leave automation off until a disposable file passes verification.

## Security

- Start with read access. Check **Settings → Integrations** for each service. Environment or instance settings can fix permissions. Review the [action list](docs/configuration.md#integrations) before enabling writes.
- An approved request can start a search, submit a download and place a file when the relevant rules, worker and permissions allow it. Automatic approval can start that work without another owner click. Keep it off while testing.
- Radarr has separate permissions for folder changes, import edits, recycling a movie file and marking a grab failed. A processed import can replace media. Review Radarr's recycling settings and keep a tested backup before granting access.
- Replacing a file through the Singularr placement worker requires owner confirmation for the same movie cut or exact episode. The worker keeps the original for recovery. Recording exports and replacement have separate permissions.
- A result can be uncertain after a service timeout. Check the journal and the external service before retrying an action.
- Singularr Requests is served on a port of its own, with its own routes and its own database role.
  It reads only the views made for it. Served by the same container, it shares a process with the
  integrations' keys; run as a process of its own, it holds none
  ([configuration](docs/configuration.md#singularr-requests)).
- Only the owner can see player addresses in Playback. API keys cannot read them and Singularr
  Requests cannot reach them. No address is written to the log or sent anywhere to be placed.

Report security problems privately as described in [SECURITY.md](.github/SECURITY.md).

## Development

The code is in [app/](app): the server, its crates, the web client, the rules and the tools. CI runs formatting, clippy with warnings as errors, and every test. Database-backed tests run against a
throwaway PostgreSQL 18.

```bash
docker buildx build --target check --output type=cacheonly app
```

`python3 app/tools/blockcheck.py` checks that the default lists of uBlock Origin, AdGuard and Brave block
none of the client's own requests. `bash app/tools/deps-audit.sh` checks every dependency against the
RustSec advisory database and the rules in `app/deny.toml`: its license, its source and its version
requirement. CI runs it every morning and on every change of the dependencies. [CONTRIBUTING.md](.github/CONTRIBUTING.md) has the rest.

## Brand

The application is **Singularr**. The viewer portal is **Singularr Requests**. Logos, icons, colors and
type are in [docs/brand/](docs/brand/README.md).

## License

Apache 2.0 ([LICENSE](LICENSE)). The interface fonts, DM Sans and IBM Plex Mono, are licensed under the
SIL Open Font License ([NOTICE](NOTICE)).
