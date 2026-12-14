"""Decides whether a release run may publish, checks the registry around each push, and publishes the release.

  release_gate.py plan <version> [--image IMAGE] [--registry URL]
  release_gate.py before-push <version> --attempt N --replace true|false --earlier DIGEST|none
                              [--image IMAGE] [--registry URL]
  release_gate.py read-back <version> --digests DIR [--image IMAGE] [--registry URL]
  release_gate.py publish <version> --attempt N --notes-file FILE --latest true|false
                          --replace true|false [--note TEXT]

plan runs in the release's first job, which has read access only. A version is published from a commit
of main, or of maintenance/X.Y for vX.Y.Z, and only once. The plan refuses (exit 1, one line that says
why) a run that is not on the version's tag, a tagged commit on neither line, and a version the
registry or GitHub already holds, unless the run was started by hand with the input replace set to the
word replace and a reason, on the commit the published image was built from. Otherwise it writes the
run's outputs: line, channel and latest (release_channels.py), replace, note (the line a replacement
adds to the release notes), earlier (the image a replacement replaces, or none) and attempt (the
attempt of the run the plan belongs to).

The plan prints the facts it decides on, on one line that starts with "facts ". RELEASE_FACTS names a
file of such facts: the plan then decides from them and asks nothing, which is how its tests and a
replay of a run use it. A workflow run (GITHUB_ACTIONS=true) always asks. The facts it asks:

  git       HEAD; the v* tags a release may come from (any on origin/main, vX.Y.* on
            origin/maintenance/X.Y), the only tags that count for the channels; whether HEAD is on
            origin/main and on origin/maintenance/X.Y (the checkout fetches every branch)
  registry  IMAGE:<version>: 200 is published, 404 is not, any other answer refuses; for a
            replacement, the commit its images name (org.opencontainers.image.revision)
  GitHub    the release v<version> (GITHUB_API_URL), read the same way
  the run   GITHUB_EVENT_NAME, GITHUB_REF, GITHUB_RUN_ATTEMPT, and the inputs RELEASE_REPLACE and
            RELEASE_REASON

A partial re-run of a workflow runs only the jobs it names, and the others keep the outputs of their
first attempt. So every step after the plan works only with the plan of its own attempt (--attempt
against GITHUB_RUN_ATTEMPT). A plan of another attempt stops it with "Re-run all jobs", which plans
again.

before-push runs in each job of docker.yml that pushes, before its push: IMAGE:<version> must be as the
plan saw it, free for a first publish, or holding the image a replacement replaces (--earlier).
read-back runs after the tags are made and before the signing: the tag must hold exactly this run's
images (--digests, the folder of this run's verified digests), and it writes their digest. publish makes
the GitHub release, or adds a replacement's note to the notes of the release once.

Any answer but 200 or 404 refuses, a redirect among them. The one redirect followed is a blob's, to the
registry's storage: once, without credentials, and its answer counts only when its bytes have the
blob's digest. The run's token (GH_TOKEN or GITHUB_TOKEN, with GITHUB_ACTOR) goes to the registry's own
host and to GITHUB_API_URL only. Lines that hold text from the run's inputs are printed with workflow
commands stopped.
"""
import argparse
import base64
import contextlib
import datetime
import hashlib
import http.client
import json
import os
import re
import secrets
import subprocess
import sys
import unicodedata
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from release_channels import channels  # noqa: E402

VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[0-9A-Za-z.]+)?")
LINE = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")
COMMIT = re.compile(r"[0-9a-f]{40}(?:[0-9a-f]{24})?")
ATTEMPT = re.compile(r"[1-9][0-9]{0,5}")
INDEXES = (
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
)
ACCEPT = ", ".join(INDEXES + (
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.v2+json",
))
REVISION = "org.opencontainers.image.revision"
REDIRECTS = (301, 302, 303, 307, 308)
AGENT = "singularr-release-gate"
TIMEOUT = 30
RERUN = "Re-run all jobs, which plans again"


