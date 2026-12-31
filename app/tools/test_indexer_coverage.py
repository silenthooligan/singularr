"""Compare direct and proxy routes without contacting any real provider."""
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_native_first import QuietFiles, QuietServer, capture, native_installation, no_sideways, open_page


def exercise(browser, base, width, theme):
    data = native_installation()
    service = dict(id="prowlarr", name="Prowlarr", type="prowlarr", group="indexers",
                   configured=True, address="https://gateway.example.org:9696/prowlarr", state="ok", actions=[])
    jackett = dict(service, id="jack", name="Jack", type="jackett", address="https://jack.example.org/base/")
    data["integrations"]["integrations"] += [service, jackett]
    feeds = data["indexers"] = []
    for name, host in [("Provider", "worker.example.org/one/api"),
                       ("Legacy", "gateway.example.org:9696/prowlarr/12/api"),
                       ("Manual", "gateway.example.org:9696/private-fixture/api"),
                       ("Limited", "worker.example.org/two/api"),
                       ("Possible", "unknown.example.org/1/api"),
                       ("Wrong", "worker.example.org/three/api"),
                       ("https://hidden.example.org/private-fixture?apikey=hidden", "custom.example.org/api"),
                       ("Jacketed", "jack.example.org/base/api/v2.0/indexers/one/results/torznab/")]:
        feeds.append(dict(id=str(len(feeds)+1), name=name, endpoint="https://"+host,
                          protocol="torznab", revision=1, enabled=True, keySet=False,
                          preferences=dict(interactive=True, movies=True, episodes=name != "Manual")))
    feeds[0]["name"] = "YTS · east"
    feeds[3]["name"] = "YTS · west"
    data["indexer-accounts"] = [dict(route=str(i), adapter="yts", authentication="public",
                                     endpoint=feeds[i]["endpoint"], revision=1) for i in (0, 3, 5)]
    feeds[5]["protocol"] = "newznab"
    data["release-inbox/sources"] = [dict(id=f["id"], mode="off", liveRemaining=0 if f["id"] == "4" else 5)
                                      for f in feeds]
    proxy = "integrations/prowlarr/indexers"
    data[proxy] = dict(connectorId="prowlarr", indexers=[
        dict(id=1, name="Provider", protocol="torrent", enabled=True, movies=True, episodes=True, automatic=True),
        dict(id=3, name="Usenet", protocol="usenet", enabled=True, movies=True),
        dict(id=4, name="apikey private-fixture", protocol="torrent", enabled=True, movies=True),
        dict(id=2, name="Unused", protocol="usenet", enabled=False, movies=True, episodes=False)])
    caps = "indexers/1/capabilities"
    data[caps] = dict(connectorId="feed-1", indexers=[dict(movies=True, episodes=False, shows=True)])
    data["indexers/3/capabilities"] = dict(connectorId="feed-3", indexers=[dict(movies=True, episodes=True)])
    reads, writes, checks = [], [], []
    stale = False

    def api(route):
        key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if route.request.method == "POST" and key == "indexers/1/test":
            checks.append(route.request.post_data_json)
            return route.fulfill(json=data[caps])
        if route.request.method != "GET":
            writes.append(key)
            return route.fulfill(status=403, json={})
        reads.append(key)
        if stale and key == caps:
            feeds[0]["revision"] += 1
        return route.fulfill(json=data.get(key, {}))

    page, errors = open_page(browser, width, api)
    page.emulate_media(color_scheme=theme)
    page.set_default_timeout(5000)
    page.goto(base + "/settings#tab=indexers")
    page.get_by_role("button", name="Review coverage").press("Enter")
    dialog = page.get_by_role("dialog", name="Indexer coverage")
    expect(dialog).to_contain_text("Direct adapters · 2 of 8")
    expect(dialog).to_contain_text("Via Prowlarr")
    expect(dialog).to_contain_text("Via Jackett")
    expect(dialog.get_by_role("button", name="Compare Jackett")).to_be_visible()
    expect(dialog).to_contain_text("Possible proxy")
    expect(dialog).to_contain_text("Limit reached")
    assert "private-fixture" not in page.inner_text("body")
    assert proxy not in reads and not any(r.endswith("/capabilities") for r in reads)
    expect(dialog.locator("[data-check='2'], [data-check='4']")).to_have_count(0)
    dialog.get_by_role("button", name="Compare Prowlarr").press("Enter")
    pair = dialog.get_by_label("Compare Provider with")
    expect(pair).to_have_value("")
    expect(dialog.get_by_label("Compare Usenet with")).not_to_contain_text("Wrong")
    expect(dialog).to_contain_text("Use Torznab")
    expect(pair).to_contain_text("YTS · east")
    expect(pair).to_contain_text("YTS · west")
    expect(dialog).to_contain_text("Source 7")
    expect(dialog).to_contain_text("search results only")
    assert "private-fixture" not in dialog.inner_html()
    assert "private-fixture" not in page.locator("[data-table]").first.inner_html()
    expect(dialog).not_to_contain_text("Unused")
    pair.select_option("1")
    expect(dialog).to_contain_text("Movies · Untested")
    check = dialog.locator("[data-check='1']")
    check.press("Enter")
    expect(dialog).to_contain_text("Movies · 1 advertised")
    expect(dialog).to_contain_text("Episodes · Unsupported")
    dialog.locator("[data-check='3']").press("Enter")
    expect(dialog.locator("tr").filter(has_text="Manual")).to_contain_text("Excluded")
    expect(dialog.locator("[data-check='3']")).to_have_text("Check again")
    expect(dialog).to_contain_text("Movies · 1 advertised")
    assert reads.count(caps) == reads.count(proxy) == 1
    assert dialog.evaluate("e => e.scrollWidth <= e.clientWidth+1")
    no_sideways(page)
    capture(page, "provider-coverage-" + theme, width)
    feeds[0]["revision"] += 1
    pair.select_option("")
    expect(dialog).to_contain_text("Settings changed")
    expect(dialog.locator("table")).to_have_count(0)
    dialog.get_by_role("button", name="Refresh settings").press("Enter")
    expect(dialog).to_contain_text("Direct adapters · 2 of 8")
    data[caps]["connectorId"] = "feed-5"
    check.press("Enter")
    expect(dialog).to_contain_text("Check failed")
    expect(dialog).to_contain_text("Movies · 0 advertised")
    stale = True
    check.press("Enter")
    expect(dialog).to_contain_text("Settings changed")
    expect(dialog.locator("table")).to_have_count(0)
    catalog = data["indexer-accounts"]
    data["indexer-accounts"] = {}
    dialog.get_by_role("button", name="Refresh settings").press("Enter")
    expect(dialog).to_contain_text("Connection details unavailable")
    expect(dialog).to_contain_text("Direct adapters · 0 of 8")
    data["indexer-accounts"] = catalog
    data["release-inbox/sources"][0]["liveRemaining"] = 0
    dialog.get_by_role("button", name="Done").press("Enter")
    expect(page.get_by_role("button", name="Review coverage")).to_be_focused()
    expect(page.locator("[data-table] tr").filter(has_text="YTS · east").first).to_contain_text("0 queries left now")
    page.locator("[data-feed='1'][data-action='Edit']").first.press("Enter")
    editor = page.get_by_role("dialog")
    endpoint = editor.locator("input[name=endpoint]")
    key = editor.locator("input[name=apiKey]")
    endpoint.fill("https://custom.example.org/other/api")
    key.fill("fixture-only")
    endpoint.fill(feeds[0]["endpoint"])
    expect(key).to_have_value("")
    expect(key).to_be_hidden()
    expect(editor.locator("[name=protocol]")).to_be_disabled()
    editor.locator("[data-test-edit]").press("Enter")
    expect(editor.locator("[data-message]")).to_contain_text("Connection verified")
    assert len(checks) == 1 and "apiKey" not in checks[0] and checks[0]["protocol"] == "torznab"
    assert not errors and not writes, (errors, writes)
    page.close()
    print("Provider coverage", width, theme, "passed", flush=True)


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
