"""Check publisher identities and rating details in the packaged web client."""
import hashlib
import os
import re
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles
from test_native_catalog_ui import browse_reply

SCORES = [
    ("rtCritics", 0, 100), ("rtAudience", 83, 100), ("imdb", 7.4, 10),
    ("tmdb", 8.1, 10), ("metacritic", 72, 100), ("trakt", 7.5, 10), ("tvdb", 9.2, 10),
]


# Hash of each unmodified Seerr 18a90b4 viewBox and inner SVG from src/assets.
def check_publisher_art(web):
    expected = {
        "rt-rotten": "14809c68699bb28a5741a020719436ce798ce2cc8c23d377438eca271edc9922",
        "rt-fresh": "a0a0a5def2b1ce611295d1ce64881dce010f28cf1306f5192891f597e8d06f61",
        "rt-hot": "1503d8aa1ed8766dad550ddadce9525f5be4bd235a33ea2a3ff839af8a5c7321",
        "rt-stale": "b1208b0f713750c1fda1bdf798cbc87595b0715bccc8d2113c25069c880f5b12",
        "imdb": "a9157fa8aef62e59c7bc9431acda269eaaa614ad3394a3db674e404e4355fce9",
        "tmdb": "2fca13bdd4216de6e1a9f5c512e7a54e124a2f794ecb7168334c480f94effcdf",
        "trakt": "028ba1ec3af8b4c44c30ad8b1d0c448e9b59eb2f7b55902e1ec618e5fcddbfd0",
        "tvdb": "9a896eba60b7d8b6307eea423148ee863db680fc538793557f9adb49f2ee358d",
    }
    sprite = (web / "brand" / "publisher-marks.svg").read_text(encoding="utf-8")
    variants = re.findall(r'<symbol id="([^"]+)" viewBox="([^"]+)">(.*?)</symbol>', sprite, re.S)
    assert {key: hashlib.sha256((view + "\n" + body).encode()).hexdigest()
            for key, view, body in variants} == expected


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 860}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))

    tables_populated = True

    def api(route):
        url = urlsplit(route.request.url)
        key = url.path.removeprefix("/api/v1/")
        if key.startswith("metadata/titles/"):
            kind, number = key.split("/")[-2:]
            publisher = "https://www.themoviedb.org/" + ("tv" if kind == "show" else "movie") + "/" + number
            strip_scores = {"rtCritics": 42 if kind == "movie" else 60, "rtAudience": 78 if kind == "movie" else 0, "imdb": 6.1, "tmdb": 6.4}
            facts = [{"source": source, "score": strip_scores.get(source, score), "scale": scale, "votes": 15, "via": "plex",
                      "observedAt": "2026-02-03T05:00:00Z",
                      **({"url": publisher} if source == "tmdb" else {})}
                     for source, score, scale in SCORES] if number == "20" else []
            return route.fulfill(json={"kind": kind, "id": kind + "-" + number,
                                       "title": "Signal Coast", "year": 2025, "ratingSources": facts})
        if key in ("library/movies/browse", "library/shows"):
            kind = "show" if key.endswith("shows") else "movie"
            scores = [{"source": source, "score": score, "scale": scale} for source, score, scale in SCORES]
            columns = ["id", "title", "ratingSources"]
            rows = [[kind + "-20", "Signal Coast", scores if tables_populated else []], [kind + "-21", "Unrated Coast", []]]
            return route.fulfill(json=browse_reply(url.query, columns, rows) if kind == "movie" else {"columns": columns, "rows": rows})
        replies = {"whoami": {"kind": "owner"}, "workspace": {"name": "Workspace", "integrations": [], "libraries": []},
                   "discover": {"rows": []}}
        return route.fulfill(status=200 if key in replies else 404, json=replies.get(key, {}))

    page.route("**/api/v1/**", api)
    for kind in ("movie", "show"):
        page.goto(f"{base}/title?id={kind}-20")
        strip = page.locator(".mq-asset-record > .mq-asset-ratings .mq-ratings--header")
        expect(page.locator(".mq-hero .mq-ratings")).to_have_count(0)
        expect(strip).to_be_visible()
        expected_values = ["42%", "78%", "6.1", "64%"] if kind == "movie" else ["60%", "0%", "6.1", "64%"]
        expected_marks = ["rt-rotten", "rt-hot", "imdb", "tmdb"] if kind == "movie" else ["rt-fresh", "rt-stale", "imdb", "tmdb"]
        assert strip.locator("b").all_text_contents() == expected_values
        marks = strip.locator("use")
        expect(marks).to_have_count(4)
        assert [e.get_attribute("href").split("#")[-1] for e in marks.all()] == expected_marks
        for mark in marks.all():
            assert "?v=seerr-18a90b4#" in mark.get_attribute("href")
            page.wait_for_function("el => el.getBBox().width > 0", arg=mark.element_handle())
        tops = strip.locator(".mq-rating").evaluate_all("nodes => nodes.map(n => n.getBoundingClientRect().top)")
        assert max(tops) - min(tops) < 2, tops
        height, left, right, gaps = strip.evaluate("""el => {
            const row = el.getBoundingClientRect(), scores = Array.from(el.children, c => c.getBoundingClientRect());
            const left = scores[0].left - row.left, right = row.right - scores.at(-1).right;
            const gaps = scores.slice(1).map((b, i) => b.left - scores[i].right);
            return [row.height, left, right, gaps];
        }""")
        assert 42 <= height <= 49 and min(left, right) >= -1 and abs(left - right) < 2, (height, left, right, gaps)
        assert all(3 <= gap <= 21 for gap in gaps), gaps
        link = strip.get_by_role("link")
        expect(link).to_have_count(1)
        expect(link).to_have_accessible_name("TMDB 6.4/10, 15 votes, Via Plex, Recorded 3 Feb 2026")
        link.focus()
        expect(link).to_be_focused()
        disclosure = page.locator("details").filter(has=page.locator("summary", has_text="Rating sources"))
        expect(disclosure).to_have_count(1)
        assert disclosure.get_attribute("open") is None
        disclosure.locator("summary").click()
        details = disclosure.locator(".mq-ratings--details")
        expect(details.locator(".mq-rating")).to_have_count(len(SCORES))
        expect(details).to_contain_text("Rotten Tomatoes critics")
        expect(details).to_contain_text("Rotten Tomatoes audience")
        expect(details).to_contain_text("6.4/10")
        expect(details).to_contain_text("15 votes")
        expect(details).to_contain_text("Via Plex")
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        if directory := os.environ.get("SINGULARR_REVIEW_SHOTS"):
            destination = Path(directory)
            destination.mkdir(parents=True, exist_ok=True)
            strip.screenshot(path=str(destination / f"{kind}-rating-strip-{width}.png"))
    assert page.evaluate("""() => {
        const box = document.createElement('div');
        box.innerHTML = String(MQ.ratings({ratingSources:[
            {source:'rtCritics',score:42,scale:100,classification:'certifiedFresh'},
            {source:'rtAudience',score:90,scale:100,classification:'spilled'}]}));
        return [...box.querySelectorAll('use')].map(u => u.getAttribute('href').split('#')[1]);
    }""") == ["rt-fresh", "rt-stale"]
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
    expect(page.locator(".mq-ratings--details, .mq-ratings--header")).to_have_count(0)
    assert not errors, errors
    page.close()


