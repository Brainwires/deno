# shellcheck shell=bash
# Shared helpers for the denext runtime scripts. Source, don't execute.

# An assertion that fails with a message naming what it checked, instead of
# `set -e`'s silent exit on a bare `test` / `[`:
#   need "the runtime library in the archive" test -f "$dir/$lib"
need() {
  local what=$1
  shift
  "$@" || { echo "::error::check failed: $what ($*)" >&2; exit 1; }
}

# The runtime library `deno desktop` reads through DENORT_DESKTOP_BIN.
runtime_lib_name() {
  case "$1" in
    *-apple-darwin) echo libdenort.dylib ;;
    *-linux-gnu) echo libdenort.so ;;
    *-windows-msvc) echo denort.dll ;;
    *) echo "unknown target: $1" >&2; return 1 ;;
  esac
}

# The binary in a `deno-cli-*` archive (assemble_cli.sh).
cli_bin_name() {
  case "$1" in
    *-windows-msvc) echo deno.exe ;;
    *) echo deno ;;
  esac
}

archive_ext() {
  case "$1" in
    *-windows-msvc) echo zip ;;
    *) echo tar.gz ;;
  esac
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

size_of() {
  wc -c <"$1" | tr -d ' '
}

# A path the native (non-MSYS) programs on this runner understand.
native_path() {
  if command -v cygpath >/dev/null 2>&1; then
    cygpath -w "$1"
  else
    echo "$1"
  fi
}

# A POSIX path for the MSYS tools (GNU tar reads "D:/x" as host "D").
unix_path() {
  if command -v cygpath >/dev/null 2>&1; then
    cygpath -u "$1"
  else
    echo "$1"
  fi
}

# The JSON a file holds (toolchain_info.py's record), for a BUILD_INFO.json
# heredoc, or `null` when there is no such file (no path given, or artifacts
# reused from a run that recorded none).
json_or_null() {
  local f=""
  if [ -n "${1:-}" ]; then f=$(unix_path "$1"); fi
  if [ -n "$f" ] && [ -s "$f" ]; then
    cat "$f"
  else
    echo null
  fi
}

# Unpack an archive produced by assemble.sh into an (empty) directory.
unpack_archive() {
  local archive=$1 dest=$2
  mkdir -p "$dest"
  case "$archive" in
    *.zip) 7z x -y -bd -o"$(native_path "$dest")" "$(native_path "$archive")" >/dev/null ;;
    *.tar.gz) tar -xzf "$archive" -C "$dest" ;;
    *) echo "unknown archive type: $archive" >&2; return 1 ;;
  esac
}

# Wait for a background process to write a non-empty file: up to 60 s (a CI
# macOS runner can take many seconds to start Python), and not past its exit.
wait_for_file() { # <file> <pid>
  local deadline=$((SECONDS + 60))
  while [ "$SECONDS" -lt "$deadline" ]; do
    test -s "$1" && return 0
    kill -0 "$2" 2>/dev/null || { test -s "$1"; return; }
    sleep 0.1
  done
  return 1
}

# Run a `codesign --timestamp ...` command, again while Apple's timestamp
# service briefly fails. codesign reports that in several ways (SecBase.h):
# "The timestamp service is not available." (errSecTimestampServiceNotAvailable,
# -67885); "A timestamp was expected but was not found." (errSecTimestampMissing,
# -67882: the service answered without a timestamp, or the connection dropped);
# "The time source for the Timestamp Authority is not available."
# (errSecTimestampTimeNotAvailable, -67889); "The timestamp request cannot be
# handled due to system failure." (errSecTimestampSystemFailure, -67893).
# Up to 5 tries, waiting 10, 20, 40 and 60 s between them
# (SIGN_TIMESTAMP_DELAYS, space separated seconds, overrides the waits and so
# the number of tries). Any other failure, and the last try's, returns its
# status at once with codesign's output shown.
#   codesign_retrying codesign --force --timestamp --sign "$identity" "$f"
codesign_retrying() {
  local out status delay
  # Word splitting, not an array: macOS's /bin/bash 3.2 fails on an empty
  # array's expansion under `set -u`.
  # shellcheck disable=SC2086
  for delay in ${SIGN_TIMESTAMP_DELAYS-10 20 40 60} ""; do
    status=0
    out=$("$@" 2>&1) || status=$?
    [ -z "$out" ] || printf '%s\n' "$out" >&2
    if [ "$status" -eq 0 ]; then return 0; fi
    if ! printf '%s' "$out" |
      grep -Eqi 'timestamp service is not available|errSecTimestampServiceNotAvailable|-67885|timestamp was expected but was not found|errSecTimestampMissing|-67882|time source for the Timestamp Authority is not available|errSecTimestampTimeNotAvailable|-67889|timestamp request cannot be handled due to system failure|errSecTimestampSystemFailure|-67893'; then
      return "$status"
    fi
    if [ -z "$delay" ]; then
      echo "::error::Apple's timestamp service kept failing for every try: $*" >&2
      return "$status"
    fi
    echo "::warning::Apple's timestamp service failed; trying again in ${delay}s" >&2
    sleep "$delay"
  done
}

# notary_submit_retrying <json out> notarytool-command...: runs the command (an
# `xcrun notarytool submit ... --output-format json`), its stdout into <json
# out>, and runs it again (after NOTARY_SUBMIT_DELAYS, default 30 then 60 s)
# while the answer has no submission id: the upload never reached Apple
# (notarytool's S3 multipart upload aborted mid-way on the ~100 MB libdenort of
# 3.0.0-denext.35 and .36). A submission with an id was reviewed; its verdict
# stands, so it is never submitted again. Returns 0; the caller reads the JSON.
notary_submit_retrying() {
  local out=$1 delay id
  shift
  # shellcheck disable=SC2086
  for delay in ${NOTARY_SUBMIT_DELAYS-30 60} ""; do
    "$@" >"$out" || true
    id=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("id", ""))' "$out" 2>/dev/null || true)
    if [ -n "$id" ]; then return 0; fi
    if [ -z "$delay" ]; then
      echo "::error::notarytool got no submission id on any try (every upload failed)" >&2
      return 0
    fi
    echo "::warning::notarytool got no submission id (the upload failed); submitting again in ${delay}s" >&2
    sleep "$delay"
  done
}
