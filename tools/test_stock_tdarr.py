#!/usr/bin/env python3
"""Check the built controller and a stock Tdarr with disposable containers and synthetic media.

    python3 tools/test_stock_tdarr.py singularr:local

Requires Docker on Linux. No ports, host mounts or existing service credentials are used.
"""
import json
import os
import re
import secrets
import struct
import subprocess
import sys
import time
import traceback
from pathlib import Path

# The official Docker Hub image and its versioned manifest, including the bundled CLI tools.
TDARR = "haveagitgat/tdarr:3.10.00@sha256:98137b694eed678f14ebc5f1d594d87ff8086df5cbc04203a15a53d95fe518b7"
PG = "postgres:18-alpine"
MOVIE = "Fixture.2001.720p.mkv"
SOURCE = f"/stock/movies/{MOVIE}"
TEMPLATES = Path(__file__).resolve().parents[1] / "rules" / "flows"


def import_template(owner, key):
    text = (TEMPLATES / (key + ".toml")).read_text(encoding="utf-8")
    owner("processing/flows/import", {"file": text}, "POST")


def docker(*args, stdin=None, check=True, timeout=150):
    p = subprocess.run(["docker", *args], input=stdin, capture_output=True, text=True, timeout=timeout)
    if check and p.returncode:
        raise RuntimeError((p.stderr.strip() + " " + p.stdout.strip()).strip())
    return p.stdout.strip()


def wait(label, read, seconds=150):
    until = time.monotonic() + seconds
    last = None
    while time.monotonic() < until:
        try:
            last = read()
            if last:
                return last
        except (RuntimeError, json.JSONDecodeError) as err:
            last = str(err)
        time.sleep(2)
    raise RuntimeError(f"{label} timed out, last observation {last!r}")


def run_detail(owner, started, state, seconds=210, seen=None):
    def finished():
        detail = owner("processing/runs/" + started["id"])["controller"]
        actual = detail["run"]["state"]
        if seen is not None and (not seen or seen[-1] != actual):
            seen.append(actual)
        if actual == state:
            return detail
        if actual in ("failed", "refused", "checked", "cancelled", "imported", "placed"):
            raise AssertionError(str(detail["run"]))
        return None

    return wait("Singularr native run to reach " + state, finished, seconds)


def settings_setup(owner, inside, app):
    """Processing setup in Settings, in the built image with its own mounts and no flows folder:
    the roots saved in Settings are in force, hostile roots are refused at the field against the
    container's mounts, and the doctor names the setting."""
    key = "integrations.processing.queueRoots"
    roots = [{"id": "media", "path": "/stock/queue", "cache": "/stock/cache"}]

    def field(name=key):
        view = owner("settings")
        return next(f for s in view["sections"] for g in s.get("groups", []) for f in g.get("fields", [])
                    if f["key"] == name)

    def doctor():
        return docker("exec", app, "/app/singularrd", "doctor", check=False, timeout=120)

    for rows, why in [
        ([{**roots[0], "path": "/stock/../etc"}], "Row 1, Path: No empty, . or .. part in a path"),
        ([{**roots[0], "path": "stock/queue"}], "Row 1, Path: Absolute path starting with /"),
        ([{**roots[0], "path": "/stock/queue\nx"}], "Row 1, Path: No line breaks or control characters"),
        ([{**roots[0], "path": "/srv/queue"}], "Row 1, Path: outside the mounted volumes"),
    ]:
        try:
            owner("settings", {"values": {key: rows}}, "PATCH")
        except RuntimeError as err:
            assert why in str(err), (why, str(err))
        else:
            raise AssertionError(f"saved {rows}")
    containers = "integrations.processing.containers"
    assert field(containers)["value"] == ["mkv"]
    try:
        owner("settings", {"values": {containers: [f"v{i}" for i in range(65)]}}, "PATCH")
    except RuntimeError as err:
        assert "at most 64" in str(err), str(err)
    else:
        raise AssertionError("Accepted more than 64 containers")
    assert field(containers)["value"] == ["mkv"]
    saved = field()
    assert saved["source"] == "saved" and saved["editable"] and saved["value"] == roots, saved
    report = doctor()
    assert f"Queue root media: /stock/queue, writable ({key})" in report, report
    offline = docker("exec", "-e", "DATABASE_URL=postgres://test@127.0.0.1:1/test", app,
                     "/app/singularrd", "doctor", check=False, timeout=120)
    assert "The saved queue roots could not be read" in offline, offline
    assert "None set in " + key not in offline, offline
    print("PASS processing settings, container limit and queue diagnostics with and without a database", flush=True)


# The native runs' library: one folder per title, as Radarr keeps them, beside the queue on the
# one volume. The fixture Radarr below reports these titles and their files.
LIBRARY = "/stock/library"
QUALITY = {"quality": {"id": 4, "name": "HDTV-720p", "source": "television", "resolution": 720},
           "revision": {"version": 1, "real": 0, "isRepack": False}}
NATIVE_TITLES = [
    {"id": 124, "tmdb": 604, "file": 458, "title": "Native", "year": 2001,
     "name": "Native.2001.720p.mkv", "size": "128x96"},
    {"id": 125, "tmdb": 605, "file": 459, "title": "Small", "year": 2002,
     "name": "Small.2002.720p.mkv", "size": "128x96"},
    {"id": 126, "tmdb": 606, "file": 460, "title": "Large", "year": 2003,
     "name": "Large.2003.2160p.mkv", "size": "3840x2160"},
    {"id": 127, "tmdb": 607, "file": 461, "title": "Convert", "year": 2004,
     "name": "Convert.2004.720p.mkv", "size": "128x96", "template": "convert-hevc"},
    {"id": 128, "tmdb": 608, "file": 462, "title": "Encode", "year": 2005,
     "name": "Encode.2005.720p.mkv", "size": "256x144", "template": "convert-av1"},
    {"id": 129, "tmdb": 609, "file": 463, "title": "Scale", "year": 2006,
     "name": "Scale.2006.2160p.mkv", "size": "3840x2160", "template": "downscale-1080p"},
    {"id": 130, "tmdb": 610, "file": 464, "title": "Captions", "year": 2007,
     "name": "Captions.2007.720p.mkv", "size": "128x96", "template": "remove-image-subtitles"},
]
# The step runner's titles: a film whose German dub plays first beside its English original, with a
# commentary, English lines in full, an unmarked track of the foreign lines alone, and pictures.
OWN_TITLES = [
    {"id": 131, "tmdb": 611, "file": 465, "title": "Dubbed", "year": 2008,
     "name": "Dubbed.2008.720p.mkv", "size": "320x240"},
    {"id": 132, "tmdb": 612, "file": 466, "title": "Capped", "year": 2009,
     "name": "Capped.2009.720p.mkv", "size": "320x240"},
]
ALL_TITLES = NATIVE_TITLES + OWN_TITLES
for _t in ALL_TITLES:
    _t["folder"] = f"{LIBRARY}/{_t['title']} ({_t['year']})"

