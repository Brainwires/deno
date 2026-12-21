// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/internal/bench_runner/cli.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const { op_get_env_no_permission_check } = core.ops;

const {
  ArrayFrom,
  ArrayIsArray,
  ArrayPrototypeFilter,
  ArrayPrototypeIncludes,
  ArrayPrototypeJoin,
  ArrayPrototypePush,
  ArrayPrototypeSlice,
  ArrayPrototypeSome,
  ArrayPrototypeSort,
  encodeURIComponent,
  Error,
  JSONStringify,
  MathMax,
  Number,
  NumberIsFinite,
  NumberIsSafeInteger,
  ObjectGetOwnPropertyDescriptor,
  ObjectGetPrototypeOf,
  ObjectKeys,
  ObjectPrototype,
  ObjectPrototypeHasOwnProperty,
  ObjectValues,
  Promise,
  PromisePrototypeThen,
  PromiseReject,
  PromiseResolve,
  PromiseWithResolvers,
  RegExp,
  SafeMap,
  SafePromiseAll,
  SafeSet,
  String,
  StringPrototypeIndexOf,
  StringPrototypeReplaceAll,
  StringPrototypeSlice,
  StringPrototypeStartsWith,
  StringPrototypeToUpperCase,
  SymbolDispose,
  uncurryThis,
} = primordials;

const SafePromiseAllReturnVoid = (arr) =>
  PromisePrototypeThen(SafePromiseAll(arr), () => {});

