#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""The release's checks of the denort SHA-256s compiled into the CLI
(DENEXT_DENORT_SHA256S, DENEXT.md items 188 and 216).

check-list <list>
    A tag's `<target>=<sha256>,...` names exactly the release targets.
check-cli <version> <dist> [--release]
    Every `deno-cli-<version>-<target>.zip` in <dist> holds a `deno` binary
    carrying `<target>=<sha256>` for every `deno-denort-*` archive there,
    hashed from the archive's bytes. With --release both sets of archives are
    exactly the release targets.
check-manifest <manifest.json>
    A tag's manifest lists exactly the release targets: webview and cef
    runtime archives, a CLI archive and a denort archive for each.
"""
import hashlib
import json
import os
import re
import sys
import zipfile

# denext_runtime.yml's setup job builds these (denort_pins_test.py compares).
RELEASE_TARGETS = frozenset(
    {
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "x86_64-pc-windows-msvc",
        "aarch64-pc-windows-msvc",
    }
)


class PinError(Exception):
    pass


def require_release_targets(what, targets):
    """`targets` (a list, so a duplicate shows) is exactly the release's."""
    seen = sorted(targets)
    if seen != sorted(RELEASE_TARGETS):
        missing = sorted(RELEASE_TARGETS - set(seen))
        extra = sorted(set(seen) - RELEASE_TARGETS)
        dupes = sorted({t for t in seen if seen.count(t) > 1})
        raise PinError(f"{what}: missing {missing}, unexpected {extra}, duplicated {dupes}")


def check_list(text):
    targets = []
    for entry in filter(None, (e.strip() for e in text.split(","))):
        target, _, digest = entry.partition("=")
        if not re.fullmatch(r"[0-9a-fA-F]{64}", digest):
            raise PinError(f"DENEXT_DENORT_SHA256S: malformed entry '{entry}'")
        targets.append(target)
    require_release_targets("DENEXT_DENORT_SHA256S", targets)


def archives(dist, prefix, version):
    """{target: file name} of `<prefix><version>-<target>.zip` in `dist`."""
    start, found = f"{prefix}{version}-", {}
    for name in os.listdir(dist):
        if name.startswith(start) and name.endswith(".zip"):
            found[name[len(start) : -len(".zip")]] = name
    return found


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def parse_pin_list(label, text):
    """Parse `<target>=<sha256>,...` into `{target: lowercase_sha256}`."""
    parsed = {}
    for entry in filter(None, (e.strip() for e in text.split(","))):
        target, sep, digest = entry.partition("=")
        target, digest = target.strip(), digest.strip().lower()
        if not sep or not target or not re.fullmatch(r"[0-9a-f]{64}", digest):
            raise PinError(f"{label}: malformed entry '{entry}'")
        prev = parsed.get(target)
        if prev is not None and prev != digest:
            raise PinError(f"{label}: conflicting entries for {target}")
        parsed[target] = digest
    if not parsed:
        raise PinError(f"{label}: empty pin list")
    return parsed


STAMPED_PREFIX = b"denext-denort-pins-v1\nfull="


def extract_stamped_pins(data):
    """Extract `(full_map, slim_map_or_None)` from a stamped `libsui`
    `denortpins` payload inside `data`, or `None` if no stamped payload is
    present (legacy compile-time `option_env!` binary)."""
    first = data.find(STAMPED_PREFIX)
    if first == -1:
        return None
    if data.find(STAMPED_PREFIX, first + 1) != -1:
        raise PinError("binary contains multiple stamped denortpins payloads")
    # Payload lines are pure ASCII: header, `full=<csv>`, optional `slim=<csv>`.
    # Bound scan to 16 KiB (6 targets * ~100 bytes * 2 lists < 2 KiB).
    chunk = data[first : first + 16384]
    text_bytes = bytearray()
    for b in chunk:
        if b in (0x0A, 0x0D) or 0x20 <= b <= 0x7E:
            text_bytes.append(b)
        else:
            break
    lines = text_bytes.decode("ascii").splitlines()
    if not lines or lines[0] != "denext-denort-pins-v1":
        raise PinError("malformed stamped denortpins header")
    full_val = None
    slim_val = None
    for line in lines[1:]:
        if not line:
            break
        if line.startswith("full="):
            if full_val is not None:
                raise PinError("stamped denortpins has duplicate full= line")
            full_val = line[len("full=") :]
        elif line.startswith("slim="):
            if slim_val is not None:
                raise PinError("stamped denortpins has duplicate slim= line")
            slim_val = line[len("slim=") :]
        else:
            break
    if full_val is None:
        raise PinError("stamped denortpins is missing full= line")
    full_map = parse_pin_list("stamped denortpins full", full_val)
    slim_map = (
        parse_pin_list("stamped denortpins slim", slim_val)
        if slim_val is not None
        else None
    )
    return full_map, slim_map


