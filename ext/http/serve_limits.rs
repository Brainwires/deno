// Copyright 2026 the Denext authors. MIT license.

//! The limits a `Deno.serve` server puts on its connections: how long a client
//! may take to send a request head, how long an idle keep-alive connection
//! stays open, how large a request head and body may be, and the HTTP/2
//! settings that bound one connection's streams and resets.

use std::time::Duration;

/// How long a client may take to send a request head (request line and
/// headers): from accepting the connection (the TLS handshake included) for
/// the first request, and from its first byte for a later one. Node's
/// `server.headersTimeout` default.
pub const DEFAULT_HEADERS_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a connection with no request in flight stays open. Longer than
/// the 60 second idle timeout common load balancers keep, so a proxy in front
/// never sends a request on a connection the server is closing (nginx's
/// `keepalive_timeout` default).
pub const DEFAULT_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(75);

/// The largest HTTP/1 request head, in bytes: the limit the server had before
/// it could be changed.
pub const DEFAULT_MAX_HEADER_SIZE: usize = deno_http_h1::MAX_HEAD_BYTES;

/// HTTP/2 `SETTINGS_MAX_CONCURRENT_STREAMS`: hyper's default.
pub const DEFAULT_HTTP2_MAX_CONCURRENT_STREAMS: u32 = 200;

/// HTTP/2 `SETTINGS_MAX_HEADER_LIST_SIZE`, which also bounds a header block
/// sent as CONTINUATION frames: hyper's default.
pub const DEFAULT_HTTP2_MAX_HEADER_LIST_SIZE: u32 = 16 * 1024;

/// Streams a client may open and reset before the server accepts them (the
/// HTTP/2 rapid reset attack, CVE-2023-44487): h2's default.
pub const DEFAULT_HTTP2_MAX_PENDING_ACCEPT_RESET_STREAMS: usize = 20;

/// Streams the server may reset for protocol errors before it closes the
/// connection (CVE-2024-27316 and its kind): hyper's default.
pub const DEFAULT_HTTP2_MAX_LOCAL_ERROR_RESET_STREAMS: usize = 1024;

/// The limits of one server. `None` means no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServeLimits {
  pub headers_timeout: Option<Duration>,
  pub keep_alive_timeout: Option<Duration>,
  pub max_header_size: Option<usize>,
  pub max_request_body_size: Option<u64>,
  pub http2_max_concurrent_streams: Option<u32>,
  pub http2_max_header_list_size: Option<u32>,
  pub http2_max_pending_accept_reset_streams: Option<usize>,
  pub http2_max_local_error_reset_streams: Option<usize>,
}

impl Default for ServeLimits {
  fn default() -> Self {
    Self {
      headers_timeout: Some(DEFAULT_HEADERS_TIMEOUT),
      keep_alive_timeout: Some(DEFAULT_KEEP_ALIVE_TIMEOUT),
      max_header_size: Some(DEFAULT_MAX_HEADER_SIZE),
      max_request_body_size: None,
      http2_max_concurrent_streams: Some(DEFAULT_HTTP2_MAX_CONCURRENT_STREAMS),
      http2_max_header_list_size: Some(DEFAULT_HTTP2_MAX_HEADER_LIST_SIZE),
      http2_max_pending_accept_reset_streams: Some(
        DEFAULT_HTTP2_MAX_PENDING_ACCEPT_RESET_STREAMS,
      ),
      http2_max_local_error_reset_streams: Some(
        DEFAULT_HTTP2_MAX_LOCAL_ERROR_RESET_STREAMS,
      ),
    }
  }
}

/// The slots of the `Float64Array` `Deno.serve` passes to `op_http_serve`.
/// Each holds `NaN` for the default, `0` for no limit, or the value
/// (milliseconds for a timeout, bytes or a count otherwise).
pub(crate) mod slot {
  pub const HEADERS_TIMEOUT: usize = 0;
  pub const KEEP_ALIVE_TIMEOUT: usize = 1;
  pub const MAX_HEADER_SIZE: usize = 2;
  pub const MAX_REQUEST_BODY_SIZE: usize = 3;
  pub const HTTP2_MAX_CONCURRENT_STREAMS: usize = 4;
  pub const HTTP2_MAX_HEADER_LIST_SIZE: usize = 5;
  pub const HTTP2_MAX_PENDING_ACCEPT_RESET_STREAMS: usize = 6;
  pub const HTTP2_MAX_LOCAL_ERROR_RESET_STREAMS: usize = 7;
}

