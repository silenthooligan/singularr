"""Exercise fresh native viewer admission and the packaged Plex PIN callback.

Run with a Singularr image on a Docker host. The fixture serves plex.tv and TMDB
over TLS inside the disposable internal network. It never contacts either provider.
"""
from http.client import HTTPConnection
from http.cookies import SimpleCookie
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import re
import secrets
import ssl
import sys
import tempfile
from threading import Lock
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import urlopen

from episode_services import Services
from test_episode_delivery import owner, run
from test_plex_runtime import eventually

PORTAL_ORIGIN = "https://requests.example.org"
VIEWERS = "/requests/viewers"
PIN_COOKIE = "__Host-mq_pin"
SESSION_COOKIE = "__Host-mq_session"


def approval(code):
    # Only the isolated fixture and its browser driver share this directory.
    if not re.fullmatch("[a-f0-9]{32}", code):
        raise ValueError("Unexpected fixture PIN code")
    return Path("/tmp") / ("approve-" + code)


# One line per token the portal signed out, written by the fixture, read by the driver.
SIGNED_OUT = Path("/tmp") / "signed-out-tokens"


def signed_out():
    return len(SIGNED_OUT.read_text().splitlines()) if SIGNED_OUT.is_file() else 0


class IdentityProvider(Services):
    pins = {}
    approved_tokens = {}
    lock = Lock()

    def do_POST(self):
        if (self.headers.get("Host") != "plex.tv" or self.path != "/api/v2/pins?strong=true"
                or not self.headers.get("X-Plex-Client-Identifier")):
            return self.reply(404, {})
        with self.lock:
            pin = len(self.pins) + 1000
            code = secrets.token_hex(16)
            # As plex.tv is taken to do: a PIN answers only to the client identifier that made it.
            self.pins[pin] = (code, secrets.token_urlsafe(32), self.headers["X-Plex-Client-Identifier"])
        self.reply(201, {"id": pin, "code": code})

    def do_DELETE(self):
        if self.headers.get("Host") != "plex.tv" or self.path != "/api/v2/users/signout":
            return self.reply(404, {})
        with self.lock:
            token = self.headers.get("X-Plex-Token")
            if self.approved_tokens.pop(token, None) is None:
                return self.reply(401, {})
            with SIGNED_OUT.open("a") as out:
                print("signed out", file=out)
        self.reply(200, {})

    def do_GET(self):
        if self.headers.get("Host") != "plex.tv":
            return super().do_GET()
        if self.path == "/api/v2/user":
            with self.lock:
                viewer = self.approved_tokens.get(self.headers.get("X-Plex-Token"))
            if viewer is None:
                return self.reply(401, {})
            return self.reply(200, {"id": viewer, "username": f"viewer{viewer}",
                                    "email": f"viewer{viewer}@example.net", "confirmed": True})
        pin = re.fullmatch(r"/api/v2/pins/([0-9]+)", self.path)
        with self.lock:
            issued = self.pins.get(int(pin[1])) if pin else None
            if issued is None or issued[2] != self.headers.get("X-Plex-Client-Identifier"):
                return self.reply(404, {})
            code, token, _ = issued
            if not approval(code).is_file():
                return self.reply(200, {"authToken": None})
            self.approved_tokens[token] = int(approval(code).read_text())
        self.reply(200, {"authToken": token})


def serve():
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("/tmp/service.crt", "/tmp/service.key")
    with ThreadingHTTPServer(("0.0.0.0", 443), IdentityProvider) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        server.serve_forever()


def request(host, method, path, expected, headers=None, body=None):
    connection = HTTPConnection(host, 3000, timeout=20)
    try:
        connection.request(method, path, body, headers or {})
        response = connection.getresponse()
        content = response.read().decode()
        assert response.status == expected, f"{host} {method} {path} returned {response.status}, expected {expected}"
        return response.headers, content
    finally:
        connection.close()


def cookies(headers):
    jar = SimpleCookie()
    for value in headers.get_all("Set-Cookie", []):
        jar.load(value)
    return jar


CLIENT_IDS = set()


