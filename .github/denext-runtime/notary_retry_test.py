#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Tests for lib.sh's notary_submit_retrying (sign_macos.sh's notarization
step) against stand-in notarytool and sleep commands: a submission whose
answer has no id (the upload never reached Apple) is submitted again after
30 and 60 s, at most 3 times in all; one with an id is never submitted again,
whatever its status.

Usage: python3 -I .github/denext-runtime/notary_retry_test.py
"""

import json
import os
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
LIB = os.path.join(HERE, "lib.sh")

STUBS = {
    # Logs every call; while $FAILS (a counter file) > 0 prints notarytool's
    # aborted-upload error and no JSON, then prints the answer in $ANSWER.
    "notarytool": r"""#!/usr/bin/env bash
echo "notarytool $*" >>"$LOG"
n=$(cat "$FAILS")
if [ "$n" -gt 0 ]; then
  echo $((n - 1)) >"$FAILS"
  echo "Error: abortedUpload(resumeRequest: ...)" >&2
  exit 1
fi
printf '%s\n' "$ANSWER"
""",
    "sleep": '#!/usr/bin/env bash\necho "sleep $1" >>"$LOG"\n',
}


class NotarySubmitRetrying(unittest.TestCase):
    def run_lib(self, fails, answer):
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
        out = os.path.join(tmp, "notary.json")
        env = {
            "PATH": bin_dir + os.pathsep + os.environ["PATH"],
            "LOG": log,
            "FAILS": counter,
            "ANSWER": json.dumps(answer),
        }
        script = (
            'set -euo pipefail; . "$1"; '
            'notary_submit_retrying "$2" notarytool submit x.zip --wait'
        )
        result = subprocess.run(
            ["bash", "-c", script, "bash", LIB, out],
            env=env,
            capture_output=True,
            text=True,
        )
        with open(log) as f:
            calls = f.read().splitlines()
        with open(out) as f:
            written = f.read()
        return result, calls, written

    def test_accepted_first_try(self):
        result, calls, written = self.run_lib(0, {"id": "abc", "status": "Accepted"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, ["notarytool submit x.zip --wait"])
        self.assertEqual(json.loads(written)["status"], "Accepted")

    def test_failed_upload_is_submitted_again_with_backoff(self):
        result, calls, written = self.run_lib(2, {"id": "abc", "status": "Accepted"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len([c for c in calls if c.startswith("notarytool")]), 3)
        self.assertEqual([c for c in calls if c.startswith("sleep")], ["sleep 30", "sleep 60"])
        self.assertEqual(json.loads(written)["id"], "abc")
        self.assertIn("no submission id", result.stderr)

    def test_a_reviewed_rejection_is_never_submitted_again(self):
        result, calls, written = self.run_lib(0, {"id": "abc", "status": "Invalid"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(calls), 1)
        self.assertEqual(json.loads(written)["status"], "Invalid")

    def test_gives_up_after_three_tries(self):
        result, calls, written = self.run_lib(5, {"id": "abc", "status": "Accepted"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len([c for c in calls if c.startswith("notarytool")]), 3)
        self.assertEqual(written.strip(), "")
        self.assertIn("no submission id on any try", result.stderr)


if __name__ == "__main__":
    unittest.main()
