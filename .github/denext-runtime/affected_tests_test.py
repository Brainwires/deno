#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Tests for affected_tests.py (PR & feature-push affected-test selector)."""

import importlib.util
import io
import json
import os
import unittest
from contextlib import redirect_stdout

HERE = os.path.dirname(os.path.abspath(__file__))
WORKFLOWS = os.path.join(HERE, "..", "workflows")

spec = importlib.util.spec_from_file_location(
    "affected_tests", os.path.join(HERE, "affected_tests.py")
)
at = importlib.util.module_from_spec(spec)
spec.loader.exec_module(at)

SAMPLE_METADATA = {
    "workspace_members": [
        "deno_cli_desktop",
        "deno_framework_detect",
        "deno_desktop",
        "deno_desktop_update",
        "denort_desktop",
        "deno_node",
        "deno_node_crypto",
        "deno_webrtc",
        "deno_cli_parser",
        "deno_kernel_policy",
        "deno_supply_chain",
        "deno_core",
        "deno_runtime",
        "deno_lib",
        "deno",
        "bsdiff_helper",
    ],
    "packages": [
        {
            "id": "deno_framework_detect",
            "name": "deno_framework_detect",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "libs/framework_detect/Cargo.toml"
            ),
            "dependencies": [],
        },
        {
            "id": "deno_cli_desktop",
            "name": "deno_cli_desktop",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "cli/desktop/Cargo.toml"
            ),
            "dependencies": [
                {"name": "deno_framework_detect"},
                {"name": "deno_lib"},
            ],
        },
        {
            "id": "deno_desktop_update",
            "name": "deno_desktop_update",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "ext/desktop_update/Cargo.toml"
            ),
            "dependencies": [{"name": "deno_core"}],
        },
        {
            "id": "deno_desktop",
            "name": "deno_desktop",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "ext/desktop/Cargo.toml"
            ),
            "dependencies": [{"name": "deno_desktop_update"}],
        },
        {
            "id": "denort_desktop",
            "name": "denort_desktop",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "cli/rt_desktop/Cargo.toml"
            ),
            "dependencies": [{"name": "deno_desktop"}],
        },
        {
            "id": "deno_node_crypto",
            "name": "deno_node_crypto",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "ext/node_crypto/Cargo.toml"
            ),
            "dependencies": [],
        },
        {
            "id": "deno_node",
            "name": "deno_node",
            "manifest_path": os.path.join(at.REPO_ROOT, "ext/node/Cargo.toml"),
            "dependencies": [{"name": "deno_node_crypto"}],
        },
        {
            "id": "deno_webrtc",
            "name": "deno_webrtc",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "ext/webrtc/Cargo.toml"
            ),
            "dependencies": [],
        },
        {
            "id": "deno_cli_parser",
            "name": "deno_cli_parser",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "libs/cli_parser/Cargo.toml"
            ),
            "dependencies": [],
        },
        {
            "id": "deno_core",
            "name": "deno_core",
            "manifest_path": os.path.join(at.REPO_ROOT, "libs/core/Cargo.toml"),
            "dependencies": [],
        },
        {
            "id": "deno_runtime",
            "name": "deno_runtime",
            "manifest_path": os.path.join(at.REPO_ROOT, "runtime/Cargo.toml"),
            "dependencies": [
                {"name": "deno_core"},
                {"name": "deno_desktop"},
                {"name": "deno_node"},
                {"name": "deno_webrtc"},
            ],
        },
        {
            "id": "deno_kernel_policy",
            "name": "deno_kernel_policy",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "libs/kernel_policy/Cargo.toml"
            ),
            "dependencies": [],
        },
        {
            "id": "deno_lib",
            "name": "deno_lib",
            "manifest_path": os.path.join(at.REPO_ROOT, "cli/lib/Cargo.toml"),
            "dependencies": [
                {"name": "deno_runtime"},
                {"name": "deno_kernel_policy"},
            ],
        },
        {
            "id": "deno_supply_chain",
            "name": "deno_supply_chain",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "cli/supply_chain/Cargo.toml"
            ),
            "dependencies": [],
        },
        {
            "id": "deno",
            "name": "deno",
            "manifest_path": os.path.join(at.REPO_ROOT, "cli/Cargo.toml"),
            "dependencies": [
                {"name": "deno_lib"},
                {"name": "deno_cli_desktop"},
                {"name": "deno_cli_parser"},
                {"name": "deno_supply_chain"},
            ],
        },
        {
            "id": "bsdiff_helper",
            "name": "bsdiff_helper",
            "manifest_path": os.path.join(
                at.REPO_ROOT, "tools/bsdiff_helper/Cargo.toml"
            ),
            "dependencies": [],
        },
    ],
}

