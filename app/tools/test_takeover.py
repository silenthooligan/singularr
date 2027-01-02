"""The guide that takes a job over from a connected Radarr or Sonarr, from the notice to the way back.

A disposable installation answers as the server does and keeps what the page changes, so the guide is walked as a new
user would walk it: no script, no file, nothing set up beforehand but the connected services.
"""
import json
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import home_answer, job_answers, replies, workspace_rows
from test_desktop_navigation import SIZES
from test_management_paths import QuietFiles, QuietServer
from test_native_first import no_sideways, open_page

GUIDE = "/settings#tab=integrations&view=takeover&from="
SERVICES = "/settings#tab=integrations"


def save(page, name, width, theme):
    folder = os.environ.get("SINGULARR_REVIEW_SCREENSHOTS")
    if folder:
        page.screenshot(path=Path(folder) / f"{name}-{width}-{theme}.png", full_page=True)


# Files that have other points in Singularr than in Radarr: the same rules counted otherwise, and a rule one side lacks.
OTHERS = [dict(title="An Older Movie", season=None, episodes=[], there=1700, here=1300, onlyThere=[], onlyHere=[]),
          dict(title="A Newer Movie", season=None, episodes=[], there=250, here=0, onlyThere=["Opus", "AMZN"], onlyHere=["5.1"])]


