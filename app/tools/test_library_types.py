"""Check Add library for every type and the Libraries page in Chromium, against the workspace API contract.

Each type of Add library says in one line what it does today; a movie library's destination names its server folder
among the linked section's folders, its own path by default; music, home videos and other videos are catalog
only, link to the media server's section of their kind, and choose their folders under their kind's mount, which
says where it comes from. The Libraries page lists every type with its folders, and a library's drawer shows its
folders, its mount, its last scan and, for movies, the folders scanned for untracked files. A refused short listing
reads Scan not applied, with its folder and counts in a disclosure and Apply scan behind a confirmation that sends the
count it states; a folder that would lose more is refused again, and the confirmation reloads. Scan library on a
library's page says Scan not applied with a link to the library's settings, never the folder. Add library refuses a
second music library and a folder that overlaps another library's, naming it. A kind with several mounts lets one
library take folders from each, one of them unreadable included.

Run from the repository root: py tools/test_library_types.py [screenshot folder]
"""
import os
import re
import sys
from copy import deepcopy
from functools import partial
from http.server import SimpleHTTPRequestHandler
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
from integrations_fixture import replies  # noqa: E402
from test_management_paths import QuietServer  # noqa: E402


class QuietFiles(SimpleHTTPRequestHandler):
    def translate_path(self, path):
        local = Path(super().translate_path(path))
        if not local.suffix and local.with_suffix(".html").is_file():
            return str(local.with_suffix(".html"))
        return str(local)

    def copyfile(self, source, outputfile):
        try:
            super().copyfile(source, outputfile)
        except (ConnectionAbortedError, ConnectionResetError, BrokenPipeError):
            pass

    def log_message(self, *args):
        pass


NOTES = {
    "movie": "Movies from the media server, with search and grabs by quality profile",
    "show": "Series and episodes, with search and grabs by quality profile",
    "music": "Artists, albums and tracks read from its folders; catalog only",
    "homevideo": "Personal recordings read from its folders, with notes on each",
    "video": "Video files read from its folders; no metadata source",
}
LABELS = {"movie": "Movies", "show": "Shows", "music": "Music", "homevideo": "Home videos", "video": "Other videos"}
MOUNTS = [
    {"kind": "movie", "purpose": "library", "paths": ["/library/movies"], "source": "environment",
     "variable": "SINGULARR_NATIVE_MOVIE_ROOT"},
    {"kind": "show", "purpose": "library", "paths": [], "source": "unset", "variable": "SINGULARR_NATIVE_SHOW_ROOT"},
    {"kind": "music", "purpose": "library", "paths": ["/media/music"], "source": "environment",
     "variable": "SINGULARR_MUSIC_ROOT"},
    {"kind": "homevideo", "purpose": "library", "paths": ["/media/homemovies"], "source": "environment",
     "variable": "SINGULARR_HOME_MOVIES_ROOT"},
    {"kind": "video", "purpose": "library", "paths": ["/media/videos"], "source": "default",
     "variable": "SINGULARR_VIDEOS_ROOT"},
    {"kind": "movie", "purpose": "scan", "paths": ["/data/media/movies"], "source": "environment",
     "variable": "SINGULARR_MOVIE_ROOTS"},
]
CHILDREN = {"movie": ["Films"], "show": [], "music": ["Classical", "Jazz"], "homevideo": ["Tapes"],
            "video": ["Concerts", "Lectures"]}
SECTIONS = [
    # Plex sees the films under its own path, and under the workspace's.
    {"name": "Films", "binding": {"source": "plex", "machine": "fixture-1", "section": "1", "kind": "movie"}, "linkedLibrary": None,
     "locations": ["/plexdata/films", "/library/movies/Films"]},
    {"name": "Records", "binding": {"source": "plex", "machine": "fixture-1", "section": "3", "kind": "music"}, "linkedLibrary": None},
    {"name": "Family", "binding": {"source": "plex", "machine": "fixture-1", "section": "4", "kind": "homevideo"}, "linkedLibrary": None},
]
LIBRARIES = [
    {"id": "plex-1", "name": "Films", "kind": "movie", "plexKey": "1", "manager": "radarr", "locations": ["/movies"],
     "roots": ["/data/media/movies"], "titles": 412, "have": 398, "size": 3_200_000_000_000, "profiles": [],
     "scanned": "2026-12-07T10:00:00Z", "scanFolders": ["/data/media/movies"]},
    {"id": "lib-music", "name": "Music", "kind": "music", "ownerDefined": True, "canConfigure": True, "configured": True,
     "management": "catalog", "plexKey": "3", "roots": ["/media/music"], "locations": [], "titles": 1312, "have": 1312,
     "albums": 1312, "tracks": 15210, "size": 402_000_000_000, "profiles": [], "scanned": "2026-12-07T06:00:00Z"},
    {"id": "lib-home", "name": "Home videos", "kind": "homevideo", "ownerDefined": True, "canConfigure": True,
     "configured": True, "management": "catalog", "roots": ["/media/homemovies"], "locations": [], "titles": 212,
     "have": 212, "size": 180_000_000_000, "profiles": [], "scanned": "2026-12-07T06:00:00Z",
     "scanError": "/media/homemovies holds 0 recordings where 212 are known. The scan was not applied.",
     "scanRefused": {"folder": "/media/homemovies", "known": 212, "found": 0, "gone": 212}},
    {"id": "lib-videos", "name": "Concerts", "kind": "video", "ownerDefined": True, "canConfigure": True,
     "configured": True, "management": "catalog", "roots": ["/media/videos/Concerts"], "locations": [], "titles": 14,
     "have": 14, "size": 52_000_000_000, "profiles": [],
     "scanError": "/media/videos/Concerts cannot be read: No such file or directory (os error 2)"},
]
# Concerts as saved: its folder lies under a mount the installation no longer names.
CONCERTS = {"id": "lib-videos", "revision": 3, "archived": False,
            "definition": {"kind": "video", "choices": {"displayName": "Concerts", "mode": "catalog", "manager": None,
                                                       "profile": None, "visible": True},
                           "destinations": [{"root": "/media/old-videos", "relative": "Concerts"}]}}


