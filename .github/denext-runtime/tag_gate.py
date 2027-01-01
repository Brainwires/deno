#!/usr/bin/env python3
"""The release gate of denext_runtime.yml: may this commit be released?

A `denext-runtime-v*` tag publishes only when, for the tagged commit:

- a FULL `denext tests` run passed: every OS leg in REQUIRED_LEGS has a job
  that passed (a branch push runs Linux x64 only, and its other legs are
  skipped, so such a run never vouches for a release);
- NO `denext tests` run of the commit failed, timed out or failed to start,
  in any attempt, and none is still running. A crash that fails one run in
  three is a bug: re-running until one passes would ship it (the arm64 and
  macOS SIGABRTs of rc.3 and rc.6 did). A cancelled run (superseded by a
  newer push) is not a failure. The way past a red run is a new commit.
  A run GitHub left queued with no jobs for over STUCK_AFTER seconds never
  started (one sat queued for days, and neither cancel nor delete removed
  it): it doesn't hold the release, and it vouches for nothing. A run still
  going is waited for, up to PENDING_WAIT seconds, before the gate refuses:
  the tag is often pushed with the branch, whose own `denext tests` run of
  the commit (a minute on the verified-SHA guard) was in progress when the
  3.0.0-denext.27 tag build looked, and that refusal cost the release four
  hours. Waiting changes no verdict: the run must still end, and end green;
- a TARGETED `denext tests` run (a dispatch with `only`: the selected tests
  on the selected OS legs, a diagnostic for one fix) is left out entirely:
  it never vouches (it lacks most of the suites, whatever legs it ran on),
  a red one doesn't block the tag, and one still going is not waited for.
  The signal is the run's event and display title together (`is_targeted`):
  `workflow_dispatch` and a title starting with TARGETED_TITLE (the
  workflow's `run-name`, set only when `only` is not empty). For a dispatch
  the title can come from nothing but `run-name` in the workflow file at
  the commit and the inputs (a push's title is its commit message, which is
  why a push never counts as targeted, whatever its message says), and the
  API returns it with the run itself from the moment it is created, so it
  holds for a queued, cancelled or failed run that has no jobs, where a
  marker job (`targeted run marker`) would not exist yet. The marker job is
  for people reading the run; the gate does not read it;
- the commit is on development-denext, on the release branch rel/<version>
  or on its train branch (train/<version>, or train/<prerelease without
  dots>: train/denext22 for 3.0.0-denext.22, train/rc6 for 3.0.0-rc.6): a
  fix/* commit that was dispatched but never merged is not a release;
- the pinned laufey's native backend hosts (webview and CEF, C++) built on
  every release target: an earlier `denext runtime` run of this commit — or,
  when LAUFEY_SHA has not changed, a recent trusted `denext runtime` run on
  this repository (never a fork, never a pull request, never the tag's own
  run) — has a passed `laufey / <target>` job for each of LAUFEY_TARGETS, and
  each of those jobs checked out the pinned LAUFEY_SHA (its checkout step is
  named `LAUFEY_STEP <sha>`). `denext tests` never compiles those hosts (the
  `laufey` crate denort_desktop builds leaves backend-common/*.h out), so a
  Windows-only C++ error in a new laufey pin reached the tag build of
  3.0.0-denext.19 with every `denext tests` leg green. That build job is the
  one that failed, so it is the one required; laufey's own CI is not, as its
  native e2e suite fails on Windows too often to gate on;
- LAUFEY_SHA (denext_runtime.yml) equals the `rev` of the laufey dependency
  in LAUFEY_MANIFEST (cli/rt_desktop/Cargo.toml): the runtime is built with
  the hosts the crate was compiled against.

Usage: tag_gate.py
Env:   REPO (owner/name), SHA (the tagged commit), VERSION (the fork's version),
       LAUFEY_SHA (the pin), RUN_ID (the tag build's own run, left out; empty
       when the gate runs before tagging) and GH_TOKEN for the gh CLI.
       PENDING_WAIT: the most seconds to wait for `denext tests` runs of the
       commit that are still going (default 0: refuse at once).
       LAUFEY_MANIFEST overrides the Cargo.toml path (relative to the
       working directory, the repository root).
Prints the full run's id as `full_run=<id>` and the laufey run's id as
`laufey_run=<id>` and exits 0, or prints every reason with an `::error::`
prefix and exits 1.

Usage: tag_gate.py --prerelease-flag <version>
Prints `--prerelease` when the GitHub release of <version> is marked a
pre-release (see `is_prerelease`), else nothing.

Usage: tag_gate.py --latest <version> [<other release version>...]
Prints `true` when the release of <version> becomes the repository's
"Latest": it is not a pre-release and no other version given is newer (the
fork's order, `version_key`), else `false`.
"""

import concurrent.futures
import json
import os
import re
import subprocess
import sys
import time
from datetime import datetime, timezone

_HERE = os.path.dirname(os.path.abspath(__file__))
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)
import test_carry_forward as tcf  # noqa: E402

