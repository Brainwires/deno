// Copyright 2018-2026 the Deno authors. MIT license.

use std::env;
use std::path::Path;
use std::path::PathBuf;

/// Read the pinned `laufey` dependency from `cli/rt_desktop/Cargo.toml` and
/// `cli/laufey_sums.lock` and expose it as `LAUFEY_VERSION` and `LAUFEY_REV`.
/// Desktop backend downloads are resolved against
/// `github.com/Brainwires/laufey/releases/tag/v{LAUFEY_VERSION}`.
///
/// Watching `cli/rt_desktop/Cargo.toml` and `cli/laufey_sums.lock` instead of
/// the workspace `Cargo.lock` avoids re-running `cli/build.rs` whenever any
/// unrelated workspace crate updates `Cargo.lock`, while still failing the
/// build if the laufey pin and `cli/laufey_sums.lock` disagree.
fn emit_laufey_version() {
  let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
  let rt_desktop_manifest =
    Path::new(&manifest_dir).join("rt_desktop/Cargo.toml");
  println!("cargo:rerun-if-changed={}", rt_desktop_manifest.display());

  // During `cargo publish` the crate is verified in an isolated package dir
  // where `cli/rt_desktop/Cargo.toml` is absent. Fall back to the `# version:`
  // directive committed in `cli/laufey_sums.lock`, which is always bundled into
  // the published tarball.
  match laufey_pin_from_manifest(&rt_desktop_manifest) {
    Some(LaufeyManifestPin::BrainwiresRev(rev)) => {
      let Some(version) = laufey_version_from_sums(&manifest_dir) else {
        panic!(
          "cli/laufey_sums.lock has no pinned `# version:` for Brainwires/laufey \
           at {rev} — regenerate it with `deno run -A \
           tools/denext/update_laufey_sums.ts v<version>`"
        );
      };
      check_laufey_pinned_sums_commit(&manifest_dir, &version, &rev);
      println!("cargo:rustc-env=LAUFEY_VERSION={version}");
      // denext (DENEXT.md item 620): the pinned commit, for the test that
      // holds the pin, the sums lock and RELEASED_LAUFEY_INCOMPATIBLE together
      println!("cargo:rustc-env=LAUFEY_REV={rev}");
      return;
    }
    Some(LaufeyManifestPin::Version(version)) => {
      check_laufey_pinned_sums_version(&manifest_dir, &version);
      println!("cargo:rustc-env=LAUFEY_VERSION={version}");
      println!("cargo:rustc-env=LAUFEY_REV=");
      return;
    }
    Some(LaufeyManifestPin::Other) | None => {}
  }

  if let Some(version) = laufey_version_from_sums(&manifest_dir) {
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
    // Skip whitespace and commas/braces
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
fn laufey_sums_directive(manifest_dir: &str, key: &str) -> Option<String> {
  let sums_path = Path::new(manifest_dir).join("laufey_sums.lock");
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
/// equal Cargo.lock's rev. A rev between releases, or a lock regenerated for
/// another tag, is a compile error.
fn check_laufey_pinned_sums_commit(
  manifest_dir: &str,
  laufey_version: &str,
  rev: &str,
) {
  let regenerate = format!(
    "pin cli/rt_desktop/Cargo.toml's laufey rev to the Brainwires/laufey \
     v{laufey_version} tag's commit and regenerate the lock: `deno run -A \
     tools/denext/update_laufey_sums.ts v{laufey_version}`"
  );
  let Some(commit) = laufey_sums_directive(manifest_dir, "commit") else {
    panic!(
      "cli/laufey_sums.lock records no `# commit:` for laufey \
       v{laufey_version}, but Cargo.lock pins Brainwires/laufey at {rev}: \
       {regenerate}"
    );
  };
  if commit != rev {
    panic!(
      "cli/laufey_sums.lock is for Brainwires/laufey v{laufey_version} at \
       {commit}, but Cargo.lock pins laufey at {rev} (not that release's tag \
       commit): {regenerate}"
    );
  }
}

/// Read the `# version: vX.Y.Z` directive from `cli/laufey_sums.lock`. This file
/// is committed and bundled into the published crate, so it is the version
/// source of truth during the `cargo publish` verification build where no
/// Cargo.lock pins `laufey`.
fn laufey_version_from_sums(manifest_dir: &str) -> Option<String> {
  let version = laufey_sums_directive(manifest_dir, "version")?;
  let pinned = version.trim_start_matches('v');
  (!pinned.is_empty()).then(|| pinned.to_string())
}

/// Confirm `cli/laufey_sums.lock` targets `laufey_version`. The lock file carries a
/// `# version: vX.Y.Z` directive that must match the `laufey` crate version
/// the binary is built against; a mismatch means the pinned digests are stale.
fn check_laufey_pinned_sums_version(manifest_dir: &str, laufey_version: &str) {
  let Some(pinned) = laufey_version_from_sums(manifest_dir) else {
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

fn check_appimage_runtime_hashes() {
  use sha2::Digest;
  let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
  for (rel, expected) in APPIMAGE_RUNTIME_HASHES {
    let path = Path::new(&manifest_dir).join(rel);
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

fn compress_appimage_runtimes(out_dir: &Path) {
  let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
  let output_dir = out_dir.join("appimage_runtime");
  std::fs::create_dir_all(&output_dir).unwrap();

  for (rel, _) in APPIMAGE_RUNTIME_HASHES {
    let path = Path::new(&manifest_dir).join(rel);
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

#[allow(clippy::disallowed_methods, reason = "build code")]
fn emit_startup_order_link_args(out_dir: &Path) {
  const ENABLE_ENV: &str = "DENO_USE_STARTUP_ORDER";
  const ORDER_FILE_ENV: &str = "DENO_STARTUP_ORDER_FILE";

  println!("cargo:rerun-if-env-changed={ENABLE_ENV}");
  println!("cargo:rerun-if-env-changed={ORDER_FILE_ENV}");

  if env::var_os(ENABLE_ENV).is_none() {
    return;
  }
  if env::var(ENABLE_ENV).ok().as_deref() != Some("1") {
    panic!("{ENABLE_ENV} must be unset or set to 1");
  }

  let profile = env::var("PROFILE").unwrap();
  if profile != "release" {
    panic!("startup ordering is only supported by the release profile");
  }

  let target = env::var("TARGET").unwrap();
  match target.as_str() {
    "aarch64-apple-darwin"
    | "aarch64-unknown-linux-gnu"
    | "x86_64-unknown-linux-gnu" => {}
    _ => return,
  }

  let source =
    PathBuf::from(env::var_os(ORDER_FILE_ENV).unwrap_or_else(|| {
      panic!(
        "{ORDER_FILE_ENV} must point to an order generated from the baseline \
       release binary using the default linker layout"
      )
    }));
  let source = source.canonicalize().unwrap_or_else(|error| {
    panic!(
      "failed to resolve startup order {}: {error}",
      source.display()
    )
  });
  println!("cargo:rerun-if-changed={}", source.display());

  let contents = if source.extension().is_some_and(|ext| ext == "zst") {
    let compressed = std::fs::read(&source).unwrap_or_else(|error| {
      panic!("failed to read startup order {}: {error}", source.display())
    });
    zstd::stream::decode_all(compressed.as_slice()).unwrap_or_else(|error| {
      panic!(
        "failed to decompress startup order {}: {error}",
        source.display()
      )
    })
  } else {
    std::fs::read(&source).unwrap_or_else(|error| {
      panic!("failed to read startup order {}: {error}", source.display())
    })
  };

  // Always use the same linker path for generated orders. Full-LTO output can
  // change when only the order-file path changes.
  let order_file = out_dir.join(format!("startup-order-{target}.order"));
  std::fs::write(&order_file, contents).unwrap_or_else(|error| {
    panic!(
      "failed to write startup order {}: {error}",
      order_file.display()
    )
  });

  let contents = std::fs::read_to_string(&order_file).unwrap_or_else(|error| {
    panic!(
      "failed to validate startup order {}: {error}",
      order_file.display()
    )
  });
  let symbol_count = contents
    .lines()
    .filter(|line| !line.is_empty() && !line.starts_with('#'))
    .count();
  if symbol_count < 1_000 {
    panic!(
      "startup order {} has only {symbol_count} symbols",
      order_file.display()
    );
  }

  let order_file = order_file.canonicalize().unwrap();
  match target.as_str() {
    "aarch64-apple-darwin" => println!(
      "cargo:rustc-link-arg-bin=deno=-Wl,-order_file,{}",
      order_file.display()
    ),
    "aarch64-unknown-linux-gnu" | "x86_64-unknown-linux-gnu" => {
      println!(
        "cargo:rustc-link-arg-bin=deno=-Wl,--symbol-ordering-file={}",
        order_file.display()
      );
      println!("cargo:rustc-link-arg-bin=deno=-Wl,--no-warn-symbol-ordering");
    }
    _ => unreachable!(),
  }
}

/// denext (DENEXT.md item 188): `DENEXT_DENORT_SHA256S` and
/// `DENEXT_DENORT_SLIM_SHA256S`, the SHA-256 of each target's
/// `deno-denort[-slim]-<version>-<target>.zip` that `deno compile` accepts
/// (cli/standalone/binary.rs, `EMBEDDED_DENORT_SHA256S` /
/// `EMBEDDED_DENORT_SLIM_SHA256S`). The release workflow sets them; a
/// malformed list fails the build here rather than every `deno compile` of the
/// shipped CLI.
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

fn main() {
  let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());

  check_denext_denort_sha256s();

  check_appimage_runtime_hashes();
  compress_appimage_runtimes(&out_dir);

  // Skip building from docs.rs.
  if env::var_os("DOCS_RS").is_some() {
    return;
  }

  deno_link_flags::print_napi_linker_flags("deno");
  deno_link_flags::print_webgpu_linker_flags("deno");

  // Host snapshots won't work when cross compiling.
  let target = env::var("TARGET").unwrap();
  let host = env::var("HOST").unwrap();
  let skip_cross_check =
    env::var("DENO_SKIP_CROSS_BUILD_CHECK").is_ok_and(|v| v == "1");
  if !skip_cross_check && target != host {
    panic!("Cross compiling with snapshot is not supported.");
  }

  // To debug snapshot issues uncomment:
  // op_fetch_asset::trace_serializer();

  emit_startup_order_link_args(&out_dir);

  if let Ok(c) = env::var("DENO_CANARY") {
    println!("cargo:rustc-env=DENO_CANARY={c}");
  }
  println!("cargo:rerun-if-env-changed=DENO_CANARY");

  println!("cargo:rustc-env=TARGET={}", env::var("TARGET").unwrap());
  println!("cargo:rustc-env=PROFILE={}", env::var("PROFILE").unwrap());

  emit_laufey_version();

  // The TARGET's OS, not the host's: `#[cfg(target_os)]` in a build script is
  // the host, so a deno.exe cross-built from macOS or Linux had no icon or
  // version resource (DENEXT.md item 577).
  if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
    compile_windows_resource(&out_dir);
  }
}

/// The deno.exe icon and version resource (`[package.metadata.winres]`).
fn compile_windows_resource(out_dir: &Path) {
  let mut res = winres::WindowsResource::new();
  // 0x0409 == MAKELANGID(LANG_ENGLISH, SUBLANG_ENGLISH_US)
  res.set_language(0x0409);
  if cfg!(windows) {
    // A Windows host: winres finds the SDK's rc.exe (MSVC) or windres (GNU).
    res.set_icon("deno.ico");
    res.compile().unwrap();
    return;
  }
  // A cross build: winres only runs rc.exe from a Windows SDK, so write its
  // resource script and compile it with LLVM's resource compiler (`RC_<target>`
  // or `RC` names another one), then hand the .res to the linker (link.exe and
  // lld-link both take one as an input).
  let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
  let icon = manifest_dir.join("deno.ico");
  println!("cargo:rerun-if-changed={}", icon.display());
  res.set_icon(icon.to_str().unwrap());
  let rc_file = out_dir.join("deno_resource.rc");
  let res_file = out_dir.join("deno_resource.res");
  res.write_resource_file(&rc_file).unwrap();
  let target = env::var("TARGET").unwrap();
  let rc_env = [
    format!("RC_{target}"),
    format!("RC_{}", target.replace('-', "_")),
    "RC".to_string(),
  ];
  for var in &rc_env {
    println!("cargo:rerun-if-env-changed={var}");
  }
  let rc = rc_env
    .iter()
    .find_map(env::var_os)
    .unwrap_or_else(|| "llvm-rc".into());
  // The script has no macros or includes, so no C preprocessor is needed; its
  // strings are UTF-8 (winres writes `#pragma code_page(65001)` too).
  let output = std::process::Command::new(&rc)
    .arg("/no-preprocess")
    .args(["/C", "65001", "/L", "0x409"])
    .arg("/I")
    .arg(&manifest_dir)
    .arg("/FO")
    .arg(&res_file)
    .arg(&rc_file)
    .output()
    .unwrap_or_else(|err| {
      panic!(
        "cross-building deno.exe needs a resource compiler for its icon and \
         version resource: could not run {} ({err}); install llvm-rc or set \
         RC_{target} or RC",
        Path::new(&rc).display()
      )
    });
  if !output.status.success() {
    panic!(
      "{} failed to compile {}:\n{}{}",
      Path::new(&rc).display(),
      rc_file.display(),
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
  }
  println!("cargo:rustc-link-arg-bins={}", res_file.display());
}
