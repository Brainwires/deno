// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

pub mod blocklist;
pub mod dns;
pub mod udp;

deno_core::extension!(
  deno_node_net,
  deps = [deno_io, deno_net],
  ops = [
    blocklist::op_socket_address_parse,
    blocklist::op_socket_address_get_serialization,
    blocklist::op_blocklist_new,
    blocklist::op_blocklist_add_address,
    blocklist::op_blocklist_add_range,
    blocklist::op_blocklist_add_subnet,
    blocklist::op_blocklist_check,
    dns::op_node_getaddrinfo,
    dns::op_node_getaddrinfo_flags,
    dns::op_node_getnameinfo,
    udp::op_node_udp_bind,
    udp::op_node_udp_join_multi_v4,
    udp::op_node_udp_leave_multi_v4,
    udp::op_node_udp_join_multi_v6,
    udp::op_node_udp_leave_multi_v6,
    udp::op_node_udp_set_broadcast,
    udp::op_node_udp_set_multicast_loopback,
    udp::op_node_udp_set_multicast_ttl,
    udp::op_node_udp_set_ttl,
    udp::op_node_udp_set_multicast_interface,
    udp::op_node_udp_join_source_specific,
    udp::op_node_udp_leave_source_specific,
    udp::op_node_udp_send,
    udp::op_node_udp_recv,
    udp::op_node_udp_recv_queued,
    udp::op_node_udp_fd_for_ipc,
    udp::op_node_udp_open,
  ],
);
