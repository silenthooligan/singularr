"""Who does what on a desktop: each job of an installation, who does it here and where to change it.

The page reads who really does a job (a library's manager, a schedule that is on, a rule that is enabled), never the
workspace default. Disposable API replies."""
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread

from playwright.sync_api import expect, sync_playwright

from integrations_fixture import job_answers, replies
from test_desktop_navigation import SIZES
from test_management_paths import QuietFiles, QuietServer
from test_native_first import fixture_api, native_installation, no_sideways, open_page

PAGE = "/settings#tab=integrations&view=paths"
OWN = ("movies", "shows", "requests", "subtitles", "cleanup", "queue", "plays", "conversion", "notifications")
BRING = ("server", "indexers", "downloads", "workers", "sources", "speech", "ai", "metadata")


def save(page, name, width, theme):
    folder = os.environ.get("SINGULARR_REVIEW_SCREENSHOTS")
    if folder:
        page.screenshot(path=Path(folder) / f"{name}-{width}-{theme}.png", full_page=True)


def job(page, ident):
    return page.locator(f'.jb-row[data-job="{ident}"]')


def doers(page, ident):
    return job(page, ident).locator(".jb-doer")


def downloads_cleanup(answers, **on):
    """Settings with the download cleanup fields as given (removeFinished, removeFailed, giveUp)."""
    fields = [dict(key=f"integrations.downloads.{k}", label=k, type="bool", value=v, source="database") for k, v in on.items()]
    answers["settings"]["sections"].append(dict(id="downloads-cleanup", label="Downloads", summary="", panels=[],
                                                groups=[dict(id="cleanup", label="Cleanup", fields=fields)]))


def connected():
    """Radarr and Sonarr manage the two libraries and Seerr takes the requests; Singularr only records the plays."""
    answers = replies()
    libraries = [dict(id="films", name="Movies", kind="movie", management="connected", manager="radarr", titles=40),
                 dict(id="tv", name="Shows", kind="show", management="connected", manager="sonarr", titles=12)]
    answers["libraries"] = {"libraries": libraries, "total": 2}
    answers.update(job_answers(libraries))
    answers["requests/cutover"]["impact"]["mirroredOpen"] = 3
    downloads_cleanup(answers, removeFinished=False, removeFailed=False, giveUp=False)
    return answers


def own():
    """Singularr does every job: both libraries are its own, each schedule is on, rules convert, people are told."""
    answers = native_installation()
    rows = answers["integrations"]["integrations"]
    rows[:] = [i for i in rows if i["id"] != "seerr"]
    source = next(dict(i) for i in replies()["integrations"]["integrations"] if i["id"] == "tdarr")
    source.update(state="ok", configured=True)
    rows.append(source)
    rows.append(dict(id="placement", type="placement", group="placement", name="Placement worker", configured=True,
                     state="ok", actions=[dict(id="place", access="act")]))
    rows.append(dict(id="opensubtitles", type="opensubtitles", group="subtitles", name="OpenSubtitles.com",
                     configured=True, state="ok", actions=[]))
    libraries = answers["libraries"]["libraries"]
    answers.update(job_answers(libraries))
    for entry in answers["acquire/schedules"]["libraries"]:
        entry.update(mode="on", upgrades=entry["library"] == "films")
    for entry in answers["acquire/subtitles/schedules"]["libraries"]:
        entry.update(mode="on")
    answers["acquire/retention"]["libraries"][1].update(mode="on")
    answers["requests/cutover"]["portal"].update(singularrOnly=True, active=True)
    answers["requests/letters"]["rules"]["server"] = "smtp-1"
    answers["notifications"]["channels"] = [dict(id="c1", name="My phone", type="push", enabled=True)]
    answers["processing/rules"]["rules"] = [dict(id=1, name="No lossless audio", enabled=True),
                                            dict(id=2, name="H.264 to HEVC", enabled=True),
                                            dict(id=3, name="Old rule", enabled=False)]
    downloads_cleanup(answers, removeFinished=True, removeFailed=True, giveUp=False)
    return answers


