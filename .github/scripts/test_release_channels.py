import unittest

from release_channels import channels


class ReleaseChannelTests(unittest.TestCase):
    def test_maintenance_only_advances_its_own_line(self):
        self.assertEqual(channels("0.2.2", ["v0.3.0", "v0.2.1"]), (True, "", False))

    def test_earlier_patch_cannot_move_its_line_backward(self):
        self.assertEqual(channels("0.2.2", ["v0.2.10"]), (False, "", False))

    def test_candidate_only_publishes_version(self):
        self.assertEqual(channels("0.3.0-rc.2", []), (False, "", False))

    def test_unrelated_tags_and_candidates_do_not_prevent_promotion(self):
        self.assertEqual(channels("0.2.2", ["ffmpeg-8", "v0.3.0-rc.1", "v0.2.2"]), (True, "beta", True))

    def test_stable_and_beta_have_distinct_channels(self):
        self.assertEqual(channels("0.5.0", ["v1.1.0"]), (True, "beta", False))
        self.assertEqual(channels("1.1.0", ["v0.5.0"]), (True, "latest", True))


if __name__ == "__main__":
    unittest.main()
