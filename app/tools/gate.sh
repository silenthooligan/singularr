#!/usr/bin/env bash
# The gate: formatting, clippy over the whole workspace with warnings as errors, and every test
# (the database-backed ones against a throwaway PostgreSQL). The `check` stage of the Dockerfile runs this script on the build runner;
# tools/ci-check.sh starts that from a PC.
#
#   docker buildx build --target check --output type=cacheonly .     the gate, in the image
#   tools/gate.sh                                                     on a Linux box with cargo
#   SINGULARR_GATE_MODE=quick tools/gate.sh                           the quick check (below)
#
# Every step runs, also after one failed, and every test binary runs (`--no-fail-fast`), so a run
# names all of its failures. The gate ends with a summary (tools/gate_summary.awk): each step that
# failed, every failing test with the place and first line of its panic, compile errors and lints
# with their places, the files whose formatting differs, what changed in the OpenAPI document with
# the commands that write the new one, and last `GATE_OK in <s> s` or `GATE_FAILED in <s> s: ...`.
# The exit status is 0 only when every step passed.
#
# The quick check (SINGULARR_GATE_MODE=quick) builds what the gate builds and runs one test: fmt,
# the clippy steps, every test binary (`cargo test --no-run`), the core and the API types for
# wasm32, the interface's browser side and the guide sample's program, with the gate's flags;
# then the OpenAPI document's pin (a unit test, no database), so a changed document names its
# changes without a gate. No PostgreSQL. It ends with
# `QUICK_OK` or `QUICK_FAILED`, never with GATE_OK: it is no gate.
#
# Extra features (SINGULARR_GATE_FEATURES): clippy over every target with them on, then the
# tests again. For bridge-parity, only the tests of what the feature changes run again: the
# feature reaches the files in PARITY_FILES alone, and a step fails when another file names it.
#
# PostgreSQL: when SINGULARR_TEST_DATABASE_URL is not set and the server binaries are found
# (SINGULARR_GATE_PG_BIN, default /usr/lib/postgresql/18/bin, which the check stage installs),
# a server is started for the length of the gate: its data in SINGULARR_GATE_PG_DIR (a tmpfs
# in the check stage), bound to 127.0.0.1 only, fsync off. Over its socket in that folder no
# password is asked. Over TCP every login needs a SCRAM-SHA-256 password, as on a real server:
# the portal role's tests sign in there. It is stopped when the script ends, however it ends.
# Without either the gate fails: it never counts a database-backed test that skipped itself as
# run. It sets SINGULARR_TEST_DATABASE=required and SINGULARR_TEST_MEDIA=required, so a test that
# would skip for want of the database server or of ffmpeg and ffprobe fails instead.
set -euo pipefail
cd "$(dirname "$0")/.."

MODE="${SINGULARR_GATE_MODE:-full}"
case "$MODE" in
  full | quick) ;;
  *) echo "SINGULARR_GATE_MODE is full or quick, not $MODE" >&2; exit 2 ;;
esac

export SINGULARR_TEST_DATABASE=required
export SINGULARR_TEST_MEDIA=required

PG_BIN="${SINGULARR_GATE_PG_BIN:-/usr/lib/postgresql/18/bin}"
PG_DIR="${SINGULARR_GATE_PG_DIR:-/run/singularr-pg}"
PG_PORT="${SINGULARR_GATE_PG_PORT:-55432}"
PG_STARTED=0
FEATURES="${SINGULARR_GATE_FEATURES:-}"

# Each step's output, kept for the summary, and the list of steps.
GATE_LOGS="$(mktemp -d)"
: > "$GATE_LOGS/steps"

as_pg() { # Run a command as the postgres user when this script runs as root.
  if [ "$(id -u)" = 0 ]; then runuser -u postgres -- "$@"; else "$@"; fi
}

