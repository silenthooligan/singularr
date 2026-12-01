"""Prowlarr inventory fixture for the stock Native package, on its own HTTP port."""
import json
import os
from http.server import BaseHTTPRequestHandler
from pathlib import Path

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
        elif self.path == PREFIX + "appprofile":
            rows = [{"id": 2, "enableInteractiveSearch": True, "enableAutomaticSearch": False}]
        elif self.path == PREFIX + "indexerstatus":
            rows = [{"indexerId": 2, "disabledTill": "2070-01-01T00:00:00Z"}]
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
