// Copyright 2026 the Denext authors. MIT license.

//! denext's npm supply-chain gates (DENEXT.md items 83-86):
//!
//! - [`advisories`]: refuse versions listed as malicious (OSV `MAL-*`).
//! - [`downloads`]: `deno add` of a package with very low weekly downloads
//!   warns (or, with `low-download-check=prompt`, asks first): a typosquat
//!   guard. The dependencies the added packages bring in get the same
//!   check, and a name close to a widely used package is named with it.
//! - [`jail`]: approved lifecycle scripts run confined; `jail_proxy` is the
//!   allow-listing proxy a script with a host list reaches the network
//!   through. The jail decides the policy; the OS enforcers (`sandbox_linux`,
//!   `sandbox_macos`) and the proxy live in the `deno_sandbox` crate, which
//!   `denort` can use too.
//! - `paranoid` (resolved in `deno_npmrc::resolve_supply_chain`): all of them
//!   on, each failing closed.

pub mod advisories;
pub mod builtin_exceptions;
pub mod downloads;
pub mod jail;
#[cfg(test)]
mod jail_os_tests;
pub mod node_headers;
mod popular_names;

use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[cfg(target_os = "linux")]
pub(crate) use deno_sandbox::linux as sandbox_linux;
#[cfg(target_os = "macos")]
pub(crate) use deno_sandbox::macos as sandbox_macos;
use deno_sandbox::proxy as jail_proxy;
pub(crate) use deno_terminal::colors;
use url::Url;

/// Text response returned by [`SupplyChainHttpClient`].
#[derive(Debug, Clone)]
pub struct HttpTextResponse {
  pub status: http::StatusCode,
  pub retry_after: Option<String>,
  pub body: String,
}

/// Minimal HTTP transport interface supplied by the CLI's `HttpClientProvider`
/// so `deno_supply_chain` compiles with zero `deno_fetch` / `deno_core` /
/// `deno_runtime` / V8 dependencies.
#[async_trait::async_trait(?Send)]
pub trait SupplyChainHttpClient: Send + Sync + std::fmt::Debug {
  async fn get_text(
    &self,
    url: Url,
    timeout: Duration,
  ) -> Result<HttpTextResponse, anyhow::Error>;

  async fn post_json(
    &self,
    url: Url,
    body: &serde_json::Value,
    timeout: Duration,
  ) -> Result<HttpTextResponse, anyhow::Error>;

  async fn download(&self, url: Url) -> Result<Vec<u8>, anyhow::Error>;
}

/// Process-wide runtime hooks supplied by the CLI so `deno_supply_chain` stays
/// decoupled from `deno_runtime::deno_process`, `cli/util/draw_thread`, and
/// `cli/node_compat_shim`.
#[derive(Clone, Copy)]
pub struct RuntimeHooks {
  pub pin_child_env_var: fn(OsString, OsString),
  pub current_deno_exe: fn() -> std::io::Result<PathBuf>,
  pub draw_thread_hide: fn(),
  pub draw_thread_show: fn(),
}

static RUNTIME_HOOKS: OnceLock<RuntimeHooks> = OnceLock::new();

/// Installs the process-wide runtime hooks (idempotent; first call wins).
pub fn set_runtime_hooks(hooks: RuntimeHooks) {
  let _ = RUNTIME_HOOKS.set(hooks);
}

pub(crate) fn pin_child_env_var(key: OsString, value: OsString) {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.pin_child_env_var)(key, value);
  }
}

pub(crate) fn current_deno_exe() -> std::io::Result<PathBuf> {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    return (hooks.current_deno_exe)();
  }
  #[allow(clippy::disallowed_methods, reason = "resolving the deno executable")]
  let exe = std::env::current_exe()?;
  Ok(canonicalize_path(&exe).unwrap_or(exe))
}

pub(crate) fn draw_thread_hide() {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.draw_thread_hide)();
  }
}

pub(crate) fn draw_thread_show() {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.draw_thread_show)();
  }
}

pub(crate) fn canonicalize_path(path: &Path) -> std::io::Result<PathBuf> {
  #[allow(clippy::disallowed_methods, reason = "canonicalize wrapper")]
  Ok(deno_path_util::strip_unc_prefix(path.canonicalize()?))
}

static GATE_REFUSED: AtomicBool = AtomicBool::new(false);

/// Records that a supply-chain gate refused an install, so `deno add` can put
/// the configuration files back as they were.
pub fn mark_gate_refused() {
  GATE_REFUSED.store(true, Ordering::SeqCst);
}

pub fn gate_refused() -> bool {
  GATE_REFUSED.load(Ordering::SeqCst)
}

/// A test hook for the gates' web services, from the environment (the spec
/// tests point them at a local fixture server).
pub(crate) fn service_url_from_env(env_var: &str, default: &str) -> Url {
  #[allow(clippy::disallowed_methods, reason = "a fixed service URL override")]
  let value = std::env::var(env_var).ok().filter(|v| !v.trim().is_empty());
  let text = value.as_deref().unwrap_or(default);
  let text = if text.ends_with('/') {
    text.to_string()
  } else {
    format!("{text}/")
  };
  Url::parse(&text).unwrap_or_else(|_| {
    log::warn!("Ignoring {env_var}: not a URL");
    Url::parse(default).unwrap()
  })
}

/// Whether `DENO_NPM_DOWNLOADS_URL` / `DENO_OSV_URL` were set (the test
/// fixtures, or a mirror).
pub(crate) fn service_url_overridden(env_var: &str) -> bool {
  #[allow(clippy::disallowed_methods, reason = "a fixed service URL override")]
  std::env::var(env_var)
    .ok()
    .is_some_and(|v| !v.trim().is_empty())
}
