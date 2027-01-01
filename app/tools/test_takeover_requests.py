"""The guide that takes requests over from a connected Seerr, from the notice to the way back.

The installation of test_takeover.py with a Seerr beside it: its people, what each may ask for and its open requests are
answered as the server answers them, and what the page changes is kept.
"""
import json
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import replies, workspace_rows
from test_desktop_navigation import SIZES
from test_management_paths import QuietFiles, QuietServer
from test_native_first import no_sideways, open_page
from test_takeover import GUIDE, Installation, OwnWork, agree, ends, save, state, step

ROOT = "requests/migrations/seerr"
SITE = "https://requests.example.org"
ADMIN, REQUEST, AUTO_MOVIES, ISSUES, MANAGE = 2, 32, 256, 4194304, 8
NAMES = {1: "Sam", 2: "Riley", 3: "Alex", 4: "Kim", 5: "Jo", 6: "Robin", 7: "Old account"}


class Household(Installation):
    """Seven accounts in Seerr, one of them without a Plex account and one the administrator. 90 requests, 9 of them
    open: Singularr's libraries follow five."""

    def __init__(self):
        super().__init__()
        rows = self.answers["integrations"]["integrations"]
        rows.append(next(i for i in replies()["integrations"]["integrations"] if i["type"] == "seerr"))
        rows[-1]["actions"] = [dict(id="request", label="Send requests", access="act"), dict(id="pause-requests", label="Turn asking off and on", access="read")]
        self.own = OwnWork("pause-requests", *((str(n), NAMES[n], True, None) for n in range(2, 8)), ("new", "People who sign in for the first time", True, None))
        self.answers["workspace"]["integrations"] = workspace_rows([i for i in rows if i["id"] != "placement"])
        flags = {1: ADMIN, 6: REQUEST | AUTO_MOVIES | MANAGE}
        self.users = [dict(id=n, plexId=None if n == 7 else 1000 + n, permissions=flags.get(n, REQUEST | AUTO_MOVIES | ISSUES), movieQuotaLimit=None,
                           movieQuotaDays=None, tvQuotaLimit=3 if n == 5 else None, tvQuotaDays=7 if n == 5 else None, blocked=False,
                           notifications=n < 4, watchlist=n == 2) for n in NAMES]
        self.policy = dict(revision=1, enabled=False, policy=dict(defaults={}, groups=[], viewers=[]))
        self.portal = dict(singularrOnly=False, autoEnroll=False, active=False, householdRules=False, server="Living room", machine="machine-1",
                           inherited=6, revision=4, connectionRevision=2)
        self.viewers = [dict(plexAccountId=str(1000 + n), displayName=NAMES[n], allowed=True, autoApprove=False, source="seerr", seerrLinked=True) for n in range(1, 7)]
        self.origin = SITE
        self.ready = {"movie": "Movies", "show": None}
        self.transfer = None
        self.open = 9
        self.stray = []
        self.orders = []

    def cutover(self):
        t = self.transfer
        return dict(portal=self.portal, portalOrigin=self.origin, forwardingPermitted=False, policyRevision=self.policy["revision"], groups=0, exceptions=0,
                    routes=[dict(kind=k, quality=q, offered=q == "hd", explicit=False, inactiveBinding=False, ready=q == "hd" and bool(self.ready[k]),
                                 library=self.ready[k] if q == "hd" else None) for k in ("movie", "show") for q in ("hd", "4k")],
                    impact=dict(linked=6, individual=0, automatic=0, blocked=0, sessions=3, mirroredOpen=9, awaitingSync=0, unconfirmed=0, localOpen=0,
                                transfer=t and t["id"], canRestoreRules=bool(t) and t["lastRevision"] == self.policy["revision"],
                                reservations=self.open if t else 0, importedOpen=self.open if t else 0, verifiedMail=0, mailAttention=0, openIssues=0, watchlists=0))

    def plan(self, given):
        export, members, warnings = given["export"], [], {"exactEpisodesOff", "enableHouseholdRules", "leaveInFlightWithSeerr", "verifyRecipientsAgain",
                                                          "reviewWatchlists", "reviewIssueAccess", "retainInheritedAccessSeparately", "skipUnlinked", "unsupportedPermissions"}
        assert export["users"] == self.users and given["enable"] is True and given["samples"] == []
        bridge = export["bridge"]
        for u in export["users"]:
            admin = bool(u["permissions"] & ADMIN)
            seerr = dict(movies="automatic", seasons="automatic" if admin else "review", movies4k="automatic" if admin else "deny",
                         seasons4k="automatic" if admin else "deny", episodes="deny", episodes4k="deny", movieQuota=dict(limit=0, days=7),
                         seasonQuota=dict(limit=u["tvQuotaLimit"] or 0, days=7), seasonsPerShow=0, seasonsPerShow4k=0)
            to = dict(seerr)
            if admin and not export["approveAdmins"]:
                to.update(movies="review", seasons="review", movies4k="review", seasons4k="review")
            if bridge and not admin:
                to.update(seasons="automatic", seasonsPerShow=bridge["seasonsPerShow"])
            members.append(dict(user=u["id"], account=u["plexId"] and str(u["plexId"]), membership="inherited" if u["plexId"] else "missing", included=bool(u["plexId"]),
                                group=None, unsupportedPermissions=u["permissions"] & (MANAGE | ISSUES | ADMIN), issues=u["permissions"] & ISSUES, watchlist=u["watchlist"],
                                notifications=u["notifications"], exempt=False, seerr=seerr, previous=seerr, proposed=to))
        warnings.add("administratorsApproved" if export["approveAdmins"] else "administratorsRequireReview")
        if bridge:
            warnings |= {"bridgeSeasonLimit", "approvePendingHdSeasons"}
        if export["useDefaults"]:
            warnings.add("replaceHouseholdDefaults")
        return dict(previewHash="seen-" + str(hash(json.dumps(given, sort_keys=True))), revision=self.policy["revision"], portalRevision=4, currentlyEnabled=False, enable=True,
                    plan=dict(policy={}, members=members, warnings=sorted(warnings), blockers=["finishUnmatchedRequests"] if self.stray else []), samples=[],
                    history=88, unmatchedHistory=2, unmatchedInFlight=self.stray, inFlight=9, canGoOn=5, active=None)

    def __call__(self, route):
        req = route.request
        path, method = urlsplit(req.url).path.removeprefix("/api/v1/"), req.method
        body = json.loads(req.post_data) if req.post_data else {}
        reply = lambda status, data: route.fulfill(status=status, json=data)
        if path.startswith("takeovers/seerr/"):
            if method != "GET":
                self.orders.append(path)
            return reply(*self.own.answer("seerr", "Seerr", self.may("seerr", "pause-requests"), method, path.split("/")[-1], body))
        if not path.startswith("requests/"):
            return super().__call__(route)
        if method != "GET" and path != ROOT + "/preview":
            self.sent.append((method, path, body))
            self.orders.append(path)
        if (method, path) in self.fail:
            return reply(*self.fail.pop((method, path)))
        if path == "requests/cutover":
            return reply(200, self.cutover())
        if path == "requests/policies":
            return reply(200, self.policy)
        if path == "requests/viewers":
            return reply(200, self.viewers)
        if path == "requests/viewers/policy":
            if method == "PUT":
                assert body["revision"] == self.portal["revision"] and body["connectionRevision"] == 2, body
                assert body["machine"] == ("machine-1" if body["autoEnroll"] else None), body
                self.portal.update(singularrOnly=body["singularrOnly"], autoEnroll=body["autoEnroll"], active=body["autoEnroll"], revision=self.portal["revision"] + 1)
                if body["singularrOnly"]:
                    self.viewers = [v for v in self.viewers if v["source"] == "native"]
            return reply(200, self.portal)
        if path.startswith("requests/viewers/"):
            v = next(v for v in self.viewers if v["plexAccountId"] == path.split("/")[-1])
            assert body == dict(allowed=True, onlyIfSynced=True), body
            v["source"] = "native"
            return reply(200, v)
        if path == ROOT + "/source":
            return reply(200, dict(export=dict(version=1, defaultPermissions=REQUEST | AUTO_MOVIES, defaultQuotas=dict(movie=dict(quotaLimit=0, quotaDays=7), tv=dict(quotaLimit=0, quotaDays=7)),
                                               users=self.users, bridge=None, useDefaults=False, replace=[], approveAdmins=False),
                                   people=[dict(user=n, name=name) for n, name in NAMES.items()], requests=dict(total=90, open=9)))
        if path == ROOT + "/preview":
            return reply(200, self.plan(body))
        if path == ROOT + "/apply":
            seen = self.plan(body["input"])
            assert (body["previewHash"], body["acknowledge"], body["confirm"]) == (seen["previewHash"], seen["plan"]["warnings"], True), body
            self.policy.update(revision=self.policy["revision"] + 1, enabled=True)
            self.transfer = dict(id=3, appliedRevision=self.policy["revision"], lastRevision=self.policy["revision"], revertedRevision=None, asked=body["input"])
            return reply(200, self.transfer)
        if path == ROOT + "/3/open":
            assert self.portal["singularrOnly"] and body == dict(revision=self.policy["revision"], confirm=True), body
            self.policy["revision"] += 1
            self.transfer["lastRevision"] = self.policy["revision"]
            self.open = 0
            return reply(200, dict(transfer=self.transfer, moved=5, left=4))
        if path == ROOT + "/3/rollback":
            assert not self.portal["singularrOnly"], "Seerr takes requests again before its own go back"
            assert body == dict(revision=self.policy["revision"], confirm=True, keepRules=self.transfer["lastRevision"] != self.policy["revision"]), body
            self.transfer, self.open = None, 9
            self.policy["revision"] += 1
            return reply(200, dict(id=3))
        if path == ROOT + "/3":
            return reply(200, self.transfer)
        if path == ROOT + "/3/history":
            return reply(200, [dict(requestId=n, kind="movie" if n % 2 else "show", tmdbId=600 + n, is4k=n == 4, seasons=[] if n % 2 else [1, 2], status=s, releasedRevision=r)
                               for n, s, r in ((1, "available", None), (2, "processing", 3), (3, "declined", None), (4, "approved", 3))])
        if path.endswith("/release") or path.endswith("/retire"):
            return reply(200, self.transfer)
        return reply(200, self.answers.get(path, {}))


