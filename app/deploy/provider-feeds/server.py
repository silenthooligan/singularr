"""Serve provider-specific Native search as Torznab inside the acquisition VPN."""
import gzip
import hashlib
import http.client
import io
import json
import os
import re
import sqlite3
from contextlib import closing
import threading
import xml.etree.ElementTree as ET
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import parse_qs, quote, urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener

from announces import Announcements
from providers import ADAPTERS, RECENT, parse, search_options, search_path
from accounts import AccountError, Accounts, confirmed_login, inherited, serve

CAPACITY = threading.BoundedSemaphore(8)
MAX_BODY = 3 * 1024 * 1024
NAMESPACE = "http://torznab.com/schemas/2015/feed"
ET.register_namespace("torznab", NAMESPACE)


def load_routes(path):
    routes = json.loads(Path(path).read_text())
    if not isinstance(routes, dict) or len(routes) > 128:
        raise ValueError("Invalid provider list")
    for name, route in routes.items():
        origin = urlsplit(route["origin"])
        if (not re.fullmatch(r"[a-z0-9_-]{1,64}", name) or route["adapter"] not in ADAPTERS
                or origin.scheme != "https" or not origin.hostname or origin.username is not None
                or origin.password is not None or origin.path not in ("", "/") or origin.query
                or origin.fragment or set(route) - {"adapter", "origin", "cookieFile"}):
            raise ValueError("Invalid provider configuration")
        if "cookieFile" in route and not re.fullmatch(r"[a-z0-9_-]+\.cookie", route["cookieFile"]):
            raise ValueError("Invalid credential filename")
    return routes


