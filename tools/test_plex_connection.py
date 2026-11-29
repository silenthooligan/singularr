"""Exercise the shipped owner connection editor with disposable API responses."""
import os
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from secrets import token_hex
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles


class OwnerApi:
    def __init__(self, path):
        self.path = path
        self.step = "complete"
        self.kind = "owner"
        self.view = {"integrationId": "studio-plex", "source": "none", "url": None,
                     "tokenSet": False, "configured": False, "editable": True, "revision": 0}
        self.result = None
        self.reject = None
        self.read_error = False
        self.index_error = False
        self.probe = True
        self.sections = []
        self.writes = []
        self.tests = []
        self.connection_reads = 0

    def route(self, route):
        req = route.request
        name = urlsplit(req.url).path.removeprefix("/api/v1/")
        if name == "whoami":
            return route.fulfill(json={"kind": self.kind, "name": "Owner", "grants": []})
        if name == "workspace":
            return route.fulfill(json={"name": "Workspace", "libraries": [], "integrations": [], "server": {}})
        if name == "setup":
            if req.method == "PATCH":
                self.step = req.post_data_json["step"]
            return route.fulfill(json={"step": self.step})
        if name == "settings":
            return route.fulfill(json={"sections": [
                {"id": "general", "label": "General", "panels": ["server"], "groups": [
                    {"id": "management", "fields": [{"key": "general.managementPath", "value": self.path,
                     "type": "select", "editable": True}]}]},
                {"id": "integrations", "label": "Integrations", "panels": ["integrations"]}]})
        if name == "integrations":
            # This read deliberately lags the connection receipt. Review must use the effective view.
            return route.fulfill(json={"editable": False, "groups": [{"id": "server", "label": "Media servers"}],
                                      "types": [{"type": "plex", "label": "Plex", "max": 1, "group": "server"}],
                                      "integrations": [{"id": "studio-plex", "type": "plex", "name": "Studio Plex",
                                                        "state": "ok", "group": "server", "configured": False}]})
        if name == "integrations/studio-plex":
            return route.fulfill(json={"settings": [{"key": "integrations.studio-plex.token", "type": "secret",
                "label": "Token source", "editable": False, "env": "CUSTOM_PLEX_TOKEN", "part": "connection"}]})
        if name == "integrations/plex/connection":
            if req.method == "GET":
                self.connection_reads += 1
                return route.fulfill(status=503 if self.read_error else 200, json={} if self.read_error else self.view)
            assert req.method in ("PUT", "DELETE")
            payload = req.post_data_json
            self.writes.append({"method": req.method, "fields": set(payload), "revision": payload["revision"]})
            if self.reject == "redirect":
                self.reject = None
                return route.fulfill(status=307, headers={"Location": "/unexpected-forward"})
            if self.reject == "conflict":
                self.view.update(url="http://winner.test:32400", revision=self.view["revision"] + 1)
                self.reject = None
                return route.fulfill(status=409, json=self.view)
            if self.reject == "token":
                self.reject = None
                return route.fulfill(status=422, json={"errors": {"token": "Invalid value"}})
            assert payload["revision"] == self.view["revision"]
            if req.method == "PUT":
                assert "url" in payload
                assert payload.get("token") == self.result or "token" not in payload
                self.view.update(url=payload["url"].rstrip("/"), source="saved", tokenSet=True, configured=True)
            else:
                self.view.update(url=None, source="none", tokenSet=False, configured=False)
            self.view["revision"] += 1
            if self.reject == "applying":
                self.reject = None
                return route.fulfill(status=502, json={"code": "singularr.upstream"})
            return route.fulfill(json=self.view)
        if name == "integrations/studio-plex/test":
            assert req.method == "POST" and req.post_data is None
            self.tests.append(name)
            if self.probe == "applying":
                return route.fulfill(json={"ok": False, "ms": 0, "version": None,
                    "detail": "The saved Plex connection is unavailable or still being applied."})
            if self.probe is None:
                return route.fulfill(status=200, content_type="text/html", body="<html>Login</html>")
            return route.fulfill(json={"ok": self.probe, "ms": 9})
        if name == "libraries":
            return route.fulfill(status=503 if self.index_error else 200, json={"libraries": self.sections})
        if name in ("people", "rules"):
            key = "profiles" if name == "rules" else "people"
            return route.fulfill(json={key: []})
        return route.fulfill(status=404, json={})


