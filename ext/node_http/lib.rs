// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

pub mod http;
pub mod http2;
pub mod llhttp;

deno_core::extension!(
  deno_node_http,
  deps = [deno_net, deno_node_streams],
  ops = [
    http::op_node_http_check_proxy_net,
    http2::op_http2_callbacks,
    // Keep the HTTP/2 error-string op wired so `internal/test/binding`
    // can mirror Node's `internalBinding('http2').nghttp2ErrorString()`
    // in node_compat tests; the JS side also exposes `respond` /
    // `pushPromise` shims on `Http2Stream` so tests can monkey-patch the
    // prototype to inject NGHTTP2 error codes.
    http2::op_http2_error_string,
    http2::op_http2_http_state,
  ],
  objects = [
    llhttp::binding::HTTPParser,
    http2::Http2Session,
    http2::Http2Stream,
  ],
);
