"""Verify title search menus in Chromium. Every request uses a local fixture."""
import os
from pathlib import Path
from urllib.parse import urlparse

from playwright.sync_api import expect, sync_playwright

WEB = Path(__file__).resolve().parents[1] / "web"
INTEGRATIONS = [
    {"id": key, "name": key.title(), "type": kind, "actions": [{"id": "search", "access": access}]}
    for key, kind, access in [
        ("movies", "radarr", "act"), ("archive", "radarr", "act"),
        ("readonly", "radarr", "read"), ("shows", "sonarr", "act"),
    ]
]
MOVIE = {
    "id": "movie-10", "title": "Test Movie", "kind": "movie",
    "library": {"state": "available", "manager": "movies", "editions": [
        {"key": key, "label": key.title(), "files": [{"copyId": n, "manager": key, "fileName": f"{key}.mkv"}]}
        for n, key in enumerate(["movies", "archive", "readonly"], 1)
    ]},
}
MIXED_MOVIE = {
    **MOVIE, "id": "movie-11",
    "library": {**MOVIE["library"], "editions": [
        {"label": "Scanned", "files": [{"fileName": "scan.mkv", "manager": None, "copyId": None}]},
        MOVIE["library"]["editions"][1],
    ]},
}
SHOW = {
    "id": "show-20", "title": "Test Show", "kind": "show",
    "library": {"state": "partial", "manager": "shows"},
    "seasons": [{"number": 1, "name": "Season 1", "episodes": [{"number": 1, "state": "missing"}]},
                {"number": 2, "name": "Season 2", "episodes": [
                    {"number": 1, "state": "available", "file": {"manager": "shows", "fileName": "episode.mkv", "copyId": 21}},
                    *[{"number": n, "state": "missing"} for n in range(2, 53)],
                ]}],
}


def serve(route):
    url = urlparse(route.request.url)
    if url.hostname != "singularr.test":
        return route.abort()
    if url.path.startswith("/api/v1/"):
        endpoints = {
            "whoami": {"name": "Tester", "kind": "owner"},
            "workspace": {"name": "Test", "user": {"name": "Tester", "role": "owner"},
                          "libraries": [], "integrations": INTEGRATIONS, "server": {}},
            "metadata/titles/movie/10": MOVIE, "metadata/titles/movie/11": MIXED_MOVIE, "metadata/titles/show/20": SHOW,
        }
        return route.fulfill(json=endpoints.get(url.path.removeprefix("/api/v1/"), {}))
    path = WEB / url.path.lstrip("/")
    if path.is_file():
        return route.fulfill(path=str(path))
    return route.fulfill(status=404, body="")


def navigate(page, title):
    page.goto(f"http://singularr.test/title.html?id={title}")
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    page.evaluate("""() => { window.calls = [];
        MQ.releases.search = async (t, s) => { calls.push(['auto', s]); return true; };
        MQ.releases.open = (t, s) => calls.push(['manual', s]); }""")


def check(page, parent, level, expected, *, broad=False, modes=("automatic", "interactive")):
    for mode in modes:
        button = parent.locator(f"[data-title-search='{level}'][data-mode='{mode}']")
        expect(button).to_be_enabled()
        button.press("Enter")
        if broad and mode == "automatic":
            confirm = page.get_by_role("dialog", name="Start automatic search?")
            expect(confirm).to_be_visible()
            assert page.evaluate("calls.length") == 0
            confirm.get_by_role("button", name="Start search").press("Enter")
        arguments = expected.copy()
        if mode == "automatic" and "episode" in arguments:
            arguments["episodes"] = [arguments.pop("episode")]
        page.wait_for_function("calls.length === 1")
        assert page.evaluate("calls.pop()") == ["auto" if mode == "automatic" else "manual", arguments]


def file_drawer(page, filename):
    page.get_by_role("button", name=f"File details for {filename}").press("Enter")
    return page.get_by_role("dialog")