DIR_TO_PKG, REV_DEPS = at.parse_workspace_graph(SAMPLE_METADATA)


def classify(files, **kwargs):
    return at.classify_changes(
        files, dir_to_pkg=DIR_TO_PKG, rev_deps=REV_DEPS, **kwargs
    )


class ZeroRustFastPath(unittest.TestCase):
    def test_docs_and_audit_and_runtime_scripts_skip_os_legs(self):
        res = classify(
            [
                "DENEXT.md",
                "docs/fast_ci.md",
                ".cargo/audit.toml",
                ".github/denext-runtime/tag_gate.py",
                ".github/denext-runtime/affected_tests_test.py",
            ],
            ref="refs/heads/feat/docs",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "lint_only")
        self.assertFalse(res["run_os"])
        self.assertEqual(res["only"], "")
        self.assertFalse(res["run_lean_node"])
        self.assertFalse(res["run_wpt_webrtc"])
        self.assertFalse(res["run_webrtc_mdns"])


class ProtectedAndGlobalTriggers(unittest.TestCase):
    def test_protected_branches_and_full_always_run_all(self):
        for kwargs in (
            {"ref": "refs/heads/development-denext", "event": "push"},
            {"ref": "refs/heads/rel/denext-55", "event": "push"},
            {"ref": "refs/tags/denext-runtime-v3.0.0-denext.55", "event": "push"},
            {"ref": "refs/heads/feat/x", "event": "workflow_dispatch", "full": True},
            {"ref": "refs/heads/feat/x", "event": "workflow_dispatch", "full": False},
        ):
            res = classify(["DENEXT.md"], **kwargs)
            self.assertEqual(res["mode"], "all", kwargs)
            self.assertTrue(res["run_os"], kwargs)

    def test_global_trigger_files_force_all(self):
        for path in (
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "libs/core/runtime/jsruntime.rs",
            "libs/deno_v8/lib.rs",
            "runtime/worker.rs",
            "tests/util/lib/lib.rs",
            ".github/workflows/denext_tests.yml",
            ".github/workflows/denext_tests_os.yml",
            ".github/denext-tests/setup/action.yml",
        ):
            res = classify(
                [path, "DENEXT.md"],
                ref="refs/heads/feat/test",
                event="pull_request",
            )
            self.assertEqual(res["mode"], "all", path)
            self.assertIn(path, res["reason"])

    def test_empty_diff_fails_safe_to_all(self):
        res = classify([], ref="refs/heads/feat/x", event="push")
        self.assertEqual(res["mode"], "all")

    def test_broad_cli_change_fails_safe_to_all(self):
        res = classify(
            ["cli/tools/run/mod.rs"],
            ref="refs/heads/feat/run-fix",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "all")


