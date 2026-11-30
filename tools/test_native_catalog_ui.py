"""Exercise native Plex library membership and episode requests in the packaged UI."""
import os
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles


SECTIONS = [
    {"id": "plex-a", "kind": "movie", "name": "Cinema"},
    {"id": "plex-b", "kind": "movie", "name": "Restorations"},
    {"id": "plex-tv", "kind": "show", "name": "Television"},
]
MOVIE = "Night Ferry"
SHOW = "Ferry Diaries"
COLUMNS = ["id", "title", "library", "nativeLibraries", "state", "monitored", "files", "episodes", "have", "genres", "poster"]


def api(route):
    key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
    if key.startswith("library/posters/"):
        payload = (Path(__file__).resolve().parents[1] / "app/tests/fixtures/native_poster.png").read_bytes()
        route.fulfill(status=200, content_type="image/png", body=payload)
        return
    replies = {
        "whoami": {"kind": "owner"},
        "workspace": {"name": "Workspace", "integrations": [], "libraries": SECTIONS, "portal": {"url": "https://requests.example.test"}},
        "discover": {"rows": []},
        "search": {"query": "Ferry", "library": [
            {"id": f"{kind}-42", "kind": kind, "title": title, "state": "inPlex",
             "poster": f"/api/v1/library/posters/{kind}/42"}
            for kind, title in (("movie", MOVIE), ("show", SHOW))
        ], "titles": [], "people": [], "collections": [], "albums": [], "artists": []},
        "library/movies": {"columns": COLUMNS, "rows": [
            ["movie-42", MOVIE, "plex-a", ["plex-a", "plex-b"], "inPlex", None, None, None, None, [], "/api/v1/library/posters/movie/42"],
            ["movie-43", "Another Film", "plex-a", ["plex-a"], "inPlex", None, None, None, None, [], None],
        ]},
        "library/shows": {"columns": COLUMNS, "rows": [
            ["show-42", SHOW, "plex-tv", ["plex-tv"], "inPlex", None, None, None, None, [], "/api/v1/library/posters/show/42"],
        ]},
        "metadata/shows/42/seasons/1": {"show": "show-42", "number": 1, "episodes": [{"number": 1, "title": "Harbour", "state": "unverified"}]},
    }
    for kind, title, sections in [("movie", MOVIE, SECTIONS[:2]), ("show", SHOW, SECTIONS[2:])]:
        holdings = [
            {"library_id": s["id"], "library": s["name"], "edition": "Restored" if s["id"] == "plex-b" else None}
            for s in sections
        ]
        replies[f"metadata/titles/{kind}/42"] = {
            "kind": kind, "id": f"{kind}-42", "tmdb": 42, "title": title,
            "poster": f"/api/v1/library/posters/{kind}/42",
            "library": {"state": "inPlex", "library": sections[0]["name"], "monitored": None,
                        "nativeHoldings": holdings, "plex": {"url": "https://app.plex.tv/desktop/"}},
            "seasons": [{"number": 1, "total": 1}] if kind == "show" else [],
        }
    route.fulfill(status=200 if key in replies else 404, json=replies.get(key, {}))


