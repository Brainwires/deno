// Copyright 2018-2026 the Deno authors. MIT license.

//! Desktop runtime for Deno (libdenort).
//!
//! This is a cdylib that exports the Laufey C ABI (laufey_runtime_init,
//! laufey_runtime_start, laufey_runtime_shutdown) and boots the full Deno
//! standalone runtime. A Laufey backend (CEF, WebView) loads this
//! shared library and provides the browser/window layer.
//!
//! The user's code uses `Deno.serve()` or `export default { fetch }`
//! to serve an HTTP app. The desktop runtime starts it on an in-process
//! memory channel and navigates the webview to the app's stable origin
//! (`desktop.app.origin` in deno.json or an embedded `.deno-desktop/app.json`,
//! `app://localhost` by default — see [`app_origin`]), whose
//! requests are bridged into that channel by [`scheme_bridge`] — there is no
//! TCP loopback for HTTP.

mod app_origin;
mod dev_switches;
mod kernel_start;
mod napi_host_exports;
mod scheme_bridge;
mod scheme_registration;
mod worker_launch;

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::HashSet;
use std::env;
// Only used by the unix-only `apply_pending_update`; gated to avoid an unused
// import on other platforms.
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use deno_core::anyhow::Context;
use deno_core::anyhow::bail;
use deno_core::error::AnyError;
use deno_core::v8;
use deno_lib::standalone::app_id::LAUFEY_APP_ID_ENV;
use deno_lib::standalone::app_origin::AppOrigin;
use deno_lib::util::result::js_error_downcast_ref;
use deno_lib::version::otel_runtime_config;
use deno_runtime::fmt_errors::format_js_error;
use deno_terminal::colors;
use denort::desktop::DesktopApi;
use denort::run::RunOptions;

/// Compile-time check: the laufey crate we're linking against must use the
/// same C ABI version as the prebuilt backend we ship. If laufey bumps
/// `LAUFEY_API_VERSION` without our side updating, `init_api` would reject the
/// backend at startup with `-2`. Catching the mismatch at `cargo build` time
/// makes the failure mode obvious instead of "the desktop app silently won't
/// launch".
const _: () = assert!(
  laufey::LAUFEY_API_VERSION == 74,
  "LAUFEY_API_VERSION mismatch: update this assert and the prebuilt backend release pin in cli/tools/desktop.rs when laufey bumps its API version",
);

/// `Deno.desktop.passkeys` over laufey's native passkeys (API 37): the
/// options and the envelope pass through unchanged (laufey parses the
/// options strictly; see laufey's docs/passkeys.md).
struct LaufeyPasskeys;

impl deno_runtime::ops::desktop::DesktopPasskeys for LaufeyPasskeys {
  fn capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::PasskeyCapabilitiesInfo {
    let caps = laufey::passkey_capabilities();
    deno_runtime::ops::desktop::PasskeyCapabilitiesInfo {
      platform_authenticator: caps.platform_authenticator,
      security_keys: caps.security_keys,
    }
  }

  fn request(
    &self,
    create: bool,
    window_id: u32,
    options_json: String,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
    if create {
      Box::pin(laufey::passkey_create(window_id, &options_json))
    } else {
      Box::pin(laufey::passkey_get(window_id, &options_json))
    }
  }
}

/// The badge laufey sets for `Dock.setBadge`'s text: "" (from `null`,
/// `undefined` or "") clears it (laufey passes NULL to the backend).
fn laufey_dock_badge(text: &str) -> Option<&str> {
  if text.is_empty() { None } else { Some(text) }
}

/// laufey's mode for `Dock.setProgress`'s (laufey API 61).
fn laufey_dock_progress_mode(
  mode: deno_runtime::ops::desktop::DockProgressMode,
) -> laufey::DockProgressMode {
  use deno_runtime::ops::desktop::DockProgressMode as Mode;
  match mode {
    Mode::Normal => laufey::DockProgressMode::Normal,
    Mode::Indeterminate => laufey::DockProgressMode::Indeterminate,
    Mode::Error => laufey::DockProgressMode::Error,
    Mode::Paused => laufey::DockProgressMode::Paused,
  }
}

/// `Deno.desktop.authSession` over laufey's auth sessions (API 42):
/// `ASWebAuthenticationSession` on macOS, not_supported elsewhere (RFC 8252:
/// the system browser). See laufey's docs/auth-session.md.
struct LaufeyAuthSession;

impl deno_runtime::ops::desktop::DesktopAuthSession for LaufeyAuthSession {
  fn capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::AuthSessionCapabilitiesInfo {
    let caps = laufey::auth_session_capabilities();
    deno_runtime::ops::desktop::AuthSessionCapabilitiesInfo {
      supported: caps.supported,
      ephemeral: caps.ephemeral,
      https_callback: caps.https_callback,
    }
  }

  fn start(
    &self,
    window_id: u32,
    url: String,
    callback: String,
    ephemeral: bool,
  ) -> std::pin::Pin<
    Box<
      dyn std::future::Future<
          Output = deno_runtime::ops::desktop::AuthSessionOutcome,
        > + Send,
    >,
  > {
    use deno_runtime::ops::desktop::AuthSessionOutcome;
    let pending =
      laufey::auth_session_start(window_id, &url, &callback, ephemeral);
    Box::pin(async move {
      match pending.await {
        Ok(url) => AuthSessionOutcome::success(url),
        Err(e) => AuthSessionOutcome::error(e.kind.code(), e.message),
      }
    })
  }

  fn cancel(&self) -> bool {
    // API 43: the session's start() future resolves Cancelled, once.
    laufey::auth_session_cancel()
  }
}

/// `Deno.desktop.authenticator` over laufey's platform authenticator (API
/// 64): the OS verifying the user and P-256 keys the OS holds (macOS:
/// LocalAuthentication and the Secure Enclave, else Keychain software keys;
/// Windows: Windows Hello and NCrypt, the TPM else the Software Key Storage
/// Provider; Linux: polkit and software keys sealed in the Secret Service).
/// Every call blocks and runs on the runtime's blocking pool (the ops put it
/// there), never on laufey's UI thread. Key documents, signatures and data
/// are laufey's own base64url JSON, passed through; nothing of them is
/// logged. See laufey's docs/webviews.md ("Being the authenticator").
struct LaufeyAuthenticator;

/// The verification's own timeout as laufey applies it (0: 120 s, at most
/// 600 s), for the wait on its callback.
fn user_verification_wait(timeout_ms: u32) -> std::time::Duration {
  let ms = match timeout_ms {
    0 => 120_000,
    ms => ms.min(600_000),
  };
  std::time::Duration::from_millis(u64::from(ms))
}

fn user_verification_result(
  result: laufey::UserVerification,
) -> deno_runtime::ops::desktop::UserVerificationResult {
  use deno_runtime::ops::desktop::UserVerificationResult as R;
  match result {
    laufey::UserVerification::Verified => R::Verified,
    laufey::UserVerification::Cancelled => R::Cancelled,
    laufey::UserVerification::Unavailable => R::Unavailable,
    laufey::UserVerification::Failed => R::Failed,
  }
}

fn authenticator_key_error(
  error: laufey::KeyError,
) -> deno_runtime::ops::desktop::AuthenticatorKeyError {
  use deno_runtime::ops::desktop::AuthenticatorKeyError as E;
  match error {
    laufey::KeyError::NotSupported => E::NotSupported,
    laufey::KeyError::NotFound(r) => E::NotFound(r),
    laufey::KeyError::Unavailable(r) => E::Unavailable(r),
    laufey::KeyError::Failed(r) => E::Failed(r),
    laufey::KeyError::Cancelled(r) => E::Cancelled(r),
    laufey::KeyError::Exists(r) => E::Exists(r),
  }
}

impl deno_runtime::ops::desktop::DesktopAuthenticator for LaufeyAuthenticator {
  fn capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::AuthenticatorCapabilitiesInfo {
    use deno_runtime::ops::desktop::AuthenticatorCapabilitiesInfo as Info;
    match laufey::authenticator_capabilities() {
      Some((caps, reason)) => Info {
        user_verification: caps.user_verification(),
        keys: caps.keys(),
        secure_enclave: caps.secure_enclave_keys(),
        tpm: caps.tpm_keys(),
        bound_user_verification: caps.bound_user_verification(),
        reason,
      },
      None => Info::none(),
    }
  }

  fn verify_user(
    &self,
    window_id: u32,
    prompt: &str,
    polkit_action: Option<&str>,
    timeout_ms: u32,
  ) -> (
    deno_runtime::ops::desktop::UserVerificationResult,
    Option<String>,
  ) {
    use deno_runtime::ops::desktop::UserVerificationResult as R;
    // laufey answers exactly once, on any thread, within its own timeout
    // (dismissing the prompt): wait for it here, on the blocking pool. The
    // margin past that timeout only guards this thread against a backend
    // that never answers.
    let (tx, rx) = std::sync::mpsc::channel();
    laufey::verify_user(
      window_id,
      prompt,
      polkit_action,
      std::time::Duration::from_millis(u64::from(timeout_ms)),
      move |outcome| {
        let _ = tx.send(outcome);
      },
    );
    let wait =
      user_verification_wait(timeout_ms) + std::time::Duration::from_secs(30);
    match rx.recv_timeout(wait) {
      Ok(outcome) => (user_verification_result(outcome.result), outcome.reason),
      Err(_) => (
        R::Failed,
        Some("the platform authenticator never answered".to_string()),
      ),
    }
  }

  fn key(
    &self,
    request: &deno_runtime::ops::desktop::AuthenticatorKeyRequest,
  ) -> Result<Option<String>, deno_runtime::ops::desktop::AuthenticatorKeyError>
  {
    let result = match request.op.as_str() {
      "create" => laufey::key_create(
        &request.tag,
        laufey::KeyFlags {
          require_user_verification: request.require_user_verification,
          hardware_only: request.hardware_only,
        },
      )
      .map(Some),
      "sign" => laufey::key_sign(
        request.window_id,
        &request.tag,
        &request.data,
        if request.raw_signature() {
          laufey::SignatureFormat::Raw
        } else {
          laufey::SignatureFormat::Der
        },
        &request.prompt,
        request.polkit_action.as_deref(),
        std::time::Duration::from_millis(u64::from(request.timeout_ms)),
      )
      .map(Some),
      "get" => laufey::key_get(&request.tag).map(Some),
      "delete" => laufey::key_delete(&request.tag).map(|()| None),
      "list" => laufey::key_list(&request.prefix).map(Some),
      other => {
        return Err(deno_runtime::ops::desktop::AuthenticatorKeyError::Failed(
          format!("unknown key op {other}"),
        ));
      }
    };
    result.map_err(authenticator_key_error)
  }
}

/// `Deno.desktop.runOnMainThread` over laufey's `dispatch_ui_task` (API 42):
/// the function runs on the UI thread, or the call rejects once the event
/// loop has ended (never hangs).
struct LaufeyMainThread;

impl deno_runtime::ops::desktop::DesktopMainThread for LaufeyMainThread {
  unsafe fn call(
    &self,
    function: usize,
    context: usize,
  ) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<usize, String>> + Send>,
  > {
    let pending = laufey::spawn_on_ui_thread(move || {
      // SAFETY: the op checked --allow-ffi and a non-null pointer; the caller
      // vouches for the signature (see DesktopMainThread::call).
      let f: unsafe extern "C" fn(
        *mut std::ffi::c_void,
      ) -> *mut std::ffi::c_void = unsafe { std::mem::transmute(function) };
      // SAFETY: as above; this runs on the UI thread, where the caller asked
      // for it to run.
      unsafe { f(context as *mut std::ffi::c_void) as usize }
    });
    Box::pin(async move { pending.await.map_err(|e| e.to_string()) })
  }
}

/// `Deno.desktop.launchAtLogin` state names (see
/// `deno_runtime::ops::desktop::LOGIN_ITEM_STATES`).
fn login_item_state_str(state: laufey::LoginItemState) -> &'static str {
  match state {
    laufey::LoginItemState::Enabled => "enabled",
    laufey::LoginItemState::Disabled => "disabled",
    laufey::LoginItemState::RequiresApproval => "requires-approval",
    laufey::LoginItemState::NotSupported => "not-supported",
  }
}

/// Laufey-backed implementation of [`denort::desktop::DesktopApi`].
struct WefDesktopApi {
  event_tx: deno_runtime::ops::desktop::DesktopEventTx,
  pending_responses: deno_runtime::ops::desktop::PendingBindResponses,
  closed_windows: Arc<Mutex<HashSet<u32>>>,
  /// IDs of every window currently displayed. Shared with the HMR reload
  /// callback so it can refresh all windows, not just the initial one.
  open_windows: Arc<Mutex<HashSet<u32>>>,
  trays: Arc<Mutex<HashMap<u32, laufey::TrayIcon>>>,
  /// Live notifications by id, for `close()`. Forgotten on their `Closed`
  /// event, and capped at [`MAX_LIVE_NOTIFICATIONS`] (oldest out): a
  /// notification the user leaves in the notification center never sends
  /// one, so the map used to grow with every notification the app posted.
  notifications:
    Arc<Mutex<std::collections::BTreeMap<u32, laufey::NotificationHandle>>>,
  /// Singleton for the unified-mux DevTools window. Without this, every
  /// `openDevtools()` call would spawn another DevTools window.
  devtools_window: Mutex<Option<u32>>,
  /// Close requests waiting for the app's `close` listeners (cancelable
  /// close; see `deno_runtime::ops::desktop::PendingCloses`).
  pending_closes: Arc<deno_runtime::ops::desktop::PendingCloses>,
  /// Whether the runtime may still reveal the hidden bootstrap window.
  initial_reveal: Arc<InitialReveal>,
  /// laufey's (process-wide) global-shortcut handler, installed on the
  /// first registration.
  shortcut_handler: std::sync::Once,
  /// Windows a WebGPU surface holds (see `CloseBook`).
  surface_windows: Arc<Mutex<HashSet<u32>>>,
  /// `Deno.desktop.quitOnLastWindowClosed` (see `CloseBook`).
  quit_on_last_window_closed: Arc<AtomicBool>,
  /// The origins a binding answers without opting in: the app origin, and a
  /// development run's dev server (see `trusted_bridge_origins`).
  trusted_bridge_origins: Arc<Vec<String>>,
}

/// The documents whose calls every binding answers (laufey API 44 reports
/// the calling document's origin): the app origin and, in a development run
/// against an external dev server (`DENO_DESKTOP_DEV_URL`), that server's
/// origin, both serialized as the browser does.
fn trusted_bridge_origins(
  app_origin: &AppOrigin,
  dev_url: Option<&str>,
) -> Vec<String> {
  let mut out = vec![app_origin.as_origin_string()];
  if let Some(origin) = dev_url
    .and_then(|u| deno_core::url::Url::parse(u).ok())
    .map(|u| u.origin().ascii_serialization())
    .filter(|o| o != "null")
  {
    out.push(origin);
  }
  out
}

/// Continued user activities (laufey API 49): laufey's handler is registered
/// the first time the app asks for one (so a launch activity laufey held
/// arrives then), and feeds a channel the app's loop reads.
mod user_activity {
  use std::sync::OnceLock;

  type Receiver = tokio::sync::mpsc::UnboundedReceiver<String>;

  fn receiver() -> &'static tokio::sync::Mutex<Option<Receiver>> {
    static RX: OnceLock<tokio::sync::Mutex<Option<Receiver>>> = OnceLock::new();
    RX.get_or_init(|| {
      let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
      if !laufey::on_user_activity(move |json| {
        let _ = tx.send(json);
      }) {
        return tokio::sync::Mutex::new(None);
      }
      tokio::sync::Mutex::new(Some(rx))
    })
  }

  pub async fn next() -> Option<String> {
    let mut guard = receiver().lock().await;
    guard.as_mut()?.recv().await
  }

  /// The JS side's activity JSON, re-read into laufey's shape (the backend
  /// validates it again).
  pub fn set_from_json(json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
      return false;
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let Some(activity_type) = s("type") else {
      return false;
    };
    let user_info = v
      .get("userInfo")
      .and_then(|x| x.as_object())
      .map(|o| {
        o.iter()
          .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
          .collect()
      })
      .unwrap_or_default();
    let keywords = v
      .get("keywords")
      .and_then(|x| x.as_array())
      .map(|a| {
        a.iter()
          .filter_map(|k| k.as_str().map(str::to_string))
          .collect()
      })
      .unwrap_or_default();
    laufey::set_user_activity(Some(&laufey::UserActivity {
      activity_type,
      title: s("title").unwrap_or_default(),
      url: s("url"),
      user_info,
      keywords,
      handoff: v.get("handoff").and_then(|x| x.as_bool()).unwrap_or(true),
      searchable: v
        .get("searchable")
        .and_then(|x| x.as_bool())
        .unwrap_or(false),
    }))
  }
}

/// A laufey notification list entry as the runtime reports it.
fn scheduled_notification_info(
  n: laufey::ScheduledNotification,
) -> deno_runtime::ops::desktop::ScheduledNotificationInfo {
  deno_runtime::ops::desktop::ScheduledNotificationInfo {
    tag: n.tag,
    title: n.title,
    body: n.body,
    at: n.at_ms,
    data: n.data,
    actions: n
      .actions
      .into_iter()
      .map(|a| deno_runtime::ops::desktop::NotificationActionInfo {
        action: a.id,
        title: a.title,
      })
      .collect(),
  }
}

/// The origins every window's top-level frame may load besides the one the
/// runtime navigated it to: the trusted bridge origins (the app origin, a
/// dev server's), then the app's `allowedNavigationOrigins`, de-duplicated.
fn navigation_origins(trusted: &[String], allowed: &[String]) -> Vec<String> {
  let mut out: Vec<String> = Vec::with_capacity(trusted.len() + allowed.len());
  for origin in trusted.iter().chain(allowed) {
    if !out.contains(origin) {
      out.push(origin.clone());
    }
  }
  out
}

/// The bootstrap window's reveal state: it is created hidden and shown by the
/// runtime on its first load (or by the 10 s fallback) unless the app opted
/// out (`initialWindow.showOnFirstLoad: false`) or took over its visibility
/// first (see `should_reveal_initial_window`).
struct InitialReveal {
  window_id: std::sync::atomic::AtomicU32,
  show_on_first_load: bool,
  app_controlled: std::sync::atomic::AtomicBool,
  revealed: std::sync::atomic::AtomicBool,
}

impl InitialReveal {
  fn new(show_on_first_load: bool) -> Self {
    Self {
      window_id: std::sync::atomic::AtomicU32::new(0),
      show_on_first_load,
      app_controlled: std::sync::atomic::AtomicBool::new(false),
      revealed: std::sync::atomic::AtomicBool::new(false),
    }
  }

  fn is_initial(&self, window_id: u32) -> bool {
    window_id != 0 && self.window_id.load(Ordering::Acquire) == window_id
  }

  /// App code showed, hid or closed the window itself.
  fn note_app_control(&self, window_id: u32) {
    if self.is_initial(window_id) {
      self.app_controlled.store(true, Ordering::Release);
    }
  }

  /// Claims the one reveal if it is allowed now.
  fn try_reveal(
    &self,
    trigger: deno_runtime::ops::desktop::RevealTrigger,
  ) -> bool {
    deno_runtime::ops::desktop::should_reveal_initial_window(
      trigger,
      self.show_on_first_load,
      self.app_controlled.load(Ordering::Acquire),
      self.revealed.load(Ordering::Acquire),
    ) && !self.revealed.swap(true, Ordering::AcqRel)
  }
}

/// The `raw-window-handle` pair for a laufey window (`BrowserWindow`'s
/// WebGPU surface), from laufey's handle type and pointers. A null pointer
/// is an error, never a handle: wgpu panics on an X11 handle without a
/// `Display` ("Display pointer is not set", CEF on X11 reports none), and a
/// panic exits the app.
fn raw_window_handles(
  handle_type: i32,
  raw_win: *mut std::ffi::c_void,
  raw_display: *mut std::ffi::c_void,
) -> Result<
  (
    raw_window_handle::RawWindowHandle,
    raw_window_handle::RawDisplayHandle,
  ),
  deno_error::JsErrorBox,
> {
  use raw_window_handle::*;
  let null_window =
    || deno_error::JsErrorBox::generic("Laufey returned a null window handle");
  let null_display =
    || deno_error::JsErrorBox::generic("Laufey returned a null display handle");
  match handle_type {
    laufey::LAUFEY_WINDOW_HANDLE_APPKIT => {
      let win = RawWindowHandle::AppKit(AppKitWindowHandle::new(
        std::ptr::NonNull::new(raw_win).ok_or_else(null_window)?,
      ));
      Ok((win, RawDisplayHandle::AppKit(AppKitDisplayHandle::new())))
    }
    laufey::LAUFEY_WINDOW_HANDLE_WIN32 => {
      let mut handle = Win32WindowHandle::new(
        std::num::NonZeroIsize::new(raw_win as isize)
          .ok_or_else(null_window)?,
      );
      handle.hinstance = std::num::NonZeroIsize::new(raw_display as isize);
      Ok((
        RawWindowHandle::Win32(handle),
        RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
      ))
    }
    laufey::LAUFEY_WINDOW_HANDLE_X11 => {
      if raw_win.is_null() {
        return Err(null_window());
      }
      let display =
        std::ptr::NonNull::new(raw_display).ok_or_else(null_display)?;
      Ok((
        RawWindowHandle::Xlib(XlibWindowHandle::new(raw_win as _)),
        RawDisplayHandle::Xlib(XlibDisplayHandle::new(Some(display), 0)),
      ))
    }
    laufey::LAUFEY_WINDOW_HANDLE_WAYLAND => {
      let win = RawWindowHandle::Wayland(WaylandWindowHandle::new(
        std::ptr::NonNull::new(raw_win).ok_or_else(null_window)?,
      ));
      let display = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
        std::ptr::NonNull::new(raw_display).ok_or_else(null_display)?,
      ));
      Ok((win, display))
    }
    other => Err(deno_error::JsErrorBox::generic(format!(
      "unknown Laufey window handle type: {other}",
    ))),
  }
}

/// How many live notifications the runtime remembers for `close()` (see
/// `WefDesktopApi::notifications`).
const MAX_LIVE_NOTIFICATIONS: usize = 1024;

/// Remember notification `id` (ids grow, so the smallest is the oldest),
/// forgetting the oldest beyond [`MAX_LIVE_NOTIFICATIONS`]. A forgotten one
/// stays on screen; only `close()` from the app no longer reaches it.
fn remember_notification<T>(
  live: &mut std::collections::BTreeMap<u32, T>,
  id: u32,
  handle: T,
) {
  live.insert(id, handle);
  while live.len() > MAX_LIVE_NOTIFICATIONS {
    live.pop_first();
  }
}

/// Bookkeeping + the native close, shared by every path that really closes
/// a window (an answered or timed-out close request, `close()`, DevTools).
#[derive(Clone)]
struct CloseBook {
  closed_windows: Arc<Mutex<HashSet<u32>>>,
  open_windows: Arc<Mutex<HashSet<u32>>>,
  /// Windows a WebGPU surface holds the native handles of: never destroyed
  /// (see `deno_runtime::ops::desktop::NativeClose`).
  surface_windows: Arc<Mutex<HashSet<u32>>>,
  /// `Deno.desktop.quitOnLastWindowClosed`, mirrored for the windows kept
  /// hidden instead of destroyed (laufey still counts those as open).
  quit_on_last_window_closed: Arc<AtomicBool>,
  /// Tells DESKTOP_JS the window is gone (`WindowClosed`).
  event_tx: deno_runtime::ops::desktop::DesktopEventTx,
  /// A destroyed window's pending bind calls are rejected.
  pending_responses: deno_runtime::ops::desktop::PendingBindResponses,
}

impl CloseBook {
  fn close(&self, window_id: u32) {
    use deno_runtime::ops::desktop::NativeClose;
    let newly_closed = self.closed_windows.lock().unwrap().insert(window_id);
    if newly_closed {
      let _ = self.event_tx.try_send(
        deno_runtime::ops::desktop::DesktopEvent::WindowClosed { window_id },
      );
    }
    let others_open = {
      let mut open = self.open_windows.lock().unwrap();
      open.remove(&window_id);
      !open.is_empty()
    };
    let surface_attached =
      self.surface_windows.lock().unwrap().contains(&window_id);
    match deno_runtime::ops::desktop::native_close_action(
      surface_attached,
      self.quit_on_last_window_closed.load(Ordering::Acquire),
      others_open,
    ) {
      NativeClose::Destroy => {
        laufey::Window::from_id(window_id).close();
        self.pending_responses.window_gone(window_id);
      }
      NativeClose::HideAndKeep { quit } => {
        log::warn!(
          "[desktop] window {window_id}: a WebGPU surface is attached; \
           hiding the window instead of destroying it"
        );
        laufey::Window::from_id(window_id).hide();
        if quit {
          laufey::quit();
        }
      }
    }
  }
}

impl WefDesktopApi {
  /// The unified dev-mode DevTools window while it is open. Each lock is
  /// taken and released in turn (never nested, never held across a native
  /// call).
  fn open_devtools_window(&self) -> Option<u32> {
    let id = (*self.devtools_window.lock().unwrap())?;
    let closed = self.closed_windows.lock().unwrap().contains(&id);
    (!closed).then_some(id)
  }

  /// Set up all event handlers on a newly created window, wiring events
  /// into the shared event channel.
  fn close_book(&self) -> CloseBook {
    CloseBook {
      closed_windows: self.closed_windows.clone(),
      open_windows: self.open_windows.clone(),
      surface_windows: self.surface_windows.clone(),
      quit_on_last_window_closed: self.quit_on_last_window_closed.clone(),
      event_tx: self.event_tx.clone(),
      pending_responses: self.pending_responses.clone(),
    }
  }

  fn setup_window_events(
    &self,
    window: laufey::Window,
    reveal: Option<Arc<InitialReveal>>,
  ) -> laufey::Window {
    let kb_tx = self.event_tx.clone();
    let mouse_click_tx = self.event_tx.clone();
    let mouse_move_tx = self.event_tx.clone();
    let wheel_tx = self.event_tx.clone();
    let cursor_tx = self.event_tx.clone();
    let focus_tx = self.event_tx.clone();
    let resize_tx = self.event_tx.clone();
    let move_tx = self.event_tx.clone();
    let page_load_tx = self.event_tx.clone();
    let page_load_responses = self.pending_responses.clone();
    let close_tx = self.event_tx.clone();
    let state_tx = self.event_tx.clone();
    let close_book = self.close_book();
    let pending_closes = self.pending_closes.clone();

    window
      .on_keyboard_event(move |ev| {
        let _ = kb_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::KeyboardEvent {
            window_id: ev.window_id,
            r#type: match ev.state {
              laufey::KeyState::Pressed => "keydown".to_string(),
              laufey::KeyState::Released => "keyup".to_string(),
            },
            key: ev.key,
            code: ev.code,
            shift: ev.modifiers.shift,
            control: ev.modifiers.control,
            alt: ev.modifiers.alt,
            meta: ev.modifiers.meta,
            repeat: ev.repeat,
          },
        );
      })
      .on_mouse_click(move |ev| {
        let _ = mouse_click_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::MouseClick {
            window_id: ev.window_id,
            state: match ev.state {
              laufey::MouseButtonState::Pressed => "pressed".to_string(),
              laufey::MouseButtonState::Released => "released".to_string(),
            },
            button: match ev.button {
              laufey::MouseButton::Left => 0,
              laufey::MouseButton::Middle => 1,
              laufey::MouseButton::Right => 2,
              laufey::MouseButton::Back => 3,
              laufey::MouseButton::Forward => 4,
              laufey::MouseButton::Other(n) => n,
            },
            client_x: ev.x,
            client_y: ev.y,
            shift: ev.modifiers.shift,
            control: ev.modifiers.control,
            alt: ev.modifiers.alt,
            meta: ev.modifiers.meta,
            click_count: ev.click_count,
          },
        );
      })
      .on_mouse_move(move |ev| {
        let _ = mouse_move_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::MouseMove {
            window_id: ev.window_id,
            client_x: ev.x,
            client_y: ev.y,
            shift: ev.modifiers.shift,
            control: ev.modifiers.control,
            alt: ev.modifiers.alt,
            meta: ev.modifiers.meta,
          },
        );
      })
      .on_wheel(move |ev| {
        let _ =
          wheel_tx.try_send(deno_runtime::ops::desktop::DesktopEvent::Wheel {
            window_id: ev.window_id,
            delta_x: ev.delta_x,
            delta_y: ev.delta_y,
            delta_mode: match ev.delta_mode {
              laufey::WheelDeltaMode::Pixel => 0,
              laufey::WheelDeltaMode::Line => 1,
              laufey::WheelDeltaMode::Page => 2,
            },
            client_x: ev.x,
            client_y: ev.y,
            shift: ev.modifiers.shift,
            control: ev.modifiers.control,
            alt: ev.modifiers.alt,
            meta: ev.modifiers.meta,
          });
      })
      .on_cursor_enter_leave(move |ev| {
        let _ = cursor_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::CursorEnterLeave {
            window_id: ev.window_id,
            entered: ev.entered,
            client_x: ev.x,
            client_y: ev.y,
            shift: ev.modifiers.shift,
            control: ev.modifiers.control,
            alt: ev.modifiers.alt,
            meta: ev.modifiers.meta,
          },
        );
      })
      .on_focused(move |ev| {
        let _ = focus_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::FocusChanged {
            window_id: ev.window_id,
            focused: ev.focused,
          },
        );
      })
      .on_resize(move |ev| {
        let _ = resize_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::WindowResize {
            window_id: ev.window_id,
            width: ev.width,
            height: ev.height,
          },
        );
      })
      .on_move(move |ev| {
        let _ = move_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::WindowMove {
            window_id: ev.window_id,
            x: ev.x,
            y: ev.y,
          },
        );
      })
      .on_state_change(move |ev| {
        let info = |s: laufey::WindowState| {
          deno_runtime::ops::desktop::WindowStateInfo {
            maximized: s.maximized,
            minimized: s.minimized,
            fullscreen: s.fullscreen,
          }
        };
        let _ = state_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::WindowState {
            window_id: ev.window_id,
            state: info(ev.state),
            previous: info(ev.previous),
          },
        );
      })
      .on_page_load(move |ev| {
        if let Some(reveal) = &reveal
          && reveal
            .try_reveal(deno_runtime::ops::desktop::RevealTrigger::FirstLoad)
        {
          laufey::Window::from_id(ev.window_id).show();
        }
        // Bind calls from the documents this load replaced can't be answered
        // any more: reject them rather than keep them forever.
        page_load_responses.page_loaded(ev.window_id);
        let _ = page_load_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::PageLoad {
            window_id: ev.window_id,
          },
        );
      })
      .on_close_requested(move |ev| {
        // A registered close-requested handler *defers* the close (laufey
        // API 31): the window stays open until `Window::close()`. The JS
        // "close" event is cancelable: DESKTOP_JS dispatches it and answers
        // through `op_desktop_close_reply`, and `close_reply` below closes
        // the window unless a listener called `preventDefault()`. A runtime
        // that never answers (blocked or gone) must not leave a window the
        // user cannot close: after CLOSE_REPLY_TIMEOUT it closes anyway.
        let window_id = ev.window_id;
        let token = pending_closes.begin(window_id);
        let sent = close_tx
          .try_send(deno_runtime::ops::desktop::DesktopEvent::CloseRequested {
            window_id,
          })
          .is_ok();
        if !sent {
          if pending_closes.reply(window_id, false)
            == deno_runtime::ops::desktop::CloseDecision::Close
          {
            close_book.close(window_id);
          }
          return;
        }
        let pending_closes = pending_closes.clone();
        let close_book = close_book.clone();
        // This runs on the backend UI thread, which has no tokio reactor.
        // The timer re-arms while the JS thread sits in a synchronous dialog
        // (a listener's `confirm()`), whose time does not count.
        std::thread::spawn(move || {
          use deno_runtime::ops::desktop::CloseTimeout;
          let mut wait = deno_runtime::ops::desktop::CLOSE_REPLY_TIMEOUT;
          loop {
            std::thread::sleep(wait);
            match pending_closes.check_timeout(window_id, token) {
              CloseTimeout::Wait(more) => wait = more,
              CloseTimeout::Ignore => break,
              CloseTimeout::Close => {
                log::warn!(
                  "[desktop] window {window_id}: no answer to the close \
                   request within {:?}; closing it",
                  deno_runtime::ops::desktop::CLOSE_REPLY_TIMEOUT
                );
                close_book.close(window_id);
                break;
              }
            }
          }
        });
      })
  }

  /// Create the bootstrap window for the app. Unlike windows constructed from
  /// JS via `BrowserWindow`, this one is created *hidden* and revealed only once
  /// its first navigation has finished loading (wired here via `on_page_load`).
  ///
  /// The runtime navigates this window to the app's `http://127.0.0.1:PORT`
  /// URL only after the loopback server is listening, so creating it visible
  /// up front would leave the user staring at an empty webview — which paints
  /// solid black on Wayland, where the compositor presents the pre-load frame
  /// verbatim. Deferring the reveal to load-finished means the window's first
  /// visible frame already has content. See
  /// https://github.com/denoland/deno/issues/35530.
  fn create_initial_window(
    &self,
    options: deno_lib::standalone::binary::InitialWindowConfig,
  ) -> u32 {
    let window = laufey::Window::new_with_options(
      i32::from(options.width),
      i32::from(options.height),
      laufey::WindowOptions {
        frameless: options.frameless,
        no_activate: options.no_activate,
        transparent_titlebar: options.transparent_titlebar,
        hidden: true,
        transparent: options.transparent,
        overlay: options.overlay,
        // Throttled while hidden, never frozen (laufey API 51), unless
        // `initialWindow.backgroundThrottling` is false.
        background_throttling: if options.background_throttling {
          laufey::BackgroundThrottling::Throttle
        } else {
          laufey::BackgroundThrottling::None
        },
        macos_hidden_mode: laufey_macos_hidden_mode(
          options.macos_hidden_mode
            == deno_lib::standalone::binary::MacosHiddenMode::OrderOut,
        ),
        parent: None,
      },
    );
    let window =
      self.setup_window_events(window, Some(self.initial_reveal.clone()));
    let id = window.id();
    self.initial_reveal.window_id.store(id, Ordering::Release);

    self.open_windows.lock().unwrap().insert(id);
    id
  }
}

