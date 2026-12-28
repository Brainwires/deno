// Copyright 2026 the Denext authors. MIT license.

#![allow(
  clippy::disallowed_methods,
  reason = "build-script linker flag helper"
)]
#![allow(clippy::print_stdout, reason = "prints cargo build script directives")]

use std::path::Path;

fn target_os() -> String {
  std::env::var("CARGO_CFG_TARGET_OS")
    .unwrap_or_else(|_| std::env::consts::OS.to_string())
}

pub fn print_napi_linker_flags(name: &str) {
  let os = target_os();
  let symbols_file_name = match os.as_str() {
    "android" | "freebsd" | "openbsd" => {
      "generated_symbol_exports_list_linux.def".to_string()
    }
    other => format!("generated_symbol_exports_list_{other}.def"),
  };
  let symbols_path = Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../../ext/napi")
    .join(&symbols_file_name)
    .canonicalize()
    .expect(
      "Missing symbols list! Generate using tools/napi/generate_symbols_lists.js",
    );

  println!("cargo:rerun-if-changed={}", symbols_path.display());

  match os.as_str() {
    "windows" => {
      println!(
        "cargo:rustc-link-arg-bin={name}=/DEF:{}",
        symbols_path.display()
      );
    }
    "macos" => {
      println!(
        "cargo:rustc-link-arg-bin={name}=-Wl,-exported_symbols_list,{}",
        symbols_path.display(),
      );
    }
    "linux" | "freebsd" | "openbsd" | "android" => {
      println!(
        "cargo:rustc-link-arg-bin={name}=-Wl,--export-dynamic-symbol-list={}",
        symbols_path.display(),
      );
    }
    _ => {}
  }
}

pub fn print_webgpu_linker_flags(name: &str) {
  if target_os() == "windows" {
    // these dls load slowly, so delay loading them
    let dlls = [
      // webgpu
      "d3dcompiler_47",
      "OPENGL32",
      "gdi32",
      "setupapi",
      "oleaut32",
      "combase",
      // network related functions
      "iphlpapi",
      // restart manager (only needed on the `deno clean` locked-file path)
      "rstrtmgr",
      // timer functions
      "winmm",
      // debugging/diagnostics (only needed on panic/crash)
      "dbghelp",
      "psapi",
      // Authenticode verification (only needed when a desktop app stages a
      // full-app update; runtime/ops/desktop_update/oscheck.rs)
      "wintrust",
      // performance counters (only needed by Deno.desktop.systemStats's GPU
      // figures; runtime/ops/system_stats.rs)
      "pdh",
    ];
    for dll in dlls {
      println!("cargo:rustc-link-arg-bin={name}=/delayload:{dll}.dll");
    }
    // enable delay loading
    println!("cargo:rustc-link-arg-bin={name}=delayimp.lib");
  }
}
