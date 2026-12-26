// Copyright 2026 the Denext authors. MIT license.
// Static detector for whether a `deno compile` target needs the full `denort`
// runtime (with heavy optional extensions: WebGPU, WebRTC, Canvas, Image, MIDI,
// FFI, KV, Cron, OpenTelemetry, HTMLRewriter, OPFS, PTY, Deno.SQL) or can use
// `denort-slim` (full V8 + 100% Node.js compat + Web Standards + Deno core +
// kernel sandbox, without those optional extensions).
//
// Conservative by design: any false positive merely selects full `denort`,
// never breaks a working application.

use deno_graph::ModuleGraph;
use deno_runtime::deno_telemetry::OtelConsoleConfig;

use crate::args::CliOptions;
use crate::args::CompileFlags;

/// Selected runtime variant for `deno compile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeSelection {
  /// Use `denort-slim` (no heavy optional extensions referenced).
  Slim,
  /// Use full `denort`, along with the human-readable reason it was chosen.
  Full(String),
}

impl RuntimeSelection {
  pub fn is_slim(&self) -> bool {
    matches!(self, Self::Slim)
  }
}

/// Unstable feature names that imply a heavy optional extension.
const FULL_UNSTABLE_FEATURES: &[&str] =
  &["kv", "cron", "webgpu", "html-rewriter", "otel", "ffi"];

/// Standalone identifier tokens whose presence anywhere in JS/TS source
/// conservatively selects full `denort`.
const OPTIONAL_IDENTIFIERS: &[(&str, &str)] = &[
  // deno_kv
  ("openKv", "Deno.openKv"),
  ("AtomicOperation", "Deno.Kv"),
  ("KvU64", "Deno.Kv"),
  ("KvListIterator", "Deno.Kv"),
  // deno_ffi
  ("dlopen", "Deno.dlopen (FFI)"),
  ("UnsafeCallback", "Deno.UnsafeCallback (FFI)"),
  ("UnsafePointer", "Deno.UnsafePointer (FFI)"),
  ("UnsafePointerView", "Deno.UnsafePointerView (FFI)"),
  ("UnsafeFnPointer", "Deno.UnsafeFnPointer (FFI)"),
  // deno_pty
  ("openPty", "Deno.openPty"),
  // deno_html_rewriter
  ("HTMLRewriter", "HTMLRewriter"),
  // deno_canvas
  ("OffscreenCanvas", "OffscreenCanvas"),
  ("ImageBitmapRenderingContext", "ImageBitmapRenderingContext"),
  ("UnsafeWindowSurface", "Deno.UnsafeWindowSurface"),
  // deno_image
  ("createImageBitmap", "createImageBitmap"),
  ("ImageBitmap", "ImageBitmap"),
  // deno_midi
  ("requestMIDIAccess", "Web MIDI"),
  ("MIDIAccess", "Web MIDI"),
  ("MIDIInput", "Web MIDI"),
  ("MIDIOutput", "Web MIDI"),
  ("MIDIPort", "Web MIDI"),
  ("MIDIMessageEvent", "Web MIDI"),
  ("MIDIConnectionEvent", "Web MIDI"),
  // deno_webrtc
  ("RTCPeerConnection", "WebRTC"),
  ("RTCSessionDescription", "WebRTC"),
  ("RTCIceCandidate", "WebRTC"),
  ("RTCDataChannel", "WebRTC"),
  ("RTCCertificate", "WebRTC"),
  ("RTCRtpSender", "WebRTC"),
  ("RTCRtpReceiver", "WebRTC"),
  ("RTCRtpTransceiver", "WebRTC"),
  ("RTCDtlsTransport", "WebRTC"),
  ("RTCIceTransport", "WebRTC"),
  ("RTCSctpTransport", "WebRTC"),
  ("RTCEncodedAudioFrame", "WebRTC"),
  ("RTCEncodedVideoFrame", "WebRTC"),
  ("RTCRtpScriptTransform", "WebRTC"),
  ("RTCRtpScriptTransformer", "WebRTC"),
  ("RTCIdentityAssertion", "WebRTC"),
  ("SFrameEncryptorStream", "WebRTC"),
  ("SFrameDecryptorStream", "WebRTC"),
  ("MediaStream", "WebRTC"),
  ("MediaStreamTrack", "WebRTC"),
  ("mediaDevices", "WebRTC"),
  // deno_opfs
  ("FileSystemDirectoryHandle", "OPFS"),
  ("FileSystemFileHandle", "OPFS"),
  ("FileSystemHandle", "OPFS"),
  ("FileSystemWritableFileStream", "OPFS"),
  ("StorageManager", "OPFS"),
  // deno_webgpu
  ("GPUAdapter", "WebGPU"),
  ("GPUDevice", "WebGPU"),
  ("GPUBuffer", "WebGPU"),
  ("GPUTexture", "WebGPU"),
  ("GPUShaderModule", "WebGPU"),
  ("GPUPipelineLayout", "WebGPU"),
  ("GPUCommandEncoder", "WebGPU"),
  ("GPUCanvasContext", "WebGPU"),
  ("GPUBindGroup", "WebGPU"),
  ("GPUComputePipeline", "WebGPU"),
  ("GPURenderPipeline", "WebGPU"),
  ("GPUBufferUsage", "WebGPU"),
  ("GPUTextureUsage", "WebGPU"),
  ("GPUShaderStage", "WebGPU"),
  ("GPUMapMode", "WebGPU"),
  ("GPUColorWrite", "WebGPU"),
  ("requestAdapter", "WebGPU"),
  // deno_telemetry
  ("OTEL_DENO", "OpenTelemetry"),
];

