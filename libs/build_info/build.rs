// Copyright 2026 the Denext authors. MIT license.

use std::env;
use std::path::Path;

/// denext (DENEXT.md item 188): `DENEXT_DENORT_SHA256S` and
/// `DENEXT_DENORT_SLIM_SHA256S`, the SHA-256 of each target's
/// `deno-denort[-slim]-<version>-<target>.zip` that `deno compile` accepts.
/// The release workflow sets them; a malformed list fails the build here
/// rather than every `deno compile` of the shipped CLI.
#[allow(clippy::disallowed_methods, reason = "build code")]
fn check_denext_denort_sha256s() {
  for var in ["DENEXT_DENORT_SHA256S", "DENEXT_DENORT_SLIM_SHA256S"] {
    println!("cargo:rerun-if-env-changed={var}");
    let Ok(list) = env::var(var) else {
      continue;
    };
    let mut seen = std::collections::HashMap::new();
    for entry in list.split(',').map(str::trim).filter(|e| !e.is_empty()) {
      let Some((target, hash)) = entry.split_once('=') else {
        panic!("{var}: malformed entry '{entry}' (want <target>=<sha256>)");
      };
      let (target, hash) = (target.trim(), hash.trim().to_ascii_lowercase());
      assert!(
        !target.is_empty()
          && hash.len() == 64
          && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "{var}: malformed entry '{entry}' (want <target>=<sha256>)"
      );
      if let Some(previous) = seen.insert(target.to_string(), hash.clone()) {
        assert_eq!(previous, hash, "{var}: two entries for {target} disagree");
      }
    }
  }
}

#[allow(clippy::disallowed_methods, reason = "build code")]
fn main() {
  let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
  let version_path = Path::new(&manifest_dir).join("../../cli/lib/version.txt");
  println!("cargo:rerun-if-changed={}", version_path.display());
  let text = std::fs::read_to_string(&version_path).unwrap();
  println!("cargo:rustc-env=DENO_VERSION={}", text.trim());

  // denext: the upstream Deno release this fork is built from (DENEXT.md
  // "Versioning"); `engines.deno` and the release channel use it.
  let upstream_path =
    Path::new(&manifest_dir).join("../../cli/lib/upstream_version.txt");
  println!("cargo:rerun-if-changed={}", upstream_path.display());
  let upstream = std::fs::read_to_string(&upstream_path).unwrap();
  println!("cargo:rustc-env=UPSTREAM_DENO_VERSION={}", upstream.trim());

  println!("cargo:rerun-if-env-changed=GIT_COMMIT_HASH");
  let commit_hash = env::var("GIT_COMMIT_HASH")
    .ok()
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty())
    .unwrap_or_else(git_commit_hash);
  println!("cargo:rustc-env=GIT_COMMIT_HASH={commit_hash}");
  let short_len = commit_hash.len().min(7);
  println!(
    "cargo:rustc-env=GIT_COMMIT_HASH_SHORT={}",
    &commit_hash[..short_len]
  );

  println!("cargo:rerun-if-env-changed=DENO_CANARY");
  println!("cargo:rerun-if-env-changed=DENO_RC");
  println!("cargo:rerun-if-env-changed=DENEXT_VERSION");
  check_denext_denort_sha256s();

  println!("cargo:rustc-env=TARGET={}", env::var("TARGET").unwrap());
  println!("cargo:rustc-env=PROFILE={}", env::var("PROFILE").unwrap());
}

fn git_commit_hash() -> String {
  if let Ok(output) = std::process::Command::new("git")
    .arg("rev-list")
    .arg("-1")
    .arg("HEAD")
    .output()
  {
    if output.status.success() {
      std::str::from_utf8(&output.stdout[..40])
        .unwrap()
        .to_string()
    } else {
      // When not in git repository
      // (e.g. when the user install by `cargo install deno`)
      "UNKNOWN".to_string()
    }
  } else {
    // When there is no git command for some reason
    "UNKNOWN".to_string()
  }
}
