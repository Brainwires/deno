#!/usr/bin/env bash
# Assemble one runtime archive per backend (webview, cef) for a target.
#
# Archive layout (no wrapping directory), matching what the STOCK
# `deno desktop` CLI resolves:
#
#   <runtime lib>        libdenort.dylib | libdenort.so | denort.dll
#                        -> DENORT_DESKTOP_BIN=<root>/<runtime lib>
#   laufey/              -> LAUFEY_DEV_DIR=<root>/laufey
#     webview/build/laufey_webview.app          (macOS, webview)
#     webview/build/laufey_webview[.exe]        (Linux/Windows, webview)
#     cef/build/Release/laufey.app              (macOS, cef)
#     cef/build/Release/laufey[.exe] + libcef.* + resources  (Linux/Windows, cef)
#     cef/build/Release/dictionaries/*.bdic     (Linux, cef: spellcheck;
#                                                fetch_dictionaries.py)
#     {webview/build,cef/build/Release}/liblaufey_webauthn.so
#                                               (Linux: passkeys with
#                                                security keys, libwebauthn)
#   BUILD_INFO.json      what was built from where, and with what
#                        (toolchain.denort / toolchain.laufey: the runner
#                        image, compilers and packages of each build,
#                        toolchain_info.py's TOOLCHAIN.json in the denort
#                        artifact and the laufey stage)
#   licenses/            deno, laufey and CEF licenses (and, on Linux,
#                        libwebauthn's and the Hunspell dictionaries')
#
# On Linux/Windows `deno desktop` copies the WHOLE directory holding the
# backend binary into the packaged app, so those directories hold only the
# backend's runtime files, never build-tree leftovers.
#
# Env: TARGET VERSION DENORT_DIR LAUFEY_TAR OUT_DIR DENO_VERSION DENO_SHA
#      LAUFEY_SHA CEF_VERSION RUN_URL
# (VERSION: the fork's own version, e.g. 3.0.0-denext.1; DENO_VERSION: the
# upstream Deno release it is built from, DENEXT.md "Versioning")
set -Eeuo pipefail
# A command that fails without printing anything is named here (line and
# command; also in functions, -E). A re-run with GitHub's debug logging
# (RUNNER_DEBUG=1) traces every command.
trap 'echo "assemble.sh: line $LINENO: \"$BASH_COMMAND\" exited $?" >&2' ERR
if [ "${RUNNER_DEBUG:-}" = 1 ]; then set -x; fi
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"

: "${TARGET:?}" "${VERSION:?}" "${DENORT_DIR:?}" "${LAUFEY_TAR:?}" "${OUT_DIR:?}"
: "${DENO_VERSION:?}" "${DENO_SHA:?}" "${LAUFEY_SHA:?}" "${CEF_VERSION:?}"

export COPYFILE_DISABLE=1 # no AppleDouble ._ files in macOS tarballs

repo_root=$(cd "$here/../.." && pwd)
lib=$(runtime_lib_name "$TARGET")
ext=$(archive_ext "$TARGET")
denort_dir=$(cd "$(unix_path "$DENORT_DIR")" && pwd)
laufey_tar=$(unix_path "$LAUFEY_TAR")
laufey_tar="$(cd "$(dirname "$laufey_tar")" && pwd)/$(basename "$laufey_tar")"
out_dir=$(unix_path "$OUT_DIR")
mkdir -p "$out_dir"
out_dir=$(cd "$out_dir" && pwd)

work=$(mktemp -d)
mkdir -p "$work/laufey"
(cd "$work/laufey" && tar -xf "$laufey_tar")

test -f "$denort_dir/$lib" || { echo "missing $denort_dir/$lib" >&2; exit 1; }

# Linux CEF: the Hunspell dictionaries of the common languages, which the host
# copies into a profile for the languages it checks (Chromium may not
# download them). macOS and Windows use the OS spellchecker.
dictionaries=""
case "$TARGET" in
  *-linux-gnu)
    dictionaries="$work/dictionaries"
    py=$(command -v python3 || command -v python)
    "$py" -I "$here/fetch_dictionaries.py" "$dictionaries/bdic" "$dictionaries/licenses"
    ;;
