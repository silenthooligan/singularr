"""Exercise native Plex library membership and episode requests in the packaged UI."""
import json
import os
from collections import Counter
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles, QuietServer, give_an_act


SECTIONS = [
    {"id": "plex-a", "kind": "movie", "name": "Cinema"},
    {"id": "plex-b", "kind": "movie", "name": "Restorations"},
    {"id": "plex-tv", "kind": "show", "name": "Television"},
]
MOVIE = "Night Ferry"
SHOW = "Ferry Diaries"
COLUMNS = ["id", "title", "library", "nativeLibraries", "state", "monitored", "files", "episodes", "have", "genres", "poster"]

def browse_reply(query, columns, rows):
    """Implement the paged fixture independently of the table's client-side operations."""
    params = {key: values[0] for key, values in parse_qs(query).items()}
    records = [dict(zip(columns, row)) for row in rows]
    scope = [r for r in records if not params.get("library") or params["library"] in
             [r.get("library"), *(r.get("nativeLibraries") or [])]]
    sources = {fact["source"] for r in scope for fact in r.get("ratingSources", [])}
    missing = [r for r in scope if r.get("files") == 0 and not r.get("nativeLibraries")]
    matches = missing if params.get("view") == "missing" else scope
    matches = [r for r in matches if params.get("q", "").casefold() in r["title"].casefold()]
    genres = Counter(genre for r in matches for genre in r.get("genres", []))
    filters = json.loads(params.get("filters", "{}"))
    if "genre" in filters:
        matches = [r for r in matches if set(filters["genre"]).intersection(r["genres"])]
    if params.get("sort") == "rt":
        def score(r):
            return next((f["score"] for f in r.get("ratingSources", []) if f["source"] == "rtCritics"), None)
        rated = sorted((r for r in matches if score(r) is not None), key=score, reverse=params.get("dir") == "desc")
        matches = rated + [r for r in matches if score(r) is None]
    elif params.get("dir") == "desc":
        matches = list(reversed(matches))
    size, page = int(params["size"]), int(params["page"])
    result = {"ready": True, "columns": columns, "words": {}, "sources": sorted(sources),
              "total": len(matches), "libraryTotal": len(scope), "libraryBytes": 0,
              "views": {"all": len(scope), "missing": len(missing)}, "facets": {"genre": dict(genres)},
              "rows": [[r[c] for c in columns] for r in matches[(page-1)*size:page*size]]}
    if params.get("select") == "ids":
        result["ids"] = [r.get("selectionId") or r["id"] for r in matches]
        result["rows"] = []
    return result


def api(route):
    reply_to_catalog(route, partial_season=False)


def reply_to_catalog(route, partial_season):
    url = urlsplit(route.request.url)
    key = url.path.removeprefix("/api/v1/")
    if key.startswith("library/posters/"):
        payload = (Path(__file__).resolve().parents[1] / "server/tests/fixtures/native_poster.png").read_bytes()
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
        "library/movies/browse": lambda: browse_reply(url.query, COLUMNS, [
            ["movie-42", MOVIE, "plex-a", ["plex-a", "plex-b"], "inPlex", None, None, None, None, [], "/api/v1/library/posters/movie/42"],
            ["movie-43", "Another Film", "plex-a", ["plex-a"], "inPlex", None, None, None, None, [], None],
        ]),
        "library/shows/browse": lambda: browse_reply(url.query, COLUMNS, [
            ["show-42", SHOW, "plex-tv", ["plex-tv"], "inPlex", None, None, None, None, [], "/api/v1/library/posters/show/42"],
        ]),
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
    if partial_season:
        episodes = [{"number": 1, "title": "Harbour", "state": "available"},
                    {"number": 2, "title": "Crossing", "state": "missing"}]
        replies["metadata/titles/show/42"]["seasons"] = [
            {"number": 1, "total": 2, "have": 1, "inLibrary": [1], "episodes": episodes}
        ]
        replies["metadata/shows/42/seasons/1"]["episodes"] = episodes
    reply = replies.get(key, {})
    route.fulfill(status=200 if key in replies else 404, json=reply() if callable(reply) else reply)