class SameOrigin(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        old, new = urlsplit(req.full_url), urlsplit(newurl)
        if (old.scheme, old.netloc) != (new.scheme, new.netloc):
            raise ValueError("Provider redirected to another origin")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def vpn_ready():
    if not Path("/sys/class/net/tun0/ifindex").is_file():
        return False
    conn = http.client.HTTPConnection("127.0.0.1", 9999, timeout=1)
    try:
        conn.request("GET", "/")
        return conn.getresponse().status == 200
    except (OSError, http.client.HTTPException):
        return False
    finally:
        conn.close()


def read_body(response):
    raw = response.read(MAX_BODY + 1)
    if len(raw) > MAX_BODY:
        raise ValueError("Provider response too large")
    if response.headers.get("Content-Encoding", "").lower() == "gzip":
        with gzip.GzipFile(fileobj=io.BytesIO(raw)) as stream:
            raw = stream.read(MAX_BODY + 1)
        if len(raw) > MAX_BODY:
            raise ValueError("Provider response too large")
    return raw


def provider_request(route, path, cookie, validators=None):
    headers = {"User-Agent": "Singularr/Native-Indexer", "Accept": "*/*", "Accept-Encoding": "gzip, identity"}
    headers.update(validators or {})
    if cookie:
        headers["Cookie"] = cookie
    url = route["origin"].rstrip("/") + "/" + path
    req = Request(url, headers=headers)
    opener = build_opener(ProxyHandler({}), SameOrigin())
    return opener.open(req, timeout=7)


def provider_read(route, path, cookie):
    with provider_request(route,path,cookie) as response:
        return read_body(response)


def recent_snapshot(route, source, folder):
    key = (source, route["origin"], route["adapter"])
    with closing(sqlite3.connect(Path(folder) / "snapshots.sqlite")) as db:
        db.execute("""CREATE TABLE IF NOT EXISTS snapshots(source TEXT, origin TEXT, adapter TEXT, etag TEXT,
            modified TEXT, document BLOB NOT NULL, PRIMARY KEY(source,origin,adapter))""")
        old = db.execute("SELECT etag,modified,document FROM snapshots WHERE source=? AND origin=? AND adapter=?",key).fetchone()
        headers = {}
        if old:
            for name, value in zip(("If-None-Match","If-Modified-Since"),old[:2]):
                if value and len(value)<=512 and value.isascii() and not any(ord(c)<32 or ord(c)==127 for c in value):
                    headers[name]=value
        try:
            with provider_request(route,RECENT[route["adapter"]],None,headers) as response:
                result=parse(route["adapter"],read_body(response))
                doc=feed(source,result,2000)
                db.execute("INSERT OR REPLACE INTO snapshots VALUES(?,?,?,?,?,?)",
                    (*key,response.headers.get("ETag"),response.headers.get("Last-Modified"),ET.tostring(doc,encoding="utf-8")))
                db.commit()
                return doc
        except HTTPError as exc:
            if exc.code==304 and old and headers:
                return ET.fromstring(old[2])
            raise


def verify_account(route, cookie):
    if not vpn_ready():
        raise AccountError(503, "The acquisition VPN is unavailable.")
    confirmed_login(provider_read(route, "t", cookie))


def fetch(route, term, limit):
    adapter = route["adapter"]
    cookie = route["_cookie"] if "_cookie" in route else inherited(route)
    if adapter == "torrenting" and not cookie:
        raise AccountError(403, "Tracker session required.")
    options=route.get("_options",{})
    path = search_path(adapter, term, limit, options)
    if adapter == "torrenting" and route.get("_freeleech"):
        path += "&free=on"
    return parse(adapter, provider_read(route, path, cookie),options)


def caps(adapter):
    root = ET.Element("caps")
    ET.SubElement(root, "limits", max="50", default="30")
    searching = ET.SubElement(root, "searching")
    ET.SubElement(searching, "movie-search", available="yes", supportedParams="q")
    ET.SubElement(searching, "tv-search", available="no" if adapter == "yts" else "yes", supportedParams="q,season,ep")
    return root


# Public trackers named in a magnet made from a hash, for a client that finds no peers by DHT alone.
TRACKERS = ("udp://tracker.opentrackr.org:1337/announce", "udp://open.stealth.si:80/announce",
            "udp://tracker.torrent.eu.org:451/announce")


def magnet(title, torrent):
    """A provider's own magnet link, or one made from its info hash. None for anything else."""
    text = str(torrent or "").strip()
    found = re.match(r"(?i)magnet:\?(?:[^#]*&)?xt=urn:btih:([0-9a-f]{40}|[a-z2-7]{32})(?:&|$)", text)
    if found:
        if len(text) <= 8192 and text.isascii() and text.isprintable() and " " not in text:
            return text, found[1]
        text = found[1]
    if re.fullmatch(r"[0-9A-Fa-f]{40}", text) and text.strip("0"):
        names = "".join("&tr=" + quote(t, safe="") for t in TRACKERS)
        return f"magnet:?xt=urn:btih:{text}&dn={quote(title[:300], safe='')}{names}", text
    return None


def feed(source, rows, limit):
    root = ET.Element("rss", version="2.0")
    channel = ET.SubElement(root, "channel")
    ET.SubElement(channel, f"{{{NAMESPACE}}}response", total=str(len(rows)), offset="0")
    for entry in rows[:limit]:
        title, size, imdb, provider_id = entry[:4]
        seeders = getattr(entry,"seeders",None)
        if not isinstance(title, str) or not title.strip():
            continue
        item = ET.SubElement(channel, "item")
        identity = [source, str(provider_id)] if provider_id else [source, title, size, imdb]
        digest = hashlib.sha256(json.dumps(identity, ensure_ascii=False).encode()).hexdigest()
        ET.SubElement(item, "guid", isPermaLink="false").text = "urn:singularr:" + digest
        ET.SubElement(item, "title").text = re.sub(r"[^\x20-\uD7FF\uE000-\uFFFD\U00010000-\U0010ffff]", "", title.strip())[:700]
        if size is not None:
            ET.SubElement(item, "size").text = str(size)
        if seeders is not None and re.fullmatch(r"[0-9]{1,9}",str(seeders)):
            ET.SubElement(item,f"{{{NAMESPACE}}}attr",name="seeders",value=str(seeders))
        if imdb and re.fullmatch(r"(?:tt)?[0-9]{5,12}", str(imdb)):
            ET.SubElement(item, f"{{{NAMESPACE}}}attr", name="imdbid", value=str(imdb).removeprefix("tt"))
        link = magnet(title.strip(), getattr(entry, "torrent", None))
        if link:
            ET.SubElement(item, f"{{{NAMESPACE}}}attr", name="magneturl", value=link[0])
            ET.SubElement(item, f"{{{NAMESPACE}}}attr", name="infohash", value=link[1])
    return root


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, status, body=None, retry=None):
        raw = ET.tostring(body, encoding="utf-8", xml_declaration=True) if body is not None else b""
        self.send_response(status)
        self.send_header("Content-Type", "application/xml")
        self.send_header("Cache-Control", "no-store")
        if retry and len(retry)<90 and retry.isascii() and not any(ord(c)<32 for c in retry):
            self.send_header("Retry-After", retry)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        target = urlsplit(self.path)
        match = re.fullmatch(r"/providers/([a-z0-9_-]{1,64})", target.path)
        if not match or match[1] not in self.server.routes:
            return self.answer(404)
        route = self.server.routes[match[1]]
        try:
            args = parse_qs(target.query, strict_parsing=True, max_num_fields=8, keep_blank_values=True)
            if args.get("t")==["announcements"] and route["adapter"]=="nyaasi" and hasattr(self.server,"announcements"):
                if set(args)-{"t","since","limit"} or any(len(v)!=1 for v in args.values()):
                    return self.answer(400)
                since, limit = int(args.get("since", ["0"])[0]), int(args.get("limit", ["50"])[0])
                if not 0 <= since < 2**63 or not 1 <= limit <= 200:
                    return self.answer(400)
                rows, cursor, epoch, state, gap = self.server.announcements.page(since, limit)
                doc = feed(match[1],rows,limit)
                ET.SubElement(doc.find("channel"), "delivery", cursor=str(cursor), epoch=epoch, state=state, gap=str(int(gap)))
                return self.answer(200,doc)
            if args.get("t")==["search"] and route["adapter"] in RECENT:
                if set(args)-{"t","offset","limit"} or any(len(v)!=1 for v in args.values()):
                    return self.answer(400)
                offset, limit = int(args.get("offset",["0"])[0]), int(args.get("limit",["50"])[0])
                if offset < 0 or not 1 <= limit <= 200:
                    return self.answer(400)
                if not vpn_ready(): return self.answer(503)
                if offset: return self.answer(200,feed(match[1],[],limit))
                if not CAPACITY.acquire(blocking=False): return self.answer(429)
                try:
                    if getattr(self.server, "snapshot_folder", None):
                        return self.answer(200,recent_snapshot(route,match[1],self.server.snapshot_folder))
                    result=parse(route["adapter"],provider_read(route,RECENT[route["adapter"]],None))
                    return self.answer(200,feed(match[1],result,2000))
                except HTTPError as exc:
                    return self.answer(exc.code if exc.code in (401,403,429) else 502,retry=exc.headers.get("Retry-After") if exc.headers else None)
                except (OSError,ValueError,ET.ParseError):
                    return self.answer(502)
                finally: CAPACITY.release()
            if set(args) - {"t", "q", "limit", "season", "ep", "sgopt"} or any(len(v) != 1 for v in args.values()):
                return self.answer(400)
            mode = args["t"][0]
            if not vpn_ready():
                return self.answer(503)
            if mode == "caps" and len(args) == 1:
                return self.answer(200, caps(route["adapter"]))
            if mode not in ("movie", "tvsearch") or (mode == "tvsearch" and route["adapter"] == "yts"):
                return self.answer(400)
            route = {**route,"_options":search_options(route["adapter"],args.get("sgopt",[""])[0])}
            term = args["q"][0].strip()
            limit = int(args.get("limit", ["30"])[0])
            if not term or len(term) > 400 or not 1 <= limit <= 50:
                return self.answer(400)
            if mode == "tvsearch":
                season, ep = int(args["season"][0]), int(args["ep"][0])
                if not 0 <= season <= 10000 or not 1 <= ep <= 10000:
                    return self.answer(400)
                term += f" S{season:02d}E{ep:02d}"
        except (KeyError, ValueError):
            return self.answer(400)
        if not CAPACITY.acquire(blocking=False):
            return self.answer(429)
        try:
            if getattr(self.server, "accounts", None) and route["adapter"] == "torrenting":
                _, _, cookie, free = self.server.accounts.settings(match[1])
                route = {**route, "_cookie": cookie, "_freeleech": free}
            result = fetch(route, term, limit)
            self.answer(200, feed(match[1], result, limit))
        except AccountError as exc:
            self.answer(exc.status)
        except HTTPError as exc:
            self.answer(exc.code if exc.code in (401, 403, 429) else 502,retry=exc.headers.get("Retry-After") if exc.headers else None)
        except (TimeoutError, URLError, OSError, EOFError, ValueError, TypeError, KeyError, ET.ParseError, http.client.HTTPException):
            self.answer(502)
        finally:
            CAPACITY.release()


if __name__ == "__main__":
    routes = load_routes(os.environ.get("PROVIDER_CONFIG", "/config/providers.json"))
    server = ThreadingHTTPServer((os.environ.get("PROVIDER_BIND", "127.0.0.1"), 8790), Handler)
    server.routes = routes
    if path := os.environ.get("PROVIDER_ACCOUNT_SOCKET"):
        server.accounts = Accounts(os.environ.get("PROVIDER_ACCOUNT_STATE", "/var/lib/provider-feeds"), routes)
        server.snapshot_folder = os.environ.get("PROVIDER_ACCOUNT_STATE", "/var/lib/provider-feeds")
        serve(path, server.accounts, verify_account)
        if any(route["adapter"] == "nyaasi" for route in routes.values()):
            server.announcements = Announcements(os.environ.get("PROVIDER_ACCOUNT_STATE", "/var/lib/provider-feeds"), vpn_ready)
    server.serve_forever()
