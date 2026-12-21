// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/vfs.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const { op_get_env_no_permission_check } = core.ops;

const {
  ArrayIsArray,
  ArrayPrototypePush,
  ArrayPrototypeSplice,
  FunctionPrototypeSymbolHasInstance,
  ObjectDefineProperty,
  SafeArrayIterator,
  StringPrototypeIncludes,
  StringPrototypeStartsWith,
  SymbolFor,
} = primordials;

const {
  ERR_UNKNOWN_BUILTIN_MODULE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");

function parseNodeOptionsTokens(raw) {
  const tokens = [];
  if (!raw) return tokens;
  let inQuotes = false;
  let current = "";
  let hasToken = false;
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (ch === "\\" && inQuotes && i + 1 < raw.length) {
      current += raw[++i];
      hasToken = true;
    } else if (ch === '"') {
      inQuotes = !inQuotes;
      hasToken = true;
    } else if (
      !inQuotes && (ch === " " || ch === "\t" || ch === "\n" || ch === "\r")
    ) {
      if (hasToken) {
        ArrayPrototypePush(tokens, current);
        current = "";
        hasToken = false;
      }
    } else {
      current += ch;
      hasToken = true;
    }
  }
  if (hasToken) ArrayPrototypePush(tokens, current);
  return tokens;
}

function getVfsFlagState() {
  const raw = op_get_env_no_permission_check
    ? op_get_env_no_permission_check("NODE_OPTIONS")
    : undefined;
  const tokens = parseNodeOptionsTokens(raw);
  let explicit;
  let defaultOff = false;
  let disallowedVfsLoad = false;
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i];
    if (t === "--experimental-vfs" || t === "--experimental_vfs") {
      explicit = true;
    } else if (t === "--no-experimental-vfs" || t === "--no_experimental_vfs") {
      explicit = false;
    } else if (t === "--denext-vfs-default-off") {
      defaultOff = true;
    } else if (
      t === "--vfs-load" || t === "--vfs_load" ||
      StringPrototypeStartsWith(t, "--vfs-load=") ||
      StringPrototypeStartsWith(t, "--vfs_load=")
    ) {
      disallowedVfsLoad = true;
    }
  }
  const argv1 = globalThis.process?.argv?.[1];
  const evalDefaultOff = typeof argv1 === "string" &&
    StringPrototypeIncludes(argv1, "$deno$eval.");
  return {
    __proto__: null,
    disabled: explicit === false ||
      (explicit === undefined && (defaultOff || evalDefaultOff)),
    disallowedVfsLoad,
  };
}

if (getVfsFlagState().disabled) {
  throw new ERR_UNKNOWN_BUILTIN_MODULE("node:vfs");
}

const { VirtualFileSystem, kLoadLayer } = core.loadExtScript(
  "ext:deno_node/internal/vfs/file_system.js",
);
const { VirtualProvider } = core.loadExtScript(
  "ext:deno_node/internal/vfs/provider.js",
);
const { MemoryProvider } = core.loadExtScript(
  "ext:deno_node/internal/vfs/providers/memory.js",
);
const { ComposableProvider } = core.loadExtScript(
  "ext:deno_node/internal/vfs/providers/composable.js",
);
const { RealFSProvider } = core.loadExtScript(
  "ext:deno_node/internal/vfs/providers/real.js",
);
const { ZipProvider } = core.loadExtScript(
  "ext:deno_node/internal/vfs/providers/ziparchive.js",
);
const { registerProvider, selectProvider } = core.loadExtScript(
  "ext:deno_node/internal/vfs/provider_registry.js",
);
const { emitExperimentalWarning } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
const { getVfsRoot } = core.loadExtScript(
  "ext:deno_node/internal/vfs/router.js",
);

/**
 * Creates a new VirtualFileSystem instance.
 * @param {VirtualProvider} [provider] The provider to use (defaults to MemoryProvider)
 * @param {object} [options] Configuration options
 * @param {boolean} [options.moduleHooks] Whether to enable require/import hooks (default: true)
 * @param {boolean} [options.virtualCwd] Whether to enable virtual working directory
 * @returns {VirtualFileSystem}
 */
function create(provider, options) {
  // Handle case where first arg is options (no provider)
  if (
    provider != null &&
    !FunctionPrototypeSymbolHasInstance(VirtualProvider, provider) &&
    typeof provider === "object"
  ) {
    options = provider;
    provider = undefined;
  }
  return new VirtualFileSystem(provider, options);
}

/**
 * Returns the directory that holds the mount points of every mounted virtual
 * file system.
 * @returns {string} The absolute path of the reserved root directory
 */
function vfsBase() {
  return getVfsRoot();
}

function mountVfsLoadSource(source) {
  const fs = core.loadExtScript("ext:deno_node/fs.ts");
  const path = core.loadExtScript("ext:deno_node/path/mod.ts");
  const resolvedSource = path.resolve(source);
  let stats;
  try {
    stats = fs.statSync(resolvedSource);
  } catch {
    const err = new Error(
      `${resolvedSource} is not a valid --vfs-load source: must be an existing file or directory`,
    );
    err.code = "ERR_VFS_INVALID_TARGET";
    throw err;
  }
  if (!stats.isDirectory() && !stats.isFile()) {
    const err = new Error(
      `${resolvedSource} is not a valid --vfs-load source: must be an existing file or directory`,
    );
    err.code = "ERR_VFS_INVALID_TARGET";
    throw err;
  }
  const provider = selectProvider(resolvedSource, stats);
  if (provider === null) {
    const err = new Error(
      `${resolvedSource} is not a valid --vfs-load source: must be an existing file or directory`,
    );
    err.code = "ERR_VFS_INVALID_TARGET";
    throw err;
  }
  const instance = new VirtualFileSystem(provider, {
    __proto__: null,
    emitExperimentalWarning: false,
    [kLoadLayer]: true,
  });
  const mountPoint = instance.mount();
  return { __proto__: null, mountPoint, resolvedSource };
}

const exportsObj = {
  create,
  vfsBase,
  registerProvider,
  VirtualFileSystem,
  VirtualProvider,
  MemoryProvider,
  ComposableProvider,
  RealFSProvider,
  ZipProvider,
};

ObjectDefineProperty(exportsObj, SymbolFor("denext.vfsLoadMain"), {
  __proto__: null,
  value(source, positionalArgs) {
    const proc = globalThis.process;
    const state = getVfsFlagState();
    if (state.disallowedVfsLoad) {
      proc.stderr.write(
        `${proc.execPath}: --vfs-load is not allowed in NODE_OPTIONS\n`,
      );
      proc.exit(9);
    }
    emitExperimentalWarning("--vfs-load");
    const { mountPoint, resolvedSource } = mountVfsLoadSource(source);
    if (ArrayIsArray(proc.argv)) {
      const extra = ArrayIsArray(positionalArgs) ? positionalArgs : [];
      ArrayPrototypeSplice(
        proc.argv,
        1,
        proc.argv.length - 1,
        resolvedSource,
        ...new SafeArrayIterator(extra),
      );
    }
    if (ArrayIsArray(proc.execArgv)) {
      ArrayPrototypePush(
        proc.execArgv,
        "--experimental-vfs",
        `--vfs-load=${resolvedSource}`,
      );
    }
    const { Module } = core.createLazyLoader("node:module")();
    return Module._load(mountPoint, null, true);
  },
});

ObjectDefineProperty(exportsObj, SymbolFor("denext.vfsLoadWorker"), {
  __proto__: null,
  value(source) {
    return mountVfsLoadSource(source).mountPoint;
  },
});

return exportsObj;
})();
