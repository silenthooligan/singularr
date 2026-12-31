#!/usr/bin/env bash
# Start Singularr for a few seconds and fetch its pages and routes.
#
# It proves what the tests cannot: that the built binary starts, applies the migrations,
# answers searches from Meilisearch and from the built-in search when Meilisearch stops (with an
# image),
# hands out the web client at its clean addresses, and answers the API. The sync is switched off:
# no engine is asked. It runs `singularrd health`. With an image it waits for Docker to report
# the container healthy. With an image the container has a read-only root and a new named
# volume at /data. The doctor's write must land in that volume. With an image it also starts the
# same image without a proxy, where the owner signs in with a password: the first owner with the
# setup code the start printed, the returning owner, sign-out, and the recovery with
# `singularrd reset-password`. The image serves Singularr Requests itself, on a port of its own
# (3001), as the role of deploy/requests-role.sql: the full process creates that role at its
# start, and its password reaches the database as a SCRAM verifier, so no statement the database
# logs holds it. The check sees that the site serves its pages there and knows no owner route,
# and that the workspace's port knows none of the site's. Then it starts the same image as
# Singularr Requests alone (SINGULARR_FACE=requests), a process of its own on the same role, with
# the same checks, and sees it refuse to start with an engine key. Everything it starts is
# stopped and removed when the script ends.
#
#   SMOKE_IMAGE=<image> tools/smoke.sh
#       the image as built: a throwaway PostgreSQL container and the image on a network of
#       their own, the requests sent from a curl container in the app container's network
#       (the image holds no curl of its own). The image job of CI runs this.
#   DATABASE_URL=postgres://... tools/smoke.sh
#       a local release build (cargo build --release -p singularr) against a throwaway database,
#       on a Linux box with cargo. Optional; the image job is the check of record.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$ROOT/target"
LOG="$ROOT/target/smoke.log"
TOKEN="$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
EXEC=()

