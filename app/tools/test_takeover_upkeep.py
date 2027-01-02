"""The guides for the smaller jobs: subtitles from Bazarr, the library cleanup from Maintainerr, the download cleanup from
Cleanuparr and the play history from Tautulli, each from the connected service to the way back.

A disposable installation answers as the server does and keeps what the page changes. The switch turns off in the service
what Singularr does from then on, part by part as chosen, and the way back turns it on again there.
"""
import json
import os
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import home_answer, job_answers, replies, workspace_rows
from test_desktop_navigation import SIZES
from test_management_paths import QuietFiles, QuietServer
from test_native_first import no_sideways, open_page
from test_takeover import GUIDE, SERVICES, OwnWork, agree, ends, save, state, step

WISH = lambda language, form="full": dict(language=language, form=form)
RULE = dict(active=True, kind="show", conditions=[], action="Delete", removes=True, reason=None, requested=False, idleDays=None,
            waitDays=3, leftOut=[], waiting=0)


class Installation:
    """Singularr manages Movies and Shows. Bazarr, Maintainerr, Cleanuparr and Tautulli still do their jobs beside it."""

    def __init__(self):
        self.answers = replies()
        self.sent = []
        self.silent = set()
        act = lambda *ids: [dict(id=i, label=i, access="read") for i in ids]
        rows = self.answers["integrations"]["integrations"]
        rows[:] = [i for i in rows if i["id"] in ("plex", "tautulli", "qbittorrent", "prowlarr")]
        for i in rows:
            i["actions"] = act("remove-download") if i["id"] == "qbittorrent" else []
            i["source"] = "saved" if i["id"] == "tautulli" else i["source"]
        for ident, name, group in (("bazarr", "Bazarr", "upkeep"), ("maintainerr", "Maintainerr", "upkeep"), ("cleanuparr", "Cleanuparr", "upkeep"),
                                   ("opensubtitles", "OpenSubtitles.com", "subtitles"), ("placement", "Placement worker", "placement")):
            rows.append(dict(rows[0], id=ident, type=ident, group=group, name=name, role=name, detail="Online", counts={}, source="saved",
                             actions=act(*dict(opensubtitles=["download-subtitles"], placement=["write-subtitles", "delete-files"]).get(ident, ["pause-work"]))))
        self.answers["workspace"]["integrations"] = workspace_rows([i for i in rows if i["id"] != "placement"])
        self.answers["home"] = home_answer()
        self.libraries = [dict(id="films", name="Movies", kind="movie", management="native", manager=None, titles=900),
                          dict(id="tv", name="Shows", kind="show", management="native", manager=None, titles=40)]
        self.answers["libraries"] = dict(libraries=self.libraries, total=2)
        self.answers.update(job_answers(self.libraries))
        base = lambda l: dict(library=l["id"], name=l["name"], kind=l["kind"], revision=0, mode="off", linked=True, problem=None, passedAt=None)
        self.subtitles = [dict(base(l), wanted=[], embedded="any", least=50, machine=False, ai=False, timing=True, upgradeDays=0, dailyLimit=20, whisper="off",
                               counts=dict(videos=900, read=900, missing=0, waiting=0, trial=0, taken=0, downloads=0)) for l in self.libraries]
        self.retention = [dict(base(l), scope="everything", watchedDays=None, unplayedDays=None, noticeDays=14, dailyLimit=5, keepDays=7,
                               counts=dict(leaving=0, leavingBytes=0, waiting=0, kept=0, removed=0, removedBytes=0, today=0)) for l in self.libraries]
        self.kept = []
        self.downloads = dict(giveUp=False, giveUpHours=12, removeFailed=False, removeFinished=False, seedDays=7, seedRatio=0)
        self.plays = dict(there=5200, here=1300, since="2023-02-01T00:00:00Z", wholeAt=None)
        self.working = dict(bazarr=True, maintainerr=True, cleanuparr=True)
        self.work = dict(
            bazarr=OwnWork("pause-work", ("opensubtitlescom", "OpenSubtitles.com", True, None), ("whisperai", "Whisper", True, None), ("podnapisi", "Podnapisi", True, None)),
            maintainerr=OwnWork("pause-work", ("1", "Friend requests, watched", True, "Its collection on the media server goes"), ("2", "Never played", True, None),
                                ("3", "Low ratings", True, None)),
            cleanuparr=OwnWork("pause-work", ("queue_cleaner", "Failed, stalled and slow downloads", True, None),
                               ("download_cleaner", "Finished downloads", True, "Singularr has nothing like: dead torrents")))
        self.plans = dict(
            bazarr=dict(subtitles=dict(upgradeDays=None, embedded="text", sources=["OpenSubtitles.com", "Whisper", "Podnapisi"], scopes=[
                dict(kind="movie", working=True, least=80, missing=105, without=3, profiles=[
                    dict(name="English", titles=880, wants=[WISH("en")]), dict(name="Spanish too", titles=17, wants=[WISH("en"), WISH("es", "sdh")])]),
                dict(kind="show", working=True, least=65, missing=80, without=0, profiles=[dict(name="English", titles=40, wants=[WISH("en")])])])),
            maintainerr=dict(removals=dict(kept=[dict(serverItem="1", tmdb=603), dict(serverItem="2", tmdb=604)], rules=[
                dict(RULE, id="1", name="Friend requests, watched", conditions=["Requested by somebody", "Watched by who asked"], reason="watched", requested=True, waiting=1),
                dict(RULE, id="2", name="Never played", conditions=["Requested by somebody", "Not played for 120 days"], reason="unplayed", requested=True, idleDays=120, waitDays=7),
                dict(RULE, id="3", name="Low ratings", kind="movie", conditions=["Rated below 5"], leftOut=["Rated below 5"], reason="unplayed", idleDays=90)])),
            cleanuparr=dict(downloads=dict(seedHours=60, seedRatio=1.5, jobs=[
                dict(id="finished", name="Finished downloads", working=True, detail="After 60 hours or a ratio of 1.5", shared=True),
                dict(id="failed", name="Failed imports", working=True, detail="After 3 strikes", shared=True),
                dict(id="stalled", name="Stalled downloads", working=False, detail="", shared=True),
                dict(id="malware", name="Malware blocker", working=True, detail="On", shared=False),
                dict(id="slow", name="Slow downloads", working=False, detail="", shared=False)])),
            tautulli={})

    def service(self, ident):
        return next(i for i in self.answers["integrations"]["integrations"] if i["id"] == ident)

    def may(self, ident, action):
        return any(a["id"] == action and a["access"] == "act" for a in self.service(ident)["actions"])

    def settings(self):
        out = dict(self.answers["settings"])
        fields = [dict(key=f"integrations.downloads.{k}", label=k, type="bool", value=v, source="database") for k, v in self.downloads.items()]
        out["sections"] = out["sections"] + [dict(id="downloads-cleanup", label="Downloads", summary="", panels=[], groups=[dict(id="cleanup", label="Cleanup", fields=fields)])]
        return out

    def plan(self, ident):
        empty = dict(working=self.working.get(ident, False), subtitles=None, removals=None, downloads=None)
        mine = ident == "maintainerr"
        return dict(service=ident, name=self.service(ident)["name"], kind=ident, plan={**empty, **self.plans[ident]},
                    plays=self.plays if ident == "tautulli" else None,
                    lately=None if ident == "tautulli" else [dict(at="2026-12-31T20:00:00Z", when=None, title="The Matrix", what="Downloaded an English subtitle", trial=False)],
                    kept=[dict(kind="movie", tmdbId=603, title="The Matrix", year=1999)] if mine else [], keptUnknown=1 if mine else 0)

    def schedule(self, rows, ident, body):
        row = next(r for r in rows if r["library"] == ident)
        if body["revision"] != row["revision"]:
            return 409, dict(title="Changed", detail="The rules were changed meanwhile. Read them again.")
        assert set(body) <= set(row), set(body) - set(row)
        row.update(body, revision=row["revision"] + 1)
        on = row["mode"] != "off"
        row["counts"].update(dict(missing=110, trial=12 if row["mode"] == "trial" else 0) if rows is self.subtitles
                             else dict(leaving=2 if on else 0, leavingBytes=9_000_000_000 if on else 0, kept=len(self.kept)))
        return 200, dict(ok=True)

    def __call__(self, route):
        req = route.request
        path, method = urlsplit(req.url).path.removeprefix("/api/v1/"), req.method
        body = json.loads(req.post_data) if req.post_data else {}
        reply = lambda status, data: route.fulfill(status=status, json=data)
        if method != "GET":
            self.sent.append((method, path, body))
        if path == "takeovers":
            return reply(200, [dict(service=k, kind=k, working=None if k in self.silent else v) for k, v in self.working.items()
                               if any(i["id"] == k for i in self.answers["integrations"]["integrations"])])
        if path.startswith("takeovers/"):
            _, ident, what = path.split("/")
            if ident in self.silent:
                return reply(502, dict(title="No answer", detail=f"{ident.capitalize()} did not answer. Check its connection and try again."))
            if what == "plan" and method == "GET":
                return reply(200, self.plan(ident))
            status, data = self.work[ident].answer(ident, self.service(ident)["name"], self.may(ident, "pause-work"), method, what, body)
            self.working[ident] = self.work[ident].working()
            return reply(status, data)
        if path == "acquire/subtitles/schedules":
            return reply(200, dict(libraries=self.subtitles, canDownload=self.may("opensubtitles", "download-subtitles"), canWrite=self.may("placement", "write-subtitles"),
                                   canMake=False, canTranslate=False, whisperNeeds="Connect Whisper first.", aiNeeds="Connect an AI service first.",
                                   provider=dict(needs=None, problem=None, remaining=940, allowed=1000, resetsAt=None, holdUntil=None)))
        if path.startswith("acquire/subtitles/schedules/"):
            return reply(*self.schedule(self.subtitles, path.split("/")[-1], body))
        if path == "acquire/retention":
            return reply(200, dict(libraries=self.retention, canDelete=self.may("placement", "delete-files")))
        if path.startswith("acquire/retention/"):
            _, _, ident, *keep = path.split("/")
            if keep:
                self.kept.append((ident, body["kind"], body["tmdb"]))
                return route.fulfill(status=204, body="")
            return reply(*self.schedule(self.retention, ident, body))
        if path == "settings" and method == "PATCH":
            for key, value in body["values"].items():
                self.downloads[key.removeprefix("integrations.downloads.")] = value
            return reply(200, dict(ok=True))
        if path == "settings":
            return reply(200, self.settings())
        if path == "service-connections/tautulli":
            if method == "DELETE":
                assert body == dict(revision=4), body
                rows = self.answers["integrations"]["integrations"]
                rows[:] = [i for i in rows if i["id"] != "tautulli"]
                return reply(200, dict(connected=False, revision=5))
            return reply(200, dict(connected=True, revision=4))
        if method == "PATCH" and path.startswith("integrations/"):
            for a in self.service(path.split("/")[1])["actions"]:
                a["access"] = body["actions"].get(a["id"], a["access"])
            return reply(200, dict(ok=True))
        if path in ("indexers", "indexer-accounts", "release-inbox/sources"):
            return reply(200, [])
        if method != "GET":
            return reply(200, dict(ok=True))
        return reply(200, self.answers.get(path, {}))


