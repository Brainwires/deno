// Copyright 2018-2026 the Deno authors. MIT license.

fn main() {
  // Skip building from docs.rs.
  if std::env::var_os("DOCS_RS").is_some() {
    return;
  }

  deno_link_flags::print_napi_linker_flags("denort");
  #[cfg(feature = "full-extensions")]
  deno_link_flags::print_webgpu_linker_flags("denort");
}
