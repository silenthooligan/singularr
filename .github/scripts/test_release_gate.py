"""Tests of release_gate.py, run the way the release workflows run it.

A release run decides with facts: the commit and the release tags in git, whether the registry holds
the version's image, whether GitHub holds its release, the run's attempt and the inputs of a run
started by hand. The plan prints the facts it decided on. PlanTests give it such recorded facts
(RELEASE_FACTS) and read its exit status, its message and its outputs. The other tests give it a git
repository, and a registry and GitHub API on 127.0.0.1 that answer from this file, with a second
server on another port for the answers that come from elsewhere.
"""
import base64
import hashlib
import http.server
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
GATE = os.path.join(HERE, "release_gate.py")
IMAGE = "ghcr.io/owner/singularr"
COMMIT = "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d"
OTHER = "9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c"
PUBLISHED = "sha256:" + "ab" * 32
TOKEN = "test-token"
RUN = "https://github.com/owner/singularr/actions/runs/7"
FIRST = {"line": "true", "channel": "beta", "latest": "true", "replace": "false", "note": "", "earlier": "",
         "attempt": "1"}
NO_CHANNEL = dict(FIRST, line="false", channel="", latest="false")

INDEX = "application/vnd.oci.image.index.v1+json"
MANIFEST = "application/vnd.oci.image.manifest.v1+json"
CONFIG = "application/vnd.oci.image.config.v1+json"
REVISION = "org.opencontainers.image.revision"


def facts(**changes):
    """The facts of a first run of v0.3.0 from main; each test changes what its case needs."""
    recorded = {
        "event": "push",
        "ref": "refs/tags/v0.3.0",
        "attempt": "1",
        "commit": COMMIT,
        "tags": ["v0.2.0", "v0.2.1", "v0.2.2", "v0.3.0"],
        "lines": {"main": True, "maintenance/0.3": None},
        "image": {"status": 404, "digest": None},
        "release": {"status": 404},
        "replace": "",
        "reason": "",
        "date": "2026-12-07",
        "run": RUN,
    }
    recorded.update(changes)
    return recorded


def by_hand(reason="The arm64 image missed its media tools", **changes):
    """A run started by hand on v0.3.0 to replace it, its image published from COMMIT."""
    changes.setdefault("image", {"status": 200, "digest": PUBLISHED, "revision": COMMIT})
    changes.setdefault("release", {"status": 200})
    return facts(event="workflow_dispatch", replace="replace", reason=reason, **changes)


def run_gate(args, env=None, cwd=None):
    """Runs the script with none of the calling job's own GitHub settings: it must not write to this
    job's outputs or read this job's ref."""
    environment = {
        k: v for k, v in os.environ.items()
        if not k.startswith(("GITHUB_", "RELEASE_", "GIT_")) and k not in ("GH_TOKEN", "GITHUB_TOKEN")
    }
    environment.update({"no_proxy": "127.0.0.1,localhost", "NO_PROXY": "127.0.0.1,localhost", "PYTHONIOENCODING": "utf-8"})
    environment.update(env or {})
    done = subprocess.run(
        [sys.executable, GATE] + list(args), env=environment, cwd=cwd,
        capture_output=True, text=True, encoding="utf-8", timeout=120,
    )
    return done.returncode, done.stdout + done.stderr


def outputs_of(path):
    with open(path, encoding="utf-8") as f:
        return dict(line.split("=", 1) for line in f.read().splitlines() if line)


def refusal(said):
    return [line for line in said.splitlines() if line.startswith("::error::")]


def scratch(test):
    folder = tempfile.mkdtemp()
    test.addCleanup(shutil.rmtree, folder, True)
    return folder


