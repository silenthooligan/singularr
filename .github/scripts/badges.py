"""Write the README's badges, so that the page asks no other service for them.

  python3 .github/scripts/badges.py

The version is the newest one of CHANGELOG.md whose section is no draft.
"""
import os
import re

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, os.pardir)
BADGES = os.path.join(ROOT, "docs", "assets", "badges")


def badge(label, value, color):
    """A badge in the size of GitHub's own. A picture cannot bring its font along, so each text is
    held to a width that is worked out here."""
    def width(text):
        return sum(4 if sign in " .ijl" else 7 for sign in text)

    left, right = width(label) + 12, width(value) + 12
    texts = "".join(
        f'<text x="{x}" y="14" textLength="{width(text)}" lengthAdjust="spacingAndGlyphs">{text}</text>'
        for x, text in ((6, label), (left + 6, value)))
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{left + right}" height="20" role="img" '
            f'aria-label="{label}: {value}"><title>{label}: {value}</title>'
            f'<clipPath id="a"><rect width="{left + right}" height="20" rx="3"/></clipPath>'
            f'<g clip-path="url(#a)"><path fill="#24292e" d="M0 0h{left}v20H0z"/>'
            f'<path fill="{color}" d="M{left} 0h{right}v20H{left}z"/></g>'
            f'<g fill="#fff" font-family="DejaVu Sans,Verdana,sans-serif" font-size="11">{texts}</g></svg>\n')


def newest(changelog):
    """The version of the first section that is no draft."""
    for version, text in re.findall(r"^## (\d\S*)[^\n]*\n(.*?)(?=^## |\Z)", changelog, re.M | re.S):
        if not re.search(r"<!-- *draft", text, re.I):
            return version
    raise SystemExit("CHANGELOG.md has no released version")


def badges(changelog):
    """Every badge by its file name."""
    version = newest(changelog)
    return {"release.svg": badge("beta" if version.startswith("0.") else "release", f"v{version}", "#5b3d92"),
            "license.svg": badge("license", "Apache 2.0", "#3d5a80")}


def changelog():
    with open(os.path.join(ROOT, "CHANGELOG.md"), encoding="utf-8") as f:
        return f.read()


if __name__ == "__main__":
    os.makedirs(BADGES, exist_ok=True)
    for name, text in badges(changelog()).items():
        with open(os.path.join(BADGES, name), "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
