// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

import { core, internals, primordials } from "ext:core/mod.js";
// Installs `internals.__inspectorNetwork` so ext/fetch (and other
// extensions) can emit Network.* CDP events without requiring user code
// to import `node:inspector`. Side-effect import; no exports.
core.loadExtScript("ext:deno_node/inspector_network_bridge.js");
const { initializeDebugEnv } = core.loadExtScript(
  "ext:deno_node/internal/util/debuglog.ts",
);
const { format } = core.loadExtScript(
  "ext:deno_node/internal/util/inspect.mjs",
);
import {
  op_bootstrap_exec_argv,
  op_bootstrap_node_version,
  op_current_thread_cpu_usage,
  op_env,
  op_fs_umask,
  op_get_env_no_permission_check,
  op_getegid,
  op_geteuid,
  op_getgroups,
  op_inspector_close,
  op_inspector_enabled,
  op_inspector_open,
  op_inspector_port,
  op_node_load_env_file,
  op_node_process_constrained_memory,
  op_node_process_execve,
  op_node_process_initgroups,
  op_node_process_kill,
  op_node_process_resource_usage,
  op_node_process_set_title,
  op_node_process_setegid,
  op_node_process_seteuid,
  op_node_process_setgid,
  op_node_process_setgroups,
  op_node_process_setuid,
  op_process_abort,
  op_query_permission,
  op_revoke_permission,
  op_stream_base_register_state,
} from "ext:core/ops";

const { EventEmitter } = core.loadExtScript("ext:deno_node/_events.mjs");
// Lazy: a static `import ... from "node:module"` makes node:process eagerly
// pull node:module's entire eager closure (~95 loadExtScript) at process
// bootstrap. When node:process is itself cold-bootstrapping (node-defer path),
// those closure modules eval while node:process is mid-eval and capture its
// not-yet-ready exports -> circular-require TDZs. `Module`/`getBuiltinModule`
// are only used at call time, so load node:module lazily on first use.
const lazyNodeModule = core.createLazyLoader("node:module");
const { initializeReport, report, reportUncaughtException } = core
  .loadExtScript(
    "ext:deno_node/internal/process/report.ts",
  );
