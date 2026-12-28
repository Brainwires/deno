// Copyright 2026 the Denext authors. MIT license.

mod common;

#[path = "lsp_tests.rs"]
mod lsp;
#[path = "lsp_tsgo_tests.rs"]
mod lsp_tsgo;

pub fn main() {
  common::run_integration_suite("integration_lsp", module_path!(), file!());
}
