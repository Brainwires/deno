#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Set deterministic mtimes on git-tracked files from their git blob SHA-1.

`actions/checkout` writes every workspace file with `mtime = now`, which
invalidates Cargo's `.fingerprint` mtime check for every workspace crate
restored from `Swatinem/rust-cache` (`cache-workspace-crates: true`) even when
none of those crates' files changed. Shallow clones (`fetch-depth: 1`) have no
commit history for `git-restore-mtime`, so deriving each tracked file's mtime
from its git blob hash (`git ls-files -s -z`) gives every unchanged file the
exact same `(mtime, size)` across commits and runners while guaranteeing a
different mtime whenever a file's content changes.
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys

# Fixed historical window: 2020-01-01T00:00:00Z + [0, 100_000_000) seconds
# (~2020-01-01 through ~2023-03-03). Always strictly in the past relative to
# freshly compiled artifacts in target/, with zero sub-second nanoseconds so
# APFS, ext4, and NTFS record the exact same timestamp.
EPOCH_BASE = 1577836800
EPOCH_SPAN = 100_000_000


def blob_timestamp(blob_sha: str) -> int:
  return EPOCH_BASE + (int(blob_sha[:8], 16) % EPOCH_SPAN)


def restore_mtimes(repo: str) -> int:
  raw = subprocess.check_output(
      ["git", "-C", repo, "ls-files", "-s", "-z"],
  )
  updated = 0
  for entry in raw.split(b"\0"):
    if not entry:
      continue
    meta, sep, rel_bytes = entry.partition(b"\t")
    if not sep:
      continue
    parts = meta.decode("ascii").split()
    if len(parts) < 2:
      continue
    mode, blob_sha = parts[0], parts[1]
    # Skip symlinks (120000) and gitlinks/submodules (160000).
    if mode not in ("100644", "100755"):
      continue
    rel = os.fsdecode(rel_bytes)
    path = os.path.join(repo, rel)
    if not os.path.isfile(path) or os.path.islink(path):
      continue
    ts_ns = blob_timestamp(blob_sha) * 1_000_000_000
    os.utime(path, ns=(ts_ns, ts_ns))
    updated += 1
  return updated


def main(argv: list[str] | None = None) -> int:
  parser = argparse.ArgumentParser(description=__doc__)
  parser.add_argument(
      "--repo",
      default=".",
      help="Path to git repository (default: current directory)",
  )
  args = parser.parse_args(argv)
  count = restore_mtimes(args.repo)
  print(f"restore_mtime: updated {count} tracked files in {args.repo}")
  return 0


if __name__ == "__main__":
  sys.exit(main())
