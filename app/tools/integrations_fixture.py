"""A stack of fifteen integrations in mixed states for browser checks of Settings, Integrations.

The shapes are the ones `GET /api/v1/integrations`, `/integrations/{id}`, `/jobs`, `/settings` and
`/workspace` answer. Every role is filled but one (indexers). Times are counted back from `now`, so a
page reads the same whenever a check runs.
"""
from datetime import datetime, timedelta, timezone

GROUPS = [
    ("server", "Media server", "Libraries, sessions and music"),
    ("playback", "Playback history", "Earlier plays, devices and delivery details"),
    ("managers", "Managers", "Managers that search, grab and import for their own libraries"),
    ("upkeep", "Subtitles and cleanup", "Services that fetch subtitles or clean up instead of Singularr"),
    ("downloads", "Download clients", "Torrent and Usenet clients"),
    ("indexers", "Indexers", "Indexer managers and the indexers they keep"),
    ("processing", "Processing", "Workers that process files after import"),
    ("requests", "Request sources", "Requests made in another request service"),
    ("metadata", "Metadata providers", "Titles, artwork, ratings and episode order"),
]

MANAGER_ACTIONS = [
    ("search", "Search for releases"), ("grab", "Grab a release"), ("import", "Import a refused download"),
    ("remove", "Remove a download"), ("import-file", "Import a processed file"),
]
MOVIE_ACTIONS = MANAGER_ACTIONS + [("edit", "Change a movie's profile and folder")]
# The download clients that take a grab: the one write they have.
GRAB = [("grab", "Add a release")]
WORKER_ACTIONS = [
    ("limits", "Change worker limits"), ("pause", "Pause and resume nodes"), ("cancel", "Cancel a worker's file"),
    ("requeue", "Requeue a file"), ("scan", "Scan a library"), ("watch", "Switch folder watching"),
    ("flow", "Assign a flow to a library"),
]

# type, label, group, description, how many are read, read at all, default address, secret key and label
TYPES = [
    ("plex", "Plex Media Server", "server", "Libraries, ratings, plays, editions, music and sessions", 1, True, "http://plex:32400", "token", "Token", []),
    ("tautulli", "Tautulli", "playback", "Play history with durations, devices and delivery", 1, True, "http://tautulli:8181", "apiKey", "API key", []),
    ("radarr", "Radarr", "managers", "Movies, files, editions, queue and history", None, True, "http://radarr:7878", "apiKey", "API key", MOVIE_ACTIONS),
    ("sonarr", "Sonarr", "managers", "Shows, episodes, files, queue and history", None, True, "http://sonarr:8989", "apiKey", "API key", MANAGER_ACTIONS),
    ("bazarr", "Bazarr", "upkeep", "How it fetches subtitles, and what it did last", 1, True, "http://bazarr:6767", "apiKey", "API key", []),
    ("maintainerr", "Maintainerr", "upkeep", "By which rules it removes titles, and what it did last", 1, True, "http://maintainerr:6246", "apiKey", "API key", []),
    ("cleanuparr", "Cleanuparr", "upkeep", "How it clears the download client, and what it did last", 1, True, "http://cleanuparr:11011", "apiKey", "API key", []),
    ("qbittorrent", "qBittorrent", "downloads", "Torrents, progress and unassigned downloads", None, True, "http://qbittorrent:8080", "password", "Password", GRAB),
    ("transmission", "Transmission", "downloads", "Torrents, progress and unassigned downloads", None, True, "http://transmission:9091", "password", "Password", []),
    ("deluge", "Deluge", "downloads", "Torrents, progress and unassigned downloads", None, True, "http://deluge:8112", "password", "Password", []),
    ("sabnzbd", "SABnzbd", "downloads", "Usenet downloads, progress and unassigned downloads", None, True, "http://sabnzbd:8080", "apiKey", "API key", GRAB),
    ("prowlarr", "Prowlarr", "indexers", "Indexers", None, True, "http://prowlarr:9696", "apiKey", "API key", []),
    ("jackett", "Jackett", "indexers", "Indexers", None, True, "http://jackett:9117", "apiKey", "API key", []),
    ("tdarr", "Tdarr", "processing", "Worker nodes, queues, active workers, libraries and flows", None, True, "http://tdarr:8265", "apiKey", "API key", WORKER_ACTIONS),
    ("seerr", "Seerr", "requests", "Requests made in Seerr", 1, True, "http://seerr:5055", "apiKey", "API key", []),
    ("tmdb", "TMDB", "metadata", "Titles, people, collections, artwork, trailers, ratings and where to watch", 1, True, None, "token", "Read access token", []),
    ("tvdb", "TVDB", "metadata", "Episode order and numbering", 1, True, None, "key", "API key", []),
]

