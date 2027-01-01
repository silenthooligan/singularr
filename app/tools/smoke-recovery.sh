#!/usr/bin/env bash
# Sourced by smoke.sh in image mode only. The disposable source has stopped.
# All records below are synthetic. The new app can reach only its database.

recovery_sql() {
  docker exec -i "$ID-pg" psql -qAtX -v ON_ERROR_STOP=1 -U singularr -d "$1"
}

recovery_fixture() {
  [ "$(docker inspect -f '{{.State.Status}}' "$APP")" = exited ] || {
    echo "FAIL  stop the smoke app before seeding recovery records"; return 1
  }
  recovery_sql singularr <<'SQL'
BEGIN;
INSERT INTO settings (scope, key, value, saved_by)
    VALUES ('instance', 'system.policySource', '"saved"', 'recovery-fixture');
INSERT INTO api_keys (name, prefix, sha256, scopes, created_by, grants)
    VALUES ('narrow', 'mq_backup01', repeat('ab', 32), ARRAY['read'],
            'user:owner@example.com', '[{"area":"processing","actions":{"tdarr":["pause"]}}]');
INSERT INTO processing_rules (name, enabled, run_on, service, flow, created_by, updated_by)
    VALUES ('Recovery audio', true, 'import', 'bridge', 'audio', 'user:o', 'user:o');
INSERT INTO request_viewer_grants (plex_account_id, display_name, allowed, generation, auto_approve)
    VALUES (55001, 'Recovery viewer', true, 0, false);
-- Use the disposable viewer and normal intake triggers. End the fixture
-- session before taking the backup.
SET LOCAL marquee.session_token = 'disposable-recovery-viewer';
INSERT INTO request_sessions (token_sha256, plex_account_id, expires_at)
    VALUES (face_token_sha256(), 55001, now() + interval '5 minutes');
INSERT INTO request_intents (kind, tmdb_id, seasons, episode_number)
    VALUES ('show', 7771, '{1,3}', NULL), ('show', 7772, '{2}', 4);
UPDATE request_intents SET state='shadow', processed_at=now()
    WHERE plex_account_id=55001 AND tmdb_id IN (7771,7772);
DELETE FROM request_sessions WHERE plex_account_id=55001;
INSERT INTO plays (server, kind, title, started_at)
    VALUES ('plex', 'movie', 'Recovery film', now() - interval '1 day');
INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, queue_path, raw)
    VALUES ('run-recovery', 'tdarr', 'run-recovery', 'singularr-convert-hevc', 'staged', now(), '/queue/a.mkv', '{}');
INSERT INTO acts (integration, kind, action, idempotency_key, request_hash, request, state, actor)
    VALUES ('radarr', 'manager', 'search', 'recovery-pending', 'fixture', '{}', 'pending', 'user:o'),
           ('radarr', 'manager', 'search', 'recovery-sending', 'fixture', '{}', 'sending', 'user:o'),
           ('radarr', 'manager', 'search', 'recovery-done', 'fixture', '{}', 'confirmed', 'user:o');
COMMIT;
SQL
}

recovery_storage() {
  docker volume create "$RECOVERY-data" >/dev/null
  docker run --rm --network none --user 0:0 -v "$DATA:/source:ro" -v "$RECOVERY-data:/fresh" \
    --entrypoint sh "$CURL_IMAGE" -ec '
      umask 077
      cp /source/connection.key /fresh/connection.key
      chown 10001:10001 /fresh /fresh/connection.key
    '
}

recovery_records() {
  local result
  result="$(recovery_sql restored <<'SQL'
SELECT
    EXISTS (SELECT 1 FROM settings WHERE scope='instance' AND key='system.policySource' AND value='"saved"')
    AND EXISTS (SELECT 1 FROM api_keys WHERE prefix='mq_backup01' AND scopes=ARRAY['read']
                AND grants='[{"area":"processing","actions":{"tdarr":["pause"]}}]'::jsonb)
    AND EXISTS (SELECT 1 FROM processing_rules WHERE name='Recovery audio' AND enabled AND flow='audio')
    AND EXISTS (SELECT 1 FROM request_viewer_grants WHERE plex_account_id=55001 AND allowed AND NOT auto_approve)
    AND EXISTS (SELECT 1 FROM request_intents WHERE plex_account_id=55001 AND kind='show' AND tmdb_id=7771
                AND seasons='{1,3}' AND episode_number IS NULL AND state='shadow')
    AND EXISTS (SELECT 1 FROM request_intents WHERE plex_account_id=55001 AND kind='show' AND tmdb_id=7772
                AND seasons='{2}' AND episode_number=4 AND state='shadow')
    AND EXISTS (SELECT 1 FROM plays WHERE server='plex' AND title='Recovery film')
    AND EXISTS (SELECT 1 FROM processing_runs WHERE id='run-recovery' AND state='staged')
    AND (SELECT count(*) FROM acts WHERE idempotency_key LIKE 'recovery-%')=3
    AND (SELECT count(*) FROM acts WHERE idempotency_key IN ('recovery-pending','recovery-sending')
         AND state='unknown' AND error_class='restored')=2
    AND EXISTS (SELECT 1 FROM acts WHERE idempotency_key='recovery-done' AND state='confirmed' AND error_class IS NULL);
SQL
)"
  [ "$result" = t ] || { echo "FAIL  recovered workspace records and action states"; return 1; }
}