# A Radarr for the native runs' hand-back, standard library only, run in the Tdarr container: it
# reports each title's file as it is on disk now (so a placed file is the title's at the rescan),
# parses a name as the title's with one quality, and completes every command at once.
FIXTURE_RADARR = r"""
import json, os, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit
with open(sys.argv[1]) as given:
    FIXTURE = json.load(given)
MOVIES, QUALITY = FIXTURE["movies"], FIXTURE["quality"]
COMMANDS = {}
LANGUAGES = [{"id": 1, "name": "English"}]
STAMP = "2026-12-01T00:00:00Z"

def record(m):
    path = os.path.join(m["folder"], m["name"])
    if not os.path.isfile(path):
        return None
    return {"id": m["file"], "movieId": m["id"], "relativePath": m["name"], "path": path,
            "size": os.path.getsize(path), "dateAdded": STAMP, "quality": QUALITY,
            "languages": LANGUAGES, "customFormats": [], "customFormatScore": 0}

def movie(m):
    f = record(m)
    out = {"id": m["id"], "title": m["title"], "sortTitle": m["title"].lower(), "year": m["year"],
           "tmdbId": m["tmdb"], "path": m["folder"], "rootFolderPath": os.path.dirname(m["folder"]),
           "hasFile": f is not None, "monitored": True, "qualityProfileId": 1, "status": "released",
           "originalLanguage": LANGUAGES[0], "tags": [], "added": STAMP,
           "sizeOnDisk": f["size"] if f else 0}
    if f:
        out["movieFile"] = f
    return out

class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stdout.write(time.strftime("%H:%M:%S ") + (fmt % args) + "\n")
        sys.stdout.flush()

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        url = urlsplit(self.path)
        q, p = parse_qs(url.query), url.path
        by_id = {m["id"]: m for m in MOVIES}
        if p == "/api/v3/system/status":
            return self.answer(200, {"appName": "Radarr", "version": "5.26.2.10099"})
        if p == "/api/v3/movie":
            return self.answer(200, [movie(m) for m in MOVIES])
        if p.startswith("/api/v3/movie/"):
            m = by_id.get(int(p.rsplit("/", 1)[1] or 0))
            return self.answer(200, movie(m)) if m else self.answer(404, {"message": "NotFound"})
        if p == "/api/v3/moviefile":
            wanted = {int(x) for v in q.get("movieFileIds", []) for x in v.split(",") if x}
            if wanted:
                files = [record(m) for m in MOVIES if m["file"] in wanted]
            else:
                files = [record(by_id[int(i)]) for i in q.get("movieId", []) if int(i) in by_id]
            return self.answer(200, [f for f in files if f])
        if p == "/api/v3/parse":
            title = q.get("title", [""])[0]
            m = next((m for m in MOVIES if m["name"].rsplit(".", 1)[0] == title
                      or title.startswith(m["title"] + ".")), None)
            body = {"title": title, "languages": LANGUAGES, "customFormats": [],
                    "customFormatScore": 0,
                    "parsedMovieInfo": {"movieTitles": [m["title"]] if m else [],
                                        "year": m["year"] if m else 0, "quality": QUALITY}}
            if m:
                body["movie"] = movie(m)
            return self.answer(200, body)
        if p.startswith("/api/v3/command/"):
            c = COMMANDS.get(int(p.rsplit("/", 1)[1] or 0))
            return self.answer(200, c) if c else self.answer(404, {"message": "NotFound"})
        if p in ("/api/v3/queue", "/api/v3/history"):
            return self.answer(200, {"page": 1, "pageSize": 50, "totalRecords": 0, "records": []})
        if p == "/api/v3/rootfolder":
            return self.answer(200, [{"id": 1, "path": os.path.dirname(MOVIES[0]["folder"]),
                                      "accessible": True, "freeSpace": 1 << 34, "unmappedFolders": []}])
        if p == "/api/v3/qualityprofile":
            return self.answer(200, [{"id": 1, "name": "Any", "cutoff": 4, "upgradeAllowed": False,
                                      "items": []}])
        if p == "/api/v3/config/naming":
            return self.answer(200, {"renameMovies": False})
        return self.answer(200, [])

    def do_POST(self):
        size = int(self.headers.get("content-length") or 0)
        body = json.loads(self.rfile.read(size) or b"null")
        if urlsplit(self.path).path != "/api/v3/command" or not isinstance(body, dict):
            return self.answer(405, {"message": "Not served by the fixture"})
        cid = 1000 + len(COMMANDS)
        now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        COMMANDS[cid] = {"id": cid, "name": body.get("name"), "status": "completed",
                         "message": "Completed", "body": body, "queued": now, "started": now,
                         "ended": now}
        return self.answer(201, COMMANDS[cid])

ThreadingHTTPServer(("127.0.0.1", 7878), Handler).serve_forever()
"""


def bitmap_subtitle():
    """A small PGS display set with a single white rectangle, then a clear at one second."""
    def segment(ticks, kind, data):
        return struct.pack(">2sIIBH", b"PG", ticks, ticks, kind, len(data)) + data

    size = struct.pack(">HH", 128, 96)
    rect = struct.pack(">HHHH", 8, 8, 16, 8)
    lines = b"\x00\x90\x01\x00\x00" * 8
    return b"".join([
        segment(0, 0x16, size + bytes.fromhex("10 0000 80 00 00 01 0000 00 00 0008 0008")),
        segment(0, 0x17, b"\x01\x00" + rect),
        segment(0, 0x14, bytes.fromhex("0000 01 eb 80 80 ff")),
        segment(0, 0x15, bytes.fromhex("0000 00 c0") + (4 + len(lines)).to_bytes(3, "big") + rect[4:] + lines),
        segment(0, 0x80, b""),
        segment(90000, 0x16, size + bytes.fromhex("10 0001 00 00 00 00")),
        segment(90000, 0x80, b""),
    ])


def dubbed_film(inside, path, size):
    """The step runner's film: 6 s of video, the dub, the original, a commentary and three subtitles."""
    def lines(count):
        return "".join(f"{n + 1}\n00:00:0{n // 8},{n % 8 * 120:03d} --> 00:00:0{n // 8},{n % 8 * 120 + 100:03d}\nLine {n}\n\n"
                       for n in range(count))

    inside("python3", "-c", "import sys; open('/tmp/image.sup','wb').write(bytes.fromhex(sys.stdin.read()))",
           stdin=bitmap_subtitle().hex())
    inside("sh", "-c", "cat > /tmp/full.srt", stdin=lines(40))
    # The runner flags a track of foreign lines from five cues on.
    inside("sh", "-c", "cat > /tmp/foreign.srt", stdin=lines(6))
    sound = [x for hz in (410, 520, 300) for x in ("-f", "lavfi", "-i", f"sine=frequency={hz}:sample_rate=48000")]
    inside("ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=24", *sound,
           "-i", "/tmp/full.srt", "-i", "/tmp/foreign.srt", "-i", "/tmp/image.sup",
           *[x for n in range(7) for x in ("-map", str(n))], "-t", "6",
           "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "2M", "-c:s", "copy",
           "-c:a:0", "ac3", "-b:a:0", "448k", "-ac:a:0", "6", "-c:a:1", "flac", "-ac:a:1", "6",
           "-c:a:2", "aac", "-ac:a:2", "2",
           "-metadata:s:a:0", "language=ger", "-disposition:a:0", "default",
           "-metadata:s:a:1", "language=eng", "-disposition:a:1", "0",
           "-metadata:s:a:2", "language=eng", "-metadata:s:a:2", "title=Commentary", "-disposition:a:2", "0",
           "-metadata:s:s:0", "language=eng", "-metadata:s:s:1", "language=eng", "-metadata:s:s:2", "language=eng",
           "-disposition:s:0", "0", "-disposition:s:1", "0", "-disposition:s:2", "0", path)