def whole_way(browser, base, width, theme):
    """Everything is read from Seerr, looked at, switched and given back: no file, no script."""
    world = Household()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + GUIDE + "seerr")
    expect(page.get_by_role("heading", name="Take over requests from Seerr")).to_be_visible()
    for ident, value in (("connect", "done"), ("bring", "now"), ("trial", "later"), ("switch", "later"), ("back", "later")):
        state(page, ident, value)
    bring = step(page, "bring")
    for text in ("6 people", "88 requests", "2 more stay in Seerr", "5 open requests", "4 open requests", "requests.example.org", "Email addresses", "Plex Watchlists", "Old account",
                 "Managing people and settings"):
        expect(bring).to_contain_text(text)
    table = bring.locator(".tk-people tbody tr")
    expect(table).to_have_count(3)
    expect(table.nth(0)).to_contain_text("Riley, Alex, Kim and 1 more")
    expect(table.nth(0).locator("td")).to_have_text(["Approved at once", "You approve", "Not offered", "None"])
    expect(table.nth(2).locator("td")).to_have_text(["Approved at once", "You approve", "Not offered", "At most 3 seasons in 7 days"])
    # A choice is worked out again by the server, and the table says what differs from Seerr.
    shows = page.get_by_label("Shows that wait for you in Seerr (5 people)")
    shows.select_option("2")
    expect(table.nth(0).locator("td").nth(1)).to_have_text("Approved at onceIn Seerr: you approve")
    expect(table.nth(0).locator("td").nth(3)).to_have_text("At most 2 seasons of one show")
    expect(shows).to_have_value("2")
    expect(shows).to_be_focused()
    admins = page.get_by_label("Approve what Sam asks for at once, 4K too, as Seerr does")
    expect(admins).to_be_checked()
    admins.uncheck()
    expect(table.filter(has_text="Sam")).to_contain_text("You approve")
    admins.check()
    expect(table.filter(has_text="Sam").locator("td").nth(0)).to_have_text("Approved at once")
    assert not world.sent, world.sent
    no_sideways(page)
    save(page, "takeover-seerr-1-read", width, theme)
    page.get_by_role("button", name="Copy people, rules and requests").click()
    ends(page, "Copied. Seerr was not changed and still takes the requests.")
    asked = world.transfer["asked"]["export"]
    assert asked["bridge"] == dict(seasonsPerShow=2, exemptUsers=[], approvePending=True) and asked["approveAdmins"] and asked["useDefaults"], asked
    assert not world.portal["singularrOnly"]
    for ident, value in (("bring", "done"), ("trial", "open"), ("switch", "now"), ("back", "open")):
        state(page, ident, value)
    expect(step(page, "trial").get_by_role("link", name="Open the request site")).to_have_attribute("href", SITE + "/")
    switch = step(page, "switch")
    expect(switch).to_contain_text("9 requests are still open in Seerr")
    expect(switch.locator('[data-check="movies"]')).to_contain_text("Requests for movies go to Movies")
    expect(switch.locator('[data-check="shows"]')).to_contain_text("No library of Singularr takes shows yet")
    expect(switch.get_by_role("link", name="Take shows over from Sonarr")).to_have_attribute("href", re.compile("from=sonarr$"))
    expect(switch.get_by_role("radio", name=re.compile("^The 6 people who can ask today"))).to_be_checked()
    # Asking in Seerr itself goes off with the switch. The permission for it is asked for right here.
    shut = switch.get_by_role("checkbox", name=re.compile("^Turn asking off in Seerr"))
    expect(shut).to_be_checked()
    expect(switch).to_contain_text("For 6 people and anyone new. Administrators can always ask there")
    expect(switch.locator(".tk-allow")).to_contain_text("turn asking in Seerr off, and on again on the way back")
    shut.uncheck()
    expect(switch.locator(".tk-allow")).to_have_count(0)
    shut.check()
    no_sideways(page)
    save(page, "takeover-seerr-2-trial", width, theme)
    expect(page.locator("[data-jobs-line]")).to_have_text("Singularr does 1 of 9 jobs here")
    world.orders.clear()
    switch.get_by_role("button", name="Switch to Singularr").click()
    agree(page, "Switch to Singularr")
    ends(page, "Singularr takes the requests now.")
    # Everyone keeps access before Seerr stops giving it, and the open requests follow the switch.
    assert world.orders == [f"requests/viewers/{n}" for n in range(1001, 1007)] + ["requests/viewers/policy", ROOT + "/3/open", "takeovers/seerr/pause"], world.orders
    assert world.own.calls == [("off", ["2", "3", "4", "5", "6", "7", "new"])] and world.may("seerr", "pause-requests"), world.own.calls
    assert len(world.viewers) == 6 and not world.portal["autoEnroll"]
    for ident, value in (("bring", "done"), ("trial", "done"), ("switch", "done"), ("back", "open")):
        state(page, ident, value)
    expect(switch).to_contain_text("Tell people the new address: requests.example.org")
    expect(switch.locator('[data-check="off"]')).to_contain_text("Only administrators can still ask in Seerr")
    expect(switch.locator('[data-check="shows"]')).to_contain_text("No library of Singularr takes shows yet")
    expect(page.locator("[data-jobs-line]")).to_have_text("Singularr does 2 of 9 jobs here")
    save(page, "takeover-seerr-3-done", width, theme)
    expect(step(page, "back")).to_contain_text("Everyone who could ask in Seerr can again, as before.")
    world.orders.clear()
    page.get_by_role("button", name="Give it back to Seerr").click()
    agree(page, "Give it back")
    ends(page, "Seerr takes the requests again.")
    assert not world.portal["singularrOnly"] and world.transfer is None
    assert world.orders == ["takeovers/seerr/resume", "requests/viewers/policy", ROOT + "/3/rollback"] and not world.own.kept, world.orders
    state(page, "bring", "now")
    assert not errors, errors
    page.close()