class Installation:
    """Radarr does the movies (1,200 of them) and Sonarr the shows (23); Plex, a download client and an import
    worker are connected. Singularr has no library of its own yet."""

    def __init__(self):
        self.answers = replies()
        self.sent = []
        self.libraries = []
        self.copied = {}
        self.receipts = []
        self.schedule = {}
        self.paused = {"radarr": None, "sonarr": None}
        self.brought = {"radarr": {}, "sonarr": {}}
        # Singularr's own profiles stand for theirs with other points, until theirs are written over them.
        self.exact = {"radarr": set(), "sonarr": set()}
        self.scores = {"radarr": dict(files=1140, same=1140, lower=0, waiting=0, others=[]), "sonarr": dict(files=230, same=230, lower=0, waiting=0, others=[])}
        self.queue = {"radarr": 2, "sonarr": 0}
        self.fail = {}
        self.reading = None
        self.policy = "saved"
        self.titles = {"radarr": [dict(source=n, title=f"Movie {n}", tmdb=n, uniqueMatch=True, profile="HD-1080p" if n % 3 else "Ultra-HD")
                                  for n in range(1, 1201)],
                       "sonarr": [dict(source=n, title=f"Show {n}", tmdb=n, uniqueMatch=True, profile="HD-1080p") for n in range(1, 24)]}
        # Radarr is downloading these: they stay with it until it is done.
        self.busy = {"radarr": {7, 8}, "sonarr": set()}
        rows = self.answers["integrations"]["integrations"]
        rows[:] = [i for i in rows if i["id"] in ("plex", "radarr", "sonarr", "qbittorrent", "tmdb")]
        act = lambda *ids: [dict(id=i, label=i, access="read") for i in ids]
        for i in rows:
            if i["id"] in ("radarr", "sonarr"):
                i["actions"] = act("pause-search")
            if i["id"] == "qbittorrent":
                i["actions"] = act("grab", "remove-download")
            if i["id"] == "plex":
                i["actions"] = act("scan")
        rows.append(dict(id="placement", type="placement", group="placement", name="Placement worker", configured=True, state="ok",
                         actions=act("place", "replace-import")))
        self.answers["workspace"]["integrations"] = workspace_rows([i for i in rows if i["id"] != "placement"])
        self.answers["home"] = home_answer()
        connected = [dict(id="films", name="Movies", kind="movie", management="connected", manager="radarr", titles=1200),
                     dict(id="tv", name="Shows", kind="show", management="connected", manager="sonarr", titles=23)]
        self.catalog = connected
        self.answers.update(job_answers(connected))

    def service(self, ident):
        return next(i for i in self.answers["integrations"]["integrations"] if i["id"] == ident)

    def may(self, ident, action):
        return any(a["id"] == action and a["access"] == "act" for a in self.service(ident)["actions"])

    def outline(self, ident):
        movies = ident == "radarr"
        counts = {}
        for t in self.titles[ident]:
            counts[t["profile"]] = counts.get(t["profile"], 0) + 1
        suggested = {"HD-1080p": "movies-hd" if movies else "shows-hd", "Ultra-HD": "movies-uhd"}
        return dict(manager=ident, name=self.service(ident)["name"], kind=ident, titles=len(self.titles[ident]),
                    profiles=[dict(name=n, titles=c, suggested=self.brought[ident].get(n, suggested[n]),
                                   brought=n in self.brought[ident] or n in self.exact[ident], exact=n in self.brought[ident] or n in self.exact[ident], rules=54, problem=None,
                                   left=[dict(name="Moon phase", points=-25, reason="Unknown specification: MoonPhaseSpecification")] if n == "Ultra-HD" else [],
                                   qualitiesLeft=["Unknown"] if n == "Ultra-HD" else []) for n, c in sorted(counts.items(), key=lambda x: -x[1])],
                    folders=[dict(path="/movies" if movies else "/tv", accessible=True)], renames=True, exclusions=12 if movies else 0,
                    indexers=[dict(name=f"Indexer {n}", on=self.paused[ident] is None) for n in (1, 2, 3)],
                    clients=[dict(name="qBittorrent", on=True)], lists=[dict(name="Popular", on=True)] if movies else [],
                    notices=["Discord"], formats=8, delays=1, releases=2, queue=self.queue[ident],
                    searches=self.paused[ident] is None, pausedAt=self.paused[ident], mayPause=self.may(ident, "pause-search"))

    def plans(self):
        out = []
        for lib in self.libraries:
            base = dict(library=lib["id"], name=lib["name"], kind=lib["kind"], mode="off", liveSource="none", dailyLimit=50, repeatHours=72,
                        upgrades=True, replaceMode="off", replaceLimit=35, keepDays=None, revision=0, problem=self.reading,
                        counts=dict(monitored=0, read=0, missing=0, upgrades=0, trial=0))
            base.update(self.schedule.get(lib["id"], {}))
            n = len(self.copied.get(lib["id"], ()))
            trial = n // 50 if base["mode"] == "trial" else 0
            base["counts"] = dict(monitored=n, read=n, missing=n // 40, upgrades=n // 6, trial=trial, replacing=trial // 3)
            out.append(base)
        return {"libraries": out, "sources": ["prowlarr"], "canReplace": self.may("placement", "replace-import"), "canDelete": False}

    def transfer(self, body):
        target, manager = body["target"], body.get("manager")
        here = self.copied.setdefault(target, set())
        if body.get("restore"):
            row = next(r for r in self.receipts if r["id"] == body["restore"])
            if not body.get("confirm"):
                return 200, dict(target=target, revision=f"undo-{row['id']}", titles=row["ids"], before=[], after=[])
            assert body["beside"] is True and body["confirm"] == f"undo-{row['id']}"
            assert self.schedule.get(target, {}).get("mode") in ("off", "trial"), "taken back while Singularr searches"
            here.difference_update(row["ids"])
            self.receipts.remove(row)
            return 200, dict(restored=True, titles=row["count"])
        receipts = [dict(id=r["id"], manager=r["manager"], count=r["count"], createdAt="2026-12-30T10:00:00Z")
                    for r in self.receipts if r["target"] == target]
        if "titles" not in body:
            items = [dict(t, transferred=t["source"] in here) for t in self.titles[manager]] if manager else []
            return 200, dict(kind="movie", managers=[], receipts=receipts, items=items, profiles=[], choices=[], profile="movies-hd")
        if not body.get("confirm"):
            busy = [s for s in body["titles"] if s in self.busy[manager]]
            go = [s for s in body["titles"] if s not in busy]
            return 200, dict(target=target, revision=f"rev-{len(go)}-{go[0] if go else 0}", sources=go, titles=go,
                             left=[dict(source=s, title=f"Movie {s}", reason="Radarr is downloading or importing it") for s in busy])
        assert body["beside"] is True, "the service keeps working while its choices are copied"
        here.update(body["titles"])
        self.receipts.append(dict(id=len(self.receipts) + 1, target=target, manager=manager, ids=list(body["titles"]), count=len(body["titles"])))
        return 200, dict(receipt=len(self.receipts), titles=len(body["titles"]))

    def __call__(self, route):
        req = route.request
        path, method = urlsplit(req.url).path.removeprefix("/api/v1/"), req.method
        body = json.loads(req.post_data) if req.post_data else {}
        reply = lambda status, data: route.fulfill(status=status, json=data)
        if method != "GET" and not (path == "setup/monitoring-transfer" and not body.get("confirm")):
            self.sent.append((method, path, body))
        if (method, path) in self.fail:
            return reply(*self.fail.pop((method, path)))
        if path.startswith("takeovers/"):
            _, ident, *act = path.split("/")
            if ident not in self.titles:
                return reply(404, dict(title="Not found", detail="This service is not connected."))
            if act == ["scores"]:
                assert method == "GET"
                told = dict(self.scores[ident])
                if told["waiting"]:
                    # Scored again a part at a time.
                    self.scores[ident]["waiting"] = max(0, told["waiting"] - 700)
                return reply(200, told)
            if act:
                if act == ["profiles"]:
                    assert self.policy == "saved", "a policy file takes no profile"
                    if body.get("exact"):
                        self.exact[ident].update(body["profiles"])
                        files = self.scores[ident]["files"]
                        self.scores[ident] = dict(files=files, same=files - 2, lower=1, waiting=files, others=OTHERS[1:2])
                        ours = {"HD-1080p": "movies-hd", "Ultra-HD": "movies-uhd"}
                        return reply(200, dict(version=3, profiles=[dict(name=n, id=ours[n], label=n, changed=True, rules=54) for n in body["profiles"]]))
                    ids = {"HD-1080p": f"from-{ident}-p1", "Ultra-HD": f"from-{ident}-p2"}
                    self.brought[ident].update({n: ids[n] for n in body["profiles"]})
                    return reply(200, dict(version=2, profiles=[dict(name=n, id=ids[n], label=n, changed=True, rules=54) for n in body["profiles"]]))
                if not self.may(ident, "pause-search"):
                    return reply(403, dict(title="Forbidden", detail="Allow this action first."))
                self.paused[ident] = "2026-12-31T12:00:00Z" if act == ["pause"] else None
                return reply(200, dict(ok=True))
            return reply(200, self.outline(ident))
        if path == "libraries" and method == "POST":
            made = dict(id=f"own-{len(self.libraries) + 1}", name=body["choices"]["displayName"], kind=body["kind"], management="native", manager=None,
                        ownerDefined=True, canConfigure=True, profile=body["choices"]["profile"], titles=0, asked=body)
            self.libraries.append(made)
            return reply(200, made)
        if path == "libraries":
            for lib in self.libraries:
                lib["titles"] = len(self.copied.get(lib["id"], ()))
            for lib in self.catalog:
                lib["titles"] = len(self.titles[lib["manager"]]) - sum(len(self.copied.get(l["id"], ())) for l in self.libraries if l["kind"] == lib["kind"])
            return reply(200, dict(libraries=self.catalog + self.libraries, total=len(self.catalog + self.libraries), canCreate=True))
        if path == "libraries/options":
            kind = lambda ident, *ids: dict(managers=[], nativeProfiles=[*ids, *self.brought[ident].values()])
            return reply(200, dict(movie=kind("radarr", "movies-hd", "movies-uhd"), show=kind("sonarr", "shows-hd"),
                                   plexSources=[dict(name="Movies", binding=dict(source="plex", machine="m", section="1", kind="movie"),
                                                     linkedLibrary=None, locations=["/media/movies", "/media/4kmovies"])],
                                   downloadClients=[dict(id="qbittorrent", name="qBittorrent", protocol="torrent", categories=["radarr", "sonarr", "singularr-movies"])],
                                   mounts=[dict(kind="movie", purpose="library", paths=["/storage/movies", "/storage/4kmovies"]),
                                           dict(kind="show", purpose="library", paths=["/storage/shows"])]))
        if path == "acquire/schedules":
            return reply(200, self.plans())
        if path.startswith("acquire/schedules/") and path.endswith("/results"):
            assert method == "GET"
            held = "An Older Movie ({0}) {{tmdb-{0}}} [WEBDL-720p][AAC 2.0][x264]-GRP.mkv"
            return reply(200, dict(library=path.split("/")[2], page=1, more=False, rows=[
                dict(tmdb=n, title=f"An Older Movie {n - 1990}", year=n, season=None, episode=None, edition=None, wanted=True, upgrade=True,
                     files=[held.format(n)], checkedAt="2027-01-01T12:00:00Z", source="collected", outcome="trial", reason="Better quality",
                     release=f"An.Older.Movie.{n}.1080p.BluRay.DDP5.1.x265-GRP", act=None, liveAt=None, liveAgain=None) for n in range(1991, 1998)]))
        if path.startswith("acquire/schedules/"):
            self.schedule[path.split("/")[-1]] = {**body, "revision": body["revision"] + 1}
            return reply(200, dict(ok=True))
        if path == "acquire/title-exclusions/import":
            return reply(200, dict(added=12, unmatched=[]))
        if path == "profiles":
            own = [dict(id=i, label=n) for ident in self.brought for n, i in self.brought[ident].items()]
            return reply(200, dict(source=dict(kind=self.policy), profiles=[dict(id="movies-hd", label="HD movies"), dict(id="movies-uhd", label="4K movies"), dict(id="shows-hd", label="HD shows"), *own]))
        if path == "setup/monitoring-transfer":
            return reply(*self.transfer(body))
        if path in ("indexers", "indexer-accounts", "release-inbox/sources"):
            return reply(200, [])
        if method == "PATCH" and path.startswith("integrations/"):
            for a in self.service(path.split("/")[1])["actions"]:
                a["access"] = body["actions"].get(a["id"], a["access"])
            return reply(200, dict(ok=True))
        if method != "GET":
            return reply(200, dict(ok=True))
        return reply(200, self.answers.get(path, {}))


class OwnWork:
    """What a connected service does by itself, as the server answers it: its parts go off and come back on again.
    A part is (id, name, on, also)."""

    def __init__(self, action, *parts):
        self.action, self.parts = action, [dict(zip(("id", "name", "on", "also"), p)) for p in parts]
        self.kept, self.calls = [], []

    def working(self):
        return any(p["on"] for p in self.parts)

    def view(self, ident, may):
        return dict(service=ident, action=self.action, mayPause=may, parts=self.parts, kept=[p["name"] for p in self.kept],
                    pausedAt="2026-12-31T12:00:00Z" if self.kept else None)

    def answer(self, ident, name, may, method, what, body):
        assert (method, what) in (("GET", "work"), ("POST", "pause"), ("POST", "resume")), (method, what)
        if what != "work" and not may:
            return 403, dict(title="Forbidden", detail=f"Give Singularr the permission in {name} first.")
        if what == "pause":
            assert body["parts"] and all(any(p["id"] == i and p["on"] for p in self.parts) for i in body["parts"]), body
            off = [p for p in self.parts if p["id"] in body["parts"]]
            self.kept += off
            self.calls.append(("off", [p["id"] for p in off]))
            for p in off:
                p["on"] = False
        if what == "resume":
            if not self.kept:
                return 400, dict(title="Nothing to turn on", detail=f"Singularr did not turn anything off in {name}. Turn it on there.")
            self.calls.append(("on", [p["id"] for p in self.kept]))
            for p in self.kept:
                p["on"] = True
            self.kept = []
        return 200, self.view(ident, may)


def step(page, ident):
    return page.locator(f'.tk-step[data-step="{ident}"]')


def state(page, ident, value):
    expect(step(page, ident)).to_have_attribute("data-state", value)


def agree(page, verb):
    dialog = page.get_by_role("dialog")
    dialog.get_by_role("button", name=verb, exact=True).click()
    expect(dialog).to_have_count(0)


def ends(page, text):
    """The run is over and says so; the heading has the focus, so a keyboard goes on from the top."""
    expect(page.locator(".tk-said > p")).to_have_text(text, timeout=20000)
    expect(page.locator(".tk-head h2")).to_be_focused()


def offered(browser, base, width):
    """Any page says once that Radarr's job can move; Services keeps saying it until "Not now"."""
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.goto(base + "/?view=home")
    toast = page.locator(".mq-toast")
    expect(toast).to_contain_text("Radarr is connected. Singularr can take your movies over from it.")
    expect(toast.get_by_role("link", name="See how")).to_have_attribute("href", re.compile(r"view=takeover&from=radarr$"))
    toast.get_by_role("button", name="Close").click()
    expect(toast).to_have_count(0)
    page.reload()
    expect(page.locator("body")).to_have_attribute("data-ready", "1")
    expect(toast).to_have_count(0)
    page.goto(base + SERVICES)
    offers = page.locator(".tk-offer [data-offer]")
    # Two share one line, which leads to the page with the way in to each. One alone leads to its guide.
    expect(offers).to_have_count(1)
    expect(offers).to_contain_text("Radarr and Sonarr do jobs Singularr can do itself.")
    expect(offers.get_by_role("link", name="See who does what")).to_be_visible()
    page.evaluate("localStorage.setItem('mq:takeover:later', JSON.stringify(['radarr']))")
    page.reload()
    expect(offers).to_contain_text("Sonarr does your shows.")
    offers.get_by_role("link", name="See how").click()
    expect(page.get_by_role("heading", name="Take over shows from Sonarr")).to_be_visible()
    page.goto(base + SERVICES)
    page.get_by_role("button", name="Not now: Sonarr").click()
    expect(offers).to_have_count(0)
    page.reload()
    expect(page.locator(".sv-rows [data-pick]").first).to_be_visible()
    expect(offers).to_have_count(0)
    # The same way from the page that says who does what, where "Not now" changes nothing.
    page.goto(base + SERVICES + "&view=paths")
    link = page.locator('.jb-row[data-job="movies"] .jb-change').get_by_role("link", name=re.compile("^Switch to Singularr"))
    link.click()
    expect(page.get_by_role("heading", name="Take over movies from Radarr")).to_be_visible()
    assert not world.sent, world.sent
    assert not errors, errors
    page.close()


def whole_way(browser, base, width, theme):
    """From a connected Radarr to Singularr doing the movies, and back, through the guide alone."""
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + GUIDE + "radarr")
    for ident, value in (("connect", "done"), ("bring", "now"), ("trial", "later"), ("switch", "later"), ("back", "later")):
        state(page, ident, value)
    bring = step(page, "bring")
    for text in ("1,200 movies", "12 exclusions", "1 import list", "custom formats and points", "1 delay profile", "Discord"):
        expect(bring).to_contain_text(text)
    # What the new library would be is worked out from what is connected: folders, the media server's own, the profiles.
    # Radarr's own quality profiles come along, rules and points, unless a person chooses one of Singularr instead.
    expect(bring.locator(".tk-into > p").first).to_contain_text("Movies · /storage/movies and /storage/4kmovies · HD-1080p, as in Radarr")
    expect(page.get_by_label("Singularr profile for Ultra-HD")).to_have_value("+Ultra-HD")
    expect(page.get_by_label("Singularr profile for HD-1080p")).to_have_value("")
    left = bring.locator(".tk-left")
    left.locator("summary").click()
    for text in ("2 things in them cannot come over", "Moon phase", "-25 points", "Unknown specification", "Singularr has no such quality"):
        expect(left).to_contain_text(text)
    no_sideways(page)
    save(page, "takeover-1-read", width, theme)
    page.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "Copied. Radarr was not changed, and the trial is running.")
    made = world.libraries[0]["asked"]
    assert made["downloadCategory"] == "singularr-movies" and made["choices"]["mode"] == "native", made
    assert [d["plexFolder"] for d in made["destinations"]] == ["/media/movies", "/media/4kmovies"], made
    assert len(world.copied["own-1"]) == 1198 and world.paused["radarr"] is None
    assert [b for _, p, b in world.sent if p == "takeovers/radarr/profiles"] == [dict(profiles=["HD-1080p", "Ultra-HD"])]
    assert made["choices"]["profile"] == "from-radarr-p1", made
    assert all(b["profiles"] == {"Ultra-HD": "from-radarr-p2"} for _, p, b in world.sent if p == "setup/monitoring-transfer")
    for ident, value in (("bring", "done"), ("scores", "done"), ("trial", "open"), ("switch", "now"), ("back", "open")):
        state(page, ident, value)
    expect(step(page, "bring")).to_contain_text("1,198 movies copied to Movies")
    expect(step(page, "scores")).to_contain_text("All 1,140 files score the same here")
    expect(step(page, "switch").locator("[data-replace]")).to_be_checked()
    expect(step(page, "trial")).to_contain_text("Singularr notes what it would take and sends nothing")
    swaps = step(page, "trial").locator(".tk-swaps")
    expect(swaps).to_contain_text("5 of the 7 files it would replace")
    expect(swaps.locator("tbody tr")).to_have_count(5)
    expect(swaps.locator("tbody tr").first).to_contain_text("[WEBDL-720p]")
    expect(swaps.locator("tbody tr").first).to_contain_text("1080p.BluRay")
    expect(page.locator("[data-jobs-line]")).to_have_text("Singularr does 1 of 9 jobs here")
    switch = step(page, "switch")
    expect(switch).to_contain_text("2 movies not copied yet")
    for text in ("send downloads to qBittorrent", "place finished files in the library", "tell Plex about new files", "turn Radarr's own searching off and on"):
        expect(switch.locator(".tk-allow")).to_contain_text(text)
    switch.get_by_role("button", name="See why").click()
    dialog = page.get_by_role("dialog")
    expect(dialog).to_contain_text("Radarr is downloading or importing it")
    expect(dialog).to_contain_text("Movie 7 and Movie 8")
    dialog.get_by_role("button", name="Close").last.click()
    no_sideways(page)
    save(page, "takeover-2-trial", width, theme)
    # Radarr is done with the two, and the switch brings them along.
    world.busy["radarr"].clear()
    world.queue["radarr"] = 0
    switch.get_by_role("button", name="Switch to Singularr").click()
    agree(page, "Switch to Singularr")
    ends(page, "Singularr does the movies now.")
    for ident, value in (("bring", "done"), ("trial", "done"), ("switch", "done"), ("back", "open")):
        state(page, ident, value)
    saved = world.schedule["own-1"]
    assert (saved["mode"], saved["replaceMode"], saved["keepDays"]) == ("on", "auto", 7), saved
    assert world.paused["radarr"] and len(world.copied["own-1"]) == 1200
    assert world.may("qbittorrent", "grab") and world.may("placement", "replace-import") and world.may("plex", "scan")
    # The count of the jobs beside the views follows, without a reload.
    expect(page.locator("[data-jobs-line]")).to_have_text("Singularr does 2 of 9 jobs here")
    save(page, "takeover-3-done", width, theme)
    # And back: what was copied is taken back first, then Radarr searches again as it did.
    page.get_by_role("button", name="Give it back to Radarr").click()
    agree(page, "Give it back")
    ends(page, "Radarr does the movies again.")
    assert world.schedule["own-1"]["mode"] == "off" and not world.copied["own-1"] and world.paused["radarr"] is None
    state(page, "bring", "now")
    assert not errors, errors
    page.close()


