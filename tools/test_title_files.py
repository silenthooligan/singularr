"""Check files-first title navigation and formatting with multiple file copies."""
import os
import re
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_management_paths import QuietFiles


def check_file_alignment(table):
    # Measure the text, including a sorted header whose arrow sits beside the label.
    # A centered flex wrapper alone does not guarantee that a wrapped line is centered.
    offsets = table.evaluate("""table => {
        const bounds = el => el.getBoundingClientRect();
        const middle = box => (box.left + box.right) / 2;
        const textBox = node => {
            const range = document.createRange();
            range.selectNodeContents(node);
            return bounds(range);
        };
        const errors = [];
        const check = (cell, box, label) => {
            const delta = Math.abs(middle(bounds(cell)) - middle(box));
            if (delta > 1.5) errors.push([label, Math.round(delta)]);
        };
        for (const th of table.querySelectorAll('th')) {
            if (!th.offsetWidth || !th.textContent.trim()) continue;
            check(th, textBox((th.querySelector('button') || th).firstChild), th.textContent);
        }
        for (const row of table.tBodies[0].rows) {
            for (const cell of row.cells) {
                const key = cell.dataset.k;
                if (key === 'filename') {
                    const file = cell.querySelector('code');
                    const left = bounds(file).left;
                    if (Math.abs(textBox(file.firstChild).left - left) > 1.5) errors.push([key, 'indent']);
                    continue;
                }
                for (const line of cell.querySelectorAll('b, small, .mq-mobile-label')) {
                    if (line.offsetWidth) check(cell, textBox(line), key);
                }
                for (const node of cell.childNodes) {
                    if (node.nodeType === Node.TEXT_NODE && node.textContent.trim()) check(cell, textBox(node), key);
                }
                const button = cell.querySelector('button');
                if (button) check(cell, bounds(button), key);
                const lines = new Map();
                for (const chip of cell.querySelectorAll('.mq-copy-formats > span')) {
                    const box = bounds(chip);
                    const top = Math.round(box.top);
                    const group = lines.get(top) || {left: box.left, right: box.right};
                    group.right = box.right;
                    lines.set(top, group);
                }
                for (const line of lines.values()) check(cell, line, 'format tags');
            }
        }
        return errors;
    }""")
    assert not offsets, offsets


