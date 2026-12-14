"""Plex inventory and owner API assertions for test_plex_runtime.py --catalog."""
import os
import re
import struct
import sys
import zlib
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import Request, urlopen


SECTIONS = [
    {"key": "1", "title": "Films", "type": "movie"},
    {"key": "2", "title": "Series", "type": "show"},
    {"key": "3", "title": "Editions", "type": "movie"},
]
TMDB = 42001
MOVIE = "The Crossing"
SHOW = "Crossing Stories"
# Only the disposable fixture process and the in-container test read this file.
INVENTORY = Path("/tmp/fixture-inventory")
ART_STATE = Path("/tmp/fixture-cover-state")
COLORS = {"101": (12, 78, 104), "202": (75, 10, 100), "303": (208, 82, 65)}


def png(color, damaged=False):
    def chunk(name, payload):
        return struct.pack(">I", len(payload)) + name + payload + struct.pack(">I", zlib.crc32(name + payload))
    pixels = b"incomplete raster data" if damaged else zlib.compress((b"\0" + bytes(color) * 2) * 3)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 3, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", pixels) + chunk(b"IEND", b""))


def serve_cover(handler, limited):
    args = parse_qs(urlsplit(handler.path).query)
    key = re.fullmatch(r"/library/metadata/([0-9]+)/thumb", args.get("url", [""])[0])
    if limited or not key or key[1] not in COLORS:
        handler.send_error(404)
        return
    mode = ART_STATE.read_text() if ART_STATE.exists() else "good"
    body = png(COLORS[key[1]], damaged=mode in ("malformed", "damaged-" + key[1]))
    handler.send_response(200)
    handler.send_header("Content-Type", "image/png")
    handler.send_header("Content-Length", str(len(body)))
    handler.end_headers()
    handler.wfile.write(body)


def cover(url, expected=(), error=None):
    assert url.startswith("/api/v1/library/posters/") and not urlsplit(url).netloc
    headers = {"X-Edge-Token": os.environ["FIXTURE_EDGE"], "X-Auth-Request-Email": "owner@example.com"}
    request = Request("http://workspace:3000" + url, headers=headers)
    try:
        response = urlopen(request, timeout=8)
    except HTTPError as exc:
        response = exc
    with response:
        status, data, props = response.status, response.read(), response.headers
    output = data + str(props).encode()
    assert b"plex-fixture" not in output and all(os.environ[k].encode() not in output for k in ("FIXTURE_TOKEN", "FIXTURE_LIMITED"))
    if error:
        assert status == error, (url, status, error)
        return
    assert status == 200 and props.get_content_type() == "image/png" and "no-store" in props["Cache-Control"]
    assert any(data == png(COLORS[key]) for key in expected), f"Wrong typed PNG returned by {url}"


def section_response(path, limited):
    state = INVENTORY.read_text() if INVENTORY.exists() else "full"
    if path == "/library/sections":
        sections = [] if limited else SECTIONS
        if sections and state == "truncated-sections":
            return {"size": len(sections), "Directory": sections[:2]}
        return {"size": len(sections), "Directory": sections}
    if limited:
        return None
    movie = {"ratingKey": "101", "type": "movie", "title": MOVIE, "year": 2018,
             "Guid": [{"id": f"tmdb://{TMDB}"}, {"id": "imdb://tt0000421"}]}
    if path == "/library/sections/1/all":
        # An unrelated namesake with only a Plex GUID cannot establish a catalog identity.
        items = [] if state == "only-edition" else [movie, {**movie, "ratingKey": "109", "Guid": [{"id": "plex://movie/unlinked"}]}]
    elif path == "/library/sections/2/all":
        items = [{"ratingKey": "202", "type": "show", "title": SHOW,
                  "Guid": [{"id": f"tmdb://{TMDB}"}, {"id": "tvdb://7102"}]}]
    elif path == "/library/sections/3/all":
        if state == "truncated-items":
            return {"size": 0, "totalSize": 1, "Metadata": []}
        items = [] if state == "removed" else [{**movie, "ratingKey": "303", "editionTitle": "Director's Cut"}]
    else:
        return None
    return {"size": len(items), "totalSize": len(items), "Metadata": items}