enum Slot {
  Default,
  Unlimited,
  Value(f64),
}

fn read_slot(values: &[f64], index: usize) -> Slot {
  match values.get(index) {
    None => Slot::Default,
    Some(value) if value.is_nan() => Slot::Default,
    // JS validated the value: a non-negative number. `Infinity` is no limit.
    Some(value) if *value <= 0.0 || value.is_infinite() => Slot::Unlimited,
    Some(value) => Slot::Value(*value),
  }
}

fn merge<T>(
  slot: Slot,
  default: Option<T>,
  convert: impl Fn(f64) -> T,
) -> Option<T> {
  match slot {
    Slot::Default => default,
    Slot::Unlimited => None,
    Slot::Value(value) => Some(convert(value)),
  }
}

fn to_duration(ms: f64) -> Duration {
  Duration::from_secs_f64(ms.min(u32::MAX as f64) / 1000.0)
}

fn to_u32(value: f64) -> u32 {
  value.min(u32::MAX as f64) as u32
}

fn to_usize(value: f64) -> usize {
  value.min(usize::MAX as f64) as usize
}

impl ServeLimits {
  /// Builds the limits from the slots `Deno.serve` passes (see [`slot`]),
  /// taking `defaults` for a slot left at its default. An empty slice gives
  /// `defaults`.
  pub(crate) fn from_slots(defaults: Self, values: &[f64]) -> Self {
    let max_header_size = read_slot(values, slot::MAX_HEADER_SIZE);
    // An HTTP/2 header list follows `maxHeaderSize` unless it has its own.
    let http2_header_list =
      match read_slot(values, slot::HTTP2_MAX_HEADER_LIST_SIZE) {
        Slot::Default => read_slot(values, slot::MAX_HEADER_SIZE),
        own => own,
      };
    Self {
      headers_timeout: merge(
        read_slot(values, slot::HEADERS_TIMEOUT),
        defaults.headers_timeout,
        to_duration,
      ),
      keep_alive_timeout: merge(
        read_slot(values, slot::KEEP_ALIVE_TIMEOUT),
        defaults.keep_alive_timeout,
        to_duration,
      ),
      max_header_size: merge(
        max_header_size,
        defaults.max_header_size,
        to_usize,
      ),
      max_request_body_size: merge(
        read_slot(values, slot::MAX_REQUEST_BODY_SIZE),
        defaults.max_request_body_size,
        |value| value.min(u64::MAX as f64) as u64,
      ),
      http2_max_concurrent_streams: merge(
        read_slot(values, slot::HTTP2_MAX_CONCURRENT_STREAMS),
        defaults.http2_max_concurrent_streams,
        to_u32,
      ),
      http2_max_header_list_size: merge(
        http2_header_list,
        defaults.http2_max_header_list_size,
        to_u32,
      ),
      http2_max_pending_accept_reset_streams: merge(
        read_slot(values, slot::HTTP2_MAX_PENDING_ACCEPT_RESET_STREAMS),
        defaults.http2_max_pending_accept_reset_streams,
        to_usize,
      ),
      http2_max_local_error_reset_streams: merge(
        read_slot(values, slot::HTTP2_MAX_LOCAL_ERROR_RESET_STREAMS),
        defaults.http2_max_local_error_reset_streams,
        to_usize,
      ),
    }
  }

