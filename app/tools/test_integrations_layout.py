"""Navigate the integration roles using the shipped Settings page and its API fixture."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from integrations_fixture import replies
from test_management_paths import QuietFiles, QuietServer


def check(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce")
    answers = replies(native=True)
    calls, errors = [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    feeds = []
    provider = dict(route="private", adapter="torrenting", origin="https://tracker.example",
                    endpoint="http://worker.example/providers/private", revision=0,
                    authentication="sessionCookie", credentialSet=False, inherited=False, freeleechOnly=False)
    def route_api(route):
        key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if key == "release-inbox/sources":
            return route.fulfill(json=[dict(id=feed["id"], account="fixture", mode="recent", revision=1,
                coverage="Overlap observed", used=7, dailyLimit=40, hourlyLimit=4, hourlyUsed=3,
                liveRemaining=1, collectionRemaining=0, manualReserve=3, intervalMinutes=60,
                nextCheck="2031-01-01T04:00:00Z") for feed in feeds])
        if key == "indexer-accounts":
            return route.fulfill(json=[provider])
        if key in ("indexer-accounts/private", "indexer-accounts/private/test"):
            write = route.request.post_data_json
            assert write["revision"] == provider["revision"]
            if write.get("cookie") == "session=expired":
                return route.fulfill(status=422, json={"detail":"Tracker session expired"})
            if key.endswith("/test"):
                assert write.get("cookie") == "session=fixture" or provider["credentialSet"]
            else:
                if "cookie" in write:
                    assert write["cookie"] == "session=fixture"
                provider.update(revision=provider["revision"]+1, credentialSet=not write.get("clearCookie",False),
                                freeleechOnly=write["freeleechOnly"])
            return route.fulfill(json=provider)
        if key == "indexers" and route.request.method == "POST":
            write = route.request.post_data_json
            assert write["protocol"] == "torznab" and write["enabled"]
            if write["endpoint"] == provider["endpoint"]:
                assert "apiKey" not in write
            else:
                assert write["apiKey"] == "fixture"
            row = {k:v for k,v in write.items() if k != "apiKey"}
            feeds.append({**row,"id":"test-feed","revision":1,"keySet":bool(write.get("apiKey"))})
            return route.fulfill(status=201,json=feeds[0])
        if key == "indexers":
            return route.fulfill(json=feeds)
        if key == "indexers/test-feed/test":
            write=route.request.post_data_json
            assert write["revision"]==1
            if write.get("apiKey")=="bad-replacement":
                return route.fulfill(status=502,json={"detail":"The indexer refused its API key."})
            assert "apiKey" not in write
            return route.fulfill(json={"indexers":[{"movies":True,"episodes":True}]})
        if key == "indexers/test-feed/capabilities":
            return route.fulfill(json={"indexers":[{"movies":True,"episodes":True}]})
        if key == "indexers/test-feed" and route.request.method == "PUT":
            write = route.request.post_data_json
            assert "apiKey" not in write and write["revision"] == 1
            assert write["preferences"]["priority"]==4 and write["preferences"]["minimumSeeders"]==2
            assert write["preferences"]["tags"]==["archive","manual"]
            feeds[0].update(write, revision=2)
            return route.fulfill(json=feeds[0])
        if key == "indexers/test-feed" and route.request.method == "DELETE":
            assert urlsplit(route.request.url).query == "revision=2"
            feeds.clear()
            return route.fulfill(status=204)
        if route.request.method == "POST":
            calls.append(key)
            return route.fulfill(json={"ok": True, "ms": 12})
        return route.fulfill(json=answers.get(key, {}))
    def capture(view):
        folder = os.environ.get("SINGULARR_REVIEW_SCREENSHOTS")
        if folder and width in (390, 1440, 1600):
            dest = Path(folder)
            dest.mkdir(parents=True, exist_ok=True)
            page.screenshot(path=str(dest / f"integrations-{view}-{width}.png"))
    page.route("**/api/v1/**", route_api)
    page.goto(base + "/settings#tab=integrations")
    if width > 900:
        add = page.locator("[data-add-integration]")
        expect(add).to_be_enabled()
        expect(page.locator(".sv-views")).to_be_visible()
        heading = page.get_by_role("heading", name="Integrations", exact=True)
        assert 0 <= add.bounding_box()["x"] - heading.bounding_box()["x"] < 340
        page.locator('.sv-views [data-view="roles"]').press("Enter")
    main = page.locator("[data-role-main]")
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(main.get_by_role("heading", name="Overview")).to_be_visible()
    # One row per role of the stack (web/js/stack.js), in its order, each filled by the integrations of its groups.
    expect(main.locator("tbody tr a.mq-link")).to_have_text(
        ["Media server", "Download clients", "Indexers", "Catalog", "Search", "Import", "Request sources",
         "Playback history", "Ratings", "Subtitles and cleanup", "Processing", "Subtitles", "Speech recognition", "AI", "Metadata providers"])
    listed = answers["integrations"]["integrations"]
    for role, group, own in (("Media server", "server", False), ("Download clients", "downloads", False),
                             ("Request sources", "requests", True), ("Playback history", "playback", True),
                             ("Processing", "processing", False), ("Metadata providers", "metadata", False)):
        names = [i["name"] for i in listed if i["group"] == group]
        assert names, group
        fill = main.locator("tbody tr").filter(has=page.get_by_role("link", name=role, exact=True)).locator("td[data-k=fill]")
        # Singularr first where it fills the role itself (Native), then each integration of the role's group.
        expect(fill.locator(".mq-state")).to_have_text((["Singularr"] if own else []) + names)
    expect(main.get_by_text("Singularr", exact=True).first).to_be_visible()
    capture("overview")
    if width > 900:
        main.get_by_role("link", name="Request sources", exact=True).press("Enter")
        setup = main.get_by_role("link", name="Request site")
        expect(setup).to_be_visible()
        assert setup.get_attribute("href").endswith("/requests#tab=portal")
        move = main.get_by_role("link", name="Take requests over from Seerr")
        expect(move).to_be_in_viewport()
        assert "view=takeover&from=seerr" in move.get_attribute("href")
        page.locator('.sv-views [data-view="roles"]').press("Enter")
        expect(main.get_by_role("heading", name="Overview")).to_be_visible()
        expect(page.locator("[data-add-integration]")).to_have_count(1)
    search = main.get_by_role("searchbox").first
    search.fill("Tautulli")
    expect(main.locator("tbody tr")).to_have_count(1)
    expect(main.locator("tbody tr")).to_contain_text("Playback history")
    search.fill("")
    expect(main.get_by_text("Not configured", exact=True).first).to_be_visible()
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    nav.locator("[data-role-nav=downloads]").press("Enter")
    expect(main.get_by_role("heading", name="Download clients")).to_be_visible()
    capture("downloads")
    page.reload()
    current = page.locator('[data-nav="clients"] > .mq-nav-row a') if width > 900 else nav.locator("[data-role-nav=downloads]")
    expect(current).to_have_attribute("aria-current", "page")
    service = next(i for i in answers["integrations"]["integrations"] if i["group"] == "downloads" and i["configured"])
    name, ident = service["name"], service["id"]
    main.get_by_role("button", name=f"Test {name}", exact=True).press("Enter")
    expect(main.locator("[data-result]")).to_contain_text("Test passed")
    main.get_by_role("button", name=f"Sync {name}", exact=True).press("Enter")
    assert calls == [f"integrations/{ident}/test", f"integrations/{ident}/sync"]
    main.get_by_role("link", name=name, exact=True).press("Enter")
    expect(page.get_by_role("dialog")).to_contain_text(name)
    capture("drawer")
    page.keyboard.press("Escape")
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.get_by_role("button", name="Add download client" if width >= 901 else "Add integration").press("Enter")
    expect(page.get_by_role("dialog")).to_contain_text("qBittorrent")
    expect(page.get_by_role("dialog")).not_to_contain_text("Radarr")
    page.keyboard.press("Escape")
    nav.locator("[data-role-nav=indexers]").press("Enter")
    expect(main.get_by_text("No direct indexers", exact=True)).to_be_visible()
    main.get_by_role("button",name="Add indexer",exact=True).press("Enter")
    editor=page.get_by_role("dialog",name="Add direct indexer")
    editor.get_by_label("Name",exact=True).fill("Test feed")
    editor.get_by_label("Protocol").select_option("torznab")
    editor.get_by_label("API endpoint").fill("https://feed.example.org/api")
    editor.get_by_label("API key",exact=True).fill("fixture")
    editor.get_by_role("button",name="Save indexer").press("Enter")
    expect(main).to_contain_text("1 query left now, up to 0 for polling")
    main.get_by_role("button",name="Collection settings for Test feed").press("Enter")
    limits=page.get_by_role("dialog",name="Edit Test feed")
    expect(limits).to_contain_text("leaves at least two queries")
    limits.locator("[name=hourlyLimit]").fill("1")
    expect(limits).to_contain_text("A fresh search needs two queries")
    limits.locator("[name=hourlyLimit]").fill("4")
    limits.locator("[name=manualReserve]").fill("0")
    expect(limits).to_contain_text("use the full account allowance")
    page.keyboard.press("Escape")
    main.get_by_role("button",name="Test Test feed").press("Enter")
    expect(main).to_contain_text("Supports movies and individual episodes.")
    main.get_by_role("button",name="Edit Test feed").press("Enter")
    editor=page.get_by_role("dialog",name="Edit Test feed")
    expect(editor.get_by_label("API key",exact=True)).to_have_value("")
    editor.get_by_label("API key",exact=True).fill("bad-replacement")
    editor.get_by_role("button",name="Test connection",exact=True).click()
    expect(editor).to_contain_text("refused its API key")
    editor.get_by_label("API key",exact=True).fill("")
    editor.get_by_role("button",name="Test connection",exact=True).click()
    expect(editor).to_contain_text("Connection verified")
    assert feeds[0]["revision"]==1
    editor.get_by_role("button",name="Live search",exact=True).click()
    editor.get_by_label("Search priority",exact=False).fill("4")
    editor.get_by_label("Tags",exact=False).fill("archive, manual")
    editor.get_by_label("Minimum seeders",exact=False).fill("2")
    editor.get_by_role("button",name="Connection",exact=True).click()
    editor.get_by_label("Enable this indexer").uncheck()
    editor.get_by_role("button",name="Save indexer").press("Enter")
    expect(main.get_by_text("Paused",exact=True).first).to_be_visible()
    main.get_by_role("button",name="Remove Test feed").press("Enter")
    page.get_by_role("dialog").get_by_role("button",name="Remove indexer").press("Enter")
    expect(main.get_by_text("No direct indexers", exact=True)).to_be_visible()
    capture("indexers")
    if width in (390, 1440):
        page.get_by_role("button", name="Add integration").press("Enter")
        page.get_by_role("dialog").get_by_role("button", name="Direct indexer", exact=False).press("Enter")
    else:
        main.get_by_role("button", name="Add indexer", exact=True).press("Enter")
    editor = page.get_by_role("dialog", name="Add direct indexer")
    editor.get_by_label("Provider", exact=True).select_option("private")
    editor.get_by_label("Name", exact=True).fill("Torrenting")
    expect(editor.get_by_label("API key", exact=True)).not_to_be_visible()
    editor.get_by_role("button", name="Save indexer").press("Enter")
    account = page.get_by_role("dialog", name="Edit Torrenting")
    cookie = account.get_by_label("Session cookie", exact=True)
    expect(cookie).to_have_attribute("type", "password")
    cookie.fill("session=expired")
    account.get_by_role("button", name="Test login").press("Enter")
    expect(account).to_contain_text("Tracker session expired")
    cookie.fill("session=fixture")
    account.get_by_role("button", name="Test login").press("Enter")
    expect(account).to_contain_text("Torrenting confirmed your login")
    account.get_by_label("Search freeleech releases only").check()
    account.get_by_role("button", name="Save account").press("Enter")
    expect(account).not_to_be_visible()
    expect(main.get_by_text("Session saved", exact=True)).to_be_visible()
    main.get_by_role("button", name="Edit Torrenting").press("Enter")
    account.get_by_role("button", name="Tracker account", exact=True).click()
    expect(cookie).to_have_value("")
    expect(account.get_by_label("Search freeleech releases only")).to_be_checked()
    account.get_by_label("Remove saved session").check()
    expect(account.get_by_role("button", name="Test login")).to_be_disabled()
    account.get_by_role("button", name="Save account").press("Enter")
    expect(account).not_to_be_visible()
    assert not provider["credentialSet"]
    page.go_back()
    current = page.locator('[data-nav="clients"] > .mq-nav-row a') if width > 900 else nav.locator("[data-role-nav=downloads]")
    expect(current).to_have_attribute("aria-current", "page")
    page.goto(base + f"/settings#tab=integrations&role=downloads&open={ident}")
    expect(page.get_by_role("dialog")).to_contain_text(name)
    # A configured Prowlarr can be used with Native. Exercise a real drawer with a synthetic inventory.
    template = next(i for i in answers["integrations"]["integrations"] if i["group"] == "downloads")
    source = dict(template, id="media-indexers", type="prowlarr", group="indexers", name="Media indexers",
                  role="indexers", configured=True, detail="Indexers configured", version=None, counts={},
                  reads=["Movie and TV search capabilities", "Sync profiles", "Indexer availability"], writes=[], actions=[], jobs=[])
    answers["integrations"]["integrations"].append(source)
    answers["integrations/media-indexers"] = dict(source, settings=[], log=[])
    api_path = "integrations/media-indexers/indexers"
    answers[api_path] = {"connectorId":"media-indexers","statusAvailable":True,"profilesAvailable":True,
        "indexers":[{"id":5,"name":"Movie source","protocol":"torrent","enabled":True,"profileKnown":True,"movies":True,
                     "shows":False,"episodes":False,"automatic":False,"interactive":True,"unavailableUntil":None},
                    {"id":7,"name":"TV source","protocol":"usenet","enabled":True,"profileKnown":True,"movies":False,
                     "shows":True,"episodes":True,"automatic":False,"interactive":False,"unavailableUntil":"2070-01-01T00:00:00Z"}]}
    for i in range(8, 13):
        answers[api_path]["indexers"].append(dict(answers[api_path]["indexers"][0], id=i, name="Archive " + str(i)))
    collect_path = "integrations/media-indexers/collection"
    answers[collect_path] = {"intervalMinutes": 15, "indexers": [
        {"indexer": 5, "name": "Movie source", "coverage": "Overlap observed", "lastSuccess": "2026-12-14T09:00:00Z",
         "nextCheck": "2026-12-14T09:15:00Z", "releases": 120},
        {"indexer": 99, "name": "Old source", "coverage": "Off or paused in the indexer manager", "lastSuccess": None,
         "nextCheck": "2026-12-14T09:15:00Z", "releases": 0}]}
    # Start a fresh page with the new inventory. A same-document navigation
    # can consume the open parameter before a subsequent reload.
    page.goto("about:blank")
    page.goto(base + "/settings#tab=integrations&role=indexers&open=media-indexers")
    region = page.get_by_role("region", name="Prowlarr indexers")
    expect(region.get_by_text("Movie source", exact=True)).to_be_visible()
    expect(region.get_by_text("Season and episode search")).to_be_visible()
    expect(region.get_by_text("Checking indexers…")).to_have_count(0)
    expect(region.get_by_text("Paused until", exact=False)).to_be_visible()
    assert region.evaluate("el => el.scrollWidth <= el.clientWidth + 1")
    search_indexers = region.get_by_role("searchbox")
    search_indexers.fill("Paused")
    expect(region.get_by_text("TV source", exact=True)).to_be_visible()
    expect(region.get_by_text("Movie source", exact=True)).to_have_count(0)
    search_indexers.fill("")
    expect(region.get_by_text("Movie source", exact=True)).to_be_visible()
    capture("indexer-inventory")
    # New releases: the choice of indexers and how often each is read, saved together.
    bar = region.locator("[data-collection]")
    save = bar.get_by_role("button", name="Save", exact=True)
    box = lambda name: region.get_by_role("checkbox", name="New releases from " + name, exact=True)
    expect(box("Movie source")).to_be_checked()
    expect(box("TV source")).not_to_be_checked()
    expect(region.get_by_text("Not in Prowlarr")).to_be_visible()
    expect(region.get_by_text("Off or paused in the indexer manager")).to_be_visible()
    expect(bar).to_contain_text("2 indexers, 96 reads a day each")
    expect(save).to_be_disabled()
    box("Old source").uncheck()
    box("TV source").check()
    bar.get_by_role("combobox").select_option("30")
    expect(bar).to_contain_text("2 indexers, 48 reads a day each")
    sent = []
    def collection(route):
        if route.request.method == "GET":
            return route.fallback()
        sent.append(route.request.post_data_json)
        answers[collect_path] = {"intervalMinutes": 30, "indexers": [
            {"indexer": n, "name": name, "coverage": "Awaiting first collection", "lastSuccess": None, "nextCheck": None, "releases": 0}
            for n, name in ((5, "Movie source"), (7, "TV source"))]}
        return route.fulfill(json=answers[collect_path])
    page.route("**/api/v1/" + collect_path, collection)
    save.click()
    expect(region.get_by_text("Old source", exact=True)).to_have_count(0)
    assert sent == [{"indexers": [5, 7], "known": [5, 99], "intervalMinutes": 30}], sent
    expect(box("TV source")).to_be_checked()
    expect(save).to_be_disabled()
    expect(region.get_by_text("Not read yet").first).to_be_visible()
    bar.get_by_role("button", name="Choose all").click()
    expect(bar).to_contain_text("7 indexers, 48 reads a day each")
    expect(box("Archive 9")).to_be_checked()
    bar.get_by_role("button", name="Choose none").click()
    expect(bar).to_contain_text("New releases are found by searching only")
    expect(save).to_be_enabled()
    assert region.evaluate("el => el.scrollWidth <= el.clientWidth + 1")
    capture("indexer-collection")
    answers[api_path]["indexers"] = []
    region.get_by_role("button", name="Refresh indexers").press("Enter")
    expect(region.get_by_text("No indexers configured in Prowlarr.")).to_be_visible()
    # Jackett beside it says its own name.
    other = dict(source, id="jackett", type="jackett", name="Jackett", reads=["Configured indexers"])
    answers["integrations"]["integrations"].append(other)
    answers["integrations/jackett"] = dict(other, settings=[], log=[])
    answers["integrations/jackett/indexers"] = dict(answers[api_path], connectorId="jackett")
    answers["integrations/jackett/collection"] = {"intervalMinutes": 15, "indexers": []}
    page.goto("about:blank")
    page.goto(base + "/settings#tab=integrations&role=indexers&open=jackett")
    region = page.get_by_role("region", name="Jackett indexers")
    expect(region.get_by_text("No indexers configured in Jackett.")).to_be_visible()
    if width > 900:
        page.goto(base + f"/settings?return=queue#tab=integrations&service={ident}&back=queue&filter=attention&media=movie&search=Fixture")
        back = page.get_by_role("link", name="Back to queue", exact=True)
        expect(back).to_be_visible()
        address = back.get_attribute("href")
        for field in ("tab=queue", "kind=movie", "q=Fixture", "state=attention"):
            assert field in address, address
        page.goto(base + "/settings?return=history#tab=integrations&service=retired-client&back=history&attempt=35")
        expect(page.locator("[data-missing-service]")).to_contain_text("retired-client")
        expect(page.locator(".sv-inspector")).to_be_hidden()
        expect(page.locator('[data-pick][aria-pressed=true]')).to_have_count(0)
        back = page.get_by_role("link", name="Back to history", exact=True)
        assert "delivery=35" in back.get_attribute("href")
        page.locator("[data-pick]").first.click()
        expect(page.locator("[data-missing-service]")).to_be_hidden()
        expect(page.locator(".sv-inspector")).to_be_visible()
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in [int(w) for w in os.environ.get("WIDTHS", "320,390,768,1100,1440,1600,2011").split(",")]:
                check(browser, f"http://127.0.0.1:{server.server_port}", width)
                print(f"{width}px: integration roles, test, sync, deep links and add passed", flush=True)
            browser.close()
        server.shutdown()