def exercise(phase):
    # fixture.py is the copy of test_plex_runtime.py installed in the test container.
    from fixture import CONNECTION, api, eventually

    def read(path):
        status, body = api(path)
        assert status == 200, (path, status)
        return body

    def catalog():
        return read("/titles?per_page=20")["items"]

    eventually("workspace readiness", lambda: api("/setup")[0] == 200)
    if phase == "install":
        assert read("/setup")["step"] == "path" and catalog() == []
        assert api("/setup", "PATCH", {"from": "path", "step": "server", "managementPath": "native"}) == (200, {"step": "server"})
        connection = read(CONNECTION)
        assert connection["source"] == "none"
        status, saved = api(CONNECTION, "PUT", {"revision": connection["revision"], "url": "http://plex-fixture:32400",
                                               "token": os.environ["FIXTURE_TOKEN"]})
        assert status == 200 and saved["source"] == "saved"
        for old, new in zip(("server", "integrations", "libraries", "people", "review"),
                            ("integrations", "libraries", "people", "review", "complete")):
            assert api("/setup", "PATCH", {"from": old, "step": new}) == (200, {"step": new})
    else:
        assert phase == "restart" and read("/setup")["step"] == "complete"

    eventually("both typed titles from the first Plex pass", lambda: len(catalog()) == 2)
    by_kind = {r["kind"]: r for r in catalog()}
    assert set(by_kind) == {"movie", "show"} and by_kind["movie"]["id"] != by_kind["show"]["id"]
    for kind, name, expected in (("movie", MOVIE, {"plex-1", "plex-3"}), ("show", SHOW, {"plex-2"})):
        title = by_kind[kind]
        assert title["tmdb_id"] == TMDB and title["title"] == name
        assert title["native_holding"] is True and title["copies"] == 0
        assert set(title["libraries"]) == expected
        detail = read(f"/titles/{title['id']}")
        assert detail["title"] == name and detail["copies_total"] == 0 and detail["engines"] == []
        holdings = {h["library_id"]: h for h in detail["native_holdings"]}
        assert set(holdings) == expected
        if kind == "movie":
            assert holdings["plex-3"]["library"] == "Editions" and holdings["plex-3"]["edition"] == "Director's Cut"
        for section in expected:
            matches = read("/titles?" + urlencode({"kind": kind, "library": section, "q": f"tmdb:{TMDB}"}))
            assert [r["id"] for r in matches["items"]] == [title["id"]]
        table = read(f"/library/{kind}s")
        assert len(table["rows"]) == 1
        row = dict(zip(table["columns"], table["rows"][0], strict=True))
        assert row["id"] == f"{kind}-{TMDB}" and row["title"] == name
        assert row["state"] == "inPlex" and row["monitored"] is None
        assert set(row["nativeLibraries"]) == expected
        if kind == "show":
            assert row["have"] is None and row["episodes"] is None
        else:
            assert row["files"] is None
        record = read(f"/metadata/titles/{kind}/{TMDB}")
        assert record["library"]["state"] == "inPlex" and record["title"] == name
        route = f"/api/v1/library/posters/{kind}/{TMDB}"
        assert title["poster_url"] is None
        assert title["resolved_poster_url"] == record["poster"] == row["poster"] == route
        cover(route, ("101", "303") if kind == "movie" else ("202",))
    # Create once; after restart the same request returns the saved identity and exact revision.
    sources = {s["binding"]["section"]: s for s in read("/libraries/options")["plexSources"]}
    linked = {}
    def movies_for(library):
        return read("/library/movies/browse?" + urlencode({"library": library}))
    for section, kind in (("3", "movie"), ("2", "show")):
        definition = {"kind": kind, "choices": {"displayName": "Family collection", "visible": True, "mode": "catalog"},
                      "destinations": [], "plexSource": sources[section]["binding"]}
        status, saved = api("/libraries", "POST", definition, "linked-" + kind)
        assert status == (201 if phase == "install" else 200), (status, saved)
        linked[kind] = saved["id"]
        assert read("/libraries/" + saved["id"] + "?revision=1")["definition"]["plexSource"] == definition["plexSource"]
        matching = read("/titles?" + urlencode({"kind": kind, "library": saved["id"]}))["items"]
        assert [r["id"] for r in matching] == [by_kind[kind]["id"]]
    workspace = read("/workspace")["libraries"]
    assert {entry["id"] for entry in workspace if entry["name"] == "Family collection"} == set(linked.values())
    assert not {"plex-2", "plex-3"}.intersection(entry["id"] for entry in workspace)
    assert all(entry["titles"] == 1 for entry in workspace if entry["id"] in linked.values())
    eventually("linked movie in the browse index", lambda: movies_for(linked["movie"])["total"] == 1)
    scoped = read("/library/shows?library=" + linked["show"])
    assert [row[scoped["columns"].index("id")] for row in scoped["rows"]] == [f"show-{TMDB}"]
    if phase == "install":
        return

    def refresh(inventory):
        INVENTORY.write_text(inventory)
        def job():
            return next(r for r in read("/jobs")["jobs"] if r["id"] == "plex:server")

        def start():
            current = job()
            if current["running"]:
                return None
            status, _ = api("/jobs/plex:server/run", "POST")
            if status == 409:
                return None
            assert status == 202, status
            return (current["lastRun"],)
        previous, = eventually("requesting a new Plex pass", start)
        def finished():
            current = job()
            return current if current["lastRun"] != previous and not current["running"] else None
        return eventually("the new Plex pass to finish", finished)

    for partial in ("truncated-items", "truncated-sections"):
        refresh(partial)
        movie = read("/titles?kind=movie")["items"][0]
        assert set(movie["libraries"]) == {"plex-1", "plex-3"}, f"{partial} discarded a known holding"
    movie_art = f"/api/v1/library/posters/movie/{TMDB}"
    show_art = f"/api/v1/library/posters/show/{TMDB}"
    for damaged, other in (("101", "303"), ("303", "101")):
        ART_STATE.write_text("damaged-" + damaged)
        cover(movie_art, (other,))
    ART_STATE.unlink()
    assert refresh("only-edition")["lastResult"] == "ok"
    cover(movie_art, ("303",))
    completed = refresh("removed")
    assert completed["lastResult"] == "ok", completed["lastDetail"]
    remaining = read("/titles?kind=movie")["items"]
    assert len(remaining) == 1 and remaining[0]["id"] == by_kind["movie"]["id"]
    assert remaining[0]["libraries"] == ["plex-1"]
    cover(movie_art, ("101",))
    assert movies_for(linked["movie"])["total"] == 0, "An edition held only in another section leaked into the linked library"
    ART_STATE.write_text("malformed")
    cover(show_art, error=502)
    ART_STATE.unlink()
    search = "/search?" + urlencode({"q": "Crossing", "kind": "title"})
    def indexed():
        hits = read(search)["library"]
        return hits if len(hits) == 2 else None
    hits = eventually("automatic indexing of both Native titles", indexed)
    assert {(r["kind"],r["poster"]) for r in hits} == {("movie",movie_art),("show",show_art)}
    assert {(row["id"], row["state"]) for row in hits} == {
        (f"movie-{TMDB}", "inPlex"), (f"show-{TMDB}", "inPlex")
    }
    def rotate(token):
        connection = read(CONNECTION)
        status, _ = api(CONNECTION, "PUT", {"revision": connection["revision"], "url": connection["url"],
                                           "token": os.environ[token]})
        assert status == 200

    def held():
        return {(r["id"], r["native_holding"], tuple(r["libraries"])) for r in catalog()}

    # A new credential removes no title: each title the previous one listed stays, without its
    # section, and a listing with nothing in it is refused while they do.
    rotate("FIXTURE_LIMITED")
    refused = refresh("removed")
    assert refused["lastResult"] == "failed" and "listed no section" in refused["lastDetail"], refused
    assert held() == {(by_kind["movie"]["id"], True, ()), (by_kind["show"]["id"], True, ())}, held()
    eventually("both kept titles in search", lambda: {(row["id"], row["state"]) for row in read(search)["library"]} == {
        (f"movie-{TMDB}", "inPlex"), (f"show-{TMDB}", "inPlex")
    })
    cover(movie_art, error=404)
    cover(show_art, error=404)
    assert movies_for(linked["movie"])["total"] == 0
    assert read("/library/shows?library=" + linked["show"])["rows"] == []
    # The first listing with titles in it reads the kept rows again: each title keeps its id.
    rotate("FIXTURE_TOKEN")
    completed = refresh("removed")
    assert completed["lastResult"] == "ok", completed["lastDetail"]
    assert held() == {(by_kind["movie"]["id"], True, ("plex-1",)), (by_kind["show"]["id"], True, ("plex-2",))}, held()
    cover(movie_art, ("101",))
    cover(show_art, ("202",))


if __name__ == "__main__":
    exercise(sys.argv[1])
