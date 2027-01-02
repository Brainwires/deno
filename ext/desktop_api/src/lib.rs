// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use deno_core::OpState;
use deno_core::ToV8;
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
  /// The application became active or inactive (laufey API 74): `Deno.desktop`
  /// `"activate"` / `"deactivate"` and `onActivate` / `onDeactivate`.
  #[serde(rename_all = "camelCase")]
  AppActivation { active: bool },
  /// OS accessibility settings changed (laufey API 74): `Deno.desktop`
  /// `"accessibilitychange"` and `onAccessibilityChange`.
  #[serde(rename_all = "camelCase")]
  AccessibilityChanged { settings: AccessibilitySettingsInfo },
}

/// How many events may wait in the desktop event queue before the ones that
/// can be dropped are: pointer motion and wheel events (and bound-function
/// calls, which are refused with "event channel saturated"). A misbehaving
/// renderer could otherwise flood motion fast enough to OOM the runtime.
pub const DESKTOP_EVENT_CHANNEL_CAPACITY: usize = 1024;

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
pub enum EventDelivery {
  /// Dropped (pointer motion, wheel).
  Lossy,
  /// Refused, so the sender can answer (a bound-function call).
  Refusable,
  /// Always queued.
  Always,
}

impl DesktopEvent {
  pub fn delivery(&self) -> EventDelivery {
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
  pub fn coalesce(&mut self, next: DesktopEvent) -> Option<DesktopEvent> {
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
pub const MAX_PENDING_LAUNCH_EVENTS: usize = 64;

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
pub const SCHEME_HANDLER_TIMEOUT: std::time::Duration =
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
  pub fn from_spec(spec: &str) -> Result<Self, deno_error::JsErrorBox> {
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
  /// `BrowserWindow.showInactive()` shows a window without activating the app
  /// or stealing keyboard focus (laufey API 74).
  pub show_inactive: bool,
}

/// OS-level accessibility preferences (`Deno.desktop.getAccessibilitySettings()`,
/// laufey API 74).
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
#[serde(rename_all = "camelCase", default)]
pub struct AccessibilitySettingsInfo {
  pub reduce_motion: bool,
  pub high_contrast: bool,
  pub inverted_colors: bool,
  pub reduce_transparency: bool,
  pub screen_reader: bool,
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
pub fn native_tree_commit_error(error: NativeTreeCommitError) -> JsErrorBox {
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
  /// Programmatic URL download (`BrowserWindow.downloadURL()` /
  /// `WebView.downloadURL()`, laufey API 74).
  #[serde(rename = "downloadURL")]
  pub download_url: bool,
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

pub const CONTENT_RULES_IDENTIFIER_MESSAGE: &str = "a content rule list identifier must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric";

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
pub fn content_rules_outcome(
  result: Result<(), &'static str>,
) -> WebViewOutcome {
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

  pub fn take_outcome(
    &mut self,
    rid: u32,
  ) -> Option<DesktopFuture<FileDialogOutcome>> {
    self.entries.get_mut(&rid).and_then(|e| e.1.take())
  }

  pub fn dialog_id(&self, rid: u32) -> Option<u32> {
    self.entries.get(&rid).map(|e| e.0)
  }

  pub fn remove(&mut self, rid: u32) {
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

  pub fn begin_at(&self, window_id: u32, now: std::time::Instant) -> u64 {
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

  pub fn check_timeout_at(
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

  pub fn dialog_began_at(&self, now: std::time::Instant) {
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

  pub fn dialog_ended_at(&self, now: std::time::Instant) {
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
pub fn reject_nul(
  what: &str,
  value: &str,
) -> Result<(), deno_error::JsErrorBox> {
  if value.contains('\0') {
    Err(deno_error::JsErrorBox::type_error(format!(
      "{what} must not contain a NUL character"
    )))
  } else {
    Ok(())
  }
}

pub fn reject_nul_opt(
  what: &str,
  value: Option<&str>,
) -> Result<(), deno_error::JsErrorBox> {
  value.map_or(Ok(()), |v| reject_nul(what, v))
}

/// [`reject_nul`] over a menu: labels, ids, accelerators, tooltips, roles.
pub fn reject_nul_in_menu(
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
pub fn reject_nul_in_value(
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

pub fn reject_nul_in_notification(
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

pub fn reject_nul_in_file_dialog(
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
pub fn replace_nul(text: String) -> String {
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
pub struct SyncDialog<'a>(&'a dyn DesktopApi);

impl<'a> SyncDialog<'a> {
  pub fn begin(api: &'a dyn DesktopApi) -> Self {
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
pub fn dialog_unsupported_error(what: &str) -> JsErrorBox {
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
  /// Show `window_id` without activating the app or stealing keyboard focus
  /// (laufey API 74).
  fn show_inactive(&self, _window_id: u32) {}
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
  /// Whether this application is currently the active / foreground application
  /// (laufey API 74; works even with zero windows open).
  fn is_app_active(&self) -> bool {
    false
  }
  /// Initiate a programmatic download of `url` through top-level window
  /// `window_id`'s download pipeline (laufey API 74).
  fn window_download_url(
    &self,
    _window_id: u32,
    _url: &str,
    _options_json: Option<&str>,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Initiate a programmatic download of `url` through child web view
  /// `webview_id`'s download pipeline (laufey API 74).
  fn webview_download_url(
    &self,
    _webview_id: u32,
    _url: &str,
    _options_json: Option<&str>,
  ) -> Result<(), &'static str> {
    Err(WEBVIEW_UNSUPPORTED)
  }
  /// Read the OS-level accessibility settings (laufey API 74).
  fn get_accessibility_settings(&self) -> AccessibilitySettingsInfo {
    AccessibilitySettingsInfo::default()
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
pub fn constructor_api(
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

/// `BrowserWindow.createWebView()`'s work: validate, then ask the backend.
/// `allowPopups: "window"` (laufey 0.14) where the engine opens no popup
/// windows (`webViewCapabilities().popupWindows`): refused as
/// `unsupported`, which says more than laufey's own `invalid`. The
/// capabilities are asked only for that value.
pub fn popup_windows_refused(
  options: &WebViewOptionsInfo,
  capabilities: impl FnOnce() -> WebViewCapabilitiesInfo,
) -> bool {
  options.allow_popups.as_deref() == Some("window")
    && !capabilities().popup_windows
}

pub fn desktop_api(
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
pub fn check_baked_or_sys(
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

pub fn check_desktop_integration(
  state: &OpState,
) -> Result<(), deno_error::JsErrorBox> {
  state
    .borrow::<deno_permissions::PermissionsContainer>()
    .check_sys_all()
    .map_err(deno_error::JsErrorBox::from_err)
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

fn webview_partitions() -> &'static Mutex<HashMap<u32, String>> {
  static PARTITIONS: OnceLock<Mutex<HashMap<u32, String>>> = OnceLock::new();
  PARTITIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Records the partition of a newly created web view so `enable_cdp` can
/// enforce the private-partition restriction unconditionally.
pub fn register_webview_partition(webview_id: u32, partition: &str) {
  if let Ok(mut map) = webview_partitions().lock() {
    map.insert(webview_id, partition.to_string());
  }
}

/// Looks up the recorded partition of a web view.
pub fn get_webview_partition(webview_id: u32) -> Option<String> {
  webview_partitions().lock().ok()?.get(&webview_id).cloned()
}

/// Removes the recorded partition of a closed web view.
pub fn unregister_webview_partition(webview_id: u32) {
  if let Ok(mut map) = webview_partitions().lock() {
    map.remove(&webview_id);
  }
}
