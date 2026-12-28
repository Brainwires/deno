// Copyright 2018-2026 the Deno authors. MIT license.

use std::cell::RefCell;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::rc::Rc;
#[cfg(target_family = "windows")]
use std::sync::OnceLock;

use deno_core::OpState;
use deno_core::op2;
use deno_core::unsync::spawn_blocking;
use deno_error::JsError;
use deno_net::ops::NetPermToken;
use deno_permissions::PermissionCheckError;
use deno_permissions::PermissionsContainer;
use socket2::SockAddr;

#[derive(Debug, thiserror::Error, JsError)]
pub enum DnsError {
  #[class(type)]
  #[error(transparent)]
  AddrParseError(#[from] std::net::AddrParseError),
  #[class(inherit)]
  #[error(transparent)]
  Permission(#[from] PermissionCheckError),
  #[class(type)]
  #[error("Could not resolve the hostname \"{0}\"")]
  Resolution(String),
  #[class(inherit)]
  #[error("{0}")]
  Io(
    #[from]
    #[inherit]
    std::io::Error,
  ),
  #[class(generic)]
  #[error("{0}")]
  #[property("uv_errcode" = self.code())]
  RawUvErr(i32),
  #[cfg(not(any(unix, windows)))]
  #[class(generic)]
  #[error("Unsupported platform.")]
  UnsupportedPlatform,
}

impl DnsError {
  fn code(&self) -> i32 {
    match self {
      Self::RawUvErr(code) => *code,
      _ => 0,
    }
  }
}

#[cfg(target_family = "windows")]
static WINSOCKET_INIT: OnceLock<i32> = OnceLock::new();

// `dns.ADDRCONFIG`, `dns.ALL` and `dns.V4MAPPED` are the operating system's own
// `AI_*` values in Node.js (`NODE_DEFINE_CONSTANT` in cares_wrap.cc), and libuv
// hands them to the system resolver unchanged, so they differ per OS.
#[cfg(unix)]
const AI_ADDRCONFIG: i32 = libc::AI_ADDRCONFIG;
#[cfg(unix)]
const AI_ALL: i32 = libc::AI_ALL;
#[cfg(unix)]
const AI_V4MAPPED: i32 = libc::AI_V4MAPPED;
#[cfg(windows)]
const AI_ADDRCONFIG: i32 =
  windows_sys::Win32::Networking::WinSock::AI_ADDRCONFIG as i32;
#[cfg(windows)]
const AI_ALL: i32 = windows_sys::Win32::Networking::WinSock::AI_ALL as i32;
#[cfg(windows)]
const AI_V4MAPPED: i32 =
  windows_sys::Win32::Networking::WinSock::AI_V4MAPPED as i32;
#[cfg(not(any(unix, windows)))]
const AI_ADDRCONFIG: i32 = 0;
#[cfg(not(any(unix, windows)))]
const AI_ALL: i32 = 0;
#[cfg(not(any(unix, windows)))]
const AI_V4MAPPED: i32 = 0;

/// Returns `[AI_ADDRCONFIG, AI_ALL, AI_V4MAPPED]` for `node:dns`' constants.
#[op2]
#[serde]
pub fn op_node_getaddrinfo_flags() -> Vec<i32> {
  vec![AI_ADDRCONFIG, AI_ALL, AI_V4MAPPED]
}

// `async(deferred)`: getaddrinfo and getnameinfo run on libuv's thread pool,
// whose results are delivered in the poll phase, never in the microtask
// checkpoint of the call (a denied host, or a thread that finished first).
#[op2(async(deferred), stack_trace)]
#[cppgc]
pub async fn op_node_getaddrinfo(
  state: Rc<RefCell<OpState>>,
  #[string] hostname: String,
  port: Option<u16>,
  #[smi] family: i32,
  #[smi] hints: i32,
) -> Result<NetPermToken, DnsError> {
  {
    let mut state_ = state.borrow_mut();
    let permissions = state_.borrow_mut::<PermissionsContainer>();
    permissions
      .check_net_connect(&(hostname.as_str(), port), "node:dns.lookup()")?;
  }

  let hostname_clone = hostname.clone();
  let resolved_ips = spawn_blocking(move || {
    // denext: under a kernel sandbox with a broker, the broker resolves
    // (only the names the grant holds); this process has no resolver socket.
    match deno_net_route::resolve(&hostname_clone) {
      Some(addrs) => routed_addrinfo(addrs?, &hostname_clone, family),
      None => getaddrinfo_inner(&hostname_clone, family, hints),
    }
  })
  .await
  .map_err(|e| DnsError::Io(e.into()))??;

  Ok(NetPermToken {
    hostname,
    port,
    resolved_ips,
  })
}

/// denext: the broker's answer in the shape `getaddrinfo` gives one: the
/// addresses of the family asked for, as text.
fn routed_addrinfo(
  addrs: Vec<std::net::IpAddr>,
  hostname: &str,
  family: i32,
) -> Result<Vec<String>, DnsError> {
  let addrs: Vec<String> = addrs
    .into_iter()
    .filter(|addr| match family {
      4 => addr.is_ipv4(),
      6 => addr.is_ipv6(),
      _ => true,
    })
    .map(|addr| addr.to_string())
    .collect();
  if addrs.is_empty() {
    return Err(DnsError::Resolution(hostname.to_string()));
  }
  Ok(addrs)
}

fn getaddrinfo_inner(
  hostname: &str,
  family: i32,
  hints: i32,
) -> Result<Vec<String>, DnsError> {
  // `dns.lookup()` validates its hints, the internal binding does not: only
  // these three ever reach the resolver.
  let ai_flags = hints & (AI_ADDRCONFIG | AI_ALL | AI_V4MAPPED);

  #[cfg(unix)]
  {
    let c_hostname = std::ffi::CString::new(hostname)
      .map_err(|_| DnsError::Resolution(hostname.to_string()))?;

    let ai_family = match family {
      4 => libc::AF_INET,
      6 => libc::AF_INET6,
      _ => libc::AF_UNSPEC,
    };

    let hints = libc::addrinfo {
      ai_flags,
      ai_family,
      ai_socktype: libc::SOCK_STREAM,
      ai_protocol: 0,
      ai_addrlen: 0,
      ai_addr: std::ptr::null_mut(),
      ai_canonname: std::ptr::null_mut(),
      ai_next: std::ptr::null_mut(),
    };

    let mut result: *mut libc::addrinfo = std::ptr::null_mut();

    // SAFETY: Calling getaddrinfo with valid pointers
    let code = unsafe {
      libc::getaddrinfo(
        c_hostname.as_ptr(),
        std::ptr::null(),
        &hints,
        &mut result,
      )
    };

    if code != 0 {
      return Err(assert_success_err(code));
    }

    let mut ips = Vec::new();
    let mut addr = result;
    while !addr.is_null() {
      // SAFETY: addr is not null and was returned by getaddrinfo
      let info = unsafe { &*addr };
      if !info.ai_addr.is_null() {
        // SAFETY: ai_addr is not null
        let sockaddr = unsafe {
          SockAddr::try_init(|storage, len| {
            std::ptr::copy_nonoverlapping(
              info.ai_addr as *const u8,
              storage as *mut u8,
              info.ai_addrlen as usize,
            );
            *len = info.ai_addrlen;
            Ok(())
          })
        };
        if let Ok((_, sa)) = sockaddr
          && let Some(ip) = sa.as_socket()
        {
          ips.push(ip.ip().to_string());
        }
      }
      // SAFETY: following the linked list
      addr = unsafe { (*addr).ai_next };
    }

    if !result.is_null() {
      // SAFETY: freeing the result from getaddrinfo
      unsafe { libc::freeaddrinfo(result) };
    }

    Ok(ips)
  }
  #[cfg(windows)]
  {
    use windows_sys::Win32::Networking::WinSock;

    // SAFETY: Win32 call
    let wsa_startup_code = *WINSOCKET_INIT.get_or_init(|| unsafe {
      let mut wsa_data: WinSock::WSADATA = std::mem::zeroed();
      // MAKEWORD(2, 2)
      WinSock::WSAStartup(0x0202, &mut wsa_data)
    });
    if wsa_startup_code != 0 {
      return Err(assert_success_err(wsa_startup_code));
    }

    let c_hostname = std::ffi::CString::new(hostname)
      .map_err(|_| DnsError::Resolution(hostname.to_string()))?;

    let ai_family = match family {
      4 => WinSock::AF_INET as i32,
      6 => WinSock::AF_INET6 as i32,
      _ => WinSock::AF_UNSPEC as i32,
    };

    let hints = WinSock::ADDRINFOA {
      ai_flags,
      ai_family,
      ai_socktype: WinSock::SOCK_STREAM as _,
      ai_protocol: 0,
      ai_addrlen: 0,
      ai_addr: std::ptr::null_mut(),
      ai_canonname: std::ptr::null_mut(),
      ai_next: std::ptr::null_mut(),
    };

    let mut result: *mut WinSock::ADDRINFOA = std::ptr::null_mut();

    // SAFETY: Calling getaddrinfo with valid pointers
    let code = unsafe {
      WinSock::getaddrinfo(
        c_hostname.as_ptr() as _,
        std::ptr::null(),
        &hints,
        &mut result,
      )
    };

    if code != 0 {
      return Err(assert_success_err(code));
    }

    let mut ips = Vec::new();
    let mut addr = result;
    while !addr.is_null() {
      // SAFETY: addr is not null and was returned by getaddrinfo
      let info = unsafe { &*addr };
      if !info.ai_addr.is_null() {
        #[allow(
          clippy::unnecessary_cast,
          reason = "ai_addrlen is usize on Windows but u32 on Unix"
        )]
        let addrlen = info.ai_addrlen as usize;
        // SAFETY: ai_addr/ai_addrlen are valid from getaddrinfo,
        // and SockAddr::try_init requires unsafe
        let sa_result = unsafe {
          SockAddr::try_init(|storage, len| {
            std::ptr::copy_nonoverlapping(
              info.ai_addr as *const u8,
              storage as *mut u8,
              addrlen,
            );
            *len = info.ai_addrlen as _;
            Ok(())
          })
        };
        if let Ok((_, sa)) = sa_result
          && let Some(ip) = sa.as_socket()
        {
          ips.push(ip.ip().to_string());
        }
      }
      // SAFETY: following the linked list
      addr = unsafe { (*addr).ai_next };
    }

    if !result.is_null() {
      // SAFETY: freeing the result from getaddrinfo
      unsafe { WinSock::freeaddrinfo(result) };
    }

    Ok(ips)
  }
  #[cfg(not(any(unix, windows)))]
  {
    Err(DnsError::UnsupportedPlatform)
  }
}

