"""Archive a library, bring it back and arrange the sidebar, in Chromium at desktop widths.

The confirmation says what archiving does with the server's numbers and asks for the name where titles leave; a refused
archive changes nothing and says why. An archived library waits in a closed list below the others, comes back with one
button, asks for a profile where its own is gone, and says why when the server refuses it. The sidebar's order and what
it shows are saved together; every library has Manage library; with none there is one line that adds one.

Run from the repository root: py tools/test_library_shelf.py [screenshot folder]
"""
import os
import re
import sys
from copy import deepcopy
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_library_types import QuietFiles  # noqa: E402
from test_management_paths import QuietServer  # noqa: E402

PAGE = "/settings#tab=libraries"


def library(ident, name, kind, **more):
    own = kind in ("movie", "show")
    return {"id": ident, "name": name, "kind": kind, "ownerDefined": True, "canConfigure": True, "configured": True,
            "management": "native" if own else "catalog", "roots": ["/media/" + ident], "locations": [], "titles": 2,
            "have": 2, "size": 9_000_000_000, "profiles": ["movies-hd"] if own else [],
            **({"profile": "movies-hd"} if own else {}), **more}


LIBRARIES = [library("films", "Movies", "movie", titles=4490, have=4481), library("tv", "Shows", "show", titles=379),
             library("home", "Home Movies", "homevideo", titles=19, have=19)]
EFFECTS = {
    "films": {"revision": 7, "name": "Movies", "kind": "movie", "own": True, "titles": 4490, "leaving": 4478, "beside": ["radarr"], "underWay": 1},
    "both": {"revision": 1, "name": "Classics", "kind": "movie", "own": True, "titles": 12, "leaving": 0, "beside": ["radarr", "radarr4k"], "underWay": 0},
    "tv": {"revision": 3, "name": "Shows", "kind": "show", "own": True, "titles": 0, "leaving": 0, "beside": [], "underWay": 0},
    "home": {"revision": 2, "name": "Home Movies", "kind": "homevideo", "own": False, "titles": 19, "leaving": 0, "beside": [], "underWay": 0},
}


class Server:
    """The workspace's answers for a few libraries, and every change that was sent."""

    def __init__(self, libraries=LIBRARIES, archived=(), refuse=None, caller="owner", profiles=("movies-hd",)):
        self.rows, self.archived = deepcopy(list(libraries)), deepcopy(list(archived))
        self.refuse, self.caller, self.profiles, self.sent = dict(refuse or {}), caller, profiles, []

    def __call__(self, route):
        req = route.request
        name = urlsplit(req.url).path.removeprefix("/api/v1/")
        if req.method != "GET":
            self.sent.append((req.method, req.url.split("/api/v1/")[1], req.post_data_json if req.post_data else None))
            why = self.refuse.pop(req.method, None)
            if why:
                return route.fulfill(status=409, json={"title": "Conflict", "status": 409, "detail": why})
            return self.change(route, req, name)
        found = re.fullmatch(r"libraries/([^/]+)/archive", name)
        if found:
            return route.fulfill(json=EFFECTS[found[1]])
        brief = [{k: r[k] for k in ("id", "name", "kind", "ownerDefined", "management", "sidebarHidden") if k in r} for r in self.rows]
        answers = {
            "whoami": {"kind": self.caller},
            "workspace": {"name": "Test", "libraries": brief, "integrations": [{"id": "radarr", "name": "Radarr"}, {"id": "radarr4k", "name": "Radarr 4K"}],
                          "profiles": [{"id": p, "label": "Movies, 1080p" if p == "movies-hd" else p, "kind": "movie"} for p in self.profiles]},
            "settings": {"sections": [{"id": "libraries", "label": "Libraries", "groups": [], "panels": ["libraries"]}]},
            "libraries": {"libraries": self.rows, "canCreate": True, "total": len(self.rows), "mounts": [],
                          **({"archived": self.archived} if self.archived else {})},
            "libraries/options": {k: {"managers": [], "nativeProfiles": ["movies-hd"]} for k in ("movie", "show")} | {
                "plexSources": [], "downloadClients": [], "mounts": []},
        }
        return route.fulfill(json=answers.get(name, {}))

    def change(self, route, req, name):
        if name == "libraries/sidebar":
            want = req.post_data_json["libraries"]
            hidden = {e["id"]: e["hidden"] for e in want}
            self.rows.sort(key=lambda r: [e["id"] for e in want].index(r["id"]))
            for row in self.rows:
                row.pop("sidebarHidden", None)
                if hidden[row["id"]]:
                    row["sidebarHidden"] = True
            return route.fulfill(status=204)
        ident = name.split("/")[1]
        if name.endswith("/restore"):
            self.archived = [a for a in self.archived if a["id"] != ident]
            self.rows.append(deepcopy(next(r for r in LIBRARIES if r["id"] == ident)))
            return route.fulfill(json={"library": {"id": ident}, "titles": 4478})
        effect = EFFECTS[ident]
        self.rows = [r for r in self.rows if r["id"] != ident]
        self.archived.append({"id": ident, "revision": effect["revision"] + 1, "name": effect["name"],
                              "kind": effect["kind"], "titles": effect["leaving"],
                              **({"profile": "movies-hd"} if effect["kind"] == "movie" else {})})
        return route.fulfill(status=204)


