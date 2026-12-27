// Copyright 2018-2026 the Deno authors. MIT license.

//! Desktop window management ops for `deno compile --desktop`.
//!
//! These ops are included in the V8 snapshot so their external references
//! are stable. When `DesktopApi` is not present in OpState (non-desktop
//! builds), the ops silently no-op.

use std::borrow::Cow;
#[cfg(all(feature = "ext-webgpu", feature = "ext-canvas"))]
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use deno_core::FromV8;
use deno_core::OpState;
use deno_core::ToV8;
#[cfg(all(feature = "ext-webgpu", feature = "ext-canvas"))]
use deno_core::cppgc::SameObject;
use deno_core::op2;
use deno_core::v8;
use deno_error::JsErrorBox;

/// Thread-safe intermediate value type for crossing the WEF ↔ Deno boundary.
/// Converts directly to V8 values without going through serde.
#[derive(Debug, Clone, PartialEq)]
pub enum DesktopValue {
  Null,
  Bool(bool),
  Int(i32),
  Double(f64),
  String(String),
  List(Vec<DesktopValue>),
  Dict(Vec<(String, DesktopValue)>),
  Binary(Vec<u8>),
}

impl<'a> ToV8<'a> for DesktopValue {
  type Error = std::convert::Infallible;

  fn to_v8(
    self,
    scope: &mut v8::PinScope<'a, '_>,
  ) -> Result<v8::Local<'a, v8::Value>, Self::Error> {
    Ok(match self {
      DesktopValue::Null => v8::null(scope).into(),
      DesktopValue::Bool(b) => v8::Boolean::new(scope, b).into(),
      DesktopValue::Int(i) => v8::Integer::new(scope, i).into(),
      DesktopValue::Double(d) => v8::Number::new(scope, d).into(),
      DesktopValue::String(s) => v8::String::new(scope, &s).unwrap().into(),
      // Own data properties (`CreateDataProperty`), never `[[Set]]`: the
      // value comes from the page (binding arguments, `executeJs` results),
      // and a `__proto__` key assigned with `[[Set]]` replaced the object's
      // prototype, while a setter the app (or a dependency) put on
      // `Object.prototype` / `Array.prototype` would have run for every key.
      DesktopValue::List(l) => {
        let arr = v8::Array::new(scope, l.len() as i32);
        for (i, v) in l.into_iter().enumerate() {
          let val = v.to_v8(scope)?;
          let index: v8::Local<v8::Name> =
            v8::Integer::new_from_unsigned(scope, i as u32)
              .to_string(scope)
              .unwrap()
              .into();
          arr.create_data_property(scope, index, val);
        }
        arr.into()
      }
      DesktopValue::Dict(d) => {
        let obj = v8::Object::new(scope);
        for (k, v) in d {
          let Some(key) = v8::String::new(scope, &k) else {
            continue;
          };
          let val = v.to_v8(scope)?;
          obj.create_data_property(scope, key.into(), val);
        }
        obj.into()
      }
      DesktopValue::Binary(b) => {
        let len = b.len();
        let store = v8::ArrayBuffer::new_backing_store_from_vec(b);
        let ab = v8::ArrayBuffer::with_backing_store(scope, &store.into());
        v8::Uint8Array::new(scope, ab, 0, len).unwrap().into()
      }
    })
  }
}

// Serde support so `DesktopValue` can ride inside `#[serde]` op payloads
// (`DesktopEvent::BindCall` args, `op_desktop_resolve_bind_call` results).
// Unlike `serde_json::Value`, `Binary` maps to serde bytes, which serde_v8
// materializes as a `Uint8Array` — this is what lets binding arguments and
// return values carry binary data (see denoland/deno#36498).
//
// The view type is not preserved. serde_v8 routes every `ArrayBufferView`
// and `ArrayBuffer` to `visit_byte_buf`, so a `Float64Array`, `Int32Array`,
// `DataView` or bare `ArrayBuffer` arrives on the other side as raw bytes
// (a `Uint8Array` going out, an `ArrayBuffer` in the renderer's own glue).
// Callers that need the original view must carry the type themselves. This
// is lossy, but only relative to a transport that never worked: before
// #36498 any of these was a hard `invalid type: byte array` error.
impl serde::Serialize for DesktopValue {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    use serde::ser::SerializeMap;
    use serde::ser::SerializeSeq;
    match self {
      DesktopValue::Null => serializer.serialize_unit(),
      DesktopValue::Bool(b) => serializer.serialize_bool(*b),
      DesktopValue::Int(i) => serializer.serialize_i32(*i),
      DesktopValue::Double(d) => serializer.serialize_f64(*d),
      DesktopValue::String(s) => serializer.serialize_str(s),
      DesktopValue::List(l) => {
        let mut seq = serializer.serialize_seq(Some(l.len()))?;
        for v in l {
          seq.serialize_element(v)?;
        }
        seq.end()
      }
      DesktopValue::Dict(d) => {
        let mut map = serializer.serialize_map(Some(d.len()))?;
        for (k, v) in d {
          map.serialize_entry(k, v)?;
        }
        map.end()
      }
      DesktopValue::Binary(b) => serializer.serialize_bytes(b),
    }
  }
}

impl<'de> serde::Deserialize<'de> for DesktopValue {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    struct ValueVisitor {
      depth: usize,
    }

    /// Threads the current nesting depth through nested values, which a
    /// bare `Deserialize` impl has nowhere to carry.
    struct ValueSeed {
      depth: usize,
    }

    impl<'de> serde::de::DeserializeSeed<'de> for ValueSeed {
      type Value = DesktopValue;

      fn deserialize<D>(self, deserializer: D) -> Result<DesktopValue, D::Error>
      where
        D: serde::Deserializer<'de>,
      {
        deserializer.deserialize_any(ValueVisitor { depth: self.depth })
      }
    }

    impl<'de> serde::de::Visitor<'de> for ValueVisitor {
      type Value = DesktopValue;

      fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a JSON-compatible value or binary data")
      }

      fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
        Ok(DesktopValue::Bool(v))
      }

      fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
        Ok(match i32::try_from(v) {
          Ok(i) => DesktopValue::Int(i),
          Err(_) => DesktopValue::Double(v as f64),
        })
      }

      fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
        Ok(match i32::try_from(v) {
          Ok(i) => DesktopValue::Int(i),
          Err(_) => DesktopValue::Double(v as f64),
        })
      }

      fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
        Ok(DesktopValue::Double(v))
      }

      fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(DesktopValue::String(v.to_owned()))
      }

      fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
        Ok(DesktopValue::String(v))
      }

      fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E> {
        Ok(DesktopValue::Binary(v.to_vec()))
      }

      fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Self::Value, E> {
        Ok(DesktopValue::Binary(v))
      }

      fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(DesktopValue::Null)
      }

      fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(DesktopValue::Null)
      }

      fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
      where
        D: serde::Deserializer<'de>,
      {
        use serde::de::DeserializeSeed;
        ValueSeed { depth: self.depth }.deserialize(deserializer)
      }

      fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
      where
        A: serde::de::SeqAccess<'de>,
      {
        let depth = self.depth.checked_add(1).filter(|d| *d <= MAX_DEPTH);
        let Some(depth) = depth else {
          return Err(nesting_too_deep());
        };
        let mut list = Vec::new();
        while let Some(v) = seq.next_element_seed(ValueSeed { depth })? {
          list.push(v);
        }
        Ok(DesktopValue::List(list))
      }

      fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
      where
        A: serde::de::MapAccess<'de>,
      {
        let depth = self.depth.checked_add(1).filter(|d| *d <= MAX_DEPTH);
        let Some(depth) = depth else {
          return Err(nesting_too_deep());
        };
        let mut dict = Vec::new();
        while let Some(k) = map.next_key::<String>()? {
          dict.push((k, map.next_value_seed(ValueSeed { depth })?));
        }
        Ok(DesktopValue::Dict(dict))
      }
    }

    deserializer.deserialize_any(ValueVisitor { depth: 0 })
  }
}

/// Nesting depth accepted anywhere a `DesktopValue` is built from data the
/// runtime didn't produce itself.
///
/// Every conversion in and out of `DesktopValue` recurses once per level, so
/// without a bound a deeply nested value walks the runtime thread off the end
/// of its stack instead of surfacing an error to the caller. Matches
/// `serde_json`'s own recursion limit.
///
/// Two paths have to honour it, in opposite directions:
///
/// - JS → Rust, enforced by the `Deserialize` impl below. A self-referential
///   value returned from a binding handler (`const o = {}; o.self = o; return
///   o`) is the realistic source.
/// - renderer → Rust, enforced by `laufey_value_to_desktop_value` in
///   `cli/rt_desktop`, which converts renderer-supplied binding *arguments*
///   before the deserializer is ever involved. A `laufey::Value` can't be
///   cyclic — something upstream would have had to resolve the cycle to build
///   it — but its depth is still whatever the renderer sent.
///
/// Bounding both entry points is what makes `DesktopValue::to_v8` safe: it
/// recurses too, and only ever walks a value that arrived through one of them.
pub const MAX_DEPTH: usize = 128;

fn nesting_too_deep<E: serde::de::Error>() -> E {
  serde::de::Error::custom(format!(
    "binding value nested deeper than {MAX_DEPTH} levels (cyclic?)"
  ))
}

/// Wraps a `Result<DesktopValue, DesktopValue>` from `execute_js`.
/// Converts to `{ ok: true, value }` or `{ ok: false, value }`.
pub struct ExecuteJsResult(pub Result<DesktopValue, DesktopValue>);

impl<'a> ToV8<'a> for ExecuteJsResult {
  type Error = std::convert::Infallible;

  fn to_v8(
    self,
    scope: &mut v8::PinScope<'a, '_>,
  ) -> Result<v8::Local<'a, v8::Value>, Self::Error> {
    let obj = v8::Object::new(scope);

    let ok_key: v8::Local<v8::Value> =
      v8::String::new(scope, "ok").unwrap().into();
    let value_key: v8::Local<v8::Value> =
      v8::String::new(scope, "value").unwrap().into();

    let (ok, val) = match self.0 {
      Ok(v) => (true, v.to_v8(scope)?),
      Err(v) => (false, v.to_v8(scope)?),
    };

    obj.set(scope, ok_key, v8::Boolean::new(scope, ok).into());
    obj.set(scope, value_key, val);
    Ok(obj.into())
  }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDevtoolsOptions {
  pub renderer: Option<bool>,
  pub deno: Option<bool>,
}

/// A single event type that flows from the laufey backend to the Deno runtime.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DesktopEvent {
  #[serde(rename_all = "camelCase")]
  AppMenuClick { window_id: u32, id: String },
  /// An application-menu click for the app (laufey API 55): every one,
  /// after the window's own `AppMenuClick`, whether or not the window that
  /// set the menu (`window_id`) is still open. `Deno.desktop` "menuclick".
  #[serde(rename_all = "camelCase")]
  ApplicationMenuClick { window_id: u32, id: String },
  /// A top-level navigation of the window, reported before its navigation
  /// guard decides (laufey API 56) and waiting for
  /// `op_desktop_answer_will_navigate(request_id, …)`. `navigation_kind`:
  /// `"link"`, `"script"`, `"redirect"`, `"window-open"` or `"other"` (the
  /// event's `detail.kind`). The window's cancelable "willnavigate".
  #[serde(rename_all = "camelCase")]
  WillNavigate {
    window_id: u32,
    request_id: u64,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    initiator: Option<String>,
    navigation_kind: String,
  },
  #[serde(rename_all = "camelCase")]
  ContextMenuClick { window_id: u32, id: String },
  /// The context menu `showContextMenu` opened closed, after its click if
  /// one was chosen (laufey API 41).
  #[serde(rename_all = "camelCase")]
  ContextMenuClose { window_id: u32 },
  #[serde(rename_all = "camelCase")]
  KeyboardEvent {
    window_id: u32,
    r#type: String,
    key: String,
    code: String,
    shift: bool,
    control: bool,
    alt: bool,
    meta: bool,
    repeat: bool,
  },
  #[serde(rename_all = "camelCase")]
  BindCall {
    window_id: u32,
    name: String,
    args: Vec<DesktopValue>,
    call_id: u32,
    /// The serialized origin of the document that called (laufey API 44),
    /// already admitted by [`bind_call_allowed`].
    origin: String,
  },
  #[serde(rename_all = "camelCase")]
  MouseClick {
    window_id: u32,
    state: String,
    button: i32,
    client_x: f64,
    client_y: f64,
    shift: bool,
    control: bool,
    alt: bool,
    meta: bool,
    click_count: i32,
  },
  #[serde(rename_all = "camelCase")]
  MouseMove {
    window_id: u32,
    client_x: f64,
    client_y: f64,
    shift: bool,
    control: bool,
    alt: bool,
    meta: bool,
  },
  #[serde(rename_all = "camelCase")]
  Wheel {
    window_id: u32,
    delta_x: f64,
    delta_y: f64,
    delta_mode: i32,
    client_x: f64,
    client_y: f64,
    shift: bool,
    control: bool,
    alt: bool,
    meta: bool,
  },
  #[serde(rename_all = "camelCase")]
  CursorEnterLeave {
    window_id: u32,
    entered: bool,
    client_x: f64,
    client_y: f64,
    shift: bool,
    control: bool,
    alt: bool,
    meta: bool,
  },
  #[serde(rename_all = "camelCase")]
  FocusChanged { window_id: u32, focused: bool },
  #[serde(rename_all = "camelCase")]
  WindowResize {
    window_id: u32,
    width: i32,
    height: i32,
  },
  #[serde(rename_all = "camelCase")]
  WindowMove { window_id: u32, x: i32, y: i32 },
  #[serde(rename_all = "camelCase")]
  PageLoad { window_id: u32 },
  #[serde(rename_all = "camelCase")]
  CloseRequested { window_id: u32 },
  /// The window is closed for good (destroyed, or hidden and kept for a
  /// WebGPU surface): DESKTOP_JS forgets its per-window state (the window
  /// registry, bound functions, pressed buttons), which it kept for the life
  /// of the process.
  #[serde(rename_all = "camelCase")]
  WindowClosed { window_id: u32 },
  /// The window's maximized / minimized / fullscreen state changed (after
  /// the OS applied it). DESKTOP_JS derives `maximize`, `unmaximize`,
  /// `minimize`, `restore`, `enterfullscreen` and `leavefullscreen` from the
  /// difference.
  #[serde(rename_all = "camelCase")]
  WindowState {
    window_id: u32,
    state: WindowStateInfo,
    previous: WindowStateInfo,
  },
  /// Displays were added, removed, rearranged or rescaled, or a work area
  /// changed (`Deno.desktop` "displaychanged").
  DisplayChanged,
  /// What `Deno.desktop.platformFeatures()` reports may have changed
  /// (laufey API 45: on Linux a tray host appeared or went away):
  /// `Deno.desktop` "platformfeatureschanged".
  PlatformFeaturesChanged,
  /// The OS asks the app to quit (laufey API 52): macOS's `terminate:`, or
  /// the session ending. `Deno.desktop` runs its `quit()` for it.
  #[serde(rename_all = "camelCase")]
  QuitRequested { session_end: bool },
  /// What `Deno.desktop.titleBarPreferences()` reports changed (laufey API
  /// 47: the user moved the window buttons, or changed the double-click
  /// action, colour scheme or accent colour): `Deno.desktop`
  /// "titlebarpreferenceschanged".
  TitleBarPreferencesChanged,
  /// Files dragged over / dropped on a window (laufey API 39). `phase` is
  /// `"enter"`, `"over"`, `"leave"` or `"drop"`; `paths` is `None` for
  /// `"leave"` and, on backends that reveal the paths only on the drop, for
  /// `"enter"` / `"over"`; `count` is the number of files.
  #[serde(rename_all = "camelCase")]
  FileDrop {
    window_id: u32,
    phase: String,
    x: f64,
    y: f64,
    paths: Option<Vec<String>>,
    count: usize,
  },
  /// The system clipboard changed (`Deno.desktop.clipboard` "change"); only
  /// while the app listens.
  ClipboardChange,
  /// A registered global shortcut was pressed (laufey API 40;
  /// `Deno.desktop.shortcuts` "shortcut"). `accelerator` is the canonical
  /// form the registration resolved with.
  #[serde(rename_all = "camelCase")]
  Shortcut { accelerator: String },
  #[serde(rename_all = "camelCase")]
  RuntimeError {
    message: String,
    stack: Option<String>,
  },
  #[serde(rename_all = "camelCase")]
  DockMenuClick { id: String },
  #[serde(rename_all = "camelCase")]
  DockReopen { has_visible_windows: bool },
  /// A URL the OS routed to the running app (macOS: a deep link with a scheme
  /// the bundle declares, through the `openURLs` Apple Event), passed through
  /// as delivered. Emitted through [`DesktopLaunchInbox`], so a URL that
  /// arrives before the app listens (a launch link) is held until it does.
  #[serde(rename_all = "camelCase")]
  OpenUrl { url: String },
  /// A file opened with the running app (macOS: Finder "Open With", a double
  /// click on a claimed file type, a drop on the Dock icon; AppKit delivers
  /// it as a `file://` URL, decoded here to a path). Emitted through
  /// [`DesktopLaunchInbox`].
  #[serde(rename_all = "camelCase")]
  OpenFile { path: String },
  /// The app was launched again while running, with laufey's
  /// single-instance lock on: the second process forwarded its arguments
  /// (after the executable name) and working directory, and exited. `urls`
  /// and `files` are the deep links and existing paths found in `args`.
  /// Emitted through [`DesktopLaunchInbox`].
  #[serde(rename_all = "camelCase")]
  SecondInstance {
    args: Vec<String>,
    cwd: String,
    urls: Vec<String>,
    files: Vec<String>,
  },
  #[serde(rename_all = "camelCase")]
  TrayClick { tray_id: u32 },
  #[serde(rename_all = "camelCase")]
  TrayDoubleClick { tray_id: u32 },
  /// A tray event with its detail (laufey API 50): `event` is "click",
  /// "dblclick", "contextmenu" (right), "auxclick" (middle), "mouseenter" or
  /// "mouseleave"; `button` "left", "right" or "middle"; `x` / `y` the cursor
  /// in screen coordinates where the OS says.
  #[serde(rename_all = "camelCase")]
  TrayEvent {
    tray_id: u32,
    event: &'static str,
    button: &'static str,
    shift: bool,
    ctrl: bool,
    alt: bool,
    meta: bool,
    x: Option<i32>,
    y: Option<i32>,
  },
  #[serde(rename_all = "camelCase")]
  TrayMenuClick { tray_id: u32, id: String },
  #[serde(rename_all = "camelCase")]
  NotificationShow { notification_id: u32 },
  /// The body of a live notification was clicked. An action button is
  /// [`DesktopEvent::NotificationAction`] (laufey API 41; before, actions
  /// were folded into this event).
  #[serde(rename_all = "camelCase")]
  NotificationClick { notification_id: u32 },
  /// An action button of a live notification was clicked (laufey API 41).
  #[serde(rename_all = "camelCase")]
  NotificationAction {
    notification_id: u32,
    action: String,
  },
  /// A click on a notification that no live `Notification` object owns:
  /// one an earlier run posted, a scheduled one, or the click that launched
  /// the app (`launch`; laufey API 41). `data` is the notification's data
  /// as JSON text. Emitted through [`DesktopLaunchInbox`].
  #[serde(rename_all = "camelCase")]
  NotificationResponse {
    tag: String,
    action: Option<String>,
    data: Option<String>,
    launch: bool,
  },
  #[serde(rename_all = "camelCase")]
  NotificationClose { notification_id: u32 },
  #[serde(rename_all = "camelCase")]
  NotificationError { notification_id: u32 },
  /// An event of an embedded web view (laufey API 58): `event` is "title",
  /// "url", "load", "console", "focus-change", "new-window" or "closed"
  /// (the last one for the id), `detail` its JSON text, which DESKTOP_JS
  /// parses into the `CustomEvent`'s detail on the `Deno.WebView`. Under
  /// `allowPopups: "window"` (laufey 0.14) a popup view's events come with
  /// the popup's own id after the opener's "new-window" (`disposition:
  /// "popup-window"`, `windowId`, `webviewId`), and its "closed" is
  /// `{"openerId":n}`, which ends only the popup.
  #[serde(rename_all = "camelCase")]
  WebView {
    web_view_id: u32,
    event: String,
    detail: String,
  },
  /// An event of a window's native tree (laufey API 61, the `gpui`
  /// backend): `json` is the host's one JSON object
  /// (`{"node":id,"type":...}`), passed through unparsed. DESKTOP_JS hands
  /// it to the window's "nativetree" listeners as the `CustomEvent`'s
  /// detail, and the renderer parses it. Always delivered: the host already
  /// coalesces scroll and pointer moves to one per frame per node.
  #[serde(rename_all = "camelCase")]
  NativeTree { window_id: u32, json: String },
  /// A WebAuthn ceremony a page started, for the app's provider (laufey
  /// API 63, `LAUFEY_WEBAUTHN_PROVIDER_REQUEST`): `json` is laufey's whole
  /// request document (`id`, `kind`, `origin`, `topOrigin`, `rpId`,
  /// `clientDataJSON`, `clientDataHash`, `mediation`, `options`, …), passed
  /// through unparsed; DESKTOP_JS parses it for the handler
  /// `Deno.desktop.setWebAuthnProvider()` installed and answers once with
  /// `op_desktop_webauthn_provider_respond(request_id, …)`. Never logged:
  /// it carries the page's challenge and client data.
  #[serde(rename_all = "camelCase")]
  WebAuthnRequest { request_id: u64, json: String },
  /// Ceremony `request_id` ended unanswered (the page aborted or navigated,
  /// the view closed, the timeout; `LAUFEY_WEBAUTHN_PROVIDER_CANCEL`): an
  /// answer to it is refused, and DESKTOP_JS aborts the handler's `signal`.
  #[serde(rename_all = "camelCase")]
  WebAuthnCancel { request_id: u64 },
  /// What a page's login forms did, for the app's autofill handler (laufey
  /// API 67, `set_autofill_handler`): `json` is laufey's whole event
  /// document (`id`, `kind`, `webviewId`, `windowId`, `partition`, `frame`,
  /// and the kind's members), passed through unparsed; DESKTOP_JS parses it
  /// for the handler `Deno.desktop.setAutofillHandler()` installed and
  /// answers at most once with `op_desktop_autofill_respond(event_id, …)`.
  /// Never logged: a `"submit"` event carries the fields' values.
  #[serde(rename_all = "camelCase")]
  Autofill { event_id: u64, json: String },
  /// A page's FedCM request for the app's account chooser (laufey API 68,
  /// `LAUFEY_FEDCM_EVENT_REQUEST`): `json` is laufey's whole event document
  /// (`id`, `kind` `"choose"` or `"signin-needed"`, `webviewId`,
  /// `windowId`, `partition`, `rp`, `idp`, `mode`, `context`, and
  /// `accounts` or `loginUrl` / `canRetry`), passed through unparsed;
  /// DESKTOP_JS parses it for the handler `Deno.desktop.setFedcmHandler()`
  /// installed and answers once with `op_desktop_fedcm_respond(request_id,
  /// …)`. Never logged: it carries the user's accounts (names, emails).
  #[serde(rename_all = "camelCase")]
  FedcmRequest { request_id: u64, json: String },
  /// FedCM request `request_id` ended unanswered (the page aborted or
  /// navigated, the view closed; `LAUFEY_FEDCM_EVENT_CANCEL`): an answer to
  /// it is refused, and DESKTOP_JS dispatches `"fedcmcancel"` so the app
  /// closes its chooser.
  #[serde(rename_all = "camelCase")]
  FedcmCancel { request_id: u64 },
  /// Live speech recognition event JSON from the OS engine (laufey API 71).
  #[serde(rename_all = "camelCase")]
  SpeechRecognition { payload: String },
}

/// How many events may wait in the desktop event queue before the ones that
/// can be dropped are: pointer motion and wheel events (and bound-function
/// calls, which are refused with "event channel saturated"). A misbehaving
/// renderer could otherwise flood motion fast enough to OOM the runtime.
const DESKTOP_EVENT_CHANNEL_CAPACITY: usize = 1024;

/// The queue between the backend's threads and the runtime's event loop
/// (`op_desktop_recv_event`).
///
/// It used to be one bounded channel every event went through with
/// `try_send`, so once a burst of motion filled it, *any* event was lost:
/// a `contextMenuClose` dropped that way left `showContextMenu()` pending
/// forever and the next menu refused as busy, a lost `closeRequested` or
/// `pageLoad` desynced the window state the same way. Now:
/// - consecutive pointer-motion, wheel, resize and move events of one window
///   are coalesced into the latest (wheel deltas add up), so a flood of them
///   takes one slot;
/// - only motion and wheel events are dropped when the queue is full, and
///   bound-function calls are refused (the page's call rejects);
/// - every other event is always delivered, in order.
pub struct DesktopEventQueue {
  state: std::sync::Mutex<EventQueueState>,
  notify: tokio::sync::Notify,
}

#[derive(Default)]
struct EventQueueState {
  events: std::collections::VecDeque<DesktopEvent>,
  /// The receiving runtime is gone.
  closed: bool,
}

/// How the queue treats an event when it is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventDelivery {
  /// Dropped (pointer motion, wheel).
  Lossy,
  /// Refused, so the sender can answer (a bound-function call).
  Refusable,
  /// Always queued.
  Always,
}

impl DesktopEvent {
  fn delivery(&self) -> EventDelivery {
    match self {
      DesktopEvent::MouseMove { .. } | DesktopEvent::Wheel { .. } => {
        EventDelivery::Lossy
      }
      // A web view shows a remote page, which can log as fast as it likes:
      // its console messages must not grow the queue without bound.
      DesktopEvent::WebView { event, .. } if event == "console" => {
        EventDelivery::Lossy
      }
      DesktopEvent::BindCall { .. } => EventDelivery::Refusable,
      _ => EventDelivery::Always,
    }
  }

