"""Cleanup, in Chromium against fixtures: which titles leave a library by the owner's rules.

The owner starts a trial, a stale save is refused and read again, wrong numbers are not sent, and turning removal on asks
first. The list says why a title leaves, when, and what holds it; a season, a show or a movie is kept and released, and a
removed one is restored. What stops the rules is said. Anyone else sees neither the page nor its entry. The desktop page at
1280, 1440 and 1920 pixels (`WIDTHS` to choose), light and dark; with `SHOTS_DIR` set, a picture of each.
"""
import json
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_file_changes import shot
from test_management_paths import QuietFiles, QuietServer
from test_native_first import fixture_api, native_installation, no_sideways, open_page

WEB = Path(__file__).resolve().parents[1] / "web"
NOW = "2026-01-02T15:00:00Z"
GB = 1024 ** 3
NONE = dict(leaving=0, leavingBytes=0, waiting=0, today=0, removed=0, removedBytes=0, kept=0)


def rules(key, name, kind, **more):
    return dict(library=key, name=name, kind=kind, linked=True, mode="off", scope="requested", watchedDays=3, unplayedDays=120,
                noticeDays=7, dailyLimit=5, keepDays=7, revision=0, changedAt=None, passedAt=None, problem=None, counts=NONE) | more


def title(tmdb, state="leaving", **more):
    return dict(kind="show", tmdb=tmdb, title=f"Generated Show {tmdb}", season=1, state=state, reason="watched", files=10,
                bytes=24 * GB, addedAt="2025-11-02T15:00:00Z", playedAt="2025-12-30T21:00:00Z", askedFor=["Guest"], listedAt=NOW,
                leavesAt="2099-01-09T15:00:00Z", problem=None, removedAt=None, changes=[], restorable=False, keptAt=None, keptBy=None) | more


class Fixture:
    def __init__(self, kind="owner"):
        answers = native_installation()
        answers["whoami"] = dict(kind="owner") if kind == "owner" else dict(name="Manager", kind="operator", grants=[dict(area="all")])
        self.fallback = fixture_api(answers)
        self.saved, self.asked, self.chosen, self.undone = [], [], [], []
        self.stale, self.can_delete, self.refuse = False, True, None
        self.libraries = [rules("films", "Movies", "movie"), rules(
            "tv", "Series", "show", mode="on", revision=3, passedAt=NOW,
            counts=dict(leaving=28, leavingBytes=700 * GB, waiting=1, today=2, removed=2, removedBytes=50 * GB, kept=1))]
        self.rows = dict(
            leaving=[title(1, problem="Season is still airing"), title(2, reason="unplayed", playedAt=None, askedFor=["Guest", "<b>Friend</b>"], season=0),
                     title(3, leavesAt="2020-01-01T00:00:00Z")] + [title(n) for n in range(10, 35)],
            removed=[title(4, "removing", changes=["70"]), title(5, "removed", removedAt=NOW, changes=["71", "72"], restorable=True),
                     title(6, "removed", removedAt=NOW, changes=["73"]), title(7, "restored", removedAt=NOW, changes=["74"])],
            kept=[title(8, "kept", season=None, reason=None, files=None, bytes=None, askedFor=[], keptAt=NOW, keptBy="user:owner"),
                  title(9, "kept", reason=None, files=None, bytes=None, askedFor=[], keptAt=NOW, keptBy="restored")])

    def __call__(self, route):
        request = route.request
        url = urlsplit(request.url)
        path = url.path.split("/api/v1/")[-1]
        query = {k: v[0] for k, v in parse_qs(url.query).items()}
        if path == "acquire/retention":
            return route.fulfill(json=dict(libraries=self.libraries, canDelete=self.can_delete))
        if path.startswith("acquire/file-changes/") and path.endswith("/undo"):
            self.undone.append(path.split("/")[2])
            return route.fulfill(status=202, json=dict(act="5"))
        if not path.startswith("acquire/retention/"):
            return self.fallback(route)
        library, _, what = path.removeprefix("acquire/retention/").partition("/")
        row = next(r for r in self.libraries if r["library"] == library)
        if what == "titles":
            self.asked.append(query)
            show, page = query["show"], int(query["page"])
            rows = [r for r in self.rows[show] if query.get("q", "").lower() in r["title"].lower()] if library == "tv" else []
            return route.fulfill(json=dict(library=library, page=page, more=len(rows) > page * 25, rows=rows[(page - 1) * 25:page * 25]))
        body = json.loads(request.post_data)
        if what in ("keep", "release"):
            if self.refuse:
                return route.fulfill(status=404, json=dict(title="Not found", detail=self.refuse))
            self.chosen.append((what, body))
            show = "leaving" if what == "keep" else "kept"
            self.rows[show] = [r for r in self.rows[show] if r["tmdb"] != body["tmdb"]]
            row["counts"] = row["counts"] | {show: len(self.rows[show])}
            return route.fulfill(status=204, body="")
        assert request.method == "PUT"
        if self.stale:
            self.stale = False
            row.update(revision=row["revision"] + 1, noticeDays=14)
        if body["revision"] != row["revision"]:
            return route.fulfill(status=409, json=dict(title="Settings changed", detail="Another change was saved first. Refresh and try again."))
        self.saved.append((library, body))
        row.update(body, revision=row["revision"] + 1, changedAt=NOW)
        return route.fulfill(json=row)


