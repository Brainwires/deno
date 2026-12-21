// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

// Mirrors Node.js lib/internal/fs/watchers.js exports needed by internal
// modules and tests (kFSWatchStart, createIgnoreMatcher, validateIgnoreOption).
(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  ArrayIsArray,
  ArrayPrototypePush,
  ObjectPrototypeIsPrototypeOf,
  RegExpPrototype,
  RegExpPrototypeTest,
  SymbolFor,
} = primordials;

const { ERR_INVALID_ARG_TYPE } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const { isMacOS, isWindows } = core.loadExtScript("ext:deno_node/_util/os.ts");
const getMinimatch = core.createLazyLoader(
  "ext:deno_node/internal/minimatch.js",
);

const kFSWatchStart = SymbolFor("kFSWatchStart");
const kFSStatWatcherStart = SymbolFor("kFSStatWatcherStart");
const kFSStatWatcherAddOrCleanRef = SymbolFor("kFSStatWatcherAddOrCleanRef");

function isValidIgnoreMatcher(value) {
  return typeof value === "string" ||
    typeof value === "function" ||
    ObjectPrototypeIsPrototypeOf(RegExpPrototype, value);
}

function validateIgnoreOption(ignore, name) {
  if (ignore === undefined) return;
  if (ArrayIsArray(ignore)) {
    for (let i = 0; i < ignore.length; i++) {
      if (!isValidIgnoreMatcher(ignore[i])) {
        throw new ERR_INVALID_ARG_TYPE(
          `${name}[${i}]`,
          ["string", "RegExp", "Function"],
          ignore[i],
        );
      }
    }
    return;
  }
  if (!isValidIgnoreMatcher(ignore)) {
    throw new ERR_INVALID_ARG_TYPE(
      name,
      ["string", "RegExp", "Function", "Array"],
      ignore,
    );
  }
}

function createIgnoreMatcher(ignore) {
  if (ignore === undefined) return null;
  const matchers = ArrayIsArray(ignore) ? ignore : [ignore];
  if (matchers.length === 0) return null;

  const compiled = [];
  for (let i = 0; i < matchers.length; i++) {
    const matcher = matchers[i];
    if (typeof matcher === "string") {
      const { Minimatch } = getMinimatch().default;
      const mm = new Minimatch(matcher, {
        nocase: isMacOS || isWindows,
        windowsPathsNoEscape: true,
        nonegate: true,
        nocomment: true,
        optimizationLevel: 2,
        platform: isWindows ? "win32" : "posix",
        matchBase: true,
      });
      // deno-lint-ignore deno-internal/prefer-primordials
      ArrayPrototypePush(compiled, (filename) => mm.match(filename));
    } else if (ObjectPrototypeIsPrototypeOf(RegExpPrototype, matcher)) {
      ArrayPrototypePush(
        compiled,
        (filename) => RegExpPrototypeTest(matcher, filename),
      );
    } else {
      ArrayPrototypePush(compiled, matcher);
    }
  }

  return (filename) => {
    for (let i = 0; i < compiled.length; i++) {
      if (compiled[i](filename)) return true;
    }
    return false;
  };
}

return {
  kFSWatchStart,
  kFSStatWatcherStart,
  kFSStatWatcherAddOrCleanRef,
  validateIgnoreOption,
  createIgnoreMatcher,
};
})();
