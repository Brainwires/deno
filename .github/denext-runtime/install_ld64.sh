#!/usr/bin/env bash
# Installs the ld64.lld that the aarch64-apple-darwin rustflags in
# .cargo/config.toml link with (-fuse-ld=lld, as deno's release does) as
# third_party/prebuilt/mac/ld64.lld, and adds its directory to GITHUB_PATH.
#
# It is LLVM's own `lld` from the macOS arm64 release archive of LLVM_VERSION
# (llvm/llvm-project's release assets), checked twice before anything links
# with it: the archive against LLVM_ARCHIVE_SHA256 and the extracted binary
# against LD64_SHA256. The release jobs that run this hold id-token and
# attestation rights, so a substituted linker would land in attested binaries.
# lld picks its Mach-O driver from the name it is run as, so the copy is named
# ld64.lld.
#
# LLVM 23.1.3 is the first release whose ld64.lld reads the macOS 27 SDK: its
# .tbd stubs (libSystem.tbd included) list an `arm64e.x1` target, which LLD 20
# (upstream's deno_third_party prebuilt, which tools/util.js still pins for its
# other tools) refuses. llvm/llvm-project#222721, on release/23.x since 23.1.3.
#
# LD64_CACHE_DIR (default: $RUNNER_TOOL_CACHE/denext-ld64 when that is set)
# keeps the verified binary for the next job on a persistent runner; a cached
# copy is used only when it still has LD64_SHA256.
#
# When LLVM_VERSION moves, update all three values: the archive's SHA-256 is
# the release asset's (GitHub lists it as the asset's digest), the binary's is
# of `LLVM-<version>-macOS-ARM64/bin/lld` in it.
set -euo pipefail

LLVM_VERSION=23.1.3
LLVM_ARCHIVE_SHA256=3dcfd88aec10be204a24037bcb0dc0ad777882e9dbe8ac60e2639060d8a794b1
LD64_SHA256=edde6ab11fb5258006ae0493ccaa3112c1a547aac36fe75c0317fb0ec559adea

source "$(dirname "$0")/lib.sh"

name="LLVM-$LLVM_VERSION-macOS-ARM64"
url="https://github.com/llvm/llvm-project/releases/download/llvmorg-$LLVM_VERSION/$name.tar.xz"
dir="${GITHUB_WORKSPACE:-$PWD}/third_party/prebuilt/mac"
bin="$dir/ld64.lld"
cache_dir="${LD64_CACHE_DIR:-${RUNNER_TOOL_CACHE:+$RUNNER_TOOL_CACHE/denext-ld64}}"
cached="${cache_dir:+$cache_dir/$LLVM_VERSION/ld64.lld}"
mkdir -p "$dir"

webdav_url="${SCCACHE_WEBDAV_ENDPOINT:+${SCCACHE_WEBDAV_ENDPOINT%/}/ld64-$LLVM_VERSION-$LD64_SHA256.gz}"
if [ -f "$bin" ] && [ "$(sha256_of "$bin")" = "$LD64_SHA256" ]; then
  echo "ld64.lld (LLD $LLVM_VERSION) already installed and verified"
elif [ -n "$cached" ] && [ -f "$cached" ] && [ "$(sha256_of "$cached")" = "$LD64_SHA256" ]; then
  cp "$cached" "$bin.tmp"
  mv -f "$bin.tmp" "$bin"
  echo "ld64.lld (LLD $LLVM_VERSION) restored from $cached"
elif [ -n "$webdav_url" ] && curl -fsSL --connect-timeout 2 --max-time 30 "$webdav_url" 2>/dev/null \
  | gzip -dc >"$bin.tmp" 2>/dev/null \
  && [ "$(sha256_of "$bin.tmp")" = "$LD64_SHA256" ]; then
  chmod 755 "$bin.tmp"
  mv -f "$bin.tmp" "$bin"
  echo "ld64.lld (LLD $LLVM_VERSION) restored from LAN cache ($webdav_url)"
else
  rm -f "$bin.tmp"
  tmp=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ld64.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  # The xz archive, not the zstd one: macOS's own tar reads xz, not zstd.
  curl -fsSL --retry 5 --retry-all-errors --connect-timeout 30 -o "$tmp/llvm.tar.xz" "$url"
  got=$(sha256_of "$tmp/llvm.tar.xz")
  if [ "$got" != "$LLVM_ARCHIVE_SHA256" ]; then
    echo "::error::$url has SHA-256 $got, expected $LLVM_ARCHIVE_SHA256"
    exit 1
  fi
  tar -xJf "$tmp/llvm.tar.xz" -C "$tmp" "$name/bin/lld"
  got=$(sha256_of "$tmp/$name/bin/lld")
  if [ "$got" != "$LD64_SHA256" ]; then
    echo "::error::$name/bin/lld has SHA-256 $got, expected $LD64_SHA256"
    exit 1
  fi
  chmod 755 "$tmp/$name/bin/lld"
  mv -f "$tmp/$name/bin/lld" "$bin"
  if [ -n "$cached" ]; then
    { mkdir -p "$(dirname "$cached")" && cp "$bin" "$cached.tmp" && mv -f "$cached.tmp" "$cached"; } ||
      echo "::warning::could not keep ld64.lld in $cache_dir"
  fi
  if [ -n "$webdav_url" ]; then
    gzip -c "$bin" >"$tmp/ld64.gz" &&
      curl -fsS --connect-timeout 2 --max-time 60 -T "$tmp/ld64.gz" "$webdav_url" >/dev/null 2>&1 ||
      echo "::notice::could not populate LAN cache for ld64.lld"
  fi
fi

got=$(sha256_of "$bin")
if [ "$got" != "$LD64_SHA256" ]; then
  echo "::error::$bin has SHA-256 $got, expected $LD64_SHA256"
  rm -f "$bin"
  exit 1
fi
echo "ld64.lld $got (LLD $LLVM_VERSION) verified"
echo "$dir" >>"${GITHUB_PATH:-/dev/null}"
