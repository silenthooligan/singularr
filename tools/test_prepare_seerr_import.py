"""Synthetic exports only. Exercise the same file path an owner uses."""
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest

from prepare_seerr_import import main


class OfflinePreview(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        root = Path(work.name)
        self.settings, self.people, self.output = root / "source", root / "people", root / "preview"
        q = {"quotaLimit": 0, "quotaDays": 7}
        self.settings.write_text(json.dumps({"main": {"apiKey": "PRIVATE",
            "defaultPermissions": 288, "defaultQuotas": {"movie": q, "tv": q}}}), encoding="utf-8")
        self.user = {"id": 7, "plexId": 37, "permissions": 288, "movieQuotaLimit": 0,
                     "tvQuotaDays": None, "username": "PRIVATE", "plexToken": "PRIVATE",
                     "settings": {"notificationAgents": 2, "watchlistSyncMovies": True, "email": "PRIVATE"}}
        self.save([self.user])

    def save(self, data):
        self.people.write_text(json.dumps(data), encoding="utf-8")

    def run_tool(self, *args):
        capture = io.StringIO()
        with contextlib.redirect_stdout(capture), contextlib.redirect_stderr(capture):
            try:
                main(["--settings", str(self.settings), "--output", str(self.output),
                      "--users", str(self.people), *args])
            finally:
                self.assertNotIn("PRIVATE", capture.getvalue())

    def test_only_safe_fields_and_off_by_default(self):
        self.run_tool()
        raw = self.output.read_text(encoding="utf-8")
        self.assertNotIn("PRIVATE", raw)
        data = json.loads(raw)
        self.assertFalse(data["enable"])
        self.assertFalse(data["export"]["useDefaults"])
        self.assertNotIn("bridge", data["export"])
        self.assertEqual(data["export"]["users"], [{"id": 7, "plexId": 37, "permissions": 288,
            "movieQuotaLimit": 0, "watchlist": True, "notifications": True, "blocked": False}])
        self.assertEqual(len(data["samples"]), 5)
        self.assertEqual(data["samples"][0]["plexAccountId"], "37")
        with self.assertRaises(SystemExit):
            self.run_tool("--enable")
        self.assertEqual(raw, self.output.read_text(encoding="utf-8"))

    def test_requires_all_pages_and_valid_ids(self):
        page = {"pageInfo": {"page": 1, "pages": 2, "results": 2}, "results": [self.user]}
        self.save(page)
        with self.assertRaises(SystemExit):
            self.run_tool()
        second = self.people.with_name("second")
        page["pageInfo"]["page"] = 2
        page["results"] = [{"id": 1, "plexId": None, "permissions": 2}]
        second.write_text(json.dumps(page), encoding="utf-8")
        self.run_tool(str(second), "--bridge-limit", "2", "--approve-pending",
                      "--exempt-user", "1", "--replace-account", "37", "--enable")
        data = json.loads(self.output.read_text(encoding="utf-8"))
        self.assertEqual(data["export"]["bridge"], {"seasonsPerShow": 2, "exemptUsers": [1], "approvePending": True})
        self.assertTrue(data["enable"])
        self.assertEqual(data["export"]["replace"], [37])

    def test_invalid_input_never_leaves_a_preview(self):
        for invalid in ({"id": True}, {"permissions": -1}, {"plexId": "PRIVATE"}, {"movieQuotaDays": False}):
            self.save([{**self.user, **invalid}])
            with self.assertRaises(SystemExit):
                self.run_tool()
        for repeated in ({"id": 8}, {"plexId": 38}):
            self.save([self.user, {**self.user, **repeated}])
            with self.assertRaises(SystemExit):
                self.run_tool()
        self.save([self.user])
        for flags in (("--exempt-user", "7"), ("--approve-pending",), ("--bridge-limit", "0"),
                      ("--replace-account", "7"), ("--blocked-user", "37")):
            with self.assertRaises(SystemExit):
                self.run_tool(*flags)
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