def signin(viewer, allowed):
    start, _ = request("portal", "POST", "/signin", 303, {"Origin": PORTAL_ORIGIN}, "")
    destination = urlsplit(start["Location"])
    assert (destination.scheme, destination.netloc, destination.path) == ("https", "app.plex.tv", "/auth")
    fields = parse_qs(destination.fragment.lstrip("?"))
    assert fields["forwardUrl"] == [PORTAL_ORIGIN + "/signin/plex"]
    # Each sign-in has a client identifier of its own.
    client = fields["clientID"][0]
    assert re.fullmatch("[a-f0-9]{32}", client) and client not in CLIENT_IDS, client
    CLIENT_IDS.add(client)
    signed_pin = cookies(start)[PIN_COOKIE]
    assert signed_pin["httponly"] and signed_pin["secure"]
    callback_headers = {"Cookie": f"{PIN_COOKIE}={signed_pin.value}"}
    # Only this fixture can approve a PIN. Following the callback before approval
    # must not establish a viewer session, even if the account has been admitted.
    waiting, _ = request("portal", "GET", "/signin/plex", 200, callback_headers)
    assert SESSION_COOKIE not in cookies(waiting)
    approval(fields["code"][0]).write_text(str(viewer))
    given_back = signed_out()
    back, body = request("portal", "GET", "/signin/plex", 303 if allowed else 403, callback_headers)
    # The token went back to plex.tv once the account was read, whatever the admission.
    assert signed_out() == given_back + 1
    # The PIN is spent: its cookie, sent again, starts nothing and asks plex.tv nothing.
    again, expired = request("portal", "GET", "/signin/plex", 200, callback_headers)
    assert SESSION_COOKIE not in cookies(again) and "Sign-in expired" in expired
    jar = cookies(back)
    if not allowed:
        assert SESSION_COOKIE not in jar
        assert "Your Plex account ID" in body and str(viewer) in body
        return None
    assert back["Location"] == "/"
    session = jar[SESSION_COOKIE]
    assert session["httponly"] and session["secure"] and session["samesite"] == "Lax"
    return f"{SESSION_COOKIE}={session.value}"


def rehearse_transfer():
    # No Seerr connector, manager or bridge exists in this installation.
    base = "/requests/migrations/seerr"
    rules = owner("/requests/policies")
    quota = {"quotaLimit": 0, "quotaDays": 7}
    sample = {"plexAccountId": "101", "quality": "hd", "admission": "individual", "at": "2026-01-05T00:00:00Z"}
    source = {"version": 1, "defaultPermissions": 288, "defaultQuotas": {"movie": quota, "tv": quota},
              "bridge": {"seasonsPerShow": 2, "approvePending": True, "exemptUsers": [1]},
              "users": [{"id": 1, "plexId": 303, "permissions": 2},
                        {"id": 7, "plexId": 101, "permissions": 1048864}]}
    payload = {"export": source, "enable": True, "samples": [
        dict(sample, media="movie"), dict(sample, media="seasons", seasons=[1, 2, 3])]}
    proposal = owner(base + "/preview", "POST", payload)
    assert proposal["history"] == proposal["inFlight"] == 0
    assert not proposal["plan"]["blockers"]
    movie, tv = proposal["samples"]
    assert movie["proposed"]["verdict"] == "automatic"
    assert tv["seerr"]["verdict"] == "review" and tv["proposed"]["verdict"] == "automatic"
    assert tv["proposed"]["keptSeasons"] == [1, 2]
    assert owner("/requests/policies") == rules
    body = {"input": payload, "revision": proposal["revision"], "previewHash": proposal["previewHash"],
            "acknowledge": proposal["plan"]["warnings"], "confirm": True}
    applied = owner(base + "/apply", "POST", body)
    assert owner(base + "/apply", "POST", body) == applied
    assert owner("/requests/policies")["enabled"]
    assert owner(VIEWERS) == [] and not owner("/requests/intents?scope=native")["items"]
    path = f"{base}/{applied['id']}"
    assert owner(path + "/history?after=0") == []
    rollback = {"revision": applied["appliedRevision"], "confirm": True}
    result = owner(path + "/rollback", "POST", rollback)
    restored = owner("/requests/policies")
    assert result["revertedRevision"] == restored["revision"]
    assert restored["policy"] == rules["policy"] and restored["enabled"] == rules["enabled"]
    assert owner(VIEWERS) == [] and not owner("/requests/updates?after=0")


