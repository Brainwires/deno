// Copyright 2018-2026 the Deno authors. MIT license.

//! Desktop window management ops for `deno compile --desktop`.
//!
//! These ops are included in the V8 snapshot so their external references
//! are stable. When `DesktopApi` is not present in OpState (non-desktop
//! builds), the ops silently no-op.

use std::borrow::Cow;
#[cfg(feature = "webgpu-surface")]
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::sync::OnceLock;

use deno_core::FromV8;
use deno_core::OpState;
#[cfg(feature = "webgpu-surface")]
use deno_core::cppgc::SameObject;
use deno_core::op2;
use deno_core::v8;
pub use deno_desktop_api::*;
use deno_error::JsErrorBox;

/// Whether `new BrowserWindow(options)` may adopt the bootstrap window
/// instead of creating one. It may only when every creation-time attribute
/// the options ask for is what the bootstrap window already has: adopting it
/// regardless silently dropped `frameless` / `noActivate` / `transparent` /
/// `transparentTitlebar` / `overlay` / `backgroundThrottling`, so a tray
/// panel (`attachPanel`) came out as an ordinary framed, focus-stealing
/// window. An attribute the options leave unset keeps the configured
/// `initialWindow` value.
fn adopts_initial_window(
  initial: &InitialWindowAttributes,
  options: Option<&BrowserWindowOptions>,
) -> bool {
  let Some(o) = options else {
    return true;
  };
  if o.parent.is_some() {
    return false;
  }
  let agrees = |asked: Option<bool>, has: bool| asked.is_none_or(|v| v == has);
  agrees(o.frameless, initial.frameless)
    && agrees(o.no_activate, initial.no_activate)
    && agrees(o.transparent_titlebar, initial.transparent_titlebar)
    && agrees(o.transparent, initial.transparent)
    && agrees(o.overlay, initial.overlay)
    && agrees(o.background_throttling.map(|t| !t), initial.unthrottled)
    && agrees(
      o.macos_hidden_mode
        .as_deref()
        .and_then(|m| macos_hidden_order_out(m).ok()),
      initial.macos_hidden_order_out,
    )
}

struct BrowserWindow {
  api: Arc<dyn DesktopApi>,
  window_id: u32,
  #[cfg(feature = "webgpu-surface")]
  surface: SameObject<deno_canvas::byow::UnsafeWindowSurface>,
  /// Set when JS has taken a `getNativeWindow()` surface. Once a webgpu
  /// surface holds the underlying raw window handles, destroying the OS
  /// window underneath it would dangle those handles in wgpu-internal state
  /// (use-after-free at present). We refuse to destroy the window in that
  /// case and only hide it; the surface keeps the window alive until JS
  /// releases the BrowserWindow (cppgc) and with it the surface.
  #[cfg_attr(
    not(feature = "webgpu-surface"),
    allow(dead_code, reason = "only mutated when webgpu + canvas are enabled")
  )]
  surface_taken: std::cell::Cell<bool>,
  /// The frame around the page (outer size minus page size) last seen while
  /// the window was in the normal state. `getNormalBounds` adds it to the
  /// backend's normal (page) size: measured while maximized or fullscreen
  /// the frame can be gone (window managers drop the borders of a maximized
  /// window), which would undersize the restored bounds.
  normal_chrome: std::cell::Cell<Option<(i32, i32)>>,
}

/// Create a wgpu surface for a window on the backend's UI thread.
///
/// On macOS, wgpu's Metal surface (`raw-window-metal`) reads the window's
/// `NSView`, which AppKit allows only on the main thread, and ops run on the
/// runtime thread: creating the surface there panicked (denoland/deno#36738).
/// Only creation hops. `present()` stays on the runtime thread once the
/// `CAMetalLayer` exists. A panic in the task is caught on the UI thread and
/// becomes an error.
///
/// # Safety
///
/// The handles must stay valid for the lifetime of the surface.
#[cfg(feature = "webgpu-surface")]
unsafe fn create_surface_on_ui_thread(
  api: &dyn DesktopApi,
  instance: &deno_webgpu::Instance,
  window_handle: raw_window_handle::RawWindowHandle,
  display_handle: raw_window_handle::RawDisplayHandle,
) -> Result<deno_webgpu::wgpu_core::id::SurfaceId, String> {
  struct CreateSurface {
    instance: deno_webgpu::Instance,
    window_handle: raw_window_handle::RawWindowHandle,
    display_handle: raw_window_handle::RawDisplayHandle,
  }
  // SAFETY: the raw handles are `!Send` only because they point at UI-thread
  // objects. They move to the UI thread, which is where wgpu dereferences
  // them.
  unsafe impl Send for CreateSurface {}
  impl CreateSurface {
    fn run(self) -> Result<deno_webgpu::wgpu_core::id::SurfaceId, String> {
      // SAFETY: the caller of `create_surface_on_ui_thread` keeps the handles
      // valid for the surface's lifetime.
      unsafe {
        self.instance.instance_create_surface(
          Some(self.display_handle),
          self.window_handle,
          None,
        )
      }
      .map_err(|e| e.to_string())
    }
  }

  let task = CreateSurface {
    instance: instance.clone(),
    window_handle,
    display_handle,
  };
  let (tx, rx) = std::sync::mpsc::sync_channel(1);
  api.run_on_ui_thread(Box::new(move || {
    let result =
      std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.run()))
        .unwrap_or_else(|_| Err("creating the surface panicked".to_string()));
    let _ = tx.send(result);
  }));
  rx.recv()
    .map_err(|_| "the UI thread task did not complete".to_string())?
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for BrowserWindow {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"BrowserWindow"
  }
}

impl deno_core::Resource for BrowserWindow {
  fn name(&self) -> Cow<'_, str> {
    "BrowserWindow".into()
  }
}

struct EventTargetSetup {
  brand: v8::Global<v8::Value>,
  set_event_target_data: v8::Global<v8::Function>,
}

/// The backend, the webidl brand and `setEventTargetData`.
type ClassPrerequisites = (
  Arc<dyn DesktopApi>,
  v8::Global<v8::Value>,
  v8::Global<v8::Function>,
);

/// What a native class constructor needs before it creates anything: the
/// desktop backend and DESKTOP_JS's event-target setup. The classes sit on
/// `core.ops` and survive `removeImportedOps()` (NOT_IMPORTED_OPS), so a
/// plain `deno run` can construct them: there they throw `NotSupported`
/// instead of panicking the process.
fn class_prerequisites(
  state: &OpState,
  class: &str,
) -> Result<ClassPrerequisites, JsErrorBox> {
  let api = constructor_api(state, class)?;
  let setup = state.try_borrow::<EventTargetSetup>().ok_or_else(|| {
    JsErrorBox::new(
      "NotSupported",
      format!("{class} is only available once the desktop runtime is set up"),
    )
  })?;
  Ok((
    api,
    setup.brand.clone(),
    setup.set_event_target_data.clone(),
  ))
}

/// Brands a freshly made native object as an EventTarget, as DESKTOP_JS set
/// it up in `op_desktop_init`.
fn init_event_target<'s>(
  scope: &mut v8::PinScope<'s, '_>,
  object: v8::Local<'s, v8::Object>,
  brand: &v8::Global<v8::Value>,
  set_event_target_data: &v8::Global<v8::Function>,
) {
  let brand = v8::Local::new(scope, brand);
  object.set(scope, brand, brand);
  let set_event_target_data = v8::Local::new(scope, set_event_target_data);
  let null = v8::null(scope);
  set_event_target_data.call(scope, null.into(), &[object.into()]);
}

#[op2]
impl BrowserWindow {
  #[constructor]
  fn new(
    state: &OpState,
    scope: &mut v8::PinScope<'_, '_>,
    #[scoped] options: Option<BrowserWindowOptions>,
  ) -> Result<v8::Global<v8::Value>, JsErrorBox> {
    let (api, brand, set_event_target_data) =
      class_prerequisites(state, "BrowserWindow")?;
    // Before anything is created: a title with a NUL used to be refused only
    // after the window existed (and left it open).
    if let Some(title) = options.as_ref().and_then(|o| o.title.as_deref()) {
      reject_nul("the window title", title)?;
    }
    let hidden_order_out = match options
      .as_ref()
      .and_then(|o| o.macos_hidden_mode.as_deref())
    {
      Some(mode) => macos_hidden_order_out(mode)?,
      None => false,
    };

    // Use the initial window if this is the first BrowserWindow whose
    // creation-time options it satisfies, otherwise create a new one (the
    // bootstrap window then stays available to a later BrowserWindow).
    let parent_id = options.as_ref().and_then(|o| o.parent);
    if let Some(pid) = parent_id
      && (pid == 0 || api.is_closed(pid))
    {
      return Err(JsErrorBox::type_error("Parent window is unknown or closed"));
    }
    let window_id = match state
      .try_borrow::<InitialWindowId>()
      .filter(|iw| adopts_initial_window(&iw.1, options.as_ref()))
      .and_then(|iw| iw.0.lock().unwrap().take())
    {
      Some(id) => id,
      None => {
        let width = options.as_ref().and_then(|o| o.width).unwrap_or(800);
        let height = options.as_ref().and_then(|o| o.height).unwrap_or(600);
        let frameless =
          options.as_ref().and_then(|o| o.frameless).unwrap_or(false);
        let no_activate = options
          .as_ref()
          .and_then(|o| o.no_activate)
          .unwrap_or(false);
        let transparent_titlebar = options
          .as_ref()
          .and_then(|o| o.transparent_titlebar)
          .unwrap_or(false);
        let transparent = options
          .as_ref()
          .and_then(|o| o.transparent)
          .unwrap_or(false);
        let hidden = options.as_ref().and_then(|o| o.show) == Some(false);
        let overlay = options.as_ref().and_then(|o| o.overlay).unwrap_or(false);
        let background_throttling = options
          .as_ref()
          .and_then(|o| o.background_throttling)
          .unwrap_or(true);
        if let Some(pid) = parent_id {
          let id = api.create_child_window(
            pid,
            width,
            height,
            frameless,
            no_activate,
            transparent_titlebar,
            transparent,
            hidden,
            overlay,
            background_throttling,
            hidden_order_out,
          );
          if id == 0 {
            if !api.window_capabilities().child_window {
              return Err(JsErrorBox::new(
                "NotSupported",
                "OS-attached child windows are not supported on this backend",
              ));
            }
            return Err(JsErrorBox::type_error(
              "Parent window is unknown or closed",
            ));
          }
          id
        } else {
          api.create_window(
            width,
            height,
            frameless,
            no_activate,
            transparent_titlebar,
            transparent,
            hidden,
            overlay,
            background_throttling,
            hidden_order_out,
          )
        }
      }
    };
    // The adopted bootstrap window is created hidden: `show: false` keeps it
    // so (the app owns its visibility from here, no reveal on first load).
    if options.as_ref().and_then(|o| o.show) == Some(false) {
      api.hide(window_id);
    }

    // Default the window title to the app name when the app doesn't set one,
    // so the window shows e.g. "MyApp" instead of the backend's internal
    // default (`laufey_webview`). An explicit `title` option below overrides
    // this, and a page that sets `document.title` overrides it at the OS level.
    if options.as_ref().and_then(|o| o.title.as_ref()).is_none()
      && let Some(name) = state.try_borrow::<DesktopAppName>()
      && !name.0.is_empty()
    {
      api.set_title(window_id, &name.0);
    }

    if let Some(options) = &options {
      if let Some(title) = &options.title {
        api.set_title(window_id, title);
      }
      // Only the dimensions the options give: an adopted bootstrap window
      // keeps its `initialWindow` size for the others (a `{ title }` alone
      // used to shrink it to 800x600), and a new window was already created
      // at its size.
      if options.width.is_some() || options.height.is_some() {
        let (width, height) = api.get_window_size(window_id);
        api.set_window_size(
          window_id,
          options.width.unwrap_or(width),
          options.height.unwrap_or(height),
        );
      }
      if let (Some(x), Some(y)) = (options.x, options.y) {
        // A position saved on a monitor that is gone lands on-screen.
        let (width, height) = api.get_window_outer_size(window_id);
        let rect = place_on_screen(
          api.as_ref(),
          DesktopRect {
            x,
            y,
            width,
            height,
          },
        );
        api.set_window_position(window_id, rect.x, rect.y);
      }
      if let Some(resizable) = options.resizable {
        api.set_resizable(window_id, resizable);
      }
      if let Some(always_on_top) = options.always_on_top {
        api.set_always_on_top(window_id, always_on_top);
      }
      if let Some(opacity) = options.opacity {
        api.set_window_opacity(window_id, opacity);
      }
      if let Some(skip) = options.skip_taskbar {
        api.set_skip_taskbar(window_id, skip);
      }
    }

    // The frame a normal window adds around its content, noted now while
    // the new window is normal, so getNormalBounds() of a window the user
    // put into fullscreen (or maximized) before the app asked anything still
    // adds the title bar back.
    let normal_chrome = std::cell::Cell::new(None);
    note_normal_chrome(api.as_ref(), window_id, &normal_chrome);
    let window = BrowserWindow {
      api,
      window_id,
      #[cfg(feature = "webgpu-surface")]
      surface: SameObject::new(),
      surface_taken: std::cell::Cell::new(false),
      normal_chrome,
    };
    let window = deno_core::cppgc::make_cppgc_object(scope, window);
    init_event_target(scope, window, &brand, &set_event_target_data);
    let window = window.cast::<v8::Value>();

    Ok(v8::Global::new(scope, window))
  }

  #[getter]
  fn window_id(&self) -> u32 {
    self.window_id
  }

  // Keep the native primitive separate from DESKTOP_JS's public `bind`
  // wrapper. The deferred fast-call upgrade may replace this symbol-backed
  // method without overwriting the wrapper.
  #[fast]
  #[symbol("Deno_privateDesktopBind")]
  fn bind(
    &self,
    #[string] name: &str,
    #[string] origins: &str,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul("the binding name", name)?;
    let origins = BindOrigins::from_spec(origins)?;
    self.api.bind(self.window_id, name, origins);
    Ok(())
  }

  #[fast]
  #[symbol("Deno_privateDesktopUnbind")]
  fn unbind(&self, #[string] name: &str) -> Result<(), deno_error::JsErrorBox> {
    reject_nul("the binding name", name)?;
    self.api.unbind(self.window_id, name);
    Ok(())
  }

  #[fast]
  fn set_title(
    &self,
    #[string] title: &str,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul("the window title", title)?;
    self.api.set_title(self.window_id, title);
    Ok(())
  }

  fn get_size(&self) -> (i32, i32) {
    self.api.get_window_size(self.window_id)
  }

  #[fast]
  #[getter]
  fn inner_width(&self) -> i32 {
    self.api.get_window_size(self.window_id).0
  }

  #[fast]
  #[getter]
  fn inner_height(&self) -> i32 {
    self.api.get_window_size(self.window_id).1
  }

  #[fast]
  #[getter]
  fn outer_width(&self) -> i32 {
    self.api.get_window_outer_size(self.window_id).0
  }

  #[fast]
  #[getter]
  fn outer_height(&self) -> i32 {
    self.api.get_window_outer_size(self.window_id).1
  }

  #[fast]
  #[getter]
  fn device_pixel_ratio(&self) -> f64 {
    self.api.get_window_scale_factor(self.window_id)
  }

  #[fast]
  fn set_size(&self, #[smi] width: i32, #[smi] height: i32) {
    self.api.set_window_size(self.window_id, width, height);
  }

  fn get_position(&self) -> (i32, i32) {
    self.api.get_window_position(self.window_id)
  }

  #[fast]
  #[getter]
  fn screen_x(&self) -> i32 {
    self.api.get_window_position(self.window_id).0
  }

  #[fast]
  #[getter]
  fn screen_y(&self) -> i32 {
    self.api.get_window_position(self.window_id).1
  }

  #[fast]
  #[getter]
  fn screen_left(&self) -> i32 {
    self.api.get_window_position(self.window_id).0
  }

  #[fast]
  #[getter]
  fn screen_top(&self) -> i32 {
    self.api.get_window_position(self.window_id).1
  }

  fn get_inner_position(&self) -> (i32, i32) {
    self.api.get_window_inner_position(self.window_id)
  }

  #[fast]
  fn set_position(&self, #[smi] x: i32, #[smi] y: i32) {
    let (width, height) = self.api.get_window_outer_size(self.window_id);
    let rect = place_on_screen(
      self.api.as_ref(),
      DesktopRect {
        x,
        y,
        width,
        height,
      },
    );
    self.api.set_window_position(self.window_id, rect.x, rect.y);
  }

  // --- State (laufey API 38) ---

  #[fast]
  fn maximize(&self) {
    note_normal_chrome(self.api.as_ref(), self.window_id, &self.normal_chrome);
    self
      .api
      .set_window_state(self.window_id, WindowAction::Maximize);
  }

  #[fast]
  fn unmaximize(&self) {
    self
      .api
      .set_window_state(self.window_id, WindowAction::Unmaximize);
  }

  #[fast]
  fn minimize(&self) {
    note_normal_chrome(self.api.as_ref(), self.window_id, &self.normal_chrome);
    self
      .api
      .set_window_state(self.window_id, WindowAction::Minimize);
  }

  #[fast]
  fn restore(&self) {
    self
      .api
      .set_window_state(self.window_id, WindowAction::Restore);
  }

  #[fast]
  fn set_full_screen(&self, flag: bool) {
    if flag {
      note_normal_chrome(
        self.api.as_ref(),
        self.window_id,
        &self.normal_chrome,
      );
    }
    self.api.set_window_state(
      self.window_id,
      if flag {
        WindowAction::EnterFullscreen
      } else {
        WindowAction::LeaveFullscreen
      },
    );
  }

  #[fast]
  fn is_maximized(&self) -> bool {
    self.api.get_window_state(self.window_id).maximized
  }

  #[fast]
  fn is_minimized(&self) -> bool {
    self.api.get_window_state(self.window_id).minimized
  }

  #[fast]
  fn is_full_screen(&self) -> bool {
    self.api.get_window_state(self.window_id).fullscreen
  }

  // --- Size constraints ---

  #[fast]
  fn set_minimum_size(&self, #[smi] width: i32, #[smi] height: i32) {
    let mut c = self.api.get_size_constraints(self.window_id);
    c[0] = width.max(0);
    c[1] = height.max(0);
    self.api.set_size_constraints(self.window_id, c);
  }

  fn get_minimum_size(&self) -> (i32, i32) {
    let c = self.api.get_size_constraints(self.window_id);
    (c[0], c[1])
  }

  #[fast]
  fn set_maximum_size(&self, #[smi] width: i32, #[smi] height: i32) {
    let mut c = self.api.get_size_constraints(self.window_id);
    c[2] = width.max(0);
    c[3] = height.max(0);
    self.api.set_size_constraints(self.window_id, c);
  }

  fn get_maximum_size(&self) -> (i32, i32) {
    let c = self.api.get_size_constraints(self.window_id);
    (c[2], c[3])
  }

  // --- Bounds ---

  /// The outer frame: `getPosition()` + `outerWidth` / `outerHeight`.
  #[serde]
  fn get_bounds(&self) -> DesktopRect {
    note_normal_chrome(self.api.as_ref(), self.window_id, &self.normal_chrome);
    outer_bounds(self.api.as_ref(), self.window_id)
  }

  /// The page area: `getInnerPosition()` + `getSize()`.
  #[serde]
  fn get_content_bounds(&self) -> DesktopRect {
    let (x, y) = self.api.get_window_inner_position(self.window_id);
    let (width, height) = self.api.get_window_size(self.window_id);
    DesktopRect {
      x,
      y,
      width,
      height,
    }
  }

  /// Like `getBounds()`, for the bounds the window returns to when it
  /// leaves the maximized / minimized / fullscreen state.
  #[serde]
  fn get_normal_bounds(&self) -> DesktopRect {
    let (chrome_w, chrome_h) = note_normal_chrome(
      self.api.as_ref(),
      self.window_id,
      &self.normal_chrome,
    );
    match self.api.get_normal_bounds(self.window_id) {
      Some((x, y, w, h)) => DesktopRect {
        x,
        y,
        width: w + chrome_w,
        height: h + chrome_h,
      },
      None => outer_bounds(self.api.as_ref(), self.window_id),
    }
  }

  /// Set the outer frame (missing fields keep their value). The result is
  /// kept on-screen (see `ensure_on_screen`).
  fn set_bounds(&self, #[scoped] bounds: BoundsOptions) {
    let current = outer_bounds(self.api.as_ref(), self.window_id);
    let (inner_w, inner_h) = self.api.get_window_size(self.window_id);
    let chrome_w = (current.width - inner_w).max(0);
    let chrome_h = (current.height - inner_h).max(0);
    let target = DesktopRect {
      x: bounds.x.unwrap_or(current.x),
      y: bounds.y.unwrap_or(current.y),
      width: bounds.width.unwrap_or(current.width),
      height: bounds.height.unwrap_or(current.height),
    };
    let rect = place_on_screen(self.api.as_ref(), target);
    if rect.width != current.width || rect.height != current.height {
      self.api.set_window_size(
        self.window_id,
        (rect.width - chrome_w).max(1),
        (rect.height - chrome_h).max(1),
      );
    }
    if rect.x != current.x || rect.y != current.y {
      self.api.set_window_position(self.window_id, rect.x, rect.y);
    }
  }

  /// The id of the display the window is on (`Deno.desktop.screens()`), or
  /// 0 when unknown (display ids are never 0).
  #[fast]
  #[symbol("Deno_privateDesktopScreenId")]
  fn screen_id(&self) -> f64 {
    self.api.window_screen_id(self.window_id).unwrap_or(0) as f64
  }

  // --- Chrome (string mapping in DESKTOP_JS) ---

  #[fast]
  #[symbol("Deno_privateDesktopTitleBarStyle")]
  fn title_bar_style(&self, #[smi] style: i32) -> bool {
    self.api.set_titlebar_style(self.window_id, style)
  }

  #[fast]
  #[symbol("Deno_privateDesktopTitleVisibility")]
  fn title_visibility(&self, #[smi] visibility: i32) -> bool {
    self.api.set_title_visibility(self.window_id, visibility)
  }

  #[fast]
  #[symbol("Deno_privateDesktopToolbarStyle")]
  fn toolbar_style(&self, #[smi] style: i32) -> bool {
    self.api.set_toolbar_style(self.window_id, style)
  }

  /// `BrowserWindow.createWebView(options)` (laufey API 58): the outcome,
  /// never an exception for a refusal (DESKTOP_JS throws the
  /// `WebViewError`).
  #[serde]
  #[symbol("Deno_privateDesktopCreateWebView")]
  fn create_web_view(
    &self,
    #[serde] options: WebViewOptionsInfo,
  ) -> WebViewOutcome {
    create_webview_outcome(self.api.as_ref(), self.window_id, options)
  }

  /// `BrowserWindow.downloadURL(url, options?)` (laufey API 74): initiate a
  /// programmatic download through this window's download pipeline.
  #[serde]
  #[symbol("Deno_privateDesktopDownloadUrl")]
  fn download_url(
    &self,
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
    if self.api.is_closed(self.window_id) {
      return WebViewOutcome::error(WEBVIEW_CLOSED, "the window is closed");
    }
    match self.api.window_download_url(
      self.window_id,
      url,
      options_json.as_deref(),
    ) {
      Ok(()) => WebViewOutcome::ok(),
      Err(code) => WebViewOutcome::code(code),
    }
  }

  #[fast]
  #[symbol("Deno_privateDesktopWindowButtonPosition")]
  fn window_button_position(
    &self,
    reset: bool,
    #[smi] x: i32,
    #[smi] y: i32,
  ) -> bool {
    self.api.set_traffic_light_position(
      self.window_id,
      if reset { None } else { Some((x, y)) },
    )
  }

  #[fast]
  #[symbol("Deno_privateDesktopBackdrop")]
  fn backdrop(&self, #[smi] backdrop: i32, #[smi] material: i32) -> bool {
    self.api.set_backdrop(self.window_id, backdrop, material)
  }

  /// The backdrop with `{ state, cornerRadius }` (laufey API 62); DESKTOP_JS
  /// has validated them (a radius of -1 is none), and anything else is
  /// refused here too (`false`).
  #[fast]
  #[symbol("Deno_privateDesktopBackdropOptions")]
  fn backdrop_options(
    &self,
    #[smi] backdrop: i32,
    #[smi] material: i32,
    #[smi] state: i32,
    corner_radius: f64,
  ) -> bool {
    let Some(options) = BackdropOptions::from_js(state, corner_radius) else {
      return false;
    };
    self.api.set_backdrop_with_options(
      self.window_id,
      backdrop,
      material,
      options,
    )
  }

  #[fast]
  fn is_resizable(&self) -> bool {
    self.api.is_resizable(self.window_id)
  }

  #[fast]
  fn set_resizable(&self, resizable: bool) {
    self.api.set_resizable(self.window_id, resizable);
  }

  #[fast]
  fn is_always_on_top(&self) -> bool {
    self.api.is_always_on_top(self.window_id)
  }

  #[fast]
  fn set_always_on_top(&self, always_on_top: bool) {
    self.api.set_always_on_top(self.window_id, always_on_top);
  }

  // --- Overlay windows (laufey API 50). DESKTOP_JS wraps the private ones
  // in Electron's shapes (`setIgnoreMouseEvents`, `setHitRegion`,
  // `setVisibleOnAllWorkspaces`, `setAlwaysOnTop(flag, level)`).

  #[fast]
  #[symbol("Deno_privateDesktopIgnoreMouseEvents")]
  fn ignore_mouse_events(&self, ignore: bool, forward: bool) {
    self
      .api
      .set_ignore_mouse_events(self.window_id, ignore, forward);
  }

  #[symbol("Deno_privateDesktopHitRegion")]
  fn hit_region(
    &self,
    #[serde] rects: Option<Vec<DesktopRect>>,
  ) -> Result<(), JsErrorBox> {
    if rects
      .as_ref()
      .is_some_and(|r| r.len() > MAX_HIT_REGION_RECTS)
    {
      return Err(JsErrorBox::range_error(format!(
        "setHitRegion() takes at most {MAX_HIT_REGION_RECTS} rectangles"
      )));
    }
    self.api.set_hit_region(self.window_id, rects.as_deref());
    Ok(())
  }

  #[fast]
  fn set_skip_taskbar(&self, skip: bool) -> bool {
    self.api.set_skip_taskbar(self.window_id, skip)
  }

  #[fast]
  #[symbol("Deno_privateDesktopAllWorkspaces")]
  fn all_workspaces(&self, visible: bool, full_screen: bool) -> bool {
    self
      .api
      .set_visible_on_all_workspaces(self.window_id, visible, full_screen)
  }

  #[fast]
  #[symbol("Deno_privateDesktopWindowLevel")]
  fn window_level(&self, #[smi] level: i32) -> bool {
    self.api.set_window_level(self.window_id, level)
  }

  #[fast]
  fn get_opacity(&self) -> f64 {
    self.api.get_window_opacity(self.window_id)
  }

  #[fast]
  fn set_opacity(&self, opacity: f64) {
    self.api.set_window_opacity(self.window_id, opacity);
  }

  #[fast]
  fn is_closed(&self) -> bool {
    self.api.is_closed(self.window_id)
  }

  #[fast]
  fn close(&self) {
    // Always a real close: the window counts as closed, and the app quits
    // when it was the last one. A window a WebGPU surface holds is hidden and
    // kept instead of destroyed by the shared close path
    // (`note_surface_attached`, `native_close_action`); this used to only
    // hide it here, so `isClosed()` stayed false and a last window closed
    // this way never quit the app.
    self.api.close_window(self.window_id);
  }

  #[fast]
  fn is_visible(&self) -> bool {
    self.api.is_visible(self.window_id)
  }

  #[fast]
  fn show(&self) {
    self.api.show(self.window_id);
  }

  /// Show this window without activating the application or stealing keyboard
  /// focus (laufey API 74).
  #[fast]
  fn show_inactive(&self) {
    self.api.show_inactive(self.window_id);
  }

  #[fast]
  fn hide(&self) {
    self.api.hide(self.window_id);
  }

  #[fast]
  fn focus(&self) {
    self.api.focus(self.window_id);
  }

  #[fast]
  fn navigate(
    &self,
    #[string] url: &str,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul("the URL", url)?;
    self.api.navigate(self.window_id, url);
    Ok(())
  }

  fn open_devtools(
    &self,
    #[serde] options: Option<OpenDevtoolsOptions>,
  ) -> Result<(), deno_error::JsErrorBox> {
    let (renderer, deno) = match options {
      Some(opts) => (opts.renderer.unwrap_or(true), opts.deno.unwrap_or(true)),
      None => (true, true),
    };
    if !renderer && !deno {
      return Err(deno_error::JsErrorBox::type_error(
        "At least one of 'renderer' or 'deno' must be true",
      ));
    }
    self.api.open_devtools(self.window_id, renderer, deno);
    Ok(())
  }

  /// Close this window's DevTools (laufey API 40).
  #[fast]
  fn close_devtools(&self) {
    self.api.close_devtools(self.window_id);
  }

  /// Whether this window's DevTools are open (laufey API 40).
  #[fast]
  fn is_devtools_open(&self) -> bool {
    self.api.is_devtools_open(self.window_id)
  }

  /// Whether this window's engine lets DevTools open (laufey API 40).
  #[fast]
  fn is_devtools_enabled(&self) -> bool {
    self.api.devtools_enabled(self.window_id)
  }

  #[fast]
  fn reload(&self) {
    self
      .api
      .execute_js(self.window_id, "location.reload()", Box::new(|_| {}));
  }

  async fn execute_js(
    &self,
    #[string] script: String,
  ) -> Result<ExecuteJsResult, deno_error::JsErrorBox> {
    reject_nul("the script", &script)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    self.api.execute_js(
      self.window_id,
      &script,
      Box::new(move |result| {
        let _ = tx.send(result);
      }),
    );
    let result = rx.await.map_err(|_| {
      deno_error::JsErrorBox::generic("execute_js callback dropped")
    })?;
    Ok(ExecuteJsResult(result))
  }

  fn set_application_menu(
    &self,
    #[serde] menu: Vec<MenuItem>,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul_in_menu(&menu)?;
    self.api.set_application_menu(self.window_id, menu);
    Ok(())
  }

  fn show_context_menu(
    &self,
    #[smi] x: i32,
    #[smi] y: i32,
    #[serde] menu: Vec<MenuItem>,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul_in_menu(&menu)?;
    self.api.show_context_menu(self.window_id, x, y, menu);
    Ok(())
  }

  fn get_native_window(
    &self,
    state: &OpState,
    scope: &mut v8::PinScope<'_, '_>,
  ) -> Result<v8::Global<v8::Object>, deno_error::JsErrorBox> {
    #[cfg(not(feature = "webgpu-surface"))]
    {
      let _ = (state, scope);
      Err(deno_error::JsErrorBox::generic(
        "BrowserWindow.getNativeWindow is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
      ))
    }
    #[cfg(feature = "webgpu-surface")]
    {
      let instance = state
        .try_borrow::<deno_webgpu::Instance>()
        .ok_or_else(|| {
          deno_error::JsErrorBox::type_error(
            "Cannot create surface outside of WebGPU context. Did you forget to call `navigator.gpu.requestAdapter()`?",
          )
        })?
        .clone();

      let api = self.api.clone();
      let window_id = self.window_id;

      // Hoisted out of the `surface.try_get` closure so the
      // `get_raw_window_handle` failure path can bubble before we ever
      // touch wgpu (and can't unwind across the laufey C ABI). It also stays on
      // this thread rather than moving into the UI-thread hop below: laufey's
      // winit backend blocks the caller until the UI thread has created the
      // window, so asking from the UI thread would stall it.
      let (win_handle, display_handle) =
        api.get_raw_window_handle(window_id)?;

      let result = self.surface.try_get(scope, move |_| {
        // SAFETY: The raw handles are valid for the lifetime of the OS window.
        // Once a surface has been taken (`note_surface_attached` below) every
        // close path hides the window instead of destroying it
        // (`native_close_action`), and the OS window outlives
        // both the cached `SameObject<UnsafeWindowSurface>` and the
        // BrowserWindow itself, so the handles remain valid for the surface's
        // lifetime.
        let surface_id = unsafe {
          create_surface_on_ui_thread(
            &*api,
            &instance,
            win_handle,
            display_handle,
          )
        }
        .map_err(|e| {
          deno_error::JsErrorBox::generic(format!(
            "failed to create wgpu surface: {e}"
          ))
        })?;
        let (width, height) = api.get_window_size(window_id);
        Ok::<_, deno_error::JsErrorBox>(
          deno_canvas::byow::UnsafeWindowSurface {
            data: std::rc::Rc::new(RefCell::new(
              deno_webgpu::canvas::SurfaceData {
                id: surface_id,
                width: width as u32,
                height: height as u32,
                instance,
              },
            )),
            active_context: Default::default(),
          },
        )
      })?;
      // Only suppress close() once the surface is actually live. If
      // surface creation failed above, the window is still safe to close.
      self.surface_taken.set(true);
      // And the closes that don't go through `close()`: the user's (an
      // answered or timed-out close request), DevTools.
      self.api.note_surface_attached(self.window_id);
      Ok(result)
    }
  }
}

#[derive(FromV8)]
struct BoundsOptions {
  x: Option<i32>,
  y: Option<i32>,
  width: Option<i32>,
  height: Option<i32>,
}

/// The outer frame of a window: position + chrome-inclusive size.
/// The frame around the page right now, recorded as the normal-state frame
/// when the window is in the normal state. Returns the frame to use for
/// normal bounds: the recorded one, else the current one.
fn note_normal_chrome(
  api: &dyn DesktopApi,
  window_id: u32,
  cache: &std::cell::Cell<Option<(i32, i32)>>,
) -> (i32, i32) {
  normal_chrome(
    api.get_window_outer_size(window_id),
    api.get_window_size(window_id),
    &api.get_window_state(window_id),
    cache,
  )
}

/// The decision behind [`note_normal_chrome`], without the backend.
fn normal_chrome(
  outer: (i32, i32),
  inner: (i32, i32),
  state: &WindowStateInfo,
  cache: &std::cell::Cell<Option<(i32, i32)>>,
) -> (i32, i32) {
  let now = ((outer.0 - inner.0).max(0), (outer.1 - inner.1).max(0));
  if !state.maximized && !state.minimized && !state.fullscreen {
    cache.set(Some(now));
    return now;
  }
  cache.get().unwrap_or(now)
}

fn outer_bounds(api: &dyn DesktopApi, window_id: u32) -> DesktopRect {
  let (x, y) = api.get_window_position(window_id);
  let (width, height) = api.get_window_outer_size(window_id);
  DesktopRect {
    x,
    y,
    width,
    height,
  }
}

/// [`ensure_on_screen`] against the backend's screens, when it can place
/// windows at all (it can't on Wayland).
fn place_on_screen(api: &dyn DesktopApi, rect: DesktopRect) -> DesktopRect {
  if !api.window_capabilities().set_position {
    return rect;
  }
  ensure_on_screen(rect, &api.screens())
}

#[derive(FromV8, Default)]
struct BrowserWindowOptions {
  title: Option<String>,
  width: Option<i32>,
  height: Option<i32>,
  x: Option<i32>,
  y: Option<i32>,
  resizable: Option<bool>,
  always_on_top: Option<bool>,
  opacity: Option<f64>,
  frameless: Option<bool>,
  no_activate: Option<bool>,
  transparent_titlebar: Option<bool>,
  transparent: Option<bool>,
  /// `false`: created hidden (no first frame on screen until `show()`).
  show: Option<bool>,
  /// A wlr-layer-shell overlay surface where the compositor has one (laufey
  /// API 50); an ordinary window elsewhere.
  overlay: Option<bool>,
  skip_taskbar: Option<bool>,
  /// `false`: the page keeps its timers' rate while the window is not on
  /// screen (Electron's `backgroundThrottling`; laufey API 51). Throttled,
  /// never frozen, by default. Creation time only.
  background_throttling: Option<bool>,
  /// How the window is hidden on macOS: `"invisible"` (the default) or
  /// `"orderOut"` (see [`macos_hidden_order_out`]). Creation time only.
  macos_hidden_mode: Option<String>,
  /// Attach the new window to an open parent window's numeric ID as an OS
  /// child / owned window ordered immediately above the parent (laufey API 70).
  parent: Option<u32>,
}

/// The most rectangles `setHitRegion()` takes.
const MAX_HIT_REGION_RECTS: usize = 256;

/// State for the auto-update system, placed into OpState at init.
pub struct AutoUpdateState {
  /// Path to the currently running dylib on disk.
  pub dylib_path: std::path::PathBuf,
  /// App version from metadata (deno.json `version` field).
  pub app_version: Option<String>,
  /// Whether we rolled back from a failed update on this launch.
  pub rolled_back: bool,
  /// deno.json `desktop.release.publicKey` (Ed25519, base64), baked into the
  /// app at compile time: the only key a `Deno.autoUpdate` manifest may be
  /// signed with. Without one, no patch is applied.
  pub public_key: Option<String>,
  /// The app's identity baked in at compile time (`desktop.app.identifier`,
  /// else the app name): a manifest's signed `app` must name it.
  pub app_id: Option<String>,
}

/// Hex-decoded length of a SHA-256 digest.
const SHA256_HEX_LEN: usize = 64;

fn dylib_magic_ok(bytes: &[u8]) -> bool {
  if bytes.len() < 4 {
    return false;
  }
  let m = &bytes[..4];
  // Mach-O (32/64 BE/LE), Mach-O fat, ELF, PE/COFF (MZ).
  matches!(
    m,
    [0xFE, 0xED, 0xFA, 0xCE]
      | [0xFE, 0xED, 0xFA, 0xCF]
      | [0xCE, 0xFA, 0xED, 0xFE]
      | [0xCF, 0xFA, 0xED, 0xFE]
      | [0xCA, 0xFE, 0xBA, 0xBE]
      | [0xCA, 0xFE, 0xBA, 0xBF]
      | [0x7F, b'E', b'L', b'F']
  ) || m.starts_with(b"MZ")
}

fn sha256_hex(bytes: &[u8]) -> String {
  use sha2::Digest;
  faster_hex::hex_string(&sha2::Sha256::digest(bytes)).to_lowercase()
}

/// The digest the patch op records for a staged library (hex SHA-256).
pub fn pending_update_digest(bytes: &[u8]) -> String {
  sha256_hex(bytes)
}

fn is_sha256_hex(s: &str) -> bool {
  s.len() == SHA256_HEX_LEN && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// The `.update` file the patch op stages next to the runtime library, which
/// the next launch swaps in.
pub fn pending_update_path(dylib_path: &std::path::Path) -> std::path::PathBuf {
  dylib_path.with_extension(format!(
    "{}.update",
    dylib_path.extension().unwrap_or_default().to_string_lossy()
  ))
}

/// Where the patch op records the SHA-256 of the library it staged for
/// `dylib_path`: the user's own state directory (`~/Library/Application
/// Support` on macOS, `$XDG_STATE_HOME` or `~/.local/state` elsewhere), not
/// the directory the library is in, under a name derived from the library's
/// path. The next launch swaps a staged `.update` in only when it matches
/// this record (denext, DENEXT.md item 433); `None` when there is no home
/// directory.
pub fn pending_update_record_path(
  dylib_path: &std::path::Path,
) -> Option<std::path::PathBuf> {
  use std::path::PathBuf;
  let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
  let home = PathBuf::from(home);
  if !home.is_absolute() {
    return None;
  }
  let base = if cfg!(target_os = "macos") {
    home.join("Library").join("Application Support")
  } else {
    std::env::var_os("XDG_STATE_HOME")
      .map(PathBuf::from)
      .filter(|p| p.is_absolute())
      .unwrap_or_else(|| home.join(".local").join("state"))
  };
  #[allow(
    clippy::disallowed_methods,
    reason = "names the record after the running library's real path"
  )]
  let canonical = std::fs::canonicalize(dylib_path)
    .unwrap_or_else(|_| dylib_path.to_path_buf());
  let key = sha256_hex(canonical.as_os_str().as_encoded_bytes());
  Some(
    base
      .join("deno-desktop")
      .join("pending-updates")
      .join(format!("{key}.sha256")),
  )
}

/// Writes `digest_hex` to `record`, its directory private to the user
/// (0700) and the file too (0600), replacing it atomically.
#[allow(
  clippy::disallowed_methods,
  reason = "privileged auto-update record in the user's state directory"
)]
pub fn write_pending_update_record(
  record: &std::path::Path,
  digest_hex: &str,
) -> std::io::Result<()> {
  let dir = record
    .parent()
    .ok_or_else(|| std::io::Error::other("the record has no directory"))?;
  let mut builder = std::fs::DirBuilder::new();
  builder.recursive(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::DirBuilderExt;
    builder.mode(0o700);
  }
  builder.create(dir)?;
  let tmp = {
    let mut tmp = record.as_os_str().to_owned();
    tmp.push(".tmp");
    std::path::PathBuf::from(tmp)
  };
  let _ = std::fs::remove_file(&tmp);
  let mut options = std::fs::OpenOptions::new();
  options.write(true).create_new(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  {
    use std::io::Write;
    let mut file = options.open(&tmp)?;
    file.write_all(digest_hex.as_bytes())?;
    file.sync_all()?;
  }
  std::fs::rename(&tmp, record)
}

/// Whether the staged `update` file is the one the patch op recorded in
/// `record` (its SHA-256). A missing or unreadable record, or one that names
/// other bytes, is no.
#[allow(
  clippy::disallowed_methods,
  reason = "reads the staged runtime library before the app starts"
)]
pub fn pending_update_matches_record(
  update: &std::path::Path,
  record: Option<&std::path::Path>,
) -> bool {
  let Some(record) = record else {
    return false;
  };
  let Ok(expected) = std::fs::read_to_string(record) else {
    return false;
  };
  let expected = expected.trim().to_ascii_lowercase();
  if !is_sha256_hex(&expected) {
    return false;
  }
  match std::fs::read(update) {
    Ok(bytes) => sha256_hex(&bytes) == expected,
    Err(_) => false,
  }
}

/// The `Deno.autoUpdate` manifest's signed payload, as far as the patch op
/// reads it:
///
/// ```json
/// {"app":"com.example.app","version":"1.1.0",
///  "expiresAt":"2026-12-01T00:00:00Z","sequence":1795000000,
///  "patches":{"1.0.0":{"name":"1.0.0-to-1.1.0.bsdiff",
///    "sha256":"<hex of the patch>","targetSha256":"<hex of the result>"}}}
/// ```
///
/// The field names are `Deno.desktop.updater`'s. `app` must be the app's
/// baked identity; `expiresAt` (RFC 3339) is refused from that time on;
/// `sequence` (an integer up to 2^53 - 1 that only grows) is refused when
/// lower than the highest this install accepted, which it records; `version`
/// must be a higher semver than the running one; the patch's `sha256` and
/// the patched library's `targetSha256` must both match.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignedPatchManifest {
  version: String,
  #[serde(default)]
  app: Option<String>,
  #[serde(default)]
  expires_at: Option<String>,
  #[serde(default)]
  sequence: Option<u64>,
  #[serde(default)]
  patches: std::collections::HashMap<String, serde_json::Value>,
}

/// Where the patch op keeps the highest manifest `sequence` it accepted, next
/// to the staged update's record.
fn auto_update_sequence_path(record: &std::path::Path) -> std::path::PathBuf {
  record.with_extension("sequence")
}

/// The recorded `sequence` floor: `None` when nothing was recorded yet; an
/// unreadable or malformed record is an error (never "no floor").
#[allow(
  clippy::disallowed_methods,
  reason = "privileged auto-update state in the user's state directory"
)]
fn read_auto_update_sequence(
  path: &std::path::Path,
) -> Result<Option<u64>, String> {
  match std::fs::read_to_string(path) {
    Ok(text) => text
      .trim()
      .parse::<u64>()
      .map(Some)
      .map_err(|_| format!("{} is not a sequence number", path.display())),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(e) => Err(format!("can't read {}: {e}", path.display())),
  }
}

/// A hex SHA-256 field of a patch entry, lowercased.
fn patch_entry_sha256(
  entry: Option<&serde_json::Value>,
  key: &str,
) -> Option<String> {
  entry
    .and_then(|entry| entry.get(key))
    .and_then(|v| v.as_str())
    .map(|s| s.trim().to_ascii_lowercase())
    .filter(|s| is_sha256_hex(s))
}

/// The signed manifest's freshness and binding: the app it names, its
/// expiry, its sequence against `floor`, and a version above `current`.
fn check_patch_manifest(
  manifest: &SignedPatchManifest,
  app_id: Option<&str>,
  current: &str,
  now_unix: i64,
  floor: Option<u64>,
) -> Result<(), String> {
  use deno_desktop_update::manifest::MAX_SEQUENCE;
  use deno_desktop_update::manifest::parse_rfc3339;
  use deno_desktop_update::manifest::parse_version;
  let Some(app_id) = app_id else {
    return Err("the app has no identity to bind its updates to".into());
  };
  if manifest.app.as_deref() != Some(app_id) {
    return Err(format!(
      "the signed manifest is not for this app (its `app` must be {app_id:?})"
    ));
  }
  let Some(expires) = manifest.expires_at.as_deref() else {
    return Err(
      "the signed manifest has no expiresAt (an RFC 3339 time after which \
       it is refused)"
        .into(),
    );
  };
  let Some(expires_unix) = parse_rfc3339(expires) else {
    return Err(format!(
      "expiresAt {expires:?} is not an RFC 3339 timestamp"
    ));
  };
  if now_unix >= expires_unix {
    return Err(format!(
      "the signed manifest expired at {expires} (or this computer's clock is \
       wrong)"
    ));
  }
  let Some(sequence) = manifest.sequence else {
    return Err(
      "the signed manifest has no sequence (a release counter that only \
       grows)"
        .into(),
    );
  };
  if sequence > MAX_SEQUENCE {
    return Err(format!("sequence must be 0..={MAX_SEQUENCE}"));
  }
  if floor.is_some_and(|floor| sequence < floor) {
    let floor = floor.unwrap_or_default();
    return Err(format!(
      "the signed manifest's sequence {sequence} is lower than {floor}, which \
       this install already accepted"
    ));
  }
  let offered = parse_version(&manifest.version, "the manifest's version")
    .map_err(|e| e.message)?;
  let running =
    parse_version(current, "the app's version").map_err(|e| e.message)?;
  if offered <= running {
    return Err(format!(
      "the signed manifest offers {} which is not newer than the running {current}",
      manifest.version
    ));
  }
  Ok(())
}

/// The patch op's checks and work, apart from the op so tests can give it a
/// state and a record location. Returns the staged `.update` path.
///
/// The op writes native code the next launch runs, so it needs the full
/// `--allow-ffi` and write access to the runtime library (denext, DENEXT.md
/// item 433). The SHA-256 it checks comes from the manifest's signed payload,
/// verified here against the key baked into the app, never from the caller.
#[allow(
  clippy::disallowed_methods,
  reason = "privileged auto-update op writes the live dylib outside any user's sandbox by design"
)]
fn apply_desktop_patch(
  permissions: Option<&deno_permissions::PermissionsContainer>,
  update_state: Option<&AutoUpdateState>,
  patch_bytes: &[u8],
  signed_manifest: &str,
  signature_b64: &str,
  record: impl FnOnce(&std::path::Path) -> Option<std::path::PathBuf>,
  now_unix: i64,
) -> Result<std::path::PathBuf, deno_error::JsErrorBox> {
  let permissions = permissions.ok_or_else(|| {
    deno_error::JsErrorBox::new("NotCapable", "Requires ffi access")
  })?;
  permissions
    .check_ffi_all()
    .map_err(deno_error::JsErrorBox::from_err)?;
  let update_state = update_state.ok_or_else(|| {
    deno_error::JsErrorBox::generic("Auto-update state not initialized")
  })?;
  let dylib_path = &update_state.dylib_path;
  let update_path = pending_update_path(dylib_path);
  for path in [dylib_path.as_path(), update_path.as_path()] {
    permissions
      .check_write(Cow::Borrowed(path), "Deno.autoUpdate")
      .map_err(deno_error::JsErrorBox::from_err)?;
  }

  // Patching a file inside a macOS `.app` breaks the bundle's code signature
  // (and its notarization): the next launch fails Gatekeeper, or the patched
  // code runs under a broken seal. Full-app updates (`Deno.desktop.updater`)
  // replace the whole signed bundle instead, so the in-place patch is refused
  // there. Elsewhere (no OS code signature on Linux; Windows checks a
  // signature only at install time) the legacy patch path is kept.
  if cfg!(target_os = "macos")
    && dylib_path
      .ancestors()
      .any(|p| p.extension().is_some_and(|e| e == "app"))
  {
    return Err(deno_error::JsErrorBox::generic(
      "Deno.autoUpdate cannot patch the runtime inside a macOS .app bundle: \
       it would break the bundle's code signature. Use Deno.desktop.updater \
       (full signed-bundle updates) instead",
    ));
  }

  // The manifest must be signed by the key baked into the app: a key the
  // caller passes proves nothing.
  let Some(public_key) = update_state.public_key.as_deref() else {
    return Err(deno_error::JsErrorBox::generic(
      "Deno.autoUpdate: no desktop.release.publicKey was baked into this \
       app, so no patch can be verified; refusing to apply it",
    ));
  };
  if !verify_ed25519_b64(public_key, signature_b64, signed_manifest.as_bytes())
  {
    return Err(deno_error::JsErrorBox::generic(
      "Deno.autoUpdate: manifest signature verification failed",
    ));
  }
  let manifest: SignedPatchManifest = serde_json::from_str(signed_manifest)
    .map_err(|e| {
      deno_error::JsErrorBox::generic(format!(
        "Auto-update: the signed manifest is not valid: {e}"
      ))
    })?;
  let Some(current) = update_state.app_version.as_deref() else {
    return Err(deno_error::JsErrorBox::generic(
      "Auto-update: the app has no version to patch from",
    ));
  };
  let record_path = record(dylib_path).ok_or_else(|| {
    deno_error::JsErrorBox::generic(
      "Auto-update: no private directory to record the staged update in",
    )
  })?;
  let sequence_path = auto_update_sequence_path(&record_path);
  let floor = read_auto_update_sequence(&sequence_path).map_err(|e| {
    deno_error::JsErrorBox::generic(format!("Auto-update: {e}"))
  })?;
  check_patch_manifest(
    &manifest,
    update_state.app_id.as_deref(),
    current,
    now_unix,
    floor,
  )
  .map_err(|e| deno_error::JsErrorBox::generic(format!("Auto-update: {e}")))?;
  let entry = manifest.patches.get(current);
  let (Some(expected_sha256), Some(expected_target_sha256)) = (
    patch_entry_sha256(entry, "sha256"),
    patch_entry_sha256(entry, "targetSha256"),
  ) else {
    return Err(deno_error::JsErrorBox::generic(
      "Auto-update: the signed manifest has no sha256 and targetSha256 for \
       a patch from this version",
    ));
  };

  // Verify the patch bytes against the SHA-256 the signed manifest declares
  // before we trust them with `bspatch`.
  let actual_sha256 = sha256_hex(patch_bytes);
  if actual_sha256 != expected_sha256 {
    return Err(deno_error::JsErrorBox::generic(format!(
      "Auto-update: patch SHA-256 mismatch (expected {expected_sha256}, got {actual_sha256})"
    )));
  }

  let original = std::fs::read(dylib_path).map_err(|e| {
    deno_error::JsErrorBox::generic(format!(
      "Failed to read dylib at {}: {}",
      dylib_path.display(),
      e
    ))
  })?;

  let patcher = qbsdiff::Bspatch::new(patch_bytes).map_err(|e| {
    deno_error::JsErrorBox::generic(format!("Invalid patch: {}", e))
  })?;
  let target_size = patcher.hint_target_size() as usize;
  let mut patched = Vec::with_capacity(target_size);
  patcher
    .apply(&original, std::io::Cursor::new(&mut patched))
    .map_err(|e| {
      deno_error::JsErrorBox::generic(format!("bspatch failed: {}", e))
    })?;

  // Sanity-check the patched bytes look like a real native binary. This
  // doesn't make the file safe to load (the signed hash check above does
  // that), but it catches a malformed or empty payload before we stage the
  // swap.
  if !dylib_magic_ok(&patched) {
    return Err(deno_error::JsErrorBox::generic(
      "Auto-update: patched dylib does not look like a native binary",
    ));
  }
  // The result is the library the publisher signed for, not whatever this
  // patch makes of the library on disk.
  let patched_sha256 = sha256_hex(&patched);
  if patched_sha256 != expected_target_sha256 {
    return Err(deno_error::JsErrorBox::generic(format!(
      "Auto-update: the patched library's SHA-256 is not the signed \
       targetSha256 (expected {expected_target_sha256}, got {patched_sha256})"
    )));
  }

  // The manifest is accepted: its sequence is the new floor.
  if let Some(sequence) = manifest.sequence {
    write_pending_update_record(&sequence_path, &sequence.to_string())
      .map_err(|e| {
        deno_error::JsErrorBox::generic(format!(
          "Failed to record the update's sequence at {}: {}",
          sequence_path.display(),
          e
        ))
      })?;
  }

  // The record first: the next launch swaps in only a staged file that
  // matches it.
  write_pending_update_record(&record_path, &patched_sha256).map_err(|e| {
    deno_error::JsErrorBox::generic(format!(
      "Failed to record the staged update at {}: {}",
      record_path.display(),
      e
    ))
  })?;
  std::fs::write(&update_path, &patched).map_err(|e| {
    let _ = std::fs::remove_file(&record_path);
    deno_error::JsErrorBox::generic(format!(
      "Failed to write update to {}: {}",
      update_path.display(),
      e
    ))
  })?;

  log::info!(
    "Update written to {}. Will be applied on next launch.",
    update_path.display()
  );

  Ok(update_path)
}

#[op2(fast)]
pub fn op_desktop_apply_patch(
  state: &mut OpState,
  #[buffer] patch_bytes: &[u8],
  #[string] signed_manifest: &str,
  #[string] signature_b64: &str,
) -> Result<(), deno_error::JsErrorBox> {
  #[allow(clippy::disallowed_methods, reason = "the manifest's expiry")]
  let now_unix = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| d.as_secs() as i64)
    .unwrap_or(0);
  apply_desktop_patch(
    state.try_borrow::<deno_permissions::PermissionsContainer>(),
    state.try_borrow::<AutoUpdateState>(),
    patch_bytes,
    signed_manifest,
    signature_b64,
    pending_update_record_path,
    now_unix,
  )
  .map(|_| ())
}

/// Checks a `desktop.release.publicKey` (an Ed25519 public key, base64 of
/// its 32 bytes) and returns it trimmed: what `deno compile --desktop` bakes
/// in for [`AutoUpdateState::public_key`].
pub fn parse_auto_update_public_key(key: &str) -> Result<String, String> {
  use base64::Engine;
  let key = key.trim();
  let bytes = base64::engine::general_purpose::STANDARD
    .decode(key)
    .map_err(|e| format!("not base64: {e}"))?;
  let bytes: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
    format!("an Ed25519 public key is 32 bytes, not {}", bytes.len())
  })?;
  ed25519_dalek::VerifyingKey::from_bytes(&bytes)
    .map_err(|e| format!("not an Ed25519 public key: {e}"))?;
  Ok(key.to_string())
}

/// Verify an Ed25519 signature over `message` using the base64-encoded
/// 32-byte public key and base64-encoded 64-byte signature. Inner pure
/// function so it's directly callable from unit tests (the `#[op2]`
/// wrapper replaces the surface name with an `OpDecl`).
fn verify_ed25519_b64(
  public_key_b64: &str,
  signature_b64: &str,
  message: &[u8],
) -> bool {
  use base64::Engine;
  let engine = base64::engine::general_purpose::STANDARD;
  let Ok(pk_bytes) = engine.decode(public_key_b64.trim()) else {
    return false;
  };
  let Ok(sig_bytes) = engine.decode(signature_b64.trim()) else {
    return false;
  };
  let Ok(pk_arr): Result<[u8; 32], _> = pk_bytes.as_slice().try_into() else {
    return false;
  };
  let Ok(sig_arr): Result<[u8; 64], _> = sig_bytes.as_slice().try_into() else {
    return false;
  };
  let Ok(verifying_key) = ed25519_dalek::VerifyingKey::from_bytes(&pk_arr)
  else {
    return false;
  };
  let signature = ed25519_dalek::Signature::from_bytes(&sig_arr);
  use ed25519_dalek::Verifier;
  verifying_key.verify(message, &signature).is_ok()
}

/// Verify an Ed25519 signature over `message` using the base64-encoded
/// 32-byte public key and base64-encoded 64-byte signature. Used by the JS
/// auto-update path to validate `latest.json` before fetching any patch.
#[op2(fast)]
pub fn op_desktop_verify_ed25519(
  #[string] public_key_b64: &str,
  #[string] signature_b64: &str,
  #[buffer] message: &[u8],
) -> bool {
  verify_ed25519_b64(public_key_b64, signature_b64, message)
}

#[op2]
#[serde]
async fn op_desktop_recv_event(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<DesktopEvent> {
  let rx = {
    let s = state.borrow();
    s.try_borrow::<DesktopEventReceiver>().map(|r| r.0.clone())
  };
  // Outside a desktop app there is no event source: answer null (the end of
  // the stream, which DESKTOP_JS's loop stops on) instead of a promise that
  // never settles. The op sits on `core.ops` (NOT_IMPORTED_OPS), and a
  // pending, ref'd op would keep a plain `deno run` alive forever.
  let rx = rx?;
  rx.recv().await
}

#[allow(
  clippy::disallowed_methods,
  reason = "privileged auto-update sentinel write next to the dylib, outside any user sandbox"
)]
#[op2(fast)]
pub fn op_desktop_confirm_update(state: &mut OpState) {
  if let Some(s) = state.try_borrow::<AutoUpdateState>() {
    let ext = s
      .dylib_path
      .extension()
      .unwrap_or_default()
      .to_string_lossy();
    // The sentinel only has meaning while a freshly-applied update's
    // `.backup` exists (backup-without-sentinel on next boot → rollback).
    // Writing it unconditionally put a stray file inside the app bundle's
    // `Contents/MacOS/` on every first launch, which invalidates the
    // bundle's code signature and even blocks re-signing (#36418).
    let backup = s.dylib_path.with_extension(format!("{}.backup", ext));
    if backup.exists() {
      let sentinel = s.dylib_path.with_extension(format!("{}.update-ok", ext));
      let _ = std::fs::write(&sentinel, b"ok");
    }
  }
}

#[op2]
fn op_desktop_resolve_bind_call(
  state: &mut OpState,
  #[smi] call_id: u32,
  #[serde] result: DesktopValue,
) -> Result<(), deno_error::JsErrorBox> {
  // Checked before the call is taken: on a TypeError DESKTOP_JS rejects
  // the call with it instead.
  reject_nul_in_value(&result)?;
  if let Some(responses) = state.try_borrow::<PendingBindResponses>()
    && let Some(tx) = responses.take(call_id)
  {
    let _ = tx.send(Ok(result));
  }
  Ok(())
}

#[op2(fast)]
fn op_desktop_reject_bind_call(
  state: &mut OpState,
  #[smi] call_id: u32,
  #[string] error: String,
) {
  if let Some(responses) = state.try_borrow::<PendingBindResponses>()
    && let Some(tx) = responses.take(call_id)
  {
    // The rejection must reach the page whatever the message holds.
    let _ = tx.send(Err(replace_nul(error)));
  }
}

/// The launch snapshot behind `Deno.desktop.launchUrls` / `launchFiles`.
/// JS calls it once and caches the result; empty outside a desktop app.
#[op2]
#[serde]
fn op_desktop_take_launch_targets(
  state: &mut OpState,
) -> LaunchTargetsSnapshot {
  state
    .try_borrow::<DesktopLaunchInbox>()
    .map(|inbox| inbox.take_launch_targets())
    .unwrap_or_default()
}

/// `Deno.desktop.browserLinks`: whether the runtime delivers http / https
/// links to this app (a browser app, `desktop.app.browser`). `false` outside
/// a desktop app's main scope, where no launch delivery runs.
#[op2(fast)]
fn op_desktop_browser_links(state: &mut OpState) -> bool {
  state
    .try_borrow::<DesktopLaunchInbox>()
    .is_some_and(|inbox| inbox.browser_links())
}

/// Subscribe to one kind of launch event (`"openurl"`, `"openfile"`,
/// `"secondinstance"`), returning the events buffered for it; see
/// [`DesktopLaunchInbox`].
#[op2]
#[serde]
fn op_desktop_subscribe_launch_events(
  state: &mut OpState,
  #[string] event_type: &str,
) -> Vec<DesktopEvent> {
  state
    .try_borrow::<DesktopLaunchInbox>()
    .map(|inbox| inbox.subscribe(event_type))
    .unwrap_or_default()
}

fn scheme_handlers(
  state: &std::rc::Rc<std::cell::RefCell<OpState>>,
  scheme: &str,
) -> Result<(Arc<dyn DesktopSchemeHandlers>, String), deno_error::JsErrorBox> {
  let handlers = state
    .borrow()
    .try_borrow::<Arc<dyn DesktopSchemeHandlers>>()
    .cloned()
    .ok_or_else(|| {
      deno_error::JsErrorBox::generic(
        "deep-link scheme registration is not available in this runtime",
      )
    })?;
  let scheme = handlers
    .check_scheme(scheme)
    .map_err(deno_error::JsErrorBox::type_error)?;
  Ok((handlers, scheme))
}

/// Wait for a blocking scheme-handler call, bounded by
/// [`SCHEME_HANDLER_TIMEOUT`].
async fn await_scheme_call<T>(
  call: deno_core::unsync::JoinHandle<T>,
) -> Result<T, deno_error::JsErrorBox> {
  match tokio::time::timeout(SCHEME_HANDLER_TIMEOUT, call).await {
    Ok(Ok(value)) => Ok(value),
    Ok(Err(_join)) => Err(deno_error::JsErrorBox::generic(
      "the deep-link scheme lookup failed",
    )),
    Err(_elapsed) => Err(deno_error::JsErrorBox::generic(format!(
      "the deep-link scheme lookup did not complete within {}s",
      SCHEME_HANDLER_TIMEOUT.as_secs()
    ))),
  }
}

/// `Deno.desktop.getSchemeOwner(scheme)`: who handles one of the app's
/// declared deep-link schemes.
#[op2]
#[serde]
async fn op_desktop_get_scheme_owner(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] scheme: String,
) -> Result<SchemeOwnerInfo, deno_error::JsErrorBox> {
  let (handlers, scheme) = scheme_handlers(&state, &scheme)?;
  await_scheme_call(deno_core::unsync::spawn_blocking(move || {
    handlers.scheme_owner(&scheme)
  }))
  .await
}

/// `Deno.desktop.registerScheme(scheme, { force })`.
#[op2]
#[serde]
async fn op_desktop_register_scheme(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] scheme: String,
  force: bool,
) -> Result<SchemeRegisterInfo, deno_error::JsErrorBox> {
  // Taking a scheme from the app that owns it needs `--allow-sys`; claiming
  // one nobody owns (what the runtime does at startup anyway) does not.
  if force {
    check_desktop_integration(&state.borrow())?;
  }
  let (handlers, scheme) = scheme_handlers(&state, &scheme)?;
  await_scheme_call(deno_core::unsync::spawn_blocking(move || {
    handlers.register_scheme(&scheme, force)
  }))
  .await
}

fn desktop_passkeys(
  state: &std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<Arc<dyn DesktopPasskeys>> {
  state
    .borrow()
    .try_borrow::<Arc<dyn DesktopPasskeys>>()
    .cloned()
}

/// `Deno.desktop.passkeys.capabilities()`.
#[op2]
#[serde]
async fn op_desktop_passkey_capabilities(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<PasskeyCapabilitiesInfo, deno_error::JsErrorBox> {
  let Some(passkeys) = desktop_passkeys(&state) else {
    return Ok(PasskeyCapabilitiesInfo::default());
  };
  deno_core::unsync::spawn_blocking(move || passkeys.capabilities())
    .await
    .map_err(|_| {
      deno_error::JsErrorBox::generic("the passkey capability query failed")
    })
}

/// `Deno.desktop.passkeys.create()` / `.get()`: the JSON envelope, never an
/// exception (the JS side validates the argument types).
#[op2]
#[string]
async fn op_desktop_passkey_request(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  create: bool,
  #[smi] window_id: u32,
  #[string] options_json: String,
) -> String {
  match desktop_passkeys(&state) {
    Some(passkeys) => passkeys.request(create, window_id, options_json).await,
    None => PASSKEY_NOT_SUPPORTED_ENVELOPE.to_string(),
  }
}

fn desktop_auth_session(
  state: &std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<Arc<dyn DesktopAuthSession>> {
  state
    .borrow()
    .try_borrow::<Arc<dyn DesktopAuthSession>>()
    .cloned()
}

/// `Deno.desktop.authSession.capabilities()`.
#[op2]
#[serde]
fn op_desktop_auth_session_capabilities(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> AuthSessionCapabilitiesInfo {
  desktop_auth_session(&state)
    .map(|a| a.capabilities())
    .unwrap_or_default()
}

/// `Deno.desktop.authSession.start()`: the outcome, never an exception (the
/// JS side validates the argument types and turns an error outcome into a
/// rejection).
#[op2]
#[serde]
async fn op_desktop_auth_session_start(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] window_id: u32,
  #[string] url: String,
  #[string] callback: String,
  ephemeral: bool,
) -> AuthSessionOutcome {
  match desktop_auth_session(&state) {
    Some(auth) => auth.start(window_id, url, callback, ephemeral).await,
    None => AuthSessionOutcome::error(
      "not_supported",
      AUTH_SESSION_NOT_SUPPORTED_MESSAGE,
    ),
  }
}

/// `Deno.desktop.authSession.cancel()`: true when a running session was
/// ended (its `start()` rejects with code `cancelled`), false when none was
/// running or the runtime has no OS auth sessions.
#[op2(fast)]
fn op_desktop_auth_session_cancel(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> bool {
  auth_session_cancel(&state)
}

fn auth_session_cancel(
  state: &std::rc::Rc<std::cell::RefCell<OpState>>,
) -> bool {
  desktop_auth_session(state).is_some_and(|a| a.cancel())
}

/// `Deno.desktop.runOnMainThread(fn, context)`: calls the native function on
/// the UI thread and resolves with its return value (a decimal string the JS
/// side turns into a bigint). Full trust: it needs `--allow-ffi`, like
/// calling the pointer through `Deno.UnsafeFnPointer`.
#[op2(stack_trace)]
#[string]
fn op_desktop_run_on_main_thread(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  function: *mut std::ffi::c_void,
  context: *mut std::ffi::c_void,
) -> Result<
  impl std::future::Future<Output = Result<String, deno_error::JsErrorBox>> + use<>,
  deno_error::JsErrorBox,
> {
  let main_thread = {
    let mut state = state.borrow_mut();
    state
      .borrow_mut::<deno_permissions::PermissionsContainer>()
      .check_ffi_partial_no_path()
      .map_err(deno_error::JsErrorBox::from_err)?;
    state.try_borrow::<Arc<dyn DesktopMainThread>>().cloned()
  };
  if function.is_null() {
    return Err(deno_error::JsErrorBox::type_error(
      "the function pointer is null",
    ));
  }
  let Some(main_thread) = main_thread else {
    return Err(deno_error::JsErrorBox::not_supported());
  };
  // SAFETY: the caller holds --allow-ffi (checked above), which vouches for
  // the pointer as for Deno.UnsafeFnPointer#call.
  let pending =
    unsafe { main_thread.call(function as usize, context as usize) };
  Ok(async move {
    pending
      .await
      .map(|value| value.to_string())
      .map_err(deno_error::JsErrorBox::generic)
  })
}

/// `Deno.desktop.screens()`.
#[op2]
#[serde]
fn op_desktop_screens(state: &mut OpState) -> Vec<ScreenInfo> {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.screens())
    .unwrap_or_default()
}

/// `Deno.desktop.windowOrder()`: the ids of the app's on-screen windows,
/// front to back; `null` where the OS doesn't tell (and outside a desktop
/// app).
#[op2]
#[serde]
fn op_desktop_window_order(state: &mut OpState) -> Option<Vec<u32>> {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .and_then(|api| api.window_order())
}

/// `Deno.desktop.pointer()`: the pointer's place on the screen, the buttons
/// held and the app's window under it; `null` where the OS doesn't tell.
#[op2]
#[serde]
fn op_desktop_pointer(state: &mut OpState) -> Option<PointerInfo> {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .and_then(|api| api.pointer())
}

/// `Deno.desktop.windowCapabilities()`.
#[op2]
#[serde]
fn op_desktop_window_capabilities(
  state: &mut OpState,
) -> WindowCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.window_capabilities())
    .unwrap_or_default()
}

/// `Deno.desktop.isActive()` (laufey API 74): whether this application is
/// currently active / foreground (works even with zero windows open).
#[op2(fast)]
fn op_desktop_is_app_active(state: &mut OpState) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.is_app_active())
}

/// `Deno.desktop.getAccessibilitySettings()` (laufey API 74): reads OS-level
/// accessibility settings (`reduceMotion`, `highContrast`, `invertedColors`,
/// `reduceTransparency`, `screenReader`).
#[op2]
#[serde]
fn op_desktop_get_accessibility_settings(
  state: &mut OpState,
) -> AccessibilitySettingsInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.get_accessibility_settings())
    .unwrap_or_default()
}

/// `BrowserWindow.nativeTree.commit(batch)` (laufey API 61): one "NTB1"
/// batch for the window's native tree. Throws `NotSupported` where the
/// backend has none (and outside a desktop app), a `TypeError` for a
/// malformed batch (the tree stays at the last good state) and
/// `BadResource` for a closed window.
#[op2(fast)]
fn op_desktop_native_tree_commit(
  state: &mut OpState,
  #[smi] window_id: u32,
  #[buffer] batch: &[u8],
) -> Result<(), JsErrorBox> {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return Err(native_tree_commit_error(NativeTreeCommitError::Unsupported));
  };
  api
    .native_tree_commit(window_id, batch)
    .map_err(native_tree_commit_error)
}

fn create_webview_outcome(
  api: &dyn DesktopApi,
  window_id: u32,
  options: WebViewOptionsInfo,
) -> WebViewOutcome {
  if let Err((code, message)) = validate_webview_options(&options) {
    return WebViewOutcome::error(code, message);
  }
  if api.is_closed(window_id) {
    return WebViewOutcome::error(WEBVIEW_CLOSED, "the window is closed");
  }
  if popup_windows_refused(&options, || api.webview_capabilities()) {
    return WebViewOutcome::error(
      WEBVIEW_UNSUPPORTED,
      WEBVIEW_POPUP_WINDOWS_UNSUPPORTED,
    );
  }
  let partition = options
    .partition
    .clone()
    .unwrap_or_else(|| "webview:default".to_string());
  match api.create_webview(window_id, options) {
    Ok(id) => {
      deno_desktop_api::register_webview_partition(id, &partition);
      WebViewOutcome {
        id: Some(id),
        ..WebViewOutcome::ok()
      }
    }
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `BrowserWindow.getApplicationMenu()`, `Deno.desktop.getApplicationMenu()`
/// and `Deno.dock.getMenu()` (laufey API 59): the native menu as a JSON
/// array of items, or null. `kind` 0 is the application menu of `window_id`
/// (0: the macOS menu bar as it is now), 1 the Dock menu.
#[op2]
#[string]
fn op_desktop_menu_snapshot(
  state: &mut OpState,
  #[smi] kind: u32,
  #[smi] window_id: u32,
) -> Option<String> {
  let kind = match kind {
    0 => MenuSnapshotKind::Application,
    1 => MenuSnapshotKind::Dock,
    _ => return None,
  };
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .and_then(|api| api.menu_snapshot(kind, window_id))
}

/// `Deno.Tray.capabilities()` (laufey API 50).
#[op2]
#[serde]
fn op_desktop_tray_capabilities(state: &mut OpState) -> TrayCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.tray_capabilities())
    .unwrap_or_default()
}

/// laufey's level code for `setAlwaysOnTop(flag, level)`'s Electron level
/// name, or -1 for an unknown one.
#[op2]
#[smi]
fn op_desktop_window_level_code(#[string] level: Option<String>) -> i32 {
  window_level_code(level.as_deref()).unwrap_or(-1)
}

/// The most text `Deno.desktop.speech.speak()` takes (laufey's limit).
const MAX_SPEECH_TEXT_BYTES: usize = 32 * 1024;

/// `Deno.desktop.speech.speak()` (laufey API 50): resolves with the outcome
/// when the utterance ends.
#[op2]
#[serde]
async fn op_desktop_speak(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[serde] request: SpeechRequestInfo,
) -> Result<SpeechOutcomeInfo, JsErrorBox> {
  if request.text.is_empty() || request.text.len() > MAX_SPEECH_TEXT_BYTES {
    return Err(JsErrorBox::type_error(format!(
      "speak(): the text must be 1 to {MAX_SPEECH_TEXT_BYTES} bytes"
    )));
  }
  let strings = [&Some(request.text.clone()), &request.voice, &request.lang];
  if strings
    .iter()
    .any(|s| s.as_deref().is_some_and(|s| s.contains('\0')))
  {
    return Err(JsErrorBox::type_error(
      "speak(): a string contains a NUL character",
    ));
  }
  let Some(api) = desktop_api(&state) else {
    return Ok(SpeechOutcomeInfo {
      outcome: "unsupported",
      message: None,
    });
  };
  Ok(api.speak(request).await)
}

#[op2(fast)]
fn op_desktop_stop_speaking(state: &mut OpState) {
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.stop_speaking();
  }
}

/// The installed voices, laufey's JSON (parsed by DESKTOP_JS).
#[op2]
#[string]
async fn op_desktop_speech_voices(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> String {
  match desktop_api(&state) {
    Some(api) => api.speech_voices().await,
    None => "[]".to_string(),
  }
}

/// `Deno.desktop.speechRecognition.start(...)` (laufey API 71).
#[op2]
#[serde]
fn op_desktop_speech_recognition_start(
  state: &mut OpState,
  #[string] lang: Option<String>,
  on_device_only: bool,
  interim_results: bool,
) -> WebViewOutcome {
  if let Some(ref s) = lang
    && s.contains('\0')
  {
    return WebViewOutcome::error(
      WEBVIEW_INVALID,
      "locale must not contain a NUL character",
    );
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return WebViewOutcome::code("unsupported");
  };
  match api.speech_recognition_start(lang, on_device_only, interim_results) {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => WebViewOutcome::code(code),
  }
}

/// `Deno.desktop.speechRecognition.stop()` (laufey API 71).
#[op2(fast)]
fn op_desktop_speech_recognition_stop(state: &mut OpState) {
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.speech_recognition_stop();
  }
}

/// `Deno.desktop.speechRecognition.locales()` (laufey API 71).
#[op2]
#[string]
async fn op_desktop_speech_recognition_locales(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> String {
  match desktop_api(&state) {
    Some(api) => api.speech_recognition_locales().await,
    None => "[]".to_string(),
  }
}

/// `Deno.desktop.quit()`, once no listener canceled it.
#[op2(fast)]
fn op_desktop_quit(state: &mut OpState) {
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.quit();
  }
}

/// Answers the OS's quit request in progress: `false` when
/// `Deno.desktop.quit()` refused a plain quit, or from `cancelQuit()` for a
/// held session end (a request the OS may not honour).
#[op2(fast)]
fn op_desktop_answer_quit_request(state: &mut OpState, allow: bool) {
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.answer_quit_request(allow);
  }
}

/// Whether the OS's quit request is still waiting: false once it was answered
/// or its deadline passed.
#[op2(fast)]
fn op_desktop_quit_request_pending(state: &mut OpState) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.quit_request_pending())
}

/// Start or stop reporting top-level navigations ("willnavigate", laufey
/// API 56); `false` when the backend can't.
#[op2(fast)]
fn op_desktop_set_will_navigate(state: &mut OpState, enabled: bool) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.set_will_navigate(enabled))
}

/// Answer a reported navigation (0 default, 1 allow, 2 refuse); `false` when
/// it is not waiting.
#[op2(fast)]
fn op_desktop_answer_will_navigate(
  state: &mut OpState,
  #[number] request_id: u64,
  #[smi] decision: u32,
) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.answer_will_navigate(request_id, decision))
}

/// `Deno.desktop.setApplicationMenu(menu | null)`: the app's own menu
/// (laufey API 56). `false` where the OS has no app menu bar.
#[op2]
fn op_desktop_set_app_menu(
  state: &mut OpState,
  #[serde] menu: Option<Vec<MenuItem>>,
) -> Result<bool, JsErrorBox> {
  reject_nul_in_menu(menu.as_deref().unwrap_or_default())?;
  Ok(
    state
      .try_borrow::<Arc<dyn DesktopApi>>()
      .is_some_and(|api| api.set_app_menu(menu)),
  )
}

/// `Deno.desktop.quitOnLastWindowClosed = …`.
#[op2(fast)]
fn op_desktop_set_quit_on_last_window_closed(state: &mut OpState, quit: bool) {
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.set_quit_on_last_window_closed(quit);
  }
}

/// DESKTOP_JS's answer to a `closeRequested` event: whether a `close`
/// listener called `preventDefault()`.
#[op2(fast)]
fn op_desktop_close_reply(
  state: &mut OpState,
  #[smi] window_id: u32,
  prevented: bool,
) {
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.close_reply(window_id, prevented);
  }
}

/// DESKTOP_JS hands over the webidl brand and `setEventTargetData` once, at
/// startup, before any app code runs. The op sits on `core.ops`
/// (NOT_IMPORTED_OPS), so later calls are refused: app code can't swap in
/// its own function for every window, tray and notification made after.
#[op2(fast)]
pub fn op_desktop_init(
  state: &mut OpState,
  scope: &mut v8::PinScope<'_, '_>,
  webidl_brand: v8::Local<v8::Value>,
  set_event_target_data: v8::Local<v8::Value>,
) -> Result<(), JsErrorBox> {
  if state.has::<EventTargetSetup>() {
    return Err(JsErrorBox::generic("the desktop runtime is already set up"));
  }
  let Ok(set_event_target_data) =
    v8::Local::<v8::Function>::try_from(set_event_target_data)
  else {
    return Err(JsErrorBox::type_error(
      "setEventTargetData is not a function",
    ));
  };
  state.put(EventTargetSetup {
    brand: v8::Global::new(scope, webidl_brand),
    set_event_target_data: v8::Global::new(scope, set_event_target_data),
  });
  Ok(())
}

#[op2(fast)]
fn op_desktop_alert(
  state: &mut OpState,
  #[string] title: &str,
  #[string] message: &str,
) -> Result<(), deno_error::JsErrorBox> {
  reject_nul("alert() title", title)?;
  reject_nul("alert() message", message)?;
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    let _dialog = SyncDialog::begin(api.as_ref());
    api
      .alert(title, message)
      .map_err(|_| dialog_unsupported_error("alert()"))?;
  }
  Ok(())
}

/// True while an error dialog is on screen. Single-flight at the native
/// boundary: this op sits on `core.ops` and survives `removeImportedOps()`,
/// so it is reachable by any code in the runtime, not only the error handler
/// that respects its own `_exiting` flag. Without a guard here, a loop
/// calling it directly would park an unbounded number of pool threads, each
/// in a modal dialog nobody may ever dismiss.
static ERROR_DIALOG_SHOWING: std::sync::atomic::AtomicBool =
  std::sync::atomic::AtomicBool::new(false);

/// Clears [`ERROR_DIALOG_SHOWING`] on every exit path, including a panic
/// inside `DesktopApi::alert` — a plain `store` after the call would leave
/// the flag stuck at `true` for the rest of the process, suppressing every
/// later error dialog.
struct ErrorDialogGuard;

impl Drop for ErrorDialogGuard {
  fn drop(&mut self) {
    ERROR_DIALOG_SHOWING.store(false, std::sync::atomic::Ordering::SeqCst);
  }
}

/// How long to wait for the error dialog before exiting anyway.
///
/// The wait is what holds the process open long enough for the dialog to be
/// read, but it must not be unbounded: when the dialog can't be seen or
/// clicked (hidden window, no display, a CI runner) nothing would ever
/// resolve it, and an unhandled rejection would leave the process up for
/// good. The message reaches stderr before the dialog is ever requested, so
/// timing out loses nothing except the click.
const ERROR_DIALOG_TIMEOUT: std::time::Duration =
  std::time::Duration::from_secs(60);

/// Non-blocking variant of `op_desktop_alert` for runtime error reporting.
///
/// `DesktopApi::alert` blocks its calling thread until the dialog is
/// dismissed. Calling it straight from the `error`/`unhandledrejection`
/// handlers parked the JS thread, freezing the whole runtime — timers,
/// servers, signal handlers — until someone clicked the dialog, and forever
/// if nobody could (hidden window, headless child; #36393). SIGTERM was
/// ignored too, since its handler is JS on the parked thread.
///
/// Running the dialog on the blocking pool and awaiting it keeps the event
/// loop running while it is up. The returned promise is load-bearing: it is
/// what holds the process open until the dialog is dismissed. The JS caller
/// `preventDefault()`s the event and exits once this resolves — a
/// fire-and-forget op would instead let the runtime tear down the instant
/// the handler returned, cutting the dialog off before it appeared.
///
/// Thread-safety: `DesktopApi::alert` may be called from any thread. In a
/// packaged desktop app the Deno runtime already runs on its own
/// `deno-desktop-runtime` thread (`run_on_runtime_thread` in
/// `cli/rt_desktop`), never the laufey UI thread, so every existing
/// `op_desktop_alert` call is already an off-UI-thread call; the backend
/// marshals the dialog onto the UI thread and blocks the caller until it is
/// dismissed (the core dump in #36393 shows exactly that — JS thread parked
/// in `ShowDialog`, GTK thread in `gtk_dialog_run`). The pool thread used
/// here is in the same position the JS thread was, not a new kind of caller.
#[op2]
async fn op_desktop_alert_async(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] title: String,
  #[string] message: String,
) {
  use std::sync::atomic::Ordering;
  let api = {
    let s = state.borrow();
    s.try_borrow::<Arc<dyn DesktopApi>>().cloned()
  };
  let Some(api) = api else {
    // No backend wired up (snapshot build or non-desktop runtime). There is
    // no dialog to wait for, so resolve immediately and let the caller get
    // on with exiting.
    return;
  };
  if ERROR_DIALOG_SHOWING.swap(true, Ordering::SeqCst) {
    // A dialog is already up. The message has already reached stderr, so
    // dropping this one loses nothing — and resolving rather than queueing
    // keeps a caller in a loop from parking a thread per call.
    return;
  }
  // An error message may hold anything; the dialog must still show.
  let (title, message) = (replace_nul(title), replace_nul(message));
  let dialog = deno_core::unsync::spawn_blocking(move || {
    let _guard = ErrorDialogGuard;
    // Nothing shown (no dialog provider): the message is on stderr already.
    let _ = api.alert(&title, &message);
  });
  // Three ways out, all of which must let the caller exit: dismissed, the
  // backend panicked (join error), or nobody could click it.
  //
  // The timeout bounds the *wait*, not the dialog. A `spawn_blocking` task
  // can't be cancelled, so on timeout the pool thread stays inside
  // `api.alert` until it returns — which in that case is never — and
  // `ErrorDialogGuard` therefore never drops, leaving
  // `ERROR_DIALOG_SHOWING` set for the rest of the process. That is the
  // safe direction: it means no later caller can park a second thread. The
  // caller exits either way, which is the point.
  let _ = tokio::time::timeout(ERROR_DIALOG_TIMEOUT, dialog).await;
}

struct ErrorReportConfig {
  url: String,
  app_version: Option<String>,
}

static ERROR_REPORT_CONFIG: OnceLock<ErrorReportConfig> = OnceLock::new();

/// Store the error reporting URL and app version so the panic hook can
/// send reports without access to OpState.
pub fn set_error_report_config(url: String, app_version: Option<String>) {
  let _ = ERROR_REPORT_CONFIG.set(ErrorReportConfig { url, app_version });
}

/// Returns the error reporting URL and app version, if configured.
pub fn error_report_config() -> Option<(&'static str, Option<&'static str>)> {
  ERROR_REPORT_CONFIG
    .get()
    .map(|c| (c.url.as_str(), c.app_version.as_deref()))
}

// The sender moved to `crate::crash_report` (DENEXT.md item 180), shared
// with the CLI's and denort's crash reports; re-exported for the desktop
// runtime.
pub use deno_crash_report::send_error_report;
pub use deno_crash_report::set_error_report_client;

/// Sends the report off the JavaScript thread (an HTTPS report may take up
/// to 5 s, and the JavaScript thread used to wait for
/// it, its timers and servers stalled); the error handler awaits the promise
/// before it exits.
#[op2]
async fn op_desktop_send_error_report(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] body: String,
) {
  let Some(url) = prepare_error_report(&mut state.borrow_mut()) else {
    return;
  };
  let _ = deno_core::unsync::spawn_blocking(move || {
    send_error_report(url, &body);
  })
  .await;
}

/// The configured report destination, with the report client set up (see
/// [`op_desktop_send_error_report`]); `None` when nothing is configured.
fn prepare_error_report(state: &mut OpState) -> Option<&'static str> {
  // The report destination is operator config — it is baked into the app at
  // build time (`error_reporting_url`) and stored in `ERROR_REPORT_CONFIG`.
  // It is deliberately NOT accepted from JS: this op is exposed on
  // `core.ops` and survives `removeImportedOps()`, so any (untrusted) code
  // in the runtime can call it. Trusting a caller-supplied URL would turn
  // this into an unrestricted file-append (`file://`) or network-POST
  // (`https://`) primitive that bypasses the `--allow-write`/`--allow-net`
  // permission checks every other fs/net op performs.
  let Some((url, _)) = error_report_config() else {
    // No reporting URL configured (e.g. plain `deno run`, or a desktop app
    // that didn't set one) — there is nowhere to send, so do nothing.
    return None;
  };
  // Make sure the panic-hook path has a client too. The OpState client is
  // the one configured with the user's TLS roots/permissions, so we share
  // it across both code paths instead of creating an ad-hoc client.
  if !deno_crash_report::has_error_report_client()
    && let Ok(client) = deno_fetch::get_or_create_client_from_state(state)
  {
    set_error_report_client(client);
  }
  Some(url)
}

#[op2(fast)]
fn op_desktop_confirm(
  state: &mut OpState,
  #[string] message: &str,
) -> Result<bool, deno_error::JsErrorBox> {
  // Sync op: web `confirm()` returns a boolean, not a Promise. The
  // backend's `confirm` blocks the calling thread inside the platform's
  // modal run loop (NSAlert runModal / MessageBoxW / gtk_dialog_run /
  // rfd) which itself pumps OS events, so other windows stay responsive
  // while the dialog is up.
  reject_nul("confirm() message", message)?;
  Ok(match state.try_borrow::<Arc<dyn DesktopApi>>() {
    Some(api) => {
      let _dialog = SyncDialog::begin(api.as_ref());
      api
        .confirm("", message)
        .map_err(|_| dialog_unsupported_error("confirm()"))?
    }
    None => false,
  })
}

#[op2]
#[string]
fn op_desktop_prompt(
  state: &mut OpState,
  #[string] message: &str,
  #[string] default_value: Option<String>,
) -> Result<Option<String>, deno_error::JsErrorBox> {
  // See `op_desktop_confirm` for the sync-blocking rationale.
  reject_nul("prompt() message", message)?;
  let default_value = default_value.unwrap_or_default();
  reject_nul("prompt() default value", &default_value)?;
  Ok(match state.try_borrow::<Arc<dyn DesktopApi>>() {
    Some(api) => {
      let _dialog = SyncDialog::begin(api.as_ref());
      // A cancel is null; nothing shown at all is NotSupported.
      api
        .prompt("", message, &default_value)
        .map_err(|_| dialog_unsupported_error("prompt()"))?
    }
    None => None,
  })
}

/// How long to wait on a clipboard call before giving up.
///
/// On X11 and Wayland there is no central clipboard store: the call is
/// serviced by whichever application owns the selection, and
/// `gtk_clipboard_wait_for_text` has no timeout of its own. The blocking pool
/// these calls run on is shared and bounded, so an unbounded wait turns one
/// unresponsive peer into starvation for every other blocking task in the
/// runtime. Short enough not to strand a caller, long enough that a merely
/// slow owner still succeeds.
const CLIPBOARD_TIMEOUT: std::time::Duration =
  std::time::Duration::from_secs(5);

/// Read the clipboard's text off the JS thread.
///
/// `DesktopApi::read_clipboard_text` is synchronous, and on X11/Wayland the
/// clipboard has no central store: the read is serviced by whichever
/// application currently owns the selection, and `gtk_clipboard_wait_for_text`
/// has no timeout. An unresponsive owner therefore blocks the caller for as
/// long as it likes. Running that on the JS thread would freeze the entire
/// runtime — timers, servers, signal handlers — which is the same failure
/// mode as the error dialog in #36393, and the `Promise` this op returns to
/// `navigator.clipboard.readText()` would have made it look impossible.
///
/// Thread-safety: in a packaged desktop app the runtime already runs on its
/// own `deno-desktop-runtime` thread (`run_on_runtime_thread` in
/// `cli/rt_desktop`), never the laufey UI thread, so the existing call was
/// already an off-UI-thread one that the backend marshals; the pool thread
/// used here is in the same position, not a new kind of caller.
#[op2]
#[string]
async fn op_desktop_read_clipboard_text(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<Option<String>, deno_error::JsErrorBox> {
  let api = {
    let s = state.borrow();
    check_desktop_integration(&s)?;
    s.try_borrow::<Arc<dyn DesktopApi>>().cloned()
  };
  let Some(api) = api else {
    return Ok(None);
  };
  // The runtime's bounded blocking pool, not a fresh thread per call:
  // `readText()` is an ordinary API an app may poll on an interval, and
  // nothing here rate-limits it.
  //
  // The pool being bounded is also why the timeout matters. A read is
  // serviced by whichever app owns the selection and can block for as long
  // as that app likes, and a `spawn_blocking` task can't be cancelled — so
  // without a bound on the wait, enough hung reads would occupy pool threads
  // permanently and starve every other blocking task in the runtime, not
  // just the caller. Timing out doesn't reclaim the thread, but it stops the
  // caller adding more of them behind an unbounded await.
  //
  // A join error (a backend that panics mid-read) yields `None` too, rather
  // than leaving the caller's promise pending forever.
  let read =
    deno_core::unsync::spawn_blocking(move || api.read_clipboard_text());
  // Reject rather than resolve on either failure. Resolving would hand back
  // `""`, which is exactly what a genuinely empty clipboard returns, so a
  // caller could not tell "nothing was copied" from "the owning app is
  // wedged" — and `if (await navigator.clipboard.readText())` would quietly
  // take the empty branch. The spec rejects here too.
  //
  // The two failures get different messages: a panic inside the backend has
  // nothing to do with a timeout or with another application, and pointing
  // someone at their window manager for it would be an actively wrong
  // diagnosis.
  match tokio::time::timeout(CLIPBOARD_TIMEOUT, read).await {
    Ok(Ok(text)) => Ok(text),
    Ok(Err(_join)) => Err(clipboard_failed("read")),
    Err(_elapsed) => Err(clipboard_unavailable("read")),
  }
}

/// The error a clipboard op rejects with when the backend call itself failed
/// — i.e. it panicked, so the blocking task's join returned an error. Kept
/// distinct from [`clipboard_unavailable`]: nothing timed out and no other
/// application was involved.
fn clipboard_failed(op: &str) -> deno_error::JsErrorBox {
  deno_error::JsErrorBox::generic(format!("clipboard {op} failed"))
}

/// The error a clipboard op rejects with when the call didn't finish in time.
///
/// Names the unresponsive-owner case specifically: on X11/Wayland the call is
/// serviced by whichever application owns the selection, and that being stuck
/// is the one thing a user can actually act on. Only for the timeout — see
/// [`clipboard_failed`] for a backend that failed outright.
fn clipboard_unavailable(op: &str) -> deno_error::JsErrorBox {
  deno_error::JsErrorBox::generic(format!(
    "clipboard {op} did not complete within {}s - the application that owns \
     the clipboard may be unresponsive",
    CLIPBOARD_TIMEOUT.as_secs()
  ))
}

/// Write the clipboard's text off the JS thread. Blocking semantics — and the
/// reason for going through the blocking pool — as
/// `op_desktop_read_clipboard_text`.
#[op2]
async fn op_desktop_write_clipboard_text(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] text: String,
) -> Result<(), deno_error::JsErrorBox> {
  reject_nul("the clipboard text", &text)?;
  let api = {
    let s = state.borrow();
    s.try_borrow::<Arc<dyn DesktopApi>>().cloned()
  };
  let Some(api) = api else {
    return Ok(());
  };
  let write = deno_core::unsync::spawn_blocking(move || {
    api.write_clipboard_text(&text);
  });
  // `writeText()`'s whole contract is that resolution means the write
  // happened, so discarding the timeout here would make an app report
  // "Copied!" in precisely the case the timeout exists to catch.
  match tokio::time::timeout(CLIPBOARD_TIMEOUT, write).await {
    Ok(Ok(())) => Ok(()),
    Ok(Err(_join)) => Err(clipboard_failed("write")),
    Err(_elapsed) => Err(clipboard_unavailable("write")),
  }
}

/// Runs a blocking clipboard call on the blocking pool with the clipboard
/// timeout, for the same reasons as `op_desktop_read_clipboard_text`.
async fn clipboard_blocking<T: Send + 'static>(
  op: &'static str,
  f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, deno_error::JsErrorBox> {
  let task = deno_core::unsync::spawn_blocking(f);
  match tokio::time::timeout(CLIPBOARD_TIMEOUT, task).await {
    Ok(Ok(v)) => Ok(v),
    Ok(Err(_join)) => Err(clipboard_failed(op)),
    Err(_elapsed) => Err(clipboard_unavailable(op)),
  }
}

fn clipboard_not_supported(what: &str) -> deno_error::JsErrorBox {
  deno_error::JsErrorBox::new(
    "NotSupported",
    format!("the clipboard does not support {what} on this platform"),
  )
}

/// `Deno.desktop.clipboard.capabilities()`.
#[op2]
#[serde]
fn op_desktop_clipboard_capabilities(
  state: &mut OpState,
) -> ClipboardCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.clipboard_capabilities())
    .unwrap_or_default()
}

/// `Deno.desktop.clipboard.readHTML()`: `None` when the clipboard holds no
/// HTML.
#[op2]
#[string]
async fn op_desktop_read_clipboard_html(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<Option<String>, deno_error::JsErrorBox> {
  check_desktop_integration(&state.borrow())?;
  let Some(api) = desktop_api(&state) else {
    return Ok(None);
  };
  clipboard_blocking("read", move || api.read_clipboard_html()).await
}

/// `Deno.desktop.clipboard.writeHTML()`.
#[op2]
async fn op_desktop_write_clipboard_html(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] html: String,
  #[string] text: Option<String>,
) -> Result<(), deno_error::JsErrorBox> {
  reject_nul("the clipboard HTML", &html)?;
  reject_nul_opt("the clipboard text", text.as_deref())?;
  let Some(api) = desktop_api(&state) else {
    return Err(clipboard_not_supported("HTML"));
  };
  if !api.clipboard_capabilities().html {
    return Err(clipboard_not_supported("HTML"));
  }
  let ok = clipboard_blocking("write", move || {
    api.write_clipboard_html(&html, text.as_deref())
  })
  .await?;
  if ok {
    Ok(())
  } else {
    Err(clipboard_failed("write"))
  }
}

/// `Deno.desktop.clipboard.readImage()`: PNG bytes, or `None` when the
/// clipboard holds no image.
#[op2]
#[serde]
async fn op_desktop_read_clipboard_image(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<Option<deno_core::ToJsBuffer>, deno_error::JsErrorBox> {
  check_desktop_integration(&state.borrow())?;
  let Some(api) = desktop_api(&state) else {
    return Ok(None);
  };
  let png =
    clipboard_blocking("read", move || api.read_clipboard_image()).await?;
  Ok(png.map(deno_core::ToJsBuffer::from))
}

/// True when `bytes` starts with the PNG signature.
pub fn looks_like_png(bytes: &[u8]) -> bool {
  bytes.len() > 8
    && bytes[..8] == [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n']
}

/// `Deno.desktop.clipboard.writeImage(png)`.
#[op2]
async fn op_desktop_write_clipboard_image(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[buffer(copy)] png: Vec<u8>,
) -> Result<(), deno_error::JsErrorBox> {
  if !looks_like_png(&png) {
    return Err(deno_error::JsErrorBox::type_error(
      "writeImage takes PNG bytes",
    ));
  }
  let Some(api) = desktop_api(&state) else {
    return Err(clipboard_not_supported("images"));
  };
  if !api.clipboard_capabilities().image {
    return Err(clipboard_not_supported("images"));
  }
  let ok = clipboard_blocking("write", move || api.write_clipboard_image(&png))
    .await?;
  if ok {
    Ok(())
  } else {
    Err(deno_error::JsErrorBox::generic(
      "clipboard write failed (not a decodable PNG, or the clipboard refused it)",
    ))
  }
}

/// `Deno.desktop.clipboard.availableFormats()`.
#[op2]
#[serde]
async fn op_desktop_read_clipboard_formats(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<Vec<String>, deno_error::JsErrorBox> {
  check_desktop_integration(&state.borrow())?;
  let Some(api) = desktop_api(&state) else {
    return Ok(Vec::new());
  };
  let formats =
    clipboard_blocking("read", move || api.read_clipboard_formats()).await?;
  Ok(formats.unwrap_or_default())
}

/// Starts / stops the clipboard "change" events (the JS side turns them on
/// with the first listener and off with the last). Turning them on needs
/// `--allow-sys`, as reading the clipboard does.
#[op2(fast)]
fn op_desktop_clipboard_watch(
  state: &mut OpState,
  on: bool,
) -> Result<(), deno_error::JsErrorBox> {
  if on {
    check_desktop_integration(state)?;
  }
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.set_clipboard_watch(on);
  }
  Ok(())
}

/// `BrowserWindow.prototype.startDrag()`: `"dropped"`, `"cancelled"` or
/// `"failed"`.
///
/// Dragging a file out hands it (its contents) to another app, so every
/// path needs read permission (`--allow-read`), checked before the drag
/// starts: a missing permission rejects with `NotCapable`, as reading the
/// file would.
#[op2(stack_trace)]
#[string]
async fn op_desktop_start_drag(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] window_id: u32,
  #[serde] paths: Vec<String>,
  #[buffer(copy)] icon: Vec<u8>,
) -> Result<String, deno_error::JsErrorBox> {
  let Some(api) = desktop_api(&state) else {
    return Ok(DragOutcome::Failed.as_str().to_string());
  };
  // A path with a NUL can't name a file (nor cross laufey's C ABI).
  if paths.is_empty()
    || paths.len() > MAX_DRAG_PATHS
    || paths.iter().any(|p| p.contains('\0'))
  {
    return Ok(DragOutcome::Failed.as_str().to_string());
  }
  check_drag_read_permission(&state.borrow(), &paths)?;
  let icon = if icon.is_empty() { None } else { Some(icon) };
  Ok(
    api
      .start_file_drag(window_id, paths, icon)
      .await
      .as_str()
      .to_string(),
  )
}

/// `BrowserWindow.share(data)` (laufey API 49): the files need read
/// permission (they go to another app).
#[op2]
#[serde]
async fn op_desktop_share(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] window_id: u32,
  #[serde] request: ShareRequestInfo,
) -> Result<ShareOutcomeInfo, deno_error::JsErrorBox> {
  let strings = [&request.title, &request.text, &request.url];
  if strings
    .iter()
    .any(|s| s.as_deref().is_some_and(|s| s.contains('\0')))
    || request.files.iter().any(|f| f.contains('\0'))
    || request.files.len() > MAX_DRAG_PATHS
  {
    return Err(deno_error::JsErrorBox::type_error(
      "share(): a string contains a NUL character, or too many files",
    ));
  }
  if request.x.is_some() != request.y.is_some() {
    return Err(deno_error::JsErrorBox::type_error(
      "share(): x and y go together",
    ));
  }
  if !request.files.is_empty() {
    let state = state.borrow();
    let permissions = state.borrow::<deno_permissions::PermissionsContainer>();
    for path in &request.files {
      permissions
        .check_open(
          Cow::Borrowed(Path::new(path)),
          deno_permissions::OpenAccessKind::Read,
          Some("BrowserWindow.share()"),
        )
        .map_err(deno_error::JsErrorBox::from_err)?;
    }
  }
  let Some(api) = desktop_api(&state) else {
    return Ok(ShareOutcomeInfo {
      outcome: "not_supported",
      detail: None,
    });
  };
  Ok(api.share(window_id, request).await)
}

/// `Deno.desktop.userActivity.set(activity)` / `clear()` (laufey API 49).
#[op2]
fn op_desktop_set_user_activity(
  state: &mut OpState,
  #[string] activity_json: Option<String>,
) -> bool {
  if activity_json
    .as_deref()
    .is_some_and(|j| j.contains('\0') || j.len() > 64 * 1024)
  {
    return false;
  }
  match state.try_borrow::<Arc<dyn DesktopApi>>() {
    Some(api) => api.set_user_activity(activity_json.as_deref()),
    None => false,
  }
}

/// The next continued user activity's JSON, or null (laufey API 49).
#[op2]
#[string]
async fn op_desktop_next_user_activity(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<String> {
  match desktop_api(&state) {
    Some(api) => api.next_user_activity().await,
    None => None,
  }
}

/// Read permission for each path a drag-out carries.
fn check_drag_read_permission(
  state: &OpState,
  paths: &[String],
) -> Result<(), deno_error::JsErrorBox> {
  let permissions = state.borrow::<deno_permissions::PermissionsContainer>();
  for path in paths {
    permissions
      .check_open(
        Cow::Borrowed(Path::new(path)),
        deno_permissions::OpenAccessKind::Read,
        Some("BrowserWindow.startDrag()"),
      )
      .map_err(deno_error::JsErrorBox::from_err)?;
  }
  Ok(())
}

/// `Deno.desktop.dialog.*`: shows the dialog and returns the id the JS side
/// waits on (`op_desktop_file_dialog_wait`) and cancels with
/// (`op_desktop_file_dialog_cancel`). Never blocks.
#[op2]
#[smi]
fn op_desktop_file_dialog_open(
  state: &mut OpState,
  #[serde] request: FileDialogRequest,
) -> Result<u32, deno_error::JsErrorBox> {
  reject_nul_in_file_dialog(&request)?;
  let (dialog_id, outcome) = match state.try_borrow::<Arc<dyn DesktopApi>>() {
    Some(api) => api.show_file_dialog(request),
    None => (
      0,
      Box::pin(async { FileDialogOutcome::Failed })
        as DesktopFuture<FileDialogOutcome>,
    ),
  };
  if !state.has::<FileDialogTable>() {
    state.put(FileDialogTable::default());
  }
  Ok(
    state
      .borrow_mut::<FileDialogTable>()
      .insert(dialog_id, outcome),
  )
}

fn check_message_box_request(
  request: &MessageBoxRequest,
) -> Result<(), deno_error::JsErrorBox> {
  if request.message.is_empty() {
    return Err(deno_error::JsErrorBox::type_error(
      "the message box needs a message",
    ));
  }
  if !matches!(request.kind.as_str(), "" | "info" | "warning" | "error") {
    return Err(deno_error::JsErrorBox::type_error(format!(
      "unknown message box kind: {}",
      request.kind
    )));
  }
  if request.buttons.len() > MAX_MESSAGE_BOX_BUTTONS {
    return Err(deno_error::JsErrorBox::type_error(format!(
      "a message box has at most {MAX_MESSAGE_BOX_BUTTONS} buttons"
    )));
  }
  reject_nul("the message box message", &request.message)?;
  reject_nul_opt("the message box title", request.title.as_deref())?;
  reject_nul_opt("the message box detail", request.detail.as_deref())?;
  for label in &request.buttons {
    reject_nul("a message box button", label)?;
  }
  Ok(())
}

/// `Deno.desktop.dialog.showMessageBox`: shows the OS's message box (laufey
/// API 54) and resolves with the pressed button. Never blocks the runtime.
#[op2]
#[serde]
async fn op_desktop_message_box(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[serde] request: MessageBoxRequest,
) -> Result<MessageBoxResultInfo, deno_error::JsErrorBox> {
  check_message_box_request(&request)?;
  let outcome = state
    .borrow()
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.show_message_box(request));
  Ok(match outcome {
    Some(f) => f.await.into(),
    None => MessageBoxOutcome::Failed.into(),
  })
}

/// The outcome of a dialog `op_desktop_file_dialog_open` showed.
#[op2]
#[serde]
async fn op_desktop_file_dialog_wait(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] rid: u32,
) -> FileDialogResultInfo {
  let outcome = state
    .borrow_mut()
    .try_borrow_mut::<FileDialogTable>()
    .and_then(|t| t.take_outcome(rid));
  let result = match outcome {
    Some(f) => f.await,
    None => FileDialogOutcome::Failed,
  };
  if let Some(t) = state.borrow_mut().try_borrow_mut::<FileDialogTable>() {
    t.remove(rid);
  }
  result.into()
}

/// `Deno.desktop.shortcuts.capabilities()` and the launch-at-login /
/// DevTools availability (laufey API 40).
#[op2]
#[serde]
fn op_desktop_system_capabilities(
  state: &mut OpState,
) -> SystemCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.system_capabilities())
    .unwrap_or_default()
}

/// `Deno.desktop.platformFeatures()` (laufey API 45): the backend's probe of
/// this session, or `null` outside a desktop app (or from a backend that
/// can't say). Async: the probe runs on a blocking-pool thread, never on the
/// JavaScript thread (its first call on Linux may wait seconds for
/// xdg-desktop-portal to start). `desktopHint` (XDG_CURRENT_DESKTOP) is
/// reported only with env access to it (`--allow-env`); without, it is null,
/// the reasons don't quote it, and nothing KWallet-specific is reported
/// ([`redact_desktop_hint`]).
#[op2]
#[serde]
async fn op_desktop_platform_features(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<serde_json::Value> {
  let (api, env_allowed) = {
    let state = state.borrow();
    (
      state.try_borrow::<Arc<dyn DesktopApi>>().cloned(),
      desktop_hint_allowed(&state),
    )
  };
  let api = api?;
  let kernel_sandbox = api.kernel_sandbox();
  let window_caps = api.window_capabilities();
  let json = deno_core::unsync::spawn_blocking(move || api.platform_features())
    .await
    .ok()??;
  let mut features: serde_json::Value = serde_json::from_str(&json).ok()?;
  if !env_allowed {
    redact_desktop_hint(&mut features);
  }
  // denext (DENEXT.md item 504): what holds the app's own process. The
  // backend's `sandbox` is another thing (the Chromium sandbox web content
  // runs in), so this has its own keys.
  if let Some(obj) = features.as_object_mut() {
    let (sandbox, reason) = match kernel_sandbox {
      Some((sandbox, reason)) => (sandbox.into(), reason.into()),
      None => (serde_json::Value::Null, serde_json::Value::Null),
    };
    obj.insert("kernelSandbox".to_string(), sandbox);
    obj.insert("kernelSandboxReason".to_string(), reason);
    let win_obj = obj
      .entry("window".to_string())
      .or_insert_with(|| serde_json::json!({}));
    if let Some(w) = win_obj.as_object_mut() {
      w.entry("showInactive".to_string())
        .or_insert_with(|| serde_json::Value::Bool(window_caps.show_inactive));
      w.entry("visibleOnFullScreen".to_string())
        .or_insert_with(|| {
          serde_json::Value::Bool(window_caps.visible_on_full_screen)
        });
    }
  }
  Some(features)
}

/// Whether `url` is one `Deno.desktop.openExternal` hands to the system: an
/// `http:`, `https:` or `mailto:` URL of at most 2048 bytes of printable
/// ASCII, with none of the characters a URL must percent-encode. The same
/// rule the outside helper of a confined app applies (`deno_sandbox`), so a
/// URL means the same with and without the kernel sandbox.
pub fn is_external_url(url: &str) -> bool {
  let bytes = url.as_bytes();
  let has_prefix = |prefix: &[u8]| {
    bytes.len() > prefix.len()
      && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
  };
  bytes.len() <= 2048
    && (has_prefix(b"http://")
      || has_prefix(b"https://")
      || has_prefix(b"mailto:"))
    && bytes.iter().all(|b| {
      matches!(b, 0x21..=0x7e)
        && !matches!(
          b,
          b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}'
        )
    })
}

/// The program `Deno.desktop.openExternal` runs, by the name a run grant
/// names it.
pub const EXTERNAL_OPENER: &str = if cfg!(target_os = "macos") {
  "open"
} else if cfg!(windows) {
  "rundll32"
} else {
  "xdg-open"
};

/// `Deno.desktop.openExternal(url)` (DENEXT.md item 504): opens a link in
/// the user's browser (or a `mailto:` in their mail program). `false`
/// outside a desktop app and when the system's opener could not be started.
/// It runs that opener, so it needs the run permission for it (`open`,
/// `xdg-open`, `rundll32`), as starting it with `Deno.Command` does; unlike
/// that, it also works in an app the kernel sandbox holds.
#[op2(fast)]
fn op_desktop_open_external(
  state: &mut OpState,
  #[string] url: &str,
) -> Result<bool, JsErrorBox> {
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>().cloned() else {
    return Ok(false);
  };
  if !is_external_url(url) {
    return Err(JsErrorBox::type_error(
      "openExternal opens only http:, https: and mailto: URLs of printable ASCII (percent-encode the rest)",
    ));
  }
  let granted = state
    .try_borrow::<deno_permissions::PermissionsContainer>()
    .is_some_and(|p| {
      matches!(
        p.query_run(Some(EXTERNAL_OPENER)),
        Ok(deno_permissions::PermissionState::Granted)
      )
    });
  if !granted {
    return Err(JsErrorBox::new(
      "NotCapable",
      format!(
        "Requires run access to \"{EXTERNAL_OPENER}\", run again with the --allow-run flag"
      ),
    ));
  }
  Ok(api.open_external(url))
}

/// The `Deno.desktop.secureStore` gate: the baked `secureStore` capability,
/// else unscoped `--allow-sys`.
fn check_secure_store(state: &OpState) -> Result<(), deno_error::JsErrorBox> {
  check_baked_or_sys(
    state,
    "secureStore",
    |c| c.secure_store,
    "Deno.desktop.secureStore",
  )
}

/// `Deno.desktop.secureStore.supported` (laufey API 47).
#[op2(fast)]
fn op_desktop_secret_supported(state: &OpState) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .is_some_and(|api| api.secret_store_supported())
}

/// `Deno.desktop.secureStore.get / set / delete` (laufey API 47): the OS's
/// secret store, which every app of the user shares, so it needs the baked
/// `secureStore` capability or unscoped `--allow-sys` like the other
/// integrations that reach past the app's own windows
/// ([`check_baked_or_sys`]). The call blocks for as long as
/// an unlock prompt may stay up (bounded by `timeoutMs`), so it runs on the
/// blocking pool.
#[op2]
#[serde]
async fn op_desktop_secret_request(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[serde] request: SecretRequest,
) -> Result<SecretResultInfo, deno_error::JsErrorBox> {
  let api = {
    let s = state.borrow();
    check_secure_store(&s)?;
    s.try_borrow::<Arc<dyn DesktopApi>>().cloned()
  };
  if !matches!(request.op.as_str(), "get" | "set" | "delete") {
    return Ok(
      SecretOutcome::Invalid(format!("unknown op {}", request.op)).into(),
    );
  }
  let Some(api) = api else {
    return Ok(SecretOutcome::Unsupported.into());
  };
  let outcome =
    deno_core::unsync::spawn_blocking(move || api.secret_request(&request))
      .await
      .unwrap_or_else(|_| {
        SecretOutcome::Unavailable("the secure store failed".to_string())
      });
  Ok(outcome.into())
}

/// `Deno.desktop.titleBarPreferences()` (laufey API 47): how the user set
/// up title bars, for an app that draws its own; `null` outside a desktop app
/// (or from a backend that can't say). Async: on Linux the first call may
/// wait for xdg-desktop-portal to start, so it runs on a blocking-pool
/// thread.
#[op2]
#[serde]
async fn op_desktop_title_bar_preferences(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<serde_json::Value> {
  let api = state
    .borrow()
    .try_borrow::<Arc<dyn DesktopApi>>()
    .cloned()?;
  let json =
    deno_core::unsync::spawn_blocking(move || api.title_bar_preferences())
      .await
      .ok()??;
  serde_json::from_str(&json).ok()
}

/// Whether the page may see XDG_CURRENT_DESKTOP (env access to it).
fn desktop_hint_allowed(state: &OpState) -> bool {
  state
    .try_borrow::<deno_permissions::PermissionsContainer>()
    .is_some_and(|p| {
      p.query_env(Some("XDG_CURRENT_DESKTOP"))
        == deno_permissions::PermissionState::Granted
    })
}

/// A reason without the desktop's name: laufey names it only in a
/// ` (XDG_CURRENT_DESKTOP=…)` part that is always the reason's last (with
/// any wording that names the desktop inside it), so the reason is cut
/// there. Never by matching the closing parenthesis: the desktop's name can
/// contain one.
fn strip_desktop_hint(reason: &str) -> String {
  const MARK: &str = " (XDG_CURRENT_DESKTOP=";
  match reason.find(MARK) {
    Some(start) => reason[..start].to_string(),
    None => reason.to_string(),
  }
}

/// `cookieEncryptionWait` without a desktop-specific cause: what a KWallet
/// reason becomes when the page may not see the desktop.
const NEUTRAL_COOKIE_ENCRYPTION_WAIT: &str =
  "the system keyring can't hand out the key in this session";

/// `desktopHint` null, and no reason quoting it. `kwallet` is null too and a
/// KWallet `cookieEncryptionWait` reason is neutral: KWallet is reported only
/// where Chromium's own rule calls the desktop KDE, so either would name it.
fn redact_desktop_hint(features: &mut serde_json::Value) {
  let Some(obj) = features.as_object_mut() else {
    return;
  };
  for key in ["desktopHint", "kwallet"] {
    if obj.contains_key(key) {
      obj.insert(key.into(), serde_json::Value::Null);
    }
  }
  for key in ["trayReason", "notificationReason"] {
    if let Some(serde_json::Value::String(reason)) = obj.get_mut(key) {
      *reason = strip_desktop_hint(reason);
    }
  }
  if let Some(serde_json::Value::String(reason)) =
    obj.get_mut("cookieEncryptionWait")
  {
    let lower = reason.to_ascii_lowercase();
    if lower.contains("kwallet") {
      *reason = NEUTRAL_COOKIE_ENCRYPTION_WAIT.to_string();
    } else {
      *reason = strip_desktop_hint(reason);
    }
  }
}

/// Why `new Deno.Tray()` got no icon, from the backend's tray reason
/// (Linux: no tray host, or no appindicator library) when there is one.
fn tray_unavailable_message(reason: Option<&str>, env_allowed: bool) -> String {
  match reason {
    Some(reason) if env_allowed => {
      format!("Tray icons are not available here: {reason}")
    }
    Some(reason) => format!(
      "Tray icons are not available here: {}",
      strip_desktop_hint(reason)
    ),
    None => "Tray icons are not available here".to_string(),
  }
}

/// Longest accelerator string accepted (laufey's parser takes 128 bytes).
const MAX_ACCELERATOR_LEN: usize = 128;

/// `Deno.desktop.shortcuts.register()`. Never blocks: on Wayland the answer
/// waits for the user to approve the shortcut in the desktop's dialog.
#[op2]
#[serde]
async fn op_desktop_register_shortcut(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[string] accelerator: String,
) -> Result<ShortcutRegisterInfo, deno_error::JsErrorBox> {
  check_desktop_integration(&state.borrow())?;
  if accelerator.is_empty()
    || accelerator.len() > MAX_ACCELERATOR_LEN
    || accelerator.contains('\0')
  {
    return Ok(ShortcutRegisterInfo::err("invalid"));
  }
  Ok(match desktop_api(&state) {
    Some(api) => api.register_shortcut(&accelerator).await,
    None => ShortcutRegisterInfo::err("not_supported"),
  })
}

/// `Deno.desktop.shortcuts.unregister()`.
#[op2(fast)]
fn op_desktop_unregister_shortcut(
  state: &mut OpState,
  #[string] accelerator: &str,
) -> bool {
  if accelerator.contains('\0') {
    return false;
  }
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.unregister_shortcut(accelerator))
    .unwrap_or(false)
}

/// `Deno.desktop.shortcuts.unregisterAll()`.
#[op2(fast)]
fn op_desktop_unregister_all_shortcuts(state: &mut OpState) {
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.unregister_all_shortcuts();
  }
}

/// `Deno.desktop.shortcuts.list()`.
#[op2]
#[serde]
fn op_desktop_list_shortcuts(state: &mut OpState) -> Vec<String> {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.list_shortcuts())
    .unwrap_or_default()
}

/// `Deno.desktop.shortcuts.canonicalize()`: `null` when it doesn't parse.
#[op2]
#[string]
fn op_desktop_canonical_accelerator(
  state: &mut OpState,
  #[string] accelerator: &str,
) -> Option<String> {
  if accelerator.len() > MAX_ACCELERATOR_LEN || accelerator.contains('\0') {
    return None;
  }
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .and_then(|api| api.canonical_accelerator(accelerator))
}

/// `Deno.desktop.launchAtLogin.get()`.
#[op2]
#[string]
async fn op_desktop_get_launch_at_login(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Result<String, deno_error::JsErrorBox> {
  let Some(api) = desktop_api(&state) else {
    return Ok("not-supported".to_string());
  };
  // SMAppService and the registry are quick, but they are system calls the
  // event loop shouldn't wait on.
  deno_core::unsync::spawn_blocking(move || api.launch_at_login())
    .await
    .map(|s| s.to_string())
    .map_err(|_| {
      deno_error::JsErrorBox::generic("reading launch at login failed")
    })
}

/// `Deno.desktop.launchAtLogin.set()`: the state afterwards.
#[op2]
#[string]
async fn op_desktop_set_launch_at_login(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  enabled: bool,
) -> Result<String, deno_error::JsErrorBox> {
  check_desktop_integration(&state.borrow())?;
  let Some(api) = desktop_api(&state) else {
    return Ok("not-supported".to_string());
  };
  match deno_core::unsync::spawn_blocking(move || {
    api.set_launch_at_login(enabled)
  })
  .await
  {
    Ok(Ok(state)) => Ok(state.to_string()),
    Ok(Err(message)) => Err(deno_error::JsErrorBox::generic(message)),
    Err(_) => Err(deno_error::JsErrorBox::generic(
      "changing launch at login failed",
    )),
  }
}

/// `Deno.desktop.devtools.enabled` (window 0: the launch setting) and
/// `BrowserWindow.isDevtoolsEnabled()`.
#[op2(fast)]
fn op_desktop_devtools_enabled(
  state: &mut OpState,
  #[smi] window_id: u32,
) -> bool {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.devtools_enabled(window_id))
    .unwrap_or(false)
}

/// Close a dialog `op_desktop_file_dialog_open` showed, as cancelled (an
/// AbortSignal). False when it is no longer open.
#[op2(fast)]
fn op_desktop_file_dialog_cancel(state: &mut OpState, #[smi] rid: u32) -> bool {
  let Some(dialog_id) = state
    .try_borrow::<FileDialogTable>()
    .and_then(|t| t.dialog_id(rid))
  else {
    return false;
  };
  if dialog_id == 0 {
    return false;
  }
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.cancel_file_dialog(dialog_id))
    .unwrap_or(false)
}

fn permission_state_to_web_string(state: PermissionState) -> &'static str {
  // Web Permissions API state values; `Notification.requestPermission`
  // additionally maps `Prompt` → `"default"` per the Notifications spec.
  match state {
    PermissionState::Granted => "granted",
    PermissionState::Denied => "denied",
    PermissionState::Prompt => "prompt",
    PermissionState::Unsupported => "unsupported",
  }
}

#[op2]
#[string]
async fn op_desktop_request_notification_permission(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  provisional: bool,
) -> String {
  let api = {
    let s = state.borrow();
    s.try_borrow::<Arc<dyn DesktopApi>>().cloned()
  };
  let Some(api) = api else {
    // No backend wired up (snapshot build or non-desktop runtime).
    return "unsupported".to_string();
  };
  let (tx, rx) = tokio::sync::oneshot::channel::<PermissionState>();
  let cb: Box<dyn FnOnce(PermissionState) + Send> = Box::new(move |state| {
    let _ = tx.send(state);
  });
  // On a blocking-pool thread, never the JavaScript thread (the answer
  // comes through `cb`; the task's handle is dropped): a backend may answer
  // inline after starting a notification server over D-Bus (Winit on
  // Linux), which can take seconds.
  drop(deno_core::unsync::spawn_blocking(move || {
    if provisional {
      api.request_provisional_notification_permission(cb);
    } else {
      api.request_notification_permission(cb);
    }
  }));
  // If the backend forgets to invoke the callback (programmer error in a
  // hypothetical custom backend), the channel drops and `recv` returns
  // `Err` — surface that as "unsupported" so JS gets a stable result.
  permission_state_to_web_string(
    rx.await.unwrap_or(PermissionState::Unsupported),
  )
  .to_string()
}

#[op2]
#[string]
async fn op_desktop_query_notification_permission(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> String {
  let api = {
    let s = state.borrow();
    s.try_borrow::<Arc<dyn DesktopApi>>().cloned()
  };
  let Some(api) = api else {
    return "unsupported".to_string();
  };
  let (tx, rx) = tokio::sync::oneshot::channel::<PermissionState>();
  // Off the JavaScript thread, as for the request above.
  drop(deno_core::unsync::spawn_blocking(move || {
    api.query_notification_permission(Box::new(move |state| {
      let _ = tx.send(state);
    }));
  }));
  permission_state_to_web_string(
    rx.await.unwrap_or(PermissionState::Unsupported),
  )
  .to_string()
}

/// `Deno.desktop.menuCapabilities()` (laufey API 41).
#[op2]
#[serde]
fn op_desktop_menu_capabilities(state: &mut OpState) -> MenuCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.menu_capabilities())
    .unwrap_or_default()
}

/// `Deno.desktop.notifications.capabilities()` (laufey API 41).
#[op2]
#[serde]
fn op_desktop_notification_capabilities(
  state: &mut OpState,
) -> NotificationCapabilitiesInfo {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .map(|api| api.notification_capabilities())
    .unwrap_or_default()
}

/// Checks a tag and data against laufey's limits.
fn check_notification_ids(
  tag: Option<&str>,
  data: Option<&str>,
) -> Result<(), deno_error::JsErrorBox> {
  if tag.is_some_and(|t| t.is_empty() || t.len() > MAX_NOTIFICATION_TAG_BYTES) {
    return Err(deno_error::JsErrorBox::type_error(format!(
      "a notification tag must be 1 to {MAX_NOTIFICATION_TAG_BYTES} bytes"
    )));
  }
  if data.is_some_and(|d| d.len() > MAX_NOTIFICATION_DATA_BYTES) {
    return Err(deno_error::JsErrorBox::type_error(format!(
      "notification data must serialize to at most \
       {MAX_NOTIFICATION_DATA_BYTES} bytes of JSON"
    )));
  }
  Ok(())
}

/// `Deno.desktop.notifications.schedule(options)` (laufey API 41): true
/// when the backend took it.
#[op2]
fn op_desktop_schedule_notification(
  state: &mut OpState,
  #[serde] options: NotificationScheduleOptions,
  #[buffer] icon: Option<&[u8]>,
) -> Result<bool, deno_error::JsErrorBox> {
  check_desktop_integration(state)?;
  check_notification_ids(Some(&options.tag), options.data.as_deref())?;
  if options.title.is_empty() {
    return Err(deno_error::JsErrorBox::type_error(
      "a notification needs a title",
    ));
  }
  if !options.at.is_finite() || options.at < 0.0 || options.at > 8.64e15 {
    return Err(deno_error::JsErrorBox::type_error(
      "the notification time is not a valid date",
    ));
  }
  let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() else {
    return Ok(false);
  };
  let request = NotificationRequest {
    title: options.title,
    body: options.body,
    icon: icon.map(|i| i.to_vec()),
    tag: Some(options.tag),
    silent: options.silent,
    require_interaction: options.require_interaction,
    actions: options.actions,
    data: options.data,
    // A time in the past shows it now.
    schedule_at_ms: Some((options.at as i64).max(1)),
  };
  reject_nul_in_notification(&request)?;
  Ok(api.schedule_notification(&request))
}

/// `Deno.desktop.notifications.getScheduled()` (laufey API 41).
#[op2]
#[serde]
async fn op_desktop_list_scheduled_notifications(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Vec<ScheduledNotificationInfo> {
  match desktop_api(&state) {
    Some(api) => api.list_scheduled_notifications().await,
    None => Vec::new(),
  }
}

/// `Deno.desktop.notifications.getDelivered()` (laufey API 49).
#[op2]
#[serde]
async fn op_desktop_list_delivered_notifications(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Vec<ScheduledNotificationInfo> {
  match desktop_api(&state) {
    Some(api) => api.list_delivered_notifications().await,
    None => Vec::new(),
  }
}

/// `Deno.desktop.notifications.removeDelivered(tags?)` (laufey API 49):
/// `None` removes all the app's delivered notifications.
#[op2]
fn op_desktop_remove_delivered_notifications(
  state: &mut OpState,
  #[serde] tags: Option<Vec<String>>,
) {
  let tags = tags.map(|tags| {
    tags
      .into_iter()
      .filter(|t| {
        !t.is_empty()
          && t.len() <= MAX_NOTIFICATION_TAG_BYTES
          && !t.contains('\0')
      })
      .collect::<Vec<_>>()
  });
  if tags.as_ref().is_some_and(|t| t.is_empty()) {
    return;
  }
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.remove_delivered_notifications(tags.as_deref());
  }
}

/// `Deno.desktop.notifications.cancel(tag)` (laufey API 41).
#[op2(fast)]
fn op_desktop_cancel_notification(state: &mut OpState, #[string] tag: &str) {
  if tag.is_empty()
    || tag.len() > MAX_NOTIFICATION_TAG_BYTES
    || tag.contains('\0')
  {
    return;
  }
  if let Some(api) = state.try_borrow::<Arc<dyn DesktopApi>>() {
    api.cancel_notification(tag);
  }
}

struct Dock {
  api: Arc<dyn DesktopApi>,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for Dock {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"Dock"
  }
}

impl deno_core::Resource for Dock {
  fn name(&self) -> Cow<'_, str> {
    "Dock".into()
  }
}

#[op2]
impl Dock {
  #[constructor]
  fn new(
    state: &OpState,
    scope: &mut v8::PinScope<'_, '_>,
  ) -> Result<v8::Global<v8::Value>, JsErrorBox> {
    let (api, brand, set_event_target_data) =
      class_prerequisites(state, "Dock")?;

    let dock = Dock { api };
    let dock = deno_core::cppgc::make_cppgc_object(scope, dock);
    init_event_target(scope, dock, &brand, &set_event_target_data);
    let dock = dock.cast::<v8::Value>();

    Ok(v8::Global::new(scope, dock))
  }

  // `null` / `undefined` clear the badge, as the d.ts says (a required
  // string turned `null` into the text "null").
  fn set_badge(
    &self,
    #[string] text: Option<String>,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul_opt("the badge text", text.as_deref())?;
    self.api.set_dock_badge(dock_badge_text(text.as_deref()));
    Ok(())
  }

  /// `setProgress(value, mode?)`: `value` 0..1 (clamped; NaN refused),
  /// `null` / `undefined` removes the bar; `mode` is `"normal"` (the
  /// default), `"indeterminate"`, `"error"` or `"paused"`.
  fn set_progress(
    &self,
    value: Option<f64>,
    #[string] mode: Option<String>,
  ) -> Result<(), JsErrorBox> {
    let (value, mode) = dock_progress_args(value, mode.as_deref())?;
    self.api.set_dock_progress(value, mode);
    Ok(())
  }

  #[fast]
  fn bounce(&self, critical: bool) {
    self.api.bounce_dock(critical);
  }

  fn set_menu(
    &self,
    #[serde] menu: Option<Vec<MenuItem>>,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul_in_menu(menu.as_deref().unwrap_or_default())?;
    self.api.set_dock_menu(menu);
    Ok(())
  }

  #[fast]
  fn set_visible(&self, visible: bool) {
    self.api.set_dock_visible(visible);
  }

  /// `"regular"`, `"accessory"` or `"prohibited"` (macOS, laufey API 50);
  /// `false` where there is no activation policy. Switching to regular also
  /// activates the app.
  #[fast]
  fn set_activation_policy(
    &self,
    #[string] policy: &str,
  ) -> Result<bool, JsErrorBox> {
    let Some(code) = activation_policy_code(policy) else {
      return Err(JsErrorBox::type_error(format!(
        "unknown activation policy {policy:?}: \"regular\", \"accessory\" \
         or \"prohibited\""
      )));
    };
    Ok(self.api.set_activation_policy(code))
  }

  /// The app's activation policy, or `null` where there is none.
  #[string]
  fn get_activation_policy(&self) -> Option<String> {
    self
      .api
      .activation_policy()
      .and_then(activation_policy_name)
      .map(str::to_string)
  }
}

/// laufey's `LAUFEY_ACTIVATION_POLICY_*` for a policy name.
fn activation_policy_code(name: &str) -> Option<i32> {
  match name {
    "regular" => Some(0),
    "accessory" => Some(1),
    "prohibited" => Some(2),
    _ => None,
  }
}

fn activation_policy_name(code: i32) -> Option<&'static str> {
  match code {
    0 => Some("regular"),
    1 => Some("accessory"),
    2 => Some("prohibited"),
    _ => None,
  }
}

/// laufey's `LAUFEY_WINDOW_LEVEL_*` for an Electron level name (`null` /
/// `undefined` is "floating", Electron's default).
fn window_level_code(name: Option<&str>) -> Option<i32> {
  match name.unwrap_or("floating") {
    "normal" => Some(0),
    "floating" | "torn-off-menu" | "modal-panel" => Some(1),
    "status" | "main-menu" => Some(2),
    "pop-up-menu" => Some(3),
    "screen-saver" => Some(4),
    _ => None,
  }
}

/// What `Dock.setBadge(text)` hands `DesktopApi::set_dock_badge`: the text,
/// or "" (which clears) for `null` / `undefined`.
fn dock_badge_text(text: Option<&str>) -> &str {
  text.unwrap_or("")
}

/// What `Dock.setProgress(value, mode)` hands
/// `DesktopApi::set_dock_progress`: the value clamped to 0..=1 (`None` for
/// `null` / `undefined`, which removes the bar), the mode ("normal" when
/// left out). NaN and an unknown mode are a `TypeError`.
fn dock_progress_args(
  value: Option<f64>,
  mode: Option<&str>,
) -> Result<(Option<f64>, DockProgressMode), JsErrorBox> {
  let mode = match mode.unwrap_or("normal") {
    "normal" => DockProgressMode::Normal,
    "indeterminate" => DockProgressMode::Indeterminate,
    "error" => DockProgressMode::Error,
    "paused" => DockProgressMode::Paused,
    other => {
      return Err(JsErrorBox::type_error(format!(
        "unknown progress mode {other:?}: \"normal\", \"indeterminate\", \
         \"error\" or \"paused\""
      )));
    }
  };
  match value {
    Some(v) if v.is_nan() => Err(JsErrorBox::type_error(
      "the progress value is NaN: pass a number from 0 to 1, or null",
    )),
    Some(v) => Ok((Some(v.clamp(0.0, 1.0)), mode)),
    None => Ok((None, mode)),
  }
}

struct Tray {
  api: Arc<dyn DesktopApi>,
  tray_id: u32,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for Tray {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"Tray"
  }
}

impl deno_core::Resource for Tray {
  fn name(&self) -> Cow<'_, str> {
    "Tray".into()
  }
}

#[op2]
impl Tray {
  #[constructor]
  fn new(
    state: &OpState,
    scope: &mut v8::PinScope<'_, '_>,
  ) -> Result<v8::Global<v8::Value>, JsErrorBox> {
    let (api, brand, set_event_target_data) =
      class_prerequisites(state, "Tray")?;

    let tray_id = api.create_tray();
    if tray_id == 0 {
      // No icon could be shown (Linux with no tray host, as on stock GNOME,
      // or no appindicator library): refuse instead of a dead Tray.
      // The tray part of the probe only: never the portal, which can take
      // seconds on this (the JavaScript) thread.
      return Err(JsErrorBox::new(
        "NotSupported",
        tray_unavailable_message(
          api.tray_unavailable_reason().as_deref(),
          desktop_hint_allowed(state),
        ),
      ));
    }
    let tray = Tray { api, tray_id };
    let tray = deno_core::cppgc::make_cppgc_object(scope, tray);
    init_event_target(scope, tray, &brand, &set_event_target_data);
    let tray = tray.cast::<v8::Value>();

    Ok(v8::Global::new(scope, tray))
  }

  #[getter]
  fn tray_id(&self) -> u32 {
    self.tray_id
  }

  #[fast]
  fn set_icon(&self, #[buffer] png_bytes: &[u8]) {
    self.api.set_tray_icon(self.tray_id, png_bytes);
  }

  fn set_icon_dark(&self, #[buffer] png_bytes: Option<&[u8]>) {
    self.api.set_tray_icon_dark(self.tray_id, png_bytes);
  }

  fn set_tooltip(
    &self,
    #[string] text: Option<String>,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul_opt("the tooltip", text.as_deref())?;
    self.api.set_tray_tooltip(self.tray_id, text.as_deref());
    Ok(())
  }

  fn set_menu(
    &self,
    #[serde] menu: Option<Vec<MenuItem>>,
  ) -> Result<(), deno_error::JsErrorBox> {
    reject_nul_in_menu(menu.as_deref().unwrap_or_default())?;
    self.api.set_tray_menu(self.tray_id, menu);
    Ok(())
  }

  /// Open the tray's menu at the icon now (laufey API 50); `false` without
  /// a menu or where the OS can't (Linux: the host opens the menu).
  #[fast]
  fn pop_up_menu(&self) -> bool {
    self.api.pop_up_tray_menu(self.tray_id)
  }

  #[serde]
  fn get_bounds(&self) -> Option<TrayBounds> {
    self
      .api
      .get_tray_bounds(self.tray_id)
      .map(|(x, y, width, height)| TrayBounds {
        x,
        y,
        width,
        height,
      })
  }

  // DESKTOP_JS exposes the public `destroy` wrapper that also updates its tray
  // registry. Keep the native primitive on a distinct symbol-backed slot.
  #[fast]
  #[symbol("Deno_privateDesktopTrayDestroy")]
  fn destroy(&self) {
    self.api.destroy_tray(self.tray_id);
  }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TrayBounds {
  x: i32,
  y: i32,
  width: i32,
  height: i32,
}

struct Notification {
  api: Arc<dyn DesktopApi>,
  notification_id: u32,
  title: String,
  body: String,
  icon: String,
  tag: String,
  dir: String,
  lang: String,
  badge: String,
  silent: Option<bool>,
  require_interaction: bool,
  data: v8::Global<v8::Value>,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for Notification {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"Notification"
  }
}

impl deno_core::Resource for Notification {
  fn name(&self) -> Cow<'_, str> {
    "Notification".into()
  }
}

/// The options `new Notification()` normalizes in JS (laufey API 41): the
/// action buttons, and `data` as JSON text for the OS to hand back.
#[derive(Debug, Default, serde::Deserialize)]
struct NotificationExtra {
  #[serde(default)]
  actions: Vec<NotificationActionInfo>,
  data: Option<String>,
}

#[derive(FromV8)]
struct NotificationConstructorOptions {
  body: Option<String>,
  icon: Option<String>,
  tag: Option<String>,
  dir: Option<String>,
  lang: Option<String>,
  badge: Option<String>,
  silent: Option<bool>,
  require_interaction: Option<bool>,
  data: Option<v8::Global<v8::Value>>,
}

#[op2]
impl Notification {
  #[constructor]
  fn new(
    state: &OpState,
    scope: &mut v8::PinScope<'_, '_>,
    #[string] title: String,
    #[scoped] options: Option<NotificationConstructorOptions>,
    #[buffer] icon_bytes: Option<&[u8]>,
    #[serde] extra: Option<NotificationExtra>,
  ) -> Result<v8::Global<v8::Value>, JsErrorBox> {
    let (api, brand, set_event_target_data) =
      class_prerequisites(state, "Notification")?;
    check_desktop_integration(state)?;

    let options = options.unwrap_or(NotificationConstructorOptions {
      body: None,
      icon: None,
      tag: None,
      dir: None,
      lang: None,
      badge: None,
      silent: None,
      require_interaction: None,
      data: None,
    });

    let extra = extra.unwrap_or_default();
    let request = NotificationRequest {
      title: title.clone(),
      body: options.body.clone(),
      icon: icon_bytes.map(|b| b.to_vec()),
      tag: options.tag.clone().filter(|t| !t.is_empty()),
      silent: options.silent,
      require_interaction: options.require_interaction,
      actions: extra.actions,
      data: extra.data,
      schedule_at_ms: None,
    };
    reject_nul_in_notification(&request)?;
    // Out-of-range tags / data show nothing (an "error" event, as for any
    // notification the backend refuses).
    let notification_id = if check_notification_ids(
      request.tag.as_deref(),
      request.data.as_deref(),
    )
    .is_err()
    {
      0
    } else {
      api.show_notification(&request)
    };

    let data = options.data.unwrap_or_else(|| {
      let null: v8::Local<v8::Value> = v8::null(scope).into();
      v8::Global::new(scope, null)
    });

    let notification = Notification {
      api,
      notification_id,
      title,
      body: options.body.unwrap_or_default(),
      icon: options.icon.unwrap_or_default(),
      tag: options.tag.unwrap_or_default(),
      dir: options.dir.unwrap_or_else(|| "auto".to_string()),
      lang: options.lang.unwrap_or_default(),
      badge: options.badge.unwrap_or_default(),
      silent: options.silent,
      require_interaction: options.require_interaction.unwrap_or(false),
      data,
    };
    let notification = deno_core::cppgc::make_cppgc_object(scope, notification);
    init_event_target(scope, notification, &brand, &set_event_target_data);
    let notification = notification.cast::<v8::Value>();

    Ok(v8::Global::new(scope, notification))
  }

  #[getter]
  fn notification_id(&self) -> u32 {
    self.notification_id
  }

  #[getter]
  #[string]
  fn title(&self) -> String {
    self.title.clone()
  }

  #[getter]
  #[string]
  fn body(&self) -> String {
    self.body.clone()
  }

  #[getter]
  #[string]
  fn icon(&self) -> String {
    self.icon.clone()
  }

  #[getter]
  #[string]
  fn tag(&self) -> String {
    self.tag.clone()
  }

  #[getter]
  #[string]
  fn dir(&self) -> String {
    self.dir.clone()
  }

  #[getter]
  #[string]
  fn lang(&self) -> String {
    self.lang.clone()
  }

  #[getter]
  #[string]
  fn badge(&self) -> String {
    self.badge.clone()
  }

  #[getter]
  fn silent<'a>(
    &self,
    scope: &mut v8::PinScope<'a, '_>,
  ) -> v8::Local<'a, v8::Value> {
    match self.silent {
      Some(b) => v8::Boolean::new(scope, b).into(),
      None => v8::null(scope).into(),
    }
  }

  #[fast]
  #[getter]
  fn require_interaction(&self) -> bool {
    self.require_interaction
  }

  #[getter]
  fn data(&self) -> v8::Global<v8::Value> {
    self.data.clone()
  }

  #[fast]
  fn close(&self) {
    if self.notification_id != 0 {
      self.api.close_notification(self.notification_id);
    }
  }
}

deno_core::extension!(
  deno_desktop,
  ops = [
    op_desktop_apply_patch,
    op_desktop_verify_ed25519,
    op_desktop_confirm_update,
    op_desktop_init,
    op_desktop_recv_event,
    op_desktop_take_launch_targets,
    op_desktop_subscribe_launch_events,
    op_desktop_browser_links,
    op_desktop_get_scheme_owner,
    op_desktop_register_scheme,
    op_desktop_passkey_capabilities,
    op_desktop_passkey_request,
    op_desktop_auth_session_capabilities,
    op_desktop_auth_session_start,
    op_desktop_auth_session_cancel,
    op_desktop_run_on_main_thread,
    op_desktop_resolve_bind_call,
    op_desktop_reject_bind_call,
    op_desktop_alert,
    op_desktop_alert_async,
    op_desktop_confirm,
    op_desktop_prompt,
    op_desktop_read_clipboard_text,
    op_desktop_write_clipboard_text,
    op_desktop_clipboard_capabilities,
    op_desktop_read_clipboard_html,
    op_desktop_write_clipboard_html,
    op_desktop_read_clipboard_image,
    op_desktop_write_clipboard_image,
    op_desktop_read_clipboard_formats,
    op_desktop_clipboard_watch,
    op_desktop_start_drag,
    op_desktop_file_dialog_open,
    op_desktop_file_dialog_wait,
    op_desktop_file_dialog_cancel,
    op_desktop_message_box,
    op_desktop_system_capabilities,
    op_desktop_platform_features,
    op_desktop_open_external,
    op_desktop_title_bar_preferences,
    op_desktop_secret_supported,
    op_desktop_secret_request,
    op_desktop_register_shortcut,
    op_desktop_unregister_shortcut,
    op_desktop_unregister_all_shortcuts,
    op_desktop_list_shortcuts,
    op_desktop_canonical_accelerator,
    op_desktop_get_launch_at_login,
    op_desktop_set_launch_at_login,
    op_desktop_devtools_enabled,
    op_desktop_menu_capabilities,
    op_desktop_notification_capabilities,
    op_desktop_schedule_notification,
    op_desktop_list_scheduled_notifications,
    op_desktop_cancel_notification,
    op_desktop_list_delivered_notifications,
    op_desktop_remove_delivered_notifications,
    op_desktop_share,
    op_desktop_set_user_activity,
    op_desktop_next_user_activity,
    op_desktop_send_error_report,
    op_desktop_request_notification_permission,
    op_desktop_query_notification_permission,
    op_desktop_screens,
    op_desktop_window_order,
    op_desktop_pointer,
    op_desktop_window_capabilities,
    op_desktop_is_app_active,
    op_desktop_get_accessibility_settings,
    op_desktop_native_tree_commit,
    op_desktop_tray_capabilities,
    op_desktop_window_level_code,
    op_desktop_speak,
    op_desktop_stop_speaking,
    op_desktop_speech_voices,
    op_desktop_speech_recognition_start,
    op_desktop_speech_recognition_stop,
    op_desktop_speech_recognition_locales,
    op_desktop_quit,
    op_desktop_answer_quit_request,
    op_desktop_quit_request_pending,
    op_desktop_set_quit_on_last_window_closed,
    op_desktop_close_reply,
    op_desktop_set_will_navigate,
    op_desktop_answer_will_navigate,
    op_desktop_set_app_menu,
    op_desktop_menu_snapshot,
  ],
  objects = [BrowserWindow, Dock, Tray, Notification],
);

#[cfg(test)]
mod tests {
  use deno_core::serde_json;
  use deno_core::serde_json::json;

  #[test]
  fn tray_unavailable_message_carries_the_reason() {
    use super::tray_unavailable_message;
    // Linux with no tray host: the backend's tray reason is the error's.
    let reason = "no tray host (StatusNotifierWatcher) on this session; some \
                  desktops need an extension (XDG_CURRENT_DESKTOP=GNOME; \
                  GNOME shows tray icons only with the AppIndicator \
                  extension enabled)";
    assert_eq!(
      tray_unavailable_message(Some(reason), true),
      format!("Tray icons are not available here: {reason}")
    );
    // Without env access no desktop is named: neutral wording.
    let message = tray_unavailable_message(Some(reason), false);
    assert_eq!(
      message,
      "Tray icons are not available here: no tray host \
       (StatusNotifierWatcher) on this session; some desktops need an \
       extension"
    );
    assert!(!message.contains("GNOME"));
    // No reason (an older backend): still a clear refusal.
    assert_eq!(
      tray_unavailable_message(None, true),
      "Tray icons are not available here"
    );
  }

  #[test]
  fn desktop_hint_is_redacted_without_env_access() {
    use super::redact_desktop_hint;
    use super::strip_desktop_hint;
    let mut features = json!({
      "os": "linux",
      "desktopHint": "sway",
      "trayReason": null,
      "notificationReason": "no notification server: nothing owns \
        org.freedesktop.Notifications on the session bus \
        (XDG_CURRENT_DESKTOP=sway)",
    });
    redact_desktop_hint(&mut features);
    assert_eq!(features["desktopHint"], serde_json::Value::Null);
    assert_eq!(features["trayReason"], serde_json::Value::Null);
    assert!(!features.to_string().contains("sway"));
    assert_eq!(strip_desktop_hint("a (XDG_CURRENT_DESKTOP=KDE)"), "a");
    assert_eq!(strip_desktop_hint("no hint"), "no hint");
    assert_eq!(strip_desktop_hint("cut (XDG_CURRENT_DESKTOP=x"), "cut");
    // A `)` inside the desktop's name hides nothing after it.
    assert_eq!(
      strip_desktop_hint("a (XDG_CURRENT_DESKTOP=K)leak:GNOME; GNOME advice)"),
      "a"
    );
    let mut features = json!({
      "desktopHint": "x)y",
      "trayReason": "no tray host (StatusNotifierWatcher) on this session; \
        some desktops need an extension (XDG_CURRENT_DESKTOP=x)y)",
    });
    redact_desktop_hint(&mut features);
    assert!(!features.to_string().contains("y)"));
  }

  #[test]
  fn kwallet_is_redacted_without_env_access() {
    use super::NEUTRAL_COOKIE_ENCRYPTION_WAIT;
    use super::redact_desktop_hint;
    let mut features = json!({
      "desktopHint": "KDE",
      "kwallet": "closed",
      "cookieEncryption": "os",
      "cookieEncryptionWait": "the cookie store uses KWallet here, and its \
        wallet is closed: a request for its key is never answered",
    });
    redact_desktop_hint(&mut features);
    assert_eq!(features["kwallet"], serde_json::Value::Null);
    assert_eq!(
      features["cookieEncryptionWait"],
      NEUTRAL_COOKIE_ENCRYPTION_WAIT
    );
    assert_eq!(features["cookieEncryption"], "os");
    // No value names KWallet or KDE (the `kwallet` key itself stays).
    for value in features.as_object().unwrap().values() {
      let text = value.to_string().to_ascii_lowercase();
      assert!(!text.contains("kwallet") && !text.contains("kde"), "{text}");
    }
    // kwalletd's own wording is neutral too.
    let mut features = json!({
      "kwallet": "not-running",
      "cookieEncryptionWait": "the cookie store uses KWallet here, and \
        kwalletd is not running: a request for its key may never be answered",
    });
    redact_desktop_hint(&mut features);
    assert_eq!(
      features["cookieEncryptionWait"],
      NEUTRAL_COOKIE_ENCRYPTION_WAIT
    );
    // A Secret Service reason names no desktop: kept; no wait stays null.
    let secret = "the Secret Service's default keyring is locked and no one \
      can answer its unlock prompt in this unknown session";
    let mut features = json!({
      "kwallet": null,
      "cookieEncryptionWait": secret,
    });
    redact_desktop_hint(&mut features);
    assert_eq!(features["kwallet"], serde_json::Value::Null);
    assert_eq!(features["cookieEncryptionWait"], secret);
    let mut features = json!({ "cookieEncryptionWait": null });
    redact_desktop_hint(&mut features);
    assert_eq!(features["cookieEncryptionWait"], serde_json::Value::Null);
    assert!(features.get("kwallet").is_none());
  }

  /// An op state with `--allow-sys` (unscoped) or no permission at all,
  /// and the given baked capabilities (none when `None`).
  fn baked_capability_state(
    allow_sys: bool,
    baked: Option<super::DesktopBakedCapabilities>,
  ) -> deno_core::OpState {
    use std::sync::Arc;

    use deno_permissions::Permissions;
    use deno_permissions::PermissionsContainer;
    use deno_permissions::PermissionsOptions;
    use deno_permissions::RuntimePermissionDescriptorParser;

    let parser =
      RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_sys: allow_sys.then(Vec::new),
        ..Default::default()
      },
    )
    .unwrap();
    let mut state = deno_core::OpState::new(None);
    state.put(PermissionsContainer::new(Arc::new(parser), perms));
    if let Some(baked) = baked {
      state.put(baked);
    }
    state
  }

  #[test]
  fn baked_capability_names_map_to_flags() {
    use super::DesktopBakedCapabilities;
    let (caps, unknown) = DesktopBakedCapabilities::from_names([
      "secureStore",
      "later",
      "systemStats",
    ]);
    assert_eq!(
      caps,
      DesktopBakedCapabilities {
        secure_store: true,
        system_stats: true,
      }
    );
    assert_eq!(unknown, vec!["later"]);
    let (caps, unknown) = DesktopBakedCapabilities::from_names(["secureStore"]);
    assert!(caps.secure_store && !caps.system_stats);
    assert!(unknown.is_empty());
    // Names are exact: no case folding.
    let (caps, unknown) = DesktopBakedCapabilities::from_names(["securestore"]);
    assert_eq!(caps, DesktopBakedCapabilities::default());
    assert_eq!(unknown, vec!["securestore"]);
  }

  #[test]
  fn secure_store_gate_takes_the_baked_capability_or_allow_sys() {
    use deno_error::JsErrorClass;

    use super::DesktopBakedCapabilities;
    use super::check_secure_store;
    let secure_store = DesktopBakedCapabilities {
      secure_store: true,
      ..Default::default()
    };
    let other = DesktopBakedCapabilities {
      system_stats: true,
      ..Default::default()
    };
    // Baked, without --allow-sys.
    assert!(
      check_secure_store(&baked_capability_state(false, Some(secure_store)))
        .is_ok()
    );
    // --allow-sys alone (packaging that bakes nothing).
    assert!(check_secure_store(&baked_capability_state(true, None)).is_ok());
    assert!(
      check_secure_store(&baked_capability_state(true, Some(other))).is_ok()
    );
    // Neither: the permission error class, naming both fixes.
    for state in [
      baked_capability_state(false, None),
      baked_capability_state(false, Some(other)),
    ] {
      let err = check_secure_store(&state).unwrap_err();
      assert_eq!(err.get_class(), "NotCapable");
      let message = err.get_message();
      assert!(
        message.contains("desktop.capabilities.secureStore"),
        "{message}"
      );
      assert!(message.contains("--allow-sys"), "{message}");
    }
  }

  #[test]
  fn an_unshown_dialog_is_not_supported() {
    use deno_error::JsErrorClass;
    let err = super::dialog_unsupported_error("prompt()");
    assert_eq!(err.get_class(), "NotSupported");
    assert!(err.get_message().contains("prompt() can't be shown here"));
  }

  use super::AUTH_SESSION_NOT_SUPPORTED_MESSAGE;
  use super::AuthSessionCapabilitiesInfo;
  use super::AuthSessionOutcome;
  use super::BrowserWindow;
  use super::DesktopEvent;
  use super::DesktopValue;
  use super::MenuItem;
  use super::PASSKEY_NOT_SUPPORTED_ENVELOPE;
  use super::PasskeyCapabilitiesInfo;
  use super::PendingBindResponses;
  use super::PermissionState;
  use super::Tray;
  use super::dock_badge_text;
  use super::dylib_magic_ok;
  use super::permission_state_to_web_string;
  use super::register_bind_call;
  use super::verify_ed25519_b64;

  // These tests pin the wire format that the DESKTOP_JS event-loop
  // IIFE consumes. Changing any of these shapes is a breaking change
  // for in-renderer event listeners — the assertions below should
  // fail if you change a field name or remove a `#[serde(rename_all =
  // "camelCase")]` so you find out at test time, not at runtime in the
  // packaged app.

  #[test]
  #[allow(clippy::disallowed_methods, reason = "test fixtures on disk")]
  fn drag_out_needs_read_permission_for_every_path() {
    use std::sync::Arc;

    use deno_permissions::Permissions;
    use deno_permissions::PermissionsContainer;
    use deno_permissions::PermissionsOptions;
    use deno_permissions::RuntimePermissionDescriptorParser;

    let tmp = tempfile::tempdir().unwrap();
    let allowed = tmp.path().join("allowed");
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(allowed.join("a.txt"), "a").unwrap();
    std::fs::write(other.join("b.txt"), "b").unwrap();
    let parser =
      RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![allowed.to_string_lossy().into_owned()]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut state = deno_core::OpState::new(None);
    state.put(PermissionsContainer::new(Arc::new(parser), perms));
    let path = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
    assert!(
      super::check_drag_read_permission(&state, &[path(allowed.join("a.txt"))])
        .is_ok()
    );
    // One unreadable path refuses the whole drag.
    assert!(
      super::check_drag_read_permission(
        &state,
        &[path(allowed.join("a.txt")), path(other.join("b.txt"))]
      )
      .is_err()
    );
  }

  #[test]
  fn js_wrapped_desktop_methods_use_private_symbols() {
    for (object, methods) in [
      (
        BrowserWindow::DECL,
        &["Deno_privateDesktopBind", "Deno_privateDesktopUnbind"][..],
      ),
      (Tray::DECL, &["Deno_privateDesktopTrayDestroy"][..]),
    ] {
      for name in methods {
        let method = object
          .methods
          .iter()
          .find(|method| method.name == *name)
          .unwrap_or_else(|| panic!("missing method {name}"));
        assert!(
          method.symbol_for,
          "{name} must not share a string property with its DESKTOP_JS wrapper"
        );
        let _ = method.fast_fn();
      }
    }

    for (object, public_names) in [
      (BrowserWindow::DECL, &["bind", "unbind"][..]),
      (Tray::DECL, &["destroy"][..]),
    ] {
      for name in public_names {
        assert!(
          object.methods.iter().all(|method| method.name != *name),
          "native method must not collide with the public {name} wrapper"
        );
      }
    }
  }

  #[test]
  fn menu_item_wire_shape_new_fields_are_optional() {
    // Pre-existing callers only pass label/enabled (+ optional id and
    // accelerator); checked/icon/tooltip must default rather than error.
    let item: MenuItem = serde_json::from_value(json!({
      "item": { "label": "Save", "enabled": true }
    }))
    .unwrap();
    match item {
      MenuItem::Item {
        checked,
        icon,
        tooltip,
        ..
      } => {
        assert!(!checked);
        assert!(icon.is_none());
        assert!(tooltip.is_none());
      }
      _ => panic!("expected Item"),
    }

    let item: MenuItem = serde_json::from_value(json!({
      "item": {
        "label": "Mute",
        "enabled": true,
        "checked": true,
        "icon": [0x89, 0x50, 0x4E, 0x47],
        "tooltip": "Silence notifications",
      }
    }))
    .unwrap();
    match item {
      MenuItem::Item {
        checked,
        icon,
        tooltip,
        ..
      } => {
        assert!(checked);
        assert_eq!(icon.as_deref(), Some(&[0x89u8, 0x50, 0x4E, 0x47][..]));
        assert_eq!(tooltip.as_deref(), Some("Silence notifications"));
      }
      _ => panic!("expected Item"),
    }
  }

  #[test]
  fn app_menu_click_wire_shape() {
    let v = serde_json::to_value(DesktopEvent::AppMenuClick {
      window_id: 7,
      id: "file.quit".to_string(),
    })
    .unwrap();
    assert_eq!(
      v,
      json!({
        "kind": "appMenuClick",
        "windowId": 7,
        "id": "file.quit",
      })
    );
  }

  #[test]
  fn will_navigate_wire_shape() {
    let v = serde_json::to_value(DesktopEvent::WillNavigate {
      window_id: 2,
      request_id: 9,
      url: "https://example.com/".to_string(),
      initiator: Some("myapp://app/".to_string()),
      navigation_kind: "link".to_string(),
    })
    .unwrap();
    assert_eq!(
      v,
      json!({
        "kind": "willNavigate",
        "windowId": 2,
        "requestId": 9,
        "url": "https://example.com/",
        "initiator": "myapp://app/",
        "navigationKind": "link",
      })
    );
    // No initiator: the key is left out (the event's detail has none).
    let v = serde_json::to_value(DesktopEvent::WillNavigate {
      window_id: 2,
      request_id: 10,
      url: "myapp://app/next".to_string(),
      initiator: None,
      navigation_kind: "script".to_string(),
    })
    .unwrap();
    assert!(v.get("initiator").is_none());
    assert_eq!(v["kind"], "willNavigate");
  }

  #[test]
  fn application_menu_click_wire_shape() {
    let v = serde_json::to_value(DesktopEvent::ApplicationMenuClick {
      window_id: 3,
      id: "file.open-recent".to_string(),
    })
    .unwrap();
    assert_eq!(
      v,
      json!({
        "kind": "applicationMenuClick",
        "windowId": 3,
        "id": "file.open-recent",
      })
    );
  }

  #[test]
  fn keyboard_event_camelcases_and_keeps_type() {
    let v = serde_json::to_value(DesktopEvent::KeyboardEvent {
      window_id: 1,
      r#type: "keydown".to_string(),
      key: "a".to_string(),
      code: "KeyA".to_string(),
      shift: true,
      control: false,
      alt: false,
      meta: true,
      repeat: false,
    })
    .unwrap();
    // `type` (a Rust keyword, written `r#type`) must serialize as
    // `"type"` — the renderer reads it as `e.type` per Web spec.
    assert_eq!(v["type"], "keydown");
    assert_eq!(v["kind"], "keyboardEvent");
    assert_eq!(v["windowId"], 1);
    assert_eq!(v["shift"], true);
    assert_eq!(v["meta"], true);
  }

  #[test]
  fn mouse_click_uses_client_xy() {
    let v = serde_json::to_value(DesktopEvent::MouseClick {
      window_id: 1,
      state: "released".to_string(),
      button: 0,
      client_x: 10.5,
      client_y: 20.25,
      shift: false,
      control: false,
      alt: false,
      meta: false,
      click_count: 1,
    })
    .unwrap();
    assert_eq!(v["kind"], "mouseClick");
    // The renderer reads `e.clientX` / `e.clientY` per the Web spec.
    // Snake-case names here would silently break the JS side.
    assert_eq!(v["clientX"], 10.5);
    assert_eq!(v["clientY"], 20.25);
    assert_eq!(v["clickCount"], 1);
  }

  #[test]
  fn window_resize_wire_shape() {
    let v = serde_json::to_value(DesktopEvent::WindowResize {
      window_id: 1,
      width: 800,
      height: 600,
    })
    .unwrap();
    assert_eq!(
      v,
      json!({
        "kind": "windowResize",
        "windowId": 1,
        "width": 800,
        "height": 600,
      })
    );
  }

  #[test]
  fn window_state_and_display_wire_shapes() {
    let v = serde_json::to_value(DesktopEvent::WindowState {
      window_id: 3,
      state: super::WindowStateInfo {
        maximized: true,
        minimized: false,
        fullscreen: false,
      },
      previous: super::WindowStateInfo::default(),
    })
    .unwrap();
    assert_eq!(
      v,
      json!({
        "kind": "windowState",
        "windowId": 3,
        "state": { "maximized": true, "minimized": false, "fullscreen": false },
        "previous": { "maximized": false, "minimized": false, "fullscreen": false },
      })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::DisplayChanged).unwrap(),
      json!({ "kind": "displayChanged" })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::PlatformFeaturesChanged).unwrap(),
      json!({ "kind": "platformFeaturesChanged" })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::QuitRequested { session_end: true })
        .unwrap(),
      json!({ "kind": "quitRequested", "sessionEnd": true })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::TitleBarPreferencesChanged).unwrap(),
      json!({ "kind": "titleBarPreferencesChanged" })
    );
    // laufey API 47: the secure store's answers.
    let wire =
      |o| serde_json::to_value(super::SecretResultInfo::from(o)).unwrap();
    assert_eq!(
      wire(super::SecretOutcome::Ok(Some("s".into()))),
      json!({ "status": "ok", "value": "s", "reason": null })
    );
    assert_eq!(
      wire(super::SecretOutcome::Ok(None)),
      json!({ "status": "ok", "value": null, "reason": null })
    );
    assert_eq!(
      wire(super::SecretOutcome::Unavailable("locked".into())),
      json!({ "status": "unavailable", "value": null, "reason": "locked" })
    );
    assert_eq!(
      wire(super::SecretOutcome::Unsupported),
      json!({ "status": "unsupported", "value": null, "reason": null })
    );
  }

  #[test]
  fn screen_and_capabilities_wire_shapes() {
    let screen = super::ScreenInfo {
      id: 69734272,
      bounds: super::DesktopRect {
        x: 0,
        y: 0,
        width: 1440,
        height: 900,
      },
      work_area: super::DesktopRect {
        x: 0,
        y: 25,
        width: 1440,
        height: 875,
      },
      scale_factor: 2.0,
      is_primary: true,
    };
    assert_eq!(
      serde_json::to_value(screen).unwrap(),
      json!({
        "id": 69734272,
        "bounds": { "x": 0, "y": 0, "width": 1440, "height": 900 },
        "workArea": { "x": 0, "y": 25, "width": 1440, "height": 875 },
        "scaleFactor": 2.0,
        "isPrimary": true,
      })
    );
    let caps = serde_json::to_value(super::WindowCapabilitiesInfo {
      state: true,
      tabbed: true,
      window_button_position: true,
      ..Default::default()
    })
    .unwrap();
    let keys: Vec<&str> = caps
      .as_object()
      .unwrap()
      .keys()
      .map(|k| k.as_str())
      .collect();
    for key in [
      "state",
      "stateEvents",
      "sizeConstraints",
      "screens",
      "displayEvents",
      "titleBarHidden",
      "titleBarHiddenInset",
      "windowButtonPosition",
      "mica",
      "acrylic",
      "tabbed",
      "vibrancy",
      "normalBounds",
      "keepAlive",
      "setPosition",
    ] {
      assert!(keys.contains(&key), "missing {key}");
    }
    assert_eq!(caps["tabbed"], json!(true));
    assert_eq!(caps["mica"], json!(false));
    // laufey API 60: off unless the backend reports them.
    assert_eq!(caps["windowOrder"], json!(false));
    assert_eq!(caps["pointer"], json!(false));
    assert_eq!(
      serde_json::to_value(super::PointerInfo {
        x: -3,
        y: 40,
        buttons: 5,
        window_id: None,
      })
      .unwrap(),
      json!({ "x": -3, "y": 40, "buttons": 5, "windowId": null })
    );
    assert_eq!(
      serde_json::to_value(super::PointerInfo {
        window_id: Some(7),
        ..Default::default()
      })
      .unwrap()["windowId"],
      json!(7)
    );
  }

  fn rect(x: i32, y: i32, width: i32, height: i32) -> super::DesktopRect {
    super::DesktopRect {
      x,
      y,
      width,
      height,
    }
  }

  fn screen(
    id: i64,
    work: super::DesktopRect,
    primary: bool,
  ) -> super::ScreenInfo {
    super::ScreenInfo {
      id,
      bounds: work,
      work_area: work,
      scale_factor: 1.0,
      is_primary: primary,
    }
  }

  #[test]
  fn normal_chrome_keeps_the_frame_seen_while_normal() {
    let cache = std::cell::Cell::new(None);
    let normal = super::WindowStateInfo::default();
    let maximized = super::WindowStateInfo {
      maximized: true,
      ..Default::default()
    };
    // Maximized before anything was seen: the current frame is all there is.
    assert_eq!(
      super::normal_chrome((800, 600), (800, 600), &maximized, &cache),
      (0, 0)
    );
    assert_eq!(cache.get(), None);
    // Normal: the frame is recorded.
    assert_eq!(
      super::normal_chrome((650, 454), (640, 426), &normal, &cache),
      (10, 28)
    );
    // Maximized under a window manager that drops the borders: the
    // recorded frame wins, so the restored bounds aren't undersized.
    assert_eq!(
      super::normal_chrome((1280, 1024), (1280, 1024), &maximized, &cache),
      (10, 28)
    );
    // Normal again with another frame: re-recorded.
    assert_eq!(
      super::normal_chrome((640, 452), (640, 424), &normal, &cache),
      (0, 28)
    );
  }

  #[test]
  fn ensure_on_screen_keeps_reachable_windows() {
    use super::ensure_on_screen;
    let screens = [
      screen(1, rect(0, 25, 1440, 875), true),
      screen(2, rect(1440, 0, 1920, 1080), false),
    ];
    // Fully on a screen, on the secondary, straddling both.
    for r in [
      rect(100, 100, 800, 600),
      rect(2000, 100, 800, 600),
      rect(1200, 100, 800, 600),
    ] {
      assert_eq!(ensure_on_screen(r, &screens), r);
    }
    // Mostly off-screen but a 64x32 corner is still inside: left alone.
    let r = rect(-736, 25 + 875 - 32, 800, 600);
    assert_eq!(ensure_on_screen(r, &screens), r);
    // No screens known: nothing to check against.
    let r = rect(-5000, -5000, 10, 10);
    assert_eq!(ensure_on_screen(r, &[]), r);
  }

  #[test]
  fn ensure_on_screen_moves_windows_from_a_missing_monitor() {
    use super::ensure_on_screen;
    // The saved bounds were on a monitor to the right that is gone.
    let screens = [screen(1, rect(0, 25, 1440, 875), true)];
    let moved = ensure_on_screen(rect(2000, 100, 800, 600), &screens);
    assert_eq!(moved, rect(320, 162, 800, 600));
    // Only a sliver (less than 64x32) shows: moved too.
    let moved = ensure_on_screen(rect(1400, 100, 800, 600), &screens);
    assert_eq!(moved, rect(320, 162, 800, 600));
    // Bigger than the work area: shrunk to fit.
    let moved = ensure_on_screen(rect(-4000, 0, 3000, 2000), &screens);
    assert_eq!(moved, rect(0, 25, 1440, 875));
    // The primary screen is the target even when it is not first.
    let screens = [
      screen(2, rect(-1920, 0, 1920, 1080), false),
      screen(1, rect(0, 0, 1000, 1000), true),
    ];
    let moved = ensure_on_screen(rect(5000, 5000, 200, 100), &screens);
    assert_eq!(moved, rect(400, 450, 200, 100));
  }

  #[test]
  fn pending_closes_answer_once() {
    use super::CloseDecision;
    use super::CloseTimeout;
    use super::PendingCloses;
    let t0 = std::time::Instant::now();
    let after = |secs: u64| t0 + std::time::Duration::from_secs(secs);
    let p = PendingCloses::default();
    // Not canceled: close.
    p.begin_at(1, t0);
    assert_eq!(p.reply(1, false), CloseDecision::Close);
    // Answered already: the timeout does nothing.
    assert_eq!(p.reply(1, false), CloseDecision::Ignore);
    // Canceled: keep, and the timeout must not close it later.
    let token = p.begin_at(2, t0);
    assert_eq!(p.reply(2, true), CloseDecision::Keep);
    assert_eq!(p.check_timeout_at(2, token, after(5)), CloseTimeout::Ignore);
    // Never answered: the timeout closes it, not before.
    let token = p.begin_at(3, t0);
    assert_eq!(
      p.check_timeout_at(3, token, after(2)),
      CloseTimeout::Wait(std::time::Duration::from_secs(3))
    );
    assert_eq!(p.check_timeout_at(3, token, after(5)), CloseTimeout::Close);
    assert_eq!(p.reply(3, false), CloseDecision::Ignore);
    // A stale timer from an earlier request leaves a newer one pending.
    let old = p.begin_at(4, t0);
    assert_eq!(p.reply(4, true), CloseDecision::Keep);
    let new = p.begin_at(4, t0);
    assert_eq!(p.check_timeout_at(4, old, after(5)), CloseTimeout::Ignore);
    assert_eq!(p.check_timeout_at(4, new, after(5)), CloseTimeout::Close);
    // close() settles a pending request.
    let token = p.begin_at(5, t0);
    p.forget(5);
    assert_eq!(p.check_timeout_at(5, token, after(5)), CloseTimeout::Ignore);
    assert_eq!(p.reply(5, false), CloseDecision::Ignore);
    assert_eq!(
      super::CLOSE_REPLY_TIMEOUT,
      std::time::Duration::from_secs(5)
    );
  }

  #[test]
  fn pending_closes_do_not_count_sync_dialog_time() {
    use super::CloseDecision;
    use super::CloseTimeout;
    use super::PendingCloses;
    let t0 = std::time::Instant::now();
    let after = |secs: u64| t0 + std::time::Duration::from_secs(secs);
    let p = PendingCloses::default();
    // A close listener that asks `confirm("Discard changes?")` 1 s in, and
    // the user takes 30 s to answer: the window must not close under the
    // open dialog (it used to close at 5 s).
    let token = p.begin_at(1, t0);
    p.dialog_began_at(after(1));
    assert!(matches!(
      p.check_timeout_at(1, token, after(5)),
      CloseTimeout::Wait(_)
    ));
    assert!(matches!(
      p.check_timeout_at(1, token, after(30)),
      CloseTimeout::Wait(_)
    ));
    p.dialog_ended_at(after(31));
    // 1 s before the dialog counted; 4 s are left after it.
    assert_eq!(
      p.check_timeout_at(1, token, after(31)),
      CloseTimeout::Wait(std::time::Duration::from_secs(4))
    );
    // The listener answers right after the dialog: kept.
    assert_eq!(p.reply(1, true), CloseDecision::Keep);
    // A listener that never answers still closes, 5 s of counted time after
    // its request (here: 2 s, a 10 s dialog, 3 s).
    let token = p.begin_at(2, after(40));
    p.dialog_began_at(after(42));
    p.dialog_ended_at(after(52));
    assert!(matches!(
      p.check_timeout_at(2, token, after(54)),
      CloseTimeout::Wait(_)
    ));
    assert_eq!(p.check_timeout_at(2, token, after(55)), CloseTimeout::Close);
    // Nested dialogs pause until the outermost ends.
    let token = p.begin_at(3, after(60));
    p.dialog_began_at(after(60));
    p.dialog_began_at(after(61));
    p.dialog_ended_at(after(62));
    assert!(matches!(
      p.check_timeout_at(3, token, after(70)),
      CloseTimeout::Wait(_)
    ));
    p.dialog_ended_at(after(70));
    assert_eq!(p.check_timeout_at(3, token, after(75)), CloseTimeout::Close);
  }

  #[test]
  fn initial_window_reveal_rules() {
    use super::RevealTrigger::*;
    use super::should_reveal_initial_window as reveal;
    // The default: revealed once, by whichever comes first.
    assert!(reveal(FirstLoad, true, false, false));
    assert!(reveal(Fallback, true, false, false));
    assert!(!reveal(Fallback, true, false, true));
    assert!(!reveal(FirstLoad, true, false, true));
    // A tray-only app (showOnFirstLoad: false): never, not even by the
    // 10 s fallback.
    assert!(!reveal(FirstLoad, false, false, false));
    assert!(!reveal(Fallback, false, false, false));
    // The app hid / showed / closed it before the first load: it owns its
    // visibility.
    assert!(!reveal(FirstLoad, true, true, false));
    assert!(!reveal(Fallback, true, true, false));
  }

  #[test]
  fn dock_reopen_camelcase_payload() {
    let v = serde_json::to_value(DesktopEvent::DockReopen {
      has_visible_windows: true,
    })
    .unwrap();
    assert_eq!(v["kind"], "dockReopen");
    assert_eq!(v["hasVisibleWindows"], true);
    // The snake_case variant must NOT exist — DESKTOP_JS reads the
    // camelCased name.
    assert!(v.get("has_visible_windows").is_none());
  }

  #[test]
  fn runtime_error_omits_stack_when_none() {
    let with_stack = serde_json::to_value(DesktopEvent::RuntimeError {
      message: "boom".to_string(),
      stack: Some("at foo".to_string()),
    })
    .unwrap();
    assert_eq!(with_stack["message"], "boom");
    assert_eq!(with_stack["stack"], "at foo");

    let no_stack = serde_json::to_value(DesktopEvent::RuntimeError {
      message: "boom".to_string(),
      stack: None,
    })
    .unwrap();
    // None should serialize as JSON null (not be omitted), matching
    // what the JS handler currently expects.
    assert_eq!(no_stack["stack"], serde_json::Value::Null);
  }

  #[test]
  fn notification_variants_share_field_name() {
    // All four notification variants must use the same `notificationId`
    // key so the JS handler can route by `kind` alone.
    for ev in [
      DesktopEvent::NotificationShow {
        notification_id: 42,
      },
      DesktopEvent::NotificationClick {
        notification_id: 42,
      },
      DesktopEvent::NotificationClose {
        notification_id: 42,
      },
      DesktopEvent::NotificationError {
        notification_id: 42,
      },
    ] {
      let v = serde_json::to_value(&ev).unwrap();
      assert_eq!(v["notificationId"], 42, "for variant {ev:?}");
    }
  }

  // --- Every remaining DesktopEvent variant gets a kind pin ---

  #[test]
  fn tray_event_carries_its_detail_in_camel_case() {
    // DESKTOP_JS reads these names for the TrayMouseEvent (laufey API 50).
    let v = serde_json::to_value(DesktopEvent::TrayEvent {
      tray_id: 3,
      event: "contextmenu",
      button: "right",
      shift: true,
      ctrl: false,
      alt: true,
      meta: false,
      x: Some(10),
      y: None,
    })
    .unwrap();
    assert_eq!(v["kind"], "trayEvent");
    assert_eq!(v["event"], "contextmenu");
    assert_eq!(v["trayId"], 3);
    assert_eq!(v["button"], "right");
    assert_eq!(v["shift"], true);
    assert_eq!(v["alt"], true);
    assert_eq!(v["x"], 10);
    assert!(v["y"].is_null());
  }

  #[test]
  fn window_levels_and_activation_policies_map_to_laufey() {
    use super::activation_policy_code;
    use super::activation_policy_name;
    use super::window_level_code;
    // Electron's names -> LAUFEY_WINDOW_LEVEL_*; no name is "floating".
    assert_eq!(window_level_code(None), Some(1));
    assert_eq!(window_level_code(Some("normal")), Some(0));
    assert_eq!(window_level_code(Some("floating")), Some(1));
    assert_eq!(window_level_code(Some("status")), Some(2));
    assert_eq!(window_level_code(Some("pop-up-menu")), Some(3));
    assert_eq!(window_level_code(Some("screen-saver")), Some(4));
    assert_eq!(window_level_code(Some("dock")), None);
    for name in ["regular", "accessory", "prohibited"] {
      let code = activation_policy_code(name).unwrap();
      assert_eq!(activation_policy_name(code), Some(name));
    }
    assert_eq!(activation_policy_code("Accessory"), None);
    assert_eq!(activation_policy_name(7), None);
  }

  fn kind_of(ev: DesktopEvent) -> String {
    serde_json::to_value(ev).unwrap()["kind"]
      .as_str()
      .expect("kind must be a string")
      .to_string()
  }

  #[test]
  fn every_variant_has_camelcase_kind() {
    // The kind discriminator is what DESKTOP_JS switches on. A
    // misspelled or accidentally renamed variant would make its events
    // silently no-op in the renderer. Pin every kind name.
    assert_eq!(
      kind_of(DesktopEvent::AppMenuClick {
        window_id: 0,
        id: "".into()
      }),
      "appMenuClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::ApplicationMenuClick {
        window_id: 0,
        id: "".into()
      }),
      "applicationMenuClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::WebView {
        web_view_id: 0,
        event: "closed".into(),
        detail: "{}".into(),
      }),
      "webView"
    );
    assert_eq!(
      kind_of(DesktopEvent::WillNavigate {
        window_id: 0,
        request_id: 0,
        url: "".into(),
        initiator: None,
        navigation_kind: "other".into(),
      }),
      "willNavigate"
    );
    assert_eq!(
      kind_of(DesktopEvent::WebAuthnRequest {
        request_id: 0,
        json: "{}".into(),
      }),
      "webAuthnRequest"
    );
    assert_eq!(
      kind_of(DesktopEvent::WebAuthnCancel { request_id: 0 }),
      "webAuthnCancel"
    );
    assert_eq!(
      kind_of(DesktopEvent::Autofill {
        event_id: 0,
        json: "{}".into(),
      }),
      "autofill"
    );
    assert_eq!(
      kind_of(DesktopEvent::FedcmRequest {
        request_id: 0,
        json: "{}".into(),
      }),
      "fedcmRequest"
    );
    assert_eq!(
      kind_of(DesktopEvent::FedcmCancel { request_id: 0 }),
      "fedcmCancel"
    );
    assert_eq!(
      kind_of(DesktopEvent::ContextMenuClick {
        window_id: 0,
        id: "".into()
      }),
      "contextMenuClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::KeyboardEvent {
        window_id: 0,
        r#type: "".into(),
        key: "".into(),
        code: "".into(),
        shift: false,
        control: false,
        alt: false,
        meta: false,
        repeat: false,
      }),
      "keyboardEvent"
    );
    assert_eq!(
      kind_of(DesktopEvent::BindCall {
        window_id: 0,
        name: "".into(),
        args: vec![],
        call_id: 0,
        origin: String::new(),
      }),
      "bindCall"
    );
    assert_eq!(
      kind_of(DesktopEvent::MouseClick {
        window_id: 0,
        state: "".into(),
        button: 0,
        client_x: 0.0,
        client_y: 0.0,
        shift: false,
        control: false,
        alt: false,
        meta: false,
        click_count: 0,
      }),
      "mouseClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::MouseMove {
        window_id: 0,
        client_x: 0.0,
        client_y: 0.0,
        shift: false,
        control: false,
        alt: false,
        meta: false,
      }),
      "mouseMove"
    );
    assert_eq!(
      kind_of(DesktopEvent::Wheel {
        window_id: 0,
        delta_x: 0.0,
        delta_y: 0.0,
        delta_mode: 0,
        client_x: 0.0,
        client_y: 0.0,
        shift: false,
        control: false,
        alt: false,
        meta: false,
      }),
      "wheel"
    );
    assert_eq!(
      kind_of(DesktopEvent::CursorEnterLeave {
        window_id: 0,
        entered: false,
        client_x: 0.0,
        client_y: 0.0,
        shift: false,
        control: false,
        alt: false,
        meta: false,
      }),
      "cursorEnterLeave"
    );
    assert_eq!(
      kind_of(DesktopEvent::FocusChanged {
        window_id: 0,
        focused: false
      }),
      "focusChanged"
    );
    assert_eq!(
      kind_of(DesktopEvent::WindowResize {
        window_id: 0,
        width: 0,
        height: 0
      }),
      "windowResize"
    );
    assert_eq!(
      kind_of(DesktopEvent::WindowMove {
        window_id: 0,
        x: 0,
        y: 0
      }),
      "windowMove"
    );
    assert_eq!(kind_of(DesktopEvent::PageLoad { window_id: 0 }), "pageLoad");
    assert_eq!(
      kind_of(DesktopEvent::CloseRequested { window_id: 0 }),
      "closeRequested"
    );
    assert_eq!(
      kind_of(DesktopEvent::RuntimeError {
        message: "".into(),
        stack: None
      }),
      "runtimeError"
    );
    assert_eq!(
      kind_of(DesktopEvent::DockMenuClick { id: "".into() }),
      "dockMenuClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::DockReopen {
        has_visible_windows: false
      }),
      "dockReopen"
    );
    assert_eq!(kind_of(DesktopEvent::TrayClick { tray_id: 0 }), "trayClick");
    assert_eq!(
      kind_of(DesktopEvent::TrayEvent {
        tray_id: 0,
        event: "click",
        button: "left",
        shift: false,
        ctrl: false,
        alt: false,
        meta: false,
        x: None,
        y: None,
      }),
      "trayEvent"
    );
    assert_eq!(
      kind_of(DesktopEvent::TrayDoubleClick { tray_id: 0 }),
      "trayDoubleClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::TrayMenuClick {
        tray_id: 0,
        id: "".into()
      }),
      "trayMenuClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::NotificationShow { notification_id: 0 }),
      "notificationShow"
    );
    assert_eq!(
      kind_of(DesktopEvent::NotificationClick { notification_id: 0 }),
      "notificationClick"
    );
    assert_eq!(
      kind_of(DesktopEvent::NotificationClose { notification_id: 0 }),
      "notificationClose"
    );
    assert_eq!(
      kind_of(DesktopEvent::NotificationError { notification_id: 0 }),
      "notificationError"
    );
    assert_eq!(kind_of(DesktopEvent::OpenUrl { url: "".into() }), "openUrl");
    assert_eq!(
      kind_of(DesktopEvent::OpenFile { path: "".into() }),
      "openFile"
    );
    assert_eq!(
      kind_of(DesktopEvent::SecondInstance {
        args: vec![],
        cwd: "".into(),
        urls: vec![],
        files: vec![],
      }),
      "secondInstance"
    );
  }

  #[test]
  fn launch_event_payloads() {
    let v = serde_json::to_value(DesktopEvent::SecondInstance {
      args: vec!["acme://x".into(), "--flag".into()],
      cwd: "/home/me".into(),
      urls: vec!["acme://x".into()],
      files: vec![],
    })
    .unwrap();
    assert_eq!(
      v,
      json!({
        "kind": "secondInstance",
        "args": ["acme://x", "--flag"],
        "cwd": "/home/me",
        "urls": ["acme://x"],
        "files": [],
      })
    );
    let v = serde_json::to_value(DesktopEvent::OpenFile {
      path: "/a b".into(),
    })
    .unwrap();
    assert_eq!(v, json!({ "kind": "openFile", "path": "/a b" }));
  }

  fn inbox_with_channel(
    launch_urls: Vec<String>,
    launch_files: Vec<String>,
  ) -> (super::DesktopLaunchInbox, super::DesktopEventReceiver) {
    let (tx, rx) = super::create_desktop_event_channel();
    (
      super::DesktopLaunchInbox::new(tx.0, launch_urls, launch_files),
      rx,
    )
  }

  #[test]
  fn launch_inbox_browser_links_flag() {
    let (inbox, _rx) = inbox_with_channel(vec![], vec![]);
    assert!(!inbox.browser_links());
    inbox.set_browser_links(true);
    assert!(inbox.browser_links());
    // A clone (the handlers' copy) sees the same flag.
    let clone = inbox.clone();
    assert!(clone.browser_links());
    inbox.set_browser_links(false);
    assert!(!clone.browser_links());
    // Reading it leaves the launch snapshot in place.
    let (inbox, _rx) =
      inbox_with_channel(vec!["https://a.test/".into()], vec![]);
    inbox.set_browser_links(true);
    assert!(inbox.browser_links());
    assert_eq!(inbox.take_launch_targets().urls, vec!["https://a.test/"]);
  }

  fn drain(rx: &mut super::DesktopEventReceiver) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(ev) = rx.0.try_recv() {
      out.push(serde_json::to_value(ev).unwrap().to_string());
    }
    out
  }

  #[test]
  fn launch_inbox_buffers_until_subscribed() {
    let (inbox, mut rx) = inbox_with_channel(vec![], vec![]);
    // Nothing listens yet: held, not sent.
    inbox.open_url("acme://cold".into());
    inbox.open_file("/tmp/a.txt".into());
    inbox.second_instance(
      vec!["acme://2".into()],
      "/".into(),
      vec!["acme://2".into()],
      vec![],
    );
    assert!(drain(&mut rx).is_empty());

    // Subscribing to one kind drains only that kind, oldest first.
    inbox.open_url("acme://cold2".into());
    let pending = inbox.subscribe("openurl");
    assert_eq!(
      pending
        .into_iter()
        .map(|e| serde_json::to_value(e).unwrap()["url"].clone())
        .collect::<Vec<_>>(),
      vec![json!("acme://cold"), json!("acme://cold2")]
    );
    // A second subscription gets nothing again.
    assert!(inbox.subscribe("openurl").is_empty());
    // Later URLs go straight into the channel; files still wait.
    inbox.open_url("acme://warm".into());
    inbox.open_file("/tmp/b.txt".into());
    let sent = drain(&mut rx);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("acme://warm"), "{sent:?}");

    let files = inbox.subscribe("openfile");
    assert_eq!(files.len(), 2);
    let second = inbox.subscribe("secondinstance");
    assert_eq!(second.len(), 1);
    inbox.second_instance(vec![], "/".into(), vec![], vec![]);
    assert_eq!(drain(&mut rx).len(), 1);
    // Unknown types subscribe to nothing.
    assert!(inbox.subscribe("click").is_empty());
  }

  #[test]
  fn launch_inbox_holds_jump_list_tasks_until_the_dock_listens() {
    let (inbox, mut rx) = inbox_with_channel(vec![], vec![]);
    inbox.dock_menu_click("cold".into());
    inbox.dock_menu_click("early".into());
    assert!(drain(&mut rx).is_empty());
    // Other kinds don't take them.
    assert!(inbox.subscribe("secondinstance").is_empty());
    assert!(inbox.take_launch_targets().urls.is_empty());
    let pending = inbox.subscribe("dockmenuclick");
    assert_eq!(
      pending
        .into_iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect::<Vec<_>>(),
      vec![
        json!({ "kind": "dockMenuClick", "id": "cold" }),
        json!({ "kind": "dockMenuClick", "id": "early" }),
      ]
    );
    assert!(inbox.subscribe("dockmenuclick").is_empty());
    inbox.dock_menu_click("warm".into());
    let sent = drain(&mut rx);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("\"warm\""), "{sent:?}");
  }

  #[test]
  fn launch_snapshot_takes_argv_and_unclaimed_deliveries_once() {
    let (inbox, mut rx) =
      inbox_with_channel(vec!["acme://argv".into()], vec!["/argv/file".into()]);
    inbox.open_url("acme://early".into());
    inbox.open_file("/early/file".into());
    let snapshot = inbox.take_launch_targets();
    assert_eq!(
      snapshot,
      super::LaunchTargetsSnapshot {
        urls: vec!["acme://argv".into(), "acme://early".into()],
        files: vec!["/argv/file".into(), "/early/file".into()],
        notifications: vec![],
      }
    );
    // Taken once: the snapshot never repeats, and what it took is not
    // delivered again as an event.
    assert_eq!(
      inbox.take_launch_targets(),
      super::LaunchTargetsSnapshot::default()
    );
    assert!(inbox.subscribe("openurl").is_empty());
    assert!(inbox.subscribe("openfile").is_empty());
    // A URL after the snapshot and before any listener is an event.
    let (inbox, _rx2) = inbox_with_channel(vec![], vec![]);
    let _ = inbox.take_launch_targets();
    inbox.open_url("acme://late".into());
    assert_eq!(inbox.subscribe("openurl").len(), 1);
    assert!(drain(&mut rx).is_empty());
  }

  #[test]
  fn notification_responses_go_through_the_launch_inbox() {
    // The click that launched the app: held, then in the snapshot.
    let (inbox, mut rx) = inbox_with_channel(vec![], vec![]);
    inbox.notification_response(
      "launch-tag".into(),
      Some("open".into()),
      Some("{\"n\":1}".into()),
      true,
    );
    assert!(drain(&mut rx).is_empty());
    let snapshot = inbox.take_launch_targets();
    assert_eq!(
      snapshot.notifications,
      vec![super::NotificationResponseInfo {
        tag: "launch-tag".into(),
        action: Some("open".into()),
        data: Some("{\"n\":1}".into()),
        launch: true,
      }]
    );
    // Not before a listener: held, then handed to the first one.
    inbox.notification_response("later".into(), None, None, false);
    assert!(drain(&mut rx).is_empty());
    let pending = inbox.subscribe("notificationresponse");
    assert_eq!(pending.len(), 1);
    assert_eq!(
      serde_json::to_value(&pending[0]).unwrap(),
      json!({
        "kind": "notificationResponse",
        "tag": "later",
        "action": null,
        "data": null,
        "launch": false,
      })
    );
    // Once JS listens, straight into the channel.
    inbox.notification_response("warm".into(), None, None, false);
    let sent = drain(&mut rx);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("warm"), "{sent:?}");
    // A response that arrives before the snapshot, with a listener absent,
    // is part of the snapshot, not an event.
    let (inbox, mut rx) = inbox_with_channel(vec![], vec![]);
    inbox.notification_response("early".into(), None, None, true);
    assert_eq!(inbox.take_launch_targets().notifications.len(), 1);
    assert!(inbox.subscribe("notificationresponse").is_empty());
    assert!(drain(&mut rx).is_empty());
  }

  #[test]
  fn oversized_notification_responses_are_dropped() {
    let (inbox, mut rx) = inbox_with_channel(vec![], vec![]);
    let _ = inbox.subscribe("notificationresponse");
    inbox.notification_response("t".repeat(257), None, None, false);
    inbox.notification_response(
      "t".into(),
      None,
      Some("d".repeat(4097)),
      false,
    );
    inbox.notification_response(
      "t".into(),
      Some("a".repeat(1025)),
      None,
      false,
    );
    assert!(drain(&mut rx).is_empty());
    // At the limits: delivered.
    inbox.notification_response(
      "t".repeat(256),
      Some("a".repeat(1024)),
      Some("d".repeat(4096)),
      false,
    );
    assert_eq!(drain(&mut rx).len(), 1);
  }

  #[test]
  fn menu_notification_wire_format() {
    assert_eq!(
      serde_json::to_value(DesktopEvent::ContextMenuClose { window_id: 3 })
        .unwrap(),
      json!({ "kind": "contextMenuClose", "windowId": 3 })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::NotificationAction {
        notification_id: 7,
        action: "reply".into(),
      })
      .unwrap(),
      json!({ "kind": "notificationAction", "notificationId": 7, "action": "reply" })
    );
    assert_eq!(
      serde_json::to_value(super::MenuCapabilitiesInfo {
        accelerators: true,
        context_closed: true,
        ..Default::default()
      })
      .unwrap(),
      json!({
        "appMenu": false,
        "accelerators": true,
        "contextMenu": false,
        "contextClosed": true,
        "icons": false,
        "tooltips": false,
        "destructive": false,
        "snapshot": false,
        "dockMenu": false,
        "jumpList": false,
      })
    );
    assert_eq!(
      serde_json::to_value(super::NotificationCapabilitiesInfo {
        schedule: true,
        cold_start: true,
        ..Default::default()
      })
      .unwrap(),
      json!({
        "show": false,
        "schedule": true,
        "schedulePersists": false,
        "actions": false,
        "clicks": false,
        "coldStart": true,
        "delivered": false,
      })
    );
    assert_eq!(
      serde_json::to_value(super::ScheduledNotificationInfo {
        tag: "t".into(),
        title: "T".into(),
        body: "".into(),
        at: 1700000000123,
        data: None,
        actions: vec![super::NotificationActionInfo {
          action: "a".into(),
          title: "A".into(),
        }],
      })
      .unwrap(),
      json!({
        "tag": "t",
        "title": "T",
        "body": "",
        "at": 1700000000123i64,
        "data": null,
        "actions": [{ "action": "a", "title": "A" }],
      })
    );
    let opts: super::NotificationScheduleOptions =
      serde_json::from_value(json!({
        "title": "T",
        "tag": "x",
        "at": 1700000000123.0,
        "actions": [{ "action": "a", "title": "A" }],
        "data": "{}",
        "requireInteraction": true,
      }))
      .unwrap();
    assert_eq!(opts.tag, "x");
    assert_eq!(opts.at, 1700000000123.0);
    assert_eq!(opts.actions.len(), 1);
    assert_eq!(opts.require_interaction, Some(true));
    assert!(super::check_notification_ids(Some("ok"), Some("{}")).is_ok());
    assert!(super::check_notification_ids(Some(""), None).is_err());
    assert!(
      super::check_notification_ids(
        None,
        Some(&"x".repeat(super::MAX_NOTIFICATION_DATA_BYTES + 1))
      )
      .is_err()
    );
    assert!(
      super::check_notification_ids(
        Some(&"t".repeat(super::MAX_NOTIFICATION_TAG_BYTES + 1)),
        None
      )
      .is_err()
    );
  }

  #[test]
  fn launch_inbox_is_bounded() {
    let (inbox, _rx) = inbox_with_channel(vec![], vec![]);
    for i in 0..(super::MAX_PENDING_LAUNCH_EVENTS + 3) {
      inbox.open_url(format!("acme://{i}"));
    }
    let pending = inbox.subscribe("openurl");
    assert_eq!(pending.len(), super::MAX_PENDING_LAUNCH_EVENTS);
    // The oldest were dropped.
    assert_eq!(
      serde_json::to_value(&pending[0]).unwrap()["url"],
      "acme://3"
    );
  }

  // --- BindCall.args round-trip ---

  #[test]
  fn bind_call_args_passes_through_arbitrary_values() {
    // BindCall carries `Vec<DesktopValue>` as `args`. We must serialize
    // it transparently (not nested under "args.value" or with a Some()
    // wrapper) so the renderer sees exactly what was passed.
    let ev = DesktopEvent::BindCall {
      window_id: 1,
      name: "greet".into(),
      args: vec![DesktopValue::Dict(vec![
        ("name".into(), DesktopValue::String("ada".into())),
        ("n".into(), DesktopValue::Int(42)),
      ])],
      call_id: 7,
      origin: "myapp://app".into(),
    };
    let v = serde_json::to_value(&ev).unwrap();
    assert_eq!(v["args"][0]["name"], "ada");
    assert_eq!(v["args"][0]["n"], 42);
    assert_eq!(v["callId"], 7);
    assert_eq!(v["windowId"], 1);
    assert_eq!(v["origin"], "myapp://app");
  }

  #[test]
  fn bindings_answer_only_the_documents_they_trust() {
    use super::BindOrigins;
    use super::bind_call_allowed;
    let trusted = vec![
      "myapp://app".to_string(),
      "http://localhost:5173".to_string(),
    ];
    // The app's own origins.
    for origin in ["myapp://app", "http://localhost:5173"] {
      assert!(bind_call_allowed(origin, &trusted, &BindOrigins::App));
    }
    // A page the main frame navigated to, an opaque document, another
    // host on the app's scheme, a different port, no origin at all.
    for origin in [
      "https://evil.example",
      "null",
      "myapp://other",
      "http://localhost:5174",
      "MYAPP://APP",
      "",
    ] {
      assert!(
        !bind_call_allowed(origin, &trusted, &BindOrigins::App),
        "{origin:?}"
      );
    }
    // Opted in.
    let list = BindOrigins::List(vec!["https://idp.example".to_string()]);
    assert!(bind_call_allowed("https://idp.example", &trusted, &list));
    assert!(!bind_call_allowed("https://evil.example", &trusted, &list));
    assert!(!bind_call_allowed("", &trusted, &list));
    assert!(bind_call_allowed(
      "https://evil.example",
      &trusted,
      &BindOrigins::Any
    ));
    assert!(bind_call_allowed("null", &[], &BindOrigins::Any));
    assert!(bind_call_allowed("", &[], &BindOrigins::Any));
  }

  #[test]
  fn bind_origins_are_serialized_like_the_browser() {
    use super::BindOrigins;
    use super::serialize_bind_origin;
    for (input, want) in [
      ("https://Example.COM", Some("https://example.com")),
      ("https://example.com:443", Some("https://example.com")),
      ("http://127.0.0.1:5173", Some("http://127.0.0.1:5173")),
      ("myapp://app", Some("myapp://app")),
      ("null", Some("null")),
      ("https://example.com/", None),
      ("https://example.com/path", None),
      ("https://example.com?x", None),
      ("https://u:p@example.com", None),
      ("not a url", None),
      ("", None),
    ] {
      assert_eq!(serialize_bind_origin(input).as_deref(), want, "{input:?}");
    }
    assert_eq!(BindOrigins::from_spec("").unwrap(), BindOrigins::App);
    assert_eq!(BindOrigins::from_spec("*").unwrap(), BindOrigins::Any);
    assert_eq!(
      BindOrigins::from_spec("HTTPS://IDP.example:443\nnull").unwrap(),
      BindOrigins::List(vec!["https://idp.example".into(), "null".into()])
    );
    for bad in ["x", "https://x/", "https://x\n", "*\nhttps://x"] {
      assert!(BindOrigins::from_spec(bad).is_err(), "{bad:?}");
    }
    let too_many = vec!["https://x"; 65].join("\n");
    assert!(BindOrigins::from_spec(&too_many).is_err());
  }

  #[tokio::test]
  async fn desktop_values_become_own_data_properties() {
    use deno_core::ToV8;
    use deno_core::v8;
    let mut runtime = deno_core::JsRuntime::new(Default::default());
    runtime
      .execute_script(
        "setup",
        "globalThis.hits = 0;\n\
         for (const proto of [Object.prototype, Array.prototype]) {\n\
           Object.defineProperty(proto, proto === Object.prototype ? 'x' : '0', {\n\
             set() { globalThis.hits++; }, configurable: true,\n\
           });\n\
         }",
      )
      .unwrap();
    let value = DesktopValue::Dict(vec![
      (
        "__proto__".into(),
        DesktopValue::Dict(vec![("polluted".into(), DesktopValue::Bool(true))]),
      ),
      ("x".into(), DesktopValue::Int(1)),
      (
        "list".into(),
        DesktopValue::List(vec![DesktopValue::Int(7)]),
      ),
    ]);
    {
      deno_core::scope!(scope, &mut runtime);
      let v = value.to_v8(scope).unwrap();
      let global = scope.get_current_context().global(scope);
      let key = v8::String::new(scope, "value").unwrap();
      global.set(scope, key.into(), v);
    }
    let out = runtime
      .execute_script(
        "check",
        "JSON.stringify([hits, Object.getPrototypeOf(value) === Object.prototype, \
         Object.hasOwn(value, '__proto__'), value.__proto__ === Object.prototype, \
         value.polluted, Object.hasOwn(value, 'x'), value.x, \
         Object.hasOwn(value.list, '0'), value.list[0], value.list.length])",
      )
      .unwrap();
    deno_core::scope!(scope, &mut runtime);
    let out = v8::Local::new(scope, out).to_rust_string_lossy(scope);
    // No setter ran, the prototype is untouched and `__proto__` is an own
    // data property like any other key.
    assert_eq!(out, "[0,true,true,false,null,true,1,true,7,1]");
  }

  #[test]
  fn desktop_value_binary_serializes_as_bytes() {
    // `Binary` must reach serde as `serialize_bytes` — serde_v8 turns that
    // into a `Uint8Array` on the JS side, which is what lets bindings carry
    // binary data (denoland/deno#36498). serde_cbor-style formats would show
    // this directly; through serde_json, serialize_bytes lands as an array
    // of numbers rather than an error or an objectified map.
    let j =
      serde_json::to_value(DesktopValue::Binary(vec![1, 2, 3, 255])).unwrap();
    assert_eq!(j, json!([1, 2, 3, 255]));
  }

  #[test]
  fn desktop_value_json_roundtrip_and_binary_deserialize() {
    // Non-binary values keep plain JSON semantics in both directions.
    let v = DesktopValue::Dict(vec![
      ("ok".into(), DesktopValue::Bool(true)),
      ("n".into(), DesktopValue::Int(42)),
      ("f".into(), DesktopValue::Double(1.5)),
      (
        "list".into(),
        DesktopValue::List(vec![
          DesktopValue::Null,
          DesktopValue::String("hi".into()),
        ]),
      ),
    ]);
    let j = serde_json::to_value(&v).unwrap();
    assert_eq!(
      j,
      json!({"ok": true, "n": 42, "f": 1.5, "list": [null, "hi"]})
    );
    let back: DesktopValue = serde_json::from_value(j).unwrap();
    assert_eq!(back, v);

    // Integers outside i32 degrade to Double (laufey's Int is i32-wide).
    let big: DesktopValue =
      serde_json::from_value(json!(5_000_000_000_i64)).unwrap();
    assert_eq!(big, DesktopValue::Double(5_000_000_000.0));

    // A deserializer that produces bytes (serde_v8 for Uint8Array /
    // ArrayBuffer views) must map to Binary, not error like
    // serde_json::Value's visitor did (denoland/deno#36498).
    struct Bytes(Vec<u8>);
    impl<'de> serde::Deserializer<'de> for Bytes {
      type Error = serde_json::Error;
      fn deserialize_any<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
      ) -> Result<V::Value, Self::Error> {
        visitor.visit_byte_buf(self.0)
      }
      serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes
        byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct enum identifier ignored_any
      }
    }
    let bin: DesktopValue =
      serde::Deserialize::deserialize(Bytes(vec![9, 8, 7])).unwrap();
    assert_eq!(bin, DesktopValue::Binary(vec![9, 8, 7]));
  }

  #[test]
  fn desktop_value_rejects_nesting_past_the_depth_limit() {
    // The visitor recurses per level, so an unbounded value — a cyclic
    // object returned from a binding handler is the realistic source —
    // would run the runtime thread out of stack. It must surface an error
    // to the caller instead.
    //
    // Built as a `Value` rather than parsed from text: serde_json's own
    // parser has a recursion limit that would fire first and mask the
    // guard under test. `from_value` applies no limit of its own.
    fn nest_lists(depth: usize) -> serde_json::Value {
      let mut v = json!(1);
      for _ in 0..depth {
        v = serde_json::Value::Array(vec![v]);
      }
      v
    }

    let err =
      serde_json::from_value::<DesktopValue>(nest_lists(super::MAX_DEPTH + 1))
        .unwrap_err();
    assert!(
      err.to_string().contains("nested deeper than"),
      "expected the depth guard to reject, got: {err}"
    );

    // Nesting within the limit still deserializes, so the guard isn't
    // simply rejecting anything structured.
    serde_json::from_value::<DesktopValue>(nest_lists(super::MAX_DEPTH))
      .expect("nesting within the limit must still deserialize");
  }

  #[test]
  fn desktop_value_depth_limit_counts_maps_too() {
    // `visit_map` carries its own guard; a value nested through objects
    // rather than arrays must be bounded the same way.
    let mut v = json!(1);
    for _ in 0..super::MAX_DEPTH + 1 {
      let mut obj = serde_json::Map::new();
      obj.insert("a".to_string(), v);
      v = serde_json::Value::Object(obj);
    }
    let err = serde_json::from_value::<DesktopValue>(v).unwrap_err();
    assert!(
      err.to_string().contains("nested deeper than"),
      "expected the depth guard to reject, got: {err}"
    );
  }

  // --- error dialog single-flight ---

  #[test]
  fn error_dialog_flag_is_single_flight_and_panic_safe() {
    use std::sync::atomic::Ordering;

    use super::ERROR_DIALOG_SHOWING;
    use super::ErrorDialogGuard;

    // One test, not two: `ERROR_DIALOG_SHOWING` is a process-global static
    // and cargo runs tests on parallel threads within one binary, so two
    // tests asserting on exact `swap` results would interleave and flake.
    // Anything else added here has to join this test rather than sit
    // alongside it.
    ERROR_DIALOG_SHOWING.store(false, Ordering::SeqCst);

    // First caller takes the slot; everyone arriving while it's held is
    // turned away rather than parking another thread in a modal dialog.
    assert!(!ERROR_DIALOG_SHOWING.swap(true, Ordering::SeqCst));
    assert!(ERROR_DIALOG_SHOWING.swap(true, Ordering::SeqCst));
    assert!(ERROR_DIALOG_SHOWING.swap(true, Ordering::SeqCst));

    // Dropping the guard frees the slot for the next error.
    {
      let _guard = ErrorDialogGuard;
    }
    assert!(
      !ERROR_DIALOG_SHOWING.load(Ordering::SeqCst),
      "the guard must clear the flag on the normal path"
    );

    // And it clears it while unwinding too. A plain `store` after the call
    // would leave the flag stuck at `true` if `DesktopApi::alert` panicked,
    // suppressing every later error dialog for the life of the process.
    ERROR_DIALOG_SHOWING.store(false, Ordering::SeqCst);
    let panicked = std::panic::catch_unwind(|| {
      let _guard = ErrorDialogGuard;
      assert!(!ERROR_DIALOG_SHOWING.swap(true, Ordering::SeqCst));
      panic!("backend blew up mid-dialog");
    });
    assert!(
      panicked.is_err(),
      "the panic must propagate, not be swallowed"
    );
    assert!(
      !ERROR_DIALOG_SHOWING.load(Ordering::SeqCst),
      "the flag must be clear again so later errors can still show a dialog"
    );

    ERROR_DIALOG_SHOWING.store(false, Ordering::SeqCst);
  }

  // --- permission_state_to_web_string ---

  #[test]
  fn permission_state_strings_match_web_api() {
    // These exact strings are surfaced to JS via `Notification.permission`
    // and `navigator.permissions.query(...).state`. The Web Permissions
    // API specifies "granted" / "denied" / "prompt" verbatim; renaming
    // any of them silently breaks feature detection in user code.
    assert_eq!(
      permission_state_to_web_string(PermissionState::Granted),
      "granted"
    );
    assert_eq!(
      permission_state_to_web_string(PermissionState::Denied),
      "denied"
    );
    assert_eq!(
      permission_state_to_web_string(PermissionState::Prompt),
      "prompt"
    );
    // "unsupported" is wef-specific (the spec has no such state); DESKTOP_JS
    // maps it to a TypeError throw from requestPermission.
    assert_eq!(
      permission_state_to_web_string(PermissionState::Unsupported),
      "unsupported"
    );
  }

  // --- dylib_magic_ok ---

  #[test]
  fn dylib_magic_accepts_native_formats() {
    // 32/64-bit Mach-O, both endians.
    assert!(dylib_magic_ok(&[0xFE, 0xED, 0xFA, 0xCE]));
    assert!(dylib_magic_ok(&[0xFE, 0xED, 0xFA, 0xCF]));
    assert!(dylib_magic_ok(&[0xCE, 0xFA, 0xED, 0xFE]));
    assert!(dylib_magic_ok(&[0xCF, 0xFA, 0xED, 0xFE]));
    // Fat Mach-O (universal binary).
    assert!(dylib_magic_ok(&[0xCA, 0xFE, 0xBA, 0xBE]));
    assert!(dylib_magic_ok(&[0xCA, 0xFE, 0xBA, 0xBF]));
    // ELF (Linux).
    assert!(dylib_magic_ok(&[0x7F, b'E', b'L', b'F']));
    // PE/COFF (Windows): starts with "MZ".
    assert!(dylib_magic_ok(b"MZ\x90\x00rest_of_pe_header"));
  }

  #[test]
  fn dylib_magic_rejects_non_binaries() {
    // Plain text — what a malformed bspatch result might decode to.
    assert!(!dylib_magic_ok(b"not a dylib"));
    // Empty / too short.
    assert!(!dylib_magic_ok(b""));
    assert!(!dylib_magic_ok(b"M"));
    assert!(!dylib_magic_ok(b"MZ"));
    assert!(!dylib_magic_ok(b"MZ\x90"));
    // Random gibberish.
    assert!(!dylib_magic_ok(&[0xDE, 0xAD, 0xBE, 0xEF]));
    // The wrapper check is the last line of defence — failure here means
    // we'd write garbage as the staged dylib.
  }

  // --- op_desktop_apply_patch (denext, DENEXT.md item 433) ---

  struct PatchFixture {
    _tmp: tempfile::TempDir,
    dylib: std::path::PathBuf,
    record: std::path::PathBuf,
    patch: Vec<u8>,
    target: Vec<u8>,
  }

  #[allow(clippy::disallowed_methods, reason = "test fixtures on disk")]
  fn patch_fixture() -> PatchFixture {
    let tmp = tempfile::tempdir().unwrap();
    let dylib = tmp.path().join("libdenort.so");
    let source = b"\x7fELF the running runtime".to_vec();
    std::fs::write(&dylib, &source).unwrap();
    let target = b"\x7fELF the next runtime, longer".to_vec();
    let mut patch = Vec::new();
    qbsdiff::Bsdiff::new(&source, &target)
      .compare(std::io::Cursor::new(&mut patch))
      .unwrap();
    let record = tmp.path().join("state").join("pending.sha256");
    PatchFixture {
      _tmp: tmp,
      dylib,
      record,
      patch,
      target,
    }
  }

  fn patch_permissions(
    allow_ffi: bool,
    allow_write: bool,
  ) -> deno_permissions::PermissionsContainer {
    use deno_permissions::Permissions;
    use deno_permissions::PermissionsContainer;
    use deno_permissions::PermissionsOptions;
    use deno_permissions::RuntimePermissionDescriptorParser;
    let parser =
      RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_ffi: allow_ffi.then(Vec::new),
        allow_write: allow_write.then(Vec::new),
        ..Default::default()
      },
    )
    .unwrap();
    PermissionsContainer::new(std::sync::Arc::new(parser), perms)
  }

  /// 2026-11-01T00:00:00Z: "now" for the patch tests.
  const PATCH_NOW: i64 = 1_793_491_200;

  fn manifest_payload(patch: &[u8], target: &[u8]) -> serde_json::Value {
    use super::sha256_hex;
    serde_json::json!({
      "app": "com.example.app",
      "version": "1.1.0",
      "expiresAt": "2026-12-01T00:00:00Z",
      "sequence": 10,
      "patches": { "1.0.0": {
        "name": "p.bsdiff",
        "sha256": sha256_hex(patch),
        "targetSha256": sha256_hex(target),
      } },
    })
  }

  fn sign_payload(
    sk: &ed25519_dalek::SigningKey,
    payload: &serde_json::Value,
  ) -> (String, String) {
    use ed25519_dalek::Signer;
    let signed = payload.to_string();
    let sig = b64(&sk.sign(signed.as_bytes()).to_bytes());
    (signed, sig)
  }

  fn signed_manifest(
    sk: &ed25519_dalek::SigningKey,
    patch: &[u8],
  ) -> (String, String) {
    let f = patch_fixture();
    sign_payload(sk, &manifest_payload(patch, &f.target))
  }

  fn update_state(
    f: &PatchFixture,
    key: Option<String>,
  ) -> super::AutoUpdateState {
    super::AutoUpdateState {
      dylib_path: f.dylib.clone(),
      app_version: Some("1.0.0".into()),
      rolled_back: false,
      public_key: key,
      app_id: Some("com.example.app".into()),
    }
  }

  #[test]
  #[allow(clippy::disallowed_methods, reason = "test fixtures on disk")]
  fn apply_patch_needs_ffi_and_write_and_a_baked_key() {
    use deno_error::JsErrorClass;

    use super::AutoUpdateState;
    use super::apply_desktop_patch;
    use super::pending_update_matches_record;
    use super::pending_update_path;
    let f = patch_fixture();
    let (sk, vk) = keypair_from_seed(&[7u8; 32]);
    let (signed, sig) = signed_manifest(&sk, &f.patch);
    let key = Some(b64(&vk.to_bytes()));
    let state = update_state(&f, key.clone());
    let record = |_: &std::path::Path| Some(f.record.clone());
    let run = |perms: &deno_permissions::PermissionsContainer,
               state: &AutoUpdateState,
               signed: &str,
               sig: &str| {
      apply_desktop_patch(
        Some(perms),
        Some(state),
        &f.patch,
        signed,
        sig,
        record,
        PATCH_NOW,
      )
    };
    let update = pending_update_path(&f.dylib);
    // No --allow-ffi, or ffi without write access to the library: NotCapable,
    // before anything is read or written.
    for perms in [
      patch_permissions(false, false),
      patch_permissions(false, true),
      patch_permissions(true, false),
    ] {
      let err = run(&perms, &state, &signed, &sig).unwrap_err();
      assert_eq!(err.get_class(), "NotCapable", "{err}");
    }
    assert!(
      apply_desktop_patch(
        None,
        Some(&state),
        &f.patch,
        &signed,
        &sig,
        record,
        PATCH_NOW
      )
      .is_err()
    );
    let perms = patch_permissions(true, true);
    // No key baked into the app: refused, whatever the caller signed.
    let err = run(&perms, &update_state(&f, None), &signed, &sig).unwrap_err();
    assert!(
      err.to_string().contains("desktop.release.publicKey"),
      "{err}"
    );
    // Signed by another key (one the caller picked): refused.
    let (other, _) = keypair_from_seed(&[8u8; 32]);
    let (signed_other, sig_other) = signed_manifest(&other, &f.patch);
    let err = run(&perms, &state, &signed_other, &sig_other).unwrap_err();
    assert!(err.to_string().contains("signature"), "{err}");
    // The signed SHA-256 names other bytes: refused.
    let (signed_wrong, sig_wrong) = signed_manifest(&sk, b"other patch");
    let err = run(&perms, &state, &signed_wrong, &sig_wrong).unwrap_err();
    assert!(err.to_string().contains("mismatch"), "{err}");
    assert!(!update.exists(), "nothing staged by a refused patch");
    assert!(!f.record.exists());
    // Everything in order: staged, and recorded where the next launch looks.
    assert_eq!(run(&perms, &state, &signed, &sig).unwrap(), update);
    #[allow(clippy::disallowed_methods, reason = "test fixtures on disk")]
    let staged = std::fs::read(&update).unwrap();
    assert_eq!(staged, f.target);
    assert!(pending_update_matches_record(&update, Some(&f.record)));
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      #[allow(clippy::disallowed_methods, reason = "test fixtures on disk")]
      let mode = std::fs::metadata(&f.record).unwrap().permissions().mode();
      assert_eq!(mode & 0o777, 0o600);
    }
  }

  // A signed manifest is bound to its app, expires, carries a sequence the
  // install records and never accepts lower, offers only a newer version, and
  // names the patched library's SHA-256.
  #[test]
  #[allow(clippy::disallowed_methods, reason = "test fixtures on disk")]
  fn apply_patch_checks_the_manifest() {
    use super::apply_desktop_patch;
    use super::pending_update_path;
    let f = patch_fixture();
    let (sk, vk) = keypair_from_seed(&[7u8; 32]);
    let state = update_state(&f, Some(b64(&vk.to_bytes())));
    let perms = patch_permissions(true, true);
    let run = |payload: &serde_json::Value, now: i64| {
      let (signed, sig) = sign_payload(&sk, payload);
      apply_desktop_patch(
        Some(&perms),
        Some(&state),
        &f.patch,
        &signed,
        &sig,
        |_: &std::path::Path| Some(f.record.clone()),
        now,
      )
    };
    let good = manifest_payload(&f.patch, &f.target);
    let with = |key: &str, value: serde_json::Value| {
      let mut p = good.clone();
      if value.is_null() {
        p.as_object_mut().unwrap().remove(key);
      } else {
        p[key] = value;
      }
      p
    };
    let refused = |payload: serde_json::Value, now: i64, why: &str| {
      let err = run(&payload, now).unwrap_err().to_string();
      assert!(err.contains(why), "{why}: {err}");
    };
    refused(
      with("app", "com.other.app".into()),
      PATCH_NOW,
      "not for this app",
    );
    refused(
      with("app", serde_json::Value::Null),
      PATCH_NOW,
      "not for this app",
    );
    refused(good.clone(), 1_796_083_200, "expired");
    refused(
      with("expiresAt", serde_json::Value::Null),
      PATCH_NOW,
      "expiresAt",
    );
    refused(with("expiresAt", "tomorrow".into()), PATCH_NOW, "RFC 3339");
    refused(
      with("sequence", serde_json::Value::Null),
      PATCH_NOW,
      "sequence",
    );
    refused(with("version", "1.0.0".into()), PATCH_NOW, "not newer");
    refused(with("version", "0.9.0".into()), PATCH_NOW, "not newer");
    let mut no_target = good.clone();
    no_target["patches"]["1.0.0"]
      .as_object_mut()
      .unwrap()
      .remove("targetSha256");
    refused(no_target, PATCH_NOW, "targetSha256");
    let mut wrong_target = good.clone();
    wrong_target["patches"]["1.0.0"]["targetSha256"] =
      super::sha256_hex(b"another library").into();
    refused(wrong_target, PATCH_NOW, "targetSha256");
    // An app with no identity takes no patch.
    let (signed, sig) = sign_payload(&sk, &good);
    let anonymous = super::AutoUpdateState {
      app_id: None,
      ..update_state(&f, Some(b64(&vk.to_bytes())))
    };
    assert!(
      apply_desktop_patch(
        Some(&perms),
        Some(&anonymous),
        &f.patch,
        &signed,
        &sig,
        |_: &std::path::Path| Some(f.record.clone()),
        PATCH_NOW,
      )
      .unwrap_err()
      .to_string()
      .contains("no identity")
    );
    assert!(!pending_update_path(&f.dylib).exists());
    let sequence = f.record.with_extension("sequence");
    assert!(!sequence.exists(), "nothing accepted yet");
    // Accepted: its sequence is recorded ...
    run(&good, PATCH_NOW).unwrap();
    assert_eq!(std::fs::read_to_string(&sequence).unwrap(), "10");
    // ... the same release again is fine, an older one is refused, a newer
    // one raises the floor.
    run(&good, PATCH_NOW).unwrap();
    refused(with("sequence", 9.into()), PATCH_NOW, "lower than 10");
    run(&with("sequence", 11.into()), PATCH_NOW).unwrap();
    assert_eq!(std::fs::read_to_string(&sequence).unwrap(), "11");
    refused(good.clone(), PATCH_NOW, "lower than 11");
    // A damaged record refuses rather than forgetting the floor.
    std::fs::write(&sequence, "garbage").unwrap();
    refused(
      with("sequence", 12.into()),
      PATCH_NOW,
      "not a sequence number",
    );
  }

  #[test]
  #[allow(clippy::disallowed_methods, reason = "test fixtures on disk")]
  fn a_staged_update_matches_only_its_record() {
    use super::pending_update_matches_record;
    use super::pending_update_record_path;
    use super::sha256_hex;
    use super::write_pending_update_record;
    let tmp = tempfile::tempdir().unwrap();
    let update = tmp.path().join("lib.so.update");
    let record = tmp.path().join("r").join("x.sha256");
    std::fs::write(&update, b"\x7fELF staged").unwrap();
    assert!(!pending_update_matches_record(&update, None));
    assert!(!pending_update_matches_record(&update, Some(&record)));
    write_pending_update_record(&record, &sha256_hex(b"\x7fELF staged"))
      .unwrap();
    assert!(pending_update_matches_record(&update, Some(&record)));
    std::fs::write(&update, b"\x7fELF replaced").unwrap();
    assert!(!pending_update_matches_record(&update, Some(&record)));
    std::fs::write(&record, "not a digest").unwrap();
    assert!(!pending_update_matches_record(&update, Some(&record)));
    // The record lives outside the library's directory, keyed by its path.
    let lib = tmp.path().join("lib.so");
    std::fs::write(&lib, b"x").unwrap();
    if let Some(path) = pending_update_record_path(&lib) {
      assert!(!path.starts_with(tmp.path()));
      assert!(path.to_string_lossy().contains("pending-updates"));
    }
  }

  // --- op_desktop_verify_ed25519 ---
  //
  // The op is the trust anchor for auto-update: the manifest is signed
  // and verified against a baked-in pubkey before any patch hash is
  // trusted. A regression that returns true for invalid input would
  // turn the whole auto-update path into "fetch + apply arbitrary code".

  fn keypair_from_seed(
    seed: &[u8; 32],
  ) -> (ed25519_dalek::SigningKey, ed25519_dalek::VerifyingKey) {
    let sk = ed25519_dalek::SigningKey::from_bytes(seed);
    let vk = sk.verifying_key();
    (sk, vk)
  }

  fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
  }

  #[test]
  fn verify_ed25519_accepts_real_signature() {
    use ed25519_dalek::Signer;
    let (sk, vk) = keypair_from_seed(&[1u8; 32]);
    let message = b"deno desktop update v1.2.3";
    let sig = sk.sign(message);
    let ok =
      verify_ed25519_b64(&b64(&vk.to_bytes()), &b64(&sig.to_bytes()), message);
    assert!(ok, "signature over message must verify");
  }

  #[test]
  fn verify_ed25519_rejects_tampered_message() {
    use ed25519_dalek::Signer;
    let (sk, vk) = keypair_from_seed(&[1u8; 32]);
    let original = b"deno desktop update v1.2.3";
    let sig = sk.sign(original);
    // Flip a single byte of the message — a correct verifier must reject.
    let tampered = b"deno desktop update v1.2.4";
    let ok =
      verify_ed25519_b64(&b64(&vk.to_bytes()), &b64(&sig.to_bytes()), tampered);
    assert!(!ok, "tampered message must fail verification");
  }

  #[test]
  fn verify_ed25519_rejects_wrong_key() {
    use ed25519_dalek::Signer;
    let (sk_a, _) = keypair_from_seed(&[1u8; 32]);
    let (_, vk_b) = keypair_from_seed(&[2u8; 32]);
    let message = b"hi";
    let sig = sk_a.sign(message);
    let ok = verify_ed25519_b64(
      &b64(&vk_b.to_bytes()),
      &b64(&sig.to_bytes()),
      message,
    );
    assert!(!ok, "signature from key A must NOT verify under key B");
  }

  #[test]
  fn verify_ed25519_rejects_malformed_inputs() {
    let message = b"hi";
    // Empty key.
    assert!(!verify_ed25519_b64("", &b64(&[0u8; 64]), message));
    // Empty sig.
    assert!(!verify_ed25519_b64(&b64(&[0u8; 32]), "", message));
    // Wrong-length key.
    assert!(!verify_ed25519_b64(
      &b64(&[0u8; 31]),
      &b64(&[0u8; 64]),
      message
    ));
    assert!(!verify_ed25519_b64(
      &b64(&[0u8; 33]),
      &b64(&[0u8; 64]),
      message
    ));
    // Wrong-length sig.
    assert!(!verify_ed25519_b64(
      &b64(&[0u8; 32]),
      &b64(&[0u8; 63]),
      message
    ));
    assert!(!verify_ed25519_b64(
      &b64(&[0u8; 32]),
      &b64(&[0u8; 65]),
      message
    ));
    // Invalid base64.
    assert!(!verify_ed25519_b64(
      "!!! not base64 !!!",
      &b64(&[0u8; 64]),
      message
    ));
    assert!(!verify_ed25519_b64(
      &b64(&[0u8; 32]),
      "@@@ not base64 @@@",
      message
    ));
  }

  // --- register_bind_call + PendingBindResponses ---

  // The op_desktop_resolve_bind_call / op_desktop_reject_bind_call ops
  // both reduce to map.remove(&call_id).map(|tx| tx.send(...)). We
  // exercise the underlying state machine directly here — the ops
  // themselves are #[op2(fast)] wrappers and aren't callable from a
  // unit test, but the bug surface is the map manipulation, not the
  // tiny op2 wrapper.

  fn resolve(responses: &PendingBindResponses, id: u32, v: DesktopValue) {
    if let Some(tx) = responses.take(id) {
      let _ = tx.send(Ok(v));
    }
  }

  fn reject(responses: &PendingBindResponses, id: u32, e: String) {
    if let Some(tx) = responses.take(id) {
      let _ = tx.send(Err(e));
    }
  }

  #[tokio::test]
  async fn bind_call_resolve_round_trips_value() {
    let responses = PendingBindResponses::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let id = register_bind_call(&responses, 1, tx);
    // The runtime resolves with a DesktopValue.
    resolve(
      &responses,
      id,
      DesktopValue::Dict(vec![
        ("ok".into(), DesktopValue::Bool(true)),
        ("n".into(), DesktopValue::Int(42)),
      ]),
    );
    let v = rx.await.expect("oneshot recv").expect("Ok variant");
    assert_eq!(
      v,
      DesktopValue::Dict(vec![
        ("ok".into(), DesktopValue::Bool(true)),
        ("n".into(), DesktopValue::Int(42)),
      ])
    );
    // After resolve, the map entry is gone.
    assert!(
      responses.is_empty(),
      "responses map must be drained after resolve"
    );
  }

  #[tokio::test]
  async fn bind_call_reject_delivers_error_string() {
    let responses = PendingBindResponses::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let id = register_bind_call(&responses, 1, tx);
    reject(&responses, id, "binding threw".to_string());
    let e = rx.await.unwrap().expect_err("must be Err");
    assert_eq!(e, "binding threw");
    assert!(responses.is_empty());
  }

  #[test]
  fn bind_call_ids_are_unique_across_concurrent_registers() {
    // The id counter is a single AtomicU32 shared across calls.
    // Registering many at once must produce distinct ids — duplicates
    // would silently route a renderer response to the wrong pending
    // call.
    let responses = PendingBindResponses::new();
    // The receivers are kept: a call nobody waits for is dropped on the next
    // register.
    let mut receivers = Vec::new();
    let ids: Vec<u32> = (0..50)
      .map(|_| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        receivers.push(rx);
        register_bind_call(&responses, 1, tx)
      })
      .collect();
    let mut seen: std::collections::HashSet<u32> =
      std::collections::HashSet::new();
    for id in &ids {
      assert!(seen.insert(*id), "duplicate bind call id: {id}");
    }
    // All 50 are registered in the map.
    assert_eq!(responses.len(), 50);
  }

  #[test]
  fn bind_call_unknown_id_resolve_is_noop() {
    let responses = PendingBindResponses::new();
    // No entry registered — resolve with a random id must not panic
    // and must not affect any state.
    resolve(&responses, 999_999, DesktopValue::Null);
    reject(&responses, 999_999, "x".to_string());
    assert!(responses.is_empty());
  }

  #[tokio::test]
  async fn bind_call_dropped_receiver_doesnt_panic_resolve() {
    // The renderer may give up on a bind call before the Deno side
    // resolves it (window closed). The resolve path uses `let _ = tx.send(...)`
    // explicitly because the receiver might be gone; we pin that
    // behaviour here so a future refactor doesn't reintroduce a
    // .unwrap() that would crash the runtime.
    let responses = PendingBindResponses::new();
    let (tx, rx) =
      tokio::sync::oneshot::channel::<Result<DesktopValue, String>>();
    let id = register_bind_call(&responses, 1, tx);
    drop(rx);
    resolve(&responses, id, DesktopValue::Null);
    // If we reach this line without panicking, the test passes.
  }

  #[test]
  fn bind_call_register_drops_calls_nobody_waits_for() {
    // A call whose waiter is gone (its future dropped) can never be
    // answered: the next register drops it instead of keeping it forever.
    let responses = PendingBindResponses::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let abandoned = register_bind_call(&responses, 1, tx);
    drop(rx);
    let (tx, _waiting) = tokio::sync::oneshot::channel();
    let live = register_bind_call(&responses, 1, tx);
    assert_eq!(responses.len(), 1);
    assert!(responses.take(abandoned).is_none());
    assert!(responses.take(live).is_some());
  }

  #[test]
  fn bind_calls_of_a_page_that_navigated_away_are_rejected() {
    let responses = PendingBindResponses::new();
    // Window 1 loads page A, which calls a binding whose handler never
    // settles.
    responses.page_loaded(1);
    let (tx, mut from_a) = tokio::sync::oneshot::channel();
    register_bind_call(&responses, 1, tx);
    // A navigates to B. B calls before its own load completes: that call
    // can't be told from A's yet, so neither is rejected when B's load
    // completes.
    let (tx, mut from_b_early) = tokio::sync::oneshot::channel();
    register_bind_call(&responses, 1, tx);
    responses.page_loaded(1);
    assert!(from_a.try_recv().is_err(), "rejected too early");
    assert!(from_b_early.try_recv().is_err(), "rejected too early");
    let (tx, mut from_b) = tokio::sync::oneshot::channel();
    register_bind_call(&responses, 1, tx);
    // Another window's call is untouched throughout.
    let (tx, mut other_window) = tokio::sync::oneshot::channel();
    register_bind_call(&responses, 2, tx);
    assert_eq!(responses.len(), 4);
    // B navigates to C: A's call and B's early one are from pages the window
    // no longer shows. Each is rejected (its waiter answers the page) and
    // its entry dropped. B's later call is kept until the load after C's
    // (it can't be told from one C made while loading).
    responses.page_loaded(1);
    for rx in [&mut from_a, &mut from_b_early] {
      assert_eq!(
        rx.try_recv().unwrap(),
        Err(super::BIND_CALL_PAGE_GONE.to_string())
      );
    }
    assert!(from_b.try_recv().is_err());
    assert!(other_window.try_recv().is_err());
    assert_eq!(responses.len(), 2);
    responses.page_loaded(1);
    assert_eq!(
      from_b.try_recv().unwrap(),
      Err(super::BIND_CALL_PAGE_GONE.to_string())
    );
    assert!(other_window.try_recv().is_err());
    assert_eq!(responses.len(), 1);
  }

  #[test]
  fn bind_calls_of_a_destroyed_window_are_rejected() {
    let responses = PendingBindResponses::new();
    responses.page_loaded(7);
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    register_bind_call(&responses, 7, tx);
    let (tx, mut other) = tokio::sync::oneshot::channel();
    register_bind_call(&responses, 8, tx);
    responses.window_gone(7);
    assert_eq!(
      rx.try_recv().unwrap(),
      Err(super::BIND_CALL_PAGE_GONE.to_string())
    );
    assert!(other.try_recv().is_err());
    assert_eq!(responses.len(), 1);
  }

  #[test]
  fn verify_ed25519_trims_whitespace_on_b64_inputs() {
    use ed25519_dalek::Signer;
    let (sk, vk) = keypair_from_seed(&[1u8; 32]);
    let message = b"trim me";
    let sig = sk.sign(message);
    let pk = format!("  {}\n", b64(&vk.to_bytes()));
    let sg = format!("\t{}\n", b64(&sig.to_bytes()));
    // The op trims the base64 before decoding so manifest JSON with
    // pretty-printed whitespace (or trailing newlines from `\n` literals)
    // still verifies.
    assert!(verify_ed25519_b64(&pk, &sg, message));
  }

  // The JS bridge hands these to @clerk/electron unchanged: the capability
  // keys and the not_supported envelope must keep the
  // @clerk/electron-passkeys shapes.
  #[test]
  fn passkey_capabilities_serialize_like_clerk() {
    let v = serde_json::to_value(PasskeyCapabilitiesInfo {
      platform_authenticator: true,
      security_keys: false,
    })
    .unwrap();
    assert_eq!(
      v,
      json!({ "platformAuthenticator": true, "securityKeys": false })
    );
  }

  #[test]
  fn passkey_not_supported_envelope_is_clerk_shaped() {
    let v: serde_json::Value =
      serde_json::from_str(PASSKEY_NOT_SUPPORTED_ENVELOPE).unwrap();
    assert_eq!(v["ok"], json!(false));
    assert_eq!(v["error"]["code"], json!("not_supported"));
    assert!(v["error"]["message"].is_string());
  }

  // --- Drag and drop, file dialogs, rich clipboard (laufey API 39) ---
  //
  // DESKTOP_JS consumes these shapes: the event fields, the capability keys
  // and the dialog request / result.

  #[test]
  fn file_drop_event_wire_format() {
    let v = serde_json::to_value(DesktopEvent::FileDrop {
      window_id: 3,
      phase: "drop".into(),
      x: 12.5,
      y: 40.0,
      paths: Some(vec!["/a b.txt".into()]),
      count: 1,
    })
    .unwrap();
    assert_eq!(
      v,
      json!({
        "kind": "fileDrop",
        "windowId": 3,
        "phase": "drop",
        "x": 12.5,
        "y": 40.0,
        "paths": ["/a b.txt"],
        "count": 1,
      })
    );
    let leave = serde_json::to_value(DesktopEvent::FileDrop {
      window_id: 3,
      phase: "leave".into(),
      x: 0.0,
      y: 0.0,
      paths: None,
      count: 0,
    })
    .unwrap();
    assert_eq!(leave["paths"], json!(null));
    assert_eq!(
      serde_json::to_value(DesktopEvent::ClipboardChange).unwrap(),
      json!({ "kind": "clipboardChange" })
    );
  }

  #[test]
  fn system_wire_format() {
    assert_eq!(
      serde_json::to_value(DesktopEvent::Shortcut {
        accelerator: "Ctrl+Shift+K".into(),
      })
      .unwrap(),
      json!({ "kind": "shortcut", "accelerator": "Ctrl+Shift+K" })
    );
    let caps = serde_json::to_value(super::SystemCapabilitiesInfo {
      global_shortcuts: true,
      devtools: true,
      ..Default::default()
    })
    .unwrap();
    assert_eq!(
      caps,
      json!({
        "globalShortcuts": true,
        "shortcutsUserBinds": false,
        "launchAtLogin": false,
        "devtools": true,
      })
    );
    assert_eq!(
      serde_json::to_value(super::ShortcutRegisterInfo::ok("Alt+F4".into()))
        .unwrap(),
      json!({ "status": "ok", "accelerator": "Alt+F4" })
    );
    assert_eq!(
      serde_json::to_value(super::ShortcutRegisterInfo::err("conflict"))
        .unwrap(),
      json!({ "status": "conflict", "accelerator": null })
    );
    // The launch-at-login states the JS side and the d.ts know.
    assert_eq!(
      super::LOGIN_ITEM_STATES,
      ["enabled", "disabled", "requires-approval", "not-supported"]
    );
  }

  #[test]
  fn native_tree_wire_format_and_errors() {
    use deno_error::JsErrorClass;

    use super::NativeTreeCommitError;
    // laufey API 61: null unless the backend has a native tree.
    let none =
      serde_json::to_value(super::WindowCapabilitiesInfo::default()).unwrap();
    assert_eq!(none["nativeTree"], json!(null));
    let gpui = serde_json::to_value(super::WindowCapabilitiesInfo {
      native_tree: Some(super::NativeTreeCapabilityInfo { version: 1 }),
      ..Default::default()
    })
    .unwrap();
    assert_eq!(gpui["nativeTree"], json!({ "version": 1 }));
    // The event keeps the host's JSON as text, for the renderer to parse.
    assert_eq!(
      serde_json::to_value(DesktopEvent::NativeTree {
        window_id: 4,
        json: r#"{"node":3,"type":"press","x":1,"y":2}"#.into(),
      })
      .unwrap(),
      json!({
        "kind": "nativeTree",
        "windowId": 4,
        "json": r#"{"node":3,"type":"press","x":1,"y":2}"#,
      })
    );
    let class = |e| super::native_tree_commit_error(e).get_class().to_string();
    assert_eq!(class(NativeTreeCommitError::Unsupported), "NotSupported");
    assert_eq!(class(NativeTreeCommitError::Malformed), "TypeError");
    assert_eq!(class(NativeTreeCommitError::NoWindow), "BadResource");
    assert_eq!(class(NativeTreeCommitError::Other(-9)), "Error");
    assert!(
      super::native_tree_commit_error(NativeTreeCommitError::Other(-9))
        .get_message()
        .contains("-9")
    );
  }

  #[test]
  fn backdrop_options_from_js_and_capabilities() {
    use super::BackdropOptions;
    // DESKTOP_JS's defaults: what a call without options gives.
    assert_eq!(
      BackdropOptions::from_js(0, -1.0),
      Some(BackdropOptions::default())
    );
    assert_eq!(
      BackdropOptions::from_js(1, 12.5),
      Some(BackdropOptions {
        vibrancy_state: 1,
        corner_radius: Some(12.5),
      })
    );
    assert_eq!(
      BackdropOptions::from_js(2, 0.0).unwrap().corner_radius,
      Some(0.0)
    );
    // Huge is laufey's to clamp to the window.
    assert_eq!(
      BackdropOptions::from_js(0, 1e9).unwrap().corner_radius,
      Some(1e9)
    );
    // Never sent by DESKTOP_JS: refused.
    assert_eq!(BackdropOptions::from_js(3, -1.0), None);
    assert_eq!(BackdropOptions::from_js(-1, -1.0), None);
    assert_eq!(BackdropOptions::from_js(0, -2.0), None);
    assert_eq!(BackdropOptions::from_js(0, f64::NAN), None);
    assert_eq!(BackdropOptions::from_js(0, f64::INFINITY), None);
    // windowCapabilities(): off unless the backend reports them.
    let caps =
      serde_json::to_value(super::WindowCapabilitiesInfo::default()).unwrap();
    assert_eq!(caps["vibrancyState"], json!(false));
    assert_eq!(caps["vibrancyCornerRadius"], json!(false));
    assert_eq!(caps["childWindow"], json!(false));
    let caps = serde_json::to_value(super::WindowCapabilitiesInfo {
      vibrancy: true,
      vibrancy_state: true,
      vibrancy_corner_radius: true,
      child_window: true,
      ..Default::default()
    })
    .unwrap();
    assert_eq!(caps["vibrancyState"], json!(true));
    assert_eq!(caps["vibrancyCornerRadius"], json!(true));
    assert_eq!(caps["childWindow"], json!(true));
  }

  #[test]
  fn io_capabilities_wire_format() {
    let caps = serde_json::to_value(super::WindowCapabilitiesInfo {
      file_drop: true,
      file_dialog_files_and_directories: true,
      ..Default::default()
    })
    .unwrap();
    assert_eq!(caps["fileDrop"], json!(true));
    assert_eq!(caps["fileDropEnterPaths"], json!(false));
    assert_eq!(caps["fileDragOut"], json!(false));
    assert_eq!(caps["fileDialogs"], json!(false));
    assert_eq!(caps["fileDialogFilesAndDirectories"], json!(true));
    assert_eq!(caps["fileDialogModal"], json!(false));
    assert_eq!(caps["messageDialogs"], json!(false));
    assert_eq!(caps["blur"], json!(false));
    let clip = serde_json::to_value(super::ClipboardCapabilitiesInfo {
      text: true,
      change_events: true,
      ..Default::default()
    })
    .unwrap();
    assert_eq!(
      clip,
      json!({
        "text": true,
        "html": false,
        "image": false,
        "formats": false,
        "changeEvents": true,
      })
    );
  }

  #[test]
  fn file_dialog_request_from_js() {
    let r: super::FileDialogRequest = serde_json::from_value(json!({
      "save": false,
      "windowId": 2,
      "title": "Import",
      "defaultPath": null,
      "buttonLabel": null,
      "filters": [{ "name": "Images", "extensions": ["png", "jpg"] }],
      "files": true,
      "directories": false,
      "multiple": true,
      "showHidden": false,
    }))
    .unwrap();
    assert_eq!(r.window_id, 2);
    assert_eq!(r.title.as_deref(), Some("Import"));
    assert_eq!(r.default_path, None);
    assert!(r.files && r.multiple && !r.directories && !r.save);
    assert_eq!(r.filters[0].extensions, vec!["png", "jpg"]);
    // Missing members default.
    let d: super::FileDialogRequest =
      serde_json::from_value(json!({ "save": true })).unwrap();
    assert!(d.save && d.filters.is_empty() && d.window_id == 0);
  }

  #[test]
  fn file_dialog_results() {
    use super::FileDialogOutcome;
    use super::FileDialogResultInfo;
    let accepted: FileDialogResultInfo =
      FileDialogOutcome::Accepted(vec!["/x".into()]).into();
    assert_eq!(
      serde_json::to_value(&accepted).unwrap(),
      json!({ "status": "accepted", "paths": ["/x"] })
    );
    // Accepted with nothing selected reads as cancelled.
    let empty: FileDialogResultInfo =
      FileDialogOutcome::Accepted(vec![]).into();
    assert_eq!(empty.status, "cancelled");
    let busy: FileDialogResultInfo = FileDialogOutcome::Busy.into();
    assert_eq!(busy.status, "busy");
    let failed: FileDialogResultInfo = FileDialogOutcome::Failed.into();
    assert_eq!((failed.status, failed.paths.len()), ("failed", 0));
    assert_eq!(super::DragOutcome::Dropped.as_str(), "dropped");
    assert_eq!(super::DragOutcome::Cancelled.as_str(), "cancelled");
    assert_eq!(super::DragOutcome::Failed.as_str(), "failed");
  }

  #[test]
  fn message_box_request_from_js() {
    let r: super::MessageBoxRequest = serde_json::from_value(json!({
      "windowId": 3,
      "kind": "warning",
      "title": null,
      "message": "Quit?",
      "detail": "Unsaved changes",
      "buttons": ["Quit", "Cancel"],
      "defaultId": 0,
      "cancelId": 1,
    }))
    .unwrap();
    assert_eq!(r.window_id, 3);
    assert_eq!(r.kind, "warning");
    assert_eq!(r.buttons, vec!["Quit", "Cancel"]);
    assert_eq!((r.default_id, r.cancel_id), (Some(0), Some(1)));
    assert!(super::check_message_box_request(&r).is_ok());
    // Missing members default: an app-modal box with no buttons.
    let d: super::MessageBoxRequest =
      serde_json::from_value(json!({ "message": "Done" })).unwrap();
    assert_eq!(d.window_id, 0);
    assert!(d.buttons.is_empty() && d.cancel_id.is_none());
    assert!(super::check_message_box_request(&d).is_ok());
  }

  #[test]
  fn message_box_requests_are_checked() {
    let ok = super::MessageBoxRequest {
      message: "m".into(),
      ..Default::default()
    };
    let bad = |f: &dyn Fn(&mut super::MessageBoxRequest)| {
      let mut r = ok.clone();
      f(&mut r);
      super::check_message_box_request(&r).is_err()
    };
    assert!(bad(&|r| r.message.clear()));
    assert!(bad(&|r| r.kind = "question".into()));
    assert!(bad(&|r| r.message = "a\0b".into()));
    assert!(bad(&|r| r.detail = Some("a\0b".into())));
    assert!(bad(&|r| r.buttons = vec!["a\0".into()]));
    assert!(bad(&|r| {
      r.buttons = vec!["b".into(); super::MAX_MESSAGE_BOX_BUTTONS + 1]
    }));
    assert!(!bad(&|r| {
      r.buttons = vec!["b".into(); super::MAX_MESSAGE_BOX_BUTTONS]
    }));
  }

  #[test]
  fn message_box_results() {
    use super::MessageBoxOutcome;
    use super::MessageBoxResultInfo;
    let answered: MessageBoxResultInfo = MessageBoxOutcome::Answered(2).into();
    assert_eq!(
      serde_json::to_value(answered).unwrap(),
      json!({ "status": "answered", "response": 2 })
    );
    let cancelled: MessageBoxResultInfo = MessageBoxOutcome::Cancelled.into();
    assert_eq!(
      serde_json::to_value(cancelled).unwrap(),
      json!({ "status": "cancelled", "response": -1 })
    );
    let failed: MessageBoxResultInfo = MessageBoxOutcome::Failed.into();
    assert_eq!((failed.status, failed.response), ("failed", -1));
  }

  #[test]
  fn file_dialog_table_hands_out_each_outcome_once() {
    use super::FileDialogOutcome;
    let mut t = super::FileDialogTable::default();
    let a = t.insert(7, Box::pin(async { FileDialogOutcome::Cancelled }));
    let b = t.insert(0, Box::pin(async { FileDialogOutcome::Busy }));
    assert_ne!(a, b);
    assert_ne!(a, 0);
    assert_eq!(t.dialog_id(a), Some(7));
    assert_eq!(t.dialog_id(b), Some(0));
    assert!(t.take_outcome(a).is_some());
    assert!(t.take_outcome(a).is_none());
    // Still known (for cancel) until removed.
    assert_eq!(t.dialog_id(a), Some(7));
    t.remove(a);
    assert_eq!(t.dialog_id(a), None);
    assert_eq!(t.len(), 1);
  }

  #[test]
  fn png_signature() {
    let png = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', 0];
    assert!(super::looks_like_png(&png));
    assert!(!super::looks_like_png(&png[..8]));
    assert!(!super::looks_like_png(b"GIF89a-not-a-png"));
  }

  #[test]
  fn auth_session_wire_format() {
    // DESKTOP_JS reads `ok`, `url`, `code`, `message` and the capability
    // names; absent members are left out.
    assert_eq!(
      serde_json::to_value(AuthSessionOutcome::success(
        "myapp://cb?code=1".into()
      ))
      .unwrap(),
      json!({ "ok": true, "url": "myapp://cb?code=1" })
    );
    assert_eq!(
      serde_json::to_value(AuthSessionOutcome::error("cancelled", "closed"))
        .unwrap(),
      json!({ "ok": false, "code": "cancelled", "message": "closed" })
    );
    assert_eq!(
      serde_json::to_value(AuthSessionCapabilitiesInfo {
        supported: true,
        ephemeral: true,
        https_callback: false,
      })
      .unwrap(),
      json!({ "supported": true, "ephemeral": true, "httpsCallback": false })
    );
    assert_eq!(
      serde_json::to_value(AuthSessionCapabilitiesInfo::default()).unwrap(),
      json!({ "supported": false, "ephemeral": false, "httpsCallback": false })
    );
    // The fallback answer points at the system browser, as laufey's does.
    assert!(AUTH_SESSION_NOT_SUPPORTED_MESSAGE.contains("RFC 8252"));
  }

  /// A stand-in for laufey's one-slot auth session: `cancel()` resolves the
  /// running session's future with `cancelled` and frees the slot.
  #[derive(Default)]
  struct OneSlotAuthSession {
    running: std::sync::Mutex<
      Option<tokio::sync::oneshot::Sender<AuthSessionOutcome>>,
    >,
  }

  impl super::DesktopAuthSession for OneSlotAuthSession {
    fn capabilities(&self) -> AuthSessionCapabilitiesInfo {
      AuthSessionCapabilitiesInfo::default()
    }

    fn start(
      &self,
      _window_id: u32,
      _url: String,
      _callback: String,
      _ephemeral: bool,
    ) -> std::pin::Pin<
      Box<dyn std::future::Future<Output = AuthSessionOutcome> + Send>,
    > {
      let (tx, rx) = tokio::sync::oneshot::channel();
      let mut slot = self.running.lock().unwrap();
      if slot.is_some() {
        return Box::pin(async { AuthSessionOutcome::error("busy", "busy") });
      }
      *slot = Some(tx);
      Box::pin(async move {
        rx.await
          .unwrap_or_else(|_| AuthSessionOutcome::error("failed", "x"))
      })
    }

    fn cancel(&self) -> bool {
      match self.running.lock().unwrap().take() {
        Some(tx) => {
          let _ = tx.send(AuthSessionOutcome::error("cancelled", "cancelled"));
          true
        }
        None => false,
      }
    }
  }

  #[tokio::test]
  async fn auth_session_cancel_ends_the_running_session_once() {
    use std::rc::Rc;
    use std::sync::Arc;

    use deno_core::OpState;

    // No auth session in the runtime (not a desktop app): nothing to cancel.
    let state = Rc::new(std::cell::RefCell::new(OpState::new(None)));
    assert!(!super::auth_session_cancel(&state));

    let auth = Arc::new(OneSlotAuthSession::default());
    state
      .borrow_mut()
      .put::<Arc<dyn super::DesktopAuthSession>>(auth.clone());
    // Nothing running: false, a no-op.
    assert!(!super::auth_session_cancel(&state));

    let pending = super::DesktopAuthSession::start(
      auth.as_ref(),
      0,
      "https://idp.example/authorize".into(),
      "myapp".into(),
      true,
    );
    assert!(super::auth_session_cancel(&state));
    // Exactly once: the slot is free again.
    assert!(!super::auth_session_cancel(&state));
    assert_eq!(
      pending.await,
      AuthSessionOutcome::error("cancelled", "cancelled")
    );
    // The next session is not busy, and can be cancelled in its turn.
    let next = super::DesktopAuthSession::start(
      auth.as_ref(),
      0,
      "https://idp.example/authorize".into(),
      "myapp".into(),
      true,
    );
    assert!(super::auth_session_cancel(&state));
    assert_eq!(next.await.code.as_deref(), Some("cancelled"));
  }

  /// Every desktop op and class in NOT_IMPORTED_OPS (they survive
  /// `removeImportedOps()`, so any code reaches them through `core.ops`) has
  /// a case in tests/specs/run/desktop_ops_inert, which proves it inert in a
  /// plain `deno run`. A new op must get a case there.
  #[test]
  fn desktop_ops_inert_spec_covers_not_imported_ops() {
    const MAIN_JS: &str = include_str!("../../../runtime/js/99_main.js");
    const SPEC: &str =
      include_str!("../../../tests/specs/run/desktop_ops_inert/main.js");
    let start = MAIN_JS.find("const NOT_IMPORTED_OPS = [").unwrap();
    let end = start + MAIN_JS[start..].find("];").unwrap();
    let names: Vec<&str> = MAIN_JS[start..end]
      .split('"')
      .skip(1)
      .step_by(2)
      .filter(|n| {
        n.starts_with("op_desktop_")
          || ["BrowserWindow", "Dock", "Tray", "Notification"].contains(n)
      })
      .collect();
    assert!(names.len() > 60, "{names:?}");
    let missing: Vec<&&str> = names
      .iter()
      .filter(|n| !SPEC.contains(&format!("\n  {n}: ")))
      .collect();
    assert!(
      missing.is_empty(),
      "add a case to tests/specs/run/desktop_ops_inert/main.js for: {missing:?}"
    );
  }

  #[test]
  fn dock_progress_null_clears_and_values_clamp() {
    use super::DockProgressMode;
    use super::dock_progress_args;
    // Dock.setProgress(null) / setProgress() remove the bar.
    assert_eq!(
      dock_progress_args(None, None).unwrap(),
      (None, DockProgressMode::Normal)
    );
    assert_eq!(
      dock_progress_args(Some(0.25), None).unwrap(),
      (Some(0.25), DockProgressMode::Normal)
    );
    assert_eq!(dock_progress_args(Some(1.5), None).unwrap().0, Some(1.0));
    assert_eq!(dock_progress_args(Some(-2.0), None).unwrap().0, Some(0.0));
    assert_eq!(
      dock_progress_args(Some(f64::INFINITY), None).unwrap().0,
      Some(1.0)
    );
    for (name, mode) in [
      ("normal", DockProgressMode::Normal),
      ("indeterminate", DockProgressMode::Indeterminate),
      ("error", DockProgressMode::Error),
      ("paused", DockProgressMode::Paused),
    ] {
      assert_eq!(dock_progress_args(Some(0.5), Some(name)).unwrap().1, mode);
    }
    // NaN and an unknown mode are refused, never drawn as 0.
    assert!(dock_progress_args(Some(f64::NAN), None).is_err());
    for bad in ["", "Normal", "warning"] {
      assert!(dock_progress_args(Some(0.5), Some(bad)).is_err(), "{bad}");
    }
    let method = super::Dock::DECL
      .methods
      .iter()
      .find(|m| m.name == "setProgress" || m.name == "set_progress");
    assert!(method.is_some(), "Dock.setProgress");
  }

  #[test]
  fn dock_badge_null_clears() {
    // Dock.setBadge(null) / setBadge() clear the badge ("" is the clear
    // value of DesktopApi::set_dock_badge), never show "null".
    assert_eq!(dock_badge_text(None), "");
    assert_eq!(dock_badge_text(Some("")), "");
    assert_eq!(dock_badge_text(Some("3")), "3");
    // The JS method is not a fast call: those can't take an optional
    // string, so null would be coerced to "null".
    let method = super::Dock::DECL
      .methods
      .iter()
      .find(|m| m.name == "setBadge" || m.name == "set_badge")
      .expect("Dock.setBadge");
    assert!(std::panic::catch_unwind(|| method.fast_fn()).is_err());
  }

  // `macosHiddenMode` takes the two names, and refuses any other
  #[test]
  fn macos_hidden_mode_names() {
    use super::macos_hidden_order_out;
    assert!(!macos_hidden_order_out("invisible").unwrap());
    assert!(macos_hidden_order_out("orderOut").unwrap());
    for bad in ["", "OrderOut", "order-out", "hidden"] {
      assert!(macos_hidden_order_out(bad).is_err(), "{bad}");
    }
  }

  #[test]
  fn browser_window_adopts_the_bootstrap_window_only_when_it_fits() {
    use super::BrowserWindowOptions;
    use super::InitialWindowAttributes;
    use super::adopts_initial_window;

    let plain = InitialWindowAttributes::default();
    // No options, or options without creation-time attributes: adopt.
    assert!(adopts_initial_window(&plain, None));
    assert!(adopts_initial_window(
      &plain,
      Some(&BrowserWindowOptions {
        title: Some("x".into()),
        width: Some(300),
        ..Default::default()
      })
    ));
    // Asking for what the bootstrap window already has: adopt.
    assert!(adopts_initial_window(
      &plain,
      Some(&BrowserWindowOptions {
        frameless: Some(false),
        transparent: Some(false),
        ..Default::default()
      })
    ));
    // A tray panel (frameless, no activation) can't be the framed
    // bootstrap window: a new window is created instead.
    let panel = BrowserWindowOptions {
      frameless: Some(true),
      no_activate: Some(true),
      ..Default::default()
    };
    assert!(!adopts_initial_window(&plain, Some(&panel)));
    for options in [
      BrowserWindowOptions {
        transparent: Some(true),
        ..Default::default()
      },
      BrowserWindowOptions {
        transparent_titlebar: Some(true),
        ..Default::default()
      },
      BrowserWindowOptions {
        overlay: Some(true),
        ..Default::default()
      },
      // The bootstrap window's page is throttled while hidden.
      BrowserWindowOptions {
        background_throttling: Some(false),
        ..Default::default()
      },
    ] {
      assert!(!adopts_initial_window(&plain, Some(&options)));
    }
    assert!(adopts_initial_window(
      &plain,
      Some(&BrowserWindowOptions {
        background_throttling: Some(true),
        ..Default::default()
      })
    ));
    // An `overlay` initialWindow (a layer surface) is adopted by a request
    // that leaves `overlay` unset or asks for it, not by one refusing it.
    let overlay = InitialWindowAttributes {
      overlay: true,
      no_activate: true,
      ..Default::default()
    };
    assert!(adopts_initial_window(&overlay, None));
    assert!(adopts_initial_window(
      &overlay,
      Some(&BrowserWindowOptions {
        overlay: Some(true),
        ..Default::default()
      })
    ));
    assert!(!adopts_initial_window(
      &overlay,
      Some(&BrowserWindowOptions {
        overlay: Some(false),
        ..Default::default()
      })
    ));
    // An unthrottled `initialWindow` (`backgroundThrottling: false`) is
    // adopted by a request that leaves the option unset or asks for the same,
    // and not by one asking to be throttled.
    let unthrottled = InitialWindowAttributes {
      unthrottled: true,
      ..Default::default()
    };
    assert!(adopts_initial_window(&unthrottled, None));
    assert!(adopts_initial_window(
      &unthrottled,
      Some(&BrowserWindowOptions::default())
    ));
    assert!(adopts_initial_window(
      &unthrottled,
      Some(&BrowserWindowOptions {
        background_throttling: Some(false),
        ..Default::default()
      })
    ));
    assert!(!adopts_initial_window(
      &unthrottled,
      Some(&BrowserWindowOptions {
        background_throttling: Some(true),
        ..Default::default()
      })
    ));
    // `macosHiddenMode`: an `initialWindow` hidden by ordering it out is
    // adopted by a request that leaves the mode unset or asks for the same,
    // and the default one not by a request for "orderOut"
    let order_out = InitialWindowAttributes {
      macos_hidden_order_out: true,
      ..Default::default()
    };
    let mode = |m: &str| BrowserWindowOptions {
      macos_hidden_mode: Some(m.to_string()),
      ..Default::default()
    };
    assert!(adopts_initial_window(&order_out, None));
    assert!(adopts_initial_window(&order_out, Some(&mode("orderOut"))));
    assert!(!adopts_initial_window(&order_out, Some(&mode("invisible"))));
    assert!(adopts_initial_window(&plain, Some(&mode("invisible"))));
    assert!(!adopts_initial_window(&plain, Some(&mode("orderOut"))));
    // A frameless `initialWindow` is adopted by a frameless request, and
    // not by one asking for a frame.
    let frameless = InitialWindowAttributes {
      frameless: true,
      no_activate: true,
      ..Default::default()
    };
    assert!(adopts_initial_window(&frameless, Some(&panel)));
    assert!(!adopts_initial_window(
      &frameless,
      Some(&BrowserWindowOptions {
        frameless: Some(false),
        ..Default::default()
      })
    ));
    // A child window attached to a parent must never adopt the top-level
    // initialWindow.
    assert!(!adopts_initial_window(
      &plain,
      Some(&BrowserWindowOptions {
        parent: Some(1),
        ..Default::default()
      })
    ));
    assert!(!adopts_initial_window(
      &frameless,
      Some(&BrowserWindowOptions {
        frameless: Some(true),
        no_activate: Some(true),
        parent: Some(1),
        ..Default::default()
      })
    ));
  }

  #[test]
  fn strings_with_nul_are_refused_before_the_backend() {
    use deno_error::JsErrorClass;

    use super::DesktopValue;
    use super::FileDialogRequest;
    use super::FileFilterInfo;
    use super::MenuItem;
    use super::NotificationActionInfo;
    use super::NotificationRequest;
    use super::reject_nul;
    use super::reject_nul_in_file_dialog;
    use super::reject_nul_in_menu;
    use super::reject_nul_in_notification;
    use super::reject_nul_in_value;
    use super::replace_nul;

    let err = reject_nul("the window title", "a\0b").unwrap_err();
    assert_eq!(err.get_class(), "TypeError");
    assert!(err.get_message().contains("the window title"));
    assert!(reject_nul("the window title", "ab").is_ok());

    let item = |label: &str| MenuItem::Item {
      label: label.into(),
      id: Some("id".into()),
      accelerator: None,
      enabled: true,
      checked: false,
      icon: None,
      tooltip: None,
      destructive: false,
    };
    assert!(reject_nul_in_menu(&[item("ok"), MenuItem::Separator]).is_ok());
    // Deep in a submenu too.
    let nested = MenuItem::Submenu {
      label: "File".into(),
      items: vec![item("ok"), item("bad\0")],
    };
    assert!(reject_nul_in_menu(&[nested]).is_err());
    assert!(
      reject_nul_in_menu(&[MenuItem::Role {
        role: "quit\0".into()
      }])
      .is_err()
    );

    let ok = DesktopValue::Dict(vec![(
      "k".into(),
      DesktopValue::List(vec![DesktopValue::String("v".into())]),
    )]);
    assert!(reject_nul_in_value(&ok).is_ok());
    let bad_value = DesktopValue::List(vec![DesktopValue::String("\0".into())]);
    assert!(reject_nul_in_value(&bad_value).is_err());
    let bad_key = DesktopValue::Dict(vec![("k\0".into(), DesktopValue::Null)]);
    assert!(reject_nul_in_value(&bad_key).is_err());
    // Binary data may hold any byte.
    assert!(reject_nul_in_value(&DesktopValue::Binary(vec![0, 0])).is_ok());

    let notification = NotificationRequest {
      title: "t".into(),
      actions: vec![NotificationActionInfo {
        action: "a".into(),
        title: "A\0".into(),
      }],
      ..Default::default()
    };
    assert!(reject_nul_in_notification(&notification).is_err());

    let dialog = FileDialogRequest {
      save: false,
      window_id: 0,
      title: None,
      default_path: None,
      button_label: None,
      filters: vec![FileFilterInfo {
        name: "Images".into(),
        extensions: vec!["png\0".into()],
      }],
      files: true,
      directories: false,
      multiple: false,
      show_hidden: false,
    };
    assert!(reject_nul_in_file_dialog(&dialog).is_err());

    assert_eq!(replace_nul("a\0b".into()), "a\u{FFFD}b");
  }

  #[test]
  fn a_window_with_a_webgpu_surface_is_never_destroyed() {
    use super::NativeClose;
    use super::native_close_action;
    assert_eq!(
      native_close_action(false, true, false),
      NativeClose::Destroy
    );
    assert_eq!(
      native_close_action(false, false, true),
      NativeClose::Destroy
    );
    // A surface window is hidden and kept; the app still quits when it was
    // the last window and the app quits on the last window closing.
    assert_eq!(
      native_close_action(true, true, false),
      NativeClose::HideAndKeep { quit: true }
    );
    assert_eq!(
      native_close_action(true, true, true),
      NativeClose::HideAndKeep { quit: false }
    );
    assert_eq!(
      native_close_action(true, false, false),
      NativeClose::HideAndKeep { quit: false }
    );
  }

  #[test]
  fn desktop_event_queue_never_loses_discrete_events() {
    use super::DesktopEvent;
    use super::create_desktop_event_channel;
    let (tx, rx) = create_desktop_event_channel();
    let motion = |window_id: u32, x: f64| DesktopEvent::MouseMove {
      window_id,
      client_x: x,
      client_y: 0.0,
      shift: false,
      control: false,
      alt: false,
      meta: false,
    };
    let wheel = |dy: f64| DesktopEvent::Wheel {
      window_id: 1,
      delta_x: 0.0,
      delta_y: dy,
      delta_mode: 0,
      client_x: 0.0,
      client_y: 0.0,
      shift: false,
      control: false,
      alt: false,
      meta: false,
    };
    // A flood of motion for one window takes one slot: the latest.
    for i in 0..10_000 {
      tx.0.try_send(motion(1, i as f64)).unwrap();
    }
    // Wheel deltas add up.
    tx.0.try_send(wheel(1.0)).unwrap();
    tx.0.try_send(wheel(2.5)).unwrap();
    let mut got = vec![];
    while let Some(ev) = rx.0.try_recv() {
      got.push(ev);
    }
    assert_eq!(got.len(), 2);
    assert!(matches!(
      got[0],
      DesktopEvent::MouseMove { client_x, .. } if client_x == 9999.0
    ));
    assert!(matches!(
      got[1],
      DesktopEvent::Wheel { delta_y, .. } if delta_y == 3.5
    ));

    // Fill the queue with motion that can't coalesce (alternating windows).
    for i in 0..super::DESKTOP_EVENT_CHANNEL_CAPACITY {
      tx.0.try_send(motion((i % 2) as u32, 0.0)).unwrap();
    }
    // Full: more motion is dropped, a bound-function call refused...
    assert!(tx.0.try_send(motion(5, 0.0)).is_err());
    assert!(
      tx.0
        .try_send(DesktopEvent::BindCall {
          window_id: 1,
          name: "f".into(),
          args: vec![],
          call_id: 1,
          origin: String::new(),
        })
        .is_err()
    );
    // ...but a context menu closing, a close request and a page load are
    // still delivered, after the motion, in order.
    tx.0
      .try_send(DesktopEvent::ContextMenuClose { window_id: 1 })
      .unwrap();
    tx.0
      .try_send(DesktopEvent::CloseRequested { window_id: 1 })
      .unwrap();
    tx.0
      .try_send(DesktopEvent::PageLoad { window_id: 1 })
      .unwrap();
    let mut tail = vec![];
    while let Some(ev) = rx.0.try_recv() {
      tail.push(ev);
    }
    assert_eq!(tail.len(), super::DESKTOP_EVENT_CHANNEL_CAPACITY + 3);
    assert!(matches!(
      tail[tail.len() - 3..],
      [
        DesktopEvent::ContextMenuClose { .. },
        DesktopEvent::CloseRequested { .. },
        DesktopEvent::PageLoad { .. }
      ]
    ));

    // Once the runtime's receiver is gone, sends fail and a weak sender
    // (a binding's handler) no longer reaches the queue.
    let weak = tx.0.downgrade();
    drop(rx);
    assert!(
      tx.0
        .try_send(DesktopEvent::PageLoad { window_id: 1 })
        .is_err()
    );
    drop(tx);
    assert!(weak.upgrade().is_none());
  }

  #[tokio::test]
  async fn desktop_event_queue_wakes_the_receiver() {
    use super::DesktopEvent;
    let (tx, rx) = super::create_desktop_event_channel();
    let sender = tx.0.clone();
    let recv = tokio::spawn(async move { rx.0.recv().await });
    tokio::task::yield_now().await;
    sender
      .try_send(DesktopEvent::PageLoad { window_id: 7 })
      .unwrap();
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), recv)
      .await
      .expect("woken")
      .unwrap();
    assert!(matches!(got, Some(DesktopEvent::PageLoad { window_id: 7 })));
  }

  #[test]
  fn webview_event_wire_shape() {
    use super::DesktopEvent;
    let v = serde_json::to_value(DesktopEvent::WebView {
      web_view_id: 4,
      event: "focus-change".to_string(),
      detail: r#"{"focused":true}"#.to_string(),
    })
    .unwrap();
    // DESKTOP_JS switches on "webView" and parses `detail` itself.
    assert_eq!(
      v,
      json!({
        "kind": "webView",
        "webViewId": 4,
        "event": "focus-change",
        "detail": "{\"focused\":true}",
      })
    );
  }

  #[test]
  fn webview_popup_events_pass_through() {
    use super::DesktopEvent;
    use super::EventDelivery;
    // laufey 0.14: the opener's "new-window" names the popup's window and
    // view, and the popup's events come with its own id; its "closed"
    // ({"openerId":n}) is always delivered, and DESKTOP_JS ends only the
    // popup with it.
    let opened = DesktopEvent::WebView {
      web_view_id: 9,
      event: "new-window".to_string(),
      detail: r#"{"url":"https://p/","disposition":"popup-window","windowId":4,"webviewId":10}"#
        .to_string(),
    };
    let v = serde_json::to_value(&opened).unwrap();
    assert_eq!(v["webViewId"], 9);
    let detail: serde_json::Value =
      serde_json::from_str(v["detail"].as_str().unwrap()).unwrap();
    assert_eq!(
      detail,
      json!({
        "url": "https://p/",
        "disposition": "popup-window",
        "windowId": 4,
        "webviewId": 10,
      })
    );
    let closed = DesktopEvent::WebView {
      web_view_id: 10,
      event: "closed".to_string(),
      detail: r#"{"openerId":9}"#.to_string(),
    };
    assert_eq!(closed.delivery(), EventDelivery::Always);
    assert_eq!(opened.delivery(), EventDelivery::Always);
    assert_eq!(
      serde_json::to_value(&closed).unwrap()["webViewId"],
      json!(10)
    );
  }

  #[test]
  fn popup_windows_gate_on_the_capability() {
    use super::WebViewCapabilitiesInfo;
    use super::WebViewOptionsInfo;
    use super::popup_windows_refused;
    let with = |allow: Option<&str>| WebViewOptionsInfo {
      url: "https://example.com/".into(),
      allow_popups: allow.map(str::to_string),
      ..Default::default()
    };
    let caps = |popup_windows: bool| WebViewCapabilitiesInfo {
      supported: true,
      popup_windows,
      ..Default::default()
    };
    assert!(popup_windows_refused(&with(Some("window")), || caps(false)));
    assert!(!popup_windows_refused(&with(Some("window")), || caps(true)));
    // Every other value never asks the engine.
    for allow in [None, Some("deny"), Some("same-view"), Some("browser")] {
      assert!(
        !popup_windows_refused(&with(allow), || unreachable!()),
        "{allow:?}"
      );
    }
  }

  #[test]
  fn clear_browsing_data_kinds_and_request() {
    use super::ClearBrowsingDataRequest;
    use super::WEBVIEW_CLEAR_ALL;
    use super::webview_clear_kind_names;
    use super::webview_clear_kinds_mask;
    let names =
      |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // LAUFEY_WEBVIEW_CLEAR_* bit for bit.
    assert_eq!(webview_clear_kinds_mask(&names(&["cookies"])), Some(1));
    assert_eq!(webview_clear_kinds_mask(&names(&["cache"])), Some(2));
    assert_eq!(webview_clear_kinds_mask(&names(&["storage"])), Some(4));
    assert_eq!(
      webview_clear_kinds_mask(&names(&["serviceWorkers"])),
      Some(8)
    );
    assert_eq!(webview_clear_kinds_mask(&names(&["history"])), Some(16));
    assert_eq!(webview_clear_kinds_mask(&names(&["passwords"])), Some(32));
    let all = names(&[
      "cookies",
      "cache",
      "storage",
      "serviceWorkers",
      "history",
      "passwords",
    ]);
    assert_eq!(webview_clear_kinds_mask(&all), Some(WEBVIEW_CLEAR_ALL));
    // Repeats are fine; nothing, "all" (JS expands it) or an unknown name
    // is not.
    assert_eq!(
      webview_clear_kinds_mask(&names(&["cookies", "cookies"])),
      Some(1)
    );
    assert_eq!(webview_clear_kinds_mask(&[]), None);
    assert_eq!(webview_clear_kinds_mask(&names(&["all"])), None);
    assert_eq!(webview_clear_kinds_mask(&names(&["cookies", "x"])), None);
    assert_eq!(
      webview_clear_kind_names(WEBVIEW_CLEAR_ALL),
      vec![
        "cookies",
        "cache",
        "storage",
        "serviceWorkers",
        "history",
        "passwords"
      ]
    );
    assert_eq!(
      webview_clear_kind_names(16 | 1 | 0x100),
      vec!["cookies", "history"]
    );
    assert!(webview_clear_kind_names(0).is_empty());

    // The request as DESKTOP_JS sends it.
    let request: ClearBrowsingDataRequest = serde_json::from_value(json!({
      "partition": "ephemeral:t",
      "kinds": ["cookies", "storage"],
      "sinceMs": 1_700_000_000_123.0,
    }))
    .unwrap();
    assert_eq!(request.check(), Ok((5, 1_700_000_000_123)));
    let default: ClearBrowsingDataRequest =
      serde_json::from_value(json!({ "kinds": ["cache"] })).unwrap();
    assert_eq!(default.partition, None);
    assert_eq!(default.check(), Ok((2, 0)));
    let bad = |r: ClearBrowsingDataRequest| r.check().is_err();
    let ok = ClearBrowsingDataRequest {
      partition: None,
      kinds: names(&["cookies"]),
      since_ms: 0.0,
    };
    assert!(bad(ClearBrowsingDataRequest {
      partition: Some("".into()),
      ..ok.clone()
    }));
    assert!(bad(ClearBrowsingDataRequest {
      partition: Some("a b".into()),
      ..ok.clone()
    }));
    assert!(bad(ClearBrowsingDataRequest {
      kinds: vec![],
      ..ok.clone()
    }));
    for since in [-1.0, f64::NAN, f64::INFINITY, 1e300] {
      assert!(
        bad(ClearBrowsingDataRequest {
          since_ms: since,
          ..ok.clone()
        }),
        "{since}"
      );
    }
    // A fractional time is whole milliseconds.
    assert_eq!(
      ClearBrowsingDataRequest {
        since_ms: 12.9,
        ..ok.clone()
      }
      .check(),
      Ok((1, 12))
    );
  }

  #[test]
  fn clear_browsing_data_outcome_wire_shape() {
    use super::ClearBrowsingDataOutcome;
    assert_eq!(
      serde_json::to_value(ClearBrowsingDataOutcome::cleared(0, None)).unwrap(),
      json!({ "ok": true, "unsupported": [] })
    );
    // A reason only comes with kinds left as they are.
    assert_eq!(
      serde_json::to_value(ClearBrowsingDataOutcome::cleared(
        0,
        Some("ignored".into())
      ))
      .unwrap(),
      json!({ "ok": true, "unsupported": [] })
    );
    assert_eq!(
      serde_json::to_value(ClearBrowsingDataOutcome::cleared(
        16 | 32,
        Some("history: no API".into())
      ))
      .unwrap(),
      json!({
        "ok": true,
        "unsupported": ["history", "passwords"],
        "reason": "history: no API",
      })
    );
    assert_eq!(
      serde_json::to_value(ClearBrowsingDataOutcome::error(
        "failed",
        "the engine failed"
      ))
      .unwrap(),
      json!({ "ok": false, "code": "failed", "message": "the engine failed" })
    );
  }

  #[test]
  fn default_browser_results_and_wire_shape() {
    use super::DEFAULT_BROWSER_UNSUPPORTED_STATUS;
    use super::DefaultBrowserOutcome;
    use super::DefaultBrowserResult as R;
    // The names denext's Deno.desktop.defaultBrowser.set() expects.
    assert_eq!(R::Ok.as_str(), "ok");
    assert_eq!(R::Declined.as_str(), "declined");
    assert_eq!(R::SettingsOpened.as_str(), "settings-opened");
    assert_eq!(R::NotSupported.as_str(), "not-supported");
    assert_eq!(R::Failed.as_str(), "failed");
    // The status document passes through as JSON text (DESKTOP_JS parses
    // it); the unsupported one has laufey's shape.
    let status: serde_json::Value =
      serde_json::from_str(DEFAULT_BROWSER_UNSUPPORTED_STATUS).unwrap();
    assert_eq!(
      status,
      json!({
        "isDefault": false,
        "canSet": false,
        "reason": "this backend has no default-browser support",
        "schemes": { "http": false, "https": false },
      })
    );
    let outcome = DefaultBrowserOutcome::from((
      R::SettingsOpened,
      r#"{"isDefault":false,"canSet":false}"#.to_string(),
    ));
    assert_eq!(
      serde_json::to_value(outcome).unwrap(),
      json!({
        "result": "settings-opened",
        "status": "{\"isDefault\":false,\"canSet\":false}",
      })
    );
  }

  #[test]
  fn content_rule_actions_and_checks() {
    use super::CONTENT_RULE_ACTIONS;
    use super::content_rule_action_names;
    use super::content_rules_hosts_check;
    use super::content_rules_identifier_valid;
    use super::content_rules_identifiers_check;
    let names =
      |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // LAUFEY_CONTENT_RULE_* bit for bit, in bit order.
    assert_eq!(
      CONTENT_RULE_ACTIONS,
      [
        ("block", 1),
        ("block-cookies", 2),
        ("css-display-none", 4),
        ("ignore-previous-rules", 8),
        ("make-https", 16),
      ]
    );
    assert_eq!(
      content_rule_action_names(0x1f),
      vec![
        "block",
        "block-cookies",
        "css-display-none",
        "ignore-previous-rules",
        "make-https"
      ]
    );
    assert_eq!(
      content_rule_action_names(2 | 16 | 0x100),
      vec!["block-cookies", "make-https"]
    );
    assert!(content_rule_action_names(0).is_empty());
    // Identifiers: a partition name's rule.
    assert!(content_rules_identifier_valid("ads"));
    assert!(content_rules_identifier_valid("easylist:2026.12-a_b"));
    assert!(content_rules_identifier_valid(&"x".repeat(64)));
    assert!(!content_rules_identifier_valid(""));
    assert!(!content_rules_identifier_valid(&"x".repeat(65)));
    assert!(!content_rules_identifier_valid(".ads"));
    assert!(!content_rules_identifier_valid("a b"));
    assert!(!content_rules_identifier_valid("a/b"));
    // What a view or partition applies: at most 16, none twice.
    assert_eq!(content_rules_identifiers_check(&[]), Ok(()));
    assert_eq!(
      content_rules_identifiers_check(&names(&["ads", "trackers"])),
      Ok(())
    );
    assert!(content_rules_identifiers_check(&names(&["ads", "ads"])).is_err());
    assert!(content_rules_identifiers_check(&names(&["a b"])).is_err());
    let sixteen = (0..16).map(|i| format!("l{i}")).collect::<Vec<_>>();
    assert_eq!(content_rules_identifiers_check(&sixteen), Ok(()));
    let seventeen = (0..17).map(|i| format!("l{i}")).collect::<Vec<_>>();
    assert!(content_rules_identifiers_check(&seventeen).is_err());
    // Allowed sites: host names (laufey decides what is a domain).
    assert_eq!(content_rules_hosts_check(&[]), Ok(()));
    assert_eq!(
      content_rules_hosts_check(&names(&[
        "example.com",
        "*.news.example",
        ".xn--bcher-kva.example",
        "Example.COM",
      ])),
      Ok(())
    );
    for bad in ["", "a b", "https://example.com/", "a\0b", "é.example"] {
      assert!(content_rules_hosts_check(&names(&[bad])).is_err(), "{bad}");
    }
    assert!(content_rules_hosts_check(&names(&[&"a".repeat(256)])).is_err());
    let many = (0..1025)
      .map(|i| format!("h{i}.example"))
      .collect::<Vec<_>>();
    assert!(content_rules_hosts_check(&many).is_err());
    assert_eq!(content_rules_hosts_check(&many[..1024]), Ok(()));
  }

  #[test]
  fn content_rules_outcome_wire_shape() {
    use super::ContentRulesFailure;
    use super::ContentRulesOutcome;
    use super::content_rules_error_message;
    use super::content_rules_outcome;
    assert_eq!(
      serde_json::to_value(ContentRulesOutcome::compiled(0)).unwrap(),
      json!({ "ok": true, "unenforced": [] })
    );
    assert_eq!(
      serde_json::to_value(ContentRulesOutcome::compiled(2)).unwrap(),
      json!({ "ok": true, "unenforced": ["block-cookies"] })
    );
    assert_eq!(
      serde_json::to_value(ContentRulesOutcome::removed()).unwrap(),
      json!({ "ok": true })
    );
    // A list refused because of one rule names its index.
    assert_eq!(
      serde_json::to_value(ContentRulesOutcome::failure(ContentRulesFailure {
        code: "invalid",
        rule_index: Some(3),
        message: "rule 3: unknown action type".into(),
      }))
      .unwrap(),
      json!({
        "ok": false,
        "code": "invalid",
        "message": "rule 3: unknown action type",
        "ruleIndex": 3,
      })
    );
    // A whole-list fault has no index; an empty message takes the code's.
    assert_eq!(
      serde_json::to_value(ContentRulesOutcome::failure(ContentRulesFailure {
        code: "limit",
        rule_index: None,
        message: String::new(),
      }))
      .unwrap(),
      json!({
        "ok": false,
        "code": "limit",
        "message": content_rules_error_message("limit"),
      })
    );
    // set / setForPartition / allowSites: laufey's no_window is closed.
    assert_eq!(content_rules_outcome(Ok(())), super::WebViewOutcome::ok());
    let closed = content_rules_outcome(Err("no_window"));
    assert_eq!(closed.code.as_deref(), Some("closed"));
    let invalid = content_rules_outcome(Err("invalid"));
    assert_eq!(invalid.code.as_deref(), Some("invalid"));
    assert_eq!(
      invalid.message.as_deref(),
      Some(content_rules_error_message("invalid"))
    );
    assert_eq!(
      content_rules_error_message("unsupported"),
      "this web view engine has no content blocking"
    );
  }

  #[test]
  fn autofill_events_wire_shape_and_delivery() {
    use super::DesktopEvent;
    use super::EventDelivery;
    // laufey API 67: the event document passes through unparsed (DESKTOP_JS
    // parses it for the handler), the id as a JS number.
    let event = || DesktopEvent::Autofill {
      event_id: 12,
      json: r#"{"id":12,"kind":"focus","formId":"m1","fieldId":"i2"}"#
        .to_string(),
    };
    assert_eq!(
      serde_json::to_value(event()).unwrap(),
      json!({
        "kind": "autofill",
        "eventId": 12,
        "json": "{\"id\":12,\"kind\":\"focus\",\"formId\":\"m1\",\"fieldId\":\"i2\"}",
      })
    );
    // Never dropped or folded into another: a lost "submit" would lose the
    // credentials the app was to save.
    assert_eq!(event().delivery(), EventDelivery::Always);
    let mut first = event();
    assert!(first.coalesce(event()).is_some());
  }

  #[test]
  fn autofill_capabilities_and_respond_statuses() {
    use super::AutofillCapabilitiesInfo;
    use super::AutofillRespondStatus as S;
    assert_eq!(
      serde_json::to_value(AutofillCapabilitiesInfo::default()).unwrap(),
      json!({
        "isolatedWorld": false,
        "mainWorld": false,
        "sameOriginFrames": false,
        "crossOriginFrames": false,
      })
    );
    assert!(!AutofillCapabilitiesInfo::default().supported());
    let mac = AutofillCapabilitiesInfo {
      isolated_world: true,
      same_origin_frames: true,
      cross_origin_frames: true,
      ..Default::default()
    };
    assert!(mac.supported());
    assert!(
      AutofillCapabilitiesInfo {
        main_world: true,
        ..Default::default()
      }
      .supported()
    );
    // The names DESKTOP_JS checks.
    assert_eq!(S::Ok.as_str(), "ok");
    assert_eq!(S::Invalid.as_str(), "invalid");
    assert_eq!(S::NotAllowed.as_str(), "not_allowed");
    assert_eq!(S::Unsupported.as_str(), "unsupported");
  }

  #[test]
  fn fedcm_events_wire_shape_and_delivery() {
    use super::DesktopEvent;
    use super::EventDelivery;
    // laufey API 68: the request document passes through unparsed
    // (DESKTOP_JS parses it for the handler), the id as a JS number.
    let request = || DesktopEvent::FedcmRequest {
      request_id: 4,
      json: r#"{"id":4,"kind":"choose","accounts":[]}"#.to_string(),
    };
    assert_eq!(
      serde_json::to_value(request()).unwrap(),
      json!({
        "kind": "fedcmRequest",
        "requestId": 4,
        "json": "{\"id\":4,\"kind\":\"choose\",\"accounts\":[]}",
      })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::FedcmCancel { request_id: 4 })
        .unwrap(),
      json!({ "kind": "fedcmCancel", "requestId": 4 })
    );
    // Never dropped or folded into another: a lost request would leave the
    // page waiting, a lost cancel the app's chooser open.
    assert_eq!(request().delivery(), EventDelivery::Always);
    assert_eq!(
      DesktopEvent::FedcmCancel { request_id: 4 }.delivery(),
      EventDelivery::Always
    );
    let mut first = request();
    assert!(first.coalesce(request()).is_some());
    let mut cancel = DesktopEvent::FedcmCancel { request_id: 4 };
    assert!(
      cancel
        .coalesce(DesktopEvent::FedcmCancel { request_id: 4 })
        .is_some()
    );
  }

  #[test]
  fn fedcm_capabilities_and_answers() {
    use super::FEDCM_ANSWER_MAX_BYTES;
    use super::FEDCM_CANCEL_ANSWER;
    use super::FedcmCapabilitiesInfo;
    assert_eq!(
      serde_json::to_value(FedcmCapabilitiesInfo::default()).unwrap(),
      json!({ "isolatedWorld": false, "mainWorld": false })
    );
    assert!(!FedcmCapabilitiesInfo::default().supported());
    assert!(
      FedcmCapabilitiesInfo {
        isolated_world: true,
        ..Default::default()
      }
      .supported()
    );
    assert!(
      FedcmCapabilitiesInfo {
        main_world: true,
        ..Default::default()
      }
      .supported()
    );
    // laufey's cancel answer, as a JSON object.
    let cancel: serde_json::Value =
      serde_json::from_str(FEDCM_CANCEL_ANSWER).unwrap();
    assert_eq!(cancel, json!({ "cancel": true }));
    assert!(FEDCM_CANCEL_ANSWER.len() < FEDCM_ANSWER_MAX_BYTES);
  }

  #[test]
  fn webauthn_provider_events_wire_shape_and_delivery() {
    use super::DesktopEvent;
    use super::EventDelivery;
    // laufey API 63: the request document passes through unparsed (DESKTOP_JS
    // parses it for the handler), the id as a JS number.
    let request = || DesktopEvent::WebAuthnRequest {
      request_id: 7,
      json: r#"{"id":7,"kind":"get","origin":"https://a.example"}"#.to_string(),
    };
    assert_eq!(
      serde_json::to_value(request()).unwrap(),
      json!({
        "kind": "webAuthnRequest",
        "requestId": 7,
        "json": "{\"id\":7,\"kind\":\"get\",\"origin\":\"https://a.example\"}",
      })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::WebAuthnCancel { request_id: 7 })
        .unwrap(),
      json!({ "kind": "webAuthnCancel", "requestId": 7 })
    );
    // A ceremony is never dropped or folded into another: a lost request
    // would leave the page waiting for its timeout, a lost cancel a stale
    // entry in the pending map.
    assert_eq!(request().delivery(), EventDelivery::Always);
    assert_eq!(
      DesktopEvent::WebAuthnCancel { request_id: 7 }.delivery(),
      EventDelivery::Always
    );
    let mut first = request();
    assert!(first.coalesce(request()).is_some());
    let mut cancel = DesktopEvent::WebAuthnCancel { request_id: 7 };
    assert!(
      cancel
        .coalesce(DesktopEvent::WebAuthnCancel { request_id: 7 })
        .is_some()
    );
  }

  #[test]
  fn webauthn_provider_refusal_is_a_not_allowed_error_document() {
    // What laufey takes: a JSON object with "type":"error" and a DOMException
    // name (any other name is NotAllowedError too).
    let v: serde_json::Value =
      serde_json::from_str(super::WEBAUTHN_PROVIDER_NOT_ALLOWED).unwrap();
    assert_eq!(v, json!({ "type": "error", "name": "NotAllowedError" }));
  }

  #[test]
  fn authenticator_capabilities_wire_shape() {
    use super::AUTHENTICATOR_NOT_SUPPORTED_MESSAGE;
    use super::AuthenticatorCapabilitiesInfo;
    // The reason is left out when there is none (every facility present).
    assert_eq!(
      serde_json::to_value(AuthenticatorCapabilitiesInfo::default()).unwrap(),
      json!({
        "userVerification": false,
        "keys": false,
        "secureEnclave": false,
        "tpm": false,
        "boundUserVerification": false,
      })
    );
    // No platform authenticator at all (CEF, Winit, outside a desktop app):
    // everything false, the reason says so.
    let none =
      serde_json::to_value(AuthenticatorCapabilitiesInfo::none()).unwrap();
    assert_eq!(none["keys"], false);
    assert_eq!(none["reason"], AUTHENTICATOR_NOT_SUPPORTED_MESSAGE);
    let v = serde_json::to_value(AuthenticatorCapabilitiesInfo {
      user_verification: true,
      keys: true,
      secure_enclave: true,
      tpm: false,
      bound_user_verification: true,
      reason: Some("no TPM".to_string()),
    })
    .unwrap();
    assert_eq!(v["secureEnclave"], true);
    assert_eq!(v["boundUserVerification"], true);
    assert_eq!(v["reason"], "no TPM");
  }

  #[test]
  fn user_verification_results_are_laufeys_names() {
    use super::UserVerificationResult as R;
    assert_eq!(R::Verified.as_str(), "verified");
    assert_eq!(R::Cancelled.as_str(), "cancelled");
    assert_eq!(R::Unavailable.as_str(), "unavailable");
    assert_eq!(R::Failed.as_str(), "failed");
  }

  #[test]
  fn user_verification_info_keeps_a_reason_only_when_not_verified() {
    use super::UserVerificationInfo as I;
    use super::UserVerificationResult as R;
    let v = |i: I| serde_json::to_value(i).unwrap();
    assert_eq!(
      v(I::new(R::Verified, Some("ignored".into()))),
      json!({ "result": "verified" })
    );
    assert_eq!(
      v(I::new(R::Unavailable, Some("no polkit agent".into()))),
      json!({ "result": "unavailable", "reason": "no polkit agent" })
    );
    assert_eq!(
      v(I::new(R::Failed, Some(String::new()))),
      json!({ "result": "failed" })
    );
    assert_eq!(
      v(I::new(R::Cancelled, None)),
      json!({ "result": "cancelled" })
    );
  }

  #[test]
  fn authenticator_key_request_parses_camel_case_with_defaults() {
    use super::AuthenticatorKeyRequest;
    let r: AuthenticatorKeyRequest = serde_json::from_value(json!({
      "op": "sign",
      "tag": "example.com.1",
      "windowId": 3,
      "data": "AQID",
      "format": "raw",
      "prompt": "Use passkey",
      "polkitAction": "dev.app.verify",
      "timeoutMs": 1500,
    }))
    .unwrap();
    assert_eq!(r.op, "sign");
    assert_eq!(r.tag, "example.com.1");
    assert_eq!(r.window_id, 3);
    assert_eq!(r.data, "AQID");
    assert!(r.raw_signature());
    assert_eq!(r.prompt, "Use passkey");
    assert_eq!(r.polkit_action.as_deref(), Some("dev.app.verify"));
    assert_eq!(r.timeout_ms, 1500);
    assert!(!r.require_user_verification && !r.hardware_only);
    // Only `op` is required; DER is the default signature form.
    let r: AuthenticatorKeyRequest =
      serde_json::from_value(json!({ "op": "list" })).unwrap();
    assert_eq!(r.prefix, "");
    assert!(!r.raw_signature());
    assert_eq!(r.check(), Ok(()));
    let r: AuthenticatorKeyRequest = serde_json::from_value(json!({
      "op": "create", "tag": "k", "requireUserVerification": true,
      "hardwareOnly": true,
    }))
    .unwrap();
    assert!(r.require_user_verification && r.hardware_only);
    assert_eq!(r.check(), Ok(()));
  }

  #[test]
  fn authenticator_key_request_check_refuses_what_laufey_would() {
    use super::AuthenticatorKeyRequest;
    use super::authenticator_key_tag_valid;
    let req = |v: serde_json::Value| -> AuthenticatorKeyRequest {
      serde_json::from_value(v).unwrap()
    };
    // Tags: 1..128 of A-Z a-z 0-9 . _ -
    assert!(authenticator_key_tag_valid("example.com.1"));
    assert!(authenticator_key_tag_valid("a_b-C"));
    assert!(authenticator_key_tag_valid(&"x".repeat(128)));
    assert!(!authenticator_key_tag_valid(""));
    assert!(!authenticator_key_tag_valid(&"x".repeat(129)));
    assert!(!authenticator_key_tag_valid("a b"));
    assert!(!authenticator_key_tag_valid("a/b"));
    assert!(!authenticator_key_tag_valid("é"));
    assert!(req(json!({ "op": "rotate", "tag": "k" })).check().is_err());
    assert!(req(json!({ "op": "get", "tag": "" })).check().is_err());
    assert!(
      req(json!({ "op": "delete", "tag": "a b" }))
        .check()
        .is_err()
    );
    assert_eq!(req(json!({ "op": "get", "tag": "k" })).check(), Ok(()));
    // sign: a known format, data that is neither empty nor past the limit.
    let sign = |data: &str, format: Option<&str>| {
      let mut v = json!({ "op": "sign", "tag": "k", "data": data });
      if let Some(f) = format {
        v["format"] = json!(f);
      }
      req(v).check()
    };
    assert_eq!(sign("AQID", None), Ok(()));
    assert_eq!(sign("AQID", Some("der")), Ok(()));
    assert_eq!(sign("AQID", Some("raw")), Ok(()));
    assert!(sign("AQID", Some("p1363")).is_err());
    assert!(sign("", None).is_err());
    // 65536 bytes is 87384 base64url characters: one more can't fit.
    assert_eq!(sign(&"A".repeat(87384), None), Ok(()));
    assert!(sign(&"A".repeat(87385), None).is_err());
  }

  #[test]
  fn authenticator_key_results_map_to_statuses() {
    use super::AuthenticatorKeyError as E;
    use super::AuthenticatorKeyResultInfo;
    let v = |r: Result<Option<String>, E>| {
      serde_json::to_value(AuthenticatorKeyResultInfo::from(r)).unwrap()
    };
    assert_eq!(
      v(Ok(Some("{\"tag\":\"k\"}".into()))),
      json!({ "status": "ok", "value": "{\"tag\":\"k\"}", "reason": null })
    );
    assert_eq!(
      v(Ok(None)),
      json!({ "status": "ok", "value": null, "reason": null })
    );
    assert_eq!(
      v(Err(E::NotSupported)),
      json!({ "status": "unsupported", "value": null, "reason": null })
    );
    assert_eq!(
      v(Err(E::NotFound("no key with this tag".into()))),
      json!({ "status": "notFound", "value": null, "reason": "no key with this tag" })
    );
    assert_eq!(
      v(Err(E::Unavailable("no TPM".into())))["status"],
      "unavailable"
    );
    assert_eq!(v(Err(E::Failed("bad".into())))["status"], "failed");
    assert_eq!(
      v(Err(E::Cancelled(
        "the user dismissed the verification".into()
      ))),
      json!({
        "status": "cancelled",
        "value": null,
        "reason": "the user dismissed the verification",
      })
    );
    assert_eq!(
      v(Err(E::Exists("a key with this tag exists".into())))["status"],
      "exists"
    );
  }

  #[test]
  fn webview_console_events_are_lossy_the_rest_always_delivered() {
    use super::DesktopEvent;
    use super::EventDelivery;
    let ev = |event: &str| DesktopEvent::WebView {
      web_view_id: 1,
      event: event.to_string(),
      detail: "{}".to_string(),
    };
    assert_eq!(ev("console").delivery(), EventDelivery::Lossy);
    for event in [
      "title",
      "url",
      "load",
      "focus-change",
      "new-window",
      "closed",
    ] {
      assert_eq!(ev(event).delivery(), EventDelivery::Always, "{event}");
    }
    // Two web view events never coalesce.
    let mut first = ev("load");
    assert!(first.coalesce(ev("load")).is_some());
  }

  #[test]
  fn webview_capabilities_wire_shape() {
    use super::WebViewCapabilitiesInfo;
    let expected: serde_json::Value = serde_json::from_str(
      r#"{
        "supported": false,
        "engine": null,
        "capture": false,
        "evaluate": false,
        "persistentPartitions": false,
        "permissionPrompts": false,
        "zOrder": false,
        "zoom": false,
        "find": false,
        "devTools": false,
        "contextMenu": false,
        "print": false,
        "clipboard": false,
        "menuAccelerators": false,
        "unhandledKeys": false,
        "forwardKeys": false,
        "blur": false,
        "keyUp": false,
        "forwardKeysBeforeMenu": false,
        "downloadEvents": false,
        "downloadPause": false,
        "permissionRequests": false,
        "webauthn": false,
        "webauthnProvider": false,
        "popupWindows": false,
        "clearData": false,
        "contentBlocking": false,
        "contentBlockedCount": false,
        "fileUrl": false,
        "tlsInfo": false,
        "certError": false,
        "processLifecycle": false,
        "processResponsive": false,
        "processInfo": false,
        "thirdPartyCookies": false,
        "gpcJs": false,
        "gpcHeader": false,
        "inspectable": false,
        "printToPdf": false,
        "pictureInPicture": false,
        "mediaControls": false,
        "mediaSession": false,
        "cdp": false,
        "cdpNative": false,
        "extensions": false,
        "suspend": false,
        "captureFullPage": false,
        "captureClip": false,
        "cookies": false,
        "isolatedProcess": false,
        "autoplayPolicy": false,
        "backgroundColor": false,
        "mediaPlaybackSuspension": false,
        "downloadURL": false
      }"#,
    )
    .unwrap();
    assert_eq!(
      serde_json::to_value(WebViewCapabilitiesInfo::default()).unwrap(),
      expected
    );
    let caps = WebViewCapabilitiesInfo {
      supported: true,
      engine: Some("cef"),
      capture: true,
      evaluate: true,
      persistent_partitions: true,
      permission_prompts: false,
      dev_tools: true,
      forward_keys_before_menu: true,
      webauthn: Some("security-key"),
      webauthn_provider: true,
      popup_windows: true,
      clear_data: true,
      content_blocking: true,
      content_blocked_count: true,
      autoplay_policy: true,
      background_color: true,
      media_playback_suspension: true,
      download_url: true,
      ..Default::default()
    };
    let v = serde_json::to_value(caps).unwrap();
    assert_eq!(v["contentBlocking"], true);
    assert_eq!(v["contentBlockedCount"], true);
    assert_eq!(v["autoplayPolicy"], true);
    assert_eq!(v["backgroundColor"], true);
    assert_eq!(v["mediaPlaybackSuspension"], true);
    assert_eq!(v["downloadURL"], true);
    assert_eq!(v["popupWindows"], true);
    assert_eq!(v["clearData"], true);
    assert_eq!(v["forwardKeysBeforeMenu"], true);
    assert_eq!(v["webauthn"], "security-key");
    assert_eq!(v["webauthnProvider"], true);
    assert_eq!(v["engine"], "cef");
    assert_eq!(v["persistentPartitions"], true);
    assert_eq!(v["devTools"], true);
  }

  #[test]
  fn webview_options_parse_camel_case() {
    use super::WebViewBoundsInfo;
    use super::WebViewOptionsInfo;
    let options: WebViewOptionsInfo = serde_json::from_value(json!({
      "url": "https://example.com/",
      "bounds": { "x": 1, "y": 2.5, "width": 300, "height": 200 },
      "partition": "ephemeral:t",
      "visible": false,
      "allowPopups": "same-view",
      "downloads": "ask",
      "permissions": "deny",
      "userAgent": "UA",
      "contextMenu": "app",
      "clipboardRead": true,
      "clipboardWrite": false,
      "forwardKeys": ["CmdOrCtrl+1", "Meta+Shift+L"],
      "autoplayPolicy": "no-audio",
      "backgroundColor": "#112233cc",
    }))
    .unwrap();
    assert_eq!(
      options.bounds,
      WebViewBoundsInfo {
        x: 1.0,
        y: 2.5,
        width: 300.0,
        height: 200.0
      }
    );
    assert_eq!(options.allow_popups.as_deref(), Some("same-view"));
    assert_eq!(options.user_agent.as_deref(), Some("UA"));
    assert_eq!(options.visible, Some(false));
    assert_eq!(options.context_menu.as_deref(), Some("app"));
    assert_eq!(options.clipboard_read, Some(true));
    assert_eq!(options.clipboard_write, Some(false));
    assert_eq!(
      options.forward_keys.as_deref(),
      Some(&["CmdOrCtrl+1".to_string(), "Meta+Shift+L".to_string()][..])
    );
    assert_eq!(options.autoplay_policy.as_deref(), Some("no-audio"));
    assert_eq!(options.background_color.as_deref(), Some("#112233cc"));
    let bare: WebViewOptionsInfo = serde_json::from_value(json!({
      "url": "http://127.0.0.1:8000/",
      "bounds": { "x": 0, "y": 0, "width": 0, "height": 0 },
    }))
    .unwrap();
    assert!(bare.partition.is_none() && bare.visible.is_none());
  }

  #[test]
  fn webview_options_validation() {
    use super::WebViewBoundsInfo;
    use super::WebViewOptionsInfo;
    use super::validate_webview_options;
    let ok = WebViewOptionsInfo {
      url: "https://example.com/a?b#c".into(),
      bounds: WebViewBoundsInfo {
        x: -10.0,
        y: 5.5,
        width: 100.0,
        height: 0.0,
      },
      ..Default::default()
    };
    assert_eq!(validate_webview_options(&ok), Ok(()));
    let code =
      |o: WebViewOptionsInfo| validate_webview_options(&o).err().map(|e| e.0);

    // URLs: http(s) only.
    for url in [
      "http://127.0.0.1:1234/",
      "HTTPS://EXAMPLE.COM/",
      "https://example.com/",
    ] {
      assert_eq!(
        code(WebViewOptionsInfo {
          url: url.into(),
          ..ok.clone()
        }),
        None,
        "{url}"
      );
    }
    for url in [
      "file:///etc/hosts",
      "javascript:1",
      "data:text/html,x",
      "about:blank",
      "app://localhost/",
      "ftp://example.com/",
      "not a url",
      "",
      "https://example.com/\0",
    ] {
      assert_eq!(
        code(WebViewOptionsInfo {
          url: url.into(),
          ..ok.clone()
        }),
        Some("not_allowed_url"),
        "{url}"
      );
    }

    // Bounds: finite, no negative size.
    for b in [
      (f64::NAN, 0.0, 1.0, 1.0),
      (0.0, f64::INFINITY, 1.0, 1.0),
      (0.0, 0.0, -1.0, 1.0),
      (0.0, 0.0, 1.0, -0.5),
    ] {
      let bounds = WebViewBoundsInfo {
        x: b.0,
        y: b.1,
        width: b.2,
        height: b.3,
      };
      assert_eq!(
        code(WebViewOptionsInfo {
          bounds,
          ..ok.clone()
        }),
        Some("invalid")
      );
    }

    // Partitions.
    for p in [
      "webview:default",
      "ephemeral",
      "ephemeral:t",
      "a",
      "A.b_c-d:e",
      &"x".repeat(64),
    ] {
      assert_eq!(
        code(WebViewOptionsInfo {
          partition: Some(p.into()),
          ..ok.clone()
        }),
        None,
        "{p}"
      );
    }
    for p in ["", ":a", "-a", ".a", "a b", "a/b", "é", &"x".repeat(65)] {
      assert_eq!(
        code(WebViewOptionsInfo {
          partition: Some(p.into()),
          ..ok.clone()
        }),
        Some("invalid"),
        "{p}"
      );
    }

    // Enums ("window": laufey 0.14's popup windows).
    for v in ["deny", "same-view", "browser", "window"] {
      assert_eq!(
        code(WebViewOptionsInfo {
          allow_popups: Some(v.into()),
          ..ok.clone()
        }),
        None
      );
    }
    for v in ["ask", "allow", ""] {
      assert_eq!(
        code(WebViewOptionsInfo {
          allow_popups: Some(v.into()),
          ..ok.clone()
        }),
        Some("invalid")
      );
    }
    for v in ["deny", "ask", "browser", "app"] {
      assert_eq!(
        code(WebViewOptionsInfo {
          downloads: Some(v.into()),
          ..ok.clone()
        }),
        None
      );
    }
    assert_eq!(
      code(WebViewOptionsInfo {
        downloads: Some("allow".into()),
        ..ok.clone()
      }),
      Some("invalid")
    );
    for v in ["deny", "ask", "app"] {
      assert_eq!(
        code(WebViewOptionsInfo {
          permissions: Some(v.into()),
          ..ok.clone()
        }),
        None
      );
    }
    assert_eq!(
      code(WebViewOptionsInfo {
        permissions: Some("browser".into()),
        ..ok.clone()
      }),
      Some("invalid")
    );

    // The context menu mode.
    for v in ["native", "app"] {
      assert_eq!(
        code(WebViewOptionsInfo {
          context_menu: Some(v.into()),
          ..ok.clone()
        }),
        None
      );
    }
    assert_eq!(
      code(WebViewOptionsInfo {
        context_menu: Some("none".into()),
        ..ok.clone()
      }),
      Some("invalid")
    );
    // API 73: autoplayPolicy and backgroundColor.
    for v in ["allow", "user-gesture", "no-audio"] {
      assert_eq!(
        code(WebViewOptionsInfo {
          autoplay_policy: Some(v.into()),
          ..ok.clone()
        }),
        None,
        "{v}"
      );
    }
    for v in ["", "muted", "block", "ALLOW"] {
      assert_eq!(
        code(WebViewOptionsInfo {
          autoplay_policy: Some(v.into()),
          ..ok.clone()
        }),
        Some("invalid"),
        "{v}"
      );
    }
    for c in [
      "transparent",
      "Transparent",
      "TRANSPARENT",
      "#fff",
      "#AbC",
      "#112233",
      "#112233cc",
      "#00AABBFF",
    ] {
      assert_eq!(
        code(WebViewOptionsInfo {
          background_color: Some(c.into()),
          ..ok.clone()
        }),
        None,
        "{c}"
      );
    }
    for c in [
      "",
      "red",
      "rgba(0,0,0,0)",
      "#",
      "#12",
      "#1234",
      "#12345",
      "#1234567",
      "#123456789",
      "#gggggg",
      "112233",
      "#fff\0",
    ] {
      assert_eq!(
        code(WebViewOptionsInfo {
          background_color: Some(c.into()),
          ..ok.clone()
        }),
        Some("invalid"),
        "{c}"
      );
    }
    // forwardKeys: at most 64 non-empty strings of at most 64 bytes.
    let keys = |v: Vec<String>| {
      code(WebViewOptionsInfo {
        forward_keys: Some(v),
        ..ok.clone()
      })
    };
    assert_eq!(keys(vec![]), None);
    assert_eq!(keys(vec!["CmdOrCtrl+1".into(); 64]), None);
    assert_eq!(keys(vec!["x".repeat(64)]), None);
    assert_eq!(keys(vec!["CmdOrCtrl+1".into(); 65]), Some("invalid"));
    assert_eq!(keys(vec!["x".repeat(65)]), Some("invalid"));
    assert_eq!(keys(vec![String::new()]), Some("invalid"));
    assert_eq!(keys(vec!["a\0b".into()]), Some("invalid"));
    // The user agent goes into a header.
    assert_eq!(
      code(WebViewOptionsInfo {
        user_agent: Some("Mozilla/5.0 X".into()),
        ..ok.clone()
      }),
      None
    );
    for ua in ["a\0b", "a\rb", "a\nb"] {
      assert_eq!(
        code(WebViewOptionsInfo {
          user_agent: Some(ua.into()),
          ..ok.clone()
        }),
        Some("invalid")
      );
    }
    // Invalid options are refused before the URL is looked at.
    assert_eq!(
      code(WebViewOptionsInfo {
        url: "file:///x".into(),
        downloads: Some("x".into()),
        ..ok.clone()
      }),
      Some("invalid")
    );
  }

  #[test]
  fn webview_outcome_wire_shape() {
    use super::WebViewOutcome;
    assert_eq!(
      serde_json::to_value(WebViewOutcome::ok()).unwrap(),
      json!({ "ok": true })
    );
    assert_eq!(
      serde_json::to_value(WebViewOutcome {
        id: Some(3),
        ..WebViewOutcome::ok()
      })
      .unwrap(),
      json!({ "ok": true, "id": 3 })
    );
    assert_eq!(
      serde_json::to_value(WebViewOutcome {
        value: Some("{\"a\":1}".into()),
        ..WebViewOutcome::ok()
      })
      .unwrap(),
      json!({ "ok": true, "value": "{\"a\":1}" })
    );
    assert_eq!(
      serde_json::to_value(WebViewOutcome::error("error", "x")).unwrap(),
      json!({ "ok": false, "code": "error", "message": "x" })
    );
    // Every backend code carries a message.
    for code in [
      "unsupported",
      "not_allowed_url",
      "limit",
      "invalid",
      "not_allowed",
      "closed",
      "failed",
    ] {
      let v = serde_json::to_value(WebViewOutcome::code(code)).unwrap();
      assert_eq!(v["code"], code);
      assert!(!v["message"].as_str().unwrap().is_empty());
    }
    // The window is gone: the public code is "closed".
    let v = serde_json::to_value(WebViewOutcome::code("no_window")).unwrap();
    assert_eq!(v["code"], "closed");
    let refused = super::WebViewCaptureOutcome {
      ok: false,
      data: None,
      code: Some("closed".into()),
      message: Some("gone".into()),
    };
    assert_eq!(
      serde_json::to_value(refused).unwrap(),
      json!({ "ok": false, "code": "closed", "message": "gone" })
    );
  }

  #[test]
  fn webview_command_numbers_match_laufey() {
    // LAUFEY_WEBVIEW_COMMAND_*; DESKTOP_JS's WEBVIEW_COMMANDS.
    assert_eq!(super::WEBVIEW_COMMAND_BACK, 1);
    assert_eq!(super::WEBVIEW_COMMAND_FORWARD, 2);
    assert_eq!(super::WEBVIEW_COMMAND_RELOAD, 3);
    assert_eq!(super::WEBVIEW_COMMAND_RELOAD_IGNORE_CACHE, 4);
    assert_eq!(super::WEBVIEW_COMMAND_STOP, 5);
    assert_eq!(super::WEBVIEW_COMMAND_FOCUS, 6);
    assert_eq!(super::WEBVIEW_COMMAND_RAISE, 7);
    assert_eq!(super::WEBVIEW_COMMAND_LOWER, 8);
    assert_eq!(super::WEBVIEW_COMMAND_BLUR, 9);
  }

  #[test]
  fn webview_download_actions_and_paths() {
    use super::WebViewDownloadAction as Action;
    use super::webview_control_message;
    use super::webview_download_path_valid;
    assert_eq!(Action::parse("save"), Some(Action::Save));
    assert_eq!(Action::parse("saveAs"), Some(Action::SaveAs));
    assert_eq!(Action::parse("cancel"), Some(Action::Cancel));
    assert_eq!(Action::parse("pause"), Some(Action::Pause));
    assert_eq!(Action::parse("resume"), Some(Action::Resume));
    for bad in ["", "Save", "save_as", "delete", "save\0"] {
      assert_eq!(Action::parse(bad), None, "{bad:?}");
    }
    #[cfg(not(windows))]
    {
      assert!(webview_download_path_valid("/tmp/report.pdf"));
      assert!(!webview_download_path_valid("C:\\Users\\a\\report.pdf"));
    }
    #[cfg(windows)]
    {
      assert!(webview_download_path_valid("C:\\Users\\a\\report.pdf"));
      assert!(!webview_download_path_valid("/tmp/report.pdf"));
    }
    for bad in ["", "report.pdf", "./report.pdf", "/tmp/a\nb", "/tmp/a\0b"] {
      assert!(!webview_download_path_valid(bad), "{bad:?}");
    }
    assert!(!webview_download_path_valid(&format!(
      "/{}",
      "a".repeat(4096)
    )));
    // Every code a backend answers with has a message of its own kind.
    assert!(webview_control_message("invalid").contains("no such"));
    assert!(webview_control_message("closed").contains("closed"));
    assert!(webview_control_message("no_window").contains("closed"));
    assert!(webview_control_message("unsupported").contains("can't"));
    assert!(webview_control_message("failed").contains("failed"));
  }

  #[test]
  fn webview_capture_scale_and_zoom_range() {
    use super::webview_capture_scale;
    assert_eq!(webview_capture_scale(0.0), Some(None));
    assert_eq!(webview_capture_scale(1.0), Some(Some(1.0)));
    assert_eq!(webview_capture_scale(0.5), Some(Some(0.5)));
    assert_eq!(webview_capture_scale(4.0), Some(Some(4.0)));
    for bad in [-1.0, 4.01, f64::NAN, f64::INFINITY] {
      assert!(webview_capture_scale(bad).is_none(), "{bad}");
    }
    assert_eq!(super::WEBVIEW_ZOOM_MIN, 0.25);
    assert_eq!(super::WEBVIEW_ZOOM_MAX, 5.0);
  }

  #[test]
  fn webview_media_playback_suspension_default_and_mock() {
    use std::sync::Mutex;

    use super::BindOrigins;
    use super::DesktopApi;
    use super::DesktopValue;
    use super::DialogUnsupported;
    use super::DockProgressMode;
    use super::MenuItem;
    use super::NotificationRequest;
    use super::PermissionState;
    use super::WEBVIEW_CLOSED;
    use super::WEBVIEW_UNSUPPORTED;

    macro_rules! stub_desktop_api_required {
      () => {
        fn create_window(
          &self,
          _: i32,
          _: i32,
          _: bool,
          _: bool,
          _: bool,
          _: bool,
          _: bool,
          _: bool,
          _: bool,
          _: bool,
        ) -> u32 {
          unimplemented!()
        }
        fn close_window(&self, _: u32) {
          unimplemented!()
        }
        fn is_closed(&self, _: u32) -> bool {
          unimplemented!()
        }
        fn set_title(&self, _: u32, _: &str) {
          unimplemented!()
        }
        fn get_window_size(&self, _: u32) -> (i32, i32) {
          unimplemented!()
        }
        fn set_window_size(&self, _: u32, _: i32, _: i32) {
          unimplemented!()
        }
        fn get_window_outer_size(&self, _: u32) -> (i32, i32) {
          unimplemented!()
        }
        fn get_window_scale_factor(&self, _: u32) -> f64 {
          unimplemented!()
        }
        fn get_window_position(&self, _: u32) -> (i32, i32) {
          unimplemented!()
        }
        fn set_window_position(&self, _: u32, _: i32, _: i32) {
          unimplemented!()
        }
        fn get_window_inner_position(&self, _: u32) -> (i32, i32) {
          unimplemented!()
        }
        fn is_resizable(&self, _: u32) -> bool {
          unimplemented!()
        }
        fn set_resizable(&self, _: u32, _: bool) {
          unimplemented!()
        }
        fn is_always_on_top(&self, _: u32) -> bool {
          unimplemented!()
        }
        fn set_always_on_top(&self, _: u32, _: bool) {
          unimplemented!()
        }
        fn get_window_opacity(&self, _: u32) -> f64 {
          unimplemented!()
        }
        fn set_window_opacity(&self, _: u32, _: f64) {
          unimplemented!()
        }
        fn is_visible(&self, _: u32) -> bool {
          unimplemented!()
        }
        fn show(&self, _: u32) {
          unimplemented!()
        }
        fn hide(&self, _: u32) {
          unimplemented!()
        }
        fn focus(&self, _: u32) {
          unimplemented!()
        }
        fn bind(&self, _: u32, _: &str, _: BindOrigins) {
          unimplemented!()
        }
        fn unbind(&self, _: u32, _: &str) {
          unimplemented!()
        }
        fn navigate(&self, _: u32, _: &str) {
          unimplemented!()
        }
        fn quit(&self) {
          unimplemented!()
        }
        fn set_application_menu(&self, _: u32, _: Vec<MenuItem>) {
          unimplemented!()
        }
        fn show_context_menu(&self, _: u32, _: i32, _: i32, _: Vec<MenuItem>) {
          unimplemented!()
        }
        fn get_raw_window_handle(
          &self,
          _: u32,
        ) -> Result<
          (
            raw_window_handle::RawWindowHandle,
            raw_window_handle::RawDisplayHandle,
          ),
          deno_error::JsErrorBox,
        > {
          unimplemented!()
        }
        fn open_devtools(&self, _: u32, _: bool, _: bool) {
          unimplemented!()
        }
        fn execute_js(
          &self,
          _: u32,
          _: &str,
          _: Box<
            dyn FnOnce(Result<DesktopValue, DesktopValue>) + Send + 'static,
          >,
        ) {
          unimplemented!()
        }
        fn alert(&self, _: &str, _: &str) -> Result<(), DialogUnsupported> {
          unimplemented!()
        }
        fn confirm(&self, _: &str, _: &str) -> Result<bool, DialogUnsupported> {
          unimplemented!()
        }
        fn prompt(
          &self,
          _: &str,
          _: &str,
          _: &str,
        ) -> Result<Option<String>, DialogUnsupported> {
          unimplemented!()
        }
        fn read_clipboard_text(&self) -> Option<String> {
          unimplemented!()
        }
        fn write_clipboard_text(&self, _: &str) {
          unimplemented!()
        }
        fn set_dock_badge(&self, _: &str) {
          unimplemented!()
        }
        fn set_dock_progress(&self, _: Option<f64>, _: DockProgressMode) {
          unimplemented!()
        }
        fn bounce_dock(&self, _: bool) {
          unimplemented!()
        }
        fn set_dock_menu(&self, _: Option<Vec<MenuItem>>) {
          unimplemented!()
        }
        fn set_dock_visible(&self, _: bool) {
          unimplemented!()
        }
        fn create_tray(&self) -> u32 {
          unimplemented!()
        }
        fn destroy_tray(&self, _: u32) {
          unimplemented!()
        }
        fn set_tray_icon(&self, _: u32, _: &[u8]) {
          unimplemented!()
        }
        fn set_tray_icon_dark(&self, _: u32, _: Option<&[u8]>) {
          unimplemented!()
        }
        fn set_tray_tooltip(&self, _: u32, _: Option<&str>) {
          unimplemented!()
        }
        fn set_tray_menu(&self, _: u32, _: Option<Vec<MenuItem>>) {
          unimplemented!()
        }
        fn get_tray_bounds(&self, _: u32) -> Option<(i32, i32, i32, i32)> {
          unimplemented!()
        }
        fn show_notification(&self, _: &NotificationRequest) -> u32 {
          unimplemented!()
        }
        fn close_notification(&self, _: u32) {
          unimplemented!()
        }
        fn request_notification_permission(
          &self,
          _: Box<dyn FnOnce(PermissionState) + Send + 'static>,
        ) {
          unimplemented!()
        }
        fn query_notification_permission(
          &self,
          _: Box<dyn FnOnce(PermissionState) + Send + 'static>,
        ) {
          unimplemented!()
        }
      };
    }

    struct DefaultBackend;
    impl DesktopApi for DefaultBackend {
      stub_desktop_api_required!();
    }

    let default_backend = DefaultBackend;
    assert_eq!(
      default_backend.webview_pause_all_media_playback(1),
      Err(WEBVIEW_UNSUPPORTED)
    );
    assert_eq!(
      default_backend.webview_set_media_playback_suspended(1, true),
      Err(WEBVIEW_UNSUPPORTED)
    );
    assert_eq!(
      default_backend.webview_set_media_playback_suspended(1, false),
      Err(WEBVIEW_UNSUPPORTED)
    );

    struct RecordingBackend {
      calls: Mutex<Vec<(&'static str, u32, Option<bool>)>>,
    }
    impl DesktopApi for RecordingBackend {
      stub_desktop_api_required!();
      fn webview_pause_all_media_playback(
        &self,
        webview_id: u32,
      ) -> Result<(), &'static str> {
        self.calls.lock().unwrap().push(("pause", webview_id, None));
        if webview_id == 0 {
          Err(WEBVIEW_CLOSED)
        } else {
          Ok(())
        }
      }
      fn webview_set_media_playback_suspended(
        &self,
        webview_id: u32,
        suspended: bool,
      ) -> Result<(), &'static str> {
        self.calls.lock().unwrap().push((
          "suspend",
          webview_id,
          Some(suspended),
        ));
        if webview_id == 0 {
          Err(WEBVIEW_CLOSED)
        } else {
          Ok(())
        }
      }
    }

    let mock = RecordingBackend {
      calls: Mutex::new(Vec::new()),
    };
    assert_eq!(mock.webview_pause_all_media_playback(7), Ok(()));
    assert_eq!(
      mock.webview_pause_all_media_playback(0),
      Err(WEBVIEW_CLOSED)
    );
    assert_eq!(mock.webview_set_media_playback_suspended(7, true), Ok(()));
    assert_eq!(mock.webview_set_media_playback_suspended(7, false), Ok(()));
    assert_eq!(
      mock.webview_set_media_playback_suspended(0, true),
      Err(WEBVIEW_CLOSED)
    );
    assert_eq!(
      *mock.calls.lock().unwrap(),
      vec![
        ("pause", 7, None),
        ("pause", 0, None),
        ("suspend", 7, Some(true)),
        ("suspend", 7, Some(false)),
        ("suspend", 0, Some(true)),
      ]
    );
  }

  #[test]
  fn api74_wire_format_and_default_backend() {
    use super::AccessibilitySettingsInfo;
    use super::DesktopEvent;
    use super::WindowCapabilitiesInfo;

    // WindowCapabilitiesInfo.showInactive wire shape.
    let def_win =
      serde_json::to_value(WindowCapabilitiesInfo::default()).unwrap();
    assert_eq!(def_win["showInactive"], json!(false));
    let cap_win = serde_json::to_value(WindowCapabilitiesInfo {
      show_inactive: true,
      ..Default::default()
    })
    .unwrap();
    assert_eq!(cap_win["showInactive"], json!(true));

    // AccessibilitySettingsInfo camelCase JSON round-trip & defaults.
    let default_a11y = AccessibilitySettingsInfo::default();
    assert_eq!(
      serde_json::to_value(default_a11y).unwrap(),
      json!({
        "reduceMotion": false,
        "highContrast": false,
        "invertedColors": false,
        "reduceTransparency": false,
        "screenReader": false,
      })
    );
    let parsed: AccessibilitySettingsInfo = serde_json::from_str(
      r#"{"reduceMotion":true,"highContrast":false,"invertedColors":true,"reduceTransparency":true,"screenReader":true}"#,
    )
    .unwrap();
    assert!(parsed.reduce_motion);
    assert!(!parsed.high_contrast);
    assert!(parsed.inverted_colors);
    assert!(parsed.reduce_transparency);
    assert!(parsed.screen_reader);

    // Partial JSON fills missing booleans with false.
    let partial: AccessibilitySettingsInfo =
      serde_json::from_str(r#"{"screenReader":true}"#).unwrap();
    assert!(partial.screen_reader);
    assert!(!partial.reduce_motion);

    // DesktopEvent::AppActivation & DesktopEvent::AccessibilityChanged wire shape.
    assert_eq!(
      serde_json::to_value(DesktopEvent::AppActivation { active: true })
        .unwrap(),
      json!({ "kind": "appActivation", "active": true })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::AppActivation { active: false })
        .unwrap(),
      json!({ "kind": "appActivation", "active": false })
    );
    assert_eq!(
      serde_json::to_value(DesktopEvent::AccessibilityChanged {
        settings: parsed,
      })
      .unwrap(),
      json!({
        "kind": "accessibilityChanged",
        "settings": {
          "reduceMotion": true,
          "highContrast": false,
          "invertedColors": true,
          "reduceTransparency": true,
          "screenReader": true,
        }
      })
    );
  }
}
