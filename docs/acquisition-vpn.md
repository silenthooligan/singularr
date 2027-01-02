# Optional acquisition VPN

Use this overlay when Native indexer searches should leave through a WireGuard VPN. The standard installation starts with `docker compose up -d`. Add the overlay only on installations that need it. Direct Native indexers are available on the 0.3.0 development line.

The workspace reaches a private feed gateway by its Compose service name. The gateway and Gluetun share a network namespace. Each upstream request requires a tunnel interface and a healthy Gluetun response, and uses the TLS certificate for the configured provider hostname. The workspace, Plex integrations, PostgreSQL, Meilisearch and Requests continue to use their standard connections. Each installation supplies its own VPN and indexer accounts.

## Configure the routes

1. Use a Linux Docker host with `/dev/net/tun` and Docker Compose 2.33.1 or later. The overlay uses gateway priority to preserve the workspace's normal default route.
2. Create `secrets/acquisition/` and `instance/` beside the base Compose file. Save your provider's full-tunnel WireGuard configuration as `secrets/acquisition/wg0.conf`. Restrict the file to the Docker operator, for example with `chmod 600 secrets/acquisition/wg0.conf`. Use the provider's IPv4 full-tunnel configuration and its DNS instructions. Both directories are ignored by Git.
3. Copy `app/deploy/acquisition-vpn/feeds.map.example` to `instance/acquisition-feeds.map`. For each provider, choose a local route and enter its exact HTTPS Newznab or Torznab API URL, including a trailing slash if the provider requires one. Keep this file readable by the gateway's UID 101. Enter API keys in Singularr.
4. Start the stack from the directory containing `docker-compose.yml`.

```sh
docker compose -f docker-compose.yml -f examples/compose.acquisition-vpn.yml config --quiet
docker compose -f docker-compose.yml -f examples/compose.acquisition-vpn.yml up -d
docker compose -f docker-compose.yml -f examples/compose.acquisition-vpn.yml ps
```

On an unreleased source checkout, add `--build` to `up` to use the workspace from that checkout. An installation using another Compose overlay can pass it with an additional `-f`.

5. In **Indexers → Add indexer**, enter the internal URL for that route. For the example route `/feeds/usenet`, use `http://acquisition-vpn:8787/feeds/usenet`. Select the matching protocol, enter the provider key if required, save, and choose **Test**. In a library managed by Singularr, choose **Search with Singularr** on a movie or an individual episode.

Singularr sends the provider key over the dedicated Compose bridge to the gateway, then the gateway sends it to the fixed HTTPS endpoint through the VPN. The helper publishes no host port and keeps request URLs out of its logs. A source saved with its public provider URL uses the workspace's direct connection. Save the internal gateway URL for **each** source that requires VPN routing.

## Operate the connection

- **Provider changes.** Edit the route map and recreate the feed service with `docker compose -f docker-compose.yml -f examples/compose.acquisition-vpn.yml up -d --force-recreate acquisition-feeds`. Use **Test** again after changing a route or rotating a provider key.
- **Tunnel health.** Check the Gluetun container health with `docker compose -f docker-compose.yml -f examples/compose.acquisition-vpn.yml ps`. The gateway returns an unavailable response while the tunnel or its health service is unavailable. Singularr reports the affected source on the results screen. A Compose-managed replacement of Gluetun also restarts the dependent feed gateway. If you replace Gluetun outside Compose, recreate the namespace-sharing services with Compose.
- **Verify isolation.** Stop only `acquisition-feeds` with the same two `-f` arguments and choose **Test** in Singularr. The routed source should become unavailable while the workspace stays accessible. Start `acquisition-feeds` again and repeat the test.
- **Different host paths.** Set `SINGULARR_ACQUISITION_WG_FILE` or `SINGULARR_ACQUISITION_FEEDS_FILE` to change the two bind mounts. `SINGULARR_ACQUISITION_VPN_DNS` selects the resolver used inside the VPN namespace. Its default is Gluetun's local resolver at `127.0.0.1`.
- **Remove the helper.** Pause the routed sources, then run `docker compose -f docker-compose.yml -f examples/compose.acquisition-vpn.yml rm --stop --force acquisition-feeds acquisition-vpn`. Return to the base command for subsequent starts.

