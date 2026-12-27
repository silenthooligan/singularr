"""Desktop manager folders. Only the fixture can receive a write."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_native_first import QuietFiles, QuietServer, capture, native_installation, no_sideways, open_page


def exercise(browser, base, width, theme):
    data = native_installation()
    library = dict(id="movies", kind="movie", name="Films", management="connected",
                   manager="radarr-hd", canConfigure=True, locations=["/plex"], roots=["/old"])
    data["libraries"] = dict(libraries=[library], canCreate=True)
    data["libraries/movies/configuration"] = dict(
        nativeProfiles=[], choices=dict(mode="connected", manager="radarr-hd", displayName="Films"),
        managers=[dict(id=m, name="Cinema", profiles=["hd"]) for m in ("radarr-hd","radarr-4k")])
    second = dict(library, id="other", manager="radarr-4k")
    data["workspace"]["libraries"] = [library, second, dict(library, id="local", management="native", manager=None),
                                      dict(library, id="archive", management="catalog", manager=None)]
    data["workspace"]["integrations"] = [dict(id=i, type="radarr", name="Cinema", configured=True)
                                           for i in ("radarr-hd", "radarr-4k")]
    data["metadata/titles/movie/22"] = dict(id="movie-22", tmdb=22, kind="movie", title="Harbor Light",
                                            library=dict(manager="radarr-hd", state="missing", editions=[]))
    data["integrations"]["integrations"].append(dict(id="radarr-hd", name="Cinema", type="radarr",
                                                     group="catalog", configured=True, state="ok"))
    roots = [dict(path="/old", accessible=True)]
    writes = []
    grant = False
    movie = dict(tmdb=22, title="Harbor Light", path="/old/Harbor Light", root="/old")

    def api(route):
        request = route.request
        key = urlsplit(request.url).path.removeprefix("/api/v1/")
        if request.method == "GET" and key == "libraries/folders":
            return route.fulfill(json=dict(root="/mnt",relative="",visible=True,children=[],more=False))
        if request.method == "GET":
            return route.fulfill(json=data.get(key, {}))
        assert request.method == "POST" and key.startswith("manager-folders/radarr-hd/")
        payload = request.post_data_json
        path = payload.get("path")
        if key.endswith("/save"):
            assert grant and payload["confirm"] and payload["revision"] == "rev"
            writes.append(payload)
            if len(writes) == 1:
                return route.fulfill(status=409, json={})
            if payload.get("tmdb") == 22:
                movie.update(path=path + "/Harbor Light", root=path)
            else:
                roots.append(dict(path=path, accessible=True))
        return route.fulfill(json=dict(manager="radarr-hd", kind="radarr", name="Cinema", roots=roots,
                                       canRegister=grant, canAssign=grant, revision="rev",
                                       movie=movie if payload.get("tmdb") else None,
                                       children=["/media", "/old"] if path == "" else [], parent=""))

    page, errors = open_page(browser, width, api)
    page.set_default_timeout(5000)
    page.emulate_media(color_scheme=theme)
    page.goto(base + "/settings#tab=libraries")
    start = page.get_by_role("button", name="Radarr folders")
    expect(start).to_be_visible()
    sidebar = page.locator('.mq-nav .mq-library-name small')
    expect(sidebar).to_have_text(["Radarr · Cinema · radarr-hd", "Radarr · Cinema · radarr-4k",
                                  "Singularr · setup incomplete", "Catalog only"])
    expect(page.locator('.mq-nav-item[aria-label="Films · Radarr · Cinema · radarr-4k"]')).to_have_attribute(
        "href", "/movies?library=other")
    capture(page, "library-list-" + theme, width)
    page.get_by_role("button", name="Edit assignment").press("Enter")
    manager = page.locator('#library-configuration select[name="manager"]')
    expect(manager).to_have_value("radarr-hd")
    manager.select_option(label="Cinema · radarr-4k")
    expect(manager).to_have_value("radarr-4k")
    manager.select_option(label="Cinema · radarr-hd")
    page.keyboard.press("Escape")
    expect(manager).not_to_be_visible()
    start.press("Enter")
    pane = page.locator("[data-manager-folders]")
    expect(pane).to_contain_text("Read-only")
    pane.locator("[data-mf=browse]").click()
    pane.locator("[data-mf=child-0]").click()
    expect(pane.locator("[data-mf=register]")).to_have_count(0)
    page.keyboard.press("Escape")
    expect(start).to_be_focused()
    grant = True
    start.press("Enter")
    for attempt in range(2):
        pane.locator("[data-mf=browse]").press("Enter")
        pane.get_by_role("searchbox").fill("media")
        expect(pane.locator("button.mf-row:visible")).to_have_count(1)
        pane.locator("[data-mf=child-0]").press("Enter")
        pane.locator("[data-mf=register]").press("Enter")
        expect(pane).to_contain_text("No files move")
        assert len(writes) == attempt
        pane.locator("[data-mf=save]").press("Enter")
        if attempt == 0:
            expect(pane.get_by_role("alert")).to_contain_text("Radarr changed")
            pane.locator("[data-mf=refresh]").click()
    expect(pane).to_contain_text("Verified in Radarr · /media")
    page.keyboard.press("Escape")
    for scope in ("&library=other", "&library=local", "&library=archive", "&library=gone", ""):
        page.goto(base + "/title?id=movie-22" + scope)
        expect(page.locator("#secnav")).to_be_attached()
        expect(page.locator("[data-radarr-folder]")).to_have_count(0)
    page.goto(base + "/title?id=movie-22&library=movies")
    change = page.get_by_role("button", name="Change movie folder")
    expect(change).to_be_visible()
    discovered = dict(library, plexKey="2", ownerDefined=False)
    del discovered["management"]
    data["workspace"]["libraries"] = [discovered]
    page.reload()
    expect(page.locator('.mq-nav a[href="/movies?library=movies"]').first).to_be_attached()
    change.click()
    pane.locator("[data-mf=root-1]").click()
    expect(pane).to_contain_text("/media/Harbor Light")
    capture(page, "movie-folder-" + theme, width)
    no_sideways(page)
    pane.locator("[data-mf=save]").click()
    expect(pane).to_contain_text("Verified in Radarr · /media")
    assert len(writes) == 3 and writes[2]["tmdb"] == 22 and not errors, (writes, errors)
    page.keyboard.press("Escape")
    page.goto(base + "/settings#tab=libraries")
    expect(start).to_be_visible()
    page.evaluate("""() => {
        const row = document.createElement('div');
        row.dataset.rowitem = '';
        row.innerHTML = '<input data-col="root"><input data-col="cache">';
        document.body.append(row);
        MQ.pickSettingFolder(row.firstChild);
    }""")
    picker = page.locator("[data-settings-picker]")
    picker.get_by_text("Cinema · radarr-hd").click()
    picker.get_by_text("/media",exact=True).click()
    expect(page.locator('[data-col="root"]')).to_have_value("/media")
    page.evaluate("""MQ.pickSettingFolder(document.querySelector('[data-col="cache"]'))""")
    picker.get_by_text("Movies",exact=True).click()
    picker.get_by_text("Use this folder").click()
    expect(page.locator('[data-col="cache"]')).to_have_value("/mnt")
    assert len(writes) == 3 and not errors
    data["whoami"] = dict(kind="key", grants=[dict(area="processing"), dict(area="settings")])
    page.goto(base + "/settings?operator=1#tab=libraries")
    expect(page.locator("[data-libs]")).to_contain_text("Films")
    expect(start).to_have_count(0)
    assert not page.evaluate("""MQ.managerAction({id:'radarr-hd',type:'radarr',
        actions:[{id:'manage-folders',access:'act'}]}, 'manage-folders')""")
    page.close()
    print("Manager folders", width, theme, "passed", flush=True)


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
