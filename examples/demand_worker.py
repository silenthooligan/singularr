#!/usr/bin/env python3
"""Report one queued request from the example receiver. Run explicitly with --send."""

import argparse
from contextlib import closing
from datetime import datetime, timezone
import http.client
import json
import os
from pathlib import Path
import re
import sqlite3
import time
from urllib.parse import urlsplit
import uuid

WINDOW = 300
LEASE = 45
LIMIT = 3


def enqueue(db, message, now):
    """Called only inside the signed receiver's transaction for a new delivery."""
    if (type(message.get("schemaVersion")) is not int or message["schemaVersion"] != 1
            or message.get("test") is not False or message.get("event") != "request.created"):
        return
    event, card, stamp = (message.get(k) for k in ("eventId", "title", "at"))
    if not isinstance(event, str) or not re.fullmatch(r"e-[1-9][0-9]{0,18}", event):
        return
    title = card.get("id") if isinstance(card, dict) else None
    if not isinstance(title, str) or not re.fullmatch(r"(movie|show)-[1-9][0-9]{0,18}", title):
        return
    journal = message.get("journal")
    if (not isinstance(journal, dict) or journal.get("id") != event
            or journal.get("code") != "request_added"):
        return
    facts = journal.get("body")
    if not isinstance(facts, dict) or facts.get("first_read"):
        return
    kind, tmdb = facts.get("kind"), facts.get("tmdb_id")
    if (kind not in ("movie", "show") or type(tmdb) is not int
            or card.get("kind") != kind or title != f"{kind}-{tmdb}"):
        return
    if not isinstance(stamp, str) or not re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d{1,9})?Z", stamp):
        return
    try:
        at = datetime.fromisoformat(stamp[:-1].split(".")[0]).replace(tzinfo=timezone.utc)
        digits = stamp[:-1].partition(".")[2]
        at = at.replace(microsecond=int((digits + "000")[:3]) * 1000)
        observed = at.timestamp()
    except (ValueError, OSError, OverflowError):
        return
    if abs(now - observed) >= WINDOW:
        return
    db.execute(
        "INSERT INTO observations(event_id, observation, title, stamp, expires, due, state) "
        "VALUES (?,?,?,?,?,?,'ready') ON CONFLICT(event_id) DO NOTHING",
        (event, str(uuid.uuid4()), title, at.isoformat(timespec="milliseconds").replace("+00:00","Z"),
         observed + WINDOW, max(now, observed)),
    )


def prepare(db):
    db.execute("""CREATE TABLE IF NOT EXISTS observations(
        event_id TEXT PRIMARY KEY, observation TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
        stamp TEXT NOT NULL, expires REAL NOT NULL, due REAL NOT NULL, state TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0, lease TEXT)""")
    db.execute("CREATE INDEX IF NOT EXISTS observations_due ON observations(state,due)")
    # Each queue belongs to a single installation and reporting key.
    db.execute("CREATE TABLE IF NOT EXISTS cooldown(id INTEGER PRIMARY KEY CHECK(id=1), until REAL NOT NULL)")
    db.execute("INSERT OR IGNORE INTO cooldown VALUES (1,0)")


def claim(db, now):
    """Commit the lease before the network call. Never renew the original time window."""
    with db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("UPDATE observations SET state='expired',lease=NULL WHERE "
                   "(state='ready' OR (state='sending' AND due<=?)) AND (expires<=? OR attempts>=?)",
                   (now, now, LIMIT))
        if db.execute("SELECT until FROM cooldown WHERE id=1").fetchone()[0] > now:
            return None
        row = db.execute("SELECT observation,title,stamp,attempts FROM observations "
                         "WHERE state IN ('ready','sending') AND due<=? ORDER BY due LIMIT 1",
                         (now,)).fetchone()
        if not row:
            return None
        delivery, title, stamp, attempts = row
        lease = str(uuid.uuid4())
        db.execute("UPDATE observations SET state='sending',lease=?,due=?,attempts=attempts+1 "
                   "WHERE observation=?", (lease, now + LEASE, delivery))
        return lease, attempts+1, {"schemaVersion": 1, "deliveryId": delivery, "title": title, "observedAt": stamp}


def origin(value):
    """The API origin comes from the operator. Event links are never destinations."""
    if not re.fullmatch(r"https://(?:[a-zA-Z0-9.-]+|\[[a-fA-F0-9:]+\])(?::[0-9]{1,5})?/?", value):
        raise ValueError("An HTTPS origin is required")
    address = urlsplit(value)
    if not address.hostname or address.port == 0:
        raise ValueError("Invalid origin")
    return address.hostname, address.port or 443


def post(destination, key, report):
    # A single fixed request. HTTPSConnection verifies TLS and never follows redirects.
    with closing(http.client.HTTPSConnection(*destination, timeout=10)) as conn:
        conn.request("POST", "/api/v1/processing/demand", json.dumps(report).encode(),
                     {"Authorization": "Bearer " + key, "Content-Type": "application/json"})
        reply = conn.getresponse()
        if reply.status == 429:
            return "limited"
        if reply.status in (408, 500, 502, 503, 504):
            return "retry"
        if reply.status not in (200, 201):
            return "refused"
        body = reply.read(4097)
        if len(body) > 4096 or reply.length not in (None, 0):
            return "retry"
        receipt = json.loads(body)
        if (isinstance(receipt, dict) and receipt.get("deliveryId") == report["deliveryId"]
                and receipt.get("duplicate") is (reply.status == 200)):
            return "accepted"
        return "retry"


def run_once(db, send, clock=time.time):
    item = claim(db, clock())
    if item is None:
        return "idle"
    lease, attempt, report = item
    try:
        result = send(report)
    except (OSError, http.client.HTTPException, ValueError, RecursionError):
        result = "retry"
    now = clock()
    due = now
    limited = result == "limited"
    if result in ("limited", "retry"):
        due += 60 if result == "limited" else (15 if attempt == 1 else 45)
        result = "ready" if attempt < LIMIT else "unconfirmed"
    with db:
        if limited:
            db.execute("UPDATE cooldown SET until=max(until,?) WHERE id=1", (due,))
        rows = db.execute("UPDATE observations SET state=?,due=?,lease=NULL "
                          "WHERE state='sending' AND lease=? AND observation=?",
                          (result, due, lease, report["deliveryId"])).rowcount
    return result if rows else "superseded"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", type=Path, required=True)
    parser.add_argument("--origin", type=origin, required=True)
    parser.add_argument("--send", action="store_true", required=True)
    args = parser.parse_args()
    key = os.environ.get("SINGULARR_DEMAND_TOKEN", "")
    if not re.fullmatch(r"[!-~]{1,1024}", key):
        parser.error("Set the reporting key in SINGULARR_DEMAND_TOKEN.")
    try:
        with closing(sqlite3.connect(args.db.resolve().as_uri() + "?mode=rw", uri=True)) as db:
            result = run_once(db, lambda report: post(args.origin, key, report))
    except sqlite3.Error:
        parser.error("Check the receiver database and enable demand reporting first.")
    print(result)
    return 0 if result in ("idle", "accepted") else 1


if __name__ == "__main__":
    raise SystemExit(main())
