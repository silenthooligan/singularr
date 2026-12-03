import tempfile
import unittest

from announces import Announcements, release


class AnnounceTests(unittest.TestCase):
    def test_publisher_channel_and_durable_cursor(self):
        message = ":NekoNeko!bot@relay PRIVMSG #nyaannounce :[Live Action - Raw] - North.Road.S01E01.1080p - (220.30MiB) - (https://nyaa.si/view/654321/torrent)"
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
