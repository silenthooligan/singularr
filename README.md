<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./brand/Compact/Singularr%20-%20dark.svg">
    <img alt="Singularr" width="440" src="./brand/Compact/Singularr%20-%20light.svg">
  </picture>
</p>

<p align="center">
<a href="#install">Install</a> ·
<a href="docs/configuration.md">Configuration</a> ·
<a href="docs/roadmap.md">Roadmap</a> ·
<a href="https://github.com/users/silenthooligan/projects/2">Project board</a> ·
<a href="CONTRIBUTING.md">Contributing</a> ·
<a href="https://singularr.org">singularr.org</a>
</p>
<p align="center">
<a href="https://github.com/silenthooligan/singularr/releases"><img src="https://img.shields.io/github/v/release/silenthooligan/singularr?include_prereleases&label=beta" alt="Latest beta"></a>
<a href="https://github.com/silenthooligan/singularr/actions/workflows/ci.yml"><img src="https://github.com/silenthooligan/singularr/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache_2.0-blue" alt="Apache 2.0 license"></a>
<a href="docs/roadmap.md"><img src="https://img.shields.io/badge/status-work_in_progress-BBA4FD" alt="Work in progress"></a>
<a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/contributions-welcome-5B3D92" alt="Contributions welcome"></a>
</p>

Singularr is a self-hosted media manager for Plex. On the development build, an owner opening Home on a fresh installation gets a guided setup. Choose how you want to run your library, connect Plex and add the services you use. You can return to the same step from another device. Both paths use the same package, workspace, API and optional viewer portal.

| | Singularr Native | Connected stack |
|---|---|---|
| Start with | Plex, a download client and an indexer. Add metadata providers or a processing worker when needed. | Your existing services. Connect Radarr for movies, Sonarr for shows, Seerr for requests and any supported download or processing services. |
| What works today | See Plex library sections and playback history, score releases and scan mounted music folders. Add TMDB for title metadata. | Use the same workspace to compare releases, inspect queues and send supported actions through the service that owns the item. Each integration has separate permissions. |
| Where the work happens | Singularr owns scoring and viewer access. With Seerr, it admits the Plex accounts Seerr knows, on either path, until the owner revokes one. Without Seerr, the owner grants each account. On development builds, supported movie and episode workflows include searches, grabs and import. Placement requires a configured worker and permissions. File details distinguish embedded subtitles from separate files. | Radarr and Sonarr handle supported acquisitions and imports. Seerr handles requests made there. Lidarr, Bazarr, Cleanuparr and Maintainerr do not currently have connectors. |

On the development build, open **Setup → Libraries** or **Downloads → Storage** to check an import destination. Each observation names the service that supplied it. Enter the expected file size to see whether a folder has enough space.

