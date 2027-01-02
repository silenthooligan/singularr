"""A title's files renamed and deleted from its page, and its folder moved, in Chromium against fixtures.

The review shows what a rename changes and picks it; a deletion starts with nothing picked, says how long the files can
come back and unmonitors the title unless told not to. A move names the library's other folders. A file that may not change cannot be picked. What was sent is
followed until the worker is done, and each change has its way back. A library without write access, a review that went
stale and a failed read say so. A file is given another edition, one of the list or one by its own name, and its review
follows. A file that runs as long as three episodes is given them, from the title page or in the dialog. At 390, 1440 and 1920 pixels (`WIDTHS` to choose), light and dark; with `SHOTS_DIR` set,
a picture of each goes to that folder.
"""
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
FILMS = dict(name="Movies", id="films", kind="movie", ownerDefined=True, management="native", nativeSearchRevision=2)
MORE = FILMS | dict(name="Archive", id="archive")
SERIES = dict(name="TV", id="series", kind="show", ownerDefined=True, management="native", nativeSearchRevision=4)
FOLDER = "/media/movies/Generated Film (2001) {tmdb-4242}"
OTHERS = ["/media/movies-4k", "/media/kept"]
RELEASE = "Generated.Film.2001.1080p.WEB-DL.DDP5.1.H.264-GRP"
NEW = "Generated Film (2001) {edition-Extended} [WEBDL-1080p][EAC3 5.1][h264]-GRP"


LISTED = [("theatrical", "Theatrical"), ("directors-cut", "Director's Cut"), ("extended", "Extended")]
UNNAMED = "Name each edition in up to 60 letters and digits."


def file(name, **more):
    return dict(path=f"{FOLDER}/{name}", name=name, size=8_400_000_000, season=None, episodes=[], edition=None, editionKey=None, offBy=None,
                madeFrom=None, byLength=False, companions=[],
                status="changed", proposed=None, reason=None, kept=None, monitored=True, review="r-" + name) | more


