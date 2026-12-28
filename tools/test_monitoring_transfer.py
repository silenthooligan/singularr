"""Verify explicit monitoring transfer and recovery from the desktop library."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_library_overview import exercise as overview
from test_native_first import QuietFiles, QuietServer, capture, no_sideways


def exercise(browser, base, width, theme):
    def observe(page, base, _root):
        writes, reads = [], []
        first = dict(tmdb=510, season=None, episode=None, monitored=False)
        after = [dict(first, monitored=True), dict(first, tmdb=511)]
        stale = False
        remapped = True

        def api(route):
            body = route.request.post_data_json
            assert body["target"] == "films"
            if "confirm" in body:
                writes.append(body)
                if stale:
                    return route.fulfill(status=409, json={"detail": "Monitoring changed."})
                return route.fulfill(json=dict(receipt=1, titles=2, choices=2, restored="restore" in body, finalized=body.get("finalize", False)))
            reads.append(body)
            if "titles" in body or "restore" in body:
                restoring = "restore" in body
                return route.fulfill(json=dict(revision="return" if restoring else "review",
                    target="films", source="radarr", library="films-legacy", destination="Movies", profile="standard",
                    titles=[999,511] if remapped else [510,511],
                    before=after if restoring else [first], after=[first] if restoring else after))
            records=[dict(id=1, manager="radarr", count=2, createdAt="2026-01-01T01:00:00Z")] if writes else []
            rows=[dict(source=i+1,tmdb=510+i,title=n,uniqueMatch=i!=2,transferred=bool(writes))
                  for i,n in enumerate(["First","Second","Duplicate"])]
            return route.fulfill(json=dict(kind="movie",managers=[dict(id="radarr",library="films-legacy")],
                                          receipts=records,items=rows if "manager" in body else []))

        page.route("**/api/v1/setup/monitoring-transfer", api)
        page.goto(base + "/settings#tab=libraries&library=films")
        move = page.get_by_role("button",name="Move monitoring",exact=True)
        expect(move).to_be_visible()
        assert not writes and not reads
        move.press("Enter")
        dialog = page.get_by_role("dialog",name="Move monitoring · Movies")
        dialog.locator("[data-manager]").select_option("radarr")
        expect(dialog.get_by_label("Duplicate",exact=False)).to_be_disabled()
        dialog.get_by_role("button",name="Select next 500").press("Enter")
        dialog.get_by_role("button",name="Review choices").press("Enter")
        expect(dialog).to_contain_text("library or titles changed")
        expect(dialog.locator("[data-confirm]")).to_have_count(0)
        remapped = False
        dialog.get_by_role("button",name="Review choices").press("Enter")
        expect(dialog).to_contain_text("films-legacy")
        confirm = dialog.locator("[data-confirm]")
        expect(confirm).to_be_disabled()
        expect(dialog).to_contain_text("No choice")
        assert reads[-1] == dict(target="films",manager="radarr",titles=[1,2])
        assert not writes
        no_sideways(page)
        capture(page, "move-monitoring-"+theme, width)
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        dialog.get_by_role("button",name="Return to monitoring").press("Enter")
        assert writes == [dict(target="films",manager="radarr",titles=[1,2],confirm="review",importerPaused=True)]
        dialog.get_by_role("button",name="Review recovery").press("Enter")
        expect(dialog).to_contain_text("Remove")
        expect(confirm).to_be_disabled()
        stale = True
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        expect(dialog).to_contain_text("Monitoring changed")
        expect(confirm).to_be_disabled()
        stale = False
        dialog.get_by_role("button",name="Back").press("Enter")
        dialog.get_by_role("button",name="Review recovery").press("Enter")
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        expect(dialog).to_contain_text("Previous monitoring restored")
        assert writes[-1] == dict(target="films",restore=1,confirm="return",importerPaused=True)
        dialog.get_by_role("button",name="Return to monitoring").press("Enter")
        dialog.get_by_role("button",name="End recovery").press("Enter")
        expect(dialog).to_contain_text("permanently ends recovery")
        expect(confirm).to_be_disabled()
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        expect(dialog).to_contain_text("Current monitoring kept")
        assert writes[-1]["finalize"]
        page.keyboard.press("Escape")
        page.goto(base + "/settings#tab=libraries&library=series")
        expect(page.locator("[data-overview-body]")).to_contain_text("Sonarr")
        expect(move).to_have_count(0)
    overview(browser,base,width,theme,observe)
    print("Monitoring transfer",width,theme,"passed",flush=True)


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