# id, type, name, role, state, detail, version, address, configured, actions switched on,
# seconds since the last check, seconds since the last pass that succeeded, round trip, counts, error
ROWS = [
    ("plex", "plex", "Plex", "media server", "ok", "4 libraries, 2 playing", "1.43.5", "http://plex:32400", True, [], 30, 36, 18, {"libraries": 4, "playing": 2}, None),
    ("tautulli", "tautulli", "Tautulli", "plays", "ok", "Online", "2.16.1", "http://tautulli:8181", True, [], 240, 250, 64, {}, None),
    ("radarr", "radarr", "Radarr", "movies", "ok", "4,470 titles, 21 in queue", "6.0.4", "http://radarr:7878", True, ["search", "grab"], 44, 50, 41, {"titles": 4470, "queue": 21}, None),
    ("radarr-4k", "radarr", "Radarr 4K", "movies", "down", "Connection refused", "6.0.4", "http://radarr-4k:7878", True, [], 95, 7400, None, {"titles": 612},
     "error sending request for url (http://radarr-4k:7878/api/v3/system/status): connection refused"),
    ("sonarr", "sonarr", "Sonarr", "shows", "ok", "373 shows, 16 in queue", "4.0.16", "http://sonarr:8989", True, [a for a, _ in MANAGER_ACTIONS], 58, 64, 47, {"shows": 373, "queue": 16}, None),
    ("sonarr-4k", "sonarr", "Sonarr 4K", "shows", "warn", "Not configured: SONARR_4K_API_KEY is not set", None, "http://sonarr-4k:8989", False, [], None, None, None, {}, None),
    ("qbittorrent", "qbittorrent", "qBittorrent", "downloads", "ok", "58 torrents, 9 active", "5.1.2", "http://qbittorrent:8080", True, [], 12, 15, 22, {"torrents": 58, "active": 9}, None),
    ("transmission", "transmission", "Transmission", "downloads", "down", "Timed out", "4.0.6", "http://transmission:9091", True, [], 130, 3900, None, {"torrents": 14},
     "error sending request for url (http://transmission:9091/transmission/rpc): operation timed out"),
    ("deluge", "deluge", "Deluge", "downloads", "ok", "7 torrents", "2.2.0", "http://deluge:8112", True, [], 20, 26, 35, {"torrents": 7}, None),
    ("sabnzbd", "sabnzbd", "SABnzbd", "downloads", "warn", "Not contacted", None, "http://sabnzbd:8080", True, [], None, None, None, {}, None),
    ("tdarr", "tdarr", "Tdarr", "processing", "ok", "4 flows, 2 running", "2.45.01", "http://tdarr:8265", True, ["pause", "cancel", "requeue", "scan"], 28, 300, 33, {"flows": 4, "running": 2}, None),
    ("tdarr-archive", "tdarr", "Tdarr archive", "processing", "ok", "2 flows", "2.45.01", "http://tdarr-archive:8265", True, [], 33, 320, 39, {"flows": 2}, None),
    ("seerr", "seerr", "Seerr", "requests", "ok", "1,543 requests, 3 pending", "2.7.3", "http://seerr:5055", True, [], 110, 118, 63, {"requests": 1543, "pending": 3}, None),
    ("tmdb", "tmdb", "TMDB", "Titles, people, collections, artwork, trailers, ratings and where to watch", "ok", "Configured", None, "https://api.themoviedb.org", True, [], 600, None, 120, {}, None),
    ("tvdb", "tvdb", "TVDB", "Episode order and numbering", "warn", "Not configured: SINGULARR_TVDB_KEY is not set", None, "https://api4.thetvdb.com", False, [], None, None, None, {}, None),
]

READS = {
    "plex": ["Libraries and folders", "Movies and shows with ratings, plays and editions", "Artists, albums and tracks", "Now playing", "Artwork"],
    "radarr": ["Movies and their files", "Quality profiles and custom formats", "Queue and history", "Tags"],
    "sonarr": ["Shows, seasons and episodes", "Quality profiles and custom formats", "Queue and history", "Tags"],
    "tdarr": ["Nodes and workers", "Queues", "Libraries and flows"],
}


def stamp(now, seconds):
    return None if seconds is None else (now - timedelta(seconds=seconds)).strftime("%Y-%m-%dT%H:%M:%SZ")


def groups(native=False):
    return [{"id": i, "label": label, "description": text, "native": native and i == "managers"} for i, label, text in GROUPS]


