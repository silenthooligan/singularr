"""Finding the services that run already, in Settings and in the setup: what answered and what a connected service
names are listed, each is connected in its own form with its address filled in, the next one follows at once, and
looking saves nothing. The setup takes the key of TMDB, which describes the titles. Desktop widths (`WIDTHS`), light and dark (`THEMES`); with `SHOTS_DIR` set, a picture of each."""
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import settings
from test_management_paths import QuietFiles, QuietServer
from test_service_connection import Server

NEW = ("bazarr", "qbittorrent", "deluge", "prowlarr", "tdarr", "jellyfin")
SOURCES = ("tmdb", "tvdb")


def seen(key, name, address, by=None, password=False):
    return {"id": key, "name": name, "address": address, "namedBy": by, "password": password}


class Finding(Server):
    """A server that finds the services that are not connected yet."""

    def __init__(self):
        super().__init__()
        listed = self.answers["integrations"]["integrations"]
        listed[:] = [r for r in listed if r["type"] not in NEW]
        kinds = self.answers["integrations"]["types"]
        if not any(t["type"] == "jellyfin" for t in kinds):
            kinds.append(dict(type="jellyfin", label="Jellyfin", group="server", description="Libraries, ratings, plays, music and sessions", max=1,
                              available=True, reads=["Libraries"], writes=[], fields=[], selectsConnected=False))
        for key in SOURCES:
            self.row(key).update(state="warn", detail="Not connected", source="default", editable=True, configured=False, env=None)
        for key in NEW + SOURCES:
            self.saved[key] = dict(id=key, source="none", address=None, user=None, model=None, keySet=False, passwordSet=False, connected=False,
                                   editable=True, unreadable=False, revision=0)
        self.looks = 0
        self.fails = None
        self.found = [seen("bazarr", "Bazarr", "http://bazarr:6767"), seen("tdarr", "Tdarr", "http://tdarr:8265")]
        self.named = [seen("qbittorrent", "qBittorrent", "http://gluetun:8080", "Radarr", True),
                      seen("something-new", "Something new", "http://new:1")]

    def handle(self, route):
        path = urlsplit(route.request.url).path
        if path.endswith("/integrations/plex/connection"):
            return route.fulfill(json=dict(integrationId="plex", source="none", url=None, tokenSet=False, configured=False, editable=True, revision=0))
        if not path.endswith("/service-connections/find"):
            return super().handle(route)
        assert route.request.method == "POST" and route.request.post_data is None
        self.looks += 1
        if self.fails:
            return route.fulfill(status=403, json={"detail": self.fails})
        open_ = lambda all_: [s for s in all_ if not self.saved.get(s["id"], {}).get("connected")]
        return route.fulfill(json={"found": open_(self.found), "named": open_(self.named)})


