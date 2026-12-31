"""Disposable tests for the example receiver and request worker. No live credentials."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from datetime import datetime, timezone
import hashlib
import hmac
from http.client import HTTPConnection
from http.server import HTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

# In the public tree the code has a folder of its own beside the examples.
HERE = Path(__file__).resolve()
sys.path.insert(0, str(next(p / "examples" for p in HERE.parents[1:3] if (p / "examples/demand_worker.py").is_file())))
import webhook_receiver as receiver
import demand_worker as worker


class Demand(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name) / "test.db"
        self.db = sqlite3.connect(self.path)
        self.addCleanup(self.db.close)
        self.db.execute("CREATE TABLE events(delivery TEXT PRIMARY KEY, event TEXT NOT NULL, body BLOB NOT NULL)")
        with self.db:
            worker.prepare(self.db)
        self.now = int(time.time())
        self.event = dict(schemaVersion=1, eventId="e-42", event="request.created", test=False,
                          title={"id": "movie-42", "kind": "movie"}, at=self.stamp(0),
                          journal={"id": "e-42", "code": "request_added",
                                   "body": {"kind": "movie", "tmdb_id": 42}},
                          link="https://ignored.example")
        self.secret = b"test-only-" * 4
        self.server = HTTPServer(("127.0.0.1", 0), receiver.Receiver)
        self.server.database = self.path
        self.server.secret = self.secret
        self.thread = threading.Thread(target=self.server.serve_forever, args=(0.02,), daemon=True)
        self.thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.thread.join)
        self.addCleanup(self.server.shutdown)

    def stamp(self, delta):
        return datetime.fromtimestamp(self.now + delta, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.123456Z")

    def accept(self, delivery, event=None, *, valid=True):
        message = json.dumps(self.event if event is None else event).encode()
        stamp = str(self.now)
        tag = hmac.new(self.secret, f"v1.{delivery}.{stamp}.".encode() + message, hashlib.sha256)
        headers = {"Singularr-Delivery": delivery, "Singularr-Timestamp": stamp,
                   "Singularr-Signature": "v1=" + (tag.hexdigest() if valid else "0"*64)}
        with closing(HTTPConnection(*self.server.server_address, timeout=3)) as client:
            client.request("POST", "/singularr", message, headers)
            return client.getresponse().status

    def count(self):
        return self.db.execute("SELECT count(*) FROM observations").fetchone()[0]

    def test_requires_opt_in_signature_freshness_and_an_exact_event(self):
        self.assertEqual(self.accept("1"), 204)
        self.server.report_demand = True
        self.assertEqual(self.accept("1"), 204)
        self.assertEqual(self.accept("2", valid=False), 401)
        for n, fields in enumerate([dict(test=True), dict(eventId=None), dict(schemaVersion=True),
                                    dict(title=None), dict(title={"id": "movie-42/other"}),
                                    dict(event="demand.reported"), dict(at=self.stamp(-360)),
                                    dict(at=self.stamp(360)), dict(at="invalid")], 3):
            self.assertEqual(self.accept(str(n), dict(self.event, **fields)), 204)
        self.assertEqual(self.count(), 0)
        self.assertEqual(self.accept("2"), 204)
        self.assertEqual(self.count(), 1)

    def test_one_lease_and_one_observation_after_a_lost_reply_and_replay(self):
        self.server.report_demand = True
        for delivery in ("21", "21", "22"):
            self.assertEqual(self.accept(delivery), 204)
        self.assertEqual(self.count(), 1)
        seen = []
        barrier = threading.Barrier(2)

        def lose_reply(report):
            seen.append(report)
            raise TimeoutError

        def consume():
            with closing(sqlite3.connect(self.path)) as db:
                barrier.wait(3)
                return worker.run_once(db, lose_reply, lambda: self.now+2)

        with ThreadPoolExecutor(max_workers=2) as pool:
            answers = list(pool.map(lambda _: consume(), range(2)))
        self.assertCountEqual(answers, ["idle", "ready"])
        self.assertEqual(len(seen), 1)
        self.assertEqual(seen[0]["observedAt"], self.stamp(0).replace("456Z", "Z"))
        self.assertEqual(seen[0]["title"], "movie-42")
        self.assertEqual(worker.run_once(self.db, self.fail, lambda: self.now+5), "idle")
        self.assertEqual(worker.run_once(self.db, lambda r: seen.append(r) or "accepted",
                                         lambda: self.now+25), "accepted")
        self.assertEqual(seen[0], seen[1])
        self.assertEqual(self.accept("23"), 204)
        self.assertEqual(worker.run_once(self.db, self.fail, lambda: self.now+75), "idle")

    def test_expired_claim_and_late_answer_cannot_replace_a_revocation(self):
        self.server.report_demand = True
        self.assertEqual(self.accept("1"), 204)

        def lost(report):
            with closing(sqlite3.connect(self.path)) as peer:
                def revoked(retry):
                    self.assertEqual(report, retry)
                    return "refused"
                self.assertEqual(worker.run_once(peer, revoked, lambda: self.now+60), "refused")
            return "accepted"

        self.assertEqual(worker.run_once(self.db, lost, lambda: self.now+5), "superseded")
        self.assertEqual(self.db.execute("SELECT state FROM observations").fetchone()[0], "refused")
        self.assertEqual(worker.run_once(self.db, self.fail, lambda: self.now+120), "idle")

    def test_attempt_limits_cooldown_and_cancellation(self):
        self.server.report_demand = True
        self.assertEqual(self.accept("1"), 204)
        def run(delta, result):
            return worker.run_once(self.db, lambda _: result, lambda: self.now+delta)
        self.assertEqual(run(2, "limited"), "ready")
        self.assertEqual(run(61, "accepted"), "idle")
        self.assertEqual(run(62, "retry"), "ready")
        self.assertEqual(run(110, "retry"), "unconfirmed")
        self.assertEqual(run(200, "accepted"), "idle")
        self.assertEqual(self.accept("2", self.second_event()), 204)
        self.assertIsNotNone(worker.claim(self.db, self.now+201))
        self.assertEqual(run(301, "accepted"), "idle")
        self.assertEqual(self.db.execute("SELECT state FROM observations WHERE event_id='e-43'").fetchone()[0],
                         "expired")

    def test_cancel_preserves_the_receipt_and_rejects_a_late_worker(self):
        self.server.report_demand = True
        self.assertEqual(self.accept("1"), 204)

        def cancel(_report):
            with closing(sqlite3.connect(self.path)) as peer, peer:
                peer.execute("UPDATE observations SET state='canceled', lease=NULL "
                             "WHERE state IN ('ready','sending')")
            return "accepted"

        self.assertEqual(worker.run_once(self.db, cancel, lambda: self.now+5), "superseded")
        self.assertEqual(self.accept("2"), 204)
        self.assertEqual(worker.run_once(self.db, self.fail, lambda: self.now+80), "idle")
        self.assertEqual(self.db.execute("SELECT state,attempts FROM observations").fetchall(),
                         [("canceled", 1)])

    def test_receiver_and_worker_keep_the_same_receipt_across_a_lost_response(self):
        self.server.report_demand = True
        self.assertEqual(self.accept("1"), 204)
        received = {}

        def dispatch(report):
            with patch.object(worker.http.client, "HTTPSConnection") as connect:
                conn = connect.return_value
                response = conn.getresponse.return_value
                duplicate = report["deliveryId"] in received
                received.setdefault(report["deliveryId"], dict(report))
                self.assertEqual(received[report["deliveryId"]], report)
                if duplicate:
                    response.status = 200
                    response.length = 0
                    response.read.return_value = json.dumps({
                        "deliveryId": report["deliveryId"], "duplicate": True,
                    }).encode()
                else:
                    conn.getresponse.side_effect = ConnectionResetError
                return worker.post(("media.example", 443), "fixture", report)

        self.assertEqual(worker.run_once(self.db, dispatch, lambda: self.now+2), "ready")
        self.assertEqual(self.accept("2"), 204)
        self.assertEqual(worker.run_once(self.db, dispatch, lambda: self.now+20), "accepted")
        self.assertEqual(len(received), 1)
        self.assertEqual(worker.run_once(self.db, self.fail, lambda: self.now+80), "idle")

    def second_event(self):
        return dict(self.event, eventId="e-43", journal=dict(self.event["journal"], id="e-43"))

    def test_conflicting_or_missing_request_facts_never_authorize_a_report(self):
        self.server.report_demand = True
        original = {"kind": "show", "tmdb_id": 53, "title_id": 11}
        message = dict(self.event, title={"id": "show-53", "kind": "show"})
        journal = dict(self.event["journal"], body=original)
        for index, altered in enumerate([
            None, dict(journal, id="e-7"), dict(journal, code="copy_added"),
            dict(journal, body=dict(original, kind="movie")),
            dict(journal, body=dict(original, tmdb_id=51)),
            dict(journal, body=dict(original, tmdb_id=None)),
            dict(journal, body=dict(original, first_read=True)),
        ], 1):
            self.assertEqual(self.accept(str(index), dict(message, journal=altered)), 204)
            self.assertEqual(self.count(), 0)
        self.assertEqual(self.accept("10", dict(message, journal=journal)), 204)
        self.assertEqual(self.count(), 1)

    def test_requeuing_a_refused_report_retains_identity_and_attempt_limit(self):
        self.server.report_demand = True
        self.assertEqual(self.accept("1"), 204)
        seen = []
        for attempt in range(1, 4):
            self.assertEqual(worker.run_once(self.db, lambda r: seen.append(r) or "refused",
                                             lambda: self.now+attempt*10), "refused")
            with self.db:
                result = self.db.execute("""
                    UPDATE observations SET state='ready', due=strftime('%s','now')
                    WHERE event_id='e-42' AND state='refused' AND attempts<3
                      AND expires>CAST(strftime('%s','now') AS INTEGER)
                """)
            self.assertEqual(result.rowcount, int(attempt < 3))
        self.assertEqual(seen, [seen[0]] * 3)
        self.assertEqual(worker.run_once(self.db, self.fail, lambda: self.now+40), "idle")

    def test_rate_limit_delays_other_events_for_the_same_key(self):
        self.server.report_demand = True
        self.assertEqual(self.accept("1"), 204)
        self.assertEqual(self.accept("2", self.second_event()), 204)
        self.assertEqual(worker.run_once(self.db, lambda _: "limited", lambda: self.now+2), "ready")
        with closing(sqlite3.connect(self.path)) as peer:
            self.assertEqual(worker.run_once(peer, self.fail, lambda: self.now+61), "idle")
            self.assertEqual(worker.run_once(peer, lambda _: "accepted", lambda: self.now+62), "accepted")
        self.assertEqual(worker.run_once(self.db, lambda _: "accepted", lambda: self.now+63), "accepted")

    def test_only_the_configured_origin_receives_the_key(self):
        for bad in ["http://example.test", "https://a@b", "https://a/b", "https://a?b", "https://a:0",
                    "https://a:65536", "https://a#b", "https://a\nb"]:
            with self.assertRaises(ValueError):
                worker.origin(bad)
        destination = worker.origin("https://server.example:8443/")
        with patch.object(worker.http.client, "HTTPSConnection") as connect:
            conn = connect.return_value
            reply = conn.getresponse.return_value
            reply.length = 0
            report = {"deliveryId": "local"}
            for status, result in [(307,"refused"), (401,"refused"), (403,"refused"), (429,"limited"),
                                   (503,"retry"), (201,"accepted"), (200,"accepted")]:
                connect.reset_mock()
                reply.status = status
                reply.read.return_value = json.dumps(dict(report,duplicate=status == 200)).encode()
                self.assertEqual(worker.post(destination, "fixture", report), result)
                connect.assert_called_once_with("server.example", 8443, timeout=10)
                conn.request.assert_called_once_with("POST", "/api/v1/processing/demand", json.dumps(report).encode(),
                                                     {"Authorization": "Bearer fixture", "Content-Type": "application/json"})
            reply.length = 3
            self.assertEqual(worker.post(destination, "fixture", report), "retry")
            reply.length = 0
            reply.read.return_value = b'{"deliveryId":"local","duplicate":true}'.ljust(4097)
            self.assertEqual(worker.post(destination, "fixture", report), "retry")
            reply.read.return_value = b'{"deliveryId":"other","duplicate":true}'
            self.assertEqual(worker.post(destination, "fixture", report), "retry")


if __name__ == "__main__":
    unittest.main()
