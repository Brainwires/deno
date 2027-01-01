#!/usr/bin/env python3
"""Fails when an advisory .cargo/audit.toml ignores has become reachable.

Some ignores in .cargo/audit.toml hold only while Cargo.lock stays below a
version: RUSTSEC-2026-0418 (libz-sys's build script prints the compiler
command) is unreachable only because cc 1.6.0 and later, which put the whole
build environment on that command, are not in the lockfile. A `cargo update`
that brings such a version in would keep `cargo audit` green while the
advisory applied. This check runs beside `cargo audit` (denext_tests.yml's
cargo-audit job) and fails then, naming the advisory and the crate.

Usage: audit_ignores.py [--audit-toml <path>] [--lock <path>] [--root <dir>]
Exits 0, or 1 with one `::error::` line per reachable ignore.
"""

import argparse
import os
import re
import sys

# advisory -> (crate, first version that makes it reachable, why)
CONDITIONS = {
    "RUSTSEC-2026-0418": (
        "cc",
        (1, 6, 0),
        "cc 1.6.0 and later put the build environment on the compiler "
        "command libz-sys's build script prints",
    ),
    "RUSTSEC-2026-0620": (
        "curve25519-dalek",
        (5, 0, 0),
        "curve25519-dalek 5.0.0 can select its AVX-512 backend on stable Rust "
        "(target features), so the advisory applies again",
    ),
}


def ignored_advisories(audit_toml):
    """The advisory ids in audit.toml's `[advisories] ignore = [...]`,
    comments left out."""
    text = "\n".join(line.split("#", 1)[0] for line in audit_toml.splitlines())
    m = re.search(r"^\s*ignore\s*=\s*\[(.*?)\]", text, re.S | re.M)
    if not m:
        return set()
    return set(re.findall(r'"([A-Z]+-\d{4}-\d{4})"', m.group(1)))


def lock_versions(lock_text, crate):
    """Every version of `crate` in a Cargo.lock."""
    versions = []
    for block in lock_text.split("[[package]]"):
        if re.search(rf'^name = "{re.escape(crate)}"$', block, re.M):
            m = re.search(r'^version = "([^"]+)"$', block, re.M)
            if m:
                versions.append(m.group(1))
    return versions


def version_key(version):
    """(major, minor, patch) of a semver string; pre-release and build
    metadata left out."""
    core = re.split(r"[-+]", version, maxsplit=1)[0]
    parts = [int(p) for p in core.split(".")[:3] if p.isdigit()]
    return tuple(parts + [0] * (3 - len(parts)))


def check(audit_toml, lock_text):
    """The `::error::` lines for every ignored advisory that has become
    reachable."""
    errors = []
    ignored = ignored_advisories(audit_toml)
    for advisory, (crate, first, why) in sorted(CONDITIONS.items()):
        if advisory not in ignored:
            continue
        bad = [v for v in lock_versions(lock_text, crate) if version_key(v) >= first]
        if bad:
            errors.append(
                f"::error::.cargo/audit.toml ignores {advisory}, but Cargo.lock has "
                f"{crate} {', '.join(bad)} (>= {'.'.join(map(str, first))}): {why}. "
                f"Fix the advisory (or pin {crate} lower) and drop the ignore."
            )
    return errors


# advisory -> why it needs a stable toolchain (rust-toolchain.toml's channel)
STABLE_ONLY = {
    "RUSTSEC-2026-0620": "curve25519-dalek 4.x compiles its AVX-512 backend only on nightly",
}

ZBUS_ADVISORY = "RUSTSEC-2026-0724"
ZBUS_ADVISORIES = (
    "RUSTSEC-2026-0724",
    "RUSTSEC-2026-0740",
    "RUSTSEC-2026-0741",
    "RUSTSEC-2026-0752",
)
ZBUS_KEYRING_FEATURES = ("async-secret-service", "linux-native-async-persistent")
ZBUS_KEYRING_MANIFESTS = ("cli/Cargo.toml", "cli/ops_tools/Cargo.toml")


def lock_dependents(lock_text, crate):
    """Names of packages in Cargo.lock whose dependencies list `crate`."""
    dependents = []
    dep_re = re.compile(rf'^\s*"{re.escape(crate)}(?:\s+[^"]+)?"', re.M)
    for block in lock_text.split("[[package]]")[1:]:
        name_m = re.search(r'^name = "([^"]+)"$', block, re.M)
        deps_m = re.search(r"^dependencies = \[(.*?)\]", block, re.M | re.S)
        if name_m and deps_m and dep_re.search(deps_m.group(1)):
            dependents.append(name_m.group(1))
    return sorted(set(dependents))