def stops_and_goes_on(browser, base, width):
    """Each stop is told, and the same guide goes on from there: a change in between, a move that did not arrive."""
    world = Household()
    page, errors = open_page(browser, width, world)
    page.goto(base + GUIDE + "seerr")
    world.fail[("POST", ROOT + "/apply")] = (409, dict(title="Check the transfer", detail="Preview the current settings."))
    page.get_by_role("button", name="Copy people, rules and requests").click()
    ends(page, "Stopped. What is ticked below is done and stays.")
    expect(page.locator(".tk-said")).to_contain_text("Look at it again, then copy.")
    page.get_by_role("button", name="Copy people, rules and requests").click()
    ends(page, "Copied. Seerr was not changed and still takes the requests.")
    step(page, "switch").get_by_role("radio", name=re.compile("^Everyone on Living room")).check()
    step(page, "switch").get_by_role("checkbox", name=re.compile("^Turn asking off in Seerr")).uncheck()
    expect(step(page, "switch").get_by_role("radio", name=re.compile("^Everyone on Living room"))).to_be_checked()
    world.fail[("POST", ROOT + "/3/open")] = (409, dict(title="Check the transfer", detail="The rules changed meanwhile."))
    step(page, "switch").get_by_role("button", name="Switch to Singularr").click()
    agree(page, "Switch to Singularr")
    ends(page, "Stopped. What is ticked below is done and stays.")
    assert world.portal["autoEnroll"] and not any(p.startswith("requests/viewers/1") for p in world.orders), world.orders
    page.reload()
    state(page, "switch", "now")
    expect(step(page, "switch")).to_contain_text("9 requests were still open in Seerr")
    page.get_by_role("button", name="Go on with the open requests").click()
    ends(page, "The open requests are sorted out.")
    state(page, "switch", "done")
    # Left on at the switch, it can still be turned off afterwards, here.
    assert not world.own.calls
    expect(step(page, "switch").locator('[data-check="off"]')).to_contain_text("6 people and anyone new can still ask in Seerr")
    step(page, "switch").get_by_role("button", name="Turn asking off in Seerr").click()
    agree(page, "Turn it off")
    ends(page, "Only administrators can still ask in Seerr.")
    # A rule changed since is kept by the way back, and the page says so first.
    world.policy["revision"] += 1
    page.reload()
    expect(step(page, "back")).to_contain_text("The rules stay as they are now, because you changed them since.")
    page.get_by_role("button", name="Give it back to Seerr").click()
    agree(page, "Give it back")
    ends(page, "Seerr takes the requests again.")
    assert not errors, errors
    page.close()