  /// Fold `next` into `self` when it is the same kind of continuous event
  /// for the same window; gives `next` back otherwise.
  fn coalesce(&mut self, next: DesktopEvent) -> Option<DesktopEvent> {
    use DesktopEvent::*;
    let same = match (&*self, &next) {
      (MouseMove { window_id: a, .. }, MouseMove { window_id: b, .. })
      | (
        WindowResize { window_id: a, .. },
        WindowResize { window_id: b, .. },
      )
      | (WindowMove { window_id: a, .. }, WindowMove { window_id: b, .. }) => {
        a == b
      }
      (
        Wheel {
          window_id: a,
          delta_mode: am,
          ..
        },
        Wheel {
          window_id: b,
          delta_mode: bm,
          ..
        },
      ) => a == b && am == bm,
      _ => false,
    };
    if !same {
      return Some(next);
    }
    let merged = match (&*self, next) {
      (
        Wheel {
          delta_x: ax,
          delta_y: ay,
          ..
        },
        Wheel {
          window_id,
          delta_x,
          delta_y,
          delta_mode,
          client_x,
          client_y,
          shift,
          control,
          alt,
          meta,
        },
      ) => Wheel {
        window_id,
        delta_x: ax + delta_x,
        delta_y: ay + delta_y,
        delta_mode,
        client_x,
        client_y,
        shift,
        control,
        alt,
        meta,
      },
      (_, next) => next,
    };
    *self = merged;
    None
  }
}

impl DesktopEventQueue {
  fn lock(&self) -> std::sync::MutexGuard<'_, EventQueueState> {
    self
      .state
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  fn push(
    &self,
    event: DesktopEvent,
  ) -> Result<(), tokio::sync::mpsc::error::TrySendError<DesktopEvent>> {
    use tokio::sync::mpsc::error::TrySendError;
    let mut state = self.lock();
    if state.closed {
      return Err(TrySendError::Closed(event));
    }
    let event = match state.events.back_mut() {
      Some(last) => match last.coalesce(event) {
        None => return Ok(()),
        Some(event) => event,
      },
      None => event,
    };
    if state.events.len() >= DESKTOP_EVENT_CHANNEL_CAPACITY
      && event.delivery() != EventDelivery::Always
    {
      return Err(TrySendError::Full(event));
    }
    state.events.push_back(event);
    drop(state);
    self.notify.notify_one();
    Ok(())
  }

  /// The next event, waiting for one; `None` once closed and drained.
  pub async fn recv(&self) -> Option<DesktopEvent> {
    loop {
      let notified = self.notify.notified();
      {
        let mut state = self.lock();
        if let Some(event) = state.events.pop_front() {
          return Some(event);
        }
        if state.closed {
          return None;
        }
      }
      notified.await;
    }
  }

  /// The next event if one is queued.
  pub fn try_recv(&self) -> Option<DesktopEvent> {
    self.lock().events.pop_front()
  }

  fn close(&self) {
    self.lock().closed = true;
    self.notify.notify_one();
  }
}

/// The sending side of the [`DesktopEventQueue`] (the backend's threads).
#[derive(Clone)]
pub struct DesktopEventTx(Arc<DesktopEventQueue>);

impl DesktopEventTx {
  /// Queue an event without blocking; see [`DesktopEventQueue`] for what is
  /// coalesced, dropped or refused.
  pub fn try_send(
    &self,
    event: DesktopEvent,
  ) -> Result<(), tokio::sync::mpsc::error::TrySendError<DesktopEvent>> {
    self.0.push(event)
  }

  /// A handle that does not keep the queue alive: for callbacks the backend
  /// may hold for the rest of the process (a binding's handler).
  pub fn downgrade(&self) -> WeakDesktopEventTx {
    WeakDesktopEventTx(Arc::downgrade(&self.0))
  }
}

/// See [`DesktopEventTx::downgrade`].
#[derive(Clone)]
pub struct WeakDesktopEventTx(std::sync::Weak<DesktopEventQueue>);

impl WeakDesktopEventTx {
  pub fn upgrade(&self) -> Option<DesktopEventTx> {
    self.0.upgrade().map(DesktopEventTx)
  }
}

/// The receiving side (the runtime). Dropping it closes the queue.
pub struct DesktopEventReceiver(pub Arc<DesktopEventQueue>);

impl Drop for DesktopEventReceiver {
  fn drop(&mut self) {
    self.0.close();
  }
}

#[derive(Clone)]
pub struct DesktopEventSender(pub DesktopEventTx);

impl DesktopEventSender {
  /// Send an event without blocking, logging one the queue drops or refuses.
  pub fn try_send(&self, event: DesktopEvent) {
    if let Err(tokio::sync::mpsc::error::TrySendError::Full(_)) =
      self.0.try_send(event)
    {
      log::warn!(
        "desktop event queue full; dropping a pointer event (renderer producing events faster than runtime can drain)"
      );
    }
  }
}

pub fn create_desktop_event_channel()
-> (DesktopEventSender, DesktopEventReceiver) {
  let queue = Arc::new(DesktopEventQueue {
    state: std::sync::Mutex::new(EventQueueState::default()),
    notify: tokio::sync::Notify::new(),
  });
  (
    DesktopEventSender(DesktopEventTx(queue.clone())),
    DesktopEventReceiver(queue),
  )
}

/// Most launch events (URLs, files, second-instance launches) of one kind
/// held while nothing listens for them. Beyond this the oldest are dropped:
/// the newest is the one the user is waiting on.
const MAX_PENDING_LAUNCH_EVENTS: usize = 64;

/// The kinds of launch event JS subscribes to, by their DOM event type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchEventKind {
  OpenUrl,
  OpenFile,
  SecondInstance,
  NotificationResponse,
  /// A Windows jump-list task's launch (`Deno.dock`'s "menuclick"), from the
  /// app's own arguments or a second instance's.
  DockMenuClick,
}

impl LaunchEventKind {
  fn from_event_type(event_type: &str) -> Option<Self> {
    match event_type {
      "openurl" => Some(Self::OpenUrl),
      "openfile" => Some(Self::OpenFile),
      "secondinstance" => Some(Self::SecondInstance),
      "notificationresponse" => Some(Self::NotificationResponse),
      "dockmenuclick" => Some(Self::DockMenuClick),
      _ => None,
    }
  }
}

#[derive(Default)]
struct LaunchInboxState {
  tx: Option<DesktopEventTx>,
  /// Deep links and files from the process's own arguments.
  launch_urls: Vec<String>,
  launch_files: Vec<String>,
  /// Whether JS took the launch snapshot (`Deno.desktop.launchUrls`).
  launch_taken: bool,
  pending_urls: std::collections::VecDeque<String>,
  pending_files: std::collections::VecDeque<String>,
  pending_second_instances: std::collections::VecDeque<DesktopEvent>,
  pending_notification_responses: std::collections::VecDeque<DesktopEvent>,
  pending_dock_items: std::collections::VecDeque<String>,
  subscribed_urls: bool,
  subscribed_files: bool,
  subscribed_second_instances: bool,
  subscribed_notification_responses: bool,
  /// A browser app (`desktop.app.browser`): http / https links are
  /// delivered too (`Deno.desktop.browserLinks`).
  browser_links: bool,
  subscribed_dock_items: bool,
}

/// Deep links, opened files and second-instance launches on their way to
/// `Deno.desktop`.
///
/// The backend delivers them from the moment the runtime registers its
/// handlers, which is before the app's main module has run, let alone added
/// a listener. So they are buffered here, per kind, until JS subscribes to
/// that kind (the first `openurl` / `openfile` / `secondinstance` listener or
/// `on…` handler on `Deno.desktop`), which drains the buffer into events.
/// After that each one is sent straight into the desktop event channel.
///
/// Launch arguments and the URLs and files that arrived before the app read
/// `Deno.desktop.launchUrls` / `launchFiles` form the launch snapshot
/// instead: reading it takes the buffered URLs and files, so each delivery
/// reaches the app exactly once, as part of the snapshot or as an event.
#[derive(Clone)]
pub struct DesktopLaunchInbox(Arc<std::sync::Mutex<LaunchInboxState>>);

/// The launch snapshot handed to JS once, for `Deno.desktop.launchUrls` and
/// `Deno.desktop.launchFiles`.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchTargetsSnapshot {
  pub urls: Vec<String>,
  pub files: Vec<String>,
  /// Notification responses that arrived before the app listened: the
  /// click that launched it.
  pub notifications: Vec<NotificationResponseInfo>,
}

/// A [`DesktopEvent::NotificationResponse`] in the launch snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationResponseInfo {
  pub tag: String,
  pub action: Option<String>,
  pub data: Option<String>,
  pub launch: bool,
}

impl DesktopLaunchInbox {
  /// `launch_urls` / `launch_files` are the deep links and files in the
  /// process's own arguments (a cold start).
  pub fn new(
    tx: DesktopEventTx,
    launch_urls: Vec<String>,
    launch_files: Vec<String>,
  ) -> Self {
    Self(Arc::new(std::sync::Mutex::new(LaunchInboxState {
      tx: Some(tx),
      launch_urls,
      launch_files,
      ..Default::default()
    })))
  }

  /// Record that http / https links are delivered (a browser app), for
  /// `Deno.desktop.browserLinks`.
  pub fn set_browser_links(&self, on: bool) {
    self.lock().browser_links = on;
  }

  /// Whether http / https links are delivered (a browser app).
  pub fn browser_links(&self) -> bool {
    self.lock().browser_links
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, LaunchInboxState> {
    self
      .0
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// A non-file URL routed to the running app.
  pub fn open_url(&self, url: String) {
    let mut state = self.lock();
    if state.subscribed_urls {
      send_launch_event(&state, DesktopEvent::OpenUrl { url });
    } else {
      push_bounded(&mut state.pending_urls, url, "openurl");
    }
  }

  /// A file opened with the running app.
  pub fn open_file(&self, path: String) {
    let mut state = self.lock();
    if state.subscribed_files {
      send_launch_event(&state, DesktopEvent::OpenFile { path });
    } else {
      push_bounded(&mut state.pending_files, path, "openfile");
    }
  }

  /// A launch forwarded by a second instance.
  pub fn second_instance(
    &self,
    args: Vec<String>,
    cwd: String,
    urls: Vec<String>,
    files: Vec<String>,
  ) {
    let event = DesktopEvent::SecondInstance {
      args,
      cwd,
      urls,
      files,
    };
    let mut state = self.lock();
    if state.subscribed_second_instances {
      send_launch_event(&state, event);
    } else {
      push_bounded(
        &mut state.pending_second_instances,
        event,
        "secondinstance",
      );
    }
  }

  /// A click on a notification no live `Notification` owns (laufey API
  /// 41); see [`DesktopEvent::NotificationResponse`]. One with a field over
  /// the limits a notification is posted with (tag 256 bytes, data 4 KiB;
  /// action id 1 KiB, laufey's cap) is dropped: laufey already drops clicks
  /// it never posted (its arguments carry a per-install MAC), so this is a
  /// second line, and the data stays untrusted input either way.
  pub fn notification_response(
    &self,
    tag: String,
    action: Option<String>,
    data: Option<String>,
    launch: bool,
  ) {
    if tag.len() > MAX_NOTIFICATION_TAG_BYTES
      || data
        .as_ref()
        .is_some_and(|d| d.len() > MAX_NOTIFICATION_DATA_BYTES)
      || action
        .as_ref()
        .is_some_and(|a| a.len() > MAX_NOTIFICATION_ACTION_BYTES)
    {
      log::debug!(
        "desktop: dropped a notification response over the size limits"
      );
      return;
    }
    let event = DesktopEvent::NotificationResponse {
      tag,
      action,
      data,
      launch,
    };
    let mut state = self.lock();
    if state.subscribed_notification_responses {
      send_launch_event(&state, event);
    } else {
      push_bounded(
        &mut state.pending_notification_responses,
        event,
        "notificationresponse",
      );
    }
  }

  /// A Windows jump-list task chosen: its dock menu item's id, from the app's
  /// own launch arguments (the task started it) or a second instance's that
  /// laufey did not turn into the click itself (the app had not set its dock
  /// menu yet). Held until the app listens to `Deno.dock`'s "menuclick", then
  /// delivered as that click. Untrusted input, like any launch argument.
  pub fn dock_menu_click(&self, id: String) {
    let mut state = self.lock();
    if state.subscribed_dock_items {
      send_launch_event(&state, DesktopEvent::DockMenuClick { id });
    } else {
      push_bounded(&mut state.pending_dock_items, id, "dockmenuclick");
    }
  }

  /// The launch snapshot: the process's own deep links and files, plus the
  /// URLs, files and notification responses delivered so far that no
  /// listener has taken. Empty after the first call.
  pub fn take_launch_targets(&self) -> LaunchTargetsSnapshot {
    let mut state = self.lock();
    if state.launch_taken {
      return LaunchTargetsSnapshot::default();
    }
    state.launch_taken = true;
    let mut urls = std::mem::take(&mut state.launch_urls);
    urls.extend(state.pending_urls.drain(..));
    let mut files = std::mem::take(&mut state.launch_files);
    files.extend(state.pending_files.drain(..));
    let notifications = state
      .pending_notification_responses
      .drain(..)
      .filter_map(|event| match event {
        DesktopEvent::NotificationResponse {
          tag,
          action,
          data,
          launch,
        } => Some(NotificationResponseInfo {
          tag,
          action,
          data,
          launch,
        }),
        _ => None,
      })
      .collect();
    LaunchTargetsSnapshot {
      urls,
      files,
      notifications,
    }
  }

  /// Subscribe JS to one kind of launch event (by DOM event type), returning
  /// what was buffered for it, oldest first. Later deliveries of that kind go
  /// through the event channel. Unknown types and repeated subscriptions
  /// return nothing.
  pub fn subscribe(&self, event_type: &str) -> Vec<DesktopEvent> {
    let Some(kind) = LaunchEventKind::from_event_type(event_type) else {
      return Vec::new();
    };
    let mut state = self.lock();
    match kind {
      LaunchEventKind::OpenUrl => {
        state.subscribed_urls = true;
        state
          .pending_urls
          .drain(..)
          .map(|url| DesktopEvent::OpenUrl { url })
          .collect()
      }
      LaunchEventKind::OpenFile => {
        state.subscribed_files = true;
        state
          .pending_files
          .drain(..)
          .map(|path| DesktopEvent::OpenFile { path })
          .collect()
      }
      LaunchEventKind::SecondInstance => {
        state.subscribed_second_instances = true;
        state.pending_second_instances.drain(..).collect()
      }
      LaunchEventKind::NotificationResponse => {
        state.subscribed_notification_responses = true;
        state.pending_notification_responses.drain(..).collect()
      }
      LaunchEventKind::DockMenuClick => {
        state.subscribed_dock_items = true;
        state
          .pending_dock_items
          .drain(..)
          .map(|id| DesktopEvent::DockMenuClick { id })
          .collect()
      }
    }
  }
}

/// The longest action id a notification response may carry (laufey's cap on
/// a click's action id); the tag and data limits are
/// MAX_NOTIFICATION_TAG_BYTES / MAX_NOTIFICATION_DATA_BYTES.
const MAX_NOTIFICATION_ACTION_BYTES: usize = 1024;

fn push_bounded<T>(
  queue: &mut std::collections::VecDeque<T>,
  item: T,
  event_type: &str,
) {
  if queue.len() >= MAX_PENDING_LAUNCH_EVENTS {
    queue.pop_front();
    log::warn!(
      "desktop: more than {MAX_PENDING_LAUNCH_EVENTS} \"{event_type}\" events \
       arrived before the app listened for them; dropping the oldest"
    );
  }
  queue.push_back(item);
}

fn send_launch_event(state: &LaunchInboxState, event: DesktopEvent) {
  let Some(tx) = &state.tx else {
    return;
  };
  // Called on the backend's UI thread, which must not block. These events are
  // rare; the channel is only full when the runtime has stopped draining it.
  if let Err(e) = tx.try_send(event) {
    log::warn!("desktop: dropping a launch event: {e}");
  }
}

/// Who handles a deep-link scheme, as `Deno.desktop.getSchemeOwner()`
/// resolves it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemeOwnerInfo {
  /// `"self"`, `"other"` or `"none"`.
  pub owner: &'static str,
  /// What identifies the current handler, for display.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handler: Option<String>,
}

/// The result of `Deno.desktop.registerScheme()`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemeRegisterInfo {
  /// Whether this app handles the scheme afterwards.
  pub registered: bool,
  /// The handler afterwards: `"self"`, `"other"` or `"none"`.
  pub owner: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub handler: Option<String>,
  /// Why the app does not handle the scheme, when it doesn't.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason: Option<String>,
}

/// The OS registration of the app's deep-link schemes, behind
/// `Deno.desktop.getSchemeOwner()` / `registerScheme()`. Implemented by the
/// desktop runtime (denort_desktop), which puts an
/// `Arc<dyn DesktopSchemeHandlers>` in the op state.
pub trait DesktopSchemeHandlers: Send + Sync + 'static {
  /// Normalize `scheme` and check it is one of the app's declared deep-link
  /// schemes. The error is the message of the `TypeError` the call rejects
  /// with. Cheap: called on the JS thread.
  fn check_scheme(&self, scheme: &str) -> Result<String, String>;
  /// The scheme's current handler. Blocking (registry reads, LaunchServices,
  /// files): called on the blocking pool.
  fn scheme_owner(&self, scheme: &str) -> SchemeOwnerInfo;
  /// Register the app for the scheme: when nobody handles it, to refresh
  /// the app's own registration, or, with `force`, over another app.
  /// Blocking: called on the blocking pool.
  fn register_scheme(&self, scheme: &str, force: bool) -> SchemeRegisterInfo;
}

/// How long a scheme query or registration may take before the call rejects
/// (a backend runs at most a couple of short, individually bounded
/// subprocesses).
const SCHEME_HANDLER_TIMEOUT: std::time::Duration =
  std::time::Duration::from_secs(30);

/// What `Deno.desktop.passkeys.capabilities()` resolves with — the shape of
/// `@clerk/electron-passkeys`' `capabilities()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyCapabilitiesInfo {
  pub platform_authenticator: bool,
  pub security_keys: bool,
}

/// Native passkeys (WebAuthn through the OS platform authenticator), behind
/// `Deno.desktop.passkeys`. Implemented by the desktop runtime
/// (denort_desktop, over laufey), which puts an `Arc<dyn DesktopPasskeys>` in
/// the op state.
///
/// Options and results are JSON strings in the `@clerk/electron-passkeys`
/// wire format, passed through untouched: laufey's backend parses the options
/// strictly and resolves every request with one envelope,
/// `{"ok":true,"credential":{...}}` or
/// `{"ok":false,"error":{"code","message"}}`.
pub trait DesktopPasskeys: Send + Sync + 'static {
  /// May block briefly (Windows asks the WebAuthn service): called on the
  /// blocking pool.
  fn capabilities(&self) -> PasskeyCapabilitiesInfo;
  /// Start a registration (`create`) or authentication ceremony anchored to
  /// `window_id` (0: the focused window). The request is made when this is
  /// called; the future resolves with the envelope and never fails.
  fn request(
    &self,
    create: bool,
    window_id: u32,
    options_json: String,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>>;
}

/// The envelope a runtime without native passkeys answers with (the text of
/// laufey's own not_supported answer).
pub const PASSKEY_NOT_SUPPORTED_ENVELOPE: &str = r#"{"ok":false,"error":{"code":"not_supported","message":"Native passkeys are not supported on this platform."}}"#;

/// What the app's WebAuthn provider is, as a page sees it through
/// `PublicKeyCredential`'s static methods (laufey API 63,
/// `LAUFEY_WEBAUTHN_PROVIDER_*`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WebAuthnProviderFlagsInfo {
  /// A user-verifying platform authenticator
  /// (`isUserVerifyingPlatformAuthenticatorAvailable()` is true).
  pub platform: bool,
  /// Answers `mediation: "conditional"` requests
  /// (`isConditionalMediationAvailable()` is true).
  pub conditional: bool,
}

/// The answer a ceremony gets when the provider can't or won't answer it (a
/// handler that threw, returned nothing usable, was replaced or removed, or a
/// request the runtime could not deliver): WebAuthn's own refusal.
pub const WEBAUTHN_PROVIDER_NOT_ALLOWED: &str =
  r#"{"type":"error","name":"NotAllowedError"}"#;

/// The message of every platform-authenticator call on a backend without
/// one (CEF, Winit, iOS, or outside a desktop app).
pub const AUTHENTICATOR_NOT_SUPPORTED_MESSAGE: &str =
  "this backend has no platform authenticator";

/// What `Deno.desktop.authenticator.capabilities()` resolves with (laufey
/// API 64, `LAUFEY_AUTHENTICATOR_CAP_*`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatorCapabilitiesInfo {
  /// `verifyUser()` can ask the user now.
  pub user_verification: bool,
  /// The key calls work.
  pub keys: bool,
  /// `keys.create()` makes Secure Enclave keys (macOS, signed with a
  /// keychain access group).
  pub secure_enclave: bool,
  /// `keys.create()` makes TPM keys (Windows).
  pub tpm: bool,
  /// `requireUserVerification` is enforced by the OS on the key itself;
  /// elsewhere laufey verifies the user before each signature.
  pub bound_user_verification: bool,
  /// Why user verification or hardware keys are missing.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason: Option<String>,
}

impl AuthenticatorCapabilitiesInfo {
  /// A backend without a platform authenticator.
  pub fn none() -> Self {
    Self {
      reason: Some(AUTHENTICATOR_NOT_SUPPORTED_MESSAGE.to_string()),
      ..Default::default()
    }
  }
}

/// How `Deno.desktop.authenticator.verifyUser()` ended (laufey API 64,
/// `LAUFEY_USER_VERIFICATION_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserVerificationResult {
  /// The OS verified the user.
  Verified,
  /// Dismissed, or not answered within the timeout.
  Cancelled,
  /// Nothing here can verify the user.
  Unavailable,
  /// Not verified (wrong password, too many attempts), or bad arguments.
  Failed,
}

impl UserVerificationResult {
  /// The name `verifyUser()` resolves with.
  pub fn as_str(self) -> &'static str {
    match self {
      UserVerificationResult::Verified => "verified",
      UserVerificationResult::Cancelled => "cancelled",
      UserVerificationResult::Unavailable => "unavailable",
      UserVerificationResult::Failed => "failed",
    }
  }
}

/// What `Deno.desktop.authenticator.verifyUser()` resolves with: the result's
/// name and, for anything but `verified`, the OS's or laufey's reason when it
/// gave one (nothing here can verify, the polkit action isn't installed, ...).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UserVerificationInfo {
  pub result: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason: Option<String>,
}

impl UserVerificationInfo {
  pub fn new(result: UserVerificationResult, reason: Option<String>) -> Self {
    Self {
      result: result.as_str(),
      reason: if result == UserVerificationResult::Verified {
        None
      } else {
        reason.filter(|r| !r.is_empty())
      },
    }
  }
}

/// The longest key tag (`LAUFEY_KEY_MAX_TAG_BYTES`).
pub const AUTHENTICATOR_KEY_MAX_TAG_BYTES: usize = 128;
/// The most bytes `keys.sign()` signs (`LAUFEY_KEY_MAX_SIGN_BYTES`).
pub const AUTHENTICATOR_KEY_MAX_SIGN_BYTES: usize = 65536;

/// A key tag as laufey takes it: 1 to 128 of `A-Z a-z 0-9 . _ -`.
pub fn authenticator_key_tag_valid(tag: &str) -> bool {
  !tag.is_empty()
    && tag.len() <= AUTHENTICATOR_KEY_MAX_TAG_BYTES
    && tag
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A call of `Deno.desktop.authenticator.keys` (laufey API 64), as
/// DESKTOP_JS passes it. Binary members are unpadded base64url strings,
/// as in laufey's documents.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatorKeyRequest {
  /// `"create"`, `"sign"`, `"get"`, `"delete"` or `"list"`.
  pub op: String,
  /// The key's tag (every op but `list`).
  #[serde(default)]
  pub tag: String,
  /// `list`: the tag prefix (`""`: every key).
  #[serde(default)]
  pub prefix: String,
  /// `create`: every signature needs the user verified.
  #[serde(default)]
  pub require_user_verification: bool,
  /// `create`: Secure Enclave or TPM only, never a software key.
  #[serde(default)]
  pub hardware_only: bool,
  /// `sign`: the window that owns the verification prompt (0: the app's
  /// foreground or first visible window).
  #[serde(default)]
  pub window_id: u32,
  /// `sign`: the data, base64url (WebAuthn: `authenticatorData ||
  /// clientDataHash`).
  #[serde(default)]
  pub data: String,
  /// `sign`: `"der"` (an X9.62 `Ecdsa-Sig-Value`, what WebAuthn's ES256
  /// signatures are; the default) or `"raw"` (`r || s`, 64 bytes).
  #[serde(default)]
  pub format: Option<String>,
  /// `sign`: the verification prompt (`""`: laufey's default text).
  #[serde(default)]
  pub prompt: String,
  /// `sign`: the polkit action (Linux).
  #[serde(default)]
  pub polkit_action: Option<String>,
  /// `sign`: the verification timeout (0: 120 s).
  #[serde(default)]
  pub timeout_ms: u32,
}

impl AuthenticatorKeyRequest {
  /// `sign` writes the raw `r || s` form.
  pub fn raw_signature(&self) -> bool {
    self.format.as_deref() == Some("raw")
  }

  /// What laufey would refuse as bad arguments, refused here first with the
  /// same status (`failed`): an unknown op, a tag laufey doesn't take, a
  /// format that isn't `der` / `raw`, data that is empty or past the limit
  /// (4 base64url characters per 3 bytes, so a longer string can't decode
  /// into it).
  pub fn check(&self) -> Result<(), String> {
    match self.op.as_str() {
      "list" => return Ok(()),
      "create" | "sign" | "get" | "delete" => {}
      other => return Err(format!("unknown key op {other}")),
    }
    if !authenticator_key_tag_valid(&self.tag) {
      return Err(
        "the tag must be 1 to 128 characters of A-Z, a-z, 0-9, '.', '_' \
         and '-'"
          .to_string(),
      );
    }
    if self.op == "sign" {
      if !matches!(self.format.as_deref(), None | Some("der") | Some("raw")) {
        return Err("the signature format must be \"der\" or \"raw\"".into());
      }
      if self.data.is_empty() {
        return Err("the data is empty".to_string());
      }
      if self.data.len() > AUTHENTICATOR_KEY_MAX_SIGN_BYTES.div_ceil(3) * 4 {
        return Err("the data is too long".to_string());
      }
    }
    Ok(())
  }
}

