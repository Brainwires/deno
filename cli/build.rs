// Copyright 2018-2026 the Deno authors. MIT license.

use std::env;
use std::path::Path;
use std::path::PathBuf;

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

fn main() {
  let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());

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

  println!("cargo:rustc-env=TARGET={}", env::var("TARGET").unwrap());
  println!("cargo:rustc-env=PROFILE={}", env::var("PROFILE").unwrap());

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
