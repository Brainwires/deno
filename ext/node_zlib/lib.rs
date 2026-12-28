// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

extern crate libz_sys as zlib;

pub mod ops;

deno_core::extension!(
  deno_node_zlib,
  ops = [
    ops::op_zlib_crc32,
    ops::op_zlib_crc32_string,
    ops::op_zlib_crc32c,
    ops::op_zlib_crc32c_string,
  ],
  objects = [
    ops::BrotliDecoder,
    ops::BrotliEncoder,
    ops::Zlib,
    ops::ZstdCompress,
    ops::ZstdDecompress,
  ],
);
