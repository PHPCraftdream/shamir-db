"""Inventory checks for the CI merge gate and its narrowly allowed tree skips."""

import os
import re
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(HERE)))))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(HERE))), "gates"))

import merge_gate_check as mgc  # noqa: E402

CI = os.path.join(ROOT, ".github", "workflows", "ci.yml")
RELEASE = os.path.join(ROOT, ".github", "workflows", "release.yml")
NIGHTLY = os.path.join(ROOT, ".github", "workflows", "ts-e2e-nightly.yml")
OUTSIDE_THE_AGGREGATE = {"engine-features-fast", "merge-gate"}
LIVE_EVIDENCE_JOBS = ("ts-e2e", "node-e2e")
LIVE_EVIDENCE_CONSUMERS = ("build", "sbom", "sign", "github-release")
EXPECTED_TREE_SKIP_JOBS = frozenset(
    {
        "test-build",
        "test",
        "integration",
        "ts-unit",
        "loom-model",
        "node-binding",
        "test-discovery",
        "rust-guard-selftest",
    }
)


def read_ci():
    with open(CI, encoding="utf-8") as handle:
        return handle.read()


def read_workflow(path):
    with open(path, encoding="utf-8") as handle:
        return handle.read()


def job_keys(text):
    jobs = text[text.index("\njobs:\n") :]
    return re.findall(r"^  ([A-Za-z0-9_-]+):\s*$", jobs, re.M)


def job_block(text, name):
    marker = "\n  %s:\n" % name
    start = text.index(marker) + len(marker)
    match = re.search(r"^  [A-Za-z0-9_-]+:\s*$", text[start:], re.M)
    end = start + match.start() if match else len(text)
    return text[start:end]


def merge_gate_needs(text):
    block = job_block(text, "merge-gate")
    match = re.search(r"^    needs: \[([^\]]*)\]\s*$", block, re.M)
    if not match:
        raise AssertionError("merge-gate has no inline `needs: [...]` list")
    return [item.strip() for item in match.group(1).split(",") if item.strip()]


def job_needs(text, name):
    block = job_block(text, name)
    inline = re.search(r"(?m)^    needs: \[([^\]]*)\]\s*$", block)
    if inline:
        return [item.strip() for item in inline.group(1).split(",") if item.strip()]
    wrapped = re.search(r"(?m)^    needs:\s*\n\s+\[([^\]]*)\]\s*$", block)
    if not wrapped:
        raise AssertionError("%s has no inline or wrapped `needs:` list" % name)
    return [item.strip() for item in wrapped.group(1).split(",") if item.strip()]


class GateInventoryTests(unittest.TestCase):
    def test_merge_gate_needs_equals_required_jobs(self):
        self.assertEqual(sorted(merge_gate_needs(read_ci())), sorted(mgc.REQUIRED_JOBS))

    def test_every_other_job_is_in_the_aggregate(self):
        text = read_ci()
        needed = set(merge_gate_needs(text))
        missing = [job for job in job_keys(text) if job not in needed and job not in OUTSIDE_THE_AGGREGATE]
        self.assertEqual(missing, [], "gating jobs missing from merge-gate.needs")

    def test_exactly_one_job_carries_the_required_check_name(self):
        names = re.findall(r"^    name: merge gate \(required\)\s*$", read_ci(), re.M)
        self.assertEqual(len(names), 1)

    def test_aggregate_has_no_unknown_dependency(self):
        keys = set(job_keys(read_ci()))
        unknown = [job for job in merge_gate_needs(read_ci()) if job not in keys]
        self.assertEqual(unknown, [])

    def test_affected_always_runs_and_publishes_matrix(self):
        text = read_ci()
        block = job_block(text, "affected")
        self.assertNotRegex(block, r"(?m)^    if:")
        self.assertIn("matrix:", block)
        self.assertIn("affected", merge_gate_needs(text))

    def test_matrix_self_check_is_required_and_pull_request_only(self):
        text = read_ci()
        block = job_block(text, "matrix-self-check")
        self.assertRegex(block, r"(?m)^    if:.*github\.event_name\s*==\s*'pull_request'")
        self.assertIn("test_matrix.py", block)
        self.assertIn("matrix-self-check", merge_gate_needs(text))

    def test_semver_job_is_selected_full_tier_and_pins_the_tool(self):
        text = read_ci()
        block = job_block(text, "semver")
        self.assertIn(
            "if: needs.plan.outputs.full == 'true' && needs.affected.outputs.run_semver == 'true'\n",
            block)
        self.assertEqual(job_needs(text, "semver"), ["plan", "affected"])
        self.assertIn("tool: cargo-semver-checks@0.51.0\n", block)
        self.assertIn("fetch-depth: 0", block)
        self.assertIn("scripts/ci/gates/compiled/semver_check.py", block)
        self.assertNotIn("continue-on-error", block)
        self.assertIn("run_semver: ${{ steps.select.outputs.run_semver }}", job_block(text, "affected"))

    def test_tree_skip_inventory_is_exact(self):
        self.assertEqual(mgc.TREE_SKIP_JOBS, EXPECTED_TREE_SKIP_JOBS)
        self.assertTrue(
            {
                "clippy",
                "rustdoc",
                "engine-features",
                "deny",
                "source-integrity",
                "affected",
                "cooldown",
                "matrix-self-check",
            }.isdisjoint(mgc.TREE_SKIP_JOBS)
        )
        self.assertNotIn("wasm32-guest-check", mgc.TREE_SKIP_JOBS)

    def test_workflow_tree_job_guards_are_only_on_tree_skip_jobs(self):
        text = read_ci()
        guard = re.compile(r"(?m)^    if:.*tree_green")
        guarded_jobs = {
            job for job in job_keys(text) if guard.search(job_block(text, job))
        }
        self.assertLessEqual(guarded_jobs, EXPECTED_TREE_SKIP_JOBS)
        self.assertNotIn("wasm32-guest-check", guarded_jobs)


