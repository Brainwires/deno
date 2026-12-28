#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Affected-test classifier for PRs and feature-branch pushes in denext_tests.yml.

Computes the changed files (`git diff --name-only <base>...HEAD`) and the
workspace reverse-dependency closure (`cargo metadata --no-deps --format-version 1`)
and classifies the change into one of three modes:

- `mode=lint_only` (`run_os=false`): only documentation (`*.md`, `docs/**`,
  `doc/**`), `.cargo/audit.toml`, or `.github/denext-runtime/*.py` changed.
  Skips OS `build`/`libs`/`test` legs; runs `lint` and `cargo-audit` only.
- `mode=narrow` (`run_os=true`, `only=<targeted items>`): every changed file
  belongs to one or more isolated domains (desktop, node, webrtc, a specific
  `tests/specs/<cat>/**` category, a specific split `tests/integration/*_tests.rs`
  binary, or a leaf workspace crate whose reverse-dependency closure does not
  reach core/runtime/cli).
- `mode=all` (`run_os=true`, `only=`): fail-safe default for global triggers
  (`Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/config.toml`,
  `libs/core/**`, `libs/deno_v8/**`, `runtime/**`, `tests/util/**`,
  `.github/workflows/denext_tests*.yml`, `.github/denext-tests/**`), protected
  branches (`development-denext`, `main`, `rel/**`, tags), `full=true`
  dispatches, empty/unreadable diffs, or any unrecognized/broad file.

Usage:
  python3 -I .github/denext-runtime/affected_tests.py --base <ref>
  python3 -I .github/denext-runtime/affected_tests.py --files-json '["DENEXT.md"]'
