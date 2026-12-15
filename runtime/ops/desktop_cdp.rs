// Copyright 2018-2026 the Deno authors. MIT license.

//! Local, token-gated Chrome DevTools Protocol (CDP) server for embedded
//! desktop web views (Wave 3, laufey API 71).
//!
//! Security invariants enforced here:
//! - Loopback-only (`127.0.0.1:0`, ephemeral port).
//! - Every HTTP endpoint and WebSocket upgrade requires a per-view CSPRNG
//!   bearer token checked in constant time (`?token=…`, `Authorization: Bearer …`,
//!   or `X-CDP-Token: …`).
//! - Ephemeral / private partitions (`"ephemeral"` or `"ephemeral:*"`) are
//!   unconditionally refused.
//! - Off by default; only started when explicitly enabled for a web view and
//!   torn down immediately on `disable_cdp` or when the web view closes.
//!
//! Transport modes:
//! - **Native CDP** (`WebViewCapabilitiesInfo::cdp_native == true` — WebView2
//!   and CEF): forwards JSON-RPC commands directly through
//!   `DesktopApi::webview_cdp_send` and subscribes to native CDP events.
//! - **WebKit CDP Bridge** (`cdp_native == false` — WKWebView and WebKitGTK):
//!   translates core domains (`Browser`, `Target`, `Page`, `Runtime`,
//!   `Console`, `Log`, `DOM`, `CSS`, `Network`, `Input`, `Overlay`) over
//!   isolated-world evaluation and native host ops (`navigate`, `command`,
//!   `capture`, `print_to_pdf`, console events), and returns standard JSON-RPC
//!   `-32601` for domains WebKit cannot expose in-process (`Debugger`,
//!   `HeapProfiler`, `Performance`, `Profiler`, `Lighthouse`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::task::Context;
use std::task::Poll;

use base64::Engine as _;
use fastwebsockets::Frame;
use fastwebsockets::OpCode;
use http::StatusCode;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::ReadBuf;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio::sync::oneshot;
use uuid::Uuid;

use super::desktop::DesktopApi;
use super::desktop::DesktopFuture;
use super::desktop::WebViewCapabilitiesInfo;