WORKFLOW = "denext_tests.yml"
RUNTIME_WORKFLOW = "denext_runtime.yml"
RUNTIME_WORKFLOW_PATH = ".github/workflows/denext_runtime.yml"
TRUSTED_LAUFEY_BRANCH_PREFIXES = ("rel/", "train/", "denext-runtime-v")
MAX_RECENT_LAUFEY_RUNS = 50
# Every release target's `laufey / <target>` job (plan_matrix.py's
# ALL_TARGETS; tag_gate_test.py checks the two agree).
LAUFEY_TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
)
# denext_runtime.yml's laufey checkout step is named this plus the commit it
# checked out, so a job's step list says which laufey it built.
LAUFEY_STEP = "Check out laufey"
LAUFEY_MANIFEST = "cli/rt_desktop/Cargo.toml"
LAUFEY_SUMS_LOCK = "cli/laufey_sums.lock"
LAUFEY_REPOSITORY = "Brainwires/laufey"
LAUFEY_CI_WORKFLOW = "ci.yml"
LAUFEY_CI_WORKFLOW_PATH = ".github/workflows/ci.yml"
LAUFEY_MIN_ARCHIVES = 18
# Passing jobs required on a Brainwires/laufey `ci.yml` run to vouch for a
# published Laufey release pinned in `cli/laufey_sums.lock` (every backend host
# archive target + lint + capi tests; `webview / x86_64-unknown-linux-gnu` must
# appear at least twice for GTK 3 + GTK 4).
LAUFEY_CI_REQUIRED_JOBS = (
    "lint",
    "cargo test (capi)",
    "cef / aarch64-apple-darwin",
    "cef / aarch64-unknown-linux-gnu",
    "cef / x86_64-apple-darwin",
    "cef / x86_64-pc-windows-msvc",
    "cef / x86_64-unknown-linux-gnu",
    "webview / aarch64-apple-darwin",
    "webview / aarch64-pc-windows-msvc",
    "webview / aarch64-unknown-linux-gnu",
    "webview / x86_64-apple-darwin",
    "webview / x86_64-pc-windows-msvc",
    "webview / x86_64-unknown-linux-gnu",
)
REQUIRED_LEGS = (
    "macos-15",
    "windows-2022",
    "ubuntu-22.04",
    "macos-15-intel",
    "ubuntu-22.04-arm",
    "windows-11-arm",
)
RED = ("failure", "timed_out", "startup_failure")
# The start of a targeted run's display title (denext_tests.yml's run-name:
# `denext tests (targeted: <only> on <os>)`).
TARGETED_TITLE = "denext tests (targeted: "


def is_targeted(event, display_title):
    """Whether a `denext tests` run is a targeted dispatch (see the module
    docstring): a `workflow_dispatch` whose title is the targeted run-name."""
    return event == "workflow_dispatch" and (display_title or "").startswith(
        TARGETED_TITLE
    )
# A run (or attempt) GitHub concludes `failure` with no job that failed or
# timed out lost its jobs to the runner pool ("not acquired by Runner of type
# hosted"): GitHub cancels them and marks the run failed. No test failed, so it
# isn't red; it still never vouches, since only a green run with every leg does.
NO_RUNNER = "no_runner"


def classify(conclusion, job_conclusions):
    """The conclusion the gate counts for one attempt: `failure` becomes
    NO_RUNNER when none of the attempt's jobs failed or timed out."""
    if conclusion != "failure" or not job_conclusions:
        return conclusion
    if any(c in ("failure", "timed_out") for c in job_conclusions):
        return conclusion
    return NO_RUNNER
# A run still `queued` with no jobs this long after it was created never
# started: GitHub can leave one so for days, beyond cancel and delete.
STUCK_AFTER = 3600


def is_stuck(status, job_count, created_at, now):
    """Whether a run never started: queued, no jobs, older than STUCK_AFTER.

    created_at: the API's ISO time (`2026-11-04T17:02:01Z`); now: a
    timezone-aware datetime."""
    if status != "queued" or job_count != 0 or not created_at:
        return False
    created = datetime.fromisoformat(created_at.replace("Z", "+00:00"))
    return (now - created).total_seconds() > STUCK_AFTER


# `compare/<sha>...<branch>`: the branch contains the commit.
CONTAINED = ("ahead", "identical")


def train_branches(version):
    """The train branches a release of `version` may be assembled on:
    `train/<version>`, and `train/<prerelease without dots>` (train/denext22
    for 3.0.0-denext.22, train/rc6 for 3.0.0-rc.6)."""
    branches = [f"train/{version}"]
    pre = version.split("+", 1)[0].partition("-")[2]
    if pre:
        branches.append(f"train/{pre.replace('.', '')}")
    return branches


def release_branches(version):
    return ["development-denext", f"rel/{version}"] + train_branches(version)


def is_prerelease(version):
    """Whether the GitHub release of `version` is marked a pre-release: only
    a release candidate (`3.0.0-rc.N`). After its last release candidate the
    fork releases `3.0.0-denext.N`, its stable line, as full releases (the
    repository's "Latest"), and denext orders them after every `rc.N`.
    """
    pre = version.split("+", 1)[0].partition("-")[2]
    return pre == "rc" or pre.startswith("rc.")


# The fork's own-version line: on this core, every `denext.N` prerelease is
# newer than every `rc.N` one (semver's ASCII order would put `d` below `r`).
# denext orders the fork's versions the same way (compareDenoVersions).
OWN_LINE_CORE = (3, 0, 0)
OWN_LINE_RANK = {"rc": 0, "denext": 1}


def version_key(version):
    """A sort key for a release version, or None when it isn't semver.

    Semver precedence (build metadata ignored), except that on the 3.0.0
    core `3.0.0-rc.N` < `3.0.0-denext.N`: `2.9.7-denext.22` < `3.0.0-rc.1`
    < `3.0.0-rc.10` < `3.0.0-denext.1` < `3.0.0-denext.10` < `3.0.0`.
    """
    m = re.fullmatch(
        r"(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?",
        version,
    )
    if not m:
        return None
    core = tuple(int(x) for x in m.group(1, 2, 3))
    if m.group(4) is None:
        # A release sorts after every prerelease of the same core.
        return core + ((1,),)
    parts = m.group(4).split(".")
    rank = OWN_LINE_RANK.get(parts[0], -1) if core == OWN_LINE_CORE else -1
    ids = tuple(
        (0, int(p), "") if p.isdigit() else (1, 0, p) for p in parts
    )
    return core + ((0, rank) + ids,)


