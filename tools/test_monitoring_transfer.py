"""Verify explicit monitoring transfer and recovery from the desktop library."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_library_overview import exercise as overview
from test_native_first import QuietFiles, QuietServer, capture, no_sideways


def whole(browser, base, width, theme):
    """The whole library in one go: read, reviewed once, saved batch by batch, brought back."""
    def observe(page, base, _root):
        moved, writes, partial_reads = {}, [], []
        state = dict(conflict=True, down=False)
        # The manager's 4K titles (every hundredth) get a profile and a folder of their own.
        uhd = lambda i: i % 100 == 0
        chosen = dict(profile="uhd")
        rows = [dict(source=i, tmdb=5000 + i, title=f"Movie {i}", uniqueMatch=i != 7) for i in range(1, 1121)]
        batches = {}

        def api(route):
            body = route.request.post_data_json
            assert body["target"] == "films"
            if "titles" in body:
                ids = body["titles"]
                assert len(ids) <= 500
                assert body["profiles"] == ({"UHD-4K": chosen["profile"]} if chosen["profile"] else {}), body["profiles"]
                if "confirm" not in body:
                    assert body["partial"] is True
                    partial_reads.append(ids)
                    going = [i for i in ids if i not in (7, 9)]
                    return route.fulfill(json=dict(
                        revision="r%d" % going[0] if going else None, sources=going,
                        titles=[5000 + i for i in going], absent=[5011, 5012] if 11 in going else [],
                        left=[dict(source=i, title=f"Movie {i}", reason="Another title has the same TMDB ID" if i == 7 else "Still downloading or importing")
                              for i in ids if i in (7, 9)],
                        own=[dict(tmdb=5000 + i, profile=chosen["profile"], folder="/library/movies-4k") for i in going if uhd(i)],
                        notes=[], before=[], after=[dict(tmdb=5000 + i, season=None, episode=None, monitored=i != 12) for i in going],
                        target="films", source="radarr", library="films-legacy", destination="Movies", profile="standard"))
                assert "partial" not in body and body["importerPaused"] and body["confirm"] == "r%d" % ids[0]
                writes.append(ids)
                if state["conflict"] and len(writes) == 2:
                    return route.fulfill(status=409, json={"detail": "Monitoring changed."})
                if state["down"]:
                    return route.fulfill(status=502, json={"detail": "Radarr did not answer."})
                receipt = len(batches) + 1
                batches[receipt] = ids
                moved.update({i: receipt for i in ids})
                return route.fulfill(json=dict(receipt=receipt, titles=len(ids), choices=len(ids), restored=False))
            if "restore" in body:
                ids = batches[body["restore"]]
                if "confirm" not in body:
                    return route.fulfill(json=dict(revision="back", titles=[5000 + i for i in ids], before=[], after=[], target="films"))
                for i in ids:
                    moved.pop(i)
                del batches[body["restore"]]
                return route.fulfill(json=dict(receipt=body["restore"], restored=True, titles=len(ids), choices=0))
            return route.fulfill(json=dict(
                kind="movie", managers=[dict(id="radarr", library="films-legacy")], profile="standard",
                choices=[dict(id="standard", label="HD 1080p"), dict(id="uhd", label="UHD 4K"), dict(id="any", label="Any")],
                profiles=[dict(name="HD-1080p", count=1109, suggested="standard"), dict(name="UHD-4K", count=11, suggested="uhd")] if "manager" in body else [],
                receipts=[dict(id=k, manager="radarr", count=len(v), createdAt="2026-01-01T01:00:00Z") for k, v in sorted(batches.items(), reverse=True)],
                items=[dict(r, transferred=r["source"] in moved) for r in rows] if "manager" in body else []))

        page.route("**/api/v1/setup/monitoring-transfer", api)
        page.goto(base + "/settings#tab=libraries&library=films")
        page.get_by_role("button", name="Move monitoring", exact=True).press("Enter")
        dialog = page.get_by_role("dialog", name="Move monitoring · Movies")
        dialog.locator("[data-manager]").select_option("radarr")
        expect(dialog).to_contain_text("1,120 titles left in Radarr")
        # Each of the manager's profiles stands for one here: the matched one, or the library's.
        hd, four = dialog.get_by_label("HD-1080p · 1,109 titles"), dialog.get_by_label("UHD-4K · 11 titles")
        expect(hd).to_have_value("")
        expect(hd.locator("option")).to_have_text(["Library profile · HD 1080p", "UHD 4K", "Any"])
        expect(four).to_have_value("uhd")
        no_sideways(page)
        capture(page, "move-library-choose-" + theme, width)
        # A choice made here is what is asked for, and stays when the library is read again.
        four.select_option("")
        chosen["profile"] = ""
        dialog.get_by_role("button", name="Review the whole library").press("Enter")
        expect(dialog.locator("[data-own]")).to_contain_text("11 titles · /library/movies-4k")
        dialog.get_by_role("button", name="Back").press("Enter")
        expect(four).to_have_value("")
        four.select_option("uhd")
        chosen["profile"] = "uhd"
        partial_reads.clear()
        dialog.get_by_role("button", name="Review the whole library").press("Enter")
        expect(dialog.locator("[data-sum]")).to_have_text("1,118 titles can move: 1,117 monitored, 1 not monitored.")
        assert [len(b) for b in partial_reads] == [500, 500, 120] and not writes
        expect(dialog.locator("[data-bare]")).to_contain_text("1 monitored title without a file in Movies")
        expect(dialog.locator("[data-bare]")).to_contain_text("Movie 11")
        expect(dialog.locator("[data-own]")).to_contain_text("11 titles · UHD 4K · /library/movies-4k")
        expect(dialog.locator(".mt-destination")).to_contain_text("HD 1080p")
        expect(dialog.locator("[data-left]")).to_contain_text("2 titles staying with Radarr")
        expect(dialog.locator("[data-left]")).to_contain_text("Still downloading or importing")
        confirm = dialog.locator("[data-confirm]")
        expect(confirm).to_be_disabled()
        expect(confirm).to_have_text("Move 1,118 titles")
        no_sideways(page)
        capture(page, "move-library-review-" + theme, width)
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        # The second batch changed meanwhile: it stays, the third still goes.
        expect(dialog).to_contain_text("618 titles moved to Movies.")
        expect(dialog).to_contain_text("500 titles changed since the review and stayed")
        assert [len(b) for b in writes] == [498, 500, 120]
        dialog.get_by_role("button", name="Return to monitoring").press("Enter")
        expect(dialog).to_contain_text("502 titles left in Radarr")
        # The next run takes the rest; a service that does not answer ends it with the reason.
        state.update(conflict=False, down=True)
        dialog.get_by_role("button", name="Review the whole library").press("Enter")
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        expect(dialog.get_by_role("heading", name="Move stopped")).to_be_visible()
        expect(dialog).to_contain_text("500 titles not reached: Radarr did not answer.")
        state["down"] = False
        dialog.get_by_role("button", name="Return to monitoring").press("Enter")
        dialog.get_by_role("button", name="Review the whole library").press("Enter")
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        expect(dialog.get_by_role("heading", name="Monitoring moved")).to_be_visible()
        dialog.get_by_role("button", name="Return to monitoring").press("Enter")
        dialog.get_by_role("button", name="Restore every batch").press("Enter")
        expect(dialog).to_contain_text("1,118 titles in 4 batches")
        expect(confirm).to_be_disabled()
        no_sideways(page)
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        expect(dialog.get_by_role("heading", name="Previous monitoring restored")).to_be_visible()
        assert not moved and not batches
        dialog.get_by_role("button", name="Return to monitoring").press("Enter")
        expect(dialog).to_contain_text("1,120 titles left in Radarr")
    overview(browser, base, width, theme, observe)
    print("Whole library", width, theme, "passed", flush=True)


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
        assert reads[-1] == dict(target="films",manager="radarr",titles=[1,2],profiles={})
        assert not writes
        no_sideways(page)
        capture(page, "move-monitoring-"+theme, width)
        dialog.locator("[data-paused]").check()
        confirm.press("Enter")
        dialog.get_by_role("button",name="Return to monitoring").press("Enter")
        assert writes == [dict(target="films",manager="radarr",titles=[1,2],profiles={},confirm="review",importerPaused=True)]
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
                whole(browser, f"http://127.0.0.1:{server.server_port}", width, theme)
        browser.close()
        server.shutdown()
