"""Exercise library-specific next actions with isolated service responses."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_native_first import QuietFiles, QuietServer, capture, native_installation, no_sideways, open_page, with_clients


def exercise(browser, base, width, theme, observe=None):
    data = with_clients(native_installation(), [("qbittorrent", "act")])
    movies = dict(id="films", name="Movies", kind="movie", management="native", ownerDefined=True,
                  sourceLibrary="plex-films", canConfigure=True, profile="standard", plexKey="2",
                  roots=["/media/" + "feature-" * 20 + "films"])
    shows = dict(id="series", name="Shows", kind="show", management="connected", manager="sonarr", managerLibrary="external-seven",
                 plexKey="7", locations=["/shows"], profile="series", canConfigure=False)
    second = dict(movies, id="second", sourceLibrary="plex-second", name="Second series", kind="show", plexKey="9")
    data["libraries"] = dict(libraries=[movies, shows, second], canCreate=True)
    data["workspace"]["libraries"] = [movies, shows, second]
    services = data["integrations"]["integrations"]
    manager = dict(id="sonarr", name="Series manager", type="sonarr", group="catalog", configured=True, state="ok")
    services.append(manager)
    ready = dict(state="ready", next="Choose a title.")
    film = dict(definitionId="films", revision=7, kind="movie", mode="native", identity="active",
                sourceLibrary="plex-films", link="matched", observed=dict(section="2", source="plex", machine="home", kind="movie"), search=ready,
                discovery=ready, monitoring=ready, processing=dict(state="disabled", reason="processingOptional"),
                submission=dict(torrent=ready, usenet=dict(state="blocked",reason="clientMissing")),
                **{"import": dict(state="unknown", reason="placementUnverified")})
    show = dict(sourceLibrary="series", kind="show", mode="connected", identity="sectionOnly", link="matched",
                observed=dict(section="7", source="plex", machine="home", kind="show"), manager="sonarr", search=dict(state="delegated"))
    second_row = dict(film,definitionId="second",sourceLibrary="plex-second",kind="show",
                      observed=dict(section="9", source="plex", machine="home", kind="show"))
    data["libraries/readiness"] = dict(records=[film,show,second_row])
    data["titles"] = dict(items=[], total=0)
    feed = dict(protocol="torznab", acceptsKind=True, configuredForSearch=True, enabled=True)
    visible = dict(visible=True, stale=False, pathReported=True)
    client = dict(completedRoot=dict(visible,observer="qbittorrent",visible=None), protocol="torrent", selected=True, callerGranted=True, serviceGranted=True, adds=True,
                  client=dict(service="qbittorrent", state="observed"))
    native = dict(workspaceDownloads=dict(visible,observer="Singularr"), sources=[feed], clients=[client], workerConfigured=True, placementGranted=True,
                  downloadRootConfigured=True, destinations=[dict(mountMatches=True)])
    data["libraries/films/routes"] = dict(library=film, native=native)
    data["libraries/second/routes"] = dict(library=second_row, native=native)
    data["library/subtitles"] = dict(library="films", files=[dict(readable=True,server=[],folder=dict(tracks=[])),
        dict(readable=False)], more=True)
    receipt = dict(libraryId="films", kind="movie", tmdbId=10, title="Harbor Light", act=42, importState="failed")
    data["activity/deliveries"] = dict(items=[receipt],total=1)
    denied = set()
    reads, writes = [], []

    def api(route):
        url = urlsplit(route.request.url)
        key = url.path.removeprefix("/api/v1/")
        if route.request.method != "GET":
            writes.append(key)
            return route.fulfill(status=403, json={})
        reads.append(key)
        if key == "libraries/films/routes":
            assert url.query in ("revision=7&processing=true", "revision=7")
        if key == "titles":
            assert parse_qs(url.query)["library"] == ["external-seven"]
        if key == "activity/deliveries":
            library = parse_qs(url.query)["library"]
            if library == ["second"]:
                return route.fulfill(json=dict(items=[],total=0))
            assert library == ["films"]
        if key in denied:
            return route.fulfill(status=403, json={})
        return route.fulfill(json=data.get(key, {}))

    page, errors = open_page(browser, width, api)
    page.set_default_timeout(6500)
    page.emulate_media(color_scheme=theme)
    if observe:
        observe(page, base, movies["roots"][0])
        assert not errors, errors
        page.close()
        return
    page.goto(base + "/settings#tab=libraries&library=films")
    body = page.locator("[data-overview-body]")
    select = page.locator("[data-overview-pick]")
    action = body.locator(".lo-next a")
    refresh = page.locator("[data-overview-refresh]")
    nav = page.locator(".mq-nav")
    expect(action).to_have_attribute("href", "/activity#tab=history&delivery=42")
    expect(body).to_contain_text("1 missing · 1 unknown")
    expect(body).to_contain_text("Off · optional")
    expect(body).to_contain_text(movies["roots"][0])
    expect(nav.locator('[data-nav="overview"],[data-nav="folders"]')).to_have_count(0)
    expect(nav.locator('[data-nav="settings"] .mq-nav-item')).to_have_attribute("aria-current","page")
    expect(body.locator(".lo-owner h2")).to_have_text("Singularr")
    expect(page.locator("[data-libs]")).to_contain_text("Read-only")
    no_sideways(page)
    capture(page, "library-overview-" + theme, width)
    select.focus()
    select.press("ArrowDown")
    select.press("Enter")
    expect(action).to_have_text("Check library")
    expect(action).to_have_attribute("href","#tab=integrations&view=paths&check=series")
    expect(body).to_contain_text("Sonarr handles")
    expect(body).not_to_contain_text("Harbor Light")
    assert "libraries/series/routes" not in reads
    action.press("Enter")
    expect(page.locator("[data-results]")).to_contain_text("No titles listed")
    page.go_back()
    expect(select).to_have_value("series")
    services.remove(manager)
    refresh.press("Enter")
    expect(action).to_have_attribute("href","#tab=integrations&role=catalog")
    services.append(manager)
    manager["state"]="down"
    refresh.press("Enter")
    expect(action).to_have_attribute("href","#tab=integrations&role=catalog&open=sonarr")
    page.go_back()
    expect(select).to_have_value("films")
    expect(body).to_contain_text("Harbor Light")
    expect(body.get_by_role("link",name="Wanted")).to_have_attribute("href","/activity#tab=wanted&kind=movie&backlogLibrary=films")
    native["workspaceDownloads"]["visible"]=False
    refresh.press("Enter")
    expect(body).to_contain_text("folder is not visible")
    native["workspaceDownloads"]["visible"]=True
    expect(body).to_contain_text("client reports its path")
    client["completedRoot"]["visible"]=False
    refresh.press("Enter")
    expect(body).to_contain_text("folder is not visible")
    client["completedRoot"]["visible"]=None
    client["completedRoot"]["stale"]=True
    refresh.press("Enter")
    expect(body).to_contain_text("check is stale")
    client["completedRoot"]["stale"]=False
    hold = dict(state="blocked", reason="restoreHold")
    film["submission"]["torrent"]=hold
    refresh.press("Enter")
    expect(action).to_have_text("Review restore")
    film["submission"]["torrent"]=ready
    feed["enabled"]=False
    refresh.press("Enter")
    expect(action).to_have_attribute("href","#tab=indexers&library=films")
    action.press("Enter")
    expect(page.locator("[data-ar-library]")).to_have_value("films")
    page.go_back()
    expect(select).to_have_value("films")
    feed.update(enabled=True, protocol="newznab")
    refresh.press("Enter")
    expect(action).to_have_attribute("href","#tab=integrations&role=downloads&library=films")
    feed["protocol"]="torznab"
    film["import"] = dict(reason="workerMissing", state="blocked")
    refresh.press("Enter")
    expect(body).to_contain_text("separate placement service")
    expect(action).to_have_attribute("href","#tab=folders&library=films")
    film["search"]=dict(reason="profileUnavailable", state="blocked")
    refresh.press("Enter")
    expect(action).to_have_attribute("href","/rules#tab=profiles&profile=standard")
    film["search"]=ready
    data["libraries/films/routes"]["library"]=dict(film,revision=12)
    refresh.press("Enter")
    expect(body).to_contain_text("saved route changed")
    denied.add("libraries/readiness")
    refresh.press("Enter")
    expect(body).to_contain_text("Library checks are unavailable")
    denied.clear()
    data["libraries/films/routes"]["library"]=dict(film,observed=dict(film["observed"],machine="other"))
    refresh.press("Enter")
    expect(body).to_contain_text("Library settings changed")
    expect(body).not_to_contain_text("Harbor Light")
    receipt["availableAt"]="2026-12-20T00:00:00Z"
    film["import"]=dict(state="unknown", reason="placementUnverified")
    data["libraries/films/routes"]["library"]=film
    denied.add("activity/deliveries")
    refresh.press("Enter")
    expect(body).to_contain_text("History unavailable")
    denied.clear()
    refresh.press("Enter")
    expect(action).to_have_text("Check library")
    expect(body).to_contain_text("Library checks passed")
    select.select_option("second")
    expect(body.get_by_role("link",name="Wanted")).to_have_attribute("href","/activity#tab=wanted&kind=show&seriesLibrary=second")
    expect(body).to_contain_text("No deliveries reported")
    manager["state"]="ok"
    shows["managerLibrary"]=None
    page.goto(base + "/settings#tab=libraries&library=series")
    page.reload()
    expect(action).to_have_text("Review assignment")
    expect(body.get_by_role("link",name="Check library")).to_have_count(0)
    page.add_style_tag(content="html { font-size: 125% !important }")
    no_sideways(page)
    assert not errors and not writes, (errors, writes)
    page.close()
    print("Library overview", width, theme, "passed", flush=True)


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server, sync_playwright() as p:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        for width in map(int, os.getenv("WIDTHS", "1280,1366,1440,1600,1920").split(",")):
            for theme in ("light", "dark"):
                exercise(browser, f"http://127.0.0.1:{server.server_port}", width, theme)
        browser.close()
        server.shutdown()
