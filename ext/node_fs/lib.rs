// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

pub mod fs;

deno_core::extension!(
  deno_node_fs,
  deps = [deno_io, deno_fs, deno_node_streams],
  ops = [
    fs::op_node_fs_exists_sync,
    fs::op_node_fs_exists,
    fs::op_node_lchmod_sync,
    fs::op_node_lchmod,
    fs::op_node_lchown_sync,
    fs::op_node_lchown,
    fs::op_node_lutimes_sync,
    fs::op_node_lutimes,
    fs::op_node_mkdtemp_sync,
    fs::op_node_mkdtemp,
    fs::op_node_open_sync,
    fs::op_node_open,
    fs::op_node_rmdir_sync,
    fs::op_node_rmdir,
    fs::op_node_statfs_sync,
    fs::op_node_statfs,
    fs::op_node_create_pipe,
    fs::op_node_fd_set_blocking,
    fs::op_node_fs_close,
    fs::op_node_fs_read_sync,
    fs::op_node_fs_read_deferred,
    fs::op_node_fs_write_sync,
    fs::op_node_fs_write_deferred,
    fs::op_node_fs_seek_sync,
    fs::op_node_fs_seek,
    fs::op_node_fs_fstat_sync,
    fs::op_node_fs_fstat,
    fs::op_node_fs_ftruncate_sync,
    fs::op_node_fs_ftruncate,
    fs::op_node_fs_fsync_sync,
    fs::op_node_fs_fsync,
    fs::op_node_fs_fdatasync_sync,
    fs::op_node_fs_fdatasync,
    fs::op_node_fs_futimes_sync,
    fs::op_node_fs_futimes,
    fs::op_node_fs_fchmod_sync,
    fs::op_node_fs_fchmod,
    fs::op_node_fs_fchown_sync,
    fs::op_node_fs_fchown,
    fs::op_node_fs_read_file_sync,
    fs::op_node_fs_read_file,
    fs::op_node_cp_check_paths_recursive,
    fs::op_node_cp_on_file,
    fs::op_node_cp_on_link,
    fs::op_node_cp_fast,
    fs::op_node_cp_sync,
    fs::op_node_cp_validate_and_prepare,
  ],
);