def rules_saved(browser, base, width, name):
    fx = Fixture()
    page, errors = open_page(browser, width, fx)
    page.goto(base + "/library?workspace=cleanup&library=films")
    form = page.get_by_role("form", name="Automatic removal")
    ask = page.get_by_role("alertdialog").or_(page.get_by_role("dialog"))
    mode = lambda label: form.get_by_role("button", name=label, exact=True)
    expect(mode("Off")).to_have_attribute("aria-pressed", "true")
    expect(form.get_by_role("button", name="Save")).to_be_disabled()
    expect(form).to_contain_text("Restorable for 7 days")
    expect(page.get_by_role("region", name="Titles")).to_be_hidden()
    shot(page, f"cleanup-off-{name}")
    mode("Trial").click()
    form.get_by_label("Days after watched").fill("400")
    form.get_by_role("button", name="Save").click()
    expect(form.get_by_label("Days after watched")).to_be_focused()
    form.get_by_label("Days after watched").fill("")
    form.get_by_label("Days without a play").fill("")
    form.get_by_role("button", name="Save").click()
    expect(page.locator(".mq-toast").last).to_have_text("Enter days after watched, or days without a play")
    assert fx.saved == []
    form.get_by_label("Days without a play").fill("90")
    form.get_by_role("button", name="Save").click()
    expect(page.locator(".mq-toast").last).to_have_text("Automatic removal: Trial")
    assert fx.saved == [("films", dict(revision=0, mode="trial", scope="requested", watchedDays=None, unplayedDays=90, noticeDays=7, dailyLimit=5))], fx.saved
    expect(mode("Trial")).to_be_focused()
    expect(page.get_by_role("region", name="Titles")).to_contain_text("No titles leaving")
    # On asks first, and no is no.
    mode("On").click()
    form.get_by_label("Titles", exact=True).select_option(label="Everything")
    expect(form).to_contain_text("Requested or not")
    form.get_by_role("button", name="Save").click()
    expect(ask).to_contain_text("Up to 5 titles a day leave after 7 days of notice. Their files can be restored for 7 days.")
    ask.get_by_role("button", name="Cancel").click()
    assert len(fx.saved) == 1
    fx.stale = True
    form.get_by_role("button", name="Save").click()
    ask.get_by_role("button", name="Save").click()
    expect(page.locator(".mq-toast").last).to_have_text("Changed elsewhere. Current settings loaded")
    expect(form.get_by_label("Days of notice")).to_have_value("14")
    expect(mode("Trial")).to_have_attribute("aria-pressed", "true")
    no_sideways(page)
    page.close()
    # The refused save is answered with a 409, which the browser logs.
    assert [e for e in errors if "409" not in e] == [], errors


