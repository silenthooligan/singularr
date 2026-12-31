"""Verify owner-managed Plex with the packaged workspace and disposable local services.

Run python3 tools/test_plex_runtime.py <image> on a Docker host. Add --catalog to
exercise Native catalog discovery on a new database or --ratings to verify the
scheduled Seerr publisher refresh across an existing library. No host ports or
media mounts are used. The fixture and workspace communicate on an internal network.
"""
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

PYTHON = "python:3.13-alpine@sha256:9ef1a599f863231c3d91e941389bfdc4a2d6070557243d54df1a4e57015b960e"
CONNECTION = "/integrations/plex/connection"
SECTIONS = {"MVP Movie Library", "MVP Series Library"}


class Plex(BaseHTTPRequestHandler):
    def do_GET(self):
        if os.environ.get("FIXTURE_RATINGS") == "1":
            from publisher_ratings_fixture import serve
            serve(self)
            return
        token = self.headers.get("X-Plex-Token")
        if token not in (os.environ["FIXTURE_TOKEN"], os.environ["FIXTURE_LIMITED"]):
            self.send_error(401)
            return
        path = urlsplit(self.path).path
        if path == "/photo/:/transcode" and os.environ.get("FIXTURE_CATALOG") == "1":
            from plex_catalog_fixture import serve_cover
            serve_cover(self, token == os.environ["FIXTURE_LIMITED"])
            return
        if path == "/":
            data = {"machineIdentifier": "fixture-mvp", "friendlyName": "Fixture Plex", "version": "1.42.0"}
        elif path.startswith("/library/sections") and os.environ.get("FIXTURE_CATALOG") == "1":
            from plex_catalog_fixture import section_response
            data = section_response(path, token == os.environ["FIXTURE_LIMITED"])
            if data is None:
                self.send_error(404)
                return
        elif path == "/library/sections":
            data = {"size": 2, "Directory": [
                {"key": "1", "title": "MVP Movie Library", "type": "movie"},
                {"key": "2", "title": "MVP Series Library", "type": "show"},
            ]}
            if token == os.environ["FIXTURE_LIMITED"]:
                data = {"size": 0, "Directory": []}
        elif path in ("/library/sections/1/all", "/library/sections/2/all", "/status/sessions",
                      "/status/sessions/history/all", "/accounts", "/devices"):
            data = {"size": 0, "totalSize": 0, "Metadata": []}
        else:
            self.send_error(404)
            return
        body = json.dumps({"MediaContainer": data}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def eventually(label, observe, seconds=90):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            result = observe()
            if result:
                return result
        except (TimeoutError, URLError, ConnectionError):
            pass
        time.sleep(1)
    raise RuntimeError(f"Timed out waiting for {label}")


def api(path, method="GET", body=None, key=None):
    data = json.dumps(body).encode() if body is not None else None
    headers = {"Content-Type": "application/json", "X-Edge-Token": os.environ["FIXTURE_EDGE"],
               "X-Auth-Request-Email": "owner@example.com"}
    if key:
        headers["Idempotency-Key"] = key
    req = Request("http://workspace:3000/api/v1" + path, data=data, headers=headers, method=method)
    try:
        with urlopen(req, timeout=40 if method in ("PUT", "DELETE") else 6) as response:
            status, raw = response.status, response.read()
    except HTTPError as error:
        status, raw = error.code, error.read()
    assert all(os.environ[k].encode() not in raw for k in ("FIXTURE_TOKEN", "FIXTURE_LIMITED")), "API returned a Plex credential"
    return status, json.loads(raw) if raw else {}


def exercise(phase):
    def connection():
        status, view = api(CONNECTION)
        return view if status == 200 else None

    state = eventually("the owner connection API", connection)
    if phase == "ready":
        if Path("/prowlarr_inventory_fixture.py").exists():
            from prowlarr_inventory_fixture import exercise as verify_indexers
            verify_indexers(api)
            print("Packaged Prowlarr indexers passed capability, cooldown, profile, empty and invalid-key checks.")
        for query in ("requiredBytes=0", "requiredBytes=-1", "path=/unassigned"):
            assert api("/storage/preflight?" + query)[0] == 400
        status, check = api("/storage/preflight?requiredBytes=128")
        assert status == 200 and check["managementPath"] == "native"
        assert check["requiredBytes"] == 128
        by_path = {r["path"]: r for r in check["rows"] if r["observer"] == "Singularr"}
        movies = by_path["/storage-fixture-movies"]
        assert movies["visible"] is True and movies["writable"] is True
        assert movies["availableBytes"] >= 128 and movies["status"] == "ready"
        readonly = by_path["/usr"]
        assert readonly["visible"] is True and readonly["writable"] is False
        assert readonly["status"] == "blocked" and readonly["nextAction"]
        missing = by_path["/storage-fixture-missing"]
        assert missing["visible"] is False and missing["availableBytes"] is None
        status, larger = api("/storage/preflight?requiredBytes=134217728")
        assert status == 200 and larger["requiredBytes"] == 134217728
        movie = next(r for r in larger["rows"] if r["path"] == "/storage-fixture-movies")
        assert movie["status"] == "blocked" and movie["nextAction"]
        return
    if phase == "save":
        assert state["source"] == "none" and state["editable"]
        status, state = api(CONNECTION, "PUT", {"revision": state["revision"], "url": "http://plex-fixture:32400",
                                               "token": os.environ["FIXTURE_TOKEN"]})
        assert status == 200
    assert state["source"] == "saved" and state["configured"] and state["tokenSet"]

    def reaches_plex():
        status, result = api("/integrations/plex/test", "POST")
        return status == 200 and result.get("ok") is True

    eventually("an authenticated read from the saved Plex server", reaches_plex)
    status, catalog = api("/integrations")
    assert status == 200 and any(row["id"] == "plex" and row["source"] == "saved"
                                 for row in catalog["integrations"])

    def discovered():
        status, panel = api("/libraries")
        rows = {row["name"]: row["kind"] for row in panel.get("libraries", [])}
        return status == 200 and rows.get("MVP Movie Library") == "movie" and rows.get("MVP Series Library") == "show"

    eventually("separate movie and TV sections with no external managers", discovered)
    status, workspace = api("/workspace")
    assert status == 200
    kinds = {row["name"]: row["kind"] for row in workspace["libraries"]}
    assert kinds["MVP Movie Library"] == "movie" and kinds["MVP Series Library"] == "show"
    if phase == "restore":
        status, state = api(CONNECTION, "PUT", {"revision": state["revision"], "url": state["url"],
                                               "token": os.environ["FIXTURE_LIMITED"]})
        assert status == 200 and state["configured"]
        eventually("the narrower token to verify at the same address", reaches_plex)
        status, panel = api("/libraries")
        assert status == 200 and SECTIONS.isdisjoint(row["name"] for row in panel["libraries"]), "Old sections survived rotation"
        status, cleared = api(CONNECTION, "DELETE", {"revision": state["revision"]})
        assert status == 200 and cleared["source"] == "none" and not cleared["tokenSet"]
        def detached():
            status, result = api("/integrations/plex/test", "POST")
            return status == 404 or (status == 200 and result.get("ok") is False)
        eventually("Plex to detach from the running workspace", detached)


def run(image, catalog=False, ratings=False):
    label = "singularr-plex-" + os.environ.get("SINGULARR_CHECK_PREFIX", "") + secrets.token_hex(6)
    pg, app, fixture, volume = (label + suffix for suffix in ("-db", "-app", "-fixture", "-data"))
    password, token, limited, edge = (secrets.token_hex(24) for _ in range(4))

    def docker(*args, check=True):
        p = subprocess.run(["docker", *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if check and p.returncode:
            reason = p.stderr.replace(token, "[redacted]").replace(limited, "[redacted]").replace(edge, "[redacted]").replace(password, "[redacted]")
            raise RuntimeError(f"Docker {args[0]} failed: {reason.strip()}")
        return p.stdout.strip()

    docker("network", "create", "--internal", label)
    try:
        docker("run", "-d", "--network", label, "--network-alias", "db", "--name", pg,
               "--tmpfs", "/var/lib/postgresql", "-e", "POSTGRES_USER=singularr", "-e", "POSTGRES_DB=singularr",
               "-e", "POSTGRES_PASSWORD=" + password, os.environ.get("SINGULARR_TEST_PG_IMAGE", "postgres:18-alpine"))
        docker("create", "--network", label, "--network-alias", "plex-fixture", "--name", fixture,
               "-e", "FIXTURE_TOKEN=" + token, "-e", "FIXTURE_LIMITED=" + limited, "-e", "FIXTURE_EDGE=" + edge,
               "-e", "FIXTURE_CATALOG=" + ("1" if catalog else "0"),
               "-e", "FIXTURE_RATINGS=" + ("1" if ratings else "0"), PYTHON, "python", "/fixture.py", "--serve")
        docker("cp", str(Path(__file__).resolve()), fixture + ":/fixture.py")
        if catalog:
            docker("cp", str(Path(__file__).with_name("direct_indexer_fixture.py")), fixture + ":/direct_indexer_fixture.py")
            docker("cp", str(Path(__file__).with_name("plex_catalog_fixture.py")), fixture + ":/plex_catalog_fixture.py")
        if ratings:
            docker("cp", str(Path(__file__).with_name("publisher_ratings_fixture.py")), fixture + ":/publisher_ratings_fixture.py")
        if not catalog and not ratings:
            docker("cp", str(Path(__file__).with_name("prowlarr_inventory_fixture.py")), fixture + ":/prowlarr_inventory_fixture.py")
        docker("start", fixture)
        peer = docker("inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", fixture)
        eventually("PostgreSQL", lambda: "accepting connections" in docker(
            "exec", pg, "pg_isready", "-h", "127.0.0.1", "-U", "singularr", check=False))
        docker("volume", "create", volume)
        docker("run", "-d", "--network", label, "--network-alias", "workspace", "--name", app, "--read-only",
               "--tmpfs", "/storage-fixture-movies:size=16m,mode=0770,uid=10001,gid=10001",
               "-e", "SINGULARR_NATIVE_MOVIE_ROOT=/storage-fixture-movies",
               "-e", "SINGULARR_NATIVE_SHOW_ROOT=/usr", "-e", "SINGULARR_NATIVE_DOWNLOAD_ROOT=/storage-fixture-missing",
               "--tmpfs", "/tmp", "-v", volume + ":/data", "-e", f"DATABASE_URL=postgres://singularr:{password}@db/singularr",
               "-e", "SINGULARR_TRUSTED_PROXY_IPS=" + peer, "-e", "SINGULARR_EDGE_TOKEN=" + edge,
               "-e", "SINGULARR_OWNER_EMAILS=owner@example.com", "-e", "SINGULARR_SYNC_ENABLED=true",
               "-e", "SINGULARR_SYNC_JITTER_SECS=0", "-e", "SINGULARR_GEOIP_DOWNLOAD=off",
               "-e", "SINGULARR_GUIDES_DOWNLOAD=off",
               *(["-e", "PROWLARR_URL=http://plex-fixture:9696/indexers", "-e", "PROWLARR_API_KEY=" + limited]
                 if not catalog and not ratings else []),
               *(["-e", "SEERR_URL=http://plex-fixture:32400", "-e", "SEERR_API_KEY=" + token] if ratings else []), image)
        def sql(statement):
            return docker("exec", pg, "psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-U", "singularr", "-c", statement)

        if ratings:
            from publisher_ratings_fixture import exercise
            exercise(docker, sql, fixture)
            return
        docker("exec", fixture, "python", "/fixture.py", "--exercise", "ready")
        sql("""INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year) VALUES
            ('movie:tmdb:65001','movie',65001,'North Road','north road',2020),
            ('show:tmdb:65002','show',65002,'Northern Road','northern road',2021);
            INSERT INTO metadata_cache(key,body) VALUES
            ('/tv/65002/season/1','{"season_number":1,"episodes":[{"episode_number":2,"id":65003,"name":"Home"}]}')""")
        if catalog:
            docker("exec", fixture, "python", "-c", "from fixture import api; from direct_indexer_fixture import exercise; exercise(api)")
            sql("DELETE FROM titles WHERE ext_key IN ('movie:tmdb:65001','show:tmdb:65002'); DELETE FROM metadata_cache WHERE key='/tv/65002/season/1'")
            print("Packaged direct Newznab and Torznab lookup passed without Prowlarr.")
            docker("exec", fixture, "python", "/plex_catalog_fixture.py", "install")
            docker("restart", "--time", "20", app)
            docker("exec", fixture, "python", "/plex_catalog_fixture.py", "restart")
            print("Packaged Native catalog passed fresh setup, typed identity, library and detail views, restart, incomplete sync and a new credential that keeps every title.")
            return

        docker("exec",fixture,"python","-c","from fixture import api; from prowlarr_inventory_fixture import exercise_search; exercise_search(api)")
        assert not docker("exec", app, "ls", "-A", "/storage-fixture-movies").strip(), "Storage checks wrote to the import folder"
        docker("stop", "--time", "20", app)
        # Seed the rows a pre-0.3 deployment leaves when the owner removes its pinned
        # Plex connection during upgrade. Keep a separate disconnected manager as a sentinel.
        sql("""BEGIN;
            INSERT INTO engine_state(engine,kind) VALUES ('old-cinema','plex'), ('offline-manager','sonarr'), ('watch-stats','tautulli');
            INSERT INTO requests(site,seerr_id,kind,request_status,media_status,status,requested_by,requested_at)
                VALUES ('offline-requests',3,'show','approved','pending','pending','Fixture viewer',now());
            INSERT INTO libraries(id,name,kind,integration,section_key) VALUES
                ('old-cinema-8','Previous library','movie','old-cinema','8');
            INSERT INTO plays(server,server_kind,kind,title,started_at) VALUES
                ('old-cinema','plex','movie','Historical play',now());
            INSERT INTO plays(server,server_kind,kind,title,started_at,tautulli_id,raw) VALUES
                ('watch-stats','plex','episode','Previous episode',now(),7,'{"tautulli":{}}'),
                ('older-stats','plex','episode','Earlier episode',now(),8,'{"tautulli":{}}');
            UPDATE plex_runtime SET revision=-1, integration=NULL, endpoint_hash=NULL, credential_hash=NULL;
            COMMIT""")
        docker("start", app)
        docker("exec", fixture, "python", "/fixture.py", "--exercise", "save")
        assert sql("SELECT count(*) FROM libraries WHERE id='old-cinema-8'") == "0"
        assert sql("SELECT count(*) FROM plays WHERE server='retired:old-cinema:legacy' AND title='Historical play'") == "1"
        assert sql("SELECT count(*) FROM engine_state WHERE engine='offline-manager'") == "1"
        assert sql("SELECT count(*) FROM requests WHERE site='offline-requests' AND seerr_id=3") == "1"
        assert sql("SELECT count(*) FROM plays WHERE server IN ('watch-stats','older-stats') AND tautulli_id IS NOT NULL") == "2"
        assert sql("SELECT count(*) FROM engine_state WHERE engine='watch-stats'") == "1"
        docker("restart", "--time", "20", app)
        docker("exec", fixture, "python", "/fixture.py", "--exercise", "restore")
        logs = subprocess.check_output(["docker", "logs", app], stderr=subprocess.STDOUT)
        assert all(t.encode() not in logs for t in (token, limited)), "The runtime logged a Plex credential"
        print("Packaged Plex connection passed upgrade, movie and TV discovery, restart, limited-token rotation and disconnect.")
    finally:
        docker("rm", "-f", app, fixture, pg, check=False)
        docker("volume", "rm", volume, check=False)
        docker("network", "rm", label, check=False)


if __name__ == "__main__":
    if sys.argv[1] == "--serve":
        if Path("/direct_indexer_fixture.py").exists():
            from direct_indexer_fixture import DirectFeed
            from threading import Thread
            Thread(target=ThreadingHTTPServer(("0.0.0.0", 9777), DirectFeed).serve_forever, daemon=True).start()
        if Path("/prowlarr_inventory_fixture.py").exists():
            from prowlarr_inventory_fixture import Prowlarr
            from threading import Thread
            Thread(target=ThreadingHTTPServer(("0.0.0.0", 9696), Prowlarr).serve_forever, daemon=True).start()
        ThreadingHTTPServer(("0.0.0.0", 32400), Plex).serve_forever()
    elif sys.argv[1] == "--exercise":
        exercise(sys.argv[2])
    else:
        run(sys.argv[1], catalog="--catalog" in sys.argv[2:], ratings="--ratings" in sys.argv[2:])