def all_external(browser, base, width, theme):
    answers = connected()
    page, errors = open_page(browser, width, fixture_api(answers))
    page.emulate_media(color_scheme=theme)
    page.goto(base + PAGE)
    expect(page.locator(".jb-table:not(.jb-table--bring) .jb-row")).to_have_count(len(OWN))
    expect(page.locator(".jb-table--bring .jb-row")).to_have_count(len(BRING))
    for ident in OWN + BRING:
        expect(job(page, ident)).to_have_count(1)
    # Each library's own manager does its job, marked as a service outside Singularr, with its way in.
    for ident, name in (("movies", "Radarr"), ("shows", "Sonarr")):
        expect(doers(page, ident)).to_have_count(1)
        expect(doers(page, ident)).to_have_attribute("data-by", "external")
        expect(doers(page, ident)).to_contain_text("External")
        expect(job(page, ident).get_by_role("link", name=f"Manage {name}", exact=True)).to_have_attribute(
            "href", f"#tab=integrations&view=paths&open={name.lower()}")
        expect(job(page, ident)).to_have_attribute("data-who", "external")
        # Its job can move: the way starts the guide.
        expect(job(page, ident).locator(".jb-change a")).to_have_text("Switch to Singularr")
        expect(job(page, ident).locator(".jb-change a")).to_have_attribute("href", f"#tab=integrations&view=takeover&from={name.lower()}")
    # A second Radarr that manages nothing is beside the job, and says it does not answer.
    beside = job(page, "movies").locator(".jb-also li")
    expect(beside).to_have_count(1)
    expect(beside).to_contain_text("Radarr 4K")
    expect(beside).to_contain_text("it does not answer")
    expect(beside.get_by_role("link", name="Takeover from Radarr 4K")).to_have_attribute("href", "#tab=integrations&view=takeover&from=radarr-4k")
    expect(doers(page, "requests")).to_contain_text("Seerr")
    expect(doers(page, "requests")).to_contain_text("3 open ones followed here")
    expect(job(page, "requests").locator(".jb-change a")).to_have_text("Switch to Singularr")
    # What nobody does says so in the job's own words, and claims no doer.
    for ident, words in (("subtitles", "Off in every library"), ("cleanup", "Off: nothing is removed by rule"),
                         ("queue", "Off: downloads stay until you remove them"), ("conversion", "Off: no rule is on"),
                         ("notifications", "Nothing is sent: no channel and no mail server")):
        expect(job(page, ident)).to_have_attribute("data-who", "nobody")
        expect(doers(page, ident)).to_have_text("Nobody " + words)
    expect(doers(page, "plays")).to_contain_text("Records plays from Plex")
    expect(job(page, "plays").locator(".jb-also")).to_contain_text("Tautulli")
    expect(page.locator("[data-jobs-summary]")).to_have_text(
        "Singularr does 1 of the 9 jobs it can do here. Radarr does movies. Sonarr does shows. Seerr does requests. "
        "Radarr 4K is connected and does none of them. "
        "Nobody does subtitles, library cleanup, download cleanup, file conversion and notifications.")
    expect(page.locator(".jb-default")).to_contain_text("A new library starts with Radarr or Sonarr as its manager")
    # The Services view carries the same count and the way here.
    page.evaluate("MQ.hash.set({tab:'integrations', view:null})")
    expect(page.locator("[data-jobs-line]")).to_have_text("Singularr does 1 of 9 jobs here")
    page.locator(".sv-path").get_by_role("link", name="Who does what").press("Enter")
    expect(page.locator("[data-jobs-summary]")).to_be_visible()
    no_sideways(page)
    save(page, "who-external", width, theme)
    assert not errors, errors
    page.close()


def all_own(browser, base, width, theme):
    answers = own()
    page, errors = open_page(browser, width, fixture_api(answers))
    page.emulate_media(color_scheme=theme)
    page.goto(base + PAGE)
    expect(doers(page, "movies")).to_have_text("Singularr Searches and upgrades by itself")
    expect(doers(page, "shows")).to_have_text("Singularr Searches by itself, upgrades are off")
    expect(doers(page, "requests")).to_contain_text("Its request site at requests.example.org")
    expect(job(page, "requests").locator(".jb-change a")).to_have_text("Change in Requests")
    expect(doers(page, "subtitles")).to_contain_text("From OpenSubtitles.com")
    # Cleanup is on for one of the two libraries: the row names it.
    expect(doers(page, "cleanup")).to_contain_text("Series")
    expect(doers(page, "cleanup")).not_to_contain_text("Films")
    expect(doers(page, "queue")).to_contain_text("Removes finished and failed downloads")
    # Singularr decides by the rules that are on; the worker that converts is the household's.
    expect(doers(page, "conversion")).to_have_count(2)
    expect(doers(page, "conversion").first).to_contain_text("Decides by 2 rules")
    expect(doers(page, "conversion").last).to_contain_text("Converts the files")
    expect(doers(page, "conversion").last).to_have_attribute("data-by", "external")
    expect(doers(page, "notifications")).to_contain_text("1 channel for you, mail to the people who asked")
    for ident in OWN:
        expect(job(page, ident).locator(".jb-doer").first).to_have_attribute("data-by", "singularr")
    expect(page.locator("[data-jobs-summary]")).to_have_text("Singularr does 9 of the 9 jobs it can do here.")
    expect(page.locator(".jb-default")).to_contain_text("A new library starts with Singularr as its manager")
    # Radarr and Sonarr are not connected: each is offered as the other way to do the job, where the server offers it.
    offered = {t["type"] for t in answers["integrations"]["types"]}
    for ident, kind, label in (("movies", "radarr", "Radarr"), ("shows", "sonarr", "Sonarr")):
        link = job(page, ident).get_by_role("link", name=f"Use {label} instead")
        expect(link).to_have_count(1 if kind in offered else 0)
    no_sideways(page)
    save(page, "who-own", width, theme)
    assert not errors, errors
    page.close()


