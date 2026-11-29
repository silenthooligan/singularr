"""Exercise scheduled publisher coverage through the packaged owner API and a local Seerr."""
import json
import os
from pathlib import Path
import re
import sys
from urllib.parse import urlsplit

FIRST = 73000
CALLS = Path("/tmp/publisher-calls")
PAUSE = Path("/tmp/publisher-rate-limit")
RECOVERED = Path("/tmp/publisher-recovered")
PROVIDER_ERROR = Path("/tmp/publisher-error")
JOB = "seerr:ratings"


def serve(handler):
    if handler.headers.get("X-Api-Key") != os.environ["FIXTURE_TOKEN"]:
        handler.send_error(401)
        return
    path = urlsplit(handler.path).path.removeprefix("/api/v1")
    rating = re.fullmatch(r"/(movie)/(\d+)/ratingscombined|/(tv)/(\d+)/ratings", path)
    status = 200
    if rating:
        kind = "movie" if rating[1] else "show"
        tmdb = int(rating[2] or rating[4])
        with CALLS.open("a") as log:
            log.write(f"{kind} {tmdb}\n")
        if PAUSE.exists():
            status, body = 429, {}
        elif tmdb == FIRST and kind == "movie" and PROVIDER_ERROR.exists():
            body = {"rt": {"error": "Temporary publisher failure"}}
        elif tmdb == FIRST + 2 and kind == "movie" and not RECOVERED.exists():
            status, body = 503, {}
        else:
            rt = {"criticsScore": 0, "audienceScore": 82} if kind == "movie" else {"criticsScore": 61, "audienceScore": 0}
            if tmdb == FIRST + 1:
                rt = {} if kind == "movie" else {"audienceScore": 43}
            body = {"rt": rt} if kind == "movie" else rt
    elif path.startswith("/discover/"):
        body = {"page": 1, "totalPages": 1, "totalResults": 0, "results": []}
    elif path in ("/request", "/user"):
        body = {"pageInfo": {"pages": 1, "results": 0}, "results": []}
    elif path == "/status":
        body = {"version": "3.0.0"}
    else:
        status, body = 404, {}
    data = json.dumps(body).encode()
    handler.send_response(status)
    if status == 429:
        handler.send_header("Retry-After", "30")
    handler.send_header("Content-Type", "application/json")
    handler.send_header("Content-Length", str(len(data)))
    handler.end_headers()
    handler.wfile.write(data)


def client(action):
    from fixture import api, eventually

    def read(path):
        status, body = api(path)
        assert status == 200, (path, status)
        return body

    def job(key):
        return next((r for r in read("/jobs")["jobs"] if r["id"] == key), None)

    def completed(key):
        current = job(key)
        return current and current.get("lastRun") and not current["running"]

    def calls():
        rows = CALLS.read_text().splitlines() if CALLS.exists() else []
        return [(r.split()[0], int(r.split()[1])) for r in rows]

    if action == "ready":
        eventually("the packaged owner API", lambda: api("/setup")[0] == 200)
        eventually("initial Seerr ratings schedule", lambda: completed(JOB))
        assert calls() == []
        return
    before = calls()
    if action == "limit":
        PAUSE.touch()
    if action == "recover":
        PAUSE.unlink()
        RECOVERED.touch()
    if action == "error-response":
        PROVIDER_ERROR.touch()
    prior = job(JOB)["lastRun"]
    if action != "initial":
        status, _ = api(f"/jobs/{JOB}/run", "POST")
        assert status == 202, status
    def finished():
        current = job(JOB)
        return current and current["lastRun"] != prior and current["canRun"]
    eventually("the scheduled publisher pass", finished, seconds=185)
    used = calls()[len(before):]
    if action in ("blocked", "repeat"):
        assert used == [], f"{action} sent {len(used)} extra publisher requests"
        return
    if action == "limit":
        assert len(used) == 1, used
        return
    assert action in ("initial", "recover", "error-response") and 1 <= len(used) <= 12, used
    assert len(set(used)) == len(used), used
    if action == "recover":
        assert set(before).intersection(used) == {("movie", FIRST + 2)}, used
        return
    if action == "error-response":
        assert set(before).intersection(used) == {("movie", FIRST)}, used
        return
    assert not set(before).intersection(used), used
    assert len(used) == 12 and any(tmdb >= 83000 for _, tmdb in used), used
    for kind, scores in (
        ("movie", [{"rtCritics": 0, "rtAudience": 82}, {}]),
        ("show", [{"rtCritics": 61, "rtAudience": 0}, {"rtAudience": 43}]),
    ):
        table = read(f"/library/{kind}s")
        rows = [dict(zip(table["columns"], row, strict=True)) for row in table["rows"]]
        for offset, expected in enumerate(scores):
            tmdb = FIRST + offset
            assert (kind, tmdb) in used, (kind, tmdb, used)
            row = next(r for r in rows if r["id"] == f"{kind}-{tmdb}")
            observed = {r["source"]:r["score"] for r in row["ratingSources"] if r["via"] == "seerr"}
            assert observed == expected, (kind, tmdb, observed, expected)
    assert before == [] and calls() == used, "Table reads performed an extra publisher lookup"


