// Copyright 2018-2026 the Deno authors. MIT license.

pub mod bootstrap;
#[cfg(feature = "ext-desktop")]
pub use deno_desktop::desktop;
#[cfg(feature = "ext-desktop")]
pub use deno_desktop_system_stats::system_stats;
#[cfg(feature = "ext-desktop")]
pub use deno_desktop_update as desktop_update;
#[cfg(feature = "ext-desktop")]
pub use deno_desktop_webview::desktop_cdp;
pub mod fs_events;
pub mod http;
pub mod permissions;
pub mod runtime;
pub mod tty;
pub mod web_worker;
pub mod worker_host;

use std::sync::Arc;

use deno_core::OpState;
use deno_features::FeatureChecker;

/// Helper for checking unstable features. Used for sync ops.
pub fn check_unstable(state: &OpState, feature: &str, api_name: &str) {
  state
    .borrow::<Arc<FeatureChecker>>()
    .check_or_exit(feature, api_name);
}

pub struct TestingFeaturesEnabled(pub bool);