/// Substring patterns (qualified member accesses, package names, global
/// symbols) whose presence in source selects full `denort`.
const OPTIONAL_SUBSTRINGS: &[(&str, &str)] = &[
  // deno_cron
  ("Deno.cron", "Deno.cron"),
  ("Deno?.cron", "Deno.cron"),
  ("Deno[\"cron\"]", "Deno.cron"),
  ("Deno['cron']", "Deno.cron"),
  // deno_sql
  ("Deno.SQL", "Deno.SQL"),
  ("Deno?.SQL", "Deno.SQL"),
  ("Deno[\"SQL\"]", "Deno.SQL"),
  ("Deno['SQL']", "Deno.SQL"),
  ("Deno.sql", "Deno.sql"),
  ("Deno?.sql", "Deno.sql"),
  ("Deno[\"sql\"]", "Deno.sql"),
  ("Deno['sql']", "Deno.sql"),
  // deno_kv
  ("Deno.Kv", "Deno.Kv"),
  ("Deno?.Kv", "Deno.Kv"),
  ("Deno[\"Kv\"]", "Deno.Kv"),
  ("Deno['Kv']", "Deno.Kv"),
  // deno_telemetry
  ("Deno.telemetry", "Deno.telemetry"),
  ("Deno?.telemetry", "Deno.telemetry"),
  ("Deno[\"telemetry\"]", "Deno.telemetry"),
  ("Deno['telemetry']", "Deno.telemetry"),
  ("opentelemetry.js.api", "OpenTelemetry"),
  // deno_webrtc
  ("Deno.webrtc", "Deno.webrtc"),
  ("Deno?.webrtc", "Deno.webrtc"),
  ("Deno[\"webrtc\"]", "Deno.webrtc"),
  ("Deno['webrtc']", "Deno.webrtc"),
  // deno_webgpu
  ("Deno.webgpu", "Deno.webgpu"),
  ("Deno?.webgpu", "Deno.webgpu"),
  ("Deno[\"webgpu\"]", "Deno.webgpu"),
  ("Deno['webgpu']", "Deno.webgpu"),
  ("navigator.gpu", "navigator.gpu (WebGPU)"),
  ("navigator?.gpu", "navigator.gpu (WebGPU)"),
  ("navigator[\"gpu\"]", "navigator.gpu (WebGPU)"),
  ("navigator['gpu']", "navigator.gpu (WebGPU)"),
  // deno_opfs
  ("navigator.storage", "navigator.storage (OPFS)"),
  ("navigator?.storage", "navigator.storage (OPFS)"),
  ("navigator[\"storage\"]", "navigator.storage (OPFS)"),
  ("navigator['storage']", "navigator.storage (OPFS)"),
  // deno_pty via node-pty
  ("node-pty", "node-pty (PTY)"),
];

