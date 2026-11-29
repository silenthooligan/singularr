"""Verify owner-managed Plex with the packaged workspace and disposable local services.

Run python3 tools/test_plex_runtime.py <image> on a Docker host. No host ports or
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
        if self.headers.get("X-Plex-Token") != os.environ["FIXTURE_TOKEN"]:
            self.send_error(401)
            return
        path = urlsplit(self.path).path
        if path == "/":
            data = {"machineIdentifier": "fixture-mvp", "friendlyName": "Fixture Plex", "version": "1.42.0"}
        elif path == "/library/sections":
            data = {"size": 2, "Directory": [
                {"key": "1", "title": "MVP Movie Library", "type": "movie"},
                {"key": "2", "title": "MVP Series Library", "type": "show"},
            ]}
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


def api(path, method="GET", body=None):
    data = json.dumps(body).encode() if body is not None else None
    headers = {"Content-Type": "application/json", "X-Edge-Token": os.environ["FIXTURE_EDGE"],
               "X-Auth-Request-Email": "owner@example.com"}
    req = Request("http://workspace:3000/api/v1" + path, data=data, headers=headers, method=method)
    try:
        with urlopen(req, timeout=6) as response:
            status, raw = response.status, response.read()
    except HTTPError as error:
        status, raw = error.code, error.read()
    assert os.environ["FIXTURE_TOKEN"].encode() not in raw, "The API exposed a Plex credential"
    return status, json.loads(raw) if raw else {}


def exercise(phase):
    def connection():
        status, view = api(CONNECTION)
        return view if status == 200 else None

    state = eventually("the owner connection API", connection)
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
        return status == 200 and SECTIONS <= {row["name"] for row in panel["libraries"]}

    eventually("both real Plex sections in the workspace", discovered)
    if phase == "restore":
        status, cleared = api(CONNECTION, "DELETE", {"revision": state["revision"]})
        assert status == 200 and cleared["source"] == "none" and not cleared["tokenSet"]
        def detached():
            status, result = api("/integrations/plex/test", "POST")
            return status == 404 or (status == 200 and result.get("ok") is False)
        eventually("Plex to detach from the running workspace", detached)


def run(image):
    label = "singularr-plex-" + secrets.token_hex(6)
    pg, app, fixture, volume = (label + suffix for suffix in ("-db", "-app", "-fixture", "-data"))
    password, token, edge = (secrets.token_hex(24) for _ in range(3))

    def docker(*args, check=True):
        p = subprocess.run(["docker", *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if check and p.returncode:
            reason = p.stderr.replace(token, "[redacted]").replace(edge, "[redacted]").replace(password, "[redacted]")
            raise RuntimeError(f"Docker {args[0]} failed: {reason.strip()}")
        return p.stdout.strip()

    docker("network", "create", "--internal", label)
    try:
        docker("run", "-d", "--network", label, "--network-alias", "db", "--name", pg,
               "--tmpfs", "/var/lib/postgresql", "-e", "POSTGRES_USER=singularr", "-e", "POSTGRES_DB=singularr",
               "-e", "POSTGRES_PASSWORD=" + password, os.environ.get("SINGULARR_TEST_PG_IMAGE", "postgres:18-alpine"))
        docker("create", "--network", label, "--network-alias", "plex-fixture", "--name", fixture,
               "-e", "FIXTURE_TOKEN=" + token, "-e", "FIXTURE_EDGE=" + edge, PYTHON, "python", "/fixture.py", "--serve")
        docker("cp", str(Path(__file__).resolve()), fixture + ":/fixture.py")
        docker("start", fixture)
        peer = docker("inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", fixture)
        eventually("PostgreSQL", lambda: "accepting connections" in docker(
            "exec", pg, "pg_isready", "-h", "127.0.0.1", "-U", "singularr", check=False))
        docker("volume", "create", volume)
        docker("run", "-d", "--network", label, "--network-alias", "workspace", "--name", app, "--read-only",
               "--tmpfs", "/tmp", "-v", volume + ":/data", "-e", f"DATABASE_URL=postgres://singularr:{password}@db/singularr",
               "-e", "SINGULARR_TRUSTED_PROXY_IPS=" + peer, "-e", "SINGULARR_EDGE_TOKEN=" + edge,
               "-e", "SINGULARR_OWNER_EMAILS=owner@example.com", "-e", "SINGULARR_SYNC_ENABLED=true",
               "-e", "SINGULARR_SYNC_JITTER_SECS=0", "-e", "SINGULARR_GEOIP_DOWNLOAD=off",
               "-e", "SINGULARR_GUIDES_DOWNLOAD=off", image)
        docker("exec", fixture, "python", "/fixture.py", "--exercise", "save")
        docker("restart", "--time", "20", app)
        docker("exec", fixture, "python", "/fixture.py", "--exercise", "restore")
        logs = subprocess.check_output(["docker", "logs", app], stderr=subprocess.STDOUT)
        assert token.encode() not in logs, "The runtime logged a Plex credential"
        print("Packaged Plex connection passed save, discovery, restart and removal.")
    finally:
        docker("rm", "-f", app, fixture, pg, check=False)
        docker("volume", "rm", volume, check=False)
        docker("network", "rm", label, check=False)


if __name__ == "__main__":
    if sys.argv[1] == "--serve":
        ThreadingHTTPServer(("0.0.0.0", 32400), Plex).serve_forever()
    elif sys.argv[1] == "--exercise":
        exercise(sys.argv[2])
    else:
        run(sys.argv[1])