def lists(browser, base, width, name):
    fx = Fixture()
    page, errors = open_page(browser, width, fx)
    page.goto(base + "/library?workspace=cleanup&library=tv")
    form, table = page.get_by_role("form", name="Automatic removal"), page.get_by_role("table", name="Titles")
    line = lambda text: table.get_by_role("row").filter(has_text=text)
    toast = page.locator(".mq-toast").last
    expect(form.locator(".ss-counts")).to_contain_text("28 titles leaving, 700 GB")
    expect(form.locator(".ss-counts")).to_contain_text("2 of 5 in 24 h")
    expect(line("Generated Show 1Season 1")).to_contain_text("On hold")
    expect(line("Generated Show 1Season 1")).to_contain_text("Season is still airing")
    expect(line("Generated Show 2Specials")).to_contain_text("Never played, added")
    expect(line("Generated Show 2Specials")).to_contain_text("Requested by Guest, <b>Friend</b>")
    expect(line("Generated Show 3Season 1")).to_contain_text("Next")
    expect(line("Generated Show 10Season 1")).to_contain_text("9 Jan 2099")
    shot(page, f"cleanup-leaving-{name}")
    no_sideways(page)
    region = page.get_by_role("region", name="Titles")
    region.get_by_role("button", name="Next", exact=True).click()
    expect(region.get_by_role("status")).to_have_text("Page 2")
    region.get_by_role("button", name="Previous", exact=True).click()
    # A season, then a whole show.
    table.get_by_role("button", name="Keep season Generated Show 3, Season 1", exact=True).click()
    expect(toast).to_have_text("Generated Show 3, Season 1 is kept")
    expect(form.locator(".ss-counts")).to_contain_text("27 titles leaving")
    table.get_by_role("button", name="Keep show Generated Show 2", exact=True).click()
    expect(toast).to_have_text("Every season of Generated Show 2 is kept")
    assert fx.chosen == [("keep", dict(kind="show", tmdb=3, season=1)), ("keep", dict(kind="show", tmdb=2))], fx.chosen
    fx.refuse = "This title is not in the catalog."
    table.get_by_role("button", name="Keep season Generated Show 1, Season 1", exact=True).click()
    expect(toast).to_have_text("This title is not in the catalog.")
    fx.refuse = None
    region.get_by_label("Title", exact=True).fill("show 34")
    region.get_by_role("button", name="Find").click()
    expect(table.get_by_role("row")).to_have_count(2)
    region.get_by_label("Title", exact=True).fill("nothing like it")
    region.get_by_role("button", name="Find").click()
    expect(region).to_contain_text("No matches")
    region.get_by_label("Title", exact=True).fill("")
    region.get_by_role("button", name="Find").click()
    # What was removed: both of its deletions are taken back.
    region.get_by_role("button", name="Removed", exact=True).click()
    expect(line("Generated Show 4")).to_contain_text("Removing")
    expect(line("Generated Show 6")).to_contain_text("Files no longer kept")
    expect(line("Generated Show 7")).to_contain_text("Restored")
    shot(page, f"cleanup-removed-{name}")
    table.get_by_role("button", name="Restore Generated Show 5, Season 1", exact=True).click()
    expect(toast).to_have_text("Restoring Generated Show 5, Season 1")
    assert fx.undone == ["71", "72"], fx.undone
    region.get_by_role("button", name="Kept", exact=True).click()
    expect(line("Generated Show 8")).to_contain_text("All seasons")
    expect(line("Generated Show 9")).to_contain_text("After it was restored")
    shot(page, f"cleanup-kept-{name}")
    table.get_by_role("button", name="Stop keeping Generated Show 8, All seasons", exact=True).click()
    expect(toast).to_have_text("Generated Show 8, All seasons follows the rules again")
    assert fx.chosen[-1] == ("release", dict(kind="show", tmdb=8))
    # The other library, by its name.
    page.get_by_role("combobox", name=re.compile("^Library")).select_option(label="Movies")
    page.wait_for_url(re.compile("library=films"))
    page.close()
    assert [e for e in errors if "404" not in e] == [], errors


def held_back(browser, base, width, name):
    fx = Fixture()
    fx.can_delete = False
    fx.libraries[1].update(mode="trial", problem="The play history is not complete.", keepDays=None)
    page, errors = open_page(browser, width, fx)
    page.goto(base + "/library?workspace=cleanup&library=tv")
    form = page.get_by_role("form", name="Automatic removal")
    expect(form).to_contain_text("The placement worker may not delete files")
    expect(form).to_contain_text("The play history is not complete.")
    expect(form).to_contain_text("Restorable until cleared by hand")
    expect(page.get_by_role("table", name="Titles")).to_contain_text("Would leave 9 Jan 2099")
    shot(page, f"cleanup-trial-{name}")
    expect(page.get_by_role("link", name="Cleanup").first).to_be_visible()
    page.close()
    fx = Fixture()
    fx.libraries = []
    page, more = open_page(browser, width, fx)
    page.goto(base + "/library?workspace=cleanup")
    expect(page.locator("main")).to_contain_text("No libraries managed by Singularr")
    page.close()
    page, others = open_page(browser, width, Fixture("operator"))
    page.goto(base + "/library?workspace=subtitles&library=tv")
    expect(page.get_by_role("heading", name="Subtitles")).to_be_visible()
    expect(page.get_by_role("link", name="Requests").first).to_be_visible()
    expect(page.get_by_role("link", name="Cleanup")).to_have_count(0)
    page.close()
    assert errors + more + others == [], errors + more + others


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
                    for part in (rules_saved, lists, held_back):
                        part(Themed(), base, width, f"{width}-{theme}")
            browser.close()
        server.shutdown()
    print("ok")