def stops_and_goes_on(browser, base, width):
    """A part that fails stops the run and says why; what was done stays, a reload knows it, and the same button goes on."""
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.goto(base + GUIDE + "radarr")
    world.fail[("POST", "acquire/title-exclusions/import")] = (502, dict(title="Radarr", detail="Radarr did not answer."))
    # One of its profiles becomes one of Singularr, the other comes over as it is.
    page.get_by_label("Singularr profile for Ultra-HD").select_option("movies-uhd")
    page.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "Stopped. What is ticked below is done and stays.")
    rows = page.locator(".tk-said .tk-run li")
    expect(rows).to_have_count(5)
    assert [rows.nth(n).get_attribute("data-state") for n in range(5)] == ["done", "done", "failed", "waiting", "waiting"]
    expect(rows.nth(0)).to_contain_text("54 rules and their points")
    expect(rows.nth(2)).to_contain_text("Radarr did not answer.")
    assert len(world.libraries) == 1 and not world.copied.get("own-1")
    page.reload()
    expect(page.get_by_label("Library", exact=True)).to_have_value("own-1")
    page.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "Copied. Radarr was not changed, and the trial is running.")
    assert len(world.libraries) == 1, "no second library after a stop"
    # A switch that stops once Radarr is quiet: nobody searches, and the page says so and offers both ways on.
    world.fail[("PUT", "acquire/schedules/own-1")] = (409, dict(title="Changed", detail="The schedule was changed meanwhile."))
    step(page, "switch").get_by_role("button", name="Switch to Singularr").click()
    agree(page, "Switch to Singularr")
    ends(page, "Stopped. What is ticked below is done and stays.")
    expect(page.locator(".tk-said")).to_contain_text("The schedule was changed meanwhile.")
    page.reload()
    expect(step(page, "switch").locator(".tk-note")).to_contain_text("Radarr's own searching is off since")
    page.get_by_role("button", name="Turn Radarr's searching on again").click()
    ends(page, "Radarr searches by itself again.")
    assert world.paused["radarr"] is None
    # Singularr that has not read the folders does not search: the switch waits and says for what.
    world.reading = "This library's folders are being read for the first time. Searches start when that is done."
    page.reload()
    expect(step(page, "switch").locator('[data-check="read"]')).to_contain_text("read for the first time")
    expect(step(page, "switch").get_by_role("button", name="Switch to Singularr")).to_be_disabled()
    world.reading = None
    step(page, "switch").get_by_role("button", name="Read again").click()
    expect(step(page, "switch").get_by_role("button", name="Switch to Singularr")).to_be_enabled()
    assert not errors, errors
    page.close()