class LiveEvidenceInventoryTests(unittest.TestCase):
    """Brief 478 lane A4: the live lanes and the release chain that requires them.

    A live cell that is never executed is not evidence, and a release job that
    does not depend on the live lane is not gated by it. These assertions pin
    the job set, the needs chains and the fail-closed contract text so a later
    edit cannot silently unhook either half.
    """

    def test_release_defines_both_live_lanes_and_every_consumer_needs_them(self):
        text = read_workflow(RELEASE)
        keys = set(job_keys(text))
        for job in LIVE_EVIDENCE_JOBS:
            self.assertIn(job, keys, "release.yml lost the %s live lane" % job)
        for consumer in LIVE_EVIDENCE_CONSUMERS:
            self.assertIn(consumer, keys)
            needs = job_needs(text, consumer)
            for job in LIVE_EVIDENCE_JOBS:
                self.assertIn(job, needs, "%s does not require %s" % (consumer, job))

    def test_release_signs_and_attaches_every_client_package(self):
        text = read_workflow(RELEASE)
        sign = job_block(text, "sign")
        self.assertIn("pattern: client-*", sign)
        self.assertIn("for f in *.tar.gz *.tgz *.zip; do", sign)
        release = job_block(text, "github-release")
        self.assertIn("fail_on_unmatched_files: true", release)
        for attachment in (
            "shamir-client-bundle-*.tar.gz",
            "shamir-client-ts-*.tgz",
            "shamir-client-node-*.tgz",
        ):
            for line in (attachment, attachment + ".sha256"):
                self.assertRegex(release, r"(?m)^            artifacts/%s$" % re.escape(line))

    def test_live_lanes_fail_closed_on_their_own_evidence(self):
        for path in (RELEASE, NIGHTLY):
            text = read_workflow(path)
            for job in LIVE_EVIDENCE_JOBS:
                block = job_block(text, job)
                with self.subTest(workflow=os.path.basename(path), job=job):
                    self.assertIn("scripts/ci/gates/merge_gate_check.py --live-evidence", block)
                    self.assertIn('--expected-sha "$GITHUB_SHA"', block)
                    self.assertIn('--actual-sha "$(git rev-parse HEAD)"', block)
                    self.assertIn('--server-binary "${SHAMIR_SERVER_BIN:-}"', block)
                    self.assertIn('--server-sha256 "${SHAMIR_SERVER_SHA256:-}"', block)
                    self.assertIn("--fixture crates/query/shamir-query-types", block)
                    self.assertIn("--fixture crates/devtools/shamir-e2e/tests/matrix/legacy", block)
                    self.assertRegex(block, r"(?m)^        if: always\(\)$")

    def test_nightly_lanes_keep_their_two_platforms(self):
        text = read_workflow(NIGHTLY)
        self.assertIn("runs-on: ubuntu-latest", job_block(text, "ts-e2e"))
        self.assertIn("runs-on: windows-latest", job_block(text, "node-e2e"))

    def test_only_the_node_lane_declares_a_skip_allowance(self):
        for path in (RELEASE, NIGHTLY):
            text = read_workflow(path)
            self.assertNotIn("--allow-skip", job_block(text, "ts-e2e"),
                             "the pure-TS lane must run every suite")
            self.assertIn("--allow-skip 'numeric connection: replication_status", job_block(text, "node-e2e"))

    def test_no_macos_leg_is_added_to_a_pull_request_path(self):
        # macOS runs only on workflow_dispatch/schedule (owner decision
        # 2026-12-14); every inline matrix that names it is gated that way.
        for line in read_ci().splitlines():
            if '"macos-latest"' in line:
                self.assertIn('["workflow_dispatch","schedule"]', line, line)


if __name__ == "__main__":
    unittest.main()