class Fixture:
    def __init__(self, libraries=(FILMS, SERIES)):
        self.libraries = list(libraries)
        self.sent, self.undone, self.reads = [], [], 0
        self.access = True
        self.stale = self.fail = False
        self.others, self.busy, self.folder = list(OTHERS), None, FOLDER
        self.keep = 7
        self.long = False
        self.changes = []
        self.films = [
            file(RELEASE + ".mkv", proposed=NEW + ".mkv", edition="Extended", editionKey="extended",
                 companions=[dict(name=RELEASE + ".en.srt", size=90_000, proposed=NEW + ".en.srt")]),
            file("Generated Film (2001) [Bluray-2160p]-GRP.mkv", status="unchanged", size=61_000_000_000,
                 proposed="Generated Film (2001) [Bluray-2160p]-GRP.mkv", kept="An import is under way"),
            file("other.mkv", status="skipped", reason="Its name is another title's")]
        self.episodes = {n: [file(f"generated.show.s0{n}e0{e}.mkv", season=n, episodes=[e], size=2_100_000_000,
                                  proposed=f"Generated Show (2010) - S0{n}E0{e} - Episode {e} [WEBDL-1080p]-GRP.mkv") for e in (1, 2, 3)]
                         for n in (1, 2)}

    def files(self, library, query):
        show = query["kind"] == "show"
        season = int(query.get("season", 1)) if show else None
        files = self.episodes[season] if show else self.films if library == "films" else []
        if self.long and show and season == 1:
            files = [files[0] | dict(likely=dict(first=1, last=3))] + files[3:]
        if "firstEpisode" in query:
            files = [self.holding(f, int(query["firstEpisode"]), int(query["lastEpisode"])) if f["path"] == query["file"] else f for f in files]
        if "edition" in query:
            files = [self.given(f, query["edition"]) if f["path"] == query["file"] else f for f in files]
        return dict(library=library, kind=query["kind"], tmdb=int(query["tmdb"]), title="Generated", season=season,
                    seasons=[1, 2] if show else [], episodes=[1, 2, 3] if show else [], folder=self.folder if files else None, folders=self.others if files else [],
                    folderKept=self.busy, canMove=self.access, files=files, others=0 if show else 2,
                    problem=None, canRename=self.access, canDelete=self.access, keepDays=self.keep)

    @staticmethod
    def given(f, edition):
        """A file as the review shows it with another edition: named after it, and with a stamp of its own."""
        key, label = next(((k, v) for k, v in LISTED if edition in (k, v)), ("other:" + edition.lower().replace(" ", "-"), edition))
        base = f["name"].split(" {edition-")[0].split(" [")[0].removesuffix(".mkv")
        name = f["name"] if "{edition-" + label + "}" in f["name"] else f"{base} {{edition-{label}}} [Bluray-1080p]-GRP.mkv"
        return f | dict(edition=label, editionKey=key, offBy=None, madeFrom=None, byLength=False, status="changed", proposed=name, review=f"{f['review']}-{key}")

    @staticmethod
    def holding(f, first, last):
        """A file as the review shows it with the episodes the owner says it holds."""
        held = f | dict(episodes=list(range(first, last + 1)), review=f"{f['review']}-{first}-{last}")
        if (first, last) == (2, 3):
            return held | dict(status="skipped", proposed=None, reason="Episode 2 has a file of its own.")
        return held | dict(status="changed", proposed=f"Generated Show (2010) - S01E0{first}-E0{last} - Episode {first} [WEBDL-1080p]-GRP.mkv")

    def settle(self):
        """What the worker does between two reads: every open change done."""
        for c in self.changes:
            if c["state"] == "waiting":
                c.update(state="done", doneAt=NOW, goesAt="2026-01-09T15:00:00Z" if c["action"] == "delete" else None)
                if c["action"] == "delete":
                    self.films = [f for f in self.films if f["name"] not in [x["name"] for x in c["files"]]]
            elif c["state"] == "restoring":
                c.update(state="restored", undoneAt=NOW, goesAt=None)

    def __call__(self, route):
        request = route.request
        url = urlsplit(request.url)
        path = url.path.split("/api/v1/")[1]
        query = {k: v[0] for k, v in parse_qs(url.query).items()}
        parts = path.split("/")
        if path.startswith("acquire/libraries/") and path.endswith("/files"):
            self.reads += 1
            if query.get("edition") == "!!!":
                return route.fulfill(status=400, json=dict(title="Bad request", detail=UNNAMED))
            if self.fail:
                return route.fulfill(status=503, json=dict(title="Unavailable"))
            return route.fulfill(json=self.files(parts[2], query))
        if path.endswith("/files/changes") and request.method == "POST":
            body = request.post_data_json
            if any(f.get("edition") == "!!!" for f in body.get("files", [])):
                return route.fulfill(status=400, json=dict(title="Bad request", detail=UNNAMED))
            if self.stale:
                self.stale = False
                return route.fulfill(status=400, json=dict(title="Bad request", detail="The files changed since the review. Review them again."))
            self.sent.append((parts[2], body))
            if body["action"] == "move":
                self.changes.insert(0, dict(id=f"c{len(self.sent)}", action="move", kind=body["kind"], tmdb=body["tmdb"], title="Generated",
                    files=[dict(name=body["folder"], to=body["to"] + "/" + body["folder"].split("/")[-1], size=0, season=None, episodes=[],
                                edition=None, companions=[])], bytes=0, askedAt=NOW, doneAt=None, state="waiting", goesAt=None, undoneAt=None,
                    removedAt=None, stopped=False, problem=None))
                return route.fulfill(status=202, json=dict(queued=1))
            names = [f["path"].split("/")[-1] for f in body["files"]]
            moved = [f for rows in (self.films, *self.episodes.values()) for f in rows if f["name"] in names]
            held = {f["path"]: f["episodes"] for f in body["files"] if "episodes" in f}
            moved = [self.holding(f, **held[f["path"]]) if f["path"] in held else f for f in moved]
            asked = {f["path"]: f["edition"] for f in body["files"] if "edition" in f}
            before = {f["path"]: f for f in moved}
            moved = [self.given(f, asked[f["path"]]) if f["path"] in asked else f for f in moved]
            corrected = lambda f: dict(corrected={"from": dict(key=before[f["path"]]["editionKey"] or "theatrical", label=before[f["path"]]["edition"] or "Theatrical"),
                                                  "to": dict(key=f["editionKey"], label=f["edition"])}) if f["path"] in asked else {}
            self.changes.insert(0, dict(id=f"c{len(self.sent)}", action=body["action"], kind=body["kind"], tmdb=body["tmdb"], title="Generated",
                files=[dict(name=f["name"], to=f["proposed"] if body["action"] == "rename" else None, size=f["size"], season=f["season"],
                            episodes=f["episodes"], edition=f["edition"], companions=[]) | corrected(f) for f in moved],
                bytes=sum(f["size"] for f in moved), askedAt=NOW, doneAt=None, state="waiting", goesAt=None, undoneAt=None, removedAt=None,
                stopped=body.get("stopLooking", False), problem=None))
            return route.fulfill(status=202, json=dict(queued=1))
        if path.endswith("/files/changes"):
            answer = dict(library=parts[2], page=1, more=False, rows=[dict(c) for c in self.changes])
            self.settle()
            return route.fulfill(json=answer)
        if path.startswith("acquire/file-changes/"):
            self.undone.append(parts[2])
            next(c for c in self.changes if c["id"] == parts[2]).update(state="restoring", goesAt=None)
            return route.fulfill(status=202)
        assert request.method == "GET", request.url
        library = dict(state="available", library="Movies", manager=None)
        record = {
            "whoami": dict(name="Tester", kind="owner"),
            "workspace": dict(name="Test", user=dict(name="Tester", role="owner"), libraries=self.libraries, integrations=[], server={}),
            "metadata/titles/movie/4242": dict(id="movie-4242", title="Generated Film", kind="movie", year=2001, history=[],
                library=library | dict(editions=[dict(key="x", label="Extended", files=[dict(fileName=RELEASE + ".mkv", size=8_400_000_000)])])),
            "metadata/titles/show/1396": dict(id="show-1396", title="Generated Show", kind="show", year=2010, history=[], library=library | dict(library="TV", have=6),
                seasons=[dict(number=n, name=f"Season {n}", total=3, aired=3, inLibrary=[1, 2, 3]) for n in (1, 2)]),
            "metadata/shows/1396/seasons/1": dict(number=1, name="Season 1", have=1 if self.long else 3, total=3, episodes=[
                dict(number=n, title=f"Part {n}", airDate="2010-01-01", runtime=33, state="missing" if self.long and n > 1 else "available")
                | (dict(file=dict(library="TV", fileName="generated.show.s01e01.mkv", size=2_100_000_000, likely=dict(first=1, last=3)))
                   if self.long and n == 1 else {}) for n in (1, 2, 3)]),
        }.get(path)
        if path.endswith("/monitoring"):
            record = dict(title=parts[1], titleId=None, libraries=[], editions=[dict(key=k, label=v) for k, v in LISTED])
        return route.fulfill(json=record) if record is not None else route.fulfill(status=404, json=dict(title="Not found", status=404))