/// Decide whether this `deno compile` invocation should use `denort-slim` or
/// full `denort`.
pub fn select_compile_runtime(
  cli_options: &CliOptions,
  compile_flags: &CompileFlags,
  graph: &ModuleGraph,
) -> RuntimeSelection {
  let flags = cli_options.flags();
  let unstable_features: Vec<String> = cli_options
    .unstable_features()
    .into_iter()
    .map(|s| s.to_string())
    .collect();
  let otel = cli_options.otel_config();
  if let Some(full) = select_from_flags(
    compile_flags.full_runtime,
    flags.permissions.allow_ffi.is_some(),
    flags.permissions.allow_midi.is_some(),
    &unstable_features,
    &otel,
  ) {
    return full;
  }

  for module in graph.modules() {
    match module {
      deno_graph::Module::Js(m) => {
        if let Some(reason) =
          detect_optional_extension_in_source(&m.source.text)
        {
          return RuntimeSelection::Full(format!(
            "{reason} referenced in {}",
            m.specifier
          ));
        }
      }
      deno_graph::Module::Npm(m) => {
        if m.pkg_req_ref.req().name == "node-pty" {
          return RuntimeSelection::Full(
            "npm:node-pty dependency (PTY)".to_string(),
          );
        }
      }
      _ => {}
    }
  }

  RuntimeSelection::Slim
}

fn select_from_flags(
  full_runtime: bool,
  allow_ffi: bool,
  allow_midi: bool,
  unstable_features: &[String],
  otel: &deno_runtime::deno_telemetry::OtelConfig,
) -> Option<RuntimeSelection> {
  if full_runtime {
    return Some(RuntimeSelection::Full("--full-runtime flag".to_string()));
  }
  if allow_ffi {
    return Some(RuntimeSelection::Full("--allow-ffi flag".to_string()));
  }
  if allow_midi {
    return Some(RuntimeSelection::Full("--allow-midi flag".to_string()));
  }
  for feature in unstable_features {
    if FULL_UNSTABLE_FEATURES.contains(&feature.as_str()) {
      return Some(RuntimeSelection::Full(format!(
        "--unstable-{feature} flag"
      )));
    }
  }
  if otel.tracing_enabled
    || otel.metrics_enabled
    || otel.console != OtelConsoleConfig::Ignore
  {
    return Some(RuntimeSelection::Full(
      "OpenTelemetry configuration".to_string(),
    ));
  }
  None
}

/// Inspect a single JS/TS source file for references to optional extensions.
/// Returns a human-readable reason if full `denort` is required, or `None` if
/// the source only uses core/Node/Web-Standard APIs.
pub fn detect_optional_extension_in_source(
  source: &str,
) -> Option<&'static str> {
  // Fast substring check for qualified patterns first.
  for &(needle, reason) in OPTIONAL_SUBSTRINGS {
    if source.contains(needle) {
      return Some(reason);
    }
  }

  // `Deno.Command(..., { pty: ... })` uses `ext/pty` under the hood.
  if (source.contains("Deno.Command") || source.contains("Deno?.Command"))
    && contains_identifier(source, "pty")
  {
    return Some("Deno.Command pty option");
  }

  // Whole-identifier check for unambiguous optional-extension API names.
  for &(ident, reason) in OPTIONAL_IDENTIFIERS {
    if contains_identifier(source, ident) {
      return Some(reason);
    }
  }

  None
}