if [ -n "${SMOKE_IMAGE:-}" ]; then
  # The image: the requests go to 127.0.0.1 inside the app container's network, so the edge
  # proxy the app trusts is 127.0.0.1 and no port is published on the host. curl runs in a
  # container of its own that shares that network: the image needs no curl.
  PG_IMAGE="${SINGULARR_TEST_PG_IMAGE:-postgres:18-alpine}"
  CURL_IMAGE="${SMOKE_CURL_IMAGE:-curlimages/curl:8.23.0@sha256:3fb7e13e5d179a845c97d78204f3f1064d1907037f26a3ebf91710571151fd93}"
  # The Meilisearch of the public compose file, the default search.
  MEILI_IMAGE="${SMOKE_MEILI_IMAGE:-getmeili/meilisearch:v1.58.0@sha256:cee0d2e31191594ff8e1651eb144aabd95b389a0bc3532327ecfb9ed91dffe7e}"
  ID="singularr-smoke-${SINGULARR_CHECK_PREFIX:-}$$-$(head -c 3 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  PASS="$(head -c 18 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  MEILI_KEY="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  # The portal role's password: the full process creates the role with it (requests::role).
  FACE_PASS="$(head -c 18 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  APP="$ID-app"
  FACE="$ID-face"
  # With SMOKE_LEPTOS=1, a second, short container of the image without the Leptos flag, on a
  # database and a data volume of its own.
  OFF="$ID-off"
  OFF_DATA="$ID-off-data"
  # The data folder: a named volume made for this run, empty, mounted at /data as the compose
  # files mount theirs. Docker gives a new volume the owner of the image's /data (uid 10001).
  DATA="$ID-data"
  # The owner's own installation: no proxy, password sign-in.
  OWN="$ID-own"
  RECOVERY="$ID-recovery"
  cleanup() {
    docker rm -f "$RECOVERY-curl" "$RECOVERY" "$ID-curl" "$ID-face-curl" "$ID-own-curl" "$OFF-curl" "$APP" "$FACE" "$OWN" "$OFF" "$ID-pg" "$ID-meili" >/dev/null 2>&1 || true
    docker network rm "$RECOVERY" >/dev/null 2>&1 || true
    docker network rm "$ID" >/dev/null 2>&1 || true
    docker volume rm "$RECOVERY-data" "$DATA" "$OWN-data" "$OFF_DATA" >/dev/null 2>&1 || true
    # The backups volume of the image's backup checks, when they began: a run stopped between
    # its making and its removal leaves no dump behind.
    if [ -n "${BACKUPS:-}" ]; then
      docker volume rm "$BACKUPS" >/dev/null 2>&1 || true
    fi
  }
  # A curl beside a container, in its network: `docker exec <name> curl ...` reaches its 127.0.0.1.
  curl_beside() { # name of the curl container, the container whose network it shares
    local said
    if ! said="$(docker run -d --name "$1" --network "container:$2" --entrypoint sleep \
      "$CURL_IMAGE" 1800 2>&1)"; then
      echo "the curl container $1 did not start: $said" >&2
      exit 2
    fi
  }
  trap cleanup EXIT
  docker network create "$ID" >/dev/null
  # `timeout` inside the container is the backstop: it ends the server after 30 minutes. The
  # server logs every DDL statement: the portal role's password must not be in one.
  docker run -d --name "$ID-pg" --network "$ID" --tmpfs /var/lib/postgresql \
    -e POSTGRES_USER=singularr -e POSTGRES_PASSWORD="$PASS" -e POSTGRES_DB=singularr \
    "$PG_IMAGE" timeout 1800 docker-entrypoint.sh postgres -c log_statement=ddl >/dev/null
  ready=0
  for _ in $(seq 1 120); do
    # The entrypoint starts a temporary server first; ask over TCP, which only the real one serves.
    if docker exec "$ID-pg" pg_isready -h 127.0.0.1 -U singularr -q 2>/dev/null; then ready=1; break; fi
    sleep 0.5
  done
  [ "$ready" = 1 ] || { echo "PostgreSQL did not come up in its container" >&2; exit 2; }
  docker run -d --name "$ID-meili" --network "$ID" --tmpfs /meili_data \
    -e MEILI_MASTER_KEY="$MEILI_KEY" -e MEILI_ENV=production -e MEILI_NO_ANALYTICS=true \
    "$MEILI_IMAGE" >/dev/null
  ready=0
  for _ in $(seq 1 120); do
    if docker exec "$ID-meili" curl -fsS -o /dev/null http://127.0.0.1:7700/health 2>/dev/null; then ready=1; break; fi
    sleep 0.5
  done
  [ "$ready" = 1 ] || { echo "Meilisearch did not come up in its container" >&2; exit 2; }
  # The image's health check runs every 2 s here. Docker then reports the state within the smoke
  # run. The container runs as the compose files run it: a read-only root, a 64 MB tmpfs at /tmp
  # and the data volume at /data.
  docker volume create "$DATA" >/dev/null
  # SMOKE_LEPTOS=1: the Leptos interface's flag on (SINGULARR_LEPTOS_SHELL), so every check below
  # runs beside it, and its own checks run too.
  LEPTOS_ENV=()
  if [ "${SMOKE_LEPTOS:-}" = 1 ]; then LEPTOS_ENV=(-e SINGULARR_LEPTOS_SHELL=on); fi
  docker run -d --name "$APP" --network "$ID" --health-interval=2s "${LEPTOS_ENV[@]}" \
    --read-only --tmpfs /tmp:size=64m -v "$DATA:/data" \
    -e DATABASE_URL="postgres://singularr:$PASS@$ID-pg:5432/singularr" \
    -e SINGULARR_REQUESTS_DB_PASSWORD="$FACE_PASS" \
    -e SINGULARR_REQUESTS_PUBLIC_URL=https://requests.example.org \
    -e SINGULARR_OWNER_EMAILS=owner@example.com -e SINGULARR_TRUSTED_PROXY_IPS=127.0.0.1 \
    -e SINGULARR_EDGE_TOKEN="$TOKEN" -e SINGULARR_SYNC_ENABLED=false -e RUST_LOG=info \
    -e RADARR_URL=http://127.0.0.1:9 -e SONARR_URL=http://127.0.0.1:9 \
    -e SINGULARR_SEARCH_URL="http://$ID-meili:7700" -e SINGULARR_SEARCH_KEY="$MEILI_KEY" \
    "$SMOKE_IMAGE" >/dev/null
  curl_beside "$ID-curl" "$APP"
  EXEC=(docker exec "$ID-curl")
  BASE="http://127.0.0.1:3000"
  alive() { [ "$(docker inspect -f '{{.State.Running}}' "$APP" 2>/dev/null)" = true ]; }
  save_log() { docker logs "$APP" >"$LOG" 2>&1 || true; }
else
  BIN="$ROOT/target/release/singularrd"
  PORT="${SMOKE_PORT:-37300}"
  BASE="http://127.0.0.1:$PORT"
  : "${DATABASE_URL:?set DATABASE_URL to a throwaway database, or SMOKE_IMAGE to an image}"
  [ -x "$BIN" ] || { echo "no $BIN: run cargo build --release -p singularr first" >&2; exit 2; }
  cd "$ROOT/target/release"
  env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$DATABASE_URL" \
    SINGULARR_LISTEN="127.0.0.1:$PORT" SINGULARR_WEB_DIR="$ROOT/web" SINGULARR_LEPTOS_SITE="$ROOT/target/site" \
    SINGULARR_POLICY="$ROOT/rules/policy.toml" SINGULARR_OWNER_EMAILS=owner@example.com \
    RADARR_URL=http://127.0.0.1:9 SONARR_URL=http://127.0.0.1:9 \
    SINGULARR_TRUSTED_PROXY_IPS=127.0.0.1 SINGULARR_EDGE_TOKEN="$TOKEN" SINGULARR_SYNC_ENABLED=false RUST_LOG=info \
    "$BIN" > "$LOG" 2>&1 &
  PID=$!
  trap 'kill "$PID" 2>/dev/null || true' EXIT
  alive() { kill -0 "$PID" 2>/dev/null; }
  save_log() { :; }
fi

# curl where the server is: here, or beside the app container in its network.
req() { "${EXEC[@]}" curl "$@"; }

up=0
for _ in $(seq 1 60); do
  if req -fsS -o /dev/null "$BASE/healthz" 2>/dev/null; then up=1; break; fi
  alive || break
  sleep 0.5
done
if [ "$up" != 1 ]; then
  save_log
  echo "the server did not come up; its log:" >&2
  cat "$LOG" >&2
  exit 1
fi

fail=0
# The owner's session as the edge would send it.
OWNER=(-H "x-edge-token: $TOKEN" -H "x-auth-request-email: owner@example.com")
check() { # name, expected status, needle or "", curl args...
  local name="$1" want="$2" needle="$3"; shift 3
  local body status
  body="$(req -sS -o - -w '\n%{http_code}' "$@" || true)"
  status="${body##*$'\n'}"
  body="${body%$'\n'*}"
  if [ "$status" != "$want" ]; then
    echo "FAIL  $name: status $status, wanted $want"; fail=1; return
  fi
  if [ -n "$needle" ] && ! grep -qF -- "$needle" <<<"$body"; then
    echo "FAIL  $name: the answer does not contain: $needle"; fail=1; return
  fi
  echo "ok    $name"
}

check "healthz" 200 "ok" "$BASE/healthz"
# The server answers before Singularr Requests has started, and says that it is not ready yet.
for _ in $(seq 1 20); do
  if req -fsS -o /dev/null "$BASE/readyz" 2>/dev/null; then break; fi
  sleep 0.5
done
check "readyz" 200 "ready" "$BASE/readyz"
check "metrics, engine gauge" 200 "singularr_engine_up" "$BASE/metrics"
check "metrics, http requests" 200 "axum_http_requests_total" "$BASE/metrics"
check "missing API route" 404 "" "${OWNER[@]}" "$BASE/api/v1/smoke-missing-route"
check "metrics, fallback route" 200 'endpoint="unmatched"' "$BASE/metrics"
check "api health, no sign-in" 200 '"database":true' "$BASE/api/v1/health"
check "api titles, no sign-in" 401 "singularr.unauthorized" "$BASE/api/v1/titles"
check "identity header without the edge token" 401 "" -H "x-auth-request-email: owner@example.com" "$BASE/api/v1/whoami"
check "api whoami, owner" 200 '"kind":"owner"' "${OWNER[@]}" "$BASE/api/v1/whoami"
if [ -n "${SMOKE_IMAGE:-}" ]; then
  check "new workspace opens at management choice" 200 '"step":"path"' "${OWNER[@]}" "$BASE/api/v1/setup"
  check "owner saves first-run progress" 200 '"step":"server"' "${OWNER[@]}" -X PATCH -H "Content-Type: application/json" \
    -d '{"from":"path","step":"server"}' "$BASE/api/v1/setup"
  check "owner resumes the saved step" 200 '"step":"server"' "${OWNER[@]}" "$BASE/api/v1/setup"
fi
check "setup progress requires sign-in" 401 "" "$BASE/api/v1/setup"
check "api overview" 200 '"sync_enabled":false' "${OWNER[@]}" "$BASE/api/v1/overview"
check "api openapi" 200 '"openapi":"3.1' "${OWNER[@]}" "$BASE/api/v1/openapi.json"
check "api openapi, title facts" 200 '"fanart_url"' "${OWNER[@]}" "$BASE/api/v1/openapi.json"
check "api titles, movies only" 200 '"total":0' "${OWNER[@]}" "$BASE/api/v1/titles?kind=movie"
# Radarr and Sonarr are listed without keys: two integrations, a library each, none asked.
check "api libraries" 200 '"total":2' "${OWNER[@]}" "$BASE/api/v1/libraries"
check "api integrations" 200 '"type":"radarr"' "${OWNER[@]}" "$BASE/api/v1/integrations"
check "Plex connector discovery" 200 '"type":"plex"' "${OWNER[@]}" "$BASE/api/v1/integrations"
check "Jellyfin connector discovery" 200 '"type":"jellyfin"' "${OWNER[@]}" "$BASE/api/v1/integrations"
check "Emby connector discovery" 200 '"type":"emby"' "${OWNER[@]}" "$BASE/api/v1/integrations"
check "api integrations, no sign-in" 401 "" "$BASE/api/v1/integrations"
# No Plex integration: nothing is playing and the server's music is empty, both answered.
check "api server sessions, no Plex" 200 '"configured":false' "${OWNER[@]}" "$BASE/api/v1/server/sessions"
check "api music from the server" 200 '"albums":[]' "${OWNER[@]}" "$BASE/api/v1/music"
check "api search needs words" 400 "" "${OWNER[@]}" "$BASE/api/v1/search?q="
# The guide catalog before its first pass. The sync is off: nothing is asked and nothing is held.
check "api guides, nothing fetched" 200 '"download":false' "${OWNER[@]}" "$BASE/api/v1/guides"
check "api guides, an empty table" 200 '"total":0' "${OWNER[@]}" "$BASE/api/v1/guides/items?app=radarr&kind=custom_format"
check "api guides, no sign-in" 401 "" "$BASE/api/v1/guides"
check "api reference page" 200 "Singularr API reference" "$BASE/api/docs"
check "api parse" 200 '"quality":"Bluray-1080p"' "${OWNER[@]}" -H "content-type: application/json" \
  -d '{"name":"Movie.2004.1080p.BluRay.x265-QxR"}' "$BASE/api/v1/releases/parse"
check "event stream" 200 "event: connected" "${OWNER[@]}" --max-time 2 "$BASE/api/v1/events/stream"

# The media tools and the data folder (image mode): the doctor finds ffmpeg and ffprobe at
# /usr/local/bin and writes to the volume at /data on the read-only root. Its other checks fail
# here (no engine answers). Only these lines count.
if [ -n "${SMOKE_IMAGE:-}" ]; then
  doctor_out="$(docker exec "$APP" /app/singularrd doctor 2>&1 || true)"
  for what in ffmpeg ffprobe "Data folder" "Scratch folder"; do
    line="$(grep -E "^OK +$what: " <<<"$doctor_out" || true)"
    if [ -n "$line" ]; then
      echo "ok    doctor, $what: ${line#*: }"
    else
      echo "FAIL  doctor, $what: $(grep -E "^[A-Z]+ +$what: " <<<"$doctor_out" || echo "no line")"; fail=1
    fi
  done
  # The request site this process serves: the doctor says where, lists the proxies it believes
  # (the workspace's, since the site has none of its own here) and signs in as the site does.
  for said in "Request site: Served by this process on 0.0.0.0:3001 for https://requests.example.org" \
      "Request site proxies: 127.0.0.1" \
      "Request site: Its database login reads its views and makes its inserts, and no more"; do
    if grep -qE "^OK +${said//./\\.}" <<<"$doctor_out"; then
      echo "ok    doctor, $said"
    else
      echo "FAIL  doctor, no line: $said; it said: $(grep -E "^[A-Z]+ +Request site" <<<"$doctor_out" || echo "nothing of the request site")"; fail=1
    fi
  done
  # What the process wrote is in the volume: another container that mounts it read-only finds
  # the scratch folder, owned by uid 10001.
  owner="$(docker run --rm -v "$DATA:/data:ro" --entrypoint sh "$CURL_IMAGE" \
    -c 'stat -c %u /data/scratch' 2>&1 || true)"
  if [ "$owner" = 10001 ]; then
    echo "ok    the data volume holds the scratch folder, owned by uid 10001"
  else
    echo "FAIL  the data volume's scratch folder: ${owner:-not found}"; fail=1
  fi
fi

# The interface: the web client's static files at clean addresses, for anyone. They hold no
# data: the API behind them asks for the sign-in.
check "client home" 200 "js/core.js" "$BASE/"
for page in discover movies shows music requests activity calendar rules lab journal settings setup title person collection; do
  check "client page $page" 200 "js/pages/$page.js" "$BASE/$page"
done
check "client page file moves to its clean address" 308 "" "$BASE/movies.html?sort=year"
check "client script" 200 "window.MQ" "$BASE/js/core.js"
check "client script of the Guides tab" 200 "MQ.guides" "$BASE/js/guides.js"
check "client stylesheet" 200 "@layer" "$BASE/css/singularr.css"
check "client keeps its tools to itself" 404 "" "$BASE/tools/build_data.py"
check "client stays inside its folder" 404 "" --path-as-is "$BASE/../rules/policy.toml"
check "old title address moves" 302 "" "$BASE/movies/424242"
check "old lab address moves" 302 "" "$BASE/rules/lab?name=x"
check "summary" 200 '"requests_pending"' "${OWNER[@]}" "$BASE/api/v1/summary"
check "unknown page" 404 "js/pages/notfound.js" "$BASE/no-such-page"

# A made-up name gets the missing page even when the package route is on.
# Check only files from this build, with the same names the browser would use.
leptos_files_off() {
  local file
  if [ -z "$1" ]; then
    echo "skip  no Leptos package files in this build"
    return
  fi
  while IFS= read -r file; do
    [ -n "$file" ] || continue
    check "no leptos file without its flag, $file" 404 "js/pages/notfound.js" "$BASE$file"
  done <<<"$1"
}

# The Leptos interface (image mode, SMOKE_LEPTOS=1): /shell rendered on the server with a nonce of
# its own in its policy, and the build's files under /pkg. The web client's checks above ran beside
# it. With SMOKE_BROWSER_IMAGE (the fleet's playwright-runner image), a browser in the app's
# network loads /shell until it hydrates, and three of the web client's pages
# (tools/smoke_leptos.py). Then the flag's default: a second, short container of the same image
# without the flag, where /shell and /pkg are the web client's: nothing there. Without
# SMOKE_LEPTOS the app container itself has no flag, and the checks run against its own installed files.
if [ -n "${SMOKE_IMAGE:-}" ] && [ "${SMOKE_LEPTOS:-}" = 1 ]; then
  check "leptos shell" 200 'data-hydrated="false"' "$BASE/shell"
  shell="$(req -sS -D - "$BASE/shell" | tr -d '\r' || true)"
  nonce="$(sed -n "s/^content-security-policy: .*'nonce-\([0-9a-f]*\)'.*/\1/p" <<<"$shell" | head -n 1)"
  if [ -n "$nonce" ] && grep -qF "nonce=\"$nonce\"" <<<"$shell"; then
    echo "ok    leptos shell, its scripts run by the nonce of its policy"
  else
    echo "FAIL  leptos shell, no nonce shared by its policy and its scripts"; fail=1
  fi
  if grep -qi '^cache-control: no-store' <<<"$shell"; then
    echo "ok    leptos shell, kept by no cache"
  else
    echo "FAIL  leptos shell, a cache may keep it"; fail=1
  fi
  built="$(grep -oE '/pkg/singularr\.[A-Za-z0-9_-]+\.(js|wasm|css)' <<<"$shell" | sort -u || true)"
  for kind in js wasm css; do
    file="$(grep -E "\.$kind\$" <<<"$built" | head -n 1 || true)"
    if [ -n "$file" ]; then
      check "leptos build file, $kind" 200 "" "$BASE$file"
    else
      echo "FAIL  leptos shell, names no $kind file of the build"; fail=1
    fi
  done
  if [ -n "${SMOKE_BROWSER_IMAGE:-}" ]; then
    if docker run --rm -i --network "container:$APP" -e SMOKE_TOKEN="$TOKEN" \
        --entrypoint python "$SMOKE_BROWSER_IMAGE" - "$BASE" \
        < "$ROOT/tools/smoke_leptos.py" > "$ROOT/target/smoke-leptos.log" 2>&1; then
      cat "$ROOT/target/smoke-leptos.log"
    else
      cat "$ROOT/target/smoke-leptos.log"
      echo "FAIL  the Leptos interface in a browser (tools/smoke_leptos.py)"; fail=1
    fi
  fi
  # The flag's default: the same image without SINGULARR_LEPTOS_SHELL, on a database of its own.
  docker volume create "$OFF_DATA" >/dev/null
  if docker exec "$ID-pg" psql -q -U singularr -d singularr -c "CREATE DATABASE leptos_off" >/dev/null; then
    docker run -d --name "$OFF" --network "$ID" --read-only --tmpfs /tmp:size=64m -v "$OFF_DATA:/data" \
      -e DATABASE_URL="postgres://singularr:$PASS@$ID-pg:5432/leptos_off" \
      -e SINGULARR_OWNER_EMAILS=owner@example.com -e SINGULARR_TRUSTED_PROXY_IPS=127.0.0.1 \
      -e SINGULARR_EDGE_TOKEN="$TOKEN" -e SINGULARR_SYNC_ENABLED=false -e RUST_LOG=info \
      -e RADARR_URL=http://127.0.0.1:9 -e SONARR_URL=http://127.0.0.1:9 \
      "$SMOKE_IMAGE" >/dev/null
    curl_beside "$OFF-curl" "$OFF"
    off_up=0
    for _ in $(seq 1 120); do
      if docker exec "$OFF-curl" curl -fsS -o /dev/null http://127.0.0.1:3000/healthz 2>/dev/null; then off_up=1; break; fi
      [ "$(docker inspect -f '{{.State.Running}}' "$OFF" 2>/dev/null)" = true ] || break
      sleep 0.5
    done
    if [ "$off_up" = 1 ]; then
      # check() asks through EXEC: this container's curl for the shell and its files, then the app's again.
      ON_EXEC=("${EXEC[@]}")
      EXEC=(docker exec "$OFF-curl")
      check "no leptos shell without its flag (a second container)" 404 "js/pages/notfound.js" "$BASE/shell"
      leptos_files_off "$built"
      EXEC=("${ON_EXEC[@]}")
    else
      echo "FAIL  the image without the Leptos flag did not come up; its log:"
      docker logs "$OFF" 2>&1 | tail -20
      fail=1
    fi
    docker rm -f "$OFF-curl" "$OFF" >/dev/null 2>&1 || true
  else
    echo "FAIL  the database of the container without the Leptos flag was not made"; fail=1
  fi
else
  check "no leptos shell without its flag" 404 "js/pages/notfound.js" "$BASE/shell"
  # No enabled shell to list its files. Read the names from the installed
  # package in an image, or the local build beside the test binary.
  if [ -n "${SMOKE_IMAGE:-}" ]; then
    if ! built="$(docker exec "$APP" sh -c '
      for file in /app/site/pkg/singularr.*; do
        [ -f "$file" ] || continue
        printf "/pkg/%s\n" "${file##*/}"
      done')"; then
      echo "FAIL  could not list the image's Leptos files"; fail=1
    fi
  else
    built="$(for file in "$ROOT"/target/site/pkg/singularr.*; do
      [ -f "$file" ] || continue
      printf '/pkg/%s\n' "${file##*/}"
    done)"
  fi
  leptos_files_off "$built"