def shot(target, name):
    if folder := os.getenv("SHOTS_DIR"):
        Path(folder).mkdir(parents=True, exist_ok=True)
        target.screenshot(path=str(Path(folder) / f"{name}.png"))


def opened(browser, base, width, fx, title="movie-4242"):
    page, errors = open_page(browser, width, fx)
    page.goto(f"{base}/title?id={title}")
    page.get_by_role("button", name="Rename, move or delete").click()
    dialog = page.get_by_role("dialog", name=re.compile("^Files · "))
    return page, errors, dialog


def movie(browser, base, width, name):
    fx = Fixture()
    page, errors, dialog = opened(browser, base, width, fx)
    boxes = dialog.locator("[data-tf-pick]")
    rows = dialog.locator("tbody tr")
    go = dialog.locator("[data-tf-go]")
    expect(rows).to_have_count(3)
    expect(rows.nth(0)).to_contain_text(NEW + ".mkv")
    expect(rows.nth(0)).to_contain_text("With .en.srt")
    expect(boxes.nth(0)).to_be_checked()
    expect(boxes.nth(1)).to_be_disabled()
    expect(rows.nth(1)).to_contain_text("Unchanged")
    expect(rows.nth(2)).to_contain_text("Its name is another title's")
    expect(dialog).to_contain_text("2 other files in the folder stay")
    expect(go).to_have_text("Rename 1 file")
    no_sideways(page)
    assert dialog.evaluate("d => [d,...d.querySelectorAll('td,.mq-dialog-body')].every(e => e.scrollWidth <= e.clientWidth + 1)")
    shot(page, f"rename-{name}")
    go.click()
    expect(page.locator(".mq-toast").last).to_contain_text("Renaming 1 file")
    assert fx.sent == [("films", dict(kind="movie", tmdb=4242, season=None, action="rename",
                                      files=[dict(path=fx.films[0]["path"], review=fx.films[0]["review"])]))]
    changes = dialog.get_by_role("region", name="Changes").locator("li")
    expect(changes.nth(0)).to_contain_text("Waiting")
    expect(changes.nth(0)).to_contain_text("Renamed", timeout=9000)
    changes.nth(0).get_by_role("button", name="Undo rename").click()
    expect(changes.nth(0)).to_contain_text("Restored", timeout=9000)
    assert fx.undone == ["c1"]

    # A deletion: nothing is picked for the owner, and what it means is said before it.
    dialog.get_by_role("button", name="Delete", exact=True).first.click()
    expect(boxes.nth(0)).not_to_be_checked()
    expect(boxes.nth(1)).to_be_disabled()
    expect(rows.nth(1)).to_contain_text("An import is under way")
    expect(go).to_be_disabled()
    expect(dialog).to_contain_text("Can be restored for 7 days, then removed for good")
    expect(dialog.get_by_label("Unmonitor this movie")).to_be_hidden()
    boxes.nth(0).check()
    expect(dialog.get_by_label("Unmonitor this movie")).to_be_checked()
    dialog.get_by_label("Select all").check()
    expect(go).to_have_text(re.compile("Delete 2 files, 15"))
    dialog.get_by_label("Select all").uncheck()
    expect(go).to_be_disabled()
    boxes.nth(0).check()
    no_sideways(page)
    shot(page, f"delete-{name}")

    # Changed on the disk since: refused, and read again.
    fx.stale = True
    before = fx.reads
    go.click()
    expect(page.locator(".mq-toast").last).to_contain_text("changed since the review")
    expect(go).to_be_disabled()
    expect(boxes.nth(0)).not_to_be_checked()
    assert fx.reads == before + 1
    boxes.nth(0).check()
    go.click()
    expect(changes.nth(0)).to_contain_text("Deleted", timeout=9000)
    assert fx.sent[-1][1]["stopLooking"] is True
    expect(rows).to_have_count(2)
    expect(changes.nth(0)).to_contain_text(re.compile("Kept until .*9 Jan"))
    expect(changes.nth(0)).to_contain_text("Unmonitored")
    no_sideways(page)
    shot(page, f"changes-{name}")
    page.keyboard.press("Escape")
    expect(dialog).to_have_count(0)
    assert not errors, errors
    page.close()