def steps(page, *states):
    for ident, value in zip(("connect", "bring", "trial", "switch", "back"), states):
        state(page, ident, value)


def job(page, ident):
    return page.locator(f'.jb-row[data-job="{ident}"]')


def subtitles(browser, base, width, theme):
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + GUIDE + "bazarr")
    expect(page.get_by_role("heading", name="Take over subtitles from Bazarr")).to_be_visible()
    steps(page, "done", "now", "later", "later", "later")
    bring = step(page, "bring")
    for text in ("Movies: English", "at least 80 of 100", "105 files without one", "text ones count", "940 downloads left today", "Podnapisi", "3 titles"):
        expect(bring).to_contain_text(text)
    # Two language lists for movies, one for shows: a choice stands only where there is one.
    expect(bring.locator("select")).to_have_count(1)
    bring.get_by_label("Languages for movies").select_option("1")
    expect(bring).to_contain_text("Movies: English and Spanish with sound captions")
    expect(bring.get_by_label("Languages for movies")).to_be_focused()
    no_sideways(page)
    save(page, "bazarr-1-read", width, theme)
    bring.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "The trial is running. Bazarr was not changed.")
    films, tv = world.subtitles
    assert (films["mode"], films["wanted"], films["embedded"], films["least"], films["upgradeDays"], films["whisper"]) == (
        "trial", [WISH("en"), WISH("es", "sdh")], "text", 80, 0, "off"), films
    assert (tv["wanted"], tv["least"], tv["dailyLimit"], tv["timing"]) == ([WISH("en")], 65, 20, True), tv
    steps(page, "done", "done", "open", "now", "open")
    expect(step(page, "trial").locator(".tk-counts")).to_contain_text("185")
    switch = step(page, "switch")
    # Every source of Bazarr goes off with the switch, unless a person leaves one on. Nothing is asked for twice.
    offs = switch.get_by_role("group", name="Turn off in Bazarr")
    expect(offs.locator("input:checked")).to_have_count(3)
    expect(offs).to_contain_text("Singularr does not search this one")
    for text in ("download subtitles from OpenSubtitles.com", "write subtitles beside your videos", "turn Bazarr's own work off, and on again on the way back"):
        expect(switch.locator(".tk-allow")).to_contain_text(text)
    for box in offs.locator("input").all():
        box.uncheck()
    expect(offs.locator("input").last).to_be_focused()
    expect(switch.locator(".tk-allow")).not_to_contain_text("turn Bazarr's own work off")
    for box in offs.locator("input").all()[:2]:
        box.check()
    save(page, "bazarr-2-trial", width, theme)
    assert not world.work["bazarr"].calls
    switch.get_by_role("button", name="Switch to Singularr").click()
    expect(page.get_by_role("dialog")).to_contain_text("OpenSubtitles.com and Whisper go off in Bazarr.")
    agree(page, "Switch to Singularr")
    ends(page, "Singularr fetches the subtitles now. Bazarr goes on with: Podnapisi.")
    assert [r["mode"] for r in world.subtitles] == ["on", "on"] and world.may("placement", "write-subtitles") and not world.may("placement", "delete-files")
    assert world.work["bazarr"].calls == [("off", ["opensubtitlescom", "whisperai"])], world.work["bazarr"].calls
    # Singularr does its job before the old one stops: no time without either.
    order = [p for m, p, _ in world.sent if m in ("PUT", "POST")][-3:]
    assert order[-1] == "takeovers/bazarr/pause" and order[0].startswith("acquire/subtitles/schedules/"), order
    # What was left on there is said, with a button for it.
    steps(page, "done", "done", "done", "now", "open")
    expect(switch.locator('[data-check="off"]')).to_contain_text("Bazarr still does this by itself, so both could fetch the same one.")
    switch.get_by_role("button", name="Turn it off in Bazarr").click()
    ends(page, "Podnapisi is off in Bazarr.")
    steps(page, "done", "done", "done", "done", "open")
    # The way back turns on there what Singularr turned off, before Singularr stops.
    expect(step(page, "back")).to_contain_text("Singularr first turns on again in Bazarr: OpenSubtitles.com, Whisper and Podnapisi.")
    page.get_by_role("button", name="Give it back to Bazarr").click()
    agree(page, "Give them back")
    ends(page, "Singularr no longer fetches subtitles. Bazarr does again.")
    assert world.work["bazarr"].calls[-1] == ("on", ["opensubtitlescom", "whisperai", "podnapisi"]), world.work["bazarr"].calls
    assert [p for m, p, _ in world.sent if m in ("PUT", "POST")][-3] == "takeovers/bazarr/resume", world.sent[-3:]
    assert [r["mode"] for r in world.subtitles] == ["off", "off"]
    # Somebody stops Bazarr after the switch: the guide still stands, and there is nothing left to do.
    step(page, "bring").get_by_role("button", name="Copy and start the trial").click()
    ends(page, "The trial is running. Bazarr was not changed.")
    switch.get_by_role("button", name="Switch to Singularr").click()
    agree(page, "Switch to Singularr")
    ends(page, "Singularr fetches the subtitles now. Bazarr no longer does this by itself.")
    world.silent.add("bazarr")
    page.reload()
    steps(page, "done", "done", "done", "done", "open")
    expect(step(page, "connect")).to_contain_text("Bazarr does not answer")
    save(page, "bazarr-3-done", width, theme)
    page.get_by_role("button", name="Give it back to Bazarr").click()
    agree(page, "Give them back")
    ends(page, "Singularr no longer fetches subtitles. Check that Bazarr does.")
    assert [r["mode"] for r in world.subtitles] == ["off", "off"]
    # Nothing here and nobody there: the page says what to check.
    expect(page.get_by_role("heading", name="Bazarr could not be read")).to_be_visible()
    assert not errors, errors
    page.close()