def is_latest(version, others):
    """Whether the release of `version` is marked the repository's "Latest":
    never a pre-release, and only when no other release is newer."""
    mine = version_key(version)
    if mine is None:
        raise SystemExit(f"::error::'{version}' is not a semver version")
    if is_prerelease(version):
        return False
    keys = [k for k in (version_key(v) for v in others) if k is not None]
    return all(mine >= k for k in keys)


def evaluate(
    runs,
    legs_of,
    contained_in,
    carry_forward=None,
    head_suites=None,
    version_bump=None,
):
    """The verdict for one commit.

    runs: every `denext tests` run of the commit, each a dict with `id`,
      `status`, `conclusion` and `attempts` (the conclusions of its earlier
      attempts, oldest first; empty for a run never re-run), and `stuck`
      when it never started (`is_stuck`), or `targeted` for a targeted
      dispatch (`is_targeted`): such a run is left out.
    legs_of: run id -> the OS legs that have a passed job in that run.
    contained_in: branch name -> whether it contains the commit.
    carry_forward: optional mapping `{(leg, family): {"run_id", "sha", "family", "key"}}`
      from `test_carry_forward.select_carry_forward(...)` over trusted ancestor
      runs whose closure keys match HEAD.
    head_suites: optional mapping `{leg: set(passed_families)}` from HEAD's own
      green runs, combined with `carry_forward`.
    version_bump: optional dict `{"ok": bool, "detail": str, "parent_sha": str,
      "parent_full_run": int|None, "head_run_id": int|None, "head_jobs": [...]}`
      for the strict version-bump fast-path.
    Returns (full_run_id or None, [errors]).
    """
    errors = []
    for r in runs:
        if r.get("stuck"):
            print(
                f"denext tests run {r['id']} is stuck in the queue with no"
                " jobs: not counted"
            )
    for r in runs:
        if r.get("targeted") and not r.get("stuck"):
            print(
                f"denext tests run {r['id']} is a targeted run (a diagnostic"
                " dispatch with `only`): not counted"
            )
    runs = [r for r in runs if not r.get("stuck") and not r.get("targeted")]
    pending = [r["id"] for r in runs if r["status"] != "completed"]
    if pending:
        errors.append(
            "denext tests runs still in progress for this commit: "
            + ", ".join(map(str, pending))
            + " (wait for them before tagging)"
        )
    red = []
    for r in runs:
        conclusions = list(r.get("attempts", [])) + [r["conclusion"]]
        for attempt, conclusion in enumerate(conclusions, 1):
            if conclusion in RED:
                red.append(f"{r['id']} (attempt {attempt}: {conclusion})")
    if red:
        errors.append(
            "denext tests failed on this commit: "
            + ", ".join(red)
            + ". A re-run that passes does not clear a failure: fix it (or"
            " name the flake and its fix) in a new commit and tag that"
        )
    full_run = None
    for r in sorted(runs, key=lambda r: r["id"]):
        if r["status"] != "completed" or r["conclusion"] != "success":
            continue
        legs = set(legs_of(r["id"]))
        missing = [leg for leg in REQUIRED_LEGS if leg not in legs]
        if not missing:
            full_run = r["id"]
            break
        print(f"denext tests run {r['id']} lacks: {' '.join(missing)}")

    # Input-closure carry-forward and strict version-bump fast-path: ONLY when
    # HEAD has zero red attempts and zero pending runs.
    if full_run is None and not red and not pending:
        if carry_forward:
            head_covered = head_suites or {}
            uncovered = []
            used_entries = []
            for leg in REQUIRED_LEGS:
                for fam in tcf.LEG_REQUIRED_FAMILIES.get(leg, ()):
                    if fam in head_covered.get(leg, ()):
                        continue
                    entry = carry_forward.get((leg, fam))
                    if entry is not None:
                        used_entries.append((leg, fam, entry))
                    else:
                        uncovered.append(f"{leg}:{fam}")
            if not uncovered and used_entries:
                by_run = {}
                for leg, fam, entry in used_entries:
                    rid = entry["run_id"]
                    by_run.setdefault(rid, []).append(f"{leg}:{fam}={entry['key']}")
                for rid in sorted(by_run):
                    print(
                        f"carry-forward accepted from run {rid}: "
                        + ", ".join(by_run[rid])
                    )
                full_run = max(by_run)
        if full_run is None and version_bump and version_bump.get("ok"):
            parent_run = version_bump.get("parent_full_run")
            smoke_ok, missing_smoke = tcf.head_passed_version_bump_smoke(
                version_bump.get("head_jobs") or ()
            )
            if parent_run is not None and smoke_ok:
                print(
                    f"version-bump fast-path accepted ({version_bump.get('detail', '')}): "
                    f"parent {(version_bump.get('parent_sha') or '')[:10]} passed full matrix "
                    f"in run {parent_run}; HEAD passed lint + libs:deno_lib + specs:cli::version "
                    f"(run {version_bump.get('head_run_id')})"
                )
                full_run = parent_run
            elif parent_run is not None:
                print(
                    "version-bump fast-path not satisfied: HEAD missing "
                    + ", ".join(missing_smoke)
                )

    if full_run is None:
        errors.append(
            "no successful full 'denext tests' run (legs: "
            + ", ".join(REQUIRED_LEGS)
            + ") for this commit: push it to development-denext (or run 'gh"
            " workflow run denext_tests.yml --ref <branch> -f full=true') and"
            " wait for it to pass before tagging"
        )
    if not any(contained_in.values()):
        errors.append(
            "the commit is on none of "
            + ", ".join(contained_in)
            + ": land it (fast-forward development-denext, or push the"
            " release or train branch) before tagging"
        )
    return full_run, errors


