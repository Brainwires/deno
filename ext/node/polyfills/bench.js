// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/bench.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const { op_get_env_no_permission_check } = core.ops;

const {
  ArrayIsArray,
  ArrayPrototypeSplice,
  ObjectAssign,
  ObjectDefineProperty,
  SafeArrayIterator,
  SymbolFor,
} = primordials;

const { emitExperimentalWarning } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
const {
  after,
  afterEach,
  before,
  beforeEach,
  bench,
  suite,
} = core.loadExtScript("ext:deno_node/internal/bench_runner/harness.js");
const {
  createRunner,
  run,
  runFile,
} = core.loadExtScript("ext:deno_node/internal/bench_runner/runner.js");

const benchContext = op_get_env_no_permission_check
  ? op_get_env_no_permission_check("NODE_BENCH_CONTEXT")
  : undefined;
if (
  benchContext !== "child" ||
  typeof globalThis.process?.send !== "function"
) {
  emitExperimentalWarning("Benchmarks");
}

ObjectAssign(bench, {
  after,
  afterEach,
  before,
  beforeEach,
  bench,
  createRunner,
  describe: suite,
  run,
  runFile,
  suite,
});

// Internal entry points for isolated child execution (`runFile`) and CLI
// `--bench` integration; non-enumerable and symbol-keyed (not a public API).
function applyBenchExecArgv(config) {
  if (config && ArrayIsArray(config.execArgv)) {
    const execArgv = globalThis.process.execArgv;
    if (ArrayIsArray(execArgv)) {
      ArrayPrototypeSplice(
        execArgv,
        0,
        execArgv.length,
        ...new SafeArrayIterator(config.execArgv),
      );
    }
  }
}
ObjectDefineProperty(bench, SymbolFor("denext.nodeBenchChild"), {
  __proto__: null,
  async value(config) {
    applyBenchExecArgv(config);
    const summary = await core.loadExtScript(
      "ext:deno_node/internal/bench_runner/cli.js",
    ).runChildProcess(config);
    if (summary && summary.success === false) {
      globalThis.process.exitCode = 1;
    }
    return summary;
  },
});
ObjectDefineProperty(bench, SymbolFor("denext.nodeBenchCli"), {
  __proto__: null,
  async value(patterns, config) {
    applyBenchExecArgv(config);
    const summary = await core.loadExtScript(
      "ext:deno_node/internal/bench_runner/cli.js",
    ).run(patterns);
    if (summary && summary.success === false) {
      globalThis.process.exitCode = 1;
    }
    return summary;
  },
});

return {
  after,
  afterEach,
  before,
  beforeEach,
  bench,
  createRunner,
  describe: suite,
  run,
  runFile,
  suite,
  default: bench,
};
})();
