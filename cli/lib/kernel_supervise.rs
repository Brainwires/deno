// Copyright 2026 the Denext authors. MIT license.

pub use deno_kernel_policy::kernel_supervise::*;

pub fn install_channel(sock: std::os::fd::OwnedFd, net: bool) -> bool {
  crate::init_kernel_runtime_hooks();
  deno_kernel_policy::kernel_supervise::install_channel(sock, net)
}

pub fn offer_dial() {
  crate::init_kernel_runtime_hooks();
  deno_kernel_policy::kernel_supervise::offer_dial();
}

pub fn adopt_inherited_dial(confined: bool) -> bool {
  crate::init_kernel_runtime_hooks();
  deno_kernel_policy::kernel_supervise::adopt_inherited_dial(confined)
}
