"""A finished download imported by hand from Downloads, in Chromium against fixtures.

What it is (library, title, season), the reading, then each file: its edition or episodes, the decision and the new
name before anything is written. A file the quality profile refuses goes in once told to; only what was shown is sent
back. An import whose files could not be told is matched from its details. What cannot be imported says why. At 390,
1440 and 1920 pixels (`WIDTHS` to choose), light and dark; with `SHOTS_DIR` set, a picture of each goes to that folder.
"""
import copy
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_file_changes import shot
from test_management_paths import QuietFiles, QuietServer
from test_native_first import no_sideways, open_page

WEB = Path(__file__).resolve().parents[1] / "web"
NOW = "2026-01-02T15:00:00Z"
FILMS = dict(name="Movies", id="films", kind="movie", ownerDefined=True, management="native", nativeSearchRevision=2)
SERIES = dict(name="TV", id="series", kind="show", ownerDefined=True, management="native", nativeSearchRevision=4)
MOVIE = "Generated.Film.2001.1080p.WEB-DL.DDP5.1.H.264-GRP"
SEASON = "Generated.Show.Complete.1080p.WEB-DL-GRP"


def download(key, release, kind, title, **more):
    return dict(id=key, instance="a" * 64, kind=kind, title=dict(id=None, kind=kind, title=title), release=release, client="Downloads",
                clientId="torrents", added="2026-01-02T10:00:00Z", stage="unassigned", size=8_400_000_000, done=8_400_000_000, progress=100,
                attention=dict(reason="Not in any manager's queue or grab history", since=NOW), trace=[], timeline=[]) | more


def imported(id, download, kind, title, season=None, **more):
    return dict(id=id, revision=1, state="found", status="Importing", reason=None, wait=None, expected=False, notReplaced=None, since=None,
                kind=kind, title=title, year=2001, tmdbId=4242, titleId=None, season=season, episodes=[], edition=None, profile="hd",
                library=dict(id="films" if kind == "movie" else "series", name="Movies" if kind == "movie" else "TV", revision=2, current=2),
                byHand=True, client="torrents", downloadId=download, release=MOVIE, contentPath="/downloads/x", createdAt=NOW, updatedAt=NOW,
                closedAt=None, files=[], actions=["retry", "cancel"]) | more