def pinned_rev(manifest):
    """The `rev` of the laufey git dependency in Cargo.toml text, or None."""
    m = re.search(
        r'^laufey\s*=\s*\{[^}\n]*\brev\s*=\s*"([0-9a-f]{40})"',
        manifest,
        re.MULTILINE,
    )
    return m.group(1) if m else None


def check_pin(laufey_sha, manifest):
    """[errors]: LAUFEY_SHA must be a full commit and equal Cargo.toml's rev."""
    if not re.fullmatch(r"[0-9a-f]{40}", laufey_sha or ""):
        return [f"LAUFEY_SHA '{laufey_sha}' is not a full laufey commit SHA"]
    rev = pinned_rev(manifest)
    if rev is None:
        return [f"no laufey = {{ ..., rev = \"<sha>\" }} line in {LAUFEY_MANIFEST}"]
    if rev != laufey_sha:
        return [
            f"denext_runtime.yml pins LAUFEY_SHA {laufey_sha}, but"
            f" {LAUFEY_MANIFEST} builds the laufey crate at {rev}: move both"
            " to the same commit"
        ]
    return []


def laufey_targets_built(jobs, laufey_sha):
    """The LAUFEY_TARGETS a run's jobs built green from `laufey_sha`.

    jobs: the run's jobs, each a dict with `name`, `conclusion` and `steps`
    (the step names)."""
    want = f"{LAUFEY_STEP} {laufey_sha}"
    built = set()
    for job in jobs:
        name = job.get("name") or ""
        if not name.startswith("laufey / ") or job.get("conclusion") != "success":
            continue
        if want not in (job.get("steps") or []):
            continue
        built.add(name[len("laufey / "):])
    return [t for t in LAUFEY_TARGETS if t in built]


def trusted_laufey_run(run, repo, own_run):
    """Whether a recent `denext runtime` run on another commit is trusted to
    vouch that `LAUFEY_SHA` compiled on every release target: same repository
    (never a fork), workflow path is denext_runtime.yml, not `own_run`, and a
    trusted event/branch (dispatch, development-denext, rel/*, train/*, or an
    earlier denext-runtime-v* tag)."""
    if str(run.get("id")) == str(own_run or ""):
        return False
    if run.get("repository") != repo or run.get("head_repository") != repo:
        return False
    if run.get("path") != RUNTIME_WORKFLOW_PATH:
        return False
    event, branch = run.get("event"), run.get("head_branch") or ""
    if event == "workflow_dispatch":
        return branch == "development-denext" or branch.startswith(("rel/", "train/"))
    if event == "push":
        return branch == "development-denext" or branch.startswith(
            TRUSTED_LAUFEY_BRANCH_PREFIXES
        )
    return False


def parse_laufey_sums_lock(text):
    """Parse `cli/laufey_sums.lock` into `{"version", "commit", "archives"}`."""
    version = None
    commit = None
    archives = []
    for raw in (text or "").splitlines():
        line = raw.strip()
        if not line:
            continue
        m_ver = re.fullmatch(r"#\s*version:\s*(v\S+)", line)
        if m_ver:
            version = m_ver.group(1)
            continue
        m_sha = re.fullmatch(r"#\s*commit:\s*([0-9a-f]{40})", line)
        if m_sha:
            commit = m_sha.group(1)
            continue
        if line.startswith("#"):
            continue
        m_entry = re.fullmatch(
            r"([0-9a-f]{64})  (laufey-\S+\.(?:tar\.gz|zip))", line
        )
        if m_entry:
            archives.append(m_entry.group(2))
    return {"version": version, "commit": commit, "archives": archives}


def trusted_laufey_ci_run(run, laufey_repo):
    """Whether a `Brainwires/laufey` `ci.yml` run is a completed, green,
    same-repo run (never a fork or PR) eligible to vouch for a release."""
    if run.get("repository") != laufey_repo or run.get("head_repository") != laufey_repo:
        return False
    if run.get("path") != LAUFEY_CI_WORKFLOW_PATH:
        return False
    if run.get("status") != "completed" or run.get("conclusion") != "success":
        return False
    return (run.get("event") or "") in ("push", "workflow_dispatch")


def laufey_ci_vouched(jobs):
    """Return `(ok, missing_jobs)` for a `Brainwires/laufey` `ci.yml` run."""
    passed = {}
    for job in jobs:
        if job.get("conclusion") == "success":
            name = job.get("name") or ""
            passed[name] = passed.get(name, 0) + 1
    missing = [n for n in LAUFEY_CI_REQUIRED_JOBS if passed.get(n, 0) < 1]
    if passed.get("webview / x86_64-unknown-linux-gnu", 0) < 2:
        if "webview / x86_64-unknown-linux-gnu" not in missing:
            missing.append("webview / x86_64-unknown-linux-gnu (x2: gtk3 + gtk4)")
    return (not missing), missing


