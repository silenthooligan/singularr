import io
import json
import socket
import tempfile
import unittest
from http.client import HTTPConnection
from pathlib import Path
from unittest.mock import Mock, patch

import accounts
import server


class AccountTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.routes = {"tracker": {"adapter": "torrenting", "origin": "https://tracker.example"}}
        self.store = accounts.Accounts(self.tmp.name, self.routes)
        self.verify = Mock()

    def change(self, values, test=False):
        return self.store.change("tracker", values, test, self.verify)

    def test_rotate_keep_clear_and_restart(self):
        with patch("accounts.inherited", return_value="session=old"):
            self.assertTrue(self.store.view("tracker")["inherited"])
            self.change({"revision": 0, "cookie": "session=new"}, test=True)
            self.assertEqual(self.store.settings("tracker")[2], "session=old")
            view = self.change({"revision": 0, "cookie": "session=new", "freeleechOnly": True})
            self.assertNotIn("session=new", json.dumps(view))
            self.assertNotIn(b"session=new", Path(self.store.db).read_bytes())
            self.assertTrue(view["freeleechOnly"])
            self.change({"revision": 1, "freeleechOnly": False})
            restarted = accounts.Accounts(self.tmp.name, self.routes)
            self.assertEqual(restarted.settings("tracker"), (2, "saved", "session=new", False))
            self.change({"revision": 2, "clearCookie": True})
            self.assertFalse(self.store.view("tracker")["credentialSet"])

    def test_refusal_and_concurrent_edits(self):
        self.verify.side_effect = accounts.AccountError(422, "Session expired")
        with self.assertRaises(accounts.AccountError):
            self.change({"revision": 0, "cookie": "session=new"})
        self.assertEqual(self.store.view("tracker")["revision"], 0)
        self.change({"revision": 0, "clearCookie": True})
        with self.assertRaises(accounts.AccountError) as failure:
            self.change({"revision": 0, "clearCookie": True})
        self.assertEqual(failure.exception.status, 409)
        with self.assertRaises(accounts.AccountError):
            self.change({"revision": 1, "cookie": "a=b\r\nOther: header"})
        with self.assertRaises(accounts.AccountError):
            accounts.confirmed_login(b'<form><input type="password"></form>')
        accounts.confirmed_login(b'<a href="/logout.php">Sign out</a>')

    def test_saved_session_and_freeleech_reach_only_fixed_tracker(self):
        route = {**self.routes["tracker"], "_cookie": "session=sample", "_freeleech": True}
        with patch("server.provider_read", return_value=b"<html>No torrents</html>") as read:
            self.assertEqual(server.fetch(route, "Example", 15), [])
        self.assertEqual(read.call_args.args[1:], ("t?q=Example&qf=ti&free=on", "session=sample"))
        with self.assertRaises(accounts.AccountError):
            server.fetch({**route, "_cookie": None}, "Example", 15)

    def test_control_socket_is_separate_and_masks_credentials(self):
        path = str(Path(self.tmp.name) / "test.sock")
        srv = accounts.serve(path, self.store, self.verify)
        self.addCleanup(srv.server_close)
        self.addCleanup(srv.shutdown)
        conn = HTTPConnection("local", timeout=3)
        conn.sock = socket.socket(socket.AF_UNIX)
        conn.sock.connect(path)
        conn.request("GET", "/accounts")
        resp = conn.getresponse()
        self.assertEqual(resp.status, 200)
        self.assertEqual(json.loads(resp.read())[0]["authentication"], "sessionCookie")
        conn.close()