def run(page):
    navigate(page, "movie-11")
    expect(page.locator("[data-title-search=title][data-mode=automatic]")).to_have_attribute(
        "aria-description", "Movies searches for a first file using its quality profile.")
    scanned = file_drawer(page, "scan.mkv")
    for action in ("Automatic search", "Interactive search"):
        expect(scanned.get_by_role("button", name=action)).to_be_disabled()
    navigate(page, "movie-10")
    expect(page.locator("[data-title-search=title][data-mode=automatic]")).to_have_attribute(
        "aria-description", "Movies searches for an upgrade using its quality profile.")
    check(page, page, "title", {})
    check(page, file_drawer(page, "archive.mkv"), "file", {"copyId": 2})
    page.keyboard.press("Escape")
    readonly = file_drawer(page, "readonly.mkv")
    expect(readonly.get_by_role("button", name="Automatic search")).to_be_disabled()
    check(page, readonly, "file", {"copyId": 3}, modes=("interactive",))

    navigate(page, "show-20")
    check(page, page, "title", {}, broad=True, modes=("automatic",))
    page.locator("[data-title-search=title][data-mode=interactive]").press("Enter")
    page.get_by_role("menu", name="Choose a season").get_by_role("menuitem").last.press("Enter")
    assert page.evaluate("calls.pop()") == ["manual", {"season": 2}]
    inventory = page.locator(".mq-episode-inventory")
    if inventory.get_attribute("open") is None:
        inventory.locator("summary").press("Enter")
    season = page.locator('.mq-season[data-s="2"]')
    check(page, season, "season", {"season": 2}, broad=True)
    toggle = season.locator("[data-season-open]")
    if toggle.get_attribute("aria-expanded") != "true":
        toggle.press("Enter")
    available = season.locator('tr[data-e="1"]')
    missing = season.locator('tr[data-e="2"]')
    check(page, available, "episode", {"season": 2, "episode": 1, "copyId": 21})
    check(page, missing, "episode", {"season": 2, "episode": 2})
    available.locator("[data-episode-open]").press("Enter")
    check(page, page.get_by_role("dialog"), "episode", {"season": 2, "episode": 1, "copyId": 21})
    page.keyboard.press("Escape")
    available.get_by_role("checkbox").check()
    missing.get_by_role("checkbox").check()
    page.locator("[data-title-search=picked][data-mode=interactive]").press("Enter")
    page.get_by_role("menu", name="Choose an episode").get_by_role("menuitem").last.press("Enter")
    assert page.evaluate("calls.pop()") == ["manual", {"season": 2, "episode": 2}]
    page.locator("[data-pickall]").click()
    page.locator("[data-title-search=picked][data-mode=automatic]").press("Enter")
    confirm = page.get_by_role("dialog", name="Start automatic search?")
    expect(confirm).to_contain_text("selected episodes")
    confirm.get_by_role("button", name="Start search").press("Enter")
    page.wait_for_function("calls.length === 3")
    assert page.evaluate("calls") == [
        ["auto", {"season": 1, "episodes": [1]}],
        ["auto", {"season": 2, "episodes": list(range(2, 52))}],
        ["auto", {"season": 2, "episodes": [52]}],
    ]
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")


