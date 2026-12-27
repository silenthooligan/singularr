"""Desktop library setup with disposable API responses. Only local definition saves are allowed."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_native_first import QuietFiles, QuietServer, capture, empty_api, no_sideways, open_page


def exercise(browser, base, width, theme):
    state = {"step": "libraries", "path": "native", "writes": []}
    fallback = empty_api(state)
    writes, delayed = [], []
    linked = {}
    hold_options = False
    create = False
    binding = dict(source="plex", machine="server-b", section="1", kind="show")
    twin = dict(binding, machine="server-a", source="remote")
    movie = dict(source="plex", machine="server-b", section="2", kind="movie")
    options = dict(managers=[], nativeProfiles=["standard"])
    choices = dict(displayName=None, mode="connected", manager="sonarr", profile="external", visible=False)
    section = dict(binding=binding, revision=2, observedName="Series", choices=choices, **options)
    show = dict(id="tv", name="Series", kind="show", plexKey="1", manager="sonarr", management="connected",
                canConfigure=True, sidebarHidden=False, locations=["/catalog/tv"])
    films = dict(id="film", name="Movies", kind="movie", ownerDefined=True, sourceLibrary="old",
                 canConfigure=True, management="native", plexKey="2", roots=["/media/movies"], configured=True)
    definition = dict(id="film", revision=4, archived=False,
                      definition=dict(kind="movie", choices=dict(mode="native", displayName="Movies",
                                                                profile="standard", visible=True),
                                      plexSource=movie, destinations=[dict(root="/media/movies", relative="")],
                                      downloadCategory="films"))
    sources = [dict(name="Series", binding=b, locations=["/catalog/tv"]) for b in (twin, binding)]
    sources.append(dict(name="Movies", binding=movie, linkedLibrary="film", locations=["/media/movies"]))
    ready = dict(state="ready", next="Select a title.")
    blocked = dict(state="blocked", next="Check library settings.")
    checks = dict(search=blocked, submission=dict(torrent=ready, usenet=blocked),
                  discovery=dict(state="unknown", next="Check the server."), **{"import": blocked})
    record = dict(kind="show", sourceLibrary="tv", observed=binding, definitionId=None, revision=None,
                  link="matched", identity="sectionOnly", **checks)
    film_record = dict(kind="movie", sourceLibrary="old", observed=movie, definitionId="film", revision=4,
                       link="matched", identity="active", **checks)
    libraries = [dict(show, id="tv-other", locations=["/other"]), show, films]
    inventory = dict(libraries=libraries, canCreate=True)

    def api(route):
        req = route.request
        url = urlsplit(req.url)
        name = url.path.removeprefix("/api/v1/")
        if req.method != "GET":
            expected = parse_qs(url.query)
            source, revision = ("old", 0) if name == "libraries/film" else ("tv", section["revision"])
            if name == "libraries/film" and not expected:
                saved = req.post_data_json["definition"]
                assert saved["destinations"] == definition["definition"]["destinations"]
                assert saved["downloadCategory"] == "films"
                assert saved["choices"]["mode"] == "connected"
                return route.fulfill(status=409, json={"detail":"Checked retained settings."})
            assert expected == dict(sourceLibrary=[source], sourceRevision=[str(revision)]), expected
            writes.append((name, req.method, req.post_data_json, req.headers.get("idempotency-key")))
            if create and name == "libraries" and req.method == "POST":
                linked.update(id="linked", definition=req.post_data_json, revision=1, archived=False)
                libraries[1] = dict(show, id="linked", ownerDefined=True, sourceLibrary="tv",
                                    management="native", manager=None, configured=True, roots=["/media/tv"])
                sources[1]["linkedLibrary"] = "linked"
                record.update(identity="active", definitionId="linked", revision=1)
                return route.fulfill(status=201, json=linked)
            return route.fulfill(status=409, json={"detail": "Library changed. Reload libraries."})
        if name == "libraries/options" and hold_options:
            delayed.append(route)
            return
        if name == "libraries/folders":
            root = "/media/tv" if "kind=show" in url.query else "/media/movies"
            return route.fulfill(json=dict(root=root, visible=True, relative="", children=[], more=False))
        data = {"workspace": dict(name="Test", libraries=libraries, integrations=[]),
                "libraries": inventory, "libraries/readiness": dict(records=[record, film_record]),
                "libraries/tv/configuration": section, "libraries/film": definition,
                "libraries/linked": linked, "libraries/old/configuration": dict(binding=movie, revision=0),
                "libraries/options": dict(movie=options, show=options, plexSources=sources, downloadClients=[])}
        return route.fulfill(json=data[name]) if name in data else fallback(route)

    page, errors = open_page(browser, width, api)
    page.emulate_media(color_scheme=theme)
    page.add_init_script("""const send = window.fetch;
        window.fetch = (url, init) => {
            if (String(url).endsWith('/libraries/readiness') && !init?.signal)
                throw new Error('Library check requires a timeout');
            return send(url, init);
        };""")
    page.set_default_timeout(4500)
    page.goto(base + "/setup")
    row = page.locator('[data-libs] tr[data-id="tv"]')
    expect(row).to_contain_text("Folders in")
    folder_url = "/settings?from=setup&step=libraries#tab=folders"
    expect(row.get_by_role("link", name="Folders")).to_have_attribute("href", folder_url + "&library=tv")
    expect(page.locator("[data-storage-route]")).to_have_attribute("href", folder_url)
    expect(page.locator('.st-folder-actions > a').filter(has_text="Library folders")).to_have_attribute("href", folder_url)
    row.get_by_role("link", name="Use Singularr").press("Enter")
    form = page.locator("#library-configuration")
    expect(form.locator('[name="displayName"]')).to_have_value("Series")
    expect(form).to_contain_text("Another library has this name")
    expect(form.locator('[name="plexSource"]')).to_be_disabled()
    assert "server-b" in form.locator('[name="plexSource"]').input_value()
    expect(form.locator('[name="visible"]')).not_to_be_checked()
    expect(form.locator('[name="profile"]')).to_have_value("")
    expect(form.locator('[name="downloadCategory"]')).to_be_visible()
    form.locator('[data-pick]').press("Enter")
    form.locator('[data-plex-folder]').select_option("/catalog/tv")
    no_sideways(page)
    capture(page, "guided-library-" + theme, width)
    page.keyboard.press("Escape")
    button = row.locator("[data-configure-library]")
    expect(button).to_be_focused()
    expect(page.locator('.mq-nav a[href="/settings#tab=libraries&library=tv"]')).to_have_count(1)
    row.locator('[data-folders-library]').press("Enter")
    drawer = page.locator(".mq-drawer")
    for text in ("Catalog source", "Search", "Download", "Plex confirmation", "Import", "Unknown", "Blocked"):
        expect(drawer.locator("[data-library-checks]")).to_contain_text(text)
    drawer.locator("[data-native-library]").press("Enter")
    expect(form).to_be_visible()
    page.keyboard.press("Escape")
    expect(drawer.locator("[data-native-library]")).to_be_focused()
    page.keyboard.press("Escape")
    expect(row.locator('[data-folders-library]')).to_be_focused()
    capture(page, "mixed-libraries-" + theme, width)
    if width == 1280:
        row.locator("[data-folders-library]").press("Enter")
        hold_options = True
        with page.expect_request("**/libraries/options"):
            drawer.locator("[data-native-library]").press("Enter")
        page.keyboard.press("Escape")
        page.locator('[data-folders-library="film"]').press("Enter")
        expect(drawer.get_by_role("heading", name="Movies")).to_be_visible()
        hold_options = False
        delayed.pop().fulfill(status=403, json={})
        page.wait_for_load_state("networkidle")
        expect(page.locator("[role=dialog]")).to_have_count(1)
        page.keyboard.press("Escape")
    page.locator("[data-add-library]").press("Enter")
    expect(form.locator('[name="kind"]')).to_be_enabled()
    page.keyboard.press("Escape")
    record["link"] = "ambiguous"
    button.press("Enter")
    form.locator("[data-native-library]").press("Enter")
    expect(page.locator("[data-reload-libraries]")).to_be_visible()
    page.keyboard.press("Escape")
    record["link"] = "matched"
    sources[1]["linkedLibrary"] = "different"
    button.press("Enter")
    form.locator("[data-native-library]").press("Enter")
    expect(page.locator("[data-reload-libraries]")).to_be_visible()
    page.keyboard.press("Escape")
    del sources[1]["linkedLibrary"]
    button.press("Enter")
    form.locator("[data-native-library]").press("Enter")
    form.locator('[name="profile"]').select_option("standard")
    form.locator('[name="downloadCategory"]').fill("series")
    page.locator("[data-save-library]").press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("destination")
    form.locator("[data-pick]").press("Enter")
    form.locator('[data-plex-folder]').select_option("/catalog/tv")
    record["discovery"] = dict(state="stale", reason="sectionNotListed", next="Review the latest server listing.")
    page.locator("[data-save-library]").press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("latest server listing")
    expect(form.get_by_role("button", name="Reload configuration")).to_be_focused()
    page.keyboard.press("Escape")
    button.press("Enter")
    form.locator("[data-native-library]").press("Enter")
    expect(page.locator("[data-reload-libraries]")).to_be_visible()
    page.keyboard.press("Escape")
    record.update(discovery=checks["discovery"])
    button.press("Enter")
    form.locator("[data-native-library]").press("Enter")
    form.locator('[name="profile"]').select_option("standard")
    form.locator("[data-pick]").press("Enter")
    section["revision"] += 1
    page.locator("[data-save-library]").press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("changed")
    assert not writes
    page.keyboard.press("Escape")
    button.press("Enter")
    form.locator("[data-native-library]").press("Enter")
    form.locator('[name="profile"]').select_option("standard")
    form.locator('[name="downloadCategory"]').fill("series")
    form.locator("[data-pick]").press("Enter")
    form.locator('[data-plex-folder]').select_option("/catalog/tv")
    page.locator("[data-save-library]").press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("Library changed")
    expect(page.locator("[data-save-library]")).to_be_disabled()
    route, method, body, key = writes[0]
    assert (route, method) == ("libraries", "POST") and key
    assert body == dict(kind="show", plexSource=binding, downloadCategory="series",
                        choices=dict(displayName="Series", mode="native", manager=None, profile="standard", visible=False),
                        destinations=[dict(root="/media/tv", relative="", plexFolder="/catalog/tv")])
    page.keyboard.press("Escape")
    page.locator('[data-native-library="film"]').press("Enter")
    expect(form.locator('[name="downloadCategory"]')).to_have_value("films")
    expect(form.locator('[name="profile"]')).to_have_value("standard")
    page.locator("[data-save-library]").press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("Library changed")
    assert writes[1][:2] == ("libraries/film", "PATCH") and writes[1][2]["revision"] == 4
    page.keyboard.press("Escape")
    definition["revision"] += 1
    page.locator('[data-native-library="film"]').press("Enter")
    expect(page.locator("[data-reload-libraries]")).to_be_visible()
    page.keyboard.press("Escape")
    row.locator('[data-configure-library]').press("Enter")
    assert form.locator('[name="mode"] option[value="native"]').evaluate("option => option.disabled")
    form.locator('[data-native-library]').press("Enter")
    expect(form.locator('[name="plexSource"]')).to_be_disabled()
    page.keyboard.press("Escape")
    create = True
    button.press("Enter")
    form.locator("[data-native-library]").press("Enter")
    form.locator('[name="profile"]').select_option("standard")
    form.locator("[data-pick]").press("Enter")
    form.locator('[data-plex-folder]').select_option("/catalog/tv")
    form.locator('[name="visible"]').check()
    page.locator("[data-save-library]").press("Enter")
    expect(page.locator('[data-overview-pick]')).to_have_value("linked")
    expect(drawer.get_by_role("heading", name="Series", exact=True)).to_be_visible()
    page.keyboard.press("Escape")
    link = page.locator('.mq-nav a[href="/settings#tab=libraries&library=linked"]')
    group = link.locator('xpath=ancestor::*[.//button[@data-nav-toggle]][1]')
    toggle = group.locator("[data-nav-toggle]").first
    if not link.is_visible():
        toggle.press("Enter")
    link.press("Enter")
    expect(page.locator('[data-overview-pick]')).to_have_value("linked")
    page.locator('[data-all-libraries]').press("Enter")
    returning = page.locator('[data-select-library][href="#tab=libraries&library=linked"]')
    expect(returning).to_be_focused()
    returning.press("Enter")
    expect(page.locator('[data-overview-pick]')).to_be_focused()
    page.locator('[data-all-libraries]').press("Enter")
    expect(returning).to_be_focused()
    page.locator('[data-libs] [data-native-library="linked"]').press("Enter")
    expect(form.locator('[name="profile"]')).to_have_value("standard")
    page.locator("[data-save-library]").press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("Library changed")
    assert [w[:2] for w in writes[2:]] == [("libraries", "POST"), ("libraries/linked", "PATCH")]
    page.keyboard.press("Escape")
    options.update(managers=[dict(id="radarr", name="Cinema", profiles=["hd"])])
    films.update(manager="radarr", management="connected")
    definition["definition"]["choices"].update(manager="radarr",mode="connected",profile="hd")
    page.goto(base + "/settings?manager=radarr#tab=libraries")
    page.locator('[data-configure-library="film"]').click()
    expect(form.locator('[data-library-folders]')).to_be_hidden()
    form.locator('[name="displayName"]').fill("Renamed movies")
    page.locator("[data-save-library]").click()
    expect(form.get_by_role("alert")).to_contain_text("Checked retained settings")
    page.keyboard.press("Escape")
    libraries[1] = show
    show["canConfigure"] = inventory["canCreate"] = False
    page.goto(base + "/settings?restricted=1#tab=libraries&native=tv")
    expect(row).to_be_visible()
    expect(button).to_have_count(0)
    expect(form).to_have_count(0)
    no_sideways(page)
    assert len(writes) == 4 and not errors, (errors, writes)
    page.close()
    print("Library setup", width, theme, "passed", flush=True)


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
