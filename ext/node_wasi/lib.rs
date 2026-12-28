// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

pub mod wasi;

deno_core::extension!(
  deno_node_wasi,
  deps = [deno_io, deno_fs],
  objects = [wasi::WasiContext],
);
