// Copyright 2018-2026 the Deno authors. MIT license.

use std::sync::Arc;

use deno_core::Extension;
use deno_resolver::npm::DenoInNpmPackageChecker;
use deno_resolver::npm::NpmResolver;

use crate::ops;
use crate::shared::runtime;

pub fn get_extensions_in_snapshot() -> Vec<Extension> {
  // NOTE(bartlomieju): ordering is important here, keep it in sync with
  // `runtime/worker.rs`, `runtime/web_worker.rs`, `runtime/snapshot_info.rs`
  // and `runtime/snapshot.rs`!
  let fs = std::sync::Arc::new(deno_fs::RealFs);
  vec![
    deno_telemetry::deno_telemetry::init(),
    deno_webidl::deno_webidl::init(),
    deno_web::deno_web::init(
      deno_web::BlobStore::default_arc(),
      Default::default(),
      Default::default(),
      deno_web::InMemoryBroadcastChannel::default(),
    ),
    #[cfg(feature = "ext-webgpu")]
    deno_webgpu::deno_webgpu::init(),
    #[cfg(feature = "ext-image")]
    deno_image::deno_image::init(),
    #[cfg(feature = "ext-canvas")]
    deno_canvas::deno_canvas::init(),
    deno_fetch::deno_fetch::init(Default::default()),
    deno_cache::deno_cache::init(None),
    deno_websocket::deno_websocket::init(),
    deno_webstorage::deno_webstorage::init(None),
    #[cfg(feature = "ext-html-rewriter")]
    deno_html_rewriter::deno_html_rewriter::init(),
    deno_crypto::deno_crypto::init(None),
    #[cfg(feature = "ext-ffi")]
    deno_ffi::deno_ffi::init(None),
    deno_net::deno_net::init(None, None),
    deno_tls::deno_tls::init(),
    #[cfg(feature = "ext-kv")]
    deno_kv::deno_kv::init(
      Box::new(deno_kv::sqlite::SqliteDbHandler::new(None, None)),
      deno_kv::KvConfig::builder().build(),
    ),
    #[cfg(feature = "ext-cron")]
    deno_cron::deno_cron::init(Box::new(
      deno_cron::local::LocalCronHandler::new(),
    )),
    deno_napi::deno_napi::init(None),
    deno_http::deno_http::init(deno_http::Options::default()),
    deno_io::deno_io::init(Some(Default::default())),
    deno_fs::deno_fs::init(fs.clone()),
    deno_os::deno_os::init(Default::default()),
    deno_process::deno_process::init(Default::default()),
    deno_node_crypto::deno_node_crypto::init(),
    deno_node_sqlite::deno_node_sqlite::init(),
    deno_node_streams::deno_node_streams::init(),
    deno_node_vm::deno_node_vm::init(),
    deno_node_perf::deno_node_perf::init(),
    deno_node_wasi::deno_node_wasi::init(),
    deno_node_zlib::deno_node_zlib::init(),
    deno_node_net::deno_node_net::init(),
    deno_node_tls::deno_node_tls::init::<sys_traits::impls::RealSys>(),
    deno_node_http::deno_node_http::init(),
    deno_node_fs::deno_node_fs::init(),
    #[cfg(feature = "ext-sql")]
    deno_sql::deno_sql::init(),
    #[cfg(feature = "ext-pty")]
    deno_pty::deno_pty::init(),
    #[cfg(feature = "ext-midi")]
    deno_midi::deno_midi::init(),
    #[cfg(feature = "ext-webrtc")]
    deno_webrtc::deno_webrtc::init(),
    #[cfg(feature = "ext-opfs")]
    deno_opfs::deno_opfs::init(None),
    deno_node::deno_node::init::<
      DenoInNpmPackageChecker,
      NpmResolver<sys_traits::impls::RealSys>,
      sys_traits::impls::RealSys,
    >(None, fs.clone()),
    ops::runtime::deno_runtime::init("deno:runtime".parse().unwrap()),
    ops::worker_host::deno_worker_host::init(
      Arc::new(|_| unreachable!("not used in snapshot.")),
      None,
    ),
    ops::fs_events::deno_fs_events::init(),
    ops::permissions::deno_permissions::init(),
    ops::tty::deno_tty::init(),
    ops::http::deno_http_runtime::init(),
    deno_bundle_runtime::deno_bundle_runtime::init(None),
    #[cfg(feature = "ext-desktop")]
    ops::desktop::deno_desktop::init(),
    #[cfg(feature = "ext-desktop")]
    deno_desktop_system_stats::deno_desktop_system_stats::init(),
    #[cfg(feature = "ext-desktop")]
    deno_desktop_webview::deno_desktop_webview::init(),
    #[cfg(feature = "ext-desktop")]
    ops::desktop_update::deno_desktop_update::init(),
    ops::bootstrap::deno_bootstrap::init(None, false),
    runtime::init(),
    ops::web_worker::deno_web_worker::init(),
  ]
}