stop_pg() {
  if [ "$PG_STARTED" = 1 ]; then
    as_pg "$PG_BIN/pg_ctl" -D "$PG_DIR/data" -m fast -w stop >/dev/null 2>&1 || true
  fi
}
trap 'stop_pg; rm -rf "$GATE_LOGS"' EXIT

START=$(date +%s)
STEPS=0
FAILED=0
TESTS_FAILED=0
RC=0
step() { # kind (test, build, fmt or other), name, command...: runs it, prints its output and keeps it
  local kind="$1" name="$2" t0 secs
  shift 2
  STEPS=$((STEPS + 1))
  echo "== $name"
  t0=$(date +%s)
  RC=0
  "$@" 2>&1 | tee "$GATE_LOGS/$STEPS.log" || RC=$?
  secs=$(( $(date +%s) - t0 ))
  if [ "$RC" = 0 ]; then
    echo "== $name: ok in $secs s"
  else
    echo "== $name: FAILED (exit $RC) in $secs s"
    FAILED=$((FAILED + 1))
    if [ "$kind" = test ]; then TESTS_FAILED=1; fi
  fi
  printf '%s\t%s\t%s\t%s\t%s\n' "$kind" "$RC" "$secs" "$name" "$GATE_LOGS/$STEPS.log" >> "$GATE_LOGS/steps"
}

tests() { # name, cargo test arguments: every test binary runs (the gate) or is built (the quick check)
  local name="$1"
  shift
  if [ "$MODE" = quick ]; then
    step build "tests build ($name)" cargo test --locked --no-run "$@"
  else
    step test "tests ($name)" cargo test --locked --no-fail-fast "$@"
  fi
}

finish() { # the summary, then the exit status; $1 "stopped" when the step before ended the gate
  local took logs=() kind rc secs name file
  took=$(( $(date +%s) - START ))
  while IFS=$'\t' read -r kind rc secs name file; do
    if [ "$rc" != 0 ]; then logs+=("$file"); fi
  done < "$GATE_LOGS/steps"
  if ! LC_ALL=C awk -v took="$took" -v mode="$MODE" -v stopped="${1:+1}" -v root="$PWD/" \
    -f tools/gate_summary.awk "$GATE_LOGS/steps" ${logs[@]+"${logs[@]}"}; then
    # The summary is missing; the result is not.
    local word=GATE
    if [ "$MODE" = quick ]; then word=QUICK; fi
    if [ "$FAILED" = 0 ]; then
      echo "${word}_OK in $took s"
    else
      echo "${word}_FAILED in $took s: $FAILED of $STEPS steps failed"
    fi
  fi
  if [ "$FAILED" = 0 ]; then exit 0; fi
  exit 1
}

start_pg() {
  mkdir -p "$PG_DIR"
  if [ "$(id -u)" = 0 ]; then chown postgres:postgres "$PG_DIR"; fi
  as_pg "$PG_BIN/initdb" -D "$PG_DIR/data" -U singularr --auth-local=trust \
    --auth-host=scram-sha-256 -E UTF8 >"$PG_DIR/initdb.log" 2>&1 \
    || { cat "$PG_DIR/initdb.log"; return 1; }
  as_pg "$PG_BIN/pg_ctl" -D "$PG_DIR/data" -l "$PG_DIR/server.log" -w -t 60 \
    -o "-c listen_addresses=127.0.0.1 -p $PG_PORT -k $PG_DIR -c max_connections=200 -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c log_statement=ddl" \
    start >/dev/null || { cat "$PG_DIR/server.log"; return 1; }
  "$PG_BIN/postgres" --version
}

if [ "$MODE" = quick ]; then
  echo "== the quick check: everything the gate builds, nothing runs"
elif [ -n "${SINGULARR_TEST_DATABASE_URL:-}" ]; then
  echo "== the database-backed tests use the server in SINGULARR_TEST_DATABASE_URL"
