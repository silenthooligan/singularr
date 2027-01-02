"""Exercise the real inbox while secondary API reads are held open."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright
from test_management_paths import QuietFiles, QuietServer


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 880})
    errors, titles, pending = [], [], {}
    page.on("pageerror", lambda error: errors.append(str(error)))
    rows = [{"id": f"r-{i}", "at": "2026-11-20T10:00:00Z", "status": "approved",
             "title": {"kind": "show", "id": f"show-{i}", "title": f"Archive series {i}"},
             "what": {"type": "seasons", "scope": "all"}} for i in range(1, 32)]
    rows.insert(0, {"id": "r-101", "at": "2026-11-20T10:00:00Z", "status": "downloading",
                    "queue": ["q-film"], "by":{"id":"u-7","name":"Test viewer"}, "title": {"kind": "movie", "id": "movie-100", "title": "Harbor Film"},
                    "what": {"type": "movie"}})
    rows[-1]["queue"] = ["q-offscreen"]
    queue_batches, windows = [], []
    def route_api(route):
        key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if key == "activity/queue":
            queue_batches.extend(parse_qs(urlsplit(route.request.url).query).get("ids", []))
        query = parse_qs(urlsplit(route.request.url).query)
        if key == "requests" and query.get("view") == ["people"]:
            key = "requester" if query.get("person") == ["u-7"] else "people"
        if key == "requests":
            assert query.get("view") == ["window"], query
            windows.append(query)
            chosen, groups = [], []
            for kind in ("movie", "show"):
                all_rows = [r for r in rows if r["title"]["kind"] == kind]
                words = query.get("q", [""])[0].lower().split()
                found = [r for r in all_rows if all(w in r["title"]["title"].lower() for w in words)]
                size = int(query.get(kind + "_size", ["10"])[0])
                start = (int(query.get(kind + "_page", ["1"])[0]) - 1) * size
                chosen.extend(found[start:start + size])
                groups.append({"kind":kind,"bucket":"moving","overall":len(all_rows),"matched":len(found)})
            order = [r["id"] for r in chosen]
            focus = query.get("focus", [""])[0]
            chosen.extend(r for r in rows if r["id"] == focus and focus not in order)
            return route.fulfill(json={"requests": chosen, "people": [],
                "window":{"counts":groups,"order":order,"episodes":[]}})
        if key in ("requester", "people", "activity/queue"):
            pending[key] = route
            return
        if key.startswith("metadata/titles/show/"):
            titles.append(key)
            return route.fulfill(json={"seasons": []})
        answers = {"whoami": {"kind": "owner"}, "workspace": {"user": {}, "libraries": [], "integrations": []},
                   "requests": {"requests": rows, "people": []}, "requests/intents": {"items": [], "total": 0}}
        route.fulfill(json=answers.get(key, {}))
    page.route("**/api/v1/**", route_api)
    page.goto(base + "/requests#id=r-101", wait_until="domcontentloaded")
    expect(page.get_by_role("searchbox", name="Filter requests")).to_be_visible()
    drawer = page.get_by_role("dialog")
    expect(drawer).to_contain_text("Harbor Film")
    page.wait_for_function("document.querySelectorAll('tr[data-id]').length > 5")
    assert set(pending) == {"activity/queue","requester"}, pending
    pending["requester"].fulfill(json={"people":[{"id":"u-7","name":"Test viewer","role":"member","requests":3}]})
    assert queue_batches == ["q-film"], queue_batches
    pending["activity/queue"].fulfill(json={"queue": [{"id": "q-film", "stage": "downloading",
        "release": "Harbor.2026.1080p", "progress": 50}]})
    expect(drawer).to_contain_text("Harbor.2026.1080p")
    assert "people" not in pending
    assert 0 < len(set(titles)) <= 10, titles
    page.keyboard.press("Escape")
    assert len(windows) == 1, windows
    shows = page.locator('[data-kind="show"][data-table]')
    expect(shows.get_by_text("Page 1 of 4")).to_be_visible()
    shows.get_by_role("button", name="Next page").click()
    expect(shows.get_by_text("Archive series 11", exact=True)).to_be_visible()
    expect(shows.get_by_text("Archive series 1", exact=True)).to_have_count(0)
    page.get_by_role("searchbox", name="Filter requests").fill("Archive series 30")
    expect(shows.get_by_text("Archive series 30", exact=True)).to_be_visible()
    assert windows[-1].get("show_page", ["1"]) == ["1"]
    with page.expect_request(lambda req: urlsplit(req.url).query == "view=people"):
        page.get_by_role("tab", name="People", exact=False).click()
    assert "people" in pending
    pending["people"].fulfill(json={"people": [], "roles": []})
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    assert not errors, errors
    page.close()


def own_requests(browser, base):
    """A request made in Singularr waits on Home beside Seerr's; one that ended with Seerr says so."""
    page = browser.new_page(viewport={"width": 1440, "height": 900})
    errors, asked, held = [], [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    own = {"id": 7, "kind": "movie", "tmdb_id": 605, "title": "Harbor Film", "year": 2024, "seasons": [], "episode_number": None,
           "is4k": False, "asked_at": "2026-12-30T10:00:00Z", "requested_by": "Test viewer"}
    seerr = {"id": "r-8", "at": "2026-12-29T10:00:00Z", "status": "pending", "by": {"id": "u-7", "name": "Another viewer"},
             "title": {"kind": "show", "id": "show-9", "title": "Archive series"}, "what": {"type": "seasons", "scope": "all"}}
    ended = {**seerr, "id": "r-5", "status": "declined", "withdrawn": True,
             "note": "It was still open in Seerr when Seerr was disconnected. It can be asked for again."}

    def route_api(route):
        url = urlsplit(route.request.url)
        key, query = url.path.removeprefix("/api/v1/"), parse_qs(url.query)
        if key == "requests/intents" and query.get("scope") == ["waiting"]:
            asked.append(query)
            return route.fulfill(json={"items": [own], "total": 1, "page": 1})
        if key == "requests" and "view" in query:
            return route.fulfill(json={"requests": [ended], "people": [],
                "window": {"counts": [{"kind": "show", "bucket": "ended", "overall": 1, "matched": 1}], "order": ["r-5"], "episodes": []}})
        if key == "integrations/seerr":
            held.append(route)
            return None
        answers = {"whoami": {"kind": "owner"}, "workspace": {"user": {}, "libraries": [], "integrations": [
            {"id": "seerr", "type": "seerr", "name": "Seerr", "access": "read", "actions": [], "state": "ok"}]}, "home": {"stats": [], "requests": ["r-8", "native-7"]},
                   "activity/queue": {"queue": []}, "requests": {"requests": [seerr], "people": []}, "calendar": {"items": []}, "requests/intents": {"items": [], "total": 0}}
        route.fulfill(json=answers.get(key, {}))
    page.route("**/api/v1/**", route_api)
    page.goto(base + "/?view=home", wait_until="domcontentloaded")
    waiting = page.locator("#waiting")
    expect(waiting).to_contain_text("Harbor Film")
    expect(waiting).to_contain_text("Archive series")
    # A request that waits in Seerr is decided there: through its place in Settings until its address is known.
    expect(waiting.get_by_role("button", name="Approve")).to_have_count(0)
    there = waiting.get_by_role("link", name="Decide in Seerr", exact=True)
    expect(there).to_have_attribute("href", "/settings#tab=integrations&open=seerr")
    assert len(held) == 1, held
    held[0].fulfill(json={"id": "seerr", "type": "seerr", "name": "Seerr", "address": "http://192.0.2.9:5055/"})
    expect(there).to_have_attribute("href", "http://192.0.2.9:5055/")
    expect(there).to_have_attribute("target", "_blank")
    expect(waiting.get_by_role("link", name="Decide", exact=True)).to_have_attribute("href", "/requests#id=native-7")
    assert asked, "Home did not ask for its own requests"
    if os.environ.get("SINGULARR_REVIEW_SCREENSHOTS"):
        page.screenshot(path=str(Path(os.environ["SINGULARR_REVIEW_SCREENSHOTS"]) / "home-own-request.png"))
    page.goto(base + "/requests#id=r-5", wait_until="domcontentloaded")
    drawer = page.get_by_role("dialog")
    expect(drawer).to_contain_text("Withdrawn")
    expect(drawer).to_contain_text("It can be asked for again.")
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in (390, 1440):
                check(browser, f"http://127.0.0.1:{server.server_port}", width)
                print(f"{width}px: inbox and drawer usable before secondary reads; only visible shows hydrated")
            own_requests(browser, f"http://127.0.0.1:{server.server_port}")
            print("own requests wait on Home, and one that ended with Seerr says so")
            browser.close()
        server.shutdown()