/// Narrow backend slice used by the local CDP server. Automatically
/// implemented for any `Arc<dyn DesktopApi>`.
pub trait CdpBackend: Send + Sync {
  fn webview_capabilities(&self) -> WebViewCapabilitiesInfo;
  fn webview_state(&self, webview_id: u32) -> Option<String>;
  fn webview_navigate(
    &self,
    webview_id: u32,
    url: &str,
  ) -> Result<(), &'static str>;
  fn webview_command(&self, webview_id: u32, command: u32) -> bool;
  fn webview_evaluate(
    &self,
    webview_id: u32,
    script: String,
  ) -> DesktopFuture<Result<String, (&'static str, String)>>;
  fn webview_capture(
    &self,
    webview_id: u32,
    format: u32,
    quality: u8,
    scale: Option<f64>,
  ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>>;
  fn webview_print_to_pdf(
    &self,
    webview_id: u32,
    options_json: Option<String>,
  ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>>;
  fn webview_cdp_send(
    &self,
    webview_id: u32,
    method: &str,
    params_json: &str,
  ) -> DesktopFuture<Result<String, (&'static str, String)>>;
  fn webview_cdp_subscribe(
    &self,
    webview_id: u32,
    event_name: &str,
  ) -> Result<(), &'static str>;
}

impl CdpBackend for Arc<dyn DesktopApi> {
  fn webview_capabilities(&self) -> WebViewCapabilitiesInfo {
    DesktopApi::webview_capabilities(self.as_ref())
  }
  fn webview_state(&self, webview_id: u32) -> Option<String> {
    DesktopApi::webview_state(self.as_ref(), webview_id)
  }
  fn webview_navigate(
    &self,
    webview_id: u32,
    url: &str,
  ) -> Result<(), &'static str> {
    DesktopApi::webview_navigate(self.as_ref(), webview_id, url)
  }
  fn webview_command(&self, webview_id: u32, command: u32) -> bool {
    DesktopApi::webview_command(self.as_ref(), webview_id, command)
  }
  fn webview_evaluate(
    &self,
    webview_id: u32,
    script: String,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    DesktopApi::webview_evaluate(self.as_ref(), webview_id, script)
  }
  fn webview_capture(
    &self,
    webview_id: u32,
    format: u32,
    quality: u8,
    scale: Option<f64>,
  ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>> {
    DesktopApi::webview_capture(
      self.as_ref(),
      webview_id,
      format,
      quality,
      scale,
    )
  }
  fn webview_print_to_pdf(
    &self,
    webview_id: u32,
    options_json: Option<String>,
  ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>> {
    DesktopApi::webview_print_to_pdf(self.as_ref(), webview_id, options_json)
  }
  fn webview_cdp_send(
    &self,
    webview_id: u32,
    method: &str,
    params_json: &str,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    DesktopApi::webview_cdp_send(self.as_ref(), webview_id, method, params_json)
  }
  fn webview_cdp_subscribe(
    &self,
    webview_id: u32,
    event_name: &str,
  ) -> Result<(), &'static str> {
    DesktopApi::webview_cdp_subscribe(self.as_ref(), webview_id, event_name)
  }
}

/// Metadata returned by `enable_cdp(webview_id)`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpSessionInfo {
  pub ws_url: String,
  pub http_url: String,
  pub inspector_url: String,
  pub token: String,
  pub native: bool,
  pub unsupported_domains: Vec<&'static str>,
}

/// Domains that WebKit engines (WKWebView / WebKitGTK) cannot support in-process
/// without Apple-private `webinspectord` entitlements or an out-of-process JSVM
/// debugger. Surfaced in session info and refused with JSON-RPC `-32601`.
pub const WEBKIT_UNSUPPORTED_DOMAINS: &[&str] = &[
  "Debugger",
  "HeapProfiler",
  "Performance",
  "Profiler",
  "Lighthouse",
  "Tracing",
  "Memory",
  "Audits",
];

/// Returns `true` when `partition` is private / ephemeral and must never expose
/// CDP.
pub fn is_ephemeral_partition(partition: &str) -> bool {
  partition == "ephemeral" || partition.starts_with("ephemeral:")
}

/// Constant-time equality check for authentication tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  let mut diff = 0u8;
  for (x, y) in a.iter().zip(b.iter()) {
    diff |= x ^ y;
  }
  diff == 0
}

fn generate_token() -> String {
  // Two v4 UUIDs = 256 bits of CSPRNG entropy (64 lowercase hex chars).
  let a = Uuid::new_v4();
  let b = Uuid::new_v4();
  let mut bytes = [0u8; 32];
  bytes[..16].copy_from_slice(a.as_bytes());
  bytes[16..].copy_from_slice(b.as_bytes());
  faster_hex::hex_string(&bytes)
}

#[derive(Clone, Debug)]
struct CdpEventMsg {
  webview_id: u32,
  method: String,
  params_json: String,
}

struct ActiveServer {
  info: CdpSessionInfo,
  shutdown: Option<oneshot::Sender<()>>,
}

struct CdpRegistry {
  partitions: HashMap<u32, String>,
  servers: HashMap<u32, ActiveServer>,
  event_tx: broadcast::Sender<CdpEventMsg>,
}

fn registry() -> &'static Mutex<CdpRegistry> {
  static REG: OnceLock<Mutex<CdpRegistry>> = OnceLock::new();
  REG.get_or_init(|| {
    let (event_tx, _) = broadcast::channel(512);
    Mutex::new(CdpRegistry {
      partitions: HashMap::new(),
      servers: HashMap::new(),
      event_tx,
    })
  })
}

/// Records the partition of a newly created web view so `enable_cdp` can
/// enforce the private-partition restriction unconditionally.
pub fn register_webview_partition(webview_id: u32, partition: &str) {
  if let Ok(mut reg) = registry().lock() {
    reg.partitions.insert(webview_id, partition.to_string());
  }
}

/// Cleans up partition state and stops any active CDP server for `webview_id`.
pub fn unregister_webview(webview_id: u32) {
  let shutdown = {
    let Ok(mut reg) = registry().lock() else {
      return;
    };
    reg.partitions.remove(&webview_id);
    reg.servers.remove(&webview_id).and_then(|s| s.shutdown)
  };
  if let Some(tx) = shutdown {
    let _ = tx.send(());
  }
}

/// Broadcasts a CDP event (from native `CdpEvent` or console forwarding) to
/// connected DevTools WebSocket clients watching `webview_id`.
pub fn publish_cdp_event(webview_id: u32, method: String, params_json: String) {
  if let Ok(reg) = registry().lock() {
    let _ = reg.event_tx.send(CdpEventMsg {
      webview_id,
      method,
      params_json,
    });
  }
}

/// Returns the active inspector URL for `webview_id`, if CDP is currently
/// enabled.
pub fn active_inspector_url(webview_id: u32) -> Option<String> {
  let reg = registry().lock().ok()?;
  reg
    .servers
    .get(&webview_id)
    .map(|s| s.info.inspector_url.clone())
}

/// Enables a token-gated local CDP server for `webview_id`.
pub async fn enable_cdp(
  webview_id: u32,
  api: Arc<dyn DesktopApi>,
) -> Result<CdpSessionInfo, (&'static str, String)> {
  enable_cdp_with_backend(webview_id, Arc::new(api)).await
}

async fn enable_cdp_with_backend(
  webview_id: u32,
  api: Arc<dyn CdpBackend>,
) -> Result<CdpSessionInfo, (&'static str, String)> {
  {
    let reg = registry().lock().unwrap();
    if let Some(partition) = reg.partitions.get(&webview_id)
      && is_ephemeral_partition(partition)
    {
      return Err((
        "not_allowed",
        "CDP is disabled on private/ephemeral web view partitions".to_string(),
      ));
    }
    if let Some(existing) = reg.servers.get(&webview_id) {
      return Ok(existing.info.clone());
    }
  }

  let caps = api.webview_capabilities();
  if !caps.supported {
    return Err((
      "unsupported",
      "web views are not supported on this backend".to_string(),
    ));
  }
  if api.webview_state(webview_id).is_none() {
    return Err(("closed", "the web view is closed".to_string()));
  }

  let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
    .await
    .map_err(|e| ("failed", format!("failed to bind local CDP server: {e}")))?;
  let addr = listener
    .local_addr()
    .map_err(|e| ("failed", format!("failed to read CDP address: {e}")))?;

  let token = generate_token();
  let native = caps.cdp_native;
  let http_url = format!("http://127.0.0.1:{}", addr.port());
  let ws_url = format!(
    "ws://127.0.0.1:{}/devtools/page/{}?token={}",
    addr.port(),
    webview_id,
    token
  );
  let inspector_url = format!(
    "http://127.0.0.1:{}/devtools/inspector.html?ws=127.0.0.1:{}/devtools/page/{}&token={}",
    addr.port(),
    addr.port(),
    webview_id,
    token
  );
  let info = CdpSessionInfo {
    ws_url,
    http_url,
    inspector_url,
    token: token.clone(),
    native,
    unsupported_domains: if native {
      Vec::new()
    } else {
      WEBKIT_UNSUPPORTED_DOMAINS.to_vec()
    },
  };

  let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
  let event_tx = {
    let mut reg = registry().lock().unwrap();
    if let Some(existing) = reg.servers.get(&webview_id) {
      return Ok(existing.info.clone());
    }
    reg.servers.insert(
      webview_id,
      ActiveServer {
        info: info.clone(),
        shutdown: Some(shutdown_tx),
      },
    );
    reg.event_tx.clone()
  };

  let ctx = Arc::new(ServerContext {
    webview_id,
    port: addr.port(),
    token,
    native,
    api,
    event_tx,
  });

  tokio::spawn(async move {
    loop {
      tokio::select! {
        _ = &mut shutdown_rx => break,
        accepted = listener.accept() => {
          match accepted {
            Ok((stream, _peer)) => {
              let ctx = ctx.clone();
              tokio::spawn(async move {
                let io = TokioIo(stream);
                let svc = service_fn(move |req| {
                  let ctx = ctx.clone();
                  std::future::ready(Ok::<_, std::convert::Infallible>(
                    handle_http(req, ctx),
                  ))
                });
                let _ = http1::Builder::new()
                  .serve_connection(io, svc)
                  .with_upgrades()
                  .await;
              });
            }
            Err(_) => break,
          }
        }
      }
    }
  });

  Ok(info)
}

/// Disables and tears down the local CDP server for `webview_id`.
pub fn disable_cdp(webview_id: u32) -> bool {
  let shutdown = {
    let Ok(mut reg) = registry().lock() else {
      return false;
    };
    reg.servers.remove(&webview_id).and_then(|s| s.shutdown)
  };
  if let Some(tx) = shutdown {
    let _ = tx.send(());
    true
  } else {
    false
  }
}

struct ServerContext {
  webview_id: u32,
  port: u16,
  token: String,
  native: bool,
  api: Arc<dyn CdpBackend>,
  event_tx: broadcast::Sender<CdpEventMsg>,
}

fn extract_token(req: &hyper::Request<Incoming>) -> Option<String> {
  if let Some(q) = req.uri().query() {
    for pair in q.split('&') {
      if let Some(val) = pair.strip_prefix("token=") {
        return Some(val.to_string());
      }
    }
  }
  if let Some(h) = req.headers().get(http::header::AUTHORIZATION)
    && let Ok(s) = h.to_str()
    && let Some(tok) = s.strip_prefix("Bearer ")
  {
    return Some(tok.trim().to_string());
  }
  if let Some(h) = req.headers().get("x-cdp-token")
    && let Ok(s) = h.to_str()
  {
    return Some(s.trim().to_string());
  }
  None
}

fn authorized(req: &hyper::Request<Incoming>, expected: &str) -> bool {
  let Some(provided) = extract_token(req) else {
    return false;
  };
  constant_time_eq(provided.as_bytes(), expected.as_bytes())
}

fn text_response(
  status: StatusCode,
  content_type: &'static str,
  body: String,
) -> hyper::Response<Full<Bytes>> {
  hyper::Response::builder()
    .status(status)
    .header(http::header::CONTENT_TYPE, content_type)
    .header(http::header::CACHE_CONTROL, "no-store")
    .body(Full::new(Bytes::from(body)))
    .unwrap()
}

fn handle_http(
  mut req: hyper::Request<Incoming>,
  ctx: Arc<ServerContext>,
) -> hyper::Response<Full<Bytes>> {
  if !authorized(&req, &ctx.token) {
    return text_response(
      StatusCode::UNAUTHORIZED,
      "application/json; charset=utf-8",
      r#"{"error":"unauthorized: missing or invalid CDP token"}"#.to_string(),
    );
  }

  let path = req.uri().path().to_string();
  let page_ws_path = format!("/devtools/page/{}", ctx.webview_id);

  if path == page_ws_path && fastwebsockets::upgrade::is_upgrade_request(&req) {
    match fastwebsockets::upgrade::upgrade(&mut req) {
      Ok((resp, fut)) => {
        let ctx_ws = ctx.clone();
        tokio::spawn(async move {
          if let Ok(ws) = fut.await {
            run_cdp_websocket(ws, ctx_ws).await;
          }
        });
        let (parts, _empty) = resp.into_parts();
        return hyper::Response::from_parts(parts, Full::new(Bytes::new()));
      }
      Err(err) => {
        return text_response(
          StatusCode::BAD_REQUEST,
          "application/json; charset=utf-8",
          json!({ "error": format!("WebSocket upgrade failed: {err}") })
            .to_string(),
        );
      }
    }
  }

  match path.as_str() {
    "/json" | "/json/list" => {
      let state_val: Value = ctx
        .api
        .webview_state(ctx.webview_id)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
      let title = state_val
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("WebView");
      let url = state_val
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("about:blank");
      let ws_url = format!(
        "ws://127.0.0.1:{}/devtools/page/{}?token={}",
        ctx.port, ctx.webview_id, ctx.token
      );
      let frontend_url = format!(
        "/devtools/inspector.html?ws=127.0.0.1:{}/devtools/page/{}&token={}",
        ctx.port, ctx.webview_id, ctx.token
      );
      let body = json!([{
        "id": ctx.webview_id.to_string(),
        "type": "page",
        "title": title,
        "url": url,
        "webSocketDebuggerUrl": ws_url,
        "devtoolsFrontendUrl": frontend_url,
      }])
      .to_string();
      text_response(StatusCode::OK, "application/json; charset=utf-8", body)
    }
    "/json/version" => {
      let body = json!({
        "Browser": if ctx.native { "Denext-Chromium-CDP/1.0" } else { "Denext-WebKit-CDP-Bridge/1.0" },
        "Protocol-Version": "1.3",
        "User-Agent": "Denext-Laufey",
        "nativeCdp": ctx.native,
        "unsupportedDomains": if ctx.native { Vec::<&str>::new() } else { WEBKIT_UNSUPPORTED_DOMAINS.to_vec() },
        "webSocketDebuggerUrl": format!(
          "ws://127.0.0.1:{}/devtools/page/{}?token={}",
          ctx.port, ctx.webview_id, ctx.token
        ),
      })
      .to_string();
      text_response(StatusCode::OK, "application/json; charset=utf-8", body)
    }
    "/devtools/inspector.html" | "/" => text_response(
      StatusCode::OK,
      "text/html; charset=utf-8",
      DEVTOOLS_FRONTEND_HTML.to_string(),
    ),
    _ => text_response(
      StatusCode::NOT_FOUND,
      "application/json; charset=utf-8",
      r#"{"error":"not found"}"#.to_string(),
    ),
  }
}

async fn run_cdp_websocket<S: AsyncRead + AsyncWrite + Unpin>(
  mut ws: fastwebsockets::WebSocket<S>,
  ctx: Arc<ServerContext>,
) {
  ws.set_auto_close(true);
  ws.set_auto_pong(true);
  let mut rx = ctx.event_tx.subscribe();

  loop {
    tokio::select! {
      ev = rx.recv() => {
        match ev {
          Ok(msg) if msg.webview_id == ctx.webview_id => {
            let params: Value = serde_json::from_str(&msg.params_json)
              .unwrap_or_else(|_| json!({}));
            let payload = json!({
              "method": msg.method,
              "params": params,
            }).to_string();
            let frame = Frame::text(fastwebsockets::Payload::Owned(payload.into_bytes()));
            if ws.write_frame(frame).await.is_err() {
              break;
            }
          }
          Ok(_) => {}
          Err(broadcast::error::RecvError::Lagged(_)) => {}
          Err(broadcast::error::RecvError::Closed) => break,
        }
      }
      frame_res = ws.read_frame() => {
        let Ok(frame) = frame_res else {
          break;
        };
        match frame.opcode {
          OpCode::Text => {
            let text = String::from_utf8_lossy(&frame.payload).into_owned();
            let reply = dispatch_cdp_message(&text, &ctx).await;
            let out = Frame::text(fastwebsockets::Payload::Owned(reply.into_bytes()));
            if ws.write_frame(out).await.is_err() {
              break;
            }
          }
          OpCode::Close => break,
          _ => {}
        }
      }
    }
  }
}

/// Dispatches a single JSON-RPC CDP request message and returns the JSON-RPC
/// response string.
async fn dispatch_cdp_message(raw: &str, ctx: &ServerContext) -> String {
  let parsed: Value = match serde_json::from_str(raw) {
    Ok(v) => v,
    Err(e) => {
      return json!({
        "id": null,
        "error": { "code": -32700, "message": format!("Parse error: {e}") }
      })
      .to_string();
    }
  };
  let id = parsed.get("id").cloned().unwrap_or(Value::Null);
  let Some(method) = parsed.get("method").and_then(|v| v.as_str()) else {
    return json!({
      "id": id,
      "error": { "code": -32600, "message": "Invalid Request: missing method" }
    })
    .to_string();
  };
  let params = parsed.get("params").cloned().unwrap_or_else(|| json!({}));

  let res = if ctx.native {
    dispatch_native_cdp(ctx, method, &params).await
  } else {
    dispatch_webkit_cdp(ctx, method, &params).await
  };

  match res {
    Ok(result) => json!({ "id": id, "result": result }).to_string(),
    Err((code, message)) => json!({
      "id": id,
      "error": { "code": code, "message": message }
    })
    .to_string(),
  }
}

async fn dispatch_native_cdp(
  ctx: &ServerContext,
  method: &str,
  params: &Value,
) -> Result<Value, (i32, String)> {
  // Auto-subscribe native CDP events when domains are enabled.
  let auto_events: &[&str] = match method {
    "Runtime.enable" => {
      &["Runtime.consoleAPICalled", "Runtime.exceptionThrown"]
    }
    "Network.enable" => &[
      "Network.requestWillBeSent",
      "Network.responseReceived",
      "Network.loadingFinished",
      "Network.loadingFailed",
    ],
    "Page.enable" => &[
      "Page.loadEventFired",
      "Page.domContentEventFired",
      "Page.frameNavigated",
    ],
    "Log.enable" => &["Log.entryAdded"],
    "Console.enable" => &["Console.messageAdded"],
    "DOM.enable" => &["DOM.documentUpdated"],
    "Debugger.enable" => &[
      "Debugger.scriptParsed",
      "Debugger.paused",
      "Debugger.resumed",
    ],
    _ => &[],
  };
  for ev in auto_events {
    let _ = ctx.api.webview_cdp_subscribe(ctx.webview_id, ev);
  }
  let params_str = params.to_string();
  match ctx
    .api
    .webview_cdp_send(ctx.webview_id, method, &params_str)
    .await
  {
    Ok(json_str) => Ok(
      serde_json::from_str(&json_str)
        .unwrap_or_else(|_| json!({ "raw": json_str })),
    ),
    Err((_code, msg)) => Err((-32000, msg)),
  }
}

/// Evaluates a JS expression in the web view and parses the returned JSON value.
async fn eval_json(
  ctx: &ServerContext,
  script: String,
) -> Result<Value, (i32, String)> {
  match ctx.api.webview_evaluate(ctx.webview_id, script).await {
    Ok(json_str) => serde_json::from_str(&json_str)
      .map_err(|e| (-32000, format!("invalid JSON from page: {e}"))),
    Err((_code, msg)) => Err((-32000, msg)),
  }
}

/// Translates core CDP methods on WebKit engines (WKWebView / WebKitGTK).
async fn dispatch_webkit_cdp(
  ctx: &ServerContext,
  method: &str,
  params: &Value,
) -> Result<Value, (i32, String)> {
  let domain = method.split('.').next().unwrap_or("");
  if WEBKIT_UNSUPPORTED_DOMAINS.contains(&domain) {
    return Err((
      -32601,
      format!(
        "Method '{method}' is not supported on WebKit engines (domain '{domain}' requires Chromium/WebView2 native CDP)"
      ),
    ));
  }

  match method {
    // --- Browser & Target ---
    "Browser.getVersion" => Ok(json!({
      "protocolVersion": "1.3",
      "product": "Denext-WebKit-CDP-Bridge/1.0",
      "userAgent": "Denext-Laufey",
      "jsVersion": "JavaScriptCore",
    })),
    "Target.getTargets" => {
      let state_val: Value = ctx
        .api
        .webview_state(ctx.webview_id)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
      Ok(json!({
        "targetInfos": [{
          "targetId": ctx.webview_id.to_string(),
          "type": "page",
          "title": state_val.get("title").and_then(|v| v.as_str()).unwrap_or(""),
          "url": state_val.get("url").and_then(|v| v.as_str()).unwrap_or("about:blank"),
          "attached": true,
        }]
      }))
    }
    "Target.setDiscoverTargets"
    | "Runtime.enable"
    | "Runtime.disable"
    | "Console.enable"
    | "Console.disable"
    | "Log.enable"
    | "Log.disable"
    | "Page.enable"
    | "Page.disable"
    | "DOM.enable"
    | "DOM.disable"
    | "CSS.enable"
    | "CSS.disable"
    | "Overlay.enable"
    | "Overlay.disable"
    | "Network.disable" => Ok(json!({})),

    // --- Page ---
    "Page.navigate" => {
      let Some(url) = params.get("url").and_then(|v| v.as_str()) else {
        return Err((-32602, "Page.navigate requires 'url'".to_string()));
      };
      ctx
        .api
        .webview_navigate(ctx.webview_id, url)
        .map_err(|code| (-32000, format!("Page.navigate failed: {code}")))?;
      Ok(json!({ "frameId": ctx.webview_id.to_string() }))
    }
    "Page.reload" => {
      let ignore = params
        .get("ignoreCache")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
      let cmd = if ignore { 4 } else { 3 };
      if !ctx.api.webview_command(ctx.webview_id, cmd) {
        return Err((-32000, "Page.reload failed".to_string()));
      }
      Ok(json!({}))
    }
    "Page.getFrameTree" => {
      let state_val: Value = ctx
        .api
        .webview_state(ctx.webview_id)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
      Ok(json!({
        "frameTree": {
          "frame": {
            "id": ctx.webview_id.to_string(),
            "url": state_val.get("url").and_then(|v| v.as_str()).unwrap_or("about:blank"),
            "mimeType": "text/html",
          }
        }
      }))
    }
    "Page.captureScreenshot" => {
      let fmt_str = params
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("png");
      let format = if fmt_str == "jpeg" { 1 } else { 0 };
      let quality = params
        .get("quality")
        .and_then(|v| v.as_u64())
        .unwrap_or(90)
        .min(100) as u8;
      let bytes = ctx
        .api
        .webview_capture(ctx.webview_id, format, quality, None)
        .await
        .map_err(|(_c, msg)| (-32000, msg))?;
      let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
      Ok(json!({ "data": b64 }))
    }
    "Page.printToPDF" => {
      let opts_json = serde_json::to_string(params).ok();
      let bytes = ctx
        .api
        .webview_print_to_pdf(ctx.webview_id, opts_json)
        .await
        .map_err(|(_c, msg)| (-32000, msg))?;
      let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
      Ok(json!({ "data": b64 }))
    }

    // --- Runtime ---
    "Runtime.evaluate" => {
      let Some(expr) = params.get("expression").and_then(|v| v.as_str()) else {
        return Err((-32602, "Runtime.evaluate requires 'expression'".to_string()));
      };
      let await_promise = params
        .get("awaitPromise")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
      let expr_json = serde_json::to_string(expr).unwrap();
      let script = format!(
        "(async () => {{ \
           try {{ \
             let __v = (0, eval)({expr_json}); \
             if ({await_promise} && __v && typeof __v.then === 'function') __v = await __v; \
             const __t = typeof __v; \
             if (__v === undefined) return {{ result: {{ type: 'undefined' }} }}; \
             if (__v === null) return {{ result: {{ type: 'object', subtype: 'null', value: null }} }}; \
             if (__t === 'string' || __t === 'number' || __t === 'boolean') return {{ result: {{ type: __t, value: __v }} }}; \
             try {{ \
               const __plain = JSON.parse(JSON.stringify(__v)); \
               return {{ result: {{ type: 'object', value: __plain, description: Object.prototype.toString.call(__v) }} }}; \
             }} catch (_) {{ \
               return {{ result: {{ type: __t, description: String(__v) }} }}; \
             }} \
           }} catch (__e) {{ \
             return {{ \
               result: {{ type: 'object', subtype: 'error', description: String(__e && __e.stack || __e) }}, \
               exceptionDetails: {{ text: String(__e && __e.message || __e) }} \
             }}; \
           }} \
         }})()"
      );
      eval_json(ctx, script).await
    }

    // --- DOM ---
    "DOM.getDocument" => {
      let depth = params
        .get("depth")
        .and_then(|v| v.as_i64())
        .unwrap_or(3)
        .clamp(-1, 16);
      let script = format!(
        "(() => {{ \
           const maxD = {depth}; \
           window.__denextCdpNodes = window.__denextCdpNodes || new Map(); \
           window.__denextCdpNextId = window.__denextCdpNextId || 1; \
           const idOf = (n) => {{ \
             for (const [k, v] of window.__denextCdpNodes.entries()) if (v === n) return k; \
             const id = window.__denextCdpNextId++; \
             window.__denextCdpNodes.set(id, n); \
             return id; \
           }}; \
           const ser = (n, d) => {{ \
             const out = {{ \
               nodeId: idOf(n), \
               backendNodeId: idOf(n), \
               nodeType: n.nodeType, \
               nodeName: n.nodeName, \
               localName: n.localName || '', \
               nodeValue: n.nodeType === 3 ? (n.nodeValue || '') : '' \
             }}; \
             if (n.attributes) {{ \
               const attrs = []; \
               for (let i = 0; i < n.attributes.length; i++) {{ \
                 attrs.push(n.attributes[i].name, n.attributes[i].value); \
               }} \
               out.attributes = attrs; \
             }} \
             const kids = Array.from(n.childNodes || []).filter(c => c.nodeType === 1 || (c.nodeType === 3 && (c.nodeValue || '').trim().length > 0)); \
             out.childNodeCount = kids.length; \
             if (maxD === -1 || d < maxD) {{ \
               out.children = kids.slice(0, 200).map(c => ser(c, d + 1)); \
             }} \
             return out; \
           }}; \
           return {{ root: ser(document, 0) }}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "DOM.querySelector" => {
      let node_id = params.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
      let Some(sel) = params.get("selector").and_then(|v| v.as_str()) else {
        return Err((-32602, "DOM.querySelector requires 'selector'".to_string()));
      };
      let sel_json = serde_json::to_string(sel).unwrap();
      let script = format!(
        "(() => {{ \
           window.__denextCdpNodes = window.__denextCdpNodes || new Map(); \
           window.__denextCdpNextId = window.__denextCdpNextId || 1; \
           const root = window.__denextCdpNodes.get({node_id}) || document; \
           const el = root.querySelector({sel_json}); \
           if (!el) return {{ nodeId: 0 }}; \
           for (const [k, v] of window.__denextCdpNodes.entries()) if (v === el) return {{ nodeId: k }}; \
           const id = window.__denextCdpNextId++; \
           window.__denextCdpNodes.set(id, el); \
           return {{ nodeId: id }}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "DOM.querySelectorAll" => {
      let node_id = params.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
      let Some(sel) = params.get("selector").and_then(|v| v.as_str()) else {
        return Err((-32602, "DOM.querySelectorAll requires 'selector'".to_string()));
      };
      let sel_json = serde_json::to_string(sel).unwrap();
      let script = format!(
        "(() => {{ \
           window.__denextCdpNodes = window.__denextCdpNodes || new Map(); \
           window.__denextCdpNextId = window.__denextCdpNextId || 1; \
           const root = window.__denextCdpNodes.get({node_id}) || document; \
           const list = Array.from(root.querySelectorAll({sel_json})); \
           const ids = list.map(el => {{ \
             for (const [k, v] of window.__denextCdpNodes.entries()) if (v === el) return k; \
             const id = window.__denextCdpNextId++; \
             window.__denextCdpNodes.set(id, el); \
             return id; \
           }}); \
           return {{ nodeIds: ids }}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "DOM.getOuterHTML" => {
      let node_id = params.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
      let script = format!(
        "(() => {{ \
           const el = (window.__denextCdpNodes && window.__denextCdpNodes.get({node_id})) || document.documentElement; \
           return {{ outerHTML: el && el.outerHTML !== undefined ? el.outerHTML : (document.documentElement ? document.documentElement.outerHTML : '') }}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "DOM.getAttributes" => {
      let node_id = params.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
      let script = format!(
        "(() => {{ \
           const el = window.__denextCdpNodes && window.__denextCdpNodes.get({node_id}); \
           const attrs = []; \
           if (el && el.attributes) for (let i = 0; i < el.attributes.length; i++) attrs.push(el.attributes[i].name, el.attributes[i].value); \
           return {{ attributes: attrs }}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "DOM.getBoxModel" => {
      let node_id = params.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
      let script = format!(
        "(() => {{ \
           const el = window.__denextCdpNodes && window.__denextCdpNodes.get({node_id}); \
           if (!el || !el.getBoundingClientRect) return {{ model: null }}; \
           const r = el.getBoundingClientRect(); \
           const q = [r.left, r.top, r.right, r.top, r.right, r.bottom, r.left, r.bottom]; \
           return {{ model: {{ content: q, padding: q, border: q, margin: q, width: Math.round(r.width), height: Math.round(r.height) }} }}; \
         }})()"
      );
      eval_json(ctx, script).await
    }

    // --- CSS ---
    "CSS.getComputedStyleForNode" => {
      let node_id = params.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
      let script = format!(
        "(() => {{ \
           const el = window.__denextCdpNodes && window.__denextCdpNodes.get({node_id}); \
           if (!el || el.nodeType !== 1) return {{ computedStyle: [] }}; \
           const cs = getComputedStyle(el); \
           const out = []; \
           for (let i = 0; i < cs.length; i++) {{ \
             const name = cs[i]; \
             out.push({{ name, value: cs.getPropertyValue(name) }}); \
           }} \
           return {{ computedStyle: out }}; \
         }})()"
      );
      eval_json(ctx, script).await
    }

    // --- Network ---
    "Network.enable" => {
      // Install lightweight resource-timing / fetch / XHR capture buffer.
      let _ = eval_json(
        ctx,
        "(() => { \
           if (window.__denextCdpNetInstalled) return true; \
           window.__denextCdpNetInstalled = true; \
           window.__denextCdpNetLog = []; \
           const origFetch = window.fetch; \
           if (origFetch) { \
             window.fetch = async function(input, init) { \
               const url = typeof input === 'string' ? input : (input && input.url ? input.url : String(input)); \
               const method = (init && init.method) || (input && input.method) || 'GET'; \
               const t0 = performance.now(); \
               try { \
                 const resp = await origFetch.apply(this, arguments); \
                 window.__denextCdpNetLog.push({ url, method, status: resp.status, durationMs: Math.round(performance.now() - t0), type: 'fetch' }); \
                 if (window.__denextCdpNetLog.length > 500) window.__denextCdpNetLog.shift(); \
                 return resp; \
               } catch (e) { \
                 window.__denextCdpNetLog.push({ url, method, status: 0, error: String(e), durationMs: Math.round(performance.now() - t0), type: 'fetch' }); \
                 throw e; \
               } \
             }; \
           } \
           return true; \
         })()".to_string(),
      )
      .await;
      Ok(json!({}))
    }
    "Network.getCookies" => {
      eval_json(
        ctx,
        "(() => { \
           const cookies = (document.cookie || '').split(';').map(s => s.trim()).filter(Boolean).map(p => { \
             const i = p.indexOf('='); \
             return { name: i >= 0 ? p.slice(0, i) : p, value: i >= 0 ? p.slice(i + 1) : '', domain: location.hostname, path: '/' }; \
           }); \
           return { cookies }; \
         })()".to_string(),
      )
      .await
    }
    "Network.getEntries" => {
      // Convenience helper for WebKit Network tab (returns ResourceTiming + fetch log).
      eval_json(
        ctx,
        "(() => { \
           const perf = (performance.getEntriesByType && performance.getEntriesByType('resource') || []).slice(-200).map(e => ({ \
             url: e.name, method: 'GET', status: e.responseStatus || 200, durationMs: Math.round(e.duration || 0), type: e.initiatorType || 'other' \
           })); \
           const live = window.__denextCdpNetLog || []; \
           return { entries: perf.concat(live) }; \
         })()".to_string(),
      )
      .await
    }

    // --- Input ---
    "Input.dispatchMouseEvent" => {
      let ev_type = params
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("mousePressed");
      let x = params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
      let y = params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
      let dom_type = match ev_type {
        "mousePressed" => "mousedown",
        "mouseReleased" => "mouseup",
        "mouseMoved" => "mousemove",
        _ => "click",
      };
      let script = format!(
        "(() => {{ \
           const el = document.elementFromPoint({x}, {y}) || document.body; \
           if (el) {{ \
             el.dispatchEvent(new MouseEvent('{dom_type}', {{ bubbles: true, cancelable: true, clientX: {x}, clientY: {y} }})); \
             if ('{dom_type}' === 'mouseup' && typeof el.click === 'function') el.click(); \
           }} \
           return {{}}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "Input.dispatchKeyEvent" => {
      let ev_type = params
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("keyDown");
      let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("");
      let key_json = serde_json::to_string(key).unwrap();
      let dom_type = if ev_type == "keyUp" { "keyup" } else { "keydown" };
      let script = format!(
        "(() => {{ \
           const el = document.activeElement || document.body; \
           if (el) el.dispatchEvent(new KeyboardEvent('{dom_type}', {{ bubbles: true, cancelable: true, key: {key_json} }})); \
           return {{}}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "Input.insertText" => {
      let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
      let text_json = serde_json::to_string(text).unwrap();
      let script = format!(
        "(() => {{ \
           const el = document.activeElement; \
           if (el && ('value' in el)) {{ \
             const s = el.selectionStart ?? el.value.length; \
             const e = el.selectionEnd ?? el.value.length; \
             el.value = el.value.slice(0, s) + {text_json} + el.value.slice(e); \
             el.dispatchEvent(new Event('input', {{ bubbles: true }})); \
           }} \
           return {{}}; \
         }})()"
      );
      eval_json(ctx, script).await
    }

    // --- Overlay ---
    "Overlay.highlightNode" => {
      let node_id = params.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
      let script = format!(
        "(() => {{ \
           let box = document.getElementById('__denext_cdp_overlay'); \
           if (!box) {{ \
             box = document.createElement('div'); \
             box.id = '__denext_cdp_overlay'; \
             box.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;background:rgba(111,168,220,0.35);border:1px solid #3b82f6;'; \
             document.documentElement.appendChild(box); \
           }} \
           const el = window.__denextCdpNodes && window.__denextCdpNodes.get({node_id}); \
           if (!el || !el.getBoundingClientRect) {{ box.style.display = 'none'; return {{}}; }} \
           const r = el.getBoundingClientRect(); \
           box.style.display = 'block'; \
           box.style.left = r.left + 'px'; box.style.top = r.top + 'px'; \
           box.style.width = r.width + 'px'; box.style.height = r.height + 'px'; \
           return {{}}; \
         }})()"
      );
      eval_json(ctx, script).await
    }
    "Overlay.hideHighlight" => {
      let _ = eval_json(
        ctx,
        "(() => { const b = document.getElementById('__denext_cdp_overlay'); if (b) b.remove(); return {}; })()".to_string(),
      )
      .await;
      Ok(json!({}))
    }

    _ => Err((
      -32601,
      format!("Method '{method}' not found in WebKit CDP bridge"),
    )),
  }
}

/// Minimal `hyper::rt::{Read, Write}` adapter over `tokio::net::TcpStream` so
/// `deno_runtime` requires zero additional Cargo dependencies.
struct TokioIo(TcpStream);

impl hyper::rt::Read for TokioIo {
  fn poll_read(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    mut buf: hyper::rt::ReadBufCursor<'_>,
  ) -> Poll<std::io::Result<()>> {
    // SAFETY: `ReadBuf::uninit` does not read from uninitialized bytes, and
    // `TcpStream::poll_read` only initializes the prefix it reports in
    // `tbuf.filled().len()`.
    let n = unsafe {
      let mut tbuf = ReadBuf::uninit(buf.as_mut());
      match Pin::new(&mut self.0).poll_read(cx, &mut tbuf) {
        Poll::Ready(Ok(())) => tbuf.filled().len(),
        other => return other,
      }
    };
    // SAFETY: `tbuf.filled().len()` bytes of `buf` were just initialized by
    // `poll_read`.
    unsafe {
      buf.advance(n);
    }
    Poll::Ready(Ok(()))
  }
}

impl hyper::rt::Write for TokioIo {
  fn poll_write(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
    buf: &[u8],
  ) -> Poll<std::io::Result<usize>> {
    Pin::new(&mut self.0).poll_write(cx, buf)
  }

  fn poll_flush(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
  ) -> Poll<std::io::Result<()>> {
    Pin::new(&mut self.0).poll_flush(cx)
  }

  fn poll_shutdown(
    mut self: Pin<&mut Self>,
    cx: &mut Context<'_>,
  ) -> Poll<std::io::Result<()>> {
    Pin::new(&mut self.0).poll_shutdown(cx)
  }
}

/// Self-contained bundled DevTools frontend UI served at
/// `http://127.0.0.1:<port>/devtools/inspector.html?ws=...&token=...`.
const DEVTOOLS_FRONTEND_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>Denext DevTools (CDP)</title>
<style>
  :root { color-scheme: dark; --bg: #1e1e22; --panel: #25252b; --border: #383842; --text: #e4e4e7; --muted: #9ca3af; --accent: #60a5fa; --err: #f87171; --warn: #fbbf24; }
  * { box-sizing: border-box; }
  body { margin: 0; font: 12px/1.5 ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; background: var(--bg); color: var(--text); height: 100vh; display: flex; flex-direction: column; }
  header { display: flex; align-items: center; gap: 8px; padding: 6px 10px; background: var(--panel); border-bottom: 1px solid var(--border); }
  .tabs { display: flex; gap: 4px; }
  .tab { background: transparent; border: 1px solid transparent; color: var(--muted); padding: 4px 10px; border-radius: 4px; cursor: pointer; font: inherit; }
  .tab.active { color: var(--text); background: var(--bg); border-color: var(--border); }
  .badge { margin-left: auto; font-size: 11px; padding: 2px 8px; border-radius: 999px; background: #1d4ed8; color: #dbeafe; }
  .badge.err { background: #7f1d1d; color: #fecaca; }
  main { flex: 1; overflow: hidden; display: flex; }
  .pane { display: none; flex: 1; overflow: auto; padding: 10px; }
  .pane.active { display: flex; flex-direction: column; gap: 8px; }
  .split { display: grid; grid-template-columns: 1.4fr 1fr; gap: 10px; flex: 1; min-height: 0; }
  .box { background: var(--panel); border: 1px solid var(--border); border-radius: 6px; padding: 8px; overflow: auto; }
  .row { display: flex; gap: 6px; align-items: center; }
  input, textarea { background: var(--bg); color: var(--text); border: 1px solid var(--border); border-radius: 4px; padding: 5px 8px; font: inherit; }
  input { flex: 1; }
  button.btn { background: #2563eb; color: #fff; border: 0; border-radius: 4px; padding: 5px 10px; cursor: pointer; font: inherit; }
  button.btn.sec { background: #3f3f46; }
  .node { padding-left: 14px; cursor: pointer; white-space: nowrap; }
  .node-line:hover { background: rgba(96,165,250,.15); }
  .tag { color: #7dd3fc; } .attr { color: #c4b5fd; } .val { color: #fca5a5; }
  .log { border-bottom: 1px solid #2e2e36; padding: 3px 0; white-space: pre-wrap; word-break: break-word; }
  .log.error { color: var(--err); } .log.warn { color: var(--warn); }
  table { width: 100%; border-collapse: collapse; }
  th, td { text-align: left; padding: 4px 6px; border-bottom: 1px solid #2e2e36; }
  img.shot { max-width: 100%; border: 1px solid var(--border); border-radius: 4px; }
</style>
</head>
<body>
<header>
  <strong>Denext DevTools</strong>
  <div class="tabs">
    <button class="tab active" data-tab="elements">Elements</button>
    <button class="tab" data-tab="console">Console</button>
    <button class="tab" data-tab="network">Network</button>
    <button class="tab" data-tab="page">Page</button>
    <button class="tab" data-tab="protocol">Protocol</button>
  </div>
  <span id="status" class="badge">Connecting…</span>
</header>
<main>
  <section id="pane-elements" class="pane active">
    <div class="row">
      <button class="btn" id="btn-dom-refresh">Refresh DOM</button>
      <input id="dom-sel" placeholder="CSS selector (e.g. main, h1)" />
      <button class="btn sec" id="btn-dom-query">Query</button>
    </div>
    <div class="split">
      <div class="box" id="dom-tree"></div>
      <div class="box" id="dom-styles"><em>Click a node to inspect computed styles</em></div>
    </div>
  </section>
  <section id="pane-console" class="pane">
    <div class="box" id="console-log" style="flex:1"></div>
    <div class="row">
      <input id="console-input" placeholder="Evaluate JS expression (Enter to run)…" />
      <button class="btn" id="btn-eval">Run</button>
    </div>
  </section>
  <section id="pane-network" class="pane">
    <div class="row">
      <button class="btn" id="btn-net-refresh">Refresh Requests</button>
      <button class="btn sec" id="btn-net-clear">Clear</button>
    </div>
    <div class="box" style="flex:1">
      <table><thead><tr><th>Method</th><th>Status</th><th>Type</th><th>Time</th><th>URL</th></tr></thead><tbody id="net-body"></tbody></table>
    </div>
  </section>
  <section id="pane-page" class="pane">
    <div class="row">
      <input id="page-url" placeholder="https://example.com" />
      <button class="btn" id="btn-nav">Navigate</button>
      <button class="btn sec" id="btn-reload">Reload</button>
      <button class="btn sec" id="btn-shot">Screenshot</button>
    </div>
    <div class="box" id="page-out" style="flex:1"></div>
  </section>
  <section id="pane-protocol" class="pane">
    <div class="row">
      <input id="cdp-method" value="Browser.getVersion" />
      <input id="cdp-params" value="{}" />
      <button class="btn" id="btn-cdp-send">Send</button>
    </div>
    <div class="box" id="cdp-out" style="flex:1;white-space:pre-wrap"></div>
  </section>
</main>
<script>
(() => {
  const qs = new URLSearchParams(location.search);
  const wsParam = qs.get('ws') || '';
  const token = qs.get('token') || '';
  const statusEl = document.getElementById('status');
  const wsUrl = (wsParam.startsWith('ws://') ? wsParam : 'ws://' + wsParam) + (wsParam.includes('?') ? '&' : '?') + 'token=' + encodeURIComponent(token);

  let nextId = 1;
  const pending = new Map();
  let ws = null;

  function send(method, params = {}) {
    return new Promise((resolve, reject) => {
      if (!ws || ws.readyState !== 1) return reject(new Error('WebSocket not connected'));
      const id = nextId++;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
  }

  function appendLog(level, text) {
    const el = document.getElementById('console-log');
    const div = document.createElement('div');
    div.className = 'log ' + level;
    div.textContent = '[' + level + '] ' + text;
    el.appendChild(div);
    el.scrollTop = el.scrollHeight;
  }

  function appendNetRow(e) {
    const tb = document.getElementById('net-body');
    const tr = document.createElement('tr');
    tr.innerHTML = '<td></td><td></td><td></td><td></td><td></td>';
    tr.children[0].textContent = e.method || 'GET';
    tr.children[1].textContent = String(e.status ?? '');
    tr.children[2].textContent = e.type || '';
    tr.children[3].textContent = (e.durationMs != null ? e.durationMs + 'ms' : '');
    tr.children[4].textContent = e.url || '';
    tb.appendChild(tr);
  }

  function renderNode(n) {
    const wrap = document.createElement('div');
    wrap.className = 'node';
    const line = document.createElement('div');
    line.className = 'node-line';
    if (n.nodeType === 3) {
      line.textContent = JSON.stringify(n.nodeValue);
    } else {
      const tag = (n.localName || n.nodeName || '').toLowerCase();
      let attrs = '';
      if (Array.isArray(n.attributes)) {
        for (let i = 0; i < n.attributes.length; i += 2) {
          attrs += ' ' + n.attributes[i] + '="' + n.attributes[i + 1] + '"';
        }
      }
      line.textContent = '<' + tag + attrs + '>';
      line.onclick = async () => {
        try {
          await send('Overlay.highlightNode', { nodeId: n.nodeId }).catch(() => {});
          const res = await send('CSS.getComputedStyleForNode', { nodeId: n.nodeId });
          const box = document.getElementById('dom-styles');
          box.textContent = (res.computedStyle || []).slice(0, 120).map(p => p.name + ': ' + p.value).join('\n');
        } catch (err) {
          document.getElementById('dom-styles').textContent = String(err);
        }
      };
    }
    wrap.appendChild(line);
    if (Array.isArray(n.children)) {
      for (const c of n.children) wrap.appendChild(renderNode(c));
    }
    return wrap;
  }

  async function refreshDom() {
    const res = await send('DOM.getDocument', { depth: 4 });
    const tree = document.getElementById('dom-tree');
    tree.innerHTML = '';
    if (res && res.root) tree.appendChild(renderNode(res.root));
  }

  ws = new WebSocket(wsUrl);
  ws.onopen = async () => {
    try {
      const ver = await send('Browser.getVersion');
      statusEl.textContent = ver.product || 'Connected';
      await send('Runtime.enable').catch(() => {});
      await send('DOM.enable').catch(() => {});
      await send('CSS.enable').catch(() => {});
      await send('Network.enable').catch(() => {});
      await send('Page.enable').catch(() => {});
      await refreshDom().catch(() => {});
    } catch (e) {
      statusEl.textContent = 'Connected';
    }
  };
  ws.onclose = () => { statusEl.textContent = 'Disconnected'; statusEl.className = 'badge err'; };
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id != null && pending.has(msg.id)) {
      const p = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) p.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
      else p.resolve(msg.result);
      return;
    }
    if (msg.method === 'Runtime.consoleAPICalled') {
      const args = (msg.params && msg.params.args || []).map(a => a.value ?? a.description ?? '').join(' ');
      appendLog(msg.params.type || 'log', args);
    } else if (msg.method === 'Network.requestWillBeSent' && msg.params && msg.params.request) {
      appendNetRow({ method: msg.params.request.method, status: '…', type: msg.params.type || '', url: msg.params.request.url });
    } else if (msg.method) {
      const out = document.getElementById('cdp-out');
      out.textContent += '\n[event] ' + msg.method + ' ' + JSON.stringify(msg.params || {});
    }
  };

  for (const btn of document.querySelectorAll('.tab')) {
    btn.onclick = () => {
      document.querySelectorAll('.tab').forEach(b => b.classList.remove('active'));
      document.querySelectorAll('.pane').forEach(p => p.classList.remove('active'));
      btn.classList.add('active');
      document.getElementById('pane-' + btn.dataset.tab).classList.add('active');
    };
  }
  document.getElementById('btn-dom-refresh').onclick = () => refreshDom().catch(e => appendLog('error', String(e)));
  document.getElementById('btn-dom-query').onclick = async () => {
    const sel = document.getElementById('dom-sel').value.trim();
    if (!sel) return;
    const r = await send('DOM.querySelector', { nodeId: 0, selector: sel });
    if (r.nodeId) {
      await send('Overlay.highlightNode', { nodeId: r.nodeId }).catch(() => {});
      const html = await send('DOM.getOuterHTML', { nodeId: r.nodeId });
      document.getElementById('dom-styles').textContent = html.outerHTML || '';
    }
  };
  const runEval = async () => {
    const inp = document.getElementById('console-input');
    const expr = inp.value;
    if (!expr.trim()) return;
    appendLog('info', '> ' + expr);
    inp.value = '';
    try {
      const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true });
      const val = r.exceptionDetails ? r.exceptionDetails.text : (r.result && (r.result.value !== undefined ? JSON.stringify(r.result.value) : r.result.description || r.result.type));
      appendLog(r.exceptionDetails ? 'error' : 'log', String(val));
    } catch (e) { appendLog('error', String(e)); }
  };
  document.getElementById('btn-eval').onclick = runEval;
  document.getElementById('console-input').onkeydown = (e) => { if (e.key === 'Enter') runEval(); };
  document.getElementById('btn-net-refresh').onclick = async () => {
    try {
      const r = await send('Network.getEntries');
      document.getElementById('net-body').innerHTML = '';
      for (const e of (r.entries || [])) appendNetRow(e);
    } catch (e) { appendLog('error', String(e)); }
  };
  document.getElementById('btn-net-clear').onclick = () => { document.getElementById('net-body').innerHTML = ''; };
  document.getElementById('btn-nav').onclick = () => send('Page.navigate', { url: document.getElementById('page-url').value }).catch(e => appendLog('error', String(e)));
  document.getElementById('btn-reload').onclick = () => send('Page.reload', { ignoreCache: false }).catch(e => appendLog('error', String(e)));
  document.getElementById('btn-shot').onclick = async () => {
    const r = await send('Page.captureScreenshot', { format: 'png' });
    const out = document.getElementById('page-out');
    out.innerHTML = '';
    const img = document.createElement('img');
    img.className = 'shot';
    img.src = 'data:image/png;base64,' + r.data;
    out.appendChild(img);
  };
  document.getElementById('btn-cdp-send').onclick = async () => {
    const m = document.getElementById('cdp-method').value.trim();
    const p = JSON.parse(document.getElementById('cdp-params').value || '{}');
    const out = document.getElementById('cdp-out');
    try {
      const r = await send(m, p);
      out.textContent = JSON.stringify(r, null, 2);
    } catch (e) { out.textContent = 'Error: ' + e.message; }
  };
})();
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
  use super::*;
  use crate::ops::desktop::DesktopFuture;
  use crate::ops::desktop::WebViewCapabilitiesInfo;

  struct FakeCdpDesktop {
    native: bool,
  }

  impl CdpBackend for FakeCdpDesktop {
    fn webview_capabilities(&self) -> WebViewCapabilitiesInfo {
      WebViewCapabilitiesInfo {
        supported: true,
        cdp: true,
        cdp_native: self.native,
        ..Default::default()
      }
    }

    fn webview_state(&self, _webview_id: u32) -> Option<String> {
      Some(r#"{"url":"https://example.test/","title":"Example"}"#.to_string())
    }

    fn webview_navigate(
      &self,
      _webview_id: u32,
      _url: &str,
    ) -> Result<(), &'static str> {
      Ok(())
    }

    fn webview_command(&self, _webview_id: u32, _command: u32) -> bool {
      true
    }

    fn webview_evaluate(
      &self,
      _webview_id: u32,
      script: String,
    ) -> DesktopFuture<Result<String, (&'static str, String)>> {
      Box::pin(async move {
        if script.contains("nodeType") {
          Ok(
            r##"{"root":{"nodeId":1,"nodeType":9,"nodeName":"#document"}}"##
              .to_string(),
          )
        } else {
          Ok(r#"{"result":{"type":"number","value":42}}"#.to_string())
        }
      })
    }

    fn webview_capture(
      &self,
      _webview_id: u32,
      _format: u32,
      _quality: u8,
      _scale: Option<f64>,
    ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>> {
      Box::pin(async { Ok(vec![137, 80, 78, 71]) })
    }

    fn webview_print_to_pdf(
      &self,
      _webview_id: u32,
      _options_json: Option<String>,
    ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>> {
      Box::pin(async { Ok(b"%PDF-1.4".to_vec()) })
    }

    fn webview_cdp_send(
      &self,
      _webview_id: u32,
      method: &str,
      _params_json: &str,
    ) -> DesktopFuture<Result<String, (&'static str, String)>> {
      let method = method.to_string();
      Box::pin(async move { Ok(format!(r#"{{"echo":"{method}"}}"#)) })
    }

    fn webview_cdp_subscribe(
      &self,
      _webview_id: u32,
      _event_name: &str,
    ) -> Result<(), &'static str> {
      Ok(())
    }
  }

  #[test]
  fn constant_time_eq_works() {
    assert!(constant_time_eq(b"abc123", b"abc123"));
    assert!(!constant_time_eq(b"abc123", b"abc124"));
    assert!(!constant_time_eq(b"abc", b"abcd"));
  }

  #[test]
  fn ephemeral_partition_detection() {
    assert!(is_ephemeral_partition("ephemeral"));
    assert!(is_ephemeral_partition("ephemeral:private-1"));
    assert!(!is_ephemeral_partition("webview:default"));
    assert!(!is_ephemeral_partition("profile:work"));
  }

  #[tokio::test]
  async fn refuses_ephemeral_partition() {
    let view_id = 9001;
    register_webview_partition(view_id, "ephemeral:incognito");
    let api: Arc<dyn CdpBackend> = Arc::new(FakeCdpDesktop { native: false });
    let err = enable_cdp_with_backend(view_id, api).await.unwrap_err();
    assert_eq!(err.0, "not_allowed");
    unregister_webview(view_id);
  }

  #[tokio::test]
  async fn webkit_bridge_routes_core_and_rejects_unsupported() {
    let api: Arc<dyn CdpBackend> = Arc::new(FakeCdpDesktop { native: false });
    let (event_tx, _) = broadcast::channel(8);
    let ctx = ServerContext {
      webview_id: 9002,
      port: 0,
      token: "tok".to_string(),
      native: false,
      api,
      event_tx,
    };

    let ver =
      dispatch_cdp_message(r#"{"id":1,"method":"Browser.getVersion"}"#, &ctx)
        .await;
    let ver_v: Value = serde_json::from_str(&ver).unwrap();
    assert_eq!(ver_v["id"], 1);
    assert!(
      ver_v["result"]["product"]
        .as_str()
        .unwrap()
        .contains("WebKit")
    );

    let eval = dispatch_cdp_message(
      r#"{"id":2,"method":"Runtime.evaluate","params":{"expression":"40+2"}}"#,
      &ctx,
    )
    .await;
    let eval_v: Value = serde_json::from_str(&eval).unwrap();
    assert_eq!(eval_v["result"]["result"]["value"], 42);

    let dbg =
      dispatch_cdp_message(r#"{"id":3,"method":"Debugger.enable"}"#, &ctx)
        .await;
    let dbg_v: Value = serde_json::from_str(&dbg).unwrap();
    assert_eq!(dbg_v["error"]["code"], -32601);
  }

  #[tokio::test]
  async fn native_mode_forwards_directly() {
    let api: Arc<dyn CdpBackend> = Arc::new(FakeCdpDesktop { native: true });
    let (event_tx, _) = broadcast::channel(8);
    let ctx = ServerContext {
      webview_id: 9003,
      port: 0,
      token: "tok".to_string(),
      native: true,
      api,
      event_tx,
    };
    let res =
      dispatch_cdp_message(r#"{"id":7,"method":"Debugger.enable"}"#, &ctx)
        .await;
    let v: Value = serde_json::from_str(&res).unwrap();
    assert_eq!(v["id"], 7);
    assert_eq!(v["result"]["echo"], "Debugger.enable");
  }

  #[tokio::test]
  async fn http_server_enforces_token_and_serves_inspector() {
    let view_id = 9004;
    register_webview_partition(view_id, "webview:default");
    let api: Arc<dyn CdpBackend> = Arc::new(FakeCdpDesktop { native: false });
    let info = enable_cdp_with_backend(view_id, api).await.unwrap();
    assert!(info.ws_url.starts_with("ws://127.0.0.1:"));
    assert!(!info.unsupported_domains.is_empty());

    // Raw TCP check: request without token gets 401, with token gets 200.
    let host_port = info.http_url.strip_prefix("http://").unwrap();
    let mut s1 = TcpStream::connect(host_port).await.unwrap();
    use tokio::io::AsyncReadExt as _;
    use tokio::io::AsyncWriteExt as _;
    s1.write_all(b"GET /json/version HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
      .await
      .unwrap();
    let mut buf1 = String::new();
    s1.read_to_string(&mut buf1).await.unwrap();
    assert!(buf1.starts_with("HTTP/1.1 401"));

    let mut s2 = TcpStream::connect(host_port).await.unwrap();
    let req2 = format!(
      "GET /devtools/inspector.html?token={} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
      info.token
    );
    s2.write_all(req2.as_bytes()).await.unwrap();
    let mut buf2 = String::new();
    s2.read_to_string(&mut buf2).await.unwrap();
    assert!(buf2.starts_with("HTTP/1.1 200"));
    assert!(buf2.contains("Denext DevTools"));

    assert!(disable_cdp(view_id));
    unregister_webview(view_id);
  }
}