elif [ -x "$PG_BIN/initdb" ]; then
  step other "PostgreSQL for the database-backed tests" start_pg
  if [ "$RC" != 0 ]; then finish stopped; fi
  PG_STARTED=1
  # The superuser over the socket: its folder as the host, each / written %2F.
  export SINGULARR_TEST_DATABASE_URL="postgres://singularr@$(printf '%s' "$PG_DIR" | sed 's#/#%2F#g'):$PG_PORT/postgres"
  # The password the database tests give the portal's role: a new one for each run. The server
  # logs every DDL statement. The check after the tests reads that log for it.
  SINGULARR_TEST_PORTAL_PASSWORD="portal-$(head -c 18 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  export SINGULARR_TEST_PORTAL_PASSWORD
  # Backups (singularr::backup): the tests run this server's pg_dump and pg_restore, and the
  # logins that back up and restore over TCP sign in with a password that is new for each run.
  # The check after the tests reads the server's log for it too.
  export SINGULARR_PG_BIN="${SINGULARR_PG_BIN:-$PG_BIN}"
  SINGULARR_TEST_BACKUP_PASSWORD="backup-$(head -c 18 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  export SINGULARR_TEST_BACKUP_PASSWORD
  # A decoy for the tools' environment (backup::tools): a service file entry no one has. Were
  # this process's variables to reach pg_dump and pg_restore, libpq would look it up and every
  # backup test would fail. Nothing else of the gate reads it (sqlx does not).
  export PGSERVICE=singularr-decoy
else
  echo "== no PostgreSQL in $PG_BIN and no SINGULARR_TEST_DATABASE_URL: the database-backed tests cannot run" >&2
  exit 1
fi

rustc --version
cargo --version
step fmt "fmt" cargo fmt --all --check
step build "clippy (ssr, workspace, all targets)" \
  cargo clippy --locked --workspace --all-targets --no-default-features --features ssr -- -D warnings
tests "ssr, workspace" --workspace --no-default-features --features ssr
# The quick check runs one test: the OpenAPI document's pin, from the test binary the step above
# built (the same packages and flags, so nothing compiles again). A changed document fails it, and
# the summary names what changed with the commands that write the new document. The step also
# fails when no test of that name ran, so a renamed or moved test cannot leave it passing on nothing.
PIN_TEST=api::routes::tests::the_openapi_document_is_the_pinned_one
openapi_pin() {
  cargo test --locked --workspace --lib --no-default-features --features ssr -- --exact "$PIN_TEST" 2>&1 \
    | tee "$GATE_LOGS/pin.out" || return 1
  if ! grep -q "^test $PIN_TEST \.\.\. ok\$" "$GATE_LOGS/pin.out"; then
    echo "no test named $PIN_TEST ran: if it has a new name or place, set PIN_TEST in tools/gate.sh to it"
    return 1
  fi
}
if [ "$MODE" = quick ]; then
  step test "the OpenAPI pin" openapi_pin
