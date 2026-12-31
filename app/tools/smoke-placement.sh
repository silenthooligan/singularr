#!/usr/bin/env bash
# Run the packaged worker against disposable volumes on an isolated Docker network namespace.
set -Eeuo pipefail
trap 'echo "placement smoke failed at line $LINENO" >&2' ERR
: "${SMOKE_IMAGE:?provide the image under test}"
client_image='python:3.13-alpine@sha256:9ef1a599f863231c3d91e941389bfdc4a2d6070557243d54df1a4e57015b960e'
id="singularr-placement-test-$$-$(head -c 4 /dev/urandom | od -An -tx1 | tr -d '[:space:]')"
volumes=(library staging one ipc config)
cleanup() {
  docker rm -f "$id" "$id-reader" >/dev/null 2>&1 || true
  for volume in limited "${volumes[@]}"; do docker volume rm "$id-$volume" >/dev/null 2>&1 || true; done
}
trap cleanup EXIT
# A named tmpfs stays mounted across the worker restart while the separate reader holds it.
docker volume create --driver local --opt type=tmpfs --opt device=tmpfs \
  --opt o=size=1m,uid=12001,gid=12001,mode=0755 "$id-limited" >/dev/null
for volume in "${volumes[@]}"; do docker volume create "$id-$volume" >/dev/null; done
docker run --rm -i --network none --user 0:0 --entrypoint sh \
  -v "$id-library:/library" -v "$id-staging:/staging" -v "$id-one:/one" -v "$id-config:/config" \
  "$SMOKE_IMAGE" -ec '
    # Downloads and a library in one mount, as a hard link needs them.
    mkdir /one/library /one/downloads
    for method in copy hardlink symlink move; do printf "by %s" "$method" >"/one/downloads/$method.mkv"; done
    mkdir /library/Mounted
    printf original >/library/Film.mkv
    printf verified >/staging/output.mkv
    printf unrated >/staging/unrated.mkv
    printf extended >/staging/extended.mkv
    printf both >/staging/both.mkv
    printf anniversary >/staging/anniversary.mkv
    dd if=/dev/zero of=/staging/large.mkv bs=1048576 count=2 2>/dev/null
    cat >/config/roots.json
    chown -R 12001:12001 /library /staging /one
    chmod 0666 /library/Film.mkv /staging/output.mkv
  ' <<'ROOTS'
{"libraries":["/library","/limited","/one/library"],"staging":["/staging","/one/downloads"]}
ROOTS
docker run -d --name "$id-reader" --network none --read-only --cap-drop ALL --user 12001:12001 \
  -v "$id-limited:/limited" "$client_image" python -u -c '
import os, pathlib, time
root = pathlib.Path("/limited")
path = root / "Film.mkv"
data = bytes(384 * 1024)
path.write_bytes(data)
with path.open("rb") as reader:
    (root / "reader-ready").touch()
    for _ in range(600):
        if (root / "restarted").exists():
            assert os.fstat(reader.fileno()).st_ino != path.stat().st_ino
            assert reader.read() == data and path.read_bytes() == b"verified"
            break
        time.sleep(0.5)
    else:
        raise RuntimeError("timed out waiting for recovery")
' >/dev/null
for _ in $(seq 1 30); do
  if docker exec "$id-reader" test -e /limited/reader-ready; then break; fi
  sleep 1
done
docker exec "$id-reader" test -e /limited/reader-ready
docker run -d --name "$id" --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges --user 12001:12001 --group-add 10001 \
  -v "$id-limited:/limited" \
  -v "$id-limited:/library/Mounted:ro" \
  -e SINGULARR_PLACEMENT_CONFIG=/config/roots.json -e SINGULARR_PLACEMENT_SOCKET=/run/singularr-placement/worker.sock \
  -v "$id-ipc:/run/singularr-placement" -v "$id-library:/library" \
  -v "$id-staging:/staging:ro" -v "$id-one:/one" -v "$id-config:/config:ro" \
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
import uuid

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
def request(payload, status):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect("/ipc/worker.sock")
        s.sendall(json.dumps(payload).encode() + bytes([10]))
        reply = json.loads(s.makefile("rb").readline())
        assert reply["status"] == status, reply
        return reply

def call(operation, placement=intent, status="placed"):
    return request({"operation": operation, "placement": placement}, status).get("receipt")

if phase == "initial":
    # Exercise preflight and the independent check on dispatch. An earlier
    # preflight cannot guarantee which mount the worker will open later.
    slot = "/library/Mounted/Nested.mkv"
    reason = "Library folder is on another mount. Add that mount as a separate library root."
    check = dict(operation="checkImport", source=intent["staged"], destination=slot, bytes=8)
    assert request(check, "review")["message"] == reason
    nested = dict(intent, id="bc5d2127-30f0-4af9-b094-0aec61703994", original=slot,
                  destination=slot, expected=None)
    assert request(dict(operation="place", placement=nested), "review")["message"] == reason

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
# A new file is as open as its folder (0755 here): what reads the rest of the library reads it too.
assert path.parent.stat().st_mode & 0o777 == 0o755, oct(path.parent.stat().st_mode)
assert (restored.st_uid, restored.st_gid, restored.st_mode & 0o777) == (12001, 12001, 0o644), oct(restored.st_mode)
# Independent cuts of a single movie keep distinct Plex filenames and receipts.
for label, source, payload in [("Unrated", "unrated", b"unrated"), ("Extended", "extended", b"extended"),
                               ("Unrated Extended", "both", b"both"),
                               ("40th Anniversary", "anniversary", b"anniversary")]:
    slot = path.with_name(f"Film (2010) {{edition-{label}}}.mkv")
    placement = dict(recovery, id=str(uuid.uuid5(uuid.NAMESPACE_DNS, "editions." + source)),
                     original=str(slot), destination=str(slot), staged=f"/staging/{source}.mkv", output=digest(payload))
    receipt_for_cut = call("place" if phase == "initial" else "status", placement)
    assert call("place", placement) == call("status", placement) == receipt_for_cut
    assert receipt_for_cut["path"] == str(slot) and slot.read_bytes() == payload
    if phase == "initial":
        collision = dict(placement, id=str(uuid.uuid5(uuid.NAMESPACE_DNS, "collision." + source)),
                         staged="/staging/output.mkv", output=digest(b"verified"))
        call("place", collision, status="review")
        assert slot.read_bytes() == payload
