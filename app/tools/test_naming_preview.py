"""Exercise the Naming tab's live preview: the names, a large library checked on a sample and then whole
a part at a time, one request in flight per template, the empty library's sample titles, the reason
under the field for each preview that cannot answer with a Retry that asks again, a save a manager
did not answer, and the colon rule of each template (previewed and saved with it, brought by a manager's
preset). Every /api/v1 call is answered from fixtures written here; nothing is saved.
SINGULARR_REVIEW_SHOTS names a folder for screenshots."""
from datetime import datetime, timedelta, timezone
from functools import partial
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from test_management_paths import QuietFiles

WEB = Path(__file__).resolve().parents[1] / "web"
PASS = 2000
LARGE = 24512
KINDS = ["movieFolder", "movieFile", "seriesFolder", "seasonFolder", "episodeFile"]
LABELS = ["Movie folder", "Movie file", "Series folder", "Season folder", "Episode file"]
DETAILED = [
    "{Title} ({Year}) {tmdb-{TmdbId}}",
    "{Title} ({Year}) {imdb-{ImdbId}} {edition-{Edition}} [{Quality}][{HDR}][{Audio}][{Codec}]-{Group}",
    "{Title} ({Year}) {tvdb-{TvdbId}}",
    "Season {Season:00}",
    "{Title} ({Year}) - S{Season:00}E{Episode:00} - {Episode Title} [{Quality}][{HDR}][{Audio}][{Codec}]-{Group}",
]
PLEX = ["{Title} ({Year}) {tmdb-{TmdbId}}", "{Title} ({Year}) {edition-{Edition}}", "{Title} ({Year}) {tvdb-{TvdbId}}",
        "Season {Season:00}", "{Title} ({Year}) - S{Season:00}E{Episode:00} - {Episode Title}"]
TITLED = ["movieFolder", "movieFile", "seriesFolder", "episodeFile"]
FILES = ["movieFile", "episodeFile"]
TOKENS = [("Title", TITLED), ("Year", TITLED), ("TmdbId", TITLED), ("ImdbId", TITLED), ("TvdbId", KINDS[2:]),
          ("Edition", KINDS[:2]), ("Quality", FILES), ("HDR", FILES), ("Audio", FILES), ("Codec", FILES),
          ("Custom Formats", FILES), ("Group", FILES), ("Season", ["seasonFolder", "episodeFile"]),
          ("Episode", ["episodeFile"]), ("Episode Title", ["episodeFile"])]
def ago(**span):
    return (datetime.now(timezone.utc) - timedelta(**span)).isoformat(timespec="seconds").replace("+00:00", "Z")


# Radarr's naming, an answer read 12 minutes ago (Radarr did not answer now): its preset says so. Radarr
# removes colons; Sonarr writes them with a text of its own, which Smart stands in for.
RADARR_FOLDER = "{Clean Title} ({Year}) {tmdb-{TmdbId}}"
SONARR_FOLDER = "{Title} {tvdb-{TvdbId}}"
NAMING = {
    "editable": True, "version": 3,
    "conventions": [{"kind": k, "label": l, "template": t, "preset": "detailed", "rev": 0, "colon": "smart"}
                    for k, l, t in zip(KINDS, LABELS, DETAILED)],
    "tokens": [{"token": t, "label": t, "kinds": kinds} for t, kinds in TOKENS],
    "presets": [{"id": "from-radarr", "label": "From Radarr", "templates": {"movieFolder": RADARR_FOLDER},
                 "dropped": [], "colon": "delete", "colonUnmatched": False, "readAt": ago(minutes=12)},
                {"id": "from-sonarr", "label": "From Sonarr", "templates": {"seriesFolder": SONARR_FOLDER},
                 "dropped": [], "colon": "smart", "colonUnmatched": True},
                {"id": "detailed", "label": "Detailed", "templates": dict(zip(KINDS, DETAILED))},
                {"id": "plex", "label": "Plex", "templates": dict(zip(KINDS, PLEX))}],
}
NAMING["conventions"][0] = {**NAMING["conventions"][0], "template": RADARR_FOLDER, "preset": "from-radarr",
                            "colon": "delete"}