fn is_ident_byte(b: u8) -> bool {
  b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Returns true if `ident` appears in `source` bounded on both sides by
/// non-identifier characters (or start/end of input).
fn contains_identifier(source: &str, ident: &str) -> bool {
  let bytes = source.as_bytes();
  let mut search_from = 0;
  while let Some(rel) = source[search_from..].find(ident) {
    let start = search_from + rel;
    let end = start + ident.len();
    let left_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
    let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
    if left_ok && right_ok {
      return true;
    }
    search_from = start + 1;
  }
  false
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn plain_app_and_node_compat_select_slim() {
    let sources = [
      r#"console.log("hello world");"#,
      r#"
        import fs from "node:fs";
        import crypto from "node:crypto";
        import http from "node:http";
        import { DatabaseSync } from "node:sqlite";
        const db = new DatabaseSync(":memory:");
        const hash = crypto.createHash("sha256").update(fs.readFileSync("a.txt")).digest("hex");
        Deno.serve(() => new Response(hash));
      "#,
      // Generic words that happen to contain substrings of optional APIs
      r#"
        const display = "empty";
        const mySqlQuery = "SELECT 1";
        const cronJob = "0 * * * *";
        const storage = localStorage.getItem("k");
        const gpuName = "integrated";
      "#,
    ];
    for src in sources {
      assert_eq!(
        detect_optional_extension_in_source(src),
        None,
        "expected slim for source:\n{src}"
      );
    }
  }

  #[test]
  fn static_references_to_optional_extensions_select_full() {
    let cases = [
      ("const kv = await Deno.openKv();", "Deno.openKv"),
      ("const { openKv } = Deno;", "Deno.openKv"),
      ("Deno.cron('daily', '0 0 * * *', () => {});", "Deno.cron"),
      (
        "const adapter = await navigator.gpu.requestAdapter();",
        "WebGPU",
      ),
      ("const g = navigator?.gpu;", "WebGPU"),
      (
        "const db = new Deno.SQL('postgres://localhost/db');",
        "Deno.SQL",
      ),
      ("const rows = await Deno.sql`SELECT 1`;", "Deno.sql"),
      ("const lib = Deno.dlopen('libfoo.so', {});", "FFI"),
      ("const ptr = Deno.UnsafePointer.of(buf);", "FFI"),
      ("const pc = new RTCPeerConnection();", "WebRTC"),
      (
        "const devices = await navigator.mediaDevices.enumerateDevices();",
        "WebRTC",
      ),
      (
        "const canvas = new OffscreenCanvas(100, 100);",
        "OffscreenCanvas",
      ),
      (
        "const bmp = await createImageBitmap(blob);",
        "createImageBitmap",
      ),
      (
        "const midi = await navigator.requestMIDIAccess();",
        "Web MIDI",
      ),
      (
        "const root = await navigator.storage.getDirectory();",
        "OPFS",
      ),
      ("const rw = new HTMLRewriter();", "HTMLRewriter"),
      (
        "const pty = Deno.openPty({ cols: 80, rows: 24 });",
        "Deno.openPty",
      ),
      (
        "new Deno.Command('sh', { pty: { cols: 80, rows: 24 } });",
        "pty",
      ),
      ("import pty from 'npm:node-pty';", "node-pty"),
      ("console.log(Deno.telemetry);", "Deno.telemetry"),
    ];
    for (src, expected_substr) in cases {
      let reason =
        detect_optional_extension_in_source(src).unwrap_or_else(|| {
          panic!("expected full runtime detection for: {src}")
        });
      assert!(
        reason.contains(expected_substr),
        "for `{src}` got `{reason}`, expected to contain `{expected_substr}`"
      );
    }
  }

  #[test]
  fn identifier_boundaries_avoid_false_matches() {
    assert!(!contains_identifier("const empty = true;", "pty"));
    assert!(!contains_identifier("const display = 1;", "pty"));
    assert!(contains_identifier("{ pty: true }", "pty"));
    assert!(!contains_identifier("my_openKv_helper()", "openKv"));
    assert!(contains_identifier("Deno.openKv()", "openKv"));
    assert!(contains_identifier("Deno[\"openKv\"]()", "openKv"));
  }

  #[test]
  fn flag_based_selection_forces_full_runtime_appropriately() {
    let default_otel = deno_runtime::deno_telemetry::OtelConfig::default();
    assert_eq!(
      select_from_flags(false, false, false, &[], &default_otel),
      None
    );
    assert!(matches!(
      select_from_flags(true, false, false, &[], &default_otel),
      Some(RuntimeSelection::Full(r)) if r.contains("--full-runtime")
    ));
    assert!(matches!(
      select_from_flags(false, true, false, &[], &default_otel),
      Some(RuntimeSelection::Full(r)) if r.contains("--allow-ffi")
    ));
    assert!(matches!(
      select_from_flags(false, false, true, &[], &default_otel),
      Some(RuntimeSelection::Full(r)) if r.contains("--allow-midi")
    ));
    for feat in ["kv", "cron", "webgpu", "html-rewriter", "otel", "ffi"] {
      assert!(matches!(
        select_from_flags(
          false,
          false,
          false,
          &[feat.to_string()],
          &default_otel
        ),
        Some(RuntimeSelection::Full(r)) if r.contains(feat)
      ));
    }
    // Unrelated unstable flags stay slim.
    assert_eq!(
      select_from_flags(
        false,
        false,
        false,
        &["net".to_string(), "http".to_string()],
        &default_otel
      ),
      None
    );
    // OTEL enabled forces full runtime.
    let mut tracing_otel = default_otel.clone();
    tracing_otel.tracing_enabled = true;
    assert!(matches!(
      select_from_flags(false, false, false, &[], &tracing_otel),
      Some(RuntimeSelection::Full(r)) if r.contains("OpenTelemetry")
    ));
  }
}
