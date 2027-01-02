"""A release's section of CHANGELOG.md is its release text on GitHub: headings, bullets under them,
and behind each bullet the pull requests it comes from."""
import os
import re
import unittest

CHANGELOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, os.pardir, "CHANGELOG.md")
# The first release whose text has this form.
SINCE = (0, 4, 6)
LINKS = re.compile(r" \((?:\[#(\d+)\]\(https://github\.com/silenthooligan/singularr/pull/\1\)(?:, (?=\[))?)+\)$")
# A line written before its pull request has a number names it by a word.
WAITING = re.compile(r" \(PR:[a-z-]+(?:, PR:[a-z-]+)*\)$")
# What to do first comes from no pull request.
WITHOUT = ("Before upgrading",)


def faults(text, draft=False):
    """What keeps a release text from being headings with bullets that link their pull requests."""
    found, heading, bullets = [], None, 0
    for line in [*text.splitlines(), "### "]:
        if line.startswith("### "):
            if heading is not None and not bullets:
                found.append(f"nothing under {heading}")
            heading, bullets = line[4:], 0
        elif line.strip():
            bullets += 1
            waits = WAITING.search(line)
            if not line.startswith("- "):
                found.append(f"no bullet: {line}")
            elif heading is None:
                found.append(f"no heading above: {line}")
            elif waits and not draft:
                found.append(f"no number yet: {line}")
            elif not waits and heading not in WITHOUT and not LINKS.search(line):
                found.append(f"no pull request: {line}")
    return found


class ChangelogTests(unittest.TestCase):
    def test_every_release_text_has_headings_bullets_and_links(self):
        with open(CHANGELOG, encoding="utf-8") as f:
            sections = re.findall(r"^## (\d\S*)[^\n]*\n(.*?)(?=^## |\Z)", f.read(), re.M | re.S)
        self.assertTrue(sections)
        draft = os.environ.get("SINGULARR_CHANGELOG") == "draft"
        for version, text in sections:
            if tuple(int(n) for n in re.findall(r"\d+", version)[:3]) >= SINCE:
                with self.subTest(version=version):
                    self.assertEqual(faults(text, draft), [], "docs/releases.md, Release notes")

    def test_what_does_not_belong_is_named(self):
        link = "[#12](https://github.com/silenthooligan/singularr/pull/12)"
        good = f"### Before upgrading\n\n- Back up first\n\n### New\n\n- One ({link})\n- Two ({link}, {link})\n"
        self.assertEqual(faults(good), [])
        waiting = "### New\n\n- One (PR:one-word)\n- Two (PR:one, PR:two)\n"
        self.assertEqual(faults(waiting, draft=True), [])
        self.assertEqual(len(faults(waiting)), 2)
        for bad in (f"- One ({link})", f"### New\n\nOne ({link})", "### New\n\n- One", f"### New\n\n- One {link}",
                    "### New\n\n- One ([#12](https://example.com/pull/12))", f"### New\n\n### Fixed\n\n- One ({link})",
                    "### New\n\n- One ([#12](https://github.com/silenthooligan/singularr/pull/13))"):
            self.assertEqual(len(faults(bad)), 1, bad)


if __name__ == "__main__":
    unittest.main()
