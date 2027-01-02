// Every `Deno.desktop` op stays reachable in a plain `deno run`: the ops in
// NOT_IMPORTED_OPS (runtime/js/99_main.js) survive `removeImportedOps()` so
// the desktop runtime's post-bootstrap JS can call them, which means any code
// can call them through `Deno[Deno.internal].core.ops`. Outside a desktop app
// each must be inert: no dialog, no window, no clipboard, no OS registration,
// no file, no network, no panic and no promise that keeps the process alive;
// it answers "not supported", an empty value or a refusal. This runs with no
// permissions.
//
// Guard: every desktop op and class the runtime exposes must have a case
// below, and every case must still name an exposed op. A new op in
// NOT_IMPORTED_OPS without a case here fails this test (the Rust test
// `desktop_ops_inert_spec_covers_not_imported_ops` checks the same against
// 99_main.js's list).
const core = Deno[Deno.internal].core;
const ops = core.ops;

const isDesktop = (name) =>
  name.startsWith("op_desktop_") ||
  ["BrowserWindow", "Dock", "Tray", "Notification"].includes(name);

function show(value) {
  if (value === undefined) return "undefined";
  if (value instanceof Uint8Array) return `Uint8Array(${value.length})`;
  return JSON.stringify(value);
}

function describe(e) {
  const message = String(e?.message ?? e).split("\n")[0];
  return `${e?.name ?? typeof e}: ${message}`;
}

async function outcome(fn) {
  try {
    return `-> ${show(await fn())}`;
  } catch (e) {
    return `throws ${describe(e)}`;
  }
}

const png = new Uint8Array([
  0x89,
  0x50,
  0x4e,
  0x47,
  0x0d,
  0x0a,
  0x1a,
  0x0a,
  0,
  0,
  0,
  0,
]);

