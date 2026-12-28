// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

pub mod inspector;
pub mod perf_hooks;

deno_core::extension!(
  deno_node_perf,
  ops = [
    perf_hooks::op_node_perf_milestones_ago,
    inspector::op_inspector_open,
    inspector::op_inspector_close,
    inspector::op_inspector_url,
    inspector::op_inspector_wait,
    inspector::op_inspector_connect,
    inspector::op_node_repl_inspector_connect,
    inspector::op_inspector_dispatch,
    inspector::op_inspector_disconnect,
    inspector::op_inspector_emit_protocol_event,
    inspector::op_inspector_enabled,
    inspector::op_inspector_port,
  ],
  objects = [
    perf_hooks::EldHistogram,
    perf_hooks::BaseHistogram,
  ],
  state = |state| {
    state.put(perf_hooks::NodeEnvironmentStart(std::time::Instant::now()));
  },
);
