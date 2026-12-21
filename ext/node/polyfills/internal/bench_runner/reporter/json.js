// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/internal/bench_runner/reporter/json.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;

const {
  ArrayIsArray,
  ArrayPrototypePush,
  JSONStringify,
  ObjectKeys,
  SafeWeakSet,
  String,
} = primordials;

const { isError } = core.loadExtScript("ext:deno_node/internal/util.mjs");

function toJSONValue(value, seen) {
  if (typeof value === "bigint") return String(value);
  if (value === null || typeof value !== "object") return value;
  if (seen.has(value)) return "[Circular]";
  seen.add(value);

  if (isError(value)) {
    const result = {
      __proto__: null,
      name: value.name,
      message: value.message,
      stack: value.stack,
      code: value.code,
    };
    if (value.cause !== undefined) {
      result.cause = toJSONValue(value.cause, seen);
    }
    if (value.errors !== undefined) {
      result.errors = toJSONValue(value.errors, seen);
    }
    return result;
  }

  if (ArrayIsArray(value)) {
    const result = [];
    for (let i = 0; i < value.length; i++) {
      ArrayPrototypePush(result, toJSONValue(value[i], seen));
    }
    return result;
  }

  const result = { __proto__: null };
  const keys = ObjectKeys(value);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    result[key] = toJSONValue(value[key], seen);
  }
  return result;
}

function stringify(record) {
  return JSONStringify(
    record === undefined ? null : toJSONValue(record, new SafeWeakSet()),
  );
}

async function* jsonReporter(source) {
  for await (const record of source) {
    yield `${stringify(record)}\n`;
  }
}

return {
  default: jsonReporter,
  jsonReporter,
};
})();
