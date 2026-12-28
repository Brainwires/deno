// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

pub mod tls;
pub mod tls_session;
pub mod tls_wrap;

pub trait NodeTlsSys: sys_traits::EnvVar + sys_traits::FsRead {}
impl<T: sys_traits::EnvVar + sys_traits::FsRead> NodeTlsSys for T {}

deno_core::extension!(
  deno_node_tls,
  deps = [deno_net, deno_tls, deno_node_crypto, deno_node_streams],
  parameters = [TSys: NodeTlsSys],
  ops = [
    tls::op_get_root_certificates,
    tls::op_node_get_ca_certificates<TSys>,
    tls::op_set_default_ca_certificates,
    tls::op_tls_peer_certificate,
    tls::op_tls_canonicalize_ipv4_address,
    tls::op_node_tls_start,
    tls::op_node_tls_handshake,
  ],
  objects = [tls_wrap::TLSWrap],
  state = |state| {
    // Always seed `NodeTlsState` so the shared client session cache is
    // available for TLS resumption from the very first `tls.connect()`.
    // Without this, every connection built its ClientConfig with an empty
    // per-config session cache and `isSessionReused()` always returned false.
    state.put(tls::NodeTlsState {
      custom_ca_certs: None,
      client_session_store: std::sync::Arc::new(
        deno_tls::rustls::client::ClientSessionMemoryCache::new(256),
      ),
      client_session_store_insecure: std::sync::Arc::new(
        deno_tls::rustls::client::ClientSessionMemoryCache::new(256),
      ),
      server_ticketer: None,
      cached_default_verifier: None,
      cached_insecure_verifier: None,
      cached_no_client_auth: None,
      cached_insecure_no_client_auth: None,
      session_registry: Default::default(),
      ticketers: Default::default(),
      cached_ca_verifiers: Default::default(),
    });
  },
);
