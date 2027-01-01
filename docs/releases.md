# Releases

A tag `vX.Y.Z` starts the release workflow (`.github/workflows/release.yml`). It runs the CI and the
dependency audit, and beside them builds and checks the image for amd64 and arm64 and pushes both to
`ghcr.io/silenthooligan/singularr` without a tag. Once everything has passed, it tags the image, signs
it and records where it was built ([README, Verify an image](../README.md#verify-an-image)), then
publishes the GitHub release with the changelog's section for that version. When a check fails, no tag,
signature or release exists.

Tag a commit whose `docker` run on `main` has finished: that run keeps the compiled layers, and the
release reads them. Without them the release compiles both images itself, which takes about 40 minutes.
If a scan refuses a package that only an older layer still holds, delete the cache
(`gh cache delete --all`) and run the release again.

## Release notes

The changelog's section is the release text, 300 words at most (`.github/scripts/test_changelog.py`).
Each line under **Your files and data**, **Security**, **New** and **Fixed** ends with links to the pull
requests it comes from, which do not count as words.
Use these headings, and only those that apply:

- **Before upgrading**: what to do first, such as a backup, and what stops working without it.
- **Your files and data**: what Singularr can now change, store, send or show, and what is off by default.
- **Security**, **New** and **Fixed**: one short line each. Group small fixes.

Settings, routes and internal changes belong in the documentation.

`python3 .github/scripts/badges.py` writes the README's badges for the newest version of the changelog.
`.github/scripts/test_badges.py` fails while the version in the badge is another one.

## Release lines

A release tag names a commit of `main`, or, for a patch of an older line, a commit of
`maintenance/X.Y`: `v0.2.3` comes from `maintenance/0.2` or from `main`. The workflow's first job
checks this with read access only, and a tag on any other commit stops there, before a job that may
write to the registry starts. The check is part of the workflow of the tagged commit: it catches a
mistake on a commit that carries this workflow, and the tag ruleset (Settings on GitHub) keeps
everyone else's release tags out. Only tags on these lines count for the channels below.

## Published once

A version is published once. A run for a version whose image is in the registry, or whose GitHub
release exists, stops in its first job and pushes nothing, also when the tag is deleted and pushed
again on another commit.

The first job's plan belongs to the attempt of the run it was made in. Re-run failed jobs and Re-run
job run the jobs they name with the outputs the other jobs gave in an earlier attempt, the plan among
them. So every job that pushes, and the job that publishes the release, works only with a plan of its
own attempt, and a plan of an earlier attempt stops it with "Re-run all jobs". Re-run all jobs plans
again: a run that failed before its first push goes on with the channels of that moment, and a run
whose version was published meanwhile stops. Each job that pushes also asks the registry right before
its push whether the version's tag is as the plan saw it. After the tags are made, the version's tag
is read back, and the run signs it only when it holds exactly the run's own images.

A run that pushed its images and failed afterwards (in the signing, or in the release itself) leaves
its version published without a finished release. A replacement started by hand finishes it, and the
release notes say so.

One release runs at a time. GitHub keeps one more run waiting behind it: a third run cancels the
waiting one, which is then started again with Re-run all jobs.

## Replacing a published version

A run started by hand on the version's tag, with the input `replace` set to the word `replace` and a
`reason`, publishes a published version again:

```bash
gh workflow run release.yml --ref v0.3.0 -f replace=replace -f reason="The arm64 image missed its media tools"
```

It rebuilds the commit the version was published from, the one its images name in the label
`org.opencontainers.image.revision`, and refuses a tag that names another commit. The release notes
keep a line for each replacement: the date, the commit, the run, the reason (as code, so nothing in it
renders), and the digest and commit of the image it replaced. An image pulled by its digest stays the
bits it was. A replacement moves the tags that a first publish of that version would move at that
moment (the table below): its `X.Y.Z` always, and `X.Y`, `beta` or `latest` only while it is the
highest version that tag points at.

## Channels

| Tag | Points at |
|---|---|
| `X.Y.Z` | that version; only a replacement moves it |
| `X.Y` | the highest version of the line |
| `beta` | the highest 0.x version; the default of `docker-compose.yml` |
| `latest` | the highest version from 1.0 on |

The release with the highest version is the repository's latest release. A patch of an older line
(0.2.3 after 0.3.0) moves its own `X.Y` and no other channel. A version with a suffix (`0.3.0-rc.1`)
is a pre-release and moves no channel.

## Dependency audit

cargo-deny (`app/tools/deps-audit.sh`, rules in `app/deny.toml`) is a job of every release beside the CI, and
no image is pushed until it passes. It also runs every morning and on each change of the dependencies
on `main` (`.github/workflows/audit.yml`).

## Maintenance lines

A patch of an older line comes from the branch `maintenance/X.Y`:

- The branch starts at the last release of its line (`v0.2.2` for 0.2.3), so the patch carries that
  release's code and migrations, and that release counts for the line's `X.Y` tag.
- A tag runs the release workflow of the commit it names. The branch holds the release files at the
  state of `main`, moved together: `.github/workflows/release.yml`, `docker.yml`, `audit.yml`,
  `ci.yml` and `.github/scripts/`. A `release.yml` without the `workflow_call` of `audit.yml` does not
  load, and `release_channels.py` has no command line of its own.
- Up to 0.4 the code stands at the top of the repository. Such a line takes its release files from
  `v0.4.4`, not from `main`: the ones of `main` name the paths under `app/`.
- The branch is pushed before its tag: the first job refuses a commit on neither line.
- The audit runs on `main` by itself. On the line it is started by hand before the tag (`audit.yml`,
  Run workflow, the branch); a lockfile with an advisory stops the release at its `audit` job.
- A run for a tag made before these checks runs the old workflow of its commit, and GitHub lets it run
  again for 30 days after it first ran: Re-run all jobs on it publishes that version again and moves
  its channels. Such runs are deleted, or left until they are too old to run again.
- Only a commit that carries this workflow is tagged: on any other, none of these checks run.

## Who can release

Write access to the repository is release access. Anyone with it can start `release.yml` by hand on a
release tag, run a release's jobs again, or push a workflow on a branch of their own that asks for
`packages: write` and `contents: write`, then writes to the registry or the releases with none of
these checks. Write access to this repository stays with its owner. The workflow's checks catch
mistakes on commits that carry it, and the settings below keep everyone else's tags out. An image built
by any other workflow, or at any other ref, fails the checks of
[README, Verify an image](../README.md#verify-an-image), which name this workflow and the release's
tag.

## Settings on GitHub

This repository has both settings below since 7 December 2026. A fork that publishes releases of its
own needs the same.

A tag ruleset keeps release tags to the repository's owner (Settings, Rules, Rulesets, New ruleset,
New tag ruleset):

| Setting | Value |
|---|---|
| Ruleset name | Release tags |
| Enforcement status | Active |
| Bypass list | Repository admin, always allowed |
| Target tags | the pattern `v*` |
| Rules | Restrict creations, Restrict updates, Restrict deletions, Block force pushes |

With it, a push that creates, moves or deletes a `v*` tag is refused for everyone but the owner, so no
other branch's copy of the workflow runs as a release. The owner tags commits of `main` and
`maintenance/X.Y` only; a tag on any other commit that carries this workflow stops in its first job.

Release immutability (Settings, General, Releases) is on, and recommended for any repository that
publishes releases. A published release's tag cannot be moved or deleted, and the tag name of a
deleted immutable release cannot be used again, so a version is published once by GitHub's own rule
too. The release notes stay editable, which the line of a replacement needs. The assets are locked as
well: on a source release made while immutability is on, a second run of `ffmpeg-source.yml` fails,
since it can no longer add or replace files.