fi
# bridge-parity changes the app in these files and nowhere else. The feature's tests below are the
# tests of these files. A file that names the feature, or READS_WORKER_FLOWS (whether the build
# reads the bridge's worker flows), and is not in this list fails the step below until its tests
# join the feature's tests and it joins the list.
PARITY_FILES="server/src/api/processing_flows.rs server/src/engines/hush_flows.rs server/src/engines/mod.rs
server/src/processing/flows.rs server/tests/flows_db.rs server/tests/flows_parity.rs"
parity_footprint() {
  local f bad=0
  while IFS= read -r f; do
    case " $(printf '%s' "$PARITY_FILES" | tr '\n' ' ') " in
      *" $f "*) ;;
      *)
        echo "bridge-parity reaches $f: add the tests of what it changes there to the bridge-parity steps of tools/gate.sh, and the file to PARITY_FILES" >&2
        bad=1
        ;;
    esac
  done < <(grep -rlE --include='*.rs' 'bridge-parity|READS_WORKER_FLOWS' server/src server/tests crates | sort)
  return "$bad"
}
# The app's features beyond the public tree's (SINGULARR_GATE_FEATURES, comma separated, which a
# tree that has them sets): clippy over every target with them on, and the app's tests again. The
# steps above are the build without them, as the public tree makes it.
if [ -n "$FEATURES" ]; then
  # A feature's own module that `cargo fmt` skips because the public tree lacks its file.
  if [ -f server/src/engines/hush_flows.rs ]; then
    step fmt "fmt (bridge-parity module)" rustfmt --edition 2024 --check server/src/engines/hush_flows.rs
  fi
  step build "clippy (ssr, $FEATURES, all targets)" \
    cargo clippy --locked -p singularr --all-targets --no-default-features \
    --features "ssr,$FEATURES" -- -D warnings
  if [ "$FEATURES" = bridge-parity ]; then
    # Only the tests of what the feature changes run again with it on: the unit tests of the
    # flows modules, and the test files of the flows and of the processing controller, which read
    # the flows' parity. Every other test gives the same result with or without the feature.
    step other "bridge-parity reaches only the files of its tests" parity_footprint
    BP=(-p singularr --no-default-features --features "ssr,bridge-parity")
    BP_FILES=(--test flows_parity --test flows_db --test controller_db --test controller_runs_db)
    if [ "$MODE" = quick ]; then
      step build "tests build (ssr, bridge-parity: the flows' tests)" \
        cargo test --locked --no-run "${BP[@]}" --lib "${BP_FILES[@]}"
    else
      tests "ssr, bridge-parity: the flows modules" "${BP[@]}" --lib \
        -- engines::hush_flows processing::flows api::processing_flows
      tests "ssr, bridge-parity: the flows' test files" "${BP[@]}" "${BP_FILES[@]}"
    fi
  else
    tests "ssr, $FEATURES" -p singularr --no-default-features --features "ssr,$FEATURES"
  fi
fi
# The SDK alone, with no feature: what a connector built on it compiles against. Each connector
# alone, with its own features.
tests "singularr-sdk, no features" -p singularr-sdk
# Check that each connector's normal dependency tree stays clear of
# the application, the host's platform, the database and HTTP clients.
connector_dependencies() {
  local tree
  tree="$(cargo tree --locked -p "singularr-connector-$1" --all-features --edges normal --prefix none)" || return 1
  if grep -E '^(singularr|singularr-platform|sqlx|sqlx-core|reqwest|hyper|ureq) v' <<<"$tree"; then
    echo "The $1 connector depends on the host or a network or database client" >&2
    return 1
  fi
}
for connector in znab prowlarr tautulli processing requests metadata downloads servers managers notifications; do
  step other "$connector connector dependency check" connector_dependencies "$connector"
done
for connector in znab prowlarr tautulli processing requests metadata downloads servers managers notifications; do
  tests "singularr-connector-$connector alone" -p "singularr-connector-$connector"
done
# The platform alone, against the same server: its database tests (keys, the journal, the
# migration runner, the settings, the access book, the job runtime) build and pass without the
# app. Its test kit (`testkit`) holds what only tests call.
tests "singularr-platform" -p singularr-platform --features testkit
# The platform depends on no app: its tree, with its dev-dependencies, names no `singularr`.
no_app_in_platform() {
  local tree
  tree="$(cargo tree --locked -p singularr-platform --prefix none)" || return 1
  if grep -E '^singularr v' <<<"$tree"; then
    echo "singularr-platform depends on the app" >&2
    return 1
  fi
}
step other "singularr-platform depends on no app" no_app_in_platform
# The core is pure logic: no IO, no clock and no thread. It builds for the browser's target.
step build "singularr-core builds for wasm32-unknown-unknown" \
  cargo build --locked -p singularr-core --target wasm32-unknown-unknown
# The request and response types the server and the browser share build for the browser too.
step build "singularr-api builds for wasm32-unknown-unknown" \
  cargo build --locked -p singularr-api --target wasm32-unknown-unknown
