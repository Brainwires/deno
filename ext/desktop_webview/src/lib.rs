// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use deno_core::OpState;
use deno_core::op2;
use deno_desktop_api::*;
use deno_error::JsErrorBox;

pub mod desktop_cdp;

/// `Deno.desktop.webViewCapabilities()` (laufey API 58).
#[op2]
#[serde]
fn op_desktop_webview_capabilities(
  state: &mut OpState,
) -> WebViewCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.webview_capabilities())
    .unwrap_or_default()
}

/// `WebView.setBounds()`: false for an unknown id or bounds that aren't
/// finite (DESKTOP_JS refuses those first).
#[op2(fast)]
fn op_desktop_webview_set_bounds(
  state: &mut OpState,
  #[smi] webview_id: u32,
  x: f64,
  y: f64,
  width: f64,
  height: f64,
) -> bool {
  let bounds = WebViewBoundsInfo {
    x,
    y,
    width,
    height,
  };
  webview_bounds_valid(&bounds)
    && state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .is_some_and(|api| api.webview_set_bounds(webview_id, bounds))
}

/// `WebView.setVisible()`.
#[op2(fast)]
fn op_desktop_webview_set_visible(
  state: &mut OpState,
  #[smi] webview_id: u32,
  visible: bool,
) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.webview_set_visible(webview_id, visible))
}

/// `WebView.navigate(url)`: the outcome (`not_allowed_url`, `closed`, …).
#[op2]
#[serde]
fn op_desktop_webview_navigate(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[string] url: &str,
) -> WebViewOutcome {
  if !webview_url_allowed(url) {
    return WebViewOutcome::code(WEBVIEW_NOT_ALLOWED_URL);
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_navigate(webview_id, url) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.back()` / `forward()` / `reload()` / `stop()` / `focus()`
/// (`WEBVIEW_COMMAND_*`).
#[op2(fast)]
fn op_desktop_webview_command(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[smi] command: u32,
) -> bool {
  (WEBVIEW_COMMAND_BACK..=WEBVIEW_COMMAND_BLUR).contains(&command)
    && state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .is_some_and(|api| api.webview_command(webview_id, command))
}

/// `WebView.state()`: its JSON, or null for an unknown id.
#[op2]
#[string]
fn op_desktop_webview_state(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> Option<String> {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .and_then(|api| api.webview_state(webview_id))
}

/// `WebView.evaluate(script)`: `{ ok, value }` (the result's JSON text) or
/// the error outcome (`error`, `not_serializable`, `closed`, …).
#[op2]
#[serde]
async fn op_desktop_webview_evaluate(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
  #[string] script: String,
) -> WebViewOutcome {
  if script.contains('\0') {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "the script must not contain a NUL character",
    );
  }
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_evaluate(webview_id, script).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.capture({ format, quality, scale })`: `format` 0 PNG, 1 JPEG;
/// `scale` 0 for device pixels.
#[op2]
#[serde]
async fn op_desktop_webview_capture(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
  #[smi] format: u32,
  #[smi] quality: u32,
  scale: f64,
) -> WebViewCaptureOutcome {
  let refused = |code: &str, message: String| WebViewCaptureOutcome {
    ok: false,
    data: None,
    code: Some(code.to_string()),
    message: Some(message),
  };
  let Some(scale) = webview_capture_scale(scale) else {
    return refused(
      WEBVIEW_INVALID,
      "scale must be a finite number above 0 and at most 4".to_string(),
    );
  };
  if format > 1 || quality > 100 {
    return refused(
      WEBVIEW_INVALID,
      "format must be png or jpeg, quality 0 to 100".to_string(),
    );
  }
  let Some(api) = desktop_api(&state) else {
    return refused(
      WEBVIEW_UNSUPPORTED,
      webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
    );
  };
  match api
    .webview_capture(webview_id, format, quality as u8, scale)
    .await
  {
    Ok(bytes) => WebViewCaptureOutcome {
      ok: true,
      data: Some(deno_core::ToJsBuffer::from(bytes)),
      code: None,
      message: None,
    },
    Err((code, message)) => refused(code, message),
  }
}

/// `WebView.close()`: false for an unknown id.
#[op2(fast)]
fn op_desktop_webview_close(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> bool {
  desktop_cdp::unregister_webview(webview_id);
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.webview_close(webview_id))
}

/// `WebView.setZOrder(n)`.
#[op2(fast)]
fn op_desktop_webview_set_z_order(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[smi] z_order: i32,
) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.webview_set_z_order(webview_id, z_order))
}

/// `WebView.setZoom(factor)`: false outside 0.25..5 (DESKTOP_JS refuses
/// that first) or where unsupported.
#[op2(fast)]
fn op_desktop_webview_set_zoom(
  state: &mut OpState,
  #[smi] webview_id: u32,
  factor: f64,
) -> bool {
  (WEBVIEW_ZOOM_MIN..=WEBVIEW_ZOOM_MAX).contains(&factor)
    && state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .is_some_and(|api| api.webview_set_zoom(webview_id, factor))
}

