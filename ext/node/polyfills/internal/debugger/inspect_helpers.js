// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/internal/debugger/inspect_helpers.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;

const {
  ArrayPrototypePop,
  ArrayPrototypePush,
  ArrayPrototypePushApply,
  MapPrototypeGet,
  Number,
  ObjectAssign,
  Promise,
  PromiseWithResolvers,
  RegExpPrototypeExec,
  RegExpPrototypeSymbolReplace,
  SafeMap,
  SafePromiseRace,
  SafeRegExp,
  StringPrototypeEndsWith,
  StringPrototypeIndexOf,
  StringPrototypeSlice,
  StringPrototypeStartsWith,
} = primordials;

const { spawn } = core.loadExtScript("ext:deno_node/child_process.ts");
const net = core.loadExtScript("ext:deno_node/net.ts");
const {
  setInterval: pSetInterval,
} = core.loadExtScript("ext:deno_node/timers/promises.ts");
const { clearTimeout, setTimeout } = core.loadExtScript(
  "ext:deno_node/timers.ts",
);
const { AbortController } = core.loadExtScript(
  "ext:deno_web/03_abort_signal.js",
);
const { NodeError, codes } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const lazyProcess = core.createLazyLoader("node:process");

class ERR_DEBUGGER_ERROR extends NodeError {
  constructor(message) {
    super("ERR_DEBUGGER_ERROR", `${message}`);
  }
}

class ERR_DEBUGGER_STARTUP_ERROR extends NodeError {
  constructor(message, details = undefined) {
    super("ERR_DEBUGGER_STARTUP_ERROR", `${message}`);
    if (details !== undefined) {
      ObjectAssign(this, details);
    }
  }
}

codes.ERR_DEBUGGER_ERROR ??= ERR_DEBUGGER_ERROR;
codes.ERR_DEBUGGER_STARTUP_ERROR ??= ERR_DEBUGGER_STARTUP_ERROR;

// Mirror Node.js exit codes (src/node_exit_code.h).
const kNoFailure = 0;
const kGenericUserError = 1;
const kInvalidCommandLineArgument = 9;

// Mirror Node.js CLI option type tags (src/node_options.h).
const kNoOp = 0;
const kV8Option = 1;
const kBoolean = 2;
const kValue = 3;

