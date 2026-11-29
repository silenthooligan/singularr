"""Exercise multi-select, scored preview, retry and confirmation in the packaged Guides UI."""
from functools import partial
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from test_management_paths import QuietFiles


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 900})
    failures = []
    writes = []
    page.on("pageerror", lambda exc: failures.append(str(exc)))
    rows = [{"key": name.lower(), "name": name, "status": "available", "scores": {"default": 100},
             "groups": [], "profiles": 0, "specifications": 1} for name in ("AMZN", "ATVP", "NF")]
    head = {"canImport": True, "apps": [{"app": "radarr", "scoreSets": ["default"], "kinds": []}],
            "sources": [{"label": "TRaSH Guides", "revision": "abc123"}]}
    profile = {"id": "movies", "name": "Cinema", "target": {"kind": "movie"}}
    source = {"kind": "saved"}
    responses = {
        "whoami": {"kind": "owner"},
        "workspace": {"name": "Library", "libraries": [], "integrations": [], "server": {}},
        "profiles": {"source": source, "editable": True, "options": {}, "profiles": [profile]},
        "lists": {"source": source, "lists": []}, "guides": head,
        "guides/check": {}, "guides/items": {"revision": "abc123", "items": rows},
    }

    def api(route):
        path = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if path != "profiles/guide-import":
            route.fulfill(json=responses.get(path, {}))
            return
        request = route.request.post_data_json
        assert set(request["keys"]) == {"amzn", "atvp"}
        assert request["revision"] == "abc123"
        if request.get("apply"):
            assert request["policyVersion"] == 7
            assert request["profile"] == "movies"
            writes.append(request)
            # Verify that a conflict keeps the selection intact for another review.
            route.fulfill(status=409, json={"detail": "The policy changed. Preview again."})
            return
        route.fulfill(json={"version": 7, "changed": 2, "items": [
            {"name": row["name"], "points": 100, "changed": True} for row in rows[:2]]})

    page.route("**/api/v1/**", api)
    page.goto(base + "/rules#tab=guides&destination=movies")
    for name in ("AMZN", "ATVP"):
        page.get_by_role("row").filter(has_text=name).get_by_role("checkbox").check()
    add = page.get_by_role("button", name="Add selected")
    add.click()
    dialog = page.get_by_role("dialog")
    expect(dialog.get_by_role("combobox")).to_have_value("movies")
    expect(dialog.get_by_text("100 points")).to_have_count(2)
    dialog.get_by_role("button", name="Cancel").click()
    expect(page.locator("tbody input:checked")).to_have_count(2)
    add.click()
    dialog.get_by_role("button", name="Add 2 formats").click()
    expect(dialog).to_contain_text("The policy changed")
    dialog.get_by_role("button", name="Review again").click()
    expect(dialog.get_by_role("button", name="Add 2 formats")).to_be_enabled()
    assert len(writes) == 1 and not failures, failures
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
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
                    print(f"{width}px guide multi-selection, destination, preview and version conflict passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
