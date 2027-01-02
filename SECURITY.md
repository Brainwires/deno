# Security Policy

This repository (`Brainwires/deno`) is the denext fork of the Deno runtime. It
extends Deno's user-space permission system with an OS-enforced **kernel
sandbox** backstop (Landlock + seccomp on Linux, Seatbelt on macOS, Job Object
and lowered integrity level for compiled binaries on Windows, plus the Mode B
supervising broker), desktop runtime hardening, and a strict Chrome Stable /
14-day V8 patch cadence.

For the broader denext framework security policy, see
[Brainwires/denext `SECURITY.md`](https://github.com/Brainwires/denext/blob/main/SECURITY.md)
and
[`POLICIES.md`](https://github.com/Brainwires/denext/blob/main/POLICIES.md#security-policy).

## Supported Versions

| Release line                                   | Supported                                     |
| ---------------------------------------------- | --------------------------------------------- |
| Latest `v3.x-denext.*` on `development-denext` | Yes — security fixes land in the next release |
| Older `v*-denext.*` tags                       | No — upgrade to the latest release            |

Upstream V8 is tracked on Chrome Stable's milestone branch through
`Brainwires/rusty_v8` and enforced by
`.github/denext-runtime/engine_staleness.py` (current Chrome Stable major.minor,
with at most 14 days of patch lag).

## Reporting a Vulnerability

- **Preferred:** report privately through GitHub Security Advisories on this
  repository (**Security → Report a vulnerability**). Only maintainers can read
  the report.
- **Never** open a public issue, discussion, or pull request for a suspected
  vulnerability or kernel sandbox escape.
- Include:
  - the `deno --version` output and target OS/architecture;
  - on Linux: `uname -r`, Landlock ABI version, and whether running inside a
    container; on macOS: `sw_vers`; on Windows: OS build number;
  - the exact flags / `deno.json` permissions / `--kernel-sandbox` mode (and
    `--kernel-sandbox-report` output if applicable);
  - a minimal reproduction (script, FFI library, Node-API addon, or child
    command) demonstrating the bypass.

**Response targets:** acknowledgement within **3 business days**, triage within
**7 business days**, and a fix + coordinated advisory within **90 days** (faster
for actively exploited issues). Confirmed fixes are developed in a private
advisory fork, shipped with an advisory, and accompanied by a regression test
(for kernel sandbox escapes, a new probe in
`tests/specs/kernel_sandbox/escape_corpus/`).

## Security Model

The runtime enforces security across two layers:

1. **Deno user-space permission checks (`runtime/permissions/`)**: check every
   Deno and `node:*` API against the process's allow/deny/ignore rules,
   including race-safe descriptor opens (`checked_open`) and symlink-resolved
   scope checks.
2. **Kernel sandbox backstop (`libs/kernel_policy/`, `libs/sandbox/`,
   `cli/core/src/sandbox/`)**: for runs with fixed permissions under
   `--kernel-sandbox=enforce` or `--kernel-sandbox=broker` (and `auto` once it
   exits preview), confines native code (FFI, Node-API addons, native code in
   npm packages) and `--allow-run` child processes at the OS level:
   - **Mode A (`enforce`)**: applies Landlock + seccomp (Linux), Seatbelt
     (macOS), or Job Object + lowered integrity level (Windows compiled
     programs) in place.
   - **Mode B (`broker`, or `enforce` when required by the policy)**: runs a
     minimal, single-threaded, non-dumpable supervising broker outside the
     sandbox to enforce host-scoped network grants, DNS resolution, Unix-socket
     paths, and Linux write-deny-inside-allow rules, handing back only verified
     file descriptors and connected sockets.

## Kernel Sandbox Vulnerability Boundary

The
[kernel sandbox guarantee matrix](https://denext.dev/docs/kernel-sandbox-guarantees)
and
[kernel sandbox threat model](https://denext.dev/docs/kernel-sandbox-threat-model)
define the exact line between a security vulnerability and a documented limit.

### What Counts as a Vulnerability

1. **Escaping a `Kernel` cell**: breaking any rule marked **Kernel** (or
   **Kernel (Mode B)** when running with the supervising broker) in the
   guarantee matrix on the platform, kernel version, and mode named by that cell
   — for example:
   - native code or a child process reading, writing, creating, or removing
     files outside the granted read/write scope on Linux 5.13+ or macOS;
   - bypassing symlink / TOCTOU protections in a kernel-held cell;
   - reading another process's memory (`ptrace`) on Linux or macOS, or
     signalling another process on Linux 6.12+ or macOS;
   - executing a program when no `--allow-run` grant exists (or executing an
     unlisted program under `--kernel-sandbox-exec=strict`);
   - making network connections with no `--allow-net` grant, connecting to an
     ungranted port, or reaching an ungranted host/IP/Unix socket under Mode B;
   - escaping the Mode B supervising broker (tricking the supervisor into
     opening a denied path, following a confined-side `/proc`/`/sys`/`/dev`
     path, connecting to an ungranted host/address, bypassing frame validation,
     or widening an inherited policy in a nested `deno` child).
2. **Bypassing a `Kernel (coarser)` cell**: getting past what the coarser kernel
   rule still promises to hold (for example, on Windows compiled programs,
   escaping child-process containment or writing outside labelled write folders;
   on Linux/macOS, reading an unscoped environment variable that was supposed to
   be scrubbed before re-exec).
3. **Silent fail-open policy gaps**: a permission rule that
   `--kernel-sandbox=enforce` or `--kernel-sandbox=broker` cannot hold failing
   open silently instead of refusing startup or being reported in
   `--kernel-sandbox-report`.
4. **User-space permission bypasses**: bypassing Deno's own permission checks
   (`--allow-*` / `--deny-*` / `Deno.openRoot()` / `checked_open`) from
   JavaScript or TypeScript without FFI/native code.

### What Is Out of Scope (Not a Vulnerability)

Documented gaps — cells marked **Deno-only** or **By design** in the guarantee
matrix, and boundaries documented in the threat model — are **not** security
vulnerabilities (if documentation understates a gap, please file a normal
issue):

- **Preview default (`--kernel-sandbox=auto` in preview)**: runs that do not opt
  into `--kernel-sandbox=enforce` / `broker` while `AUTO_STAGE` is `Preview`, as
  well as unfixed runs where `auto` intentionally resolves to `off`
  (`--allow-all` without denies, interactive prompting without a deny ceiling,
  `--watch`, `--watch-hmr`, `denext dev`, external permission broker
  `DENO_PERMISSION_BROKER_PATH`).
- **Unlisted programs when `--allow-run=<list>` is granted (By design)**: unless
  `--kernel-sandbox-exec=strict` is set, native code with a run list may execute
  any program within its read scope (files and network remain confined for the
  whole process tree).
- **Linux file mode, timestamps, and xattrs via file descriptors**: Landlock
  does not filter `fchmod`/`futimens`/`fsetxattr`; path-based forms are refused
  by seccomp, while fd-based forms on already-openable files are Deno-only.
- **Signals on Linux < 6.12**: Landlock signal scoping requires ABI 6 (Linux
  6.12+); on older kernels, signalling same-user processes is Deno-only.
- **Linux kernels < 5.13 or kernels with Landlock disabled**: seccomp still
  blocks disallowed networking, exec, and dangerous syscalls, but filesystem
  enforcement is Deno-only.
- **Mode A port-scoped IP / `localhost` grants**: in Mode A without the Mode B
  broker, a port list of IP addresses or `localhost` is filtered by port only
  (native code may reach any address on those ports, including link-local
  metadata addresses); use `--kernel-sandbox=broker` for exact address
  enforcement.
- **Library loading under a scoped `--allow-ffi`**: neither Linux nor macOS
  restricts `dlopen` to specific `--allow-ffi` paths beyond the read scope
  (documented `Kernel (coarser: read scope)` gap).
- **Environment variables (`--allow-env`) and system info (`--allow-sys`)**:
  environment variables live in process memory (scrubbed on re-exec under
  `enforce` to `--allow-env` plus the minimal runtime list; unscoped
  `--allow-env` keeps all); libc system-info calls and `/proc/self`,
  `/proc/cpuinfo`, `/proc/stat`, and cgroup limit files remain readable
  (`--allow-sys=processes` stays fail-closed under `enforce`).
- **Windows limits**: `deno run` on Windows has no kernel layer; compiled
  programs enforce child containment and labelled write folders only (reads,
  network, and other processes remain Deno-only).
- **Desktop apps**: non-strict desktop packages
  (`desktop.permissions !== "strict"`) and engine/OS combinations explicitly
  reported as headless-only.
- **Process-wide granularity & pre-existing resources**: worker-level
  permissions and `Deno.permissions.revoke()` (the kernel policy is
  process-wide), file descriptors inherited from the launcher before
  confinement, file metadata existence/size queries, hard links inside an
  allowed directory to a denied file, and files written into an allowed write
  scope that a later unconfined process executes.
- **OS kernel vulnerabilities and resource exhaustion (DoS)**: kernel bugs are
  the OS vendor's to fix; CPU/memory/disk consumption within granted scopes is
  out of scope of the sandbox boundary (handled separately by resource limits).
- **Supply-chain / third-party code**: vulnerabilities in user application code
  or third-party `npm:`/`jsr:` packages, or findings requiring a compromised
  host or root privileges.
