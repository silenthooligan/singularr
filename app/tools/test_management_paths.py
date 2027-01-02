"""Check both setup paths against the workspace HTTP API contract in Chromium."""
from copy import deepcopy
import json
import os
import re
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright


class QuietFiles(SimpleHTTPRequestHandler):
    def translate_path(self, path):
        local = Path(super().translate_path(path))
        if not local.suffix and local.with_suffix(".html").is_file():
            return str(local.with_suffix(".html"))
        return str(local)

    def copyfile(self, source, outputfile):
        try:
            super().copyfile(source, outputfile)
        except (ConnectionAbortedError, ConnectionResetError, BrokenPipeError):
            pass

    def log_message(self, *args):
        pass


class QuietServer(ThreadingHTTPServer):
    """The checks' file server. A page asks for all its scripts and stylesheets at once; the default backlog of
    five refuses some of them on Windows now and then, and the page never draws."""
    request_queue_size = 128


WEB = Path(__file__).resolve().parents[1] / "web"


def give_an_act(page):
    """Rows of a live library can be picked only when something can be done with them, which Movies and Shows do not
    offer yet. This gives the two pages one act that works, so a check can still pick rows. Call it before the page opens."""
    def with_act(route):
        name = route.request.url.split("?")[0].rsplit("/", 1)[1]
        code = (WEB / "js/pages" / name).read_text(encoding="utf-8")
        assert code.count("        bulk: [\n") == 1, name
        route.fulfill(content_type="text/javascript",
                      body=code.replace("        bulk: [\n", "        bulk: [{ label: 'Check', onIds: () => {} },\n"))
    page.route(re.compile(r"/js/pages/(movies|shows)\.js"), with_act)


def check_rehearsal(page):
    """No calls to either manager, no saving a hypothetical plan."""
    result = page.evaluate("""() => {
      const {sample,forward,reverse}=MQ.monitoringExample;
      const copy=structuredClone;
      const movie=sample('movie'), series=sample('show');
      series.native['example/show/2010/season/1/episode/3']=true;
      series.native['example/show/201/season/1/episode/2']=true;
      const a=forward(movie), b=forward(series);
      const current=copy(b.after);
      const restored=reverse(b,current);
      const change=fn=>{
        const now=copy(b.after);
        fn(now);
        return !!reverse(b,now).blocked;
      };
      const reject=(fn,initial=movie)=>{
        const spec=copy(initial);
        fn(spec);
        return !!forward(spec).blocked;
      };
      return {
        exactReturn:JSON.stringify(restored.restored)===JSON.stringify(series),
        sourceUnchanged:JSON.stringify(movie)===JSON.stringify(sample('movie')),
        bindings:a.bindings,versions:a.versions,choices:b.choices,episodes:b.episodes,
        watch:a.watch,retained:a.retained,lost:a.lost,history:a.after.history,
        held:[
          reject(m=>m.claims.push({...m.claims[0],owner:'other',folder:'/different'})),
          reject(m=>m.claims.push({...m.claims[0],owner:'other',folder:m.folder+'/nested',category:'new'})),
          reject(m=>m.claims.push({...m.claims[0],folder:'/examples',category:'new'})),
          reject(m=>m.claims=[]),reject(m=>m.claims[0].owner='native'),reject(m=>m.folder=''),
          reject(m=>m.category=''),reject(m=>m.pending=2),reject(m=>m.paused=false),
          reject(m=>m.complete=false),reject(m=>m.list=null),reject(m=>m.excluded=null),
          reject(m=>m.history[0].managerId=55),reject(m=>m.titles[1].tmdb=201),
          reject(m=>m.titles[1].managerId=7),reject(m=>m.titles[1].tmdb=null),
          reject(m=>m.titles[0].cuts[1].edition='theatrical'),
          reject(m=>m.titles[0].cuts[1].file=72),reject(m=>m.titles[0].monitored=null),
          reject(m=>m.native['example/movie/201']=false),
          reject(m=>m.native['example/show/201/season/1/episode/3']=true,series),
          reject(m=>m.native['example/show/201/season/2']=false,series),
          reject(m=>m.titles[0].overrides[2].providerId=null,series),
          reject(m=>m.titles[0].overrides.push({season:2,episode:3,monitored:true,providerId:9002}),series),
          change(m=>m.history.push({managerId:8,event:'grab'})),change(m=>m.pending++),
          change(m=>m.native['example/show/202']=true),change(m=>m.list.push(205)),
          change(m=>m.excluded.push(202)),change(m=>m.library='other'),
          change(m=>m.titles[0].overrides[2].providerId++),change(m=>m.claims[0].owner='previous')
        ]
      };
    }""")
    assert result["exactReturn"] and result["sourceUnchanged"]
    assert result["bindings"]["previous/sample/movie/7"] == "example/movie/201"
    assert set(result["versions"].values()) == {"example/movie/201/cut/"+c for c in ["extended","theatrical"]}
    assert result["choices"] == {"example/show/201": True, "example/show/201/season/0": False,
        "example/show/201/season/1": False, "example/show/201/season/1/episode/2": True,
        "example/show/202": False, "example/show/203": True}
    assert result["episodes"] == {"example/show/201/season/1/episode/2": 9002}
    assert result["watch"] == result["lost"] == ["example/movie/202", "example/movie/203"]
    assert result["retained"] == ["example/movie/201"]
    assert result["history"] == [{"managerId": 7, "event": "import"}]
    assert all(result["held"]), [i for i, v in enumerate(result["held"]) if not v]


def confirm_default(page, width, question):
    label = "Change default" if width >= 901 else "Switch path"
    dialog = page.get_by_role("dialog", name=question, exact=True)
    return dialog.get_by_role("button", name=label, exact=True)