/// Why a key call didn't do what was asked (laufey API 64, `LAUFEY_KEY_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthenticatorKeyError {
  /// This backend has no platform authenticator.
  NotSupported,
  /// No key with that tag.
  NotFound(String),
  /// The OS facility can't answer: the reason says which and what to do.
  Unavailable(String),
  /// Bad arguments, or the OS call failed.
  Failed(String),
  /// `sign`: the user didn't verify.
  Cancelled(String),
  /// `create`: the tag is taken.
  Exists(String),
}

/// The wire shape of a key call's outcome, which DESKTOP_JS turns into the
/// value or a typed error: `status` is `"ok"` (`value` the key document,
/// the signature or the key list as JSON text; `null` for `delete`),
/// `"notFound"` (`Deno.errors.NotFound`), `"exists"`
/// (`Deno.errors.AlreadyExists`), `"unavailable"`
/// (`Deno.errors.NotSupported` with the reason), `"cancelled"` (an
/// `AbortError`), `"failed"` (an `Error`) or `"unsupported"` (no platform
/// authenticator: `Deno.errors.NotSupported`).
#[derive(Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatorKeyResultInfo {
  pub status: &'static str,
  pub value: Option<String>,
  pub reason: Option<String>,
}

impl From<Result<Option<String>, AuthenticatorKeyError>>
  for AuthenticatorKeyResultInfo
{
  fn from(r: Result<Option<String>, AuthenticatorKeyError>) -> Self {
    use AuthenticatorKeyError as E;
    let (status, value, reason) = match r {
      Ok(v) => ("ok", v, None),
      Err(E::NotSupported) => ("unsupported", None, None),
      Err(E::NotFound(r)) => ("notFound", None, Some(r)),
      Err(E::Unavailable(r)) => ("unavailable", None, Some(r)),
      Err(E::Failed(r)) => ("failed", None, Some(r)),
      Err(E::Cancelled(r)) => ("cancelled", None, Some(r)),
      Err(E::Exists(r)) => ("exists", None, Some(r)),
    };
    AuthenticatorKeyResultInfo {
      status,
      value,
      reason,
    }
  }
}

/// The platform authenticator (laufey API 64): the OS verifying the user and
/// P-256 signing keys the OS holds, behind `Deno.desktop.authenticator`, for
/// an app that is the authenticator behind its WebAuthn provider
/// (`Deno.desktop.setWebAuthnProvider`). Implemented by the desktop runtime
/// (denort_desktop, over laufey), which puts an `Arc<dyn
/// DesktopAuthenticator>` in the op state. Every method BLOCKS (on the OS,
/// and `verify_user` / a signature with user verification on the user, for
/// up to the timeout): the ops call them on the blocking pool, never on the
/// JavaScript thread, and laufey never on its UI thread.
pub trait DesktopAuthenticator: Send + Sync + 'static {
  /// What exists here, and why something is missing. Asks the OS: may take
  /// a few seconds.
  fn capabilities(&self) -> AuthenticatorCapabilitiesInfo;
  /// Asks the OS to verify the user, `prompt` shown in its prompt (on Linux
  /// the message of `polkit_action`, an action the app installs), the
  /// prompt owned by `window_id`'s window where the OS has one (Windows
  /// Hello; 0: the app's foreground window), within `timeout_ms` (0: 120 s).
  /// Returns once the OS has answered: the result and, when it gave one,
  /// the reason.
  fn verify_user(
    &self,
    window_id: u32,
    prompt: &str,
    polkit_action: Option<&str>,
    timeout_ms: u32,
  ) -> (UserVerificationResult, Option<String>);
  /// A key call, checked by [`AuthenticatorKeyRequest::check`] first: the
  /// key document (`create`, `get`), the signature as base64url (`sign`),
  /// the key list as a JSON array (`list`) or `None` (`delete`).
  fn key(
    &self,
    request: &AuthenticatorKeyRequest,
  ) -> Result<Option<String>, AuthenticatorKeyError>;
}

/// What `Deno.desktop.authSession.capabilities()` resolves with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSessionCapabilitiesInfo {
  /// An OS auth session exists (macOS 10.15+).
  pub supported: bool,
  /// `ephemeral: true` is honored.
  pub ephemeral: bool,
  /// An https callback URL works (macOS 14.4+, with an associated domain).
  pub https_callback: bool,
}

/// How a `Deno.desktop.authSession.start()` ended: the callback URL, or an
/// error `code` (`cancelled`, `not_supported`, `invalid`, `busy`, `failed`)
/// and `message`, which the JS side turns into a rejection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSessionOutcome {
  pub ok: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub message: Option<String>,
}

impl AuthSessionOutcome {
  pub fn success(url: String) -> Self {
    Self {
      ok: true,
      url: Some(url),
      code: None,
      message: None,
    }
  }

  pub fn error(code: &str, message: impl Into<String>) -> Self {
    Self {
      ok: false,
      url: None,
      code: Some(code.to_string()),
      message: Some(message.into()),
    }
  }
}

/// The message a runtime without an OS auth session answers with.
pub const AUTH_SESSION_NOT_SUPPORTED_MESSAGE: &str = "this platform has no OS auth session; open the system browser and receive the redirect through a loopback or custom-scheme listener (RFC 8252)";

/// OS auth sessions (`ASWebAuthenticationSession` on macOS), behind
/// `Deno.desktop.authSession`. Implemented by the desktop runtime
/// (denort_desktop, over laufey), which puts an `Arc<dyn DesktopAuthSession>`
/// in the op state.
pub trait DesktopAuthSession: Send + Sync + 'static {
  fn capabilities(&self) -> AuthSessionCapabilitiesInfo;
  /// Start a session at `url` ending at `callback` (a custom scheme or an
  /// https URL), anchored to `window_id` (0: the key window). The session
  /// starts when this is called; the future never fails.
  fn start(
    &self,
    window_id: u32,
    url: String,
    callback: String,
    ephemeral: bool,
  ) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = AuthSessionOutcome> + Send>,
  >;
  /// End the running session as `cancelled` (the app gave up on it): its
  /// sheet closes and its `start` future resolves with the `cancelled`
  /// outcome, exactly once. Returns false, and does nothing, when no session
  /// is running (always so where sessions are not supported).
  fn cancel(&self) -> bool;
}

/// Running native code on the app's UI thread, behind
/// `Deno.desktop.runOnMainThread`. Implemented by the desktop runtime (over
/// laufey's `dispatch_ui_task`), which puts an `Arc<dyn DesktopMainThread>`
/// in the op state.
pub trait DesktopMainThread: Send + Sync + 'static {
  /// Call `function(context)`, a C function `void* (*)(void*)`, on the UI
  /// thread. Resolves with its pointer-sized return value, or with an error
  /// message when the UI thread is gone (the app is quitting) and the
  /// function was not called.
  ///
  /// # Safety
  ///
  /// `function` must be the address of a function with that signature that
  /// is safe to call on the UI thread with `context`.
  unsafe fn call(
    &self,
    function: usize,
    context: usize,
  ) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<usize, String>> + Send>,
  >;
}

/// Which documents may call a binding, beyond the app's own (see
/// [`bind_call_allowed`]): `BrowserWindow.bind(name, fn, { origins })`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BindOrigins {
  /// Only the app's own origins (the default).
  #[default]
  App,
  /// Any document, `null` (opaque) origins included (`origins: "*"`).
  Any,
  /// The app's origins and these serialized origins (`origins: [...]`).
  List(Vec<String>),
}

/// The most origins one binding may list.
const MAX_BIND_ORIGINS: usize = 64;

impl BindOrigins {
  /// `options.origins` as DESKTOP_JS's `bind()` hands it to the (fast)
  /// native method: `""` (not given), `"*"`, or the listed origins, one per
  /// line (an origin has no line break).
  fn from_spec(spec: &str) -> Result<Self, deno_error::JsErrorBox> {
    match spec {
      "" => Ok(BindOrigins::App),
      "*" => Ok(BindOrigins::Any),
      list => {
        let list: Vec<&str> = list.split('\n').collect();
        if list.len() > MAX_BIND_ORIGINS {
          return Err(deno_error::JsErrorBox::type_error(format!(
            "a binding lists at most {MAX_BIND_ORIGINS} origins"
          )));
        }
        let mut out = Vec::with_capacity(list.len());
        for origin in list {
          out.push(serialize_bind_origin(origin).ok_or_else(|| {
            deno_error::JsErrorBox::type_error(format!(
              "not an origin (scheme://host[:port], or \"null\"): {origin:?}"
            ))
          })?);
        }
        Ok(BindOrigins::List(out))
      }
    }
  }
}

/// `origin` as browsers serialize it (lowercase scheme and host, the port
/// only when it isn't the scheme's default): what laufey reports for the
/// calling document, so the two compare exactly. `"null"` stays `"null"`.
/// `None` for anything with a path, query, credentials, or not a URL.
pub fn serialize_bind_origin(origin: &str) -> Option<String> {
  if origin == "null" {
    return Some(origin.to_string());
  }
  if origin.contains('\0') || origin.ends_with('/') {
    return None;
  }
  let url = deno_core::url::Url::parse(origin).ok()?;
  if url.path() != "/" && !url.path().is_empty()
    || url.query().is_some()
    || url.fragment().is_some()
    || !url.username().is_empty()
    || url.password().is_some()
  {
    return None;
  }
  let host = url.host_str()?;
  Some(match url.port() {
    Some(port) => format!("{}://{host}:{port}", url.scheme()),
    None => format!("{}://{host}", url.scheme()),
  })
}

/// Whether a document at `origin` (laufey's serialization of the calling
/// document's origin) may call a binding: one of the app's own `trusted`
/// origins (the app origin, and a development run's dev server), or one the
/// binding opted into. A page the app navigated to elsewhere (a remote site,
/// an identity provider) kept every binding before. An empty origin (a
/// backend that reports none) is never trusted.
pub fn bind_call_allowed(
  origin: &str,
  trusted: &[String],
  extra: &BindOrigins,
) -> bool {
  if origin.is_empty() {
    return matches!(extra, BindOrigins::Any);
  }
  if trusted.iter().any(|t| t == origin) {
    return true;
  }
  match extra {
    BindOrigins::App => false,
    BindOrigins::Any => true,
    BindOrigins::List(list) => list.iter().any(|o| o == origin),
  }
}

/// A pending call from the webview to a bound Deno function.
pub struct PendingBindCall {
  pub name: String,
  pub args: Vec<DesktopValue>,
  pub response: tokio::sync::oneshot::Sender<Result<DesktopValue, String>>,
}

type BindResponseSender =
  tokio::sync::oneshot::Sender<Result<DesktopValue, String>>;

/// The rejection a bind call gets once the page that made it is gone.
pub const BIND_CALL_PAGE_GONE: &str =
  "the page that called this binding has navigated away or closed";

/// A bind call waiting for the app's answer.
struct PendingBind {
  response: BindResponseSender,
  window_id: u32,
  /// The window's completed page loads when the call arrived.
  page_loads: u64,
}

#[derive(Default)]
struct PendingBindState {
  calls: HashMap<u32, PendingBind>,
  /// Completed page loads per window ([`PendingBindResponses::page_loaded`]).
  page_loads: HashMap<u32, u64>,
}

/// The bind calls (page to app) waiting for the app's answer, by call id.
///
/// A call leaves when the app answers it ([`Self::take`]), when nothing
/// waits for the answer any more (pruned on the next register), or when the
/// page that made it is gone ([`Self::page_loaded`], [`Self::window_gone`]):
/// a handler that never settles must not keep its entry, and the page's
/// promise, forever.
#[derive(Clone, Default)]
pub struct PendingBindResponses(Arc<std::sync::Mutex<PendingBindState>>);

impl PendingBindResponses {
  pub fn new() -> Self {
    Self::default()
  }

  /// Takes the sender of call `call_id`, if it is still waiting.
  pub fn take(&self, call_id: u32) -> Option<BindResponseSender> {
    self
      .0
      .lock()
      .unwrap()
      .calls
      .remove(&call_id)
      .map(|call| call.response)
  }

  /// How many calls are waiting.
  pub fn len(&self) -> usize {
    self.0.lock().unwrap().calls.len()
  }

  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }

  /// A page finished loading in `window_id`. Bind calls come only from a
  /// window's top-level document, and nothing identifies the document a call
  /// came from: a call that arrived after load `n` completed may be from the
  /// page load `n + 1` shows, which can call before its own load completes.
  /// Calls that arrived before load `n` completed are from documents the
  /// window no longer shows once load `n + 1` has: they are rejected with
  /// [`BIND_CALL_PAGE_GONE`].
  pub fn page_loaded(&self, window_id: u32) {
    let mut state = self.0.lock().unwrap();
    let loads = state.page_loads.entry(window_id).or_insert(0);
    *loads += 1;
    let current = *loads;
    reject_calls(&mut state.calls, |call| {
      call.window_id == window_id && call.page_loads + 1 < current
    });
  }

  /// `window_id` was destroyed: its calls are rejected with
  /// [`BIND_CALL_PAGE_GONE`].
  pub fn window_gone(&self, window_id: u32) {
    let mut state = self.0.lock().unwrap();
    state.page_loads.remove(&window_id);
    reject_calls(&mut state.calls, |call| call.window_id == window_id);
  }
}

fn reject_calls(
  calls: &mut HashMap<u32, PendingBind>,
  gone: impl Fn(&PendingBind) -> bool,
) {
  let ids: Vec<u32> = calls
    .iter()
    .filter(|(_, call)| gone(call))
    .map(|(id, _)| *id)
    .collect();
  for id in ids {
    if let Some(call) = calls.remove(&id) {
      let _ = call.response.send(Err(BIND_CALL_PAGE_GONE.to_string()));
    }
  }
}

static BIND_CALL_COUNTER: AtomicU32 = AtomicU32::new(1);

/// Assign a call_id for a bind call from `window_id` and register its
/// response sender. Returns the call_id to embed in the
/// `DesktopEvent::BindCall`. Calls whose receiver is gone (nobody waits for
/// their answer any more) are dropped first.
pub fn register_bind_call(
  responses: &PendingBindResponses,
  window_id: u32,
  response: BindResponseSender,
) -> u32 {
  let call_id = BIND_CALL_COUNTER.fetch_add(1, Ordering::Relaxed);
  let mut state = responses.0.lock().unwrap();
  state.calls.retain(|_, call| !call.response.is_closed());
  let page_loads = state.page_loads.get(&window_id).copied().unwrap_or(0);
  state.calls.insert(
    call_id,
    PendingBind {
      response,
      window_id,
      page_loads,
    },
  );
  call_id
}

/// Trait for desktop window operations. Implemented by the desktop
/// runtime (denort_desktop) to bridge to the laufey backend.
///
/// All per-window methods take a `window_id` identifying the target window.
/// A window's state (`BrowserWindow.isMaximized()` etc.).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowStateInfo {
  pub maximized: bool,
  pub minimized: bool,
  pub fullscreen: bool,
}

/// What `BrowserWindow` state methods ask the backend to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
  Maximize,
  Unmaximize,
  Minimize,
  Restore,
  EnterFullscreen,
  LeaveFullscreen,
}

/// A rectangle in the backend's screen space (the `getPosition` space).
#[derive(
  Debug,
  Clone,
  Copy,
  Default,
  PartialEq,
  Eq,
  serde::Serialize,
  serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub struct DesktopRect {
  pub x: i32,
  pub y: i32,
  pub width: i32,
  pub height: i32,
}

/// One display (`Deno.desktop.screens()`).
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenInfo {
  pub id: i64,
  pub bounds: DesktopRect,
  pub work_area: DesktopRect,
  pub scale_factor: f64,
  pub is_primary: bool,
}

/// `Deno.desktop.windowCapabilities()`: what this backend can do on this OS.
/// A setter for something reported `false` changes nothing (and returns
/// `false` where it returns a boolean).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowCapabilitiesInfo {
  pub state: bool,
  pub state_events: bool,
  pub size_constraints: bool,
  pub screens: bool,
  pub display_events: bool,
  pub title_bar_hidden: bool,
  pub title_bar_hidden_inset: bool,
  pub window_button_position: bool,
  pub mica: bool,
  pub acrylic: bool,
  pub tabbed: bool,
  pub vibrancy: bool,
  /// `setVibrancy(material, { state })` is honoured (laufey API 62; macOS
  /// WKWebView): `"active"` blurs a window that is not key, such as a
  /// non-activating overlay.
  pub vibrancy_state: bool,
  /// `setVibrancy(material, { cornerRadius })` rounds the backdrop and the
  /// page to exactly that radius (laufey API 62; macOS WKWebView). Windows 11
  /// maps a radius to DWM's square / small / round corners without this.
  pub vibrancy_corner_radius: bool,
  pub normal_bounds: bool,
  pub keep_alive: bool,
  pub set_position: bool,
  /// The `dragenter` / `dragover` / `dragleave` / `drop` window events fire
  /// (laufey API 39).
  pub file_drop: bool,
  /// `dragenter` / `dragover` already carry the paths (WebView2 reveals them
  /// only on the drop).
  pub file_drop_enter_paths: bool,
  /// `BrowserWindow.startDrag` works.
  pub file_drag_out: bool,
  /// `Deno.desktop.dialog` works.
  pub file_dialogs: bool,
  /// One open dialog can pick files and directories (macOS).
  pub file_dialog_files_and_directories: bool,
  /// A dialog given a window is modal to it.
  pub file_dialog_modal: bool,
  /// `Deno.desktop.dialog.showMessageBox` works, with no window open too
  /// (laufey API 54).
  pub message_dialogs: bool,
  /// `setBackgroundMaterial("blur")` works: the compositor blurs behind the
  /// window (KWin's blur on KDE Plasma; laufey `BACKDROP_BLUR`).
  pub blur: bool,
  // --- Overlay windows (laufey API 50) ---
  /// `setIgnoreMouseEvents(true)` lets clicks through the window.
  pub click_through: bool,
  /// `setIgnoreMouseEvents(true, { forward: true })` still reports mouse
  /// moves to the window (macOS).
  pub click_through_forward: bool,
  /// `setHitRegion(rects)` works.
  pub hit_region: bool,
  /// `setVisibleOnAllWorkspaces(true)` works.
  pub visible_on_all_workspaces: bool,
  /// ... and `{ visibleOnFullScreen: true }` too (macOS).
  pub visible_on_full_screen: bool,
  /// `setSkipTaskbar()` works.
  pub skip_taskbar: bool,
  /// `setAlwaysOnTop(true, level)` distinguishes the levels (macOS; one
  /// floating level elsewhere).
  pub always_on_top_levels: bool,
  /// A `transparent: true` window shows what is behind it.
  pub transparent: bool,
  /// An `overlay: true` window is a wlr-layer-shell surface (Linux Wayland).
  pub layer_shell: bool,
  /// `setPosition` on an `overlay` window takes screen coordinates and
  /// anchors it to the nearest edges of its display, clear of the panels.
  pub layer_shell_edge_anchor: bool,
  /// `Deno.dock.setActivationPolicy()` works (macOS).
  pub activation_policy: bool,
  /// `noActivate: true` makes a real non-activating panel.
  pub non_activating: bool,
  /// `Deno.desktop.speech` speaks through the OS engine (laufey API 50); the
  /// engine itself may still be missing (Linux without speech-dispatcher).
  pub text_to_speech: bool,
  /// `BrowserWindow.setTitleVisibility("hidden")` hides the title text and
  /// keeps the native title bar (laufey API 57): macOS, Windows, and Linux
  /// where GTK draws the title bars (client-side decorations).
  pub title_visibility: bool,
  /// `BrowserWindow.setToolbarStyle()` works (laufey API 57, macOS 11+).
  pub toolbar_style: bool,
  /// `Deno.desktop.windowOrder()` answers (laufey API 60): macOS, Windows,
  /// Linux on X11. No Wayland compositor tells a client how windows stack.
  pub window_order: bool,
  /// `Deno.desktop.pointer()` answers (laufey API 60): macOS, Windows, Linux
  /// on X11. A Wayland client learns the pointer only inside its surfaces.
  pub pointer: bool,
  /// `BrowserWindow.nativeTree.commit()` works (laufey API 61): the batch
  /// format the backend takes, `null` where it has no native tree (every
  /// backend but `gpui`).
  pub native_tree: Option<NativeTreeCapabilityInfo>,
  /// OS-attached child windows (`BrowserWindowOptions.parent`, laufey API 70)
  /// work with z-ordering above the parent and positioning: macOS, Windows,
  /// Linux on X11.
  pub child_window: bool,
  /// Native OS speech recognition (`Deno.desktop.speechRecognition`, laufey
  /// API 71): `SFSpeechRecognizer` on macOS, WinRT `SpeechRecognizer` on
  /// Windows.
  pub speech_recognition: bool,
}

/// `setVibrancy` / `setBackgroundMaterial`'s options (laufey API 62's
/// `set_window_backdrop_ex`). The default is what a call without them gives.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BackdropOptions {
  /// laufey's `LAUFEY_VIBRANCY_STATE_*` (NSVisualEffectState): 0 follows the
  /// window's key state, 1 always blurs, 2 never does. Vibrancy only.
  pub vibrancy_state: i32,
  /// Round the window's corners to this many points (CSS pixels at zoom 1);
  /// `None` leaves them as the OS draws them. Finite and 0 or more; laufey
  /// clamps a huge one to half the window's shorter side.
  pub corner_radius: Option<f64>,
}

impl BackdropOptions {
  /// The options DESKTOP_JS passes (`state` 0..=2, `corner_radius` -1 for
  /// none), or `None` for values it never sends: an unknown state, a NaN,
  /// infinite or negative radius other than the -1 sentinel.
  pub fn from_js(state: i32, corner_radius: f64) -> Option<Self> {
    if !(0..=2).contains(&state) {
      return None;
    }
    let corner_radius = if corner_radius == -1.0 {
      None
    } else if corner_radius.is_finite() && corner_radius >= 0.0 {
      Some(corner_radius)
    } else {
      return None;
    };
    Some(Self {
      vibrancy_state: state,
      corner_radius,
    })
  }
}

/// `windowCapabilities().nativeTree`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTreeCapabilityInfo {
  /// The batch format version (`1`: "NTB1").
  pub version: u32,
}

/// Why a backend did not take a native tree batch
/// ([`DesktopApi::native_tree_commit`]; laufey's `NativeTreeError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeTreeCommitError {
  /// The backend has no native tree.
  Unsupported,
  /// The batch doesn't decode; none of it was applied and the tree stays
  /// at the last good state.
  Malformed,
  /// No such window (closed).
  NoWindow,
  /// A code this runtime doesn't know.
  Other(i32),
}

/// The exception `BrowserWindow.nativeTree.commit()` throws for `error`.
fn native_tree_commit_error(error: NativeTreeCommitError) -> JsErrorBox {
  match error {
    NativeTreeCommitError::Unsupported => JsErrorBox::new(
      "NotSupported",
      "this backend has no native tree (see Deno.desktop.windowCapabilities().nativeTree)",
    ),
    NativeTreeCommitError::Malformed => JsErrorBox::type_error(
      "malformed native tree batch: none of it was applied",
    ),
    NativeTreeCommitError::NoWindow => {
      JsErrorBox::new("BadResource", "the window is closed")
    }
    NativeTreeCommitError::Other(code) => {
      JsErrorBox::generic(format!("native tree commit failed ({code})"))
    }
  }
}

/// `Deno.desktop.pointer()` (laufey API 60, DENEXT.md item 463): where the
/// pointer is on the screen (in `BrowserWindow.getPosition()`'s space), the
/// buttons held (a DOM `MouseEvent.buttons`) and the app's window under it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerInfo {
  pub x: i32,
  pub y: i32,
  pub buttons: u32,
  /// `None`: over another application's window, the desktop, a menu, or a
  /// window that lets clicks through.
  pub window_id: Option<u32>,
}

