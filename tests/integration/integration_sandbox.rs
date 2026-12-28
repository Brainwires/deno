// Copyright 2026 the Denext authors. MIT license.

mod common;

#[path = "kernel_sandbox_tests.rs"]
mod kernel_sandbox;

pub fn main() {
  common::run_integration_suite("integration_sandbox", module_path!(), file!());
}