// CLI option metadata mirroring libs/node_shim/lib.rs & Node's node_options.cc
// so validateChildArgs() can walk flags up to the child script without
// misinterpreting option values as the script path.
const kCLIOptions = new SafeMap([
  ["--inspect-port", { type: kValue }],
  ["--inspect", { type: kBoolean }],
  ["--debug", { type: kBoolean }],
  ["--debug-brk", { type: kBoolean }],
  ["--inspect-brk", { type: kBoolean }],
  ["--inspect-brk-node", { type: kBoolean }],
  ["--inspect-wait", { type: kBoolean }],
  ["--inspect-publish-uid", { type: kValue }],
  ["--conditions", { type: kValue }],
  ["--experimental-detect-module", { type: kBoolean }],
  ["--experimental-print-required-tla", { type: kBoolean }],
  ["--experimental-require-module", { type: kBoolean }],
  ["--diagnostic-dir", { type: kValue }],
  ["--disable-sigusr1", { type: kBoolean }],
  ["--dns-result-order", { type: kValue }],
  ["--network-family-autoselection", { type: kBoolean }],
  ["--network-family-autoselection-attempt-timeout", { type: kValue }],
  ["--enable-source-maps", { type: kBoolean }],
  ["--entry-url", { type: kBoolean }],
  ["--experimental-addon-modules", { type: kBoolean }],
  ["--experimental-abortcontroller", { type: kNoOp }],
  ["--experimental-eventsource", { type: kBoolean }],
  ["--experimental-fetch", { type: kNoOp }],
  ["--experimental-websocket", { type: kBoolean }],
  ["--experimental-global-customevent", { type: kNoOp }],
  ["--experimental-sqlite", { type: kBoolean }],
  ["--experimental-quic", { type: kBoolean }],
  ["--experimental-webstorage", { type: kBoolean }],
  ["--localstorage-file", { type: kValue }],
  ["--experimental-global-navigator", { type: kBoolean }],
  ["--experimental-global-webcrypto", { type: kNoOp }],
  ["--experimental-json-modules", { type: kNoOp }],
  ["--experimental-loader", { type: kValue }],
  ["--experimental-modules", { type: kNoOp }],
  ["--experimental-wasm-modules", { type: kBoolean }],
  ["--experimental-import-meta-resolve", { type: kBoolean }],
  ["--permission", { type: kBoolean }],
  ["--allow-fs-read", { type: kValue }],
  ["--allow-fs-write", { type: kValue }],
  ["--allow-addons", { type: kBoolean }],
  ["--allow-child-process", { type: kBoolean }],
  ["--allow-net", { type: kBoolean }],
  ["--allow-wasi", { type: kBoolean }],
  ["--allow-worker", { type: kBoolean }],
  ["--allow-inspector", { type: kBoolean }],
  ["--allow-ffi", { type: kBoolean }],
  ["--permission-audit", { type: kBoolean }],
  ["--experimental-repl-await", { type: kBoolean }],
  ["--experimental-vm-modules", { type: kBoolean }],
  ["--experimental-worker", { type: kNoOp }],
  ["--experimental-report", { type: kNoOp }],
  ["--experimental-wasi-unstable-preview1", { type: kNoOp }],
  ["--expose-gc", { type: kV8Option }],
  ["--async-context-frame", { type: kBoolean }],
  ["--expose-internals", { type: kBoolean }],
  ["--frozen-intrinsics", { type: kBoolean }],
  ["--heapsnapshot-signal", { type: kValue }],
  ["--heapsnapshot-near-heap-limit", { type: kValue }],
  ["--http-parser", { type: kNoOp }],
  ["--insecure-http-parser", { type: kBoolean }],
  ["--input-type", { type: kValue }],
  ["--experimental-specifier-resolution", { type: kNoOp }],
  ["--deprecation", { type: kBoolean }],
  ["--force-async-hooks-checks", { type: kBoolean }],
  ["--force-node-api-uncaught-exceptions-policy", { type: kBoolean }],
  ["--addons", { type: kBoolean }],
  ["--global-search-paths", { type: kBoolean }],
  ["--warnings", { type: kBoolean }],
  ["--disable-warning", { type: kValue }],
  ["--force-context-aware", { type: kBoolean }],
  ["--pending-deprecation", { type: kBoolean }],
  ["--preserve-symlinks", { type: kBoolean }],
  ["--preserve-symlinks-main", { type: kBoolean }],
  ["--prof", { type: kV8Option }],
  ["--prof-process", { type: kBoolean }],
  ["--cpu-prof", { type: kBoolean }],
  ["--cpu-prof-name", { type: kValue }],
  ["--cpu-prof-interval", { type: kValue }],
  ["--cpu-prof-dir", { type: kValue }],
  ["--experimental-network-inspection", { type: kBoolean }],
  ["--experimental-worker-inspection", { type: kBoolean }],
  ["--heap-prof", { type: kBoolean }],
  ["--heap-prof-name", { type: kValue }],
  ["--heap-prof-dir", { type: kValue }],
  ["--heap-prof-interval", { type: kValue }],
  ["--max-http-header-size", { type: kValue }],
  ["--redirect-warnings", { type: kValue }],
  ["--env-file", { type: kValue }],
  ["--env-file-if-exists", { type: kValue }],
  ["--config-file", { type: kValue }],
  ["--experimental-config-file", { type: kValue }],
  ["--experimental-default-config-file", { type: kBoolean }],
  ["--test", { type: kBoolean }],
  ["--test-concurrency", { type: kValue }],
  ["--test-force-exit", { type: kBoolean }],
  ["--test-timeout", { type: kValue }],
  ["--test-update-snapshots", { type: kBoolean }],
  ["--experimental-test-coverage", { type: kBoolean }],
  ["--test-coverage-branches", { type: kValue }],
  ["--test-coverage-functions", { type: kValue }],
  ["--test-coverage-lines", { type: kValue }],
  ["--test-isolation", { type: kValue }],
  ["--experimental-test-module-mocks", { type: kBoolean }],
  ["--experimental-test-snapshots", { type: kNoOp }],
  ["--test-name-pattern", { type: kValue }],
  ["--test-reporter", { type: kValue }],
  ["--test-reporter-destination", { type: kValue }],
  ["--test-only", { type: kBoolean }],
  ["--test-randomize", { type: kBoolean }],
  ["--test-random-seed", { type: kValue }],
  ["--test-shard", { type: kValue }],
  ["--test-skip-pattern", { type: kValue }],
  ["--test-coverage-include", { type: kValue }],
  ["--test-coverage-exclude", { type: kValue }],
  ["--test-global-setup", { type: kValue }],
  ["--experimental-test-tag-filter", { type: kValue }],
  ["--test-rerun-failures", { type: kValue }],
  ["--test-udp-no-try-send", { type: kBoolean }],
  ["--throw-deprecation", { type: kBoolean }],
  ["--trace-deprecation", { type: kBoolean }],
  ["--trace-exit", { type: kBoolean }],
  ["--trace-sync-io", { type: kBoolean }],
  ["--trace-tls", { type: kBoolean }],
  ["--trace-uncaught", { type: kBoolean }],
  ["--trace-warnings", { type: kBoolean }],
  ["--trace-promises", { type: kBoolean }],
  ["--trace-env", { type: kBoolean }],
  ["--trace-env-js-stack", { type: kBoolean }],
  ["--trace-env-native-stack", { type: kBoolean }],
  ["--trace-require-module", { type: kValue }],
  ["--extra-info-on-fatal-exception", { type: kBoolean }],
  ["--unhandled-rejections", { type: kValue }],
  ["--verify-base-objects", { type: kBoolean }],
  ["--watch", { type: kBoolean }],
  ["--watch-path", { type: kValue }],
  ["--watch-kill-signal", { type: kValue }],
  ["--watch-preserve-output", { type: kBoolean }],
  ["--check", { type: kBoolean }],
  ["--eval", { type: kValue }],
  ["--print", { type: kBoolean }],
  ["--require", { type: kValue }],
  ["--import", { type: kValue }],
  ["--experimental-strip-types", { type: kBoolean }],
  ["--experimental-transform-types", { type: kBoolean }],
  ["--interactive", { type: kBoolean }],
  ["--napi-modules", { type: kNoOp }],
  ["--tls-keylog", { type: kValue }],
  ["--tls-min-v1.0", { type: kBoolean }],
  ["--tls-min-v1.1", { type: kBoolean }],
  ["--tls-min-v1.2", { type: kBoolean }],
  ["--tls-min-v1.3", { type: kBoolean }],
  ["--tls-max-v1.2", { type: kBoolean }],
  ["--tls-max-v1.3", { type: kBoolean }],
  ["--report-exclude-env", { type: kBoolean }],
  ["--report-exclude-network", { type: kBoolean }],
  ["--track-heap-objects", { type: kBoolean }],
  ["--abort-on-uncaught-exception", { type: kV8Option }],
  ["--interpreted-frames-native-stack", { type: kV8Option }],
  ["--max-old-space-size", { type: kV8Option }],
  ["--max-semi-space-size", { type: kV8Option }],
  ["--perf-basic-prof", { type: kV8Option }],
  ["--perf-basic-prof-only-functions", { type: kV8Option }],
  ["--perf-prof", { type: kV8Option }],
  ["--perf-prof-unwinding-info", { type: kV8Option }],
  ["--stack-trace-limit", { type: kValue }],
  ["--disallow-code-generation-from-strings", { type: kV8Option }],
  ["--jitless", { type: kV8Option }],
  ["--report-uncaught-exception", { type: kBoolean }],
  ["--report-on-signal", { type: kBoolean }],
  ["--report-signal", { type: kValue }],
  ["--enable-etw-stack-walking", { type: kV8Option }],
  ["--experimental-top-level-await", { type: kNoOp }],
  ["--experimental-shadow-realm", { type: kBoolean }],
  ["--harmony-shadow-realm", { type: kV8Option }],
  ["--build-snapshot", { type: kBoolean }],
  ["--build-snapshot-config", { type: kValue }],
  ["--title", { type: kValue }],
  ["--trace-event-categories", { type: kValue }],
  ["--trace-event-file-pattern", { type: kValue }],
  ["--v8-pool-size", { type: kValue }],
  ["--zero-fill-buffers", { type: kBoolean }],
  ["--debug-arraybuffer-allocations", { type: kBoolean }],
  ["--disable-proto", { type: kValue }],
  ["--node-snapshot", { type: kBoolean }],
  ["--snapshot-blob", { type: kValue }],
  ["--security-revert", { type: kValue }],
  ["--completion-bash", { type: kBoolean }],
  ["--help", { type: kBoolean }],
  ["--version", { type: kBoolean }],
  ["--v8-options", { type: kBoolean }],
  ["--report-compact", { type: kBoolean }],
  ["--report-dir", { type: kValue }],
  ["--report-filename", { type: kValue }],
  ["--report-on-fatalerror", { type: kBoolean }],
  ["--icu-data-dir", { type: kValue }],
  ["--openssl-config", { type: kValue }],
  ["--tls-cipher-list", { type: kValue }],
  ["--use-openssl-ca", { type: kBoolean }],
  ["--use-system-ca", { type: kBoolean }],
  ["--use-bundled-ca", { type: kBoolean }],
  ["--enable-fips", { type: kBoolean }],
  ["--force-fips", { type: kBoolean }],
  ["--secure-heap", { type: kValue }],
  ["--secure-heap-min", { type: kValue }],
  ["--openssl-legacy-provider", { type: kBoolean }],
  ["--openssl-shared-config", { type: kBoolean }],
  ["--use-largepages", { type: kValue }],
  ["--trace-sigint", { type: kBoolean }],
  ["--use-env-proxy", { type: kBoolean }],
  ["--node-memory-debug", { type: kNoOp }],
  ["--experimental-sea-config", { type: kValue }],
  ["--build-sea", { type: kValue }],
  ["--run", { type: kValue }],
  ["--disable-wasm-trap-handler", { type: kBoolean }],
]);