def closed_port():
    """A port on 127.0.0.1 where nothing listens."""
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class PlanTests(unittest.TestCase):
    """The decision of the release's first job, before any job may write to the registry."""

    def plan(self, version, recorded, env=None):
        work = scratch(self)
        path, output = os.path.join(work, "facts.json"), os.path.join(work, "output")
        with open(path, "w", encoding="utf-8") as f:
            json.dump(recorded, f)
        open(output, "w").close()
        code, said = run_gate(["plan", version, "--image", IMAGE],
                              dict({"RELEASE_FACTS": path, "GITHUB_OUTPUT": output}, **(env or {})))
        return code, said, outputs_of(output)

    def refused(self, version, recorded, *words, env=None):
        code, said, outputs = self.plan(version, recorded, env)
        self.assertEqual(code, 1, said)
        self.assertEqual(len(refusal(said)), 1, said)
        for word in words:
            self.assertIn(word, refusal(said)[0])
        self.assertEqual(outputs, {}, "a refused run decides no channel")
        return refusal(said)[0]

    def test_a_new_version_from_main_is_published_with_its_channels(self):
        code, said, outputs = self.plan("0.3.0", facts())
        self.assertEqual(code, 0, said)
        self.assertEqual(outputs, FIRST)

    def test_the_plan_names_the_attempt_it_was_made_in(self):
        code, said, outputs = self.plan("0.3.0", facts(attempt="3"))
        self.assertEqual(code, 0, said)
        self.assertEqual(outputs["attempt"], "3")
        for attempt in ("", "0", "two", None):
            self.refused("0.3.0", facts(attempt=attempt), "attempt")

    def test_a_maintenance_patch_from_its_line_keeps_the_newer_channels(self):
        code, said, outputs = self.plan("0.2.3", facts(
            ref="refs/tags/v0.2.3",
            tags=["v0.2.2", "v0.2.3", "v0.3.0"],
            lines={"main": False, "maintenance/0.2": True},
        ))
        self.assertEqual(code, 0, said)
        self.assertEqual(outputs, dict(FIRST, channel="", latest="false"))

    def test_a_tag_outside_main_and_its_maintenance_line_is_refused(self):
        self.refused("0.3.1", facts(
            ref="refs/tags/v0.3.1",
            tags=["v0.3.0", "v0.3.1"],
            lines={"main": False, "maintenance/0.3": None},
        ), "v0.3.1", COMMIT[:12], "neither main nor maintenance/0.3")

    def test_a_checkout_that_holds_neither_line_is_refused(self):
        # A shallow checkout has no origin/main: not knowing is no proof of being on it.
        self.refused("0.3.0", facts(lines={"main": None, "maintenance/0.3": None}), "neither main nor maintenance/0.3")
        self.refused("0.3.0", facts(lines={}), "neither main nor maintenance/0.3")

    def test_a_patch_tagged_on_another_line_is_refused(self):
        # v0.2.3 on maintenance/0.3, or on a branch of its own: on neither of the lines that may hold it.
        self.refused("0.2.3", facts(
            ref="refs/tags/v0.2.3",
            lines={"main": False, "maintenance/0.2": False},
        ), "neither main nor maintenance/0.2")

    def test_a_rerun_after_a_failure_before_any_push_goes_on(self):
        # A run that failed in its checks pushed nothing: running all its jobs again, or starting it by
        # hand without replace, plans again and publishes the version for the first time.
        for event in ("push", "workflow_dispatch"):
            code, said, outputs = self.plan("0.3.0", facts(event=event, attempt="2"))
            self.assertEqual(code, 0, said)
            self.assertEqual(outputs, dict(FIRST, attempt="2"))

    def test_a_rerun_of_a_published_version_is_refused(self):
        self.refused("0.3.0", facts(
            image={"status": 200, "digest": PUBLISHED},
            release={"status": 200},
        ), "0.3.0 is already published", PUBLISHED, "replace")

    def test_a_tag_pushed_again_on_another_commit_is_refused_the_same_way(self):
        published = {"image": {"status": 200, "digest": PUBLISHED}, "release": {"status": 200}}
        first = self.refused("0.3.0", facts(**published), "0.3.0 is already published")
        again = self.refused("0.3.0", facts(commit=OTHER, **published), "0.3.0 is already published")
        self.assertEqual(first, again)

    def test_a_release_without_its_image_counts_as_published(self):
        self.refused("0.3.0", facts(release={"status": 200}), "0.3.0 is already published")

    def test_an_image_without_its_release_is_finished_by_a_replacement(self):
        # The images were pushed and the release step failed. A job of that run may not run again with
        # its old plan, and a new run would push other images under the same version: a replacement
        # started by hand finishes it, and its notes say so.
        said = self.refused("0.3.0", facts(image={"status": 200, "digest": PUBLISHED}), "0.3.0 is already published",
                            "started by hand on v0.3.0 with replace and a reason finishes that publish")
        self.assertNotIn("failed jobs", said)

    def test_a_replace_by_hand_with_its_reason_publishes_again_and_notes_it(self):
        code, said, outputs = self.plan("0.3.0", by_hand())
        self.assertEqual(code, 0, said)
        self.assertEqual(
            {k: outputs[k] for k in ("line", "channel", "latest", "replace", "earlier", "attempt")},
            {"line": "true", "channel": "beta", "latest": "true", "replace": "true", "earlier": PUBLISHED,
             "attempt": "1"},
        )
        self.assertEqual(outputs["note"], (
            f"Published again on 2026-12-07 from commit {COMMIT[:12]} by [the release run]({RUN}): "
            f"` The arm64 image missed its media tools `. Earlier image: `{PUBLISHED}` from commit {COMMIT[:12]}."))

    def test_a_replacement_from_another_commit_is_refused(self):
        # The tag was moved to another commit after the publish: a replacement would publish other source
        # under the same version.
        self.refused("0.3.0", by_hand(image={"status": 200, "digest": PUBLISHED, "revision": OTHER}),
                     f"built from commit {OTHER[:12]}", COMMIT[:12])
        self.refused("0.3.0", by_hand(image={"status": 200, "digest": PUBLISHED, "revision": None,
                                             "revision_error": "the images of 0.3.0 name no single commit"}),
                     "Cannot tell which commit", "no single commit")
        self.refused("0.3.0", by_hand(image={"status": 200, "digest": PUBLISHED}), "Cannot tell which commit")

    def test_a_replacement_of_a_release_without_its_image_names_none(self):
        code, said, outputs = self.plan("0.3.0", by_hand(image={"status": 404, "digest": None}))
        self.assertEqual(code, 0, said)
        self.assertEqual((outputs["replace"], outputs["earlier"]), ("true", "none"))
        self.assertTrue(outputs["note"].endswith("Earlier image: none in the registry."), outputs["note"])

    def test_a_replacement_of_an_older_version_moves_its_own_tag_alone(self):
        code, said, outputs = self.plan("0.3.0", by_hand(tags=["v0.2.2", "v0.3.0", "v0.3.1"]))
        self.assertEqual(code, 0, said)
        self.assertEqual({k: outputs[k] for k in ("line", "channel", "latest", "replace")},
                         {"line": "false", "channel": "", "latest": "false", "replace": "true"})

    def test_a_replace_needs_its_reason(self):
        for reason in ("", "  \t\n  "):
            self.refused("0.3.0", by_hand(reason=reason), "reason")

    def test_replace_takes_the_word_replace_alone(self):
        for word in ("yes", "Replace", "replace it", "true"):
            self.refused("0.3.0", dict(by_hand(), replace=word), "replace")

    def test_replace_is_an_input_of_a_run_started_by_hand(self):
        self.refused("0.3.0", dict(by_hand(), event="push"), "started by hand")

    def test_a_run_on_anything_but_its_version_tag_is_refused(self):
        for ref in ("refs/heads/main", "refs/heads/maintenance/0.3", "refs/tags/v0.3.1"):
            self.refused("0.3.0", facts(event="workflow_dispatch", ref=ref), "v0.3.0", ref)

    def test_a_run_that_names_no_commit_is_refused(self):
        for commit in ("", None, "HEAD", COMMIT[:12], COMMIT + "\n"):
            self.refused("0.3.0", facts(commit=commit), "names no commit for v0.3.0")

    def test_an_unclear_answer_from_the_registry_or_github_refuses(self):
        self.refused("0.3.0", facts(image={"status": 503, "digest": None}), "Cannot tell", "503")
        self.refused("0.3.0", facts(image={"status": None, "error": "timed out"}), "Cannot tell", "timed out")
        self.refused("0.3.0", facts(release={"status": 500}), "Cannot tell", "500")
        for status in (301, 307, 401, 403, 429):
            self.refused("0.3.0", facts(release={"status": status}), "Cannot tell", str(status))
            self.refused("0.3.0", facts(image={"status": status, "digest": None}), "Cannot tell", str(status))
        self.refused("0.3.0", by_hand(image={"status": 401, "digest": None}), "Cannot tell")
        for digest in (None, "latest"):
            # The registry holds the tag and names no digest for it.
            self.refused("0.3.0", facts(image={"status": 200, "digest": digest}), "Cannot tell", "without a digest")
            self.refused("0.3.0", by_hand(image={"status": 200, "digest": digest, "revision": COMMIT}), "Cannot tell")

    def test_the_reason_reaches_the_notes_as_one_plain_line(self):
        code, said, outputs = self.plan("0.3.0", by_hand(reason="Broken build\n::warning::x\r\nlatest=true\x1b[31m\u202e"))
        self.assertEqual(code, 0, said)
        self.assertEqual(set(outputs), set(FIRST))
        self.assertEqual(outputs["latest"], "true")
        for bad in ("\n", "\r", "\x1b", "\u202e"):
            self.assertNotIn(bad, outputs["note"])
        self.assertIn("Broken build ::warning::x latest=true", outputs["note"])
        self.assertFalse([line for line in said.splitlines() if line.startswith(("::warning", "latest="))], said)

    def test_the_reason_is_a_code_span_in_the_notes(self):
        # A reason in Markdown would render in the release notes: a comment would hide every line after
        # it, a mention would notify someone, a link would point anywhere.
        for reason, span in (
            ("<!-- hides the rest @user [x](https://example.org)",
             "` <!-- hides the rest @user [x](https://example.org) `"),
            ("one ` and two `` backticks", "``` one ` and two `` backticks ```"),
            ("`starts and ends with one`", "`` `starts and ends with one` ``"),
        ):
            code, said, outputs = self.plan("0.3.0", by_hand(reason=reason))
            self.assertEqual(code, 0, said)
            self.assertIn(f": {span}. Earlier image:", outputs["note"])

    def test_the_date_and_the_run_enter_the_note_only_as_a_date_and_a_link(self):
        # Recorded facts may hold anything: a date or a run that is more than that stays out of the notes.
        code, said, outputs = self.plan("0.3.0", by_hand(date="2026-12-07 [x](https://example.org)",
                                                         run=RUN + ") [y](https://example.org"))
        self.assertEqual(code, 0, said)
        self.assertTrue(outputs["note"].startswith(f"Published again on an unknown date from commit {COMMIT[:12]}: `"),
                        outputs["note"])
        self.assertNotIn("example.org", outputs["note"])

    def test_text_from_the_inputs_is_printed_with_workflow_commands_stopped(self):
        # The runner reads the old form ##[command] anywhere in a line it prints.
        reason = "##[set-env name=A;]b ##[add-mask]" + PUBLISHED
        code, said, outputs = self.plan("0.3.0", by_hand(reason=reason))
        self.assertEqual(code, 0, said)
        stopped = None
        for line in said.splitlines():
            start = re.fullmatch(r"::stop-commands::([0-9a-f]{32})", line)
            if start:
                self.assertIsNone(stopped, said)
                stopped = start.group(1)
            elif stopped and line == f"::{stopped}::":
                stopped = None
            elif "##[" in line:
                self.assertIsNotNone(stopped, f"printed with workflow commands on: {line}")
        self.assertIsNone(stopped, "workflow commands stay stopped after the plan")
        self.assertIn("##[", said)

    def test_recorded_facts_are_refused_in_a_workflow_run(self):
        self.refused("0.3.0", facts(), "RELEASE_FACTS", env={"GITHUB_ACTIONS": "true"})

    def test_a_release_candidate_is_published_once_and_moves_no_channel(self):
        candidate = {"ref": "refs/tags/v0.3.0-rc.1", "tags": ["v0.2.2", "v0.3.0-rc.1"]}
        code, said, outputs = self.plan("0.3.0-rc.1", facts(**candidate))
        self.assertEqual(code, 0, said)
        self.assertEqual(outputs, NO_CHANNEL)
        self.refused("0.3.0-rc.1", facts(image={"status": 200, "digest": PUBLISHED}, **candidate),
                     "0.3.0-rc.1 is already published")

    def test_replace_of_a_version_not_published_is_its_first_publish(self):
        code, said, outputs = self.plan("0.3.0", by_hand(image={"status": 404, "digest": None},
                                                         release={"status": 404}))
        self.assertEqual(code, 0, said)
        self.assertEqual((outputs["replace"], outputs["note"], outputs["earlier"]), ("false", "", ""))
        self.assertIn("nothing to replace", said)


