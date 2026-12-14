import unittest

from release_channels import channels


class ReleaseChannelTests(unittest.TestCase):
    def test_maintenance_only_advances_its_own_line(self):
        self.assertEqual(channels("0.2.2", ["v0.3.0", "v0.2.1"]), (True, "", False))

    def test_earlier_patch_cannot_move_its_line_backward(self):
        self.assertEqual(channels("0.2.2", ["v0.2.10"]), (False, "", False))

    def test_candidate_only_publishes_version(self):
        self.assertEqual(channels("0.3.0-rc.2", []), (False, "", False))

    def test_the_first_publish_with_its_own_tag_and_unrelated_tags_promotes(self):
        # Every checkout of a release run holds the run's own tag, v0.2.2 here.
        self.assertEqual(channels("0.2.2", ["ffmpeg-8", "v0.3.0-rc.1", "v0.2.2"]), (True, "beta", True))

    def test_a_rerun_of_a_published_version_advances_no_channel(self):
        # The tags of a rerun are those of its first publish (above): the registry and the release tell
        # them apart. With 0.2.2 published, the run stops before any channel is decided.
        from release_gate import Refused, decide

        recorded = {
            "event": "push",
            "ref": "refs/tags/v0.2.2",
            "attempt": "1",
            "commit": "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d",
            "tags": ["v0.2.2", "v0.3.0-rc.1"],
            "lines": {"main": True, "maintenance/0.2": None},
            "image": {"status": 200, "digest": "sha256:" + "ab" * 32},
            "release": {"status": 200},
            "replace": "",
            "reason": "",
            "date": "2026-12-07",
            "run": "",
        }
        with self.assertRaises(Refused) as refused:
            decide("0.2.2", recorded)
        self.assertIn("0.2.2 is already published", str(refused.exception))

    def test_stable_and_beta_have_distinct_channels(self):
        self.assertEqual(channels("0.5.0", ["v1.1.0"]), (True, "beta", False))
        self.assertEqual(channels("1.1.0", ["v0.5.0"]), (True, "latest", True))


if __name__ == "__main__":
    unittest.main()