def edition(browser, base, width, name):
    """A file no name says the edition of: one of the list, then one by a name of its own, then the listed one confirmed."""
    fx = Fixture()
    plain = "Generated Film (2001) [Bluray-1080p]-GRP.mkv"
    fx.films = [file(plain, status="unchanged", proposed=plain, editionKey="theatrical", offBy=50),
                file(RELEASE + ".mkv", proposed=NEW + ".mkv", edition="Extended", editionKey="extended", madeFrom="Generated.Film.2001.EXTENDED.2160p.WEB-DL-GRP"),
                file("Generated Film (2001) [WEBDL-720p]-GRP.mkv", proposed="Generated Film (2001) {edition-Unrated} [WEBDL-720p]-GRP.mkv", edition="Unrated", editionKey="unrated", byLength=True)]
    page, errors, dialog = opened(browser, base, width, fx)
    rows, go = dialog.locator("tbody tr"), dialog.locator("[data-tf-go]")
    pick = lambda n: rows.nth(n).get_by_role("combobox", name=re.compile("^Edition of "))
    expect(rows.nth(0)).to_contain_text("50 min longer than listed")
    expect(rows.nth(1)).to_contain_text("From its release: Generated.Film.2001.EXTENDED")
    expect(pick(0)).to_have_value("")
    expect(pick(1)).to_have_value("extended")
    expect(rows.nth(2)).to_contain_text("Its length is this edition’s")
    expect(pick(2)).to_have_value("unrated")
    expect(go).to_have_text("Rename 2 files")
    no_sideways(page)
    assert dialog.evaluate("d => [d,...d.querySelectorAll('td,.mq-dialog-body')].every(e => e.scrollWidth <= e.clientWidth + 1)")
    shot(page, f"edition-{name}")
    pick(0).select_option("directors-cut")
    expect(rows.nth(0)).to_contain_text("{edition-Director's Cut}")
    expect(pick(0)).to_be_focused()
    expect(rows.nth(0)).not_to_contain_text("longer than listed")
    # The chosen file's change alone, whatever else a rename would do.
    expect(dialog.locator("[data-tf-pick]").nth(1)).not_to_be_checked()
    expect(go).to_have_text("Rename 1 file")
    shot(page, f"edition-chosen-{name}")
    # Back to what it was: nothing chosen.
    pick(0).select_option(label="Another edition…")
    box = rows.nth(0).get_by_role("textbox", name="Edition name")
    expect(box).to_be_focused()
    box.press("Escape")
    expect(pick(0)).to_have_value("directors-cut")
    pick(0).select_option(label="Another edition…")
    box.fill("!!!")
    box.press("Enter")
    expect(page.locator(".mq-toast").last).to_contain_text(UNNAMED)
    expect(pick(0)).to_have_value("")
    pick(0).select_option(label="Another edition…")
    box.fill("Rogue Cut")
    rows.nth(0).get_by_role("button", name="Use").click()
    expect(rows.nth(0)).to_contain_text("{edition-Rogue Cut}")
    expect(pick(0)).to_have_value("other:rogue-cut")
    go.click()
    expect(page.locator(".mq-toast").last).to_contain_text("Setting the edition")
    assert fx.sent == [("films", dict(kind="movie", tmdb=4242, season=None, action="rename",
        files=[dict(path=f"{FOLDER}/{plain}", review=f"r-{plain}-other:rogue-cut", edition="Rogue Cut")]))], fx.sent
    change = dialog.get_by_role("region", name="Changes").locator("li").nth(0)
    expect(change).to_contain_text("Edition set", timeout=9000)
    expect(change).to_contain_text("Rogue Cut instead of Theatrical")
    change.get_by_role("button", name="Undo rename").click()
    expect(change).to_contain_text("Restored", timeout=9000)
    # The name says it already: what is kept of the file changes, its name does not.
    fx.films = [file(NEW + ".mkv", status="unchanged", proposed=NEW + ".mkv", editionKey="theatrical")]
    dialog.get_by_role("button", name="Refresh").click()
    pick(0).select_option("extended")
    expect(go).to_have_text("Set edition")
    expect(rows.nth(0).locator("[data-label='New name']")).to_be_empty()
    no_sideways(page)
    # A deletion has no edition to choose.
    dialog.get_by_role("button", name="Delete", exact=True).first.click()
    expect(dialog.locator("[data-tf-edition]")).to_have_count(0)
    assert not errors, errors
    page.close()