#[op2(async(deferred), fast, stack_trace)]
pub async fn op_node_getnameinfo(
  state: Rc<RefCell<OpState>>,
  #[string] ip: String,
  #[smi] port: u16,
) -> Result<(String, String), DnsError> {
  {
    let mut state_ = state.borrow_mut();
    let permissions = state_.borrow_mut::<PermissionsContainer>();
    permissions.check_net_connect(
      &(ip.as_str(), Some(port)),
      "node:dns.lookupService()",
    )?;
  }

  let ip_addr: IpAddr = ip.parse()?;
  let socket_addr = SocketAddr::new(ip_addr, port);

  match spawn_blocking(move || getnameinfo(socket_addr)).await {
    Ok(result) => result,
    Err(err) => Err(DnsError::Io(err.into())),
  }
}

fn getnameinfo(socket_addr: SocketAddr) -> Result<(String, String), DnsError> {
  let sock: SockAddr = socket_addr.into();
  let c_sockaddr = sock.as_ptr();
  let c_sockaddr_len = sock.len();
  #[cfg(unix)]
  {
    const NI_MAXSERV: u32 = 32;

    let mut c_host = [0_u8; libc::NI_MAXHOST as usize];
    let mut c_service = [0_u8; NI_MAXSERV as usize];

    // SAFETY: Calling getnameinfo
    let code = unsafe {
      libc::getnameinfo(
        c_sockaddr,
        c_sockaddr_len,
        c_host.as_mut_ptr() as _,
        c_host.len() as _,
        c_service.as_mut_ptr() as _,
        c_service.len() as _,
        libc::NI_NAMEREQD as _,
      )
    };
    assert_success(code)?;

    // SAFETY: c_host is initialized by getnameinfo on success.
    let host_cstr = unsafe { std::ffi::CStr::from_ptr(c_host.as_ptr() as _) };
    // SAFETY: c_service is initialized by getnameinfo on success.
    let service_cstr =
      unsafe { std::ffi::CStr::from_ptr(c_service.as_ptr() as _) };

    Ok((
      host_cstr.to_string_lossy().into_owned(),
      service_cstr.to_string_lossy().into_owned(),
    ))
  }
  #[cfg(windows)]
  {
    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::Networking::WinSock;

    // SAFETY: Win32 call
    let wsa_startup_code = *WINSOCKET_INIT.get_or_init(|| unsafe {
      let mut wsa_data: WinSock::WSADATA = std::mem::zeroed();
      // MAKEWORD(2, 2)
      WinSock::WSAStartup(0x0202, &mut wsa_data)
    });
    assert_success(wsa_startup_code)?;

    let mut c_host = [0_u16; WinSock::NI_MAXHOST as usize];
    let mut c_service = [0_u16; WinSock::NI_MAXSERV as usize];

    // SAFETY: Calling getnameinfo
    let code = unsafe {
      WinSock::GetNameInfoW(
        c_sockaddr as _,
        c_sockaddr_len,
        c_host.as_mut_ptr() as _,
        c_host.len() as _,
        c_service.as_mut_ptr() as _,
        c_service.len() as _,
        WinSock::NI_NAMEREQD as _,
      )
    };
    assert_success(code)?;

    let host_str_len = c_host.iter().take_while(|&&c| c != 0).count();
    let host_str = std::ffi::OsString::from_wide(&c_host[..host_str_len])
      .to_string_lossy()
      .into_owned();

    let service_str_len = c_service.iter().take_while(|&&c| c != 0).count();
    let service_str =
      std::ffi::OsString::from_wide(&c_service[..service_str_len])
        .to_string_lossy()
        .into_owned();

    Ok((host_str, service_str))
  }
  #[cfg(not(any(unix, windows)))]
  {
    Err(DnsError::UnsupportedPlatform)
  }
}