/// `Deno.desktop.webViewCapabilities()` (laufey API 58): whether windows can
/// hold embedded web views here, and what they can do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewCapabilitiesInfo {
  /// `BrowserWindow.createWebView()` works.
  pub supported: bool,
  /// `"cef"`, `"wkwebview"`, `"webview2"` or `"webkitgtk"`; `None` (null)
  /// when unsupported.
  pub engine: Option<&'static str>,
  /// `WebView.capture()` works.
  pub capture: bool,
  /// `WebView.evaluate()` works.
  pub evaluate: bool,
  /// A partition that is not `"ephemeral"` / `"ephemeral:*"` is kept on
  /// disk (else every partition lives in memory).
  pub persistent_partitions: bool,
  /// `permissions: "ask"` prompts (else it refuses like `"deny"`).
  pub permission_prompts: bool,
  /// `raise()` / `lower()` / `setZOrder()` reorder the window's views.
  pub z_order: bool,
  /// `setZoom()` / `getZoom()`.
  pub zoom: bool,
  /// `find()` / `stopFind()` and the "find-result" event.
  pub find: bool,
  /// `openDevTools()`.
  pub dev_tools: bool,
  /// The "context-menu" event and `contextMenu: "app"`.
  pub context_menu: bool,
  /// `print()`.
  pub print: bool,
  /// `clipboardRead` / `clipboardWrite` are honored.
  pub clipboard: bool,
  /// The app menu's accelerators reach the menu before the view's page.
  pub menu_accelerators: bool,
  /// A keydown the page didn't handle is reported ("key", `forwarded:
  /// false`).
  pub unhandled_keys: bool,
  /// `forwardKeys` / `setForwardKeys()` take keys from the page ("key",
  /// `forwarded: true`).
  pub forward_keys: bool,
  /// `WebView.blur()` hands the keyboard back to the window's page (laufey
  /// 0.8.1).
  pub blur: bool,
  /// A forwarded keydown's keyup comes as a "key" event with `type:
  /// "keyup"` (laufey 0.8.1).
  pub key_up: bool,
  /// A `forwardKeys` entry with a leading `!` is matched before the app
  /// menu's accelerators (laufey 0.8.1).
  pub forward_keys_before_menu: bool,
  /// `downloads: "app"`: "download" events the app decides with
  /// `WebView.controlDownload()` (laufey API 59).
  pub download_events: bool,
  /// `controlDownload(id, "pause" | "resume")` (laufey API 59).
  pub download_pause: bool,
  /// `permissions: "app"`: "permission-request" events the app answers with
  /// `WebView.respondToPermissionRequest()` (laufey API 59).
  pub permission_requests: bool,
  /// WebAuthn in a view's page for any relying party (laufey 0.12.0):
  /// `"platform"` (the OS platform authenticator and passkey sheet; security
  /// keys usually too), `"security-key"` (roaming security keys only), or
  /// `None`, serialized as `false` (the engine refuses or cannot show the
  /// ceremony for an arbitrary relying party).
  #[serde(serialize_with = "serialize_str_or_false")]
  pub webauthn: Option<&'static str>,
  /// `Deno.desktop.setWebAuthnProvider()` works: the app's handler receives
  /// the ceremonies pages start in views and in windows' own pages (laufey
  /// API 63: WebKitGTK, WKWebView on macOS 11+, WebView2; never CEF).
  pub webauthn_provider: bool,
  /// `allowPopups: "window"`: a popup opens in a new window with a view of
  /// its own, reported by the opener's "new-window" event (`disposition:
  /// "popup-window"`, laufey 0.14, `LAUFEY_WEBVIEW_CAP_POPUP_WINDOWS`).
  pub popup_windows: bool,
  /// `Deno.desktop.clearBrowsingData()` works (laufey API 65,
  /// `LAUFEY_WEBVIEW_CAP_CLEAR_DATA`).
  pub clear_data: bool,
  /// `Deno.desktop.contentRules` works (laufey API 66,
  /// `LAUFEY_WEBVIEW_CAP_CONTENT_BLOCKING`); which rule actions this engine
  /// enforces: `contentRules.actions()`.
  pub content_blocking: bool,
  /// `contentRules.blockedCount()` counts the requests a view's rule lists
  /// blocked (laufey API 66, `LAUFEY_WEBVIEW_CAP_CONTENT_BLOCKED_COUNT`:
  /// WebView2 and CEF, not WKWebView or WebKitGTK).
  pub content_blocked_count: bool,
  /// Native `file://` loading with scoped read access (laufey API 69).
  pub file_url: bool,
  /// TLS / certificate inspection (`securityInfo()`, `security-changed`,
  /// laufey API 69).
  pub tls_info: bool,
  /// Interceptable `certificate-error` events + `respondToCertificateError()`
  /// (laufey API 69).
  pub cert_error: bool,
  /// Per-view process termination events (`process-terminated`) and
  /// `terminate()` (laufey API 69).
  pub process_lifecycle: bool,
  /// Hang / recovery reporting (`responsive` event, laufey API 69).
  pub process_responsive: bool,
  /// Per-view renderer process info (`processInfo()` PID/memory, laufey API 69).
  pub process_info: bool,
  /// Per-partition third-party cookie blocking (laufey API 69).
  pub third_party_cookies: bool,
  /// Global Privacy Control `navigator.globalPrivacyControl = true` JS signal
  /// (laufey API 69).
  pub gpc_js: bool,
  /// Global Privacy Control `Sec-GPC: 1` HTTP header injection (laufey API 69).
  pub gpc_header: bool,
  /// Runtime per-view inspectability (`setInspectable()` / `isInspectable()`,
  /// laufey API 69).
  pub inspectable: bool,
  /// Save page as PDF (`printToPdf()`, laufey API 69).
  pub print_to_pdf: bool,
  /// Picture-in-Picture (`togglePictureInPicture()`, laufey API 71).
  pub picture_in_picture: bool,
  /// Per-view audio mute and playback state (`setMuted()`, `isMuted()`,
  /// `"media-state"`, laufey API 71).
  pub media_controls: bool,
  /// OS Now Playing & hardware media keys integration (laufey API 71).
  pub media_session: bool,
  /// Local token-gated Chrome DevTools Protocol server (`enableCdp()`,
  /// `disableCdp()`, `openDevTools({ mode: "cdp" })`, laufey API 71).
  pub cdp: bool,
  /// Native engine CDP passthrough (WebView2 / CEF) vs WebKit CDP bridge
  /// (WKWebView / WebKitGTK) (laufey API 71).
  pub cdp_native: bool,
  /// Per-partition browser extensions (`loadWebViewExtension()`, etc.,
  /// laufey API 71: macOS 15.4+ WKWebExtension, Windows WebView2).
  pub extensions: bool,
  /// Native tab suspension (`setSuspended()` / `isSuspended()`, laufey API 72).
  pub suspend: bool,
  /// Full-page screenshot capture beyond viewport (`capture({ fullPage: true })`,
  /// laufey API 72).
  pub capture_full_page: bool,
  /// Clipped screenshot capture (`capture({ clip })`, laufey API 72).
  pub capture_clip: bool,
  /// Per-partition cookie inspection and deletion (`listWebViewCookies()`,
  /// `deleteWebViewCookie()`, laufey API 72).
  pub cookies: bool,
  /// Strict per-tab process isolation (`isolatedProcess: true`, laufey API 72).
  pub isolated_process: bool,
  /// Per-view autoplay policy (`autoplayPolicy: "allow" | "user-gesture" | "no-audio"`,
  /// laufey API 73).
  pub autoplay_policy: bool,
  /// Per-view initial background color (`backgroundColor: "#rgb" | "#rrggbb" | "#rrggbbaa" | "transparent"`,
  /// laufey API 73).
  pub background_color: bool,
  /// Per-view media playback pause and suspension (`pauseAllMediaPlayback()`,
  /// `setMediaPlaybackSuspended()`, laufey API 73).
  pub media_playback_suspension: bool,
}

/// `Some(s)` as the string `s`, `None` as `false` (a capability that is
/// either one of several kinds or absent).
fn serialize_str_or_false<S: serde::Serializer>(
  value: &Option<&'static str>,
  serializer: S,
) -> Result<S::Ok, S::Error> {
  match value {
    Some(s) => serializer.serialize_str(s),
    None => serializer.serialize_bool(false),
  }
}

/// A web view's place in its window: CSS pixels from the top-left of the
/// window's page viewport.
#[derive(
  Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize,
)]
pub struct WebViewBoundsInfo {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

/// `BrowserWindow.createWebView(options)` (laufey API 58), as DESKTOP_JS
/// passes it (validated again by [`validate_webview_options`]).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewOptionsInfo {
  #[serde(default)]
  pub url: String,
  pub bounds: WebViewBoundsInfo,
  pub partition: Option<String>,
  pub visible: Option<bool>,
  /// `"deny"`, `"same-view"`, `"browser"` or `"window"` (laufey 0.14: a
  /// popup in a new window with a view of its own, where
  /// [`WebViewCapabilitiesInfo::popup_windows`]).
  pub allow_popups: Option<String>,
  /// `"deny"`, `"ask"` or `"browser"`.
  pub downloads: Option<String>,
  /// `"deny"` or `"ask"`.
  pub permissions: Option<String>,
  pub user_agent: Option<String>,
  /// `"native"` (the engine's menu) or `"app"` (no engine menu; the
  /// "context-menu" event fires in both).
  pub context_menu: Option<String>,
  /// The page may read the clipboard (default false).
  pub clipboard_read: Option<bool>,
  /// The page may write the clipboard on a user gesture (default true).
  pub clipboard_write: Option<bool>,
  /// Accelerators (`"CmdOrCtrl+1"`) whose keys go to the app as "key"
  /// events instead of the page ([`webview_forward_keys_valid`]).
  pub forward_keys: Option<Vec<String>>,
  /// Local `file://` URL to load on creation (laufey API 69; requires
  /// `read_access_url`).
  pub file_url: Option<String>,
  /// Scoped `file://` ancestor directory (or equal file URL) granted read
  /// access when `file_url` is set (laufey API 69).
  pub read_access_url: Option<String>,
  /// Initial runtime DevTools / Web Inspector inspectability for this view
  /// (laufey API 69).
  pub inspectable: Option<bool>,
  /// Per-view override for third-party cookie blocking (laufey API 69).
  pub block_third_party_cookies: Option<bool>,
  /// Per-view override for Global Privacy Control (laufey API 69).
  pub global_privacy_control: Option<bool>,
  /// Strict per-tab process isolation (laufey API 72): unrelated tabs never
  /// share a web content process (only `window.opener` popups share).
  pub isolated_process: Option<bool>,
  /// Per-view autoplay policy (laufey API 73): `"allow"`, `"user-gesture"`,
  /// or `"no-audio"`.
  pub autoplay_policy: Option<String>,
  /// Per-view initial background color (laufey API 73): `"transparent"`,
  /// `"#rgb"`, `"#rrggbb"`, or `"#rrggbbaa"`.
  pub background_color: Option<String>,
}

/// The web view error codes (`WebViewError.code` in DESKTOP_JS).
pub const WEBVIEW_UNSUPPORTED: &str = "unsupported";
pub const WEBVIEW_NOT_ALLOWED_URL: &str = "not_allowed_url";
pub const WEBVIEW_INVALID: &str = "invalid";
pub const WEBVIEW_CLOSED: &str = "closed";
pub const WEBVIEW_FAILED: &str = "failed";

/// The message a web view error `code` from the backend carries (the codes
/// of laufey's `WebViewError`).
pub fn webview_error_message(code: &str) -> &'static str {
  match code {
    "unsupported" => {
      "embedded web views are not supported by this desktop backend"
    }
    "not_allowed_url" => "a web view loads only http: and https: URLs",
    "limit" => "this window holds as many web views as it can",
    "not_allowed" => {
      "DevTools are off for this app (not packaged with inspectable: true)"
    }
    "no_window" | "closed" => "the window or web view is closed",
    "invalid" => "the web view options were refused",
    _ => "the web view engine failed",
  }
}

/// The message of a refused `controlDownload()` /
/// `respondToPermissionRequest()` (laufey API 59).
pub fn webview_control_message(code: &str) -> &'static str {
  match code {
    "invalid" => {
      "no such download or permission request, or it does not take this now"
    }
    "closed" | "no_window" => "the web view is closed",
    "unsupported" => "this web view engine can't do that",
    _ => "the web view engine failed",
  }
}

/// Why `allowPopups: "window"` is refused (laufey 0.14): the engine opens
/// no popup windows (`webViewCapabilities().popupWindows`).
pub const WEBVIEW_POPUP_WINDOWS_UNSUPPORTED: &str =
  "allowPopups \"window\" is not supported by this web view engine";

/// The kinds of browsing data `Deno.desktop.clearBrowsingData()` clears, by
/// name, and their `LAUFEY_WEBVIEW_CLEAR_*` bits (laufey API 65), in bit
/// order.
pub const WEBVIEW_CLEAR_KINDS: [(&str, u32); 6] = [
  ("cookies", 1 << 0),
  ("cache", 1 << 1),
  ("storage", 1 << 2),
  ("serviceWorkers", 1 << 3),
  ("history", 1 << 4),
  ("passwords", 1 << 5),
];

/// Every kind (`LAUFEY_WEBVIEW_CLEAR_ALL`).
pub const WEBVIEW_CLEAR_ALL: u32 = 0x3f;

/// The `LAUFEY_WEBVIEW_CLEAR_*` mask of `names`; `None` when it is empty or
/// a name is unknown.
pub fn webview_clear_kinds_mask(names: &[String]) -> Option<u32> {
  let mut mask = 0;
  for name in names {
    let (_, bit) = WEBVIEW_CLEAR_KINDS
      .iter()
      .find(|(n, _)| *n == name.as_str())?;
    mask |= *bit;
  }
  (mask != 0).then_some(mask)
}

/// The names of the kinds in `mask`, in bit order (unknown bits dropped).
pub fn webview_clear_kind_names(mask: u32) -> Vec<&'static str> {
  WEBVIEW_CLEAR_KINDS
    .iter()
    .filter(|(_, bit)| mask & bit != 0)
    .map(|(name, _)| *name)
    .collect()
}

/// `Deno.desktop.clearBrowsingData(options)` (laufey API 65), as
/// DESKTOP_JS passes it: the partition (`None`: the default,
/// `"webview:default"`), the kinds by name (`"all"` already expanded) and
/// the start of the time range in milliseconds since the UNIX epoch (0:
/// everything).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearBrowsingDataRequest {
  #[serde(default)]
  pub partition: Option<String>,
  #[serde(default)]
  pub kinds: Vec<String>,
  #[serde(default)]
  pub since_ms: f64,
}

impl ClearBrowsingDataRequest {
  /// The checked request: the kinds' mask and the time in whole
  /// milliseconds; the `invalid` message otherwise (what laufey would
  /// refuse, refused here first).
  pub fn check(&self) -> Result<(u32, i64), &'static str> {
    if let Some(partition) = &self.partition
      && !webview_partition_valid(partition)
    {
      return Err(
        "partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
      );
    }
    let Some(kinds) = webview_clear_kinds_mask(&self.kinds) else {
      return Err(
        "kinds must be \"all\" or a non-empty list of \"cookies\", \"cache\", \"storage\", \"serviceWorkers\", \"history\", \"passwords\"",
      );
    };
    // Up to 2^53: what a JavaScript number holds exactly.
    if !self.since_ms.is_finite()
      || self.since_ms < 0.0
      || self.since_ms > 9_007_199_254_740_991.0
    {
      return Err("since must be a time at or after the UNIX epoch");
    }
    Ok((kinds, self.since_ms.trunc() as i64))
  }
}

/// What `Deno.desktop.clearBrowsingData()`'s op answers with:
/// `{ ok: true, unsupported, reason? }` (the kinds left as they are, by
/// name, and why) or `{ ok: false, code, message }`, which DESKTOP_JS turns
/// into a `WebViewError`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearBrowsingDataOutcome {
  pub ok: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unsupported: Option<Vec<&'static str>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub message: Option<String>,
}

impl ClearBrowsingDataOutcome {
  /// Cleared, but for the kinds in `unsupported` (a mask), with `reason`.
  pub fn cleared(unsupported: u32, reason: Option<String>) -> Self {
    Self {
      ok: true,
      unsupported: Some(webview_clear_kind_names(unsupported)),
      reason: if unsupported == 0 { None } else { reason },
      code: None,
      message: None,
    }
  }

  pub fn error(code: &str, message: impl Into<String>) -> Self {
    Self {
      ok: false,
      unsupported: None,
      reason: None,
      code: Some(code.to_string()),
      message: Some(message.into()),
    }
  }
}

/// How a default-browser call ended (laufey API 65,
/// `LAUFEY_DEFAULT_BROWSER_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultBrowserResult {
  /// Read, or the app is now the default.
  Ok,
  /// The user kept another browser, or the OS left the default as it was.
  Declined,
  /// Windows: Settings > Default apps opened for the user to pick the app.
  SettingsOpened,
  /// The app can't be the default as installed (the status says why), or
  /// the backend has none of it.
  NotSupported,
  /// The OS call failed.
  Failed,
}

impl DefaultBrowserResult {
  /// The name `Deno.desktop.defaultBrowser.set()` resolves with.
  pub fn as_str(self) -> &'static str {
    match self {
      DefaultBrowserResult::Ok => "ok",
      DefaultBrowserResult::Declined => "declined",
      DefaultBrowserResult::SettingsOpened => "settings-opened",
      DefaultBrowserResult::NotSupported => "not-supported",
      DefaultBrowserResult::Failed => "failed",
    }
  }
}

/// The status document of a backend without the default browser (laufey's
/// own for a NULL entry point), and outside a desktop app.
pub const DEFAULT_BROWSER_UNSUPPORTED_STATUS: &str = "{\"isDefault\":false,\"canSet\":false,\"reason\":\"this backend has no default-browser support\",\"schemes\":{\"http\":false,\"https\":false}}";

/// What the default-browser ops answer with: the result's name and the
/// status document laufey wrote (JSON text, `{"isDefault","canSet",
/// "reason"?,"schemes":{"http","https"}}`), which DESKTOP_JS parses.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultBrowserOutcome {
  pub result: &'static str,
  pub status: String,
}

impl From<(DefaultBrowserResult, String)> for DefaultBrowserOutcome {
  fn from((result, status): (DefaultBrowserResult, String)) -> Self {
    Self {
      result: result.as_str(),
      status,
    }
  }
}

/// The content rule actions (`"action": {"type": ...}` in a Safari
/// content-blocker rule list) by name, and their `LAUFEY_CONTENT_RULE_*`
/// bits (laufey API 66), in bit order.
pub const CONTENT_RULE_ACTIONS: [(&str, u32); 5] = [
  ("block", 1 << 0),
  ("block-cookies", 1 << 1),
  ("css-display-none", 1 << 2),
  ("ignore-previous-rules", 1 << 3),
  ("make-https", 1 << 4),
];

/// The most bytes of JSON one rule list holds
/// (`LAUFEY_CONTENT_RULES_MAX_JSON_BYTES`).
pub const CONTENT_RULES_MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
/// The most rule lists one web view or partition applies
/// (`LAUFEY_CONTENT_RULES_MAX_APPLIED`).
pub const CONTENT_RULES_MAX_APPLIED: usize = 16;
/// The most sites one web view allows
/// (`LAUFEY_CONTENT_RULES_MAX_ALLOWED_SITES`).
pub const CONTENT_RULES_MAX_ALLOWED_SITES: usize = 1024;
/// The longest host `contentRules.allowSites()` takes (a DNS name, plus a
/// leading `*.`).
pub const CONTENT_RULES_MAX_HOST_BYTES: usize = 255;

/// The names of the actions in `mask`, in bit order (unknown bits dropped).
pub fn content_rule_action_names(mask: u32) -> Vec<&'static str> {
  CONTENT_RULE_ACTIONS
    .iter()
    .filter(|(_, bit)| mask & bit != 0)
    .map(|(name, _)| *name)
    .collect()
}

/// A rule list identifier as laufey takes it: 1 to 64 characters of
/// `[A-Za-z0-9._:-]`, the first alphanumeric (a partition name's rule).
pub fn content_rules_identifier_valid(identifier: &str) -> bool {
  webview_partition_valid(identifier)
}

const CONTENT_RULES_IDENTIFIER_MESSAGE: &str = "a content rule list identifier must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric";

/// The identifiers a view or partition applies, checked as laufey would:
/// at most 16, each a valid identifier, none twice. Whether each is
/// installed is laufey's to say (`invalid`).
pub fn content_rules_identifiers_check(
  identifiers: &[String],
) -> Result<(), &'static str> {
  if identifiers.len() > CONTENT_RULES_MAX_APPLIED {
    return Err("at most 16 content rule lists apply to a view or partition");
  }
  for (i, identifier) in identifiers.iter().enumerate() {
    if !content_rules_identifier_valid(identifier) {
      return Err(CONTENT_RULES_IDENTIFIER_MESSAGE);
    }
    if identifiers[..i].contains(identifier) {
      return Err("a content rule list identifier is listed twice");
    }
  }
  Ok(())
}

/// The sites a view allows, checked before laufey: at most 1024, each 1 to
/// 255 bytes of what a domain (punycode for an IDN) with a leading `*.` or
/// `.` is made of. Whether each is a domain is laufey's to say (`invalid`).
pub fn content_rules_hosts_check(hosts: &[String]) -> Result<(), &'static str> {
  if hosts.len() > CONTENT_RULES_MAX_ALLOWED_SITES {
    return Err("a web view allows at most 1024 sites");
  }
  let host_valid = |host: &String| {
    !host.is_empty()
      && host.len() <= CONTENT_RULES_MAX_HOST_BYTES
      && host.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'*')
      })
  };
  if !hosts.iter().all(host_valid) {
    return Err(
      "each site must be a host name of at most 255 ASCII characters (punycode for an IDN)",
    );
  }
  Ok(())
}

/// The message of a refused content rule call, by laufey's error code.
pub fn content_rules_error_message(code: &str) -> &'static str {
  match code {
    "unsupported" => "this web view engine has no content blocking",
    "invalid" => {
      "refused: an identifier that is not installed or is listed twice, more than 16 lists, or a site that is not a domain"
    }
    "limit" => "64 content rule lists are installed already",
    "no_window" | "closed" => "the web view is closed",
    _ => "the web view engine failed",
  }
}

/// A content rule list call that failed (laufey API 66): `code` is a
/// `WebViewError` code (`invalid`, `limit`, `unsupported`, `failed`),
/// `rule_index` the 0-based index of the rule at fault when the list was
/// refused because of one, `message` laufey's (the engine's compiler's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentRulesFailure {
  pub code: &'static str,
  pub rule_index: Option<u64>,
  pub message: String,
}

/// How a content rule list was installed or removed: the
/// `LAUFEY_CONTENT_RULE_*` actions the list uses that this engine does not
/// enforce (always 0 for a removal), or the failure.
pub type ContentRulesResult = Result<u32, ContentRulesFailure>;

/// What `contentRules.compile()` / `.remove()`'s ops answer with:
/// `{ ok: true, unenforced? }` (compile: the actions this engine does not
/// enforce, by name) or `{ ok: false, code, message, ruleIndex? }`, which
/// DESKTOP_JS turns into a `WebViewError` (with `ruleIndex` when the list
/// was refused because of one rule).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentRulesOutcome {
  pub ok: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub unenforced: Option<Vec<&'static str>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub message: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub rule_index: Option<u64>,
}

impl ContentRulesOutcome {
  /// Installed; `unenforced` (a mask) names the actions without effect here.
  pub fn compiled(unenforced: u32) -> Self {
    Self {
      ok: true,
      unenforced: Some(content_rule_action_names(unenforced)),
      code: None,
      message: None,
      rule_index: None,
    }
  }

  /// Removed.
  pub fn removed() -> Self {
    Self {
      ok: true,
      unenforced: None,
      code: None,
      message: None,
      rule_index: None,
    }
  }

  pub fn error(code: &str, message: impl Into<String>) -> Self {
    Self {
      ok: false,
      unenforced: None,
      code: Some(code.to_string()),
      message: Some(message.into()),
      rule_index: None,
    }
  }

  /// laufey's failure; its own message, or the code's when it gave none.
  pub fn failure(failure: ContentRulesFailure) -> Self {
    let message = if failure.message.is_empty() {
      content_rules_error_message(failure.code).to_string()
    } else {
      failure.message
    };
    Self {
      rule_index: failure.rule_index,
      ..Self::error(failure.code, message)
    }
  }
}

/// A refused content rule call that answers at once (`set`,
/// `setForPartition`, `allowSites`), as a [`WebViewOutcome`]: laufey's
/// `no_window` is the public `closed`.
fn content_rules_outcome(result: Result<(), &'static str>) -> WebViewOutcome {
  match result {
    Ok(()) => WebViewOutcome::ok(),
    Err(code) => {
      let public = if code == "no_window" {
        WEBVIEW_CLOSED
      } else {
        code
      };
      WebViewOutcome::error(public, content_rules_error_message(code))
    }
  }
}

/// What `Deno.desktop.autofillCapabilities()` returns (laufey API 67,
/// `LAUFEY_AUTOFILL_CAP_*`; all false: the hook never fires here).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutofillCapabilitiesInfo {
  /// The hook's script and message handler run in a script world of
  /// laufey's own: page script can neither post events nor read answers
  /// (WKWebView on macOS 11+, WebKitGTK 2.40+).
  pub isolated_world: bool,
  /// The hook's script shares the page's world (reserved; no engine reports
  /// it yet).
  pub main_world: bool,
  /// Forms in iframes same-origin with every ancestor are reported.
  pub same_origin_frames: bool,
  /// Forms in cross-origin iframes are reported too, with the engine's
  /// origin for the frame.
  pub cross_origin_frames: bool,
}

impl AutofillCapabilitiesInfo {
  /// The hook fires on this backend.
  pub fn supported(&self) -> bool {
    self.isolated_world || self.main_world
  }
}

/// How `autofill_respond` took an answer (laufey API 67).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutofillRespondStatus {
  /// The event is answered.
  Ok,
  /// No such event is waiting (answered, dropped, a submit, unknown), or
  /// the answer is malformed.
  Invalid,
  /// An answer the event can't take (values in an offer, a fill to
  /// anything but a user's click); the event still waits.
  NotAllowed,
  /// The backend has no autofill hook.
  Unsupported,
}

impl AutofillRespondStatus {
  /// The name `op_desktop_autofill_respond` answers with.
  pub fn as_str(self) -> &'static str {
    match self {
      AutofillRespondStatus::Ok => "ok",
      AutofillRespondStatus::Invalid => "invalid",
      AutofillRespondStatus::NotAllowed => "not_allowed",
      AutofillRespondStatus::Unsupported => "unsupported",
    }
  }
}

/// The longest answer document `op_desktop_autofill_respond` passes on:
/// laufey's largest (64 fields of 4096 bytes, or 64 accounts) is far
/// smaller, so a longer one is malformed.
pub const AUTOFILL_ANSWER_MAX_BYTES: usize = 1024 * 1024;

/// What `Deno.desktop.fedcmCapabilities()` returns (laufey API 68,
/// `fedcm_capabilities`: `LAUFEY_FEDCM_UNSUPPORTED`, `_ISOLATED` or
/// `_MAIN_WORLD`; both false: FedCM requests never reach the handler here).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FedcmCapabilitiesInfo {
  /// The page-world shim forwards to glue in laufey's own script world,
  /// which adds the page's origin and user activation (WKWebView on macOS
  /// 11+, WebKitGTK 2.40+).
  pub isolated_world: bool,
  /// The same shim in the page's own world (WebView2, reserved: no engine
  /// reports it yet).
  pub main_world: bool,
}

