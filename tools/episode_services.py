"""Sonarr, Plex and metadata HTTP fixtures for the packaged episode test."""
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import ssl
from threading import Lock, Thread
from urllib.parse import parse_qs, urlsplit

# The viewer selected TMDB S01E01. The two native libraries order that same
# episode as S03E07. A second file has the requested ordinal but different IDs.
SOURCE = Path("/downloads/queue-one/Fixture.S03E07.mkv")
DEST = Path("/library/Season 03/Fixture.S03E07.mkv")
NEIGHBOR = SOURCE.with_name("Fixture.S01E01.mkv")
REPLACEMENT = SOURCE.with_name("Other.Edition.S01E01.mkv")
INDEXED = Path("/tmp/plex-scan-complete")
RECEIPT = Path("/tmp/manager-commands")
LOCK = Lock()
# The same identified media may have a different season ordering in Sonarr and Plex.
VIEWER_SEASON = int(os.environ.get("FIXTURE_VIEWER_SEASON", "1"))
SEASON_NAMES = {0: "Winter anthology", 1: "Part One"}



def episode(n):
    return {"id": 70 + n, "tvdbId": 800 + n, "seriesId": 7, "seasonNumber": 3 if n == 1 else 1, "episodeNumber": 7 if n == 1 else 1,
            "hasFile": n == 1 and DEST.is_file(), "episodeFileId": 81 if n == 1 and DEST.is_file() else 0,
            "monitored": True, "title": f"Episode {n}"}


def offer(path, n):
    return {"series": {"id": 7}, "episodes": [{"id": 70 + n, "tvdbId": 800 + n}], "seasonNumber": 3 if n == 1 else 1,
            "path": str(path), "size": path.stat().st_size, "downloadId": "queue-one",
            "quality": {"quality": {"id": 3, "name": "WEBDL-1080p"}, "revision": {"version": 1, "real": 0}},
            "rejections": [], "languages": [], "releaseType": "singleEpisode"}


def manager(path, query):
    if path == "/api/v3/system/status":
        return {"version": "4.0.0", "instanceName": "Sonarr", "appName": "Sonarr"}
    if path == "/api/v3/series":
        return [{"id": 7, "tmdbId": 42, "tvdbId": 702, "title": "Fixture series", "path": "/library",
                 "seasons": [{"seasonNumber": 1, "monitored": True}], "monitored": True}]
    if path == "/api/v3/episode":
        return [episode(n) for n in (1, 2)] if query.get("seriesId") == ["7"] else []
    if path == "/api/v3/queue":
        records = [{"id": 10, "seriesId": 7, "episodeId": 71, "downloadId": "queue-one", "title": "Fixture S03E07",
                    "status": "completed", "trackedDownloadState": "importPending", "trackedDownloadStatus": "warning",
                    "size": SOURCE.stat().st_size, "sizeleft": 0, "protocol": "torrent", "downloadClient": "Fixture"}]
        return {"page": 1, "pageSize": 100, "totalRecords": len(records), "records": records}
    if path == "/api/v3/manualimport":
        return [offer(REPLACEMENT if REPLACEMENT.exists() else SOURCE, 1), offer(NEIGHBOR, 2)] if query.get("downloadId") == ["queue-one"] else []
    if path == "/api/v3/episodefile":
        return [{"id": 81, "seriesId": 7, "seasonNumber": 3, "size": DEST.stat().st_size, "episodeNumbers": [7],
                 "path": str(DEST), "relativePath": "Season 03/Fixture.S03E07.mkv",
                 "dateAdded": datetime.fromtimestamp(DEST.stat().st_mtime, timezone.utc).isoformat(timespec="seconds")}] if DEST.is_file() else []
    if path == "/api/v3/command/100":
        return {"id": 100, "name": "ManualImport", "status": "completed", "result": "successful"}
    if path == "/api/v3/history" and DEST.is_file() and query.get("episodeId") == ["71"] and query.get("downloadId") == ["queue-one"]:
        return {"page": 1, "pageSize": 100, "totalRecords": 1, "records": [{
            "eventType": "downloadFolderImported", "seriesId": 7, "episodeId": 71, "downloadId": "queue-one",
            "date": datetime.fromtimestamp(DEST.stat().st_mtime, timezone.utc).isoformat(timespec="seconds"),
            "data": {"fileId": "81", "droppedPath": str(SOURCE)}}]}
    if path.startswith("/api/v3/history") or path == "/api/v3/wanted/missing":
        return {"page": 1, "pageSize": 100, "totalRecords": 0, "records": []}
    if path == "/api/v3/rootfolder":
        return [{"id": 1, "path": "/library", "accessible": True, "freeSpace": 536870912}]
    if path == "/api/v3/remotepathmapping":
        if VIEWER_SEASON == 0:
            return [{"id": 1, "host": "fixture-downloader", "remotePath": "/completed/series", "localPath": "/downloads"}]
        return []
    if path in ("/api/v3/qualityprofile", "/api/v3/calendar", "/api/v3/customformat", "/api/v3/tag"):
        return []
    return None


