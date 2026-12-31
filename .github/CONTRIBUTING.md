# Contributing to Singularr

Singularr is a self-hosted media library manager. It is built to replace Radarr, Sonarr, Seerr,
Tautulli, Bazarr, Maintainerr and Cleanuparr with one application. The [roadmap](../docs/roadmap.md) lists
the work. The [project board](https://github.com/users/silenthooligan/projects/2) tracks it. Issues
labeled help wanted are open to anyone. Open an issue or a
[discussion](https://github.com/silenthooligan/singularr/discussions) before a large change.

## Open work

- Reproduce a scoring discrepancy using two invented release names, a profile, expected quality order and the actual matching rules.
- Test library setup with different Plex, manager and worker mounts. Include the expected and observed service names. Use disposable data.
- Improve accessibility in the desktop library and profile editors. Include the viewport, theme and keyboard steps.
- Add recorded connector responses for a client or indexer. Remove tokens, account details, local addresses and real paths.

For a focused desktop check, install the Python Playwright package and its Chromium browser, then run the following from the repository root. The fixtures use a loopback server and simulated responses.

```bash
python -m pip install playwright
python -m playwright install chromium
python app/tools/test_manager_folders.py
python app/tools/test_profile_comparison.py
```

## Bug reports

Open an [issue](https://github.com/silenthooligan/singularr/issues/new/choose) with the version
(Settings, System), the integrations in use, the steps taken and the result. Include the status, the
problem's `code` and the time of a failed request. Remove keys, tokens and addresses from logs before
posting. Report security problems privately ([SECURITY.md](SECURITY.md)).

## Development setup

The [CI workflow](workflows/ci.yml) is the reference. Everything builds in Docker:

```bash
git clone https://github.com/silenthooligan/singularr.git
cd singularr
docker buildx build --target check --output type=cacheonly app   # fmt, clippy, every test
docker build -t singularr app                                     # the image
```

A build outside Docker needs the nightly toolchain named in `app/rust-toolchain.toml`. Run cargo in `app/`. The database-backed
tests need PostgreSQL 18 (`app/tools/gate.sh` starts a throwaway one).

## Code map

| Area | Directory |
|---|---|
| Release parsing, the policy and its evaluation (no I/O) | `app/crates/singularr-core/` |
| The connector SDK: the way out's types, the declared calls, the rules, the kinds of engine and their items (no I/O) | `app/crates/singularr-sdk/` |
| The platform: the bootstrap, the database and the migration runner, the journal, callers and API keys, the HTTP sender, mail, ffmpeg runs, the settings mechanism, the access per action | `app/crates/singularr-platform/` |
| Server core: configuration, the migrations, the location database. The platform's modules keep their paths here | `app/server/src/core/` |
| Adapters, one per service, and one manifest per type (`manifests.rs`) | `app/server/src/engines/` |
| Routes under `/api/v1` | `app/server/src/api/` |
| Search, grab and import through the managers | `app/server/src/acquire/` |
| Web client (plain JS and CSS, no build step) | `app/web/` |
| Default policy and editions | `app/rules/` |

## Conventions

- **Outbound calls:** each adapter lists the calls it may send (`Calls` in `app/crates/singularr-sdk/src/http.rs`).
  A new call needs a test that passes it in its declared form and refuses it in any other form.
- **Interface text:** follows [docs/copy.md](../docs/copy.md). Controls have labels. The interface never
  addresses the person.
- **Routes:** a new route must pass the blocker lists (`python3 app/tools/blockcheck.py`).
- **Dependencies:** a new dependency must pass `bash app/tools/deps-audit.sh`: no open advisory, a license
  listed in `app/deny.toml`, crates.io as its source.
- **Tests:** every change needs tests against recorded answers in `app/server/tests/fixtures`. No test calls a
  real service.

Open pull requests against `main`. Keep each one small and focused.