recovery_first_start() {
  local expected digest shown held stale response
  recovery_records
  expected="$(recovery_sql singularr <<'SQL'
SELECT manifest->>'taken_at', dump_sha256 FROM backups
WHERE result='made' ORDER BY finished_at DESC, id DESC LIMIT 1;
SQL
)"
  IFS='|' read -r shown digest <<<"$expected"
  [ -n "$shown" ] && [ -n "$digest" ] || { echo "FAIL  missing source backup identity"; return 1; }

  docker network create --internal "$RECOVERY" >/dev/null
  docker network connect "$RECOVERY" "$ID-pg"
  docker run -d --name "$RECOVERY" --network "$RECOVERY" --health-interval=2s \
    --read-only --tmpfs /tmp:size=64m -v "$RECOVERY-data:/data" \
    -e DATABASE_URL="postgres://singularr:$PASS@$ID-pg:5432/restored" \
    -e SINGULARR_REQUESTS_DB_PASSWORD="$FACE_PASS" \
    -e SINGULARR_OWNER_EMAILS=owner@example.com -e SINGULARR_TRUSTED_PROXY_IPS=127.0.0.1 \
    -e SINGULARR_EDGE_TOKEN="$TOKEN" -e SINGULARR_SYNC_ENABLED=false \
    "$SMOKE_IMAGE" >/dev/null
  curl_beside "$RECOVERY-curl" "$RECOVERY"
  [ "$(wait_healthy "$RECOVERY")" = healthy ] || { echo "FAIL  first restored start"; return 1; }

  # The owner sees the exact backup identity. An older confirmation cannot clear it.
  local -a owner=(docker exec "$RECOVERY-curl" curl -sS --max-time 10 "${OWNER[@]}")
  held="$("${owner[@]}" -f "$BASE/api/v1/hold")"
  printf '%s' "$held" | python3 -c '
import json, sys
from datetime import datetime
h = json.load(sys.stdin)
assert h["held"] and h["backupSha256"] == sys.argv[2]
def when(value):
    return datetime.fromisoformat(value.replace("Z", "+00:00"))
assert when(h["backupTakenAt"]) == when(sys.argv[1])
' "$shown" "$digest"
  [ "$(recovery_sql restored <<<"SELECT count(*) FROM workspace_holds WHERE resumed_at IS NULL")" = 1 ] || {
    echo "FAIL  expected one recovery hold"; return 1
  }
  stale="$("${owner[@]}" -o /dev/null -w '%{http_code}' -H 'content-type: application/json' \
    -d '{"backupTakenAt":"2000-01-01T00:00:00Z"}' "$BASE/api/v1/hold/resume")"
  [ "$stale" = 409 ] || { echo "FAIL  stale recovery confirmation returned $stale"; return 1; }
  [ "$(recovery_sql restored <<<"SELECT count(*) FROM workspace_holds WHERE resumed_at IS NULL")" = 1 ] || {
    echo "FAIL  stale confirmation cleared the hold"; return 1
  }
  response="$("${owner[@]}" -f -H 'content-type: application/json' \
    -d "{\"backupTakenAt\":\"$shown\"}" "$BASE/api/v1/hold/resume")"
  printf '%s' "$response" | python3 -c 'import json, sys; assert json.load(sys.stdin)["held"] is False'
  [ "$(recovery_sql restored <<'SQL'
SELECT (SELECT count(*) FROM workspace_holds) = 1
    AND EXISTS (SELECT 1 FROM workspace_holds WHERE resumed_by='user:owner@example.com' AND resumed_at IS NOT NULL)
    AND (SELECT count(*) FROM events WHERE kind='workspace_resumed' AND actor='user:owner@example.com')=1;
SQL
)" = t ] || { echo "FAIL  expected exactly one owner resume"; return 1; }
  recovery_records
  echo "ok    restored settings, grants, rules, request scopes, history, held actions and owner resume"
}
