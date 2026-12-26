// Copyright 2018-2026 the Deno authors. MIT license.
// Utilities shared between `build.rs` and the rest of the crate.

use deno_core::Extension;
use deno_core::extension;

#[cfg(not(feature = "ext-webrtc"))]
#[deno_core::op2(fast)]
fn op_webrtc_data_globals() {}

extension!(runtime,
  deps = [
    deno_webidl,
    deno_tls,
    deno_web,
    deno_fetch,
    deno_cache,
    deno_websocket,
    deno_webstorage,
    deno_crypto,
    deno_node,
    deno_net,
    deno_napi,
    deno_http,
    deno_io,
    deno_fs,
    deno_bundle_runtime
  ],
  esm_entry_point = "ext:runtime/90_deno_ns.js",
  esm = [
    dir "js",
    "90_deno_ns.js",
    "97_navigator_user_agent_data.js",
    "98_global_scope_shared.js",
    "98_global_scope_window.js",
    "98_global_scope_worker.js"
  ],
  lazy_loaded_js = [
    dir "js",
    "01_errors.js",
    "01_version.ts",
    "06_util.js",
    "10_permissions.js",
    "11_workers.js",
    "40_fs_events.js",
    "40_tty.js",
    "41_prompt.js",
  ],
  customizer = |ext: &mut Extension| {
    #[allow(unused_imports, reason = "used when slim stubs or main js are enabled")]
    use deno_core::ExtensionFileSource;

    // Register lightweight throwing stubs for any optional extension compiled
    // out of slim builds (`denort-slim`) so runtime bootstrap and dynamic API
    // access produce a clear, actionable `--full-runtime` error.
    #[cfg(not(feature = "ext-ffi"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_ffi/00_ffi.js",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/ffi.js"),
      ),
    );
    #[cfg(not(feature = "ext-kv"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_kv/01_db.ts",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/kv.js"),
      ),
    );
    #[cfg(not(feature = "ext-cron"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_cron/01_cron.ts",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/cron.js"),
      ),
    );
    #[cfg(not(feature = "ext-sql"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_sql/01_sql.js",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/sql.js"),
      ),
    );
    #[cfg(not(feature = "ext-pty"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_pty/01_pty.js",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/pty.js"),
      ),
    );
    #[cfg(not(feature = "ext-webrtc"))]
    {
      ext.ops.to_mut().push(op_webrtc_data_globals());
      ext.lazy_loaded_js_files.to_mut().push(
        ExtensionFileSource::loaded_during_snapshot(
          "ext:deno_webrtc/00_frontend.js",
          concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/webrtc.js"),
        ),
      );
    }
    #[cfg(not(feature = "ext-webgpu"))]
    {
      ext.lazy_loaded_js_files.to_mut().push(
        ExtensionFileSource::loaded_during_snapshot(
          "ext:deno_webgpu/00_init.js",
          concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/webgpu_init.js"),
        ),
      );
      ext.lazy_loaded_esm_files.to_mut().push(
        ExtensionFileSource::loaded_during_snapshot(
          "ext:deno_webgpu/01_webgpu.js",
          concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/webgpu_esm.js"),
        ),
      );
    }
    #[cfg(not(feature = "ext-canvas"))]
    {
      ext.lazy_loaded_js_files.to_mut().push(
        ExtensionFileSource::loaded_during_snapshot(
          "ext:deno_canvas/02_surface.js",
          concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/surface.js"),
        ),
      );
      ext.lazy_loaded_esm_files.to_mut().push(
        ExtensionFileSource::loaded_during_snapshot(
          "ext:deno_canvas/01_canvas.js",
          concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/canvas_esm.js"),
        ),
      );
    }
    #[cfg(not(feature = "ext-image"))]
    ext.lazy_loaded_esm_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_image/01_image.js",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/image_esm.js"),
      ),
    );
    #[cfg(not(feature = "ext-midi"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_midi/01_midi.js",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/midi.js"),
      ),
    );
    #[cfg(not(feature = "ext-opfs"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_opfs/00_frontend.js",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/slim_stubs/opfs.js"),
      ),
    );
    #[cfg(not(feature = "ext-html-rewriter"))]
    ext.lazy_loaded_js_files.to_mut().push(
      ExtensionFileSource::loaded_during_snapshot(
        "ext:deno_html_rewriter/01_html_rewriter.js",
        concat!(
          env!("CARGO_MANIFEST_DIR"),
          "/js/slim_stubs/html_rewriter.js"
        ),
      ),
    );

    #[cfg(not(feature = "exclude_runtime_main_js"))]
    {
      // `flags.js` is an ad-hoc inline source that lives only in the snapshot
      // (it's evaluated during snapshot creation and reachable through the
      // snapshot blob at runtime).
      ext.esm_files.to_mut().push(ExtensionFileSource::loaded_from_memory_during_snapshot(
        "ext:deno_features/flags.js",
        deno_features::JS_SOURCE,
      ));
      // 99_main.js is the snapshot's ESM entry point; its source is loaded
      // from disk only during snapshot creation, so we don't duplicate it in
      // the final binary's `.rodata`.
      ext.esm_files.to_mut().push(ExtensionFileSource::loaded_during_snapshot(
        "ext:runtime_main/js/99_main.js",
        concat!(env!("CARGO_MANIFEST_DIR"), "/js/99_main.js"),
      ));
      ext.esm_entry_point = Some("ext:runtime_main/js/99_main.js");
    }
  }
);
