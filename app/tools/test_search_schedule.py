"""Automatic search on Wanted: the schedule of each library Singularr manages, in Chromium against fixtures.

Each library takes one row; its settings open on request and when the mode is changed. The owner turns a trial on, a stale save is refused and read again, the results are filtered and paged, a source not
set up cannot be picked, and an installation without such a library shows nothing. At 390, 1440 and 1920 pixels
(`WIDTHS` to choose), light and dark; with `SHOTS_DIR` set, a picture of each goes to that folder.
"""
import json
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles, QuietServer
from test_native_first import no_sideways, open_page

WEB = Path(__file__).resolve().parents[1] / "web"
NOW = "2026-01-02T15:00:00Z"


NONE = dict(monitored=0, read=0, unread=0, missing=0, waiting=0, trial=0, taken=0, live=0, upgrades=0, held=0, replaced=0,
            kept=0, keptBytes=0, deleted=0, deletedBytes=0)


def library(key, name, kind, **more):
    return dict(library=key, name=name, kind=kind, mode="off", liveSource="none", dailyLimit=50, repeatHours=72,
                upgrades=False, replaceMode="ask", replaceLimit=10, keepDays=None,
                revision=0, changedAt=None, passedAt=None, problem=None, counts=NONE) | more


def found(tmdb, outcome, **more):
    return dict(tmdb=tmdb, title=f"Generated Film {tmdb}", year=2001, season=None, episode=None, wanted=True, upgrade=False,
                checkedAt=NOW, source="collected", outcome=outcome, reason=None, release=None, act=None,
                liveAt=None, liveAgain=None) | more


def replaced(act, state, **more):
    return dict(act=act, tmdb=1300 + act, title=f"Generated Show {act}", season=2, episodes=[4], edition=None, automatic=True,
                reason="Better picture", release="r", original=f"Generated Show {act} - S02E04 - Generated Episode WEBDL-1080p.mkv",
                originalBytes=2_400_000_000, installed=f"Generated Show {act} - S02E04 - Generated Episode Bluray-1080p.mkv",
                bytes=5_100_000_000, replacedAt=NOW, state=state, goesAt=None, releasedAt=None, undoneAt=None,
                checkedAt=None, problem=None, **{"import": act}) | more


def deleted(key, **more):
    return dict(id=key, action="delete", kind="show", tmdb=1500, title="Generated Show", bytes=2_100_000_000, askedAt=NOW, doneAt=NOW,
                files=[dict(name="Generated Show - S01E01.mkv", to=None, size=2_100_000_000, season=1, episodes=[1], edition=None, companions=[])],
                state="done", goesAt="2026-01-09T15:00:00Z", undoneAt=None, removedAt=None, checkedAt=None, stopped=True, problem=None) | more