def check(browser, base, width, path):
    api = OwnerApi(path)
    ctx = browser.new_context(viewport={"width": width, "height": 844}, reduced_motion="reduce")
    ctx.route("**/api/v1/**", api.route)
    page = ctx.new_page()
    errors, logs, forwarded = [], [], []
    page.on("pageerror", lambda err: errors.append(str(err)))
    page.on("console", lambda event: logs.append(event.text))
    ctx.route("**/unexpected-forward", lambda route: (forwarded.append(True), route.fulfill(status=400)))
    page.goto(base + "/setup#step=server")
    field = page.get_by_label("Server address", exact=True)
    token = page.get_by_label("Plex token", exact=True)
    button = lambda text: page.get_by_role("button", name=text, exact=True)
    link = lambda text: page.get_by_role("link", name=text, exact=True)
    save = button("Save connection")
    expect(save).to_be_disabled()
    expect(button("Continue without Plex")).to_be_visible()
    if directory := os.environ.get("PLAYWRIGHT_SCREENSHOTS"):
        page.screenshot(path=str(Path(directory) / f"plex-setup-{width}.png"), full_page=True)
    expect(token).to_have_attribute("type", "password")
    field.fill("http://studio.test:32400")
    save.press("Enter")
    expect(token).to_be_focused()
    expect(page.get_by_text("Enter a token for this server address.")).to_be_visible()

    api.result = token_hex(18)
    token.fill(api.result)
    link("Review").click()
    cancel = page.get_by_role("dialog").get_by_role("button", name="Cancel")
    cancel.press("Enter")
    assert token.input_value() == api.result
    api.reject = "token"
    save.press("Enter")
    expect(token).to_have_attribute("aria-invalid", "true")
    expect(token).to_be_focused()
    save.press("Enter")
    expect(button("Test connection")).to_be_focused()
    expect(token).to_have_value("")
    expect(page.get_by_text("Awaiting verification", exact=True)).to_be_visible()
    expect(page.get_by_text("No Plex sections indexed yet.", exact=False)).to_be_visible()
    assert api.writes[-1] == {"method": "PUT", "revision": 0, "fields": {"url", "token", "revision"}}
    expect(button("Continue")).to_be_visible()
    assert not api.tests

    api.probe = None
    button("Test connection").click()
    expect(page.get_by_text("The test returned no confirmation.", exact=False)).to_be_visible()
    api.probe = "applying"
    button("Test connection").click()
    expect(page.get_by_text("Singularr could not apply", exact=False)).to_be_visible()
    expect(page.get_by_text("Connection test failed", exact=True)).to_have_count(0)
    api.probe = False
    button("Test connection").press("Enter")
    expect(page.get_by_text("Connection test failed", exact=True)).to_be_visible()
    link("Review").click()
    expect(page.get_by_text("Plex failed the connection test", exact=True)).to_be_visible()
    link("Media server").click()
    api.probe = True
    button("Test connection").click()
    expect(page.get_by_text("Connection verified", exact=True)).to_be_visible()
    api.sections = [{"id":"studio-plex-4", "plexKey":"4", "name":"Documentaries", "kind":"movie"},
                    {"id":"studio-plex-6", "plexKey":"6", "name":"Limited series", "kind":"show"},
                    {"id":"studio-plex-east-1", "plexKey":"1", "name":"Other server"},
                    {"id":"radarr", "plexKey":None, "name":"Manager library"}]
    api.index_error = True
    button("Refresh list").click()
    expect(page.get_by_text("Could not read the library index.", exact=False)).to_be_visible()
    api.index_error = False
    button("Refresh list").click()
    expect(page.get_by_text("Documentaries", exact=True)).to_be_visible()
    rows = page.locator("[data-pc-libs] li")
    expect(rows.filter(has_text="Documentaries")).to_contain_text("Movies")
    expect(rows.filter(has_text="Limited series")).to_contain_text("Shows")
    expect(page.get_by_text("Other server", exact=True)).to_have_count(0)
    expect(page.get_by_text("Manager library", exact=True)).to_have_count(0)
    link("Libraries").click()
    expect(page.get_by_text("Documentaries", exact=True)).to_be_visible()
    link("Review").click()
    expect(page.get_by_text("Plex passed the connection test", exact=True)).to_be_visible()
    page.reload()
    expect(page.get_by_text("Plex passed the connection test", exact=True)).to_be_visible()
    api.view["revision"] += 1
    api.read_error = True
    link("Media server").click()
    expect(button("Retry Plex connection")).to_be_visible()
    link("Review").click()
    expect(button("Finish setup")).to_be_disabled()
    api.read_error = False
    button("Retry review").click()
    expect(page.get_by_text("Plex connection needs verification", exact=True)).to_be_visible()

    page.goto(base + "/settings#tab=integrations&configure=plex")
    expect(page.get_by_role("heading", name="Studio Plex", exact=True)).to_be_focused()
    expect(field).to_have_value("http://studio.test:32400")
    if directory := os.environ.get("PLAYWRIGHT_SCREENSHOTS"):
        page.screenshot(path=str(Path(directory) / f"plex-settings-{width}.png"), full_page=True)
    field.fill("http://studio.test:32400/")
    button("Save changes").click()
    expect(button("Test connection")).to_be_focused()
    assert api.writes[-1]["fields"] == {"url", "revision"}
    field.fill("http://next.test:32400")
    button("Save changes").click()
    expect(token).to_be_focused()
    token.fill(api.result)
    api.reject = "conflict"
    button("Save changes").click()
    expect(field).to_have_value("http://winner.test:32400")
    expect(token).to_have_value("")
    token.fill(api.result)
    api.reject = "redirect"
    button("Save changes").press("Enter")
    reload_view = button("Reload saved connection")
    expect(reload_view).to_be_focused()
    expect(button("Save changes")).to_be_disabled()
    expect(token).to_have_value("")
    before = len(api.writes)
    reload_view.click()
    expect(field).to_be_focused()
    assert before == len(api.writes) and not forwarded
    token.fill(api.result)
    button("Save changes").click()
    expect(button("Test connection")).to_be_focused()
    button("Disconnect Plex").click()
    page.get_by_role("dialog").get_by_role("button", name="Cancel").press("Enter")
    assert api.view["source"] == "saved"
    api.reject = "applying"
    button("Disconnect Plex").click()
    page.get_by_role("dialog").get_by_role("button", name="Disconnect", exact=True).press("Enter")
    expect(page.get_by_text("Settings were saved. The running service", exact=False)).to_be_visible()
    before = len(api.writes)
    reload_view.press("Enter")
    expect(field).to_be_focused()
    assert before == len(api.writes)
    expect(field).to_have_value("")
    assert api.writes[-1]["method"] == "DELETE"
    assert api.writes[-1]["fields"] == {"revision"}
    assert api.view["source"] == "none"
    assert api.result not in page.content()
    assert api.result not in page.evaluate("JSON.stringify([localStorage, sessionStorage])")
    assert not any(api.result in line for line in logs)
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")

    api.view.update(source="deployment", url="http://pinned.test:32400", editable=False)
    page.goto(base + "/setup#step=server")
    expect(page.get_by_text("Deployment managed", exact=True)).to_be_visible()
    expect(page.get_by_text("Incomplete configuration", exact=True)).to_be_visible()
    expect(page.get_by_text("CUSTOM_PLEX_TOKEN", exact=True)).to_be_visible()
    expect(token).to_have_count(0)
    expect(button("Disconnect Plex")).to_have_count(0)
    api.view.update(tokenSet=True, configured=True)
    page.goto(base + "/settings#tab=general")
    expect(button("Test connection")).to_be_visible()
    expect(field).to_have_count(0)
    before = api.connection_reads
    api.kind = "key"
    page.goto(base + "/settings#tab=general")
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    expect(field).to_have_count(0)
    assert before == api.connection_reads
    assert not errors, errors
    ctx.close()


def main():
    web = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as p:
                browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width, path in ((390, "native"), (1440, "connected")):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width, path)
                    print(f"{width}px {path} Plex owner connection passed", flush=True)
                browser.close()
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