class Fixture:
    def __init__(self, libraries=(FILMS, SERIES)):
        self.libraries = list(libraries)
        self.queue = [download("q-aa", MOVIE, "movie", "Generated Film"), download("q-bb", SEASON, "show", "Generated Show"),
                      download("q-cc", "Other.Film.2002.1080p-GRP", "movie", "Other Film", progress=40, stage="downloading", attention=None),
                      download("q-dd", "Managed.Film.2003.1080p-GRP", "movie", "Managed Film", stage="importing", manager="Radarr", managerId="radarr", attention=None)]
        self.imports, self.started, self.previews, self.confirmed, self.canceled = {}, [], [], [], []
        self.refuse_start = None
        self.reads = 0
        self.held = False

    def choices(self, item):
        show = item["kind"] == "show"
        file = lambda n, name, **more: dict(ordinal=n, name=name, size=2_100_000_000, seconds=2700.0, suggested=True, episodes=[], edition=None, reason=None) | more
        return dict(revision=item["revision"], kind=item["kind"], title=item["title"], year=2001, season=item["season"], **{"import": item["id"]},
                    episodes=[dict(number=n, title=f"Part {n}") for n in range(1, 5)] if show else [],
                    editions=[] if show else [dict(key="theatrical", label="Theatrical"), dict(key="extended", label="Extended")],
                    files=[file(1, "generated.show.s01e01.mkv", episodes=[1]), file(2, "generated.show.s01e02.mkv", episodes=[2]),
                           file(3, "bonus.mkv", suggested=False, reason="Needs a match")] if show
                    else [file(1, MOVIE + ".mkv", edition="theatrical")])

    def review(self, item, body):
        files = []
        for f in body["files"]:
            refused = item["kind"] == "movie" and not f["accept"]
            replace = self.held
            target = f"Generated Film (2001) [WEBDL-1080p]-GRP.mkv" if item["kind"] == "movie" else \
                f"Generated Show - S01E{f['episodes'][0]:02}{'-E%02d' % f['episodes'][-1] if len(f['episodes']) > 1 else ''} [WEBDL-1080p]-GRP.mkv"
            outcome = "refused" if refused else "replace" if replace else "place"
            files.append(dict(ordinal=f["ordinal"], name="x.mkv", version="v1", episodes=f.get("episodes", []), edition=f.get("edition"), outcome=outcome,
                decision=None if refused else "Quality upgrade" if replace else "No file held", reason="Release group blocked" if refused else None,
                acceptable=refused, target=target if outcome == "place" else None, destination=None))
        ready = all(f["outcome"] == "place" for f in files) or (len(files) == 1 and files[0]["outcome"] == "replace")
        return {"import": item["id"]} | dict(revision=item["revision"], library=item["library"]["id"], libraryRevision=2, profile="hd", policy="p", title=item["title"],
                    tmdbId=4242, season=item["season"], files=files, ready=ready, queued=False)

    def __call__(self, route):
        request = route.request
        url = urlsplit(request.url)
        path = url.path.split("/api/v1/")[1]
        parts = path.split("/")
        if path == "imports" and request.method == "POST":
            body = request.post_data_json
            if self.refuse_start:
                return route.fulfill(status=400, json=dict(title="Bad request", detail=self.refuse_start))
            self.started.append(body)
            show = "season" in body
            item = imported(len(self.started) + 6, body["downloadId"], "show" if show else "movie", "Generated Show" if show else "Generated Film", body.get("season"))
            self.imports[item["id"]] = item
            return route.fulfill(status=201, json=item)
        if parts[0] == "imports" and len(parts) > 1:
            item = self.imports[int(parts[1])]
            if len(parts) == 2:
                self.reads += 1
                answer = copy.deepcopy(item)
                if item["state"] == "found":     # The pass reads it between two looks.
                    item.update(state="unmatched", status="Waiting", reason="Needs a match", actions=["match", "retry", "cancel"], revision=2)
                return route.fulfill(json=answer)
            if parts[2] == "cancel":
                self.canceled.append((item["id"], parse_qs(url.query)["revision"][0]))
                item.update(state="cancelled", status="Canceled", closedAt=NOW, actions=[])
                return route.fulfill(json=item)
            assert parts[2] == "match", path
            if request.method == "GET":
                return route.fulfill(json=self.choices(item))
            body = request.post_data_json
            if body["revision"] != item["revision"]:
                return route.fulfill(status=400, json=dict(title="Bad request", detail="The files changed since the review. Review them again."))
            if sorted(e for f in body["files"] for e in f.get("episodes", [])) != sorted({e for f in body["files"] for e in f.get("episodes", [])}):
                return route.fulfill(status=400, json=dict(title="Bad request", detail="Two files for one episode."))
            confirm = body.pop("confirm", None)
            answer = self.review(item, body)
            if confirm is None:
                self.previews.append(body)
                return route.fulfill(json=answer)
            assert confirm == answer, "only what was shown is confirmed"
            self.confirmed.append(body)
            return route.fulfill(json=answer | dict(queued=True))
        assert request.method == "GET", request.url
        query = parse_qs(url.query).get("q", [""])[0].lower()
        titles = [dict(id="movie-4242", kind="movie", title="Generated Film", year=2001, poster=None), dict(id="movie-77", kind="movie", title="Generated Film II", year=2004, poster=None),
                  dict(id="show-1396", kind="show", title="Generated Show", year=2010, poster=None)]
        record = {
            "whoami": dict(name="Tester", kind="owner", grants=[]),
            "workspace": dict(name="Test", user=dict(name="Tester", role="owner"), libraries=self.libraries, server={},
                              integrations=[dict(id="radarr", name="Radarr", type="radarr", actions=[])]),
            "activity/queue": dict(queue=self.queue), "activity/history": dict(history=[]), "activity/wanted": dict(wanted=[]),
            "processing": dict(runs=[], flows=[], services=[], counts={}),
            "requests/intents": dict(page=1, total=0, per_page=100, items=[]),
            "search": dict(library=[], titles=[t for t in titles if query and query in t["title"].lower()], people=[], collections=[]),
            "metadata/titles/show/1396": dict(id="show-1396", title="Generated Show", kind="show", year=2010, seasons=[dict(number=0, name="Specials"), dict(number=1, name="Season 1")]),
        }.get(path)
        return route.fulfill(json=record) if record is not None else route.fulfill(status=404, json=dict(title="Not found", status=404))