/// `WebView.getZoom()`: the zoom, or 0 for an unknown id / where
/// unsupported.
#[op2(fast)]
fn op_desktop_webview_get_zoom(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> f64 {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .and_then(|api| api.webview_zoom(webview_id))
    .unwrap_or(0.0)
}

/// `WebView.find(text, { forward, matchCase })`: false for empty text, a
/// NUL, an unknown id or where unsupported.
#[op2(fast)]
fn op_desktop_webview_find(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[string] text: &str,
  forward: bool,
  match_case: bool,
) -> bool {
  !text.is_empty()
    && !text.contains('\0')
    && state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .is_some_and(|api| {
        api.webview_find(webview_id, text, forward, match_case)
      })
}

/// `WebView.stopFind()`.
#[op2(fast)]
fn op_desktop_webview_stop_find(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.webview_stop_find(webview_id))
}

/// `WebView.openDevTools()`: the outcome (`not_allowed` when the app's
/// DevTools are off, `closed`, `unsupported`).
#[op2]
#[serde]
fn op_desktop_webview_open_devtools(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_open_devtools(webview_id) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.setForwardKeys(keys)`: false for a list
/// [`webview_forward_keys_valid`] refuses (DESKTOP_JS refuses it first), an
/// unknown id or where unsupported.
#[op2]
fn op_desktop_webview_set_forward_keys(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[serde] keys: Vec<String>,
) -> bool {
  webview_forward_keys_valid(&keys)
    && state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .is_some_and(|api| api.webview_set_forward_keys(webview_id, &keys))
}

/// `WebView.controlDownload(id, action, path?)` (laufey API 59). "save"
/// writes a file where the app says, so it needs write permission for that
/// path (a `NotCapable` error otherwise); every other refusal is a
/// `WebViewError` code.
#[op2]
#[serde]
fn op_desktop_webview_download_control(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[smi] download_id: u32,
  #[string] action: &str,
  #[string] path: Option<String>,
) -> Result<WebViewOutcome, JsErrorBox> {
  let Some(action) = WebViewDownloadAction::parse(action) else {
    return Ok(WebViewOutcome::error(
      WEBVIEW_INVALID,
      "action must be \"save\", \"saveAs\", \"cancel\", \"pause\" or \"resume\"",
    ));
  };
  let path = if action == WebViewDownloadAction::Save {
    let Some(path) = path.filter(|p| webview_download_path_valid(p)) else {
      return Ok(WebViewOutcome::error(
        WEBVIEW_INVALID,
        "\"save\" takes an absolute path",
      ));
    };
    state
      .borrow::<deno_permissions::PermissionsContainer>()
      .check_open(
        Cow::Borrowed(Path::new(&path)),
        deno_permissions::OpenAccessKind::Write,
        Some("WebView.controlDownload()"),
      )
      .map_err(JsErrorBox::from_err)?;
    Some(path)
  } else {
    None
  };
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return Ok(WebViewOutcome::code(WEBVIEW_UNSUPPORTED));
  };
  Ok(
    match api.webview_download_control(
      webview_id,
      download_id,
      action,
      path.as_deref(),
    ) {
      Ok(()) => WebViewOutcome::ok(),
      Err(code) => WebViewOutcome::error(code, webview_control_message(code)),
    },
  )
}

/// `WebView.respondToPermissionRequest(id, allow)` (laufey API 59).
#[op2]
#[serde]
fn op_desktop_webview_permission_respond(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[smi] request_id: u32,
  allow: bool,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_permission_respond(webview_id, request_id, allow) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::error(code, webview_control_message(code)),
  }
}

/// `WebView.loadFile(fileUrl, readAccessUrl)` (laufey API 69).
#[op2]
#[serde]
fn op_desktop_webview_load_file(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[string] file_url: &str,
  #[string] read_access_url: &str,
) -> WebViewOutcome {
  if !webview_file_url_allowed(file_url, read_access_url) {
    return WebViewOutcome::error(
      WEBVIEW_NOT_ALLOWED_URL,
      "fileUrl must be a valid file: URL contained within readAccessUrl",
    );
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_load_file(webview_id, file_url, read_access_url) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.securityInfo()` (laufey API 69).
#[op2]
#[serde]
async fn op_desktop_webview_security_info(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_security_info(webview_id).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.respondToCertificateError(id, allow)` (laufey API 69).
#[op2]
#[serde]
fn op_desktop_webview_cert_error_respond(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[number] request_id: u64,
  allow: bool,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_cert_error_respond(webview_id, request_id, allow) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::error(code, webview_control_message(code)),
  }
}

/// `WebView.terminate()` (laufey API 69).
#[op2]
#[serde]
fn op_desktop_webview_terminate_process(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_terminate_process(webview_id) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.processInfo()` (laufey API 69).
#[op2]
#[serde]
async fn op_desktop_webview_process_info(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_process_info(webview_id).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `Deno.desktop.setWebViewPrivacyPolicy(options)` (laufey API 69).
#[op2]
#[serde]
async fn op_desktop_webview_set_privacy_policy(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[serde] request: WebViewPrivacyPolicyRequest,
) -> WebViewOutcome {
  if let Some(partition) = &request.partition
    && !webview_partition_valid(partition)
  {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
    );
  }
  let mut obj = serde_json::Map::new();
  if let Some(v) = request.block_third_party_cookies {
    obj.insert(
      "blockThirdPartyCookies".to_string(),
      serde_json::Value::Bool(v),
    );
  }
  if let Some(v) = request.global_privacy_control {
    obj.insert(
      "globalPrivacyControl".to_string(),
      serde_json::Value::Bool(v),
    );
  }
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  let json = serde_json::Value::Object(obj).to_string();
  match api
    .webview_set_privacy_policy(request.partition, json)
    .await
  {
    Ok(()) => WebViewOutcome::ok(),
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.setInspectable(inspectable)` (laufey API 69).
#[op2]
#[serde]
fn op_desktop_webview_set_inspectable(
  state: &mut OpState,
  #[smi] webview_id: u32,
  inspectable: bool,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_set_inspectable(webview_id, inspectable) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.isInspectable()` (laufey API 69).
#[op2]
#[serde]
fn op_desktop_webview_is_inspectable(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_is_inspectable(webview_id) {
    Ok(flag) => WebViewOutcome {
      value: Some(if flag { "true" } else { "false" }.to_string()),
      ..WebViewOutcome::ok()
    },
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.printToPdf(optionsJson)` (laufey API 69).
#[op2]
#[serde]
async fn op_desktop_webview_print_to_pdf(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
  #[string] options_json: Option<String>,
) -> WebViewCaptureOutcome {
  let refused = |code: &str, message: String| WebViewCaptureOutcome {
    ok: false,
    data: None,
    code: Some(code.to_string()),
    message: Some(message),
  };
  if let Some(ref s) = options_json
    && s.contains('\0')
  {
    return refused(
      WEBVIEW_INVALID,
      "PDF options must not contain a NUL character".to_string(),
    );
  }
  let Some(api) = desktop_api(&state) else {
    return refused(
      WEBVIEW_UNSUPPORTED,
      webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
    );
  };
  match api.webview_print_to_pdf(webview_id, options_json).await {
    Ok(bytes) => WebViewCaptureOutcome {
      ok: true,
      data: Some(deno_core::ToJsBuffer::from(bytes)),
      code: None,
      message: None,
    },
    Err((code, message)) => refused(code, message),
  }
}

/// `WebView.setMuted(muted)` (laufey API 71).
#[op2]
#[serde]
fn op_desktop_webview_set_muted(
  state: &mut OpState,
  #[smi] webview_id: u32,
  muted: bool,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_set_muted(webview_id, muted) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.isMuted()` (laufey API 71).
#[op2]
#[serde]
fn op_desktop_webview_is_muted(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_is_muted(webview_id) {
    Ok(flag) => WebViewOutcome {
      value: Some(if flag { "true" } else { "false" }.to_string()),
      ..WebViewOutcome::ok()
    },
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.togglePictureInPicture()` (laufey API 71).
#[op2]
#[serde]
async fn op_desktop_webview_toggle_pip(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_toggle_pip(webview_id).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.mediaState()` (laufey API 71).
#[op2]
#[serde]
async fn op_desktop_webview_get_media_state(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_get_media_state(webview_id).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.enableCdp()` (laufey API 71): starts a local loopback token-gated
/// CDP server for `webview_id` (refused on private/ephemeral partitions).
#[op2]
#[serde]
async fn op_desktop_webview_enable_cdp(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match desktop_cdp::enable_cdp(webview_id, api).await {
    Ok(info) => WebViewOutcome {
      value: Some(
        serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_string()),
      ),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.disableCdp()` (laufey API 71): stops the local CDP server for
/// `webview_id`.
#[op2(fast)]
fn op_desktop_webview_disable_cdp(#[smi] webview_id: u32) -> bool {
  desktop_cdp::disable_cdp(webview_id)
}

/// `Deno.desktop.loadWebViewExtension(partition, path)` (laufey API 71).
#[op2]
#[serde]
async fn op_desktop_webview_extension_load(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] partition: Option<String>,
  #[string] path: String,
) -> WebViewOutcome {
  if path.is_empty() || path.contains('\0') {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "extension path must be a non-empty string without NUL bytes",
    );
  }
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_extension_load(partition, path).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `Deno.desktop.listWebViewExtensions(partition)` (laufey API 71).
#[op2]
#[serde]
async fn op_desktop_webview_extension_list(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] partition: Option<String>,
) -> WebViewOutcome {
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_extension_list(partition).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `Deno.desktop.setWebViewExtensionEnabled(partition, id, enabled)` (API 71).
#[op2]
#[serde]
async fn op_desktop_webview_extension_set_enabled(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] partition: Option<String>,
  #[string] extension_id: String,
  enabled: bool,
) -> WebViewOutcome {
  if extension_id.is_empty() || extension_id.contains('\0') {
    return WebViewOutcome::error(WEBVIEW_INVALID, "invalid extension id");
  }
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api
    .webview_extension_set_enabled(partition, extension_id, enabled)
    .await
  {
    Ok(()) => WebViewOutcome::ok(),
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `Deno.desktop.removeWebViewExtension(partition, id)` (laufey API 71).
#[op2]
#[serde]
async fn op_desktop_webview_extension_remove(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] partition: Option<String>,
  #[string] extension_id: String,
) -> WebViewOutcome {
  if extension_id.is_empty() || extension_id.contains('\0') {
    return WebViewOutcome::error(WEBVIEW_INVALID, "invalid extension id");
  }
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_extension_remove(partition, extension_id).await {
    Ok(()) => WebViewOutcome::ok(),
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `Deno.desktop.openWebViewExtensionPopup(partition, id, viewId)` (API 71).
#[op2]
#[serde]
fn op_desktop_webview_extension_open_popup(
  state: &mut OpState,
  #[string] partition: Option<String>,
  #[string] extension_id: &str,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  if extension_id.is_empty() || extension_id.contains('\0') {
    return WebViewOutcome::error(WEBVIEW_INVALID, "invalid extension id");
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_extension_open_popup(partition, extension_id, webview_id) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `Deno.desktop.respondWebViewExtensionPermission(requestId, allow)` (API 71).
#[op2]
#[serde]
fn op_desktop_webview_extension_respond_permission(
  state: &mut OpState,
  #[number] request_id: u64,
  allow: bool,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_extension_respond_permission(request_id, allow) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.setSuspended(suspended)` (laufey API 72).
#[op2]
#[serde]
async fn op_desktop_webview_set_suspended(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
  suspended: bool,
) -> WebViewOutcome {
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_set_suspended(webview_id, suspended).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.isSuspended()` (laufey API 72).
#[op2]
#[serde]
fn op_desktop_webview_is_suspended(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_is_suspended(webview_id) {
    Ok(v) => WebViewOutcome {
      value: Some(if v { "true" } else { "false" }.to_string()),
      ..WebViewOutcome::ok()
    },
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.capture({ fullPage, clip, ... })` (laufey API 72).
#[op2]
#[serde]
async fn op_desktop_webview_capture_ex(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] webview_id: u32,
  #[string] options_json: String,
) -> WebViewCaptureOutcome {
  let refused = |code: &str, message: String| WebViewCaptureOutcome {
    ok: false,
    data: None,
    code: Some(code.to_string()),
    message: Some(message),
  };
  if options_json.contains('\0') {
    return refused(
      WEBVIEW_INVALID,
      "capture options must not contain NUL bytes".to_string(),
    );
  }
  let Some(api) = desktop_api(&state) else {
    return refused(
      WEBVIEW_UNSUPPORTED,
      webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
    );
  };
  match api.webview_capture_ex(webview_id, &options_json).await {
    Ok(bytes) => WebViewCaptureOutcome {
      ok: true,
      data: Some(deno_core::ToJsBuffer::from(bytes)),
      code: None,
      message: None,
    },
    Err((code, message)) => refused(code, message),
  }
}

/// `Deno.desktop.listWebViewCookies(partition?, domain?)` (laufey API 72).
#[op2]
#[serde]
async fn op_desktop_webview_list_cookies(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] partition: Option<String>,
  #[string] domain: Option<String>,
) -> WebViewOutcome {
  if partition.as_deref().is_some_and(|p| p.contains('\0'))
    || domain.as_deref().is_some_and(|d| d.contains('\0'))
  {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "partition and domain must not contain NUL bytes",
    );
  }
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_list_cookies(partition, domain).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `Deno.desktop.deleteWebViewCookie(partition, cookie)` (laufey API 72).
#[op2]
#[serde]
async fn op_desktop_webview_delete_cookie(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] partition: Option<String>,
  #[string] cookie_json: String,
) -> WebViewOutcome {
  if partition.as_deref().is_some_and(|p| p.contains('\0'))
    || cookie_json.is_empty()
    || cookie_json.contains('\0')
  {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "invalid partition or cookie descriptor",
    );
  }
  let Some(api) = desktop_api(&state) else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_delete_cookie(partition, cookie_json).await {
    Ok(json) => WebViewOutcome {
      value: Some(json),
      ..WebViewOutcome::ok()
    },
    Err((code, message)) => WebViewOutcome::error(code, message),
  }
}

/// `WebView.setNowPlaying(metadata)` (laufey API 72).
#[op2]
#[serde]
fn op_desktop_webview_set_now_playing(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[string] metadata_json: Option<String>,
) -> WebViewOutcome {
  if metadata_json.as_deref().is_some_and(|m| m.contains('\0')) {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "now-playing metadata must not contain NUL bytes",
    );
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_set_now_playing(webview_id, metadata_json.as_deref()) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.pauseAllMediaPlayback()` (laufey API 73).
#[op2]
#[serde]
fn op_desktop_webview_pause_all_media_playback(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_pause_all_media_playback(webview_id) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.setMediaPlaybackSuspended(suspended)` (laufey API 73).
#[op2]
#[serde]
fn op_desktop_webview_set_media_playback_suspended(
  state: &mut OpState,
  #[smi] webview_id: u32,
  suspended: bool,
) -> WebViewOutcome {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_set_media_playback_suspended(webview_id, suspended) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `WebView.downloadURL(url, options?)` (laufey API 74): initiate a
/// programmatic download of `url` through `webview_id`'s download pipeline.
#[op2]
#[serde]
fn op_desktop_webview_download_url(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[string] url: &str,
  #[string] options_json: Option<String>,
) -> WebViewOutcome {
  if !webview_url_allowed(url) {
    return WebViewOutcome::code(WEBVIEW_NOT_ALLOWED_URL);
  }
  if options_json.as_deref().is_some_and(|s| s.contains('\0')) {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "download options must not contain NUL bytes",
    );
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code(WEBVIEW_UNSUPPORTED);
  };
  match api.webview_download_url(webview_id, url, options_json.as_deref()) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `Deno.desktop.setWebAuthnProvider(handler | null, flags)` (laufey API
/// 63): become (`enabled`) or stop being the provider; `false` where the
/// backend has no hook. The handler itself stays in DESKTOP_JS, which
/// answers each [`DesktopEvent::WebAuthnRequest`] through
/// `op_desktop_webauthn_provider_respond`.
#[op2(fast)]
fn op_desktop_set_webauthn_provider(
  state: &mut OpState,
  enabled: bool,
  platform: bool,
  conditional: bool,
) -> bool {
  let flags = enabled.then_some(WebAuthnProviderFlagsInfo {
    platform,
    conditional,
  });
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.set_webauthn_provider(flags))
}

/// Answer a reported WebAuthn ceremony once (laufey API 63); `false` when
/// it is not waiting (answered, cancelled, unknown) or the document is
/// refused.
#[op2(fast)]
fn op_desktop_webauthn_provider_respond(
  state: &mut OpState,
  #[number] request_id: u64,
  #[string] response_json: &str,
) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.webauthn_provider_respond(request_id, response_json))
}

/// `Deno.desktop.clearBrowsingData(options)` (laufey API 65): the kinds
/// the engine left as they are, or the error outcome (`invalid`,
/// `unsupported`, `failed`), never an exception. The request is checked
/// here first ([`ClearBrowsingDataRequest::check`]), so bad arguments never
/// reach the engine. No permission beyond the other web view calls: it
/// touches only the app's own web view partitions.
#[op2]
#[serde]
async fn op_desktop_webview_clear_data(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[serde] request: ClearBrowsingDataRequest,
) -> ClearBrowsingDataOutcome {
  let (kinds, since_ms) = match request.check() {
    Ok(checked) => checked,
    Err(message) => {
      return ClearBrowsingDataOutcome::error(WEBVIEW_INVALID, message);
    }
  };
  let Some(api) = desktop_api(&state) else {
    return ClearBrowsingDataOutcome::error(
      WEBVIEW_UNSUPPORTED,
      webview_error_message(WEBVIEW_UNSUPPORTED),
    );
  };
  match api
    .webview_clear_data(request.partition, kinds, since_ms)
    .await
  {
    Ok((unsupported, reason)) => {
      ClearBrowsingDataOutcome::cleared(unsupported & kinds, reason)
    }
    Err((code, message)) => ClearBrowsingDataOutcome::error(code, message),
  }
}

/// `Deno.desktop.defaultBrowser.status()` (laufey API 65): the result and
/// laufey's status document, read on the blocking pool (it may take a few
/// seconds). Needs unscoped `--allow-sys` (`NotCapable` otherwise), checked
/// before anything else, in and outside a desktop app: the app learns which
/// browser the user chose.
#[op2]
#[serde]
async fn op_desktop_default_browser_status(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<DefaultBrowserOutcome, deno_error::JsErrorBox> {
  check_desktop_integration(&state.borrow())?;
  let Some(api) = desktop_api(&state) else {
    return Ok(
      (
        DefaultBrowserResult::NotSupported,
        DEFAULT_BROWSER_UNSUPPORTED_STATUS.to_string(),
      )
        .into(),
    );
  };
  deno_core::unsync::spawn_blocking(move || api.default_browser_status())
    .await
    .map(DefaultBrowserOutcome::from)
    .map_err(|_| {
      deno_error::JsErrorBox::generic("the default browser query failed")
    })
}

/// `Deno.desktop.defaultBrowser.set()` (laufey API 65): asks the OS (macOS
/// confirms with the user, Windows opens Settings, Linux runs
/// `xdg-settings`) and resolves once it answered. Needs unscoped
/// `--allow-sys` (`NotCapable` otherwise), checked before anything else: it
/// changes a setting of the user's outside the app.
#[op2]
#[serde]
async fn op_desktop_set_default_browser(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<DefaultBrowserOutcome, deno_error::JsErrorBox> {
  check_desktop_integration(&state.borrow())?;
  let Some(api) = desktop_api(&state) else {
    return Ok(
      (
        DefaultBrowserResult::NotSupported,
        DEFAULT_BROWSER_UNSUPPORTED_STATUS.to_string(),
      )
        .into(),
    );
  };
  Ok(api.set_default_browser().await.into())
}

/// `Deno.desktop.contentRules.actions()` (laufey API 66): the rule actions
/// this engine enforces, by name (none outside a desktop app).
#[op2]
#[serde]
fn op_desktop_content_rule_actions(state: &mut OpState) -> Vec<&'static str> {
  let mask = state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.content_rule_actions())
    .unwrap_or(0);
  content_rule_action_names(mask)
}

/// `Deno.desktop.contentRules.compile(identifier, json)` (laufey API 66):
/// installed (with the actions this engine does not enforce) or the error
/// outcome (`invalid` with the rule's index, `limit`, `unsupported`,
/// `failed`), never an exception. The identifier and the size are checked
/// here first, so they never reach the engine; the rules themselves are
/// laufey's to check. No permission beyond the other web view calls: the
/// lists act only on the app's own web views. The list is never logged.
#[op2]
#[serde]
async fn op_desktop_content_rules_compile(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] identifier: String,
  #[string] json: String,
) -> ContentRulesOutcome {
  if !content_rules_identifier_valid(&identifier) {
    return ContentRulesOutcome::error(
      WEBVIEW_INVALID,
      CONTENT_RULES_IDENTIFIER_MESSAGE,
    );
  }
  if json.len() > CONTENT_RULES_MAX_JSON_BYTES || json.contains('\0') {
    return ContentRulesOutcome::error(
      WEBVIEW_INVALID,
      "a content rule list must be at most 32 MiB of JSON",
    );
  }
  let Some(api) = desktop_api(&state) else {
    return ContentRulesOutcome::error(
      WEBVIEW_UNSUPPORTED,
      content_rules_error_message(WEBVIEW_UNSUPPORTED),
    );
  };
  match api.content_rules_add(identifier, json).await {
    Ok(unenforced) => ContentRulesOutcome::compiled(unenforced),
    Err(failure) => ContentRulesOutcome::failure(failure),
  }
}

/// `Deno.desktop.contentRules.remove(identifier)` (laufey API 66): removed,
/// or the error outcome (`invalid`: no list of that name).
#[op2]
#[serde]
async fn op_desktop_content_rules_remove(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] identifier: String,
) -> ContentRulesOutcome {
  if !content_rules_identifier_valid(&identifier) {
    return ContentRulesOutcome::error(
      WEBVIEW_INVALID,
      CONTENT_RULES_IDENTIFIER_MESSAGE,
    );
  }
  let Some(api) = desktop_api(&state) else {
    return ContentRulesOutcome::error(
      WEBVIEW_UNSUPPORTED,
      content_rules_error_message(WEBVIEW_UNSUPPORTED),
    );
  };
  match api.content_rules_remove(identifier).await {
    Ok(_) => ContentRulesOutcome::removed(),
    Err(failure) => ContentRulesOutcome::failure(failure),
  }
}

/// `Deno.desktop.contentRules.set(webviewId, identifiers | null)` (laufey
/// API 66): `null` makes the view follow its partition's lists again.
#[op2]
#[serde]
fn op_desktop_content_rules_set(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[serde] identifiers: Option<Vec<String>>,
) -> WebViewOutcome {
  if let Some(identifiers) = &identifiers
    && let Err(message) = content_rules_identifiers_check(identifiers)
  {
    return WebViewOutcome::error(WEBVIEW_INVALID, message);
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return content_rules_outcome(Err(WEBVIEW_UNSUPPORTED));
  };
  content_rules_outcome(
    api.content_rules_set(webview_id, identifiers.as_deref()),
  )
}

/// `Deno.desktop.contentRules.setForPartition(partition, identifiers)`
/// (laufey API 66): the lists the partition's views apply when they have
/// none of their own.
#[op2]
#[serde]
fn op_desktop_content_rules_set_partition(
  state: &mut OpState,
  #[string] partition: &str,
  #[serde] identifiers: Vec<String>,
) -> WebViewOutcome {
  if !webview_partition_valid(partition) {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
    );
  }
  if let Err(message) = content_rules_identifiers_check(&identifiers) {
    return WebViewOutcome::error(WEBVIEW_INVALID, message);
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return content_rules_outcome(Err(WEBVIEW_UNSUPPORTED));
  };
  content_rules_outcome(
    api.content_rules_set_partition(partition, &identifiers),
  )
}

/// `Deno.desktop.contentRules.allowSites(webviewId, hosts)` (laufey API 66):
/// the sites on whose pages none of the view's lists act.
#[op2]
#[serde]
fn op_desktop_content_rules_allow_sites(
  state: &mut OpState,
  #[smi] webview_id: u32,
  #[serde] hosts: Vec<String>,
) -> WebViewOutcome {
  if let Err(message) = content_rules_hosts_check(&hosts) {
    return WebViewOutcome::error(WEBVIEW_INVALID, message);
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return content_rules_outcome(Err(WEBVIEW_UNSUPPORTED));
  };
  content_rules_outcome(api.content_rules_allow_sites(webview_id, &hosts))
}

/// `Deno.desktop.contentRules.blockedCount(webviewId)` (laufey API 66): the
/// count, or -1 (DESKTOP_JS's `null`) for an unknown view and where the
/// engine can't count.
#[op2(fast)]
fn op_desktop_content_rules_blocked_count(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> f64 {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .and_then(|api| api.content_blocked_count(webview_id))
    .map_or(-1.0, |count| count as f64)
}

/// `Deno.desktop.autofillCapabilities()` (laufey API 67).
#[op2]
#[serde]
fn op_desktop_autofill_capabilities(
  state: &mut OpState,
) -> AutofillCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.autofill_capabilities())
    .unwrap_or_default()
}

/// `Deno.desktop.setAutofillHandler(handler | null)` (laufey API 67):
/// receive (`enabled`) or stop receiving autofill events; `false` where the
/// backend has no hook. The handler itself stays in DESKTOP_JS, which
/// answers each [`DesktopEvent::Autofill`] through
/// `op_desktop_autofill_respond`.
#[op2(fast)]
fn op_desktop_set_autofill_handler(state: &mut OpState, enabled: bool) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.set_autofill_handler(enabled))
}

/// Answer an autofill event at most once (laufey API 67): `"ok"`,
/// `"invalid"` (not waiting, or a malformed answer), `"not_allowed"` (an
/// answer the event can't take; it still waits) or `"unsupported"`. The
/// answer is never logged: a fill carries the values.
#[op2]
#[string]
fn op_desktop_autofill_respond(
  state: &mut OpState,
  #[number] event_id: u64,
  #[string] answer_json: &str,
) -> String {
  let status = if answer_json.len() > AUTOFILL_ANSWER_MAX_BYTES {
    AutofillRespondStatus::Invalid
  } else {
    state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .map_or(AutofillRespondStatus::Unsupported, |api| {
        api.autofill_respond(event_id, answer_json)
      })
  };
  status.as_str().to_string()
}

/// `Deno.desktop.fedcmCapabilities()` (laufey API 68).
#[op2]
#[serde]
fn op_desktop_fedcm_capabilities(state: &mut OpState) -> FedcmCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.fedcm_capabilities())
    .unwrap_or_default()
}

/// `Deno.desktop.setFedcmHandler(handler | null)` (laufey API 68): receive
/// (`enabled`) or stop receiving FedCM requests; `false` where the backend
/// has no FedCM. The handler itself stays in DESKTOP_JS, which answers each
/// [`DesktopEvent::FedcmRequest`] through `op_desktop_fedcm_respond`.
#[op2(fast)]
fn op_desktop_set_fedcm_handler(state: &mut OpState, enabled: bool) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.set_fedcm_handler(enabled))
}

/// Answer a FedCM request (laufey API 68); `false` when it is not waiting
/// (answered, cancelled, unknown), the answer is one it doesn't take (it
/// still waits), or there is no FedCM. The answer is never logged: it
/// names the account the user picked.
#[op2(fast)]
fn op_desktop_fedcm_respond(
  state: &mut OpState,
  #[number] request_id: u64,
  #[string] answer_json: &str,
) -> bool {
  answer_json.len() <= FEDCM_ANSWER_MAX_BYTES
    && state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .is_some_and(|api| api.fedcm_respond(request_id, answer_json))
}

fn desktop_authenticator(
  state: &std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<Arc<dyn DesktopAuthenticator>> {
  state
    .borrow()
    .try_borrow::<Arc<dyn DesktopAuthenticator>>()
    .cloned()
}

/// `Deno.desktop.authenticator.capabilities()` (laufey API 64): asks the OS
/// on the blocking pool (it may take a few seconds).
#[op2]
#[serde]
async fn op_desktop_authenticator_capabilities(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<AuthenticatorCapabilitiesInfo, deno_error::JsErrorBox> {
  let Some(authenticator) = desktop_authenticator(&state) else {
    return Ok(AuthenticatorCapabilitiesInfo::none());
  };
  deno_core::unsync::spawn_blocking(move || authenticator.capabilities())
    .await
    .map_err(|_| {
      deno_error::JsErrorBox::generic(
        "the platform authenticator capability query failed",
      )
    })
}

/// `Deno.desktop.authenticator.verifyUser()` (laufey API 64): the result's
/// name and the reason, never an exception (the JS side validates the
/// argument types). The
/// call blocks on the user for up to the timeout, so it runs on the
/// blocking pool. `polkit_action` `""` is none.
#[op2]
#[serde]
async fn op_desktop_authenticator_verify_user(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] window_id: u32,
  #[string] prompt: String,
  #[string] polkit_action: String,
  #[smi] timeout_ms: u32,
) -> UserVerificationInfo {
  let Some(authenticator) = desktop_authenticator(&state) else {
    return UserVerificationInfo::new(
      UserVerificationResult::Unavailable,
      Some("this backend has no platform authenticator".to_string()),
    );
  };
  if prompt.is_empty() {
    // laufey refuses an empty reason as bad input; say so without the OS.
    return UserVerificationInfo::new(
      UserVerificationResult::Failed,
      Some("the prompt is empty".to_string()),
    );
  }
  let (result, reason) = deno_core::unsync::spawn_blocking(move || {
    let action = (!polkit_action.is_empty()).then_some(&*polkit_action);
    authenticator.verify_user(window_id, &prompt, action, timeout_ms)
  })
  .await
  .unwrap_or((UserVerificationResult::Failed, None));
  UserVerificationInfo::new(result, reason)
}

/// `Deno.desktop.authenticator.keys.create / sign / get / delete / list`
/// (laufey API 64): the outcome, never an exception (DESKTOP_JS turns a
/// status into the typed error). Each call blocks (the OS facility; `sign`
/// also on the user), so it runs on the blocking pool. The request is
/// checked here first ([`AuthenticatorKeyRequest::check`]), so bad
/// arguments never reach the OS.
#[op2]
#[serde]
async fn op_desktop_authenticator_key(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[serde] request: AuthenticatorKeyRequest,
) -> AuthenticatorKeyResultInfo {
  let failure = |error: AuthenticatorKeyError| {
    AuthenticatorKeyResultInfo::from(Err::<Option<String>, _>(error))
  };
  if let Err(why) = request.check() {
    return failure(AuthenticatorKeyError::Failed(why));
  }
  let Some(authenticator) = desktop_authenticator(&state) else {
    return failure(AuthenticatorKeyError::NotSupported);
  };
  match deno_core::unsync::spawn_blocking(move || authenticator.key(&request))
    .await
  {
    Ok(result) => result.into(),
    Err(_join) => failure(AuthenticatorKeyError::Failed(
      "the key call failed".to_string(),
    )),
  }
}

/// `WebView.print()`: the OS print dialog; false where unsupported.
#[op2(fast)]
fn op_desktop_webview_print(
  state: &mut OpState,
  #[smi] webview_id: u32,
) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.webview_print(webview_id))
}

deno_core::extension!(
  deno_desktop_webview,
  ops = [
    op_desktop_webview_capabilities,
    op_desktop_webview_set_bounds,
    op_desktop_webview_set_visible,
    op_desktop_webview_navigate,
    op_desktop_webview_command,
    op_desktop_webview_state,
    op_desktop_webview_evaluate,
    op_desktop_webview_capture,
    op_desktop_webview_close,
    op_desktop_webview_set_z_order,
    op_desktop_webview_set_zoom,
    op_desktop_webview_get_zoom,
    op_desktop_webview_find,
    op_desktop_webview_stop_find,
    op_desktop_webview_open_devtools,
    op_desktop_webview_print,
    op_desktop_webview_set_forward_keys,
    op_desktop_webview_download_control,
    op_desktop_webview_permission_respond,
    op_desktop_webview_load_file,
    op_desktop_webview_security_info,
    op_desktop_webview_cert_error_respond,
    op_desktop_webview_terminate_process,
    op_desktop_webview_process_info,
    op_desktop_webview_set_privacy_policy,
    op_desktop_webview_set_inspectable,
    op_desktop_webview_is_inspectable,
    op_desktop_webview_print_to_pdf,
    op_desktop_webview_set_muted,
    op_desktop_webview_is_muted,
    op_desktop_webview_toggle_pip,
    op_desktop_webview_get_media_state,
    op_desktop_webview_enable_cdp,
    op_desktop_webview_disable_cdp,
    op_desktop_webview_extension_load,
    op_desktop_webview_extension_list,
    op_desktop_webview_extension_set_enabled,
    op_desktop_webview_extension_remove,
    op_desktop_webview_extension_open_popup,
    op_desktop_webview_extension_respond_permission,
    op_desktop_webview_set_suspended,
    op_desktop_webview_is_suspended,
    op_desktop_webview_capture_ex,
    op_desktop_webview_list_cookies,
    op_desktop_webview_delete_cookie,
    op_desktop_webview_set_now_playing,
    op_desktop_webview_pause_all_media_playback,
    op_desktop_webview_set_media_playback_suspended,
    op_desktop_webview_download_url,
    op_desktop_set_webauthn_provider,
    op_desktop_webauthn_provider_respond,
    op_desktop_authenticator_capabilities,
    op_desktop_authenticator_verify_user,
    op_desktop_authenticator_key,
    op_desktop_webview_clear_data,
    op_desktop_default_browser_status,
    op_desktop_set_default_browser,
    op_desktop_content_rule_actions,
    op_desktop_content_rules_compile,
    op_desktop_content_rules_remove,
    op_desktop_content_rules_set,
    op_desktop_content_rules_set_partition,
    op_desktop_content_rules_allow_sites,
    op_desktop_content_rules_blocked_count,
    op_desktop_autofill_capabilities,
    op_desktop_set_autofill_handler,
    op_desktop_autofill_respond,
    op_desktop_fedcm_capabilities,
    op_desktop_set_fedcm_handler,
    op_desktop_fedcm_respond,
  ],
);
