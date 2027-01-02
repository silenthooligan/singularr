"""Verify title search menus in Chromium. Every request uses a local fixture."""
import os
import re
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


# The same show once its manager gave it to a library of Singularr's own: that library decides for it.
OWN_SHOW = {**SHOW, "id": "show-21", "library": {"state": "partial", "manager": "shows", "ownLibrary": "tv"}}
# The workspace's libraries, for the cases that need one.
LIBRARIES = []
# The libraries' monitoring of a title, as the server lists them: by name, an empty library before the deciding one.
MONITORING = {"show-21": {"title": "show-21", "titleId": 21, "profiles": [], "libraries": [
    {"id": "other", "name": "Other shows", "monitored": False, "state": "unmonitored", "seasons": []},
    {"id": "tv", "name": "Shows", "monitored": True, "inLibrary": True, "state": "missing", "seasons": []}]}}


def serve(route):
    url = urlparse(route.request.url)
    if url.hostname != "singularr.test":
        return route.abort()
    if url.path.startswith("/api/v1/"):
        name = url.path.removeprefix("/api/v1/")
        # The Native libraries' monitoring of a title: none chosen here (tools/test_native_monitoring.py covers it).
        if name.startswith("titles/") and name.endswith("/monitoring"):
            return route.fulfill(json=MONITORING.get(name.split("/")[1])
                                 or {"title": name.split("/")[1], "titleId": None, "libraries": []})
        endpoints = {
            "whoami": {"name": "Tester", "kind": "owner"},
            "workspace": {"name": "Test", "user": {"name": "Tester", "role": "owner"},
                          "libraries": LIBRARIES, "integrations": INTEGRATIONS, "server": {}},
            "metadata/titles/movie/10": MOVIE, "metadata/titles/movie/11": MIXED_MOVIE, "metadata/titles/show/20": SHOW,
            "metadata/titles/show/21": OWN_SHOW,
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


def own_title(page):
    """A title its manager gave to a library of Singularr's own shows Singularr's controls alone, in plain names;
    a title the manager still manages keeps the manager's, with Singularr's named apart."""
    LIBRARIES[:] = [{"id": "tv", "kind": "show", "name": "Shows", "management": "native", "nativeSearchRevision": 1}]
    try:
        def first_season():
            inventory = page.locator(".mq-episode-inventory")
            if inventory.get_attribute("open") is None:
                inventory.locator("summary").press("Enter")
            return page.locator('.mq-season[data-s="1"]')

        navigate(page, "show-20")
        expect(page.locator("[data-title-search=title]")).to_have_count(2)
        expect(page.get_by_role("button", name="Search with Singularr", exact=True)).to_be_visible()
        season = first_season()
        expect(season.locator("[data-title-search=season]")).to_have_count(2)
        expect(season.get_by_role("button", name="Automatic search with Singularr for Season 1", exact=True)).to_be_visible()
        navigate(page, "show-21")
        season = first_season()
        expect(season.get_by_role("button", name="Automatic search for Season 1", exact=True)).to_be_visible()
        # No control of the manager's is left, on the title, a season or an episode.
        expect(page.locator("[data-title-search]")).to_have_count(0)
        expect(page.get_by_role("button", name="Interactive search", exact=True)).to_be_visible()
        expect(page.get_by_role("button", name=re.compile("with Singularr"))).to_have_count(0)
        # The library that decides for the show stands first, whatever its name.
        expect(page.locator("[data-monitoring] .mq-monitor-library")).to_have_text(["Shows", "Other shows"])
    finally:
        LIBRARIES.clear()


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


def scoped_search(page):
    workspace = dict(name="Test", user=dict(name="Owner", role="owner"), integrations=INTEGRATIONS,
                     libraries=[dict(kind="movie", name="Selected", id="selected", management="connected",
                                     manager="archive"),
                                dict(kind="movie", name="Other", id="local", management="native",
                                     nativeSearchRevision=1)])
    page.route("**/api/v1/workspace", lambda route: route.fulfill(json=workspace))
    page.goto("http://singularr.test/title.html?id=movie-10&library=selected")
    expect(page.locator("[data-title-search=title][data-mode=automatic]")).to_be_disabled()
    expect(page.locator("[data-title-search=title][data-mode=interactive]")).to_be_disabled()
    expect(page.locator("[data-native-search]")).to_have_count(0)
    expect(page.locator("[data-native-auto]")).to_have_count(0)
    expect(file_drawer(page, "movies.mkv").get_by_role("button", name="Automatic search")).to_be_disabled()
    page.keyboard.press("Escape")
    expect(file_drawer(page, "archive.mkv").get_by_role("button", name="Automatic search")).to_be_enabled()
    page.keyboard.press("Escape")
    page.unroute("**/api/v1/workspace")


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
    exact = release("Single episode", "better_quality", "Better quality", "Higher quality for this episode", False)
    exact["indexerFlags"] = []
    unknown = {**exact, "name": "Unreported flags", "guid": "missing", "indexerFlags": None}
    refused = {**exact, "name": "Other group", "guid": "declined",
               "manager": {"accepted": False, "score": -75, "formats": [], "rejections": ["Below manager cutoff"]}}
    unknown["quality"] = None
    profile = {"id": "test", "label": "Local HD", "managerProfile": "HD", "minScore": 5,
               "fallback": False, "mappingCurrent": True}
    grabs = []
    desktop = page.viewport_size["width"] > 900
    held = [{"copyId": n, "file": f"Existing {n}.mkv", "size": 128, "edition": "",
             "manager": {"formats": [], "score": 2, "quality": "WEBRip-720p"},
             "singularr": {"score": n, "quality": "WEBRip-720p", "chips": []}} for n in [1, 2]]
    exact["singularr"]["against"] = 2
    missing = desktop
    def result(route):
        nonlocal missing
        if missing:
            missing = False
            return route.fulfill(status=422, json={"code":"singularr.profile_missing",
                "detail":"No active local profile for Sonarr (shows)."})
        return route.fulfill(json={"manager": {"name": "Sonarr", "id": "shows", "canGrab": True}, "held": held,
                                   "profile": profile, "searched": "2026-12-01T17:00:00Z",
                                   "releases": [pack, exact, unknown, refused]})
    def grab(route):
        grabs.append(route.request.post_data_json["guid"])
        return route.fulfill(status=409, json={"detail": "Fixture complete"})
    page.route("**/api/v1/titles/show-20/releases?*", result)
    page.route("**/api/v1/titles/show-20/grab", grab)
    page.goto("http://singularr.test/title.html?id=show-20")
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    page.evaluate("""() => { MQ.releases.open({id:'show-20', title:'Test Show'}, {season:2, episode:1}); }""")
    drawer = page.get_by_role("dialog", name="Interactive search")
    if desktop:
        warning = drawer.locator("[data-no-profile]")
        expect(warning).to_contain_text("Sonarr (shows)")
        expect(warning.locator("a")).to_have_attribute("href", "/rules#tab=profiles")
        warning.locator("[data-retry]").click()
    bundle = drawer.locator("[data-release-detail='0']")
    bundle.press("Enter")
    detail = page.get_by_role("dialog", name="Release details")
    flags = detail.locator('dt:text-is("Indexer flags") + dd')
    expect(flags).to_have_text("Internal")
    expect(detail).to_contain_text(reason)
    compare = detail.locator("[data-verdict]")
    if desktop:
        expect(detail.locator('dt:text-is("Decision based on") + dd')).to_have_text("No matching file")
        expect(compare).to_contain_text("Sonarr accepts it")
        expect(compare).to_contain_text("Matched by manager")
        expect(compare).to_contain_text("shows · HD")
        expect(compare).to_contain_text(reason)
    page.keyboard.press("Escape")
    expect(detail).to_have_count(0)
    for i, value in [(1, "None"), (2, "Not reported")]:
        drawer.locator(f"[data-release-detail='{i}']").press("Enter")
        expect(flags).to_have_text(value)
        if desktop:
            expect(compare).to_contain_text("Comparison incomplete" if i == 2 else "Both would accept")
            expect(detail.locator('dt:text-is("Decision based on") + dd')).to_have_text("Existing 2.mkv")
            expect(detail.locator('dt:text-is("Table comparison") + dd')).to_have_text("Existing 1.mkv")
        page.keyboard.press("Escape")
        expect(detail).to_have_count(0)
    if desktop:
        drawer.locator("[data-compare-decisions='3']").click()
        expect(compare).to_contain_text("Singularr prefers it")
        expect(compare).to_contain_text("Below manager cutoff")
        compare.locator("summary").click()
        field = compare.locator("[data-try-min]")
        field.fill("9")
        expect(compare).to_contain_text("Proposed (9) falls short")
        expect(compare).to_contain_text("Current (5) passes")
        expect(compare).to_contain_text("-75 points")
        if os.environ.get("COMPARE_SCREEN") and page.viewport_size["width"] == 1366:
            page.screenshot(path=os.environ["COMPARE_SCREEN"])
        field.fill("8")
        expect(compare).to_contain_text("Proposed (8) passes")
        field.fill("8.5")
        expect(compare).to_contain_text("whole number")
        page.keyboard.press("Escape")
        assert not grabs
        for fallback, message in [(True, "Used the first local profile"), (False, "stored mapping no longer matches")]:
            page.keyboard.press("Escape")
            expect(drawer).to_have_count(0)
            profile.update(fallback=fallback, mappingCurrent=False, managerProfile="Renamed")
            page.evaluate("MQ.releases.open({id:'show-20', title:'Test Show'}, {season:2, episode:1})")
            bundle.press("Enter")
            expect(compare).to_contain_text(message)
            expect(compare).to_contain_text("shows · Renamed")
            page.keyboard.press("Escape")
            assert not grabs
    drawer.locator("[data-grab='0']").press("Enter")
    confirm = page.get_by_role("dialog").filter(has=page.get_by_role("button", name="Grab release", exact=True))
    expect(confirm).to_contain_text(reason)
    confirm.get_by_role("button", name="Cancel").press("Enter")
    assert not grabs
    with page.expect_response(lambda response: response.url.endswith("/titles/show-20/grab")):
        drawer.locator("[data-grab='1']").press("Enter")
    assert grabs == ["Single episode"]


def native_offer(name, **fields):
    """One offer of a Native search as the route answers it. A show's release is confirmed by a
    provider ID; one matched by name without its year is unconfirmed."""
    offer = {"name": name, "source": "Fixture", "priority": 25, "connector": "feed-1", "indexer": 1,
             "size": 2147483648, "seeders": 12, "quality": "WEBDL-1080p", "edition": None,
             "editionEvidence": None, "identity": "Matched by provider ID", "matchedBy": "id",
             "season": 2, "episodes": [2], "fullSeason": False, "score": 80, "accepted": False,
             "reasons": [], "parts": [], "outcome": None}
    return {**offer, **fields}


PART_WEB = {"label": "WEB-DL", "points": 50, "why": "The stream as delivered", "evidence": "source WEB-DL",
            "counted": True, "unknown": []}
NATIVE_TAKE = {
    "profile": "Shows, 1080p", "season": 2, "episode": 2,
    "current": {"state": "none", "files": []},
    "decision": {"action": "take", "offer": 0,
                 "reason": {"kind": "current", "code": "no_file", "label": "No file held"}},
    "results": {"sources": [{"name": "Fixture", "status": "Answered", "returned": 6, "more": True}], "offers": [
        native_offer("Test.Show.S02E02.1080p.WEB-DL.x265-GRP", accepted=True,
                     parts=[PART_WEB, {"label": "HEVC", "points": 30, "why": "Codec", "evidence": "H265",
                                       "counted": True, "unknown": []}],
                     outcome={"kind": "current", "code": "no_file", "label": "No file held",
                              "detail": "Nothing is held for this title in this lane."}),
        native_offer("Test.Show.S02E02.1080p.WEB-DL-GRP", score=50,
                     reasons=[{"kind": "profile", "code": "unknown_video_codec", "label": "Video codec unknown",
                               "detail": "Picture: H.264"}],
                     parts=[PART_WEB, {"label": "Any codec but H.264", "points": 15, "why": "Advanced rule",
                                       "evidence": "always", "counted": False, "unknown": ["Video codec"]},
                            {"label": "Picture: H.264", "points": -1000000, "why": "Codec", "evidence": "",
                             "counted": False, "unknown": ["Video codec"]}]),
        native_offer("Test.Show.S02.1080p.BluRay.x265-GRP", quality="Bluray-1080p", identity="Includes other episodes",
                     episodes=[], fullSeason=True, score=None,
                     reasons=[{"kind": "identity", "code": "episode_bundle", "label": "Includes other episodes"}]),
    ]},
}
# A hold as the server makes it: nothing held, and the release that ranks first names its
# episode by an air date only.
NATIVE_HOLD = {
    **NATIVE_TAKE,
    "current": {"state": "none", "files": []},
    "decision": {"action": "hold", "offer": 0,
                 "reason": {"kind": "identity", "code": "unconfirmed_episode", "label": "Episode unconfirmed"}},
    "results": {"sources": [{"name": "Fixture", "status": "Answered", "returned": 3, "more": True}], "offers": [
        native_offer("Test.Show.2026.11.20.1080p.BluRay.x265-GRP", quality="Bluray-1080p", identity="Episode unconfirmed",
                     season=None, episodes=[], score=90, matchedBy="id",
                     reasons=[{"kind": "identity", "code": "unconfirmed_episode", "label": "Episode unconfirmed"}]),
        NATIVE_TAKE["results"]["offers"][0],
    ]},
}


# Everything three indexers sent. One of them has still more than a search can read.
LONG = 133
NATIVE_LONG = {
    **NATIVE_TAKE, "episode": 4,
    "results": {"sources": [{"name": "Site A", "status": "Answered", "returned": 99, "more": False},
                            {"name": "Site B", "status": "Answered", "returned": 34, "more": True},
                            {"name": "Site C", "status": "Timed out", "returned": 0, "more": False}],
                "offers": [native_offer(f"Test.Show.S02E04.1080p.WEB-DL.x265-GRP{n:03}", episodes=[4], accepted=n == 0,
                                        source="Site A" if n < 99 else "Site B", score=200 - n,
                                        outcome={"kind": "current", "code": "no_file", "label": "No file held"} if not n else None,
                                        reasons=[] if not n else [{"kind": "current", "code": "not_better",
                                                                   "label": "Not better than the file"}])
                           for n in range(LONG)]},
}
# A release matched by name without the show's year ranks first: the automatic search holds on it.
YEAR = {"kind": "identity", "code": "unconfirmed_year", "label": "Release year unconfirmed"}
NATIVE_YEAR = {
    **NATIVE_TAKE, "episode": 3,
    "decision": {"action": "hold", "offer": 0, "reason": YEAR},
    "results": {"sources": [{"name": "Fixture", "status": "Answered", "returned": 2, "more": False}], "offers": [
        native_offer("Test.Show.S02E03.1080p.BluRay.x265-GRP", quality="Bluray-1080p", episodes=[3], score=90,
                     source="Text fixture", matchedBy="name", identity="Release year unconfirmed", reasons=[YEAR]),
        native_offer("Test.Show.S02E03.1080p.WEB-DL.x265-GRP", episodes=[3], accepted=True,
                     outcome={"kind": "current", "code": "no_file", "label": "No file held"}),
    ]},
}


def shot(page, name):
    if folder := os.environ.get("SINGULARR_REVIEW_SCREENSHOTS"):
        width = page.viewport_size["width"]
        page.screenshot(path=str(Path(folder) / f"native-{name}-{width}.png"))


def check_native_search(page):
    from urllib.parse import parse_qs
    calls = []
    library = {"name": "Home series", "id": "home-shows", "kind": "show",
               "ownerDefined": True, "nativeSearchRevision": 7}
    empty = {**library, "name": "Other shows", "id": "no-folder", "nativeSearchRevision": 8}
    page.route("**/api/v1/workspace", lambda r: r.fulfill(json={"name": "Native", "server": {},
               "user": {"name": "Tester", "role": "owner"}, "libraries": [library, empty], "integrations": []}))
    page.route("**/api/v1/metadata/titles/show/20", lambda r: r.fulfill(json={**SHOW, "library": None}))
    def releases(route):
        query = parse_qs(urlparse(route.request.url).query)
        calls.append(query)
        result = {"3": NATIVE_YEAR, "4": NATIVE_LONG}.get(query.get("episode", [""])[0]) or (
            NATIVE_HOLD if query.get("source") == ["direct"] else NATIVE_TAKE)
        folders = [] if query["library"] == ["no-folder"] else ["/media/a/Series & Specials", "/media/b"]
        route.fulfill(json={**result, "revision": int(query["revision"][0]), "destinations": folders})
    page.route("**/api/v1/titles/show-20/native-releases?*", releases)
    page.goto("http://singularr.test/title.html?id=show-20")
    page.get_by_role("button", name="Search with Singularr", exact=True).press("Enter")
    drawer = page.get_by_role("dialog", name="Search with Singularr")
    drawer.get_by_label("Library", exact=True).select_option("home-shows")
    drawer.get_by_label("Season", exact=True).select_option("2")
    drawer.get_by_label("Episode", exact=True).select_option("2")
    expect(drawer.get_by_label("Search with")).to_have_value("collected")
    expect(drawer).to_contain_text("Every stored release, scored with this library’s current profile.")
    # The collected releases: the automatic choice is named and its row marked, each row has its verdict.
    decision = drawer.locator(".mq-native-decision")
    expect(decision).to_have_attribute("data-action", "take")
    folders = drawer.locator("[data-native-folders]")
    expect(drawer.locator(".mq-release-head")).to_contain_text("Home series · Shows, 1080p · Revision 7")
    expect(folders.locator("code")).to_have_text(["/media/a/Series & Specials", "/media/b"])
    expect(decision).to_contain_text("Test.Show.S02E02.1080p.WEB-DL.x265-GRP")
    expect(decision).to_contain_text("No file held")
    chosen = drawer.locator('tr[data-choice="take"]')
    expect(chosen).to_have_count(1)
    expect(chosen).to_contain_text("Automatic choice")
    expect(chosen).to_contain_text("Test.Show.S02E02.1080p.WEB-DL.x265-GRP")
    rows = drawer.locator("[data-native-offers] tbody tr")
    # The verdict is the status word, with the outcome or the first reason under it.
    for text, word, reason in [("WEB-DL.x265-GRP", "Accepted", "No file held"),
                               ("WEB-DL-GRP", "Refused", "Video codec unknown"),
                               ("S02.1080p.BluRay", "Refused", "Includes other episodes")]:
        verdict = rows.filter(has_text=text).locator(".mq-native-verdict")
        expect(verdict.locator(".mq-badge")).to_have_text(word)
        expect(verdict.locator("small")).to_have_text(reason)
    shot(page, "take")
    # A row opens its verdict: every reason and the score's parts, counted or not.
    drawer.locator("[data-native-detail='1']").press("Enter")
    detail = page.get_by_role("dialog", name="Release details")
    expect(detail).to_contain_text("Video codec unknown · Picture: H.264")
    expect(detail).to_contain_text("Not counted · video codec unknown")
    expect(detail).to_contain_text("Not passed · video codec unknown")
    expect(detail.locator(".mq-badge")).to_have_text("Refused")
    expect(detail).to_contain_text("WEB-DL")
    # A part that is not counted shows its points muted.
    muted = detail.locator('.mq-trace td[data-sign="0"]')
    expect(muted).to_have_text(["+15", "-1,000,000"])
    shot(page, "details")
    page.keyboard.press("Escape")
    expect(detail).to_have_count(0)
    # A live search that holds: the reason and the release that made it hold.
    drawer.get_by_label("Search with").select_option("direct")
    drawer.get_by_role("button", name="Search indexers").press("Enter")
    expect(decision).to_have_attribute("data-action", "hold")
    expect(decision).to_contain_text("Episode unconfirmed")
    expect(decision).to_contain_text("Test.Show.2026.11.20.1080p.BluRay.x265-GRP")
    expect(drawer.locator('tr[data-choice="take"]')).to_have_count(0)
    expect(drawer.locator("summary")).to_have_text("1 of 1 source answered · 1 has more")
    expect(drawer.locator(".mq-native-sources li")).to_have_text(
        "Fixture · 3 releases, and more than one search can read")
    dated = rows.filter(has_text="2026.11.20").locator(".mq-native-verdict")
    expect(dated.locator(".mq-badge")).to_have_text("Unconfirmed")
    expect(dated.locator("small")).to_have_text("Episode unconfirmed")
    shot(page, "hold")
    # A release a person may still choose says so in its details.
    drawer.locator("[data-native-detail='0']").press("Enter")
    detail = page.get_by_role("dialog", name="Release details")
    expect(detail.locator(".mq-badge")).to_have_text("Unconfirmed")
    expect(detail).to_contain_text("Episode unconfirmed")
    page.keyboard.press("Escape")
    expect(detail).to_have_count(0)
    # A release matched by name without the show's year: Unconfirmed, and the choice holds on it.
    drawer.get_by_label("Episode", exact=True).select_option("3")
    drawer.get_by_role("button", name="Search indexers").press("Enter")
    expect(decision).to_contain_text("Release year unconfirmed")
    expect(decision).to_contain_text("Test.Show.S02E03.1080p.BluRay.x265-GRP")
    by_name = rows.filter(has_text="S02E03.1080p.BluRay").locator(".mq-native-verdict")
    expect(by_name.locator(".mq-badge")).to_have_text("Unconfirmed")
    expect(by_name.locator("small")).to_have_text("Release year unconfirmed")
    expect(rows.filter(has_text="S02E03.1080p.WEB-DL")).to_contain_text("Matched by provider ID")
    shot(page, "year")
    # A long answer is listed in full: every release is on a page, and the filters see all of them.
    drawer.get_by_label("Episode", exact=True).select_option("4")
    drawer.get_by_role("button", name="Search indexers").press("Enter")
    expect(drawer.locator(".mq-release-head h3")).to_have_text(f"{LONG} releases")
    expect(drawer.locator("summary")).to_have_text("2 of 3 sources answered · 1 has more")
    shot(page, "long")
    foot = drawer.locator("[data-foot]")
    expect(foot).to_contain_text(f"1 to 25 of {LONG}")
    seen = set()
    for n in range(1, LONG // 25 + 2):
        expect(foot).to_contain_text(f"Page {n} of {LONG // 25 + 1}")
        seen.update(rows.locator("[data-native-detail]").evaluate_all("b => b.map(x => x.textContent)"))
        if n <= LONG // 25:
            foot.get_by_role("button", name="Next page").press("Enter")
    assert len(seen) == LONG, len(seen)
    drawer.get_by_placeholder("Filter releases or sources").fill("GRP132")
    expect(rows).to_have_count(1)
    live = [{"source": ["direct"], "library": ["home-shows"], "revision": ["7"], "season": ["2"], "episode": [e]}
            for e in ("2", "3", "4")]
    assert [call for call in calls if call.get("source")!=["collected"]] == live
    assert drawer.get_by_role("button", name="Grab", exact=True).count()==0
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    drawer.get_by_label("Search with").select_option("collected")
    drawer.get_by_label("Library", exact=True).select_option("no-folder")
    expect(folders).to_contain_text("No library folder configured")
    expect(drawer.locator(".mq-release-head")).to_contain_text("Other shows · Shows, 1080p · Revision 8")
    expect(folders.locator("code")).to_have_count(0)
    assert calls[-1]["library"] == ["no-folder"] and calls[-1]["revision"] == ["8"]
    page.keyboard.press("Escape")


def check_movie_edition_preview(page):
    from urllib.parse import parse_qs

    libraries = [
        {"id": "films", "name": "Home movies", "kind": "movie", "ownerDefined": True, "nativeSearchRevision": 12},
        {"id": "second", "name": "Archive", "kind": "movie", "ownerDefined": True, "nativeSearchRevision": 23},
        {"id": "unread", "name": "Unverified", "kind": "movie", "ownerDefined": True, "nativeSearchRevision": 45},
    ]
    page.route("**/api/v1/workspace", lambda r: r.fulfill(json={"name": "Native", "server": {},
               "user": {"name": "Tester", "role": "owner"}, "libraries": libraries, "integrations": []}))
    page.route("**/api/v1/metadata/titles/movie/10", lambda r: r.fulfill(json={**MOVIE, "library": None}))
    writes = []
    page.on("request", lambda req: writes.append(req.method) if req.method not in ("GET", "HEAD") else None)

    pending = []

    def movies(route):
        query = parse_qs(urlparse(route.request.url).query)
        key = query["library"][0]
        target = next(lib for lib in libraries if lib["id"] == key)
        assert query["revision"] == [str(target["nativeSearchRevision"])]
        new_cut = {"kind": "current", "code": "edition_not_held", "label": "Edition not held"}
        upgrade = {"kind": "current", "code": "better_score", "label": "Better score"}
        ambiguous = {"kind": "identity", "code": "edition_ambiguous", "label": "Edition ambiguous"}
        fields = {"season": None, "episodes": [], "accepted": True}
        extended = query.get("edition") == ["Extended"]
        choice = new_cut if extended else upgrade
        offers = [
            native_offer("Film.Extended.1080p", **fields, edition="Extended", editionEvidence="Extended",
                         outcome=new_cut) if extended else
            native_offer("Film.Theatrical.1080p", **fields, edition="Theatrical", outcome=upgrade),
            native_offer("Film.Conflicting.Editions", season=None, episodes=[], reasons=[ambiguous], outcome=upgrade),
        ]
        files = [{"name": "Film.mkv", "edition": "Theatrical", "quality": "WEBDL-1080p", "score": 56}]
        body = {"profile": "Movies", "revision": target["nativeSearchRevision"], "library": key,
                "episode": None, "season": None, "current": {"state": "files", "files": files},
                "decision": {"action": "take", "offer": 0, "reason": choice},
                "results": {"sources": [{"name": "Fixture", "status": "Answered", "returned": len(offers), "more": False}],
                            "offers": offers}}
        if key == "films":
            body["destinations"] = ["/media/Films & More", "/media/Archive"]
            if query.get("edition") == ["Theatrical"]:
                pending.append((route, body))
                return
            if query.get("edition") == ["Theatrical Cut"]:
                body["decision"] = {"action": "hold", "reason": {"code": "not_automatic", "label": "Interactive only"}}
            if query.get("edition") == ["Theatrical Edition"]:
                body["decision"] = {"action": "hold", "offer": 1, "reason": ambiguous}
        elif key == "unread":
            body["current"] = {"state": "unread", "files": []}
            body["decision"] = {"action": "hold", "reason": {"code": "current_unknown", "label": "Current file unknown"}}
        else:
            body["decision"] = {"action": "hold", "reason": {"code": "current_changed", "label": "Current file changed"}}
        route.fulfill(json=body)

    page.route("**/api/v1/titles/movie-10/native-releases?*", movies)
    page.goto("http://singularr.test/title.html?id=movie-10")
    page.get_by_role("button", name="Search with Singularr", exact=True).press("Enter")
    drawer = page.get_by_role("dialog", name="Search with Singularr")
    drawer.get_by_label("Library", exact=True).select_option("films")
    summary = drawer.locator(".mq-native-decision")
    expect(summary).to_contain_text("Upgrade this edition")
    detail = page.get_by_role("dialog", name="Release details")
    drawer.locator("[data-native-detail='0']").press("Enter")
    expect(detail).to_contain_text("Upgrade this edition")
    page.keyboard.press("Escape")
    edition = drawer.get_by_label("Edition (optional)")
    edition.fill("Extended")
    expect(summary).to_contain_text("Add another edition")
    for index, words in enumerate(["Add another edition", "Edition ambiguous"]):
        drawer.locator(f"[data-native-detail='{index}']").press("Enter")
        expect(detail).to_contain_text(words)
        expect(detail).to_contain_text("Home movies")
        expect(detail).to_contain_text("Revision 12")
        expect(detail).to_contain_text("Film.mkv")
        expect(detail.locator("[data-native-folders] code")).to_have_text(["/media/Films & More", "/media/Archive"])
        if index == 0:
            expect(detail).to_contain_text("Edition evidence")
        if index == 1:
            expect(detail).not_to_contain_text("Upgrade this edition")
        assert detail.evaluate("el => el.scrollWidth <= el.clientWidth")
        page.keyboard.press("Escape")
        expect(detail).to_have_count(0)
    # A click outside the name button takes the table's row handler.
    drawer.locator('tr[data-choice="take"] .mq-native-verdict').click()
    expect(detail).to_contain_text("Add another edition")
    expect(detail).to_contain_text("Home movies")
    page.keyboard.press("Escape")
    expect(detail).to_have_count(0)
    for label, why in [("Theatrical Cut", "Interactive only"), ("Theatrical Edition", "Edition ambiguous")]:
        edition.fill(label)
        expect(summary).to_contain_text(why)
        expect(summary).not_to_contain_text("Upgrade this edition")
        drawer.locator("[data-native-detail='0']").press("Enter")
        expect(detail).to_contain_text("Upgrade this edition", timeout=1800)
        page.keyboard.press("Escape")
    with page.expect_request("**/native-releases?*edition=Theatrical"):
        edition.fill("Theatrical")
    drawer.get_by_label("Library", exact=True).select_option("second")
    expect(drawer).to_contain_text("Current file changed")
    # A late reply for the old library cannot repopulate its paths.
    assert len(pending) == 1
    old, body = pending.pop()
    with page.expect_response("**/native-releases?*library=films*"):
        old.fulfill(json=body)
    expect(drawer.locator(".mq-release-head")).to_contain_text("Revision 23")
    drawer.locator("[data-native-detail='0']").press("Enter")
    expect(detail).to_contain_text("Revision 23")
    expect(detail).not_to_contain_text("Upgrade this edition")
    expect(detail.locator("[data-native-folders]")).to_have_count(0)
    expect(detail).not_to_contain_text("/media/")
    page.keyboard.press("Escape")
    drawer.get_by_label("Library", exact=True).select_option("unread")
    expect(drawer).to_contain_text("Current file unknown")
    drawer.locator("[data-native-detail='0']").press("Enter")
    expect(detail).to_contain_text("Not read")
    expect(detail).not_to_contain_text("Upgrade this edition")
    page.keyboard.press("Escape")
    page.keyboard.press("Escape")
    assert not writes, writes


if __name__ == "__main__":
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        for width in (390, 1440, 1600):
            page = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce")
            page.route("**/*", serve)
            try:
                if width >= 901:
                    scoped_search(page)
                    own_title(page)
                run(page)
                check_episode_release_decisions(page)
                check_native_search(page)
                if width >= 1280:
                    check_movie_edition_preview(page)
                print(f"{width}px: named search actions, keyboard, manager access and bulk limits passed", flush=True)
            finally:
                page.close()
        browser.close()

