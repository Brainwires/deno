// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/internal/bench_runner/runner.js).

(function () {
"use strict";

const { core } = __bootstrap;

const { kEmptyObject } = core.loadExtScript("ext:deno_node/internal/util.mjs");
const {
  createRunner,
  runBenchmarks,
} = core.loadExtScript("ext:deno_node/internal/bench_runner/harness.js");

function run(options = kEmptyObject) {
  return runBenchmarks(options);
}

function runFile(path, options = kEmptyObject) {
  return core.loadExtScript("ext:deno_node/internal/bench_runner/cli.js")
    .runFile(path, options);
}

return {
  createRunner,
  run,
  runFile,
};
})();
