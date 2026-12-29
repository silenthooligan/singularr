"""Library folder routes across distinct client, workspace, destination and Plex paths."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_native_first import QuietFiles, QuietServer, capture, management, no_sideways, open_page


def exercise(browser, base, width, theme):
    caller = {"kind": "owner"}
    calls, writes = [], []
    movie = dict(id="film", kind="movie", name="Cinema", management="native", ownerDefined=True,
                 canConfigure=True, roots=["/library/films/Drama"])
    external = dict(id="tv", kind="show", name="Series", management="connected", manager="sonarr",
                    locations=["/plex/shows"], roots=["/manager/tv"])
    mount = dict(kind="movie", purpose="library", paths=["/library/films"])
    inventory = dict(libraries=[movie, external], mounts=[mount], canCreate=True)
    destination = dict(root="/library/films", relative="Drama", plexFolder="/plex/Drama")
    binding = dict(source="plex", machine="fixture", section="7", kind="movie")
    saved = dict(id="film", revision=3, archived=False, definition=dict(kind="movie", destinations=[destination],
                 choices=dict(mode="native", displayName="Cinema"), plexSource=binding, downloadCategory="private-category"))
    sample = dict(pathReported=True, visible=True, stale=False, availableBytes=9 * 1024**3)
    check = dict(position=1, workspaceMount=sample, mountMatches=True, overlapsDownloads=False,
                 competingLibrary=False, storageBlock=None)
    client = dict(selected=True, protocol="torrent", client=dict(service="queue", state="observed"),
                  completedRoot=sample, callerGranted=True, serviceGranted=True, adds=True)
    native = dict(downloadRootConfigured=True, categorySet=True, category="movies", clients=[client],
                  workerConfigured=True, placementGranted=True, workspaceDownloads=sample, destinations=[check])
    library = dict(identity="active", definitionId="film", revision=3, kind="movie", mode="native", link="matched",
                   observed=binding, discovery=dict(state="ready", next="Check the title in Plex."),
                   **{"import": dict(state="unknown", reason="placementUnverified", next="Check the destination.")})
    report = dict(library=library, native=native)
    rows = [dict(observer="queue", purpose="downloads", path="/client/complete"),
            dict(observer="Singularr", purpose="downloads", path="/workspace/inbox", writable=False),
            dict(observer="Singularr", purpose="library", path="/library/films", writable=False)]
    status = 200

    def api(route):
        req = route.request
        url = urlsplit(req.url)
        name = url.path.removeprefix("/api/v1/")
        calls.append(name)
        if req.method != "GET":
            writes.append(name)
            return route.fulfill(status=403)
        if name == "libraries/film/routes":
            assert parse_qs(url.query) == dict(revision=["3"], requiredBytes=["4096"])
            return route.fulfill(status=status, json=report)
        if name == "storage/preflight":
            assert parse_qs(url.query) == dict(requiredBytes=["4096"])
            return route.fulfill(json=dict(requiredBytes=4096, rows=rows))
        responses = {"whoami": caller, "workspace": dict(name="Test", libraries=inventory["libraries"], integrations=[]),
                     "settings": management("native"), "libraries": inventory, "libraries/film": saved,
                     "setup": {"step": "complete"}}
        route.fulfill(json=responses.get(name, {}))

    page, errors = open_page(browser, width, api)
    page.emulate_media(color_scheme=theme)
    url = base + "/settings#tab=folders&library=film&requiredBytes=4096"
    page.goto(url)
    nav = page.locator('.mq-nav [data-nav="settings"] .mq-nav-item')
    expect(nav).to_have_attribute("aria-current", "page")
    panel = page.locator("[data-library-routes]")
    result = panel.locator(".lr-body")
    retry = panel.locator("[data-route-recheck]")
    pick = panel.locator("[data-route-library]")
    for text in ("/client/complete", "/workspace/inbox", "/library/films/Drama", "/plex/Drama", "Priority 1",
                 "Placement permitted", "Read-only access is expected", "Category · movies"):
        expect(result).to_contain_text(text)
    assert result.locator(".lr-destination").evaluate("el => el.getBoundingClientRect().bottom <= innerHeight")
    assert result.locator(".lr-destination").evaluate("el => el.clientWidth > el.parentElement.clientWidth * .9")
    no_sideways(page)
    capture(page, "library-route-" + theme, width)
    pick.select_option("tv")
    expect(result).to_contain_text("/manager/tv")
    expect(result).not_to_contain_text("/library/films")
    expect(result.get_by_role("link", name="Manage sonarr")).to_have_attribute("href", "#tab=integrations&open=sonarr")
    assert "libraries/tv/routes" not in calls
    library.update(link="unbound", observed=None)
    library["import"].update(state="blocked", reason="sectionRequired")
    saved["definition"].pop("plexSource")
    pick.select_option("film")
    expect(result).to_contain_text("link a media server section")
    expect(result).not_to_contain_text("Placement permitted")
    expect(result).not_to_contain_text("Check the import history")
    library.update(link="matched", observed=binding)
    library["import"].update(reason="mountChanged")
    saved["definition"]["plexSource"] = binding
    mount["paths"] = []
    native.update(downloadRootConfigured=False, workspaceDownloads=None, workerConfigured=False, placementGranted=False)
    rows.clear()
    check.update(storageBlock="mountChanged", mountMatches=False)
    destination.pop("plexFolder")
    retry.press("Enter")
    for text in ("SINGULARR_NATIVE_MOVIE_ROOT", "SINGULARR_NATIVE_DOWNLOAD_ROOT", "Whole-section scan",
                 "Placement service missing", "Destination mount changed"):
        expect(result).to_contain_text(text)
    expect(result.locator('[data-copy="SINGULARR_NATIVE_MOVIE_ROOT=/data/movies"]')).to_be_visible()
    capture(page, "library-missing-" + theme, width)
    native["workerConfigured"] = True
    library["import"].update(state="restricted", reason="permissionRequired")
    check.update(storageBlock="competingLibrary", overlapsDownloads=True, competingLibrary=True)
    retry.press("Enter")
    for text in ("Overlaps another library", "Overlaps completed downloads", "Permission required"):
        expect(result).to_contain_text(text)
    check.update(storageBlock="noRoom", workspaceMount=dict(sample, visible=False))
    retry.press("Enter")
    expect(result).to_contain_text("Insufficient space")
    expect(result).to_contain_text("Not visible")
    check.update(storageBlock="rootStale", workspaceMount=dict(sample, stale=True))
    retry.press("Enter")
    expect(result).to_contain_text("Stale observation")
    for status, message in ((403, "access required"), (409, "changed"), (500, "Route unavailable")):
        retry.press("Enter")
        expect(panel.get_by_role("status")).to_contain_text(message)
        expect(result).not_to_contain_text("Priority")
    status = 200
    report["library"]["revision"] = 4
    retry.press("Enter")
    expect(panel.get_by_role("status")).to_contain_text("changed")
    report["library"]["revision"] = 3
    for bad in (dict(binding, machine="replaced"), {"section":"7"}):
        library["observed"] = bad
        retry.press("Enter")
        expect(panel.get_by_role("status")).to_contain_text("linked media server section changed")
        expect(result).not_to_contain_text("Priority")
    library["observed"] = binding
    retry.press("Enter")
    expect(result).to_contain_text("Priority")
    caller.update(kind="key", grants=[dict(area=a, actions={}) for a in ("library", "settings", "acquire")])
    inventory["canCreate"] = movie["canConfigure"] = False
    calls.clear()
    page.reload()
    expect(result).to_contain_text("Set by owner")
    expect(result).not_to_contain_text("private-category")
    expect(result).not_to_contain_text("Category · movies")
    assert "storage/preflight" not in calls
    caller["grants"].pop()
    calls.clear()
    page.reload()
    expect(panel.get_by_role("status")).to_contain_text("Acquire access")
    assert "libraries/film" not in calls and "libraries/film/routes" not in calls
    page.goto(base + "/settings#tab=folders&library=gone")
    expect(panel.get_by_role("status")).to_contain_text("Library unavailable")
    expect(pick).to_have_value("")
    no_sideways(page)
    assert not errors and not writes, (errors, writes)
    page.close()
    print("Folder routes", width, theme, "passed", flush=True)


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server, sync_playwright() as p:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        for width in map(int, os.getenv("WIDTHS", "1280,1366,1440,1600,1920").split(",")):
            for theme in ("light", "dark"):
                exercise(browser, f"http://127.0.0.1:{server.server_port}", width, theme)
        browser.close()
        server.shutdown()
