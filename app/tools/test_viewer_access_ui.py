"""Exercise viewer admission through the owner Requests page on phone and desktop."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles, QuietServer


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 880}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    account = "9007199254740993"
    records = {}
    writes = []
    policy = dict(revision=1, singularrOnly=False, active=False, autoEnroll=False, server="plex",
                  machine="example-machine", connectionRevision=8, inherited=1)
    changes = []
    unconfirmed = True
    stale = True
    connected = {"plexAccountId": "41", "displayName": "River", "source": "seerr", "allowed": True}
    records["41"] = connected
    replies = {"whoami": {"kind": "owner", "name": "Owner"}, "workspace": {"mode": "observe", "libraries": [],
                   "integrations": [{"id": "seerr", "name": "Seerr", "type": "seerr", "state": "ok"}]},
               "requests/policies": {"revision": 1, "enabled": False, "policy": {"defaults": {}, "groups": [], "viewers": []}},
               "requests/watchlists": [],
               "settings": {"sections": [{"id": "portal", "label": "Request site", "groups": [{"id": "portal", "label": "Name and address", "help": "", "fields": [
                   {"key": "portal.name", "label": "Name", "type": "text", "value": "Singularr Requests", "source": "default",
                    "editable": True, "help": "", "scope": "instance"}]}]}]},
               "requests": {"requests": [], "people": []}, "people": {"people": []},
               "requests/intents": {"items": [], "page": 1, "total": 0, "per_page": 100}}

    def api(route):
        nonlocal unconfirmed, stale
        request = route.request
        path = urlsplit(request.url).path.removeprefix("/api/v1/")
        if path == "requests/viewers/policy":
            if request.method == "GET":
                return route.fulfill(json=policy)
            assert request.method == "PUT"
            data = request.post_data_json
            changes.append(data)
            if len(changes) == 1:
                return route.fulfill(status=409, json={"detail": "Review the server again."})
            assert data["revision"] == policy["revision"] and data["connectionRevision"] == 8
            policy.update(revision=policy["revision"]+1, active=data["autoEnroll"],
                          autoEnroll=data["autoEnroll"], singularrOnly=data["singularrOnly"])
            if policy["active"]:
                records["42"] = dict(plexAccountId="42", displayName="Pat", allowed=True, source="plex", autoApprove=False)
            else:
                records.pop("42", None)
            return route.fulfill(json=policy)
        if path == "requests/viewers":
            return route.fulfill(json=list(records.values()))
        if path.startswith("requests/viewers/"):
            ident = path.rsplit("/", 1)[1]
            data = request.post_data_json
            writes.append((request.method, ident, data["allowed"]))
            if data.get("onlyIfSynced"):
                assert ident == "41" and data == {"allowed": True, "onlyIfSynced": True}
                if stale:
                    stale = False
                    return route.fulfill(status=409, json={"detail": "Refresh viewers and review access again."})
                records[ident] = {**connected, "source": "native", "autoApprove": False}
                return route.fulfill(json=records[ident])
            if unconfirmed:
                unconfirmed = False
                return route.fulfill(json={"detail": "Unexpected response"})
            name = data.get("displayName") or records.get(ident, {}).get("displayName") or f"Plex account {ident}"
            records[ident] = {"plexAccountId": ident, "displayName": name, "allowed": data["allowed"], "source": "native"}
            return route.fulfill(json=records[ident])
        return route.fulfill(status=200 if path in replies else 404, json=replies.get(path, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/requests")
    wide = width >= 901
    if wide:
        # On a desktop the site and the people each have their one page.
        expect(page.get_by_role("tab", name="Viewer access")).to_have_count(0)
        page.goto(base + "/requests#tab=portal")
        routing = page.get_by_role("region", name="Request routing")
        expect(routing.locator('[data-mode="linked"]')).to_contain_text("Current")
        closed = page.get_by_text("Nobody can open the request site yet", exact=True)
        expect(closed).to_be_visible()
        copy = page.get_by_role("button", name="Copy link")
        expect(copy).to_have_count(0)
        address = "https://requests.example.test/"
        for bad in [base, address + "?token=fixture", address + "#fragment", address + "admin",
                    "https://owner:pass@example.org/", "http://requests.example.test/",
                    "https://[::ffff:127.0.0.1]/", "https://[::ffff:7f00:1]/", "https://[::ffff:0:0]/",
                    "https://localhost:8091/", "https://127.0.0.1/", "javascript:alert(1)"]:
            replies["workspace"]["portal"] = {"url": bad}
            page.reload()
            expect(closed).to_be_visible()
            expect(copy).to_have_count(0)
            expect(page.locator("[data-site] a")).to_have_count(0)
        replies["workspace"]["portal"] = {"url": address}
        page.reload()
        expect(page.locator("[data-site]").get_by_role("link", name="Open")).to_have_attribute("href", address)
        expect(closed).to_have_count(0)
        guide = page.get_by_role("region", name="Bring people in")
        # Nobody is brought in while Seerr takes the requests.
        expect(guide).to_have_count(0)
        page.evaluate("MQ.copy = value => window.copiedPortal = value")
        copy.press("Enter")
        assert page.evaluate("window.copiedPortal") == address and not writes
        # An old link to the page that held both leads to the people.
        page.goto(base + "/requests#tab=viewers")
        page.wait_for_url("**/requests#tab=members")
    else:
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
    page.reload()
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
    if width >= 901:
        river = page.get_by_role("row").filter(has_text="River")
        keep = river.get_by_role("button", name="Keep access without Seerr")
        expect(river.locator("[data-auto]")).to_have_count(0)
        keep.press("Enter")
        expect(prompt).to_contain_text("River (Plex account 41)")
        expect(prompt).to_contain_text("can still go to Seerr")
        page.keyboard.press("Escape")
        expect(prompt).to_have_count(0)
        assert len(writes) == 4
        keep.press("Enter")
        prompt.get_by_role("button", name="Keep access").press("Enter")
        expect(page.get_by_text("Refresh viewers and review access again.")).to_be_visible()
        expect(river).to_contain_text("Synced from Seerr")
        assert records["41"] == connected
        page.get_by_role("button", name="Refresh viewers").press("Enter")
        expect(keep).to_be_enabled()
        keep.press("Enter")
        prompt.get_by_role("button", name="Keep access").press("Enter")
        expect(river).to_contain_text("Managed by owner")
        expect(river).to_contain_text("Manual")
        expect(keep).to_have_count(0)
        expect(page.get_by_text("Seerr forwarding is unchanged.", exact=False)).to_be_visible()
        page.goto(base + "/requests#tab=portal")
        shared = routing.locator('[data-mode="shared"]')
        expect(routing.locator('[data-mode="linked"]')).to_have_attribute("aria-pressed", "true")
        shared.press("Enter")
        expect(prompt).to_contain_text("Everyone will sign in again")
        expect(prompt).to_contain_text("Plex machine example-machine")
        expect(prompt).to_contain_text("Seerr will no longer grant access")
        expect(prompt).to_contain_text("its notices reach the people who ask")
        page.keyboard.press("Escape")
        expect(prompt).to_have_count(0)
        assert not changes
        shared.press("Enter")
        prompt.get_by_role("button", name="Use Singularr").press("Enter")
        expect(routing).to_contain_text("Who takes new requests could not be read")
        page.get_by_role("button", name="Refresh viewers").press("Enter")
        shared.press("Enter")
        prompt.get_by_role("button", name="Use Singularr").press("Enter")
        expect(routing).to_contain_text("Plex checks the share at every sign-in")
        expect(shared).to_have_attribute("aria-pressed", "true")
        expect(shared).to_contain_text("Current")
        expect(guide.locator("ol li")).to_have_count(3)
        expect(guide).to_contain_text("Plex confirms them")
        assert changes == [dict(revision=1, connectionRevision=8, singularrOnly=True,
                                autoEnroll=True, machine="example-machine")] * 2
        if directory:
            page.evaluate("window.scrollTo(0, 0)")
            page.screenshot(path=str(Path(directory) / f"request-site-{width}.png"), full_page=True)
        page.goto(base + "/requests#tab=members")
        shared_row = page.get_by_role("row").filter(has_text="Pat")
        expect(shared_row).to_contain_text("Plex share")
        expect(shared_row.locator("[data-auto]")).to_have_count(0)
        expect(shared_row.get_by_role("button", name="Revoke access")).to_be_visible()
        if directory:
            page.evaluate("window.scrollTo(0, 0)")
            page.screenshot(path=str(Path(directory) / f"plex-enrollment-{width}.png"), full_page=True)
        page.goto(base + "/requests#tab=portal")
        routing.locator('[data-mode="manual"]').press("Enter")
        prompt.get_by_role("button", name="Use Singularr").press("Enter")
        expect(routing).to_contain_text("Allow that number under People")
        assert changes[-1]["singularrOnly"] and not changes[-1]["autoEnroll"]
        policy.update(machine=None)
        page.get_by_role("button", name="Refresh", exact=True).press("Enter")
        expect(shared).to_be_disabled()
        page.goto(base + "/requests#tab=members")
        expect(page.get_by_text("River", exact=True)).to_be_visible()
        expect(shared_row).to_have_count(0)
        page.get_by_label("Plex account ID", exact=True).fill("42")
        page.get_by_role("button", name="Block by ID").press("Enter")
        expect(prompt).to_contain_text("Block Plex account 42?")
        prompt.get_by_role("button", name="Block account").press("Enter")
        expect(page.get_by_role("row").filter(has_text="Plex account 42")).to_contain_text("Revoked")
        assert [w for w in writes if w[1] == "42"] == [("PUT", "42", False)]
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        assert writes[4:] == [("PUT", "41", True)] * 2 + [("PUT", "42", False)]
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (390, 1280, 1440):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px viewer access, revocation and saved state passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
