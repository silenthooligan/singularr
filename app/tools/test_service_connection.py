"""The services an installation brings, connected on the page: OpenSubtitles.com, a Whisper service and an AI
service. What each adds is said where it is missing, a wrong field is named beside it, a saved secret is never
sent back or kept in the page, and disconnecting asks once more. A service that does one of Singularr's own jobs
is connected the same way, goes on working, and leads to its takeover. Phone and desktop widths (`WIDTHS`), light
and dark (`THEMES`); with `SHOTS_DIR` set, a picture of each."""
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import home_answer, replies, settings, workspace_rows
from test_management_paths import QuietFiles, QuietServer

SERVICES = [
    # id, group, label of the group, name, what it reads, its action
    ("opensubtitles", "subtitles", "Subtitle providers", "OpenSubtitles.com", "Subtitles offered for a video",
     ("download-subtitles", "Download subtitles")),
    ("whisper", "speech", "Speech recognition", "Whisper service", "The language of a stretch of speech",
     ("make-subtitles", "Make subtitles from the sound")),
    ("ai", "ai", "AI", "AI service", "Models", ("translate-subtitles", "Translate subtitles")),
]
# The services that do one of Singularr's jobs: the group each is listed in, and whether its key may be left out.
MANAGING = {"radarr": ("managers", False), "sonarr": ("managers", False), "seerr": ("requests", False), "tautulli": ("playback", False),
            "bazarr": ("upkeep", False), "maintainerr": ("upkeep", True), "cleanuparr": ("upkeep", False)}
SECRETS = ("the-password", "the-own-key")


class Server:
    """What the server answers, with the three services as it lists them."""

    def __init__(self):
        self.answers = replies(native=True)
        self.answers["home"] = home_answer()
        self.saved = {i: dict(id=i, source="none", address=None, user=None, model=None, keySet=False, passwordSet=False,
                              connected=False, editable=True, unreadable=False, revision=0) for i, *_ in SERVICES}
        self.sent = []
        self.errors = {}
        listed = self.answers["integrations"]
        for key, group, label, name, reads, (action, words) in SERVICES:
            listed["groups"].append(dict(id=group, label=label, description=reads, native=False))
            listed["types"].append(dict(type=key, label=name, group=group, description=reads, max=1, available=True, reads=[reads],
                                        writes=[words], fields=[], selectsConnected=False))
            listed["integrations"].append(dict(
                id=key, type=key, typeLabel=name, group=group, name=name, role="", state="warn", detail="Not connected", version=None, address=None,
                source="default", env=None, file=None, editable=True, configured=False, lastCheck=None, lastSync=None, latencyMs=None,
                latency=[], counts={}, reads=[reads], writes=[words], error=None, jobs=[], access="read", accessSource="default",
                actions=[dict(id=action, label=words, access="read")]))
        self.refresh()

    def row(self, key):
        return next(r for r in self.answers["integrations"]["integrations"] if r["id"] == key)

    def refresh(self):
        for key, *_ in SERVICES:
            row, view = self.row(key), self.saved[key]
            on = view["connected"]
            row.update(configured=on, state="ok" if on else "warn", detail=("990 downloads left" if key == "opensubtitles" else "Connected") if on else "Not connected",
                       source={"saved": "saved", "deployment": "environment"}.get(view["source"], "default"), editable=view["editable"],
                       address=view["address"])
            self.answers[f"integrations/{key}"] = dict(row, settings=[], log=[])
        self.answers["workspace"]["integrations"] = workspace_rows(self.answers["integrations"]["integrations"])

    def handle(self, route):
        request = route.request
        path = urlsplit(request.url).path.removeprefix("/api/v1/")
        if path.startswith("service-connections/"):
            key = path.split("/")[1]
            view = self.saved[key]
            if request.method == "GET":
                return route.fulfill(json=view)
            body = request.post_data_json
            self.sent.append((request.method, key, body))
            if body["revision"] != view["revision"]:
                return route.fulfill(status=409, json=view)
            if request.method == "DELETE":
                view.update(source="none", address=None, user=None, model=None, keySet=False, passwordSet=False, connected=False)
            elif self.errors:
                errors, self.errors = self.errors, {}
                return route.fulfill(status=422, json={"errors": errors})
            else:
                view.update(source="saved", connected=True, address=body.get("address"), user=body.get("user"), model=body.get("model"),
                            passwordSet=bool(body.get("password")) or view["passwordSet"] and body.get("user") == view["user"],
                            keySet=bool(body["key"]) if "key" in body else view["keySet"])
            view["revision"] += 1
            self.refresh()
            return route.fulfill(json=view)
        if path == "integrations/plex/connection":
            return route.fulfill(status=404, json={})
        if path == "indexers":
            return route.fulfill(content_type="application/json", body="[]")
        return route.fulfill(json=self.answers.get(path, {}))