class Refused(Exception):
    """A run that must not publish, with the one line that says why."""


class Unclear(Exception):
    """No answer, or an answer that cannot be read."""


def one_line(text, limit=300):
    """Text as one plain line: control and format characters become spaces, a run of spaces one."""
    kept = "".join(" " if unicodedata.category(c).startswith("C") else c for c in str(text))
    kept = " ".join(kept.split())
    return kept if len(kept) <= limit else kept[:limit - 3].rstrip() + "..."


def code_span(text):
    """Text as a Markdown code span, fenced with one backtick more than its longest run of them:
    nothing in it renders, links, hides the lines after it or mentions anyone."""
    fence = "`" * (max((len(run) for run in re.findall(r"`+", text)), default=0) + 1)
    return f"{fence} {text} {fence}"


@contextlib.contextmanager
def commands_stopped():
    """Lines printed inside are plain text to the runner: no workflow command in them runs."""
    end = secrets.token_hex(16)
    print(f"::stop-commands::{end}")
    try:
        yield
    finally:
        print(f"::{end}::")


def field(data, *keys):
    """data[k1][k2]..., or None where a level is missing or no mapping."""
    for key in keys:
        if not isinstance(data, dict):
            return None
        data = data.get(key)
    return data


def digest_of(body):
    return "sha256:" + hashlib.sha256(body).hexdigest()


def minor_line(version):
    """The X.Y of a release version."""
    match = VERSION.fullmatch(version)
    if not match:
        raise Refused(f'"{one_line(version, 60)}" is no release version.')
    return f"{match.group(1)}.{match.group(2)}"


def token():
    return os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """A redirect comes back as the answer it is: the caller decides what it means."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPENER = urllib.request.build_opener(NoRedirect)


def ask(url, method, headers, data=None):
    """(status, headers, body) of one request, redirects included. Unclear when no answer comes."""
    request = urllib.request.Request(url, data=data, method=method, headers=dict(headers, **{"User-Agent": AGENT}))
    try:
        with OPENER.open(request, timeout=TIMEOUT) as answer:
            return answer.status, answer.headers, answer.read()
    except urllib.error.HTTPError as error:
        try:
            body = error.read()
        except (OSError, http.client.HTTPException):
            body = b""
        return error.code, error.headers, body
    except (urllib.error.URLError, OSError, http.client.HTTPException, ValueError) as error:
        reason = getattr(error, "reason", None) or error
        raise Unclear(f"no answer from {urllib.parse.urlsplit(url).netloc} ({one_line(reason, 120)})")


def is_index(document):
    return document.get("mediaType") in INDEXES or "manifests" in document


def is_attestation(entry):
    return (field(entry, "annotations", "vnd.docker.reference.type") == "attestation-manifest"
            or field(entry, "platform", "os") == "unknown")


def children_of(digest, document, reference):
    """The digests a manifest stands for: an index's manifests, else its own digest."""
    if not is_index(document):
        return {digest}
    found = [field(entry, "digest") for entry in document.get("manifests") or []]
    if not found or not all(isinstance(d, str) and DIGEST.fullmatch(d) for d in found):
        raise Unclear(f"the index {reference} names no manifests")
    return set(found)


