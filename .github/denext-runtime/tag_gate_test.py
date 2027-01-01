#!/usr/bin/env python3
"""Tests for tag_gate.py, denext_runtime.yml's release gate: a commit is
released only with a full green `denext tests` run (every OS leg, Windows
arm64 included), no failed run or attempt, nothing still running, and only
from development-denext or its release branch, and only when an earlier
`denext runtime` run of the commit built the pinned laufey's native hosts
green on every target, the pin matching cli/rt_desktop/Cargo.toml. The last
cases run the script against a stand-in `gh` that answers from canned API
responses.

Usage: python3 -I .github/denext-runtime/tag_gate_test.py
"""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
GATE = os.path.join(HERE, "tag_gate.py")

spec = importlib.util.spec_from_file_location("tag_gate", GATE)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

ALL_LEGS = set(gate.REQUIRED_LEGS)
ON_DEV = {"development-denext": True, "rel/3.0.0-rc.7": False}


def run(id, conclusion="success", status="completed", attempts=()):
    return {
        "id": id,
        "status": status,
        "conclusion": conclusion,
        "attempts": list(attempts),
    }


def legs(table):
    return lambda run_id: table.get(run_id, set())


class Evaluate(unittest.TestCase):
    def test_full_green_run_passes(self):
        full, errors = gate.evaluate([run(7)], legs({7: ALL_LEGS}), ON_DEV)
        self.assertEqual(errors, [])
        self.assertEqual(full, 7)

    def test_a_red_run_beside_a_green_one_is_refused(self):
        # rc.6: a failed push run (arm64 SIGABRT), then a green dispatch.
        full, errors = gate.evaluate(
            [run(40212070372, "failure"), run(40212070967)],
            legs({40212070967: ALL_LEGS}),
            ON_DEV,
        )
        self.assertEqual(full, 40212070967)
        self.assertEqual(len(errors), 1)
        self.assertIn("40212070372 (attempt 1: failure)", errors[0])

    def test_a_failed_attempt_of_a_rerun_is_refused(self):
        # "Re-run failed jobs" turns the run green; its first attempt failed.
        full, errors = gate.evaluate(
            [run(9, attempts=["failure"])], legs({9: ALL_LEGS}), ON_DEV
        )
        self.assertEqual(full, 9)
        self.assertEqual(len(errors), 1)
        self.assertIn("9 (attempt 1: failure)", errors[0])

    def test_timeouts_and_startup_failures_are_red(self):
        for conclusion in ("timed_out", "startup_failure"):
            _, errors = gate.evaluate(
                [run(1, conclusion), run(2)], legs({2: ALL_LEGS}), ON_DEV
            )
            self.assertEqual(len(errors), 1, conclusion)
            self.assertIn(conclusion, errors[0])

    def test_a_cancelled_run_is_not_red(self):
        # Superseded by a newer push to the same branch.
        full, errors = gate.evaluate(
            [run(1, "cancelled"), run(2)], legs({2: ALL_LEGS}), ON_DEV
        )
        self.assertEqual((full, errors), (2, []))

    def test_a_run_that_lost_its_jobs_to_the_runner_pool_is_not_red(self):
        # GitHub cancels jobs no runner picked up and concludes the run
        # `failure`: no test failed, so it doesn't block a later green run.
        full, errors = gate.evaluate(
            [run(4, conclusion=gate.NO_RUNNER), run(5)],
            legs({5: ALL_LEGS}),
            ON_DEV,
        )
        self.assertEqual((full, errors), (5, []))

    def test_classify(self):
        self.assertEqual(
            gate.classify("failure", ["success", "cancelled", "skipped"]),
            gate.NO_RUNNER,
        )
        self.assertEqual(
            gate.classify("failure", ["success", "failure", "cancelled"]),
            "failure",
        )
        self.assertEqual(gate.classify("failure", ["timed_out"]), "failure")
        # No jobs at all (a workflow that never started): keep it red.
        self.assertEqual(gate.classify("failure", []), "failure")
        self.assertEqual(gate.classify("success", []), "success")
        self.assertEqual(
            gate.classify("startup_failure", ["cancelled"]), "startup_failure"
        )

    def test_a_run_in_progress_holds_the_release(self):
        _, errors = gate.evaluate(
            [run(1), run(2, None, "in_progress")],
            legs({1: ALL_LEGS}),
            ON_DEV,
        )
        self.assertEqual(len(errors), 1)
        self.assertIn("in progress", errors[0])
        self.assertIn("2", errors[0])

    def test_pending_wait_parses_seconds(self):
        self.assertEqual(gate.pending_wait("1800"), 1800)
        self.assertEqual(gate.pending_wait(" 60 "), 60)
        for value in (None, "", "soon", "-5"):
            self.assertEqual(gate.pending_wait(value), 0)

    def waiting(self, reads, wait):
        """wait_for_pending over successive reads of the runs; returns
        (the runs it settled on, the sleeps it took)."""
        reads = list(reads)
        now = [0.0]
        sleeps = []

        def fetch():
            return reads.pop(0) if len(reads) > 1 else reads[0]

        def sleep(seconds):
            sleeps.append(seconds)
            now[0] += seconds

        runs = gate.wait_for_pending(
            fetch, wait, poll=30, sleep=sleep, clock=lambda: now[0]
        )
        return runs, sleeps

    def test_the_gate_waits_for_a_run_that_is_still_going(self):
        # The branch push's own run of the commit, a minute on the guard.
        going = [run(1), run(2, None, "in_progress")]
        done = [run(1), run(2)]
        runs, sleeps = self.waiting([going, going, done], 1800)
        self.assertEqual(sleeps, [30, 30])
        _, errors = gate.evaluate(runs, legs({1: ALL_LEGS}), ON_DEV)
        self.assertEqual(errors, [])

    def test_the_wait_ends_at_its_limit_and_the_gate_refuses(self):
        going = [run(1), run(2, None, "in_progress")]
        runs, sleeps = self.waiting([going], 70)
        self.assertEqual(sleeps, [30, 30, 10])
        _, errors = gate.evaluate(runs, legs({1: ALL_LEGS}), ON_DEV)
        self.assertEqual(len(errors), 1)
        self.assertIn("in progress", errors[0])

    def test_a_run_that_ends_red_after_the_wait_still_refuses(self):
        going = [run(1), run(2, None, "in_progress")]
        red = [run(1), run(2, "failure")]
        runs, _ = self.waiting([going, red], 1800)
        _, errors = gate.evaluate(runs, legs({1: ALL_LEGS}), ON_DEV)
        self.assertEqual(len(errors), 1)
        self.assertIn("failed on this commit: 2", errors[0])

    def test_no_wait_without_a_limit_or_a_pending_run(self):
        going = [run(1), run(2, None, "in_progress")]
        self.assertEqual(self.waiting([going], 0)[1], [])
        self.assertEqual(self.waiting([[run(1)]], 1800)[1], [])
        # A run stuck in the queue is not waited for.
        stuck = dict(run(3, None, "queued"), stuck=True)
        self.assertEqual(self.waiting([[run(1), stuck]], 1800)[1], [])

    def test_a_run_stuck_in_the_queue_does_not_hold_the_release(self):
        # 41873491464: queued with no jobs for over a day; cancel and delete
        # both failed, and it held 3.0.0-denext.11.
        stuck = dict(run(41873491464, None, "queued"), stuck=True)
        full, errors = gate.evaluate(
            [run(1), stuck], legs({1: ALL_LEGS}), ON_DEV
        )
        self.assertEqual(errors, [])
        self.assertEqual(full, 1)

    def test_a_stuck_run_vouches_for_nothing(self):
        stuck = dict(run(5, None, "queued"), stuck=True)
        full, errors = gate.evaluate([stuck], legs({5: ALL_LEGS}), ON_DEV)
        self.assertIsNone(full)
        self.assertEqual(len(errors), 1)
        self.assertIn("no successful full", errors[0])

    def targeted(self, id, conclusion="success", status="completed"):
        return dict(run(id, conclusion, status), targeted=True)

    def test_a_targeted_run_never_vouches_even_on_every_leg(self):
        full, errors = gate.evaluate(
            [self.targeted(8)], legs({8: ALL_LEGS}), ON_DEV
        )
        self.assertIsNone(full)
        self.assertEqual(len(errors), 1)
        self.assertIn("no successful full", errors[0])

    def test_a_red_targeted_run_does_not_block_the_tag(self):
        runs = [
            self.targeted(8, "failure"),
            dict(self.targeted(9, "success"), attempts=["timed_out"]),
            run(10),
        ]
        full, errors = gate.evaluate(runs, legs({10: ALL_LEGS}), ON_DEV)
        self.assertEqual(errors, [])
        self.assertEqual(full, 10)

    def test_a_targeted_run_in_progress_is_not_waited_for(self):
        runs = [self.targeted(8, None, "in_progress"), run(10)]
        self.assertEqual(gate.pending_runs(runs), [])
        full, errors = gate.evaluate(runs, legs({10: ALL_LEGS}), ON_DEV)
        self.assertEqual(errors, [])
        self.assertEqual(full, 10)

    def test_is_targeted(self):
        title = "denext tests (targeted: specs:kernel_sandbox on linux,windows)"
        self.assertTrue(gate.is_targeted("workflow_dispatch", title))
        # A push's title is its commit message: never the signal.
        self.assertFalse(gate.is_targeted("push", title))
        self.assertFalse(gate.is_targeted("pull_request", title))
        # A full or OS-picked dispatch keeps the workflow's name.
        self.assertFalse(gate.is_targeted("workflow_dispatch", "denext tests"))
        self.assertFalse(gate.is_targeted("workflow_dispatch", None))
        self.assertFalse(gate.is_targeted(None, title))

    def test_the_workflow_run_name_carries_the_targeted_title(self):
        # denext_tests.yml's run-name is what is_targeted reads.
        path = os.path.join(
            HERE, "..", "workflows", "denext_tests.yml"
        )
        with open(path, encoding="utf-8") as f:
            text = f.read()
        line = next(
            (l for l in text.splitlines() if l.startswith("run-name:")), ""
        )
        self.assertIn(
            f"'{gate.TARGETED_TITLE}{{0}} on {{1}})'", line, line
        )

    def test_gh_lines_retries_a_server_error(self):
        calls, waits = [], []

        def run(cmd, **_):
            calls.append(cmd)
            if len(calls) < 3:
                raise subprocess.CalledProcessError(
                    1, cmd, stderr="gh: Server Error (HTTP 502)"
                )
            return subprocess.CompletedProcess(cmd, 0, stdout="a\n\nb\n")

        self.assertEqual(
            gate.gh_lines(["x"], run=run, sleep=waits.append), ["a", "b"]
        )
        self.assertEqual(len(calls), 3)
        self.assertEqual(waits, [5, 10])

    def test_gh_lines_does_not_retry_a_client_error(self):
        calls = []

        def run(cmd, **_):
            calls.append(cmd)
            raise subprocess.CalledProcessError(
                1, cmd, stderr="gh: Not Found (HTTP 404)"
            )

        with self.assertRaises(subprocess.CalledProcessError):
            gate.gh_lines(["x"], run=run, sleep=lambda _: None)
        self.assertEqual(len(calls), 1)

    def test_gh_lines_gives_up_after_its_attempts(self):
        calls = []

        def run(cmd, **_):
            calls.append(cmd)
            raise subprocess.CalledProcessError(
                1, cmd, stderr="gh: Server Error (HTTP 503)"
            )

        with self.assertRaises(subprocess.CalledProcessError):
            gate.gh_lines(["x"], run=run, sleep=lambda _: None)
        self.assertEqual(len(calls), gate.GH_ATTEMPTS)

    def test_is_stuck(self):
        now = datetime(2026, 11, 5, 18, 0, tzinfo=timezone.utc)
        old, fresh = "2026-11-04T17:02:01Z", "2026-11-05T17:30:00Z"
        self.assertTrue(gate.is_stuck("queued", 0, old, now))
        self.assertFalse(gate.is_stuck("queued", 0, fresh, now))
        self.assertFalse(gate.is_stuck("queued", 3, old, now))
        self.assertFalse(gate.is_stuck("in_progress", 0, old, now))
        self.assertFalse(gate.is_stuck("queued", 0, None, now))

    def test_windows_arm64_is_a_required_leg(self):
        self.assertIn("windows-11-arm", gate.REQUIRED_LEGS)
        full, errors = gate.evaluate(
            [run(3)], legs({3: ALL_LEGS - {"windows-11-arm"}}), ON_DEV
        )
        self.assertIsNone(full)
        self.assertEqual(len(errors), 1)
        self.assertIn("no successful full", errors[0])

    def test_a_linux_only_run_never_vouches(self):
        full, errors = gate.evaluate(
            [run(4)], legs({4: {"ubuntu-22.04"}}), ON_DEV
        )
        self.assertIsNone(full)
        self.assertEqual(len(errors), 1)

    def test_the_commit_must_be_on_a_release_branch(self):
        off = {"development-denext": False, "rel/3.0.0-rc.7": False}
        full, errors = gate.evaluate([run(5)], legs({5: ALL_LEGS}), off)
        self.assertEqual(full, 5)
        self.assertEqual(len(errors), 1)
        self.assertIn("development-denext, rel/3.0.0-rc.7", errors[0])
        on_rel = {"development-denext": False, "rel/3.0.0-rc.7": True}
        self.assertEqual(
            gate.evaluate([run(5)], legs({5: ALL_LEGS}), on_rel), (5, [])
        )

    def test_release_branches(self):
        self.assertEqual(
            gate.release_branches("3.0.0-rc.7"),
            [
                "development-denext",
                "rel/3.0.0-rc.7",
                "train/3.0.0-rc.7",
                "train/rc7",
            ],
        )
        self.assertEqual(
            gate.release_branches("3.0.0-denext.1"),
            [
                "development-denext",
                "rel/3.0.0-denext.1",
                "train/3.0.0-denext.1",
                "train/denext1",
            ],
        )

    def test_train_branches(self):
        # 3.0.0-denext.22 was assembled and dispatched on train/denext22.
        self.assertIn("train/denext22", gate.release_branches("3.0.0-denext.22"))
        self.assertIn("train/rc6", gate.release_branches("3.0.0-rc.6+ci.2"))
        self.assertEqual(gate.train_branches("3.0.0"), ["train/3.0.0"])

    def test_a_commit_only_on_its_train_branch_is_a_release(self):
        on_train = {
            b: b == "train/denext23"
            for b in gate.release_branches("3.0.0-denext.23")
        }
        self.assertEqual(
            gate.evaluate([run(5)], legs({5: ALL_LEGS}), on_train), (5, [])
        )

    def test_only_a_release_candidate_is_a_prerelease(self):
        for version in ("3.0.0-rc.1", "3.0.0-rc.6", "3.0.0-rc.7+ci.3", "3.0.0-rc"):
            self.assertTrue(gate.is_prerelease(version), version)
        # The fork's stable line after its release candidates: full releases.
        for version in (
            "3.0.0-denext.1",
            "3.0.0-denext.2",
            "3.0.0-denext.10",
            "3.0.0-denext.1+ci.4",
            "3.0.0",
            "2.9.7-denext.22",
            "3.0.0-rcx.1",
        ):
            self.assertFalse(gate.is_prerelease(version), version)

    def test_prerelease_flag_cli(self):
        def flag(version):
            return subprocess.run(
                [sys.executable, "-I", GATE, "--prerelease-flag", version],
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()

        self.assertEqual(flag("3.0.0-rc.6"), "--prerelease")
        self.assertEqual(flag("3.0.0-denext.1"), "")


LAUFEY = "50a2fcaf00d3656de1d88215dca5cf7f698979a1"
OTHER_LAUFEY = "3dfcea49fc0000000000000000000000000000aa"
MANIFEST = (
    "[dependencies]\n"
    f'laufey = {{ git = "https://github.com/Brainwires/laufey", rev = "{LAUFEY}" }}\n'
)


def laufey_job(target, conclusion="success", sha=LAUFEY):
    return {
        "name": f"laufey / {target}",
        "conclusion": conclusion,
        "steps": ["Set up job", f"{gate.LAUFEY_STEP} {sha}", "Build webview host"],
    }


def laufey_jobs(**overrides):
    """A run's laufey jobs, every target green from LAUFEY unless overridden
    (target -> job dict, or None to leave the job out)."""
    out = []
    for t in gate.LAUFEY_TARGETS:
        job = overrides.get(t.replace("-", "_"), laufey_job(t))
        if job is not None:
            out.append(job)
    return out


class Laufey(unittest.TestCase):
    def evaluate(self, table):
        return gate.evaluate_laufey(
            list(table), lambda run_id: table[run_id], LAUFEY, "o/r", "abc",
            ["development-denext", "rel/3.0.0-denext.21"],
        )

    def test_targets_match_the_release_matrix(self):
        spec = importlib.util.spec_from_file_location(
            "plan_matrix", os.path.join(HERE, "plan_matrix.py")
        )
        plan = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(plan)
        self.assertEqual(
            sorted(gate.LAUFEY_TARGETS),
            sorted(t["target"] for t in plan.ALL_TARGETS),
        )

    def test_a_run_that_built_every_target_vouches(self):
        run_id, errors = self.evaluate({5: laufey_jobs()})
        self.assertEqual((run_id, errors), (5, []))

    def test_the_denext_19_failure_is_refused(self):
        # Every `denext tests` leg was green, but laufey's Windows x64 host
        # did not compile (MSVC C2589): no run vouches.
        run_id, errors = self.evaluate(
            {5: laufey_jobs(x86_64_pc_windows_msvc=laufey_job(
                "x86_64-pc-windows-msvc", "failure"))}
        )
        self.assertIsNone(run_id)
        self.assertEqual(len(errors), 1)
        self.assertIn("gh workflow run denext_runtime.yml -R o/r", errors[0])
        self.assertIn("-f targets=all", errors[0])
        self.assertIn("development-denext or rel/3.0.0-denext.21", errors[0])

    def test_no_runtime_run_at_all_is_refused(self):
        run_id, errors = self.evaluate({})
        self.assertIsNone(run_id)
        self.assertIn("built the pinned laufey", errors[0])

    def test_a_partial_dispatch_does_not_vouch(self):
        # A dispatch with targets=x86_64-pc-windows-msvc only (the .20 fix).
        only = {t.replace("-", "_"): None for t in gate.LAUFEY_TARGETS
                if t != "x86_64-pc-windows-msvc"}
        run_id, errors = self.evaluate({5: laufey_jobs(**only)})
        self.assertIsNone(run_id)
        self.assertEqual(len(errors), 1)

    def test_a_build_of_another_laufey_does_not_vouch(self):
        # A dispatch with laufey_ref set to another commit.
        other = {t.replace("-", "_"): laufey_job(t, sha=OTHER_LAUFEY)
                 for t in gate.LAUFEY_TARGETS}
        run_id, _ = self.evaluate({5: laufey_jobs(**other)})
        self.assertIsNone(run_id)

    def test_one_full_run_among_partial_ones_vouches(self):
        only = {t.replace("-", "_"): None for t in gate.LAUFEY_TARGETS[1:]}
        run_id, errors = self.evaluate({4: laufey_jobs(**only), 9: laufey_jobs()})
        self.assertEqual((run_id, errors), (9, []))

    def test_trusted_recent_run_on_another_commit_vouches_for_same_laufey(self):
        prior = {
            "id": 77,
            "event": "push",
            "head_branch": "denext-runtime-v3.0.0-denext.20",
            "head_sha": "deadbeef" * 5,
            "path": gate.RUNTIME_WORKFLOW_PATH,
            "repository": "o/r",
            "head_repository": "o/r",
        }
        run_id, errors = gate.evaluate_laufey(
            [],
            lambda rid: laufey_jobs() if rid == 77 else [],
            LAUFEY,
            "o/r",
            "abc",
            ["development-denext"],
            recent_runs=[prior],
            own_run="99",
        )
        self.assertEqual((run_id, errors), (77, []))

    def test_untrusted_recent_runs_never_vouch(self):
        bad = [
            {"id": 99, "event": "push", "head_branch": "development-denext", "head_sha": "1" * 40,
             "path": gate.RUNTIME_WORKFLOW_PATH, "repository": "o/r", "head_repository": "o/r"},
            {"id": 71, "event": "push", "head_branch": "development-denext", "head_sha": "2" * 40,
             "path": gate.RUNTIME_WORKFLOW_PATH, "repository": "o/r", "head_repository": "fork/r"},
            {"id": 72, "event": "pull_request", "head_branch": "development-denext", "head_sha": "3" * 40,
             "path": gate.RUNTIME_WORKFLOW_PATH, "repository": "o/r", "head_repository": "o/r"},
            {"id": 73, "event": "push", "head_branch": "fix/foo", "head_sha": "4" * 40,
             "path": gate.RUNTIME_WORKFLOW_PATH, "repository": "o/r", "head_repository": "o/r"},
            {"id": 74, "event": "workflow_dispatch", "head_branch": "fix/foo", "head_sha": "5" * 40,
             "path": gate.RUNTIME_WORKFLOW_PATH, "repository": "o/r", "head_repository": "o/r"},
            {"id": 75, "event": "push", "head_branch": "development-denext", "head_sha": "6" * 40,
             "path": ".github/workflows/other.yml", "repository": "o/r", "head_repository": "o/r"},
        ]
        run_id, errors = gate.evaluate_laufey(
            [],
            lambda _rid: laufey_jobs(),
            LAUFEY,
            "o/r",
            "abc",
            ["development-denext"],
            recent_runs=bad,
            own_run="99",
        )
        self.assertIsNone(run_id)
        self.assertEqual(len(errors), 1)

    def test_pin_matches_the_crate(self):
        self.assertEqual(gate.pinned_rev(MANIFEST), LAUFEY)
        self.assertEqual(gate.check_pin(LAUFEY, MANIFEST), [])

    def test_pin_that_differs_from_the_crate_is_refused(self):
        errors = gate.check_pin(OTHER_LAUFEY, MANIFEST)
        self.assertEqual(len(errors), 1)
        self.assertIn("move both to the same commit", errors[0])

    def test_a_missing_or_short_pin_is_refused(self):
        self.assertEqual(len(gate.check_pin("", MANIFEST)), 1)
        self.assertEqual(len(gate.check_pin("50a2fca", MANIFEST)), 1)
        self.assertEqual(len(gate.check_pin(LAUFEY, "[dependencies]\n")), 1)

    def test_the_real_manifest_names_a_pin(self):
        root = os.path.dirname(os.path.dirname(HERE))
        with open(os.path.join(root, gate.LAUFEY_MANIFEST)) as f:
            self.assertIsNotNone(gate.pinned_rev(f.read()))

    def test_the_workflow_pin_matches_the_crate(self):
        root = os.path.dirname(os.path.dirname(HERE))
        with open(os.path.join(root, ".github/workflows/denext_runtime.yml")) as f:
            workflow = f.read()
        with open(os.path.join(root, gate.LAUFEY_MANIFEST)) as f:
            manifest = f.read()
        import re
        pin = re.search(r"^  LAUFEY_SHA: ([0-9a-f]{40})$", workflow, re.MULTILINE)
        self.assertIsNotNone(pin, "no LAUFEY_SHA in denext_runtime.yml")
        self.assertEqual(gate.check_pin(pin.group(1), manifest), [])
        # The laufey checkout step's name is what the gate reads (the step
        # may open with `- id:`, so match the `name:` line itself).
        self.assertRegex(
            workflow,
            re.compile(
                r"^ +(?:- )?name: "
                + re.escape(
                    f"{gate.LAUFEY_STEP} ${{{{ needs.setup.outputs.laufey_sha }}}}"
                )
                + "$",
                re.MULTILINE,
            ),
        )


class LaufeyReleaseVouch(unittest.TestCase):
    def _sums_lock(self, version="v0.20.1", commit=LAUFEY, count=18):
        lines = [
            f"# version: {version}",
            f"# commit: {commit}",
            "",
        ]
        for i in range(count):
            lines.append(f"{'a' * 64}  laufey-archive-{i}.tar.gz")
        return "\n".join(lines) + "\n"

    def _ci_run(
        self,
        run_id=53039330950,
        repo="Brainwires/laufey",
        head_repo="Brainwires/laufey",
        event="workflow_dispatch",
        status="completed",
        conclusion="success",
        path=gate.LAUFEY_CI_WORKFLOW_PATH,
    ):
        return {
            "id": run_id,
            "event": event,
            "head_branch": "feat/fullscreen",
            "head_sha": LAUFEY,
            "path": path,
            "status": status,
            "conclusion": conclusion,
            "repository": repo,
            "head_repository": head_repo,
        }

    def _ci_jobs(self, include_gtk4=True, drop=()):
        jobs = [
            {"name": n, "conclusion": "success"}
            for n in gate.LAUFEY_CI_REQUIRED_JOBS
            if n not in drop
        ]
        if include_gtk4:
            jobs.append(
                {
                    "name": "webview / x86_64-unknown-linux-gnu",
                    "conclusion": "success",
                }
            )
        return jobs

    def test_valid_published_release_with_green_ci_vouches(self):
        vouch_id, detail = gate.evaluate_laufey_release(
            laufey_sha=LAUFEY,
            sums_lock_text=self._sums_lock(),
            laufey_repo="Brainwires/laufey",
            release_of=lambda tag: {"tag_name": tag, "draft": False},
            tag_commit_of=lambda _tag: LAUFEY,
            ci_runs_of=lambda _sha: [self._ci_run(run_id=101), self._ci_run(run_id=202)],
            ci_jobs_of=lambda _rid: self._ci_jobs(),
        )
        self.assertEqual(vouch_id, "release:v0.20.1@202")
        self.assertIn("Brainwires/laufey@v0.20.1", detail)

    def test_rejects_commit_mismatch_in_sums_lock(self):
        vouch_id, detail = gate.evaluate_laufey_release(
            laufey_sha=LAUFEY,
            sums_lock_text=self._sums_lock(commit=OTHER_LAUFEY),
            laufey_repo="Brainwires/laufey",
            release_of=lambda tag: {"tag_name": tag, "draft": False},
            tag_commit_of=lambda _tag: LAUFEY,
            ci_runs_of=lambda _sha: [self._ci_run()],
            ci_jobs_of=lambda _rid: self._ci_jobs(),
        )
        self.assertIsNone(vouch_id)
        self.assertIn("pins commit", detail)

    def test_rejects_too_few_archives_in_sums_lock(self):
        vouch_id, _ = gate.evaluate_laufey_release(
            laufey_sha=LAUFEY,
            sums_lock_text=self._sums_lock(count=12),
            laufey_repo="Brainwires/laufey",
            release_of=lambda tag: {"tag_name": tag, "draft": False},
            tag_commit_of=lambda _tag: LAUFEY,
            ci_runs_of=lambda _sha: [self._ci_run()],
            ci_jobs_of=lambda _rid: self._ci_jobs(),
        )
        self.assertIsNone(vouch_id)

    def test_rejects_draft_or_missing_release(self):
        for rel in (None, {"tag_name": "v0.20.1", "draft": True}):
            vouch_id, _ = gate.evaluate_laufey_release(
                laufey_sha=LAUFEY,
                sums_lock_text=self._sums_lock(),
                laufey_repo="Brainwires/laufey",
                release_of=lambda _tag, r=rel: r,
                tag_commit_of=lambda _tag: LAUFEY,
                ci_runs_of=lambda _sha: [self._ci_run()],
                ci_jobs_of=lambda _rid: self._ci_jobs(),
            )
            self.assertIsNone(vouch_id)

    def test_rejects_tag_peeling_to_different_commit(self):
        vouch_id, _ = gate.evaluate_laufey_release(
            laufey_sha=LAUFEY,
            sums_lock_text=self._sums_lock(),
            laufey_repo="Brainwires/laufey",
            release_of=lambda tag: {"tag_name": tag, "draft": False},
            tag_commit_of=lambda _tag: OTHER_LAUFEY,
            ci_runs_of=lambda _sha: [self._ci_run()],
            ci_jobs_of=lambda _rid: self._ci_jobs(),
        )
        self.assertIsNone(vouch_id)

    def test_rejects_partial_linux_only_or_missing_gtk4_ci(self):
        for jobs in (
            self._ci_jobs(include_gtk4=False),
            self._ci_jobs(drop=("webview / x86_64-pc-windows-msvc",)),
        ):
            vouch_id, _ = gate.evaluate_laufey_release(
                laufey_sha=LAUFEY,
                sums_lock_text=self._sums_lock(),
                laufey_repo="Brainwires/laufey",
                release_of=lambda tag: {"tag_name": tag, "draft": False},
                tag_commit_of=lambda _tag: LAUFEY,
                ci_runs_of=lambda _sha: [self._ci_run()],
                ci_jobs_of=lambda _rid, j=jobs: j,
            )
            self.assertIsNone(vouch_id)

    def test_rejects_fork_or_pr_ci_runs(self):
        bad_runs = [
            self._ci_run(run_id=1, head_repo="fork/laufey"),
            self._ci_run(run_id=2, event="pull_request"),
            self._ci_run(run_id=3, conclusion="failure"),
            self._ci_run(run_id=4, path=".github/workflows/other.yml"),
        ]
        vouch_id, _ = gate.evaluate_laufey_release(
            laufey_sha=LAUFEY,
            sums_lock_text=self._sums_lock(),
            laufey_repo="Brainwires/laufey",
            release_of=lambda tag: {"tag_name": tag, "draft": False},
            tag_commit_of=lambda _tag: LAUFEY,
            ci_runs_of=lambda _sha: bad_runs,
            ci_jobs_of=lambda _rid: self._ci_jobs(),
        )
        self.assertIsNone(vouch_id)

    def test_evaluate_laufey_accepts_release_vouch(self):
        run_id, errors = gate.evaluate_laufey(
            [],
            lambda _rid: [],
            LAUFEY,
            "o/r",
            "abc",
            ["development-denext"],
            release_vouch=("release:v0.20.1@53039330950", "laufey release vouched"),
        )
        self.assertEqual((run_id, errors), ("release:v0.20.1@53039330950", []))


class Latest(unittest.TestCase):
    def test_newest_rc(self):
        self.assertFalse(
            gate.is_latest("3.0.0-rc.6", ["3.0.0-rc.5", "2.9.7-denext.22"]),
            "a release candidate is a pre-release, never Latest",
        )
        self.assertGreater(
            gate.version_key("3.0.0-rc.10"), gate.version_key("3.0.0-rc.9")
        )
        self.assertGreater(
            gate.version_key("3.0.0-rc.1"), gate.version_key("2.9.7-denext.22")
        )

    def test_denext_line_is_newer_than_every_rc(self):
        self.assertTrue(
            gate.is_latest("3.0.0-denext.1", ["3.0.0-rc.6", "3.0.0-rc.10"])
        )
        self.assertTrue(
            gate.is_latest("3.0.0-denext.10", ["3.0.0-denext.9", "3.0.0-rc.6"])
        )
        self.assertFalse(gate.is_latest("3.0.0-denext.2", ["3.0.0-denext.10"]))

    def test_release_after_its_prereleases(self):
        self.assertTrue(gate.is_latest("3.0.0", ["3.0.0-denext.12", "3.0.0-rc.6"]))
        self.assertFalse(gate.is_latest("3.0.0-denext.13", ["3.0.0"]))

    def test_the_rule_is_kept_to_the_3_0_0_core(self):
        # elsewhere semver's own order holds: `denext` < `rc`
        self.assertLess(
            gate.version_key("3.0.1-denext.1"), gate.version_key("3.0.1-rc.1")
        )

    def test_an_older_line_is_not_latest(self):
        self.assertFalse(gate.is_latest("2.9.7-denext.23", ["3.0.0-rc.6"]))

    def test_unparseable_others_and_build_metadata(self):
        self.assertTrue(gate.is_latest("3.0.0-denext.1", ["nightly", "3.0.0-rc.5"]))
        self.assertTrue(gate.is_latest("3.0.0-denext.1", ["3.0.0-denext.1+ci.4"]))

    def test_latest_cli(self):
        out = subprocess.run(
            [sys.executable, "-I", GATE, "--latest", "3.0.0-denext.1", "3.0.0-rc.6"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        self.assertEqual(out, "true")


FAKE_GH = r'''#!/usr/bin/env python3
import json, os, sys
answers = json.load(open(os.environ["FAKE_GH_ANSWERS"]))
args = [a for a in sys.argv[1:] if a not in ("api", "--paginate")]
path = args[0]
for prefix, answer in answers.items():
    if path == prefix:
        if answer is None:
            sys.stderr.write("HTTP 404: Not Found\n")
            sys.exit(1)
        sys.stdout.write(answer)
        sys.exit(0)
sys.stderr.write("unexpected gh call: %r\n" % (sys.argv[1:],))
sys.exit(2)
'''

REPO = "Brainwires/deno"
SHA = "abc123"
RUNS = f"repos/{REPO}/actions/workflows/denext_tests.yml/runs?head_sha={SHA}&per_page=100"
RUNTIME_RUNS = f"repos/{REPO}/actions/workflows/denext_runtime.yml/runs?head_sha={SHA}&per_page=100"
RECENT_RUNTIME_RUNS = f"repos/{REPO}/actions/workflows/denext_runtime.yml/runs?per_page=50"
OWN_RUN = "99"


def jobs(*names):
    return "".join(f"{n} / test libs\n" for n in names) + "lint / ubuntu-22.04\n"


class Script(unittest.TestCase):
    def gate(self, answers, manifest=MANIFEST, laufey=LAUFEY, sums_lock=None):
        with tempfile.TemporaryDirectory() as tmp:
            manifest_path = os.path.join(tmp, "Cargo.toml")
            with open(manifest_path, "w") as f:
                f.write(manifest)
            gh = os.path.join(tmp, "gh")
            with open(gh, "w") as f:
                f.write(FAKE_GH)
            os.chmod(gh, 0o755)
            answers_path = os.path.join(tmp, "answers.json")
            with open(answers_path, "w") as f:
                json.dump(answers, f)
            env = {
                "PATH": tmp + os.pathsep + os.environ.get("PATH", ""),
                "FAKE_GH_ANSWERS": answers_path,
                "REPO": REPO,
                "SHA": SHA,
                "VERSION": "3.0.0-rc.7",
                "LAUFEY_SHA": laufey,
                "LAUFEY_MANIFEST": manifest_path,
                "RUN_ID": OWN_RUN,
            }
            if sums_lock is not None:
                sums_path = os.path.join(tmp, "laufey_sums.lock")
                with open(sums_path, "w") as f:
                    f.write(sums_lock)
                env["LAUFEY_SUMS_LOCK"] = sums_path
            return subprocess.run(
                [sys.executable, "-I", GATE],
                env=env,
                capture_output=True,
                text=True,
            )

    def base(self):
        return {
            RUNS: '{"id":11,"status":"completed","conclusion":"success","run_attempt":1}\n',
            f"repos/{REPO}/actions/runs/11/jobs?per_page=100": jobs(*gate.REQUIRED_LEGS),
            f"repos/{REPO}/compare/{SHA}...development-denext": "ahead\n",
            f"repos/{REPO}/compare/{SHA}...rel/3.0.0-rc.7": None,
            f"repos/{REPO}/compare/{SHA}...train/3.0.0-rc.7": None,
            f"repos/{REPO}/compare/{SHA}...train/rc7": None,
            # The tag build's own run (left out) and a green push run.
            RUNTIME_RUNS: f"{OWN_RUN}\n21\n",
            f"repos/{REPO}/actions/runs/21/jobs?per_page=100": "".join(
                json.dumps(j) + "\n" for j in laufey_jobs()
            ),
        }

    def test_passes(self):
        result = self.gate(self.base())
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("full_run=11", result.stdout)

    def test_passes_on_the_train_branch_alone(self):
        answers = self.base()
        answers[f"repos/{REPO}/compare/{SHA}...development-denext"] = None
        answers[f"repos/{REPO}/compare/{SHA}...train/3.0.0-rc.7"] = None
        answers[f"repos/{REPO}/compare/{SHA}...train/rc7"] = "identical\n"
        result = self.gate(answers)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_refuses_a_commit_on_no_release_or_train_branch(self):
        answers = self.base()
        answers[f"repos/{REPO}/compare/{SHA}...development-denext"] = None
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("train/rc7", result.stdout)

    def test_refuses_a_rerun_after_a_failure(self):
        answers = self.base()
        answers[RUNS] = '{"id":11,"status":"completed","conclusion":"success","run_attempt":2}\n'
        answers[f"repos/{REPO}/actions/runs/11/attempts/1"] = "failure\n"
        answers[f"repos/{REPO}/actions/runs/11/attempts/1/jobs?per_page=100"] = (
            "success\nfailure\ncancelled\n"
        )
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("::error::denext tests failed on this commit: 11", result.stdout)

    def test_an_attempt_that_only_lost_runners_does_not_block(self):
        answers = self.base()
        answers[RUNS] = (
            '{"id":10,"status":"completed","conclusion":"failure","run_attempt":1}\n'
            '{"id":11,"status":"completed","conclusion":"success","run_attempt":1}\n'
        )
        answers[f"repos/{REPO}/actions/runs/10/attempts/1/jobs?per_page=100"] = (
            "success\ncancelled\ncancelled\nskipped\n"
        )
        answers[f"repos/{REPO}/actions/runs/10/jobs?per_page=100"] = jobs("ubuntu-22.04")
        result = self.gate(answers)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("full_run=11", result.stdout)

    def test_a_run_stuck_in_the_queue_does_not_block(self):
        answers = self.base()
        answers[RUNS] = (
            '{"id":10,"status":"queued","conclusion":null,"run_attempt":1,'
            '"created_at":"2020-01-01T00:00:00Z"}\n'
            '{"id":11,"status":"completed","conclusion":"success","run_attempt":1}\n'
        )
        answers[f"repos/{REPO}/actions/runs/10/jobs?per_page=1"] = "0\n"
        result = self.gate(answers)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("run 10 is stuck in the queue", result.stdout)

    def test_a_queued_run_with_jobs_still_blocks(self):
        answers = self.base()
        answers[RUNS] = (
            '{"id":10,"status":"queued","conclusion":null,"run_attempt":1,'
            '"created_at":"2020-01-01T00:00:00Z"}\n'
            '{"id":11,"status":"completed","conclusion":"success","run_attempt":1}\n'
        )
        answers[f"repos/{REPO}/actions/runs/10/jobs?per_page=1"] = "6\n"
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("still in progress for this commit: 10", result.stdout)

    def test_a_red_targeted_dispatch_does_not_block(self):
        answers = self.base()
        answers[RUNS] = (
            '{"id":10,"status":"completed","conclusion":"failure","run_attempt":2,'
            '"event":"workflow_dispatch",'
            '"display_title":"denext tests (targeted: unit:pty_test on windows)"}\n'
            '{"id":11,"status":"completed","conclusion":"success","run_attempt":1}\n'
        )
        # No attempt or job of run 10 is read (the fake gh refuses any call
        # it has no answer for).
        result = self.gate(answers)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("run 10 is a targeted run", result.stdout)
        self.assertIn("full_run=11", result.stdout)

    def test_a_red_push_titled_like_a_targeted_run_still_blocks(self):
        answers = self.base()
        answers[RUNS] = (
            '{"id":10,"status":"completed","conclusion":"failure","run_attempt":1,'
            '"event":"push",'
            '"display_title":"denext tests (targeted: x on linux)"}\n'
            '{"id":11,"status":"completed","conclusion":"success","run_attempt":1}\n'
        )
        answers[f"repos/{REPO}/actions/runs/10/attempts/1/jobs?per_page=100"] = (
            "failure\n"
        )
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("::error::denext tests failed on this commit: 10", result.stdout)

    def test_refuses_an_unmerged_commit(self):
        answers = self.base()
        answers[f"repos/{REPO}/compare/{SHA}...development-denext"] = "diverged\n"
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("::error::the commit is on none of", result.stdout)

    def test_refuses_without_windows_arm64(self):
        answers = self.base()
        legs = [l for l in gate.REQUIRED_LEGS if l != "windows-11-arm"]
        answers[f"repos/{REPO}/actions/runs/11/jobs?per_page=100"] = jobs(*legs)
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("lacks: windows-11-arm", result.stdout)


    def test_passes_names_the_laufey_run(self):
        result = self.gate(self.base())
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("laufey_run=21", result.stdout)

    def test_refuses_when_laufey_failed_on_windows(self):
        # 3.0.0-denext.19: the full `denext tests` run was green, the pinned
        # laufey's Windows x64 host did not compile.
        answers = self.base()
        answers[RECENT_RUNTIME_RUNS] = ""
        answers[f"repos/{REPO}/actions/runs/21/jobs?per_page=100"] = "".join(
            json.dumps(j) + "\n"
            for j in laufey_jobs(x86_64_pc_windows_msvc=laufey_job(
                "x86_64-pc-windows-msvc", "failure"))
        )
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("green for: x86_64-pc-windows-msvc", result.stdout)
        self.assertIn(
            f"::error::no denext runtime run of this commit (or recent trusted run) built the pinned laufey ({LAUFEY})",
            result.stdout,
        )
        self.assertIn(f"gh workflow run denext_runtime.yml -R {REPO} --ref <branch> -f targets=all", result.stdout)

    def test_passes_with_trusted_recent_laufey_run_when_commit_reused_it(self):
        answers = self.base()
        answers[RUNTIME_RUNS] = f"{OWN_RUN}\n"
        answers[RECENT_RUNTIME_RUNS] = (
            json.dumps(
                {
                    "id": 42,
                    "event": "workflow_dispatch",
                    "head_branch": "rel/3.0.0-rc.6",
                    "head_sha": "0" * 40,
                    "path": gate.RUNTIME_WORKFLOW_PATH,
                    "repository": REPO,
                    "head_repository": REPO,
                }
            )
            + "\n"
        )
        answers[f"repos/{REPO}/actions/runs/42/jobs?per_page=100"] = "".join(
            json.dumps(j) + "\n" for j in laufey_jobs()
        )
        result = self.gate(answers)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("laufey_run=42", result.stdout)

    def test_the_tag_builds_own_run_never_vouches(self):
        answers = self.base()
        answers[RUNTIME_RUNS] = f"{OWN_RUN}\n"
        answers[RECENT_RUNTIME_RUNS] = (
            json.dumps(
                {
                    "id": int(OWN_RUN),
                    "event": "push",
                    "head_branch": "denext-runtime-v3.0.0-rc.7",
                    "head_sha": SHA,
                    "path": gate.RUNTIME_WORKFLOW_PATH,
                    "repository": REPO,
                    "head_repository": REPO,
                }
            )
            + "\n"
        )
        answers[f"repos/{REPO}/actions/runs/{OWN_RUN}/jobs?per_page=100"] = "".join(
            json.dumps(j) + "\n" for j in laufey_jobs()
        )
        result = self.gate(answers)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("built the pinned laufey", result.stdout)

    def test_passes_with_verified_laufey_release_when_no_prior_runtime_run(self):
        answers = self.base()
        answers[RUNTIME_RUNS] = f"{OWN_RUN}\n"
        answers[RECENT_RUNTIME_RUNS] = ""
        lrepo = "Brainwires/laufey"
        answers[f"repos/{lrepo}/releases/tags/v0.20.1"] = (
            '{"tag_name":"v0.20.1","draft":false,"prerelease":false}\n'
        )
        answers[f"repos/{lrepo}/git/ref/tags/v0.20.1"] = (
            '{"type":"tag","sha":"1111111111111111111111111111111111111111"}\n'
        )
        answers[f"repos/{lrepo}/git/tags/1111111111111111111111111111111111111111"] = (
            f'{{"type":"commit","sha":"{LAUFEY}"}}\n'
        )
        answers[
            f"repos/{lrepo}/actions/workflows/ci.yml/runs?head_sha={LAUFEY}&per_page=100"
        ] = (
            json.dumps(
                {
                    "id": 7777,
                    "event": "workflow_dispatch",
                    "head_branch": "feat/fullscreen",
                    "head_sha": LAUFEY,
                    "path": ".github/workflows/ci.yml",
                    "status": "completed",
                    "conclusion": "success",
                    "repository": lrepo,
                    "head_repository": lrepo,
                }
            )
            + "\n"
        )
        ci_jobs = [
            {"name": n, "conclusion": "success"}
            for n in gate.LAUFEY_CI_REQUIRED_JOBS
        ] + [{"name": "webview / x86_64-unknown-linux-gnu", "conclusion": "success"}]
        answers[f"repos/{lrepo}/actions/runs/7777/jobs?filter=latest&per_page=100"] = (
            "".join(json.dumps(j) + "\n" for j in ci_jobs)
        )
        sums_lock = (
            f"# version: v0.20.1\n# commit: {LAUFEY}\n"
            + "".join(f"{'b' * 64}  laufey-item-{i}.tar.gz\n" for i in range(18))
        )
        result = self.gate(answers, sums_lock=sums_lock)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("laufey_run=release:v0.20.1@7777", result.stdout)

    def test_refuses_a_pin_that_differs_from_the_crate(self):
        result = self.gate(self.base(), laufey=OTHER_LAUFEY)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("move both to the same commit", result.stdout)

    def test_version_bump_fast_path_via_script(self):
        parent_sha = "def456"
        answers = self.base()
        # HEAD only ran linux-x64 lint + libs + specs (not all 6 OS legs).
        answers[f"repos/{REPO}/actions/runs/11/jobs?per_page=100"] = (
            "lint / ubuntu-22.04\n"
            "ubuntu-22.04 / test libs\n"
            "ubuntu-22.04 / test specs (1/2)\n"
        )
        answers[f"repos/{REPO}/actions/runs/11/jobs?filter=latest&per_page=100"] = (
            '{"name":"lint / ubuntu-22.04","conclusion":"success"}\n'
            '{"name":"ubuntu-22.04 / test libs","conclusion":"success"}\n'
            '{"name":"ubuntu-22.04 / test specs (1/2)","conclusion":"success"}\n'
        )
        answers[f"repos/{REPO}/actions/runs/11/artifacts?per_page=100"] = ""
        answers[f"repos/{REPO}/actions/workflows/denext_tests.yml/runs?per_page=50"] = ""
        answers[f"repos/{REPO}/commits/{SHA}"] = f"{parent_sha}\n"
        answers[f"repos/{REPO}/compare/{parent_sha}...{SHA}"] = json.dumps(
            {
                "files": [
                    {
                        "filename": "cli/lib/version.txt",
                        "status": "modified",
                        "patch": "@@ -1 +1 @@\n-3.0.0-denext.54\n+3.0.0-denext.55\n",
                    },
                    {
                        "filename": "cli/Cargo.toml",
                        "status": "modified",
                        "patch": '@@ -3,3 +3,3 @@\n [package]\n-version = "3.0.0-denext.54"\n+version = "3.0.0-denext.55"\n',
                    },
                ]
            }
        ) + "\n"
        answers[
            f"repos/{REPO}/actions/workflows/denext_tests.yml/runs?head_sha={parent_sha}&per_page=100"
        ] = '{"id":7,"status":"completed","conclusion":"success","run_attempt":1}\n'
        answers[f"repos/{REPO}/actions/runs/7/jobs?per_page=100"] = jobs(
            *gate.REQUIRED_LEGS
        )
        result = self.gate(answers)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("version-bump fast-path accepted", result.stdout)
        self.assertIn("full_run=7", result.stdout)


class CarryForwardAndVersionBump(unittest.TestCase):
    def _full_carry(self, rid=50):
        out = {}
        for leg in gate.REQUIRED_LEGS:
            for fam in gate.tcf.LEG_REQUIRED_FAMILIES[leg]:
                out[(leg, fam)] = {
                    "run_id": rid,
                    "sha": "b" * 40,
                    "family": fam,
                    "key": "a" * 16,
                }
        return out

    def test_carry_forward_accepts_when_all_missing_suites_covered(self):
        cf = self._full_carry(rid=55)
        # HEAD ran ubuntu-22.04 libs/unit/specs; ancestor 55 covers the rest.
        full, errors = gate.evaluate(
            [run(100)],
            legs({100: {"ubuntu-22.04"}}),
            ON_DEV,
            carry_forward=cf,
            head_suites={"ubuntu-22.04": {"libs", "unit", "specs"}},
        )
        self.assertEqual(errors, [])
        self.assertEqual(full, 55)

    def test_carry_forward_refused_if_any_red_attempt_on_head(self):
        cf = self._full_carry(rid=55)
        full, errors = gate.evaluate(
            [run(100, attempts=["failure"])],
            legs({100: {"ubuntu-22.04"}}),
            ON_DEV,
            carry_forward=cf,
            head_suites={"ubuntu-22.04": {"libs"}},
        )
        self.assertIsNone(full)
        self.assertTrue(any("failed on this commit" in e for e in errors))

    def test_carry_forward_refused_if_any_suite_uncovered(self):
        cf = self._full_carry(rid=55)
        del cf[("windows-11-arm", "unit")]
        full, errors = gate.evaluate(
            [run(100)],
            legs({100: {"ubuntu-22.04"}}),
            ON_DEV,
            carry_forward=cf,
            head_suites={"ubuntu-22.04": {"libs"}},
        )
        self.assertIsNone(full)
        self.assertTrue(any("no successful full" in e for e in errors))

    def test_version_bump_fast_path_requires_smoke_and_zero_red_attempts(self):
        smoke_jobs = [
            {"name": "lint / ubuntu-22.04", "conclusion": "success"},
            {"name": "ubuntu-22.04 / test libs", "conclusion": "success"},
            {"name": "ubuntu-22.04 / test specs (cli::version)", "conclusion": "success"},
        ]
        vb = {
            "ok": True,
            "detail": "version bump 3.0.0-denext.54 -> 3.0.0-denext.55",
            "parent_sha": "b" * 40,
            "parent_full_run": 42,
            "head_run_id": 100,
            "head_jobs": smoke_jobs,
        }
        full, errors = gate.evaluate(
            [run(100)], legs({100: {"ubuntu-22.04"}}), ON_DEV, version_bump=vb
        )
        self.assertEqual((full, errors), (42, []))

        # Missing specs:cli::version -> refused.
        vb_no_specs = {**vb, "head_jobs": smoke_jobs[:2]}
        full2, errors2 = gate.evaluate(
            [run(100)], legs({100: {"ubuntu-22.04"}}), ON_DEV, version_bump=vb_no_specs
        )
        self.assertIsNone(full2)
        self.assertEqual(len(errors2), 1)

        # Red attempt on HEAD -> refused even with version_bump ok!
        full3, errors3 = gate.evaluate(
            [run(100, attempts=["timed_out"])],
            legs({100: {"ubuntu-22.04"}}),
            ON_DEV,
            version_bump=vb,
        )
        self.assertIsNone(full3)
        self.assertTrue(any("failed on this commit" in e for e in errors3))

    def test_workflows_wire_carry_forward_and_override(self):
        tests_wf = os.path.join(HERE, "..", "workflows", "denext_tests.yml")
        with open(tests_wf, encoding="utf-8") as f:
            t_text = f.read()
        self.assertIn("no_carry_forward:", t_text)
        self.assertIn("test_carry_forward.py --keys", t_text)
        self.assertIn("test_plan_marker", t_text)
        self.assertIn("test_carry_forward_test.py", t_text)

        rt_wf = os.path.join(HERE, "..", "workflows", "denext_runtime.yml")
        with open(rt_wf, encoding="utf-8") as f:
            r_text = f.read()
        self.assertIn(".github/denext-runtime/test_carry_forward.py", r_text)
        self.assertIn("cli/laufey_sums.lock", r_text)
        self.assertIn("laufey_only:", r_text)


if __name__ == "__main__":
    unittest.main()
