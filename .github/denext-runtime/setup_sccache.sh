#!/usr/bin/env bash
# Copyright 2026 the Denext authors. MIT license.
# Configure optional LAN sccache for non-tag self-hosted Rust builds.
#
# When CACHE_OFF=true (release tags and release_version dispatches) or
# GITHUB_REF_TYPE=tag, always clear RUSTC_WRAPPER and CARGO_BUILD_RUSTC_WRAPPER
# in GITHUB_ENV so release builds stay hermetic even if a self-hosted runner's
# environment pre-sets them.
#
# Otherwise, on a self-hosted runner where `sccache` is on PATH and an
# SCCACHE_WEBDAV_ENDPOINT (runner env or VAR_SCCACHE_WEBDAV_ENDPOINT) is set
# and reachable, enable RUSTC_WRAPPER=sccache. If the LAN cache server is
# unreachable, log a notice and keep RUSTC_WRAPPER empty so CI never breaks.
set -euo pipefail

: "${GITHUB_ENV:?}"

if [ "${CACHE_OFF:-}" = true ] || [ "${GITHUB_REF_TYPE:-}" = tag ]; then
  if [ "${RELEASE_TRUSTED_SCCACHE:-}" != true ]; then
    {
      echo "RUSTC_WRAPPER="
      echo "CARGO_BUILD_RUSTC_WRAPPER="
      echo "CMAKE_C_COMPILER_LAUNCHER="
      echo "CMAKE_CXX_COMPILER_LAUNCHER="
    } >>"$GITHUB_ENV"
    echo "sccache: off (hermetic release build)"
    exit 0
  fi
fi

endpoint="${SCCACHE_WEBDAV_ENDPOINT:-${VAR_SCCACHE_WEBDAV_ENDPOINT:-}}"
if [ "${RUNNER_ENVIRONMENT:-}" != self-hosted ] || [ -z "$endpoint" ]; then
  echo "sccache: off (${RUNNER_ENVIRONMENT:-unknown}, endpoint ${endpoint:+set}${endpoint:-unset})"
  exit 0
fi

# Isolate trusted release builds (tags / protected-branch release_version) into
# a dedicated WebDAV sub-prefix so PR and feature-branch caches never reach a
# signed release (production audit P9).
if [ "${RELEASE_TRUSTED_SCCACHE:-}" = true ]; then
  endpoint="${endpoint%/}/release-trusted"
fi

if ! command -v sccache >/dev/null 2>&1; then
  echo "sccache: off (sccache not on PATH)"
  exit 0
fi

# Any HTTP status code (not 000) confirms TCP+HTTP reachability (WebDAV roots
# often reply 200, 204, 207, 401, 403, 404 or 405 to GET).
code=$(curl -sS -o /dev/null -w '%{http_code}' --connect-timeout 2 --max-time 4 "$endpoint" 2>/dev/null || true)
if [ -z "$code" ] || [ "$code" = 000 ]; then
  echo "::notice::sccache: WebDAV endpoint unreachable ($endpoint); building without sccache"
  {
    echo "RUSTC_WRAPPER="
    echo "CARGO_BUILD_RUSTC_WRAPPER="
    echo "CMAKE_C_COMPILER_LAUNCHER="
    echo "CMAKE_CXX_COMPILER_LAUNCHER="
  } >>"$GITHUB_ENV"
  exit 0
fi

{
  echo "RUSTC_WRAPPER=sccache"
  echo "CARGO_BUILD_RUSTC_WRAPPER=sccache"
  echo "CMAKE_C_COMPILER_LAUNCHER=sccache"
  echo "CMAKE_CXX_COMPILER_LAUNCHER=sccache"
  echo "SCCACHE_WEBDAV_ENDPOINT=$endpoint"
  echo "CARGO_INCREMENTAL=0"
  if [ "${SKIP_RELEASE_DEBUG:-}" = true ]; then
    echo "CARGO_PROFILE_RELEASE_DEBUG=0"
  fi
} >>"$GITHUB_ENV"
echo "sccache: enabled ($(sccache --version), endpoint $endpoint, HTTP $code)"