def check(browser, base, width, observe=None):
    page = browser.new_page(viewport={"width": width, "height": 900})
    page.add_init_script("""localStorage.setItem('mq:files:show-names', 'false');
        localStorage.setItem('mq:epnames', '0');
        localStorage.setItem('mq:table:title-copies:hidden', '["filename","actions"]');""")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.route("**/paramount.png", lambda route: route.abort())
    page.route("**/plan.png", lambda route: route.fulfill(content_type="image/svg+xml",
               body='<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40"/></svg>'))
    record = {
        "kind": "movie", "id": "movie-42", "title": "Last Crossing", "year": 2026,
        "status": "Released", "language": "en", "countries": ["JP", "US"],
        "watch": [{"name": "Disney+", "logo": "/disney.png"}, {"name": "Apple TV+"}],
        "watchServices": [
            {"name":"Paramount+", "logo":"/paramount.png", "offers":[
                {"name":"Paramount Plus Premium","logo":"/plan.png","access":["subscription"]},
                {"name":"Paramount+ Amazon Channel","access":["subscription"]}]},
            {"name":"Apple TV+", "logo":None, "offers":[{"name":"Apple TV+","access":["free","adSupported"]}]},
        ],
        "collection": {"id": "collection-9", "name": "Crossing Collection"}, "links": {"tmdb": "https://www.themoviedb.org/movie/42", "watch": "https://www.themoviedb.org/movie/42/watch?locale=US"},
        "dates": {"theatrical": "2026-10-16", "digital": "2026-12-01"},
        "studios": [{"name": "Studio West", "browse":"studio-1"}, {"name":"Studio East","browse":"studio-2"},
                    {"name":"The Long Name Production Company"}], "budget": 82000000, "revenue": 102369567,
        "library": {"state": "available", "library": "Cinema", "profile": "Archive", "monitored": True,
                    "manager": "movies", "editions": [{"key": "regular", "label": "Theatrical", "default": True, "files": [
                        {"fileName": "Last.Crossing.2026.1080p.mkv", "size": 5001000000, "resolution": 1080,
                         "codec": "H.264", "audio": "AAC", "group": "Test", "score": 115, "cutoffMet": True, "cutoffScore": 100, "upgradeStep": 10}]},
                        {"key": "long", "label": "Extended", "files": [
                            {"fileName": "Last.Crossing.Extended.2160p.mkv", "size": 9000000000,
                             "resolution": 2160, "source": "BluRay", "codec": "HEVC", "audio": "AC3",
                             "media": {"video": "HEVC", "audio": "AC3", "channels": "5.1", "languages": ["eng"]},
                             "filePath": "/archive/Extended/Last.Crossing.Extended.2160p.mkv",
                             "subs": ["eng", "eng", "spa"], "group": "Tigole", "formats": ["Special Edition"],
                             "trace": [{"label": "Edition", "points": 200}], "score": 200, "cutoffMet": False,
                             "scoringProfile": "Cinema HD", "scoringProfileId": "cinema", "minScore": 50,
                             "cutoffScore": 500, "upgradeStep": 25, "cutoffQuality": "BluRay-2160p"}]}]},
    }
    companion_reads = []
    pending_companions = []
    episode = {"number": 1, "title": "First light", "state": "available", "overview": "The crossing begins.",
               "file": record["library"]["editions"][1]["files"][0]}
    season = {"number": 1, "name": "Season 1", "have": 1, "total": 2,
              "episodes": [episode, {"number": 2, "title": "Second light", "state": "missing"}]}
    show = {"kind": "show", "id": "show-42", "title": "The Crossing", "seasons": [season],
            "library": {"state": "available", "manager": "shows", "have": 1, "total": 2}}
    def api(route):
        key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        if key == "metadata/movies/42/companion-files":
            companion_reads.append(key)
            files = [{"relativePath": "Subs/Feature.en.srt", "extension": ".srt", "kind": "subtitle", "languages": ["en"]}]
            if len(companion_reads) == 1:
                pending_companions.append(route)
                return
            return route.fulfill(json=[{"library": "Cinema", "files": files}])
        payload = {"metadata/titles/movie/42": record, "metadata/titles/show/42": show, "metadata/shows/42/seasons/1": season,
                   "whoami": {"kind": "owner", "name": "Owner", "grants": []},
                   "workspace": {"name": "Workspace", "user": {}, "libraries": [], "integrations": [], "server": {}}}
        route.fulfill(json=payload.get(key, {}))
    page.route("**/api/v1/**", api)
    page.goto(f"{base}/title?id=movie-42")
    expect(page.locator("#secnav a").nth(0)).to_have_text("Files")
    expect(page.locator("#secnav a").nth(1)).to_have_text("Overview")
    providers = page.get_by_role("region", name="Currently streaming on")
    expect(providers.get_by_role("link", name="Watch options")).to_have_attribute("href", "https://www.themoviedb.org/movie/42/watch?locale=US")
    expect(providers.get_by_role("button")).to_have_count(2)
    service = providers.get_by_role("button", name="Paramount+", exact=True)
    service.scroll_into_view_if_needed()
    expect(service.locator("img")).to_have_attribute("src", re.compile(r"/plan\.png$"))
    assert service.locator("img").evaluate("async img => { await img.decode(); return img.naturalWidth > 0 }")
    offer = providers.get_by_text("Paramount+ Amazon Channel", exact=True)
    expect(offer).to_be_hidden()
    service.press("Enter")
    expect(offer).to_be_visible()
    other = providers.get_by_role("button", name="Apple TV+", exact=True)
    expect(other.locator(".mq-provider-fallback")).to_be_visible()
    other.click()
    expect(offer).to_be_hidden()
    expect(providers.get_by_text("Free · With ads")).to_be_visible()
    other.press("Escape")
    expect(other).to_be_focused()
    expect(other).to_have_attribute("aria-expanded", "false")
    studios = page.locator(".mq-studios")
    expect(studios.get_by_role("link", name="Studio West")).to_be_visible()
    expect(studios.get_by_role("link", name="Studio East")).to_have_count(0)
    studios.get_by_role("button", name="Show more").press("Enter")
    expect(studios.get_by_role("link", name="Studio East")).to_have_attribute("href", "/browse?key=studio-2")
    expect(studios.get_by_text("The Long Name Production Company")).to_be_visible()
    studios.get_by_role("button", name="Show less").click()
    assert providers.evaluate("el => el.parentElement.matches('.media-facts') && el.previousElementSibling.tagName === 'DL'")
    expect(page.get_by_role("link", name="Crossing Collection View")).to_have_count(1)
    files = page.locator("#files .mq-file-row")
    expect(files).to_have_count(2)
    for row in files.all():
        expect(row.locator(".mq-copy-filename")).to_be_visible()
    assert page.get_by_role("button", name="File names", exact=True).count() == 0
    if page.locator('[data-copies] thead').is_visible():
        expect(page.get_by_role("columnheader", name="Audio", exact=True)).to_be_visible()
        for row in files.all():
            assert row.bounding_box()["height"] <= 50
        page.locator('[data-copies] [data-sort="size"]').click()
    else:
        page.get_by_label("Sort files").select_option("size:desc")
        expect(files.first.get_by_role("cell", name="Audio AC3 5.1 English")).to_be_visible()
    check_file_alignment(page.get_by_role("table", name="Movie files"))
    if width >= 901:
        expect(files.first.locator(".mq-copy-subs")).to_contain_text("English, Spanish")
        expect(files.first.locator(".mq-copy-subs")).to_contain_text("Origin unknown")
        expect(files.last.locator(".mq-copy-subs")).to_contain_text("Not reported")
    expect(files.first).to_contain_text("Extended")
    expect(files.first).to_contain_text("AC3 5.1")
    expect(files.first.locator(".mq-file-score")).to_have_text("+200")
    expect(files.first).to_contain_text("300 to cutoff")
    expect(files.last).to_contain_text("Score cutoff met")
    if width >= 901:
        for row in files.all():
            name = row.locator(".mq-copy-filename").bounding_box()
            for key in ("picture", "audio", "subtitles", "size", "formats"):
                assert row.locator(f'td[data-k="{key}"]').bounding_box()["y"] > name["y"] + name["height"]
    expect(files.first.locator(".mq-copy-filename")).to_have_text("Last.Crossing.Extended.2160p.mkv")
    expect(files.first.get_by_text("Special Edition", exact=True)).to_be_visible()
    expect(files.first.get_by_role("button")).to_have_count(2 if width >= 901 else 1)
    expect(page.locator("#sec-library details")).to_have_count(0)
    expect(page.locator(".mq-asset-record")).to_contain_text("$102,369,567.00")
    expect(page.locator(".mq-asset-record")).to_contain_text("Japan")
    expect(page.locator(".mq-asset-record img[alt=Digital]")).to_be_visible()
    files.first.get_by_role("button", name="File details for Last.Crossing.Extended.2160p.mkv").press("Enter")
    drawer = page.get_by_role("dialog")
    expect(drawer).to_contain_text("Last.Crossing.Extended.2160p.mkv")
    expect(drawer).to_contain_text("Cinema HD")
    expect(drawer).to_contain_text("500 · 300 to cutoff")
    expect(drawer).to_contain_text("Gain at least 25 points (+200 to +225)")
    expect(drawer.get_by_role("link", name="How scoring works")).to_have_attribute("href", "/rules#tab=scoring&scoring=cinema&held=200")
    expect(drawer).to_contain_text("English, Spanish")
    expect(drawer.get_by_role("button", name="Copy file path")).to_have_attribute("data-copy", "/archive/Extended/Last.Crossing.Extended.2160p.mkv")
    expect(drawer.get_by_role("heading", name="Library details")).to_be_visible()
    expect(drawer).to_contain_text("Archive")
    expect(drawer.locator(".mq-trace")).to_contain_text("Edition")
    expect(drawer.get_by_role("button", name="Automatic search", exact=True)).to_be_visible()
    expect(drawer.get_by_role("button", name="Interactive search", exact=True)).to_be_visible()
    page.keyboard.press("Escape")
    expect(drawer).to_have_count(0)
    assert len(pending_companions) == 1
    pending_companions.pop().fulfill(json=[{"library": "Cinema", "files": None}])
    expect(page.get_by_text("Couldn’t load companion files", exact=False)).to_be_visible()
    assert len(companion_reads) == 1
    page.get_by_role("button", name="Retry", exact=True).click()
    expect(page.locator(".mq-companion-list")).to_contain_text("Subs/Feature.en.srt")
    expect(page.get_by_role("heading", name="Separate subtitle files · 1")).to_be_visible()
    expect(page.locator(".mq-companion-list")).to_contain_text("English")
    assert len(companion_reads) == 2
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    long_name = "Last Crossing (2026) {imdb-tt1234567} {edition-Theatrical} [WEBDL-1080p][AAC 5.1][x265]-Example.mkv"
    record["library"]["editions"][0]["files"][0]["fileName"] = long_name
    record["library"]["editions"][0]["files"][0]["formats"] = ["5.1 Surround", "Bluray", "QxR", "x265 (HD)"]
    tracks = [dict(language="eng", codec="srt", external=False), dict(language="spa", codec="ass", external=True, forced=True)]
    record["library"]["editions"][0]["files"][0]["media"] = dict(subtitleTracks=tracks)
    second_edition = record["library"]["editions"].pop()
    record["dates"] = {"release": "2026-10-16", "digital": "2026-12-01"}
    record["studios"] = [{"name":"Studio West"}]
    page.reload()
    filename = page.locator(".mq-copy-filename").filter(has_text=long_name)
    expect(filename).to_be_visible()
    expect(studios.get_by_role("button")).to_have_count(0)
    check_file_alignment(page.get_by_role("table", name="Movie files"))
    record["library"]["editions"].append(second_edition)
    assert filename.text_content() == long_name
    if width >= 901:
        expect(filename).to_have_attribute("title", long_name)
        expect(files.first.locator(".mq-copy-subs")).to_contain_text("Embedded · Separate file")
        expect(files.first.get_by_role("button", name="Copy file name")).to_have_attribute("data-copy", long_name)
        assert filename.evaluate("el => el.scrollHeight <= parseFloat(getComputedStyle(el).lineHeight) + 1")
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    else:
        assert filename.evaluate("el => el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1")
    if width == 2011:
        assert filename.bounding_box()["width"] > page.locator("[data-copies] table").bounding_box()["width"] * .45
    expect(page.locator(".mq-release-date img[alt=Digital]")).to_be_visible()
    expect(page.locator(".mq-release-date img[alt=Theatrical]")).to_have_count(0)
    if width >= 901:
        record["library"]["editions"][0]["files"][0].update(scoringProfile="Cinema HD", scoringProfileId="cinema")
        manager = record["library"].pop("manager")
        record["library"]["nativeHoldings"] = [{"library": "Cinema"}]
        page.reload()
        native = files.filter(has_text=long_name)
        expect(native).to_contain_text("Scoring profile")
        expect(native).to_contain_text("Cinema HD")
        expect(native).not_to_contain_text("Manager formats")
        expect(native.locator(".mq-copy-subs")).to_contain_text("English, Spanish")
        expect(native.locator(".mq-copy-subs")).to_contain_text("Embedded · Separate file")
        expect(page.locator("[data-companions]")).to_have_count(0)
        native.get_by_role("button", name="File details for " + long_name).click()
        expect(drawer).to_contain_text("English · SRT")
        expect(drawer).to_contain_text("Spanish · ASS · Forced")
        page.keyboard.press("Escape")
        media = record["library"]["editions"][0]["files"][0]["media"]
        media["sidecars"] = dict(tracks=[dict(language="spa", codec="ass", forced=True, sdh=True)])
        record["placedFiles"] = [dict(library="Cinema", fileName="Next.Extended.mkv", deliveryAct=38,
                                                 edition="Extended", sidecars=media["sidecars"])]
        page.reload()
        pending = page.get_by_role("region", name="Placed files")
        expect(pending).to_contain_text("Awaiting server confirmation")
        expect(pending).to_contain_text("The media server must confirm the same file")
        expect(pending.get_by_role("link", name="Download history · #38")).to_have_attribute(
            "href", "/activity#tab=history&delivery=38")
        expect(pending).to_contain_text("Spanish · ASS · Forced · SDH")
        expect(pending.get_by_role("button", name="Copy file name")).to_have_attribute("data-copy", "Next.Extended.mkv")
        expect(pending).to_contain_text("Next.Extended.mkv")
        native.get_by_role("button", name="File details for " + long_name).click()
        expect(drawer).to_contain_text("English · SRT")
        expect(drawer.get_by_text("Spanish · ASS · Forced · SDH", exact=True)).to_have_count(1)
        expect(drawer).to_contain_text("1 matching subtitle file")
        page.keyboard.press("Escape")
        record["placedFiles"][0].pop("deliveryAct")
        held = record.pop("library")
        page.reload()
        expect(pending).to_contain_text("Next.Extended.mkv")
        expect(page.locator(".mq-files-empty")).to_have_count(0)
        expect(pending.get_by_role("link")).to_have_count(0)
        record["library"] = held
        record.pop("placedFiles")
        media["sidecars"] = dict(tracks=[dict(language="spa", codec="ass", forced=False, sdh=False)])
        page.reload()
        native.get_by_role("button", name="File details for " + long_name).click()
        expect(drawer).to_contain_text("Reported only")
        expect(drawer).to_contain_text("Spanish · ASS · Forced")
        expect(drawer.get_by_text("Spanish · ASS", exact=True)).to_have_count(1)
        page.keyboard.press("Escape")
        if width == 1440:
            ordinary = dict(language="spa", codec="ass", external=True)
            media["sidecars"]["tracks"].insert(0, dict(language="spa", codec="ass", forced=True, sdh=False))
            for reported in ([ordinary, tracks[1]], [tracks[1], ordinary]):
                media["subtitleTracks"] = reported
                page.reload()
                native.get_by_role("button", name="File details for " + long_name).click()
                expect(drawer).to_contain_text("2 matching subtitle files")
                expect(drawer).not_to_contain_text("Reported only")
                page.keyboard.press("Escape")
            media["subtitleTracks"] = tracks
        media["sidecars"] = dict(tracks=[])
        page.reload()
        expect(pending).to_have_count(0)
        expect(native.locator(".mq-copy-subs")).not_to_contain_text("Spanish")
        if observe:
            observe(page, native, drawer)
        native.get_by_role("button", name="File details for " + long_name).click()
        expect(drawer).to_contain_text("No matching subtitle files")
        expect(drawer).to_contain_text("Reported only")
        page.keyboard.press("Escape")
        media["sidecars"] = dict(tracks=None)
        page.reload()
        native.get_by_role("button", name="File details for " + long_name).click()
        expect(drawer).to_contain_text("Could not verify files")
        page.keyboard.press("Escape")
        media.pop("sidecars")
        record["library"].pop("nativeHoldings")
        record["library"]["manager"] = manager
    record["dates"] = {"release": "2026-10-16"}
    page.reload()
    expect(page.locator(".media-fact").filter(has_text="Release date")).to_contain_text("2026")
    expect(page.locator(".mq-release-date img")).to_have_count(0)
    record["library"]["editions"][1]["files"][0].update(score=None, cutoffMet=False)
    record["library"]["editions"].append({"key": "missing", "label": "Director's cut", "wanted": True, "files": []})
    page.reload()
    expect(page.locator("#files")).to_contain_text("Unscored")
    expect(page.locator(".mq-copy-missing")).to_contain_text("Director's cut")
    record["library"]["editions"][1]["files"][0].update(scorePending=True)
    page.reload()
    expect(page.locator("#files")).to_contain_text("Score pending")
    episode["file"].update(scorePending=False, score=200, fileName=long_name)
    episode["file"]["media"]["subtitleTracks"] = tracks
    episode["file"]["media"]["sidecars"] = dict(tracks=[dict(language="spa", codec="ass", forced=True, sdh=True)])
    page.goto(f"{base}/title?id=show-42#at=library")
    season_open = page.get_by_role("button", name="Season 1", exact=True)
    if season_open.get_attribute("aria-expanded") == "false":
        season_open.click()
    row = page.locator('tr[data-e="1"]')
    expect(row).to_contain_text("S01E01")
    expect(row.locator(".mq-ep-file")).to_be_visible()
    expect(row.locator(".mq-ep-file")).to_have_text(episode["file"]["fileName"])
    if width >= 901:
        expect(row.get_by_role("button", name="Copy file name")).to_have_attribute("data-copy", long_name)
        assert row.locator(".mq-ep-file").evaluate("e => e.offsetHeight <= Math.ceil(parseFloat(getComputedStyle(e).lineHeight))")
    expect(row.locator(".mq-episode-video")).to_be_visible()
    if width >= 901:
        expect(row.locator(".mq-ep-subs")).to_contain_text("English, Spanish")
    row.locator("[data-episode-open]").press("Enter")
    expect(drawer.get_by_role("heading", name="Playback")).to_be_visible()
    expect(drawer).to_contain_text("English · SRT")
    expect(drawer).to_contain_text("Spanish · ASS · Forced")
    expect(drawer).to_contain_text("Spanish · ASS · Forced · SDH")
    expect(drawer).to_contain_text("Gain at least 25 points (+200 to +225)")
    expect(drawer.locator(".mq-trace")).to_contain_text("Edition")
    expect(drawer.get_by_role("link", name="How scoring works")).to_have_attribute("href", "/rules#tab=scoring&scoring=cinema&held=200")
    if width >= 901:
        assert row.locator(".mq-ep-file").evaluate("el => el.scrollHeight <= parseFloat(getComputedStyle(el).lineHeight) + 1")
    page.keyboard.press("Escape")
    expect(drawer).to_have_count(0)
    page.locator('tr[data-e="2"] [data-episode-open]').click()
    expect(drawer.get_by_role("button", name="Request episode")).to_be_visible()
    if width >= 901:
        show["library"].pop("manager")
        show["library"]["nativeHoldings"] = [{"library": "Series"}]
        page.reload()
        if season_open.get_attribute("aria-expanded") == "false":
            season_open.click()
        expect(row.locator(".mq-ep-subs")).to_contain_text("Embedded · Separate file")
        row.locator("[data-episode-open]").press("Enter")
        expect(drawer).to_contain_text("Spanish · ASS · Forced")
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
    assert not errors, errors
    page.close()


