#!/usr/bin/env python3
"""Check the built controller and a stock Tdarr with disposable containers and synthetic media.

    python3 tools/test_stock_tdarr.py singularr:local

Requires Docker on Linux. No ports, host mounts or existing service credentials are used.
"""
import json
import os
import secrets
import subprocess
import sys
import time

# The official Docker Hub image and its versioned manifest, including the bundled CLI tools.
TDARR = "haveagitgat/tdarr:3.10.00@sha256:98137b694eed678f14ebc5f1d594d87ff8086df5cbc04203a15a53d95fe518b7"
PG = "postgres:18-alpine"
MOVIE = "Fixture.2001.720p.mkv"
SOURCE = f"/stock/movies/{MOVIE}"


def docker(*args, stdin=None, check=True, timeout=150):
    p = subprocess.run(["docker", *args], input=stdin, capture_output=True, text=True, timeout=timeout)
    if check and p.returncode:
        raise RuntimeError((p.stderr.strip() + " " + p.stdout.strip()).strip())
    return p.stdout.strip()


def wait(label, read, seconds=150):
    until = time.monotonic() + seconds
    last = None
    while time.monotonic() < until:
        try:
            last = read()
            if last:
                return last
        except (RuntimeError, json.JSONDecodeError) as err:
            last = str(err)
        time.sleep(2)
    raise RuntimeError(f"{label} timed out, last observation {last!r}")


def run_detail(owner, started, state):
    def finished():
        detail = owner("processing/runs/" + started["id"])["controller"]
        actual = detail["run"]["state"]
        if actual == state:
            return detail
        if actual in ("failed", "refused", "checked", "cancelled"):
            raise AssertionError(str(detail["run"]))
        return None

    return wait("Singularr native run to reach " + state, finished, 210)


def settings_setup(owner, inside, app):
    """Processing setup in Settings, in the built image with its own mounts and no flows folder:
    the roots saved in Settings are in force, hostile roots are refused at the field against the
    container's mounts, and the doctor names the setting."""
    key = "integrations.processing.queueRoots"
    roots = [{"id": "media", "path": "/stock/queue", "cache": "/stock/cache"}]

    def field():
        view = owner("settings")
        return next(f for s in view["sections"] for g in s.get("groups", []) for f in g.get("fields", [])
                    if f["key"] == key)

    def doctor():
        return docker("exec", app, "/app/singularrd", "doctor", check=False, timeout=120)

    for rows, why in [
        ([{**roots[0], "path": "/stock/../etc"}], "Row 1, Path: No empty, . or .. part in a path"),
        ([{**roots[0], "path": "stock/queue"}], "Row 1, Path: Absolute path starting with /"),
        ([{**roots[0], "path": "/stock/queue\nx"}], "Row 1, Path: No line breaks or control characters"),
        ([{**roots[0], "path": "/srv/queue"}], "Row 1, Path: outside the mounted volumes"),
    ]:
        try:
            owner("settings", {"values": {key: rows}}, "PATCH")
        except RuntimeError as err:
            assert why in str(err), (why, str(err))
        else:
            raise AssertionError(f"saved {rows}")
    saved = field()
    assert saved["source"] == "saved" and saved["editable"] and saved["value"] == roots, saved
    report = doctor()
    assert f"Queue root media: /stock/queue, writable ({key})" in report, report
    print("PASS processing setup in Settings: roots saved, refused at the field and checked", flush=True)


