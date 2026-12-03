import tempfile
import unittest

from announces import Announcements, release


class AnnounceTests(unittest.TestCase):
    def test_publisher_channel_and_durable_cursor(self):
        message = ":NekoNeko!bot@relay PRIVMSG #nyaannounce :[Live Action - Raw] - North.Road.S01E01.1080p - (220.30MiB) - https://nyaa.si/view/654321/torrent trusted"
        item = release(message)
        self.assertEqual(item.provider_id, "https://nyaa.si/view/654321")
        self.assertIsNone(release(message.replace("NekoNeko", "untrusted")))
        self.assertIsNone(release(message.replace("#nyaannounce", "#other")))
        self.assertIsNone(release(message.replace("nyaa.si", "elsewhere.example")))
        with tempfile.TemporaryDirectory() as path:
            worker = Announcements(path, lambda: False)
            worker.record(item)
            worker.record(item)
            worker.record(None)
            rows, cursor, epoch, _, gap = worker.page(0, 50, start=False)
            self.assertEqual(rows, [item])
            self.assertTrue(gap)
            reopened = Announcements(path, lambda: False)
            self.assertEqual(reopened.page(cursor, 50, start=False)[:3], ([], cursor, epoch))


    def test_changed_evidence_is_delivered_again(self):
        from providers import Candidate
        with tempfile.TemporaryDirectory() as path:
            worker=Announcements(path,lambda:False)
            worker.record(Candidate("First", 5, provider_id="id"))
            _,cursor,_,_,_=worker.page(0,10,start=False)
            worker.record(Candidate("Corrected", 6, provider_id="id"))
            self.assertEqual(worker.page(cursor,10,start=False)[0][0].name,"Corrected")

    def test_conditional_snapshot_reuses_only_normalized_releases(self):
        import io
        from unittest.mock import patch
        from urllib.error import HTTPError
        import server
        route={"adapter":"nyaasi","origin":"https://example.test"}
        with tempfile.TemporaryDirectory() as path:
            raw=io.BytesIO(b"<rss><channel><item><guid>private-locator</guid><title>North Road</title></item></channel></rss>")
            raw.headers={"ETag":'"test"'}
            with patch("server.provider_request",return_value=raw):
                initial=server.recent_snapshot(route,"source",path)
            with patch("server.provider_request",side_effect=HTTPError("https://example.test",304,"Not modified",{},None)) as req:
                repeated=server.recent_snapshot(route,"source",path)
                self.assertEqual(req.call_args.args[3],{"If-None-Match":'"test"'})
            self.assertEqual(initial.findtext(".//guid"),repeated.findtext(".//guid"))
            self.assertNotIn("private-locator",repeated.findtext(".//guid"))
