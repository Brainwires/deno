// Copyright 2018-2026 the Deno authors. MIT license.

use std::env;
use std::path::Path;

/// Read the pinned `laufey` dependency from `cli/rt_desktop/Cargo.toml` and
/// `cli/laufey_sums.lock` and expose it as `LAUFEY_VERSION` and `LAUFEY_REV`.
/// Desktop backend downloads are resolved against
/// `github.com/Brainwires/laufey/releases/tag/v{LAUFEY_VERSION}`.
///
/// Watching `cli/rt_desktop/Cargo.toml` and `cli/laufey_sums.lock` instead of
/// the workspace `Cargo.lock` avoids re-running this build script whenever any
/// unrelated workspace crate updates `Cargo.lock`, while still failing the
/// build if the laufey pin and `cli/laufey_sums.lock` disagree.
fn emit_laufey_version(cli_dir: &Path) {
  let rt_desktop_manifest = cli_dir.join("rt_desktop/Cargo.toml");
  println!("cargo:rerun-if-changed={}", rt_desktop_manifest.display());

  // During `cargo publish` the crate is verified in an isolated package dir
  // where `cli/rt_desktop/Cargo.toml` is absent. Fall back to the `# version:`
  // directive committed in `cli/laufey_sums.lock`.
  match laufey_pin_from_manifest(&rt_desktop_manifest) {
    Some(LaufeyManifestPin::BrainwiresRev(rev)) => {
      let Some(version) = laufey_version_from_sums(cli_dir) else {
        panic!(
          "cli/laufey_sums.lock has no pinned `# version:` for Brainwires/laufey \
           at {rev} — regenerate it with `deno run -A \
           tools/denext/update_laufey_sums.ts v<version>`"
        );
      };
      check_laufey_pinned_sums_commit(cli_dir, &version, &rev);
      println!("cargo:rustc-env=LAUFEY_VERSION={version}");
      // denext (DENEXT.md item 620): the pinned commit, for the test that
      // holds the pin, the sums lock and RELEASED_LAUFEY_INCOMPATIBLE together
      println!("cargo:rustc-env=LAUFEY_REV={rev}");
      return;
    }
    Some(LaufeyManifestPin::Version(version)) => {
      check_laufey_pinned_sums_version(cli_dir, &version);
      println!("cargo:rustc-env=LAUFEY_VERSION={version}");
      println!("cargo:rustc-env=LAUFEY_REV=");
      return;
    }
    Some(LaufeyManifestPin::Other) | None => {}
  }

  if let Some(version) = laufey_version_from_sums(cli_dir) {
    println!("cargo:rustc-env=LAUFEY_VERSION={version}");
  }
  println!("cargo:rustc-env=LAUFEY_REV=");
}

/// The `laufey` dependency pin in `cli/rt_desktop/Cargo.toml`.
enum LaufeyManifestPin {
  /// A crates.io version (`0.9.1`).
  Version(String),
  /// Full 40-char commit SHA pinned from `https://github.com/Brainwires/laufey`.
  BrainwiresRev(String),
  /// Another git or path source (no release tag pin).
  Other,
}

fn extract_inline_table_string(table: &str, key: &str) -> Option<String> {
  let bytes = table.as_bytes();
  let mut i = 0;
  while i < bytes.len() {
    while i < bytes.len()
      && matches!(bytes[i], b' ' | b'\t' | b',' | b'{' | b'}')
    {
      i += 1;
    }
    let key_start = i;
    while i < bytes.len()
      && (bytes[i].is_ascii_alphanumeric()
        || bytes[i] == b'_'
        || bytes[i] == b'-')
    {
      i += 1;
    }
    let found_key = &table[key_start..i];
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
      i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'=' {
      break;
    }
    i += 1;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
      i += 1;
    }
    if i < bytes.len() && bytes[i] == b'"' {
      i += 1;
      let val_start = i;
      while i < bytes.len() && bytes[i] != b'"' {
        i += 1;
      }
      let val = &table[val_start..i];
      if i < bytes.len() {
        i += 1;
      }
      if found_key == key {
        return Some(val.to_string());
      }
    } else {
      while i < bytes.len() && !matches!(bytes[i], b',' | b'}') {
        i += 1;
      }
    }
  }
  None
}