def scores_as_there(browser, base, width, theme):
    """Files with other points here: the guide says so before the switch, leaves replacing off, and takes the service's
    points over into the profiles that are there."""
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + GUIDE + "radarr")
    state(page, "scores", "later")
    page.locator(".tk-into details summary").click()
    page.locator('.tk-into [data-set="profile"]').select_option("movies-hd")
    page.get_by_label("Singularr profile for HD-1080p").select_option("")
    page.get_by_label("Singularr profile for Ultra-HD").select_option("movies-uhd")
    world.scores["radarr"] = dict(files=1140, same=595, lower=500, waiting=0, others=OTHERS)
    page.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "Copied. Radarr was not changed, and the trial is running.")
    state(page, "scores", "now")
    scores = step(page, "scores")
    expect(scores).to_contain_text("Of 1,140 files, 500 have fewer points here and 45 more")
    rows = scores.locator(".tk-scores tbody tr")
    expect(rows).to_have_count(2)
    expect(rows.nth(0)).to_contain_text("The same rules with other points")
    for text in ("1,700", "1,300"):
        expect(rows.nth(0)).to_contain_text(text)
    expect(rows.nth(1)).to_contain_text("Opus and AMZN only in Radarr. 5.1 only in Singularr")
    switch = step(page, "switch")
    expect(switch.locator('[data-check="scores"]')).to_contain_text("500 files have fewer points here than in Radarr")
    expect(switch.locator("[data-replace]")).not_to_be_checked()
    expect(switch.get_by_role("button", name="Switch to Singularr")).to_be_enabled()
    no_sideways(page)
    save(page, "takeover-scores-1-differ", width, theme)
    scores.get_by_role("button", name="Take Radarr's points over exactly").click()
    agree(page, "Take them over")
    ends(page, "1,138 of 1,140 files score as in Radarr now.")
    assert [b for _, p, b in world.sent if p == "takeovers/radarr/profiles"] == [dict(profiles=["HD-1080p", "Ultra-HD"], exact=True)]
    # What is left cannot be taken over: the guide says why, and has no button for it.
    state(page, "scores", "open")
    expect(scores).to_contain_text("Of 1,140 files, 1 has fewer points here and 1 more")
    expect(scores).to_contain_text("rules that cannot come over")
    expect(scores.locator(".tk-left summary")).to_contain_text("2 things in them cannot come over")
    expect(scores.get_by_role("button", name="Take Radarr's points over exactly")).to_have_count(0)
    save(page, "takeover-scores-2-left", width, theme)
    # So few do not speak against replacing by itself.
    expect(switch.locator("[data-replace]")).to_be_checked()
    switch.get_by_role("button", name="Switch to Singularr").click()
    agree(page, "Switch to Singularr")
    ends(page, "Singularr does the movies now.")
    assert world.schedule["own-1"]["replaceMode"] == "auto", world.schedule
    # The answer is missing: nothing is claimed.
    world.fail[("GET", "takeovers/radarr/scores")] = (502, dict(title="Radarr"))
    page.reload()
    expect(scores).to_contain_text("Not compared")
    assert not errors, errors
    page.close()


