"""The subtitles Singularr wrote beside a video, in Chromium against fixtures.

A download's details on Downloads list each one, written or left out with why. A file's details on Subtitles list those
beside it, and the owner removes one after a confirmation; anyone else sees no button. The drawer at 390, 1440 and 1920
pixels, the desktop page at 1280, 1440 and 1920 (`WIDTHS` to choose); with `SHOTS_DIR` set, a picture of each goes there.
"""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_file_changes import shot
from test_management_paths import QuietFiles, QuietServer
from test_manual_import import MOVIE, NOW, Fixture, imported
from test_native_first import fixture_api, native_installation, no_sideways, open_page

WEB = Path(__file__).resolve().parents[1] / "web"
VIDEO = "Generated Film (2001) [WEBDL-1080p]-GRP"


def subtitle(id, name, state="written", **more):
    return dict(id=str(id), name=name, origin=f"{id}_English.srt", language="en", forced=False, sdh=False, state=state, reason=None, carried=False, source="download", score=None) | more


def downloads(browser, base, width, theme):
    fx = Fixture()
    fx.imports[3] = imported(3, "AA", "movie", "Generated Film", state="placed", status="Importing", byHand=False, actions=[],
        files=[dict(ordinal=1, name=MOVIE + ".mkv", kind="video", state="placed", reason=None, expected=False, season=None, episodes=[], size=2_100_000_000, source="/downloads/x.mkv")],
        subtitles=[subtitle(2, VIDEO + ".en.srt"), subtitle(3, VIDEO + ".en.sdh.srt", sdh=True),
                   subtitle(4, "4_<b>French</b>.srt", "left_out", language="fr", reason="Not a text subtitle")])
    fx.queue[0].update(stage="importing", attention=None, **{"import": fx.imports[3]})
    page, errors = open_page(browser, width, fx)
    page.goto(f"{base}/activity#tab=queue")
    page.locator('tr[data-id="q-aa"]').click()
    part = page.locator(".mq-drawer [data-subtitles]")
    expect(part.locator("summary")).to_have_text("3 subtitles, 1 left out")
    part.locator("summary").click()
    lines = part.locator("li")
    expect(lines).to_have_count(3)
    expect(lines.nth(1)).to_contain_text("English · SDH · Written")
    expect(lines.nth(2)).to_contain_text("4_<b>French</b>.srt")
    expect(lines.nth(2)).to_contain_text("French · Left out: Not a text subtitle")
    no_sideways(page)
    assert part.evaluate("e => e.scrollWidth <= e.clientWidth + 1")
    lines.nth(2).scroll_into_view_if_needed()
    shot(page, f"subtitles-download-{width}-{theme}")
    assert not errors, errors
    page.close()


def beside(browser, base, width, theme, kind="owner"):
    answers = native_installation()
    if kind != "owner":
        answers["whoami"] = dict(name="Manager", kind="operator", grants=[dict(area="all")])
    fallback = fixture_api(answers)
    track = dict(language="en", codec="srt", forced=False, sdh=False)
    file = dict(copy="1", stamp="1" * 64, tmdb=603, title="Generated Film", edition=None, file=VIDEO + ".mkv", season=None, episodes=[], readable=True,
                size=4_200_000_000, server=[], folder=dict(tracks=[track]), written=[subtitle(2, VIDEO + ".en.srt"), subtitle(5, VIDEO + ".fr.srt", language="fr", carried=True)])
    asked, refuse = [], [True]

    def api(route):
        path = urlsplit(route.request.url).path
        if path == "/api/v1/library/subtitles":
            answer = dict(libraries=[dict(id="films", name="Movies", kind="movie", linked=True)], library="films", files=[file], more=False, page=1)
            route.fulfill(json=answer)
            if file["written"][0]["state"] == "removing" and len(asked) > 1:
                asked.append("read")
                if asked.count("read") == 2:          # The worker took it away between two reads.
                    file.update(written=file["written"][1:], folder=dict(tracks=[]))
            return
        if path == "/api/v1/acquire/subtitles/schedules":   # Whether one can be made from the sound.
            return route.fulfill(json=dict(libraries=[], whisperNeeds="SINGULARR_WHISPER_URL", canMake=False, canWrite=True))
        if path.startswith("/api/v1/acquire/subtitles/"):
            asked.append((route.request.method, path.rsplit("v1/", 1)[1]))
            if refuse.pop() if refuse else False:
                return route.fulfill(status=403, json=dict(title="Forbidden", detail="In Settings, open Integrations and allow the placement worker to write subtitles."))
            file["written"][0]["state"] = "removing"
            return route.fulfill(status=202)
        return fallback(route)

    page, errors = open_page(browser, width, api)
    page.goto(f"{base}/library?workspace=subtitles&library=films&copy=1&stamp={'1' * 64}#tab=preview")
    part = page.locator("[data-written]")
    lines = part.locator(".sub-wrote")
    expect(lines).to_have_count(2)
    expect(lines.first).to_contain_text("English · Written")
    expect(lines.first).to_contain_text("From the download: 2_English.srt")
    expect(lines.nth(1)).to_contain_text("Kept from the replaced file")
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    if kind != "owner":
        expect(part.get_by_role("button")).to_have_count(0)
        assert not errors, errors
        page.close()
        return
    shot(page, f"subtitles-written-{width}-{theme}")
    button = part.get_by_role("button", name=f"Remove {VIDEO}.en.srt")
    button.click()
    dialog = page.get_by_role("dialog", name="Remove subtitle")
    expect(dialog).to_contain_text(VIDEO + ".en.srt")
    shot(page, f"subtitles-remove-{width}-{theme}")
    dialog.get_by_role("button", name="Cancel").click()
    assert not asked
    button.click()
    dialog.get_by_role("button", name="Remove").click()
    expect(dialog.get_by_role("alert")).to_contain_text("open Integrations")
    dialog.get_by_role("button", name="Remove").click()
    expect(dialog).to_have_count(0)
    expect(lines.first).to_contain_text("Removing")
    expect(lines.first.get_by_role("button")).to_have_count(0)
    expect(lines).to_have_count(1, timeout=12000)
    assert [a for a in asked if a != "read"] == [("POST", "acquire/subtitles/2/remove")] * 2, asked
    assert [e for e in errors if "403" not in e] == [], errors
    page.close()


if __name__ == "__main__":
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(WEB))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in map(int, os.getenv("WIDTHS", "390,1280,1440,1920").split(",")):
                for theme in os.getenv("THEMES", "light dark").split():
                    class Themed:
                        def new_page(self, **options):
                            return browser.new_page(**(options | dict(color_scheme=theme)))
                    downloads(Themed(), base, width, theme)
                    if width >= 1280:
                        beside(Themed(), base, width, theme)
                if width >= 1280:
                    beside(browser, base, width, "light", kind="operator")
            browser.close()
        server.shutdown()
    print("ok")
