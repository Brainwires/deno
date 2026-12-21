// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.
(function () {
const { core, primordials } = __bootstrap;
const {
  Date,
  DatePrototypeToUTCString,
  DatePrototypeGetMilliseconds,
  Symbol,
} = primordials;
const { validateBoolean, validateOneOf } = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);
const { ERR_INVALID_ARG_VALUE } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);

let utcCache: string | undefined;
let utcHeaderCache: string | undefined;

function utcDate() {
  if (!utcCache) cache();
  return utcCache;
}

function utcDateHeader() {
  utcHeaderCache ||= "Date: " + utcDate() + "\r\n";
  return utcHeaderCache;
}

function cache() {
  const d = new Date();
  utcCache = DatePrototypeToUTCString(d);
  core.createSystemTimer(resetCache, 1000 - DatePrototypeGetMilliseconds(d));
}

function resetCache() {
  utcCache = undefined;
  utcHeaderCache = undefined;
}

const kHttpValidationValues = ["strict", "relaxed", "insecure"];

function setHttpParserOptions(
  target: Record<string, unknown>,
  options: { insecureHTTPParser?: unknown; httpValidation?: unknown },
) {
  const insecureHTTPParser = options.insecureHTTPParser;
  if (insecureHTTPParser !== undefined) {
    validateBoolean(insecureHTTPParser, "options.insecureHTTPParser");
  }
  target.insecureHTTPParser = insecureHTTPParser;

  const httpValidation = options.httpValidation;
  if (httpValidation !== undefined) {
    validateOneOf(
      httpValidation,
      "options.httpValidation",
      kHttpValidationValues,
    );
    if (insecureHTTPParser !== undefined) {
      throw new ERR_INVALID_ARG_VALUE(
        "options.httpValidation",
        httpValidation,
        "cannot be used together with options.insecureHTTPParser",
      );
    }
  }
  target.httpValidation = httpValidation;
}

const kOutHeaders = Symbol("kOutHeaders");
const kNeedDrain = Symbol("kNeedDrain");

const _defaultExport = {
  utcDate,
  utcDateHeader,
  kOutHeaders,
  kNeedDrain,
  setHttpParserOptions,
};

return {
  utcDate,
  utcDateHeader,
  kOutHeaders,
  kNeedDrain,
  setHttpParserOptions,
  default: _defaultExport,
};
})();
