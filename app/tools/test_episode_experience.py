"""Owner Requests and Activity, exercised through the shipped web pages."""
import os
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles


def run_case(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 840}, reduced_motion="reduce")
    season = 0 if width == 390 else 1
    episode_code = f"S{season:02}E08"
    errors, writes = [], []
    page.on("pageerror", lambda e: errors.append(str(e)))
    state = {"state": "requested", "bad": False, "candidate": False, "verify": False, "fail": False, "can_approve": False, "identity_error": False}
    def api(route):
        request = route.request
        url = urlsplit(request.url)
        name = url.path.removeprefix("/api/v1/")
        if name == "requests" and parse_qs(url.query).get("view") == ["window"]:
            q = parse_qs(url.query)
            words = q.get("q", [""])[0].lower().split()
            def matches(text):
                return all(word in text.lower() for word in words)
            movie = {"id":"r-9","title":{"id":"movie-9","kind":"movie","title":"Signal Movie"},
                "status":"requested","what":{"type":"movie"},"at":"2026-01-02T10:00:00Z"}
            movies = [movie] if matches("Signal Movie") and q.get("movie_size") != ["0"] else []
            episodes, counts = [], [{"kind":"movie","bucket":"waiting","overall":1,"matched":int(matches("Signal Movie"))}]
            for ident, title, stage in [(4,"Signal Coast",state["state"]),(8,"Harbor Line","requested")]:
                match = matches(f"{title} Taylor {episode_code}")
                counts.append({"kind":"show","bucket":"waiting" if stage=="requested" else "available" if stage=="available" else "moving",
                    "overall":1,"matched":int(match)})
                if match and q.get("show_size") != ["0"]:
                    episodes.append({"id":ident,"kind":"show","tmdb_id":42,"title":title,"seasons":[season],"episode_number":8,
                        "asked_at":"2026-01-03T10:00:00Z","requested_by":"Taylor","episodeState":stage})
            return route.fulfill(json={"requests":movies,"people":[],"window":{"episodes":episodes,"counts":counts,
                "order":[r["id"] for r in movies]+[f"episode-{r['id']}" for r in episodes]}})
        if name == "activity/queue/two-cuts/import-options":
            return route.fulfill(json=[
                {"selection":"extended","edition":"Extended","fileName":"Signal.Movie.Extended.mkv","replaces":"Extended","sizeBytes":1000},
                {"selection":"unrated","edition":"Unrated","fileName":"Signal.Movie.Unrated.mkv","unavailableReason":"Radarr tracks another edition (Extended).","sizeBytes":2000}])
        if name == "activity/queue/two-cuts/import":
            assert request.method == "POST" and parse_qs(url.query) == {"selection":["extended"]}
            writes.append("selected-cut")
            return route.fulfill(status=409, json={"detail":"The selected file changed. Review the import again."})
        if name == "requests/intents":
            q = parse_qs(url.query)
            # The Native requests are read apart (#66): none here.
            if q["scope"] == ["native"]:
                return route.fulfill(json={"page": 1, "total": 0, "per_page": 100, "items": []})
            assert q["scope"] == ["episode"]
            number = int(q["page"][0])
            ident, title = (4, "Signal Coast") if number == 1 else (8, "Harbor Line")
            return route.fulfill(json={"page": number, "total": 2, "per_page": 100, "items": [{
                "id": ident, "kind": "show", "tmdb_id": 42, "title": title, "seasons": [season], "episode_number": 8,
                "asked_at": "2026-01-03T10:00:00Z", "requested_by": "Taylor", "episodeState": state["state"]}]})
        if name.startswith("requests/intents/4/episode"):
            if request.method == "POST":
                action = name.rsplit("/", 1)[1]
                writes.append(action)
                if state["bad"]:
                    state["bad"] = False
                    return route.fulfill(content_type="text/html", body="Session expired")
                if state["fail"]:
                    state["fail"] = False
                    return route.fulfill(status=409, json={"detail": "Changed"})
                if action == "import":
                    assert state["state"] == "approved" and request.post_data_json == {"downloadId": "db-selected", "selection": "a" * 64}
                    if state.pop("recorded_failure", False):
                        return route.fulfill(json={"intentId":4,"tmdbId":42,"title":"Signal Coast","season":season,"episode":8,
                            "state":"approved","actId":21,"actStatus":"failed","candidates":[],
                            "allowed":{"approve":False,"verify":True,"import":False},"issue":"The import failed. Review the action."})
                    state["state"] = "importing"
                if action == "approve":
                    assert request.post_data is None and state["state"] == "requested"
                    state["state"] = "approved"
                if action == "verify":
                    assert request.post_data is None
                    if state["verify"]:
                        state["state"] = "available"
            return route.fulfill(json={"intentId": 64 if state["identity_error"] else 4, "tmdbId": 42, "title": "Signal Coast", "season": season,
                "episode": 8, "state": state["state"], "actId": 23 if state["state"] in ("importing", "awaitingPlex", "available") else None,
                "allowed": {"approve": state["state"] == "requested" and state["can_approve"], "import": state["state"] == "approved",
                            "verify": state["state"] != "requested"},
                "candidates": [{"name": f"Signal Coast {episode_code} HD", "downloadId": "db-selected", "selection": "a" * 64}] if state["candidate"] else []})
        seasons = [{"number": n, "name": title, "total": 1, "episodes": [
            {"number": 8, "title": "Winter signal" if n == 0 else "The crossing", "state": "missing"}]}
            for n, title in [(0, "Winter anthology"), (1, "Part One")]]
        replies = {
            "metadata/titles/show/42": {"kind": "show", "id":"show-42", "tmdb":42, "title":"Signal Coast", "seasons":seasons},

            "whoami": {"kind": "owner", "name": "Owner", "grants": []},
            "workspace": {"name": "Workspace", "portal": {"url": "https://requests.example.org"}, "user": {}, "integrations": [
                {"id":"radarr","name":"Radarr","type":"radarr","actions":[{"id":"import","access":"act"}]}], "libraries": [], "server": {}},
            "requests": {"requests": [{"id":"movie-request", "title":{"id":"movie-9","kind":"movie","title":"Signal Movie"},
                "status":"requested","what":{"type":"movie"},"at":"2026-01-02T10:00:00Z"}],"people":[]},
            "activity/queue": {"queue": [{
                "id":"two-cuts","kind":"movie","title":{"id":"movie-9","kind":"movie","title":"Signal Movie"},
                "release":"Signal Movie Edition Collection", "manager":"Radarr","stage":"importing","attention":{"reason":"Review import"},"progress":100,
                "size":2000000,"refusal":{"reason":"Requires manual import"}}]}, "activity/history": {"history": []}, "activity/wanted": {"wanted": []},
            "people": {"people": []}, "processing": {"runs": [], "flows": [], "services": [], "counts": {}},
        }
        return route.fulfill(status=200 if name in replies else 404, json=replies.get(name, {}))
    page.route("**/api/v1/**", api)
    page.goto(base + "/title?id=show-42#tab=episodes&season=0")
    expect(page.locator("#seasons [data-s='0'] [data-season-open]")).to_have_attribute("aria-expanded", "true")
    expect(page.locator("#seasons [data-s='1'] [data-season-open]")).to_have_attribute("aria-expanded", "false")
    page.goto(base + "/title?id=show-42")
    expect(page.locator("#seasons [data-s='1'] [data-season-open]")).to_have_attribute("aria-expanded", "true")
    page.locator("[data-request]").first.press("Enter")
    chooser = page.get_by_role("dialog")
    specials = chooser.locator(".mq-season[data-s='0']")
    expect(specials.get_by_role("checkbox", name="Winter anthology", exact=True)).to_have_count(0)
    specials.get_by_role("button", name="Winter anthology").click()
    special = specials.locator("[data-ep='8']")
    special.check()
    review = chooser.get_by_role("link", name="Review in Requests")
    expect(review).to_have_attribute("href", "https://requests.example.org/show/42/season/0#episode-8")
    expect(chooser.locator("#rq-sum")).to_contain_text("S00E08")
    # Selecting a whole season replaces the special and links to a season review.
    chooser.get_by_role("button", name="First season", exact=True).press("Enter")
    expect(special).not_to_be_checked()
    expect(chooser.locator(".mq-season[data-s='1'] [data-season]")).to_be_checked()
    expect(chooser.locator("#rq-sum")).not_to_contain_text("S00E08")
    expect(chooser.locator("#rq-handoff-note")).to_contain_text("Signal Coast Season 1")
    expect(review).to_have_attribute("href", "https://requests.example.org/show/42?season=1")
    chooser.get_by_role("button", name="Clear", exact=True).click()
    link = chooser.locator("#rq-review")
    expect(link).to_be_hidden()
    assert link.get_attribute("href") is None
    expect(chooser.locator("#rq-sum")).to_have_text("Select seasons or episodes")
    special.check()
    expect(review).to_have_attribute("href", "https://requests.example.org/show/42/season/0#episode-8")
    page.keyboard.press("Escape")
    page.goto(base + "/requests#kind=show")
    title = page.get_by_role("link", name="Signal Coast", exact=True)
    expect(title).to_be_visible()
    expect(page.get_by_text("Signal Movie", exact=True)).to_have_count(0)
    expect(page.get_by_role("link", name="Harbor Line")).to_be_visible()
    search = page.get_by_role("searchbox", name="Filter requests")
    search.fill(f"{episode_code} Taylor Coast")
    expect(title).to_be_visible()
    expect(page.get_by_role("link", name="Harbor Line")).to_have_count(0)
    title.press("Enter")
    drawer = page.get_by_role("dialog", name="Episode request")
    def act(name):
        return drawer.get_by_role("button", name=name, exact=True)
    expect(drawer).to_contain_text(episode_code)
    expect(drawer.get_by_role("link", name="Open show")).to_have_attribute("href", "/title?id=show-42")
    expect(drawer).to_contain_text("Intake review required")
    expect(act("Approve episode")).to_have_count(0)
    state["can_approve"] = True
    state["identity_error"] = True
    act("Refresh request").click()
    expect(drawer.get_by_role("alert")).to_contain_text("Could not read")
    state["identity_error"] = False
    act("Reload request").click()
    state["bad"] = True
    act("Approve episode").press("Enter")
    expect(drawer.get_by_role("alert")).to_contain_text("did not confirm")
    expect(act("Approve episode")).to_have_count(0)
    act("Reload request").press("Enter")
    act("Approve episode").press("Enter")
    expect(drawer).to_contain_text("No eligible download")
    expect(act("Import episode")).to_have_count(0)
    state["candidate"] = True
    act("Refresh request").click()
    select = drawer.get_by_label("Matching download")
    expect(act("Import episode")).to_be_disabled()
    select.select_option(label=f"Signal Coast {episode_code} HD")
    act("Import episode").press("Enter")
    confirm = page.get_by_role("dialog", name="Import this episode?")
    expect(confirm).to_contain_text(f"Signal Coast {episode_code} HD")
    confirm.get_by_role("button", name="Cancel").press("Enter")
    assert "import" not in writes
    state["fail"] = True
    act("Import episode").press("Enter")
    page.get_by_role("button", name="Confirm import").press("Enter")
    expect(drawer.get_by_role("alert")).to_contain_text("changed")
    act("Reload request").click()
    state["recorded_failure"] = True
    select.select_option(label=f"Signal Coast {episode_code} HD")
    act("Import episode").click()
    page.get_by_role("button", name="Confirm import").click()
    expect(drawer.get_by_role("status")).to_have_text("The recorded import failed.")
    expect(drawer).to_contain_text("Review the action")
    act("Refresh request").click()
    select.select_option(label=f"Signal Coast {episode_code} HD")
    act("Import episode").click()
    page.get_by_role("button", name="Confirm import").click()
    expect(drawer).to_contain_text("Import in progress")
    expect(drawer.get_by_text("Available in Plex", exact=True)).to_have_count(0)
    state["state"] = "awaitingPlex"
    act("Refresh request").click()
    expect(drawer.get_by_text("Awaiting Plex", exact=True)).to_be_visible()
    act("Check Plex availability").press("Enter")
    expect(drawer.get_by_role("status")).to_have_text("Plex availability has not been confirmed.")
    state["verify"] = True
    act("Check Plex availability").press("Enter")
    expect(drawer.get_by_text("Available in Plex", exact=True)).to_be_visible()
    page.keyboard.press("Escape")
    expect(drawer).to_have_count(0)
    expect(title).to_be_focused()
    assert writes == ["approve","approve","import","import","import","verify","verify"]
    expect(page.locator(".mq-head-meta").first).to_contain_text("2 pending requests")
    page.goto(base + "/requests#kind=movie")
    expect(page.get_by_text("Signal Movie", exact=True)).to_be_visible()
    expect(title).to_have_count(0)
    page.goto(base + "/activity#kind=show")
    panel = page.locator("[data-episode-activity]")
    expect(panel.get_by_role("link", name="Signal Coast")).to_be_visible()
    expect(panel).to_contain_text(episode_code)
    expect(panel).to_contain_text("Available in Plex")
    page.get_by_role("searchbox", name="Filter", exact=True).fill("other show")
    expect(panel.get_by_role("link", name="Signal Coast")).to_have_count(0)
    page.get_by_role("searchbox", name="Filter", exact=True).fill("")
    panel.get_by_role("link", name="Signal Coast").press("Enter")
    expect(page.get_by_role("dialog", name="Episode request")).to_contain_text("Available in Plex")
    page.goto(base + "/activity#kind=show")
    expect(panel).to_contain_text("Available in Plex")
    state["state"] = "awaitingPlex"
    panel.get_by_role("button", name="Refresh episode requests").click()
    expect(panel).to_contain_text("Awaiting Plex")
    page.goto(base + "/activity#kind=movie")
    expect(panel).to_be_hidden()
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.locator("tr[data-row]").filter(has_text="Signal Movie").click()
    import_button = page.get_by_role("button", name="Import anyway")
    import_button.click()
    choices = page.get_by_role("dialog", name="Choose a movie file to import")
    expect(choices.get_by_text("Signal.Movie.Extended.mkv")).to_be_visible()
    expect(choices.get_by_role("radio", name="Unrated", exact=False)).to_be_disabled()
    confirm = choices.get_by_role("button", name="Import selected file")
    expect(confirm).to_be_disabled()
    expect(choices).to_contain_text("Replaces Extended")
    choices.get_by_role("radio", name="Extended Signal.Movie.Extended.mkv", exact=False).check()
    choices.get_by_role("button", name="Cancel").click()
    assert "selected-cut" not in writes
    import_button.click()
    choices.get_by_role("radio", name="Extended Signal.Movie.Extended.mkv", exact=False).check()
    confirm.click()
    expect(page.get_by_text("The selected file changed. Review the import again.")).to_be_visible()
    assert writes.count("selected-cut") == 1
    # Opening a terminal receipt must keep its list badge after the detail refresh.
    state["state"] = "declined"
    page.goto(base + "/requests#kind=show")
    row = page.get_by_role("row").filter(has=title)
    expect(row).to_contain_text("Outside request rules")
    title.click()
    expect(drawer).to_contain_text("Outside request rules")
    page.keyboard.press("Escape")
    expect(row).to_contain_text("Outside request rules")
    assert not errors, errors
    page.close()


