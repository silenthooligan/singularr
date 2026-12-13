"""Choose floating release aliases from the version tags in this checkout."""
import os
import re
import subprocess
import sys


def channels(version, tags):
    pattern = r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    current_tag = re.fullmatch(pattern + r"(?:-[A-Za-z0-9.]+)?", version)
    if not current_tag:
        raise ValueError(f"Invalid release version {version!r}")
    if "-" in version:
        return False, "", False
    current = tuple(map(int, current_tag.groups()))
    versions = [current]
    for tag in tags:
        match = re.fullmatch("v" + pattern, tag)
        if match:
            versions.append(tuple(map(int, match.groups())))
    line = current == max(v for v in versions if v[:2] == current[:2])
    family = [v for v in versions if (v[0] == 0) == (current[0] == 0)]
    channel = "beta" if current[0] == 0 else "latest"
    return line, channel if current == max(family) else "", current == max(versions)


if __name__ == "__main__":
    tags = subprocess.check_output(["git", "tag", "--list", "v*"], text=True).splitlines()
    line, channel, latest = channels(sys.argv[1], tags)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"line={str(line).lower()}", f"channel={channel}", f"latest={str(latest).lower()}", sep="\n", file=output)