def types():
    out = []
    for kind, label, group, text, most, read, address, secret, secret_label, actions in TYPES:
        fields = []
        if address:
            fields.append({"key": "address", "label": "Address", "type": "url", "placeholder": address, "help": "As reached from the server", "part": "connection"})
        fields.append({"key": secret, "label": secret_label, "type": "secret", "placeholder": None, "help": "Read from an environment variable", "part": "connection"})
        out.append({"type": kind, "label": label, "group": group, "description": text, "max": most, "available": read,
                    "reads": READS.get(kind, [text]), "writes": [label for _, label in actions], "fields": fields,
                    # As the server says it: a configured manager selects the Connected stack, and nothing else does.
                    "selectsConnected": group == "managers"})
    return out


def integrations(now, native=False):
    kinds = {t[0]: t for t in TYPES}
    out = []
    for key, kind, name, role, state, detail, version, address, configured, on, checked, synced, ms, counts, error in ROWS:
        group = kinds[kind][2]
        if native and group == "managers":
            continue
        offered = kinds[kind][9]
        provider = group == "metadata"
        out.append({
            "id": key, "type": kind, "group": group, "name": name, "role": role, "state": state, "detail": detail, "version": version,
            "address": address, "source": "default" if provider and not configured else "environment",
            "env": None if not configured and provider else f"{key.upper().replace('-', '_')}_URL",
            "file": None, "editable": False, "configured": configured,
            "lastCheck": stamp(now, checked), "lastSync": stamp(now, synced), "latencyMs": ms,
            "latency": [] if ms is None else [ms + step for step in (4, -3, 6, 0, -2, 9, -5, 2, 0)],
            "counts": counts, "reads": READS.get(kind, [kinds[kind][3]]), "writes": [label for _, label in offered], "error": error,
            "jobs": [] if provider or not configured else [f"{key}:titles", f"{key}:queue"],
            "access": "act" if on else "read", "accessSource": "saved" if on else "default",
            "actions": [{"id": i, "label": label, "access": "act" if i in on else "read"} for i, label in offered],
        })
    return out


def detail(row, now):
    """`GET /api/v1/integrations/{id}`: the panel, its fields and its recent checks."""
    key = row["id"]
    variable = key.upper().replace("-", "_")
    provider = row["group"] == "metadata"
    field = lambda name, label, kind, part, **more: {
        "key": f"integrations.{key}.{name}", "label": label, "type": kind, "value": None, "default": None, "source": "environment",
        "env": None, "file": None, "editable": False, "restart": True, "scope": "instance", "help": "", "part": part, **more}
    fields = []
    if not provider:
        fields.append(field("name", "Name", "text", "connection", value=row["name"], source="default"))
        fields.append(field("address", "Address", "url", "connection", value=row["address"], env=f"{variable}_URL", help="As reached from the server"))
    fields.append(field("token" if row["type"] in ("plex", "tmdb") else "apiKey", "Token" if row["type"] == "plex" else "API key", "secret", "connection",
                        set=row["configured"], env=f"{variable}_API_KEY", help=f"Read from {variable}_API_KEY in the environment"))
    if row["jobs"]:
        fields.append(field("syncEvery", "Sync interval", "duration", "schedule", value=900, default=900, source="default", restart=False))
        fields.append(field("queueEvery", "Queue interval", "duration", "schedule", value=60, default=60, source="default", restart=False))
    if row["actions"]:
        fields.append(field("access", "Access", "select", "access", value=row["access"], default="read", source=row["accessSource"], editable=True, restart=False))
    down = row["state"] == "down"
    log = [] if row["lastCheck"] is None else [
        {"at": stamp(now, 60 * n + 20), "state": "down" if down and n < 3 else "ok", "detail": row["detail"] if down and n < 3 else "Online",
         "via": "titles" if n % 2 else "queue", "ms": None if down and n < 3 else (row["latencyMs"] or 40) + n}
        for n in range(6)]
    return {**row, "settings": fields, "log": log}


def jobs(rows, now):
    out = []
    for row in rows:
        for n, job in enumerate(row["jobs"]):
            out.append({"id": job, "label": f"{row['name']} {'titles' if n == 0 else 'queue'}", "description": "", "integration": row["id"],
                        "every": 900 if n == 0 else 60, "lastRun": row["lastSync"], "lastResult": "ok" if row["state"] == "ok" else "failed",
                        "lastDetail": row["detail"], "took": 410, "nextRun": stamp(now, -(840 if n == 0 else 45)), "running": False, "canRun": True, "runs": 12})
    return {"jobs": out, "cache": []}