def waits(browser, base, width):
    """What keeps it from coming over or from the switch is said with what to do, and the button waits."""
    world = Household()
    world.stray = [12, 15]
    page, errors = open_page(browser, width, world)
    page.goto(base + GUIDE + "seerr")
    bring = step(page, "bring")
    expect(bring.locator("[data-why]")).to_have_text("Singularr cannot tell who asked for requests #12 and #15, or for what. Finish or delete them in Seerr, then read again.")
    expect(bring.get_by_role("button", name="Copy people, rules and requests")).to_be_disabled()
    world.stray = []
    bring.get_by_role("button", name="Read again").click()
    expect(bring.get_by_role("button", name="Copy people, rules and requests")).to_be_enabled()
    world.origin, world.portal["server"], world.portal["machine"] = None, None, None
    page.get_by_role("button", name="Copy people, rules and requests").click()
    ends(page, "Copied. Seerr was not changed and still takes the requests.")
    switch = step(page, "switch")
    expect(switch.locator('[data-check="address"]')).to_contain_text("The request site has no address yet")
    expect(switch.get_by_role("button", name="Switch to Singularr")).to_be_disabled()
    expect(switch.get_by_role("radio", name=re.compile("^Everyone on your Plex server"))).to_be_disabled()
    world.fail[("GET", "requests/cutover")] = (503, dict(title="Database unavailable"))
    switch.get_by_role("button", name="Read again").click()
    expect(page.get_by_role("heading", name="Seerr could not be read")).to_be_visible()
    assert not errors, errors
    page.close()