def evaluate_laufey_release(
    laufey_sha,
    sums_lock_text,
    laufey_repo,
    release_of,
    tag_commit_of,
    ci_runs_of,
    ci_jobs_of,
):
    """Check whether a published `Brainwires/laufey` release pinned in
    `cli/laufey_sums.lock` vouches that `laufey_sha` built green on every
    target in Laufey's own full-matrix CI.

    Fail-closed: requires exact commit match in `cli/laufey_sums.lock`, at
    least `LAUFEY_MIN_ARCHIVES` pinned archives, a non-draft GitHub Release
    for that tag, the tag peeling to `laufey_sha`, and a completed green
    same-repo `ci.yml` run on `laufey_sha` passing `LAUFEY_CI_REQUIRED_JOBS`.
    Returns `(vouch_id or None, detail)`.
    """
    parsed = parse_laufey_sums_lock(sums_lock_text)
    version = parsed["version"]
    commit = parsed["commit"]
    archives = parsed["archives"]
    if not version or not commit:
        return None, f"{LAUFEY_SUMS_LOCK} missing version/commit directives"
    if commit != laufey_sha:
        return (
            None,
            f"{LAUFEY_SUMS_LOCK} pins commit {commit[:10]}, not {laufey_sha[:10]}",
        )
    if len(archives) < LAUFEY_MIN_ARCHIVES:
        return (
            None,
            f"{LAUFEY_SUMS_LOCK} lists {len(archives)} archives (need >= {LAUFEY_MIN_ARCHIVES})",
        )
    release = release_of(version)
    if not release or release.get("draft", True) or release.get("tag_name") != version:
        return None, f"no published non-draft release {laufey_repo}@{version}"
    tag_commit = tag_commit_of(version)
    if tag_commit != laufey_sha:
        return (
            None,
            f"tag {laufey_repo}@{version} points to {tag_commit or '<missing>'}, not {laufey_sha}",
        )
    runs = [r for r in ci_runs_of(laufey_sha) if trusted_laufey_ci_run(r, laufey_repo)]
    runs.sort(key=lambda r: int(r["id"]), reverse=True)
    for run in runs:
        ok, _missing = laufey_ci_vouched(ci_jobs_of(run["id"]))
        if ok:
            return (
                f"release:{version}@{run['id']}",
                f"laufey release {laufey_repo}@{version} (ci run {run['id']}) vouches for {laufey_sha[:10]}",
            )
    return (
        None,
        f"no green full-matrix {laufey_repo} ci.yml run found for {laufey_sha[:10]}",
    )


def evaluate_laufey(
    runs,
    jobs_of,
    laufey_sha,
    repo,
    sha,
    branches,
    recent_runs=(),
    own_run="",
    max_recent=MAX_RECENT_LAUFEY_RUNS,
    release_vouch=None,
):
    """(laufey_run_id or None, [errors]).

    runs: the ids of the commit's `denext runtime` runs, the tag build's
      own run left out.
    recent_runs: optional recent `denext runtime` run dicts (same repo, checked
      via `trusted_laufey_run`) examined newest-first if no run of `sha` itself
      built `laufey_sha` on every target (e.g. when `laufey` was reused across
      commits or `development-denext` ran fast-smoke).
    jobs_of: run id -> its jobs (see laufey_targets_built).
    branches: where the commit may be dispatched from (for the message).
    release_vouch: optional `(vouch_id, detail)` from `evaluate_laufey_release`.
    """
    seen = set()
    for run_id in sorted(runs):
        seen.add(run_id)
        built = laufey_targets_built(jobs_of(run_id), laufey_sha)
        missing = [t for t in LAUFEY_TARGETS if t not in built]
        if not missing:
            return run_id, []
        print(
            f"denext runtime run {run_id} did not build laufey {laufey_sha}"
            f" green for: {' '.join(missing)}"
        )
    checked = 0
    for run in sorted(recent_runs, key=lambda r: int(r["id"]), reverse=True):
        run_id = run.get("id")
        if run_id in seen or not trusted_laufey_run(run, repo, own_run):
            continue
        seen.add(run_id)
        if checked >= max_recent:
            break
        checked += 1
        built = laufey_targets_built(jobs_of(run_id), laufey_sha)
        missing = [t for t in LAUFEY_TARGETS if t not in built]
        if not missing:
            print(
                f"denext runtime run {run_id} (commit {run.get('head_sha', '')[:10]})"
                f" built laufey {laufey_sha} green on every target"
            )
            return run_id, []
    if release_vouch:
        vouch_id, detail = release_vouch
        if vouch_id:
            print(detail)
            return vouch_id, []
        if detail:
            print(f"laufey release vouch not satisfied: {detail}")
    return None, [
        f"no denext runtime run of this commit (or recent trusted run) built"
        f" the pinned laufey ({laufey_sha}) green on every target"
        f" ({', '.join(LAUFEY_TARGETS)}), and no verified published laufey"
        " release vouched for it."
        " 'denext tests' never compiles laufey's C++ backend hosts, so a"
        " release needs that build first. Either publish a verified laufey"
        " release pinned in cli/laufey_sums.lock, or dispatch from a branch"
        f" whose head is {sha} ({' or '.join(branches)}): 'gh workflow run"
        f" {RUNTIME_WORKFLOW} -R {repo} --ref <branch> -f targets=all"
        " -f laufey_only=true' (leave laufey_ref and reuse_laufey_run_id empty"
        " and cli_only off), wait for every 'laufey / <target>' job to pass,"
        " then push the tag again on the same commit"
    ]


# How often wait_for_pending looks again.
PENDING_POLL = 30


def pending_wait(value):
    """PENDING_WAIT as whole seconds; unset, empty or not a number: 0."""
    try:
        return max(0, int((value or "").strip() or 0))
    except ValueError:
        return 0


def pending_runs(runs):
    """The ids of the runs that hold the release because they are still
    going (`evaluate`'s rule: not completed, not stuck in the queue and not
    a targeted run)."""
    return [
        r["id"]
        for r in runs
        if not r.get("stuck")
        and not r.get("targeted")
        and r["status"] != "completed"
    ]


def wait_for_pending(
    fetch, wait, poll=PENDING_POLL, sleep=time.sleep, clock=time.monotonic
):
    """The commit's runs (`fetch()`), read again every `poll` seconds while
    one is still going, for at most `wait` seconds (each wait is reported on
    stderr, which the workflow shows as it happens). Returns the last read:
    `evaluate` then refuses whatever is still going, and whatever ended red.
    """
    deadline = clock() + wait
    runs = fetch()
    while True:
        pending = pending_runs(runs)
        left = deadline - clock()
        if not pending or left <= 0:
            return runs
        print(
            "denext tests runs still in progress for this commit: "
            + ", ".join(map(str, pending))
            + f"; waiting up to {int(left)}s more for them",
            file=sys.stderr,
            flush=True,
        )
        sleep(min(poll, left))
        runs = fetch()