def fixture(libraries=LIBRARIES, movie_mounts=("/library/movies",)):
    """The workspace's answers, and what Add library and Apply scan sent. The first Apply scan finds the folder would
    lose 214 recordings where 212 were confirmed: refused again, and the refusal then states 214. The movie mounts
    named here are the kind's; one whose name ends in `offline` cannot be read."""
    state = {"created": [], "applied": [], "sent": [], "changed": False}

    def api(route):
        req = route.request
        url = urlsplit(req.url)
        name = url.path.removeprefix("/api/v1/")
        rows = deepcopy(libraries) + state["created"]
        for row in rows:
            if row["id"] in state["applied"]:
                row.pop("scanRefused", None)
                row.pop("scanError", None)
            elif state["changed"] and row.get("scanRefused"):
                row["scanRefused"].update(known=214, gone=214)
        if name.endswith("/apply-scan") and req.method == "POST":
            state["sent"].append(req.post_data_json)
            if not state["changed"]:
                state["changed"] = True
                return route.fulfill(status=409, json={"type": "about:blank", "title": "Scan changed", "status": 409,
                                                       "code": "singularr.conflict",
                                                       "detail": "214 recordings would be marked missing."})
            state["applied"].append(name.split("/")[1])
            return route.fulfill(json={"folder": "home_movies", "found": 0, "added": 0, "removed": 214, "changed": 0,
                                       "events": 214, "took_ms": 4})
        if name == "libraries/lib-videos":
            return route.fulfill(json=CONCERTS)
        if name == "libraries" and req.method == "POST":
            body = req.post_data_json
            state.setdefault("posted", []).append(body)
            c = body["choices"]
            lib_id = f"lib-new-{len(state['created'])}"
            roots = [d["root"] + ("/" + d["relative"] if d["relative"] else "") for d in body["destinations"]]
            state["created"].append({"id": lib_id, "name": c["displayName"], "kind": body["kind"], "ownerDefined": True,
                                     "canConfigure": True, "configured": True, "management": c["mode"], "roots": roots,
                                     "locations": [], "titles": 0, "profiles": [],
                                     "plexKey": (body.get("plexSource") or {}).get("section")})
            return route.fulfill(status=201, json={"id": lib_id, "revision": 1, "archived": False, "definition": body})
        if name == "libraries/folders":
            q = parse_qs(url.query)
            kind = q["kind"][0]
            relative = q.get("relative", [""])[0]
            mount = next(m for m in MOUNTS if m["kind"] == kind and m["purpose"] == "library")
            roots = list(movie_mounts) if kind == "movie" else mount["paths"]
            root = q.get("root", roots[:1] or [None])[0]
            assert root is None or root in roots, (root, roots)
            return route.fulfill(json={"root": root, "roots": roots, "source": mount["source"],
                                       "variable": mount["variable"], "relative": relative,
                                       "visible": root is not None and not root.endswith("offline"),
                                       "workspaceWritable": False, "availableBytes": 4_000_000_000_000,
                                       "children": [] if relative else CHILDREN[kind], "more": False})
        options = {"managers": [{"id": "radarr", "name": "Radarr", "profiles": ["movies-hd"]}],
                   "nativeProfiles": ["movies-hd"]}
        data = {
            "whoami": {"kind": "owner"},
            "workspace": {"name": "Test", "libraries": [{"id": r["id"], "name": r["name"], "kind": r["kind"],
                                                         "ownerDefined": r.get("ownerDefined", False)} for r in rows],
                          "integrations": [{"id": "radarr", "name": "Radarr"}],
                          "profiles": [{"id": "movies-hd", "label": "HD movies", "kind": "movie"}]},
            "settings": {"sections": [{"id": "libraries", "label": "Libraries", "groups": [], "panels": ["libraries"]}]},
            "libraries": {"libraries": rows, "canCreate": True, "total": len(rows), "mounts": MOUNTS},
            "libraries/options": {"movie": options, "show": {"managers": [], "nativeProfiles": []},
                                  "plexSources": SECTIONS, "downloadClients": [], "mounts": MOUNTS},
        }
        route.fulfill(json=data.get(name, {}))

    return state, api


def close_drawer(page):
    opened = page.locator(".mq-drawer")
    if opened.count() and opened.last.is_visible():
        opened.last.get_by_role("button", name="Close", exact=True).first.click()
        expect(opened).to_have_count(0)


def no_overflow(page):
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "the page scrolls sideways"