const { onWarning } = core.loadExtScript(
  "ext:deno_node/internal/process/warning.ts",
);
const {
  parseFileMode,
  validateArray,
  validateBoolean,
  validateFunction,
  validateNumber,
  validateObject,
  validateString,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const {
  accessDeniedOrError,
  denoErrorToNodeError,
  ERR_FEATURE_UNAVAILABLE_ON_PLATFORM,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_INVALID_ARG_VALUE_RANGE,
  ERR_OUT_OF_RANGE,
  ERR_UNCAUGHT_EXCEPTION_CAPTURE_ALREADY_SET,
  ERR_UNKNOWN_SIGNAL,
  ERR_WORKER_UNSUPPORTED_OPERATION,
  errnoException,
  NodeError,
  NodeTypeError,
  uvException,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { getOptionValue } = core.loadExtScript(
  "ext:deno_node/internal/options.ts",
);
const { resetOptionsCache, setOptionValue } = core.loadExtScript(
  "ext:deno_node/internal_binding/node_options.ts",
);
const { default: assert } = core.loadExtScript("ext:deno_node/assert.ts");
import { join, resolve as pathResolve } from "node:path";
const { pathFromURL } = core.loadExtScript("ext:deno_web/00_infra.js");
const {
  arch: arch_,
  chdir,
  cwd,
  env,
  nextTick: _nextTick,
  version: defaultVersion,
  versions,
} = core.loadExtScript("ext:deno_node/_process/process.ts");
// denext: replaced in `__bootstrapNodeProcess` when the project chose a Node
// major (`"node"` in deno.json); the `version` export is a live binding.
let version = defaultVersion;
// The chosen line's LTS codename, for `process.release.lts`.
let releaseLts: string | undefined = "Lithium";
const { _exiting } = core.loadExtScript("ext:deno_node/_process/exiting.ts");
export { _nextTick as nextTick, chdir, cwd, env, version, versions };
// Lazily load the stream/tty machinery. Static imports here would pin
// `node:stream`, `node:net` and `node:tty` (TTYWriteStream extends net.Socket)
// into the snapshot heap for EVERY program. Instead, `process.stdout` /
// `stderr` / `stdin` are built on first access (see the getters installed in
// `__bootstrapNodeProcess`), so a program that never touches stdio never pulls
// the stream/net/tty closure into the heap - the single biggest chunk of node
// snapshot-deserialization time.
const lazyStreamsMod = core.createLazyLoader(
  "ext:deno_node/_process/streams.mjs",
);
const lazyTtyMod = core.createLazyLoader("ext:deno_node/internal/tty.js");
const { enableNextTick } = core.loadExtScript("ext:deno_node/_next_tick.ts");
const { isAndroid, isWindows } = core.loadExtScript(
  "ext:deno_node/_util/os.ts",
);
const io = core.loadExtScript("ext:deno_io/12_io.js");
const denoOs = core.loadExtScript("ext:deno_os/30_os.js");

export let argv0 = "";

export let arch = "";

export let platform = isWindows ? "win32" : ""; // initialized during bootstrap

export let pid = 0;
export let ppid = 0;

let stdin, stdout, stderr;

export { stderr, stdin, stdout };

import { getBinding } from "ext:deno_node/internal_binding/mod.ts";
const constants = core.loadExtScript(
  "ext:deno_node/internal_binding/constants.ts",
);
const uv = core.loadExtScript("ext:deno_node/internal_binding/uv.ts");
import type { BindingName } from "ext:deno_node/internal_binding/mod.ts";
const { buildAllowedFlags } = core.loadExtScript(
  "ext:deno_node/internal/process/per_thread.mjs",
);
const {
  getActiveHandles,
  getActiveRequests,
  getActiveResourceNames,
} = core.loadExtScript("ext:deno_node/internal/process/active_resources.ts");
const {
  getActiveResourcesInfo: getTimerActiveResourcesInfo,
} = core.loadExtScript("ext:deno_node/internal/timers.mjs");
import type fsUtils from "ext:deno_node/internal/fs/utils.mjs";
import type * as utilModule from "ext:deno_node/util.ts";

let fsUtilsModule: typeof fsUtils;
const lazyLoadFsUtils = core.createLazyLoader<typeof fsUtils>(
  "ext:deno_node/internal/fs/utils.mjs",
);
// Lazy-loaded to avoid a static circular import:
//   process.ts -> util.ts -> internal/util/parse_args/parse_args.js
//     -> "node:process" -> process.ts
const lazyLoadUtil = core.createLazyLoader<typeof utilModule>(
  "node:util",
);
const lazyDiagnosticsChannel = core.createLazyLoader(
  "node:diagnostics_channel",
);
const lazyUrl = core.createLazyLoader("node:url");

const {
  ArrayIsArray,
  ArrayPrototypeConcat,
  ArrayPrototypeFilter,
  ArrayPrototypeFind,
  ArrayPrototypeIndexOf,
  ArrayPrototypeJoin,
  ArrayPrototypePush,
  ArrayPrototypeSlice,
  ArrayPrototypeSplice,
  BigInt,
  Error,
  ErrorCaptureStackTrace,
  ErrorPrototype,
  Float64Array,
  FunctionPrototypeBind,
  FunctionPrototypeCall,
  MathFloor,
  Number,
  NumberIsFinite,
  NumberIsInteger,
  NumberMAX_SAFE_INTEGER,
  NumberParseInt,
  NumberPrototypeToFixed,
  ObjectCreate,
  ObjectDefineProperty,
  ObjectEntries,
  ObjectFreeze,
  ObjectGetOwnPropertyDescriptor,
  ObjectKeys,
  ObjectPrototypeIsPrototypeOf,
  Proxy,
  TypeErrorPrototype,
  RangeError,
  ReflectApply,
  ReflectGet,
  ReflectGetOwnPropertyDescriptor,
  ReflectGetPrototypeOf,
  ReflectHas,
  ReflectOwnKeys,
  RegExpPrototypeTest,
  SafeArrayIterator,
  SafeFinalizationRegistry,
  SafeMap,
  SafeRegExp,
  SafeWeakMap,
  SafeWeakRef,
  SafeWeakSet,
  String,
  StringPrototypeEndsWith,
  StringPrototypeIncludes,
  StringPrototypeIndexOf,
  StringPrototypeReplace,
  StringPrototypeReplaceAll,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  SymbolFor,
  SymbolToStringTag,
  TypedArrayPrototypeGetSymbolToStringTag,
} = primordials;

export const argv: string[] = ["", ""];

// In Node, `process.exitCode` is initially `undefined` until set.
// And retains any value as long as it's nullish or number-ish.
let ProcessExitCode: undefined | null | string | number;

// denext (DENEXT.md item 189): filled at bootstrap with the Deno flags of
// a `deno run` / `deno serve` that shape a child process (permissions,
// `--unstable*`, `--config`, ...), as Node's holds the node flags before the
// script. Empty in a compiled program and under every other subcommand.
export const execArgv: string[] = [];

// denext: `NODE_V8_COVERAGE`'s coverage is written once the 'exit'
// listeners ran, as Node writes it at exit.
let coverageStarted = false;
function writeCoverageAtExit() {
  if (coverageStarted) {
    coverageStarted = false;
    core.loadExtScript("ext:deno_node/v8.ts").writeCoverage();
  }
}

/**
 * The stack of the process.exit() call for `--trace-exit`. Node prints it
 * natively, never through the app's `Error.prepareStackTrace`; here reading
 * `.stack` would call it (deno_core's callback looks it up on
 * `globalThis.Error`), so one that threw made process.exit() throw instead of
 * exiting. It is set aside while the stack is formatted (when it can be: a
 * non-configurable accessor stays), and any throw leaves the warning without
 * frames.
 */
function traceExitStack(): string | undefined {
  let ctor: object | undefined;
  let saved: PropertyDescriptor | undefined;
  let setAside = false;
  try {
    ctor = globalThis.Error;
    saved = ObjectGetOwnPropertyDescriptor(ctor, "prepareStackTrace");
    if (saved !== undefined && (saved.configurable || saved.writable)) {
      ObjectDefineProperty(ctor, "prepareStackTrace", {
        __proto__: null,
        value: undefined,
      });
      setAside = true;
    }
  } catch {
    // Formatted with whatever is there.
  }
  try {
    const trace: { stack?: unknown } = {};
    // From the process.exit() frame on, as when it captured the stack
    // itself: this frame would take one of `Error.stackTraceLimit`'s.
    ErrorCaptureStackTrace(trace, traceExitStack);
    const stack = trace.stack;
    return typeof stack === "string" ? stack : undefined;
  } catch {
    return undefined;
  } finally {
    if (setAside) {
      try {
        ObjectDefineProperty(ctor!, "prepareStackTrace", saved!);
      } catch {
        // It stays set aside; the process is exiting.
      }
    }
  }
}

function printTraceExit(code: unknown, stack: string | undefined) {
  const prefix = internals.__isWorkerThread
    ? `(node:${process.pid}, thread:${internals.__nodeThreadId ?? 0})`
    : `(node:${process.pid})`;
  let frames = "";
  if (typeof stack === "string") {
    const newline = StringPrototypeIndexOf(stack, "\n");
    if (newline !== -1) frames = StringPrototypeSlice(stack, newline + 1);
  }
  core.print(
    `${prefix} WARNING: Exited the environment with code ${
      Number(code) || 0
    }\n${frames}${frames === "" ? "" : "\n"}`,
    true,
  );
}

/** https://nodejs.org/api/process.html#process_process_exit_code */
export const exit = (code?: number | string) => {
  if (code !== undefined) {
    process.exitCode = code;
  }

  ProcessExitCode = denoOs.getExitCode();
  if (!process._exiting) {
    process._exiting = true;
    // FIXME(bartlomieju): this is wrong, we won't be using syscall to exit
    // and thus the `unload` event will not be emitted to properly trigger "emit"
    // event on `process`.
    process.emit("exit", ProcessExitCode);
    writeCoverageAtExit();
  }

  // denext: `--trace-exit`, as Node's Environment::Exit: a warning and the
  // stack of the process.exit() call (process.exit is its top frame, and
  // `--stack-trace-limit` bounds it).
  if (getOptionValue("--trace-exit")) {
    printTraceExit(ProcessExitCode, traceExitStack());
  }

  // Any valid thing `process.exitCode` set is already held in Deno.exitCode.
  // At this point, we don't have to pass around Node's raw/string exit value.
  process.reallyExit(ProcessExitCode);

  // In a worker, reallyExit() returns because Deno.exit() calls workerClose()
  // instead of std::process::exit(). workerClose() already called V8's
  // terminate_execution(). Unlike Node.js where reallyExit is a C++ binding
  // and a single nop() call suffices to trigger the stack guard check, in Deno
  // reallyExit goes through JS frames (Deno.exit -> exitHandler -> workerClose
  // -> op), so we need a loop back-edge for V8 to reliably detect the pending
  // termination and throw an uncatchable TerminationException.
  // On the main thread reallyExit() normally never returns, but users can
  // override it (test-process-really-exit.js), so only spin in workers.
  // ref: https://github.com/nodejs/node/blob/9cc7fcc26d/lib/internal/process/per_thread.js#L243-L251
  if (internals.__isWorkerThread) {
    // deno-lint-ignore no-empty
    for (;;) {}
  }
};

/** https://nodejs.org/api/process.html#processumaskmask */
export function umask(mask?: number | string): number {
  if (mask !== undefined) {
    if (internals.__isWorkerThread) {
      throw new ERR_WORKER_UNSUPPORTED_OPERATION("Setting process.umask()");
    }
    mask = parseFileMode(mask, "mask");
    return op_fs_umask(mask & 0o777);
  }
  // Note: reading the umask without setting has an inherent race condition
  // (two syscalls: set to 0 then restore). Node.js has the same issue and
  // has deprecated process.umask() with no arguments. In Deno, the underlying
  // op requires allow-sys=umask for both reading and setting.
  return op_fs_umask(null);
}

export const abort = () => {
  op_process_abort();
};

function addReadOnlyProcessAlias(
  name: string,
  option: string,
  enumerable = true,
) {
  const value = getOptionValue(option);

  if (value) {
    ObjectDefineProperty(process, name, {
      __proto__: null,
      writable: false,
      configurable: true,
      enumerable,
      value,
    });
  }
}

interface CpuUsage {
  user: number;
  system: number;
}

// Ensure that a previously passed in value is valid. Currently, the native
// implementation always returns numbers <= Number.MAX_SAFE_INTEGER.
function previousCpuUsageValueIsValid(num) {
  return typeof num === "number" && num >= 0 && num <= NumberMAX_SAFE_INTEGER;
}

export function cpuUsage(previousValue?: CpuUsage): CpuUsage {
  const cpuValues = Deno.cpuUsage(previousValue);

  if (previousValue) {
    if (!previousCpuUsageValueIsValid(previousValue.user)) {
      validateObject(previousValue, "prevValue");

      validateNumber(previousValue.user, "prevValue.user");
      throw new ERR_INVALID_ARG_VALUE_RANGE(
        "prevValue.user",
        previousValue.user,
      );
    }

    if (!previousCpuUsageValueIsValid(previousValue.system)) {
      validateNumber(previousValue.system, "prevValue.system");
      throw new ERR_INVALID_ARG_VALUE_RANGE(
        "prevValue.system",
        previousValue.system,
      );
    }

    return {
      user: cpuValues.user - previousValue.user,
      system: cpuValues.system - previousValue.system,
    };
  }

  return cpuValues;
}

const threadCpuValues = new Float64Array(2);

export function threadCpuUsage(
  previousValue?: CpuUsage,
): CpuUsage {
  if (previousValue) {
    if (!previousCpuUsageValueIsValid(previousValue.user)) {
      validateObject(previousValue, "prevValue");

      validateNumber(previousValue.user, "prevValue.user");
      throw new ERR_INVALID_ARG_VALUE_RANGE(
        "prevValue.user",
        previousValue.user,
      );
    }

    if (!previousCpuUsageValueIsValid(previousValue.system)) {
      validateNumber(previousValue.system, "prevValue.system");
      throw new ERR_INVALID_ARG_VALUE_RANGE(
        "prevValue.system",
        previousValue.system,
      );
    }
  }

  op_current_thread_cpu_usage(threadCpuValues);

  if (previousValue) {
    return {
      user: threadCpuValues[0] - previousValue.user,
      system: threadCpuValues[1] - previousValue.system,
    };
  }

  return {
    user: threadCpuValues[0],
    system: threadCpuValues[1],
  };
}

function createWarningObject(
  warning: string,
  type: string,
  code?: string,
  // deno-lint-ignore ban-types
  ctor?: Function,
  detail?: string,
): Error {
  assert(typeof warning === "string");

  // deno-lint-ignore no-explicit-any
  const warningErr: any = new Error(warning);
  warningErr.name = String(type || "Warning");

  if (code !== undefined) {
    warningErr.code = code;
  }
  if (detail !== undefined) {
    warningErr.detail = detail;
  }

  ErrorCaptureStackTrace(warningErr, ctor || process.emitWarning);

  return warningErr;
}

function doEmitWarning(warning: Error) {
  process.emit("warning", warning);
}

/** https://nodejs.org/api/process.html#process_process_emitwarning_warning_options */
export function emitWarning(
  warning: string | Error,
  type:
    // deno-lint-ignore ban-types
    | { type: string; detail: string; code: string; ctor: Function }
    | string
    | null,
  code?: string,
  // deno-lint-ignore ban-types
  ctor?: Function,
) {
  let detail;

  if (type !== null && typeof type === "object" && !ArrayIsArray(type)) {
    ctor = type.ctor;
    code = type.code;

    if (typeof type.detail === "string") {
      detail = type.detail;
    }

    type = type.type || "Warning";
  } else if (typeof type === "function") {
    ctor = type;
    code = undefined;
    type = "Warning";
  }

  if (type !== undefined) {
    validateString(type, "type");
  }

  if (typeof code === "function") {
    ctor = code;
    code = undefined;
  } else if (code !== undefined) {
    validateString(code, "code");
  }

  if (typeof warning === "string") {
    warning = createWarningObject(warning, type as string, code, ctor, detail);
  } else if (!ObjectPrototypeIsPrototypeOf(ErrorPrototype, warning)) {
    throw new ERR_INVALID_ARG_TYPE("warning", ["Error", "string"], warning);
  }

  if (warning.name === "DeprecationWarning") {
    // deno-lint-ignore no-explicit-any
    if ((process as any).noDeprecation) {
      return;
    }

    // deno-lint-ignore no-explicit-any
    if ((process as any).throwDeprecation) {
      // Delay throwing the error to guarantee that all former warnings were
      // properly logged.
      return process.nextTick(() => {
        throw warning;
      });
    }
  }

  process.nextTick(doEmitWarning, warning);
}

export function hrtime(time?: [number, number]): [number, number] {
  const milli = performance.now();
  const sec = MathFloor(milli / 1000);
  const nano = MathFloor(milli * 1_000_000 - sec * 1_000_000_000);
  if (!time) {
    return [sec, nano];
  }
  if (!ArrayIsArray(time)) {
    throw new ERR_INVALID_ARG_TYPE("time", "Array", time);
  }
  if (time.length !== 2) {
    throw new ERR_OUT_OF_RANGE("time", 2, time.length);
  }
  const prevSec = time[0];
  const prevNano = time[1];
  let diffSec = sec - prevSec;
  let diffNano = nano - prevNano;
  if (diffNano < 0) {
    diffSec -= 1;
    diffNano += 1_000_000_000;
  }
  return [diffSec, diffNano];
}

hrtime.bigint = function (): bigint {
  const t = hrtime();
  const sec = t[0];
  const nano = t[1];
  return BigInt(sec) * 1_000_000_000n + BigInt(nano);
};

export function memoryUsage(): {
  rss: number;
  heapTotal: number;
  heapUsed: number;
  external: number;
  arrayBuffers: number;
} {
  return {
    ...Deno.memoryUsage(),
    arrayBuffers: 0,
  };
}

memoryUsage.rss = function (): number {
  return memoryUsage().rss;
};

// stdin/stdout/stderr are reported as "TTYWrap" when connected to a terminal,
// matching Node, where the TTY handles keep the event loop alive. When they're
// redirected to a pipe or file Node uses synchronous I/O without a libuv
// handle, so nothing is reported.
function getStdioActiveResources(): string[] {
  const result: string[] = [];
  const streams = [io.stdin, io.stdout, io.stderr];
  for (const stream of new SafeArrayIterator(streams)) {
    try {
      if (stream && stream.isTerminal()) {
        ArrayPrototypePush(result, "TTYWrap");
      }
    } catch {
      // Stream may be closed or unavailable (e.g. in a worker); ignore.
    }
  }
  return result;
}

export function getActiveResourcesInfo(): string[] {
  const result: string[] = [];
  for (const name of new SafeArrayIterator(getStdioActiveResources())) {
    ArrayPrototypePush(result, name);
  }
  for (const name of new SafeArrayIterator(getActiveResourceNames())) {
    ArrayPrototypePush(result, name);
  }
  for (const name of new SafeArrayIterator(getTimerActiveResourcesInfo())) {
    ArrayPrototypePush(result, name);
  }
  return result;
}

export function availableMemory(): number {
  return Deno.systemMemoryInfo().available;
}

export function constrainedMemory(): number {
  return op_node_process_constrained_memory();
}

const kRef = SymbolFor("nodejs.ref");
const kUnref = SymbolFor("nodejs.unref");

/** https://nodejs.org/api/process.html#processrefmayberefable */
// deno-lint-ignore no-explicit-any
export function ref(maybeRefable: any) {
  if (maybeRefable == null) return;
  const fn = maybeRefable[kRef] || maybeRefable.ref;
  if (typeof fn === "function") FunctionPrototypeCall(fn, maybeRefable);
}

/** https://nodejs.org/api/process.html#processunrefmayberefable */
// deno-lint-ignore no-explicit-any
export function unref(maybeRefable: any) {
  if (maybeRefable == null) return;
  const fn = maybeRefable[kUnref] || maybeRefable.unref;
  if (typeof fn === "function") FunctionPrototypeCall(fn, maybeRefable);
}

interface ResourceUsage {
  userCPUTime: number;
  systemCPUTime: number;
  maxRSS: number;
  sharedMemorySize: number;
  unsharedDataSize: number;
  unsharedStackSize: number;
  minorPageFault: number;
  majorPageFault: number;
  swappedOut: number;
  fsRead: number;
  fsWrite: number;
  ipcSent: number;
  ipcReceived: number;
  signalsCount: number;
  voluntaryContextSwitches: number;
  involuntaryContextSwitches: number;
}

const resourceUsageValues = new Float64Array(16);

export function resourceUsage(): ResourceUsage {
  op_node_process_resource_usage(resourceUsageValues);
  return {
    userCPUTime: resourceUsageValues[0],
    systemCPUTime: resourceUsageValues[1],
    maxRSS: resourceUsageValues[2],
    sharedMemorySize: resourceUsageValues[3],
    unsharedDataSize: resourceUsageValues[4],
    unsharedStackSize: resourceUsageValues[5],
    minorPageFault: resourceUsageValues[6],
    majorPageFault: resourceUsageValues[7],
    swappedOut: resourceUsageValues[8],
    fsRead: resourceUsageValues[9],
    fsWrite: resourceUsageValues[10],
    ipcSent: resourceUsageValues[11],
    ipcReceived: resourceUsageValues[12],
    signalsCount: resourceUsageValues[13],
    voluntaryContextSwitches: resourceUsageValues[14],
    involuntaryContextSwitches: resourceUsageValues[15],
  };
}

// Returns a negative error code than can be recognized by errnoException
function _kill(pid: number, sig: number): number {
  const maybeMapErrno = (res: number) =>
    // the windows implementation is ported from libuv, so the error numbers already match libuv and don't need mapping
    res === 0 ? res : isWindows ? res : uv.mapSysErrnoToUvErrno(res);
  // signal 0 does not exist in constants.os.signals, thats why it have to be handled explicitly
  if (sig === 0) {
    return maybeMapErrno(op_node_process_kill(pid, 0));
  }
  const maybeSignal = ArrayPrototypeFind(
    ObjectEntries(constants.os.signals),
    (entry) => entry[1] === sig,
  );

  if (!maybeSignal) {
    return uv.codeMap.get("EINVAL");
  }
  return maybeMapErrno(op_node_process_kill(pid, sig));
}

export function dlopen(module, filename, _flags) {
  // NOTE(bartlomieju): _flags is currently ignored, but we don't warn for it
  // as it makes DX bad, even though it might not be needed:
  // https://github.com/denoland/deno/issues/20075
  try {
    lazyNodeModule().default._extensions[".node"](module, filename);
  } catch (err) {
    if (
      ObjectPrototypeIsPrototypeOf(TypeErrorPrototype, err) &&
      typeof (err as Error).message === "string" &&
      (err as Error).message === "Invalid path" &&
      typeof filename === "string"
    ) {
      const dlopenErr = new Error(
        `dlopen(${filename}, 0x0001): tried: '${filename}' (no such file)`,
      ) as Error & { code?: string };
      dlopenErr.code = "ERR_DLOPEN_FAILED";
      throw dlopenErr;
    }
    throw err;
  }
  return module;
}

export function kill(pid: number, sig: string | number = "SIGTERM") {
  if (pid != (pid | 0)) {
    throw new ERR_INVALID_ARG_TYPE("pid", "number", pid);
  }

  let err;
  if (typeof sig === "number") {
    err = process._kill(pid, sig);
  } else {
    if (ReflectHas(constants.os.signals, sig)) {
      // @ts-ignore Index previously checked
      err = process._kill(pid, constants.os.signals[sig]);
    } else {
      throw new ERR_UNKNOWN_SIGNAL(sig);
    }
  }

  if (err) {
    throw errnoException(err, "kill");
  }

  return true;
}

let getgid, getuid, getegid, geteuid, setegid, seteuid, setgid, setuid;

function wrapIdSetter(
  syscall: string,
  fn: (id: number | string) => void,
): (id: number | string) => void {
  return function (id: number | string) {
    if (typeof id === "number") {
      validateUint32(id, "id");
      id >>>= 0;
    } else if (typeof id !== "string") {
      throw new ERR_INVALID_ARG_TYPE("id", ["number", "string"], id);
    }

    try {
      fn(id);
    } catch (err) {
      const nodeErr = denoErrorToNodeError(err as Error, { syscall });
      if (
        nodeErr && typeof nodeErr === "object" &&
        // deno-lint-ignore no-explicit-any
        (nodeErr as any).code === "EPERM"
      ) {
        nodeErr.message = "EPERM, Operation not permitted";
      }
      throw nodeErr;
    }
  };
}

if (!isWindows) {
  getgid = () => Deno.gid();
  getuid = () => Deno.uid();
  getegid = () => op_getegid();
  geteuid = () => op_geteuid();

  if (!isAndroid) {
    setegid = wrapIdSetter("setegid", op_node_process_setegid);
    seteuid = wrapIdSetter("seteuid", op_node_process_seteuid);
    setgid = wrapIdSetter("setgid", op_node_process_setgid);
    setuid = wrapIdSetter("setuid", op_node_process_setuid);
  }
}

// `process.setgroups` / `process.initgroups` (Node's
// lib/internal/bootstrap/switches/does_own_process_state.js): every id is a
// uint32 or a name; names resolve before the call. Both need `--allow-sys`.
let initgroups, setgroups;

function validateId(id: unknown, name: string) {
  if (typeof id === "number") {
    validateUint32(id, name);
  } else if (typeof id !== "string") {
    throw new ERR_INVALID_ARG_TYPE(name, ["number", "string"], id);
  }
}

if (!isWindows && !isAndroid) {
  setgroups = function setgroups(groups: (number | string)[]) {
    validateArray(groups, "groups");
    for (let i = 0; i < groups.length; i++) {
      validateId(groups[i], `groups[${i}]`);
    }
    try {
      op_node_process_setgroups(groups);
    } catch (err) {
      throw denoErrorToNodeError(err as Error, { syscall: "setgroups" });
    }
  };

  initgroups = function initgroups(
    user: number | string,
    extraGroup: number | string,
  ) {
    validateId(user, "user");
    validateId(extraGroup, "extraGroup");
    try {
      op_node_process_initgroups(user, extraGroup);
    } catch (err) {
      throw denoErrorToNodeError(err as Error, { syscall: "initgroups" });
    }
  };
}

// An ext script, not a lazy-loadable module: loaded on first use (only
// process.execve() of Deno itself needs it).
let internalChildProcess;
function lazyInternalChildProcess() {
  internalChildProcess ??= core.loadExtScript(
    "ext:deno_node/internal/child_process.ts",
  );
  return internalChildProcess;
}

/**
 * `process.execve(file[, args[, env]])`: replaces the process with `file`
 * (execve(2)), after flushing stdio. Needs `--allow-run` for `file`, as
 * spawning it would. When `file` is Deno itself, the Node arguments are
 * translated as `child_process.spawn` translates them. Unix only; not in
 * workers.
 */
function execve(
  execPath: string,
  args: string[] = [],
  env?: Record<string, string>,
) {
  if (internals.__isWorkerThread) {
    throw new ERR_WORKER_UNSUPPORTED_OPERATION("Calling process.execve");
  }
  if (isWindows) {
    throw new ERR_FEATURE_UNAVAILABLE_ON_PLATFORM("process.execve");
  }
  validateString(execPath, "execPath");
  validateArray(args, "args");
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (typeof arg !== "string" || StringPrototypeIncludes(arg, "\u0000")) {
      throw new ERR_INVALID_ARG_VALUE(
        `args[${i}]`,
        arg,
        "must be a string without null bytes",
      );
    }
  }
  let envObject: Record<string, string>;
  if (env !== undefined) {
    validateObject(env, "env");
    envObject = { __proto__: null } as unknown as Record<string, string>;
    const entries = ObjectEntries(env);
    for (let i = 0; i < entries.length; i++) {
      const { 0: key, 1: value } = entries[i];
      if (
        typeof key !== "string" || typeof value !== "string" ||
        StringPrototypeIncludes(key, "\u0000") ||
        StringPrototypeIncludes(value, "\u0000")
      ) {
        throw new ERR_INVALID_ARG_VALUE(
          "env",
          env,
          "must be an object with string keys and values without null bytes",
        );
      }
      envObject[key] = value;
    }
  } else {
    // `Deno.env.toObject()`'s op (the same env permission check).
    envObject = op_env();
  }

  let argv = args;
  if (args.length > 0) {
    // As a spawn of the same program would run it: Deno given Node's flags.
    const { 1: translated } = lazyInternalChildProcess().buildCommand(
      execPath,
      ArrayPrototypeSlice(args, 1),
      envObject,
    );
    argv = [args[0], ...new SafeArrayIterator(translated)];
  }
  const envPairs: string[] = [];
  const keys = ObjectKeys(envObject);
  for (let i = 0; i < keys.length; i++) {
    ArrayPrototypePush(envPairs, keys[i], String(envObject[keys[i]]));
  }

  // Returns only when execve(2) failed, with its errno. A refusal by
  // `--allow-run` is Node's `ERR_ACCESS_DENIED` (`permission:
  // "ChildProcess"`, `resource`: the program).
  let errno;
  try {
    errno = op_node_process_execve(execPath, argv, envPairs);
  } catch (e) {
    throw accessDeniedOrError(e, { syscall: "execve", path: execPath });
  }
  const err = uvException({ errno: -errno, syscall: "execve", path: execPath });
  err.errno = errno;
  throw err;
}

/**
 * `process.finalization` (Node's lib/internal/process/finalization.js): calls
 * `fn(obj, event)` on `exit` (or `beforeExit`) for each registered object
 * that is still alive, without keeping it alive.
 */
// Node's kValidateObjectAllowObjects: arrays and functions are objects too.
const kValidateObjectAllowObjects = { allowArray: true, allowFunction: true };

function createFinalization() {
  let registry = null;
  const refs = { __proto__: null, exit: [], beforeExit: [] };
  const functions = {
    __proto__: null,
    exit: () => callRefsToFree("exit"),
    beforeExit: () => callRefsToFree("beforeExit"),
  };

  function install(event: "exit" | "beforeExit") {
    if (refs[event].length > 0) return;
    process.on(event, functions[event]);
  }

  function uninstall(event: "exit" | "beforeExit") {
    if (refs[event].length > 0) return;
    process.removeListener(event, functions[event]);
  }

  function callRefsToFree(event: "exit" | "beforeExit") {
    const list = refs[event];
    refs[event] = [];
    uninstall(event);
    for (let i = 0; i < list.length; i++) {
      const ref = list[i];
      const obj = ref.deref();
      if (obj !== undefined) {
        ref.fn(obj, event);
      }
    }
  }

  function clear(ref) {
    for (const event of new SafeArrayIterator(["exit", "beforeExit"])) {
      const index = ArrayPrototypeIndexOf(refs[event], ref);
      if (index !== -1) {
        ArrayPrototypeSplice(refs[event], index, 1);
        uninstall(event);
      }
    }
  }

  function _register(event: "exit" | "beforeExit", obj: object, fn) {
    install(event);
    const ref = new SafeWeakRef(obj);
    ref.fn = fn;
    const token = {};
    ref.token = token;
    registry ??= new SafeFinalizationRegistry(clear);
    registry.register(obj, ref, token);
    ArrayPrototypePush(refs[event], ref);
    let unregistered = false;
    return function unregisterOne() {
      if (unregistered) return;
      unregistered = true;
      registry.unregister(token);
      clear(ref);
    };
  }

  function register(obj: object, fn: (obj: object, event: string) => void) {
    validateObject(obj, "obj", kValidateObjectAllowObjects);
    validateFunction(fn, "fn");
    return _register("exit", obj, fn);
  }

  function registerBeforeExit(
    obj: object,
    fn: (obj: object, event: string) => void,
  ) {
    validateObject(obj, "obj", kValidateObjectAllowObjects);
    validateFunction(fn, "fn");
    return _register("beforeExit", obj, fn);
  }

  function unregister(obj: object) {
    if (registry === null) return;
    for (const event of new SafeArrayIterator(["exit", "beforeExit"])) {
      refs[event] = ArrayPrototypeFilter(refs[event], (ref) => {
        const target = ref.deref();
        if (target === undefined || target === obj) {
          registry.unregister(ref.token);
          return false;
        }
        return true;
      });
      uninstall(event);
    }
  }

  return { register, registerBeforeExit, unregister };
}

export {
  execve,
  getegid,
  geteuid,
  getgid,
  getuid,
  initgroups,
  report,
  setegid,
  seteuid,
  setgid,
  setgroups,
  setuid,
};

const ALLOWED_FLAGS = buildAllowedFlags();

// Tracks error values for which the synchronous Module._load entry-module
// path in 01_require.js has already invoked process._fatalException. When
// the same error is later re-thrown and surfaces as a module-evaluation
// rejection (via the ESM wrapper that loads the main CJS module), the
// unhandled-rejection fallback below uses this set to skip emitting
// 'uncaughtExceptionMonitor' / 'uncaughtException' a second time.
// deno-lint-ignore no-explicit-any
const _dispatchedFatalErrors = new SafeWeakSet<any>();
internals._dispatchedFatalErrors = _dispatchedFatalErrors;

// deno-lint-ignore no-explicit-any
function uncaughtExceptionHandler(err: any, origin: string): boolean {
  // The origin parameter can be 'unhandledRejection' or 'uncaughtException'
  // depending on how the uncaught exception was created. In Node.js,
  // exceptions thrown from the top level of a CommonJS module are reported as
  // 'uncaughtException', while exceptions thrown from the top level of an ESM
  // module are reported as 'unhandledRejection'. Deno does not have a true
  // CommonJS implementation; sync throws in the entry CJS module are
  // dispatched up-front via Module._load (see ext/node/polyfills/01_require.js)
  // so this path only fires for real unhandled promise rejections.
  if (typeof process._fatalException !== "function") {
    writeCoverageAtExit();
    process.reallyExit(6);
  }
  return process._fatalException(err, origin === "unhandledRejection");
}

export let execPath: string = "";

// The process class needs to be an ES5 class because it can be instantiated
// in Node without the `new` keyword. It's not a true class in Node. Popular
// test runners like Jest rely on this.
//
// Use a named function expression so the syntactic name ("process") is
// captured at parse time. V8 uses that name for runtime class strings
// in error messages like "Cannot delete property 'exitCode' of
// #<process>", which `Object.defineProperty(F, "name", ...)` does not
// affect. Match Node's FunctionTemplate-based binding (see
// CreateProcessObject in src/node_process_object.cc).
// deno-lint-ignore no-explicit-any
const Process = function process(this: any) {
  if (!ObjectPrototypeIsPrototypeOf(Process.prototype, this)) {
    // deno-lint-ignore no-explicit-any
    return new (Process as any)();
  }

  FunctionPrototypeCall(EventEmitter, this);
};
Process.prototype = ObjectCreate(EventEmitter.prototype);
// Point the prototype's `constructor` at the real class with the same
// descriptor Node uses (writable, non-enumerable, configurable) so
// `process instanceof process.constructor` is true.
ObjectDefineProperty(Process.prototype, "constructor", {
  __proto__: null,
  value: Process,
  writable: true,
  enumerable: false,
  configurable: true,
});

// Maps original user listeners to wrapped versions that pass the signal name.
// Node.js calls signal listeners with the signal name as the first argument,
// but Deno.addSignalListener calls them with no arguments.
type SignalListener = (...args: string[]) => void;
const _signalListenerWrappers = new SafeWeakMap<
  SignalListener,
  Map<string, SignalListener>
>();

// Node's SIGNALWRAP: one signal handle per signal with listeners, made when
// the first listener is added and closed when the last one is removed. Only
// tracked while an async hook is enabled.
const lazyAsyncHooks = () =>
  core.loadExtScript("ext:deno_node/internal/async_hooks.ts");
const _signalWraps = new SafeMap<
  string,
  { asyncId: number; trigger: number }
>();

function _signalWrapAdded(event: string) {
  if (_signalWraps.has(event)) return;
  const hooks = lazyAsyncHooks();
  if (!hooks.enabledHooksExist()) return;
  const wrap = {
    asyncId: hooks.newAsyncId(),
    trigger: hooks.getDefaultTriggerAsyncId(),
  };
  _signalWraps.set(event, wrap);
  hooks.emitInit(wrap.asyncId, "SIGNALWRAP", wrap.trigger, wrap);
}

// deno-lint-ignore no-explicit-any
function _signalWrapRemoved(target: any, event: string) {
  const wrap = _signalWraps.get(event);
  if (wrap === undefined || target.listenerCount(event) > 0) return;
  _signalWraps.delete(event);
  lazyAsyncHooks().emitDestroy(wrap.asyncId);
}

function _runSignalListener(event: string, listener: SignalListener) {
  const wrap = _signalWraps.get(event);
  if (wrap === undefined) {
    listener(event);
    return;
  }
  const hooks = lazyAsyncHooks();
  const prior = hooks.enterNativeCallback(
    undefined,
    wrap.asyncId,
    wrap.trigger,
    wrap,
  );
  let threw = true;
  try {
    listener(event);
    threw = false;
  } finally {
    hooks.exitNativeCallback(prior, wrap.asyncId, threw);
  }
}

function _wrapSignalListener(
  event: string,
  listener: SignalListener,
): SignalListener {
  _signalWrapAdded(event);
  let wrappersByEvent = _signalListenerWrappers.get(listener);
  if (!wrappersByEvent) {
    wrappersByEvent = new SafeMap();
    _signalListenerWrappers.set(listener, wrappersByEvent);
  }
  let wrapper = wrappersByEvent.get(event);
  if (!wrapper) {
    wrapper = () => _runSignalListener(event, listener);
    wrappersByEvent.set(event, wrapper);
  }
  return wrapper;
}

function _unwrapSignalListener(
  event: string,
  listener: SignalListener,
): SignalListener {
  const wrappersByEvent = _signalListenerWrappers.get(listener);
  if (!wrappersByEvent) return listener;
  const wrapper = wrappersByEvent.get(event);
  if (wrapper) {
    wrappersByEvent.delete(event);
  }
  return wrapper ?? listener;
}

// Look up the actual registered listener for a signal event. When `once()` is
// used, EventEmitter wraps the listener in a function with a `.listener`
// property. We need the wrapper to pass to `Deno.removeSignalListener`.
function _findSignalListener(
  // deno-lint-ignore no-explicit-any
  target: any,
  event: string,
  // deno-lint-ignore no-explicit-any
  listener: (...args: any[]) => void,
  // deno-lint-ignore no-explicit-any
): ((...args: any[]) => void) | undefined {
  const events = target._events;
  if (events === undefined) return undefined;
  const list = events[event];
  if (list === undefined) return undefined;
  if (typeof list === "function") {
    if (list !== listener && list.listener === listener) return list;
    return undefined;
  }
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i] !== listener && list[i].listener === listener) return list[i];
  }
  return undefined;
}

