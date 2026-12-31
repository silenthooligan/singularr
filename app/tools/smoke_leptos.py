"""The Leptos interface in a browser, for the image's smoke check (tools/smoke.sh with
SMOKE_LEPTOS=1 and SMOKE_BROWSER_IMAGE): /shell hydrates under its policy, and three pages of the
web client draw beside it as before, under theirs. Headless Chromium from the fleet's
playwright-runner image, in the app container's network:

  docker run --rm -i --network container:<app> -e SMOKE_TOKEN=<edge token> --entrypoint python \
    <playwright-runner image> - <base> < tools/smoke_leptos.py

The pages are asked as the owner, with the headers the edge sends (the run's own edge token).
Prints a line per check, `ok    ...` or `FAIL  ...`, and exits 1 when one failed.
"""
import os
import sys

from playwright.sync_api import TimeoutError as Timeout
from playwright.sync_api import sync_playwright

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:3000"
HEADERS = {
    "x-edge-token": os.environ.get("SMOKE_TOKEN", ""),
    "x-auth-request-email": os.environ.get("SMOKE_OWNER", "owner@example.com"),
}
# Three pages of the web client: each draws its frame from its own scripts.
STATIC = ["/movies", "/activity", "/settings"]
# Every rule of the policy a page breaks, as the browser reports it.
WATCH = """window.__violations = [];
document.addEventListener('securitypolicyviolation', e => {
  window.__violations.push(e.effectiveDirective + ' ' + (e.blockedURI || 'inline'));
});"""

failed = False


def say(ok, what):
    global failed
    print(("ok    " if ok else "FAIL  ") + "leptos smoke, " + what, flush=True)
    failed = failed or not ok


def visit(browser, path):
    context = browser.new_context(extra_http_headers=HEADERS)
    page = context.new_page()
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    files = []
    page.on("response", lambda response: files.append(response))
    page.add_init_script(WATCH)
    response = page.goto(BASE + path, wait_until="load")
    return context, page, response, errors, files


def appears(page, selector):
    try:
        page.wait_for_selector(selector, timeout=20000)
        return True
    except Timeout:
        return False


with sync_playwright() as pw:
    browser = pw.chromium.launch()

    # The Leptos page: its nonce and WebAssembly in its policy, its WebAssembly loaded, and the
    # page taken over by the browser (the shell marks itself data-hydrated="true").
    context, page, response, errors, files = visit(browser, "/shell")
    policy = response.headers.get("content-security-policy", "")
    say(response.status == 200, f"/shell answers {response.status}")
    say(
        "'nonce-" in policy and "'wasm-unsafe-eval'" in policy,
        "/shell's policy carries its nonce and allows its WebAssembly",
    )
    say(appears(page, '[data-hydrated="true"]'), "/shell hydrates in the browser")
    wasm = [f for f in files if f.url.endswith(".wasm")]
    say(
        any(f.status == 200 and f.headers.get("content-type") == "application/wasm" for f in wasm),
        "/shell loads its WebAssembly: " + ", ".join(f"{f.url} {f.status}" for f in wasm),
    )
    violations = page.evaluate("window.__violations")
    say(not violations, f"/shell breaks no rule of its policy {violations or ''}".strip())
    say(not errors, f"/shell throws no error {errors or ''}".strip())
    context.close()

    # The web client's pages beside it: their policy as before (no nonce, no WebAssembly), their
    # frame drawn by their scripts, and no script refused.
    for path in STATIC:
        context, page, response, errors, _ = visit(browser, path)
        policy = response.headers.get("content-security-policy", "")
        say(
            response.status == 200
            and "script-src 'self';" in policy
            and "'nonce-" not in policy
            and "wasm-unsafe-eval" not in policy,
            f"{path} keeps the web client's policy",
        )
        say(appears(page, "main.mq-page"), f"{path} draws its page")
        refused = [v for v in page.evaluate("window.__violations") if v.startswith("script-src")]
        say(not refused, f"{path} has no script refused {refused or ''}".strip())
        say(not errors, f"{path} throws no error {errors or ''}".strip())
        context.close()

    browser.close()

sys.exit(1 if failed else 0)
