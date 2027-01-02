// Copyright 2018-2026 the Deno authors. MIT license.
(function () {
const { core, primordials } = __bootstrap;
const { op_get_env_no_permission_check } = core.ops;
const {
  SafeMap,
  ArrayIsArray,
  ArrayPrototypePush,
  ArrayPrototypeConcat,
  ArrayPrototypeSlice,
  SafeRegExp,
  StringPrototypeIndexOf,
  StringPrototypeReplace,
  StringPrototypeSlice,
  StringPrototypeStartsWith,
} = primordials;

const kUnderscoreRegex = new SafeRegExp(/_/g);

// This module ports:
// - https://github.com/nodejs/node/blob/master/src/node_options-inl.h
// - https://github.com/nodejs/node/blob/master/src/node_options.cc
// - https://github.com/nodejs/node/blob/master/src/node_options.h

// Quote-aware tokenizer for NODE_OPTIONS. Node.js uses a shell-like parser
// that respects single and double quotes, so `--title="hello world"` is a
// single token whose value is `hello world`, not two tokens.
// denext: inside double quotes a backslash escapes the next character, as in
// Node's `ParseNodeOptionsEnvVar` (and the CLI's parser), so a quoted value
// holding `"` can't end the quote early and add tokens.
function splitNodeOptions(input: string): string[] {
  const args: string[] = [];
  let current = "";
  let inDouble = false;
  let inSingle = false;

  for (let i = 0; i < input.length; i++) {
    const ch = input[i];
    if (ch === "\\" && inDouble && i + 1 < input.length) {
      i++;
      current += input[i];
    } else if (ch === '"' && !inSingle) {
      inDouble = !inDouble;
    } else if (ch === "'" && !inDouble) {
      inSingle = !inSingle;
    } else if (
      (ch === " " || ch === "\t" || ch === "\n" || ch === "\r") && !inDouble &&
      !inSingle
    ) {
      if (current.length > 0) {
        ArrayPrototypePush(args, current);
        current = "";
      }
    } else {
      current += ch;
    }
  }
  if (current.length > 0) {
    ArrayPrototypePush(args, current);
  }
  return args;
}

/** Gets the all options for Node.js
 * This function is expensive to execute. `getOptionValue` in `internal/options.ts`
 * should be used instead to get a specific option. */
type OptionValue = { value: string | boolean | string[] };

let optionsMap: Map<string, OptionValue> | undefined;
let execArgvOptionsMap: Map<string, OptionValue> | undefined;
let execArgvSnapshot: string[] | undefined;

function setOptionSourceExecArgv(execArgv: string[]) {
  execArgvSnapshot = ArrayPrototypeSlice(execArgv);
  optionsMap = undefined;
  execArgvOptionsMap = undefined;
}

function createDefaultOptions() {
  return new SafeMap<string, OptionValue>([
    ["--warnings", { value: true }],
    ["--deprecation", { value: true }],
    ["--throw-deprecation", { value: false }],
    ["--trace-deprecation", { value: false }],
    ["--trace-warnings", { value: false }],
    ["--pending-deprecation", { value: false }],
    ["--expose-internals", { value: false }],
    ["--title", { value: "" }],
    ["--redirect-warnings", { value: "" }],
    ["--disable-warning", { value: [] }],
    ["--allow-fs-read", { value: [] }],
    ["--allow-fs-write", { value: [] }],
    ["--allow-fs-vfs", { value: false }],
    ["--allow-openssl-store", { value: false }],
    ["--allow-ffi", { value: false }],
    ["--permission-audit", { value: false }],
    ["--input-type", { value: "" }],
    ["--unhandled-rejections", { value: "" }],
    ["--experimental-require-module", { value: true }],
    ["--no-experimental-require-module", { value: false }],
  ]);
}

function normalizeFlagToken(arg: string): string {
  if (!StringPrototypeStartsWith(arg, "--")) return arg;
  const eq = StringPrototypeIndexOf(arg, "=");
  if (eq === -1) {
    return StringPrototypeReplace(arg, kUnderscoreRegex, "-");
  }
  const head = StringPrototypeSlice(arg, 0, eq);
  return StringPrototypeReplace(head, kUnderscoreRegex, "-") +
    StringPrototypeSlice(arg, eq);
}

function isValueFlag(name: string): boolean {
  switch (name) {
    case "--title":
    case "--tls-cipher-list":
    case "--tls-keylog":
    case "--max-http-header-size":
    case "--redirect-warnings":
    case "--disable-warning":
    case "--allow-fs-read":
    case "--allow-fs-write":
    case "--report-dir":
    case "--report-directory":
    case "--report-filename":
    case "--report-signal":
    case "--heapsnapshot-signal":
    case "--heapsnapshot-near-heap-limit":
    case "--trace-event-file-pattern":
    case "--diagnostic-dir":
    case "--dns-result-order":
    case "--bench-isolation":
    case "--bench-name-pattern":
    case "--bench-samples":
    case "--bench-warmup":
    case "--bench-reporter":
    case "--bench-reporter-destination":
    case "--import":
    case "--input-type":
    case "--unhandled-rejections":
      return true;
    default:
      return false;
  }
}

function pushListOption(
  options: Map<string, OptionValue>,
  key: string,
  val: string,
) {
  const existing = options.get(key);
  const arr = (existing && ArrayIsArray(existing.value)) ? existing.value : [];
  ArrayPrototypePush(arr, val);
  options.set(key, { value: arr });
}

function parseOption(options: Map<string, OptionValue>, rawArg: string) {
  const arg = normalizeFlagToken(rawArg);
  if (StringPrototypeStartsWith(arg, "--title=")) {
    options.set("--title", { value: StringPrototypeSlice(arg, 8) });
    return;
  }
  if (StringPrototypeStartsWith(arg, "--tls-cipher-list=")) {
    options.set("--tls-cipher-list", {
      value: StringPrototypeSlice(arg, "--tls-cipher-list=".length),
    });
    return;
  }
  if (StringPrototypeStartsWith(arg, "--tls-keylog=")) {
    options.set("--tls-keylog", {
      value: StringPrototypeSlice(arg, "--tls-keylog=".length),
    });
    return;
  }
  if (StringPrototypeStartsWith(arg, "--max-http-header-size=")) {
    options.set("--max-http-header-size", {
      value: StringPrototypeSlice(arg, "--max-http-header-size=".length),
    });
    return;
  }
  if (StringPrototypeStartsWith(arg, "--redirect-warnings=")) {
    options.set("--redirect-warnings", {
      value: StringPrototypeSlice(arg, "--redirect-warnings=".length),
    });
    return;
  }
  if (StringPrototypeStartsWith(arg, "--disable-warning=")) {
    pushListOption(
      options,
      "--disable-warning",
      StringPrototypeSlice(arg, "--disable-warning=".length),
    );
    return;
  }
  if (StringPrototypeStartsWith(arg, "--allow-fs-read=")) {
    pushListOption(
      options,
      "--allow-fs-read",
      StringPrototypeSlice(arg, "--allow-fs-read=".length),
    );
    return;
  }
  if (StringPrototypeStartsWith(arg, "--allow-fs-write=")) {
    pushListOption(
      options,
      "--allow-fs-write",
      StringPrototypeSlice(arg, "--allow-fs-write=".length),
    );
    return;
  }
  if (StringPrototypeStartsWith(arg, "--input-type=")) {
    options.set("--input-type", {
      value: StringPrototypeSlice(arg, "--input-type=".length),
    });
    return;
  }
  if (StringPrototypeStartsWith(arg, "--unhandled-rejections=")) {
    options.set("--unhandled-rejections", {
      value: StringPrototypeSlice(arg, "--unhandled-rejections=".length),
    });
    return;
  }
  switch (arg) {
    case "--insecure-http-parser":
      options.set("--insecure-http-parser", { value: true });
      break;
    case "--no-insecure-http-parser":
      options.set("--insecure-http-parser", { value: false });
      break;
    case "--warnings":
      options.set("--warnings", { value: true });
      break;
    case "--no-warnings":
      options.set("--warnings", { value: false });
      break;
    case "--deprecation":
      options.set("--deprecation", { value: true });
      break;
    case "--no-deprecation":
      options.set("--deprecation", { value: false });
      break;
    case "--throw-deprecation":
      options.set("--throw-deprecation", { value: true });
      break;
    case "--no-throw-deprecation":
      options.set("--throw-deprecation", { value: false });
      break;
    case "--trace-deprecation":
      options.set("--trace-deprecation", { value: true });
      break;
    case "--no-trace-deprecation":
      options.set("--trace-deprecation", { value: false });
      break;
    case "--trace-warnings":
      options.set("--trace-warnings", { value: true });
      break;
    case "--no-trace-warnings":
      options.set("--trace-warnings", { value: false });
      break;
    // denext: Node's permission model. The node shim maps the grants onto
    // Deno's flags and passes these along for `process.permission`.
    case "--permission":
    case "--experimental-permission":
    case "--permission-audit":
    case "--allow-worker":
    case "--allow-wasi":
    case "--allow-inspector":
    case "--allow-child-process":
    case "--allow-addons":
    case "--allow-net":
    case "--allow-ffi":
    case "--allow-fs-vfs":
    case "--allow-openssl-store":
    case "--experimental-ffi":
      options.set(arg, { value: true });
      break;
    case "--no-permission":
      options.set("--permission", { value: false });
      options.set("--experimental-permission", { value: false });
      break;
    case "--no-permission-audit":
      options.set("--permission-audit", { value: false });
      break;
    case "--no-allow-worker":
      options.set("--allow-worker", { value: false });
      break;
    case "--no-allow-wasi":
      options.set("--allow-wasi", { value: false });
      break;
    case "--no-allow-inspector":
      options.set("--allow-inspector", { value: false });
      break;
    case "--no-allow-child-process":
      options.set("--allow-child-process", { value: false });
      break;
    case "--no-allow-addons":
      options.set("--allow-addons", { value: false });
      break;
    case "--no-allow-net":
      options.set("--allow-net", { value: false });
      break;
    case "--no-allow-ffi":
      options.set("--allow-ffi", { value: false });
      break;
    case "--no-allow-fs-vfs":
      options.set("--allow-fs-vfs", { value: false });
      break;
    case "--no-allow-openssl-store":
      options.set("--allow-openssl-store", { value: false });
      break;
    case "--no-experimental-ffi":
      options.set("--experimental-ffi", { value: false });
      break;
    case "--experimental-bench":
    case "--bench":
      options.set(arg, { value: true });
      break;
    case "--no-experimental-bench":
      options.set("--experimental-bench", { value: false });
      break;
    case "--no-bench":
      options.set("--bench", { value: false });
      break;
    case "--experimental-require-module":
      options.set("--experimental-require-module", { value: true });
      options.set("--no-experimental-require-module", { value: false });
      break;
    case "--no-experimental-require-module":
      options.set("--experimental-require-module", { value: false });
      options.set("--no-experimental-require-module", { value: true });
      break;
    case "--pending-deprecation":
      options.set("--pending-deprecation", { value: true });
      break;
    case "--no-pending-deprecation":
      options.set("--pending-deprecation", { value: false });
      break;
    case "--expose-internals":
      options.set("--expose-internals", { value: true });
      break;
    case "--tls-min-v1.0":
    case "--tls-min-v1.1":
    case "--tls-min-v1.2":
    case "--tls-min-v1.3":
    case "--tls-max-v1.2":
    case "--tls-max-v1.3":
    case "--use-bundled-ca":
    case "--use-openssl-ca":
    case "--use-system-ca":
      options.set(arg, { value: true });
      break;
    case "--no-tls-min-v1.0":
      options.set("--tls-min-v1.0", { value: false });
      break;
    case "--no-tls-min-v1.1":
      options.set("--tls-min-v1.1", { value: false });
      break;
    case "--no-tls-min-v1.2":
      options.set("--tls-min-v1.2", { value: false });
      break;
    case "--no-tls-min-v1.3":
      options.set("--tls-min-v1.3", { value: false });
      break;
    case "--no-tls-max-v1.2":
      options.set("--tls-max-v1.2", { value: false });
      break;
    case "--no-tls-max-v1.3":
      options.set("--tls-max-v1.3", { value: false });
      break;
    case "--no-use-bundled-ca":
      options.set("--use-bundled-ca", { value: false });
      break;
    case "--no-use-openssl-ca":
      options.set("--use-openssl-ca", { value: false });
      break;
    case "--no-use-system-ca":
      options.set("--use-system-ca", { value: false });
      break;
    // denext: the diagnostic report's switches, which the node shim passes
    // in NODE_OPTIONS (see internal/process/report.ts).
    case "--report-compact":
    case "--report-exclude-env":
    case "--report-exclude-network":
    case "--report-on-fatalerror":
    case "--report-on-signal":
    case "--report-uncaught-exception":
    // denext: process.exit()'s trace (see process.ts).
    case "--trace-exit":
      options.set(arg, { value: true });
      break;
    case "--no-trace-exit":
      options.set("--trace-exit", { value: false });
      break;
    default:
      if (StringPrototypeStartsWith(arg, "--report-")) {
        const eq = StringPrototypeIndexOf(arg, "=");
        if (eq !== -1) {
          let name = StringPrototypeSlice(arg, 0, eq);
          // Node's aliases: `--report-directory` is `--report-dir`.
          if (name === "--report-directory") name = "--report-dir";
          if (
            name === "--report-dir" || name === "--report-filename" ||
            name === "--report-signal"
          ) {
            options.set(name, { value: StringPrototypeSlice(arg, eq + 1) });
            break;
          }
        }
      }
      // denext: `--heapsnapshot-signal` and `--diagnostic-dir`, which the
      // node shim passes in NODE_OPTIONS (see process.ts).
      if (StringPrototypeStartsWith(arg, "--heapsnapshot-signal=")) {
        options.set("--heapsnapshot-signal", {
          value: StringPrototypeSlice(arg, "--heapsnapshot-signal=".length),
        });
        break;
      }
      if (StringPrototypeStartsWith(arg, "--heapsnapshot-near-heap-limit=")) {
        options.set("--heapsnapshot-near-heap-limit", {
          value: StringPrototypeSlice(
            arg,
            "--heapsnapshot-near-heap-limit=".length,
          ),
        });
        break;
      }
      if (StringPrototypeStartsWith(arg, "--trace-event-file-pattern=")) {
        options.set("--trace-event-file-pattern", {
          value: StringPrototypeSlice(
            arg,
            "--trace-event-file-pattern=".length,
          ),
        });
        break;
      }
      if (StringPrototypeStartsWith(arg, "--diagnostic-dir=")) {
        options.set("--diagnostic-dir", {
          value: StringPrototypeSlice(arg, "--diagnostic-dir=".length),
        });
        break;
      }
      if (StringPrototypeStartsWith(arg, "--dns-result-order=")) {
        const value = StringPrototypeSlice(
          arg,
          "--dns-result-order=".length,
        );
        options.set("--dns-result-order", { value });
      }
      if (StringPrototypeStartsWith(arg, "--bench-isolation=")) {
        options.set("--bench-isolation", {
          value: StringPrototypeSlice(arg, "--bench-isolation=".length),
        });
      }
      if (StringPrototypeStartsWith(arg, "--bench-name-pattern=")) {
        options.set("--bench-name-pattern", {
          value: StringPrototypeSlice(arg, "--bench-name-pattern=".length),
        });
      }
      if (StringPrototypeStartsWith(arg, "--bench-samples=")) {
        options.set("--bench-samples", {
          value: StringPrototypeSlice(arg, "--bench-samples=".length),
        });
      }
      if (StringPrototypeStartsWith(arg, "--bench-warmup=")) {
        options.set("--bench-warmup", {
          value: StringPrototypeSlice(arg, "--bench-warmup=".length),
        });
      }
      if (StringPrototypeStartsWith(arg, "--bench-reporter=")) {
        const existing = options.get("--bench-reporter");
        const arr = (existing && ArrayIsArray(existing.value))
          ? existing.value
          : [];
        ArrayPrototypePush(
          arr,
          StringPrototypeSlice(arg, "--bench-reporter=".length),
        );
        options.set("--bench-reporter", { value: arr });
      }
      if (StringPrototypeStartsWith(arg, "--bench-reporter-destination=")) {
        const existing = options.get("--bench-reporter-destination");
        const arr = (existing && ArrayIsArray(existing.value))
          ? existing.value
          : [];
        ArrayPrototypePush(
          arr,
          StringPrototypeSlice(arg, "--bench-reporter-destination=".length),
        );
        options.set("--bench-reporter-destination", { value: arr });
      }
      if (StringPrototypeStartsWith(arg, "--import=")) {
        const existing = options.get("--import");
        const arr = (existing && ArrayIsArray(existing.value))
          ? existing.value
          : [];
        ArrayPrototypePush(arr, StringPrototypeSlice(arg, "--import=".length));
        options.set("--import", { value: arr });
      }
      break;
  }
}

function getExecArgv() {
  if (execArgvSnapshot) {
    return execArgvSnapshot;
  }
  // `globalThis.process` is a lazy getter that loads `node:process`. During
  // node:process's OWN cold bootstrap (when the require system is deferred
  // out of the snapshot), reading it re-enters that load and the `default`
  // export is still in the temporal dead zone -- accessing the getter throws
  // rather than yielding undefined, so `?.` doesn't help. Guard it: no exec
  // args are available pre-bootstrap anyway, so fall back to `[]`.
  try {
    return globalThis.process?.execArgv ?? [];
  } catch {
    return [];
  }
}

// denext: one NODE_OPTIONS token, quoted as Node's parser reads it
// (`"..."`, with `\` before `"` and `\`), so a value with spaces or quotes
// stays one token.
// The node shim's `node_options_token` does the same.
function quoteNodeOptionsToken(token: string): string {
  let out = '"';
  for (let i = 0; i < token.length; i++) {
    const ch = token[i];
    if (ch === '"' || ch === "\\") out += "\\";
    out += ch;
  }
  return out + '"';
}

function parseArgsIntoOptions(
  options: Map<string, OptionValue>,
  args: string[],
) {
  for (let i = 0; i < args.length; i++) {
    let arg = args[i];
    const normalized = normalizeFlagToken(arg);
    if (
      StringPrototypeIndexOf(normalized, "=") === -1 &&
      isValueFlag(normalized) &&
      i + 1 < args.length
    ) {
      arg = `${normalized}=${args[++i]}`;
    }
    parseOption(options, arg);
  }
}

function readEnvQuiet(name: string): string | undefined {
  try {
    return op_get_env_no_permission_check(name);
  } catch {
    return undefined;
  }
}

function getOptions() {
  if (optionsMap) {
    return { options: optionsMap };
  }

  const options = createDefaultOptions();
  if (readEnvQuiet("NODE_NO_WARNINGS") === "1") {
    options.set("--warnings", { value: false });
  }
  const redirectWarningsEnv = readEnvQuiet("NODE_REDIRECT_WARNINGS");
  if (redirectWarningsEnv) {
    options.set("--redirect-warnings", { value: redirectWarningsEnv });
  }
  const nodeOptions = readEnvQuiet("NODE_OPTIONS");
  const envArgs = nodeOptions ? splitNodeOptions(nodeOptions) : [];
  const execArgv = getExecArgv();
  const args = ArrayPrototypeConcat(envArgs, execArgv);
  parseArgsIntoOptions(options, args);
  optionsMap = options;
  return { options };
}

function setOptionValue(name: string, value: string | boolean | string[]) {
  const { options } = getOptions();
  options.set(name, { value });
}

function resetOptionsCache() {
  optionsMap = undefined;
  execArgvOptionsMap = undefined;
}

function getExecArgvOptions() {
  if (execArgvOptionsMap) {
    return { options: execArgvOptionsMap };
  }
  const options = new SafeMap<string, OptionValue>();
  parseArgsIntoOptions(options, getExecArgv());
  execArgvOptionsMap = options;
  return { options };
}

return {
  getExecArgvOptions,
  getOptions,
  quoteNodeOptionsToken,
  resetOptionsCache,
  setOptionSourceExecArgv,
  setOptionValue,
  splitNodeOptions,
};
})();