def check_paged_browse(browser, base):
    page = browser.new_page(reduced_motion="reduce")
    requests, held, errors = [], [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    columns = ["id", "title", "genres", "files", "ratingSources", "selectionId"]
    # The off-page match carries the only genre and rating source of their kind.
    rows = [[f"movie-{n}", f"The Film {n}", ["Drama"], 1, [], f"local-movie-{800+n}"] for n in range(1, 61)]
    rows[24][0] = rows[0][0]  # Independent catalog records can share a TMDB detail link.
    rows[-2] = [None, "The Film 59", ["Drama"], 1, [], "local-movie-859"]
    rows[-1] = ["movie-60", "Wharf Lights", ["Maritime"], 0, [{"source": "imdb", "score": 8.1, "scale": 10}], "local-movie-860"]
    failures = {"try again"}

    def routes(route):
        url = urlsplit(route.request.url)
        requests.append(url)
        if url.path != "/api/v1/library/movies/browse":
            return api(route)
        query = parse_qs(url.query)
        if len([u for u in requests if u.path == url.path]) == 1:
            held.append(route)
            return
        if query.get("q", [""])[0] in failures:
            failures.clear()
            return route.fulfill(status=503, json={})
        return route.fulfill(json=browse_reply(url.query, columns, rows))

    page.route("**/api/v1/**", routes)
    give_an_act(page)
    with page.expect_request(lambda r: "/library/movies/browse?" in r.url):
        page.goto(base + "/movies", wait_until="domcontentloaded")
    library = page.locator("#lib")
    search = library.get_by_role("searchbox", name="Search")
    cards = library.locator("[data-grid] a.mq-card")
    expect(search).to_be_enabled()
    expect(library.get_by_text("Loading movies…")).to_be_visible()
    library.get_by_role("button", name="Filter", exact=True).click()
    expect(library.locator("[data-panel]")).to_be_visible()
    library.get_by_role("button", name="Filter", exact=True).click()
    search.focus()
    held.pop().fulfill(json={"ready": False})
    expect(library.get_by_text("Preparing the movie index…")).to_be_visible()
    # One list (#279): the 60 matches come in the first block of 100; the one without a TMDB ID is no link.
    linked = [r[-1] for r in rows if r[0] is not None]
    expect(cards).to_have_count(len(linked))
    expect(search).to_be_focused()
    assert cards.evaluate_all("(nodes) => nodes.map(n => n.dataset.id)") == linked
    expect(library.locator('[data-view="missing"] .mq-tab-count')).to_have_text("1")
    expect(library.locator('[data-sortsel] option[value="imdb"]')).to_have_count(1)
    expect(library.locator('[data-sortsel] option[value="rt"]')).to_have_count(0)

    search.fill("Wharf")
    expect(cards).to_have_count(1)
    expect(cards.first).to_have_attribute("data-id", "local-movie-860")
    expect(library.locator("[data-count]")).to_have_text("1 of 60")
    search.fill("")
    expect(cards).to_have_count(len(linked))
    library.locator("[data-filters]").click()
    maritime = library.locator('[data-opt="genre"][data-v="Maritime"]')
    expect(maritime.locator("..").locator("small")).to_have_text("1")
    maritime.check()
    expect(cards).to_have_count(1)
    expect(cards.first).to_have_attribute("data-id", "local-movie-860")
    maritime.uncheck()
    expect(cards).to_have_count(len(linked))
    maritime.press("Escape")
    expect(library.locator("[data-filters]")).to_be_focused()
    library.locator('[data-view="missing"]').click()
    expect(cards).to_have_count(1)
    expect(cards.first).to_have_attribute("data-id", "local-movie-860")
    library.locator('[data-view="all"]').click()
    expect(cards).to_have_count(len(linked))

    library.get_by_role("button", name="Table", exact=True).click()
    table_rows = library.locator("tbody tr[data-i]")
    expect(library.get_by_role("button", name="Next page")).to_have_count(0)
    table_rows.first.locator("[data-sel]").check()
    second = library.locator('tr[data-id="local-movie-825"]')
    expect(second.locator("[data-sel]")).not_to_be_checked()
    expect(second.locator("a.mq-cell-name")).to_have_attribute("href", "/title?id=movie-1")
    second.locator("[data-sel]").check()
    bulk = library.locator("div[data-bulk]")
    expect(bulk).to_contain_text("2 selected")
    expect(table_rows.first.locator("[data-sel]")).to_be_checked()
    expect(library.locator("[data-all]")).to_have_attribute("aria-label", "Select all 60 matches")
    with page.expect_request(lambda r: "select=ids" in r.url):
        bulk.get_by_role("button", name="Select all 60 matches").click()
    expect(bulk).to_contain_text("60 selected")
    expect(second.locator("[data-sel]")).to_be_checked()
    expect(library.locator("[data-all]")).to_be_checked()
    local = library.locator('tr[data-id="local-movie-859"]')
    expect(local.locator("[data-sel]")).to_be_checked()
    expect(local.locator("a.mq-cell-name, a[href='#']")).to_have_count(0)
    expect(local).not_to_have_attribute("data-href", "#")
    library.get_by_role("button", name="Posters", exact=True).click()
    local_card = library.locator('.mq-card[data-id="local-movie-859"]')
    expect(local_card).not_to_have_attribute("href", "#")
    assert local_card.get_attribute("href") is None
    local_card.focus()
    page.keyboard.press("x")
    expect(bulk).to_contain_text("59 selected")
    page.keyboard.press("x")
    expect(bulk).to_contain_text("60 selected")
    library.get_by_role("button", name="Table", exact=True).click()
    bulk.get_by_role("button", name="Clear", exact=True).click()
    expect(bulk).to_be_hidden()
    table_rows.first.locator("[data-sel]").check()
    search.fill("Wharf")
    expect(table_rows).to_have_count(1)
    expect(bulk).to_be_hidden()

    search.fill("try again")
    library.get_by_role("button", name="Retry", exact=True).click()
    expect(library.get_by_text("No results", exact=True)).to_be_visible()
    library.locator("[data-clear]").first.click()
    expect(table_rows).to_have_count(len(rows))
    library.locator('[data-sort="title"]').click()
    expect(table_rows.first).to_have_attribute("data-id", "local-movie-860")
    library.locator('[data-sort="title"]').click()
    expect(table_rows.first).to_have_attribute("data-id", "local-movie-801")
    library.get_by_role("button", name="Posters", exact=True).click()
    cards.nth(22).focus()
    page.keyboard.press("ArrowDown")
    expect(cards.nth(23)).to_be_focused()
    page.keyboard.press("Enter")
    page.wait_for_url("**/title?id=movie-24")
    assert all(u.path not in {"/api/v1/library/movies", "/api/v1/discover"} for u in requests)
    # Blocks of 100 from the first: 60 matches never ask for a second block; the selection asks for one row beside its IDs.
    browse = [parse_qs(u.query) for u in requests if u.path == "/api/v1/library/movies/browse"]
    assert all(q["page"] == ["1"] and q["size"] == (["1"] if "select" in q else ["100"]) for q in browse), browse
    assert not errors, errors
    page.close()


def check_sample_movies(browser, base):
    page = browser.new_page()
    requests = []
    page.on("request", lambda request: requests.append(urlsplit(request.url).path))
    page.route("**/api/v1/**", lambda route: route.fulfill(status=404, json={}))
    page.route("**/data/workspace.json", lambda route: route.fulfill(json={"name": "Sample", "libraries": [], "integrations": []}))
    page.route("**/data/library-movies.json", lambda route: route.fulfill(json={
        "columns": ["id", "title"], "rows": [["movie-100", "Sample Harbour"], ["movie-200", "Sample Orbit"]]}))
    page.goto(base + "/movies")
    expect(page.locator("body")).to_have_attribute("data-source", "sample")
    library = page.locator("#lib")
    library.get_by_role("searchbox").fill("Harbour")
    card = library.locator("[data-grid] a.mq-card")
    expect(card).to_have_count(1)
    expect(card).to_have_attribute("data-id", "movie-100")
    assert "/data/library-movies.json" in requests and "/api/v1/library/movies/browse" not in requests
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
    expect(row).to_contain_text("In the library")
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
    expect(row).to_contain_text("In the library")
    expect(row.locator('[data-k="episodes"]')).to_have_text("Unknown")
    expect(library).not_to_contain_text(MOVIE)
    page.goto(f"{base}/search?q=Ferry")
    for kind in ("movie", "show"):
        decoded_art(page.locator(f'.sr-section[data-kind="{kind}"]'), kind)
    for kind, title in (("movie", MOVIE), ("show", SHOW)):
        page.goto(f"{base}/title?id={kind}-42")
        expect(page.get_by_role("heading", name=title)).to_be_visible()
        hero = page.locator(".mq-hero")
        expect(hero).to_contain_text("In the library")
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
            if width >= 1280:
                link = page.locator("#rq-review")
                # On a one-episode season the explicit choice still matters.
                dialog.locator("[data-pick=first]").press("Enter")
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
                expect(page.locator("#rq-handoff-note")).to_contain_text("Season 1")
                dialog.locator("[data-pick=none]").press("Enter")
                expect(link).to_be_hidden()
                dialog.locator("[data-season]").press("Space")
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
                dialog.locator('[data-ep="1"]').press("Space")
                expect(link).to_be_hidden()
                dialog.locator('[data-ep="1"]').press("Space")
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42/season/1#episode-1")
                page.keyboard.press("Escape")
                expect(dialog).to_have_count(0)
                page.evaluate("""() => MQ.request.open({
                    tmdb: 42, kind: 'show', title: 'Harbour', seasons: [
                        {number: 0, episodes: [{number: 1}]},
                        {number: 1, episodes: [{number: 1}, {number: 2}]},
                        {number: 2, episodes: [{number: 1, state: 'unaired'}]}
                    ]
                }, {wholeSeasons: [1], preset: {1: [1]}})""")
                # Even a whole-season hint cannot turn a subset into the season.
                expect(dialog).to_be_visible()
                expect(link).to_be_hidden()
                dialog.locator("[data-pick=missing]").press("Enter")
                expect(link).to_be_hidden()
                dialog.locator("[data-pick=all]").press("Enter")
                expect(link).to_be_hidden()
                dialog.locator("[data-pick=first]").press("Enter")
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
                # The request site takes 4K where the request rules allow it, and the note says so.
                dialog.get_by_text("4K", exact=True).click()
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?format=4k")
                expect(page.locator("#rq-handoff-note")).to_contain_text("must allow 4K")
                dialog.get_by_text("HD", exact=True).click()
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
                dialog.locator("[data-s='2'] [data-season]").press("Space")
                expect(link).to_be_hidden()
                dialog.locator("[data-pick=none]").press("Enter")
                dialog.locator("[data-s='0'] [data-expand]").press("Enter")
                dialog.locator("[data-s='0'] [data-ep='1']").press("Space")
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42/season/0#episode-1")
                # A whole season selected from the title table includes held rows.
                page.route("**/api/v1/metadata/**", lambda route: reply_to_catalog(route, partial_season=True))
                page.reload()
                band.get_by_text("Browse seasons and episodes", exact=False).first.click()
                expect(band).to_contain_text("Crossing")
                band.locator("[data-reqseason]").click()
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
                expect(dialog.locator('[data-ep="1"]')).not_to_be_checked()
                expect(dialog.locator('[data-ep="2"]')).to_be_checked()
                page.keyboard.press("Escape")
                expect(dialog).to_have_count(0)
                band.locator("[data-season]").press("Space")
                band.locator("[data-reqsel]").click()
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
                expect(dialog.locator('[data-ep="1"]')).not_to_be_checked()
                expect(dialog.locator('[data-ep="2"]')).to_be_checked()
                # A season picked in 4K can contain episodes already held in HD.
                dialog.get_by_text("4K", exact=True).click()
                dialog.locator("[data-pick=first]").press("Enter")
                expect(dialog.locator('[data-ep="1"]')).to_be_checked()
                dialog.get_by_text("HD", exact=True).click()
                expect(link).to_be_hidden()
                season = dialog.locator("[data-s='1'] [data-season]")
                season.press("Space")
                expect(season).to_be_focused()
                expect(dialog.locator('[data-ep="1"]')).not_to_be_checked()
                expect(dialog.locator('[data-ep="2"]')).to_be_checked()
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
                season.press("Space")
                expect(dialog.locator('[data-ep="2"]')).not_to_be_checked()
                expect(link).to_be_hidden()
                # The same number of checked episodes can still mean a different set.
                dialog.get_by_text("4K", exact=True).click()
                dialog.locator('[data-ep="1"]').press("Space")
                dialog.get_by_text("HD", exact=True).click()
                expect(link).to_be_hidden()
                expect(season).to_have_js_property("indeterminate", True)
                season.press("Space")
                expect(dialog.locator('[data-ep="1"]')).not_to_be_checked()
                expect(dialog.locator('[data-ep="2"]')).to_be_checked()
                expect(link).to_have_attribute("href", "https://requests.example.test/show/42?season=1")
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                check_sample_movies(browser, f"http://127.0.0.1:{server.server_port}")
                check_paged_browse(browser, f"http://127.0.0.1:{server.server_port}")
                for width in (390, 1440):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px native movie and show artwork, search, sections, and episode details passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
