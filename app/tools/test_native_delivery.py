"""Run one isolated Native delivery check on a packaged Singularr image."""
import json
import os
import re
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
from urllib.parse import urlencode
from urllib.request import urlopen

from native_delivery_services import UHD, ADDS, LIBRARY, NEIGHBOR, NEXT, RELEASES, ROOT, STATE
from test_episode_delivery import certificates, file_hash, owner, page
from test_native_viewers import signin, request, PORTAL_ORIGIN
from test_plex_runtime import PYTHON, eventually

TITLES = {"movie": 603, "show": 42}
SERVICE = "/test_native_delivery.py"
SOCKET = "/run/singularr-placement"
# A real mail server that keeps what it takes: STARTTLS and a sign-in are required.
MAILPIT = "axllent/mailpit:v1.35.1@sha256:1f1a10999bb1ff72519f4d2693b1e08d878dd90f3beeb6abb5ecf1889f960721"
MAIL_API = "http://mail:8025/api/v1"


def ready(host):
    with urlopen(f"http://{host}:3000/readyz", timeout=4) as response:
        return response.status == 200


def both(kind, identity, state):
    """Read the same intent on the owner side and the single request for its title on the portal."""
    item, = [row for row in owner("/requests/intents?per_page=100")["items"] if row["id"] == identity]
    four = UHD and kind == "movie"
    assert item["is4k"] == four
    link = f'href="/{kind}/{TITLES[kind]}' + ('?format=4k"' if four else '"')
    row, = [li for li in page("/requests")[1].split("<li>")[1:] if link in li.split("</li>")[0]]
    row = row.split("</li>")[0]
    if kind == "movie" and state != "requested":
        assert item["nativeEdition"] == "Extended", "Owner lost the approved edition"
    if state != "available":
        assert item["nativeState"] != "available" and 'data-status="available"' not in row, "Premature Available"
    return item["nativeState"] == state and f'data-status="{state}">{state.title()}</span>' in row


def collect(kind, retry):
    # The request worker only considers collected releases. Prime its inbox
    # through the owner API and check the exact winner before every attempt.
    library = (STATE / ("library-" + kind)).read_text()
    path = f"/titles/{kind}-{TITLES[kind]}/native-releases?library={library}&revision=1"
    if kind == "show":
        path += "&season=1&episode=1"
    else:
        path += "&edition=Extended"
    key = "3" if kind == "show" else ("2" if retry else "1")
    expected = RELEASES[key][0]
    direct = owner(path + "&source=direct")
    assert any(o["name"] == expected for o in direct["results"]["offers"]), f"No direct offer for {kind}"
    collected = owner(path + "&source=collected")
    decision = collected["decision"]
    assert decision["action"] == "take", (kind, decision["action"], decision.get("reason"),
                                          list(decision.keys()), len(collected["results"]["offers"]))
    assert collected["results"]["offers"][decision["offer"]]["name"] == expected, "Wrong collected winner"


def configure_mail():
    """The owner's email channel, and mail to the people who request by the same server."""
    settings = {"host": "mail", "port": 1025, "security": "starttls", "user": "singularr",
                "password": os.environ["MAIL_FIXTURE"], "from": "Singularr <singularr@example.org>",
                "to": "owner@example.org"}
    channel = owner("/notifications/channels", "POST", {
        "type": "email", "name": "Household mail", "settings": settings, "events": ["request.created"]}, 201)
    rules = owner("/requests/letters")["rules"]
    assert rules["server"] is None and "approved" in rules["letters"] and "available" in rules["letters"]
    change = dict(rules, server=channel["id"], words={"available": {"message": "Enjoy {{title}} tonight."}})
    assert owner("/requests/letters", "PUT", change) is True
    owner("/requests/letters", "PUT", change, expected=409)


def inbox(address):
    with urlopen(MAIL_API + "/messages?limit=200", timeout=10) as response:
        listed = json.load(response)["messages"]
    mails = []
    for row in listed:
        if [to["Address"] for to in row["To"]] == [address]:
            with urlopen(MAIL_API + "/message/" + row["ID"], timeout=10) as response:
                mails.append(json.load(response))
    return mails


def verify_mail():
    """What arrived at the mail server: each person's own updates, once, at their Plex address."""
    names = ("Fixture Film (1999)", "Fixture series (2021)")
    due = sorted(f"{what}: {name}" for what in ("Request approved", "Ready to watch") for name in names)
    mine = eventually("the viewer's mails", lambda: (lambda got: got if len(got) >= len(due) else None)(
        inbox("viewer55001@example.net")), seconds=90)
    assert sorted(m["Subject"] for m in mine) == due, sorted(m["Subject"] for m in mine)
    for mail in mine:
        name = mail["Subject"].split(": ")[1]
        path = "/movie/603" if name == names[0] else "/show/42"
        ready = mail["Subject"].startswith("Ready")
        assert mail["From"]["Address"] == "singularr@example.org" and not mail["Cc"] and not mail["Bcc"]
        for body in (mail["Text"], mail["HTML"]):
            assert name in body and PORTAL_ORIGIN + "/requests/updates#email" in body
            assert (f"Enjoy {name} tonight." in body) == ready
            assert PORTAL_ORIGIN + (path if ready else "/requests") in body
        assert mail["HTML"].lstrip().lower().startswith("<!doctype html")
        assert "<script" not in mail["HTML"].lower() and "{{" not in mail["HTML"] + mail["Text"]
    told = [m["Subject"] for m in inbox("owner@example.org")]
    assert any("Fixture" in subject for subject in told), told
    # The address is shown to its person as its first letter and its domain, and to no one else.
    assert "v\u2026@example.net" in page("/requests/updates")[1]
    people = owner("/requests/letters")["people"]
    assert people["reached"] >= 1 and "55001" not in json.dumps(people)


def switch(local):
    path = "/requests/viewers/policy"
    current = owner(path)
    change = {"revision": current["revision"], "connectionRevision": current["connectionRevision"],
              "singularrOnly": local, "machine": None, "autoEnroll": False}
    result = owner(path, "PUT", change)
    assert result["singularrOnly"] is local
    owner(path, "PUT", change, expected=409)


