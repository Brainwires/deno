// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/vfs.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;

const {
  FunctionPrototypeSymbolHasInstance,
} = primordials;

const { VirtualFileSystem } = core.loadExtScript(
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
const { registerProvider } = core.loadExtScript(
  "ext:deno_node/internal/vfs/provider_registry.js",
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

return {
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
})();