REPLIES = {
    "whoami": {"kind": "owner"},
    "workspace": {"name": "Library", "libraries": [], "integrations": [], "server": {}},
    "profiles": {"source": {"kind": "saved"}, "editable": True, "options": {}, "profiles": []},
    "lists": {"source": {"kind": "saved"}, "lists": []},
    "naming": NAMING,
}


def names(kind, template, n=8, start=1):
    """Names of the library, the template's name carrying the template so a test can tell answers apart."""
    title = "Movie" if kind.startswith("movie") else "Show"
    return [{"title": f"{title} {i}", "titleId": f"{title.lower()}-{i}", "current": f"{title} {i} (2001)",
             "result": f"{title} {i} (2001)" if i % 3 else f"{title} {i} by {template}", "matches": bool(i % 3)}
            for i in range(start, start + n)]


def preview(kind, template, **o):
    """An answer of the route: the sample (no `after`), or with `after` one part of the walk."""
    total, after = o.get("total", 40), o.get("after")
    if after is None:
        checked, nxt, of = min(PASS, total), None, total
    else:
        checked = max(0, min(PASS, total - after))
        nxt, of = (after + checked if after + checked < total else None), None
    differ = [n for n in names(kind, template, 8, 1 + (after or 0)) if not n["matches"]]
    return {"kind": kind, "template": template.strip(), "colon": o.get("colon") or "smart",
            "unknown": o.get("unknown", []),
            "source": o.get("source", "library"), "items": o.get("items", names(kind, template)),
            "mismatches": {"count": o.get("count", 3), "checked": checked, "total": of, "next": nxt, "items": differ},
            "formats": o.get("formats")}


SAMPLES = [{"title": "The Series Title", "titleId": None, "current": None, "result": "Season 01", "matches": None},
           {"title": "Another Series", "titleId": None, "current": None, "result": "Season 02", "matches": None}]
UNREAD = {"read": False, "unread": [{"id": "sonarr", "name": "Sonarr"}]}


def problem(status, code, title, **extra):
    return dict(status=status, content_type="application/problem+json",
                body=json.dumps({"type": "about:blank", "title": title, "status": status, "code": code, **extra}))


