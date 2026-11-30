#!/usr/bin/env bash
# Run the packaged worker against four disposable volumes on an isolated Docker network namespace.
set -Eeuo pipefail
trap 'echo "placement smoke failed at line $LINENO" >&2' ERR
: "${SMOKE_IMAGE:?provide the image under test}"
client_image='python:3.13-alpine@sha256:9ef1a599f863231c3d91e941389bfdc4a2d6070557243d54df1a4e57015b960e'
id="singularr-placement-test-$$-$(head -c 4 /dev/urandom | od -An -tx1 | tr -d '[:space:]')"
volumes=(library staging ipc config)
cleanup() {
  docker rm -f "$id" >/dev/null 2>&1 || true
  for volume in "${volumes[@]}"; do docker volume rm "$id-$volume" >/dev/null 2>&1 || true; done
}
trap cleanup EXIT
for volume in "${volumes[@]}"; do docker volume create "$id-$volume" >/dev/null; done
docker run --rm -i --network none --user 0:0 --entrypoint sh \
  -v "$id-library:/library" -v "$id-staging:/staging" -v "$id-config:/config" \
  "$SMOKE_IMAGE" -ec '
    printf original >/library/Film.mkv
    printf verified >/staging/output.mkv
    dd if=/dev/zero of=/staging/large.mkv bs=1048576 count=2 2>/dev/null
    cat >/config/roots.json
    chown -R 12001:12001 /library /staging
    chmod 0666 /library/Film.mkv /staging/output.mkv
  ' <<'ROOTS'
{"libraries":["/library","/limited"],"staging":["/staging"]}
ROOTS
docker run -d --name "$id" --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges --user 12001:12001 --group-add 10001 \
  --tmpfs /limited:rw,noexec,nosuid,size=1m,uid=12001,gid=12001,mode=0755 \
  -e SINGULARR_PLACEMENT_CONFIG=/config/roots.json -e SINGULARR_PLACEMENT_SOCKET=/run/singularr-placement/worker.sock \
  -v "$id-ipc:/run/singularr-placement" -v "$id-library:/library" \
  -v "$id-staging:/staging:ro" -v "$id-config:/config:ro" \
  "$SMOKE_IMAGE" /app/singularrd placement-worker >/dev/null
for _ in $(seq 1 30); do
  if docker exec "$id" /app/singularrd placement-health >/dev/null 2>&1; then break; fi
  sleep 1
done
docker exec "$id" /app/singularrd placement-health
test "$(docker inspect --format '{{.HostConfig.NetworkMode}}' "$id")" = none
if docker exec "$id" sh -c 'echo test >/staging/readonly-check' 2>/dev/null; then
  echo 'packaged worker has writable staging' >&2
  exit 1
fi
# Give the client the same read-only library and IPC mounts as the web service.
client=(docker run --rm -i --network none --read-only --cap-drop ALL --user 10001:10001 --group-add 12001
  -v "$id-ipc:/ipc:ro" -v "$id-library:/library:ro" "$client_image" python -)
check_placement() {
  "${client[@]}" "$1" <<'PY'
import errno
import hashlib
import json
import pathlib
import socket
import sys

phase = sys.argv[1]
path = pathlib.Path("/library/Film.mkv")
assert path.read_bytes() == (b"original" if phase == "initial" else b"verified")
try:
    with path.open("ab"):
        raise AssertionError("client has library write access")
except OSError as e:
    assert e.errno == errno.EROFS, e

def digest(data):
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}

intent = {
    "id": "84988c5f-51c7-41e4-8ccf-e40b805303ee", "original": str(path),
    "destination": str(path), "staged": "/staging/output.mkv",
    "expected": digest(b"original"), "output": digest(b"verified"),
}
def call(operation, placement=intent, status="placed"):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect("/ipc/worker.sock")
        s.sendall(json.dumps({"operation": operation, "placement": placement}).encode() + bytes([10]))
        reply = json.loads(s.makefile("rb").readline())
        assert reply["status"] == status, reply
        return reply.get("receipt")

receipt = call("place" if phase == "initial" else "status")
assert call("place") == call("status") == receipt
assert receipt["path"] == str(path) and receipt["output"] == digest(b"verified")
assert path.read_bytes() == b"verified"
stat = path.stat()
assert (stat.st_uid, stat.st_gid, stat.st_mode & 0o777) == (12001, 12001, 0o666)
missing = pathlib.Path("/library/Recovered.mkv")
recovery = dict(intent, id="8b05e25f-20ff-43b2-b6a8-c68e7771fd9d",
                original=str(missing), destination=str(missing), expected=None)
assert call("place" if phase == "initial" else "status", recovery) == call("status", recovery)
assert missing.read_bytes() == b"verified"
restored = missing.stat()
assert (restored.st_uid, restored.st_gid, restored.st_mode & 0o777) == (12001, 12001, 0o640)
if phase == "initial":
    large = dict(recovery, id="49e19769-94d8-425b-8293-4294ad800e91", original="/limited/large.mkv",
                 destination="/limited/large.mkv", staged="/staging/large.mkv", output=digest(bytes(2 * 1024 * 1024)))
    call("place", large, status="review")
print(json.dumps([receipt, stat.st_dev, stat.st_ino, stat.st_mtime_ns], sort_keys=True))
PY
}
first=$(check_placement initial)
docker exec "$id" sh -ec '
  journal=/limited/.singularr-recovery/49e19769-94d8-425b-8293-4294ad800e91
  test -f "$journal/intent.json"
  test ! -e "$journal/output.tmp" && test ! -e "$journal/ready" && test ! -e /limited/large.mkv
'
docker restart "$id" >/dev/null
for _ in $(seq 1 30); do
  if docker exec "$id" /app/singularrd placement-health >/dev/null 2>&1; then break; fi
  sleep 1
done
docker exec "$id" /app/singularrd placement-health
resumed=$(check_placement restarted)
test "$first" = "$resumed"
docker exec "$id" sh -ec 'test "$(cat /library/.singularr-recovery/84988c5f-51c7-41e4-8ccf-e40b805303ee/original)" = original'
echo 'PLACEMENT_SMOKE_OK packaged writer, original retained, read-only client, restart'
