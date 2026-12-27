#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Which builds a run of denext_runtime.yml takes from an earlier run instead
of building them again.

A full run of denext_runtime.yml builds laufey, libdenort, denort/denort-slim
and the CLI for every target, hours on the slowest pool, although most stages'
inputs rarely change from commit to commit (LAUFEY_SHA stays pinned for days,
and CLI-only changes never touch libdenort or denort). The setup job asks this
script for earlier runs whose builds it may take; the jobs it names are skipped
and their artifacts downloaded from that run (download-artifact `run-id`). The
package, e2e_fork and rpm-smoke jobs still run on what is published, and on a
release tag the publish job attests every published file again in the tag run.

Stage input keys (16-hex-char SHA-256 prefixes from git tree hashes and the
job's definition in denext_runtime.yml) are stamped into each run's plan marker
artifact (`plan-v2_version=..._laufey=..._cache=..._lk=..._dk=..._bk=...`;
older `plan-v1_...` markers are still parsed for same-commit reuse):

- `lk` (laufey): LAUFEY_SHA + rust-toolchain.toml + laufey scripts + the
  `laufey:` job block. `laufey` embeds neither VERSION nor the deno commit, so
  it is reusable across commits and versions (on release tags and
  `release_version` dispatches, only from `cache=off` runs).
- `dk` (denort / libdenort): LAUFEY_SHA + Cargo.lock + Cargo.toml +
  rust-toolchain.toml + .cargo/ + runtime/ + ext/ + libs/ + cli/rt/ +
  cli/rt_desktop/ + cli/snapshot/ + cli/lib/ + denort build scripts + the
  `denort:` job block.
- `bk` (denort_bin / denort + denort-slim): GLIBC_CEILING + Cargo.lock +
  Cargo.toml + rust-toolchain.toml + .cargo/ + runtime/ + ext/ + libs/ +
  cli/rt/ + cli/snapshot/ + cli/lib/ + cli/entitlements.plist + denort_bin
  build scripts + the `denort_bin:` job block (excludes cli/standalone/,
  cli/tools/, cli/args/, cli/cache/, cli/tsc/, tests/, DENEXT.md).

Reuse modes (`MODE`):

- `tag` (default) and `release` (`release_version=true` dispatch):
  - ONLY `cache=off` runs from the same repository (never a fork), trusted
    workflow file, and trusted release branches (`development-denext`, `rel/*`,
    `train/*`, or an earlier `denext-runtime-v*` tag on a prior commit for
    `laufey`); all targets passed and live artifacts including debug symbols.
  - `laufey` may be taken across commits when `laufey` and `lk` match.
  - `denort`, `denort_bin` and `cli` require exact `head_sha`, exact workflow
    blob, exact `version` (no `+ci.*`), and `cli` only together with
    `denort_bin` from the same run.
- `ci` (branch pushes and regular dispatches without `release_version`):
  - `cache=on` or `cache=off` trusted runs from the same repository; debug
    symbols are not required.
  - `laufey` reuses across commits on matching `laufey` + `lk`.
  - `denort` (`libdenort`, which does not embed `DENEXT_VERSION`) reuses across
    commits on matching `laufey` + `dk`.
  - `denort_bin` reuses across commits on matching `bk` AND matching `version`
    (CI runs stamp `<deno_version>+ci.<bk[:8]>`, so unchanged `bk` produces the
    same version and archive names).
  - `cli` reuses only on the exact same commit and workflow blob together with
    `denort_bin` from the same run.

Never a wrong reuse: any error reading the API prints a warning and reuses
nothing, so the run builds everything. Exits 0 unless its arguments are wrong.

Usage:
  tag_reuse.py          (select earlier runs; configured by env)
  tag_reuse.py --keys   (print laufey_key, denort_key, denort_bin_key for HEAD)

Env: REPO, SHA, RUN_ID (this run), VERSION, LAUFEY_SHA, TARGETS (comma-sep),
     MODE (tag|release|ci, default tag), LAUFEY_KEY, DENORT_KEY, DENORT_BIN_KEY,
     SKIP_KINDS (optional comma-sep kinds to skip looking up), GLIBC_CEILING,
     REPO_ROOT (for --keys, default cwd), GH_TOKEN for the gh CLI.
"""

import hashlib
import json
import os
import re
import subprocess
import sys
import time

WORKFLOW = "denext_runtime.yml"
WORKFLOW_PATH = ".github/workflows/denext_runtime.yml"
TAG_PREFIX = "denext-runtime-v"
PLAN_V1_PREFIX = "plan-v1_"
PLAN_PREFIX = "plan-v2_"
STAGE_KEY_LEN = 16
MAX_CROSS_COMMIT_DETAILS = 20

TRUSTED_BRANCH_PREFIXES = ("rel/", "train/")

# kind: (job name prefix, artifact name prefixes [primary, optional symbols], needs the same laufey)
KINDS = {
    "laufey": ("laufey", ("laufey",), True),
    "denort": ("denort", ("denort", "symbols-denort"), True),
    "denort_bin": ("denort bin", ("denort-bin", "symbols-denort-bin"), False),
    "cli": ("cli", ("cli", "symbols-cli"), False),
}
ORDER = ("laufey", "denort", "denort_bin", "cli")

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

DENORT_TREE_PATHS = (
    "Cargo.lock",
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
    "Cargo.lock",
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


def extract_glibc_ceiling(workflow_text):
    m = re.search(r"^  GLIBC_CEILING:\s*['\"]?([^'\"\s#]+)['\"]?", workflow_text, re.M)
    return m.group(1) if m else ""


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
):
    """Deterministic 16-hex-char stage keys `{lk, dk, bk}` for HEAD."""
    if workflow_text is None:
        wf_path = os.path.join(repo_root, WORKFLOW_PATH)
        with open(wf_path, encoding="utf-8") as f:
            workflow_text = f.read()
    ceiling = glibc_ceiling or extract_glibc_ceiling(workflow_text)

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

    denort_lines = ls_tree(repo_root, (*DENORT_TREE_PATHS, *DENORT_SCRIPTS))
    dk = _digest(
        [
            "denort-v1",
            f"laufey_sha={laufey_sha}",
            *denort_lines,
            "---job:denort---",
            extract_job_block(workflow_text, "denort"),
        ]
    )

    denort_bin_lines = ls_tree(repo_root, (*DENORT_BIN_TREE_PATHS, *DENORT_BIN_SCRIPTS))
    bk = _digest(
        [
            "denort-bin-v1",
            f"glibc_ceiling={ceiling}",
            *denort_bin_lines,
            "---job:denort_bin---",
            extract_job_block(workflow_text, "denort_bin"),
        ]
    )

    return {"lk": lk, "dk": dk, "bk": bk}


def plan_marker(version, laufey_sha, cache, lk=None, dk=None, bk=None):
    """The plan artifact's name for a run (the setup job uploads it).
    Emits plan-v2 when stage keys are provided, else plan-v1."""
    if lk is not None or dk is not None or bk is not None:
        if not (lk and dk and bk):
            raise ValueError("plan-v2 marker requires lk, dk and bk")
        return (
            f"{PLAN_PREFIX}version={version}_laufey={laufey_sha}_cache={cache}"
            f"_lk={lk}_dk={dk}_bk={bk}"
        )
    return f"{PLAN_V1_PREFIX}version={version}_laufey={laufey_sha}_cache={cache}"


def parse_marker(name):
    """Parse a `plan-v1_...` or `plan-v2_...` artifact name, or None."""
    if name.startswith(PLAN_PREFIX):
        rest = name[len(PLAN_PREFIX):]
        is_v2 = True
    elif name.startswith(PLAN_V1_PREFIX):
        rest = name[len(PLAN_V1_PREFIX):]
        is_v2 = False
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
    if is_v2:
        for k in ("lk", "dk", "bk"):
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
    allow_cross = bool(want.get("lk") or want.get("dk") or want.get("bk"))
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
        if f"{job} / {t}" not in passed:
            return False, f"`{job} / {t}` did not pass"
        for p in want_prefixes:
            if f"{p}-{t}" not in live:
                return False, f"no artifact {p}-{t}"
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
        if strict_release:
            if not same_commit:
                return False, "another commit"
            if not same_blob:
                return False, f"another {WORKFLOW_PATH} blob"
            if not same_version:
                return False, f"built as {m['version']}, not {want['version']}"
            return True, ""
        if want.get("dk") and m.get("dk"):
            if m["dk"] != want["dk"]:
                return False, f"denort key {m['dk']} != {want['dk']}"
            return True, ""
        if not same_commit:
            return False, "another commit (no dk)"
        if not same_blob:
            return False, f"another {WORKFLOW_PATH} blob"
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

    if kind == "cli":
        if not same_commit:
            return False, "another commit"
        if not same_blob:
            return False, f"another {WORKFLOW_PATH} blob"
        if not same_version:
            return False, f"built as {m['version']}, not {want['version']}"
        return True, ""

    raise ValueError(f"unknown kind {kind}")


def select(runs, details, want):
    """({kind: run id or None}, [reasons]).

    runs: candidate workflow runs (dicts with id, event, head_branch, head_sha,
      path, repository, head_repository).
    details: run id -> {"jobs": [...], "artifacts": [...], "blob": str|None};
      it may raise.
    want: sha, repo, run_id, version, laufey_sha, targets, blob, and optionally
      mode ("tag"|"release"|"ci"), lk, dk, bk, skip_kinds, max_cross_runs.
    """
    mode = want.get("mode", "tag")
    strict_release = mode in ("tag", "release")
    require_symbols = strict_release
    skip_kinds = set(want.get("skip_kinds") or ())
    max_cross = want.get("max_cross_runs", MAX_CROSS_COMMIT_DETAILS)

    picks = {k: None for k in ORDER}
    reasons = []
    needed_primary = [k for k in ("laufey", "denort", "denort_bin") if k not in skip_kinds]
    if not needed_primary:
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
                can_match = (
                    "laufey" in needed_primary
                    and picks["laufey"] is None
                    and bool(want.get("lk"))
                )
            else:
                key_for = {"laufey": "lk", "denort": "dk", "denort_bin": "bk"}
                can_match = any(
                    picks[k] is None and bool(want.get(key_for[k]))
                    for k in needed_primary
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
            if kind != "cli" and picks[kind] is not None:
                found[kind] = (False, "already picked")
                continue
            ok, why = _stage_matches(kind, run, d, m, want, strict_release)
            if not ok:
                found[kind] = (False, why)
                continue
            found[kind] = kind_ok(
                kind, d["jobs"], d["artifacts"], want["targets"],
                require_symbols=require_symbols,
            )

        # The CLI only with the denort archives it embeds: from the run its
        # denort bin comes from, picked in the same step.
        if found["cli"][0] and not found["denort_bin"][0]:
            found["cli"] = (False, "its denort bin is not reusable")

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
            if kind == "denort_bin" and "cli" not in skip_kinds:
                ok, why = found["cli"]
                if ok:
                    picks["cli"] = rid
                    reasons.append(f"run {rid}: reusing cli")
                else:
                    reasons.append(
                        f"run {rid}: not reusing cli ({why}); it builds on this denort bin"
                    )
        if all(picks[k] is not None for k in needed_primary):
            break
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


def gh_details(repo, run_id, head_sha, blobs):
    jobs = [
        json.loads(line)
        for line in gh_lines([
            "--paginate", f"repos/{repo}/actions/runs/{run_id}/jobs?filter=latest&per_page=100",
            "--jq", ".jobs[] | {name, conclusion}",
        ])
    ]
    artifacts = [
        json.loads(line)
        for line in gh_lines([
            "--paginate", f"repos/{repo}/actions/runs/{run_id}/artifacts?per_page=100",
            "--jq", ".artifacts[] | {name, expired}",
        ])
    ]
    return {"jobs": jobs, "artifacts": artifacts, "blob": blobs.get(head_sha)}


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
        if want["lk"] or want["dk"] or want["bk"]:
            runs.extend(recent_runs_of(want["repo"]))
        by_id = {r["id"]: r for r in runs}
        return select(
            runs,
            lambda rid: details_of(want["repo"], rid, by_id[rid]["head_sha"], blobs),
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