def opened(browser, base, width, fx, key):
    page, errors = open_page(browser, width, fx)
    page.goto(f"{base}/activity#tab=queue")
    row = page.locator(f'tr[data-id="{key}"]')
    row.get_by_role("button", name="More actions").click()
    return page, errors, page.get_by_role("menuitem", name="Import manually").or_(page.locator(".mq-menu-item", has_text="Import manually"))


def fits(page):
    no_sideways(page)
    assert page.get_by_role("dialog").evaluate("d => [d,...d.querySelectorAll('td,.mq-dialog-body')].every(e => e.scrollWidth <= e.clientWidth + 1)")


def movie(browser, base, width, name):
    fx = Fixture()
    page, errors, item = opened(browser, base, width, fx, "q-aa")
    item.click()
    dialog = page.get_by_role("dialog", name="Import manually")
    go = dialog.locator("[data-mi-go]")
    expect(dialog).to_contain_text(MOVIE)
    expect(dialog.get_by_label("Library")).to_have_value("films")
    expect(dialog.get_by_role("radio")).to_have_count(2)
    expect(go).to_be_disabled()
    expect(dialog.get_by_label("Season")).to_be_hidden()
    dialog.get_by_role("radio").first.check()
    expect(go).to_be_enabled()
    fits(page)
    shot(page, f"import-title-{name}")
    # Refused by the server: said here, and nothing is lost.
    fx.refuse_start = "The download is not finished."
    go.click()
    expect(dialog.get_by_role("alert")).to_contain_text("The download is not finished.")
    fx.refuse_start = None
    go.click()
    rows = dialog.locator("[data-mi-file]")
    expect(rows).to_have_count(1, timeout=9000)
    assert fx.started == [dict(client="torrents", downloadId="aa", library="films", tmdbId=4242)], fx.started
    # The quality profile refuses it: the owner takes it all the same.
    expect(rows.first).to_contain_text("Release group blocked")
    expect(go).to_be_disabled()
    expect(dialog.locator("[data-mi-note]")).to_have_text("1 file not ready")
    fits(page)
    shot(page, f"import-refused-{name}")
    rows.first.get_by_text("Import anyway").click()
    expect(rows.first).to_contain_text("Generated Film (2001) [WEBDL-1080p]-GRP.mkv")
    expect(rows.first).to_contain_text("Ready")
    dialog.get_by_label("Edition of").select_option("extended")
    expect(rows.first).to_contain_text("Release group blocked")
    rows.first.get_by_text("Import anyway").click()
    expect(go).to_have_text("Import 1 file")
    expect(go).to_be_enabled()
    go.click()
    expect(dialog).to_have_count(0)
    expect(page.locator(".mq-toast").last).to_contain_text("Importing 1 file")
    assert fx.confirmed == [dict(revision=2, files=[dict(ordinal=1, edition="extended", accept=True)])], fx.confirmed
    assert not errors, errors
    page.close()