def exercise(docker, sql, fixture):
    def phase(name):
        docker("exec", fixture, "python", "/publisher_ratings_fixture.py", name)

    from test_plex_runtime import eventually
    phase("ready")
    # Discover is an internal schedule. Wait for its empty startup snapshot before seeding
    # the existing list, which the next scheduled ratings pass must share with held media.
    eventually("initial discovery snapshot", lambda: sql(
        "SELECT last_run_at IS NOT NULL FROM job_schedules WHERE key='seerr:discover'") == "t")
    # Represent an existing library with both kinds at the same TMDB IDs and a longer
    # discovery list. Every score is fetched by the real worker. No detail page is opened.
    sql(f"""BEGIN;
        INSERT INTO titles (ext_key,kind,tmdb_id,title,sort_title)
        SELECT k||':tmdb:'||n,k,n,k||' '||n,k||' '||n FROM
          (VALUES ('movie'),('show')) AS kinds(k) CROSS JOIN generate_series({FIRST},{FIRST+15}) n;
        INSERT INTO title_server (server,rating_key,title_id,server_kind,native_holding)
          SELECT 'existing-plex',kind||tmdb_id,id,'plex',true FROM titles;
        INSERT INTO discover_items (list,position,kind,tmdb_id,title)
          SELECT 'trending',n,'movie',83000+n,'Discover '||n FROM generate_series(1,50) n;
        UPDATE request_rating_windows SET next_batch_at=now()-interval '1 minute' WHERE connector='seerr';
        COMMIT""")
    phase("initial")
    phase("repeat")
    assert sql(f"""SELECT count(*) FROM request_rating_sets WHERE connector='seerr'
        AND kind='movie' AND tmdb_id={FIRST+1} AND readings='[]'
        AND retry_at>now()+interval '6 days'""") == "1", "No-score result lacked its cooldown"
    assert sql(f"""SELECT count(*) FROM request_rating_sets WHERE connector='seerr'
        AND kind='movie' AND tmdb_id={FIRST+2} AND observed_at IS NULL
        AND retry_at BETWEEN now() AND now()+interval '6 minutes'""") == "1", "Failure lost its retry"
    # Advance only this throwaway database between windows. A remote throttle must pause
    # this connector even when a new batch is otherwise due and there are uncached titles.
    open_window = "UPDATE request_rating_windows SET next_batch_at=now()-interval '1 minute' WHERE connector='seerr'"
    sql(open_window)
    phase("limit")
    assert sql("SELECT blocked_until>now()+interval '5 seconds' FROM request_rating_windows WHERE connector='seerr'") == "t"
    sql(open_window)
    phase("blocked")
    # Connector admission and the persisted cooldown both respect the remote deadline.
    eventually("the provider's actual Retry-After deadline", lambda: sql(
        "SELECT blocked_until<=now() FROM request_rating_windows WHERE connector='seerr'") == "t")
    sql(open_window)
    sql(f"UPDATE request_rating_sets SET retry_at=now() WHERE connector='seerr' AND kind='movie' AND tmdb_id={FIRST+2}")
    phase("recover")
    assert sql(f"SELECT observed_at IS NOT NULL AND jsonb_array_length(readings)=2 FROM request_rating_sets WHERE connector='seerr' AND kind='movie' AND tmdb_id={FIRST+2}") == "t"
    original = f" FROM request_rating_sets WHERE connector='seerr' AND kind='movie' AND tmdb_id={FIRST}"
    cached = "SELECT jsonb_build_array(readings,observed_at)::text" + original
    before = sql(cached)
    sql(open_window)
    sql(f"UPDATE request_rating_sets SET retry_at=now() WHERE connector='seerr' AND kind='movie' AND tmdb_id={FIRST}")
    phase("error-response")
    assert sql(cached) == before and sql("SELECT retry_at BETWEEN now() AND now()+interval '6 minutes'" + original) == "t"
    print("Scheduled publisher scores passed typed tables, zero and missing scores, fair coverage, bounded retries and recovery.")


if __name__ == "__main__":
    client(sys.argv[1])
