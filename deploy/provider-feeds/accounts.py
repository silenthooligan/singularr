"""Provider-specific account settings. The web app uses a local Unix socket."""
import json
import os
import re
import socketserver
import sqlite3
import stat
import threading
from contextlib import closing
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.error import HTTPError, URLError

from providers import RECENT, SEARCH_FIELDS
from Cryptodome.Cipher import AES
from bs4 import BeautifulSoup


class AccountError(Exception):
    def __init__(self, status, message):
        self.status, self.message = status, message


def validate_cookie(value):
    if not isinstance(value, str):
        raise AccountError(400, "Enter a session cookie.")
    value = value.strip(" ").removesuffix(";").rstrip(" ")
    if (not value or len(value) > 8192 or not value.isascii() or
            any(ord(c) < 32 or ord(c) == 127 for c in value) or
            value.lower().startswith(("cookie:", "set-cookie:")) or
            any(not re.fullmatch(r"[!#$%&'*+.^_|`~0-9A-Za-z-]+=[^;]*", pair.strip()) for pair in value.split(";"))):
        raise AccountError(400, "Enter cookie name=value pairs separated by semicolons.")
    return value


def inherited(route):
    if "cookieFile" not in route:
        return None
    path = Path("/run/provider-secrets") / route["cookieFile"]
    try:
        return validate_cookie(path.read_text().strip())
    except (FileNotFoundError, AccountError):
        return None


class Accounts:
    def __init__(self, directory, routes):
        folder = Path(directory)
        folder.mkdir(mode=0o700, exist_ok=True)
        self.routes, self.db = routes, folder / "accounts.sqlite"
        key = folder / "account.key"
        if not key.exists() and not self.db.exists():
            # Publish the complete key before another worker can open it.
            tmp = folder / (".key-" + os.urandom(12).hex())
            try:
                with tmp.open("xb") as f:
                    os.fchmod(f.fileno(), 0o600)
                    f.write(os.urandom(32))
                    f.flush()
                    os.fsync(f.fileno())
                try:
                    os.link(tmp, key)
                except FileExistsError:
                    pass
            finally:
                tmp.unlink(missing_ok=True)
        self.key = key.read_bytes()
        if len(self.key) != 32 or stat.S_IMODE(key.stat().st_mode) & 0o077:
            raise ValueError("Invalid provider account key")
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("CREATE TABLE IF NOT EXISTS account (name TEXT, origin TEXT, revision INTEGER NOT NULL, mode TEXT NOT NULL, token BLOB, free INTEGER NOT NULL, PRIMARY KEY(name,origin))")

    def crypt(self, name, origin, cookie=None, blob=None):
        nonce = blob[:12] if blob is not None else os.urandom(12)
        cipher = AES.new(self.key, AES.MODE_GCM, nonce=nonce)
        cipher.update(json.dumps([name, origin]).encode())
        if blob is not None:
            return cipher.decrypt_and_verify(blob[28:], blob[12:28]).decode()
        ciphertext, tag = cipher.encrypt_and_digest(cookie.encode())
        return nonce + tag + ciphertext

    def settings(self, name):
        route = self.routes[name]
        origin = route["origin"].rstrip("/")
        with closing(sqlite3.connect(self.db)) as db:
            row = db.execute("SELECT revision,mode,token,free FROM account WHERE name=? AND origin=?", (name, origin)).fetchone()
        revision, mode, token, free = row or (0, "file", None, False)
        if mode == "saved":
            cookie = self.crypt(name, origin, blob=token)
        elif mode == "file":
            cookie = inherited(route)
        else:
            cookie = None
        return revision, mode, cookie, bool(free)

    def view(self, name):
        route = self.routes[name]
        auth = route["adapter"] == "torrenting"
        rev, mode, cookie, free = self.settings(name) if auth else (0, "none", None, False)
        return {"route": name, "adapter": route["adapter"], "origin": route["origin"], "revision": rev,
                "searchFields": SEARCH_FIELDS.get(route["adapter"], []),
                "supportsRecent": route["adapter"] in RECENT, "supportsAnnounce": route["adapter"]=="nyaasi",
                "authentication": "sessionCookie" if auth else "none", "credentialSet": bool(cookie),
                "inherited": bool(cookie) and mode == "file", "freeleechOnly": free}

    def change(self, name, data, test, verify):
        route = self.routes.get(name)
        if not route or route["adapter"] != "torrenting":
            raise AccountError(404, "This provider has no editable tracker account.")
        if (not isinstance(data, dict) or set(data) - {"revision","cookie","clearCookie","freeleechOnly"}
                or type(data.get("revision")) is not int or type(data.get("clearCookie", False)) is not bool
                or type(data.get("freeleechOnly", False)) is not bool):
            raise AccountError(400, "Invalid tracker account settings.")
        rev, mode, old, free = self.settings(name)
        if rev != data["revision"]:
            raise AccountError(409, "Tracker account changed. Reopen it before saving.")
        clear = data.get("clearCookie", False)
        if clear and ("cookie" in data or test):
            raise AccountError(400, "Choose either replacement or removal.")
        cookie = validate_cookie(data["cookie"]) if "cookie" in data else old
        if test or "cookie" in data:
            if not cookie:
                raise AccountError(400, "Enter a session cookie to test the account.")
            verify(route, cookie)
        if test:
            return self.view(name)
        mode = "none" if clear else "saved" if "cookie" in data else mode
        origin = route["origin"].rstrip("/")
        token = self.crypt(name, origin, cookie=cookie) if mode == "saved" else None
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("BEGIN IMMEDIATE")
            row = db.execute("SELECT revision FROM account WHERE name=? AND origin=?", (name, origin)).fetchone()
            if (row[0] if row else 0) != rev:
                raise AccountError(409, "Tracker account changed. Reopen it before saving.")
            db.execute("INSERT OR REPLACE INTO account VALUES (?,?,?,?,?,?)",
                       (name, origin, rev + 1, mode, token, int(data.get("freeleechOnly", free))))
            db.commit()
        return self.view(name)


