"""The search for missing subtitles on Subtitles, in Chromium against fixtures.

The owner chooses the languages of a library and turns a trial on, a stale save is refused and read again, the list is
filtered, searched and paged, one video is searched by hand, and a subtitle left out by the rules can still be chosen.
A download is followed to its end, good or bad. What the sound said about a timing is shown, and one is made with Whisper
where that is set up. What holds the search back is said. Anyone else sees none of it. The
desktop page at 1280, 1440 and 1920 pixels (`WIDTHS` to choose), light and dark; with `SHOTS_DIR` set, a picture of each.
"""
import json
import os
import re
from functools import partial
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright

from test_file_changes import shot
from test_management_paths import QuietFiles, QuietServer
from test_native_first import fixture_api, native_installation, no_sideways, open_page

WEB = Path(__file__).resolve().parents[1] / "web"
NOW = "2026-01-02T15:00:00Z"
STAMP = "1" * 64
LIBRARIES = [dict(id="films", name="Movies", kind="movie", linked=True), dict(id="tv", name="Series", kind="show", linked=True)]
NONE = dict(videos=0, read=0, unclear=0, missing=0, waiting=0, trial=0, taken=0, downloads=0, made=0, translated=0, moved=0, working=0)
FRESH = dict(mode="off", wanted=[], embedded="text", least=70, machine=False, dailyLimit=20, timing=True, whisper="off", ai=False, upgradeDays=7)


def settings(key, name, kind, **more):
    return dict(library=key, name=name, kind=kind, linked=True, revision=0, changedAt=None, passedAt=None, problem=None,
                counts=NONE) | FRESH | more


def shown(file, score, **more):
    return dict(file=str(file), release=f"Generated.Film.2001.1080p.BluRay.x265-GRP{file}", language="en", score=score,
                parts=[dict(label="Same release", points=60), dict(label="Same source", points=score - 60)], sdh=False,
                forced=False, machine=False, trusted=True, downloads=12_345, why=None) | more


def found(video, outcome=None, **more):
    return dict(video=str(video), title=f"Generated Film {video}", season=None, episodes=[], edition=None,
                file=f"Generated Film {video} (2001) [Bluray-1080p]-GRP.mkv", language="en", form="full", missing=True,
                searches=1 if outcome else 0, searchedAt=NOW if outcome else None, nextAt="2026-01-05T15:00:00Z",
                outcome=outcome, reason=None, offer=None, source=None, timing=None, timingNote=None, better=False, open=None,
                part=None, parts=None) | more