def fixture_library(sql):
    # A start without the fixture manager can prune its unconfigured library.
    # Each catalog fixture supplies its own parent row.
    sql("INSERT INTO libraries (id,name) VALUES ('radarr','Movies') ON CONFLICT DO NOTHING;")


def native_setup(inside, sql, td):
    """The native runs' titles: each file in its folder of the library, owned by the placement
    worker's account (a replacement keeps the original's owner), and a catalog row as if read
    from Radarr. The fixture Radarr is started in the Tdarr container, on 127.0.0.1:7878 of the
    network Singularr shares."""
    inside("mkdir", "-p", LIBRARY)
    for t in OWN_TITLES:
        inside("mkdir", "-p", t["folder"])
        dubbed_film(inside, t["folder"] + "/" + t["name"], t["size"])
    for t in NATIVE_TITLES:
        inside("mkdir", "-p", t["folder"])
        rate = "2" if t["size"] == "3840x2160" else "12"
        tracks = []
        if t.get("template") == "remove-image-subtitles":
            inside("python3", "-c", "import sys; open('/tmp/image.sup','wb').write(bytes.fromhex(sys.stdin.read()))",
                   stdin=bitmap_subtitle().hex())
            inside("sh", "-c", "cat > /tmp/text.srt", stdin="1\n00:00:00,000 --> 00:00:01,000\nHello\n\n")
            tracks = ["-i", "/tmp/image.sup", "-i", "/tmp/text.srt", "-map", "0:v", "-map", "1:a",
                      "-map", "2:s", "-map", "3:s", "-c:s", "copy"]
        inside("ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", f"testsrc2=size={t['size']}:rate={rate}",
               "-f", "lavfi", "-i", "sine=frequency=410", *tracks, "-t", "2", "-c:v", "libx264", "-preset", "ultrafast",
               "-c:a", "aac", t["folder"] + "/" + t["name"])
    inside("chown", "-R", "10001:10001", LIBRARY)
    inside("chmod", "-R", "u=rwX,g=rwX,o=rX", LIBRARY)
    fixture_library(sql)
    # The rows as Radarr's sync writes them (a movie's key is movie:tmdb:<id>), so the sync from
    # the fixture Radarr updates these rows and makes no second title of the same movie.
    for t in ALL_TITLES:
        size = int(inside("stat", "-c", "%s", t["folder"] + "/" + t["name"]))
        sql(f"""
            INSERT INTO titles (ext_key,kind,tmdb_id,title,sort_title,year,original_language)
              VALUES ('movie:tmdb:{t['tmdb']}','movie',{t['tmdb']},'{t['title']}','{t['title'].lower()}',
                      {t['year']},'English');
            INSERT INTO title_engines (engine,engine_title_id,title_id,library_id,path)
              SELECT 'radarr',{t['id']},id,'radarr','{t['folder']}' FROM titles WHERE ext_key='movie:tmdb:{t['tmdb']}';
            INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
                                release_name,name_source,parsed,held,size_bytes)
              SELECT id,'radarr','radarr',{t['id']},{t['file']},'{t['name']}','{t['name']}','file','{{}}','{{}}',
                     {size}
              FROM titles WHERE ext_key='movie:tmdb:{t['tmdb']}';
        """)
    inside("sh", "-c", "cat > /tmp/fixture_radarr.py", stdin=FIXTURE_RADARR)
    inside("sh", "-c", "cat > /tmp/fixture_radarr.json",
           stdin=json.dumps({"movies": ALL_TITLES, "quality": QUALITY}))
    docker("exec", "-d", td, "sh", "-c",
           "python3 /tmp/fixture_radarr.py /tmp/fixture_radarr.json > /tmp/fixture_radarr.log 2>&1")
    wait("the fixture Radarr", lambda: json.loads(inside(
        "curl", "-fsS", "http://127.0.0.1:7878/api/v3/system/status")).get("appName") == "Radarr", 60)