bounded = dict(intent, id="73b4310b-d739-4e48-ad24-deef91e42cb2", original="/limited/Film.mkv",
               destination="/limited/Film.mkv", expected=digest(bytes(384 * 1024)))
assert call("place" if phase == "initial" else "status", bounded)["output"] == intent["output"]
if phase == "initial":
    large = dict(recovery, id="49e19769-94d8-425b-8293-4294ad800e91", original="/limited/large.mkv",
                 destination="/limited/large.mkv", staged="/staging/large.mkv", output=digest(bytes(2 * 1024 * 1024)))
    call("place", large, status="review")
print(json.dumps([receipt, stat.st_dev, stat.st_ino, stat.st_mtime_ns], sort_keys=True))
PY
}
first=$(check_placement initial)
docker logs "$id" 2>&1 | grep -F 'The import folder is on a different mount' \
  | grep -F '"/library"' | grep -F '"/library/Mounted"' >/dev/null || {
    echo 'placement warning missing the nested folder or its library' >&2
    exit 1
  }
docker exec "$id" sh -ec '
  test ! -e /library/.singularr-recovery/bc5d2127-30f0-4af9-b094-0aec61703994
  test ! -e /library/Mounted/Nested.mkv
  journal=/limited/.singularr-recovery/49e19769-94d8-425b-8293-4294ad800e91
  test -f "$journal/intent.json"
  test ! -e "$journal/output.tmp"
  test ! -e "$journal/ready"
  test ! -e /limited/large.mkv
  journal=/limited/.singularr-recovery/73b4310b-d739-4e48-ad24-deef91e42cb2
  test "$journal/original" -ef "$journal/original.verified"
  # Recreate the on-disk boundary after promotion and before the receipt is published.
  rm "$journal/placed"
  free_kib=$(df -Pk /limited | tail -1 | tr -s " " | cut -d " " -f 4)
  test "$free_kib" -gt 16
  test "$free_kib" -lt 384
  echo "Recovery fixture has ${free_kib} KiB free for a 384 KiB original"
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
docker exec "$id" sh -ec '
  journal=/limited/.singularr-recovery/73b4310b-d739-4e48-ad24-deef91e42cb2
  test -f "$journal/placed"
  test "$journal/original" -ef "$journal/original.verified"
  touch /limited/restarted
'
test "$(docker wait "$id-reader")" = 0
# The four import methods: what each leaves in the library and in the download folder.
docker run --rm -i --network none --read-only --cap-drop ALL --user 10001:10001 --group-add 12001 \
  -v "$id-ipc:/ipc:ro" -v "$id-one:/one:ro" "$client_image" python - <<'PY'
import hashlib
import json
import pathlib
import socket
import uuid


def request(payload, status):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect("/ipc/worker.sock")
        s.sendall(json.dumps(payload).encode() + bytes([10]))
        reply = json.loads(s.makefile("rb").readline())
        assert reply["status"] == status, reply
        return reply


def methods(source, library):
    return request(dict(operation="methods", source=source, library=library), "methods")["methods"]


assert methods("/one/downloads", "/one/library") == dict(writable=True, hardlink=True, movable=True)
# Two mounts, and the downloads read-only: neither a hard link nor a move.
assert methods("/staging", "/library") == dict(writable=True, hardlink=False, movable=False)
for method in ("copy", "hardlink", "symlink", "move"):
    source, slot = (pathlib.Path("/one", d, method + ".mkv") for d in ("downloads", "library"))
    body, before = source.read_bytes(), source.stat()
    more = {"hardlink": dict(link=True), "copy": {}}.get(method, dict(method=method))
    output = dict(bytes=len(body), sha256=hashlib.sha256(body).hexdigest())
    placement = dict(id=str(uuid.uuid5(uuid.NAMESPACE_DNS, "method." + method)), original=str(slot), destination=str(slot),
                     staged=str(source), expected=None, output=output, **more)
    receipt = request(dict(operation="place", placement=placement), "placed")["receipt"]
    assert receipt == request(dict(operation="status", placement=placement), "placed")["receipt"]
    assert receipt["output"] == output and slot.read_bytes() == body
    assert slot.is_symlink() == (method == "symlink") and source.exists() == (method != "move")
    assert (slot.stat().st_ino == before.st_ino) == (method != "copy"), method
    if method == "symlink":
        assert slot.readlink() == source
PY
# The download client removes its downloads. Only what was a link to one goes with it.
docker exec "$id" sh -ec '
  rm /one/downloads/*.mkv
  for method in copy hardlink move; do test "$(cat "/one/library/$method.mkv")" = "by $method"; done
  test -L /one/library/symlink.mkv
  test ! -e /one/library/symlink.mkv
'
echo 'PLACEMENT_SMOKE_OK packaged writer, retained original, read-only client, low-space restart with open reader, four import methods'