impl FedcmCapabilitiesInfo {
  /// FedCM requests reach the handler on this backend.
  pub fn supported(&self) -> bool {
    self.isolated_world || self.main_world
  }
}

/// The longest answer document `op_desktop_fedcm_respond` passes on:
/// laufey's answers are an account id and two flags, so a longer one is
/// malformed.
pub const FEDCM_ANSWER_MAX_BYTES: usize = 64 * 1024;

/// The answer that cancels a FedCM request (the page's promise rejects
/// `NotAllowedError`): what the runtime sends for a request no handler
/// can take.
pub const FEDCM_CANCEL_ANSWER: &str = r#"{"cancel":true}"#;

/// Whether a web view may load `url` (create / navigate): `http:` and
/// `https:` only, and nothing laufey's C strings can't carry.
pub fn webview_url_allowed(url: &str) -> bool {
  if url.contains('\0') {
    return false;
  }
  match deno_core::url::Url::parse(url) {
    Ok(parsed) => matches!(parsed.scheme(), "http" | "https"),
    Err(_) => false,
  }
}

/// Whether `name` is a web view partition name: 1 to 64 characters of
/// `[A-Za-z0-9._:-]`, the first alphanumeric.
pub fn webview_partition_valid(name: &str) -> bool {
  let bytes = name.as_bytes();
  !bytes.is_empty()
    && bytes.len() <= 64
    && bytes[0].is_ascii_alphanumeric()
    && bytes.iter().all(|b| {
      b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')
    })
}

/// Finite bounds with a size that is not negative.
pub fn webview_bounds_valid(b: &WebViewBoundsInfo) -> bool {
  [b.x, b.y, b.width, b.height].iter().all(|v| v.is_finite())
    && b.width >= 0.0
    && b.height >= 0.0
}

/// Checks what DESKTOP_JS already checked, for a caller that reaches the op
/// through `core.ops`: the error code (`invalid`, `not_allowed_url`) and its
/// message.
pub fn validate_webview_options(
  options: &WebViewOptionsInfo,
) -> Result<(), (&'static str, &'static str)> {
  fn one_of(
    value: &Option<String>,
    allowed: &[&str],
    message: &'static str,
  ) -> Result<(), (&'static str, &'static str)> {
    match value {
      Some(v) if !allowed.contains(&v.as_str()) => {
        Err((WEBVIEW_INVALID, message))
      }
      _ => Ok(()),
    }
  }
  if !webview_bounds_valid(&options.bounds) {
    return Err((
      WEBVIEW_INVALID,
      "bounds must be finite numbers with a width and height of 0 or more",
    ));
  }
  if let Some(partition) = &options.partition
    && !webview_partition_valid(partition)
  {
    return Err((
      WEBVIEW_INVALID,
      "partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
    ));
  }
  // "window" (laufey 0.14) is refused as unsupported by
  // create_webview_outcome where the engine has no popup windows
  // (webViewCapabilities().popupWindows).
  one_of(
    &options.allow_popups,
    &["deny", "same-view", "browser", "window"],
    "allowPopups must be \"deny\", \"same-view\", \"browser\" or \"window\"",
  )?;
  // "app" (laufey API 59) is the app deciding each download / permission
  // request; laufey refuses it as invalid where the engine has no download
  // events / permission requests (webViewCapabilities()).
  one_of(
    &options.downloads,
    &["deny", "ask", "browser", "app"],
    "downloads must be \"deny\", \"ask\", \"browser\" or \"app\"",
  )?;
  one_of(
    &options.permissions,
    &["deny", "ask", "app"],
    "permissions must be \"deny\", \"ask\" or \"app\"",
  )?;
  one_of(
    &options.context_menu,
    &["native", "app"],
    "contextMenu must be \"native\" or \"app\"",
  )?;
  one_of(
    &options.autoplay_policy,
    &["allow", "user-gesture", "no-audio"],
    "autoplayPolicy must be \"allow\", \"user-gesture\" or \"no-audio\"",
  )?;
  if let Some(color) = &options.background_color
    && !webview_background_color_valid(color)
  {
    return Err((
      WEBVIEW_INVALID,
      "backgroundColor must be \"transparent\" or #RGB, #RRGGBB, or #RRGGBBAA",
    ));
  }
  if let Some(keys) = &options.forward_keys
    && !webview_forward_keys_valid(keys)
  {
    return Err((
      WEBVIEW_INVALID,
      "forwardKeys must be at most 64 non-empty strings of at most 64 characters",
    ));
  }
  if let Some(ua) = &options.user_agent
    && ua.contains(['\0', '\r', '\n'])
  {
    return Err((
      WEBVIEW_INVALID,
      "userAgent must not contain NUL, CR or LF characters",
    ));
  }
  if let Some(file_url) = &options.file_url {
    let Some(read_access_url) = &options.read_access_url else {
      return Err((
        WEBVIEW_INVALID,
        "readAccessUrl is required when fileUrl is set",
      ));
    };
    if !webview_file_url_allowed(file_url, read_access_url) {
      return Err((
        WEBVIEW_NOT_ALLOWED_URL,
        "fileUrl must be a valid file: URL contained within readAccessUrl",
      ));
    }
  } else if !webview_url_allowed(&options.url) {
    return Err((
      WEBVIEW_NOT_ALLOWED_URL,
      webview_error_message(WEBVIEW_NOT_ALLOWED_URL),
    ));
  }
  Ok(())
}

/// Validates a `WebViewOptionsInfo::background_color` string (matching
/// laufey's `ParseWebViewColor`: `"transparent"` case-insensitive, or `#RGB`,
/// `#RRGGBB`, `#RRGGBBAA` hex).
pub fn webview_background_color_valid(color: &str) -> bool {
  if color.eq_ignore_ascii_case("transparent") {
    return true;
  }
  let bytes = color.as_bytes();
  if !matches!(bytes.len(), 4 | 7 | 9) || bytes[0] != b'#' {
    return false;
  }
  bytes[1..].iter().all(|b| b.is_ascii_hexdigit())
}

/// Validates a `file://` URL and checks it is contained within
/// `read_access_url` (matching laufey's `IsAllowedWebViewFileUrl`).
pub fn webview_file_url_allowed(file_url: &str, read_access_url: &str) -> bool {
  fn extract_file_path(raw: &str) -> Option<String> {
    if raw.is_empty()
      || raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
      || raw.contains('\\')
    {
      return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    if parsed.scheme() != "file" {
      return None;
    }
    if let Some(host) = parsed.host_str()
      && !host.is_empty()
      && !host.eq_ignore_ascii_case("localhost")
    {
      return None;
    }
    let path = parsed.path();
    if path.is_empty() || !path.starts_with('/') {
      return None;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("%00") || lower.contains("%2f") || lower.contains("%5c") {
      return None;
    }
    for seg in path.split('/') {
      let sl = seg.to_ascii_lowercase();
      if seg == ".." || sl == "%2e%2e" || sl == ".%2e" || sl == "%2e." {
        return None;
      }
    }
    let mut trimmed = path.to_string();
    while trimmed.len() > 1 && trimmed.ends_with('/') {
      trimmed.pop();
    }
    Some(trimmed)
  }
  let (Some(file_path), Some(root_path)) = (
    extract_file_path(file_url),
    extract_file_path(read_access_url),
  ) else {
    return false;
  };
  if file_path == root_path {
    return true;
  }
  if root_path == "/" {
    return file_path.starts_with('/');
  }
  file_path.starts_with(&root_path)
    && file_path.as_bytes().get(root_path.len()) == Some(&b'/')
}

/// `Deno.desktop.setWebViewPrivacyPolicy(options)` (laufey API 69).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewPrivacyPolicyRequest {
  pub partition: Option<String>,
  pub block_third_party_cookies: Option<bool>,
  pub global_privacy_control: Option<bool>,
}

/// What the web view ops answer with: `{ ok: true, id? }` or
/// `{ ok: false, code, message }`, which DESKTOP_JS turns into a
/// `WebViewError` (never an exception from the op).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewOutcome {
  pub ok: bool,
  /// The new web view's id (`createWebView`).
  #[serde(skip_serializing_if = "Option::is_none")]
  pub id: Option<u32>,
  /// `evaluate`: the result as JSON text.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub value: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub message: Option<String>,
}

impl WebViewOutcome {
  pub fn ok() -> Self {
    Self {
      ok: true,
      id: None,
      value: None,
      code: None,
      message: None,
    }
  }

  pub fn error(code: &str, message: impl Into<String>) -> Self {
    Self {
      ok: false,
      id: None,
      value: None,
      code: Some(code.to_string()),
      message: Some(message.into()),
    }
  }

  /// A backend error code, with its [`webview_error_message`]. laufey's
  /// `no_window` (the window is gone) is the public `closed`.
  pub fn code(code: &str) -> Self {
    let public = if code == "no_window" {
      WEBVIEW_CLOSED
    } else {
      code
    };
    Self::error(public, webview_error_message(code))
  }
}

/// What `WebView.capture()`'s op answers with: `{ ok: true, data }` (the
/// image bytes) or `{ ok: false, code, message }`.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebViewCaptureOutcome {
  pub ok: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub data: Option<deno_core::ToJsBuffer>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub message: Option<String>,
}

/// `WebView.controlDownload(id, action, path?)` (laufey API 59,
/// `LAUFEY_WEBVIEW_DOWNLOAD_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebViewDownloadAction {
  /// Answer a requested download: write it to the given absolute path.
  Save,
  /// Answer a requested download with the OS save panel.
  SaveAs,
  Cancel,
  Pause,
  Resume,
}

impl WebViewDownloadAction {
  /// The action DESKTOP_JS names ("save", "saveAs", "cancel", "pause",
  /// "resume").
  pub fn parse(name: &str) -> Option<Self> {
    Some(match name {
      "save" => Self::Save,
      "saveAs" => Self::SaveAs,
      "cancel" => Self::Cancel,
      "pause" => Self::Pause,
      "resume" => Self::Resume,
      _ => return None,
    })
  }
}

/// A download's save path as `controlDownload(id, "save", path)` takes it:
/// absolute, at most 4096 bytes, and nothing laufey's C string can't carry
/// (laufey checks the rest: its directory exists, it is not a directory or
/// a link).
pub fn webview_download_path_valid(path: &str) -> bool {
  !path.is_empty()
    && path.len() <= 4096
    && !path.bytes().any(|b| b < 0x20 || b == 0x7f)
    && Path::new(path).is_absolute()
}

/// Which menu `op_desktop_menu_snapshot` reads (`LAUFEY_MENU_KIND_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSnapshotKind {
  Application,
  Dock,
}

/// `LAUFEY_WEBVIEW_COMMAND_*`: what `op_desktop_webview_command` takes.
pub const WEBVIEW_COMMAND_BACK: u32 = 1;
pub const WEBVIEW_COMMAND_FORWARD: u32 = 2;
pub const WEBVIEW_COMMAND_RELOAD: u32 = 3;
pub const WEBVIEW_COMMAND_RELOAD_IGNORE_CACHE: u32 = 4;
pub const WEBVIEW_COMMAND_STOP: u32 = 5;
pub const WEBVIEW_COMMAND_FOCUS: u32 = 6;
pub const WEBVIEW_COMMAND_RAISE: u32 = 7;
pub const WEBVIEW_COMMAND_LOWER: u32 = 8;
/// Hand the keyboard back to the window's page (laufey 0.8.1).
pub const WEBVIEW_COMMAND_BLUR: u32 = 9;

/// The most `forwardKeys` entries, and the longest one (bytes).
pub const WEBVIEW_MAX_FORWARD_KEYS: usize = 64;
pub const WEBVIEW_MAX_FORWARD_KEY_LEN: usize = 64;

/// At most 64 accelerators, each a non-empty string of at most 64 bytes
/// without a NUL (laufey checks the accelerator syntax itself).
pub fn webview_forward_keys_valid(keys: &[String]) -> bool {
  keys.len() <= WEBVIEW_MAX_FORWARD_KEYS
    && keys.iter().all(|k| {
      !k.is_empty()
        && k.len() <= WEBVIEW_MAX_FORWARD_KEY_LEN
        && !k.contains('\0')
    })
}

/// The page zoom range `setZoom()` takes.
pub const WEBVIEW_ZOOM_MIN: f64 = 0.25;
pub const WEBVIEW_ZOOM_MAX: f64 = 5.0;
/// The largest capture scale (output pixels per CSS pixel).
pub const WEBVIEW_CAPTURE_MAX_SCALE: f64 = 4.0;

/// A capture scale from `op_desktop_webview_capture`: 0 is device pixels
/// (`Some(None)`), else finite in (0, 4] (`Some(Some(scale))`); anything else
/// is refused (`None`).
pub fn webview_capture_scale(scale: f64) -> Option<Option<f64>> {
  if scale == 0.0 {
    Some(None)
  } else if scale.is_finite()
    && scale > 0.0
    && scale <= WEBVIEW_CAPTURE_MAX_SCALE
  {
    Some(Some(scale))
  } else {
    None
  }
}

/// `Deno.Tray.capabilities()` (laufey API 50): which tray events and data
/// this backend delivers on this OS / session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayCapabilitiesInfo {
  pub click: bool,
  pub double_click: bool,
  pub right_click: bool,
  pub middle_click: bool,
  /// `mouseenter` / `mouseleave`.
  pub hover: bool,
  pub modifiers: bool,
  pub position: bool,
  /// `tray.popUpMenu()`.
  pub pop_up_menu: bool,
}

/// `Deno.desktop.speech.speak(text, options)`.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechRequestInfo {
  pub text: String,
  pub voice: Option<String>,
  pub lang: Option<String>,
  /// 0.1..10, 1 normal.
  pub rate: Option<f64>,
  /// 0..2, 1 normal.
  pub pitch: Option<f64>,
  /// 0..1.
  pub volume: Option<f64>,
}

/// How an utterance of `Deno.desktop.speech.speak()` ended.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechOutcomeInfo {
  /// "done", "cancelled", "failed" or "unsupported".
  pub outcome: &'static str,
  pub message: Option<String>,
}

/// `Deno.desktop.clipboard.capabilities()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardCapabilitiesInfo {
  pub text: bool,
  pub html: bool,
  pub image: bool,
  pub formats: bool,
  /// The clipboard's `"change"` event fires.
  pub change_events: bool,
}

/// `Deno.desktop.shortcuts.capabilities()` and friends (laufey API 40).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemCapabilitiesInfo {
  /// `Deno.desktop.shortcuts.register` can bind system-wide shortcuts.
  pub global_shortcuts: bool,
  /// The user approves each shortcut and may pick another trigger (the XDG
  /// GlobalShortcuts portal on Wayland).
  pub shortcuts_user_binds: bool,
  /// `Deno.desktop.launchAtLogin` works.
  pub launch_at_login: bool,
  /// The DevTools controls work (a web engine is present).
  pub devtools: bool,
}

/// What `op_desktop_register_shortcut` resolves with: `status` is `"ok"`,
/// `"invalid"`, `"conflict"`, `"already_registered"`, `"not_supported"`,
/// `"denied"` or `"failed"`; `accelerator` is the canonical form for `"ok"`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ShortcutRegisterInfo {
  pub status: &'static str,
  pub accelerator: Option<String>,
}

impl ShortcutRegisterInfo {
  pub fn ok(accelerator: String) -> Self {
    Self {
      status: "ok",
      accelerator: Some(accelerator),
    }
  }
  pub fn err(status: &'static str) -> Self {
    Self {
      status,
      accelerator: None,
    }
  }
}

/// Launch-at-login states (`Deno.desktop.launchAtLogin.get()`):
/// `"enabled"`, `"disabled"`, `"requires-approval"`, `"not-supported"`.
pub const LOGIN_ITEM_STATES: [&str; 4] =
  ["enabled", "disabled", "requires-approval", "not-supported"];

/// `Deno.desktop.menuCapabilities()` (laufey API 41).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuCapabilitiesInfo {
  /// `setApplicationMenu` shows a menu (bar).
  pub app_menu: bool,
  /// App-menu items' accelerators fire them from the keyboard.
  pub accelerators: bool,
  pub context_menu: bool,
  /// `showContextMenu` resolves (and "contextmenuclose" fires) when the
  /// menu closes.
  pub context_closed: bool,
  pub icons: bool,
  pub tooltips: bool,
  /// Destructive items are drawn as such (laufey API 49).
  pub destructive: bool,
  /// `getApplicationMenu()` / `Deno.dock.getMenu()` read the native menu
  /// back (laufey API 59).
  pub snapshot: bool,
  /// `Deno.dock.setMenu()` shows the menu: the macOS Dock menu, or the
  /// Windows jump list's tasks.
  pub dock_menu: bool,
  /// The dock menu is a Windows jump list: flat (submenus inlined between
  /// separators), without disabled items or checkmarks; choosing a task
  /// starts the app, and its "menuclick" reaches the running app (with the
  /// single-instance lock) or the one it started.
  pub jump_list: bool,
}

/// `Deno.desktop.notifications.capabilities()` (laufey API 41).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationCapabilitiesInfo {
  pub show: bool,
  /// `schedule()` delivers at the time, at least while the app runs.
  pub schedule: bool,
  /// The OS delivers a scheduled notification while the app isn't running.
  pub schedule_persists: bool,
  pub actions: bool,
  pub clicks: bool,
  /// A click while the app isn't running launches it and is delivered.
  pub cold_start: bool,
  /// `getDelivered()` / `removeDelivered()` read and clear the OS
  /// notification center's list (laufey API 49: macOS, Windows).
  pub delivered: bool,
}

/// An action button (`{ action, title }`, the Web Notifications shape).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NotificationActionInfo {
  pub action: String,
  pub title: String,
}

/// What a notification shows (`new Notification()` and
/// `Deno.desktop.notifications.schedule()`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NotificationRequest {
  pub title: String,
  pub body: Option<String>,
  pub icon: Option<Vec<u8>>,
  pub tag: Option<String>,
  pub silent: Option<bool>,
  pub require_interaction: Option<bool>,
  pub actions: Vec<NotificationActionInfo>,
  /// The notification's `data` as JSON text, handed back with clicks.
  pub data: Option<String>,
  /// Unix time in milliseconds to deliver at (scheduled).
  pub schedule_at_ms: Option<i64>,
}

/// `Deno.desktop.notifications.schedule(options)` as JS sends it.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationScheduleOptions {
  pub title: String,
  pub body: Option<String>,
  pub tag: String,
  pub at: f64,
  #[serde(default)]
  pub actions: Vec<NotificationActionInfo>,
  pub data: Option<String>,
  pub silent: Option<bool>,
  pub require_interaction: Option<bool>,
}

/// A pending scheduled notification
/// (`Deno.desktop.notifications.getScheduled()`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledNotificationInfo {
  pub tag: String,
  pub title: String,
  pub body: String,
  /// Unix time in milliseconds.
  pub at: i64,
  pub data: Option<String>,
  pub actions: Vec<NotificationActionInfo>,
}

/// Longest tag / data laufey accepts (`LAUFEY_NOTIFICATION_MAX_*`).
pub const MAX_NOTIFICATION_TAG_BYTES: usize = 256;
pub const MAX_NOTIFICATION_DATA_BYTES: usize = 4096;

/// A boxed future the desktop runtime resolves later (a drag out, a dialog).
pub type DesktopFuture<T> =
  std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;

/// How `webview_clear_data` ended: the kinds the engine left as they are (a
/// `LAUFEY_WEBVIEW_CLEAR_*` mask) and why, or the error code and message.
pub type ClearDataResult =
  Result<(u32, Option<String>), (&'static str, String)>;

/// How `BrowserWindow.startDrag` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutcome {
  /// A target took the files.
  Dropped,
  /// The user cancelled, or dropped where nothing took them.
  Cancelled,
  /// The drag never started.
  Failed,
}

impl DragOutcome {
  pub fn as_str(self) -> &'static str {
    match self {
      DragOutcome::Dropped => "dropped",
      DragOutcome::Cancelled => "cancelled",
      DragOutcome::Failed => "failed",
    }
  }
}

/// What `BrowserWindow.share()` hands the OS share sheet (laufey API 49).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShareRequestInfo {
  pub title: Option<String>,
  pub text: Option<String>,
  pub url: Option<String>,
  #[serde(default)]
  pub files: Vec<String>,
  pub x: Option<i32>,
  pub y: Option<i32>,
}

/// How a share ended: `outcome` is "completed", "shown", "cancelled",
/// "not_supported" or "failed"; `detail` the target (completed) or the
/// reason.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ShareOutcomeInfo {
  pub outcome: &'static str,
  pub detail: Option<String>,
}

/// One filter of a file dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFilterInfo {
  pub name: String,
  pub extensions: Vec<String>,
}

/// A file dialog request from `Deno.desktop.dialog` (validated by the JS
/// side; the backend checks it again).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FileDialogRequest {
  /// A save dialog (otherwise open).
  pub save: bool,
  /// The window the dialog is modal to; 0 for an app-level dialog.
  pub window_id: u32,
  pub title: Option<String>,
  pub default_path: Option<String>,
  pub button_label: Option<String>,
  pub filters: Vec<FileFilterInfo>,
  /// Open: pick files.
  pub files: bool,
  /// Open: pick directories.
  pub directories: bool,
  /// Open: allow several.
  pub multiple: bool,
  pub show_hidden: bool,
}

/// How a file dialog ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDialogOutcome {
  Accepted(Vec<String>),
  Cancelled,
  /// Another file dialog was open.
  Busy,
  Failed,
}

/// What `op_desktop_file_dialog_wait` resolves with.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FileDialogResultInfo {
  /// `"accepted"`, `"cancelled"`, `"busy"` or `"failed"`.
  pub status: &'static str,
  pub paths: Vec<String>,
}

impl From<FileDialogOutcome> for FileDialogResultInfo {
  fn from(o: FileDialogOutcome) -> Self {
    match o {
      FileDialogOutcome::Accepted(paths) => FileDialogResultInfo {
        status: if paths.is_empty() {
          "cancelled"
        } else {
          "accepted"
        },
        paths,
      },
      FileDialogOutcome::Cancelled => FileDialogResultInfo {
        status: "cancelled",
        paths: Vec::new(),
      },
      FileDialogOutcome::Busy => FileDialogResultInfo {
        status: "busy",
        paths: Vec::new(),
      },
      FileDialogOutcome::Failed => FileDialogResultInfo {
        status: "failed",
        paths: Vec::new(),
      },
    }
  }
}

/// A message box request from `Deno.desktop.dialog.showMessageBox`
/// (validated by the JS side; the backend checks it again).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MessageBoxRequest {
  /// The window the dialog is modal to; 0 for an app-modal dialog.
  pub window_id: u32,
  /// `"info"`, `"warning"` or `"error"`: the icon.
  pub kind: String,
  pub title: Option<String>,
  pub message: String,
  pub detail: Option<String>,
  /// The labels; none is one "OK".
  pub buttons: Vec<String>,
  /// The button Return presses (`None`: the first).
  pub default_id: Option<u32>,
  /// The button Escape presses (`None`: none).
  pub cancel_id: Option<u32>,
}

/// How a message box ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageBoxOutcome {
  /// The button at this index was pressed (Escape pressing the cancel
  /// button included).
  Answered(u32),
  /// Dismissed without a button.
  Cancelled,
  /// It could not be shown (no message boxes on this backend, no display).
  Failed,
}

/// What `op_desktop_message_box` resolves with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MessageBoxResultInfo {
  /// `"answered"`, `"cancelled"` or `"failed"`.
  pub status: &'static str,
  /// The pressed button's index; -1 unless answered.
  pub response: i64,
}

impl From<MessageBoxOutcome> for MessageBoxResultInfo {
  fn from(o: MessageBoxOutcome) -> Self {
    match o {
      MessageBoxOutcome::Answered(i) => MessageBoxResultInfo {
        status: "answered",
        response: i as i64,
      },
      MessageBoxOutcome::Cancelled => MessageBoxResultInfo {
        status: "cancelled",
        response: -1,
      },
      MessageBoxOutcome::Failed => MessageBoxResultInfo {
        status: "failed",
        response: -1,
      },
    }
  }
}

/// The most buttons one message box has (laufey's
/// `LAUFEY_MESSAGE_DIALOG_MAX_BUTTONS`).
pub const MAX_MESSAGE_BOX_BUTTONS: usize = 16;

/// The open file dialogs of this runtime, by the id the JS side holds: the
/// backend's dialog id (for cancel) and the outcome, until awaited.
#[derive(Default)]
pub struct FileDialogTable {
  next: u32,
  entries: HashMap<u32, (u32, Option<DesktopFuture<FileDialogOutcome>>)>,
}

impl FileDialogTable {
  pub fn insert(
    &mut self,
    dialog_id: u32,
    outcome: DesktopFuture<FileDialogOutcome>,
  ) -> u32 {
    self.next = self.next.wrapping_add(1).max(1);
    while self.entries.contains_key(&self.next) {
      self.next = self.next.wrapping_add(1).max(1);
    }
    self.entries.insert(self.next, (dialog_id, Some(outcome)));
    self.next
  }

  fn take_outcome(
    &mut self,
    rid: u32,
  ) -> Option<DesktopFuture<FileDialogOutcome>> {
    self.entries.get_mut(&rid).and_then(|e| e.1.take())
  }

  fn dialog_id(&self, rid: u32) -> Option<u32> {
    self.entries.get(&rid).map(|e| e.0)
  }

  fn remove(&mut self, rid: u32) {
    self.entries.remove(&rid);
  }

  pub fn len(&self) -> usize {
    self.entries.len()
  }

  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }
}

/// Most paths one `startDrag` takes (laufey's LAUFEY_MAX_DROP_PATHS).
pub const MAX_DRAG_PATHS: usize = 4096;

/// The smallest part of a window (or all of it, when smaller) that must
/// overlap a screen's work area for [`ensure_on_screen`] to leave it where it
/// is: enough of the title bar to grab it.
pub const ON_SCREEN_MIN_WIDTH: i32 = 64;
pub const ON_SCREEN_MIN_HEIGHT: i32 = 32;