def offered(browser, base, width):
    """Said once on any page, kept on Services, and the way in from Requests."""
    world = Household()
    page, errors = open_page(browser, width, world)
    page.add_init_script("for (const key of ['seen', 'later']) localStorage.setItem('mq:takeover:' + key, JSON.stringify(['radarr', 'sonarr', 'tautulli']))")
    page.goto(base + "/?view=home")
    toast = page.locator(".mq-toast")
    expect(toast).to_contain_text("Seerr is connected. Singularr can take your requests over from it.")
    expect(toast.get_by_role("link", name="See how")).to_have_attribute("href", re.compile(r"view=takeover&from=seerr$"))
    page.goto(base + "/settings#tab=integrations")
    expect(page.locator('.tk-offer [data-offer="seerr"]')).to_contain_text("Seerr does your requests.")
    page.goto(base + "/settings#tab=integrations&view=paths")
    link = page.locator('.jb-row[data-job="requests"] .jb-change').get_by_role("link", name=re.compile("^Switch to Singularr"))
    expect(link).to_have_attribute("href", re.compile("from=seerr$"))
    page.goto(base + "/requests#tab=migration")
    page.get_by_role("link", name="Take requests over").click()
    expect(page.get_by_role("heading", name="Take over requests from Seerr")).to_be_visible()
    assert not world.sent, world.sent
    # Afterwards the same page is the receipt: what came over, and what still keeps someone from asking again.
    page.get_by_role("button", name="Copy people, rules and requests").click()
    ends(page, "Copied. Seerr was not changed and still takes the requests.")
    page.goto(base + "/requests#tab=migration")
    rows = page.locator("[data-list] .ra-line")
    expect(rows).to_have_count(4)
    expect(rows.nth(0)).to_contain_text(re.compile(r"Movie 601\s*#1"))
    expect(rows.nth(0)).to_contain_text("Available · Held")
    expect(rows.nth(3)).to_contain_text(re.compile(r"Show 604 · 4K · Seasons 1, 2\s*#4"))
    expect(rows.get_by_role("button", name="Release")).to_have_count(1)
    rows.nth(0).get_by_role("button", name="Release").click()
    agree(page, "Release")
    expect(page.locator(".ra-report")).to_have_text("Released.")
    assert world.sent[-1] == ("POST", ROOT + "/3/history/1/release", dict(revision=2, confirm=True)), world.sent[-1]
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            widths = list(map(int, os.environ.get("WIDTHS", ",".join(map(str, SIZES))).split(",")))
            for width in widths:
                for theme in ("dark", "light"):
                    whole_way(browser, base, width, theme)
                print(width, "requests takeover passed in both themes", flush=True)
            for case in (stops_and_goes_on, waits, offered):
                case(browser, base, widths[0])
                print(case.__name__.replace("_", " "), "passed", flush=True)
            browser.close()
        server.shutdown()