def leaves_and_returns(browser, base, width):
    """A copy goes on while another view is open, and the guide shows it on return."""
    world = Installation()
    held = []
    def api(route):
        body = json.loads(route.request.post_data) if route.request.post_data else {}
        if route.request.url.endswith("monitoring-transfer") and body.get("confirm") and not held:
            held.append(route)
            return None
        return world(route)
    page, errors = open_page(browser, width, api)
    page.goto(base + GUIDE + "radarr")
    page.get_by_role("button", name="Copy and start the trial").click()
    expect(page.locator('.tk-run li[data-state="running"]')).to_contain_text("Copy the movies and what you follow")
    page.wait_for_function("() => true")
    page.evaluate("MQ.hash.set({view:'paths', from:null})")
    expect(page.locator("[data-jobs-summary]")).to_be_visible()
    page.evaluate("MQ.hash.set({view:'takeover', from:'radarr'})")
    expect(page.locator(".tk-run li")).to_have_count(5)
    while not held:
        page.wait_for_timeout(50)
    world(held[0])
    ends(page, "Copied. Radarr was not changed, and the trial is running.")
    assert len(world.copied["own-1"]) == 1198
    assert not errors, errors
    page.close()


def shows(browser, base, width):
    """Sonarr's shows, ten at a time, into a library without a media server section."""
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.goto(base + GUIDE + "sonarr")
    expect(step(page, "bring")).to_contain_text("23 shows")
    page.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "Copied. Sonarr was not changed, and the trial is running.")
    sizes = [len(b["titles"]) for _, p, b in world.sent if p == "setup/monitoring-transfer"]
    assert sizes == [10, 10, 3], sizes
    assert world.libraries[0]["asked"]["plexSource"] is None and world.libraries[0]["asked"]["destinations"] == [
        dict(root="/storage/shows", relative="", plexFolder=None)], world.libraries[0]
    assert not errors, errors
    page.close()


