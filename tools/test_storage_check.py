"""Exercise folder checks on both owner surfaces without touching media or services."""
from copy import deepcopy
from functools import partial
from http.server import ThreadingHTTPServer
import os
import re
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles


def observation(library, purpose, observer, path, status, detail, action=None, free=None,
                visible=None, writable=None):
    return dict(library=library, purpose=purpose, observer=observer, path=path, status=status,
                detail=detail, nextAction=action, availableBytes=free, visible=visible, writable=writable)


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce")
    errors, reads = [], []
    page.set_default_timeout(8000)
    page.on("pageerror", lambda error: errors.append(str(error)))
    gib = 1024 ** 3
    connected = [
        observation("Movies", "library", "Radarr", "/library/movies", "unknown",
                    "Radarr reports a different folder.", "Review the manager path mapping.", 9*gib, True, None),
        observation("Downloads", "downloads", "qBittorrent", None, "unknown",
                    "The download client could not be reached.", "Check the connection."),
        observation("Shows", "library", "Singularr", "/media/shows", "ready",
                    "The import folder is visible and writable.", free=gib, visible=True, writable=True),
        observation("Music", "optional", "Singularr", "/media/music", "optional",
                    "Read-only scanning mount.", free=0, visible=True, writable=False),
    ]
    native = [
        observation("Shows", "library", "Singularr", "/imports/tv", "blocked",
                    "The import folder is read-only.", "Mount the import folder read-write.", 9*gib, True, False),
        observation("Downloads", "downloads", "Singularr", None, "unknown",
                    "A download folder has not been assigned.", "Assign the native download folder."),
    ]
    download = {"id": "fixture-download", "kind": "movie", "stage": "downloading",
                "title": {"id": "movie-3", "kind": "movie", "title": "Harbor Light", "year": 2025},
                "release": "Harbor Light release", "size": 3*gib + 123, "progress": 50, "manager": "Radarr"}
    state = {"mode": "native", "reply": "ok", "kind": "owner", "grants": []}
    def api(route):
        url = urlsplit(route.request.url)
        key = url.path.removeprefix("/api/v1/")
        assert route.request.method == "GET", "Opening or running a storage check must only read data"
        if key == "storage/preflight":
            query = parse_qs(url.query)
            assert set(query) <= {"requiredBytes"}
            assert state["kind"] == "owner" or state["grants"]
            needed = int(query["requiredBytes"][0]) if query else None
            reads.append(needed)
            if state["reply"] == "error":
                return route.fulfill(status=503, json={})
            if state["reply"] == "forbidden":
                return route.fulfill(status=403, json={})
            if state["reply"] == "malformed":
                return route.fulfill(json={"managementPath":state["mode"],"requiredBytes":needed,"rows":[{}]})
            rows = deepcopy(connected if state["mode"] == "connected" else native)
            if state["reply"] == "empty":
                rows = []
            if needed and state["mode"] == "connected" and needed > gib:
                rows[2].update(status="blocked",detail="Insufficient free space.",nextAction="Free space in the Shows library.")
            return route.fulfill(json={"managementPath":state["mode"],"requiredBytes":needed,"rows":rows})
        replies = {
            "whoami": {"kind":state["kind"],"grants":state["grants"],"name":"Workspace user"},
            "workspace": {"name":"Workspace","libraries":[],"counts":{},"integrations":[]},
            "settings":{"sections":[]},"integrations":{"integrations":[]},"libraries":{"libraries":[]},
            "people":{"people":[]},"rules":{"profiles":[]},"activity/queue":{"queue":[download]},
            "activity/wanted":{"wanted":[]},"activity/history":{"history":[]},"requests/intents":{"items":[], "total":0,"page":1},
        }
        return route.fulfill(status=200 if key in replies else 404,json=replies.get(key,{}))

    def layout(view):
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        if directory := os.environ.get("SINGULARR_REVIEW_SHOTS"):
            Path(directory).mkdir(parents=True,exist_ok=True)
            region = page.locator(".sc-panel")
            region.screenshot(path=str(Path(directory) / f"storage-{view}-{width}.png"))
            if width <= 720:
                region.evaluate("el => el.scrollIntoView({block: 'start'})")
                page.evaluate("offset => window.scrollBy(0, -offset)", 115 if view == "activity" else 20)
                page.screenshot(path=str(Path(directory) / f"storage-{view}-{width}-viewport.png"))

    page.route("**/api/v1/**", api)
    page.goto(base + "/setup#step=libraries")
    panel = page.get_by_role("region",name="Storage check")
    row = panel.get_by_role("row")
    expect(row.filter(has_text="/imports/tv")).to_contain_text("Mount the import folder read-write.")
    expect(panel).to_contain_text("Singularr Native")
    expect(panel).to_contain_text("1 blocked")
    expect(panel).to_contain_text("1 unverified")
    assert reads == [None]
    layout("setup")
    state["mode"] = "connected"
    page.goto(base + "/activity")
    tab = page.get_by_role("tab",name="Storage",exact=True)
    tab.press("Enter")
    expect(panel).to_contain_text("Connected stack")
    expect(row.filter(has_text="Radarr")).to_contain_text("/library/movies")
    expect(row.filter(has_text="Radarr")).to_contain_text("Review the manager path mapping.")
    expect(row.filter(has_text="qBittorrent")).to_contain_text("Free space unknown")
    expect(row.filter(has_text="/media/music")).to_contain_text("Optional")
    expect(row.filter(has_text="/media/music")).to_contain_text("0 B free")
    expect(row.filter(has_text="/media/music")).to_contain_text("Read-only")
    expect(row.filter(has_text="/media/shows")).to_contain_text("Ready")
    expect(page.get_by_role("searchbox",name="Filter",exact=True)).to_be_hidden()
    size = panel.get_by_label("Size to import", exact=False)
    size.fill("2.5")
    size.press("Enter")
    expect(row.filter(has_text="/media/shows")).to_contain_text("Free space in the Shows library.")
    expect(row.filter(has_text="/media/shows")).to_contain_text("Blocked")
    assert reads[-1] == int(gib*2.5)
    if width >= 901:
        folders = panel.locator("[data-storage-route]")
        expect(folders).to_have_attribute("href", "/settings#tab=folders&requiredBytes=" + str(int(gib*2.5)))
    layout("activity")
    if width <= 720:
        panel.get_by_role("combobox",name="Sort by").select_option("availableBytes")
    else:
        panel.get_by_role("button",name="Free space",exact=True).click()
    visible_rows = panel.locator("tbody tr")
    expect(visible_rows.last).to_contain_text("qBittorrent")
    before = visible_rows.first.inner_text()
    if width <= 720:
        panel.get_by_role("button",name="Reverse order").click()
    else:
        panel.get_by_role("button",name="Free space",exact=True).click()
    assert visible_rows.first.inner_text() != before
    expect(visible_rows.last).to_contain_text("qBittorrent")
    search = panel.get_by_placeholder("Filter folders")
    search.fill("radarr")
    expect(row.filter(has_text="Radarr")).to_be_visible()
    expect(row.filter(has_text="/media/music")).to_have_count(0)
    search.fill("")
    refresh = panel.get_by_role("button",name="Check folders")
    for reply in ("error","malformed"):
        state["reply"] = reply
        refresh.press("Enter")
        expect(panel).to_contain_text("Could not verify the current storage report")
        expect(panel.get_by_role("table")).to_have_count(0)
    state["reply"] = "forbidden"
    refresh.press("Enter")
    expect(panel).to_contain_text("Your account needs Library access")
    expect(panel.get_by_text("/library/movies", exact=True)).to_have_count(0)
    state["reply"] = "empty"
    size.fill("")
    refresh.press("Enter")
    expect(panel).to_contain_text("No storage folders reported")
    if width >= 901:
        expect(folders).to_have_attribute("href", "/settings#tab=folders")
    state["reply"] = "ok"
    refresh.press("Enter")
    expect(row.filter(has_text="/media/shows")).to_contain_text("Ready")
    page.get_by_role("tab",name="Download history" if width >= 901 else "History",exact=True).click()
    expect(panel).to_have_count(0)
    expect(page.get_by_role("searchbox",name="Filter",exact=True)).to_be_visible()
    page.get_by_role("tab",name="Queue",exact=False).click()
    page.get_by_role("row").filter(has_text="Harbor Light").get_by_role("button",name="More actions").press("Enter")
    page.get_by_role("button",name="Open details").press("Enter")
    link = page.get_by_role("link", name="Check storage for this download")
    expect(link).to_have_attribute("href", re.compile("requiredBytes="+str(download["size"])))
    link.press("Enter")
    expect(row.filter(has_text="/media/shows")).to_contain_text("Blocked")
    assert reads[-1] == download["size"]
    if width >= 901:
        expect(folders).to_have_attribute("href", "/settings#tab=folders&requiredBytes=" + str(download["size"]))
        size.fill("4.5")
        size.press("Enter")
        expect(folders).to_have_attribute("href", "/settings#tab=folders&requiredBytes=" + str(int(gib*4.5)))
        expect(refresh).to_be_enabled()
        folders.press("Enter")
        expect(page).to_have_url(base + "/settings#tab=folders&requiredBytes=" + str(int(gib*4.5)))
    expect(page.get_by_role("dialog")).to_have_count(0)
    count = len(reads)
    state["kind"] = "key"
    page.goto("about:blank")
    page.goto(base + "/activity#tab=storage")
    expect(page.get_by_role("tab",name="Download history" if width >= 901 else "History",exact=True)).to_be_visible()
    expect(tab).to_have_count(0)
    assert len(reads) == count
    for grant in ("library","all"):
        state["grants"] = [{"area":grant}]
        page.reload()
        expect(panel).to_contain_text("Connected stack")
        expect(row.filter(has_text="Radarr")).to_contain_text("/library/movies")
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1",0), partial(QuietFiles,directory=str(web))) as server:
        Thread(target=server.serve_forever,daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (390,1440):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px native and connected storage checks passed",flush=True)
                browser.close()
        finally:
            server.shutdown()