def open_page(browser, base, width, theme, server, path=PAGE):
    page = browser.new_context(viewport={"width": width, "height": 900}, color_scheme=theme).new_page()
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.route("**/api/v1/**", server)
    page.goto(base + path)
    return page, errors


def save(page, name, width, theme):
    folder = os.environ.get("SINGULARR_REVIEW_SCREENSHOTS") or (sys.argv[1] if len(sys.argv) > 1 else None)
    if folder:
        page.screenshot(path=Path(folder) / f"library-shelf-{name}-{width}-{theme}.png")


def nav(page):
    """The libraries in the sidebar, in order."""
    return page.locator('.mq-nav-group:is([data-nav^="movies"], [data-nav^="shows"], [data-nav^="music"], [data-nav^="library:"]) .mq-nav-item')


def named(page, names):
    """Just these libraries stand in the sidebar, in this order (a movie or show library's entry names its manager)."""
    expect(nav(page)).to_have_text([re.compile("^" + name) for name in names])


def done(page, errors):
    assert not errors, errors
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "the page scrolls sideways"
    page.context.close()


def archive_and_back(browser, base, width, theme):
    server = Server(refuse={"DELETE": "This library changed. Review it again before archiving."})
    page, errors = open_page(browser, base, width, theme, server, PAGE + "&open=films")
    drawer = page.locator(".mq-drawer")
    drawer.get_by_role("button", name="Archive library").click()
    dialog = page.get_by_role("dialog", name="Archive Movies?")
    expect(dialog.locator(".ls-effects li")).to_have_text([
        re.compile(r"4,478 movies leave Singularr, and it stops following them\."),
        re.compile(r"12 movies stay listed, because Radarr has them too\."),
        "Searching, better files, new subtitles and imports stop for this library.",
        re.compile(r"1 download under way finishes in the download client and waits there\."),
        "The files on disk, their folders and your media server stay as they are.",
        "You can bring it back here at any time, with its titles, tags and history.",
    ])
    confirm = dialog.get_by_role("button", name="Archive library")
    expect(confirm).to_be_disabled()
    typed = dialog.get_by_label("Type Movies to archive it")
    expect(typed).to_be_focused()
    typed.fill("Movie")
    expect(confirm).to_be_disabled()
    save(page, "archive", width, theme)
    typed.fill("movies ")
    confirm.click()
    expect(dialog.get_by_role("alert")).to_have_text("This library changed. Review it again before archiving.")
    expect(confirm).to_be_disabled()
    dialog.get_by_role("button", name="Cancel").click()
    expect(nav(page)).to_have_count(3)

    drawer.get_by_role("button", name="Archive library").click()
    dialog.get_by_label("Type Movies to archive it").fill("Movies")
    confirm.click()
    shelf = page.locator(".ls-archived")
    expect(shelf).to_have_attribute("open", "")
    row = shelf.locator('[data-archived-library="films"]')
    expect(row).to_contain_text("Movies")
    expect(row).to_contain_text("4,478 movies set aside · Quality profile Movies, 1080p")
    back = row.get_by_role("button", name="Bring back")
    expect(back).to_be_focused()
    expect(nav(page)).to_have_count(2)
    save(page, "archived", width, theme)
    page.reload()
    expect(shelf).not_to_have_attribute("open", "")
    expect(back).to_be_hidden()
    shelf.locator("summary").click()

    server.refuse["POST"] = "Another library uses this media server section now. Unlink it there first."
    back.click()
    expect(row.get_by_role("alert")).to_have_text("Another library uses this media server section now. Unlink it there first.")
    expect(back).to_be_enabled()
    back.click()
    expect(nav(page)).to_have_count(3)
    expect(shelf).to_have_count(0)
    assert server.sent[1:] == [("DELETE", "libraries/films?revision=7", None),
                               ("POST", "libraries/films/restore", {"revision": 8}),
                               ("POST", "libraries/films/restore", {"revision": 8})], server.sent
    done(page, errors)