def settings(native=False):
    field = lambda key, label, kind, **more: {"key": key, "label": label, "type": kind, "value": None, "default": None, "source": "default",
                                              "editable": True, "restart": False, "scope": "instance", "help": "", **more}
    path = field("general.managementPath", "Management path", "select", value="native" if native else "connected", default="native",
                 source="default" if native else "integration", editable=native, help="A configured Radarr or Sonarr selects the Connected stack",
                 options=[{"value": "native", "label": "Singularr Native"}, {"value": "connected", "label": "Connected stack"}])
    return {"sections": [
        {"id": "general", "label": "General", "summary": "", "panels": [], "groups": [
            {"id": "names", "label": "Names", "help": "", "fields": [field("general.name", "Workspace name", "text", value="Workspace")]},
            {"id": "management", "label": "Library management", "help": "Who decides what to grab and who writes the files", "fields": [path]}]},
        {"id": "integrations", "label": "Integrations", "summary": "Services and metadata providers", "panels": ["integrations"], "groups": [
            {"id": "metadata", "label": "Metadata providers", "help": "", "fields": [
                field("integrations.tmdbToken", "TMDB read access token", "secret", set=True, source="environment", env="SINGULARR_TMDB_TOKEN", editable=False, restart=True),
                field("integrations.tvdbKey", "TVDB API key", "secret", set=False, env="SINGULARR_TVDB_KEY", editable=False, restart=True,
                      help="TVDB v4 key, for comparing episode order")]},
            {"id": "connections", "label": "Connections", "help": "", "fields": [
                field("integrations.instanceFile", "Instance file", "path", env="SINGULARR_INSTANCE", editable=False, restart=True,
                      help="Lists integrations; secrets stay in the environment"),
                field("integrations.timeout", "Request timeout", "duration", value=30, default=30, min=5),
                field("integrations.plexWebUrl", "Plex web app address", "url", value="https://app.plex.tv/desktop", default="https://app.plex.tv/desktop",
                      help="Base address for links that open a title in Plex")]}]},
        {"id": "libraries", "label": "Libraries", "summary": "", "panels": ["libraries"], "groups": []},
    ]}


def workspace_rows(rows):
    """The integrations of `GET /workspace` as the server lists them (`engines::model::IntegrationView`): every
    integration of the configuration, no metadata provider, and no group."""
    return [{**{k: row[k] for k in ("id", "type", "name", "role", "state", "detail", "version", "access", "actions")},
             "accessSource": row.get("accessSource", "default")} for row in rows if row["group"] != "metadata"]


def home_answer(attention=()):
    """`GET /home` as the server answers it (`api::pages::model::Home`), with these items needing attention."""
    return {"stats": [{"id": "movies", "label": "Movies", "value": 12, "detail": "In the library"}], "attention": list(attention),
            "added": {"movies": [], "episodes": []}, "upcoming": [], "queue": {"movies": 0, "shows": 0}, "requests": [],
            "nowPlaying": []}


def job_answers(libraries=()):
    """What "Who does what" reads beside the integrations, in the server's shapes, with every job off."""
    def rows(**more):
        return [dict(library=l["id"], name=l["name"], kind=l["kind"], linked=True, mode="off", **more) for l in libraries]
    return {
        "acquire/schedules": {"libraries": rows(upgrades=False), "canReplace": False, "canDelete": False},
        "acquire/subtitles/schedules": {"libraries": rows(), "canDownload": False, "canWrite": False, "canMake": False,
                                        "canTranslate": False},
        "acquire/retention": {"libraries": rows(), "canDelete": False},
        "requests/cutover": {"portal": {"revision": 1, "singularrOnly": False, "autoEnroll": False, "householdRules": True,
                                        "active": False}, "routes": [], "impact": {"mirroredOpen": 0}},
        "requests/letters": {"rules": {"revision": 1, "server": None}, "servers": []},
        "notifications": {"types": [], "groups": [], "events": [], "channels": [], "deliveries": []},
        "processing/rules": {"rules": []},
    }


def replies(now=None, native=False):
    """Every answer a Settings page asks for, by the route's path after `/api/v1/`."""
    now = now or datetime.now(timezone.utc)
    rows = integrations(now, native)
    out = {
        "whoami": {"kind": "owner", "name": "Workspace owner", "grants": []},
        "workspace": {"name": "Workspace", "mode": "observe", "user": {"name": "Workspace owner", "role": "owner"}, "libraries": [], "counts": {},
                      "integrations": workspace_rows(rows)},
        "settings": settings(native),
        "integrations": {"editable": False, "file": None, "groups": groups(native), "types": types(), "integrations": rows,
                         "placementWorker": False, "nativeImport": False},
        "jobs": jobs(rows, now),
        "libraries": {"libraries": [], "total": 0}, "people": {"people": [], "roles": [], "permissions": []}, "rules": {"profiles": []},
    }
    out.update(job_answers())
    for row in rows:
        out[f"integrations/{row['id']}"] = detail(row, now)
    return out