def add_each_type(page, base, width, shots):
    """Add library offers each type with its line, catalog only for the folder types, the section of its kind, and
    its folders under its mount with where the mount comes from."""
    for kind, folder in (("music", "Jazz"), ("homevideo", "Tapes"), ("video", "Lectures"), ("movie", "Films"),
                         ("show", None)):
        page.goto(base + "/settings#tab=libraries")
        close_drawer(page)
        page.get_by_role("button", name="Add library", exact=True).click()
        form = page.locator("#library-configuration")
        select = form.get_by_label("Media type")
        expect(select.locator("option")).to_have_text([LABELS[k] for k in NOTES])
        select.select_option(kind)
        expect(form.locator("[data-kind-note]")).to_have_text(NOTES[kind])
        management = form.get_by_label("Managed by", exact=True)
        source = form.get_by_label("Media server section", exact=True)
        section = {"music": "Records", "homevideo": "Family", "video": "Family", "movie": "Films", "show": None}[kind]
        expect(source.locator("option")).to_have_count(2 if section else 1)
        if section:
            expect(source.locator("option").nth(1)).to_contain_text(section)
        if kind in ("movie", "show"):
            expect(management).to_be_enabled()
            expect(form.locator("legend")).to_have_text("Destination folders")
            management.select_option("catalog")
        else:
            expect(management).to_be_disabled()
            expect(management).to_have_value("catalog")
            expect(form.locator("[data-manager-field]")).to_be_hidden()
            expect(form.locator("[data-profile-field]")).to_be_hidden()
            expect(form.locator("[data-category-field]")).to_be_hidden()
            expect(form.locator("legend")).to_have_text("Folders")
        mount = next(m for m in MOUNTS if m["kind"] == kind and m["purpose"] == "library")
        line = form.locator("[data-mount]")
        form.get_by_label("Display name").fill(f"Fixture {LABELS[kind]}")
        if not mount["paths"]:
            # No mount: the variable to set is named, and the library is saved without a folder.
            expect(line).to_be_hidden()
            expect(form.get_by_role("status")).to_contain_text(f"No {kind} mount is configured. Set {mount['variable']}")
        else:
            expect(line).to_contain_text(mount["paths"][0])
            expect(form.locator("[data-mounts]")).to_be_hidden()
            expect(line).to_contain_text("Environment: " + mount["variable"] if mount["source"] == "environment" else "Default")
            if kind != "movie":
                expect(form.get_by_role("status")).not_to_contain_text("placement worker")
            source.select_option(index=1)
            form.get_by_label("Browse folders", exact=True).select_option(folder)
            form.get_by_role("button", name="Use this folder").click()
            expect(form.locator("[data-destinations] li code")).to_have_text(mount["paths"][0] + "/" + folder)
            if kind == "movie":
                # The destination's server folder: its own path by default, as Plex lists it; another is chosen.
                own = mount["paths"][0] + "/" + folder
                plex = form.get_by_label("Server folder for " + own)
                expect(plex).to_have_value(own)
                expect(plex.locator("option")).to_have_text(["Whole section", "/plexdata/films", own])
                plex.select_option("/plexdata/films")
            else:
                expect(form.locator("[data-plex-folder]")).to_have_count(0)
        no_overflow(page)
        if kind in ("music", "video"):
            page.locator(".mq-dialog, [role=dialog]").first.screenshot(path=str(shots / f"add-{kind}-{width}.png"))
        page.locator("[data-save-library]").click()
        expect(page.locator("[data-libs]")).to_contain_text(f"Fixture {LABELS[kind]}")


def refusals(page, base, width, shots):
    """Add library refuses a second music library, naming the one there is, and a folder that overlaps another
    library's folder, naming that library; the editor marks a saved folder outside the mount unavailable."""
    page.goto(base + "/settings#tab=libraries")
    close_drawer(page)
    page.get_by_role("button", name="Add library", exact=True).click()
    form = page.locator("#library-configuration")
    form.get_by_label("Media type").select_option("music")
    note = form.locator("[data-kind-note]")
    expect(note).to_have_text("One music library at most. Add the folders to Music.")
    dialog = page.locator(".mq-dialog, [role=dialog]").last
    expect(dialog.locator("[data-save-library]")).to_be_disabled()
    no_overflow(page)
    dialog.screenshot(path=str(shots / f"add-music-refused-{width}.png"))
    form.get_by_label("Media type").select_option("video")
    expect(note).to_have_text(NOTES["video"])
    expect(dialog.locator("[data-save-library]")).to_be_enabled()
    form.get_by_label("Browse folders", exact=True).select_option("Concerts")
    clash = form.locator("[data-clash]")
    expect(clash).to_have_text("Choose a folder that does not overlap Concerts.")
    expect(form.get_by_role("button", name="Use this folder")).to_be_disabled()
    no_overflow(page)
    dialog.screenshot(path=str(shots / f"overlap-{width}.png"))
    form.get_by_role("button", name="Up one folder").click()
    expect(clash).to_have_text("Choose a folder that does not overlap Concerts.")
    form.get_by_label("Browse folders", exact=True).select_option("Lectures")
    expect(clash).to_have_text("")
    expect(form.get_by_role("button", name="Use this folder")).to_be_enabled()
    dialog.get_by_role("button", name="Cancel", exact=True).click()
    # Concerts' folder lies under a mount the installation no longer names: unavailable.
    page.locator("[data-libs]").get_by_text("Concerts", exact=True).first.click()
    page.locator(".mq-drawer").last.get_by_role("button", name="Edit configuration", exact=True).click()
    form = page.locator("#library-configuration")
    expect(form.locator("[data-destinations] li")).to_contain_text("/media/old-videos/Concerts")
    expect(form.locator("[data-destinations] li")).to_contain_text("Unavailable")
    page.locator(".mq-dialog, [role=dialog]").last.get_by_role("button", name="Cancel", exact=True).click()


