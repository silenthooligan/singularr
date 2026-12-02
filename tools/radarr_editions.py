#!/usr/bin/env python3
"""Preserve a movie's edition through Radarr's own file editor and rename preview."""

import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
from xml.etree import ElementTree
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

MARKER = re.compile(r"\{edition-([^{}]+)\}", re.I)
ANNIVERSARY = re.compile(
    r"\b(?:(\d{1,3})(?:st|nd|rd|th)?\s*(?:years?\s*)?)?anniv(?:ersary)?\b", re.I
)
CUTS = (
    (r"\b(?:director['’ ]?s (?:cut|edition|version)|DC)\b", "Director's Cut"),
    (r"\bfinal cut\b", "Final Cut"),
    (r"\bopen ?matte\b", "Open Matte"),
    (r"\bimax\b", "IMAX"),
    (r"\btheatrical(?: cut)?\b", "Theatrical"),
    (r"\b(?:special edition|SE)\b", "Special Edition"),
    (r"\bcriterion(?: collection)?\b", "Criterion"),
    (r"\bremastered\b", "Remastered"),
    (r"\buncut\b", "Uncut"),
)


def normal(text):
    return " ".join(re.findall(r"[^\W_]+", text.casefold()))


def clean(label):
    if label is None:
        return None
    if not isinstance(label, str) or any(
        ord(c) < 32 or c in '{}[]/\\:*?"<>|' for c in label
    ):
        raise ValueError("Invalid edition label")
    label = " ".join(label.split())
    if len(label.encode()) > 160:
        raise ValueError("Edition label too long")
    return label or None


def cut(text):
    text = re.sub(r"[._-]+", " ", text).strip()
    unrated = re.search(r"\bunrated\b", text, re.I)
    extended = re.search(r"\bextended\b", text, re.I)
    if unrated and extended:
        return "Unrated Extended"
    if unrated or extended:
        return "Unrated" if unrated else "Extended"
    a = ANNIVERSARY.search(text)
    if a:
        if not a[1]:
            return "Anniversary"
        n = int(a[1])
        suffix = (
            "th"
            if 11 <= n % 100 <= 13
            else {1: "st", 2: "nd", 3: "rd"}.get(n % 10, "th")
        )
        return f"{n}{suffix} Anniversary"
    return next(
        (label for pattern, label in CUTS if re.search(pattern, text, re.I)), None
    )


def explicit_edition(name):
    markers = {clean(marker) for marker in MARKER.findall(name)}
    if len(markers) > 1:
        raise ValueError("Conflicting edition markers in one filename")
    return next(iter(markers), None)


def evidence(name, title, year):
    """Only inspect the suffix of the same movie. A title can itself contain 'Unrated'."""
    if not isinstance(name, str) or not name or not title:
        return None
    name = re.split(r"[/\\]", name)[-1]
    explicit = MARKER.findall(name)
    # A library ID can precede an old, unbracketed cut. Keep that suffix for recovery.
    without_ids = re.sub(r"\{(?:tmdb|imdb|tvdb)-[a-z0-9]+\}", " ", name, flags=re.I)
    prefix = re.split(r"\{|\[", without_ids, maxsplit=1)[0]
    words = normal(prefix)
    t = normal(title)
    if not t or (words != t and not words.startswith(t + " ")):
        return None
    suffix = words[len(t) :].strip()
    if suffix:
        first = suffix.split()[0]
        if re.fullmatch(r"(?:19|20)\d\d", first):
            if year and first != str(year):
                return None
        elif not re.match(
            r"^(?:unrated|extended|director|directors|final|imax|theatrical|special|criterion|remastered|uncut|open matte|anniv(?:ersary)?|\d+(?:st|nd|rd|th)? (?:years? )?anniv(?:ersary)?)\b",
            suffix,
        ):
            return None
    if explicit:
        return explicit_edition(name)
    return cut(suffix + " " + " ".join(re.findall(r"\[([^\]]+)\]", name)))


