// Copyright 2026 the Denext authors. MIT license.

mod common;

#[path = "bench_tests.rs"]
mod bench;
#[path = "bump_version_tests.rs"]
mod bump_version;
#[path = "bundle_tests.rs"]
mod bundle;
#[path = "check_tests.rs"]
mod check;
#[path = "compile_tests.rs"]
mod compile;
#[path = "coverage_tests.rs"]
mod coverage;
#[path = "flags_tests.rs"]
mod flags;
#[path = "fmt_tests.rs"]
mod fmt;
#[path = "init_tests.rs"]
mod init;
#[path = "jupyter_tests.rs"]
mod jupyter;
#[path = "jupyter_client.rs"]
mod jupyter_client;
#[path = "lint_tests.rs"]
mod lint;
#[path = "repl_tests.rs"]
mod repl;
#[path = "task_tests.rs"]
mod task;
#[path = "test_tests.rs"]
mod test;

pub fn main() {
  common::run_integration_suite("integration_tools", module_path!(), file!());
}