/** https://nodejs.org/api/process.html#process_process_events */
Process.prototype.on = function (
  // deno-lint-ignore no-explicit-any
  this: any,
  event: string,
  // deno-lint-ignore no-explicit-any
  listener: (...args: any[]) => void,
) {
  if (typeof event === "string" && StringPrototypeStartsWith(event, "SIG")) {
    if (event === "SIGBREAK" && Deno.build.os !== "windows") {
      // Ignores SIGBREAK if the platform is not windows.
    } else if (event === "SIGTERM" && Deno.build.os === "windows") {
      // Ignores SIGTERM on windows.
    } else if (
      event !== "SIGBREAK" && event !== "SIGINT" &&
      event !== "SIGWINCH" && Deno.build.os === "windows"
    ) {
      // TODO(#26331): Ignores all signals except SIGBREAK, SIGINT, and SIGWINCH on windows.
    } else {
      FunctionPrototypeCall(EventEmitter.prototype.on, this, event, listener);
      Deno.addSignalListener(
        event as Deno.Signal,
        _wrapSignalListener(event, listener),
      );
    }
  } else {
    FunctionPrototypeCall(EventEmitter.prototype.on, this, event, listener);
  }

  return this;
};

Process.prototype.off = function (
  // deno-lint-ignore no-explicit-any
  this: any,
  event: string,
  // deno-lint-ignore no-explicit-any
  listener: (...args: any[]) => void,
) {
  if (typeof event === "string" && StringPrototypeStartsWith(event, "SIG")) {
    if (event === "SIGBREAK" && Deno.build.os !== "windows") {
      // Ignores SIGBREAK if the platform is not windows.
    } else if (
      event !== "SIGBREAK" && event !== "SIGINT" &&
      event !== "SIGWINCH" && Deno.build.os === "windows"
    ) {
      // Ignores all signals except SIGBREAK, SIGINT, and SIGWINCH on windows.
    } else {
      // Find the actual registered listener before EventEmitter removes it.
      // When using `once()`, EventEmitter wraps the original listener in a
      // wrapper with a `.listener` property pointing to the original. We need
      // to pass the wrapper (not the original) to Deno.removeSignalListener.
      const registered = _findSignalListener(this, event, listener);
      FunctionPrototypeCall(EventEmitter.prototype.off, this, event, listener);
      const unwrapped = _unwrapSignalListener(event, registered ?? listener);
      Deno.removeSignalListener(
        event as Deno.Signal,
        unwrapped,
      );
      _signalWrapRemoved(this, event);
    }
  } else {
    FunctionPrototypeCall(EventEmitter.prototype.off, this, event, listener);
  }

  return this;
};