def choose(recorded, names, title, year, *, verified_filename=None):
    candidates = [clean(recorded), explicit_edition(verified_filename or "")] + [
        evidence(name, title, year) for name in names
    ]
    aliases = {
        "extended cut": "extended",
        "extended edition": "extended",
        "extended version": "extended",
        "unrated cut": "unrated",
        "unrated edition": "unrated",
        "unrated version": "unrated",
        "theatrical cut": "theatrical",
        "theatrical release": "theatrical",
        "directors cut": "director's cut",
        "director’s cut": "director's cut",
        "criterion collection": "criterion",
        "anniversary edition": "anniversary",
    }
    labels = {}
    for label in filter(None, candidates):
        key = aliases.get(label.casefold(), label.casefold())
        labels.setdefault(key, label)
    if "unrated extended" in labels:
        for k in ("extended", "extended cut", "unrated"):
            labels.pop(k, None)
    if any(re.fullmatch(r"\d+(?:st|nd|rd|th) anniversary", k) for k in labels):
        labels.pop("anniversary", None)
    if len(labels) > 1:
        raise ValueError("Conflicting edition evidence: " + ", ".join(labels.values()))
    return next(iter(labels.values()), None)


def container_title(path):
    binary = shutil.which("ffprobe") or next(
        (
            s
            for s in (
                "/app/custom-ffmpeg/bin/ffprobe",
                "/app/radarr/bin/ffprobe",
                "/usr/lib/radarr/bin/ffprobe",
            )
            if Path(s).is_file()
        ),
        None,
    )
    fmt = {
        ".mkv": "matroska",
        ".webm": "matroska",
        ".mp4": "mov",
        ".m4v": "mov",
        ".mov": "mov",
    }.get(path.suffix.lower())
    if (
        not binary
        or not fmt
        or not path.is_absolute()
        or path.is_symlink()
        or not path.is_file()
    ):
        return None
    try:
        result = subprocess.run(
            [
                binary,
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-f",
                fmt,
                "-show_entries",
                "format_tags=title",
                "-of",
                "json",
                "-i",
                str(path),
            ],
            capture_output=True,
            timeout=4,
            check=True,
        )
        if len(result.stdout) > 8192:
            return None
        return json.loads(result.stdout).get("format", {}).get("tags", {}).get("title")
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def client(base, key):
    if urlsplit(base).scheme not in ("http", "https") or not key:
        raise ValueError("Configure RADARR_URL and RADARR_API_KEY")
    opener = build_opener(NoRedirect())

    def call(path, method="GET", payload=None):
        request = Request(
            base.rstrip("/") + "/api/v3/" + path,
            method=method,
            data=None if payload is None else json.dumps(payload).encode(),
            headers={"X-Api-Key": key, "Content-Type": "application/json"},
        )
        with opener.open(request, timeout=12) as result:
            data = result.read(4_000_001)
            if len(data) > 4_000_000:
                raise ValueError("Unexpected Radarr response size")
            return json.loads(data) if data.strip() else None

    return call


def verified_event_source(call, movie_id, file_id, path, event_source):
    # The webhook identifies a candidate. Radarr's import history must associate that source
    # with this exact file before it can influence a library rename.
    history = call(f"history/movie?movieId={movie_id}&eventType=3")
    for row in history:
        data = row.get("data") or {}
        if (
            row.get("movieId") == movie_id
            and str(data.get("fileId")) == str(file_id)
            and data.get("droppedPath") == event_source
            and data.get("importedPath") == str(path)
        ):
            return event_source
    return None