def check(browser, base, width, shots):
    page = browser.new_page(viewport={"width": width, "height": 1000})
    errors, asked, saves = [], [], []
    # The colon rule each preview was asked with, and the body of each save.
    colons, saved = [], []
    held = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    # What each panel's preview answers now: a mode, changed by the test as it goes.
    mode = {"movieFolder": "ok", "movieFile": "large", "seriesFolder": "database", "seasonFolder": "samples",
            "episodeFile": "unread"}

    def api(route):
        path = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if path.startswith("naming/") and route.request.method == "PUT":
            saves.append(path)
            saved.append(route.request.post_data_json)
            return route.fulfill(**problem(503, "singularr.manager_unanswered", "Manager unavailable",
                                           managers=[{"id": "radarr", "name": "Radarr"}]))
        if path == "naming":
            # Radarr's naming as read twelve minutes before this answer.
            radarr = {**NAMING["presets"][0], "readAt": ago(minutes=12)}
            return route.fulfill(json={**NAMING, "presets": [radarr, *NAMING["presets"][1:]]})
        if path != "naming/preview":
            return route.fulfill(json=REPLIES.get(path, {}))
        assert route.request.method == "POST"
        body = route.request.post_data_json
        kind, template, after = body["kind"], body["template"], body.get("after")
        asked.append((kind, template, after, body.get("fresh", False)))
        colons.append((kind, body.get("colon")))
        how = mode[kind]
        if how == "hold":
            held.append(route)
            return None
        if how == "ok":
            return route.fulfill(json=preview(kind, template, colon=body.get("colon")))
        if how == "unknown":
            return route.fulfill(json=preview(kind, template, unknown=["Titel"]))
        if how == "large":
            return route.fulfill(json=preview(kind, template, total=LARGE, after=after, count=37 if after is None else 10))
        if how == "large-unread":
            formats = UNREAD if (after or 0) >= 4000 else {"read": True, "unread": []}
            return route.fulfill(json=preview(kind, template, total=LARGE, after=after, count=10, formats=formats))
        if how == "samples":
            return route.fulfill(json=preview(kind, template, source="samples", total=0, count=0, items=SAMPLES))
        if how == "unread":
            # Retry asks the managers again: then they answer.
            formats = {"read": True, "unread": [], "old": []} if body.get("fresh") else UNREAD
            return route.fulfill(json=preview(kind, template, formats=formats))
        if how == "old":
            # Sonarr did not answer now: its formats are an answer read three hours ago.
            old = [{"id": "sonarr", "name": "Sonarr", "readAt": ago(hours=3)}]
            return route.fulfill(json=preview(kind, template, formats={"read": True, "unread": [], "old": old}))
        if how == "database":
            return route.fulfill(**problem(503, "singularr.database", "Database unavailable"))
        if how == "busy":
            return route.fulfill(**problem(429, "singularr.busy", "Busy"))
        if how == "proxy502":
            return route.fulfill(status=502, content_type="text/html", body="<html>Bad Gateway</html>")
        if how == "proxy504":
            return route.fulfill(status=504, content_type="text/html", body="<html>Gateway Timeout</html>")
        if how == "internal":
            return route.fulfill(**problem(500, "singularr.internal", "Internal error"))
        if how == "signin":
            return route.fulfill(status=401, content_type="text/html", body="<html>Sign in</html>")
        if how == "redirect":
            return route.fulfill(status=302, headers={"Location": "/oauth2/start"})
        if how == "reset":
            return route.abort("connectionreset")
        raise AssertionError(how)

    page.route("**/api/v1/**", api)
    page.goto(base + "/rules#tab=naming")
    box = lambda kind: page.locator(f"[data-kind={kind}]")  # noqa: E731
    warn = lambda kind: box(kind).locator("[data-warn]")  # noqa: E731

    # A manager's naming in use that is an older answer says when it was read, under its field.
    expect(box("movieFolder").locator(".rl-preset option:checked")).to_have_text("From Radarr")
    expect(box("movieFolder").locator("[data-read]")).to_have_text("From Radarr, read 12 min ago")
    expect(box("movieFile").locator("[data-read]")).to_be_hidden()
    # A library whose names were all checked.
    expect(box("movieFolder").locator("[data-names] .rl-name-line")).to_have_count(8)
    expect(box("movieFolder").locator("[data-count]")).to_have_text("Does not match: 3 of 40")
    expect(box("movieFolder").locator("[data-all]")).to_be_hidden()
    expect(warn("movieFolder")).to_be_hidden()
    # A large library: a sample of it, and the whole of it on Check all, a part at a time.
    expect(box("movieFile").locator("[data-count]")).to_have_text("Does not match: 37 of 2,000 checked")
    every = box("movieFile").get_by_role("button", name="Check all 24,512")
    expect(every).to_be_visible()
    # The library could not be read: the reason and Retry.
    expect(warn("seriesFolder")).to_have_text("Couldn't read the library Retry")
    expect(box("seriesFolder").locator("[data-check]")).to_be_hidden()
    # No file of the kind in the library: the product's sample titles, said so.
    expect(box("seasonFolder").locator("[data-note]")).to_have_text("Sample titles")
    expect(box("seasonFolder").locator(".rl-name-line[data-sample]")).to_have_count(2)
    expect(box("seasonFolder").locator(".rl-name-now")).to_have_count(0)
    expect(box("seasonFolder").locator("[data-check]")).to_be_hidden()
    # The manager's custom formats could not be read: the names, and the reason.
    expect(warn("episodeFile")).to_have_text("Couldn't read custom formats from Sonarr Retry")
    expect(box("episodeFile").locator("[data-names] .rl-name-line")).to_have_count(8)
    if shots:
        page.screenshot(path=str(shots / f"naming-{width}.png"), full_page=True)

    # Each template has its colon rule, and its preview is asked with it.
    rule = box("movieFolder").locator(".rl-colon")
    expect(rule).to_have_value("delete")
    expect(box("movieFolder").get_by_label("Colon in a title")).to_have_value("delete")
    expect(box("movieFile").locator(".rl-colon")).to_have_value("smart")
    # A season folder's name holds no title: its colon rule changes nothing and is not shown, until its
    # template names a title.
    expect(box("seasonFolder").get_by_label("Colon in a title")).to_be_hidden()
    box("seasonFolder").locator(".rl-template").fill("{Title} Season {Season:00}")
    expect(box("seasonFolder").get_by_label("Colon in a title")).to_be_visible()
    box("seasonFolder").locator(".rl-template").fill("Season {Season:00}")
    expect(box("seasonFolder").get_by_label("Colon in a title")).to_be_hidden()
    expect(box("seasonFolder").locator(".rl-dirty")).to_be_hidden()
    assert ("movieFolder", "delete") in colons and ("movieFile", "smart") in colons, colons
    # Another rule is previewed at once, and is an unsaved change. Radarr's preset is its format with
    # its own rule: with another one the template is the person's own.
    rule.select_option("dash")
    expect(box("movieFolder").locator(".rl-dirty")).to_be_visible()
    expect(box("movieFolder").locator(".rl-preset")).to_have_value("")
    expect(box("movieFolder").locator("[data-read]")).to_be_hidden()
    for _ in range(50):
        if colons[-1] == ("movieFolder", "dash"):
            break
        page.wait_for_timeout(100)
    assert colons[-1] == ("movieFolder", "dash"), colons[-1]
    if shots:
        box("movieFolder").screenshot(path=str(shots / f"naming-colon-{width}.png"))
    # The preset brings the manager's rule back, and nothing is left to save.
    box("movieFolder").locator(".rl-preset").select_option("from-radarr")
    expect(rule).to_have_value("delete")
    expect(box("movieFolder").locator(".rl-dirty")).to_be_hidden()
    expect(box("movieFolder").locator("[data-read]")).to_have_text("From Radarr, read 12 min ago")
    for _ in range(50):
        if colons[-1] == ("movieFolder", "delete"):
            break
        page.wait_for_timeout(100)
    assert colons[-1] == ("movieFolder", "delete"), colons[-1]

    # Its Retry asks the managers again, not what the server keeps.
    warn("episodeFile").get_by_role("button", name="Retry").click()
    expect(warn("episodeFile")).to_be_hidden()
    assert asked[-1][0] == "episodeFile" and asked[-1][3] is True, asked[-1]
    # Formats that are an older answer: the names use them, and a quiet line says when they were read.
    mode["episodeFile"] = "old"
    box("episodeFile").locator(".rl-template").fill("{Title} {[Custom Formats]}")
    expect(warn("episodeFile")).to_have_text("Custom formats from Sonarr, read 3 h ago Retry")
    expect(warn("episodeFile").locator("p[data-quiet]")).to_have_count(1)
    expect(box("episodeFile").locator("[data-names] .rl-name-line")).to_have_count(8)
    if shots:
        box("episodeFile").screenshot(path=str(shots / f"naming-old-formats-{width}.png"))

    # Check all walks the whole library in order, each part after the last one read.
    every.click()
    expect(box("movieFile").locator("[data-count]")).to_have_text("Does not match: 130 of 24,512")
    expect(every).to_be_hidden()
    walked = [a for k, _, a, _ in asked if k == "movieFile"]
    assert walked == [None] + list(range(0, LARGE, PASS)), walked
    if shots:
        box("movieFile").screenshot(path=str(shots / f"naming-check-all-{width}.png"))

    # A template changed within the pause before its preview: Check all previews it first.
    field = box("movieFile").locator(".rl-template")
    field.fill("{Title} first")
    expect(box("movieFile").locator("[data-count]")).to_have_text("Does not match: 37 of 2,000 checked")
    seen = len([k for k, _, _, _ in asked if k == "movieFile"])
    field.fill("{Title} changed")
    box("movieFile").locator("[data-all]").click()
    expect(box("movieFile").locator("[data-names]")).to_contain_text("by {Title} changed")
    page.wait_for_timeout(600)
    since = [(t, a) for k, t, a, _ in asked if k == "movieFile"][seen:]
    assert since and all(a is None for _, a in since) and since[-1][0] == "{Title} changed", since
    expect(box("movieFile").locator("[data-count]")).to_have_text("Does not match: 37 of 2,000 checked")

    # A part the managers' formats were not read for stops the walk, and says so.
    mode["movieFile"] = "large-unread"
    box("movieFile").get_by_role("button", name="Check all 24,512").click()
    expect(warn("movieFile")).to_have_text("Couldn't read custom formats from Sonarr Retry")
    expect(box("movieFile").locator("[data-count]")).to_have_text("Does not match: 20 of 4,000 checked")
    expect(box("movieFile").get_by_role("button", name="Check all 24,512")).to_be_enabled()
    mode["movieFile"] = "large"

    # Retry once the library can be read again; the focus stays on the line's button or the field.
    warn("seriesFolder").get_by_role("button", name="Retry").click()
    expect(warn("seriesFolder")).to_have_text("Couldn't read the library Retry")
    assert page.evaluate("document.activeElement.matches('[data-kind=seriesFolder] [data-again]')")
    mode["seriesFolder"] = "ok"
    warn("seriesFolder").get_by_role("button", name="Retry").click()
    expect(warn("seriesFolder")).to_be_hidden()
    expect(box("seriesFolder").locator("[data-names] .rl-name-line")).to_have_count(8)
    assert page.evaluate("document.activeElement.matches('[data-kind=seriesFolder] .rl-template')")
    # A manager that writes colons with a text of its own: its preset says that Smart stands in.
    box("seriesFolder").locator(".rl-preset").select_option("from-sonarr")
    expect(box("seriesFolder").locator(".rl-template")).to_have_value(SONARR_FOLDER)
    expect(box("seriesFolder").locator(".rl-colon")).to_have_value("smart")
    expect(box("seriesFolder").locator("[data-read]")).to_have_text(
        "This manager has its own colon text, so Smart is used")
    expect(box("seriesFolder").locator("[data-names]")).to_contain_text(f"by {SONARR_FOLDER}")
    if shots:
        box("seriesFolder").screenshot(path=str(shots / f"naming-colon-own-text-{width}.png"))
    # With another rule the template is the person's own, and one of Singularr's presets, which names no
    # rule, keeps the rule chosen.
    box("seriesFolder").locator(".rl-colon").select_option("dash")
    expect(box("seriesFolder").locator(".rl-preset")).to_have_value("")
    expect(box("seriesFolder").locator("[data-read]")).to_be_hidden()
    box("seriesFolder").locator(".rl-preset").select_option("detailed")
    expect(box("seriesFolder").locator(".rl-template")).to_have_value(DETAILED[2])
    expect(box("seriesFolder").locator(".rl-colon")).to_have_value("dash")
    expect(box("seriesFolder").locator(".rl-dirty")).to_be_visible()
    box("seriesFolder").locator(".rl-colon").select_option("smart")
    expect(box("seriesFolder").locator(".rl-dirty")).to_be_hidden()

    # Each answer a preview can get while the template is typed, and the line it leaves under the field.
    field = box("movieFolder").locator(".rl-template")
    for how, words in [
        ("unknown", "Not a token: {Titel}"),
        ("proxy502", "Couldn't reach the server Retry"),
        ("proxy504", "Preview timed out Retry"),
        ("reset", "Couldn't reach the server Retry"),
        ("internal", "Server error Retry"),
        ("busy", "Server busy Retry"),
        ("signin", "Session expired Sign in"),
        ("redirect", "Session expired Sign in"),
        ("database", "Couldn't read the library Retry"),
    ]:
        mode["movieFolder"] = how
        field.fill(f"{{Title}} {how}")
        expect(warn("movieFolder")).to_have_text(words)
        if how != "unknown":
            expect(box("movieFolder").locator("[data-names] .rl-name-line")).to_have_count(0)
        assert "Couldn't preview" not in warn("movieFolder").inner_text()
    if shots:
        box("movieFolder").screenshot(path=str(shots / f"naming-failure-{width}.png"))
    expect(box("movieFolder").locator("[data-read]")).to_be_hidden()
    mode["movieFolder"] = "ok"
    field.fill("{Title} ({Year})")
    expect(warn("movieFolder")).to_be_hidden()
    expect(box("movieFolder").locator("[data-names] .rl-name-line")).to_have_count(8)
    assert field.get_attribute("maxlength") == "1024"

    # A save a manager did not answer: nothing is saved, the reason and Retry.
    box("movieFolder").get_by_role("button", name="Save").click()
    expect(warn("movieFolder")).to_have_text("Couldn't save: no answer from Radarr Retry")
    warn("movieFolder").get_by_role("button", name="Retry").click()
    for _ in range(50):
        if len(saves) == 2:
            break
        page.wait_for_timeout(100)
    assert saves == ["naming/movieFolder", "naming/movieFolder"], saves
    # The save names the template's colon rule.
    assert saved[-1] == {"template": "{Title} ({Year})", "preset": None, "colon": "delete"}, saved[-1]
    if shots:
        box("movieFolder").screenshot(path=str(shots / f"naming-save-{width}.png"))

    # One request in flight per template: typing while a preview is out sends nothing until it is back,
    # then one request with the template as it is then; the older answer is not shown.
    episode = box("episodeFile").locator(".rl-template")
    mode["episodeFile"] = "hold"
    before = len([a for a in asked if a[0] == "episodeFile"])
    episode.fill("{Title} one")
    page.wait_for_timeout(700)
    episode.fill("{Title} one two")
    page.wait_for_timeout(700)
    episode.fill("{Title} one two three")
    page.wait_for_timeout(700)
    sent = [t for k, t, _, _ in asked if k == "episodeFile"][before:]
    assert sent == ["{Title} one"], sent
    mode["episodeFile"] = "ok"
    held.pop().fulfill(json=preview("episodeFile", "{Title} one"))
    expect(box("episodeFile").locator("[data-names]")).to_contain_text("by {Title} one two three")
    sent = [t for k, t, _, _ in asked if k == "episodeFile"][before:]
    assert sent == ["{Title} one", "{Title} one two three"], sent

    assert not errors, errors
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    page.unroute_all(behavior="ignoreErrors")
    page.close()