GH_ATTEMPTS = 4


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
    now = datetime.now(timezone.utc)
    runs = []
    for line in gh_lines(
        [
            "--paginate",
            f"repos/{repo}/actions/workflows/{WORKFLOW}/runs"
            f"?head_sha={sha}&per_page=100",
            "--jq",
            ".workflow_runs[] | {id, status, conclusion, run_attempt,"
            " created_at, event, display_title}",
        ]
    ):
        run = json.loads(line)
        if is_targeted(run.get("event"), run.get("display_title")):
            # Left out by `evaluate`: its attempts and jobs are not read.
            run["targeted"] = True
            runs.append(run)
            continue
        if run["status"] == "queued":
            count = int(
                gh_lines(
                    [
                        f"repos/{repo}/actions/runs/{run['id']}/jobs?per_page=1",
                        "--jq",
                        ".total_count",
                    ]
                )[0]
            )
            run["stuck"] = is_stuck(
                run["status"], count, run.get("created_at"), now
            )
        # A re-run replaces the run's conclusion: read each earlier attempt
        # (`--jq` prints a string unquoted; a null conclusion prints "null").
        last = int(run.get("run_attempt") or 1)
        run["attempts"] = [
            attempt_conclusion(
                repo,
                run["id"],
                n,
                gh_lines(
                    [
                        f"repos/{repo}/actions/runs/{run['id']}/attempts/{n}",
                        "--jq",
                        ".conclusion",
                    ]
                )[0],
            )
            for n in range(1, last)
        ]
        run["conclusion"] = attempt_conclusion(
            repo, run["id"], last, run["conclusion"]
        )
        runs.append(run)
    return runs


def attempt_conclusion(repo, run_id, attempt, conclusion):
    if conclusion != "failure":
        return conclusion
    jobs = gh_lines(
        [
            "--paginate",
            f"repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs"
            "?per_page=100",
            "--jq",
            ".jobs[] | .conclusion",
        ]
    )
    return classify(conclusion, jobs)


def gh_legs(repo, run_id):
    # "Leg / job" names: the leg is the reusable workflow's caller job name.
    names = gh_lines(
        [
            "--paginate",
            f"repos/{repo}/actions/runs/{run_id}/jobs?per_page=100",
            "--jq",
            '.jobs[] | select(.conclusion == "success") | .name',
        ]
    )
    return {name.split(" / ", 1)[0] for name in names if " / " in name}


def gh_contains(repo, sha, branch):
    result = subprocess.run(
        [
            "gh",
            "api",
            f"repos/{repo}/compare/{sha}...{branch}",
            "--jq",
            ".status",
        ],
        capture_output=True,
        text=True,
    )
    # A missing branch (404) contains nothing.
    return result.returncode == 0 and result.stdout.strip() in CONTAINED


def gh_runtime_runs(repo, sha, own_run):
    """The ids of the commit's `denext runtime` runs, `own_run` left out."""
    ids = gh_lines(
        [
            "--paginate",
            f"repos/{repo}/actions/workflows/{RUNTIME_WORKFLOW}/runs"
            f"?head_sha={sha}&per_page=100",
            "--jq",
            ".workflow_runs[] | .id",
        ]
    )
    return [int(i) for i in ids if i.strip() != str(own_run or "").strip()]


def gh_recent_runtime_runs(repo):
    """Newest page of `denext runtime` runs on `repo` (no pagination, capped
    at 50) for cross-commit LAUFEY_SHA verification."""
    return [
        json.loads(line)
        for line in gh_lines(
            [
                f"repos/{repo}/actions/workflows/{RUNTIME_WORKFLOW}/runs"
                "?per_page=50",
                "--jq",
                ".workflow_runs[] | {id, event, head_branch, head_sha, path,"
                " repository: .repository.full_name,"
                " head_repository: .head_repository.full_name}",
            ]
        )
    ]


def gh_laufey_jobs(repo, run_id):
    return [
        json.loads(line)
        for line in gh_lines(
            [
                "--paginate",
                f"repos/{repo}/actions/runs/{run_id}/jobs?per_page=100",
                "--jq",
                '.jobs[] | select(.name | startswith("laufey / "))'
                " | {name, conclusion, steps: [.steps[]?.name]}",
            ]
        )
    ]


def gh_laufey_release(laufey_repo, tag):
    """Fetch a GitHub Release by tag from `laufey_repo`, or None on 404."""
    try:
        lines = gh_lines(
            [
                f"repos/{laufey_repo}/releases/tags/{tag}",
                "--jq",
                "{tag_name, draft, prerelease}",
            ]
        )
        return json.loads(lines[0]) if lines else None
    except subprocess.CalledProcessError:
        return None


def gh_laufey_tag_commit(laufey_repo, tag):
    """Peel a tag ref in `laufey_repo` (lightweight or annotated) to its commit SHA."""
    try:
        lines = gh_lines(
            [
                f"repos/{laufey_repo}/git/ref/tags/{tag}",
                "--jq",
                "{type: .object.type, sha: .object.sha}",
            ]
        )
        if not lines:
            return None
        obj = json.loads(lines[0])
        for _ in range(3):
            if obj.get("type") == "commit":
                return obj.get("sha")
            if obj.get("type") != "tag" or not obj.get("sha"):
                return None
            tlines = gh_lines(
                [
                    f"repos/{laufey_repo}/git/tags/{obj['sha']}",
                    "--jq",
                    "{type: .object.type, sha: .object.sha}",
                ]
            )
            if not tlines:
                return None
            obj = json.loads(tlines[0])
        return None
    except subprocess.CalledProcessError:
        return None