/// A laufey tray event as the runtime's `trayEvent` (laufey API 50).
fn tray_event(
  e: laufey::TrayEvent,
) -> deno_runtime::ops::desktop::DesktopEvent {
  use laufey::TrayEventKind as K;
  let event = match e.kind {
    K::Click => "click",
    K::DoubleClick => "dblclick",
    K::RightClick => "contextmenu",
    K::MiddleClick => "auxclick",
    K::MouseEnter => "mouseenter",
    K::MouseLeave => "mouseleave",
  };
  let button = match e.button {
    laufey::TrayButton::Left => "left",
    laufey::TrayButton::Right => "right",
    laufey::TrayButton::Middle => "middle",
  };
  deno_runtime::ops::desktop::DesktopEvent::TrayEvent {
    tray_id: e.tray_id,
    event,
    button,
    shift: e.modifiers & laufey::LAUFEY_MOD_SHIFT != 0,
    ctrl: e.modifiers & laufey::LAUFEY_MOD_CONTROL != 0,
    alt: e.modifiers & laufey::LAUFEY_MOD_ALT != 0,
    meta: e.modifiers & laufey::LAUFEY_MOD_META != 0,
    x: e.position.map(|p| p.0),
    y: e.position.map(|p| p.1),
  }
}

/// The answer `op_desktop_answer_will_navigate` carries (0 the guard
/// decides, 1 allow, 2 refuse; anything else the guard decides).
fn will_navigate_answer(decision: u32) -> laufey::NavigationAnswer {
  match decision {
    1 => laufey::NavigationAnswer::Allow,
    2 => laufey::NavigationAnswer::Refuse,
    _ => laufey::NavigationAnswer::Default,
  }
}

/// laufey's macOS hidden mode for a window (`macosHiddenMode`): ordered out
/// when asked, else kept ordered in, invisible (laufey's default), so an
/// unthrottled window's hidden page keeps its timers' rate.
fn laufey_macos_hidden_mode(order_out: bool) -> laufey::MacosHiddenMode {
  if order_out {
    laufey::MacosHiddenMode::OrderOut
  } else {
    laufey::MacosHiddenMode::Invisible
  }
}

/// `windowCapabilities().nativeTree` (laufey API 61): the batch format the
/// backend's native tree takes, `None` where it has none (every backend but
/// gpui, and every backend while the `native-tree` feature is off).
#[cfg(feature = "native-tree")]
fn native_tree_capability(
  c: &laufey::WindowCapabilities,
) -> Option<deno_runtime::ops::desktop::NativeTreeCapabilityInfo> {
  c.native_tree().map(|tree| {
    deno_runtime::ops::desktop::NativeTreeCapabilityInfo {
      version: tree.version,
    }
  })
}

#[cfg(not(feature = "native-tree"))]
fn native_tree_capability<T>(
  _c: &T,
) -> Option<deno_runtime::ops::desktop::NativeTreeCapabilityInfo> {
  None
}

/// `windowCapabilities().vibrancyState` / `vibrancyCornerRadius` (laufey API
/// 62).
fn backdrop_option_capabilities(
  c: &laufey::WindowCapabilities,
) -> (bool, bool) {
  (c.vibrancy_state(), c.backdrop_corner_radius())
}

/// laufey's `BackdropOptions` for the runtime's (laufey API 62).
fn laufey_backdrop_options(
  options: deno_runtime::ops::desktop::BackdropOptions,
) -> laufey::BackdropOptions {
  laufey::BackdropOptions {
    vibrancy_state: match options.vibrancy_state {
      1 => laufey::VibrancyState::Active,
      2 => laufey::VibrancyState::Inactive,
      _ => laufey::VibrancyState::FollowsWindow,
    },
    corner_radius: options.corner_radius,
  }
}

impl denort::desktop::DesktopApi for WefDesktopApi {
  fn create_window(
    &self,
    width: i32,
    height: i32,
    frameless: bool,
    no_activate: bool,
    transparent_titlebar: bool,
    transparent: bool,
    hidden: bool,
    overlay: bool,
    background_throttling: bool,
    macos_hidden_order_out: bool,
  ) -> u32 {
    let window = laufey::Window::new_with_options(
      width,
      height,
      laufey::WindowOptions {
        frameless,
        no_activate,
        transparent_titlebar,
        hidden,
        transparent,
        overlay,
        background_throttling: if background_throttling {
          laufey::BackgroundThrottling::Throttle
        } else {
          laufey::BackgroundThrottling::None
        },
        macos_hidden_mode: laufey_macos_hidden_mode(macos_hidden_order_out),
        parent: None,
      },
    );
    let window = self.setup_window_events(window, None);
    let id = window.id();
    self.open_windows.lock().unwrap().insert(id);
    id
  }

  fn create_child_window(
    &self,
    parent_window_id: u32,
    width: i32,
    height: i32,
    frameless: bool,
    no_activate: bool,
    transparent_titlebar: bool,
    transparent: bool,
    hidden: bool,
    overlay: bool,
    background_throttling: bool,
    macos_hidden_order_out: bool,
  ) -> u32 {
    if parent_window_id == 0 || self.is_closed(parent_window_id) {
      return 0;
    }
    let window = laufey::Window::new_with_options(
      width,
      height,
      laufey::WindowOptions {
        frameless,
        no_activate,
        transparent_titlebar,
        hidden,
        transparent,
        overlay,
        background_throttling: if background_throttling {
          laufey::BackgroundThrottling::Throttle
        } else {
          laufey::BackgroundThrottling::None
        },
        macos_hidden_mode: laufey_macos_hidden_mode(macos_hidden_order_out),
        parent: Some(parent_window_id),
      },
    );
    if window.id() == 0 {
      return 0;
    }
    let window = self.setup_window_events(window, None);
    let id = window.id();
    self.open_windows.lock().unwrap().insert(id);
    id
  }

  fn close_window(&self, window_id: u32) {
    // A close for real: no `close` event, and a pending request (one the
    // app canceled, or still deciding) is settled by it.
    self.pending_closes.forget(window_id);
    self.initial_reveal.note_app_control(window_id);
    self.close_book().close(window_id);
  }

  fn is_closed(&self, window_id: u32) -> bool {
    self.closed_windows.lock().unwrap().contains(&window_id)
  }

  fn set_title(&self, window_id: u32, title: &str) {
    laufey::Window::from_id(window_id).set_title(title);
  }

  fn get_window_size(&self, window_id: u32) -> (i32, i32) {
    laufey::Window::from_id(window_id).get_size()
  }

  fn get_window_outer_size(&self, window_id: u32) -> (i32, i32) {
    laufey::Window::from_id(window_id).get_outer_size()
  }

  fn get_window_scale_factor(&self, window_id: u32) -> f64 {
    laufey::Window::from_id(window_id).get_scale_factor()
  }

  fn set_window_size(&self, window_id: u32, width: i32, height: i32) {
    laufey::Window::from_id(window_id).set_size(width, height);
  }

  fn get_window_position(&self, window_id: u32) -> (i32, i32) {
    laufey::Window::from_id(window_id).get_position()
  }

  fn get_window_inner_position(&self, window_id: u32) -> (i32, i32) {
    laufey::Window::from_id(window_id).get_inner_position()
  }

  fn set_window_position(&self, window_id: u32, x: i32, y: i32) {
    laufey::Window::from_id(window_id).set_position(x, y);
  }

  fn is_resizable(&self, window_id: u32) -> bool {
    laufey::Window::from_id(window_id).get_resizable()
  }

  fn set_resizable(&self, window_id: u32, resizable: bool) {
    laufey::Window::from_id(window_id).set_resizable(resizable);
  }

  fn is_always_on_top(&self, window_id: u32) -> bool {
    laufey::Window::from_id(window_id).get_always_on_top()
  }

  fn set_always_on_top(&self, window_id: u32, always_on_top: bool) {
    laufey::Window::from_id(window_id).set_always_on_top(always_on_top);
  }

  fn get_window_opacity(&self, window_id: u32) -> f64 {
    laufey::Window::from_id(window_id).get_opacity()
  }

  fn set_window_opacity(&self, window_id: u32, opacity: f64) {
    laufey::Window::from_id(window_id).set_opacity(opacity);
  }

  fn is_visible(&self, window_id: u32) -> bool {
    laufey::Window::from_id(window_id).get_visible()
  }

  fn any_window_visible(&self) -> Option<bool> {
    let ids: Vec<u32> =
      self.open_windows.lock().unwrap().iter().copied().collect();
    Some(deno_runtime::ops::desktop::windows_visibility(
      ids
        .into_iter()
        .map(|id| laufey::Window::from_id(id).get_visible()),
    ))
  }

  fn show(&self, window_id: u32) {
    self.initial_reveal.note_app_control(window_id);
    laufey::Window::from_id(window_id).show();
  }

  fn show_inactive(&self, window_id: u32) {
    self.initial_reveal.note_app_control(window_id);
    laufey::Window::from_id(window_id).show_inactive();
  }

  fn hide(&self, window_id: u32) {
    self.initial_reveal.note_app_control(window_id);
    laufey::Window::from_id(window_id).hide();
  }

  fn focus(&self, window_id: u32) {
    laufey::Window::from_id(window_id).focus();
  }

  fn open_devtools(&self, window_id: u32, renderer: bool, deno: bool) {
    // DevTools are off for the app (LAUFEY_INSPECTABLE=0 / "inspectable":
    // false in laufey-launch.json): neither the engine's nor the unified
    // dev-mode window opens.
    if !laufey::devtools_enabled() {
      return;
    }
    if let Some(mux) = dev_switches::get().mux_ws.clone() {
      // Reuse an existing DevTools window when one is already open, so
      // repeated `openDevtools()` calls don't pile up windows. The id is
      // copied out first: no lock is held across the native call.
      if let Some(id) = self.open_devtools_window() {
        laufey::Window::from_id(id).focus();
        return;
      }

      let (endpoint, frontend) = match (renderer, deno) {
        (true, true) => ("/unified", "inspector.html"),
        (true, false) => ("/cef", "inspector.html"),
        (false, true) => ("/deno", "js_app.html"),
        (false, false) => unreachable!(),
      };
      let url = format!("http://{mux}/devtools/{frontend}?ws={mux}{endpoint}");
      log::info!(
        "[desktop] openDevtools(renderer={renderer}, deno={deno}) → {url}"
      );
      let window = laufey::Window::new(1200, 800);
      window.set_title("Deno Desktop DevTools");
      window.navigate(&url);
      let window = self.setup_window_events(window, None);
      let id = window.id();
      // Track for HMR reload + the singleton check above.
      self.open_windows.lock().unwrap().insert(id);
      *self.devtools_window.lock().unwrap() = Some(id);
      return;
    }
    laufey::Window::from_id(window_id).open_devtools();
  }

  fn execute_js(
    &self,
    window_id: u32,
    script: &str,
    callback: Box<
      dyn FnOnce(
          Result<
            deno_runtime::ops::desktop::DesktopValue,
            deno_runtime::ops::desktop::DesktopValue,
          >,
        ) + Send
        + 'static,
    >,
  ) {
    laufey::Window::from_id(window_id).execute_js(
      script,
      Some(move |result: Result<laufey::Value, laufey::Value>| {
        // A value too deep to convert is reported to the caller as a
        // rejection rather than taken as a successful result.
        callback(match result {
          Ok(val) => laufey_value_to_desktop_value(val)
            .map_err(deno_runtime::ops::desktop::DesktopValue::String),
          Err(err) => Err(
            laufey_value_to_desktop_value(err)
              .unwrap_or_else(deno_runtime::ops::desktop::DesktopValue::String),
          ),
        });
      }),
    );
  }

  fn bind(
    &self,
    window_id: u32,
    name: &str,
    origins: deno_runtime::ops::desktop::BindOrigins,
  ) {
    // laufey keeps a binding's handler for the window's lifetime (and past
    // `unbind`), so the handler holds the event queue weakly: it must not
    // keep the queue (and every event in it) alive once the runtime is gone.
    let tx = self.event_tx.downgrade();
    let responses = self.pending_responses.clone();
    let name_owned = name.to_string();
    let trusted = self.trusted_bridge_origins.clone();
    let origins = Arc::new(origins);
    laufey::Window::from_id(window_id).add_binding_async(
      name,
      move |mut js_call| {
        let tx = tx.upgrade();
        let responses = responses.clone();
        let name = name_owned.clone();
        let trusted = trusted.clone();
        let origins = origins.clone();
        async move {
          // The page the main frame shows may not be the app's (navigated
          // to a remote site, an identity provider): a binding answers only
          // the documents it trusts.
          if !deno_runtime::ops::desktop::bind_call_allowed(
            &js_call.origin,
            &trusted,
            &origins,
          ) {
            let message = format!(
              "this page's origin ({}) may not call the app's binding {name:?}",
              if js_call.origin.is_empty() {
                "unknown"
              } else {
                js_call.origin.as_str()
              }
            );
            js_call.reject(laufey::Value::String(message));
            return;
          }
          let Some(tx) = tx else {
            js_call.reject(laufey::Value::String(
              "event channel closed".to_string(),
            ));
            return;
          };
          // `mem::take` rather than `.iter().cloned()`: `js_call.resolve`
          // below consumes `js_call`, so the args can't simply be moved out
          // of the field, and cloning would deep-copy every argument —
          // binary payloads included — on the exact path this transport is
          // meant to make cheap for large buffers (#36498).
          let args = match std::mem::take(&mut js_call.args)
            .into_iter()
            .map(laufey_value_to_desktop_value)
            .collect::<Result<Vec<_>, _>>()
          {
            Ok(args) => args,
            Err(err) => {
              // Too deeply nested to convert without risking the runtime
              // thread's stack. Reject this call; the app keeps running.
              js_call.reject(laufey::Value::String(err));
              return;
            }
          };
          let (resp_tx, resp_rx) = tokio::sync::oneshot::channel();
          let call_id = deno_runtime::ops::desktop::register_bind_call(
            &responses, window_id, resp_tx,
          );
          let event = deno_runtime::ops::desktop::DesktopEvent::BindCall {
            // Attribute the call to the window the binding was registered on,
            // not to `js_call.window_id`. The backend's per-call renderer id
            // can drift from the id `bind()` recorded the callback under (seen
            // on CEF/Windows when a larger module graph delays startup; see
            // denoland/deno#35647), which would make the runtime-side lookup
            // in `windowBindCallbacks` miss and reject an otherwise-registered
            // call. The registration id always matches that map's key.
            window_id,
            name,
            args,
            call_id,
            origin: js_call.origin.clone(),
          };
          if let Err(err) = tx.try_send(event) {
            let msg = match err {
              tokio::sync::mpsc::error::TrySendError::Full(_) => {
                "event channel saturated".to_string()
              }
              tokio::sync::mpsc::error::TrySendError::Closed(_) => {
                "event channel closed".to_string()
              }
            };
            // Nobody will answer this call: don't keep its slot.
            responses.take(call_id);
            js_call.reject(laufey::Value::String(msg));
            return;
          }
          match resp_rx.await {
            Ok(Ok(result)) => {
              js_call.resolve(desktop_value_to_laufey_value(result));
            }
            Ok(Err(error)) => {
              js_call.reject(laufey::Value::String(error));
            }
            Err(_) => {
              js_call.reject(laufey::Value::String(
                "bind response channel dropped".to_string(),
              ));
            }
          }
        }
      },
    );
  }

  fn unbind(&self, window_id: u32, name: &str) {
    laufey::Window::from_id(window_id).unbind(name);
  }

  fn navigate(&self, window_id: u32, url: &str) {
    laufey::Window::from_id(window_id).navigate(url);
  }

  fn quit(&self) {
    laufey::quit();
  }

  fn answer_quit_request(&self, allow: bool) {
    laufey::answer_quit_request(allow);
  }

  fn quit_request_pending(&self) -> bool {
    laufey::quit_request_pending()
  }

  fn set_will_navigate(&self, enabled: bool) -> bool {
    if !enabled {
      laufey::clear_will_navigate_handler();
      return true;
    }
    let tx = self.event_tx.clone();
    // laufey API 56: each top-level navigation waits for the answer the
    // window's "willnavigate" listeners give; one the event can't reach
    // goes to the navigation guard at once.
    laufey::set_will_navigate_handler(move |nav| {
      let id = nav.id;
      let sent =
        tx.try_send(deno_runtime::ops::desktop::DesktopEvent::WillNavigate {
          window_id: nav.window_id,
          request_id: nav.id,
          url: nav.url,
          initiator: nav.initiator,
          navigation_kind: nav.kind.as_str().to_string(),
        });
      if sent.is_err() {
        laufey::answer_will_navigate(id, laufey::NavigationAnswer::Default);
      }
    })
  }

  fn answer_will_navigate(&self, request_id: u64, decision: u32) -> bool {
    laufey::answer_will_navigate(request_id, will_navigate_answer(decision))
  }

  fn set_app_menu(&self, menu: Option<Vec<denort::desktop::MenuItem>>) -> bool {
    match menu {
      // Clicks reach Deno.desktop "menuclick" through the app-level
      // handler (window id 0).
      Some(menu) => {
        let menu = menu
          .into_iter()
          .map(desktop_menu_item_to_laufey_menu_item)
          .collect::<Vec<_>>();
        laufey::set_app_menu(&menu, |_id: &str| {})
      }
      None => laufey::clear_app_menu(),
    }
  }

  fn window_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::WindowCapabilitiesInfo {
    let c = laufey::window_capabilities();
    let o = laufey::overlay_capabilities();
    deno_runtime::ops::desktop::WindowCapabilitiesInfo {
      state: c.state(),
      state_events: c.state_events(),
      size_constraints: c.size_constraints(),
      screens: c.screens(),
      display_events: c.display_events(),
      title_bar_hidden: c.titlebar_hidden(),
      title_bar_hidden_inset: c.titlebar_hidden_inset(),
      window_button_position: c.traffic_light_position(),
      mica: c.mica(),
      acrylic: c.acrylic(),
      tabbed: c.mica_alt(),
      vibrancy: c.vibrancy(),
      vibrancy_state: backdrop_option_capabilities(&c).0,
      vibrancy_corner_radius: backdrop_option_capabilities(&c).1,
      normal_bounds: c.normal_bounds(),
      keep_alive: c.keep_alive(),
      set_position: c.set_position(),
      file_drop: c.file_drop(),
      file_drop_enter_paths: c.file_drop_enter_paths(),
      file_drag_out: c.file_drag_out(),
      file_dialogs: c.file_dialogs(),
      file_dialog_files_and_directories: c.file_dialog_files_and_directories(),
      file_dialog_modal: c.file_dialog_modal(),
      message_dialogs: c.message_dialogs(),
      blur: c.blur(),
      // Overlay windows (laufey API 50).
      click_through: o.click_passthrough(),
      click_through_forward: o.passthrough_forward(),
      hit_region: o.input_region(),
      visible_on_all_workspaces: o.all_workspaces(),
      visible_on_full_screen: o.visible_on_full_screen(),
      skip_taskbar: o.skip_taskbar(),
      always_on_top_levels: o.window_levels() && cfg!(target_os = "macos"),
      transparent: o.transparent(),
      layer_shell: o.layer_shell(),
      layer_shell_edge_anchor: o.layer_edge_anchor(),
      activation_policy: o.activation_policy(),
      non_activating: o.non_activating(),
      // Every backend but Winit has the speech entry points; whether the
      // OS has an engine shows on the first utterance.
      text_to_speech: o.bits() != 0,
      // Title visibility and toolbar style (laufey API 57).
      title_visibility: c.title_hidden(),
      toolbar_style: c.toolbar_style(),
      // The stacking order and the pointer (laufey API 60).
      window_order: c.z_order(),
      pointer: c.pointer_state(),
      // The native tree (laufey API 61): the gpui backend's.
      native_tree: native_tree_capability(&c),
      // OS-attached child windows (laufey API 70).
      child_window: c.child_window(),
      // Native OS speech recognition (laufey API 71).
      speech_recognition: c.speech_recognition(),
      // Show window without activating app or stealing focus (laufey API 74).
      show_inactive: c.show_inactive(),
    }
  }

  fn native_tree_commit(
    &self,
    window_id: u32,
    batch: &[u8],
  ) -> Result<(), deno_runtime::ops::desktop::NativeTreeCommitError> {
    #[cfg(feature = "native-tree")]
    {
      use deno_runtime::ops::desktop::NativeTreeCommitError;
      laufey::NativeTree::commit(&laufey::Window::from_id(window_id), batch)
        .map_err(|e| match e {
          laufey::NativeTreeError::Unsupported => {
            NativeTreeCommitError::Unsupported
          }
          laufey::NativeTreeError::Malformed => {
            NativeTreeCommitError::Malformed
          }
          laufey::NativeTreeError::NoWindow => NativeTreeCommitError::NoWindow,
          laufey::NativeTreeError::Other(code) => {
            NativeTreeCommitError::Other(code)
          }
        })
    }
    #[cfg(not(feature = "native-tree"))]
    {
      let _ = (window_id, batch);
      Err(deno_runtime::ops::desktop::NativeTreeCommitError::Unsupported)
    }
  }

  // --- Overlay windows, activation policy, tray, speech (laufey API 50) ---

  fn set_ignore_mouse_events(
    &self,
    window_id: u32,
    ignore: bool,
    forward: bool,
  ) {
    let w = laufey::Window::from_id(window_id);
    w.set_click_passthrough(ignore);
    w.set_click_passthrough_forward(ignore && forward);
  }

  fn set_hit_region(
    &self,
    window_id: u32,
    rects: Option<&[deno_runtime::ops::desktop::DesktopRect]>,
  ) {
    let rects: Option<Vec<laufey::InputRect>> = rects.map(|r| {
      r.iter()
        .map(|r| laufey::InputRect {
          x: r.x,
          y: r.y,
          width: r.width,
          height: r.height,
        })
        .collect()
    });
    laufey::Window::from_id(window_id).set_input_region(rects.as_deref());
  }

  fn set_skip_taskbar(&self, window_id: u32, skip: bool) -> bool {
    laufey::Window::from_id(window_id).set_skip_taskbar(skip)
  }

  fn set_visible_on_all_workspaces(
    &self,
    window_id: u32,
    visible: bool,
    visible_on_full_screen: bool,
  ) -> bool {
    laufey::Window::from_id(window_id)
      .set_visible_on_all_workspaces(visible, visible_on_full_screen)
  }

  fn set_window_level(&self, window_id: u32, level: i32) -> bool {
    laufey::Window::from_id(window_id).set_level(level)
  }

  fn set_activation_policy(&self, policy: i32) -> bool {
    laufey::set_activation_policy(policy)
  }

  fn activation_policy(&self) -> Option<i32> {
    laufey::activation_policy()
  }

  fn tray_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::TrayCapabilitiesInfo {
    let c = laufey::tray_capabilities();
    deno_runtime::ops::desktop::TrayCapabilitiesInfo {
      click: c & laufey::LAUFEY_TRAY_CAP_CLICK != 0,
      double_click: c & laufey::LAUFEY_TRAY_CAP_DOUBLE_CLICK != 0,
      right_click: c & laufey::LAUFEY_TRAY_CAP_RIGHT_CLICK != 0,
      middle_click: c & laufey::LAUFEY_TRAY_CAP_MIDDLE_CLICK != 0,
      hover: c & laufey::LAUFEY_TRAY_CAP_HOVER != 0,
      modifiers: c & laufey::LAUFEY_TRAY_CAP_MODIFIERS != 0,
      position: c & laufey::LAUFEY_TRAY_CAP_POSITION != 0,
      pop_up_menu: c & laufey::LAUFEY_TRAY_CAP_POP_UP_MENU != 0,
    }
  }

  fn pop_up_tray_menu(&self, tray_id: u32) -> bool {
    laufey::pop_up_tray_menu(tray_id)
  }

