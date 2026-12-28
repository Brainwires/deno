#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Content-addressed suite carry-forward and version-bump equivalence checks
for `denext_tests.yml` and `tag_gate.py`.

Computes deterministic git-tree input-closure keys (`git ls-tree -r HEAD`) per
suite family:

- `K_desktop` (`desktop`): desktop runtime & CLI crates + toolchain/workflow.
- `K_node` (`node`): Node.js compat extensions, resolver, shims & tests.
- `K_lean` (`lean`): Lean 4 formal Node specs + the runtime modules they model.
- `K_webrtc` (`webrtc`): ext/webrtc + WPT WebRTC expectations & runtime.
- `K_unit` (`unit`): tests/unit + runtime/ext/libs/cli.
- `K_specs` (`specs`): tests/specs + runtime/ext/libs/cli.
- `K_integration` (`integration`): tests/integration + runtime/ext/libs/cli.
- `K_libs` (`libs`): Rust crate `--lib` tests across workspace crates.

Also implements a strict, line-by-line `is_version_bump_only(base, head)`
detector that returns True ONLY when the diff modifies exclusively:
- `cli/lib/version.txt` (single semver line bump),
- `cli/Cargo.toml` (`version = "<semver>"` line only),
- `cli/rt/Cargo.toml` (`version = "<semver>"` line only), and
- workspace-member (`deno` / `denort`) `version = "<semver>"` lines in
  `Cargo.lock` (never external crate versions, checksums, or sources).

Carry-forward safety invariants:
- ONLY from trusted ancestor runs on `Brainwires/deno` (`development-denext`,
  `rel/*`, `train/*` — NEVER forks, pull requests, or targeted `only` runs).
- NEVER masks a failed, timed-out, or startup-failed attempt on HEAD.
- Can always be disabled via `no_carry_forward=true`.

Usage:
  test_carry_forward.py --keys [--write-json <path>]
  test_carry_forward.py --version-bump <base> <head>
