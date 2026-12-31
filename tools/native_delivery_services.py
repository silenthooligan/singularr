"""Isolated HTTP answers for the Native request smoke. All media is synthetic."""
from email import policy
from email.parser import BytesParser
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from test_native_viewers import IdentityProvider
import json
import os
from pathlib import Path
import ssl
from threading import Lock, Thread
from urllib.parse import parse_qs, urlsplit

# Each add has a unique torrent identity. The second movie result must not
# be a replay of the refused first action.
UHD = os.environ.get("SINGULARR_TEST_MOVIE_4K") == "1"
RELEASES = {
    "1": ("Fixture.Film.1999.Extended.1080p.HDTV.x264-AAA", "movies"),
    "2": ("Fixture.Film.1999.Extended.1080p.WEB-DL.x265-BBB", "movies"),
    "3": ("Fixture.Series.S01E01.1080p.WEB-DL.x265-CCC", "tv"),
}
if UHD:
    RELEASES["1"] = ("Fixture.Film.1999.Extended.2160p.WEB-DL.HDR10.x265-AAA", "movies")
    RELEASES["2"] = ("Fixture.Film.1999.Extended.2160p.UHD.BluRay.HDR10.x265-BBB", "movies")
ROOT = Path("/downloads/complete")
LIBRARY = Path("/library")
SEASON = LIBRARY / "shows/Series/Fixture series (2021) {tvdb-702}/Season 01"
NEIGHBOR = SEASON / "Fixture.Series.S01E02.mkv"
FILM = LIBRARY / "movies/Films/Fixture Film (1999) {tmdb-603}"
STATE = Path("/tmp")
NEXT = STATE / "offer-replacement"
ADDS = STATE / "adds"
LOCK = Lock()
TORRENTS = {}


def magnet(key):
    return "magnet:?xt=urn:btih:" + key * 40


def feed(params):
    kind = params.get("t", [""])[0]
    ns = 'xmlns:torznab="http://torznab.com/schemas/2015/feed"'
    if kind == "caps":
        return ('<caps><limits max="50"/><searching><movie-search available="yes" supportedParams="tmdbid"/>'
                '<tv-search available="yes" supportedParams="tmdbid,q,season,ep"/></searching></caps>')
    movie = kind == "movie" and params.get("tmdbid") == ["603"]
    episode = (kind == "tvsearch" and (params.get("tmdbid") == ["42"] or params.get("q") == ["Fixture series"])
               and params.get("season") == ["1"] and params.get("ep") == ["1"])
    if not (movie or episode):
        return f'<rss {ns}><channel/></rss>'
    key = ("2" if NEXT.exists() else "1") if movie else "3"
    name, _ = RELEASES[key]
    return (f'<rss {ns}><channel><item><title>{name}</title><guid>fixture-{key}</guid>'
            f'<torznab:attr name="tmdbid" value="{603 if movie else 42}"/>'
            f'<torznab:attr name="seeders" value="10"/>'
            f'<enclosure url="{magnet(key)}" length="4194304" type="application/x-bittorrent"/>'
            '</item></channel></rss>')


def fields(content_type, data):
    envelope = f"Content-Type: {content_type}\r\nMIME-Version: 1.0\r\n\r\n".encode()
    body = BytesParser(policy=policy.default).parsebytes(envelope + data)
    return {p.get_param("name", header="content-disposition"): p.get_content() for p in body.iter_parts()}


def add(form):
    key = next((k for k in RELEASES if magnet(k) == form.get("urls")), None)
    if not key:
        return "Fails."
    name, category = RELEASES[key]
    assert form.get("category") == category
    with LOCK:
        with ADDS.open("a", encoding="ascii") as log:
            print(key, file=log)
        if key == "1":
            return "Fails."
        path = ROOT / (name + ".mkv")
        size = path.stat().st_size
        TORRENTS[key] = dict(hash=key * 40, name=name, category=category, tags=form.get("tags", ""),
                             state="uploading", progress=1, size=size, completed=size,
                             content_path=str(path), save_path=str(ROOT))
    return "Ok."


