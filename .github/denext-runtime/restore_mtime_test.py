#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Tests for restore_mtime.py."""

import os
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import restore_mtime


class RestoreMtimeTest(unittest.TestCase):
  def test_same_content_produces_identical_mtime_across_clones(self):
    with tempfile.TemporaryDirectory() as tmp:
      origin = os.path.join(tmp, "origin")
      os.makedirs(origin)
      with open(os.path.join(origin, "a.rs"), "w") as f:
        f.write("pub fn a() {}\n")
      with open(os.path.join(origin, "b.rs"), "w") as f:
        f.write("pub fn b() -> u32 { 1 }\n")
      subprocess.check_call(["git", "-C", origin, "init", "-q"])
      subprocess.check_call(["git", "-C", origin, "config", "user.email", "t@t"])
      subprocess.check_call(["git", "-C", origin, "config", "user.name", "t"])
      subprocess.check_call(["git", "-C", origin, "add", "."])
      subprocess.check_call(["git", "-C", origin, "commit", "-q", "-m", "v1"])

      c1 = os.path.join(tmp, "c1")
      subprocess.check_call(["git", "clone", "-q", "--depth=1", f"file://{origin}", c1])
      self.assertEqual(restore_mtime.restore_mtimes(c1), 2)
      a1 = os.stat(os.path.join(c1, "a.rs")).st_mtime_ns
      b1 = os.stat(os.path.join(c1, "b.rs")).st_mtime_ns

      # Edit b.rs only; a.rs stays unchanged across commits.
      with open(os.path.join(origin, "b.rs"), "w") as f:
        f.write("pub fn b() -> u32 { 2 }\n")
      subprocess.check_call(["git", "-C", origin, "add", "."])
      subprocess.check_call(["git", "-C", origin, "commit", "-q", "-m", "v2"])

      c2 = os.path.join(tmp, "c2")
      subprocess.check_call(["git", "clone", "-q", "--depth=1", f"file://{origin}", c2])
      self.assertEqual(restore_mtime.restore_mtimes(c2), 2)
      a2 = os.stat(os.path.join(c2, "a.rs")).st_mtime_ns
      b2 = os.stat(os.path.join(c2, "b.rs")).st_mtime_ns

      self.assertEqual(a1, a2)
      self.assertNotEqual(b1, b2)
      self.assertEqual(a1 % 1_000_000_000, 0)


if __name__ == "__main__":
  unittest.main()