class Fixture:
    def __init__(self, kind="owner"):
        answers = native_installation()
        answers["whoami"] = dict(kind="owner") if kind == "owner" else dict(name="Manager", kind="operator", grants=[dict(area="all")])
        self.fallback = fixture_api(answers)
        self.saved, self.asked, self.searches, self.takes, self.made, self.acts = [], [], [], [], [], {}
        self.stale = False
        self.ends = ["confirmed"]
        self.account = dict(needs=None, remaining=18, allowed=20, resetsAt="2026-01-03T00:00:00Z", holdUntil=None, problem=None)
        self.allowed = dict(canDownload=True, canWrite=True, whisperNeeds=None, canMake=True, aiNeeds=None, canTranslate=True)
        self.libraries = [settings("films", "Movies", "movie"), settings(
            "tv", "Series", "show", mode="on", wanted=[dict(language="en", form="full"), dict(language="pt-BR", form="forced")],
            revision=3, passedAt=NOW, counts=NONE | dict(videos=1310, read=1204, unclear=4, missing=214, waiting=180, taken=3, downloads=2, made=1, translated=1, moved=2, working=1))]
        self.rows = [found(n, "trial", offer=shown(n, 97)) for n in range(1, 26)] + [
            found(90, "nothing", reason="Score below 70", offer=shown(90, 41, machine=True)),
            found(91, "error", reason="No downloads left today"), found(92, language="fr", form="sdh"),
            found(93, language=None, form=None, missing=None, reason="The file cannot be read")] + [
            found(94, "taken", missing=False, offer=shown(94, 88), source="opensubtitles", timing="moved", timingNote="Moved 3.0 s earlier", better=True),
            found(95, "taken", missing=False, offer=shown(95, 12), source="whisper", timing="right"),
            found(96, "taken", missing=False, offer=shown(96, 97), source="opensubtitles", timing="unsure", timingNote="Too few lines to compare"),
            found(97, "taken", missing=False, offer=shown(97, 97), source="opensubtitles", timing="right", better=True, open="making", part=1, parts=3),
            found(98, "taken", missing=False, source="ai", timing="right"),
            found(99, open="translating", missing=False, outcome="taken", part=0, parts=24)]
        self.offers = [dict(shown(1, 97), takeable=True), dict(shown(2, 55, why="Score below 70", trusted=False), takeable=True),
                       dict(shown(3, 80, why="Another title", release="<b>Other</b>.Film.1999"), takeable=False)]
        self.files = [dict(copy="1", stamp=STAMP, tmdb=603, title="Generated Film", edition=None, file="Generated Film (2001).mkv",
                           season=None, episodes=[], readable=True, size=4_200_000_000, server=[], folder=dict(tracks=[]), written=[])]

    def __call__(self, route):
        request = route.request
        url = urlsplit(request.url)
        path = url.path.split("/api/v1/")[-1]
        query = {k: v[0] for k, v in parse_qs(url.query).items()}
        if path == "library/subtitles":
            return route.fulfill(json=dict(libraries=LIBRARIES, library=query.get("library", "films"), files=self.files, more=False, page=1))
        if path == "acquire/subtitles/schedules":
            return route.fulfill(json=dict(libraries=self.libraries, provider=self.account, **self.allowed))
        if path.endswith("/results"):
            self.asked.append(query)
            show, page = query["show"], int(query["page"])
            keep = {"missing": lambda r: r["missing"], "unclear": lambda r: r["language"] is None}.get(show, lambda r: r["outcome"] == show)
            rows = [r for r in self.rows if keep(r) and query.get("q", "").lower() in r["title"].lower()]
            return route.fulfill(json=dict(library=path.split("/")[3], page=page, more=len(rows) > page * 25, rows=rows[(page - 1) * 25:page * 25]))
        if path.startswith("acquire/subtitles/schedules/"):
            assert request.method == "PUT"
            row = next(r for r in self.libraries if r["library"] == path.split("/")[3])
            body = json.loads(request.post_data)
            if self.stale:
                self.stale = False
                row.update(revision=row["revision"] + 1, least=80)
            if body["revision"] != row["revision"]:
                return route.fulfill(status=409, json=dict(title="Settings changed", detail="Another change was saved first. Refresh and try again."))
            self.saved.append((row["library"], body))
            row.update(body, revision=row["revision"] + 1, changedAt=NOW, counts=row["counts"] | dict(videos=30, read=29, missing=28))
            return route.fulfill(json=row)
        if path == "acquire/subtitles/search":
            body = json.loads(request.post_data)
            self.searches.append(body)
            if body["language"] == "fr":
                return route.fulfill(status=409, json=dict(title="No search now", detail="No downloads left today"))
            return route.fulfill(json=dict(video=body.get("video", "7"), title="Generated Film", season=None, episodes=[], file="Generated Film (2001).mkv",
                release="Generated.Film.2001.1080p.BluRay.x265-GRP", seconds=6720.4, fps=23.976, offers=self.offers))
        if path == "acquire/subtitles/take":
            self.takes.append(json.loads(request.post_data))
            act = str(70 + len(self.takes))
            self.acts[act] = self.ends.pop(0) if len(self.ends) > 1 else self.ends[0]
            return route.fulfill(status=202, json=dict(act=act))
        if path in ("acquire/subtitles/make", "acquire/subtitles/translate"):
            self.made.append((path.split("/")[-1], json.loads(request.post_data)))
            self.acts["90"] = "confirmed"
            return route.fulfill(status=202, json=dict(act="90"))
        if path.startswith("acts/"):
            state = self.acts[path.split("/")[1]]
            if state == "confirmed":
                self.files[0]["written"] = [dict(id="5", name="Generated Film (2001).en.srt", origin="Generated.Film.srt", language="en", forced=False,
                                                 sdh=False, state="written", reason=None, carried=False, source="opensubtitles", score=97,
                                                 timing="moved", timingNote="Moved 3.0 s earlier")]
            return route.fulfill(json=dict(id=71, state=state, error=None if state == "confirmed" else "No downloads left today"))
        return self.fallback(route)