def reconcile(call, movie_id, file_id, expected_path=None, event_source=None):
    """Scope every write to the exact movie file in the import event. Radarr owns the disk move."""
    movie = call(f"movie/{movie_id}")
    file = call(f"moviefile/{file_id}")
    if (
        movie.get("id"),
        movie.get("movieFileId") or (movie.get("movieFile") or {}).get("id"),
        file.get("movieId"),
        file.get("id"),
    ) != (movie_id, file_id, movie_id, file_id):
        return "Superseded file"
    p = Path(file["path"])
    if expected_path and p != Path(expected_path):
        return "Superseded path"
    folder = Path(movie["path"])
    if not p.is_absolute() or p.parent.resolve() != folder.resolve() or p.is_symlink():
        raise ValueError("File outside the selected movie directory")
    identity = p.stat()
    if not stat.S_ISREG(identity.st_mode) or identity.st_size != file["size"]:
        raise ValueError("Imported file changed")
    source = None
    if evidence(event_source, movie["title"], movie.get("year")):
        source = verified_event_source(call, movie_id, file_id, p, event_source)
    label = choose(
        file.get("edition"),
        [
            p.name,
            file.get("sceneName"),
            file.get("originalFilePath"),
            source,
            container_title(p),
        ],
        movie["title"],
        movie.get("year"),
        verified_filename=p.name,
    )
    if not label:
        return "No marked edition"
    if file.get("edition") == label and MARKER.findall(p.name) == [label]:
        return "Already named"
    naming = call("config/naming")
    if (
        not naming.get("renameMovies")
        or "{edition-{edition tags}}"
        not in naming.get("standardMovieFormat", "").casefold()
    ):
        raise ValueError(
            "Enable Radarr Rename Movies and add {edition-{Edition Tags}} to Standard Movie Format"
        )

    def unchanged():
        now = call(f"moviefile/{file_id}")
        if (now.get("movieId"), now.get("path"), now.get("size")) != (
            movie_id,
            str(p),
            identity.st_size,
        ) or not os.path.samestat(identity, p.stat()):
            raise ValueError("Movie file changed during naming")
        return now

    current = unchanged()
    if current.get("edition") not in (file.get("edition"), label):
        raise ValueError("Edition changed during naming")
    if current.get("edition") != label:
        call("moviefile/bulk", "PUT", [{"id": file_id, "edition": label}])
    if MARKER.findall(p.name) == [label]:
        return "Edition saved"
    options = [
        v
        for v in call(f"rename?movieId={movie_id}")
        if (v.get("movieId"), v.get("movieFileId")) == (movie_id, file_id)
    ]
    if len(options) != 1:
        raise ValueError("Expected one rename preview for this file")
    src = folder / Path(options[0]["existingPath"])
    dest = folder / Path(options[0]["newPath"])
    if (
        src != p
        or dest.parent != p.parent
        or dest.suffix.lower() != p.suffix.lower()
        or MARKER.findall(dest.name) != [label]
    ):
        raise ValueError(
            "Radarr preview does not preserve the selected edition and directory"
        )
    if os.path.lexists(dest) or any(
        os.path.lexists(dest.with_name(dest.stem + entry.name[len(p.stem) :]))
        for entry in p.parent.iterdir()
        if entry != p and entry.name.startswith(p.stem + ".")
    ):
        raise ValueError("Edition filename or a companion file already exists")
    if unchanged().get("edition") != label:
        raise ValueError("Edition changed before rename")
    jobs = call("command")
    if any(
        j.get("name") == "RenameFiles"
        and j.get("status") in ("queued", "started")
        and (j.get("body") or {}).get("movieId") == movie_id
        and file_id in ((j.get("body") or {}).get("files") or [])
        for j in jobs
    ):
        return str(dest)
    call(
        "command",
        "POST",
        {"name": "RenameFiles", "movieId": movie_id, "files": [file_id]},
    )
    return str(dest)


def main():
    env = {k.lower(): v for k, v in os.environ.items()}
    event = env.get("radarr_eventtype", "").casefold()
    if event == "test":
        return
    if event not in ("download", "moviefileimport", "moviefileupgrade"):
        return
    mid = int(env["radarr_movie_id"])
    fid = int(env["radarr_moviefile_id"])
    if min(mid, fid) <= 0:
        raise ValueError("Invalid import event identity")
    url, key = env.get("radarr_url"), env.get("radarr_api_key")
    if not url or not key:
        config = ElementTree.parse(
            Path(env.get("radarr_appdata", "/config")) / "config.xml"
        ).getroot()
        url = url or "http://127.0.0.1:" + config.findtext("Port", "7878") + (
            config.findtext("UrlBase") or ""
        )
        key = key or config.findtext("ApiKey")
    print(
        reconcile(
            client(url, key),
            mid,
            fid,
            env["radarr_moviefile_path"],
            env.get("radarr_moviefile_sourcepath"),
        )
    )


if __name__ == "__main__":
    main()