def check(browser, base, width, locked):
    page = browser.new_page(viewport={"width": width, "height": 850})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    # Locked: a configured Radarr selects the Connected stack. Open: a Connected stack saved before a manager was
    # required, with none configured.
    state = {"value": "connected", "impact_down": True}
    writes = []
    types = [
        {"type": "radarr", "label": "Radarr", "group": "manager", "selectsConnected": True},
        {"type": "tdarr", "label": "Tdarr", "group": "worker"},
        {"type": "tautulli", "label": "Tautulli", "group": "playback"},
        {"type": "prowlarr", "label": "Prowlarr", "group": "indexers", "available": True},
    ]

    def api(route):
        path = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if path in ("setup", "integrations/plex/connection"):
            return route.fulfill(status=404,json={})
        if route.request.method == "PATCH":
            assert path == "settings" and not locked
            payload = route.request.post_data_json["values"]
            writes.append(payload)
            if len(writes) == 1:
                route.fulfill(status=422, json={"errors": {"general.managementPath": "Please retry"}})
                return
            state["value"] = payload["general.managementPath"]
            route.fulfill(json={"saved": ["general.managementPath"]})
            return
        field = {"key": "general.managementPath", "type": "select", "value": state["value"],
                 "source": "integration" if locked else "saved", "editable": not locked}
        replies = {"whoami": {"kind": "owner"}, "workspace": {"name": "Test", "libraries": []},
                   "settings": {"sections": [{"id": "general", "groups": [{"id": "management", "fields": [field]}]}]},
                   "integrations": {"integrations": [{"id": "movies", "name": "Movies service", "type": "radarr", "configured": True}] if locked else [],
                                    "types": types, "editable": False,
                                    "groups": [{"id": "manager", "label": "Managers"}, {"id": "worker", "label": "Workers"}, {"id":"playback","label":"Playback"}, {"id":"indexers","label":"Indexers"}]}}
        replies.update(libraries={"libraries":[]}, people={"people":[],"roles":[]}, rules={"profiles":[]})
        if path == "setup/comparison":
            assert route.request.method == "GET" and locked
            q = parse_qs(urlsplit(route.request.url).query)
            assert q["manager"] == q["library"] == ["movies"]
            selected = q.get("section") == ["theater"]
            report = {
                "manager":"movies","library":"movies","managerCurrent":True,"nativeProfile":"movies-uhd","listingComplete":True,"pruneOnRemoval":True,"page":1,"pageSize":25,
                "sections":[{"library":"theater","name":"Cinema"}],
                "section":{"discovery":{"state":"ready"}} if selected else None,
                "roots":["/movies"],"destinations":[],"mapping":[],"schedules":[],"recovery":[],
                "queue":[{"title":"Conflict","competing":True}],
                "counts":[{"group":"managerOnly" if selected else "unverified","count":1}],
                "titles":[{"title":"Sample <movie>","id":2,"tmdbId":310,"managerIds":[5],"editions":[],
                    "group":"managerOnly" if selected else "unverified","binding":"movies-hd","profile":"HD","retained":False}],
                "scopes":[{"titleId":2,"manager":False,"native":True}],
                "files":[{"titleId":2,"engine":"movies","id":12,"arrScore":15,"arrCustomFormats":["Sound"]}],
            }
            if q.get("copyId") == ["12"]:
                assert q["titleId"] == ["2"] and selected
                report["scoring"]={"managerScore":15,"managerFormats":[],"heldPoints":[],"searchAgeSeconds":45,
                    "managerOffers":[{"approved":False,"score":40,"reasons":["Manager cutoff met"],"formats":[]}],
                    "native":{"profile":"movies-uhd","files":[{"name":"sample.mkv","score":35}],"minimumGain":10,"minimumScore":20,"cutoffScore":70,
                        "decision":{"action":"take","reason":{"label":"Better quality"}},
                        "offers":[{"name":"Sample.1080p","score":55,"accepted":True,"reasons":[],"parts":[]}]}}
            return route.fulfill(json=report)
        if path == "setup/impact" and state["impact_down"]:
            state["impact_down"] = False
            return route.fulfill(status=503, json={})
        replies["setup/impact"] = {
            "work":[{"library":"native", "imports":2, "unsettledGrabs":1, "activeDownloads":3}],
            "claims":[{"manager":"movies", "claims":2, "overlapping":1}],
            "identities":[{"manager":"movies", "library":"movies", "onServer":3, "exclusive":2, "shared":1}],
            "schedules":[{"key":"movies:titles", "integration":"movies", "enabled":True, "pending":True}]}
        replies["setup/managers"] = [{"manager":"movies", "kind":"movie", "library":"movies",
            "profiles":["HD","High"], "mappings":{"HD":"Movies","High":None}, "lastTitlesAt":"2026-12-03T13:00:00Z", "ok":True,
            "roots":["/data/movies"], "unmapped":1, "unmatched":0}] if locked else []
        replies["libraries"] = {"libraries":[{"id":"native", "name":"Local films", "kind":"movie",
            "management":"native", "roots":["/data/movies/hd"], "profile":"local-hd"}]}
        route.fulfill(content_type="application/json", body=json.dumps(replies.get(path, {})))

    page.route("**/api/v1/**", api)
    page.goto(base + "/setup.html")
    native = page.get_by_role("radio", name="Manage with Singularr", exact=False)
    connected = page.get_by_role("radio", name="Keep Radarr or Sonarr", exact=False)
    go = page.get_by_role("button", name="Continue")

    if width > 900:
        page.locator("[data-impact]").click()
        pane = page.get_by_role("dialog", name="Management impact")
        expect(pane).to_contain_text("Inventory unavailable")
        pane.get_by_role("button", name="Retry").click()
        expect(pane).to_contain_text("2 open imports")
        expect(pane).to_contain_text("3 active downloads")
        expect(pane).to_contain_text("1 overlapping download claim.")
        expect(pane.locator(".pi-warnings dt")).to_contain_text(["Singularr work", "Queue"])
        expect(pane).to_contain_text("movies:titles")
        expect(pane).to_contain_text("Work pending")
        if locked:
            expect(pane).to_contain_text("HD → Movies")
            expect(pane).to_contain_text("High → Unmapped")
            expect(pane).to_contain_text("3 also in Plex")
            expect(pane).to_contain_text("2 only here")
            expect(pane).to_contain_text("Possible folder overlap")
            pane.get_by_role("button", name="Compare with Singularr").click()
            pane.locator("[data-compare-section]").select_option("theater")
            pane.locator('[data-compare-group="managerOnly"]').click()
            expect(pane.locator('[data-compare-group="managerOnly"]')).to_have_attribute("aria-pressed", "true")
            report=pane.locator("[data-rehearsal]")
            report.locator("summary").first.click()
            expect(report).to_contain_text("1 disagree with Singularr")
            expect(report).to_contain_text("Check queued work")
            report.locator("[data-practice=start]").click()
            expect(report).to_contain_text("1 of 2 records visible")
            report.locator("[data-practice=return]").click()
            expect(report).to_contain_text("Sample restored")
            report.locator("[data-practice=switch]").click()
            expect(report).to_contain_text("S01E02 on")
            report.locator("[data-practice=start]").click()
            report.locator("[data-practice=change]").click()
            report.locator("[data-practice=return]").click()
            expect(report).to_contain_text("Reconcile changes")
            expect(report).to_contain_text("Singularr owns the sample folder")
            assert pane.evaluate("(el) => el.scrollWidth <= el.clientWidth + 1")
            report.locator("[data-practice=resolve]").click()
            report.locator("[data-practice=return]").click()
            expect(report).to_contain_text("Sample restored")
            report.locator("summary").first.click()
            check_rehearsal(page)
            pane.locator("[data-loss]").check()
            expect(pane).to_contain_text("At risk of leaving the catalog")
            expect(pane).to_contain_text("Sample <movie>")
            pane.get_by_text("Monitoring and files",exact=True).click()
            pane.get_by_role("button",name="Compare scores").click()
            expect(pane).to_contain_text("Manager cutoff met")
            expect(pane).to_contain_text("Singularr would take")
            expect(pane).to_contain_text("+35 points")
            assert pane.evaluate("(el) => el.scrollWidth <= el.clientWidth + 1")
            rules = pane.get_by_role("link",name="movies-hd in Rules")
            expect(rules).to_have_attribute("href",re.compile("profile=movies-hd"))
            page.route("**/rules.html*", lambda route:route.fulfill(content_type="text/html", body="Rules"))
            rules.click()
            page.go_back()
            expect(pane).to_contain_text("Manager cutoff met")
            expect(pane.locator("[data-loss]")).to_be_checked()
            pane.get_by_role("button", name="Back to results").click()
            expect(pane.locator('[data-compare-group="managerOnly"]')).to_have_attribute("aria-pressed","true")
        else:
            expect(pane).to_contain_text("No configured manager")
        expect(pane.get_by_role("button", name="Change default")).to_have_count(0)
        page.keyboard.press("Escape")
        assert not writes

    def check_scope():
        writes_seen = []

        def record(request):
            if request.method not in ("GET", "HEAD", "OPTIONS"):
                writes_seen.append(request.method)

        page.on("request", record)
        summary = page.get_by_text("Music, subtitles, retention and cleanup", exact=True)
        expect(summary).to_be_visible()
        summary.press("Enter")
        details = page.locator("details").filter(has=summary)
        expect(details.locator("p").first).to_be_visible()
        expect(details).to_contain_text("browse the music on the media server")
        expect(details).to_contain_text("download new albums")
        expect(details).to_contain_text("missing subtitles")
        expect(details).to_contain_text("retention rules")
        expect(details).to_contain_text("clean up downloads")
        expect(details).to_contain_text("write access unchanged")
        expect(details).to_contain_text("Settings")
        expect(details).to_contain_text("Integrations")
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        summary.press("Space")
        expect(summary).to_be_focused()
        expect(details.locator("p").first).to_be_hidden()
        page.remove_listener("request", record)
        assert not writes_seen, writes_seen

    check_scope()
    if locked:
        expect(connected).to_be_checked()
        native.check()
        expect(go).to_be_disabled()
        expect(page.get_by_text("Installed managers ·", exact=False)).to_contain_text("Movies service")
        connected.check()
        go.press("Enter")
        assert not writes
    else:
        # The saved path stays without a question; a switch away from it is asked about first, and Cancel keeps it.
        expect(connected).to_be_checked()
        expect(page.locator(".su-stack [data-need='Required'] dt")).to_have_text(["Media server", "Catalog", "Search", "Import"])
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        connected.focus()
        page.keyboard.press("ArrowLeft")
        expect(native).to_be_checked()
        check_scope()
        expect(native).to_be_checked()
        go.press("Enter")
        page.get_by_role("dialog", name="Use Singularr by default?").get_by_role("button", name="Cancel").click()
        native.focus()
        page.keyboard.press("ArrowRight")
        expect(connected).to_be_checked()
        go.press("Enter")
    heading = page.get_by_role("heading", name="Connect the media server")
    expect(heading).to_be_focused()
    if not locked:
        assert not writes, writes
    page.get_by_role("link", name="Managers", exact=True).click()
    # A second Radarr is added in Settings. What is not connected yet opens its form here.
    if locked:
        expect(page.get_by_role("link", name="Radarr", exact=True)).to_have_attribute("href", "/settings?from=setup&step=integrations#tab=integrations&configure=radarr")
    else:
        expect(page.get_by_role("button", name="Radarr", exact=True)).to_be_enabled()
    expect(page.get_by_role("button", name="Tautulli", exact=True)).to_be_visible()
    expect(page.get_by_role("button", name="Prowlarr", exact=True)).to_be_enabled()
    info = page.get_by_text("Indexer helpers", exact=True)
    info.click()
    group = info.locator("..")
    expect(group).to_contain_text("Byparr")
    expect(group).to_contain_text("FlareSolverr")
    expect(group.get_by_role("link")).to_have_count(0)
    if not locked:
        page.goto(base + "/setup.html")
        expect(connected).to_be_checked()
        native.check()
        switch = confirm_default(page, width, "Use Singularr by default?")
        go.click()
        switch.click()
        expect(page.get_by_role("alert")).to_have_text("Please retry")
        go.click()
        switch.click()
        expect(heading).to_be_focused()
        assert writes == [{"general.managementPath": "native"}] * 2
        # Singularr asks for what Singularr cannot do by itself: no manager, and no optional service, in its steps.
        expect(page.get_by_role("link", name="Managers", exact=True)).to_have_count(0)
        page.get_by_role("link", name="Indexers", exact=True).click()
        expect(page.get_by_role("heading", name="Add indexers")).to_be_visible()
        expect(page.get_by_role("link", name="Radarr", exact=True)).to_have_count(0)
        expect(page.get_by_role("link", name="Tdarr", exact=True)).to_have_count(0)
        expect(page.get_by_role("link", name="Tautulli", exact=True)).to_have_count(0)
        expect(page.get_by_text("Indexer helpers", exact=True)).to_be_visible()
        expect(page.get_by_role("button", name="Prowlarr", exact=True)).to_be_enabled()
        # Singularr saved, the Connected stack needs a configured manager first.
        page.goto(base + "/setup.html")
        expect(native).to_be_checked()
        connected.check()
        expect(go).to_have_attribute("aria-disabled", "true")
        go.press("Enter")
        expect(page.get_by_role("heading", name="Who manages your libraries?")).to_be_visible()
        assert len(writes) == 2, writes
    assert not errors, errors
    page.close()