def configure_rules():
    owner("/storage/preflight")
    current = owner("/requests/policies")
    defaults = {"movies": "review", "movies4k": "review", "seasons": "review", "episodes": "review",
                "seasonsPerShow": 2, "movieQuota": {"limit": 2, "days": 7}, "seasonQuota": {"limit": 2, "days": 7}}
    policy = {"defaults": defaults,
              "groups": [{"id": "guests", "name": "Guests", "rules": {"movies": "deny"}}],
              "viewers": [{"plexAccountId": "55002", "groupId": "guests", "rules": {"seasonsPerShow": 1}}]}
    saved = owner("/requests/policies", "PUT", {"enabled": True, "revision": current["revision"],
                                               "confirm": True, "policy": policy})
    assert saved["enabled"]
    movie, = [t for t in owner("/requests/targets") if t["kind"] == "movie"]
    assert movie["ready"] and movie["quality"] == "4k", movie["problems"]
    bindings = "/requests/targets/bindings"
    old, = [b for b in owner(bindings) if b["kind"] == "movie" and b["is4k"]]
    selection = {key: movie[key] for key in ("library", "revision", "profileHash")}
    change = {"kind": "movie", "quality": "4k", "confirm": True, "revision": old["revision"], "selection": selection}
    new = owner(bindings, "PUT", change)
    assert new["library"] == movie["library"]
    (STATE / "uhd-revision").write_text(str(new["revision"]))


def exercise_rules():
    owner("/requests/viewers/55002", "PUT", {"allowed": True, "displayName": "Fixture guest"})
    guest = signin(55002, True)
    os.environ["GUEST"] = guest.split("=", 1)[1]
    headers = {"Cookie": guest, "Origin": PORTAL_ORIGIN, "Content-Type": "application/x-www-form-urlencoded"}
    page("/movie/603/request", viewer="GUEST", form={})
    page("/show/42/request", viewer="GUEST", form={"seasons": 1})

    def settled():
        rows = owner("/requests/intents?scope=native")["items"]
        if len(rows) == 2 and all(r["state"] != "new" for r in rows):
            return {r["kind"]: r for r in rows}

    rows = eventually("a declined movie and a season awaiting review", settled)
    assert rows["movie"]["nativeState"] == "declined" and rows["show"]["nativeState"] == "requested"
    payload = urlencode({"request": rows["show"]["id"], "confirm": "yes"})
    other = dict(headers, Cookie="__Host-mq_session=" + os.environ["VIEWER"])
    request("portal", "POST", "/requests/withdraw", 409, other, payload)
    request("portal", "POST", "/requests/withdraw", 303, headers, payload)

    def withdrawn():
        return any(u["event"] == "request.withdrawn" and u["requestId"] == rows["show"]["id"]
                   for u in owner("/requests/updates?after=0"))

    eventually("withdrawal to reach the timeline", withdrawn)
    assert "Withdrawn" in page("/requests/updates", viewer="GUEST")[1]


def verify_updates(kind, identity):
    updates = [u for u in owner("/requests/updates?after=0") if u["requestId"] == identity]
    names = [u["event"] for u in updates]
    assert names.count("request.created") == names.count("request.approved") == names.count("request.available") == 1, names
    assert names.index("request.created") < names.index("request.approved") < names.index("request.available")
    assert all(u["is4k"] == (UHD and kind == "movie") for u in updates)
    assert "Ready to watch" in page("/requests/updates")[1]
    if UHD:
        decision = owner(f"/requests/policies/decisions/{identity}")
        assert decision["decision"]["verdict"] == "review", decision["decision"]["verdict"]


def report_and_resolve(identity):
    assert "Report a problem" in page("/requests")[1]
    location, _ = page("/requests/report", form={"request": identity, "category": "subtitles"})
    assert location == "/requests"
    issue, = owner("/requests/issues?after=0")
    assert issue["requestId"] == identity and issue["category"] == "subtitles"
    path = f"/requests/issues/{issue['id']}/resolve"
    body = {"requestId": identity, "confirm": True}
    owner(path, "POST", body)
    owner(path, "POST", body, expected=409)
    assert owner("/requests/issues?after=0") == []

    def resolved():
        updates = [u["event"] for u in owner("/requests/updates?after=0") if u["requestId"] == identity]
        return [u for u in updates if u.startswith("request.issue")] == ["request.issueOpened", "request.issueResolved"]

    eventually("a single report and resolution in the feed", resolved)
    assert "Problem resolved" in page("/requests/updates")[1]
    assert both("movie", identity, "available")


def sidecars(node):
    """The subtitle files found beside each file of a title, wherever its answer lists the file."""
    if isinstance(node, list):
        return [s for item in node for s in sidecars(item)]
    if not isinstance(node, dict):
        return []
    scan = node.get("sidecars")
    own = [scan["tracks"]] if isinstance(scan, dict) else []
    return own + [s for key, value in node.items() if key != "sidecars" for s in sidecars(value)]