def cleanup(browser, base, width, theme):
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + GUIDE + "maintainerr")
    expect(page.get_by_role("heading", name="Take over the cleanup from Maintainerr")).to_be_visible()
    bring = step(page, "bring")
    rows = bring.locator(".tk-match tbody tr")
    expect(rows).to_have_count(3)
    for n, words in enumerate(("Comes over", "Comes over", "Stays there")):
        expect(rows.nth(n).locator("[data-comes]")).to_contain_text(words)
    expect(rows.nth(2)).to_contain_text("Singularr has nothing like: Rated below 5")
    expect(bring).to_contain_text("Maintainerr never removes The Matrix. Singularr keeps it too. 1 more title it keeps is not in a library here.")
    # Movies have no rule that comes over, so they start unchosen; the shows' two rules make one set of numbers.
    expect(bring.locator('[data-library="films"]')).not_to_be_checked()
    expect(bring.locator('[data-library="tv"]')).to_be_checked()
    expect(bring.locator(".tk-rule")).to_have_count(1)
    expect(bring.locator(".tk-rule")).to_contain_text("A season leaves 3 days after it was watched or after 127 days without a play.")
    expect(bring.get_by_label("Titles")).to_have_value("requested")
    bring.get_by_label("Days of notice").fill("200")
    bring.get_by_label("Days of notice").press("Tab")
    expect(bring.get_by_label("Days of notice")).to_have_value("7")
    bring.get_by_label("Days of notice").fill("10")
    bring.get_by_label("Days of notice").press("Tab")
    # A library without a rule has to be given one first.
    bring.locator('[data-library="films"]').check()
    expect(bring.get_by_role("button", name="Copy and start the trial")).to_be_disabled()
    films = bring.locator(".tk-rule").first
    films.get_by_label("Days without a play").fill("365")
    films.get_by_label("Days without a play").press("Tab")
    expect(films).to_contain_text("A movie leaves after 365 days without a play.")
    no_sideways(page)
    save(page, "maintainerr-1-read", width, theme)
    bring.get_by_role("button", name="Copy and start the trial").click()
    ends(page, "The trial is running. Maintainerr was not changed.")
    kept = lambda r: (r["mode"], r["scope"], r["watchedDays"], r["unplayedDays"], r["noticeDays"], r["dailyLimit"])
    assert kept(world.retention[1]) == ("trial", "requested", 3, 127, 10, 5), world.retention
    assert kept(world.retention[0]) == ("trial", "everything", None, 365, 14, 5), world.retention
    assert world.kept == [("films", "movie", 603)], world.kept
    steps(page, "done", "done", "open", "now", "open")
    expect(step(page, "trial").locator(".tk-counts")).to_contain_text("On Maintainerr's list")
    save(page, "maintainerr-2-trial", width, theme)
    # The rules that came over go off there. The one Singularr has nothing like goes on.
    offs = step(page, "switch").get_by_role("group", name="Turn off in Maintainerr")
    for n, on in enumerate((True, True, False)):
        expect(offs.locator("input").nth(n)).to_be_checked(checked=on)
    expect(offs).to_contain_text("Its collection on the media server goes")
    expect(offs).to_contain_text("Singularr has nothing like: Rated below 5")
    step(page, "switch").get_by_role("button", name="Switch to Singularr").click()
    dialog = page.get_by_role("dialog")
    expect(dialog).to_contain_text("Movies: everything, after 365 days without a play, at most 5 a day")
    expect(dialog).to_contain_text("4 titles are on the list now, and get their whole notice first")
    agree(page, "Switch to Singularr")
    ends(page, "Singularr does the cleanup now. Maintainerr goes on with: Low ratings.")
    assert [r["mode"] for r in world.retention] == ["on", "on"] and world.may("placement", "delete-files")
    steps(page, "done", "done", "done", "done", "open")
    expect(step(page, "switch")).to_contain_text("Maintainerr goes on with: Low ratings")
    page.get_by_role("button", name="Give it back to Maintainerr").click()
    agree(page, "Give it back")
    ends(page, "Singularr removes nothing more. Maintainerr does again.")
    assert world.work["maintainerr"].calls == [("off", ["1", "2"]), ("on", ["1", "2"])], world.work["maintainerr"].calls
    assert [r["mode"] for r in world.retention] == ["off", "off"]
    assert not errors, errors
    page.close()