def check_uncompiled_zbus(audit_toml, lock_text, read_file):
    """Fails if any zbus/zvariant advisory is ignored while zbus/zvariant could be compiled."""
    active = sorted(ignored_advisories(audit_toml) & set(ZBUS_ADVISORIES))
    if not active:
        return []
    label = ", ".join(active)
    errors = []
    zvariant_users = [
        p for p in lock_dependents(lock_text, "zvariant")
        if p not in ("zbus", "zbus_names")
    ]
    if zvariant_users:
        errors.append(
            f"::error::.cargo/audit.toml ignores {label}, but Cargo.lock has "
            f"non-zbus dependent(s) on zvariant: {', '.join(zvariant_users)}. "
            "Upgrade zvariant to >= 5.15.2 and drop the ignore."
        )
    zbus_users = [p for p in lock_dependents(lock_text, "zbus") if p != "secret-service"]
    if zbus_users:
        errors.append(
            f"::error::.cargo/audit.toml ignores {label}, but Cargo.lock has "
            f"non-secret-service dependent(s) on zbus: {', '.join(zbus_users)}. "
            "Upgrade zbus to >= 6.10.0 and drop the ignore."
        )
    ss_users = [p for p in lock_dependents(lock_text, "secret-service") if p != "keyring"]
    if ss_users:
        errors.append(
            f"::error::.cargo/audit.toml ignores {label}, but Cargo.lock has "
            f"non-keyring dependent(s) on secret-service: {', '.join(ss_users)}. "
            "Upgrade zbus to >= 6.10.0 and drop the ignore."
        )
    for manifest in ZBUS_KEYRING_MANIFESTS:
        cli_toml = read_file(manifest) or ""
        for line in cli_toml.splitlines():
            stripped = line.split("#", 1)[0]
            if re.match(r"^\s*keyring\s*=", stripped):
                enabled = [f for f in ZBUS_KEYRING_FEATURES if f'"{f}"' in stripped]
                if enabled:
                    errors.append(
                        f"::error::.cargo/audit.toml ignores {label}, but {manifest} "
                        f"enables keyring feature(s) {', '.join(enabled)} which compile zbus/zvariant. "
                        "Upgrade keyring/zbus and drop the ignore."
                    )
    return errors


def check_toolchain(audit_toml, read_file):
    """The `::error::` lines for every ignored advisory that holds only on a
    stable toolchain while rust-toolchain.toml names a nightly one."""
    errors = []
    ignored = ignored_advisories(audit_toml)
    text = read_file("rust-toolchain.toml") or ""
    m = re.search(r'^channel\s*=\s*"([^"]+)"', text, re.M)
    channel = m.group(1) if m else ""
    if "nightly" not in channel:
        return errors
    for advisory, why in sorted(STABLE_ONLY.items()):
        if advisory in ignored:
            errors.append(
                f"::error::.cargo/audit.toml ignores {advisory}, but rust-toolchain.toml's "
                f"channel is {channel}: {why}. Fix the advisory and drop the ignore."
            )
    return errors


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    p.add_argument("--audit-toml", default=".cargo/audit.toml")
    p.add_argument("--lock", default="Cargo.lock")
    p.add_argument("--root", default=".")
    args = p.parse_args(argv)
    with open(args.audit_toml, encoding="utf-8") as f:
        audit_toml = f.read()
    with open(args.lock, encoding="utf-8") as f:
        lock_text = f.read()
    def read_file(path):
        try:
            with open(os.path.join(args.root, path), encoding="utf-8") as f:
                return f.read()
        except FileNotFoundError:
            return None

    errors = (
        check(audit_toml, lock_text)
        + check_toolchain(audit_toml, read_file)
        + check_uncompiled_zbus(audit_toml, lock_text, read_file)
    )
    for line in errors:
        print(line)
    if not errors:
        held = sorted(
            ignored_advisories(audit_toml)
            & (set(CONDITIONS) | set(STABLE_ONLY) | set(ZBUS_ADVISORIES))
        )
        print(f"conditional audit ignores still unreachable: {', '.join(held) or 'none'}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