def gh_laufey_ci_runs(laufey_repo, sha):
    return [
        json.loads(line)
        for line in gh_lines(
            [
                "--paginate",
                f"repos/{laufey_repo}/actions/workflows/{LAUFEY_CI_WORKFLOW}/runs"
                f"?head_sha={sha}&per_page=100",
                "--jq",
                ".workflow_runs[] | {id, event, head_branch, head_sha, path,"
                " status, conclusion, repository: .repository.full_name,"
                " head_repository: .head_repository.full_name}",
            ]
        )
    ]


def gh_laufey_ci_jobs(laufey_repo, run_id):
    return [
        json.loads(line)
        for line in gh_lines(
            [
                "--paginate",
                f"repos/{laufey_repo}/actions/runs/{run_id}/jobs?filter=latest&per_page=100",
                "--jq",
                ".jobs[] | {name, conclusion}",
            ]
        )
    ]


def gh_recent_test_runs(repo):
    """Newest page of `denext_tests.yml` runs on `repo` for carry-forward lookup."""
    return [
        json.loads(line)
        for line in gh_lines(
            [
                f"repos/{repo}/actions/workflows/{WORKFLOW}/runs?per_page=50",
                "--jq",
                ".workflow_runs[] | {id, event, head_branch, head_sha, path,"
                " status, conclusion, run_attempt, display_title,"
                " repository: .repository.full_name,"
                " head_repository: .head_repository.full_name}",
            ]
        )
    ]


def gh_test_run_details(repo, run_id):
    jobs = [
        json.loads(line)
        for line in gh_lines(
            [
                "--paginate",
                f"repos/{repo}/actions/runs/{run_id}/jobs?filter=latest&per_page=100",
                "--jq",
                ".jobs[] | {name, conclusion}",
            ]
        )
    ]
    artifacts = [
        json.loads(line)
        for line in gh_lines(
            [
                "--paginate",
                f"repos/{repo}/actions/runs/{run_id}/artifacts?per_page=100",
                "--jq",
                ".artifacts[] | {name, expired}",
            ]
        )
    ]
    return {"jobs": jobs, "artifacts": artifacts}


def _probe_carry_forward_and_version_bump(repo, sha, head_runs, no_carry_forward=False):
    """Best-effort, fail-closed probe of trusted ancestor carry-forward and the
    strict version-bump fast-path. Any API or git error returns `(None, None, None)`."""
    if no_carry_forward:
        return None, None, None
    try:
        head_jobs = []
        head_green_run = None
        for r in sorted(head_runs, key=lambda x: x["id"], reverse=True):
            if r.get("stuck") or r.get("targeted"):
                continue
            if r["status"] == "completed" and r["conclusion"] == "success":
                head_green_run = r["id"]
                head_jobs.extend(gh_test_run_details(repo, r["id"])["jobs"])
        head_suites = tcf.passed_suites_by_leg(head_jobs)

        # 1. Input-closure carry-forward from trusted ancestor runs.
        carried = None
        try:
            head_keys = tcf.compute_closure_keys(os.getcwd())
            recent = gh_recent_test_runs(repo)
            multi_attempt = [
                (anc, n)
                for anc in recent
                for n in range(1, int(anc.get("run_attempt") or 1))
            ]
            attempt_results = {}
            if multi_attempt:
                def _fetch_attempt(item):
                    anc, n = item
                    conc = gh_lines(
                        [
                            f"repos/{repo}/actions/runs/{anc['id']}/attempts/{n}",
                            "--jq",
                            ".conclusion",
                        ]
                    )[0]
                    return (anc["id"], n), attempt_conclusion(repo, anc["id"], n, conc)

                with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                    for key, val in pool.map(_fetch_attempt, multi_attempt):
                        attempt_results[key] = val
            for anc in recent:
                last = int(anc.get("run_attempt") or 1)
                anc["attempts"] = [
                    attempt_results[(anc["id"], n)] for n in range(1, last)
                ]
            carried, _ = tcf.select_carry_forward(
                head_runs=head_runs,
                head_keys=head_keys,
                ancestor_runs=recent,
                ancestor_details=lambda rid: gh_test_run_details(repo, rid),
                repo=repo,
                head_sha=sha,
                no_carry_forward=no_carry_forward,
            )
        except Exception:  # noqa: BLE001 - fail closed
            carried = None

        # 2. Strict version-bump fast-path against parent commit.
        version_bump = None
        try:
            parents = gh_lines(
                [f"repos/{repo}/commits/{sha}", "--jq", ".parents[].sha"]
            )
            if len(parents) == 1:
                parent_sha = parents[0].strip()
                compare_raw = gh_lines(
                    [
                        f"repos/{repo}/compare/{parent_sha}...{sha}",
                        "--jq",
                        "{files: [.files[] | {filename, status, patch}]}",
                    ]
                )
                compare_obj = json.loads("\n".join(compare_raw))
                ok, detail = tcf.check_version_bump_only_compare_files(
                    compare_obj.get("files") or ()
                )
                if ok:
                    parent_runs = gh_runs(repo, parent_sha)
                    parent_full, parent_errs = evaluate(
                        parent_runs,
                        lambda rid: gh_legs(repo, rid),
                        {"parent": True},
                    )
                    if parent_full is not None and not parent_errs:
                        version_bump = {
                            "ok": True,
                            "detail": detail,
                            "parent_sha": parent_sha,
                            "parent_full_run": parent_full,
                            "head_run_id": head_green_run,
                            "head_jobs": head_jobs,
                        }
        except Exception:  # noqa: BLE001 - fail closed
            version_bump = None

        return carried, head_suites, version_bump
    except Exception:  # noqa: BLE001 - fail closed
        return None, None, None