TRIM = "3 seasons requested, limit 2: seasons 1 and 2 approved, season 3 declined"


def check_native_rows(browser, base, width, manager):
    """Requests fulfilled by Singularr (#66) on the owner's pages: a request the season limit trimmed
    names the seasons approved and why; an episode request waiting for the owner stays on the episode
    lists, beside its Native row when a show manager can take it, alone as Native when none can."""
    page = browser.new_page(viewport={"width": width, "height": 840}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    episode = {"id": 4, "kind": "show", "tmdb_id": 42, "title": "Signal Coast", "seasons": [1], "episode_number": 8,
               "asked_at": "2026-01-03T10:00:00Z", "requested_by": "Taylor", "episodeState": "requested"}
    trimmed = {"id": 9, "kind": "show", "tmdb_id": 77, "title": "Delta Trim", "seasons": [1, 2, 3], "nativeSeasons": [1, 2],
               "asked_at": "2026-01-04T10:00:00Z", "requested_by": "Robin", "state": "shadow", "nativeState": "approved",
               "outcome": {"gate": {"result": "trim", "approved": [1, 2], "reason": TRIM}}}
    integrations = [{"id": "radarr", "name": "Radarr", "type": "radarr", "actions": []}]
    if manager:
        integrations.append({"id": "sonarr", "name": "Sonarr", "type": "sonarr", "actions": []})
    def api(route):
        url = urlsplit(route.request.url)
        name = url.path.removeprefix("/api/v1/")
        q = parse_qs(url.query)
        if name == "requests" and q.get("view") == ["window"]:
            return route.fulfill(json={"requests": [], "people": [], "window": {"episodes": [episode],
                "counts": [{"kind": "show", "bucket": "waiting", "overall": 1, "matched": 1}], "order": ["episode-4"]}})
        if name == "requests/intents":
            # A Native library takes every undecided request of a viewer without a Seerr account.
            items = [{**episode, "state": "shadow", "nativeState": "requested"}]
            if q["scope"] == ["native"]:
                items.append(trimmed)
            return route.fulfill(json={"page": 1, "total": len(items), "per_page": 100, "items": items})
        replies = {
            "whoami": {"kind": "owner", "name": "Owner", "grants": []},
            "workspace": {"name": "Workspace", "user": {}, "integrations": integrations, "libraries": [], "server": {}},
            "activity/queue": {"queue": []}, "activity/history": {"history": []}, "activity/wanted": {"wanted": []},
            "people": {"people": []}, "processing": {"runs": [], "flows": [], "services": [], "counts": {}},
        }
        return route.fulfill(status=200 if name in replies else 404, json=replies.get(name, {}))
    page.route("**/api/v1/**", api)
    page.goto(base + "/requests#kind=show")
    row = page.get_by_role("row").filter(has=page.get_by_role("link", name="Delta Trim", exact=True))
    expect(row).to_contain_text("Seasons 1 and 2")
    expect(row).to_contain_text(TRIM)
    expect(row).not_to_contain_text("Seasons 1, 2 and 3")
    row.get_by_role("link", name="Delta Trim", exact=True).click()
    drawer = page.get_by_role("dialog", name="Viewer request")
    expect(drawer.locator("[data-native-scope]")).to_have_text("Seasons 1, 2")
    expect(drawer.locator("[data-native-trim]")).to_have_text(TRIM)
    page.keyboard.press("Escape")
    expect(page.locator('a[data-native-open="native-4"]')).to_be_visible()
    expect(page.locator('a[data-episode-open="episode-4"]')).to_have_count(1 if manager else 0)
    page.goto(base + "/activity#kind=show")
    panel = page.locator("[data-episode-activity]")
    expect(panel.get_by_role("link", name="Signal Coast")).to_be_visible()
    expect(panel).to_contain_text("Awaiting approval")
    assert not errors, errors
    page.close()


def check_native_viewer(browser, base, width, rendered):
    page = browser.new_page(viewport={"width": width, "height": 840})
    project = Path(__file__).resolve().parents[1]
    native = project / "server" / "src" / "face"
    css = (native / "tokens.css").read_text(encoding="utf-8") + (native / "requests.css").read_text(encoding="utf-8")
    page.route("**/assets/requests.css*", lambda r: r.fulfill(content_type="text/css", body=css))
    page.route("**/viewer-receipts", lambda r: r.fulfill(content_type="text/html", body=rendered.read_text(encoding="utf-8")))
    page.goto(base + "/viewer-receipts")
    expect(page.get_by_role("heading", name="My requests")).to_be_visible()
    receipts = page.get_by_role("list", name="Requests, newest first")
    expect(receipts.get_by_text("Imported · Waiting for Plex", exact=True)).to_be_visible()
    expect(receipts.get_by_text("Available in Plex", exact=True)).to_have_count(0)
    link = receipts.get_by_role("link", name="View S01E08")
    link.focus()
    expect(link).to_be_focused()
    expect(link).to_have_attribute("href", "/show/42/season/1#episode-8")
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    picker = rendered.with_name("viewer-picker.html")
    page.route("**/viewer-picker", lambda r: r.fulfill(content_type="text/html", body=picker.read_text(encoding="utf-8")))
    page.goto(base + "/viewer-picker")
    expect(page.locator("#episode-1")).to_contain_text("S01E01 status: Imported · Waiting for Plex")
    expect(page.locator("#episode-1").get_by_role("button")).to_have_count(0)
    neighbor = page.get_by_role("button", name="Request S01E03")
    neighbor.focus()
    expect(neighbor).to_be_focused()
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as p:
                browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (390, 1440):
                    run_case(browser, f"http://127.0.0.1:{server.server_port}", width)
                    for manager in (True, False):
                        check_native_rows(browser, f"http://127.0.0.1:{server.server_port}", width, manager)
                    rendered = os.environ.get("SINGULARR_REVIEW_HTML")
                    if rendered:
                        check_native_viewer(browser, f"http://127.0.0.1:{server.server_port}", width,
                                            Path(rendered) / "viewer-episodes.html")
                    print(f"{width}px owner episode intake, import and availability passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
