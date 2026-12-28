// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

pub mod fd_adopt;
pub mod handle_wrap;
pub mod pipe_wrap;
pub mod stream_wrap;
pub mod stream_wrap_state;
pub mod tcp_wrap;
pub mod tty_wrap;

deno_core::extension!(
  deno_node_streams,
  deps = [deno_io],
  ops = [
    handle_wrap::op_node_new_async_id,
    stream_wrap::op_stream_base_register_state,
    tty_wrap::op_tty_check_fd_permission,
  ],
  objects = [
    handle_wrap::AsyncWrap,
    handle_wrap::HandleWrap,
    stream_wrap::LibUvStreamWrap,
    tty_wrap::TTY,
    tcp_wrap::TCPWrap,
    pipe_wrap::PipeWrap,
  ],
);
