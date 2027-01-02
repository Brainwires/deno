// Copyright 2018-2026 the Deno authors. MIT license.

//! Desktop window management for `deno compile --desktop`.
//!
//! The ops are defined in `deno_runtime::ops::desktop` and included in the
//! V8 snapshot. This module re-exports the key types and provides the JS
//! initialization code.

use std::sync::Arc;

use deno_core::OpState;
// Re-export from runtime so denort_desktop can use them.
pub use deno_runtime::ops::desktop::AutoUpdateState;
pub use deno_runtime::ops::desktop::DesktopApi;
pub use deno_runtime::ops::desktop::MenuItem;
pub use deno_runtime::ops::desktop::pending_update_digest;
pub use deno_runtime::ops::desktop::pending_update_matches_record;
pub use deno_runtime::ops::desktop::pending_update_record_path;
pub use deno_runtime::ops::desktop::write_pending_update_record;

/// JS code that exposes desktop APIs via `Deno.BrowserWindow` and `Deno.desktop`.
pub const DESKTOP_JS: &str = r#"
(() => {
  const internals = Deno[Deno.internal];
  const {
    BrowserWindow,
    Dock,
    Tray,
    Notification: NotificationNative,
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
    op_desktop_menu_snapshot,
    op_desktop_webview_set_forward_keys,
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
  } = internals.core.ops;
  const BrowserWindowPrototype = BrowserWindow.prototype;
  Object.setPrototypeOf(BrowserWindowPrototype, EventTarget.prototype);
  const privateDesktopBind = Symbol.for("Deno_privateDesktopBind");
  const privateDesktopUnbind = Symbol.for("Deno_privateDesktopUnbind");

  class UIEvent extends Event {
    #detail = 0;
    #view = null;

    get detail() { return this.#detail; }
    get view() { return this.#view; }

    constructor(type, init = {}) {
      super(type, init);
      this.#detail = init.detail ?? 0;
      this.#view = init.view ?? null;
    }
  }

  class FocusEvent extends UIEvent {
    #relatedTarget = null;

    get relatedTarget() { return this.#relatedTarget; }

    constructor(type, init = {}) {
      super(type, init);
      this.#relatedTarget = init.relatedTarget ?? null;
    }
  }

  // A tray icon's mouse event (laufey API 50): `button` is "left", "right"
  // or "middle", `modifiers` the keys held, `x` / `y` the cursor in screen
  // coordinates (null where the OS doesn't say), `double` a double click.
  // The DOM-style altKey / ctrlKey / shiftKey / metaKey / screenX / screenY
  // say the same.
  class TrayMouseEvent extends Event {
    #button;
    #modifiers;
    #x;
    #y;
    #double;

    get button() { return this.#button; }
    get modifiers() { return this.#modifiers; }
    get x() { return this.#x; }
    get y() { return this.#y; }
    get double() { return this.#double; }
    get altKey() { return this.#modifiers.alt; }
    get ctrlKey() { return this.#modifiers.ctrl; }
    get shiftKey() { return this.#modifiers.shift; }
    get metaKey() { return this.#modifiers.meta; }
    get screenX() { return this.#x ?? 0; }
    get screenY() { return this.#y ?? 0; }

    constructor(type, init = {}) {
      super(type, init);
      this.#button = init.button ?? "left";
      this.#modifiers = Object.freeze({
        shift: !!init.shift,
        ctrl: !!init.ctrl,
        alt: !!init.alt,
        meta: !!init.meta,
      });
      this.#x = init.x ?? null;
      this.#y = init.y ?? null;
      this.#double = !!init.double;
    }
  }

  class KeyboardEvent extends UIEvent {
    #key = "";
    #code = "";
    #location = 0;
    #ctrlKey = false;
    #shiftKey = false;
    #altKey = false;
    #metaKey = false;
    #repeat = false;
    #isComposing = false;

    get key() { return this.#key; }
    get code() { return this.#code; }
    get location() { return this.#location; }
    get ctrlKey() { return this.#ctrlKey; }
    get shiftKey() { return this.#shiftKey; }
    get altKey() { return this.#altKey; }
    get metaKey() { return this.#metaKey; }
    get repeat() { return this.#repeat; }
    get isComposing() { return this.#isComposing; }

    constructor(type, init = {}) {
      super(type, init);
      this.#key = init.key ?? "";
      this.#code = init.code ?? "";
      this.#location = init.location ?? 0;
      this.#ctrlKey = init.ctrlKey ?? false;
      this.#shiftKey = init.shiftKey ?? false;
      this.#altKey = init.altKey ?? false;
      this.#metaKey = init.metaKey ?? false;
      this.#repeat = init.repeat ?? false;
      this.#isComposing = init.isComposing ?? false;
    }

    getModifierState(key) {
      switch (key) {
        case "Alt": return this.#altKey;
        case "Control": return this.#ctrlKey;
        case "Meta": return this.#metaKey;
        case "Shift": return this.#shiftKey;
        default: return false;
      }
    }
  }

  class MouseEvent extends UIEvent {
    #button = 0;
    #buttons = 0;
    #clientX = 0;
    #clientY = 0;
    #screenX = 0;
    #screenY = 0;
    #ctrlKey = false;
    #shiftKey = false;
    #altKey = false;
    #metaKey = false;

    get button() { return this.#button; }
    get buttons() { return this.#buttons; }
    get clientX() { return this.#clientX; }
    get clientY() { return this.#clientY; }
    get screenX() { return this.#screenX; }
    get screenY() { return this.#screenY; }
    get ctrlKey() { return this.#ctrlKey; }
    get shiftKey() { return this.#shiftKey; }
    get altKey() { return this.#altKey; }
    get metaKey() { return this.#metaKey; }

    constructor(type, init = {}) {
      super(type, init);
      this.#button = init.button ?? 0;
      this.#buttons = init.buttons ?? 0;
      this.#clientX = init.clientX ?? 0;
      this.#clientY = init.clientY ?? 0;
      this.#screenX = init.screenX ?? this.#clientX;
      this.#screenY = init.screenY ?? this.#clientY;
      this.#ctrlKey = init.ctrlKey ?? false;
      this.#shiftKey = init.shiftKey ?? false;
      this.#altKey = init.altKey ?? false;
      this.#metaKey = init.metaKey ?? false;
    }

    getModifierState(key) {
      switch (key) {
        case "Alt": return this.#altKey;
        case "Control": return this.#ctrlKey;
        case "Meta": return this.#metaKey;
        case "Shift": return this.#shiftKey;
        default: return false;
      }
    }
  }

  class WheelEvent extends MouseEvent {
    #deltaX = 0;
    #deltaY = 0;
    #deltaZ = 0;
    #deltaMode = 0;

    get deltaX() { return this.#deltaX; }
    get deltaY() { return this.#deltaY; }
    get deltaZ() { return this.#deltaZ; }
    get deltaMode() { return this.#deltaMode; }

    constructor(type, init = {}) {
      super(type, init);
      this.#deltaX = init.deltaX ?? 0;
      this.#deltaY = init.deltaY ?? 0;
      this.#deltaZ = init.deltaZ ?? 0;
      this.#deltaMode = init.deltaMode ?? 0;
    }
  }

  // width / height / aspect-ratio / orientation / resolution /
  // device-pixel-ratio. Colon form, boolean features, MQ4 ranges.
  function mqSplitTop(s, sep) {
    const out = [];
    let buf = "";
    let depth = 0;
    for (let i = 0; i < s.length; i++) {
      const ch = s[i];
      if (ch === "(") depth++;
      else if (ch === ")") depth = Math.max(0, depth - 1);
      if (ch === sep && depth === 0) {
        out.push(buf);
        buf = "";
      } else {
        buf += ch;
      }
    }
    out.push(buf);
    return out;
  }

  function mqSplitAndOr(s) {
    const parts = [];
    let buf = "";
    let depth = 0;
    let pendingOp = "";
    const lower = s.toLowerCase();
    const flush = (nextOp) => {
      if (buf.trim()) {
        parts.push({ op: pendingOp, text: buf });
        pendingOp = nextOp;
        buf = "";
      }
    };
    for (let i = 0; i < s.length; i++) {
      const ch = s[i];
      if (ch === "(") depth++;
      else if (ch === ")") depth = Math.max(0, depth - 1);
      if (depth === 0) {
        if (lower.startsWith(" and ", i) || (i === 0 && lower.startsWith("and ", i))) {
          flush("and");
          i += (lower.startsWith(" and ", i) ? 5 : 4) - 1;
          continue;
        }
        if (lower.startsWith(" or ", i) || (i === 0 && lower.startsWith("or ", i))) {
          flush("or");
          i += (lower.startsWith(" or ", i) ? 4 : 3) - 1;
          continue;
        }
      }
      buf += ch;
    }
    flush("");
    return parts;
  }

  function mqUnwrap(s) {
    s = s.trim();
    while (s.startsWith("(") && s.endsWith(")")) {
      let depth = 0;
      let wraps = true;
      for (let i = 0; i < s.length; i++) {
        if (s[i] === "(") depth++;
        else if (s[i] === ")") {
          depth--;
          if (depth === 0 && i !== s.length - 1) {
            wraps = false;
            break;
          }
        }
      }
      if (!wraps) break;
      s = s.slice(1, -1).trim();
    }
    return s;
  }

  function mqParseNumber(s) {
    const m = String(s).trim().match(/^([+-]?(?:\d+\.?\d*|\.\d+))(.*)$/);
    if (!m) return null;
    const n = parseFloat(m[1]);
    if (!Number.isFinite(n)) return null;
    return { n, unit: m[2].trim().toLowerCase() };
  }

  function mqParsePx(s) {
    const v = mqParseNumber(s);
    if (!v) return null;
    if (v.unit === "" || v.unit === "px") return v.n;
    return null;
  }

  function mqParseDppx(s) {
    const v = mqParseNumber(s);
    if (!v) return null;
    if (v.unit === "" || v.unit === "dppx" || v.unit === "x") return v.n;
    if (v.unit === "dpi") return v.n / 96;
    if (v.unit === "dpcm") return v.n / (96 / 2.54);
    return null;
  }

  function mqParseRatio(s) {
    const t = String(s).trim();
    const frac = t.match(/^([+-]?(?:\d+\.?\d*|\.\d+))\s*\/\s*([+-]?(?:\d+\.?\d*|\.\d+))$/);
    if (frac) {
      const a = parseFloat(frac[1]);
      const b = parseFloat(frac[2]);
      if (!Number.isFinite(a) || !Number.isFinite(b) || b === 0) return null;
      return a / b;
    }
    const n = parseFloat(t);
    return Number.isFinite(n) ? n : null;
  }

  function mqCanonical(name) {
    name = name.toLowerCase();
    if (name === "-webkit-device-pixel-ratio") return "device-pixel-ratio";
    return name;
  }

  function mqIsRangeName(name) {
    name = mqCanonical(name);
    return name === "width" || name === "height" || name === "aspect-ratio" ||
      name === "resolution" || name === "device-pixel-ratio";
  }

  function mqActual(ctx, name) {
    name = mqCanonical(name);
    if (name === "width") return ctx.width;
    if (name === "height") return ctx.height;
    if (name === "aspect-ratio") {
      return ctx.height > 0 ? ctx.width / ctx.height : 0;
    }
    if (name === "resolution" || name === "device-pixel-ratio") return ctx.dpr;
    if (name === "orientation") {
      return ctx.width >= ctx.height ? "landscape" : "portrait";
    }
    return null;
  }

  function mqParseValue(name, raw) {
    name = mqCanonical(name);
    if (name === "width" || name === "height") return mqParsePx(raw);
    if (name === "aspect-ratio") return mqParseRatio(raw);
    if (name === "resolution") return mqParseDppx(raw);
    if (name === "device-pixel-ratio") {
      const v = mqParseNumber(raw);
      return v && (v.unit === "") ? v.n : null;
    }
    return null;
  }

  function mqCmp(actual, op, expected) {
    if (actual == null || expected == null || Number.isNaN(expected)) return false;
    switch (op) {
      case "<": return actual < expected;
      case "<=": return actual <= expected;
      case ">": return actual > expected;
      case ">=": return actual >= expected;
      case "=": return Math.abs(actual - expected) < 1e-6;
      default: return false;
    }
  }

  function mqFlip(op) {
    if (op === "<") return ">";
    if (op === "<=") return ">=";
    if (op === ">") return "<";
    if (op === ">=") return "<=";
    return op;
  }

  function mqSameDir(op1, op2) {
    const lt = op1 === "<" || op1 === "<=";
    const lt2 = op2 === "<" || op2 === "<=";
    const gt = op1 === ">" || op1 === ">=";
    const gt2 = op2 === ">" || op2 === ">=";
    return (lt && lt2) || (gt && gt2);
  }

  function mqEvalColon(ctx, name, value) {
    let min = false;
    let max = false;
    name = name.toLowerCase();
    if (name.startsWith("min-")) {
      min = true;
      name = name.slice(4);
    } else if (name.startsWith("max-")) {
      max = true;
      name = name.slice(4);
    } else if (name === "-webkit-min-device-pixel-ratio") {
      min = true;
      name = "device-pixel-ratio";
    } else if (name === "-webkit-max-device-pixel-ratio") {
      max = true;
      name = "device-pixel-ratio";
    }
    name = mqCanonical(name);
    if (name === "orientation") {
      if (min || max) return false;
      return mqActual(ctx, name) === String(value).trim().toLowerCase();
    }
    if (!mqIsRangeName(name)) return false;
    const expected = mqParseValue(name, value);
    const actual = mqActual(ctx, name);
    if (min) return mqCmp(actual, ">=", expected);
    if (max) return mqCmp(actual, "<=", expected);
    return mqCmp(actual, "=", expected);
  }

  function mqEvalBoolean(ctx, name) {
    name = mqCanonical(name);
    if (name === "orientation") return true;
    if (!mqIsRangeName(name)) return false;
    const actual = mqActual(ctx, name);
    return typeof actual === "number" && actual > 0;
  }

  function mqEvalPlainFeature(ctx, inner) {
    inner = inner.trim();
    const range3 = /^(.+?)\s*(<=|>=|<|>|=)\s*([-\w]+)\s*(<=|>=|<|>|=)\s*(.+)$/
      .exec(inner);
    if (range3 && mqIsRangeName(range3[3])) {
      const op1 = range3[2];
      const op2 = range3[4];
      if (op1 === "=" || op2 === "=" || !mqSameDir(op1, op2)) return false;
      const name = range3[3];
      const actual = mqActual(ctx, name);
      return mqCmp(actual, mqFlip(op1), mqParseValue(name, range3[1])) &&
        mqCmp(actual, op2, mqParseValue(name, range3[5]));
    }
    const leftName = /^([-\w]+)\s*(<=|>=|<|>|=)\s*(.+)$/.exec(inner);
    if (leftName && mqIsRangeName(leftName[1])) {
      const name = leftName[1];
      return mqCmp(
        mqActual(ctx, name),
        leftName[2],
        mqParseValue(name, leftName[3]),
      );
    }
    const rightName = /^(.+?)\s*(<=|>=|<|>|=)\s*([-\w]+)$/.exec(inner);
    if (rightName && mqIsRangeName(rightName[3])) {
      const name = rightName[3];
      return mqCmp(
        mqActual(ctx, name),
        mqFlip(rightName[2]),
        mqParseValue(name, rightName[1]),
      );
    }
    const colon = /^([-\w]+)\s*:\s*(.+)$/.exec(inner);
    if (colon) return mqEvalColon(ctx, colon[1], colon[2]);
    const bool = /^([-\w]+)$/.exec(inner);
    if (bool) return mqEvalBoolean(ctx, bool[1]);
    return false;
  }

  function mqEvalCondition(ctx, raw) {
    const parts = mqSplitAndOr(raw.trim());
    if (parts.length === 0) return false;
    let sawAnd = false;
    let sawOr = false;
    for (let i = 1; i < parts.length; i++) {
      if (parts[i].op === "and") sawAnd = true;
      if (parts[i].op === "or") sawOr = true;
    }
    if (sawAnd && sawOr) return false;
    const evalPart = (text) => {
      let t = text.trim();
      const not = /^not\s+/i.exec(t);
      let negated = false;
      if (not) {
        negated = true;
        t = t.slice(not[0].length);
      }
      const inner = mqUnwrap(t);
      let ok;
      if (inner !== t.trim() || /^\(.*\)$/.test(t.trim())) {
        const unwrapped = mqUnwrap(t);
        if (
          /\band\b|\bor\b|^not\s+/i.test(unwrapped) &&
          !/^[-\w]+\s*(<=|>=|<|>|=|:)/.test(unwrapped)
        ) {
          ok = mqEvalCondition(ctx, unwrapped);
        } else {
          ok = mqEvalPlainFeature(ctx, unwrapped);
        }
      } else {
        ok = mqEvalPlainFeature(ctx, inner);
      }
      return negated ? !ok : ok;
    };
    if (sawOr) return parts.some((p) => evalPart(p.text));
    return parts.every((p) => evalPart(p.text));
  }

  function evalMediaQuery(ctx, query) {
    let q = query.trim();
    if (!q) return false;
    let negated = false;
    const prefix = /^(only|not)\s+/i.exec(q);
    if (prefix) {
      if (prefix[1].toLowerCase() === "not") negated = true;
      q = q.slice(prefix[0].length);
    }
    let result;
    if (q.startsWith("(") || /^not\s*\(/i.test(q)) {
      result = mqEvalCondition(ctx, q);
    } else {
      const m = /^([a-zA-Z][\w-]*)(?:\s+and\s+([\s\S]+))?$/i.exec(q);
      if (!m) return false;
      const type = m[1].toLowerCase();
      const typeOk = type === "all" || type === "screen";
      result = typeOk && (m[2] ? mqEvalCondition(ctx, m[2]) : true);
    }
    return negated ? !result : result;
  }

  function evalMediaQueryList(ctx, media) {
    const s = String(media);
    if (s.trim() === "") return true;
    return mqSplitTop(s, ",").some((q) => evalMediaQuery(ctx, q));
  }

  function mediaContext(win) {
    let width = 0;
    let height = 0;
    let dpr = 1;
    try {
      width = win.innerWidth;
      height = win.innerHeight;
      dpr = win.devicePixelRatio;
    } catch (_) {
      // Native getters throw on a closed window.
    }
    if (!(dpr > 0)) dpr = 1;
    return { width, height, dpr };
  }

  const mediaLists = new WeakMap();

  class MediaQueryListEvent extends Event {
    #media = "";
    #matches = false;
    get media() { return this.#media; }
    get matches() { return this.#matches; }
    constructor(type, init = {}) {
      super(type, init);
      this.#media = init.media ?? "";
      this.#matches = !!init.matches;
    }
  }

  class MediaQueryList extends EventTarget {
    #win;
    #query;
    #matches;
    #listening = false;

    constructor(win, query) {
      super();
      if (win == null || typeof win !== "object") {
        throw new TypeError("Illegal constructor");
      }
      this.#win = win;
      this.#query = String(query);
      this.#matches = evalMediaQueryList(mediaContext(win), this.#query);
    }

    get matches() {
      return evalMediaQueryList(mediaContext(this.#win), this.#query);
    }
    get media() { return this.#query; }

    #track() {
      if (this.#listening) return;
      this.#listening = true;
      let set = mediaLists.get(this.#win);
      if (!set) {
        set = new Set();
        mediaLists.set(this.#win, set);
      }
      set.add(this);
    }

    addEventListener(type, cb, opts) {
      super.addEventListener(type, cb, opts);
      if (type === "change" && cb != null) this.#track();
    }

    addListener(cb) {
      if (cb == null) return;
      this.addEventListener("change", cb);
    }
    removeListener(cb) {
      if (cb == null) return;
      this.removeEventListener("change", cb);
    }

    static reeval(win) {
      const set = mediaLists.get(win);
      if (!set) return;
      for (const list of set) list.#reeval();
    }

    #reeval() {
      const next = evalMediaQueryList(mediaContext(this.#win), this.#query);
      if (next === this.#matches) return;
      this.#matches = next;
      this.dispatchEvent(new MediaQueryListEvent("change", {
        media: this.#query,
        matches: next,
      }));
    }
  }
  internals.defineEventHandler(MediaQueryList.prototype, "change");

  op_desktop_init(
    internals.webidlBrand,
    internals.setEventTargetData,
  );

  // Window registry: windowId -> BrowserWindow instance.
  const windows = new Map();
  const nativeConstructor = BrowserWindow;
  const OrigBW = function(...args) {
    let ctorArgs = args;
    if (args[0] != null && typeof args[0] === "object" && args[0].parent !== undefined) {
      const p = args[0].parent;
      let parentId;
      if (typeof p === "number") {
        if (!Number.isInteger(p) || p <= 0) {
          throw new TypeError("BrowserWindow parent must be a positive window ID or open BrowserWindow");
        }
        parentId = p;
      } else if (p != null && typeof p === "object" && typeof p.windowId === "number") {
        if (typeof p.isClosed === "function" && p.isClosed()) {
          throw new TypeError("Parent window is closed");
        }
        parentId = p.windowId;
      } else {
        throw new TypeError("BrowserWindow parent must be a positive window ID or open BrowserWindow");
      }
      ctorArgs = [{ ...args[0], parent: parentId }, ...args.slice(1)];
    }
    const instance = new nativeConstructor(...ctorArgs);
    const windowId = instance.windowId;
    windows.set(windowId, instance);
    applyWindowOptions(instance, args[0]);
    // The app-wide menu where every window has its own menu bar (Windows,
    // Linux: Deno.desktop.setApplicationMenu).
    if (fannedAppMenu !== null) instance.setApplicationMenu(fannedAppMenu);
    return instance;
  };
  // Deno.desktop.setApplicationMenu's menu where the OS has no app menu bar,
  // set on every window open now and later; null when there is none (or the
  // OS shows it itself).
  let fannedAppMenu = null;
  // "willnavigate" (laufey API 56): the listeners each window has. The
  // runtime asks the backend to report navigations only while one exists,
  // as a backend that can't hold a navigation cancels and restarts it.
  const willNavigateListeners = new Map();
  let willNavigateReporting = false;
  function updateWillNavigateReporting() {
    const want = willNavigateListeners.size > 0;
    if (want === willNavigateReporting) return;
    willNavigateReporting = want;
    op_desktop_set_will_navigate(want);
  }
  function trackWillNavigate(win, listener, add) {
    let set = willNavigateListeners.get(win);
    if (add) {
      if (set === undefined) {
        set = new Set();
        willNavigateListeners.set(win, set);
      }
      set.add(listener);
    } else if (set !== undefined) {
      set.delete(listener);
      if (set.size === 0) willNavigateListeners.delete(win);
    }
    updateWillNavigateReporting();
  }
  {
    const addListener = EventTarget.prototype.addEventListener;
    const removeListener = EventTarget.prototype.removeEventListener;
    Object.defineProperty(BrowserWindowPrototype, "addEventListener", {
      value: function addEventListener(type, listener, options) {
        addListener.call(this, type, listener, options);
        if (listener != null && String(type) === "willnavigate") {
          trackWillNavigate(this, listener, true);
        }
      },
      writable: true,
      configurable: true,
      enumerable: false,
    });
    Object.defineProperty(BrowserWindowPrototype, "removeEventListener", {
      value: function removeEventListener(type, listener, options) {
        removeListener.call(this, type, listener, options);
        if (listener != null && String(type) === "willnavigate") {
          trackWillNavigate(this, listener, false);
        }
      },
      writable: true,
      configurable: true,
      enumerable: false,
    });
  }
  // Dispatches the cancelable "willnavigate" on the window about to navigate
  // and answers the backend: preventDefault() refuses (2), detail.allow()
  // loads it in the window (1), otherwise the navigation guard decides (0).
  function dispatchWillNavigate(ev) {
    const target = windows.get(ev.windowId);
    let decision = 0;
    if (target !== undefined && willNavigateListeners.has(target)) {
      let allowed = false;
      const detail = {
        url: ev.url,
        kind: ev.navigationKind,
        allow() {
          allowed = true;
        },
      };
      if (ev.initiator != null) detail.initiator = ev.initiator;
      const event = new CustomEvent("willnavigate", {
        cancelable: true,
        detail,
      });
      target.dispatchEvent(event);
      decision = event.defaultPrevented ? 2 : allowed ? 1 : 0;
    }
    op_desktop_answer_will_navigate(ev.requestId, decision);
  }
  // Options the native constructor doesn't apply (size limits, fullscreen,
  // chrome), applied right after the window exists.
  function applyWindowOptions(win, options) {
    if (options == null || typeof options !== "object") return;
    const { minWidth, minHeight, maxWidth, maxHeight } = options;
    if (minWidth != null || minHeight != null) {
      win.setMinimumSize(minWidth ?? 0, minHeight ?? 0);
    }
    if (maxWidth != null || maxHeight != null) {
      win.setMaximumSize(maxWidth ?? 0, maxHeight ?? 0);
    }
    if (options.titleBarStyle != null) {
      win.setTitleBarStyle(options.titleBarStyle);
    }
    if (options.titleVisibility != null) {
      win.setTitleVisibility(options.titleVisibility);
    }
    if (options.toolbarStyle != null) {
      win.setToolbarStyle(options.toolbarStyle);
    }
    if (options.trafficLightPosition != null) {
      win.setWindowButtonPosition(options.trafficLightPosition);
    }
    if (options.vibrancy != null) win.setVibrancy(options.vibrancy);
    if (options.backgroundMaterial != null) {
      win.setBackgroundMaterial(options.backgroundMaterial);
    }
    if (options.fullscreen) win.setFullScreen(true);
  }
  Object.setPrototypeOf(OrigBW, nativeConstructor);
  Object.setPrototypeOf(OrigBW.prototype, nativeConstructor.prototype);
  Deno.BrowserWindow = OrigBW;

  internals.defineEventHandler(BrowserWindowPrototype, "keydown");
  internals.defineEventHandler(BrowserWindowPrototype, "keyup");
  internals.defineEventHandler(BrowserWindowPrototype, "mousedown");
  internals.defineEventHandler(BrowserWindowPrototype, "mouseup");
  internals.defineEventHandler(BrowserWindowPrototype, "click");
  internals.defineEventHandler(BrowserWindowPrototype, "dblclick");
  internals.defineEventHandler(BrowserWindowPrototype, "mousemove");
  internals.defineEventHandler(BrowserWindowPrototype, "wheel");
  internals.defineEventHandler(BrowserWindowPrototype, "mouseenter");
  internals.defineEventHandler(BrowserWindowPrototype, "mouseleave");
  internals.defineEventHandler(BrowserWindowPrototype, "focus");
  internals.defineEventHandler(BrowserWindowPrototype, "blur");
  internals.defineEventHandler(BrowserWindowPrototype, "resize");
  internals.defineEventHandler(BrowserWindowPrototype, "move");
  internals.defineEventHandler(BrowserWindowPrototype, "load");
  internals.defineEventHandler(BrowserWindowPrototype, "close");
  internals.defineEventHandler(BrowserWindowPrototype, "menuclick");
  internals.defineEventHandler(BrowserWindowPrototype, "contextmenuclick");
  internals.defineEventHandler(BrowserWindowPrototype, "contextmenuclose");
  // A top-level navigation about to happen, before the navigation guard
  // (laufey API 56; Deno.desktop.navigationEvents).
  internals.defineEventHandler(BrowserWindowPrototype, "willnavigate");
  internals.defineEventHandler(BrowserWindowPrototype, "maximize");
  internals.defineEventHandler(BrowserWindowPrototype, "unmaximize");
  internals.defineEventHandler(BrowserWindowPrototype, "minimize");
  internals.defineEventHandler(BrowserWindowPrototype, "restore");
  internals.defineEventHandler(BrowserWindowPrototype, "enterfullscreen");
  internals.defineEventHandler(BrowserWindowPrototype, "leavefullscreen");
  // Files dragged over / dropped on the window (laufey API 39).
  internals.defineEventHandler(BrowserWindowPrototype, "dragenter");
  internals.defineEventHandler(BrowserWindowPrototype, "dragover");
  internals.defineEventHandler(BrowserWindowPrototype, "dragleave");
  internals.defineEventHandler(BrowserWindowPrototype, "drop");
  // An event of the window's native tree (laufey API 61): the host's JSON
  // text as the detail (Deno.desktop.nativeTree).
  internals.defineEventHandler(BrowserWindowPrototype, "nativetree");

  // Window chrome (laufey API 38). Each returns whether this backend / OS
  // applied it (see Deno.desktop.windowCapabilities()).
  const privateTitleBarStyle = Symbol.for("Deno_privateDesktopTitleBarStyle");
  const privateWindowButtonPosition = Symbol.for(
    "Deno_privateDesktopWindowButtonPosition",
  );
  const privateBackdrop = Symbol.for("Deno_privateDesktopBackdrop");
  const privateScreenId = Symbol.for("Deno_privateDesktopScreenId");
  // Every name -> number table here has a null prototype, so an inherited key
  // ("constructor", "toString", "__proto__") is unknown, not a function.
  const TITLE_BAR_STYLES = {
    __proto__: null,
    default: 0,
    hidden: 1,
    hiddenInset: 2,
  };
  // laufey API 57: LAUFEY_TITLE_* and LAUFEY_TOOLBAR_STYLE_*.
  const privateTitleVisibility = Symbol.for(
    "Deno_privateDesktopTitleVisibility",
  );
  const privateToolbarStyle = Symbol.for("Deno_privateDesktopToolbarStyle");
  const TITLE_VISIBILITIES = { __proto__: null, visible: 0, hidden: 1 };
  const TOOLBAR_STYLES = {
    __proto__: null,
    automatic: 0,
    unified: 1,
    unifiedCompact: 2,
    expanded: 3,
  };
  const BACKGROUND_MATERIALS = {
    __proto__: null,
    none: 0,
    mica: 1,
    acrylic: 2,
    tabbed: 3,
    blur: 5,
  };
  // Electron's vibrancy names -> NSVisualEffectMaterial.
  const VIBRANCY_MATERIALS = {
    __proto__: null,
    "titlebar": 3,
    "selection": 4,
    "menu": 5,
    "popover": 6,
    "sidebar": 7,
    "header": 10,
    "sheet": 11,
    "window": 12,
    "hud": 13,
    "fullscreen-ui": 15,
    "tooltip": 17,
    "content": 18,
    "under-window": 21,
    "under-page": 22,
  };
  const BACKDROP_VIBRANCY = 4;
  // laufey API 62: the vibrancy state (NSVisualEffectState) and the corner
  // radius, `setVibrancy` / `setBackgroundMaterial`'s options.
  const privateBackdropOptions = Symbol.for(
    "Deno_privateDesktopBackdropOptions",
  );
  const VIBRANCY_STATES = {
    __proto__: null,
    followsWindow: 0,
    active: 1,
    inactive: 2,
  };
  // setAlwaysOnTop(flag, level) on `win`. laufey's native setAlwaysOnTop(true)
  // leaves a window that is already on top at its level (macOS, CEF), so a
  // window raised to "status" stayed there after setAlwaysOnTop(true,
  // "floating") or setAlwaysOnTop(true): with `flag` true every on-top level,
  // "floating" (1, also no level) included, goes through the level op where
  // the window has one (where windowCapabilities() reports no
  // alwaysOnTopLevels, every on-top level is the topmost state the native
  // call already set). `flag` false needs no level: the native call returns
  // the window to normal.
  function applyAlwaysOnTop(win, nativeSetAlwaysOnTop, flag, level) {
    if (!flag) return nativeSetAlwaysOnTop.call(win, false);
    const code = level === undefined
      ? 1
      : op_desktop_window_level_code(String(level));
    if (code < 0) throw new TypeError(`Unknown window level: ${level}`);
    nativeSetAlwaysOnTop.call(win, code !== 0);
    if (code >= 1 && typeof win[privateWindowLevel] === "function") {
      win[privateWindowLevel](code);
    }
  }

  // Applies a backdrop with its `{ state, cornerRadius }` options: a call
  // without them takes the plain path; with them, the whole setup is
  // replaced (so omitting one undoes an earlier call's).
  function applyBackdrop(win, backdrop, material, options) {
    if (options == null) return win[privateBackdrop](backdrop, material);
    if (typeof options !== "object") {
      throw new TypeError("backdrop options must be an object");
    }
    let state = 0;
    const rawState = options.state ?? options.vibrancyState;
    if (rawState != null) {
      state = VIBRANCY_STATES[String(rawState)];
      if (state === undefined) {
        throw new TypeError(`Unknown vibrancy state: ${rawState}`);
      }
    }
    let radius = -1;
    if (options.cornerRadius != null) {
      radius = options.cornerRadius;
      if (
        typeof radius !== "number" || !Number.isFinite(radius) || radius < 0
      ) {
        throw new TypeError(
          "cornerRadius must be a finite number of pixels, 0 or more",
        );
      }
    }
    return win[privateBackdropOptions](backdrop, material, state, radius);
  }
  BrowserWindowPrototype.setTitleBarStyle = function(style) {
    const raw = TITLE_BAR_STYLES[String(style)];
    if (raw === undefined) {
      throw new TypeError(`Unknown title bar style: ${style}`);
    }
    return this[privateTitleBarStyle](raw);
  };
  // Hide the title text, keeping the native title bar, its buttons and its
  // drag area; the window's title still names it in the Dock / taskbar.
  // False where this backend / OS can't (windowCapabilities().titleVisibility).
  BrowserWindowPrototype.setTitleVisibility = function(visibility) {
    const raw = TITLE_VISIBILITIES[String(visibility)];
    if (raw === undefined) {
      throw new TypeError(`Unknown title visibility: ${visibility}`);
    }
    return this[privateTitleVisibility](raw);
  };
  // macOS 11+: an empty toolbar in this style lays the title bar out. False
  // where unsupported (windowCapabilities().toolbarStyle), and under the
  // "hidden" title bar style for anything but "automatic".
  BrowserWindowPrototype.setToolbarStyle = function(style) {
    const raw = TOOLBAR_STYLES[String(style)];
    if (raw === undefined) {
      throw new TypeError(`Unknown toolbar style: ${style}`);
    }
    return this[privateToolbarStyle](raw);
  };
  // The window's native tree (laufey API 61, the gpui backend): a retained
  // tree of native primitives the renderer mutates with "NTB1" batches.
  // One object per window. commit() throws NotSupported where the backend
  // has none (windowCapabilities().nativeTree is null), a TypeError for a
  // malformed batch (nothing of it applied) and BadResource once the window
  // is closed.
  const nativeTrees = new WeakMap(); // window -> its nativeTree object
  Object.defineProperty(BrowserWindowPrototype, "nativeTree", {
    get() {
      let tree = nativeTrees.get(this);
      if (tree === undefined) {
        const windowId = this.windowId;
        tree = Object.freeze({
          commit(batch) {
            op_desktop_native_tree_commit(windowId, batch);
          },
        });
        nativeTrees.set(this, tree);
      }
      return tree;
    },
    configurable: true,
    enumerable: true,
  });
  // Embedded web views (laufey API 58): a native child view of one window,
  // above its page at `bounds` (CSS pixels from the top-left of the page
  // viewport), showing an http(s) page with none of the app's bridge,
  // storage or navigation guard. Refusals are WebViewErrors with a `code`.
  const privateCreateWebView = Symbol.for("Deno_privateDesktopCreateWebView");
  const webViewToken = Symbol("WebView");
  // LAUFEY_WEBVIEW_COMMAND_* and LAUFEY_WEBVIEW_CAPTURE_*.
  const WEBVIEW_COMMANDS = {
    __proto__: null,
    back: 1,
    forward: 2,
    reload: 3,
    reloadIgnoringCache: 4,
    stop: 5,
    focus: 6,
    raise: 7,
    lower: 8,
    blur: 9,
  };
  const WEBVIEW_CAPTURE_FORMATS = { __proto__: null, png: 0, jpeg: 1 };
  // "window" (laufey 0.14): a popup opens in a new window with a view of
  // its own (webViewCapabilities().popupWindows; refused as "unsupported"
  // elsewhere), handed to the app on the opener's "new-window" event.
  const WEBVIEW_POPUPS = ["deny", "same-view", "browser", "window"];
  // "app" (laufey API 59): the app decides each download ("download"
  // events, WebView.controlDownload) / answers each permission request
  // ("permission-request" events, WebView.respondToPermissionRequest).
  const WEBVIEW_DOWNLOADS = ["deny", "ask", "browser", "app"];
  const WEBVIEW_PERMISSIONS = ["deny", "ask", "app"];
  const WEBVIEW_DOWNLOAD_ACTIONS = ["save", "saveAs", "cancel", "pause", "resume"];
  // A download or permission request id from an event: a positive integer.
  function webViewItemId(id, name) {
    if (!Number.isInteger(id) || id <= 0 || id > 0xffffffff) {
      throw webViewInvalid(`${name} must be the id of an event`);
    }
    return id;
  }
  const WEBVIEW_CONTEXT_MENUS = ["native", "app"];
  const WEBVIEW_AUTOPLAY_POLICIES = ["allow", "user-gesture", "no-audio"];
  const WEBVIEW_BACKGROUND_COLOR =
    /^(?:transparent|#[0-9a-f]{3}|#[0-9a-f]{6}|#[0-9a-f]{8})$/i;
  // Accelerators ("CmdOrCtrl+1") the view hands to the app as "key" events
  // instead of the page: at most 64, each 1 to 64 characters.
  function webViewForwardKeys(keys, name) {
    if (
      !Array.isArray(keys) || keys.length > 64 ||
      !keys.every((k) =>
        typeof k === "string" && k.length > 0 && k.length <= 64 &&
        !k.includes("\0")
      )
    ) {
      throw webViewInvalid(
        `${name} must be at most 64 non-empty strings of at most 64 characters`,
      );
    }
    return [...keys];
  }
  const WEBVIEW_PARTITION = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,63}$/;
  function webViewError(code, message) {
    const error = new Error(message);
    error.name = "WebViewError";
    error.code = code;
    return error;
  }
  function webViewInvalid(message) {
    return webViewError("invalid", message);
  }
  // http: and https: only (create and navigate).
  function webViewUrl(url, name) {
    if (typeof url !== "string") {
      throw webViewInvalid(`${name} must be a string`);
    }
    let protocol = "";
    try {
      protocol = new URL(url).protocol;
    } catch {
      // Not a URL: refused like any other scheme.
    }
    if (protocol !== "http:" && protocol !== "https:") {
      throw webViewError(
        "not_allowed_url",
        `${name} must be an http: or https: URL`,
      );
    }
    return url;
  }
  function webViewFileUrl(url, name) {
    if (typeof url !== "string") {
      throw webViewInvalid(`${name} must be a string`);
    }
    let protocol = "";
    try {
      protocol = new URL(url).protocol;
    } catch {
      // Not a URL: refused like any other scheme.
    }
    if (protocol !== "file:") {
      throw webViewError("not_allowed_url", `${name} must be a file: URL`);
    }
    return url;
  }
  function webViewBounds(bounds, name) {
    if (bounds === null || typeof bounds !== "object") {
      throw webViewInvalid(`${name} must be an object { x, y, width, height }`);
    }
    const out = {};
    for (const key of ["x", "y", "width", "height"]) {
      const value = bounds[key];
      if (typeof value !== "number" || !Number.isFinite(value)) {
        throw webViewInvalid(`${name}.${key} must be a finite number`);
      }
      out[key] = value;
    }
    if (out.width < 0 || out.height < 0) {
      throw webViewInvalid(
        `${name}.width and ${name}.height must be 0 or more`,
      );
    }
    return out;
  }
  function webViewChoice(value, allowed, name) {
    if (value === undefined) return undefined;
    if (typeof value !== "string" || !allowed.includes(value)) {
      throw webViewInvalid(
        `${name} must be ${allowed.map((v) => JSON.stringify(v)).join(", ")}`,
      );
    }
    return value;
  }
  // The options createWebView passes on: only the known keys, each checked.
  function webViewOptions(options) {
    if (options === null || typeof options !== "object") {
      throw webViewInvalid("options must be an object");
    }
    const out = {
      url: undefined,
      bounds: webViewBounds(options.bounds, "options.bounds"),
    };
    if (options.partition !== undefined) {
      if (
        typeof options.partition !== "string" ||
        !WEBVIEW_PARTITION.test(options.partition)
      ) {
        throw webViewInvalid(
          "options.partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
        );
      }
      out.partition = options.partition;
    }
    if (options.visible !== undefined) {
      if (typeof options.visible !== "boolean") {
        throw webViewInvalid("options.visible must be a boolean");
      }
      out.visible = options.visible;
    }
    const allowPopups = webViewChoice(
      options.allowPopups,
      WEBVIEW_POPUPS,
      "options.allowPopups",
    );
    if (allowPopups !== undefined) out.allowPopups = allowPopups;
    const downloads = webViewChoice(
      options.downloads,
      WEBVIEW_DOWNLOADS,
      "options.downloads",
    );
    if (downloads !== undefined) out.downloads = downloads;
    const permissions = webViewChoice(
      options.permissions,
      WEBVIEW_PERMISSIONS,
      "options.permissions",
    );
    if (permissions !== undefined) out.permissions = permissions;
    const contextMenu = webViewChoice(
      options.contextMenu,
      WEBVIEW_CONTEXT_MENUS,
      "options.contextMenu",
    );
    if (contextMenu !== undefined) out.contextMenu = contextMenu;
    const autoplayPolicy = webViewChoice(
      options.autoplayPolicy,
      WEBVIEW_AUTOPLAY_POLICIES,
      "options.autoplayPolicy",
    );
    if (autoplayPolicy !== undefined) out.autoplayPolicy = autoplayPolicy;
    if (options.backgroundColor !== undefined) {
      if (
        typeof options.backgroundColor !== "string" ||
        !WEBVIEW_BACKGROUND_COLOR.test(options.backgroundColor)
      ) {
        throw webViewInvalid(
          "options.backgroundColor must be \"transparent\" or #RGB, #RRGGBB, or #RRGGBBAA",
        );
      }
      out.backgroundColor = options.backgroundColor;
    }
    if (options.forwardKeys !== undefined) {
      out.forwardKeys = webViewForwardKeys(
        options.forwardKeys,
        "options.forwardKeys",
      );
    }
    for (const key of ["clipboardRead", "clipboardWrite"]) {
      if (options[key] === undefined) continue;
      if (typeof options[key] !== "boolean") {
        throw webViewInvalid(`options.${key} must be a boolean`);
      }
      out[key] = options[key];
    }
    if (options.userAgent !== undefined) {
      if (
        typeof options.userAgent !== "string" ||
        /[\0\r\n]/.test(options.userAgent)
      ) {
        throw webViewInvalid(
          "options.userAgent must be a string without NUL, CR or LF",
        );
      }
      out.userAgent = options.userAgent;
    }
    for (
      const key of [
        "inspectable",
        "blockThirdPartyCookies",
        "globalPrivacyControl",
        "isolatedProcess",
      ]
    ) {
      if (options[key] === undefined) continue;
      if (typeof options[key] !== "boolean") {
        throw webViewInvalid(`options.${key} must be a boolean`);
      }
      out[key] = options[key];
    }
    if (options.fileUrl !== undefined) {
      out.fileUrl = webViewFileUrl(options.fileUrl, "options.fileUrl");
      if (options.readAccessUrl === undefined) {
        throw webViewInvalid(
          "options.readAccessUrl is required when options.fileUrl is set",
        );
      }
      out.readAccessUrl = webViewFileUrl(
        options.readAccessUrl,
        "options.readAccessUrl",
      );
      out.url = "";
    } else {
      out.url = webViewUrl(options.url, "options.url");
    }
    return out;
  }
  // Every web view not yet closed, by id; a view leaves it with its
  // "closed" event (or its window's close).
  const webViews = new Map();
  let markWebViewClosed;
  let webViewWindowId;
  class WebView extends EventTarget {
    #id;
    #window;
    #windowId;
    #opener;
    #closed = false;
    // A popup view (laufey 0.14, allowPopups "window") is in a window
    // laufey made, which has no BrowserWindow: `window` is null, and
    // `windowId` and `opener` say where it is and which view opened it.
    constructor(token, id, window, windowId = window.windowId, opener = null) {
      if (token !== webViewToken) {
        throw new TypeError(
          "Illegal constructor: use BrowserWindow.createWebView()",
        );
      }
      super();
      this.#id = id;
      this.#window = window;
      this.#windowId = windowId;
      this.#opener = opener;
    }
    static {
      markWebViewClosed = (view) => {
        view.#closed = true;
      };
      webViewWindowId = (view) => view.#windowId;
    }
    get id() {
      return this.#id;
    }
    get window() {
      return this.#window;
    }
    get windowId() {
      return this.#windowId;
    }
    get opener() {
      return this.#opener;
    }
    get closed() {
      return this.#closed;
    }
    setBounds(bounds) {
      const b = webViewBounds(bounds, "bounds");
      if (this.#closed) return;
      op_desktop_webview_set_bounds(this.#id, b.x, b.y, b.width, b.height);
    }
    setVisible(visible) {
      if (typeof visible !== "boolean") {
        throw webViewInvalid("visible must be a boolean");
      }
      if (this.#closed) return;
      op_desktop_webview_set_visible(this.#id, visible);
    }
    navigate(url) {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      webViewUrl(url, "url");
      const outcome = op_desktop_webview_navigate(this.#id, url);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    back() {
      if (!this.#closed) {
        op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.back);
      }
    }
    forward() {
      if (!this.#closed) {
        op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.forward);
      }
    }
    reload(options = undefined) {
      const ignoreCache = options?.ignoreCache ?? false;
      if (typeof ignoreCache !== "boolean") {
        throw webViewInvalid("options.ignoreCache must be a boolean");
      }
      if (this.#closed) return;
      op_desktop_webview_command(
        this.#id,
        ignoreCache
          ? WEBVIEW_COMMANDS.reloadIgnoringCache
          : WEBVIEW_COMMANDS.reload,
      );
    }
    stop() {
      if (!this.#closed) {
        op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.stop);
      }
    }
    focus() {
      if (!this.#closed) {
        op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.focus);
      }
    }
    blur() {
      return !this.#closed &&
        op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.blur);
    }
    state() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const json = op_desktop_webview_state(this.#id);
      if (json == null) throw webViewError("closed", "the web view is closed");
      return JSON.parse(json);
    }
    async capture(options = undefined) {
      const format = options?.format ?? "png";
      const raw = WEBVIEW_CAPTURE_FORMATS[String(format)];
      if (typeof format !== "string" || raw === undefined) {
        throw webViewInvalid('options.format must be "png" or "jpeg"');
      }
      const quality = options?.quality ?? 90;
      if (
        typeof quality !== "number" || !Number.isFinite(quality) ||
        quality < 0 || quality > 100
      ) {
        throw webViewInvalid("options.quality must be a number from 0 to 100");
      }
      // Output pixels per CSS pixel; 0 (the default) is device pixels.
      const scale = options?.scale ?? 0;
      if (
        typeof scale !== "number" || !Number.isFinite(scale) || scale < 0 ||
        scale > 4 || (options?.scale !== undefined && scale === 0)
      ) {
        throw webViewInvalid("options.scale must be above 0 and at most 4");
      }
      const hasFullPage = options?.fullPage !== undefined;
      if (hasFullPage && typeof options.fullPage !== "boolean") {
        throw webViewInvalid("options.fullPage must be a boolean");
      }
      const hasClip = options?.clip !== undefined;
      let clip;
      if (hasClip) {
        const c = options.clip;
        if (
          c === null || typeof c !== "object" ||
          typeof c.x !== "number" || !Number.isFinite(c.x) || c.x < 0 ||
          c.x > 1e6 ||
          typeof c.y !== "number" || !Number.isFinite(c.y) || c.y < 0 ||
          c.y > 1e6 ||
          typeof c.width !== "number" || !Number.isFinite(c.width) ||
          c.width <= 0 || c.width > 16384 ||
          typeof c.height !== "number" || !Number.isFinite(c.height) ||
          c.height <= 0 || c.height > 16384
        ) {
          throw webViewInvalid(
            "options.clip must have non-negative x/y and positive width/height <= 16384",
          );
        }
        clip = { x: c.x, y: c.y, width: c.width, height: c.height };
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = hasFullPage || hasClip
        ? await op_desktop_webview_capture_ex(
          this.#id,
          JSON.stringify({
            format,
            quality: Math.round(quality),
            scale,
            ...(hasFullPage ? { fullPage: options.fullPage } : {}),
            ...(clip ? { clip } : {}),
          }),
        )
        : await op_desktop_webview_capture(
          this.#id,
          raw,
          Math.round(quality),
          scale,
        );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return outcome.data;
    }
    async evaluate(script) {
      if (typeof script !== "string") {
        throw webViewInvalid("script must be a string");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_evaluate(this.#id, script);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return JSON.parse(outcome.value);
    }
    // Stacking among the window's views (laufey API 58): a new view starts
    // on top; higher is above. False where unsupported
    // (webViewCapabilities().zOrder) and once closed.
    raise() {
      return !this.#closed &&
        op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.raise);
    }
    lower() {
      return !this.#closed &&
        op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.lower);
    }
    setZOrder(zOrder) {
      if (
        !Number.isInteger(zOrder) || zOrder < -2147483648 ||
        zOrder > 2147483647
      ) {
        throw webViewInvalid("zOrder must be a 32-bit integer");
      }
      return !this.#closed && op_desktop_webview_set_z_order(this.#id, zOrder);
    }
    // Page zoom, 1 = 100%.
    setZoom(factor) {
      if (
        typeof factor !== "number" || !Number.isFinite(factor) ||
        factor < 0.25 || factor > 5
      ) {
        throw webViewInvalid("factor must be a number from 0.25 to 5");
      }
      return !this.#closed && op_desktop_webview_set_zoom(this.#id, factor);
    }
    getZoom() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const zoom = op_desktop_webview_get_zoom(this.#id);
      if (zoom > 0) return zoom;
      if (!op_desktop_webview_capabilities().zoom) {
        throw webViewError("unsupported", "this engine has no page zoom");
      }
      throw webViewError("closed", "the web view is closed");
    }
    // Highlight the next match of `text` (the previous one with
    // forward: false); "find-result" reports the count. Repeating the same
    // text moves on.
    find(text, options = undefined) {
      if (
        typeof text !== "string" || text.length === 0 || text.includes("\0")
      ) {
        throw webViewInvalid("text must be a non-empty string");
      }
      const forward = options?.forward ?? true;
      const matchCase = options?.matchCase ?? false;
      if (typeof forward !== "boolean" || typeof matchCase !== "boolean") {
        throw webViewInvalid(
          "options.forward and options.matchCase must be booleans",
        );
      }
      return !this.#closed &&
        op_desktop_webview_find(this.#id, text, forward, matchCase);
    }
    stopFind() {
      return !this.#closed && op_desktop_webview_stop_find(this.#id);
    }
    // The engine's DevTools for the view, or the bundled CDP DevTools frontend
    // when `{ mode: "cdp" }` is passed (laufey API 71).
    openDevTools(options = undefined) {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const mode = options?.mode ?? "native";
      if (mode !== "native" && mode !== "cdp") {
        throw webViewInvalid('mode must be "native" or "cdp"');
      }
      if (mode === "cdp") {
        return (async () => {
          const info = await this.enableCdp();
          const win = new BrowserWindow({
            url: info.inspectorUrl,
            width: 1024,
            height: 700,
            title: `DevTools — WebView #${this.#id}`,
          });
          return win;
        })();
      }
      const outcome = op_desktop_webview_open_devtools(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // Replace the accelerators forwarded to the app ("key" events with
    // forwarded: true; the app menu's accelerators still win). False where
    // unsupported (webViewCapabilities().forwardKeys) and once closed.
    setForwardKeys(keys) {
      const checked = webViewForwardKeys(keys, "keys");
      return !this.#closed &&
        op_desktop_webview_set_forward_keys(this.#id, checked);
    }
    // Decide or control a download of a view created with downloads: "app"
    // (laufey API 59): "save" writes it to `path` (absolute; needs write
    // permission), "saveAs" asks with the OS save panel, "cancel", and
    // "pause" / "resume" where webViewCapabilities().downloadPause. Throws
    // a WebViewError: "invalid" (no such download, or it does not take the
    // action now), "unsupported", "closed", "failed".
    controlDownload(id, action, path) {
      const checked = webViewItemId(id, "id");
      if (!WEBVIEW_DOWNLOAD_ACTIONS.includes(action)) {
        throw webViewInvalid(
          `action must be ${
            WEBVIEW_DOWNLOAD_ACTIONS.map((a) => JSON.stringify(a)).join(", ")
          }`,
        );
      }
      let target = null;
      if (action === "save") {
        if (typeof path !== "string" || path.length === 0 || path.includes("\0")) {
          throw webViewInvalid("\"save\" takes an absolute path");
        }
        target = path;
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_download_control(
        this.#id,
        checked,
        action,
        target,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // Allow or refuse a permission request of a view created with
    // permissions: "app" (laufey API 59). Throws a WebViewError: "invalid"
    // (no such request: answered, or cancelled), "unsupported", "closed".
    respondToPermissionRequest(id, allow) {
      const checked = webViewItemId(id, "id");
      if (typeof allow !== "boolean") {
        throw webViewInvalid("allow must be a boolean");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_permission_respond(
        this.#id,
        checked,
        allow,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // The OS print dialog. False where unsupported and once closed.
    print() {
      return !this.#closed && op_desktop_webview_print(this.#id);
    }
    // Load a local file:// URL with read access restricted to readAccessUrl
    // (laufey API 69).
    loadFile(fileUrl, readAccessUrl) {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      webViewFileUrl(fileUrl, "fileUrl");
      webViewFileUrl(readAccessUrl, "readAccessUrl");
      const outcome = op_desktop_webview_load_file(
        this.#id,
        fileUrl,
        readAccessUrl,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // Current TLS / certificate security state (laufey API 69).
    async securityInfo() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_security_info(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return JSON.parse(outcome.value);
    }
    // Answer a pending "certificate-error" event (laufey API 69).
    respondToCertificateError(id, allow) {
      if (
        typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0
      ) {
        throw webViewInvalid("id must be a positive safe integer");
      }
      if (typeof allow !== "boolean") {
        throw webViewInvalid("allow must be a boolean");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_cert_error_respond(
        this.#id,
        id,
        allow,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // Terminate this view's web content / renderer process (laufey API 69).
    terminate() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_terminate_process(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // Renderer process info (optional pid / memoryBytes, laufey API 69).
    async processInfo() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_process_info(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return JSON.parse(outcome.value);
    }
    // Toggle runtime DevTools / Web Inspector inspectability (laufey API 69).
    setInspectable(inspectable) {
      if (typeof inspectable !== "boolean") {
        throw webViewInvalid("inspectable must be a boolean");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_set_inspectable(
        this.#id,
        inspectable,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // Whether this view is currently inspectable (laufey API 69).
    isInspectable() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_is_inspectable(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return outcome.value === "true";
    }
    // Render this view's current page to raw PDF bytes (laufey API 69).
    async printToPdf(options = undefined) {
      if (
        options !== undefined &&
        (options === null || typeof options !== "object")
      ) {
        throw webViewInvalid("options must be an object");
      }
      let optionsJson = null;
      if (options !== undefined) {
        const clean = {};
        if (options.landscape !== undefined) {
          if (typeof options.landscape !== "boolean") {
            throw webViewInvalid("options.landscape must be a boolean");
          }
          clean.landscape = options.landscape;
        }
        if (options.printBackground !== undefined) {
          if (typeof options.printBackground !== "boolean") {
            throw webViewInvalid("options.printBackground must be a boolean");
          }
          clean.printBackground = options.printBackground;
        }
        for (
          const key of [
            "scale",
            "paperWidthIn",
            "paperHeightIn",
            "marginTopIn",
            "marginBottomIn",
            "marginLeftIn",
            "marginRightIn",
          ]
        ) {
          if (options[key] === undefined) continue;
          if (
            typeof options[key] !== "number" || !Number.isFinite(options[key])
          ) {
            throw webViewInvalid(`options.${key} must be a finite number`);
          }
          clean[key] = options[key];
        }
        if (options.pageRanges !== undefined) {
          if (
            typeof options.pageRanges !== "string" ||
            options.pageRanges.includes("\0")
          ) {
            throw webViewInvalid("options.pageRanges must be a string");
          }
          clean.pageRanges = options.pageRanges;
        }
        optionsJson = JSON.stringify(clean);
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_print_to_pdf(
        this.#id,
        optionsJson,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return outcome.data;
    }
    // Wave 2 (laufey API 71): mute / unmute, PiP, and media state.
    setMuted(muted) {
      if (typeof muted !== "boolean") {
        throw webViewInvalid("muted must be a boolean");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_set_muted(this.#id, muted);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    isMuted() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_is_muted(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return outcome.value === "true";
    }
    async togglePictureInPicture() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_toggle_pip(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      const parsed = JSON.parse(outcome.value);
      return Boolean(parsed.pip);
    }
    async mediaState() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_get_media_state(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return JSON.parse(outcome.value);
    }
    // Wave 3 (laufey API 71): local token-gated Chrome DevTools Protocol.
    async enableCdp() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_enable_cdp(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return JSON.parse(outcome.value);
    }
    disableCdp() {
      return op_desktop_webview_disable_cdp(this.#id);
    }
    // API 72: native tab suspension and OS Now Playing metadata.
    async setSuspended(suspended) {
      if (typeof suspended !== "boolean") {
        throw webViewInvalid("suspended must be a boolean");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = await op_desktop_webview_set_suspended(
        this.#id,
        suspended,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      const parsed = JSON.parse(outcome.value);
      return Boolean(parsed.suspended);
    }
    isSuspended() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_is_suspended(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
      return outcome.value === "true";
    }
    setNowPlaying(metadata) {
      if (
        metadata !== null && metadata !== undefined &&
        (typeof metadata !== "object" || Array.isArray(metadata))
      ) {
        throw webViewInvalid("metadata must be an object or null");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const json = metadata == null ? null : JSON.stringify(metadata);
      const outcome = op_desktop_webview_set_now_playing(this.#id, json);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // API 73: per-view media playback pause and suspension.
    pauseAllMediaPlayback() {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_pause_all_media_playback(this.#id);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    setMediaPlaybackSuspended(suspended) {
      if (typeof suspended !== "boolean") {
        throw webViewInvalid("suspended must be a boolean");
      }
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      const outcome = op_desktop_webview_set_media_playback_suspended(
        this.#id,
        suspended,
      );
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // API 74: programmatic URL download through this view's download pipeline.
    downloadURL(url, options = undefined) {
      if (this.#closed) throw webViewError("closed", "the web view is closed");
      webViewUrl(url, "url");
      if (
        options !== undefined && options !== null &&
        (typeof options !== "object" || Array.isArray(options))
      ) {
        throw webViewInvalid("options must be an object");
      }
      const json = options == null ? null : JSON.stringify(options);
      const outcome = op_desktop_webview_download_url(this.#id, url, json);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    }
    // Idempotent; "closed" fires once, when the backend reports it (at once
    // when it no longer knows the view).
    close() {
      if (this.#closed) return;
      this.#closed = true;
      if (!op_desktop_webview_close(this.#id)) {
        queueMicrotask(() => finishWebView(this));
      }
    }
  }
  // laufey 0.14, allowPopups "window": the opener's page opened a popup in
  // a new window laufey made (detail.windowId) with a view of its own
  // (detail.webviewId). This comes before any event of the popup, which
  // then come with its own id; its "closed" ({"openerId": n}) ends only
  // the popup, never the opener. A popup whose opener is no longer known
  // here is closed: nothing could reach it.
  function adoptPopupWebView(opener, detail) {
    const id = detail.webviewId;
    const windowId = detail.windowId;
    if (
      !Number.isInteger(id) || id <= 0 || id > 0xffffffff ||
      !Number.isInteger(windowId) || windowId < 0 || windowId > 0xffffffff
    ) {
      return null;
    }
    if (opener === undefined) {
      op_desktop_webview_close(id);
      return null;
    }
    let view = webViews.get(id);
    if (view === undefined) {
      view = new WebView(webViewToken, id, null, windowId, opener);
      webViews.set(id, view);
    }
    return view;
  }
  // The view is gone: it leaves the registry and fires "closed", once.
  function finishWebView(view) {
    if (webViews.get(view.id) !== view) return;
    webViews.delete(view.id);
    markWebViewClosed(view);
    view.dispatchEvent(new CustomEvent("closed", { detail: {} }));
  }
  Deno.WebView = WebView;
  const privateDownloadUrl = Symbol.for("Deno_privateDesktopDownloadUrl");
  BrowserWindowPrototype.downloadURL = function downloadURL(
    url,
    options = undefined,
  ) {
    if (this.isClosed()) {
      throw webViewError("closed", "the window is closed");
    }
    webViewUrl(url, "url");
    if (
      options !== undefined && options !== null &&
      (typeof options !== "object" || Array.isArray(options))
    ) {
      throw webViewInvalid("options must be an object");
    }
    const json = options == null ? null : JSON.stringify(options);
    const outcome = this[privateDownloadUrl](url, json);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
  };
  BrowserWindowPrototype.createWebView = function createWebView(options) {
    const checked = webViewOptions(options);
    if (this.isClosed()) {
      throw webViewError("closed", "the window is closed");
    }
    const outcome = this[privateCreateWebView](checked);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    const view = new WebView(webViewToken, outcome.id, this);
    webViews.set(outcome.id, view);
    return view;
  };
  BrowserWindowPrototype.setWindowButtonPosition = function(position) {
    if (position == null) return this[privateWindowButtonPosition](true, 0, 0);
    const x = Math.trunc(Number(position.x));
    const y = Math.trunc(Number(position.y));
    if (!Number.isFinite(x) || !Number.isFinite(y) || x < 0 || y < 0) {
      throw new TypeError("position must be { x, y } with x, y >= 0, or null");
    }
    return this[privateWindowButtonPosition](false, x, y);
  };
  BrowserWindowPrototype.setBackgroundMaterial = function(material, options) {
    const raw = BACKGROUND_MATERIALS[String(material)];
    if (raw === undefined) {
      throw new TypeError(`Unknown background material: ${material}`);
    }
    return applyBackdrop(this, raw, 0, options);
  };
  BrowserWindowPrototype.setVibrancy = function(material, options) {
    if (material == null) return this[privateBackdrop](0, 0);
    const raw = VIBRANCY_MATERIALS[String(material)];
    if (raw === undefined) {
      throw new TypeError(`Unknown vibrancy material: ${material}`);
    }
    return applyBackdrop(this, BACKDROP_VIBRANCY, raw, options);
  };
  // Overlay windows (laufey API 50), in Electron's shapes. Each is a no-op
  // (or returns false) where windowCapabilities() reports it missing.
  const privateIgnoreMouseEvents = Symbol.for(
    "Deno_privateDesktopIgnoreMouseEvents",
  );
  const privateHitRegion = Symbol.for("Deno_privateDesktopHitRegion");
  const privateAllWorkspaces = Symbol.for("Deno_privateDesktopAllWorkspaces");
  const privateWindowLevel = Symbol.for("Deno_privateDesktopWindowLevel");
  BrowserWindowPrototype.setIgnoreMouseEvents = function(ignore, options) {
    this[privateIgnoreMouseEvents](!!ignore, !!options?.forward);
  };
  BrowserWindowPrototype.setHitRegion = function(rects) {
    if (rects == null) return this[privateHitRegion](null);
    if (!Array.isArray(rects)) {
      throw new TypeError(
        "setHitRegion takes an array of { x, y, width, height }, or null",
      );
    }
    const out = [];
    for (const r of rects) {
      const x = Math.floor(Number(r?.x));
      const y = Math.floor(Number(r?.y));
      const width = Math.ceil(Number(r?.x) + Number(r?.width)) - x;
      const height = Math.ceil(Number(r?.y) + Number(r?.height)) - y;
      if (![x, y, width, height].every(Number.isFinite)) {
        throw new TypeError(
          "setHitRegion: every rectangle needs finite x, y, width, height",
        );
      }
      if (width > 0 && height > 0) out.push({ x, y, width, height });
    }
    return this[privateHitRegion](out);
  };
  BrowserWindowPrototype.setVisibleOnAllWorkspaces = function(
    visible,
    options,
  ) {
    return this[privateAllWorkspaces](
      !!visible,
      !!visible && !!options?.visibleOnFullScreen,
    );
  };
  // setAlwaysOnTop(flag, level?): Electron's level names ("normal",
  // "floating", "status", "pop-up-menu", "screen-saver", ...); without a
  // level it is the floating level.
  const nativeSetAlwaysOnTop = BrowserWindowPrototype.setAlwaysOnTop;
  BrowserWindowPrototype.setAlwaysOnTop = function(flag, level) {
    applyAlwaysOnTop(this, nativeSetAlwaysOnTop, flag, level);
  };
  // Drag files out of the window to another app or the desktop (laufey API
  // 39), as a copy. Call it while the left mouse button is held (from the
  // page's dragstart, after preventDefault()). Resolves "dropped",
  // "cancelled" or "failed"; rejects only on a wrong argument.
  const MAX_DRAG_FILES = 4096;
  BrowserWindowPrototype.startDrag = async function startDrag(item) {
    if (item == null || typeof item !== "object") {
      throw new TypeError("startDrag takes { files: string[], icon? }");
    }
    let files = item.files;
    if (files === undefined && typeof item.file === "string") {
      files = [item.file];
    }
    if (
      !Array.isArray(files) || files.length === 0 ||
      files.length > MAX_DRAG_FILES ||
      !files.every((f) => typeof f === "string" && f.length > 0)
    ) {
      throw new TypeError(
        `item.files must be 1 to ${MAX_DRAG_FILES} absolute paths`,
      );
    }
    let icon = item.icon;
    if (icon === undefined || icon === null) {
      icon = new Uint8Array(0);
    } else if (!(icon instanceof Uint8Array)) {
      throw new TypeError("item.icon must be PNG bytes (a Uint8Array)");
    }
    return await op_desktop_start_drag(this.windowId, [...files], icon);
  };
  // share (laufey API 49): the OS share sheet over this window.
  BrowserWindowPrototype.share = async function share(data) {
    if (data == null || typeof data !== "object") {
      throw new TypeError("share takes { title?, text?, url?, files? }");
    }
    const request = {};
    for (const key of ["title", "text", "url"]) {
      if (data[key] !== undefined && data[key] !== null) {
        request[key] = String(data[key]);
      }
    }
    if (data.files !== undefined && data.files !== null) {
      if (
        !Array.isArray(data.files) ||
        !data.files.every((f) => typeof f === "string" && f.length > 0)
      ) {
        throw new TypeError("data.files must be absolute paths");
      }
      request.files = [...data.files];
    }
    if (data.x !== undefined || data.y !== undefined) {
      request.x = Math.round(Number(data.x));
      request.y = Math.round(Number(data.y));
    }
    if (!request.text && !request.url && !request.files?.length) {
      throw new TypeError("share needs text, a url or files");
    }
    const { outcome, detail } = await op_desktop_share(this.windowId, request);
    const result = { outcome };
    if (outcome === "completed" && detail) result.target = detail;
    else if (detail) result.reason = detail;
    return result;
  };
  // showContextMenu (laufey API 41): resolves once the menu closed, with the
  // chosen item's id (null when it was dismissed); a "contextmenuclose"
  // event (detail { id }) fires then too. One context menu is open at a
  // time, so the window's close events resolve its calls in order.
  const nativeShowContextMenu = BrowserWindowPrototype.showContextMenu;
  const contextMenuWaiters = new WeakMap(); // window -> [{ resolve }]
  const contextMenuChoice = new WeakMap(); // window -> id of the last click
  BrowserWindowPrototype.showContextMenu = function showContextMenu(
    x,
    y,
    items,
  ) {
    nativeShowContextMenu.call(this, x, y, items);
    if (!op_desktop_menu_capabilities().contextClosed) {
      return Promise.resolve(null);
    }
    return new Promise((resolve) => {
      let list = contextMenuWaiters.get(this);
      if (!list) {
        list = [];
        contextMenuWaiters.set(this, list);
      }
      list.push(resolve);
    });
  };
  function contextMenuClosed(target) {
    const id = contextMenuChoice.get(target) ?? null;
    contextMenuChoice.delete(target);
    target.dispatchEvent(new CustomEvent("contextmenuclose", {
      detail: { id },
    }));
    const resolve = contextMenuWaiters.get(target)?.shift();
    if (resolve) resolve(id);
  }

  BrowserWindowPrototype.getScreen = function() {
    const id = this[privateScreenId]();
    if (!id) return null;
    return op_desktop_screens().find((s) => s.id === id) ?? null;
  };
  // A state change from the backend -> the Electron-style events.
  function dispatchWindowStateEvents(target, state, previous) {
    const fire = (type) => target.dispatchEvent(new Event(type));
    if (!previous.minimized && state.minimized) fire("minimize");
    if (previous.minimized && !state.minimized) fire("restore");
    if (!previous.maximized && state.maximized) fire("maximize");
    if (previous.maximized && !state.maximized) fire("unmaximize");
    if (!previous.fullscreen && state.fullscreen) fire("enterfullscreen");
    if (previous.fullscreen && !state.fullscreen) fire("leavefullscreen");
  }

  BrowserWindowPrototype.matchMedia = function(query) {
    return new MediaQueryList(this, query);
  };

  // Per-window pressed-button mask (DOM `MouseEvent.buttons`).
  const windowButtons = new Map();

  function buttonBit(button) {
    switch (button) {
      case 0: return 1;
      case 1: return 4;
      case 2: return 2;
      case 3: return 8;
      case 4: return 16;
      default: return 0;
    }
  }

  function screenXY(target, clientX, clientY) {
    try {
      const pos = typeof target.getInnerPosition === "function"
        ? target.getInnerPosition()
        : target.getPosition();
      if (Array.isArray(pos) && pos.length >= 2) {
        return [pos[0] + clientX, pos[1] + clientY];
      }
    } catch (_) {
      // Native getter missing or closed.
    }
    return [clientX, clientY];
  }

  function mouseInit(target, ev, extra) {
    extra = extra || {};
    const [screenX, screenY] = screenXY(target, ev.clientX, ev.clientY);
    return {
      button: ev.button ?? 0,
      buttons: extra.buttons ?? 0,
      clientX: ev.clientX,
      clientY: ev.clientY,
      screenX,
      screenY,
      ctrlKey: ev.control,
      shiftKey: ev.shift,
      altKey: ev.alt,
      metaKey: ev.meta,
      detail: extra.detail ?? 0,
    };
  }

  // Per-window bind callback registry: windowId -> Map<name, fn>
  const windowBindCallbacks = new Map();

  // Binding-call correlation: when --inspect is active, both the Deno
  // and renderer consoles emit matching console.debug messages so the
  // developer can trace a binding call across isolates.
  // bindingTrace is only useful under --inspect (where DENO_DESKTOP_MUX_WS
  // is set by the parent). `Deno.env.get` THROWS `NotCapable` if the
  // runtime wasn't compiled with --allow-env, which aborts DESKTOP_JS
  // execution before the event-loop IIFE below has a chance to register.
  // That's the "nothing works — no mouse, no keyboard, no alerts"
  // failure mode: events fire on the wef side and pile up in the mpsc
  // channel, but the JS side never reads them because this throw kills
  // the script. Catch the env-permission error and disable tracing.
  let bindingTrace = false;
  try {
    bindingTrace = typeof Deno.env?.get === "function"
      && Deno.env.get("DENO_DESKTOP_MUX_WS") != null;
  } catch (_) {
    // No env access — fine, we just don't trace binding calls.
  }

  // `options.origins`: the documents besides the app's own that may call the
  // binding ("*" for any, or a list of origins); `options.withCaller`: the
  // handler gets `{ origin, windowId }` of the calling document first.
  BrowserWindowPrototype.bind = function(name, fn, options = undefined) {
    const windowId = this.windowId;
    const origins = options?.origins;
    if (
      origins !== undefined && origins !== "*" &&
      !(Array.isArray(origins) && origins.length > 0 &&
        origins.every((o) => typeof o === "string" && !o.includes("\n")))
    ) {
      throw new TypeError('origins must be "*" or an array of origins');
    }
    // The native method takes "" (app only), "*" or one origin per line.
    const originsSpec = origins === undefined
      ? ""
      : origins === "*"
      ? "*"
      : origins.join("\n");
    BrowserWindowPrototype[privateDesktopBind].call(this, name, originsSpec);
    if (!windowBindCallbacks.has(windowId)) {
      windowBindCallbacks.set(windowId, new Map());
    }
    windowBindCallbacks.get(windowId).set(name, {
      fn: fn.bind(this),
      withCaller: options?.withCaller === true,
    });

    // Inject a renderer-side wrapper that emits console.debug around
    // every binding call. The wrapper waits for the native binding to
    // appear (CEF registers it asynchronously via IPC) and then
    // replaces it with a logging shim.
    if (bindingTrace) {
      const escapedName = JSON.stringify(name);
      // Cap retries at ~2s (200 × 10ms). CEF registers bindings via async
      // IPC; missing them after that long means navigation tore down the
      // page or the binding will never appear, and an unbounded
      // setTimeout loop would otherwise leak forever per such call.
      this.executeJs(`(function() {
        var n = ${escapedName};
        var seq = 0;
        var attempts = 0;
        function tryWrap() {
          if (typeof window.bindings === "undefined" || typeof window.bindings[n] !== "function") {
            if (++attempts >= 200) return;
            setTimeout(tryWrap, 10);
            return;
          }
          var orig = window.bindings[n];
          if (orig.__bindTrace) return;
          window.bindings[n] = async function() {
            var id = ++seq;
            var args = Array.prototype.slice.call(arguments);
            console.debug("[binding:call]", n, ":" + id, args);
            try {
              var result = await orig.apply(this, arguments);
              console.debug("[binding:return]", n, ":" + id, result);
              return result;
            } catch (e) {
              console.debug("[binding:error]", n, ":" + id, e);
              throw e;
            }
          };
          window.bindings[n].__bindTrace = true;
        }
        tryWrap();
      })();`);
    }
  };

  BrowserWindowPrototype.unbind = function(name) {
    const windowId = this.windowId;
    const callbacks = windowBindCallbacks.get(windowId);
    if (callbacks) callbacks.delete(name);
    BrowserWindowPrototype[privateDesktopUnbind].call(this, name);
  };

  function alert(message = "Alert") {
    op_desktop_alert("", String(message));
  }

  function confirm(message = "Confirm") {
    return op_desktop_confirm(String(message));
  }

  function prompt(message = "Prompt", defaultValue) {
    return op_desktop_prompt(String(message), defaultValue != null ? String(defaultValue) : null);
  }


  Object.defineProperties(globalThis, {
    alert: internals.core.propWritable(alert),
    confirm: internals.core.propWritable(confirm),
    prompt: internals.core.propWritable(prompt),
    UIEvent: internals.core.propNonEnumerable(UIEvent),
    FocusEvent: internals.core.propNonEnumerable(FocusEvent),
    KeyboardEvent: internals.core.propNonEnumerable(KeyboardEvent),
    MouseEvent: internals.core.propNonEnumerable(MouseEvent),
    WheelEvent: internals.core.propNonEnumerable(WheelEvent),
    MediaQueryList: internals.core.propNonEnumerable(MediaQueryList),
    MediaQueryListEvent: internals.core.propNonEnumerable(MediaQueryListEvent),
  });

  const DockPrototype = Dock.prototype;
  Object.setPrototypeOf(DockPrototype, EventTarget.prototype);

  const docks = new Set();
  const nativeDockConstructor = Dock;
  const OrigDock = function(...args) {
    const instance = new nativeDockConstructor(...args);
    docks.add(instance);
    return instance;
  };
  Object.setPrototypeOf(OrigDock, nativeDockConstructor);
  Object.setPrototypeOf(OrigDock.prototype, nativeDockConstructor.prototype);
  Deno.Dock = OrigDock;

  function dispatchDockMenuClick(id) {
    for (const d of docks) {
      d.dispatchEvent(new CustomEvent("menuclick", { detail: { id } }));
    }
  }
  // Windows jump-list tasks that reached the runtime as launches (the task
  // started the app, or came from before the app set its dock menu): the
  // launch inbox holds them until the first "menuclick" listener (or
  // onmenuclick) on a Dock, then they are clicks like any other.
  let dockMenuClicksSubscribed = false;
  function subscribeDockMenuClicks() {
    if (dockMenuClicksSubscribed) return;
    dockMenuClicksSubscribed = true;
    const pending = op_desktop_subscribe_launch_events("dockmenuclick");
    if (pending.length > 0) {
      // After the current task, as with Deno.desktop's launch events.
      queueMicrotask(() => {
        for (const ev of pending) dispatchDockMenuClick(ev.id);
      });
    }
  }
  const dockAddEventListener = EventTarget.prototype.addEventListener;
  Object.defineProperty(DockPrototype, "addEventListener", {
    value: function addEventListener(type, listener, options) {
      dockAddEventListener.call(this, type, listener, options);
      if (listener != null && String(type) === "menuclick") {
        subscribeDockMenuClicks();
      }
    },
    writable: true,
    configurable: true,
    enumerable: false,
  });
  internals.defineEventHandler(DockPrototype, "menuclick");
  internals.defineEventHandler(DockPrototype, "reopen");
  // Menu read-back (laufey API 59): the native menu's items as the OS holds
  // them now, or null (no such menu, or no read-back here:
  // menuCapabilities().snapshot). Kind 0: the application menu of a window
  // (0: the macOS menu bar as it is now); 1: the Dock menu.
  function menuSnapshot(kind, windowId) {
    const text = op_desktop_menu_snapshot(kind, windowId);
    if (typeof text !== "string") return null;
    try {
      const items = JSON.parse(text);
      return Array.isArray(items) ? items : null;
    } catch {
      return null;
    }
  }
  DockPrototype.getMenu = function getMenu() {
    return menuSnapshot(1, 0);
  };
  BrowserWindowPrototype.getApplicationMenu = function getApplicationMenu() {
    return this.isClosed() ? null : menuSnapshot(0, this.windowId);
  };

  const dock = new OrigDock();
  Object.defineProperty(Deno, "dock", internals.core.propReadOnly(dock));

  // Deno.desktop: app-level launch events. Deep links and files the OS hands
  // the running app ("openurl", "openfile"), launches forwarded by a second
  // instance ("secondinstance"), and the links and files the app was
  // launched with (launchUrls / launchFiles). The runtime buffers each kind
  // until the first listener for it is added (see DesktopLaunchInbox), so a
  // link that arrives while the app is still starting is not lost.
  const desktop = new EventTarget();
  const LAUNCH_EVENT_TYPES = [
    "openurl",
    "openfile",
    "secondinstance",
    "notificationresponse",
  ];
  // A notification response's data: the JSON text new Notification() /
  // schedule() stored, parsed back (undefined if there was none).
  function notificationResponseDetail(ev) {
    let data;
    if (typeof ev.data === "string") {
      try {
        data = JSON.parse(ev.data);
      } catch {
        data = ev.data;
      }
    }
    return {
      tag: ev.tag,
      action: ev.action ?? null,
      data,
      launch: ev.launch,
    };
  }
  const subscribedLaunchEvents = new Set();
  function dispatchLaunchEvent(ev) {
    switch (ev.kind) {
      case "openUrl":
        desktop.dispatchEvent(new CustomEvent("openurl", {
          detail: { url: ev.url },
        }));
        break;
      case "openFile":
        desktop.dispatchEvent(new CustomEvent("openfile", {
          detail: { path: ev.path },
        }));
        break;
      case "notificationResponse":
        desktop.dispatchEvent(new CustomEvent("notificationresponse", {
          detail: notificationResponseDetail(ev),
        }));
        break;
      case "secondInstance":
        desktop.dispatchEvent(new CustomEvent("secondinstance", {
          detail: {
            args: ev.args,
            cwd: ev.cwd,
            urls: ev.urls,
            files: ev.files,
          },
        }));
        break;
    }
  }
  function subscribeLaunchEvents(type) {
    if (
      !LAUNCH_EVENT_TYPES.includes(type) || subscribedLaunchEvents.has(type)
    ) {
      return;
    }
    subscribedLaunchEvents.add(type);
    const pending = op_desktop_subscribe_launch_events(type);
    if (pending.length > 0) {
      // After the current task, so every listener added alongside this one
      // (and an `on…` handler set next to it) sees the buffered events.
      queueMicrotask(() => {
        for (const ev of pending) dispatchLaunchEvent(ev);
      });
    }
  }
  const eventTargetAddEventListener = EventTarget.prototype.addEventListener;
  Object.defineProperty(desktop, "addEventListener", {
    value: function addEventListener(type, listener, options) {
      eventTargetAddEventListener.call(this, type, listener, options);
      if (listener != null) subscribeLaunchEvents(String(type));
    },
    writable: true,
    configurable: true,
    enumerable: false,
  });
  for (const type of LAUNCH_EVENT_TYPES) {
    internals.defineEventHandler(desktop, type);
  }
  let launchTargets = null;
  function getLaunchTargets() {
    if (launchTargets === null) {
      const { urls, files, notifications } = op_desktop_take_launch_targets();
      launchTargets = {
        urls: Object.freeze(urls),
        files: Object.freeze(files),
        notifications: Object.freeze(
          notifications.map((ev) =>
            Object.freeze(notificationResponseDetail(ev))
          ),
        ),
      };
    }
    return launchTargets;
  }
  Object.defineProperties(desktop, {
    launchUrls: {
      get() { return getLaunchTargets().urls; },
      configurable: true,
      enumerable: true,
    },
    launchFiles: {
      get() { return getLaunchTargets().files; },
      configurable: true,
      enumerable: true,
    },
    // Clicks on the app's notifications that arrived before it listened for
    // "notificationresponse": the click that launched it (laufey API 41).
    launchNotificationResponses: {
      get() { return getLaunchTargets().notifications; },
      configurable: true,
      enumerable: true,
    },
    // A browser app (desktop.app.browser): http / https links arrive like
    // deep links ("openurl", launchUrls, "secondinstance"). Read live: it
    // never takes the launch snapshot.
    browserLinks: {
      get() { return op_desktop_browser_links(); },
      configurable: true,
      enumerable: true,
    },
  });
  // Who handles the app's deep-link schemes, and registering the app as
  // their handler (the runtime also registers unowned ones at startup).
  // Only schemes declared in desktop.app.deepLinks are accepted.
  Object.defineProperties(desktop, {
    getSchemeOwner: {
      value: function getSchemeOwner(scheme) {
        return op_desktop_get_scheme_owner(String(scheme));
      },
      writable: true,
      configurable: true,
      enumerable: false,
    },
    registerScheme: {
      value: function registerScheme(scheme, options = undefined) {
        // Only a literal `true` takes a scheme over from another app.
        const force = options != null && options.force === true;
        return op_desktop_register_scheme(String(scheme), force);
      },
      writable: true,
      configurable: true,
      enumerable: false,
    },
  });
  // Native passkeys (WebAuthn through the OS platform authenticator), in the
  // @clerk/electron-passkeys wire format: JSON options in, a JSON envelope
  // out. A thin pass-through, so a preload can expose it unchanged as
  // window.__clerk_internal_electron_passkeys.
  function passkeyWindowId(options) {
    const target = options == null ? undefined : options.window;
    if (target === undefined || target === null) return 0; // focused window
    if (typeof target === "number") {
      if (!Number.isInteger(target) || target < 0 || target > 0x7fffffff) {
        throw new TypeError(
          "options.window must be a window id (an integer, 0 to 2^31 - 1)",
        );
      }
      return target;
    }
    if (Object.prototype.isPrototypeOf.call(BrowserWindowPrototype, target)) {
      return target.windowId;
    }
    throw new TypeError("options.window must be a BrowserWindow or a window id");
  }
  async function passkeyRequest(create, optionsJson, options) {
    if (typeof optionsJson !== "string") {
      throw new TypeError("optionsJson must be a string (JSON)");
    }
    return await op_desktop_passkey_request(
      create,
      passkeyWindowId(options),
      optionsJson,
    );
  }
  const passkeys = Object.freeze({
    capabilities: function capabilities() {
      return op_desktop_passkey_capabilities();
    },
    create: function create(optionsJson, options = undefined) {
      return passkeyRequest(true, optionsJson, options);
    },
    get: function get(optionsJson, options = undefined) {
      return passkeyRequest(false, optionsJson, options);
    },
  });
  Object.defineProperty(desktop, "passkeys", {
    value: passkeys,
    writable: false,
    configurable: true,
    enumerable: true,
  });

  // The app as the WebAuthn provider of its web views and window pages
  // (laufey API 63): each ceremony a page starts, after the backend's own
  // browser checks (the document's origin from the engine, a secure
  // context, the RP ID against it and the Public Suffix List, the
  // clientDataJSON the backend built), reaches the handler
  // setWebAuthnProvider() installed as laufey's request document (parsed,
  // plus an AbortSignal), and the handler's answer goes back once. Anything
  // but a usable answer (a throw, a rejection, a value of another shape, a
  // handler replaced or removed while it was pending) is NotAllowedError,
  // WebAuthn's own refusal. A ceremony the page ends first (an abort, a
  // navigation, the view closing, the timeout) aborts the request's
  // `signal`, and a late answer is dropped. The document is never logged:
  // it carries the page's challenge and client data.
  const WEBAUTHN_NOT_ALLOWED = '{"type":"error","name":"NotAllowedError"}';
  let webAuthnHandler = null;
  // Pending ceremonies: laufey's id -> the AbortController of the request
  // the handler got. An entry is what makes an answer current.
  const pendingWebAuthn = new Map();
  // laufey's response document for what the handler returned, or null for
  // anything it doesn't take.
  function webAuthnResponseJson(value) {
    if (value === null || typeof value !== "object") return null;
    switch (value.type) {
      case "credential": {
        const credential = value.credential;
        if (credential === null || typeof credential !== "object") {
          return null;
        }
        return JSON.stringify({ type: "credential", credential });
      }
      case "error": {
        if (typeof value.name !== "string") return null;
        const out = { type: "error", name: value.name };
        if (value.message !== undefined) {
          if (typeof value.message !== "string") return null;
          out.message = value.message;
        }
        return JSON.stringify(out);
      }
      case "fallthrough":
        return '{"type":"fallthrough"}';
      default:
        return null;
    }
  }
  function failPendingWebAuthn() {
    for (const [id, controller] of pendingWebAuthn) {
      op_desktop_webauthn_provider_respond(id, WEBAUTHN_NOT_ALLOWED);
      controller.abort(
        new DOMException("the WebAuthn provider was replaced", "AbortError"),
      );
    }
    pendingWebAuthn.clear();
  }
  async function runWebAuthnHandler(handler, request, id, controller) {
    let json = null;
    try {
      json = webAuthnResponseJson(await handler(request));
    } catch {
      // A throw, a rejection, or a credential JSON can't serialize: refused.
    }
    // Cancelled meanwhile, or answered when the handler was replaced.
    if (pendingWebAuthn.get(id) !== controller) return;
    pendingWebAuthn.delete(id);
    op_desktop_webauthn_provider_respond(id, json ?? WEBAUTHN_NOT_ALLOWED);
  }
  function dispatchWebAuthnRequest(ev) {
    const handler = webAuthnHandler;
    let request = null;
    if (handler !== null) {
      try {
        request = JSON.parse(ev.json);
      } catch {
        request = null;
      }
    }
    if (request === null || typeof request !== "object") {
      op_desktop_webauthn_provider_respond(ev.requestId, WEBAUTHN_NOT_ALLOWED);
      return;
    }
    const controller = new AbortController();
    request.signal = controller.signal;
    pendingWebAuthn.set(ev.requestId, controller);
    runWebAuthnHandler(handler, request, ev.requestId, controller);
  }
  function dispatchWebAuthnCancel(ev) {
    const controller = pendingWebAuthn.get(ev.requestId);
    if (controller === undefined) return;
    pendingWebAuthn.delete(ev.requestId);
    controller.abort(new DOMException("the ceremony ended", "AbortError"));
  }
  function setWebAuthnProvider(handler, options = undefined) {
    if (handler !== null && typeof handler !== "function") {
      throw new TypeError("handler must be a function or null");
    }
    if (
      options !== undefined && (options === null || typeof options !== "object")
    ) {
      throw new TypeError("options must be an object");
    }
    const platform = options?.platform ?? false;
    const conditional = options?.conditional ?? false;
    if (typeof platform !== "boolean" || typeof conditional !== "boolean") {
      throw new TypeError(
        "options.platform and options.conditional must be booleans",
      );
    }
    // The ceremonies the old handler holds are its: refused before the new
    // one (or none) sees anything.
    failPendingWebAuthn();
    webAuthnHandler = handler;
    return op_desktop_set_webauthn_provider(
      handler !== null,
      platform,
      conditional,
    );
  }
  Object.defineProperty(desktop, "setWebAuthnProvider", {
    value: setWebAuthnProvider,
    writable: true,
    configurable: true,
    enumerable: true,
  });

  // The platform authenticator (laufey API 64): the OS verifying the user
  // and ECDSA P-256 keys the OS holds (the Secure Enclave / Keychain, the
  // TPM / NCrypt, the Secret Service), for an app that is the authenticator
  // behind its WebAuthn provider. Key documents are laufey's JSON with
  // unpadded base64url binary members (publicKey, cosePublicKey), passed
  // through; a signature comes back as bytes. Each call runs off the
  // JavaScript thread, and a status becomes a typed error: NotFound,
  // AlreadyExists, NotSupported (the facility can't answer, with why, or no
  // platform authenticator), an AbortError (the user didn't verify) or an
  // Error (the OS call failed).
  const AUTHENTICATOR_KEY_TAG = /^[A-Za-z0-9._-]{1,128}$/;
  const AUTHENTICATOR_KEY_MAX_SIGN_BYTES = 65536;
  function base64UrlEncode(bytes) {
    let binary = "";
    for (let i = 0; i < bytes.length; i += 0x8000) {
      binary += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    }
    return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(
      /=+$/,
      "",
    );
  }
  function base64UrlDecode(text) {
    const binary = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < bytes.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  }
  function authenticatorKeyTag(tag) {
    if (typeof tag !== "string" || !AUTHENTICATOR_KEY_TAG.test(tag)) {
      throw new TypeError(
        "tag must be 1 to 128 characters of A-Z, a-z, 0-9, '.', '_' and '-'",
      );
    }
    return tag;
  }
  function authenticatorOptions(options) {
    if (options === undefined) return {};
    if (options === null || typeof options !== "object") {
      throw new TypeError("options must be an object");
    }
    return options;
  }
  function authenticatorFlag(value, name) {
    if (value === undefined) return false;
    if (typeof value !== "boolean") {
      throw new TypeError(`${name} must be a boolean`);
    }
    return value;
  }
  function authenticatorPrompt(value, required) {
    if (value === undefined && !required) return "";
    if (typeof value !== "string" || (required && value === "")) {
      throw new TypeError(
        required ? "prompt must be a non-empty string" : "prompt must be a string",
      );
    }
    return value;
  }
  function authenticatorPolkitAction(value) {
    if (value === undefined) return undefined;
    if (typeof value !== "string") {
      throw new TypeError("polkitAction must be a string");
    }
    return value;
  }
  function authenticatorTimeout(value) {
    if (value === undefined) return 0;
    if (
      typeof value !== "number" || !Number.isInteger(value) || value < 0 ||
      value > 0x7fffffff
    ) {
      throw new TypeError(
        "timeoutMs must be a non-negative integer of milliseconds",
      );
    }
    return value;
  }
  function authenticatorWindowId(value) {
    if (value === undefined || value === null) return 0; // the app's foreground window
    if (
      typeof value !== "number" || !Number.isInteger(value) || value < 0 ||
      value > 0x7fffffff
    ) {
      throw new TypeError("windowId must be a window id (an integer, 0 to 2^31 - 1)");
    }
    return value;
  }
  async function authenticatorKeyCall(request) {
    const r = await op_desktop_authenticator_key(request);
    switch (r.status) {
      case "ok":
        return r.value;
      case "notFound":
        throw new Deno.errors.NotFound(r.reason ?? "no key with this tag");
      case "exists":
        throw new Deno.errors.AlreadyExists(
          r.reason ?? "a key with this tag exists",
        );
      case "unavailable":
        throw new Deno.errors.NotSupported(
          r.reason ?? "the OS key facility can't answer",
        );
      case "cancelled":
        throw new DOMException(
          r.reason ?? "the user did not verify",
          "AbortError",
        );
      case "failed":
        throw new Error(r.reason ?? "the key call failed");
      default:
        throw new Deno.errors.NotSupported(
          "this backend has no platform authenticator",
        );
    }
  }
  const authenticatorKeys = Object.freeze({
    async create(tag, options = undefined) {
      const o = authenticatorOptions(options);
      return JSON.parse(
        await authenticatorKeyCall({
          op: "create",
          tag: authenticatorKeyTag(tag),
          requireUserVerification: authenticatorFlag(
            o.requireUserVerification,
            "options.requireUserVerification",
          ),
          hardwareOnly: authenticatorFlag(o.hardwareOnly, "options.hardwareOnly"),
        }),
      );
    },
    async sign(tag, data, options = undefined) {
      const o = authenticatorOptions(options);
      if (!(data instanceof Uint8Array)) {
        throw new TypeError("data must be a Uint8Array");
      }
      if (data.length === 0 || data.length > AUTHENTICATOR_KEY_MAX_SIGN_BYTES) {
        throw new TypeError("data must be 1 to 65536 bytes");
      }
      const format = o.format ?? "der";
      if (format !== "der" && format !== "raw") {
        throw new TypeError('options.format must be "der" or "raw"');
      }
      const signature = await authenticatorKeyCall({
        op: "sign",
        tag: authenticatorKeyTag(tag),
        data: base64UrlEncode(data),
        format,
        prompt: authenticatorPrompt(o.prompt, false),
        polkitAction: authenticatorPolkitAction(o.polkitAction),
        timeoutMs: authenticatorTimeout(o.timeoutMs),
        windowId: authenticatorWindowId(o.windowId),
      });
      return base64UrlDecode(signature);
    },
    async get(tag) {
      return JSON.parse(
        await authenticatorKeyCall({ op: "get", tag: authenticatorKeyTag(tag) }),
      );
    },
    async delete(tag) {
      await authenticatorKeyCall({ op: "delete", tag: authenticatorKeyTag(tag) });
    },
    async list(prefix = undefined) {
      if (prefix !== undefined && typeof prefix !== "string") {
        throw new TypeError("prefix must be a string");
      }
      return JSON.parse(
        await authenticatorKeyCall({ op: "list", prefix: prefix ?? "" }),
      );
    },
  });
  const authenticator = Object.freeze({
    capabilities() {
      return op_desktop_authenticator_capabilities();
    },
    // { result, reason? }: the reason (the OS's or laufey's) only when the
    // user wasn't verified and one was given.
    async verifyUser(options) {
      const o = authenticatorOptions(options);
      return await op_desktop_authenticator_verify_user(
        authenticatorWindowId(o.windowId),
        authenticatorPrompt(o.prompt, true),
        authenticatorPolkitAction(o.polkitAction) ?? "",
        authenticatorTimeout(o.timeoutMs),
      );
    },
    keys: authenticatorKeys,
  });
  Object.defineProperty(desktop, "authenticator", {
    value: authenticator,
    writable: false,
    configurable: true,
    enumerable: true,
  });

  // Clearing a web view partition's browsing data (laufey API 65,
  // webview_clear_data): live views or not, from `since` on; the views keep
  // their pages (a reload sees the cleared state). Resolves with the kinds
  // the engine left as they are and why; rejects with a WebViewError
  // ("invalid", "unsupported": no web views here, "failed").
  const CLEAR_DATA_KINDS = [
    "cookies",
    "cache",
    "storage",
    "serviceWorkers",
    "history",
    "passwords",
  ];
  async function clearBrowsingData(options = undefined) {
    if (
      options !== undefined && (options === null || typeof options !== "object")
    ) {
      throw webViewInvalid("options must be an object");
    }
    const request = { kinds: [...CLEAR_DATA_KINDS], sinceMs: 0 };
    const partition = options?.partition;
    if (partition !== undefined) {
      if (typeof partition !== "string" || !WEBVIEW_PARTITION.test(partition)) {
        throw webViewInvalid(
          "options.partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
        );
      }
      request.partition = partition;
    }
    const kinds = options?.kinds ?? "all";
    if (kinds !== "all") {
      if (
        !Array.isArray(kinds) || kinds.length === 0 ||
        !kinds.every((k) => CLEAR_DATA_KINDS.includes(k))
      ) {
        throw webViewInvalid(
          `options.kinds must be "all" or a non-empty array of ${
            CLEAR_DATA_KINDS.map((k) => JSON.stringify(k)).join(", ")
          }`,
        );
      }
      request.kinds = [...new Set(kinds)];
    }
    const since = options?.since;
    if (since !== undefined) {
      const ms = since instanceof Date ? since.getTime() : since;
      if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) {
        throw webViewInvalid(
          "options.since must be a Date or milliseconds since the UNIX epoch, not before it",
        );
      }
      request.sinceMs = Math.trunc(ms);
    }
    const outcome = await op_desktop_webview_clear_data(request);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    const result = { unsupported: outcome.unsupported };
    if (outcome.reason != null) result.reason = outcome.reason;
    return result;
  }
  Object.defineProperty(desktop, "clearBrowsingData", {
    value: clearBrowsingData,
    writable: true,
    configurable: true,
    enumerable: true,
  });

  // Per-partition privacy controls: 3rd-party cookie blocking and Global
  // Privacy Control (laufey API 69, webview_set_privacy_policy).
  async function setWebViewPrivacyPolicy(options) {
    if (options === null || typeof options !== "object") {
      throw webViewInvalid("options must be an object");
    }
    const request = {};
    if (options.partition !== undefined) {
      if (
        typeof options.partition !== "string" ||
        !WEBVIEW_PARTITION.test(options.partition)
      ) {
        throw webViewInvalid(
          "options.partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
        );
      }
      request.partition = options.partition;
    }
    if (options.blockThirdPartyCookies !== undefined) {
      if (typeof options.blockThirdPartyCookies !== "boolean") {
        throw webViewInvalid(
          "options.blockThirdPartyCookies must be a boolean",
        );
      }
      request.blockThirdPartyCookies = options.blockThirdPartyCookies;
    }
    if (options.globalPrivacyControl !== undefined) {
      if (typeof options.globalPrivacyControl !== "boolean") {
        throw webViewInvalid(
          "options.globalPrivacyControl must be a boolean",
        );
      }
      request.globalPrivacyControl = options.globalPrivacyControl;
    }
    const outcome = await op_desktop_webview_set_privacy_policy(request);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
  }
  Object.defineProperty(desktop, "setWebViewPrivacyPolicy", {
    value: setWebViewPrivacyPolicy,
    writable: true,
    configurable: true,
    enumerable: true,
  });

  // Wave 4 (laufey API 71): per-partition browser extensions.
  async function loadWebViewExtension(partition, path) {
    if (typeof path !== "string" || path.length === 0) {
      throw webViewInvalid("path must be a non-empty string");
    }
    const part = partition == null || partition === "" ? null : String(partition);
    const outcome = await op_desktop_webview_extension_load(part, path);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    return JSON.parse(outcome.value);
  }
  async function listWebViewExtensions(partition = null) {
    const part = partition == null || partition === "" ? null : String(partition);
    const outcome = await op_desktop_webview_extension_list(part);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    return JSON.parse(outcome.value);
  }
  async function setWebViewExtensionEnabled(partition, id, enabled) {
    if (typeof id !== "string" || id.length === 0) {
      throw webViewInvalid("id must be a non-empty string");
    }
    if (typeof enabled !== "boolean") {
      throw webViewInvalid("enabled must be a boolean");
    }
    const part = partition == null || partition === "" ? null : String(partition);
    const outcome = await op_desktop_webview_extension_set_enabled(
      part,
      id,
      enabled,
    );
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
  }
  async function removeWebViewExtension(partition, id) {
    if (typeof id !== "string" || id.length === 0) {
      throw webViewInvalid("id must be a non-empty string");
    }
    const part = partition == null || partition === "" ? null : String(partition);
    const outcome = await op_desktop_webview_extension_remove(part, id);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
  }
  function openWebViewExtensionPopup(partition, id, viewId) {
    if (typeof id !== "string" || id.length === 0) {
      throw webViewInvalid("id must be a non-empty string");
    }
    if (!Number.isInteger(viewId) || viewId <= 0) {
      throw webViewInvalid("viewId must be a positive integer");
    }
    const part = partition == null || partition === "" ? null : String(partition);
    const outcome = op_desktop_webview_extension_open_popup(part, id, viewId);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
  }
  function respondWebViewExtensionPermission(requestId, allow) {
    if (!Number.isInteger(requestId) || requestId <= 0) {
      throw webViewInvalid("requestId must be a positive integer");
    }
    if (typeof allow !== "boolean") {
      throw webViewInvalid("allow must be a boolean");
    }
    const outcome = op_desktop_webview_extension_respond_permission(
      requestId,
      allow,
    );
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
  }
  // API 72: per-partition cookie inspection and deletion.
  async function listWebViewCookies(partition = null, domain = undefined) {
    if (domain !== undefined && typeof domain !== "string") {
      throw webViewInvalid("domain must be a string");
    }
    const part = partition == null || partition === ""
      ? null
      : String(partition);
    const dom = domain == null || domain === "" ? null : domain;
    const outcome = await op_desktop_webview_list_cookies(part, dom);
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    return JSON.parse(outcome.value);
  }
  async function deleteWebViewCookie(partition, cookie) {
    if (cookie === null || typeof cookie !== "object" || Array.isArray(cookie)) {
      throw webViewInvalid("cookie must be an object with name and domain");
    }
    if (typeof cookie.name !== "string" || cookie.name.length === 0) {
      throw webViewInvalid("cookie.name must be a non-empty string");
    }
    if (typeof cookie.domain !== "string" || cookie.domain.length === 0) {
      throw webViewInvalid("cookie.domain must be a non-empty string");
    }
    if (cookie.path !== undefined && typeof cookie.path !== "string") {
      throw webViewInvalid("cookie.path must be a string");
    }
    const part = partition == null || partition === ""
      ? null
      : String(partition);
    const payload = {
      name: cookie.name,
      domain: cookie.domain,
      ...(cookie.path !== undefined ? { path: cookie.path } : {}),
    };
    const outcome = await op_desktop_webview_delete_cookie(
      part,
      JSON.stringify(payload),
    );
    if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    const parsed = JSON.parse(outcome.value);
    return Number(parsed.deleted ?? 0);
  }
  for (
    const [name, fn] of [
      ["loadWebViewExtension", loadWebViewExtension],
      ["listWebViewExtensions", listWebViewExtensions],
      ["setWebViewExtensionEnabled", setWebViewExtensionEnabled],
      ["removeWebViewExtension", removeWebViewExtension],
      ["openWebViewExtensionPopup", openWebViewExtensionPopup],
      ["respondWebViewExtensionPermission", respondWebViewExtensionPermission],
      ["listWebViewCookies", listWebViewCookies],
      ["deleteWebViewCookie", deleteWebViewCookie],
    ]
  ) {
    Object.defineProperty(desktop, name, {
      value: fn,
      writable: true,
      configurable: true,
      enumerable: true,
    });
  }

  // Native OS speech recognition listeners (laufey API 71).
  const speechRecognitionListeners = new Set();

  // The default web browser (laufey API 65): whether the app handles http
  // and https, and asking to become that handler (macOS confirms with the
  // user, Windows opens Settings > Default apps, Linux runs xdg-settings).
  // Both need unscoped --allow-sys: the ops reject with NotCapable first.
  // The status is laufey's document, passed through.
  const defaultBrowser = Object.freeze({
    async status() {
      const outcome = await op_desktop_default_browser_status();
      const status = JSON.parse(outcome.status);
      if (outcome.result === "failed") {
        throw new Error(
          status?.reason ?? "the OS could not say which browser is the default",
        );
      }
      return status;
    },
    async set() {
      const outcome = await op_desktop_set_default_browser();
      return { result: outcome.result, status: JSON.parse(outcome.status) };
    },
  });
  Object.defineProperty(desktop, "defaultBrowser", {
    value: defaultBrowser,
    writable: false,
    configurable: true,
    enumerable: true,
  });

  // Content blocking (laufey API 66): rule lists in Safari's
  // content-blocker JSON format, compiled and installed under an
  // identifier, then applied to a web view or to every view of a
  // partition. Refusals are WebViewErrors; a list refused because of one
  // rule carries its 0-based `ruleIndex`. Lists live until removed or the
  // process ends. Nothing of a list is ever logged.
  const CONTENT_RULES_MAX_JSON_BYTES = 32 * 1024 * 1024;
  const CONTENT_RULES_MAX_APPLIED = 16;
  const CONTENT_RULES_MAX_ALLOWED_SITES = 1024;
  function contentRulesIdentifier(identifier, name) {
    if (
      typeof identifier !== "string" || !WEBVIEW_PARTITION.test(identifier)
    ) {
      throw webViewInvalid(
        `${name} must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric`,
      );
    }
    return identifier;
  }
  function contentRulesIdentifiers(identifiers, name) {
    if (
      !Array.isArray(identifiers) ||
      identifiers.length > CONTENT_RULES_MAX_APPLIED
    ) {
      throw webViewInvalid(
        `${name} must be an array of at most 16 rule list identifiers`,
      );
    }
    const list = identifiers.map((id) => contentRulesIdentifier(id, name));
    if (new Set(list).size !== list.length) {
      throw webViewInvalid(`${name} lists an identifier twice`);
    }
    return list;
  }
  function contentRulesWebViewId(webviewId) {
    if (
      !Number.isInteger(webviewId) || webviewId <= 0 || webviewId > 0xffffffff
    ) {
      throw webViewInvalid("webviewId must be a web view's id");
    }
    return webviewId;
  }
  function contentRulesFailure(outcome) {
    const error = webViewError(outcome.code, outcome.message);
    if (outcome.ruleIndex != null) error.ruleIndex = outcome.ruleIndex;
    return error;
  }
  const contentRules = Object.freeze({
    async compile(identifier, json) {
      contentRulesIdentifier(identifier, "identifier");
      // At most 32 MiB of UTF-8: the op checks the bytes exactly.
      if (typeof json !== "string" || json.length > CONTENT_RULES_MAX_JSON_BYTES) {
        throw webViewInvalid("json must be a rule list of at most 32 MiB");
      }
      const outcome = await op_desktop_content_rules_compile(identifier, json);
      if (!outcome.ok) throw contentRulesFailure(outcome);
      return { unenforced: outcome.unenforced };
    },
    async remove(identifier) {
      contentRulesIdentifier(identifier, "identifier");
      const outcome = await op_desktop_content_rules_remove(identifier);
      if (!outcome.ok) throw contentRulesFailure(outcome);
    },
    set(webviewId, identifiers) {
      const id = contentRulesWebViewId(webviewId);
      // null: the view follows its partition's lists again.
      const list = identifiers === null
        ? null
        : contentRulesIdentifiers(identifiers, "identifiers");
      const outcome = op_desktop_content_rules_set(id, list);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    },
    setForPartition(partition, identifiers) {
      if (typeof partition !== "string" || !WEBVIEW_PARTITION.test(partition)) {
        throw webViewInvalid(
          "partition must be 1 to 64 characters of [A-Za-z0-9._:-], the first alphanumeric",
        );
      }
      const list = contentRulesIdentifiers(identifiers, "identifiers");
      const outcome = op_desktop_content_rules_set_partition(partition, list);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    },
    allowSites(webviewId, hosts) {
      const id = contentRulesWebViewId(webviewId);
      if (
        !Array.isArray(hosts) || hosts.length > CONTENT_RULES_MAX_ALLOWED_SITES ||
        !hosts.every((h) => typeof h === "string")
      ) {
        throw webViewInvalid("hosts must be an array of at most 1024 host names");
      }
      const outcome = op_desktop_content_rules_allow_sites(id, [...hosts]);
      if (!outcome.ok) throw webViewError(outcome.code, outcome.message);
    },
    blockedCount(webviewId) {
      const count = op_desktop_content_rules_blocked_count(
        contentRulesWebViewId(webviewId),
      );
      return count < 0 ? null : count;
    },
    actions() {
      return op_desktop_content_rule_actions();
    },
  });
  Object.defineProperty(desktop, "contentRules", {
    value: contentRules,
    writable: false,
    configurable: true,
    enumerable: true,
  });

  // The autofill hook (laufey API 67): the app as its pages' password
  // manager. Each event of a page's login forms (found, focused, the key
  // icon or a chooser entry clicked, submitted) reaches the handler
  // setAutofillHandler() installed as laufey's event document, parsed, and
  // what it returns or resolves (an answer object) goes back once through
  // autofill_respond; undefined, a throw, a rejection or a value of another
  // shape is no answer, which the event needs none of. A "submit" takes no
  // answer. An answer laufey refuses as one the event can't take
  // (not_allowed: values in an offer, a fill to anything but a user's
  // click) is reported as an "autofillrefused" event on Deno.desktop. The
  // events the old handler holds are released (answered "none") when it is
  // replaced or removed, and its late answers dropped. No event or answer
  // is ever logged: a "submit" and a "fill" carry the fields' values.
  const AUTOFILL_NONE = '{"kind":"none"}';
  const AUTOFILL_ANSWER_KINDS = ["offer", "fill", "none"];
  let autofillHandler = null;
  // Events waiting for the handler's answer: laufey's id -> the token of
  // the dispatch that owns it. An entry is what makes an answer current.
  const pendingAutofill = new Map();
  function releasePendingAutofill() {
    for (const id of pendingAutofill.keys()) {
      op_desktop_autofill_respond(id, AUTOFILL_NONE);
    }
    pendingAutofill.clear();
  }
  async function runAutofillHandler(handler, event, id, token) {
    let answer;
    try {
      answer = await handler(event);
    } catch {
      return; // a throw or a rejection: no answer
    }
    // A "submit", or answered meanwhile by the handler's replacement.
    if (token === null || pendingAutofill.get(id) !== token) return;
    if (
      answer === null || typeof answer !== "object" ||
      !AUTOFILL_ANSWER_KINDS.includes(answer.kind)
    ) {
      return; // undefined or another shape: no answer
    }
    let json;
    try {
      json = JSON.stringify(answer);
    } catch {
      return;
    }
    pendingAutofill.delete(id);
    const status = op_desktop_autofill_respond(id, json);
    if (status === "not_allowed") {
      desktop.dispatchEvent(new CustomEvent("autofillrefused", {
        detail: { id, kind: event.kind, answer: answer.kind },
      }));
    }
  }
  function dispatchAutofill(ev) {
    const handler = autofillHandler;
    if (handler === null) return; // the event needs no answer
    let event = null;
    try {
      event = JSON.parse(ev.json);
    } catch {
      return;
    }
    if (event === null || typeof event !== "object") return;
    let token = null;
    if (event.kind !== "submit") {
      token = {};
      pendingAutofill.set(ev.eventId, token);
    }
    runAutofillHandler(handler, event, ev.eventId, token);
  }
  function setAutofillHandler(handler) {
    if (handler !== null && typeof handler !== "function") {
      throw new TypeError("handler must be a function or null");
    }
    // The events the old handler holds are its: released before the new
    // one (or none) sees anything.
    releasePendingAutofill();
    autofillHandler = handler;
    return op_desktop_set_autofill_handler(handler !== null);
  }
  Object.defineProperty(desktop, "setAutofillHandler", {
    value: setAutofillHandler,
    writable: true,
    configurable: true,
    enumerable: true,
  });
  Object.defineProperty(desktop, "autofillCapabilities", {
    value: function autofillCapabilities() {
      return op_desktop_autofill_capabilities();
    },
    writable: true,
    configurable: true,
    enumerable: true,
  });

  // FedCM, the browser role (laufey API 68): a page's
  // navigator.credentials.get({ identity }) is carried out by the backend,
  // which makes every request to the identity provider itself, and the app
  // only shows the account chooser. Each request reaches the handler
  // setFedcmHandler() installed as laufey's event document, parsed, plus a
  // respond(answer) function; what the handler returns or resolves (an
  // answer object) goes back through fedcm_respond, and undefined leaves the
  // request waiting for respond(). A throw or a rejection cancels it. An
  // answer laufey refuses (an account it didn't offer, retry on a chooser,
  // another shape) is reported as a "fedcmrefused" event on Deno.desktop and
  // the request still waits, so respond() may answer again. A request the
  // page ended first (an abort, a navigation, the view closing) is a
  // "fedcmcancel" event, and its answers are dropped. The requests the old
  // handler holds are cancelled when it is replaced or removed. No event or
  // answer is ever logged: they carry the user's accounts. Picture and icon
  // URLs are never fetched by the runtime.
  const FEDCM_CANCEL = '{"cancel":true}';
  let fedcmHandler = null;
  // Requests waiting for an answer: laufey's id -> the token of the
  // dispatch that owns it. An entry is what makes an answer current.
  const pendingFedcm = new Map();
  // laufey's answer document for `value`, or null for a value of no shape
  // laufey takes (exactly one of accountId, cancel: true, retry: true).
  function fedcmAnswerJson(value) {
    if (value === null || typeof value !== "object") return null;
    const account = value.accountId !== undefined;
    const cancel = value.cancel === true;
    const retry = value.retry === true;
    if (account + cancel + retry !== 1) return null;
    if (cancel) return FEDCM_CANCEL;
    if (retry) return '{"retry":true}';
    if (typeof value.accountId !== "string") return null;
    const shown = value.disclosureTextShown;
    if (shown !== undefined && typeof shown !== "boolean") return null;
    return JSON.stringify(
      shown === undefined
        ? { accountId: value.accountId }
        : { accountId: value.accountId, disclosureTextShown: shown },
    );
  }
  function answerFedcm(id, kind, token, value) {
    // Answered, cancelled, or held by a replaced handler: dropped.
    if (pendingFedcm.get(id) !== token) return false;
    const json = fedcmAnswerJson(value);
    if (json !== null && op_desktop_fedcm_respond(id, json)) {
      pendingFedcm.delete(id);
      return true;
    }
    // Refused: the request still waits for another answer.
    desktop.dispatchEvent(new CustomEvent("fedcmrefused", {
      detail: { id, kind },
    }));
    return false;
  }
  function cancelPendingFedcm() {
    for (const id of pendingFedcm.keys()) {
      op_desktop_fedcm_respond(id, FEDCM_CANCEL);
    }
    pendingFedcm.clear();
  }
  async function runFedcmHandler(handler, event, id, kind, token) {
    let answer;
    try {
      answer = await handler(event);
    } catch {
      answer = { cancel: true }; // a throw or a rejection cancels
    }
    if (answer === undefined) return; // waits for event.respond()
    answerFedcm(id, kind, token, answer);
  }
  function dispatchFedcmRequest(ev) {
    const handler = fedcmHandler;
    let event = null;
    if (handler !== null) {
      try {
        event = JSON.parse(ev.json);
      } catch {
        event = null;
      }
    }
    if (event === null || typeof event !== "object") {
      op_desktop_fedcm_respond(ev.requestId, FEDCM_CANCEL);
      return;
    }
    const id = ev.requestId;
    const kind = event.kind;
    const token = {};
    pendingFedcm.set(id, token);
    event.respond = (answer) => answerFedcm(id, kind, token, answer);
    runFedcmHandler(handler, event, id, kind, token);
  }
  function dispatchFedcmCancel(ev) {
    if (!pendingFedcm.delete(ev.requestId)) return;
    desktop.dispatchEvent(new CustomEvent("fedcmcancel", {
      detail: { id: ev.requestId },
    }));
  }
  function setFedcmHandler(handler) {
    if (handler !== null && typeof handler !== "function") {
      throw new TypeError("handler must be a function or null");
    }
    // The requests the old handler holds are its: cancelled before the new
    // one (or none) sees anything.
    cancelPendingFedcm();
    fedcmHandler = handler;
    return op_desktop_set_fedcm_handler(handler !== null);
  }
  Object.defineProperty(desktop, "setFedcmHandler", {
    value: setFedcmHandler,
    writable: true,
    configurable: true,
    enumerable: true,
  });
  Object.defineProperty(desktop, "fedcmCapabilities", {
    value: function fedcmCapabilities() {
      return op_desktop_fedcm_capabilities();
    },
    writable: true,
    configurable: true,
    enumerable: true,
  });

  // OS auth sessions (laufey API 42): ASWebAuthenticationSession on macOS,
  // a sign-in that ends at a callback URL with a real "cancelled" when the
  // user closes the sheet. Windows and Linux have none (RFC 8252: the system
  // browser), so start() rejects with code "not_supported" there and the
  // caller falls back. Rejections are AuthSessionErrors with a `code`.
  function authSessionError(code, message) {
    const error = new Error(message);
    error.name = "AuthSessionError";
    error.code = code;
    return error;
  }
  const authSession = Object.freeze({
    capabilities: function capabilities() {
      return op_desktop_auth_session_capabilities();
    },
    start: async function start(options) {
      if (options === null || typeof options !== "object") {
        throw new TypeError("options must be an object");
      }
      if (typeof options.url !== "string") {
        throw new TypeError("options.url must be a string");
      }
      const scheme = options.callbackScheme;
      const callbackUrl = options.callbackUrl;
      if ((scheme === undefined) === (callbackUrl === undefined)) {
        throw new TypeError(
          "pass exactly one of options.callbackScheme and options.callbackUrl",
        );
      }
      const callback = scheme !== undefined ? scheme : callbackUrl;
      if (typeof callback !== "string") {
        throw new TypeError(
          scheme !== undefined
            ? "options.callbackScheme must be a string"
            : "options.callbackUrl must be a string",
        );
      }
      if (
        callbackUrl !== undefined &&
        !callbackUrl.toLowerCase().startsWith("https://")
      ) {
        throw new TypeError("options.callbackUrl must be an https URL");
      }
      if (scheme !== undefined && scheme.includes(":")) {
        throw new TypeError(
          "options.callbackScheme is a scheme name (\"myapp\"), not a URL",
        );
      }
      const ephemeral = options.ephemeral === undefined
        ? false
        : options.ephemeral;
      if (typeof ephemeral !== "boolean") {
        throw new TypeError("options.ephemeral must be a boolean");
      }
      const outcome = await op_desktop_auth_session_start(
        passkeyWindowId(options),
        options.url,
        callback,
        ephemeral,
      );
      if (outcome.ok) return { url: outcome.url };
      throw authSessionError(outcome.code, outcome.message);
    },
    // The app gives up on the running session (the page cancelled, a
    // timeout): its sheet closes and its start() rejects with code
    // "cancelled", once. False when no session is running.
    cancel: function cancel() {
      return op_desktop_auth_session_cancel();
    },
  });
  Object.defineProperty(desktop, "authSession", {
    value: authSession,
    writable: false,
    configurable: true,
    enumerable: true,
  });

  // Run native code on the app's UI thread (laufey API 42): AppKit, Win32
  // and GTK objects belong to it. `fn` is a C function `void* (*)(void*)`:
  // a Deno.UnsafeFnPointer or a pointer value. Full trust, so it needs
  // --allow-ffi. Resolves with the return value as a bigint; rejects once
  // the app is quitting (the function was not called).
  //
  // A Deno.UnsafeCallback is refused: it runs JavaScript, so the UI thread
  // would block until the JavaScript thread ran it, while anything the
  // JavaScript thread does that waits for the UI thread (most window calls)
  // deadlocks the app, and a callback closed before the UI thread got to it
  // aborts the process.
  function nativeFunctionPointer(fn) {
    if (fn !== null && typeof fn === "object") {
      if (fn instanceof Deno.UnsafeCallback) {
        throw new TypeError(
          "runOnMainThread runs native code: a Deno.UnsafeCallback (JavaScript) would make the UI thread wait for the JavaScript thread",
        );
      }
      if (fn instanceof Deno.UnsafeFnPointer) return fn.pointer;
    }
    return fn;
  }
  Object.defineProperty(desktop, "runOnMainThread", {
    value: async function runOnMainThread(fn, context = null) {
      const pointer = nativeFunctionPointer(fn);
      if (pointer === null || pointer === undefined) {
        throw new TypeError(
          "fn must be a Deno.UnsafeFnPointer or a non-null pointer",
        );
      }
      if (context !== null && typeof context !== "object") {
        throw new TypeError("context must be a pointer value or null");
      }
      return BigInt(await op_desktop_run_on_main_thread(pointer, context));
    },
    writable: true,
    configurable: true,
    enumerable: false,
  });

  // Native file dialogs (laufey API 39): the OS's own open / save / folder
  // dialogs, shown on the UI thread without blocking the runtime. Electron's
  // option names; absolute paths out, null when the user cancels; an
  // AbortSignal closes the dialog.
  function dialogArgs(windowOrOptions, maybeOptions) {
    let target = undefined;
    let options = windowOrOptions;
    if (
      windowOrOptions != null &&
      Object.prototype.isPrototypeOf.call(BrowserWindowPrototype, windowOrOptions)
    ) {
      target = windowOrOptions;
      options = maybeOptions;
    }
    if (options === undefined || options === null) options = {};
    if (typeof options !== "object") {
      throw new TypeError("dialog options must be an object");
    }
    let windowId = 0; // an app-level dialog
    const w = target !== undefined ? target : options.window;
    if (w !== undefined && w !== null) {
      if (typeof w === "number") {
        if (!Number.isInteger(w) || w < 0 || w > 0x7fffffff) {
          throw new TypeError(
            "options.window must be a window id (an integer, 0 to 2^31 - 1)",
          );
        }
        windowId = w;
      } else if (Object.prototype.isPrototypeOf.call(BrowserWindowPrototype, w)) {
        windowId = w.windowId;
      } else {
        throw new TypeError(
          "options.window must be a BrowserWindow or a window id",
        );
      }
    }
    const str = (key) => {
      const v = options[key];
      if (v === undefined || v === null) return null;
      if (typeof v !== "string") {
        throw new TypeError(`options.${key} must be a string`);
      }
      return v;
    };
    let filters = [];
    if (options.filters !== undefined && options.filters !== null) {
      if (!Array.isArray(options.filters)) {
        throw new TypeError(
          "options.filters must be an array of { name, extensions }",
        );
      }
      filters = options.filters.map((f, i) => {
        if (
          f == null || typeof f.name !== "string" ||
          !Array.isArray(f.extensions) ||
          !f.extensions.every((e) => typeof e === "string")
        ) {
          throw new TypeError(
            `options.filters[${i}] must be { name: string, extensions: string[] }`,
          );
        }
        return { name: f.name, extensions: [...f.extensions] };
      });
    }
    const signal = options.signal;
    if (signal !== undefined && signal !== null && !(signal instanceof AbortSignal)) {
      throw new TypeError("options.signal must be an AbortSignal");
    }
    return {
      windowId,
      title: str("title"),
      defaultPath: str("defaultPath"),
      buttonLabel: str("buttonLabel"),
      filters,
      properties: options.properties,
      signal: signal ?? null,
    };
  }
  function dialogProperties(properties, allowed) {
    if (properties === undefined || properties === null) return new Set();
    if (!Array.isArray(properties)) {
      throw new TypeError("options.properties must be an array");
    }
    for (const p of properties) {
      if (!allowed.includes(p)) {
        throw new TypeError(`Unknown dialog property: ${p}`);
      }
    }
    return new Set(properties);
  }
  async function runFileDialog(request, signal) {
    if (signal) signal.throwIfAborted();
    const rid = op_desktop_file_dialog_open(request);
    const onAbort = () => op_desktop_file_dialog_cancel(rid);
    if (signal) signal.addEventListener("abort", onAbort, { once: true });
    try {
      const result = await op_desktop_file_dialog_wait(rid);
      if (signal && signal.aborted) throw signal.reason;
      switch (result.status) {
        case "accepted": return result.paths;
        case "cancelled": return null;
        case "busy":
          throw new Deno.errors.Busy("Another file dialog is open");
        default:
          throw new Error("The file dialog could not be shown");
      }
    } finally {
      if (signal) signal.removeEventListener("abort", onAbort);
    }
  }
  const OPEN_DIALOG_PROPERTIES = [
    "openFile",
    "openDirectory",
    "multiSelections",
    "showHiddenFiles",
  ];
  const SAVE_DIALOG_PROPERTIES = ["showHiddenFiles"];
  // Native message boxes (laufey API 54): Electron's showMessageBox options
  // and its `type` names ("none" and "question" show the info icon). Escape
  // presses the `cancelId` button; a box dismissed without one resolves
  // { response: cancelId ?? -1, cancelled: true }. With no window it is
  // app-modal, which works with no window open.
  const MESSAGE_BOX_TYPES = {
    __proto__: null,
    none: "info",
    info: "info",
    question: "info",
    warning: "warning",
    error: "error",
  };
  function messageBoxRequest(windowOrOptions, maybeOptions) {
    let target = undefined;
    let options = windowOrOptions;
    if (
      windowOrOptions != null &&
      Object.prototype.isPrototypeOf.call(BrowserWindowPrototype, windowOrOptions)
    ) {
      target = windowOrOptions;
      options = maybeOptions;
    }
    if (options === null || typeof options !== "object") {
      throw new TypeError("showMessageBox options must be an object");
    }
    // The window (argument or options.window) and title, checked as the file
    // dialogs check them.
    const common = { window: options.window, title: options.title };
    const a = target !== undefined
      ? dialogArgs(target, common)
      : dialogArgs(common);
    if (typeof options.message !== "string" || options.message === "") {
      throw new TypeError("options.message must be a non-empty string");
    }
    let detail = null;
    if (options.detail !== undefined && options.detail !== null) {
      if (typeof options.detail !== "string") {
        throw new TypeError("options.detail must be a string");
      }
      detail = options.detail;
    }
    let kind = "info";
    if (options.type !== undefined && options.type !== null) {
      kind = MESSAGE_BOX_TYPES[options.type];
      if (typeof options.type !== "string" || kind === undefined) {
        throw new TypeError(
          `options.type must be one of ${Object.keys(MESSAGE_BOX_TYPES).join(", ")}`,
        );
      }
    }
    let buttons = [];
    if (options.buttons !== undefined && options.buttons !== null) {
      if (
        !Array.isArray(options.buttons) ||
        !options.buttons.every((b) => typeof b === "string")
      ) {
        throw new TypeError("options.buttons must be an array of strings");
      }
      if (options.buttons.length > 16) {
        throw new TypeError("options.buttons holds at most 16 labels");
      }
      buttons = [...options.buttons];
    }
    const count = Math.max(buttons.length, 1);
    const index = (key) => {
      const v = options[key];
      if (v === undefined || v === null) return null;
      if (!Number.isInteger(v) || v < 0 || v >= count) {
        throw new RangeError(
          `options.${key} must be the index of a button (0 to ${count - 1})`,
        );
      }
      return v;
    };
    return {
      windowId: a.windowId,
      kind,
      title: a.title,
      message: options.message,
      detail,
      buttons,
      defaultId: index("defaultId"),
      cancelId: index("cancelId"),
    };
  }
  const dialog = Object.freeze({
    showOpenDialog: async function showOpenDialog(
      windowOrOptions = undefined,
      maybeOptions = undefined,
    ) {
      const a = dialogArgs(windowOrOptions, maybeOptions);
      const props = dialogProperties(a.properties, OPEN_DIALOG_PROPERTIES);
      return await runFileDialog({
        save: false,
        windowId: a.windowId,
        title: a.title,
        defaultPath: a.defaultPath,
        buttonLabel: a.buttonLabel,
        filters: a.filters,
        files: props.has("openFile"),
        directories: props.has("openDirectory"),
        multiple: props.has("multiSelections"),
        showHidden: props.has("showHiddenFiles"),
      }, a.signal);
    },
    showSaveDialog: async function showSaveDialog(
      windowOrOptions = undefined,
      maybeOptions = undefined,
    ) {
      const a = dialogArgs(windowOrOptions, maybeOptions);
      const props = dialogProperties(a.properties, SAVE_DIALOG_PROPERTIES);
      const paths = await runFileDialog({
        save: true,
        windowId: a.windowId,
        title: a.title,
        defaultPath: a.defaultPath,
        buttonLabel: a.buttonLabel,
        filters: a.filters,
        files: false,
        directories: false,
        multiple: false,
        showHidden: props.has("showHiddenFiles"),
      }, a.signal);
      return paths === null ? null : paths[0];
    },
    showMessageBox: async function showMessageBox(
      windowOrOptions = undefined,
      maybeOptions = undefined,
    ) {
      const request = messageBoxRequest(windowOrOptions, maybeOptions);
      const result = await op_desktop_message_box(request);
      switch (result.status) {
        case "answered":
          return { response: result.response, cancelled: false };
        case "cancelled":
          return { response: request.cancelId ?? -1, cancelled: true };
        default:
          throw new Error("The message box could not be shown");
      }
    },
  });
  Object.defineProperty(desktop, "dialog", {
    value: dialog,
    writable: false,
    configurable: true,
    enumerable: true,
  });

  // The native clipboard (laufey API 39): text, HTML, PNG images, the
  // formats present, and a "change" event. The OS watcher (on macOS a
  // twice-a-second change-count poll) runs only while a "change" listener
  // (or onchange) is set.
  const clipboardKey = Symbol("DesktopClipboard");
  const privateClipboardChanged = Symbol("Deno_privateClipboardChanged");
  class DesktopClipboard extends EventTarget {
    #listeners = []; // { listener, capture, once }
    #watching = false;
    #onchange = null;
    #onchangeWrapper = null;

    constructor(key) {
      if (key !== clipboardKey) throw new TypeError("Illegal constructor");
      super();
    }

    #sync() {
      const on = this.#listeners.length > 0;
      if (on === this.#watching) return;
      // Turning the watcher on needs --allow-sys (it throws NotCapable
      // without it); only a watcher that started counts as on.
      op_desktop_clipboard_watch(on);
      this.#watching = on;
    }

    #forget(listener, capture) {
      this.#listeners = this.#listeners.filter((l) =>
        !(l.listener === listener && l.capture === capture)
      );
    }

    addEventListener(type, listener, options = undefined) {
      super.addEventListener(type, listener, options);
      if (type !== "change" || listener == null) return;
      const capture = typeof options === "boolean"
        ? options
        : !!(options && options.capture);
      const once = typeof options === "object" && options !== null &&
        !!options.once;
      const signal = typeof options === "object" && options !== null
        ? options.signal
        : undefined;
      if (signal && signal.aborted) return;
      if (
        this.#listeners.some((l) =>
          l.listener === listener && l.capture === capture
        )
      ) return;
      this.#listeners.push({ listener, capture, once });
      if (signal) {
        signal.addEventListener("abort", () => {
          this.#forget(listener, capture);
          this.#sync();
        }, { once: true });
      }
      this.#sync();
    }

    removeEventListener(type, listener, options = undefined) {
      super.removeEventListener(type, listener, options);
      if (type !== "change") return;
      const capture = typeof options === "boolean"
        ? options
        : !!(options && options.capture);
      this.#forget(listener, capture);
      this.#sync();
    }

    get onchange() {
      return this.#onchange;
    }

    set onchange(fn) {
      if (this.#onchangeWrapper) {
        this.removeEventListener("change", this.#onchangeWrapper);
        this.#onchangeWrapper = null;
      }
      this.#onchange = typeof fn === "function" ? fn : null;
      if (this.#onchange) {
        const handler = this.#onchange;
        this.#onchangeWrapper = (ev) => handler.call(this, ev);
        this.addEventListener("change", this.#onchangeWrapper);
      }
    }

    [privateClipboardChanged]() {
      this.dispatchEvent(new Event("change"));
      // `once` listeners are gone now.
      if (this.#listeners.some((l) => l.once)) {
        this.#listeners = this.#listeners.filter((l) => !l.once);
        this.#sync();
      }
    }

    capabilities() {
      return op_desktop_clipboard_capabilities();
    }

    async readText() {
      return (await op_desktop_read_clipboard_text()) ?? "";
    }

    async writeText(text) {
      await op_desktop_write_clipboard_text(String(text));
    }

    async readHTML() {
      return (await op_desktop_read_clipboard_html()) ?? "";
    }

    async writeHTML(html, text = undefined) {
      await op_desktop_write_clipboard_html(
        String(html),
        text === undefined || text === null ? null : String(text),
      );
    }

    async readImage() {
      return (await op_desktop_read_clipboard_image()) ?? null;
    }

    async writeImage(png) {
      if (!(png instanceof Uint8Array)) {
        throw new TypeError("writeImage takes PNG bytes (a Uint8Array)");
      }
      await op_desktop_write_clipboard_image(png);
    }

    async availableFormats() {
      return await op_desktop_read_clipboard_formats();
    }
  }
  const desktopClipboard = new DesktopClipboard(clipboardKey);
  Object.defineProperty(desktop, "clipboard", {
    value: desktopClipboard,
    writable: false,
    configurable: true,
    enumerable: true,
  });
  // Global shortcuts (laufey API 40): system-wide shortcuts that reach the
  // app whichever app has the focus. register() resolves with the canonical
  // accelerator ("Ctrl+Shift+K") once the OS bound it (on Wayland, once the
  // user approved it in the desktop's dialog); each press calls the
  // registration's callback with it and fires a "shortcut" event (detail
  // { accelerator }).
  const shortcutsKey = Symbol("DesktopShortcuts");
  const privateShortcutPressed = Symbol("Deno_privateShortcutPressed");
  function shortcutError(status, accelerator) {
    let err;
    switch (status) {
      case "invalid":
        err = new TypeError(`Invalid accelerator: ${accelerator}`);
        break;
      case "conflict":
        err = new Deno.errors.AlreadyExists(
          `${accelerator} is already taken by another application`,
        );
        break;
      case "already_registered":
        err = new Deno.errors.AlreadyExists(
          `${accelerator} is already registered`,
        );
        break;
      case "not_supported":
        err = new Deno.errors.NotSupported(
          "Global shortcuts are not supported here",
        );
        break;
      case "denied":
        err = new Deno.errors.PermissionDenied(
          `The user declined ${accelerator}`,
        );
        break;
      default:
        err = new Error(`${accelerator} could not be registered`);
    }
    err.code = status;
    return err;
  }
  class DesktopShortcuts extends EventTarget {
    #callbacks = new Map(); // canonical accelerator -> callback | null

    constructor(key) {
      if (key !== shortcutsKey) throw new TypeError("Illegal constructor");
      super();
    }

    capabilities() {
      const caps = op_desktop_system_capabilities();
      return {
        globalShortcuts: caps.globalShortcuts,
        userBinds: caps.shortcutsUserBinds,
      };
    }

    canonicalize(accelerator) {
      return op_desktop_canonical_accelerator(String(accelerator)) ?? null;
    }

    async register(accelerator, callback = undefined) {
      accelerator = String(accelerator);
      if (
        callback !== undefined && callback !== null &&
        typeof callback !== "function"
      ) {
        throw new TypeError("callback must be a function");
      }
      const result = await op_desktop_register_shortcut(accelerator);
      if (result.status !== "ok") {
        throw shortcutError(result.status, accelerator);
      }
      this.#callbacks.set(result.accelerator, callback ?? null);
      return result.accelerator;
    }

    unregister(accelerator) {
      accelerator = String(accelerator);
      const canonical = this.canonicalize(accelerator);
      const removed = op_desktop_unregister_shortcut(accelerator);
      if (canonical !== null) this.#callbacks.delete(canonical);
      return removed;
    }

    unregisterAll() {
      op_desktop_unregister_all_shortcuts();
      this.#callbacks.clear();
    }

    isRegistered(accelerator) {
      const canonical = this.canonicalize(accelerator);
      return canonical !== null &&
        op_desktop_list_shortcuts().includes(canonical);
    }

    list() {
      return op_desktop_list_shortcuts();
    }

    [privateShortcutPressed](accelerator) {
      const callback = this.#callbacks.get(accelerator);
      if (callback) {
        try {
          callback(accelerator);
        } catch (err) {
          reportError(err);
        }
      }
      this.dispatchEvent(new CustomEvent("shortcut", {
        detail: { accelerator },
      }));
    }
  }
  const desktopShortcuts = new DesktopShortcuts(shortcutsKey);
  internals.defineEventHandler(desktopShortcuts, "shortcut");

  // Launch at login (laufey API 40): "enabled", "disabled",
  // "requires-approval" (registered, but the user has to allow it in the
  // system settings) or "not-supported".
  const launchAtLogin = Object.freeze({
    get: async function get() {
      return await op_desktop_get_launch_at_login();
    },
    set: async function set(enabled) {
      if (typeof enabled !== "boolean") {
        throw new TypeError("launchAtLogin.set takes a boolean");
      }
      return await op_desktop_set_launch_at_login(enabled);
    },
  });

  // DevTools (laufey API 40). `enabled` is false when the app was launched
  // with DevTools turned off (LAUFEY_INSPECTABLE=0 / "inspectable": false in
  // laufey-launch.json); then nothing opens them.
  BrowserWindowPrototype.toggleDevtools = function(options = undefined) {
    if (this.isDevtoolsOpen()) {
      this.closeDevtools();
    } else {
      this.openDevtools(options);
    }
  };
  function devtoolsTarget(win) {
    if (!(win instanceof BrowserWindow)) {
      throw new TypeError("Expected a BrowserWindow");
    }
    return win;
  }
  const devtools = Object.freeze({
    get enabled() {
      return op_desktop_devtools_enabled(0);
    },
    open(win, options = undefined) {
      devtoolsTarget(win).openDevtools(options);
    },
    close(win) {
      devtoolsTarget(win).closeDevtools();
    },
    toggle(win, options = undefined) {
      devtoolsTarget(win).toggleDevtools(options);
    },
    isOpen(win) {
      return devtoolsTarget(win).isDevtoolsOpen();
    },
  });
  // The OS's secret store (laufey API 47: the Secret Service on Linux, the
  // Keychain on macOS). A
  // store that can't answer (no provider, a locked keyring no one unlocked)
  // rejects with a "SecureStoreUnavailable" error carrying the reason;
  // never a plaintext fallback, and a locked item is never `null`.
  function secretString(value, name) {
    if (typeof value !== "string" || value === "") {
      throw new TypeError(`${name} must be a non-empty string`);
    }
    return value;
  }
  function secretTimeout(options) {
    const t = options?.timeout;
    if (t === undefined) return undefined;
    if (typeof t !== "number" || !(t >= 0) || t > 0xffffffff) {
      throw new TypeError("timeout must be a number of milliseconds");
    }
    return Math.floor(t);
  }
  async function secretCall(request) {
    const r = await op_desktop_secret_request(request);
    switch (r.status) {
      case "ok":
        return r.value;
      case "unavailable": {
        const err = new Error(r.reason ?? "the secure store is unavailable");
        err.name = "SecureStoreUnavailable";
        throw err;
      }
      case "invalid":
        throw new TypeError(r.reason ?? "invalid secure-store arguments");
      default:
        throw new Deno.errors.NotSupported(
          "This runtime has no secure store here (Linux CEF / WebView)",
        );
    }
  }
  const secureStore = Object.freeze({
    get supported() {
      return op_desktop_secret_supported();
    },
    async get(service, account, options = undefined) {
      return await secretCall({
        op: "get",
        service: secretString(service, "service"),
        account: secretString(account, "account"),
        timeoutMs: secretTimeout(options),
      }) ?? null;
    },
    async set(service, account, value, options = undefined) {
      if (typeof value !== "string") {
        throw new TypeError("value must be a string");
      }
      const label = options?.label;
      if (label !== undefined && typeof label !== "string") {
        throw new TypeError("label must be a string");
      }
      await secretCall({
        op: "set",
        service: secretString(service, "service"),
        account: secretString(account, "account"),
        value,
        label,
        timeoutMs: secretTimeout(options),
      });
    },
    async delete(service, account, options = undefined) {
      await secretCall({
        op: "delete",
        service: secretString(service, "service"),
        account: secretString(account, "account"),
        timeoutMs: secretTimeout(options),
      });
    },
  });
  // Aggregate CPU, GPU and memory figures, sampled natively by the runtime.
  // Each sampler keeps its own previous CPU snapshot; sampling needs the
  // baked "systemStats" capability or --allow-sys.
  function systemStatsPerCore(options, name) {
    if (options === undefined) return false;
    if (options === null || typeof options !== "object") {
      throw new TypeError(`${name} must be an object`);
    }
    const perCore = options.perCore;
    if (perCore !== undefined && typeof perCore !== "boolean") {
      throw new TypeError(`${name}.perCore must be a boolean`);
    }
    return perCore === true;
  }
  function createSystemStatsSampler() {
    let rid = op_desktop_system_stats_open();
    const subscriptions = new Set();
    function liveRid() {
      if (rid === null) {
        throw new Deno.errors.BadResource("the sampler is closed");
      }
      return rid;
    }
    return Object.freeze({
      async stats(options = undefined) {
        const perCore = systemStatsPerCore(options, "options");
        return await op_desktop_system_stats(liveRid(), perCore, false);
      },
      onStats(cb, options) {
        if (typeof cb !== "function") {
          throw new TypeError("cb must be a function");
        }
        if (options === null || typeof options !== "object") {
          throw new TypeError("options must be an object");
        }
        const intervalMs = options.intervalMs;
        if (
          typeof intervalMs !== "number" || !Number.isFinite(intervalMs) ||
          intervalMs < 1000
        ) {
          throw new RangeError(
            "intervalMs must be a finite number of milliseconds, at least 1000",
          );
        }
        const perCore = systemStatsPerCore(options, "options");
        const id = liveRid();
        op_desktop_system_stats_check();
        let active = true;
        let pending = false;
        // A tick while the previous sample is still pending is skipped, so
        // callbacks never overlap; while every app window is hidden the op
        // answers null without sampling.
        const tick = async () => {
          if (!active || pending) return;
          pending = true;
          try {
            const stats = await op_desktop_system_stats(id, perCore, true);
            if (active && stats !== null) cb(stats);
          } catch (error) {
            if (active) reportError(error);
          } finally {
            pending = false;
          }
        };
        const timer = setInterval(tick, intervalMs);
        const unsubscribe = () => {
          if (!active) return;
          active = false;
          clearInterval(timer);
          subscriptions.delete(unsubscribe);
        };
        subscriptions.add(unsubscribe);
        return unsubscribe;
      },
      close() {
        if (rid === null) return;
        for (const unsubscribe of [...subscriptions]) unsubscribe();
        const closing = rid;
        rid = null;
        op_desktop_system_stats_close(closing);
      },
    });
  }
  const systemStats = Object.freeze({
    get supported() {
      return op_desktop_system_stats_supported();
    },
    createSampler() {
      return createSystemStatsSampler();
    },
  });
  Object.defineProperties(desktop, {
    systemStats: {
      value: systemStats,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    secureStore: {
      value: secureStore,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    shortcuts: {
      value: desktopShortcuts,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    launchAtLogin: {
      value: launchAtLogin,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    devtools: {
      value: devtools,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    // The scheme bridge sets `x-deno-desktop-frame: main | sub` from the
    // engine's own record of the requesting frame, after dropping a
    // client's copies (laufey API 56).
    marksFrames: {
      value: true,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    // Each Deno.BrowserWindow fires a cancelable "willnavigate" before its
    // navigation guard decides (laufey API 56).
    navigationEvents: {
      value: true,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    // This runtime knows the native tree (laufey API 61):
    // BrowserWindow.nativeTree, its "nativetree" event and
    // windowCapabilities().nativeTree. Whether this backend has one is
    // windowCapabilities().nativeTree.
    nativeTree: {
      value: true,
      writable: false,
      configurable: true,
      enumerable: true,
    },
    // The app's own application menu, owned by no window (laufey API 56):
    // macOS shows it whenever the key window has no menu of its own and
    // with every window closed. Where a menu bar belongs to its window
    // (Windows, Linux) it is set on every window, open now or later. null
    // removes it.
    // The menu bar as the OS shows it now (macOS; elsewhere null: a menu
    // bar belongs to its window, BrowserWindow.getApplicationMenu()).
    getApplicationMenu: {
      value: function getApplicationMenu() {
        return menuSnapshot(0, 0);
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    setApplicationMenu: {
      value: function setApplicationMenu(menu) {
        if (menu !== null && !Array.isArray(menu)) {
          throw new TypeError(
            "setApplicationMenu takes an array of menu items or null",
          );
        }
        if (op_desktop_set_app_menu(menu)) {
          fannedAppMenu = null;
          return;
        }
        fannedAppMenu = menu;
        for (const win of windows.values()) {
          if (win.isClosed()) continue;
          win.setApplicationMenu(menu ?? []);
        }
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
  });

  // Screens, capabilities and the app's lifetime (laufey API 38).
  internals.defineEventHandler(desktop, "displaychanged");
  internals.defineEventHandler(desktop, "platformfeatureschanged");
  internals.defineEventHandler(desktop, "titlebarpreferenceschanged");
  internals.defineEventHandler(desktop, "beforequit");
  // Application-menu clicks for the app (laufey API 55).
  internals.defineEventHandler(desktop, "menuclick");
  // App activation & OS accessibility settings (laufey API 74).
  internals.defineEventHandler(desktop, "activate");
  internals.defineEventHandler(desktop, "deactivate");
  internals.defineEventHandler(desktop, "accessibilitychange");
  let quitOnLastWindowClosed = true;
  let quitOnLastWindowClosedSet = false;
  // The OS is waiting on a session end that a listener held: its quit() can
  // come later (a page asked across the bridge), until laufey's deadline.
  let sessionEndHeld = false;
  // Past laufey's deadline the OS is no longer waiting: an answer would do
  // nothing, and the session end is no reason to report any more.
  function isSessionEndHeld() {
    if (sessionEndHeld && !op_desktop_quit_request_pending()) {
      sessionEndHeld = false;
    }
    return sessionEndHeld;
  }
  function setQuitOnLastWindowClosed(value) {
    quitOnLastWindowClosed = !!value;
    op_desktop_set_quit_on_last_window_closed(quitOnLastWindowClosed);
  }
  Object.defineProperties(desktop, {
    screens: {
      value: function screens() {
        return op_desktop_screens();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    getPrimaryScreen: {
      value: function getPrimaryScreen() {
        const all = op_desktop_screens();
        return all.find((s) => s.isPrimary) ?? all[0] ?? null;
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // What this session provides (laufey API 45): probed, never guessed
    // from the desktop's name, off the JavaScript thread. A promise of a
    // fresh object per call; null outside a desktop app.
    platformFeatures: {
      value: function platformFeatures() {
        return op_desktop_platform_features();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // Opens an http:, https: or mailto: URL in the user's browser or mail
    // program (DENEXT.md item 504): true when the system's opener was
    // started. Needs the run permission for that opener, and works in an
    // app the kernel sandbox holds, where a child process can't open
    // anything outside it.
    openExternal: {
      value: function openExternal(url) {
        return op_desktop_open_external(String(url));
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // How the user set up title bars (laufey API 47), for an app that draws
    // its own: the buttons on each side, the double-click action, the
    // colour scheme. A promise of a fresh object per call; null outside a
    // desktop app.
    titleBarPreferences: {
      value: function titleBarPreferences() {
        return op_desktop_title_bar_preferences();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // The app's on-screen windows as the OS stacks them, front to back, by
    // `windowId` (laufey API 60, DENEXT.md item 463); null where the OS
    // doesn't tell (`windowCapabilities().windowOrder`).
    windowOrder: {
      value: function windowOrder() {
        return op_desktop_window_order();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // The pointer, asked of the OS at each call: it answers outside the
    // app's windows and during a drag, which page events don't. null where
    // the OS doesn't tell (`windowCapabilities().pointer`).
    pointer: {
      value: function pointer() {
        return op_desktop_pointer();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    windowCapabilities: {
      value: function windowCapabilities() {
        return op_desktop_window_capabilities();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // Embedded web views (laufey API 58): whether
    // BrowserWindow.createWebView() works here, the engine, and what its
    // views can do. A fresh object per call.
    webViewCapabilities: {
      value: function webViewCapabilities() {
        return op_desktop_webview_capabilities();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // App activation (laufey API 74): works even with zero windows open.
    isActive: {
      value: function isActive() {
        return op_desktop_is_app_active();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    onActivate: {
      value: function onActivate(listener) {
        if (typeof listener !== "function") {
          throw new TypeError("listener must be a function");
        }
        const wrapped = () => listener();
        desktop.addEventListener("activate", wrapped);
        return () => {
          desktop.removeEventListener("activate", wrapped);
        };
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    onDeactivate: {
      value: function onDeactivate(listener) {
        if (typeof listener !== "function") {
          throw new TypeError("listener must be a function");
        }
        const wrapped = () => listener();
        desktop.addEventListener("deactivate", wrapped);
        return () => {
          desktop.removeEventListener("deactivate", wrapped);
        };
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // OS accessibility settings (laufey API 74).
    getAccessibilitySettings: {
      value: function getAccessibilitySettings() {
        return op_desktop_get_accessibility_settings();
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    onAccessibilityChange: {
      value: function onAccessibilityChange(listener) {
        if (typeof listener !== "function") {
          throw new TypeError("listener must be a function");
        }
        const wrapped = (ev) => listener(ev.detail);
        desktop.addEventListener("accessibilitychange", wrapped);
        return () => {
          desktop.removeEventListener("accessibilitychange", wrapped);
        };
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // Text to speech through the OS engine (laufey API 50):
    // AVSpeechSynthesizer, SAPI, speech-dispatcher. speak() resolves when
    // the utterance ends (also when stop() or a later speak() cut it off)
    // and rejects with Deno.errors.NotSupported where there is no engine.
    speech: {
      value: Object.freeze({
        async speak(text, options = {}) {
          const { outcome, message } = await op_desktop_speak({
            text: String(text ?? ""),
            voice: options?.voice ?? null,
            lang: options?.lang ?? null,
            rate: options?.rate ?? null,
            pitch: options?.pitch ?? null,
            volume: options?.volume ?? null,
          });
          if (outcome === "unsupported") {
            throw new Deno.errors.NotSupported(
              "no text-to-speech engine here",
            );
          }
          if (outcome === "failed") {
            throw new Error(message ?? "speech failed");
          }
        },
        stop() {
          op_desktop_stop_speaking();
        },
        async voices() {
          return JSON.parse(await op_desktop_speech_voices());
        },
      }),
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // Native OS speech recognition (laufey API 71): SFSpeechRecognizer on
    // macOS, WinRT SpeechRecognizer on Windows.
    speechRecognition: {
      value: Object.freeze({
        start(options = {}) {
          const lang = options?.lang != null ? String(options.lang) : null;
          const onDeviceOnly = Boolean(options?.onDeviceOnly);
          const interimResults = options?.interimResults !== false;
          const outcome = op_desktop_speech_recognition_start(
            lang,
            onDeviceOnly,
            interimResults,
          );
          if (!outcome.ok) {
            if (outcome.code === "unsupported") {
              throw new Deno.errors.NotSupported(
                "native speech recognition is not supported on this platform",
              );
            }
            throw new Error(outcome.message ?? "speech recognition failed");
          }
        },
        stop() {
          op_desktop_speech_recognition_stop();
        },
        async locales() {
          return JSON.parse(await op_desktop_speech_recognition_locales());
        },
        onEvent(listener) {
          if (typeof listener !== "function") {
            throw new TypeError("listener must be a function");
          }
          speechRecognitionListeners.add(listener);
          return () => {
            speechRecognitionListeners.delete(listener);
          };
        },
      }),
      writable: true,
      configurable: true,
      enumerable: true,
    },
    quitOnLastWindowClosed: {
      get() { return quitOnLastWindowClosed; },
      set(value) {
        quitOnLastWindowClosedSet = true;
        setQuitOnLastWindowClosed(value);
      },
      configurable: true,
      enumerable: true,
    },
    // Refuses the session end a listener held (laufey API 52): answers the
    // OS's pending request with false, a request the OS may not honour, and
    // returns true. False, with nothing sent, when none is held: a plain quit
    // (never held), one already answered, or one past laufey's deadline.
    cancelQuit: {
      value: function cancelQuit() {
        if (!isSessionEndHeld()) return false;
        sessionEndHeld = false;
        op_desktop_answer_quit_request(false);
        return true;
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
    // Electron's app.quit(): a cancelable "beforequit" on Deno.desktop, then
    // a cancelable "close" on every open window; any preventDefault() aborts
    // (returns false). Otherwise the app shuts down as when its last window
    // closes, and the remaining windows close without another event.
    quit: {
      value: function quit() {
        const beforeQuit = new Event("beforequit", { cancelable: true });
        beforeQuit.reason = isSessionEndHeld() ? "session-end" : "quit";
        desktop.dispatchEvent(beforeQuit);
        if (beforeQuit.defaultPrevented) return false;
        for (const win of windows.values()) {
          if (win.isClosed()) continue;
          const closeEvent = new Event("close", { cancelable: true });
          win.dispatchEvent(closeEvent);
          if (closeEvent.defaultPrevented) return false;
        }
        op_desktop_quit();
        return true;
      },
      writable: true,
      configurable: true,
      enumerable: true,
    },
  });
  Object.defineProperty(Deno, "desktop", internals.core.propReadOnly(desktop));

  const TrayPrototype = Tray.prototype;
  Object.setPrototypeOf(TrayPrototype, EventTarget.prototype);
  const privateDesktopTrayDestroy = Symbol.for(
    "Deno_privateDesktopTrayDestroy",
  );

  const trays = new Map();
  const nativeTrayConstructor = Tray;
  const OrigTray = function(...args) {
    const instance = new nativeTrayConstructor(...args);
    trays.set(instance.trayId, instance);
    // A tray app keeps running with no window, unless it decided otherwise
    // (Deno.desktop.quitOnLastWindowClosed set explicitly).
    if (!quitOnLastWindowClosedSet && quitOnLastWindowClosed) {
      setQuitOnLastWindowClosed(false);
    }
    return instance;
  };
  Object.setPrototypeOf(OrigTray, nativeTrayConstructor);
  Object.setPrototypeOf(OrigTray.prototype, nativeTrayConstructor.prototype);
  Deno.Tray = OrigTray;

  TrayPrototype.destroy = function() {
    trays.delete(this.trayId);
    TrayPrototype[privateDesktopTrayDestroy].call(this);
  };
  TrayPrototype[Symbol.dispose] = function() {
    this.destroy();
  };

  internals.defineEventHandler(TrayPrototype, "click");
  internals.defineEventHandler(TrayPrototype, "dblclick");
  internals.defineEventHandler(TrayPrototype, "menuclick");
  internals.defineEventHandler(TrayPrototype, "contextmenu");
  internals.defineEventHandler(TrayPrototype, "auxclick");
  internals.defineEventHandler(TrayPrototype, "mouseenter");
  internals.defineEventHandler(TrayPrototype, "mouseleave");
  // Which tray events and data this backend delivers (laufey API 50).
  Object.defineProperty(Tray, "capabilities", {
    value: function capabilities() {
      return op_desktop_tray_capabilities();
    },
    writable: true,
    configurable: true,
  });

  // Whether a tray "click" toggles an attached panel: a plain left click.
  // A right click is the menu's, a double click's second half is not another
  // toggle, and a click with a modifier held is the app's own (Ctrl-click for
  // the menu through `popUpMenu()`, say).
  function panelClickToggles(e) {
    if (e?.button && e.button !== "left") return false;
    if (e?.double) return false;
    const m = e?.modifiers;
    if (m && (m.ctrl || m.alt || m.shift || m.meta)) return false;
    return true;
  }

  // The rectangle a tray panel opens at: the icon's bounds, else (Linux,
  // where the tray protocol has no geometry) the point of the click that
  // opened it, else none.
  function panelAnchor(bounds, click) {
    if (bounds) return bounds;
    if (
      click && Number.isFinite(click.x) && Number.isFinite(click.y)
    ) {
      return { x: click.x, y: click.y, width: 1, height: 1 };
    }
    return null;
  }

  // Where a tray panel opens: centred on the icon, below it when the icon
  // is in the upper half of its screen (a menu bar, a top panel), above it
  // when in the lower half (a bottom taskbar), and beside it for a side
  // taskbar; kept inside the work area. Without screens, under the icon.
  function panelPosition(icon, size, screens) {
    const cx = icon.x + icon.width / 2;
    const cy = icon.y + icon.height / 2;
    const screen = (screens ?? []).find((s) =>
      cx >= s.bounds.x && cx < s.bounds.x + s.bounds.width &&
      cy >= s.bounds.y && cy < s.bounds.y + s.bounds.height
    ) ?? (screens ?? []).find((s) => s.isPrimary);
    if (!screen) {
      return {
        x: Math.round(cx - size.width / 2),
        y: Math.round(icon.y + icon.height),
      };
    }
    const b = screen.bounds;
    const wa = screen.workArea;
    let x;
    let y;
    // A side taskbar: the work area starts right of (or ends left of) the
    // icon.
    if (wa.x > icon.x) {
      x = wa.x;
      y = Math.round(cy - size.height / 2);
    } else if (wa.x + wa.width < icon.x + icon.width) {
      x = wa.x + wa.width - size.width;
      y = Math.round(cy - size.height / 2);
    } else {
      x = Math.round(cx - size.width / 2);
      y = cy < b.y + b.height / 2
        ? Math.max(icon.y + icon.height, wa.y)
        : Math.min(icon.y, wa.y + wa.height) - size.height;
    }
    x = Math.max(wa.x, Math.min(x, wa.x + wa.width - size.width));
    y = Math.max(wa.y, Math.min(y, wa.y + wa.height - size.height));
    return { x, y };
  }

  // High-level convenience: wire a frameless, non-activating popover window
  // to this tray icon (the classic menu-bar-app pattern). Built entirely on
  // the primitives — `new BrowserWindow({ frameless, noActivate })`,
  // `tray.getBounds()`, the tray "click" event and the window "blur" event.
  TrayPrototype.attachPanel = function(options) {
    if (typeof options === "string") options = { url: options };
    options = options ?? {};
    const width = options.width ?? 360;
    const height = options.height ?? 480;
    const hideOnBlur = options.hideOnBlur ?? true;
    const positionFn = options.position;
    const tray = this;
    // On Wayland only a layer-shell surface stays on top, out of the
    // taskbar and where it is put (an ordinary window can't be placed and
    // takes focus as it maps): a panel is one wherever the compositor has
    // layer-shell (KDE Plasma, wlroots). It takes the keyboard on demand
    // (a click in it), not never, so its fields work and a click elsewhere
    // blurs it.
    const layerShell =
      Deno.desktop.windowCapabilities?.()?.layerShell === true;

    const window = new Deno.BrowserWindow({
      width,
      height,
      frameless: true,
      noActivate: !layerShell,
      resizable: false,
      // Created hidden (laufey API 50): no frame on screen before the
      // first toggle.
      show: false,
      skipTaskbar: true,
      overlay: layerShell,
    });
    if (options.url != null) window.navigate(options.url);

    let visible = false;
    // Guards the click -> blur -> click toggle race: a tray click on a
    // focused panel blurs it (hiding via the blur handler) *before* the
    // tray "click" fires, which would otherwise immediately re-show it.
    let suppressNextShow = false;
    // Where the click that opens the panel was (screen coordinates).
    let lastClick = null;

    const place = () => {
      const bounds = panelAnchor(tray.getBounds(), lastClick);
      // No bounds and no click position: leave the window at its current
      // position.
      if (!bounds) return;
      const pos = positionFn
        ? positionFn(bounds, { width, height })
        : panelPosition(bounds, { width, height }, Deno.desktop.screens());
      window.setPosition(pos.x, pos.y);
    };

    const show = () => {
      place();
      window.show();
      // Take key focus so the panel is interactive and so losing focus
      // (clicking elsewhere) dismisses it via the blur handler.
      window.focus();
      visible = true;
    };
    const hide = () => {
      window.hide();
      visible = false;
    };
    const toggle = () => {
      if (visible) hide();
      else show();
    };

    const onTrayClick = (e) => {
      if (!panelClickToggles(e)) return;
      // `x` / `y` are null where the OS doesn't say (screenX is 0 then).
      lastClick = e && e.x != null && e.y != null ? { x: e.x, y: e.y } : null;
      if (suppressNextShow) {
        suppressNextShow = false;
        return;
      }
      toggle();
    };
    tray.addEventListener("click", onTrayClick);

    let onBlur = null;
    if (hideOnBlur) {
      onBlur = () => {
        if (!visible) return;
        hide();
        // If this blur was caused by clicking the tray icon, the tray
        // "click" is about to fire — tell it to stay hidden.
        suppressNextShow = true;
        setTimeout(() => {
          suppressNextShow = false;
        }, 250);
      };
      window.addEventListener("blur", onBlur);
    }

    return {
      window,
      get visible() {
        return visible;
      },
      show,
      hide,
      toggle,
      destroy() {
        tray.removeEventListener("click", onTrayClick);
        if (onBlur) window.removeEventListener("blur", onBlur);
        window.close();
      },
    };
  };

  // --- Web Notifications API ---
  //
  // Backend wants raw PNG bytes for the icon while the Web Notifications
  // API specifies icon as a URL string. We synchronously decode `data:`
  // URLs (the only form a sync constructor can resolve without I/O) and
  // ignore other schemes — the URL is still stored verbatim on the
  // instance so `notification.icon` round-trips per spec.
  function decodeDataUrlSync(url) {
    if (typeof url !== "string" || !url.startsWith("data:")) return null;
    const comma = url.indexOf(",");
    if (comma === -1) return null;
    const meta = url.slice(5, comma);
    const isBase64 = meta.endsWith(";base64");
    const payload = url.slice(comma + 1);
    try {
      if (isBase64) {
        const bin = atob(payload);
        const out = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
        return out;
      }
      return new TextEncoder().encode(decodeURIComponent(payload));
    } catch {
      return null;
    }
  }

  const NotificationPrototype = NotificationNative.prototype;
  Object.setPrototypeOf(NotificationPrototype, EventTarget.prototype);

  const notifications = new Map();
  const MAX_LIVE_NOTIFICATIONS = 1024;
  // An action button was clicked (laufey API 41): `action` is the button's
  // `action` (the Web Notifications NotificationEvent.action).
  class NotificationActionEvent extends Event {
    #action = "";
    get action() { return this.#action; }
    constructor(type, init = {}) {
      super(type, init);
      this.#action = String(init.action ?? "");
    }
  }
  // The most action buttons a notification shows (Windows' limit; laufey
  // passes more on macOS and Linux).
  const MAX_NOTIFICATION_ACTIONS = 5;
  function normalizeNotificationActions(actions) {
    if (actions == null) return [];
    const out = [];
    for (const a of actions) {
      if (a == null) continue;
      const action = String(a.action ?? "");
      const title = String(a.title ?? "");
      if (action === "" || title === "") {
        throw new TypeError(
          "a notification action needs an `action` and a `title`",
        );
      }
      out.push({ action, title });
    }
    return out;
  }
  // `data` travels to the OS as JSON text; one that can't be serialized
  // stays on the object only.
  function notificationDataText(data) {
    if (data === undefined || data === null) return undefined;
    try {
      const text = JSON.stringify(data);
      return typeof text === "string" ? text : undefined;
    } catch {
      return undefined;
    }
  }
  // The Web Notifications API constructor is `new Notification(title, options?)`
  // and shows the notification immediately. The native constructor takes
  // a third arg for pre-decoded icon bytes so the icon URL → bytes step
  // happens on the JS side (sync data: URL decoding only).
  const Notification = function Notification(title, options) {
    if (arguments.length < 1) {
      throw new TypeError(
        "Failed to construct 'Notification': 1 argument required, but only 0 present.",
      );
    }
    const t = String(title);
    const opts = options ?? {};
    const iconBytes = decodeDataUrlSync(opts.icon);
    const extra = {
      actions: normalizeNotificationActions(opts.actions),
      data: notificationDataText(opts.data),
    };
    const instance = new NotificationNative(
      t,
      opts,
      iconBytes ?? undefined,
      extra,
    );
    if (instance.notificationId !== 0) {
      notifications.set(instance.notificationId, instance);
      // A notification left in the notification center never sends its
      // close event: keep the newest ones (as the runtime does), not all.
      while (notifications.size > MAX_LIVE_NOTIFICATIONS) {
        notifications.delete(notifications.keys().next().value);
      }
    } else {
      // Backend didn't show it (no support / failure). The native side
      // already emitted a NotificationError event; nothing to track here.
    }
    return instance;
  };
  Object.setPrototypeOf(Notification, NotificationNative);
  Object.setPrototypeOf(Notification.prototype, NotificationPrototype);
  Notification.prototype.constructor = Notification;

  // Cache of the last status the OS reported. `Notification.permission`
  // is a *synchronous* getter per spec, but the underlying laufey call is
  // async (it's serviced on the UI thread). The cache starts at
  // "default" and updates as `requestPermission()` / permissions.query()
  // resolve. We deliberately do NOT do a startup query — that op
  // dispatches into the laufey backend's UI thread, which may not be
  // pumping when DESKTOP_JS first runs; a hung promise there shouldn't
  // be possible to interfere with the event loop below, but the cost
  // of being defensive is also zero (apps generally read `.permission`
  // only after a user-driven request anyway).
  //
  // Web spec maps laufey's "prompt" status (no decision yet) to "default"
  // for `Notification`, and "prompt" for `navigator.permissions`. The
  // laufey "unsupported" status — emitted when the backend or platform
  // has no permission model — surfaces to JS as a thrown error from
  // requestPermission (most honest) and as "denied" from
  // permissions.query (spec doesn't have an "unsupported" state).
  let cachedNotificationPermission = "default";

  function laufeyToNotificationPermission(s) {
    // "prompt" → "default" per the Notifications spec; "unsupported"
    // is handled by the caller (throws on requestPermission).
    switch (s) {
      case "granted": return "granted";
      case "denied": return "denied";
      case "prompt": return "default";
      default: return "default";
    }
  }

  // Wrap every new descriptor mutation in a try/catch. Anything that
  // throws here would otherwise abort DESKTOP_JS execution and prevent
  // the event-loop IIFE at the bottom of this script from registering,
  // which manifests as "nothing works" (no mouse, no keyboard, no
  // alerts). The catch is logged via console.error so a regression is
  // visible but doesn't take the whole desktop runtime down with it.
  try {
    Object.defineProperties(Notification, {
      permission: {
        get() { return cachedNotificationPermission; },
        enumerable: true,
        configurable: true,
      },
      maxActions: {
        get() {
          return op_desktop_notification_capabilities().actions
            ? MAX_NOTIFICATION_ACTIONS
            : 0;
        },
        enumerable: true,
        configurable: true,
      },
      requestPermission: internals.core.propWritable(function requestPermission(
        cb,
      ) {
        // The Web Notifications spec gates `requestPermission` on a
        // transient user activation. The desktop runtime can't observe
        // renderer activations cleanly (the OS-level UN dialog lives
        // outside Chromium's activation tracking), so we don't enforce.
        const promise = (async () => {
          const s = await op_desktop_request_notification_permission(false);
          if (s === "unsupported") {
            // Honest signaling: this OS / backend has no notification
            // permission model. Throw rather than silently returning a
            // misleading "denied" or "granted".
            throw new TypeError(
              "Notification.requestPermission: not supported by this platform/backend",
            );
          }
          const perm = laufeyToNotificationPermission(s);
          cachedNotificationPermission = perm;
          return perm;
        })();
        if (typeof cb === "function") {
          // Deprecated callback form. Per spec, the callback is invoked
          // with the resolved permission *and* the promise still resolves.
          promise.then(
            (perm) => { try { cb(perm); } catch (_) {} },
            () => { try { cb("denied"); } catch (_) {} },
          );
        }
        return promise;
      }),
    });
  } catch (e) {
    console.error("[deno desktop] failed to install Notification permission API:", e);
  }

  internals.defineEventHandler(NotificationPrototype, "show");
  internals.defineEventHandler(NotificationPrototype, "click");
  internals.defineEventHandler(NotificationPrototype, "action");
  internals.defineEventHandler(NotificationPrototype, "close");
  internals.defineEventHandler(NotificationPrototype, "error");

  Object.defineProperty(globalThis, "Notification", {
    value: Notification,
    writable: true,
    enumerable: false,
    configurable: true,
  });

  // Deno.desktop.notifications (laufey API 41): scheduled notifications, the
  // pending list, cancel, capabilities and quiet authorization. A scheduled
  // notification is identified by its tag; its clicks (and any click on a
  // notification no live Notification object owns) arrive as Deno.desktop's
  // "notificationresponse" event, or in launchNotificationResponses for the
  // click that launched the app.
  const notificationsApi = {
    capabilities() {
      return op_desktop_notification_capabilities();
    },
    async schedule(options) {
      if (options == null || typeof options !== "object") {
        throw new TypeError("schedule() needs an options object");
      }
      const at = options.at instanceof Date ? options.at.getTime()
        : Number(options.at);
      if (!Number.isFinite(at)) {
        throw new TypeError("schedule(): `at` must be a Date or a time in ms");
      }
      const tag = options.tag != null ? String(options.tag)
        : crypto.randomUUID();
      const iconBytes = decodeDataUrlSync(options.icon);
      const accepted = op_desktop_schedule_notification({
        title: String(options.title ?? ""),
        body: options.body != null ? String(options.body) : undefined,
        tag,
        at,
        actions: normalizeNotificationActions(options.actions),
        data: notificationDataText(options.data),
        silent: options.silent != null ? Boolean(options.silent) : undefined,
        requireInteraction: options.requireInteraction != null
          ? Boolean(options.requireInteraction)
          : undefined,
      }, iconBytes ?? undefined);
      if (!accepted) {
        throw new Deno.errors.NotSupported(
          "Scheduled notifications are not available here",
        );
      }
      return tag;
    },
    async getScheduled() {
      return notificationList(await op_desktop_list_scheduled_notifications());
    },
    async getDelivered() {
      return notificationList(await op_desktop_list_delivered_notifications());
    },
    removeDelivered(tags = undefined) {
      if (tags === undefined || tags === null) {
        op_desktop_remove_delivered_notifications(null);
        return;
      }
      const list = typeof tags === "string" ? [tags] : Array.from(tags, String);
      if (list.length > 0) op_desktop_remove_delivered_notifications(list);
    },
    cancel(tag) {
      op_desktop_cancel_notification(String(tag));
    },
    async requestPermission(options = undefined) {
      const s = await op_desktop_request_notification_permission(
        Boolean(options?.provisional),
      );
      if (s === "granted") cachedNotificationPermission = "granted";
      else if (s === "denied") cachedNotificationPermission = "denied";
      return s;
    },
  };
  function notificationList(list) {
    return list.map((n) => {
      let data;
      if (typeof n.data === "string") {
        try {
          data = JSON.parse(n.data);
        } catch {
          data = n.data;
        }
      }
      return {
        tag: n.tag,
        title: n.title,
        body: n.body,
        at: new Date(n.at),
        data,
        actions: n.actions,
      };
    });
  }
  // userActivity (laufey API 49): Handoff and Spotlight on macOS.
  const userActivityListeners = [];
  let userActivityLoop = false;
  function startUserActivityLoop() {
    if (userActivityLoop) return;
    userActivityLoop = true;
    (async () => {
      while (true) {
        const p = op_desktop_next_user_activity();
        internals.core.unrefOpPromise(p);
        const json = await p;
        if (json == null) return;
        let activity;
        try {
          activity = JSON.parse(json);
        } catch {
          continue;
        }
        for (const listener of [...userActivityListeners]) {
          try {
            listener(activity);
          } catch (e) {
            reportError(e);
          }
        }
      }
    })();
  }
  const userActivityApi = {
    set(activity) {
      if (activity == null || typeof activity !== "object") {
        throw new TypeError("set() takes an activity object");
      }
      if (typeof activity.type !== "string") {
        throw new TypeError("activity.type must be a reverse-DNS string");
      }
      const body = { type: activity.type };
      if (activity.title != null) body.title = String(activity.title);
      if (activity.url != null) body.url = String(activity.url);
      if (activity.userInfo != null) {
        body.userInfo = {};
        for (const [k, v] of Object.entries(activity.userInfo)) {
          body.userInfo[k] = String(v);
        }
      }
      if (activity.keywords != null) {
        body.keywords = Array.from(activity.keywords, String);
      }
      if (activity.handoff != null) body.handoff = Boolean(activity.handoff);
      if (activity.searchable != null) {
        body.searchable = Boolean(activity.searchable);
      }
      return op_desktop_set_user_activity(JSON.stringify(body));
    },
    clear() {
      return op_desktop_set_user_activity(null);
    },
    onContinue(listener) {
      if (typeof listener !== "function") {
        throw new TypeError("onContinue() takes a function");
      }
      userActivityListeners.push(listener);
      startUserActivityLoop();
      return () => {
        const i = userActivityListeners.indexOf(listener);
        if (i >= 0) userActivityListeners.splice(i, 1);
      };
    },
  };
  Object.defineProperty(desktop, "userActivity", {
    value: Object.freeze(userActivityApi),
    configurable: true,
    enumerable: true,
  });
  Object.defineProperty(desktop, "notifications", {
    value: Object.freeze(notificationsApi),
    configurable: true,
    enumerable: true,
  });
  Object.defineProperty(desktop, "menuCapabilities", {
    value: function menuCapabilities() {
      return op_desktop_menu_capabilities();
    },
    writable: true,
    configurable: true,
    enumerable: false,
  });

  // --- navigator.permissions.query (minimal) ---
  //
  // Spec surface: `navigator.permissions.query({name})` returns a
  // Promise<PermissionStatus> where `PermissionStatus` extends EventTarget
  // and exposes a readonly `state` plus an `onchange` slot. The desktop
  // runtime today only routes `notifications` through laufey; other names
  // resolve to "denied" (Chrome's behavior for unknown / unsupported
  // names — closer to honest than "prompt" for things we can't fulfill).
  //
  // Note: we don't fire `change` events. laufey has no change-notification
  // channel for permissions, and the cached decision only flips when the
  // user goes through System Settings (rare, manual, not worth polling).
  class PermissionStatus extends EventTarget {
    #name;
    #state;
    #onchange = null;
    constructor(name, state) {
      super();
      this.#name = name;
      this.#state = state;
    }
    get name() { return this.#name; }
    get state() { return this.#state; }
    get status() { return this.#state; } // legacy alias kept by some libs
    get onchange() { return this.#onchange; }
    set onchange(v) { this.#onchange = typeof v === "function" ? v : null; }
  }

  function laufeyToPermissionsApiState(s) {
    // Spec maps "prompt" through verbatim; "unsupported" has no spec
    // analog so we return "denied" — query() shouldn't throw, but we
    // shouldn't lie and say "granted" either.
    switch (s) {
      case "granted": return "granted";
      case "denied": return "denied";
      case "prompt": return "prompt";
      default: return "denied";
    }
  }

  const permissionsImpl = {
    async query(descriptor) {
      if (descriptor == null || typeof descriptor !== "object") {
        throw new TypeError(
          "Failed to execute 'query' on 'Permissions': descriptor required",
        );
      }
      const name = String(descriptor.name);
      if (name === "notifications") {
        // No side effects per spec — never call request_*.
        const s = await op_desktop_query_notification_permission();
        // Keep Notification.permission's cache in sync: a permissions.query
        // result is authoritative and lets the synchronous getter report
        // a current value without us needing a second roundtrip.
        if (s !== "unsupported") {
          cachedNotificationPermission = laufeyToNotificationPermission(s);
        }
        return new PermissionStatus(name, laufeyToPermissionsApiState(s));
      }
      // Unknown / unrouted name. Chrome returns "denied" for descriptors
      // it doesn't recognize; mimic that rather than throwing.
      return new PermissionStatus(name, "denied");
    },
  };

  // Plug into globalThis.navigator. The base Deno runtime defines
  // `navigator` without a `permissions` slot — add ours, but don't
  // clobber the object if it's missing entirely (defensive against
  // future-Deno changes). Wrapped: a failure here must not abort the
  // event-loop IIFE below, because that's what drives all input.
  try {
    if (typeof navigator === "object" && navigator != null) {
      Object.defineProperty(navigator, "permissions", {
        value: permissionsImpl,
        writable: true,
        enumerable: true,
        configurable: true,
      });
    }
    Object.defineProperty(globalThis, "PermissionStatus", {
      value: PermissionStatus,
      writable: true,
      enumerable: false,
      configurable: true,
    });
  } catch (e) {
    console.error("[deno desktop] failed to install navigator.permissions:", e);
  }

  // --- navigator.clipboard (text only) ---
  //
  // Spec surface: `navigator.clipboard` is a `Clipboard` (extends EventTarget)
  // exposing async `readText()` / `writeText()`. The ops behind them are
  // genuinely async: laufey's clipboard calls block their calling thread, and
  // on X11/Wayland a read is serviced by whichever app owns the selection, so
  // an unresponsive owner would otherwise freeze the whole runtime behind a
  // Promise that looks like it couldn't. They reject rather than resolve if
  // that owner never answers — `""` is indistinguishable from an empty
  // clipboard, and a resolved `writeText()` has to mean the write happened.
  //
  // The richer `read()` / `write()` (`ClipboardItem` / arbitrary MIME types)
  // aren't backed by laufey, so they're omitted rather than stubbed. Per spec
  // the read/write are gated on the `clipboard-read` / `clipboard-write`
  // permissions, but laufey has no clipboard permission model, so access
  // isn't gated here (mirroring how the desktop Notification surface
  // degrades).
  const webidl = internals.webidl;
  class Clipboard extends EventTarget {
    constructor() {
      super();
      webidl.illegalConstructor();
    }

    async readText() {
      webidl.assertBranded(this, ClipboardPrototype);
      return (await op_desktop_read_clipboard_text()) ?? "";
    }

    async writeText(data) {
      webidl.assertBranded(this, ClipboardPrototype);
      const prefix = "Failed to execute 'writeText' on 'Clipboard'";
      webidl.requiredArguments(arguments.length, 1, prefix);
      data = webidl.converters["DOMString"](data, prefix, "Argument 1");
      await op_desktop_write_clipboard_text(data);
    }
  }
  webidl.configureInterface(Clipboard);
  const ClipboardPrototype = Clipboard.prototype;

  try {
    const clipboard = webidl.createBranded(Clipboard);
    // createBranded skips the constructor, so initialize the EventTarget
    // internal slots explicitly (see ext/web/02_event.js setEventTargetData).
    internals.setEventTargetData(clipboard);

    if (typeof navigator === "object" && navigator != null) {
      // Install as a prototype getter (as in browsers) rather than an own
      // data property, asserting the receiver is a real Navigator.
      const NavigatorPrototype = Object.getPrototypeOf(navigator);
      Object.defineProperty(NavigatorPrototype, "clipboard", {
        get() {
          webidl.assertBranded(this, NavigatorPrototype);
          return clipboard;
        },
        enumerable: true,
        configurable: true,
      });
    }
    Object.defineProperty(globalThis, "Clipboard", {
      value: Clipboard,
      writable: true,
      enumerable: false,
      configurable: true,
    });
  } catch (e) {
    console.error("[deno desktop] failed to install navigator.clipboard:", e);
  }

  // Start polling loops immediately. Use core.unrefOpPromise so these
  // pending ops don't block event loop completion (e.g. the pre-module
  // tick used by HMR, or module evaluation with top-level await).
  const { unrefOpPromise } = internals.core;

  const FILE_DROP_EVENTS = {
    __proto__: null,
    enter: "dragenter",
    over: "dragover",
    leave: "dragleave",
    drop: "drop",
  };

  // Single polling loop for all native desktop events.
  (async () => {
    while (true) {
      try {
        const p = op_desktop_recv_event();
        unrefOpPromise(p);
        const ev = await p;
        if (ev == null) break;
        switch (ev.kind) {
          case "appMenuClick": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(new CustomEvent("menuclick", { detail: { id: ev.id } }));
            break;
          }
          case "applicationMenuClick": {
            // laufey API 55: every application-menu click, for the app,
            // after the window's own "menuclick", whether or not the window
            // that set the menu is still open.
            desktop.dispatchEvent(new CustomEvent("menuclick", {
              detail: { id: ev.id, windowId: ev.windowId },
            }));
            break;
          }
          case "willNavigate": {
            // laufey API 56: synchronous, so the answer follows the
            // listeners at once.
            dispatchWillNavigate(ev);
            break;
          }
          case "webAuthnRequest": {
            // laufey API 63: a ceremony for the app's WebAuthn provider,
            // answered through op_desktop_webauthn_provider_respond once
            // the handler settles (at once when there is none).
            dispatchWebAuthnRequest(ev);
            break;
          }
          case "webAuthnCancel": {
            dispatchWebAuthnCancel(ev);
            break;
          }
          case "autofill": {
            // laufey API 67: an event of a page's login forms for the app's
            // autofill handler, answered at most once through
            // op_desktop_autofill_respond (never without a handler).
            dispatchAutofill(ev);
            break;
          }
          case "fedcmRequest": {
            // laufey API 68: a FedCM request for the app's account chooser,
            // answered through op_desktop_fedcm_respond (cancelled at once
            // when there is no handler).
            dispatchFedcmRequest(ev);
            break;
          }
          case "fedcmCancel": {
            dispatchFedcmCancel(ev);
            break;
          }
          case "speechRecognition": {
            let parsed = null;
            try {
              parsed = JSON.parse(ev.payload);
            } catch {
              break;
            }
            for (const fn of speechRecognitionListeners) {
              try {
                fn(parsed);
              } catch (e) {
                console.error("speechRecognition listener error:", e);
              }
            }
            break;
          }
          case "contextMenuClick": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            contextMenuChoice.set(target, ev.id);
            target.dispatchEvent(new CustomEvent("contextmenuclick", { detail: { id: ev.id } }));
            break;
          }
          case "contextMenuClose": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            contextMenuClosed(target);
            break;
          }
          case "keyboardEvent": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(new KeyboardEvent(ev.type, {
              key: ev.key,
              code: ev.code,
              shiftKey: ev.shift,
              ctrlKey: ev.control,
              altKey: ev.alt,
              metaKey: ev.meta,
              repeat: ev.repeat,
            }));
            break;
          }
          case "bindCall": {
            const callbacks = windowBindCallbacks.get(ev.windowId);
            const binding = callbacks?.get(ev.name);
            const fn_ = binding?.fn;
            if (!fn_) {
              op_desktop_reject_bind_call(ev.callId, "No callback bound for: " + ev.name);
              break;
            }
            // Run async so it doesn't block the event loop
            (async () => {
              try {
                const args = Array.isArray(ev.args) ? ev.args : [];
                if (bindingTrace) {
                  console.debug("[binding:call]", ev.name, ":" + ev.callId, args);
                }
                // The runtime already refused documents the binding doesn't
                // trust; `withCaller` tells the handler which one called.
                const result = binding.withCaller
                  ? await fn_({ origin: ev.origin, windowId: ev.windowId }, ...args)
                  : await fn_(...args);
                if (bindingTrace) {
                  console.debug("[binding:return]", ev.name, ":" + ev.callId, result);
                }
                op_desktop_resolve_bind_call(ev.callId, result ?? null);
              } catch (e) {
                if (bindingTrace) {
                  console.debug("[binding:error]", ev.name, ":" + ev.callId, String(e));
                }
                op_desktop_reject_bind_call(ev.callId, String(e));
              }
            })();
            break;
          }
          case "mouseClick": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            const bit = buttonBit(ev.button);
            let buttons = windowButtons.get(ev.windowId) ?? 0;
            if (ev.state === "pressed") {
              buttons |= bit;
              windowButtons.set(ev.windowId, buttons);
              target.dispatchEvent(new MouseEvent(
                "mousedown",
                mouseInit(target, ev, { buttons, detail: ev.clickCount }),
              ));
            } else {
              buttons &= ~bit;
              windowButtons.set(ev.windowId, buttons);
              const init = mouseInit(target, ev, {
                buttons,
                detail: ev.clickCount,
              });
              target.dispatchEvent(new MouseEvent("mouseup", init));
              if (ev.button === 0) {
                target.dispatchEvent(new MouseEvent("click", init));
                if (ev.clickCount >= 2) {
                  target.dispatchEvent(new MouseEvent("dblclick", init));
                }
              }
            }
            break;
          }
          case "mouseMove": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(new MouseEvent(
              "mousemove",
              mouseInit(target, ev, {
                buttons: windowButtons.get(ev.windowId) ?? 0,
              }),
            ));
            break;
          }
          case "wheel": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(new WheelEvent("wheel", {
              ...mouseInit(target, ev, {
                buttons: windowButtons.get(ev.windowId) ?? 0,
              }),
              deltaX: ev.deltaX,
              deltaY: ev.deltaY,
              deltaMode: ev.deltaMode,
            }));
            break;
          }
          case "cursorEnterLeave": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(new MouseEvent(
              ev.entered ? "mouseenter" : "mouseleave",
              mouseInit(target, ev, {
                buttons: windowButtons.get(ev.windowId) ?? 0,
              }),
            ));
            break;
          }
          case "focusChanged": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(new FocusEvent(ev.focused ? "focus" : "blur"));
            break;
          }
          case "windowResize": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            MediaQueryList.reeval(target);
            target.dispatchEvent(new CustomEvent("resize", {
              detail: { width: ev.width, height: ev.height },
            }));
            break;
          }
          case "windowMove": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            MediaQueryList.reeval(target);
            target.dispatchEvent(new CustomEvent("move", {
              detail: { x: ev.x, y: ev.y },
            }));
            break;
          }
          case "pageLoad": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(new Event("load"));
            break;
          }
          case "closeRequested": {
            // Cancelable: preventDefault() keeps the window open (the app
            // later calls close(), which closes without another event). The
            // runtime closes it if this answer never comes (5 s).
            const target = windows.get(ev.windowId);
            let prevented = false;
            try {
              if (target) {
                const closeEvent = new Event("close", { cancelable: true });
                target.dispatchEvent(closeEvent);
                prevented = closeEvent.defaultPrevented;
              }
            } finally {
              op_desktop_close_reply(ev.windowId, prevented);
            }
            break;
          }
          case "windowState": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            dispatchWindowStateEvents(target, ev.state, ev.previous);
            break;
          }
          case "displayChanged": {
            desktop.dispatchEvent(new Event("displaychanged"));
            break;
          }
          case "titleBarPreferencesChanged": {
            // laufey API 47: read titleBarPreferences() again.
            desktop.dispatchEvent(new Event("titlebarpreferenceschanged"));
            break;
          }
          case "platformFeaturesChanged": {
            // laufey API 45: a tray host appeared or went away; read
            // platformFeatures() again (and create the tray once trayHost
            // is true).
            desktop.dispatchEvent(new Event("platformfeatureschanged"));
            break;
          }
          case "appActivation": {
            // laufey API 74: application active / foreground state changed.
            desktop.dispatchEvent(
              new Event(ev.active ? "activate" : "deactivate"),
            );
            break;
          }
          case "accessibilityChanged": {
            // laufey API 74: OS accessibility settings changed.
            const settings = Object.freeze({
              reduceMotion: Boolean(ev.settings?.reduceMotion),
              highContrast: Boolean(ev.settings?.highContrast),
              invertedColors: Boolean(ev.settings?.invertedColors),
              reduceTransparency: Boolean(ev.settings?.reduceTransparency),
              screenReader: Boolean(ev.settings?.screenReader),
            });
            desktop.dispatchEvent(
              new CustomEvent("accessibilitychange", { detail: settings }),
            );
            break;
          }
          case "quitRequested": {
            // laufey API 52: Cmd+Q, the Dock, a logout. quit() answers yes by
            // quitting. A refused plain quit is over (a listener that decides
            // later quits by itself); a refused session end stays held, since
            // only laufey's deadline or cancelQuit() may end the OS's wait.
            sessionEndHeld = ev.sessionEnd;
            if (!desktop.quit() && !ev.sessionEnd) {
              op_desktop_answer_quit_request(false);
            }
            break;
          }
          case "fileDrop": {
            const target = windows.get(ev.windowId);
            if (!target) break;
            const type = FILE_DROP_EVENTS[ev.phase];
            if (!type) break;
            target.dispatchEvent(new CustomEvent(type, {
              detail: Object.freeze({
                paths: ev.paths == null ? null : Object.freeze([...ev.paths]),
                count: ev.count,
                x: ev.x,
                y: ev.y,
              }),
            }));
            break;
          }
          case "clipboardChange": {
            desktopClipboard[privateClipboardChanged]();
            break;
          }
          case "shortcut": {
            desktopShortcuts[privateShortcutPressed](ev.accelerator);
            break;
          }
          case "runtimeError": {
            dispatchEvent(new ErrorEvent("error", {
              message: ev.message,
              error: new Error(ev.message),
            }));
            break;
          }
          case "dockMenuClick": {
            dispatchDockMenuClick(ev.id);
            break;
          }
          case "dockReopen": {
            for (const d of docks) {
              d.dispatchEvent(new CustomEvent("reopen", {
                detail: { hasVisibleWindows: ev.hasVisibleWindows },
              }));
            }
            break;
          }
          case "openUrl":
          case "openFile":
          case "secondInstance":
          case "notificationResponse": {
            dispatchLaunchEvent(ev);
            break;
          }
          case "trayClick": {
            const target = trays.get(ev.trayId);
            if (!target) break;
            target.dispatchEvent(new TrayMouseEvent("click", {}));
            break;
          }
          case "trayDoubleClick": {
            const target = trays.get(ev.trayId);
            if (!target) break;
            const init = { double: true };
            target.dispatchEvent(new TrayMouseEvent("click", init));
            target.dispatchEvent(new TrayMouseEvent("dblclick", init));
            break;
          }
          case "trayEvent": {
            // laufey API 50: every event with its detail. Every button's
            // click is a "click" (its `button` says which, `double` a
            // second click); a right click is also "contextmenu", a middle
            // one "auxclick", a double click also "dblclick".
            const target = trays.get(ev.trayId);
            if (!target) break;
            const init = {
              button: ev.button,
              double: ev.event === "dblclick",
              shift: ev.shift,
              ctrl: ev.ctrl,
              alt: ev.alt,
              meta: ev.meta,
              x: ev.x ?? null,
              y: ev.y ?? null,
            };
            if (ev.event === "mouseenter" || ev.event === "mouseleave") {
              target.dispatchEvent(new TrayMouseEvent(ev.event, init));
              break;
            }
            target.dispatchEvent(new TrayMouseEvent("click", init));
            if (ev.event !== "click") {
              target.dispatchEvent(new TrayMouseEvent(ev.event, init));
            }
            break;
          }
          case "trayMenuClick": {
            const target = trays.get(ev.trayId);
            if (!target) break;
            target.dispatchEvent(new CustomEvent("menuclick", {
              detail: { id: ev.id },
            }));
            break;
          }
          case "notificationShow": {
            const target = notifications.get(ev.notificationId);
            if (!target) break;
            target.dispatchEvent(new Event("show"));
            break;
          }
          case "notificationClick": {
            const target = notifications.get(ev.notificationId);
            if (!target) break;
            target.dispatchEvent(new Event("click"));
            break;
          }
          case "notificationAction": {
            const target = notifications.get(ev.notificationId);
            if (!target) break;
            target.dispatchEvent(new NotificationActionEvent("action", {
              action: ev.action,
            }));
            break;
          }
          case "windowClosed": {
            // Gone for good: forget what was kept per window (the
            // registry held every BrowserWindow ever created).
            {
              const closed = windows.get(ev.windowId);
              if (closed !== undefined && willNavigateListeners.delete(closed)) {
                updateWillNavigateReporting();
              }
            }
            windows.delete(ev.windowId);
            windowBindCallbacks.delete(ev.windowId);
            windowButtons.delete(ev.windowId);
            // Its web views close with it: each fires "closed" once (a
            // later report of the backend's finds it gone).
            for (const view of [...webViews.values()]) {
              if (webViewWindowId(view) !== ev.windowId) continue;
              op_desktop_webview_close(view.id);
              finishWebView(view);
            }
            break;
          }
          case "nativeTree": {
            // laufey API 61: the host's JSON text, parsed by the renderer.
            const target = windows.get(ev.windowId);
            if (!target) break;
            target.dispatchEvent(
              new CustomEvent("nativetree", { detail: ev.json }),
            );
            break;
          }
          case "webView": {
            // laufey API 58: an event of an embedded web view, its detail
            // the backend's JSON; "closed" is the last one (a popup's,
            // {"openerId": n}, ends only the popup: views are by id).
            const view = webViews.get(ev.webViewId);
            if (ev.event === "closed") {
              if (view !== undefined) finishWebView(view);
              break;
            }
            let detail = {};
            try {
              detail = JSON.parse(ev.detail);
            } catch {
              // A malformed detail still reaches the listeners.
            }
            // laufey 0.14: a popup opened in a window of its own; the
            // listeners get its WebView as detail.webView.
            if (
              ev.event === "new-window" && detail !== null &&
              typeof detail === "object" &&
              detail.disposition === "popup-window"
            ) {
              const popup = adoptPopupWebView(view, detail);
              if (popup !== null) detail.webView = popup;
            }
            if (view === undefined) break;
            view.dispatchEvent(new CustomEvent(ev.event, { detail }));
            break;
          }
          case "notificationClose": {
            const target = notifications.get(ev.notificationId);
            notifications.delete(ev.notificationId);
            if (!target) break;
            target.dispatchEvent(new Event("close"));
            break;
          }
          case "notificationError": {
            // notificationId === 0 means the backend rejected the show
            // before any instance was registered. Per spec, errors only
            // fire on the instance — best-effort dispatch to whichever
            // instance is registered under that id (or none for id 0).
            const target = notifications.get(ev.notificationId);
            if (!target) break;
            target.dispatchEvent(new Event("error"));
            break;
          }
        }
      } catch (e) {
        console.error("Desktop event loop error:", e?.stack ?? e);
      }
    }
  })();
})();
"#;

/// JS code that initializes auto-update APIs. Executed separately so
/// version and rollback state can be baked in as literals.
pub fn desktop_auto_update_js(
  version: Option<&str>,
  rolled_back: bool,
  release_base_url: Option<&str>,
  has_key: bool,
) -> String {
  format!(
    r#"(() => {{
  const ops = Deno[Deno.internal].core.ops;
  const {{
    op_desktop_apply_patch,
    op_desktop_verify_ed25519,
    op_desktop_confirm_update,
  }} = ops;
  // Held here only: the app's own code (and anything it imports) can't reach
  // the update ops through `Deno[Deno.internal].core.ops` (DENEXT.md item
  // 269).
  delete ops.op_desktop_apply_patch;
  delete ops.op_desktop_verify_ed25519;
  delete ops.op_desktop_confirm_update;
  const {{ propReadOnly, propWritable }} = Deno[Deno.internal].core;

  const _version = {version};
  const _rolledBack = {rolled_back};
  const _releaseBaseUrl = {release_base_url};
  const _hasKey = {has_key};

  const ROLLBACK_REASON = "Update failed to start, rolled back.";

  if (!_rolledBack) {{
    op_desktop_confirm_update();
  }}

  let autoUpdateTimer = null;

  function isHttpsUrl(u) {{
    try {{
      const parsed = new URL(u);
      return parsed.protocol === "https:";
    }} catch {{
      return false;
    }}
  }}

  function autoUpdate(urlOrOpts) {{
    const opts = typeof urlOrOpts === "string"
      ? {{ url: urlOrOpts }}
      : (urlOrOpts ?? {{}});
    const {{
      url = _releaseBaseUrl,
      interval,
      onUpdateReady,
      onRollback,
      publicKey,
    }} = opts;

    if (_rolledBack && typeof onRollback === "function") {{
      queueMicrotask(() => {{
        try {{ onRollback(ROLLBACK_REASON); }} catch (e) {{
          console.error("Deno.autoUpdate onRollback threw:", e);
        }}
      }});
    }}

    // Without a baked key no patch can be verified (the patch op refuses
    // every one), so nothing is downloaded at all.
    if (!_hasKey) {{
      console.error(
        "Deno.autoUpdate: this app was built without desktop.release.publicKey, so no update can be verified; not checking for updates",
      );
      return;
    }}
    if (!_version) {{
      console.warn("Deno.autoUpdate: no version in deno.json, skipping");
      return;
    }}
    if (typeof url !== "string" || url.length === 0) {{
      console.warn("Deno.autoUpdate: missing 'url' option, skipping");
      return;
    }}
    if (!isHttpsUrl(url)) {{
      console.error(
        "Deno.autoUpdate: refusing non-https url (got %s); ignoring.", url,
      );
      return;
    }}

    const base = url.replace(/\/$/, "");
    const te = new TextEncoder();

    const check = async () => {{
      try {{
        const resp = await fetch(base + "/latest.json", {{
          cache: "no-store",
          redirect: "error",
        }});
        if (!resp.ok) return;
        const manifestText = await resp.text();
        let manifest;
        try {{
          manifest = JSON.parse(manifestText);
        }} catch {{
          console.warn("Deno.autoUpdate: latest.json is not valid JSON");
          return;
        }}
        if (manifest.version === _version) return;

        // Every manifest is signed: the patch op checks the signature
        // against the key baked into the app (deno.json
        // `desktop.release.publicKey`) and takes the patch's SHA-256 from
        // the signed payload alone (DENEXT.md item 433). Signers put the
        // signature on a top-level `signature` field and the manifest
        // verbatim under a `signed` field (string), signed as that string.
        const sig = manifest.signature;
        const signed = manifest.signed;
        if (typeof sig !== "string" || !sig || typeof signed !== "string") {{
          console.error(
            "Deno.autoUpdate: latest.json must be signed (`signed` and `signature` fields)",
          );
          return;
        }}
        // An optional `publicKey` option checks it here too, before any
        // download; the patch op checks the baked key regardless.
        if (
          publicKey && !op_desktop_verify_ed25519(publicKey, sig, te.encode(signed))
        ) {{
          console.error("Deno.autoUpdate: manifest signature verification failed");
          return;
        }}
        // Re-parse the signed payload — only its contents are trusted.
        try {{
          manifest = JSON.parse(signed);
        }} catch {{
          console.error("Deno.autoUpdate: signed payload is not valid JSON");
          return;
        }}
        if (manifest.version === _version) return;

        const patchEntry = manifest.patches?.[_version];
        if (!patchEntry) {{
          console.warn("Deno.autoUpdate: no patch available for",
            _version, "->", manifest.version);
          return;
        }}
        // Accept either a string (legacy) or {{ name, sha256 }}. The signed
        // SHA-256 is required — Rust will reject the patch otherwise.
        const patchName = typeof patchEntry === "string"
          ? patchEntry
          : patchEntry?.name;
        const patchSha256 = typeof patchEntry === "object"
          ? patchEntry?.sha256
          : undefined;
        if (!patchName) {{
          console.error("Deno.autoUpdate: malformed patch entry");
          return;
        }}
        if (typeof patchSha256 !== "string" || patchSha256.length !== 64) {{
          console.error(
            "Deno.autoUpdate: manifest patch entry must include sha256",
          );
          return;
        }}
        const patchResp = await fetch(base + "/" + patchName, {{
          cache: "no-store",
          redirect: "error",
        }});
        if (!patchResp.ok) return;
        const patchBytes = new Uint8Array(await patchResp.arrayBuffer());
        op_desktop_apply_patch(patchBytes, signed, sig);
        if (typeof onUpdateReady === "function") {{
          try {{ onUpdateReady(manifest.version); }} catch (e) {{
            console.error("Deno.autoUpdate onUpdateReady threw:", e);
          }}
        }}
        if (autoUpdateTimer) {{
          clearInterval(autoUpdateTimer);
          autoUpdateTimer = null;
        }}
      }} catch (e) {{
        console.warn("Deno.autoUpdate: check failed:", e.message);
      }}
    }};

    setTimeout(check, 1000);
    if (interval) {{
      autoUpdateTimer = setInterval(check, interval);
    }}
  }}

  Object.defineProperties(Deno, {{
    desktopVersion: propReadOnly(_version),
    autoUpdate: propWritable(autoUpdate),
  }});
}})();
"#,
    version = serde_json::to_string(&version).unwrap(),
    rolled_back = if rolled_back { "true" } else { "false" },
    has_key = if has_key { "true" } else { "false" },
    release_base_url = serde_json::to_string(&release_base_url).unwrap(),
  )
}

/// JS code that initializes error reporting. Installs `"error"` and
/// `"unhandledrejection"` listeners that show a native alert and
/// optionally POST error reports to a configured URL.
pub fn desktop_error_reporting_js(
  url: Option<&str>,
  version: Option<&str>,
) -> String {
  format!(
    r#"(() => {{
  const {{ op_desktop_alert_async, op_desktop_send_error_report }} = Deno[Deno.internal].core.ops;
  const _errorReportingUrl = {url};
  const _appVersion = {version};
  // Set once the first error has taken over the exit. The dialog it shows
  // is what keeps the process alive, so later errors only log and report —
  // which also keeps at most one error dialog on screen rather than
  // stacking one per rejection.
  let _exiting = false;

  function handleError(ev, err, message, stack) {{
    // Always reach stderr first: the dialog below is best-effort, and in
    // headless/hidden-window runs it's the only place the error surfaces
    // at all (#36393).
    //
    // Log the error object itself when there is one. `preventDefault()`
    // below suppresses Deno's own uncaught-error output, and passing the
    // object keeps that path's formatting (console.error inspects an Error
    // into its formatted stack); flattening to `String(message)` plus a raw
    // stack string would hand a developer watching a terminal strictly less
    // than they get today.
    if (err !== null && err !== undefined) {{
      console.error("Uncaught (desktop):", err);
    }} else {{
      console.error("Uncaught (desktop):", String(message));
      if (stack) console.error(String(stack));
    }}

    // The report goes out off the JavaScript thread; exiting waits for it
    // (it is bounded: 5 s for HTTPS).
    let reported = Promise.resolve();
    if (_errorReportingUrl) {{
      const body = JSON.stringify({{
        version: 1,
        message: String(message),
        stack: stack ?? null,
        appVersion: _appVersion,
        timestamp: new Date().toISOString(),
        platform: Deno.build.os,
        arch: Deno.build.arch,
      }});
      // The destination is not passed from JS — the op reads the
      // operator-configured `error_reporting_url` from native state so an
      // untrusted caller can't retarget it. `_errorReportingUrl` here only
      // gates whether there's anything to report.
      reported = op_desktop_send_error_report(body).catch(() => {{}});
    }}

    // Take over the default handling. Letting this listener return without
    // preventing it tears the runtime down immediately, which would cut the
    // dialog off before it appeared — the old blocking `alert` was what held
    // the process open. Instead the dialog goes up on its own thread, the
    // event loop keeps running (timers, servers and the SIGTERM handler stay
    // live, which is the #36393 fix), and we exit once it's dismissed.
    ev.preventDefault();
    if (_exiting) return;
    _exiting = true;

    let shown;
    try {{
      shown = op_desktop_alert_async("Application Error", String(message));
    }} catch (_) {{
      reported.then(() => Deno.exit(1));
      return;
    }}
    // Exit on rejection too: a dialog we can't show must not strand the app.
    Promise.allSettled([shown, reported]).then(() => Deno.exit(1));
  }}

  addEventListener("error", (ev) => {{
    if (ev.defaultPrevented) return;
    const err = ev.error;
    handleError(
      ev,
      err,
      err?.message ?? ev.message ?? "Unknown error",
      err?.stack ?? null,
    );
  }});

  addEventListener("unhandledrejection", (ev) => {{
    if (ev.defaultPrevented) return;
    const err = ev.reason;
    handleError(
      ev,
      err,
      err?.message ?? String(err ?? "Unhandled promise rejection"),
      err?.stack ?? null,
    );
  }});
}})();
"#,
    url = serde_json::to_string(&url).unwrap(),
    version = serde_json::to_string(&version).unwrap(),
  )
}

pub use deno_runtime::ops::desktop::DesktopEvent;
pub use deno_runtime::ops::desktop::DesktopEventReceiver;
pub use deno_runtime::ops::desktop::DesktopEventSender;
pub use deno_runtime::ops::desktop::DesktopEventTx;
pub use deno_runtime::ops::desktop::DesktopLaunchInbox;
pub use deno_runtime::ops::desktop::InitialWindowId;
pub use deno_runtime::ops::desktop::PendingBindCall;
pub use deno_runtime::ops::desktop::PendingBindResponses;
pub use deno_runtime::ops::desktop::create_desktop_event_channel;
pub use deno_runtime::ops::desktop::register_bind_call;

/// Place the DesktopApi and optional AutoUpdateState into OpState.
/// The ops are already registered in the snapshot; this just provides
/// the runtime implementation.
pub fn init_desktop_state(
  state: &mut OpState,
  api: Box<dyn DesktopApi>,
  auto_update: Option<AutoUpdateState>,
) {
  let api: Arc<dyn DesktopApi> = Arc::from(api);
  state.put::<Arc<dyn DesktopApi>>(api);
  if let Some(au) = auto_update {
    state.put::<AutoUpdateState>(au);
  }
}

pub use deno_lib::util::net::allocate_random_port;

#[cfg(test)]
mod tests {
  use super::DESKTOP_JS;
  use super::desktop_auto_update_js;
  use super::desktop_error_reporting_js;

  // --- DESKTOP_JS structural invariants ---
  //
  // DESKTOP_JS is an 800+ line string baked into the binary. We can't
  // cheaply exec it in a v8 isolate from here, but the asserts below
  // pin the regressions that motivated this whole fix: the "Deno.env
  // throws NotCapable and aborts the IIFE" bug from May 2026.

  // A name -> value table DESKTOP_JS looks a caller's string up in must have a
  // null prototype: with Object.prototype, "constructor" or "toString" would
  // pass the `=== undefined` check as a function.
  #[test]
  fn desktop_js_lookup_tables_have_null_prototypes() {
    let mut tables = 0;
    for (start, _) in DESKTOP_JS.match_indices("const ") {
      let rest = &DESKTOP_JS[start + "const ".len()..];
      let Some((name, after)) = rest.split_once(" = {") else {
        continue;
      };
      if name.is_empty()
        || !name
          .chars()
          .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
      {
        continue;
      }
      tables += 1;
      let body = after.trim_start();
      assert!(
        body.starts_with("__proto__: null,"),
        "{name} must start with `__proto__: null,`"
      );
    }
    // TITLE_BAR_STYLES, TITLE_VISIBILITIES, TOOLBAR_STYLES,
    // BACKGROUND_MATERIALS, VIBRANCY_MATERIALS, MESSAGE_BOX_TYPES,
    // FILE_DROP_EVENTS.
    assert!(tables >= 7, "found {tables} tables");
  }

  #[test]
  fn desktop_js_window_api_is_wired() {
    // The close event is cancelable and always answered, even when a
    // listener throws (`finally`), so the runtime never waits out the 5 s
    // timeout for a responsive app.
    assert!(DESKTOP_JS.contains(r#"new Event("close", { cancelable: true })"#));
    assert!(DESKTOP_JS.contains(
      "} finally {\n              op_desktop_close_reply(ev.windowId, prevented);"
    ));
    // State changes become the Electron-style events.
    for ev in [
      "\"minimize\"",
      "\"restore\"",
      "\"maximize\"",
      "\"unmaximize\"",
      "\"enterfullscreen\"",
      "\"leavefullscreen\"",
    ] {
      assert!(
        DESKTOP_JS.contains(&format!(
          "defineEventHandler(BrowserWindowPrototype, {ev})"
        )),
        "{ev}"
      );
    }
    assert!(DESKTOP_JS.contains("case \"windowState\":"));
    assert!(DESKTOP_JS.contains("case \"displayChanged\":"));
    assert!(DESKTOP_JS.contains("new Event(\"displaychanged\")"));
    assert!(DESKTOP_JS.contains("case \"platformFeaturesChanged\":"));
    assert!(DESKTOP_JS.contains("new Event(\"platformfeatureschanged\")"));
    assert!(DESKTOP_JS.contains("case \"titleBarPreferencesChanged\":"));
    assert!(DESKTOP_JS.contains("new Event(\"titlebarpreferenceschanged\")"));
    assert!(DESKTOP_JS.contains(
      "internals.defineEventHandler(desktop, \"platformfeatureschanged\")"
    ));
    // quit(): beforequit, then every window's close, any cancel aborts.
    assert!(
      DESKTOP_JS.contains(r#"new Event("beforequit", { cancelable: true })"#)
    );
    assert!(
      DESKTOP_JS.contains("if (closeEvent.defaultPrevented) return false;")
    );
    assert!(DESKTOP_JS.contains("op_desktop_quit();"));
    // The OS's quit request runs quit(); a plain refusal is answered at once,
    // a session end stays held for laufey's deadline.
    assert!(DESKTOP_JS.contains("case \"quitRequested\":"));
    assert!(DESKTOP_JS.contains(
      "if (!desktop.quit() && !ev.sessionEnd) {\n              op_desktop_answer_quit_request(false);"
    ));
    assert!(DESKTOP_JS.contains(
      "beforeQuit.reason = isSessionEndHeld() ? \"session-end\" : \"quit\";"
    ));
    // A held session end ends with laufey's deadline: cancelQuit() can't reach
    // past it.
    assert!(
      DESKTOP_JS.contains(
        "if (sessionEndHeld && !op_desktop_quit_request_pending()) {"
      )
    );
    assert!(DESKTOP_JS.contains("if (!isSessionEndHeld()) return false;"));
    // The tray-only rule: a Tray keeps the app alive unless the app chose.
    assert!(
      DESKTOP_JS.contains(
        "if (!quitOnLastWindowClosedSet && quitOnLastWindowClosed) {"
      )
    );
    for api in [
      "screens:",
      "getPrimaryScreen:",
      "windowCapabilities:",
      "quitOnLastWindowClosed:",
      "quit:",
      "cancelQuit:",
      "BrowserWindowPrototype.setTitleBarStyle",
      "BrowserWindowPrototype.setWindowButtonPosition",
      // laufey API 57.
      "BrowserWindowPrototype.setTitleVisibility",
      "BrowserWindowPrototype.setToolbarStyle",
      "win.setTitleVisibility(options.titleVisibility);",
      "win.setToolbarStyle(options.toolbarStyle);",
      "const TOOLBAR_STYLES = {",
      "unifiedCompact: 2,",
      // laufey API 58: embedded web views.
      "BrowserWindowPrototype.createWebView = function createWebView(options) {",
      "const outcome = this[privateCreateWebView](checked);",
      "class WebView extends EventTarget {",
      "Deno.WebView = WebView;",
      "webViewCapabilities: {",
      "return op_desktop_webview_capabilities();",
      "BrowserWindowPrototype.setBackgroundMaterial",
      "BrowserWindowPrototype.setVibrancy",
      // laufey API 62 (DENEXT.md item 637).
      "return applyBackdrop(this, BACKDROP_VIBRANCY, raw, options);",
      "return applyBackdrop(this, raw, 0, options);",
      "return win[privateBackdropOptions](backdrop, material, state, radius);",
      "Symbol.for(\n    \"Deno_privateDesktopBackdropOptions\",\n  )",
      "BrowserWindowPrototype.getScreen",
      "applyWindowOptions(instance, args[0]);",
      // laufey API 50 (DENEXT.md item 183).
      "BrowserWindowPrototype.setIgnoreMouseEvents",
      "BrowserWindowPrototype.setHitRegion",
      "BrowserWindowPrototype.setVisibleOnAllWorkspaces",
      "BrowserWindowPrototype.setAlwaysOnTop = function(flag, level)",
      "speech:",
      "case \"trayEvent\":",
      "class TrayMouseEvent extends Event",
      "Object.defineProperty(Tray, \"capabilities\"",
      "function panelPosition(icon, size, screens)",
    ] {
      assert!(DESKTOP_JS.contains(api), "{api}");
    }
  }

  /// The source of the top-level `function <name>(` in DESKTOP_JS (up to
  /// its closing brace at two spaces of indentation).
  fn js_function(name: &str) -> &'static str {
    let start = DESKTOP_JS
      .find(&format!("  function {name}("))
      .unwrap_or_else(|| panic!("no function {name}"));
    let end = start
      + DESKTOP_JS[start..]
        .find("\n  }\n")
        .unwrap_or_else(|| panic!("no end of {name}"))
      + "\n  }".len();
    &DESKTOP_JS[start..end]
  }

  /// Runs `checks` (statements that throw on a failure) after the named
  /// DESKTOP_JS functions, in a bare V8.
  fn run_js_checks(functions: &[&str], checks: &str) {
    let tokio = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap();
    let _guard = tokio.enter();
    let mut runtime = deno_core::JsRuntime::new(Default::default());
    let mut source = String::from("(() => {\n");
    for name in functions {
      source.push_str(js_function(name));
      source.push('\n');
    }
    source.push_str(
      "const eq = (a, b, what) => { const x = JSON.stringify(a), y = \
       JSON.stringify(b); if (x !== y) throw new Error(`${what}: ${x} !== \
       ${y}`); };\n",
    );
    source.push_str(checks);
    source.push_str("\n})();");
    runtime
      .execute_script("desktop_js_checks", source)
      .unwrap_or_else(|e| panic!("{e}"));
  }

  #[test]
  fn apply_backdrop_validates_and_passes_options() {
    // DESKTOP_JS's own VIBRANCY_STATES table, then applyBackdrop against a
    // window that records what reaches the runtime (laufey API 62).
    let start = DESKTOP_JS.find("  const VIBRANCY_STATES = {").unwrap();
    let end = start + DESKTOP_JS[start..].find("};").unwrap() + 2;
    let checks = format!(
      "{}\n{}",
      &DESKTOP_JS[start..end],
      r#"
      const privateBackdrop = Symbol("plain");
      const privateBackdropOptions = Symbol("options");
      const calls = [];
      const win = {
        [privateBackdrop]: (...a) => (calls.push(["plain", ...a]), true),
        [privateBackdropOptions]: (...a) => (calls.push(["options", ...a]), true),
      };
      const throws = (f, what) => {
        try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
        throw new Error(`${what}: no TypeError`);
      };
      eq(applyBackdrop(win, 4, 13), true, "no options");
      eq(applyBackdrop(win, 4, 13, { state: "active", cornerRadius: 12 }), true, "options");
      applyBackdrop(win, 4, 13, {});
      applyBackdrop(win, 4, 13, { state: "inactive" });
      applyBackdrop(win, 4, 13, { state: "followsWindow", cornerRadius: 0 });
      applyBackdrop(win, 1, 0, { cornerRadius: 1e9 });
      applyBackdrop(win, 2, 0, { vibrancyState: "active" });
      eq(calls, [
        ["plain", 4, 13],
        ["options", 4, 13, 1, 12],
        ["options", 4, 13, 0, -1],
        ["options", 4, 13, 2, -1],
        ["options", 4, 13, 0, 0],
        ["options", 1, 0, 0, 1e9],
        ["options", 2, 0, 1, -1],
      ], "calls");
      calls.length = 0;
      throws(() => applyBackdrop(win, 4, 13, { cornerRadius: -1 }), "negative");
      throws(() => applyBackdrop(win, 4, 13, { cornerRadius: NaN }), "NaN");
      throws(() => applyBackdrop(win, 4, 13, { cornerRadius: Infinity }), "Infinity");
      throws(() => applyBackdrop(win, 4, 13, { cornerRadius: "12" }), "string");
      throws(() => applyBackdrop(win, 4, 13, { state: "key" }), "state");
      throws(() => applyBackdrop(win, 4, 13, { state: "toString" }), "inherited");
      throws(() => applyBackdrop(win, 4, 13, "active"), "not an object");
      eq(calls, [], "nothing reached the runtime");
      "#
    );
    run_js_checks(&["applyBackdrop"], &checks);
  }

  #[test]
  fn always_on_top_applies_every_on_top_level() {
    // applyAlwaysOnTop against a window that records what reaches the
    // runtime, with the level names of `window_level_code`. A window at
    // "status" set back to "floating", or to on top with no level, must get
    // the floating level, not keep "status" (native setAlwaysOnTop(true)
    // leaves an on-top window's level alone on macOS).
    run_js_checks(
      &["applyAlwaysOnTop"],
      r#"
      const LEVELS = { normal: 0, floating: 1, "torn-off-menu": 1, "modal-panel": 1,
        status: 2, "main-menu": 2, "pop-up-menu": 3, "screen-saver": 4 };
      const op_desktop_window_level_code = (name) => LEVELS[name] ?? -1;
      const privateWindowLevel = Symbol("level");
      const calls = [];
      const native = function(on) { calls.push(["native", on]); };
      const win = { [privateWindowLevel]: (code) => (calls.push(["level", code]), true) };
      const set = (flag, level) => applyAlwaysOnTop(win, native, flag, level);
      set(true, "status");
      set(true, "floating");
      eq(calls, [["native", true], ["level", 2], ["native", true], ["level", 1]], "status, then floating");
      calls.length = 0;
      set(true, "status");
      set(true);
      eq(calls, [["native", true], ["level", 2], ["native", true], ["level", 1]], "status, then no level");
      calls.length = 0;
      set(true, "screen-saver");
      set(false);
      set(false, "status");
      set(0);
      eq(calls, [["native", true], ["level", 4], ["native", false], ["native", false], ["native", false]], "off resets natively");
      calls.length = 0;
      set(true, "normal");
      eq(calls, [["native", false]], "normal");
      calls.length = 0;
      let threw = false;
      try { set(true, "dock"); } catch (e) { threw = e instanceof TypeError; }
      eq(threw, true, "unknown level throws");
      eq(calls, [], "nothing reached the runtime");
      // A window without the level op (none here) still goes on top.
      applyAlwaysOnTop({}, native, true, "status");
      applyAlwaysOnTop({}, native, true);
      eq(calls, [["native", true], ["native", true]], "no level op");
      "#,
    );
  }

  #[test]
  fn tray_panel_toggles_on_a_plain_left_click_only() {
    run_js_checks(
      &["panelClickToggles"],
      r#"
      const mods = (m) => ({ shift: false, ctrl: false, alt: false, meta: false, ...m });
      eq(panelClickToggles({ button: "left", modifiers: mods({}) }), true, "plain left");
      eq(panelClickToggles(undefined), true, "no detail (an older backend)");
      eq(panelClickToggles({ button: "right", modifiers: mods({}) }), false, "right");
      eq(panelClickToggles({ button: "left", double: true, modifiers: mods({}) }), false, "double");
      for (const key of ["ctrl", "alt", "shift", "meta"]) {
        eq(panelClickToggles({ button: "left", modifiers: mods({ [key]: true }) }), false, key);
      }
      "#,
    );
  }

  #[test]
  fn tray_panel_anchors_at_the_icon_else_the_click() {
    run_js_checks(
      &["panelAnchor"],
      r#"
      const icon = { x: 10, y: 20, width: 22, height: 22 };
      eq(panelAnchor(icon, { x: 500, y: 700 }), icon, "the icon wins");
      eq(panelAnchor(null, { x: 500, y: 700 }), { x: 500, y: 700, width: 1, height: 1 }, "the click");
      eq(panelAnchor(null, null), null, "neither");
      eq(panelAnchor(null, { x: null, y: 700 }), null, "no click position");
      "#,
    );
  }

  #[test]
  fn tray_panel_is_a_layer_surface_where_there_is_layer_shell() {
    assert!(
      DESKTOP_JS
        .contains("Deno.desktop.windowCapabilities?.()?.layerShell === true")
    );
    assert!(DESKTOP_JS.contains("      noActivate: !layerShell,\n"));
    assert!(DESKTOP_JS.contains("      overlay: layerShell,\n"));
    assert!(DESKTOP_JS.contains("if (!panelClickToggles(e)) return;"));
  }

  #[test]
  fn desktop_js_vibrancy_states_match_laufey() {
    // VIBRANCY_STATES are laufey's LAUFEY_VIBRANCY_STATE_* (API 62), which
    // runtime's BackdropOptions::from_js takes as 0..=2; -1 is no radius.
    let f = js_function("applyBackdrop");
    assert!(DESKTOP_JS.contains(
      "  const VIBRANCY_STATES = {\n    __proto__: null,\n    followsWindow: 0,\n    active: 1,\n    inactive: 2,\n  };"
    ));
    assert!(f.contains("let radius = -1;"));
    assert!(f.contains("let state = 0;"));
    // Invalid options throw before reaching the runtime.
    assert!(f.contains("throw new TypeError(`Unknown vibrancy state:"));
    assert!(f.contains("!Number.isFinite(radius) || radius < 0"));
    // No options: the plain path, unchanged from before API 62.
    assert!(f.contains(
      "if (options == null) return win[privateBackdrop](backdrop, material);"
    ));
  }

  #[test]
  fn desktop_js_maps_blur_to_laufey_backdrop_blur() {
    // setBackgroundMaterial("blur") passes LAUFEY_BACKDROP_BLUR (5), which
    // rt_desktop's laufey_backdrop maps to laufey::Backdrop::Blur.
    assert!(DESKTOP_JS.contains("    blur: 5,\n"));
    assert!(DESKTOP_JS.contains("    tabbed: 3,\n"));
  }

  #[test]
  fn desktop_js_wraps_binding_trace_env_read_in_try_catch() {
    // The original bug: `Deno.env.get("DENO_DESKTOP_MUX_WS")` threw
    // NotCapable when --allow-env wasn't granted, aborting the rest of
    // DESKTOP_JS. The fix is to wrap that read in try/catch and let it
    // soft-fail. A regression that removed the try/catch would
    // reintroduce the "blank window where nothing works" failure mode.
    let near = locate_around(DESKTOP_JS, "DENO_DESKTOP_MUX_WS");
    assert!(
      near.contains("try {") || near.contains("try{"),
      "DENO_DESKTOP_MUX_WS read must be wrapped in try/catch; got:\n{near}"
    );
  }

  #[test]
  fn desktop_js_installs_alert_confirm_prompt_overrides() {
    // The renderer reaches `op_desktop_alert/confirm/prompt` through
    // these globalThis overrides; the assignment lines must survive.
    // Each must reference its op so a stub/no-op replacement would
    // fail the check.
    assert!(DESKTOP_JS.contains("op_desktop_alert"));
    assert!(DESKTOP_JS.contains("op_desktop_confirm"));
    assert!(DESKTOP_JS.contains("op_desktop_prompt"));
    assert!(DESKTOP_JS.contains("globalThis"));
  }

  #[test]
  fn desktop_js_installs_recv_event_loop() {
    // The event-loop IIFE at the bottom polls `op_desktop_recv_event`
    // and dispatches to BrowserWindow listeners. Without this code path
    // mouse / keyboard / focus / resize events would never reach JS,
    // exactly the symptom from the original bug report.
    assert!(
      DESKTOP_JS.contains("op_desktop_recv_event"),
      "DESKTOP_JS must call op_desktop_recv_event"
    );
  }

  #[test]
  fn desktop_js_installs_notification_permission_getter() {
    // Notification.permission is a synchronous spec-mandated getter.
    // A regression that turned the property definition into a plain
    // value would break feature-detection in user code.
    assert!(DESKTOP_JS.contains("Notification"));
    assert!(DESKTOP_JS.contains("permission"));
    assert!(DESKTOP_JS.contains("requestPermission"));
  }

  #[test]
  fn desktop_js_parses() {
    // Compiles the whole script without running it (its body needs the
    // runtime's internals): a syntax error anywhere would otherwise only
    // show at app start.
    // V8 posts delayed tasks; JsRuntime needs a tokio runtime for them.
    let tokio = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap();
    let _guard = tokio.enter();
    let mut runtime = deno_core::JsRuntime::new(Default::default());
    let source = format!(
      "new Function({});",
      serde_json::to_string(DESKTOP_JS).unwrap()
    );
    runtime
      .execute_script("desktop_js_parses", source)
      .expect("DESKTOP_JS has a syntax error");
  }

  #[test]
  fn desktop_js_forgets_closed_windows_and_old_notifications() {
    let closed = DESKTOP_JS
      .split("case \"windowClosed\": {")
      .nth(1)
      .expect("a windowClosed case");
    let closed = &closed[..closed.find("break;").unwrap()];
    for map in ["windows", "windowBindCallbacks", "windowButtons"] {
      assert!(
        closed.contains(&format!("{map}.delete(ev.windowId);")),
        "{map}"
      );
    }
    assert!(DESKTOP_JS.contains("const MAX_LIVE_NOTIFICATIONS = 1024;"));
    assert!(
      DESKTOP_JS
        .contains("while (notifications.size > MAX_LIVE_NOTIFICATIONS)")
    );
  }

  #[test]
  fn desktop_js_menus_and_notifications_are_wired() {
    // showContextMenu resolves on the close event with the chosen id.
    assert!(DESKTOP_JS.contains("case \"contextMenuClose\":"));
    assert!(DESKTOP_JS.contains("contextMenuChoice.set(target, ev.id);"));
    assert!(DESKTOP_JS.contains("new CustomEvent(\"contextmenuclose\", {"));
    assert!(DESKTOP_JS.contains(
      "defineEventHandler(BrowserWindowPrototype, \"contextmenuclose\")"
    ));
    // Actions are their own event, not folded into click.
    assert!(DESKTOP_JS.contains("case \"notificationAction\":"));
    assert!(DESKTOP_JS.contains("new NotificationActionEvent(\"action\", {"));
    assert!(
      DESKTOP_JS
        .contains("defineEventHandler(NotificationPrototype, \"action\")")
    );
    // Responses ride the launch inbox and the launch snapshot.
    assert!(DESKTOP_JS.contains("\"notificationresponse\","));
    assert!(DESKTOP_JS.contains("case \"notificationResponse\":"));
    // ... both when buffered and from the event loop.
    assert_eq!(
      DESKTOP_JS.matches("case \"notificationResponse\":").count(),
      2
    );
    assert!(DESKTOP_JS.contains("launchNotificationResponses:"));
    for api in [
      "async schedule(options)",
      "async getScheduled()",
      "async getDelivered()",
      "removeDelivered(tags = undefined)",
      "cancel(tag)",
      "async requestPermission(options = undefined)",
      "Object.defineProperty(desktop, \"notifications\"",
      "Object.defineProperty(desktop, \"menuCapabilities\"",
    ] {
      assert!(DESKTOP_JS.contains(api), "{api}");
    }
  }

  #[test]
  fn desktop_js_installs_the_native_tree() {
    // laufey API 61: the feature flag denext probes, read-only true.
    assert!(DESKTOP_JS.contains("nativeTree: {\n      value: true,"));
    // One nativeTree object per window, committing through the op.
    assert!(DESKTOP_JS.contains(
      "Object.defineProperty(BrowserWindowPrototype, \"nativeTree\", {"
    ));
    assert!(DESKTOP_JS.contains("const nativeTrees = new WeakMap();"));
    assert!(
      DESKTOP_JS.contains("op_desktop_native_tree_commit(windowId, batch);")
    );
    // The host's events reach the window's "nativetree" listeners as text.
    assert!(DESKTOP_JS.contains("case \"nativeTree\": {"));
    assert!(
      DESKTOP_JS
        .contains("new CustomEvent(\"nativetree\", { detail: ev.json })")
    );
    assert!(DESKTOP_JS.contains(
      "internals.defineEventHandler(BrowserWindowPrototype, \"nativetree\")"
    ));
  }

  #[test]
  fn desktop_js_installs_will_navigate_frames_and_app_menu() {
    // laufey API 56: the feature flags denext detects, published as
    // read-only true.
    assert!(DESKTOP_JS.contains("marksFrames: {\n      value: true,"));
    assert!(DESKTOP_JS.contains("navigationEvents: {\n      value: true,"));
    // The cancelable event, dispatched synchronously before the answer, with
    // its detail; refused, allowed or left to the guard.
    assert!(DESKTOP_JS.contains("case \"willNavigate\": {"));
    assert!(DESKTOP_JS.contains(
      "internals.defineEventHandler(BrowserWindowPrototype, \"willnavigate\")"
    ));
    let dispatch = DESKTOP_JS
      .find("function dispatchWillNavigate(ev) {")
      .unwrap();
    let body = &DESKTOP_JS[dispatch..];
    let event = body
      .find("new CustomEvent(\"willnavigate\", {\n        cancelable: true,")
      .unwrap();
    let fire = body.find("target.dispatchEvent(event);").unwrap();
    let answer = body
      .find("op_desktop_answer_will_navigate(ev.requestId, decision);")
      .unwrap();
    assert!(event < fire && fire < answer);
    assert!(
      body.contains("decision = event.defaultPrevented ? 2 : allowed ? 1 : 0;")
    );
    assert!(body.contains("kind: ev.navigationKind,"));
    assert!(
      body
        .contains("if (ev.initiator != null) detail.initiator = ev.initiator;")
    );
    // Reported only while a window listens.
    assert!(
      DESKTOP_JS.contains("const want = willNavigateListeners.size > 0;")
    );
    assert!(DESKTOP_JS.contains("op_desktop_set_will_navigate(want);"));
    // The app's own menu, set on every window where the OS has no app menu
    // bar, and on windows opened later.
    assert!(DESKTOP_JS.contains("value: function setApplicationMenu(menu) {"));
    assert!(DESKTOP_JS.contains("if (op_desktop_set_app_menu(menu)) {"));
    assert!(DESKTOP_JS.contains(
      "if (fannedAppMenu !== null) instance.setApplicationMenu(fannedAppMenu);"
    ));
  }

  #[test]
  fn desktop_js_installs_web_views() {
    // laufey API 58. Refusals are WebViewErrors with a code.
    assert!(DESKTOP_JS.contains("error.name = \"WebViewError\";"));
    assert!(DESKTOP_JS.contains("error.code = code;"));
    // Not constructible from user code: the private token.
    assert!(DESKTOP_JS.contains("const webViewToken = Symbol(\"WebView\");"));
    assert!(DESKTOP_JS.contains("if (token !== webViewToken) {"));
    // Options are checked before the op, the URL last (http(s) only).
    assert!(DESKTOP_JS.contains("const checked = webViewOptions(options);"));
    assert!(
      DESKTOP_JS
        .contains("if (protocol !== \"http:\" && protocol !== \"https:\") {")
    );
    assert!(DESKTOP_JS.contains(
      "const WEBVIEW_PARTITION = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,63}$/;"
    ));
    assert!(DESKTOP_JS.contains(
      "const WEBVIEW_DOWNLOADS = [\"deny\", \"ask\", \"browser\", \"app\"];"
    ));
    assert!(
      DESKTOP_JS
        .contains("const WEBVIEW_PERMISSIONS = [\"deny\", \"ask\", \"app\"];")
    );
    // LAUFEY_WEBVIEW_COMMAND_* / LAUFEY_WEBVIEW_CAPTURE_*.
    let commands = DESKTOP_JS
      .split("const WEBVIEW_COMMANDS = {")
      .nth(1)
      .expect("WEBVIEW_COMMANDS");
    let commands = &commands[..commands.find("};").unwrap()];
    for entry in [
      "back: 1,",
      "forward: 2,",
      "reload: 3,",
      "reloadIgnoringCache: 4,",
      "stop: 5,",
      "focus: 6,",
      "raise: 7,",
      "lower: 8,",
      "blur: 9,",
    ] {
      assert!(commands.contains(entry), "{entry}");
    }
    assert!(DESKTOP_JS.contains(
      "const WEBVIEW_CAPTURE_FORMATS = { __proto__: null, png: 0, jpeg: 1 };"
    ));
    // The stacking, zoom, find, DevTools and print additions; a closed view
    // answers false.
    for method in [
      "op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.raise);",
      "op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.lower);",
      "op_desktop_webview_command(this.#id, WEBVIEW_COMMANDS.blur);",
      "return !this.#closed && op_desktop_webview_set_z_order(this.#id, zOrder);",
      "return !this.#closed && op_desktop_webview_set_zoom(this.#id, factor);",
      "op_desktop_webview_find(this.#id, text, forward, matchCase);",
      "return !this.#closed && op_desktop_webview_stop_find(this.#id);",
      "const outcome = op_desktop_webview_open_devtools(this.#id);",
      "return !this.#closed && op_desktop_webview_print(this.#id);",
      "op_desktop_webview_set_forward_keys(this.#id, checked);",
      "out.forwardKeys = webViewForwardKeys(",
    ] {
      assert!(DESKTOP_JS.contains(method), "{method}");
    }
    assert!(
      DESKTOP_JS
        .contains("const WEBVIEW_CONTEXT_MENUS = [\"native\", \"app\"];")
    );
    assert!(DESKTOP_JS.contains(
      "const WEBVIEW_AUTOPLAY_POLICIES = [\"allow\", \"user-gesture\", \"no-audio\"];"
    ));
    assert!(
      DESKTOP_JS
        .contains("op_desktop_webview_pause_all_media_playback(this.#id);")
    );
    assert!(DESKTOP_JS.contains(
      "op_desktop_webview_set_media_playback_suspended(\n        this.#id,\n        suspended,\n      );"
    ));
    assert!(DESKTOP_JS.contains(
      "for (const key of [\"clipboardRead\", \"clipboardWrite\"]) {"
    ));
    assert!(DESKTOP_JS.contains("const scale = options?.scale ?? 0;"));
    // A closed view: navigate / state throw, capture / evaluate reject.
    assert!(
      DESKTOP_JS
        .matches("if (this.#closed) throw webViewError(\"closed\", \"the web view is closed\");")
        .count()
        >= 4
    );
    // Events: the detail is parsed, "closed" ends the view once.
    let case = DESKTOP_JS
      .split("case \"webView\": {")
      .nth(1)
      .expect("a webView case");
    assert!(case.contains("const view = webViews.get(ev.webViewId);"));
    assert!(case.contains(
      "if (ev.event === \"closed\") {\n              if (view !== undefined) finishWebView(view);"
    ));
    assert!(case.contains("detail = JSON.parse(ev.detail);"));
    assert!(
      case
        .contains("view.dispatchEvent(new CustomEvent(ev.event, { detail }));")
    );
    let finish = DESKTOP_JS
      .split("function finishWebView(view) {")
      .nth(1)
      .expect("finishWebView");
    let finish = &finish[..finish.find("\n  }").unwrap()];
    assert!(finish.contains("if (webViews.get(view.id) !== view) return;"));
    assert!(finish.contains("webViews.delete(view.id);"));
    assert!(finish.contains("new CustomEvent(\"closed\", { detail: {} })"));
    // A window's close closes its views.
    let closed = DESKTOP_JS.split("case \"windowClosed\": {").nth(1).unwrap();
    let closed = &closed[..closed.find("case \"webView\": {").unwrap()];
    assert!(closed.contains("op_desktop_webview_close(view.id);"));
    assert!(closed.contains("finishWebView(view);"));
  }

  #[test]
  fn desktop_js_routes_popup_web_views() {
    // laufey 0.14, allowPopups "window": the opener's "new-window"
    // ("popup-window") makes the popup's WebView before any of its events,
    // and hands it to the listeners.
    assert!(DESKTOP_JS.contains(
      "const WEBVIEW_POPUPS = [\"deny\", \"same-view\", \"browser\", \"window\"];"
    ));
    let case = DESKTOP_JS
      .split("case \"webView\": {")
      .nth(1)
      .expect("a webView case");
    let case = &case[..case.find("case \"notificationClose\"").unwrap()];
    assert!(case.contains("detail.disposition === \"popup-window\""));
    assert!(case.contains("const popup = adoptPopupWebView(view, detail);"));
    assert!(case.contains("if (popup !== null) detail.webView = popup;"));
    // The popup is adopted before the opener's event is dispatched (and
    // even when the opener is gone, so it gets closed).
    let adopt = case.find("adoptPopupWebView(view, detail)").unwrap();
    let gone = case.rfind("if (view === undefined) break;").unwrap();
    assert!(adopt < gone);
    // "closed" goes to the view of the event's own id: a popup's
    // {"openerId": n} ends the popup, never its opener.
    let closed = case.find("if (ev.event === \"closed\") {").unwrap();
    assert!(closed < adopt);
    assert!(!case.contains(".openerId"));
    let adopt_fn = DESKTOP_JS
      .split("function adoptPopupWebView(opener, detail) {")
      .nth(1)
      .expect("adoptPopupWebView");
    let adopt_fn = &adopt_fn[..adopt_fn.find("\n  }\n").unwrap()];
    // An orphan popup (its opener unknown here) is closed; a known one is
    // registered once, in a window that has no BrowserWindow.
    assert!(adopt_fn.contains(
      "if (opener === undefined) {\n      op_desktop_webview_close(id);"
    ));
    assert!(adopt_fn.contains(
      "view = new WebView(webViewToken, id, null, windowId, opener);"
    ));
    assert!(adopt_fn.contains("webViews.set(id, view);"));
    assert!(
      DESKTOP_JS.contains("get windowId() {\n      return this.#windowId;")
    );
    assert!(DESKTOP_JS.contains("get opener() {\n      return this.#opener;"));
  }

  #[test]
  fn desktop_js_installs_clear_browsing_data_and_default_browser() {
    // laufey API 65: Deno.desktop.clearBrowsingData over
    // op_desktop_webview_clear_data, "all" expanded to every kind.
    assert!(
      DESKTOP_JS
        .contains(r#"Object.defineProperty(desktop, "clearBrowsingData""#)
    );
    for kind in [
      "\"cookies\",",
      "\"cache\",",
      "\"storage\",",
      "\"serviceWorkers\",",
      "\"history\",",
      "\"passwords\",",
    ] {
      assert!(DESKTOP_JS.contains(kind), "{kind}");
    }
    let clear = DESKTOP_JS
      .split("async function clearBrowsingData(options = undefined) {")
      .nth(1)
      .expect("clearBrowsingData");
    let clear = &clear[..clear.find("\n  }\n").unwrap()];
    assert!(clear.contains(
      "const request = { kinds: [...CLEAR_DATA_KINDS], sinceMs: 0 };"
    ));
    assert!(clear.contains("const kinds = options?.kinds ?? \"all\";"));
    assert!(
      clear.contains(
        "const ms = since instanceof Date ? since.getTime() : since;"
      )
    );
    assert!(clear.contains(
      "const outcome = await op_desktop_webview_clear_data(request);"
    ));
    assert!(clear.contains(
      "if (!outcome.ok) throw webViewError(outcome.code, outcome.message);"
    ));
    assert!(
      clear.contains("const result = { unsupported: outcome.unsupported };")
    );
    // Deno.desktop.defaultBrowser: the status passes through; set resolves
    // { result, status }; a failed read rejects.
    assert!(
      DESKTOP_JS.contains(r#"Object.defineProperty(desktop, "defaultBrowser""#)
    );
    assert!(
      DESKTOP_JS
        .contains("const outcome = await op_desktop_default_browser_status();")
    );
    assert!(DESKTOP_JS.contains("if (outcome.result === \"failed\") {"));
    assert!(
      DESKTOP_JS
        .contains("const outcome = await op_desktop_set_default_browser();")
    );
    assert!(DESKTOP_JS.contains(
      "return { result: outcome.result, status: JSON.parse(outcome.status) };"
    ));
  }

  #[test]
  fn desktop_js_installs_content_rules() {
    // laufey API 66: Deno.desktop.contentRules over the op_desktop_content_rules_*
    // ops; refusals are WebViewErrors, a rule at fault named by ruleIndex.
    assert!(
      DESKTOP_JS.contains(r#"Object.defineProperty(desktop, "contentRules""#)
    );
    let rules = DESKTOP_JS
      .split("const contentRules = Object.freeze({")
      .nth(1)
      .expect("contentRules");
    let rules = &rules[..rules.find("\n  });\n").unwrap()];
    for call in [
      "await op_desktop_content_rules_compile(identifier, json);",
      "await op_desktop_content_rules_remove(identifier);",
      "op_desktop_content_rules_set(id, list);",
      "op_desktop_content_rules_set_partition(partition, list);",
      "op_desktop_content_rules_allow_sites(id, [...hosts]);",
      "op_desktop_content_rules_blocked_count(",
      "return op_desktop_content_rule_actions();",
    ] {
      assert!(rules.contains(call), "{call}");
    }
    assert!(rules.contains("return { unenforced: outcome.unenforced };"));
    // null follows the partition again; -1 is no count.
    assert!(
      rules.contains("const list = identifiers === null\n        ? null")
    );
    assert!(rules.contains("return count < 0 ? null : count;"));
    assert!(DESKTOP_JS.contains(
      "if (outcome.ruleIndex != null) error.ruleIndex = outcome.ruleIndex;"
    ));
    // Identifiers take the partition rule, at most 16, none twice.
    assert!(
      DESKTOP_JS.contains("identifiers.length > CONTENT_RULES_MAX_APPLIED")
    );
    assert!(DESKTOP_JS.contains("if (new Set(list).size !== list.length) {"));
  }

  #[test]
  fn desktop_js_installs_autofill_handler() {
    // laufey API 67: the handler and the pending map live in DESKTOP_JS;
    // the ops only forward.
    assert!(
      DESKTOP_JS
        .contains(r#"Object.defineProperty(desktop, "setAutofillHandler""#)
    );
    assert!(
      DESKTOP_JS
        .contains(r#"Object.defineProperty(desktop, "autofillCapabilities""#)
    );
    assert!(DESKTOP_JS.contains("return op_desktop_autofill_capabilities();"));
    let case = DESKTOP_JS
      .split("case \"autofill\": {")
      .nth(1)
      .expect("an autofill case");
    assert!(case.contains("dispatchAutofill(ev);"));
    // No handler: nothing is answered. A submit takes no answer.
    let dispatch = DESKTOP_JS
      .split("function dispatchAutofill(ev) {")
      .nth(1)
      .expect("dispatchAutofill");
    let dispatch = &dispatch[..dispatch.find("\n  }\n").unwrap()];
    assert!(dispatch.contains("if (handler === null) return;"));
    assert!(dispatch.contains("if (event.kind !== \"submit\") {"));
    assert!(dispatch.contains("pendingAutofill.set(ev.eventId, token);"));
    // An answer goes back at most once, only while its dispatch is current;
    // undefined, a throw or another shape is no answer.
    let run = DESKTOP_JS
      .split("async function runAutofillHandler(handler, event, id, token) {")
      .nth(1)
      .expect("runAutofillHandler");
    let run = &run[..run.find("\n  }\n").unwrap()];
    assert!(run.contains(
      "if (token === null || pendingAutofill.get(id) !== token) return;"
    ));
    assert!(run.contains("!AUTOFILL_ANSWER_KINDS.includes(answer.kind)"));
    assert!(run.contains("pendingAutofill.delete(id);"));
    assert!(
      run.contains("const status = op_desktop_autofill_respond(id, json);")
    );
    // A refused answer is reported back.
    assert!(run.contains("if (status === \"not_allowed\") {"));
    assert!(run.contains("new CustomEvent(\"autofillrefused\""));
    assert!(
      run.contains("detail: { id, kind: event.kind, answer: answer.kind },")
    );
    // Replacing or removing the handler releases what the old one holds
    // before the new one sees anything.
    assert!(
      DESKTOP_JS
        .contains("releasePendingAutofill();\n    autofillHandler = handler;")
    );
    assert!(
      DESKTOP_JS.contains("op_desktop_autofill_respond(id, AUTOFILL_NONE);")
    );
    assert!(DESKTOP_JS.contains(r#"const AUTOFILL_NONE = '{"kind":"none"}';"#));
    assert!(
      DESKTOP_JS
        .contains("return op_desktop_set_autofill_handler(handler !== null);")
    );
  }

  #[test]
  fn desktop_js_installs_fedcm_handler() {
    // laufey API 68: the handler and the pending map live in DESKTOP_JS;
    // the ops only forward.
    assert!(
      DESKTOP_JS
        .contains(r#"Object.defineProperty(desktop, "setFedcmHandler""#)
    );
    assert!(
      DESKTOP_JS
        .contains(r#"Object.defineProperty(desktop, "fedcmCapabilities""#)
    );
    assert!(DESKTOP_JS.contains("return op_desktop_fedcm_capabilities();"));
    for case in ["fedcmRequest", "fedcmCancel"] {
      assert!(
        DESKTOP_JS.contains(&format!("case \"{case}\": {{")),
        "{case}"
      );
    }
    // No handler (or a document that doesn't parse): cancelled at once.
    let dispatch = DESKTOP_JS
      .split("function dispatchFedcmRequest(ev) {")
      .nth(1)
      .expect("dispatchFedcmRequest");
    let dispatch = &dispatch[..dispatch.find("\n  }\n").unwrap()];
    assert!(
      dispatch
        .contains("op_desktop_fedcm_respond(ev.requestId, FEDCM_CANCEL);")
    );
    assert!(dispatch.contains("pendingFedcm.set(id, token);"));
    assert!(dispatch.contains(
      "event.respond = (answer) => answerFedcm(id, kind, token, answer);"
    ));
    // An answer counts only while its dispatch is current; a refused one is
    // reported and leaves the request waiting.
    let answer = DESKTOP_JS
      .split("function answerFedcm(id, kind, token, value) {")
      .nth(1)
      .expect("answerFedcm");
    let answer = &answer[..answer.find("\n  }\n").unwrap()];
    assert!(
      answer.contains("if (pendingFedcm.get(id) !== token) return false;")
    );
    assert!(
      answer
        .contains("if (json !== null && op_desktop_fedcm_respond(id, json)) {")
    );
    assert!(answer.contains("new CustomEvent(\"fedcmrefused\""));
    assert!(answer.contains("detail: { id, kind },"));
    // laufey's shapes: exactly one of accountId, cancel, retry.
    assert!(
      DESKTOP_JS.contains("if (account + cancel + retry !== 1) return null;")
    );
    // undefined waits for respond(); a throw cancels.
    let run = DESKTOP_JS
      .split(
        "async function runFedcmHandler(handler, event, id, kind, token) {",
      )
      .nth(1)
      .expect("runFedcmHandler");
    let run = &run[..run.find("\n  }\n").unwrap()];
    assert!(run.contains("answer = { cancel: true };"));
    assert!(run.contains("if (answer === undefined) return;"));
    // A request the page ended is reported so the app closes its chooser.
    let cancel = DESKTOP_JS
      .split("function dispatchFedcmCancel(ev) {")
      .nth(1)
      .expect("dispatchFedcmCancel");
    let cancel = &cancel[..cancel.find("\n  }\n").unwrap()];
    assert!(cancel.contains("if (!pendingFedcm.delete(ev.requestId)) return;"));
    assert!(cancel.contains("new CustomEvent(\"fedcmcancel\""));
    // Replacing or removing the handler cancels what the old one holds
    // before the new one sees anything.
    assert!(
      DESKTOP_JS.contains("cancelPendingFedcm();\n    fedcmHandler = handler;")
    );
    assert!(DESKTOP_JS.contains("op_desktop_fedcm_respond(id, FEDCM_CANCEL);"));
    assert!(DESKTOP_JS.contains(r#"const FEDCM_CANCEL = '{"cancel":true}';"#));
    assert!(
      DESKTOP_JS
        .contains("return op_desktop_set_fedcm_handler(handler !== null);")
    );
  }

  #[test]
  fn desktop_js_installs_launch_events() {
    // `Deno.desktop` is the app-level EventTarget for deep links, opened
    // files and second-instance launches.
    assert!(
      DESKTOP_JS.contains(
        "Object.defineProperty(Deno, \"desktop\", internals.core.propReadOnly(desktop))"
      )
    );
    for (kind, ty) in [
      ("openUrl", "openurl"),
      ("openFile", "openfile"),
      ("secondInstance", "secondinstance"),
    ] {
      // The event loop routes the wire kind, and the dispatcher turns it into
      // the DOM event type the d.ts documents.
      assert!(DESKTOP_JS.contains(&format!("case \"{kind}\":")), "{kind}");
      assert!(
        DESKTOP_JS.contains(&format!("new CustomEvent(\"{ty}\"")),
        "{ty}"
      );
    }
    // Adding a listener is what drains the runtime's buffer.
    assert!(DESKTOP_JS.contains("op_desktop_subscribe_launch_events(type)"));
    assert!(DESKTOP_JS.contains("internals.defineEventHandler(desktop, type)"));
    // The launch snapshot is taken once, lazily.
    assert!(DESKTOP_JS.contains("op_desktop_take_launch_targets()"));
    assert!(
      DESKTOP_JS.contains("get() { return op_desktop_browser_links(); },")
    );
    assert!(DESKTOP_JS.contains("launchUrls:"));
    assert!(DESKTOP_JS.contains("launchFiles:"));
  }

  #[test]
  fn desktop_js_delivers_jump_list_tasks_as_dock_clicks() {
    // The first "menuclick" listener on a Dock drains the launch inbox's
    // jump-list tasks, which then dispatch like a live dock menu click.
    let sub = DESKTOP_JS
      .split("function subscribeDockMenuClicks() {")
      .nth(1)
      .unwrap();
    let sub = &sub[..sub.find("\n  }").unwrap()];
    assert!(
      sub.contains("op_desktop_subscribe_launch_events(\"dockmenuclick\")")
    );
    assert!(sub.contains("dispatchDockMenuClick(ev.id)"));
    assert!(
      DESKTOP_JS
        .contains("if (listener != null && String(type) === \"menuclick\") {")
    );
    // Defined before the on… handler, which adds its listener through it.
    let add = DESKTOP_JS
      .find("Object.defineProperty(DockPrototype, \"addEventListener\"")
      .unwrap();
    let handler = DESKTOP_JS
      .find("internals.defineEventHandler(DockPrototype, \"menuclick\")")
      .unwrap();
    assert!(add < handler);
    let live = DESKTOP_JS
      .split("case \"dockMenuClick\": {")
      .nth(1)
      .unwrap();
    assert!(
      live
        .trim_start()
        .starts_with("dispatchDockMenuClick(ev.id);")
    );
  }

  #[test]
  fn desktop_js_installs_dialogs() {
    assert!(DESKTOP_JS.contains(r#"Object.defineProperty(desktop, "dialog""#));
    assert!(
      DESKTOP_JS.contains("showOpenDialog: async function showOpenDialog(")
    );
    assert!(
      DESKTOP_JS.contains("showSaveDialog: async function showSaveDialog(")
    );
    // Open, wait and cancel go through the id the open op hands out, and an
    // AbortSignal cancels.
    assert!(
      DESKTOP_JS.contains("const rid = op_desktop_file_dialog_open(request);")
    );
    assert!(DESKTOP_JS.contains("await op_desktop_file_dialog_wait(rid)"));
    assert!(DESKTOP_JS.contains("op_desktop_file_dialog_cancel(rid)"));
    assert!(DESKTOP_JS.contains("signal.addEventListener(\"abort\", onAbort"));
    // Cancelled resolves null; busy is Deno.errors.Busy.
    assert!(DESKTOP_JS.contains("case \"cancelled\": return null;"));
    assert!(DESKTOP_JS.contains("new Deno.errors.Busy("));
    // A save dialog resolves one path.
    assert!(DESKTOP_JS.contains("return paths === null ? null : paths[0];"));
    // Electron's properties, nothing else.
    assert!(DESKTOP_JS.contains("Unknown dialog property"));
    // The message box (laufey API 54): Electron's options in, one op, and a
    // dismissal answers the cancel button's index (or -1).
    assert!(
      DESKTOP_JS.contains("showMessageBox: async function showMessageBox(")
    );
    assert!(DESKTOP_JS.contains("await op_desktop_message_box(request)"));
    assert!(DESKTOP_JS.contains(
      "return { response: request.cancelId ?? -1, cancelled: true };"
    ));
    assert!(DESKTOP_JS.contains("options.message must be a non-empty string"));
    assert!(DESKTOP_JS.contains("question: \"info\","));
  }

  #[test]
  fn desktop_js_installs_platform_features() {
    // laufey API 45: Deno.desktop.platformFeatures().
    for needle in [
      "platformFeatures: {",
      "value: function platformFeatures() {",
      "return op_desktop_platform_features();",
    ] {
      assert!(DESKTOP_JS.contains(needle), "missing: {needle}");
    }
  }

  #[test]
  fn desktop_js_delivers_app_menu_clicks_to_the_app() {
    // laufey API 55: Deno.desktop "menuclick", independent of windows, and
    // the window's own "menuclick" still dispatched first.
    for needle in [
      "internals.defineEventHandler(desktop, \"menuclick\");",
      "case \"applicationMenuClick\": {",
      "desktop.dispatchEvent(new CustomEvent(\"menuclick\", {\n              detail: { id: ev.id, windowId: ev.windowId },",
      "case \"appMenuClick\": {\n            const target = windows.get(ev.windowId);",
    ] {
      assert!(DESKTOP_JS.contains(needle), "missing: {needle}");
    }
    let window_case = DESKTOP_JS.find("case \"appMenuClick\": {").unwrap();
    let app_case = DESKTOP_JS.find("case \"applicationMenuClick\": {").unwrap();
    // The app-level case doesn't look the window up: it is delivered with
    // every window closed.
    let app_body = &DESKTOP_JS[app_case..];
    let app_body = &app_body[..app_body.find("break;").unwrap()];
    assert!(!app_body.contains("windows.get("), "{app_body}");
    assert!(window_case < app_case);
  }

  #[test]
  fn desktop_js_installs_open_external() {
    // DENEXT.md item 504: Deno.desktop.openExternal(url).
    for needle in [
      "openExternal: {",
      "value: function openExternal(url) {",
      "return op_desktop_open_external(String(url));",
    ] {
      assert!(DESKTOP_JS.contains(needle), "missing: {needle}");
    }
  }

  #[test]
  fn desktop_js_installs_title_bar_preferences() {
    // laufey API 47: Deno.desktop.titleBarPreferences() and its event.
    for needle in [
      "titleBarPreferences: {",
      "value: function titleBarPreferences() {",
      "return op_desktop_title_bar_preferences();",
      "internals.defineEventHandler(desktop, \"titlebarpreferenceschanged\");",
    ] {
      assert!(DESKTOP_JS.contains(needle), "missing: {needle}");
    }
  }

  #[test]
  fn desktop_js_installs_the_secure_store() {
    // laufey API 47: Deno.desktop.secureStore.
    for needle in [
      "secureStore: {",
      "return op_desktop_secret_supported();",
      "const r = await op_desktop_secret_request(request);",
      "err.name = \"SecureStoreUnavailable\";",
      "op: \"get\",",
      "op: \"set\",",
      "op: \"delete\",",
    ] {
      assert!(DESKTOP_JS.contains(needle), "missing: {needle}");
    }
  }

  #[test]
  fn desktop_js_installs_system_stats() {
    // Deno.desktop.systemStats: samplers over the native ops, a validated
    // interval, ticks that never overlap and skip hidden windows.
    for needle in [
      "systemStats: {",
      "return op_desktop_system_stats_supported();",
      "let rid = op_desktop_system_stats_open();",
      "return await op_desktop_system_stats(liveRid(), perCore, false);",
      "op_desktop_system_stats_check();",
      "const stats = await op_desktop_system_stats(id, perCore, true);",
      "if (active && stats !== null) cb(stats);",
      "if (!active || pending) return;",
      "intervalMs < 1000",
      "throw new RangeError(",
      "const timer = setInterval(tick, intervalMs);",
      "for (const unsubscribe of [...subscriptions]) unsubscribe();",
      "op_desktop_system_stats_close(closing);",
      "if (rid === null) return;",
    ] {
      assert!(DESKTOP_JS.contains(needle), "missing: {needle}");
    }
  }

  #[test]
  fn desktop_js_installs_shortcuts_login_devtools() {
    // laufey API 40: Deno.desktop.shortcuts / launchAtLogin / devtools and
    // the BrowserWindow DevTools toggle.
    for needle in [
      "const result = await op_desktop_register_shortcut(accelerator);",
      "throw shortcutError(result.status, accelerator);",
      "op_desktop_unregister_shortcut(accelerator)",
      "op_desktop_unregister_all_shortcuts();",
      "op_desktop_list_shortcuts()",
      "op_desktop_canonical_accelerator(String(accelerator))",
      "op_desktop_system_capabilities()",
      "internals.defineEventHandler(desktopShortcuts, \"shortcut\");",
      "await op_desktop_get_launch_at_login()",
      "await op_desktop_set_launch_at_login(enabled)",
      "op_desktop_devtools_enabled(0)",
      "BrowserWindowPrototype.toggleDevtools = function(options = undefined)",
      "shortcuts: {",
      "launchAtLogin: {",
      "devtools: {",
    ] {
      assert!(DESKTOP_JS.contains(needle), "missing: {needle}");
    }
    // Presses reach the shortcuts object through the event loop.
    assert!(DESKTOP_JS.contains("case \"shortcut\":"));
    assert!(
      DESKTOP_JS
        .contains("desktopShortcuts[privateShortcutPressed](ev.accelerator);")
    );
    // Every status the runtime reports has an error with that code.
    for status in [
      "\"invalid\"",
      "\"conflict\"",
      "\"already_registered\"",
      "\"not_supported\"",
      "\"denied\"",
    ] {
      assert!(
        DESKTOP_JS.contains(&format!("case {status}:")),
        "no error for {status}"
      );
    }
  }

  #[test]
  fn desktop_js_installs_rich_clipboard() {
    assert!(
      DESKTOP_JS.contains(r#"Object.defineProperty(desktop, "clipboard""#)
    );
    assert!(DESKTOP_JS.contains("class DesktopClipboard extends EventTarget"));
    for op in [
      "op_desktop_read_clipboard_html()",
      "op_desktop_write_clipboard_html(",
      "op_desktop_read_clipboard_image()",
      "op_desktop_write_clipboard_image(png)",
      "op_desktop_read_clipboard_formats()",
      "op_desktop_clipboard_capabilities()",
    ] {
      assert!(DESKTOP_JS.contains(op), "{op}");
    }
    // The OS watcher follows the listeners (macOS polls only while on).
    assert!(DESKTOP_JS.contains("op_desktop_clipboard_watch(on);"));
    assert!(DESKTOP_JS.contains("case \"clipboardChange\":"));
    assert!(
      DESKTOP_JS.contains("desktopClipboard[privateClipboardChanged]();")
    );
  }

  #[test]
  fn desktop_js_installs_file_drag_and_drop() {
    for ev in ["dragenter", "dragover", "dragleave", "drop"] {
      assert!(
        DESKTOP_JS.contains(&format!(
          "internals.defineEventHandler(BrowserWindowPrototype, \"{ev}\")"
        )),
        "{ev}"
      );
    }
    assert!(DESKTOP_JS.contains("case \"fileDrop\":"));
    assert!(DESKTOP_JS.contains("const type = FILE_DROP_EVENTS[ev.phase];"));
    assert!(DESKTOP_JS.contains(
      "BrowserWindowPrototype.startDrag = async function startDrag(item)"
    ));
    assert!(DESKTOP_JS.contains(
      "return await op_desktop_start_drag(this.windowId, [...files], icon);"
    ));
    assert!(
      DESKTOP_JS
        .contains("BrowserWindowPrototype.share = async function share(data)")
    );
  }

  #[test]
  fn desktop_js_installs_passkeys() {
    assert!(
      DESKTOP_JS.contains(r#"Object.defineProperty(desktop, "passkeys""#)
    );
    assert!(DESKTOP_JS.contains("op_desktop_passkey_capabilities()"));
    // Strings in, the envelope out: the JSON is passed through untouched.
    assert!(DESKTOP_JS.contains("typeof optionsJson !== \"string\""));
    assert!(DESKTOP_JS.contains(
      "op_desktop_passkey_request(\n      create,\n      passkeyWindowId(options),\n      optionsJson,"
    ));
    // The window defaults to 0 (focused); a BrowserWindow gives its id.
    assert!(DESKTOP_JS.contains("return 0; // focused window"));
    assert!(DESKTOP_JS.contains("return target.windowId;"));
  }

  #[test]
  fn desktop_js_installs_webauthn_provider() {
    // laufey API 63: the handler and the pending map live in DESKTOP_JS;
    // the ops only forward.
    assert!(
      DESKTOP_JS
        .contains(r#"Object.defineProperty(desktop, "setWebAuthnProvider""#)
    );
    assert!(DESKTOP_JS.contains(r#"case "webAuthnRequest": {"#));
    assert!(DESKTOP_JS.contains(r#"case "webAuthnCancel": {"#));
    // Anything but a usable answer is NotAllowedError, WebAuthn's own
    // refusal: a throw / rejection, a value of another shape, no handler.
    assert!(DESKTOP_JS.contains(
      r#"const WEBAUTHN_NOT_ALLOWED = '{"type":"error","name":"NotAllowedError"}';"#
    ));
    assert!(DESKTOP_JS.contains(
      "op_desktop_webauthn_provider_respond(id, json ?? WEBAUTHN_NOT_ALLOWED);"
    ));
    assert!(DESKTOP_JS.contains(
      "op_desktop_webauthn_provider_respond(ev.requestId, WEBAUTHN_NOT_ALLOWED);"
    ));
    // Replacing or removing the handler answers every pending ceremony
    // before the new handler is installed, and a late answer of the old
    // one is dropped (the controller identity check).
    assert!(
      DESKTOP_JS
        .contains("failPendingWebAuthn();\n    webAuthnHandler = handler;")
    );
    assert!(
      DESKTOP_JS
        .contains("if (pendingWebAuthn.get(id) !== controller) return;")
    );
    // A cancelled ceremony aborts the request's signal and forgets it.
    assert!(DESKTOP_JS.contains("request.signal = controller.signal;"));
    assert!(DESKTOP_JS.contains(
      "controller.abort(new DOMException(\"the ceremony ended\", \"AbortError\"));"
    ));
    // The three answer shapes, nothing else.
    for shape in [
      r#"case "credential": {"#,
      r#"case "error": {"#,
      r#"case "fallthrough":"#,
    ] {
      assert!(DESKTOP_JS.contains(shape), "{shape}");
    }
  }

  #[test]
  fn desktop_js_installs_authenticator() {
    // laufey API 64: Deno.desktop.authenticator, each status a typed error.
    assert!(
      DESKTOP_JS.contains(r#"Object.defineProperty(desktop, "authenticator""#)
    );
    assert!(DESKTOP_JS.contains("op_desktop_authenticator_capabilities()"));
    assert!(DESKTOP_JS.contains("op_desktop_authenticator_verify_user("));
    assert!(
      DESKTOP_JS
        .contains("const r = await op_desktop_authenticator_key(request);")
    );
    for (status, error) in [
      ("notFound", "Deno.errors.NotFound"),
      ("exists", "Deno.errors.AlreadyExists"),
      ("unavailable", "Deno.errors.NotSupported"),
      ("cancelled", "DOMException"),
      ("failed", "Error"),
    ] {
      let case = format!("case \"{status}\":\n        throw new {error}(");
      assert!(DESKTOP_JS.contains(&case), "{status}");
    }
    // laufey's tag rule, checked before the op; data as base64url, the
    // signature back as bytes; DER unless asked for raw.
    assert!(DESKTOP_JS.contains("/^[A-Za-z0-9._-]{1,128}$/"));
    assert!(DESKTOP_JS.contains("data: base64UrlEncode(data),"));
    assert!(DESKTOP_JS.contains("return base64UrlDecode(signature);"));
    assert!(DESKTOP_JS.contains(r#"const format = o.format ?? "der";"#));
    // verifyUser needs a prompt; a signature's prompt may be left to laufey.
    assert!(DESKTOP_JS.contains("authenticatorPrompt(o.prompt, true),"));
    assert!(
      DESKTOP_JS.contains("prompt: authenticatorPrompt(o.prompt, false),")
    );
  }

  #[test]
  fn desktop_js_installs_auth_session_and_main_thread() {
    assert!(
      DESKTOP_JS.contains(r#"Object.defineProperty(desktop, "authSession""#)
    );
    assert!(DESKTOP_JS.contains("op_desktop_auth_session_capabilities()"));
    // Exactly one callback; an error outcome becomes an AuthSessionError
    // with its code; the window option is shared with passkeys.
    assert!(
      DESKTOP_JS
        .contains("(scheme === undefined) === (callbackUrl === undefined)")
    );
    assert!(DESKTOP_JS.contains("error.name = \"AuthSessionError\";"));
    assert!(
      DESKTOP_JS
        .contains("throw authSessionError(outcome.code, outcome.message);")
    );
    assert!(DESKTOP_JS.contains(
      "op_desktop_auth_session_start(\n        passkeyWindowId(options),"
    ));
    // cancel() ends the running session (laufey API 43), false when none.
    assert!(DESKTOP_JS.contains("return op_desktop_auth_session_cancel();"));
    // runOnMainThread takes FFI pointers, resolves with a bigint.
    assert!(
      DESKTOP_JS
        .contains(r#"Object.defineProperty(desktop, "runOnMainThread""#)
    );
    assert!(DESKTOP_JS.contains("fn instanceof Deno.UnsafeFnPointer"));
    assert!(DESKTOP_JS.contains(
      "return BigInt(await op_desktop_run_on_main_thread(pointer, context));"
    ));
    // A JavaScript callback would make the UI thread wait for the
    // JavaScript thread: refused before the op.
    assert!(DESKTOP_JS.contains("if (fn instanceof Deno.UnsafeCallback) {"));
  }

  #[test]
  fn desktop_js_installs_scheme_registration() {
    assert!(DESKTOP_JS.contains("getSchemeOwner: {"));
    assert!(DESKTOP_JS.contains("registerScheme: {"));
    assert!(DESKTOP_JS.contains("op_desktop_get_scheme_owner(String(scheme))"));
    // `force` must be exactly `true`: a truthy non-boolean doesn't take a
    // scheme over.
    assert!(DESKTOP_JS.contains("options.force === true"));
    assert!(
      DESKTOP_JS.contains("op_desktop_register_scheme(String(scheme), force)")
    );
  }

  #[test]
  fn desktop_js_installs_navigator_permissions() {
    assert!(DESKTOP_JS.contains("navigator"));
    assert!(DESKTOP_JS.contains("permissions"));
    assert!(DESKTOP_JS.contains("PermissionStatus"));
  }

  #[test]
  fn desktop_js_installs_navigator_clipboard() {
    // Assert on code, not prose: every one of "navigator", "clipboard",
    // "readText" and "writeText" also appears in the comment block above the
    // implementation, so substring checks on those words alone would still
    // pass with the whole class deleted.
    assert!(
      DESKTOP_JS.contains("class Clipboard extends EventTarget"),
      "Clipboard must be a real EventTarget subclass"
    );
    assert!(
      DESKTOP_JS.contains("async readText()"),
      "readText must be defined on the class"
    );
    assert!(
      DESKTOP_JS.contains("async writeText(data)"),
      "writeText must be defined on the class"
    );
    // Installed as a prototype getter on Navigator, as in browsers, rather
    // than an own data property on the instance.
    assert!(
      DESKTOP_JS.contains("defineProperty(NavigatorPrototype, \"clipboard\""),
      "clipboard must be installed on Navigator.prototype"
    );
    // The constructor is not reachable, and the receiver is checked.
    assert!(
      DESKTOP_JS.contains("webidl.illegalConstructor()"),
      "Clipboard must not be constructible"
    );
    assert!(
      DESKTOP_JS.contains("webidl.assertBranded(this, ClipboardPrototype)"),
      "the text methods must assert a branded receiver"
    );
  }

  #[test]
  fn desktop_js_clipboard_awaits_the_ops() {
    // The ops are async so a slow clipboard owner can't freeze the runtime
    // (see op_desktop_read_clipboard_text). That only holds if the JS side
    // actually awaits them — dropping the `await` would return a pending
    // promise as the text and silently break `readText()`.
    assert!(
      DESKTOP_JS.contains("await op_desktop_read_clipboard_text()"),
      "readText must await the op"
    );
    assert!(
      DESKTOP_JS.contains("await op_desktop_write_clipboard_text(data)"),
      "writeText must await the op"
    );
  }

  #[test]
  fn desktop_js_installs_browser_window_constructor() {
    assert!(DESKTOP_JS.contains("Deno.BrowserWindow"));
    // The original BrowserWindow is wrapped so per-window state is
    // recorded.
    assert!(DESKTOP_JS.contains("windows.set"));
    assert!(DESKTOP_JS.contains(
      "internals.defineEventHandler(BrowserWindowPrototype, \"load\")"
    ));
    assert!(DESKTOP_JS.contains("case \"pageLoad\""));
    assert!(DESKTOP_JS.contains("dispatchEvent(new Event(\"load\"))"));
  }

  #[test]
  fn desktop_js_installs_match_media() {
    assert!(DESKTOP_JS.contains("BrowserWindowPrototype.matchMedia"));
    assert!(DESKTOP_JS.contains("class MediaQueryList "));
    assert!(DESKTOP_JS.contains("evalMediaQueryList"));
    assert!(DESKTOP_JS.contains("MediaQueryList.reeval(target)"));
    assert!(DESKTOP_JS.contains("case \"windowResize\""));
    assert!(DESKTOP_JS.contains("case \"windowMove\""));
  }

  #[test]
  fn desktop_js_interposes_on_native_registry_methods() {
    assert!(DESKTOP_JS.contains(
      "BrowserWindowPrototype.bind = function(name, fn, options = undefined)"
    ));
    assert!(
      DESKTOP_JS.contains("BrowserWindowPrototype.unbind = function(name)")
    );
    assert!(DESKTOP_JS.contains("TrayPrototype.destroy = function()"));
    assert!(DESKTOP_JS.contains(
      "const privateDesktopBind = Symbol.for(\"Deno_privateDesktopBind\")"
    ));
    assert!(DESKTOP_JS.contains(
      "const privateDesktopUnbind = Symbol.for(\"Deno_privateDesktopUnbind\")"
    ));
    assert!(DESKTOP_JS.contains(
      "BrowserWindowPrototype[privateDesktopBind].call(this, name, originsSpec);"
    ));
    // The handler learns the calling document only when it asked to.
    assert!(DESKTOP_JS.contains(
      "? await fn_({ origin: ev.origin, windowId: ev.windowId }, ...args)"
    ));
    assert!(DESKTOP_JS.contains(
      "BrowserWindowPrototype[privateDesktopUnbind].call(this, name)"
    ));
    assert!(DESKTOP_JS.contains("Deno_privateDesktopTrayDestroy"));
    assert!(
      DESKTOP_JS
        .contains("TrayPrototype[privateDesktopTrayDestroy].call(this)")
    );
  }

  // --- desktop_auto_update_js ---

  #[test]
  fn auto_update_js_inlines_version_as_json_literal() {
    let js = desktop_auto_update_js(Some("1.2.3"), false, None, true);
    // The version must be a JSON-quoted string, not a bare identifier:
    // we feed it through serde_json::to_string. A regression that
    // dropped the quoting would produce invalid JS for any non-trivial
    // version (e.g. `1.2.3-alpha`).
    assert!(
      js.contains(r#""1.2.3""#),
      "version must be quoted; got: {js}"
    );
    assert!(js.contains("const _version ="));
    assert!(js.contains("const _rolledBack = false"));
  }

  #[test]
  fn auto_update_js_serializes_none_as_null_literal() {
    let js = desktop_auto_update_js(None, true, None, false);
    assert!(js.contains("const _version = null"));
    assert!(js.contains("const _rolledBack = true"));
    assert!(js.contains("const _releaseBaseUrl = null"));
  }

  #[test]
  fn auto_update_js_inlines_release_base_url() {
    // The configured `desktop.release.baseUrl` is baked in as the default
    // `url` for `Deno.autoUpdate`, so a no-arg call uses it.
    let js = desktop_auto_update_js(
      Some("1.0.0"),
      false,
      Some("https://releases.example/app"),
      true,
    );
    assert!(
      js.contains(r#"const _releaseBaseUrl = "https://releases.example/app""#),
      "release base url must be quoted; got: {js}"
    );
    assert!(js.contains("url = _releaseBaseUrl"));
  }

  // Without a baked key nothing is fetched: the check stops before it is
  // scheduled, with one message.
  #[test]
  fn auto_update_js_without_a_key_never_checks() {
    let js = desktop_auto_update_js(Some("1.0.0"), false, None, false);
    assert!(js.contains("const _hasKey = false"));
    let gate = js.find("if (!_hasKey)").expect("the key gate");
    let fetch = js.find("fetch(base").expect("the manifest fetch");
    let schedule = js.find("setTimeout(check").expect("the schedule");
    assert!(gate < fetch && gate < schedule);
    assert!(js.contains("built without desktop.release.publicKey"));
    let js = desktop_auto_update_js(Some("1.0.0"), false, None, true);
    assert!(js.contains("const _hasKey = true"));
  }

  #[test]
  fn auto_update_js_blocks_non_https_manifest_url() {
    // Anti-downgrade defence: the auto-update path must refuse to
    // fetch its manifest over http://, gopher://, file://, etc. A
    // change that loosened this check is a security regression.
    let js = desktop_auto_update_js(Some("1.0.0"), false, None, true);
    assert!(js.contains("isHttpsUrl"));
    assert!(js.contains("https:"));
  }

  // DENEXT.md item 433: the update ops are taken off `core.ops` once the
  // script holds them, and the patch op gets the signed payload and its
  // signature (it checks them against the baked key), not a hash.
  #[test]
  fn auto_update_js_hides_its_ops_and_passes_the_signed_manifest() {
    let js = desktop_auto_update_js(Some("1.0.0"), false, None, true);
    for op in [
      "op_desktop_apply_patch",
      "op_desktop_verify_ed25519",
      "op_desktop_confirm_update",
    ] {
      let delete = format!("delete ops.{op};");
      let capture = js.find(&format!("    {op},")).expect(op);
      let hidden = js.find(&delete).expect(&delete);
      assert!(capture < hidden, "{op} is captured before it is deleted");
    }
    assert!(js.contains("op_desktop_apply_patch(patchBytes, signed, sig)"));
    assert!(js.contains("latest.json must be signed"));
  }

  // --- desktop_error_reporting_js ---

  #[test]
  fn error_reporting_js_quotes_url_and_version() {
    let js =
      desktop_error_reporting_js(Some("https://err.example/r"), Some("0.1.0"));
    assert!(js.contains(r#""https://err.example/r""#));
    assert!(js.contains(r#""0.1.0""#));
    // The URL must be referenced by the script body — otherwise the
    // emitted code would silently never POST.
    assert!(js.contains("_errorReportingUrl"));
  }

  #[test]
  fn error_reporting_js_handles_none_url() {
    let js = desktop_error_reporting_js(None, None);
    // null both — the handler short-circuits the POST but still shows
    // the alert.
    assert!(js.contains("const _errorReportingUrl = null"));
    assert!(js.contains("const _appVersion = null"));
  }

  #[test]
  fn error_reporting_js_never_blocks_the_js_thread() {
    // The error dialog must go through the async op: the blocking
    // `op_desktop_alert` parks the JS thread until the dialog is dismissed,
    // which wedged the entire runtime (timers, servers, signal handlers)
    // whenever nobody could click it — hidden window, headless child
    // (#36393). Errors must also always reach stderr, because in those runs
    // the dialog is invisible and stderr is the only surface left.
    let js = desktop_error_reporting_js(None, None);
    assert!(js.contains("op_desktop_alert_async"));
    assert!(!js.contains("op_desktop_alert(\"Application Error\""));
    assert!(js.contains("console.error"));
  }

  #[test]
  fn error_reporting_js_holds_the_process_open_for_the_dialog() {
    // The dialog is only reached by awaiting the op, so the handler has to
    // stop the runtime tearing down the moment it returns — otherwise the
    // dialog (and the exit that follows it) races process teardown and the
    // user sees nothing. `preventDefault()` hands us the default handling;
    // the exit below is then ours to perform.
    let js = desktop_error_reporting_js(None, None);
    assert!(
      js.contains("ev.preventDefault()"),
      "handler must prevent the runtime from terminating before the dialog"
    );
    assert!(
      js.contains("Deno.exit(1)"),
      "having prevented the default, the handler owns the exit"
    );
    // Both listeners must pass the event through, or `preventDefault` above
    // is unreachable for one of them. Counting `addEventListener` and
    // `handleError(` separately rather than matching an indented literal:
    // the previous form pinned the exact whitespace inside the template and
    // would have broken on a reformat that changed nothing real.
    assert_eq!(
      js.matches("addEventListener(").count(),
      2,
      "both the `error` and `unhandledrejection` listeners must be installed"
    );
    assert_eq!(
      js.matches("handleError(").count(),
      3,
      "one definition plus one call from each listener"
    );
    assert!(
      js.contains("function handleError(ev, err, message, stack)"),
      "the handler must receive the event so it can prevent the default"
    );
  }

  #[test]
  fn every_op_the_desktop_scripts_call_survives_bootstrap() {
    // The desktop scripts reach their ops through
    // `Deno[Deno.internal].core.ops`, and bootstrap (`removeImportedOps` in
    // runtime/js/99_main.js) deletes every op that is not listed in
    // NOT_IMPORTED_OPS. An op missing from that list is `undefined` by the
    // time the script runs: `op_desktop_alert_async` was, so the
    // uncaught-error handler threw inside itself and the error dialog never
    // showed.
    const MAIN_JS: &str = include_str!("../../runtime/js/99_main.js");
    let start = MAIN_JS
      .find("const NOT_IMPORTED_OPS = [")
      .expect("NOT_IMPORTED_OPS in 99_main.js");
    let end = start + MAIN_JS[start..].find("];").expect("end of the list");
    let preserved = &MAIN_JS[start..end];
    let scripts = [
      DESKTOP_JS.to_string(),
      desktop_error_reporting_js(Some("https://err.example/r"), Some("1.0.0")),
      desktop_auto_update_js(
        Some("1.0.0"),
        false,
        Some("https://up.example/"),
        true,
      ),
    ];
    let mut checked = 0;
    for script in &scripts {
      let mut rest = script.as_str();
      while let Some(i) = rest.find("op_desktop_") {
        let tail = &rest[i..];
        let len = tail
          .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
          .unwrap_or(tail.len());
        let op = &tail[..len];
        assert!(
          preserved.contains(&format!("\"{op}\"")),
          "{op} is called by a desktop script but removed at bootstrap: \
           add it to NOT_IMPORTED_OPS in runtime/js/99_main.js"
        );
        checked += 1;
        rest = &tail[len..];
      }
    }
    assert!(checked > 10, "found only {checked} op references");
  }

  #[test]
  fn desktop_js_installs_api74_surface() {
    for needle in [
      "op_desktop_is_app_active,",
      "op_desktop_get_accessibility_settings,",
      "op_desktop_webview_download_url,",
      "Symbol.for(\"Deno_privateDesktopDownloadUrl\")",
      "BrowserWindowPrototype.downloadURL = function downloadURL(",
      "downloadURL(url, options = undefined) {",
      "internals.defineEventHandler(desktop, \"activate\");",
      "internals.defineEventHandler(desktop, \"deactivate\");",
      "internals.defineEventHandler(desktop, \"accessibilitychange\");",
      "value: function isActive() {",
      "value: function onActivate(listener) {",
      "value: function onDeactivate(listener) {",
      "value: function getAccessibilitySettings() {",
      "value: function onAccessibilityChange(listener) {",
      "case \"appActivation\": {",
      "case \"accessibilityChanged\": {",
    ] {
      assert!(
        DESKTOP_JS.contains(needle),
        "expected DESKTOP_JS to contain {needle:?}"
      );
    }
  }

  #[test]
  fn error_reporting_js_listens_for_unhandledrejection() {
    // Both `error` and `unhandledrejection` events must be hooked
    // — missing either would let half of all user-code failures fall
    // out the bottom of the runtime without notification.
    let js = desktop_error_reporting_js(None, None);
    assert!(js.contains("\"error\""));
    assert!(js.contains("\"unhandledrejection\""));
  }

  // --- helpers ---

  /// Return a window of DESKTOP_JS around the first occurrence of `needle`,
  /// covering ~10 lines on each side. Useful for asserting "the region
  /// near this token contains a try/catch" without coupling the test
  /// to a precise line range.
  fn locate_around(hay: &str, needle: &str) -> String {
    // The first occurrence of DENO_DESKTOP_MUX_WS in DESKTOP_JS is
    // inside a comment block; the *code* occurrence is the second. We
    // want the window around the code path, so search after the first.
    let first = hay.find(needle).unwrap_or_else(|| {
      panic!("needle {needle:?} not found in DESKTOP_JS");
    });
    let idx = hay[first + needle.len()..]
      .find(needle)
      .map(|i| first + needle.len() + i)
      .unwrap_or(first);
    let start = idx.saturating_sub(500);
    let end = (idx + needle.len() + 500).min(hay.len());
    hay[start..end].to_string()
  }
}