## Add a download client to the same VPN

A separately configured acquisition client can share the same network namespace. In the client's own Compose service, use the following two settings. Keep the client's existing image, storage, authentication and port settings appropriate for that client.

```yaml
network_mode: service:acquisition-vpn
depends_on:
  acquisition-vpn:
    condition: service_healthy
    restart: true
```

Attach the client through `network_mode` alone. To reach its authenticated API from Singularr, include its listening port alongside `8787` in Gluetun's `FIREWALL_INPUT_PORTS` and use `http://acquisition-vpn:<client-port>` in the connector configuration. Each service sharing the namespace needs a distinct listening port. Compose checks dependency health when it starts services. Docker can restart clients independently after a host reboot. The supplied `app/deploy/acquisition-vpn/wait-for-vpn.sh` waits for both the tunnel interface and Gluetun health before starting a client. It requires `sh` and either `curl` or `wget`. The feed gateway checks these conditions on each request.

For a LinuxServer.io acquisition client such as qBittorrent, add this entry to its existing volumes. The initialization script must be executable and owned by root on the Docker host. For an image with another entrypoint, run the hook with that image's original command and arguments. [LinuxServer.io initialization hooks](https://docs.linuxserver.io/general/container-customization/)

```yaml
volumes:
  - ./app/deploy/acquisition-vpn/wait-for-vpn.sh:/custom-cont-init.d/05-wait-for-vpn.sh:ro
```

Native download submission is tracked separately from interactive search.

## Search a provider with its own API or search page

Use the optional provider worker for a source that has its own search format. The worker shares the acquisition VPN, accepts read-only searches, and returns release names, sizes, any supplied IMDb identifiers and, where the provider gives a magnet link or an info hash, a download link to Singularr. A source without one shows what is out; its releases are downloaded from another source. Movie and episode matching and quality scoring run in the workspace. The worker runs independently of Prowlarr.

Create `instance/providers.json` and the directory `secrets/provider-feeds/`. Each entry specifies the adapter and the exact HTTPS origin the operator uses for that provider. For example:

```json
{
  "knaben": {"adapter": "knaben", "origin": "https://api.knaben.org"},
  "nyaa": {"adapter": "nyaasi", "origin": "https://nyaa.si"}
}
```

Available adapters are `1337x`, `bitsearch`, `glodls`, `knaben`, `magnetcat`, `nyaasi`, `thepiratebay`, `torrentbyte`, `torrentcore`, `torrentdownload`, `torrenting`, `torrentqq`, `uindex` and `yts`. For YTS and The Pirate Bay use the origin of the provider's JSON API. YTS supports movies only. For Torrenting, add an entry with `adapter` and `origin`, then enter the session in Settings. To supply the initial session from a file, optionally set `cookieFile` to a name such as `tracker.cookie` and place it under `secrets/provider-feeds/`. Restrict that file to the operator and the worker's UID or group 65532. Only the configured HTTPS origin receives the session cookie.

```sh
docker compose -f docker-compose.yml -f examples/compose.acquisition-vpn.yml -f examples/compose.provider-feeds.yml up -d --build
```

In **Indexers → Add indexer**, choose a configured provider or enter a custom Torznab or Newznab endpoint. The provider picker fills in the worker address. Run an interactive search to verify upstream results. Restart the worker after editing its route file.

