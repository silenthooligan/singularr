"""The Automations page, in Chromium against fixtures: everything Singularr starts by itself.

Every part is read from the route its own page reads, a part that does not answer leaves the others, a problem is
counted and shown, a row leads to its page, a rule on request says how another tool starts it, and a processing rule
turns on and off with what was saved last. Nothing else is written.
The desktop page at 1280, 1440 and 1920 pixels (`WIDTHS` to choose), light and dark; with `SHOTS_DIR` set, a picture.
"""
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_file_changes import shot
from test_management_paths import QuietFiles, QuietServer
from test_native_first import fixture_api, native_installation, no_sideways, open_page

WEB = Path(__file__).resolve().parents[1] / "web"
NOW = "2026-01-02T15:00:00Z"
COUNTS = dict(monitored=400, read=400, missing=12, waiting=3, trial=0, taken=5, live=40, upgrades=31, held=2, replaced=4,
              kept=9, keptBytes=1, deleted=0, deletedBytes=0)


def named(key):
    return dict(library=key, name=dict(films="Movies", tv="Series")[key], kind=dict(films="movie", tv="show")[key])


def search(key, **more):
    return named(key) | dict(mode="on", liveSource="prowlarr", dailyLimit=200, repeatHours=24, upgrades=True, replaceMode="auto",
                             replaceLimit=35, keepDays=7, revision=1, changedAt=NOW, passedAt=NOW, problem=None, counts=COUNTS) | more


def rule(ident, name, when, **more):
    return dict(id=ident, name=name, enabled=True, when=when, atOnce=3 if when == "library" else None, library=None,
                conditions={}, service="singularr", serviceName="Tdarr", flow="convert", flowLabel="Convert to HEVC",
                version=1, canRun=True, lastMatch=NOW, counts=dict(queued=7, failed=1)) | more


def cleanup(on):
    field = lambda key, value: dict(key=f"integrations.downloads.{key}", label=key, type="bool", value=value)
    return dict(id="downloads", label="Download cleanup", fields=[
        field("giveUp", on), field("giveUpHours", 12), field("removeFailed", on), field("removeFinished", False)])


class Fixture:
    def __init__(self, kind="owner"):
        answers = native_installation()
        answers["whoami"] = dict(kind="owner") if kind == "owner" else dict(name="Manager", kind="operator", grants=[dict(area="all")])
        self.fallback = fixture_api(answers)
        self.broken, self.wrote, self.renamed = set(), [], ""
        self.answers = {
            "acquire/schedules": dict(canReplace=True, canDelete=True, sources=["prowlarr"], libraries=[
                search("films"), search("tv", mode="trial", upgrades=False, replaceMode="ask", problem="Prowlarr does not answer",
                                        counts=COUNTS | dict(trial=4, missing=0))]),
            "acquire/title-lists": dict(libraries=[
                named("films") | dict(mode="on", dailyLimit=5, revision=1, passedAt=NOW, problem=None, search="on", waiting=27, today=2,
                                      lists=[dict(source="trending", name="Trending", problem=None)]),
                named("tv") | dict(mode="off", dailyLimit=5, revision=0, passedAt=None, problem=None, search="on", waiting=0, today=0, lists=[])]),
            "acquire/subtitles/schedules": dict(libraries=[
                named("films") | dict(mode="on", whisper=True, ai=False, passedAt=NOW, problem=None, counts=dict(missing=80, taken=11))]),
            "processing/rules": dict(rules=[
                rule(1, "Shrink on demand", "request"), rule(2, "Through the shelves", "library", library=dict(open=2, left=900, held={}, waits=None)),
                rule(3, "<b>Old rule</b>", "import", enabled=False, counts={}, lastMatch=None)]),
            "acquire/retention": dict(canDelete=True, libraries=[
                named("films") | dict(mode="trial", watchedDays=30, unplayedDays=365, noticeDays=14, dailyLimit=10, passedAt=NOW,
                                      problem=None, counts=dict(leaving=6, today=0))]),
            "settings": dict(sections=[dict(id="integrations", label="Integrations", groups=[cleanup(True)])]),
        }

    def __call__(self, route):
        path = urlsplit(route.request.url).path.split("/api/v1/")[-1]
        one = re.fullmatch(r"processing/rules/(\d+)", path)
        if route.request.method != "GET":
            self.wrote.append((route.request.method, path, route.request.post_data_json))
        if one and path not in self.broken:
            saved = next(r for r in self.answers["processing/rules"]["rules"] if r["id"] == int(one[1]))
            if route.request.method == "PUT":
                saved["enabled"] = route.request.post_data_json["enabled"]
            # Another window renamed the rule since the page was read: the answer holds the newer name.
            return route.fulfill(json=saved | dict(name=saved["name"] + self.renamed, versions=[]))
        if path in self.broken:
            return route.fulfill(status=503, json=dict(title="Unavailable"))
        if path in self.answers:
            return route.fulfill(json=self.answers[path])
        return self.fallback(route)


