"""Exercise the packaged desktop on the disposable delivery network."""
import os
import sys
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

BASE = "http://workspace:3000"


def edge(route):
    # The fixture trusts only its private peer. Keep the synthetic owner headers
    # on the workspace origin and make every other browser destination inert.
    if not route.request.url.startswith(BASE + "/"):
        return route.abort()
    route.continue_(headers={**route.request.headers, "x-edge-token": os.environ["OWNER_EDGE"],
                             "x-auth-request-email": "owner@example.com"})


def setup(page):
    for kind, name, profile, category in (("movie", "Films", "movies-hd", "movies"),
                                          ("show", "Series", "shows-hd", "tv")):
        print("Opening the discovered", kind, "library", flush=True)
        page.goto(BASE + "/settings#tab=libraries")
        row = page.locator("[data-libs] tbody tr", has_text=name)
        row.get_by_role("button", name="Switch manager", exact=True).press("Enter")
        page.get_by_role("button", name="Use Singularr", exact=True).press("Enter")
        form = page.locator("#library-configuration")
        expect(form.locator('[name="plexSource"]')).to_be_disabled()
        form.locator('[name="displayName"]').fill(name)
        form.locator('[name="profile"]').select_option(profile)
        form.locator('[name="downloadCategory"]').fill(category)
        form.locator('[name="visible"]').check()
        form.locator("[data-child]").select_option(name)
        path = "/library/" + kind + "s/" + name
        expect(form.locator("[data-current]")).to_have_text(path)
        form.locator("[data-pick]").press("Enter")
        form.locator("[data-plex-folder]").select_option(path)
        page.get_by_role("button", name="Review switch", exact=True).press("Enter")
        expect(page.locator(".lc-summary")).to_contain_text(path)
        with page.expect_response(lambda r: r.request.method == "POST" and
                                  urlsplit(r.url).path == "/api/v1/libraries") as answer:
            page.get_by_role("button", name="Switch to Singularr", exact=True).press("Enter")
        assert answer.value.status == 201, (kind, answer.value.status)
        record = answer.value.json()
        definition = record["definition"]
        assert definition["choices"]["profile"] == profile and definition["choices"]["mode"] == "native"
        assert definition["destinations"] == [dict(root="/library/" + kind + "s", relative=name, plexFolder=path)]
        assert definition["downloadCategory"] == category and record["revision"] == 1
        expect(form).to_have_count(0)
        page.goto(BASE + "/settings#tab=folders&library=" + record["id"])
        expect(page.locator("body")).to_contain_text(path)
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1")
        print("Verified Singularr folder, category and profile for", kind, flush=True)


def placed(page, kind):
    key = "movie-603" if kind == "movie" else "show-42"
    page.goto(BASE + "/title?id=" + key + "#at=library")
    panel = page.get_by_role("region", name="Placed files")
    expect(panel).to_contain_text("Awaiting server confirmation")
    expect(panel).to_contain_text("Separate subtitles")
    expect(panel).to_contain_text("Forced")
    expect(panel).to_contain_text("SDH")
    expect(panel.get_by_role("button", name="Copy file name")).to_be_visible()
    link = panel.get_by_role("link", name="Download history")
    expect(link).to_be_visible()
    act = link.get_attribute("href").split("delivery=")[-1]
    assert act.isdigit()
    link.press("Enter")
    detail = page.locator(f'[data-attempt] [data-delivery="{act}"]')
    expect(detail.locator("header strong")).to_have_text("Imported")
    expect(detail).to_contain_text("Availability unconfirmed")
    expect(detail).to_contain_text("Attempt #" + act)
    expect(detail.locator("p")).not_to_be_empty()
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1")
    print("Verified placed", kind, "and separate subtitle before Plex confirmation", flush=True)


def run(action):
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        page = browser.new_page(viewport=dict(width=1440, height=900), reduced_motion="reduce", service_workers="block")
        page.set_default_timeout(10000)
        page.route("**/*", edge)
        if action == "absent":
            page.goto(BASE + "/movies#mode=table")
            expect(page.locator("body")).to_contain_text("Fixture Film")
            page.goto(BASE + "/stats")
            expect(page.locator("#view")).to_contain_text("Nothing playing.")
            page.goto(BASE + "/processing#tab=setup")
            expect(page.locator(".pg-status")).to_contain_text("Requires Tdarr")
            expect(page.locator(".pg-grid")).to_contain_text("import and play normally")
            print("Catalog and playback available without a downloader. Separate Tdarr requirement shown.")
        elif action == "setup":
            setup(page)
        else:
            placed(page, action)
        browser.close()


if __name__ == "__main__":
    try:
        run(sys.argv[1])
    except Exception as failure:
        # Keep diagnostics short. Do not emit a full page with owner data.
        print("Desktop", sys.argv[1], type(failure).__name__, str(failure).splitlines()[0][:160], flush=True)
        raise SystemExit(1) from None