def check_native_viewer(browser, base, width, rendered):
    face = Path(__file__).resolve().parents[1] / "app" / "src" / "face"
    css = (face / "tokens.css").read_text(encoding="utf-8") + (face / "requests.css").read_text(encoding="utf-8")
    page = browser.new_page(viewport={"width": width, "height": 860}, java_script_enabled=False)
    page.route("**/assets/requests.css*", lambda r: r.fulfill(content_type="text/css", body=css))
    page.route("**/viewer-title-publishers", lambda r: r.fulfill(content_type="text/html", body=rendered.read_text(encoding="utf-8")))
    page.route("https://image.tmdb.org/**", lambda route: route.abort())
    page.goto(base + "/viewer-title-publishers")
    strip = page.locator(".media-facts > .rq-ratings--strip:first-child")
    expect(page.locator(".rq-detail-hero .rq-ratings--strip")).to_have_count(0)
    expect(strip).to_be_visible()
    assert strip.locator("b").all_text_contents() == ["0%", "87%", "6.1", "81%"]
    marks = strip.locator("use")
    assert [m.get_attribute("href").split("#")[-1] for m in marks.all()] == ["rt-rotten", "rt-stale", "imdb", "tmdb"]
    for mark in marks.all():
        box = mark.bounding_box()
        assert box and box["width"] > 0
    expect(strip.get_by_role("link")).to_have_count(1)
    disclosure = page.locator("details.rq-rating-sources")
    assert disclosure.get_attribute("open") is None
    disclosure.locator("summary").focus()
    page.keyboard.press("Enter")
    expect(disclosure.locator("li")).to_have_count(5)
    assert strip.evaluate("""row => {
        const r = row.getBoundingClientRect(), boxes = Array.from(row.children, item => item.getBoundingClientRect());
        return document.documentElement.scrollWidth <= innerWidth && boxes.every(b =>
            Math.abs(b.top - boxes[0].top) < 2 && b.left >= r.left - 1 && b.right <= r.right + 1);
    }""")
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    check_publisher_art(web)
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (320, 390, 768, 1440):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    if rendered := os.environ.get("SINGULARR_REVIEW_HTML"):
                        check_native_viewer(browser, f"http://127.0.0.1:{server.server_port}", width,
                                            Path(rendered) / "viewer-title-publishers.html")
                    print(f"{width}px movie and show ratings, table defaults, saved choices and unrated titles passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