class Registry:
    """A container registry's manifests and blobs (the distribution API), read with a pull token."""

    def __init__(self, base, repository):
        self.base = base.rstrip("/")
        self.repository = repository
        self.bearer = None

    def headers(self):
        headers = {"Accept": ACCEPT}
        if self.bearer:
            headers["Authorization"] = "Bearer " + self.bearer
        return headers

    def get(self, kind, reference, method="GET"):
        """(status, headers, body) of a manifest or a blob, signed in when the registry asks."""
        url = f"{self.base}/v2/{self.repository}/{kind}/{reference}"
        status, headers, body = ask(url, method, self.headers())
        if status == 401 and self.bearer is None:
            self.bearer = self.pull_token(headers.get("WWW-Authenticate", ""))
            status, headers, body = ask(url, method, self.headers())
        return status, headers, body

    def manifest(self, reference, document=False):
        """(status, digest, document) of a manifest by tag or digest. Any status is an answer; the
        digest and document come with a 200 only."""
        status, headers, body = self.get("manifests", reference, "GET" if document else "HEAD")
        if status != 200:
            return status, None, None
        digest = headers.get("Docker-Content-Digest", "")
        if not DIGEST.fullmatch(digest):
            raise Unclear(f"the registry gave no digest for {reference}")
        if not document:
            return status, digest, None
        if digest_of(body) != digest:
            raise Unclear(f"the registry's manifest {reference} does not match its digest")
        try:
            parsed = json.loads(body.decode("utf-8"))
        except ValueError:
            parsed = None
        if not isinstance(parsed, dict):
            raise Unclear(f"the registry's answer for {reference} is no manifest")
        return status, digest, parsed

    def document(self, reference):
        """(digest, document) of a manifest the registry holds; Unclear for any other answer."""
        status, digest, document = self.manifest(reference, document=True)
        if status != 200:
            raise Unclear(f"the registry answered {status} for {reference}")
        return digest, document

    def children(self, reference):
        digest, document = self.document(reference)
        return children_of(digest, document, reference)

    def blob(self, digest):
        """A blob's bytes, checked against its digest. A registry may send a blob from its storage: one
        redirect is followed, without credentials."""
        status, headers, body = self.get("blobs", digest)
        if status in REDIRECTS:
            target = urllib.parse.urljoin(f"{self.base}/v2/", headers.get("Location", ""))
            if urllib.parse.urlsplit(target).scheme not in ("https", urllib.parse.urlsplit(self.base).scheme):
                raise Unclear(f"the registry sent the blob {digest} to an address it may not come from")
            status, _, body = ask(target, "GET", {})
        if status != 200:
            raise Unclear(f"the registry answered {status} for the blob {digest}")
        if digest_of(body) != digest:
            raise Unclear(f"the blob {digest} does not match its digest")
        return body

    def revision(self, reference):
        """The commit the images at reference were built from: the label org.opencontainers.image.revision
        of each image's config. Unclear when an image names none, or the images differ."""
        _, document = self.document(reference)
        if is_index(document):
            entries = [entry for entry in document.get("manifests") or [] if not is_attestation(entry)]
            images = [field(entry, "digest") for entry in entries]
            if not images or not all(isinstance(d, str) and DIGEST.fullmatch(d) for d in images):
                raise Unclear(f"the index {reference} names no image")
            documents = [self.document(d)[1] for d in images]
        else:
            documents = [document]
        found = set()
        for image in documents:
            config = field(image, "config", "digest")
            if not isinstance(config, str) or not DIGEST.fullmatch(config):
                raise Unclear(f"an image of {reference} names no config")
            try:
                data = json.loads(self.blob(config).decode("utf-8"))
            except ValueError:
                data = None
            found.add(str(field(data, "config", "Labels", REVISION) or ""))
        if len(found) != 1 or not COMMIT.fullmatch(next(iter(found))):
            raise Unclear(f"the images of {reference} name no single commit ({REVISION})")
        return found.pop()

    def pull_token(self, challenge):
        """The token a Bearer challenge names. The run's credentials go only to the registry's host."""
        match = re.match(r"\s*Bearer\s+(.*)", challenge, re.I)
        if not match:
            raise Unclear("the registry asked for a sign-in it does not describe")
        params = dict(re.findall(r'(\w+)="([^"]*)"', match.group(1)))
        realm = params.get("realm", "")
        if urllib.parse.urlsplit(realm).scheme not in ("https", "http"):
            raise Unclear("the registry named no token service")
        query = {"service": params.get("service", ""), "scope": params.get("scope") or f"repository:{self.repository}:pull"}
        headers = {}
        if token() and urllib.parse.urlsplit(realm).netloc == urllib.parse.urlsplit(self.base).netloc:
            pair = f"{os.environ.get('GITHUB_ACTOR') or 'token'}:{token()}"
            headers["Authorization"] = "Basic " + base64.b64encode(pair.encode()).decode()
        url = realm + ("&" if "?" in realm else "?") + urllib.parse.urlencode({k: v for k, v in query.items() if v})
        status, _, body = ask(url, "GET", headers)
        if status != 200:
            raise Unclear(f"the registry's token service answered {status}")
        try:
            data = json.loads(body.decode("utf-8"))
        except ValueError:
            data = {}
        value = data.get("token") or data.get("access_token") if isinstance(data, dict) else None
        if not value:
            raise Unclear("the registry's token service gave no token")
        return value