Process.prototype.emit = function (
  // deno-lint-ignore no-explicit-any
  this: any,
  event: string,
  // deno-lint-ignore no-explicit-any
  ...args: any[]
): boolean {
  return ReflectApply(
    EventEmitter.prototype.emit,
    this,
    ArrayPrototypeConcat([event], args),
  );
};

Process.prototype.prependListener = function (
  // deno-lint-ignore no-explicit-any
  this: any,
  event: string,
  // deno-lint-ignore no-explicit-any
  listener: (...args: any[]) => void,
) {
  if (typeof event === "string" && StringPrototypeStartsWith(event, "SIG")) {
    if (event === "SIGBREAK" && Deno.build.os !== "windows") {
      // Ignores SIGBREAK if the platform is not windows.
    } else {
      FunctionPrototypeCall(
        EventEmitter.prototype.prependListener,
        this,
        event,
        listener,
      );
      Deno.addSignalListener(
        event as Deno.Signal,
        _wrapSignalListener(event, listener),
      );
    }
  } else {
    FunctionPrototypeCall(
      EventEmitter.prototype.prependListener,
      this,
      event,
      listener,
    );
  }

  return this;
};

Process.prototype.addListener = function (
  // deno-lint-ignore no-explicit-any
  this: any,
  event: string,
  // deno-lint-ignore no-explicit-any
  listener: (...args: any[]) => void,
) {
  return this.on(event, listener);
};

Process.prototype.removeListener = function (
  // deno-lint-ignore no-explicit-any
  this: any,
  event: string, // deno-lint-ignore no-explicit-any
  listener: (...args: any[]) => void,
) {
  return this.off(event, listener);
};

Process.prototype.removeAllListeners = function (
  // deno-lint-ignore no-explicit-any
  event?: string | any,
) {
  if (arguments.length === 0) {
    // Remove all listeners for all events - find all signal events and
    // unregister their Deno signal listeners before clearing.
    const events = this._events;
    if (events !== undefined) {
      const keys = ObjectKeys(events);
      for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        if (typeof key === "string" && StringPrototypeStartsWith(key, "SIG")) {
          _removeAllSignalListeners(this, key);
        }
      }
    }
    return FunctionPrototypeCall(
      EventEmitter.prototype.removeAllListeners,
      this,
    );
  }
  if (typeof event === "string" && StringPrototypeStartsWith(event, "SIG")) {
    _removeAllSignalListeners(this, event);
    const ret = FunctionPrototypeCall(
      EventEmitter.prototype.removeAllListeners,
      this,
      event,
    );
    _signalWrapRemoved(this, event);
    return ret;
  }
  return FunctionPrototypeCall(
    EventEmitter.prototype.removeAllListeners,
    this,
    event,
  );
};

function _removeAllSignalListeners(
  // deno-lint-ignore no-explicit-any
  target: any,
  event: string,
) {
  const events = target._events;
  if (events === undefined) return;
  const list = events[event];
  if (list === undefined) return;
  // What was handed to Deno.addSignalListener is the listener's wrapper
  // (_wrapSignalListener), made for the registered function: the `once()`
  // wrapper itself when there is one.
  if (typeof list === "function") {
    Deno.removeSignalListener(
      event as Deno.Signal,
      _unwrapSignalListener(event, list),
    );
  } else {
    for (let i = 0; i < list.length; i++) {
      Deno.removeSignalListener(
        event as Deno.Signal,
        _unwrapSignalListener(event, list[i]),
      );
    }
  }
}

/** https://nodejs.org/api/process.html#process_process */
// @ts-ignore TS doesn't work well with ES5 classes
const process = new Process();

// `node:process` exposes `stdin`/`stdout`/`stderr` as ESM named exports. The
// underlying streams are constructed lazily via accessor properties installed
// on `process` in `__bootstrapNodeProcess`, so initialize the export bindings
// with delegating proxies. Code like `import { stdin } from "node:process"`
// can use the binding before anything has touched `process.stdin`; the proxy
// forwards the operation to `process.stdin`, triggering lazy construction. The
// accessor then writes the materialized stream back into the binding, so later
// reads see the real stream directly.
const streamDelegates = new SafeWeakSet<object>();

function makeStreamDelegate(name: "stdin" | "stdout" | "stderr"): unknown {
  const delegate = new Proxy(ObjectCreate(null), {
    get(_target, prop) {
      const real = process[name];
      if (real == null) return undefined;
      const value = ReflectGet(real, prop, real);
      return typeof value === "function"
        ? FunctionPrototypeBind(value, real)
        : value;
    },
    set(_target, prop, value) {
      const real = process[name];
      if (real == null) return true;
      real[prop] = value;
      return true;
    },
    has(_target, prop) {
      const real = process[name];
      return real != null && ReflectHas(real, prop);
    },
    deleteProperty(_target, prop) {
      const real = process[name];
      if (real == null) return true;
      delete real[prop];
      return true;
    },
    ownKeys(_target) {
      const real = process[name];
      return real != null ? ReflectOwnKeys(real) : [];
    },
    getOwnPropertyDescriptor(_target, prop) {
      const real = process[name];
      return real != null
        ? ReflectGetOwnPropertyDescriptor(real, prop)
        : undefined;
    },
    getPrototypeOf(_target) {
      const real = process[name];
      return real != null ? ReflectGetPrototypeOf(real) : null;
    },
  });
  streamDelegates.add(delegate);
  return delegate;
}
stdin = makeStreamDelegate("stdin");
stdout = makeStreamDelegate("stdout");
stderr = makeStreamDelegate("stderr");

/** https://nodejs.org/api/process.html#processrelease */
ObjectDefineProperty(process, "release", {
  __proto__: null,
  get() {
    return {
      name: "node",
      ...(releaseLts === undefined ? {} : { lts: releaseLts }),
      sourceUrl:
        `https://nodejs.org/download/release/${version}/node-${version}.tar.gz`,
      headersUrl:
        `https://nodejs.org/download/release/${version}/node-${version}-headers.tar.gz`,
    };
  },
});

/** https://nodejs.org/api/process.html#process_process_arch */
ObjectDefineProperty(process, "arch", {
  __proto__: null,
  get() {
    return arch;
  },
  configurable: true,
});

ObjectDefineProperty(process, "report", {
  __proto__: null,
  get() {
    return report;
  },
});

let processTitle: string | undefined;
ObjectDefineProperty(process, "title", {
  __proto__: null,
  get() {
    if (processTitle == null) {
      return String(execPath);
    }
    return processTitle;
  },
  set(value) {
    processTitle = `${value}`;
    op_node_process_set_title(processTitle);
  },
});

/**
 * https://nodejs.org/api/process.html#process_process_argv
 * Read permissions are required in order to get the executable route
 */
process.argv = argv;

ObjectDefineProperty(process, "argv0", {
  __proto__: null,
  get() {
    return argv0;
  },
  set(_val) {},
});

/**
 * https://nodejs.org/api/process.html#processdebugport
 *
 * Node coerces the value via v8's ToInt32 (so numeric strings convert to
 * numbers, objects/arrays/NaN/Infinity become 0, booleans become 0 or 1,
 * and Symbols throw TypeError). Out-of-range values throw RangeError.
 */
// Node's default inspector port (kDefaultInspectorPort in src/node_options.h).
let _debugPort = 9229;
let _debugPortWasSet = false;
ObjectDefineProperty(process, "debugPort", {
  __proto__: null,
  get() {
    // When the inspector is running, report the actual bound port so
    // `--inspect=...:0` reflects the ephemeral port chosen at bind
    // time. An explicit assignment via the setter wins over this
    // (matching Node's mutable `process.debugPort`).
    if (!_debugPortWasSet) {
      const port = op_inspector_port();
      if (port !== 0) return port;
    }
    return _debugPort;
  },
  set(val) {
    // `| 0` performs ToInt32, matching Int32Value() in node_process_object.cc.
    const port = val | 0;
    if ((port !== 0 && port < 1024) || port > 65535) {
      throw new RangeError(
        "process.debugPort must be 0 or in range 1024 to 65535",
      );
    }
    _debugPort = port;
    _debugPortWasSet = true;
  },
  enumerable: true,
  configurable: true,
});

/**
 * Undocumented but public Node API: stops the inspector / debugger session
 * if one is running. No-op if no inspector is attached. See
 * `lib/internal/inspector.js` in the Node source.
 */
process._debugEnd = function _debugEnd() {
  if (op_inspector_enabled()) {
    op_inspector_close();
  }
};

/**
 * Undocumented but public Node API: starts the inspector in another process by
 * sending `SIGUSR1` to it. On the current process, this would (in Node) open
 * the inspector; we don't yet support reopening the inspector from JS, so for
 * `pid === process.pid` we no-op rather than throwing, matching the
 * "safe when no inspector is active" contract callers rely on.
 */
process._debugProcess = function _debugProcess(pid) {
  if (typeof pid !== "number") {
    throw new ERR_INVALID_ARG_TYPE("pid", "number", pid);
  }
  if (pid === process.pid) {
    if (!op_inspector_enabled()) {
      op_inspector_open(0, "127.0.0.1", false);
    }
  } else {
    process.kill(pid, "SIGUSR1");
  }
};

/** https://nodejs.org/api/process.html#process_process_chdir_directory */
process.chdir = chdir;

/** https://nodejs.org/api/process.html#processconfig */
let _configCache: Record<string, unknown> | undefined;
ObjectDefineProperty(process, "config", {
  __proto__: null,
  get() {
    if (_configCache === undefined) {
      // Internal escape hatch for the node_compat test runner: allows a
      // single test to opt into the "externally-linked OpenSSL" branch of
      // upstream Node test fixtures, where Deno's aws-lc-rs/BoringSSL
      // backend matches that branch's expectations. Not for user code; the
      // env var is reserved (DENO_INTERNAL_*) and undocumented.
      let forceSharedOpenssl = false;
      try {
        forceSharedOpenssl =
          Deno.env.get("DENO_INTERNAL_NODE_TEST_FORCE_SHARED_OPENSSL") === "1";
      } catch {
        // Permission denied or no env access; leave forceSharedOpenssl false.
      }
      _configCache = ObjectFreeze({
        target_defaults: ObjectFreeze({
          default_configuration: "Release",
        }),
        variables: ObjectFreeze({
          // Match Node's lib/internal/process/per_thread.js process.config:
          // `node_module_version` is an integer ABI version exposed for native
          // addons. Mirror process.versions.modules so a single source of truth
          // wins.
          "node_module_version": Number(versions.modules),
          "llvm_version": "0.0",
          "enable_lto": "false",
          // Node 26's bundled common.gypi gates LTO settings on these two
          // variables. node-gyp materializes process.config into config.gypi,
          // so they must be defined or `gyp` fails to evaluate the conditions
          // (e.g. "name 'enable_thin_lto' is not defined") when building native
          // addons against Node >= 26 headers.
          "enable_thin_lto": "false",
          "lto_jobs": "",
          "host_arch": arch,
          "v8_enable_temporal_support":
            typeof globalThis.Temporal !== "undefined" ? 1 : 0,
          ...(forceSharedOpenssl ? { "node_shared_openssl": 1 } : {}),
        }),
      });
    }
    return _configCache;
  },
  configurable: true,
});

process.cpuUsage = cpuUsage;
process.threadCpuUsage = threadCpuUsage;

/** https://nodejs.org/api/process.html#process_process_cwd */
process.cwd = cwd;

/**
 * https://nodejs.org/api/process.html#process_process_env
 * Requires env permissions
 */
process.env = env;

/** https://nodejs.org/api/process.html#process_process_execargv */
process.execArgv = execArgv;

/** https://nodejs.org/api/process.html#process_process_exit_code */
process.exit = exit;

/** https://nodejs.org/api/process.html#processabort */
process.abort = abort;

/** https://nodejs.org/api/process.html#processopenStdin */
process.openStdin = () => {
  process.stdin.resume();
  return process.stdin;
};

// NB(bartlomieju): this is a private API in Node.js, but there are packages like
// `aws-iot-device-sdk-v2` that depend on it
// https://github.com/denoland/deno/issues/30115
process._rawDebug = (...args: unknown[]) => {
  core.print(`${format(...new SafeArrayIterator(args))}\n`, true);
};

process.getActiveResourcesInfo = getActiveResourcesInfo;
process._getActiveRequests = getActiveRequests;
process._getActiveHandles = getActiveHandles;

// Undocumented Node API that is used by `signal-exit` which in turn
// is used by `node-tap`. It was marked for removal a couple of years
// ago. See https://github.com/nodejs/node/blob/6a6b3c54022104cc110ab09044a2a0cecb8988e7/lib/internal/bootstrap/node.js#L172
process.reallyExit = (code: number) => {
  return Deno.exit(code || 0);
};

process._exiting = _exiting;

// Exception capture callback (used by node:domain)
// deno-lint-ignore no-explicit-any
let _uncaughtExceptionCaptureFn: ((err: any) => void) | null = null;