def downloads(browser, base, width, theme):
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + GUIDE + "cleanuparr")
    expect(page.get_by_role("heading", name="Take over the download cleanup from Cleanuparr")).to_be_visible()
    bring = step(page, "bring")
    table = bring.locator(".tk-match tbody")
    expect(table.locator("tr")).to_have_count(4)
    expect(table).to_contain_text("Malware blocker")
    expect(table).to_contain_text("Stays with Cleanuparr")
    for key, on in (("giveUp", False), ("removeFailed", True), ("removeFinished", True)):
        expect(bring.locator(f'[data-job="{key}"]')).to_be_checked(checked=on)
    # Sixty hours are three days, and a ratio of 1.5 is the next whole one.
    expect(bring.get_by_label("Days to share")).to_have_value("3")
    expect(bring.get_by_label("Or up to this ratio")).to_have_value("2")
    bring.locator('[data-job="giveUp"]').check()
    expect(bring.get_by_label("Hours without progress")).to_have_value("12")
    no_sideways(page)
    save(page, "cleanuparr-1-read", width, theme)
    # Each cleaner goes off with a job of it that Singularr does.
    offs = step(page, "switch").get_by_role("group", name="Turn off in Cleanuparr")
    expect(offs.locator("input:checked")).to_have_count(2)
    bring.locator('[data-job="removeFinished"]').uncheck()
    expect(offs.locator("input:checked")).to_have_count(1)
    bring.locator('[data-job="removeFinished"]').check()
    expect(offs).to_contain_text("Singularr has nothing like: dead torrents")
    step(page, "switch").get_by_role("button", name="Switch to Singularr").click()
    agree(page, "Switch to Singularr")
    ends(page, "Singularr clears its own downloads now. Cleanuparr no longer does this by itself.")
    assert world.downloads == dict(giveUp=True, giveUpHours=12, removeFailed=True, removeFinished=True, seedDays=3, seedRatio=2), world.downloads
    assert world.may("qbittorrent", "remove-download")
    steps(page, "done", "done", "done", "done", "open")
    expect(step(page, "bring")).to_contain_text("It clears finished, failed and stalled downloads")
    page.get_by_role("button", name="Give it back to Cleanuparr").click()
    agree(page, "Give it back")
    ends(page, "Singularr no longer clears downloads. Cleanuparr does again.")
    assert world.work["cleanuparr"].calls == [(x, ["queue_cleaner", "download_cleaner"]) for x in ("off", "on")], world.work["cleanuparr"].calls
    assert not any(world.downloads[k] for k in ("giveUp", "removeFailed", "removeFinished"))
    assert not errors, errors
    page.close()


