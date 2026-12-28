// Copyright 2026 the Denext authors. MIT license.

pub use deno_kernel_policy::kernel_apply::*;

pub fn start_desktop(
  start: &CompiledStart,
  strict: bool,
  engine: crate::kernel_sandbox::Engine,
) -> Result<CompiledOutcome, CompiledStartError> {
  crate::init_kernel_runtime_hooks();
  deno_kernel_policy::kernel_apply::start_desktop(start, strict, engine)
}

pub fn start_desktop_with(
  start: &CompiledStart,
  strict: bool,
  engine: crate::kernel_sandbox::Engine,
  extras: DesktopExtras,
) -> Result<CompiledOutcome, CompiledStartError> {
  crate::init_kernel_runtime_hooks();
  deno_kernel_policy::kernel_apply::start_desktop_with(
    start, strict, engine, extras,
  )
}

pub fn start_compiled(
  start: &CompiledStart,
) -> Result<CompiledOutcome, CompiledStartError> {
  crate::init_kernel_runtime_hooks();
  deno_kernel_policy::kernel_apply::start_compiled(start)
}