def timed_out(browser, base):
    """A preview that gets no answer at all: after the client's limit it says so, with Retry."""
    page = browser.new_page(viewport={"width": 1440, "height": 900})
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.clock.install()

    def api(route):
        path = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if path == "naming/preview":
            return None  # never answered
        return route.fulfill(json=REPLIES.get(path, {}))

    page.route("**/api/v1/**", api)
    page.goto(base + "/rules#tab=naming")
    expect(page.locator("[data-kind=movieFile] .rl-template")).to_be_visible()
    page.clock.run_for(21000)
    expect(page.locator("[data-kind=movieFile] [data-warn]")).to_have_text("Preview timed out Retry")
    assert not errors, errors
    page.unroute_all(behavior="ignoreErrors")
    page.close()


if __name__ == "__main__":
    shots = Path(os.environ["SINGULARR_REVIEW_SHOTS"]) if os.environ.get("SINGULARR_REVIEW_SHOTS") else None
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(WEB))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                base = f"http://127.0.0.1:{server.server_port}"
                for width in (390, 1440, 1600):
                    check(browser, base, width, shots)
                    print(f"{width}px naming preview: names, check all, samples, each reason, retry, save, one request in flight passed", flush=True)
                timed_out(browser, base)
                print("naming preview with no answer: timed out passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