def native_flows(owner, inside, report):
    """The native form (#254 S3) on stock Tdarr, through Singularr's own runs: Singularr reads the
    plugin catalog, compiles a flow of Tdarr's own plugins and applies it, one flow per variant
    with its libraries. Each run is planned and started through the API, as the health checks
    above are; the plan names its variant's library, the run is staged with its queue file
    <stem>.source, enqueued, converted by Tdarr, read back from the output moved beside the queue
    file, verified, placed by the placement worker in the title's folder and confirmed by the
    manager's rescan: it closes placed."""
    def probe(path):
        return json.loads(inside("ffprobe", "-v", "error", "-show_entries", "stream=codec_name,width,height",
                                 "-select_streams", "v:0", "-of", "json", path))["streams"][0]

    # The lines of Tdarr's own plugins, as this Tdarr serves them, that the native form's choices
    # rest on (finding 9 of review 1): when the resolution plugin scales, the 10 bit profile, the
    # encoder's hardware switch, where Set container reads the container, Remove stream by
    # property's codecType. Printed for the record; the runs below are the check.
    print(inside("sh", "-c", r"""
for name in ffmpegCommandSetVdeoResolution ffmpegCommandSet10Bit ffmpegCommandSetVideoEncoder \
            ffmpegCommandSetContainer ffmpegCommandRemoveStreamByProperty; do
  for f in $(find /app -path "*CommunityFlowPlugins/ffmpegCommand/$name/*/index.js" 2>/dev/null | head -2); do
    echo "== $f"
    grep -n -E "video_resolution|main10|hardwareEncoding|getContainer|inputFileObj.container|codecType" "$f" | head -12
  done
done""", check=False), flush=True)

    def run_to_placed(key, t):
        ask = {"service": "tdarr", "flow": key, "title": f"movie-{t['tmdb']}", "file": t["name"]}
        plan = owner("processing/plans", ask, "POST")
        assert plan["canRun"], (key, t["name"], plan.get("why"), plan.get("plan"))
        started = owner("processing/runs", ask, "POST")["run"]
        seen = []
        try:
            detail = run_detail(owner, started, "placed", seconds=300, seen=seen)
        except (AssertionError, RuntimeError):
            report(started, key, seen)
            raise
        run = detail["run"]
        # The queue file was the run's input to the end: the output was read beside it as
        # <stem>.<container>, never in its place.
        result = detail["result"] or {}
        assert result.get("ok") is True and result.get("form") == "native", result
        queued = t["name"].rsplit(".", 1)[0]
        assert result["output"]["path"].endswith("/" + queued + ".mkv"), result
        assert (run.get("queuePath") or queued + ".source").endswith(queued + ".source"), run
        placed = (detail["handback"] or {}).get("placed") or {}
        assert placed.get("by") == "placement-worker", detail["handback"]
        return plan, detail

    base = {"kind": "video", "codec": "hevc", "quality": {"cq": 32}, "preset": "ultrafast"}
    verify = {"kind": "verify", "video_coverage": 0.9}
    flows = {
        "native-hevc": [base, verify],
        # 2160p files: H.264 scaled to 1080p; every other file the base HEVC. A scale only for
        # 2160p files is Tdarr's own (its plugin scales up as well as down), so the small file
        # is never scaled up.
        "native-two": [{**base, "by_height": {"2160p": {"codec": "h264", "quality": {"cq": 30},
                                                         "scale": "1080p"}}}, verify],
    }
    cards = {}
    for key, steps in flows.items():
        at = "processing/flows/" + key
        owner(at, {"key": key, "name": "Native " + key, "steps": steps, "output": {"to": "in_place"}}, "PUT")
        card = owner(at + "/tdarr")
        assert card["apply"]["enabled"], card.get("writtenError") or card["apply"]
        written = card["written"]
        plugins = [n["pluginName"] for n in written["flow"]["flowPlugins"]]
        assert plugins[0] == "inputFile" and plugins[-1] == "moveToOriginalDirectory", plugins
        assert "runCli" not in plugins and written["plugins"]["ffmpegCommandSetVideoEncoder"], written
        applied = owner(at + "/apply", {"hash": card["apply"]["hash"]}, "POST")
        if applied.get("state") != "available":
            # Each variant's flow, then the libraries: past the route's wait, the card says.
            wait(f"{key} applied", lambda: owner(at + "/tdarr")["state"] == "available", seconds=120)
        cards[key] = written
    one = cards["native-hevc"]
    assert one["flow"]["_id"] == "singularr-native-hevc" and not one.get("more"), one["flow"]["_id"]
    two = cards["native-two"]
    variants = two["variants"]
    assert len(variants) == 2 and len(two["more"]) == 1, variants
    libraries = {l["library"]["_id"]: l["library"]["flowId"] for l in two["libraries"]}
    assert set(libraries) == {f"singularr-native-two-{v}-media" for v in variants}, libraries

    # One variant: today's ids, the run placed, the library file now HEVC.
    native, small, large = NATIVE_TITLES[:3]
    plan, _ = run_to_placed("native-hevc", native)
    assert plan["library"] == "singularr-native-hevc-media", plan["library"]
    got = probe(native["folder"] + "/" + native["name"])
    assert got["codec_name"] == "hevc", got
    print("PASS stock Tdarr 3.10.00 native HEVC run: planned, converted beside its queue file, "
          "verified, placed and confirmed by the rescan", flush=True)

    # Two variants: each file's plan names its own variant's library, and each placed output is
    # that variant's: HEVC at the small file's size, H.264 scaled to 1080p for the 2160p file.
    planned = {}
    for t, codec, height in ((small, "hevc", 96), (large, "h264", 1080)):
        plan, _ = run_to_placed("native-two", t)
        planned[t["name"]] = plan["library"]
        assert plan["library"] in libraries, (plan["library"], libraries)
        got = probe(t["folder"] + "/" + t["name"])
        assert (got["codec_name"], got["height"]) == (codec, height), (t["name"], got)
    assert len(set(planned.values())) == 2, planned
    print("PASS stock Tdarr 3.10.00 native flow of two variants: each run in its own variant's "
          "library, placed; the file below 1080p not scaled up", flush=True)

    def streams(path):
        return json.loads(inside("ffprobe", "-v", "error", "-show_entries",
                                 "stream=codec_name,width,height,pix_fmt", "-of", "json", path))["streams"]

    # Import each shipped file without altering the destination or substituting easier settings.
    for t in NATIVE_TITLES[3:]:
        key = t["template"]
        print(f"Checking stock template {key}", flush=True)
        path = t["folder"] + "/" + t["name"]
        if key == "remove-image-subtitles":
            assert [s["codec_name"] for s in streams(path)] == ["h264", "aac", "hdmv_pgs_subtitle", "subrip"]
        import_template(owner, key)
        at = "processing/flows/" + key
        card = owner(at + "/tdarr")
        assert card["apply"]["enabled"], (key, card.get("writtenError") or card["apply"])
        owner(at + "/apply", {"hash": card["apply"]["hash"]}, "POST")
        wait(f"{key} applied", lambda: owner(at + "/tdarr")["state"] == "available", seconds=120)
        run_to_placed(key, t)
        result = streams(path)
        video = result[0]
        if key == "remove-image-subtitles":
            assert [s["codec_name"] for s in result] == ["h264", "aac", "subrip"], result
        elif key == "convert-av1":
            assert video["codec_name"] == "av1" and video["pix_fmt"] == "yuv420p10le", result
        else:
            assert video["codec_name"] == "hevc", result
            if key == "downscale-1080p":
                assert (video["width"], video["height"]) == (1920, 1080), result
        if key in ("convert-hevc", "convert-av1"):
            # After placement the file name can still describe the old input.
            ask = {"service": "tdarr", "flow": key, "title": f"movie-{t['tmdb']}", "file": t["name"]}
            again = owner("processing/plans", ask, "POST")
            reason = "Already HEVC" if key == "convert-hevc" else "Already AV1"
            assert not again["canRun"] and again["plan"]["reason"] == reason, (key, again)
            print(f"PASS stock template {key} skipped its own output", flush=True)
        print(f"PASS stock template {key} placed: {result}", flush=True)


def step_plugin(inside):
    """The step runner's versions in Tdarr's catalog of local plugins."""
    ask = json.dumps({"data": {"pluginType": "Local", "string": "singularrStep"}})
    found = json.loads(inside("curl", "-fsS", "-X", "POST", "-H", "content-type: application/json",
                              "--data-binary", "@-", "http://127.0.0.1:8266/api/v2/search-flow-plugins", stdin=ask))
    return [p["version"] for p in found[0] if p["pluginName"] == "singularrStep"]


def install_runner(inside, td, plugin, place):
    """The step runner as a person installs it: the file Singularr offers, at the place it names."""
    assert step_plugin(inside) == [], "the stock image has the plugin"
    path = "/app/server/Tdarr/Plugins/" + place
    inside("mkdir", "-p", os.path.dirname(path))
    inside("tee", path, stdin=plugin)
    inside("chown", "-R", "10001:10001", "/app/server/Tdarr/Plugins/FlowPlugins/LocalFlowPlugins")
    try:
        wait("the step runner without a restart", lambda: step_plugin(inside), 20)
        print("Tdarr found the step runner without a restart", flush=True)
    except RuntimeError:
        docker("restart", td)
        wait("Tdarr after its restart", lambda: json.loads(inside(
            "curl", "-fsS", "http://127.0.0.1:8266/api/v2/get-nodes")))
        print(f"Tdarr found the step runner after a restart: {wait('the step runner', lambda: step_plugin(inside))}",
              flush=True)