def libraries_page(page, base, width, shots, state):
    """The table lists every type; each drawer shows its folders, its mount and its scans."""
    page.goto(base + "/settings#tab=libraries")
    table = page.locator("[data-libs]")
    for row in LIBRARIES:
        expect(table).to_contain_text(row["name"])
    for label in ("Music", "Home videos", "Other videos"):
        expect(table).to_contain_text(label)
    no_overflow(page)
    page.screenshot(path=str(shots / f"libraries-{width}.png"), full_page=True)

    def drawer(name):
        close_drawer(page)
        item = page.locator("[data-libs]").get_by_text(name, exact=True).first
        if width >= 901:
            item.locator("xpath=ancestor::tr").locator("[data-folders-library]").click()
        else:
            item.click()
        d = page.locator(".mq-drawer").last
        expect(d).to_be_visible()
        return d

    music = drawer("Music")
    expect(music.get_by_role("heading", name="Folders", exact=True)).to_be_visible()
    expect(music).to_contain_text("/media/music")
    expect(music).to_contain_text("Environment: SINGULARR_MUSIC_ROOT")
    expect(music).to_contain_text("Catalog only")
    expect(music).to_contain_text("15,210")
    no_overflow(page)
    music.screenshot(path=str(shots / f"drawer-music-{width}.png"))
    home = drawer("Home videos")
    # A refused short listing: a short status, the folder and counts in a disclosure, and Apply scan.
    callout = home.locator(".st-scan")
    expect(callout.locator(".mq-callout")).to_contain_text("Scan not applied")
    expect(callout.locator(".mq-callout")).not_to_contain_text("/media/homemovies")
    expect(home).not_to_contain_text("Last scan failed")
    callout.locator("summary").click()
    details = callout.locator("details")
    expect(details).to_contain_text("/media/homemovies")
    expect(details).to_contain_text("212 recordings")
    expect(details).to_contain_text("0 recordings")
    no_overflow(page)
    home.screenshot(path=str(shots / f"drawer-home-{width}.png"))
    callout.get_by_role("button", name="Apply scan", exact=True).click()
    confirm = page.locator(".mq-dialog, [role=dialog]").last
    expect(confirm).to_contain_text("Apply scan?")
    expect(confirm).to_contain_text("212 recordings are marked missing; their notes are kept.")
    expect(confirm.get_by_role("button", name="Cancel", exact=True)).to_be_visible()
    no_overflow(page)
    confirm.screenshot(path=str(shots / f"apply-scan-{width}.png"))
    # By the time it is applied the folder would lose more than the dialog said: refused again, and Reload shows
    # the new count.
    confirm.get_by_role("button", name="Apply scan", exact=True).click()
    expect(confirm.get_by_role("alert")).to_contain_text("Scan changed")
    no_overflow(page)
    confirm.screenshot(path=str(shots / f"apply-scan-changed-{width}.png"))
    with page.expect_navigation():
        confirm.get_by_role("button", name="Reload", exact=True).click()
    home = page.locator(".mq-drawer").last
    expect(home).to_be_visible()
    home.locator(".st-scan").get_by_role("button", name="Apply scan", exact=True).click()
    confirm = page.locator(".mq-dialog, [role=dialog]").last
    expect(confirm).to_contain_text("214 recordings are marked missing; their notes are kept.")
    with page.expect_navigation():
        confirm.get_by_role("button", name="Apply scan", exact=True).click()
    assert state["sent"] == [{"gone": 212}, {"gone": 214}], state["sent"]
    assert state["applied"] == ["lib-home"], state["applied"]
    home = page.locator(".mq-drawer").last
    expect(home).to_be_visible()
    expect(home).not_to_contain_text("Scan not applied")
    videos = drawer("Concerts")
    expect(videos).to_contain_text("Default")
    # Any other failure: a short status, the detail in a disclosure.
    expect(videos.locator(".mq-callout")).to_have_text("Scan failed")
    expect(videos.get_by_role("button", name="Apply scan")).to_have_count(0)
    films = drawer("Films")
    expect(films.get_by_role("heading", name="Folders scanned for untracked files")).to_be_visible()
    expect(films).to_contain_text("Environment: SINGULARR_MOVIE_ROOTS")
    no_overflow(page)
    films.screenshot(path=str(shots / f"drawer-movies-{width}.png"))
    close_drawer(page)