def check_episode_release_decisions(page):
    reason = "This search is for one episode. The release includes other episodes."
    common = {"indexerId": 7, "indexer": "Fixture", "quality": "WEBDL-1080p", "size": 2048,
              "protocol": "torrent", "season": 2, "indexerFlags": ["Internal"],
              "manager": {"accepted": True, "score": 5, "formats": [], "rejections": []}}
    def release(guid, code, label, explanation, pack):
        return {**common, "name": guid, "guid": guid, "fullSeason": pack, "episodes": [] if pack else [1],
                "singularr": {"accepted": not pack, "score": 8, "chips": [{"code": code, "label": label}],
                              "reasons": [explanation], "trace": []}}
    pack = release("Season bundle", "episode_bundle", "Includes other episodes", reason, True)
    exact = release("Single episode", "no_file", "No file held", "Episode match", False)
    grabs = []
    def result(route):
        return route.fulfill(json={"manager": {"name": "Sonarr", "canGrab": True}, "held": [],
                                   "releases": [pack, exact]})
    def grab(route):
        grabs.append(route.request.post_data_json["guid"])
        return route.fulfill(status=409, json={"detail": "Fixture complete"})
    page.route("**/api/v1/titles/show-20/releases?*", result)
    page.route("**/api/v1/titles/show-20/grab", grab)
    page.goto("http://singularr.test/title.html?id=show-20")
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    page.evaluate("""() => { MQ.releases.open({id:'show-20', title:'Test Show'}, {season:2, episode:1}); }""")
    drawer = page.get_by_role("dialog", name="Interactive search")
    bundle = drawer.locator("[data-release-detail='0']")
    bundle.press("Enter")
    detail = page.get_by_role("dialog", name="Release details")
    expect(detail).to_contain_text("Internal")
    expect(detail).to_contain_text(reason)
    page.keyboard.press("Escape")
    expect(detail).to_have_count(0)
    drawer.locator("[data-grab='0']").press("Enter")
    confirm = page.get_by_role("dialog").filter(has=page.get_by_role("button", name="Grab release", exact=True))
    expect(confirm).to_contain_text(reason)
    confirm.get_by_role("button", name="Cancel").press("Enter")
    assert not grabs
    with page.expect_response(lambda response: response.url.endswith("/titles/show-20/grab")):
        drawer.locator("[data-grab='1']").press("Enter")
    assert grabs == ["Single episode"]


def check_native_search(page):
    from urllib.parse import parse_qs
    calls = []
    library = {"name": "Home series", "id": "home-shows", "kind": "show",
               "ownerDefined": True, "nativeSearchRevision": 7}
    page.route("**/api/v1/workspace", lambda r: r.fulfill(json={"name": "Native", "server": {},
               "user": {"name": "Tester", "role": "owner"}, "libraries": [library], "integrations": []}))
    page.route("**/api/v1/metadata/titles/show/20", lambda r: r.fulfill(json={**SHOW, "library": None}))
    def releases(route):
        calls.append(parse_qs(urlparse(route.request.url).query))
        route.fulfill(json={"profile":"HD","results":{"sources":[{"name":"Fixture","status":"Answered","returned":3,"omitted":1}],
            "offers":[{"name": name, "source":"Fixture","identity":identity,"score":score,"profileResult":verdict}
                      for name, identity, score, verdict in [("Single episode","Matched by release name",5,"Meets profile"),
                                                             ("Season pack","Includes other episodes",None,None)]]}})
    page.route("**/api/v1/titles/show-20/native-releases?*", releases)
    page.goto("http://singularr.test/title.html?id=show-20")
    page.get_by_role("button", name="Native interactive search", exact=True).press("Enter")
    drawer = page.get_by_role("dialog", name="Native interactive search")
    drawer.get_by_label("Season", exact=True).select_option("2")
    drawer.get_by_label("Episode", exact=True).select_option("2")
    expect(drawer.get_by_label("Search with")).to_have_value("collected")
    drawer.get_by_label("Search with").select_option("direct")
    drawer.get_by_role("button", name="Search indexers").press("Enter")
    expect(drawer.get_by_text("Season pack", exact=True)).to_be_visible()
    expect(drawer.get_by_text("Includes other episodes", exact=True)).to_be_visible()
    expect(drawer.locator("summary")).to_contain_text("1 offer omitted")
    assert [call for call in calls if call.get("source")!=["collected"]] == [{"source":["direct"],"library":["home-shows"],"revision":["7"],"season":["2"],"episode":["2"]}]
    assert drawer.get_by_role("button", name="Grab", exact=True).count()==0
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.keyboard.press("Escape")


if __name__ == "__main__":
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        for width in (390, 1440, 1600):
            page = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce")
            page.route("**/*", serve)
            try:
                run(page)
                check_episode_release_decisions(page)
                check_native_search(page)
                print(f"{width}px: named search actions, keyboard, manager access and bulk limits passed", flush=True)
            finally:
                page.close()
        browser.close()

