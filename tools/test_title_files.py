"""Check files-first title navigation and formatting with multiple file copies."""
import os
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    record = {
        "kind": "movie", "id": "movie-42", "title": "Last Crossing", "year": 2026,
        "status": "Released", "language": "en", "countries": ["JP", "US"],
        "watch": [{"name": "Disney+", "logo": "/disney.png"}, {"name": "Apple TV+"}],
        "collection": {"id": "collection-9", "name": "Crossing Collection"}, "links": {"tmdb": "https://www.themoviedb.org/movie/42", "watch": "https://www.themoviedb.org/movie/42/watch?locale=US"},
        "dates": {"theatrical": "2026-10-16", "digital": "2026-12-01"},
        "studios": [{"name": "Studio West"}], "budget": 82000000, "revenue": 102369567,
        "library": {"state": "available", "library": "Cinema", "profile": "Archive", "monitored": True,
                    "editions": [{"key": "regular", "label": "Theatrical", "default": True, "files": [
                        {"fileName": "Last.Crossing.2026.1080p.mkv", "size": 5001000000, "resolution": 1080,
                         "codec": "H.264", "audio": "AAC", "group": "Test", "cutoffMet": True}]},
                        {"key": "long", "label": "Extended", "files": [
                            {"fileName": "Last.Crossing.Extended.2160p.mkv", "size": 9000000000,
                             "resolution": 2160, "codec": "HEVC", "audio": "AC3", "cutoffMet": False}]}]},
    }
    def api(route):
        key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        payload = {"metadata/titles/movie/42": record,
                   "whoami": {"kind": "owner", "name": "Owner", "grants": []},
                   "workspace": {"name": "Workspace", "user": {}, "libraries": [], "integrations": [], "server": {}}}
        route.fulfill(json=payload.get(key, {}))
    page.route("**/api/v1/**", api)
    page.goto(f"{base}/title?id=movie-42")
    expect(page.locator("#secnav a").nth(0)).to_have_text("Files")
    expect(page.locator("#secnav a").nth(1)).to_have_text("Asset details")
    providers = page.get_by_role("region", name="Currently streaming on")
    expect(providers.get_by_role("link", name="Watch options")).to_have_attribute("href", "https://www.themoviedb.org/movie/42/watch?locale=US")
    expect(providers.get_by_text("Disney+")).to_be_visible()
    expect(providers.get_by_text("Apple TV+")).to_be_visible()
    assert providers.evaluate("el => el.parentElement.matches('.media-facts') && el.previousElementSibling.tagName === 'DL'")
    expect(page.get_by_role("link", name="Crossing Collection View")).to_have_count(1)
    files = page.locator("#files .mq-file-row")
    expect(files).to_have_count(2)
    for row in files.all():
        assert row.bounding_box()["height"] <= 95
    expect(page.locator(".mq-asset-record")).to_contain_text("$102,369,567.00")
    expect(page.locator(".mq-asset-record")).to_contain_text("Japan")
    expect(page.locator(".mq-asset-record img[alt=Digital]")).to_be_visible()
    files.nth(1).get_by_role("button", name="File details for Last.Crossing.Extended.2160p.mkv").press("Enter")
    drawer = page.get_by_role("dialog")
    expect(drawer).to_contain_text("Last.Crossing.Extended.2160p.mkv")
    expect(drawer).to_contain_text("Can be upgraded")
    expect(drawer.get_by_role("button", name="Search Last.Crossing.Extended.2160p.mkv")).to_be_visible()
    page.keyboard.press("Escape")
    expect(drawer).to_have_count(0)
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    record["dates"] = {"release": "2026-10-16", "digital": "2026-12-01"}
    page.reload()
    expect(page.locator(".mq-release-date img[alt=Digital]")).to_be_visible()
    expect(page.locator(".mq-release-date img[alt=Theatrical]")).to_have_count(0)
    record["dates"] = {"release": "2026-10-16"}
    page.reload()
    expect(page.locator(".media-fact").filter(has_text="Release date")).to_contain_text("2026")
    expect(page.locator(".mq-release-date img")).to_have_count(0)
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
                    print(f"{width}px files-first title record passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