// deno-lint-ignore no-explicit-any
process.setUncaughtExceptionCaptureCallback = function (fn: any) {
  if (fn === null) {
    _uncaughtExceptionCaptureFn = null;
    synchronizeListeners();
    return;
  }
  if (typeof fn !== "function") {
    throw new ERR_INVALID_ARG_TYPE("fn", ["function", "null"], fn);
  }
  if (_uncaughtExceptionCaptureFn !== null) {
    throw new ERR_UNCAUGHT_EXCEPTION_CAPTURE_ALREADY_SET();
  }
  _uncaughtExceptionCaptureFn = fn;
  synchronizeListeners();
};

process.hasUncaughtExceptionCaptureCallback = function () {
  return _uncaughtExceptionCaptureFn !== null;
};

// deno-lint-ignore no-explicit-any
let _fatalExceptionFn: any = function (err: any, fromPromise?: boolean) {
  const origin = fromPromise ? "unhandledRejection" : "uncaughtException";
  let handlerThrew = false;
  // deno-lint-ignore no-explicit-any
  let handlerErr: any;
  try {
    process.emit("uncaughtExceptionMonitor", err, origin);
  } catch (e) {
    handlerThrew = true;
    handlerErr = e;
  }
  if (!handlerThrew && _uncaughtExceptionCaptureFn !== null) {
    try {
      _uncaughtExceptionCaptureFn(err);
    } catch (e) {
      handlerThrew = true;
      handlerErr = e;
    }
    if (!handlerThrew) {
      core.loadExtScript("ext:deno_node/internal/async_hooks.ts")
        .afterUncaughtException();
      return true;
    }
  }
  if (!handlerThrew && process.listenerCount("uncaughtException") > 0) {
    try {
      process.emit("uncaughtException", err, origin);
    } catch (e) {
      handlerThrew = true;
      handlerErr = e;
    }
    if (!handlerThrew) {
      core.loadExtScript("ext:deno_node/internal/async_hooks.ts")
        .afterUncaughtException();
      return true;
    }
  }
  if (handlerThrew) {
    // Node exit code 7 (kExceptionInFatalExceptionHandler) on main thread,
    // 1 in worker threads.
    if (!internals.__isWorkerThread) {
      const text = (handlerErr && typeof handlerErr === "object" &&
          typeof handlerErr.stack === "string")
        ? handlerErr.stack
        : format(handlerErr);
      core.print(`${text}\n`, true);
      writeCoverageAtExit();
      process.reallyExit(7);
    }
    throw handlerErr;
  }
  // denext: `--report-uncaught-exception` writes a report for an exception
  // nothing handled, as Node's `TriggerUncaughtException` does.
  reportUncaughtException(err);
  // Node emits 'exit' with exitCode=1 on an unhandled exception on the main
  // thread, allowing an 'exit' listener to observe code===1 and override
  // process.exitCode (test-process-exit-code.js cases 3, 7, 8).
  if (
    !internals.__isWorkerThread &&
    !process._exiting &&
    process.listenerCount("exit") > 0
  ) {
    process.exitCode = 1;
    const text =
      (err && typeof err === "object" && typeof err.stack === "string")
        ? err.stack
        : format(err);
    core.print(`${text}\n`, true);
    process._exiting = true;
    process.emit("exit", 1);
    writeCoverageAtExit();
    process.reallyExit(denoOs.getExitCode());
  }
  // The exception ends the process without an 'exit' event; Node still
  // writes `NODE_V8_COVERAGE`'s coverage.
  writeCoverageAtExit();
  return false;
};

ObjectDefineProperty(process, "_fatalException", {
  __proto__: null,
  enumerable: true,
  configurable: true,
  get() {
    return _fatalExceptionFn;
  },
  // deno-lint-ignore no-explicit-any
  set(v: any) {
    _fatalExceptionFn = v;
    if (typeof v !== "function") {
      synchronizeListeners();
    }
  },
});

/** https://nodejs.org/api/process.html#processexitcode_1 */
ObjectDefineProperty(process, "exitCode", {
  __proto__: null,
  get() {
    return ProcessExitCode;
  },
  set(code: number | string | null | undefined) {
    let parsedCode: number;
    if (code == null) {
      parsedCode = 0;
    } else if (typeof code === "number") {
      if (!NumberIsInteger(code)) {
        throw new ERR_OUT_OF_RANGE("code", "an integer", code);
      }
      parsedCode = code;
    } else if (typeof code === "string") {
      if (
        code === "" || !NumberIsFinite(Number(code)) ||
        !NumberIsInteger(Number(code))
      ) {
        throw new ERR_INVALID_ARG_TYPE("code", "integer", code);
      }
      parsedCode = Number(code);
    } else {
      throw new ERR_INVALID_ARG_TYPE("code", "integer", code);
    }

    denoOs.setExitCode(parsedCode);
    ProcessExitCode = code;
  },
});

// Typed as any to avoid importing "module" module for types
process.mainModule = undefined;

/** https://nodejs.org/api/process.html#process_process_nexttick_callback_args */
process.nextTick = _nextTick;

process.dlopen = dlopen;

/** https://nodejs.org/api/process.html#process_process_pid */
ObjectDefineProperty(process, "pid", {
  __proto__: null,
  get() {
    return pid;
  },
});

/** https://nodejs.org/api/process.html#processppid */
ObjectDefineProperty(process, "ppid", {
  __proto__: null,
  get() {
    return Deno.ppid;
  },
});

/** https://nodejs.org/api/process.html#process_process_platform */
ObjectDefineProperty(process, "platform", {
  __proto__: null,
  get() {
    return platform;
  },
  set(value) {
    platform = value;
  },
  configurable: true,
});

// https://nodejs.org/api/process.html#processsetsourcemapsenabledval
process.setSourceMapsEnabled = (val: boolean) => {
  validateBoolean(val, "val");
  // This is a no-op in Deno. Source maps are always enabled.
  // TODO(@satyarohith): support disabling source maps if needed.
};

// Source maps are always enabled in Deno.
ObjectDefineProperty(process, "sourceMapsEnabled", {
  __proto__: null,
  get() {
    return true; // Source maps are always enabled in Deno.
  },
  enumerable: true,
  configurable: true,
});

/**
 * Returns the current high-resolution real time in a [seconds, nanoseconds]
 * tuple.
 *
 * Note: You need to give --allow-hrtime permission to Deno to actually get
 * nanoseconds precision values. If you don't give 'hrtime' permission, the returned
 * values only have milliseconds precision.
 *
 * `time` is an optional parameter that must be the result of a previous process.hrtime() call to diff with the current time.
 *
 * These times are relative to an arbitrary time in the past, and not related to the time of day and therefore not subject to clock drift. The primary use is for measuring performance between intervals.
 * https://nodejs.org/api/process.html#process_process_hrtime_time
 */
process.hrtime = hrtime;

/**
 * @private
 *
 * NodeJS internal, use process.kill instead
 */
process._kill = _kill;

/** https://nodejs.org/api/process.html#processkillpid-signal */
process.kill = kill;

process.memoryUsage = memoryUsage;
process.availableMemory = availableMemory;
process.constrainedMemory = constrainedMemory;
process.ref = ref;
process.unref = unref;

/** https://nodejs.org/api/process.html#processresourceusage */
process.resourceUsage = resourceUsage;

/** https://nodejs.org/api/process.html#process_process_stderr */
process.stderr = stderr;

/** https://nodejs.org/api/process.html#process_process_stdin */
process.stdin = stdin;

/** https://nodejs.org/api/process.html#process_process_stdout */
process.stdout = stdout;

/** https://nodejs.org/api/process.html#process_process_version */
process.version = version;

/** https://nodejs.org/api/process.html#process_process_versions */
process.versions = versions;

/** https://nodejs.org/api/process.html#process_process_emitwarning_warning_options */
process.emitWarning = emitWarning;

let cachedUtilBinding: Record<string, unknown> | undefined;

process.binding = (name: BindingName) => {
  if (permModelActive && !permAuditMode) {
    throw createAccessDeniedError(
      "Access to this API has been restricted",
    );
  }
  if (name === "util") {
    if (cachedUtilBinding === undefined) {
      const utilTypes = lazyLoadUtil().types;
      cachedUtilBinding = {
        isAnyArrayBuffer: utilTypes.isAnyArrayBuffer,
        isArrayBuffer: utilTypes.isArrayBuffer,
        isArrayBufferView: utilTypes.isArrayBufferView,
        isAsyncFunction: utilTypes.isAsyncFunction,
        isDataView: utilTypes.isDataView,
        isDate: utilTypes.isDate,
        isExternal: utilTypes.isExternal,
        isMap: utilTypes.isMap,
        isMapIterator: utilTypes.isMapIterator,
        isNativeError: utilTypes.isNativeError,
        isPromise: utilTypes.isPromise,
        isRegExp: utilTypes.isRegExp,
        isSet: utilTypes.isSet,
        isSetIterator: utilTypes.isSetIterator,
        isTypedArray: utilTypes.isTypedArray,
        isUint8Array: utilTypes.isUint8Array,
      };
    }
    return cachedUtilBinding;
  }
  return getBinding(name);
};

process._linkedBinding = (name: string) => {
  if (permModelActive && !permAuditMode && !permBoolState.addon) {
    throw createAccessDeniedError(
      "Access to this API has been restricted. Use --allow-addons to manage permissions.",
      "Addon",
      String(name),
    );
  }
  throw new Error(`No such module was linked: ${name}`);
};

/** https://nodejs.org/api/process.html#processumaskmask */
process.umask = umask;

/** This method is removed on Windows */
process.getgid = getgid;

/** This method is removed on Windows */
process.getuid = getuid;

/** This method is removed on Windows */
process.getgroups = () => op_getgroups();

/** This method is removed on Windows */
process.getegid = getegid;

/** This method is removed on Windows */
process.geteuid = geteuid;

/** This method is removed on Windows */
process.setegid = setegid;

/** This method is removed on Windows */
process.seteuid = seteuid;

/** This method is removed on Windows */
process.setgid = setgid;

/** This method is removed on Windows */
process.setuid = setuid;

/** This method is removed on Windows */
process.setgroups = setgroups;

/** This method is removed on Windows */
process.initgroups = initgroups;

process.execve = execve;

process.finalization = createFinalization();

// `getBuiltinModule` is also a named export of node:process (Node 22+).
// Resolve node:module lazily so node:process stays out of the eager snapshot.
export function getBuiltinModule(id) {
  return lazyNodeModule().getBuiltinModule(id);
}

