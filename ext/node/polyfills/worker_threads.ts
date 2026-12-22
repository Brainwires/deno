// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

(function () {
const { core, internals, primordials } = __bootstrap;
const {
  op_create_worker,
  op_host_get_worker_cpu_usage,
  op_host_node_worker_execution_stopped,
  op_host_post_message,
  op_host_post_message_raw,
  op_host_recv_ctrl,
  op_host_recv_message,
  op_host_recv_message_sync,
  op_host_terminate_worker,
  op_host_worker_execution_completion,
  op_mark_as_untransferable,
  op_message_port_post_message_raw,
  op_message_port_recv_message,
  op_message_port_recv_message_sync,
  op_node_worker_thread_post_message,
  op_node_worker_thread_recv_message,
  op_node_worker_thread_register,
  op_node_worker_thread_set_listener_count,
  op_void_async_deferred,
  op_worker_get_resource_limits,
  op_worker_threads_filename,
} = core.ops;
const {
  deserializeJsMessageData,
  deserializeMessageData,
  isUncloneable,
  markAsUncloneable: webMarkAsUncloneable,
  MessageChannel,
  MessagePort,
  getMessagePortId,
  MessagePortPrototype,
  MessagePortReceiveMessageOnPortSymbol,
  nodeWorkerThreadCloseCb,
  refMessagePort,
  serializeJsMessageData,
  serializeMessageData,
  setMessagePortId,
  unrefParentPort,
} = core.loadExtScript("ext:deno_web/13_message_port.js");
const webidl = core.loadExtScript("ext:deno_webidl/00_webidl.js");
const {
  ERR_ACCESS_DENIED,
  ERR_CLOSED_MESSAGE_PORT,
  ERR_CONSTRUCT_CALL_REQUIRED,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_OBJECT_DEFINE_PROPERTY,
  ERR_INVALID_THIS,
  ERR_INVALID_URL_SCHEME,
  ERR_MISSING_ARGS,
  ERR_OUT_OF_RANGE,
  ERR_WORKER_INVALID_EXEC_ARGV,
  ERR_WORKER_MESSAGING_ERRORED,
  ERR_WORKER_MESSAGING_FAILED,
  ERR_WORKER_MESSAGING_SAME_THREAD,
  ERR_WORKER_MESSAGING_TIMEOUT,
  ERR_WORKER_NOT_RUNNING,
  ERR_WORKER_PATH,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const {
  emitDestroy,
  emitInit,
  enabledHooksExist,
  executionAsyncId,
  newAsyncId,
} = core.loadExtScript("ext:deno_node/internal/async_hooks.ts");
const { customInspectSymbol } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
const { inspect } = core.loadExtScript(
  "ext:deno_node/internal/util/inspect.mjs",
);
const {
  validateArray,
  validateInteger,
  validateObject,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { EventEmitter } = core.loadExtScript("ext:deno_node/_events.mjs");
const { channel: createDiagnosticsChannel } = core.loadExtScript(
  "ext:deno_node/diagnostics_channel.js",
);
const workerThreadsChannel = createDiagnosticsChannel("worker_threads");
const lazyStream = core.createLazyLoader("node:stream");
const {
  BroadcastChannel: WebBroadcastChannel,
  refBroadcastChannel,
} = core.loadExtScript("ext:deno_web/01_broadcast_channel.js");
const { untransferableSymbol } = core.loadExtScript(
  "ext:deno_node/internal_binding/util.ts",
);
const lazyProcess = core.createLazyLoader("node:process");
const lazyUrl = core.createLazyLoader("node:url");
const lazyModule = core.createLazyLoader("node:module");

// Eagerly bind: node:process is in the eager ESM bundle so this is cheap, and
// it's used pervasively throughout this module. `Readable`/`Writable`,
// `fileURLToPath`, and `createRequire` stay deferred via their `lazy*`
// loaders.

const {
  ArrayBufferIsView,
  ArrayFrom,
  ArrayIsArray,
  ArrayPrototypeIndexOf,
  ArrayPrototypePush,
  ArrayPrototypeShift,
  ArrayPrototypeSlice,
  ArrayPrototypeSplice,
  BigInt,
  encodeURIComponent,
  Error,
  ErrorPrototype,
  EvalError,
  FunctionPrototypeApply,
  FunctionPrototypeBind,
  FunctionPrototypeCall,
  JSONParse,
  MapPrototypeKeys,
  Number,
  NumberIsFinite,
  NumberIsNaN,
  NumberParseFloat,
  NumberParseInt,
  ObjectAssign,
  ObjectCreate,
  ObjectDefineProperty,
  ObjectHasOwn,
  ObjectKeys,
  ObjectPrototypeIsPrototypeOf,
  Promise,
  PromisePrototypeThen,
  PromiseReject,
  PromiseResolve,
  Proxy,
  queueMicrotask,
  RangeError,
  ReferenceError,
  ReflectDefineProperty,
  RegExpPrototypeExec,
  RegExpPrototypeTest,
  SafeMap,
  SafeMapIterator,
  SafeRegExp,
  SafeSet,
  SafeSetIterator,
  String,
  StringPrototypeEndsWith,
  StringPrototypeIndexOf,
  StringPrototypeReplace,
  StringPrototypeReplaceAll,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  StringPrototypeTrim,
  Symbol,
  SymbolAsyncDispose,
  SymbolFor,
  SymbolIterator,
  SyntaxError,
  TypeError,
  URIError,
  Float64Array,
} = primordials;

// Map error names to native constructors so that worker error events
// preserve err.constructor (e.g. SyntaxError, TypeError).
const nativeErrorConstructors: Record<string, ErrorConstructor> = {
  __proto__: null as unknown as ErrorConstructor,
  Error,
  EvalError,
  RangeError,
  ReferenceError,
  SyntaxError,
  TypeError,
  URIError,
};

const kAnsiEscapeRe = new SafeRegExp("\\x1b\\[[0-9;]*m", "g");
const kBigIntLiteralRe = new SafeRegExp("^-?\\d+n$");
const kNumberLiteralRe = new SafeRegExp(
  "^-?(?:0|[1-9]\\d*)(?:\\.\\d+)?(?:[eE][+-]?\\d+)?$",
);
const kSymbolLiteralRe = new SafeRegExp("^Symbol\\((.*)\\)$");

function decodeThrownPrimitiveError(message: string): unknown {
  const stripped = StringPrototypeReplace(message, kAnsiEscapeRe, "");
  if (StringPrototypeStartsWith(stripped, "Uncaught ")) {
    const raw = StringPrototypeTrim(
      StringPrototypeSlice(stripped, "Uncaught ".length),
    );
    if (raw === "undefined") return undefined;
    if (raw === "null") return null;
    if (raw === "true") return true;
    if (raw === "false") return false;
    if (raw === "NaN") return NaN;
    if (raw === "Infinity") return Infinity;
    if (raw === "-Infinity") return -Infinity;
    if (RegExpPrototypeTest(kBigIntLiteralRe, raw)) {
      return BigInt(StringPrototypeSlice(raw, 0, -1));
    }
    if (RegExpPrototypeTest(kNumberLiteralRe, raw)) {
      return Number(raw);
    }
    if (
      raw.length >= 2 &&
      StringPrototypeStartsWith(raw, '"') &&
      StringPrototypeEndsWith(raw, '"')
    ) {
      try {
        return JSONParse(raw);
      } catch {
        // Fall through to Error fallback
      }
    }
    const symMatch = RegExpPrototypeExec(kSymbolLiteralRe, raw);
    if (symMatch !== null) {
      return SymbolFor(symMatch[1]);
    }
  }
  const fallback = new Error(message);
  fallback.stack = undefined;
  return fallback;
}

function splitWorkerNodeOptions(input: string): string[] {
  const args: string[] = [];
  let current = "";
  let inQuotes = false;
  let quoteChar = "";
  let hasToken = false;
  for (let i = 0; i < input.length; i++) {
    const ch = input[i];
    if (inQuotes) {
      if (quoteChar === '"' && ch === "\\" && i + 1 < input.length) {
        current += input[++i];
      } else if (ch === quoteChar) {
        inQuotes = false;
        quoteChar = "";
      } else {
        current += ch;
      }
    } else if (ch === '"' || ch === "'") {
      inQuotes = true;
      quoteChar = ch;
      hasToken = true;
    } else if (ch === " " || ch === "\t" || ch === "\n" || ch === "\r") {
      if (hasToken) {
        ArrayPrototypePush(args, current);
        current = "";
        hasToken = false;
      }
    } else {
      current += ch;
      hasToken = true;
    }
  }
  if (hasToken) {
    ArrayPrototypePush(args, current);
  }
  return args;
}

const workerCpuUsageBuffer = new Float64Array(2);

const debugWorkerThreads = false;
function debugWT(...args) {
  if (debugWorkerThreads) {
    // deno-lint-ignore deno-internal/prefer-primordials no-console
    console.log(...args);
  }
}

interface WorkerOnlineMsg {
  type: "WORKER_ONLINE";
}

function isWorkerOnlineMsg(data: unknown): data is WorkerOnlineMsg {
  return typeof data === "object" && data !== null &&
    ObjectHasOwn(data, "type") &&
    (data as { "type": unknown })["type"] === "WORKER_ONLINE";
}

interface WorkerStdioMsg {
  type: "WORKER_STDERR" | "WORKER_STDOUT";
  // deno-lint-ignore no-explicit-any
  data: any;
}

interface WorkerStdinMsg {
  type: "WORKER_STDIN";
  // deno-lint-ignore no-explicit-any
  data: any;
}

interface WorkerStdinEndMsg {
  type: "WORKER_STDIN_END";
}

function isWorkerStdinMsg(data: unknown): data is WorkerStdinMsg {
  return typeof data === "object" && data !== null &&
    ObjectHasOwn(data, "type") &&
    (data as { "type": unknown })["type"] === "WORKER_STDIN";
}

function isWorkerStdinEndMsg(data: unknown): data is WorkerStdinEndMsg {
  return typeof data === "object" && data !== null &&
    ObjectHasOwn(data, "type") &&
    (data as { "type": unknown })["type"] === "WORKER_STDIN_END";
}

function isWorkerStderrMsg(data: unknown): data is WorkerStdioMsg {
  return typeof data === "object" && data !== null &&
    ObjectHasOwn(data, "type") &&
    (data as { "type": unknown })["type"] === "WORKER_STDERR";
}

function isWorkerStdoutMsg(data: unknown): data is WorkerStdioMsg {
  return typeof data === "object" && data !== null &&
    ObjectHasOwn(data, "type") &&
    (data as { "type": unknown })["type"] === "WORKER_STDOUT";
}

// denext: requests a Worker object makes of its thread
// (`worker.startCpuProfile()`, `startHeapProfile()`, `getHeapSnapshot()`)
// and the thread's replies. They ride the worker's message channel, and the
// thread takes them before any user listener sees them (see
// `internals.setWorkerControlHook` in runtime/js/99_main.js), so they work
// whether or not the thread listens for messages, as long as its event loop
// runs.
const kWorkerControl = "__denextWorkerControl";
const kWorkerControlReply = "__denextWorkerControlReply";

function isWorkerControlMsg(data: unknown, kind: string): boolean {
  return typeof data === "object" && data !== null &&
    ObjectHasOwn(data, "type") &&
    (data as { "type": unknown })["type"] === kind;
}

// v8.ts is a lazy-loaded script (`lazy_loaded_js`), not an ES module, so it
// is loaded with `loadExtScript`: `createLazyLoader` threw "cannot be
// lazy-loaded as it was not included in the binary".
const lazyV8 = () => core.loadExtScript("ext:deno_node/v8.ts");

// The thread's side: runs one request and returns its result.
const workerCpuProfiles = new SafeMap();
let nextWorkerCpuProfileId = 1;
let workerHeapProfileStop = null;
function runWorkerControl(op, args) {
  const v8 = lazyV8();
  switch (op) {
    case "startCpuProfile": {
      const id = nextWorkerCpuProfileId++;
      workerCpuProfiles.set(id, v8.startCpuProfileRaw(args));
      return id;
    }
    case "stopCpuProfile": {
      const stop = workerCpuProfiles.get(args);
      if (stop === undefined) return undefined;
      workerCpuProfiles.delete(args);
      return stop();
    }
    case "startHeapProfile":
      workerHeapProfileStop = v8.startHeapProfileRaw(args);
      return undefined;
    case "stopHeapProfile": {
      const stop = workerHeapProfileStop;
      workerHeapProfileStop = null;
      return stop === null ? undefined : stop();
    }
    case "takeHeapSnapshot":
      return v8.getHeapSnapshotBytes();
    default:
      throw new Error(`Unknown worker request ${op}`);
  }
}

// Flags that are valid Node.js environment flags but not allowed in workers
// because they affect per-process state.
const workerDisallowedFlags = new SafeSet([
  "--title",
  "--redirect-warnings",
  "--trace-event-file-pattern",
  "--trace-event-categories",
  "--trace-events-enabled",
  "--diagnostic-dir",
  "--report-signal",
  "--report-filename",
  "--report-dir",
  "--report-directory",
  "--report-compact",
  "--report-on-signal",
  "--report-on-fatalerror",
  "--report-uncaught-exception",
]);

// The profiling flags Node accepts in a worker's execArgv. denext: they start
// the worker's own profile (see `workerProfileFromExecArgv`); they need no
// further validation.
const workerSilentlyIgnoredFlags = new SafeSet([
  "--heap-prof",
  "--heap-prof-interval",
  "--heap-prof-name",
  "--heap-prof-dir",
  "--cpu-prof",
  "--cpu-prof-interval",
  "--cpu-prof-name",
  "--cpu-prof-dir",
]);

// denext: `--cpu-prof` / `--heap-prof` (and their `-dir`, `-name` and
// `-interval` options) in a Worker's `execArgv` give that worker its own
// profile, written to the working directory (or the `-dir`) as it ends, as in
// Node. Returns `undefined` when neither profiler is asked for.
const kWindowsAbsolutePath = new SafeRegExp("^[A-Za-z]:[\\\\/]");
function workerProfileFromExecArgv(execArgv) {
  const values = new SafeMap();
  const enabled = new SafeSet();
  for (let i = 0; i < execArgv.length; i++) {
    const arg = String(execArgv[i]);
    if (!StringPrototypeStartsWith(arg, "--")) continue;
    const eqIdx = StringPrototypeIndexOf(arg, "=");
    const name = eqIdx === -1 ? arg : StringPrototypeSlice(arg, 0, eqIdx);
    if (name === "--cpu-prof" || name === "--heap-prof") {
      enabled.add(name);
    } else if (workerSilentlyIgnoredFlags.has(name)) {
      if (eqIdx !== -1) {
        values.set(name, StringPrototypeSlice(arg, eqIdx + 1));
      } else if (i + 1 < execArgv.length) {
        values.set(name, String(execArgv[++i]));
      }
    } else if (name === "--no-cpu-prof") {
      enabled.delete("--cpu-prof");
    } else if (name === "--no-heap-prof") {
      enabled.delete("--heap-prof");
    }
  }
  if (enabled.size === 0) return undefined;
  const process = lazyProcess().default;
  const resolveDir = (dir) => {
    if (dir === undefined || dir === "") return process.cwd();
    if (
      StringPrototypeStartsWith(dir, "/") ||
      RegExpPrototypeTest(kWindowsAbsolutePath, dir)
    ) {
      return dir;
    }
    return process.cwd() + "/" + dir;
  };
  const one = (kind) => {
    if (!enabled.has(`--${kind}-prof`)) return undefined;
    const interval = values.get(`--${kind}-prof-interval`);
    return {
      dir: resolveDir(values.get(`--${kind}-prof-dir`)),
      name: values.get(`--${kind}-prof-name`) ?? null,
      interval: interval === undefined ? null : NumberParseFloat(interval),
    };
  };
  return { cpu: one("cpu") ?? null, heap: one("heap") ?? null };
}

// The options Node 26.5.1 accepts in a Worker's `execArgv`: node_worker.cc
// parses them with the per-isolate options parser, so every option of the
// debug, environment and per-isolate parsers is valid (a boolean one in its
// `--no-` form too), as are their aliases, while V8 options (`--expose-gc`,
// `--max-old-space-size`) and per-process options (`--title`) are
// ERR_WORKER_INVALID_EXEC_ARGV. This is a wider set than
// process.allowedNodeEnvironmentFlags (what NODE_OPTIONS may hold): a worker
// may get `--expose-internals` or `--disable-warning=...`.
const workerExecArgvOptionList = [
  "--addons",
  "--allow-addons",
  "--allow-child-process",
  "--allow-ffi",
  "--allow-fs-read",
  "--allow-fs-vfs",
  "--allow-fs-write",
  "--allow-inspector",
  "--allow-net",
  "--allow-openssl-store",
  "--allow-wasi",
  "--allow-worker",
  "--async-context-frame",
  "--build-snapshot",
  "--build-snapshot-config",
  "--check",
  "--conditions",
  "--cpu-prof",
  "--cpu-prof-dir",
  "--cpu-prof-interval",
  "--cpu-prof-name",
  "--debug",
  "--debug-brk",
  "--debug-port",
  "--deprecation",
  "--diagnostic-dir",
  "--disable-sigusr1",
  "--disable-warning",
  "--dns-result-order",
  "--enable-network-family-autoselection",
  "--enable-source-maps",
  "--entry-url",
  "--env-file",
  "--env-file-if-exists",
  "--es-module-specifier-resolution",
  "--eval",
  "--experimental-abortcontroller",
  "--experimental-addon-modules",
  "--experimental-config-file",
  "--experimental-default-config-file",
  "--experimental-detect-module",
  "--experimental-eventsource",
  "--experimental-fetch",
  "--experimental-ffi",
  "--experimental-global-customevent",
  "--experimental-global-navigator",
  "--experimental-global-webcrypto",
  "--experimental-import-meta-resolve",
  "--experimental-import-text",
  "--experimental-inspector-network-resource",
  "--experimental-json-modules",
  "--experimental-loader",
  "--experimental-modules",
  "--experimental-network-inspection",
  "--experimental-package-map",
  "--experimental-print-required-tla",
  "--experimental-quic",
  "--experimental-repl-await",
  "--experimental-report",
  "--experimental-require-module",
  "--experimental-shadow-realm",
  "--experimental-specifier-resolution",
  "--experimental-sqlite",
  "--experimental-storage-inspection",
  "--experimental-stream-iter",
  "--experimental-strip-types",
  "--experimental-test-coverage",
  "--experimental-test-isolation",
  "--experimental-test-module-mocks",
  "--experimental-test-snapshots",
  "--experimental-test-tag-filter",
  "--experimental-top-level-await",
  "--experimental-vfs",
  "--experimental-vm-modules",
  "--experimental-wasi-unstable-preview1",
  "--experimental-wasm-modules",
  "--experimental-websocket",
  "--experimental-webstorage",
  "--experimental-worker",
  "--experimental-worker-inspection",
  "--expose-internals",
  "--extra-info-on-fatal-exception",
  "--force-async-hooks-checks",
  "--force-context-aware",
  "--force-node-api-uncaught-exceptions-policy",
  "--frozen-intrinsics",
  "--global-search-paths",
  "--heap-prof",
  "--heap-prof-dir",
  "--heap-prof-interval",
  "--heap-prof-name",
  "--heapsnapshot-near-heap-limit",
  "--heapsnapshot-signal",
  "--http-parser",
  "--import",
  "--input-type",
  "--insecure-http-parser",
  "--inspect",
  "--inspect-brk",
  "--inspect-brk-node",
  "--inspect-port",
  "--inspect-publish-uid",
  "--inspect-wait",
  "--interactive",
  "--loader",
  "--localstorage-file",
  "--max-http-header-size",
  "--max-old-space-size-percentage",
  "--napi-modules",
  "--network-family-autoselection",
  "--network-family-autoselection-attempt-timeout",
  "--no-addons",
  "--no-allow-addons",
  "--no-allow-child-process",
  "--no-allow-ffi",
  "--no-allow-inspector",
  "--no-allow-net",
  "--no-allow-wasi",
  "--no-allow-worker",
  "--no-as_env_file_string]",
  "--no-as_eval_string]",
  "--no-as_test_random_seed]",
  "--no-async-context-frame",
  "--no-build-snapshot",
  "--no-check",
  "--no-cpu-prof",
  "--no-debug",
  "--no-debug-brk",
  "--no-deprecation",
  "--no-disable-sigusr1",
  "--no-enable-source-maps",
  "--no-entry-url",
  "--no-experimental-addon-modules",
  "--no-experimental-detect-module",
  "--no-experimental-eventsource",
  "--no-experimental-ffi",
  "--no-experimental-global-navigator",
  "--no-experimental-import-meta-resolve",
  "--no-experimental-import-text",
  "--no-experimental-inspector-network-resource",
  "--no-experimental-network-inspection",
  "--no-experimental-print-required-tla",
  "--no-experimental-quic",
  "--no-experimental-repl-await",
  "--no-experimental-require-module",
  "--no-experimental-shadow-realm",
  "--no-experimental-sqlite",
  "--no-experimental-storage-inspection",
  "--no-experimental-stream-iter",
  "--no-experimental-test-coverage",
  "--no-experimental-test-module-mocks",
  "--no-experimental-vfs",
  "--no-experimental-vm-modules",
  "--no-experimental-websocket",
  "--no-experimental-webstorage",
  "--no-experimental-worker-inspection",
  "--no-expose-internals",
  "--no-extra-info-on-fatal-exception",
  "--no-force-async-hooks-checks",
  "--no-force-context-aware",
  "--no-force-node-api-uncaught-exceptions-policy",
  "--no-frozen-intrinsics",
  "--no-global-search-paths",
  "--no-heap-prof",
  "--no-insecure-http-parser",
  "--no-inspect",
  "--no-inspect-brk",
  "--no-inspect-brk-node",
  "--no-inspect-wait",
  "--no-interactive",
  "--no-network-family-autoselection",
  "--no-pending-deprecation",
  "--no-permission",
  "--no-permission-audit",
  "--no-preserve-symlinks",
  "--no-preserve-symlinks-main",
  "--no-print",
  "--no-prof-process",
  "--no-report-exclude-env",
  "--no-report-exclude-network",
  "--no-report-on-signal",
  "--no-report-uncaught-exception",
  "--no-require-module",
  "--no-strip-types",
  "--no-test",
  "--no-test-force-exit",
  "--no-test-only",
  "--no-test-randomize",
  "--no-test-udp-no-try-send",
  "--no-test-update-snapshots",
  "--no-throw-deprecation",
  "--no-tls-max-v1.2",
  "--no-tls-max-v1.3",
  "--no-tls-min-v1.0",
  "--no-tls-min-v1.1",
  "--no-tls-min-v1.2",
  "--no-tls-min-v1.3",
  "--no-trace-deprecation",
  "--no-trace-env",
  "--no-trace-env-js-stack",
  "--no-trace-env-native-stack",
  "--no-trace-exit",
  "--no-trace-promises",
  "--no-trace-sync-io",
  "--no-trace-tls",
  "--no-trace-uncaught",
  "--no-trace-warnings",
  "--no-track-heap-objects",
  "--no-use-env-proxy",
  "--no-use-system-ca",
  "--no-verify-base-objects",
  "--no-warnings",
  "--no-watch",
  "--no-watch-preserve-output",
  "--pending-deprecation",
  "--permission",
  "--permission-audit",
  "--preserve-symlinks",
  "--preserve-symlinks-main",
  "--print",
  "--prof-process",
  "--redirect-warnings",
  "--report-exclude-env",
  "--report-exclude-network",
  "--report-on-signal",
  "--report-signal",
  "--report-uncaught-exception",
  "--require",
  "--require-module",
  "--stack-trace-limit",
  "--strip-types",
  "--test",
  "--test-concurrency",
  "--test-coverage-branches",
  "--test-coverage-exclude",
  "--test-coverage-functions",
  "--test-coverage-include",
  "--test-coverage-lines",
  "--test-force-exit",
  "--test-global-setup",
  "--test-isolation",
  "--test-name-pattern",
  "--test-only",
  "--test-random-seed",
  "--test-randomize",
  "--test-reporter",
  "--test-reporter-destination",
  "--test-rerun-failures",
  "--test-shard",
  "--test-skip-pattern",
  "--test-timeout",
  "--test-udp-no-try-send",
  "--test-update-snapshots",
  "--throw-deprecation",
  "--tls-keylog",
  "--tls-max-v1.2",
  "--tls-max-v1.3",
  "--tls-min-v1.0",
  "--tls-min-v1.1",
  "--tls-min-v1.2",
  "--tls-min-v1.3",
  "--trace-deprecation",
  "--trace-env",
  "--trace-env-js-stack",
  "--trace-env-native-stack",
  "--trace-exit",
  "--trace-promises",
  "--trace-require-module",
  "--trace-sync-io",
  "--trace-tls",
  "--trace-uncaught",
  "--trace-warnings",
  "--track-heap-objects",
  "--unhandled-rejections",
  "--use-env-proxy",
  "--use-system-ca",
  "--verify-base-objects",
  "--vfs-load",
  "--warnings",
  "--watch",
  "--watch-kill-signal",
  "--watch-path",
  "--watch-preserve-output",
  "--webstorage",
  "-C",
  "-c",
  "-e",
  "-i",
  "-p",
  "-pe",
  "-r",
];
let workerExecArgvOptions: SafeSet<string> | undefined;
function isWorkerExecArgvOption(flagName: string): boolean {
  workerExecArgvOptions ??= new SafeSet(workerExecArgvOptionList);
  return workerExecArgvOptions.has(
    StringPrototypeStartsWith(flagName, "--")
      ? StringPrototypeReplaceAll(flagName, "_", "-")
      : flagName,
  );
}

interface WorkerOptions {
  // only for typings
  argv?: unknown[];
  env?: Record<string, unknown>;
  execArgv?: string[];
  stdin?: boolean;
  stdout?: boolean;
  stderr?: boolean;
  trackUnmanagedFds?: boolean;
  resourceLimits?: {
    maxYoungGenerationSizeMb?: number;
    maxOldGenerationSizeMb?: number;
    codeRangeSizeMb?: number;
    stackSizeMb?: number;
  };
  eval?: boolean;
  transferList?: Transferable[];
  workerData?: unknown;
  name?: string;
}

const privateWorkerRef = Symbol("privateWorkerRef");
const activeWorkersById = new SafeMap<number, NodeWorker>();
const kWorkerHasReceivedMessage = Symbol("kWorkerHasReceivedMessage");
const kWorkerOnline = Symbol("kWorkerOnline");

function isURLInstance(value: unknown): value is URL {
  return typeof value === "object" && value !== null &&
    ObjectPrototypeIsPrototypeOf(URL.prototype, value);
}

const kEsmSyntaxRe = new SafeRegExp(
  "(?:^|[;\\r\\n])\\s*(?:import\\s+(?:[\\w*{]|['\"])|export\\s+(?:default\\b|const\\b|let\\b|var\\b|function\\b|async\\s+function\\b|class\\b|\\{|\\*))",
);

function shouldEvalAsEsm(code: string, execArgv?: string[]): boolean {
  let inputType: string | undefined;
  let detectModule = true;
  if (ArrayIsArray(execArgv)) {
    for (let i = 0; i < execArgv.length; i++) {
      const arg = String(execArgv[i]);
      if (StringPrototypeStartsWith(arg, "--input-type=")) {
        inputType = StringPrototypeSlice(arg, "--input-type=".length);
      } else if (arg === "--input-type" && i + 1 < execArgv.length) {
        inputType = String(execArgv[++i]);
      } else if (arg === "--no-experimental-detect-module") {
        detectModule = false;
      } else if (arg === "--experimental-detect-module") {
        detectModule = true;
      }
    }
  }
  if (inputType === "module" || inputType === "module-typescript") {
    return true;
  }
  if (inputType === "commonjs" || inputType === "commonjs-typescript") {
    return false;
  }
  if (!detectModule) {
    return false;
  }
  return RegExpPrototypeTest(kEsmSyntaxRe, code);
}

class NodeWorker extends EventEmitter {
  #id = 0;
  #name = "";
  #refed = true;
  #portRefed = false;
  #workerAsyncId = -1;
  #portAsyncId = -1;
  #workerResourceClosed = false;
  #portResourceClosed = false;
  #messagePromise = undefined;
  #controlPromise = undefined;
  #messageLoopPromise = undefined;
  #workerOnline = false;
  #exited = false;
  [kWorkerHasReceivedMessage] = false;
  // "RUNNING" | "CLOSED" | "TERMINATED"
  // "TERMINATED" means that any controls or messages received will be
  // discarded. "CLOSED" means that we have received a control
  // indicating that the worker is no longer running, but there might
  // still be messages left to receive.
  #status = "RUNNING";
  // deno-lint-ignore no-explicit-any
  #executionCompletion: any = undefined;

  // https://nodejs.org/api/worker_threads.html#workerthreadid
  threadId = this.#id;
  // https://nodejs.org/api/worker_threads.html#workerresourcelimits
  resourceLimits: WorkerOptions["resourceLimits"] = {};
  // https://nodejs.org/api/worker_threads.html#workerstdin
  // deno-lint-ignore no-explicit-any
  stdin: any = null;
  // https://nodejs.org/api/worker_threads.html#workerstdout
  // deno-lint-ignore no-explicit-any
  stdout: any = new (lazyStream().Readable)({ read() {} });
  // https://nodejs.org/api/worker_threads.html#workerstderr
  // deno-lint-ignore no-explicit-any
  stderr: any = new (lazyStream().Readable)({ read() {} });

  constructor(specifier: URL | string, options?: WorkerOptions) {
    super();

    // Ensure the creating thread is wired up to send/receive cross-thread
    // `postMessageToThread` messages. On the main thread under the deferred
    // node bootstrap `__initWorkerThreads` (which normally does this) never
    // runs, so without this the main thread can neither be addressed by
    // `postMessageToThread(0, ...)` nor have its `workerMessage` listeners
    // counted. Idempotent, so the eager paths that already ran it are a
    // no-op here.
    setupCrossThreadMessaging();

    if (
      process.permission &&
      !process.permission.has("worker") &&
      !core.loadExtScript("ext:deno_node/internal_binding/node_options.ts")
        .getOptionValue("--permission-audit")
    ) {
      throw new ERR_ACCESS_DENIED(
        "Access to this API has been restricted. Use --allow-worker to manage permissions.",
        "WorkerThreads",
        typeof specifier === "string" ? specifier : String(specifier),
      );
    }

    if (options?.execArgv) {
      validateArray(options.execArgv, "options.execArgv");
      if (options.execArgv.length > 0) {
        const invalidFlags = [];
        for (let i = 0; i < options.execArgv.length; i++) {
          const flag = options.execArgv[i];
          if (flag === "--") {
            break;
          }
          // Items that don't start with '-' are arguments to the
          // preceding flag (e.g. "--conditions node"), not flags.
          if (!StringPrototypeStartsWith(flag, "-")) {
            continue;
          }
          const eqIdx = StringPrototypeIndexOf(flag, "=");
          const flagName = eqIdx === -1
            ? flag
            : StringPrototypeSlice(flag, 0, eqIdx);
          if (workerSilentlyIgnoredFlags.has(flagName)) {
            continue;
          }
          if (!isWorkerExecArgvOption(flagName)) {
            invalidFlags[invalidFlags.length] = flag;
            continue;
          }
          if (workerDisallowedFlags.has(flagName)) {
            invalidFlags[invalidFlags.length] = flag;
          }
        }
        if (invalidFlags.length > 0) {
          throw new ERR_WORKER_INVALID_EXEC_ARGV(invalidFlags);
        }
      }
    }

    if (options?.env) {
      const nodeOptions = options.env.NODE_OPTIONS;
      if (typeof nodeOptions === "string" && nodeOptions.length > 0) {
        // Parse NODE_OPTIONS and validate each flag
        const parts = StringPrototypeSplit(
          StringPrototypeTrim(nodeOptions),
          new SafeRegExp("\\s+"),
        );
        let hasInvalid = false;
        const inheritsParentNodeOptions =
          nodeOptions === lazyProcess().default.env.NODE_OPTIONS;
        if (!inheritsParentNodeOptions) {
          for (let i = 0; i < parts.length; i++) {
            const part = parts[i];
            if (StringPrototypeStartsWith(part, "-")) {
              const eqIdx = StringPrototypeIndexOf(part, "=");
              const partName = eqIdx === -1
                ? part
                : StringPrototypeSlice(part, 0, eqIdx);
              if (workerSilentlyIgnoredFlags.has(partName)) {
                continue;
              }
              if (
                !lazyProcess().default.allowedNodeEnvironmentFlags.has(part) ||
                workerDisallowedFlags.has(partName)
              ) {
                hasInvalid = true;
                break;
              }
            }
          }
        }
        if (hasInvalid) {
          throw new ERR_WORKER_INVALID_EXEC_ARGV(
            [nodeOptions],
            "invalid NODE_OPTIONS env variable",
          );
        }
      }
    }

    if (typeof specifier !== "string" && !isURLInstance(specifier)) {
      throw new ERR_INVALID_ARG_TYPE(
        "filename",
        ["string", "instance of URL"],
        specifier,
      );
    }

    if (typeof specifier === "object") {
      if (
        !(specifier.protocol === "data:" || specifier.protocol === "file:")
      ) {
        throw new ERR_INVALID_URL_SCHEME(["file", "data"]);
      }
    } else if (typeof specifier === "string" && !options?.eval) {
      // Node.js requires string specifiers to be absolute paths or
      // relative paths starting with './' or '../'. URLs passed as
      // strings must be wrapped with `new URL`.
      if (
        StringPrototypeStartsWith(specifier, "file://") ||
        StringPrototypeStartsWith(specifier, "data:") ||
        StringPrototypeStartsWith(specifier, "http://") ||
        StringPrototypeStartsWith(specifier, "https://")
      ) {
        throw new ERR_WORKER_PATH(specifier);
      }
      const path = specifier;
      if (
        !StringPrototypeStartsWith(path, "/") &&
        !StringPrototypeStartsWith(path, "./") &&
        !StringPrototypeStartsWith(path, "../") &&
        !StringPrototypeStartsWith(path, ".\\") &&
        !StringPrototypeStartsWith(path, "..\\")
      ) {
        // On Windows, also allow drive-letter absolute paths (e.g. C:\...)
        const isWindowsAbsolute = path.length >= 3 && path[1] === ":" &&
          (path[2] === "\\" || path[2] === "/");
        if (!isWindowsAbsolute) {
          throw new ERR_WORKER_PATH(specifier);
        }
      }
    }

    // Serialize workerData before resolving the filename so that
    // DataCloneError is thrown before file-not-found errors,
    // matching Node.js behavior.

    // Handle the `env` option following Node.js semantics:
    // - undefined/null: snapshot current lazyProcess().default.env (isolated copy)
    // - SHARE_ENV: worker shares the parent's OS environment
    // - object: use that object, coercing values to strings
    // - anything else: throw ERR_INVALID_ARG_TYPE
    // See https://github.com/denoland/deno/issues/23522.
    let env_ = undefined;
    const envOpt = options?.env;
    if (envOpt != null && envOpt !== SHARE_ENV) {
      if (typeof envOpt !== "object") {
        throw new ERR_INVALID_ARG_TYPE(
          "options.env",
          ["object", "undefined", "null", "worker_threads.SHARE_ENV"],
          envOpt,
        );
      }
      // Snapshot the provided env, coercing values to strings like Node.js.
      // This also handles passing `lazyProcess().default.env` (a Proxy in Deno) by
      // producing a plain object that can be structured-cloned.
      const envObj = {};
      const keys = ObjectKeys(envOpt);
      for (let i = 0; i < keys.length; i++) {
        envObj[keys[i]] = String(envOpt[keys[i]]);
      }
      env_ = envObj;
    } else if (envOpt !== SHARE_ENV) {
      // Default: snapshot current lazyProcess().default.env so the worker gets an
      // isolated copy, not a live reference to the OS environment.
      // Wrap in try/catch because accessing lazyProcess().default.env requires
      // --allow-env permission in Deno. If unavailable, fall back to
      // shared OS env (env_ stays undefined).
      try {
        const envObj = {};
        const keys = ObjectKeys(lazyProcess().default.env);
        for (let i = 0; i < keys.length; i++) {
          envObj[keys[i]] = lazyProcess().default.env[keys[i]];
        }
        env_ = envObj;
      } catch {
        // No env permission - worker will share the OS environment.
      }
    }
    // When envOpt === SHARE_ENV, env_ stays undefined and the worker
    // will use the default lazyProcess().default.env backed by Deno.env (shared OS env).

    // Handle the `argv` option: must be an array or undefined.
    // Values are coerced to strings like Node.js does.
    let argv_: string[] | undefined = undefined;
    if (options?.argv != null) {
      if (!ArrayIsArray(options.argv)) {
        throw new ERR_INVALID_ARG_TYPE(
          "options.argv",
          "Array",
          options.argv,
        );
      }
      argv_ = [];
      for (let i = 0; i < options.argv.length; i++) {
        argv_[i] = String(options.argv[i]);
      }
    }

    const resourceLimits_ = options?.resourceLimits ?? undefined;

    let effectiveExecArgv: string[];
    if (options?.execArgv !== undefined) {
      const dashDashIdx = ArrayPrototypeIndexOf(options.execArgv, "--");
      effectiveExecArgv = dashDashIdx === -1
        ? ArrayPrototypeSlice(options.execArgv)
        : ArrayPrototypeSlice(options.execArgv, 0, dashDashIdx);
    } else {
      const parentExecArgv = lazyProcess().default.execArgv;
      effectiveExecArgv = ArrayIsArray(parentExecArgv)
        ? ArrayPrototypeSlice(parentExecArgv)
        : [];
    }

    const serializedWorkerMetadata = serializeJsMessageData({
      workerData: options?.workerData,
      environmentData: environmentData,
      env: env_,
      argv: argv_,
      execArgv: effectiveExecArgv,
      // denext: the `name` option, which the worker reads back as
      // `threadName` (`this.#name` is only set further down).
      name: StringPrototypeTrim(options?.name ?? ""),
      isEval: !!options?.eval,
      isWorkerThread: true,
      hasStdin: !!options?.stdin,
      pipeStdout: !!options?.stdout,
      pipeStderr: !!options?.stderr,
      resourceLimits: resourceLimits_,
    }, options?.transferList ?? []);

    let sourceCode = "";
    let hasSourceCode = false;

    if (options?.eval) {
      if (typeof specifier !== "string") {
        throw new TypeError(
          "The property 'options.eval' must be false when 'filename' is not a string.",
        );
      }
      const code = specifier;
      if (shouldEvalAsEsm(code, options?.execArgv)) {
        hasSourceCode = false;
        specifier = `data:text/javascript,${encodeURIComponent(code)}`;
      } else {
        // Node.js runs CJS eval workers in sloppy mode. Attach __filename,
        // __dirname, module, exports on globalThis rather than `var` bindings
        // so eval code declaring `const __filename = ...` does not collide.
        sourceCode = `globalThis.__filename = ${
          // deno-lint-ignore deno-internal/prefer-primordials
          JSON.stringify(lazyProcess().default.cwd() + "/[worker eval]")};\n` +
          `globalThis.__dirname = ${
            // deno-lint-ignore deno-internal/prefer-primordials
            JSON.stringify(lazyProcess().default.cwd())};\n` +
          `globalThis.module = { exports: {} };\n` +
          `globalThis.exports = globalThis.module.exports;\n` +
          code;
        hasSourceCode = true;
        specifier = `data:text/javascript,`;
      }
    } else if (
      !(typeof specifier === "object" && specifier.protocol === "data:")
    ) {
      // deno-lint-ignore deno-internal/prefer-primordials
      specifier = specifier.toString();
      specifier = op_worker_threads_filename(specifier) ?? specifier;
    }

    // TODO(bartlomieu): this doesn't match the Node.js behavior, it should be
    // `[worker {threadId}] {name}` or empty string.
    let name = StringPrototypeTrim(options?.name ?? "");
    if (options?.eval) {
      name = "[worker eval]";
    }
    this.#name = name;

    const id = op_create_worker(
      {
        // deno-lint-ignore deno-internal/prefer-primordials
        specifier: specifier.toString(),
        hasSourceCode,
        sourceCode,
        permissions: null,
        name: this.#name,
        workerType: "node",
        closeOnIdle: true,
        resourceLimits: resourceLimits_,
        profile: options?.execArgv
          ? workerProfileFromExecArgv(options.execArgv)
          : undefined,
      },
      serializedWorkerMetadata,
    );
    this.#id = id;
    this.threadId = id;
    this.#executionCompletion = op_host_worker_execution_completion(id);
    activeWorkersById.set(id, this);

    // Emit async_hooks init for WORKER and its internal MESSAGEPORT handle
    // so tools like `why-is-node-running` and `test-worker-hasref` /
    // `test-worker-messageport-hasref` observe ref/unref and destruction.
    if (enabledHooksExist()) {
      const triggerAsyncId = executionAsyncId();
      this.#workerAsyncId = newAsyncId();
      const workerHandle = {
        hasRef: () => (this.#workerResourceClosed ? undefined : this.#refed),
      };
      emitInit(this.#workerAsyncId, "WORKER", triggerAsyncId, workerHandle);

      this.#portAsyncId = newAsyncId();
      const portHandle = {
        hasRef: () => (this.#portResourceClosed ? undefined : this.#portRefed),
      };
      emitInit(this.#portAsyncId, "MESSAGEPORT", triggerAsyncId, portHandle);
    }

    if (resourceLimits_) {
      this.resourceLimits = { ...resourceLimits_ };
    }

    if (options?.stdin) {
      // deno-lint-ignore no-this-alias
      const worker = this;
      this.stdin = new (lazyStream().Writable)({
        write(chunk, _encoding, callback) {
          try {
            worker.postMessage({
              type: "WORKER_STDIN",
              data: chunk,
            });
            callback();
          } catch (err) {
            callback(err);
          }
        },
        final(callback) {
          try {
            worker.postMessage({
              type: "WORKER_STDIN_END",
            });
            callback();
          } catch (err) {
            callback(err);
          }
        },
      });
    }

    this.#pollControl();
    this.#messageLoopPromise = this.#pollMessages();
    lazyProcess().default.nextTick(() =>
      lazyProcess().default.emit("worker", this)
    );

    if (workerThreadsChannel.hasSubscribers) {
      workerThreadsChannel.publish({ worker: this });
    }
  }

  [privateWorkerRef](ref) {
    this.#portRefed = ref;
    if (ref === this.#refed) {
      return;
    }
    this.#refed = ref;

    if (ref) {
      if (this.#controlPromise) {
        core.refOpPromise(this.#controlPromise);
      }
      if (this.#messagePromise) {
        core.refOpPromise(this.#messagePromise);
      }
    } else {
      if (this.#controlPromise) {
        core.unrefOpPromise(this.#controlPromise);
      }
      if (this.#messagePromise) {
        core.unrefOpPromise(this.#messagePromise);
      }
    }
  }

  #handleError(err) {
    this.emit("error", err);
  }

  // denext: a request to the worker's thread (see `kWorkerControl`).
  #nextControlId = 1;
  #pendingControls = new SafeMap();
  #requestThread(op, args = undefined) {
    if (this.#status !== "RUNNING" || this.#exited) {
      return PromiseReject(new ERR_WORKER_NOT_RUNNING());
    }
    const id = this.#nextControlId++;
    let resolve, reject;
    const promise = new Promise((res, rej) => {
      resolve = res;
      reject = rej;
    });
    this.#pendingControls.set(id, { resolve, reject });
    try {
      op_host_post_message_raw(
        this.#id,
        serializeMessageData({ type: kWorkerControl, id, op, args }),
      );
    } catch (err) {
      this.#pendingControls.delete(id);
      reject(err);
    }
    return promise;
  }

  #onControlReply(message) {
    const pending = this.#pendingControls.get(message.id);
    if (pending === undefined) return;
    this.#pendingControls.delete(message.id);
    if (message.error) {
      const err = new Error(message.error.message);
      if (message.error.code !== undefined) err.code = message.error.code;
      pending.reject(err);
    } else {
      pending.resolve(message.result);
    }
  }

  #failPendingControls() {
    const pendings = this.#pendingControls;
    this.#pendingControls = new SafeMap();
    for (const { 1: pending } of new SafeMapIterator(pendings)) {
      pending.reject(new ERR_WORKER_NOT_RUNNING());
    }
  }

  // https://nodejs.org/api/worker_threads.html#workerstartcpuprofile
  startCpuProfile(options) {
    const normalized = lazyV8().normalizeCpuProfileOptions(options);
    return PromisePrototypeThen(
      this.#requestThread("startCpuProfile", normalized),
      (id) => {
        let stopped = null;
        return {
          stop: () => stopped ??= this.#requestThread("stopCpuProfile", id),
          async [SymbolAsyncDispose]() {
            await this.stop();
          },
        };
      },
    );
  }

  // https://nodejs.org/api/worker_threads.html#workerstartheapprofile
  startHeapProfile(options) {
    const normalized = lazyV8().normalizeHeapProfileOptions(options);
    return PromisePrototypeThen(
      this.#requestThread("startHeapProfile", normalized),
      () => {
        let stopped = null;
        return {
          stop: () => stopped ??= this.#requestThread("stopHeapProfile"),
          async [SymbolAsyncDispose]() {
            await this.stop();
          },
        };
      },
    );
  }

  // https://nodejs.org/api/worker_threads.html#workergetheapsnapshotoptions
  getHeapSnapshot(options) {
    if (options !== undefined) {
      validateObject(options, "options");
    }
    return PromisePrototypeThen(
      this.#requestThread("takeHeapSnapshot"),
      (data) => {
        const { Readable } = lazyStream();
        const stream = new Readable({ read() {} });
        FunctionPrototypeCall(Readable.prototype.push, stream, data);
        FunctionPrototypeCall(Readable.prototype.push, stream, null);
        return stream;
      },
    );
  }

  #closeStdio() {
    if (!this.stdout.readableEnded) {
      FunctionPrototypeCall(
        lazyStream().Readable.prototype.push,
        this.stdout,
        null,
      );
    }
    if (!this.stderr.readableEnded) {
      FunctionPrototypeCall(
        lazyStream().Readable.prototype.push,
        this.stderr,
        null,
      );
    }
  }

  #finishExit(exitCode: number) {
    activeWorkersById.delete(this.#id);
    this.resourceLimits = {};
    if (this.#portAsyncId > 0 && !this.#portResourceClosed) {
      this.#portResourceClosed = true;
      emitDestroy(this.#portAsyncId);
    }
    if (!this.#exited) {
      this.#exited = true;
      this.threadId = -1;
      this.removeAllListeners("message");
      this.removeAllListeners("messageerror");
      this.emit("exit", exitCode);
      if (this.#workerAsyncId > 0 && !this.#workerResourceClosed) {
        const asyncId = this.#workerAsyncId;
        queueMicrotask(() => {
          this.#workerResourceClosed = true;
          emitDestroy(asyncId);
        });
      }
    }
  }

  #pollControl = async () => {
    while (this.#status === "RUNNING") {
      this.#controlPromise = op_host_recv_ctrl(this.#id);
      if (!this.#refed) {
        core.unrefOpPromise(this.#controlPromise);
      }
      const { 0: type, 1: data } = await this.#controlPromise;

      // If terminate was called then we ignore all messages
      if (this.#status === "TERMINATED") {
        return;
      }

      switch (type) {
        case 1: { // TerminalError
          this.#status = "CLOSED";
          let err: unknown;
          const isRawPrimitive = data.name == null &&
            data.errorMessage == null &&
            typeof data.message === "string";
          if (isRawPrimitive) {
            err = decodeThrownPrimitiveError(data.message);
          } else {
            const errMsg = data.errorMessage ?? data.message;
            const errName = data.name;
            if (errName === "ERR_WORKER_OUT_OF_MEMORY") {
              const oomErr = new Error(errMsg);
              oomErr.code = errName;
              oomErr.name = "Error";
              err = oomErr;
            } else {
              // Use the correct native error constructor so that
              // err.constructor matches (e.g. SyntaxError, TypeError).
              const Ctor = nativeErrorConstructors[errName] ?? Error;
              err = new Ctor(errMsg);
            }
            // Stack is unavailable from the worker context (e.g. prepareStackTrace
            // may have thrown). Match Node.js behavior of setting stack to undefined.
            (err as Error).stack = undefined;
          }
          const hasErrorListener = this.listenerCount("error") > 0;
          if (hasErrorListener) {
            this.emit("error", err);
          }
          // Drain pending messages before closing stdio and emitting exit:
          // any stdio chunks still queued on the message channel must be
          // pushed onto the Readable streams *before* we EOF them, otherwise
          // we hit "stream.push() after EOF" if the Close control arrives
          // before the last stdout/stderr message (Node.js behavior).
          await this.#messageLoopPromise;
          this.#closeStdio();
          this.#failPendingControls();
          this.#finishExit(data.exitCode ?? 1);
          if (!hasErrorListener) {
            lazyProcess().default.nextTick(() => {
              this.emit("error", err);
            });
          }
          return;
        }
        case 2: { // Error
          this.#handleError(data);
          break;
        }
        case 3: { // Close
          debugWT(`Host got "close" message from worker: ${this.#name}`);
          this.#status = "CLOSED";
          // Drain pending messages before closing stdio and emitting exit:
          // any stdio chunks still queued on the message channel must be
          // pushed onto the Readable streams *before* we EOF them, otherwise
          // we hit "stream.push() after EOF" if the Close control arrives
          // before the last stdout/stderr message (Node.js behavior).
          await this.#messageLoopPromise;
          this.#closeStdio();
          this.#failPendingControls();
          this.#finishExit(data ?? 0);
          return;
        }
        default: {
          throw new Error(`Unknown worker event: "${type}"`);
        }
      }
    }
  };

  #dispatchWorkerThreadMessage(data) {
    let message, _transferables;
    try {
      const v = deserializeJsMessageData(data);
      message = v[0];
      _transferables = v[1];
    } catch (err) {
      this.emit("messageerror", err);
      return false;
    }
    if (
      // only emit "online" event once, and since the message
      // has to come before user messages, we are safe to assume
      // it came from us
      !this.#workerOnline && isWorkerOnlineMsg(message)
    ) {
      this.#workerOnline = true;
      this[kWorkerOnline] = true;
      this.emit("online");
    } else if (isWorkerControlMsg(message, kWorkerControlReply)) {
      this.#onControlReply(message);
    } else if (isWorkerStdoutMsg(message)) {
      FunctionPrototypeCall(
        lazyStream().Readable.prototype.push,
        this.stdout,
        message.data,
      );
    } else if (isWorkerStderrMsg(message)) {
      FunctionPrototypeCall(
        lazyStream().Readable.prototype.push,
        this.stderr,
        message.data,
      );
    } else {
      this[kWorkerHasReceivedMessage] = true;
      patchMessagePortIfFound(message);
      this.emit("message", message);
    }
    return true;
  }

  #pollMessages = async () => {
    while (this.#status !== "TERMINATED") {
      this.#messagePromise = op_host_recv_message(this.#id);
      if (!this.#refed) {
        core.unrefOpPromise(this.#messagePromise);
      }
      const data = await this.#messagePromise;
      if (this.#status === "TERMINATED" || data === null) {
        return;
      }
      if (!this.#dispatchWorkerThreadMessage(data)) return;
      // Drain messages already queued on the host side instead of taking the
      // async op + Promise path for each, as the web Worker (11_workers.js)
      // does.
      while (this.#status !== "TERMINATED") {
        // Each message dispatch is its own task, as for a Node MessagePort,
        // which runs the microtask and nextTick queues after every message it
        // emits: every microtask the previous dispatch started has run before
        // the next one. A listener added any number of microtasks after the previous
        // message (`events.once(worker, "message")` awaited in an async
        // function) is in place, however long that chain is: yielding a
        // fixed number of microtasks loses the message to a longer one. So
        // after a dispatch the loop waits for the event loop's next turn
        // before it takes another message, from here or from the op above
        // (which resolves at once when one is queued).
        await op_void_async_deferred();
        if (this.#status === "TERMINATED") return;
        const syncData = op_host_recv_message_sync(this.#id);
        if (syncData === null) break;
        if (!this.#dispatchWorkerThreadMessage(syncData)) return;
      }
    }
  };

  postMessage(message, transferOrOptions = undefined) {
    const prefix = "Failed to execute 'postMessage' on 'MessagePort'";
    webidl.requiredArguments(arguments.length, 1, prefix);
    if (this.#status !== "RUNNING") return;
    // Fast path: no transferables
    if (
      transferOrOptions === undefined ||
      transferOrOptions === null ||
      (arguments.length <= 1)
    ) {
      // Reject non-serializable values (e.g. URL) and per-instance
      // markAsUncloneable values before V8's serializer silently turns them
      // into `{}`, matching the web MessagePort path and Node's behavior.
      if (isUncloneable(message)) {
        throw new DOMException(
          "Cannot clone object of unsupported type.",
          "DataCloneError",
        );
      }
      op_host_post_message_raw(
        this.#id,
        serializeMessageData(message),
      );
      return;
    }
    message = webidl.converters.any(message);
    let options;
    if (
      webidl.type(transferOrOptions) === "Object" &&
      transferOrOptions !== undefined &&
      transferOrOptions[SymbolIterator] !== undefined
    ) {
      const transfer = webidl.converters["sequence<object>"](
        transferOrOptions,
        prefix,
        "Argument 2",
      );
      options = { transfer };
    } else {
      options = webidl.converters.StructuredSerializeOptions(
        transferOrOptions,
        prefix,
        "Argument 2",
      );
    }
    const { transfer } = options;
    for (let i = 0; i < transfer.length; i++) {
      const item = transfer[i];
      if (
        item !== null && typeof item === "object" &&
        ObjectPrototypeIsPrototypeOf(MessagePortPrototype, item) &&
        getMessagePortId(item) === null
      ) {
        throw new DOMException(
          "MessagePort in transfer list is already detached",
          "DataCloneError",
        );
      }
    }
    let data;
    try {
      data = serializeJsMessageData(message, transfer);
    } catch (e) {
      if (
        e !== null &&
        typeof e === "object" &&
        e.name === "DataCloneError"
      ) {
        if (e.message === "Can not transfer disentangled message port") {
          throw new DOMException(
            "MessagePort in transfer list is already detached",
            "DataCloneError",
          );
        }
        if (e.message === "[object Object] could not be cloned.") {
          throw new DOMException(
            "Cannot clone object of unsupported type.",
            "DataCloneError",
          );
        }
      }
      throw e;
    }
    op_host_post_message(this.#id, data);
  }

  // https://nodejs.org/api/worker_threads.html#workerterminate
  async terminate() {
    if (this.#status === "TERMINATED") {
      return undefined;
    }

    this.#status = "TERMINATED";
    const wasExited = this.#exited;
    op_host_terminate_worker(this.#id);
    this.#closeStdio();
    this.#failPendingControls();

    const completion = this.#executionCompletion;
    this.#executionCompletion = undefined;
    if (completion !== undefined && !wasExited) {
      try {
        await op_host_node_worker_execution_stopped(completion);
      } catch {
        // Worker already exited before termination ack was awaited.
      }
    }

    if (!wasExited && !this.#exited) {
      this.#finishExit(1);
      return 1;
    }

    // Worker already exited - Node.js returns undefined in this case
    // (the internal handle is already null).
    return undefined;
  }

  async [SymbolAsyncDispose]() {
    await this.terminate();
  }

  ref() {
    this[privateWorkerRef](true);
  }

  unref() {
    this[privateWorkerRef](false);
  }

  cpuUsage(prevValue?: { user: number; system: number }) {
    if (prevValue != null && !NumberIsNaN(prevValue)) {
      validateObject(prevValue, "prevValue");
      if (typeof prevValue.user !== "number") {
        throw new ERR_INVALID_ARG_TYPE(
          "prevValue.user",
          "number",
          prevValue.user,
        );
      }
      if (!NumberIsFinite(prevValue.user) || prevValue.user < 0) {
        throw new ERR_OUT_OF_RANGE(
          "prevValue.user",
          ">= 0 && <= 2^53",
          prevValue.user,
        );
      }
      if (typeof prevValue.system !== "number") {
        throw new ERR_INVALID_ARG_TYPE(
          "prevValue.system",
          "number",
          prevValue.system,
        );
      }
      if (!NumberIsFinite(prevValue.system) || prevValue.system < 0) {
        throw new ERR_OUT_OF_RANGE(
          "prevValue.system",
          ">= 0 && <= 2^53",
          prevValue.system,
        );
      }
    }

    if (this.#status !== "RUNNING") {
      return PromiseReject(new ERR_WORKER_NOT_RUNNING());
    }

    op_host_get_worker_cpu_usage(this.#id, workerCpuUsageBuffer);
    const user = workerCpuUsageBuffer[0];
    const system = workerCpuUsageBuffer[1];
    if (prevValue) {
      return PromiseResolve({
        user: user - prevValue.user,
        system: system - prevValue.system,
      });
    }
    return PromiseResolve({ user, system });
  }

  // https://nodejs.org/api/worker_threads.html#workerthreadname
  get threadName(): string | null {
    if (this.#exited) {
      return null;
    }
    return this.#name;
  }

  // fake performance
  readonly performance = globalThis.performance;
}

let isMainThread;
let resourceLimits;
let threadName: string = "";

let threadId = 0;
let workerData: unknown = null;
let environmentData = new SafeMap();

// Forward-declared so `__initWorkerThreads` can sync the post-init values
// of `parentPort`/`threadId`/etc. onto it as data properties. The tail of
// this IIFE fills in the rest (classes, helper functions, initial values
// for the mutable fields) and returns this object as the polyfill's
// exports. Synthetic ESM `import` snapshots these properties at first
// import - which is post-bootstrap - so consumers see the post-init
// values. CJS `require("worker_threads")` reads the same object.
const exportsObj: Record<string, unknown> = {};

// Like https://github.com/nodejs/node/blob/48655e17e1d84ba5021d7a94b4b88823f7c9c6cf/lib/internal/event_target.js#L611
interface NodeEventTarget extends
  Pick<
    EventEmitter,
    "eventNames" | "listenerCount" | "emit" | "removeAllListeners"
  > {
  setMaxListeners(n: number): void;
  getMaxListeners(): number;
  // deno-lint-ignore no-explicit-any
  off(eventName: string, listener: (...args: any[]) => void): NodeEventTarget;
  // deno-lint-ignore no-explicit-any
  on(eventName: string, listener: (...args: any[]) => void): NodeEventTarget;
  // deno-lint-ignore no-explicit-any
  once(eventName: string, listener: (...args: any[]) => void): NodeEventTarget;
  addListener: NodeEventTarget["on"];
  removeListener: NodeEventTarget["off"];
}

interface ParentPort extends NodeEventTarget {
  postMessage(message: unknown, transferOrOptions?: unknown): void;
  addEventListener(
    name: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | AddEventListenerOptions,
  ): void;
  removeEventListener(
    name: string,
    listener: EventListenerOrEventListenerObject,
  ): void;
  onmessage: ((ev: Event) => void) | null;
  // deno-lint-ignore no-explicit-any
  emit(...args: any[]): any;
  removeAllListeners(): void;
  setMaxListeners(n: number): void;
  getMaxListeners(): number;
  eventNames(): string[];
  listenerCount(): number;
  unref(): void;
  ref(): void;
  [key: symbol]: unknown;
}

// deno-lint-ignore no-explicit-any
let parentPort: ParentPort = null as any;

internals.__initWorkerThreads = (
  runningOnMainThread: boolean,
  workerId,
  maybeWorkerMetadata,
  moduleSpecifier,
) => {
  isMainThread = runningOnMainThread;
  internals.__isWorkerThread = !runningOnMainThread;

  if (isMainThread) {
    resourceLimits = {};
  }

  if (!isMainThread) {
    // TODO(bartlomieju): this is a really hacky way to provide
    // require in worker_threads - this should be rewritten to use proper
    // CJS/ESM loading
    if (moduleSpecifier) {
      globalThis.require = lazyModule().createRequire(
        StringPrototypeStartsWith(moduleSpecifier, "data:")
          ? `${Deno.cwd()}/[worker eval]`
          : moduleSpecifier,
      );
    }

    // Per-event-name listener map so the same listener reference
    // passed to parentPort.on twice for the same event registers only
    // once, matching Node MessagePort behavior. Maps are created on
    // demand since parentPort accepts any event name.
    // deno-lint-ignore no-explicit-any
    type ListenerMap = SafeMap<(...args: any[]) => void, (ev: any) => any>;
    const parentPortListeners: Record<string, ListenerMap> = ObjectCreate(null);
    const getParentPortListenerMap = (name: string): ListenerMap => {
      let map = parentPortListeners[name];
      if (map === undefined) {
        map = new SafeMap();
        parentPortListeners[name] = map;
      }
      return map;
    };

    // Create parentPort as a separate object that delegates to the web
    // worker's native APIs. We capture the native methods here (before
    // user code runs) so that user code overriding globalThis.postMessage
    // (e.g. Emscripten/z3-solver) doesn't cause infinite recursion.
    const nativePostMessage = FunctionPrototypeBind(
      globalThis.postMessage,
      globalThis,
    );
    const nativeAddEventListener = FunctionPrototypeBind(
      globalThis.addEventListener,
      globalThis,
    );
    const nativeRemoveEventListener = FunctionPrototypeBind(
      globalThis.removeEventListener,
      globalThis,
    );
    // Track message listener count to prevent double delivery.
    // When parentPort message listeners exist, suppress the web IDL
    // onmessage handler (globalThis.onmessage) since both would fire
    // for the same MessageEvent.
    let messageListenerCount = 0;
    // Track Web API message listeners to prevent underflow on
    // double-remove (same concern as the Node-style off() path).
    const webMessageListeners = new SafeSet();

    parentPort = ObjectCreate(null) as ParentPort;
    parentPort.postMessage = function (message, transferOrOptions?) {
      return nativePostMessage(message, transferOrOptions);
    };
    parentPort.addEventListener = function (name, listener, options?) {
      nativeAddEventListener(name, listener, options);
      if (name === "message" && !webMessageListeners.has(listener)) {
        webMessageListeners.add(listener);
        messageListenerCount++;
      }
    };
    parentPort.removeEventListener = function (name, listener) {
      nativeRemoveEventListener(name, listener);
      if (name === "message" && webMessageListeners.has(listener)) {
        webMessageListeners.delete(listener);
        messageListenerCount--;
      }
    };
    // Delegate parentPort.onmessage to globalThis.onmessage so that
    // setting parentPort.onmessage = handler works like the old code
    // where parentPort === globalThis.
    ObjectDefineProperty(parentPort, "onmessage", {
      __proto__: null,
      get() {
        return globalThis.onmessage;
      },
      set(handler) {
        globalThis.onmessage = handler;
      },
      configurable: true,
      enumerable: true,
    });

    // Only intercept globalThis.onmessage for Node worker threads
    // (not plain Deno web workers) to prevent double message delivery
    // when both parentPort.on('message') and self.onmessage are set.
    if (maybeWorkerMetadata) {
      let storedOnmessage: ((ev: Event) => void) | null = null;
      // Dynamically add/remove the forwarding listener so we don't
      // keep a permanent "message" listener on globalThis. A permanent
      // listener would make hasMessageEventListener() always true and
      // prevent the worker from exiting.
      let onmessageForwarder: ((ev: Event) => void) | null = null;
      ObjectDefineProperty(globalThis, "onmessage", {
        __proto__: null,
        get() {
          return storedOnmessage;
        },
        set(handler) {
          // Remove old forwarder if any
          if (onmessageForwarder) {
            nativeRemoveEventListener("message", onmessageForwarder);
            onmessageForwarder = null;
          }
          storedOnmessage = handler;
          // Add forwarder only when a handler is set
          if (typeof handler === "function") {
            onmessageForwarder = (ev: Event) => {
              if (messageListenerCount > 0) return;
              if (typeof storedOnmessage === "function") {
                storedOnmessage(ev);
              }
            };
            nativeAddEventListener("message", onmessageForwarder);
          }
        },
        configurable: true,
        enumerable: true,
      });
    }

    threadId = workerId;
    // denext: for process.exit()'s `--trace-exit` line (process.ts).
    internals.__nodeThreadId = workerId;
    let isWorkerThread = false;
    if (maybeWorkerMetadata) {
      const { 0: metadata, 1: _ } = maybeWorkerMetadata;
      workerData = metadata.workerData;
      environmentData = metadata.environmentData;
      isWorkerThread = metadata.isWorkerThread;
      threadName = metadata.name ?? "";
      const env = metadata.env;
      if (env) {
        lazyProcess().default.env = new Proxy(env, {
          set(target, prop, val) {
            if (typeof prop === "symbol") {
              target[prop] = val;
              return true;
            }
            target[prop] = String(val);
            return true;
          },
          defineProperty(target, property, attributes) {
            if (
              ObjectHasOwn(attributes, "get") ||
              ObjectHasOwn(attributes, "set")
            ) {
              throw new ERR_INVALID_OBJECT_DEFINE_PROPERTY(
                "'process.env' does not accept an " +
                  "accessor(getter/setter) descriptor",
              );
            }
            if (
              !attributes?.configurable || !attributes?.enumerable ||
              !attributes?.writable
            ) {
              throw new ERR_INVALID_OBJECT_DEFINE_PROPERTY(
                "'process.env' only accepts a " +
                  "configurable, writable," +
                  " and enumerable data descriptor",
              );
            }
            if (typeof property === "symbol") {
              ReflectDefineProperty(target, property, {
                __proto__: null,
                ...attributes,
              });
              return true;
            }
            target[property] = String(attributes.value);
            return true;
          },
        });
      }

      // Get resolved resource limits from the Rust side (includes V8
      // defaults for unspecified fields), matching Node.js behavior.
      const resolvedLimits = op_worker_get_resource_limits();
      if (resolvedLimits) {
        resourceLimits = ObjectAssign({}, resolvedLimits);
      } else {
        resourceLimits = {};
      }

      // Set lazyProcess().default.argv for worker threads.
      // In Node.js, worker lazyProcess().default.argv is [execPath, scriptPath, ...argv].
      if (isWorkerThread) {
        let scriptPath;
        if (metadata.isEval) {
          scriptPath = "[worker eval]";
        } else if (
          moduleSpecifier &&
          StringPrototypeStartsWith(moduleSpecifier, "file:")
        ) {
          scriptPath = lazyUrl().fileURLToPath(moduleSpecifier);
        } else {
          scriptPath = moduleSpecifier ?? "";
        }
        lazyProcess().default.argv = [
          lazyProcess().default.execPath,
          scriptPath,
        ];
        if (metadata.argv) {
          for (let i = 0; i < metadata.argv.length; i++) {
            lazyProcess().default.argv[i + 2] = metadata.argv[i];
          }
        }

        // Set lazyProcess().default.execArgv for worker threads.
        const preloadModules: string[] = [];
        const vfsLoadSources: string[] = [];
        if (metadata.execArgv) {
          lazyProcess().default.execArgv = metadata.execArgv;
          const nodeOptionsBinding = core.loadExtScript(
            "ext:deno_node/internal_binding/node_options.ts",
          );
          nodeOptionsBinding.setOptionSourceExecArgv(metadata.execArgv);

          // Apply worker-local env.NODE_OPTIONS flags (node_options.ts reads
          // process-wide OS env, which does not reflect an isolated worker env).
          if (
            metadata.env &&
            typeof metadata.env.NODE_OPTIONS === "string" &&
            metadata.env.NODE_OPTIONS.length > 0
          ) {
            const envTokens = splitWorkerNodeOptions(metadata.env.NODE_OPTIONS);
            for (let i = 0; i < envTokens.length; i++) {
              const tok = envTokens[i];
              if (tok === "--trace-exit") {
                nodeOptionsBinding.setOptionValue("--trace-exit", true);
              } else if (tok === "--no-trace-exit") {
                nodeOptionsBinding.setOptionValue("--trace-exit", false);
              } else if (tok === "--trace-warnings") {
                nodeOptionsBinding.setOptionValue("--trace-warnings", true);
                lazyProcess().default.traceProcessWarnings = true;
              } else if (tok === "--no-trace-warnings") {
                nodeOptionsBinding.setOptionValue("--trace-warnings", false);
                lazyProcess().default.traceProcessWarnings = false;
              } else if (tok === "--no-warnings") {
                nodeOptionsBinding.setOptionValue("--warnings", false);
              } else if (tok === "--pending-deprecation") {
                nodeOptionsBinding.setOptionValue(
                  "--pending-deprecation",
                  true,
                );
              } else if (tok === "--no-deprecation") {
                nodeOptionsBinding.setOptionValue("--deprecation", false);
              } else if (tok === "--throw-deprecation") {
                nodeOptionsBinding.setOptionValue("--throw-deprecation", true);
              } else if (tok === "-r" || tok === "--require") {
                if (i + 1 < envTokens.length) {
                  ArrayPrototypePush(preloadModules, envTokens[++i]);
                }
              } else if (StringPrototypeStartsWith(tok, "--require=")) {
                ArrayPrototypePush(
                  preloadModules,
                  StringPrototypeSlice(tok, "--require=".length),
                );
              }
            }
          }

          for (let i = 0; i < metadata.execArgv.length; i++) {
            const arg = String(metadata.execArgv[i]);
            if (arg === "--") {
              break;
            }
            if (arg === "--trace-warnings") {
              lazyProcess().default.traceProcessWarnings = true;
            } else if (arg === "--no-trace-warnings") {
              lazyProcess().default.traceProcessWarnings = false;
            } else if (arg === "--trace-exit") {
              nodeOptionsBinding.setOptionValue("--trace-exit", true);
            } else if (arg === "--no-trace-exit") {
              nodeOptionsBinding.setOptionValue("--trace-exit", false);
            }
            // denext: the worker's own `--heapsnapshot-near-heap-limit`.
            if (
              StringPrototypeStartsWith(arg, "--heapsnapshot-near-heap-limit=")
            ) {
              const limit = NumberParseInt(
                StringPrototypeSlice(
                  arg,
                  "--heapsnapshot-near-heap-limit=".length,
                ),
                10,
              );
              if (limit > 0) {
                lazyV8().setHeapSnapshotNearHeapLimit(limit);
              }
            } else if (
              StringPrototypeStartsWith(arg, "--vfs-load=") ||
              StringPrototypeStartsWith(arg, "--vfs_load=")
            ) {
              const vfsSource = StringPrototypeSlice(arg, "--vfs-load=".length);
              if (vfsSource.length > 0) {
                ArrayPrototypePush(vfsLoadSources, vfsSource);
              }
            } else if (
              (arg === "--vfs-load" || arg === "--vfs_load") &&
              i + 1 < metadata.execArgv.length
            ) {
              const vfsSource = String(metadata.execArgv[++i]);
              if (vfsSource.length > 0) {
                ArrayPrototypePush(vfsLoadSources, vfsSource);
              }
            } else if (
              (arg === "-r" || arg === "--require") &&
              i + 1 < metadata.execArgv.length
            ) {
              ArrayPrototypePush(
                preloadModules,
                String(metadata.execArgv[++i]),
              );
            } else if (StringPrototypeStartsWith(arg, "--require=")) {
              ArrayPrototypePush(
                preloadModules,
                StringPrototypeSlice(arg, "--require=".length),
              );
            }
          }
        }

        // Replace lazyProcess().default.stdin with a Readable that receives
        // data from the parent via WORKER_STDIN messages. Messages are
        // intercepted by the worker control hook (not a global "message"
        // listener) so workers that never read stdin can exit cleanly; reading
        // from stdin lazily attaches a keep-alive listener until stdin ends.
        let handleStdinControl: ((msg: unknown) => boolean) | null = null;
        if (metadata.hasStdin) {
          let stdinEnded = false;
          let stdinKeepAliveAttached = false;
          const stdinKeepAlive = () => {};
          const detachStdinKeepAlive = () => {
            if (stdinKeepAliveAttached) {
              stdinKeepAliveAttached = false;
              nativeRemoveEventListener("message", stdinKeepAlive);
            }
          };
          const workerStdin = new (lazyStream().Readable)({
            read() {
              if (!stdinEnded && !stdinKeepAliveAttached) {
                stdinKeepAliveAttached = true;
                nativeAddEventListener("message", stdinKeepAlive);
              }
            },
          });
          lazyProcess().default.stdin = workerStdin;

          handleStdinControl = (msg: unknown): boolean => {
            if (isWorkerStdinMsg(msg)) {
              // deno-lint-ignore deno-internal/prefer-primordials
              workerStdin.push(msg.data);
              return true;
            }
            if (isWorkerStdinEndMsg(msg)) {
              stdinEnded = true;
              detachStdinKeepAlive();
              // deno-lint-ignore deno-internal/prefer-primordials
              workerStdin.push(null);
              return true;
            }
            return false;
          };
        }

        // Forward stdout writes to the parent so worker.stdout
        // is readable from the host side.
        const kWorkerInternalStdioWrite = SymbolFor(
          "denext.workerInternalStdioWrite",
        );
        const origStdoutWrite = FunctionPrototypeBind(
          lazyProcess().default.stdout.write,
          lazyProcess().default.stdout,
        );
        const wrappedStdoutWrite = function (
          chunk,
          encoding,
          callback,
        ) {
          parentPort.postMessage({
            type: "WORKER_STDOUT",
            data: chunk,
          });
          // With `stdout: true` the parent reads the output from
          // `worker.stdout` only, as in Node; it must not also reach the
          // process's own stdout.
          if (metadata.pipeStdout) {
            return pipedWriteDone(encoding, callback);
          }
          return FunctionPrototypeCall(
            origStdoutWrite,
            lazyProcess().default.stdout,
            chunk,
            encoding,
            callback,
          );
        };
        if (!metadata.pipeStdout) {
          wrappedStdoutWrite[kWorkerInternalStdioWrite] = true;
        }
        lazyProcess().default.stdout.write = wrappedStdoutWrite;

        // Forward stderr writes to the parent so worker.stderr
        // is readable from the host side.
        const origStderrWrite = FunctionPrototypeBind(
          lazyProcess().default.stderr.write,
          lazyProcess().default.stderr,
        );
        const wrappedStderrWrite = function (
          chunk,
          encoding,
          callback,
        ) {
          parentPort.postMessage({
            type: "WORKER_STDERR",
            data: chunk,
          });
          if (metadata.pipeStderr) {
            return pipedWriteDone(encoding, callback);
          }
          return FunctionPrototypeCall(
            origStderrWrite,
            lazyProcess().default.stderr,
            chunk,
            encoding,
            callback,
          );
        };
        if (!metadata.pipeStderr) {
          wrappedStderrWrite[kWorkerInternalStdioWrite] = true;
        }
        lazyProcess().default.stderr.write = wrappedStderrWrite;

        // In Node, `console` in a worker writes to the worker's
        // `process.stdout` / `process.stderr`, so with `stdout: true` /
        // `stderr: true` its output arrives on `worker.stdout` /
        // `worker.stderr`. Deno's console prints straight to the isolate's
        // stdio, so route it through the piped streams instead.
        if (metadata.pipeStdout || metadata.pipeStderr) {
          routeConsoleToPipedStdio(
            !!metadata.pipeStdout,
            !!metadata.pipeStderr,
          );
        }

        if (preloadModules.length > 0) {
          lazyModule()._preloadModules(preloadModules);
        }

        if (vfsLoadSources.length > 0) {
          const vfsMod = core.loadExtScript("ext:deno_node/vfs.js");
          for (let i = 0; i < vfsLoadSources.length; i++) {
            vfsMod[SymbolFor("denext.vfsLoadWorker")](vfsLoadSources[i]);
          }
        }

        // denext: answer the Worker object's requests (see `kWorkerControl`)
        // and piped WORKER_STDIN messages without adding a global "message"
        // listener that would keep an idle worker alive.
        internals.setWorkerControlHook?.((message) => {
          if (handleStdinControl && handleStdinControl(message)) {
            return true;
          }
          if (!isWorkerControlMsg(message, kWorkerControl)) return false;
          let reply;
          try {
            reply = {
              type: kWorkerControlReply,
              id: message.id,
              result: runWorkerControl(message.op, message.args),
            };
          } catch (err) {
            reply = {
              type: kWorkerControlReply,
              id: message.id,
              error: { message: err?.message ?? String(err), code: err?.code },
            };
          }
          parentPort.postMessage(reply);
          return true;
        });
      }
    }
    patchMessagePortIfFound(workerData);

    parentPort.off = parentPort.removeListener = function (
      name,
      listener,
    ) {
      const map = parentPortListeners[name];
      if (map !== undefined) {
        const wrapper = map.get(listener);
        if (wrapper !== undefined) {
          nativeRemoveEventListener(name, wrapper);
          map.delete(listener);
          if (name === "message") messageListenerCount--;
        }
      }
      return parentPort;
    };
    parentPort.on = parentPort.addListener = function (
      name,
      listener,
    ) {
      const map = getParentPortListenerMap(name);
      if (map.has(listener)) {
        // Same listener already registered for this event -- dedup to
        // match Node MessagePort behavior.
        return parentPort;
      }
      // deno-lint-ignore no-explicit-any
      const _listener = (ev: any) => {
        const message = ev.data;
        patchMessagePortIfFound(message);
        return listener(message);
      };
      map.set(listener, _listener);
      nativeAddEventListener(name, _listener);
      if (name === "message") messageListenerCount++;
      return parentPort;
    };

    parentPort.once = function (name, listener) {
      const map = getParentPortListenerMap(name);
      if (map.has(listener)) {
        return parentPort;
      }
      // deno-lint-ignore no-explicit-any
      const _listener = (ev: any) => {
        map.delete(listener);
        if (name === "message") messageListenerCount--;
        const message = ev.data;
        patchMessagePortIfFound(message);
        return listener(message);
      };
      map.set(listener, _listener);
      nativeAddEventListener(name, _listener, { once: true });
      if (name === "message") messageListenerCount++;
      return parentPort;
    };

    let parentPortMaxListeners = 10;
    parentPort.setMaxListeners = (n: number) => {
      parentPortMaxListeners = n;
      return parentPort;
    };
    parentPort.getMaxListeners = () => parentPortMaxListeners;
    parentPort.eventNames = () => {
      const names: string[] = [];
      const keys = ObjectKeys(parentPortListeners);
      for (let i = 0; i < keys.length; i++) {
        const name = keys[i];
        const map = parentPortListeners[name];
        if (map !== undefined && map.size > 0) {
          ArrayPrototypePush(names, name);
        }
      }
      return names;
    };
    parentPort.listenerCount = (name: string) => {
      const map = parentPortListeners[name];
      return map !== undefined ? map.size : 0;
    };
    parentPort.listeners = (name: string) => {
      const map = parentPortListeners[name];
      return map !== undefined ? ArrayFrom(MapPrototypeKeys(map)) : [];
    };
    parentPort.rawListeners = (name: string) => parentPort.listeners(name);
    parentPort.prependListener = (
      name: string,
      // deno-lint-ignore no-explicit-any
      listener: (...args: any[]) => void,
    ) => parentPort.on(name, listener);
    parentPort.prependOnceListener = (
      name: string,
      // deno-lint-ignore no-explicit-any
      listener: (...args: any[]) => void,
    ) => parentPort.once(name, listener);

    // deno-lint-ignore no-explicit-any
    parentPort.emit = (name: string, ...args: any[]) => {
      const map = parentPortListeners[name];
      if (map === undefined || map.size === 0) {
        if (name === "error") {
          const err = args[0];
          throw ObjectPrototypeIsPrototypeOf(ErrorPrototype, err)
            ? err
            : new Error(String(err));
        }
        return false;
      }
      const listeners = ArrayFrom(MapPrototypeKeys(map));
      for (let i = 0; i < listeners.length; i++) {
        FunctionPrototypeApply(listeners[i], parentPort, args);
      }
      return true;
    };
    parentPort.removeAllListeners = (name?: string) => {
      if (name !== undefined) {
        const map = parentPortListeners[name];
        if (map !== undefined) {
          for (
            const { 0: listener, 1: wrapper } of new SafeMapIterator(map)
          ) {
            nativeRemoveEventListener(name, wrapper);
            map.delete(listener);
            if (name === "message") messageListenerCount--;
          }
          delete parentPortListeners[name];
        }
      } else {
        const keys = ObjectKeys(parentPortListeners);
        for (let i = 0; i < keys.length; i++) {
          parentPort.removeAllListeners(keys[i]);
        }
      }
      return parentPort;
    };

    nativeAddEventListener("offline", () => {
      parentPort.emit("close");
    });
    parentPort.unref = () => {
      parentPort[unrefParentPort] = true;
      // Also set on globalThis so runtime/js/99_main.js event loop
      // check (globalThis[unrefParentPort]) still works.
      globalThis[unrefParentPort] = true;
    };
    parentPort.ref = () => {
      parentPort[unrefParentPort] = false;
      globalThis[unrefParentPort] = false;
    };

    if (isWorkerThread) {
      // Notify the host that the worker is online
      parentPort.postMessage(
        {
          type: "WORKER_ONLINE",
        } satisfies WorkerOnlineMsg,
      );
    }
  }

  // In Node, `globalThis.MessageChannel` / `globalThis.MessagePort` ARE
  // the `worker_threads` versions (so port instances have
  // `.on`/`.off`/`.emit`/etc., and `worker_threads.MessagePort` is
  // identity-equal to the global `MessagePort`). Tests in the
  // node_compat suite import individual helpers from `worker_threads`
  // and then use `MessageChannel` from the global scope, expecting
  // Node-style ports. Override the global symbols once at bootstrap so
  // this pattern works. `instanceof MessageChannel` / `instanceof
  // MessagePort` still work either way because both Node wrappers
  // route through the web prototype chain.
  try {
    ObjectDefineProperty(globalThis, "MessageChannel", {
      __proto__: null,
      value: NodeMessageChannel,
      writable: true,
      enumerable: false,
      configurable: true,
    });
    ObjectDefineProperty(globalThis, "MessagePort", {
      __proto__: null,
      value: NodeMessagePort,
      writable: true,
      enumerable: false,
      configurable: true,
    });
  } catch {
    // globalThis may be a sandbox without writable property descriptors;
    // ignore.
  }

  // Register this thread in the cross-thread registry so it can receive
  // `postMessageToThread` calls.
  setupCrossThreadMessaging();

  // Sync the post-init values of the module-local lets onto the exports
  // object so first-import snapshots (via the synthetic ESM dispatch) and
  // `require("worker_threads")` reads both see the bootstrap-resolved
  // values rather than the initial placeholders.
  exportsObj.parentPort = parentPort;
  exportsObj.threadId = threadId;
  exportsObj.workerData = workerData;
  exportsObj.isMainThread = isMainThread;
  exportsObj.resourceLimits = resourceLimits;
  exportsObj.threadName = threadName;
};

function getEnvironmentData(key: unknown) {
  return environmentData.get(key);
}

function setEnvironmentData(key: unknown, value?: unknown) {
  if (value === undefined) {
    environmentData.delete(key);
  } else {
    environmentData.set(key, value);
  }
}

const SHARE_ENV = SymbolFor("nodejs.worker_threads.SHARE_ENV");

// ---------------------------------------------------------------
// Cross-thread messaging (`postMessageToThread` / `workerMessage`)
// ---------------------------------------------------------------
//
// Each thread (main + every Node worker) registers itself with the Rust
// side via `op_node_worker_thread_register`, which hands back a receive
// channel. The send side lives in a process-wide table keyed by thread
// id; any thread can post to any other thread by id, and the receive
// loop here decodes the envelope and dispatches it as a `workerMessage`
// event on `process`.
//
// A short envelope { sender, id, kind, payload, status? } wraps each
// payload so we can carry the sender id alongside an ack message back to
// the sender once the destination's `workerMessage` listeners have run.
// The ack resolves the sender's pending promise (or rejects it on
// listener throw / timeout), matching the Node.js semantics that
// `postMessageToThread` only resolves once the destination has actually
// handled the message.

const kMessageKindData = 0;
const kMessageKindAck = 1;
const kAckStatusOk = 0;
const kAckStatusError = 1;

let threadMessageRid: number | undefined;
let workerMessageListenerCount = 0;
let nextThreadMessageId = 1;
let crossThreadSetUp = false;
let crossThreadMessagingSetUp = false;
const pendingThreadMessages = new SafeMap<
  number,
  {
    resolve: (v: void) => void;
    reject: (err: unknown) => void;
    timer: number | undefined;
    cleanup?: () => void;
  }
>();

function isCrossThreadEnvelope(
  v: unknown,
): v is {
  sender: number;
  id: number;
  kind: number;
  payload?: unknown;
  status?: number;
} {
  return typeof v === "object" && v !== null &&
    ObjectHasOwn(v, "__nodeWorkerMessage") &&
    (v as { __nodeWorkerMessage: unknown }).__nodeWorkerMessage === true;
}

function deliverThreadMessageAck(
  id: number,
  status: number,
) {
  const pending = pendingThreadMessages.get(id);
  if (pending === undefined) return;
  pendingThreadMessages.delete(id);
  if (pending.timer !== undefined) clearTimeout(pending.timer);
  pending.cleanup?.();
  if (status === kAckStatusOk) {
    pending.resolve(undefined);
  } else {
    pending.reject(new ERR_WORKER_MESSAGING_ERRORED());
  }
}

function sendAck(
  senderThreadId: number,
  id: number,
  status: number,
) {
  try {
    const envelope = {
      __nodeWorkerMessage: true,
      sender: threadId,
      id,
      kind: kMessageKindAck,
      status,
    };
    const data = serializeJsMessageData(envelope, []);
    // Acks bypass the listener-count gate: the sender is, by definition,
    // waiting on this reply even though it has no `workerMessage`
    // listener of its own.
    op_node_worker_thread_post_message(senderThreadId, data, true);
  } catch {
    // Best-effort: a failed ack just means the sender will time out.
  }
}

async function pollCrossThreadMessages() {
  if (threadMessageRid === undefined) return;
  while (threadMessageRid !== undefined) {
    const promise = op_node_worker_thread_recv_message(threadMessageRid);
    // Don't let the cross-thread receive op keep the event loop alive
    // on its own: the thread should be free to exit when there's no
    // other work, even though we're permanently parked on this op.
    core.unrefOpPromise(promise);
    const data = await promise;
    if (data === null) return;
    let envelope;
    try {
      envelope = deserializeJsMessageData(data)[0];
    } catch {
      continue;
    }
    if (!isCrossThreadEnvelope(envelope)) {
      continue;
    }
    if (envelope.kind === kMessageKindAck) {
      deliverThreadMessageAck(envelope.id, envelope.status ?? kAckStatusOk);
      continue;
    }
    // kMessageKindData - surface to user code as a `workerMessage` event
    // on `process`, then ack with whatever the listeners produced.
    patchMessagePortIfFound(envelope.payload);
    let status = kAckStatusOk;
    try {
      lazyProcess().default.emit(
        "workerMessage",
        envelope.payload,
        envelope.sender,
      );
    } catch {
      status = kAckStatusError;
    }
    sendAck(envelope.sender, envelope.id, status);
  }
}

// Eagerly observe listener add/remove for `workerMessage` so the count
// is always in sync. Actual registration of the cross-thread resource
// is deferred to `ensureCrossThreadMessaging` so threads that never
// touch `postMessageToThread` don't carry an extra entry in
// `core.resources()` (which several finalization tests assert on).
function setupCrossThreadMessaging() {
  // Idempotent: under the deferred node bootstrap this is invoked lazily
  // from the `Worker` constructor on the main thread (where `initialize()`
  // -- and thus `__initWorkerThreads` -- never auto-runs), as well as
  // eagerly from `__initWorkerThreads` on workers and the eager main path.
  // Installing the `newListener` hook twice would double-count listeners.
  if (crossThreadMessagingSetUp) return;
  crossThreadMessagingSetUp = true;
  workerMessageListenerCount =
    lazyProcess().default.listenerCount?.("workerMessage") ?? 0;
  if (workerMessageListenerCount > 0) {
    ensureCrossThreadMessaging();
  }

  lazyProcess().default.on("newListener", (eventName: string) => {
    if (eventName === "workerMessage") {
      workerMessageListenerCount++;
      ensureCrossThreadMessaging();
      op_node_worker_thread_set_listener_count(
        threadId,
        workerMessageListenerCount,
      );
    }
  });
  lazyProcess().default.on("removeListener", (eventName: string) => {
    if (eventName === "workerMessage") {
      if (workerMessageListenerCount > 0) workerMessageListenerCount--;
      if (crossThreadSetUp) {
        op_node_worker_thread_set_listener_count(
          threadId,
          workerMessageListenerCount,
        );
      }
    }
  });
}

function ensureCrossThreadMessaging() {
  if (crossThreadSetUp) return;
  crossThreadSetUp = true;
  threadMessageRid = op_node_worker_thread_register(threadId);
  // Sync any listener count observed via `newListener` before the
  // registry slot existed.
  if (workerMessageListenerCount > 0) {
    op_node_worker_thread_set_listener_count(
      threadId,
      workerMessageListenerCount,
    );
  }
  // The poll loop runs forever; the underlying receive op resolves to
  // null when the channel is torn down, ending the loop cleanly.
  pollCrossThreadMessages();
}

// https://nodejs.org/api/worker_threads.html#workerpostmessagetothreadthreadid-value-transferlist-timeout
function postMessageToThread(
  targetThreadId: number,
  value?: unknown,
  transferListOrTimeout?: unknown[] | number,
  maybeTimeout?: number,
): Promise<void> {
  let transferList: unknown[] | undefined;
  let timeout: number | undefined;
  try {
    validateInteger(targetThreadId, "threadId", 0);
    if (ArrayIsArray(transferListOrTimeout)) {
      transferList = transferListOrTimeout;
      timeout = maybeTimeout;
    } else if (typeof transferListOrTimeout === "number") {
      timeout = transferListOrTimeout;
    } else if (transferListOrTimeout !== undefined) {
      throw new ERR_INVALID_ARG_TYPE(
        "transferList",
        "Array",
        transferListOrTimeout,
      );
    }
    if (timeout !== undefined) {
      validateInteger(timeout, "timeout", 0);
    }
    if (transferList !== undefined) {
      validateArray(transferList, "transferList");
    }
    if (targetThreadId === threadId) {
      throw new ERR_WORKER_MESSAGING_SAME_THREAD();
    }
  } catch (err) {
    return PromiseReject(err);
  }

  // Senders also need to be registered so the destination's ack can
  // find them. Cheap no-op after the first call.
  ensureCrossThreadMessaging();

  const id = nextThreadMessageId++;
  let data;
  try {
    const envelope = {
      __nodeWorkerMessage: true,
      sender: threadId,
      id,
      kind: kMessageKindData,
      payload: value,
    };
    data = serializeJsMessageData(envelope, transferList ?? []);
  } catch (err) {
    return PromiseReject(err);
  }

  // Register the pending entry *before* posting so that an ack delivered
  // synchronously by a single-threaded test runner still finds it.
  let pendingResolve!: (v: void) => void;
  let pendingReject!: (err: unknown) => void;
  const promise = new Promise<void>((resolve, reject) => {
    pendingResolve = resolve;
    pendingReject = reject;
  });
  let timer: number | undefined;
  if (timeout !== undefined && timeout > 0) {
    timer = setTimeout(() => {
      const entry = pendingThreadMessages.get(id);
      if (entry !== undefined) {
        pendingThreadMessages.delete(id);
        entry.cleanup?.();
        pendingReject(new ERR_WORKER_MESSAGING_TIMEOUT());
      }
    }, timeout);
  }
  const pendingEntry: {
    resolve: (v: void) => void;
    reject: (err: unknown) => void;
    timer: number | undefined;
    cleanup?: () => void;
  } = {
    resolve: pendingResolve,
    reject: pendingReject,
    timer,
  };
  pendingThreadMessages.set(id, pendingEntry);

  const tryPost = (): number => {
    return op_node_worker_thread_post_message(targetThreadId, data, false);
  };

  let result;
  try {
    result = tryPost();
  } catch (err) {
    pendingThreadMessages.delete(id);
    if (timer !== undefined) clearTimeout(timer);
    return PromiseReject(err);
  }
  // 0 = no such thread, 1 = destination has no `workerMessage` listener.
  // If the destination is a live worker that hasn't finished booting yet (or
  // has an explicit timeout while blocked, e.g. Atomics.wait), retry until
  // it registers a listener, exits, or times out.
  if (result === 0 || result === 1) {
    const targetWorker = activeWorkersById.get(targetThreadId);
    const shouldRetry = targetWorker !== undefined && (
      !targetWorker[kWorkerHasReceivedMessage] ||
      (timeout !== undefined && timeout > 0)
    );
    if (!shouldRetry) {
      pendingThreadMessages.delete(id);
      if (timer !== undefined) clearTimeout(timer);
      return PromiseReject(new ERR_WORKER_MESSAGING_FAILED());
    }

    let retryTimer: number | undefined;
    const stopRetry = () => {
      if (retryTimer !== undefined) {
        clearTimeout(retryTimer);
        retryTimer = undefined;
      }
      targetWorker.off("exit", onTargetExit);
    };
    const onTargetExit = () => {
      stopRetry();
      const entry = pendingThreadMessages.get(id);
      if (entry !== undefined) {
        pendingThreadMessages.delete(id);
        if (entry.timer !== undefined) clearTimeout(entry.timer);
        pendingReject(new ERR_WORKER_MESSAGING_FAILED());
      }
    };
    pendingEntry.cleanup = stopRetry;
    targetWorker.once("exit", onTargetExit);

    const retryLoop = () => {
      retryTimer = undefined;
      if (!pendingThreadMessages.has(id)) {
        stopRetry();
        return;
      }
      if (!activeWorkersById.has(targetThreadId)) {
        onTargetExit();
        return;
      }
      let nextResult: number;
      try {
        nextResult = tryPost();
      } catch (err) {
        stopRetry();
        pendingThreadMessages.delete(id);
        if (timer !== undefined) clearTimeout(timer);
        pendingReject(err);
        return;
      }
      if (nextResult === 2) {
        stopRetry();
        return;
      }
      if (
        !(timeout !== undefined && timeout > 0) &&
        targetWorker[kWorkerHasReceivedMessage]
      ) {
        onTargetExit();
        return;
      }
      retryTimer = setTimeout(retryLoop, 5);
    };
    retryTimer = setTimeout(retryLoop, 5);
  }

  return promise;
}

function markAsUntransferable(obj: object) {
  // Primitives are silently ignored to match Node.
  if (obj === null) return;
  const t = typeof obj;
  if (t !== "object" && t !== "function") return;

  if (core.isArrayBuffer(obj)) {
    // Sets V8's detach key so postMessage(..., [ab]) throws DataCloneError
    // without detaching the buffer.
    op_mark_as_untransferable(obj as ArrayBuffer);
  }

  // For non-ArrayBuffer transferables (e.g. MessagePort) Node uses a
  // symbol marker that postMessage checks before adding to the transfer
  // list; we also set it on ArrayBuffer so `isMarkedAsUntransferable`
  // returns true without needing to poke at V8's detach key from JS.
  ObjectDefineProperty(obj, untransferableSymbol, {
    __proto__: null,
    value: true,
    enumerable: false,
    writable: false,
    configurable: false,
  });
}

function isMarkedAsUntransferable(obj: unknown): boolean {
  if (obj === null) return false;
  const t = typeof obj;
  if (t !== "object" && t !== "function") return false;
  // Check own property -- Node's spec is explicit that the mark is *not*
  // inherited through the prototype chain.
  return ObjectHasOwn(obj as object, untransferableSymbol) &&
    (obj as Record<symbol, unknown>)[untransferableSymbol] === true;
}

function markAsUncloneable(obj: unknown) {
  return webMarkAsUncloneable(obj);
}
const lazyVm = () => core.loadExtScript("ext:deno_node/vm.js");

// Move a MessagePort into a vm.Context. The returned object lives in the
// target context (so its prototype chain is in that realm and it is *not*
// `instanceof Object` in the calling realm). Messages arriving on the
// underlying port are deserialized without the global host-object
// deserializers, mirroring Node's behavior where the target context lacks
// the JS classes registered in the source realm: any host object (e.g. a
// crypto KeyObject) triggers `messageerror` with the
// `ERR_MESSAGE_TARGET_CONTEXT_UNAVAILABLE` code, while plain transferable
// data is delivered as `message`.
function moveMessagePortToContext(
  port: MessagePort,
  context: object,
): object {
  if (!(ObjectPrototypeIsPrototypeOf(MessagePortPrototype, port))) {
    throw new ERR_INVALID_ARG_TYPE("port", "MessagePort", port);
  }
  // Node checks closed-port state before vm.Context to give a clearer
  // error when the port is detached -- order matters for tests in the
  // node_compat suite that pass an empty {} as the context.
  const portId = getMessagePortId(port);
  if (portId === null) {
    throw new ERR_CLOSED_MESSAGE_PORT();
  }
  const vm = lazyVm();
  if (!vm.isContext(context)) {
    throw new ERR_INVALID_ARG_TYPE("context", "vm.Context", context);
  }
  // Take ownership of the port: clear the id on the original so it can no
  // longer be used from this context.
  setMessagePortId(port, null);

  // Create the port wrapper and its methods inside the target vm.Context so
  // its prototype chain, methods (`instanceof Function`), event objects, and
  // thrown DOMExceptions all belong to the target realm, matching Node.
  const createTargetPort = vm.runInContext(
    `(function(startHost, closeHost, postHost) {
      class DOMException extends Error {
        constructor(message, name) {
          super(message);
          this.name = name || 'Error';
        }
      }
      const port = {
        start() { startHost(); },
        close() { closeHost(); },
        postMessage(msg, transfer) {
          try {
            postHost(msg, transfer);
          } catch (e) {
            throw new DOMException(
              e && e.message ? String(e.message) : 'Could not clone object',
              e && e.name ? String(e.name) : 'DataCloneError',
            );
          }
        },
      };
      return {
        port,
        makeObject() { return {}; },
        makeArray() { return []; },
        makeEvent(data, ports) { return { data, ports }; },
        makeTargetContextError(msg) {
          const err = new Error(msg);
          err.code = 'ERR_MESSAGE_TARGET_CONTEXT_UNAVAILABLE';
          return err;
        },
      };
    })`,
    context,
  );

  let enabled = false;
  let closed = false;

  const convertToContext = (
    // deno-lint-ignore no-explicit-any
    val: any,
    // deno-lint-ignore no-explicit-any
    seen: SafeMap<any, any>,
    // deno-lint-ignore no-explicit-any
    helpers: any,
    // deno-lint-ignore no-explicit-any
  ): any => {
    if (val === null || typeof val !== "object") {
      return val;
    }
    if (seen.has(val)) {
      return seen.get(val);
    }
    if (ObjectPrototypeIsPrototypeOf(MessagePortPrototype, val)) {
      const moved = moveMessagePortToContext(val, context);
      seen.set(val, moved);
      return moved;
    }
    if (ArrayIsArray(val)) {
      const arr = helpers.makeArray();
      seen.set(val, arr);
      for (let i = 0; i < val.length; i++) {
        arr[i] = convertToContext(val[i], seen, helpers);
      }
      return arr;
    }
    const out = helpers.makeObject();
    seen.set(val, out);
    const keys = ObjectKeys(val);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      out[k] = convertToContext(val[k], seen, helpers);
    }
    return out;
  };

  const startHost = () => {
    if (enabled || closed) return;
    enabled = true;
    (async () => {
      while (!closed) {
        let data;
        try {
          data = await op_message_port_recv_message(portId);
        } catch {
          break;
        }
        if (data === null) break;
        let message;
        // deno-lint-ignore no-explicit-any
        let transferredPorts: any[] = [];
        const hasTransferables = !ArrayBufferIsView(data) &&
          ArrayIsArray(data.transferables) &&
          data.transferables.length > 0;
        try {
          if (hasTransferables) {
            const { 0: rawMsg, 1: rawTransferables } = deserializeJsMessageData(
              data,
            );
            const seen = new SafeMap();
            message = convertToContext(rawMsg, seen, helpers);
            const ctxPorts = helpers.makeArray();
            for (let i = 0; i < rawTransferables.length; i++) {
              const t = rawTransferables[i];
              if (ObjectPrototypeIsPrototypeOf(MessagePortPrototype, t)) {
                ctxPorts[ctxPorts.length] = convertToContext(t, seen, helpers);
              }
            }
            transferredPorts = ctxPorts;
          } else {
            // Intentionally deserialize without the host-object deserializers
            // registry. Any host object marker in the stream throws, which we
            // surface as `messageerror` per Node semantics.
            const rawMsg = deserializeMessageData(
              ArrayBufferIsView(data) ? data : data.data,
              false,
            );
            message = convertToContext(rawMsg, new SafeMap(), helpers);
            transferredPorts = helpers.makeArray();
          }
        } catch {
          const err = helpers.makeTargetContextError(
            "Message could not be deserialized in the target context",
          );
          if (typeof wrapper.onmessageerror === "function") {
            try {
              wrapper.onmessageerror(
                helpers.makeEvent(err, helpers.makeArray()),
              );
            } catch {
              // Silently ignore - user handler errors must not break the loop.
            }
          }
          await op_void_async_deferred();
          continue;
        }
        if (typeof wrapper.onmessage === "function") {
          try {
            wrapper.onmessage(helpers.makeEvent(message, transferredPorts));
          } catch {
            // Silently ignore - user handler errors must not break the loop.
          }
        }
        // One task per message, as MessagePort.start() in 13_message_port.js:
        // the recv op resolves at once when a message is already queued.
        await op_void_async_deferred();
      }
    })();
  };

  const closeHost = () => {
    if (closed) return;
    closed = true;
    try {
      core.close(portId);
    } catch {
      // ignore
    }
  };

  const postHost = (msg: unknown, transfer?: unknown) => {
    if (closed) return;
    if (msg === context) {
      throw new DOMException(
        "Cannot clone global object",
        "DataCloneError",
      );
    }
    if (transfer !== undefined) {
      const serialized = serializeJsMessageData(
        msg,
        ArrayIsArray(transfer) ? transfer : [],
      );
      op_message_port_post_message_raw(portId, serialized.data);
    } else {
      op_message_port_post_message_raw(portId, serializeMessageData(msg));
    }
  };

  const helpers = createTargetPort(startHost, closeHost, postHost);
  const wrapper = helpers.port;
  return wrapper;
}

/**
 * @param { MessagePort | BroadcastChannel } port
 * @returns {object | undefined}
 */
function receiveMessageOnPort(port: MessagePort): object | undefined {
  if (ObjectPrototypeIsPrototypeOf(BroadcastChannel.prototype, port)) {
    return (port as unknown as BroadcastChannel)[kReceiveSyncBroadcast]();
  }
  if (!(ObjectPrototypeIsPrototypeOf(MessagePortPrototype, port))) {
    const err = new TypeError(
      'The "port" argument must be a MessagePort instance',
    );
    err["code"] = "ERR_INVALID_ARG_TYPE";
    throw err;
  }
  port[MessagePortReceiveMessageOnPortSymbol] = true;
  // deno-lint-ignore no-explicit-any
  const pausedQueue = (port as any)[kPausedMessageEvents];
  if (pausedQueue && pausedQueue.length > 0) {
    const ev = ArrayPrototypeShift(pausedQueue);
    const msg = ev.data;
    patchMessagePortIfFound(msg);
    return { message: msg };
  }
  const portId = getMessagePortId(port);
  if (portId === null) return undefined;
  const data = op_message_port_recv_message_sync(portId);
  if (data === null) return undefined;
  const message = deserializeJsMessageData(data)[0];
  patchMessagePortIfFound(message);
  return { message };
}

// Implemented as a function (not a class) so calling without `new` throws
// our Node-style `ERR_CONSTRUCT_CALL_REQUIRED` instead of V8's default
// "Class constructor X cannot be invoked without 'new'" -- the node_compat
// suite asserts the specific code/constructor for both forms.
// deno-lint-ignore no-explicit-any
function NodeMessageChannel(this: any) {
  if (new.target === undefined) {
    throw new ERR_CONSTRUCT_CALL_REQUIRED("MessageChannel");
  }
  {
    const channel = new MessageChannel();
    const port1 = webMessagePortToNodeMessagePort(channel.port1);
    const port2 = webMessagePortToNodeMessagePort(channel.port2);
    // The web MessageChannel.prototype defines port1/port2 as getter-only
    // accessors, so a plain `this.port1 = ...` triggers a setter trap. Use
    // defineProperty to shadow the prototype accessors with own data
    // properties that hold our Node-style ports.
    ObjectDefineProperty(this, "port1", {
      __proto__: null,
      value: port1,
      writable: true,
      enumerable: true,
      configurable: true,
    });
    ObjectDefineProperty(this, "port2", {
      __proto__: null,
      value: port2,
      writable: true,
      enumerable: true,
      configurable: true,
    });

    // When one port is closed, force the paired port to start its recv
    // loop so it drains any in-flight messages and observes the channel
    // tear-down via its `end-of-stream` -> closeCb path. This also makes
    // sure the paired port's close event fires even if no message
    // listener was attached.
    const origClose1 = FunctionPrototypeBind(port1.close, port1);
    const origClose2 = FunctionPrototypeBind(port2.close, port2);
    // Track entangled peer so posting the target port to itself emits Node's
    // warning and closes the lost channel instead of hanging the event loop.
    // deno-lint-ignore no-explicit-any
    (port1 as any)[kPeerPort] = port2;
    // deno-lint-ignore no-explicit-any
    (port2 as any)[kPeerPort] = port1;

    port1.close = (cb) => {
      origClose1(cb);
      try {
        port2.start();
      } catch {
        // start may throw if the port is already detached -- safe to
        // ignore.
      }
    };
    port2.close = (cb) => {
      origClose2(cb);
      try {
        port1.start();
      } catch {
        // see above
      }
    };

    if (enabledHooksExist()) {
      const triggerAsyncId = executionAsyncId();
      const id1 = newAsyncId();
      const id2 = newAsyncId();
      // deno-lint-ignore no-explicit-any
      (port1 as any)[kPortAsyncId] = id1;
      // deno-lint-ignore no-explicit-any
      (port2 as any)[kPortAsyncId] = id2;
      emitInit(id1, "MESSAGEPORT", triggerAsyncId, port1);
      emitInit(id2, "MESSAGEPORT", triggerAsyncId, port2);
    }
  }
}

const nodePortListenersSymbol = Symbol("nodePortListeners");
const kPeerPort = Symbol("kPeerPort");
const kPortAsyncId = Symbol("kPortAsyncId");
const kPausedMessageEvents = Symbol("kPausedMessageEvents");
// Reuse the web MessageChannel's prototype so `instanceof MessageChannel`
// still works regardless of whether the user got the global MessageChannel
// (NodeMessageChannel) or the web one. Port1/port2 own properties on each
// instance shadow the prototype's getters.
// deno-lint-ignore no-explicit-any
(NodeMessageChannel as any).prototype = MessageChannel.prototype;
function webMessagePortToNodeMessagePort(port: MessagePort) {
  // Patch idempotently: a port can be reached more than once through
  // patchMessagePortIfFound (e.g. when included in a nested message
  // payload). Re-patching would discard tracked listeners.
  // deno-lint-ignore no-explicit-any
  if ((port as any)[nodePortListenersSymbol]) return port;
  // Track listeners per port and per event name so the same handler
  // reference passed to `on` twice registers only once (Node parity),
  // and `off` can locate the wrapper that was actually attached.
  //
  // Maps are created on demand: Node's MessagePort, like EventEmitter,
  // accepts arbitrary event names so `port.on('foo', fn) + port.emit('foo')`
  // works. The Web-style events (`message`, `messageerror`, `close`) are
  // routed through addEventListener; everything else falls through to a
  // plain EventEmitter-like dispatch that runs the registered functions
  // with whatever args `emit` was given.
  // deno-lint-ignore no-explicit-any
  type ListenerMap = SafeMap<(...args: any[]) => void, (ev: any) => any>;
  const portListeners: Record<string | symbol, ListenerMap> = ObjectCreate(
    null,
  );
  const getListenerMap = (name: string | symbol): ListenerMap => {
    let map = portListeners[name as string];
    if (map === undefined) {
      map = new SafeMap();
      portListeners[name as string] = map;
    }
    return map;
  };
  // Listener bags for arbitrary event names (anything other than the three
  // Web event names) -- they don't go through EventTarget's dispatch path.
  const customEventListeners = new SafeMap<
    string | symbol,
    // deno-lint-ignore no-explicit-any
    Array<(...a: any[]) => void>
  >();
  const isWebEvent = (name: string | symbol): boolean =>
    name === "message" || name === "messageerror" || name === "close";
  ObjectDefineProperty(port, nodePortListenersSymbol, {
    __proto__: null,
    value: portListeners,
    writable: false,
    enumerable: false,
    configurable: false,
  });
  let portRefed = false;
  let explicitlyUnrefed = false;
  const webMessageListeners = new SafeSet();
  const pausedEvents: MessageEvent[] = [];
  let pausedBufferActive = false;
  // deno-lint-ignore no-explicit-any
  (port as any)[kPausedMessageEvents] = pausedEvents;

  ObjectDefineProperty(port, SymbolFor("Deno.privateCustomInspect"), {
    __proto__: null,
    value(
      inspectFn: (v: unknown, o: unknown) => string,
      inspectOptions: unknown,
    ) {
      return `MessagePort ${
        inspectFn(
          {
            active: getMessagePortId(port) !== null,
            refed: portRefed,
          },
          inspectOptions,
        )
      }`;
    },
    writable: true,
    enumerable: false,
    configurable: true,
  });

  const origAddEventListener = FunctionPrototypeBind(
    port.addEventListener,
    port,
  );
  const origRemoveEventListener = FunctionPrototypeBind(
    port.removeEventListener,
    port,
  );
  const getMessageListenerTotal = (): number => {
    const nodeCount = portListeners["message"]?.size ?? 0;
    return nodeCount + webMessageListeners.size;
  };
  const pauseCaptureListener = (ev: MessageEvent) => {
    if (getMessageListenerTotal() === 0 && port.onmessage === null) {
      ArrayPrototypePush(pausedEvents, ev);
    }
  };
  const resumeFromPaused = () => {
    if (pausedBufferActive) {
      pausedBufferActive = false;
      origRemoveEventListener("message", pauseCaptureListener);
      if (!explicitlyUnrefed) {
        port[refMessagePort](true);
        portRefed = true;
      }
      if (pausedEvents.length > 0) {
        queueMicrotask(() => {
          while (pausedEvents.length > 0 && getMessageListenerTotal() > 0) {
            const ev = ArrayPrototypeShift(pausedEvents);
            port.dispatchEvent(
              new MessageEvent("message", {
                data: ev.data,
                ports: ev.ports,
              }),
            );
          }
        });
      }
    }
  };
  const maybePauseWhenEmpty = () => {
    if (
      getMessageListenerTotal() === 0 &&
      port.onmessage === null &&
      !pausedBufferActive &&
      getMessagePortId(port) !== null
    ) {
      pausedBufferActive = true;
      origAddEventListener("message", pauseCaptureListener);
      port[refMessagePort](false);
      portRefed = false;
    }
  };
  port.addEventListener = function (
    this: MessagePort,
    name: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | AddEventListenerOptions,
  ) {
    origAddEventListener(name, listener, options);
    if (name === "message" && typeof listener === "function") {
      webMessageListeners.add(listener);
      resumeFromPaused();
      PromisePrototypeThen(PromiseResolve(undefined), () => {
        if (
          getMessageListenerTotal() > 0 &&
          !explicitlyUnrefed &&
          getMessagePortId(port) !== null
        ) {
          portRefed = true;
        }
        port.start();
      });
    }
  };
  port.removeEventListener = function (
    this: MessagePort,
    name: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | EventListenerOptions,
  ) {
    origRemoveEventListener(name, listener, options);
    if (name === "message" && webMessageListeners.has(listener)) {
      webMessageListeners.delete(listener);
      maybePauseWhenEmpty();
    }
  };

  port.on = port.addListener = function (this: MessagePort, name, listener) {
    if (!isWebEvent(name)) {
      // EventEmitter-like dispatch path for arbitrary event names.
      // `port.on('foo', fn) + port.emit('foo', 'bar')` works like Node's
      // MessagePort, which mixes in EventEmitter semantics on top of the
      // Web EventTarget interface.
      let arr = customEventListeners.get(name);
      if (arr === undefined) {
        arr = [];
        customEventListeners.set(name, arr);
      }
      ArrayPrototypePush(arr, listener);
      return this;
    }
    const map = getListenerMap(name);
    if (map.has(listener)) {
      // Same listener already registered for this event on this port --
      // matches Node.js MessagePort, where repeated `.on('message', fn)`
      // calls with the same reference do not produce duplicate
      // deliveries.
      return this;
    }
    // deno-lint-ignore no-explicit-any
    const _listener = (ev: any) => {
      patchMessagePortIfFound(ev.data);
      listener(ev.data);
    };
    map.set(listener, _listener);
    origAddEventListener(name, _listener);
    if (name === "message") {
      resumeFromPaused();
      // Mirror the auto-start behavior of `port.onmessage = fn` so Node
      // code that does `port.on('message', ...)` without an explicit
      // `port.start()` still receives messages. Deferred via a
      // microtask so `receiveMessageOnPort` (sync) gets a chance to
      // drain the queue first -- this is the same pattern the web
      // MessagePort applies in its `message` event handler init, which
      // `npm:piscina` relies on. Messages buffered before the listener
      // was attached are still picked up by the next iteration of the
      // recv loop (or by `MessagePort.close()`'s drain when the paired
      // port closes in the same turn).
      PromisePrototypeThen(PromiseResolve(undefined), () => {
        if (
          getMessageListenerTotal() > 0 &&
          !explicitlyUnrefed &&
          getMessagePortId(port) !== null
        ) {
          portRefed = true;
        }
        port.start();
      });
    }
    return this;
  };
  port.off = port.removeListener = function (
    this: MessagePort,
    name,
    listener,
  ) {
    if (!isWebEvent(name)) {
      const arr = customEventListeners.get(name);
      if (arr !== undefined) {
        const idx = ArrayPrototypeIndexOf(arr, listener);
        if (idx !== -1) ArrayPrototypeSplice(arr, idx, 1);
      }
      return this;
    }
    const map = getListenerMap(name);
    const wrapper = map.get(listener);
    if (wrapper !== undefined) {
      origRemoveEventListener(name, wrapper);
      map.delete(listener);
      if (name === "message") {
        maybePauseWhenEmpty();
      }
    }
    return this;
  };
  // Node's MessagePort mixes in `emit` from EventEmitter so calling
  // `port.emit('foo', arg)` invokes listeners registered via `port.on`
  // *and* dispatches the equivalent Event for addEventListener listeners.
  // deno-lint-ignore no-explicit-any
  port.emit = function (this: MessagePort, name, ...args: any[]) {
    // Dispatch an Event so addEventListener listeners fire too. Use a
    // minimal Event with `detail` copied from the first arg to match the
    // common Node pattern of `emit('foo', payload)`.
    const ev = new Event(String(name));
    if (args.length > 0) {
      // deno-lint-ignore no-explicit-any
      (ev as any).detail = args[0];
    }
    port.dispatchEvent(ev);
    // Fire EventEmitter-style listeners.
    const arr = customEventListeners.get(name);
    if (arr !== undefined) {
      // Iterate over a copy so handlers that remove themselves don't
      // skip the next listener.
      const copy = ArrayPrototypeSlice(arr);
      for (let i = 0; i < copy.length; i++) {
        try {
          FunctionPrototypeApply(copy[i], undefined, args);
        } catch {
          // EventEmitter semantics swallow handler exceptions when
          // there's no 'error' listener; we just continue to the next
          // handler.
        }
      }
    }
    return arr !== undefined && arr.length > 0;
  };
  port[nodeWorkerThreadCloseCb] = () => {
    // Dispatch asynchronously so listeners attached via `port.on('close', cb)`
    // (or via `port.close(cb)` which goes through addEventListener) see the
    // event after the current synchronous turn. This matches Node's
    // MessagePort, where close events fire on the next tick.
    queueMicrotask(() => {
      port[refMessagePort](false);
      portRefed = false;
      if (pausedBufferActive) {
        pausedBufferActive = false;
        origRemoveEventListener("message", pauseCaptureListener);
      }
      pausedEvents.length = 0;
      // Mark the port as detached so `util.inspect(port)` shows
      // `active: false` after the close event has fired. The underlying
      // resource may already be closed (recv loop saw end-of-stream);
      // swallow any "bad resource id" error from a redundant core.close.
      const portId = getMessagePortId(port);
      if (portId !== null) {
        try {
          core.close(portId);
        } catch {
          // already closed
        }
        setMessagePortId(port, null);
      }
      // deno-lint-ignore no-explicit-any
      const asyncId = (port as any)[kPortAsyncId];
      if (typeof asyncId === "number" && asyncId > 0) {
        // deno-lint-ignore no-explicit-any
        (port as any)[kPortAsyncId] = -1;
        emitDestroy(asyncId);
      }
      port.dispatchEvent(new Event("close"));
    });
  };
  port.unref = () => {
    explicitlyUnrefed = true;
    portRefed = false;
    port[refMessagePort](false);
  };
  port.ref = () => {
    explicitlyUnrefed = false;
    portRefed = true;
    port[refMessagePort](true);
  };
  const webPostMessage = port.postMessage;
  port.postMessage = function postMessage(message, transferOrOptions) {
    // Node-style validation + untransferable check on the second argument.
    // The Web spec normalizes via WebIDL dictionary conversion (different
    // error wording), so do the validation up-front and pass a normalized
    // value through. For iterables we materialize into an array so the
    // untransferable check below doesn't consume the iterator before the
    // serializer sees it.
    const normalized = transferOrOptions;
    if (arguments.length >= 2 && transferOrOptions !== undefined) {
      if (transferOrOptions === null) {
        // null is allowed; treated as no transferables.
      } else if (
        typeof transferOrOptions !== "object" &&
        typeof transferOrOptions !== "function"
      ) {
        const e = new TypeError(
          "Optional transferList argument must be an iterable",
        );
        // deno-lint-ignore no-explicit-any
        (e as any).code = "ERR_INVALID_ARG_TYPE";
        throw e;
      } else if (transferOrOptions[SymbolIterator] !== undefined) {
        // Only check untransferable markers when we can do so without
        // consuming the iterator -- a user-provided iterator can only
        // be drained once and we have to leave that drain to the
        // underlying web `postMessage`. Arrays are random-access so
        // we can inspect them without consuming.
        if (ArrayIsArray(transferOrOptions)) {
          for (let i = 0; i < transferOrOptions.length; i++) {
            const item = transferOrOptions[i];
            if (
              item !== null && typeof item === "object" &&
              item[untransferableSymbol] === true
            ) {
              throw new DOMException(
                "Value not transferable",
                "DataCloneError",
              );
            }
            if (
              item !== null && typeof item === "object" &&
              ObjectPrototypeIsPrototypeOf(MessagePortPrototype, item) &&
              getMessagePortId(item) === null
            ) {
              throw new DOMException(
                "MessagePort in transfer list is already detached",
                "DataCloneError",
              );
            }
          }
        }
        // For non-array iterables, pass through unchanged so the
        // serializer below sees the original iterator.
      } else {
        // Treat as a StructuredSerializeOptions dict. Only `transfer` is
        // recognized; if present, validate that it's iterable.
        const t = transferOrOptions.transfer;
        if (t !== undefined) {
          if (
            t === null ||
            (typeof t !== "object" && typeof t !== "function") ||
            t[SymbolIterator] === undefined ||
            (typeof t[SymbolIterator] === "function" &&
              typeof t[SymbolIterator]().next !== "function")
          ) {
            const e = new TypeError(
              "Optional options.transfer argument must be an iterable",
            );
            // deno-lint-ignore no-explicit-any
            (e as any).code = "ERR_INVALID_ARG_TYPE";
            throw e;
          }
          // Inspect arrays for untransferable markers. For non-array
          // iterables we have to leave the drain to the serializer
          // below -- consuming the iterator here would either lose
          // values or, for an infinite generator (the
          // terminate-transfer-list test), short-circuit Node's
          // expected hang.
          if (ArrayIsArray(t)) {
            for (let i = 0; i < t.length; i++) {
              const item = t[i];
              if (
                item !== null && typeof item === "object" &&
                item[untransferableSymbol] === true
              ) {
                throw new DOMException(
                  "Value not transferable",
                  "DataCloneError",
                );
              }
              if (
                item !== null && typeof item === "object" &&
                ObjectPrototypeIsPrototypeOf(MessagePortPrototype, item) &&
                getMessagePortId(item) === null
              ) {
                throw new DOMException(
                  "MessagePort in transfer list is already detached",
                  "DataCloneError",
                );
              }
            }
          }
        }
      }
    }

    // Check if the target (peer) port is being posted to itself: Node detaches
    // any transferables, closes the now-unreachable channel, and emits a
    // warning instead of leaving the port open forever.
    // deno-lint-ignore no-explicit-any
    const peerPort = (port as any)[kPeerPort];
    if (peerPort !== undefined && normalized != null) {
      const list = ArrayIsArray(normalized)
        ? normalized
        : (typeof normalized === "object" && ArrayIsArray(normalized.transfer)
          ? normalized.transfer
          : null);
      if (list !== null && ArrayPrototypeIndexOf(list, peerPort) !== -1) {
        // Perform serialization first so already-detached/closed ports or
        // uncloneable values throw DataCloneError without detaching earlier
        // transferables or emitting a spurious self-transfer warning.
        serializeJsMessageData(message, list);
        lazyProcess().default.emitWarning(
          "The target port was posted to itself, and the communication channel was lost",
        );
        port.close();
        return;
      }
    }

    try {
      return FunctionPrototypeCall(
        webPostMessage,
        port,
        message,
        normalized,
      );
    } catch (e) {
      if (
        e !== null &&
        typeof e === "object" &&
        e.name === "DataCloneError"
      ) {
        if (e.message === "Can not transfer disentangled message port") {
          throw new DOMException(
            "MessagePort in transfer list is already detached",
            "DataCloneError",
          );
        }
        if (e.message === "[object Object] could not be cloned.") {
          throw new DOMException(
            "Cannot clone object of unsupported type.",
            "DataCloneError",
          );
        }
      }
      throw e;
    }
  };
  port.once = (name: string | symbol, listener) => {
    const fn = (event) => {
      port.off(name, fn);
      return listener(event);
    };
    port.on(name, fn);
  };
  return port;
}

// Completes a `process.stdout.write` / `process.stderr.write` whose chunk
// went to the parent only (`stdout: true` / `stderr: true`).
function pipedWriteDone(encoding, callback) {
  const cb = typeof encoding === "function" ? encoding : callback;
  if (typeof cb === "function") {
    lazyProcess().default.nextTick(cb);
  }
  return true;
}

// Replaces the global console's methods with ones whose output goes through
// the worker's (patched) `process.stdout.write` / `process.stderr.write`.
// The console object itself is kept, so `require("console")` and references
// taken earlier stay the same object.
function routeConsoleToPipedStdio(pipeStdout, pipeStderr) {
  const { Console: WebConsole } = core.loadExtScript(
    "ext:deno_web/01_console.js",
  );
  const routed = new WebConsole((msg, level) => {
    const isErr = level > 1;
    if (isErr ? pipeStderr : pipeStdout) {
      const stream = isErr
        ? lazyProcess().default.stderr
        : lazyProcess().default.stdout;
      stream.write(msg);
    } else {
      core.print(msg, isErr);
    }
  });
  const target = globalThis.console;
  const keys = ObjectKeys(routed);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (typeof routed[key] === "function") {
      target[key] = routed[key];
    }
  }
}

// TODO(@marvinhagemeister): Recursively iterating over all message
// properties seems slow.
// Maybe there is a way we can patch the prototype of MessagePort _only_
// inside worker_threads? For now correctness is more important than perf.
// deno-lint-ignore no-explicit-any
function patchMessagePortIfFound(data: any, seen = new SafeSet<any>()) {
  if (data === null || typeof data !== "object" || seen.has(data)) {
    return;
  }
  seen.add(data);

  if (ObjectPrototypeIsPrototypeOf(MessagePortPrototype, data)) {
    webMessagePortToNodeMessagePort(data);
  } else {
    for (const obj in data as Record<string, unknown>) {
      if (ObjectHasOwn(data, obj)) {
        patchMessagePortIfFound(data[obj], seen);
      }
    }
  }
}

const kReceiveSyncBroadcast = Symbol("kReceiveSyncBroadcast");
const kBroadcastClosed = Symbol("kBroadcastClosed");
const kBroadcastSyncQueue = Symbol("kBroadcastSyncQueue");
const kBroadcastSkipAsync = Symbol("kBroadcastSkipAsync");
const localBroadcastChannels = new SafeSet<BroadcastChannel>();

class BroadcastChannel extends WebBroadcastChannel {
  [kBroadcastClosed] = false;
  [kBroadcastSyncQueue]: unknown[] = [];
  [kBroadcastSkipAsync] = 0;

  constructor(name?: unknown) {
    if (arguments.length === 0) {
      throw new ERR_MISSING_ARGS("name");
    }
    const strName = `${name}`;
    super(strName);
    localBroadcastChannels.add(this);
  }

  override get name(): string {
    if (!ObjectPrototypeIsPrototypeOf(BroadcastChannel.prototype, this)) {
      throw new ERR_INVALID_THIS("BroadcastChannel");
    }
    return super.name;
  }

  override postMessage(message?: unknown) {
    if (!ObjectPrototypeIsPrototypeOf(BroadcastChannel.prototype, this)) {
      throw new ERR_INVALID_THIS("BroadcastChannel");
    }
    if (arguments.length === 0) {
      throw new ERR_MISSING_ARGS("message");
    }
    if (this[kBroadcastClosed]) {
      throw new DOMException("BroadcastChannel is closed", "InvalidStateError");
    }
    if (typeof message === "symbol") {
      throw new DOMException(
        "Symbol() could not be cloned.",
        "DataCloneError",
      );
    }
    if (
      message !== null &&
      typeof message === "object" &&
      (ObjectPrototypeIsPrototypeOf(MessageChannel.prototype, message) ||
        ObjectPrototypeIsPrototypeOf(MessagePortPrototype, message))
    ) {
      throw new DOMException(
        "Object that needs transfer was found in message but not listed in transferList",
        "DataCloneError",
      );
    }

    const channelName = super.name;
    // Queue a copy for synchronous `receiveMessageOnPort(bc)` on other open
    // local BroadcastChannel instances sharing this name.
    for (const ch of new SafeSetIterator(localBroadcastChannels)) {
      if (
        ch !== this &&
        !ch[kBroadcastClosed] &&
        ch.name === channelName
      ) {
        try {
          const cloned = deserializeMessageData(serializeMessageData(message));
          ArrayPrototypePush(ch[kBroadcastSyncQueue], cloned);
        } catch {
          // Let super.postMessage surface the clone error.
        }
      }
    }

    super.postMessage(message);
  }

  override dispatchEvent(event: Event): boolean {
    if (event.type === "message") {
      if (this[kBroadcastSkipAsync] > 0) {
        this[kBroadcastSkipAsync]--;
        return true;
      }
      if (this[kBroadcastSyncQueue].length > 0) {
        ArrayPrototypeShift(this[kBroadcastSyncQueue]);
      }
    }
    return super.dispatchEvent(event);
  }

  [kReceiveSyncBroadcast]() {
    if (this[kBroadcastSyncQueue].length === 0) {
      return undefined;
    }
    const message = ArrayPrototypeShift(this[kBroadcastSyncQueue]);
    this[kBroadcastSkipAsync]++;
    return { message };
  }

  override close() {
    if (!ObjectPrototypeIsPrototypeOf(BroadcastChannel.prototype, this)) {
      throw new ERR_INVALID_THIS("BroadcastChannel");
    }
    this[kBroadcastClosed] = true;
    localBroadcastChannels.delete(this);
    this[kBroadcastSyncQueue] = [];
    super.close();
  }

  ref() {
    if (!ObjectPrototypeIsPrototypeOf(BroadcastChannel.prototype, this)) {
      throw new ERR_INVALID_THIS("BroadcastChannel");
    }
    this[refBroadcastChannel](true);
    return this;
  }

  unref() {
    if (!ObjectPrototypeIsPrototypeOf(BroadcastChannel.prototype, this)) {
      throw new ERR_INVALID_THIS("BroadcastChannel");
    }
    this[refBroadcastChannel](false);
    return this;
  }

  [customInspectSymbol](depth: number, options: Record<string, unknown>) {
    if (depth < 0) {
      return this;
    }
    const opts = {
      ...options,
      depth: options.depth == null ? null : (options.depth as number) - 1,
    };
    return `BroadcastChannel ${
      inspect({
        name: this.name,
        active: !this[kBroadcastClosed],
      }, opts)
    }`;
  }
}

// Shadow WebBroadcastChannel's `Deno.privateCustomInspect` so Node's
// `util.inspect` falls through to `BroadcastChannel.prototype[customInspectSymbol]`.
ObjectDefineProperty(
  BroadcastChannel.prototype,
  SymbolFor("Deno.privateCustomInspect"),
  {
    __proto__: null,
    value: undefined,
    writable: true,
    enumerable: false,
    configurable: true,
  },
);

const { locks } = core.createLazyLoader("ext:deno_web/locks.js")();

// Node's `worker_threads.MessagePort` is a function (not a class) that throws
// `ERR_CONSTRUCT_CALL_INVALID` whether called as `MessagePort()` or
// `new MessagePort()`. Mirror that here while keeping
// `port instanceof MessagePort` and `port.constructor === MessagePort` true
// by routing through the web MessagePort's prototype. Named "MessagePort"
// so that `port.constructor.name === "MessagePort"` and the default
// inspect output reads as MessagePort, not the wrapper.
// deno-lint-ignore no-explicit-any
const NodeMessagePort: any = {
  MessagePort: function MessagePort() {
    const err = new TypeError(
      "Constructor for class MessagePort cannot be invoked",
    );
    // deno-lint-ignore no-explicit-any
    (err as any).code = "ERR_CONSTRUCT_CALL_INVALID";
    throw err;
  },
}.MessagePort;
NodeMessagePort.prototype = MessagePort.prototype;
ObjectDefineProperty(MessagePort.prototype, "constructor", {
  __proto__: null,
  value: NodeMessagePort,
  writable: true,
  enumerable: false,
  configurable: true,
});

ObjectAssign(exportsObj, {
  BroadcastChannel,
  MessagePort: NodeMessagePort,
  MessageChannel: NodeMessageChannel,
  Worker: NodeWorker,
  // Initial placeholders for fields that `__initWorkerThreads` overwrites
  // at bootstrap. Listed here so they appear as own enumerable string-keyed
  // properties of the exports object - the synthetic ESM dispatch derives
  // its export names from `Object.keys` of this object.
  parentPort: null,
  threadId: 0,
  workerData: null,
  isMainThread: true,
  // Deno has no internal Node worker threads (e.g. module loader threads),
  // so this is always false in the main thread and user-created workers.
  isInternalThread: false,
  // Main-thread default ({}). `__initWorkerThreads` overwrites it (with the
  // worker's resolved limits in a worker). Under node-defer, if that init never
  // runs for a worker_threads-only main program, this default still satisfies
  // Node's contract (an empty resourceLimits on the main thread).
  resourceLimits: {},
  threadName: "",
  locks,
  markAsUncloneable,
  markAsUntransferable,
  isMarkedAsUntransferable,
  moveMessagePortToContext,
  postMessageToThread,
  receiveMessageOnPort,
  getEnvironmentData,
  setEnvironmentData,
  SHARE_ENV,
});

// node-defer: under deferred bootstrap, `__initWorkerThreads` may never run on
// the main thread (it ran from 01_require.js's `initialize`, which now only
// fires on a require/node:module path). The global MessageChannel/MessagePort
// alias to the Node classes is observable as soon as node:worker_threads
// itself is imported (e.g. `import * as wt from "node:worker_threads"` and
// then `wt.MessagePort === MessagePort`), so install it here unconditionally
// when this module loads. The other half of __initWorkerThreads (parentPort,
// setupCrossThreadMessaging) still runs from initialize() / the worker eager
// bootstrap path because it depends on node:process being bootstrapped.
try {
  ObjectDefineProperty(globalThis, "MessageChannel", {
    __proto__: null,
    value: NodeMessageChannel,
    writable: true,
    enumerable: false,
    configurable: true,
  });
  ObjectDefineProperty(globalThis, "MessagePort", {
    __proto__: null,
    value: NodeMessagePort,
    writable: true,
    enumerable: false,
    configurable: true,
  });
} catch {
  // globalThis may be a sandbox without writable property descriptors; ignore.
}

return exportsObj;
})();