def automatic(browser, base, width, name):
    fx = Fixture()
    page, errors = open_page(browser, width, fx)
    page.goto(base + "/library?workspace=subtitles&library=films#tab=search")
    form = page.get_by_role("form", name="Automatic search")
    ask = page.get_by_role("alertdialog").or_(page.get_by_role("dialog"))
    expect(form.get_by_role("button", name="Off")).to_have_attribute("aria-pressed", "true")
    expect(form.get_by_role("button", name="Save")).to_be_disabled()
    expect(form).to_contain_text("18 of 20 downloads left")
    expect(page.get_by_role("region", name="Search results")).to_be_hidden()

    # A trial without a language is not sent.
    form.get_by_role("button", name="Trial").press("Enter")
    expect(form).to_contain_text("downloads nothing")
    form.get_by_role("button", name="Save").click()
    assert not fx.saved
    form.get_by_label("Language").select_option("en")
    form.get_by_role("button", name="Add").click()
    form.get_by_role("button", name="Add").click()          # The same one again.
    form.get_by_label("Language").select_option("pt-BR")
    form.get_by_label("Type").select_option("Forced only")
    form.get_by_role("button", name="Add").click()
    wanted = form.get_by_role("list", name="Every video should have").get_by_role("listitem")
    expect(wanted).to_have_text(["English", "Brazilian Portuguese · Forced only"])
    form.get_by_role("button", name="Remove Brazilian Portuguese · Forced only").click()
    expect(wanted).to_have_text(["English"])
    form.get_by_label("Minimum score").fill("101")
    form.get_by_role("button", name="Save").click()
    assert not fx.saved
    form.get_by_label("Minimum score").fill("70")
    form.get_by_label("Replace weak ones for").fill("91")
    form.get_by_role("button", name="Save").click()
    assert not fx.saved
    form.get_by_label("Replace weak ones for").fill("14")
    form.get_by_label("Timing").select_option("Leave as found")
    form.get_by_label("Make with Whisper").select_option("Also translate into English")
    form.get_by_label("Translate with AI").select_option("On")
    form.get_by_role("button", name="Save").click()
    expect(form.get_by_role("button", name="Save")).to_be_disabled()
    assert fx.saved == [("films", FRESH | dict(revision=0, mode="trial", wanted=[dict(language="en", form="full")],
                                               timing=False, whisper="translate", ai=True, upgradeDays=14))], fx.saved

    # Turned on: said first. Another tab saved: refused, and the page reads what is there.
    fx.stale = True
    form.get_by_role("button", name="On", exact=True).click()
    form.get_by_role("button", name="Save").click()
    expect(ask).to_contain_text("Subtitles are downloaded or made and written beside the videos in Movies, up to 20 a day")
    ask.get_by_role("button", name="Cancel").click()
    assert len(fx.saved) == 1
    form.get_by_role("button", name="Save").click()
    ask.get_by_role("button", name="Save").click()
    expect(page.locator(".mq-toast").last).to_contain_text("Current settings loaded")
    expect(form.get_by_label("Minimum score")).to_have_value("80")
    expect(form.get_by_role("button", name="Trial")).to_have_attribute("aria-pressed", "true")
    assert len(fx.saved) == 1

    # The list, by outcome, title and page.
    listed = page.get_by_role("region", name="Search results")
    rows = listed.locator("tbody tr")
    expect(rows).to_have_count(25)
    expect(rows.first).to_contain_text("Trial choice")
    expect(rows.first).to_contain_text("Score 97")
    no_sideways(page)
    shot(page, f"subtitle-search-{name}")
    listed.get_by_role("button", name="Next").click()
    expect(rows).to_have_count(3)
    listed.get_by_role("button", name="No match").click()
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("Score below 70")
    listed.get_by_role("button", name="Failed").click()
    expect(rows).to_contain_text("No downloads left today")
    listed.get_by_role("button", name="Not read").click()
    expect(rows).to_contain_text("The file cannot be read")
    # Those added, with what the sound said, and one being made in place of another.
    listed.get_by_role("button", name="Added").click()
    expect(rows).to_have_count(6)
    expect(rows.nth(0)).to_contain_text("Moved 3.0 s earlier")
    expect(rows.nth(0)).to_contain_text("Looking for a better one")
    expect(rows.nth(1)).to_contain_text("Made with Whisper")
    expect(rows.nth(1)).not_to_contain_text("Score")
    expect(rows.nth(2)).to_contain_text("Timing not checked: Too few lines to compare")
    expect(rows.nth(3)).to_contain_text("Making, part 2 of 3")
    expect(rows.nth(3)).not_to_contain_text("Looking for a better one")
    expect(rows.nth(3).get_by_role("button")).to_be_disabled()
    expect(rows.nth(4)).to_contain_text("Translated with AI")
    expect(rows.nth(4)).not_to_contain_text("Timing")
    expect(rows.nth(5)).to_contain_text("Translating, part 1 of 24")
    shot(page, f"subtitle-added-{name}")
    listed.get_by_role("button", name="Missing").click()
    listed.get_by_label("Title or file").fill("film 92")
    listed.get_by_role("button", name="Find").click()
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("French · SDH")
    expect(rows).to_contain_text("Not searched")
    assert fx.asked[-1] == dict(show="missing", page="1", q="film 92"), fx.asked[-1]

    # By hand: refused with the reason, then another language, and one left out by the rules.
    rows.get_by_role("button", name=re.compile("^Search for")).click()
    dialog = page.get_by_role("dialog", name="Subtitles for Generated Film 92")
    expect(dialog.get_by_role("alert")).to_contain_text("No downloads left today")
    dialog.get_by_label("Language").select_option("en")
    expect(dialog.get_by_role("alert")).to_have_count(0)
    dialog.get_by_label("Type").select_option("Full dialogue")
    dialog.get_by_role("button", name="Search", exact=True).click()
    offers = dialog.locator("tbody tr")
    expect(offers).to_have_count(3)
    expect(dialog).to_contain_text("1 h 52 min · 23.976 fps")
    expect(offers.nth(0)).to_contain_text("Same release +60 · Same source +37")
    expect(offers.nth(1)).to_contain_text("Same source -5")
    expect(offers.nth(1)).to_contain_text("Score below 70")
    expect(offers.nth(2)).to_contain_text("<b>Other</b>.Film.1999")
    expect(offers.nth(2).get_by_role("button")).to_be_disabled()
    assert dialog.evaluate("e => e.querySelector('.mq-dialog-body').scrollWidth <= e.querySelector('.mq-dialog-body').clientWidth + 1")
    shot(page, f"subtitle-offers-{name}")
    offers.nth(1).get_by_role("button").click()
    expect(dialog).to_have_count(0)
    expect(page.locator(".mq-toast").last).to_contain_text("Subtitle downloaded for Generated Film 92", timeout=8000)
    assert fx.searches[-1] == dict(library="films", video="92", language="en", form="full"), fx.searches[-1]
    assert fx.takes == [dict(library="films", video="92", language="en", form="full", file="2")], fx.takes

    # Made from the sound: what is said, not the signs alone.
    rows.get_by_role("button", name=re.compile("^Search for")).click()
    make = dialog.get_by_role("button", name="Make with Whisper")
    expect(make).to_be_hidden()                             # The row wants SDH.
    dialog.get_by_label("Type").select_option("Full dialogue")
    make.click()
    expect(dialog).to_have_count(0)
    expect(page.locator(".mq-toast").last).to_contain_text("Subtitle made for Generated Film 92", timeout=8000)
    asked = dict(library="films", video="92", language="fr", form="full")
    assert fx.made == [("make", asked)], fx.made
    rows.get_by_role("button", name=re.compile("^Search for")).click()
    dialog.get_by_label("Type").select_option("Full dialogue")
    dialog.get_by_role("button", name="Translate with AI").click()
    expect(dialog).to_have_count(0)
    expect(page.locator(".mq-toast").last).to_contain_text("Subtitle translated for Generated Film 92", timeout=8000)
    assert fx.made[1:] == [("translate", asked)], fx.made

    # What holds it back.
    fx.account.update(needs="SINGULARR_OPENSUBTITLES_API_KEY", remaining=None, allowed=None, resetsAt=None)
    fx.allowed.update(canDownload=False, canWrite=False, canMake=False, canTranslate=False)
    fx.libraries[1].update(whisper="transcribe", ai=True)
    page.goto(base + "/library?workspace=subtitles&library=tv#tab=search")
    page.reload()
    expect(form).to_contain_text("1,204 of 1,310 videos read · 214 missing · 180 not searched · 4 not known · 3 added in 7 d · 1 made with Whisper · 1 translated with AI · 2 retimed · 1 in progress · 2 of 20 in 24 h")
    expect(form).to_contain_text("Searching needs OpenSubtitles.com.")
    expect(form.get_by_role("link", name="Connect", exact=True)).to_have_attribute("href", "/settings#tab=integrations&configure=opensubtitles")
    expect(form).not_to_contain_text("read-only")
    expect(form).to_contain_text("Whisper may not make subtitles.")
    expect(form).to_contain_text("The AI service may not translate subtitles.")
    expect(form).to_contain_text("The placement worker may not write subtitles.")
    expect(form.get_by_role("link", name="Open Integrations").first).to_be_visible()
    no_sideways(page)
    shot(page, f"subtitle-search-blocked-{name}")
    fx.account.update(needs=None)
    fx.allowed.update(whisperNeeds="SINGULARR_WHISPER_URL", aiNeeds="SINGULARR_AI_URL")
    page.reload()
    expect(form).to_contain_text("Downloads from OpenSubtitles.com are read-only.")
    expect(form).to_contain_text("Making subtitles needs a Whisper service.")
    expect(form).to_contain_text("Translating needs an AI service.")
    links = form.get_by_role("link", name="Connect", exact=True)
    assert [link.get_attribute("href").rsplit("=", 1)[1] for link in links.all()] == ["whisper", "ai"]
    assert [e for e in errors if "409" not in e] == [], errors
    page.close()