For **Torrenting**, choose **Edit** on its indexer row. Sign in to Torrenting in your browser, then enter your account's session cookie. To find it, open the browser’s developer tools on the signed-in tracker tab, choose Network, reload, select the page request to Torrenting and copy the value of Cookie under Request Headers. **Test login** checks the authenticated tracker page through the acquisition VPN without saving the draft. **Save account** verifies a replacement before applying it. Leaving the field blank keeps the saved session. **Search freeleech releases only** limits searches at the tracker. **Remove saved session** also disables an inherited file credential for this route. **Edit connection** opens the feed name, protocol, endpoint and search toggle. Generic Newznab and Torznab feeds continue to use their API key field. [Torrenting provider definition](https://github.com/Prowlarr/Indexers/blob/master/definitions/v11/torrenting.yml)

The optional Compose overlay shares a local Unix socket between the workspace and the worker. Tracker credentials pass through that socket and reach the configured provider over HTTPS. The worker encrypts saved sessions. Back up the protected `provider-accounts` volume, including its encryption key, to preserve edits. The socket requires a shared Linux kernel. An existing `cookieFile` continues to supply the initial session until it is replaced or removed in Settings.

**Search with Singularr → Search with** opens **Collected releases** from PostgreSQL. Choose **Direct indexers · live** for a new provider query. Choose **Prowlarr** or **Jackett** there, when one is connected, to search all of its indexers once. Opening another title starts with its collected releases.

Gluetun documents the supported WireGuard configuration file and health endpoint. [Custom provider setup](https://github.com/qdm12/gluetun-wiki/blob/main/setup/providers/custom.md) · [Gluetun health checks](https://github.com/qdm12/gluetun-wiki/blob/main/faq/healthcheck.md) · [Compose network settings](https://docs.docker.com/reference/compose-file/services/#gw_priority)

### Release collection and account limits

In **Settings → Integrations → Indexers**, open the collection control on the indexer row. Choose a delivery method, set the account’s rolling 24-hour allowance, and reserve queries for interactive use. Give sources that share an account the same budget group and limits. Allocate headroom for requests made by separate applications. Saving **Search only** keeps background reads off while applying the saved allowance to direct searches. The number shown counts Singularr requests.

The optional provider worker can listen for Nyaa releases on Rizon using TLS. The acquisition VPN needs outbound TCP 6697 for this connection. The worker joins the announce channel when the collector reads it and keeps a private replay spool in its existing persistent volume. Singularr periodically reconciles announcements using Nyaa’s recent RSS. The worker also supports recent snapshots from Knaben and YTS. For a direct Torznab or Newznab endpoint, enable polling after confirming it returns recent items in newest-first order for an empty query. A provider’s title-search capability alone does not establish this.

One collector serves every library. It keeps 30 days of observations since last seen. Duplicates reuse a source-scoped ID, including after restart. **Collected releases** in Integrations browses that history. On a title, Singularr runs the current quality profile and custom formats against the matching collected candidates before limiting the display. The optional Meilisearch index accelerates history browsing. PostgreSQL supplies the evidence for quality decisions.

**Collection** reports the last successful check, next check, locally counted usage and gaps. A missing overlap, an interrupted IRC session or a reset spool can leave a coverage gap. A live search can find candidates for an affected title. Its results also become available locally. Streaming support and the depth of recoverable history depend on the provider.

Automation clients can read `GET /api/v1/release-inbox/changes?after=0`, save the returned cursor and use it on the next read. Each page contains up to 250 committed changes. An out-of-retention cursor requires a fresh snapshot. `GET /api/v1/release-inbox?q=...` searches the collected names. `GET /api/v1/release-inbox/sources` returns collection health, and `PUT /api/v1/release-inbox/sources/{id}` saves settings with optimistic revision checking.

[Nyaa announce definition](https://github.com/autobrr/autobrr/blob/develop/internal/indexer/definitions/nyaa.yaml) · [Knaben recent items](https://knaben.org/api/v1/) · [Torznab specification](https://torznab.github.io/spec-1.3-draft/torznab/Specification-v1.3.html)

The workspace includes the operator guide at `/docs/indexers`. Open **Settings → Indexers** to edit a source.
