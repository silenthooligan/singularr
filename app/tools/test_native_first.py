"""Singularr first, integrations as optional (GitHub #150), in Chromium against fixtures of the API.

Both paths of Setup from an empty installation, and Setup on a Native installation with Seerr; Setup's libraries
named and counted as Settings names them; Settings,
Integrations on a Native and on a Connected installation, on an empty one, on one whose direct indexers cannot be
read, and on Native installations whose download clients take no grab; Home after an empty Native setup, on a Native
and on a Connected installation; a Connected stack without a manager; the sidebar's Services line. Each at 390, 1440
and 1600 pixels (`WIDTHS` to choose); with `SINGULARR_REVIEW_SCREENSHOTS` set, screenshots of each view go to that
folder.
"""
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import groups, home_answer, replies, types, workspace_rows
from test_management_paths import QuietFiles, QuietServer

SHOTS = os.environ.get("SINGULARR_REVIEW_SCREENSHOTS")
WIDTHS = [int(w) for w in os.environ.get("WIDTHS", "390,1440,1600").split(",")]
NATIVE_STEPS = ["Management", "Media server", "Download client", "Indexers", "Libraries", "People", "Review"]
CONNECTED_STEPS = ["Management", "Media server", "Managers", "Libraries", "People", "Review"]
ROLES = ["Media server", "Download clients", "Indexers", "Catalog", "Search", "Import", "Request sources",
         "Playback history", "Ratings", "Subtitles and cleanup", "Processing", "Subtitles", "Speech recognition", "AI", "Metadata providers"]


def capture(page, name, width):
    if SHOTS:
        folder = Path(SHOTS)
        folder.mkdir(parents=True, exist_ok=True)
        page.screenshot(path=str(folder / f"{name}-{width}.png"), full_page=True)


def no_sideways(page):
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), page.url


def providers():
    """The metadata providers as the server always lists them, here without their variables."""
    return [{"id": key, "type": key, "group": "metadata", "name": name, "role": "", "state": "warn",
             "detail": f"Not configured: {var} is not set", "configured": False, "source": "default", "env": var,
             "actions": [], "access": "read", "accessSource": "default", "counts": {}, "latency": [], "reads": [],
             "writes": [], "jobs": [], "lastCheck": None, "lastSync": None}
            for key, name, var in (("tmdb", "The Movie Database", "SINGULARR_TMDB_TOKEN"),
                                   ("tvdb", "TheTVDB", "SINGULARR_TVDB_KEY"))]


def management(path):
    field = {"key": "general.managementPath", "label": "Management path", "type": "select", "value": path,
             "default": "native", "source": "default" if path == "native" else "saved", "editable": True,
             "restart": False, "scope": "instance", "help": "",
             "options": [{"value": "native", "label": "Singularr Native"}, {"value": "connected", "label": "Connected stack"}]}
    return {"sections": [
        {"id": "general", "label": "General", "groups": [{"id": "management", "label": "Library management", "fields": [field]}]},
        {"id": "integrations", "label": "Integrations", "panels": ["integrations"], "groups": []},
        {"id": "libraries", "label": "Libraries", "panels": ["libraries"], "groups": []},
        {"id": "people", "label": "People", "groups": []},
    ]}


def empty_api(state):
    """An installation with nothing configured. `state`: the setup step, the path, the writes to /setup."""
    def api(route):
        req = route.request
        name = urlsplit(req.url).path.removeprefix("/api/v1/")
        if name == "whoami":
            return route.fulfill(json={"kind": "owner", "name": "Owner", "grants": []})
        if name == "setup":
            if req.method == "PATCH":
                body = req.post_data_json
                state["writes"].append(body)
                if body["from"] != state["step"]:
                    return route.fulfill(status=409, json={"step": state["step"]})
                state["step"] = body["step"]
                state["path"] = body.get("managementPath", state["path"])
            return route.fulfill(json={"step": state["step"]})
        if name == "integrations/plex/connection":
            return route.fulfill(status=404, json={})
        if name == "workspace":
            return route.fulfill(json={"name": "Studio", "user": {"role": "owner", "name": "Owner"}, "libraries": [],
                                       "integrations": [], "server": {}, "counts": {}})
        if name == "settings":
            return route.fulfill(json=management(state["path"]))
        if name == "integrations":
            return route.fulfill(json={"editable": False, "file": None, "groups": groups(native=state["path"] == "native"),
                                       "types": types(), "integrations": providers(), "placementWorker": False,
                                       "nativeImport": False})
        if name in ("indexers", "indexer-accounts", "release-inbox/sources"):
            return route.fulfill(json=[])
        if name == "libraries":
            return route.fulfill(json={"libraries": [], "total": 0, "canCreate": True})
        if name == "people":
            return route.fulfill(json={"people": [], "roles": []})
        if name == "rules":
            return route.fulfill(json={"profiles": []})
        return route.fulfill(json={})
    return api


