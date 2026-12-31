"""The bell and Home name removals the request site's passes hold, and the owner applies them there.

Serves web/ and answers every /api/v1/ call from a fixture. The workspace's bell and Home's list of
what needs attention hold one item of kind `removals`; its Remove control asks first, then sends
POST /api/v1/requests/removals with the item's holds as they came (the times to the microsecond),
and the page reloads without the item. Escape on the question sends nothing. A hold that changed
meanwhile is answered 409: the reason shows and the item stays. Screenshots of the open bell, of
the question, of the refusal and of Home go to SINGULARR_REVIEW_SHOTS when it is set.

    py tools/test_request_removals.py
"""
import json
import os
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles

HOLDS = [
    {"pass": "accounts", "count": 25, "since": "2026-12-07T10:00:00.123456Z",
     "set_since": "2026-12-07T10:20:00.654321Z"},
    {"pass": "requests", "count": 900, "since": "2026-12-07T10:05:00Z",
     "set_since": "2026-12-07T10:05:00Z"},
]
HELD = {
    "id": "removals-requests",
    "kind": "removals",
    "title": "Seerr",
    "detail": "25 accounts and 900 requests no longer listed",
    "tone": "warn",
    "since": "2026-12-07T10:00:00.123456Z",
    "holds": HOLDS,
}
CHANGED = "What is on hold changed since this page was read. Reload to see it."
REFUSED = {"type": "about:blank", "title": "Removals changed", "status": 409,
           "code": "singularr.conflict", "detail": CHANGED}


WEB = Path(__file__).resolve().parents[1] / "web"


def replies(held):
    home = json.loads((WEB / "data" / "home.json").read_text(encoding="utf-8"))
    home["attention"] = list(held)
    return {
        "whoami": {"kind": "owner", "name": "Owner"},
        "workspace": {"mode": "observe", "libraries": [], "integrations": [],
                      "counts": {"attention": len(held)}, "attention": list(held)},
        "home": home,
        "requests": {"requests": [], "people": []},
        "people": {"people": []},
        "requests/viewers": [],
        "requests/intents": {"items": [], "page": 1, "total": 0, "per_page": 100},
    }


def removals(route, sent, held, refuse):
    """The removals route: the call and its body kept; refused once if asked, else applied."""
    request = route.request
    sent.append((request.method, json.loads(request.post_data or "null")))
    if refuse:
        refuse.pop()
        return route.fulfill(status=409, json=REFUSED)
    held.clear()
    return route.fulfill(json={"requests": 900, "accounts": 25})


def check(browser, base, width, shots):
    page = browser.new_page(viewport={"width": width, "height": 880}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    sent = []
    held = [HELD]
    refuse = [True]

    def api(route):
        path = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if path == "requests/removals":
            return removals(route, sent, held, refuse)
        known = replies(held)
        return route.fulfill(status=200 if path in known else 404, json=known.get(path, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/requests")
    bell = page.locator("#mq-bell")
    expect(bell).to_have_attribute("aria-label", "Needs attention, 1")
    bell.click()
    item = page.get_by_role("link").filter(has_text="25 accounts and 900 requests no longer listed")
    expect(item).to_be_visible()
    expect(item).to_have_attribute("href", "/requests")
    remove = page.get_by_role("button", name="Remove", exact=True)
    expect(remove).to_be_visible()
    box, menu = remove.bounding_box(), page.locator(".mq-menu").first.bounding_box()
    assert box["x"] + box["width"] <= menu["x"] + menu["width"] + 1, "the control stays inside the bell"
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    if shots:
        page.screenshot(path=str(shots / f"removals-bell-{width}.png"))
    remove.click()
    question = page.get_by_role("dialog")
    expect(question).to_contain_text("Remove 25 accounts and 900 requests no longer listed?")
    expect(question).to_contain_text("Removed accounts lose portal access.")
    if shots:
        page.screenshot(path=str(shots / f"removals-question-{width}.png"))
    page.keyboard.press("Escape")
    expect(question).to_have_count(0)
    assert sent == [], "Escape sends nothing"
    # The hold changed meanwhile: the reason shows, nothing reloads, and the item stays.
    bell.click()
    page.get_by_role("button", name="Remove", exact=True).click()
    page.get_by_role("dialog").get_by_role("button", name="Remove", exact=True).click()
    expect(page.get_by_text(CHANGED)).to_be_visible()
    expect(bell).to_have_attribute("aria-label", "Needs attention, 1")
    if shots:
        page.screenshot(path=str(shots / f"removals-refused-{width}.png"))
    assert sent == [("POST", {"holds": HOLDS})], sent
    bell.click()
    page.get_by_role("button", name="Remove", exact=True).click()
    page.get_by_role("dialog").get_by_role("button", name="Remove", exact=True).click()
    expect(bell).to_have_attribute("aria-label", "Needs attention")
    assert sent == [("POST", {"holds": HOLDS})] * 2, sent
    bell.click()
    expect(page.get_by_text("Nothing needs attention")).to_be_visible()
    assert not errors, errors
    page.close()


def check_home(browser, base, width, shots):
    page = browser.new_page(viewport={"width": width, "height": 880}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    sent = []
    held = [HELD]

    def api(route):
        path = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if path == "requests/removals":
            return removals(route, sent, held, [])
        known = replies(held)
        return route.fulfill(status=200 if path in known else 404, json=known.get(path, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/")
    row = page.get_by_role("row").filter(has_text="25 accounts and 900 requests no longer listed")
    expect(row).to_be_visible()
    expect(row.get_by_role("link", name="Seerr")).to_have_attribute("href", "/requests")
    remove = row.get_by_role("button", name="Remove", exact=True)
    expect(remove).to_be_visible()
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    if shots:
        row.scroll_into_view_if_needed()
        page.screenshot(path=str(shots / f"removals-home-{width}.png"))
    remove.click()
    page.get_by_role("dialog").get_by_role("button", name="Remove", exact=True).click()
    expect(page.get_by_role("row").filter(has_text="no longer listed")).to_have_count(0)
    assert sent == [("POST", {"holds": HOLDS})], sent
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = WEB
    shots = Path(os.environ["SINGULARR_REVIEW_SHOTS"]) if os.environ.get("SINGULARR_REVIEW_SHOTS") else None
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (390, 1440, 1600):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width, shots)
                    print(f"{width}px removals on hold: named in the bell, asked, refused once with "
                          "its reason, then applied with the holds named", flush=True)
                    check_home(browser, f"http://127.0.0.1:{server.server_port}", width, shots)
                    print(f"{width}px removals on hold: named on Home, applied once", flush=True)
                browser.close()
        finally:
            server.shutdown()