def season(browser, base, width, name):
    fx = Fixture()
    page, errors, item = opened(browser, base, width, fx, "q-bb")
    item.click()
    dialog = page.get_by_role("dialog", name="Import manually")
    go = dialog.locator("[data-mi-go]")
    expect(dialog.get_by_label("Library")).to_have_value("series")
    dialog.get_by_role("radio").first.check()
    expect(dialog.get_by_label("Season")).to_be_visible()
    expect(go).to_be_disabled()
    dialog.get_by_label("Season").select_option("1")
    go.click()
    rows = dialog.locator("[data-mi-file]")
    expect(rows).to_have_count(3, timeout=9000)
    assert fx.started[0] == dict(client="torrents", downloadId="bb", library="series", tmdbId=1396, season=1)
    expect(go).to_have_text("Import 2 files")
    expect(go).to_be_enabled()
    # A file its name did not tell stays out until its episode is chosen.
    expect(rows.nth(2).get_by_role("checkbox")).not_to_be_checked()
    expect(rows.nth(2)).to_contain_text("Needs a match")
    dialog.get_by_label("Episode of bonus.mkv", exact=True).select_option("2")
    expect(dialog.get_by_role("alert")).to_contain_text("Two files for one episode.")
    expect(go).to_be_disabled()
    dialog.get_by_label("Episode of bonus.mkv", exact=True).select_option("3")
    dialog.get_by_label("Last episode of bonus.mkv").select_option("4")
    expect(rows.nth(2)).to_contain_text("S01E03-E04")
    expect(go).to_have_text("Import 3 files")
    rows.nth(0).get_by_role("checkbox").first.uncheck()
    expect(go).to_have_text("Import 2 files")
    expect(go).to_be_enabled()
    fits(page)
    shot(page, f"import-season-{name}")
    # The wrong title: this import is canceled, and another can be chosen.
    dialog.get_by_role("button", name="Change title").click()
    expect(dialog.get_by_role("radio").first).to_be_visible()
    assert fx.canceled == [(7, "2")], fx.canceled
    go.click()
    expect(rows).to_have_count(3, timeout=9000)
    # Changed meanwhile: refused, and read again.
    expect(go).to_be_enabled()
    fx.imports[8]["revision"] = 3
    go.click()
    expect(dialog.get_by_role("alert")).to_contain_text("changed since the review")
    dialog.get_by_role("button", name="Read again").click()
    expect(go).to_be_enabled(timeout=9000)
    # A better file than the library's is reviewed on its own afterwards.
    fx.held = True
    rows.nth(0).get_by_role("checkbox").first.uncheck()
    expect(dialog.locator("[data-mi-note]")).to_have_text("Replacement needs a review next")
    go.click()
    expect(page.locator(".mq-toast").last).to_contain_text("Replacement ready for review")
    assert fx.confirmed == [dict(revision=3, files=[dict(ordinal=2, episodes=[2], accept=False)])], fx.confirmed
    assert not errors, errors
    page.close()


def details(browser, base, width):
    """An import whose files could not be told, from its details; and what cannot be imported by hand."""
    fx = Fixture()
    fx.imports[3] = imported(3, "AA", "movie", "Generated Film", state="unmatched", status="Waiting", reason="Needs a match", byHand=False, revision=5, actions=["match", "retry", "cancel"],
        files=[dict(ordinal=1, name=MOVIE + ".mkv", kind="video", state="unmatched", reason="Needs a match", expected=False, season=None, episodes=[], size=2_100_000_000, source="/downloads/x.mkv")])
    fx.queue[0].update(stage="importing", deliveryAct=9, attention=dict(reason="Needs a match", since=NOW), **{"import": fx.imports[3]})
    page, errors = open_page(browser, width, fx)
    page.goto(f"{base}/activity#tab=queue")
    page.locator('tr[data-id="q-aa"]').click()
    drawer = page.locator(".mq-drawer")
    drawer.get_by_role("button", name="Match files").click()
    dialog = page.get_by_role("dialog", name="Import manually")
    expect(dialog.locator("[data-mi-file]")).to_have_count(1, timeout=9000)
    expect(dialog.get_by_role("button", name="Change title")).to_be_hidden()
    page.keyboard.press("Escape")
    expect(dialog).to_have_count(0)
    # A download no manager owns offers it in its details too.
    page.locator('tr[data-id="q-bb"]').click()
    drawer.get_by_role("button", name="Import manually").click()
    expect(dialog.get_by_label("Library")).to_have_value("series")
    page.keyboard.press("Escape")
    expect(dialog).to_have_count(0)
    for key, why in (("q-cc", "Download not finished"), ("q-dd", "In the Radarr queue")):
        page.locator(f'tr[data-id="{key}"]').get_by_role("button", name="More actions").click()
        entry = page.locator(".mq-menu-item", has_text="Import manually")
        expect(entry).to_have_attribute("aria-disabled", "true")
        expect(entry).to_have_attribute("data-tip", why)
        page.keyboard.press("Escape")
    assert not fx.started and not errors, errors
    page.close()
    fx = Fixture([FILMS | dict(management="connected", manager="radarr", nativeSearchRevision=None)])
    page, errors, item = opened(browser, base, width, fx, "q-aa")
    expect(item).to_have_attribute("data-tip", "Needs a Singularr library")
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
                    movie(Themed(), base, width, f"{width}-{theme}")
                    season(Themed(), base, width, f"{width}-{theme}")
                details(browser, base, width)
            browser.close()
        server.shutdown()
    print("ok")