"""

import hashlib
import json
import os
import re
import subprocess
import sys

WORKFLOW_PATH = ".github/workflows/denext_tests.yml"
TRUSTED_BRANCH_PREFIXES = ("rel/", "train/")
TARGETED_TITLE = "denext tests (targeted: "
RED = ("failure", "timed_out", "startup_failure")

PLAN_PREFIX = "test-plan-v1_"
KEY_LEN = 16
MAX_ANCESTOR_RUNS = 20

SUITE_FAMILIES = (
    "desktop",
    "node",
    "lean",
    "webrtc",
    "unit",
    "specs",
    "integration",
    "libs",
)

FAMILY_SHORT = {
    "desktop": "d",
    "node": "n",
    "lean": "l",
    "webrtc": "w",
    "unit": "u",
    "specs": "s",
    "integration": "i",
    "libs": "b",
}
SHORT_TO_FAMILY = {v: k for k, v in FAMILY_SHORT.items()}

SHARED_INPUTS = (
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo",
    ".github/workflows/denext_tests.yml",
    ".github/workflows/denext_tests_os.yml",
    ".github/denext-tests",
)

FAMILY_PATHS = {
    "desktop": (
        "ext/desktop",
        "ext/desktop_update",
        "cli/desktop",
        "cli/rt_desktop",
        "libs/crash_report",
        "libs/framework_detect",
        "libs/kernel_policy",
        *SHARED_INPUTS,
    ),
    "node": (
        "ext/node",
        "ext/node_crypto",
        "ext/node_sqlite",
        "libs/node_resolver",
        "libs/node_shim",
        "tests/unit_node",
        "tests/node_compat",
        "runtime",
        "cli/lib",
        "libs/kernel_policy",
        *SHARED_INPUTS,
    ),
    "lean": (
        "tests/lean_node_specs",
        "ext/node",
        "ext/http",
        "ext/websocket",
        "ext/fs",
        "libs/node_resolver",
        "libs/http_h1",
        "runtime/permissions",
        *SHARED_INPUTS,
    ),
    "webrtc": (
        "ext/webrtc",
        "tests/wpt",
        "runtime",
        "cli/lib",
        "libs/kernel_policy",
        *SHARED_INPUTS,
    ),
    "unit": (
        "tests/unit",
        "tests/util",
        "runtime",
        "ext",
        "libs",
        "cli",
        *SHARED_INPUTS,
    ),
    "specs": (
        "tests/specs",
        "tests/util",
        "runtime",
        "ext",
        "libs",
        "cli",
        *SHARED_INPUTS,
    ),
    "integration": (
        "tests/integration",
        "tests/util",
        "runtime",
        "ext",
        "libs",
        "cli",
        *SHARED_INPUTS,
    ),
    "libs": (
        "cli",
        "runtime",
        "ext",
        "libs",
        "tools/bsdiff_helper",
        "tools/denort_pin_stamper",
        *SHARED_INPUTS,
    ),
}

# Suite families required per OS leg in a full `denext tests` matrix.
LEG_REQUIRED_FAMILIES = {
    "ubuntu-22.04": ("libs", "unit", "specs", "integration", "node", "lean"),
    "macos-15": ("libs", "unit", "specs", "node"),
    "windows-2022": ("libs", "unit", "specs", "node"),
    "macos-15-intel": ("libs", "node"),
    "ubuntu-22.04-arm": ("libs",),
    "windows-11-arm": ("libs", "unit", "node"),
}

VERSION_BUMP_ALLOWED_FILES = frozenset(
    {
        "cli/lib/version.txt",
        "cli/Cargo.toml",
        "cli/rt/Cargo.toml",
        "Cargo.lock",
    }
)
VERSION_BUMP_LOCK_MEMBERS = frozenset({"deno", "denort"})

SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)"
    r"(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*)?$"
)
CARGO_VERSION_LINE_RE = re.compile(r'^version = "([^"]+)"$')
LOCK_NAME_CONTEXT_RE = re.compile(r'^ name = "([^"]+)"$')


def git_ls_tree(repo_root, paths, ref="HEAD"):
    """Sorted unique `git ls-tree -r <ref>` lines for `paths`."""
    out = subprocess.run(
        ["git", "-C", repo_root, "ls-tree", "-r", ref, "--", *paths],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return sorted({line for line in out.splitlines() if line.strip()})


def _digest(parts):
    h = hashlib.sha256()
    for part in parts:
        h.update(part.encode("utf-8"))
        h.update(b"\n")
    return h.hexdigest()[:KEY_LEN]


def compute_closure_keys(repo_root, ref="HEAD", ls_tree=git_ls_tree):
    """Deterministic 16-hex-char closure keys `{family: hash}` at `ref`."""
    # Single tree walk covering the union of all family paths so computing all
    # 8 closure keys invokes `git ls-tree` only once.
    all_roots = sorted({p for paths in FAMILY_PATHS.values() for p in paths})
    all_lines = ls_tree(repo_root, all_roots, ref)
    parsed = [
        (line.split("\t", 1)[1], line) for line in all_lines if "\t" in line
    ]
    out = {}
    for family in SUITE_FAMILIES:
        prefixes = FAMILY_PATHS[family]
        matched = sorted(
            line
            for path, line in parsed
            if any(
                path == req or path.startswith(req.rstrip("/") + "/")
                for req in prefixes
            )
        )
        out[family] = _digest([f"test-closure-v1:{family}", *matched])
    return out


def test_plan_marker(keys):
    """Compact artifact name encoding all 8 suite-family closure keys."""
    parts = []
    for family in SUITE_FAMILIES:
        val = (keys or {}).get(family, "")
        if not re.fullmatch(r"[0-9a-f]{16}", val):
            raise ValueError(f"invalid closure key for '{family}': {val!r}")
        parts.append(f"{FAMILY_SHORT[family]}={val}")
    return PLAN_PREFIX + "_".join(parts)


def parse_test_plan_marker(name):
    """Parse a `test-plan-v1_...` artifact name into `{family: 16hex}`, or None."""
    if not (name or "").startswith(PLAN_PREFIX):
        return None
    rest = name[len(PLAN_PREFIX) :]
    out = {}
    for part in rest.split("_"):
        short, sep, val = part.partition("=")
        if not sep or short not in SHORT_TO_FAMILY:
            return None
        if not re.fullmatch(r"[0-9a-f]{16}", val):
            return None
        family = SHORT_TO_FAMILY[short]
        if family in out:
            return None
        out[family] = val
    if len(out) != len(SUITE_FAMILIES):
        return None
    return out


def marker_of(artifacts):
    for a in artifacts:
        if a.get("expired"):
            continue
        parsed = parse_test_plan_marker(a.get("name") or "")
        if parsed is not None:
            return parsed
    return None


def is_trusted_branch(branch):
    return branch == "development-denext" or (branch or "").startswith(
        TRUSTED_BRANCH_PREFIXES
    )


def is_targeted(event, display_title):
    return event == "workflow_dispatch" and (display_title or "").startswith(
        TARGETED_TITLE
    )


def is_trusted_ancestor_run(run, repo, head_sha):
    """Whether an ancestor `denext_tests.yml` run may supply carried-forward
    results: same repo (never a fork), trusted branch (`development-denext`,
    `rel/*`, `train/*`), push or dispatch (never PR), not targeted, completed
    green with ZERO red attempts."""
    if run.get("head_sha") == head_sha:
        return False
    if (
        run.get("repository") != repo
        or run.get("head_repository") != repo
    ):
        return False
    if run.get("path") != WORKFLOW_PATH:
        return False
    event = run.get("event")
    if event not in ("push", "workflow_dispatch"):
        return False
    if not is_trusted_branch(run.get("head_branch") or ""):
        return False
    if is_targeted(event, run.get("display_title")):
        return False
    if run.get("status") != "completed" or run.get("conclusion") != "success":
        return False
    if any(a in RED for a in (run.get("attempts") or ())):
        return False
    return True


def _job_family(job_suffix):
    """Map the suffix after `<leg> / ` in a `denext_tests.yml` job name to its
    suite family, or None for non-suite helper jobs (pickers, build)."""
    s = job_suffix.strip()
    if s == "test libs":
        return "libs"
    if s == "test unit":
        return "unit"
    if s == "test specs" or s.startswith("test specs ("):
        return "specs"
    if s == "test integration" or s.startswith("test integration ("):
        return "integration"
    if (
        s == "test unit_node"
        or s == "test node_compat"
        or s.startswith("test node_compat (")
    ):
        return "node"
    if s == "lean formal node spec":
        return "lean"
    if s == "test wpt (webrtc)" or s.startswith("webrtc mdns"):
        return "webrtc"
    return None


def passed_suites_by_leg(jobs):
    """Map `{leg: set(passed_families)}` from a run's job list (`{name, conclusion}`).
    A `(leg, family)` counts ONLY if at least one job for it passed and ZERO
    jobs for it failed/timed out/were cancelled."""
    seen = {}  # (leg, family) -> [conclusions]
    for job in jobs:
        name = job.get("name") or ""
        if " / " not in name:
            continue
        leg, suffix = name.split(" / ", 1)
        if leg not in LEG_REQUIRED_FAMILIES:
            continue
        family = _job_family(suffix)
        if family is None:
            continue
        seen.setdefault((leg, family), []).append(job.get("conclusion"))

    passed = {}
    for (leg, family), conclusions in seen.items():
        if conclusions and all(c == "success" for c in conclusions):
            passed.setdefault(leg, set()).add(family)
    return passed


def head_has_red_attempts(head_runs):
    """True if any non-stuck, non-targeted run on HEAD has any red attempt."""
    for r in head_runs:
        if r.get("stuck") or r.get("targeted"):
            continue
        conclusions = list(r.get("attempts") or ()) + [r.get("conclusion")]
        if any(c in RED for c in conclusions):
            return True
    return False


def select_carry_forward(
    head_runs,
    head_keys,
    ancestor_runs,
    ancestor_details,
    repo,
    head_sha,
    no_carry_forward=False,
    max_ancestors=MAX_ANCESTOR_RUNS,
):
    """Select verified carried-forward `(leg, family)` results from trusted
    ancestor runs.

    Returns `(carried, reasons)` where `carried` maps
    `(leg, family) -> {"run_id": int, "sha": str, "family": str, "key": str}`.
    """
    if no_carry_forward:
        return {}, ["carry-forward disabled (no_carry_forward=true)"]
    if head_has_red_attempts(head_runs):
        return {}, ["HEAD has failed/timed-out attempt(s): carry-forward refused"]

    carried = {}
    reasons = []
    wanted_pairs = {
        (leg, fam)
        for leg, fams in LEG_REQUIRED_FAMILIES.items()
        for fam in fams
    }

    ordered = sorted(
        ancestor_runs, key=lambda r: int(r.get("id") or 0), reverse=True
    )
    checked = 0
    for run in ordered:
        rid = run.get("id")
        if not is_trusted_ancestor_run(run, repo, head_sha):
            continue
        if checked >= max_ancestors:
            reasons.append(f"stopped after inspecting {max_ancestors} ancestor runs")
            break
        checked += 1

        d = ancestor_details(rid)
        marker = marker_of(d.get("artifacts") or ())
        if marker is None:
            reasons.append(f"ancestor run {rid}: no {PLAN_PREFIX} marker")
            continue
        passed = passed_suites_by_leg(d.get("jobs") or ())
        matched_here = 0
        for leg, fam in sorted(wanted_pairs):
            if (leg, fam) in carried:
                continue
            if marker.get(fam) != head_keys.get(fam):
                continue
            if fam not in passed.get(leg, ()):
                continue
            carried[(leg, fam)] = {
                "run_id": rid,
                "sha": run.get("head_sha") or "",
                "family": fam,
                "key": head_keys[fam],
            }
            matched_here += 1
        if matched_here:
            reasons.append(
                f"ancestor run {rid} ({(run.get('head_sha') or '')[:10]}): "
                f"carried forward {matched_here} (os, suite) pair(s)"
            )
        if len(carried) == len(wanted_pairs):
            break

    return carried, reasons


def _check_version_txt_patch(patch):
    """Verify `cli/lib/version.txt` patch changes ONLY a single semver line."""
    removed, added = [], []
    for line in patch.splitlines():
        if line.startswith(("---", "+++", "@@", "diff ", "index ", "\\")):
            continue
        if line.startswith("-"):
            removed.append(line[1:].strip())
        elif line.startswith("+"):
            added.append(line[1:].strip())
    if len(removed) != 1 or len(added) != 1:
        return None, None, "cli/lib/version.txt must change exactly 1 line"
    old_v, new_v = removed[0], added[0]
    if not SEMVER_RE.fullmatch(old_v) or not SEMVER_RE.fullmatch(new_v):
        return None, None, f"cli/lib/version.txt non-semver change: {old_v!r} -> {new_v!r}"
    if old_v == new_v:
        return None, None, f"cli/lib/version.txt version unchanged ({old_v})"
    return old_v, new_v, ""


def _check_cargo_toml_patch(path, patch, want_old, want_new):
    """Verify `cli/Cargo.toml` or `cli/rt/Cargo.toml` changes ONLY its version line."""
    removed, added = [], []
    for line in patch.splitlines():
        if line.startswith(("---", "+++", "@@", "diff ", "index ", "\\")):
            continue
        if line.startswith("-"):
            m = CARGO_VERSION_LINE_RE.fullmatch(line[1:])
            if not m:
                return f"{path}: disallowed removed line {line[1:]!r}"
            removed.append(m.group(1))
        elif line.startswith("+"):
            m = CARGO_VERSION_LINE_RE.fullmatch(line[1:])
            if not m:
                return f"{path}: disallowed added line {line[1:]!r}"
            added.append(m.group(1))
    if removed != [want_old] or added != [want_new]:
        return (
            f"{path}: version change {removed} -> {added} does not match "
            f"{want_old} -> {want_new}"
        )
    return ""


def _check_cargo_lock_patch(patch, want_old, want_new):
    """Verify `Cargo.lock` changes ONLY `version = "..."` lines belonging to
    workspace members (`deno`, `denort`), with zero other edits."""
    lines = patch.splitlines()
    pairs = 0
    i = 0
    prev_context_name = None
    while i < len(lines):
        line = lines[i]
        if line.startswith(("---", "+++", "@@", "diff ", "index ", "\\")):
            if line.startswith("@@"):
                prev_context_name = None
            i += 1
            continue
        if line.startswith(" "):
            nm = LOCK_NAME_CONTEXT_RE.fullmatch(line)
            if nm:
                prev_context_name = nm.group(1)
            elif line.strip():
                # Any non-name context line resets the immediately-preceding name.
                prev_context_name = None
            i += 1
            continue
        if line.startswith("-"):
            m_old = CARGO_VERSION_LINE_RE.fullmatch(line[1:])
            if not m_old:
                return f"Cargo.lock: disallowed removed line {line[1:]!r}"
            if m_old.group(1) != want_old:
                return f"Cargo.lock: removed version {m_old.group(1)!r} != {want_old!r}"
            if prev_context_name not in VERSION_BUMP_LOCK_MEMBERS:
                return (
                    f"Cargo.lock: version change is not immediately under a "
                    f"workspace member {sorted(VERSION_BUMP_LOCK_MEMBERS)} "
                    f"(preceding name={prev_context_name!r})"
                )
            if i + 1 >= len(lines) or not lines[i + 1].startswith("+"):
                return "Cargo.lock: removed version line has no paired added line"
            m_new = CARGO_VERSION_LINE_RE.fullmatch(lines[i + 1][1:])
            if not m_new or m_new.group(1) != want_new:
                return (
                    f"Cargo.lock: disallowed paired line {lines[i + 1][1:]!r} "
                    f"(want version = {want_new!r})"
                )
            pairs += 1
            prev_context_name = None
            i += 2
            continue
        if line.startswith("+"):
            return f"Cargo.lock: unexpected unpaired added line {line[1:]!r}"
        i += 1
    if pairs == 0:
        return "Cargo.lock: no workspace-member version bump found"
    return ""


def check_version_bump_only_diff(name_statuses, file_diffs):
    """Strict line-by-line check that a diff ONLY bumps the fork version.

    name_statuses: iterable of `(status, path)` pairs (e.g. `[("M", "cli/lib/version.txt")]`).
    file_diffs: mapping `{path: unified_diff_text}`.
    Returns `(ok: bool, detail: str)`.
    """
    entries = list(name_statuses)
    if not entries:
        return False, "empty diff"
    paths = set()
    for status, path in entries:
        if status != "M":
            return False, f"disallowed change status '{status}' on {path}"
        if path not in VERSION_BUMP_ALLOWED_FILES:
            return False, f"disallowed file modified: {path}"
        paths.add(path)
    if "cli/lib/version.txt" not in paths:
        return False, "cli/lib/version.txt was not modified"
    for path in sorted(paths):
        if path not in file_diffs or not file_diffs[path]:
            return False, f"missing diff content for {path}"

    old_v, new_v, err = _check_version_txt_patch(file_diffs["cli/lib/version.txt"])
    if err:
        return False, err

    for toml_path in ("cli/Cargo.toml", "cli/rt/Cargo.toml"):
        if toml_path in paths:
            err = _check_cargo_toml_patch(toml_path, file_diffs[toml_path], old_v, new_v)
            if err:
                return False, err

    if "Cargo.lock" in paths:
        err = _check_cargo_lock_patch(file_diffs["Cargo.lock"], old_v, new_v)
        if err:
            return False, err

    return True, f"version bump {old_v} -> {new_v} ({', '.join(sorted(paths))})"


def check_version_bump_only_compare_files(files):
    """Strict version-bump check over GitHub's `/compare/{base}...{head}` `.files`
    JSON entries (`[{filename, status, patch}]`)."""
    status_map = {"modified": "M", "added": "A", "removed": "D", "renamed": "R"}
    name_statuses = []
    file_diffs = {}
    for item in files or ():
        filename = item.get("filename") or ""
        raw_status = item.get("status") or ""
        name_statuses.append((status_map.get(raw_status, raw_status or "?"), filename))
        file_diffs[filename] = item.get("patch") or ""
    return check_version_bump_only_diff(name_statuses, file_diffs)


def _split_git_diff(diff_text):
    """Split `git diff` output into `{path: per_file_diff}`."""
    out = {}
    current_path = None
    buf = []
    for line in diff_text.splitlines():
        if line.startswith("diff --git "):
            if current_path is not None:
                out[current_path] = "\n".join(buf)
            buf = [line]
            m = re.match(r"^diff --git a/(.+) b/(.+)$", line)
            current_path = m.group(2) if m else None
        else:
            buf.append(line)
    if current_path is not None:
        out[current_path] = "\n".join(buf)
    return out


def check_version_bump_only(base, head, repo_root=None):
    """Check whether `git diff <base> <head>` is strictly a version bump."""
    root = repo_root or os.getcwd()
    try:
        ns_out = subprocess.run(
            ["git", "-C", root, "diff", "--name-status", base, head],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        diff_out = subprocess.run(
            ["git", "-C", root, "diff", "--unified=3", base, head],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    except subprocess.CalledProcessError as err:
        return False, f"git diff failed: {(err.stderr or '').strip()}"

    name_statuses = []
    for line in ns_out.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        if len(parts) < 2:
            return False, f"unparsable name-status line: {line!r}"
        name_statuses.append((parts[0], parts[-1]))
    return check_version_bump_only_diff(name_statuses, _split_git_diff(diff_out))


def is_version_bump_only(base, head, repo_root=None):
    """Boolean wrapper around `check_version_bump_only`."""
    ok, _ = check_version_bump_only(base, head, repo_root=repo_root)
    return ok


def head_passed_version_bump_smoke(jobs):
    """Verify the minimal version-bump verification jobs passed on HEAD:
    `lint` (`lint / ubuntu-22.04` or `lint / ...`), `libs` (`ubuntu-22.04 / test libs`
    covering `deno_lib`), and `specs` (`ubuntu-22.04 / test specs*` covering
    `cli::version`). Returns `(ok: bool, missing: [str])`."""
    passed = {
        job.get("name") or ""
        for job in (jobs or ())
        if job.get("conclusion") == "success"
    }
    lint_ok = any(n.startswith("lint / ") or n == "lint" for n in passed)
    libs_ok = any(
        n == "ubuntu-22.04 / test libs" or n.endswith(" / test libs")
        for n in passed
    )
    specs_ok = any(
        n == "ubuntu-22.04 / test specs"
        or n.startswith("ubuntu-22.04 / test specs (")
        for n in passed
    )
    missing = []
    if not lint_ok:
        missing.append("lint")
    if not libs_ok:
        missing.append("libs:deno_lib")
    if not specs_ok:
        missing.append("specs:cli::version")
    return not missing, missing


def main(argv, env):
    if len(argv) >= 2 and argv[1] == "--keys":
        write_json = None
        if len(argv) == 4 and argv[2] == "--write-json":
            write_json = argv[3]
        elif len(argv) != 2:
            print(
                "usage: test_carry_forward.py --keys [--write-json <path>]",
                file=sys.stderr,
            )
            return 2
        repo_root = env.get("REPO_ROOT") or os.getcwd()
        keys = compute_closure_keys(repo_root)
        marker = test_plan_marker(keys)
        for family in SUITE_FAMILIES:
            print(f"K_{family}={keys[family]}")
        print(f"test_plan_marker={marker}")
        if write_json:
            payload = {
                "v": 1,
                "sha": (env.get("SHA") or "").strip(),
                "keys": keys,
                "marker": marker,
            }
            with open(write_json, "w", encoding="utf-8") as f:
                json.dump(payload, f, sort_keys=True)
                f.write("\n")
        return 0

    if len(argv) == 4 and argv[1] == "--version-bump":
        repo_root = env.get("REPO_ROOT") or os.getcwd()
        ok, detail = check_version_bump_only(argv[2], argv[3], repo_root=repo_root)
        print(f"version_bump_only={'true' if ok else 'false'}")
        print(f"version_bump_detail={detail}")
        return 0

    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv, os.environ))