class NarrowDomains(unittest.TestCase):
    def test_desktop_domain_uses_reverse_dep_closure(self):
        res = classify(
            ["ext/desktop_update/src/manifest.rs"],
            ref="refs/heads/feat/updater",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertTrue(res["run_os"])
        self.assertEqual(
            res["only"],
            "libs:deno_cli_desktop libs:deno_desktop libs:deno_desktop_update libs:denort_desktop",
        )
        self.assertFalse(res["run_lean_node"])
        self.assertFalse(res["run_wpt_webrtc"])

    def test_framework_detect_pulls_cli_desktop_via_reverse_deps(self):
        res = classify(
            ["libs/framework_detect/src/lib.rs"],
            ref="refs/heads/feat/fw",
            event="push",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(
            res["only"], "libs:deno_cli_desktop libs:deno_framework_detect"
        )

    def test_cli_desktop_only_tests_deno_cli_desktop(self):
        res = classify(
            ["cli/desktop/src/desktop.rs"],
            ref="refs/heads/feat/desktop-pkg",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(res["only"], "libs:deno_cli_desktop")

    def test_node_domain_runs_node_crates_suites_and_lean_spec(self):
        res = classify(
            ["ext/node_crypto/src/lib.rs", "tests/node_compat/config.jsonc"],
            ref="refs/heads/fix/node-crypto",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(
            res["only"],
            "libs:deno_node_crypto libs:deno_node unit_node node_compat specs:node specs:npm",
        )
        self.assertTrue(res["run_lean_node"])
        self.assertFalse(res["run_wpt_webrtc"])

    def test_webrtc_domain_enables_wpt_and_mdns(self):
        res = classify(
            ["ext/webrtc/src/lib.rs"],
            ref="refs/heads/fix/ice",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(res["only"], "libs:deno_webrtc unit:webrtc")
        self.assertTrue(res["run_wpt_webrtc"])
        self.assertTrue(res["run_webrtc_mdns"])
        self.assertFalse(res["run_lean_node"])

    def test_kernel_policy_domain_runs_policy_lib_and_sandbox_tests(self):
        res = classify(
            ["libs/kernel_policy/src/kernel_policy.rs"],
            ref="refs/heads/fix/kp",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(
            res["only"],
            "libs:deno_kernel_policy libs:deno_lib integration_sandbox specs:kernel_sandbox",
        )
        self.assertFalse(res["run_lean_node"])
        self.assertFalse(res["run_wpt_webrtc"])

    def test_supply_chain_domain_runs_supply_chain_and_npm_specs(self):
        res = classify(
            ["cli/supply_chain/src/jail.rs"],
            ref="refs/heads/fix/jail",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(
            res["only"],
            "libs:deno_supply_chain specs:npm specs:add specs:install",
        )
        self.assertFalse(res["run_lean_node"])
        self.assertFalse(res["run_wpt_webrtc"])

    def test_specs_category_filters_to_category(self):
        res = classify(
            ["tests/specs/kernel_sandbox/policy/config/__test__.jsonc"],
            ref="refs/heads/fix/ks-spec",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(res["only"], "specs:kernel_sandbox")

    def test_split_integration_test_selects_only_that_binary(self):
        res = classify(
            ["tests/integration/kernel_sandbox_tests.rs"],
            ref="refs/heads/fix/ks-pty",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(res["only"], "integration_sandbox")

        res_lsp = classify(
            ["tests/integration/lsp_tests.rs"],
            ref="refs/heads/fix/lsp",
            event="pull_request",
        )
        self.assertEqual(res_lsp["mode"], "narrow")
        self.assertEqual(res_lsp["only"], "integration_lsp")

    def test_leaf_crate_with_no_broad_dependents(self):
        res = classify(
            ["tools/bsdiff_helper/src/main.rs"],
            ref="refs/heads/fix/bsdiff",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(res["only"], "libs:bsdiff_helper")

    def test_crate_with_broad_dependent_falls_back_to_all(self):
        # deno_cli_parser is depended on by `deno`, so changing it outside an
        # explicit narrow domain fails safe to `all`.
        res = classify(
            ["libs/cli_parser/src/flags.rs"],
            ref="refs/heads/feat/flag",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "all")

    def test_mixed_docs_and_narrow_domain_runs_narrow(self):
        res = classify(
            ["DENEXT.md", "tests/integration/npm_tests.rs"],
            ref="refs/heads/fix/npm-it",
            event="pull_request",
        )
        self.assertEqual(res["mode"], "narrow")
        self.assertEqual(res["only"], "integration_pkg")


class CliAndWorkflowWiring(unittest.TestCase):
    def test_cli_json_output(self):
        out = io.StringIO()
        with redirect_stdout(out):
            code = at.main(
                [
                    "--files-json",
                    json.dumps(["DENEXT.md"]),
                    "--ref",
                    "refs/heads/feat/docs",
                    "--event",
                    "pull_request",
                    "--json",
                ],
                env={},
            )
        self.assertEqual(code, 0)
        parsed = json.loads(out.getvalue())
        self.assertEqual(parsed["mode"], "lint_only")
        self.assertFalse(parsed["run_os"])

    def test_every_integration_tests_file_is_mapped(self):
        integ_dir = os.path.join(at.REPO_ROOT, "tests", "integration")
        for fname in sorted(os.listdir(integ_dir)):
            if fname.endswith("_tests.rs") or fname == "jupyter_client.rs":
                rel = f"tests/integration/{fname}"
                self.assertIn(rel, at.INTEGRATION_FILE_TO_TARGET, rel)

    def test_workflow_wires_affected_tests(self):
        with open(
            os.path.join(WORKFLOWS, "denext_tests.yml"), encoding="utf-8"
        ) as f:
            wf = f.read()
        self.assertIn("affected_tests.py", wf)
        self.assertIn("affected_tests_test.py", wf)
        self.assertIn("affected_only", wf)
        self.assertIn("run_os", wf)


if __name__ == "__main__":
    unittest.main()
