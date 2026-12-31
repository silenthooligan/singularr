"""Exercise a personal single-episode request against the packaged application.

Run with an image tag and optionally --asset PATH to import a copy of an existing file.
All HTTP services and storage are disposable and isolated from the host network.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

from test_plex_runtime import PYTHON, eventually


def page(path, viewer="VIEWER", form=None):
    headers = {"Cookie": "__Host-mq_session=" + os.environ[viewer], "Origin": "https://requests.example.org"}
    data = None if form is None else urlencode(form, doseq=True).encode()
    with urlopen(Request("http://portal:3000" + path, data=data, headers=headers), timeout=16) as res:
        return res.url.split(":3000", 1)[1], res.read().decode()


def owner(path, method="GET", body=None, expected=200, *, creation_key=None):
    req = Request("http://workspace:3000/api/v1" + path, method=method,
                  headers={"Content-Type": "application/json", "X-Edge-Token": os.environ["OWNER_EDGE"],
                           "X-Auth-Request-Email": "owner@example.com",
                           **({"Idempotency-Key": creation_key} if creation_key else {})},
                  data=json.dumps(body).encode() if body is not None else None)
    try:
        with urlopen(req, timeout=30) as res:
            assert res.status == expected, f"{method} {path} returned {res.status}, expected {expected}"
            return json.load(res)
    except HTTPError as exc:
        if exc.code == expected:
            return json.load(exc)
        raise RuntimeError(f"{method} {path} returned {exc.code}: {exc.read(450).decode(errors='replace')}") from None


def file_hash(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def exercise(phase):
    from episode_services import SOURCE, NEIGHBOR, DEST, INDEXED, RECEIPT, REPLACEMENT, VIEWER_SEASON
    picker_path = f"/show/42/season/{VIEWER_SEASON}"
    code = f"S{VIEWER_SEASON:02}E01"
    neighbor_code = f"S{VIEWER_SEASON:02}E02"
    def ready(host):
        with urlopen("http://" + host + ":3000/readyz", timeout=4) as response:
            return response.status == 200
    eventually("workspace readiness", lambda: ready("workspace"))
    if phase == "owner-ready":
        return
    if phase == "grant-viewers":
        for account in (11, 12):
            viewer = owner(f"/requests/viewers/{account}", "PUT",
                           {"allowed": True, "displayName": f"Fixture viewer {account}"})
            assert viewer["allowed"] and viewer["plexAccountId"] == str(account)
        return
    eventually("restricted portal readiness", lambda: ready("portal"))
    if phase == "seed-legacy":
        location, _ = page("/show/42/request", "OTHER_VIEWER", {"seasons": VIEWER_SEASON, "episode": 1, "episode_id": 81})
        assert location.startswith("/requests?asked")
        return
    if phase == "legacy":
        assert f"Confirm {code}" in page("/requests", "OTHER_VIEWER")[1]
        url, pick = page(picker_path, "OTHER_VIEWER")
        assert f"Confirm {code}" in pick, "An old receipt could not be confirmed from the picker"
        page("/show/42/request", "OTHER_VIEWER", {"seasons": VIEWER_SEASON, "episode": 1, "episode_id": 81})
        assert f"Confirm {code}" not in page(picker_path, "OTHER_VIEWER")[1]
        return
    if phase == "submit":
        storage = owner("/storage/preflight?requiredBytes=1073741824")
        assert storage["managementPath"] == "connected" and storage["requiredBytes"] == 1073741824
        target = next(r for r in storage["rows"] if r["purpose"] == "library" and r["path"] == "/library")
        assert "sonarr" in target["observer"].lower() and target["availableBytes"] == 536870912
        assert target["status"] == "blocked" and target["nextAction"]
        routes = [r for r in storage["rows"] if r["purpose"] == "downloads" and r["observer"] == target["observer"]]
        if VIEWER_SEASON == 0:
            mapped = next(r for r in routes if r["path"] == "/downloads")
            assert mapped["mappingAssessment"] == "unresolvedClient" and mapped["status"] == "unknown"
            assert mapped["nextAction"] and "fixture-downloader" not in json.dumps(mapped)
        else:
            assert any(r["path"] is None and r["status"] == "unknown" and r["nextAction"]
                       and r["mappingAssessment"] is None for r in routes), routes
        url, pick = page(picker_path)
        assert url == picker_path and 'value="1"' in pick and "Episode 1" in pick, "Missing the viewer episode picker"
        show = page("/show/42")[1]
        assert "Winter anthology" in show and "Part One" in show
        assert 'href="/show/42/season/0"' in show and 'name="seasons" value="0"' not in show
        assert f'Request {code}' in pick
        for whole_form in ({"seasons": 0}, {"seasons": [0, 1]}):
            try:
                page("/show/42/request", form=whole_form)
            except HTTPError as exc:
                assert exc.code == 400
            else:
                raise AssertionError("A whole Specials request was accepted")
        # Follow a form rendered before an episode-order change. It must ask for another selection.
        try:
            page("/show/42/request", form={"seasons": VIEWER_SEASON, "episode": 1, "episode_id": "9999"})
        except HTTPError as exc:
            assert exc.code == 409
        else:
            raise AssertionError("An obsolete season picker could request a different episode")
        assert 'name="episode_id" value="81"' in pick
        form = {"seasons": VIEWER_SEASON, "episode": 1, "episode_id": 81}
        url, receipt = page("/show/42/request", form=form)
        assert url.startswith("/requests?asked") and "Fixture series" in receipt, "Viewer request was not recorded"
        page("/show/42/request", form=form)
    rows = owner("/requests/intents?scope=episode")["items"]
    assert len(rows) == 1 and rows[0]["episode_number"] == 1 and rows[0]["seasons"] == [VIEWER_SEASON], "Wrong request scope"
    request = f"/requests/intents/{rows[0]['id']}/episode"
    def view():
        result = owner(request)
        assert (result["tmdbId"], result["season"], result["episode"]) == (42, VIEWER_SEASON, 1)
        return result
    assert "Fixture series" not in page("/requests", "OTHER_VIEWER")[1], "A second viewer saw the first viewer's receipt"
    if phase == "submit":
        assert view()["state"] == "requested"
        approved = owner(request + "/approve", "POST")
        assert approved["state"] == "approved" and owner(request + "/approve", "POST")["state"] == "approved"
        pending = owner(request + "/verify", "POST")
        assert pending["state"] == "approved" and pending["issue"], "Unindexed media appeared available"
        assert approved["allowed"]["import"] and len(approved["candidates"]) == 1, f"Matching downloads: {approved}"
        choice = approved["candidates"][0]
        assert choice["downloadId"] == "queue-one" and choice["name"]
        action = {"downloadId": choice["downloadId"], "selection": choice["selection"]}
        # The manager now offers a different path under the same download. Confirming the
        # old selection must send no command. Restore the reviewed file before the real import.
        os.link(SOURCE, REPLACEMENT)
        changed = view()["candidates"]
        assert len(changed) == 1 and changed[0]["selection"] != choice["selection"]
        owner(request + "/import", "POST", action, expected=409)
        assert not RECEIPT.exists()
        REPLACEMENT.unlink()
        assert view()["candidates"][0]["selection"] == choice["selection"]
        queued = owner(request + "/import", "POST", action)
        assert queued["actId"] and owner(request + "/import", "POST", action)["actId"] == queued["actId"]
        eventually("Sonarr's exact imported file to be confirmed", lambda: view()["state"] == "awaitingPlex", 150)
        assert owner(request + "/verify", "POST")["state"] == "awaitingPlex"
        picker = page(picker_path)[1]
        assert "Waiting for Plex" in picker and f"Request {neighbor_code}" in picker and f"Request {code}" not in picker
    else:
        assert view()["state"] == "awaitingPlex", "Receipt did not survive the workspace restart"
        assert not INDEXED.exists()
        INDEXED.touch()
        result = owner(request + "/verify", "POST")
        assert result["state"] == "available" and owner(request + "/verify", "POST")["state"] == "available"
        url, receipt = page("/requests")
        assert url == "/requests", f"Viewer was redirected after the workspace restart: {url}"
        assert "Fixture series" in receipt and "Available" in receipt
        assert "Fixture series" not in page("/requests", "OTHER_VIEWER")[1]
        assert RECEIPT.read_text().splitlines() == ["import"], "Duplicate manager command"
        assert file_hash(DEST) == file_hash(SOURCE) == os.environ["SOURCE_SHA256"]
        assert NEIGHBOR.read_bytes() == b"neighbor must remain in the download directory"
        assert list(DEST.parent.iterdir()) == [DEST], "A neighboring episode entered the library"


def certificates(folder, hosts=("api.themoviedb.org",)):
    ca_key, ca, key, csr, leaf, extensions = (folder / fn for fn in (
        "ca.key", "ca.crt", "service.key", "service.csr", "service.crt", "extensions"))
    def openssl(*args):
        subprocess.run(["openssl", *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-keyout", ca_key, "-out", ca,
            "-subj", "/CN=Singularr episode test CA", "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", csr,
            "-subj", "/CN=api.themoviedb.org")
    names = ",".join("DNS:" + host for host in hosts)
    extensions.write_text(f"basicConstraints=critical,CA:FALSE\nsubjectAltName={names}\n"
                          "keyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n")
    openssl("x509", "-req", "-in", csr, "-CA", ca, "-CAkey", ca_key, "-CAcreateserial", "-days", "2",
            "-out", leaf, "-extfile", extensions)
    return ca, leaf, key


def run(image, asset, folder, viewer_season=1, native_viewers=False):
    label = "singularr-episode-" + os.environ.get("SINGULARR_CHECK_PREFIX", "") + secrets.token_hex(6)
    pg, app, portal, services, volume = (label + s for s in ("-db", "-app", "-portal", "-services", "-data"))
    credentials = {key: secrets.token_hex(32) for key in (
        "POSTGRES_PASSWORD", "PORTAL_PASSWORD", "SESSION_SECRET", "VIEWER", "OTHER_VIEWER", "OWNER_EDGE",
        "SONARR_FIXTURE", "PLEX_FIXTURE", "TMDB_FIXTURE")}
    def docker(*args, check=True):
        p = subprocess.run(["docker", *map(str, args)], capture_output=True, text=True)
        if check and p.returncode:
            message = (p.stdout + p.stderr)[-3600:]
            for value in credentials.values():
                message = message.replace(value, "[redacted]")
            raise RuntimeError(f"Docker {args[0]} failed: {message.strip()}")
        return p.stdout.strip()
    def env(mapping):
        return [arg for name, value in mapping.items() for arg in ("-e", f"{name}={value}")]
    hosts = ("api.themoviedb.org", "plex.tv") if native_viewers else ("api.themoviedb.org",)
    ca, leaf, key = certificates(folder, hosts)
    if asset is None and not native_viewers:
        asset = folder / "source.mkv"
        with asset.open("wb") as output:
            subprocess.run(["docker", "run", "--rm", "--network", "none", "--entrypoint", "/usr/local/bin/ffmpeg",
                            image, "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=8",
                            "-t", "1", "-c:v", "mpeg4", "-f", "matroska", "pipe:1"], check=True, stdout=output)
    if asset is not None and (not asset.is_file() or asset.stat().st_size <= 0):
        raise ValueError("The test needs a nonempty source file")
    digest = file_hash(asset) if asset else ""
    docker("network", "create", "--internal", label)
    try:
        password = credentials["POSTGRES_PASSWORD"]
        portal_pass = credentials["PORTAL_PASSWORD"]
        docker("run", "-d", "--network", label, "--network-alias", "db", "--name", pg, "--tmpfs", "/var/lib/postgresql",
               "-e", "POSTGRES_USER=singularr", "-e", "POSTGRES_DB=singularr", "-e", "POSTGRES_PASSWORD=" + password,
               os.environ.get("SINGULARR_TEST_PG_IMAGE", "postgres:18-alpine"))
        fixture_env = {k: credentials[k] for k in ("VIEWER", "OTHER_VIEWER", "OWNER_EDGE", "SONARR_FIXTURE", "PLEX_FIXTURE", "TMDB_FIXTURE")}
        aliases = [arg for host in hosts for arg in ("--network-alias", host)]
        service = ["/test_native_viewers.py", "--serve"] if native_viewers else ["/episode_services.py"]
        docker("create", "--network", label, "--network-alias", "episode-manager", "--network-alias", "episode-plex",
               *aliases, "--name", services, *env(fixture_env),
               "-e", "SOURCE_SHA256=" + digest, "-e", f"FIXTURE_VIEWER_SEASON={viewer_season}", PYTHON, "python", *service)
        for script in ("test_episode_delivery.py", "episode_services.py", "test_plex_runtime.py", "test_native_viewers.py"):
            docker("cp", Path(__file__).with_name(script), services + ":/" + script)
        if asset:
            docker("cp", asset, services + ":/tmp/source.mkv")
        for file, target in ((leaf, "service.crt"), (key, "service.key")):
            docker("cp", file, services + ":/tmp/" + target)
        docker("start", services)
        peer = docker("inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", services)
        eventually("PostgreSQL", lambda: "accepting connections" in docker(
            "exec", pg, "pg_isready", "-h", "127.0.0.1", "-U", "singularr", check=False))
        docker("volume", "create", volume)
        engines = {} if native_viewers else {
            "SONARR_URL": "http://episode-manager:8989", "SONARR_API_KEY": credentials["SONARR_FIXTURE"],
            "SONARR_ACCESS": "import", "PLEX_URL": "http://episode-plex:32400", "PLEX_TOKEN": credentials["PLEX_FIXTURE"]}
        docker("run", "-d", "--network", label, "--network-alias", "workspace", "--name", app, "--read-only", "--tmpfs", "/tmp",
               "-v", volume + ":/data", *env({
                   "DATABASE_URL": f"postgres://singularr:{password}@db/singularr", "SINGULARR_REQUESTS_DB_PASSWORD": portal_pass,
                   "SINGULARR_TRUSTED_PROXY_IPS": peer, "SINGULARR_EDGE_TOKEN": credentials["OWNER_EDGE"],
                   "SINGULARR_OWNER_EMAILS": "owner@example.com", "SINGULARR_SYNC_ENABLED": "true", "SINGULARR_SYNC_JITTER_SECS": "0",
                   "SINGULARR_GEOIP_DOWNLOAD": "off", "SINGULARR_GUIDES_DOWNLOAD": "off", **engines}), image)
        def phase(name):
            docker("exec", services, "python", "/test_episode_delivery.py", "--exercise", name)
        phase("owner-ready")
        def sql(statement):
            return docker("exec", pg, "psql", "-XAtq", "-v", "ON_ERROR_STOP=1", "-U", "singularr", "-c", statement)
        # Sonarr imports need no Seerr connection. Grant these fixture viewers access
        # through the same owner API used by a real installation before minting their cookies.
        seeded = () if native_viewers else ("VIEWER", "OTHER_VIEWER")
        if seeded:
            phase("grant-viewers")
        for index, viewer in enumerate(seeded, 11):
            token_hash = hashlib.sha256(credentials[viewer].encode()).hexdigest()
            sql(f"""INSERT INTO request_sessions(token_sha256,plex_account_id,expires_at)
                        VALUES('{token_hash}',{index},now()+interval '1 day');""")
        docker("create", "--network", label, "--network-alias", "portal", "--name", portal, *env({
            "SINGULARR_FACE": "requests", "SINGULARR_REQUESTS_DATABASE_URL": f"postgres://singularr_requests:{portal_pass}@db/singularr",
            "SINGULARR_REQUESTS_SESSION_SECRET": credentials["SESSION_SECRET"], "SINGULARR_REQUESTS_PUBLIC_URL": "https://requests.example.org",
            "SINGULARR_TMDB_TOKEN": credentials["TMDB_FIXTURE"], "SSL_CERT_FILE": "/episode-test-ca.crt"}), image)
        docker("cp", ca, portal + ":/episode-test-ca.crt")
        docker("start", portal)
        if native_viewers:
            assert sql("SELECT count(*) FROM request_sessions") == "0"
            assert sql("SELECT count(*) FROM seerr_users") == "0"
            docker("exec", services, "python", "/test_native_viewers.py", "--exercise")
            assert sql("SELECT count(*) FROM seerr_users") == "0"
            assert sql("SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename = 'singularr_requests')") == "t"
            assert sql("SELECT has_table_privilege('singularr_requests','request_viewer_grants','UPDATE')") == "f"
            assert sql("SELECT count(*) FROM request_intents") == "1"
            assert sql("SELECT plex_account_id FROM request_intents WHERE seerr_user_id IS NULL AND episode_tmdb_id=81") == "101"
            print("Native viewer admission passed verified Plex sign-in, episode ownership, revocation and re-admission on the restricted portal.")
            return
        phase("submit")
        docker("restart", "--time", "20", app)
        phase("verify")
        assert sql("SELECT count(*) FROM request_intents") == "1"
        # A pre-upgrade viewer receipt may coexist with a manager's season request.
        # Confirming the catalog identity must keep that receipt and create no import.
        phase("seed-legacy")
        sql(f"""BEGIN;
            UPDATE request_intents SET episode_tmdb_id=NULL, episode_tvdb_id=NULL WHERE plex_account_id=12;
            INSERT INTO requests(site,seerr_id,kind,tmdb_id,seasons,request_status,media_status,status,requested_by,requested_at)
                VALUES('fixture-site',1,'show',42,ARRAY[{viewer_season}],'pending','pending','pending','Fixture viewer',now()); COMMIT;""")
        old = sql("SELECT id FROM request_intents WHERE plex_account_id=12")
        phase("legacy")
        assert sql("SELECT count(*) FROM request_intents") == "2"
        assert sql("SELECT id FROM request_intents WHERE plex_account_id=12 AND episode_tmdb_id=81 AND episode_tvdb_id=801") == old
        assert sql("SELECT count(*) FROM episode_fulfillments WHERE act_id IS NOT NULL") == "1"
        print(f"Single episode passed viewer intake, approval, one import, restart, Plex confirmation and viewer isolation. "
              f"{asset.stat().st_size:,} input bytes matched the imported file; adjacent episode preserved.")
    finally:
        docker("rm", "-fv", app, portal, services, pg, check=False)
        docker("volume", "rm", volume, check=False)
        docker("network", "rm", label, check=False)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--exercise"]:
        exercise(sys.argv[2])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("image")
        parser.add_argument("--asset", type=Path)
        parser.add_argument("--specials", action="store_true", help="Run the complete delivery and legacy receipt flow for TMDB season zero")
        options = parser.parse_args()
        with tempfile.TemporaryDirectory(prefix="singularr-episode-") as tmp:
            run(options.image, options.asset, Path(tmp), 0 if options.specials else 1)