def metadata(path):
    if path == "/3/movie/603":
        return {"id": 603, "title": "Fixture Film", "release_date": "1999-03-31", "runtime": 1,
                "original_language": "en", "original_title": "Fixture Film", "genres": []}
    if path == "/3/tv/42":
        return {"id": 42, "name": "Fixture series", "first_air_date": "2021-01-01",
                "external_ids": {"tvdb_id": 702}, "status": "Ended", "seasons": [{"season_number": 1, "name": "Part One", "episode_count": 2}]}
    if path == "/3/tv/42/season/1":
        return {"id": 51, "season_number": 1, "name": "Part One", "air_date": "2021-01-01", "episodes": [
            {"id": 80 + n, "name": f"Episode {n}", "season_number": 1, "episode_number": n,
             "air_date": f"2021-01-0{n}"} for n in (1, 2)]}
    if path == "/3/tv/42/season/1/episode/1/external_ids":
        return {"id": 81, "tvdb_id": 801}
    if path == "/3/tv/42/external_ids":
        return {"id": 42, "tvdb_id": 702}
    return None


def part(file, number):
    width, height = (3840, 2160) if UHD and number == 601 else (192, 108)
    return [{"width":width, "height":height, "Part": [{"id": number, "file": str(file), "size": file.stat().st_size,
                       "key": f"/library/parts/{number}/1/file.mkv", "exists": 1, "accessible": 1,
                       "Stream": [{"streamType": 1, "index": 0, "codec": "mpeg4", "bitDepth": 8},
                                  {"streamType": 3, "index": 1, "external": False, "language": "English", "languageCode": "eng", "codec": "srt"}]}]}]


def plex(path, query):
    if path in ("/", "/identity"):
        return {"machineIdentifier": "delivery-fixture", "friendlyName": "Fixture Plex", "version": "1.42.0"}
    if path == "/library/sections":
        return {"size": 2, "Directory": [
            {"key": "1", "title": "Films", "type": "movie", "Location": [{"path": "/library/movies/Films"}]},
            {"key": "2", "title": "Series", "type": "show", "Location": [{"path": "/library/shows/Series"}]}]}
    series = {"type": "show", "ratingKey": "90", "title": "Fixture series", "year": 2021,
              "Guid": [{"id": "tmdb://42"}, {"id": "tvdb://702"}]}
    # An existing episode belongs to this season. The two new files are listed only at the
    # end, the movie as another cut: nothing Singularr decides may wait for this listing.
    movies, episodes = [], []
    for file in sorted(LIBRARY.rglob("*.mkv")):
        if file.parent == FILM:
            if (STATE / "list-movie").is_file():
                movies.append({"type": "movie", "ratingKey": "60", "title": "Fixture Film", "year": 1999,
                               "editionTitle": "Unrated",
                               "Guid": [{"id": "tmdb://603"}], "Media": part(file, 601)})
        elif file == NEIGHBOR or (file.parent == SEASON and " - S01E01 - " in file.name):
            n = 2 if file == NEIGHBOR else 1
            if n == 2 or (STATE / "list-show").is_file():
                episodes.append({"type": "episode", "ratingKey": str(90+n), "grandparentRatingKey": "90",
                                 "parentIndex": 1, "index": n, "title": f"Episode {n}",
                                 "Guid": [{"id": f"tmdb://{80+n}"}, {"id": f"tvdb://{800+n}"}],
                                 "Media": part(file, 800+n)})
    series["leafCount"] = len(episodes)
    if path == "/library/sections/1/all":
        rows = movies
    elif path == "/library/sections/2/all":
        rows = episodes if query.get("type") == ["4"] else [series]
    elif path in ("/library/metadata/90/allLeaves", "/library/metadata/90/children"):
        rows = episodes
    elif path.startswith("/library/metadata/"):
        rows = [r for r in [series, *movies, *episodes] if r["ratingKey"] == path.rsplit("/", 1)[1]]
    elif path in ("/status/sessions", "/status/sessions/history/all", "/accounts", "/devices"):
        rows = []
    else:
        return None
    return {"size": len(rows), "totalSize": len(rows), "offset": 0, "Metadata": rows}