def registry_for(image, base=None):
    host, _, repository = image.lower().partition("/")
    if not repository:
        raise Refused(f'"{one_line(image, 80)}" names no image in a registry.')
    return Registry(base or f"https://{host}", repository)


class GitHub:
    """GitHub's REST API for this repository (GITHUB_API_URL, GITHUB_REPOSITORY)."""

    def __init__(self):
        self.api = (os.environ.get("GITHUB_API_URL") or "https://api.github.com").rstrip("/")
        self.repository = os.environ.get("GITHUB_REPOSITORY", "")
        if not self.repository:
            raise Unclear("GITHUB_REPOSITORY is not set")

    def call(self, method, path, payload=None):
        """(status, document) of one call; document is None when the answer holds no JSON."""
        headers = {"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28"}
        if token():
            headers["Authorization"] = "Bearer " + token()
        data = None
        if payload is not None:
            data = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"
        status, _, body = ask(f"{self.api}/repos/{self.repository}/{path}", method, headers, data)
        try:
            document = json.loads(body.decode("utf-8")) if body else None
        except ValueError:
            document = None
        return status, document

    def release(self, tag):
        return self.call("GET", "releases/tags/" + urllib.parse.quote(tag, safe=""))

    def tag_commit(self, tag):
        """The commit the tag names on GitHub (an annotated tag's object followed), None when there is
        no such tag. Unclear for any other answer."""
        status, ref = self.call("GET", "git/ref/tags/" + urllib.parse.quote(tag, safe=""))
        if status == 404:
            return None
        target = field(ref, "object")
        for _ in range(4):
            if status != 200:
                raise Unclear(f"GitHub answered {status} for the tag {tag}")
            kind, sha = field(target, "type"), field(target, "sha")
            if not isinstance(sha, str) or not COMMIT.fullmatch(sha) or kind not in ("commit", "tag"):
                break
            if kind == "commit":
                return sha
            status, tagged = self.call("GET", "git/tags/" + sha)
            target = field(tagged, "object")
        raise Unclear(f"GitHub names no commit for the tag {tag}")


def git(*args, codes=(0,)):
    done = subprocess.run(["git"] + list(args), capture_output=True, text=True)
    if done.returncode not in codes:
        raise Unclear(f"git {args[0]} failed ({one_line(done.stderr, 160)})")
    return done


def on_line(commit, line):
    """Whether the commit is on origin/<line>: True, False, or None when that branch does not exist."""
    ref = f"refs/remotes/origin/{line}"
    if git("rev-parse", "--verify", "--quiet", ref + "^{commit}", codes=(0, 1)).returncode != 0:
        return None
    return git("merge-base", "--is-ancestor", commit, ref, codes=(0, 1)).returncode == 0


def release_tags():
    """The v* tags a release may come from: any on origin/main, vX.Y.* on origin/maintenance/X.Y."""
    found = set()
    refs = git("for-each-ref", "--format=%(refname)", "refs/remotes/origin/main",
               "refs/remotes/origin/maintenance").stdout.split()
    for ref in refs:
        if ref == "refs/remotes/origin/main":
            pattern = "v*"
        else:
            line = ref[len("refs/remotes/origin/maintenance/"):]
            if not LINE.fullmatch(line):
                continue
            pattern = f"v{line}.*"
        found.update(git("tag", "--list", pattern, "--merged", ref).stdout.split())
    return sorted(found)