// Ordered as in NOT_IMPORTED_OPS. Each case calls the op the way its
// `Deno.desktop` wrapper would, with arguments that would act in an app.
const cases = {
  // Needs --allow-ffi and write access first (desktop_auto_update_patch has
  // the rest).
  op_desktop_apply_patch: () =>
    ops.op_desktop_apply_patch(new Uint8Array(4), "{}", "AAAA"),
  op_desktop_confirm_update: () => ops.op_desktop_confirm_update(),
  op_desktop_verify_ed25519: () =>
    ops.op_desktop_verify_ed25519("AAAA", "AAAA", new Uint8Array(1)),
  // First call wins; DESKTOP_JS makes it before any app code runs.
  op_desktop_init: async () => {
    const first = await outcome(() =>
      ops.op_desktop_init(Symbol("brand"), () => {})
    );
    const again = await outcome(() =>
      ops.op_desktop_init(Symbol("brand"), () => {})
    );
    return `${first}; again ${again}`;
  },
  op_desktop_recv_event: () => ops.op_desktop_recv_event(),
  op_desktop_take_launch_targets: () => ops.op_desktop_take_launch_targets(),
  op_desktop_subscribe_launch_events: () =>
    ops.op_desktop_subscribe_launch_events("openurl"),
  op_desktop_browser_links: () => ops.op_desktop_browser_links(),
  op_desktop_get_scheme_owner: () => ops.op_desktop_get_scheme_owner("myapp"),
  op_desktop_register_scheme: () =>
    ops.op_desktop_register_scheme("myapp", true),
  op_desktop_passkey_capabilities: () => ops.op_desktop_passkey_capabilities(),
  op_desktop_passkey_request: () =>
    ops.op_desktop_passkey_request(true, 0, "{}"),
  op_desktop_auth_session_capabilities: () =>
    ops.op_desktop_auth_session_capabilities(),
  op_desktop_auth_session_start: () =>
    ops.op_desktop_auth_session_start(
      0,
      "https://example.com/authorize",
      "myapp",
      true,
    ),
  op_desktop_auth_session_cancel: () => ops.op_desktop_auth_session_cancel(),
  // Needs --allow-ffi before it looks at anything else (ffi.js has the
  // rest).
  op_desktop_run_on_main_thread: () =>
    ops.op_desktop_run_on_main_thread(null, null),
  op_desktop_resolve_bind_call: () => ops.op_desktop_resolve_bind_call(1, null),
  op_desktop_reject_bind_call: () => ops.op_desktop_reject_bind_call(1, "x"),
  op_desktop_alert: () => ops.op_desktop_alert("title", "message"),
  op_desktop_alert_async: () =>
    ops.op_desktop_alert_async("Application Error", "message"),
  op_desktop_confirm: () => ops.op_desktop_confirm("message"),
  op_desktop_prompt: () => ops.op_desktop_prompt("message", "default"),
  op_desktop_read_clipboard_text: () => ops.op_desktop_read_clipboard_text(),
  op_desktop_write_clipboard_text: () =>
    ops.op_desktop_write_clipboard_text("text"),
  op_desktop_clipboard_capabilities: () =>
    ops.op_desktop_clipboard_capabilities(),
  op_desktop_read_clipboard_html: () => ops.op_desktop_read_clipboard_html(),
  op_desktop_write_clipboard_html: () =>
    ops.op_desktop_write_clipboard_html("<b>x</b>", "x"),
  op_desktop_read_clipboard_image: () => ops.op_desktop_read_clipboard_image(),
  op_desktop_write_clipboard_image: () =>
    ops.op_desktop_write_clipboard_image(png),
  op_desktop_read_clipboard_formats: () =>
    ops.op_desktop_read_clipboard_formats(),
  op_desktop_clipboard_watch: () => ops.op_desktop_clipboard_watch(true),
  op_desktop_start_drag: () =>
    ops.op_desktop_start_drag(0, ["/etc/hosts"], new Uint8Array()),
  // Open, then wait on and cancel what it returned.
  op_desktop_file_dialog_open: async () => {
    const rid = ops.op_desktop_file_dialog_open({
      title: "t",
      files: true,
      multiple: true,
    });
    const cancelled = ops.op_desktop_file_dialog_cancel(rid);
    const result = await ops.op_desktop_file_dialog_wait(rid);
    return `rid ${rid}, cancel ${cancelled}, wait ${show(result)}`;
  },
  op_desktop_file_dialog_wait: () => ops.op_desktop_file_dialog_wait(999),
  op_desktop_file_dialog_cancel: () => ops.op_desktop_file_dialog_cancel(999),
  // Outside a desktop app: answered "failed" at once, no dialog.
  op_desktop_message_box: () =>
    ops.op_desktop_message_box({ message: "m", buttons: ["OK"] }),
  op_desktop_system_capabilities: () => ops.op_desktop_system_capabilities(),
  op_desktop_platform_features: () => ops.op_desktop_platform_features(),
  // Outside a desktop app: false, whatever the URL and the run permission.
  op_desktop_open_external: () =>
    ops.op_desktop_open_external("https://example.com/"),
  op_desktop_title_bar_preferences: () =>
    ops.op_desktop_title_bar_preferences(),
  op_desktop_secret_supported: () => ops.op_desktop_secret_supported(),
  op_desktop_secret_request: () =>
    ops.op_desktop_secret_request({
      op: "set",
      service: "dev.deno.inert",
      account: "a",
      value: "v",
    }),
  op_desktop_system_stats_supported: () =>
    ops.op_desktop_system_stats_supported(),
  // A sampler opens nothing of the OS's; sampling is refused without sys.
  op_desktop_system_stats_open: () => {
    const rid = ops.op_desktop_system_stats_open();
    ops.op_desktop_system_stats_close(rid);
    return typeof rid;
  },
  op_desktop_system_stats_close: () =>
    ops.op_desktop_system_stats_close(0x7fffffff),
  op_desktop_system_stats_check: () => ops.op_desktop_system_stats_check(),
  op_desktop_system_stats: async () => {
    const rid = ops.op_desktop_system_stats_open();
    try {
      return await ops.op_desktop_system_stats(rid, true, false);
    } finally {
      ops.op_desktop_system_stats_close(rid);
    }
  },
  op_desktop_register_shortcut: () =>
    ops.op_desktop_register_shortcut("CmdOrCtrl+Shift+K"),
  op_desktop_unregister_shortcut: () =>
    ops.op_desktop_unregister_shortcut("CmdOrCtrl+Shift+K"),
  op_desktop_unregister_all_shortcuts: () =>
    ops.op_desktop_unregister_all_shortcuts(),
  op_desktop_list_shortcuts: () => ops.op_desktop_list_shortcuts(),
  op_desktop_canonical_accelerator: () =>
    ops.op_desktop_canonical_accelerator("CmdOrCtrl+Shift+K"),
  op_desktop_get_launch_at_login: () => ops.op_desktop_get_launch_at_login(),
  op_desktop_set_launch_at_login: () =>
    ops.op_desktop_set_launch_at_login(true),
  op_desktop_devtools_enabled: () => ops.op_desktop_devtools_enabled(0),
  op_desktop_menu_capabilities: () => ops.op_desktop_menu_capabilities(),
  op_desktop_notification_capabilities: () =>
    ops.op_desktop_notification_capabilities(),
  op_desktop_schedule_notification: () =>
    ops.op_desktop_schedule_notification({
      tag: "t",
      title: "title",
      body: "body",
      at: Date.now() + 60_000,
      actions: [],
    }, null),
  op_desktop_list_scheduled_notifications: () =>
    ops.op_desktop_list_scheduled_notifications(),
  op_desktop_cancel_notification: () => ops.op_desktop_cancel_notification("t"),
  op_desktop_list_delivered_notifications: () =>
    ops.op_desktop_list_delivered_notifications(),
  op_desktop_remove_delivered_notifications: () =>
    ops.op_desktop_remove_delivered_notifications(["t"]),
  op_desktop_share: () =>
    ops.op_desktop_share(1, {
      title: "title",
      text: "text",
      url: "https://example.com/",
      files: [],
    }),
  op_desktop_set_user_activity: () =>
    ops.op_desktop_set_user_activity(
      JSON.stringify({ type: "com.example.view", title: "title" }),
    ),
  op_desktop_next_user_activity: () => ops.op_desktop_next_user_activity(),
  // The destination is operator config, never the caller's (see
  // desktop_error_report_no_escape).
  op_desktop_send_error_report: () =>
    ops.op_desktop_send_error_report("report"),
  op_desktop_request_notification_permission: () =>
    ops.op_desktop_request_notification_permission(false),
  op_desktop_query_notification_permission: () =>
    ops.op_desktop_query_notification_permission(),
  op_desktop_screens: () => ops.op_desktop_screens(),
  // laufey API 60 (DENEXT.md item 463).
  op_desktop_window_order: () => ops.op_desktop_window_order(),
  op_desktop_pointer: () => ops.op_desktop_pointer(),
  op_desktop_window_capabilities: () => ops.op_desktop_window_capabilities(),
  // laufey API 74: app activation & OS accessibility settings.
  op_desktop_is_app_active: () => ops.op_desktop_is_app_active(),
  op_desktop_get_accessibility_settings: () =>
    ops.op_desktop_get_accessibility_settings(),
  // laufey API 61 (the native tree, DENEXT.md item 513).
  op_desktop_native_tree_commit: () =>
    ops.op_desktop_native_tree_commit(1, new Uint8Array(16)),
  // laufey API 50 (DENEXT.md item 183).
  op_desktop_tray_capabilities: () => ops.op_desktop_tray_capabilities(),
  op_desktop_window_level_code: () =>
    ops.op_desktop_window_level_code("status"),
  op_desktop_speak: () => ops.op_desktop_speak({ text: "hello" }),
  op_desktop_stop_speaking: () => ops.op_desktop_stop_speaking(),
  op_desktop_speech_voices: () => ops.op_desktop_speech_voices(),
  op_desktop_speech_recognition_start: () =>
    ops.op_desktop_speech_recognition_start(null, false, true),
  op_desktop_speech_recognition_stop: () =>
    ops.op_desktop_speech_recognition_stop(),
  op_desktop_speech_recognition_locales: () =>
    ops.op_desktop_speech_recognition_locales(),
  op_desktop_quit: () => ops.op_desktop_quit(),
  op_desktop_answer_quit_request: () =>
    ops.op_desktop_answer_quit_request(false),
  op_desktop_quit_request_pending: () => ops.op_desktop_quit_request_pending(),
  op_desktop_set_quit_on_last_window_closed: () =>
    ops.op_desktop_set_quit_on_last_window_closed(false),
  op_desktop_close_reply: () => ops.op_desktop_close_reply(1, true),
  // Outside a desktop app: nothing is reported, answered or shown.
  op_desktop_set_will_navigate: () => ops.op_desktop_set_will_navigate(true),
  op_desktop_answer_will_navigate: () =>
    ops.op_desktop_answer_will_navigate(1, 2),
  op_desktop_set_app_menu: () =>
    ops.op_desktop_set_app_menu([{ submenu: { label: "File", items: [] } }]),
  // Embedded web views (laufey API 58): no view exists, nothing loads.
  op_desktop_webview_capabilities: () => ops.op_desktop_webview_capabilities(),
  op_desktop_webview_set_bounds: () =>
    ops.op_desktop_webview_set_bounds(1, 0, 0, 10, 10),
  op_desktop_webview_set_visible: () =>
    ops.op_desktop_webview_set_visible(1, true),
  op_desktop_webview_navigate: () =>
    ops.op_desktop_webview_navigate(1, "https://example.com/"),
  op_desktop_webview_command: () => ops.op_desktop_webview_command(1, 1),
  op_desktop_webview_state: () => ops.op_desktop_webview_state(1),
  op_desktop_webview_evaluate: () => ops.op_desktop_webview_evaluate(1, "1+1"),
  op_desktop_webview_capture: () => ops.op_desktop_webview_capture(1, 0, 90, 0),
  op_desktop_webview_close: () => ops.op_desktop_webview_close(1),
  op_desktop_webview_set_z_order: () =>
    ops.op_desktop_webview_set_z_order(1, 2),
  op_desktop_webview_set_zoom: () => ops.op_desktop_webview_set_zoom(1, 1.5),
  op_desktop_webview_get_zoom: () => ops.op_desktop_webview_get_zoom(1),
  op_desktop_webview_find: () =>
    ops.op_desktop_webview_find(1, "text", true, false),
  op_desktop_webview_stop_find: () => ops.op_desktop_webview_stop_find(1),
  op_desktop_webview_open_devtools: () =>
    ops.op_desktop_webview_open_devtools(1),
  op_desktop_webview_print: () => ops.op_desktop_webview_print(1),
  op_desktop_webview_set_forward_keys: () =>
    ops.op_desktop_webview_set_forward_keys(1, ["CmdOrCtrl+1"]),
  // ("save" asks for write permission before anything else.)
  op_desktop_webview_download_control: () =>
    ops.op_desktop_webview_download_control(1, 1, "cancel", null),
  op_desktop_webview_permission_respond: () =>
    ops.op_desktop_webview_permission_respond(1, 1, true),
  op_desktop_webview_load_file: () =>
    ops.op_desktop_webview_load_file(
      1,
      "file:///tmp/index.html",
      "file:///tmp",
    ),
  op_desktop_webview_security_info: () =>
    ops.op_desktop_webview_security_info(1),
  op_desktop_webview_cert_error_respond: () =>
    ops.op_desktop_webview_cert_error_respond(1, 1, false),
  op_desktop_webview_terminate_process: () =>
    ops.op_desktop_webview_terminate_process(1),
  op_desktop_webview_process_info: () => ops.op_desktop_webview_process_info(1),
  op_desktop_webview_set_privacy_policy: () =>
    ops.op_desktop_webview_set_privacy_policy({
      blockThirdPartyCookies: true,
      globalPrivacyControl: true,
    }),
  op_desktop_webview_set_inspectable: () =>
    ops.op_desktop_webview_set_inspectable(1, false),
  op_desktop_webview_is_inspectable: () =>
    ops.op_desktop_webview_is_inspectable(1),
  op_desktop_webview_print_to_pdf: () =>
    ops.op_desktop_webview_print_to_pdf(1, null),
  op_desktop_webview_set_muted: () => ops.op_desktop_webview_set_muted(1, true),
  op_desktop_webview_is_muted: () => ops.op_desktop_webview_is_muted(1),
  op_desktop_webview_toggle_pip: () => ops.op_desktop_webview_toggle_pip(1),
  op_desktop_webview_get_media_state: () =>
    ops.op_desktop_webview_get_media_state(1),
  op_desktop_webview_enable_cdp: () => ops.op_desktop_webview_enable_cdp(1),
  op_desktop_webview_disable_cdp: () => ops.op_desktop_webview_disable_cdp(1),
  op_desktop_webview_extension_load: () =>
    ops.op_desktop_webview_extension_load(null, "/tmp/ext"),
  op_desktop_webview_extension_list: () =>
    ops.op_desktop_webview_extension_list(null),
  op_desktop_webview_extension_set_enabled: () =>
    ops.op_desktop_webview_extension_set_enabled(null, "ext-1", true),
  op_desktop_webview_extension_remove: () =>
    ops.op_desktop_webview_extension_remove(null, "ext-1"),
  op_desktop_webview_extension_open_popup: () =>
    ops.op_desktop_webview_extension_open_popup(null, "ext-1", 1),
  op_desktop_webview_extension_respond_permission: () =>
    ops.op_desktop_webview_extension_respond_permission(1, false),
  op_desktop_webview_set_suspended: () =>
    ops.op_desktop_webview_set_suspended(1, true),
  op_desktop_webview_is_suspended: () => ops.op_desktop_webview_is_suspended(1),
  op_desktop_webview_capture_ex: () =>
    ops.op_desktop_webview_capture_ex(1, '{"fullPage":true}'),
  op_desktop_webview_list_cookies: () =>
    ops.op_desktop_webview_list_cookies(null, null),
  op_desktop_webview_delete_cookie: () =>
    ops.op_desktop_webview_delete_cookie(
      null,
      '{"name":"sid","domain":"example.com"}',
    ),
  op_desktop_webview_set_now_playing: () =>
    ops.op_desktop_webview_set_now_playing(1, '{"title":"Track"}'),
  op_desktop_webview_pause_all_media_playback: () =>
    ops.op_desktop_webview_pause_all_media_playback(1),
  op_desktop_webview_set_media_playback_suspended: () =>
    ops.op_desktop_webview_set_media_playback_suspended(1, true),
  op_desktop_webview_download_url: () =>
    ops.op_desktop_webview_download_url(
      1,
      "https://example.com/file.zip",
      null,
    ),
  op_desktop_menu_snapshot: () => ops.op_desktop_menu_snapshot(0, 0),
  // The WebAuthn provider (laufey API 63) and the platform authenticator
  // (laufey API 64): no backend, so no hook, nothing to verify or sign.
  op_desktop_set_webauthn_provider: () =>
    ops.op_desktop_set_webauthn_provider(true, true, false),
  op_desktop_webauthn_provider_respond: () =>
    ops.op_desktop_webauthn_provider_respond(1, '{"type":"fallthrough"}'),
  op_desktop_authenticator_capabilities: () =>
    ops.op_desktop_authenticator_capabilities(),
  op_desktop_authenticator_verify_user: () =>
    ops.op_desktop_authenticator_verify_user(0, "Verify it's you", "", 0),
  op_desktop_authenticator_key: () =>
    ops.op_desktop_authenticator_key({ op: "get", tag: "example.com.1" }),
  // Clearing web view browsing data and the default browser (laufey API
  // 65): no backend, so no engine to clear and nothing asked of the OS. The
  // default browser checks unscoped --allow-sys first (sys.js has the
  // granted side).
  op_desktop_webview_clear_data: () =>
    ops.op_desktop_webview_clear_data({ kinds: ["cookies"], sinceMs: 0 }),
  op_desktop_default_browser_status: () =>
    ops.op_desktop_default_browser_status(),
  op_desktop_set_default_browser: () => ops.op_desktop_set_default_browser(),
  // Content blocking and the autofill hook (laufey API 66 and 67): no
  // backend, so no engine to compile or apply a rule list and no hook.
  op_desktop_content_rule_actions: () => ops.op_desktop_content_rule_actions(),
  op_desktop_content_rules_compile: () =>
    ops.op_desktop_content_rules_compile("ads", "[]"),
  op_desktop_content_rules_remove: () =>
    ops.op_desktop_content_rules_remove("ads"),
  op_desktop_content_rules_set: () =>
    ops.op_desktop_content_rules_set(1, ["ads"]),
  op_desktop_content_rules_set_partition: () =>
    ops.op_desktop_content_rules_set_partition("webview:default", []),
  op_desktop_content_rules_allow_sites: () =>
    ops.op_desktop_content_rules_allow_sites(1, ["example.com"]),
  op_desktop_content_rules_blocked_count: () =>
    ops.op_desktop_content_rules_blocked_count(1),
  op_desktop_autofill_capabilities: () =>
    ops.op_desktop_autofill_capabilities(),
  op_desktop_set_autofill_handler: () =>
    ops.op_desktop_set_autofill_handler(true),
  op_desktop_autofill_respond: () =>
    ops.op_desktop_autofill_respond(1, '{"kind":"none"}'),
  // FedCM (laufey API 68): no backend, so no request ever reaches a
  // handler and none can be answered.
  op_desktop_fedcm_capabilities: () => ops.op_desktop_fedcm_capabilities(),
  op_desktop_set_fedcm_handler: () => ops.op_desktop_set_fedcm_handler(true),
  op_desktop_fedcm_respond: () =>
    ops.op_desktop_fedcm_respond(1, '{"cancel":true}'),
  // The updater ops (desktop_update_ops_inert has the detail).
  op_desktop_app_update_info: () => ops.op_desktop_app_update_info().configured,
  op_desktop_app_update_check: () =>
    ops.op_desktop_app_update_check(new Uint8Array(2), false),
  op_desktop_app_update_begin: () => ops.op_desktop_app_update_begin(),
  op_desktop_app_update_write: () =>
    ops.op_desktop_app_update_write(new Uint8Array(1)),
  op_desktop_app_update_finish: () => ops.op_desktop_app_update_finish(),
  op_desktop_app_update_abort: () => ops.op_desktop_app_update_abort(),
  op_desktop_app_update_stage: () => ops.op_desktop_app_update_stage(false),
  op_desktop_app_update_apply: () => ops.op_desktop_app_update_apply(),
  op_desktop_app_update_confirm: () => ops.op_desktop_app_update_confirm(),
  // The native classes refuse to construct (they used to panic).
  BrowserWindow: () => new ops.BrowserWindow({ width: 10, height: 10 }),
  Dock: () => new ops.Dock(),
  Tray: () => new ops.Tray(),
  Notification: () => new ops.Notification("title", { body: "body" }),
};

const exposed = Object.keys(ops).filter(isDesktop);
const uncovered = exposed.filter((name) => !(name in cases));
const stale = Object.keys(cases).filter((name) => !exposed.includes(name));
for (const name of uncovered) console.log(`UNCOVERED ${name}`);
for (const name of stale) console.log(`STALE ${name}`);

for (const [name, fn] of Object.entries(cases)) {
  if (stale.includes(name)) continue;
  console.log(`${name} ${await outcome(fn)}`);
}
console.log(`${exposed.length} exposed, ${uncovered.length} uncovered`);
if (uncovered.length || stale.length) Deno.exit(1);