class Control(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send_json(self, code, data):
        content = json.dumps(data).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def handle_request(self):
        try:
            store = self.server.accounts
            if self.command == "GET" and self.path == "/accounts":
                return self.send_json(200, [store.view(name) for name in sorted(store.routes)])
            match = re.fullmatch(r"/accounts/([a-z0-9_-]{1,64})(/test)?", self.path)
            if not match or self.command != ("POST" if match[2] else "PUT"):
                raise AccountError(404, "Unknown account operation.")
            size = int(self.headers.get("Content-Length", "-1"))
            if not 0 < size <= 12000:
                raise AccountError(400, "Invalid tracker account request.")
            data = json.loads(self.rfile.read(size))
            self.send_json(200, store.change(match[1], data, bool(match[2]), self.server.verify))
        except AccountError as e:
            self.send_json(e.status, {"detail": e.message})
        except HTTPError as e:
            code = 422 if e.code in (401, 403) else 429 if e.code == 429 else 502
            self.send_json(code, {"detail": "Tracker rate limited the request." if code == 429 else "Tracker refused the account check."})
        except (OSError, URLError, sqlite3.Error, ValueError, KeyError, TypeError):
            self.send_json(502, {"detail": "Could not verify the tracker account or access its settings."})

    do_GET = do_POST = do_PUT = handle_request


def serve(path, accounts, verify):
    class SocketServer(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
        daemon_threads = True
    sock = Path(path)
    if sock.is_socket():
        sock.unlink()
    server = SocketServer(str(sock), Control)
    sock.chmod(0o660)
    server.accounts, server.verify = accounts, verify
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def confirmed_login(data):
    page = BeautifulSoup(data, "html.parser")
    if not page.select_one('a[href="/logout.php"], a[href="logout.php"]'):
        raise AccountError(422, "Torrenting did not confirm this session. Sign in to the tracker and enter a current cookie.")
