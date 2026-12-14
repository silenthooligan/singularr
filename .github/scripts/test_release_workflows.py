"""Tests of the release workflows themselves: who may write, what waits for what, and that each push
comes after its check, with the plan of its own attempt.

The workflows are read with the small reader below (the standard library has no YAML): block
mappings and sequences, literal and folded block scalars, flow sequences, quoted and plain scalars,
and comments, which is all these files use.
"""
import os
import re
import unittest

WORKFLOWS = os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, "workflows")


def parse(text):
    lines = text.splitlines()
    at = [0]

    def indent(line):
        return len(line) - len(line.lstrip(" "))

    def item(line):
        stripped = line.lstrip(" ")
        return stripped == "-" or stripped.startswith("- ")

    def current():
        while at[0] < len(lines) and (not lines[at[0]].strip() or lines[at[0]].lstrip().startswith("#")):
            at[0] += 1
        return lines[at[0]] if at[0] < len(lines) else None

    def node(level):
        line = current()
        if line is None or indent(line) < level:
            return None
        return sequence(indent(line)) if item(line) else mapping(indent(line))

    def sequence(level):
        found = []
        while True:
            line = current()
            if line is None or indent(line) != level or not item(line):
                return found
            rest = line.lstrip(" ")[1:].lstrip(" ")
            if not rest:
                at[0] += 1
                found.append(node(level + 1))
            elif re.match(r"[\w.-]+:(\s|$)", rest):
                column = len(line) - len(rest)
                lines[at[0]] = " " * column + rest
                found.append(mapping(column))
            else:
                at[0] += 1
                found.append(scalar(rest))

    def mapping(level):
        found = {}
        while True:
            line = current()
            if line is None or indent(line) != level or item(line):
                return found
            match = re.fullmatch(r"\s*([\w.-]+|'[^']*'|\"[^\"]*\")\s*:(?:\s+(.*))?", line)
            if not match:
                raise ValueError(f"line {at[0] + 1}: {line!r}")
            key, rest = match.group(1).strip("'\""), (match.group(2) or "").strip()
            at[0] += 1
            if rest.startswith("#"):
                rest = ""
            if rest in ("|", "|-", ">", ">-"):
                found[key] = block(level, rest)
            elif rest:
                found[key] = scalar(rest)
            else:
                following = current()
                nested = following is not None and (
                    indent(following) > level or (indent(following) == level and item(following)))
                found[key] = node(indent(following)) if nested else None

    def block(level, style):
        kept = []
        while at[0] < len(lines) and (not lines[at[0]].strip() or indent(lines[at[0]]) > level):
            kept.append(lines[at[0]])
            at[0] += 1
        while kept and not kept[-1].strip():
            kept.pop()
        width = min((indent(line) for line in kept if line.strip()), default=0)
        kept = [line[width:] for line in kept]
        if style.startswith(">"):
            return " ".join(line.strip() for line in kept if line.strip())
        return "\n".join(kept) + ("" if style.endswith("-") else "\n")

    def scalar(text):
        text = text.strip()
        if text.startswith("["):
            inner = text[1:text.rindex("]")]
            return [scalar(part) for part in re.findall(r"'[^']*'|\"[^\"]*\"|[^,\s][^,]*", inner)]
        if text[:1] in ("'", '"'):
            return text[1:text.index(text[0], 1)]
        return re.split(r"\s+#", text, maxsplit=1)[0].strip()

    return node(0)


def load(name):
    with open(os.path.join(WORKFLOWS, name), encoding="utf-8") as f:
        return parse(f.read())


def needs(job):
    value = job.get("needs") or []
    return {value} if isinstance(value, str) else set(value)


def position(steps, test):
    found = [i for i, step in enumerate(steps) if test(step)]
    if len(found) != 1:
        raise AssertionError(f"{len(found)} steps match, one expected")
    return found[0]


def runs(step, words):
    return words in (step.get("run") or "")


class ReleaseWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.release = load("release.yml")
        cls.docker = load("docker.yml")
        cls.ci = load("ci.yml")
        cls.audit = load("audit.yml")

    def jobs(self, workflow):
        return workflow["jobs"]

    def test_the_reader_reads_these_workflows(self):
        self.assertEqual(self.release["on"]["push"]["tags"], ["v*"])
        self.assertEqual(set(self.release["on"]["workflow_dispatch"]["inputs"]), {"replace", "reason"})
        self.assertEqual(self.audit["on"]["schedule"], [{"cron": "23 10 * * *"}])
        version = self.jobs(self.release)["validate"]["steps"][1]
        self.assertEqual(version["id"], "version")
        self.assertTrue(version["run"].startswith("set -eu\n"))

    def test_only_the_jobs_that_publish_may_write(self):
        self.assertEqual(self.release["permissions"], {"contents": "read"})
        for name, job in self.jobs(self.release).items():
            writes = {key for key, value in (job.get("permissions") or {}).items() if value == "write"}
            expected = {"images": {"packages", "id-token", "attestations"}, "publish": {"contents"}}.get(name, set())
            self.assertEqual(writes, expected, name)
        self.assertEqual(self.jobs(self.release)["validate"]["permissions"], {"contents": "read", "packages": "read"})
        for workflow in (self.ci, self.audit):
            self.assertEqual(workflow["permissions"], {"contents": "read"})

    def test_nothing_is_pushed_before_the_plan_the_checks_and_the_audit(self):
        jobs = self.jobs(self.release)
        self.assertEqual((needs(jobs["checks"]), needs(jobs["audit"])), ({"validate"}, {"validate"}))
        self.assertEqual(needs(jobs["images"]), {"validate", "checks", "audit"})
        self.assertEqual(needs(jobs["publish"]), {"validate", "checks", "audit", "images"})
        self.assertEqual(jobs["checks"]["uses"], "./.github/workflows/ci.yml")
        self.assertEqual(jobs["audit"]["uses"], "./.github/workflows/audit.yml")
        self.assertEqual(jobs["images"]["uses"], "./.github/workflows/docker.yml")
        self.assertIn("workflow_call", self.audit["on"])
        self.assertIn("workflow_call", self.ci["on"])

    def test_the_plan_follows_the_tests_and_reaches_each_job_that_pushes(self):
        validate = self.jobs(self.release)["validate"]
        tests = position(validate["steps"], lambda s: runs(s, "unittest discover -s .github/scripts"))
        plan = position(validate["steps"], lambda s: s.get("id") == "plan")
        self.assertLess(tests, plan)
        self.assertTrue(runs(validate["steps"][plan], "release_gate.py plan"))
        for key in ("line", "channel", "latest", "replace", "note", "earlier", "attempt"):
            self.assertEqual(validate["outputs"][key], "${{ steps.plan.outputs.%s }}" % key)
        given = self.jobs(self.release)["images"]["with"]
        self.assertEqual(given["publish"], "true")
        self.assertEqual(given["replace"], "${{ needs.validate.outputs.replace == 'true' }}")
        self.assertEqual(given["earlier"], "${{ needs.validate.outputs.earlier }}")
        self.assertEqual(given["attempt"], "${{ needs.validate.outputs.attempt }}")
        inputs = self.docker["on"]["workflow_call"]["inputs"]
        self.assertEqual(inputs["replace"]["type"], "boolean")
        self.assertEqual((inputs["earlier"]["type"], inputs["attempt"]["type"]), ("string", "string"))

    def check_before_push(self, step):
        self.assertTrue(runs(step, "release_gate.py before-push"))
        for flag in ('--attempt "$PLAN_ATTEMPT"', '--replace "$REPLACE"', '--earlier "$EARLIER"'):
            self.assertIn(flag, step["run"])
        self.assertEqual(step["env"]["PLAN_ATTEMPT"], "${{ inputs.attempt }}")
        self.assertEqual(step["env"]["REPLACE"], "${{ inputs.replace }}")
        self.assertEqual(step["env"]["EARLIER"], "${{ inputs.earlier }}")

    def test_the_build_checks_the_tag_before_its_push(self):
        steps = self.jobs(self.docker)["build"]["steps"]
        check = position(steps, lambda s: runs(s, "before-push"))
        push = position(steps, lambda s: s.get("id") == "build")
        self.assertLess(check, push)
        self.check_before_push(steps[check])
        self.assertEqual(steps[check]["if"], "inputs.publish")
        self.assertIn("push=true", steps[push]["with"]["outputs"])

    def test_promote_checks_before_the_tags_and_signs_what_it_read_back(self):
        steps = self.jobs(self.docker)["promote"]["steps"]
        check = position(steps, lambda s: runs(s, "before-push"))
        tags = position(steps, lambda s: runs(s, "imagetools create"))
        back = position(steps, lambda s: runs(s, "release_gate.py read-back"))
        sign = position(steps, lambda s: runs(s, "cosign sign"))
        attest = position(steps, lambda s: str(s.get("uses", "")).startswith("actions/attest@"))
        self.assertLess(check, tags)
        self.assertLess(tags, back)
        self.assertLess(back, min(sign, attest))
        self.check_before_push(steps[check])
        self.assertEqual(steps[back]["id"], "digest")
        self.assertIn("--digests /tmp/digests", steps[back]["run"])
        self.assertEqual(steps[sign]["env"]["DIGEST"], "${{ steps.digest.outputs.digest }}")
        self.assertEqual(steps[attest]["with"]["subject-digest"], "${{ steps.digest.outputs.digest }}")
        verify = position(steps, lambda s: runs(s, "gh attestation verify"))
        self.assertIn('--source-ref "refs/tags/v${VERSION}"', steps[verify]["run"])

    def test_publish_works_with_the_plan_of_its_attempt(self):
        steps = self.jobs(self.release)["publish"]["steps"]
        publish = position(steps, lambda s: runs(s, "release_gate.py publish"))
        for flag in ('--attempt "$PLAN_ATTEMPT"', '--replace "$REPLACE"', '--note="$NOTE"', '--latest "$MAKE_LATEST"'):
            self.assertIn(flag, steps[publish]["run"])
        env = steps[publish]["env"]
        self.assertEqual(env["PLAN_ATTEMPT"], "${{ needs.validate.outputs.attempt }}")
        self.assertEqual(env["NOTE"], "${{ needs.validate.outputs.note }}")
        self.assertEqual(env["REPLACE"], "${{ needs.validate.outputs.replace }}")
        for job in self.jobs(self.release).values():
            for step in job.get("steps") or []:
                self.assertNotIn("gh release", step.get("run") or "")

    def test_no_run_line_holds_an_expression(self):
        # An input in a run line is shell text: every value reaches a step through env.
        for workflow in (self.release, self.docker, self.ci, self.audit):
            for job in self.jobs(workflow).values():
                for step in job.get("steps") or []:
                    self.assertNotIn("${{", step.get("run") or "")

    def test_jobs_that_push_with_no_git_keep_no_credentials(self):
        for job in (self.jobs(self.release)["validate"], self.jobs(self.release)["publish"],
                    self.jobs(self.docker)["promote"]):
            checkouts = [s for s in job["steps"] if str(s.get("uses", "")).startswith("actions/checkout@")]
            self.assertEqual(len(checkouts), 1)
            self.assertEqual(checkouts[0]["with"]["persist-credentials"], "false")

    def test_the_release_scripts_are_tested_on_every_change(self):
        self.assertEqual(self.ci["on"]["push"]["branches"], ["main", "maintenance/**"])
        self.assertIn("pull_request", self.ci["on"])
        steps = self.jobs(self.ci)["release-scripts"]["steps"]
        position(steps, lambda s: runs(s, "unittest discover -s .github/scripts"))


if __name__ == "__main__":
    unittest.main()