def exercise(action, kind=None, identity=None, state=None):
    if action in ("submit", "read", "notices", "recovery", "exercise-rules", "report", "mailed"):
        os.environ["VIEWER"] = (STATE / "viewer-session").read_text()
    if action == "configure":
        eventually("workspace readiness", lambda: ready("workspace"))
        for target, name in (("qbittorrent", "grab"), ("placement", "place")):
            owner(f"/integrations/{target}", "PATCH", {"actions": {name: "act"}})
        answer = owner("/requests/viewers/55001", "PUT", {"allowed": True, "displayName": "Fixture viewer"})
        assert answer["allowed"] and answer["plexAccountId"] == "55001"
        switch(True)
        configure_mail()
    elif action == "mailed":
        verify_mail()
    elif action == "login":
        eventually("portal readiness", lambda: ready("portal"))
        session = signin(55001, True)
        (STATE / "viewer-session").write_text(session.split("=", 1)[1])
    elif action == "recovery":
        switch(False)
        assert page("/requests")[0] == "/signin"
        assert owner("/requests/viewers/policy")["singularrOnly"] is False
    elif action == "discover":
        def observed():
            rows = owner("/libraries/options")["plexSources"]
            return {row["binding"]["section"] for row in rows} == {"1", "2"}
        eventually("both discovered media server sections", observed)
        for definition in definitions():
            if definition["kind"] == "movie":
                failure = owner("/libraries", "POST", dict(definition, downloadCategory="films,uhd"), 400,
                                creation_key=secrets.token_hex(16))
                assert "without commas" in failure["detail"]
            if kind == "api":
                owner("/libraries", "POST", definition, 201, creation_key=secrets.token_hex(16))
    elif action == "verify":
        for definition in definitions():
            key = definition["kind"]
            saved = owner("/libraries/" + (STATE / ("library-" + key)).read_text())
            assert saved["revision"] == 1
            for field in ("kind", "plexSource", "choices", "destinations", "downloadCategory"):
                assert saved["definition"][field] == definition[field], (key, field)
    elif action == "protocols":
        eventually("workspace readiness", lambda: ready("workspace"))

        def check(torrent, usenet):
            for medium in TITLES:
                library = (STATE / ("library-" + medium)).read_text()
                row = owner(f"/libraries/{library}/routes?revision=1")["library"]
                assert row["definitionId"] == library
                for protocol, expected in (("torrent", torrent), ("usenet", usenet)):
                    step = row["submission"][protocol]
                    assert step["state"] == ("ready" if expected == "ready" else "blocked"), (medium, protocol, step["reason"])
                    assert expected == "ready" or step["reason"] == expected, (medium, protocol, step["reason"])
                if kind == "absent":
                    assert row["import"]["reason"] == "workerMissing", row["import"]["reason"]

        if kind == "torrent":
            check("ready", "clientMissing")
        elif kind == "absent":
            check("clientMissing", "clientMissing")
        elif kind == "usenet":
            check("clientMissing", "clientReadOnly")
            owner("/integrations/sabnzbd", "PATCH", {"actions": {"grab": "act"}})
            check("clientMissing", "ready")
            # SABnzbd files a download under a category it has; qBittorrent makes one it lacks.
            failure = owner("/libraries", "POST", dict(next(definitions()), downloadCategory="unlisted"), 400,
                            creation_key=secrets.token_hex(16))
            assert "no category unlisted" in failure["detail"]
        else:
            raise ValueError(kind)
    elif action == "rules":
        configure_rules()
    elif action == "exercise-rules":
        exercise_rules()
    elif action == "season":
        owner("/requests/viewers/55003", "PUT", {"allowed": True, "displayName": "Season viewer"})
        session = signin(55003, True).split("=", 1)[1]
        (STATE / "season-session").write_text(session)
        os.environ["SEASON"] = session
        location, _ = page("/show/42/request", viewer="SEASON", form={"seasons": 1})
        assert location.startswith("/requests?asked")
    elif action == "shared":
        os.environ["SEASON"] = (STATE / "season-session").read_text()
        assert 'data-status="requested"' in page("/requests", viewer="SEASON")[1]
        owner(f"/requests/intents/{int(identity)}/approve", "POST")
        def complete():
            rows = owner("/requests/intents?scope=native")["items"]
            season, = [r for r in rows if r["id"] == int(identity)]
            assert season["seasons"] == [1] and season.get("episode_number") is None
            return season["nativeState"] == "available" and 'data-status="available"' in page(
                "/requests", viewer="SEASON")[1]
        eventually("both episodes to satisfy a second viewer's season", complete, seconds=120)
        assert "Ready to watch" in page("/requests/updates", viewer="SEASON")[1]
    elif action == "sync":
        owner("/integrations/plex/sync", "POST", expected=202)
    elif action == "notices":
        verify_updates(kind, int(identity))
    elif action == "report":
        report_and_resolve(int(identity))
    elif action == "submit":
        eventually("portal readiness", lambda: ready("portal"))
        body = {} if kind == "movie" else {"seasons": 1, "episode": 1, "episode_id": 81}
        if UHD and kind == "movie":
            body = {"request4k": (STATE / "uhd-revision").read_text()}
            assert 'name="request4k"' in page("/movie/603?format=4k")[1]
        location, _ = page(f"/{kind}/{TITLES[kind]}/request", form=body)
        assert location.startswith("/requests?asked"), f"{kind} intake did not return a receipt"
    elif action == "read":
        eventually(f"both faces to show {kind} {state}", lambda: both(kind, int(identity), state), seconds=120)
    elif action in ("approve", "search"):
        if action == "search":
            assert kind == "movie" and ADDS.read_text().splitlines() == ["1"]
            NEXT.touch()
        collect(kind, action == "search")
        path = f"/requests/intents/{int(identity)}/{action}"
        if kind == "movie" and action == "approve":
            answer = owner(path + "?edition=extended&editionLabel=Extended", "POST")
            assert answer["edition"] == "Extended"
        else:
            owner(path, "POST")
    elif action == "history":
        delivery, decision = state.split("|")
        history = owner(f"/activity/deliveries?import={int(delivery)}")
        row, = history["items"]
        assert not row["conflict"] and row["intent"] == int(identity)
        assert row["importId"] == int(delivery) and row["placedAt"] and row["availableAt"]
        assert row["events"], "Missing delivery journal"
        comparison = owner(f"/acquire/decisions/{decision}/replay", "POST", {})
        historical = comparison["historical"]
        assert historical["decision"]["action"] == "take"
        winner = historical["offers"][historical["decision"]["offer"]]
        assert winner["name"] == RELEASES["2" if kind == "movie" else "3"][0]
        assert historical["decision"]["offer"] >= 0
        assert comparison["preview"] is None and not comparison["unavailable"]
    elif action == "subtitles":
        # The library holds the file, so nothing is left waiting beside it.
        title = owner(f"/metadata/titles/{kind}/{TITLES[kind]}")
        assert not title.get("placedFiles"), "A delivered file still waits for confirmation"
        row, = owner(f"/activity/deliveries?act={int(state)}")["items"]
        assert row["intent"] == int(identity) and row["placedAt"] and row["availableAt"]
        assert row["kind"] == kind and not row["conflict"]
        scans = sidecars(title if kind == "movie" else owner(f"/metadata/shows/{TITLES[kind]}/seasons/1"))
        assert [dict(language="en", codec="srt", forced=True, sdh=True)] in scans, scans
    elif action == "list":
        (STATE / f"list-{kind}").touch()
    else:
        raise ValueError("Unknown delivery check")


def seed():
    from native_delivery_services import metadata
    statements = ["""BEGIN;
        INSERT INTO titles(ext_key,kind,tmdb_id,tvdb_id,title,sort_title,year) VALUES
            ('movie:tmdb:603','movie',603,NULL,'Fixture Film','fixture film',1999),
            ('show:tvdb:702','show',42,702,'Fixture series','fixture series',2021)
            ON CONFLICT(ext_key) DO NOTHING;
        INSERT INTO native_indexers(name,protocol,endpoint)
            VALUES ('Fixture torrents','torznab','http://feed:9696/torrent/api');"""]
    for path in ("/movie/603", "/tv/42", "/tv/42/season/1"):
        doc = json.dumps(metadata("/3" + path))
        statements.append(f"""INSERT INTO metadata_cache(key,fetched_at,body)
            VALUES ('{path}',now(),$fixture${doc}$fixture$) ON CONFLICT(key) DO NOTHING;""")
    return "\n".join(statements + ["COMMIT;"])


