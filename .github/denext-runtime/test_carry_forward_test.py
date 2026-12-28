#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Tests for test_carry_forward.py (input-closure keys, version-bump
equivalence detector, and trusted ancestor carry-forward selection).
Run: python3 -I .github/denext-runtime/test_carry_forward_test.py"""

import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import test_carry_forward as tcf  # noqa: E402

REPO = "Brainwires/deno"
HEAD_SHA = "a" * 40
ANC1_SHA = "b" * 40
ANC2_SHA = "c" * 40


def make_keys(seed="1"):
    return {fam: f"{seed}" * 15 + f"{i:x}" for i, fam in enumerate(tcf.SUITE_FAMILIES)}


def ancestor_run(
    rid,
    head_sha=ANC1_SHA,
    event="push",
    branch="development-denext",
    status="completed",
    conclusion="success",
    attempts=(),
    display_title="commit msg",
    repository=REPO,
    head_repository=REPO,
    path=tcf.WORKFLOW_PATH,
):
    return {
        "id": rid,
        "head_sha": head_sha,
        "event": event,
        "head_branch": branch,
        "status": status,
        "conclusion": conclusion,
        "attempts": list(attempts),
        "display_title": display_title,
        "repository": repository,
        "head_repository": head_repository,
        "path": path,
    }


def full_leg_jobs(legs=None, fail=()):
    legs = legs or list(tcf.LEG_REQUIRED_FAMILIES)
    jobs = [{"name": "lint / ubuntu-22.04", "conclusion": "success"}]
    for leg in legs:
        for fam in tcf.LEG_REQUIRED_FAMILIES[leg]:
            if fam == "libs":
                names = [f"{leg} / test libs"]
            elif fam == "unit":
                names = [f"{leg} / test unit"]
            elif fam == "specs":
                names = [f"{leg} / test specs (1/2)", f"{leg} / test specs (2/2)"]
            elif fam == "integration":
                names = [
                    f"{leg} / test integration (1/2)",
                    f"{leg} / test integration (2/2)",
                ]
            elif fam == "node":
                names = [
                    f"{leg} / test unit_node",
                    f"{leg} / test node_compat (1/2)",
                    f"{leg} / test node_compat (2/2)",
                ]
            elif fam == "lean":
                names = [f"{leg} / lean formal node spec"]
            else:
                names = []
            for n in names:
                jobs.append(
                    {"name": n, "conclusion": "failure" if n in fail else "success"}
                )
    return jobs


class ClosureKeysAndMarker(unittest.TestCase):
    def test_marker_round_trip_and_legal_chars(self):
        keys = make_keys("a")
        marker = tcf.test_plan_marker(keys)
        self.assertTrue(marker.startswith("test-plan-v1_"))
        self.assertFalse(set(marker) & set('":<>|*?\\/\r\n'))
        self.assertEqual(tcf.parse_test_plan_marker(marker), keys)

    def test_marker_rejects_garbage(self):
        valid = tcf.test_plan_marker(make_keys("a"))
        for bad in (
            "",
            "plan-v3_foo=bar",
            "test-plan-v1_d=short",
            valid.rsplit("_", 1)[0],  # missing one key
            valid + "_x=" + "a" * 16,  # unknown key
        ):
            self.assertIsNone(tcf.parse_test_plan_marker(bad), bad)

    def test_closure_key_isolation(self):
        base = {
            "Cargo.toml": "1" * 40,
            "Cargo.lock": "2" * 40,
            "rust-toolchain.toml": "3" * 40,
            "ext/desktop/lib.rs": "4" * 40,
            "ext/node/lib.rs": "5" * 40,
            "ext/webrtc/lib.rs": "6" * 40,
            "tests/lean_node_specs/Main.lean": "7" * 40,
            "tests/unit/foo_test.ts": "8" * 40,
            "tests/specs/bar/test.jsonc": "9" * 40,
            "tests/integration/baz.rs": "a" * 40,
            "DENEXT.md": "b" * 40,
        }

        def keys_for(tree):
            def fake_ls_tree(_root, paths, _ref="HEAD"):
                matched = []
                for p, sha in tree.items():
                    if any(
                        p == req or p.startswith(req.rstrip("/") + "/")
                        for req in paths
                    ):
                        matched.append(f"100644 blob {sha}\t{p}")
                return sorted(set(matched))

            return tcf.compute_closure_keys("/fake", ls_tree=fake_ls_tree)

        k0 = keys_for(base)
        self.assertEqual(set(k0), set(tcf.SUITE_FAMILIES))
        # Doc-only change invalidates ZERO suite families.
        self.assertEqual(keys_for({**base, "DENEXT.md": "f" * 40}), k0)
        # Lean spec-only change invalidates ONLY `lean`.
        k_lean = keys_for({**base, "tests/lean_node_specs/Main.lean": "f" * 40})
        self.assertNotEqual(k_lean["lean"], k0["lean"])
        for fam in tcf.SUITE_FAMILIES:
            if fam != "lean":
                self.assertEqual(k_lean[fam], k0[fam], fam)
        # Desktop-only change invalidates desktop/unit/specs/integration/libs,
        # NOT node, lean, or webrtc.
        k_desk = keys_for({**base, "ext/desktop/lib.rs": "f" * 40})
        self.assertNotEqual(k_desk["desktop"], k0["desktop"])
        self.assertEqual(k_desk["node"], k0["node"])
        self.assertEqual(k_desk["lean"], k0["lean"])
        self.assertEqual(k_desk["webrtc"], k0["webrtc"])

    def test_cli_keys_against_real_repo(self):
        root = os.path.dirname(os.path.dirname(HERE))
        with tempfile.TemporaryDirectory() as tmp:
            out_json = os.path.join(tmp, "plan.json")
            proc = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    os.path.join(HERE, "test_carry_forward.py"),
                    "--keys",
                    "--write-json",
                    out_json,
                ],
                env={"PATH": os.environ.get("PATH", ""), "REPO_ROOT": root},
                capture_output=True,
                text=True,
                check=True,
            )
            kv = dict(line.split("=", 1) for line in proc.stdout.splitlines())
            for fam in tcf.SUITE_FAMILIES:
                self.assertRegex(kv.get(f"K_{fam}", ""), r"^[0-9a-f]{16}$", fam)
            self.assertIsNotNone(
                tcf.parse_test_plan_marker(kv.get("test_plan_marker", ""))
            )
            self.assertTrue(os.path.isfile(out_json))


class VersionBumpDetector(unittest.TestCase):
    VALID_VERSION_TXT = (
        "@@ -1 +1 @@\n"
        "-3.0.0-denext.54\n"
        "+3.0.0-denext.55\n"
    )
    VALID_CLI_TOML = (
        "@@ -3,5 +3,5 @@\n"
        " [package]\n"
        ' name = "deno"\n'
        '-version = "3.0.0-denext.54"\n'
        '+version = "3.0.0-denext.55"\n'
        " authors.workspace = true\n"
    )
    VALID_RT_TOML = (
        "@@ -3,5 +3,5 @@\n"
        " [package]\n"
        ' name = "denort"\n'
        '-version = "3.0.0-denext.54"\n'
        '+version = "3.0.0-denext.55"\n'
        " authors.workspace = true\n"
    )
    VALID_CARGO_LOCK = (
        "@@ -100,4 +100,4 @@\n"
        " [[package]]\n"
        ' name = "deno"\n'
        '-version = "3.0.0-denext.54"\n'
        '+version = "3.0.0-denext.55"\n'
        " dependencies = [\n"
        "@@ -200,4 +200,4 @@\n"
        " [[package]]\n"
        ' name = "denort"\n'
        '-version = "3.0.0-denext.54"\n'
        '+version = "3.0.0-denext.55"\n'
        " dependencies = [\n"
    )

    def test_valid_version_bump_is_accepted(self):
        ok, detail = tcf.check_version_bump_only_diff(
            [
                ("M", "cli/lib/version.txt"),
                ("M", "cli/Cargo.toml"),
                ("M", "cli/rt/Cargo.toml"),
                ("M", "Cargo.lock"),
            ],
            {
                "cli/lib/version.txt": self.VALID_VERSION_TXT,
                "cli/Cargo.toml": self.VALID_CLI_TOML,
                "cli/rt/Cargo.toml": self.VALID_RT_TOML,
                "Cargo.lock": self.VALID_CARGO_LOCK,
            },
        )
        self.assertTrue(ok, detail)
        self.assertIn("3.0.0-denext.54 -> 3.0.0-denext.55", detail)

    def test_rejects_any_other_file(self):
        ok, detail = tcf.check_version_bump_only_diff(
            [("M", "cli/lib/version.txt"), ("M", "cli/main.rs")],
            {"cli/lib/version.txt": self.VALID_VERSION_TXT, "cli/main.rs": "@@ -1 +1 @@\n-a\n+b\n"},
        )
        self.assertFalse(ok)
        self.assertIn("cli/main.rs", detail)

    def test_rejects_extra_line_in_cargo_toml(self):
        bad_toml = self.VALID_CLI_TOML + '+foo = "1.0"\n'
        ok, detail = tcf.check_version_bump_only_diff(
            [("M", "cli/lib/version.txt"), ("M", "cli/Cargo.toml")],
            {"cli/lib/version.txt": self.VALID_VERSION_TXT, "cli/Cargo.toml": bad_toml},
        )
        self.assertFalse(ok)
        self.assertIn("disallowed added line", detail)

    def test_rejects_external_crate_bump_in_cargo_lock(self):
        bad_lock = (
            "@@ -100,4 +100,4 @@\n"
            " [[package]]\n"
            ' name = "tokio"\n'
            '-version = "3.0.0-denext.54"\n'
            '+version = "3.0.0-denext.55"\n'
        )
        ok, detail = tcf.check_version_bump_only_diff(
            [("M", "cli/lib/version.txt"), ("M", "Cargo.lock")],
            {"cli/lib/version.txt": self.VALID_VERSION_TXT, "Cargo.lock": bad_lock},
        )
        self.assertFalse(ok)
        self.assertIn("workspace member", detail)

    def test_rejects_mismatched_version_across_files(self):
        bad_rt = self.VALID_RT_TOML.replace("3.0.0-denext.55", "3.0.0-denext.56")
        ok, detail = tcf.check_version_bump_only_diff(
            [("M", "cli/lib/version.txt"), ("M", "cli/rt/Cargo.toml")],
            {"cli/lib/version.txt": self.VALID_VERSION_TXT, "cli/rt/Cargo.toml": bad_rt},
        )
        self.assertFalse(ok)
        self.assertIn("does not match", detail)

    def test_real_git_repo_version_bump_round_trip(self):
        with tempfile.TemporaryDirectory() as repo:
            def git(*args):
                subprocess.run(
                    ["git", "-C", repo, *args],
                    check=True,
                    capture_output=True,
                    text=True,
                )

            git("init", "-q")
            git("config", "user.email", "ci@denext.dev")
            git("config", "user.name", "CI")
            os.makedirs(os.path.join(repo, "cli", "lib"))
            os.makedirs(os.path.join(repo, "cli", "rt"))
            with open(os.path.join(repo, "cli/lib/version.txt"), "w") as f:
                f.write("3.0.0-denext.54\n")
            with open(os.path.join(repo, "cli/Cargo.toml"), "w") as f:
                f.write('[package]\nname = "deno"\nversion = "3.0.0-denext.54"\n')
            with open(os.path.join(repo, "cli/rt/Cargo.toml"), "w") as f:
                f.write('[package]\nname = "denort"\nversion = "3.0.0-denext.54"\n')
            with open(os.path.join(repo, "Cargo.lock"), "w") as f:
                f.write(
                    '[[package]]\nname = "deno"\nversion = "3.0.0-denext.54"\n\n'
                    '[[package]]\nname = "denort"\nversion = "3.0.0-denext.54"\n'
                )
            git("add", ".")
            git("commit", "-q", "-m", "base")

            # Make a clean version bump commit.
            with open(os.path.join(repo, "cli/lib/version.txt"), "w") as f:
                f.write("3.0.0-denext.55\n")
            with open(os.path.join(repo, "cli/Cargo.toml"), "w") as f:
                f.write('[package]\nname = "deno"\nversion = "3.0.0-denext.55"\n')
            with open(os.path.join(repo, "cli/rt/Cargo.toml"), "w") as f:
                f.write('[package]\nname = "denort"\nversion = "3.0.0-denext.55"\n')
            with open(os.path.join(repo, "Cargo.lock"), "w") as f:
                f.write(
                    '[[package]]\nname = "deno"\nversion = "3.0.0-denext.55"\n\n'
                    '[[package]]\nname = "denort"\nversion = "3.0.0-denext.55"\n'
                )
            git("commit", "-aq", "-m", "bump to 3.0.0-denext.55")
            self.assertTrue(tcf.is_version_bump_only("HEAD~1", "HEAD", repo_root=repo))

            # Add a 1-line comment in cli/Cargo.toml -> MUST be rejected!
            with open(os.path.join(repo, "cli/Cargo.toml"), "a") as f:
                f.write("# extra\n")
            git("commit", "-aq", "-m", "not version bump only")
            self.assertFalse(tcf.is_version_bump_only("HEAD~2", "HEAD", repo_root=repo))


class CarryForwardSelection(unittest.TestCase):
    def test_carries_forward_matching_suites_from_trusted_ancestor(self):
        keys = make_keys("a")
        marker = tcf.test_plan_marker(keys)
        anc = ancestor_run(50)
        details = {
            50: {
                "artifacts": [{"name": marker, "expired": False}],
                "jobs": full_leg_jobs(),
            }
        }
        carried, reasons = tcf.select_carry_forward(
            head_runs=[],
            head_keys=keys,
            ancestor_runs=[anc],
            ancestor_details=lambda rid: details[rid],
            repo=REPO,
            head_sha=HEAD_SHA,
        )
        expected_count = sum(len(v) for v in tcf.LEG_REQUIRED_FAMILIES.values())
        self.assertEqual(len(carried), expected_count)
        self.assertEqual(carried[("ubuntu-22.04", "specs")]["run_id"], 50)
        self.assertTrue(any("carried forward" in r for r in reasons))

    def test_never_masks_red_attempt_on_head(self):
        keys = make_keys("a")
        marker = tcf.test_plan_marker(keys)
        head_red = [{"id": 99, "status": "completed", "conclusion": "success", "attempts": ["failure"]}]
        carried, reasons = tcf.select_carry_forward(
            head_runs=head_red,
            head_keys=keys,
            ancestor_runs=[ancestor_run(50)],
            ancestor_details=lambda _rid: {
                "artifacts": [{"name": marker, "expired": False}],
                "jobs": full_leg_jobs(),
            },
            repo=REPO,
            head_sha=HEAD_SHA,
        )
        self.assertEqual(carried, {})
        self.assertTrue(any("refused" in r for r in reasons))

    def test_no_carry_forward_override_forces_fresh(self):
        keys = make_keys("a")
        marker = tcf.test_plan_marker(keys)
        carried, reasons = tcf.select_carry_forward(
            head_runs=[],
            head_keys=keys,
            ancestor_runs=[ancestor_run(50)],
            ancestor_details=lambda _rid: {
                "artifacts": [{"name": marker, "expired": False}],
                "jobs": full_leg_jobs(),
            },
            repo=REPO,
            head_sha=HEAD_SHA,
            no_carry_forward=True,
        )
        self.assertEqual(carried, {})
        self.assertTrue(any("no_carry_forward=true" in r for r in reasons))

    def test_rejects_forks_prs_targeted_and_untrusted_branches(self):
        keys = make_keys("a")
        marker = tcf.test_plan_marker(keys)
        bad_ancestors = [
            ancestor_run(10, head_repository="evil/deno"),
            ancestor_run(11, event="pull_request"),
            ancestor_run(12, branch="feat/untrusted"),
            ancestor_run(13, event="workflow_dispatch", display_title="denext tests (targeted: unit on linux)"),
            ancestor_run(14, attempts=["failure"]),
            ancestor_run(15, conclusion="failure"),
        ]
        carried, _ = tcf.select_carry_forward(
            head_runs=[],
            head_keys=keys,
            ancestor_runs=bad_ancestors,
            ancestor_details=lambda _rid: {
                "artifacts": [{"name": marker, "expired": False}],
                "jobs": full_leg_jobs(),
            },
            repo=REPO,
            head_sha=HEAD_SHA,
        )
        self.assertEqual(carried, {})

    def test_only_carries_forward_unchanged_families(self):
        anc_keys = make_keys("a")
        head_keys = dict(anc_keys)
        head_keys["lean"] = "f" * 16  # lean changed; everything else unchanged
        marker = tcf.test_plan_marker(anc_keys)
        carried, _ = tcf.select_carry_forward(
            head_runs=[],
            head_keys=head_keys,
            ancestor_runs=[ancestor_run(50)],
            ancestor_details=lambda _rid: {
                "artifacts": [{"name": marker, "expired": False}],
                "jobs": full_leg_jobs(),
            },
            repo=REPO,
            head_sha=HEAD_SHA,
        )
        self.assertNotIn(("ubuntu-22.04", "lean"), carried)
        self.assertIn(("ubuntu-22.04", "node"), carried)
        self.assertIn(("macos-15", "specs"), carried)


if __name__ == "__main__":
    unittest.main()
