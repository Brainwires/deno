#!/usr/bin/env python3
# Copyright 2026 the Denext authors. MIT license.
"""Tests for setup_sccache.sh (optional LAN sccache on self-hosted non-tag
builds; forced off on tags and release_version builds) and its workflow wiring.
Run: python3 -I .github/denext-runtime/setup_sccache_test.py"""

import http.server
import os
import re
import socketserver
import subprocess
import tempfile
import threading
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "setup_sccache.sh")
RUNTIME_WORKFLOW = os.path.join(HERE, "..", "workflows", "denext_runtime.yml")
TESTS_OS_WORKFLOW = os.path.join(HERE, "..", "workflows", "denext_tests_os.yml")
SETUP_ACTION = os.path.join(HERE, "..", "denext-tests", "setup", "action.yml")


def job_block(text, job):
    m = re.search(
        rf"^  {re.escape(job)}:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)",
        text,
        re.M | re.S,
    )
    if not m:
        raise AssertionError(f"no job {job}")
    return m.group(1)


class _QuietHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


class _Server(socketserver.TCPServer):
    allow_reuse_address = True


class SetupSccacheScript(unittest.TestCase):
    def run_script(self, extra_env, with_fake_sccache=True):
        with tempfile.TemporaryDirectory() as tmp:
            gh_env = os.path.join(tmp, "github_env")
            open(gh_env, "w").close()
            path_entries = []
            if with_fake_sccache:
                bin_dir = os.path.join(tmp, "bin")
                os.mkdir(bin_dir)
                fake = os.path.join(bin_dir, "sccache")
                with open(fake, "w") as f:
                    f.write("#!/bin/sh\necho 'sccache 0.10.0'\n")
                os.chmod(fake, 0o755)
                path_entries.append(bin_dir)
            path_entries.append(os.environ.get("PATH", ""))
            env = {
                "PATH": os.pathsep.join(path_entries),
                "GITHUB_ENV": gh_env,
                **extra_env,
            }
            proc = subprocess.run(
                ["bash", SCRIPT],
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            with open(gh_env, encoding="utf-8") as f:
                written = dict(
                    line.split("=", 1)
                    for line in f.read().splitlines()
                    if "=" in line
                )
            return proc.stdout, written

    def test_cache_off_forces_empty_rustc_wrapper(self):
        out, written = self.run_script(
            {
                "CACHE_OFF": "true",
                "RUNNER_ENVIRONMENT": "self-hosted",
                "SCCACHE_WEBDAV_ENDPOINT": "http://127.0.0.1:9/cache/",
            }
        )
        self.assertIn("hermetic", out)
        self.assertEqual(written.get("RUSTC_WRAPPER"), "")
        self.assertEqual(written.get("CARGO_BUILD_RUSTC_WRAPPER"), "")
        self.assertEqual(written.get("CMAKE_C_COMPILER_LAUNCHER"), "")
        self.assertEqual(written.get("CMAKE_CXX_COMPILER_LAUNCHER"), "")

    def test_tag_ref_forces_empty_rustc_wrapper(self):
        out, written = self.run_script(
            {
                "GITHUB_REF_TYPE": "tag",
                "RUNNER_ENVIRONMENT": "self-hosted",
                "SCCACHE_WEBDAV_ENDPOINT": "http://127.0.0.1:9/cache/",
            }
        )
        self.assertIn("hermetic", out)
        self.assertEqual(written.get("RUSTC_WRAPPER"), "")
        self.assertEqual(written.get("CARGO_BUILD_RUSTC_WRAPPER"), "")
        self.assertEqual(written.get("CMAKE_C_COMPILER_LAUNCHER"), "")
        self.assertEqual(written.get("CMAKE_CXX_COMPILER_LAUNCHER"), "")

    def test_github_hosted_is_noop(self):
        out, written = self.run_script(
            {
                "RUNNER_ENVIRONMENT": "github-hosted",
                "VAR_SCCACHE_WEBDAV_ENDPOINT": "http://127.0.0.1:9/cache/",
            }
        )
        self.assertIn("sccache: off", out)
        self.assertEqual(written, {})

    def test_self_hosted_enabled_when_endpoint_reachable(self):
        server = _Server(("127.0.0.1", 0), _QuietHandler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            endpoint = f"http://127.0.0.1:{port}/sccache/"
            out, written = self.run_script(
                {
                    "RUNNER_ENVIRONMENT": "self-hosted",
                    "VAR_SCCACHE_WEBDAV_ENDPOINT": endpoint,
                }
            )
            self.assertIn("sccache: enabled", out)
            self.assertEqual(written.get("RUSTC_WRAPPER"), "sccache")
            self.assertEqual(written.get("CARGO_BUILD_RUSTC_WRAPPER"), "sccache")
            self.assertEqual(written.get("CMAKE_C_COMPILER_LAUNCHER"), "sccache")
            self.assertEqual(written.get("CMAKE_CXX_COMPILER_LAUNCHER"), "sccache")
            self.assertEqual(written.get("SCCACHE_WEBDAV_ENDPOINT"), endpoint)
            self.assertEqual(written.get("CARGO_INCREMENTAL"), "0")
            self.assertNotIn("CARGO_PROFILE_RELEASE_DEBUG", written)
        finally:
            server.shutdown()
            server.server_close()

    def test_skip_release_debug_only_when_enabled(self):
        server = _Server(("127.0.0.1", 0), _QuietHandler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            endpoint = f"http://127.0.0.1:{port}/sccache/"
            _, written = self.run_script(
                {
                    "RUNNER_ENVIRONMENT": "self-hosted",
                    "VAR_SCCACHE_WEBDAV_ENDPOINT": endpoint,
                    "SKIP_RELEASE_DEBUG": "true",
                }
            )
            self.assertEqual(written.get("CARGO_PROFILE_RELEASE_DEBUG"), "0")
        finally:
            server.shutdown()
            server.server_close()

    def test_runner_env_endpoint_takes_precedence(self):
        server = _Server(("127.0.0.1", 0), _QuietHandler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            endpoint = f"http://127.0.0.1:{port}/runner-cache/"
            out, written = self.run_script(
                {
                    "RUNNER_ENVIRONMENT": "self-hosted",
                    "SCCACHE_WEBDAV_ENDPOINT": endpoint,
                    "VAR_SCCACHE_WEBDAV_ENDPOINT": "http://127.0.0.1:9/ignored/",
                }
            )
            self.assertIn("sccache: enabled", out)
            self.assertEqual(written.get("SCCACHE_WEBDAV_ENDPOINT"), endpoint)
        finally:
            server.shutdown()
            server.server_close()

    def test_unreachable_endpoint_disables_cleanly(self):
        out, written = self.run_script(
            {
                "RUNNER_ENVIRONMENT": "self-hosted",
                "SCCACHE_WEBDAV_ENDPOINT": "http://127.0.0.1:9/unreachable/",
            }
        )
        self.assertIn("unreachable", out)
        self.assertEqual(written.get("RUSTC_WRAPPER"), "")
        self.assertEqual(written.get("CARGO_BUILD_RUSTC_WRAPPER"), "")
        self.assertEqual(written.get("CMAKE_C_COMPILER_LAUNCHER"), "")
        self.assertEqual(written.get("CMAKE_CXX_COMPILER_LAUNCHER"), "")

    def test_release_trusted_sccache_uses_isolated_prefix(self):
        server = _Server(("127.0.0.1", 0), _QuietHandler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            endpoint = f"http://127.0.0.1:{port}/sccache"
            out, written = self.run_script(
                {
                    "CACHE_OFF": "true",
                    "GITHUB_REF_TYPE": "tag",
                    "RELEASE_TRUSTED_SCCACHE": "true",
                    "RUNNER_ENVIRONMENT": "self-hosted",
                    "VAR_SCCACHE_WEBDAV_ENDPOINT": endpoint,
                }
            )
            self.assertIn("sccache: enabled", out)
            self.assertEqual(written.get("RUSTC_WRAPPER"), "sccache")
            self.assertEqual(
                written.get("SCCACHE_WEBDAV_ENDPOINT"),
                f"{endpoint}/release-trusted",
            )
        finally:
            server.shutdown()
            server.server_close()


class WorkflowWiring(unittest.TestCase):
    def test_runtime_workflow_wires_sccache_with_hermetic_release_guard(self):
        with open(RUNTIME_WORKFLOW, encoding="utf-8") as f:
            text = f.read()
        for job in ("laufey", "denort", "denort_bin", "denort_slim_bin", "cli_build"):
            block = job_block(text, job)
            self.assertIn("setup_sccache.sh", block, job)
            self.assertIn(
                "CACHE_OFF: ${{ github.ref_type == 'tag' || inputs.release_version }}",
                block,
                job,
            )

    def test_tests_setup_wires_sccache(self):
        with open(SETUP_ACTION, encoding="utf-8") as f:
            action = f.read()
        self.assertIn("setup_sccache.sh", action)
        self.assertIn("sccache-endpoint", action)
        with open(TESTS_OS_WORKFLOW, encoding="utf-8") as f:
            os_wf = f.read()
        self.assertIn("sccache-endpoint: ${{ vars.SCCACHE_WEBDAV_ENDPOINT }}", os_wf)


if __name__ == "__main__":
    unittest.main()