class Fixture:
    def __init__(self, libraries=True):
        self.saved, self.asked, self.returned, self.restored = [], [], [], []
        self.deleted = [deleted("d1"), deleted("d2", goesAt=None, problem="A file changed since the review")]
        self.stale = self.fail = False
        self.access = True
        self.files = [replaced(41, "kept", goesAt="2026-01-09T15:00:00Z", checkedAt=NOW), replaced(42, "kept", automatic=False),
                      replaced(43, "returned", goesAt="2026-01-11T15:00:00Z"),
                      replaced(44, "removed"), replaced(45, "kept", problem="The file changed since it was replaced"),
                      replaced(46, "lost", checkedAt=NOW, problem="The kept file changed"),
                      replaced(47, "kept", reason="Processed by Convert to HEVC", **{"import": None})]
        self.libraries = [library("films", "Movies", "movie"), library(
            "series", "TV", "show", mode="on", liveSource="direct", dailyLimit=100, repeatHours=48, revision=4,
            passedAt=NOW, problem="Metadata unavailable",
            upgrades=True, replaceMode="auto", replaceLimit=10, keepDays=7,
            counts=NONE | dict(monitored=80, read=75, unread=2, missing=1412, waiting=1390, taken=9, live=22, upgrades=318, held=6,
                               replaced=4, kept=12, keptBytes=28_800_000_000, deleted=2, deletedBytes=4_200_000_000))] if libraries else []
        self.rows = [found(n, "trial", release=f"Generated.Film.{n}.2001.1080p.WEB-DL.x265-GRP", reason="Trial")
                     for n in range(1, 26)] + [found(90, "nothing", edition="Open Matte", source="prowlarr", reason="No release fits the profile",
                                                     liveAt=NOW, liveAgain="2026-01-05T15:00:00Z"),
                                               found(91, "taken", act=71, wanted=False, release="Generated.Film.91.2001.2160p.WEB-DL.x265-GRP"),
                                               found(92, "unread", source=None, reason="TMDB has no movie 92.")]

    def __call__(self, route):
        request = route.request
        url = urlsplit(request.url)
        path = url.path.split("/api/v1/")[1]
        query = {k: v[0] for k, v in parse_qs(url.query).items()}
        if path == "acquire/schedules":
            route.fulfill(status=503 if self.fail else 200, json={} if self.fail else dict(libraries=self.libraries, sources=["direct"], canReplace=self.access, canDelete=self.access))
        elif path == "acquire/libraries/series/files/changes":
            assert query == dict(kept="true", page="1"), query
            route.fulfill(json=dict(library="series", page=1, more=False, rows=self.deleted))
        elif path.startswith("acquire/file-changes/"):
            assert request.method == "POST"
            self.restored.append(path.split("/")[2])
            self.deleted[0].update(state="restoring", goesAt=None)
            route.fulfill(status=202)
        elif path.endswith("/replacements"):
            route.fulfill(json=dict(library=path.split("/")[2], page=int(query["page"]), more=False, rows=self.files))
        elif path.startswith("acquire/replacements/"):
            assert request.method == "POST"
            act = int(path.split("/")[2])
            self.returned.append(act)
            next(r for r in self.files if r["act"] == act).update(state="returning", goesAt=None)
            route.fulfill(status=202)
        elif path.endswith("/results"):
            self.asked.append((path.split("/")[2], query))
            asked = query.get("outcome")
            rows = [r for r in self.rows if r["outcome"] == asked or (not asked and r["outcome"] != "unread")]
            page = int(query["page"])
            route.fulfill(json=dict(library=path.split("/")[2], page=page, more=len(rows) > page * 25,
                                    rows=rows[(page - 1) * 25:page * 25]))
        elif path.startswith("acquire/schedules/"):
            assert request.method == "PUT"
            row = next(r for r in self.libraries if r["library"] == path.split("/")[2])
            body = json.loads(request.post_data)
            if self.stale:
                self.stale = False
                row.update(revision=row["revision"] + 1, dailyLimit=10)
            if body["revision"] != row["revision"]:
                route.fulfill(status=409, json=dict(title="Schedule changed", detail="Another change was saved first. Refresh and try again."))
                return
            self.saved.append((row["library"], body))
            row.update(body, revision=row["revision"] + 1, changedAt=NOW, keepDays=body["keepDays"] or None)
            route.fulfill(json=row)
        else:
            assert request.method == "GET", request.url
            route.fulfill(json={"whoami": dict(kind="owner"),
                                "workspace": dict(name="Test", libraries=[], integrations=[]),
                                "activity/queue": dict(queue=[]), "activity/wanted": dict(wanted=[]),
                                "activity/history": dict(history=[]),
                                "acquire/backlog": dict(libraries=[], page=1, more=False, rows=[]),
                                "acquire/series-backlog": dict(libraries=[], shows=[], seasons=[], episodes=[], page=1),
                                }.get(path, {}))


def shot(target, name):
    if folder := os.getenv("SHOTS_DIR"):
        Path(folder).mkdir(parents=True, exist_ok=True)
        target.screenshot(path=str(Path(folder) / f"{name}.png"))


def opened(browser, base, width, fx, at="#tab=wanted"):
    page, errors = open_page(browser, width, fx)
    page.goto(base + "/activity" + at)
    return page, errors, page.get_by_role("region", name="Automatic search")