def plex(path, query):
    series = {"type": "show", "ratingKey": "90", "title": "Fixture series", "Guid": [{"id": "tmdb://42"}, {"id": "tvdb://702"}]}
    leaf = {"type": "episode", "ratingKey": "91", "grandparentRatingKey": "90", "parentIndex": 3, "index": 7,
            "Guid": [{"id": "tmdb://81"}, {"id": "tvdb://801"}]}
    if path == "/":
        return {"machineIdentifier": "episode-fixture", "friendlyName": "Fixture Plex", "version": "1.42.0"}
    if path == "/library/sections":
        return {"size": 1, "Directory": [{"key": "2", "title": "Series", "type": "show", "agent": "tv.plex.agents.series"}]}
    if path == "/library/sections/2/all":
        rows = [series]
    elif path == "/library/metadata/90/allLeaves":
        neighbor = {**leaf, "ratingKey": "92", "parentIndex": 1, "index": 1, "Guid": [{"id": "tmdb://82"}, {"id": "tvdb://802"}]}
        rows = [neighbor, leaf] if INDEXED.exists() and DEST.is_file() else [neighbor]
    elif path == "/library/metadata/91" and query.get("checkFileAvailability") == ["1"] and INDEXED.exists() and DEST.is_file():
        rows = [{**leaf, "Media": [{"Part": [{"id": 101, "size": DEST.stat().st_size, "key": "/library/parts/101/1/file.mkv",
                                             "exists": True, "accessible": True}]}]}]
    elif path in ("/status/sessions", "/status/sessions/history/all", "/accounts", "/devices"):
        rows = []
    else:
        return None
    return {"size": len(rows), "totalSize": len(rows), "Metadata": rows}


class Services(BaseHTTPRequestHandler):
    def reply(self, status, data):
        payload = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        url = urlsplit(self.path)
        path, query = url.path, parse_qs(url.query)
        if self.server.server_port == 32400 and self.headers.get("X-Plex-Token") == os.environ["PLEX_FIXTURE"]:
            result = plex(path, query)
            result = {"MediaContainer": result} if result is not None else None
        elif self.server.server_port == 8989 and self.headers.get("X-Api-Key") == os.environ["SONARR_FIXTURE"]:
            result = manager(path, query)
        elif self.server.server_port == 443 and self.headers.get("Authorization") == "Bearer " + os.environ["TMDB_FIXTURE"]:
            if path == "/3/tv/42":
                result = {"id": 42, "name": "Fixture series", "first_air_date": "2021-01-01",
                          "seasons": [{"season_number": number, "name": name, "episode_count": 2}
                                      for number, name in SEASON_NAMES.items()]}
            elif path in {f"/3/tv/42/season/{n}/episode/1/external_ids" for n in SEASON_NAMES}:
                season = int(path.split("/")[5])
                result = {"id": 81, "tvdb_id": 801} if season == VIEWER_SEASON else {"id": 181, "tvdb_id": 1801}
            elif path in {f"/3/tv/42/season/{n}" for n in SEASON_NAMES}:
                season = int(path.rsplit("/", 1)[1])
                base_id = 80 if season == VIEWER_SEASON else 180
                result = {"id": 50 + season, "season_number": season, "name": SEASON_NAMES[season], "episodes": [
                    {"id": base_id + n, "name": f"Episode {n}", "episode_number": n, "season_number": season} for n in (1, 2)]}
            else:
                result = None
        else:
            return self.reply(401, {})
        self.reply(200 if result is not None else 404, result)

    def do_POST(self):
        if self.server.server_port != 8989 or self.headers.get("X-Api-Key") != os.environ["SONARR_FIXTURE"]:
            return self.reply(403, {})
        if urlsplit(self.path).path != "/api/v3/command":
            return self.reply(404, {})
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        files = data.get("files", [])
        if (data.get("name") != "ManualImport" or len(files) != 1 or files[0].get("episodeIds") != [71]
                or files[0].get("seriesId") != 7 or files[0].get("path") != str(SOURCE)):
            return self.reply(422, {"message": "Expected exactly the requested episode"})
        with LOCK:
            with RECEIPT.open("a") as count:
                count.write("import\n")
            DEST.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(SOURCE, DEST)
        self.reply(201, {"id": 100, "name": "ManualImport", "status": "completed", "result": "successful"})

    def log_message(self, *_):
        pass


if __name__ == "__main__":
    SOURCE.parent.mkdir(parents=True, exist_ok=True)
    Path("/tmp/source.mkv").replace(SOURCE)
    NEIGHBOR.write_bytes(b"neighbor must remain in the download directory")
    for port in (32400, 8989, 443):
        server = ThreadingHTTPServer(("0.0.0.0", port), Services)
        if port == 443:
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain("/tmp/service.crt", "/tmp/service.key")
            server.socket = ctx.wrap_socket(server.socket, server_side=True)
            server.serve_forever()
        else:
            Thread(target=server.serve_forever, daemon=True).start()