/// Keep a restored window reachable. Returns `rect` unchanged when at least
/// a 64x32 part of it (all of it, if smaller) overlaps the work area of some
/// screen; otherwise (a monitor that is gone, a resolution that shrank) the
/// window moves to the primary screen's work area (the first screen when
/// none is marked primary), shrunk to fit and centered. No screens (a
/// backend that can't list them) leaves `rect` alone.
pub fn ensure_on_screen(
  rect: DesktopRect,
  screens: &[ScreenInfo],
) -> DesktopRect {
  if screens.is_empty() {
    return rect;
  }
  let need_w = ON_SCREEN_MIN_WIDTH.min(rect.width.max(1));
  let need_h = ON_SCREEN_MIN_HEIGHT.min(rect.height.max(1));
  let visible = screens.iter().any(|s| {
    let wa = s.work_area;
    let left = rect.x.max(wa.x) as i64;
    let top = rect.y.max(wa.y) as i64;
    let right =
      (rect.x as i64 + rect.width as i64).min(wa.x as i64 + wa.width as i64);
    let bottom =
      (rect.y as i64 + rect.height as i64).min(wa.y as i64 + wa.height as i64);
    right - left >= need_w as i64 && bottom - top >= need_h as i64
  });
  if visible {
    return rect;
  }
  let target = screens
    .iter()
    .find(|s| s.is_primary)
    .unwrap_or(&screens[0])
    .work_area;
  let width = rect.width.min(target.width).max(1);
  let height = rect.height.min(target.height).max(1);
  DesktopRect {
    x: target.x + (target.width - width) / 2,
    y: target.y + (target.height - height) / 2,
    width,
    height,
  }
}

/// How long a close the user asked for waits for the app's `close` listeners
/// to answer before it happens anyway (a blocked or crashed runtime must not
/// leave a window that cannot be closed). Time the JavaScript thread spends
/// in a synchronous dialog (`alert()` / `confirm()` / `prompt()`) does not
/// count: a listener that asks the user "Discard changes?" is answering, not
/// hung, however long the user takes to read it.
pub const CLOSE_REPLY_TIMEOUT: std::time::Duration =
  std::time::Duration::from_secs(5);

/// What to do with a window after a close-request event was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
  /// Close the window now.
  Close,
  /// A listener called `preventDefault()`: keep it open.
  Keep,
  /// No close is pending for that window (already answered, timed out or
  /// closed): do nothing.
  Ignore,
}

/// What a close request's timer should do when it wakes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseTimeout {
  /// The request is still unanswered after [`CLOSE_REPLY_TIMEOUT`] of
  /// counted time: close the window.
  Close,
  /// The request was answered or replaced: the timer is done.
  Ignore,
  /// Not yet (a synchronous dialog ran or is running): check again after
  /// this long.
  Wait(std::time::Duration),
}

/// The close requests waiting for the app's answer, keyed by window, each
/// with a generation so a timer started for an earlier request can't close a
/// window whose later request is still pending; and the synchronous dialogs
/// the JavaScript thread is in, whose time the timeout does not count.
#[derive(Default)]
pub struct PendingCloses {
  inner: std::sync::Mutex<PendingClosesState>,
}

#[derive(Default)]
struct PendingClosesState {
  next_token: u64,
  /// Window -> (token, when the request began, dialog time at that moment).
  pending: HashMap<u32, (u64, std::time::Instant, std::time::Duration)>,
  /// Synchronous dialogs open on the JavaScript thread (nested ones count).
  dialogs: u32,
  /// Total time spent in finished dialogs.
  dialog_time: std::time::Duration,
  /// When the outermost open dialog started.
  dialog_since: Option<std::time::Instant>,
}

impl PendingClosesState {
  /// Total dialog time up to `now`, the open dialog's included.
  fn dialog_time_at(&self, now: std::time::Instant) -> std::time::Duration {
    self.dialog_time
      + self
        .dialog_since
        .map(|since| now.saturating_duration_since(since))
        .unwrap_or_default()
  }
}

impl PendingCloses {
  /// Record a close request; returns the token its timeout must present.
  pub fn begin(&self, window_id: u32) -> u64 {
    self.begin_at(window_id, std::time::Instant::now())
  }

  fn begin_at(&self, window_id: u32, now: std::time::Instant) -> u64 {
    let mut guard = self.inner.lock().unwrap();
    guard.next_token += 1;
    let token = guard.next_token;
    let dialog_time = guard.dialog_time_at(now);
    guard.pending.insert(window_id, (token, now, dialog_time));
    token
  }

  /// The app answered (`prevented` = a listener called `preventDefault()`).
  pub fn reply(&self, window_id: u32, prevented: bool) -> CloseDecision {
    if self
      .inner
      .lock()
      .unwrap()
      .pending
      .remove(&window_id)
      .is_none()
    {
      return CloseDecision::Ignore;
    }
    if prevented {
      CloseDecision::Keep
    } else {
      CloseDecision::Close
    }
  }

  /// The timer of request `token` woke up: close only if that very request
  /// is still unanswered after [`CLOSE_REPLY_TIMEOUT`] of time not spent in
  /// a synchronous dialog.
  pub fn check_timeout(&self, window_id: u32, token: u64) -> CloseTimeout {
    self.check_timeout_at(window_id, token, std::time::Instant::now())
  }

  fn check_timeout_at(
    &self,
    window_id: u32,
    token: u64,
    now: std::time::Instant,
  ) -> CloseTimeout {
    let mut guard = self.inner.lock().unwrap();
    let Some(&(pending, began, dialog_at_begin)) =
      guard.pending.get(&window_id)
    else {
      return CloseTimeout::Ignore;
    };
    if pending != token {
      return CloseTimeout::Ignore;
    }
    if guard.dialogs > 0 {
      // Paused: look again once the dialog may be over.
      return CloseTimeout::Wait(std::time::Duration::from_millis(250));
    }
    let paused = guard.dialog_time_at(now).saturating_sub(dialog_at_begin);
    let counted = now.saturating_duration_since(began).saturating_sub(paused);
    if counted >= CLOSE_REPLY_TIMEOUT {
      guard.pending.remove(&window_id);
      CloseTimeout::Close
    } else {
      CloseTimeout::Wait(CLOSE_REPLY_TIMEOUT - counted)
    }
  }

  /// The JavaScript thread entered a synchronous dialog.
  pub fn dialog_began(&self) {
    self.dialog_began_at(std::time::Instant::now());
  }

  fn dialog_began_at(&self, now: std::time::Instant) {
    let mut guard = self.inner.lock().unwrap();
    guard.dialogs += 1;
    if guard.dialogs == 1 {
      guard.dialog_since = Some(now);
    }
  }

  /// The JavaScript thread left a synchronous dialog.
  pub fn dialog_ended(&self) {
    self.dialog_ended_at(std::time::Instant::now());
  }

  fn dialog_ended_at(&self, now: std::time::Instant) {
    let mut guard = self.inner.lock().unwrap();
    guard.dialogs = guard.dialogs.saturating_sub(1);
    if guard.dialogs == 0
      && let Some(since) = guard.dialog_since.take()
    {
      guard.dialog_time += now.saturating_duration_since(since);
    }
  }

  /// The window closed some other way (`close()`, quit): forget it.
  pub fn forget(&self, window_id: u32) {
    self.inner.lock().unwrap().pending.remove(&window_id);
  }
}

/// laufey's C ABI takes NUL-terminated strings, so a JS string with an
/// embedded NUL (`"a\0b"`) cannot cross it: the laufey crate panicked on one,
/// and a panic there exits the whole app. Every op that hands a string to the
/// backend refuses one first, with a TypeError naming the argument.
fn reject_nul(what: &str, value: &str) -> Result<(), deno_error::JsErrorBox> {
  if value.contains('\0') {
    Err(deno_error::JsErrorBox::type_error(format!(
      "{what} must not contain a NUL character"
    )))
  } else {
    Ok(())
  }
}

fn reject_nul_opt(
  what: &str,
  value: Option<&str>,
) -> Result<(), deno_error::JsErrorBox> {
  value.map_or(Ok(()), |v| reject_nul(what, v))
}

/// [`reject_nul`] over a menu: labels, ids, accelerators, tooltips, roles.
fn reject_nul_in_menu(
  items: &[MenuItem],
) -> Result<(), deno_error::JsErrorBox> {
  for item in items {
    match item {
      MenuItem::Item {
        label,
        id,
        accelerator,
        tooltip,
        ..
      } => {
        reject_nul("a menu item label", label)?;
        reject_nul_opt("a menu item id", id.as_deref())?;
        reject_nul_opt("a menu item accelerator", accelerator.as_deref())?;
        reject_nul_opt("a menu item tooltip", tooltip.as_deref())?;
      }
      MenuItem::Submenu { label, items } => {
        reject_nul("a submenu label", label)?;
        reject_nul_in_menu(items)?;
      }
      MenuItem::Separator => {}
      MenuItem::Role { role } => reject_nul("a menu role", role)?,
    }
  }
  Ok(())
}

/// [`reject_nul`] over a value handed back to the page (a bound function's
/// result): every string and object key.
fn reject_nul_in_value(
  value: &DesktopValue,
) -> Result<(), deno_error::JsErrorBox> {
  match value {
    DesktopValue::String(s) => reject_nul("a string in the result", s),
    DesktopValue::List(items) => items.iter().try_for_each(reject_nul_in_value),
    DesktopValue::Dict(entries) => entries.iter().try_for_each(|(k, v)| {
      reject_nul("a key in the result", k)?;
      reject_nul_in_value(v)
    }),
    DesktopValue::Null
    | DesktopValue::Bool(_)
    | DesktopValue::Int(_)
    | DesktopValue::Double(_)
    | DesktopValue::Binary(_) => Ok(()),
  }
}

fn reject_nul_in_notification(
  request: &NotificationRequest,
) -> Result<(), deno_error::JsErrorBox> {
  reject_nul("a notification title", &request.title)?;
  reject_nul_opt("a notification body", request.body.as_deref())?;
  reject_nul_opt("a notification tag", request.tag.as_deref())?;
  reject_nul_opt("notification data", request.data.as_deref())?;
  for action in &request.actions {
    reject_nul("a notification action", &action.action)?;
    reject_nul("a notification action title", &action.title)?;
  }
  Ok(())
}

fn reject_nul_in_file_dialog(
  request: &FileDialogRequest,
) -> Result<(), deno_error::JsErrorBox> {
  reject_nul_opt("the dialog title", request.title.as_deref())?;
  reject_nul_opt("the dialog defaultPath", request.default_path.as_deref())?;
  reject_nul_opt("the dialog buttonLabel", request.button_label.as_deref())?;
  for filter in &request.filters {
    reject_nul("a filter name", &filter.name)?;
    for ext in &filter.extensions {
      reject_nul("a filter extension", ext)?;
    }
  }
  Ok(())
}

/// For text that must reach the backend whatever it holds (an error
/// message on its way to a dialog or to the page): NUL becomes U+FFFD.
fn replace_nul(text: String) -> String {
  if text.contains('\0') {
    text.replace('\0', "\u{FFFD}")
  } else {
    text
  }
}

/// How a window is closed for real (an answered or timed-out close request,
/// `close()`, DevTools).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeClose {
  /// Destroy the OS window.
  Destroy,
  /// A WebGPU surface holds the window's native handles, and destroying the
  /// OS window under it would leave the surface pointing at freed memory:
  /// hide it instead, kept until the process ends, and count it as closed.
  /// `quit` is set when that was the last open window and the app quits on
  /// its last window closing (the hidden window would otherwise keep the
  /// app running).
  HideAndKeep { quit: bool },
}

/// See [`NativeClose`]. `others_open`: whether another window is still open
/// once this one is closed.
pub fn native_close_action(
  surface_attached: bool,
  quit_on_last_window_closed: bool,
  others_open: bool,
) -> NativeClose {
  if !surface_attached {
    return NativeClose::Destroy;
  }
  NativeClose::HideAndKeep {
    quit: quit_on_last_window_closed && !others_open,
  }
}

/// Marks a synchronous dialog on the JavaScript thread for the duration of
/// the call (see [`CLOSE_REPLY_TIMEOUT`]).
struct SyncDialog<'a>(&'a dyn DesktopApi);

impl<'a> SyncDialog<'a> {
  fn begin(api: &'a dyn DesktopApi) -> Self {
    api.sync_dialog_began();
    Self(api)
  }
}

impl Drop for SyncDialog<'_> {
  fn drop(&mut self) {
    self.0.sync_dialog_ended();
  }
}

/// What can reveal the hidden bootstrap window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevealTrigger {
  /// Its first navigation finished loading.
  FirstLoad,
  /// The safety net that shows it when the load never finishes.
  Fallback,
}

/// Whether the runtime may reveal the bootstrap window on its own.
///
/// Never when `desktop.initialWindow.showOnFirstLoad` is false (a tray-only
/// app), never once app code has called `show()`, `hide()` or `close()` on it
/// (the app owns its visibility from then on), and only once.
pub fn should_reveal_initial_window(
  _trigger: RevealTrigger,
  show_on_first_load: bool,
  app_controlled: bool,
  already_revealed: bool,
) -> bool {
  show_on_first_load && !app_controlled && !already_revealed
}

/// A dialog the backend has no way to show here (laufey API 45): nothing
/// was shown, which is not the user cancelling. `alert()` / `confirm()` /
/// `prompt()` throw `Deno.errors.NotSupported` for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialogUnsupported;

/// The `NotSupported` error a page's `alert()` / `confirm()` / `prompt()`
/// gets when no dialog can be shown here.
fn dialog_unsupported_error(what: &str) -> JsErrorBox {
  JsErrorBox::new(
    "NotSupported",
    format!(
      "{what} can't be shown here: the backend has no way to show a dialog \
       (on Linux: no kdialog, zenity or GTK display)"
    ),
  )
}

