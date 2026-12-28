// Copyright 2026 the Denext authors. MIT license.

mod common;

#[path = "eval_tests.rs"]
mod eval;
#[path = "ffi_tests.rs"]
mod ffi;
#[path = "napi_tests.rs"]
mod napi;
#[path = "run_tests.rs"]
mod run;
#[path = "serve_tests.rs"]
mod serve;
#[path = "shared_library_tests.rs"]
mod shared_library_tests;
#[path = "sqlite_extension_tests.rs"]
mod sqlite_extension;
#[path = "watcher_tests.rs"]
mod watcher;

pub fn main() {
  common::run_integration_suite("integration_runtime", module_path!(), file!());
}
