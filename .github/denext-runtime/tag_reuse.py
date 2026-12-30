#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Which builds a run of denext_runtime.yml takes from an earlier run instead
of building them again.

A full run of denext_runtime.yml builds laufey, libdenort, denort, denort-slim
and the CLI for every target, hours on the slowest pool, although most stages'
inputs rarely change from commit to commit (LAUFEY_SHA stays pinned for days,
CLI-only changes never touch libdenort or denort, and optional-extension edits
never touch denort-slim). The setup job asks this script for earlier runs whose
builds it may take; the jobs it names are skipped and their artifacts
downloaded from that run (download-artifact `run-id`). On a release tag the
package, e2e_fork and rpm-smoke jobs ALWAYS run fresh and the publish job
attests every published file again in the tag run.

Stage input keys (16-hex-char SHA-256 prefixes from git tree hashes, per-target
Cargo.lock dependency slices, and the job definitions in denext_runtime.yml)
are stamped into each run's plan marker artifact
(`plan-v3_version=..._laufey=..._cache=..._lk=..._dk=..._bk=..._sbk=..._pk=...`;
older `plan-v1_...` and `plan-v2_...` markers are still parsed):

- `lk` (laufey): LAUFEY_SHA + rust-toolchain.toml + laufey scripts + the
  `laufey:` job block. `laufey` embeds neither VERSION nor the deno commit, so
  it is reusable across commits and versions (on release tags and
  `release_version` dispatches, only from `cache=off` runs).
- `dk` (denort / libdenort): LAUFEY_SHA + `denort_desktop` Cargo.lock slice +
  Cargo.toml + rust-toolchain.toml + .cargo/ + runtime/ + ext/ + libs/ +
  cli/rt/ + cli/rt_desktop/ + cli/snapshot/ + cli/lib/ + denort build scripts +
  the `denort:` job block. `libdenort` does not embed DENEXT_VERSION, so it is
  reusable across commits (on release tags and `release_version` dispatches,
  only from `cache=off` runs with live `symbols-denort-*` artifacts).
- `bk` (denort_bin / full `denort`): GLIBC_CEILING + `denort` Cargo.lock slice
  + Cargo.toml + rust-toolchain.toml + .cargo/ + runtime/ + ext/ + libs/ +
  cli/rt/ + cli/snapshot/ + cli/lib/ + cli/entitlements.plist + denort_bin
  build scripts + the `denort_bin:` job block (excludes cli/standalone/,
  cli/tools/, cli/args/, cli/cache/, cli/tsc/, tests/, DENEXT.md).
- `sbk` (denort_slim_bin / `denort-slim`): same as `bk`, EXCEPT excludes the
  14 optional extension directories omitted from `denort-slim`
  (`ext/{canvas,cron,desktop,desktop_update,ffi,html_rewriter,image,kv,midi,
  opfs,pty,sql,webgpu,webrtc}`), uses the slim `denort` Cargo.lock slice
  (pruning those crates), and hashes the `denort_slim_bin:` job block.
- `pk` (package + rpm-smoke, CI mode only): DENEXT_PACKAGING_VERSION +
  STOCK_DENO_VERSION + LICENSE.md + packaging/e2e/rpm-smoke scripts + the
  `package:` and `rpm-smoke:` job blocks.

Reuse modes (`MODE`):

- `tag` (default) and `release` (`release_version=true` dispatch):
  - ONLY `cache=off` runs from the same repository (never a fork), trusted
    workflow file, and trusted release branches (`development-denext`, `rel/*`,
    `train/*`, or an earlier `denext-runtime-v*` tag on a prior commit for
    cross-commit stages); all targets passed and live artifacts including debug
    symbols.
  - `laufey` may be taken across commits when `laufey` and `lk` match.
  - `denort` (`libdenort`) may be taken across commits when `laufey` and `dk`
    match (with live `symbols-denort-<target>` artifacts).
  - `denort_bin`, `denort_slim_bin` and `cli` require exact `head_sha`, exact
    workflow blob, exact `version` (no `+ci.*`), and `cli` only together with
    both `denort_bin` and `denort_slim_bin` from the same run.
  - `package` / `rpm-smoke` / `e2e_fork` NEVER reuse on `tag` or `release`.
- `ci` (branch pushes and regular dispatches without `release_version`):
  - `cache=on` or `cache=off` trusted runs from the same repository; debug
    symbols are not required.
  - `laufey` reuses across commits on matching `laufey` + `lk`.
  - `denort` (`libdenort`) reuses across commits on matching `laufey` + `dk`.
  - `denort_bin` reuses across commits on matching `bk` AND matching `version`.
  - `denort_slim_bin` reuses across commits on matching `sbk` AND matching
    `version`.
  - `cli` reuses only on the exact same commit and workflow blob together with
    both `denort_bin` and `denort_slim_bin` from the same run.
  - `package` (and `rpm-smoke`) reuses across commits ONLY when BOTH `laufey`
    and `denort` are reused and `laufey`, `lk`, `dk`, `pk`, and `version` all
    match, with passing `package / <target>` + `rpm smoke / <linux-target>` and
    live `runtime-<target>` artifacts.

Never a wrong reuse: any error reading the API prints a warning and reuses
nothing, so the run builds everything. Exits 0 unless its arguments are wrong.

Usage:
  tag_reuse.py          (select earlier runs; configured by env)
  tag_reuse.py --keys   (print stage keys for HEAD)

Env: REPO, SHA, RUN_ID (this run), VERSION, LAUFEY_SHA, TARGETS (comma-sep),
     MODE (tag|release|ci, default tag), LAUFEY_KEY, DENORT_KEY,
     DENORT_BIN_KEY, DENORT_SLIM_BIN_KEY, PACKAGE_KEY, SKIP_KINDS (optional
     comma-sep kinds to skip looking up), GLIBC_CEILING, REPO_ROOT (for
     --keys, default cwd), GH_TOKEN for the gh CLI.