fi

# The health check: `singularrd health` asks /readyz at the listen address. It says ready. It
# fails where nothing listens. A proxy in its environment does not carry the call. With an image,
# Docker runs it and reports the container healthy.
health_of() { # container: Docker's health status, or nothing
  docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{end}}' "$1" 2>/dev/null || true
}
wait_healthy() { # container: wait up to 60 s for Docker to report it healthy
  local status=""
  for _ in $(seq 1 60); do
    status="$(health_of "$1")"
    [ "$status" = healthy ] && break
    sleep 1
  done
  printf '%s' "$status"
}
# The proxy is an address where nothing listens: a call it carried would fail.
PROXY_ENV=(HTTP_PROXY=http://127.0.0.1:9 http_proxy=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9)
if [ -n "${SMOKE_IMAGE:-}" ]; then
  health_run=(docker exec "$APP" /app/singularrd health)
  proxied_run=(docker exec "${PROXY_ENV[@]/#/--env=}" "$APP" /app/singularrd health)
  nowhere_run=(docker exec -e SINGULARR_LISTEN=127.0.0.1:9 "$APP" /app/singularrd health)
else
  health_run=(env SINGULARR_LISTEN="127.0.0.1:$PORT" "$BIN" health)
  proxied_run=(env "${PROXY_ENV[@]}" SINGULARR_LISTEN="127.0.0.1:$PORT" "$BIN" health)
  nowhere_run=(env SINGULARR_LISTEN=127.0.0.1:9 "$BIN" health)
fi
if said="$("${health_run[@]}" 2>&1)" && [ "$said" = ready ]; then
  echo "ok    singularrd health"
else
  echo "FAIL  singularrd health: $said"; fail=1
fi
if said="$("${proxied_run[@]}" 2>&1)" && [ "$said" = ready ]; then
  echo "ok    singularrd health with a proxy in its environment"
else
  echo "FAIL  singularrd health with a proxy in its environment: $said"; fail=1
fi
if "${nowhere_run[@]}" >/dev/null 2>&1; then
  echo "FAIL  singularrd health passed with nothing listening"; fail=1
else
  echo "ok    singularrd health fails with nothing listening"
fi
if [ -n "${SMOKE_IMAGE:-}" ]; then
  state="$(wait_healthy "$APP")"
  if [ "$state" = healthy ]; then
    echo "ok    Docker reports the container healthy"
  else
    echo "FAIL  Docker reports the container's health as ${state:-none}"; fail=1
  fi
fi

# Search (image mode): Meilisearch answers once the first index pass has written it, a few seconds
# after the start. Stopped, the next search falls back to the built-in one. The status then
# reports provider postgresql, state warn.
if [ -n "${SMOKE_IMAGE:-}" ]; then
  search_status() { req -sS "${OWNER[@]}" "$BASE/api/v1/search/status" 2>/dev/null || true; }
  is_status() { # status text, provider, state
    grep -qF "\"provider\":\"$2\"" <<<"$1" && grep -qF "\"state\":\"$3\"" <<<"$1"
  }
  st=""
  for _ in $(seq 1 60); do
    st="$(search_status)"
    is_status "$st" meilisearch ok && break
    sleep 1
  done
  if is_status "$st" meilisearch ok; then
    echo "ok    search status with Meilisearch: meilisearch, ok"
  else
    echo "FAIL  search status with Meilisearch: $st"; fail=1
  fi
  docker stop "$ID-meili" >/dev/null
  check "a search with Meilisearch stopped" 200 '"query":"matrix"' "${OWNER[@]}" "$BASE/api/v1/search?q=matrix&kind=album"
  st="$(search_status)"
  if is_status "$st" postgresql warn; then
    echo "ok    search status with Meilisearch stopped: postgresql, warn"
  else
    echo "FAIL  search status with Meilisearch stopped: $st"; fail=1
  fi
fi

# The owner's built-in sign-in (image mode): the same image with no proxy configured, on a
# database of its own. The first owner makes the account with the setup code the start printed;
# the pages ask for the sign-in; the owner signs in again, signs out (a copy of the cookie is
# refused at once), and recovers with the reset code of `singularrd reset-password`, which ends
# every session. The proxy installation above is answered as before.
if [ -n "${SMOKE_IMAGE:-}" ]; then
  OWN_PASS="smoke-password-$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  OWN_NEW="smoke-password-$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  docker exec "$ID-pg" psql -qU singularr -d singularr -c "CREATE DATABASE singularr_own" >/dev/null
  docker volume create "$OWN-data" >/dev/null
  docker run -d --name "$OWN" --network "$ID" --read-only --tmpfs /tmp:size=64m -v "$OWN-data:/data" \
    -e DATABASE_URL="postgres://singularr:$PASS@$ID-pg:5432/singularr_own" \
    -e SINGULARR_SYNC_ENABLED=false -e RUST_LOG=info "$SMOKE_IMAGE" >/dev/null
  curl_beside "$ID-own-curl" "$OWN"
  own() { docker exec "$ID-own-curl" curl "$@"; }
  O="http://127.0.0.1:3000"
  own_up=0
  for _ in $(seq 1 60); do
    if own -fsS -o /dev/null "$O/healthz" 2>/dev/null; then own_up=1; break; fi
    [ "$(docker inspect -f '{{.State.Running}}' "$OWN" 2>/dev/null)" = true ] || break
    sleep 0.5
  done
  own_check() { # name, expected status, needle or "", curl args...
    local name="$1" want="$2" needle="$3"; shift 3
    local body status
    body="$(own -sS -o - -w '\n%{http_code}' "$@" || true)"
    status="${body##*$'\n'}"
    body="${body%$'\n'*}"
    if [ "$status" != "$want" ]; then
      echo "FAIL  sign-in $name: status $status, wanted $want"; fail=1; return
    fi
    if [ -n "$needle" ] && ! grep -qF -- "$needle" <<<"$body"; then
      echo "FAIL  sign-in $name: the answer does not contain: $needle"; fail=1; return
    fi
    echo "ok    sign-in $name"
  }
  # A browser: a cookie jar in the curl container, the CSRF cookie from the sign-in page.
  jar_open() { # jar
    own -sS -o /dev/null -c "/tmp/$1" -b "/tmp/$1" "$O/api/v1/signin"
  }
  jar_cookie() { # jar, cookie name: its value
    docker exec "$ID-own-curl" sh -c "awk -v n='$2' '\$6 == n { print \$7 }' /tmp/$1" | tail -1
  }
  as() { # jar: the jar's cookies and its CSRF token on a request
    printf '%s\n' -c "/tmp/$1" -b "/tmp/$1" -H "x-csrf-token: $(jar_cookie "$1" singularr_csrf)"
  }
  if [ "$own_up" != 1 ]; then
    echo "FAIL  the owner's installation did not come up; its log:"; docker logs "$OWN" 2>&1 | tail -20; fail=1
  else
    code="$(docker logs "$OWN" 2>&1 | sed -n 's/^ *Setup code: \([0-9A-Z-]*\).*/\1/p' | tail -1)"
    if [ -n "$code" ]; then echo "ok    sign-in: the start printed a setup code"; else echo "FAIL  sign-in: no setup code at the start"; fail=1; fi
    own_check "page without a session goes to the sign-in" 303 "" "$O/movies"
    own_check "sign-in page for anyone" 200 "js/pages/signin.js" "$O/signin"
    own_check "the sign-in page offers the setup" 200 '"setup":true' "$O/api/v1/signin"
    own_check "api without a session" 401 "" "$O/api/v1/whoami"
    jar_open first
    mapfile -t A < <(as first)
    own_check "a setup code that is not the printed one" 401 "Wrong setup code." "${A[@]}" -H "content-type: application/json" \
      -d "{\"code\":\"0000-0000-0000-0000\",\"email\":\"owner@example.com\",\"password\":\"$OWN_PASS\"}" "$O/api/v1/signin/setup"
    own_check "a write without the CSRF token" 403 "singularr.csrf" -c /tmp/first -b /tmp/first -H "content-type: application/json" \
      -d "{\"code\":\"$code\",\"email\":\"owner@example.com\",\"password\":\"$OWN_PASS\"}" "$O/api/v1/signin/setup"
    own_check "first owner: the account with the setup code" 200 '"signedIn":true' "${A[@]}" -H "content-type: application/json" \
      -d "{\"code\":\"$code\",\"email\":\"owner@example.com\",\"password\":\"$OWN_PASS\"}" "$O/api/v1/signin/setup"
    mapfile -t A < <(as first)
    own_check "first owner: signed in" 200 '"kind":"owner"' "${A[@]}" "$O/api/v1/whoami"
    own_check "first owner: the pages open" 200 "js/pages/movies.js" "${A[@]}" "$O/movies"
    own_check "the setup code works once" 409 "" "${A[@]}" -H "content-type: application/json" \
      -d "{\"code\":\"$code\",\"email\":\"other@example.com\",\"password\":\"$OWN_PASS\"}" "$O/api/v1/signin/setup"
    jar_open second
    mapfile -t B < <(as second)
    own_check "returning owner: a wrong password" 401 "Wrong email, password or code." "${B[@]}" -H "content-type: application/json" \
      -d '{"email":"owner@example.com","password":"not the password at all"}' "$O/api/v1/signin"
    own_check "returning owner: signed in" 200 '"signedIn":true' "${B[@]}" -H "content-type: application/json" \
      -d "{\"email\":\"owner@example.com\",\"password\":\"$OWN_PASS\"}" "$O/api/v1/signin"
    mapfile -t B < <(as second)
    own_check "returning owner: the sessions" 200 '"current":true' "${B[@]}" "$O/api/v1/account/sessions"
    session="$(jar_cookie second singularr_session)"
    own_check "sign-out" 200 '"signedIn":false' "${B[@]}" -X POST "$O/api/v1/signout"
    own_check "sign-out: a copy of the cookie is refused" 401 "" -H "cookie: singularr_session=$session" "$O/api/v1/whoami"
    own_check "sign-out: the other session stays" 200 '"kind":"owner"' "${A[@]}" "$O/api/v1/whoami"
    reset_out="$(docker exec "$OWN" /app/singularrd reset-password 2>&1 || true)"
    reset="$(sed -n 's/^ *Reset code: \([0-9A-Z-]*\).*/\1/p' <<<"$reset_out" | tail -1)"
    if [ -n "$reset" ]; then echo "ok    recovery: singularrd reset-password printed a code"; else echo "FAIL  recovery: no reset code: $reset_out"; fail=1; fi
    jar_open third
    mapfile -t C < <(as third)
    own_check "recovery: a new password with the reset code" 200 '"signedIn":true' "${C[@]}" -H "content-type: application/json" \
      -d "{\"code\":\"$reset\",\"password\":\"$OWN_NEW\"}" "$O/api/v1/signin/reset"
    own_check "recovery: every other session ended" 401 "" "${A[@]}" "$O/api/v1/whoami"
    mapfile -t C < <(as third)
    own_check "recovery: this browser signed in" 200 '"kind":"owner"' "${C[@]}" "$O/api/v1/whoami"
    jar_open fourth
    mapfile -t D < <(as fourth)
    own_check "recovery: the old password is refused" 401 "" "${D[@]}" -H "content-type: application/json" \
      -d "{\"email\":\"owner@example.com\",\"password\":\"$OWN_PASS\"}" "$O/api/v1/signin"
    own_check "recovery: the new password signs in" 200 '"signedIn":true' "${D[@]}" -H "content-type: application/json" \
      -d "{\"email\":\"owner@example.com\",\"password\":\"$OWN_NEW\"}" "$O/api/v1/signin"
    # The scan proves something only on the log the setup code was read from: an empty or failed
    # read fails the check.
    own_log="$(docker logs "$OWN" 2>&1)" || own_log=""
    if [ -z "$code" ] || ! grep -qF -- "Setup code: $code" <<<"$own_log"; then
      echo "FAIL  sign-in: the owner's log was not read (no setup code line in it)"; fail=1
    elif grep -qF -- "$OWN_PASS" <<<"$own_log" || grep -qF -- "$OWN_NEW" <<<"$own_log" \
        || { [ -n "$reset" ] && grep -qF -- "$reset" <<<"$own_log"; }; then
      echo "FAIL  the owner's installation logged a password or the reset code"; fail=1
    else
      echo "ok    sign-in: no password or reset code in the log"
    fi
  fi
fi

# Singularr Requests (image mode only): served by the full process on its own port, then by the
# same image as a process of its own.
site_check() { # label, curl container, name, expected status, needle or "", curl args...
  local label="$1" box="$2" name="$3" want="$4" needle="$5"; shift 5
  local body status
  body="$(docker exec "$box" curl -sS -o - -w '\n%{http_code}' "$@" || true)"
  status="${body##*$'\n'}"
  body="${body%$'\n'*}"
  if [ "$status" != "$want" ]; then
    echo "FAIL  $label $name: status $status, wanted $want"; fail=1; return
  fi
  if [ -n "$needle" ] && ! grep -qF -- "$needle" <<<"$body"; then
    echo "FAIL  $label $name: the answer does not contain: $needle"; fail=1; return
  fi
  echo "ok    $label $name"
}
# What the site answers, and what it does not: the same list for both ways of serving it.
site_checks() { # label, curl container, the site's address there
  local label="$1" box="$2" F="$3"
  local -a c=(site_check "$label" "$box")
  "${c[@]}" "healthz" 200 "ok" "$F/healthz"
  "${c[@]}" "readyz, the views are readable" 200 "ready" "$F/readyz"
  "${c[@]}" "discover, not signed in" 303 "" "$F/"
  "${c[@]}" "sign-in page" 200 "Sign in with Plex" "$F/signin"
  "${c[@]}" "stylesheet with the tokens" 200 "--mq-accent" "$F/assets/requests.css"
  "${c[@]}" "no owner api, even as the owner" 404 "" "${OWNER[@]}" "$F/api/v1/whoami"
  "${c[@]}" "no owner Plex connection" 404 "" "${OWNER[@]}" "$F/api/v1/integrations/plex/connection"
  "${c[@]}" "no owner wizard state" 404 "" "${OWNER[@]}" "$F/api/v1/setup"
  "${c[@]}" "no owner pages" 404 "" "${OWNER[@]}" "$F/settings"
  "${c[@]}" "no metrics" 404 "" "$F/metrics"
  "${c[@]}" "no api reference" 404 "" "$F/api/docs"
  "${c[@]}" "no server functions" 404 "" -X POST "${OWNER[@]}" "$F/sfn/shell"
  # A form is read only from a signed-in viewer: without a session it goes to the sign-in,
  # 4K or not (that 4K is refused, the database test of the portal holds).
  "${c[@]}" "a form without a session goes to the sign-in" 303 "" -X POST -H "sec-fetch-site: same-origin" -d "is4k=true" "$F/movie/603/request"
}
if [ -n "${SMOKE_IMAGE:-}" ]; then
  FACE_SECRET="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  # The role the file creates (an installation may keep an older name). The full process
  # created it at its start with FACE_PASS. The face signs in with that password over the
  # network, where the server asks for SCRAM-SHA-256.
  FACE_ROLE="$(sed -n 's/.*CREATE ROLE \([a-z_]*\).*/\1/p' "$ROOT/deploy/requests-role.sql" | head -1)"
  app_log="$(docker logs "$APP" 2>&1 || true)"
  if grep -qF -- "$FACE_PASS" <<<"$app_log"; then
    echo "FAIL  the full process's log holds the portal role's password"; fail=1
  elif grep -qF "the portal role was created" <<<"$app_log"; then
    echo "ok    the full process created the portal role"
  else
    echo "FAIL  the full process did not create the portal role"; fail=1
  fi
  stored="$(docker exec "$ID-pg" psql -tAq -U singularr -d singularr \
    -c "SELECT rolpassword LIKE 'SCRAM-SHA-256\$4096:%' FROM pg_authid WHERE rolname = '$FACE_ROLE'" 2>&1 || true)"
  if [ "$stored" = t ]; then
    echo "ok    the portal role's password is a SCRAM-SHA-256 verifier"
  else
    echo "FAIL  the portal role's password is no SCRAM-SHA-256 verifier: $stored"; fail=1
  fi
  # The full process serves the site on its own port. No session secret was given: it is the
  # one derived from the installation's key. The start says where the site listens.
  site_line="Singularr Requests is listening on http://0.0.0.0:3001 for https://requests.example.org"
  if grep -qF -- "$site_line" <<<"$app_log"; then
    echo "ok    site the full process serves it: $site_line"
  else
    echo "FAIL  the full process's log has no line: $site_line"; fail=1
  fi
  site_checks site "$ID-curl" "http://127.0.0.1:3001"
  # The two ports stay apart the other way too: the workspace's port does not serve the site's
  # stylesheet, a route the site alone has.
  check "site its stylesheet is not on the workspace's port" 404 "" "$BASE/assets/requests.css"
  face_env=(-e SINGULARR_FACE=requests
    -e SINGULARR_REQUESTS_DATABASE_URL="postgres://$FACE_ROLE:$FACE_PASS@$ID-pg:5432/singularr"
    -e SINGULARR_REQUESTS_SESSION_SECRET="$FACE_SECRET"
    -e SINGULARR_REQUESTS_PUBLIC_URL=https://requests.example.org -e RUST_LOG=info)
  # With an engine key in its environment it must refuse to start.
  if timeout 60 docker run --rm --network "$ID" "${face_env[@]}" -e PLEXSEERR_API_KEY=a-key \
      "$SMOKE_IMAGE" >"$ROOT/target/smoke-face-refused.log" 2>&1; then
    echo "FAIL  the request face started with an engine key"; fail=1
  elif grep -qF "PLEXSEERR_API_KEY" "$ROOT/target/smoke-face-refused.log"; then
    echo "ok    the request face refuses an engine key"
  else
    echo "FAIL  the request face stopped without naming the engine key"; fail=1
  fi
  docker run -d --name "$FACE" --network "$ID" --health-interval=2s "${face_env[@]}" "$SMOKE_IMAGE" >/dev/null
  curl_beside "$ID-face-curl" "$FACE"
  face_up=0
  for _ in $(seq 1 60); do
    if docker exec "$ID-face-curl" curl -fsS -o /dev/null http://127.0.0.1:3000/healthz 2>/dev/null; then face_up=1; break; fi
    [ "$(docker inspect -f '{{.State.Running}}' "$FACE" 2>/dev/null)" = true ] || break
    sleep 0.5
  done
  if [ "$face_up" != 1 ]; then
    echo "FAIL  the request face did not come up; its log:"; docker logs "$FACE" 2>&1 | tail -20; fail=1
  else
    site_checks face "$ID-face-curl" "http://127.0.0.1:3000"
    face_state="$(wait_healthy "$FACE")"
    if [ "$face_state" = healthy ]; then
      echo "ok    face Docker reports the container healthy"
    else
      echo "FAIL  face Docker reports the container's health as ${face_state:-none}"; fail=1
    fi
    face_log="$(docker logs "$FACE" 2>&1 || true)"
    if grep -qF -- "$FACE_PASS" <<<"$face_log" || grep -qF -- "$FACE_SECRET" <<<"$face_log"; then
      echo "FAIL  the request face's log holds a secret"; fail=1
    else
      echo "ok    the request face's log holds no secret"
    fi
    # The most connections the portal holds, printed by its start (#250): its one pool at the
    # default. A log that could not be read is empty here and fails the check.
    face_pools="database pools: requests 5; at most 5 connections"
    if grep -qF -- "$face_pools" <<<"$face_log"; then
      echo "ok    face pool line: $face_pools"
    else
      echo "FAIL  the request face's log has no pool line: $face_pools"; fail=1
    fi
  fi
  # The database's log holds every DDL statement. The role's ALTER ROLE is there with the
  # verifier. The password is in none.
  pg_log="$(docker logs "$ID-pg" 2>&1 || true)"
  if grep -qF -- "$FACE_PASS" <<<"$pg_log"; then
    echo "FAIL  the database's log holds the portal role's password"; fail=1
  elif ! grep -qF "PASSWORD 'SCRAM-SHA-256\$" <<<"$pg_log"; then
    echo "FAIL  the database's log holds no ALTER ROLE with a verifier"; fail=1
  else
    echo "ok    the portal role's password is in no logged statement"
  fi
fi

# A stop ends the job runtime, then the process: exit 0 inside the 15 s a compose stop allows.
if [ -n "${SMOKE_IMAGE:-}" ]; then
  stop_began="$(date +%s)"
  docker stop -t 15 "$APP" >/dev/null 2>&1 || true
  stop_took=$(( $(date +%s) - stop_began ))
  stop_code="$(docker inspect -f '{{.State.ExitCode}}' "$APP" 2>/dev/null || echo none)"
  stop_log="$(docker logs "$APP" 2>&1 || true)"
  if [ "$stop_code" = 0 ] && [ "$stop_took" -lt 15 ] \
      && grep -qF "the job runtime stopped" <<<"$stop_log"; then
    echo "ok    a stop ends the job runtime, then the process (${stop_took} s)"
  else
    echo "FAIL  a stop: exit $stop_code after ${stop_took} s, the job runtime's stop logged $(grep -cF 'the job runtime stopped' <<<"$stop_log") times"; fail=1
  fi
fi

# Backups (image mode; singularr::backup). The Debian package uses 19. The private Void test target still uses 18.
# `singularrd backup` writes a backup into a new volume at /backups, as the public compose file
# mounts one; `singularrd restore` loads it into a second, empty database, and `singularrd
# restore-check` into a third, which it reads back: Verified. Each runs in a container of its own
# on the read-only root. The restore uses a new data volume with only the smoke key.
if [ -n "${SMOKE_IMAGE:-}" ]; then
  source "$ROOT/tools/smoke-recovery.sh"
  recovery_fixture
  for tool in pg_dump pg_restore; do
    said="$(docker run --rm "$SMOKE_IMAGE" "$tool" --version 2>&1 || true)"
    if grep -qE "^$tool \(PostgreSQL\) ${SMOKE_PG_CLIENT_MAJOR:-19}\." <<<"$said"; then
      echo "ok    $tool in the image: ${said#* (PostgreSQL) }"
    else
      echo "FAIL  $tool in the image: $said"; fail=1
    fi
  done
  BACKUPS="$ID-backups"
  docker volume create "$BACKUPS" >/dev/null
  for db in restored scratch; do
    docker exec "$ID-pg" psql -q -U singularr -d singularr -c "CREATE DATABASE $db" >/dev/null \
      || { echo "FAIL  the database $db was not made"; fail=1; }
  done
  in_image() { # database, then the arguments of singularrd
    local db="$1" data="$DATA"; shift
    if [ "$db" = restored ]; then data="$RECOVERY-data"; fi
    docker run --rm --network "$ID" --read-only --tmpfs /tmp:size=64m \
      -v "$data:/data" -v "$BACKUPS:/backups" \
      -e DATABASE_URL="postgres://singularr:$PASS@$ID-pg:5432/$db" \
      "$SMOKE_IMAGE" /app/singularrd "$@" 2>&1
  }
  folder=""
  if said="$(in_image singularr backup)"; then
    folder="$(sed -n 's/^Backup: //p' <<<"$said" | head -1)"
  fi
  mode="$(docker run --rm -v "$BACKUPS:/backups:ro" --entrypoint sh "$CURL_IMAGE" \
    -c "stat -c '%u %a' '${folder:-/backups/none}'" 2>&1 || true)"
  if [ -n "$folder" ] && [ "$mode" = "10001 700" ]; then
    echo "ok    singularrd backup: $folder, uid 10001, mode 0700"
    recovery_storage
  else
    echo "FAIL  singularrd backup ($mode): $said"; fail=1
  fi
  if [ -n "$folder" ] && said="$(in_image restored restore "$folder")"; then
    echo "ok    singularrd restore into an empty database"
    recovery_first_start
  else
    echo "FAIL  singularrd restore: $said"; fail=1
  fi
  if [ -n "$folder" ] && said="$(in_image singularr restore-check "$folder" \
      --database-url "postgres://singularr:$PASS@$ID-pg:5432/scratch")" \
      && grep -q '^Verified: ' <<<"$said"; then
    echo "ok    singularrd restore-check: Verified"
  else
    echo "FAIL  singularrd restore-check: $said"; fail=1
  fi
  # The log is read once, and holds this block's own statement (log_statement=ddl records the
  # CREATE DATABASE above): a log that was not read, or not the one this block wrote to, is no
  # proof that the password is absent.
  if ! pg_log="$(docker logs "$ID-pg" 2>&1)"; then
    echo "FAIL  the database's log was not read"; fail=1
  elif ! grep -qF "CREATE DATABASE restored" <<<"$pg_log"; then
    echo "FAIL  the database's log holds no statement of this block (CREATE DATABASE restored)"; fail=1
  elif grep -qF -- "$PASS" <<<"$pg_log"; then
    echo "FAIL  the database's log holds the password of the login that backed up and restored"; fail=1
  else
    echo "ok    the backup login's password is in no logged statement"
  fi
fi

# The doctor's lines on backups (image mode; singularr::backup), in a container as the public
# compose file runs one: the backups volume at /backups. Backup tools: pg_dump and pg_restore with
# their versions, as new as the database server. Backups: the folder takes a file, and the backup
# and the check above are the last ones. Only these two lines count.
if [ -n "${SMOKE_IMAGE:-}" ]; then
  backup_doctor="$(in_image singularr doctor || true)"
  for what in "Backup tools" "Backups"; do
    line="$(grep -E "^OK +$what: " <<<"$backup_doctor" || true)"
    if [ -n "$line" ]; then
      echo "ok    doctor, $what: ${line#*: }"
    else
      echo "FAIL  doctor, $what: $(grep -E -A1 "^[A-Z]+ +$what: " <<<"$backup_doctor" || echo "no line")"; fail=1
    fi
  done
  docker volume rm "$BACKUPS" >/dev/null 2>&1 || true
fi

# The startup printout must hold no secret: the token of this run is one.
save_log
if grep -qF -- "$TOKEN" "$LOG"; then
  echo "FAIL  the log contains the edge token"; fail=1
elif [ -n "${MEILI_KEY:-}" ] && grep -qF -- "$MEILI_KEY" "$LOG"; then
  echo "FAIL  the log contains the search key"; fail=1
else
  echo "ok    the log holds no secret"
fi

# The most connections the server holds, printed at the start of its owner runtime (#250): the
# default install without a Plex server, from the pools the start opened (lifecycle::pools).
app_pools="database pools: main 10, fenced 10, authority 1, runtime 16; at most 37 connections"
# With an image the server serves Singularr Requests itself: the site's pool, at its default.
if [ -n "${SMOKE_IMAGE:-}" ]; then
  app_pools="database pools: main 10, fenced 10, authority 1, runtime 16, requests 5; at most 42 connections"
fi
if grep -qF -- "$app_pools" "$LOG"; then
  echo "ok    pool line: $app_pools"
else
  echo "FAIL  the server's log has no pool line: $app_pools"; fail=1
fi

if [ "$fail" != 0 ]; then
  echo "smoke: failed; the server log:"
  tail -40 "$LOG"
  exit 1
fi
echo "smoke: every check passed"

if [ -n "${SMOKE_IMAGE:-}" ]; then
  bash "$ROOT/tools/smoke-placement.sh"
  bash "$ROOT/tools/smoke-requests.sh"
fi