def registry_fact(registry, version, replacing):
    try:
        status, digest, _ = registry.manifest(version)
    except Unclear as error:
        return {"status": None, "error": str(error)}
    fact = {"status": status, "digest": digest}
    if replacing and status == 200:
        try:
            fact["revision"] = registry.revision(digest)
        except Unclear as error:
            fact["revision"] = None
            fact["revision_error"] = str(error)
    return fact


def release_fact(version):
    try:
        status, _ = GitHub().release("v" + version)
    except Unclear as error:
        return {"status": None, "error": str(error)}
    return {"status": status}


def run_url():
    parts = [os.environ.get(k, "") for k in ("GITHUB_SERVER_URL", "GITHUB_REPOSITORY", "GITHUB_RUN_ID")]
    return "{}/{}/actions/runs/{}".format(*parts) if all(parts) else ""


def gather(version, registry):
    """The facts of this run, asked of git, the registry, GitHub and the run's environment."""
    line = minor_line(version)
    commit = git("rev-parse", "HEAD^{commit}").stdout.strip()
    replace = os.environ.get("RELEASE_REPLACE", "")
    return {
        "event": os.environ.get("GITHUB_EVENT_NAME", ""),
        "ref": os.environ.get("GITHUB_REF", ""),
        "attempt": os.environ.get("GITHUB_RUN_ATTEMPT", ""),
        "commit": commit,
        "tags": release_tags(),
        "lines": {"main": on_line(commit, "main"), f"maintenance/{line}": on_line(commit, f"maintenance/{line}")},
        "image": registry_fact(registry, version, bool(replace)),
        "release": release_fact(version),
        "replace": replace,
        "reason": os.environ.get("RELEASE_REASON", ""),
        "date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d"),
        "run": run_url(),
    }


def unclear(version, who, fact, what):
    if fact.get("status"):
        said = f"{who} answered {fact['status']} for {what}"
    else:
        said = f"no answer for {what} ({one_line(fact.get('error') or 'none', 160)})"
    return Refused(f"Cannot tell whether {version} is published: {said}. Nothing was pushed.")