def check_person_credits(browser, base, width):
    page = browser.new_page(viewport={"width": width, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    person = {"id": "person-6482", "name": "John Singleton"}
    directing = dict(person, job="Director", dept="Directing")
    acting = dict(person, role="Driver")
    unusual = "Sound | Mix, 100%"
    sound = dict(person, job=unusual, dept="Sound")
    title = {"id": "movie-584", "kind": "movie", "title": "2 Fast 2 Furious",
             "cast": [acting], "crew": [directing, sound]}
    def credit(id_, title_, **fields):
        return {"id": id_, "kind": id_.split("-")[0], "title": title_, **fields}
    crew = [
        credit("movie-584", title["title"], jobs=["Director"], job="Director", state="inPlex"),
        credit("movie-650", "Boyz n the Hood", jobs=["Director", "Writer"], job="Director, Writer"),
        credit("show-98", "City Stories", job="Writer, Director"),
        credit("movie-90", "Camera Work", jobs=["Director of Photography"], job="Director of Photography"),
        credit("movie-91", "Sound Work", jobs=[unusual], job=unusual),
    ]
    cast = [credit(f"movie-{n}", f"Appearance {n}", role="Guest") for n in range(6)]
    profile = dict(person, knownFor="Directing", credits={"cast": cast, "crew": crew})
    payload = {"metadata/titles/movie/584": title, "metadata/people/6482": profile,
               "metadata/titles/movie/584/credits": {"cast": [], "crew": [sound]},
               "whoami": {"kind": "owner", "name": "Owner", "grants": []},
               "workspace": {"name": "Workspace", "user": {}, "libraries": [], "integrations": [], "server": {}}}
    def api(route):
        key = urlsplit(route.request.url).path.removeprefix("/api/v1/")
        route.fulfill(json=payload.get(key, {}))
    page.route("**/api/v1/**", api)
    page.goto(f"{base}/title?id=movie-584")
    director = page.locator(".mq-crewgrid").get_by_role("link", name=person["name"], exact=True)
    director.click()
    selected = page.locator('#tabs [aria-selected="true"]')
    expect(selected).to_have_attribute("data-tab", "crew")
    grid = page.locator("#credits [data-grid] .mq-card-title")
    chip = page.locator('#credits [data-drop="job"]')
    expect(chip).to_have_text("Job: Director")
    expect(grid).to_have_count(3)
    for name in (title["title"], "Boyz n the Hood", "City Stories"):
        expect(grid.filter(has_text=name)).to_be_visible()
    page.reload()
    expect(chip).to_have_text("Job: Director")
    types = page.get_by_role("group", name="Type", exact=True)
    expect(types.locator('[data-v="movie"] small')).to_have_text("2")
    expect(types.locator('[data-v="show"] small')).to_have_text("1")
    types.locator('[data-v="show"]').click()
    expect(grid).to_have_text(["City Stories"])
    types.locator('[data-v="all"]').click()
    chip.click()
    expect(grid).to_have_count(5)
    expect(grid.filter(has_text="Camera Work")).to_be_visible()
    page.go_back()
    page.locator("#castgrid a").first.click()
    expect(selected).to_have_attribute("data-tab", "cast")
    expect(grid).to_have_count(6)
    page.goto(f"{base}/person?id=person-6482")
    expect(selected).to_have_attribute("data-tab", "crew")
    expect(grid).to_have_count(5)
    page.goto(f"{base}/title?id=movie-584")
    page.get_by_role("button", name="Full cast and crew").first.click()
    dlg = page.get_by_role("dialog")
    expect(dlg).to_contain_text("Cast (0)")
    dlg.get_by_role("link", name=re.compile("Sound")).click()
    expect(chip).to_have_attribute("data-v", unusual)
    expect(grid).to_have_text(["Sound Work"])
    profile["credits"]["crew"] = []
    page.goto(f"{base}/person?id=person-6482#tab=crew&crew.f.job=Director")
    page.reload()
    expect(selected).to_have_attribute("data-tab", "crew")
    expect(page.locator("#credits")).to_contain_text("No credits")
    expect(grid).to_have_count(0)
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    web = Path(__file__).resolve().parents[1] / "web"
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietFiles, directory=str(web))) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM_PATH"))
                for width in (320, 390, 768, 1024, 1440, 2011):
                    check(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px files-first title record passed", flush=True)
                for width in (390, 1440):
                    check_person_credits(browser, f"http://127.0.0.1:{server.server_port}", width)
                    print(f"{width}px director, cast, and exact crew-job navigation passed", flush=True)
                browser.close()
        finally:
            server.shutdown()
