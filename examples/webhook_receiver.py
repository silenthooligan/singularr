#!/usr/bin/env python3
"""Verify a Singularr webhook and record each delivery once. Requires Python 3.9 or later.

Set SINGULARR_WEBHOOK_SIGNING_SECRET to the signing secret saved in Notifications.
Run python examples/webhook_receiver.py --db /var/lib/request-worker/events.sqlite3 --port 8088
and route
HTTPS POST /singularr through a reverse proxy to this local listener.
"""
import argparse
import hashlib
import hmac
import json
import os
import re
import sqlite3
import time
from contextlib import closing
from http.server import BaseHTTPRequestHandler, HTTPServer

MAX_BODY = 1024 * 1024
WINDOW_SECONDS = 300


def verify(secret, delivery, timestamp, signature, body, now):
    """Authenticate the exact body before parsing it. Retries have a new send time."""
    if not re.fullmatch(r"[1-9][0-9]{0,18}|test-[0-9a-f]{32}", delivery):
        return False
    if not re.fullmatch(r"[0-9]{1,12}", timestamp) or abs(now - int(timestamp)) > WINDOW_SECONDS:
        return False
    if not re.fullmatch(r"v1=[0-9a-f]{64}", signature):
        return False
    prefix = f"v1.{delivery}.{timestamp}.".encode("ascii")
    expected = hmac.new(secret, prefix + body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(signature[3:], expected)


def record(database, delivery, event, body, *, report_demand=False):
    # This insert is the example's local action. Additional database work can be done
    # in this transaction when inserted.rowcount is 1.
    with closing(sqlite3.connect(database)) as db, db:
        inserted = db.execute(
            "INSERT INTO events(delivery, event, body) VALUES (?, ?, ?) "
            "ON CONFLICT(delivery) DO NOTHING", (delivery, event, body)
        )
        if report_demand and inserted.rowcount == 1 and not delivery.startswith("test-"):
            from demand_worker import enqueue
            enqueue(db, json.loads(body), time.time())
        return inserted.rowcount == 1


class Receiver(BaseHTTPRequestHandler):
    timeout = 10

    def do_POST(self):
        sizes = self.headers.get_all("Content-Length") or []
        if len(sizes) != 1 or not re.fullmatch(r"[0-9]{1,9}", sizes[0]) or self.headers.get("Transfer-Encoding"):
            return self.reply(400)
        length = int(sizes[0])
        if length > MAX_BODY:
            return self.reply(413)
        try:
            body = self.rfile.read(length)
        except TimeoutError:
            return self.reply(408)
        if self.path != "/singularr":
            return self.reply(404)
        fields = [self.headers.get_all("Singularr-" + name) or [] for name in ("Delivery", "Timestamp", "Signature")]
        if any(len(values) != 1 for values in fields):
            return self.reply(401)
        delivery, timestamp, signature = (values[0] for values in fields)
        if len(body) != length or not verify(self.server.secret, delivery, timestamp, signature, body, int(time.time())):
            return self.reply(401)
        try:
            envelope = json.loads(body)
            if not isinstance(envelope, dict) or not isinstance(envelope.get("event"), str):
                return self.reply(400)
        except (ValueError, UnicodeError, RecursionError):
            return self.reply(400)
        try:
            record(self.server.database, delivery, envelope["event"], body,
                   report_demand=getattr(self.server, "report_demand", False))
        except sqlite3.Error:
            return self.reply(503)
        self.reply(204)

    def reply(self, status):
        self.send_response(status)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *args):
        # Keep request paths, headers and event contents out of access logs.
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", default="events.sqlite3")
    parser.add_argument("--port", type=int, default=8088)
    parser.add_argument("--queue-demand", action="store_true",
                        help="Queue new request observations for the separate demand worker.")
    args = parser.parse_args()
    secret = os.environ.get("SINGULARR_WEBHOOK_SIGNING_SECRET", "").encode("utf-8")
    if not 32 <= len(secret) <= 512:
        parser.error("Set SINGULARR_WEBHOOK_SIGNING_SECRET to the configured signing secret.")
    with closing(sqlite3.connect(args.db)) as db, db:
        db.execute("CREATE TABLE IF NOT EXISTS events(delivery TEXT PRIMARY KEY, event TEXT NOT NULL, body BLOB NOT NULL)")
        if args.queue_demand:
            from demand_worker import prepare
            prepare(db)
    with HTTPServer(("127.0.0.1", args.port), Receiver) as server:
        server.report_demand = args.queue_demand
        server.secret = secret
        server.database = args.db
        server.serve_forever()


if __name__ == "__main__":
    main()