def download_client_folder(browser, base, width, shots):
    """The completed downloads folder shows on the download client, read-only, with its variable."""
    page = browser.new_page(viewport={"width": width, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    answers = replies(native=True)
    client = answers["integrations/qbittorrent"]
    client["settings"].append({"key": "integrations.qbittorrent.downloadsFolder", "label": "Completed downloads folder",
                               "type": "path", "value": "/downloads/complete", "default": None, "source": "environment",
                               "env": "SINGULARR_NATIVE_DOWNLOAD_ROOT", "file": None, "editable": False, "restart": True,
                               "scope": "instance", "help": "As the workspace sees it", "part": "connection"})
    page.route("**/api/v1/**", lambda route: route.fulfill(json=answers.get(urlsplit(route.request.url).path.removeprefix("/api/v1/"), {})))
    page.goto(base + "/settings#tab=integrations&open=qbittorrent")
    drawer = page.locator(".mq-drawer").last
    expect(drawer).to_contain_text("Completed downloads folder")
    row = drawer.locator(".st-row", has_text="Completed downloads folder")
    expect(row).to_contain_text("SINGULARR_NATIVE_DOWNLOAD_ROOT")
    expect(row.locator("input, code, .mono").first).to_be_visible()
    no_overflow(page)
    drawer.screenshot(path=str(shots / f"download-client-{width}.png"))
    assert not errors, errors
    page.close()


def video_library_page(browser, base, width, shots):
    """An owned home video library's page lists its recordings and saves a note to the recording's own row. Scan
    library, refused, says Scan not applied and links to the library's settings, never naming the folder."""
    page = browser.new_page(viewport={"width": width, "height": 900})
    errors, saved, reads = [], [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    recording = {"id": "tape-31", "title": "At the lake", "year": 1986, "years": {"from": 1986, "to": 1986},
                 "duration": None, "codec": None, "height": None, "file": "1986 - lake.mp4", "size": 120_000_000,
                 "added": "2026-01-10T00:00:00Z", "still": None, "events": [{"label": "Lake", "start": None}],
                 "people": ["Grandmother"], "places": [], "tape": 31, "uncertain": False, "private": False, "plays": 0}
    answers = {
        "whoami": {"kind": "owner"},
        "workspace": {"name": "Test", "libraries": [{"id": "lib-home", "name": "Home videos", "kind": "homevideo",
                                                     "ownerDefined": True, "titles": 1}]},
        "library/videos": {"library": {"id": "lib-home", "kind": "homevideo", "name": "Home videos", "size": 120_000_000,
                                       "titles": 1}, "recordings": [recording]},
        "home-movies/31": {"id": 31, "library": "lib-home", "notes": "Tape 4, side B", "title": "At the lake"},
        "libraries": {"libraries": deepcopy(LIBRARIES), "canCreate": True, "total": len(LIBRARIES), "mounts": MOUNTS},
    }

    if width >= 1024:
        # A server recording may share a tape id for notes by filename alone.
        answers["library/videos"]["recordings"].append({
            **recording, "id": "video-91", "title": "Another lake", "size": 50_000_000})
        answers["library/videos"]["library"]["titles"] = 2

    checks, jobs, destinations = [], [], []
    identity = {"file": recording["file"], "revision": "a"}
    runnable = [
        {"key": "copy", "name": "Archive <copy>", "output": "folder", "outcome": "match", "recycles": False, "version": 9},
        {"key": "replace", "name": "Convert", "output": "in_place", "outcome": "match", "recycles": True, "version": 7},
    ]

    def api(route):
        req = route.request
        url = urlsplit(req.url)
        name = url.path.removeprefix("/api/v1/")
        if name == "home-movies/31/process":
            assert req.method == "POST"
            jobs.append(req.post_data_json)
            return (route.fulfill(status=400, json={"detail": "Stale."}) if len(jobs) == 1
                    else route.fulfill(status=202, json={"id": "one", "state": "queued"}))
        if name == "library/videos":
            assert parse_qs(url.query)["id"] == ["lib-home"], url.query
        if name == "home-movies/31/facts":
            assert req.method == "GET"
            if url.query:
                for flow in runnable:
                    if parse_qs(url.query) == {"checkFlow": [flow["key"]]}:
                        destinations.append(flow["key"])
                        checked = dict(flow, placement="paths_checked")
                        if len(destinations) > 1:
                            checked["confirmation"] = f"checked-{len(destinations)}"
                        return route.fulfill(json={**identity, "flows": [checked]})
                if parse_qs(url.query) == {"checkFlow": ["trim"]}:
                    return route.fulfill(status=404, json={"detail": "Recording changed."})
                assert parse_qs(url.query) == {"checkFlow": ["edit"]}
                checks.append(name)
                return route.fulfill(json={**identity, "flows": [
                    {"key": "edit", "name": "Edited copy", "output": "folder", "outcome": "match",
                     "recycles": True, "version": 6 if len(checks) == 1 else 5, "confirmation": "invalid-move",
                     "placement": "no_root" if len(checks) == 2 else "paths_checked"}]})
            reads.append(name)
            if len(reads) in (1, 3):
                return route.fulfill(status=404, json={"detail": "Scan the library again."})
            flows = [
                {"key": "verify", "name": "Check <sample>", "output": "check_only", "outcome": "match"},
                {"key": "shrink", "name": "Compress", "output": "in_place", "outcome": "skip"},
                {"key": "edit", "name": "Edited copy", "output": "folder", "outcome": "match", "recycles": True, "version": 5},
                {"key": "trim", "name": "Trim", "output": "in_place", "outcome": "match", "recycles": True, "version": 3},
                {"key": "send", "name": "Manager import", "output": "manager", "outcome": "manager_required"},
                *runnable,
            ]
            return route.fulfill(json={**identity, "codec": "h264", "width": 1280, "height": 720, "audioTracks": 2,
                                       "subtitleTracks": 0, "durationSeconds": 47.1,
                                       "flows": flows if len(reads) in (2, 6, 7) else [] if len(reads) == 4 else None})
        if name == "home-movies/31" and req.method == "PATCH":
            saved.append(req.post_data_json)
            return route.fulfill(json={**answers[name], **req.post_data_json})
        if name == "home-movies/scan" and req.method == "POST":
            return route.fulfill(status=502, json={
                "type": "about:blank", "title": "Service error", "status": 502, "code": "singularr.upstream",
                "detail": "/media/homemovies holds 0 recordings where 212 are known. The scan was not applied."})
        route.fulfill(json=answers.get(name, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/library?id=lib-home")
    expect(page.get_by_role("heading", name="Home videos")).to_be_visible()
    if width >= 1024:
        page.locator("[data-rec='video-91']").first.click()
        server = page.locator(".mq-drawer").last
        expect(server.locator("#lv-notes")).to_have_value("Tape 4, side B")
        expect(server.get_by_role("button", name="Read media details")).to_have_count(0)
        close_drawer(page)
        assert not reads
    page.locator("[data-rec='tape-31']").first.click()
    drawer = page.locator(".mq-drawer").last
    expect(drawer).to_contain_text("Tape 4, side B")
    drawer.locator("#lv-notes").fill("Tape 4, side B, at the cabin")
    if width >= 1024:
        button = drawer.get_by_role("button", name="Read media details")
        assert not reads
        button.press("Enter")
        expect(drawer).to_contain_text("Scan the library again")
        expect(button).to_be_focused()
        button.press("Space")
        expect(drawer).to_contain_text("1280 × 720")
        expect(drawer).to_contain_text("h264")
        expect(drawer).to_contain_text("47 s")
        expect(drawer).to_contain_text("2 audio tracks")
        expect(drawer).to_contain_text("0 subtitle tracks")
        expect(drawer.locator("#lv-notes")).to_have_value("Tape 4, side B, at the cabin")
        assert len(reads) == 2 and not saved
        preview = drawer.locator("[data-recording-flows]")
        summary = preview.locator("summary")
        expect(summary).to_contain_text("Processing preview", timeout=1500)
        summary.press("Enter")
        expect(preview).to_contain_text("Check <sample>")
        expect(preview.locator("sample")).to_have_count(0)
        expect(preview).to_contain_text("Check only")
        expect(preview).to_contain_text("Would skip")
        expect(preview).to_contain_text("Move to folder and recycle original")
        expect(preview).to_contain_text("No manager for this recording")
        expect(summary).to_be_focused()
        expect(preview.get_by_role("button", name="Check destination")).to_have_count(4)
        check = preview.locator('[data-placement="edit"]')
        check.press("Enter")
        expect(preview).to_contain_text("Read media details again")
        expect(preview).not_to_contain_text("can reach")
        check.press("Space")
        expect(preview).to_contain_text("No applied queue on this storage.")
        check.press("Enter")
        expect(preview).to_contain_text("Folder moves are preview only")
        expect(preview).not_to_contain_text("No applied queue")
        assert len(checks) == 3
        expect(check).to_be_focused()
        expect(drawer.locator("#lv-notes")).to_have_value("Tape 4, side B, at the cabin")
        assert len(reads) == 2 and not saved
        summary.scroll_into_view_if_needed()
        no_overflow(page)
        page.screenshot(path=str(shots / f"recording-details-{width}.png"))
        start = preview.locator("[data-start-recording]")
        expect(start).to_have_count(0)
        copy = preview.locator('[data-placement="copy"]')
        copy.press("Enter")
        expect(preview.locator('.lv-destination:has([data-placement="copy"])')).to_contain_text("Run unavailable")
        expect(start).to_have_count(0)
        copy.press("Space")
        expect(start).to_have_text("Export copy")
        start.press("Enter")
        dialog = page.locator(".mq-dialog")
        expect(dialog).to_contain_text("Archive <copy>")
        expect(dialog.locator("copy")).to_have_count(0)
        expect(dialog).to_contain_text("1986 - lake.mp4")
        expect(dialog).to_contain_text("original stays in its folder")
        stale = dialog.locator("[data-confirm-recording]").element_handle()
        dialog.get_by_role("button", name="Cancel").press("Enter")
        stale.evaluate("el => el.click()")
        expect(start).to_be_focused()
        assert not jobs
        for i in (2, 3, 4):
            replace = i == 4
            if i > 2:
                preview.locator('[data-placement="replace"]' if replace else '[data-placement="copy"]').press("Enter")
            verb = "Replace recording" if replace else "Export copy"
            expect(start).to_have_text(verb)
            start.press("Space")
            expect(dialog).to_contain_text("original stays in recovery" if replace else "original stays in its folder")
            expect(dialog.get_by_role("button", name="Cancel")).to_be_focused()
            no_overflow(page)
            if replace:
                page.screenshot(path=str(shots / f"recording-confirm-{width}.png"), animations="disabled")
            dialog.get_by_role("button", name=verb, exact=True).evaluate("el => { el.click(); el.click(); }")
            row = preview.locator(".lv-destination").filter(has=page.locator('[data-placement="replace"]' if replace else '[data-placement="copy"]'))
            expect(row).to_contain_text("Queued" if i > 2 else "Check the destination again")
            expect(start).to_have_count(0)
            assert len(jobs) == i - 1 and jobs[-1] == {
                "flow": "replace" if replace else "copy", "confirmation": f"checked-{i}"}, jobs
            if i > 2:
                expect(row.get_by_role("link", name="View runs")).to_be_visible()
        assert destinations == ["copy", "copy", "copy", "replace"]
        no_overflow(page)
        preview.locator('[data-placement="trim"]').press("Enter")
        expect(drawer).to_contain_text("Scan the library again")
        expect(drawer).not_to_contain_text("can reach", timeout=1200)
        expect(drawer).not_to_contain_text("2 audio tracks")
        expect(preview).not_to_contain_text("Processing preview")
        expect(button).to_be_focused()
        expect(drawer.locator("#lv-notes")).to_have_value("Tape 4, side B, at the cabin")
        button.press("Enter")
        page.wait_for_function("() => !document.querySelector('[data-read-details]')?.hasAttribute('aria-disabled')")
        expect(drawer).to_contain_text("Scan the library again")
        expect(drawer).not_to_contain_text("2 audio tracks", timeout=1200)
        expect(drawer).not_to_contain_text("1280 × 720")
        expect(button).to_be_focused()
        expect(drawer.locator("#lv-notes")).to_have_value("Tape 4, side B, at the cabin")
        expect(preview).not_to_contain_text("Processing preview")
        button.press("Enter")
        expect(preview).to_contain_text("No matching flows")
        expect(button).to_be_focused()
        button.press("Space")
        expect(preview).to_contain_text("Couldn't load flows")
        expect(preview).not_to_contain_text("No matching flows")
        expect(drawer).to_contain_text("2 audio tracks")
        expect(button).to_be_focused()
        assert len(reads) == 5 and not saved
        for key, value in (("revision", "b"), ("file", "Another recording.mp4")):
            button.press("Enter")
            expect(summary).to_be_visible()
            summary.press("Enter")
            identity[key] = value
            copy.press("Enter")
            expect(drawer).to_contain_text("Recording changed. Reload the library")
            expect(preview).not_to_contain_text("Processing preview")
            expect(start).to_have_count(0)
            assert len(jobs) == 3
        # Keep an earlier read pending while Save replaces the drawer.
        page.evaluate("""() => {
          const send = MQ.send;
          MQ.send = (method, path, body, signal, options) => {
            if (!path.endsWith('/facts')) return send(method, path, body, signal, options);
            return new Promise(resolve => {
              window.oldRead = () => {
                resolve({ok: true, data: {codec: 'late-codec', audioTracks: 1, subtitleTracks: 0, flows: [{name: 'Late flow'}]}});
                return signal.aborted;
              };
            });
          };
        }""")
        button.press("Enter")
        expect(button).to_have_attribute("aria-disabled", "true")
    drawer.locator("[data-save]").click()
    expect(page.locator(".mq-toast").last).to_contain_text("saved")
    assert saved and saved[0]["notes"] == "Tape 4, side B, at the cabin", saved
    if width >= 1024:
        expect(drawer.locator(".lv-notes")).to_have_text("Tape 4, side B, at the cabin")
        assert page.evaluate("window.oldRead()")
        expect(drawer).not_to_contain_text("late-codec")
        expect(drawer).not_to_contain_text("Late flow")
    close_drawer(page)
    page.get_by_role("button", name="Scan library", exact=True).click()
    toast = page.locator(".mq-toast").last
    expect(toast).to_contain_text("Scan not applied")
    expect(toast).not_to_contain_text("/media/homemovies")
    expect(toast.get_by_role("link", name="Library settings", exact=True)).to_have_attribute(
        "href", "/settings#tab=libraries&open=lib-home")
    no_overflow(page)
    page.screenshot(path=str(shots / f"home-videos-{width}.png"))
    assert not errors, errors
    page.close()


def several_mounts(browser, base, width, shots):
    """One movie library takes a folder from each of the kind's mounts. The choice of the mount stays while its
    folders are browsed, and a mount that cannot be read leaves the others open."""
    page = browser.new_page(viewport={"width": width, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    state, api = fixture(LIBRARIES[:1], ("/library/movies", "/library/movies-4k", "/library/offline"))
    page.route("**/api/v1/**", api)
    page.goto(base + "/settings#tab=libraries")
    page.get_by_role("button", name="Add library", exact=True).click()
    form = page.locator("#library-configuration")
    form.get_by_label("Media type").select_option("movie")
    form.get_by_label("Display name").fill("Both")
    form.get_by_label("Managed by", exact=True).select_option("catalog")
    mount = form.get_by_label("Mount", exact=True)
    expect(mount.locator("option")).to_have_text(["/library/movies", "/library/movies-4k", "/library/offline"])
    use = form.get_by_role("button", name="Use this folder")
    use.click()
    mount.select_option("/library/offline")
    expect(form.get_by_role("status")).to_contain_text("Couldn't read this folder")
    expect(use).to_be_hidden()
    mount.select_option("/library/movies-4k")
    expect(form.locator("[data-current]")).to_have_text("/library/movies-4k")
    form.get_by_label("Browse folders", exact=True).select_option("Films")
    expect(form.locator("[data-current]")).to_have_text("/library/movies-4k/Films")
    expect(mount).to_have_value("/library/movies-4k")
    form.get_by_role("button", name="Up one folder").click()
    expect(form.locator("[data-current]")).to_have_text("/library/movies-4k")
    use.click()
    expect(form.locator("[data-destinations] li code")).to_have_text(["/library/movies", "/library/movies-4k"])
    expect(form.locator("[data-destinations]")).not_to_contain_text("Unavailable")
    no_overflow(page)
    page.locator(".mq-dialog, [role=dialog]").first.screenshot(path=str(shots / f"several-mounts-{width}.png"))
    form.get_by_label("Media type").select_option("music")
    expect(mount).to_be_hidden()
    form.get_by_label("Media type").select_option("movie")
    expect(form.locator("[data-destinations] li code")).to_have_text(["/library/movies", "/library/movies-4k"])
    page.locator("[data-save-library]").click()
    expect(page.locator("[data-libs]")).to_contain_text("Both")
    assert state["posted"][0]["destinations"] == [
        {"root": "/library/movies", "relative": ""}, {"root": "/library/movies-4k", "relative": ""}], state["posted"]
    assert not errors, errors
    page.close()


def desktop_scan_hint(browser, base, width, shots):
    page = browser.new_page(viewport={"width": width, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    rows = [dict(LIBRARIES[0], id="lib-films", name="Native films", ownerDefined=True,
                 management="native", manager=None, configured=True, canConfigure=True,
                 roots=["/library/movies/Films"], wholeSectionScan=True)]
    state, api = fixture(rows)
    page.route("**/api/v1/**", api)
    for missing, editable in [(True, True), (False, True), (True, False)]:
        rows[0].update(wholeSectionScan=missing, canConfigure=editable, plexKey=None)
        page.goto(base + "/settings#tab=libraries&open=lib-films")
        drawer = page.locator(".mq-drawer").last
        expect(drawer).to_be_visible()
        note = drawer.locator("[data-whole-section]")
        if missing and editable:
            expect(note).to_contain_text("scan the whole section")
            expect(drawer).not_to_contain_text("no linked catalog source")
            expect(drawer.locator("[data-edit-library]")).to_be_visible()
            drawer.screenshot(path=str(shots / f"whole-section-{width}.png"))
        else:
            expect(note).to_have_count(0)
        no_overflow(page)
        page.goto("about:blank")
    assert not errors and not state.get("posted") and not state["sent"], errors
    page.close()


def title_folders(browser, base, width, shots):
    """The folders of a movie library whose title is not known: a title is found by name and chosen, a folder is left
    out or matched by its name again, and a folder that lost its files is taken as it is after a confirmation."""
    page = browser.new_page(viewport={"width": width, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    rows = [dict(LIBRARIES[0], id="lib-films", name="Films", ownerDefined=True, management="native", manager=None,
                 configured=True, canConfigure=True, roots=["/library/movies/Films"], locations=[], plexKey=None,
                 scanFolders=[], titles=396, have=398, unnamed=2, unread=1,
                 scanRefused={"folder": "/library/movies/Films", "known": 398, "found": 0, "gone": 398})]
    state, common = fixture(rows)
    base_path = "/library/movies/Films/"
    folders = [
        {"folder": base_path + "Orbit.2020.1080p [Group]", "files": 1, "tmdbId": None, "title": None, "year": None,
         "chosen": False, "problem": "More than one title has this name"},
        {"folder": base_path + "Holiday 2019", "files": 12, "tmdbId": None, "title": None, "year": None,
         "chosen": False, "problem": "No title found"},
    ]
    put = []

    def api(route):
        url = urlsplit(route.request.url)
        if url.path.endswith("/title-folders"):
            if route.request.method == "PUT":
                body = route.request.post_data_json
                put.append(body)
                row = next(f for f in folders if f["folder"] == body["folder"])
                row.update(chosen=bool(body.get("tmdbId") or body.get("ignore")), tmdbId=body.get("tmdbId"),
                           title="Orbit" if body.get("tmdbId") else None, year=2020 if body.get("tmdbId") else None,
                           problem=None if body.get("tmdbId") or body.get("ignore") else "No title found")
                return route.fulfill(json=row)
            return route.fulfill(json={"folders": folders, "unnamed": sum(not f["chosen"] for f in folders),
                                       "unread": 1, "unreadFiles": [
                {"path": base_path + "Tide (2017)/Tide.2017.1080p.WEB-DL-GRP.mkv", "problem": "Damaged, or not a video",
                 "tmdbId": 77, "title": "Tide", "year": 2017}]})
        if url.path.endswith("/search"):
            assert parse_qs(url.query)["q"] == ["Orbit"], url.query
            return route.fulfill(json={"library": [], "titles": [
                {"id": "movie-11", "kind": "movie", "title": "Orbit", "year": 2020},
                {"id": "show-12", "kind": "show", "title": "Orbit", "year": 2021},
                {"id": "movie-13", "kind": "movie", "title": "Orbit", "year": 1999}]})
        return common(route)

    page.route("**/api/v1/**", api)
    page.goto(base + "/settings#tab=libraries&open=lib-films")
    drawer = page.locator(".mq-drawer").last
    expect(drawer.get_by_role("heading", name="Folders without a title · 2")).to_be_visible()
    expect(drawer).not_to_contain_text("no linked catalog source")
    expect(drawer.locator(".tf-list li")).to_have_count(3)
    expect(drawer).to_contain_text("More than one title has this name")
    expect(drawer.get_by_role("heading", name="Files that cannot be read · 1")).to_be_visible()
    expect(drawer).to_contain_text("Damaged, or not a video")
    expect(drawer.get_by_role("link", name="Tide (2017)")).to_have_attribute("href", re.compile("movie-77"))
    no_overflow(page)
    page.screenshot(path=str(shots / f"title-folders-{width}.png"))
    drawer.get_by_role("button", name="Choose title", exact=True).first.click()
    dialog = page.locator(".mq-dialog").last
    choices = dialog.locator(".tf-titles label")
    expect(choices).to_have_count(2)
    save = dialog.get_by_role("button", name="Save title", exact=True)
    expect(save).to_be_disabled()
    choices.first.click()
    no_overflow(page)
    page.screenshot(path=str(shots / f"title-choice-{width}.png"))
    save.click()
    expect(page.locator(".mq-dialog")).to_have_count(0)
    expect(drawer.get_by_role("heading", name="Titles chosen by hand")).to_be_visible()
    expect(drawer).to_contain_text("Orbit (2020) · 1 file")
    drawer.get_by_role("button", name="Leave out", exact=True).click()
    expect(drawer).to_contain_text("Left out · 12 files")
    expect(drawer.get_by_role("heading", name="Folders without a title")).to_have_count(0)
    page.screenshot(path=str(shots / f"title-chosen-{width}.png"))
    drawer.get_by_role("button", name="Match by name", exact=True).last.click()
    expect(drawer.get_by_role("heading", name="Folders without a title · 1")).to_be_visible()
    assert put == [{"folder": base_path + "Orbit.2020.1080p [Group]", "tmdbId": 11},
                   {"folder": base_path + "Holiday 2019", "ignore": True}, {"folder": base_path + "Holiday 2019"}], put
    drawer.locator(".st-scan").get_by_role("button", name="Apply scan", exact=True).click()
    expect(page.locator(".mq-dialog").last).to_contain_text("398 files are removed from the library.")
    assert not errors and not state["sent"], errors
    page.close()


def run(browser, shots, widths=(390, 1440, 1600)):
    folder = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(folder))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            for width in widths:
                if width >= 1024:
                    desktop_scan_hint(browser, base, width, shots)
                title_folders(browser, base, width, shots)
                page = browser.new_page(viewport={"width": width, "height": 900})
                errors = []
                page.on("pageerror", lambda error: errors.append(str(error)))
                state, api = fixture()
                page.route("**/api/v1/**", api)
                libraries_page(page, base, width, shots, state)
                refusals(page, base, width, shots)
                assert not errors, errors
                page.close()
                # Add library for each type, with no music, home video or other video library there.
                page = browser.new_page(viewport={"width": width, "height": 900})
                page.on("pageerror", lambda error: errors.append(str(error)))
                state, api = fixture(LIBRARIES[:1])
                page.route("**/api/v1/**", api)
                add_each_type(page, base, width, shots)
                posted = state["posted"]
                assert [p["kind"] for p in posted] == ["music", "homevideo", "video", "movie", "show"], posted
                assert posted[4]["destinations"] == [] and "plexSource" not in posted[4], posted[4]
                for p in posted[:3]:
                    assert p["choices"]["mode"] == "catalog" and p["choices"]["manager"] is None, p
                    assert p["choices"]["profile"] is None and p["downloadCategory"] == "", p
                    assert p["plexSource"]["kind"] == "music" if p["kind"] == "music" else p["plexSource"]["kind"] == "homevideo", p
                assert posted[0]["destinations"] == [{"root": "/media/music", "relative": "Jazz"}], posted[0]
                assert posted[2]["destinations"] == [{"root": "/media/videos", "relative": "Lectures"}], posted[2]
                assert posted[3]["destinations"] == [
                    {"root": "/library/movies", "relative": "Films", "plexFolder": "/plexdata/films"}], posted[3]
                assert not errors, errors
                page.close()
                several_mounts(browser, base, width, shots)
                download_client_folder(browser, base, width, shots)
                video_library_page(browser, base, width, shots)
                print(f"{width}px: Add library for each type, its refusals, the Libraries page with Apply scan, the download client and a home video library passed", flush=True)
        finally:
            server.shutdown()


if __name__ == "__main__":
    shots = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("shots")
    shots.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        run(browser, shots)
        browser.close()
    print("Library types verified at 390, 1440 and 1600 px")
