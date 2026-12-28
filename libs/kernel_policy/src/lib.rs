// Copyright 2026 the Denext authors. MIT license.

use std::ffi::OsString;
use std::sync::OnceLock;

pub mod kernel_apply;
pub mod kernel_desktop;
pub mod kernel_inherit;
#[cfg(unix)]
pub mod kernel_net_broker;
pub mod kernel_plan;
pub mod kernel_policy;
pub mod kernel_sandbox;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod kernel_supervise;

/// A hook that may append a note to a `PermissionDenied` error message.
pub type PermissionDeniedNote =
  fn(errno: Option<i32>, message: &str) -> Option<&'static str>;

/// Process-wide runtime hooks supplied by `deno_lib` (backed by
/// `deno_runtime::deno_process`, `deno_runtime::deno_io`,
/// `deno_runtime::deno_core::error`, and `deno_resolver::npmrc`) so
/// `deno_kernel_policy` compiles with zero V8 / `deno_core` / `deno_runtime`
/// dependencies.
#[derive(Clone, Copy)]
pub struct RuntimeHooks {
  pub pin_child_env_var: fn(OsString, OsString),
  pub repin_child_env_var: fn(OsString, OsString),
  #[cfg(unix)]
  pub pin_child_fd: fn(i32),
  #[cfg(unix)]
  pub exclude_inherited_fd: fn(i32),
  pub set_permission_denied_note: fn(PermissionDeniedNote),
  pub set_kernel_confined: fn(),
}

static RUNTIME_HOOKS: OnceLock<RuntimeHooks> = OnceLock::new();

/// Installs the process-wide runtime hooks (idempotent; first call wins).
pub fn set_runtime_hooks(hooks: RuntimeHooks) {
  let _ = RUNTIME_HOOKS.set(hooks);
}

#[cfg_attr(
  not(any(target_os = "linux", target_os = "macos")),
  allow(dead_code, reason = "only used on Linux and macOS kernel sandboxes")
)]
pub(crate) fn pin_child_env_var(key: OsString, value: OsString) {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.pin_child_env_var)(key, value);
  }
}

#[cfg_attr(
  not(any(target_os = "linux", target_os = "macos")),
  allow(dead_code, reason = "only used on Linux and macOS kernel sandboxes")
)]
pub(crate) fn repin_child_env_var(key: OsString, value: OsString) {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.repin_child_env_var)(key, value);
  }
}

#[cfg(unix)]
#[cfg_attr(
  not(any(target_os = "linux", target_os = "macos")),
  allow(dead_code, reason = "only used on Linux and macOS kernel sandboxes")
)]
pub(crate) fn pin_child_fd(fd: i32) {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.pin_child_fd)(fd);
  }
}

#[cfg(unix)]
#[cfg_attr(
  not(any(target_os = "linux", target_os = "macos")),
  allow(dead_code, reason = "only used on Linux and macOS kernel sandboxes")
)]
pub(crate) fn exclude_inherited_fd(fd: i32) {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.exclude_inherited_fd)(fd);
  }
}

#[cfg_attr(
  not(any(target_os = "linux", target_os = "macos")),
  allow(dead_code, reason = "only used on Linux and macOS kernel sandboxes")
)]
pub(crate) fn set_permission_denied_note(note: PermissionDeniedNote) {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.set_permission_denied_note)(note);
  }
}

#[cfg_attr(
  not(any(target_os = "linux", target_os = "macos")),
  allow(dead_code, reason = "only used on Linux and macOS kernel sandboxes")
)]
pub(crate) fn set_kernel_confined() {
  if let Some(hooks) = RUNTIME_HOOKS.get() {
    (hooks.set_kernel_confined)();
  }
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
  use sha2::Digest;
  faster_hex::hex_string(&sha2::Sha256::digest(data))
}