Start with the [standard install](#install). Then [check one title](docs/configuration.md#check-one-title-on-desktop) before switching a library. [Configuration](docs/configuration.md#management-path) explains how to select a path, keep an existing stack or require a manager-free deployment.

## Status

Development builds support Native and Connected libraries side by side. Check which service owns a library and which actions are enabled before switching. Test recovery before retiring a manager.

Version 0.2 brings the first half of a controller for Tdarr: flows built on the Flows pages, written
to Tdarr and run there, their output handed back through the managers. Its smart steps run through a
processing toolkit on the Tdarr node that is not published yet; basic steps for a stock Tdarr come in
0.3.0. It also brings the TRaSH Guides catalog under Rules, Guides, an outbox that sends every change
once and confirms it, and release images that are signed, with a record of their build
([Verify an image](#verify-an-image)).

The [roadmap](docs/roadmap.md) lists what works today and what comes next. The
[project board](https://github.com/users/silenthooligan/projects/2) tracks each item. The [milestones](https://github.com/silenthooligan/singularr/milestones) track the Plex MVP in [0.3.0](https://github.com/silenthooligan/singularr/milestone/4), product launch and alternate media server editions. A release before
1.0 may change settings or behavior. The [changelog](CHANGELOG.md) lists the changes.

## Contributing

Contributions are welcome. An adapter for another media server or download client is self-contained
work. Every job on the roadmap is open: native search and import, subtitles, retention and
download cleanup. Bug reports from other setups are welcome too.
[CONTRIBUTING.md](CONTRIBUTING.md) covers setup and conventions. Use
[Discussions](https://github.com/silenthooligan/singularr/discussions) for ideas and questions.

## Workspace and portal

**Singularr** is the workspace for the people who run the library. Movies and shows have separate
views. Each title lists its files, editions and copies. The activity queue shows each item's title,
edition or episode, the service handling it and its state.

**Singularr Requests** lets viewers sign in with Plex, browse titles, and record a request for a
movie, selected seasons, or one episode. Open **Choose an episode** on a season to see individual
episodes and their availability. Your request history shows the exact episode you chose. On the development build, the owner manages portal access from **Requests → Viewer access**. Viewers sign in with Plex. A connected Sonarr can import a completed episode download, and Singularr can confirm an existing episode directly in Plex. [Native request fulfillment](https://github.com/silenthooligan/singularr/issues/47)

## Features

- **Library:** movies, shows, music and home videos. Editions of one title (a theatrical cut and an
  open matte copy) appear side by side. Movies searches, filters and sorts across the entire library
  and sends one page of results at a time. PostgreSQL keeps the browse index current in the
  background. Scores and links to their publishers travel with each movie. The full observations
  are available in its details. In Settings → Libraries, configure a discovered Plex movie
  or show section to choose its workspace name, sidebar visibility, management mode and default
  quality profile. Singularr remembers those choices across discovery runs. **Add library** creates
  an independent movie or show library. Choose its management mode and optional ordered folders
  inside the configured movie or show mount. Storage observations identify the workspace. The
  placement worker must verify a destination before import. Archiving retains the definition
  and its revisions. You can read one with `GET /api/v1/libraries/{id}?revision=1`.
- **Activity:** the download queue with each item's stage and the reason an item is stuck; the
  managers' history; the wanted list (missing titles and titles below the profile's cutoff).
- **Search and grab:** interactive search through Radarr and Sonarr. Each release shows Singularr's
  verdict and score next to the manager's. Grab a release, import a download the manager refused, or
  remove a download and blocklist it.
- **Changes:** every change Singularr asks of a service (a grab, a search, an import, a removal, a
  send to processing, a change in Tdarr) is written down first, sent once and confirmed by reading
  the service. A change without a clear answer is Unconfirmed until the owner marks it done or not
  sent.
- **Quality profiles:** profiles built from grouped lists of release groups and traits. A lab tests
  release names. Naming previews follow the managers' conventions.
- **Guides:** the whole [TRaSH Guides](https://github.com/TRaSH-Guides/Guides) catalog for Radarr
  and Sonarr, read once a day unless the owner turns that off. Custom formats with their
  specifications, scores and descriptions, quality profiles, size tables and naming templates,
  each in a table to sort and filter. The catalog is read: nothing is imported.
- **Requests:** requests from the portal and from Seerr in one list. Each viewer may have a limited
  number of seasons of a show at a time.
- **Processing:** the first half of a controller for Tdarr. Flows built in Singularr are written to
  Tdarr as flows and libraries of Singularr's own (their ids begin with `singularr-`), and Apply shows
  the difference first. Each run is planned, queued and followed in Singularr, and its output goes
  back through the title's manager. The smart steps run through a processing toolkit on the Tdarr
  node that is not published yet; basic steps for a stock Tdarr come in 0.3.0. Tdarr's workers and
  libraries show beside them, and rules pick the files a processing bridge sends to its flows.
- **Flows:** one table of every flow, and a page per flow with its steps, runs, state in Tdarr and
  history. The step editor puts a setting's overrides by height and kind in one table. Save makes a
  version; History compares the versions and restores one.
- **Statistics:** every play of every media server, from its sessions, a Plex server's history or
  Tautulli's. Overview, History, Users, Libraries, Players and Graphs, each with the same filters.
  Each play names the media server, the player app and platform with their versions, the device,
  the client's address and its location, and how the stream was delivered (direct play, direct
  stream or transcode, the file and the stream sent, and why the server transcoded). Locations are
  looked up on the server in DB-IP's IP to City Lite database, downloaded once a month unless the
  owner turns that off. IP geolocation by [DB-IP](https://db-ip.com).
- **Calendar:** episodes and movies by air and release date.
- **Notifications:** a choice of channels per event: Slack, Discord, email, webhooks, ntfy, Telegram,
  Pushover and Gotify. Webhooks use at-least-once delivery. If a receiver acts but its reply
  arrives after the two-minute attempt expires, Singularr can send the same event again.
  All three attempts use the same `Singularr-Delivery` header. Commit that identifier with
  local changes in one transaction, or pass it as an idempotency key to the service you call.
  Return success for an event you already handled. Configure an
  optional signing secret in Settings → Notifications to authenticate deliveries with HMAC-SHA256.
  The [Python receiver](examples/webhook_receiver.py) verifies signatures and records each
  delivery once in SQLite. It accepts a five-minute clock difference. Use a separate receiver
  database for each installation.
- **Journal:** every change and decision and the person or job behind it.
- **API:** every action in the interface is available under `/api/v1`. The OpenAPI description is at
  `/api/v1/openapi.json`.

## Install

Start with Docker Compose and a Plex server for library and playback data. The owner signs in with an email address and a password, or through a sign-in proxy such as oauth2-proxy, Authelia or Authentik (Sign-in, below). Connected installations can add a movie or show manager and a download client for acquisition. Compose starts a dedicated PostgreSQL database and Meilisearch index for this installation.

```bash
git clone https://github.com/silenthooligan/singularr.git
cd singularr
cp .env.example .env    # database password, search key, sign-in, integrations
docker compose up -d
```

Compose pulls the beta image from `ghcr.io/silenthooligan/singularr`. `docker compose up -d --build`
builds the development version from the checkout. Compose publishes the workspace on `127.0.0.1:7300`, so only this host reaches it: open it there and enter the setup code from the log (`docker compose logs singularr`), or point a proxy there and give it the edge token (Sign-in, below). In the development wizard, connect Plex at the **Media server** step. The `db` volume holds the catalog and encrypted connection settings. Back it up with the owner’s `data` volume or the deployment key you supplied. `singularrd backup` writes backups of the database to the `backups` volume ([Back up and restore](docs/backup.md)). The `search` volume holds a rebuildable index.
[docs/configuration.md](docs/configuration.md) describes every setting.

To run Native indexer searches through a WireGuard VPN, add the optional acquisition Compose overlay. It supports multiple provider endpoints and a shared VPN namespace for acquisition clients. [Optional acquisition VPN](docs/acquisition-vpn.md)

### Verify an image

From 0.2.0 on, the release workflow of this repository signs every release image with
[Sigstore](https://www.sigstore.dev) (keyless) and attests where it was built: the workflow, the
commit and the runner (SLSA build provenance). Both are made by `.github/workflows/docker.yml` at the
release's tag. Either command below checks an image before it runs: the first needs cosign 3 or
later, the second the GitHub CLI.

```bash
cosign verify ghcr.io/silenthooligan/singularr:0.2.2 \
  --certificate-identity https://github.com/silenthooligan/singularr/.github/workflows/docker.yml@refs/tags/v0.2.2 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
gh attestation verify oci://ghcr.io/silenthooligan/singularr:0.2.2 \
  --repo silenthooligan/singularr \
  --signer-workflow silenthooligan/singularr/.github/workflows/docker.yml \
  --source-ref refs/tags/v0.2.2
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

1. Open **Library overview** in the desktop sidebar. Select a movie or series library. **Add library** starts a new one. For a discovered Plex section, choose **Set up Native** to review its profile, destination and section before saving. Leave an existing Connected library with its manager until you are ready to switch.
2. In **Library folders**, check the completed downloads mount, the import destination and the Plex folder. Your container administrator provides the mounts and the separate Native placement service.
3. For Native, select the same library in **Indexers** and **Download clients**. Match a direct source to an external client that supports its protocol. For Connected, check the assigned Radarr or Sonarr instance. It handles search, submission and import.
4. Return to **Library overview**. Follow the first blocker, then choose **Recheck**. **Check library** opens a title check. Verify one delivery in **Downloads** and playback in Plex. Review embedded tracks and separate files in **Subtitles**.

Processing is optional. If you want it, open **Processing** and choose **Setup and guide**. Provide your own Tdarr server and node. Leave automation off until a disposable file passes verification.

## Security

- Every action of an integration starts with read access. The owner grants write access per action
  in Settings, Integrations. Each action has its own switch there.
- Each adapter declares the exact calls it may send. Singularr refuses every other call before it is
  sent. No adapter declares a call that deletes a title or its files, shuts down or restarts a
  service, or changes a service's settings or quality profiles. The one change to a title is
  Radarr's: a movie's quality profile and root folder, after the import of a processed file. In
  Tdarr, Singularr writes and removes only its own flows and libraries (their ids begin with
  `singularr-`).
- Searches, grabs, imports of a download and removals run only when the owner starts them. No
  background job starts them. The import of a processed file follows a run the owner started. It
  replaces the file the run was made from, as the manager's own import of an upgrade does.
- Every change Singularr asks of a service is written down before it is sent. It is sent once and
  confirmed by reading the service afterwards. A change without a clear answer holds its release,
  download or file until the owner marks it done or not sent.
- Singularr Requests runs as its own process with its own database role. It reads only the views made
  for it and has no integration secrets.
- The players' addresses in Statistics are the owner's alone: no API key reads them and Singularr
  Requests cannot reach them. No address is written to the log or sent anywhere to be placed.

Report security problems privately as described in [SECURITY.md](SECURITY.md).

## Development

CI runs formatting, clippy with warnings as errors, and every test. Database-backed tests run against a
throwaway PostgreSQL 18.

```bash
docker buildx build --target check --output type=cacheonly .
```

`python3 tools/blockcheck.py` checks that the default lists of uBlock Origin, AdGuard and Brave block
none of the client's own requests. `bash tools/deps-audit.sh` checks every dependency against the
RustSec advisory database and the rules in `deny.toml`: its license, its source and its version
requirement. CI runs it every morning and on every change of the dependencies. [CONTRIBUTING.md](CONTRIBUTING.md) has the rest.

## Brand

The application is **Singularr**. The viewer portal is **Singularr Requests**. Logos, icons, colors and
type are in [brand/](brand/README.md).

## License

Apache 2.0 ([LICENSE](LICENSE)). The interface fonts, DM Sans and IBM Plex Mono, are licensed under the
SIL Open Font License ([NOTICE](NOTICE)).