def check_cli(version, dist, release=False):
    clis = archives(dist, "deno-cli-", version)
    denorts = archives(dist, "deno-denort-", version)
    denort_slims = archives(dist, "deno-denort-slim-", version)
    if not clis:
        raise PinError(f"no deno-cli-{version}-*.zip in {dist}")
    if not denorts:
        raise PinError(f"no deno-denort-{version}-*.zip in {dist}")
    if release:
        require_release_targets("CLI archives", list(clis))
        require_release_targets("denort archives", list(denorts))
        if denort_slims:
            require_release_targets("denort-slim archives", list(denort_slims))
    digests = {
        target: sha256_file(os.path.join(dist, name)).lower()
        for target, name in denorts.items()
    }
    slim_digests = {
        target: sha256_file(os.path.join(dist, name)).lower()
        for target, name in denort_slims.items()
    }
    entries = {
        target: f"{target}={digest}".encode() for target, digest in digests.items()
    }
    slim_entries = {
        target: f"{target}={digest}".encode()
        for target, digest in slim_digests.items()
    }
    for target, name in sorted(clis.items()):
        binary = "deno.exe" if target.endswith("windows-msvc") else "deno"
        with zipfile.ZipFile(os.path.join(dist, name)) as archive:
            data = archive.read(binary)
        # A CLI of a target the run built no denort for would have no pin.
        if target not in entries:
            raise PinError(f"{name}: no denort archive for {target}")
        if slim_entries and target not in slim_entries:
            raise PinError(f"{name}: no denort-slim archive for {target}")
        stamped = extract_stamped_pins(data)
        if stamped is not None:
            full_map, slim_map = stamped
            absent = sorted(
                t for t, digest in digests.items() if full_map.get(t) != digest
            )
            if absent:
                raise PinError(
                    f"{name}: {binary} stamped denortpins does not carry the denort SHA-256 of {absent}"
                )
            if slim_entries:
                if slim_map is None:
                    raise PinError(
                        f"{name}: {binary} stamped denortpins has no slim= list"
                    )
                absent_slim = sorted(
                    t
                    for t, digest in slim_digests.items()
                    if slim_map.get(t) != digest
                )
                if absent_slim:
                    raise PinError(
                        f"{name}: {binary} stamped denortpins does not carry the denort-slim SHA-256 of {absent_slim}"
                    )
            mode = "stamped"
        else:
            absent = sorted(t for t, entry in entries.items() if entry not in data)
            if absent:
                raise PinError(
                    f"{name}: {binary} does not carry the denort SHA-256 of {absent}"
                )
            if slim_entries:
                absent_slim = sorted(
                    t for t, entry in slim_entries.items() if entry not in data
                )
                if absent_slim:
                    raise PinError(
                        f"{name}: {binary} does not carry the denort-slim SHA-256 of {absent_slim}"
                    )
            mode = "compiled-in"
        print(f"{name}: carries {len(entries)} denort SHA-256s ({mode})")


def check_manifest(manifest):
    runtimes = manifest["targets"]
    require_release_targets("desktop runtime archives", list(runtimes))
    for target, entry in runtimes.items():
        backends = sorted(k for k in entry if k != "runtimeLib")
        if backends != ["cef", "webview"]:
            raise PinError(f"{target}: runtime backends {backends}, want cef + webview")
    require_release_targets("CLI archives", list(manifest["cli"]["targets"]))
    require_release_targets("denort archives", list(manifest["denort"]["targets"]))
    if "denort_slim" in manifest:
        require_release_targets(
            "denort-slim archives", list(manifest["denort_slim"]["targets"])
        )


def main(argv):
    command, args = (argv[0], argv[1:]) if argv else (None, [])
    if command == "check-list" and len(args) == 1:
        check_list(args[0])
    elif command == "check-cli" and len(args) in (2, 3) and args[2:] in ([], ["--release"]):
        check_cli(args[0], args[1], release=len(args) == 3)
    elif command == "check-manifest" and len(args) == 1:
        with open(args[0]) as f:
            check_manifest(json.load(f))
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except PinError as err:
        print(f"::error::{err}", file=sys.stderr)
        raise SystemExit(1)