def decide(version, facts, image="the image"):
    """The run's outputs from its facts, or Refused with the one line that says why. Asks nothing."""
    line = minor_line(version)
    tag = "v" + version
    ref = str(facts.get("ref") or "")
    if ref != "refs/tags/" + tag:
        raise Refused(f"A release of {version} runs on its tag {tag}; this run is on {one_line(ref, 80) or 'no ref'}.")
    attempt = str(facts.get("attempt") or "")
    if not ATTEMPT.fullmatch(attempt):
        raise Refused("The run names no attempt (GITHUB_RUN_ATTEMPT), and its later jobs push only with the plan "
                      "of their own attempt. Nothing was pushed.")

    replace = str(facts.get("replace") or "")
    reason = one_line(facts.get("reason") or "", 200).rstrip(". ")
    if replace not in ("", "replace"):
        raise Refused(f'The input replace is "{one_line(replace, 40)}": it takes the word replace, or nothing.')
    if replace and facts.get("event") != "workflow_dispatch":
        raise Refused("The input replace belongs to a release run started by hand.")
    if replace and not reason:
        raise Refused("A replacement needs its reason: the input reason is empty.")

    commit = str(facts.get("commit") or "")
    if not COMMIT.fullmatch(commit):
        raise Refused(f"The run names no commit for {tag}. Nothing was pushed.")
    lines = facts.get("lines") or {}
    maintenance = f"maintenance/{line}"
    if lines.get("main") is not True and lines.get(maintenance) is not True:
        raise Refused(f"{tag} is commit {commit[:12]}, which is on neither main nor {maintenance}. "
                      "A release is tagged on main or on its maintenance line.")

    held = facts.get("image") or {}
    release = facts.get("release") or {}
    where = f"{image}:{version}"
    if held.get("status") not in (200, 404):
        raise unclear(version, "the registry", held, where)
    if release.get("status") not in (200, 404):
        raise unclear(version, "GitHub", release, f"the release {tag}")
    digest = str(held.get("digest") or "") if held["status"] == 200 else ""
    if held["status"] == 200 and not DIGEST.fullmatch(digest):
        raise unclear(version, "the registry", {"status": None, "error": "an answer without a digest"}, where)
    published = held["status"] == 200 or release["status"] == 200
    if published and not replace:
        found = [f"{where} is {digest}" if digest else f"{where} is not in the registry",
                 f"the release {tag} exists" if release["status"] == 200 else f"there is no release {tag}"]
        if digest and release["status"] == 404:
            then = (f"The run that pushed the image did not finish: a run started by hand on {tag} with replace "
                    "and a reason finishes that publish, and the release notes say so.")
        else:
            then = f"A run started by hand on {tag} with replace and a reason publishes it again."
        raise Refused(f"{version} is already published ({'; '.join(found)}). A version is published once, so "
                      f"this run pushes nothing. {then}")

    earlier = ""
    revision = ""
    if published and digest:
        revision = str(held.get("revision") or "")
        if not COMMIT.fullmatch(revision):
            raise Refused(f"Cannot tell which commit {where} was built from "
                          f"({one_line(held.get('revision_error') or 'its images name none', 160)}). Nothing was pushed.")
        if revision != commit:
            raise Refused(f"{where} was built from commit {revision[:12]}, and {tag} is commit {commit[:12]}. "
                          "A replacement rebuilds the commit the version was published from, so this run pushes nothing.")

    promote_line, channel, latest = channels(version, facts.get("tags") or [])
    note = ""
    if published:
        earlier = digest or "none"
        run = one_line(facts.get("run") or "", 200)
        by = f" by [the release run]({run})" if re.fullmatch(r"https://[^\s()<>\[\]`]+", run) else ""
        before = f"`{digest}` from commit {revision[:12]}" if digest else "none in the registry"
        date = str(facts.get("date") or "")
        date = date if re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", date) else "an unknown date"
        note = (f"Published again on {date} from commit {commit[:12]}{by}: {code_span(reason)}. "
                f"Earlier image: {before}.")
    return {
        "line": str(promote_line).lower(),
        "channel": channel,
        "latest": str(latest).lower(),
        "replace": str(published).lower(),
        "note": note,
        "earlier": earlier,
        "attempt": attempt,
    }


def write_outputs(outputs):
    text = "".join(f"{key}={one_line(value, 2000)}\n" for key, value in outputs.items())
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a", encoding="utf-8") as f:
            f.write(text)
    else:
        with commands_stopped():
            sys.stdout.write(text)


def plan(version, image, base):
    recorded = os.environ.get("RELEASE_FACTS")
    if recorded and os.environ.get("GITHUB_ACTIONS") == "true":
        raise Refused("RELEASE_FACTS replays a run's facts outside a workflow; a release run asks for its own.")
    if recorded:
        with open(recorded, encoding="utf-8") as f:
            facts = json.load(f)
    else:
        facts = gather(version, registry_for(image, base))
    with commands_stopped():
        print("facts " + json.dumps(facts, sort_keys=True))
    outputs = decide(version, facts, image)
    lines = facts.get("lines") or {}
    source = "main" if lines.get("main") is True else f"maintenance/{minor_line(version)}"
    with commands_stopped():
        print(f"{version} may be published from {source}: line {outputs['line']}, "
              f"channel {outputs['channel'] or 'none'}, latest {outputs['latest']}.")
        if outputs["replace"] == "true":
            print(outputs["note"])
        elif facts.get("replace"):
            print(f"{version} is not published yet, so there is nothing to replace: this run is its first publish.")
    write_outputs(outputs)
    return 0


