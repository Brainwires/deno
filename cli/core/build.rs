// Copyright 2026 the Denext authors. MIT license.

fn main() {
  println!("cargo:rerun-if-changed=build.rs");
  println!(
    "cargo:rustc-env=TARGET={}",
    std::env::var("TARGET").unwrap()
  );
  println!(
    "cargo:rustc-env=PROFILE={}",
    std::env::var("PROFILE").unwrap()
  );
}
