"""A release's section of CHANGELOG.md is its release text on GitHub, so it stays short."""
import os
import re
import unittest

CHANGELOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, os.pardir, "CHANGELOG.md")
WORDS = 300
# The pull requests a line comes from, as links at its end. They are no words of the text.
LINKS = re.compile(r" \((?:\[#(\d+)\]\(https://github\.com/silenthooligan/singularr/pull/\1\)(?:, (?=\[))?)+\)")


class ChangelogTests(unittest.TestCase):
    def test_every_release_text_is_short(self):
        with open(CHANGELOG, encoding="utf-8") as f:
            sections = re.findall(r"^## (\d\S*)[^\n]*\n(.*?)(?=^## |\Z)", f.read(), re.M | re.S)
        self.assertTrue(sections)
        for version, text in sections:
            with self.subTest(version=version):
                self.assertLessEqual(len(LINKS.sub("", text).split()), WORDS, "docs/releases.md, Release notes")

    def test_only_whole_links_are_left_out(self):
        link = "[#12](https://github.com/silenthooligan/singularr/pull/12)"
        self.assertEqual(LINKS.sub("", f"- One line ({link}, {link})"), "- One line")
        for kept in (f"- One line {link}", "- One line ([#12](https://example.com/pull/12))",
                     "- One line ([#12](https://github.com/silenthooligan/singularr/pull/13))"):
            self.assertEqual(LINKS.sub("", kept), kept)


if __name__ == "__main__":
    unittest.main()