// Lazy getter: a direct assignment here would call `lazyNodeModule()` at
// node:process eval time, eagerly pulling node:module's closure (and the
// cold-bootstrap TDZ cascade). Resolve node:module only when
// `process.getBuiltinModule` is first accessed.
ObjectDefineProperty(process, "getBuiltinModule", {
  __proto__: null,
  get() {
    return lazyNodeModule().getBuiltinModule;
  },
  set(v) {
    ObjectDefineProperty(process, "getBuiltinModule", {
      __proto__: null,
      value: v,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  },
  enumerable: true,
  configurable: true,
});

// TODO(kt3k): Implement this when we added -e option to node compat mode
process._eval = undefined;

export function loadEnvFile(path = ".env") {
  if (typeof path !== "string") {
    fsUtilsModule ??= lazyLoadFsUtils();
    path = fsUtilsModule.getValidatedPathToString(path);
  }

  if (permModelActive && !permAuditMode && !permissionHas("fs.read", path)) {
    throw createAccessDeniedError(
      "Access to this API has been restricted. Use --allow-fs-read to manage permissions.",
      "FileSystemRead",
      pathResolve(path),
    );
  }

  try {
    return op_node_load_env_file(path);
  } catch (err) {
    if (ObjectPrototypeIsPrototypeOf(Deno.errors.InvalidData.prototype, err)) {
      throw new NodeTypeError(
        "ERR_INVALID_ARG_TYPE",
        `Contents of '${path}' should be a valid string.`,
      );
    }
    const mapped = accessDeniedOrError(err as Error, {
      syscall: "open",
      path,
    }) as Error & { code?: string; path?: string; syscall?: string };
    if (mapped && mapped.code === "ENOENT") {
      if (mapped.path === undefined) mapped.path = path;
      if (mapped.syscall === undefined) mapped.syscall = "open";
    }
    throw mapped;
  }
}

process.loadEnvFile = loadEnvFile;

/** https://nodejs.org/api/process.html#processexecpath */

ObjectDefineProperty(process, "execPath", {
  __proto__: null,
  get() {
    return String(execPath);
  },
  set(path: string) {
    execPath = path;
  },
});

/** https://nodejs.org/api/process.html#processuptime */
process.uptime = () => {
  return Number(NumberPrototypeToFixed(performance.now() / 1000, 9));
};

/** https://nodejs.org/api/process.html#processallowednodeenvironmentflags */
ObjectDefineProperty(process, "allowedNodeEnvironmentFlags", {
  __proto__: null,
  get() {
    return ALLOWED_FLAGS;
  },
});

export const allowedNodeEnvironmentFlags = ALLOWED_FLAGS;

const features = {
  inspector: true,
  // TODO(bartlomieju): not sure if it's worth getting actual value during build process
  debug: false,
  uv: true,
  ipv6: true,
  // deno-lint-ignore camelcase
  tls_alpn: true,
  // deno-lint-ignore camelcase
  tls_sni: true,
  // deno-lint-ignore camelcase
  tls_ocsp: true,
  tls: true,
  // Deno uses aws-lc, which is BoringSSL-based.
  // deno-lint-ignore camelcase
  openssl_is_boringssl: true,
  dtls: false,
  quic: false,
  // deno-lint-ignore camelcase
  cached_builtins: true,
  // deno-lint-ignore camelcase
  get require_module() {
    if (getOptionValue("--no-experimental-require-module")) {
      return false;
    }
    const execArgv = process.execArgv;
    if (ArrayIsArray(execArgv)) {
      let enabled = true;
      for (let i = 0; i < execArgv.length; i++) {
        if (execArgv[i] === "--no-experimental-require-module") {
          enabled = false;
        } else if (execArgv[i] === "--experimental-require-module") {
          enabled = true;
        }
      }
      return enabled;
    }
    return true;
  },
  get typescript() {
    if (Deno.build.standalone) {
      return false;
    }
    return "transform";
  },
};

ObjectDefineProperty(process, "features", {
  __proto__: null,
  enumerable: true,
  writable: false,
  configurable: false,
  value: features,
});

// TODO(kt3k): Get the value from --no-deprecation flag.
process.noDeprecation = false;

process.moduleLoadList = [];

if (isWindows) {
  delete process.getgid;
  delete process.getuid;
  delete process.getegid;
  delete process.geteuid;
  delete process.getgroups;
}

ObjectDefineProperty(process, SymbolToStringTag, {
  __proto__: null,
  enumerable: false,
  writable: true,
  configurable: false,
  value: "process",
});

// denext: Node 26.15.1 `process.permission` (`has` and `drop`) under
// `--permission` / `--experimental-permission` / `--permission-audit`.
const kRegexMetaChars = new SafeRegExp(/[.+?^${}()|[\]\\]/g);
const kStarRegex = new SafeRegExp(/\*/g);

interface FsGrantEntry {
  exactKey: string;
  regex: RegExp | null;
}

interface FsScopeState {
  all: boolean;
  entries: FsGrantEntry[];
}

const kPathSep = isWindows ? "\\" : "/";

function stripTrailingSep(p: string): string {
  if (p.length <= 1) return p;
  if (isWindows) {
    // Keep drive root like C:\
    if (p.length === 3 && p[1] === ":" && (p[2] === "\\" || p[2] === "/")) {
      return p;
    }
    let end = p.length;
    while (end > 1 && (p[end - 1] === "\\" || p[end - 1] === "/")) {
      if (end === 3 && p[1] === ":") break;
      end--;
    }
    return StringPrototypeSlice(p, 0, end);
  }
  let end = p.length;
  while (end > 1 && p[end - 1] === "/") {
    end--;
  }
  return StringPrototypeSlice(p, 0, end);
}

function resolveFsGrantPath(raw: string): string {
  // Pure-JS path resolution during process bootstrap so we do not trigger a
  // circular load of `node:path` -> `process.cwd()` before `node:process`
  // finishes exporting `default`.
  let full = raw;
  if (isWindows) {
    full = StringPrototypeReplaceAll(full, "/", "\\");
    const isAbs = (full.length >= 2 && full[1] === ":") ||
      StringPrototypeStartsWith(full, "\\\\");
    if (!isAbs) {
      const base = cwd();
      full = StringPrototypeEndsWith(base, "\\")
        ? `${base}${full}`
        : `${base}\\${full}`;
    }
    const parts = StringPrototypeSplit(full, "\\");
    const stack: string[] = [];
    const prefix = parts[0] ?? "";
    for (let i = 1; i < parts.length; i++) {
      const seg = parts[i];
      if (seg === "" || seg === ".") continue;
      if (seg === "..") {
        if (stack.length > 0) stack.length--;
      } else {
        ArrayPrototypePush(stack, seg);
      }
    }
    return `${prefix}\\${ArrayPrototypeJoin(stack, "\\")}`;
  }
  if (!StringPrototypeStartsWith(full, "/")) {
    const base = cwd();
    full = StringPrototypeEndsWith(base, "/")
      ? `${base}${full}`
      : `${base}/${full}`;
  }
  const parts = StringPrototypeSplit(full, "/");
  const stack: string[] = [];
  for (let i = 0; i < parts.length; i++) {
    const seg = parts[i];
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      if (stack.length > 0) stack.length--;
    } else {
      ArrayPrototypePush(stack, seg);
    }
  }
  return `/${ArrayPrototypeJoin(stack, "/")}`;
}

function buildFsScopeState(rawList: unknown): FsScopeState {
  const state: FsScopeState = { all: false, entries: [] };
  if (!ArrayIsArray(rawList)) return state;
  for (let i = 0; i < rawList.length; i++) {
    const raw = rawList[i];
    if (typeof raw !== "string" || raw.length === 0) continue;
    if (raw === "*") {
      state.all = true;
      continue;
    }
    if (
      StringPrototypeEndsWith(raw, "/*") ||
      (isWindows && StringPrototypeEndsWith(raw, "\\*"))
    ) {
      const base = StringPrototypeSlice(raw, 0, -2) || kPathSep;
      const resolved = stripTrailingSep(resolveFsGrantPath(base));
      ArrayPrototypePush(state.entries, { exactKey: resolved, regex: null });
    } else if (StringPrototypeIncludes(raw, "*")) {
      const resolved = stripTrailingSep(resolveFsGrantPath(raw));
      const escaped = StringPrototypeReplace(resolved, kRegexMetaChars, "\\$&");
      const pattern = StringPrototypeReplace(escaped, kStarRegex, ".*");
      ArrayPrototypePush(state.entries, {
        exactKey: resolved,
        regex: new SafeRegExp(`^${pattern}$`),
      });
    } else {
      const resolved = stripTrailingSep(resolveFsGrantPath(raw));
      ArrayPrototypePush(state.entries, { exactKey: resolved, regex: null });
    }
  }
  return state;
}

function fsEntryMatches(entry: FsGrantEntry, target: string): boolean {
  if (entry.regex !== null) {
    return RegExpPrototypeTest(entry.regex, target);
  }
  if (target === entry.exactKey) return true;
  if (entry.exactKey === kPathSep) return true;
  if (
    isWindows && entry.exactKey.length === 3 && entry.exactKey[1] === ":" &&
    (entry.exactKey[2] === "\\" || entry.exactKey[2] === "/")
  ) {
    return StringPrototypeStartsWith(target, entry.exactKey);
  }
  return StringPrototypeStartsWith(target, entry.exactKey + kPathSep);
}

function matchesFsEntries(entries: FsGrantEntry[], target: string): boolean {
  for (let i = 0; i < entries.length; i++) {
    if (fsEntryMatches(entries[i], target)) return true;
  }
  return false;
}

let permModelActive = false;
let permAuditMode = false;

function createAccessDeniedError(
  message: string,
  permission?: string,
  resource?: string,
): Error {
  const err = new NodeError("ERR_ACCESS_DENIED", message) as Error & {
    permission?: string;
    resource?: string;
  };
  if (permission !== undefined) {
    err.permission = permission;
  }
  if (resource !== undefined) {
    err.resource = resource;
  }
  return err;
}
let permFsRead: FsScopeState = { all: false, entries: [] };
let permFsWrite: FsScopeState = { all: false, entries: [] };
const permBoolState: Record<string, boolean> = {
  __proto__: null as unknown as boolean,
  child: false,
  net: false,
  addon: false,
  ffi: false,
  worker: false,
  wasi: false,
  inspector: false,
  "fs.vfs": false,
  "openssl.store": false,
};
let pendingPermissionWarnings: Array<[string, string, string | undefined]> = [];

const kScopeToDcChannel: Record<string, string> = {
  __proto__: null as unknown as string,
  fs: "node:permission-model:fs",
  "fs.read": "node:permission-model:fs",
  "fs.write": "node:permission-model:fs",
  "fs.vfs": "node:permission-model:fs",
  child: "node:permission-model:child",
  worker: "node:permission-model:worker",
  wasi: "node:permission-model:wasi",
  inspector: "node:permission-model:inspector",
  addon: "node:permission-model:addon",
  ffi: "node:permission-model:ffi",
  net: "node:permission-model:net",
  "openssl.store": "node:permission-model:openssl-store",
};

const kScopeToPermissionName: Record<string, string> = {
  __proto__: null as unknown as string,
  fs: "FileSystem",
  "fs.read": "FileSystemRead",
  "fs.write": "FileSystemWrite",
  "fs.vfs": "FileSystemVFS",
  child: "ChildProcess",
  worker: "WorkerThreads",
  wasi: "WASI",
  inspector: "Inspector",
  addon: "Addon",
  ffi: "FFI",
  net: "Net",
  "openssl.store": "OpenSSLStore",
};

const kBoolScopeToFlag: Record<string, string> = {
  __proto__: null as unknown as string,
  child: "--allow-child-process",
  net: "--allow-net",
  addon: "--allow-addons",
  ffi: "--allow-ffi",
  worker: "--allow-worker",
  wasi: "--allow-wasi",
  inspector: "--allow-inspector",
  "fs.vfs": "--allow-fs-vfs",
  "openssl.store": "--allow-openssl-store",
};

function publishPermissionEvent(
  scope: string,
  permissionName: string,
  resource: string | undefined,
  isDrop: boolean,
) {
  const channelName = kScopeToDcChannel[scope];
  if (!channelName) return;
  try {
    const dc = lazyDiagnosticsChannel();
    if (!dc.hasSubscribers(channelName)) return;
    const ch = dc.channel(channelName);
    const payload: Record<string, unknown> = {
      permission: permissionName,
      resource: resource ?? "",
    };
    if (isDrop) {
      payload.drop = true;
    }
    ch.publish(payload);
  } catch {
    // Ignore diagnostics channel errors during early bootstrap.
  }
}

function permissionIsFullyGranted(name: string): boolean {
  try {
    const st = op_query_permission({ name });
    return st?.state === "granted" && !st.partial;
  } catch {
    return false;
  }
}

function revokeDenoPermission(desc: Record<string, string>) {
  try {
    op_revoke_permission(desc);
  } catch {
    // Ignore if already revoked or unavailable.
  }
}

function normalizePermissionReference(
  scope: string,
  reference: unknown,
): string | undefined {
  if (reference == null) {
    return undefined;
  }
  if (
    typeof reference === "object" &&
    ObjectPrototypeIsPrototypeOf(URL.prototype, reference)
  ) {
    if (StringPrototypeStartsWith(scope, "fs")) {
      return lazyUrl().fileURLToPath(reference as URL);
    }
    return (reference as URL).href;
  }
  if (
    TypedArrayPrototypeGetSymbolToStringTag(reference) === "Uint8Array"
  ) {
    return core.decode(reference as Uint8Array);
  }
  validateString(reference, "reference");
  return reference as string;
}

function fsScopeHas(state: FsScopeState, ref: string | undefined): boolean {
  if (ref === undefined) {
    return state.all;
  }
  if (state.all) return true;
  const target = stripTrailingSep(pathResolve(ref));
  return matchesFsEntries(state.entries, target);
}

function permissionHas(scope: string, reference?: unknown): boolean {
  validateString(scope, "scope");
  const ref = normalizePermissionReference(scope, reference);
  switch (scope) {
    case "fs": {
      const hasRead = fsScopeHas(permFsRead, ref);
      if (!hasRead) {
        publishPermissionEvent("fs.read", "FileSystemRead", ref, false);
        return false;
      }
      const hasWrite = fsScopeHas(permFsWrite, ref);
      if (!hasWrite) {
        publishPermissionEvent("fs.write", "FileSystemWrite", ref, false);
        return false;
      }
      return true;
    }
    case "fs.read": {
      const ok = fsScopeHas(permFsRead, ref);
      if (!ok) {
        publishPermissionEvent("fs.read", "FileSystemRead", ref, false);
      }
      return ok;
    }
    case "fs.write": {
      const ok = fsScopeHas(permFsWrite, ref);
      if (!ok) {
        publishPermissionEvent("fs.write", "FileSystemWrite", ref, false);
      }
      return ok;
    }
    case "child":
    case "net":
    case "addon":
    case "ffi":
    case "worker":
    case "wasi":
    case "inspector":
    case "fs.vfs":
    case "openssl.store": {
      const ok = !!permBoolState[scope];
      if (!ok) {
        publishPermissionEvent(
          scope,
          kScopeToPermissionName[scope],
          ref,
          false,
        );
      }
      return ok;
    }
    default:
      return false;
  }
}

function dropFsScope(
  scopeName: "fs.read" | "fs.write",
  denoName: "read" | "write",
  state: FsScopeState,
  ref: string | undefined,
) {
  publishPermissionEvent(
    scopeName,
    kScopeToPermissionName[scopeName],
    ref,
    true,
  );
  if (ref === undefined) {
    state.all = false;
    state.entries = [];
    if (!permAuditMode) {
      revokeDenoPermission({ name: denoName });
    }
    return;
  }
  // Dropping a specific path when `*` was granted is a no-op.
  if (state.all) return;
  const dropKey = stripTrailingSep(pathResolve(ref));
  const prevLen = state.entries.length;
  state.entries = ArrayPrototypeFilter(
    state.entries,
    (entry) => entry.exactKey !== dropKey,
  );
  if (state.entries.length !== prevLen && !permAuditMode) {
    if (!matchesFsEntries(state.entries, dropKey)) {
      revokeDenoPermission({ name: denoName, path: dropKey });
    }
  }
}

function permissionDrop(scope: string, reference?: unknown): void {
  validateString(scope, "scope");
  const ref = normalizePermissionReference(scope, reference);
  if (ref !== undefined && ref.length === 0) {
    throw new ERR_INVALID_ARG_VALUE(
      "reference",
      reference,
      "must not be empty",
    );
  }
  switch (scope) {
    case "fs":
      dropFsScope("fs.read", "read", permFsRead, ref);
      dropFsScope("fs.write", "write", permFsWrite, ref);
      return;
    case "fs.read":
      dropFsScope("fs.read", "read", permFsRead, ref);
      return;
    case "fs.write":
      dropFsScope("fs.write", "write", permFsWrite, ref);
      return;
    case "child":
    case "net":
    case "addon":
    case "ffi":
    case "worker":
    case "wasi":
    case "inspector":
    case "fs.vfs":
    case "openssl.store":
      permBoolState[scope] = false;
      setOptionValue(kBoolScopeToFlag[scope], false);
      publishPermissionEvent(
        scope,
        kScopeToPermissionName[scope],
        ref,
        true,
      );
      if (!permAuditMode) {
        if (scope === "child") {
          revokeDenoPermission({ name: "run" });
        } else if (scope === "net") {
          revokeDenoPermission({ name: "net" });
          revokeDenoPermission({ name: "net-connect" });
          revokeDenoPermission({ name: "net-listen" });
        } else if (
          (scope === "addon" || scope === "ffi") &&
          !permBoolState.addon &&
          !permBoolState.ffi
        ) {
          revokeDenoPermission({ name: "ffi" });
        }
      }
      return;
    default:
      // Unknown scopes are silently ignored, matching Node.js.
      return;
  }
}

function flushPermissionWarnings() {
  if (pendingPermissionWarnings.length === 0) return;
  const list = pendingPermissionWarnings;
  pendingPermissionWarnings = [];
  for (let i = 0; i < list.length; i++) {
    const entry = list[i];
    if (entry[2] !== undefined) {
      process.emitWarning(entry[0], entry[1], entry[2]);
    } else {
      process.emitWarning(entry[0], entry[1]);
    }
  }
}

function setupProcessPermission() {
  const hasPermission = !!getOptionValue("--permission") ||
    !!getOptionValue("--experimental-permission");
  const hasAudit = !!getOptionValue("--permission-audit");
  if (!hasPermission && !hasAudit) {
    return;
  }
  permModelActive = true;
  permAuditMode = hasAudit && !hasPermission;

  const rawFsRead = getOptionValue("--allow-fs-read");
  const rawFsWrite = getOptionValue("--allow-fs-write");
  permFsRead = buildFsScopeState(rawFsRead);
  permFsWrite = buildFsScopeState(rawFsWrite);

  permBoolState.child = !!getOptionValue("--allow-child-process");
  permBoolState.net = !!getOptionValue("--allow-net");
  permBoolState.addon = !!getOptionValue("--allow-addons");
  permBoolState.ffi = !!getOptionValue("--allow-ffi");
  permBoolState.worker = !!getOptionValue("--allow-worker");
  permBoolState.wasi = !!getOptionValue("--allow-wasi");
  permBoolState.inspector = !!getOptionValue("--allow-inspector");
  permBoolState["fs.vfs"] = !!getOptionValue("--allow-fs-vfs");
  permBoolState["openssl.store"] = !!getOptionValue("--allow-openssl-store");

  // When --permission arrived solely via NODE_OPTIONS (e.g. from --env-file),
  // Deno may still hold full -A grants. Revoke any ungranted global Deno
  // permissions so enforcement matches the Node permission model.
  if (!permAuditMode) {
    if (
      !permFsRead.all && permFsRead.entries.length === 0 &&
      permissionIsFullyGranted("read")
    ) {
      revokeDenoPermission({ name: "read" });
    }
    if (
      !permFsWrite.all && permFsWrite.entries.length === 0 &&
      permissionIsFullyGranted("write")
    ) {
      revokeDenoPermission({ name: "write" });
    }
    if (!permBoolState.child && permissionIsFullyGranted("run")) {
      revokeDenoPermission({ name: "run" });
    }
    if (!permBoolState.net && permissionIsFullyGranted("net")) {
      revokeDenoPermission({ name: "net" });
      revokeDenoPermission({ name: "net-connect" });
      revokeDenoPermission({ name: "net-listen" });
    }
    if (
      !permBoolState.addon && !permBoolState.ffi &&
      permissionIsFullyGranted("ffi")
    ) {
      revokeDenoPermission({ name: "ffi" });
    }
  }

  ObjectDefineProperty(process, "permission", {
    __proto__: null,
    configurable: true,
    enumerable: true,
    writable: false,
    value: ObjectFreeze({
      __proto__: null,
      has: permissionHas,
      drop: permissionDrop,
    }),
  });

  // Queue Node 26.15.1 permission startup warnings so they fire after the
  // main module registers any process.on('warning') listeners.
  pendingPermissionWarnings = [];
  const securityFlags: Array<[boolean, string, string]> = [
    [permBoolState.addon, "--allow-addons", "PERM0001"],
    [permBoolState.child, "--allow-child-process", "PERM0002"],
    [permBoolState.inspector, "--allow-inspector", "PERM0003"],
    [permBoolState.wasi, "--allow-wasi", "PERM0004"],
    [permBoolState.worker, "--allow-worker", "PERM0005"],
    [permBoolState.ffi, "--allow-ffi", "PERM0006"],
    [permBoolState["openssl.store"], "--allow-openssl-store", "PERM0007"],
  ];
  for (let i = 0; i < securityFlags.length; i++) {
    const item = securityFlags[i];
    if (item[0]) {
      ArrayPrototypePush(pendingPermissionWarnings, [
        `The flag ${item[1]} must be used with extreme caution. ` +
        "It could invalidate the permission model.",
        "SecurityWarning",
        item[2],
      ]);
    }
  }
  if (permBoolState.net) {
    ArrayPrototypePush(pendingPermissionWarnings, [
      "The flag --allow-net is under experimental phase.",
      "ExperimentalWarning",
      undefined,
    ]);
  }
  if (ArrayIsArray(rawFsRead)) {
    for (let i = 0; i < rawFsRead.length; i++) {
      if (
        typeof rawFsRead[i] === "string" &&
        StringPrototypeIncludes(rawFsRead[i], ",")
      ) {
        ArrayPrototypePush(pendingPermissionWarnings, [
          "The --allow-fs-read CLI flag has changed. Passing comma-separated " +
          "paths is no longer supported. Use multiple --allow-fs-read flags instead.",
          "Warning",
          undefined,
        ]);
        break;
      }
    }
  }
  if (ArrayIsArray(rawFsWrite)) {
    for (let i = 0; i < rawFsWrite.length; i++) {
      if (
        typeof rawFsWrite[i] === "string" &&
        StringPrototypeIncludes(rawFsWrite[i], ",")
      ) {
        ArrayPrototypePush(pendingPermissionWarnings, [
          "The --allow-fs-write CLI flag has changed. Passing comma-separated " +
          "paths is no longer supported. Use multiple --allow-fs-write flags instead.",
          "Warning",
          undefined,
        ]);
        break;
      }
    }
  }
}

addReadOnlyProcessAlias("noDeprecation", "--no-deprecation");
addReadOnlyProcessAlias("throwDeprecation", "--throw-deprecation");

export const removeListener = process.removeListener;
export const removeAllListeners = process.removeAllListeners;

let unhandledRejectionListenerCount = 0;
let rejectionHandledListenerCount = 0;
let uncaughtExceptionListenerCount = 0;
let uncaughtExceptionMonitorListenerCount = 0;
let beforeExitListenerCount = 0;
let exitListenerCount = 0;

process.on("newListener", (event: string) => {
  switch (event) {
    case "unhandledRejection":
      unhandledRejectionListenerCount++;
      break;
    case "rejectionHandled":
      rejectionHandledListenerCount++;
      break;
    case "uncaughtException":
      uncaughtExceptionListenerCount++;
      break;
    case "uncaughtExceptionMonitor":
      uncaughtExceptionMonitorListenerCount++;
      break;
    case "beforeExit":
      beforeExitListenerCount++;
      break;
    case "exit":
      exitListenerCount++;
      break;
    default:
      return;
  }
  synchronizeListeners();
});

process.on("removeListener", (event: string) => {
  switch (event) {
    case "unhandledRejection":
      unhandledRejectionListenerCount--;
      break;
    case "rejectionHandled":
      rejectionHandledListenerCount--;
      break;
    case "uncaughtException":
      uncaughtExceptionListenerCount--;
      break;
    case "uncaughtExceptionMonitor":
      uncaughtExceptionMonitorListenerCount--;
      break;
    case "beforeExit":
      beforeExitListenerCount--;
      break;
    case "exit":
      exitListenerCount--;
      break;
    default:
      return;
  }
  synchronizeListeners();
});

function processOnError(event: ErrorEvent) {
  if (typeof process._fatalException === "function") {
    if (process._fatalException(event.error)) {
      event.preventDefault();
    }
  } else {
    // Exit code 6: _fatalException is not a function
    // (kInvalidFatalExceptionMonkeyPatching in Node.js)
    writeCoverageAtExit();
    process.reallyExit(6);
  }
}

function dispatchProcessBeforeExitEvent() {
  // The loop ran out of work: deliver the `destroy` hooks still queued, so
  // they are seen before 'beforeExit' / 'exit'.
  core.loadExtScript("ext:deno_node/internal/async_hooks.ts")
    .runDestroyQueue();
  try {
    process.emit("beforeExit", process.exitCode || 0);
  } catch (_e) {
    // When 'beforeExit' throws, Node.js emits 'exit' and then terminates
    // with the current exitCode. The 'exit' handler can set exitCode to
    // override the exit status.
    if (process.exitCode == null) {
      process.exitCode = 1;
    }
    dispatchProcessExitEvent();
    Deno.exit(process.exitCode || 0);
  }
  core.processTicksAndRejections();
  return core.eventLoopHasMoreWork();
}

function dispatchProcessExitEvent() {
  // The event loop ran out of work: Node's `nodeTiming.loopExit`.
  const marks = internals.__nodeTimingMarks;
  if (marks !== undefined && marks.loopExit === -1) {
    marks.loopExit = performance.now();
  }
  if (!process._exiting) {
    process._exiting = true;
    process.emit("exit", process.exitCode || 0);
    writeCoverageAtExit();
  }
}

function synchronizeListeners() {
  // Install special "unhandledrejection" handler, that will be called
  // last.
  if (
    unhandledRejectionListenerCount > 0 ||
    uncaughtExceptionListenerCount > 0 ||
    uncaughtExceptionMonitorListenerCount > 0 ||
    _uncaughtExceptionCaptureFn !== null ||
    typeof _fatalExceptionFn !== "function"
  ) {
    internals.nodeProcessUnhandledRejectionCallback = (event) => {
      if (process.listenerCount("unhandledRejection") === 0) {
        if (getOptionValue("--unhandled-rejections") === "none") {
          event.preventDefault();
          return;
        }
        // The Node.js default behavior is to raise an uncaught exception if
        // an unhandled rejection occurs and there are no unhandledRejection
        // listeners.

        let reason = event.reason;

        // The synchronous Module._load path in 01_require.js already invoked
        // process._fatalException for this error. Re-firing here would
        // double-emit 'uncaughtExceptionMonitor' (and 'uncaughtException')
        // for the same value. Skip and let Deno's default unhandled-rejection
        // handling print the error and terminate the runtime.
        if (
          reason !== null && typeof reason === "object" &&
          _dispatchedFatalErrors.has(reason)
        ) {
          return;
        }

        // If the rejection reason is not an Error, wrap it in an
        // ERR_UNHANDLED_REJECTION error, matching Node.js behavior.
        if (!ObjectPrototypeIsPrototypeOf(ErrorPrototype, reason)) {
          const message = "This error originated either by throwing " +
            "inside of an async function without a catch block, or by rejecting a " +
            "promise which was not handled with .catch(). The promise rejected with the" +
            ` reason "${reason}".`;
          const err = new Error(message);
          // deno-lint-ignore no-explicit-any
          (err as any).code = "ERR_UNHANDLED_REJECTION";
          // deno-lint-ignore no-explicit-any
          (err as any).reason = event.reason;
          ObjectDefineProperty(err, "name", {
            __proto__: null,
            value: "UnhandledPromiseRejection",
            writable: true,
            configurable: true,
          });
          reason = err;
        }

        // Only preventDefault if a registered handler (uncaughtException
        // listener or capture callback) actually consumed the error.
        // Otherwise we want the runtime to terminate normally.
        if (uncaughtExceptionHandler(reason, "unhandledRejection")) {
          event.preventDefault();
        }
        return;
      }

      event.preventDefault();
      process.emit("unhandledRejection", event.reason, event.promise);
    };
  } else if (getOptionValue("--unhandled-rejections") === "none") {
    internals.nodeProcessUnhandledRejectionCallback = (event) => {
      event.preventDefault();
    };
  } else {
    internals.nodeProcessUnhandledRejectionCallback = undefined;
  }

  // Install special "handledrejection" handler, that will be called
  // last.
  if (rejectionHandledListenerCount > 0) {
    internals.nodeProcessRejectionHandledCallback = (event) => {
      process.emit("rejectionHandled", event.reason, event.promise);
    };
  } else {
    internals.nodeProcessRejectionHandledCallback = undefined;
  }

  if (
    uncaughtExceptionListenerCount > 0 ||
    uncaughtExceptionMonitorListenerCount > 0 ||
    _uncaughtExceptionCaptureFn !== null ||
    report.reportOnUncaughtException ||
    typeof _fatalExceptionFn !== "function"
  ) {
    globalThis.addEventListener("error", processOnError);
  } else {
    globalThis.removeEventListener("error", processOnError);
  }
}

internals.dispatchProcessBeforeExitEvent = dispatchProcessBeforeExitEvent;
internals.dispatchProcessExitEvent = dispatchProcessExitEvent;

// Resolves the value for `process.argv[1]` from `Deno.mainModule`. Converting a
// `file:` URL to a path can throw (e.g. `URIError: URI malformed` when the path
// contains invalid percent-encoding), and this runs during bootstrap where an
// uncaught throw aborts the runtime with a panic. Fall back to the raw
// specifier so a non-decodable main module can't crash the process.
function mainModuleArgv(
  mainModule: string | undefined = Deno.mainModule,
): string {
  if (Deno.build.standalone) {
    return Deno.execPath();
  }
  if (mainModule?.startsWith("file:")) {
    try {
      return pathFromURL(new URL(mainModule));
    } catch {
      return mainModule;
    }
  }
  return join(Deno.cwd(), "$deno$node.mjs");
}

// Should be called only once, in `runtime/js/99_main.js` when the runtime is
// bootstrapped.
internals.__bootstrapNodeProcess = function (
  argv0Val: string | undefined,
  args: string[],
  denoVersions: Record<string, string>,
  nodeDebug: string,
  warmup = false,
  runningOnMainThread = true,
) {
  if (!warmup) {
    // Idempotent: under node-defer this runs either from node:process's own
    // deferred trigger (process bootstrap) or from 01_require.js's initialize
    // (full bootstrap) -- whichever node module loads first. The second caller
    // must not re-run the process setup.
    if (internals.__nodeProcessBootstrapped) {
      return;
    }
    internals.__nodeProcessBootstrapped = true;
    // `performance.nodeTiming`'s loop milestones (see perf_hooks.js).
    internals.__nodeTimingMarks = {
      bootstrapComplete: -1,
      loopStart: -1,
      loopExit: -1,
    };
    // Register the stream-wrap GothamState (used by net/tcp/pipe handles and
    // process._getActiveHandles). Previously this ran in 01_require.js's
    // `initialize`; under node-defer that no longer auto-runs, and the op
    // panics ("StreamBaseState is not present") if a net handle is used before
    // it. It is self-contained (no node:module), so run it here as part of the
    // process bootstrap that node:process triggers on first node:* use.
    const { streamBaseState } = core.loadExtScript(
      "ext:deno_node/internal_binding/stream_wrap.ts",
    );
    op_stream_base_register_state(streamBaseState);
    argv0 = argv0Val || "";
    // Ahead of anything already added (01_require.js's
    // `--trace-event-categories`).
    ArrayPrototypeSplice(
      execArgv,
      0,
      0,
      ...new SafeArrayIterator(op_bootstrap_exec_argv()),
    );
    resetOptionsCache();
    // denext: the Node major the project chose (`"node"` in deno.json).
    const nodeVersion = op_bootstrap_node_version();
    if (nodeVersion.length > 0) {
      version = `v${nodeVersion[0]}`;
      versions.node = nodeVersion[0];
      process.version = version;
      releaseLts = nodeVersion[1];
    }
    argv[0] = Deno.execPath();
    argv[1] = mainModuleArgv();
    // Manually concatenate these arrays to avoid triggering the getter
    for (let i = 0; i < args.length; i++) {
      argv[i + 2] = args[i];
    }

    const denoVersionEntries = ObjectEntries(denoVersions);
    for (let i = 0; i < denoVersionEntries.length; i++) {
      const entry = denoVersionEntries[i];
      versions[entry[0]] = entry[1];
    }

    enableNextTick();

    try {
      const nodeOpts = op_get_env_no_permission_check("NODE_OPTIONS");
      if (
        nodeOpts && StringPrototypeIncludes(nodeOpts, "--use-largepages=on")
      ) {
        core.print("--use-largepages is no longer supported\n", true);
      }
    } catch {
      // ignore
    }

    // process.stdout / process.stderr are built lazily on first access.
    // Constructing them eagerly here pulls the node stream/net/tty closure
    // into the snapshot for every program (TTYWriteStream extends net.Socket;
    // the pipe path builds a node Writable). Most `deno run` invocations never
    // touch process.stdout (Deno's own `console` doesn't route through it), so
    // deferring construction keeps that closure out of the deserialized heap.
    const makeStdioWriteStream = (fd, ioStream, name) => {
      let s;
      if (ioStream.isTerminal()) {
        const { WriteStream, addSigwinchListener } = lazyTtyMod();
        s = new WriteStream(fd);
        // For supporting legacy API we put the FD here.
        s.fd = fd;
        // Match Node.js: stdio streams are indestructible. Libraries like
        // mute-stream (@inquirer/prompts) call destroy()/end() on
        // process.stdout between prompts. `_isStdio` also prevents
        // Stream.pipe() from calling end() on stdout when a source ends.
        s._isStdio = true;
        s.destroySoon = s.destroy;
        s._destroy = function (err, cb) {
          cb(err);
          this._undestroy();
          if (!this._writableState.emitClose) {
            nextTick(() => this.emit("close"));
          }
        };
        addSigwinchListener(s);
      } else {
        s = lazyStreamsMod().createWritableStdioStream(ioStream, name);
      }
      return s;
    };
    ObjectDefineProperty(process, "stdout", {
      __proto__: null,
      configurable: true,
      enumerable: true,
      get() {
        return stdout != null && !streamDelegates.has(stdout)
          ? stdout
          : (stdout = makeStdioWriteStream(1, io.stdout, "stdout"));
      },
      set(v) {
        stdout = v;
      },
    });
    ObjectDefineProperty(process, "stderr", {
      __proto__: null,
      configurable: true,
      enumerable: true,
      get() {
        return stderr != null && !streamDelegates.has(stderr)
          ? stderr
          : (stderr = makeStdioWriteStream(2, io.stderr, "stderr"));
      },
      set(v) {
        stderr = v;
      },
    });
    core.loadExtScript("ext:deno_node/internal/console/constructor.mjs")
      .bindStreamsLazy(globalThis.console, process);

    arch = arch_();
    platform = isWindows ? "win32" : Deno.build.os;
    pid = Deno.pid;
    ppid = Deno.ppid;
    execPath = Deno.execPath();
    initializeDebugEnv(nodeDebug);

    const title = getOptionValue("--title");
    if (title) {
      process.title = title;
    }
    addReadOnlyProcessAlias("noDeprecation", "--no-deprecation");
    addReadOnlyProcessAlias("throwDeprecation", "--throw-deprecation");
    addReadOnlyProcessAlias("traceDeprecation", "--trace-deprecation");
    addReadOnlyProcessAlias("traceProcessWarnings", "--trace-warnings");
    setupProcessPermission();

    if (getOptionValue("--warnings")) {
      process.on("warning", onWarning);
    }
    if (getOptionValue("--unhandled-rejections") === "none") {
      synchronizeListeners();
    }

    // denext: `--heapsnapshot-signal`: the signal writes a heap snapshot to
    // the `--diagnostic-dir` (else the working directory), as Node's
    // pre_execution.js `initializeHeapSnapshotSignalHandlers` does.
    // denext: `--heapsnapshot-near-heap-limit` (a worker takes its own from
    // its `execArgv`, see worker_threads.ts).
    const nearHeapLimit = getOptionValue("--heapsnapshot-near-heap-limit");
    if (runningOnMainThread && nearHeapLimit) {
      const limit = NumberParseInt(nearHeapLimit, 10);
      if (limit > 0) {
        core.loadExtScript("ext:deno_node/v8.ts")
          .setHeapSnapshotNearHeapLimit(limit);
      }
    }
    // denext: `NODE_V8_COVERAGE` collects precise coverage from here on and
    // writes it at exit (see `writeCoverageAtExit`).
    const coverageDirectory = op_get_env_no_permission_check(
      "NODE_V8_COVERAGE",
    );
    if (coverageDirectory) {
      core.loadExtScript("ext:deno_node/v8.ts").startCoverage(
        coverageDirectory,
      );
      coverageStarted = true;
    }

    // denext: the `--report-*` options configure `process.report`.
    initializeReport(getOptionValue, process, runningOnMainThread);
    if (report.reportOnUncaughtException) {
      synchronizeListeners();
    }
    const heapSnapshotSignal = getOptionValue("--heapsnapshot-signal");
    if (runningOnMainThread && heapSnapshotSignal) {
      process.on(heapSnapshotSignal, () => {
        const v8 = core.loadExtScript("ext:deno_node/v8.ts");
        const dir = getOptionValue("--diagnostic-dir");
        const name = v8.defaultHeapSnapshotFilename();
        v8.writeHeapSnapshot(dir ? `${dir}/${name}` : name);
      });
    }

    // Match Node's pre_execution.js: when --pending-deprecation is set, wrap
    // `process.binding` with a DEP0111 warning, and wrap the `uv` binding's
    // `errname` with DEP0119. See lib/internal/process/pre_execution.js and
    // src/uv.cc (`ErrName`) in the upstream Node.js source.
    if (getOptionValue("--pending-deprecation")) {
      const { deprecate } = lazyLoadUtil();
      const uvBinding = getBinding("uv");
      uvBinding.errname = deprecate(
        uvBinding.errname,
        "Directly calling process.binding('uv').errname(<val>) is being " +
          "deprecated. Please make sure to use util.getSystemErrorName() " +
          "instead.",
        "DEP0119",
      );
      process.binding = deprecate(
        process.binding,
        "process.binding() is deprecated. Please use public APIs instead.",
        "DEP0111",
      );
    }

    // process.stdin lazily - initStdin() pulls the stream machinery, so defer
    // it until process.stdin is actually accessed.
    let stdinInitialized = false;
    ObjectDefineProperty(process, "stdin", {
      __proto__: null,
      configurable: true,
      enumerable: true,
      get() {
        if (!stdinInitialized || streamDelegates.has(stdin)) {
          stdinInitialized = true;
          // Replace stdin if it is not a terminal.
          const newStdin = lazyStreamsMod().initStdin();
          if (newStdin) {
            stdin = newStdin;
          }
        }
        return stdin;
      },
      set(v) {
        stdinInitialized = true;
        stdin = v;
      },
    });

    // In worker threads, replace certain process functions with stubs
    // that throw ERR_WORKER_UNSUPPORTED_OPERATION and have .disabled = true.
    // Ref: https://github.com/nodejs/node/blob/main/lib/internal/bootstrap/switches/is_not_main_thread.js
    if (!runningOnMainThread) {
      const disabledFns = [
        "abort",
        "chdir",
        "setuid",
        "seteuid",
        "setgid",
        "setegid",
        "setgroups",
        "initgroups",
        "execve",
      ];
      for (let i = 0; i < disabledFns.length; i++) {
        const fn = disabledFns[i];
        const stub = function () {
          throw new ERR_WORKER_UNSUPPORTED_OPERATION(
            `process.${fn}()`,
          );
        };
        stub.disabled = true;
        process[fn] = stub;
      }

      // The IPC members are stubbed only when the process looks like it has
      // an IPC channel (`NODE_CHANNEL_FD` set), as Node's
      // lib/internal/main/worker_thread.js does. Otherwise they stay
      // undefined, as in a main thread without IPC: `process.connected` /
      // `process.channel` read `undefined` and `process.send` is absent, so
      // code that checks for IPC (`if (process.connected)`,
      // `typeof process.send === "function"`) works in a worker (denext).
      if (op_get_env_no_permission_check("NODE_CHANNEL_FD")) {
        const ipcFns = ["send", "disconnect"];
        for (let i = 0; i < ipcFns.length; i++) {
          const fn = ipcFns[i];
          const stub = function () {
            throw new ERR_WORKER_UNSUPPORTED_OPERATION(`process.${fn}()`);
          };
          stub.disabled = true;
          process[fn] = stub;
        }
        ObjectDefineProperty(process, "channel", {
          __proto__: null,
          get() {
            throw new ERR_WORKER_UNSUPPORTED_OPERATION("process.channel");
          },
          configurable: true,
        });
        ObjectDefineProperty(process, "connected", {
          __proto__: null,
          get() {
            throw new ERR_WORKER_UNSUPPORTED_OPERATION("process.connected");
          },
          configurable: true,
        });
      }

      // Inspector control APIs are main-thread-only in Node; matches the
      // assertions in parallel/test-worker-unsupported-things.js.
      delete process._debugEnd;
      delete process._debugProcess;
    }

    internals.__nodeTimingMarks.bootstrapComplete = performance.now();
    // `loopStart`: the event loop starting after the main script, as in Node.
    // On the main thread the runtime calls this hook right after the main
    // module ran (before its load event); a bootstrap timer there made the
    // loop turn once more, running unref'd immediates. A worker, which has no
    // such hook, marks it with its first (unref'd) timer.
    const markLoopStart = () => {
      if (internals.__nodeTimingMarks.loopStart === -1) {
        internals.__nodeTimingMarks.loopStart = performance.now();
      }
      flushPermissionWarnings();
    };
    if (runningOnMainThread) {
      // A deferred bootstrap (the first `node:` use) may come after the main
      // module already ran: the loop has started.
      if (internals.__mainModuleRan) markLoopStart();
      else internals.__nodeLoopStart = markLoopStart;
    } else {
      // Called as plain functions: the timers check `this` (a method call
      // on the module object is an illegal invocation).
      const { setTimeout: webSetTimeout, unrefTimer } = core.loadExtScript(
        "ext:deno_web/02_timers.js",
      );
      unrefTimer(webSetTimeout(markLoopStart, 0));
    }

    // NOTE: we used to delete internals.__bootstrapNodeProcess here. Under
    // node-defer 01_require.js's deferred trigger calls `initialize()`
    // (which in turn calls this function) after the node:process self-trigger
    // ran. The idempotency guard above (`__nodeProcessBootstrapped`) handles
    // the double call; keeping the function reachable just avoids crashing
    // that second call with "undefined is not a function".
  } else {
    // Warmup, assuming stdin/stdout/stderr are all terminals. Loaded lazily
    // (the stream machinery is no longer statically imported); this branch
    // only runs if nodeBootstrap warmup is invoked.
    const streams = lazyStreamsMod();
    stdin = process.stdin = streams.initStdin(true);

    /** https://nodejs.org/api/process.html#process_process_stdout */
    stdout = process.stdout = streams.createWritableStdioStream(
      io.stdout,
      "stdout",
      true,
    );

    /** https://nodejs.org/api/process.html#process_process_stderr */
    stderr = process.stderr = streams.createWritableStdioStream(
      io.stderr,
      "stderr",
      true,
    );
  }
};

// node-defer: node:process is lazy_loaded_esm, so it evaluates on first node:*
// use rather than at snapshot bootstrap. By then 99_main has stashed the
// bootstrap args on `internals` (it found `globalThis.nodeBootstrap` undefined,
// since 01_require.js -- which sets it -- is also deferred). Run the process
// bootstrap now so process.stdout/argv/pid/etc. are wired.
//
// We call `__bootstrapNodeProcess` DIRECTLY rather than the full
// `nodeBootstrap`/`initialize`: `initialize` loads node:module, and doing that
// while node:process is still mid-evaluation re-pulls the node closure
// (cluster/etc.) which then captures this not-yet-finished module and TDZs.
// `__bootstrapNodeProcess` only touches the `process` object and installs LAZY
// stdio getters, so it loads no closure here; the stream machinery loads only
// when process.stdout is first accessed, by which point node:process is fully
// evaluated. The remaining init (worker_threads, cluster, stream_wrap) runs
// from 01_require.js's own deferred trigger when node:module is first loaded.
// `__nodeBootstrapArgs` is intentionally left set so that path can complete it.
if (internals.__nodeBootstrapArgs !== undefined) {
  const a = internals.__nodeBootstrapArgs;
  internals.__bootstrapNodeProcess(
    a.argv0,
    a.denoArgs,
    a.denoVersion,
    a.nodeDebug ?? "",
    false,
    a.runningOnMainThread,
  );
  // NOTE: the full worker_threads init (`__initWorkerThreads`, which aliases
  // globalThis.MessageChannel/MessagePort to the node classes) is NOT run
  // here -- its `setupCrossThreadMessaging` captures node:process and hits a
  // mid-eval TDZ when invoked from inside node:process's own evaluation. It
  // is finished from 01_require.js's deferred trigger (bottom of file),
  // which only runs after node:process is fully evaluated.
}

export default process;