const kCLIAliases = new SafeMap([
  ["--experimental-permission", ["--permission"]],
  ["--debug-port", ["--inspect-port"]],
  ["--inspect=", ["--inspect-port", "--inspect"]],
  ["--debug=", ["--debug"]],
  ["--debug-brk=", ["--debug-brk"]],
  ["--inspect-brk=", ["--inspect-port", "--inspect-brk"]],
  ["--inspect-brk-node=", ["--inspect-port", "--inspect-brk-node"]],
  ["--inspect-wait=", ["--inspect-port", "--inspect-wait"]],
  ["-C", ["--conditions"]],
  ["--loader", ["--experimental-loader"]],
  ["--enable-network-family-autoselection", ["--network-family-autoselection"]],
  [
    "--es-module-specifier-resolution",
    ["--experimental-specifier-resolution"],
  ],
  ["--prof-process", ["--prof-process", "--"]],
  ["--experimental-test-isolation", ["--test-isolation"]],
  ["-c", ["--check"]],
  ["-e", ["--eval"]],
  ["--print <arg>", ["-pe"]],
  ["-pe", ["--print", "--eval"]],
  ["-p", ["--print"]],
  ["-r", ["--require"]],
  ["-i", ["--interactive"]],
  ["--security-reverts", ["--security-revert"]],
  ["-h", ["--help"]],
  ["-v", ["--version"]],
  ["--report-directory", ["--report-dir"]],
  [
    "--trace-events-enabled",
    ["--trace-event-categories", "v8,node,node.async_hooks"],
  ],
]);

