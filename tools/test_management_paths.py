"""Check both setup paths against the workspace HTTP API contract in Chromium."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright


class QuietFiles(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def check(browser, base, width, locked):
    page = browser.new_page(viewport={"width": width, "height": 850})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    state = {"value": "connected" if locked else "native"}
    writes = []
    types = [
        {"type": "radarr", "label": "Radarr", "group": "manager"},
        {"type": "tdarr", "label": "Tdarr", "group": "worker"},
    ]

    def api(route):
        path = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if route.request.method == "PATCH":
            assert path == "settings" and not locked
            payload = route.request.post_data_json["values"]
            writes.append(payload)
            if len(writes) == 1:
                route.fulfill(status=422, json={"errors": {"general.managementPath": "Please retry"}})
                return
            state["value"] = payload["general.managementPath"]
            route.fulfill(json={"saved": ["general.managementPath"]})
            return
        field = {"key": "general.managementPath", "type": "select", "value": state["value"],
                 "source": "integration" if locked else "default", "editable": not locked}
        replies = {"whoami": {"owner": True}, "workspace": {"name": "Test", "libraries": []},
                   "settings": {"sections": [{"id": "general", "groups": [{"id": "management", "fields": [field]}]}]},
                   "integrations": {"integrations": [{"id": "movies", "name": "Movies service", "type": "radarr", "configured": True}] if locked else [],
                                    "types": types, "editable": False,
                                    "groups": [{"id": "manager", "label": "Managers"}, {"id": "worker", "label": "Workers"}]}}
        route.fulfill(json=replies.get(path, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/setup.html")
    native = page.get_by_role("radio", name="Singularr Native", exact=False)
    connected = page.get_by_role("radio", name="Connected stack", exact=False)
    go = page.get_by_role("button", name="Continue")
    if locked:
        expect(connected).to_be_checked()
        native.check()
        expect(go).to_be_disabled()
        expect(page.get_by_text("Configured services:", exact=False)).to_contain_text("Movies service")
        connected.check()
        go.press("Enter")
        assert not writes
    else:
        expect(native).to_be_checked()
        native.focus()
        page.keyboard.press("ArrowRight")
        expect(connected).to_be_checked()
        expect(page.get_by_text("Radarr handles movie acquisition", exact=False)).to_be_visible()
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        go.press("Enter")
        expect(page.get_by_role("alert")).to_have_text("Please retry")
        go.press("Enter")
        assert writes == [{"general.managementPath": "connected"}] * 2
    heading = page.get_by_role("heading", name="Connect the media server")
    expect(heading).to_be_focused()
    page.get_by_role("link", name="Integrations", exact=True).click()
    expect(page.get_by_role("link", name="Radarr", exact=True)).to_have_attribute("href", "/settings#tab=integrations&configure=radarr")
    if not locked:
        page.goto(base + "/setup.html")
        expect(connected).to_be_checked()
        native.check()
        go.click()
        page.get_by_role("link", name="Integrations", exact=True).click()
        expect(page.get_by_role("link", name="Radarr", exact=True)).to_have_count(0)
        expect(page.get_by_role("link", name="Tdarr", exact=True)).to_be_visible()
    assert not errors, errors
    page.close()


def run(browser):
    folder = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(folder))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            for width in (390, 1440):
                for locked in (False, True):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width, locked)
        finally:
            server.shutdown()


if __name__ == "__main__":
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        run(browser)
        browser.close()
    print("Management paths verified on phone and desktop")
