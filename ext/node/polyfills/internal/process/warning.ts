// Copyright 2018-2026 the Deno authors. MIT license.
// deno-lint-ignore-file no-process-global
(function () {
const { core, primordials } = __bootstrap;
const { getOptionValue } = core.loadExtScript(
  "ext:deno_node/internal/options.ts",
);

const {
  ErrorPrototype,
  ErrorPrototypeToString,
  MathMax,
  ObjectPrototypeIsPrototypeOf,
  SafeSet,
  StringPrototypeEndsWith,
  StringPrototypeLastIndexOf,
  StringPrototypeSlice,
} = primordials;

const lazyFs = core.createLazyLoader("node:fs");

let disableWarningSet;
let warningFile;
let fd;
let traceWarningHelperShown = false;

function lazyWarningFile() {
  if (warningFile === undefined) {
    warningFile = getOptionValue("--redirect-warnings") || "";
  }
  return warningFile;
}

function closeFdOnExit() {
  try {
    if (fd !== undefined) {
      lazyFs().closeSync(fd);
    }
  } catch {
    // Continue regardless of error.
  }
}

function writeToFile(message: string) {
  const fs = lazyFs();
  if (fd === undefined) {
    try {
      fd = fs.openSync(warningFile, "a");
    } catch {
      process.stderr.write(message + "\n");
      return;
    }
    process.on("exit", closeFdOnExit);
  }
  try {
    fs.appendFileSync(fd, `${message}\n`);
  } catch {
    process.stderr.write(message + "\n");
  }
}

function onWarning(
  warning: Error & { code?: string; name?: string; detail?: string },
) {
  if (!disableWarningSet) {
    disableWarningSet = new SafeSet();
    const disableWarningValues = getOptionValue("--disable-warning");
    if (disableWarningValues) {
      for (let i = 0; i < disableWarningValues.length; i++) {
        disableWarningSet.add(disableWarningValues[i]);
      }
    }
  }
  if (
    (warning?.code && disableWarningSet.has(warning.code)) ||
    (warning?.name && disableWarningSet.has(warning.name))
  ) return;

  if (!ObjectPrototypeIsPrototypeOf(ErrorPrototype, warning)) return;

  const isDeprecation = warning.name === "DeprecationWarning";
  if (isDeprecation && process.noDeprecation) return;
  const trace = process.traceProcessWarnings ||
    (isDeprecation && process.traceDeprecation);
  let msg = `(${process.release.name}:${process.pid}) `;
  if (warning.code) {
    msg += `[${warning.code}] `;
  }
  if (trace && warning.stack) {
    msg += `${warning.stack}`;
  } else {
    msg += typeof warning.toString === "function"
      // deno-lint-ignore deno-internal/prefer-primordials
      ? `${warning.toString()}`
      : ErrorPrototypeToString(warning);
  }
  if (typeof warning.detail === "string") {
    msg += `\n${warning.detail}`;
  }
  if (!trace && !traceWarningHelperShown) {
    const flag = isDeprecation ? "--trace-deprecation" : "--trace-warnings";
    let argv0 = process.argv0 || "node";
    const slash = MathMax(
      StringPrototypeLastIndexOf(argv0, "/"),
      StringPrototypeLastIndexOf(argv0, "\\"),
    );
    if (slash !== -1) {
      argv0 = StringPrototypeSlice(argv0, slash + 1);
    }
    if (StringPrototypeEndsWith(argv0, ".exe")) {
      argv0 = StringPrototypeSlice(argv0, 0, -4);
    }
    msg += `\n(Use \`${argv0} ${flag} ...\` to show where the warning ` +
      "was created)";
    traceWarningHelperShown = true;
  }
  const file = lazyWarningFile();
  if (file) {
    writeToFile(msg);
    return;
  }
  process.stderr.write(msg + "\n");
}

return {
  onWarning,
};
})();