fn laufey_pin_from_manifest(manifest_path: &Path) -> Option<LaufeyManifestPin> {
  let manifest = std::fs::read_to_string(manifest_path).ok()?;
  let mut in_deps = false;
  for raw_line in manifest.lines() {
    let line = raw_line.trim();
    if line.is_empty() || line.starts_with('#') {
      continue;
    }
    if line.starts_with('[') {
      in_deps = line == "[dependencies]";
      continue;
    }
    if !in_deps {
      continue;
    }
    let Some(rest) = line.strip_prefix("laufey") else {
      continue;
    };
    let rest = rest.trim_start();
    let Some(rhs) = rest.strip_prefix('=') else {
      continue;
    };
    let rhs = rhs.trim();
    if let Some(quoted) =
      rhs.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
    {
      return Some(LaufeyManifestPin::Version(quoted.to_string()));
    }
    if rhs.starts_with('{') {
      if let Some(git) = extract_inline_table_string(rhs, "git") {
        let git_norm = git.trim_end_matches(".git");
        if git_norm == "https://github.com/Brainwires/laufey" {
          let rev = extract_inline_table_string(rhs, "rev").unwrap_or_default();
          let full = rev.len() == 40
            && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
          if !full {
            panic!(
              "cli/rt_desktop/Cargo.toml pins laufey from Brainwires/laufey at '{rev}': \
               pin the full commit of a laufey release tag with \
               `rev = \"<40-hex sha>\"` in cli/rt_desktop/Cargo.toml"
            );
          }
          return Some(LaufeyManifestPin::BrainwiresRev(rev));
        }
        return Some(LaufeyManifestPin::Other);
      }
      if extract_inline_table_string(rhs, "path").is_some() {
        return Some(LaufeyManifestPin::Other);
      }
      if let Some(version) = extract_inline_table_string(rhs, "version") {
        return Some(LaufeyManifestPin::Version(version));
      }
    }
    return None;
  }
  None
}

/// Read a `# <key>: <value>` directive from `cli/laufey_sums.lock`.
fn laufey_sums_directive(cli_dir: &Path, key: &str) -> Option<String> {
  let sums_path = cli_dir.join("laufey_sums.lock");
  println!("cargo:rerun-if-changed={}", sums_path.display());

  let sums = std::fs::read_to_string(&sums_path).ok()?;
  for line in sums.lines() {
    let Some(rest) = line.trim_start().strip_prefix('#') else {
      continue;
    };
    let Some(value) = rest.trim().strip_prefix(key) else {
      continue;
    };
    let Some(value) = value.strip_prefix(':') else {
      continue;
    };
    let value = value.trim();
    if !value.is_empty() {
      return Some(value.to_string());
    }
  }
  None
}

/// Confirm `cli/laufey_sums.lock` was generated for the Brainwires/laufey commit
/// the build links: its `# commit:` directive (the `v{laufey_version}` tag's
/// commit, resolved and recorded by `tools/denext/update_laufey_sums.ts`) must
/// equal `cli/rt_desktop/Cargo.toml`'s rev. A rev between releases, or a lock
/// regenerated for another tag, is a compile error.
fn check_laufey_pinned_sums_commit(
  cli_dir: &Path,
  laufey_version: &str,
  rev: &str,
) {
  let regenerate = format!(
    "pin cli/rt_desktop/Cargo.toml's laufey rev to the Brainwires/laufey \
     v{laufey_version} tag's commit and regenerate the lock: `deno run -A \
     tools/denext/update_laufey_sums.ts v{laufey_version}`"
  );
  let Some(commit) = laufey_sums_directive(cli_dir, "commit") else {
    panic!(
      "cli/laufey_sums.lock records no `# commit:` for laufey \
       v{laufey_version}, but cli/rt_desktop/Cargo.toml pins Brainwires/laufey at {rev}: \
       {regenerate}"
    );
  };
  if commit != rev {
    panic!(
      "cli/laufey_sums.lock is for Brainwires/laufey v{laufey_version} at \
       {commit}, but cli/rt_desktop/Cargo.toml pins laufey at {rev} (not that release's tag \
       commit): {regenerate}"
    );
  }
}

