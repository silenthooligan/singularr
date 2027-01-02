"""Desktop workspace navigation, using only disposable responses."""
import os
from functools import partial
from pathlib import Path
from threading import Thread

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import replies
from test_management_paths import QuietFiles, QuietServer
from test_native_first import fixture_api, no_sideways, open_page

SIZES = {1280: 720, 1366: 768, 1440: 900, 1600: 900, 1920: 1080}


def check(browser, base, width, theme):
    answers = replies()
    libraries = [
        dict(kind="movie", name="Movies", id="films"),
        dict(kind="show", name="Shows", id="series"),
        dict(kind="movie", name="Hidden films", id="hidden", sidebarHidden=True),
    ]
    answers["workspace"]["libraries"] = libraries
    # Seerr takes the requests here, and the menu says so as it does for the libraries.
    answers["workspace"]["integrations"] = [*answers["workspace"].get("integrations", []),
                                            {"id": "house-seerr", "type": "seerr", "name": "Seerr", "state": "ok"}]
    answers["workspace"]["requestsBy"] = "house-seerr"
    page, errors = open_page(browser, width, fixture_api(answers))
    page.set_viewport_size({"width": width, "height": SIZES[width]})
    page.emulate_media(color_scheme=theme)
    page.goto(base + "/?view=home")
    nav = page.locator(".mq-nav")
    expect(nav.locator('[data-nav="movies:films"]').get_by_role("link", name="Movies", exact=True)).to_be_visible()
    expect(nav.locator('[data-nav="shows"]').get_by_role("link", name="Shows", exact=True)).to_be_visible()
    expect(nav.get_by_text("Hidden films")).to_have_count(0)
    asks = nav.locator('[data-nav="requests"] > .mq-nav-row .mq-nav-item')
    expect(asks.locator("small")).to_have_text("Seerr")
    expect(asks).to_have_attribute("aria-description", "Seerr")
    expect(page.locator(".mq-server")).to_be_in_viewport()
    settings = nav.locator('[data-nav="settings"]')
    toggle = settings.locator('[data-nav-toggle]')
    submenu = settings.locator(".mq-nav-sub")
    toggle.press("Enter")
    expect(submenu).to_be_visible()
    expect(submenu.get_by_text("Integrations", exact=True)).to_be_in_viewport()
    # The request site is set up under Requests, and Settings has no second place for it.
    expect(settings.locator(".mq-nav-subitem")).to_have_count(9)
    expect(submenu.get_by_text("Portal")).to_have_count(0)
    expect(submenu.get_by_text("Request site")).to_have_count(0)
    expect(nav.locator('[data-nav="indexers"] .mq-nav-item')).to_have_text("Indexers")
    expect(nav.locator('[data-nav="indexers"] .mq-nav-subitem')).to_have_text(["Movies", "Shows"])
    admin_tabs = ["overview", "issues", "members", "policies", "portal", "migration"]
    for tab in admin_tabs:
        expect(nav.locator(f'[data-nav="requests"] a[href*="tab={tab}"]')).to_have_count(1)
    expect(nav.locator('[data-nav="requests"] .mq-nav-sub')).to_contain_text("Request site")
    # What people are told has its one place in Settings.
    expect(nav.locator('[data-nav="requests"] a[href*="tab=notices"]')).to_have_count(0)
    toggle.press("Enter")
    expect(submenu).to_be_hidden()
    activity = nav.locator('[data-nav="activity"]')
    activity.get_by_role("button").press("Enter")
    expect(activity.get_by_text("Wanted", exact=True)).to_be_visible()
    expect(activity.get_by_text("Storage", exact=True)).to_be_visible()
    activity.get_by_text("Queue", exact=True).press("Enter")
    expect(activity.locator("[aria-current=true]")).to_have_text("Queue")
    expect(activity.locator(".mq-nav-item")).to_contain_text("Downloads")
    expect(nav.locator('[data-nav="stats"] .mq-nav-item')).to_have_text("Playback")
    # What happened to the libraries is no page of the downloads.
    expect(activity.get_by_text("History")).to_have_count(0)
    history = nav.locator('[data-nav="history"] .mq-nav-item')
    history.press("Enter")
    expect(history).to_have_attribute("aria-current", "page")
    expect(activity.locator("[aria-current]")).to_have_count(0)
    page.reload()
    expect(history).to_have_attribute("aria-current", "page")
    page.go_back()
    expect(activity.locator("[aria-current=true]")).to_have_text("Queue")
    no_sideways(page)
    for name, key in (("movies:films", "Wanted"), ("shows", "Can be upgraded")):
        group = nav.locator(f'[data-nav="{name}"]')
        group.get_by_role("button").press("Enter")
        link = group.get_by_text(key, exact=True)
        if name == "movies:films":
            assert "?library=films#view=wanted" in link.get_attribute("href")
            for name in ("Missing", "Monitored"):
                href = group.get_by_text(name, exact=True).get_attribute("href")
                assert f"?library=films#view={name.lower()}" in href
        else:
            assert "#view=below" in link.get_attribute("href")
    page.set_viewport_size({"width": 1080, "height": SIZES[width]})
    expect(toggle).to_have_attribute("aria-haspopup", "menu")
    expect(nav.locator('[data-nav="shows"] .mq-nav-caret')).to_be_focused()
    toggle.press("Enter")
    menu = page.get_by_role("menu", name="Settings pages")
    expect(menu).to_be_in_viewport()
    menu.get_by_role("menuitem", name="Integrations", exact=True).press("Enter")
    expect(page.locator(".st-body h1")).to_have_text("Integrations")
    expect(page.locator(".st-switch-btn")).to_be_hidden()
    toggle.press("Enter")
    expect(menu.locator("[aria-current=page]")).to_be_focused()
    page.keyboard.press("Home")
    expect(menu.get_by_role("menuitem", name="General", exact=True)).to_be_focused()
    page.keyboard.press("Escape")
    expect(toggle).to_be_focused()
    page.set_viewport_size({"width": width, "height": SIZES[width]})
    expect(submenu).to_be_visible()
    expect(settings.locator("[aria-current=true]")).to_have_text("Integrations")
    expect(submenu.get_by_text("Integrations", exact=True)).to_be_in_viewport()
    expect(page.locator(".st-switch-btn")).to_be_hidden()
    # Use the sections offered by this server.
    expect(settings.locator(".mq-nav-subitem")).to_have_text(["General", "Integrations", "Libraries"])
    general = submenu.get_by_text("General", exact=True)
    general.press("Enter")
    expect(page.locator(".st-body h1")).to_have_text("General")
    expect(general).to_have_attribute("aria-current", "true")
    expect(general).to_be_focused()
    page.go_back()
    expect(page.locator(".st-body h1")).to_have_text("Integrations")
    expect(settings.locator("[aria-current=true]")).to_have_text("Integrations")
    page.reload()
    expect(settings.locator("[aria-current=true]")).to_be_in_viewport()
    page.locator("[data-rail-toggle]").press("Enter")
    expect(toggle).to_have_attribute("aria-expanded", "false")
    toggle.click()
    expect(menu.locator("[aria-current=page]")).to_have_text("Integrations")
    toggle.click()
    expect(menu).to_have_count(0)
    page.locator("[data-rail-toggle]").press("Enter")
    expect(submenu).to_be_visible()
    page.locator(".mq-server").press("Enter")
    expect(page.locator(".st-body h1")).to_have_text("Integrations")
    no_sideways(page)

    # Stay in this document when switching sections from Setup. Cancel must keep the original draft.
    page.goto(base + "/settings?from=setup&step=integrations#tab=integrations")
    back = page.get_by_role("link", name="Return to setup")
    expect(back).to_have_attribute("href", "/setup#step=integrations")
    general.press("Enter")
    expect(page.locator(".st-body h1")).to_have_text("General")
    expect(back).to_be_visible()
    name_field = page.locator('[data-key="general.name"] input')
    name_field.fill("Local draft")
    submenu.get_by_text("Integrations", exact=True).press("Enter")
    page.locator("[data-stay]").press("Enter")
    expect(name_field).to_have_value("Local draft")
    expect(general).to_have_attribute("aria-current", "true")
    page.locator("[data-rail-toggle]").press("Enter")
    toggle.press("Enter")
    expect(menu).to_be_visible()
    # A late scroll from another pane must not dismiss a menu whose anchor has not moved.
    page.evaluate("""() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => {
        document.querySelector('.st-body').dispatchEvent(new Event('scroll'));
        done();
    })))""")
    expect(menu).to_be_visible()
    menu.get_by_role("menuitem", name="Integrations", exact=True).press("Enter")
    page.locator("[data-leave]").press("Enter")
    expect(page.locator(".st-body h1")).to_have_text("Integrations")
    expect(back).to_have_attribute("href", "/setup#step=integrations")
    assert "?from=setup&step=integrations#tab=integrations" in page.url
    page.locator("[data-rail-toggle]").press("Enter")
    page.keyboard.press("Control+k")
    palette = page.locator(".mq-palette-scrim input")
    palette.fill("Settings: General")
    palette.press("Enter")
    expect(page.locator(".st-body h1")).to_have_text("General")
    expect(back).to_be_visible()
    assert page.evaluate("""() => JSON.parse(localStorage.getItem('mq:palette:recent:workspace'))[0].href""") == "/settings#tab=general"
    page.goto(base + "/?view=home")
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    page.keyboard.press("Control+k")
    expect(page.locator(".mq-palette-item").first).to_contain_text("Settings: General")
    palette.press("Enter")
    expect(page.locator(".st-body h1")).to_have_text("General")
    expect(back).to_have_count(0)
    for i, name in enumerate(("Films A", "Films B", "Films C", "Films")):
        libraries.append(dict(kind="movie", name=name, id=f"test-{i}"))
    for i in range(80):
        libraries.append(dict(kind="movie", name="Documentaries " * 10, id=f"films-{i}"))
    page.reload()
    expect(nav.locator('[data-nav="movies:films-79"]')).to_have_count(1)
    expect(page.locator(".mq-server")).to_be_in_viewport()
    no_sideways(page)
    page.locator("#mq-q").fill("Films")
    expect(page.locator(".mq-search-hit").first).to_contain_text("Films")
    expect(page.locator(".mq-search-hit").first).to_have_attribute("href", "/movies?library=test-3")
    page.keyboard.press("Escape")
    page.keyboard.press("Control+k")
    page.locator(".mq-palette-scrim input").fill("Films")
    expect(page.locator(".mq-palette-item").first.get_by_text("Films", exact=True)).to_be_visible()
    page.keyboard.press("Escape")
    libraries.clear()
    answers["whoami"] = {"kind": "key", "name": "Reader", "grants": []}
    page.reload()
    for tab in admin_tabs:
        expect(nav.locator(f'[data-nav="requests"] a[href*="tab={tab}"]')).to_have_count(0)
    expect(activity.locator(".mq-nav-sub")).not_to_contain_text("Storage")
    expect(nav.locator('[data-nav="settings"]')).to_be_visible()
    expect(nav.get_by_text("Library", exact=True)).to_have_count(0)
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for value in os.environ.get("WIDTHS", ",".join(map(str, SIZES))).split(","):
                for theme in ("dark", "light"):
                    check(browser, f"http://127.0.0.1:{server.server_port}", int(value), theme)
                print(value, "desktop navigation passed in both themes", flush=True)
            browser.close()
        server.shutdown()
