"""A release's section of CHANGELOG.md is its release text on GitHub, so it stays short."""
import os
import re
import unittest

CHANGELOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, os.pardir, "CHANGELOG.md")
WORDS = 300


class ChangelogTests(unittest.TestCase):
    def test_every_release_text_is_short(self):
        with open(CHANGELOG, encoding="utf-8") as f:
            sections = re.findall(r"^## (\d\S*)[^\n]*\n(.*?)(?=^## |\Z)", f.read(), re.M | re.S)
        self.assertTrue(sections)
        for version, text in sections:
            with self.subTest(version=version):
                self.assertLessEqual(len(text.split()), WORDS, "docs/releases.md, Release notes")


if __name__ == "__main__":
    unittest.main()