def same_attempt(attempt, what):
    """Refused unless the plan was made in this attempt of the run."""
    current = os.environ.get("GITHUB_RUN_ATTEMPT", "")
    if ATTEMPT.fullmatch(attempt or "") and attempt == current:
        return
    raise Refused(f"This job runs in attempt {one_line(current, 12) or 'unknown'} of the release run, with the plan of "
                  f"attempt {one_line(attempt, 12) or 'unknown'}. A job works only with the plan of its own attempt, "
                  f"so nothing was {what}: {RERUN}.")


def before_push(version, image, base, attempt, replace, earlier):
    minor_line(version)
    same_attempt(attempt, "pushed")
    where = f"{image}:{version}"
    if replace and earlier != "none" and not DIGEST.fullmatch(earlier or ""):
        raise Refused(f'A replacement pushes over the image its plan saw, and --earlier is "{one_line(earlier, 80)}". '
                      "Nothing was pushed.")
    status, digest, _ = registry_for(image, base).manifest(version)
    if status not in (200, 404):
        raise Refused(f"Cannot tell whether {version} is published: the registry answered {status} for {where}. "
                      "Nothing was pushed.")
    if not replace:
        if status == 200:
            raise Refused(f"{version} is already published ({where} is {digest}). A version is published once, so "
                          "this job pushes nothing.")
        print(f"{where} is not published yet.")
        return 0
    held = digest if status == 200 else "none"
    if held != earlier:
        def named(value):
            return "no image" if value == "none" else value
        raise Refused(f"{where} changed after this run's plan: the plan saw {named(earlier)}, the registry holds "
                      f"{named(held)}. Nothing was pushed: {RERUN}.")
    if status == 200:
        print(f"{where} holds {earlier}, the image this run replaces.")
    else:
        print(f"{where} is not in the registry: this run publishes it again.")
    return 0


def read_back(version, image, base, digests):
    minor_line(version)
    where = f"{image}:{version}"
    registry = registry_for(image, base)
    built = set()
    for name in sorted(os.listdir(digests)):
        with open(os.path.join(digests, name), encoding="utf-8") as f:
            value = f.read().strip()
        if not DIGEST.fullmatch(value):
            raise Refused(f"{name} of this run's digests holds no digest. Nothing is signed.")
        built |= registry.children(value)
    if not built:
        raise Refused(f"{digests} holds none of this run's digests. Nothing is signed.")
    status, digest, document = registry.manifest(version, document=True)
    if status == 404:
        raise Refused(f"{where} is missing right after this run tagged it. Nothing is signed.")
    if status != 200:
        raise Refused(f"Cannot tell what {where} holds: the registry answered {status}. Nothing is signed.")
    if children_of(digest, document, version) != built:
        raise Refused(f"{where} is {digest}, which holds other images than this run's: something changed the tag "
                      "after this run made it. Nothing is signed.")
    print(f"{where} is {digest}, this run's images.")
    write_outputs({"digest": digest})
    return 0