def check(browser, base, width, theme):
    page = browser.new_page(viewport={"width": width, "height": 940}, reduced_motion="reduce", color_scheme=theme)
    page.set_default_timeout(15000)
    page.add_init_script(f"try {{ localStorage.setItem('mq:theme', '{theme}') }} catch {{}}")
    server, errors = Finding(), []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/api/v1/**", server.handle)

    def shot(name):
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), f"{name} is wider than the page at {width}"
        if os.environ.get("SHOTS_DIR"):
            page.screenshot(path=str(Path(os.environ["SHOTS_DIR"]) / f"{name}-{width}-{theme}.png"))

    page.goto(base + "/settings#tab=integrations")
    page.get_by_role("button", name="Find services").click()
    finder = page.locator(".mq-dialog", has=page.get_by_role("heading", name="Services on your network"))
    row = lambda key: finder.locator(f'[data-found="{key}"]')
    expect(finder).to_contain_text("Nothing is saved until you connect a service.")
    expect(row("bazarr")).to_contain_text("http://bazarr:6767")
    expect(row("bazarr")).to_contain_text("Answered at this address · Asks for its API key")
    expect(row("tdarr")).to_contain_text("Works without a key unless it asks for one")
    expect(row("qbittorrent")).to_contain_text("Radarr uses it at this address · Asks for its user name and password, when it has one")
    # One that this page has no form for is not offered.
    expect(finder.locator("[data-found]")).to_have_count(3)
    assert server.looks == 1 and not server.sent
    shot("finder-found")

    # Its form opens over the list with the address filled in, and the first empty field is the one to fill.
    finder.get_by_role("button", name="Connect Bazarr").click()
    form = page.locator(".mq-dialog").last
    expect(form.get_by_label("Address")).to_have_value("http://bazarr:6767")
    expect(form.get_by_label("API key")).to_be_focused()
    shot("finder-form")
    form.get_by_label("API key").fill("the-own-key")
    form.locator("[data-save]").click()
    expect(page.locator(".mq-dialog")).to_have_count(1)
    assert server.sent == [("PUT", "bazarr", {"revision": 0, "address": "http://bazarr:6767", "key": "the-own-key"})]
    done = finder.locator('[data-connected="bazarr"]')
    expect(done).to_contain_text("It goes on working as before")
    expect(done.get_by_role("link", name="Let Singularr do it instead")).to_have_attribute("href", re.compile("view=takeover.*from=bazarr"))
    expect(row("bazarr")).to_have_count(0)
    expect(row("tdarr")).to_be_visible()
    # It looked again by itself: what was connected may name others.
    page.wait_for_function("() => !document.querySelector('[data-again]').disabled")
    assert server.looks == 2, server.looks
    shot("finder-connected")

    # A program without a job of Singularr's has no takeover.
    finder.get_by_role("button", name="Connect qBittorrent").click()
    form.get_by_label("User name").fill("anna")
    form.get_by_label("Password").fill("the-password")
    form.locator("[data-save]").click()
    expect(finder.locator('[data-connected="qbittorrent"]')).to_contain_text("Ready to use")
    expect(finder.get_by_role("link")).to_have_count(1)
    assert server.sent[-1] == ("PUT", "qbittorrent", {"revision": 0, "address": "http://gluetun:8080", "user": "anna", "password": "the-password"})
    for secret in ("the-password", "the-own-key"):
        assert secret not in page.content()

    # Nothing left: said so, with the way to add one by hand.
    server.found = server.named = []
    finder.get_by_role("button", name="Look again").click()
    expect(finder).to_contain_text("Nothing else was found.")
    finder.get_by_role("button", name="Add a service by hand").click()
    expect(finder).to_have_count(0)
    expect(page.locator(".mq-dialog, .st-addable").first).to_be_visible()

    # The link to a takeover leaves nothing open behind it.
    page.goto("about:blank")
    server.found = [seen("deluge", "Deluge", "http://deluge:8112", password=True)]
    server.saved["bazarr"].update(connected=False, source="none", revision=0, address=None, keySet=False)
    server.found.append(seen("bazarr", "Bazarr", "http://bazarr:6767"))
    page.goto(base + "/settings#tab=integrations")
    page.get_by_role("button", name="Find services").click()
    expect(row("deluge")).to_contain_text("Asks for its password")
    finder.get_by_role("button", name="Connect Bazarr").click()
    form.get_by_label("API key").fill("the-own-key")
    form.locator("[data-save]").click()
    finder.get_by_role("link", name="Let Singularr do it instead").click()
    expect(page.locator(".mq-dialog")).to_have_count(0)
    expect(page).to_have_url(re.compile("view=takeover"))

    # A look that fails says why, and can be tried again.
    page.goto("about:blank")
    server.fails = "Only the owner can look for services."
    page.goto(base + "/settings#tab=integrations")
    page.get_by_role("button", name="Find services").click()
    expect(finder).to_contain_text("Singularr could not look")
    expect(finder).to_contain_text("Only the owner can look for services.")
    server.fails = None
    finder.get_by_role("button", name="Look again").click()
    expect(row("deluge")).to_be_visible()

    # The setup offers the same where a service is needed.
    page.goto("about:blank")
    server.answers["setup"] = {"step": "integrations"}
    server.answers["settings"] = settings(native=True)
    page.goto(base + "/setup#step=integrations")
    offer = page.locator(".sf-offer")
    expect(offer).to_contain_text("Do you run some services already?")
    shot("finder-setup")
    offer.get_by_role("button", name="Find services").click()
    expect(row("deluge")).to_be_visible()
    expect(finder.get_by_role("button", name="Add a service by hand")).to_have_count(0)
    finder.get_by_role("button", name="Done").click()
    expect(finder).to_have_count(0)

    # A household without Plex connects Jellyfin where the setup asks for the media server.
    page.goto("about:blank")
    server.answers["setup"] = {"step": "server"}
    page.goto(base + "/setup#step=server")
    others = page.locator(".su-others")
    expect(others).to_contain_text("Connect one of them instead of Plex, or beside it.")
    go_on = page.locator("[data-next]")
    expect(go_on).to_have_text("Continue without a media server")
    shot("finder-setup-server")
    others.get_by_role("button", name="Jellyfin").click()
    expect(form).to_contain_text("In Jellyfin: Dashboard, API Keys")
    form.get_by_label("Address").fill("http://jellyfin:8096")
    form.get_by_label("API key").fill("the-own-key")
    kind = next(t for t in server.answers["integrations"]["types"] if t["type"] == "jellyfin")
    server.answers["integrations"]["integrations"].append(dict(
        server.row("ai"), id="jellyfin", type="jellyfin", typeLabel="Jellyfin", group="server", name="Jellyfin", state="ok", detail="Connected",
        source="saved", editable=True, configured=True, address="http://jellyfin:8096", reads=kind["reads"], writes=kind["writes"], actions=[]))
    form.locator("[data-save]").click()
    expect(others).to_contain_text("Jellyfin is connected.")
    expect(go_on).to_have_text("Continue")
    assert server.sent[-1] == ("PUT", "jellyfin", {"revision": 0, "address": "http://jellyfin:8096", "key": "the-own-key"})

    # What describes the titles is entered where the folders are read.
    page.goto("about:blank")
    server.answers["setup"] = {"step": "libraries"}
    page.goto(base + "/setup#step=libraries")
    titles = page.locator(".su-titles")
    expect(titles).to_contain_text("TMDB names what is in your folders and finds new titles.")
    shot("finder-setup-titles")
    titles.get_by_role("button", name="TMDB", exact=True).click()
    expect(form.get_by_role("link", name="Get a token")).to_have_attribute("href", "https://www.themoviedb.org/settings/api")
    form.locator("[data-save]").click()
    expect(form.get_by_role("alert").filter(has_text="Enter its API Read Access Token.")).to_be_visible()
    form.get_by_label("API Read Access Token").fill("the-short-key")
    server.errors = {"key": "This is the API key. Enter the API Read Access Token, the longer of the two."}
    form.locator("[data-save]").click()
    expect(form.get_by_role("alert").filter(has_text="This is the API key.")).to_be_visible()
    shot("finder-setup-tmdb")
    form.get_by_label("API Read Access Token").fill("the-own-key")
    server.row("tmdb").update(state="ok", detail="Connected", source="saved", configured=True)
    form.locator("[data-save]").click()
    expect(titles.locator(".su-int")).to_have_text("TMDB")
    expect(titles.get_by_role("button", name="TMDB", exact=True)).to_have_count(0)
    assert server.sent[-1] == ("PUT", "tmdb", {"revision": 0, "key": "the-own-key"})
    shot("finder-setup-titles-connected")

    # A key without the owner's rights is not offered it.
    page.goto("about:blank")
    server.answers["whoami"] = {"kind": "key", "grants": [{"area": "all"}]}
    page.goto(base + "/settings#tab=integrations")
    expect(page.get_by_role("button", name="Transmission").first).to_be_visible()
    expect(page.get_by_role("button", name="Find services")).to_have_count(0)
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    folder = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(folder))) as files, sync_playwright() as p:
        Thread(target=files.serve_forever, daemon=True).start()
        browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        try:
            for width in map(int, os.getenv("WIDTHS", "1440,1920").split(",")):
                for theme in os.getenv("THEMES", "light dark").split():
                    check(browser, f"http://127.0.0.1:{files.server_address[1]}", width, theme)
                    print("service finder", width, theme, "ok")
        finally:
            browser.close()
            files.shutdown()