const debugRegex = new SafeRegExp(
  /Debugger listening on ws:\/\/\[?(.+?)\]?:(\d+)\//,
);
const kUnderscoreRegex = new SafeRegExp(/_/g);

async function portIsFree(host, port, timeout = 3000) {
  if (port === 0) return; // Binding to a random port.

  const retryDelay = 150;
  const ac = new AbortController();
  const { signal } = ac;

  const timer = setTimeout(() => ac.abort(), timeout);
  timer.unref();

  const asyncIterator = pSetInterval(retryDelay);
  try {
    while (true) {
      await asyncIterator.next();
      if (signal.aborted) {
        throw new ERR_DEBUGGER_STARTUP_ERROR(
          `Timeout (${timeout}) waiting for ${host}:${port} to be free`,
        );
      }
      const error = await new Promise((resolve) => {
        const socket = net.connect(port, host);
        socket.on("error", resolve);
        socket.on("connect", () => {
          socket.end();
          resolve();
        });
      });
      if (error?.code === "ECONNREFUSED") {
        return;
      }
    }
  } finally {
    clearTimeout(timer);
    await asyncIterator.return();
  }
}

function ensureTrailingNewline(text) {
  return StringPrototypeEndsWith(text, "\n") ? text : `${text}\n`;
}

// Mirror OptionsParser::Parse() far enough to find the child script. Options
// before it must not undo the inspector setup added by launchChildProcess().
function validateChildArgs(childArgs) {
  const options = kCLIOptions;
  const aliases = kCLIAliases;
  const syntheticArgs = [];
  let breakFirstLine = true;
  let childArgIndex = 0;
  let inspectorEnabled = true;

  function peekArg() {
    return syntheticArgs.length > 0
      ? syntheticArgs[syntheticArgs.length - 1]
      : childArgs[childArgIndex];
  }

  function shiftArg() {
    return syntheticArgs.length > 0
      ? ArrayPrototypePop(syntheticArgs)
      : childArgs[childArgIndex++];
  }

  while (true) {
    const nextArg = peekArg();
    if (nextArg === undefined || nextArg.length <= 1 || nextArg[0] !== "-") {
      break;
    }

    const isSynthetic = syntheticArgs.length > 0;
    const arg = shiftArg();
    if (arg === "--") {
      break;
    }
    if (
      !isSynthetic &&
      (arg === "--config-file" ||
        arg === "--experimental-config-file" ||
        arg === "--experimental-default-config-file")
    ) {
      // ConfigReader rewrites these to an inline default path before parsing.
      continue;
    }
    if (
      !isSynthetic &&
      StringPrototypeStartsWith(
        arg,
        "--experimental-default-config-file=",
      )
    ) {
      // ConfigReader rejects this form before parsing the remaining options.
      return;
    }

    const equalsIndex = arg[1] === "-" ? StringPrototypeIndexOf(arg, "=") : -1;
    let name = equalsIndex === -1
      ? arg
      : StringPrototypeSlice(arg, 0, equalsIndex);
    if (name.length > 2) {
      name = `${StringPrototypeSlice(name, 0, 2)}${
        RegExpPrototypeSymbolReplace(
          kUnderscoreRegex,
          StringPrototypeSlice(name, 2),
          "-",
        )
      }`;
    }

    let isNegation = false;
    if (StringPrototypeStartsWith(name, "--no-")) {
      name = `--${StringPrototypeSlice(name, 5)}`;
      isNegation = true;
    }

    while (true) {
      let expansion = MapPrototypeGet(aliases, name);
      if (expansion === undefined && equalsIndex !== -1) {
        expansion = MapPrototypeGet(aliases, `${name}=`);
      }
      const aliasArg = peekArg();
      if (
        expansion === undefined &&
        aliasArg !== undefined &&
        aliasArg.length > 0 &&
        aliasArg[0] !== "-"
      ) {
        expansion = MapPrototypeGet(aliases, `${name} <arg>`);
      }
      if (expansion === undefined) {
        break;
      }

      const previousName = name;
      // process.allowedNodeEnvironmentFlags may remove a self-recursive
      // first entry from the cached alias metadata. Preserve the native
      // parser's synthetic option terminator in that case.
      if (expansion[0] === "--") {
        for (let i = expansion.length - 1; i >= 0; i--) {
          ArrayPrototypePush(syntheticArgs, expansion[i]);
        }
        break;
      }
      name = expansion[0];
      for (let i = expansion.length - 1; i > 0; i--) {
        ArrayPrototypePush(syntheticArgs, expansion[i]);
      }
      if (name === previousName) {
        break;
      }
    }

    const info = MapPrototypeGet(options, name);
    if (info === undefined) {
      continue;
    }
    if (isNegation && info.type !== kBoolean && info.type !== kV8Option) {
      return;
    }
    if (
      info.type === kBoolean || info.type === kNoOp || info.type === kV8Option
    ) {
      if (name === "--inspect") {
        inspectorEnabled = !isNegation;
      } else if (name === "--inspect-brk") {
        breakFirstLine = !isNegation;
        if (!isNegation) {
          inspectorEnabled = true;
        }
      } else if (
        !isNegation &&
        (name === "--inspect-wait" || name === "--inspect-brk-node")
      ) {
        inspectorEnabled = true;
      }
      continue;
    }

    if (equalsIndex !== -1) {
      if (equalsIndex === arg.length - 1) {
        return;
      }
      continue;
    }

    const value = peekArg();
    if (value === undefined || (value.length > 0 && value[0] === "-")) {
      return;
    }
    shiftArg();
  }

  if (!inspectorEnabled) {
    throw new ERR_DEBUGGER_STARTUP_ERROR(
      "--no-inspect is incompatible with node inspect before the child script",
    );
  }
  if (!breakFirstLine) {
    throw new ERR_DEBUGGER_STARTUP_ERROR(
      "--no-inspect-brk is incompatible with node inspect before the child script",
    );
  }
}