def check(browser, base, width, theme):
    page = browser.new_page(viewport={"width": width, "height": 940 if width > 600 else 844}, reduced_motion="reduce", color_scheme=theme)
    page.set_default_timeout(15000)
    page.add_init_script(f"try {{ localStorage.setItem('mq:theme', '{theme}') }} catch {{}}")
    server, errors = Server(), []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/api/v1/**", server.handle)

    def shot(name):
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), f"{name} is wider than the page at {width}"
        if os.environ.get("SHOTS_DIR"):
            page.screenshot(path=str(Path(os.environ["SHOTS_DIR"]) / f"{name}-{width}-{theme}.png"))

    def visit(url):
        # A new document: the address of the open one drops what it has acted on.
        page.goto("about:blank")
        page.goto(url)

    def unseen():
        for secret in SECRETS:
            assert secret not in page.content()
            assert not page.evaluate("key => [localStorage, sessionStorage].some(s => JSON.stringify(s).includes(key))", secret)

    # Each has a role of its own that says what connecting one adds.
    for _, group, *_ in SERVICES:
        visit(base + f"/settings#tab=integrations&role={group}")
        expect(page.locator(".st-addable")).to_contain_text({
            "subtitles": "Finds and downloads missing subtitles", "speech": "Makes subtitles nobody offers and names unknown audio tracks",
            "ai": "Translates a subtitle a video already has"}[group])
    visit(base + "/settings#tab=integrations&role=speech")
    page.locator('.st-addable [data-type="whisper"]').click()
    dialog = page.locator(".mq-dialog")
    save = dialog.locator("[data-save]")
    expect(dialog.get_by_role("heading", name="Connect Whisper service")).to_be_visible()
    expect(dialog).to_contain_text("Works with whisper-asr-webservice")
    expect(dialog.get_by_role("button", name="Disconnect")).to_be_hidden()
    address = dialog.get_by_label("Address")
    expect(address).to_be_focused()
    shot("whisper-connect")

    # A field left out, then one the server refuses: named beside it, and it has the focus.
    save.click()
    expect(dialog.locator('[data-field="address"] .se-why')).to_have_text("Enter an address.")
    assert not server.sent
    server.errors = {"address": "Nothing answers at this address."}
    address.fill("http://whisper:9999")
    save.click()
    expect(dialog.locator('[data-field="address"] .se-why')).to_have_text("Nothing answers at this address.")
    expect(address).to_have_attribute("aria-invalid", "true")
    expect(address).to_be_focused()
    shot("whisper-refused")
    address.fill("http://whisper:9000")
    dialog.get_by_label("API key").fill("the-own-key")
    save.click()
    expect(dialog).to_have_count(0)
    expect(page.locator(".mq-toast").last).to_contain_text("Whisper service connected")
    assert server.sent[-1] == ("PUT", "whisper", {"revision": 0, "address": "http://whisper:9000", "key": "the-own-key"})
    unseen()

    # Its own page opens next, with the permission that is still read-only.
    drawer = page.locator('[data-integration="whisper"]')
    expect(drawer).to_be_visible()
    expect(drawer).to_contain_text("Make subtitles from the sound")
    expect(drawer).to_contain_text("Makes the subtitles nobody offers")
    expect(drawer).to_contain_text("Nothing is made until Write access is on below.")
    expect(drawer.get_by_role("button", name="Sync now")).to_have_count(0)
    shot("whisper-connected")
    drawer.locator("[data-service-connect]").click()
    expect(dialog.get_by_label("API key")).to_have_value("")
    expect(dialog.locator('[data-field="key"]')).to_contain_text("Saved. Blank keeps it")
    dialog.get_by_label("Remove the saved key").check()
    save.click()
    expect(dialog).to_have_count(0)
    assert server.sent[-1] == ("PUT", "whisper", {"revision": 1, "address": "http://whisper:9000", "key": ""})

    # OpenSubtitles.com: an account signs in, and a key of its own can stand beside it.
    visit(base + "/settings#tab=integrations&configure=opensubtitles")
    expect(dialog).to_contain_text("The account sets how many subtitles can be downloaded each day.")
    expect(dialog.get_by_role("link", name="Create an account")).to_have_attribute("rel", re.compile("noopener"))
    shot("opensubtitles-connect")
    server.errors = {"password": "OpenSubtitles.com refused the account"}
    dialog.get_by_label("User name").fill("anna")
    dialog.get_by_label("Password").fill("the-password")
    save.click()
    expect(dialog.locator('[data-field="password"] .se-why')).to_have_text("OpenSubtitles.com refused the account")
    dialog.get_by_label("Password").fill("the-password")
    dialog.get_by_label("API key").fill("the-own-key")
    save.click()
    expect(dialog).to_have_count(0)
    assert server.sent[-1][2] == {"revision": 0, "user": "anna", "password": "the-password", "key": "the-own-key"}
    unseen()

    # Changed somewhere else meanwhile: the current values are shown, and nothing was written over them.
    visit(base + "/settings#tab=integrations&configure=opensubtitles")
    expect(dialog.get_by_label("User name")).to_have_value("anna")
    server.saved["opensubtitles"].update(revision=7, user="ben")
    save.click()
    expect(dialog.locator("[data-says]")).to_contain_text("changed somewhere else")
    expect(dialog.get_by_label("User name")).to_have_value("ben")

    # Disconnecting asks once more and says what goes.
    drop = dialog.locator("[data-disconnect]")
    count = len(server.sent)
    drop.click()
    expect(drop).to_have_text("Disconnect now")
    expect(dialog.locator("[data-says]")).to_contain_text("The saved key and password are removed.")
    assert len(server.sent) == count
    shot("opensubtitles-disconnect")
    drop.click()
    expect(dialog).to_have_count(0)
    assert server.sent[-1] == ("DELETE", "opensubtitles", {"revision": 7})

    # The environment names one: where to change it, and no form.
    server.saved["ai"].update(source="deployment", connected=True, editable=False)
    server.refresh()
    visit(base + "/settings#tab=integrations&open=ai")
    page.locator('[data-integration="ai"] [data-service-connect]').click()
    expect(dialog).to_contain_text("SINGULARR_AI_URL")
    expect(dialog.locator("input")).to_have_count(0)
    expect(save).to_be_hidden()
    shot("ai-environment")
    server.saved["ai"].update(source="none", connected=False, editable=True)
    server.refresh()

    takes_over(page, server, base, visit, shot, unseen)

    # Home counts what is off apart from what needs attention.
    visit(base + "/?view=home")
    if width > 900:
        expect(page.get_by_role("link", name=re.compile("optional services? off"))).to_be_visible()

    # A key without the owner's rights is told so, and Setup lists what can be added later.
    server.answers["setup"] = {"step": "complete"}
    server.answers["settings"] = settings(native=True)
    visit(base + "/setup#step=review")
    later = page.locator(".su-later")
    expect(later).to_contain_text("Translates a subtitle a video already has")
    expect(later).not_to_contain_text("Makes subtitles nobody offers")
    later.scroll_into_view_if_needed()
    shot("setup-later")
    server.answers["whoami"] = {"kind": "key", "grants": [{"area": "all"}]}
    visit(base + "/settings#tab=integrations&open=ai")
    expect(page.locator('[data-integration="ai"]')).to_contain_text("Only the owner can connect this service.")
    expect(page.locator("[data-service-connect]")).to_have_count(0)
    assert not errors, errors
    page.close()


def takes_over(page, server, base, visit, shot, unseen):
    """Connecting a service that does one of Singularr's jobs: what the form says, and where it leads."""
    dialog = page.locator(".mq-dialog")
    save = dialog.locator("[data-save]")
    listed = server.answers["integrations"]["integrations"]
    before = list(listed)
    listed[:] = [r for r in listed if r["type"] not in MANAGING]
    for key in MANAGING:
        server.saved[key] = dict(server.saved["ai"], id=key, source="none", connected=False, editable=True, revision=0,
                                 address=None, user=None, model=None, keySet=False, passwordSet=False)
    types = {t["type"]: t for t in server.answers["integrations"]["types"]}
    for key, (group, optional) in MANAGING.items():
        assert types[key]["group"] == group, (key, types[key]["group"])
        visit(base + f"/settings#tab=integrations&configure={key}")
        name = types[key]["label"]
        expect(dialog.get_by_role("heading", name=f"Connect {name}")).to_be_visible()
        expect(dialog).to_contain_text(f"{name} goes on working as it does now.")
        expect(dialog).to_contain_text(re.compile("Singularr can take the .+ over from it later, with a way back"))
        save.click()
        expect(dialog.locator('[data-field="address"] .se-why')).to_have_text("Enter an address.")
        expect(dialog.locator('[data-field="key"] .se-why')).to_have_text("" if optional else "Enter its API key.")
    assert not [s for s in server.sent if s[1] in MANAGING]

    # Maintainerr works without a key. Connected, it is named as still working, with the way to its takeover.
    visit(base + "/settings#tab=integrations&configure=maintainerr")
    shot("maintainerr-connect")
    dialog.get_by_label("Address").fill("http://maintainerr:6246")
    service(server, types["maintainerr"])
    save.click()
    expect(dialog).to_have_count(0)
    assert server.sent[-1] == ("PUT", "maintainerr", {"revision": 0, "address": "http://maintainerr:6246"})
    toast = page.locator(".mq-toast").last
    expect(toast).to_contain_text("Maintainerr is connected and goes on working.")
    expect(toast.get_by_role("link", name="See how")).to_have_attribute("href", re.compile("takeover"))
    drawer = page.locator('[data-integration="maintainerr"]')
    expect(drawer).to_be_visible()
    # Its address is a name only the server knows: no link that leads nowhere. Another one opens in a tab of its own.
    expect(drawer.locator(".st-opens")).to_have_count(0)
    shot("maintainerr-connected")
    drawer.locator("[data-service-connect]").click()
    dialog.locator("[data-close]").last.click()
    server.answers["integrations/maintainerr"]["address"] = "http://10.0.0.61:6246"
    visit(base + "/settings#tab=integrations&open=maintainerr")
    opens = drawer.get_by_role("link", name="Open Maintainerr")
    expect(opens).to_have_attribute("href", "http://10.0.0.61:6246/")
    expect(opens).to_have_attribute("rel", re.compile("noopener"))
    shot("maintainerr-opens")
    drawer.locator("[data-service-connect]").click()
    drop = dialog.locator("[data-disconnect]")
    drop.click()
    expect(dialog.locator("[data-says]")).to_contain_text("Maintainerr itself is not changed.")
    drop.click()
    expect(dialog).to_have_count(0)
    assert server.sent[-1] == ("DELETE", "maintainerr", {"revision": 1})
    unseen()
    for key in MANAGING:
        del server.saved[key]
    listed[:] = before
    server.refresh()


def service(server, kind):
    """The row the server lists once the service is connected."""
    key = kind["type"]
    row = dict(server.row("ai"), id=key, type=key, typeLabel=kind["label"], group=kind["group"], name=kind["label"], state="ok",
               detail="Connected", source="saved", editable=True, configured=True, address="http://maintainerr:6246",
               reads=kind["reads"], writes=[], actions=[])
    server.answers["integrations"]["integrations"].append(row)
    server.answers[f"integrations/{key}"] = dict(row, settings=[], log=[])


if __name__ == "__main__":
    folder = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(folder))) as files, sync_playwright() as p:
        Thread(target=files.serve_forever, daemon=True).start()
        browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        try:
            for width in map(int, os.getenv("WIDTHS", "390,1440,1920").split(",")):
                for theme in os.getenv("THEMES", "light dark").split():
                    check(browser, f"http://127.0.0.1:{files.server_address[1]}", width, theme)
                    print("service connections", width, theme, "ok")
        finally:
            browser.close()
            files.shutdown()