# The step runner's rules run in Tdarr as WebAssembly, inside the plugin the image offers.
step build "singularr-runner builds for wasm32-unknown-unknown" \
  cargo build --locked -p singularr-runner --target wasm32-unknown-unknown
# The interface's browser side, as cargo leptos builds it: singularr-ui with `hydrate` alone, for
# wasm32. The WebAssembly itself and its size budget (tools/leptos_budget.sh) are the image's
# build (the Dockerfile's builder stage), not this script's: the public tree's check stage runs
# this script too and has no cargo leptos. So a change under crates/singularr-ui, to the Leptos
# pins or to the wasm-release profile is checked with the image build as well.
step build "clippy (singularr-ui, hydrate, wasm32-unknown-unknown)" \
  cargo clippy --locked -p singularr-ui --target wasm32-unknown-unknown \
  --no-default-features --features hydrate -- -D warnings
# The sample of the Guides tab is what the routes' functions give over the pinned copy of the
# guide: the reduced copy the server's tests read and the demo's record. web/data is no part of
# the check stage's tree. The demo's record is held there by its digest
# (server/tests/fixtures/guides_sample.sha1). The check workflow holds the file to that digest.
if [ "$MODE" = quick ]; then
  step build "the guide sample's program builds" \
    cargo build --locked -p singularr-core --example guide_sample
  finish
fi
step other "the guide sample is what the routes give" \
  cargo run --locked -p singularr-core --example guide_sample -- --check

# Each database-backed test creates a database of its own (log_statement=ddl logs it). None means
# they skipped themselves although a server was up: that is a failure, not a pass. A tests step
# that failed may not have run them, so then this is not judged.
reached_postgres() {
  local made platform
  made="$(grep -c 'CREATE DATABASE' "$PG_DIR/server.log" || true)"
  echo "== database-backed tests: ${made:-0} test databases created"
  if [ "${made:-0}" -eq 0 ]; then
    echo "the database-backed tests did not reach PostgreSQL" >&2
    return 1
  fi
  # The platform's own database tests reached it too.
  platform="$(grep -c 'CREATE DATABASE "platform_' "$PG_DIR/server.log" || true)"
  echo "== the platform's database tests: ${platform:-0} test databases created"
  if [ "${platform:-0}" -eq 0 ]; then
    echo "the platform's database tests did not reach PostgreSQL" >&2
    return 1
  fi
}
# The portal role's password is part of no statement (requests::role). The role's ALTER ROLE is in
# the log with the verifier, unless a tests step failed before it.
password_unlogged() {
  if grep -qF -- "$SINGULARR_TEST_PORTAL_PASSWORD" "$PG_DIR/server.log"; then
    echo "the server's log holds the portal role's password" >&2
    return 1
  fi
  if [ "$TESTS_FAILED" = 0 ] && ! grep -qF "PASSWORD 'SCRAM-SHA-256\$" "$PG_DIR/server.log"; then
    echo "the server's log holds no ALTER ROLE with a verifier: the check above saw nothing" >&2
    return 1
  fi
  # The password of the logins that back up and restore reaches pg_dump and pg_restore in
  # PGPASSWORD alone (singularr::backup): no statement holds it.
  if grep -qF -- "$SINGULARR_TEST_BACKUP_PASSWORD" "$PG_DIR/server.log"; then
    echo "the server's log holds the password of the logins that back up and restore" >&2
    return 1
  fi
  echo "== the portal role's password: in no logged statement"
  echo "== the backup logins' password: in no logged statement"
}
if [ "$PG_STARTED" = 1 ]; then
  if [ "$TESTS_FAILED" = 0 ]; then
    step other "the database-backed tests reached PostgreSQL" reached_postgres
  else
    echo "== the database-backed tests reached PostgreSQL: not judged, a tests step failed"
  fi
  step other "the portal role's password is in no logged statement" password_unlogged
fi
finish
