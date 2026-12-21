// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/bench/reporters.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;

const {
  ObjectDefineProperties,
  ReflectConstruct,
} = primordials;

const { emitExperimentalWarning } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);

let json;
let specFn;

emitExperimentalWarning("Benchmarks");

function getJson() {
  json ??= core.loadExtScript(
    "ext:deno_node/internal/bench_runner/reporter/json.js",
  ).default;
  return json;
}

function spec() {
  specFn ??= core.loadExtScript(
    "ext:deno_node/internal/bench_runner/reporter/spec.js",
  ).default;
  return ReflectConstruct(specFn, arguments);
}

const defaultExport = ObjectDefineProperties({ __proto__: null }, {
  __proto__: null,
  json: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get: getJson,
  },
  spec: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    value: spec,
  },
});

const moduleExports = ObjectDefineProperties(
  { __proto__: null, default: defaultExport },
  {
    __proto__: null,
    json: {
      __proto__: null,
      configurable: true,
      enumerable: true,
      get: getJson,
    },
    spec: {
      __proto__: null,
      configurable: true,
      enumerable: true,
      value: spec,
    },
  },
);

return moduleExports;
})();