def runner_flows(owner, inside, report):
    """The step runner on stock Tdarr, through Singularr's own runs: what Tdarr's plugins cannot make.
    A film goes through every kind of step; a second one through a capped encode with its audio kept."""
    def streams(path):
        out = json.loads(inside("ffprobe", "-v", "error", "-show_entries",
                                "stream=codec_name,codec_type,pix_fmt,channels:stream_tags=language,title"
                                ":stream_disposition=default,forced", "-of", "json", path))["streams"]
        return [(s["codec_name"], (s.get("tags") or {}).get("language"), s.get("channels") or s.get("pix_fmt"),
                 s["disposition"]["default"], s["disposition"]["forced"]) for s in out]

    seen = wait("the step runner in Singularr", lambda: owner("processing/flows")["controller"]["stepRunner"]["fits"]
                and owner("processing/flows")["controller"], 90)
    assert seen["runner"] and seen["stepRunner"]["installed"] == seen["stepRunner"]["version"], seen
    verify = {"kind": "verify", "health": "thorough", "video_coverage": 0.9, "tracks_agree": {"share": 0.05}}
    flows = {
        "own-every": [
            {"kind": "check", "when": {"file": {"max_size_gb": 0.000001}}, "then": "skip", "reason": "Tiny"},
            {"kind": "choose_by_probe", "probe": {"codec": "hevc", "quality": {"cq": 30}}, "threshold_kbps": 90000,
             "clean": {"codec": "hevc", "quality": {"qp": 30}, "bit_depth": 10},
             "grainy": {"codec": "hevc", "quality": {"vbr_kbps": 300, "peak_kbps": 500}}},
            {"kind": "audio", "default": "original", "languages": "original", "codec": "opus",
             "compat": {"codec": "ac3", "channels": "5.1", "kbps": 448}, "commentary": "drop"},
            {"kind": "subtitles", "keep_text": ["eng"], "drop_bitmap": True, "flag_forced": True, "retry_without": True},
            {"kind": "container", "format": "mkv"}, verify],
        "own-capped": [
            {"kind": "video", "codec": "hevc", "quality": {"cq": 28}, "cap": {"of_source": 0.7}},
            {"kind": "audio", "codec": "copy", "commentary": "drop",
             "compat": {"codec": "aac", "channels": "2.0", "kbps": 128}},
            {**verify, "health": "quick"}],
    }
    want = {
        "own-every": [("hevc", None, "yuv420p10le", None, 0), ("opus", "eng", 6, 1, 0), ("ac3", "eng", 6, 0, 0),
                      ("subrip", "eng", None, 0, 0), ("subrip", "eng", None, 0, 1)],
        "own-capped": [("hevc", None, "yuv420p", None, 0), ("ac3", "ger", 6, 1, 0), ("aac", "ger", 2, 0, 0),
                       ("flac", "eng", 6, 0, 0), ("subrip", "eng", None, 0, 0), ("subrip", "eng", None, 0, 0),
                       ("hdmv_pgs_subtitle", "eng", None, 0, 0)],
    }
    for (key, steps), t in zip(flows.items(), OWN_TITLES):
        print(f"Checking the step runner's flow {key}", flush=True)
        at = "processing/flows/" + key
        saved = owner(at, {"key": key, "name": "Runner " + key, "steps": steps, "output": {"to": "in_place"}}, "PUT")
        assert saved["draft"] is False, saved
        card = owner(at + "/tdarr")
        assert card["apply"]["enabled"], card.get("writtenError") or card["apply"]
        nodes = [n for n in card["written"]["flow"]["flowPlugins"] if n["pluginName"] == "singularrStep"]
        assert [n["inputsDB"] for n in nodes] == [{"step": str(i)} for i in range(len(nodes))], nodes
        owner(at + "/apply", {"hash": card["apply"]["hash"]}, "POST")
        wait(f"{key} applied", lambda: owner(at + "/tdarr")["state"] == "available", seconds=120)
        path = t["folder"] + "/" + t["name"]
        print("before", streams(path), flush=True)
        ask = {"service": "tdarr", "flow": key, "title": f"movie-{t['tmdb']}", "file": t["name"]}
        plan = owner("processing/plans", ask, "POST")
        assert plan["canRun"], (key, plan.get("why"), plan.get("plan"))

        def ran(state, **more):
            started, states = owner("processing/runs", {**ask, **more}, "POST")["run"], []
            try:
                return run_detail(owner, started, state, seconds=300, seen=states)
            except (AssertionError, RuntimeError):
                report(started, key, states)
                raise

        if key == "own-every":
            # A trial first: encoded beside the queue file, compared, and the library's file untouched.
            assert plan["canTrial"], plan
            before = streams(path)
            tried = ran("checked", trial=True)
            assert tried["comparison"]["verified"] is True, tried["comparison"]
            assert tried["canRemoveFiles"] and streams(path) == before, tried
            left = owner(f"processing/runs/{tried['run']['id']}/remove-files", None, "POST")
            print(f"PASS stock Tdarr 3.10.00 trial of {key}: verified, compared, files removed; "
                  f"{json.dumps(left)[:160]}", flush=True)
        detail = ran("placed")
        done = [(x["kind"], x["state"]) for x in detail["steps"]]
        # Placement is Singularr's own last step.
        assert all(state == "done" for _, state in done), done
        assert "step runner" in json.dumps(detail["steps"][0]["evidence"]), detail["steps"][0]
        got = streams(path)
        print(f"after {got}; steps {[k for k, _ in done]}", flush=True)
        # Which video track is marked default is the file's own affair.
        assert [(a, b, c, None if a == "hevc" else d, e) for a, b, c, d, e in got] == want[key], (got, want[key])
        print(f"PASS stock Tdarr 3.10.00 ran {key} in the step runner and placed it", flush=True)


