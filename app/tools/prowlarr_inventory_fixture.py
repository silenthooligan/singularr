"""Prowlarr inventory fixture for the stock Native package, on its own HTTP port."""
import json
import os
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.parse import urlparse, parse_qs, urlencode

MODE = Path("/tmp/prowlarr-fixture-mode")
PREFIX = "/indexers/api/v1/"

class Prowlarr(BaseHTTPRequestHandler):
    def do_GET(self):
        mode = MODE.read_text() if MODE.exists() else "ready"
        if self.headers.get("X-Api-Key") != os.environ["FIXTURE_LIMITED"] or mode == "refused":
            self.send_error(401)
            return
        if self.path == PREFIX + "indexer":
            rows = [] if mode == "empty" else [
                {"id": 1, "name": "Movie source", "enable": True, "protocol": "torrent", "supportsSearch": True,
                 "appProfileId": 2, "capabilities": {"movieSearchParams": ["q"], "tvSearchParams": []},
                 "fields": [{"name": "apiKey", "value": "fixture-private-provider-config"}]},
                {"id": 2, "name": "TV source", "enable": True, "protocol": "usenet", "supportsSearch": True,
                 "appProfileId": 2, "capabilities": {"movieSearchParams": [], "tvSearchParams": ["q", "season", "ep"]}}]
            if mode == "search":
                rows.extend({**rows[0], "id": i, "name": f"Movie source {i}"} for i in range(3, 8))
        elif urlparse(self.path).path == PREFIX + "search":
            query = parse_qs(urlparse(self.path).query)
            source = int(query["indexerIds"][0])
            # These indexers take words alone. A page is as long as the indexer allows.
            assert query["type"] == ["search"]
            # The scheduled read of an indexer's newest releases asks without words.
            newest = "query" not in query
            assert newest or query["limit"] == ["100"] and query["offset"] == ["0"]
            if newest:
                assert query["categories"] == ["2000", "5000"]
                titles = []
            elif source == 2:
                assert query["categories"] == ["5000"] and query["query"] == ["northern road S01E02"]
                titles = ["Northern.Road.S01E02.1080p.WEB-DL", "Northern.Road.S01.1080p.WEB-DL",
                          "Northern.Road.S01E01.1080p.WEB-DL", "Northern.Road.S01E02.720p.WEB-DL"]
            else:
                assert query["categories"] == ["2000"] and query["query"] == ["north road 2020"]
                titles = [] if source == 7 else [f"North.Road.2020.1080p.BluRay-GROUP{i}" for i in range(18)]
            rows = [{"indexerId": source, "guid": f"private-guid-{i}", "title": title, "tmdbId": 9999 if i==3 else 0,
                     "size": 1000000, "downloadUrl":"private-provider-config", "indexerFlags": ["FreeLeech"]}
                    for i, title in enumerate(titles)]
        elif self.path == PREFIX + "appprofile":
            rows = [{"id": 2, "enableInteractiveSearch": True, "enableAutomaticSearch": False}]
        elif self.path == PREFIX + "indexerstatus":
            rows = [] if mode == "search" else [{"indexerId": 2, "disabledTill": "2070-01-01T00:00:00Z"}]
        else:
            self.send_error(404)
            return
        body = json.dumps(rows).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def exercise(api):
    path = "/integrations/prowlarr/indexers"
    try:
        code, result = api(path)
        assert code == 200 and result["connectorId"] == "prowlarr"
        assert result["profilesAvailable"] and result["statusAvailable"]
        movie, tv = result["indexers"]
        assert movie["movies"] and movie["interactive"] and not movie["shows"] and not movie["automatic"]
        assert tv["episodes"] and tv["unavailableUntil"] and not tv["interactive"]
        assert "fixture-private-provider-config" not in json.dumps(result)
        status, check = api("/integrations/prowlarr/test", "POST")
        assert status == 200 and check["ok"]
        MODE.write_text("empty")
        status, result = api(path)
        assert status == 200 and result["indexers"] == []
        MODE.write_text("refused")
        status, result = api(path)
        assert status == 502 and "API key" in result["detail"]
    finally:
        MODE.unlink(missing_ok=True)

def exercise_search(api):
    MODE.write_text("search")
    try:
        options=api("/libraries/options")[1]
        for kind, tmdb in [("movie", 65001), ("show", 65002)]:
            profile=options[kind]["nativeProfiles"][0]
            definition={"kind":kind,"choices":{"displayName":"Search fixture "+kind,"mode":"native","manager":None,
                        "profile":profile,"visible":True},"destinations":[]}
            code, library=api("/libraries","POST",definition,"search-fixture-"+kind)
            assert code==201,(code,library)
            params={"library":library["id"],"revision":library["revision"],"source":"prowlarr"}
            path=f"/titles/{kind}-{tmdb}/native-releases?"
            if kind=="show": params.update(season=1,episode=2)
            code, view=api(path+urlencode(params))
            assert code==200,(code,view)
            assert view["library"]==library["id"] and view["revision"]==1 and view["profile"]
            offers=view["results"]["offers"]; sources=view["results"]["sources"]
            assert "private-guid" not in json.dumps(view) and "private-provider-config" not in json.dumps(view)
            if kind=="movie":
                # Every release of every source: nothing is left out.
                assert len(offers)==90 and not any(s["more"] for s in sources), sources
                assert {o["indexer"] for o in offers}=={1,3,4,5,6}
                assert any(s["indexer"]==7 and s["status"]=="Answered" and not s["returned"] for s in sources)
                assert any(s["indexer"]==2 and s["status"]=="Unsupported" for s in sources)
            else:
                assert len(offers)==4
                # Matched by name without the show's year: a person may choose it, the automatic search holds on it.
                assert [o["identity"] for o in offers]==["Release year unconfirmed","Includes other episodes","Other episode","Conflicting title ID"]
                assert offers[0]["score"] is not None and all(o["score"] is None for o in offers[1:])
                assert api(path+urlencode({**params,"episode":33}))[0]==400
            assert api(path+urlencode({**params,"revision":0}))[0]==409
    finally:
        MODE.unlink(missing_ok=True)