def read_manifest(path):
    try:
        with open(path, encoding="utf-8") as f:
            return f.read()
    except OSError:
        return ""


def main():
    env = os.environ
    repo, sha, version = env["REPO"], env["SHA"], env["VERSION"]
    laufey_sha = env.get("LAUFEY_SHA", "")
    no_cf = (env.get("NO_CARRY_FORWARD") or "").strip().lower() in (
        "1",
        "true",
        "yes",
        "on",
    )
    runs = wait_for_pending(
        lambda: gh_runs(repo, sha), pending_wait(env.get("PENDING_WAIT"))
    )
    branches = release_branches(version)
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(branches)) as pool:
        contained_in = dict(
            zip(
                branches,
                pool.map(lambda b: gh_contains(repo, sha, b), branches),
            )
        )
    full_run, errors = evaluate(
        runs, lambda run_id: gh_legs(repo, run_id), contained_in
    )
    if full_run is None and not tcf.head_has_red_attempts(runs) and not pending_runs(runs):
        carried, head_suites, version_bump = _probe_carry_forward_and_version_bump(
            repo, sha, runs, no_carry_forward=no_cf
        )
        if carried or version_bump:
            full_run, errors = evaluate(
                runs,
                lambda run_id: gh_legs(repo, run_id),
                contained_in,
                carry_forward=carried,
                head_suites=head_suites,
                version_bump=version_bump,
            )
    pin_errors = check_pin(
        laufey_sha, read_manifest(env.get("LAUFEY_MANIFEST", LAUFEY_MANIFEST))
    )
    errors += pin_errors
    laufey_run = None
    if not pin_errors:
        own_run = env.get("RUN_ID", "")
        commit_runs = gh_runtime_runs(repo, sha, own_run)
        laufey_run, laufey_errors = evaluate_laufey(
            commit_runs,
            lambda run_id: gh_laufey_jobs(repo, run_id),
            laufey_sha,
            repo,
            sha,
            release_branches(version),
        )
        if laufey_run is None:
            checked_ids = set(commit_runs)
            recent = [
                r
                for r in gh_recent_runtime_runs(repo)
                if r.get("id") not in checked_ids
            ]
            # Prefetch recent trusted runs' laufey jobs in parallel batches of 8
            # (newest-first) so scanning up to MAX_RECENT_LAUFEY_RUNS takes ~4s
            # instead of ~45s sequentially.
            trusted_recent = [
                r
                for r in sorted(recent, key=lambda r: int(r["id"]), reverse=True)
                if trusted_laufey_run(r, repo, own_run)
            ][:MAX_RECENT_LAUFEY_RUNS]
            prefetched_jobs = {}
            batch_size = 8
            with concurrent.futures.ThreadPoolExecutor(max_workers=batch_size) as pool:
                for start in range(0, len(trusted_recent), batch_size):
                    batch = trusted_recent[start : start + batch_size]
                    futs = {
                        r["id"]: pool.submit(gh_laufey_jobs, repo, r["id"])
                        for r in batch
                    }
                    batch_hit = False
                    for r in batch:
                        rid = r["id"]
                        jobs = futs[rid].result()
                        prefetched_jobs[rid] = jobs
                        if len(laufey_targets_built(jobs, laufey_sha)) == len(LAUFEY_TARGETS):
                            batch_hit = True
                    if batch_hit:
                        break
            release_vouch = None
            laufey_repo = env.get("LAUFEY_REPOSITORY", LAUFEY_REPOSITORY)
            sums_lock_text = read_manifest(
                env.get("LAUFEY_SUMS_LOCK", LAUFEY_SUMS_LOCK)
            )
            if sums_lock_text:
                try:
                    release_vouch = evaluate_laufey_release(
                        laufey_sha=laufey_sha,
                        sums_lock_text=sums_lock_text,
                        laufey_repo=laufey_repo,
                        release_of=lambda tag: gh_laufey_release(laufey_repo, tag),
                        tag_commit_of=lambda tag: gh_laufey_tag_commit(laufey_repo, tag),
                        ci_runs_of=lambda lsha: gh_laufey_ci_runs(laufey_repo, lsha),
                        ci_jobs_of=lambda rid: gh_laufey_ci_jobs(laufey_repo, rid),
                    )
                except Exception as exc:  # noqa: BLE001 - fail closed
                    release_vouch = (None, f"laufey release probe failed: {exc}")
            laufey_run, laufey_errors = evaluate_laufey(
                (),
                lambda run_id: prefetched_jobs[run_id]
                if run_id in prefetched_jobs
                else gh_laufey_jobs(repo, run_id),
                laufey_sha,
                repo,
                sha,
                release_branches(version),
                recent_runs=recent,
                own_run=own_run,
                release_vouch=release_vouch,
            )
        errors += laufey_errors
    for error in errors:
        print(f"::error::{error}")
    if errors:
        return 1
    print(f"denext tests (full matrix, run {full_run}) passed for {sha}")
    print(
        f"laufey {laufey_sha} (run {laufey_run}) built on every target for {sha}"
    )
    print(f"full_run={full_run}")
    print(f"laufey_run={laufey_run}")
    return 0


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--prerelease-flag":
        print("--prerelease" if is_prerelease(sys.argv[2]) else "")
        sys.exit(0)
    if len(sys.argv) >= 3 and sys.argv[1] == "--latest":
        print("true" if is_latest(sys.argv[2], sys.argv[3:]) else "false")
        sys.exit(0)
    sys.exit(main())