class Services(IdentityProvider):
    def reply(self, status, data, mime="application/json"):
        payload = (json.dumps(data) if mime == "application/json" else data).encode()
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        if self.server.server_port == 443 and self.headers.get("Host") == "plex.tv":
            return super().do_GET()
        address = urlsplit(self.path)
        path, query = address.path, parse_qs(address.query)
        port = self.server.server_port
        data = None
        if port == 443 and self.headers.get("Authorization") == "Bearer " + os.environ["TMDB_FIXTURE"]:
            data = metadata(path)
        elif port == 32400 and self.headers.get("X-Plex-Token") == os.environ["PLEX_FIXTURE"]:
            listing = plex(path, query)
            if listing is not None:
                data = {"MediaContainer": listing}
        elif port == 9696 and path == "/torrent/api":
            return self.reply(200, feed(query), "application/xml")
        elif port == 8081 and path == "/api" and query.get("apikey") == [os.environ["SAB_FIXTURE"]]:
            mode = query.get("mode", [""])[0]
            data = {"version": {"version": "4.5.0"},
                    "get_cats": {"categories": ["*", "movies", "tv"]},
                    "queue": {"queue": {"slots": []}},
                    "history": {"history": {"slots": []}},
                    "fullstatus": {"status": {"completedir": str(ROOT)}}}.get(mode)
        elif port == 8080:
            if path == "/api/v2/torrents/info":
                hashes = query.get("hashes", [""])[0].lower().split("|")
                with LOCK:
                    data = [v.copy() for v in TORRENTS.values() if hashes == [""] or v["hash"] in hashes]
            elif path == "/api/v2/torrents/categories":
                data = {c: {"name": c, "savePath": str(ROOT)} for c in ("movies", "tv")}
            elif path == "/api/v2/app/version":
                return self.reply(200, "v5.0.0", "text/plain")
            elif path == "/api/v2/app/defaultSavePath":
                return self.reply(200, str(ROOT), "text/plain")
            elif path == "/api/v2/sync/maindata":
                data = {"server_state": {"free_space_on_disk": 40000000000}}
            elif path == "/api/v2/app/preferences":
                data = {"save_path": str(ROOT)}
        return self.reply(404 if data is None else 200, data)

    def do_POST(self):
        if self.server.server_port == 443:
            return super().do_POST()
        if self.server.server_port != 8080:
            return self.reply(404, {})
        form = fields(self.headers["Content-Type"], self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/api/v2/torrents/add":
            return self.reply(200, add(form), "text/plain")
        if self.path == "/api/v2/torrents/deleteTags":
            with LOCK:
                for t in TORRENTS.values():
                    t["tags"] = ",".join(tag for tag in t["tags"].split(",") if tag != form["tags"])
            return self.reply(200, "", "text/plain")
        return self.reply(404, {})

    def log_message(self, *_):
        pass


class RequestSite(BaseHTTPRequestHandler):
    """The HTTPS proxy in front of the request site: a real browser's headers reach it unchanged."""

    def forward(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        site = HTTPConnection("portal", 3000, timeout=20)
        try:
            site.request(self.command, self.path, body or None, dict(self.headers))
            answer = site.getresponse()
            content = answer.read()
        finally:
            site.close()
        self.send_response(answer.status)
        for name, value in answer.getheaders():
            if name.lower() not in ("connection", "content-length", "transfer-encoding"):
                self.send_header(name, value)
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    do_GET = do_POST = forward

    def log_message(self, *_):
        pass


def serve():
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("/tmp/service.crt", "/tmp/service.key")
    for port, handler in ((8080, Services), (8081, Services), (9696, Services), (32400, Services),
                          (8443, RequestSite), (443, Services)):
        server = ThreadingHTTPServer(("", port), handler)
        if port in (443, 8443):
            server.socket = context.wrap_socket(server.socket, server_side=True)
        if port == 443:
            server.serve_forever()
        else:
            Thread(target=server.serve_forever, daemon=True).start()


if __name__ == "__main__":
    serve()