def schedule(browser, base, width, name):
    fx = Fixture()
    page, errors, section = opened(browser, base, width, fx)
    films, series = (section.get_by_role("form", name=n) for n in ("Movies", "TV"))
    expect(films.get_by_role("button", name="Off")).to_have_attribute("aria-pressed", "true")
    # One row per library, the one without a monitored title last; the settings open on request.
    assert section.get_by_role("form").evaluate_all("forms => forms.map(f => f.getAttribute('aria-label'))") == ["TV", "Movies"]
    expect(films).to_contain_text("No monitored titles")
    expect(films.get_by_role("button", name="Save")).to_have_count(0)
    expect(films.get_by_label("Live source")).to_be_hidden()
    settings = films.get_by_role("button", name="Settings")
    settings.click()
    expect(settings).to_have_attribute("aria-expanded", "true")
    expect(films.get_by_role("button", name="Save")).to_be_disabled()
    expect(films.get_by_role("button", name="Results")).to_have_count(0)
    expect(series).to_contain_text("1,412 missing")
    expect(series).to_contain_text("22 of 100 live searches in 24 h")
    expect(series).to_contain_text("75 of 80 titles read · 2 titles without data")
    expect(series.get_by_role("status")).to_contain_text("Metadata unavailable")
    for manager in ("Prowlarr", "Jackett"):
        expect(films.get_by_role("option", name=manager)).to_be_disabled()
    shot(section, f"schedule-{name}")

    settings.click()
    expect(films.get_by_label("Live source")).to_be_hidden()

    # A trial, with the source set up: one save, over the revision read. The change opens the settings.
    films.get_by_role("button", name="Trial").press("Enter")
    expect(films).to_contain_text("sends nothing")
    films.get_by_label("Live source").select_option("direct")
    limit = films.get_by_label("Live searches per day")
    limit.fill("0")
    films.get_by_role("button", name="Save").click()
    assert not fx.saved
    limit.fill("20")
    films.get_by_role("button", name="Save").click()
    expect(films.get_by_role("button", name="Save")).to_be_disabled()
    assert fx.saved == [("films", dict(revision=0, mode="trial", liveSource="direct", dailyLimit=20, repeatHours=72,
                                       upgrades=False, replaceMode="ask", replaceLimit=10, keepDays=0))]
    expect(films.get_by_role("button", name="Trial")).to_have_attribute("aria-pressed", "true")

    # Another tab saved first: refused, and the page reads what is there.
    fx.stale = True
    films.get_by_role("button", name="On", exact=True).click()
    films.get_by_role("button", name="Save").click()
    expect(page.locator(".mq-toast").last).to_contain_text("Current settings loaded")
    expect(films.get_by_label("Live searches per day")).to_have_value("10")
    expect(films.get_by_role("button", name="Trial")).to_have_attribute("aria-pressed", "true")
    assert len(fx.saved) == 1

    films.get_by_role("button", name="Results").click()
    rows = films.locator("tbody tr")
    expect(rows).to_have_count(25)
    expect(rows.first).to_contain_text("Trial choice")
    expect(rows.first.get_by_role("link")).to_have_attribute("href", re.compile("movie-1.*library=films"))
    no_sideways(page)
    shot(films, f"results-{name}")
    films.get_by_role("button", name="Next").click()
    expect(rows).to_have_count(2)
    expect(rows.last).to_contain_text("No longer wanted")
    films.get_by_role("button", name="No match").click()
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("No release fits the profile")
    expect(rows).to_contain_text("2001 · Open Matte")
    expect(rows).to_contain_text(re.compile("Live search from .*5 Jan"))
    assert fx.asked[-1] == ("films", dict(page="1", outcome="nothing"))
    films.get_by_role("button", name="Held").click()
    expect(films).to_contain_text("No results")
    films.get_by_role("button", name="No data").click()
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("TMDB has no movie 92.")
    no_sideways(page)
    shot(films, f"unread-{name}")
    films.get_by_role("button", name="Results").click()
    expect(films.locator("table")).to_have_count(0)
    better_files(page, fx, films, series, name)

    # One kind alone, and away from Wanted.
    page.locator("#kind").get_by_role("button", name="Shows").click()
    expect(films).to_have_count(0)
    expect(series).to_be_visible()
    page.evaluate("MQ.hash.set({tab: 'history'})")
    expect(page.locator("[data-search-schedule]")).to_be_hidden()
    assert not errors, errors
    page.close()