def check(image):
    name = "singularr-stock-" + os.environ.get("SINGULARR_CHECK_PREFIX", "") + secrets.token_hex(6)
    td, pg, app, vol, writer, ipc = [f"{name}-{suffix}" for suffix in ("td", "pg", "app", "media", "writer", "ipc")]
    edge, password, radarr_key = secrets.token_hex(24), secrets.token_hex(24), secrets.token_hex(16)

    def inside(*args, **kwargs):
        return docker("exec", "-i", td, *args, **kwargs)

    def owner(path, body=None, method="GET"):
        args = ["curl", "--fail-with-body", "-sS", "--max-time", "65", "-X", method,
                "-H", "x-auth-request-email: owner@example.com", "-H", "x-edge-token: " + edge]
        data = None
        if body is not None:
            args += ["-H", "content-type: application/json", "--data-binary", "@-"]
            data = json.dumps(body)
        return json.loads(inside(*args, "http://127.0.0.1:3000/api/v1/" + path, stdin=data))

    def digest():
        return inside("sha256sum", SOURCE).split()[0]

    def sql(stmt):
        return docker("exec", "-i", pg, "psql", "-XAt", "-v", "ON_ERROR_STOP=1",
                      "-U", "singularr", "-d", "singularr", stdin=stmt)

    def start_app(*more):
        docker("run", "-d", "--name", app, "--network", "container:" + td, "-v", vol + ":/stock",
               "-e", f"DATABASE_URL=postgres://singularr:{password}@{pg}:5432/singularr",
               "-e", "SINGULARR_OWNER_EMAILS=owner@example.com", "-e", "SINGULARR_EDGE_TOKEN=" + edge,
               "-e", "SINGULARR_TRUSTED_PROXY_IPS=127.0.0.1", "-e", "TDARR_URL=http://127.0.0.1:8266",
               "-e", "SINGULARR_SYNC_PROCESSING_SECS=15", *more, image)
        wait("Singularr", lambda: inside("curl", "-fsS", "http://127.0.0.1:3000/healthz"))

    def report_run(started, key, seen):
        """What a native run that did not close placed left: its detail, the logs of Singularr,
        the placement worker and the fixture Radarr, and Tdarr's job reports. Its few telling
        lines are kept for the failure block: the states it went through, the run, its steps,
        result and hand-back, the job as Tdarr gives it, and the run's folder."""
        notes.append(f"run {started['id']} of {key}, states: {' > '.join(seen) or 'none read'}")
        try:
            whole = owner("processing/runs/" + started["id"])
            d = whole.get("controller") or {}
            notes.append("  run " + json.dumps(d.get("run"))[:300])
            notes.append("  steps " + json.dumps([(x.get("kind"), x.get("state"), x.get("evidence"))
                                                  for x in d.get("steps") or []])[:300])
            notes.append("  result " + json.dumps(d.get("result"))[:200] + "; handback "
                         + json.dumps(d.get("handback"))[:200])
            queue = (d.get("run") or {}).get("queuePath") or ""
            for path in (queue, queue.rsplit(".", 1)[0] + ".mkv"):
                ask = json.dumps({"data": {"collection": "FileJSONDB", "mode": "getById", "docID": path}})
                held = inside("curl", "-sS", "-X", "POST", "-H", "content-type: application/json", "--data-binary",
                              "@-", "http://127.0.0.1:8266/api/v2/cruddb", stdin=ask, check=False).strip()
                record = json.loads(held) if held.startswith("{") else {}
                notes.append(f"  Tdarr's record of {path.rsplit('/', 1)[-1]}: "
                             + (json.dumps({k: record.get(k) for k in ("TranscodeDecisionMaker", "DB", "container")})
                                if record else repr(held[:80])))
        except Exception as err:  # the report is best effort: the assertion stays the failure
            notes.append(f"  not read ({err})")
        listing = inside("sh", "-c", f"find /stock/queue/{key} -mindepth 1 -maxdepth 3 -printf '%M %u:%g %s %P\\n'"
                         " | head -6", check=False)
        notes.extend("  " + line for line in listing.splitlines())
        for label, read in (
            ("run", lambda: json.dumps(owner("processing/runs/" + started["id"]), indent=1)[:12000]),
            ("singularr log", lambda: docker("logs", "--tail", "150", app, check=False)),
            ("placement worker log", lambda: docker("logs", "--tail", "60", writer, check=False)),
            ("fixture radarr log", lambda: inside("tail", "-n", "80", "/tmp/fixture_radarr.log", check=False)),
            ("run folders", lambda: inside("ls", "-laR", "/stock/queue", check=False)[:6000]),
            ("library", lambda: inside("ls", "-laR", LIBRARY, check=False)),
            ("Tdarr job reports", lambda: inside("sh", "-c", "for f in $(ls -t $(find /app/server/Tdarr/DB2/JobReports "
                                                 "-name '*.txt') | head -3); do echo \"== $f\"; tail -n 60 \"$f\"; done",
                                                 check=False)),
        ):
            try:
                text = read()
            except Exception as err:  # the report is best effort: the assertion stays the failure
                text = f"(not read: {err})"
            print(f"--- {label}\n{text}", flush=True)

    def failed(err):
        """The failure in few lines, from a line that starts `error: `: tools/ci-check.sh shows a
        failed job's log from the first such line, 40 lines at most."""
        print(f"error: the stock Tdarr check failed at {stage[0]}: {type(err).__name__}: {str(err)[:500]}",
              flush=True)
        for f in traceback.extract_tb(err.__traceback__)[-3:]:
            print(f"  at {os.path.basename(f.filename)}:{f.lineno} in {f.name}", flush=True)
        for note in notes[-13:]:
            print("  " + note[:320], flush=True)
        job = subprocess.run(["docker", "exec", td, "sh", "-c", "f=$(ls -t $(find /app/server/Tdarr/DB2/JobReports "
                              "-name '*.txt') 2>/dev/null | head -1); [ -n \"$f\" ] && tail -n 5 \"$f\""],
                             capture_output=True, text=True).stdout.strip().splitlines()
        print("  Tdarr's last job report:", flush=True)
        for line in job[-5:]:
            print("    " + line[:220], flush=True)
        for label, container, pick, lines in (("Singularr", app, "WARN|ERROR", 6), ("Tdarr", td, "rror|ail", 3),
                                              ("placement worker", writer, ".", 2)):
            p = subprocess.run(["docker", "logs", "--tail", "400", container], capture_output=True, text=True)
            text = [line for line in (p.stdout + p.stderr).splitlines() if re.search(pick, line)][-lines:]
            print(f"  {label} log ({pick}):", flush=True)
            for line in text:
                print("    " + re.sub(r"\x1b\[[0-9;]*m", "", line)[:220], flush=True)

    stage, notes = ["start"], []
    try:
        docker("network", "create", name)
        docker("volume", "create", vol)
        docker("run", "-d", "--name", pg, "--network", name, "--tmpfs", "/var/lib/postgresql",
               "-e", "POSTGRES_USER=singularr", "-e", "POSTGRES_PASSWORD=" + password, PG)
        docker("run", "-d", "--name", td, "--network", name, "-v", vol + ":/stock",
               "--cpus", "2", "--memory", "3g", "-e", "internalNode=true", "-e", "nodeName=fixture",
               "-e", "serverIP=127.0.0.1", "-e", "serverPort=8266", "-e", "webUIPort=8265",
               "-e", "inContainer=true", "-e", "openBrowser=false", "-e", "auth=false",
               "-e", "transcodecpuWorkers=1", "-e", "transcodegpuWorkers=0",
               "-e", "healthcheckcpuWorkers=0", "-e", "healthcheckgpuWorkers=0",
               # Tdarr as Singularr's account (the image's user and group), as an installation
               # shares the queue's group: it reads a staged input (mode 0440) and its output
               # in the run folder is Singularr's to keep.
               "-e", "PUID=10001", "-e", "PGID=10001", "-e", "UMASK=002", "-e", "UMASK_SET=002", TDARR)
        stage[0] = "Tdarr's start"
        wait("Tdarr server", lambda: json.loads(inside("curl", "-fsS", "http://127.0.0.1:8266/api/v2/status")).get("version") == "3.10.00")
        wait("Tdarr CPU node", lambda: json.loads(inside("curl", "-fsS", "http://127.0.0.1:8266/api/v2/get-nodes")))
        for folder in ("queue", "cache", "movies"):
            inside("mkdir", "-p", "/stock/" + folder)
            inside("chmod", "0777", "/stock/" + folder)
        inside("ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=128x96:rate=12",
               "-f", "lavfi", "-i", "sine=frequency=410", "-t", "2", "-c:v", "mpeg4", "-c:a", "aac", SOURCE)
        original, size = digest(), int(inside("stat", "-c", "%s", SOURCE))
        stage[0] = "Singularr's start"
        start_app()
        # Supply a fixture catalog row as if read from a manager. The test runs no manager.
        fixture_library(sql)
        sql(f"""
            INSERT INTO titles (ext_key,kind,tmdb_id,title,sort_title,year,original_language)
              VALUES ('movie:603','movie',603,'Fixture','fixture',2001,'English');
            INSERT INTO title_engines (engine,engine_title_id,title_id,library_id,path)
              SELECT 'radarr',123,id,'radarr','/stock/movies' FROM titles WHERE ext_key='movie:603';
            INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
                                release_name,name_source,parsed,held,size_bytes)
              SELECT id,'radarr','radarr',123,456,'{MOVIE}','{MOVIE}','file','{{}}','{{}}',{size}
              FROM titles WHERE ext_key='movie:603';
        """)
        owner("integrations/tdarr", {"access": "act"}, "PATCH")
        # No flows folder: the queue root and the library defaults are set in Settings alone.
        owner("settings", {"values": {
            "integrations.processing.queueRoots": [{"id": "media", "path": "/stock/queue", "cache": "/stock/cache"}],
            "integrations.processing.containers": [".MKV", "mkv"], "integrations.processing.scanThreads": 1}}, "PATCH")
        for mode in ("quick", "thorough"):
            key = "health-" + mode
            stage[0] = "the health check " + mode
            at = "processing/flows/" + key
            if mode == "quick":
                import_template(owner, key)
            else:
                owner(at, {"key": key, "name": "Fixture " + mode, "steps": [{"kind": "verify", "health": mode}],
                           "output": {"to": "check_only"}}, "PUT")
            card = owner(at + "/tdarr")
            assert card["apply"]["enabled"], card.get("writtenError") or card["apply"]
            nodes = card["written"]["flow"]["flowPlugins"]
            assert [n["pluginName"] for n in nodes] == ["inputFile", "runHealthCheck"]
            assert nodes[1]["inputsDB"] == {"type": mode, "gpuAcceleration": "none"}
            applied = owner(at + "/apply", {"hash": card["apply"]["hash"]}, "POST")
            assert applied["state"] == "available", applied
            live, = owner(at + "/tdarr")["live"]["libraries"]
            assert live["document"]["containerFilter"] == "mkv", live
            # Tdarr scans queues which Singularr creates on the shared mount at stage time.
            ask = {"service": "tdarr", "flow": key, "title": "movie-603", "file": MOVIE}
            plan = owner("processing/plans", ask, "POST")
            assert plan["canRun"], plan.get("why")
            if mode == "quick":
                # Pause the hand queue so the worker edit lands after admission, before staging.
                owner("processing/queue", {"limits": {"all": 1}, "paused": {"hand": True}}, "PATCH")
                before = int(sql("SELECT count(*) FROM acts WHERE action='enqueue'"))
            started = owner("processing/runs", ask, "POST")["run"]
            assert started["state"] == "queued"
            if mode == "quick":
                # Change the fixture flow only, on this test's disposable Tdarr.
                flow = card["written"]["flow"]
                assert flow["_id"] == "singularr-health-quick"
                flow["flowPlugins"][1]["inputsDB"]["type"] = "thorough"
                edit = {"collection": "FlowsJSONDB", "mode": "update", "docID": flow["_id"], "obj": flow}
                inside("curl", "-fsS", "--max-time", "20", "-H", "content-type: application/json",
                       "--data-binary", "@-", "http://127.0.0.1:8266/api/v2/cruddb",
                       stdin=json.dumps({"data": edit}))
                wait("changed health flow", lambda: owner(at + "/tdarr")["state"] == "degraded")
                owner("processing/queue", {"paused": {"hand": False}}, "PATCH")

                def held():
                    run = owner("processing/runs/" + started["id"])["controller"]["run"]
                    assert run["state"] in ("queued", "staged"), run
                    return run["state"] == "staged" and run.get("detail") == "Changed in Tdarr"

                wait("held check", held)
                assert int(sql("SELECT count(*) FROM acts WHERE action='enqueue'")) == before
                held_card = owner(at + "/tdarr")
                assert not held_card["apply"]["enabled"] and held_card["restore"]["enabled"], held_card["restore"]
                assert held_card.get("adopt") is None, "an admitted plan cannot be silently replaced"
                # The edited flow cannot hold a different file in a different flow.
                second = "Other.2001.720p.mkv"
                inside("cp", SOURCE, "/stock/movies/" + second)
                sql(f"""
                    INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,
                                        relative_path,release_name,name_source,parsed,held,size_bytes)
                      SELECT title_id,library_id,engine,engine_title_id,455,'{second}','{second}',
                             'file','{{}}','{{}}',{size} FROM copies WHERE engine_file_id=456;
                """)
                other = "processing/flows/health-independent"
                owner(other, {"key": "health-independent", "name": "Independent check",
                              "steps": [{"kind": "verify", "health": "quick"}],
                              "output": {"to": "check_only"}}, "PUT")
                owner(other + "/apply", {"hash": owner(other + "/tdarr")["apply"]["hash"]}, "POST")
                request = {**ask, "file": second, "flow": "health-independent"}
                initial = owner("processing/plans", request, "POST")["flow"]
                independent = owner("processing/runs", request, "POST")["run"]
                # Save a different draft after enqueue. It must not replace the running plan.
                wait("independent enqueue", lambda:
                     int(sql("SELECT count(*) FROM acts WHERE action='enqueue'")) == before + 1)
                snapshot = """SELECT flow_version, plan->'frame'->>'steps_hash'
                              FROM processing_runs WHERE flow_key='health-independent'"""
                pinned = f"{initial['version']}|{initial['stepsHash']}"
                assert sql(snapshot).strip() == pinned
                saved = owner(other, {"key": "health-independent", "name": "Independent check",
                                      "steps": [{"kind": "verify", "health": "thorough"}],
                                      "output": {"to": "check_only"}}, "PUT")
                assert saved["version"] == initial["version"] + 1
                run_detail(owner, independent, "checked")
                assert sql(snapshot).strip() == pinned
                assert held(), "the edited flow was released by an unrelated check"
                assert int(sql("SELECT count(*) FROM acts WHERE action='enqueue'")) == before + 1
                before += 1
                print("PASS stock Tdarr kept the independent run's starting version and hash while the edited flow stayed held", flush=True)
                owner(at + "/restore", None, "POST")
                wait("restored health flow", lambda: owner(at + "/tdarr")["state"] == "available")

            detail = run_detail(owner, started, "checked")
            if mode == "quick":
                assert detail["run"]["id"] == started["id"]
                assert int(sql("SELECT count(*) FROM acts WHERE action='enqueue'")) == before + 1
                print("PASS stock Tdarr held the changed health check and resumed the same run once after Restore",
                      flush=True)
            assert detail["handback"] is None and detail["result"] is None
            step, = detail["steps"]
            assert step["state"] == "done" and step["evidence"]["plugin"] == "runHealthCheck"
            assert step["tdarrJob"], "native job report missing"
            assert digest() == original, f"{mode} changed the original media"
            report = inside("python3", "-c",
                "from pathlib import Path; import sys; root=Path('/app/server/Tdarr/DB2/JobReports'); "
                "print(next(p for p in root.rglob('*.txt') if sys.argv[1] in p.name).read_text())", step["tdarrJob"])
            cli = "HandBrakeCLI" if mode == "quick" else "ffmpeg"
            assert f"Running health check of type {mode}" in report and cli in report, mode
            print(f"PASS stock Tdarr 3.10.00 {mode}, original SHA-256 {original}", flush=True)
        # The old quick run is closed. Adopt a worker edit and start a fresh plan.
        stage[0] = "adopting an edited health flow"
        at = "processing/flows/health-quick"
        worker_edit = owner(at + "/tdarr")["written"]["flow"]
        worker_edit["flowPlugins"][1]["inputsDB"]["type"] = "thorough"
        edit = {"collection": "FlowsJSONDB", "mode": "update", "docID": worker_edit["_id"], "obj": worker_edit}
        inside("curl", "-fsS", "--max-time", "20", "-H", "content-type: application/json",
               "--data-binary", "@-", "http://127.0.0.1:8266/api/v2/cruddb", stdin=json.dumps({"data": edit}))
        preview = owner(at + "/tdarr")
        assert preview.get("adopt"), preview.get("adoptReason")
        adopted = owner(at + "/adopt", preview["adopt"], "POST")
        assert adopted["state"] == "available" and adopted["apply"]["version"] == 2, adopted
        ask = {"service": "tdarr", "flow": "health-quick", "title": "movie-603", "file": MOVIE}
        started = owner("processing/runs", ask, "POST")["run"]
        confirmed = run_detail(owner, started, "checked")
        checked, = confirmed["steps"]
        report = inside("python3", "-c",
            "from pathlib import Path; import sys; root=Path('/app/server/Tdarr/DB2/JobReports'); "
            "print(next(p for p in root.rglob('*.txt') if sys.argv[1] in p.name).read_text())", checked["tdarrJob"])
        assert "Running health check of type thorough" in report and digest() == original
        print("PASS stock Tdarr adopted quick to thorough as version 2 and checked a fresh plan", flush=True)
        # Keep the Matroska headers readable so the catalog probe succeeds. Damage every
        # coded video packet, then independently confirm FFmpeg returns a hard decoding error.
        stage[0] = "the damaged file"
        bad_name = "Damaged.2001.720p.mkv"
        bad_path = "/stock/movies/" + bad_name
        inside("ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=128x96:rate=12",
               "-t", "2", "-c:v", "libx264", "-an", bad_path)
        inside("python3", "-", bad_path, stdin="""
from pathlib import Path
import json, random, subprocess, sys
path = Path(sys.argv[1])
packets = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v",
    "-show_packets", "-show_entries", "packet=pos,size", "-of", "json", str(path)]))["packets"]
raw, random_bytes = bytearray(path.read_bytes()), random.Random(2026)
for pkt in packets:
    start, count = int(pkt["pos"]) + 8, int(pkt["size"]) - 12
    if count > 0:
        raw[start:start + count] = random_bytes.randbytes(count)
path.write_bytes(raw)
result = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-f", "null", "-"], capture_output=True)
assert result.returncode != 0, "fixture was still decodable"
""")
        damaged_digest = inside("sha256sum", bad_path).split()[0]
        damaged_size = int(inside("stat", "-c", "%s", bad_path))
        sql(f"""
            INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,relative_path,
                                release_name,name_source,parsed,held,size_bytes)
              SELECT title_id,library_id,engine,engine_title_id,457,'{bad_name}','{bad_name}',
                     'file','{{}}','{{}}',{damaged_size}
              FROM copies WHERE engine_file_id=456;
        """)
        ask = {"service":"tdarr","flow":"health-thorough","title":"movie-603","file":bad_name}
        started = owner("processing/runs", ask, "POST")["run"]
        detail = run_detail(owner, started, "failed")
        step, = detail["steps"]
        assert step["state"] == "failed" and step["evidence"]["ok"] is False
        assert detail["handback"] is None and detail["result"] is None
        assert inside("sha256sum", bad_path).split()[0] == damaged_digest and digest() == original
        print("PASS stock Tdarr failed damaged video and preserved both original files", flush=True)
        # A failed file is retried on the same run. A second poll must not queue it again.
        stage[0] = "retry of damaged file"
        before = int(sql("SELECT count(*) FROM acts WHERE action='enqueue'"))
        owner("processing/runs/" + started["id"] + "/retry", None, "POST")
        retried = run_detail(owner, started, "failed")
        assert retried["run"]["id"] == started["id"]
        assert int(sql("SELECT count(*) FROM acts WHERE action='enqueue'")) == before + 1, retried["run"]
        assert inside("sha256sum", bad_path).split()[0] == damaged_digest and digest() == original
        print("PASS stock Tdarr retried the damaged file once and preserved both source files", flush=True)
        stage[0] = "the Settings checks"
        settings_setup(owner, inside, app)
        # Existing installations can supply their own controller and library template.
        stage[0] = "the pinned controller"
        inside("mkdir", "-p", "/stock/flows", "/stock/pinned-queue", "/stock/pinned-cache")
        inside("chmod", "0777", "/stock/pinned-queue", "/stock/pinned-cache")
        inside("tee", "/stock/flows/_controller.toml", stdin=(
            'library_template = "_library.json"\n[[root]]\nid = "archive"\n'
            'path = "/stock/pinned-queue"\ncache = "/stock/pinned-cache"\n'))
        inside("tee", "/stock/flows/_library.json", stdin=json.dumps({
            "containerFilter": "mkv,mp4", "scannerThreadCount": 1, "priority": 1,
            "exifToolScan": True, "mediaInfoScan": True, "scanButtons": True}))
        docker("rm", "-f", app)
        start_app("-e", "SINGULARR_FLOWS=/stock/flows", "-e", "SINGULARR_FLOWS_SOURCE=saved")
        at = "processing/flows/health-pinned"
        owner(at, {"key": "health-pinned", "name": "Pinned health", "steps": [{"kind": "verify", "health": "quick"}],
                   "output": {"to": "check_only"}}, "PUT")
        preview = owner(at + "/tdarr")
        assert preview["apply"]["enabled"], preview["apply"]
        applied = owner(at + "/apply", {"hash": preview["apply"]["hash"]}, "POST")
        assert applied["state"] == "available", applied
        live, = owner(at + "/tdarr")["live"]["libraries"]
        assert live["root"] == "archive" and live["document"]["containerFilter"] == "mkv,mp4", live
        assert live["document"]["folder"] == "/stock/pinned-queue/health-pinned", live
        print("PASS stock Tdarr pinned controller and library template", flush=True)
        stage[0] = "the native runs' setup"
        # The step runner goes into Tdarr as a person puts it there: downloaded from Singularr.
        place = owner("processing/flows")["controller"]["stepRunner"]
        assert place["installed"] is None and not place["fits"], place
        plugin = inside("curl", "-fsS", "--max-time", "30", "-H", "x-auth-request-email: owner@example.com",
                        "-H", "x-edge-token: " + edge, "http://127.0.0.1:3000/api/v1/processing/step-runner")
        print(f"The step runner {place['version']}: {len(plugin)} characters for {place['path']}", flush=True)
        # The native runs hand back to a manager and are placed by the placement worker: the
        # fixture Radarr, the worker with the library and the queue as its roots, and Singularr
        # again with both (its database and settings stay).
        docker("rm", "-f", app)
        install_runner(inside, td, plugin, place["path"])
        native_setup(inside, sql, td)
        inside("mkdir", "-p", "/stock/placement")
        inside("sh", "-c", "cat > /stock/placement/roots.json",
               stdin=json.dumps({"libraries": [LIBRARY], "staging": ["/stock/queue"]}))
        inside("chmod", "0644", "/stock/placement/roots.json")
        docker("volume", "create", ipc)
        docker("run", "-d", "--name", writer, "--network", "none", "--user", "10001:10001",
               "--group-add", "10001", "--read-only", "--tmpfs", "/tmp", "--cap-drop", "ALL",
               "--security-opt", "no-new-privileges:true", "-v", ipc + ":/run/singularr-placement",
               "-v", vol + ":/stock", "-e", "SINGULARR_PLACEMENT_CONFIG=/stock/placement/roots.json",
               "-e", "SINGULARR_PLACEMENT_SOCKET=/run/singularr-placement/worker.sock",
               image, "/app/singularrd", "placement-worker")
        try:
            wait("the placement worker", lambda: docker("exec", writer, "/app/singularrd", "placement-health",
                                                        timeout=30) is not None, 60)
        except RuntimeError:
            print(docker("logs", "--tail", "40", writer, check=False), flush=True)
            raise
        start_app("-v", ipc + ":/run/singularr-placement:ro",
                  "-e", "SINGULARR_PLACEMENT_SOCKET=/run/singularr-placement/worker.sock",
                  "-e", "RADARR_URL=http://127.0.0.1:7878", "-e", "RADARR_API_KEY=" + radarr_key,
                  "-e", "RADARR_ACCESS=import-file")
        stage[0] = "the native runs"
        native_flows(owner, inside, report_run)
        stage[0] = "the step runner's runs"
        runner_flows(owner, inside, report_run)
    except BaseException as err:
        failed(err)
        raise
    finally:
        docker("rm", "-fv", app, writer, td, pg, check=False)
        docker("volume", "rm", vol, ipc, check=False)
        docker("network", "rm", name, check=False)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("pass one local Singularr image tag")
    check(sys.argv[1])