def folder(browser, base, width, name):
    """The title's folder goes to another folder of the library, and comes back."""
    fx = Fixture()
    page, errors, dialog = opened(browser, base, width, fx)
    dialog.get_by_role("button", name="Move", exact=True).click()
    go = dialog.locator("[data-tf-go]")
    expect(go).to_have_text("Move folder")
    expect(dialog.locator("[data-tf-pick]")).to_have_count(0)
    to = dialog.get_by_label("Move to")
    assert to.locator("option").all_text_contents() == OTHERS
    to.select_option(OTHERS[1])
    expect(dialog).to_contain_text("Everything in the folder moves along")
    no_sideways(page)
    assert dialog.evaluate("d => [d,...d.querySelectorAll('.tf-move,.mq-dialog-body')].every(e => e.scrollWidth <= e.clientWidth + 1)")
    shot(page, f"move-{name}")
    go.click()
    expect(page.locator(".mq-toast").last).to_contain_text("Moving the folder")
    assert fx.sent == [("films", dict(kind="movie", tmdb=4242, season=None, action="move", folder=FOLDER, to=OTHERS[1]))], fx.sent
    change = dialog.get_by_role("region", name="Changes").locator("li").nth(0)
    expect(change).to_contain_text("Moved", timeout=9000)
    expect(change).to_contain_text(OTHERS[1] + "/Generated Film")
    expect(change).to_contain_text("From " + FOLDER)
    no_sideways(page)
    shot(page, f"moved-{name}")
    change.get_by_role("button", name="Undo move").click()
    expect(change).to_contain_text("Restored", timeout=9000)

    # Something is under way: it says so. With one folder there is nothing to choose.
    fx.busy = "An import of this title is under way."
    dialog.get_by_role("button", name="Refresh").click()
    expect(dialog).to_contain_text("Cannot move now")
    expect(dialog).to_contain_text(fx.busy)
    expect(to).to_be_disabled()
    expect(go).to_be_disabled()
    fx.busy, fx.others = None, []
    dialog.get_by_role("button", name="Refresh").click()
    expect(go).to_have_text("Rename 1 file")
    expect(dialog.get_by_role("button", name="Move", exact=True)).to_have_count(0)
    assert not errors, errors
    page.close()