"""

import argparse
import importlib.util
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.dirname(os.path.dirname(HERE))

_tt_spec = importlib.util.spec_from_file_location(
    "targeted_tests", os.path.join(HERE, "targeted_tests.py")
)
_tt = importlib.util.module_from_spec(_tt_spec)
_tt_spec.loader.exec_module(_tt)

ALL_LIB_CRATES = set(_tt.LIB_CRATES) | set(_tt.CORE_LIB_CRATES)

# Branches/events that ALWAYS run the full matrix (zero reduction on release
# and main branches).
PROTECTED_REF_PREFIXES = ("refs/heads/rel/", "refs/tags/")
PROTECTED_REFS = ("refs/heads/development-denext", "refs/heads/main")

# Paths that ALWAYS force `mode=all`.
GLOBAL_EXACT_PATHS = {
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/config.toml",
    ".github/workflows/denext_tests.yml",
    ".github/workflows/denext_tests_os.yml",
}
GLOBAL_PREFIXES = (
    "libs/core/",
    "libs/deno_v8/",
    "runtime/",
    "tests/util/",
    ".github/denext-tests/",
)

# Crates whose reverse-dep impact is too broad for generic leaf-crate narrowing.
BROAD_CRATES = {
    "deno",
    "deno_cli_core",
    "deno_core",
    "deno_lib",
    "deno_runtime",
    "deno_snapshots",
    "deno_uv_compat",
    "deno_v8",
    "denort",
    "serde_v8",
    "deno_ops",
}

# Desktop-domain paths and crates.
DESKTOP_PREFIXES = (
    "cli/rt_desktop/",
    "cli/desktop/",
    "ext/desktop/",
    "ext/desktop_api/",
    "ext/desktop_system_stats/",
    "ext/desktop_update/",
    "ext/desktop_webview/",
    "libs/framework_detect/",
    "cli/tools/appimage_runtime/",
)
DESKTOP_EXACT_PATHS = {
    "cli/tools/desktop.rs",
    "cli/laufey_sums.lock",
}
DESKTOP_CRATES = {
    "deno_cli_desktop",
    "deno_framework_detect",
    "deno_desktop",
    "deno_desktop_api",
    "deno_desktop_system_stats",
    "deno_desktop_update",
    "deno_desktop_webview",
    "denort_desktop",
}

# Node-domain paths and crates.
NODE_PREFIXES = (
    "ext/node/",
    "ext/node_crypto/",
    "ext/node_fs/",
    "ext/node_http/",
    "ext/node_net/",
    "ext/node_perf/",
    "ext/node_sqlite/",
    "ext/node_streams/",
    "ext/node_tls/",
    "ext/node_vm/",
    "ext/node_wasi/",
    "ext/node_zlib/",
    "libs/node_resolver/",
    "libs/node_shim/",
    "tests/node_compat/",
    "tests/unit_node/",
    "tests/lean_node_specs/",
)
NODE_CRATES = {
    "deno_node",
    "deno_node_crypto",
    "deno_node_fs",
    "deno_node_http",
    "deno_node_net",
    "deno_node_perf",
    "deno_node_sqlite",
    "deno_node_streams",
    "deno_node_tls",
    "deno_node_vm",
    "deno_node_wasi",
    "deno_node_zlib",
    "node_resolver",
    "node_shim",
}

# WebRTC-domain paths.
WEBRTC_PREFIXES = (
    "ext/webrtc/",
    "tests/wpt/runner/expectations/webrtc",
)

# Kernel-policy domain paths (extracted from cli/lib into libs/kernel_policy).
KERNEL_POLICY_PREFIXES = ("libs/kernel_policy/",)

# Supply-chain domain paths (extracted from cli into cli/supply_chain).
SUPPLY_CHAIN_PREFIXES = ("cli/supply_chain/",)
SUPPLY_CHAIN_EXACT_PATHS = {"cli/core/src/supply_chain.rs"}

# Split CLI subcommand crate domains -> minimal targeted test items.
CLI_SUBCOMMAND_DOMAINS = (
    (
        "cli/lsp/",
        "cli_lsp",
        ("libs:deno_cli_lsp", "integration_lsp"),
    ),
    (
        "cli/pkg/",
        "cli_pkg",
        (
            "libs:deno_cli_pkg",
            "integration_pkg",
            "specs:add",
            "specs:install",
            "specs:npm",
            "specs:publish",
            "specs:x",
        ),
    ),
    (
        "cli/bundle/",
        "cli_bundle",
        (
            "libs:deno_cli_bundle",
            "integration_tools",
            "specs:bundle",
            "specs:compile",
            "specs:transpile",
        ),
    ),
    (
        "cli/quality/",
        "cli_quality",
        (
            "libs:deno_cli_quality",
            "libs:deno_cli_lsp",
            "integration_tools",
            "specs:check",
            "specs:doc",
            "specs:fmt",
            "specs:lint",
        ),
    ),
    (
        "cli/test/",
        "cli_test",
        (
            "libs:deno_cli_test",
            "libs:deno_cli_lsp",
            "libs:deno_cli_repl",
            "integration_tools",
            "specs:bench",
            "specs:coverage",
            "specs:test",
        ),
    ),
    (
        "cli/repl/",
        "cli_repl",
        (
            "libs:deno_cli_repl",
            "integration_tools",
            "specs:jupyter",
            "specs:repl",
        ),
    ),
    (
        "cli/ops_tools/",
        "cli_ops",
        (
            "libs:deno_cli_ops",
            "libs:deno_cli_lsp",
            "integration_runtime",
            "integration_tools",
            "specs:clean",
            "specs:info",
            "specs:init",
            "specs:run",
            "specs:serve",
            "specs:task",
        ),
    ),
)

# Split integration test file -> binary target name.
INTEGRATION_FILE_TO_TARGET = {
    "tests/integration/kernel_sandbox_tests.rs": "integration_sandbox",
    "tests/integration/integration_sandbox.rs": "integration_sandbox",
    "tests/integration/lsp_tests.rs": "integration_lsp",
    "tests/integration/lsp_tsgo_tests.rs": "integration_lsp",
    "tests/integration/integration_lsp.rs": "integration_lsp",
    "tests/integration/eval_tests.rs": "integration_runtime",
    "tests/integration/ffi_tests.rs": "integration_runtime",
    "tests/integration/napi_tests.rs": "integration_runtime",
    "tests/integration/run_tests.rs": "integration_runtime",
    "tests/integration/serve_tests.rs": "integration_runtime",
    "tests/integration/shared_library_tests.rs": "integration_runtime",
    "tests/integration/sqlite_extension_tests.rs": "integration_runtime",
    "tests/integration/watcher_tests.rs": "integration_runtime",
    "tests/integration/integration_runtime.rs": "integration_runtime",
    "tests/integration/cache_tests.rs": "integration_pkg",
    "tests/integration/install_tests.rs": "integration_pkg",
    "tests/integration/jsr_tests.rs": "integration_pkg",
    "tests/integration/npm_tests.rs": "integration_pkg",
    "tests/integration/pm_tests.rs": "integration_pkg",
    "tests/integration/publish_tests.rs": "integration_pkg",
    "tests/integration/upgrade_tests.rs": "integration_pkg",
    "tests/integration/integration_pkg.rs": "integration_pkg",
    "tests/integration/bench_tests.rs": "integration_tools",
    "tests/integration/bump_version_tests.rs": "integration_tools",
    "tests/integration/bundle_tests.rs": "integration_tools",
    "tests/integration/check_tests.rs": "integration_tools",
    "tests/integration/compile_tests.rs": "integration_tools",
    "tests/integration/coverage_tests.rs": "integration_tools",
    "tests/integration/flags_tests.rs": "integration_tools",
    "tests/integration/fmt_tests.rs": "integration_tools",
    "tests/integration/init_tests.rs": "integration_tools",
    "tests/integration/jupyter_client.rs": "integration_tools",
    "tests/integration/jupyter_tests.rs": "integration_tools",
    "tests/integration/lint_tests.rs": "integration_tools",
    "tests/integration/repl_tests.rs": "integration_tools",
    "tests/integration/task_tests.rs": "integration_tools",
    "tests/integration/test_tests.rs": "integration_tools",
    "tests/integration/integration_tools.rs": "integration_tools",
}


def normalize_path(path):
    p = path.strip().replace("\\", "/")
    while p.startswith("./"):
        p = p[2:]
    return p


def is_protected_run(ref="", event="", full=False):
    if full:
        return True
    if event == "workflow_dispatch":
        return True
    if ref in PROTECTED_REFS:
        return True
    return any(ref.startswith(prefix) for prefix in PROTECTED_REF_PREFIXES)


def is_global_trigger(path):
    if path in GLOBAL_EXACT_PATHS:
        return True
    return any(path.startswith(prefix) for prefix in GLOBAL_PREFIXES)


def is_lint_only_file(path):
    if path == ".cargo/audit.toml":
        return True
    if path.endswith(".md"):
        return True
    if path.startswith("docs/") or path.startswith("doc/"):
        return True
    if (
        path.startswith(".github/denext-runtime/")
        and path.endswith(".py")
        and "/" not in path[len(".github/denext-runtime/") :]
    ):
        return True
    return False


def parse_workspace_graph(metadata, repo_root=REPO_ROOT):
    """Build (dir_to_pkg, rev_deps) from `cargo metadata --no-deps --format-version 1`.

    `dir_to_pkg`: list of (rel_dir_prefix, package_name) sorted longest-first.
    `rev_deps`: dict[pkg_name -> set[direct_dependent_pkg_name]].
    """
    root_norm = os.path.abspath(repo_root).replace("\\", "/").rstrip("/")
    workspace_members = set(metadata.get("workspace_members") or [])
    id_to_name = {}
    dir_to_pkg = []
    for pkg in metadata.get("packages") or []:
        if workspace_members and pkg.get("id") not in workspace_members:
            continue
        name = pkg["name"]
        id_to_name[pkg["id"]] = name
        manifest = os.path.abspath(pkg["manifest_path"]).replace("\\", "/")
        pkg_dir = os.path.dirname(manifest)
        if pkg_dir == root_norm:
            rel_dir = ""
        elif pkg_dir.startswith(root_norm + "/"):
            rel_dir = pkg_dir[len(root_norm) + 1 :] + "/"
        else:
            # Fallback for synthetic metadata in unit tests with relative paths.
            raw_dir = os.path.dirname(pkg["manifest_path"].replace("\\", "/"))
            rel_dir = raw_dir.rstrip("/") + "/" if raw_dir else ""
        if rel_dir:
            dir_to_pkg.append((rel_dir, name))
    dir_to_pkg.sort(key=lambda item: len(item[0]), reverse=True)

    names = set(id_to_name.values())
    rev_deps = {name: set() for name in names}
    for pkg in metadata.get("packages") or []:
        if workspace_members and pkg.get("id") not in workspace_members:
            continue
        src = pkg["name"]
        for dep in pkg.get("dependencies") or []:
            dep_name = dep.get("name")
            if dep_name in rev_deps and dep_name != src:
                rev_deps[dep_name].add(src)
    return dir_to_pkg, rev_deps


def crate_for_path(path, dir_to_pkg):
    for prefix, name in dir_to_pkg:
        if path.startswith(prefix):
            return name
    return None


def reverse_closure(seed_crates, rev_deps):
    visited = set()
    stack = list(seed_crates)
    while stack:
        cur = stack.pop()
        if cur in visited:
            continue
        visited.add(cur)
        for nxt in rev_deps.get(cur, ()):
            if nxt not in visited:
                stack.append(nxt)
    return visited


def classify_changes(
    changed_files,
    dir_to_pkg=None,
    rev_deps=None,
    ref="",
    event="",
    full=False,
):
    """Return a dict with keys:
      mode: 'all' | 'lint_only' | 'narrow'
      run_os: bool
      only: str (space-separated targeted_tests.py items when mode == 'narrow')
      run_lean_node: bool
      run_wpt_webrtc: bool
      run_webrtc_mdns: bool
      reason: str
    """
    dir_to_pkg = dir_to_pkg or []
    rev_deps = rev_deps or {}

    def full_result(reason):
        return {
            "mode": "all",
            "run_os": True,
            "only": "",
            "run_lean_node": True,
            "run_wpt_webrtc": True,
            "run_webrtc_mdns": True,
            "reason": reason,
        }

    if is_protected_run(ref=ref, event=event, full=full):
        return full_result(
            f"protected or full run (ref={ref or '<empty>'}, event={event or '<empty>'}, full={full})"
        )

    files = [normalize_path(f) for f in changed_files if f and f.strip()]
    if not files:
        return full_result("empty changed-file list (fail-safe full run)")

    for path in files:
        if is_global_trigger(path):
            return full_result(f"global trigger changed: {path}")

    if all(is_lint_only_file(path) for path in files):
        return {
            "mode": "lint_only",
            "run_os": False,
            "only": "",
            "run_lean_node": False,
            "run_wpt_webrtc": False,
            "run_webrtc_mdns": False,
            "reason": f"docs/audit/runtime-scripts only ({len(files)} file(s))",
        }

    items = []
    domains = []
    run_lean_node = False
    run_wpt_webrtc = False
    run_webrtc_mdns = False

    def add_item(item):
        if item not in items:
            items.append(item)

    def add_domain(name):
        if name not in domains:
            domains.append(name)

    for path in files:
        if is_lint_only_file(path):
            continue

        # 1. Desktop domain
        if path in DESKTOP_EXACT_PATHS or any(
            path.startswith(p) for p in DESKTOP_PREFIXES
        ):
            add_domain("desktop")
            crate = crate_for_path(path, dir_to_pkg)
            if crate:
                closure = reverse_closure({crate}, rev_deps)
                matched = sorted(c for c in closure if c in DESKTOP_CRATES)
                for c in matched:
                    if c in ALL_LIB_CRATES:
                        add_item(f"libs:{c}")
                if not matched:
                    for c in sorted(DESKTOP_CRATES):
                        if c in ALL_LIB_CRATES:
                            add_item(f"libs:{c}")
            else:
                add_item("libs:deno_cli_desktop")
            continue

        # 2. Node domain
        if any(path.startswith(p) for p in NODE_PREFIXES):
            add_domain("node")
            run_lean_node = True
            crate = crate_for_path(path, dir_to_pkg)
            if crate and crate in ALL_LIB_CRATES:
                add_item(f"libs:{crate}")
                for dep in sorted(reverse_closure({crate}, rev_deps)):
                    if dep in NODE_CRATES and dep in ALL_LIB_CRATES:
                        add_item(f"libs:{dep}")
            add_item("unit_node")
            add_item("node_compat")
            add_item("specs:node")
            add_item("specs:npm")
            continue

        # 3. WebRTC domain
        if any(path.startswith(p) for p in WEBRTC_PREFIXES):
            add_domain("webrtc")
            run_wpt_webrtc = True
            run_webrtc_mdns = True
            add_item("libs:deno_webrtc")
            add_item("unit:webrtc")
            continue

        # 3b. Kernel-policy domain
        if any(path.startswith(p) for p in KERNEL_POLICY_PREFIXES):
            add_domain("kernel_policy")
            add_item("libs:deno_kernel_policy")
            add_item("libs:deno_lib")
            add_item("integration_sandbox")
            add_item("specs:kernel_sandbox")
            continue

        # 3c. Supply-chain domain
        if path in SUPPLY_CHAIN_EXACT_PATHS or any(
            path.startswith(p) for p in SUPPLY_CHAIN_PREFIXES
        ):
            add_domain("supply_chain")
            add_item("libs:deno_supply_chain")
            add_item("specs:npm")
            add_item("specs:add")
            add_item("specs:install")
            continue

        # 3d. Split CLI subcommand crate domains
        matched_cli_domain = False
        for prefix, domain_name, domain_items in CLI_SUBCOMMAND_DOMAINS:
            if path.startswith(prefix):
                add_domain(domain_name)
                for item in domain_items:
                    add_item(item)
                matched_cli_domain = True
                break
        if matched_cli_domain:
            continue

        # 4. Specs category
        if path.startswith("tests/specs/"):
            rest = path[len("tests/specs/") :]
            if "/" in rest:
                cat = rest.split("/", 1)[0]
                add_domain(f"specs:{cat}")
                add_item(f"specs:{cat}")
            else:
                add_domain("specs")
                add_item("specs")
            continue

        # 5. Split integration test file
        if path in INTEGRATION_FILE_TO_TARGET:
            target = INTEGRATION_FILE_TO_TARGET[path]
            add_domain(target)
            add_item(target)
            continue
        if path.startswith("tests/integration/"):
            add_domain("integration")
            add_item("integration")
            continue

        # 6. Unit test files directly
        if path.startswith("tests/unit/"):
            add_domain("unit")
            add_item("unit")
            continue

        # 7. Isolated leaf workspace crate (via cargo metadata reverse-dep closure)
        crate = crate_for_path(path, dir_to_pkg)
        if crate:
            closure = reverse_closure({crate}, rev_deps)
            if not (closure & BROAD_CRATES):
                lib_targets = sorted(c for c in closure if c in ALL_LIB_CRATES)
                if lib_targets:
                    add_domain(f"crate:{crate}")
                    for c in lib_targets:
                        add_item(f"libs:{c}")
                    continue

        # Anything else (broad crate, core CLI file, unknown config/script): fail safe!
        return full_result(f"broad or unmapped change: {path}")

    if not items:
        return full_result("no narrow test items derived (fail-safe full run)")

    # Validate our generated `only` string with targeted_tests.py so a malformed
    # or over-limit filter can never break the workflow.
    only_str = " ".join(items)
    try:
        _tt.parse_only(only_str)
    except _tt.Invalid as exc:
        return full_result(f"narrow selector exceeded limits ({exc}); falling back to full")

    return {
        "mode": "narrow",
        "run_os": True,
        "only": only_str,
        "run_lean_node": run_lean_node,
        "run_wpt_webrtc": run_wpt_webrtc,
        "run_webrtc_mdns": run_webrtc_mdns,
        "reason": f"narrow domains ({', '.join(domains)})",
    }


def git_changed_files(base_ref, cwd=REPO_ROOT):
    proc = subprocess.run(
        ["git", "diff", "--name-only", f"{base_ref}...HEAD"],
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"git diff failed: {proc.stderr.strip()}")
    return [line for line in proc.stdout.splitlines() if line.strip()]


def load_cargo_metadata(cwd=REPO_ROOT):
    proc = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"cargo metadata failed: {proc.stderr.strip()}")
    return json.loads(proc.stdout)


def format_github_outputs(result):
    return "\n".join(
        [
            f"affected_mode={result['mode']}",
            f"run_os={'true' if result['run_os'] else 'false'}",
            f"affected_only={result['only']}",
            f"run_lean_node={'true' if result['run_lean_node'] else 'false'}",
            f"run_wpt_webrtc={'true' if result['run_wpt_webrtc'] else 'false'}",
            f"run_webrtc_mdns={'true' if result['run_webrtc_mdns'] else 'false'}",
            f"affected_reason={result['reason']}",
        ]
    )


def main(argv=None, env=None):
    env = env if env is not None else os.environ
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--base", default="")
    p.add_argument("--files-json", default="")
    p.add_argument("--metadata-json", default="")
    p.add_argument("--ref", default=env.get("GITHUB_REF", ""))
    p.add_argument("--event", default=env.get("GITHUB_EVENT_NAME", ""))
    p.add_argument("--full", default=env.get("INPUT_FULL", "false"))
    p.add_argument("--json", action="store_true")
    args = p.parse_args(argv)

    full_flag = str(args.full).lower() == "true"
    try:
        if is_protected_run(ref=args.ref, event=args.event, full=full_flag):
            result = classify_changes(
                [], ref=args.ref, event=args.event, full=full_flag
            )
        else:
            if args.files_json:
                files = json.loads(args.files_json)
            elif args.base:
                files = git_changed_files(args.base)
            else:
                files = []
            if args.metadata_json:
                with open(args.metadata_json, encoding="utf-8") as f:
                    meta = json.load(f)
                dir_to_pkg, rev_deps = parse_workspace_graph(meta)
            else:
                try:
                    meta = load_cargo_metadata()
                    dir_to_pkg, rev_deps = parse_workspace_graph(meta)
                except Exception:
                    dir_to_pkg, rev_deps = [], {}
            result = classify_changes(
                files,
                dir_to_pkg=dir_to_pkg,
                rev_deps=rev_deps,
                ref=args.ref,
                event=args.event,
                full=full_flag,
            )
    except Exception as exc:
        result = {
            "mode": "all",
            "run_os": True,
            "only": "",
            "run_lean_node": True,
            "run_wpt_webrtc": True,
            "run_webrtc_mdns": True,
            "reason": f"fail-safe fallback on error: {exc}",
        }

    if args.json:
        print(json.dumps(result, sort_keys=True))
    else:
        print(format_github_outputs(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