def digest_of(body):
    return "sha256:" + hashlib.sha256(body).hexdigest()


def index(*children, attestations=()):
    entries = [{"mediaType": MANIFEST, "digest": d, "size": 100, "platform": {"os": "linux", "architecture": "amd64"}}
               for d in children]
    entries += [{"mediaType": MANIFEST, "digest": d, "size": 100, "platform": {"os": "unknown", "architecture": "unknown"},
                 "annotations": {"vnd.docker.reference.type": "attestation-manifest"}} for d in attestations]
    return json.dumps({"schemaVersion": 2, "mediaType": INDEX, "manifests": entries}).encode()


def manifest(name, config=None):
    document = {"schemaVersion": 2, "mediaType": MANIFEST, "annotations": {"name": name}}
    if config:
        document["config"] = {"mediaType": CONFIG, "digest": config, "size": 10}
    return json.dumps(document).encode()


class Answer(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_HEAD(self):
        self.server.answer(self, False)

    def do_GET(self):
        self.server.answer(self, True)

    def do_POST(self):
        self.server.answer(self, True)

    def do_PATCH(self):
        self.server.answer(self, True)

    def send(self, status, headers, body, with_body=True):
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
            headers = dict(headers, **{"Content-Type": "application/json"})
        self.send_response(status)
        for key, value in headers.items():
            self.send_header(key, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if with_body:
            self.wfile.write(body)

    def payload(self):
        length = int(self.headers.get("Content-Length") or 0)
        return json.loads(self.rfile.read(length).decode("utf-8")) if length else None


class Server(http.server.ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), Answer)
        self.seen = []
        threading.Thread(target=self.serve_forever, daemon=True).start()

    @property
    def url(self):
        return "http://127.0.0.1:%d" % self.server_address[1]

    def close(self):
        self.shutdown()
        self.server_close()


class Elsewhere(Server):
    """Another host: a registry's storage for blobs, or a token service, that records who calls it."""

    def __init__(self):
        super().__init__()
        self.blobs = {}

    def answer(self, handler, with_body):
        path = handler.path.partition("?")[0]
        self.seen.append((handler.command, path, handler.headers.get("Authorization")))
        if path == "/token":
            return handler.send(200, {}, {"token": "pull-token"}, with_body)
        if path.startswith("/blobs/") and path[len("/blobs/"):] in self.blobs:
            return handler.send(200, {}, self.blobs[path[len("/blobs/"):]], with_body)
        handler.send(404, {}, b"", with_body)

    def authorizations(self):
        return [auth for _, _, auth in self.seen if auth]


class Registry(Server):
    """A container registry with a bearer challenge, and GitHub's API for owner/singularr, on 127.0.0.1."""

    def __init__(self):
        super().__init__()
        self.manifests = {}
        self.blobs = {}
        self.storage = None            # an Elsewhere that serves the blobs, through a redirect
        self.blob_location = None      # every blob answered with a redirect to this address
        self.altered = {}              # reference: other bytes, sent under the digest of the manifest stored
        self.realm = None              # the token service the challenge names; this server's by default
        self.token_status = 200
        self.token_refused = False     # a token is issued, then refused
        self.redirect = None           # every manifest answered with a redirect to this address
        self.releases = {}             # tag: (status, release)
        self.release_status = None     # every read of a release answered with this status
        self.tags = {}                 # tag: (type, sha) of git/ref/tags/<tag>
        self.tag_objects = {}          # sha: commit of an annotated tag
        self.writes = []
        self.write_status = {"POST": 201, "PATCH": 200}

    def put(self, body, *tags, media=INDEX, status=200):
        """Stores a manifest under its digest and the given tags; returns its digest."""
        for reference in (digest_of(body),) + tags:
            self.manifests[reference] = (status, media, body)
        return digest_of(body)

    def image(self, revision, arch):
        """One architecture's image whose config names the revision; returns its manifest's digest."""
        config = json.dumps({"architecture": arch, "os": "linux", "config": {"Labels": {REVISION: revision}}}).encode()
        self.blobs[digest_of(config)] = config
        return self.put(manifest(arch, digest_of(config)), media=MANIFEST)

    def published(self, revision, *tags):
        """A release index as promote makes it: two images, each with its provenance."""
        images = [self.image(revision, arch) for arch in ("amd64", "arm64")]
        provenance = [digest_of(manifest(f"provenance {arch}")) for arch in ("amd64", "arm64")]
        return self.put(index(*images, attestations=provenance), *tags)

    def answer(self, handler, with_body):
        path = handler.path.partition("?")[0]
        auth = handler.headers.get("Authorization", "")
        self.seen.append((handler.command, path, auth))
        if path == "/token":
            expected = "Basic " + base64.b64encode(("actor:" + TOKEN).encode()).decode()
            if self.token_status != 200 or auth != expected:
                return handler.send(self.token_status if self.token_status != 200 else 401, {}, b"{}", with_body)
            return handler.send(200, {}, {"token": "pull-token"}, with_body)
        if path.startswith("/v2/owner/singularr/"):
            return self.registry(handler, path[len("/v2/owner/singularr/"):], auth, with_body)
        if path.startswith("/repos/owner/singularr/"):
            if auth != "Bearer " + TOKEN:
                return handler.send(401, {}, {"message": "Requires authentication"}, with_body)
            return self.api(handler, path[len("/repos/owner/singularr/"):], with_body)
        handler.send(404, {}, b"", with_body)

    def registry(self, handler, rest, auth, with_body):
        kind, _, reference = rest.partition("/")
        if self.redirect and kind == "manifests":
            return handler.send(307, {"Location": self.redirect + "/v2/owner/singularr/" + rest}, b"", with_body)
        if auth != "Bearer pull-token" or self.token_refused:
            challenge = 'Bearer realm="%s",service="registry.test",scope="repository:owner/singularr:pull"'
            return handler.send(401, {"WWW-Authenticate": challenge % (self.realm or self.url + "/token")}, b"", with_body)
        if kind == "manifests":
            status, media, body = self.manifests.get(reference, (404, "application/json", b'{"errors": []}'))
            headers = {"Content-Type": media}
            if status == 200:
                headers["Docker-Content-Digest"] = digest_of(body)
            return handler.send(status, headers, self.altered.get(reference, body), with_body)
        if kind == "blobs" and reference in self.blobs:
            if self.blob_location:
                return handler.send(307, {"Location": self.blob_location}, b"", with_body)
            if self.storage:
                self.storage.blobs[reference] = self.blobs[reference]
                return handler.send(307, {"Location": f"{self.storage.url}/blobs/{reference}?sig=signed"}, b"", with_body)
            return handler.send(200, {"Content-Type": "application/octet-stream"}, self.blobs[reference], with_body)
        handler.send(404, {}, b'{"errors": []}', with_body)

    def api(self, handler, rest, with_body):
        if handler.command in ("POST", "PATCH"):
            self.writes.append((handler.command, rest, handler.payload()))
            status = self.write_status[handler.command]
            return handler.send(status, {}, {"id": 6} if status < 300 else {"message": "refused"}, with_body)
        if rest.startswith("releases/tags/"):
            status, release = self.releases.get(rest[len("releases/tags/"):], (404, {"message": "Not Found"}))
            if self.release_status:
                status, release = self.release_status, {"message": "answered by the test"}
            headers = {"Location": "http://127.0.0.1:9/elsewhere"} if 300 <= status < 400 else {}
            return handler.send(status, headers, release, with_body)
        if rest.startswith("git/ref/tags/"):
            tag = rest[len("git/ref/tags/"):]
            if tag not in self.tags:
                return handler.send(404, {}, {"message": "Not Found"}, with_body)
            kind, sha = self.tags[tag]
            return handler.send(200, {}, {"ref": "refs/tags/" + tag, "object": {"type": kind, "sha": sha}}, with_body)
        if rest.startswith("git/tags/") and rest[len("git/tags/"):] in self.tag_objects:
            sha = rest[len("git/tags/"):]
            return handler.send(200, {}, {"sha": sha, "object": {"type": "commit", "sha": self.tag_objects[sha]}}, with_body)
        handler.send(404, {}, {"message": "Not Found"}, with_body)


def served(test, kind=Registry):
    server = kind()
    test.addCleanup(server.close)
    return server


class BeforePushTests(unittest.TestCase):
    """The check each publishing job of docker.yml makes right before it pushes: the version's tag is as
    the plan of this attempt saw it."""

    def setUp(self):
        self.registry = served(self)

    def before_push(self, *more, attempt="1", plan="1", registry=None):
        return run_gate(["before-push", "0.3.0", "--image", IMAGE, "--registry", registry or self.registry.url,
                         "--attempt", plan] + list(more),
                        {"GITHUB_ACTOR": "actor", "GH_TOKEN": TOKEN, "GITHUB_RUN_ATTEMPT": attempt})

    def test_the_build_goes_on_while_the_version_tag_is_free(self):
        code, said = self.before_push("--replace", "false", "--earlier", "none")
        self.assertEqual(code, 0, said)
        self.assertIn("not published yet", said)
        self.assertIn(("HEAD", "/v2/owner/singularr/manifests/0.3.0", "Bearer pull-token"), self.registry.seen)

    def test_the_build_stops_when_the_version_is_already_published(self):
        published = self.registry.put(index(digest_of(manifest("old amd64"))), "0.3.0")
        code, said = self.before_push("--replace", "false", "--earlier", "none")
        self.assertEqual(code, 1, said)
        self.assertIn("0.3.0 is already published", refusal(said)[0])
        self.assertIn(published, refusal(said)[0])

    def test_a_job_run_again_with_the_plan_of_an_earlier_attempt_stops(self):
        # Re-run failed jobs runs the failed jobs and those after them, with the outputs the plan gave
        # in the first attempt: the channels of then, the replacement of then.
        for replace, earlier in (("false", "none"), ("true", PUBLISHED)):
            code, said = self.before_push("--replace", replace, "--earlier", earlier, attempt="2", plan="1")
            self.assertEqual(code, 1, said)
            self.assertIn("Re-run all jobs", refusal(said)[0])
            self.assertIn("attempt 2", refusal(said)[0])
        code, said = self.before_push("--replace", "false", "--earlier", "none", attempt="2", plan="")
        self.assertEqual(code, 1, said)
        self.assertEqual(self.registry.seen, [], "a stale plan stops before it asks anything")

    def test_a_replacement_goes_on_over_the_image_its_plan_saw(self):
        earlier = self.registry.put(index(digest_of(manifest("old amd64"))), "0.3.0")
        code, said = self.before_push("--replace", "true", "--earlier", earlier)
        self.assertEqual(code, 0, said)
        self.assertIn("the image this run replaces", said)
        del self.registry.manifests["0.3.0"]
        code, said = self.before_push("--replace", "true", "--earlier", "none")
        self.assertEqual(code, 0, said)

    def test_a_replacement_stops_when_the_tag_changed_after_its_plan(self):
        # Another replacement ran in between: this one's note would name an image it never replaced.
        earlier = digest_of(index(digest_of(manifest("first amd64"))))
        newer = self.registry.put(index(digest_of(manifest("second amd64"))), "0.3.0")
        for seen_by_plan in (earlier, "none"):
            code, said = self.before_push("--replace", "true", "--earlier", seen_by_plan)
            self.assertEqual(code, 1, said)
            self.assertIn("changed after this run's plan", refusal(said)[0])
            self.assertIn(newer, refusal(said)[0])
            self.assertIn("Re-run all jobs", refusal(said)[0])
        del self.registry.manifests["0.3.0"]
        code, said = self.before_push("--replace", "true", "--earlier", earlier)
        self.assertEqual(code, 1, said)
        self.registry.seen.clear()
        for missing in ("", "latest"):
            code, said = self.before_push("--replace", "true", "--earlier", missing)
            self.assertEqual(code, 1, said)
            self.assertIn("--earlier is", refusal(said)[0])
        self.assertEqual(self.registry.seen, [], "a replacement without the image its plan saw asks nothing")

    def test_an_unclear_registry_answer_stops_the_push(self):
        self.registry.manifests["0.3.0"] = (503, "application/json", b"{}")
        code, said = self.before_push("--replace", "false", "--earlier", "none")
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell", refusal(said)[0])
        self.registry.manifests.clear()
        self.registry.token_status = 403
        code, said = self.before_push("--replace", "false", "--earlier", "none")
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell", refusal(said)[0])

    def test_a_token_the_registry_refuses_stops_the_push(self):
        self.registry.token_refused = True
        code, said = self.before_push("--replace", "false", "--earlier", "none")
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell", refusal(said)[0])
        self.assertIn("401", refusal(said)[0])

    def test_no_answer_stops_the_push(self):
        code, said = self.before_push("--replace", "false", "--earlier", "none",
                                      registry="http://127.0.0.1:%d" % closed_port())
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell", refusal(said)[0])
        self.assertIn("no answer", refusal(said)[0])

    def test_a_redirect_stops_the_push_and_carries_no_token(self):
        elsewhere = served(self, Elsewhere)
        self.registry.redirect = elsewhere.url
        code, said = self.before_push("--replace", "false", "--earlier", "none")
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell", refusal(said)[0])
        self.assertIn("307", refusal(said)[0])
        self.assertEqual(elsewhere.seen, [])

    def test_a_token_service_on_another_host_gets_no_credentials(self):
        elsewhere = served(self, Elsewhere)
        self.registry.realm = elsewhere.url + "/token"
        code, said = self.before_push("--replace", "false", "--earlier", "none")
        self.assertEqual(code, 0, said)
        self.assertIn(("GET", "/token", None), elsewhere.seen)
        self.assertEqual(elsewhere.authorizations(), [])


class ReadBackTests(unittest.TestCase):
    """The check promote makes after it tagged the images and before it signs them: the tag holds
    exactly this run's images, and their digest is the one signed."""

    def setUp(self):
        self.registry = served(self)
        self.work = scratch(self)

    def read_back(self, *values):
        folder = os.path.join(self.work, "digests")
        shutil.rmtree(folder, True)
        os.makedirs(folder)
        for arch, value in zip(("amd64", "arm64"), values):
            with open(os.path.join(folder, arch), "w", encoding="utf-8") as f:
                f.write(value + "\n")
        output = os.path.join(self.work, "output")
        open(output, "w").close()
        code, said = run_gate(["read-back", "0.3.0", "--image", IMAGE, "--registry", self.registry.url,
                               "--digests", folder],
                              {"GITHUB_ACTOR": "actor", "GH_TOKEN": TOKEN, "GITHUB_OUTPUT": output})
        return code, said, outputs_of(output)

    def this_run(self):
        """The two images this run built and pushed by digest, each with its provenance."""
        amd64 = self.registry.put(index(digest_of(manifest("amd64")), digest_of(manifest("amd64 provenance"))))
        arm64 = self.registry.put(index(digest_of(manifest("arm64")), digest_of(manifest("arm64 provenance"))))
        return amd64, arm64

    def tagged(self, *names):
        return self.registry.put(index(*(digest_of(manifest(name)) for name in names)), "0.3.0")

    def test_the_tag_holds_this_runs_images(self):
        amd64, arm64 = self.this_run()
        release = self.tagged("amd64", "amd64 provenance", "arm64", "arm64 provenance")
        code, said, outputs = self.read_back(amd64, arm64)
        self.assertEqual(code, 0, said)
        self.assertEqual(outputs, {"digest": release})

    def test_the_tag_holds_this_runs_single_manifests(self):
        amd64 = self.registry.put(manifest("amd64"), media=MANIFEST)
        arm64 = self.registry.put(manifest("arm64"), media=MANIFEST)
        release = self.registry.put(index(amd64, arm64), "0.3.0")
        code, said, outputs = self.read_back(amd64, arm64)
        self.assertEqual((code, outputs), (0, {"digest": release}), said)

    def test_other_images_under_the_tag_are_not_signed(self):
        amd64, arm64 = self.this_run()
        for names in (("other amd64", "other arm64"),
                      ("amd64", "amd64 provenance"),
                      ("amd64", "amd64 provenance", "arm64", "arm64 provenance", "another")):
            # Another writer's images, part of this run's, or this run's and more.
            self.tagged(*names)
            code, said, outputs = self.read_back(amd64, arm64)
            self.assertEqual(code, 1, said)
            self.assertIn("other images than this run's", refusal(said)[0])
            self.assertEqual(outputs, {})

    def test_a_tag_that_is_gone_or_unclear_is_not_signed(self):
        amd64, arm64 = self.this_run()
        code, said, _ = self.read_back(amd64, arm64)
        self.assertEqual(code, 1, said)
        self.assertIn("missing", refusal(said)[0])
        self.registry.manifests["0.3.0"] = (503, "application/json", b"{}")
        code, said, _ = self.read_back(amd64, arm64)
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell", refusal(said)[0])

    def test_a_source_the_registry_does_not_hold_is_not_signed(self):
        amd64, _ = self.this_run()
        self.tagged("amd64", "amd64 provenance")
        code, said, _ = self.read_back(amd64, "sha256:" + "cd" * 32)
        self.assertEqual(code, 1, said)
        self.registry.seen.clear()
        for value in ("not a digest", "../../../other/repository/manifests/latest"):
            code, said, _ = self.read_back(amd64, value)
            self.assertEqual(code, 1, said)
            self.assertIn("holds no digest", refusal(said)[0])
        self.assertNotIn("other", " ".join(path for _, path, _ in self.registry.seen))
        code, said, _ = self.read_back()
        self.assertEqual(code, 1, said)
        self.assertIn("holds none of this run's digests", refusal(said)[0])


class PublishTests(unittest.TestCase):
    """The release job: it makes the GitHub release, or adds a replacement's note once, with the plan of
    its own attempt only."""

    NOTE = (f"Published again on 2026-12-07 from commit {COMMIT[:12]} by [the release run]({RUN}): "
            f"` A broken image `. Earlier image: `{PUBLISHED}` from commit {COMMIT[:12]}.")

    def setUp(self):
        self.api = served(self)
        self.api.tags["v0.3.0"] = ("commit", COMMIT)
        self.notes = os.path.join(scratch(self), "notes.md")
        with open(self.notes, "w", encoding="utf-8") as f:
            f.write("- The changelog's section.\n\nImage: `ghcr.io/owner/singularr:0.3.0`.\n")

    def publish(self, *more, version="0.3.0", attempt="1", plan="1", latest="true"):
        return run_gate(["publish", version, "--attempt", plan, "--notes-file", self.notes, "--latest", latest] + list(more),
                        {"GITHUB_REPOSITORY": "owner/singularr", "GITHUB_API_URL": self.api.url, "GH_TOKEN": TOKEN,
                         "GITHUB_RUN_ATTEMPT": attempt, "GITHUB_SHA": COMMIT})

    def created(self):
        self.assertEqual([(method, path) for method, path, _ in self.api.writes], [("POST", "releases")])
        return self.api.writes[0][2]

    def test_a_first_publish_creates_the_release(self):
        code, said = self.publish("--replace", "false")
        self.assertEqual(code, 0, said)
        self.assertEqual(self.created(), {
            "tag_name": "v0.3.0", "name": "Singularr 0.3.0", "draft": False, "prerelease": False, "make_latest": "true",
            "body": "- The changelog's section.\n\nImage: `ghcr.io/owner/singularr:0.3.0`.\n",
        })

    def test_a_candidate_is_a_prerelease_and_never_the_latest(self):
        self.api.tags["v0.3.0-rc.1"] = ("commit", COMMIT)
        code, said = self.publish("--replace", "false", version="0.3.0-rc.1")
        self.assertEqual(code, 0, said)
        release = self.created()
        self.assertEqual((release["prerelease"], release["make_latest"]), (True, "false"))

    def test_an_older_line_is_not_made_the_latest(self):
        code, said = self.publish("--replace", "false", latest="false")
        self.assertEqual(code, 0, said)
        self.assertEqual(self.created()["make_latest"], "false")

    def test_a_replacement_adds_its_note_to_the_notes_as_published(self):
        published = "- The changelog's section.\n\nPublished again on 2026-12-01 from commit 0123456789ab: ` x `."
        self.api.releases["v0.3.0"] = (200, {"id": 5, "body": published})
        code, said = self.publish("--replace", "true", "--note=" + self.NOTE)
        self.assertEqual(code, 0, said)
        self.assertEqual(self.api.writes, [("PATCH", "releases/5", {"body": published + "\n\n" + self.NOTE + "\n"})])

    def test_a_replacement_adds_its_note_once(self):
        self.api.releases["v0.3.0"] = (200, {"id": 5, "body": "Notes.\n\n" + self.NOTE + "\n"})
        code, said = self.publish("--replace", "true", "--note=" + self.NOTE)
        self.assertEqual(code, 0, said)
        self.assertEqual(self.api.writes, [])

    def test_a_replacement_of_a_version_without_its_release_creates_it_with_the_note(self):
        code, said = self.publish("--replace", "true", "--note=" + self.NOTE)
        self.assertEqual(code, 0, said)
        self.assertTrue(self.created()["body"].endswith("\n\n" + self.NOTE + "\n"))

    def test_a_replacement_without_its_note_is_refused(self):
        code, said = self.publish("--replace", "true")
        self.assertEqual(code, 1, said)
        self.assertEqual(self.api.writes, [])

    def test_a_release_github_describes_without_its_number_or_notes_is_left_alone(self):
        for release in ({"body": "Notes."}, {"id": "5", "body": "Notes."}, {"id": 5, "body": ["Notes."]}):
            self.api.releases["v0.3.0"] = (200, release)
            code, said = self.publish("--replace", "true", "--note=" + self.NOTE)
            self.assertEqual(code, 1, said)
            self.assertIn("Cannot read the release v0.3.0", refusal(said)[0])
        self.assertEqual(self.api.writes, [])

    def test_a_release_made_after_the_plan_is_left_alone(self):
        self.api.releases["v0.3.0"] = (200, {"id": 5, "body": "Someone else's notes."})
        code, said = self.publish("--replace", "false")
        self.assertEqual(code, 1, said)
        self.assertIn("published once", refusal(said)[0])
        self.assertEqual(self.api.writes, [])

    def test_a_publish_with_the_plan_of_an_earlier_attempt_stops(self):
        code, said = self.publish("--replace", "true", "--note=" + self.NOTE, attempt="2", plan="1")
        self.assertEqual(code, 1, said)
        self.assertIn("Re-run all jobs", refusal(said)[0])
        self.assertEqual(self.api.seen, [])

    def test_an_unclear_answer_from_github_publishes_nothing(self):
        # Any answer but the release or its absence: the job fails, and its message says what finishes it.
        for status in (500, 403, 429, 307, 401):
            self.api.release_status = status
            code, said = self.publish("--replace", "false")
            self.assertEqual(code, 1, said)
            self.assertIn(str(status), refusal(said)[0])
            self.assertIn("with replace and a reason finishes this publish", refusal(said)[0])
        self.assertEqual(self.api.writes, [])

    def test_a_write_github_refuses_fails_the_job(self):
        self.api.write_status["POST"] = 422
        code, said = self.publish("--replace", "false")
        self.assertEqual(code, 1, said)
        self.assertIn("422", refusal(said)[0])
        self.api.releases["v0.3.0"] = (200, {"id": 5, "body": "Notes."})
        self.api.write_status["PATCH"] = 500
        code, said = self.publish("--replace", "true", "--note=" + self.NOTE)
        self.assertEqual(code, 1, said)
        self.assertIn("500", refusal(said)[0])

    def test_the_tag_names_the_commit_this_run_built(self):
        self.api.tags["v0.3.0"] = ("commit", OTHER)
        code, said = self.publish("--replace", "false")
        self.assertEqual(code, 1, said)
        self.assertIn(OTHER[:12], refusal(said)[0])
        del self.api.tags["v0.3.0"]
        code, said = self.publish("--replace", "false")
        self.assertEqual(code, 1, said)
        self.assertIn("no tag v0.3.0", refusal(said)[0])
        self.assertEqual(self.api.writes, [])
        # An annotated tag names a tag object, which names the commit.
        self.api.tags["v0.3.0"] = ("tag", OTHER)
        self.api.tag_objects[OTHER] = COMMIT
        code, said = self.publish("--replace", "false")
        self.assertEqual(code, 0, said)


class GatheredFactsTests(unittest.TestCase):
    """The plan as a release run starts it: it asks git, the registry and GitHub's API."""

    def setUp(self):
        self.assertIsNotNone(shutil.which("git"), "these tests need git")
        self.registry = served(self)
        self.repo = scratch(self)
        home = scratch(self)
        self.env = {
            "HOME": home, "XDG_CONFIG_HOME": home, "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "Release test", "GIT_AUTHOR_EMAIL": "release@example.org",
            "GIT_COMMITTER_NAME": "Release test", "GIT_COMMITTER_EMAIL": "release@example.org",
        }
        # main: one, two. maintenance/0.2 from one: patch. A branch of its own from two: side.
        self.git("init", "-q")
        self.git("symbolic-ref", "HEAD", "refs/heads/main")
        one = self.commit("one")
        two = self.commit("two")
        self.git("checkout", "-q", "-b", "maintenance", one)
        patch = self.commit("patch")
        self.git("checkout", "-q", "-b", "side", two)
        side = self.commit("side")
        # A release run's checkout holds the remote's branches under refs/remotes/origin.
        self.git("update-ref", "refs/remotes/origin/main", two)
        self.git("update-ref", "refs/remotes/origin/maintenance/0.2", patch)
        self.git("update-ref", "refs/remotes/origin/side", side)
        self.git("tag", "v0.2.2", one)
        self.git("tag", "-a", "-m", "0.3.0", "v0.3.0", two)
        self.git("tag", "v0.2.3", patch)
        self.git("tag", "-a", "-m", "0.4.0", "v0.4.0", side)
        self.git("tag", "ffmpeg-8", side)

    def git(self, *args):
        environment = dict(os.environ)
        environment.update(self.env)
        done = subprocess.run(["git", "-C", self.repo] + list(args), env=environment,
                              capture_output=True, text=True, check=True)
        return done.stdout.strip()

    def commit(self, message):
        self.git("commit", "-q", "--allow-empty", "-m", message)
        return self.git("rev-parse", "HEAD")

    def plan(self, tag, recorded=None, registry=None, **more):
        if recorded is None:
            self.git("checkout", "-q", "--detach", tag)
        output = os.path.join(scratch(self), "output")
        open(output, "w").close()
        env = dict(self.env, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/tags/" + tag, GITHUB_RUN_ATTEMPT="1",
                   GITHUB_REPOSITORY="owner/singularr", GITHUB_API_URL=self.registry.url,
                   GITHUB_SERVER_URL="https://github.com", GITHUB_RUN_ID="7",
                   GITHUB_ACTOR="actor", GH_TOKEN=TOKEN, GITHUB_OUTPUT=output)
        env.update(more)
        if recorded is not None:
            env["RELEASE_FACTS"] = recorded
        code, said = run_gate(["plan", tag[1:], "--image", IMAGE, "--registry", registry or self.registry.url],
                              env, self.repo)
        return code, said, outputs_of(output)

    def printed(self, said):
        found = [line[len("facts "):] for line in said.splitlines() if line.startswith("facts ")]
        self.assertEqual(len(found), 1, said)
        return json.loads(found[0])

    def test_the_plan_asks_git_the_registry_and_github(self):
        code, said, outputs = self.plan("v0.3.0")
        self.assertEqual(code, 0, said)
        # v0.4.0 is on neither line, so it never counts for the channels.
        self.assertEqual(outputs, FIRST)
        self.assertIn(("HEAD", "/v2/owner/singularr/manifests/0.3.0", "Bearer pull-token"), self.registry.seen)
        self.assertIn(("GET", "/repos/owner/singularr/releases/tags/v0.3.0", "Bearer " + TOKEN), self.registry.seen)

        code, said, outputs = self.plan("v0.2.3")
        self.assertEqual(code, 0, said)
        self.assertEqual(outputs, dict(FIRST, channel="", latest="false"))

        code, said, outputs = self.plan("v0.4.0")
        self.assertEqual(code, 1, said)
        self.assertIn("neither main nor maintenance/0.4", refusal(said)[0])
        self.assertEqual(outputs, {})

    def test_the_facts_a_plan_prints_decide_the_same_again(self):
        code, said, outputs = self.plan("v0.2.3", GITHUB_RUN_ATTEMPT="4")
        self.assertEqual(code, 0, said)
        recorded = self.printed(said)
        self.assertEqual(recorded["tags"], ["v0.2.2", "v0.2.3", "v0.3.0"])
        self.assertEqual(recorded["lines"], {"main": False, "maintenance/0.2": True})
        self.assertEqual(recorded["commit"], self.git("rev-parse", "v0.2.3^{commit}"))
        self.assertEqual((recorded["image"]["status"], recorded["release"]["status"]), (404, 404))
        self.assertEqual((recorded["attempt"], outputs["attempt"]), ("4", "4"))
        path = os.path.join(scratch(self), "facts.json")
        with open(path, "w", encoding="utf-8") as f:
            json.dump(recorded, f)
        self.registry.manifests["0.2.3"] = (503, "application/json", b"{}")  # asked again, it would refuse
        again = self.plan("v0.2.3", recorded=path)
        self.assertEqual((again[0], again[2]), (0, outputs), again[1])

    def test_the_plan_refuses_a_version_the_registry_or_github_holds(self):
        published = self.registry.put(index(digest_of(manifest("amd64"))), "0.3.0")
        code, said, outputs = self.plan("v0.3.0")
        self.assertEqual(code, 1, said)
        self.assertIn("0.3.0 is already published", refusal(said)[0])
        self.assertIn(published, refusal(said)[0])
        self.registry.manifests.clear()
        self.registry.releases["v0.3.0"] = (200, {"id": 5, "body": ""})
        code, said, outputs = self.plan("v0.3.0")
        self.assertEqual(code, 1, said)
        self.assertIn("0.3.0 is already published", refusal(said)[0])

    def test_github_refusing_to_answer_is_no_proof_of_no_release(self):
        for status in (403, 429):
            self.registry.release_status = status
            code, said, outputs = self.plan("v0.3.0")
            self.assertEqual(code, 1, said)
            self.assertIn("Cannot tell", refusal(said)[0])
            self.assertIn(str(status), refusal(said)[0])

    def test_a_registry_that_does_not_answer_refuses(self):
        code, said, outputs = self.plan("v0.3.0", registry="http://127.0.0.1:%d" % closed_port())
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell", refusal(said)[0])

    def test_a_replacement_reads_the_commit_of_the_published_images(self):
        # The registry sends each config from its storage, on another host: the run's token stays home.
        storage = served(self, Elsewhere)
        self.registry.storage = storage
        two = self.git("rev-parse", "v0.3.0^{commit}")
        published = self.registry.published(two, "0.3.0")
        self.registry.releases["v0.3.0"] = (200, {"id": 5, "body": ""})
        by_hand = {"GITHUB_EVENT_NAME": "workflow_dispatch", "RELEASE_REPLACE": "replace", "RELEASE_REASON": "A broken image"}
        code, said, outputs = self.plan("v0.3.0", **by_hand)
        self.assertEqual(code, 0, said)
        self.assertEqual((outputs["replace"], outputs["earlier"]), ("true", published))
        self.assertTrue(outputs["note"].endswith(f"Earlier image: `{published}` from commit {two[:12]}."), outputs["note"])
        self.assertEqual(self.printed(said)["image"]["revision"], two)
        self.assertEqual(len([path for _, path, _ in storage.seen if path.startswith("/blobs/")]), 2)
        self.assertEqual(storage.authorizations(), [])

        self.registry.published(self.git("rev-parse", "v0.2.2^{commit}"), "0.3.0")
        code, said, outputs = self.plan("v0.3.0", **by_hand)
        self.assertEqual(code, 1, said)
        self.assertIn("built from commit", refusal(said)[0])

        self.registry.storage = None
        self.registry.blobs.clear()
        code, said, outputs = self.plan("v0.3.0", **by_hand)
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell which commit", refusal(said)[0])

    BY_HAND = {"GITHUB_EVENT_NAME": "workflow_dispatch", "RELEASE_REPLACE": "replace", "RELEASE_REASON": "A broken image"}

    def test_bytes_that_do_not_match_their_digest_name_no_commit(self):
        # The images of 0.3.0 were built from v0.2.2's commit. Other bytes under their digests name the
        # tagged commit: from the registry or from its storage, they count for nothing.
        two = self.git("rev-parse", "v0.3.0^{commit}")
        published = self.registry.published(self.git("rev-parse", "v0.2.2^{commit}"), "0.3.0")
        self.registry.releases["v0.3.0"] = (200, {"id": 5, "body": ""})
        genuine = dict(self.registry.blobs)
        for config in genuine:
            self.registry.blobs[config] = json.dumps({"config": {"Labels": {REVISION: two}}, "of": config}).encode()
        for storage in (None, served(self, Elsewhere)):
            self.registry.storage = storage
            code, said, outputs = self.plan("v0.3.0", **self.BY_HAND)
            self.assertEqual(code, 1, said)
            self.assertIn("Cannot tell which commit", refusal(said)[0])
            self.assertIn("does not match its digest", refusal(said)[0])
            self.assertEqual(outputs, {})
        # The index itself, sent with other bytes under its digest: an index of an image built from two.
        self.registry.storage = None
        self.registry.blobs.update(genuine)
        self.registry.altered[published] = index(self.registry.image(two, "amd64"))
        code, said, outputs = self.plan("v0.3.0", **self.BY_HAND)
        self.assertEqual(code, 1, said)
        self.assertIn("Cannot tell which commit", refusal(said)[0])
        self.assertIn(f"manifest {published} does not match its digest", refusal(said)[0])

    def test_images_built_from_two_commits_name_no_single_commit(self):
        two = self.git("rev-parse", "v0.3.0^{commit}")
        one = self.git("rev-parse", "v0.2.2^{commit}")
        self.registry.releases["v0.3.0"] = (200, {"id": 5, "body": ""})
        for amd64, arm64 in ((two, one), (one, two)):
            self.registry.put(index(self.registry.image(amd64, "amd64"), self.registry.image(arm64, "arm64")), "0.3.0")
            code, said, outputs = self.plan("v0.3.0", **self.BY_HAND)
            self.assertEqual(code, 1, said)
            self.assertIn("Cannot tell which commit", refusal(said)[0])
            self.assertIn("no single commit", refusal(said)[0])

    def test_a_blob_sent_to_another_kind_of_address_is_not_read(self):
        # A redirect may lead to the registry's storage over https (or the registry's own scheme), and
        # nowhere else: no file on the runner, no other protocol.
        config = os.path.join(scratch(self), "config.json")
        with open(config, "wb") as f:
            f.write(json.dumps({"config": {"Labels": {REVISION: self.git("rev-parse", "v0.3.0^{commit}")}}}).encode())
        self.registry.published(self.git("rev-parse", "v0.3.0^{commit}"), "0.3.0")
        self.registry.releases["v0.3.0"] = (200, {"id": 5, "body": ""})
        for location in ("file:///" + config.replace(os.sep, "/").lstrip("/"), "ftp://127.0.0.1:%d/config" % closed_port()):
            self.registry.blob_location = location
            code, said, outputs = self.plan("v0.3.0", **self.BY_HAND)
            self.assertEqual(code, 1, said)
            self.assertIn("to an address it may not come from", refusal(said)[0])


if __name__ == "__main__":
    unittest.main()
