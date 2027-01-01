"""Exercise the live API key dialog against a fixture HTTP API. Run
python tools/test_key_dialog.py after installing Playwright and its Chromium.
"""
from functools import partial
from pathlib import Path
from threading import Thread

from playwright.sync_api import expect, sync_playwright

# The checks' file server, whose backlog takes every script and stylesheet a page asks for at once.
from test_management_paths import QuietFiles, QuietServer


def check(browser):
    page = browser.new_page()
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.add_init_script("""Object.defineProperty(navigator, 'clipboard', {value: {
        writeText: async text => { window.copiedText = text; }
    }});""")
    page.add_init_script("""const realFetch = window.fetch;
        window.fetch = async (...args) => {
            const response = await realFetch(...args);
            if (args[0] === '/api/v1/keys' && args[1]?.method === 'POST' && response.status === 201) {
                await new Promise(resolve => { window.finishCreation = resolve; });
            }
            return response;
        };""")
    section = {"id": "api", "label": "API keys", "panels": ["keys"]}
    replies = {
        "whoami": {"owner": True}, "workspace": {"libraries": [], "name": "Test"},
        "settings": {"sections": [section]}, "keys/grants": {"areas": [{"area": "settings", "label": "Settings", "detail": "The settings", "integrations": []}]},
        "keys": {"items": []},
    }
    posts = []
    fake = "fixture-once"
    def api(route):
        path = route.request.url.split("/api/v1/")[1]
        if path == "keys" and route.request.method == "POST":
            posts.append(route.request.post_data_json)
            if len(posts) == 3:
                route.fulfill(status=200, content_type="text/html", body="<title>Sign in</title>")
                return
            if len(posts) == 4:
                route.abort("connectionreset")
                return
            if len(posts) == 1:
                route.fulfill(status=422, json={"detail": "Choose another name"})
                return
            name = posts[-1]["name"]
            replies["keys"]["items"] = [{"id": "fixture", "name": name, "prefix": "fix",
                                        "reads": True, "grants": []}]
            route.fulfill(status=201, json={"secret": fake})
        else:
            route.fulfill(json=replies.get(path, {}))

    page.route("**/api/v1/**", api)
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(Path(__file__).resolve().parents[1] / "web"))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            page.goto(f"http://127.0.0.1:{server.server_port}/settings.html#tab=api")
            opener = page.locator("[data-newkey]")
            opener.click()
            dialog = page.get_by_role("dialog")
            field = dialog.get_by_label("Name", exact=True)
            create = dialog.get_by_role("button", name="Create key")
            # Full control and All stand for every area: one on, the others wait.
            full = dialog.get_by_role("checkbox", name="Full control")
            every = dialog.get_by_role("checkbox", name="All Every area below")
            full.check()
            expect(every).to_be_disabled()
            expect(dialog.get_by_role("checkbox", name="Settings")).to_be_disabled()
            field.fill("First name")
            create.click()
            expect(dialog.get_by_role("alert")).to_have_text("Choose another name")
            expect(create).to_be_enabled()
            field.fill("Working key")
            create.click()
            page.wait_for_function("typeof window.finishCreation === 'function'")
            expect(create).to_be_disabled()
            page.keyboard.press("Escape")
            page.locator(".mq-scrim").dispatch_event("click")
            expect(dialog).to_be_visible()
            page.evaluate("window.finishCreation()")
            expect(dialog).to_have_accessible_name("API key created")
            expect(create).to_have_count(0)
            copy = dialog.get_by_role("button", name="Copy key")
            expect(copy).to_be_focused()
            copy.press("Enter")
            page.wait_for_function("window.copiedText === 'fixture-once'")
            done = dialog.get_by_role("button", name="Done")
            copy.press("Tab")
            expect(done).to_be_focused()
            done.press("Enter")
            expect(dialog).to_have_count(0)
            expect(page.get_by_text("Working key", exact=True)).to_be_visible()
            expect(opener).to_be_focused()
            assert posts == [{"name": name, "grants": [{"area": "full"}]} for name in ("First name", "Working key")]
            assert fake not in page.locator("body").inner_text()
            assert not page.evaluate("JSON.stringify(localStorage).includes('fixture-once')")
            for name in ("Missing receipt", "Lost connection"):
                opener.click()
                field.fill(name)
                create.click()
                expect(dialog).to_have_accessible_name("Check your API keys")
                expect(dialog.get_by_text("revoke it", exact=False)).to_be_visible()
                expect(dialog.get_by_role("button", name="View keys")).to_be_focused()
                page.keyboard.press("Enter")
                expect(dialog).to_have_count(0)
            assert len(posts) == 4
            assert not errors, errors
        finally:
            server.shutdown()
            page.close()


if __name__ == "__main__":
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        check(browser)
        browser.close()
    print("API key dialog: failure, retry, one-time copy, keyboard completion and refresh passed")