def open_page(browser, width, api):
    page = browser.new_page(viewport={"width": width, "height": 900}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/api/v1/**", api)
    return page, errors


def summary_row(page, label):
    return page.locator(".su-summary > div").filter(has=page.locator("dt", has_text=re.compile(f"^{label}$")))


def panel_of(page, heading):
    return page.locator("section.mq-panel").filter(has=page.get_by_role("heading", name=heading))


def attention_rows(page):
    """The rows of Home's Needs attention: each item's name and its reason."""
    return panel_of(page, "Needs attention").locator("tbody tr").filter(has=page.locator("td[data-k=title]"))


def default_words(width, native):
    """The Overview's line on who manages a new library: a sentence on a desktop, the earlier words on a phone."""
    if width >= 901:
        return "New libraries start with " + ("Singularr" if native else "Radarr or Sonarr")
    return "Workspace default · " + ("Singularr" if native else "External managers")


def services_line(page):
    """The sidebar's Services line: its dot and its words."""
    line = page.locator(".mq-server")
    return line.locator(".mq-dot"), line.locator(":scope > span").last


def pinned(answers, path):
    """The installation with its management path set by SINGULARR_MANAGEMENT_PATH."""
    for section in answers["settings"]["sections"]:
        for group in section["groups"]:
            for field in group["fields"]:
                if field["key"] == "general.managementPath":
                    field.update(value=path, source="environment", editable=False, env="SINGULARR_MANAGEMENT_PATH")
    answers["setup"] = {"step": "complete"}
    return answers


def setup_native(browser, base, width):
    """The default path from an empty installation: media server, download client, indexers, libraries."""
    state = {"step": "path", "path": "native", "writes": []}
    page, errors = open_page(browser, width, empty_api(state))
    page.goto(base + "/")
    expect(page).to_have_url(re.compile(r"/setup#step=path$"))
    expect(page.get_by_role("heading", name="Who manages your libraries?")).to_be_visible()
    expect(page.get_by_role("radio", name="Manage with Singularr", exact=False)).to_be_checked()
    expect(page.locator(".su-steps .mq-step")).to_have_text(NATIVE_STEPS)
    # Setup describes what the selected system does and avoids promising import without a worker.
    card = page.locator(".su-path-card").filter(has_text="Manage with Singularr")
    expect(card).to_contain_text("Singularr chooses releases")
    expect(card).to_contain_text("when import is enabled")
    stack = page.locator(".su-stack")
    expect(stack.locator("[data-need='Required'] dt")).to_have_text(["Media server", "Download clients", "Indexers"])
    expect(stack.locator("[data-need='Built in'] dt")).to_have_text(
        ["Catalog", "Search", "Request sources", "Playback history", "Ratings", "Subtitles and cleanup"])
    # Import is Off, as Settings says: only a manager fills it, and a manager leaves Native.
    expect(stack.locator("[data-need='Off'] dt")).to_have_text(["Import"])
    expect(stack.locator("[data-need='Optional'] dt")).to_have_text(["Processing", "Subtitles", "Speech recognition", "AI", "Metadata providers"])
    no_sideways(page)
    capture(page, "setup-native-path", width)
    go = page.get_by_role("button", name="Continue")
    body = page.locator("#su-body")
    go.click()
    expect(page.get_by_role("heading", name="Connect the media server")).to_be_focused()
    expect(body.get_by_text("Connect Plex", exact=True)).to_be_visible()
    go.click()
    expect(page.get_by_role("heading", name="Add a download client")).to_be_focused()
    expect(body.get_by_text("Required", exact=True)).to_be_visible()
    expect(body).to_contain_text("Grabs: qBittorrent or SABnzbd")
    expect(body.get_by_role("link", name="qBittorrent", exact=True)).to_have_attribute(
        "href", "/settings?from=setup&step=downloads#tab=integrations&configure=qbittorrent")
    expect(body.get_by_role("link", name="Radarr")).to_have_count(0)
    no_sideways(page)
    capture(page, "setup-native-downloads", width)
    go.click()
    expect(page.get_by_role("heading", name="Add indexers")).to_be_focused()
    expect(body.get_by_text("At least one indexer", exact=True)).to_be_visible()
    expect(body.get_by_text("No direct indexers", exact=True)).to_be_visible()
    expect(body.get_by_role("button", name="Add indexer", exact=True)).to_be_visible()
    expect(body.get_by_role("link", name="Prowlarr", exact=True)).to_be_visible()
    expect(body).to_contain_text("Indexers kept in an indexer manager")
    no_sideways(page)
    capture(page, "setup-native-indexers", width)
    go.click()
    expect(page.get_by_role("heading", name="Map libraries")).to_be_focused()
    go.click()
    expect(page.get_by_role("heading", name="People and sign-in")).to_be_focused()
    go.click()
    expect(page.get_by_role("heading", name="Review the setup")).to_be_focused()
    expect(summary_row(page, "Management path")).to_contain_text("Manage with Singularr")
    for label in ("Media server", "Download client", "Indexers"):
        expect(summary_row(page, label)).to_contain_text("Not configured")
    expect(summary_row(page, "Optional integrations")).to_contain_text("None")
    expect(summary_row(page, "Managers")).to_have_count(0)
    no_sideways(page)
    capture(page, "setup-native-review", width)
    page.get_by_role("button", name="Finish setup").click()
    expect(page).to_have_url(re.compile(r"/$"))
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    assert [(w["from"], w["step"]) for w in state["writes"]] == [
        ("path", "server"), ("server", "downloads"), ("downloads", "indexers"), ("indexers", "libraries"),
        ("libraries", "people"), ("people", "review"), ("review", "complete")], state["writes"]
    assert not any("managementPath" in w for w in state["writes"])
    # Home after it: what the installation needs from outside, in its Integrations panel and in Needs attention
    # alike, and no ask for anything Singularr does itself.
    panel = panel_of(page, "Integrations")
    expect(panel.locator(".home-int-row")).to_have_count(3)
    expect(panel.locator(".home-int-row b")).to_have_text(["Media server", "Download client", "Indexers"])
    expect(panel.locator(".home-int-row .home-int-role")).to_have_text(["Not configured"] * 3)
    expect(panel.locator(".mq-panel-foot")).to_have_text("0 healthy, 3 need attention")
    expect(panel.get_by_text("Add integration")).to_have_count(0)
    needs = attention_rows(page)
    expect(needs.locator("td[data-k=title] b")).to_have_text(["Media server", "Download client", "Indexers"])
    expect(needs.locator("td[data-k=reason]")).to_have_text(["Not configured"] * 3)
    expect(needs.first.locator("a").first).to_have_attribute("href", "/settings#tab=integrations&role=server")
    # The sidebar shows no healthy dot with nothing healthy and three roles asking.
    dot, words = services_line(page)
    expect(dot).to_have_attribute("data-tone", "warn")
    expect(words).to_have_text("3 roles need attention")
    no_sideways(page)
    capture(page, "home-native-empty", width)
    if width < 900:
        page.locator("[data-nav-open]").click()
        expect(page.locator(".mq-server")).to_be_visible()
    capture(page, "sidebar-native-empty", width)
    # A page that does not draw the stack: no integration is no healthy one.
    page.goto(base + "/settings#tab=general")
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    dot, words = services_line(page)
    expect(words).to_have_text("No integrations")
    expect(dot).to_have_attribute("data-tone", "warn")
    assert not errors, errors
    page.close()


def setup_connected(browser, base, width):
    """The separate path for an owner who runs managers: picked with none configured, it says what it needs and
    sends nothing; a Connected stack saved before goes on through its own steps."""
    state = {"step": "path", "path": "native", "writes": []}
    page, errors = open_page(browser, width, empty_api(state))
    page.goto(base + "/setup")
    expect(page.get_by_role("heading", name="Who manages your libraries?")).to_be_visible()
    page.get_by_role("radio", name="Keep Radarr or Sonarr", exact=False).check()
    expect(page.locator(".su-steps .mq-step")).to_have_text(CONNECTED_STEPS)
    expect(page.locator(".su-kicker")).to_have_text("Step 1 of 6")
    stack = page.locator(".su-stack")
    # The words Settings uses: Required, never a word of its own for the managers' roles.
    expect(stack.locator("[data-need='Required'] dt")).to_have_text(["Media server", "Catalog", "Search", "Import"])
    expect(stack.locator("[data-need='Managers']")).to_have_count(0)
    go = page.get_by_role("button", name="Continue")
    expect(go).to_have_attribute("aria-disabled", "true")
    expect(page.locator("[data-path-need]")).to_contain_text("Needs a configured Radarr or Sonarr")
    no_sideways(page)
    capture(page, "setup-connected-path", width)
    go.press("Enter")
    expect(page.get_by_role("heading", name="Who manages your libraries?")).to_be_visible()
    assert not state["writes"], state["writes"]
    assert not errors, errors
    page.close()
    state = {"step": "path", "path": "connected", "writes": []}
    page, errors = open_page(browser, width, empty_api(state))
    page.goto(base + "/setup")
    expect(page.get_by_role("radio", name="Keep Radarr or Sonarr", exact=False)).to_be_checked()
    go = page.get_by_role("button", name="Continue")
    body = page.locator("#su-body")
    go.click()
    expect(page.get_by_role("heading", name="Connect the media server")).to_be_focused()
    assert state["path"] == "connected" and state["writes"][0] == {"from": "path", "step": "server"}
    expect(page.locator(".su-steps .mq-step")).to_have_text(CONNECTED_STEPS)
    go.click()
    expect(page.get_by_role("heading", name="Connect managers")).to_be_focused()
    first = body.locator(".su-typegroup").first
    expect(first.get_by_role("heading")).to_contain_text("Managers")
    expect(first.get_by_text("Required", exact=True)).to_be_visible()
    expect(first.get_by_role("link", name="Radarr", exact=True)).to_have_attribute(
        "href", "/settings?from=setup&step=integrations#tab=integrations&configure=radarr")
    no_sideways(page)
    capture(page, "setup-connected-managers", width)
    go.click()
    expect(page.get_by_role("heading", name="Map libraries")).to_be_focused()
    go.click()
    go.click()
    expect(page.get_by_role("heading", name="Review the setup")).to_be_focused()
    expect(summary_row(page, "Management path")).to_contain_text("Keep Radarr or Sonarr")
    expect(summary_row(page, "Managers")).to_contain_text("Not configured")
    expect(summary_row(page, "Integrations")).to_contain_text("0 configured integrations")
    no_sideways(page)
    capture(page, "setup-connected-review", width)
    assert [(w["from"], w["step"]) for w in state["writes"]] == [
        ("path", "server"), ("server", "integrations"), ("integrations", "libraries"), ("libraries", "people"),
        ("people", "review")], state["writes"]
    assert not errors, errors
    page.close()


def setup_library_kinds(browser, base, width):
    """Map libraries names each type as Settings does and counts what each holds in its own word."""
    state = {"step": "libraries", "path": "native", "writes": []}
    empty = empty_api(state)
    rows = [
        {"id": "films", "name": "Films", "kind": "movie", "management": "native", "ownerDefined": True, "roots": [],
         "titles": 12},
        {"id": "lib-music", "name": "Records", "kind": "music", "management": "catalog", "ownerDefined": True,
         "roots": ["/media/music"], "titles": 1312, "albums": 1312, "tracks": 15210, "have": 15210},
        {"id": "lib-home", "name": "Family", "kind": "homevideo", "management": "catalog", "ownerDefined": True,
         "roots": ["/media/homemovies"], "titles": 1, "have": 1},
        {"id": "lib-videos", "name": "Concerts", "kind": "video", "management": "catalog", "ownerDefined": True,
         "roots": ["/media/videos/Concerts"], "titles": 14, "have": 14},
    ]

    def api(route):
        if urlsplit(route.request.url).path.removeprefix("/api/v1/") == "libraries":
            return route.fulfill(json={"libraries": rows, "total": len(rows), "canCreate": True})
        return empty(route)

    page, errors = open_page(browser, width, api)
    page.goto(base + "/setup")
    expect(page.get_by_role("heading", name="Map libraries")).to_be_visible()
    table = page.locator("[data-libs]")
    for name, line in (("Films", "Movies · 12 titles"), ("Records", "Music · 1,312 albums"),
                       ("Family", "Home videos · 1 recording"), ("Concerts", "Other videos · 14 recordings")):
        expect(table.locator(".su-lib", has_text=name).first).to_contain_text(line)
    no_sideways(page)
    capture(page, "setup-library-kinds", width)
    assert not errors, errors
    page.close()


def setup_resumes_an_earlier_step(browser, base, width):
    """An installation left at the managers' step on the Native path goes on at the download client."""
    state = {"step": "integrations", "path": "native", "writes": []}
    page, errors = open_page(browser, width, empty_api(state))
    page.goto(base + "/setup")
    expect(page.get_by_role("heading", name="Add a download client")).to_be_visible()
    page.get_by_role("button", name="Continue").click()
    expect(page.get_by_role("heading", name="Add indexers")).to_be_visible()
    assert state["writes"] == [{"from": "integrations", "step": "indexers"}], state["writes"]
    assert not errors, errors
    page.close()


def native_installation():
    """A Native installation: Plex, qBittorrent allowed to add releases, Tautulli and TMDB; two direct indexers;
    a Seerr listed without its key, in an optional role."""
    answers = replies(native=True)
    keep = {"plex", "qbittorrent", "seerr", "tautulli", "tmdb", "tvdb"}
    listed = [i for i in answers["integrations"]["integrations"] if i["id"] in keep]
    for i in listed:
        if i["id"] == "qbittorrent":
            i["actions"] = [{"id": "grab", "label": "Add a release", "access": "act"}]
            i["access"] = "act"
        if i["id"] == "seerr":
            i.update(configured=False, state="warn", detail="Not configured: SEERR_API_KEY is not set", version=None,
                     lastCheck=None, lastSync=None, counts={}, jobs=[])
    answers["integrations"]["integrations"] = listed
    answers["integrations"]["placementWorker"] = False
    answers["integrations"]["nativeImport"] = False
    answers["workspace"]["integrations"] = workspace_rows(listed)
    answers["workspace"]["portal"] = {"name": "Requests", "url": "https://requests.example.org"}
    answers["libraries"] = {"libraries": [
        {"id": "films", "name": "Films", "kind": "movie", "management": "native", "ownerDefined": True, "roots": [], "titles": 12},
        {"id": "series", "name": "Series", "kind": "show", "management": "native", "ownerDefined": True, "roots": [], "titles": 4},
    ], "total": 2}
    answers["indexers"] = [
        {"id": "feed-1", "name": "Public feed", "protocol": "torznab", "endpoint": "https://feed.example.org/api", "enabled": True, "revision": 1, "keySet": False, "preferences": {"priority": 25}},
        {"id": "feed-2", "name": "Usenet feed", "protocol": "newznab", "endpoint": "https://usenet.example.org/api", "enabled": False, "revision": 1, "keySet": True, "preferences": {"priority": 25}},
    ]
    return answers


def with_clients(answers, clients):
    """The installation with these download clients in place of its own: (id, grab access or None)."""
    rows = replies(native=True)["integrations"]["integrations"]
    own = [i for i in answers["integrations"]["integrations"] if i["group"] != "downloads"]
    picked = []
    for ident, access in clients:
        row = next(dict(i) for i in rows if i["id"] == ident)
        row.update(state="ok", detail="Online", configured=True, access=access or "read",
                   actions=[{"id": "grab", "label": "Add a release", "access": access}] if access else [])
        picked.append(row)
    answers["integrations"]["integrations"] = own[:1] + picked + own[1:]
    answers["workspace"]["integrations"] = workspace_rows(answers["integrations"]["integrations"])
    return answers


def fixture_api(answers, failing=()):
    """The answers by route; a route in `failing` answers 500."""
    def api(route):
        req = route.request
        key = urlsplit(req.url).path.removeprefix("/api/v1/")
        if key in failing:
            return route.fulfill(status=500, json={"title": "Internal error"})
        if key in ("indexer-accounts", "release-inbox/sources"):
            return route.fulfill(json=[])
        if key == "integrations/plex/connection":
            return route.fulfill(status=404, json={})
        if req.method != "GET":
            return route.fulfill(json={"ok": True, "ms": 12})
        return route.fulfill(json=answers.get(key, {}))
    return api


def roles_table(page):
    main = page.locator("[data-role-main]")
    rows = main.locator("tbody tr")
    return main, rows, lambda role: rows.filter(has=page.get_by_role("link", name=role, exact=True))


def settings_native(browser, base, width):
    answers = native_installation()
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/settings#tab=integrations&view=roles")
    main, rows, row = roles_table(page)
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(rows).to_have_count(len(ROLES))
    expect(main.locator("tbody tr a.mq-link")).to_have_text(ROLES)
    expect(main.get_by_text(default_words(width, native=True))).to_be_visible()
    for role in ("Media server", "Download clients", "Indexers"):
        expect(row(role)).to_contain_text("Required")
    expect(row("Download clients")).to_contain_text("Send access · qBittorrent" if width >= 901 else "Grabs sent to qBittorrent")
    # Access in the glossary's words; how many actions are on is the tooltip's.
    expect(row("Download clients").locator("td[data-k=access]")).to_have_text("Write access")
    expect(row("Download clients").locator("td[data-k=access] [data-tip]")).to_have_attribute("data-tip", "1 of 1 action on")
    expect(row("Media server").locator("td[data-k=access]")).to_have_text("Read-only")
    # The direct indexers fill Indexers; how many are enabled is their line, not a status.
    expect(row("Indexers")).to_contain_text("2 direct indexers")
    expect(row("Indexers").locator("td[data-k=fill]")).to_contain_text("1 enabled")
    expect(row("Indexers").locator("td[data-k=state]")).to_have_text("")
    expect(row("Catalog")).to_contain_text("Titles and files from the media server")
    expect(row("Search")).to_contain_text("Release search across 1 direct indexer")
    expect(row("Request sources")).to_contain_text("Request site at requests.example.org")
    expect(row("Playback history")).to_contain_text("Tautulli")
    expect(row("Ratings")).to_contain_text("Scores from TMDB and the media server")
    # Singularr fills these, with a dot of its own, never the Off dot; a role it fills alone reads Built in, one an
    # integration extends takes that integration's state.
    for role in ("Catalog", "Search", "Request sources", "Playback history", "Ratings"):
        expect(row(role).locator("td[data-k=fill] .mq-state", has_text="Singularr")).to_have_attribute("data-tone", "self")
    for role in ("Catalog", "Search", "Request sources", "Ratings"):
        expect(row(role).locator("td[data-k=state] .mq-state")).to_have_attribute("data-tone", "self")
        expect(row(role).locator("td[data-k=state]")).to_have_text("Built in")
    expect(row("Playback history").locator("td[data-k=state]")).to_have_text("Healthy")
    # Import: this version imports nothing (nativeImport false), so a completed download stays in the client.
    expect(row("Import").locator("td[data-k=fill]")).to_have_text(re.compile(r"^\s*None\s*Downloads stay in the download client\s*$"))
    expect(row("Import").locator("td[data-k=state]")).to_have_text("Off")
    expect(row("Import")).not_to_contain_text("Built in")
    expect(row("Import")).not_to_contain_text("Read-only")
    expect(row("Processing").locator("td[data-k=state]")).to_have_text("Off")
    # Seerr without its key, in a role that does not require it: Off, as on Home, and no attention asked.
    for role in ("Request sources", "Ratings"):
        expect(row(role).locator("td[data-k=fill] .mq-state", has_text="Seerr")).to_have_attribute("data-tone", "mute")
    expect(nav.locator(".st-role-alert")).to_have_count(0)
    no_sideways(page)
    capture(page, "settings-native-overview", width)

    nav.locator("[data-role-nav=catalog]").press("Enter")
    expect(main.get_by_role("heading", name="Catalog", exact=True)).to_be_visible()
    own = main.locator(".st-self")
    expect(own).to_contain_text("Built in")
    expect(own).to_contain_text("Titles and files from the media server")
    expect(own).to_contain_text("2 libraries")
    extra = main.locator(".st-addable")
    expect(extra.get_by_role("heading", name="Optional integrations")).to_be_visible()
    expect(extra).to_contain_text("A manager decides what to grab and upgrade")
    expect(extra).to_contain_text("Adds an external manager")
    expect(extra.locator("[data-type]")).to_have_count(2)
    expect(page.locator("[data-add-integration]")).not_to_have_class(re.compile("mq-btn--primary"))
    no_sideways(page)
    capture(page, "settings-native-catalog", width)
    extra.locator("[data-type=radarr]").press("Enter")
    expect(page.get_by_role("dialog", name="Connect Radarr")).to_contain_text("Connecting it only lets Singularr read it.")
    page.keyboard.press("Escape")

    nav.locator("[data-role-nav=import]").press("Enter")
    expect(main.get_by_role("heading", name="Import", exact=True)).to_be_visible()
    expect(main.locator(".st-self")).to_have_count(0)
    expect(main.locator(".st-role-line")).to_have_text(re.compile(r"^\s*Off\s*Downloads stay in the download client\s*$"))
    expect(main.locator(".st-addable")).to_contain_text("A manager imports, renames and writes files")
    expect(main.locator(".st-addable")).to_contain_text("Adds an external manager")
    expect(page.locator("[data-add-integration]")).not_to_have_class(re.compile("mq-btn--primary"))
    no_sideways(page)
    capture(page, "settings-native-import", width)

    nav.locator("[data-role-nav=downloads]").press("Enter")
    expect(main.get_by_text("Required", exact=True)).to_be_visible()
    expect(main.get_by_role("link", name="qBittorrent", exact=True)).to_be_visible()
    expect(main.locator(".st-role-line")).to_contain_text("Send access · qBittorrent" if width >= 901 else "Grabs sent to qBittorrent")
    expect(page.locator("[data-add-integration]")).to_have_class(re.compile("mq-btn--primary"))

    # Seerr on Native is a request source and a ratings source: offered, and it selects no path.
    nav.locator("[data-role-nav=requests]").press("Enter")
    expect(main.locator(".st-self")).to_contain_text("requests.example.org")
    expect(main.locator("tbody tr").filter(has_text="Seerr").locator("td[data-k=state]")).to_contain_text("Off")
    expect(main.locator(".st-addable [data-type=seerr]")).to_be_visible()
    expect(main.locator(".st-addable")).not_to_contain_text("Adds an external manager")
    # An integration set up halfway is listed under the plain heading, its status saying Off.
    expect(main.get_by_role("heading", name="Integrations", exact=True)).to_be_visible()
    expect(main.get_by_text("Configured integrations")).to_have_count(0)
    capture(page, "settings-native-requests", width)
    nav.locator("[data-role-nav=ratings]").press("Enter")
    expect(main.locator(".st-addable")).to_contain_text("IMDb and Rotten Tomatoes scores, nothing written")
    expect(main.locator(".st-addable")).not_to_contain_text("Adds an external manager")

    page.goto(base + "/settings#tab=integrations&role=managers")
    expect(main.get_by_role("heading", name="Catalog", exact=True)).to_be_visible()
    expect(nav.locator("[data-role-nav=catalog]")).to_have_attribute("aria-current", "page")

    page.goto(base + "/settings#tab=integrations&view=roles")
    page.get_by_role("button", name="Add integration").press("Enter")
    dialog = page.get_by_role("dialog", name="Add integration")
    headings = dialog.locator(".st-cat-group h4")
    expect(headings.first).to_have_text("Media server")
    expect(dialog.locator(".st-cat-group").filter(has_text="Download clients")).to_contain_text("Required")
    managers = dialog.locator(".st-cat-group").filter(has=page.locator("h4", has_text="Managers"))
    expect(managers).to_contain_text("Optional · A manager decides what to grab and upgrade")
    expect(managers).to_contain_text("Adds an external manager")
    requests = dialog.locator(".st-cat-group").filter(has=page.locator("h4", has_text="Request sources"))
    expect(requests).to_contain_text("Optional · A request service takes requests and decides approvals")
    expect(requests).not_to_contain_text("Adds an external manager")
    expect(dialog.get_by_role("button", name="Direct indexer", exact=False)).to_be_visible()
    no_sideways(page)
    capture(page, "settings-native-add", width)
    page.keyboard.press("Escape")

    # Once the server imports (nativeImport), Import is Singularr's own, and says what it waits for.
    answers["integrations"]["nativeImport"] = True
    page.goto(base + "/settings#tab=integrations&role=import")
    page.reload()
    expect(main.locator(".st-self")).to_contain_text("Built in")
    expect(main.locator(".st-self p")).to_have_text("Read-only until the placement worker is set up")
    expect(main.locator(".st-self .mq-facts > div").filter(has_text="Placement worker")).to_contain_text("Not configured")
    answers["integrations"]["placementWorker"] = True
    page.reload()
    expect(main.locator(".st-self .mq-facts > div").filter(has_text="Placement worker")).to_contain_text("Configured")
    expect(main.locator(".st-self p")).to_have_text("Read-only")
    assert not errors, errors
    page.close()


def settings_connected(browser, base, width):
    answers = replies(native=False)
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/settings#tab=integrations&view=roles")
    main, rows, row = roles_table(page)
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(rows).to_have_count(len(ROLES))
    expect(main.get_by_text(default_words(width, native=False))).to_be_visible()
    for role in ("Catalog", "Search", "Import"):
        expect(row(role)).to_contain_text("Required")
        expect(row(role)).to_contain_text("Radarr 4K")
        expect(row(role).locator("td[data-k=state]")).to_have_text("Degraded")
        expect(row(role)).not_to_contain_text("Singularr")
    # The managers keep the indexers: the line says so, and the role has no status of its own.
    expect(row("Indexers")).to_contain_text("Indexers kept in each manager")
    expect(row("Indexers").locator("td[data-k=state]")).to_have_text("")
    expect(row("Request sources")).to_contain_text("Singularr")
    expect(row("Request sources")).to_contain_text("Seerr")
    expect(row("Request sources").locator("td[data-k=state] .mq-state")).to_have_attribute("data-tone", "ok")
    expect(row("Catalog").locator("td[data-k=access]")).to_have_text("Partial write access")
    expect(row("Catalog").locator("td[data-k=access] [data-tip]")).to_have_attribute("data-tip", "7 of 17 actions on")
    expect(nav.locator("[data-role-nav=catalog] .st-role-alert")).to_have_count(1)
    expect(nav.locator("[data-role-nav=indexers] .st-role-alert")).to_have_count(0)
    no_sideways(page)
    capture(page, "settings-connected-overview", width)
    nav.locator("[data-role-nav=catalog]").press("Enter")
    expect(main.locator(".st-self")).to_have_count(0)
    expect(main.get_by_role("link", name="Radarr 4K", exact=True)).to_be_visible()
    # An unconfigured extra instance is separate from the configured managers' health.
    expect(main.locator("tbody tr").filter(has_text="Sonarr 4K").locator("td[data-k=state]")).to_contain_text("Off")
    expect(main.locator(".st-addable").get_by_role("heading", name="Available integrations")).to_be_visible()
    expect(page.locator("[data-add-integration]")).to_have_class(re.compile("mq-btn--primary"))
    no_sideways(page)
    capture(page, "settings-connected-catalog", width)
    assert not errors, errors
    page.close()


def settings_native_empty(browser, base, width):
    answers = native_installation()
    answers["integrations"]["integrations"] = providers()
    answers["workspace"]["integrations"] = []
    answers["workspace"]["portal"] = None
    answers["indexers"] = []
    answers["libraries"] = {"libraries": [], "total": 0}
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/settings#tab=integrations&view=roles")
    main, rows, row = roles_table(page)
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(rows).to_have_count(len(ROLES))
    expect(nav.locator(".st-role-alert")).to_have_count(3)
    for role in ("server", "downloads", "indexers"):
        expect(nav.locator(f"[data-role-nav={role}] .st-role-alert")).to_have_count(1)
    expect(main.get_by_text("Not configured", exact=True)).to_have_count(3)
    # Nothing Singularr does rests on a media server or an indexer it does not have.
    expect(row("Catalog")).to_contain_text("Needs a media server")
    expect(row("Search")).to_contain_text("Needs an indexer")
    expect(row("Playback history")).to_contain_text("Needs a media server")
    expect(row("Metadata providers")).to_contain_text("Off")
    dot, words = services_line(page)
    expect(dot).to_have_attribute("data-tone", "warn")
    expect(words).to_have_text("3 roles need attention")
    no_sideways(page)
    capture(page, "settings-native-empty", width)
    nav.locator("[data-role-nav=downloads]").press("Enter")
    expect(main.get_by_text("No download client", exact=True)).to_be_visible()
    nav.locator("[data-role-nav=processing]").press("Enter")
    expect(main.locator(".st-addable").get_by_role("heading", name="Optional integrations")).to_be_visible()
    expect(main.get_by_text("No connected services")).to_have_count(0)
    capture(page, "settings-native-processing", width)
    assert not errors, errors
    page.close()


def unknown_indexers(browser, base, width):
    """The direct indexers cannot be read: no page says what they are or that there are none, and none asks for an
    indexer."""
    answers = native_installation()
    page, errors = open_page(browser, width, fixture_api(answers, failing=("indexers",)))
    page.goto(base + "/settings#tab=integrations&view=roles")
    main, rows, row = roles_table(page)
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(rows).to_have_count(len(ROLES))
    expect(row("Search").locator("td[data-k=fill]")).to_have_text(re.compile(r"^\s*Singularr\s*$"))
    expect(row("Indexers").locator("td[data-k=fill]")).to_have_text(re.compile(r"^\s*Couldn't load indexers\s*$"))
    expect(row("Indexers").locator("td[data-k=state]")).to_have_text("")
    expect(nav.locator("[data-role-nav=indexers] .st-role-alert")).to_have_count(0)
    expect(nav.locator("[data-role-nav=indexers] small")).to_have_text("")
    no_sideways(page)
    capture(page, "settings-native-unknown-indexers", width)
    nav.locator("[data-role-nav=indexers]").press("Enter")
    expect(main.locator(".st-role-line")).to_have_text("Couldn't load indexers")
    page.goto(base + "/?view=home")
    panel = panel_of(page, "Integrations")
    expect(panel.locator(".home-int-row b")).to_have_text(["Plex", "qBittorrent", "Tautulli", "TMDB", "Seerr"])
    expect(attention_rows(page)).to_have_count(0)
    assert not errors, errors
    page.close()


def clients_without_grabs(browser, base, width):
    """A Native installation whose download clients cannot take a grab: one of a type that adds no release, then
    one that adds them but has no write access."""
    answers = with_clients(native_installation(), [("transmission", None)])
    # Every type adds a release today: these three stand for one that does not.
    for t in answers["integrations"]["types"]:
        if t["type"] in ("transmission", "deluge", "nzbget"):
            t["writes"] = []
    answers["home"] = home_answer([{"id": "run-7", "kind": "processing", "title": "Night Harbor", "reason": "Stuck 2 h",
                                    "since": "2026-12-07T10:00:00Z", "tone": "warn"}])
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/settings#tab=integrations&view=roles")
    main, rows, row = roles_table(page)
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(row("Download clients")).to_contain_text("Transmission")
    expect(row("Download clients")).to_contain_text("Grabs need qBittorrent or SABnzbd")
    expect(row("Download clients").locator("td[data-k=state]")).to_have_text("Read-only")
    expect(nav.locator("[data-role-nav=downloads] .st-role-alert")).to_have_count(1)
    no_sideways(page)
    capture(page, "settings-native-transmission", width)
    page.goto(base + "/?view=home")
    needs = attention_rows(page)
    expect(needs.locator("td[data-k=title] b")).to_have_text(["Download client", "Night Harbor"])
    expect(needs.locator("td[data-k=reason]").first).to_have_text("Grabs need qBittorrent or SABnzbd")
    panel = panel_of(page, "Integrations")
    client = panel.locator(".home-int-row").filter(has=page.locator("b", has_text="Transmission"))
    expect(client).to_have_class(re.compile("home-int-row--warn"))
    expect(client.locator(".home-int-role")).to_have_text("Grabs need qBittorrent or SABnzbd")
    expect(client.locator(".mq-state")).to_have_attribute("data-tone", "warn")
    expect(panel.locator(".mq-panel-foot")).to_have_text("3 healthy, 1 needs attention")
    no_sideways(page)
    capture(page, "home-native-transmission", width)
    page.close()

    answers = with_clients(native_installation(), [("qbittorrent", "read")])
    page, more = open_page(browser, width, fixture_api(answers))
    errors += more
    page.goto(base + "/settings#tab=integrations&view=roles")
    main, rows, row = roles_table(page)
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(row("Download clients")).to_contain_text("Grabs need write access")
    expect(row("Download clients").locator("td[data-k=state]")).to_have_text("Healthy")
    expect(nav.locator("[data-role-nav=downloads] .st-role-alert")).to_have_count(0)
    assert not errors, errors
    page.close()


def home_native(browser, base, width):
    answers = native_installation()
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/?view=home")
    panel = panel_of(page, "Integrations")
    # What is healthy, then what is off: Seerr without its key, in a role that does not require it, is Off here
    # as in Settings, and asks for nothing.
    expect(panel.locator(".home-int-row b")).to_have_text(["Plex", "qBittorrent", "Indexers", "Tautulli", "TMDB", "Seerr"])
    seerr = panel.locator(".home-int-row").filter(has=page.locator("b", has_text="Seerr"))
    expect(seerr.locator(".mq-state")).to_have_attribute("data-tone", "mute")
    expect(seerr).not_to_have_class(re.compile("home-int-row--warn"))
    expect(panel).to_contain_text("2 direct indexers")
    indexers = panel.locator(".home-int-row").filter(has=page.locator("b", has_text="Indexers"))
    expect(indexers.locator(".mq-state")).to_have_count(0)
    expect(panel.locator(".mq-panel-foot")).to_have_text("4 healthy, 1 off")
    expect(panel.get_by_text("Add integration")).to_have_count(0)
    expect(attention_rows(page)).to_have_count(0)
    no_sideways(page)
    capture(page, "home-native", width)
    assert not errors, errors
    page.close()


def home_connected(browser, base, width):
    """Home on a Connected installation names each integration by its own role, a manager by its library."""
    answers = replies(native=False)
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/?view=home")
    panel = panel_of(page, "Integrations")
    row = lambda name: panel.locator(".home-int-row").filter(has=page.locator("b", has_text=re.compile(f"^{name}$")))
    expect(row("Radarr").locator(".home-int-role")).to_have_text("movies")
    expect(row("Sonarr").locator(".home-int-role")).to_have_text("shows")
    expect(row("Radarr 4K").locator(".home-int-role")).to_have_text("Connection refused")
    expect(row("Sonarr 4K").locator(".home-int-role")).to_have_text("Not configured")
    expect(panel.locator(".mq-panel-foot")).to_have_text("10 healthy, 3 need attention")
    if width > 900:
        expect(panel.locator(".home-count")).to_have_text("15")
        expect(panel.get_by_role("link", name="1 optional service off")).to_have_attribute(
            "href", "/settings#tab=integrations&view=roles")
    needs = attention_rows(page)
    expect(needs).to_have_count(3)
    movie = needs.filter(has_text="Radarr 4K")
    expect(movie).to_have_count(1)
    expect(movie).to_contain_text("Catalog, Search, Import")
    target = "service=radarr-4k" if width > 900 else "role=catalog&open=radarr-4k"
    expect(movie.locator("a").first).to_have_attribute("href", "/settings#tab=integrations&" + target)
    expect(services_line(page)[1]).to_have_text("3 integrations need attention")
    expect(panel.locator(".home-int-row .home-int-role", has_text="Catalog")).to_have_count(0)
    no_sideways(page)
    capture(page, "home-connected", width)
    row("Sonarr 4K").click()
    if width > 900:
        expect(page.locator(".sv-inspector h2")).to_have_text("Sonarr 4K")
        page.locator("[data-details]").click()
    expect(page.locator(".st-dhead")).to_contain_text("Off")
    expect(page.locator(".st-dhead")).not_to_contain_text("Degraded")
    page.keyboard.press("Escape")
    # Identical display names, repeated IDs and missing facts must not merge two separate managers,
    # count the same manager twice, or turn an unknown reading into a definite failure.
    summary = page.evaluate("""() => {
        const a = {id: 'a', name: 'Film', group: 'managers', state: 'ok', lastCheck: '2026-01-01'};
        const b = {...a, id: 'b', state: 'down'};
        const view = integrations => {
            const roles = MQ.stack.build({ path: 'connected', integrations });
            const data = MQ.stack.inventory(roles);
            return [data.services.length, data.issues.map(i => [i.id, i.state, i.roles]),
                data.gaps.map(r => r.id), roles.find(r => r.id === 'catalog').word,
                data.services[0]?.lastSync ?? null];
        };
        return [view([a, a, b]), view([b, {...a, state:'down'}]),
            view([{...a, state: undefined}]), view([{...a, configured:false}])];
    }""")
    affected = ["catalog", "search", "import"]
    assert summary == [
        [2, [["b", "down", affected]], ["server"], "Degraded", None],
        [2, [["b", "down", affected], ["a", "down", affected]], ["server"], "Offline", None],
        [1, [["a", "unverified", affected]], ["server"], "Degraded", None],
        [1, [], ["server", "catalog"], "Not configured", None],
    ], summary
    assert not errors, errors
    page.close()


def unavailable_inventory(browser, base, width):
    answers = native_installation()
    failures = ["integrations"]
    page, errors = open_page(browser, width, fixture_api(answers, failing=failures))
    page.goto(base + "/?view=home")
    panel = panel_of(page, "Integrations")
    expect(panel).to_contain_text("Integration status unavailable")
    expect(panel).not_to_contain_text("All healthy")
    expect(services_line(page)[1]).to_have_text("Status unavailable")
    page.goto(base + "/settings#tab=integrations")
    section = page.locator('[data-panel="integrations"]')
    expect(section).to_contain_text("Couldn't load integrations")
    expect(section).not_to_contain_text("Connected stack")
    expect(services_line(page)[1]).to_have_text("Status unavailable")
    failures.clear()
    rows = answers["integrations"]["integrations"]
    rows[:] = [i for i in rows if i["configured"]]
    provider = next(i for i in rows if i["id"] == "tmdb")
    provider.update(state="ok", lastCheck=None)
    section.get_by_role("button", name="Retry").click()
    # Desktop counts the jobs Singularr does here (Films, Series and play history from Plex); a phone names the default.
    expect(section).to_contain_text("Singularr does 3 of 9 jobs here" if width >= 901 else "Workspace default · Singularr")
    expect(services_line(page)[1]).to_have_text("3 integrations healthy")
    page.goto(base + "/?view=home")
    panel = panel_of(page, "Integrations")
    tmdb = panel.locator(".home-int-row").filter(has_text="TMDB")
    expect(tmdb).to_contain_text("Configured")
    expect(tmdb).not_to_have_class(re.compile("home-int-row--warn"))
    expect(tmdb.locator("[data-tip=Configured]")).to_have_count(1)
    expect(panel.locator(".mq-panel-foot")).to_have_text("3 healthy, 1 configured")
    expect(attention_rows(page)).to_have_count(0)
    provider.update(state="down", detail="Connection test failed")
    page.reload()
    expect(attention_rows(page)).to_have_count(1)
    expect(attention_rows(page)).to_contain_text("TMDB")
    expect(attention_rows(page)).to_contain_text("Connection test failed")
    assert not errors, errors
    page.close()


def retry_service_link(browser, base, width):
    """Opening a specific instance or setup form survives an unavailable inventory."""
    for target, name in (("role=catalog&open=radarr-4k", "Radarr 4K"), ("configure=sonarr", "Sonarr")):
        failures = ["integrations"]
        page, errors = open_page(browser, width, fixture_api(replies(), failing=failures))
        page.goto(base + "/settings#tab=integrations&" + target)
        retry = page.locator('[data-panel="integrations"]').get_by_role("button", name="Retry")
        expect(retry).to_be_visible()
        assert target in page.url
        failures.clear()
        retry.press("Enter")
        expect(page.get_by_role("dialog")).to_have_count(1)
        expect(page.get_by_role("dialog")).to_contain_text(name)
        assert not errors, errors
        page.close()


def review_services(browser, base, width):
    """The final review uses the current response, separate from the initial configuration."""
    answers = pinned(replies(native=False), "connected")
    answers.update(setup={"step": "review"}, indexers=[], people={"people": [], "roles": []},
                   rules={"profiles": []}, libraries={"libraries": []})
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/setup#step=review")
    needs = summary_row(page, "Needs attention")
    expect(needs).to_contain_text("Transmission")
    expect(needs).to_contain_text("SABnzbd")
    expect(needs).not_to_contain_text("Sonarr 4K")
    assert needs.inner_text().count("Radarr 4K") == 1
    assert not errors, errors
    page.close()


def setup_native_with_seerr(browser, base, width):
    """Setup on an installation the environment pins to Native, with Seerr configured: Seerr is no manager, so the
    path step names the deployment's choice and no service to remove."""
    answers = pinned(native_installation(), "native")
    seerr = next(i for i in answers["integrations"]["integrations"] if i["id"] == "seerr")
    seerr.update(configured=True, state="ok", detail="1,543 requests, 3 pending", version="2.7.3")
    answers["workspace"]["integrations"] = workspace_rows(answers["integrations"]["integrations"])
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/setup#step=path")
    expect(page.get_by_role("heading", name="Who manages your libraries?")).to_be_visible()
    note = page.locator(".su-note").filter(has_text="Workspace default ·")
    expect(note).to_contain_text("Workspace default · Manage with Singularr")
    expect(note).to_contain_text("The deployment sets the path with SINGULARR_MANAGEMENT_PATH.")
    expect(page.get_by_text("Configured services")).to_have_count(0)
    expect(page.get_by_role("radio", name="Manage with Singularr", exact=False)).to_be_checked()
    no_sideways(page)
    capture(page, "setup-native-seerr", width)
    if width > 900:
        # One Radarr is connected on the page, and the fixed path stays. A second one comes from the instance file,
        # which the fixed path refuses.
        page.goto(base + "/settings#tab=integrations&configure=radarr")
        expect(page.get_by_role("dialog", name="Connect Radarr")).to_contain_text("Radarr goes on working as it does now.")
        answers["integrations"]["integrations"].append(dict(seerr, id="radarr", type="radarr", typeLabel="Radarr", group="managers",
                                                            name="Radarr", source="saved", detail="Online"))
        page.goto("about:blank")
        page.goto(base + "/settings#tab=integrations&configure=radarr")
        dialog = page.get_by_role("dialog", name="Add Radarr")
        expect(dialog).to_contain_text("Resolve the server setting before adding Radarr")
        expect(dialog).to_contain_text("SINGULARR_MANAGEMENT_PATH=native")
        expect(dialog).to_contain_text("Singularr cannot start")
        expect(dialog).to_contain_text('access = "read"')
    assert not errors, errors
    page.close()


def connected_without_manager(browser, base, width):
    """An installation the environment pins to the Connected stack, with Seerr and neither Radarr nor Sonarr, as an
    upgrade leaves one whose Seerr selected that path: it starts, and each page says the path needs a manager."""
    answers = pinned(replies(native=False), "connected")
    keep = {"plex", "qbittorrent", "seerr", "tautulli", "tmdb", "tvdb"}
    answers["integrations"]["integrations"] = [i for i in answers["integrations"]["integrations"] if i["id"] in keep]
    answers["workspace"]["integrations"] = workspace_rows(answers["integrations"]["integrations"])
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + "/settings#tab=integrations&view=roles")
    main, rows, row = roles_table(page)
    nav = page.get_by_role("navigation", name="Integration roles")
    expect(main.get_by_text(default_words(width, native=False))).to_be_visible()
    for role in ("Catalog", "Search", "Import"):
        expect(row(role)).to_contain_text("Required")
        expect(row(role).locator("td[data-k=state]")).to_have_text("Not configured")
        expect(row(role)).not_to_contain_text("Seerr")
    for role in ("catalog", "search", "import"):
        expect(nav.locator(f"[data-role-nav={role}] .st-role-alert")).to_have_count(1)
    expect(row("Request sources")).to_contain_text("Seerr")
    page.goto(base + "/?view=home")
    needs = attention_rows(page)
    expect(needs.locator("td[data-k=title] b")).to_have_text(["Managers"])
    reason = needs.locator("td[data-k=reason]")
    expect(reason.locator(".mq-state")).to_have_text(["Needs a configured Radarr or Sonarr"])
    expect(reason.get_by_role("link")).to_have_text(["Radarr", "Sonarr"])
    dot, words = services_line(page)
    expect(dot).to_have_attribute("data-tone", "warn")
    expect(words).to_have_text("1 role needs attention")
    no_sideways(page)
    capture(page, "home-connected-no-manager", width)
    page.goto(base + "/setup#step=path")
    note = page.locator(".su-note").filter(has_text="Workspace default ·")
    expect(note).to_contain_text("Workspace default · Keep Radarr or Sonarr")
    expect(note).to_contain_text("The deployment sets the path with SINGULARR_MANAGEMENT_PATH.")
    assert not errors, errors
    page.close()


def demo(browser, base, width):
    """The sample set, with no server behind the pages: the stack is drawn from the samples alone."""
    page, errors = open_page(browser, width, lambda route: route.fulfill(status=404))
    page.goto(base + "/settings#tab=integrations&view=roles")
    main = page.locator("[data-role-main]")
    expect(main.locator("tbody tr")).to_have_count(len(ROLES))
    expect(main.get_by_text(default_words(width, native=False))).to_be_visible()
    page.get_by_role("navigation", name="Integration roles").locator("[data-role-nav=catalog]").press("Enter")
    expect(main.get_by_role("heading", name="Catalog", exact=True)).to_be_visible()
    page.goto(base + "/setup#step=path")
    expect(page.get_by_role("heading", name="Who manages your libraries?")).to_be_visible()
    page.goto(base + "/")
    expect(panel_of(page, "Integrations").locator(".home-int-row").first).to_be_visible()
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in WIDTHS:
                for check in (setup_native, setup_connected, setup_resumes_an_earlier_step, setup_native_with_seerr,
                              setup_library_kinds, retry_service_link, unavailable_inventory, review_services, settings_native, settings_connected, settings_native_empty,
                              unknown_indexers, clients_without_grabs, home_native, home_connected,
                              connected_without_manager, demo):
                    check(browser, base, width)
                print(f"{width}px: both setup paths, Setup's libraries, Settings on Native, Connected, empty and partial, Home, a Connected stack without a manager and the demo passed", flush=True)
            browser.close()
        server.shutdown()
