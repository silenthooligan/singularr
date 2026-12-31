"""The README's badges are files of the repository, so nothing else keeps them true."""
import os
import unittest

import badges


class BadgeTests(unittest.TestCase):
    def test_the_badges_say_what_the_changelog_says(self):
        for name, text in badges.badges(badges.changelog()).items():
            with self.subTest(name=name), open(os.path.join(badges.BADGES, name), encoding="utf-8") as f:
                self.assertEqual(f.read(), text, "run python3 .github/scripts/badges.py")

    def test_the_version_is_the_newest_released_one(self):
        self.assertEqual(badges.newest("## Unreleased\n\n## 0.5.0 (beta)\n<!-- draft -->\n- A\n\n## 0.4.4 (beta)\n- B\n"), "0.4.4")
        self.assertIn("beta: v0.4.4", badges.badges("## 0.4.4 (beta)\n- B\n")["release.svg"])
        self.assertIn("release: v1.0.0", badges.badges("## 1.0.0\n- B\n")["release.svg"])


if __name__ == "__main__":
    unittest.main()