#[cfg(any(unix, windows))]
fn assert_success_err(code: i32) -> DnsError {
  #[cfg(windows)]
  use windows_sys::Win32::Networking::WinSock;

  // https://github.com/nodejs/node/blob/591ba692bfe30408e6a67397e7d18bfa1b9c3561/deps/uv/include/uv/errno.h#L35-L48
  #[cfg(all(target_os = "linux", target_env = "gnu"))]
  const UV_EAI_ADDRFAMILY: i32 = -3000;
  const UV_EAI_AGAIN: i32 = -3001;
  const UV_EAI_BADFLAGS: i32 = -3002;
  const UV_EAI_FAIL: i32 = -3004;
  const UV_EAI_FAMILY: i32 = -3005;
  const UV_EAI_MEMORY: i32 = -3006;
  const UV_EAI_NONAME: i32 = -3008;
  #[cfg(unix)]
  const UV_EAI_OVERFLOW: i32 = -3009;
  #[cfg(windows)]
  const UV_EAI_SERVICE: i32 = -3010;
  #[cfg(windows)]
  const UV_EAI_SOCKTYPE: i32 = -3011;

  debug_assert!(code != 0, "assert_success_err called with success code");

  // glibc's `EAI_ADDRFAMILY`, which the libc crate does not export: a numeric
  // host of another family, with no `AI_V4MAPPED`. libuv reports it as itself.
  #[cfg(all(target_os = "linux", target_env = "gnu"))]
  const EAI_ADDRFAMILY: i32 = -9;

  #[cfg(unix)]
  let err = match code {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    EAI_ADDRFAMILY => DnsError::RawUvErr(UV_EAI_ADDRFAMILY),
    libc::EAI_AGAIN => DnsError::RawUvErr(UV_EAI_AGAIN),
    libc::EAI_BADFLAGS => DnsError::RawUvErr(UV_EAI_BADFLAGS),
    libc::EAI_FAIL => DnsError::RawUvErr(UV_EAI_FAIL),
    libc::EAI_FAMILY => DnsError::RawUvErr(UV_EAI_FAMILY),
    libc::EAI_MEMORY => DnsError::RawUvErr(UV_EAI_MEMORY),
    libc::EAI_NONAME => DnsError::RawUvErr(UV_EAI_NONAME),
    libc::EAI_OVERFLOW => DnsError::RawUvErr(UV_EAI_OVERFLOW),
    libc::EAI_SYSTEM => DnsError::Io(std::io::Error::last_os_error()),
    _ => DnsError::Io(std::io::Error::from_raw_os_error(code)),
  };

  #[cfg(windows)]
  let err = match code {
    WinSock::WSATRY_AGAIN => DnsError::RawUvErr(UV_EAI_AGAIN),
    WinSock::WSAEINVAL => DnsError::RawUvErr(UV_EAI_BADFLAGS),
    WinSock::WSANO_RECOVERY => DnsError::RawUvErr(UV_EAI_FAIL),
    WinSock::WSAEAFNOSUPPORT => DnsError::RawUvErr(UV_EAI_FAMILY),
    WinSock::WSA_NOT_ENOUGH_MEMORY => DnsError::RawUvErr(UV_EAI_MEMORY),
    WinSock::WSAHOST_NOT_FOUND => DnsError::RawUvErr(UV_EAI_NONAME),
    WinSock::WSATYPE_NOT_FOUND => DnsError::RawUvErr(UV_EAI_SERVICE),
    WinSock::WSAESOCKTNOSUPPORT => DnsError::RawUvErr(UV_EAI_SOCKTYPE),
    _ => DnsError::Io(std::io::Error::from_raw_os_error(code)),
  };

  err
}

#[cfg(any(unix, windows))]
fn assert_success(code: i32) -> Result<(), DnsError> {
  if code == 0 {
    return Ok(());
  }
  Err(assert_success_err(code))
}
