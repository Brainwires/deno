#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Tests for lib.sh's codesign_retrying (sign_macos.sh's signing step) against
stand-in codesign and sleep commands: a try that fails because Apple's
timestamp service failed (any of the four server-side timestamp errors) is
repeated after 10, 20, 40 and 60 s, at
most 5 tries in all, and any other failure stops at once.

Usage: python3 -I .github/denext-runtime/codesign_retry_test.py
"""

import os
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
LIB = os.path.join(HERE, "lib.sh")

TIMESTAMP_ERROR = "x: The timestamp service is not available."

STUBS = {
    # Logs every call; fails with $FAIL_MSG (status 1) while $FAILS (a counter
    # file) > 0, then succeeds.
    "codesign": r"""#!/usr/bin/env bash
echo "codesign $*" >>"$LOG"
n=$(cat "$FAILS")
if [ "$n" -gt 0 ]; then
  echo $((n - 1)) >"$FAILS"
  echo "$FAIL_MSG" >&2
  exit 1
fi
echo "x: replacing existing signature" >&2
""",
    "sleep": '#!/usr/bin/env bash\necho "sleep $1" >>"$LOG"\n',
}


class CodesignRetrying(unittest.TestCase):
    def run_lib(self, fails, fail_msg=TIMESTAMP_ERROR, delays=None):
        tmp = tempfile.mkdtemp()
        bin_dir = os.path.join(tmp, "bin")
        os.makedirs(bin_dir)
        for name, body in STUBS.items():
            path = os.path.join(bin_dir, name)
            with open(path, "w") as f:
                f.write(body)
            os.chmod(path, 0o755)
        log = os.path.join(tmp, "log")
        open(log, "w").close()
        counter = os.path.join(tmp, "fails")
        with open(counter, "w") as f:
            f.write(str(fails))
        env = {
            "PATH": bin_dir + os.pathsep + os.environ["PATH"],
            "LOG": log,
            "FAILS": counter,
            "FAIL_MSG": fail_msg,
        }
        if delays is not None:
            env["SIGN_TIMESTAMP_DELAYS"] = delays
        script = (
            'set -euo pipefail; . "$1"; '
            "codesign_retrying codesign --force --timestamp --sign ID file"
        )
        result = subprocess.run(
            ["bash", "-c", script, "bash", LIB],
            env=env,
            capture_output=True,
            text=True,
        )
        with open(log) as f:
            calls = f.read().splitlines()
        return result, calls

    def test_success_first_try(self):
        result, calls = self.run_lib(0)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, ["codesign --force --timestamp --sign ID file"])
        self.assertIn("replacing existing signature", result.stderr)

    def test_timestamp_outage_is_retried_with_backoff(self):
        result, calls = self.run_lib(3)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            [c for c in calls if c.startswith("sleep")],
            ["sleep 10", "sleep 20", "sleep 40"],
        )
        self.assertEqual(len([c for c in calls if c.startswith("codesign")]), 4)
        self.assertIn("timestamp service is not available", result.stderr)

    def test_error_code_name_is_retried(self):
        result, calls = self.run_lib(
            1, fail_msg="x: errSecTimestampServiceNotAvailable"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls.count("sleep 10"), 1)

    def test_every_server_side_timestamp_failure_is_retried(self):
        # The messages and SecBase.h codes codesign reports when Apple's
        # timestamp service fails; the first is the one a 3.0.0-denext.35
        # release build hit (item 575's retry missed it).
        for msg in [
            "x: A timestamp was expected but was not found.",
            "x: errSecTimestampMissing",
            "x: signing failed (-67882)",
            "x: signing failed (-67885)",
            "x: The time source for the Timestamp Authority is not available.",
            "x: The timestamp request cannot be handled due to system failure.",
        ]:
            with self.subTest(msg=msg):
                result, calls = self.run_lib(1, fail_msg=msg)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(calls.count("sleep 10"), 1)

    def test_other_timestamp_errors_stop_at_once(self):
        # A timestamp that is invalid or not trusted is not an outage.
        for msg in [
            "x: The timestamp was not valid.",
            "x: The timestamp was not trusted.",
        ]:
            with self.subTest(msg=msg):
                result, calls = self.run_lib(1, fail_msg=msg)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(len(calls), 1)

    def test_gives_up_after_five_tries(self):
        result, calls = self.run_lib(10)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len([c for c in calls if c.startswith("codesign")]), 5)
        self.assertEqual(
            [c for c in calls if c.startswith("sleep")],
            ["sleep 10", "sleep 20", "sleep 40", "sleep 60"],
        )
        self.assertIn("kept failing for every try", result.stderr)

    def test_other_failure_stops_at_once(self):
        result, calls = self.run_lib(
            1, fail_msg="x: no identity found"
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(calls, ["codesign --force --timestamp --sign ID file"])
        self.assertIn("no identity found", result.stderr)

    def test_delays_override(self):
        result, calls = self.run_lib(5, delays="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len([c for c in calls if c.startswith("codesign")]), 2)
        self.assertEqual([c for c in calls if c.startswith("sleep")], ["sleep 1"])

    def test_no_delays_is_one_try(self):
        result, calls = self.run_lib(1, delays="")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(calls), 1)


if __name__ == "__main__":
    unittest.main()