async function waitForDebugger(
  client,
  callMethod = (method) => client.callMethod(method),
) {
  const {
    promise: waitingPromise,
    resolve: resolveWaiting,
  } = PromiseWithResolvers();
  const {
    promise: closedPromise,
    reject: rejectClosed,
  } = PromiseWithResolvers();
  const onWaiting = () => resolveWaiting();
  const onClose = () => {
    rejectClosed(
      new ERR_DEBUGGER_ERROR(
        "Debugger session ended while waiting for target startup",
      ),
    );
  };

  // The inspector can accept a connection before the target reaches its
  // startup wait. Enabling NodeRuntime makes that state observable whether
  // the target was already waiting or starts waiting later.
  client.once("NodeRuntime.waitingForDebugger", onWaiting);
  client.once("close", onClose);
  try {
    await SafePromiseRace([
      callMethod("NodeRuntime.enable"),
      closedPromise,
    ]);
    await SafePromiseRace([
      waitingPromise,
      closedPromise,
    ]);
    await SafePromiseRace([
      callMethod("NodeRuntime.disable"),
      closedPromise,
    ]);
  } finally {
    client.removeListener("NodeRuntime.waitingForDebugger", onWaiting);
    client.removeListener("close", onClose);
  }
}

function writeInspectUsageAndExit(invokedAs, message, exitCode) {
  const proc = lazyProcess().default;
  const code = exitCode ?? (message ? kInvalidCommandLineArgument : 0);
  const out = code === 0 ? proc.stdout : proc.stderr;
  if (message) {
    out.write(`${message}\n`);
  }
  out.write(`Usage: ${invokedAs} [--port=<port>] [<node-option> ...]
                      [<script> [<script-args>] | <host>:<port> | -p <pid>]
       ${invokedAs} --probe <file>:<line>[:<col>] --expr <expr> [--cond <expr>] [--max-hit <n>]
                      [--probe <file>:<line>[:<col>] --expr <expr> [--cond <expr>] [--max-hit <n>] ...]
                      [--json] [--preview] [--timeout=<ms>] [--port=<port>]
                      [--] [<node-option> ...] <script> [<script-args> ...]

Interactive mode: Starts a live debugging session.

Example:
  $ node inspect script.js

Options:
  --port=<port>         Inspector port for the debuggee (default: 9229)
  <script>              The script to launch and debug.
  <host>:<port>         Remote debugger to connect to.
  -p <pid>              Attach to a running Node.js process by PID

Semantics:
* If neither a script nor a host:port nor -p is provided, node inspect starts
  the REPL.

Non-interactive probe mode: Evaluates expressions whenever execution reaches
specified source locations and prints all the evaluation results to stdout.

Example:
  $ node inspect --probe app.js:10 --expr "user"
                 --probe src/utils.js:5:15 --expr "config.options"
                 --json --preview -- --no-warnings app.js --arg-for-app=foo

Options:
  --probe <file>:<line>[:<col>]
                    Source location of the probe. <file> is matched as a
                    path suffix of every loaded script URL, anchored on
                    a path separator. <line> and the optional <col> are
                    1-based. If <col> is omitted, the probe binds to
                    the first executable column on the line. This option
                    must be immediately followed by a pairing --expr.
  --expr <expr>     Expression to evaluate in the lexical scope of the
                    preceding --probe each time execution reaches it.
                    Avoid probing let/const-bound variables at their
                    declaration site or a ReferenceError may be thrown.
  --cond <expr>     Optional condition for the probe location. The probe only
                    records a hit when <expr> is truthy at the location. A
                    condition that throws is treated as false.
  --max-hit <n>     Per-probe limit on evaluated hits. When not specified,
                    there's no hit limit. When any probe reaches its hit LIMIT,
                    the probing process will detach and report the results.
                    The probed process will continue to run.
  --json            Output JSON if specified, otherwise human-readable text.
  --preview         Include V8 object previews in JSON output.
  --timeout <ms>    Global session timeout (default: 30000).
  --port <port>     Inspector port for the debuggee (default: 0 = random).

Semantics:
* Multiple --probe/--expr pairs are allowed. Same-location --probes share
  a pause and scope, their --exprs are evaluated in command-line order.
* --max-hit scopes to one --probe/--expr pair, so same-location pairs may set
  different limits. --cond scopes to the location, probes sharing a location
  must all share one condition (or none).
* --probe utils.js:<line>[:<col>] matches every loaded utils.js. Pass a
  fuller path e.g. src/utils.js to narrow the match.
* Use -- before any Node.js flags intended for the child process.
* Target errors are surfaced in the report as a terminal 'error' event.
  The probing process exits 0 unless it encounters an error itself.

See https://nodejs.org/api/debugger.html for details, including the
probe output schema.
`);
  proc.exit(code);
}