def from_a_file(browser, base, width):
    """An installation that reads its quality profiles from a file takes none over and says so."""
    world = Installation()
    world.policy = "file"
    page, errors = open_page(browser, width, world)
    page.goto(base + GUIDE + "radarr")
    expect(step(page, "bring").locator(".tk-match")).to_contain_text("reads its quality profiles from a file")
    expect(page.get_by_label("Singularr profile for Ultra-HD")).to_have_value("movies-uhd")
    expect(page.locator('.tk-match option[value^="+"]')).to_have_count(0)
    page.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "Copied. Radarr was not changed, and the trial is running.")
    assert not world.brought["radarr"] and not errors, errors
    page.close()


def not_there(browser, base, width):
    """A service that is not connected, and one that does not answer: each says what to do."""
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.goto(base + GUIDE + "nothing")
    expect(page.get_by_role("heading", name="Nothing to take over here")).to_be_visible()
    world.fail[("GET", "takeovers/radarr")] = (502, dict(title="Radarr", detail="Radarr did not answer: connection refused."))
    page.evaluate("MQ.hash.set({from:'radarr'})")
    expect(page.get_by_role("heading", name="Radarr could not be read")).to_be_visible()
    expect(page.locator(".tk-head")).to_contain_text("connection refused")
    page.get_by_role("button", name="Try again").click()
    expect(page.get_by_role("heading", name="Take over movies from Radarr")).to_be_visible()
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
                    scores_as_there(browser, base, width, theme)
                print(width, "takeover passed in both themes", flush=True)
            for case in (offered, stops_and_goes_on, leaves_and_returns, shows, from_a_file, not_there):
                case(browser, base, widths[0])
                print(case.__name__.replace("_", " "), "passed", flush=True)
            browser.close()
        server.shutdown()