"""

import concurrent.futures
import hashlib
import json
import os
import re
import subprocess
import sys
import time

WORKFLOW = "denext_runtime.yml"
WORKFLOW_PATH = ".github/workflows/denext_runtime.yml"
MACOS_BUILD_WORKFLOW_PATH = ".github/workflows/denext_runtime_macos_build.yml"
PACKAGE_WORKFLOW_PATH = ".github/workflows/denext_runtime_package.yml"
TAG_PREFIX = "denext-runtime-v"
PLAN_V1_PREFIX = "plan-v1_"
PLAN_V2_PREFIX = "plan-v2_"
PLAN_PREFIX = "plan-v3_"
STAGE_KEY_LEN = 16
MAX_CROSS_COMMIT_DETAILS = 60

TRUSTED_BRANCH_PREFIXES = ("rel/", "train/")

# kind: (job name prefix, artifact name prefixes [primary, optional symbols], needs the same laufey)
KINDS = {
    "laufey": ("laufey", ("laufey",), True),
    "denort": ("denort", ("denort", "symbols-denort"), True),
    "denort_bin": ("denort bin", ("denort-bin", "symbols-denort-bin"), False),
    "denort_slim_bin": (
        "denort slim bin",
        ("denort-slim-bin", "symbols-denort-slim-bin"),
        False,
    ),
    "cli": ("cli", ("cli", "symbols-cli"), False),
    "package": ("package", ("runtime",), False),
}
ORDER = ("laufey", "denort", "denort_bin", "denort_slim_bin", "cli", "package")

LAUFEY_SCRIPTS = (
    ".github/denext-runtime/apt_install.sh",
    ".github/denext-runtime/lib.sh",
    ".github/denext-runtime/toolchain_info.py",
)

DENORT_SCRIPTS = (
    ".github/denext-runtime/apt_install.sh",
    ".github/denext-runtime/collect_symbols.sh",
    ".github/denext-runtime/fetch_rusty_v8.py",
    ".github/denext-runtime/install_ld64.sh",
    ".github/denext-runtime/lib.sh",
    ".github/denext-runtime/lock_drift.py",
    ".github/denext-runtime/pe_deps.py",
    ".github/denext-runtime/rosetta_tools.sh",
    ".github/denext-runtime/rusty_v8.sha256",
    ".github/denext-runtime/self_binding.py",
    ".github/denext-runtime/sign_macos.sh",
    ".github/denext-runtime/sign_windows.ps1",
    ".github/denext-runtime/toolchain_info.py",
)

DENORT_BIN_SCRIPTS = (
    ".github/denext-runtime/apt_install.sh",
    ".github/denext-runtime/assemble_denort.sh",
    ".github/denext-runtime/collect_symbols.sh",
    ".github/denext-runtime/fetch_rusty_v8.py",
    ".github/denext-runtime/glibc_ceiling.py",
    ".github/denext-runtime/install_ld64.sh",
    ".github/denext-runtime/lib.sh",
    ".github/denext-runtime/linux_needed.py",
    ".github/denext-runtime/linux_sysroot.sh",
    ".github/denext-runtime/pe_deps.py",
    ".github/denext-runtime/rosetta_tools.sh",
    ".github/denext-runtime/rusty_v8.sha256",
    ".github/denext-runtime/sign_macos.sh",
    ".github/denext-runtime/sign_windows.ps1",
    ".github/denext-runtime/toolchain_info.py",
)

PACKAGE_TREE_PATHS = (
    "LICENSE.md",
    ".github/denext-runtime/apt_install.sh",
    ".github/denext-runtime/assemble.sh",
    ".github/denext-runtime/e2e",
    ".github/denext-runtime/launch.sh",
    ".github/denext-runtime/lib.sh",
    ".github/denext-runtime/linux_needed.py",
    ".github/denext-runtime/napi-probe",
    ".github/denext-runtime/rpm_smoke.sh",
    ".github/denext-runtime/rpm_smoke_build.ts",
    ".github/denext-runtime/rpm_smoke_inner.sh",
    ".github/denext-runtime/smoke",
    ".github/denext-runtime/smoke.sh",
    ".github/denext-runtime/verify.sh",
)

DENORT_TREE_PATHS = (
    "Cargo.toml",
    "rust-toolchain.toml",
    ".cargo",
    "runtime",
    "ext",
    "libs",
    "cli/rt",
    "cli/rt_desktop",
    "cli/snapshot",
    "cli/lib",
)

DENORT_BIN_TREE_PATHS = (
    "Cargo.toml",
    "rust-toolchain.toml",
    ".cargo",
    "runtime",
    "ext",
    "libs",
    "cli/rt",
    "cli/snapshot",
    "cli/lib",
    "cli/entitlements.plist",
)

# Optional extensions omitted from `denort-slim` (`--no-default-features --features v8,slim,panic-trace`).
DENORT_SLIM_EXCLUDED_DIRS = (
    "ext/canvas",
    "ext/cron",
    "ext/desktop",
    "ext/desktop_api",
    "ext/desktop_system_stats",
    "ext/desktop_update",
    "ext/desktop_webview",
    "ext/ffi",
    "ext/html_rewriter",
    "ext/image",
    "ext/kv",
    "ext/midi",
    "ext/opfs",
    "ext/pty",
    "ext/sql",
    "ext/webgpu",
    "ext/webrtc",
)

DENORT_SLIM_EXCLUDED_CRATES = frozenset(
    {
        "deno_canvas",
        "deno_cron",
        "deno_desktop",
        "deno_desktop_api",
        "deno_desktop_system_stats",
        "deno_desktop_update",
        "deno_desktop_webview",
        "deno_ffi",
        "deno_html_rewriter",
        "deno_image",
        "deno_kv",
        "deno_midi",
        "deno_opfs",
        "deno_pty",
        "deno_sql",
        "deno_webgpu",
        "deno_webrtc",
        "test_util",
    }
)


def extract_job_block(workflow_text, job):
    """The YAML body of top-level job `job` in denext_runtime.yml."""
    m = re.search(
        rf"^  {re.escape(job)}:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)",
        workflow_text,
        re.M | re.S,
    )
    if not m:
        raise ValueError(f"no job '{job}' in {WORKFLOW_PATH}")
    return m.group(1)


def extract_env_var(workflow_text, name):
    m = re.search(rf"^  {re.escape(name)}:\s*['\"]?([^'\"\s#]+)['\"]?", workflow_text, re.M)
    return m.group(1) if m else ""


def extract_glibc_ceiling(workflow_text):
    return extract_env_var(workflow_text, "GLIBC_CEILING")


def parse_cargo_lock(lock_text):
    """Parse `Cargo.lock` into a list of dicts `{name, version, source, deps, raw}`."""
    packages = []
    # Split on `[[package]]` headers.
    parts = re.split(r"(?m)^\[\[package\]\]\s*\n", lock_text)
    for chunk in parts[1:]:
        # Drop any trailing non-package table (e.g. `[metadata]`) if present.
        body = re.split(r"(?m)^\[[^\[]", chunk, maxsplit=1)[0].strip()
        if not body:
            continue
        name_m = re.search(r'^name\s*=\s*"([^"]+)"', body, re.M)
        ver_m = re.search(r'^version\s*=\s*"([^"]+)"', body, re.M)
        if not name_m or not ver_m:
            continue
        src_m = re.search(r'^source\s*=\s*"([^"]+)"', body, re.M)
        deps = []
        deps_m = re.search(r"^dependencies\s*=\s*\[(.*?)\]", body, re.M | re.S)
        if deps_m:
            deps = re.findall(r'"([^"]+)"', deps_m.group(1))
        packages.append(
            {
                "name": name_m.group(1),
                "version": ver_m.group(1),
                "source": src_m.group(1) if src_m else "",
                "deps": deps,
                "raw": f"[[package]]\n{body}",
            }
        )
    return packages


def cargo_lock_slice_digest(repo_root, root_pkg, exclude_crates=(), lock_text=None):
    """Deterministic SHA-256 prefix over ONLY the `[[package]]` stanzas in
    `Cargo.lock` reachable from `root_pkg` (pruning `exclude_crates`).
    Returns None if `Cargo.lock` is unavailable or `root_pkg` is absent."""
    if lock_text is None:
        lock_path = os.path.join(repo_root, "Cargo.lock")
        if not os.path.isfile(lock_path):
            return None
        with open(lock_path, encoding="utf-8") as f:
            lock_text = f.read()
    packages = parse_cargo_lock(lock_text)
    if not packages:
        return None
    by_name = {}
    by_name_ver = {}
    for idx, pkg in enumerate(packages):
        by_name.setdefault(pkg["name"], []).append(idx)
        by_name_ver.setdefault((pkg["name"], pkg["version"]), []).append(idx)

    roots = by_name.get(root_pkg)
    if not roots:
        return None
    excluded = set(exclude_crates)
    visited = set()
    queue = list(roots)
    while queue:
        idx = queue.pop()
        if idx in visited:
            continue
        pkg = packages[idx]
        if pkg["name"] in excluded:
            continue
        visited.add(idx)
        for dep in pkg["deps"]:
            tokens = dep.split()
            if not tokens:
                continue
            dname = tokens[0]
            if dname in excluded:
                continue
            if len(tokens) >= 2 and not tokens[1].startswith("("):
                targets = by_name_ver.get((dname, tokens[1])) or by_name.get(dname, ())
            else:
                targets = by_name.get(dname, ())
            for tidx in targets:
                if tidx not in visited:
                    queue.append(tidx)

    stanzas = sorted(
        (packages[i]["name"], packages[i]["version"], packages[i]["source"], packages[i]["raw"])
        for i in visited
    )
    h = hashlib.sha256()
    for _, _, _, raw in stanzas:
        h.update(raw.encode("utf-8"))
        h.update(b"\n---\n")
    return h.hexdigest()[:32]


def git_ls_tree(repo_root, paths):
    """Sorted unique `git ls-tree -r HEAD` lines for `paths` (reads tree objects
    only, so it works in a blobless sparse-checkout clone)."""
    out = subprocess.run(
        ["git", "-C", repo_root, "ls-tree", "-r", "HEAD", "--", *paths],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return sorted({line for line in out.splitlines() if line.strip()})


def _tree_path(line):
    return line.split("\t", 1)[1] if "\t" in line else ""


def _path_excluded(path, prefixes):
    return any(path == p or path.startswith(p.rstrip("/") + "/") for p in prefixes)


def _digest(parts):
    h = hashlib.sha256()
    for part in parts:
        h.update(part.encode("utf-8"))
        h.update(b"\n")
    return h.hexdigest()[:STAGE_KEY_LEN]


def compute_stage_keys(
    repo_root,
    laufey_sha,
    glibc_ceiling="",
    workflow_text=None,
    ls_tree=git_ls_tree,
    lock_text=None,
):
    """Deterministic 16-hex-char stage keys `{lk, dk, bk, sbk, pk}` for HEAD."""
    if workflow_text is None:
        wf_path = os.path.join(repo_root, WORKFLOW_PATH)
        with open(wf_path, encoding="utf-8") as f:
            workflow_text = f.read()
    ceiling = glibc_ceiling or extract_glibc_ceiling(workflow_text)
    packaging_ver = extract_env_var(workflow_text, "DENEXT_PACKAGING_VERSION")
    stock_deno_ver = extract_env_var(workflow_text, "STOCK_DENO_VERSION")

    # Single tree walk for .github/denext-runtime + rust-toolchain.toml so
    # `.github/denext-runtime/laufey*` matching works in sparse checkouts too.
    rt_entries = ls_tree(repo_root, ("rust-toolchain.toml", ".github/denext-runtime"))
    laufey_set = {"rust-toolchain.toml", *LAUFEY_SCRIPTS}
    laufey_lines = sorted(
        line
        for line in rt_entries
        if _tree_path(line) in laufey_set
        or _tree_path(line).startswith(".github/denext-runtime/laufey")
    )
    lk = _digest(
        [
            "laufey-v1",
            f"laufey_sha={laufey_sha}",
            *laufey_lines,
            "---job:laufey---",
            extract_job_block(workflow_text, "laufey"),
        ]
    )

    def _lock_part(root_pkg, exclude_crates):
        sliced = cargo_lock_slice_digest(
            repo_root, root_pkg, exclude_crates=exclude_crates, lock_text=lock_text
        )
        if sliced is not None:
            return [f"cargo_lock_slice:{root_pkg}={sliced}"]
        # Fallback when Cargo.lock is not present on disk (e.g., synthetic tests).
        return ls_tree(repo_root, ("Cargo.lock",))

    def _optional_workflow(rel_path):
        full = os.path.join(repo_root, rel_path)
        if os.path.isfile(full):
            with open(full, encoding="utf-8") as f:
                return [f"---workflow:{rel_path}---", f.read()]
        return []

    mac_wf_parts = _optional_workflow(MACOS_BUILD_WORKFLOW_PATH)
    pkg_wf_parts = _optional_workflow(PACKAGE_WORKFLOW_PATH)

    denort_lines = ls_tree(repo_root, (*DENORT_TREE_PATHS, *DENORT_SCRIPTS))
    dk = _digest(
        [
            "denort-v2",
            f"laufey_sha={laufey_sha}",
            *_lock_part("denort_desktop", ("test_util",)),
            *denort_lines,
            "---job:denort---",
            extract_job_block(workflow_text, "denort"),
            *mac_wf_parts,
        ]
    )

    denort_bin_lines = ls_tree(repo_root, (*DENORT_BIN_TREE_PATHS, *DENORT_BIN_SCRIPTS))
    bk = _digest(
        [
            "denort-bin-v2",
            f"glibc_ceiling={ceiling}",
            *_lock_part("denort", ("test_util",)),
            *denort_bin_lines,
            "---job:denort_bin---",
            extract_job_block(workflow_text, "denort_bin"),
            *mac_wf_parts,
        ]
    )

    denort_slim_lines = [
        line
        for line in denort_bin_lines
        if not _path_excluded(_tree_path(line), DENORT_SLIM_EXCLUDED_DIRS)
    ]
    sbk = _digest(
        [
            "denort-slim-bin-v1",
            f"glibc_ceiling={ceiling}",
            *_lock_part("denort", DENORT_SLIM_EXCLUDED_CRATES),
            *denort_slim_lines,
            "---job:denort_slim_bin---",
            extract_job_block(workflow_text, "denort_slim_bin"),
            *mac_wf_parts,
        ]
    )

    package_lines = ls_tree(repo_root, PACKAGE_TREE_PATHS)
    pk = _digest(
        [
            "package-v1",
            f"packaging_ver={packaging_ver}",
            f"stock_deno_ver={stock_deno_ver}",
            *package_lines,
            "---job:package---",
            extract_job_block(workflow_text, "package"),
            "---job:rpm-smoke---",
            extract_job_block(workflow_text, "rpm-smoke"),
            *pkg_wf_parts,
        ]
    )

    return {"lk": lk, "dk": dk, "bk": bk, "sbk": sbk, "pk": pk}


def plan_marker(
    version, laufey_sha, cache, lk=None, dk=None, bk=None, sbk=None, pk=None
):
    """The plan artifact's name for a run (the setup job uploads it).
    Emits plan-v3 when sbk/pk are provided, plan-v2 when lk/dk/bk are provided,
    else plan-v1."""
    if sbk is not None or pk is not None:
        if not (lk and dk and bk and sbk and pk):
            raise ValueError("plan-v3 marker requires lk, dk, bk, sbk and pk")
        return (
            f"{PLAN_PREFIX}version={version}_laufey={laufey_sha}_cache={cache}"
            f"_lk={lk}_dk={dk}_bk={bk}_sbk={sbk}_pk={pk}"
        )
    if lk is not None or dk is not None or bk is not None:
        if not (lk and dk and bk):
            raise ValueError("plan-v2 marker requires lk, dk and bk")
        return (
            f"{PLAN_V2_PREFIX}version={version}_laufey={laufey_sha}_cache={cache}"
            f"_lk={lk}_dk={dk}_bk={bk}"
        )
    return f"{PLAN_V1_PREFIX}version={version}_laufey={laufey_sha}_cache={cache}"


def parse_marker(name):
    """Parse a `plan-v1_...`, `plan-v2_...`, or `plan-v3_...` artifact name, or None."""
    if name.startswith(PLAN_PREFIX):
        rest = name[len(PLAN_PREFIX):]
        req_keys = ("lk", "dk", "bk", "sbk", "pk")
    elif name.startswith(PLAN_V2_PREFIX):
        rest = name[len(PLAN_V2_PREFIX):]
        req_keys = ("lk", "dk", "bk")
    elif name.startswith(PLAN_V1_PREFIX):
        rest = name[len(PLAN_V1_PREFIX):]
        req_keys = ()
    else:
        return None
    out = {}
    for part in rest.split("_"):
        key, sep, value = part.partition("=")
        if not sep or not key or not value:
            return None
        out[key] = value
    if not all(k in out for k in ("version", "laufey", "cache")):
        return None
    for k in req_keys:
        if not re.fullmatch(r"[0-9a-f]{16}", out.get(k, "")):
            return None
    return out


def is_trusted_branch(branch):
    return branch == "development-denext" or branch.startswith(TRUSTED_BRANCH_PREFIXES)


def eligible(run, want):
    """(ok, reason) for the run itself, before its jobs and artifacts."""
    if str(run.get("id")) == str(want["run_id"]):
        return False, "this run"
    if run.get("repository") != want["repo"] or run.get("head_repository") != want["repo"]:
        return False, "another repository"
    if run.get("path") != WORKFLOW_PATH:
        return False, f"workflow file {run.get('path')}"
    same_commit = run.get("head_sha") == want["sha"]
    allow_cross = bool(
        want.get("lk") or want.get("dk") or want.get("bk") or want.get("sbk") or want.get("pk")
    )
    if not same_commit and not allow_cross:
        return False, "another commit"
    event, branch = run.get("event"), run.get("head_branch") or ""
    if event == "workflow_dispatch":
        if not is_trusted_branch(branch):
            return False, f"{event} on {branch}"
    elif event == "push":
        if is_trusted_branch(branch):
            pass
        elif branch.startswith(TAG_PREFIX) and not same_commit:
            # An earlier release tag on a prior commit is a trusted build for
            # cross-commit stage reuse; never another tag on this same commit.
            pass
        else:
            return False, f"{event} on {branch}"
    else:
        return False, f"{event} on {branch}"
    return True, ""


def marker_of(artifacts):
    for a in artifacts:
        m = parse_marker(a.get("name") or "")
        if m is not None:
            return m
    return None


def kind_ok(kind, jobs, artifacts, targets, require_symbols=True):
    """(ok, reason) for one job kind of a run, every target."""
    job, prefixes, _ = KINDS[kind]
    want_prefixes = prefixes if require_symbols else (prefixes[0],)
    passed = {j.get("name") for j in jobs if j.get("conclusion") == "success"}
    live = {a.get("name") for a in artifacts if not a.get("expired")}
    for t in targets:
        mac_consolidated = (
            t.endswith("-apple-darwin")
            and kind in ("denort", "denort_bin", "denort_slim_bin")
            and f"mac build / {t}" in passed
        )
        if f"{job} / {t}" not in passed and not mac_consolidated:
            return False, f"`{job} / {t}` did not pass"
        for p in want_prefixes:
            if f"{p}-{t}" not in live:
                return False, f"no artifact {p}-{t}"
        if kind == "package" and "-linux-" in t:
            if f"rpm smoke / {t}" not in passed:
                return False, f"`rpm smoke / {t}` did not pass"
    return True, ""


def _stage_matches(kind, run, d, m, want, strict_release):
    """(ok, reason) for whether run `run` with details `d` and plan marker `m`
    is compatible with `want` for `kind`, before checking job/artifact status."""
    same_commit = run.get("head_sha") == want["sha"]
    same_blob = d.get("blob") == want.get("blob")
    same_version = m["version"] == want["version"]

    if kind == "laufey":
        if m["laufey"] != want["laufey_sha"]:
            return False, f"laufey {m['laufey']}"
        if want.get("lk") and m.get("lk"):
            if m["lk"] != want["lk"]:
                return False, f"laufey key {m['lk']} != {want['lk']}"
            return True, ""
        # plan-v1 fallback: same commit + same workflow blob (+ version on release).
        if not same_commit:
            return False, "another commit (no lk)"
        if not same_blob:
            return False, f"another {WORKFLOW_PATH} blob"
        if strict_release and not same_version:
            return False, f"built as {m['version']}, not {want['version']}"
        return True, ""

    if kind == "denort":
        if m["laufey"] != want["laufey_sha"]:
            return False, f"laufey {m['laufey']}"
        # `libdenort` does not embed DENEXT_VERSION, so both CI and cache=off
        # release/tag runs can reuse it across commits when `dk` matches (and
        # live symbols-denort-* exist on strict_release).
        if want.get("dk") and m.get("dk"):
            if m["dk"] != want["dk"]:
                return False, f"denort key {m['dk']} != {want['dk']}"
            return True, ""
        if not same_commit:
            return False, "another commit (no dk)"
        if not same_blob:
            return False, f"another {WORKFLOW_PATH} blob"
        if strict_release and not same_version:
            return False, f"built as {m['version']}, not {want['version']}"
        return True, ""

    if kind == "denort_bin":
        if not same_version:
            return False, f"built as {m['version']}, not {want['version']}"
        if strict_release:
            if not same_commit:
                return False, "another commit"
            if not same_blob:
                return False, f"another {WORKFLOW_PATH} blob"
            return True, ""
        if want.get("bk") and m.get("bk"):
            if m["bk"] != want["bk"]:
                return False, f"denort_bin key {m['bk']} != {want['bk']}"
            return True, ""
        if not same_commit:
            return False, "another commit (no bk)"
        if not same_blob:
            return False, f"another {WORKFLOW_PATH} blob"
        return True, ""

    if kind == "denort_slim_bin":
        if not same_version:
            return False, f"built as {m['version']}, not {want['version']}"
        if strict_release:
            if not same_commit:
                return False, "another commit"
            if not same_blob:
                return False, f"another {WORKFLOW_PATH} blob"
            return True, ""
        if want.get("sbk") and m.get("sbk"):
            if m["sbk"] != want["sbk"]:
                return False, f"denort_slim_bin key {m['sbk']} != {want['sbk']}"
            return True, ""
        if not same_commit:
            return False, "another commit (no sbk)"
        if not same_blob:
            return False, f"another {WORKFLOW_PATH} blob"
        return True, ""

    if kind == "cli":
        if not same_commit:
            return False, "another commit"
        if not same_blob:
            return False, f"another {WORKFLOW_PATH} blob"
        if not same_version:
            return False, f"built as {m['version']}, not {want['version']}"
        return True, ""

    if kind == "package":
        if strict_release:
            return False, "package and rpm-smoke always run fresh on release"
        if not same_version:
            return False, f"built as {m['version']}, not {want['version']}"
        if m["laufey"] != want["laufey_sha"]:
            return False, f"laufey {m['laufey']}"
        if not (want.get("lk") and want.get("dk") and want.get("pk")):
            return False, "missing lk/dk/pk"
        if not (m.get("lk") and m.get("dk") and m.get("pk")):
            return False, "marker lacks lk/dk/pk"
        if m["lk"] != want["lk"]:
            return False, f"laufey key {m['lk']} != {want['lk']}"
        if m["dk"] != want["dk"]:
            return False, f"denort key {m['dk']} != {want['dk']}"
        if m["pk"] != want["pk"]:
            return False, f"package key {m['pk']} != {want['pk']}"
        return True, ""

    raise ValueError(f"unknown kind {kind}")


def select(runs, details, want):
    """({kind: run id or None}, [reasons]).

    runs: candidate workflow runs (dicts with id, event, head_branch, head_sha,
      path, repository, head_repository).
    details: run id -> {"jobs": [...], "artifacts": [...], "blob": str|None};
      it may raise.
    want: sha, repo, run_id, version, laufey_sha, targets, blob, and optionally
      mode ("tag"|"release"|"ci"), lk, dk, bk, sbk, pk, skip_kinds,
      max_cross_runs.
    """
    mode = want.get("mode", "tag")
    strict_release = mode in ("tag", "release")
    require_symbols = strict_release
    skip_kinds = set(want.get("skip_kinds") or ())
    max_cross = want.get("max_cross_runs", MAX_CROSS_COMMIT_DETAILS)

    picks = {k: None for k in ORDER}
    reasons = []
    primary_order = ("laufey", "denort", "denort_bin", "denort_slim_bin")
    needed_primary = [k for k in primary_order if k not in skip_kinds]
    want_package = (not strict_release) and ("package" not in skip_kinds) and bool(want.get("pk"))
    if not needed_primary and not want_package:
        return picks, reasons

    # Deduplicate by id; inspect same-commit runs first (newest first), then
    # cross-commit runs (newest first) so a same-commit release dispatch wins
    # in one details read.
    unique = {}
    for r in runs:
        unique[r["id"]] = r
    ordered = sorted(
        unique.values(),
        key=lambda r: (r.get("head_sha") == want["sha"], int(r["id"])),
        reverse=True,
    )

    candidate_package = None  # (rid, same_commit, head_sha)
    cross_checked = 0
    for run in ordered:
        rid = run["id"]
        same_commit = run.get("head_sha") == want["sha"]
        ok, why = eligible(run, want)
        if not ok:
            reasons.append(f"run {rid}: not a candidate ({why})")
            continue

        # Before fetching details for a cross-commit run, check whether any
        # still-unpicked stage can even match across commits.
        if not same_commit:
            if strict_release:
                key_for = {"laufey": "lk", "denort": "dk"}
                can_match = any(
                    picks[k] is None and bool(want.get(key_for[k]))
                    for k in needed_primary
                    if k in key_for
                )
            else:
                key_for = {
                    "laufey": "lk",
                    "denort": "dk",
                    "denort_bin": "bk",
                    "denort_slim_bin": "sbk",
                }
                can_match = any(
                    picks[k] is None and bool(want.get(key_for[k]))
                    for k in needed_primary
                ) or (
                    want_package
                    and candidate_package is None
                    and bool(want.get("pk"))
                )
            if not can_match:
                break
            if cross_checked >= max_cross:
                reasons.append(
                    f"stopped after inspecting {max_cross} cross-commit runs"
                )
                break
            cross_checked += 1

        d = details(rid)
        m = marker_of(d["artifacts"])
        if m is None:
            reasons.append(f"run {rid}: no plan marker")
            continue
        if strict_release and m["cache"] != "off":
            reasons.append(f"run {rid}: built with the build cache")
            continue

        found = {}
        for kind in ORDER:
            if kind in skip_kinds:
                found[kind] = (False, "skipped")
                continue
            if kind in primary_order and picks[kind] is not None:
                found[kind] = (False, "already picked")
                continue
            if kind == "package" and (strict_release or candidate_package is not None):
                found[kind] = (False, "already picked" if candidate_package else "release mode")
                continue
            ok, why = _stage_matches(kind, run, d, m, want, strict_release)
            if not ok:
                found[kind] = (False, why)
                continue
            found[kind] = kind_ok(
                kind, d["jobs"], d["artifacts"], want["targets"],
                require_symbols=require_symbols,
            )

        # The CLI embeds pins from BOTH denort_bin and denort_slim_bin: only
        # reuse CLI from a run that supplies both (not a different run's bins).
        if found["cli"][0] and (
            (not found["denort_bin"][0] and "denort_bin" not in skip_kinds)
            or (not found["denort_slim_bin"][0] and "denort_slim_bin" not in skip_kinds)
        ):
            found["cli"] = (False, "its denort / denort-slim bins are not reusable from this run")

        picked_bins_here = False
        for kind in needed_primary:
            if picks[kind] is not None:
                continue
            ok, why = found[kind]
            if not ok:
                reasons.append(f"run {rid}: not reusing {kind} ({why})")
                continue
            picks[kind] = rid
            tag = "" if same_commit else f" (cross-commit {run.get('head_sha', '')[:10]})"
            reasons.append(f"run {rid}: reusing {kind}{tag}")
            if kind in ("denort_bin", "denort_slim_bin"):
                picked_bins_here = True

        if picked_bins_here and picks["cli"] is None and "cli" not in skip_kinds:
            bins_from_this_run = (
                ("denort_bin" in skip_kinds or picks["denort_bin"] == rid)
                and ("denort_slim_bin" in skip_kinds or picks["denort_slim_bin"] == rid)
            )
            if bins_from_this_run:
                ok, why = found["cli"]
                if ok:
                    picks["cli"] = rid
                    reasons.append(f"run {rid}: reusing cli")
                else:
                    reasons.append(
                        f"run {rid}: not reusing cli ({why}); it builds on this run's denort bins"
                    )

        if want_package and candidate_package is None:
            ok, why = found["package"]
            if ok:
                candidate_package = (rid, same_commit, run.get("head_sha", ""))
            else:
                reasons.append(f"run {rid}: not reusing package ({why})")

        if all(picks[k] is not None for k in needed_primary) and (
            not want_package or candidate_package is not None
        ):
            break

    # CI package/rpm-smoke reuse requires BOTH laufey and denort to be reused
    # (never built fresh in this run).
    if candidate_package is not None:
        laufey_reused = ("laufey" in skip_kinds) or (picks["laufey"] is not None)
        denort_reused = ("denort" in skip_kinds) or (picks["denort"] is not None)
        rid, same_commit, head_sha = candidate_package
        if laufey_reused and denort_reused:
            picks["package"] = rid
            tag = "" if same_commit else f" (cross-commit {head_sha[:10]})"
            reasons.append(f"run {rid}: reusing package{tag}")
        else:
            reasons.append(
                f"run {rid}: not reusing package (laufey or denort is being built fresh)"
            )

    return picks, reasons


GH_ATTEMPTS = 4
RUN_JQ = (
    ".workflow_runs[] | {id, event, head_branch, head_sha, path,"
    " repository: .repository.full_name,"
    " head_repository: .head_repository.full_name}"
)


def gh_transient(stderr):
    # A 5xx, a 429 or a dropped connection is GitHub's own trouble and passes;
    # a 4xx (missing run, bad token) is real and is not retried.
    text = stderr or ""
    if re.search(r"HTTP (5\d\d|429)\b", text):
        return True
    return any(
        s in text
        for s in ("connection reset", "unexpected EOF", "i/o timeout", "TLS handshake timeout")
    )


def gh_lines(args, run=subprocess.run, sleep=time.sleep, attempts=GH_ATTEMPTS):
    for attempt in range(1, attempts + 1):
        try:
            out = run(
                ["gh", "api", *args], check=True, capture_output=True, text=True
            ).stdout
            return [line for line in out.splitlines() if line.strip()]
        except subprocess.CalledProcessError as err:
            if attempt == attempts or not gh_transient(err.stderr):
                if err.stderr:
                    print(err.stderr.strip(), file=sys.stderr)
                raise
            print(
                f"gh api {args[-1] if args else ''}: {err.stderr.strip()}; retrying "
                f"({attempt}/{attempts})",
                file=sys.stderr,
                flush=True,
            )
            sleep(5 * attempt)


def gh_runs(repo, sha):
    return [
        json.loads(line)
        for line in gh_lines([
            "--paginate",
            f"repos/{repo}/actions/workflows/{WORKFLOW}/runs?head_sha={sha}&per_page=100",
            "--jq",
            RUN_JQ,
        ])
    ]


def gh_recent_runs(repo):
    """Newest page of runs of denext_runtime.yml on `repo` (no pagination,
    capped at 50 runs so cross-commit lookup stays fast)."""
    return [
        json.loads(line)
        for line in gh_lines([
            f"repos/{repo}/actions/workflows/{WORKFLOW}/runs?per_page=50",
            "--jq",
            RUN_JQ,
        ])
    ]


def gh_blob(repo, sha):
    (line,) = gh_lines([f"repos/{repo}/contents/{WORKFLOW_PATH}?ref={sha}", "--jq", ".sha"])
    return line.strip()


def gh_artifacts(repo, run_id):
    return [
        json.loads(line)
        for line in gh_lines([
            "--paginate", f"repos/{repo}/actions/runs/{run_id}/artifacts?per_page=100",
            "--jq", ".artifacts[] | {name, expired}",
        ])
    ]


def gh_jobs(repo, run_id):
    return [
        json.loads(line)
        for line in gh_lines([
            "--paginate", f"repos/{repo}/actions/runs/{run_id}/jobs?filter=latest&per_page=100",
            "--jq", ".jobs[] | {name, conclusion}",
        ])
    ]


def gh_details(repo, run_id, head_sha, blobs):
    jobs = gh_jobs(repo, run_id)
    artifacts = gh_artifacts(repo, run_id)
    return {"jobs": jobs, "artifacts": artifacts, "blob": blobs.get(head_sha)}


def _marker_can_match_any(run, m, want, strict_release):
    """Fast pre-filter before fetching `/jobs`: True if `m` could match any
    still-needed stage in `want`."""
    if m is None:
        return False
    if strict_release and m["cache"] != "off":
        return False
    same_commit = run.get("head_sha") == want["sha"]
    skip_kinds = set(want.get("skip_kinds") or ())
    if "laufey" not in skip_kinds and m["laufey"] == want["laufey_sha"]:
        if want.get("lk") and m.get("lk"):
            if m["lk"] == want["lk"]:
                return True
        elif same_commit:
            return True
    if "denort" not in skip_kinds and m["laufey"] == want["laufey_sha"]:
        if want.get("dk") and m.get("dk"):
            if m["dk"] == want["dk"]:
                return True
        elif same_commit:
            return True
    if m["version"] == want["version"]:
        if same_commit and any(
            k not in skip_kinds for k in ("denort_bin", "denort_slim_bin", "cli")
        ):
            return True
        if not strict_release:
            if (
                "denort_bin" not in skip_kinds
                and want.get("bk")
                and m.get("bk") == want["bk"]
            ):
                return True
            if (
                "denort_slim_bin" not in skip_kinds
                and want.get("sbk")
                and m.get("sbk") == want["sbk"]
            ):
                return True
            if (
                "package" not in skip_kinds
                and m["laufey"] == want["laufey_sha"]
                and want.get("pk")
                and m.get("pk") == want["pk"]
                and m.get("lk") == want.get("lk")
                and m.get("dk") == want.get("dk")
            ):
                return True
    return False


def _fast_gh_details_factory(repo, runs, want, blobs):
    """Prefetch `/artifacts` in parallel for eligible runs and only fetch
    `/jobs` for runs whose plan marker can actually match `want`. Cuts ~100
    sequential `gh api` calls down to ~8 parallel calls (~5s vs ~150s)."""
    strict_release = want.get("mode", "tag") in ("tag", "release")
    max_cross = want.get("max_cross_runs", MAX_CROSS_COMMIT_DETAILS)
    by_id = {r["id"]: r for r in runs}
    ordered = sorted(
        by_id.values(),
        key=lambda r: (r.get("head_sha") == want["sha"], int(r["id"])),
        reverse=True,
    )
    to_prefetch = []
    cross_count = 0
    for r in ordered:
        ok, _ = eligible(r, want)
        if not ok:
            continue
        if r.get("head_sha") != want["sha"]:
            if cross_count >= max_cross:
                continue
            cross_count += 1
        to_prefetch.append(r["id"])

    prefetched_artifacts = {}
    if to_prefetch:
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            futs = {
                pool.submit(gh_artifacts, repo, rid): rid for rid in to_prefetch
            }
            for fut, rid in futs.items():
                prefetched_artifacts[rid] = fut.result()

    def _details(rid):
        run = by_id[rid]
        artifacts = prefetched_artifacts.get(rid)
        if artifacts is None:
            artifacts = gh_artifacts(repo, rid)
        m = marker_of(artifacts)
        if not _marker_can_match_any(run, m, want, strict_release):
            return {
                "jobs": [],
                "artifacts": artifacts,
                "blob": blobs.get(run["head_sha"]),
            }
        return {
            "jobs": gh_jobs(repo, rid),
            "artifacts": artifacts,
            "blob": blobs.get(run["head_sha"]),
        }

    return _details


def check(env, runs_of=gh_runs, details_of=gh_details, blob_of=gh_blob, recent_runs_of=None):
    """({kind: id or None}, reasons); any API error reuses nothing."""
    none = {k: None for k in ORDER}
    mode = (env.get("MODE") or "tag").strip().lower()
    if mode not in ("tag", "release", "ci"):
        return none, [f"::warning::tag_reuse: unknown MODE '{mode}': building everything"]
    want = {
        "repo": env.get("REPO", ""),
        "sha": env.get("SHA", ""),
        "run_id": env.get("RUN_ID", ""),
        "version": env.get("VERSION", ""),
        "laufey_sha": env.get("LAUFEY_SHA", ""),
        "targets": [t.strip() for t in (env.get("TARGETS") or "").split(",") if t.strip()],
        "mode": mode,
        "lk": (env.get("LAUFEY_KEY") or "").strip(),
        "dk": (env.get("DENORT_KEY") or "").strip(),
        "bk": (env.get("DENORT_BIN_KEY") or "").strip(),
        "sbk": (env.get("DENORT_SLIM_BIN_KEY") or "").strip(),
        "pk": (env.get("PACKAGE_KEY") or "").strip(),
        "skip_kinds": [k.strip() for k in (env.get("SKIP_KINDS") or "").split(",") if k.strip()],
    }
    if not all(want[k] for k in ("repo", "sha", "version", "laufey_sha", "targets")):
        return none, ["::warning::tag_reuse: REPO, SHA, VERSION, LAUFEY_SHA or TARGETS is unset: building everything"]
    if recent_runs_of is None:
        recent_runs_of = gh_recent_runs if runs_of is gh_runs else (lambda _repo: [])
    try:
        blobs = {}
        want["blob"] = blobs[want["sha"]] = blob_of(want["repo"], want["sha"])
        runs = list(runs_of(want["repo"], want["sha"]))
        if want["lk"] or want["dk"] or want["bk"] or want["sbk"] or want["pk"]:
            runs.extend(recent_runs_of(want["repo"]))
        by_id = {r["id"]: r for r in runs}
        if details_of is gh_details:
            details_fn = _fast_gh_details_factory(want["repo"], runs, want, blobs)
        else:
            details_fn = lambda rid: details_of(want["repo"], rid, by_id[rid]["head_sha"], blobs)
        return select(
            runs,
            details_fn,
            want,
        )
    except Exception as e:  # noqa: BLE001 - any failure means a full build
        detail = str(e).strip().replace("\n", " ")
        if isinstance(e, subprocess.CalledProcessError) and e.stderr:
            detail += " " + e.stderr.strip().replace("\n", " ")
        return none, [
            f"::warning::tag_reuse could not read the earlier runs ({type(e).__name__}: {detail}): building everything"
        ]


def main(argv, env):
    if len(argv) == 2 and argv[1] == "--keys":
        laufey_sha = (env.get("LAUFEY_SHA") or "").strip()
        if not laufey_sha:
            print("tag_reuse.py --keys: LAUFEY_SHA is unset", file=sys.stderr)
            return 2
        repo_root = env.get("REPO_ROOT") or os.getcwd()
        keys = compute_stage_keys(
            repo_root,
            laufey_sha,
            glibc_ceiling=(env.get("GLIBC_CEILING") or "").strip(),
        )
        print(f"laufey_key={keys['lk']}")
        print(f"denort_key={keys['dk']}")
        print(f"denort_bin_key={keys['bk']}")
        print(f"denort_slim_bin_key={keys['sbk']}")
        print(f"package_key={keys['pk']}")
        return 0
    if len(argv) != 1:
        print("usage: tag_reuse.py [--keys] (configured by the environment)", file=sys.stderr)
        return 2
    picks, reasons = check(env)
    for r in reasons:
        print(r)
    for kind in ORDER:
        print(f"reuse_{kind}={picks[kind] or ''}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv, os.environ))