def series(browser, base, width, name):
    fx = Fixture()
    fx.keep = None
    page, errors, dialog = opened(browser, base, width, fx, "show-1396")
    expect(dialog.locator("[data-tf-go]")).to_have_text("Rename 3 files")
    expect(dialog.locator("tbody tr").nth(1)).to_contain_text("S01E02")
    dialog.get_by_label("Season").select_option("2")
    expect(dialog.locator("tbody tr").nth(0)).to_contain_text("S02E01")
    dialog.get_by_role("button", name="Delete", exact=True).first.click()
    expect(dialog).to_contain_text("Disk space is not freed without a retention time")
    dialog.locator("[data-tf-pick]").nth(2).check()
    dialog.get_by_label("Unmonitor these episodes").uncheck()
    shot(page, f"season-{name}")
    dialog.locator("[data-tf-go]").click()
    expect(page.locator(".mq-toast").last).to_contain_text("Deleting 1 file")
    sent = fx.sent[-1][1]
    assert (sent["season"], sent["stopLooking"], len(sent["files"])) == (2, False, 1), sent
    assert not errors, errors
    page.close()


def episodes(browser, base, width, name):
    """One file holds the season: the page says so, and the dialog opens with the three chosen."""
    fx = Fixture()
    fx.long = True
    page, errors = open_page(browser, width, fx)
    page.goto(f"{base}/title?id=show-1396#at=library")
    season = page.get_by_role("button", name="Season 1", exact=True)
    if season.get_attribute("aria-expanded") == "false":
        season.click()
    first = page.locator('.mq-season[data-s="1"] tr[data-e="1"]')
    expect(first).to_contain_text("Runs as long as S01E01-E03")
    expect(page.locator(".mq-ep-holds")).to_have_count(1)
    shot(page, f"long-page-{name}")
    first.get_by_role("button", name="Set episodes").click()
    dialog = page.get_by_role("dialog", name=re.compile("^Files · "))
    row, go = dialog.locator("tbody tr").first, dialog.locator("[data-tf-go]")
    expect(row).to_contain_text("S01E01-E03 - Episode 1")
    expect(go).to_have_text("Rename 1 file")
    shot(page, f"long-given-{name}")
    # Back to its name, and the offer stands beside it.
    row.get_by_role("button", name="Keep the episodes in its name").click()
    use = row.get_by_role("button", name="Use these episodes")
    expect(use).to_be_visible()
    expect(row).not_to_contain_text("S01E01-E03 - Episode 1")
    change = row.get_by_role("button", name=re.compile("^Change episodes of "))
    expect(change).to_be_focused()
    shot(page, f"long-offer-{name}")
    # Others, chosen by hand, in either order; one that has its own file cannot be given, and says so.
    change.click()
    expect(row.get_by_label("First episode")).to_be_focused()
    row.get_by_label("First episode").select_option("3")
    row.get_by_label("Last episode").select_option("2")
    shot(page, f"long-choice-{name}")
    row.get_by_role("button", name="Use", exact=True).click()
    expect(row).to_contain_text("Episode 2 has a file of its own.")
    expect(go).to_be_disabled()
    change.click()
    page.keyboard.press("Escape")
    expect(row.get_by_label("First episode")).to_have_count(0)
    expect(dialog).to_be_visible()
    row.get_by_role("button", name="Keep the episodes in its name").click()
    use.click()
    expect(row).to_contain_text("S01E01-E03 - Episode 1")
    no_sideways(page)
    go.click()
    expect(page.locator(".mq-toast").last).to_contain_text("Renaming 1 file")
    sent = fx.sent[-1][1]
    assert sent["season"] == 1 and sent["files"][0]["episodes"] == dict(first=1, last=3), sent
    assert "edition" not in sent["files"][0], sent
    expect(dialog.locator("[data-tf-changes]")).to_contain_text("S01E01-E03 - Episode 1", timeout=9000)
    assert not errors, errors
    page.close()