def check(image):
    name = "singularr-stock-" + os.environ.get("SINGULARR_CHECK_PREFIX", "") + secrets.token_hex(6)
    td, pg, app, vol = [f"{name}-{suffix}" for suffix in ("td", "pg", "app", "media")]
    edge, password = secrets.token_hex(24), secrets.token_hex(24)

    def inside(*args, **kwargs):
        return docker("exec", "-i", td, *args, **kwargs)

    def owner(path, body=None, method="GET"):
        args = ["curl", "--fail-with-body", "-sS", "--max-time", "65", "-X", method,
                "-H", "x-auth-request-email: owner@example.com", "-H", "x-edge-token: " + edge]
        data = None
        if body is not None:
            args += ["-H", "content-type: application/json", "--data-binary", "@-"]
            data = json.dumps(body)
        return json.loads(inside(*args, "http://127.0.0.1:3000/api/v1/" + path, stdin=data))

    def digest():
        return inside("sha256sum", SOURCE).split()[0]

    def sql(stmt):
        return docker("exec", "-i", pg, "psql", "-XAt", "-v", "ON_ERROR_STOP=1",
                      "-U", "singularr", "-d", "singularr", stdin=stmt)

    try:
        docker("network", "create", name)
        docker("volume", "create", vol)
        docker("run", "-d", "--name", pg, "--network", name, "--tmpfs", "/var/lib/postgresql",
               "-e", "POSTGRES_USER=singularr", "-e", "POSTGRES_PASSWORD=" + password, PG)
        docker("run", "-d", "--name", td, "--network", name, "-v", vol + ":/stock",
               "--cpus", "2", "--memory", "3g", "-e", "internalNode=true", "-e", "nodeName=fixture",
               "-e", "serverIP=127.0.0.1", "-e", "serverPort=8266", "-e", "webUIPort=8265",
               "-e", "inContainer=true", "-e", "openBrowser=false", "-e", "auth=false",
               "-e", "transcodecpuWorkers=1", "-e", "transcodegpuWorkers=0",
               "-e", "healthcheckcpuWorkers=0", "-e", "healthcheckgpuWorkers=0", TDARR)
        wait("Tdarr server", lambda: json.loads(inside("curl", "-fsS", "http://127.0.0.1:8266/api/v2/status")).get("version") == "3.10.00")
        wait("Tdarr CPU node", lambda: json.loads(inside("curl", "-fsS", "http://127.0.0.1:8266/api/v2/get-nodes")))
        for folder in ("queue", "cache", "movies"):
            inside("mkdir", "-p", "/stock/" + folder)
            inside("chmod", "0777", "/stock/" + folder)
        inside("ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=128x96:rate=12",
               "-f", "lavfi", "-i", "sine=frequency=410", "-t", "2", "-c:v", "mpeg4", "-c:a", "aac", SOURCE)
        original, size = digest(), int(inside("stat", "-c", "%s", SOURCE))
        docker("run", "-d", "--name", app, "--network", "container:" + td, "-v", vol + ":/stock",
               "-e", f"DATABASE_URL=postgres://singularr:{password}@{pg}:5432/singularr",
               "-e", "SINGULARR_OWNER_EMAILS=owner@example.com", "-e", "SINGULARR_EDGE_TOKEN=" + edge,
               "-e", "SINGULARR_TRUSTED_PROXY_IPS=127.0.0.1", "-e", "TDARR_URL=http://127.0.0.1:8266",
               "-e", "SINGULARR_SYNC_PROCESSING_SECS=15", image)
        wait("Singularr", lambda: inside("curl", "-fsS", "http://127.0.0.1:3000/healthz"))
        # Supply a fixture catalog row as if read from a manager. The test runs no manager.
        sql(f"""
            INSERT INTO libraries (id,name) VALUES ('radarr','Movies') ON CONFLICT DO NOTHING;
            INSERT INTO titles (ext_key,kind,tmdb_id,title,sort_title,year,original_language)
              VALUES ('movie:603','movie',603,'Fixture','fixture',2001,'English');
            INSERT INTO title_engines (engine,engine_title_id,title_id,library_id,path)
              SELECT 'radarr',123,id,'radarr','/stock/movies' FROM titles WHERE ext_key='movie:603';
            INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
                                release_name,name_source,parsed,held,size_bytes)
              SELECT id,'radarr','radarr',123,456,'{MOVIE}','{MOVIE}','file','{{}}','{{}}',{size}
              FROM titles WHERE ext_key='movie:603';
        """)
        owner("integrations/tdarr", {"access": "act"}, "PATCH")
        # No flows folder: the queue root and the library defaults are set in Settings alone.
        owner("settings", {"values": {
            "integrations.processing.queueRoots": [{"id": "media", "path": "/stock/queue", "cache": "/stock/cache"}],
            "integrations.processing.containers": ["mkv"], "integrations.processing.scanThreads": 1}}, "PATCH")
        for mode in ("quick", "thorough"):
            key = "health-" + mode
            at = "processing/flows/" + key
            owner(at, {"key": key, "name": "Fixture " + mode, "steps": [{"kind": "verify", "health": mode}],
                       "output": {"to": "check_only"}}, "PUT")
            card = owner(at + "/tdarr")
            assert card["apply"]["enabled"], card.get("writtenError") or card["apply"]
            nodes = card["written"]["flow"]["flowPlugins"]
            assert [n["pluginName"] for n in nodes] == ["inputFile", "runHealthCheck"]
            assert nodes[1]["inputsDB"] == {"type": mode, "gpuAcceleration": "none"}
            applied = owner(at + "/apply", {"hash": card["apply"]["hash"]}, "POST")
            assert applied["state"] == "available", applied
            # Tdarr scans queues which Singularr creates on the shared mount at stage time.
            ask = {"service": "tdarr", "flow": key, "title": "movie-603", "file": MOVIE}
            plan = owner("processing/plans", ask, "POST")
            assert plan["canRun"], plan.get("why")
            started = owner("processing/runs", ask, "POST")["run"]
            assert started["state"] == "queued"

            detail = run_detail(owner, started, "checked")
            assert detail["handback"] is None and detail["result"] is None
            step, = detail["steps"]
            assert step["state"] == "done" and step["evidence"]["plugin"] == "runHealthCheck"
            assert step["tdarrJob"], "native job report missing"
            assert digest() == original, f"{mode} changed the original media"
            report = inside("python3", "-c",
                "from pathlib import Path; import sys; root=Path('/app/server/Tdarr/DB2/JobReports'); "
                "print(next(p for p in root.rglob('*.txt') if sys.argv[1] in p.name).read_text())", step["tdarrJob"])
            cli = "HandBrakeCLI" if mode == "quick" else "ffmpeg"
            assert f"Running health check of type {mode}" in report and cli in report, mode
            print(f"PASS stock Tdarr 3.10.00 {mode}, original SHA-256 {original}", flush=True)
        # Keep the Matroska headers readable so the catalog probe succeeds. Damage every
        # coded video packet, then independently confirm FFmpeg returns a hard decoding error.
        bad_name = "Damaged.2001.720p.mkv"
        bad_path = "/stock/movies/" + bad_name
        inside("ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=128x96:rate=12",
               "-t", "2", "-c:v", "libx264", "-an", bad_path)
        inside("python3", "-", bad_path, stdin="""
from pathlib import Path
import json, random, subprocess, sys
path = Path(sys.argv[1])
packets = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v",
    "-show_packets", "-show_entries", "packet=pos,size", "-of", "json", str(path)]))["packets"]
raw, random_bytes = bytearray(path.read_bytes()), random.Random(2026)
for pkt in packets:
    start, count = int(pkt["pos"]) + 8, int(pkt["size"]) - 12
    if count > 0:
        raw[start:start + count] = random_bytes.randbytes(count)
path.write_bytes(raw)
result = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-f", "null", "-"], capture_output=True)
assert result.returncode != 0, "fixture was still decodable"
""")
        damaged_digest = inside("sha256sum", bad_path).split()[0]
        damaged_size = int(inside("stat", "-c", "%s", bad_path))
        sql(f"""
            INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
                                release_name,name_source,parsed,held,size_bytes)
              SELECT title_id,library_id,engine,engine_title_id,457,'{bad_name}','{bad_name}',
                     'file','{{}}','{{}}',{damaged_size}
              FROM copies WHERE engine_file_id=456;
        """)
        ask = {"service":"tdarr","flow":"health-thorough","title":"movie-603","file":bad_name}
        started = owner("processing/runs", ask, "POST")["run"]
        detail = run_detail(owner, started, "failed")
        step, = detail["steps"]
        assert step["state"] == "failed" and step["evidence"]["ok"] is False
        assert detail["handback"] is None and detail["result"] is None
        assert inside("sha256sum", bad_path).split()[0] == damaged_digest and digest() == original
        print("PASS stock Tdarr failed damaged video and preserved both original files", flush=True)
        settings_setup(owner, inside, app)
    finally:
        docker("rm", "-fv", app, td, pg, check=False)
        docker("volume", "rm", vol, check=False)
        docker("network", "rm", name, check=False)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("pass one local Singularr image tag")
    check(sys.argv[1])
