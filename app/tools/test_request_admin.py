"""Request administration, exercised only against generated desktop fixtures."""
import json
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from test_management_paths import QuietFiles, QuietServer


def exercise(browser, base, width, scheme):
    page = browser.new_page(viewport={"width": width, "height": 940}, color_scheme=scheme, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.set_default_timeout(5000)
    account = "1000007"
    example = {"plexAccountId": account, "displayName": "Riley " + "Friend" * 16,
               "allowed": True, "seerrLinked":False, "autoApprove": False, "source": "native"}
    retained = dict(example,plexAccountId="52",displayName="Retained linked account",seerrLinked=True)
    disabled = dict(example, plexAccountId="88", displayName="Blocked viewer", allowed=False)
    route = {"singularrOnly": False, "active": False, "autoEnroll": False, "server": "Movies and TV",
             "inherited": 0, "revision": 3, "machine": "example", "connectionRevision": 2, "householdRules": False}
    baseline = {"revision": 1, "enabled": False, "policy": {"defaults": {}, "groups": [], "viewers": []}}
    routes = [{"kind": k, "is4k": uhd, "library": None, "revision": 1} for k in ["movie", "show"] for uhd in (False, True)]
    target = {"library": "m", "name": "Movies HD", "profile": "1080p", "ready": True, "kind": "movie",
              "quality": "hd", "revision": 2, "profileHash": "snapshot", "problems": []}
    decision = {"verdict": "automatic", "keptSeasons": [1, 2], "declinedSeasons": [3], "charge": 2,
                "reasons": ["seasonLimit"], "actionSource": "group", "remainingAfter": 1}
    sample = {"media": "seasons", "quality": "hd", "seasons": [1, 2, 3], "at": "2026-01-06T14:00:00Z",
              "plexAccountId":account, "admission":"individual"}
    delivered = {"cursor":2,"event":"request.available","requestId":3,"at":sample["at"],"kind":"movie","attempts":1,
                 "mailState":"sent"}
    replies = {
      "whoami": {"kind":"owner","name":"Owner"}, "workspace":{"mode":"observe","libraries":[],"portal":{"url":"https://requests.example.org","name":"Singularr Requests"},
        "integrations":[{"id":"seerr","name":"Seerr","type":"seerr","state":"ok"}]},
      "settings":{"sections":[{"id":"portal","label":"Request site","groups":[{"id":"portal","label":"Name and address","help":"","fields":[
        {"key":"portal.name","label":"Name","type":"text","value":"Singularr Requests","default":"Singularr Requests","source":"default","editable":True,"help":"","scope":"instance"},
        {"key":"portal.url","label":"Address","type":"url","value":"https://requests.example.org","source":"environment","env":"SINGULARR_REQUESTS_PUBLIC_URL","editable":False,"help":"","scope":"instance"}]}]},
        {"id":"notifications","label":"Notifications","groups":[],"panels":["channels"]}]},
      "people":{"people":[]}, "requests":{"requests":[],"people":[]},
      "requests/intents":{"items":[],"page":1,"total":0,"per_page":100},
      "requests/cutover":{"portal":dict(route,inherited=3),"forwardingPermitted":False,"portalOrigin":"https://requests.example.org",
        "policyRevision":1,"groups":0,"exceptions":0,
        "routes":[dict(kind=r["kind"],quality="4k" if r["is4k"] else "hd",offered=not r["is4k"],explicit=False,inactiveBinding=r["is4k"],
          ready=r["kind"]=="movie" and not r["is4k"],library="Movies HD" if not r["is4k"] else None) for r in routes],
        "impact":dict(linked=4,individual=2,blocked=1,sessions=2,automatic=0,mirroredOpen=0,awaitingSync=0,unconfirmed=0,localOpen=3,
          transfer=None,canRestoreRules=False,reservations=0,verifiedMail=1,mailAttention=2,openIssues=1,watchlists=0)},
      "requests/policies":baseline,"requests/viewers":[example, disabled, retained],"requests/viewers/policy":route,
      "requests/targets":[dict(target,automatic=True),dict(target,library="other",name="Other movies",quality="4k"),
         dict(target,library="empty",name="Old films",ready=False,problems=[{"code":"destination","next":"Choose a folder."}])],"requests/targets/bindings":routes,
      "requests/updates":[dict(delivered,cursor=1,mailState="refused",canReplay=False),delivered,dict(delivered,cursor=3,requestId=5,mailState="refused",canReplay=True)],
      "requests/updates/3/preview":{"subject":"Available","body":"Example only"},
      "requests/updates/2/preview":{"subject":"Available","body":"Example only"},
      "requests/recipients":[{"id":5,"account":"67","channelId":4,"current":False}], "notifications":{"channels":[
         {"id":2,"requesterMail":True,"updatedAt":sample["at"],"name":"Viewer mail","destination":"riley@example.org"},
         {"id":3,"requesterMail":False,"updatedAt":sample["at"],"name":"Group mail"},
         {"id":4,"requesterMail":True,"updatedAt":sample["at"],"name":"In use"}]},
      "requests/migrations/seerr/4":{"appliedRevision":2,"lastRevision":2,"revertedRevision":None},
      "requests/migrations/seerr/4/history/501/release":True,
      "requests/migrations/seerr/4/history":[
         dict(requestId=501,kind="show",tmdbId=1396,title="Breaking Bad (2008)",person="Riley",requestedAt=sample["at"],is4k=False,seasons=[1,2],status="processing",releasedRevision=None),
         dict(requestId=502,kind="movie",tmdbId=603,title=None,person=None,requestedAt=sample["at"],is4k=False,seasons=[],status="declined",releasedRevision=None)],
      "requests/watchlists":[],
      "requests/issues":[dict(id=19,requestId=61,viewer="Riley",title="A long title <fixture>",kind="show",
                              seasons=[1],episode=3,category="subtitles",is4k=True,reportedAt=sample["at"])],
    }
    if width == 1440:
        replies["requests/updates"].extend(dict(delivered,cursor=i,requestId=i+50) for i in range(4,101))
    writes = []
    stale = True

    def api(route):
        nonlocal stale
        key = urlsplit(route.request.url).path.split("/api/v1/")[1]
        if key == "requests/updates" and "after=100" in route.request.url:
            return route.fulfill(json=[dict(delivered,cursor=101,requestId=222)])
        if route.request.method != "GET":
            body = route.request.post_data_json
            writes.append((key,body))
            if key == "requests/watchlists/"+account:
                replies["requests/watchlists"]=[dict(body,account=account,current=True,revision=1)]
                return route.fulfill(json=True)
            if key == "requests/issues/19/resolve":
                replies["requests/issues"]=[]
                return route.fulfill(json=True)
            if key.endswith("/invite"):
                replies["requests/recipients"].append({"id":7,"account":account,"channelId":2,"current":True})
                return route.fulfill(json=True)
            if key == "requests/policies/simulate":
                return route.fulfill(json=decision)
            if key == "requests/policies":
                if stale:
                    stale = False
                    return route.fulfill(status=409,json={"detail":"Conflict"})
                baseline.update(revision=2, enabled=body["enabled"], policy=body["policy"])
            if key == "requests/targets/bindings":
                return route.fulfill(json=dict(routes[0], library="m", libraryRevision=2,profileHash="snapshot",revision=2))
        return route.fulfill(status=200 if key in replies else 404, content_type="application/json", body=json.dumps(replies.get(key, {})))

    def ensure_fit(label):
        if where := os.environ.get("REQUEST_ADMIN_SCREENSHOTS"):
            page.screenshot(path=str(Path(where) / f"{label}-{width}-{scheme}.png"), full_page=True)
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (width,label)

    def go(label):
        nav = page.locator('[data-nav="requests"] .mq-nav-subitem').get_by_text(label, exact=True)
        if scheme == "dark":
            nav.press("Enter")
        else:
            nav.click()

    page.route("**/api/v1/**",api)
    page.goto(base+"/requests#tab=overview")
    expect(page.get_by_text("How requests work here",exact=True)).to_be_visible()
    ensure_fit("overview")
    expect(page.get_by_text("4K is off",exact=True)).to_have_count(2)
    expect(page.get_by_text("This applies once household policies are on.",exact=False)).to_be_visible()
    # Without a choice the server names the library, whatever else there is.
    expect(page.locator(".ra-destination").first).to_contain_text("Movies HD")
    waiting = page.locator(".ra-waiting")
    expect(waiting.locator("summary")).to_have_text("1 library can't take requests yet")
    expect(waiting.get_by_text("Choose a folder.")).to_be_hidden()
    waiting.locator("summary").click()
    expect(waiting.get_by_text("Choose a folder.")).to_be_visible()
    assert not writes
    page.get_by_label("Movies · HD destination").select_option("0")
    page.locator("[data-bind='0']").click()
    page.get_by_role("dialog").get_by_role("button",name="Save destination").click()
    expect(page.get_by_text("Destination saved.",exact=True)).to_be_visible()
    assert writes[-1][1]["selection"]["profileHash"] == "snapshot"
    go("People")
    expect(page.get_by_text("Blocked viewer", exact=True)).to_be_visible()
    watch=page.locator("form[data-watchlist]")
    expect(watch).to_be_visible()
    expect(watch.locator("option")).to_have_count(2)
    replies["requests/viewers"].append(dict(example,plexAccountId="71",displayName="New viewer"))
    page.get_by_role("button",name="Refresh viewers",exact=True).click()
    expect(watch.locator("option")).to_have_count(3)
    replies["requests/viewers"].pop()
    page.get_by_role("button",name="Refresh viewers",exact=True).click()
    expect(watch.locator("option")).to_have_count(2)
    watch.get_by_label("Viewer").select_option(account)
    watch.get_by_label("Movies").check()
    ensure_fit("members")
    watch.get_by_role("button", name="Save permission").click()
    page.get_by_role("dialog").get_by_role("button",name="Save permission").click()
    expect(page.get_by_text("Watchlist permission saved.",exact=False)).to_be_visible()
    assert writes[-1] == ("requests/watchlists/"+account,{"revision":0,"movies":True,"shows":False,"confirm":True})
    assert page.locator("[data-change]").evaluate_all("els => els.length && els.every(x => x.getBoundingClientRect().right <= innerWidth)")
    go("Policies")
    expect(page.get_by_text("Test a request",exact=True)).to_be_visible()
    page.get_by_role("button", name="New group").click()
    page.get_by_label("Group name").fill("Friends")
    page.get_by_role("button", name="Create group").click()
    page.get_by_label("Seasons HD",exact=True).select_option("automatic")
    page.get_by_label("Seasons per show",exact=True).fill("0")
    expect(page.get_by_label("4K seasons per show",exact=True)).to_have_attribute("placeholder","Unlimited")
    page.get_by_label("Seasons per show",exact=True).fill("2")
    group = page.locator("select[name=scope]").input_value()[2:]
    page.locator("select[name=scope]").select_option("v:"+account)
    page.locator("select[name=assignment]").select_option(group)
    page.locator("select[name=media]").select_option("seasons")
    page.get_by_role("button",name="Test draft").click()
    expect(page.get_by_text("Decline seasons 3",exact=True)).to_be_visible()
    assert writes[-1][1]["scenario"]["seasons"] == [1,2,3]
    assert writes[-1][1]["policy"]["groups"][0]["rules"]["seasons"] == "automatic"
    assert writes[-1][1]["policy"]["viewers"][0]["groupId"] == group
    ensure_fit("policies")
    page.locator("select[name=viewer]").select_option("52")
    page.get_by_role("button",name="Test draft").click()
    expect(page.get_by_text("Decline seasons 3",exact=True)).to_be_visible()
    assert writes[-1][1]["scenario"]["admission"] == "seerr"
    go("Overview")
    # Keyboard activation can return before hash navigation commits to history.
    expect(page.get_by_text("How requests work here",exact=True)).to_be_visible()
    page.go_back()
    expect(page.get_by_text("Unsaved policy draft restored.",exact=True)).to_be_visible()
    expect(page.locator("select[name=assignment]")).to_have_value(group)
    page.get_by_label("Use household policies").check()
    for attempt in range(2):
        page.get_by_role("button", name="Review changes").click()
        expect(page.get_by_role("heading",name="Review changes",exact=True)).to_be_visible()
        page.get_by_role("button",name="Confirm and save").click()
        if not attempt:
            expect(page.get_by_text("The saved settings or queue changed.", exact=False)).to_be_visible()
    expect(page.get_by_text("Saved revision 2.",exact=True)).to_be_visible()
    assert baseline["enabled"]
    # What people are told lives in Settings; the old place leads there.
    page.goto(base+"/requests#tab=notices")
    page.wait_for_url("**/settings#tab=notifications")
    expect(page.get_by_role("heading",name="People who request",exact=True)).to_be_visible()
    expect(page.get_by_role("button",name="Retry email")).to_have_count(1)
    page.get_by_role("button",name="Preview",exact=True).nth(2).click()
    expect(page.get_by_text("Example only",exact=True)).to_be_visible()
    if width == 1440:
        page.get_by_role("button",name="Load more",exact=True).click()
        expect(page.get_by_text("Request #222",exact=False)).to_be_visible()
    else:
        ensure_fit("notices")
    expect(page.locator("select[name=channel] option")).to_have_count(2)
    expect(page.locator("select[name=account] option")).to_have_count(2)
    page.locator("select[name=account]").select_option(account)
    page.locator("select[name=channel]").select_option("2")
    page.get_by_role("button",name="Send verification code").click()
    dialog=page.get_by_role("dialog")
    expect(dialog).to_contain_text("riley@example.org")
    dialog.get_by_role("button",name="Send code").click()
    expect(page.get_by_text("Awaiting verification",exact=True)).to_be_visible()
    expect(page.get_by_role("button",name="Send verification code")).to_be_disabled()
    page.goto(base+"/requests#tab=portal")
    who = page.get_by_role("region",name="Request routing")
    expect(who).to_contain_text("Who takes new requests?")
    expect(who.locator("[data-mode=linked]")).to_contain_text("Current")
    expect(page.get_by_label("Name",exact=True)).to_have_value("Singularr Requests")
    offer = page.locator(".rs-offer tbody tr")
    expect(offer).to_have_count(3)
    expect(offer.nth(1)).to_contain_text("Whole seasons")
    ensure_fit("request-site")
    # An old link to Settings, Portal ends on the same page.
    page.goto(base+"/settings#tab=portal")
    page.wait_for_url("**/requests#tab=portal")
    expect(page.get_by_role("heading",name="Request site",exact=True)).to_be_visible()
    go("Issues")
    expect(page.get_by_text("Series · 4K · Season 1 · Episode 3",exact=True)).to_be_visible()
    expect(page.get_by_text("A long title <fixture>",exact=True)).to_be_visible()
    ensure_fit("issues")
    page.get_by_role("button",name="Resolve",exact=True).click()
    page.get_by_role("dialog").get_by_role("button",name="Mark resolved").click()
    expect(page.get_by_text("No open reports.",exact=False)).to_be_visible()
    assert writes[-1] == ("requests/issues/19/resolve",{"confirm":True,"requestId":61})
    before_migration = len(writes)
    go("From Seerr")
    expect(page.get_by_role("heading",name="Requests from Seerr",exact=True)).to_be_visible()
    # Nothing was copied yet: the page leads to the guide, and has no form of its own.
    guide = page.get_by_role("link",name="Take requests over",exact=True)
    assert "view=takeover&from=seerr" in guide.get_attribute("href")
    expect(page.locator("input[type=file]")).to_have_count(0)
    assert page.evaluate("""() => ['https://[::ffff:127.1.2.3]', 'https://[::ffff:7f00:1]',
        'https://[::ffff:0:0]', 'https://127.1', 'https://localhost', 'https://requests.example.org/#']
        .every(url => !window.MQ.viewerAddress(url))""")
    assert len(writes)==before_migration
    ensure_fit("cutover")
    # A copy leaves its receipt here.
    replies["requests/cutover"]["impact"]["transfer"] = 4
    go("Pending approval")
    expect(page.get_by_role("searchbox",name="Filter requests")).to_be_visible()
    page.go_back()
    expect(page.get_by_role("heading",name="What came over",exact=True)).to_be_visible()
    lines = page.locator("[data-receipt] .ra-line")
    expect(lines).to_have_count(2)
    expect(lines.nth(0)).to_contain_text("Breaking Bad (2008) · Seasons 1, 2")
    expect(lines.nth(0)).to_contain_text("Riley · ")
    expect(lines.nth(1)).to_contain_text("Movie 603")
    expect(lines.nth(0)).to_contain_text("Held")
    expect(lines.nth(1).get_by_role("button",name="Release")).to_have_count(0)
    ensure_fit("migration")
    lines.nth(0).get_by_role("button",name="Release").click()
    page.get_by_role("dialog").get_by_role("button",name="Release").click()
    expect(page.get_by_text("Released.",exact=True)).to_be_visible()
    assert writes[-1][0] == "requests/migrations/seerr/4/history/501/release", writes[-1]
    assert writes[-1][1]["confirm"] is True
    if width == 1280:
        replies["requests/viewers"] = []
        replies["requests/targets"] = []
        page.goto(base+"/requests#tab=overview")
        expect(page.get_by_text("No ready library",exact=True)).to_have_count(2)
        assert len(writes) == before_migration + 1
        replies["whoami"] = {"kind":"key","name":"Read only","grants":[]}
        page.goto(base+"/requests")
        page.reload()
        expect(page.locator('[data-nav="requests"] a[href*="tab=policies"]')).to_have_count(0)
        expect(page.locator("[data-prepare]")).to_have_count(0)
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1",0),partial(QuietFiles,directory=str(web))) as server:
        Thread(target=server.serve_forever,daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (1280,1440,1920):
                    for scheme in ("dark","light"):
                        exercise(browser,f"http://127.0.0.1:{server.server_port}",width,scheme)
                        print(width,scheme,"request administration passed",flush=True)
                browser.close()
        finally:
            server.shutdown()
