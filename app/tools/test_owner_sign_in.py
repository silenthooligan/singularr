"""Exercise the owner's sign-in page, the account page and sign-out in the shell, against recorded answers.

The web client is served from web/ and every /api/v1 call is answered here: nothing reaches a server. Each write
must carry the CSRF cookie's value in X-CSRF-Token. With SINGULARR_REVIEW_SHOTS set, screenshots go there.
"""
import json
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles, QuietServer

CSRF = "c" * 64
NEW_CSRF = "d" * 64
KEY = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP"
CODES = [f"{a}{a}{a}{a}{a}-{b}{b}{b}{b}{b}" for a, b in zip("ABCDEFGHJK", "MNPQRSTVWX")]


def shoot(page, name, width):
    if directory := os.environ.get("SINGULARR_REVIEW_SHOTS"):
        Path(directory).mkdir(parents=True, exist_ok=True)
        page.screenshot(path=str(Path(directory) / f"{name}-{width}.png"), full_page=True)


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce")
    page.set_default_timeout(8000)
    errors, writes = [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    state = {"signed": False, "view": {}, "reply": {}}

    def api(route):
        req = route.request
        key = urlsplit(req.url).path.removeprefix("/api/v1/")
        if req.method != "GET":
            body = json.loads(req.post_data) if req.post_data else None
            writes.append((req.method, key, body, req.headers.get("x-csrf-token")))
            status, reply, cookies = state["reply"].get(key, (200, {}, None))
            headers = {"set-cookie": cookies} if cookies else {}
            return route.fulfill(status=status, json=reply, headers=headers)
        if key == "signin":
            if state["view"] is None:
                return route.fulfill(status=404, json={"code": "singularr.not_found"})
            return route.fulfill(json=state["view"], headers={"set-cookie": f"singularr_csrf={CSRF}; Path=/"})
        if key == "whoami":
            if not state["signed"]:
                return route.fulfill(status=401, json={"code": "singularr.unauthorized"})
            return route.fulfill(json={"kind": "owner", "name": "owner@example.com", "grants": [{"area": "all"}]})
        replies = {
            "workspace": {"name": "Workspace", "libraries": [], "counts": {}, "integrations": []},
            "account": {"email": "owner@example.com", "passwordChangedAt": "2026-12-01T12:00:00Z",
                        "secondFactor": False, "recoveryCodes": 0},
            "account/sessions": [
                {"id": 1, "browser": "Firefox on Linux", "address": "192.0.2.20", "startedAt": "2026-12-01T12:00:00Z",
                 "seenAt": "2026-12-14T12:00:00Z", "endsAt": "2026-12-31T12:00:00Z", "current": True},
                {"id": 2, "browser": "Safari on iPhone", "address": "198.51.100.4", "startedAt": "2026-12-02T09:00:00Z",
                 "seenAt": "2026-12-13T21:00:00Z", "endsAt": "2027-01-01T09:00:00Z", "current": False},
            ],
            "setup": {"step": "complete"},
        }
        return route.fulfill(status=200 if key in replies else 404, json=replies.get(key, {}))

    def layout():
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "the page scrolls sideways"

    def last_write():
        method, key, body, csrf = writes[-1]
        assert csrf, f"{method} {key} carried no CSRF token"
        return method, key, body, csrf

    page.route("**/api/v1/**", api)

    # A page without a session goes to the sign-in, and comes back after.
    state["view"] = {"password": True, "proxy": False, "account": False, "setup": True}
    page.goto(base + "/movies?sort=year")
    page.wait_for_url(re.compile(r"/signin\?next=%2Fmovies%3Fsort%3Dyear$"))

    # The first owner: the setup code, an email and a password.
    expect(page.get_by_role("heading", name="Create owner account")).to_be_visible()
    layout()
    shoot(page, "signin-setup", width)
    state["reply"]["signin/setup"] = (401, {"code": "singularr.sign_in_refused", "detail": "Wrong setup code."}, None)
    page.get_by_label("Setup code").fill("k7qp-2m9x-aaaa-bbbb")
    page.get_by_label("Email").fill("owner@example.com")
    page.get_by_label("Password").fill("test password one")
    page.get_by_role("button", name="Create account").click()
    expect(page.get_by_role("alert")).to_have_text("Wrong setup code.")
    expect(page.get_by_label("Setup code")).to_have_value("")
    method, key, body, csrf = last_write()
    assert (method, key, csrf) == ("POST", "signin/setup", CSRF), writes[-1]
    assert body == {"code": "k7qp-2m9x-aaaa-bbbb", "email": "owner@example.com", "password": "test password one"}
    shoot(page, "signin-setup-refused", width)
    state["reply"]["signin/setup"] = (200, {"signedIn": True}, None)
    page.get_by_label("Setup code").fill("K7QP-2M9X-AAAA-BBBB")
    page.get_by_role("button", name="Create account").click()
    page.wait_for_url(re.compile(r"/setup$"), wait_until="commit")

    # The returning owner: the sign-in read says nothing of two-factor authentication, so the code field is always
    # there and optional. One answer for any wrong part, a wait, then in.
    state["view"] = {"password": True, "proxy": False, "account": True, "setup": False}
    page.goto(base + "/signin?next=/title%3Fid%3Dmovie-3")
    expect(page.get_by_role("heading", name="Sign in")).to_be_visible()
    expect(page.get_by_label("Code")).to_be_visible()
    assert page.get_by_label("Code").get_attribute("required") is None, "the code field is required"
    layout()
    shoot(page, "signin", width)
    state["reply"]["signin"] = (401, {"code": "singularr.sign_in_refused", "detail": "Wrong email, password or code."}, None)
    page.get_by_label("Email").fill("owner@example.com")
    page.get_by_label("Password").fill("test password wrong")
    page.get_by_label("Code").fill("123456")
    page.get_by_role("button", name="Sign in").click()
    expect(page.get_by_role("alert")).to_have_text("Wrong email, password or code.")
    expect(page.get_by_label("Password")).to_have_value("")
    assert last_write()[2] == {"email": "owner@example.com", "password": "test password wrong", "code": "123456"}
    # Without a code: none is sent, and the answer is the same.
    page.get_by_label("Code").fill("")
    page.get_by_label("Password").fill("test password wrong")
    with page.expect_request(lambda r: r.method == "POST" and urlsplit(r.url).path == "/api/v1/signin"):
        page.get_by_role("button", name="Sign in").click()
    expect(page.get_by_role("alert")).to_have_text("Wrong email, password or code.")
    assert last_write()[2] == {"email": "owner@example.com", "password": "test password wrong"}
    state["reply"]["signin"] = (429, {"code": "singularr.busy", "detail": "Try again in 4 s."}, None)
    page.get_by_label("Password").fill("test password one")
    page.get_by_role("button", name="Sign in").click()
    expect(page.get_by_role("alert")).to_have_text("Try again in 4 s.")
    shoot(page, "signin-busy", width)
    state["reply"]["signin"] = (200, {"signedIn": True}, f"singularr_csrf={NEW_CSRF}; Path=/")
    page.get_by_label("Password").fill("test password one")
    page.get_by_role("button", name="Sign in").click()
    page.wait_for_url(re.compile(r"/title\?id=movie-3$"), wait_until="commit")

    # The next address stays inside the workspace.
    for outside in ("//example.com/x", "https://example.com/", "/\\example.com"):
        page.goto(base + "/signin?next=" + outside)
        page.get_by_label("Email").fill("owner@example.com")
        page.get_by_label("Password").fill("test password one")
        page.get_by_label("Code").fill("654321")
        page.get_by_role("button", name="Sign in").click()
        page.wait_for_url(re.compile(r"^" + re.escape(base) + r"/$"), wait_until="commit")

    # The reset with the code of the command line.
    page.goto(base + "/signin")
    page.get_by_role("button", name="Reset password").click()
    expect(page.get_by_role("heading", name="Reset password")).to_be_visible()
    layout()
    shoot(page, "signin-reset", width)
    state["reply"]["signin/reset"] = (200, {"signedIn": True}, None)
    page.get_by_label("Reset code").fill("AAAA-BBBB-CCCC-DDDD")
    page.get_by_label("New password").fill("test password two")
    page.get_by_role("button", name="Reset password").click()
    page.wait_for_url(re.compile(r"^" + re.escape(base) + r"/$"), wait_until="commit")
    assert last_write()[:3] == ("POST", "signin/reset", {"code": "AAAA-BBBB-CCCC-DDDD", "password": "test password two"})

    # Password sign-in off: the page says so and leads on.
    state["view"] = None
    page.goto(base + "/signin")
    expect(page.get_by_text("Password sign-in off")).to_be_visible()

    # Signed in: the account page.
    state["signed"] = True
    state["view"] = {"password": True, "proxy": False, "account": True, "setup": False}
    page.goto(base + "/account")
    expect(page.get_by_role("heading", name="Account", exact=True)).to_be_visible()
    expect(page.get_by_text("Safari on iPhone")).to_be_visible()
    expect(page.get_by_text("This browser")).to_be_visible()
    layout()
    shoot(page, "account", width)
    page.get_by_role("button", name="End session").click()
    expect(page.get_by_text("Safari on iPhone")).to_have_count(0)
    assert last_write()[:2] == ("DELETE", "account/sessions/2"), writes[-1]

    # Two-factor authentication: the key once, a code, then the recovery codes once.
    state["reply"]["account/second-factor"] = (200, {"key": KEY, "link": f"otpauth://totp/Singularr:owner%40example.com?secret={KEY}&issuer=Singularr"}, None)
    panel = page.locator(".mq-panel").filter(has=page.get_by_role("heading", name="Two-factor authentication"))
    panel.get_by_label("Password").fill("test password one")
    panel.get_by_role("button", name="Turn on").click()
    expect(panel.get_by_label("Key", exact=True)).to_contain_text("JBSW Y3DP")
    expect(panel.get_by_role("link", name="Open in authenticator app")).to_have_attribute("href", re.compile(r"^otpauth://totp/"))
    shoot(page, "account-two-factor", width)
    state["reply"]["account/second-factor/confirm"] = (200, {"recoveryCodes": CODES}, None)
    panel.get_by_label("Code").fill("123456")
    panel.get_by_role("button", name="Turn on").click()
    expect(panel.get_by_role("listitem")).to_have_count(10)
    expect(panel).to_contain_text(CODES[0])
    expect(panel.locator(".mq-panel-head .mq-badge")).to_have_text("On")
    assert last_write()[:3] == ("POST", "account/second-factor/confirm", {"code": "123456"})
    layout()
    shoot(page, "account-recovery-codes", width)

    # A password change; the menu's sign-out ends the session on the server.
    state["reply"]["account/password"] = (200, {"sessionsEnded": 1}, None)
    form = page.locator("form[data-form=password]")
    form.get_by_label("Current password").fill("test password one")
    form.get_by_label("New password").fill("test password two")
    with page.expect_navigation():
        form.get_by_role("button", name="Change password").click()
        expect(page.get_by_text("Password changed, 1 other session ended")).to_be_visible()
    assert last_write()[:3] == ("PUT", "account/password", {"current": "test password one", "password": "test password two"})
    expect(page.get_by_role("heading", name="Account", exact=True)).to_be_visible()
    page.wait_for_function("MQ.passwordSession === true")
    # The shell draws its header again once the workspace answers: open the menu after that.
    page.wait_for_load_state("networkidle")
    menu = page.get_by_role("menu").get_by_text("Sign out")
    page.locator("#mq-me").click()
    if not menu.is_visible():
        page.wait_for_timeout(500)
        if not menu.is_visible():
            page.locator("#mq-me").click()
    expect(menu).to_be_visible()
    state["reply"]["signout"] = (200, {"signedIn": False}, f"singularr_csrf=; Path=/; Max-Age=0")
    state["signed"] = False
    page.get_by_role("menu").get_by_text("Sign out").click()
    page.wait_for_url(re.compile(r"/signin$"))
    assert last_write()[:2] == ("POST", "signout"), writes[-1]

    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (390, 1440, 1600):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px sign-in, account and sign-out passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
