#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Build and stage prebuilt debug test harness binaries for denext_tests_os.yml.

Runs `cargo test --locked --no-run --message-format=json` once in the OS leg's
`build` job for every test harness binary that leg's `test` shards execute, and
stages:
  <out>/deno[.exe], denort[.exe], test_server[.exe]
  <out>/[lib]test_ffi.{so,dylib,dll}
  <out>/deps/test-<target>[.exe]

Unpacking `<out>` into `target/debug/` places every test harness executable in
`target/debug/deps/`, so `test_util::target_dir()` resolves `target/debug/`
automatically and downstream test shards run the prebuilt binaries directly
without Cargo, rustup, V8, or `Swatinem/rust-cache`.
"""

import argparse
import json
import os
import shutil
import stat
import subprocess
import sys

INTEGRATION_TARGETS = (
    "integration_sandbox",
    "integration_lsp",
    "integration_runtime",
    "integration_pkg",
    "integration_tools",
)

SUITE_TARGETS = {
    "unit": [("unit_tests", "unit")],
    "unit_node": [("unit_node_tests", "unit_node")],
    "specs": [("specs_tests", "specs")],
    "node_compat": [("node_compat_tests", "node_compat")],
    "integration": [("integration_tests", t) for t in INTEGRATION_TARGETS],
    **{t: [("integration_tests", t)] for t in INTEGRATION_TARGETS},
}


def required_targets(
    os_name,
    libs_only=False,
    libs_and_unit=False,
    node_suites=False,
    targeted_matrix_json="",
):
    """Return ordered deduplicated list of (package, test_target) pairs to build."""
    pairs = []

    def add(pkg, target):
        pair = (pkg, target)
        if pair not in pairs:
            pairs.append(pair)

    if targeted_matrix_json:
        matrix = json.loads(targeted_matrix_json)
        for entry in matrix:
            suite = entry.get("suite", "")
            for pkg, target in SUITE_TARGETS.get(suite, []):
                add(pkg, target)
        return pairs

    if libs_only:
        if node_suites:
            add("unit_node_tests", "unit_node")
            add("node_compat_tests", "node_compat")
        return pairs

    if libs_and_unit:
        add("unit_tests", "unit")
        if node_suites:
            add("unit_node_tests", "unit_node")
            add("node_compat_tests", "node_compat")
        return pairs

    # Full legs: ubuntu-22.04, macos-15, windows-2022
    add("unit_tests", "unit")
    add("specs_tests", "specs")
    if os_name == "ubuntu-22.04" or node_suites:
        add("unit_node_tests", "unit_node")
        add("node_compat_tests", "node_compat")
    if os_name == "macos-15":
        add("integration_tests", "integration_sandbox")
    elif os_name == "ubuntu-22.04":
        for t in INTEGRATION_TARGETS:
            add("integration_tests", t)
    return pairs


def cargo_test_commands(pairs):
    """Group (package, test_target) pairs into `cargo test --no-run` invocations.

    Cargo does not accept `--test <name>` across multiple `-p <pkg>` flags in a
    single command, so emit one invocation per package preserving target order.
    """
    by_pkg = {}
    order = []
    for pkg, target in pairs:
        if pkg not in by_pkg:
            by_pkg[pkg] = []
            order.append(pkg)
        if target not in by_pkg[pkg]:
            by_pkg[pkg].append(target)
    cmds = []
    for pkg in order:
        cmd = [
            "cargo",
            "test",
            "--locked",
            "--no-run",
            "--message-format=json",
            "-p",
            pkg,
        ]
        for t in by_pkg[pkg]:
            cmd.extend(["--test", t])
        cmds.append((pkg, by_pkg[pkg], cmd))
    return cmds


def parse_test_executables(stdout_text, expected_targets):
    """Extract {target_name: executable_path} from Cargo JSON messages."""
    found = {}
    wanted = set(expected_targets)
    for line in stdout_text.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if msg.get("reason") != "compiler-artifact":
            continue
        exe = msg.get("executable")
        if not exe:
            continue
        target = msg.get("target") or {}
        name = target.get("name", "")
        kinds = target.get("kind") or []
        if "test" in kinds and name in wanted:
            found[name] = exe
    return found


def ffi_lib_name(runner_os):
    if runner_os == "Windows":
        return "test_ffi.dll"
    if runner_os == "macOS":
        return "libtest_ffi.dylib"
    return "libtest_ffi.so"


def copy_executable(src, dst, is_windows):
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copy2(src, dst)
    if not is_windows:
        mode = os.stat(dst).st_mode
        os.chmod(dst, mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def stage_core_binaries(target_dir, out_dir, runner_os, require_ffi=True):
    is_windows = runner_os == "Windows"
    ext = ".exe" if is_windows else ""
    os.makedirs(out_dir, exist_ok=True)
    for name in ("deno", "denort", "test_server"):
        src = os.path.join(target_dir, f"{name}{ext}")
        if not os.path.isfile(src):
            raise FileNotFoundError(f"missing core binary: {src}")
        copy_executable(src, os.path.join(out_dir, f"{name}{ext}"), is_windows)
    ffi_name = ffi_lib_name(runner_os)
    ffi_src = os.path.join(target_dir, ffi_name)
    if os.path.isfile(ffi_src):
        shutil.copy2(ffi_src, os.path.join(out_dir, ffi_name))
    elif require_ffi:
        raise FileNotFoundError(f"missing test_ffi library: {ffi_src}")


def build_and_stage(args):
    pairs = required_targets(
        os_name=args.os,
        libs_only=args.libs_only == "true",
        libs_and_unit=args.libs_and_unit == "true",
        node_suites=args.node_suites == "true",
        targeted_matrix_json=args.matrix or "",
    )
    is_windows = args.runner_os == "Windows"
    ext = ".exe" if is_windows else ""
    stage_core_binaries(
        args.target_dir,
        args.out_dir,
        args.runner_os,
        require_ffi=args.require_ffi == "true",
    )
    if not pairs:
        print("pack_test_bins: no test harness binaries required for this leg")
        return 0
    deps_dir = os.path.join(args.out_dir, "deps")
    os.makedirs(deps_dir, exist_ok=True)
    for pkg, targets, cmd in cargo_test_commands(pairs):
        print(f"pack_test_bins: running {' '.join(cmd)}", flush=True)
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, text=True)
        if proc.returncode != 0:
            print(
                f"::error::pack_test_bins: command failed ({proc.returncode}): {' '.join(cmd)}",
                file=sys.stderr,
            )
            return proc.returncode
        found = parse_test_executables(proc.stdout, targets)
        missing = [t for t in targets if t not in found]
        if missing:
            print(
                f"::error::pack_test_bins: cargo produced no test executable for {pkg}: {', '.join(missing)}",
                file=sys.stderr,
            )
            return 1
        for t in targets:
            src = found[t]
            dst = os.path.join(deps_dir, f"test-{t}{ext}")
            copy_executable(src, dst, is_windows)
            print(f"pack_test_bins: staged {dst} <- {src}", flush=True)
    return 0


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--os", required=True)
    p.add_argument("--runner-os", required=True)
    p.add_argument("--target-dir", default="target/debug")
    p.add_argument("--out-dir", default="out")
    p.add_argument("--libs-only", default="false")
    p.add_argument("--libs-and-unit", default="false")
    p.add_argument("--node-suites", default="false")
    p.add_argument("--matrix", default="")
    p.add_argument("--require-ffi", default="true")
    return build_and_stage(p.parse_args(argv))


if __name__ == "__main__":
    sys.exit(main())
