#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Tests for pack_test_bins.py."""

import importlib.util
import json
import os
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location(
    "pack_test_bins", os.path.join(HERE, "pack_test_bins.py")
)
ptb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ptb)


class RequiredTargets(unittest.TestCase):
    def test_linux_full_leg(self):
        pairs = ptb.required_targets("ubuntu-22.04")
        self.assertEqual(
            pairs,
            [
                ("unit_tests", "unit"),
                ("specs_tests", "specs"),
                ("unit_node_tests", "unit_node"),
                ("node_compat_tests", "node_compat"),
                ("integration_tests", "integration_sandbox"),
                ("integration_tests", "integration_lsp"),
                ("integration_tests", "integration_runtime"),
                ("integration_tests", "integration_pkg"),
                ("integration_tests", "integration_tools"),
            ],
        )

    def test_macos_arm_full_leg_only_builds_sandbox_integration(self):
        pairs = ptb.required_targets("macos-15", node_suites=True)
        self.assertEqual(
            pairs,
            [
                ("unit_tests", "unit"),
                ("specs_tests", "specs"),
                ("unit_node_tests", "unit_node"),
                ("node_compat_tests", "node_compat"),
                ("integration_tests", "integration_sandbox"),
            ],
        )

    def test_windows_x64_full_leg(self):
        pairs = ptb.required_targets("windows-2022", node_suites=True)
        self.assertEqual(
            pairs,
            [
                ("unit_tests", "unit"),
                ("specs_tests", "specs"),
                ("unit_node_tests", "unit_node"),
                ("node_compat_tests", "node_compat"),
            ],
        )

    def test_libs_only_with_and_without_node_suites(self):
        self.assertEqual(
            ptb.required_targets("ubuntu-22.04-arm", libs_only=True), []
        )
        self.assertEqual(
            ptb.required_targets(
                "macos-15-intel", libs_only=True, node_suites=True
            ),
            [
                ("unit_node_tests", "unit_node"),
                ("node_compat_tests", "node_compat"),
            ],
        )

    def test_libs_and_unit_windows_arm(self):
        self.assertEqual(
            ptb.required_targets(
                "windows-11-arm", libs_and_unit=True, node_suites=True
            ),
            [
                ("unit_tests", "unit"),
                ("unit_node_tests", "unit_node"),
                ("node_compat_tests", "node_compat"),
            ],
        )

    def test_targeted_matrix_only_builds_requested_suites(self):
        matrix = json.dumps(
            [
                {"suite": "integration_sandbox"},
                {"suite": "specs"},
                {"suite": "specs"},
            ]
        )
        self.assertEqual(
            ptb.required_targets("ubuntu-22.04", targeted_matrix_json=matrix),
            [
                ("integration_tests", "integration_sandbox"),
                ("specs_tests", "specs"),
            ],
        )

    def test_targeted_integration_whole_builds_all_five_split_binaries(self):
        matrix = json.dumps([{"suite": "integration"}])
        self.assertEqual(
            ptb.required_targets("ubuntu-22.04", targeted_matrix_json=matrix),
            [("integration_tests", t) for t in ptb.INTEGRATION_TARGETS],
        )


class CargoParsingAndStaging(unittest.TestCase):
    def test_cargo_test_commands_groups_by_package(self):
        cmds = ptb.cargo_test_commands(
            [
                ("unit_tests", "unit"),
                ("integration_tests", "integration_sandbox"),
                ("integration_tests", "integration_lsp"),
            ]
        )
        self.assertEqual(len(cmds), 2)
        self.assertEqual(cmds[0][0], "unit_tests")
        self.assertEqual(
            cmds[0][2],
            [
                "cargo",
                "test",
                "--locked",
                "--no-run",
                "--message-format=json",
                "-p",
                "unit_tests",
                "--test",
                "unit",
            ],
        )
        self.assertEqual(
            cmds[1][2],
            [
                "cargo",
                "test",
                "--locked",
                "--no-run",
                "--message-format=json",
                "-p",
                "integration_tests",
                "--test",
                "integration_sandbox",
                "--test",
                "integration_lsp",
            ],
        )

    def test_parse_test_executables_filters_test_targets(self):
        lines = [
            "not json",
            json.dumps(
                {
                    "reason": "compiler-artifact",
                    "target": {"name": "deno", "kind": ["bin"]},
                    "executable": "/tmp/deno",
                }
            ),
            json.dumps(
                {
                    "reason": "compiler-artifact",
                    "target": {"name": "integration_sandbox", "kind": ["test"]},
                    "executable": "/tmp/deps/integration_sandbox-abc123",
                }
            ),
            json.dumps(
                {
                    "reason": "compiler-artifact",
                    "target": {"name": "other_test", "kind": ["test"]},
                    "executable": "/tmp/deps/other_test-999",
                }
            ),
        ]
        found = ptb.parse_test_executables(
            "\n".join(lines), ["integration_sandbox"]
        )
        self.assertEqual(
            found, {"integration_sandbox": "/tmp/deps/integration_sandbox-abc123"}
        )

    def test_stage_core_binaries_and_ffi(self):
        with tempfile.TemporaryDirectory() as tmp:
            tdir = os.path.join(tmp, "target")
            odir = os.path.join(tmp, "out")
            os.makedirs(tdir)
            for name in ("deno", "denort", "test_server", "libtest_ffi.so"):
                with open(os.path.join(tdir, name), "wb") as f:
                    f.write(b"bin")
            ptb.stage_core_binaries(tdir, odir, "Linux", require_ffi=True)
            for name in ("deno", "denort", "test_server", "libtest_ffi.so"):
                self.assertTrue(os.path.isfile(os.path.join(odir, name)), name)

    def test_ffi_lib_name_per_os(self):
        self.assertEqual(ptb.ffi_lib_name("Linux"), "libtest_ffi.so")
        self.assertEqual(ptb.ffi_lib_name("macOS"), "libtest_ffi.dylib")
        self.assertEqual(ptb.ffi_lib_name("Windows"), "test_ffi.dll")


if __name__ == "__main__":
    unittest.main()