def library_editor(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 850})
    errors, writes = [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    binding = dict(source="plex", machine="one", section="2", kind="movie")
    choices = dict(mode="discovery", manager=None, profile=None, displayName=None, visible=True)
    revision = 0

    def api(route):
        nonlocal choices, revision
        name = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        lib = dict(id="cinema", name=choices["displayName"] or "Cinema", kind="movie", plexKey="2",
                   roots=[], locations=[], canConfigure=True, configured=revision>0, management=choices["mode"],
                   manager=choices["manager"], sidebarHidden=not choices["visible"])
        if name == "libraries/cinema/configuration":
            if route.request.method == "PATCH":
                body = route.request.post_data_json
                writes.append(body)
                if len(writes) == 1:
                    revision = 1
                    return route.fulfill(status=409, json={"detail":"Library changed.","revision":1})
                assert body["binding"] == binding and body["revision"] == revision
                choices = body["choices"]
                revision += 1
            return route.fulfill(json=dict(binding=binding,revision=revision,observedName="Cinema",
                choices=choices,discoveredManager=None,nativeProfiles=["film"],
                managers=[dict(id="radarr",name="Film manager", profiles=["hd"])]))
        answers = {"whoami":{"kind":"owner"},"workspace":{"name":"Test","libraries":[lib]},
                   "settings":{"sections":[{"id":"libraries","label":"Libraries","groups":[],"panels":["libraries"]}]},
                   "setup/impact":{"work":[], "claims":[]}, "libraries":{"libraries":[lib],"canCreate":True},"integrations":{"integrations":[],"types":[],"groups":[]},
                   "rules":{"profiles":[{"id":"film","label":"Film quality"},{"id":"hd","label":"HD"}]}}
        route.fulfill(json=answers.get(name, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/settings.html#tab=libraries")
    table = page.locator("[data-libs]")
    if width >= 901:
        table.locator('[data-folders-library="cinema"]').click()
    else:
        table.get_by_text("Cinema", exact=True).click()
    page.get_by_role("button", name="Configure library", exact=True).click()
    form = page.locator("#library-configuration")
    form.get_by_label("Managed by", exact=True).select_option("connected")
    form.get_by_label("Manager", exact=True).select_option("radarr")
    form.get_by_label("Mapped quality profile" if width >= 901 else "Default quality profile").select_option("hd")
    page.locator("[data-save-library]").click()
    if width >= 901:
        page.locator("[data-confirm-manager]").click()
    expect(form.get_by_role("alert")).to_contain_text("Library changed")
    page.get_by_role("button", name="Reload configuration").click()
    if width >= 901:
        assert form.locator('[name="mode"] option[value="native"]').evaluate("option => option.disabled")
        form.get_by_label("Managed by", exact=True).select_option("connected")
        form.get_by_label("Manager", exact=True).select_option("radarr")
        form.get_by_label("Mapped quality profile" if width >= 901 else "Default quality profile").select_option("hd")
    else:
        form.get_by_label("Managed by", exact=True).select_option("native")
        form.get_by_label("Default quality profile").select_option("film")
    form.get_by_label("Display name", exact=False).fill("Weekend movies")
    # Whether it stands in the sidebar is decided in one place, Arrange sidebar, and this leaves it as it was.
    expect(form.get_by_label("Show in the workspace sidebar")).to_be_hidden()
    page.locator("[data-save-library]").click()
    if width >= 901:
        page.locator("[data-confirm-manager]").click()
    expect(table.get_by_text("Weekend movies", exact=True)).to_be_visible()
    expect(table.get_by_text("Radarr" if width >= 901 else "Singularr Native", exact=True)).to_be_visible()
    if width >= 901:
        assert choices == dict(displayName="Weekend movies",mode="connected",profile="hd",manager="radarr",visible=True)
    else:
        assert choices == dict(displayName="Weekend movies",mode="native",profile="film",manager=None,visible=True)
    assert len(writes) == 2 and not errors, errors
    page.close()


def exercise_defined_library(page, base, retry=False):
    page.goto(base + "/settings#tab=libraries")
    page.get_by_role("button", name="Add library", exact=True).click()
    form = page.locator("#library-configuration")
    kind = form.get_by_label("Media type")
    kind.select_option("show")
    source = form.get_by_label("Media server section", exact=True)
    if retry:
        expect(source.locator("option")).to_have_count(2)
        source.select_option(label="TV · plex · Section 2")
    expect(form.get_by_role("status")).to_contain_text("No show mount")
    kind.select_option("movie")
    if retry:
        expect(source).to_have_value("")
        expect(source.get_by_role("option", name="Archive · plex · Section 3 (already linked)")).to_have_js_property("disabled", True)
        expect(source.get_by_role("option", name="Matinee · jellyfin", exact=True)).to_have_count(1)
        source.select_option(label="Films · plex · Section 1")
    form.get_by_label("Display name").fill("Fixture collection")
    form.get_by_label("Managed by", exact=True).select_option("catalog")
    form.get_by_label("Browse folders", exact=True).select_option("Family")
    pick = form.get_by_role("button", name="Use this folder")
    paths = form.locator("[data-destinations] li code")
    note = form.locator("[data-order-note]")
    expect(pick).to_be_enabled()
    pick.press("Enter")
    expect(paths.first).to_be_focused()
    expect(note).to_have_text("Added at position 1.")
    form.get_by_role("button", name="Up one folder").click()
    expect(form.locator("[data-current]")).to_have_text("/media/fixture")
    pick.press("Enter")
    expect(paths.nth(1)).to_be_focused()
    page.keyboard.press("Tab")
    move = form.get_by_role("button", name="Move /media/fixture earlier", exact=True)
    expect(move).to_be_focused()
    move.press("Enter")
    expect(paths.first).to_have_text("/media/fixture")
    expect(paths.first).to_be_focused()
    expect(note).to_have_text("Moved to position 1 of 2.")
    # Removing at the beginning keeps the next folder in reach. Removing the last
    # folder returns focus to the available picker without activating another action.
    form.get_by_role("button", name="Remove /media/fixture", exact=True).press("Enter")
    expect(paths.first).to_have_text("/media/fixture/Family")
    expect(paths.first).to_be_focused()
    form.get_by_role("button", name="Remove /media/fixture/Family", exact=True).press("Enter")
    expect(paths).to_have_count(0)
    expect(pick).to_be_focused()
    expect(note).to_contain_text("0 remaining.")
    pick.press("Enter")
    form.get_by_label("Browse folders", exact=True).select_option("Family")
    expect(pick).to_be_enabled()
    pick.press("Enter")
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.locator("[data-save-library]").click()
    if retry:
        expect(form.get_by_role("alert")).to_contain_text("Retry")
        page.locator("[data-save-library]").click()
    edit = page.get_by_role("button", name="Edit configuration", exact=True)
    expect(edit).to_be_visible()
    edit.click()
    expect(form.get_by_label("Display name")).to_have_value("Fixture collection")
    expect(form.locator("[data-destinations] li")).to_have_count(2)
    if retry:
        expect(source.locator("option:checked")).to_have_text("Films · plex · Section 1")
        source.select_option("")
    form.get_by_label("Display name").fill("Family archive fixture")
    page.locator("[data-save-library]").click()
    expect(page.get_by_role("heading", name="Family archive fixture", exact=True)).to_be_visible()
    page.get_by_role("button", name="Archive library", exact=True).click()
    dialog = page.get_by_role("dialog", name="Archive Family archive fixture?")
    if not dialog.count():
        dialog = page.locator("[role=dialog]").filter(has=page.locator("[data-confirm-archive]"))
    expect(dialog).to_contain_text("The files on disk, their folders and your media server stay as they are.")
    dialog.get_by_role("button", name="Cancel").click()
    expect(edit).to_be_visible()
    page.get_by_role("button", name="Archive library", exact=True).click()
    page.locator("[data-confirm-archive]").click()
    expect(page.get_by_role("button", name="Add library", exact=True)).to_be_visible()
    expect(page.locator("[data-libs]")).not_to_contain_text("Family archive fixture")


def library_creation(browser, base, width):
    from urllib.parse import parse_qs
    page = browser.new_page(viewport={"width": width, "height": 850})
    errors, keys = [], []
    page.on("pageerror", lambda error: errors.append(str(error)))
    record = None
    def api(route):
        nonlocal record
        req = route.request
        url = urlsplit(req.url)
        name = url.path.removeprefix("/api/v1/")
        section = []
        if record and not record["archived"]:
            d = record["definition"]
            c = d["choices"]
            section = [dict(id="lib-fixture",name=c["displayName"],kind=d["kind"],ownerDefined=True,
                            canConfigure=True,configured=True,management=c["mode"],roots=[],locations=[])]
        if name == "libraries" and req.method == "POST":
            keys.append(req.headers["idempotency-key"])
            if not record:
                record = dict(id="lib-fixture",revision=1,archived=False,definition=req.post_data_json)
                return route.fulfill(status=503,json={"detail":"Retry the creation request."})
            assert keys[0]==keys[1] and req.post_data_json==record["definition"]
            return route.fulfill(json=record)
        if name == "libraries/lib-fixture":
            if req.method == "PATCH":
                assert req.post_data_json["revision"] == record["revision"]
                assert record["definition"]["plexSource"]["section"] == "1"
                assert req.post_data_json["unlinkPlexSource"] is True
                record["revision"] += 1; record["definition"] = req.post_data_json["definition"]
            if req.method == "DELETE":
                assert parse_qs(url.query)["revision"] == [str(record["revision"])]
                record["archived"] = True
                return route.fulfill(status=204)
            return route.fulfill(json=record)
        if name == "libraries/lib-fixture/archive":
            c = record["definition"]["choices"]
            return route.fulfill(json=dict(revision=record["revision"],name=c["displayName"],kind=record["definition"]["kind"],
                                           own=c["mode"]=="native",titles=0,leaving=0,beside=[],underWay=0))
        if name == "libraries/folders":
            q=parse_qs(url.query); movie=q["kind"]==["movie"]; relative=q.get("relative",[""])[0]
            return route.fulfill(json=dict(root="/media/fixture" if movie else None,relative=relative,visible=movie,
                workspaceWritable=False,availableBytes=1024,children=["Family"] if movie and not relative else [],more=False))
        options=dict(managers=[],nativeProfiles=["film"])
        sources = [{"name":n, "binding":{"source":"plex","machine":"fixture-1","section":k,"kind":media},
                    "linkedLibrary": "other" if k == "3" else None} for k, n, media in
                   (("1","Films","movie"),("2","TV","show"),("3","Archive","movie"))]
        # A Jellyfin library is known by a long id, which stays off the page.
        sources.append({"name":"Matinee", "binding":{"source":"jellyfin","machine":"fixture-2","section":"f137a2dd21bbc1b99aa5c0f6bf02a805","kind":"movie"},"linkedLibrary":None})
        data = {"libraries":{"libraries":section,"canCreate":True},"libraries/options":{"movie":options,"show":options,"plexSources":sources},
            "whoami":{"kind":"owner"},"workspace":{"name":"Test","libraries":section},
            "settings":{"sections":[{"id":"libraries","label":"Libraries","groups":[],"panels":["libraries"]}]}}
        route.fulfill(json=data.get(name,{}))
    page.route("**/api/v1/**",api)
    exercise_defined_library(page,base,retry=True)
    assert record["archived"] and len(keys)==2 and not errors,errors
    page.close()

def onboarding(browser, base, width):
    sections = [
        {"id":"general", "label":"General", "groups":[]},
        {"id":"integrations","label":"Integrations","groups":[],"panels":["integrations"]},
        {"id":"people","label":"People","groups":[]},
    ]
    # A configured Radarr, so that the Connected stack can be picked: here the path is written with its step; `check`
    # has the refusal without a manager.
    groups = [{"id":"server","label":"Media servers"},{"id":"managers","label":"Managers"},{"id":"metadata","label":"Metadata"}]
    types = [
        {"type":"plex","label":"Plex","group":"server","max":1,"available":True,"fields":[
            {"key":"address","type":"url","placeholder":"http://plex:32400"},
            {"key":"token","type":"secret"}]},
        {"type":"tmdb","label":"TMDB","group":"metadata","max":1,"available":True,"fields":[]},
        {"type":"tvdb","label":"TVDB","group":"metadata","max":1,"available":True,"fields":[]},
        {"type":"radarr","label":"Radarr","group":"managers","available":True,"selectsConnected":True,"fields":[]},
    ]
    state = {"step": "path", "kind": "owner", "fail": False, "legacy": False, "plex": False, "path":"native","probe":False}
    reads, writes, errors = [], [], []
    ctx = browser.new_context(viewport={"width": width, "height": 890}, reduced_motion="reduce")
    def api(route):
        req = route.request
        name = urlsplit(req.url).path.removeprefix("/api/v1/")
        reads.append((req.method, name))
        if name == "whoami":
            if state["kind"] == "signed-out": return route.fulfill(status=401,json={})
            return route.fulfill(json={"kind": state["kind"], "name": "Taylor", "grants": []})
        if name == "integrations/plex/connection": return route.fulfill(status=404, json={})
        if name == "service-connections/tmdb":
            return route.fulfill(json={"id":"tmdb","source":"none","address":None,"user":None,"model":None,"keySet":False,
                                       "passwordSet":False,"connected":False,"editable":True,"unreadable":False,"revision":0})
        if name == "setup":
            if state["legacy"]: return route.fulfill(status=404, json={})
            if state.get("fail_read"): return route.fulfill(status=500, json={})
            if req.method == "PATCH":
                body = req.post_data_json
                writes.append(body)
                if state["fail"]:
                    state["fail"] = False
                    return route.fulfill(status=503, json={})
                if state.pop("pinned",False):
                    return route.fulfill(status=422,json={"errors":{"general.managementPath":"This deployment fixes the path"}})
                if body == state.get("previous") and body["step"] == state["step"]:
                    return route.fulfill(json={"step":state["step"]})
                if body["from"] != state["step"] or state["step"] == "complete":
                    return route.fulfill(status=409,json={"step":state["step"]})
                state["previous"] = body
                state["step"] = body["step"]
                if "managementPath" in body: state["path"] = body["managementPath"]
            return route.fulfill(json={"step": state["step"]})
        if name == "workspace":
            return route.fulfill(json={"name":"Studio","user":{"role":"owner","name":"Taylor"},
                                       "libraries":[],"integrations":[],"server":{}})
        if name == "settings":
            data = {"sections":deepcopy(sections)}
            data["sections"][0]["groups"].append({"id":"management","fields":[
                {"key":"general.managementPath","value":state["path"],"type":"select","editable":True}]})
            people = next(s for s in data["sections"] if s["id"] == "people")
            people["groups"] = [{"id":"defaults","label":"Defaults","fields":[
                {"key":"people.note","label":"Local edit","type":"text","value":"", "editable":True}]}]
            return route.fulfill(json=data)
        if name == "integrations":
            if state.get("fail_integrations"): return route.fulfill(status=503,json={})
            data = {"groups":groups, "types":types}
            data["editable"] = False
            data["integrations"] = [{"id":"studio-plex","source":"environment","type":"plex","name":"Studio Plex","state":"ok" if state["plex"] else "warn",
                                      "configured":state["plex"],"group":"server"},
                                    {"id":"tmdb","type":"tmdb","name":"TMDB","state":"warn",
                                     "configured":False,"group":"metadata"},
                                    {"id":"tvdb","type":"tvdb","name":"TVDB","state":"warn",
                                     "configured":False,"group":"metadata"},
                                    {"id":"radarr","type":"radarr","name":"Radarr","state":"ok",
                                     "configured":True,"group":"managers"}]
            return route.fulfill(json=data)
        if name == "integrations/studio-plex/test": return route.fulfill(json={"ok":state["probe"],"ms":8})
        if name == "integrations/studio-plex":
            return route.fulfill(json={"id":"studio-plex","settings":[
                {"key":"integrations.studio-plex.address","label":"Server address","type":"url","value":"http://plex:32400",
                 "env":"PLEX_URL", "source":"environment","editable":False, "part":"connection"},
                {"key":"integrations.studio-plex.token","label":"Token","type":"secret","set":False,
                 "env":"PLEX_TOKEN","source":"environment","editable":False,"part":"connection"}]})
        if name == "rules": return route.fulfill(json={"profiles":[]})
        if name == "people": return route.fulfill(json={"people":[], "roles":[]})
        if name in ("libraries","people"):
            return route.fulfill(json={name:[]})
        return route.fulfill(json={})

    ctx.route("**/api/v1/**",api)
    ctx.set_default_timeout(8000)
    page = ctx.new_page()
    page.on("pageerror",lambda err: errors.append(str(err)))
    page.add_init_script("""localStorage.setItem('mq:start','activity');
                          localStorage.setItem('mq:ws',JSON.stringify({name:'Old',libraries:[]}));""")
    page.goto(base + '/')
    expect(page).to_have_url(re.compile(r"/setup#step=path$"))
    expect(page.get_by_role("heading",name="Who manages your libraries?")).to_be_visible()
    stale_choice=ctx.new_page()
    stale_choice.goto(base+"/setup")
    expect(stale_choice.get_by_role("heading",name="Who manages your libraries?")).to_be_visible()
    page.bring_to_front()
    page.get_by_role("radio",name="Keep Radarr or Sonarr",exact=False).check()
    state["fail"] = True
    switch = confirm_default(page, width, "Use Radarr or Sonarr by default?")
    page.get_by_role("button",name="Continue").click()
    switch.click()
    expect(page.get_by_role("status")).to_contain_text("Could not save")
    assert state["step"] == "path"
    expect(page.get_by_role("radio",name="Keep Radarr or Sonarr",exact=False)).to_be_checked()
    assert writes[-1] == {"from":"path","step":"server","managementPath":"connected"}
    assert ("PATCH", "settings") not in reads
    state["pinned"] = True
    page.get_by_role("button",name="Continue").click()
    switch.click()
    expect(page.get_by_role("alert")).to_have_text("This deployment fixes the path")
    expect(page.get_by_role("radio",name="Keep Radarr or Sonarr",exact=False)).to_be_checked()
    assert state["step"] == "path" and ("PATCH","settings") not in reads
    page.get_by_role("button",name="Continue").click()
    switch.click()
    expect(page.get_by_role("heading",name="Connect the media server")).to_be_focused()
    stale_choice.bring_to_front()
    stale_choice.get_by_role("button",name="Continue").click()
    expect(stale_choice.get_by_role("status")).to_contain_text("another tab")
    assert state["path"] == "connected"
    stale_choice.close()
    expect(page.locator("#su-body input")).to_have_count(0)
    expect(page.get_by_role("button",name="Test",exact=True)).to_have_count(0)
    expect(page.get_by_text("PLEX_TOKEN",exact=True)).to_be_visible()
    instructions=page.get_by_role("link",name="Plex connection instructions")
    expect(instructions).to_have_attribute("href","/settings?from=setup&step=server#tab=integrations&open=studio-plex")
    instructions.click()
    expect(page.get_by_role("dialog")).to_contain_text("Studio Plex")
    page.get_by_role("dialog").get_by_role("button",name="Close",exact=True).last.click()
    page.get_by_role("button",name="Add integration",exact=True).first.click()
    catalog = page.get_by_role("dialog")
    metadata = catalog.locator("button[data-type='tmdb']")
    expect(metadata).to_be_enabled()
    metadata.click()
    form = page.get_by_role("dialog", name="Connect TMDB")
    expect(form.get_by_label("API Read Access Token")).to_be_focused()
    expect(form.get_by_role("link", name="Get a token")).to_have_attribute("href", "https://www.themoviedb.org/settings/api")
    form.get_by_role("button",name="Cancel",exact=True).click()
    state["plex"] = True
    page.get_by_role("link",name="Return to setup").click()
    expect(page.get_by_text("Studio Plex",exact=True)).to_be_visible()
    assert state["step"] == "server"
    page.reload()
    expect(page.get_by_role("heading",name="Connect the media server")).to_be_visible()

    second = ctx.new_page()
    second.goto(base + "/setup")
    expect(second.get_by_role("heading",name="Connect the media server")).to_be_visible()
    page.bring_to_front()
    page.get_by_role("button",name="Test",exact=True).click()
    expect(page.get_by_text("Test failed",exact=True)).to_be_visible()
    page.reload()
    expect(page.get_by_role("heading",name="Connect the media server")).to_be_visible()
    page.get_by_role("button",name="Continue").click()
    expect(page.get_by_role("heading",name="Connect managers")).to_be_visible()
    second.bring_to_front()
    second.get_by_role("link",name="People",exact=True).click()
    expect(second.get_by_role("status")).to_contain_text("another tab")
    expect(second.get_by_role("heading",name="Connect managers")).to_be_visible()
    second.close()
    page.bring_to_front()

    # A dirty field remains when leaving is cancelled. Confirm discards only the local edit.
    page.get_by_role("link",name="People",exact=True).click()
    textfield = page.locator("#su-body [data-key='people.note'] input")
    textfield.fill("Keep this draft")
    page.get_by_role("link",name="Review",exact=True).click()
    chooser = page.get_by_role("dialog")
    expect(chooser).to_contain_text("Leave without saving")
    chooser.get_by_role("button",name="Cancel").click()
    expect(textfield).to_have_value("Keep this draft")
    page.get_by_role("link",name="Review",exact=True).click()
    state["fail_integrations"] = True
    page.get_by_role("dialog").get_by_role("button",name="Discard changes").click()
    expect(page.get_by_role("alert")).to_contain_text("Could not verify current connections")
    expect(page.get_by_role("button",name="Finish setup")).to_be_disabled()
    assert state["step"] == "review"
    state["fail_integrations"] = False
    state["path"] = "native"  # A settings edit from another process during this visit.
    page.get_by_role("button",name="Retry review").click()
    expect(page.locator(".su-summary dt",has_text="Management path").locator("..").locator("dd")).to_have_text("Manage with Singularr")
    expect(page.get_by_role("heading",name="Review the setup")).to_be_visible()
    expect(page.get_by_text("Studio Plex failed the connection test",exact=True)).to_be_visible()
    expect(page.locator(".su-done")).to_have_attribute("data-tone","bad")
    state["probe"] = True
    page.get_by_role("link",name="Media server",exact=True).click()
    page.get_by_role("button",name="Test",exact=True).click()
    expect(page.get_by_text("Test passed",exact=True)).to_be_visible()
    page.get_by_role("link",name="Review",exact=True).click()
    expect(page.get_by_text("Studio Plex passed the connection test",exact=True)).to_be_visible()
    expect(page.locator(".su-done")).to_have_attribute("data-tone","ok")
    page.get_by_role("button",name="Finish setup").click()
    expect(page).to_have_url(re.compile(r"/$"))
    expect(page.locator("body")).to_have_attribute("data-ready","1")
    assert state["step"] == "complete"
    before = len(writes)
    page.goto(base+"/setup#step=server")
    expect(page.get_by_role("heading",name="Connect the media server")).to_be_visible()
    page.get_by_role("link",name="Review",exact=True).click()
    page.get_by_role("button",name="Finish setup").click()
    expect(page).to_have_url(re.compile(r"/$"))
    expect(page.locator("body")).to_have_attribute("data-ready","1")
    assert len(writes) == before

    state.update(step="server", plex=False)
    page.goto(base+"/setup")
    page.get_by_role("link",name="Review",exact=True).click()
    expect(page.get_by_text("No media server connected yet",exact=True)).to_be_visible()
    expect(page.locator(".su-done")).to_have_attribute("data-tone","info")
    expect(page.get_by_text("No libraries discovered",exact=True)).to_be_visible()
    # The path is Singularr by now: the review names what it needs from outside.
    expect(page.locator(".su-summary > div").filter(has=page.locator("dt").filter(has_text=re.compile("^Download client$")))).to_contain_text("Not configured")
    page.get_by_role("button",name="Skip setup",exact=True).click()
    chooser = page.get_by_role("dialog")
    chooser.get_by_role("button",name="Cancel").click()
    assert state["step"] == "review"
    page.get_by_role("button",name="Skip setup",exact=True).click()
    page.get_by_role("dialog").get_by_role("button",name="Skip setup",exact=True).click()
    expect(page).to_have_url(re.compile(r"/$"))
    expect(page.locator("body")).to_have_attribute("data-ready","1")
    assert state["step"] == "complete"
    ctx.close()

    for kind, address, legacy, expect_read in [
        ("signed-out","/",False,False), ("key","/",False,False), ("viewer","/",False,False), ("owner","/?view=home",False,False),
        ("owner","/#recent",False,False), ("owner","/activity",False,False), ("owner","/",True,True),
        ("owner","/",False,True),
    ]:
        state.update(kind=kind,legacy=legacy,step="complete" if not legacy else "server")
        c = browser.new_context(); c.route("**/api/v1/**",api); tab=c.new_page()
        before=len(reads);tab.goto(base+address);expect(tab.locator("body")).to_have_attribute("data-ready","1")
        assert "/setup" not in tab.url and (("GET","setup") in reads[before:]) == expect_read, (kind, address, tab.url, reads[before:])
        c.close()
    for kind in ("owner","key"):
        state.update(kind=kind,legacy=False,step="complete")
        c = browser.new_context(); c.route("**/api/v1/**",api); tab=c.new_page()
        tab.add_init_script("localStorage.setItem('mq:start','activity')")
        before=len(reads); tab.goto(base+"/")
        expect(tab).to_have_url(re.compile(r"/activity$"))
        assert (("GET","setup") in reads[before:]) == (kind=="owner")
        c.close()
    c = browser.new_context()
    demo_reads = []
    def sample_api(route):
        demo_reads.append(urlsplit(route.request.url).path)
        route.fulfill(status=404)
    c.route("**/api/v1/**",sample_api)
    c.route("**/data/workspace.json",lambda r:r.fulfill(json={"name":"Sample","user":{},"libraries":[],"integrations":[]}))
    tab=c.new_page();tab.goto(base+"/");expect(tab.locator("body")).to_have_attribute("data-source","sample")
    assert "/api/v1/setup" not in demo_reads and "/setup" not in tab.url
    c.close()
    state.update(kind="owner",legacy=False,fail_read=True)
    c = browser.new_context(); c.route("**/api/v1/**",api); tab=c.new_page()
    tab.goto(base+"/");expect(tab.get_by_role("link",name="Open Home")).to_be_visible()
    state["fail_read"] = False
    tab.get_by_role("button",name="Retry").click()
    expect(tab.locator("body")).to_have_attribute("data-ready","1")
    expect(tab.get_by_role("link",name="Open Home")).to_have_count(0)
    c.close()
    assert not errors, errors


def run(browser):
    folder = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(folder))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            for width in map(int, os.getenv("WIDTHS", "390,1440").split(",")):
                library_creation(browser, f"http://127.0.0.1:{server.server_port}", width)
                library_editor(browser, f"http://127.0.0.1:{server.server_port}", width)
                onboarding(browser, f"http://127.0.0.1:{server.server_port}", width)
                for locked in (False, True):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width, locked)
                print(f"{width}px setup entry, progress, recovery, and capability controls passed",flush=True)
        finally:
            server.shutdown()


if __name__ == "__main__":
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
        run(browser)
        browser.close()
    print("Management paths verified")