def exercise():
    def ready():
        with urlopen("http://portal:3000/readyz", timeout=4) as response:
            return response.status == 200
    eventually("restricted portal readiness", ready)
    rehearse_transfer()
    alice, bob = 101, 202
    def set_access(viewer, allowed, name=None):
        payload = {"allowed": allowed}
        if name:
            payload["displayName"] = name
        row = owner(f"{VIEWERS}/{viewer}", "PUT", payload)
        assert row["plexAccountId"] == str(viewer) and row["allowed"] is allowed and row["source"] == "native"
        assert row in owner(VIEWERS)
        return row

    api = owner("/openapi.json")
    for path, method in [("/requests/cutover", "get"), (VIEWERS, "get"), (VIEWERS + "/{plex_account_id}", "put")]:
        responses = api["paths"]["/api/v1" + path][method]["responses"]
        assert "200" in responses and "403" in responses
    assert api["components"]["schemas"]["ViewerAccess"]["properties"]["plexAccountId"]["type"] == "string"
    assert owner(VIEWERS) == []
    preview = owner("/requests/cutover")
    assert len(preview["routes"]) == 4 and not any(r["ready"] for r in preview["routes"])
    assert preview["impact"]["individual"] == preview["impact"]["sessions"] == 0
    assert not preview["portal"]["singularrOnly"]
    signin(alice, False)
    key = owner("/keys", "POST", {"name": "Viewer access check", "grants": [{"area": "all"}]}, expected=201)["secret"]
    key_headers = {"Authorization": "Bearer " + key, "Content-Type": "application/json"}
    _, identity = request("workspace", "GET", "/api/v1/whoami", 200, key_headers)
    assert json.loads(identity)["kind"] == "key"
    request("workspace", "GET", "/api/v1" + VIEWERS, 403, key_headers)
    request("workspace", "GET", "/api/v1/requests/cutover", 403, key_headers)
    storage_path = "/api/v1/storage/preflight"
    request("workspace", "GET", storage_path, 200, key_headers)
    for area, expected in [("library", 200), ("processing", 403)]:
        scoped = owner("/keys", "POST", {"name": "Storage " + area,
                       "grants": [{"area": area, "actions": {}}]}, expected=201)["secret"]
        request("workspace", "GET", storage_path, expected, {"Authorization": "Bearer " + scoped})
    request("workspace", "PUT", f"/api/v1{VIEWERS}/{alice}", 403, key_headers, '{"allowed":true}')
    assert owner(VIEWERS) == []

    set_access(alice, True, "First viewer")
    set_access(bob, True, "Second viewer")
    first = signin(alice, True)
    second = signin(bob, True)
    request("portal", "GET", "/api/v1/requests/cutover", 404, {"Cookie": first})
    now = owner("/requests/cutover")
    assert now["impact"]["individual"] == now["impact"]["sessions"] == 2
    assert now["portal"]["revision"] == preview["portal"]["revision"]
    _, home = request("portal", "GET", "/", 200, {"Cookie": first})
    assert 'role="search"' in home and "Find a movie or show by its title" in home
    request("portal", "GET", "/api/v1" + VIEWERS, 404, {"Cookie": first})
    request("portal", "GET", "/api/v1/storage/preflight", 404, {"Cookie": first})
    form = urlencode({"seasons": 1, "episode": 1, "episode_id": 81})
    write_headers = {"Cookie": first, "Origin": PORTAL_ORIGIN, "Content-Type": "application/x-www-form-urlencoded"}
    _, picker = request("portal", "GET", "/show/42/season/1", 200, {"Cookie": first})
    assert 'name="episode_id" value="81"' in picker
    sent, _ = request("portal", "POST", "/show/42/request", 303, write_headers, form)
    assert sent["Location"].startswith("/requests?asked")
    _, receipts = request("portal", "GET", "/requests", 200, {"Cookie": first})
    assert "Fixture series" in receipts
    _, other = request("portal", "GET", "/requests", 200, {"Cookie": second})
    assert "Fixture series" not in other

    def processed():
        rows = owner("/requests/intents?scope=episode")["items"]
        return rows[0] if len(rows) == 1 and rows[0]["state"] != "new" else None
    row = eventually("the native episode to pass request intake", processed)
    assert row["state"] != "failed" and row["seasons"] == [1] and row["episode_number"] == 1
    assert row["seerr_user_id"] is None and row["outcome"]["would_send"] is None
    set_access(alice, False)
    for method, path, payload in [("GET", "/requests", None), ("POST", "/show/42/request", form)]:
        denied, _ = request("portal", method, path, 303, write_headers, payload)
        assert denied["Location"] == "/signin"
    signin(alice, False)
    assert "Fixture series" not in request("portal", "GET", "/requests", 200, {"Cookie": second})[1]
    set_access(alice, True, "First viewer")
    assert request("portal", "GET", "/requests", 303, {"Cookie": first})[0]["Location"] == "/signin"
    readmitted = signin(alice, True)
    assert readmitted != first
    assert "Fixture series" in request("portal", "GET", "/requests", 200, {"Cookie": readmitted})[1]


if __name__ == "__main__":
    if sys.argv[1:] == ["--serve"]:
        serve()
    elif sys.argv[1:] == ["--exercise"]:
        exercise()
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="singularr-native-viewers-") as folder:
            run(sys.argv[1], None, Path(folder), native_viewers=True)
    else:
        sys.exit("Usage: python3 tools/test_native_viewers.py IMAGE")
