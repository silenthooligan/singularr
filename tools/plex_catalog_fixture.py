"""Plex inventory and owner API assertions for test_plex_runtime.py --catalog."""
import os
import sys
from pathlib import Path
from urllib.parse import urlencode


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
        items = [movie, {**movie, "ratingKey": "109", "Guid": [{"id": "plex://movie/unlinked"}]}]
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
    if phase == "install":
        return

    def run_job(job_id):
        def job():
            return next(r for r in read("/jobs")["jobs"] if r["id"] == job_id)

        def start():
            current = job()
            if current["running"]:
                return None
            status, _ = api(f"/jobs/{job_id}/run", "POST")
            if status == 409:
                return None
            assert status == 202, status
            return (current["lastRun"],)
        previous, = eventually(f"requesting a new {job_id} pass", start)
        def finished():
            current = job()
            return current if current["lastRun"] != previous and not current["running"] else None
        return eventually(f"the new {job_id} pass to finish", finished)

    def refresh(inventory):
        INVENTORY.write_text(inventory)
        return run_job("plex:server")

    for partial in ("truncated-items", "truncated-sections"):
        refresh(partial)
        movie = read("/titles?kind=movie")["items"][0]
        assert set(movie["libraries"]) == {"plex-1", "plex-3"}, f"{partial} discarded a known holding"
    completed = refresh("removed")
    assert completed["lastResult"] == "ok", completed["lastDetail"]
    remaining = read("/titles?kind=movie")["items"]
    assert len(remaining) == 1 and remaining[0]["id"] == by_kind["movie"]["id"]
    assert remaining[0]["libraries"] == ["plex-1"]
    search = "/search?" + urlencode({"q": "Crossing", "kind": "title"})
    indexed = run_job("singularr:index")
    assert indexed["lastResult"] == "ok", indexed["lastDetail"]
    hits = read(search)["library"]
    assert {(row["id"], row["state"]) for row in hits} == {
        (f"movie-{TMDB}", "inPlex"), (f"show-{TMDB}", "inPlex")
    }
    connection = read(CONNECTION)
    status, _ = api(CONNECTION, "PUT", {"revision": connection["revision"], "url": connection["url"],
                                       "token": os.environ["FIXTURE_LIMITED"]})
    assert status == 200
    eventually("holdings from the previous token to be withdrawn", lambda: catalog() == [])
    assert read("/library/movies")["rows"] == [] and read("/library/shows")["rows"] == []
    assert read(search)["library"] == [], "The old Plex credential's search hits survived rotation"


if __name__ == "__main__":
    exercise(sys.argv[1])
