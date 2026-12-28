// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]

pub mod args;
pub mod bin_name_resolver;
pub mod cache;
pub mod cdp;
pub mod factory;
pub mod file_fetcher;
pub mod graph_container;
pub mod graph_util;
pub mod hmr;
pub mod hooks;
pub mod http_util;
pub mod install_reporter;
pub mod jsr;
pub mod module_loader;
pub mod node;
pub mod node_compat_shim;
pub mod npm;
pub mod npm_bin;
pub mod npm_shim;
pub mod ops;
pub mod registry;
pub mod resolver;
pub mod revocation_check;
pub mod sandbox;
pub mod supply_chain;
pub mod task_runner;
pub mod tsc;
pub mod type_checker;
pub mod util;
pub mod vitest;
pub mod worker;

pub use deno_terminal::colors;

pub const BUILD_TARGET: &str = env!("TARGET");
pub const BUILD_PROFILE: &str = env!("PROFILE");

pub mod sys {
  #[allow(clippy::disallowed_types, reason = "definition")]
  pub type CliSys = sys_traits::impls::RealSys;
}

pub fn unstable_exit_cb(feature: &str, api_name: &str) {
  log::error!(
    "Unstable API '{api_name}'. The `--unstable-{}` flag must be provided.",
    feature
  );
  deno_runtime::exit(70);
}

#[inline(always)]
pub fn boot_phase(label: &str) {
  use std::sync::OnceLock;
  use std::time::Instant;
  static START: OnceLock<Instant> = OnceLock::new();
  static ENABLED: OnceLock<bool> = OnceLock::new();
  let start = START.get_or_init(Instant::now);
  #[allow(
    clippy::disallowed_methods,
    reason = "diagnostic env var; startup profiling only"
  )]
  let enabled =
    *ENABLED.get_or_init(|| std::env::var_os("DENO_STARTUP_PHASES").is_some());
  if enabled {
    #[allow(clippy::print_stderr, reason = "diagnostic")]
    {
      eprintln!("[boot] {label:>28}  {:?}", start.elapsed());
    }
  }
}