def better_files(page, fx, films, series, name):
    """Files replaced without asking: said before it starts, listed after, and each original can come back."""
    ask = page.get_by_role("alertdialog").or_(page.get_by_role("dialog"))
    expect(series).to_contain_text("318 can be upgraded")
    expect(series).to_contain_text("6 better files waiting · 4 of 10 replaced in 24 h · 12 replaced files kept")
    limit = films.get_by_label("Replacements per day")
    expect(limit).to_be_disabled()
    films.get_by_label("Search for").select_option("Missing titles and upgrades")
    films.get_by_label("Better files", exact=True).select_option("Replace automatically")
    expect(limit).to_be_enabled()
    limit.fill("5")
    films.get_by_label("Keep replaced and deleted files").select_option("14 days")
    expect(films).to_contain_text("Then removed for good")
    before = len(fx.saved)
    films.get_by_role("button", name="Save").click()
    expect(ask).to_contain_text("Better files replace the ones in Movies, up to 5 a day")
    expect(ask).to_contain_text("Replaced and deleted files are removed for good after 14 days")
    ask.get_by_role("button", name="Cancel").click()
    assert len(fx.saved) == before
    films.get_by_role("button", name="Save").click()
    ask.get_by_role("button", name="Save").click()
    expect(films.get_by_role("button", name="Save")).to_be_disabled()
    assert fx.saved[-1][1] | dict(revision=0) == dict(revision=0, mode="trial", liveSource="direct", dailyLimit=10,
        repeatHours=72, upgrades=True, replaceMode="auto", replaceLimit=5, keepDays=14)

    series.get_by_role("button", name="Replaced files").click()
    rows = series.locator("tbody tr")
    expect(rows).to_have_count(7)
    expect(rows.nth(0)).to_contain_text("Replaced automatically")
    expect(rows.nth(0)).to_contain_text(re.compile("Original kept until .*9 Jan"))
    expect(rows.nth(1)).to_contain_text("Replaced manually")
    expect(rows.nth(2)).to_contain_text("Original back")
    expect(rows.nth(2)).to_contain_text(re.compile("Replacement kept until .*11 Jan"))
    expect(rows.nth(3).get_by_role("button")).to_have_count(0)
    expect(rows.nth(4)).to_contain_text("The file changed since it was replaced")
    expect(rows.nth(0)).to_contain_text("Kept file checked")
    expect(rows.nth(5)).to_contain_text("Cannot be restored")
    expect(rows.nth(5)).to_contain_text("The kept file changed")
    expect(rows.nth(5).get_by_role("button")).to_have_count(0)
    # A processing run made it, not an import.
    expect(rows.nth(6)).to_contain_text("Processed by Convert to HEVC")
    expect(rows.nth(6)).not_to_contain_text(re.compile("automatically|manually"))
    no_sideways(page)
    shot(series, f"replaced-{name}")
    rows.nth(0).get_by_role("button", name="Bring back").click()
    ask.get_by_role("button", name="Bring back").click()
    expect(rows.nth(0)).to_contain_text("Returning")
    expect(rows.nth(0).get_by_role("button")).to_have_count(0)
    assert fx.returned == [41]

    # Deleted files, and the way back.
    series.get_by_role("button", name="Deleted files").click()
    expect(rows).to_have_count(2)
    expect(rows.nth(0)).to_contain_text(re.compile("Kept until .*9 Jan"))
    expect(rows.nth(1)).to_contain_text("A file changed since the review")
    no_sideways(page)
    shot(series, f"deleted-{name}")
    rows.nth(0).get_by_role("button", name="Restore").click()
    expect(rows.nth(0)).to_contain_text("Restoring")
    assert fx.restored == ["d1"]
    series.get_by_role("button", name="Replaced files").click()
    expect(rows).to_have_count(7)
    rows.nth(6).get_by_role("button", name="Bring back").click()
    expect(ask).to_contain_text("The file in its place is kept aside.")
    expect(ask).not_to_contain_text("replaced automatically")
    ask.get_by_role("button", name="Bring back").click()
    expect(rows.nth(6)).to_contain_text("Returning")
    assert fx.returned == [41, 47]

    # The placement worker's switches are off: said, with the way there.
    fx.access = False
    page.locator("[data-ss-refresh]").click()
    expect(series).to_contain_text("The placement worker may not replace files.")
    expect(series).to_contain_text("The placement worker may not delete files.")
    expect(series.get_by_role("link", name="Open Integrations").first).to_be_visible()
    expect(rows.nth(1).get_by_role("button", name="Bring back")).to_be_disabled()
    fx.access = True
    series.get_by_role("button", name="Replaced files").click()
    expect(rows).to_have_count(0)


def absent(browser, base, width):
    fx = Fixture(libraries=False)
    page, errors, _ = opened(browser, base, width, fx)
    expect(page.locator("#kind").get_by_role("button", name="Shows")).to_be_visible()
    expect(page.locator("[data-search-schedule]")).to_be_hidden()
    assert not errors, errors
    fx = Fixture()
    fx.fail = True
    page.close()
    page, _, section = opened(browser, base, width, fx)
    expect(section).to_contain_text("Couldn't load automatic search")
    fx.fail = False
    section.get_by_role("button", name="Retry").click()
    expect(section.get_by_role("form", name="TV")).to_be_visible()
    page.close()


if __name__ == "__main__":
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(WEB))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in map(int, os.getenv("WIDTHS", "390,1440,1920").split(",")):
                for theme in os.getenv("THEMES", "light dark").split():
                    class Themed:
                        def new_page(self, **options):
                            return browser.new_page(**(options | dict(color_scheme=theme)))
                    schedule(Themed(), base, width, f"{width}-{theme}")
                absent(browser, base, width)
            browser.close()
        server.shutdown()
    print("ok")
