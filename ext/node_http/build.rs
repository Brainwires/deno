// Copyright 2026 the Denext authors. MIT license.

use std::path::PathBuf;

fn main() {
  // Compile llhttp (Node.js HTTP/1.1 parser)
  let llhttp_dir = PathBuf::from("llhttp/c");
  cc::Build::new()
    .files([
      llhttp_dir.join("llhttp.c"),
      llhttp_dir.join("http.c"),
      llhttp_dir.join("api.c"),
    ])
    .include(&llhttp_dir)
    .std("c99")
    .warnings(false)
    .compile("llhttp");
}