def definitions():
    for kind, name, category, profile, section in (
        ("movie", "Films", "movies", "movies-uhd" if UHD else "movies-hd", "1"), ("show", "Series", "tv", "shows-hd", "2")
    ):
        root = str(LIBRARY / (kind + "s"))
        definition = {"kind": kind, "downloadCategory": category,
                      "choices": {"displayName": name, "mode": "native", "manager": None,
                                  "profile": profile, "visible": True},
                      "destinations": [{"root": root, "relative": name, "plexFolder": root + "/" + name}],
                      "plexSource": {"source": "plex", "machine": "delivery-fixture", "section": section, "kind": kind}}
        yield definition


def identity_check(sql, kind, identity, library):
    # A failed add still owns a grab. Check every row, including those which
    # could have lost their request id.
    count = 2 if kind == "movie" else 1
    tmdb = TITLES[kind]
    result = sql(f"""SELECT
      (SELECT count(*)={count} AND count(*) FILTER (WHERE intent_id={identity})={count}
       FROM native_grabs WHERE tmdb_id={tmdb})
      AND (SELECT count(*)={count} AND count(DISTINCT g.act_id)={count}
           AND count(*) FILTER (WHERE e.body->>'request'='{identity}')={count}
           FROM events e JOIN native_grabs g ON g.act_id::text=e.body->>'act'
           WHERE e.kind='search_decided' AND g.tmdb_id={tmdb})
      AND (SELECT count(*)=1 AND bool_and(i.intent_id IS NOT DISTINCT FROM {identity} AND i.state='imported')
           FROM native_imports i JOIN native_grabs g ON g.act_id=i.grab_act_id WHERE g.tmdb_id={tmdb})
      AND (SELECT count(*)=1 FROM events WHERE kind='request_status_changed'
           AND body->>'intent_id'='{identity}' AND body->>'to'='available');""")
    assert result == "t", f"Lost {kind} request identity or duplicate transition"
    # Join the decision evidence, both acts, real client id, file receipt and the
    # file as it was read in the library's folder. Selecting a count keeps provider and
    # download identifiers private.
    key = "2" if kind == "movie" else "3"
    chain = sql(f"""SELECT count(*)=1
        FROM native_requests r
        JOIN native_grabs g ON g.intent_id=r.intent_id AND g.tmdb_id={tmdb}
        JOIN acts a ON a.id=g.act_id AND a.state='confirmed'
        JOIN events e ON e.kind='search_decided' AND e.body->>'act'=a.id::text
            AND e.body->>'request'=r.intent_id::text
        JOIN native_decisions n ON n.id=e.body->'explanation'->>'id'
            AND n.evidence::jsonb->>'library'=g.library_id
        JOIN native_imports i ON i.grab_act_id=a.id AND i.intent_id=r.intent_id
            AND i.client=g.client AND i.download_id=g.download_id
        JOIN native_import_files f ON f.import_id=i.id AND f.kind='video'
        JOIN acts placement ON placement.id=f.act_id AND placement.state='confirmed'
        JOIN library_files l ON l.library_id=g.library_id AND l.path=f.destination
            AND l.id::text=f.plex_part AND l.facts IS NOT NULL
        WHERE r.intent_id={identity} AND f.receipt IS NOT NULL
            AND f.placed_at IS NOT NULL AND f.in_server_at>=f.placed_at
            AND g.download_id='{key * 40}' AND f.plex_item='singularr'""")
    assert chain == "t", f"Broken {kind} decision, delivery or listing chain"
    if kind == "movie":
        edition = sql(f"""SELECT
          (SELECT approved_edition='Extended' AND library_id='{library}'
             FROM native_requests WHERE intent_id={identity})
          AND (SELECT count(*)=2 FROM native_grabs WHERE intent_id={identity} AND edition='Extended'
               AND library_id='{library}' AND library_revision=1)
          AND (SELECT count(*)=1 FROM native_imports i JOIN native_import_files f ON i.id=f.import_id
               WHERE i.intent_id={identity} AND i.edition='Extended' AND i.library_id='{library}'
                 AND i.library_revision=1 AND f.kind='video' AND f.cut_label='Extended'
                 AND f.plex_edition='Extended')""")
        assert edition == "t", "Lost the selected movie edition or library revision"
    else:
        episode = sql(f"""SELECT count(*)=1 FROM native_imports i
            JOIN native_grabs g ON g.act_id=i.grab_act_id AND g.intent_id=i.intent_id
             AND g.client=i.client AND g.download_id=i.download_id
             AND g.library_id=i.library_id AND g.library_revision=i.library_revision
            JOIN native_import_files f ON f.import_id=i.id AND f.kind='video'
            WHERE i.intent_id={identity} AND i.library_id='{library}' AND i.library_revision=1
             AND i.season=1 AND i.episodes=ARRAY[1] AND f.season=1 AND f.episodes=ARRAY[1]
             AND f.placed_at IS NOT NULL AND f.in_server_at IS NOT NULL""")
        assert episode == "t", "Lost the episode, library, download or placement evidence"


