// Copyright 2018-2026 the Deno authors. MIT license.

pub use deno_cache;
#[cfg(feature = "ext-canvas")]
pub use deno_canvas;
pub use deno_core;
#[cfg(feature = "ext-cron")]
pub use deno_cron;
pub use deno_crypto;
pub use deno_fetch;
#[cfg(feature = "ext-ffi")]
pub use deno_ffi;
pub use deno_fs;
pub use deno_http;
#[cfg(feature = "ext-image")]
pub use deno_image;
pub use deno_inspector_server;
pub use deno_io;
#[cfg(feature = "ext-kv")]
pub use deno_kv;
#[cfg(feature = "ext-midi")]
pub use deno_midi;
pub use deno_napi;
pub use deno_net;
pub use deno_node;
#[cfg(feature = "ext-opfs")]
pub use deno_opfs;
pub use deno_os;
pub use deno_permissions;
pub use deno_process;
#[cfg(feature = "ext-pty")]
pub use deno_pty;
#[cfg(feature = "ext-sql")]
pub use deno_sql;
pub use deno_telemetry;
pub use deno_terminal::colors;
pub use deno_tls;
pub use deno_web;
#[cfg(feature = "ext-webgpu")]
pub use deno_webgpu;
pub use deno_webidl;
#[cfg(feature = "ext-webrtc")]
pub use deno_webrtc;
#[cfg(not(feature = "ext-webrtc"))]
pub mod deno_webrtc {
  pub fn is_engine_log_target(_target: &str) -> bool {
    false
  }
  pub fn engine_log_level() -> log::LevelFilter {
    log::LevelFilter::Off
  }
}
pub use deno_websocket;
pub use deno_webstorage;

pub mod code_cache;
pub mod coverage;
pub mod cpu_profiler;
pub use cpu_profiler::CpuProfiler;
pub use cpu_profiler::CpuProfilerConfig;
pub use cpu_profiler::HeapProfiler;
pub use cpu_profiler::HeapProfilerConfig;
pub use cpu_profiler::cpu_prof_filename;
pub use deno_crash_report as crash_report;
pub mod fmt_errors;
pub mod idle_trim;
pub mod js;
pub mod ops;
pub mod permissions;
#[cfg(feature = "snapshot")]
pub mod snapshot;
pub mod snapshot_info;
pub mod tokio_util;
#[cfg(feature = "transpile")]
pub mod transpile;
pub mod web_worker;
pub mod worker;

mod worker_bootstrap;
pub use worker::UnconfiguredRuntime;
pub use worker::UnconfiguredRuntimeOptions;
pub use worker_bootstrap::BootstrapOptions;
pub use worker_bootstrap::WorkerExecutionMode;
pub use worker_bootstrap::WorkerLogLevel;

pub mod shared;
pub use deno_features::FeatureChecker;
pub use deno_features::UNSTABLE_ENV_VAR_NAMES;
pub use deno_features::UNSTABLE_FEATURES;
pub use deno_features::UnstableFeatureKind;
pub use deno_os::exit;
pub use shared::runtime;