def publish(version, attempt, notes_file, latest, replace, note):
    minor_line(version)
    same_attempt(attempt, "published")
    tag = "v" + version
    note = one_line(note or "", 2000)
    if replace and not note:
        raise Refused("A replacement publishes with the note of its plan, and the note is empty. Nothing was published.")
    finish = (f"The images are pushed: a run started by hand on {tag} with replace and a reason finishes this "
              "publish, and the release notes say so.")
    github = GitHub()
    commit = os.environ.get("GITHUB_SHA", "")
    tagged = github.tag_commit(tag)
    if tagged is None:
        raise Refused(f"There is no tag {tag} on GitHub. Nothing was published.")
    if tagged != commit:
        raise Refused(f"{tag} names commit {tagged[:12]} on GitHub, and this run built "
                      f"{one_line(commit, 40)[:12] or 'no commit it names'}. Nothing was published.")
    status, release = github.release(tag)
    if status not in (200, 404):
        raise Refused(f"Cannot tell whether the release {tag} exists: GitHub answered {status}. {finish}")
    if status == 200:
        if not replace:
            raise Refused(f"The release {tag} exists, made after this run's plan. A version is published once, so "
                          "this run changes nothing on it.")
        number, body = field(release, "id"), field(release, "body") or ""
        if not isinstance(number, int) or not isinstance(body, str):
            raise Refused(f"Cannot read the release {tag} that GitHub returned. {finish}")
        if note in body:
            print(f"The notes of {tag} hold this replacement's line already.")
            return 0
        status, _ = github.call("PATCH", f"releases/{number}", {"body": body.rstrip() + "\n\n" + note + "\n"})
        if status != 200:
            raise Refused(f"GitHub answered {status} to the notes of {tag}. {finish}")
        with commands_stopped():
            print(f"{tag} is published again; its notes end with: {note}")
        return 0
    with open(notes_file, encoding="utf-8") as f:
        body = f.read()
    if replace:
        body = body.rstrip() + "\n\n" + note + "\n"
    candidate = "-" in version
    status, _ = github.call("POST", "releases", {
        "tag_name": tag,
        "name": f"Singularr {version}",
        "body": body,
        "draft": False,
        "prerelease": candidate,
        "make_latest": "false" if candidate else latest,
    })
    if status != 201:
        raise Refused(f"GitHub answered {status} to the release {tag}. {finish}")
    print(f"The release {tag} is published{' as a pre-release' if candidate else ''}, latest {'false' if candidate else latest}.")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="A release is published once, from main or its maintenance line.")
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("plan", "before-push", "read-back", "publish"):
        command = commands.add_parser(name)
        command.add_argument("version")
        if name != "publish":
            command.add_argument("--image", help="the image without its tag (ghcr.io/<repository>)")
            command.add_argument("--registry", help="the registry's address, when not https://<the image's host>")
        if name in ("before-push", "publish"):
            command.add_argument("--attempt", required=True, help="the run attempt of the plan")
            command.add_argument("--replace", choices=("true", "false"), required=True)
        if name == "before-push":
            command.add_argument("--earlier", default="", help="the image the plan saw: a digest, or none")
        if name == "read-back":
            command.add_argument("--digests", required=True, help="the folder of this run's verified digests")
        if name == "publish":
            command.add_argument("--notes-file", required=True, help="the release notes from the changelog")
            command.add_argument("--latest", choices=("true", "false"), required=True)
            command.add_argument("--note", default="", help="the line of a replacement, from the plan")
    args = parser.parse_args(argv)
    image = (getattr(args, "image", None) or "ghcr.io/" + os.environ.get("GITHUB_REPOSITORY", "")).lower()
    try:
        if args.command == "plan":
            return plan(args.version, image, args.registry)
        if args.command == "before-push":
            return before_push(args.version, image, args.registry, args.attempt, args.replace == "true", args.earlier)
        if args.command == "read-back":
            return read_back(args.version, image, args.registry, args.digests)
        return publish(args.version, args.attempt, args.notes_file, args.latest, args.replace == "true", args.note)
    except Refused as refusal:
        print("::error::" + one_line(refusal, 1000))
    except Unclear as error:
        print("::error::" + one_line(unknown(args.command, args.version, error), 1000))
    return 1


def unknown(command, version, error):
    """The refusal of a step that got no answer it can read."""
    if command == "read-back":
        return f"Cannot tell what the tag {version} holds: {error}. Nothing is signed."
    if command == "publish":
        return (f"Cannot tell whether the release v{version} may be published: {error}. The images are pushed: a "
                f"run started by hand on v{version} with replace and a reason finishes this publish, and the "
                "release notes say so.")
    return f"Cannot tell whether {version} may be published: {error}. Nothing was pushed."


if __name__ == "__main__":
    sys.exit(main())