const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const BufferToString = uncurryThis(Buffer.prototype.toString);
const { spawn } = core.loadExtScript("ext:deno_node/child_process.ts");
const { createWriteStream, globSync, statSync } = core.loadExtScript(
  "ext:deno_node/fs.ts",
);
const lazyFsUtils = core.createLazyLoader(
  "ext:deno_node/internal/fs/utils.mjs",
);
const lazyStreamPromises = core.createLazyLoader("node:stream/promises");
const { BenchmarksStream } = core.loadExtScript(
  "ext:deno_node/internal/bench_runner/benchmarks_stream.js",
);
const {
  configureRunScope,
  createRunId,
  runInFileScope,
  runBenchmarks,
  setCliRunnerMode,
} = core.loadExtScript("ext:deno_node/internal/bench_runner/harness.js");
const { deserializeError, serializeError } = core.loadExtScript(
  "ext:deno_node/internal/bench_runner/error_serdes.js",
);
const {
  AbortError,
  codes: {
    ERR_INVALID_ARG_TYPE,
    ERR_INVALID_ARG_VALUE,
    ERR_INVALID_STATE,
  },
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { addAbortListener } = core.loadExtScript(
  "ext:deno_node/internal/events/abort_listener.mjs",
);
const { getOptionValue } = core.loadExtScript(
  "ext:deno_node/internal/options.ts",
);
const { TIMEOUT_MAX } = core.loadExtScript("ext:deno_node/internal/timers.mjs");
const { kEmptyObject } = core.loadExtScript("ext:deno_node/internal/util.mjs");
const {
  validateAbortSignal,
  validateArray,
  validateObject,
  validateStringWithoutNullBytes,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { pathToFileURL } = core.loadExtScript("ext:deno_node/url.ts");
const { resolve } = core.loadExtScript("ext:deno_node/path/mod.ts");
const { clearTimeout, setTimeout } = core.loadExtScript(
  "ext:deno_node/timers.ts",
);

function getEnvNoCheck(name) {
  return op_get_env_no_permission_check
    ? op_get_env_no_permission_check(name)
    : undefined;
}

function hrtime() {
  return globalThis.process.hrtime.bigint();
}

function createAccessDeniedError(message, permission, resource) {
  const err = new Error(message);
  err.code = "ERR_ACCESS_DENIED";
  err.permission = permission;
  err.resource = resource;
  return err;
}

const kBuiltinReporters = new SafeMap([
  ["json", "ext:deno_node/internal/bench_runner/reporter/json.js"],
  ["spec", "ext:deno_node/internal/bench_runner/reporter/spec.js"],
]);
const kChildAckMessageType = "node:bench:ack";
const kChildMessageType = "node:bench:record";
const kEventTypes = new SafeSet([
  "bench:plan",
  "bench:start",
  "bench:sample",
  "bench:complete",
  "bench:diagnostic",
  "bench:summary",
]);
const kFilterArgs = [
  "--bench",
  "--experimental-bench",
  "--experimental-default-config-file",
];
const kFilterArgValues = [
  "--bench-isolation",
  "--bench-name-pattern",
  "--bench-reporter",
  "--bench-reporter-destination",
  "--bench-samples",
  "--bench-warmup",
  "--config-file",
  "--experimental-config-file",
];
const kIncompatibleExecArgv = new SafeSet([
  "--build-sea",
  "--build-snapshot",
  "--build-snapshot-config",
  "--check",
  "--completion-bash",
  "--eval",
  "--experimental-sea-config",
  "--help",
  "--help-all",
  "--input-type",
  "--interactive",
  "--print",
  "--prof-process",
  "--run",
  "--test",
  "--version",
  "--v8-options",
  "--watch",
  "--watch-path",
  "-c",
  "-e",
  "-h",
  "-i",
  "-p",
  "-v",
]);
const kExecArgvWithValue = new SafeSet([
  "--eval",
  "--input-type",
  "--print",
  "--run",
  "--watch-path",
  "-e",
  "-p",
]);
// Node CLI options that require a following value argument.
const kValueTakingOptions = new SafeSet([
  "-C",
  "-r",
  "--conditions",
  "--cpu-prof-dir",
  "--cpu-prof-interval",
  "--cpu-prof-name",
  "--diagnostic-dir",
  "--disable-proto",
  "--dns-result-order",
  "--env-file",
  "--env-file-if-exists",
  "--experimental-loader",
  "--experimental-network-inspection",
  "--experimental-policy",
  "--heap-prof-dir",
  "--heap-prof-interval",
  "--heap-prof-name",
  "--heapsnapshot-near-heap-limit",
  "--heapsnapshot-signal",
  "--icu-data-dir",
  "--import",
  "--inspect-port",
  "--loader",
  "--max-http-header-size",
  "--max-old-space-size",
  "--network-family-autoselection-attempt-timeout",
  "--openssl-config",
  "--openssl-shared-config",
  "--policy-integrity",
  "--redirect-warnings",
  "--report-dir",
  "--report-directory",
  "--report-filename",
  "--report-signal",
  "--require",
  "--secure-heap",
  "--secure-heap-min",
  "--snapshot-blob",
  "--title",
  "--tls-cipher-list",
  "--tls-keylog",
  "--trace-event-categories",
  "--trace-event-file-pattern",
  "--unhandled-rejections",
  "--v8-pool-size",
  "--watch-path",
]);
const kIPCEnvironmentVariables = new SafeSet([
  "NODE_CHANNEL_FD",
  "NODE_CHANNEL_SERIALIZATION_MODE",
  "NODE_BENCH_CONTEXT",
  "NODE_BENCH_FILE_RUN_ID",
  "NODE_BENCH_RUN_ID",
  "NODE_OPTIONS",
]);
const kForceKillDelay = 1_000;

function resolveImportSpecifier(specifier, cwd) {
  if (
    StringPrototypeStartsWith(specifier, "./") ||
    StringPrototypeStartsWith(specifier, "../") ||
    StringPrototypeStartsWith(specifier, "/") ||
    (specifier.length >= 2 && specifier[1] === ":")
  ) {
    return pathToFileURL(resolve(cwd, specifier)).href;
  }
  return specifier;
}

function createBenchmarkFileList(patterns, cwd) {
  if (patterns.length === 0) {
    globalThis.console.error(
      "--bench requires at least one file or glob pattern",
    );
    return null;
  }

  const matches = globSync(patterns, { __proto__: null, cwd });
  const files = ArrayPrototypeFilter(matches, (path) => {
    try {
      return statSync(resolve(cwd, path)).isFile();
    } catch {
      return false;
    }
  });
  if (files.length === 0) {
    globalThis.console.error(
      `Could not find '${ArrayPrototypeJoin(patterns, ", ")}'`,
    );
    return null;
  }
  return ArrayPrototypeSort(files);
}

function createChildFileList(patterns, cwd) {
  if (patterns.length !== 1) {
    globalThis.console.error(
      "benchmark child process requires exactly one file",
    );
    return null;
  }
  const path = resolve(cwd, patterns[0]);
  try {
    if (statSync(path).isFile()) return [path];
  } catch {
    // Fall through to the standard not-found diagnostic.
  }
  globalThis.console.error(`Could not find '${patterns[0]}'`);
  return null;
}

function createFileScopes(files, options) {
  const scopes = [];
  for (let i = 0; i < files.length; i++) {
    ArrayPrototypePush(scopes, {
      __proto__: null,
      entryFile: resolve(options.cwd, files[i]),
      fileRunId: options.isChild && i === 0 && options.fileRunId !== undefined
        ? options.fileRunId
        : createRunId(),
    });
  }
  return scopes;
}

function parseNamePattern(value) {
  if (!value || value.length === 0) return undefined;
  try {
    return new RegExp(value);
  } catch (error) {
    throw new ERR_INVALID_ARG_VALUE(
      "--bench-name-pattern",
      value,
      `is an invalid regular expression. ${error.message}`,
    );
  }
}

function parseCommandLine() {
  const process = globalThis.process;
  const reportersOpt = getOptionValue("--bench-reporter");
  const destinationsOpt = getOptionValue("--bench-reporter-destination");
  const reporters = ArrayIsArray(reportersOpt)
    ? ArrayPrototypeSlice(reportersOpt)
    : reportersOpt
    ? [reportersOpt]
    : [];
  const destinations = ArrayIsArray(destinationsOpt)
    ? ArrayPrototypeSlice(destinationsOpt)
    : destinationsOpt
    ? [destinationsOpt]
    : [];
  const isChild = getEnvNoCheck("NODE_BENCH_CONTEXT") === "child" &&
    typeof process.send === "function";

  if (!isChild) {
    if (reporters.length === 0 && destinations.length === 0) {
      ArrayPrototypePush(reporters, "spec");
    }
    if (reporters.length === 1 && destinations.length === 0) {
      ArrayPrototypePush(destinations, "stdout");
    }
    if (reporters.length !== destinations.length) {
      throw new ERR_INVALID_ARG_VALUE(
        "--bench-reporter",
        reporters,
        "must match the number of specified " +
          "'--bench-reporter-destination'",
      );
    }
  }

  const samplesOpt = getOptionValue("--bench-samples");
  const warmupOpt = getOptionValue("--bench-warmup");
  const samples = samplesOpt !== undefined ? Number(samplesOpt) : undefined;
  const warmup = warmupOpt !== undefined ? Number(warmupOpt) : undefined;
  if (samples !== undefined) {
    validateUint32(samples, "--bench-samples", true);
  }
  if (warmup !== undefined) {
    validateUint32(warmup, "--bench-warmup");
  }

  const namePatternSource = getOptionValue("--bench-name-pattern") ?? "";
  const fileRunIdEnv = getEnvNoCheck("NODE_BENCH_FILE_RUN_ID");
  const runIdEnv = getEnvNoCheck("NODE_BENCH_RUN_ID");

  return {
    __proto__: null,
    cwd: process.cwd(),
    destinations,
    fileRunId: isChild && fileRunIdEnv ? fileRunIdEnv : undefined,
    isChild,
    isolation: getOptionValue("--bench-isolation") ?? "process",
    namePattern: parseNamePattern(namePatternSource),
    namePatternSource,
    reporters,
    runId: isChild && runIdEnv ? runIdEnv : undefined,
    samples,
    warmup,
  };
}

async function loadReporter(name) {
  const builtin = kBuiltinReporters.get(name);
  let reporter;
  if (builtin !== undefined) {
    reporter = core.loadExtScript(builtin).default;
  } else {
    let cwd = "/";
    try {
      cwd = globalThis.process.cwd();
    } catch {
      // Fall back to root if cwd is unavailable.
    }
    reporter = await import(resolveImportSpecifier(name, cwd));
  }

  reporter = reporter?.default ?? reporter;
  if (
    reporter?.prototype &&
    ObjectGetOwnPropertyDescriptor(reporter.prototype, "constructor")
  ) {
    reporter = new reporter();
  }
  if (!reporter) {
    throw new ERR_INVALID_ARG_VALUE(
      "--bench-reporter",
      name,
      "is not a valid reporter",
    );
  }
  return reporter;
}

async function setupReporters(stream, reporters, destinations) {
  const { pipeline } = lazyStreamPromises();
  const process = globalThis.process;
  const builtinDestinations = new SafeMap([
    ["stdout", process.stdout],
    ["stderr", process.stderr],
  ]);
  const state = { __proto__: null, error: undefined, pending: [] };
  try {
    for (let i = 0; i < reporters.length; i++) {
      const reporter = await loadReporter(reporters[i]);
      const builtinDestination = builtinDestinations.get(destinations[i]);
      const destination = builtinDestination ??
        createWriteStream(destinations[i], { __proto__: null, flush: true });
      const pending = PromisePrototypeThen(
        pipeline(
          stream,
          reporter,
          destination,
          { __proto__: null, end: builtinDestination === undefined },
        ),
        undefined,
        (error) => {
          state.error ??= error;
        },
      );
      ArrayPrototypePush(state.pending, pending);
    }
  } catch (error) {
    stream.destroy();
    await SafePromiseAllReturnVoid(state.pending);
    throw error;
  }
  return state;
}

async function finishReporters(state) {
  await SafePromiseAllReturnVoid(state.pending);
  if (state.error !== undefined) throw state.error;
}

function emitRecord(stream, record) {
  switch (record.type) {
    case "bench:plan":
      return stream.plan(record.data);
    case "bench:start":
      return stream.start(record.data);
    case "bench:sample":
      return stream.sample(record.data);
    case "bench:complete":
      return stream.complete(record.data);
    case "bench:diagnostic":
      return stream.diagnostic(record.data);
    case "bench:summary":
      return stream.summary(record.data);
    default:
      throw new ERR_INVALID_ARG_VALUE(
        "benchmark event type",
        record.type,
        "is not recognized",
      );
  }
}

function emitRecordAndWait(stream, record) {
  if (stream.destroyed) {
    return PromiseReject(
      stream.errored ??
        new ERR_INVALID_STATE("benchmark output stream is closed"),
    );
  }
  if (emitRecord(stream, record)) return undefined;
  if (stream.destroyed) {
    return PromiseReject(
      stream.errored ??
        new ERR_INVALID_STATE("benchmark output stream is closed"),
    );
  }
  return stream.waitForDrain();
}

function serializeRecord(record) {
  if (record.data.error === undefined) return record;
  return {
    __proto__: null,
    type: record.type,
    data: {
      __proto__: null,
      ...record.data,
      error: serializeError(record.data.error),
    },
  };
}

function deserializeRecord(record) {
  if (record.data.error === undefined) return record;
  return {
    __proto__: null,
    type: record.type,
    data: {
      __proto__: null,
      ...record.data,
      error: deserializeError(record.data.error),
    },
  };
}

function isStringArray(value) {
  if (!ArrayIsArray(value)) return false;
  for (let i = 0; i < value.length; i++) {
    if (typeof value[i] !== "string") return false;
  }
  return true;
}

function isContextDiagnostic(record) {
  return record.type === "bench:diagnostic" &&
    (record.data.benchId !== undefined ||
      record.data.phase !== undefined ||
      record.data.index !== undefined ||
      record.data.detail !== undefined);
}

function validateRecord(record) {
  if (
    record === null ||
    typeof record !== "object" ||
    !kEventTypes.has(record.type) ||
    record.data === null ||
    typeof record.data !== "object" ||
    typeof record.data.runId !== "string" ||
    (record.data.fileRunId !== null &&
      typeof record.data.fileRunId !== "string") ||
    (record.data.entryFile !== null &&
      typeof record.data.entryFile !== "string")
  ) {
    throw new ERR_INVALID_ARG_VALUE(
      "benchmark child message",
      record,
      "is not a valid benchmark record",
    );
  }
  const contextDiagnostic = isContextDiagnostic(record);
  if (
    (record.type === "bench:plan" ||
      record.type === "bench:start" ||
      record.type === "bench:sample" ||
      record.type === "bench:complete" ||
      contextDiagnostic) &&
    (typeof record.data.fileRunId !== "string" ||
      typeof record.data.benchId !== "string" ||
      (record.data.parentId !== null &&
        typeof record.data.parentId !== "string") ||
      typeof record.data.name !== "string" ||
      !isStringArray(record.data.namePath))
  ) {
    throw new ERR_INVALID_ARG_VALUE(
      "benchmark child message",
      record,
      "is not a valid benchmark record",
    );
  }
  if (record.type === "bench:plan") {
    const {
      samples,
      selected,
      skip,
      timeout,
      warmup,
      yieldBetweenSamples,
    } = record.data;
    if (
      !isStringArray(record.data.diagnosticChannels) ||
      typeof record.data.file !== "string" ||
      !NumberIsSafeInteger(record.data.line) ||
      record.data.line < 0 ||
      !NumberIsSafeInteger(record.data.column) ||
      record.data.column < 0 ||
      !isStringArray(record.data.tags) ||
      record.data.params === null ||
      typeof record.data.params !== "object" ||
      ArrayIsArray(record.data.params) ||
      (ObjectGetPrototypeOf(record.data.params) !== null &&
        ObjectGetPrototypeOf(record.data.params) !== ObjectPrototype) ||
      ArrayPrototypeSome(
        ObjectValues(record.data.params),
        (value) =>
          typeof value !== "string" &&
          typeof value !== "boolean" &&
          (typeof value !== "number" || !NumberIsFinite(value)),
      ) ||
      !NumberIsSafeInteger(samples) ||
      samples <= 0 ||
      samples > 0xFFFFFFFF ||
      !NumberIsSafeInteger(warmup) ||
      warmup < 0 ||
      warmup > 0xFFFFFFFF ||
      (timeout !== null &&
        (!NumberIsFinite(timeout) || timeout < 0 || timeout > TIMEOUT_MAX)) ||
      typeof yieldBetweenSamples !== "boolean" ||
      typeof selected !== "boolean" ||
      (selected && skip !== undefined) ||
      (!selected && skip !== true && typeof skip !== "string")
    ) {
      throw new ERR_INVALID_ARG_VALUE(
        "benchmark child plan",
        record.data,
        "is not a valid benchmark plan",
      );
    }
  }
  if (
    contextDiagnostic &&
    ((record.data.phase !== "warmup" &&
      record.data.phase !== "measurement") ||
      !NumberIsSafeInteger(record.data.index) ||
      record.data.index < 0 ||
      record.data.index > 0xFFFFFFFF ||
      !ObjectPrototypeHasOwnProperty(record.data, "message") ||
      (record.data.level !== "info" && record.data.level !== "warning") ||
      typeof record.data.file !== "string" ||
      !NumberIsSafeInteger(record.data.line) ||
      record.data.line < 0 ||
      !NumberIsSafeInteger(record.data.column) ||
      record.data.column < 0 ||
      record.data.error !== undefined)
  ) {
    throw new ERR_INVALID_ARG_VALUE(
      "benchmark child diagnostic",
      record.data,
      "is not a valid benchmark diagnostic",
    );
  }
  if (record.type === "bench:summary") {
    const { counts, duration_ns, success } = record.data;
    if (
      typeof success !== "boolean" ||
      typeof duration_ns !== "bigint" ||
      counts === null ||
      typeof counts !== "object" ||
      !NumberIsSafeInteger(counts.completed) ||
      counts.completed < 0 ||
      !NumberIsSafeInteger(counts.failed) ||
      counts.failed < 0 ||
      !NumberIsSafeInteger(counts.skipped) ||
      counts.skipped < 0 ||
      !NumberIsSafeInteger(counts.total) ||
      counts.total < 0
    ) {
      throw new ERR_INVALID_ARG_VALUE(
        "benchmark child summary",
        record.data,
        "is not a valid benchmark summary",
      );
    }
  }
  return record;
}

let nextChildRecordId = 0;
let listeningForAcks = false;
const pendingChildRecordAcks = new SafeMap();

function listenForAcks() {
  if (listeningForAcks) return;
  listeningForAcks = true;
  const process = globalThis.process;
  process.on("message", (message) => {
    if (message?.type !== kChildAckMessageType) return;
    const pending = pendingChildRecordAcks.get(message.id);
    if (pending === undefined) return;
    pendingChildRecordAcks.delete(message.id);
    pending.resolve();
  });
  process.once("disconnect", () => {
    const error = new ERR_INVALID_STATE(
      "benchmark IPC channel closed before acknowledging records",
    );
    for (const pending of pendingChildRecordAcks.values()) {
      pending.reject(error);
    }
    pendingChildRecordAcks.clear();
  });
}

function sendRecord(record) {
  listenForAcks();
  const id = nextChildRecordId++;
  const acknowledged = PromiseWithResolvers();
  pendingChildRecordAcks.set(id, acknowledged);
  try {
    globalThis.process.send(
      {
        __proto__: null,
        id,
        type: kChildMessageType,
        record: serializeRecord(record),
      },
      undefined,
      undefined,
      (error) => {
        if (error) {
          pendingChildRecordAcks.delete(id);
          acknowledged.reject(error);
        }
      },
    );
  } catch (error) {
    pendingChildRecordAcks.delete(id);
    acknowledged.reject(error);
  }
  return acknowledged.promise;
}

function sendAck(child, id) {
  return new Promise((resolve, reject) => {
    if (!child.connected) {
      reject(
        new ERR_INVALID_STATE(
          "benchmark child disconnected before acknowledgement",
        ),
      );
      return;
    }
    child.send(
      { __proto__: null, id, type: kChildAckMessageType },
      undefined,
      undefined,
      (error) => {
        if (error) reject(error);
        else resolve();
      },
    );
  });
}

async function loadUserImports(options) {
  const userImportsOpt = getOptionValue("--import");
  const userImports = ArrayIsArray(userImportsOpt)
    ? userImportsOpt
    : userImportsOpt
    ? [userImportsOpt]
    : [];
  for (let i = 0; i < userImports.length; i++) {
    await import(resolveImportSpecifier(userImports[i], options.cwd));
  }
  return { __proto__: null };
}

async function loadBenchmarkFiles(files, options, _modules, onRecord) {
  const process = globalThis.process;
  let loadFailed = false;
  for (let i = 0; i < files.length; i++) {
    const file = resolve(options.cwd, files[i]);
    try {
      await runInFileScope(
        options.fileScopes[i],
        () => import(pathToFileURL(file).href),
      );
    } catch (error) {
      loadFailed = true;
      await onRecord({
        __proto__: null,
        type: "bench:diagnostic",
        data: {
          __proto__: null,
          runId: options.runId,
          ...options.fileScopes[i],
          message: error?.message ?? String(error),
          error,
          level: "error",
          file,
        },
      });
    }
  }

  const stream = runBenchmarks({
    __proto__: null,
    namePattern: options.namePattern,
    samples: options.samples,
    warmup: options.warmup,
  }, true);
  let summary;
  for await (const record of stream) {
    if (record.type === "bench:summary" && (process.exitCode ?? 0) !== 0) {
      const scope = files.length === 1 ? options.fileScopes[0] : {
        __proto__: null,
        entryFile: null,
        fileRunId: null,
      };
      await onRecord({
        __proto__: null,
        type: "bench:diagnostic",
        data: {
          __proto__: null,
          runId: options.runId,
          ...scope,
          message: `Benchmark process set exit code ${process.exitCode}`,
          level: "error",
          file: files.length === 1 ? resolve(options.cwd, files[0]) : null,
        },
      });
    }
    if (
      record.type === "bench:summary" &&
      (loadFailed || (process.exitCode ?? 0) !== 0)
    ) {
      record.data.success = false;
    }
    if (record.type === "bench:summary") {
      record.data.file = files.length === 1
        ? resolve(options.cwd, files[0])
        : null;
      record.data.fileRunId = files.length === 1
        ? options.fileScopes[0].fileRunId
        : null;
      record.data.entryFile = files.length === 1
        ? options.fileScopes[0].entryFile
        : null;
      summary = record.data;
    }
    await onRecord(record);
  }
  return summary;
}

function filterExecArgv(arg, index, args) {
  const name = getOptionName(arg);
  return !ArrayPrototypeIncludes(kFilterArgs, name) &&
    !ArrayPrototypeSome(kFilterArgValues, (option) => {
      return name === option ||
        (option !== "--config-file" &&
          option !== "--experimental-config-file" &&
          index > 0 &&
          StringPrototypeIndexOf(args[index - 1], "=") === -1 &&
          getOptionName(args[index - 1]) === option);
    });
}

function getOptionName(arg) {
  const equals = StringPrototypeIndexOf(arg, "=");
  const name = equals === -1 ? arg : StringPrototypeSlice(arg, 0, equals);
  return StringPrototypeReplaceAll(name, "_", "-");
}

function getRunFileOptionName(arg) {
  if (
    StringPrototypeStartsWith(arg, "-") &&
    !StringPrototypeStartsWith(arg, "--") &&
    arg.length > 2
  ) {
    const shortName = StringPrototypeSlice(arg, 0, 2);
    if (kIncompatibleExecArgv.has(shortName)) return shortName;
  }
  return getOptionName(arg);
}

function filterRunFileExecArgv(arg, index, args) {
  if (!filterExecArgv(arg, index, args)) return false;
  if (!StringPrototypeStartsWith(arg, "-") || arg === "-" || arg === "--") {
    return false;
  }
  const name = getRunFileOptionName(arg);
  if (kIncompatibleExecArgv.has(name)) return false;
  if (index > 0) {
    const previous = getRunFileOptionName(args[index - 1]);
    if (
      kExecArgvWithValue.has(previous) &&
      StringPrototypeIndexOf(args[index - 1], "=") === -1
    ) {
      return false;
    }
  }
  return true;
}

function runFileOptionRequiresValue(arg) {
  const equals = StringPrototypeIndexOf(arg, "=");
  const name = getRunFileOptionName(arg);
  return kValueTakingOptions.has(name) &&
    (equals === -1 || equals === arg.length - 1);
}

function getInheritedChildArgs() {
  const process = globalThis.process;
  const execArgv = process.execArgv ?? [];
  const args = ArrayPrototypeFilter(execArgv, filterExecArgv);
  if (process.debugPort === 0) ArrayPrototypePush(args, "--inspect-port=0");
  return args;
}

function getChildArgs(path, options) {
  const process = globalThis.process;
  const args = options.execArgv === undefined
    ? getInheritedChildArgs()
    : ArrayPrototypeSlice(options.execArgv);
  const resolvedPath = resolve(options.cwd, path);
  if (options.execPath === undefined || options.execPath === process.execPath) {
    const childConfig = {
      __proto__: null,
      cwd: options.cwd,
      file: resolvedPath,
      namePatternSource: options.namePatternSource ?? "",
      samples: options.samples,
      warmup: options.warmup,
    };
    const code =
      `import b from"node:bench";await b[Symbol.for("denext.nodeBenchChild")](${
        JSONStringify(childConfig)
      });`;
    ArrayPrototypePush(
      args,
      `data:text/javascript,${encodeURIComponent(code)}`,
    );
    return args;
  }
  ArrayPrototypePush(
    args,
    "--experimental-bench",
    "--bench",
    "--bench-isolation=none",
  );
  if (options.namePatternSource.length > 0) {
    ArrayPrototypePush(
      args,
      `--bench-name-pattern=${options.namePatternSource}`,
    );
  }
  if (options.samples !== undefined) {
    ArrayPrototypePush(args, `--bench-samples=${options.samples}`);
  }
  if (options.warmup !== undefined) {
    ArrayPrototypePush(args, `--bench-warmup=${options.warmup}`);
  }
  ArrayPrototypePush(args, "--", resolvedPath);
  return args;
}

async function runChild(path, options, scope, onRecord) {
  const process = globalThis.process;
  if (options.signal?.aborted) {
    return {
      __proto__: null,
      aborted: true,
      error: new AbortError(undefined, {
        __proto__: null,
        cause: options.signal.reason,
      }),
    };
  }
  const resource = resolve(options.cwd, path);
  if (
    process.permission !== undefined &&
    !process.permission.has("fs.read", resource)
  ) {
    throw createAccessDeniedError(
      "Access to this API has been restricted. Use --allow-fs-read to manage permissions.",
      "FileSystemRead",
      resource,
    );
  }
  const child = spawn(
    options.execPath ?? process.execPath,
    getChildArgs(path, options),
    {
      __proto__: null,
      cwd: options.cwd,
      env: {
        __proto__: null,
        ...(options.env ?? process.env),
        NODE_BENCH_CONTEXT: "child",
        NODE_BENCH_FILE_RUN_ID: scope.fileRunId,
        NODE_BENCH_RUN_ID: options.runId,
      },
      serialization: "advanced",
      stdio: ["inherit", "pipe", "pipe", "ipc"],
    },
  );
  let childClosed = false;
  let forceKillTimer;
  const terminateChild = () => {
    if (childClosed) return;
    child.kill();
    forceKillTimer ??= setTimeout(() => {
      child.kill("SIGKILL");
    }, kForceKillDelay);
  };
  const closed = PromiseWithResolvers();
  let closeTracked = false;
  let spawnError;
  try {
    child.once("close", (...status) => closed.resolve(status));
    closeTracked = true;
    child.once("error", (error) => {
      spawnError ??= error;
      terminateChild();
    });
  } catch (error) {
    terminateChild();
    if (closeTracked) {
      try {
        await closed.promise;
      } catch {
        // Preserve the setup error.
      }
    }
    throw error;
  }
  let protocolError;
  let abortError;
  let aborted = false;
  let activeBenchId;
  let plansComplete = false;
  let recordPending = false;
  let summaryReceived = false;
  let abortListener;
  const closeListener = () => {
    terminateChild();
  };
  try {
    if (options.signal !== undefined) {
      abortListener = addAbortListener(options.signal, () => {
        aborted = true;
        abortError = new AbortError(undefined, {
          __proto__: null,
          cause: options.signal.reason,
        });
        terminateChild();
      });
    }
    options.output?.once("close", closeListener);
    if (options.output?.destroyed) closeListener();
  } catch (error) {
    terminateChild();
    try {
      await closed.promise;
    } catch {
      // Preserve the setup error.
    }
    childClosed = true;
    if (forceKillTimer !== undefined) clearTimeout(forceKillTimer);
    abortListener?.[SymbolDispose]();
    options.output?.removeListener("close", closeListener);
    throw error;
  }
  const pendingRecords = new SafeSet();
  const handleRecord = (record) => {
    if (protocolError !== undefined) return;
    try {
      return onRecord(record);
    } catch (error) {
      protocolError = error;
      terminateChild();
    }
  };
  const trackPending = (pending, source) => {
    if (pending === undefined) return;
    source?.pause();
    const tracked = PromisePrototypeThen(
      PromiseResolve(pending),
      () => {
        pendingRecords.delete(tracked);
        source?.resume();
      },
      (error) => {
        pendingRecords.delete(tracked);
        if (!aborted) protocolError ??= error;
        terminateChild();
      },
    );
    pendingRecords.add(tracked);
  };
  const reportOutput = (source, stream, message) => {
    const pending = handleRecord({
      __proto__: null,
      type: "bench:diagnostic",
      data: {
        __proto__: null,
        runId: options.runId,
        ...scope,
        message,
        level: "info",
        file: path,
        stream,
      },
    });
    trackPending(pending, source);
  };
  try {
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (data) => {
      reportOutput(child.stdout, "stdout", data);
    });
    child.stderr.on("data", (data) => {
      reportOutput(child.stderr, "stderr", data);
    });
    child.on("message", (message) => {
      if (message?.type !== kChildMessageType) return;
      try {
        if (
          !NumberIsSafeInteger(message.id) ||
          message.id < 0 ||
          recordPending
        ) {
          throw new ERR_INVALID_ARG_VALUE(
            "benchmark child message",
            message,
            "does not have a valid record sequence",
          );
        }
        recordPending = true;
        const record = deserializeRecord(validateRecord(message.record));
        const contextDiagnostic = isContextDiagnostic(record);
        if (
          summaryReceived ||
          (record.type === "bench:plan" && plansComplete) ||
          (record.type === "bench:start" && activeBenchId !== undefined) ||
          ((record.type === "bench:sample" || contextDiagnostic) &&
            activeBenchId !== record.data.benchId) ||
          (record.type === "bench:complete" &&
            activeBenchId !== undefined &&
            activeBenchId !== record.data.benchId) ||
          (record.type === "bench:summary" && activeBenchId !== undefined)
        ) {
          throw new ERR_INVALID_ARG_VALUE(
            "benchmark child message",
            message,
            "does not have a valid lifecycle sequence",
          );
        }
        if (
          record.type !== "bench:plan" &&
          record.type !== "bench:diagnostic"
        ) {
          plansComplete = true;
        }
        if (record.type === "bench:start") {
          activeBenchId = record.data.benchId;
        } else if (
          record.type === "bench:complete" &&
          activeBenchId === record.data.benchId
        ) {
          activeBenchId = undefined;
        }
        if (record.type === "bench:summary") summaryReceived = true;
        record.data.runId = options.runId;
        record.data.fileRunId = scope.fileRunId;
        if (record.data.entryFile !== null) {
          record.data.entryFile = scope.entryFile;
        }
        const pending = handleRecord(record);
        if (protocolError === undefined) {
          trackPending(
            PromisePrototypeThen(PromiseResolve(pending), () => {
              // The child can receive the acknowledgement and send its next
              // record before the send callback runs.
              recordPending = false;
              return sendAck(child, message.id);
            }),
          );
        }
      } catch (error) {
        if (!aborted) protocolError ??= error;
        terminateChild();
      }
    });
  } catch (error) {
    terminateChild();
    try {
      await closed.promise;
    } catch {
      // Preserve the setup error.
    }
    childClosed = true;
    if (forceKillTimer !== undefined) clearTimeout(forceKillTimer);
    abortListener?.[SymbolDispose]();
    options.output?.removeListener("close", closeListener);
    throw error;
  }
  let status;
  try {
    status = await closed.promise;
  } finally {
    childClosed = true;
    if (forceKillTimer !== undefined) clearTimeout(forceKillTimer);
    abortListener?.[SymbolDispose]();
    options.output?.removeListener("close", closeListener);
  }
  const { 0: code, 1: signal } = status;
  await SafePromiseAllReturnVoid(ArrayFrom(pendingRecords));
  if (!aborted && spawnError !== undefined) throw spawnError;
  if (!aborted && protocolError !== undefined) throw protocolError;
  return {
    __proto__: null,
    aborted,
    code,
    error: abortError,
    signal,
  };
}

async function runIsolated(files, options, output) {
  const process = globalThis.process;
  const counts = {
    __proto__: null,
    completed: 0,
    failed: 0,
    skipped: 0,
    total: 0,
  };
  const start = hrtime();
  let success = true;

  for (let i = 0; i < files.length; i++) {
    const path = files[i];
    const scope = options.fileScopes[i];
    const observedCounts = {
      __proto__: null,
      completed: 0,
      failed: 0,
      skipped: 0,
      total: 0,
    };
    let childSummary;
    let result;
    try {
      result = await runChild(path, options, scope, (record) => {
        if (record.type === "bench:summary") {
          childSummary = record.data;
          return;
        }
        if (record.type === "bench:plan") observedCounts.total++;
        if (record.type === "bench:complete") {
          if (ObjectPrototypeHasOwnProperty(record.data, "error")) {
            observedCounts.failed++;
          } else if (ObjectPrototypeHasOwnProperty(record.data, "skip")) {
            observedCounts.skipped++;
          } else {
            observedCounts.completed++;
          }
        }
        return emitRecordAndWait(output, record);
      });
    } catch (error) {
      success = false;
      await emitRecordAndWait(output, {
        __proto__: null,
        type: "bench:diagnostic",
        data: {
          __proto__: null,
          runId: options.runId,
          ...scope,
          message: error.message,
          error,
          level: "error",
          file: path,
        },
      });
      counts.completed += observedCounts.completed;
      counts.failed += observedCounts.failed;
      counts.skipped += observedCounts.skipped;
      counts.total += MathMax(
        observedCounts.total,
        observedCounts.completed +
          observedCounts.failed +
          observedCounts.skipped,
      );
      continue;
    }

    if (result.aborted) {
      success = false;
      await emitRecordAndWait(output, {
        __proto__: null,
        type: "bench:diagnostic",
        data: {
          __proto__: null,
          runId: options.runId,
          ...scope,
          message: result.error.message,
          error: result.error,
          level: "error",
          file: path,
        },
      });
    }
    if (childSummary !== undefined) {
      success &&= childSummary.success;
      counts.completed += childSummary.counts.completed;
      counts.failed += childSummary.counts.failed;
      counts.skipped += childSummary.counts.skipped;
      counts.total += childSummary.counts.total;
    } else {
      counts.completed += observedCounts.completed;
      counts.failed += observedCounts.failed;
      counts.skipped += observedCounts.skipped;
      counts.total += MathMax(
        observedCounts.total,
        observedCounts.completed +
          observedCounts.failed +
          observedCounts.skipped,
      );
    }
    if (
      !result.aborted &&
      (childSummary === undefined || result.code !== 0 ||
        result.signal !== null)
    ) {
      success = false;
      if (childSummary === undefined || childSummary.success) {
        const status = result.signal === null
          ? `exit code ${result.code}`
          : `signal ${result.signal}`;
        await emitRecordAndWait(output, {
          __proto__: null,
          type: "bench:diagnostic",
          data: {
            __proto__: null,
            runId: options.runId,
            ...scope,
            message: `Benchmark file '${path}' failed with ${status}`,
            level: "error",
            file: path,
          },
        });
      }
    }
  }

  const scope = files.length === 1 ? options.fileScopes[0] : null;
  const summary = {
    __proto__: null,
    runId: options.runId,
    fileRunId: scope?.fileRunId ?? null,
    entryFile: scope?.entryFile ?? null,
    success: success &&
      (options.useProcessExitCode === false || (process.exitCode ?? 0) === 0),
    counts,
    duration_ns: hrtime() - start,
    file: files.length === 1 ? resolve(options.cwd, files[0]) : null,
  };
  await emitRecordAndWait(output, {
    __proto__: null,
    type: "bench:summary",
    data: summary,
  });
  return summary;
}

function runFile(path, options = kEmptyObject) {
  const { getValidatedPath } = lazyFsUtils();
  const process = globalThis.process;
  path = getValidatedPath(path);
  if (typeof path !== "string") path = BufferToString(path);
  const file = resolve(path);
  validateObject(options, "options");
  const {
    env = process.env,
    execArgv,
    signal,
  } = options;
  let childExecArgv;
  if (execArgv !== undefined) {
    validateArray(execArgv, "options.execArgv");
    childExecArgv = [];
    const length = execArgv.length;
    for (let i = 0; i < length; i++) {
      const arg = execArgv[i];
      validateStringWithoutNullBytes(arg, `options.execArgv[${i}]`);
      if (
        !StringPrototypeStartsWith(arg, "-") ||
        arg === "-" ||
        arg === "--"
      ) {
        throw new ERR_INVALID_ARG_VALUE(
          `options.execArgv[${i}]`,
          arg,
          "must be a Node.js command-line option",
        );
      }
      if (kIncompatibleExecArgv.has(getRunFileOptionName(arg))) {
        throw new ERR_INVALID_ARG_VALUE(
          `options.execArgv[${i}]`,
          arg,
          "is not compatible with benchmark execution",
        );
      }
      if (runFileOptionRequiresValue(arg)) {
        const equals = StringPrototypeIndexOf(arg, "=");
        if (equals !== -1) {
          throw new ERR_INVALID_ARG_VALUE(
            `options.execArgv[${i}]`,
            arg,
            "must include a non-empty value",
          );
        }
        if (i + 1 >= length) {
          throw new ERR_INVALID_ARG_VALUE(
            `options.execArgv[${i}]`,
            arg,
            "must be followed by a value",
          );
        }
        ArrayPrototypePush(childExecArgv, arg);
        i++;
        const value = execArgv[i];
        validateStringWithoutNullBytes(value, `options.execArgv[${i}]`);
        if (value.length === 0) {
          throw new ERR_INVALID_ARG_VALUE(
            `options.execArgv[${i}]`,
            value,
            "must not be empty",
          );
        }
        ArrayPrototypePush(childExecArgv, value);
        continue;
      }
      if (
        !StringPrototypeStartsWith(arg, "--") &&
        StringPrototypeIndexOf(arg, "=") !== -1
      ) {
        throw new ERR_INVALID_ARG_VALUE(
          `options.execArgv[${i}]`,
          arg,
          "must not use = with a short option",
        );
      }
      ArrayPrototypePush(childExecArgv, arg);
    }
    if (
      ArrayPrototypeFilter(childExecArgv, filterExecArgv).length !==
        childExecArgv.length
    ) {
      throw new ERR_INVALID_ARG_VALUE(
        "options.execArgv",
        childExecArgv,
        "must not contain benchmark runner options",
      );
    }
  } else {
    childExecArgv = ArrayPrototypeFilter(
      getInheritedChildArgs(),
      filterRunFileExecArgv,
    );
  }
  validateObject(env, "options.env");
  const childEnv = { __proto__: null };
  const envKeys = ObjectKeys(env);
  for (let i = 0; i < envKeys.length; i++) {
    const key = envKeys[i];
    validateStringWithoutNullBytes(key, "options.env key");
    const value = env[key];
    if (value === undefined) continue;
    validateStringWithoutNullBytes(value, `options.env.${key}`);
    if (kIPCEnvironmentVariables.has(StringPrototypeToUpperCase(key))) continue;
    childEnv[key] = value;
  }
  validateAbortSignal(signal, "options.signal");
  if (
    signal !== undefined &&
    (typeof signal.addEventListener !== "function" ||
      typeof signal.removeEventListener !== "function")
  ) {
    throw new ERR_INVALID_ARG_TYPE("options.signal", "AbortSignal", signal);
  }

  const runId = createRunId();
  const scope = {
    __proto__: null,
    entryFile: file,
    fileRunId: createRunId(),
  };
  const output = new BenchmarksStream();
  const runOptions = {
    __proto__: null,
    cwd: process.cwd(),
    env: childEnv,
    execPath: process.execPath,
    execArgv: childExecArgv,
    fileScopes: [scope],
    namePatternSource: "",
    output,
    runId,
    signal,
    useProcessExitCode: false,
  };
  const execution = PromisePrototypeThen(
    PromiseResolve(),
    () =>
      output.destroyed ? undefined : runIsolated([file], runOptions, output),
  );
  PromisePrototypeThen(
    execution,
    () => output.end(),
    (error) => output.destroy(error),
  );
  return output;
}

async function runChildProcess(config) {
  const process = globalThis.process;
  setCliRunnerMode(true);
  const cwd = config.cwd ?? process.cwd();
  const files = createChildFileList([config.file], cwd);
  if (files === null) {
    if (process.connected) process.disconnect();
    return { __proto__: null, success: false };
  }

  const runId = getEnvNoCheck("NODE_BENCH_RUN_ID") || createRunId();
  const fileRunId = getEnvNoCheck("NODE_BENCH_FILE_RUN_ID") || createRunId();
  const options = {
    __proto__: null,
    cwd,
    fileRunId,
    isChild: true,
    isolation: "none",
    namePattern: parseNamePattern(config.namePatternSource ?? ""),
    namePatternSource: config.namePatternSource ?? "",
    runId,
    samples: config.samples,
    warmup: config.warmup,
  };
  options.fileScopes = createFileScopes(files, options);
  configureRunScope({
    __proto__: null,
    runId: options.runId,
    ...options.fileScopes[0],
  });

  try {
    const modules = await loadUserImports(options);
    return await loadBenchmarkFiles(files, options, modules, sendRecord);
  } finally {
    if (process.connected) process.disconnect();
  }
}

async function run(patterns) {
  const process = globalThis.process;
  setCliRunnerMode(true);
  const options = parseCommandLine();
  const files = options.isChild
    ? createChildFileList(patterns, options.cwd)
    : createBenchmarkFileList(patterns, options.cwd);
  if (files === null) return { __proto__: null, success: false };

  options.runId ??= createRunId();
  options.fileScopes = createFileScopes(files, options);
  const scope = files.length === 1 ? options.fileScopes[0] : {
    __proto__: null,
    entryFile: null,
    fileRunId: options.runId,
  };
  configureRunScope({
    __proto__: null,
    runId: options.runId,
    ...scope,
  });

  if (options.isChild) {
    try {
      const modules = await loadUserImports(options);
      return await loadBenchmarkFiles(
        files,
        options,
        modules,
        sendRecord,
      );
    } finally {
      if (process.connected) process.disconnect();
    }
  }

  const output = new BenchmarksStream();
  let executionError;
  let reporterState;
  let summary;
  try {
    options.modules = await loadUserImports(options);
    reporterState = await setupReporters(
      output,
      options.reporters,
      options.destinations,
    );
    if (options.isolation === "process") {
      summary = await runIsolated(files, options, output);
    } else {
      summary = await loadBenchmarkFiles(
        files,
        options,
        options.modules,
        (record) => emitRecordAndWait(output, record),
      );
    }
  } catch (error) {
    executionError = error;
  } finally {
    output.end();
  }
  if (reporterState !== undefined) await finishReporters(reporterState);
  if (executionError !== undefined) throw executionError;
  return summary;
}

return {
  run,
  runChildProcess,
  runFile,
};
})();
