// Copyright 2026 the Denext authors. MIT license.

//! The engine's sockets and name lookups ([`NetIo`]), routed through the
//! kernel sandbox's broker when this process's sockets are routed
//! (`deno_net_route`), else the operating system's own
//! ([`PlainNetIo`]). These are the routed paths the extension took inline
//! before the engine moved to `rtci-host`.
//!
//! The engine asks its gate ([`crate::gate::PermissionsGate`]) first; each
//! call that creates a socket or resolves a name carries the
//! [`GateToken`] of that allow.

use std::io;
use std::net::IpAddr;
use std::net::Ipv4Addr;
use std::net::SocketAddr;

use rtci_host::GateToken;
use rtci_host::LocalBoxFuture;
use rtci_host::NetIo;
use rtci_host::PlainNetIo;
use rtci_host::UdpOpts;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::net::UdpSocket;

/// The mDNS port (RFC 6762).
const MDNS_PORT: u16 = 5353;

/// [`NetIo`] through the kernel sandbox's broker when there is one.
#[derive(Clone, Copy, Debug, Default)]
pub struct RoutedNetIo;

impl NetIo for RoutedNetIo {
  fn bind_udp(
    &self,
    token: &GateToken,
    addr: SocketAddr,
    opts: UdpOpts,
  ) -> io::Result<UdpSocket> {
    // denext: under a kernel sandbox with a broker the socket is the
    // broker's to make, when the grant lets it hand one out (an ICE socket
    // sends to every candidate, so a host-scoped grant has none).
    if let Some(socket) = deno_net_route::open_udp(&deno_net_route::UdpOpen {
      bind: addr,
      connect: None,
      host: None,
      reuse_address: false,
      reuse_port: false,
      ipv6_only: opts.ipv6_only.then_some(true),
    }) {
      return UdpSocket::from_std(socket?);
    }
    PlainNetIo.bind_udp(token, addr, opts)
  }

  fn bind_mdns(
    &self,
    token: &GateToken,
    hosts: &[IpAddr],
  ) -> io::Result<UdpSocket> {
    // denext: under a kernel sandbox with a broker the socket is the
    // broker's to make (bound already), when the grant lets it hand one out.
    let routed = deno_net_route::open_udp(&deno_net_route::UdpOpen {
      bind: SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), MDNS_PORT),
      connect: None,
      host: None,
      reuse_address: true,
      reuse_port: true,
      ipv6_only: None,
    });
    match routed {
      Some(socket) => {
        rtci_host::mdns_socket(socket2::Socket::from(socket?), true, hosts)
      }
      None => PlainNetIo.bind_mdns(token, hosts),
    }
  }

  fn bind_tcp(
    &self,
    token: &GateToken,
    addr: SocketAddr,
  ) -> io::Result<TcpListener> {
    // denext: under a kernel sandbox the listener is one bound before the
    // process confined itself, or the broker's to bind
    if let Some(listener) =
      deno_net_route::tcp_listener(&deno_net_route::TcpBind {
        addr,
        host: None,
        reuse_port: false,
        backlog: 128,
        ipv6_only: addr.is_ipv6().then_some(true),
      })
    {
      return TcpListener::from_std(listener?);
    }
    PlainNetIo.bind_tcp(token, addr)
  }

  fn connect_tcp<'a>(
    &'a self,
    token: &'a GateToken,
    bind: Option<IpAddr>,
    to: SocketAddr,
    host: Option<&'a str>,
  ) -> LocalBoxFuture<'a, io::Result<TcpStream>> {
    // denext: from the kernel sandbox's broker when this process's sockets
    // are routed (an ICE-TCP dial, with no host; a TURN server over TCP or
    // TLS, with the name it was resolved from)
    if deno_net_route::route().is_none() {
      return PlainNetIo.connect_tcp(token, bind, to, host);
    }
    let request = deno_net_route::TcpConnect {
      addr: to,
      host: host.map(str::to_string),
      local: bind
        .filter(|ip| ip.is_ipv4() == to.is_ipv4())
        .map(|ip| SocketAddr::new(ip, 0)),
    };
    Box::pin(async move {
      let stream = tokio::task::spawn_blocking(move || {
        deno_net_route::connect_tcp(&request)
      })
      .await
      .map_err(io::Error::other)?
      .ok_or_else(|| {
        io::Error::other("the kernel sandbox's network route is gone")
      })??;
      TcpStream::from_std(stream)
    })
  }

  fn resolve<'a>(
    &'a self,
    _token: &'a GateToken,
    host: &'a str,
    port: u16,
  ) -> LocalBoxFuture<'a, io::Result<Vec<SocketAddr>>> {
    // denext: resolved by the kernel sandbox's broker when this process's
    // sockets are routed
    Box::pin(async move {
      Ok(
        deno_net::resolve_addr::resolve_addr(host, port)
          .await?
          .collect(),
      )
    })
  }

  fn route_probe(&self, peer: IpAddr) -> Option<IpAddr> {
    // A connected UDP probe sends nothing, and was never routed.
    PlainNetIo.route_probe(peer)
  }
}

#[cfg(test)]
mod tests {
  use std::net::Ipv4Addr;

  use super::*;

  // No kernel sandbox in a unit test: every call takes the plain path. The
  // tokens the engine mints can't be made here, so this checks only what
  // needs none (the routed calls are exercised through the engine by the
  // unit tests in tests/unit/webrtc_*.ts and the kernel sandbox's tests).
  #[test]
  fn route_probe_finds_loopback() {
    assert!(deno_net_route::route().is_none());
    let local = RoutedNetIo.route_probe(Ipv4Addr::LOCALHOST.into());
    assert_eq!(local, Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
  }
}