esac

for backend in webview cef; do
  name="deno-desktop-runtime-${VERSION}-${TARGET}-${backend}"
  root="$work/$name"
  mkdir -p "$root/laufey" "$root/licenses"
  cp "$denort_dir/$lib" "$root/$lib"
  case "$backend" in
    webview)
      test -d "$work/laufey/webview/build" || { echo "laufey stage has no webview/build" >&2; exit 1; }
      mkdir -p "$root/laufey/webview"
      cp -a "$work/laufey/webview/build" "$root/laufey/webview/build"
      ;;
    cef)
      test -d "$work/laufey/cef/build/Release" || { echo "laufey stage has no cef/build/Release" >&2; exit 1; }
      mkdir -p "$root/laufey/cef/build"
      cp -a "$work/laufey/cef/build/Release" "$root/laufey/cef/build/Release"
      if [ -n "$dictionaries" ]; then
        cp -a "$dictionaries/bdic" "$root/laufey/cef/build/Release/dictionaries"
        mkdir -p "$root/licenses/hunspell"
        cp "$dictionaries/licenses/"* "$root/licenses/hunspell/"
      fi
      ;;
  esac
  # Linux: each host dlopen()s liblaufey_webauthn.so from its own directory
  # for passkeys; an archive without it would ship no Linux passkeys.
  case "$TARGET" in
    *-linux-gnu)
      host_dir="$root/laufey/webview/build"
      [ "$backend" = cef ] && host_dir="$root/laufey/cef/build/Release"
      test -f "$host_dir/liblaufey_webauthn.so" || {
        echo "laufey stage has no liblaufey_webauthn.so beside the $backend host" >&2
        exit 1
      }
      test -f "$work/laufey/licenses/libwebauthn/COPYING" || {
        echo "laufey stage has no libwebauthn license" >&2
        exit 1
      }
      cp -a "$work/laufey/licenses/libwebauthn" "$root/licenses/libwebauthn"
      ;;
  esac
  cp "$repo_root/LICENSE.md" "$root/licenses/deno-LICENSE.md"
  cp "$work/laufey/licenses/LICENSE" "$root/licenses/laufey-LICENSE"
  if [ "$backend" = cef ]; then
    cp "$work/laufey/licenses/LICENSE.cef" "$root/licenses/cef-LICENSE"
  fi

  cat >"$root/BUILD_INFO.json" <<EOF
{
  "name": "$name",
  "version": "$VERSION",
  "target": "$TARGET",
  "backend": "$backend",
  "deno": { "version": "$DENO_VERSION", "repository": "https://github.com/${GITHUB_REPOSITORY:-Brainwires/deno}", "sha": "$DENO_SHA" },
  "laufey": { "repository": "https://github.com/Brainwires/laufey", "sha": "$LAUFEY_SHA", "apiVersion": ${LAUFEY_API_VERSION:-null} },
  "cef": { "version": "$CEF_VERSION" },
  "env": { "DENORT_DESKTOP_BIN": "$lib", "LAUFEY_DEV_DIR": "laufey" },
  "toolchain": { "denort": $(json_or_null "$denort_dir/TOOLCHAIN.json"), "laufey": $(json_or_null "$work/laufey/TOOLCHAIN.json") },
  "build": { "run": "${RUN_URL:-}" }
}
EOF

  archive="$out_dir/$name.$ext"
  rm -f "$archive"
  if [ "$ext" = zip ]; then
    (cd "$root" && 7z a -tzip -bd -mx=5 -mmt=on "$(native_path "$archive")" . >/dev/null)
  else
    tar -czf "$archive" -C "$root" .
  fi
  echo "$(sha256_of "$archive")  $name.$ext" >"$archive.sha256"
  echo "assembled $name.$ext ($(size_of "$archive") bytes)"
  cat "$archive.sha256"
done

rm -rf "$work"