def overview(browser, base, width, name):
    fx = Fixture()
    page, errors = open_page(browser, width, fx)
    page.goto(base + "/library?workspace=automations")
    part = lambda label: page.get_by_role("region", name=label, exact=True)
    line = lambda label, text: part(label).get_by_role("row").filter(has_text=text)
    chip = lambda label: page.get_by_role("group", name="Show").get_by_role("button", name=re.compile(f"^{label} "))
    expect(page.get_by_role("heading", name="Automations", exact=True)).to_be_visible()
    expect(page.locator(".mq-nav, nav").get_by_role("link", name="Automations", exact=True).first).to_be_visible()

    films = part("Automatic search").get_by_role("row")
    expect(films).to_have_count(5)
    expect(films.nth(1)).to_contain_text("12 missing · 5 sent in 7 days · 40 of 200 in 24 h")
    expect(films.nth(2)).to_contain_text("Replaces the file, keeps the original")
    expect(films.nth(2)).to_contain_text("31 below target · 2 waiting · 4 of 35 in 24 h")
    expect(films.nth(3)).to_contain_text("Prowlarr does not answer")
    expect(films.nth(3)).to_contain_text("4 chosen")
    expect(films.nth(4)).to_contain_text("Off")
    # With better files off nothing is compared, so there is no number to show.
    expect(films.nth(4)).not_to_contain_text("below target")
    expect(line("Import lists", "Movies")).to_contain_text("1 list · 27 waiting · 2 of 5 in 24 h")
    expect(line("Subtitles", "Movies")).to_contain_text("Downloads, makes subtitles")
    expect(line("Processing rules", "Through the shelves")).to_contain_text("2 of 3 open · 7 started · 1 failed")
    expect(line("Processing rules", "<b>Old rule</b>")).to_contain_text("Nothing started")
    expect(line("Cleanup", "Movies")).to_contain_text("30 days after watching · 365 days unplayed")
    expect(line("Downloads", "Stuck downloads")).to_contain_text("12 hours without progress")
    no_sideways(page)
    shot(page, f"automations-{name}")
    if folder := os.getenv("SHOTS_DIR"):
        page.screenshot(path=str(Path(folder) / f"automations-full-{name}.png"), full_page=True)

    # The states, counted; the choice stays in the address.
    for label, count in (("All", 14), ("On", 8), ("Trial", 2), ("Off", 4), ("Needs attention", 1)):
        expect(chip(label)).to_have_text(f"{label} {count}")
    chip("Needs attention").click()
    expect(page.get_by_role("table")).to_have_count(1)
    expect(chip("Needs attention")).to_be_focused()
    page.reload()
    expect(page.get_by_role("table")).to_have_count(1)
    chip("All").click()

    # Another tool starts a rule on request; only such a rule says so.
    expect(page.get_by_role("button", name="API call")).to_have_count(1)
    page.get_by_role("button", name="API call").click()
    dialog = page.get_by_role("dialog", name="Start Shrink on demand")
    expect(dialog.locator("code")).to_contain_text(f"{base}/api/v1/processing/rules/1/run")
    expect(dialog.get_by_role("link", name="Create key")).to_have_attribute("href", re.compile("settings.*tab=api"))
    shot(page, f"automations-start-{name}")
    dialog.get_by_role("button", name="Close").last.click()

    # A rule turns off and on; what was saved since the page was read stays.
    fx.renamed = " again"
    rules = part("Processing rules")
    rules.get_by_role("button", name="Turn off Through the shelves").click()
    expect(rules.get_by_role("button", name="Turn on Through the shelves")).to_be_focused()
    expect(line("Processing rules", "Through the shelves")).to_contain_text("Off")
    assert fx.wrote == [("PUT", "processing/rules/2", dict(name="Through the shelves again", when="library", service="singularr", flow="convert",
                                                         conditions={}, enabled=False, atOnce=3))], fx.wrote
    fx.broken = {"processing/rules/1"}
    rules.get_by_role("button", name="Turn off Shrink on demand").click()
    expect(page.get_by_text("Couldn't change the rule")).to_be_visible()
    expect(rules.get_by_role("button", name="Turn off Shrink on demand")).to_be_enabled()
    assert len(fx.wrote) == 1, fx.wrote
    fx.wrote.clear()

    # A row leads to its page.
    expect(line("Cleanup", "Movies").get_by_role("link")).to_have_attribute("href", re.compile("workspace=cleanup&library=films"))
    expect(line("Processing rules", "Shrink").get_by_role("link")).to_have_attribute("href", re.compile("processing.*tab=rules"))

    # One part does not answer: the others stand.
    fx.broken = {"acquire/title-lists"}
    page.reload()
    expect(part("Import lists")).to_contain_text("Couldn't load this part")
    expect(films).to_have_count(5)
    page.close()
    assert fx.wrote == [], fx.wrote
    assert errors == [], errors


def owner_only(browser, base, width, name):
    page, errors = open_page(browser, width, Fixture("operator"))
    page.goto(base + "/library?workspace=subtitles&library=tv")
    expect(page.get_by_role("heading", name="Subtitles")).to_be_visible()
    expect(page.get_by_role("link", name="Automations")).to_have_count(0)
    page.close()
    assert errors == [], errors


if __name__ == "__main__":
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(WEB))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in map(int, os.getenv("WIDTHS", "1280,1440,1920").split(",")):
                for theme in os.getenv("THEMES", "light dark").split():
                    class Themed:
                        def new_page(self, **options):
                            return browser.new_page(**(options | dict(color_scheme=theme)))
                    for part in (overview, owner_only):
                        part(Themed(), base, width, f"{width}-{theme}")
            browser.close()
        server.shutdown()
    print("ok")