def refused(browser, base, width):
    fx = Fixture([FILMS, MORE])
    fx.access = False
    page, errors, dialog = opened(browser, base, width, fx)
    expect(dialog).to_contain_text("Needs write access to rename files")
    expect(dialog.get_by_role("link", name="Open Integrations")).to_be_visible()
    expect(dialog.locator("[data-tf-pick]").nth(0)).to_be_disabled()
    expect(dialog.locator("[data-tf-go]")).to_be_disabled()
    dialog.get_by_role("button", name="Move", exact=True).click()
    expect(dialog).to_contain_text("Needs write access to move folders")
    expect(dialog.locator("[data-tf-go]")).to_be_disabled()
    dialog.get_by_label("Library").select_option("archive")
    expect(dialog).to_contain_text("No files")
    fx.fail = True
    dialog.get_by_role("button", name="Refresh").click()
    expect(dialog.get_by_role("alert")).to_contain_text("Couldn't load files")
    fx.fail = False
    dialog.get_by_role("button", name="Retry").click()
    expect(dialog).to_contain_text("No files")
    assert not fx.sent and not errors, errors
    page.close()
    # A library another manager keeps offers nothing.
    fx = Fixture([FILMS | dict(management="connected", nativeSearchRevision=None, manager="radarr")])
    page, errors = open_page(browser, width, fx)
    page.goto(f"{base}/title?id=movie-4242")
    expect(page.get_by_role("heading", name="Files")).to_be_visible()
    expect(page.get_by_role("button", name="Rename, move or delete")).to_have_count(0)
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
                    edition(Themed(), base, width, f"{width}-{theme}")
                    folder(Themed(), base, width, f"{width}-{theme}")
                    series(Themed(), base, width, f"{width}-{theme}")
                    episodes(Themed(), base, width, f"{width}-{theme}")
                refused(browser, base, width)
            browser.close()
        server.shutdown()
    print("ok")