def history(browser, base, width, theme):
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + GUIDE + "tautulli")
    steps(page, "done", "now", "done", "later", "open")
    expect(step(page, "bring")).to_contain_text("1,300 of 5,200")
    save(page, "tautulli-1-copying", width, theme)
    world.plays.update(here=5200, wholeAt="2027-01-01T08:00:00Z")
    step(page, "bring").get_by_role("button", name="Read again").click()
    steps(page, "done", "done", "done", "now", "open")
    save(page, "tautulli-2-done", width, theme)
    page.get_by_role("button", name="Disconnect Tautulli").click()
    agree(page, "Disconnect")
    expect(page.locator(".mq-toast")).to_contain_text("Tautulli is disconnected. Singularr keeps the history.")
    expect(page.locator("[data-jobs-summary]")).to_be_visible()
    assert [s for s in world.sent if s[0] == "DELETE"] == [("DELETE", "service-connections/tautulli", dict(revision=4))]
    assert not errors, errors
    page.close()


def parts(browser, base, width, theme):
    """Services and Who does what say what each of them does here, and both lead to the guides."""
    world = Installation()
    page, errors = open_page(browser, width, world)
    page.emulate_media(color_scheme=theme)
    page.goto(base + SERVICES + "&view=paths")
    for ident, name, words in (("subtitles", "Bazarr", "Fetches missing subtitles"), ("cleanup", "Maintainerr", "Removes titles by its own rules"),
                               ("queue", "Cleanuparr", "Clears the download client")):
        expect(job(page, ident).locator(".jb-doer")).to_have_count(1)
        expect(job(page, ident).locator(".jb-doer")).to_contain_text(words)
        expect(job(page, ident)).to_have_attribute("data-who", "external")
        expect(job(page, ident).locator(".jb-change a")).to_have_text("Switch to Singularr")
        expect(job(page, ident).locator(".jb-change a")).to_have_attribute("href", f"#tab=integrations&view=takeover&from={name.lower()}")
    expect(job(page, "plays").get_by_role("link", name="Takeover from Tautulli")).to_be_visible()
    no_sideways(page)
    save(page, "who-small-jobs", width, theme)
    page.goto(base + SERVICES)
    line = lambda ident: page.locator(f'[data-pick="{ident}"] [data-part]')
    for ident, words in (("bazarr", "Fetches missing subtitles"), ("plex", "Plays your library"), ("qbittorrent", "Downloads what was chosen"),
                         ("opensubtitles", "Source of missing subtitles"), ("tautulli", "Read for earlier plays, nothing written")):
        expect(line(ident)).to_have_text(words)
    page.locator('[data-pick="bazarr"]').click()
    panel = page.locator(".sv-inspector")
    expect(panel.locator("[data-part-slot]")).to_contain_text("Fetches missing subtitles")
    expect(panel.get_by_role("link", name="Let Singularr do it instead of Bazarr")).to_have_attribute("href", "#tab=integrations&view=takeover&from=bazarr")
    expect(panel.locator("[data-lately]")).to_contain_text("The Matrix")
    expect(panel.locator("[data-lately]")).to_contain_text("Downloaded an English subtitle")
    offers = page.locator(".tk-offer [data-offer]")
    # Four of them share one line, which leads to the page with the way in to each.
    expect(offers).to_have_count(1)
    expect(offers).to_contain_text("Bazarr, Maintainerr, Cleanuparr and Tautulli do jobs Singularr can do itself.")
    expect(offers.get_by_role("link", name="See who does what")).to_have_attribute("href", "#tab=integrations&view=paths")
    save(page, "services-parts", width, theme)
    offers.get_by_role("button", name="Not now").click()
    expect(offers).to_have_count(0)
    # Bazarr is connected and does nothing by itself: it stands beside the job, and nobody does it.
    world.working["bazarr"] = False
    world.silent.add("maintainerr")
    page.goto("about:blank")
    page.goto(base + SERVICES + "&view=paths")
    expect(job(page, "subtitles")).to_have_attribute("data-who", "nobody")
    expect(job(page, "subtitles").locator(".jb-also")).to_contain_text("Connected. It does not work by itself")
    expect(job(page, "cleanup").locator(".jb-also")).to_contain_text("It did not say whether it works")
    # Both at once: each is named, and the service's guide says what to turn off there.
    world.working["bazarr"] = True
    for row in world.subtitles:
        row["mode"] = "on"
    page.goto("about:blank")
    page.goto(base + SERVICES + "&view=paths")
    expect(job(page, "subtitles")).to_have_attribute("data-who", "both")
    expect(job(page, "subtitles").locator('[data-by="external"]')).to_contain_text("Fetches missing subtitles, and so does Singularr")
    expect(job(page, "subtitles").get_by_role("link", name="Takeover from Bazarr")).to_be_visible()
    expect(job(page, "subtitles").locator(".jb-change a")).to_have_text("Change")
    # Each button's name says which job it changes: the page has several that read "Change".
    names = page.locator(".jb-change a").evaluate_all("all => all.map(a => a.getAttribute('aria-label'))")
    assert "Change: Subtitles" in names and len(names) == len(set(names)), names
    # The line above the services names it too: one of the two is enough.
    page.evaluate("localStorage.setItem('mq:takeover:later', JSON.stringify(['cleanuparr', 'maintainerr', 'tautulli']))")
    page.goto("about:blank")
    page.goto(base + SERVICES)
    expect(offers).to_have_attribute("data-offer", "bazarr")
    expect(offers).to_contain_text("Bazarr does your subtitles, and so does Singularr. One is enough")
    expect(offers.get_by_role("link", name="See how")).to_have_attribute("href", "#tab=integrations&view=takeover&from=bazarr")
    assert not errors, errors
    page.close()


def no_library(browser, base, width):
    """Singularr manages nothing yet: the guide says what comes first instead of offering a switch that does nothing."""
    world = Installation()
    world.subtitles, world.retention = [], []
    page, errors = open_page(browser, width, world)
    for ident in ("bazarr", "maintainerr"):
        page.goto("about:blank")
        page.goto(base + GUIDE + ident)
        expect(step(page, "bring").locator("[data-why]")).to_contain_text("it manages none yet")
        expect(page.get_by_role("button", name="Copy and start the trial")).to_have_count(0)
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
                    for case in (subtitles, cleanup, downloads, history, parts):
                        case(browser, base, width, theme)
                print(width, "subtitles, cleanup, downloads, history and parts passed in both themes", flush=True)
            no_library(browser, base, widths[0])
            print("no library passed", flush=True)
            browser.close()
        server.shutdown()
