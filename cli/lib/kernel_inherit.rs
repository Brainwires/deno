// Copyright 2026 the Denext authors. MIT license.

pub use deno_kernel_policy::kernel_inherit::*;

pub fn load_at_startup() {
  crate::init_kernel_runtime_hooks();
  deno_kernel_policy::kernel_inherit::load_at_startup();
}