pub trait DesktopApi: Send + Sync + 'static {
  /// Create a new window with the given dimensions and return its ID.
  ///
  /// `frameless` drops the title bar and standard window chrome.
  /// `no_activate` makes the window a floating, non-activating utility panel
  /// (used for tray / menu-bar popovers): it floats above normal windows and
  /// does not steal key focus from the foreground app when shown.
  /// `transparent` gives the window a transparent background so the page's own
  /// alpha composites against whatever is behind the window. These are all
  /// creation-time properties and cannot be changed afterwards. `hidden`
  /// creates the window without showing it (`show: false`); `overlay` asks
  /// for a wlr-layer-shell overlay surface where the compositor has one
  /// (laufey API 50).
  #[allow(
    clippy::too_many_arguments,
    reason = "one argument per creation-time window property"
  )]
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
  ) -> u32;
  /// Create a window attached to `parent_window_id` as an OS child / owned
  /// window ordered immediately above the parent (laufey API 70). Returns 0
  /// if `parent_window_id` is unknown / closed or unsupported on this backend.
  #[allow(
    clippy::too_many_arguments,
    reason = "one argument per creation-time window property"
  )]
  fn create_child_window(
    &self,
    _parent_window_id: u32,
    _width: i32,
    _height: i32,
    _frameless: bool,
    _no_activate: bool,
    _transparent_titlebar: bool,
    _transparent: bool,
    _hidden: bool,
    _overlay: bool,
    _background_throttling: bool,
    _macos_hidden_order_out: bool,
  ) -> u32 {
    0
  }
  /// Close a specific window.
  fn close_window(&self, window_id: u32);
  /// Returns true if the given window has been closed (either via
  /// `close_window` or because the OS window was destroyed).
  fn is_closed(&self, window_id: u32) -> bool;

  fn set_title(&self, window_id: u32, title: &str);

  fn get_window_size(&self, window_id: u32) -> (i32, i32);
  fn set_window_size(&self, window_id: u32, width: i32, height: i32);
  /// Chrome-inclusive size (`window.outerWidth` / `outerHeight`).
  fn get_window_outer_size(&self, window_id: u32) -> (i32, i32);

  /// Physical pixels per DIP for this window (`window.devicePixelRatio`).
  fn get_window_scale_factor(&self, window_id: u32) -> f64;

  fn get_window_position(&self, window_id: u32) -> (i32, i32);
  fn set_window_position(&self, window_id: u32, x: i32, y: i32);
  /// Content-view origin in the same space as `get_window_position`.
  fn get_window_inner_position(&self, window_id: u32) -> (i32, i32);

  fn is_resizable(&self, window_id: u32) -> bool;
  fn set_resizable(&self, window_id: u32, resizable: bool);

  fn is_always_on_top(&self, window_id: u32) -> bool;
  fn set_always_on_top(&self, window_id: u32, always_on_top: bool);

  /// Overall window opacity in `0.0..=1.0` (1.0 == fully opaque). Fades the
  /// whole window uniformly (chrome included), unlike the `transparent`
  /// creation flag which honors the page's per-pixel alpha.
  fn get_window_opacity(&self, window_id: u32) -> f64;
  fn set_window_opacity(&self, window_id: u32, opacity: f64);

  fn is_visible(&self, window_id: u32) -> bool;
  /// Whether any of the app's open windows is visible, for work that only
  /// matters while one is (`Deno.desktop.systemStats` subscriptions):
  /// `Some(false)` only when at least one window is open and every one is
  /// hidden ([`windows_visibility`]); an app with no window (a tray-only app)
  /// is `Some(true)`. `None` when the backend can't say, which callers treat
  /// as visible.
  fn any_window_visible(&self) -> Option<bool> {
    None
  }
  fn show(&self, window_id: u32);
  fn hide(&self, window_id: u32);
  fn focus(&self, window_id: u32);

  /// Expose binding `name` to the window's page, callable from the documents
  /// [`bind_call_allowed`] admits for `origins`.
  fn bind(&self, window_id: u32, name: &str, origins: BindOrigins);
  fn unbind(&self, window_id: u32, name: &str);

  fn navigate(&self, window_id: u32, url: &str);
  /// End the app the way closing the last window does (laufey `quit`):
  /// remaining windows close without a `close` event.
  fn quit(&self);
  /// Answer the OS's quit request in progress (laufey API 52); `false` keeps
  /// the app running and asks the OS to stop a session end.
  fn answer_quit_request(&self, _allow: bool) {}
  /// Whether the OS is still waiting on that answer: false once it was given
  /// or laufey's deadline passed.
  fn quit_request_pending(&self) -> bool {
    false
  }

  /// Start (`true`) or stop reporting the windows' top-level navigations as
  /// [`DesktopEvent::WillNavigate`] (laufey API 56). Reported only while a
  /// window has a "willnavigate" listener: a backend that can't hold a
  /// navigation cancels and restarts it to wait for the answer. `false` when
  /// the backend has no such hook.
  fn set_will_navigate(&self, _enabled: bool) -> bool {
    false
  }
  /// Answer a reported navigation: 0 the navigation guard decides, 1 load
  /// it in the window, 2 refuse it. `false` when it is not waiting.
  fn answer_will_navigate(&self, _request_id: u64, _decision: u32) -> bool {
    false
  }
  /// Set (`None`: remove) the app's own application menu, owned by no window
  /// (laufey API 56): macOS shows it while the key window has no menu of its
  /// own and with no window open. `false` where the OS has no app menu bar
  /// (Windows, Linux), where `Deno.desktop.setApplicationMenu` sets it on
  /// every window instead.
  fn set_app_menu(&self, _menu: Option<Vec<MenuItem>>) -> bool {
    false
  }

  // --- Window state, constraints, screens and chrome (laufey API 38). The
  // defaults are a backend that can do none of it.

  fn window_capabilities(&self) -> WindowCapabilitiesInfo {
    WindowCapabilitiesInfo::default()
  }
  /// Apply one native tree batch to the window's tree (laufey API 61): the
  /// backend copies it and applies it whole on its UI thread before the
  /// next frame, in commit order. The default is a backend with no native
  /// tree.
  fn native_tree_commit(
    &self,
    _window_id: u32,
    _batch: &[u8],
  ) -> Result<(), NativeTreeCommitError> {
    Err(NativeTreeCommitError::Unsupported)
  }
  fn set_window_state(&self, _window_id: u32, _action: WindowAction) {}
  fn get_window_state(&self, _window_id: u32) -> WindowStateInfo {
    WindowStateInfo::default()
  }
  /// `[min_width, min_height, max_width, max_height]`, 0 = no limit.
  fn set_size_constraints(&self, _window_id: u32, _constraints: [i32; 4]) {}
  fn get_size_constraints(&self, _window_id: u32) -> [i32; 4] {
    [0; 4]
  }
  fn screens(&self) -> Vec<ScreenInfo> {
    Vec::new()
  }
  fn window_screen_id(&self, _window_id: u32) -> Option<i64> {
    None
  }
  /// The app's on-screen windows as the OS stacks them, front to back
  /// (laufey `window_z_order`); `None` where the backend can't tell.
  fn window_order(&self) -> Option<Vec<u32>> {
    None
  }
  /// The pointer, asked of the OS now (laufey `pointer_state`); `None` where
  /// the backend can't tell.
  fn pointer(&self) -> Option<PointerInfo> {
    None
  }
  /// 0 default, 1 hidden, 2 hidden inset.
  fn set_titlebar_style(&self, _window_id: u32, _style: i32) -> bool {
    false
  }
  /// laufey `LAUFEY_TITLE_*`: 0 visible, 1 hidden (API 57).
  fn set_title_visibility(&self, _window_id: u32, _visibility: i32) -> bool {
    false
  }
  /// laufey `LAUFEY_TOOLBAR_STYLE_*`: 0 automatic, 1 unified, 2 unified
  /// compact, 3 expanded (API 57, macOS 11+).
  fn set_toolbar_style(&self, _window_id: u32, _style: i32) -> bool {
    false
  }

  // --- Embedded web views (laufey API 58). The defaults are a backend
  // without them: `createWebView` refuses with "unsupported", so no web view
  // id ever exists for the rest.

  fn webview_capabilities(&self) -> WebViewCapabilitiesInfo {
    WebViewCapabilitiesInfo::default()
  }
  /// Create a web view in `window_id`; its events go to the event queue as
  /// [`DesktopEvent::WebView`], `"closed"` last. The id (> 0), or the error
  /// code: "unsupported", "not_allowed_url", "limit", "no_window",
  /// "invalid", "closed", "failed".
  fn create_webview(
    &self,
    _window_id: u32,
    _options: WebViewOptionsInfo,
  ) -> Result<u32, &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// False for an unknown or closed id.
  fn webview_set_bounds(
    &self,
    _webview_id: u32,
    _bounds: WebViewBoundsInfo,
  ) -> bool {
    false
  }
  fn webview_set_visible(&self, _webview_id: u32, _visible: bool) -> bool {
    false
  }
  /// The error code: "not_allowed_url", "closed", "invalid", "failed".
  fn webview_navigate(
    &self,
    _webview_id: u32,
    _url: &str,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WEBVIEW_COMMAND_*`: back, forward, reload, reload ignoring the cache,
  /// stop, focus. False for an unknown id or command.
  fn webview_command(&self, _webview_id: u32, _command: u32) -> bool {
    false
  }
  /// The web view's state as JSON (`WebView.state()`), `None` for an
  /// unknown id.
  fn webview_state(&self, _webview_id: u32) -> Option<String> {
    None
  }
  /// Run `script` in the page's isolated world: the result as JSON text, or
  /// the error code ("error", "not_serializable", "closed", "failed", …) and
  /// message. Resolves exactly once.
  fn webview_evaluate(
    &self,
    _webview_id: u32,
    _script: String,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// What the web view shows now: `format` 0 PNG, 1 JPEG (`quality` 0..100),
  /// `scale` output pixels per CSS pixel (`None`: device pixels); the image
  /// bytes, or the error code and message.
  fn webview_capture(
    &self,
    _webview_id: u32,
    _format: u32,
    _quality: u8,
    _scale: Option<f64>,
  ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Close it (its "closed" event follows, maybe later). False for an
  /// unknown id.
  fn webview_close(&self, _webview_id: u32) -> bool {
    false
  }
  /// Its place among the window's views (higher is above). False where
  /// unsupported or for an unknown id.
  fn webview_set_z_order(&self, _webview_id: u32, _z_order: i32) -> bool {
    false
  }
  /// Page zoom, 0.25..5. False where unsupported or for an unknown id.
  fn webview_set_zoom(&self, _webview_id: u32, _factor: f64) -> bool {
    false
  }
  /// The page zoom; `None` for an unknown id or where unsupported.
  fn webview_zoom(&self, _webview_id: u32) -> Option<f64> {
    None
  }
  /// Highlight the next (`forward`) or previous match of `text`; a
  /// "find-result" event reports the count.
  fn webview_find(
    &self,
    _webview_id: u32,
    _text: &str,
    _forward: bool,
    _match_case: bool,
  ) -> bool {
    false
  }
  fn webview_stop_find(&self, _webview_id: u32) -> bool {
    false
  }
  /// Open the engine's DevTools for the view; the error code
  /// ("not_allowed", "closed", "unsupported", …).
  fn webview_open_devtools(
    &self,
    _webview_id: u32,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Print the page with the OS print dialog.
  fn webview_print(&self, _webview_id: u32) -> bool {
    false
  }
  /// Replace the accelerators the view forwards to the app ("key" events
  /// with `forwarded: true`). False where unsupported or for an unknown id.
  fn webview_set_forward_keys(
    &self,
    _webview_id: u32,
    _keys: &[String],
  ) -> bool {
    false
  }
  /// Decide or control a download of a view created with `downloads:
  /// "app"` (laufey API 59): `path` only for [`WebViewDownloadAction::Save`].
  /// The error code ("invalid", "closed", "unsupported", "failed").
  fn webview_download_control(
    &self,
    _webview_id: u32,
    _download_id: u32,
    _action: WebViewDownloadAction,
    _path: Option<&str>,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Answer a permission request of a view created with `permissions:
  /// "app"` (laufey API 59). The error code, as above.
  fn webview_permission_respond(
    &self,
    _webview_id: u32,
    _request_id: u32,
    _allow: bool,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Become (`Some(flags)`) or stop being (`None`) the WebAuthn provider of
  /// the app's web views and window pages (laufey API 63): each ceremony a
  /// page starts then arrives as [`DesktopEvent::WebAuthnRequest`] (its end
  /// unanswered as [`DesktopEvent::WebAuthnCancel`]) and waits for
  /// [`DesktopApi::webauthn_provider_respond`]. A request the queue refuses
  /// is answered `NotAllowedError` by the backend at once; stopping fails
  /// every unanswered ceremony the same way. `false` where the backend has
  /// no hook (`WebViewCapabilitiesInfo::webauthn_provider`).
  fn set_webauthn_provider(
    &self,
    _flags: Option<WebAuthnProviderFlagsInfo>,
  ) -> bool {
    false
  }
  /// Answer a reported ceremony once with laufey's response document
  /// (`{"type":"credential",…}`, `{"type":"error",…}` or
  /// `{"type":"fallthrough"}`). `false` for an unknown (answered, cancelled)
  /// id, a document that isn't a JSON object, or a backend without the hook.
  fn webauthn_provider_respond(
    &self,
    _request_id: u64,
    _response_json: &str,
  ) -> bool {
    false
  }
  /// Clear the `kinds` (`LAUFEY_WEBVIEW_CLEAR_*` mask) of web view
  /// partition `partition` (`None`: the default), live views or not, from
  /// `since_ms` on (0: everything; laufey API 65, `webview_clear_data`).
  /// Resolves exactly once: the kinds the engine left as they are (a mask)
  /// and why, or the error code (`invalid`, `unsupported`, `failed`) and
  /// message.
  fn webview_clear_data(
    &self,
    _partition: Option<String>,
    _kinds: u32,
    _since_ms: i64,
  ) -> DesktopFuture<ClearDataResult> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Whether the app is the OS's default web browser: the result and the
  /// status document (laufey API 65, `default_browser_status`). BLOCKS
  /// briefly (LaunchServices, COM, `xdg-settings`; about 5 s at most): the
  /// op calls it on the blocking pool.
  fn default_browser_status(&self) -> (DefaultBrowserResult, String) {
    (
      DefaultBrowserResult::NotSupported,
      DEFAULT_BROWSER_UNSUPPORTED_STATUS.to_string(),
    )
  }
  /// Ask to make the app the default web browser (laufey API 65,
  /// `set_default_browser`): resolves exactly once, when the OS (or the
  /// user, in its confirmation) answered, with the result and the status
  /// afterwards.
  fn set_default_browser(
    &self,
  ) -> DesktopFuture<(DefaultBrowserResult, String)> {
    Box::pin(async {
      (
        DefaultBrowserResult::NotSupported,
        DEFAULT_BROWSER_UNSUPPORTED_STATUS.to_string(),
      )
    })
  }
  /// The `LAUFEY_CONTENT_RULE_*` actions this engine enforces (laufey API
  /// 66, `webview_content_rule_actions`; 0: none, or no content blocking).
  fn content_rule_actions(&self) -> u32 {
    0
  }
  /// Compile `json` (a Safari content-blocker rule list) and install it as
  /// `identifier`, replacing the list of that name (laufey API 66,
  /// `webview_content_rules_add`). Resolves exactly once: the actions the
  /// list uses that this engine does not enforce (a mask), or the failure.
  fn content_rules_add(
    &self,
    _identifier: String,
    _json: String,
  ) -> DesktopFuture<ContentRulesResult> {
    Box::pin(async {
      Err(ContentRulesFailure {
        code: WEBVIEW_UNSUPPORTED,
        rule_index: None,
        message: content_rules_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      })
    })
  }
  /// Remove the list installed as `identifier` from every view and
  /// partition (laufey API 66, `webview_content_rules_remove`). Resolves
  /// exactly once (`Ok(0)` when removed).
  fn content_rules_remove(
    &self,
    _identifier: String,
  ) -> DesktopFuture<ContentRulesResult> {
    Box::pin(async {
      Err(ContentRulesFailure {
        code: WEBVIEW_UNSUPPORTED,
        rule_index: None,
        message: content_rules_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      })
    })
  }
  /// The lists web view `webview_id` applies, in order (`None`: its
  /// partition's again; laufey API 66, `webview_content_rules_set`). The
  /// error is laufey's code.
  fn content_rules_set(
    &self,
    _webview_id: u32,
    _identifiers: Option<&[String]>,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// The lists the views of `partition` apply when they have none of their
  /// own, now and when created later (laufey API 66,
  /// `webview_content_rules_set_partition`).
  fn content_rules_set_partition(
    &self,
    _partition: &str,
    _identifiers: &[String],
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// The sites on whose pages none of web view `webview_id`'s lists act
  /// (laufey API 66, `webview_content_rules_allow_sites`).
  fn content_rules_allow_sites(
    &self,
    _webview_id: u32,
    _hosts: &[String],
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// The requests web view `webview_id`'s lists blocked since its last
  /// top-level navigation started; `None` for an unknown view or where the
  /// engine can't count them (laufey API 66,
  /// `webview_content_rules_blocked_count`).
  fn content_blocked_count(&self, _webview_id: u32) -> Option<u64> {
    None
  }
  /// `WebView.loadFile(fileUrl, readAccessUrl)` (laufey API 69).
  fn webview_load_file(
    &self,
    _webview_id: u32,
    _file_url: &str,
    _read_access_url: &str,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WebView.securityInfo()` (laufey API 69): returns JSON with `state`,
  /// optional `protocol`/`cipher`/`errors`/`certificate`/`chain`.
  fn webview_security_info(
    &self,
    _webview_id: u32,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// `WebView.respondToCertificateError(id, allow)` (laufey API 69).
  fn webview_cert_error_respond(
    &self,
    _webview_id: u32,
    _request_id: u64,
    _allow: bool,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WebView.terminate()` (laufey API 69).
  fn webview_terminate_process(
    &self,
    _webview_id: u32,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WebView.processInfo()` (laufey API 69): returns JSON with optional
  /// `pid` and `memoryBytes`.
  fn webview_process_info(
    &self,
    _webview_id: u32,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// `Deno.desktop.setWebViewPrivacyPolicy(options)` (laufey API 69).
  fn webview_set_privacy_policy(
    &self,
    _partition: Option<String>,
    _policy_json: String,
  ) -> DesktopFuture<Result<(), (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// `WebView.setInspectable(inspectable)` (laufey API 69).
  fn webview_set_inspectable(
    &self,
    _webview_id: u32,
    _inspectable: bool,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WebView.isInspectable()` (laufey API 69).
  fn webview_is_inspectable(
    &self,
    _webview_id: u32,
  ) -> Result<bool, &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WebView.printToPdf(options)` (laufey API 69): renders the view to raw
  /// PDF bytes.
  fn webview_print_to_pdf(
    &self,
    _webview_id: u32,
    _options_json: Option<String>,
  ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// `WebView.setMuted(muted)` (laufey API 71).
  fn webview_set_muted(
    &self,
    _webview_id: u32,
    _muted: bool,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WebView.isMuted()` (laufey API 71).
  fn webview_is_muted(&self, _webview_id: u32) -> Result<bool, &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// `WebView.togglePictureInPicture()` (laufey API 71): returns JSON
  /// `{"pip": bool}`.
  fn webview_toggle_pip(
    &self,
    _webview_id: u32,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// `WebView.mediaState()` (laufey API 71): returns `MEDIA_STATE` JSON.
  fn webview_get_media_state(
    &self,
    _webview_id: u32,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Native CDP command passthrough (WebView2 / CEF, laufey API 71).
  fn webview_cdp_send(
    &self,
    _webview_id: u32,
    _method: &str,
    _params_json: &str,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Native CDP event subscribe (WebView2 / CEF, laufey API 71).
  fn webview_cdp_subscribe(
    &self,
    _webview_id: u32,
    _event_name: &str,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Native CDP event unsubscribe (WebView2 / CEF, laufey API 71).
  fn webview_cdp_unsubscribe(
    &self,
    _webview_id: u32,
    _event_name: &str,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Load an unpacked browser extension into `partition` (laufey API 71).
  fn webview_extension_load(
    &self,
    _partition: Option<String>,
    _path: String,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// List loaded browser extensions for `partition` (laufey API 71).
  fn webview_extension_list(
    &self,
    _partition: Option<String>,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Enable or disable a browser extension (laufey API 71).
  fn webview_extension_set_enabled(
    &self,
    _partition: Option<String>,
    _extension_id: String,
    _enabled: bool,
  ) -> DesktopFuture<Result<(), (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Remove a browser extension from `partition` (laufey API 71).
  fn webview_extension_remove(
    &self,
    _partition: Option<String>,
    _extension_id: String,
  ) -> DesktopFuture<Result<(), (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Open an extension action popup anchored to `webview_id` (laufey API 71).
  fn webview_extension_open_popup(
    &self,
    _partition: Option<String>,
    _extension_id: &str,
    _webview_id: u32,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Respond to a pending extension permission request (laufey API 71).
  fn webview_extension_respond_permission(
    &self,
    _request_id: u64,
    _allow: bool,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Suspend or resume web view `webview_id` (laufey API 72).
  fn webview_set_suspended(
    &self,
    _webview_id: u32,
    _suspended: bool,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Whether web view `webview_id` is currently suspended (laufey API 72).
  fn webview_is_suspended(
    &self,
    _webview_id: u32,
  ) -> Result<bool, &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Extended screenshot capture (`fullPage` / `clip`, laufey API 72).
  fn webview_capture_ex(
    &self,
    _webview_id: u32,
    _options_json: &str,
  ) -> DesktopFuture<Result<Vec<u8>, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// List cookies in `partition`, optionally filtered to `domain` (API 72).
  fn webview_list_cookies(
    &self,
    _partition: Option<String>,
    _domain: Option<String>,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Delete matching cookie(s) in `partition` (laufey API 72).
  fn webview_delete_cookie(
    &self,
    _partition: Option<String>,
    _cookie_json: String,
  ) -> DesktopFuture<Result<String, (&'static str, String)>> {
    Box::pin(async {
      Err((
        WEBVIEW_UNSUPPORTED,
        webview_error_message(WEBVIEW_UNSUPPORTED).to_string(),
      ))
    })
  }
  /// Update or clear OS Now Playing metadata for `webview_id` (laufey API 72).
  fn webview_set_now_playing(
    &self,
    _webview_id: u32,
    _metadata_json: Option<&str>,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Pause all active media playback in `webview_id` (laufey API 73).
  fn webview_pause_all_media_playback(
    &self,
    _webview_id: u32,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Suspend or resume all media playback in `webview_id` (laufey API 73).
  fn webview_set_media_playback_suspended(
    &self,
    _webview_id: u32,
    _suspended: bool,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Start live OS speech recognition (laufey API 71).
  fn speech_recognition_start(
    &self,
    _lang: Option<String>,
    _on_device_only: bool,
    _interim_results: bool,
  ) -> Result<(), &'static str> {
    Err("unsupported")
  }
  /// Stop active OS speech recognition (laufey API 71).
  fn speech_recognition_stop(&self) {}
  /// Supported BCP-47 speech recognition locales JSON array (laufey API 71).
  fn speech_recognition_locales(&self) -> DesktopFuture<String> {
    Box::pin(async { "[]".to_string() })
  }
  /// Where the autofill hook fires (laufey API 67, `autofill_capabilities`).
  fn autofill_capabilities(&self) -> AutofillCapabilitiesInfo {
    AutofillCapabilitiesInfo::default()
  }
  /// Receive (`true`) or stop receiving (`false`) the autofill events of
  /// every web view and window page (laufey API 67): each then arrives as
  /// [`DesktopEvent::Autofill`] and waits (but for a `"submit"`) for at
  /// most one [`DesktopApi::autofill_respond`]; an unanswered one needs
  /// none. Stopping drops the unanswered ones. `false` where the backend has
  /// no hook ([`AutofillCapabilitiesInfo::supported`]).
  fn set_autofill_handler(&self, _enabled: bool) -> bool {
    false
  }
  /// Answer autofill event `event_id` at most once with laufey's answer
  /// document (`{"kind":"offer",…}`, `{"kind":"fill",…}` or
  /// `{"kind":"none"}`).
  fn autofill_respond(
    &self,
    _event_id: u64,
    _answer_json: &str,
  ) -> AutofillRespondStatus {
    AutofillRespondStatus::Unsupported
  }
  /// Where FedCM runs (laufey API 68, `fedcm_capabilities`).
  fn fedcm_capabilities(&self) -> FedcmCapabilitiesInfo {
    FedcmCapabilitiesInfo::default()
  }
  /// Receive (`true`) or stop receiving (`false`) the FedCM requests of
  /// every web view (laufey API 68): each then arrives as
  /// [`DesktopEvent::FedcmRequest`] and waits for one accepted
  /// [`DesktopApi::fedcm_respond`]; one that ends first arrives as
  /// [`DesktopEvent::FedcmCancel`]. Stopping rejects the unanswered ones
  /// with `NotAllowedError`. `false` where the backend has no FedCM
  /// ([`FedcmCapabilitiesInfo::supported`]).
  fn set_fedcm_handler(&self, _enabled: bool) -> bool {
    false
  }
  /// Answer FedCM request `request_id` with laufey's answer document
  /// (`{"accountId",…}`, `{"retry":true}` or `{"cancel":true}`); `false`
  /// for an id that isn't waiting, an answer the request doesn't take
  /// (which leaves it waiting) or a backend without FedCM.
  fn fedcm_respond(&self, _request_id: u64, _answer_json: &str) -> bool {
    false
  }
  /// The application menu of `window_id` (0 on macOS: the menu bar as it is
  /// now) or the Dock menu, read back from the OS as a JSON array of items
  /// (laufey API 59, `menu_snapshot`). `None` when there is no such menu or
  /// no read-back.
  fn menu_snapshot(
    &self,
    _kind: MenuSnapshotKind,
    _window_id: u32,
  ) -> Option<String> {
    None
  }
  fn set_traffic_light_position(
    &self,
    _window_id: u32,
    _position: Option<(i32, i32)>,
  ) -> bool {
    false
  }
  /// laufey `LAUFEY_BACKDROP_*` and, for vibrancy, `LAUFEY_VIBRANCY_*`.
  fn set_backdrop(
    &self,
    _window_id: u32,
    _backdrop: i32,
    _material: i32,
  ) -> bool {
    false
  }
  /// [`DesktopApi::set_backdrop`] with [`BackdropOptions`] (laufey API 62:
  /// the vibrancy state and rounded corners; already validated). The call
  /// replaces the whole backdrop setup. The default is a backend without
  /// options: it applies the backdrop alone and ignores them, as a backend
  /// that can't honour them does (`windowCapabilities()` says where they
  /// are).
  fn set_backdrop_with_options(
    &self,
    window_id: u32,
    backdrop: i32,
    material: i32,
    _options: BackdropOptions,
  ) -> bool {
    self.set_backdrop(window_id, backdrop, material)
  }
  /// Normal bounds as (x, y, content width, content height).
  fn get_normal_bounds(&self, _window_id: u32) -> Option<(i32, i32, i32, i32)> {
    None
  }
  fn set_quit_on_last_window_closed(&self, _quit: bool) {}

  // --- Overlay windows, the activation policy, tray events and speech
  // (laufey API 50). The defaults are a backend that can do none of it.

  /// Click passthrough (`setIgnoreMouseEvents`), with forwarding of mouse
  /// moves while it is on.
  fn set_ignore_mouse_events(
    &self,
    _window_id: u32,
    _ignore: bool,
    _forward: bool,
  ) {
  }
  /// The input region (`setHitRegion`): content-DIP rectangles that take the
  /// mouse; `None` removes it.
  fn set_hit_region(&self, _window_id: u32, _rects: Option<&[DesktopRect]>) {}
  fn set_skip_taskbar(&self, _window_id: u32, _skip: bool) -> bool {
    false
  }
  fn set_visible_on_all_workspaces(
    &self,
    _window_id: u32,
    _visible: bool,
    _visible_on_full_screen: bool,
  ) -> bool {
    false
  }
  /// `level` is laufey's `LAUFEY_WINDOW_LEVEL_*` (0 normal .. 4 screen saver).
  fn set_window_level(&self, _window_id: u32, _level: i32) -> bool {
    false
  }
  /// laufey `LAUFEY_ACTIVATION_POLICY_*` (0 regular, 1 accessory, 2
  /// prohibited); `false` where there is none.
  fn set_activation_policy(&self, _policy: i32) -> bool {
    false
  }
  fn activation_policy(&self) -> Option<i32> {
    None
  }
  fn tray_capabilities(&self) -> TrayCapabilitiesInfo {
    TrayCapabilitiesInfo::default()
  }
  fn pop_up_tray_menu(&self, _tray_id: u32) -> bool {
    false
  }
  /// Speaks the request; the future resolves when the utterance ends.
  fn speak(
    &self,
    _request: SpeechRequestInfo,
  ) -> DesktopFuture<SpeechOutcomeInfo> {
    Box::pin(async {
      SpeechOutcomeInfo {
        outcome: "unsupported",
        message: None,
      }
    })
  }
  fn stop_speaking(&self) {}
  /// The installed voices, laufey's JSON array.
  fn speech_voices(&self) -> DesktopFuture<String> {
    Box::pin(async { "[]".to_string() })
  }
  /// The app answered a close request (see [`PendingCloses`]).
  fn close_reply(&self, _window_id: u32, _prevented: bool) {}

  // --- Drag and drop, file dialogs, rich clipboard (laufey API 39) ---
  //
  // The defaults are a runtime without any of it: drags and dialogs fail,
  // and the clipboard is text only.

  /// Drag `paths` out of the window (laufey `start_file_drag`). The drag is
  /// requested when this is called; the future resolves when it ends.
  fn start_file_drag(
    &self,
    _window_id: u32,
    _paths: Vec<String>,
    _icon_png: Option<Vec<u8>>,
  ) -> DesktopFuture<DragOutcome> {
    Box::pin(async { DragOutcome::Failed })
  }
  /// Make `activity_json` the app's current user activity (Handoff,
  /// Spotlight; laufey API 49), or end it with `None`. False where there are
  /// none (Windows, Linux) or for an invalid activity.
  fn set_user_activity(&self, _activity_json: Option<&str>) -> bool {
    false
  }
  /// The next activity the user continues (its JSON), or `None` once there
  /// will be none (laufey API 49).
  fn next_user_activity(&self) -> DesktopFuture<Option<String>> {
    Box::pin(async { None })
  }
  /// Show the OS share sheet over `window_id` (laufey API 49); the future
  /// resolves when it ends (or at once for a refusal).
  fn share(
    &self,
    _window_id: u32,
    _request: ShareRequestInfo,
  ) -> DesktopFuture<ShareOutcomeInfo> {
    Box::pin(async {
      ShareOutcomeInfo {
        outcome: "not_supported",
        detail: None,
      }
    })
  }
  /// Show a file dialog. Returns the backend's dialog id (0 when the request
  /// was answered at once) and its outcome; the dialog is requested when this
  /// is called, and the runtime thread never blocks on it.
  fn show_file_dialog(
    &self,
    _request: FileDialogRequest,
  ) -> (u32, DesktopFuture<FileDialogOutcome>) {
    (0, Box::pin(async { FileDialogOutcome::Failed }))
  }
  /// Close an open dialog as cancelled. False when it isn't open.
  fn cancel_file_dialog(&self, _dialog_id: u32) -> bool {
    false
  }
  /// Show a message box (laufey API 54); the runtime thread never blocks on
  /// it. The default is a runtime without them.
  fn show_message_box(
    &self,
    _request: MessageBoxRequest,
  ) -> DesktopFuture<MessageBoxOutcome> {
    Box::pin(async { MessageBoxOutcome::Failed })
  }
  fn clipboard_capabilities(&self) -> ClipboardCapabilitiesInfo {
    ClipboardCapabilitiesInfo {
      text: true,
      ..Default::default()
    }
  }
  /// Blocking (runs on the blocking pool), like `read_clipboard_text`.
  fn read_clipboard_html(&self) -> Option<String> {
    None
  }
  fn write_clipboard_html(&self, _html: &str, _text: Option<&str>) -> bool {
    false
  }
  /// PNG bytes.
  fn read_clipboard_image(&self) -> Option<Vec<u8>> {
    None
  }
  fn write_clipboard_image(&self, _png: &[u8]) -> bool {
    false
  }
  /// MIME types; `None` when the backend can't tell.
  fn read_clipboard_formats(&self) -> Option<Vec<String>> {
    None
  }
  /// Start / stop delivering [`DesktopEvent::ClipboardChange`] (macOS polls
  /// the pasteboard only while on).
  fn set_clipboard_watch(&self, _on: bool) {}

  // --- Global shortcuts, launch at login, DevTools (laufey API 40) ---
  //
  // The defaults are a runtime without any of it.

  fn system_capabilities(&self) -> SystemCapabilitiesInfo {
    SystemCapabilitiesInfo::default()
  }

  // --- Platform features (laufey API 45) ---

  /// What this session provides (the backend's `platform_features` JSON
  /// object: the tray host, the Secret Service, the notification server,
  /// the session type, the portal versions, the cookie store). `None` when
  /// the backend can't say. Blocking: the first call on Linux may wait a
  /// few seconds for xdg-desktop-portal to start, so ops call it off the
  /// JavaScript thread.
  fn platform_features(&self) -> Option<String> {
    None
  }

  /// Whether the backend has a secure store (laufey API 47: the Secret
  /// Service on Linux, the Keychain on macOS; CEF and WebView).
  fn secret_store_supported(&self) -> bool {
    false
  }

  /// A secure-store call (laufey API 47). Blocking (for at most about
  /// `timeout_ms`, which the backend bounds an unlock prompt with): ops call
  /// it on the blocking pool.
  fn secret_request(&self, _request: &SecretRequest) -> SecretOutcome {
    SecretOutcome::Unsupported
  }

  /// What holds this app's process (DENEXT.md item 504): `"kernel"` (the
  /// kernel sandbox holds it, its native code and its children to the baked
  /// grant), `"headless-only"` (its web engine can't run inside the sandbox
  /// here, so the app's own process isn't confined) or `"none"`, with the
  /// reason. `None` when the app's startup made no decision (not a packaged
  /// desktop app).
  fn kernel_sandbox(&self) -> Option<(&'static str, String)> {
    None
  }

  /// Opens `url` (an `http:`, `https:` or `mailto:` URL the op has
  /// checked) with the system's opener: in the user's browser or mail
  /// program. In an app the kernel sandbox holds this goes through the
  /// helper started before the sandbox applied; a program the app starts
  /// itself would inherit the sandbox, which refuses to open anything
  /// outside it. `false` when nothing was started.
  fn open_external(&self, _url: &str) -> bool {
    false
  }

  /// How the user set up title bars (the backend's `title_bar_preferences`
  /// JSON object, laufey API 47): the buttons on each side, the double-click
  /// action, the colour scheme, the accent colour, the title bar font.
  /// `None` when the backend can't say. Blocking: on Linux the first call
  /// may wait for xdg-desktop-portal to start, so ops call it off the
  /// JavaScript thread.
  fn title_bar_preferences(&self) -> Option<String> {
    None
  }

  /// Why a tray icon can't be shown here (the tray part of the probe only;
  /// never waits for the portal), `None` when one can or the backend can't
  /// say.
  fn tray_unavailable_reason(&self) -> Option<String> {
    None
  }
  /// Bind a system-wide shortcut. Presses arrive as
  /// [`DesktopEvent::Shortcut`]. The request is made when this is called.
  fn register_shortcut(
    &self,
    _accelerator: &str,
  ) -> DesktopFuture<ShortcutRegisterInfo> {
    Box::pin(async { ShortcutRegisterInfo::err("not_supported") })
  }
  /// Release a shortcut (any spelling). False if it wasn't registered.
  fn unregister_shortcut(&self, _accelerator: &str) -> bool {
    false
  }
  fn unregister_all_shortcuts(&self) {}
  /// The canonical accelerators registered, in registration order.
  fn list_shortcuts(&self) -> Vec<String> {
    Vec::new()
  }
  /// The canonical form of an accelerator, or `None` if it doesn't parse.
  fn canonical_accelerator(&self, _accelerator: &str) -> Option<String> {
    None
  }
  /// One of [`LOGIN_ITEM_STATES`]. Blocking (runs on the blocking pool).
  fn launch_at_login(&self) -> &'static str {
    "not-supported"
  }
  /// Turn launch at login on or off: the state afterwards, or the OS's
  /// error message. Blocking (runs on the blocking pool).
  fn set_launch_at_login(
    &self,
    _enabled: bool,
  ) -> Result<&'static str, String> {
    Ok("not-supported")
  }
  fn close_devtools(&self, _window_id: u32) {}
  fn is_devtools_open(&self, _window_id: u32) -> bool {
    false
  }
  /// Whether DevTools can open: for a window, its engine's setting read
  /// back; for 0, the launch setting (`LAUFEY_INSPECTABLE`).
  fn devtools_enabled(&self, _window_id: u32) -> bool {
    false
  }
  fn set_application_menu(&self, window_id: u32, menu: Vec<MenuItem>);
  fn show_context_menu(
    &self,
    window_id: u32,
    x: i32,
    y: i32,
    menu: Vec<MenuItem>,
  );

  /// A WebGPU surface now holds this window's native handles: from here on
  /// no path may destroy the OS window (see [`native_close_action`]).
  fn note_surface_attached(&self, _window_id: u32) {}

  /// Best-effort fetch of the OS-level window/display handles for the
  /// given window. Returning `Err` instead of panicking matters because
  /// this trait method is reachable from a v8 op handler but its
  /// implementation is invoked across the laufey C ABI; an unwind through
  /// that boundary would be UB.
  fn get_raw_window_handle(
    &self,
    window_id: u32,
  ) -> Result<
    (
      raw_window_handle::RawWindowHandle,
      raw_window_handle::RawDisplayHandle,
    ),
    deno_error::JsErrorBox,
  >;

  /// Run `f` on the backend's UI thread and block until it returns.
  ///
  /// For ops that touch native state only the UI thread may use, from the
  /// runtime thread: on macOS, AppKit's `NSView` (wgpu creating a Metal
  /// surface). `f` runs inline where no hop is needed, which is the default.
  /// If the hop fails (the event loop has ended), `f` is dropped unrun.
  fn run_on_ui_thread(&self, f: Box<dyn FnOnce() + Send>) {
    f()
  }

  fn open_devtools(&self, window_id: u32, renderer: bool, deno: bool);

  fn execute_js(
    &self,
    window_id: u32,
    script: &str,
    callback: Box<
      dyn FnOnce(Result<DesktopValue, DesktopValue>) + Send + 'static,
    >,
  );

  /// Show a modal alert. `Err(DialogUnsupported)` when the backend has no
  /// way to show it here (laufey API 45: Winit on Linux without kdialog,
  /// zenity or a GTK display): nothing was shown.
  fn alert(&self, title: &str, message: &str) -> Result<(), DialogUnsupported>;
  /// The JavaScript thread entered / left a synchronous `alert()` /
  /// `confirm()` / `prompt()`: a pending close request's
  /// [`CLOSE_REPLY_TIMEOUT`] does not count that time.
  fn sync_dialog_began(&self) {}
  fn sync_dialog_ended(&self) {}
  /// Show a modal confirm dialog. Blocks the calling thread until the
  /// user dismisses it; the platform's modal run loop pumps OS events
  /// while the dialog is up so other windows continue to render and
  /// respond.
  /// `Err(DialogUnsupported)` as for `alert`; `Ok(false)` is a cancel.
  fn confirm(
    &self,
    title: &str,
    message: &str,
  ) -> Result<bool, DialogUnsupported>;
  /// Show a modal prompt dialog. Returns the entered text on confirm,
  /// `Ok(None)` on cancel, `Err(DialogUnsupported)` as for `alert`.
  /// Blocking semantics as `confirm`.
  fn prompt(
    &self,
    title: &str,
    message: &str,
    default_value: &str,
  ) -> Result<Option<String>, DialogUnsupported>;

  /// Read the system clipboard's plain-text content. Returns `None` if the
  /// clipboard is empty, holds no text, or the backend has no clipboard
  /// support.
  fn read_clipboard_text(&self) -> Option<String>;
  /// Replace the system clipboard's content with `text`. An empty string
  /// clears the clipboard.
  fn write_clipboard_text(&self, text: &str);

  /// Set a short text badge on the app's dock / taskbar icon. An empty
  /// string clears the badge.
  fn set_dock_badge(&self, text: &str);
  /// Show a progress bar on the app's dock / taskbar icon (laufey API 61):
  /// `value` is 0..=1 (already clamped), ignored for
  /// [`DockProgressMode::Indeterminate`]; `None` removes the bar. App-scoped
  /// like the badge: it needs no window.
  fn set_dock_progress(&self, value: Option<f64>, mode: DockProgressMode);
  /// Bounce the dock icon (macOS) or the closest native analog. `critical`
  /// maps to a continuous bounce; otherwise a single bounce.
  fn bounce_dock(&self, critical: bool);
  /// Set a custom right-click menu on the app's dock icon (macOS only).
  /// `None` clears any menu previously set.
  fn set_dock_menu(&self, menu: Option<Vec<MenuItem>>);
  /// Show or hide the app's dock icon (macOS activation policy).
  fn set_dock_visible(&self, visible: bool);

  /// Returns `0` if the backend doesn't support tray icons.
  fn create_tray(&self) -> u32;
  /// Destroy a tray icon previously created with `create_tray`.
  fn destroy_tray(&self, tray_id: u32);
  /// Set the tray icon image from PNG-encoded bytes.
  fn set_tray_icon(&self, tray_id: u32, png_bytes: &[u8]);
  /// Set the tray icon used in OS dark mode. `None` clears it.
  fn set_tray_icon_dark(&self, tray_id: u32, png_bytes: Option<&[u8]>);
  /// Set the tooltip shown on hover. `None` clears it.
  fn set_tray_tooltip(&self, tray_id: u32, text: Option<&str>);
  /// Set the right-click context menu on the tray icon. `None` clears
  /// any menu previously set.
  fn set_tray_menu(&self, tray_id: u32, menu: Option<Vec<MenuItem>>);
  /// The tray icon's screen rectangle `(x, y, width, height)` in the same
  /// top-left-origin coordinate space as window positions, or `None` if the
  /// icon has no on-screen position yet or the backend can't report it. Used
  /// to anchor a popover window under the icon.
  fn get_tray_bounds(&self, tray_id: u32) -> Option<(i32, i32, i32, i32)>;

  /// Show an OS notification. Returns the notification id (`0` if the
  /// backend doesn't support system notifications). Events for this
  /// notification (`Show`, `Click`, `Action`, `Close`, `Error`) are
  /// delivered via the desktop event channel keyed by the returned id.
  fn show_notification(&self, request: &NotificationRequest) -> u32;
  /// Schedule a notification for `request.schedule_at_ms` (laufey API 41).
  /// Its clicks arrive as [`DesktopEvent::NotificationResponse`]. False when
  /// the backend refused it.
  fn schedule_notification(&self, _request: &NotificationRequest) -> bool {
    false
  }
  /// The pending scheduled notifications, soonest first (laufey API 41).
  fn list_scheduled_notifications(
    &self,
  ) -> DesktopFuture<Vec<ScheduledNotificationInfo>> {
    Box::pin(async { Vec::new() })
  }
  /// Cancel the scheduled notification `tag` and remove delivered ones with
  /// that tag (laufey API 41).
  fn cancel_notification(&self, _tag: &str) {}
  /// The app's notifications the OS notification center still shows,
  /// oldest first; `at` is the delivery time, or 0 (laufey API 49).
  fn list_delivered_notifications(
    &self,
  ) -> DesktopFuture<Vec<ScheduledNotificationInfo>> {
    Box::pin(async { Vec::new() })
  }
  /// Remove delivered notifications with `tags`, or all the app's when
  /// `tags` is `None` (laufey API 49).
  fn remove_delivered_notifications(&self, _tags: Option<&[String]>) {}
  fn notification_capabilities(&self) -> NotificationCapabilitiesInfo {
    NotificationCapabilitiesInfo::default()
  }
  fn menu_capabilities(&self) -> MenuCapabilitiesInfo {
    MenuCapabilitiesInfo::default()
  }
  /// Ask for quiet ("provisional") notification authorization, which macOS
  /// grants without a prompt (laufey API 41); elsewhere the same as
  /// [`DesktopApi::request_notification_permission`].
  fn request_provisional_notification_permission(
    &self,
    cb: Box<dyn FnOnce(PermissionState) + Send + 'static>,
  ) {
    self.request_notification_permission(cb);
  }
  /// Dismiss a notification previously shown via `show_notification`.
  /// No-op if the id is unknown or already dismissed.
  fn close_notification(&self, notification_id: u32);

  /// Request OS authorization to show notifications. If the user has not
  /// yet decided, this triggers a system prompt; otherwise the cached
  /// decision is returned without a re-prompt. The callback fires on the
  /// UI thread with one of [`PermissionState::Granted`],
  /// [`PermissionState::Denied`], [`PermissionState::Prompt`] (rare —
  /// happens if the user dismissed the prompt without deciding) or
  /// [`PermissionState::Unsupported`] (backend / platform has no
  /// permission model — e.g. an unbundled macOS process, Linux libnotify).
  fn request_notification_permission(
    &self,
    cb: Box<dyn FnOnce(PermissionState) + Send + 'static>,
  );
  /// Query the current authorization state without prompting. Same status
  /// codes as [`request_notification_permission`].
  fn query_notification_permission(
    &self,
    cb: Box<dyn FnOnce(PermissionState) + Send + 'static>,
  );
}

/// Authorization state for a capability that the OS (or a runtime
/// component) gates. Mirrors the Web Permissions API state set with an
/// extra `Unsupported` variant for environments where the capability has
/// no permission model at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
  Granted,
  Denied,
  Prompt,
  Unsupported,
}

/// Stores the window ID of the initial window created during runtime init,
/// with the creation-time attributes it was created with.
/// The first `BrowserWindow` constructor whose options agree with those
/// attributes takes this ID to wrap the existing window (see
/// [`adopts_initial_window`]); other constructors create new windows.
pub struct InitialWindowId(
  pub std::sync::Mutex<Option<u32>>,
  pub InitialWindowAttributes,
);

/// The attributes of a window that are fixed when it is created (the backend
/// cannot change them afterwards): what `desktop.initialWindow` configured
/// for the bootstrap window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialWindowAttributes {
  pub frameless: bool,
  pub no_activate: bool,
  pub transparent_titlebar: bool,
  pub transparent: bool,
  /// A layer-shell overlay surface (`initialWindow.overlay`).
  pub overlay: bool,
  /// Its page keeps its timers' rate while the window is not on screen
  /// (`backgroundThrottling: false`). The bootstrap window is throttled
  /// unless `initialWindow.backgroundThrottling` is false.
  pub unthrottled: bool,
  /// Hidden on macOS by ordering it out (`macosHiddenMode: "orderOut"`)
  /// rather than kept ordered in, invisible (`"invisible"`, the default).
  pub macos_hidden_order_out: bool,
}

/// Whether a `new BrowserWindow(options)` may adopt the bootstrap window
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

/// `macosHiddenMode`: `true` for `"orderOut"` (a hidden window is ordered
/// out, so the OS throttles its page), `false` for `"invisible"` (the
/// default: an unthrottled window is hidden by staying ordered in, invisible,
/// so its page keeps its timers' rate; laufey 0.8.1). macOS only.
pub fn macos_hidden_order_out(mode: &str) -> Result<bool, JsErrorBox> {
  match mode {
    "invisible" => Ok(false),
    "orderOut" => Ok(true),
    other => Err(JsErrorBox::type_error(format!(
      "macosHiddenMode must be \"invisible\" or \"orderOut\", not {other:?}"
    ))),
  }
}

/// The native API for a `Deno.desktop` constructor. Workers have no desktop
/// backend (the classes are also kept out of worker scope); constructing one
/// there threw a Rust panic that took the whole app down.
fn constructor_api(
  state: &OpState,
  class: &str,
) -> Result<Arc<dyn DesktopApi>, deno_error::JsErrorBox> {
  state
    .try_borrow::<Arc<dyn DesktopApi>>()
    .cloned()
    .ok_or_else(|| {
      deno_error::JsErrorBox::new(
        "NotSupported",
        format!("{class} is only available in the main scope of a desktop app"),
      )
    })
}

/// The compiled app's name (from deno.json `desktop.app.name`, falling back to
/// the output file name). Used as the default window title so a window the app
/// doesn't explicitly title shows the app name instead of the backend's
/// internal default (`laufey_webview`).
pub struct DesktopAppName(pub String);

/// The desktop capabilities the app's packaging baked into the compiled
/// binary (`"capabilities"` in the embedded `.deno-desktop/app.json`). Each
/// one lets the app use that API without the broad permission it otherwise
/// needs; see [`check_baked_or_sys`]. Put into the main worker's op state
/// only (the APIs it gates are kept out of workers); absent means nothing
/// was baked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DesktopBakedCapabilities {
  /// `"secureStore"`: `Deno.desktop.secureStore` without `--allow-sys`.
  pub secure_store: bool,
  /// `"systemStats"`: `Deno.desktop.systemStats` sampling without
  /// `--allow-sys`.
  pub system_stats: bool,
}

impl DesktopBakedCapabilities {
  /// Map the baked names to the capabilities this runtime knows; the names
  /// it doesn't know are returned so the caller can log them.
  pub fn from_names<'a>(
    names: impl IntoIterator<Item = &'a str>,
  ) -> (Self, Vec<&'a str>) {
    let mut caps = Self::default();
    let mut unknown = Vec::new();
    for name in names {
      match name {
        "secureStore" => caps.secure_store = true,
        "systemStats" => caps.system_stats = true,
        other => unknown.push(other),
      }
    }
    (caps, unknown)
  }
}

struct BrowserWindow {
  api: Arc<dyn DesktopApi>,
  window_id: u32,
  #[cfg(all(feature = "ext-webgpu", feature = "ext-canvas"))]
  surface: SameObject<deno_canvas::byow::UnsafeWindowSurface>,
  /// Set when JS has taken a `getNativeWindow()` surface. Once a webgpu
  /// surface holds the underlying raw window handles, destroying the OS
  /// window underneath it would dangle those handles in wgpu-internal state
  /// (use-after-free at present). We refuse to destroy the window in that
  /// case and only hide it; the surface keeps the window alive until JS
  /// releases the BrowserWindow (cppgc) and with it the surface.
  #[cfg_attr(
    not(all(feature = "ext-webgpu", feature = "ext-canvas")),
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
#[cfg(all(feature = "ext-webgpu", feature = "ext-canvas"))]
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
      #[cfg(all(feature = "ext-webgpu", feature = "ext-canvas"))]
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
    #[cfg(not(all(feature = "ext-webgpu", feature = "ext-canvas")))]
    {
      let _ = (state, scope);
      return Err(deno_error::JsErrorBox::generic(
        "BrowserWindow.getNativeWindow is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
      ));
    }
    #[cfg(all(feature = "ext-webgpu", feature = "ext-canvas"))]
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

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MenuItem {
  Item {
    label: String,
    id: Option<String>,
    accelerator: Option<String>,
    enabled: bool,
    /// Checkmark next to the item. All platforms.
    #[serde(default)]
    checked: bool,
    /// PNG-encoded image bytes shown next to the label. macOS and
    /// Windows only.
    #[serde(with = "serde_bytes", default)]
    icon: Option<Vec<u8>>,
    /// Tooltip shown on hover. macOS only.
    tooltip: Option<String>,
    /// Drawn as a destructive action (red text) where the backend can
    /// (laufey API 49; see `menuCapabilities().destructive`).
    #[serde(default)]
    destructive: bool,
  },
  Submenu {
    label: String,
    items: Vec<MenuItem>,
  },
  Separator,
  Role {
    role: String,
  },
}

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
  use super::desktop_update::manifest::MAX_SEQUENCE;
  use super::desktop_update::manifest::parse_rfc3339;
  use super::desktop_update::manifest::parse_version;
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

/// `BrowserWindow.createWebView()`'s work: validate, then ask the backend.
/// `allowPopups: "window"` (laufey 0.14) where the engine opens no popup
/// windows (`webViewCapabilities().popupWindows`): refused as
/// `unsupported`, which says more than laufey's own `invalid`. The
/// capabilities are asked only for that value.
fn popup_windows_refused(
  options: &WebViewOptionsInfo,
  capabilities: impl FnOnce() -> WebViewCapabilitiesInfo,
) -> bool {
  options.allow_popups.as_deref() == Some("window")
    && !capabilities().popup_windows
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
      super::desktop_cdp::register_webview_partition(id, &partition);
      WebViewOutcome {
        id: Some(id),
        ..WebViewOutcome::ok()
      }
    }
    Err(code) => WebViewOutcome::code(code),
  }
}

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
  super::desktop_cdp::unregister_webview(webview_id);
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
  match super::desktop_cdp::enable_cdp(webview_id, api).await {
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
  super::desktop_cdp::disable_cdp(webview_id)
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
pub use crate::crash_report::send_error_report;
pub use crate::crash_report::set_error_report_client;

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
  if !crate::crash_report::has_error_report_client()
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

fn desktop_api(
  state: &std::rc::Rc<std::cell::RefCell<OpState>>,
) -> Option<Arc<dyn DesktopApi>> {
  state.borrow().try_borrow::<Arc<dyn DesktopApi>>().cloned()
}

/// The permission the desktop integrations that reach past the app's own
/// windows need: unscoped `--allow-sys` (or `-A`). They are reading the
/// clipboard (and watching it change), global shortcuts (key combinations
/// taken from every other app), launch at login, taking over a URL scheme
/// another app owns (`registerScheme({ force: true })`), and posting OS
/// notifications. A permission-less dependency of the app reached all of
/// them. Deno has no permission kind of their own, and the stock `deno
/// desktop` CLI that packages an app refuses `--allow-sys` names it doesn't
/// know, so they share the whole `sys` grant; a partial
/// `--allow-sys=<names>` is not enough. Checked before anything else, so
/// the refusal (`NotCapable`) is the same in and outside a desktop app.
/// The gate of an API a baked desktop capability unlocks: allowed when the
/// app's packaging baked `capability` (see [`DesktopBakedCapabilities`]),
/// else when unscoped `--allow-sys` is granted (what packaging that bakes no
/// capabilities grants instead). Neither is a `NotCapable` error, the class
/// [`check_desktop_integration`] refuses with, naming both fixes.
fn check_baked_or_sys(
  state: &OpState,
  capability: &str,
  baked: fn(&DesktopBakedCapabilities) -> bool,
  api: &str,
) -> Result<(), deno_error::JsErrorBox> {
  if state
    .try_borrow::<DesktopBakedCapabilities>()
    .is_some_and(baked)
  {
    return Ok(());
  }
  check_desktop_integration(state).map_err(|err| {
    use deno_error::JsErrorClass;
    // The permission's own message names --allow-sys; the other fix goes
    // on its first line, which is what a caller usually shows.
    let message = err.get_message();
    let (first, rest) = message.split_once('\n').unwrap_or((&*message, ""));
    let rest = if rest.is_empty() {
      String::new()
    } else {
      format!("\n{rest}")
    };
    deno_error::JsErrorBox::new(
      err.get_class(),
      format!(
        "{api}: {first}, or enable desktop.capabilities.{capability} so the \
         app's packaging bakes the \"{capability}\" capability{rest}"
      ),
    )
  })
}

fn check_desktop_integration(
  state: &OpState,
) -> Result<(), deno_error::JsErrorBox> {
  state
    .borrow::<deno_permissions::PermissionsContainer>()
    .check_sys_all()
    .map_err(deno_error::JsErrorBox::from_err)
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

/// A `Deno.desktop.secureStore` call (laufey API 47).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretRequest {
  /// "get", "set" or "delete".
  pub op: String,
  pub service: String,
  pub account: String,
  /// "set": the secret (text).
  #[serde(default)]
  pub value: Option<String>,
  /// "set": what a keyring manager shows (the service when absent).
  #[serde(default)]
  pub label: Option<String>,
  /// The bound on an unlock prompt nobody answers (the backend's default,
  /// 20 s, when absent).
  #[serde(default)]
  pub timeout_ms: Option<u32>,
}

/// What a secure-store call came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretOutcome {
  /// get: the value, or `None` (not found); set / delete: `None`.
  Ok(Option<String>),
  /// The store can't answer (no provider, a locked keyring no one unlocked,
  /// no session bus; on macOS a locked keychain, access refused, another
  /// program's item in the way): why, and what to do.
  Unavailable(String),
  /// Bad arguments.
  Invalid(String),
  /// No secure store in this backend.
  Unsupported,
}

/// The wire shape of a [`SecretOutcome`].
#[derive(Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SecretResultInfo {
  /// "ok", "unavailable", "invalid" or "unsupported".
  pub status: &'static str,
  pub value: Option<String>,
  pub reason: Option<String>,
}

impl From<SecretOutcome> for SecretResultInfo {
  fn from(o: SecretOutcome) -> Self {
    let (status, value, reason) = match o {
      SecretOutcome::Ok(v) => ("ok", v, None),
      SecretOutcome::Unavailable(r) => ("unavailable", None, Some(r)),
      SecretOutcome::Invalid(r) => ("invalid", None, Some(r)),
      SecretOutcome::Unsupported => ("unsupported", None, None),
    };
    SecretResultInfo {
      status,
      value,
      reason,
    }
  }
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

/// The `Deno.desktop.systemStats` sampling gate: the baked `systemStats`
/// capability, else unscoped `--allow-sys`. No other permission: the
/// sampling is native code inside the runtime (no file reads under
/// `--allow-read`, no subprocess, no FFI).
fn check_system_stats(state: &OpState) -> Result<(), deno_error::JsErrorBox> {
  check_baked_or_sys(
    state,
    "systemStats",
    |c| c.system_stats,
    "Deno.desktop.systemStats",
  )
}

/// A `Deno.desktop.systemStats` sampler: its previous CPU snapshot (and, on
/// Windows, its PDH query). Shared with the blocking task that samples.
struct SystemStatsSamplerResource(
  Arc<std::sync::Mutex<super::system_stats::Sampler>>,
);

impl deno_core::Resource for SystemStatsSamplerResource {
  fn name(&self) -> Cow<'_, str> {
    "desktopSystemStatsSampler".into()
  }
}

/// `Deno.desktop.systemStats.supported`: whether this runtime samples on
/// this OS.
#[op2(fast)]
fn op_desktop_system_stats_supported() -> bool {
  super::system_stats::SUPPORTED
}

/// `Deno.desktop.systemStats.createSampler()`. Opens nothing of the OS's
/// (the first sample does); needs no permission.
#[op2(fast)]
#[smi]
fn op_desktop_system_stats_open(state: &mut OpState) -> deno_core::ResourceId {
  state
    .resource_table
    .add(SystemStatsSamplerResource(Default::default()))
}

/// `SystemStatsSampler.close()`.
#[op2(fast)]
fn op_desktop_system_stats_close(
  state: &mut OpState,
  #[smi] rid: deno_core::ResourceId,
) -> Result<(), JsErrorBox> {
  state
    .resource_table
    .take::<SystemStatsSamplerResource>(rid)
    .map(drop)
    .map_err(JsErrorBox::from_err)
}

/// What [`DesktopApi::any_window_visible`] answers for the app's open windows'
/// visibilities: `false` only when there is at least one window and every one
/// is hidden. An app with no window at all (a tray-only app, or one between
/// closing its last window and opening the next) counts as visible, so its
/// `systemStats` subscriptions keep sampling.
pub fn windows_visibility(visible: impl IntoIterator<Item = bool>) -> bool {
  let mut any_window = false;
  for v in visible {
    if v {
      return true;
    }
    any_window = true;
  }
  !any_window
}

/// The sampling gate on its own, so `onStats` refuses when subscribing
/// rather than on every tick.
#[op2(fast)]
fn op_desktop_system_stats_check(state: &OpState) -> Result<(), JsErrorBox> {
  check_system_stats(state)
}

/// `SystemStatsSampler.stats()` and each `onStats` tick: one sample, on the
/// blocking pool (the first sample of a sampler sleeps between its two
/// snapshots). With `only_if_visible` (a tick), `null` without sampling
/// while every app window is hidden.
#[op2]
#[serde]
async fn op_desktop_system_stats(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] rid: deno_core::ResourceId,
  per_core: bool,
  only_if_visible: bool,
) -> Result<Option<super::system_stats::SystemStats>, JsErrorBox> {
  let (sampler, api) = {
    let s = state.borrow();
    check_system_stats(&s)?;
    let sampler = s
      .resource_table
      .get::<SystemStatsSamplerResource>(rid)
      .map_err(JsErrorBox::from_err)?;
    (
      sampler.0.clone(),
      s.try_borrow::<Arc<dyn DesktopApi>>().cloned(),
    )
  };
  if only_if_visible
    && api.is_some_and(|api| api.any_window_visible() == Some(false))
  {
    return Ok(None);
  }
  let stats = deno_core::unsync::spawn_blocking(move || {
    sampler
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .sample(per_core)
  })
  .await
  .map_err(|_| JsErrorBox::generic("sampling the system stats failed"))?;
  Ok(Some(stats))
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

/// How `Dock.setProgress` draws its bar (laufey's `DockProgressMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockProgressMode {
  Normal,
  Indeterminate,
  /// Red (macOS, Windows).
  Error,
  /// Yellow (macOS, Windows).
  Paused,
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
    op_desktop_system_stats_supported,
    op_desktop_system_stats_open,
    op_desktop_system_stats_close,
    op_desktop_system_stats_check,
    op_desktop_system_stats,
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
    op_desktop_menu_snapshot,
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
  fn windows_visibility_pauses_only_when_every_open_window_is_hidden() {
    use super::windows_visibility;
    // A tray-only app (no window) keeps sampling.
    assert!(windows_visibility([]));
    assert!(windows_visibility([true]));
    assert!(windows_visibility([false, true]));
    assert!(!windows_visibility([false]));
    assert!(!windows_visibility([false, false]));
  }

  #[test]
  fn system_stats_gate_takes_the_baked_capability_or_allow_sys() {
    use deno_error::JsErrorClass;

    use super::DesktopBakedCapabilities;
    use super::check_system_stats;
    let system_stats = DesktopBakedCapabilities {
      system_stats: true,
      ..Default::default()
    };
    let other = DesktopBakedCapabilities {
      secure_store: true,
      ..Default::default()
    };
    assert!(
      check_system_stats(&baked_capability_state(false, Some(system_stats)))
        .is_ok()
    );
    assert!(check_system_stats(&baked_capability_state(true, None)).is_ok());
    for state in [
      baked_capability_state(false, None),
      baked_capability_state(false, Some(other)),
    ] {
      let err = check_system_stats(&state).unwrap_err();
      assert_eq!(err.get_class(), "NotCapable");
      let message = err.get_message();
      assert!(
        message.contains("desktop.capabilities.systemStats"),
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
    #[cfg(all(feature = "ext-webgpu", feature = "ext-canvas"))]
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use deno_core::OpState;

    // No auth session in the runtime (not a desktop app): nothing to cancel.
    let state = Rc::new(RefCell::new(OpState::new(None)));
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
    const MAIN_JS: &str = include_str!("../js/99_main.js");
    const SPEC: &str =
      include_str!("../../tests/specs/run/desktop_ops_inert/main.js");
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
        "mediaPlaybackSuspension": false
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
      ..Default::default()
    };
    let v = serde_json::to_value(caps).unwrap();
    assert_eq!(v["contentBlocking"], true);
    assert_eq!(v["contentBlockedCount"], true);
    assert_eq!(v["autoplayPolicy"], true);
    assert_eq!(v["backgroundColor"], true);
    assert_eq!(v["mediaPlaybackSuspension"], true);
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
}