def gaps(browser, base, width):
    """What stands in the way says so on its job: no import, a search on trial, a manager that is gone."""
    answers = own()
    rows = answers["integrations"]["integrations"]
    rows[:] = [i for i in rows if i["id"] not in ("placement", "opensubtitles")]
    answers["acquire/schedules"]["libraries"][1].update(mode="trial")
    answers["libraries"]["libraries"].append(
        dict(id="uhd", name="Movies 4K", kind="movie", management="connected", manager="radarr-4k", titles=3))
    answers["libraries"]["libraries"].append(
        dict(id="home", name="Home movies", kind="movie", management="catalog", manager=None, titles=9))
    answers["requests/cutover"]["portal"].update(singularrOnly=True, active=False)
    page, errors = open_page(browser, width, fixture_api(answers))
    page.goto(base + PAGE)
    movies = doers(page, "movies")
    expect(movies).to_have_count(3)
    # Without an import worker a library Singularr manages leaves its downloads where they are: the job says so.
    expect(movies.nth(0)).to_contain_text("Films")
    expect(movies.nth(0)).to_contain_text("Downloads stay in the download client: importing is not set up")
    expect(movies.nth(0)).to_have_attribute("data-attention", "1")
    expect(movies.nth(1)).to_contain_text("Movies 4K")
    expect(movies.nth(1)).to_contain_text("Its manager is no longer connected")
    expect(movies.nth(2)).to_contain_text("Home movies")
    expect(movies.nth(2)).to_contain_text("Listed only: nothing searches or imports for it")
    expect(job(page, "movies")).to_have_attribute("data-who", "singularr")
    expect(doers(page, "subtitles")).to_contain_text("No subtitle source is connected")
    expect(doers(page, "requests")).to_contain_text("Nobody can sign in to its request site yet")
    assert not errors, errors
    page.close()


def unread(browser, base, width):
    """A fact that cannot be read claims nothing: its job says so, and no count stands on a guess."""
    answers = connected()
    failing = ["acquire/subtitles/schedules", "requests/cutover", "notifications"]
    page, errors = open_page(browser, width, fixture_api(answers, failing=failing))
    page.goto(base + PAGE)
    for ident in ("subtitles", "requests", "notifications"):
        expect(job(page, ident)).to_have_attribute("data-who", "unknown")
        expect(doers(page, ident)).to_have_text("Couldn't read this")
    # Seerr is connected; what it does here is not known, so nothing is said of it.
    expect(job(page, "requests").locator(".jb-also li")).to_have_text(re.compile(r"^Seerr\s*Connected$"))
    expect(doers(page, "movies")).to_contain_text("Radarr")
    expect(page.locator("[data-jobs-summary]")).to_contain_text("Singularr does 1 of the 9 jobs it can do here.")
    expect(page.locator("[data-jobs-summary]")).not_to_contain_text("requests")
    page.evaluate("MQ.hash.set({tab:'integrations', view:null})")
    expect(page.locator(".sv-path")).to_be_visible()
    expect(page.locator("[data-jobs-line]")).to_have_text("")
    # Read again once the server answers.
    failing.clear()
    page.reload()
    expect(page.locator("[data-jobs-line]")).to_have_text("Singularr does 1 of 9 jobs here")
    assert not errors, errors
    page.close()


def model(browser, base, width):
    """The model alone: who does a job is read per library, never from the workspace default."""
    page, errors = open_page(browser, width, fixture_api(connected()))
    page.goto(base + PAGE)
    expect(page.locator("[data-jobs-summary]")).to_be_visible()
    who = page.evaluate("""() => {
      const lib = (id, kind, management, manager, titles) => ({ id, name: id, kind, management, manager, titles });
      const radarr = { id: 'radarr', type: 'radarr', group: 'managers', name: 'Radarr', configured: true, state: 'ok' };
      const of = (libraries, integrations = [radarr]) => Object.fromEntries(MQ.jobs.build({ integrations, types: [], libraries,
        search: { libraries: [] }, subtitles: { libraries: [] }, retention: { libraries: [] }, requests: { portal: {} },
        notifications: { channels: [] }, rules: [], downloads: {}, feeds: [] }).jobs.map(j => [j.id, j.who]));
      return {
        both: of([lib('a', 'movie', 'native', null, 5), lib('b', 'movie', 'connected', 'radarr', 5)]).movies,
        own: of([lib('a', 'movie', 'native', null, 5)]).movies,
        theirs: of([lib('b', 'movie', 'connected', 'radarr', 5)]).movies,
        empty: of([lib('a', 'movie', 'native', null, 0), lib('b', 'movie', 'connected', 'radarr', 5)]).movies,
        none: of([]).movies,
        unread: of(null).movies,
        shows: of([lib('a', 'movie', 'native', null, 5)]).shows,
      };
    }""")
    assert who == dict(both="both", own="singularr", theirs="external", empty="external", none="nobody",
                       unread="unknown", shows="nobody"), who
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in map(int, os.environ.get("WIDTHS", ",".join(map(str, SIZES))).split(",")):
                for theme in ("dark", "light"):
                    all_external(browser, base, width, theme)
                    all_own(browser, base, width, theme)
                gaps(browser, base, width)
                unread(browser, base, width)
                model(browser, base, width)
                print(width, "who does what passed in both themes", flush=True)
            browser.close()
        server.shutdown()
