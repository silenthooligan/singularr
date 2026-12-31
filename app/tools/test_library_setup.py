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
    section = dict(binding=binding, revision=2, observedName="Series", choices=choices,
                   discoveredManager="sonarr-second", **options)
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
        if name == "imports/methods":
            # Downloads are on another disk than the shows; the movie folder is with neither.
            into = parse_qs(url.query)["folder"][0]
            linked_ok = into.startswith("/media/movies")
            return route.fulfill(json=[dict(source="/downloads", copy=True, hardlink=linked_ok, symlink=True, move=linked_ok, problem=None),
                                       dict(source="/ripped", copy=True, hardlink=True, symlink=True, move=True, problem=None)])
        if name == "libraries/folders":
            root = "/media/tv" if "kind=show" in url.query else "/media/movies"
            return route.fulfill(json=dict(root=root, visible=True, relative="", children=[], more=False))
        data = {"workspace": dict(name="Test", libraries=libraries, integrations=[]),
                "setup/impact": dict(work=[], claims=[dict(manager="sonarr-second", claims=2, overlapping=0)]),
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
    row.get_by_role("link", name="Switch manager").press("Enter")
    page.locator('[data-target="native"]').press("Enter")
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
    expect(row.locator('[data-switch-library]')).to_be_focused()
    expect(page.locator('.mq-nav a[href="/settings#tab=libraries&library=tv"]')).to_have_count(1)
    row.locator('[data-folders-library]').press("Enter")
    drawer = page.locator(".mq-drawer")
    for text in ("Catalog source", "Search", "Download", "Media server", "Import", "Unknown", "Blocked"):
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
    button.press("Enter")
    form.locator("[data-library-defaults]").click()
    page.get_by_role("button", name="Review switch").click()
    expect(page.locator(".lc-change")).to_contain_text("sonarr-second")
    expect(page.locator(".lc-caution")).to_contain_text("Queue claims across all libraries · 2")
    page.keyboard.press("Escape")
    page.keyboard.press("Escape")
    assert not writes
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
    imports, note = form.locator('[name="importMode"]'), form.locator("[data-import-note]")
    expect(imports).to_have_value("copy")
    copied = note.inner_text()
    said = {copied}
    for method in ("hardlink", "symlink", "move"):
        imports.select_option(method)
        said.add(note.inner_text())
    assert len(said) == 4, said  # Each says what it means for the files.
    imports.select_option("hardlink")
    expect(note).not_to_contain_text("Not possible")
    form.locator("[data-pick]").press("Enter")
    # What the worker cannot do into the folder chosen, and from which one.
    expect(note).to_contain_text("Not possible from /downloads")
    imports.select_option("symlink")
    expect(note).not_to_contain_text("Not possible")
    imports.select_option("hardlink")
    form.locator('[data-plex-folder]').select_option("/catalog/tv")
    page.locator("[data-save-library]").press("Enter")
    page.locator("[data-confirm-manager]").press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("Library changed")
    expect(page.locator("[data-save-library]")).to_be_disabled()
    route, method, body, key = writes[0]
    assert (route, method) == ("libraries", "POST") and key
    assert body == dict(kind="show", plexSource=binding, downloadCategory="series", importMode="hardlink",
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
    page.locator("[data-confirm-manager]").press("Enter")
    expect(page.locator('[data-overview-pick]')).to_have_value("linked")
    expect(page.locator('[data-overview-body]')).to_contain_text("Managed by")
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
    options.update(managers=[dict(id="sonarr", name="TV", profiles=["external"])])
    page.locator('[data-libs] [data-switch-library="linked"]').press("Enter")
    page.get_by_role("button", name="Use Sonarr").press("Enter")
    expect(form.locator('[name="manager"]')).to_have_value("sonarr")
    form.locator('[name="profile"]').select_option("external")
    page.locator('[data-save-library]').click()
    expect(page.locator('.lc-summary')).to_contain_text("Sonarr root folders")
    page.locator('[data-confirm-manager]').press("Enter")
    expect(form.get_by_role("alert")).to_contain_text("Library changed")
    assert writes[-1][:2] == ("libraries/linked", "PATCH")
    restored = writes[-1][2]["definition"]
    assert restored["choices"]["manager"] == "sonarr" and restored["plexSource"] == binding
    assert restored["destinations"] == linked["definition"]["destinations"]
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
    # Ordinary Edit assignment must check the linked section as rigorously as the switch.
    definition["revision"] = film_record["revision"]
    page.locator('[data-configure-library="film"]').click()
    form.locator('[name="mode"]').select_option("native")
    form.locator('[name="profile"]').select_option("standard")
    film_record["discovery"] = dict(state="stale", next="Sync the library again.")
    page.locator("[data-save-library]").click()
    expect(form.get_by_role("alert")).to_contain_text("Sync the library again")
    page.keyboard.press("Escape")
    libraries[1] = show
    show["canConfigure"] = inventory["canCreate"] = False
    page.goto(base + "/settings?restricted=1#tab=libraries&native=tv")
    expect(row).to_be_visible()
    expect(button).to_have_count(0)
    expect(form).to_have_count(0)
    no_sideways(page)
    expect(row.locator('[data-switch-library]')).to_have_count(0)
    assert len(writes) == 5 and not errors, (errors, writes)
    page.close()
    print("Library setup", width, theme, "passed", flush=True)


def round_trip(browser, base, width, theme):
    """Two identically named libraries and services. Change one definition twice."""
    fallback = empty_api({"step": "libraries", "path": "connected", "writes": []})
    managers = [dict(id="radarr-" + key, name="Cinema", profiles=["hd"]) for key in ("a", "b")]
    options = dict(nativeProfiles=["standard"], managers=[])
    destination = dict(root="/movies", relative="features")
    choices = dict(mode="native", displayName="Movies", manager=None, visible=True, profile="standard")
    definition = dict(kind="movie", choices=choices, destinations=[destination], downloadCategory="films")
    saved = dict(definition=definition, revision=5, archived=False, id="movies")
    lib = dict(kind="movie", name="Movies", management="native", canConfigure=True, profile="standard",
               id="movies", ownerDefined=True, roots=["/movies/features"])
    other = dict(lib, id="other", management="connected", manager="radarr-a")
    imported = dict(id="remote", name="Series", manager="sonarr", managerLibrary="remote",
                    canConfigure=False, kind="show")
    inventory = dict(libraries=[lib, other, imported], canCreate=True)
    row = dict(kind="movie", link="unbound", definitionId="movies", identity="active", revision=5, mode="native")
    impact = dict(work=[], claims=[], identities=[], schedules=[])
    reads = [dict(manager="radarr-a", library="films", kind="movie")]
    comparisons = []
    writes = []

    def api(route):
        req = route.request
        key = urlsplit(req.url).path.removeprefix("/api/v1/")
        if req.method != "GET":
            assert (req.method, key) == ("PATCH", "libraries/movies")
            payload = req.post_data_json
            assert payload["revision"] == saved["revision"]
            changed = payload["definition"]
            assert changed["destinations"] == [destination] and changed["downloadCategory"] == "films"
            c = changed["choices"]
            writes.append(c)
            lib.update(management=c["mode"], profile=c["profile"], manager=c["manager"],
                       managerLibrary="films" if c["manager"] else None)
            saved.update(definition=changed, revision=saved["revision"] + 1)
            row.update(revision=saved["revision"], mode=c["mode"], manager=c["manager"])
            return route.fulfill(json=saved)
        if key == "setup/comparison":
            comparisons.append(parse_qs(urlsplit(req.url).query))
            return route.fulfill(status=409, json={})
        data = {"libraries": inventory, "libraries/movies": saved, "setup/impact": impact, "setup/managers": reads,
                "libraries/readiness": dict(records=[row]), "libraries/options": dict(
                    movie=options, show=dict(managers=[], nativeProfiles=["series"]), plexSources=[]),
                "libraries/folders": dict(root="/movies", relative="", visible=True, children=["features"]),
                "workspace": dict(libraries=inventory["libraries"], integrations=managers, name="Test")}
        return route.fulfill(json=data[key]) if key in data else fallback(route)

    page, errors = open_page(browser, width, api)
    page.emulate_media(color_scheme=theme)
    page.set_default_timeout(5000)
    page.goto(base + "/settings#tab=libraries")
    select = page.locator('[data-libs] [data-switch-library="movies"]')
    remote = page.locator('[data-switch-library="remote"]')
    remote.click()
    expect(page.locator(".lc-choice")).to_contain_text("separate library")
    page.locator('[data-target="create"]').click()
    expect(page.locator("#library-configuration")).to_contain_text("New Shows library")
    expect(page.locator('[name="mode"]')).to_have_value("native")
    page.keyboard.press("Escape")
    select.press("Enter")
    expect(page.get_by_role("link", name="Connect Radarr")).to_have_attribute("href", "#tab=integrations&configure=radarr")
    page.keyboard.press("Escape")
    expect(select).to_be_focused()
    options["managers"] = [dict(managers[0], profiles=[])]
    select.press("Enter")
    expect(page.locator(".lc-choice")).to_contain_text("Target → Manager profiles")
    page.keyboard.press("Escape")
    options["managers"] = managers
    select.press("Enter")
    go = page.get_by_role("button", name="Use Radarr")
    expect(go).to_be_visible()
    expect(page.locator(".lc-choice")).to_contain_text("Built in")
    capture(page, "switch-manager-" + theme, width)
    go.press("Enter")
    form = page.locator("#library-configuration")
    manager = form.locator('[name="manager"]')
    expect(manager).to_have_value("")
    manager.select_option(label="Cinema · radarr-b")
    form.locator('[name="profile"]').select_option("hd")
    review = page.get_by_role("button", name="Review switch")
    page.set_viewport_size(dict(width=900, height=900))
    del impact["work"]
    review.click()
    expect(page.locator(".lc-caution")).to_contain_text("Queue check unavailable")
    expect(page.locator("[data-confirm-manager]")).to_have_count(0)
    page.keyboard.press("Escape")
    assert not writes
    page.set_viewport_size(dict(width=width, height=900))
    impact["work"] = [dict(library="movies", imports=1, unsettledGrabs=0, activeDownloads=1)]
    review.press("Enter")
    expect(page.locator(".lc-caution")).to_contain_text("Finish pending work first")
    confirm = page.locator("[data-confirm-manager]")
    expect(confirm).to_have_count(0)
    page.keyboard.press("Escape")
    expect(review).to_be_focused()
    impact["work"][0]["library"] = "other"
    review.click()
    expect(page.locator(".lc-change")).to_contain_text("Cinema · radarr-b")
    expect(confirm).to_have_text("Switch to Radarr")
    page.keyboard.press("Escape")
    assert not writes
    expect(manager).to_have_value("radarr-b")
    review.click()
    confirm.click()
    expect(select).to_be_visible()
    expect(page.locator('[data-libs] tr[data-id="movies"]')).to_contain_text("radarr-b")
    expect(page.locator('[data-libs] tr[data-id="movies"]')).not_to_contain_text("Singularr library")
    assert writes == [dict(choices, mode="connected", profile="hd", manager="radarr-b")]
    page.locator('[data-select-library][href$="library=movies"]').click()
    page.locator('[data-overview] [data-switch-library="movies"]').click()
    compare = page.locator("[data-compare-library]")
    compare.click()
    expect(page.locator("[data-compare-host]")).to_contain_text("selected manager library is unavailable")
    expect(page.locator("[data-compare-manager]")).to_have_count(0)
    assert not comparisons
    page.keyboard.press("Escape")
    reads.append(dict(manager="radarr-b", library="films", kind="movie"))
    compare.click()
    expect(page.locator("[data-compare-body]")).to_contain_text("Comparison unavailable")
    assert comparisons == [dict(manager=["radarr-b"], library=["films"])]
    page.keyboard.press("Escape")
    page.locator('[data-target="native"]').click()
    expect(form.locator('[name="profile"]')).to_have_value("")
    form.locator('[name="profile"]').select_option("standard")
    expect(form.locator("[data-destinations]")).to_contain_text("/movies/features")
    expect(form.locator('[name="downloadCategory"]')).to_have_value("films")
    review.click()
    expect(confirm).to_have_text("Switch to Singularr")
    expect(page.locator(".lc-summary")).to_contain_text("/movies/features")
    no_sideways(page)
    capture(page, "review-manager-" + theme, width)
    confirm.click()
    expect(page.locator(".lo-owner h2")).to_have_text("Singularr")
    assert len(writes) == 2 and writes[-1] == choices and not errors, (errors, writes)
    page.close()
    print("Manager round trip", width, theme, "passed", flush=True)


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server, sync_playwright() as p:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        for width in map(int, os.getenv("WIDTHS", "1280,1366,1440,1600,1920").split(",")):
            for theme in ("light", "dark"):
                exercise(browser, f"http://127.0.0.1:{server.server_port}", width, theme)
                round_trip(browser, f"http://127.0.0.1:{server.server_port}", width, theme)
        browser.close()
        server.shutdown()