def details(browser, base, width, name):
    """One file: searched from its details, a failed download said there, a good one listed beside the video."""
    fx = Fixture()
    fx.ends = ["failed", "confirmed"]
    page, errors = open_page(browser, width, fx)
    page.goto(f"{base}/library?workspace=subtitles&library=films&copy=1&stamp={STAMP}#tab=preview")
    finder = page.locator("[data-finder]")
    expect(finder.get_by_label("Language")).to_have_value("en")
    finder.get_by_role("button", name="Search").click()
    offers = finder.locator("tbody tr")
    expect(offers).to_have_count(3)
    assert fx.searches == [dict(library="films", copy="1", language="en", form="full")], fx.searches
    no_sideways(page)
    shot(page, f"subtitle-details-{name}")
    offers.first.get_by_role("button").click()
    expect(page.locator("[data-came]")).to_have_text("Not downloaded: No downloads left today", timeout=8000)
    assert fx.takes == [dict(library="films", video="7", language="en", form="full", file="1")], fx.takes
    finder.get_by_role("button", name="Search").click()
    offers.first.get_by_role("button").click()
    written = page.locator("[data-written] .sub-wrote")
    expect(written).to_contain_text("From OpenSubtitles.com: Generated.Film.srt · Score 97", timeout=8000)
    expect(written).to_contain_text("Moved 3.0 s earlier")
    finder.get_by_role("button", name="Make with Whisper").click()
    expect(page.locator("[data-came]")).to_contain_text("Making the subtitle. It is listed here")
    assert fx.made == [("make", dict(library="films", copy="1", language="en", form="full"))], fx.made
    assert not errors, errors
    page.close()


def others(browser, base, width):
    page, errors = open_page(browser, width, Fixture("operator"))
    page.goto(f"{base}/library?workspace=subtitles&library=films&copy=1&stamp={STAMP}#tab=preview")
    expect(page.locator("[data-written]")).to_be_hidden()
    expect(page.locator(".sub-work")).to_contain_text("Track evidence")
    expect(page.locator("[data-finder]")).to_have_count(0)
    expect(page.get_by_role("tab", name="Automatic search")).to_have_count(0)
    page.goto(base + "/library?workspace=subtitles&library=films#tab=search")
    page.reload()
    expect(page.get_by_role("tab", name="Inventory")).to_have_attribute("aria-selected", "true")
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    with QuietServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(WEB))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
            for width in map(int, os.getenv("WIDTHS", "1280,1440,1920").split(",")):
                for theme in os.getenv("THEMES", "light dark").split():
                    class Themed:
                        def new_page(self, **options):
                            return browser.new_page(**(options | dict(color_scheme=theme)))
                    automatic(Themed(), base, width, f"{width}-{theme}")
                    details(Themed(), base, width, f"{width}-{theme}")
                others(browser, base, width)
            browser.close()
        server.shutdown()
    print("ok")