def held_elsewhere(browser, base, width, theme):
    """A library whose titles other services have too says that nothing here follows them any more, and asks for its name."""
    server = Server(libraries=[*LIBRARIES, library("both", "Classics", "movie", titles=12)])
    page, errors = open_page(browser, base, width, theme, server, PAGE + "&open=both")
    page.locator(".mq-drawer").get_by_role("button", name="Archive library").click()
    dialog = page.get_by_role("dialog", name="Archive Classics?")
    expect(dialog.locator(".ls-effects li").first).to_have_text(
        "Singularr stops following 12 movies. They stay listed, because Radarr and Radarr 4K have them too.")
    expect(dialog.get_by_role("button", name="Archive library")).to_be_disabled()
    dialog.get_by_label("Type Classics to archive it").fill("classics")
    expect(dialog.get_by_role("button", name="Archive library")).to_be_enabled()
    done(page, errors)


def without_titles(browser, base, width, theme):
    """A library no title leaves with asks for no name; recordings are spoken of as what they are."""
    page, errors = open_page(browser, base, width, theme, Server(), PAGE + "&open=home")
    page.locator(".mq-drawer").get_by_role("button", name="Archive library").click()
    dialog = page.get_by_role("dialog", name="Archive Home Movies?")
    expect(dialog.locator(".ls-effects li")).to_have_text([
        "19 recordings are no longer shown.", "The files, their folders and your notes stay as they are.",
        "You can bring it back here at any time."])
    expect(dialog.get_by_role("textbox")).to_have_count(0)
    dialog.get_by_role("button", name="Archive library").click()
    expect(page.locator('[data-archived-library="home"]')).to_be_visible()
    done(page, errors)


def another_profile(browser, base, width, theme):
    gone = [{"id": "films", "revision": 8, "name": "Movies", "kind": "movie", "profile": "old", "titles": 4478}]
    server = Server(libraries=LIBRARIES[1:], archived=gone)
    page, errors = open_page(browser, base, width, theme, server)
    page.locator(".ls-archived summary").click()
    page.get_by_role("button", name="Bring back").click()
    dialog = page.get_by_role("dialog", name="Bring back Movies")
    dialog.get_by_label("Quality profile").select_option(label="Movies, 1080p")
    dialog.get_by_role("button", name="Bring back").click()
    expect(nav(page)).to_have_count(3)
    assert server.sent == [("POST", "libraries/films/restore", {"revision": 8, "profile": "movies-hd"})], server.sent
    done(page, errors)