  fn speak(
    &self,
    request: deno_runtime::ops::desktop::SpeechRequestInfo,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::SpeechOutcomeInfo,
  > {
    use deno_runtime::ops::desktop::SpeechOutcomeInfo;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let id = laufey::speak(
      &laufey::SpeechRequest {
        text: request.text,
        voice: request.voice,
        lang: request.lang,
        rate: request.rate,
        pitch: request.pitch,
        volume: request.volume,
      },
      move |outcome| {
        let _ = tx.send(outcome);
      },
    );
    Box::pin(async move {
      let outcome = match rx.await {
        Ok(laufey::SpeechOutcome::Done) => ("done", None),
        Ok(laufey::SpeechOutcome::Cancelled) => ("cancelled", None),
        Ok(laufey::SpeechOutcome::Unsupported) => ("unsupported", None),
        Ok(laufey::SpeechOutcome::Failed(m)) => ("failed", Some(m)),
        // Refused before it began (an empty or over-long text): the
        // callback was dropped with the request.
        Err(_) if id == 0 => (
          "failed",
          Some("the text is empty or longer than 32 KiB".to_string()),
        ),
        Err(_) => ("failed", Some("the backend dropped the utterance".into())),
      };
      SpeechOutcomeInfo {
        outcome: outcome.0,
        message: outcome.1,
      }
    })
  }

  fn stop_speaking(&self) {
    laufey::stop_speaking();
  }

  fn speech_voices(&self) -> deno_runtime::ops::desktop::DesktopFuture<String> {
    // May block briefly (SAPI, speech-dispatcher): off the JS thread.
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
      let _ = tx.send(laufey::speech_voices_json());
    });
    Box::pin(async move { rx.await.unwrap_or_else(|_| "[]".to_string()) })
  }

  fn speech_recognition_start(
    &self,
    lang: Option<String>,
    on_device_only: bool,
    interim_results: bool,
  ) -> Result<(), &'static str> {
    let tx = self.event_tx.downgrade();
    let code = laufey::speech_recognition_start(
      lang.as_deref(),
      on_device_only,
      interim_results,
      move |payload| {
        if let Some(tx) = tx.upgrade() {
          let _ = tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::SpeechRecognition {
              payload,
            },
          );
        }
      },
    );
    match code {
      Ok(()) => Ok(()),
      Err(laufey::SpeechOutcome::Unsupported) => Err("unsupported"),
      Err(_) => Err("failed"),
    }
  }

  fn speech_recognition_stop(&self) {
    laufey::speech_recognition_stop();
  }

  fn speech_recognition_locales(
    &self,
  ) -> deno_runtime::ops::desktop::DesktopFuture<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
      let _ = tx.send(laufey::speech_recognition_locales_json());
    });
    Box::pin(async move { rx.await.unwrap_or_else(|_| "[]".to_string()) })
  }

  // --- Drag and drop, file dialogs, rich clipboard (laufey API 39) ---

  fn start_file_drag(
    &self,
    window_id: u32,
    paths: Vec<String>,
    icon_png: Option<Vec<u8>>,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::DragOutcome,
  > {
    use deno_runtime::ops::desktop::DragOutcome;
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    // The drag is requested here, synchronously; the future only waits.
    let drag = laufey::start_file_drag(window_id, &refs, icon_png.as_deref());
    Box::pin(async move {
      match drag.await {
        laufey::DragResult::Dropped => DragOutcome::Dropped,
        laufey::DragResult::Cancelled => DragOutcome::Cancelled,
        laufey::DragResult::Failed => DragOutcome::Failed,
      }
    })
  }

  fn set_user_activity(&self, activity_json: Option<&str>) -> bool {
    match activity_json {
      None => laufey::set_user_activity(None),
      Some(json) => user_activity::set_from_json(json),
    }
  }

  fn next_user_activity(
    &self,
  ) -> deno_runtime::ops::desktop::DesktopFuture<Option<String>> {
    Box::pin(user_activity::next())
  }

  fn share(
    &self,
    window_id: u32,
    request: deno_runtime::ops::desktop::ShareRequestInfo,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::ShareOutcomeInfo,
  > {
    use deno_runtime::ops::desktop::ShareOutcomeInfo;
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::share(
      window_id,
      &laufey::ShareRequest {
        title: request.title,
        text: request.text,
        url: request.url,
        files: request.files,
        point: request.x.zip(request.y),
      },
      move |outcome| {
        let _ = tx.send(outcome);
      },
    );
    Box::pin(async move {
      let (outcome, detail) = match rx.await {
        Ok(laufey::ShareOutcome::Completed(d)) => ("completed", d),
        Ok(laufey::ShareOutcome::Shown) => ("shown", None),
        Ok(laufey::ShareOutcome::Cancelled) => ("cancelled", None),
        Ok(laufey::ShareOutcome::NotSupported(d)) => ("not_supported", d),
        Ok(laufey::ShareOutcome::Failed(d)) => ("failed", d),
        Err(_) => ("failed", Some("the backend dropped the request".into())),
      };
      ShareOutcomeInfo { outcome, detail }
    })
  }

  fn show_file_dialog(
    &self,
    request: deno_runtime::ops::desktop::FileDialogRequest,
  ) -> (
    u32,
    deno_runtime::ops::desktop::DesktopFuture<
      deno_runtime::ops::desktop::FileDialogOutcome,
    >,
  ) {
    use deno_runtime::ops::desktop::FileDialogOutcome;
    let options = laufey::FileDialogOptions {
      kind: if request.save {
        laufey::FileDialogKind::Save
      } else {
        laufey::FileDialogKind::Open
      },
      files: request.files,
      directories: request.directories,
      multiple: request.multiple,
      show_hidden: request.show_hidden,
      no_overwrite_confirm: false,
      title: request.title,
      default_path: request.default_path,
      button_label: request.button_label,
      filters: request
        .filters
        .into_iter()
        .map(|f| laufey::FileFilter {
          name: f.name,
          extensions: f.extensions,
        })
        .collect(),
    };
    let dialog = laufey::show_file_dialog(request.window_id, &options);
    let outcome = dialog.outcome;
    (
      dialog.id,
      Box::pin(async move {
        match outcome.await {
          laufey::FileDialogOutcome::Accepted(paths) => {
            FileDialogOutcome::Accepted(paths)
          }
          laufey::FileDialogOutcome::Cancelled => FileDialogOutcome::Cancelled,
          laufey::FileDialogOutcome::Busy => FileDialogOutcome::Busy,
          laufey::FileDialogOutcome::Failed => FileDialogOutcome::Failed,
        }
      }),
    )
  }

  fn cancel_file_dialog(&self, dialog_id: u32) -> bool {
    laufey::cancel_file_dialog(dialog_id)
  }

  fn show_message_box(
    &self,
    request: deno_runtime::ops::desktop::MessageBoxRequest,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::MessageBoxOutcome,
  > {
    use deno_runtime::ops::desktop::MessageBoxOutcome;
    let options = laufey::MessageDialogOptions {
      kind: match request.kind.as_str() {
        "warning" => laufey::MessageDialogKind::Warning,
        "error" => laufey::MessageDialogKind::Error,
        _ => laufey::MessageDialogKind::Info,
      },
      title: request.title,
      message: request.message,
      detail: request.detail,
      buttons: request.buttons,
      default_index: request.default_id,
      cancel_index: request.cancel_id,
    };
    // Requested now (laufey hops to the UI thread); resolved when the user
    // answers.
    let outcome =
      laufey::show_message_dialog(request.window_id, &options).outcome;
    Box::pin(async move {
      match outcome.await {
        laufey::MessageDialogOutcome::Answered(i) => {
          MessageBoxOutcome::Answered(i)
        }
        laufey::MessageDialogOutcome::Cancelled => MessageBoxOutcome::Cancelled,
        laufey::MessageDialogOutcome::Failed => MessageBoxOutcome::Failed,
      }
    })
  }

  fn clipboard_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::ClipboardCapabilitiesInfo {
    let c = laufey::clipboard_capabilities();
    deno_runtime::ops::desktop::ClipboardCapabilitiesInfo {
      text: c.text,
      html: c.html,
      image: c.image,
      formats: c.formats,
      change_events: c.change_events,
    }
  }

  fn read_clipboard_html(&self) -> Option<String> {
    laufey::read_clipboard_html()
  }

  fn write_clipboard_html(&self, html: &str, text: Option<&str>) -> bool {
    laufey::write_clipboard_html(html, text)
  }

  fn read_clipboard_image(&self) -> Option<Vec<u8>> {
    laufey::read_clipboard_image()
  }

  fn write_clipboard_image(&self, png: &[u8]) -> bool {
    laufey::write_clipboard_image(png)
  }

  fn read_clipboard_formats(&self) -> Option<Vec<String>> {
    laufey::read_clipboard_formats()
  }

  // --- Global shortcuts, launch at login, DevTools (laufey API 40) ---

  fn platform_features(&self) -> Option<String> {
    laufey::platform_features()
  }

  fn kernel_sandbox(&self) -> Option<(&'static str, String)> {
    kernel_start::report()
  }

  fn open_external(&self, url: &str) -> bool {
    kernel_start::open_external(url)
  }

  fn tray_unavailable_reason(&self) -> Option<String> {
    laufey::tray_unavailable_reason()
  }

  fn title_bar_preferences(&self) -> Option<String> {
    laufey::title_bar_preferences()
  }

  fn secret_store_supported(&self) -> bool {
    laufey::secret_store_supported()
  }

  fn secret_request(
    &self,
    request: &deno_runtime::ops::desktop::SecretRequest,
  ) -> deno_runtime::ops::desktop::SecretOutcome {
    use deno_runtime::ops::desktop::SecretOutcome;
    // 0 asks the backend for its default (20 s).
    let timeout = std::time::Duration::from_millis(u64::from(
      request.timeout_ms.unwrap_or(0),
    ));
    let result = match request.op.as_str() {
      "get" => {
        laufey::secret_lookup(&request.service, &request.account, timeout)
      }
      "set" => laufey::secret_store(
        &request.service,
        &request.account,
        request.label.as_deref().unwrap_or(""),
        request.value.as_deref().unwrap_or(""),
        timeout,
      )
      .map(|_| None),
      "delete" => {
        laufey::secret_delete(&request.service, &request.account, timeout)
          .map(|_| None)
      }
      other => {
        return SecretOutcome::Invalid(format!("unknown op {other}"));
      }
    };
    match result {
      Ok(v) => SecretOutcome::Ok(v),
      Err(laufey::SecretError::NotSupported) => SecretOutcome::Unsupported,
      Err(laufey::SecretError::Unavailable(r)) => SecretOutcome::Unavailable(r),
      Err(laufey::SecretError::Failed(r)) => SecretOutcome::Invalid(r),
    }
  }

  fn system_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::SystemCapabilitiesInfo {
    let c = laufey::system_capabilities();
    deno_runtime::ops::desktop::SystemCapabilitiesInfo {
      global_shortcuts: c.global_shortcuts(),
      shortcuts_user_binds: c.shortcuts_user_binds(),
      launch_at_login: c.launch_at_login(),
      devtools: c.devtools(),
    }
  }

  fn register_shortcut(
    &self,
    accelerator: &str,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::ShortcutRegisterInfo,
  > {
    use deno_runtime::ops::desktop::ShortcutRegisterInfo;
    self.shortcut_handler.call_once(|| {
      let tx = self.event_tx.clone();
      laufey::on_shortcut(move |accelerator| {
        let _ =
          tx.try_send(deno_runtime::ops::desktop::DesktopEvent::Shortcut {
            accelerator: accelerator.to_string(),
          });
      });
    });
    let result = laufey::register_shortcut(accelerator);
    Box::pin(async move {
      match result.await {
        Ok(canonical) => ShortcutRegisterInfo::ok(canonical),
        Err(e) => ShortcutRegisterInfo::err(e.code()),
      }
    })
  }

  fn unregister_shortcut(&self, accelerator: &str) -> bool {
    laufey::unregister_shortcut(accelerator)
  }

  fn unregister_all_shortcuts(&self) {
    laufey::unregister_all_shortcuts();
  }

  fn list_shortcuts(&self) -> Vec<String> {
    laufey::shortcuts()
  }

  fn canonical_accelerator(&self, accelerator: &str) -> Option<String> {
    laufey::canonical_accelerator(accelerator)
  }

  fn launch_at_login(&self) -> &'static str {
    login_item_state_str(laufey::launch_at_login())
  }

  fn set_launch_at_login(&self, enabled: bool) -> Result<&'static str, String> {
    laufey::set_launch_at_login(enabled).map(login_item_state_str)
  }

  fn close_devtools(&self, window_id: u32) {
    if dev_switches::get().mux_ws.is_some() {
      // `openDevtools()` opened the unified DevTools window (dev mode).
      // Take the id and release both locks BEFORE closing: the native close
      // runs the window's close handlers, which take `closed_windows` (the
      // Notification.close() deadlock had the same shape).
      let id = self.devtools_window.lock().unwrap().take();
      if let Some(id) = id
        && !self.is_closed(id)
      {
        self.close_book().close(id);
      }
      return;
    }
    laufey::Window::from_id(window_id).close_devtools();
  }

  fn is_devtools_open(&self, window_id: u32) -> bool {
    if dev_switches::get().mux_ws.is_some() {
      return self.open_devtools_window().is_some();
    }
    laufey::Window::from_id(window_id).is_devtools_open()
  }

  fn devtools_enabled(&self, window_id: u32) -> bool {
    if window_id == 0 || dev_switches::get().mux_ws.is_some() {
      return laufey::devtools_enabled();
    }
    laufey::Window::from_id(window_id).is_devtools_enabled()
  }

  fn set_clipboard_watch(&self, on: bool) {
    if on {
      let tx = self.event_tx.clone();
      laufey::on_clipboard_change(move || {
        let _ = tx
          .try_send(deno_runtime::ops::desktop::DesktopEvent::ClipboardChange);
      });
    } else {
      laufey::clear_clipboard_change_handler();
    }
  }

  fn set_window_state(
    &self,
    window_id: u32,
    action: deno_runtime::ops::desktop::WindowAction,
  ) {
    use deno_runtime::ops::desktop::WindowAction;
    let w = laufey::Window::from_id(window_id);
    match action {
      WindowAction::Maximize => w.maximize(),
      WindowAction::Unmaximize => w.unmaximize(),
      WindowAction::Minimize => w.minimize(),
      WindowAction::Restore => w.restore(),
      WindowAction::EnterFullscreen => w.set_fullscreen(true),
      WindowAction::LeaveFullscreen => w.set_fullscreen(false),
    }
  }

  fn get_window_state(
    &self,
    window_id: u32,
  ) -> deno_runtime::ops::desktop::WindowStateInfo {
    let s = laufey::Window::from_id(window_id).get_state();
    deno_runtime::ops::desktop::WindowStateInfo {
      maximized: s.maximized,
      minimized: s.minimized,
      fullscreen: s.fullscreen,
    }
  }

  fn set_size_constraints(&self, window_id: u32, c: [i32; 4]) {
    laufey::Window::from_id(window_id).set_size_constraints(
      laufey::SizeConstraints {
        min_width: c[0],
        min_height: c[1],
        max_width: c[2],
        max_height: c[3],
      },
    );
  }

  fn get_size_constraints(&self, window_id: u32) -> [i32; 4] {
    let c = laufey::Window::from_id(window_id).get_size_constraints();
    [c.min_width, c.min_height, c.max_width, c.max_height]
  }

  fn screens(&self) -> Vec<deno_runtime::ops::desktop::ScreenInfo> {
    laufey::screens().iter().map(screen_info).collect()
  }

  fn window_screen_id(&self, window_id: u32) -> Option<i64> {
    laufey::Window::from_id(window_id).get_screen_id()
  }

  fn window_order(&self) -> Option<Vec<u32>> {
    laufey::window_z_order()
  }

  fn pointer(&self) -> Option<deno_runtime::ops::desktop::PointerInfo> {
    laufey::pointer_state().map(|p| deno_runtime::ops::desktop::PointerInfo {
      x: p.x,
      y: p.y,
      buttons: p.buttons,
      window_id: p.window_id,
    })
  }

  fn set_titlebar_style(&self, window_id: u32, style: i32) -> bool {
    let style = match style {
      0 => laufey::TitlebarStyle::Default,
      1 => laufey::TitlebarStyle::Hidden,
      2 => laufey::TitlebarStyle::HiddenInset,
      _ => return false,
    };
    laufey::Window::from_id(window_id).set_titlebar_style(style)
  }

  fn set_title_visibility(&self, window_id: u32, visibility: i32) -> bool {
    let Some(visibility) = laufey_title_visibility(visibility) else {
      return false;
    };
    laufey::Window::from_id(window_id).set_title_visibility(visibility)
  }

  fn set_toolbar_style(&self, window_id: u32, style: i32) -> bool {
    let Some(style) = laufey_toolbar_style(style) else {
      return false;
    };
    laufey::Window::from_id(window_id).set_toolbar_style(style)
  }

  // --- Embedded web views (laufey API 58) ---

  fn webview_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::WebViewCapabilitiesInfo {
    let c = laufey::webview_capabilities();
    let ex = laufey::webview_capabilities_ex();
    deno_runtime::ops::desktop::WebViewCapabilitiesInfo {
      supported: c.supported(),
      engine: if c.supported() {
        c.engine().map(|e| e.name())
      } else {
        None
      },
      capture: c.capture(),
      evaluate: c.evaluate(),
      persistent_partitions: c.persistent_partitions(),
      permission_prompts: c.permission_prompts(),
      z_order: c.z_order(),
      zoom: c.zoom(),
      find: c.find(),
      dev_tools: c.devtools(),
      context_menu: c.context_menu(),
      print: c.print(),
      clipboard: c.clipboard(),
      menu_accelerators: c.menu_accelerators(),
      unhandled_keys: c.unhandled_keys(),
      forward_keys: c.forward_keys(),
      blur: c.blur(),
      key_up: c.key_up(),
      forward_keys_before_menu: c.forward_keys_before_menu(),
      download_events: c.download_events(),
      download_pause: c.download_pause(),
      permission_requests: c.permission_requests(),
      webauthn: if c.webauthn_platform() {
        Some("platform")
      } else if c.webauthn_security_key() {
        Some("security-key")
      } else {
        None
      },
      webauthn_provider: c.webauthn_provider(),
      popup_windows: c.popup_windows(),
      clear_data: c.clear_data(),
      content_blocking: c.content_blocking(),
      content_blocked_count: c.content_blocked_count(),
      file_url: ex.file_url(),
      tls_info: ex.tls_info(),
      cert_error: ex.cert_error(),
      process_lifecycle: ex.process_lifecycle(),
      process_responsive: ex.process_responsive(),
      process_info: ex.process_info(),
      third_party_cookies: ex.third_party_cookies(),
      gpc_js: ex.gpc_js(),
      gpc_header: ex.gpc_header(),
      inspectable: ex.inspectable(),
      print_to_pdf: ex.print_to_pdf(),
      picture_in_picture: ex.picture_in_picture(),
      media_controls: ex.media_controls(),
      media_session: ex.media_session(),
      // Local token-gated Rust CDP server works on every engine that supports
      // web views (native on WebView2/CEF, bridge on WKWebView/WebKitGTK).
      cdp: c.supported(),
      cdp_native: ex.cdp_native(),
      extensions: ex.extensions(),
      suspend: ex.suspend(),
      capture_full_page: ex.capture_full_page(),
      capture_clip: ex.capture_clip(),
      cookies: ex.cookies(),
      isolated_process: ex.isolated_process(),
      autoplay_policy: ex.autoplay_policy(),
      background_color: ex.background_color(),
      media_playback_suspension: ex.media_playback_suspension(),
      download_url: ex.download_url(),
    }
  }

  fn create_webview(
    &self,
    window_id: u32,
    options: deno_runtime::ops::desktop::WebViewOptionsInfo,
  ) -> Result<u32, &'static str> {
    // The backend keeps the handler until the view's "closed" event, which
    // may never come before the runtime is gone: it holds the queue weakly
    // (as a binding's handler does), and never blocks the thread it is
    // called on (try_send).
    let tx = self.event_tx.downgrade();
    laufey::create_webview(
      window_id,
      &laufey_webview_options(options),
      move |event: laufey::WebViewEvent| {
        if let Some(tx) = tx.upgrade() {
          let _ = tx.try_send(webview_desktop_event(event));
        }
      },
    )
    .map(|view| view.id())
    .map_err(|e| e.code())
  }

  fn webview_set_bounds(
    &self,
    webview_id: u32,
    bounds: deno_runtime::ops::desktop::WebViewBoundsInfo,
  ) -> bool {
    laufey::WebView::from_id(webview_id)
      .set_bounds(laufey_webview_bounds(bounds))
  }

  fn webview_set_visible(&self, webview_id: u32, visible: bool) -> bool {
    laufey::WebView::from_id(webview_id).set_visible(visible)
  }

  fn webview_navigate(
    &self,
    webview_id: u32,
    url: &str,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .navigate(url)
      .map_err(|e| e.code())
  }

  fn webview_command(&self, webview_id: u32, command: u32) -> bool {
    let view = laufey::WebView::from_id(webview_id);
    match webview_command(command) {
      Some(WebViewCommand::Back) => view.back(),
      Some(WebViewCommand::Forward) => view.forward(),
      Some(WebViewCommand::Reload { ignore_cache }) => {
        view.reload(ignore_cache)
      }
      Some(WebViewCommand::Stop) => view.stop(),
      Some(WebViewCommand::Focus) => view.focus(),
      Some(WebViewCommand::Raise) => view.raise(),
      Some(WebViewCommand::Lower) => view.lower(),
      Some(WebViewCommand::Blur) => view.blur(),
      None => false,
    }
  }

  fn webview_state(&self, webview_id: u32) -> Option<String> {
    laufey::WebView::from_id(webview_id).state()
  }

  fn webview_evaluate(
    &self,
    webview_id: u32,
    script: String,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).evaluate(&script, move |result| {
      let _ = tx.send(result.map_err(|f| (f.code, f.message)));
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_capture(
    &self,
    webview_id: u32,
    format: u32,
    quality: u8,
    scale: Option<f64>,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<Vec<u8>, (&'static str, String)>,
  > {
    let Some(format) = laufey_capture_format(format) else {
      return Box::pin(async {
        Err(("invalid", "format must be png or jpeg".to_string()))
      });
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).capture(
      format,
      quality.min(100),
      scale,
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_close(&self, webview_id: u32) -> bool {
    laufey::WebView::from_id(webview_id).close()
  }

  fn webview_set_z_order(&self, webview_id: u32, z_order: i32) -> bool {
    laufey::WebView::from_id(webview_id).set_z_order(z_order)
  }

  fn webview_set_zoom(&self, webview_id: u32, factor: f64) -> bool {
    laufey::WebView::from_id(webview_id).set_zoom(factor)
  }

  fn webview_zoom(&self, webview_id: u32) -> Option<f64> {
    laufey::WebView::from_id(webview_id).zoom()
  }

  fn webview_find(
    &self,
    webview_id: u32,
    text: &str,
    forward: bool,
    match_case: bool,
  ) -> bool {
    laufey::WebView::from_id(webview_id).find(text, forward, match_case)
  }

  fn webview_stop_find(&self, webview_id: u32) -> bool {
    laufey::WebView::from_id(webview_id).stop_find()
  }

  fn webview_load_file(
    &self,
    webview_id: u32,
    file_url: &str,
    read_access_url: &str,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .load_file(file_url, read_access_url)
      .map_err(|e| e.code())
  }

  fn webview_security_info(
    &self,
    webview_id: u32,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).security_info(move |result| {
      let _ = tx.send(
        result
          .map(|raw| enrich_security_json(&raw))
          .map_err(|f| (f.code, f.message)),
      );
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_cert_error_respond(
    &self,
    webview_id: u32,
    request_id: u64,
    allow: bool,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .cert_error_respond(request_id, allow)
      .map_err(|e| e.code())
  }

  fn webview_terminate_process(
    &self,
    webview_id: u32,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .terminate_process()
      .map_err(|e| e.code())
  }

  fn webview_process_info(
    &self,
    webview_id: u32,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).process_info(move |result| {
      let _ = tx.send(result.map_err(|f| (f.code, f.message)));
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_set_privacy_policy(
    &self,
    partition: Option<String>,
    policy_json: String,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<(), (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_set_privacy_policy(
      partition.as_deref(),
      &policy_json,
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_set_inspectable(
    &self,
    webview_id: u32,
    inspectable: bool,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .set_inspectable(inspectable)
      .map_err(|e| e.code())
  }

  fn webview_is_inspectable(
    &self,
    webview_id: u32,
  ) -> Result<bool, &'static str> {
    laufey::WebView::from_id(webview_id)
      .is_inspectable()
      .map_err(|e| e.code())
  }

  fn webview_print_to_pdf(
    &self,
    webview_id: u32,
    options_json: Option<String>,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<Vec<u8>, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).print_to_pdf(
      options_json.as_deref(),
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_set_muted(
    &self,
    webview_id: u32,
    muted: bool,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .set_muted(muted)
      .map_err(|e| e.code())
  }

  fn webview_is_muted(&self, webview_id: u32) -> Result<bool, &'static str> {
    laufey::WebView::from_id(webview_id)
      .is_muted()
      .map_err(|e| e.code())
  }

  fn webview_toggle_pip(
    &self,
    webview_id: u32,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).toggle_pip(move |result| {
      let _ = tx.send(result.map_err(|f| (f.code, f.message)));
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_get_media_state(
    &self,
    webview_id: u32,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).get_media_state(move |result| {
      let _ = tx.send(result.map_err(|f| (f.code, f.message)));
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_cdp_send(
    &self,
    webview_id: u32,
    method: &str,
    params_json: &str,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).cdp_send(
      method,
      params_json,
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_cdp_subscribe(
    &self,
    webview_id: u32,
    event_name: &str,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .cdp_subscribe(event_name)
      .map_err(|e| e.code())
  }

  fn webview_cdp_unsubscribe(
    &self,
    webview_id: u32,
    event_name: &str,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .cdp_unsubscribe(event_name)
      .map_err(|e| e.code())
  }

  fn webview_extension_load(
    &self,
    partition: Option<String>,
    path: String,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_extension_load(
      partition.as_deref(),
      &path,
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_extension_list(
    &self,
    partition: Option<String>,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_extension_list(partition.as_deref(), move |result| {
      let _ = tx.send(result.map_err(|f| (f.code, f.message)));
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_extension_set_enabled(
    &self,
    partition: Option<String>,
    extension_id: String,
    enabled: bool,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<(), (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_extension_set_enabled(
      partition.as_deref(),
      &extension_id,
      enabled,
      move |result| {
        let _ = tx.send(result.map(|_| ()).map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_extension_remove(
    &self,
    partition: Option<String>,
    extension_id: String,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<(), (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_extension_remove(
      partition.as_deref(),
      &extension_id,
      move |result| {
        let _ = tx.send(result.map(|_| ()).map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_extension_open_popup(
    &self,
    partition: Option<String>,
    extension_id: &str,
    webview_id: u32,
  ) -> Result<(), &'static str> {
    laufey::webview_extension_open_popup(
      partition.as_deref(),
      extension_id,
      webview_id,
    )
    .map_err(|e| e.code())
  }

  fn webview_extension_respond_permission(
    &self,
    request_id: u64,
    allow: bool,
  ) -> Result<(), &'static str> {
    laufey::webview_extension_respond_permission(request_id, allow)
      .map_err(|e| e.code())
  }

  fn webview_set_suspended(
    &self,
    webview_id: u32,
    suspended: bool,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).set_suspended(
      suspended,
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_is_suspended(
    &self,
    webview_id: u32,
  ) -> Result<bool, &'static str> {
    laufey::WebView::from_id(webview_id)
      .is_suspended()
      .map_err(|e| e.code())
  }

  fn webview_capture_ex(
    &self,
    webview_id: u32,
    options_json: &str,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<Vec<u8>, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::WebView::from_id(webview_id).capture_ex(
      Some(options_json),
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_list_cookies(
    &self,
    partition: Option<String>,
    domain: Option<String>,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_list_cookies(
      partition.as_deref(),
      domain.as_deref(),
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_delete_cookie(
    &self,
    partition: Option<String>,
    cookie_json: String,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Result<String, (&'static str, String)>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_delete_cookie(
      partition.as_deref(),
      &cookie_json,
      move |result| {
        let _ = tx.send(result.map_err(|f| (f.code, f.message)));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn webview_set_now_playing(
    &self,
    webview_id: u32,
    metadata_json: Option<&str>,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .set_now_playing(metadata_json)
      .map_err(|e| e.code())
  }

  fn webview_pause_all_media_playback(
    &self,
    webview_id: u32,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .pause_all_media_playback()
      .map_err(|e| e.code())
  }

  fn webview_set_media_playback_suspended(
    &self,
    webview_id: u32,
    suspended: bool,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .set_media_playback_suspended(suspended)
      .map_err(|e| e.code())
  }

  fn is_app_active(&self) -> bool {
    laufey::is_app_active()
  }

  fn window_download_url(
    &self,
    window_id: u32,
    url: &str,
    options_json: Option<&str>,
  ) -> Result<(), &'static str> {
    laufey::window_download_url(window_id, url, options_json)
      .map_err(|e| e.code())
  }

  fn webview_download_url(
    &self,
    webview_id: u32,
    url: &str,
    options_json: Option<&str>,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .download_url(url, options_json)
      .map_err(|e| e.code())
  }

  fn get_accessibility_settings(
    &self,
  ) -> deno_runtime::ops::desktop::AccessibilitySettingsInfo {
    laufey::get_accessibility_settings()
      .and_then(|json| serde_json::from_str(&json).ok())
      .unwrap_or_default()
  }

  fn webview_open_devtools(&self, webview_id: u32) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .open_devtools()
      .map_err(|e| e.code())
  }

  fn webview_print(&self, webview_id: u32) -> bool {
    laufey::WebView::from_id(webview_id).print()
  }

  fn webview_set_forward_keys(&self, webview_id: u32, keys: &[String]) -> bool {
    laufey::WebView::from_id(webview_id).set_forward_keys(keys)
  }

  fn webview_download_control(
    &self,
    webview_id: u32,
    download_id: u32,
    action: deno_runtime::ops::desktop::WebViewDownloadAction,
    path: Option<&str>,
  ) -> Result<(), &'static str> {
    use deno_runtime::ops::desktop::WebViewDownloadAction as Action;
    let action = match action {
      Action::Save => laufey::DownloadAction::Save(path.unwrap_or_default()),
      Action::SaveAs => laufey::DownloadAction::SaveAs,
      Action::Cancel => laufey::DownloadAction::Cancel,
      Action::Pause => laufey::DownloadAction::Pause,
      Action::Resume => laufey::DownloadAction::Resume,
    };
    laufey::WebView::from_id(webview_id)
      .download_control(download_id, action)
      .map_err(|e| e.code())
  }

  fn webview_permission_respond(
    &self,
    webview_id: u32,
    request_id: u32,
    allow: bool,
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .permission_respond(request_id, allow)
      .map_err(|e| e.code())
  }

  fn set_webauthn_provider(
    &self,
    flags: Option<deno_runtime::ops::desktop::WebAuthnProviderFlagsInfo>,
  ) -> bool {
    if !laufey::webauthn_provider_supported() {
      return false;
    }
    let Some(flags) = flags else {
      // laufey fails every unanswered ceremony with NotAllowedError.
      laufey::clear_webauthn_provider();
      return true;
    };
    // laufey API 63: the backend calls the handler on its UI thread for each
    // ceremony a page starts and keeps it for the rest of the process, so it
    // holds the queue weakly (as a binding's handler does) and never blocks
    // (try_send). A request the runtime can't take (the queue closed, or
    // full of events that are never dropped) is answered at once, from the
    // handler, which laufey allows: the page gets NotAllowedError instead of
    // waiting for its timeout. The document is never logged: it carries the
    // page's challenge and client data.
    let tx = self.event_tx.downgrade();
    laufey::set_webauthn_provider(
      laufey::WebAuthnProviderFlags {
        platform: flags.platform,
        conditional: flags.conditional,
      },
      move |event| {
        use deno_runtime::ops::desktop::DesktopEvent;
        match event {
          laufey::WebAuthnProviderEvent::Request { id, json } => {
            let sent = tx.upgrade().is_some_and(|tx| {
              tx.try_send(DesktopEvent::WebAuthnRequest {
                request_id: id,
                json,
              })
              .is_ok()
            });
            if !sent {
              laufey::webauthn_provider_respond(
                id,
                deno_runtime::ops::desktop::WEBAUTHN_PROVIDER_NOT_ALLOWED,
              );
            }
          }
          laufey::WebAuthnProviderEvent::Cancel { id } => {
            if let Some(tx) = tx.upgrade() {
              let _ =
                tx.try_send(DesktopEvent::WebAuthnCancel { request_id: id });
            }
          }
        }
      },
    );
    true
  }

  fn webauthn_provider_respond(
    &self,
    request_id: u64,
    response_json: &str,
  ) -> bool {
    laufey::webauthn_provider_respond(request_id, response_json)
  }

  fn webview_clear_data(
    &self,
    partition: Option<String>,
    kinds: u32,
    since_ms: i64,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::ClearDataResult,
  > {
    // laufey API 65: `done` runs exactly once, on any thread (maybe before
    // webview_clear_data returns); a refused call answers at once.
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_clear_data(
      partition.as_deref(),
      laufey::ClearDataKinds(kinds),
      clear_data_since(since_ms),
      move |result| {
        let _ = tx.send(clear_data_result(result));
      },
    );
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(webview_request_dropped()))
    })
  }

  fn default_browser_status(
    &self,
  ) -> (deno_runtime::ops::desktop::DefaultBrowserResult, String) {
    // laufey API 65: blocks briefly (LaunchServices, COM, xdg-settings); the
    // op calls it on the blocking pool.
    let (result, status) = laufey::default_browser_status();
    (default_browser_result(result), status)
  }

  fn set_default_browser(
    &self,
  ) -> deno_runtime::ops::desktop::DesktopFuture<(
    deno_runtime::ops::desktop::DefaultBrowserResult,
    String,
  )> {
    // laufey API 65: the callback runs exactly once, on a worker thread,
    // once the OS (or the user, in macOS's confirmation) answered.
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::set_default_browser(move |result, status| {
      let _ = tx.send((default_browser_result(result), status));
    });
    Box::pin(
      async move { rx.await.unwrap_or_else(|_| default_browser_dropped()) },
    )
  }

  fn content_rule_actions(&self) -> u32 {
    laufey::webview_content_rule_actions().0
  }

  fn content_rules_add(
    &self,
    identifier: String,
    json: String,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::ContentRulesResult,
  > {
    // laufey API 66: `done` runs exactly once, on any thread (maybe before
    // webview_content_rules_add returns), once the list is compiled and
    // applied wherever it is assigned; a refused call answers at once. The
    // list is never logged: its rules name the sites the user visits.
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_content_rules_add(&identifier, &json, move |result| {
      let _ =
        tx.send(content_rules_result(result.map(|unenforced| unenforced.0)));
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(content_rules_dropped()))
    })
  }

  fn content_rules_remove(
    &self,
    identifier: String,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    deno_runtime::ops::desktop::ContentRulesResult,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::webview_content_rules_remove(&identifier, move |result| {
      let _ = tx.send(content_rules_result(result.map(|()| 0)));
    });
    Box::pin(async move {
      rx.await.unwrap_or_else(|_| Err(content_rules_dropped()))
    })
  }

  fn content_rules_set(
    &self,
    webview_id: u32,
    identifiers: Option<&[String]>,
  ) -> Result<(), &'static str> {
    let names = identifiers.map(str_refs);
    laufey::WebView::from_id(webview_id)
      .set_content_rules(names.as_deref())
      .map_err(|e| e.code())
  }

  fn content_rules_set_partition(
    &self,
    partition: &str,
    identifiers: &[String],
  ) -> Result<(), &'static str> {
    laufey::webview_content_rules_set_partition(
      Some(partition),
      &str_refs(identifiers),
    )
    .map_err(|e| e.code())
  }

  fn content_rules_allow_sites(
    &self,
    webview_id: u32,
    hosts: &[String],
  ) -> Result<(), &'static str> {
    laufey::WebView::from_id(webview_id)
      .allow_content_rules_sites(&str_refs(hosts))
      .map_err(|e| e.code())
  }

  fn content_blocked_count(&self, webview_id: u32) -> Option<u64> {
    laufey::WebView::from_id(webview_id).content_blocked_count()
  }

  fn autofill_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::AutofillCapabilitiesInfo {
    autofill_capabilities_info(laufey::autofill_capabilities())
  }

  fn set_autofill_handler(&self, enabled: bool) -> bool {
    if !laufey::autofill_capabilities().supported() {
      return false;
    }
    if !enabled {
      // laufey drops the events the handler hasn't answered; pages need no
      // answer.
      laufey::clear_autofill_handler();
      return true;
    }
    // laufey API 67: the backend calls the handler on its UI thread for each
    // event and keeps it until it is cleared, so it holds the queue weakly
    // (as a binding's handler does) and never blocks (try_send). An event
    // the runtime can't take needs no answer: it waits unanswered, as laufey
    // allows. The event is never logged: a "submit" carries the fields'
    // values.
    let tx = self.event_tx.downgrade();
    laufey::set_autofill_handler(move |event: laufey::AutofillEvent| {
      if let Some(tx) = tx.upgrade() {
        let _ =
          tx.try_send(deno_runtime::ops::desktop::DesktopEvent::Autofill {
            event_id: event.id,
            json: event.json,
          });
      }
    });
    true
  }

  fn autofill_respond(
    &self,
    event_id: u64,
    answer_json: &str,
  ) -> deno_runtime::ops::desktop::AutofillRespondStatus {
    autofill_respond_status(laufey::autofill_respond(event_id, answer_json))
  }

  fn fedcm_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::FedcmCapabilitiesInfo {
    fedcm_capabilities_info(laufey::fedcm_capabilities())
  }

  fn set_fedcm_handler(&self, enabled: bool) -> bool {
    if !fedcm_capabilities_info(laufey::fedcm_capabilities()).supported() {
      return false;
    }
    if !enabled {
      // laufey rejects every unanswered request with NotAllowedError.
      laufey::clear_fedcm_handler();
      return true;
    }
    // laufey API 68: the backend calls the handler on its UI thread for each
    // request and keeps it until it is cleared, so it holds the queue weakly
    // (as a binding's handler does) and never blocks (try_send). A request
    // the runtime can't take (the queue closed, or full of events that are
    // never dropped) is cancelled at once, from the handler, which laufey
    // allows: the page gets NotAllowedError instead of waiting. The event is
    // never logged: it carries the user's accounts (names, emails).
    let tx = self.event_tx.downgrade();
    laufey::set_fedcm_handler(move |event: laufey::FedcmEvent| {
      let (event, request_id) = fedcm_event(event);
      let sent = tx.upgrade().is_some_and(|tx| tx.try_send(event).is_ok());
      if let (false, Some(id)) = (sent, request_id) {
        laufey::fedcm_respond(
          id,
          deno_runtime::ops::desktop::FEDCM_CANCEL_ANSWER,
        );
      }
    });
    true
  }

  fn fedcm_respond(&self, request_id: u64, answer_json: &str) -> bool {
    laufey::fedcm_respond(request_id, answer_json)
  }

  fn menu_snapshot(
    &self,
    kind: deno_runtime::ops::desktop::MenuSnapshotKind,
    window_id: u32,
  ) -> Option<String> {
    use deno_runtime::ops::desktop::MenuSnapshotKind as Kind;
    laufey::menu_snapshot(match kind {
      Kind::Application => laufey::MenuKind::Application { window_id },
      Kind::Dock => laufey::MenuKind::Dock,
    })
  }

  fn set_traffic_light_position(
    &self,
    window_id: u32,
    position: Option<(i32, i32)>,
  ) -> bool {
    laufey::Window::from_id(window_id).set_traffic_light_position(position)
  }

  fn set_backdrop(&self, window_id: u32, backdrop: i32, material: i32) -> bool {
    let Some(backdrop) = laufey_backdrop(backdrop, material) else {
      return false;
    };
    laufey::Window::from_id(window_id).set_backdrop(backdrop)
  }

  fn set_backdrop_with_options(
    &self,
    window_id: u32,
    backdrop: i32,
    material: i32,
    options: deno_runtime::ops::desktop::BackdropOptions,
  ) -> bool {
    let Some(backdrop) = laufey_backdrop(backdrop, material) else {
      return false;
    };
    laufey::Window::from_id(window_id)
      .set_backdrop_with_options(backdrop, laufey_backdrop_options(options))
      .unwrap_or(false)
  }

  fn get_normal_bounds(&self, window_id: u32) -> Option<(i32, i32, i32, i32)> {
    let r = laufey::Window::from_id(window_id).get_normal_bounds()?;
    Some((r.x, r.y, r.width, r.height))
  }

  fn set_quit_on_last_window_closed(&self, quit: bool) {
    self
      .quit_on_last_window_closed
      .store(quit, Ordering::Release);
    laufey::set_quit_on_last_window_closed(quit);
  }

  fn note_surface_attached(&self, window_id: u32) {
    self.surface_windows.lock().unwrap().insert(window_id);
  }

  fn close_reply(&self, window_id: u32, prevented: bool) {
    if self.pending_closes.reply(window_id, prevented)
      == deno_runtime::ops::desktop::CloseDecision::Close
    {
      self.close_book().close(window_id);
    }
  }

  fn set_application_menu(
    &self,
    window_id: u32,
    menu: Vec<denort::desktop::MenuItem>,
  ) {
    let menu = menu
      .into_iter()
      .map(desktop_menu_item_to_laufey_menu_item)
      .collect::<Vec<_>>();
    let tx = self.event_tx.clone();
    laufey::Window::from_id(window_id).set_menu(&menu, move |id: &str| {
      let _ =
        tx.try_send(deno_runtime::ops::desktop::DesktopEvent::AppMenuClick {
          window_id,
          id: id.to_string(),
        });
    });
  }

  fn show_context_menu(
    &self,
    window_id: u32,
    x: i32,
    y: i32,
    menu: Vec<denort::desktop::MenuItem>,
  ) {
    let menu = menu
      .into_iter()
      .map(desktop_menu_item_to_laufey_menu_item)
      .collect::<Vec<_>>();
    let tx = self.event_tx.clone();
    let close_tx = self.event_tx.clone();
    // laufey API 41: the close callback fires once, after the click (if
    // any), so JS can resolve showContextMenu() with the chosen id.
    laufey::Window::from_id(window_id).show_context_menu_with_close(
      x,
      y,
      &menu,
      move |id: &str| {
        let _ = tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::ContextMenuClick {
            window_id,
            id: id.to_string(),
          },
        );
      },
      move || {
        let _ = close_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::ContextMenuClose {
            window_id,
          },
        );
      },
    );
  }

  /// macOS only: AppKit lets only the main thread touch an `NSView`, which
  /// wgpu does to create a Metal surface (denoland/deno#36738). Other
  /// platforms run `f` inline, as the default does.
  #[cfg(target_os = "macos")]
  fn run_on_ui_thread(&self, f: Box<dyn FnOnce() + Send>) {
    if let Err(e) = laufey::try_run_on_ui_thread(f) {
      log::warn!("could not run a task on the UI thread: {e}");
    }
  }

  fn get_raw_window_handle(
    &self,
    window_id: u32,
  ) -> Result<
    (
      raw_window_handle::RawWindowHandle,
      raw_window_handle::RawDisplayHandle,
    ),
    deno_error::JsErrorBox,
  > {
    let window = laufey::Window::from_id(window_id);
    raw_window_handles(
      window.get_window_handle_type(),
      window.get_window_handle(),
      window.get_display_handle(),
    )
  }

  fn sync_dialog_began(&self) {
    self.pending_closes.dialog_began();
  }

  fn sync_dialog_ended(&self) {
    self.pending_closes.dialog_ended();
  }

  // laufey API 45: try_* tell "nothing could be shown" from a cancel.
  fn alert(
    &self,
    title: &str,
    message: &str,
  ) -> Result<(), deno_runtime::ops::desktop::DialogUnsupported> {
    laufey::try_alert(title, message)
      .map_err(|_| deno_runtime::ops::desktop::DialogUnsupported)
  }

  fn confirm(
    &self,
    title: &str,
    message: &str,
  ) -> Result<bool, deno_runtime::ops::desktop::DialogUnsupported> {
    laufey::try_confirm(title, message)
      .map_err(|_| deno_runtime::ops::desktop::DialogUnsupported)
  }

  fn prompt(
    &self,
    title: &str,
    message: &str,
    default_value: &str,
  ) -> Result<Option<String>, deno_runtime::ops::desktop::DialogUnsupported> {
    laufey::try_prompt(title, message, default_value)
      .map_err(|_| deno_runtime::ops::desktop::DialogUnsupported)
  }

  fn read_clipboard_text(&self) -> Option<String> {
    laufey::read_clipboard_text()
  }

  fn write_clipboard_text(&self, text: &str) {
    laufey::write_clipboard_text(text);
  }

  fn set_dock_badge(&self, text: &str) {
    laufey::set_dock_badge(laufey_dock_badge(text));
  }

  fn set_dock_progress(
    &self,
    value: Option<f64>,
    mode: deno_runtime::ops::desktop::DockProgressMode,
  ) {
    laufey::set_dock_progress(value, laufey_dock_progress_mode(mode));
  }

  fn bounce_dock(&self, critical: bool) {
    laufey::bounce_dock(if critical {
      laufey::DockBounceType::Critical
    } else {
      laufey::DockBounceType::Informational
    });
  }

  fn set_dock_menu(&self, menu: Option<Vec<denort::desktop::MenuItem>>) {
    match menu {
      Some(menu) => {
        let menu = menu
          .into_iter()
          .map(desktop_menu_item_to_laufey_menu_item)
          .collect::<Vec<_>>();
        let tx = self.event_tx.clone();
        laufey::set_dock_menu(&menu, move |id: &str| {
          let _ = tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::DockMenuClick {
              id: id.to_string(),
            },
          );
        });
      }
      None => laufey::clear_dock_menu(),
    }
  }

  fn set_dock_visible(&self, visible: bool) {
    laufey::set_dock_visible(visible);
  }

  fn create_tray(&self) -> u32 {
    let tray = laufey::TrayIcon::new();
    let tray_id = tray.id();
    if tray_id == 0 {
      return 0;
    }
    // laufey API 50: every event with its detail where the backend has
    // them; the plain click / double-click handlers otherwise (an
    // AppIndicator tray on Linux reports neither).
    let event_tx = self.event_tx.clone();
    let detailed = laufey::tray_capabilities() != 0
      && laufey::set_tray_event_handler(
        tray_id,
        Some(Box::new(move |e: laufey::TrayEvent| {
          let _ = event_tx.try_send(tray_event(e));
        })),
      );
    let tray = if detailed {
      tray
    } else {
      let click_tx = self.event_tx.clone();
      let tray = tray.on_click(move || {
        let _ = click_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::TrayClick { tray_id },
        );
      });
      let dblclick_tx = self.event_tx.clone();
      tray.set_double_click_handler(move || {
        let _ = dblclick_tx.try_send(
          deno_runtime::ops::desktop::DesktopEvent::TrayDoubleClick { tray_id },
        );
      });
      tray
    };
    self.trays.lock().unwrap().insert(tray_id, tray);
    tray_id
  }

  fn destroy_tray(&self, tray_id: u32) {
    if laufey::tray_capabilities() != 0 {
      // Drops the handler laufey keeps for the id (laufey API 50).
      laufey::set_tray_event_handler(tray_id, None);
    }
    self.trays.lock().unwrap().remove(&tray_id);
  }

  fn set_tray_icon(&self, tray_id: u32, png_bytes: &[u8]) {
    if let Some(tray) = self.trays.lock().unwrap().get(&tray_id) {
      tray.set_icon(png_bytes);
    }
  }

  fn set_tray_icon_dark(&self, tray_id: u32, png_bytes: Option<&[u8]>) {
    if let Some(tray) = self.trays.lock().unwrap().get(&tray_id) {
      tray.set_icon_dark(png_bytes.unwrap_or(&[]));
    }
  }

  fn set_tray_tooltip(&self, tray_id: u32, text: Option<&str>) {
    if let Some(tray) = self.trays.lock().unwrap().get(&tray_id) {
      tray.set_tooltip(text);
    }
  }

  fn set_tray_menu(
    &self,
    tray_id: u32,
    menu: Option<Vec<denort::desktop::MenuItem>>,
  ) {
    let trays = self.trays.lock().unwrap();
    let Some(tray) = trays.get(&tray_id) else {
      return;
    };
    match menu {
      Some(menu) => {
        let menu = menu
          .into_iter()
          .map(desktop_menu_item_to_laufey_menu_item)
          .collect::<Vec<_>>();
        let tx = self.event_tx.clone();
        tray.set_menu(&menu, move |id: &str| {
          let _ = tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::TrayMenuClick {
              tray_id,
              id: id.to_string(),
            },
          );
        });
      }
      None => tray.clear_menu(),
    }
  }

  fn get_tray_bounds(&self, tray_id: u32) -> Option<(i32, i32, i32, i32)> {
    let trays = self.trays.lock().unwrap();
    trays.get(&tray_id)?.get_bounds()
  }

  fn show_notification(
    &self,
    request: &deno_runtime::ops::desktop::NotificationRequest,
  ) -> u32 {
    let tx = self.event_tx.clone();
    let notifications = self.notifications.clone();

    // The id comes with each event (laufey API 41), so an event that
    // arrives before on_event_with_id returned is still routed.
    let handle =
      notification_builder(request).on_event_with_id(move |nid, event| {
        use deno_runtime::ops::desktop::DesktopEvent;
        use laufey::NotificationEvent;
        let is_terminal = matches!(event, NotificationEvent::Closed);
        let desktop_event = match event {
          NotificationEvent::Shown => DesktopEvent::NotificationShow {
            notification_id: nid,
          },
          NotificationEvent::Clicked => DesktopEvent::NotificationClick {
            notification_id: nid,
          },
          NotificationEvent::Closed => DesktopEvent::NotificationClose {
            notification_id: nid,
          },
          NotificationEvent::Action(action) => {
            DesktopEvent::NotificationAction {
              notification_id: nid,
              action,
            }
          }
        };
        let _ = tx.try_send(desktop_event);
        if is_terminal {
          notifications.lock().unwrap().remove(&nid);
        }
      });

    let id = handle.id();
    if id == 0 {
      // Backend doesn't support notifications. Emit a synthetic error
      // event so the user can observe the failure.
      let _ = self.event_tx.try_send(
        deno_runtime::ops::desktop::DesktopEvent::NotificationError {
          notification_id: 0,
        },
      );
      return 0;
    }
    remember_notification(&mut self.notifications.lock().unwrap(), id, handle);
    id
  }

  fn schedule_notification(
    &self,
    request: &deno_runtime::ops::desktop::NotificationRequest,
  ) -> bool {
    // No live callback: its clicks reach the response handler (registered
    // at startup), whichever run of the app they happen in.
    notification_builder(request).show().id() != 0
  }

  fn list_scheduled_notifications(
    &self,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Vec<deno_runtime::ops::desktop::ScheduledNotificationInfo>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::list_scheduled_notifications(move |list| {
      let _ = tx.send(list);
    });
    Box::pin(async move {
      rx.await
        .unwrap_or_default()
        .into_iter()
        .map(scheduled_notification_info)
        .collect()
    })
  }

  fn cancel_notification(&self, tag: &str) {
    laufey::cancel_notification(tag);
  }

  fn list_delivered_notifications(
    &self,
  ) -> deno_runtime::ops::desktop::DesktopFuture<
    Vec<deno_runtime::ops::desktop::ScheduledNotificationInfo>,
  > {
    let (tx, rx) = tokio::sync::oneshot::channel();
    laufey::list_delivered_notifications(move |list| {
      let _ = tx.send(list);
    });
    Box::pin(async move {
      rx.await
        .unwrap_or_default()
        .into_iter()
        .map(scheduled_notification_info)
        .collect()
    })
  }

  fn remove_delivered_notifications(&self, tags: Option<&[String]>) {
    match tags {
      None => laufey::remove_delivered_notifications(None),
      Some(tags) => {
        let refs: Vec<&str> = tags.iter().map(String::as_str).collect();
        laufey::remove_delivered_notifications(Some(&refs));
      }
    }
  }

  fn notification_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::NotificationCapabilitiesInfo {
    let c = laufey::notification_capabilities();
    deno_runtime::ops::desktop::NotificationCapabilitiesInfo {
      show: c.show(),
      schedule: c.schedule(),
      schedule_persists: c.schedule_persists(),
      actions: c.actions(),
      clicks: c.clicks(),
      cold_start: c.cold_start(),
      delivered: c.delivered(),
    }
  }

  fn menu_capabilities(
    &self,
  ) -> deno_runtime::ops::desktop::MenuCapabilitiesInfo {
    let c = laufey::menu_capabilities();
    deno_runtime::ops::desktop::MenuCapabilitiesInfo {
      app_menu: c.app_menu(),
      accelerators: c.accelerators(),
      context_menu: c.context_menu(),
      context_closed: c.context_closed(),
      icons: c.icons(),
      tooltips: c.tooltips(),
      destructive: c.destructive(),
      snapshot: c.snapshot(),
      dock_menu: c.dock_menu(),
      jump_list: c.jump_list(),
    }
  }

  fn request_provisional_notification_permission(
    &self,
    cb: Box<
      dyn FnOnce(deno_runtime::ops::desktop::PermissionState) + Send + 'static,
    >,
  ) {
    laufey::request_permission(
      laufey::PermissionKind::NotificationsProvisional,
      move |status| cb(map_permission_status(status)),
    );
  }

  fn close_notification(&self, notification_id: u32) {
    // Copy the handle out and drop the lock BEFORE closing: the backend may
    // wait for the thread that delivers notification events (Linux runs a
    // close on laufey's own GLib thread, macOS on the main thread), and that
    // thread's event callback takes this lock to forget a closed
    // notification. Holding it across close() deadlocked the two as soon as
    // a close event was in flight.
    let handle = self
      .notifications
      .lock()
      .unwrap()
      .get(&notification_id)
      .copied();
    if let Some(handle) = handle {
      handle.close();
    }
  }

  fn request_notification_permission(
    &self,
    cb: Box<
      dyn FnOnce(deno_runtime::ops::desktop::PermissionState) + Send + 'static,
    >,
  ) {
    laufey::request_permission(
      laufey::PermissionKind::Notifications,
      move |status| cb(map_permission_status(status)),
    );
  }

  fn query_notification_permission(
    &self,
    cb: Box<
      dyn FnOnce(deno_runtime::ops::desktop::PermissionState) + Send + 'static,
    >,
  ) {
    laufey::query_permission(
      laufey::PermissionKind::Notifications,
      move |status| cb(map_permission_status(status)),
    );
  }
}

fn screen_info(s: &laufey::Screen) -> deno_runtime::ops::desktop::ScreenInfo {
  let rect = |r: laufey::Rect| deno_runtime::ops::desktop::DesktopRect {
    x: r.x,
    y: r.y,
    width: r.width,
    height: r.height,
  };
  deno_runtime::ops::desktop::ScreenInfo {
    id: s.id,
    bounds: rect(s.bounds),
    work_area: rect(s.work_area),
    scale_factor: s.scale_factor,
    is_primary: s.is_primary,
  }
}

/// laufey's `LAUFEY_TITLE_*` numbers (what DESKTOP_JS's TITLE_VISIBILITIES
/// passes) to its `TitleVisibility`.
fn laufey_title_visibility(visibility: i32) -> Option<laufey::TitleVisibility> {
  Some(match visibility {
    0 => laufey::TitleVisibility::Visible,
    1 => laufey::TitleVisibility::Hidden,
    _ => return None,
  })
}

/// laufey's `LAUFEY_TOOLBAR_STYLE_*` numbers (what DESKTOP_JS's
/// TOOLBAR_STYLES passes) to its `ToolbarStyle`.
fn laufey_toolbar_style(style: i32) -> Option<laufey::ToolbarStyle> {
  Some(match style {
    0 => laufey::ToolbarStyle::Automatic,
    1 => laufey::ToolbarStyle::Unified,
    2 => laufey::ToolbarStyle::UnifiedCompact,
    3 => laufey::ToolbarStyle::Expanded,
    _ => return None,
  })
}

/// A web view's options, as laufey takes them (validated by the op).
fn laufey_webview_options(
  options: deno_runtime::ops::desktop::WebViewOptionsInfo,
) -> laufey::WebViewOptions {
  laufey::WebViewOptions {
    url: options.url,
    bounds: laufey_webview_bounds(options.bounds),
    partition: options.partition,
    visible: options.visible,
    allow_popups: options.allow_popups,
    downloads: options.downloads,
    permissions: options.permissions,
    user_agent: options.user_agent,
    context_menu: options.context_menu,
    clipboard_read: options.clipboard_read,
    clipboard_write: options.clipboard_write,
    forward_keys: options.forward_keys,
    inspectable: options.inspectable,
    file_url: options.file_url,
    read_access_url: options.read_access_url,
    block_third_party_cookies: options.block_third_party_cookies,
    global_privacy_control: options.global_privacy_control,
    isolated_process: options.isolated_process,
    autoplay_policy: options.autoplay_policy,
    background_color: options.background_color,
  }
}

fn laufey_webview_bounds(
  b: deno_runtime::ops::desktop::WebViewBoundsInfo,
) -> laufey::WebViewBounds {
  laufey::WebViewBounds {
    x: b.x,
    y: b.y,
    width: b.width,
    height: b.height,
  }
}

/// Enriches a security-info or certificate-error JSON object from laufey by
/// decoding `chainDerB64` (base64 X.509 DER certificates) with
/// `laufey::parse_der_certificate` into structured `certificate` (leaf) and
/// `chain` objects (`subject`, `issuer`, `validFromMs`, `validToMs`,
/// `sha256Fingerprint`, `pem`) identically across all 4 WebView engines.
fn enrich_security_json(raw: &str) -> String {
  let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw) else {
    return raw.to_string();
  };
  let Some(obj) = val.as_object_mut() else {
    return raw.to_string();
  };
  let Some(der_list) = obj.remove("chainDerB64") else {
    return raw.to_string();
  };
  let mut chain = Vec::new();
  if let Some(arr) = der_list.as_array() {
    for entry in arr {
      let Some(b64) = entry.as_str() else {
        continue;
      };
      let Some(der) = laufey::base64_decode(b64) else {
        continue;
      };
      if let Some(parsed) = laufey::parse_der_certificate(&der) {
        let mut cert_obj = serde_json::Map::new();
        cert_obj
          .insert("subject".into(), serde_json::Value::String(parsed.subject));
        cert_obj
          .insert("issuer".into(), serde_json::Value::String(parsed.issuer));
        cert_obj.insert(
          "validFromMs".into(),
          serde_json::Value::Number(parsed.valid_from_ms.into()),
        );
        cert_obj.insert(
          "validToMs".into(),
          serde_json::Value::Number(parsed.valid_to_ms.into()),
        );
        cert_obj.insert(
          "sha256Fingerprint".into(),
          serde_json::Value::String(parsed.sha256_fingerprint),
        );
        cert_obj.insert("pem".into(), serde_json::Value::String(parsed.pem));
        chain.push(serde_json::Value::Object(cert_obj));
      }
    }
  }
  if let Some(leaf) = chain.first().cloned() {
    obj.insert("certificate".into(), leaf);
  }
  if !chain.is_empty() {
    obj.insert("chain".into(), serde_json::Value::Array(chain));
  }
  serde_json::Value::Object(obj.clone()).to_string()
}

/// A laufey web view event as the runtime's: the event name DESKTOP_JS
/// dispatches on the `Deno.WebView` and its detail JSON, passed through
/// (with `security-changed` and `certificate-error` DER chains parsed into
/// structured certificate objects).
fn webview_desktop_event(
  event: laufey::WebViewEvent,
) -> deno_runtime::ops::desktop::DesktopEvent {
  match event.kind {
    laufey::WebViewEventKind::Closed => {
      deno_runtime::ops::desktop_cdp::unregister_webview(event.web_view_id);
    }
    laufey::WebViewEventKind::CdpEvent => {
      if let Ok(v) =
        serde_json::from_str::<serde_json::Value>(&event.detail_json)
        && let Some(method) = v.get("method").and_then(|m| m.as_str())
      {
        let params = v
          .get("params")
          .map(|p| p.to_string())
          .unwrap_or_else(|| "{}".to_string());
        deno_runtime::ops::desktop_cdp::publish_cdp_event(
          event.web_view_id,
          method.to_string(),
          params,
        );
      }
    }
    laufey::WebViewEventKind::Console => {
      if let Ok(v) =
        serde_json::from_str::<serde_json::Value>(&event.detail_json)
      {
        let level = v.get("level").and_then(|l| l.as_str()).unwrap_or("log");
        let msg = v.get("message").and_then(|m| m.as_str()).unwrap_or("");
        let params = serde_json::json!({
          "type": level,
          "args": [{ "type": "string", "value": msg }],
        })
        .to_string();
        deno_runtime::ops::desktop_cdp::publish_cdp_event(
          event.web_view_id,
          "Runtime.consoleAPICalled".to_string(),
          params,
        );
      }
    }
    _ => {}
  }
  let detail = match event.kind {
    laufey::WebViewEventKind::SecurityChanged
    | laufey::WebViewEventKind::CertError => {
      enrich_security_json(&event.detail_json)
    }
    _ => event.detail_json,
  };
  deno_runtime::ops::desktop::DesktopEvent::WebView {
    web_view_id: event.web_view_id,
    event: event.kind.name().to_string(),
    detail,
  }
}

/// What `op_desktop_webview_command` asks (`LAUFEY_WEBVIEW_COMMAND_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WebViewCommand {
  Back,
  Forward,
  Reload { ignore_cache: bool },
  Stop,
  Focus,
  Raise,
  Lower,
  Blur,
}

fn webview_command(command: u32) -> Option<WebViewCommand> {
  use deno_runtime::ops::desktop as d;
  Some(match command {
    d::WEBVIEW_COMMAND_BACK => WebViewCommand::Back,
    d::WEBVIEW_COMMAND_FORWARD => WebViewCommand::Forward,
    d::WEBVIEW_COMMAND_RELOAD => WebViewCommand::Reload {
      ignore_cache: false,
    },
    d::WEBVIEW_COMMAND_RELOAD_IGNORE_CACHE => {
      WebViewCommand::Reload { ignore_cache: true }
    }
    d::WEBVIEW_COMMAND_STOP => WebViewCommand::Stop,
    d::WEBVIEW_COMMAND_FOCUS => WebViewCommand::Focus,
    d::WEBVIEW_COMMAND_RAISE => WebViewCommand::Raise,
    d::WEBVIEW_COMMAND_LOWER => WebViewCommand::Lower,
    d::WEBVIEW_COMMAND_BLUR => WebViewCommand::Blur,
    _ => return None,
  })
}

/// `LAUFEY_WEBVIEW_CAPTURE_*` (what DESKTOP_JS passes) to laufey's
/// `CaptureFormat`.
fn laufey_capture_format(format: u32) -> Option<laufey::CaptureFormat> {
  Some(match format {
    0 => laufey::CaptureFormat::Png,
    1 => laufey::CaptureFormat::Jpeg,
    _ => return None,
  })
}

/// An evaluate / capture whose callback laufey dropped without calling it.
fn webview_request_dropped() -> (&'static str, String) {
  ("failed", "the backend dropped the request".to_string())
}

/// `clearBrowsingData({ since })` as laufey takes it: 0 (or before the
/// epoch) is everything.
fn clear_data_since(since_ms: i64) -> Option<std::time::SystemTime> {
  (since_ms > 0).then(|| {
    std::time::UNIX_EPOCH + std::time::Duration::from_millis(since_ms as u64)
  })
}

/// laufey's `webview_clear_data` answer as the runtime's: the kinds left as
/// they are (a `LAUFEY_WEBVIEW_CLEAR_*` mask) and why, or the error code
/// (`invalid`, `unsupported`, `failed`) and message.
fn clear_data_result(
  result: Result<laufey::ClearDataOutcome, laufey::WebViewFailure>,
) -> deno_runtime::ops::desktop::ClearDataResult {
  match result {
    Ok(outcome) => Ok((outcome.unsupported.0, outcome.reason)),
    Err(failure) => Err((failure.code, failure.message)),
  }
}

/// laufey's content rule list answer as the runtime's: the actions the
/// list uses that this engine does not enforce (a `LAUFEY_CONTENT_RULE_*`
/// mask), or the error code, the rule at fault and laufey's message.
fn content_rules_result(
  result: Result<u32, laufey::ContentRulesError>,
) -> deno_runtime::ops::desktop::ContentRulesResult {
  result.map_err(|error| deno_runtime::ops::desktop::ContentRulesFailure {
    code: error.code,
    rule_index: error.rule_index.map(|index| index as u64),
    message: error.message,
  })
}

/// What a content rule list call resolves with when the backend dropped its
/// callback without calling it (it promises exactly one call).
fn content_rules_dropped() -> deno_runtime::ops::desktop::ContentRulesFailure {
  deno_runtime::ops::desktop::ContentRulesFailure {
    code: "failed",
    rule_index: None,
    message: "the backend dropped the request".to_string(),
  }
}

/// The `&str`s laufey's list arguments take.
fn str_refs(strings: &[String]) -> Vec<&str> {
  strings.iter().map(String::as_str).collect()
}

fn autofill_capabilities_info(
  caps: laufey::AutofillCapabilities,
) -> deno_runtime::ops::desktop::AutofillCapabilitiesInfo {
  deno_runtime::ops::desktop::AutofillCapabilitiesInfo {
    isolated_world: caps.isolated_world(),
    main_world: caps.main_world(),
    same_origin_frames: caps.same_origin_frames(),
    cross_origin_frames: caps.cross_origin_frames(),
  }
}

fn autofill_respond_status(
  result: Result<(), laufey::AutofillRespondError>,
) -> deno_runtime::ops::desktop::AutofillRespondStatus {
  use deno_runtime::ops::desktop::AutofillRespondStatus as S;
  match result {
    Ok(()) => S::Ok,
    Err(laufey::AutofillRespondError::Invalid) => S::Invalid,
    Err(laufey::AutofillRespondError::Refused) => S::NotAllowed,
    Err(laufey::AutofillRespondError::Unsupported) => S::Unsupported,
  }
}

fn fedcm_capabilities_info(
  support: laufey::FedcmSupport,
) -> deno_runtime::ops::desktop::FedcmCapabilitiesInfo {
  deno_runtime::ops::desktop::FedcmCapabilitiesInfo {
    isolated_world: support == laufey::FedcmSupport::Isolated,
    main_world: support == laufey::FedcmSupport::MainWorld,
  }
}

/// laufey's FedCM event as the desktop event the runtime queues, and the
/// id of a request (to cancel when the queue can't take it).
fn fedcm_event(
  event: laufey::FedcmEvent,
) -> (deno_runtime::ops::desktop::DesktopEvent, Option<u64>) {
  use deno_runtime::ops::desktop::DesktopEvent;
  match event {
    laufey::FedcmEvent::Request { id, json } => (
      DesktopEvent::FedcmRequest {
        request_id: id,
        json,
      },
      Some(id),
    ),
    laufey::FedcmEvent::Cancel { id } => {
      (DesktopEvent::FedcmCancel { request_id: id }, None)
    }
  }
}

fn default_browser_result(
  result: laufey::DefaultBrowserResult,
) -> deno_runtime::ops::desktop::DefaultBrowserResult {
  use deno_runtime::ops::desktop::DefaultBrowserResult as R;
  match result {
    laufey::DefaultBrowserResult::Ok => R::Ok,
    laufey::DefaultBrowserResult::Declined => R::Declined,
    laufey::DefaultBrowserResult::SettingsOpened => R::SettingsOpened,
    laufey::DefaultBrowserResult::NotSupported => R::NotSupported,
    laufey::DefaultBrowserResult::Failed => R::Failed,
  }
}

/// What `set_default_browser` resolves with when the backend dropped its
/// callback without calling it (it promises exactly one call).
fn default_browser_dropped()
-> (deno_runtime::ops::desktop::DefaultBrowserResult, String) {
  (
    deno_runtime::ops::desktop::DefaultBrowserResult::Failed,
    r#"{"isDefault":false,"canSet":false,"reason":"the backend dropped the request","schemes":{"http":false,"https":false}}"#
      .to_string(),
  )
}

/// laufey's `LAUFEY_BACKDROP_*` / `LAUFEY_VIBRANCY_*` numbers (what
/// DESKTOP_JS passes) to its `Backdrop`.
fn laufey_backdrop(backdrop: i32, material: i32) -> Option<laufey::Backdrop> {
  use laufey::VibrancyMaterial as M;
  Some(match backdrop {
    0 => laufey::Backdrop::None,
    1 => laufey::Backdrop::Mica,
    2 => laufey::Backdrop::Acrylic,
    3 => laufey::Backdrop::MicaAlt,
    4 => laufey::Backdrop::Vibrancy(match material {
      3 => M::Titlebar,
      4 => M::Selection,
      5 => M::Menu,
      6 => M::Popover,
      7 => M::Sidebar,
      10 => M::HeaderView,
      11 => M::Sheet,
      12 => M::WindowBackground,
      13 => M::Hud,
      15 => M::FullscreenUi,
      17 => M::Tooltip,
      18 => M::ContentBackground,
      21 => M::UnderWindowBackground,
      22 => M::UnderPageBackground,
      _ => return None,
    }),
    5 => laufey::Backdrop::Blur,
    _ => return None,
  })
}

/// The laufey notification a request describes.
fn notification_builder(
  request: &deno_runtime::ops::desktop::NotificationRequest,
) -> laufey::Notification {
  let mut builder = laufey::Notification::new(request.title.clone());
  if let Some(body) = &request.body {
    builder = builder.body(body.clone());
  }
  if let Some(icon) = &request.icon {
    builder = builder.icon(icon.clone());
  }
  if let Some(tag) = &request.tag {
    builder = builder.tag(tag.clone());
  }
  if let Some(silent) = request.silent {
    builder = builder.silent(silent);
  }
  if let Some(require) = request.require_interaction {
    builder = builder.require_interaction(require);
  }
  for action in &request.actions {
    builder = builder.action(action.action.clone(), action.title.clone());
  }
  if let Some(data) = &request.data {
    builder = builder.data(data.clone());
  }
  if let Some(at) = request.schedule_at_ms {
    builder = builder.schedule_at_ms(at);
  }
  builder
}

fn map_permission_status(
  status: laufey::PermissionStatus,
) -> deno_runtime::ops::desktop::PermissionState {
  use deno_runtime::ops::desktop::PermissionState;
  match status {
    laufey::PermissionStatus::Granted => PermissionState::Granted,
    laufey::PermissionStatus::Denied => PermissionState::Denied,
    laufey::PermissionStatus::Prompt => PermissionState::Prompt,
    laufey::PermissionStatus::Unsupported => PermissionState::Unsupported,
  }
}

fn desktop_menu_item_to_laufey_menu_item(
  item: denort::desktop::MenuItem,
) -> laufey::MenuItem {
  match item {
    denort::desktop::MenuItem::Item {
      label,
      id,
      accelerator,
      enabled,
      checked,
      icon,
      tooltip,
      destructive,
    } => laufey::MenuItem::Item {
      label,
      id,
      accelerator,
      enabled,
      checked,
      icon,
      tooltip,
      destructive,
    },
    denort::desktop::MenuItem::Submenu { label, items } => {
      laufey::MenuItem::Submenu {
        label,
        items: items
          .into_iter()
          .map(desktop_menu_item_to_laufey_menu_item)
          .collect(),
      }
    }
    denort::desktop::MenuItem::Separator => laufey::MenuItem::Separator,
    denort::desktop::MenuItem::Role { role } => laufey::MenuItem::Role { role },
  }
}

#[allow(dead_code, reason = "kept alongside v8_to_laufey_value for symmetry")]
fn laufey_value_to_v8<'a>(
  scope: &v8::PinScope<'a, '_>,
  val: laufey::Value,
) -> v8::Local<'a, v8::Value> {
  match val {
    laufey::Value::Null => v8::null(scope).into(),
    laufey::Value::Bool(bool) => v8::Boolean::new(scope, bool).into(),
    laufey::Value::Int(int) => v8::Integer::new(scope, int).into(),
    laufey::Value::Double(double) => v8::Number::new(scope, double).into(),
    laufey::Value::String(str) => v8::String::new(scope, &str).unwrap().into(),
    laufey::Value::List(list) => {
      let elements = list
        .into_iter()
        .map(|v| laufey_value_to_v8(scope, v))
        .collect::<Vec<_>>();
      v8::Array::new_with_elements(scope, &elements).into()
    }
    laufey::Value::Dict(dict) => {
      let mut names = Vec::with_capacity(dict.len());
      let mut values = Vec::with_capacity(dict.len());

      for (k, v) in dict {
        names.push(v8::String::new(scope, &k).unwrap().into());
        values.push(laufey_value_to_v8(scope, v));
      }

      let prototype = v8::null(scope).into();
      v8::Object::with_prototype_and_properties(
        scope, prototype, &names, &values,
      )
      .into()
    }
    laufey::Value::Binary(bin) => {
      let len = bin.len();
      let backing_store = v8::ArrayBuffer::new_backing_store_from_vec(bin);
      let backing_store = backing_store.make_shared();
      let ab = v8::ArrayBuffer::with_backing_store(scope, &backing_store);
      let uint8_array = v8::Uint8Array::new(scope, ab, 0, len).unwrap();
      uint8_array.into()
    }
  }
}

#[allow(dead_code, reason = "kept alongside laufey_value_to_v8 for symmetry")]
fn v8_to_laufey_value<'a>(
  scope: &v8::PinScope<'a, '_>,
  val: v8::Local<'a, v8::Value>,
) -> laufey::Value {
  if val.is_null_or_undefined() {
    laufey::Value::Null
  } else if val.is_boolean() {
    laufey::Value::Bool(val.boolean_value(scope))
  } else if val.is_int32() {
    laufey::Value::Int(val.int32_value(scope).unwrap_or(0))
  } else if val.is_number() {
    laufey::Value::Double(val.number_value(scope).unwrap_or(0.0))
  } else if val.is_string() {
    let s = val.to_rust_string_lossy(scope);
    laufey::Value::String(s)
  } else if val.is_array_buffer_view() {
    let view: v8::Local<v8::ArrayBufferView> = val.try_into().unwrap();
    let len = view.byte_length();
    let mut buf = vec![0u8; len];
    view.copy_contents(&mut buf);
    laufey::Value::Binary(buf)
  } else if val.is_array() {
    let arr: v8::Local<v8::Array> = val.try_into().unwrap();
    let len = arr.length();
    let mut list = Vec::with_capacity(len as usize);
    for i in 0..len {
      if let Some(elem) = arr.get_index(scope, i) {
        list.push(v8_to_laufey_value(scope, elem));
      }
    }
    laufey::Value::List(list)
  } else if val.is_object() {
    let obj: v8::Local<v8::Object> = val.try_into().unwrap();
    let mut map = std::collections::HashMap::new();
    if let Some(names) =
      obj.get_own_property_names(scope, v8::GetPropertyNamesArgs::default())
    {
      for i in 0..names.length() {
        if let Some(key) = names.get_index(scope, i) {
          let key_str = key.to_rust_string_lossy(scope);
          if let Some(value) = obj.get(scope, key) {
            map.insert(key_str, v8_to_laufey_value(scope, value));
          }
        }
      }
    }
    laufey::Value::Dict(map)
  } else {
    // Fallback: coerce to string
    laufey::Value::String(val.to_rust_string_lossy(scope))
  }
}

/// Promote this dylib's symbols to the global symbol scope so that
/// native addons loaded via `dlopen` (e.g. next-swc.node) can resolve
/// NAPI function symbols from our library.
///
/// By default, Laufey loads this dylib without `RTLD_GLOBAL`, so its symbols
/// are only visible within the dylib itself. NAPI addons use
/// `-undefined dynamic_lookup` (macOS) and expect NAPI symbols to be
/// in the global symbol table. Re-opening ourselves with `RTLD_GLOBAL`
/// promotes our exports to global scope.
#[cfg(unix)]
fn promote_dylib_symbols_to_global() {
  #[repr(C)]
  struct DlInfo {
    dli_fname: *const std::ffi::c_char,
    dli_fbase: *mut std::ffi::c_void,
    dli_sname: *const std::ffi::c_char,
    dli_saddr: *mut std::ffi::c_void,
  }
  unsafe extern "C" {
    fn dladdr(
      addr: *const std::ffi::c_void,
      info: *mut DlInfo,
    ) -> std::ffi::c_int;
    fn dlopen(
      path: *const std::ffi::c_char,
      flags: std::ffi::c_int,
    ) -> *mut std::ffi::c_void;
  }
  use libc::RTLD_GLOBAL;
  use libc::RTLD_LAZY;
  use libc::RTLD_NOLOAD;

  // SAFETY:
  // - `dladdr` reads the metadata of the function passed in; a known
  //   function pointer in this dylib is always a valid argument.
  // - `dlopen` with RTLD_NOLOAD doesn't load anything new — it only
  //   bumps the refcount of an already-loaded image, then sets
  //   RTLD_GLOBAL on its symbols. We pass the path returned by
  //   `dladdr` (our own dylib) which is guaranteed loaded since
  //   we're executing in it. On NULL return there's nothing for us
  //   to clean up — the global-symbol-promotion just didn't happen
  //   and any NAPI addon needing those symbols will fail with a
  //   clear "symbol not found" later.
  unsafe {
    let mut info: DlInfo = std::mem::zeroed();
    let addr = promote_dylib_symbols_to_global as *const std::ffi::c_void;
    if dladdr(addr, &mut info) != 0 && !info.dli_fname.is_null() {
      let handle =
        dlopen(info.dli_fname, RTLD_LAZY | RTLD_NOLOAD | RTLD_GLOBAL);
      if handle.is_null() {
        log::warn!(
          "[desktop] dlopen(self, RTLD_NOLOAD|RTLD_GLOBAL) returned NULL; \
           NAPI symbols will not be globally visible and native Node-API \
           addons will fail to load"
        );
      }
    }
  }
}

/// See `napi_host_exports`: Node-API addons on Windows resolve the Node-API
/// functions through the host executable, which here is laufey's host.
#[cfg(windows)]
#[allow(clippy::print_stderr, reason = "runs before logging is initialized")]
fn export_napi_symbols_from_executable() {
  if let Err(err) = napi_host_exports::install() {
    eprintln!(
      "[desktop] could not export Node-API symbols from the executable; \
       native Node-API addons will fail to load: {err}"
    );
  }
}

/// Get the filesystem path of this dylib using `dladdr`.
#[cfg(unix)]
fn get_dylib_path() -> Option<PathBuf> {
  #[repr(C)]
  struct DlInfo {
    dli_fname: *const std::ffi::c_char,
    dli_fbase: *mut std::ffi::c_void,
    dli_sname: *const std::ffi::c_char,
    dli_saddr: *mut std::ffi::c_void,
  }
  unsafe extern "C" {
    fn dladdr(
      addr: *const std::ffi::c_void,
      info: *mut DlInfo,
    ) -> std::ffi::c_int;
  }
  // SAFETY: `dladdr` is given a valid function pointer and a stack-allocated
  // `DlInfo`; on success we only read `dli_fname` after null-checking it.
  unsafe {
    let mut info: DlInfo = std::mem::zeroed();
    let addr = get_dylib_path as *const std::ffi::c_void;
    if dladdr(addr, &mut info) != 0 && !info.dli_fname.is_null() {
      let c_str = std::ffi::CStr::from_ptr(info.dli_fname);
      Some(PathBuf::from(c_str.to_string_lossy().into_owned()))
    } else {
      None
    }
  }
}

/// Manages pending updates and rollback on startup.
///
/// Uses a sentinel file (`.update-ok`) to detect if the last update
/// booted successfully:
///
/// - `.update` exists and matches the digest the patch op recorded for it
///   (`record`, in the user's state directory: DENEXT.md item 433) → apply
///   it (current → `.backup`, `.update` → current); one with no matching
///   record is deleted, never applied
/// - `.backup` exists but `.update-ok` doesn't → last update crashed, rollback
/// - `.backup` exists and `.update-ok` exists → previous update succeeded, clean up
///
/// Returns `true` if a rollback occurred (so we can dispatch an event in JS).
// Only invoked from the unix `laufey::main!` startup path; gated to match its
// sole call site so it isn't flagged as dead code on other platforms.
#[cfg(unix)]
#[allow(clippy::print_stderr, reason = "runs before logging is initialized")]
fn apply_pending_update(dylib_path: &Path, record: Option<&Path>) -> bool {
  let ext = dylib_path.extension().unwrap_or_default().to_string_lossy();
  let update_path = dylib_path.with_extension(format!("{}.update", ext));
  let backup_path = dylib_path.with_extension(format!("{}.backup", ext));
  let sentinel_path = dylib_path.with_extension(format!("{}.update-ok", ext));

  if update_path.exists()
    && !denort::desktop::pending_update_matches_record(&update_path, record)
  {
    // Not the file the patch op staged (it checks permissions and the
    // manifest's signature, and records what it wrote): never run it.
    eprintln!("[desktop] discarding a staged update with no matching record");
    let _ = std::fs::remove_file(&update_path);
    if let Some(record) = record {
      let _ = std::fs::remove_file(record);
    }
  } else if update_path.exists() {
    // New update pending — apply it.
    // Remove stale sentinel so we can detect if *this* update fails.
    let _ = std::fs::remove_file(&sentinel_path);
    let _ = std::fs::remove_file(&backup_path);

    // Hard-link (or copy) the live dylib aside as a backup *without*
    // unlinking the original. If the subsequent swap-in of the update
    // fails (perms, disk full, EXDEV), the running dylib is still in place
    // — previously a rename-then-rename pair could leave the app with no
    // dylib at all on rename #2 failure.
    let backup_ok = std::fs::hard_link(dylib_path, &backup_path).is_ok()
      || std::fs::copy(dylib_path, &backup_path).is_ok();
    if !backup_ok {
      eprintln!("[desktop] could not stage backup, skipping update");
      return false;
    }

    if std::fs::rename(&update_path, dylib_path).is_err() {
      // Rename failed (cross-filesystem / perms / etc.). Fall back to a
      // temp-then-rename copy so the dylib is never observed half-written:
      // copy the update to `<dylib>.update.tmp` on the same filesystem as
      // the dylib, then atomic-rename into place. Only on full success do
      // we consume the staged `.update`.
      let tmp_path = dylib_path.with_extension(format!("{}.update.tmp", ext));
      let copy_ok = std::fs::copy(&update_path, &tmp_path).is_ok()
        && std::fs::rename(&tmp_path, dylib_path).is_ok();
      if copy_ok {
        let _ = std::fs::remove_file(&update_path);
        if let Some(record) = record {
          let _ = std::fs::remove_file(record);
        }
      } else {
        // Couldn't apply the update by rename or copy. Leave `.update` in
        // place so the next launch retries, drop the stale `.tmp`, and
        // delete the unused `.backup` — otherwise the next launch would
        // see backup-without-sentinel and trigger a spurious "rollback"
        // even though we never swapped anything in.
        let _ = std::fs::remove_file(&tmp_path);
        let _ = std::fs::remove_file(&backup_path);
        eprintln!(
          "[desktop] failed to apply staged update; will retry on next launch"
        );
      }
    } else if let Some(record) = record {
      let _ = std::fs::remove_file(record);
    }
    return false;
  }

  if backup_path.exists() && !sentinel_path.exists() {
    // Last update didn't write the sentinel → it crashed. Rollback.
    eprintln!("[desktop] Last update failed to start, rolling back...");
    let _ = std::fs::rename(&backup_path, dylib_path);
    return true;
  }

  if backup_path.exists() && sentinel_path.exists() {
    // Previous update booted fine — clean up backup and sentinel.
    let _ = std::fs::remove_file(&backup_path);
    let _ = std::fs::remove_file(&sentinel_path);
  }

  false
}

/// [`apply_pending_update`] on the app's own launch only. A worker launch (a
/// headless fork or child of the running app, see `worker_launch`) leaves a
/// staged update, a backup and its sentinel alone: it used to apply a staged
/// update under the running app, or roll back an update whose first launch
/// had not yet written its sentinel, whenever the app forked a worker. The
/// app's next launch applies it.
#[cfg(unix)]
fn apply_pending_update_on_launch(
  dylib_path: &Path,
  is_worker: bool,
  record: Option<&Path>,
) -> bool {
  if is_worker {
    return false;
  }
  apply_pending_update(dylib_path, record)
}

/// The argument a laufey Linux host's D-Bus activation launch carries (the
/// Exec line of the app's `<app id>.service`, for a notification click while
/// the app isn't running). Only the host reads it.
const LAUFEY_DBUS_ACTIVATION_ARG: &str = "--laufey-dbus-activated";

/// The argument laufey's Windows CEF host puts right after the program name
/// when an elevated launch starts itself again (Chromium 156 would otherwise
/// de-elevate it; laufey `kDoNotDeElevateArgument`). The relaunched process's
/// command line, which the runtime reads, carries it.
const LAUFEY_DO_NOT_DE_ELEVATE_ARG: &str = "--do-not-de-elevate";

/// This process's arguments without the ones only the laufey host reads: on
/// Linux, the first `--laufey-dbus-activated` before any `--` (the host's
/// rule, `laufey::args_os`); on Windows, a `--do-not-de-elevate` right after
/// the program name (the CEF host's elevated relaunch, which laufey drops from
/// its own copy of the arguments too). The host never changes the process's
/// argv (the C runtime passes it to this library's `.init_array` functions as
/// it loads; Windows keeps the relaunch's command line), so every reader of
/// the app's arguments here uses this, never `env::args_os` itself: the app's
/// `Deno.args` don't carry the argument.
fn process_args_os() -> Vec<std::ffi::OsString> {
  without_host_args(env::args_os())
}

fn without_host_args(
  args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Vec<std::ffi::OsString> {
  let mut args: Vec<_> = args.into_iter().collect();
  if cfg!(windows)
    && args
      .get(1)
      .is_some_and(|a| a == LAUFEY_DO_NOT_DE_ELEVATE_ARG)
  {
    args.remove(1);
  }
  if cfg!(target_os = "linux") {
    let at = args
      .iter()
      .skip(1)
      .take_while(|a| *a != "--")
      .position(|a| a == LAUFEY_DBUS_ACTIVATION_ARG);
    if let Some(i) = at {
      args.remove(i + 1);
    }
  }
  args
}

/// Exit from the runtime thread before the app started (the update helper
/// finished, or the update watchdog handed a rollback to the helper): nothing
/// has run that needs flushing.
///
/// On Windows the backend may still be initializing on the UI thread (CEF
/// starting its subprocesses), and `exit()`'s CRT teardown and DLL detach can
/// then wait on it forever: the CEF e2e's rollback launch logged its hand-off
/// and never exited, so the helper waiting for it never rolled back. End the
/// process at once instead.
fn exit_before_start(code: i32) -> ! {
  #[cfg(windows)]
  terminate_now(code);
  deno_runtime::exit(code)
}

/// Ends the process at once with TerminateProcess: no DLL detach code,
/// static destructor or atexit callback runs (see `end_process_now`).
#[cfg(windows)]
fn terminate_now(code: i32) {
  use windows_sys::Win32::System::Threading::GetCurrentProcess;
  use windows_sys::Win32::System::Threading::TerminateProcess;
  // SAFETY: terminating the current process; nothing after this runs.
  unsafe {
    TerminateProcess(GetCurrentProcess(), code as u32);
  }
}

/// Ends the process at once, flushing stdout and stderr first: no static
/// destructor, `atexit` callback or (on Windows) DLL detach code runs. Only for
/// when the backend could not end the app itself (see `desktop_exit`).
fn end_process_now(code: i32) -> ! {
  use std::io::Write;
  let _ = std::io::stdout().flush();
  let _ = std::io::stderr().flush();
  #[cfg(windows)]
  {
    terminate_now(code);
    deno_runtime::exit(code)
  }
  #[cfg(unix)]
  {
    // SAFETY: ends the process; nothing after this runs.
    unsafe { libc::_exit(code) }
  }
}

/// How long `desktop_exit` waits for the backend to end the process before
/// it ends it itself.
const DESKTOP_EXIT_BACKSTOP: std::time::Duration =
  std::time::Duration::from_secs(30);

/// `deno_runtime::exit`'s hook in a windowed app (Deno.exit(), process.exit(),
/// and the runtime's own exits once the app runs), after the `unload` event
/// and the before-exit callbacks: the backend ends the process with `code`
/// (laufey's exit_app). Exiting from this thread instead, as the CLI does,
/// ended the process under a running web engine: CEF never shut down (and a
/// system web view was never released), so cookies and web storage written
/// just before were lost, on every OS. On Windows ExitProcess then also ran
/// every DLL's detach code with CEF's threads gone, where one could wait for
/// good (a COM call from Windows.Media.dll's exit-time cleanup into an
/// apartment whose thread was gone): the process never ended and kept its
/// profile locked. The backend closes the windows, shuts the engine down and
/// ends the process with the code (on Windows with TerminateProcess, on macOS
/// and Linux by returning it from main); this thread waits for it, as exit()
/// never returns, and after `DESKTOP_EXIT_BACKSTOP` ends the process itself,
/// so an exit can never hang. On the backend's UI thread (a panic in a
/// callback) the loop could not end while it waits: on Windows the process
/// ends here at once, elsewhere exit() ends it as before.
fn desktop_exit(code: i32) {
  if laufey::is_ui_thread() {
    #[cfg(windows)]
    end_process_now(code);
    #[cfg(not(windows))]
    return;
  }
  if !laufey::exit(code) {
    // A backend without exit_app: exit() ends the process itself.
    return;
  }
  std::thread::sleep(DESKTOP_EXIT_BACKSTOP);
  log::error!(
    "[desktop] the backend didn't end the app within {}s of exit({code}); \
     ending it",
    DESKTOP_EXIT_BACKSTOP.as_secs()
  );
  end_process_now(code);
}

/// Applies a pending UI update (the runtime library swapped on launch),
/// once per process: by the prestart when the host calls it (before the
/// kernel sandbox, which would refuse the write), else by the runtime's
/// start. Returns whether an update was rolled back.
fn pending_update_step(is_worker: bool) -> bool {
  static DONE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
  *DONE.get_or_init(|| {
    #[cfg(unix)]
    #[allow(
      clippy::print_stderr,
      reason = "runs before logging is initialized"
    )]
    {
      match std::panic::catch_unwind(|| {
        // (No print of the path here: this runs on every launch, and stderr
        // is the app's own.)
        if let Some(ref dylib_path) = get_dylib_path() {
          let record = denort::desktop::pending_update_record_path(dylib_path);
          apply_pending_update_on_launch(
            dylib_path,
            is_worker,
            record.as_deref(),
          )
        } else {
          eprintln!("[desktop] could not determine dylib path");
          false
        }
      }) {
        Ok(v) => v,
        Err(e) => {
          eprintln!("[desktop] update check panicked: {:?}", e);
          false
        }
      }
    }
    #[cfg(not(unix))]
    {
      let _ = is_worker;
      false
    }
  })
}

/// The full-app update watchdog, once per process (by the prestart when the
/// host calls it: the helper it may start must not inherit the kernel
/// sandbox): an update still unconfirmed from an earlier launch (it crashed
/// or never called confirm()) is rolled back by the helper, which relaunches
/// the previous version, and this process exits without starting (`Err`
/// with the exit code). `Ok(trial)`: the first launch of a new version is
/// its trial.
fn app_update_trial_step() -> Result<bool, i32> {
  static DONE: std::sync::OnceLock<Result<bool, i32>> =
    std::sync::OnceLock::new();
  *DONE.get_or_init(|| {
    let args: Vec<String> = process_args_os()
      .into_iter()
      .filter_map(|a| a.into_string().ok())
      .collect();
    let mut trial = false;
    match deno_runtime::ops::desktop_update::early_startup(&args, &mut trial) {
      Some(code) => Err(code),
      None => Ok(trial),
    }
  })
}

/// What happens before the app's host starts its web engine (see
/// `kernel_start`). `Err`: the process must exit with this code.
fn prestart(engine: std::ffi::c_int) -> Result<(), i32> {
  let args = process_args_os();
  // The updater's swap helper (`<exe> run denext-update-helper ...`) swaps
  // the install: it is never confined, and nothing here is its business.
  {
    let args: Vec<String> = args
      .iter()
      .filter_map(|a| a.to_str().map(str::to_string))
      .collect();
    if deno_runtime::ops::desktop_update::swap::parse_helper_args(&args)
      .is_some()
    {
      return Ok(());
    }
  }
  kernel_start::set_host_engine(kernel_start::host_engine(engine));
  kernel_start::load_inherited();
  let is_worker =
    worker_launch::is_worker_launch(args.get(1..).unwrap_or_default(), |n| {
      env::var_os(n)
    });
  if !is_worker {
    // Both write next to the install or start the helper that does: before
    // the sandbox.
    pending_update_step(false);
    app_update_trial_step()?;
  }
  // A failure to read the embedded program is the runtime's own start to
  // report (it has the logging).
  let Ok(data) = denort::binary::extract_standalone_with_finder(
    Cow::Owned(args),
    find_section_in_dylib,
  ) else {
    return Ok(());
  };
  #[allow(
    clippy::disallowed_methods,
    reason = "the launch directory, before the runtime (and its sys) exists"
  )]
  kernel_start::set_launch_cwd(env::current_dir().ok());
  if data.metadata.self_extracting.is_some() {
    // The app's files are written before the sandbox (its extraction
    // folder is then read, never written); a fork finds them written by
    // the app. Then the working directory the runtime's start moves to, so
    // the grant's relative paths mean the same now and then.
    if !is_worker {
      if denort::binary::extract_vfs_to_disk(&data.vfs, &data.root_path)
        .is_err()
      {
        // reported by the runtime's start, which tries again
        kernel_start::keep_data(data);
        return Ok(());
      }
      kernel_start::set_extracted();
    }
    if !(is_worker && data.metadata.desktop_dev) {
      let _ = std::env::set_current_dir(&data.root_path);
    }
  }
  let result = kernel_start::startup(&data, is_worker);
  kernel_start::keep_data(data);
  if let Err(message) = result {
    #[allow(
      clippy::print_stderr,
      reason = "runs before logging is initialized"
    )]
    {
      eprintln!("error: {message}");
    }
    return Err(1);
  }
  Ok(())
}

/// The host's first call, at the top of its `main`: before it starts its
/// web engine, a thread, or anything else (DENEXT.md item 504). The kernel
/// sandbox of a packaged app is decided and applied here, in place.
/// `engine` is the host's own engine (1: the OS web view, 2: CEF, 3: GPUI;
/// anything else: not said). Returns 1 to go on starting the app, or 0 with
/// `*exit_code` set when the process must exit instead (the app refuses to
/// start under its baked mode, or an update is being rolled back).
///
/// Optional for the host: one that doesn't call it starts the runtime as
/// before, and the runtime does then what it still can.
///
/// # Safety
/// `exit_code` must be null or point to a writable `int`.
fn init_build_info() {
  let s = deno_build_info::SEED;
  deno_lib::version::init_build_info(deno_lib::version::BuildInfoSeed {
    deno_version: s.deno_version,
    upstream_deno_version: s.upstream_deno_version,
    git_commit_hash: s.git_commit_hash,
    git_commit_hash_short: s.git_commit_hash_short,
    is_canary: s.is_canary,
    is_rc: s.is_rc,
    denext_version: s.denext_version,
    denort_sha256s: s.denort_sha256s,
    denort_slim_sha256s: s.denort_slim_sha256s,
    profile: s.profile,
    target: s.target,
  });
}

/// Host-side prestart hook invoked by Laufey before the desktop runtime starts.
///
/// # Safety
///
/// If `exit_code` is non-null, it must be valid for writes of a `c_int` for the
/// duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn laufey_runtime_prestart(
  engine: std::ffi::c_int,
  exit_code: *mut std::ffi::c_int,
) -> std::ffi::c_int {
  init_build_info();
  // A panic here must not unwind into the host. The app then starts
  // without the sandbox having been decided, and the runtime's own guard
  // (`kernel_sandbox::check_compiled`) refuses a baked enforce that wasn't
  // applied.
  match std::panic::catch_unwind(|| prestart(engine)) {
    Ok(Err(code)) => {
      if !exit_code.is_null() {
        // SAFETY: the caller's contract
        unsafe { *exit_code = code };
      }
      0
    }
    Ok(Ok(())) | Err(_) => 1,
  }
}

laufey::main!(|| {
  init_build_info();
  // Full-app self-update helper (`<exe> run denext-update-helper <mode>
  // <pid>`): swap or roll back the install, relaunch, exit. Before anything
  // else (and before the forked-worker check, which would take its `run`
  // argv for a script).
  {
    let args: Vec<String> = process_args_os()
      .into_iter()
      .filter_map(|a| a.into_string().ok())
      .collect();
    if deno_runtime::ops::desktop_update::swap::parse_helper_args(&args)
      .is_some()
    {
      let mut trial = false;
      let code =
        deno_runtime::ops::desktop_update::early_startup(&args, &mut trial)
          .unwrap_or(1);
      // The helper's work (and its log) is done; the host never started an
      // app in this process.
      exit_before_start(code);
    }
  }

  // Whether this launch is a fork of the app (see below): classified first,
  // since only the app's own launch may apply a pending update.
  let args: Vec<_> = process_args_os();
  let is_worker =
    worker_launch::is_worker_launch(args.get(1..).unwrap_or_default(), |n| {
      env::var_os(n)
    });

  // Apply any pending update before anything else (done already when the
  // host called the prestart: it must happen before the kernel sandbox).
  let update_rolled_back = pending_update_step(is_worker);

  // Make NAPI symbols visible to native addons (e.g. next-swc).
  #[cfg(unix)]
  promote_dylib_symbols_to_global();
  // On Windows addons look them up in the host executable (node-gyp's
  // delay-load hook, libloading's `Library::this()`); make it export them.
  #[cfg(windows)]
  export_napi_symbols_from_executable();

  // Guard against re-entry: when a framework dev server (e.g. Next.js)
  // forks child/worker processes, they re-execute this dylib with a Node IPC
  // channel: `<exe> run [flags…] <script> …` (the `run` command),
  // `<exe> <module> …` with the module in `DENO_INTERNAL_CHILD_ENTRYPOINT`
  // (a compiled binary's `fork()`, see `node:child_process`), or
  // `<exe> <script> …` with only `NODE_CHANNEL_FD` (`spawn(process.execPath,
  // …, { stdio: [..., "ipc"] })`). The laufey host runs those headless (no
  // web engine, no window, no single-instance check), and so must we:
  // `worker_launch::is_worker_launch` mirrors the host's classifier. Such a
  // launch runs headless only when this app's own runtime started it: the
  // worker token it hands its forks, naming it as the parent, and a real
  // inherited IPC channel (see `worker_launch`). Anything else shaped like
  // one (`<App> run /tmp/x.js` from a shell, `open --args`, a shortcut, a
  // forged environment) is refused: it used to run any script with the app's
  // permissions, signature and privacy grants, or to start the app with no
  // backend.
  if is_worker {
    match worker_launch::authorize() {
      Ok(()) => {
        run_on_runtime_thread(run_headless_worker);
        return;
      }
      Err(refusal) => {
        #[allow(
          clippy::print_stderr,
          reason = "runs before logging is initialized"
        )]
        {
          eprintln!(
            "[desktop] refusing to run as a worker process: {refusal} \
             (only this app's own runtime forks workers)"
          );
        }
        exit_before_start(1);
      }
    }
  }
  // This process's forks of its own executable may run headless.
  deno_runtime::deno_process::set_self_fork_env_var(
    worker_launch::WORKER_TOKEN_ENV,
    worker_launch::issue_token(),
  );
  // ... in the working directory they were forked with (see
  // worker_launch::CWD_ENV; Windows CEF apps only).
  worker_launch::pass_cwd_to_forks();

  // The full-app update watchdog: an update still unconfirmed from an
  // earlier launch (it crashed or never called confirm()) is rolled back
  // by the helper, which relaunches the previous version; this process
  // exits without starting. The first launch of a new version is its trial.
  let app_update_trial = match app_update_trial_step() {
    Ok(trial) => trial,
    Err(code) => exit_before_start(code),
  };

  // From here on the app runs in its window: exits go through the backend,
  // which shuts the web engine down first (see `desktop_exit`).
  deno_runtime::deno_os::set_exit_hook(desktop_exit);

  // The deep links and files the app was launched with are in this process's
  // own arguments (the backend's argv: laufey does not interpret them), and a
  // relative path in them is relative to the directory the process started
  // in, captured here before the self-extract `chdir` below moves it. They
  // are classified once the app's deep-link schemes are known.
  let launch_argv: Vec<String> = args
    .iter()
    .skip(1)
    .filter_map(|arg| arg.to_str().map(str::to_string))
    .collect();
  // The updater's relaunch markers are not launch targets.
  let (launch_argv, app_updated_from, app_rolled_back_from) =
    deno_runtime::ops::desktop_update::split_launch_markers(&launch_argv);
  // A Windows jump-list task that started the app: its dock menu item, which
  // reaches the app as `Deno.dock`'s "menuclick" (through the launch inbox),
  // not as a launch argument (nor one an update relaunch repeats).
  let launch_dock_item =
    deno_lib::standalone::launch_args::dock_item_from_args(&launch_argv)
      .map(str::to_string);
  let launch_argv = if launch_dock_item.is_some() {
    Vec::new()
  } else {
    launch_argv
  };
  #[allow(
    clippy::disallowed_methods,
    reason = "the launch directory, before the runtime (and its sys) exists"
  )]
  let launch_cwd =
    kernel_start::launch_cwd().unwrap_or_else(|| env::current_dir().ok());

  // Set up panic hook for desktop error reporting.  The error reporting
  // URL is only known after binary metadata is parsed (in run_desktop),
  // so the hook reads from a global that gets set later.
  // The report is crash_report's schema 2 (DENEXT.md item 180): the runtime
  // version, the build's commit, the thread and the stack trace too, the
  // message scrubbed, and over HTTPS even before any JavaScript ran.
  deno_runtime::crash_report::init_binary(
    deno_runtime::crash_report::BinaryInfo {
      binary: "desktop",
      version: deno_lib::version::DENO_VERSION_INFO.deno,
      git_hash: deno_lib::version::DENO_VERSION_INFO.git_hash,
      root_cert_store: None,
    },
  );
  {
    let orig_hook = std::panic::take_hook();
    #[allow(clippy::print_stderr, reason = "panic hook")]
    std::panic::set_hook(Box::new(move |panic_info| {
      use deno_runtime::ops::desktop::error_report_config;

      if let Some((url, app_version)) = error_report_config() {
        deno_runtime::crash_report::report_panic_to(
          url,
          panic_info,
          app_version,
        );
      }

      eprintln!(
        "\n============================================================"
      );
      eprintln!("Deno has panicked. This is a bug in Deno. Please report this");
      eprintln!("at https://github.com/Brainwires/deno/issues/new.");
      eprintln!();
      eprintln!("Platform: {} {}", env::consts::OS, env::consts::ARCH);
      eprintln!();

      orig_hook(panic_info);
      deno_runtime::exit(1);
    }));
  }

  denort::init_logging(None, None);

  deno_runtime::deno_permissions::mark_standalone();

  rustls::crypto::aws_lc_rs::default_provider()
    .install_default()
    .unwrap();

  laufey::set_js_namespace("bindings");

  // Read the embedded standalone section, extract the VFS, and chdir
  // into the extraction dir — all BEFORE the tokio runtime starts.
  // chdir is process-wide; doing it after the runtime build (and any
  // worker / async tasks it spawns) would race with code that resolves
  // relative paths.
  let args: Vec<_> = process_args_os();
  // (Read already when the host called the prestart.)
  let data = match kernel_start::take_data().map(Ok).unwrap_or_else(|| {
    denort::binary::extract_standalone_with_finder(
      Cow::Owned(args),
      find_section_in_dylib,
    )
  }) {
    Ok(data) => data,
    Err(e) => {
      log::error!("[desktop] failed to read standalone section: {:?}", e);
      return;
    }
  };
  // The development switches in the environment count only in a
  // development build (see `dev_switches`).
  dev_switches::init(data.metadata.desktop_dev);
  if data.metadata.self_extracting.is_some() {
    if !kernel_start::extracted()
      && let Err(e) =
        denort::binary::extract_vfs_to_disk(&data.vfs, &data.root_path)
    {
      log::error!("[desktop] failed to extract VFS: {:?}", e);
      return;
    }
    // Frameworks like Next.js look for build output (e.g. .next/)
    // relative to CWD.
    if let Err(e) = std::env::set_current_dir(&data.root_path) {
      log::error!(
        "[desktop] failed to chdir to {}: {}",
        data.root_path.display(),
        e
      );
      return;
    }
  }

  // denext (DENEXT.md item 504): the kernel sandbox. A host that calls the
  // prestart applied it before its engine started; one that doesn't gets
  // it here, where macOS can still confine the process and Linux reports
  // the app headless-only. A refusal (a baked enforce the OS can't hold)
  // ends the app before it starts.
  if let Err(message) = kernel_start::startup(&data, false) {
    #[allow(clippy::print_stderr, reason = "a fatal startup error")]
    {
      eprintln!("error: {message}");
    }
    exit_before_start(1);
  }

  // The page origin the webview runs the app at: `desktop.app.origin` baked
  // into the metadata, else an embedded `.deno-desktop/app.json`, else
  // `app://localhost` (see `app_origin`); and the app identifier, from the
  // same two places. An invalid configured value, or a configured origin
  // without an identifier, stops the app rather than starting it at an origin
  // or with web storage the developer did not configure.
  let app_config = match app_origin::resolve_app_config(
    data.metadata.app_origin.as_deref(),
    data.metadata.app_identifier.as_deref(),
    data.metadata.app_deep_links.as_deref(),
    data.metadata.initial_window,
    &data.root_path,
    &data.metadata.entrypoint_key,
    |path| {
      let file = data.vfs.file_entry(path).ok()?;
      data.vfs.read_file_all(file).ok().map(|b| b.into_owned())
    },
  ) {
    Ok(config) => {
      log::debug!(
        "[desktop] app origin {} (from {:?}), identifier {:?}, deep links \
         {:?}, singleInstance {:?}",
        config.origin,
        config.origin_source,
        config.identifier,
        config.deep_links,
        config.single_instance,
      );
      config
    }
    Err(e) => {
      log::error!("[desktop] {e}");
      // A packaged app has no log sink a user would see, so say it on stderr
      // too: the app does not start with a misconfigured origin.
      #[allow(clippy::print_stderr, reason = "a fatal startup error")]
      {
        eprintln!("error: desktop app origin: {e}");
      }
      return;
    }
  };
  // Full-app self-update (Deno.desktop.updater): the public key baked in at
  // package time (metadata, else the embedded app.json), the identity and
  // version every manifest is checked against, and this launch's facts.
  let app_update = deno_runtime::ops::desktop_update::AppUpdateConfig {
    app_id: app_config.identifier.clone(),
    version: data.metadata.app_version.clone(),
    public_key: app_origin::resolve_update_public_key(
      data.metadata.update_public_key.as_deref(),
      &data.root_path,
      &data.metadata.entrypoint_key,
      |path| {
        let file = data.vfs.file_entry(path).ok()?;
        data.vfs.read_file_all(file).ok().map(|b| b.into_owned())
      },
    ),
    pqc_public_key: app_origin::resolve_update_pqc_public_key(
      &data.root_path,
      &data.metadata.entrypoint_key,
      |path| {
        let file = data.vfs.file_entry(path).ok()?;
        data.vfs.read_file_all(file).ok().map(|b| b.into_owned())
      },
    ),
    current_exe: None,
    launch_args: launch_argv.clone(),
    updated_from: app_updated_from,
    rolled_back_from: app_rolled_back_from,
    trial: app_update_trial,
  };
  // The navigation guard's extra origins (`allowedNavigationOrigins` in the
  // embedded app.json): a window's top-level frame loads its own origin and
  // these, nothing else.
  let allowed_navigation_origins =
    app_origin::resolve_allowed_navigation_origins(
      &data.root_path,
      &data.metadata.entrypoint_key,
      |path| {
        let file = data.vfs.file_entry(path).ok()?;
        data.vfs.read_file_all(file).ok().map(|b| b.into_owned())
      },
    );
  // The desktop capabilities the app's packaging baked in (`capabilities`
  // in the embedded app.json): each lets the app use that API without the
  // broad permission it otherwise needs.
  let baked_capabilities = app_origin::resolve_baked_capabilities(
    &data.root_path,
    &data.metadata.entrypoint_key,
    |path| {
      let file = data.vfs.file_entry(path).ok()?;
      data.vfs.read_file_all(file).ok().map(|b| b.into_owned())
    },
  );
  // A browser app (`desktop.app.browser`) also receives http / https links:
  // the metadata's flag, else `"browser": true` in the embedded app.json.
  let app_browser = app_origin::resolve_app_browser(
    data.metadata.app_browser,
    &data.root_path,
    &data.metadata.entrypoint_key,
    |path| {
      let file = data.vfs.file_entry(path).ok()?;
      data.vfs.read_file_all(file).ok().map(|b| b.into_owned())
    },
  );
  let app_origin = app_config.origin;
  let deep_links = app_config.deep_links;
  // The schemes of the links delivered to the app: its deep links, plus
  // http / https for a browser app. Scheme registration (and
  // getSchemeOwner / registerScheme) keeps to the deep links alone.
  let link_schemes = deno_lib::standalone::launch_args::accepted_link_schemes(
    &deep_links,
    app_browser,
  );
  // `LAUFEY_APP_ID` (the per-app web data directory, and the key of the
  // single-instance lock) is the backend's launch configuration: the host
  // reads it, or "appId" from `laufey-launch.json` next to the executable,
  // in `main()` and when the first window is created. Whatever packages the
  // app sets it (the macOS bundle's LSEnvironment, the Linux launchers, `deno
  // desktop --hmr`, and the launch file every package carries). The runtime
  // no longer sets it itself: see the environment note below.
  if app_config.identifier.is_some()
    && std::env::var_os(LAUFEY_APP_ID_ENV).is_none_or(|v| v.is_empty())
  {
    log::debug!(
      "[desktop] {LAUFEY_APP_ID_ENV} is not set in the environment; the \
       backend takes the app id from laufey-launch.json if the package \
       carries one"
    );
  }

  // Deep links and files in the launch arguments: a URL with one of the
  // app's registered schemes (or http / https for a browser app), or an
  // existing path. Anything else (flags, the host's own `--runtime <path>`)
  // is ignored.
  let launch_targets = deno_lib::standalone::launch_args::parse_launch_args(
    &launch_argv,
    launch_cwd.as_deref(),
    &link_schemes,
    path_exists,
  );
  log::debug!(
    "[desktop] launch urls {:?}, files {:?}",
    launch_targets.urls,
    launch_targets.files
  );

  // Serve over an in-process memory channel — there is no TCP loopback for
  // plain HTTP at all. No port allocation, no localhost exposure, no kernel
  // networking. The webview reaches the server through the custom scheme
  // handler registered below for `app_origin`'s scheme, which bridges each
  // browser request into this named in-memory channel.
  //
  // The one exception is WebSocket: webviews route `ws://` through their own
  // network stack, never through a scheme handler, so a narrow WebSocket-only
  // TCP loopback relay is bound here (see `scheme_bridge`). It is bound NOW,
  // as a blocking std listener converted to tokio inside the runtime, so its
  // address can be published to user code via DENO_DESKTOP_WS_ORIGIN before
  // the app's code runs.
  //
  // DENO_SERVE_ADDRESS, DENO_DESKTOP_APP_ORIGIN and DENO_DESKTOP_WS_ORIGIN
  // reach the app through the runtime's environment overlay
  // (`deno_os::set_env_overlay_var`), NOT `setenv`. This code runs on the
  // laufey host's runtime thread: by now the host's UI thread is running its
  // event loop (AppKit on macOS, GTK on Linux, a Win32 message loop on
  // Windows; `RuntimeLoader::Start` starts this thread and returns to it),
  // with the web engine's and GLib's worker threads, and the single-instance
  // listener thread when the lock is on. Any of them may call `getenv`, and
  // `setenv` racing `getenv` is undefined behavior on glibc (and not
  // documented to be safe on macOS). The overlay is what `Deno.env`,
  // `process.env`, `Deno.serve`'s address override and child processes see.
  let ws_relay_listener = match scheme_bridge::bind_ws_loopback_listener() {
    Ok(l) => Some(l),
    Err(e) => {
      log::error!(
        "[desktop] failed to bind WebSocket loopback relay: {e}; \
         WebSocket connections from user code will fail"
      );
      None
    }
  };
  for (key, value, inherited) in desktop_env_overlay(
    &app_origin,
    ws_relay_listener.as_ref().and_then(|l| l.local_addr().ok()),
  ) {
    if inherited {
      deno_runtime::deno_os::set_env_overlay_var(key, value);
    } else {
      deno_runtime::deno_os::set_env_overlay_var_not_inherited(key, value);
    }
  }

  // The runtime itself moves to a dedicated thread with a real stack; the
  // loader thread just parks in `join` (inside `run_on_runtime_thread`) until
  // the app exits.
  run_on_runtime_thread(move || {
    let rt = deno_runtime::tokio_util::create_basic_runtime();

    rt.block_on(async {
      log::debug!("[desktop] run_desktop starting");
      match run_desktop(
        update_rolled_back,
        app_origin,
        ws_relay_listener,
        LaunchConfig {
          deep_links,
          link_schemes,
          browser_links: app_browser,
          identifier: app_config.identifier,
          targets: launch_targets,
          dock_item: launch_dock_item,
          initial_window: app_config.initial_window,
          display_name: app_config.name,
          app_update,
          allowed_navigation_origins,
          baked_capabilities,
        },
        data,
      )
      .await
      {
        Ok(()) => log::debug!("[desktop] run_desktop completed OK"),
        Err(error) => {
          // A failure raised while the app's main module was still loading or
          // first evaluating is tagged `DesktopStartupError` (see
          // `denort::run`). It carries its own pre-formatted message.
          let startup =
            error.downcast_ref::<denort::run::DesktopStartupError>();
          let error_string = match startup {
            Some(startup) => startup.message.clone(),
            None => match js_error_downcast_ref(&error) {
              Some(js_error) => format_js_error(js_error, None),
              None => format!("{:?}", error),
            },
          };
          let message = error_string.trim_start_matches("error: ");
          log::error!("{}: {}", colors::red_bold("error"), message);
          let is_startup = startup.is_some();
          // A `DesktopStartupError` wraps the formatted message rather than the
          // original `JsError`, so only consult `js_error_downcast_ref` for the
          // untagged (post-load) case.
          let is_js_error =
            !is_startup && js_error_downcast_ref(&error).is_some();
          if should_show_native_error_dialog(is_startup, is_js_error) {
            laufey::alert("Application Error", message);
          }
        }
      }
    });
  });
});

/// The variables the desktop runtime publishes to the app (through the
/// environment overlay, see `laufey::main!`): the in-process serve address,
/// the page origin and, when bound, the WebSocket relay's origin and its URL
/// with the per-launch token (`DENO_DESKTOP_WS_URL`). The third
/// field says whether child processes inherit it: the serve address names a
/// listener in THIS process, so a child (a `deno` the app runs) that inherited
/// it would serve its own `Deno.serve` / `node:http` on an unreachable memory
/// channel instead of the address it asked for.
fn desktop_env_overlay(
  app_origin: &AppOrigin,
  ws_relay_addr: Option<std::net::SocketAddr>,
) -> Vec<(&'static str, String, bool)> {
  let mut vars = vec![
    (
      "DENO_SERVE_ADDRESS",
      format!("memory:{}", scheme_bridge::DESKTOP_SERVE_NAME),
      false,
    ),
    (
      scheme_bridge::APP_ORIGIN_ENV,
      app_origin.as_origin_string(),
      true,
    ),
  ];
  if let Some(addr) = ws_relay_addr {
    vars.push((
      scheme_bridge::WS_ORIGIN_ENV,
      scheme_bridge::ws_relay_origin(addr),
      true,
    ));
    // The URL with the relay's per-launch token: a secret, kept to this
    // process (a child the app runs gets no way into the relay).
    if let Some(url) = scheme_bridge::ws_relay_url(addr) {
      vars.push((scheme_bridge::WS_URL_ENV, url, false));
    }
  }
  vars
}

#[allow(
  clippy::disallowed_methods,
  reason = "classifying launch arguments happens outside any runtime sys"
)]
fn path_exists(path: &std::path::Path) -> bool {
  path.exists()
}

/// What the runtime needs to deliver deep links, opened files and
/// second-instance launches to `Deno.desktop`.
struct LaunchConfig {
  /// The app's normalized deep-link schemes.
  deep_links: Vec<String>,
  /// The schemes of the links delivered to the app: `deep_links`, plus
  /// http / https for a browser app (`accepted_link_schemes`).
  link_schemes: Vec<String>,
  /// A browser app (`desktop.app.browser`): `Deno.desktop.browserLinks`.
  browser_links: bool,
  /// `desktop.app.identifier`, validated.
  identifier: Option<String>,
  /// The deep links and files in this process's own arguments.
  targets: deno_lib::standalone::launch_args::LaunchTargets,
  /// The dock menu item of the Windows jump-list task that started the app.
  dock_item: Option<String>,
  /// `desktop.initialWindow` (metadata, else the embedded app.json).
  initial_window: deno_lib::standalone::binary::InitialWindowConfig,
  /// `name` from the embedded app.json (`desktop.app.name`): the title of
  /// an untitled window, before the baked app name.
  display_name: Option<String>,
  /// Full-app self-update configuration (`Deno.desktop.updater`).
  app_update: deno_runtime::ops::desktop_update::AppUpdateConfig,
  /// `allowedNavigationOrigins` from the embedded app.json (normalized).
  allowed_navigation_origins: Vec<String>,
  /// `capabilities` from the embedded app.json: the baked desktop
  /// capabilities this runtime knows.
  baked_capabilities: deno_runtime::ops::desktop::DesktopBakedCapabilities,
}

/// Register the backend's open-URL and second-instance handlers, feeding
/// `inbox`. `deep_links` are the link schemes delivered (the deep links,
/// plus http / https for a browser app). Registered at runtime start: the
/// backend buffers deliveries made before that (a launch link, a launch
/// forwarded early) and flushes them into these handlers synchronously here,
/// and `inbox` holds them until the app listens.
fn register_launch_handlers(
  inbox: &denort::desktop::DesktopLaunchInbox,
  deep_links: Arc<Vec<String>>,
) {
  use deno_lib::standalone::launch_args::OpenedItem;

  // macOS only (a no-op on backends without it): links, and files as
  // `file://` URLs, routed to the running app.
  // A URL with a scheme the app didn't declare is dropped.
  let open_inbox = inbox.clone();
  let open_schemes = deep_links.clone();
  laufey::on_open_url(move |url| {
    match deno_lib::standalone::launch_args::classify_open_url(
      url,
      &open_schemes,
    ) {
      Some(OpenedItem::Url(url)) => open_inbox.open_url(url),
      Some(OpenedItem::File(path)) => {
        open_inbox.open_file(path.to_string_lossy().into_owned())
      }
      None => log::debug!(
        "[desktop] dropped an opened URL whose scheme the app doesn't declare"
      ),
    }
  });

  // A click on a notification no live `Notification` owns (laufey API 41):
  // one an earlier run posted, a scheduled one, or the click that launched
  // the app, which laufey held until this registration.
  let response_inbox = inbox.clone();
  laufey::set_notification_response_handler(move |response| {
    response_inbox.notification_response(
      response.tag,
      response.action,
      response.data,
      response.launch,
    );
  });

  // A later launch of the app, forwarded by laufey's single-instance lock
  // (a no-op unless the lock is on). Classified with the same rules as this
  // process's own arguments, relative paths against the forwarded directory.
  // A Windows jump-list task's launch is the dock menu's click instead:
  // laufey delivers it as that itself once the app set its dock menu, so one
  // reaching here is a task from before (the jump list outlives the app).
  let second_inbox = inbox.clone();
  laufey::on_second_instance(move |args, cwd| {
    if let Some(id) =
      deno_lib::standalone::launch_args::dock_item_from_args(args)
    {
      second_inbox.dock_menu_click(id.to_string());
      return;
    }
    let cwd_path = (!cwd.is_empty()).then(|| std::path::Path::new(cwd));
    let targets = deno_lib::standalone::launch_args::parse_launch_args(
      args,
      cwd_path,
      &deep_links,
      path_exists,
    );
    second_inbox.second_instance(
      args.to_vec(),
      cwd.to_string(),
      targets.urls,
      targets
        .files
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect(),
    );
  });
}

/// Decide whether the desktop shell should pop a native error dialog for a
/// failure that propagated out of the runtime.
///
/// - Startup failures (tagged `DesktopStartupError`; see its docs) are
///   surfaced here because the app's own `error` / `unhandledrejection`
///   listeners never ran to report them.
/// - Non-JS crashes are surfaced too.
/// - A post-load JS error is left to the app's own listeners, which already
///   show a dialog; alerting again here would just duplicate it.
fn should_show_native_error_dialog(
  is_startup: bool,
  is_js_error: bool,
) -> bool {
  is_startup || !is_js_error
}

/// Stack size for the thread the Deno runtime runs on. Laufey invokes
/// `laufey_runtime_start` on its RuntimeLoader thread, which gets the
/// platform-default stack for secondary threads — only 512KB on macOS.
/// That is far too small for the runtime: synchronous module parsing (swc)
/// alone recurses past it on real-world module graphs (e.g. a SvelteKit
/// dev server's graph) and kills the process with SIGBUS. 8MB matches the
/// headroom the CLI gets from the OS main thread.
const RUNTIME_THREAD_STACK_SIZE: usize = 8 * 1024 * 1024;

/// Run `f` to completion on a dedicated thread with a stack large enough
/// for the Deno runtime (see `RUNTIME_THREAD_STACK_SIZE`), keeping the
/// calling (loader) thread parked until it finishes.
fn run_on_runtime_thread<F: FnOnce() + Send + 'static>(f: F) {
  let thread = std::thread::Builder::new()
    .name("deno-desktop-runtime".to_string())
    .stack_size(RUNTIME_THREAD_STACK_SIZE)
    .spawn(f)
    .expect("failed to spawn desktop runtime thread");
  if thread.join().is_err() {
    // The runtime thread panicked. The panic hook normally exits the
    // process itself; this is a backstop in case it returned.
    deno_runtime::exit(1);
  }
}

/// Run as a headless worker (no Laufey window). Used when a framework dev
/// server forks child processes that re-execute this dylib.
fn run_headless_worker() {
  denort::init_logging(None, None);
  deno_runtime::deno_permissions::mark_standalone();
  rustls::crypto::aws_lc_rs::default_provider()
    .install_default()
    .unwrap();

  let rt = deno_runtime::tokio_util::create_basic_runtime();

  rt.block_on(async {
    let args: Vec<_> = process_args_os();
    log::debug!("[worker] args: {:?}", args);
    #[allow(
      clippy::disallowed_methods,
      reason = "debug trace of the worker's current directory"
    )]
    let cwd = env::current_dir();
    log::debug!("[worker] cwd: {:?}", cwd);

    // Detect if this is a child_process.fork() invocation.
    // fork() translates args to: ["run", "-A", "--unstable-...", "script.js", ...]
    // Extract the script path so the forked worker runs the correct module
    // instead of the embedded entrypoint. A compiled binary's fork() names
    // the module in DENO_INTERNAL_CHILD_ENTRYPOINT instead (resolved below,
    // once the embedded file system is known).
    let fork_module = extract_fork_script_path(&args);
    let child_entrypoint =
      env::var(denort::run::INTERNAL_CHILD_ENTRYPOINT_ENV_VAR)
        .ok()
        .filter(|m| !m.is_empty());
    log::debug!("[worker] fork_module: {:?}", fork_module);

    let data = match kernel_start::take_data().map(Ok).unwrap_or_else(|| {
      denort::binary::extract_standalone_with_finder(
        Cow::Owned(args),
        find_section_in_dylib,
      )
    }) {
      Ok(data) => data,
      Err(e) => {
        log::error!("Worker failed to load standalone data: {:?}", e);
        deno_runtime::exit(1);
      }
    };
    let dev = dev_switches::init(data.metadata.desktop_dev);
    // denext (DENEXT.md item 504): a fork of the app is held by the app's
    // kernel sandbox when the app has one (inherited), and confines itself
    // like a compiled program when the app's own process can't be confined
    // (done already when the host called the prestart).
    if let Err(message) = kernel_start::startup(&data, true) {
      log::error!("{message}");
      deno_runtime::exit(1);
    }

    denort::load_env_vars(&data.metadata.env_vars_from_env_file);

    let sys = if data.metadata.self_extracting.is_some() {
      // VFS should already be extracted by the parent process.
      // In dev mode (external dev server via DENO_DESKTOP_DEV_URL or
      // in-runtime dev server via DENO_DESKTOP_FRAMEWORK_DEV), keep the
      // source directory as CWD (inherited from parent). In production
      // mode, set CWD to extraction directory.
      if !dev.is_framework_dev() {
        let _ = std::env::set_current_dir(&data.root_path);
      }
      denort::file_system::DenoRtSys::new_self_extracting(data.vfs.clone())
    } else {
      denort::file_system::DenoRtSys::new(data.vfs.clone())
    };

    // The compiled-binary fork shape: the module next to the entrypoint in the
    // embedded file system, else (as fork() resolves it) relative to the
    // working directory; checked below like any forked module.
    let fork_module = fork_module.or_else(|| {
      let module_path = child_entrypoint.as_deref()?;
      let root_url =
        deno_core::url::Url::from_directory_path(&data.root_path).ok()?;
      let entrypoint = root_url.join(&data.metadata.entrypoint_key).ok()?;
      Some(denort::run::resolve_child_entrypoint(
        module_path,
        &entrypoint,
        &data.vfs,
        &sys,
      ))
    });

    // A packaged app forks only the modules it ships (under the embedded
    // file system's root), never a file elsewhere on disk or on a share; a
    // development run forks the dev server's scripts from the source tree.
    if let Some(module) = &fork_module
      && !worker_launch::module_allowed(
        module,
        &data.root_path,
        dev.is_dev_run(),
      )
    {
      log::error!(
        "{}: refusing to fork {module}: a packaged app forks only its own \
         modules (under {})",
        colors::red_bold("error"),
        data.root_path.display()
      );
      deno_runtime::exit(1);
    }

    // A worker's own forks (a dev server's workers fork too) get a token
    // naming it, and their working directory.
    deno_runtime::deno_process::set_self_fork_env_var(
      worker_launch::WORKER_TOKEN_ENV,
      worker_launch::issue_token(),
    );
    worker_launch::pass_cwd_to_forks();

    let options = denort::run::RunOptions {
      override_main_module: fork_module,
      ..Default::default()
    };

    log::debug!("[worker] starting run_with_options");

    match denort::run::run_with_options(
      Arc::new(sys.clone()),
      sys,
      data,
      options,
    )
    .await
    {
      Ok(exit_code) => {
        log::debug!(
          "[worker] run_with_options completed with exit code: {}",
          exit_code
        );
        // The worker is done: end the process (a backend host would
        // otherwise keep running its UI loop with nothing to show), with the
        // module's exit code.
        deno_runtime::exit(exit_code);
      }
      Err(error) => {
        let error_string = match js_error_downcast_ref(&error) {
          Some(js_error) => format_js_error(js_error, None),
          None => format!("{:?}", error),
        };
        log::debug!("[worker] run_with_options error: {}", error_string);
        log::error!(
          "{}: {}",
          colors::red_bold("error"),
          error_string.trim_start_matches("error: ")
        );
        deno_runtime::exit(1);
      }
    }
  });
}

/// Extract the script path from fork'd process arguments.
///
/// When `child_process.fork(scriptPath)` is called, the args are translated
/// to Deno CLI args: `["<exe>", "run", "-A", "--unstable-...", "script.js", ...]`
/// This function finds the script path (first non-flag arg after "run").
fn extract_fork_script_path(
  args: &[std::ffi::OsString],
) -> Option<deno_core::url::Url> {
  let args: Vec<String> = args
    .iter()
    .filter_map(|a| a.to_str().map(String::from))
    .collect();

  // Skip argv[0] (the executable), expect "run" as the subcommand
  if args.len() < 3 || args[1] != "run" {
    return None;
  }

  // Find the first arg after "run" that isn't a flag
  for arg in &args[2..] {
    if arg.starts_with('-') {
      continue;
    }
    // This is the script path
    let path = PathBuf::from(arg);
    let path = if path.is_absolute() {
      path
    } else {
      #[allow(
        clippy::disallowed_methods,
        reason = "denort_desktop has no resolve_cwd helper; resolves a relative fork-script path"
      )]
      let cwd = env::current_dir().ok()?;
      cwd.join(path)
    };
    return deno_core::url::Url::from_file_path(path).ok();
  }
  None
}

/// Convert a laufey::Value to a DesktopValue for direct V8 conversion.
fn laufey_value_to_desktop_value(
  v: laufey::Value,
) -> Result<deno_runtime::ops::desktop::DesktopValue, String> {
  laufey_value_to_desktop_value_at(v, 0)
}

/// Depth-bounded body of [`laufey_value_to_desktop_value`].
///
/// The value comes from the renderer — binding arguments, or an `execute_js`
/// result — so its nesting is whatever the page sent. This conversion recurses
/// once per level, and `DesktopValue::to_v8` recurses over the result again,
/// so an unbounded value would walk the runtime thread off the end of its
/// stack. A `laufey::Value` can't be cyclic (the backend would have had to
/// resolve the cycle to build it), but depth alone is enough.
///
/// Bounded by the same `MAX_DEPTH` the `DesktopValue` deserializer uses, so
/// both directions agree on what is too deep.
fn laufey_value_to_desktop_value_at(
  v: laufey::Value,
  depth: usize,
) -> Result<deno_runtime::ops::desktop::DesktopValue, String> {
  use deno_runtime::ops::desktop::DesktopValue;
  Ok(match v {
    laufey::Value::Null => DesktopValue::Null,
    laufey::Value::Bool(b) => DesktopValue::Bool(b),
    laufey::Value::Int(i) => DesktopValue::Int(i),
    laufey::Value::Double(d) => DesktopValue::Double(d),
    laufey::Value::String(s) => DesktopValue::String(s),
    laufey::Value::List(l) => {
      let depth = nested_depth(depth)?;
      DesktopValue::List(
        l.into_iter()
          .map(|v| laufey_value_to_desktop_value_at(v, depth))
          .collect::<Result<Vec<_>, _>>()?,
      )
    }
    laufey::Value::Dict(d) => {
      let depth = nested_depth(depth)?;
      DesktopValue::Dict(
        d.into_iter()
          .map(|(k, v)| {
            laufey_value_to_desktop_value_at(v, depth).map(|v| (k, v))
          })
          .collect::<Result<Vec<_>, _>>()?,
      )
    }
    laufey::Value::Binary(b) => DesktopValue::Binary(b),
  })
}

fn nested_depth(depth: usize) -> Result<usize, String> {
  use deno_runtime::ops::desktop::MAX_DEPTH;
  match depth.checked_add(1).filter(|d| *d <= MAX_DEPTH) {
    Some(d) => Ok(d),
    None => Err(format!(
      "binding value nested deeper than {MAX_DEPTH} levels"
    )),
  }
}

/// Convert a DesktopValue back to a laufey::Value for delivery to the
/// renderer. The inverse of `laufey_value_to_desktop_value`; `Binary` maps to
/// `laufey::Value::Binary` so binding results carrying byte data arrive in
/// the webview as a `Uint8Array` (denoland/deno#36498).
fn desktop_value_to_laufey_value(
  v: deno_runtime::ops::desktop::DesktopValue,
) -> laufey::Value {
  use deno_runtime::ops::desktop::DesktopValue;
  match v {
    DesktopValue::Null => laufey::Value::Null,
    DesktopValue::Bool(b) => laufey::Value::Bool(b),
    DesktopValue::Int(i) => laufey::Value::Int(i),
    DesktopValue::Double(d) => laufey::Value::Double(d),
    DesktopValue::String(s) => laufey::Value::String(s),
    DesktopValue::List(l) => laufey::Value::List(
      l.into_iter().map(desktop_value_to_laufey_value).collect(),
    ),
    DesktopValue::Dict(d) => laufey::Value::Dict(
      d.into_iter()
        .map(|(k, v)| (k, desktop_value_to_laufey_value(v)))
        .collect(),
    ),
    DesktopValue::Binary(b) => laufey::Value::Binary(b),
  }
}

/// Find the embedded data section in this dylib (not the main executable).
fn find_section_in_dylib() -> Result<&'static [u8], AnyError> {
  match libsui::find_section_in_current_image("d3n0l4nd")
    .context("Failed reading standalone binary section from dylib.")
  {
    Ok(Some(data)) => Ok(data),
    Ok(None) => {
      bail!("Could not find standalone binary section in dylib.")
    }
    Err(err) => Err(err),
  }
}

async fn run_desktop(
  update_rolled_back: bool,
  app_origin: AppOrigin,
  ws_relay_listener: Option<std::net::TcpListener>,
  launch: LaunchConfig,
  data: denort::binary::StandaloneData,
) -> Result<(), AnyError> {
  // Make the error reporting URL available to the panic hook.
  if let Some(ref url) = data.metadata.error_reporting_url {
    deno_runtime::ops::desktop::set_error_report_config(
      url.clone(),
      data.metadata.app_version.clone(),
    );
  }

  // The VFS extract + chdir for self-extracting bundles happens in
  // `laufey::main!` before the tokio runtime is built — chdir is
  // process-wide and isn't safe to do once async tasks are running.
  let sys = if data.metadata.self_extracting.is_some() {
    denort::file_system::DenoRtSys::new_self_extracting(data.vfs.clone())
  } else {
    denort::file_system::DenoRtSys::new(data.vfs.clone())
  };

  deno_runtime::deno_telemetry::init(
    &sys,
    otel_runtime_config(),
    data.metadata.otel_config.clone(),
  )?;
  denort::init_logging(
    data.metadata.log_level,
    Some(data.metadata.otel_config.clone()),
  );
  denort::load_env_vars(&data.metadata.env_vars_from_env_file);

  // Wire up the Deno-side inspector when launched under
  // `deno desktop --inspect[-brk|-wait]`. The parent process binds the
  // user-visible port and runs a multiplexer that fronts both this
  // inspector and the CEF renderer's debug port; we just listen on the
  // internal port that the parent allocated for us.
  // Surface a malformed value loudly: previously a typoed port silently
  // disabled the inspector and the user wondered why DevTools showed
  // nothing. Bail rather than no-op so the failure is visible.
  let dev = dev_switches::get();
  let inspect_internal_port = match &dev.inspect_port {
    Some(s) => match s.parse::<std::net::SocketAddr>() {
      Ok(addr) => Some(addr),
      Err(e) => {
        bail!(
          "DENO_DESKTOP_INSPECT_INTERNAL_PORT={s:?} is not a valid SocketAddr: {e}"
        );
      }
    },
    None => None,
  };
  let inspect_brk = dev.inspect_brk;
  let inspect_wait = dev.inspect_wait;
  if let Some(addr) = inspect_internal_port {
    deno_runtime::deno_inspector_server::create_inspector_server(
      addr,
      "deno-desktop",
      // Don't print the ws:// URL ourselves — DevTools attaches via the
      // parent mux's user-visible port.
      deno_runtime::deno_inspector_server::InspectPublishUid {
        console: false,
        http: true,
      },
    )?;
    log::debug!("[desktop] inspector server bound on {addr}");
  }

  // DENO_SERVE_ADDRESS (an in-process `memory:` channel) is published by
  // `laufey::main!` before the tokio runtime is built — see the comment there
  // for why we can't do it from here.

  // Enable HMR if DENO_DESKTOP_HMR is set to a directory path
  // (set by `deno compile --desktop --hmr`).
  let hmr_watch_dir = dev.hmr_dir.clone();

  // Framework dev servers handle their own HMR via websocket.
  // For non-framework apps, V8-level HMR reloads the webview.
  //
  // Two framework-dev shapes exist (see `run_desktop_hmr` in
  // cli/tools/desktop.rs):
  // - DENO_DESKTOP_DEV_URL: the CLI spawned an external dev-server process
  //   and parsed its URL; navigate there directly.
  // - DENO_DESKTOP_FRAMEWORK_DEV: the embedded entrypoint boots the dev
  //   server inside this runtime on the desktop serve port (so server code
  //   keeps `Deno.desktop`, #35899); use the regular serve-port poll.
  let external_dev_url = dev.dev_url.clone();
  let is_framework_dev = dev.is_framework_dev();

  // In dev mode, restore CWD to the source directory so the framework
  // dev server watches the original source files, not the extracted VFS.
  if is_framework_dev && let Some(source_dir) = &dev.hmr_dir {
    std::env::set_current_dir(source_dir)?;
  }

  // Shared initial window ID for navigate_fut and HMR reload.
  let initial_window_id = Arc::new(AtomicU32::new(0));
  let initial_window_id_for_navigate = initial_window_id.clone();

  // Track every live window so HMR can refresh secondary windows too,
  // not just the initial one. The same Arc is handed to WefDesktopApi
  // below; create_window / close_window keep it in sync.
  let open_windows: Arc<Mutex<HashSet<u32>>> =
    Arc::new(Mutex::new(HashSet::new()));
  let open_windows_for_api = open_windows.clone();
  let open_windows_for_hmr = open_windows.clone();

  let hmr_on_reload: Option<denort::hmr::HmrReloadCallback> =
    if hmr_watch_dir.is_some() && !is_framework_dev {
      Some(Box::new(move || {
        let ids: Vec<u32> = open_windows_for_hmr
          .lock()
          .unwrap()
          .iter()
          .copied()
          .collect();
        for id in ids {
          laufey::Window::from_id(id)
            .execute_js::<fn(Result<laufey::Value, laufey::Value>)>(
              "location.reload()",
              None,
            );
        }
      }))
    } else {
      None
    };

  // Desktop extension: provides Deno.desktop.* APIs + auto-update
  #[cfg(unix)]
  let auto_update_state = get_dylib_path().map(|p| {
    denort::desktop::AutoUpdateState {
      dylib_path: p,
      app_version: data.metadata.app_version.clone(),
      rolled_back: update_rolled_back, // from laufey::main! startup check
      public_key: data.metadata.release_public_key.clone(),
      app_id: data
        .metadata
        .app_identifier
        .clone()
        .or_else(|| data.metadata.app_name.clone()),
    }
  });
  #[cfg(not(unix))]
  let auto_update_state: Option<denort::desktop::AutoUpdateState> = {
    // Auto-update rollback is only wired up on unix; consume the flag so the
    // parameter isn't flagged as unused on other platforms.
    let _ = update_rolled_back;
    None
  };

  let auto_update_version = auto_update_state
    .as_ref()
    .and_then(|s| s.app_version.clone());
  let auto_update_rolled_back =
    auto_update_state.as_ref().is_some_and(|s| s.rolled_back);
  let auto_update_has_key = auto_update_state
    .as_ref()
    .is_some_and(|s| s.public_key.is_some());

  // The app's identity (deno.json `desktop.app.name`, else the output file's
  // name, baked in at compile time): scheme registration below.
  let app_name = data.metadata.app_name.clone();
  // The default window title: app.json's `name` (`desktop.app.name`), else
  // the baked name. A packager that passes `--output dist/MyApp-arm64` bakes
  // "MyApp-arm64", which untitled windows (a tray panel) showed. Moved into
  // the op_state_init closure below.
  let title_name = launch
    .display_name
    .clone()
    .or_else(|| app_name.clone())
    .filter(|n| !n.is_empty());
  // `desktop.initialWindow` from the metadata, else the embedded app.json.
  let initial_window = launch.initial_window;
  // Shared by the bootstrap window's first-load reveal and the 10 s
  // fallback below, so both honor the same opt-out / app control.
  let initial_reveal =
    Arc::new(InitialReveal::new(initial_window.show_on_first_load));
  let initial_reveal_for_fallback = initial_reveal.clone();
  // The page origin's scheme handler is registered from the op_state_init
  // closure (it must precede the first webview); the WebSocket relay compares
  // upgrade `Origin` headers against the same origin from the navigate task.
  let app_origin_for_register = app_origin.clone();
  let app_origin_for_relay = app_origin.clone();
  // The documents bindings answer by default (see `bind_call_allowed`).
  let trusted_bridge_origins = Arc::new(trusted_bridge_origins(
    &app_origin,
    external_dev_url.as_deref(),
  ));
  // The navigation guard (laufey API 48): a window's top-level frame loads
  // the origin the runtime navigated it to, and these: the app origin, a
  // development run's dev server, and the app's allowedNavigationOrigins.
  // Set from the op_state_init closure, before the first window.
  let navigation_origins = navigation_origins(
    &trusted_bridge_origins,
    &launch.allowed_navigation_origins,
  );
  // The OS registration of the deep-link schemes (Deno.desktop
  // getSchemeOwner / registerScheme, and the startup pass below). A dev run
  // executes a development host, not the packaged app, so it writes nothing.
  let scheme_registrar = Arc::new(scheme_registration::SchemeRegistrar::new(
    launch.deep_links,
    launch.identifier.clone(),
    app_name.clone(),
    dev.hmr_dir.is_some() || dev.dev_url.is_some(),
  ));
  let launch_link_schemes = Arc::new(launch.link_schemes);
  let browser_links = launch.browser_links;
  let app_update = launch.app_update;
  let baked_capabilities = launch.baked_capabilities;
  let launch_dock_item = launch.dock_item;
  let launch_urls = launch.targets.urls;
  let launch_files: Vec<String> = launch
    .targets
    .files
    .iter()
    .map(|p| p.to_string_lossy().into_owned())
    .collect();

  let run_opts = RunOptions {
    auto_serve: true,
    // The desktop app serves over an in-process memory channel
    // (DENO_SERVE_ADDRESS=memory:…), so there is no TCP serve port/host.
    serve_port: None,
    serve_host: None,
    hmr_watch_dir: if is_framework_dev {
      None
    } else {
      hmr_watch_dir
    },
    hmr_on_reload,
    op_state_init: Some(Box::new(move |state| {
      let (event_tx, event_rx) =
        denort::desktop::create_desktop_event_channel();
      let pending_responses = denort::desktop::PendingBindResponses::new();
      let api = WefDesktopApi {
        event_tx: event_tx.0.clone(),
        pending_responses: pending_responses.clone(),
        closed_windows: Arc::new(Mutex::new(HashSet::new())),
        open_windows: open_windows_for_api.clone(),
        trays: Arc::new(Mutex::new(HashMap::new())),
        notifications: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        devtools_window: Mutex::new(None),
        pending_closes: Arc::new(
          deno_runtime::ops::desktop::PendingCloses::default(),
        ),
        initial_reveal: initial_reveal.clone(),
        shortcut_handler: std::sync::Once::new(),
        surface_windows: Arc::new(Mutex::new(HashSet::new())),
        quit_on_last_window_closed: Arc::new(AtomicBool::new(true)),
        trusted_bridge_origins: trusted_bridge_origins.clone(),
      };

      // `Deno.desktop` "platformfeatureschanged" (laufey API 45: a tray
      // host appeared or went away).
      {
        let features_tx = event_tx.0.clone();
        laufey::on_platform_features_changed(move || {
          let _ = features_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::PlatformFeaturesChanged,
          );
        });
      }

      // The OS asks the app to quit (laufey API 52). An event the app never
      // gets (a full queue, a stuck page) is laufey's deadline to deal with.
      {
        let quit_tx = event_tx.0.clone();
        laufey::on_quit_requested(move |kind| {
          let _ = quit_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::QuitRequested {
              session_end: kind == laufey::QuitRequestKind::SessionEnd,
            },
          );
        });
      }

      // `Deno.desktop` "titlebarpreferenceschanged" (laufey API 47: the
      // user's title bar settings changed).
      {
        let title_bar_tx = event_tx.0.clone();
        laufey::on_title_bar_preferences_changed(move || {
          let _ = title_bar_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::TitleBarPreferencesChanged,
          );
        });
      }

      // A window's native tree events (laufey API 61): BrowserWindow
      // "nativetree". One handler for every window; the host calls it on
      // its UI thread and coalesces scroll and pointer moves per frame.
      #[cfg(feature = "native-tree")]
      {
        let tree_tx = event_tx.0.clone();
        let _ = laufey::NativeTree::on_event(move |window_id, json| {
          let _ = tree_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::NativeTree {
              window_id,
              json: json.to_string(),
            },
          );
        });
      }

      // `Deno.desktop` "displaychanged".
      {
        let display_tx = event_tx.0.clone();
        laufey::on_display_changed(move || {
          let _ = display_tx
            .try_send(deno_runtime::ops::desktop::DesktopEvent::DisplayChanged);
        });
      }

      // Files dragged over / dropped on a window: BrowserWindow
      // "dragenter" / "dragover" / "dragleave" / "drop".
      {
        let drop_tx = event_tx.0.clone();
        laufey::on_file_drop(move |e| {
          let phase = match e.phase {
            laufey::FileDragPhase::Enter => "enter",
            laufey::FileDragPhase::Over => "over",
            laufey::FileDragPhase::Leave => "leave",
            laufey::FileDragPhase::Drop => "drop",
          };
          let _ = drop_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::FileDrop {
              window_id: e.window_id,
              phase: phase.to_string(),
              x: e.x,
              y: e.y,
              paths: e.paths,
              count: e.count,
            },
          );
        });
      }

      // Every application-menu click, for the app (laufey API 55): after
      // the window's own `AppMenuClick`, and still once the window that set
      // the menu has closed (the macOS menu bar keeps its menu), so a
      // keepAlive or tray app hears its menu as `Deno.desktop` "menuclick".
      {
        let menu_tx = event_tx.0.clone();
        laufey::set_app_menu_click_handler(move |window_id, id: &str| {
          let _ = menu_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::ApplicationMenuClick {
              window_id,
              id: id.to_string(),
            },
          );
        });
      }

      // Forward macOS dock-reopen callbacks (clicking the dock icon while
      // no windows are visible) into the shared event channel so JS can
      // observe them as `Deno.dock` "reopen" events.
      {
        let reopen_tx = event_tx.0.clone();
        laufey::on_dock_reopen(move |has_visible_windows| {
          let _ = reopen_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::DockReopen {
              has_visible_windows,
            },
          );
        });
      }

      // `Deno.desktop` "activate" / "deactivate" and onActivate / onDeactivate
      // (laufey API 74): works even when zero windows are open.
      {
        let active_tx = event_tx.0.clone();
        laufey::on_app_activation(move |active| {
          let _ = active_tx.try_send(
            deno_runtime::ops::desktop::DesktopEvent::AppActivation { active },
          );
        });
      }

      // `Deno.desktop` "accessibilitychange" and onAccessibilityChange
      // (laufey API 74).
      {
        let a11y_tx = event_tx.0.clone();
        laufey::on_accessibility_changed(move |json| {
          if let Ok(settings) = serde_json::from_str::<
            deno_runtime::ops::desktop::AccessibilitySettingsInfo,
          >(json)
          {
            let _ = a11y_tx.try_send(
              deno_runtime::ops::desktop::DesktopEvent::AccessibilityChanged {
                settings,
              },
            );
          }
        });
      }

      // Deep links, opened files and second-instance launches, held until
      // the app listens for them (see `DesktopLaunchInbox`).
      let launch_inbox = denort::desktop::DesktopLaunchInbox::new(
        event_tx.0.clone(),
        launch_urls,
        launch_files,
      );
      launch_inbox.set_browser_links(browser_links);
      register_launch_handlers(&launch_inbox, launch_link_schemes);
      if let Some(id) = launch_dock_item {
        launch_inbox.dock_menu_click(id);
      }
      state.put(launch_inbox);

      // Register the declared schemes nobody handles (and refresh this
      // app's own stale registrations) on a background thread; app start
      // doesn't wait for it, and another app's scheme is never touched.
      scheme_registrar.clone().register_declared_in_background();
      state.put::<Arc<dyn deno_runtime::ops::desktop::DesktopSchemeHandlers>>(
        scheme_registrar.clone(),
      );
      // Deno.desktop.passkeys (main scope only; the ops are kept out of
      // workers).
      state.put::<Arc<dyn deno_runtime::ops::desktop::DesktopPasskeys>>(
        Arc::new(LaufeyPasskeys),
      );
      // Deno.desktop.authSession and Deno.desktop.runOnMainThread (main
      // scope only, like the passkey ops).
      state.put::<Arc<dyn deno_runtime::ops::desktop::DesktopAuthSession>>(
        Arc::new(LaufeyAuthSession),
      );
      // Deno.desktop.authenticator (laufey API 64; main scope only, like the
      // passkey ops).
      state.put::<Arc<dyn deno_runtime::ops::desktop::DesktopAuthenticator>>(
        Arc::new(LaufeyAuthenticator),
      );
      state.put::<Arc<dyn deno_runtime::ops::desktop::DesktopMainThread>>(
        Arc::new(LaufeyMainThread),
      );

      // Create the initial window (hidden) and wire up event handlers. It is
      // revealed from its `on_page_load` handler once content has painted, so
      // the user never sees the empty pre-navigation frame (issue #35530).
      // The scheme handler must be registered BEFORE the first webview is
      // created: WebKit reads URL-scheme handlers from the web view's
      // configuration at creation, so a handler added later is never used
      // and the initial navigation to the app origin goes nowhere.
      scheme_bridge::register(app_origin_for_register);
      if !laufey::set_allowed_navigation_origins(&navigation_origins) {
        log::debug!("[desktop] the backend has no navigation guard");
      } else if navigation_origins.len() > 1 {
        log::debug!(
          "[desktop] top-level navigations allowed to {navigation_origins:?}"
        );
      }
      let window_id = api.create_initial_window(initial_window);
      initial_window_id.store(window_id, Ordering::Release);

      // Title the initial window with the app name up front, so an app that
      // never constructs its own `BrowserWindow` still shows "MyApp" rather
      // than the backend's internal default (`laufey_webview`). The
      // `BrowserWindow` constructor applies the same default to any further
      // untitled windows via `DesktopAppName` in op state.
      if let Some(name) = title_name.as_deref() {
        api.set_title(window_id, name);
      }

      denort::desktop::init_desktop_state(
        state,
        Box::new(api),
        auto_update_state,
      );
      // Deno.desktop.updater (main scope only; the ops are kept out of
      // workers).
      state.put(app_update);
      // The baked desktop capabilities (main scope only, like the APIs they
      // gate; a worker has no `Deno.desktop`).
      state.put(baked_capabilities);
      state.put(event_rx);
      state.put(event_tx);
      state.put(pending_responses);
      state.put(denort::desktop::InitialWindowId(
        std::sync::Mutex::new(Some(window_id)),
        deno_runtime::ops::desktop::InitialWindowAttributes {
          frameless: initial_window.frameless,
          no_activate: initial_window.no_activate,
          transparent_titlebar: initial_window.transparent_titlebar,
          transparent: initial_window.transparent,
          overlay: initial_window.overlay,
          unthrottled: !initial_window.background_throttling,
          macos_hidden_order_out: initial_window.macos_hidden_mode
            == deno_lib::standalone::binary::MacosHiddenMode::OrderOut,
        },
      ));
      if let Some(name) = title_name {
        state.put(deno_runtime::ops::desktop::DesktopAppName(name));
      }
    })),
    override_main_module: None,
    auto_update_version,
    auto_update_rolled_back,
    auto_update_has_key,
    error_reporting_url: data.metadata.error_reporting_url.clone(),
    release_base_url: data.metadata.release_base_url.clone(),
    inspect_brk,
    inspect_wait,
    is_inspecting: inspect_internal_port.is_some(),
  };

  // Run the Deno runtime and Laufey event loop concurrently.
  // We spawn the runtime first, wait for the server to be ready,
  // then navigate the webview.
  let poll_serve_port = external_dev_url.is_none();
  let url = external_dev_url.unwrap_or_else(|| app_origin.root_url());
  log::debug!("[desktop] starting runtime and laufey event loop");
  let run_fut =
    denort::run::run_with_options(Arc::new(sys.clone()), sys, data, run_opts);
  let laufey_fut = laufey::run();

  // Wait for the server to be ready, then navigate the initial window.
  // Do a full HTTP request instead of just a TCP connect — frameworks
  // like Vite accept connections before they're ready to serve.
  let wait_for_debugger = inspect_brk || inspect_wait;
  let mux_addr = dev.mux_ws.clone();
  let navigate_fut = async move {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    // When --inspect-wait or --inspect-brk: block until a DevTools
    // client has connected to the mux. This prevents the renderer
    // from racing ahead while the developer is still opening DevTools.
    if wait_for_debugger && let Some(ref mux) = mux_addr {
      log::info!("[desktop] Waiting for debugger to attach on ws://{mux} …");
      loop {
        if let Ok(mut stream) =
          tokio::net::TcpStream::connect(mux.as_str()).await
        {
          let req = format!(
            "GET /debugger-attached HTTP/1.1\r\nHost: {mux}\r\nConnection: close\r\n\r\n",
          );
          if stream.write_all(req.as_bytes()).await.is_ok() {
            let mut buf = vec![0u8; 128];
            if let Ok(n) = stream.read(&mut buf).await {
              let resp = String::from_utf8_lossy(&buf[..n]);
              if resp.starts_with("HTTP/1.1 200")
                || resp.starts_with("HTTP/1.0 200")
              {
                log::info!("[desktop] Debugger attached");
                break;
              }
            }
          }
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
      }
    }

    // Start the WebSocket-only loopback relay's accept loop on the listener
    // that `laufey::main!` bound before the runtime existed (its address is
    // already published to user code as DENO_DESKTOP_WS_ORIGIN). The relay
    // only admits upgrades whose `Origin` is the app origin. Then wait for
    // Deno.serve to bind the in-process channel before navigating.
    if let Some(listener) = ws_relay_listener {
      scheme_bridge::spawn_ws_loopback_proxy(listener, app_origin_for_relay);
    }

    let id = initial_window_id_for_navigate.load(Ordering::Acquire);
    if poll_serve_port {
      let mut server_ready = false;
      for i in 0..60 {
        if deno_net::memory::is_listening(scheme_bridge::DESKTOP_SERVE_NAME) {
          log::debug!(
            "[desktop] Server ready after {} attempts, navigating to {}",
            i + 1,
            url
          );
          server_ready = true;
          break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
      }
      if !server_ready {
        log::warn!("Server not ready after 15s, navigating anyway");
      }
    }
    laufey::Window::from_id(id).navigate(&url);

    // The window was created hidden and is normally revealed from its
    // `on_page_load` handler the moment content paints. If that load never
    // finishes (e.g. the initial navigation errors), fall back to showing it
    // anyway so the user isn't left with no window at all. `show()` is
    // idempotent, so racing the on_page_load reveal is harmless.
    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    // Not when the app opted out (a tray-only app) or already showed, hid
    // or closed the window itself: today's unconditional show() revealed a
    // tray app's hidden window 10 s after launch.
    if initial_reveal_for_fallback
      .try_reveal(deno_runtime::ops::desktop::RevealTrigger::Fallback)
    {
      laufey::Window::from_id(id).show();
    }
  };

  // Hold the JoinHandle so we can abort it when the runtime / Laufey
  // event loop ends — otherwise the navigate poll keeps trying for up
  // to 15s after window close, writing warnings to a stderr that may
  // already be torn down.
  let navigate_handle = tokio::spawn(navigate_fut);

  tokio::select! {
    result = run_fut => {
      match result {
        Ok(exit_code) => {
          log::debug!("[desktop] Deno runtime exited with code {}", exit_code);
        }
        Err(err) => {
          log::error!("[desktop] Deno runtime error: {:?}", err);
          navigate_handle.abort();
          return Err(err);
        }
      }
    }
    _ = laufey_fut => {
      log::debug!("[desktop] Laufey event loop ended (window closed)");
    }
  }
  navigate_handle.abort();

  Ok(())
}

#[cfg(test)]
mod tests {
  use std::ffi::OsString;

  // `macosHiddenMode`: "orderOut" maps to laufey's OrderOut, anything else
  // (the default) to Invisible
  #[test]
  fn macos_hidden_mode_maps_to_laufey() {
    use super::laufey_macos_hidden_mode;
    assert_eq!(
      laufey_macos_hidden_mode(true),
      laufey::MacosHiddenMode::OrderOut
    );
    assert_eq!(
      laufey_macos_hidden_mode(false),
      laufey::MacosHiddenMode::Invisible
    );
    assert_eq!(
      laufey::MacosHiddenMode::default(),
      laufey::MacosHiddenMode::Invisible
    );
  }

  #[test]
  fn default_browser_and_clear_data_map_from_laufey() {
    use deno_runtime::ops::desktop::DefaultBrowserResult as R;

    use super::clear_data_result;
    use super::clear_data_since;
    use super::default_browser_dropped;
    use super::default_browser_result;
    // LAUFEY_DEFAULT_BROWSER_* one to one.
    assert_eq!(
      default_browser_result(laufey::DefaultBrowserResult::Ok),
      R::Ok
    );
    assert_eq!(
      default_browser_result(laufey::DefaultBrowserResult::Declined),
      R::Declined
    );
    assert_eq!(
      default_browser_result(laufey::DefaultBrowserResult::SettingsOpened),
      R::SettingsOpened
    );
    assert_eq!(
      default_browser_result(laufey::DefaultBrowserResult::NotSupported),
      R::NotSupported
    );
    assert_eq!(
      default_browser_result(laufey::DefaultBrowserResult::Failed),
      R::Failed
    );
    // A dropped callback is a failure with a status document of laufey's
    // shape.
    let (result, status) = default_browser_dropped();
    assert_eq!(result, R::Failed);
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["canSet"], false);
    assert_eq!(status["schemes"]["https"], false);
    assert!(status["reason"].is_string());

    // The time range: 0 is everything, else milliseconds since the epoch.
    assert_eq!(clear_data_since(0), None);
    assert_eq!(clear_data_since(-5), None);
    assert_eq!(
      clear_data_since(1_700_000_000_123),
      Some(
        std::time::UNIX_EPOCH
          + std::time::Duration::from_millis(1_700_000_000_123)
      )
    );
    // The answer: the kinds left alone and why, or laufey's failure code.
    assert_eq!(
      clear_data_result(Ok(laufey::ClearDataOutcome {
        unsupported: laufey::ClearDataKinds::HISTORY,
        reason: Some("history: no API".into()),
      })),
      Ok((16, Some("history: no API".into())))
    );
    assert_eq!(
      clear_data_result(Ok(laufey::ClearDataOutcome {
        unsupported: laufey::ClearDataKinds(0),
        reason: None,
      })),
      Ok((0, None))
    );
    assert_eq!(
      clear_data_result(Err(laufey::WebViewFailure {
        code: "failed",
        message: "the engine failed".into(),
      })),
      Err(("failed", "the engine failed".to_string()))
    );
    // The kind bits the runtime sends are laufey's.
    assert_eq!(laufey::ClearDataKinds::ALL.0, 0x3f);
    assert_eq!(
      deno_runtime::ops::desktop::WEBVIEW_CLEAR_ALL,
      laufey::ClearDataKinds::ALL.0
    );
    for (name, bit) in deno_runtime::ops::desktop::WEBVIEW_CLEAR_KINDS {
      let laufey_bit = match name {
        "cookies" => laufey::ClearDataKinds::COOKIES,
        "cache" => laufey::ClearDataKinds::CACHE,
        "storage" => laufey::ClearDataKinds::STORAGE,
        "serviceWorkers" => laufey::ClearDataKinds::SERVICE_WORKERS,
        "history" => laufey::ClearDataKinds::HISTORY,
        "passwords" => laufey::ClearDataKinds::PASSWORDS,
        other => panic!("unknown kind {other}"),
      };
      assert_eq!(bit, laufey_bit.0, "{name}");
    }
  }

  #[test]
  fn content_rules_and_autofill_map_from_laufey() {
    use deno_runtime::ops::desktop::AutofillRespondStatus as S;
    use deno_runtime::ops::desktop::ContentRulesFailure;

    use super::autofill_capabilities_info;
    use super::autofill_respond_status;
    use super::content_rules_dropped;
    use super::content_rules_result;
    use super::str_refs;
    // The action bits the runtime names are laufey's.
    for (name, bit) in deno_runtime::ops::desktop::CONTENT_RULE_ACTIONS {
      let laufey_bit = match name {
        "block" => laufey::ContentRuleActions::BLOCK,
        "block-cookies" => laufey::ContentRuleActions::BLOCK_COOKIES,
        "css-display-none" => laufey::ContentRuleActions::CSS_DISPLAY_NONE,
        "ignore-previous-rules" => {
          laufey::ContentRuleActions::IGNORE_PREVIOUS_RULES
        }
        "make-https" => laufey::ContentRuleActions::MAKE_HTTPS,
        other => panic!("unknown action {other}"),
      };
      assert_eq!(bit, laufey_bit.0, "{name}");
    }
    assert_eq!(laufey::ContentRuleActions::ALL.0, 0x1f);
    // The answer: the unenforced actions, or laufey's code, rule and message.
    assert_eq!(content_rules_result(Ok(2)), Ok(2));
    assert_eq!(
      content_rules_result(Err(laufey::ContentRulesError {
        code: "invalid",
        rule_index: Some(3),
        message: "rule 3: bad".into(),
      })),
      Err(ContentRulesFailure {
        code: "invalid",
        rule_index: Some(3),
        message: "rule 3: bad".into(),
      })
    );
    assert_eq!(
      content_rules_result(Err(laufey::ContentRulesError {
        code: "limit",
        rule_index: None,
        message: String::new(),
      }))
      .unwrap_err()
      .rule_index,
      None
    );
    let dropped = content_rules_dropped();
    assert_eq!((dropped.code, dropped.rule_index), ("failed", None));
    assert_eq!(
      str_refs(&["a".to_string(), "b".to_string()]),
      vec!["a", "b"]
    );
    // LAUFEY_AUTOFILL_CAP_* one to one.
    // ISOLATED_WORLD | SAME_ORIGIN_FRAMES | CROSS_ORIGIN_FRAMES (bits 0, 2, 3).
    let caps =
      autofill_capabilities_info(laufey::AutofillCapabilities(1 | 4 | 8));
    assert!(caps.isolated_world && !caps.main_world);
    assert!(caps.same_origin_frames && caps.cross_origin_frames);
    assert!(caps.supported());
    let none = autofill_capabilities_info(laufey::AutofillCapabilities(0));
    assert!(!none.supported());
    assert!(
      autofill_capabilities_info(laufey::AutofillCapabilities(2)).main_world
    );
    // autofill_respond's errors: a refusal is NOT_ALLOWED.
    assert_eq!(autofill_respond_status(Ok(())), S::Ok);
    assert_eq!(
      autofill_respond_status(Err(laufey::AutofillRespondError::Invalid)),
      S::Invalid
    );
    assert_eq!(
      autofill_respond_status(Err(laufey::AutofillRespondError::Refused)),
      S::NotAllowed
    );
    assert_eq!(
      autofill_respond_status(Err(laufey::AutofillRespondError::Unsupported)),
      S::Unsupported
    );
  }

  #[test]
  fn fedcm_maps_from_laufey() {
    use deno_runtime::ops::desktop::DesktopEvent;

    use super::fedcm_capabilities_info;
    use super::fedcm_event;
    // LAUFEY_FEDCM_* one to one.
    let isolated = fedcm_capabilities_info(laufey::FedcmSupport::Isolated);
    assert!(isolated.isolated_world && !isolated.main_world);
    assert!(isolated.supported());
    let main = fedcm_capabilities_info(laufey::FedcmSupport::MainWorld);
    assert!(main.main_world && !main.isolated_world);
    assert!(main.supported());
    assert!(
      !fedcm_capabilities_info(laufey::FedcmSupport::Unsupported).supported()
    );
    // A request keeps laufey's document and is cancelled when it can't be
    // queued; a cancel needs no answer.
    let (event, id) = fedcm_event(laufey::FedcmEvent::Request {
      id: 9,
      json: r#"{"id":9,"kind":"choose"}"#.into(),
    });
    assert!(matches!(
      event,
      DesktopEvent::FedcmRequest { request_id: 9, ref json }
        if json == r#"{"id":9,"kind":"choose"}"#
    ));
    assert_eq!(id, Some(9));
    let (event, id) = fedcm_event(laufey::FedcmEvent::Cancel { id: 9 });
    assert!(matches!(event, DesktopEvent::FedcmCancel { request_id: 9 }));
    assert_eq!(id, None);
  }

  #[test]
  fn user_verification_and_key_errors_map_from_laufey() {
    use deno_runtime::ops::desktop::AuthenticatorKeyError as E;
    use deno_runtime::ops::desktop::UserVerificationResult as R;

    use super::authenticator_key_error;
    use super::user_verification_result;
    use super::user_verification_wait;
    assert_eq!(
      user_verification_result(laufey::UserVerification::Verified),
      R::Verified
    );
    assert_eq!(
      user_verification_result(laufey::UserVerification::Cancelled),
      R::Cancelled
    );
    assert_eq!(
      user_verification_result(laufey::UserVerification::Unavailable),
      R::Unavailable
    );
    assert_eq!(
      user_verification_result(laufey::UserVerification::Failed),
      R::Failed
    );
    // LAUFEY_KEY_* one to one, the reason kept.
    assert_eq!(
      authenticator_key_error(laufey::KeyError::NotSupported),
      E::NotSupported
    );
    assert_eq!(
      authenticator_key_error(laufey::KeyError::NotFound("none".into())),
      E::NotFound("none".into())
    );
    assert_eq!(
      authenticator_key_error(laufey::KeyError::Unavailable("no TPM".into())),
      E::Unavailable("no TPM".into())
    );
    assert_eq!(
      authenticator_key_error(laufey::KeyError::Failed("bad".into())),
      E::Failed("bad".into())
    );
    assert_eq!(
      authenticator_key_error(laufey::KeyError::Cancelled("dismissed".into())),
      E::Cancelled("dismissed".into())
    );
    assert_eq!(
      authenticator_key_error(laufey::KeyError::Exists("taken".into())),
      E::Exists("taken".into())
    );
    // The wait on laufey's callback follows its own clamp: 0 is 120 s, at
    // most 600 s.
    let secs = |ms| user_verification_wait(ms).as_secs();
    assert_eq!(secs(0), 120);
    assert_eq!(secs(1_500), 1);
    assert_eq!(secs(600_000), 600);
    assert_eq!(secs(u32::MAX), 600);
  }

  #[test]
  fn will_navigate_answers_map_to_laufey() {
    use super::will_navigate_answer;
    assert_eq!(will_navigate_answer(0), laufey::NavigationAnswer::Default);
    assert_eq!(will_navigate_answer(1), laufey::NavigationAnswer::Allow);
    assert_eq!(will_navigate_answer(2), laufey::NavigationAnswer::Refuse);
    assert_eq!(will_navigate_answer(7), laufey::NavigationAnswer::Default);
  }

  use deno_runtime::ops::desktop::PermissionState;

  use super::desktop_menu_item_to_laufey_menu_item;
  use super::desktop_value_to_laufey_value;
  use super::extract_fork_script_path;
  use super::laufey_dock_badge;
  use super::laufey_dock_progress_mode;
  use super::laufey_value_to_desktop_value;
  use super::login_item_state_str;
  use super::map_permission_status;
  use super::should_show_native_error_dialog;
  use super::without_host_args;

  #[test]
  fn the_app_args_leave_out_dbus_activation() {
    let os =
      |v: &[&str]| -> Vec<OsString> { v.iter().map(OsString::from).collect() };
    let linux = cfg!(target_os = "linux");
    let args = os(&["app", "--x", "--laufey-dbus-activated", "--", "acme://y"]);
    let want = if linux {
      os(&["app", "--x", "--", "acme://y"])
    } else {
      args.clone()
    };
    assert_eq!(without_host_args(args), want);
    // Only the first; after "--" or as the program it is the app's, and a
    // scheduled-notification launch never reaches the runtime.
    let args =
      os(&["app", "--laufey-dbus-activated", "--laufey-dbus-activated"]);
    let want = if linux {
      os(&["app", "--laufey-dbus-activated"])
    } else {
      args.clone()
    };
    assert_eq!(without_host_args(args), want);
    for kept in [
      &["app", "--", "--laufey-dbus-activated"][..],
      &["--laufey-dbus-activated"],
      &["app", "--laufey-notify", "0123456789abcdef"],
      &[],
    ] {
      assert_eq!(without_host_args(os(kept)), os(kept));
    }
  }

  #[test]
  fn the_app_args_leave_out_the_de_elevation_relaunch_argument() {
    let os =
      |v: &[&str]| -> Vec<OsString> { v.iter().map(OsString::from).collect() };
    let windows = cfg!(windows);
    // An elevated Windows CEF launch starts itself again with the switch
    // right after the program name; the app sees its own arguments only.
    let args = os(&["app", "--do-not-de-elevate", "--x", "acme://y"]);
    let want = if windows {
      os(&["app", "--x", "acme://y"])
    } else {
      args.clone()
    };
    assert_eq!(without_host_args(args), want);
    // Only there: anywhere else (or a second one) it is the app's.
    let args = os(&["app", "--do-not-de-elevate", "--do-not-de-elevate"]);
    let want = if windows {
      os(&["app", "--do-not-de-elevate"])
    } else {
      args.clone()
    };
    assert_eq!(without_host_args(args), want);
    for kept in [
      &["app", "--x", "--do-not-de-elevate"][..],
      &["app", "--", "--do-not-de-elevate"],
      &["--do-not-de-elevate"],
    ] {
      assert_eq!(without_host_args(os(kept)), os(kept));
    }
  }

  #[test]
  fn bindings_trust_the_app_origin_and_a_dev_server() {
    let origin =
      deno_lib::standalone::app_origin::AppOrigin::parse("myapp://app")
        .unwrap();
    assert_eq!(
      super::trusted_bridge_origins(&origin, None),
      vec!["myapp://app".to_string()]
    );
    // The dev server's origin, serialized as the browser reports it.
    assert_eq!(
      super::trusted_bridge_origins(
        &origin,
        Some("http://LOCALHOST:5173/some/path?x")
      ),
      vec![
        "myapp://app".to_string(),
        "http://localhost:5173".to_string()
      ]
    );
    assert_eq!(
      super::trusted_bridge_origins(&origin, Some("https://dev.example:443/")),
      vec!["myapp://app".to_string(), "https://dev.example".to_string()]
    );
    // Not a URL, or an opaque one: nothing added.
    for bad in ["not a url", "data:text/plain,x"] {
      assert_eq!(super::trusted_bridge_origins(&origin, Some(bad)).len(), 1);
    }
  }

  #[test]
  fn navigation_origins_are_the_trusted_ones_then_the_allowed_ones() {
    let trusted = vec![
      "myapp://app".to_string(),
      "http://localhost:5173".to_string(),
    ];
    let allowed = vec![
      "https://auth.example.com".to_string(),
      "myapp://app".to_string(),
    ];
    assert_eq!(
      super::navigation_origins(&trusted, &allowed),
      vec![
        "myapp://app".to_string(),
        "http://localhost:5173".to_string(),
        "https://auth.example.com".to_string(),
      ]
    );
    assert_eq!(super::navigation_origins(&trusted[..1], &[]), trusted[..1]);
  }

  #[test]
  fn window_handles_are_never_built_from_null_pointers() {
    let p = |v: usize| v as *mut std::ffi::c_void;
    let null = std::ptr::null_mut();
    // X11 without a Display: wgpu panicked on it (CEF on X11).
    let e =
      super::raw_window_handles(laufey::LAUFEY_WINDOW_HANDLE_X11, p(7), null)
        .unwrap_err();
    assert!(e.to_string().contains("null display"), "{e}");
    assert!(
      super::raw_window_handles(laufey::LAUFEY_WINDOW_HANDLE_X11, null, p(8))
        .is_err()
    );
    assert!(matches!(
      super::raw_window_handles(laufey::LAUFEY_WINDOW_HANDLE_X11, p(7), p(8)),
      Ok((
        raw_window_handle::RawWindowHandle::Xlib(_),
        raw_window_handle::RawDisplayHandle::Xlib(_)
      ))
    ));
    for t in [
      laufey::LAUFEY_WINDOW_HANDLE_APPKIT,
      laufey::LAUFEY_WINDOW_HANDLE_WIN32,
      laufey::LAUFEY_WINDOW_HANDLE_WAYLAND,
    ] {
      assert!(super::raw_window_handles(t, null, p(8)).is_err(), "{t}");
    }
    assert!(
      super::raw_window_handles(
        laufey::LAUFEY_WINDOW_HANDLE_WAYLAND,
        p(7),
        null
      )
      .is_err()
    );
    let e = super::raw_window_handles(
      laufey::LAUFEY_WINDOW_HANDLE_UNKNOWN,
      p(7),
      p(8),
    )
    .unwrap_err();
    assert!(e.to_string().contains("unknown Laufey window handle type"));
  }

  #[test]
  fn live_notifications_are_capped_oldest_first() {
    let mut live = std::collections::BTreeMap::new();
    for id in 1..=(super::MAX_LIVE_NOTIFICATIONS as u32 + 10) {
      super::remember_notification(&mut live, id, ());
    }
    assert_eq!(live.len(), super::MAX_LIVE_NOTIFICATIONS);
    // The ten oldest went; the newest is kept.
    assert_eq!(live.keys().next(), Some(&11));
    assert!(live.contains_key(&(super::MAX_LIVE_NOTIFICATIONS as u32 + 10)));
  }

  #[test]
  fn an_empty_dock_badge_clears_it() {
    // Dock.setBadge(null) arrives as "" and must clear (NULL to laufey),
    // not show a badge.
    assert_eq!(laufey_dock_badge(""), None);
    assert_eq!(laufey_dock_badge("7"), Some("7"));
  }

  #[test]
  fn dock_progress_modes_map_to_laufey() {
    // Dock.setProgress's mode reaches laufey unchanged (null, which removes
    // the bar, is the value's `None`, passed through as is).
    use deno_runtime::ops::desktop::DockProgressMode as Mode;
    assert_eq!(
      laufey_dock_progress_mode(Mode::Normal),
      laufey::DockProgressMode::Normal
    );
    assert_eq!(
      laufey_dock_progress_mode(Mode::Indeterminate),
      laufey::DockProgressMode::Indeterminate
    );
    assert_eq!(
      laufey_dock_progress_mode(Mode::Error),
      laufey::DockProgressMode::Error
    );
    assert_eq!(
      laufey_dock_progress_mode(Mode::Paused),
      laufey::DockProgressMode::Paused
    );
  }

  #[test]
  fn title_option_numbers_match_laufey() {
    // DESKTOP_JS's TITLE_VISIBILITIES / TOOLBAR_STYLES numbers.
    use laufey::TitleVisibility as V;
    use laufey::ToolbarStyle as T;
    assert_eq!(super::laufey_title_visibility(0), Some(V::Visible));
    assert_eq!(super::laufey_title_visibility(1), Some(V::Hidden));
    assert_eq!(super::laufey_title_visibility(2), None);
    assert_eq!(super::laufey_toolbar_style(0), Some(T::Automatic));
    assert_eq!(super::laufey_toolbar_style(1), Some(T::Unified));
    assert_eq!(super::laufey_toolbar_style(2), Some(T::UnifiedCompact));
    assert_eq!(super::laufey_toolbar_style(3), Some(T::Expanded));
    assert_eq!(super::laufey_toolbar_style(4), None);
    assert_eq!(super::laufey_toolbar_style(-1), None);
  }

  #[test]
  fn webview_command_numbers_match_laufey() {
    // LAUFEY_WEBVIEW_COMMAND_*: DESKTOP_JS's WEBVIEW_COMMANDS.
    use super::WebViewCommand as C;
    use super::webview_command;
    assert_eq!(webview_command(1), Some(C::Back));
    assert_eq!(webview_command(2), Some(C::Forward));
    assert_eq!(
      webview_command(3),
      Some(C::Reload {
        ignore_cache: false
      })
    );
    assert_eq!(webview_command(4), Some(C::Reload { ignore_cache: true }));
    assert_eq!(webview_command(5), Some(C::Stop));
    assert_eq!(webview_command(6), Some(C::Focus));
    assert_eq!(webview_command(7), Some(C::Raise));
    assert_eq!(webview_command(8), Some(C::Lower));
    assert_eq!(webview_command(9), Some(C::Blur));
    assert_eq!(webview_command(0), None);
    assert_eq!(webview_command(10), None);
  }

  #[test]
  fn webview_capture_format_numbers_match_laufey() {
    // LAUFEY_WEBVIEW_CAPTURE_*: DESKTOP_JS passes 0 for png, 1 for jpeg.
    assert!(matches!(
      super::laufey_capture_format(0),
      Some(laufey::CaptureFormat::Png)
    ));
    assert!(matches!(
      super::laufey_capture_format(1),
      Some(laufey::CaptureFormat::Jpeg)
    ));
    assert!(super::laufey_capture_format(2).is_none());
  }

  #[test]
  fn webview_events_and_errors_pass_through() {
    // The event names DESKTOP_JS dispatches and the codes its WebViewError
    // carries are laufey's own.
    use deno_runtime::ops::desktop::DesktopEvent;
    use laufey::WebViewEventKind as K;
    for (kind, name) in [
      (K::Title, "title"),
      (K::Url, "url"),
      (K::Load, "load"),
      (K::Console, "console"),
      (K::FocusChange, "focus-change"),
      (K::NewWindow, "new-window"),
      (K::Closed, "closed"),
      (K::FindResult, "find-result"),
      (K::ContextMenu, "context-menu"),
      (K::Key, "key"),
    ] {
      let ev = super::webview_desktop_event(laufey::WebViewEvent {
        web_view_id: 9,
        kind,
        detail_json: "{\"x\":1}".to_string(),
      });
      match ev {
        DesktopEvent::WebView {
          web_view_id,
          event,
          detail,
        } => {
          assert_eq!(web_view_id, 9);
          assert_eq!(event, name);
          assert_eq!(detail, "{\"x\":1}");
        }
        _ => panic!("not a web view event"),
      }
    }
    use laufey::WebViewError as E;
    for (error, code) in [
      (E::Unsupported, "unsupported"),
      (E::NotAllowedUrl, "not_allowed_url"),
      (E::Limit, "limit"),
      (E::NoWindow, "no_window"),
      (E::Invalid, "invalid"),
      (E::Closed, "closed"),
      (E::Failed, "failed"),
      (E::NotAllowed, "not_allowed"),
    ] {
      assert_eq!(error.code(), code);
    }
  }

  #[test]
  fn webview_options_reach_laufey_unchanged() {
    use deno_runtime::ops::desktop::WebViewBoundsInfo;
    use deno_runtime::ops::desktop::WebViewOptionsInfo;
    let o = super::laufey_webview_options(WebViewOptionsInfo {
      url: "https://example.com/".into(),
      bounds: WebViewBoundsInfo {
        x: 1.0,
        y: 2.0,
        width: 3.0,
        height: 4.0,
      },
      partition: Some("ephemeral:t".into()),
      visible: Some(false),
      allow_popups: Some("deny".into()),
      downloads: Some("ask".into()),
      permissions: Some("ask".into()),
      user_agent: Some("UA".into()),
      context_menu: Some("app".into()),
      clipboard_read: Some(true),
      clipboard_write: Some(false),
      forward_keys: Some(vec!["CmdOrCtrl+1".into()]),
      file_url: Some("file:///tmp/index.html".into()),
      read_access_url: Some("file:///tmp".into()),
      inspectable: Some(true),
      block_third_party_cookies: Some(true),
      global_privacy_control: Some(false),
      isolated_process: Some(true),
      autoplay_policy: Some("no-audio".into()),
      background_color: Some("#112233cc".into()),
    });
    assert_eq!(o.file_url.as_deref(), Some("file:///tmp/index.html"));
    assert_eq!(o.read_access_url.as_deref(), Some("file:///tmp"));
    assert_eq!(o.inspectable, Some(true));
    assert_eq!(o.block_third_party_cookies, Some(true));
    assert_eq!(o.global_privacy_control, Some(false));
    assert_eq!(o.isolated_process, Some(true));
    assert_eq!(o.autoplay_policy.as_deref(), Some("no-audio"));
    assert_eq!(o.background_color.as_deref(), Some("#112233cc"));
    assert_eq!(o.url, "https://example.com/");
    assert_eq!(
      o.bounds,
      laufey::WebViewBounds {
        x: 1.0,
        y: 2.0,
        width: 3.0,
        height: 4.0
      }
    );
    assert_eq!(o.partition.as_deref(), Some("ephemeral:t"));
    assert_eq!(o.visible, Some(false));
    assert_eq!(o.allow_popups.as_deref(), Some("deny"));
    assert_eq!(o.downloads.as_deref(), Some("ask"));
    assert_eq!(o.permissions.as_deref(), Some("ask"));
    assert_eq!(o.user_agent.as_deref(), Some("UA"));
    assert_eq!(o.context_menu.as_deref(), Some("app"));
    assert_eq!(o.clipboard_read, Some(true));
    assert_eq!(o.clipboard_write, Some(false));
    assert_eq!(o.forward_keys, Some(vec!["CmdOrCtrl+1".to_string()]));
  }

  #[test]
  fn backdrop_numbers_match_laufey() {
    // DESKTOP_JS's BACKGROUND_MATERIALS / BACKDROP_VIBRANCY numbers.
    use laufey::Backdrop as B;
    assert_eq!(super::laufey_backdrop(0, 0), Some(B::None));
    assert_eq!(super::laufey_backdrop(2, 0), Some(B::Acrylic));
    assert_eq!(super::laufey_backdrop(3, 0), Some(B::MicaAlt));
    assert_eq!(super::laufey_backdrop(5, 0), Some(B::Blur));
    assert_eq!(
      super::laufey_backdrop(4, 7),
      Some(B::Vibrancy(laufey::VibrancyMaterial::Sidebar))
    );
    assert_eq!(super::laufey_backdrop(4, 99), None);
    assert_eq!(super::laufey_backdrop(6, 0), None);
  }

  #[test]
  fn backdrop_options_map_to_laufey() {
    // DESKTOP_JS's VIBRANCY_STATES numbers (laufey API 62).
    use deno_runtime::ops::desktop::BackdropOptions as O;
    use laufey::VibrancyState as S;
    let state = |n| {
      super::laufey_backdrop_options(O {
        vibrancy_state: n,
        corner_radius: None,
      })
      .vibrancy_state
    };
    assert_eq!(state(0), S::FollowsWindow);
    assert_eq!(state(1), S::Active);
    assert_eq!(state(2), S::Inactive);
    let o = super::laufey_backdrop_options(O {
      vibrancy_state: 1,
      corner_radius: Some(12.0),
    });
    assert_eq!(o.corner_radius, Some(12.0));
    assert_eq!(
      super::laufey_backdrop_options(O::default()),
      laufey::BackdropOptions::default()
    );
  }

  #[test]
  fn desktop_env_overlay_publishes_the_serve_address_and_origins() {
    let origin =
      deno_lib::standalone::app_origin::AppOrigin::parse("myapp://app")
        .unwrap();
    let vars = super::desktop_env_overlay(
      &origin,
      Some("127.0.0.1:4321".parse().unwrap()),
    );
    assert_eq!(
      vars,
      vec![
        (
          "DENO_SERVE_ADDRESS",
          format!("memory:{}", super::scheme_bridge::DESKTOP_SERVE_NAME),
          // In-process only: a child process must not inherit it.
          false,
        ),
        ("DENO_DESKTOP_APP_ORIGIN", "myapp://app".to_string(), true),
        (
          "DENO_DESKTOP_WS_ORIGIN",
          "ws://127.0.0.1:4321".to_string(),
          true
        ),
        (
          "DENO_DESKTOP_WS_URL",
          format!(
            "ws://127.0.0.1:4321/.deno-desktop-relay/{}",
            super::scheme_bridge::relay_token().unwrap()
          ),
          // The relay token: not inherited.
          false
        ),
      ]
    );
    // No relay bound: no relay origin.
    assert_eq!(super::desktop_env_overlay(&origin, None).len(), 2);
  }

  // --- should_show_native_error_dialog ---
  //
  // See `should_show_native_error_dialog` / `DesktopStartupError` for the
  // rationale. In short: startup failures must be surfaced (the app never got
  // to report them), while post-load JS errors are left to the app's own
  // listeners so we don't show a duplicate dialog.

  #[test]
  fn startup_js_error_is_surfaced() {
    // A failed import / link error / top-level throw during the load phase
    // is tagged as a startup error and never reaches the app's listeners,
    // so the shell must show the dialog itself.
    assert!(should_show_native_error_dialog(true, false));
  }

  #[test]
  fn post_load_js_error_is_left_to_the_app() {
    // An uncaught error after the app loaded is reported by the app's own
    // error/unhandledrejection listeners: a second dialog here would just
    // duplicate it.
    assert!(!should_show_native_error_dialog(false, true));
  }

  #[test]
  fn non_js_crash_is_surfaced() {
    // A non-JS runtime crash has no JS listener to report it.
    assert!(should_show_native_error_dialog(false, false));
  }

  // --- extract_fork_script_path ---
  //
  // Framework dev servers (e.g. Next.js) call `child_process.fork()` to
  // re-exec this binary as a worker process. We detect that pattern by
  // argv shape: `<exe> run [flags…] script.js …`. Mis-classifying the
  // main launch as a worker would mean no window appears at all.

  fn args(parts: &[&str]) -> Vec<OsString> {
    parts.iter().map(|s| OsString::from(*s)).collect()
  }

  #[test]
  fn fork_argv_shape_returns_script_url() {
    let v =
      extract_fork_script_path(&args(&["myapp", "run", "/tmp/worker.js"]));
    let url = v.expect("argv with `run <abs-script>` is a worker");
    assert!(url.as_str().ends_with("worker.js"));
    assert_eq!(url.scheme(), "file");
  }

  #[test]
  fn fork_argv_skips_flags_before_script() {
    let v = extract_fork_script_path(&args(&[
      "myapp",
      "run",
      "--allow-net",
      "-A",
      "/tmp/worker.js",
    ]));
    assert!(v.is_some(), "flags before the script path must be skipped");
  }

  #[test]
  fn fork_argv_rejects_non_run_subcommand() {
    // Only `<exe> run …` is the worker shape. The main desktop launch
    // never has a subcommand at argv[1] — laufey passes no argv at all.
    assert!(extract_fork_script_path(&args(&["myapp"])).is_none());
    assert!(
      extract_fork_script_path(&args(&["myapp", "task", "build"])).is_none()
    );
    assert!(extract_fork_script_path(&args(&["myapp", "test"])).is_none());
  }

  #[test]
  fn fork_argv_run_with_only_flags_is_not_a_fork() {
    // `<exe> run --help` has no script path — don't claim this is a
    // worker.
    let v = extract_fork_script_path(&args(&["myapp", "run", "--help"]));
    assert!(
      v.is_none(),
      "argv with only flags after `run` is not a fork worker"
    );
  }

  #[test]
  fn fork_argv_bare_run_is_not_a_fork() {
    // `<exe> run` with no further args isn't enough to be a fork.
    assert!(extract_fork_script_path(&args(&["myapp", "run"])).is_none());
  }

  // --- map_permission_status ---

  #[test]
  fn permission_status_maps_one_to_one() {
    // Every laufey PermissionStatus must round-trip to the matching
    // deno PermissionState. Off-by-one swaps here would surface in JS
    // as "granted shows up as denied" — silent and very confusing.
    assert!(matches!(
      map_permission_status(laufey::PermissionStatus::Granted),
      PermissionState::Granted
    ));
    assert!(matches!(
      map_permission_status(laufey::PermissionStatus::Denied),
      PermissionState::Denied
    ));
    assert!(matches!(
      map_permission_status(laufey::PermissionStatus::Prompt),
      PermissionState::Prompt
    ));
    assert!(matches!(
      map_permission_status(laufey::PermissionStatus::Unsupported),
      PermissionState::Unsupported
    ));
  }

  // --- desktop_menu_item_to_laufey_menu_item ---

  #[test]
  fn menu_item_conversion_preserves_fields() {
    let item = denort::desktop::MenuItem::Item {
      label: "Save".into(),
      id: Some("file.save".into()),
      accelerator: Some("CmdOrCtrl+S".into()),
      enabled: true,
      checked: true,
      icon: Some(vec![0x89, b'P', b'N', b'G']),
      tooltip: Some("Save the current file".into()),
      destructive: true,
    };
    match desktop_menu_item_to_laufey_menu_item(item) {
      laufey::MenuItem::Item {
        label,
        id,
        accelerator,
        enabled,
        checked,
        icon,
        tooltip,
        destructive,
      } => {
        assert!(destructive);
        assert_eq!(label, "Save");
        assert_eq!(id.as_deref(), Some("file.save"));
        assert_eq!(accelerator.as_deref(), Some("CmdOrCtrl+S"));
        assert!(enabled);
        assert!(checked);
        assert_eq!(icon.as_deref(), Some(&[0x89, b'P', b'N', b'G'][..]));
        assert_eq!(tooltip.as_deref(), Some("Save the current file"));
      }
      _ => panic!("expected Item"),
    }
  }

  #[test]
  fn menu_item_conversion_recurses_into_submenus() {
    let item = denort::desktop::MenuItem::Submenu {
      label: "File".into(),
      items: vec![
        denort::desktop::MenuItem::Item {
          label: "Open".into(),
          id: Some("open".into()),
          accelerator: None,
          enabled: false,
          checked: false,
          icon: None,
          tooltip: None,
          destructive: false,
        },
        denort::desktop::MenuItem::Separator,
        denort::desktop::MenuItem::Role {
          role: "quit".into(),
        },
      ],
    };
    let converted = desktop_menu_item_to_laufey_menu_item(item);
    let laufey::MenuItem::Submenu { items, .. } = converted else {
      panic!("expected Submenu");
    };
    assert_eq!(items.len(), 3);
    // First child is an Item with enabled=false preserved.
    match &items[0] {
      laufey::MenuItem::Item { enabled, label, .. } => {
        assert_eq!(label, "Open");
        assert!(!enabled, "enabled=false must propagate through recursion");
      }
      _ => panic!("first child should be Item"),
    }
    assert!(matches!(items[1], laufey::MenuItem::Separator));
    match &items[2] {
      laufey::MenuItem::Role { role } => assert_eq!(role, "quit"),
      _ => panic!("third child should be Role"),
    }
  }

  // --- laufey_value_to_desktop_value / laufey_value_to_json / json_to_laufey_value ---

  #[test]
  fn laufey_value_to_desktop_value_covers_every_variant() {
    use deno_runtime::ops::desktop::DesktopValue;
    let conv = |v| laufey_value_to_desktop_value(v).unwrap();
    assert!(matches!(conv(laufey::Value::Null), DesktopValue::Null));
    assert!(matches!(
      conv(laufey::Value::Bool(true)),
      DesktopValue::Bool(true)
    ));
    assert!(matches!(conv(laufey::Value::Int(7)), DesktopValue::Int(7)));
    assert!(matches!(
      conv(laufey::Value::Double(1.5)),
      DesktopValue::Double(d) if d == 1.5
    ));
    match conv(laufey::Value::String("hi".into())) {
      DesktopValue::String(s) => assert_eq!(s, "hi"),
      _ => panic!(),
    }
    match conv(laufey::Value::Binary(vec![1, 2, 3])) {
      DesktopValue::Binary(b) => assert_eq!(b, vec![1, 2, 3]),
      _ => panic!(),
    }
  }

  #[test]
  fn laufey_value_to_desktop_value_recurses() {
    use deno_runtime::ops::desktop::DesktopValue;
    let v = laufey::Value::List(vec![
      laufey::Value::Int(1),
      laufey::Value::List(vec![laufey::Value::String("nested".into())]),
    ]);
    let dv = laufey_value_to_desktop_value(v).unwrap();
    let DesktopValue::List(outer) = dv else {
      panic!("outer must be List")
    };
    assert_eq!(outer.len(), 2);
    let DesktopValue::List(inner) = &outer[1] else {
      panic!("second element must be a nested List")
    };
    match &inner[0] {
      DesktopValue::String(s) => assert_eq!(s, "nested"),
      _ => panic!("inner element should be String"),
    }
  }

  #[test]
  fn laufey_value_to_desktop_value_bounds_renderer_depth() {
    use deno_runtime::ops::desktop::MAX_DEPTH;
    // Binding arguments come from the renderer, so their nesting is whatever
    // the page sent. This conversion recurses per level and `to_v8` recurses
    // over the result again, so an unbounded value would walk the runtime
    // thread off its stack. The deserializer's MAX_DEPTH doesn't cover this
    // direction — it never sees these values.
    fn nest(depth: usize) -> laufey::Value {
      let mut v = laufey::Value::Int(1);
      for _ in 0..depth {
        v = laufey::Value::List(vec![v]);
      }
      v
    }

    let err = laufey_value_to_desktop_value(nest(MAX_DEPTH + 1)).unwrap_err();
    assert!(err.contains("nested deeper than"), "got: {err}");

    // Objects nest through a separate arm, so they need their own guard.
    let mut v = laufey::Value::Int(1);
    for _ in 0..MAX_DEPTH + 1 {
      let mut dict = std::collections::HashMap::new();
      dict.insert("a".to_string(), v);
      v = laufey::Value::Dict(dict);
    }
    let err = laufey_value_to_desktop_value(v).unwrap_err();
    assert!(err.contains("nested deeper than"), "got: {err}");

    // At the limit it still converts, so the guard isn't just rejecting
    // anything structured.
    laufey_value_to_desktop_value(nest(MAX_DEPTH))
      .expect("nesting within the limit must still convert");
  }

  #[test]
  fn laufey_desktop_value_roundtrip() {
    use std::collections::HashMap;
    let mut dict = HashMap::new();
    dict.insert("name".to_string(), laufey::Value::String("ada".into()));
    dict.insert("count".to_string(), laufey::Value::Int(42));
    dict.insert("ok".to_string(), laufey::Value::Bool(true));
    dict.insert("bin".to_string(), laufey::Value::Binary(vec![1, 2, 255]));
    let v = laufey::Value::Dict(dict);

    // laufey → DesktopValue → laufey must preserve every variant —
    // including Binary, which the old serde_json transport dropped
    // (denoland/deno#36498).
    let back =
      desktop_value_to_laufey_value(laufey_value_to_desktop_value(v).unwrap());
    let laufey::Value::Dict(d) = back else {
      panic!("round-trip must yield Dict")
    };
    match d.get("name") {
      Some(laufey::Value::String(s)) => assert_eq!(s, "ada"),
      _ => panic!("name must round-trip as String"),
    }
    match d.get("count") {
      Some(laufey::Value::Int(42)) => {}
      _ => panic!("count must round-trip as Int(42)"),
    }
    match d.get("ok") {
      Some(laufey::Value::Bool(true)) => {}
      _ => panic!("ok must round-trip as Bool(true)"),
    }
    match d.get("bin") {
      Some(laufey::Value::Binary(b)) => assert_eq!(b, &vec![1, 2, 255]),
      _ => panic!("bin must round-trip as Binary"),
    }
  }

  // --- apply_pending_update ---
  //
  // State machine: presence/absence of `<dylib>.update`, `.backup`, and
  // `.update-ok` sentinel decides what apply_pending_update does next.
  // The four combinations have non-obvious effects (commit / rollback /
  // cleanup / no-op) and the consequences of getting them wrong are
  // serious (booting a half-applied dylib, or boot-looping on rollback).
  // Tests below exercise each branch using a tempdir as the live dylib
  // location.

  // apply_pending_update is unix-only (see its #[cfg(unix)] gate), so its
  // tests and helpers live in a unix-only submodule.
  #[cfg(unix)]
  mod pending_update_tests {
    use super::super::apply_pending_update;

    fn touch(path: &std::path::Path, content: &str) {
      std::fs::write(path, content).unwrap();
    }

    fn read(path: &std::path::Path) -> String {
      std::fs::read_to_string(path).unwrap()
    }

    /// Where these tests keep the patch op's record (DENEXT.md item 433).
    fn record(tmp: &std::path::Path) -> std::path::PathBuf {
      tmp.join("state").join("pending.sha256")
    }

    /// Stages `content` as the patch op does: the `.update` file and its
    /// digest in the record.
    fn stage(tmp: &std::path::Path, update: &std::path::Path, content: &str) {
      touch(update, content);
      let digest = denort::desktop::pending_update_digest(content.as_bytes());
      denort::desktop::write_pending_update_record(&record(tmp), &digest)
        .unwrap();
    }

    fn apply(tmp: &std::path::Path, dylib: &std::path::Path) -> bool {
      apply_pending_update(dylib, Some(&record(tmp)))
    }

    fn paths(
      tmp: &std::path::Path,
    ) -> (
      std::path::PathBuf,
      std::path::PathBuf,
      std::path::PathBuf,
      std::path::PathBuf,
    ) {
      let dylib = tmp.join("app.dylib");
      let update = tmp.join("app.dylib.update");
      let backup = tmp.join("app.dylib.backup");
      let sentinel = tmp.join("app.dylib.update-ok");
      (dylib, update, backup, sentinel)
    }

    #[test]
    fn pending_update_no_files_is_noop() {
      let tmp = tempfile::tempdir().unwrap();
      let (dylib, _, _, _) = paths(tmp.path());
      touch(&dylib, "live");
      let rolled_back = apply(tmp.path(), &dylib);
      assert!(!rolled_back, "no .update / .backup → no rollback");
      assert_eq!(read(&dylib), "live", "dylib must be untouched");
    }

    #[test]
    fn pending_update_swaps_in_new_dylib_when_update_exists() {
      let tmp = tempfile::tempdir().unwrap();
      let (dylib, update, backup, sentinel) = paths(tmp.path());
      touch(&dylib, "old");
      stage(tmp.path(), &update, "new");
      let rolled_back = apply(tmp.path(), &dylib);

      assert!(!rolled_back, "applying a fresh update is not a rollback");
      assert_eq!(
        read(&dylib),
        "new",
        "dylib must now hold the update contents"
      );
      assert!(backup.exists(), "live dylib must be preserved as .backup");
      assert_eq!(read(&backup), "old", "backup must be the *previous* dylib");
      // Stale sentinel from a prior update is cleared so the next launch
      // can detect THIS update's success/failure.
      assert!(!sentinel.exists());
      // The staged update file is consumed, and its record.
      assert!(!update.exists());
      assert!(!record(tmp.path()).exists());
    }

    // DENEXT.md item 433: a `.update` file the patch op didn't record (one
    // dropped next to the library, or replaced after the op wrote it) is
    // deleted, never swapped in.
    #[test]
    fn pending_update_without_its_record_is_discarded() {
      let tmp = tempfile::tempdir().unwrap();
      let (dylib, update, backup, _) = paths(tmp.path());
      touch(&dylib, "old");
      touch(&update, "planted");
      assert!(!apply(tmp.path(), &dylib));
      assert!(!apply_pending_update(&dylib, None));
      assert_eq!(read(&dylib), "old", "an unrecorded update is not applied");
      assert!(!update.exists(), "and is deleted");
      assert!(!backup.exists());

      // Recorded, then replaced: the digest no longer matches.
      stage(tmp.path(), &update, "new");
      touch(&update, "replaced");
      assert!(!apply(tmp.path(), &dylib));
      assert_eq!(read(&dylib), "old");
      assert!(!update.exists());
      assert!(!record(tmp.path()).exists());
    }

    #[test]
    fn pending_update_clears_stale_sentinel_before_swap() {
      let tmp = tempfile::tempdir().unwrap();
      let (dylib, update, backup, sentinel) = paths(tmp.path());
      touch(&dylib, "old");
      stage(tmp.path(), &update, "new");
      touch(&sentinel, "ok"); // sentinel left over from a previous launch
      touch(&backup, "very-old"); // and a backup, also stale
      apply(tmp.path(), &dylib);
      // After applying a new update: backup is the just-replaced 'old',
      // sentinel was cleared. The previous backup ("very-old") must not
      // persist, or rollback would resurrect a two-version-old dylib.
      assert_eq!(read(&backup), "old");
      assert!(!sentinel.exists());
    }

    #[test]
    fn pending_update_rolls_back_when_sentinel_missing() {
      // .backup present + no sentinel = previous update booted but crashed
      // before writing the sentinel. Rollback to backup.
      let tmp = tempfile::tempdir().unwrap();
      let (dylib, _, backup, _) = paths(tmp.path());
      touch(&dylib, "new-but-broken");
      touch(&backup, "old-but-known-good");
      let rolled_back = apply(tmp.path(), &dylib);
      assert!(rolled_back, "missing sentinel must trigger rollback");
      assert_eq!(
        read(&dylib),
        "old-but-known-good",
        "rollback must restore the backup contents over the live dylib"
      );
    }

    #[test]
    fn pending_update_cleans_up_after_successful_boot() {
      // .backup + .update-ok sentinel = previous update was applied AND
      // booted at least once. Clean up; we don't need to keep the backup
      // around forever.
      let tmp = tempfile::tempdir().unwrap();
      let (dylib, _, backup, sentinel) = paths(tmp.path());
      touch(&dylib, "new");
      touch(&backup, "old");
      touch(&sentinel, "ok");
      let rolled_back = apply(tmp.path(), &dylib);
      assert!(!rolled_back);
      assert!(!backup.exists(), "successful-boot path must delete .backup");
      assert!(
        !sentinel.exists(),
        "successful-boot path must delete sentinel"
      );
      assert_eq!(read(&dylib), "new", "dylib untouched on cleanup path");
    }

    // A headless worker the running app forks (`<exe> run <script>` with its
    // IPC channel) must not apply the update staged for the app's next
    // launch, nor roll back the update the app is trying out.
    #[test]
    fn worker_launch_leaves_a_staged_update_alone() {
      use std::ffi::OsString;

      use super::super::apply_pending_update_on_launch;
      use super::super::worker_launch::is_worker_launch;

      let tmp = tempfile::tempdir().unwrap();
      let (dylib, update, backup, sentinel) = paths(tmp.path());
      touch(&dylib, "old");
      stage(tmp.path(), &update, "new");
      let rec = record(tmp.path());
      let args: Vec<OsString> = vec!["run".into(), "worker.js".into()];
      let ipc = |n: &str| (n == "NODE_CHANNEL_FD").then(|| OsString::from("3"));
      let is_worker = is_worker_launch(&args, ipc);
      assert!(is_worker, "a forked `run` with an IPC channel is a worker");
      assert!(!apply_pending_update_on_launch(
        &dylib,
        is_worker,
        Some(&rec)
      ));
      assert_eq!(read(&dylib), "old", "the running app's dylib is untouched");
      assert_eq!(read(&update), "new", "the staged update waits");
      assert!(!backup.exists());

      // ... nor roll back an update on trial (no sentinel yet).
      std::fs::remove_file(&update).unwrap();
      touch(&backup, "previous");
      assert!(!apply_pending_update_on_launch(&dylib, true, Some(&rec)));
      assert_eq!(read(&dylib), "old");
      assert!(backup.exists() && !sentinel.exists());

      // The app's own launch (no worker argv or env) applies it.
      std::fs::remove_file(&backup).unwrap();
      stage(tmp.path(), &update, "new");
      let is_worker = is_worker_launch(&[], |_| None);
      assert!(!is_worker);
      assert!(!apply_pending_update_on_launch(
        &dylib,
        is_worker,
        Some(&rec)
      ));
      assert_eq!(read(&dylib), "new");
      assert_eq!(read(&backup), "old");
    }

    #[test]
    fn pending_update_with_only_sentinel_is_noop() {
      // Sentinel without backup or update — orphaned. Don't roll back
      // (there's nothing to roll back to) and don't touch the dylib.
      let tmp = tempfile::tempdir().unwrap();
      let (dylib, _, _, sentinel) = paths(tmp.path());
      touch(&dylib, "live");
      touch(&sentinel, "ok");
      let rolled_back = apply(tmp.path(), &dylib);
      assert!(!rolled_back);
      assert_eq!(read(&dylib), "live");
    }
  }

  #[test]
  fn desktop_value_to_laufey_handles_nested_arrays_and_objects() {
    use deno_runtime::ops::desktop::DesktopValue;
    let dv = DesktopValue::Dict(vec![
      (
        "list".into(),
        DesktopValue::List(vec![
          DesktopValue::Int(1),
          DesktopValue::Int(2),
          DesktopValue::Int(3),
        ]),
      ),
      (
        "nested".into(),
        DesktopValue::Dict(vec![(
          "key".into(),
          DesktopValue::String("value".into()),
        )]),
      ),
      ("null".into(), DesktopValue::Null),
    ]);
    let v = desktop_value_to_laufey_value(dv);
    let laufey::Value::Dict(d) = v else {
      panic!("expected Dict")
    };
    assert!(matches!(d.get("null"), Some(laufey::Value::Null)));
    match d.get("list") {
      Some(laufey::Value::List(items)) => assert_eq!(items.len(), 3),
      _ => panic!("list must convert to List"),
    }
    match d.get("nested") {
      Some(laufey::Value::Dict(inner)) => match inner.get("key") {
        Some(laufey::Value::String(s)) => assert_eq!(s, "value"),
        _ => panic!("nested.key must be String"),
      },
      _ => panic!("nested must convert to Dict"),
    }
  }

  #[test]
  fn login_item_states_match_the_runtime_names() {
    let names = [
      laufey::LoginItemState::Enabled,
      laufey::LoginItemState::Disabled,
      laufey::LoginItemState::RequiresApproval,
      laufey::LoginItemState::NotSupported,
    ]
    .map(login_item_state_str);
    assert_eq!(names, deno_runtime::ops::desktop::LOGIN_ITEM_STATES);
  }
}
