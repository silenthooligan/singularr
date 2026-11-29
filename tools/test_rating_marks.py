"""Check publisher identities and rating details in the packaged web client."""
import os
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles

SCORES = [
    ("rtCritics", 0, 100), ("rtAudience", 83, 100), ("imdb", 7.4, 10),
    ("tmdb", 8.1, 10), ("metacritic", 72, 100), ("trakt", 7.5, 10), ("tvdb", 9.2, 10),
]


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 860}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))

    tables_populated = True

    def api(route):
        key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if key.startswith("metadata/titles/"):
            kind, number = key.split("/")[-2:]
            publisher = "https://www.themoviedb.org/" + ("tv" if kind == "show" else "movie") + "/" + number
            facts = [{"source": source, "score": score, "scale": scale, "votes": 15,
                      "observedAt": "2026-02-03T05:00:00Z",
                      **({"url": publisher} if source == "tmdb" else {})}
                     for source, score, scale in SCORES] if number == "20" else []
            return route.fulfill(json={"kind": kind, "id": kind + "-" + number,
                                       "title": "Signal Coast", "year": 2025, "ratingSources": facts})
        if key in ("library/movies", "library/shows"):
            kind = "movie" if key.endswith("movies") else "show"
            scores = [{"source": source, "score": score, "scale": scale} for source, score, scale in SCORES]
            return route.fulfill(json={"columns": ["id", "title", "ratingSources"], "rows": [
                [kind + "-20", "Signal Coast", scores if tables_populated else []], [kind + "-21", "Unrated Coast", []],
            ]})
        replies = {"whoami": {"kind": "owner"}, "workspace": {"name": "Workspace", "integrations": [], "libraries": []},
                   "discover": {"rows": []}}
        return route.fulfill(status=200 if key in replies else 404, json=replies.get(key, {}))

    page.route("**/api/v1/**", api)
    for kind in ("movie", "show"):
        page.goto(f"{base}/title?id={kind}-20")
        hero = page.locator(".mq-hero .mq-ratings")
        details = page.locator(".mq-title-rating-details")
        expect(details.get_by_role("heading", name="Publisher ratings")).to_be_visible()
        for group in (hero, details):
            marks = group.locator("use")
            expect(marks).to_have_count(len(SCORES))
            assert [e.get_attribute("href").split("#")[-1] for e in marks.all()] == [s[0] for s in SCORES]
            for mark in marks.all():
                page.wait_for_function("el => el.getBBox().width > 0", arg=mark.element_handle())
            expect(group).to_contain_text("0%")
            expect(group).to_contain_text("83%")
            expect(group).to_contain_text("7.4/10")
            link = group.get_by_role("link")
            expect(link).to_have_count(1)
            label = "TMDB 8.1/10, 15 votes"
            expect(link).to_have_accessible_name(label + (", Recorded 3 Feb 2026" if group is details else ""))
            link.focus()
            expect(link).to_be_focused()
        expect(details).to_contain_text("Rotten Tomatoes critics")
        expect(details).to_contain_text("Rotten Tomatoes audience")
        expect(details).to_contain_text("15 votes")
        expect(details).to_contain_text("2026")
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        if directory := os.environ.get("SINGULARR_REVIEW_SHOTS"):
            destination = Path(directory)
            destination.mkdir(parents=True, exist_ok=True)
            page.locator(".mq-hero").screenshot(path=str(destination / f"{kind}-ratings-header-{width}.png"))
            details.evaluate("el => el.scrollIntoView({block: 'center'})")
            details.screenshot(path=str(destination / f"{kind}-ratings-details-{width}.png"))
    for path in ("movies", "shows"):
        page.goto(f"{base}/{path}")
        library = page.locator("#lib")
        library.get_by_role("button", name="Table", exact=True).click()
        critics = library.locator('[data-sort="rt"]')
        audience = library.locator('[data-sort="rtAudience"]')
        expect(critics).to_have_count(1)
        expect(audience).to_have_count(0)
        scored = library.locator("tbody tr").filter(has_text="Signal Coast")
        unrated = library.locator("tbody tr").filter(has_text="Unrated Coast")
        expect(scored.locator('[data-k="rt"]')).to_have_text("0%")
        expect(unrated.locator('[data-k="rt"]')).to_be_empty()
        if width <= 720:
            expect(scored.locator(".mq-row-rating")).to_have_text("RT critics 0%")
            expect(scored.locator(".mq-row-rating")).to_be_visible()
            expect(unrated.locator(".mq-row-rating")).to_have_count(0)
            continue
        library.get_by_role("button", name="Columns").click()
        menu = page.locator(".mq-menu")
        menu.get_by_text("RT critics", exact=True).click()
        menu.get_by_text("RT audience", exact=True).click()
        page.keyboard.press("Escape")
        page.reload()
        expect(critics).to_have_count(0)
        expect(audience).to_have_count(1)
        expect(scored.locator('[data-k="rtAudience"]')).to_have_text("83%")
    tables_populated = False
    page.goto(f"{base}/movies#mode=table")
    expect(page.locator("#lib tbody")).to_contain_text("Signal Coast")
    expect(page.locator('#lib [data-sort="rt"], #lib [data-sort="rtAudience"]')).to_have_count(0)
    page.goto(f"{base}/title?id=movie-21")
    expect(page.get_by_role("heading", name="Signal Coast")).to_be_visible()
    expect(page.locator(".mq-title-rating-details, .mq-hero .mq-ratings")).to_have_count(0)
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (390, 768, 1440):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px movie and show ratings, table defaults, saved choices and unrated titles passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
