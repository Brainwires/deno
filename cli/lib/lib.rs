// Copyright 2018-2026 the Deno authors. MIT license.

pub mod args;
pub mod kernel_apply;
pub use deno_kernel_policy::kernel_desktop;
pub mod kernel_inherit;
#[cfg(unix)]
pub use deno_kernel_policy::kernel_net_broker;
pub use deno_kernel_policy::kernel_plan;
pub use deno_kernel_policy::kernel_policy;
pub use deno_kernel_policy::kernel_sandbox;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod kernel_supervise;
pub mod loader;
pub mod narrow_permissions;
pub mod npm;
pub mod resource_limits;
pub mod shared;
pub mod standalone;
pub mod sys;
pub mod util;
pub mod version;
pub mod worker;

/// Wires `deno_runtime`'s process-global hooks into `deno_kernel_policy`.
/// Idempotent; automatically called by the `kernel_*` entrypoints re-exported
/// from this crate.
pub fn init_kernel_runtime_hooks() {
  deno_kernel_policy::set_runtime_hooks(deno_kernel_policy::RuntimeHooks {
    pin_child_env_var: deno_runtime::deno_process::pin_child_env_var,
    repin_child_env_var: deno_runtime::deno_process::repin_child_env_var,
    #[cfg(unix)]
    pin_child_fd: deno_runtime::deno_process::pin_child_fd,
    #[cfg(unix)]
    exclude_inherited_fd: deno_runtime::deno_io::exclude_inherited_fd,
    set_permission_denied_note:
      deno_runtime::deno_core::error::set_permission_denied_note,
    set_kernel_confined: deno_resolver::npmrc::set_kernel_confined,
  });
}
