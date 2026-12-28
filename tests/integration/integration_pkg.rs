// Copyright 2026 the Denext authors. MIT license.

mod common;

#[path = "cache_tests.rs"]
mod cache;
#[path = "install_tests.rs"]
mod install;
#[path = "jsr_tests.rs"]
mod jsr;
#[path = "npm_tests.rs"]
mod npm;
#[path = "pm_tests.rs"]
mod pm;
#[path = "publish_tests.rs"]
mod publish;
#[path = "upgrade_tests.rs"]
mod upgrade;

pub fn main() {
  common::run_integration_suite("integration_pkg", module_path!(), file!());
}
