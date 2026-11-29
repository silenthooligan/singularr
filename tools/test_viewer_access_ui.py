"""Exercise viewer admission through the owner Requests page on phone and desktop."""
import os
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 880}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    account = "9007199254740993"
    records = {}
    writes = []
    unconfirmed = True
    connected = {"plexAccountId": "41", "displayName": "River", "source": "seerr", "allowed": True}
    records["41"] = connected
    replies = {"whoami": {"kind": "owner", "name": "Owner"}, "workspace": {"mode": "observe"},
               "requests": {"requests": [], "people": []}, "people": {"people": []},
               "requests/intents": {"items": [], "page": 1, "total": 0, "per_page": 100}}

    def api(route):
        nonlocal unconfirmed
        request = route.request
        path = urlsplit(request.url).path.removeprefix("/api/v1/")
        if path == "requests/viewers":
            return route.fulfill(json=list(records.values()))
        if path.startswith("requests/viewers/"):
            ident = path.rsplit("/", 1)[1]
            data = request.post_data_json
            writes.append((request.method, ident, data["allowed"]))
            if unconfirmed:
                unconfirmed = False
                return route.fulfill(json={"detail": "Unexpected response"})
            name = data.get("displayName") or records.get(ident, {}).get("displayName") or f"Plex account {ident}"
            records[ident] = {"plexAccountId": ident, "displayName": name, "allowed": data["allowed"], "source": "native"}
            return route.fulfill(json=records[ident])
        return route.fulfill(status=200 if path in replies else 404, json=replies.get(path, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/requests")
    page.get_by_role("tab", name="Viewer access").press("Enter")
    expect(page.get_by_text("River", exact=True)).to_be_visible()
    page.get_by_label("Plex account ID", exact=True).fill(account)
    page.get_by_label("Display name (optional)", exact=True).fill("Morgan")
    allow = page.get_by_role("button", name="Allow viewer", exact=True)
    allow.press("Enter")
    expect(page.get_by_text("The response could not be confirmed. Refresh to check access.")).to_be_visible()
    expect(page.get_by_role("row").filter(has_text="Morgan")).to_have_count(0)
    expect(page.get_by_label("Plex account ID", exact=True)).to_have_value(account)
    allow.press("Enter")
    row = page.get_by_role("row").filter(has_text="Morgan")
    expect(row).to_contain_text(account)
    revoke = row.get_by_role("button", name="Revoke access")
    expect(revoke).to_be_visible()
    assert writes == [("PUT", account, True)] * 2
    revoke.press("Enter")
    prompt = page.get_by_role("dialog")
    expect(prompt).to_contain_text("Morgan")
    page.keyboard.press("Escape")
    expect(prompt).to_have_count(0)
    assert writes == [("PUT", account, True)] * 2
    revoke.press("Enter")
    prompt.get_by_role("button", name="Revoke access").press("Enter")
    expect(row.get_by_role("button", name="Allow access")).to_be_visible()
    assert writes[-1] == ("PUT", account, False)
    # A refreshed deep link must return to viewer access and preserve the decision.
    page.goto(base + "/requests#tab=viewers")
    expect(row.get_by_role("button", name="Allow access")).to_be_visible()
    row.get_by_role("button", name="Allow access").press("Enter")
    expect(revoke).to_be_visible()
    assert writes == [("PUT", account, allowed) for allowed in (True, True, False, True)]
    expect(row).to_contain_text("Managed by owner")
    expect(page.get_by_role("row").filter(has_text="River")).to_contain_text("Synced from Seerr")
    assert records["41"] == connected
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    if directory := os.environ.get("SINGULARR_REVIEW_SHOTS"):
        Path(directory).mkdir(parents=True, exist_ok=True)
        page.evaluate("window.scrollTo(0, 0)")
        page.screenshot(path=str(Path(directory) / f"viewer-access-{width}.png"), full_page=True)
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (390, 1440):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px viewer access, revocation and saved state passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