async function launchChildProcess(
  childArgs,
  inspectHost,
  inspectPort,
  childOutput,
  options = { __proto__: null },
) {
  validateChildArgs(childArgs);

  if (!options.skipPortPreflight) {
    await portIsFree(inspectHost, inspectPort);
  }

  const args = [`--inspect-brk=${inspectPort}`];
  ArrayPrototypePushApply(args, childArgs);

  const proc = lazyProcess().default;
  const child = spawn(proc.execPath, args);
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  child.stdout.on("data", (chunk) => childOutput(chunk, "stdout"));
  child.stderr.on("data", (chunk) => childOutput(chunk, "stderr"));

  let stderrOutput = "";
  return new Promise((resolve, reject) => {
    function rejectLaunch(message) {
      reject(
        new ERR_DEBUGGER_STARTUP_ERROR(message, { childStderr: stderrOutput }),
      );
    }

    function onExit(code, signal) {
      const suffix = signal !== null ? ` (${signal})` : ` (code ${code})`;
      rejectLaunch(`Target exited before the inspector was ready${suffix}`);
    }

    function onError(error) {
      rejectLaunch(error.message);
    }

    function onStderr(text) {
      stderrOutput += text;
      const debug = RegExpPrototypeExec(debugRegex, stderrOutput);
      if (debug) {
        child.stderr.removeListener("data", onStderr);
        child.removeListener("exit", onExit);
        child.removeListener("error", onError);
        resolve([child, Number(debug[2]), debug[1]]);
      }
    }

    child.once("exit", onExit);
    child.once("error", onError);
    child.stderr.on("data", onStderr);
  });
}

return {
  ERR_DEBUGGER_ERROR,
  ERR_DEBUGGER_STARTUP_ERROR,
  kGenericUserError,
  kInvalidCommandLineArgument,
  kNoFailure,
  ensureTrailingNewline,
  launchChildProcess,
  waitForDebugger,
  writeInspectUsageAndExit,
};
})();