/// Read the `# version: vX.Y.Z` directive from `cli/laufey_sums.lock`.
fn laufey_version_from_sums(cli_dir: &Path) -> Option<String> {
  let version = laufey_sums_directive(cli_dir, "version")?;
  let pinned = version.trim_start_matches('v');
  (!pinned.is_empty()).then(|| pinned.to_string())
}

/// Confirm `cli/laufey_sums.lock` targets `laufey_version`.
fn check_laufey_pinned_sums_version(cli_dir: &Path, laufey_version: &str) {
  let Some(pinned) = laufey_version_from_sums(cli_dir) else {
    panic!(
      "cli/laufey_sums.lock has no pinned laufey version — populate it for \
       v{laufey_version} before building"
    );
  };
  if pinned != laufey_version {
    panic!(
      "cli/laufey_sums.lock pins Laufey v{pinned} but this build expects \
       v{laufey_version} — regenerate it from that release's SHA256SUMS: \
       `deno run -A tools/denext/update_laufey_sums.ts v{laufey_version}`"
    );
  }
}

/// SHA-256 digests of the vendored AppImage Type-2 runtime stubs (from
/// `cli/tools/appimage_runtime/README.md`). Verified at build time so a
/// silent local modification (or a bad rebase) of those checked-in binaries
/// can't slip into a release build undetected.
const APPIMAGE_RUNTIME_HASHES: &[(&str, &str)] = &[
  (
    "tools/appimage_runtime/runtime-x86_64",
    "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
  ),
  (
    "tools/appimage_runtime/runtime-aarch64",
    "00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444",
  ),
];

fn check_appimage_runtime_hashes(cli_dir: &Path) {
  use sha2::Digest;
  for (rel, expected) in APPIMAGE_RUNTIME_HASHES {
    let path = cli_dir.join(rel);
    println!("cargo:rerun-if-changed={}", path.display());
    let bytes = match std::fs::read(&path) {
      Ok(b) => b,
      Err(_) => continue,
    };
    let actual = format!("{:x}", sha2::Sha256::digest(&bytes));
    if actual != *expected {
      panic!(
        "checked-in AppImage runtime stub {} does not match the SHA-256 \
         pinned in cli/tools/appimage_runtime/README.md (expected {expected}, got {actual}). \
         If this update is intentional, refresh both the binary and the README.",
        path.display()
      );
    }
  }
}

fn compress_appimage_runtimes(cli_dir: &Path, out_dir: &Path) {
  let output_dir = out_dir.join("appimage_runtime");
  std::fs::create_dir_all(&output_dir).unwrap();

  for (rel, _) in APPIMAGE_RUNTIME_HASHES {
    let path = cli_dir.join(rel);
    let contents = std::fs::read(&path).unwrap();
    let compressed = zstd::bulk::compress(&contents, 19).unwrap();
    let mut output = Vec::with_capacity(4 + compressed.len());
    output.extend_from_slice(&(contents.len() as u32).to_le_bytes());
    output.extend_from_slice(&compressed);

    let file_name = path.file_name().unwrap().to_string_lossy();
    std::fs::write(output_dir.join(format!("{file_name}.zstd")), output)
      .unwrap();
  }
}

fn main() {
  let out_dir = std::path::PathBuf::from(env::var_os("OUT_DIR").unwrap());
  let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
  let cli_dir = Path::new(&manifest_dir)
    .parent()
    .expect("cli/desktop should live under cli/");

  check_appimage_runtime_hashes(cli_dir);
  compress_appimage_runtimes(cli_dir, &out_dir);

  println!("cargo:rustc-env=TARGET={}", env::var("TARGET").unwrap());

  emit_laufey_version(cli_dir);
}