def run(image, folder):
    # The job cleanup can still identify our resources if cancellation skips finally.
    label = "singularr-delivery-" + os.environ.get("SINGULARR_CHECK_PREFIX", "") + secrets.token_hex(7)
    pg, app, portal, services, worker, mail = (
        label + s for s in ("-db", "-app", "-portal", "-services", "-worker", "-mail"))
    storage, ipc, config, data, staging, setup = (label + s for s in (
        "-storage", "-ipc", "-config", "-data", "-staging", "-setup"))
    credentials = {k: secrets.token_hex(32) for k in (
        "DATABASE", "PORTAL", "OWNER_EDGE", "SESSION", "PLEX_FIXTURE", "TMDB_FIXTURE", "SAB_FIXTURE", "MAIL_FIXTURE")}

    def docker(*args, check=True, source=None):
        result = subprocess.run(["docker", *map(str, args)], input=source, capture_output=True, text=True)
        if check and result.returncode:
            # What a check says itself is on its standard output, and is what the end must show.
            detail = result.stderr[-4000:] + "\n" + result.stdout
            for value in credentials.values():
                detail = detail.replace(value, "[redacted]")
            raise RuntimeError(f"Docker {args[0]} failed: {detail[-1400:].strip()}")
        return result.stdout.strip()

    def env(mapping):
        return [a for key, value in mapping.items() for a in ("-e", f"{key}={value}")]

    def sql(query):
        return docker("exec", "-i", pg, "psql", "-XAtq", "-v", "ON_ERROR_STOP=1", "-U", "singularr", source=query)

    def receipt_identity(identity):
        return sql(f"""SELECT i.id, f.ordinal, f.act_id, md5(f.receipt::text), f.placed_at
            FROM native_imports i JOIN native_import_files f ON f.import_id=i.id
            WHERE i.intent_id={int(identity)} AND f.kind='video' AND f.receipt IS NOT NULL
              AND f.placed_at IS NOT NULL""")

    def listed_by_plex(tmdb):
        """The title as the media server lists it, and any file taken from its listing."""
        return sql(f"""SELECT
            (SELECT count(*) FROM title_server s JOIN titles t ON t.id=s.title_id
              WHERE s.server='plex' AND t.tmdb_id={tmdb}),
            (SELECT count(*) FROM copies c JOIN titles t ON t.id=c.title_id
              WHERE c.engine='plex' AND t.tmdb_id={tmdb})""")

    def phase(*args):
        docker("exec", services, "python", SERVICE, "--exercise", *args)

    browser = None if UHD else os.environ.get("SMOKE_BROWSER_IMAGE")

    def desktop(action, *args):
        script = Path(__file__).with_name("smoke_delivery_desktop.py")
        output = docker("run", "--rm", "-i", "--name", label + "-desktop", "--network", "container:" + services,
                        "-e", "OWNER_EDGE=" + credentials["OWNER_EDGE"], "--entrypoint", "python", browser,
                        "-", action, *args, source=script.read_text())
        print(output, flush=True)

    def receipt(kind, identity, status):
        phase("read", kind, identity, status)
        print(f"Owner and viewer both read {kind} {identity} as {status}", flush=True)

    ca, leaf, key = certificates(folder, ("api.themoviedb.org", "plex.tv", "mail"))
    # Finish each Matroska file on seekable storage so the importer sees
    # its duration. Distinct inputs detect swapped or overwritten files.
    clips = [folder / (name + ".mkv") for name in ("neighbor", "movie", "show")]
    for seconds, clip in enumerate(clips, 1):
        with clip.open("wb") as output:
            subprocess.run(["docker", "run", "--rm", "--network", "none", "--entrypoint", "sh", image, "-ec",
                            'printf "1\\n00:00:00,000 --> 00:00:00,750\\nEmbedded\\n" > /tmp/inside.srt; '
                            'ffmpeg -nostdin -hide_banner -loglevel error -f lavfi -i "$2" '
                            ' -f srt -i /tmp/inside.srt -map 0:v -map 1:s -metadata:s:s:0 language=eng '
                            '-t "$1" -c:v mpeg4 -c:s srt /tmp/test.mkv; '
                            'test "$(ffprobe -v error -select_streams s -show_entries stream=codec_name '
                            '-of default=nw=1:nk=1 /tmp/test.mkv)" = subrip; '
                            'duration=$(ffprobe -v error -show_entries format=duration -of default=nw=1:nk=1 /tmp/test.mkv); '
                            'case "$duration" in [1-9]*) cat /tmp/test.mkv ;; *) exit 1 ;; esac', "sh", str(seconds), "color=c=navy:size=3840x2160:rate=24" if UHD and seconds == 2 else "testsrc2=size=192x108:rate=24"],
                           check=True, stdout=output)
        assert clip.stat().st_size
    digests = [file_hash(clip) for clip in clips]
    assert len(set(digests)) == 3
    docker("network", "create", "--internal", label)
    try:
        for v in (storage, ipc, config, data, staging):
            docker("volume", "create", v)
        docker("run", "-d", "--network", label, "--network-alias", "db", "--name", pg,
               "--tmpfs", "/var/lib/postgresql", "-e", "POSTGRES_USER=singularr", "-e", "POSTGRES_DB=singularr",
               "-e", "POSTGRES_PASSWORD=" + credentials["DATABASE"],
               os.environ.get("SINGULARR_TEST_PG_IMAGE", "postgres:18-alpine"))
        docker("create", "--network", label, "--network-alias", "plex", "--network-alias", "feed",
               "--network-alias", "downloads", "--network-alias", "api.themoviedb.org", "--network-alias", "plex.tv", "--name", services,
               "-v", storage + ":/library:ro", "-v", staging + f":{ROOT}:ro",
               *env({k: credentials[k] for k in (
                   "OWNER_EDGE", "PLEX_FIXTURE", "TMDB_FIXTURE", "SAB_FIXTURE", "MAIL_FIXTURE")}),
               "-e", "SINGULARR_TEST_MOVIE_4K=" + str(int(UHD)), PYTHON, "python", "/native_delivery_services.py")
        for script in ("native_delivery_services.py", "test_native_delivery.py", "test_episode_delivery.py", "test_plex_runtime.py", "test_native_viewers.py", "episode_services.py"):
            docker("cp", Path(__file__).with_name(script), services + ":/" + script)
        for file, name in ((leaf, "service.crt"), (key, "service.key")):
            docker("cp", file, services + ":/tmp/" + name)
        docker("start", services)
        docker("create", "--network", label, "--network-alias", "mail", "--name", mail, *env({
            "MP_SMTP_AUTH": "singularr:" + credentials["MAIL_FIXTURE"], "MP_SMTP_REQUIRE_STARTTLS": "true",
            "MP_SMTP_TLS_CERT": "/service.crt", "MP_SMTP_TLS_KEY": "/service.key",
            "MP_DISABLE_VERSION_CHECK": "true"}), os.environ.get("SINGULARR_TEST_MAIL_IMAGE", MAILPIT))
        for file, name in ((leaf, "service.crt"), (key, "service.key")):
            docker("cp", file, mail + ":/" + name)
        docker("start", mail)
        peer = docker("inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", services)

        # Set up the two media mounts without giving the running fixture,
        # the owner process or the portal write access to either one.
        prepare = """
from pathlib import Path
import os, shutil, json, sys
neighbor, first, second = map(Path,sys.argv[1:])
Path("/library/movies/Films").mkdir(parents=True)
neighbor.parent.mkdir(parents=True)
for name, dest in zip(("neighbor", "movie", "show"), (neighbor, first, second)):
    shutil.copyfile(f"/tmp/{name}.mkv", dest)
for entry in Path("/library").rglob("*"):
    if entry.is_dir():
        os.chown(entry, 12001, 12001)
Path("/config/roots.json").write_text(json.dumps(
    {"libraries":["/library/movies","/library/shows"],"staging":["/downloads/complete"]}))
shutil.copyfile("/tmp/ca.crt", "/config/ca.crt")
"""
        docker("create", "--network", "none", "--name", setup, "-v", storage + ":/library",
               "-v", staging + f":{ROOT}", "-v", config + ":/config", PYTHON, "python", "-c", prepare,
               NEIGHBOR, *(ROOT / (RELEASES[k][0] + ".mkv") for k in ("2", "3")))
        for clip in clips:
            docker("cp", clip, setup + ":/tmp/" + clip.name)
        docker("cp", ca, setup + ":/tmp/ca.crt")
        docker("start", "-a", setup)
        assert docker("wait", setup) == "0"
        docker("run", "-d", "--name", worker, "--network", "none", "--cap-drop", "ALL", "--read-only",
               "--security-opt", "no-new-privileges", "--user", "12001:12001", "--group-add", "10001",
               "-v", ipc + ":" + SOCKET, "-v", storage + ":/library", "-v", staging + f":{ROOT}:ro",
               "-v", config + ":/config:ro", "-e", "SINGULARR_PLACEMENT_CONFIG=/config/roots.json",
               "-e", "SINGULARR_PLACEMENT_SOCKET=" + SOCKET + "/worker.sock", image, "/app/singularrd", "placement-worker")
        eventually("database", lambda: "accepting connections" in docker(
            "exec", pg, "pg_isready", "-h", "127.0.0.1", "-U", "singularr", check=False))
        shared = {"SINGULARR_TMDB_TOKEN": credentials["TMDB_FIXTURE"], "SSL_CERT_FILE": "/config/ca.crt"}
        def workspace(options):
            docker("run", "-d", "--network", label, "--network-alias", "workspace", "--name", app, "--read-only",
                   "--tmpfs", "/tmp", "--group-add", "12001", "-v", data + ":/data", "-v", config + ":/config:ro",
                   "-v", ipc + ":" + SOCKET, "-v", storage + ":/library:ro", "-v", staging + f":{ROOT}:ro",
                   *env({**shared, "DATABASE_URL": f"postgres://singularr:{credentials['DATABASE']}@db/singularr",
                         "SINGULARR_REQUESTS_DB_PASSWORD": credentials["PORTAL"], "SINGULARR_TRUSTED_PROXY_IPS": peer,
                         "SINGULARR_EDGE_TOKEN": credentials["OWNER_EDGE"], "SINGULARR_OWNER_EMAILS": "owner@example.com",
                         "SINGULARR_SYNC_ENABLED": "true", "SINGULARR_SYNC_JITTER_SECS": "0", "SINGULARR_SYNC_DOWNLOADS_SECS": "10",
                         "SINGULARR_GEOIP_DOWNLOAD": "off", "SINGULARR_GUIDES_DOWNLOAD": "off",
                         "PLEX_URL": "http://plex:32400", "PLEX_TOKEN": credentials["PLEX_FIXTURE"],
                         "SINGULARR_NATIVE_MOVIE_ROOT": "/library/movies",
                         "SINGULARR_NATIVE_SHOW_ROOT": "/library/shows", "SINGULARR_NATIVE_DOWNLOAD_ROOT": str(ROOT),
                         **options}), image)

        workspace({"QBIT_URL": "http://downloads:8080", "SINGULARR_PLACEMENT_SOCKET": SOCKET + "/worker.sock"})
        # Only the neighboring episode exists at intake. The scenario must
        # never silently pick up titles managed by an external Arr instance.
        docker("exec", services, "python", "-c",
               "from native_delivery_services import LIBRARY, NEIGHBOR; "
               "assert list(LIBRARY.rglob('*.mkv')) == [NEIGHBOR]")
        phase("configure")
        sql(seed())
        assert sql("SELECT count(*) FROM request_sessions") == "0"
        assert sql("SELECT count(*) FROM defined_libraries") == "0"
        phase("discover", "desktop" if browser else "api")
        if browser:
            desktop("setup")
        libraries = {}
        for kind in TITLES:
            library = sql(f"SELECT id FROM defined_libraries WHERE definition->>'kind'='{kind}'")
            assert re.fullmatch(r"lib-[0-9a-f-]{36}", library), kind
            libraries[kind] = library
            docker("exec", "-i", services, "python", "-c",
                   "from pathlib import Path; import sys; Path(sys.argv[1]).write_text(sys.stdin.read())",
                   STATE / ("library-" + kind), source=library)
        phase("verify")
        phase("protocols", "torrent")
        print("Verified owner choices for both media server sections and refused a wrong category.", flush=True)
        # Let the server pass start with a linked section. A show that was
        # never indexed would turn a partial season into an empty library.
        docker("restart", "--time", "20", app)
        def partial():
            return sql(f"""SELECT count(*)=1 AND bool_and(c.season_number=1 AND c.episode_numbers='{{2}}'
                    AND s.listed_episodes IS NOT DISTINCT FROM 1)
                FROM copies c JOIN defined_plex_sections d ON d.library=c.library_id AND d.source=c.engine
                JOIN titles t ON t.id=c.title_id
                JOIN title_server s ON s.title_id=t.id AND s.server=d.source AND s.library_id=d.library
                WHERE d.id='{libraries["show"]}' AND t.kind='show' AND t.tmdb_id=42""") == "t"
        eventually("an inventory of only episode 2 before viewer intake", partial)
        # From here on the folders say what each library holds.
        eventually("both libraries read from their folders", lambda: sql(
            "SELECT count(*) FROM defined_plex_sections WHERE source='singularr'") == "2", seconds=120)
        eventually("the same inventory from the folder", partial)
        # Both owner choices were made before restart. Do not repeat the
        # writes here: startup must retain them for the scheduled import.
        assert sql("""SELECT count(*) FROM integration_access WHERE access='act'
                      AND (integration,action) IN (('placement','place'),('qbittorrent','grab'))""") == "2", (
            "The configured worker or download client lost its owner permission on restart")
        docker("run", "-d", "--network", label, "--network-alias", "portal", "--name", portal,
               "-v", config + ":/config:ro", *env({**shared, "SINGULARR_FACE": "requests",
                  "SINGULARR_REQUESTS_DATABASE_URL": f"postgres://singularr_requests:{credentials['PORTAL']}@db/singularr",
                  "SINGULARR_REQUESTS_SESSION_SECRET": credentials["SESSION"],
                  "SINGULARR_REQUESTS_PUBLIC_URL": "https://requests.example.org"}), image)

        assert docker("network", "inspect", "-f", "{{.Internal}}", label) == "true"
        assert docker("inspect", "-f", "{{.HostConfig.NetworkMode}}", worker) == "none"
        assert sql("SELECT has_table_privilege('singularr_requests','request_viewer_grants','UPDATE')") == "f"
        phase("login")
        kept = sql("SELECT count(*) FROM request_current_addresses WHERE plex_account_id=55001")
        assert kept == "1", "The sign-in kept no address: " + docker("logs", portal)[-900:]
        if browser:
            desktop("viewer")
        assert sql("SELECT count(*) FROM seerr_users") == "0"
        if UHD:
            phase("rules")
            phase("exercise-rules")
            assert sql("SELECT count(*) FROM native_grabs") == "0"
            print("Verified household rules and explicit 4K delivery destination.", flush=True)
        seen = {}
        receipts = {}
        for kind, tmdb in TITLES.items():
            phase("submit", kind)
            identity = eventually(f"one {kind} receipt", lambda: sql(
                f"SELECT id FROM request_intents WHERE plex_account_id=55001 AND kind='{kind}' AND tmdb_id={tmdb}"))
            assert identity.isdigit(), "Expected one request"
            seen[kind] = identity
            receipt(kind, identity, "requested")
            if UHD and kind == "show":
                phase("season")
                season = eventually("a season waiting on a partial library", lambda: sql(
                    """SELECT i.id FROM request_intents i JOIN native_request_states n USING(id)
                       WHERE i.plex_account_id=55003 AND n.status='requested' AND i.state<>'new'"""))
                assert season.isdigit()
            phase("approve", kind, identity)
            if kind == "movie":
                receipt(kind, identity, "failed")
                # Use the owner's Search again action on the failed receipt.
                phase("search", kind, identity)
            previous = None

            def delivery():
                """How far the import is, its steps printed as they pass."""
                nonlocal previous
                # Log only transitions, counts and state codes. No client
                # responses, credentials, file names or request contents.
                progress = sql(f"""SELECT
                    (SELECT state FROM native_requests WHERE intent_id={identity}),
                    (SELECT string_agg(a.state, ',' ORDER BY a.id)
                       FROM native_grabs g JOIN acts a ON a.id=g.act_id WHERE g.intent_id={identity}),
                    (SELECT count(*) FILTER (WHERE d.progress>=1) FROM native_grabs g JOIN downloads d
                       ON d.client=g.client AND d.hash=g.download_id WHERE g.intent_id={identity}),
                    (SELECT i.state FROM native_imports i WHERE i.intent_id={identity}),
                    (SELECT i.wait_class FROM native_imports i WHERE i.intent_id={identity}),
                    (SELECT string_agg(concat_ws('/',f.kind,f.state,f.decision->>'outcome'), ',' ORDER BY f.ordinal)
                       FROM native_import_files f
                       JOIN native_imports i ON i.id=f.import_id WHERE i.intent_id={identity})""")
                request, grabs, complete, state, wait, files = progress.split("|")
                if progress != previous:
                    print(f"Delivery {kind} request={request} grabs={grabs} complete={complete} "
                          f"import={state} wait={wait} files={files}",
                          flush=True)
                    previous = progress
                if state in ("failed", "cancelled", "refused", "not_needed"):
                    raise AssertionError(f"Unexpected {kind} import: {state}")
                return state

            eventually(f"placed {kind}", lambda: delivery() in ("placed", "in_server", "imported"), seconds=180)
            # Stop this disposable process as soon as its durable receipt exists. A new
            # process must pick up the same act.
            saved = receipt_identity(identity)
            assert len(saved.split("|")) == 5 and all(saved.split("|"))
            receipts[kind] = saved
            docker("stop", "--time", "20", app)
            docker("start", app)
            # The folder is what counts: the media server lists neither file until the end.
            eventually(f"{kind} read in its library", lambda: delivery() == "imported", seconds=120)
            assert saved == receipt_identity(identity), "Placement changed over restart"
            receipt(kind, identity, "available")
            unlisted = docker("exec", services, "sh", "-c", f"test -f /tmp/list-{kind} || echo yes")
            assert unlisted == "yes", "The media server listed the file too early"
            assert listed_by_plex(tmdb) == ("0|0" if kind == "movie" else "1|0")
            print(f"Delivered {kind} with no listing by the media server.", flush=True)
            # Add just the test subtitles to the disposable volume. The workspace
            # still has a read-only mount.
            docker("run", "--rm", "--network", "none", "--cap-drop", "ALL", "--user", "12001:12001",
                   "--read-only", "-v", storage + ":/library", PYTHON, "python", "-c", """
from pathlib import Path
import sys
video, = [p for p in Path("/library", sys.argv[1]).rglob("*.mkv") if p != Path(sys.argv[2])]
video.with_suffix(".en.forced.sdh.srt").write_text("1\\n00:00:00,000 --> 00:00:01,000\\nFixture\\n")
video.with_name("Another cut.en.srt").write_text("other")
""", kind + "s", NEIGHBOR)
            act = sql(f"SELECT grab_act_id FROM native_imports WHERE intent_id={identity}")
            phase("subtitles", kind, identity, act)
            if browser:
                desktop(kind, act)
            # The media server now lists the file, a movie even under another cut. What the
            # library holds and what it is stays as the folder said.
            phase("list", kind)
            phase("sync")
            eventually(f"{kind} listed by the media server", lambda: listed_by_plex(tmdb) == "1|0", seconds=120)
            if kind == "movie":
                assert sql(f"""SELECT count(*)=1 AND bool_and(c.engine='singularr' AND c.edition_key='extended')
                    FROM copies c JOIN titles t ON t.id=c.title_id WHERE t.tmdb_id={tmdb}""") == "t", (
                    "The media server's cut changed the file")
            receipt(kind, identity, "available")
            identity_check(sql, kind, identity, libraries[kind])
            assert receipts[kind] == receipt_identity(identity), "Original placement changed"
        assert sql("SELECT count(*) FROM title_engines") == "0"
        assert sql("SELECT count(*) FROM engine_state WHERE kind IN ('radarr','sonarr')") == "0"
        assert sql("SELECT count(*) FROM request_intents") == ("5" if UHD else "2")
        assert sql("SELECT count(*) FROM native_grabs") == "3"
        assert sql("SELECT count(*) FROM native_imports") == "2"
        assert sql("SELECT count(*) FROM events WHERE kind='search_decided'") == "3"
        assert sql("SELECT library_id,season,episode,monitored FROM native_monitoring WHERE kind='movie' AND tmdb_id=603") == (
            libraries["movie"] + "|||t")
        assert sql("SELECT library_id,season,episode,monitored FROM native_monitoring WHERE kind='show' AND tmdb_id=42") == (
            libraries["show"] + "|1|1|t")
        print("Verified monitoring for one movie and only S01E01 in their receiving libraries.", flush=True)
        assert sql("SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename='singularr_requests')") == "t"
        docker("restart", "--time", "20", app)
        # The confirmation checks the exact file. Subtitle metadata arrives
        # on a separate catalog pass, triggered by this workspace restart.
        def both_tracks():
            return sql("""SELECT count(DISTINCT t.kind) FROM copies c JOIN titles t ON t.id=c.title_id
                      WHERE (t.kind='movie' AND t.tmdb_id=603 OR
                             t.kind='show' AND t.tmdb_id=42 AND c.episode_numbers='{1}')
                        AND c.media_info->'subtitleTracks' @>
                          '[{"language":"English","codec":"srt","external":false}]'::jsonb""") == "2"

        eventually("catalog pass with both embedded tracks", both_tracks, seconds=90)
        print("Both catalog copies have an embedded English SRT track.", flush=True)
        for kind, identity in seen.items():
            receipt(kind, identity, "available")
            identity_check(sql, kind, identity, libraries[kind])
            assert receipts[kind] == receipt_identity(identity), "Original placement changed"
            keys = sql(f"""SELECT i.id,e.body->'explanation'->>'id'
                FROM native_imports i JOIN events e ON e.kind='search_decided'
                  AND e.body->>'act'=i.grab_act_id::text WHERE i.intent_id={identity}""")
            phase("history", kind, identity, keys)
            phase("notices", kind, identity)
        letters = """SELECT string_agg(concat_ws(' ', u.stage, coalesce(l.state, 'no letter'), l.attempts), ', ' ORDER BY u.id)
            FROM request_updates u LEFT JOIN request_letters l ON l.update_id=u.id"""
        try:
            phase("mailed")
        except RuntimeError:
            print("Letters: " + sql(letters), flush=True)
            raise
        with_address = "SELECT count(*) FROM request_addresses WHERE request_addresses::text LIKE '%viewer55001@%'"
        assert sql(with_address) == "0", "An address is readable in the database"
        print("A real mail server took each update once, over STARTTLS, for the address Plex confirmed.", flush=True)
        assert docker("exec", services, "cat", ADDS).splitlines() == ["1", "2", "3"]
        if UHD:
            phase("report", "movie", seen["movie"])
            phase("shared", "show", season)
            assert sql("SELECT count(*) FROM native_grabs") == "3"
            print("Verified full season availability with two episodes and no repeat download.", flush=True)
        delivered = docker("exec", services, "python", "-c", """
from test_native_delivery import NEIGHBOR, LIBRARY, file_hash
import json, sys
paths = []
files = list(LIBRARY.rglob('*.mkv'))
assert NEIGHBOR in files and len(files) == 3
assert file_hash(NEIGHBOR) == sys.argv[1]
for name, expected in zip(("movies", "shows"), sys.argv[2:]):
    placed, = [p for p in files if name in p.parts and p != NEIGHBOR]
    if name == "movies":
        assert "{edition-Extended}" in placed.name
    assert file_hash(placed) == expected
    paths.append(str(placed))
print(json.dumps(paths))
""", *digests)
        # Read through the application's read-only mount. Decode every frame
        # of the actual named file, with no shell interpolation of its path.
        paths = json.loads(delivered)
        assert len(paths) == 2
        for path, seconds in zip(paths, (2, 3)):
            frames = docker("exec", app, "ffprobe", "-v", "error", "-select_streams", "v:0",
                            "-count_frames", "-show_entries", "stream=nb_read_frames",
                            "-of", "default=nw=1:nk=1", path)
            assert int(frames) == seconds * 24, "Unexpected frame count after placement"
            if UHD and seconds == 2:
                assert docker("exec", app, "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                              "stream=width,height", "-of", "csv=s=x:p=0", path) == "3840x2160"
            docker("exec", app, "ffmpeg", "-nostdin", "-v", "error", "-xerror",
                   "-i", path, "-map", "0:v:0", "-f", "null", "-")
        # The same inventory must be readable without an acquisition client.
        # Restart only the disposable workspace, keeping its database and mounts.
        docker("stop", "--time", "20", app)
        docker("rm", app)
        workspace({})
        phase("protocols", "absent")
        if browser:
            desktop("absent")
        docker("stop", "--time", "20", app)
        docker("rm", app)
        workspace({"SABNZBD_URL": "http://downloads:8081", "SABNZBD_API_KEY": credentials["SAB_FIXTURE"]})
        phase("protocols", "usenet")
        assert sql("SELECT count(*) FROM native_grabs") == "3"
        assert docker("exec", services, "cat", ADDS).splitlines() == ["1", "2", "3"]
        phase("recovery")
        print("Verified qBittorrent alone, neither client, missing placement, read-only SABnzbd and Usenet only.")
        print("Both placed files decoded in full from the read-only library with no Arr manager.")
        print("Verified Plex sign-in, ordered private updates, and recovery ending the session with no Seerr.")
        if UHD:
            print("Verified 3840x2160 movie playback and matching policy, edition and delivery evidence.")
        print("Native delivery passed Extended retry, wrong edition hold, episode isolation, placement, both receipts and Plex availability.")
        print("Reboots preserved both placement receipts, delivery histories, decisions and original file hashes.")
    finally:
        docker("rm", "-fv", label + "-desktop", portal, app, worker, services, mail, setup, pg, check=False)
        docker("volume", "rm", storage, ipc, config, data, staging, check=False)
        docker("network", "rm", label, check=False)


if __name__ == "__main__":
    if sys.argv[1] == "--exercise":
        exercise(*sys.argv[2:])
    else:
        with tempfile.TemporaryDirectory() as work:
            run(sys.argv[1], Path(work))