def arrange(browser, base, width, theme):
    server = Server()
    page, errors = open_page(browser, base, width, theme, server)
    named(page, ["Movies", "Shows", "Home Movies"])
    page.get_by_role("button", name="Arrange sidebar").click()
    dialog = page.get_by_role("dialog", name="Arrange sidebar")
    save_button = dialog.get_by_role("button", name="Save")
    expect(save_button).to_be_disabled()
    expect(dialog.get_by_role("button", name="Move Movies up")).to_be_disabled()
    dialog.get_by_role("button", name="Move Home Movies up").click()
    again = dialog.get_by_role("button", name="Move Home Movies up")
    expect(again).to_be_focused()
    page.keyboard.press("Enter")
    expect(dialog.locator("[data-entry] b")).to_have_text(["Home Movies", "Movies", "Shows"])
    expect(dialog.get_by_role("button", name="Move Home Movies down")).to_be_focused()
    dialog.get_by_role("switch", name="Show Shows in the sidebar").uncheck()
    expect(dialog.locator('[data-entry="tv"] label')).to_have_text("Hidden")
    save(page, "arrange", width, theme)
    save_button.click()
    expect(dialog).to_have_count(0)
    named(page, ["Home Movies", "Movies"])
    expect(page.locator("[data-libs]")).to_contain_text("Hidden from sidebar")
    assert server.sent == [("PUT", "libraries/sidebar", {"libraries": [
        {"id": "home", "hidden": False}, {"id": "films", "hidden": False}, {"id": "tv", "hidden": True}]})], server.sent
    save(page, "arranged", width, theme)
    page.get_by_role("button", name="Arrange sidebar").click()
    dialog.get_by_role("switch", name="Show Shows in the sidebar").check()
    save_button.click()
    named(page, ["Home Movies", "Movies", "Shows"])
    done(page, errors)


def sidebar(browser, base, width, theme):
    """Manage library stands under every library; with none, one line adds the first."""
    page, errors = open_page(browser, base, width, theme, Server())
    for key, ident in (("movies:films", "library=films"), ("shows:tv", "library=tv"), ("library:home", "open=home")):
        link = page.locator(f'.mq-nav-group[data-nav="{key}"] .mq-nav-subitem', has_text="Manage library")
        expect(link).to_have_attribute("href", re.compile(re.escape(ident)))
    page.locator('.mq-nav-group[data-nav="library:home"] .mq-nav-subitem', has_text="Manage library").evaluate("a => a.click()")
    expect(page.locator(".mq-drawer")).to_contain_text("Home Movies")
    page.locator(".mq-drawer").get_by_role("button", name="Edit configuration").click()
    form = page.locator("#library-configuration")
    expect(form.get_by_label("Display name")).to_be_visible()
    expect(form.get_by_label("Show in the workspace sidebar")).to_be_hidden()
    done(page, errors)

    page, errors = open_page(browser, base, width, theme, Server(libraries=[]))
    page.locator('.mq-nav-group[data-nav="add-library"] .mq-nav-item').click()
    expect(page.get_by_role("dialog", name="Add library")).to_be_visible()
    expect(page.locator("#library-configuration").get_by_label("Show in the workspace sidebar")).to_be_visible()
    save(page, "empty", width, theme)
    done(page, errors)


def main():
    root = Path(__file__).resolve().parents[1] / "web"
    server = QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=root))
    Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"
    with sync_playwright() as p:
        browser = p.chromium.launch()
        for width in (int(w) for w in os.environ.get("WIDTHS", "1280,1920").split(",")):
            for theme in ("dark", "light"):
                for check in (archive_and_back, held_elsewhere, without_titles, another_profile, arrange, sidebar):
                    check(browser, base, width, theme)
                print(f"{width} {theme} passed")
        browser.close()
    server.shutdown()


if __name__ == "__main__":
    main()