def check_first_paint(browser, base):
    page = browser.new_page()
    held = []
    requests = []
    ids = [f"movie-{n}" for n in range(1, 29)]
    names = [f"The Film {n}" for n in range(1, 29)]
    names[21:24] = ["The Fílm 22", "“A Film 23", "Film 024"]
    totals = len(ids)
    preview_rows = [[key, name, 2026, None] for key, name in zip(ids[:24], names[:24])]

    def routes(route):
        url = urlsplit(route.request.url)
        requests.append(url.path)
        if url.path == "/api/v1/library/movies":
            if url.query == "posters=true&firstPage=true":
                route.fulfill(json={"columns": ["id","title","year","poster"], "rows": preview_rows, "total": totals})
            else:
                held.append(route)
        else:
            api(route)

    page.route("**/api/v1/**", routes)
    page.goto(base + "/movies", wait_until="domcontentloaded")
    preview = page.locator("[data-movie-preview] .mq-card")
    expect(preview).to_have_count(24)
    expect(page.get_by_text("28 movies", exact=True)).to_be_visible()
    assert preview.evaluate_all("(nodes) => nodes.map(n => n.dataset.id)") == ids[:24]
    preview.nth(22).focus()
    assert held, "full library not requested"
    full = [[ids[n], names[n], 2026, n+1] for n in reversed(range(totals))]
    held.pop().fulfill(json={"columns": ["id", "title", "year", "titleRank"], "rows": full})
    cards = page.locator("#lib [data-grid] .mq-card")
    expect(cards.nth(22)).to_be_focused()
    assert cards.evaluate_all("(nodes) => nodes.slice(0,24).map(n => n.dataset.id)") == ids[:24]
    page.keyboard.press("ArrowDown")
    expect(cards.nth(23)).to_be_focused()
    page.keyboard.press("Enter")
    page.wait_for_url("**/title?id=movie-24")
    assert "/api/v1/discover" not in requests
    page.close()


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/api/v1/**", api)
    page.goto(f"{base}/movies?library=plex-b")
    library = page.locator("#lib")
    expect(page.get_by_role("heading", name="Restorations")).to_be_visible()
    expect(library).to_contain_text(MOVIE)
    expect(library).not_to_contain_text("Another Film")
    expect(library).not_to_contain_text(SHOW)
    expect(library).not_to_contain_text("Unmonitored")
    def decoded_art(container, kind):
        image = container.locator(f'img[src^="/api/v1/library/posters/{kind}/42?size="]:visible').first
        expect(image).to_be_visible()
        assert image.evaluate("img => img.decode().then(() => img.naturalWidth)") == 1

    library.get_by_role("button", name="Posters", exact=True).click()
    decoded_art(library, "movie")
    expect(library.locator('tbody tr')).to_have_count(0)
    library.locator('[data-grid]').hover()
    page.keyboard.press("ArrowDown")
    expect(library.locator('[data-grid] a.mq-card').first).to_be_focused()
    page.keyboard.press("Enter")
    expect(page.get_by_role("heading", name=MOVIE)).to_be_visible()
    page.go_back()
    expect(library.locator('[data-grid] a.mq-card').first).to_be_visible()
    library.get_by_role("button", name="Table", exact=True).click()
    expect(library.locator('[data-grid] a')).to_have_count(0)
    decoded_art(library, "movie")
    row = library.locator("tbody tr").filter(has_text=MOVIE)
    expect(row).to_contain_text("In Plex")
    expect(row).to_contain_text("Cinema, Restorations")
    expect(row).not_to_contain_text("No file")
    if width > 600:
        sort = library.locator("th").filter(has=page.locator('[data-sort="title"]'))
        sort.get_by_role("button").click()
        expect(sort).to_have_attribute("aria-sort", "descending")
    page.goto(f"{base}/shows")
    expect(library).to_contain_text(SHOW)
    library.get_by_role("button", name="Posters", exact=True).click()
    decoded_art(library, "show")
    library.get_by_role("button", name="Table", exact=True).click()
    decoded_art(library, "show")
    row = library.locator("tbody tr").filter(has_text=SHOW)
    expect(row).to_contain_text("In Plex")
    expect(row.locator('[data-k="episodes"]')).to_have_text("Unknown")
    expect(library).not_to_contain_text(MOVIE)
    page.goto(f"{base}/search?q=Ferry")
    for kind in ("movie", "show"):
        decoded_art(page.locator(f'.sr-section[data-kind="{kind}"]'), kind)
    for kind, title in (("movie", MOVIE), ("show", SHOW)):
        page.goto(f"{base}/title?id={kind}-42")
        expect(page.get_by_role("heading", name=title)).to_be_visible()
        hero = page.locator(".mq-hero")
        expect(hero).to_contain_text("In Plex")
        decoded_art(hero, kind)
        expect(hero.get_by_role("link", name="Play on Plex")).to_have_attribute("href", "https://app.plex.tv/desktop/")
        expect(hero).not_to_contain_text("Unmonitored")
        band = page.locator('[data-sec="library"]')
        if kind == "movie":
            expect(band).to_contain_text("Cinema, Restorations (Restored)")
            expect(band).to_contain_text("File details")
            expect(hero.locator("[data-request]")).to_have_count(0)
        else:
            expect(band).to_contain_text("Television")
            expect(band).to_contain_text("Episode availability")
            expect(band.locator("[data-pickall], [data-title-search]")).to_have_count(0)
            expect(hero.get_by_role("button", name="Request more")).to_be_visible()
            band.get_by_text("Browse seasons and episodes", exact=False).first.click()
            episode = band.locator("tr[data-e]").filter(has_text="Harbour")
            expect(episode).to_contain_text("Unverified")
            episode.get_by_role("button", name="Harbour").click()
            expect(page.get_by_role("button", name="Request episode")).to_be_enabled()
            expect(page.get_by_text("Episode availability is unverified")).to_be_visible()
            page.get_by_role("button", name="Request episode").click()
            dialog = page.locator("#rq-body")
            expect(dialog).to_contain_text("Episode availability unverified")
            expect(dialog.locator('[data-ep="1"]')).to_be_checked()
            expect(dialog.locator('[data-ep="1"]')).to_be_enabled()
            expect(dialog.locator('[data-pick="missing"]')).to_have_count(0)
            expect(page.locator("#rq-review")).to_have_attribute("href", "https://requests.example.test/show/42/season/1#episode-1")
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                check_first_paint(browser, f"http://127.0.0.1:{server.server_port}")
                for width in (390, 1440):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px native movie and show artwork, search, sections, and episode details passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