  /// Applies the HTTP/2 limits to a hyper connection builder.
  pub(crate) fn apply_http2<E>(
    &self,
    builder: &mut hyper::server::conn::http2::Builder<E>,
  ) {
    builder.max_concurrent_streams(self.http2_max_concurrent_streams);
    builder.max_header_list_size(
      self.http2_max_header_list_size.unwrap_or(u32::MAX),
    );
    builder.max_pending_accept_reset_streams(Some(
      self
        .http2_max_pending_accept_reset_streams
        .unwrap_or(usize::MAX),
    ));
    builder
      .max_local_error_reset_streams(self.http2_max_local_error_reset_streams);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn slots(values: &[(usize, f64)]) -> Vec<f64> {
    let mut out = vec![f64::NAN; 8];
    for (index, value) in values {
      out[*index] = *value;
    }
    out
  }

  #[test]
  fn empty_slots_are_the_defaults() {
    assert_eq!(
      ServeLimits::from_slots(ServeLimits::default(), &[]),
      ServeLimits::default()
    );
    assert_eq!(
      ServeLimits::from_slots(ServeLimits::default(), &slots(&[])),
      ServeLimits::default()
    );
  }

  #[test]
  fn defaults() {
    let limits = ServeLimits::default();
    assert_eq!(limits.headers_timeout, Some(Duration::from_secs(60)));
    assert_eq!(limits.keep_alive_timeout, Some(Duration::from_secs(75)));
    assert_eq!(limits.max_header_size, Some(64 * 1024));
    assert_eq!(limits.max_request_body_size, None);
    assert_eq!(limits.http2_max_concurrent_streams, Some(200));
    assert_eq!(limits.http2_max_header_list_size, Some(16 * 1024));
    assert_eq!(limits.http2_max_pending_accept_reset_streams, Some(20));
    assert_eq!(limits.http2_max_local_error_reset_streams, Some(1024));
  }

  #[test]
  fn zero_and_infinity_remove_a_limit() {
    for unlimited in [0.0, f64::INFINITY] {
      let limits =
        ServeLimits::from_slots(ServeLimits::default(), &[unlimited; 8]);
      assert_eq!(limits.headers_timeout, None);
      assert_eq!(limits.keep_alive_timeout, None);
      assert_eq!(limits.max_header_size, None);
      assert_eq!(limits.max_request_body_size, None);
      assert_eq!(limits.http2_max_concurrent_streams, None);
      assert_eq!(limits.http2_max_header_list_size, None);
      assert_eq!(limits.http2_max_pending_accept_reset_streams, None);
      assert_eq!(limits.http2_max_local_error_reset_streams, None);
    }
  }

  #[test]
  fn values_are_converted() {
    let limits = ServeLimits::from_slots(
      ServeLimits::default(),
      &slots(&[
        (slot::HEADERS_TIMEOUT, 1500.0),
        (slot::KEEP_ALIVE_TIMEOUT, 250.0),
        (slot::MAX_HEADER_SIZE, 8192.0),
        (slot::MAX_REQUEST_BODY_SIZE, 1e10),
        (slot::HTTP2_MAX_CONCURRENT_STREAMS, 10.0),
        (slot::HTTP2_MAX_HEADER_LIST_SIZE, 4096.0),
        (slot::HTTP2_MAX_PENDING_ACCEPT_RESET_STREAMS, 5.0),
        (slot::HTTP2_MAX_LOCAL_ERROR_RESET_STREAMS, 50.0),
      ]),
    );
    assert_eq!(limits.headers_timeout, Some(Duration::from_millis(1500)));
    assert_eq!(limits.keep_alive_timeout, Some(Duration::from_millis(250)));
    assert_eq!(limits.max_header_size, Some(8192));
    assert_eq!(limits.max_request_body_size, Some(10_000_000_000));
    assert_eq!(limits.http2_max_concurrent_streams, Some(10));
    assert_eq!(limits.http2_max_header_list_size, Some(4096));
    assert_eq!(limits.http2_max_pending_accept_reset_streams, Some(5));
    assert_eq!(limits.http2_max_local_error_reset_streams, Some(50));
  }

  #[test]
  fn http2_header_list_follows_max_header_size() {
    let limits = ServeLimits::from_slots(
      ServeLimits::default(),
      &slots(&[(slot::MAX_HEADER_SIZE, 32768.0)]),
    );
    assert_eq!(limits.max_header_size, Some(32768));
    assert_eq!(limits.http2_max_header_list_size, Some(32768));

    let limits = ServeLimits::from_slots(
      ServeLimits::default(),
      &slots(&[(slot::MAX_HEADER_SIZE, 0.0)]),
    );
    assert_eq!(limits.http2_max_header_list_size, None);

    let limits = ServeLimits::from_slots(
      ServeLimits::default(),
      &slots(&[
        (slot::MAX_HEADER_SIZE, 32768.0),
        (slot::HTTP2_MAX_HEADER_LIST_SIZE, 8192.0),
      ]),
    );
    assert_eq!(limits.http2_max_header_list_size, Some(8192));
  }
}
