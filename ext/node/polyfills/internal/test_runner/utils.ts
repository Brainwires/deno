// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  MathImul,
  RegExp,
  RegExpPrototypeExec,
  SafeRegExp,
} = primordials;

const { ERR_INVALID_ARG_VALUE } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);

const kRegExpPattern = new SafeRegExp(/^\/(.*)\/([a-z]*)$/);
const kMaxRandomSeed = 0xFFFF_FFFF;

function createSeededGenerator(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6D2B79F5) | 0;
    let value = MathImul(state ^ (state >>> 15), 1 | state);
    value ^= value + MathImul(value ^ (value >>> 7), 61 | value);
    return ((value ^ (value >>> 14)) >>> 0) / 4_294_967_296;
  };
}

function convertStringToRegExp(str, name) {
  const match = RegExpPrototypeExec(kRegExpPattern, str);
  const pattern = match?.[1] ?? str;
  const flags = match?.[2] || "";

  try {
    // deno-lint-ignore deno-internal/prefer-primordials -- user-supplied RegExp
    return new RegExp(pattern, flags);
  } catch (err) {
    const msg = err?.message;
    throw new ERR_INVALID_ARG_VALUE(
      name,
      str,
      `is an invalid regular expression.${msg ? ` ${msg}` : ""}`,
    );
  }
}

function getCoverageReport(pad, summary, symbol, color, useColors) {
  const coverage = core.loadExtScript(
    "ext:deno_node/internal/test/coverage.ts",
  );
  return coverage.getCoverageReport(pad, summary, symbol, color, useColors);
}

const defaultExport = {
  __proto__: null,
  convertStringToRegExp,
  createSeededGenerator,
  getCoverageReport,
  kMaxRandomSeed,
};

return {
  convertStringToRegExp,
  createSeededGenerator,
  getCoverageReport,
  kMaxRandomSeed,
  default: defaultExport,
};
})();
