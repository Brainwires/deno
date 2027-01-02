// Copyright 2018-2026 the Deno authors. MIT license.

// deno-lint-ignore-file

import { core, internals, primordials } from "ext:core/mod.js";
import {
  op_bootstrap_unstable_args,
  op_fs_cwd,
  op_get_env_no_permission_check,
  op_import_sync,
  op_import_sync_with_source,
  op_module_default_resolve,
  op_module_hooks_poll_load,
  op_module_hooks_register,
  op_module_hooks_respond_load,
  op_napi_open,
  op_node_compile_cache_default_dir,
  op_node_compile_cache_key_available,
  op_node_compile_cache_mac,
  op_node_compile_cache_uid,
  op_node_compile_cache_untrusted_dir,
  op_node_compile_cache_verify,
  op_node_compile_cjs_function,
  op_node_create_function_code_cache,
  op_node_has_child_ipc_pipe,
  op_node_strip_typescript_types,
  op_require_as_file_path,
  op_require_break_on_next_statement,
  op_require_can_parse_as_esm,
  op_require_init_paths,
  op_require_is_deno_dir_package,
  op_require_is_maybe_cjs,
  op_require_is_request_relative,
  op_require_node_module_paths,
  op_require_package_imports_resolve,
  op_require_path_basename,
  op_require_path_dirname,
  op_require_path_is_absolute,
  op_require_path_resolve,
  op_require_proxy_path,
  op_require_read_file,
  op_require_read_package_scope,
  op_require_real_path,
  op_require_resolve_deno_dir,
  op_require_resolve_exports,
  op_require_resolve_lookup_paths,
  op_require_stat,
  op_require_try_self,
  op_require_user_conditions,
  op_v8_cached_data_version_tag,
  op_zlib_crc32,
} from "ext:core/ops";
const {
  ArrayIsArray,
  ArrayPrototypeIncludes,
  ArrayPrototypeIndexOf,
  ArrayPrototypeJoin,
  ArrayPrototypeMap,
  ArrayPrototypePush,
  ArrayPrototypeSlice,
  ArrayPrototypeSort,
  ArrayPrototypeSplice,
  Error,
  JSONParse,
  JSONStringify,
  MapPrototypeForEach,
  MathFloor,
  MathRandom,
  NumberPrototypeToString,
  ObjectCreate,
  ObjectDefineProperty,
  ObjectEntries,
  ObjectFreeze,
  ObjectGetOwnPropertyDescriptor,
  ObjectGetPrototypeOf,
  ObjectHasOwn,
  ObjectKeys,
  ObjectPrototype,
  ObjectSetPrototypeOf,
  Proxy,
  ReflectSet,
  RegExp,
  RegExpPrototypeExec,
  RegExpPrototypeSymbolSplit,
  RegExpPrototypeTest,
  SafeArrayIterator,
  SafeFinalizationRegistry,
  SafeMap,
  SafeSet,
  SafeWeakMap,
  SetPrototypeAdd,
  SetPrototypeDelete,
  SetPrototypeHas,
  String,
  StringPrototypeCharCodeAt,
  StringPrototypeEndsWith,
  StringPrototypeIncludes,
  StringPrototypeIndexOf,
  StringPrototypeLastIndexOf,
  StringPrototypeMatch,
  StringPrototypePadStart,
  StringPrototypeReplace,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  StringPrototypeToLowerCase,
  SymbolDispose,
  SymbolFor,
  SyntaxError,
  TypeError,
  Uint32Array,
  Uint8Array,
} = primordials;

const _httpAgent = core.createLazyLoader("node:_http_agent");
const _httpClient = core.createLazyLoader("node:_http_client");
const _httpCommon = core.createLazyLoader("node:_http_common");
const _httpIncoming = core.createLazyLoader("node:_http_incoming");
const _httpOutgoing = core.createLazyLoader("node:_http_outgoing");
const _httpServer = core.createLazyLoader("node:_http_server");
// Heavy stream class definitions. Lazified - only loaded if a script
// actually `require('_stream_*')` or pulls them transitively via
// `node:stream` after our lazy stdio refactor.
// _tls_common, _tls_wrap are lazy-loaded via `lazyNodeModules` below: their
// scripts extend net.Socket at module body, which pulls node:net (and then
// node:stream) into the snapshot.
const assertStrict = core.createLazyLoader("node:assert/strict");
const internalAsyncHooks = core.loadExtScript(
  "ext:deno_node/internal/async_hooks.ts",
);
const {
  emitAfter: internalAsyncHooksEmitAfter,
  emitBefore: internalAsyncHooksEmitBefore,
  emitDestroy: internalAsyncHooksEmitDestroy,
  emitInit: internalAsyncHooksEmitInit,
} = internalAsyncHooks;
const buffer = core.loadExtScript("ext:deno_node/internal/buffer.mjs").default;
// child_process, crypto, dgram are lazy-loaded via `lazyNodeModules` below.
// Their scripts use `createLazyLoader(...)()` patterns to extend classes
// from `node:stream`/`node:net`/etc. at module body time, which pulls the
// whole stream/net subtree into the snapshot if loaded eagerly.
// cluster is lazy via `lazyNodeModules` below. Its body reads
// `NODE_CLUSTER_SCHED_POLICY` from env at module evaluation time; deferring
// that to the first `require("cluster")` is what Node does anyway, and the
// worker bootstrap already loads cluster.ts explicitly when
// `nodeClusterUniqueId` is set (see `__initCluster` below).
import console from "node:console";
const diagnosticsChannel =
  core.loadExtScript("ext:deno_node/diagnostics_channel.js").default;
const events = core.loadExtScript("ext:deno_node/_events.mjs").default;
// fs/promises is lazy-loaded via `lazyNodeModules` below: its script body
// does `createLazyLoader("node:fs")()` which loads `node:fs` (fs_esm.ts),
// whose body in turn reads the lazy createReadStream/Utf8Stream getters
// off `fs.ts` and pulls the whole internal/fs/streams + node:stream chain
// into the snapshot.
// http/http2/https are lazy-loaded via `lazyNodeModules` below: their script
// bodies eagerly chain into the entire node:_http_* / node:net / node:stream
// graph, so running them at snapshot time defeats lazifying _http_*.
// internal/child_process pulls deno_process/40_process.js -> 22_body
// -> 06_streams (208 KB). Lazy-loaded via lazyNodeModules.
// internal/assert/myers_diff, the whole internal/crypto/* family,
// internal/dgram, internal/deps/undici/undici and internal/dns/promises are
// lazy-loaded via `lazyNodeModules` below. Nothing in this file reads them -
// they only exist to be handed out by `require()` - so evaluating them at
// `node:module` init just made every CJS entry point pay their parse/compile
// cost up front.
const internalBuffer = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const internalErrors = core.loadExtScript("ext:deno_node/internal/errors.ts");
const internalEventTarget = core.createLazyLoader(
  "ext:deno_node/internal/event_target.mjs",
);
const internalFsUtils = core.createLazyLoader(
  "ext:deno_node/internal/fs/utils.mjs",
);
// `internal/fs/promises.ts` evaluates `lazyFs()` at top-level, so triggering
// its load during `setupBuiltinModules()` would re-enter the half-built
// `node:fs` namespace. A Proxy defers evaluation until the first time the
// requiring code reads a property; by then `node:fs` is fully initialized.
const lazyInternalFsPromises = core.createLazyLoader(
  "ext:deno_node/internal/fs/promises.ts",
);
let internalFsPromisesCache;
const internalFsPromisesProxy = new Proxy(ObjectCreate(null), {
  get(_target, prop) {
    return (internalFsPromisesCache ??= lazyInternalFsPromises())[prop];
  },
  has(_target, prop) {
    return prop in (internalFsPromisesCache ??= lazyInternalFsPromises());
  },
});
// internal/http, internal/http2/core, internal/http2/util are lazy-loaded
// via `lazyNodeModules` below. Loading them eagerly here pulls the entire
// http2 ESM chain (node:http2 -> http2.ts -> node:http -> http.ts -> the
// node:_http_* graph) into the snapshot, defeating the http/_http_*
// lazification we set up.
// internal/priority_queue, internal/readline/utils, internal/streams/*,
// internal/socketaddress, internal/test/binding, internal/timers and
// internal/url are lazy-loaded via `lazyNodeModules` below - see the note
// above the crypto family.
const internalStreamsLazyTransform = core.createLazyLoader(
  "ext:deno_node/internal/streams/lazy_transform.js",
);
const internalUtil = core.loadExtScript("ext:deno_node/internal/util.mjs");
const internalUtilDebuglog = core.loadExtScript(
  "ext:deno_node/internal/util/debuglog.ts",
);
const internalUtilInspect = core.loadExtScript(
  "ext:deno_node/internal/util/inspect.mjs",
);
const internalValidators = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);
const internalConsole = core.loadExtScript(
  "ext:deno_node/internal/console/constructor.mjs",
).default;
// os, punycode, string_decoder, timers, timers/promises, util/types and vm are
// lazy via `lazyNodeModules` below - see the note above the crypto family.
import pathPosix from "node:path/posix";
import pathWin32 from "node:path/win32";
import path from "node:path";
// node:process is lazy now (see lib.rs / 98_global_scope_shared.js). 01_require
// only uses `process` inside require-time functions + the builtin map, never at
// module-eval, so resolving it lazily keeps the node process closure out of the
// snapshot for programs that never require()/touch process.
let _processLazy;
const _processMod =
  () => (_processLazy ??= core.createLazyLoader("node:process")().default);
const process = new Proxy({ __proto__: null }, {
  get: (_t, p) => _processMod()[p],
  has: (_t, p) => p in _processMod(),
  set: (_t, p, v) => {
    _processMod()[p] = v;
    return true;
  },
});
const readline = core.createLazyLoader("node:readline");
const readlinePromises = core.createLazyLoader("node:readline/promises");
const repl = core.createLazyLoader("node:repl");
const internalRepl = core.createLazyLoader(
  "ext:deno_node/internal/repl.ts",
);
// node:stream / node:net / node:tty and friends are lazy (see process.ts:
// process.stdout/stderr/stdin are lazy getters now, so nothing forces the
// stream/net/tty closure into the snapshot). stream/web pulls
// ext:deno_web/14_compression.js -> 06_streams (208 KB) too.
const tls = core.createLazyLoader("node:tls");
const url = core.loadExtScript("ext:deno_node/url.ts");
const util = core.loadExtScript("ext:deno_node/util.ts");
// worker_threads must stay eager: it registers `internals.__initWorkerThreads`
// / `internals.__isWorkerThread`, which the node process bootstrap calls
// (`__initWorkerThreads` at startup). It also statically imports node:vm, so
// vm stays in the snapshot regardless.
const workerThreads = core.loadExtScript(
  "ext:deno_node/worker_threads.ts",
);
// zlib is lazy-loaded via `lazyNodeModules` below: zlib.js extends
// `Transform` from `node:stream` at module body, so loading it eagerly
// pulls the stream subtree into the snapshot.
const internalOptions = core.loadExtScript(
  "ext:deno_node/internal/options.ts",
);
const { getOptionValue } = internalOptions;

const nativeModuleExports = ObjectCreate(null);
const builtinModules = [];

let loadedFsModule = null;
let originalFsReadFileSync = null;
let originalFsRealpathSync = null;
let vfsHandlers = null;
let vfsEsmHooksActive = false;
const kVfsLoaderNoResult = SymbolFor("denext.vfsLoaderOverrideNoResult");

function isVfsDisabledByFlags() {
  const raw = op_get_env_no_permission_check
    ? op_get_env_no_permission_check("NODE_OPTIONS")
    : undefined;
  let explicit;
  let defaultOff = false;
  if (raw) {
    let inQuotes = false;
    let current = "";
    let hasToken = false;
    const checkToken = (t) => {
      if (t === "--experimental-vfs" || t === "--experimental_vfs") {
        explicit = true;
      } else if (
        t === "--no-experimental-vfs" || t === "--no_experimental_vfs"
      ) {
        explicit = false;
      } else if (t === "--denext-vfs-default-off") {
        defaultOff = true;
      }
    };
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
          checkToken(current);
          current = "";
          hasToken = false;
        }
      } else {
        current += ch;
        hasToken = true;
      }
    }
    if (hasToken) checkToken(current);
  }
  if (explicit !== undefined) return !explicit;
  if (defaultOff) return true;
  const argv1 = globalThis.process?.argv?.[1];
  return typeof argv1 === "string" &&
    StringPrototypeIncludes(argv1, "$deno$eval.");
}

// Modules installed as lazy getters on `nativeModuleExports`. Each value is
// a `() => exports` thunk that's only invoked the first time the require name
// is accessed. Keeping these out of the eager `nodeModules` map means the
// snapshot does not have to compile their bodies (and everything those
// bodies transitively pull in via `loadExtScript`/`op_lazy_load_esm`).
// Use `() => createLazyLoader("...")().default` for `lazy_loaded_esm` entries
// and `() => loadExtScript("...")` for `lazy_loaded_js` entries.
const lazyNodeModules = {
  // Plain builtins that nothing in this file reads - they exist only to be
  // handed back by `require()`. Evaluating them at `node:module` init made
  // every CJS entry point (and anything that pulls in `require`) compile them
  // whether or not the program ever touches them.
  "assert": () => core.loadExtScript("ext:deno_node/assert.ts").default,
  "async_hooks": () =>
    core.loadExtScript("ext:deno_node/async_hooks.ts").default,
  "cluster": () => core.loadExtScript("ext:deno_node/cluster.ts").default,
  "constants": () => core.loadExtScript("ext:deno_node/constants.ts").default,
  "dns": () => core.loadExtScript("ext:deno_node/dns.ts").default,
  "dns/promises": () =>
    core.loadExtScript("ext:deno_node/dns/promises.ts").default,
  "domain": () => core.loadExtScript("ext:deno_node/domain.ts").default,
  "fs": () => {
    const fsMod = core.loadExtScript("ext:deno_node/fs.ts");
    loadedFsModule = fsMod;
    originalFsReadFileSync = fsMod.readFileSync;
    originalFsRealpathSync = fsMod.realpathSync;
    return fsMod;
  },
  "os": () => core.loadExtScript("ext:deno_node/os.ts").default,
  "punycode": () => core.loadExtScript("ext:deno_node/punycode.ts").default,
  "string_decoder": () =>
    core.loadExtScript("ext:deno_node/string_decoder.ts").default,
  "timers": () => core.loadExtScript("ext:deno_node/timers.ts"),
  "timers/promises": () =>
    core.loadExtScript("ext:deno_node/timers/promises.ts"),
  "util/types": () =>
    core.loadExtScript("ext:deno_node/internal/util/types.ts"),
  "vm": () => core.loadExtScript("ext:deno_node/vm.js").default,
  "internal/assert/myers_diff": () =>
    core.loadExtScript("ext:deno_node/internal/assert/myers_diff.js").default,
  "internal/async_context_frame": () =>
    core.loadExtScript("ext:deno_node/internal/async_context_frame.ts"),
  "internal/histogram": () => core.loadExtScript("ext:deno_node/perf_hooks.js"),
  "internal/perf/observe": () => {
    const ph = core.loadExtScript("ext:deno_node/perf_hooks.js");
    return {
      hasObserver: (type) => ph.hasNodeObserverForType(type),
    };
  },
  "internal/crypto/argon2": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/argon2.ts").default,
  "internal/crypto/certificate": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/certificate.ts").default,
  "internal/crypto/diffiehellman": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/diffiehellman.ts")
      .default,
  "internal/crypto/hash": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/hash.ts").default,
  "internal/crypto/hkdf": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/hkdf.ts").default,
  "internal/crypto/keygen": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/keygen.ts").default,
  "internal/crypto/keys": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/keys.ts").default,
  "internal/crypto/pbkdf2": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/pbkdf2.ts").default,
  "internal/crypto/random": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/random.ts").default,
  "internal/crypto/scrypt": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/scrypt.ts").default,
  "internal/crypto/sig": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/sig.ts").default,
  "internal/crypto/util": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/util.ts").default,
  "internal/crypto/x509": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/x509.ts").default,
  "internal/dgram": () =>
    core.loadExtScript("ext:deno_node/internal/dgram.ts").default,
  "internal/deps/undici/undici": () =>
    core.loadExtScript("ext:deno_node/internal/deps/undici/undici.js").default,
  "internal/dns/promises": () =>
    core.loadExtScript("ext:deno_node/internal/dns/promises.ts").default,
  "internal/fs/glob": () =>
    core.createLazyLoader("ext:deno_node/_fs/_fs_glob.ts")(),
  "internal/priority_queue": () =>
    core.loadExtScript("ext:deno_node/internal/priority_queue.ts").default,
  "internal/readline/utils": () =>
    core.loadExtScript("ext:deno_node/internal/readline/utils.mjs").default,
  "internal/fs/watchers": () =>
    core.loadExtScript("ext:deno_node/internal/fs/watchers.js"),
  "internal/fs/recursive_watch": () =>
    core.loadExtScript("ext:deno_node/internal/fs/recursive_watch.js"),
  "internal/streams/add-abort-signal": () =>
    core.loadExtScript("ext:deno_node/internal/streams/add-abort-signal.js")
      .default,
  "internal/streams/end-of-stream": () =>
    core.loadExtScript("ext:deno_node/internal/streams/end-of-stream.js"),
  "internal/streams/state": () =>
    core.loadExtScript("ext:deno_node/internal/streams/state.js").default,
  "internal/socketaddress": () =>
    core.loadExtScript("ext:deno_node/internal/socketaddress.js"),
  "internal/test/binding": () =>
    core.loadExtScript("ext:deno_node/internal/test/binding.ts"),
  "internal/test_runner/utils": () =>
    core.loadExtScript("ext:deno_node/internal/test_runner/utils.ts").default,
  "internal/test_runner/tag_filter": () =>
    core.loadExtScript("ext:deno_node/internal/test_runner/tag_filter.ts")
      .default,
  "internal/test_runner/runner": () =>
    core.loadExtScript("ext:deno_node/internal/test_runner/runner.ts").default,
  "internal/test_runner/reporter/v8-serializer": () =>
    core.loadExtScript(
      "ext:deno_node/internal/test_runner/reporter/v8-serializer.ts",
    ).default,
  "internal/timers": () =>
    core.loadExtScript("ext:deno_node/internal/timers.mjs"),
  "internal/trace_events": () => {
    const {
      getCategoryEnabledBuffer,
      trace,
      kAsyncBegin,
      kAsyncEnd,
    } = core.loadExtScript("ext:deno_node/trace_events.ts");
    return {
      categoryEnabledChecker(category) {
        const buffer = getCategoryEnabledBuffer(category);
        return () => buffer[0] > 0;
      },
      trace,
      kAsyncBegin,
      kAsyncEnd,
    };
  },
  "internal/url": () => core.loadExtScript("ext:deno_node/internal/url.ts"),
  "internal/modules/helpers": () => createInternalModulesHelpers(),
  "internal/modules/package_json_reader": () =>
    createInternalPackageJsonReader(),
  "internal/modules/esm/assert": () => createInternalModulesEsmAssert(),
  "internal/modules/esm/get_format": () => createInternalModulesEsmGetFormat(),
  "internal/modules/esm/resolve": () => createInternalModulesEsmResolve(),
  "internal/source_map/source_map": () => ({
    SourceMap,
    kFirstEntry: kSourceMapFirstEntry,
    kScopes: kSourceMapScopes,
  }),
  "internal/source_map/source_map_cache": () => ({
    findSourceMap,
    getSourceLine,
    getSourceMapsSupport,
    setSourceMapsSupport,
  }),
  "internal/vfs/dir": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/dir.js"),
  "internal/vfs/errors": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/errors.js"),
  "internal/vfs/fd": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/fd.js"),
  "internal/vfs/file_handle": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/file_handle.js"),
  "internal/vfs/file_system": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/file_system.js"),
  "internal/vfs/provider": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/provider.js"),
  "internal/vfs/provider_registry": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/provider_registry.js"),
  "internal/vfs/providers/composable": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/providers/composable.js"),
  "internal/vfs/providers/memory": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/providers/memory.js"),
  "internal/vfs/providers/real": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/providers/real.js"),
  "internal/vfs/providers/ziparchive": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/providers/ziparchive.js"),
  "internal/vfs/root": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/root.js"),
  "internal/vfs/router": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/router.js"),
  "internal/debugger/inspect_helpers": () =>
    core.loadExtScript("ext:deno_node/internal/debugger/inspect_helpers.js"),
  "internal/debugger/inspect_client": () =>
    core.loadExtScript("ext:deno_node/internal/debugger/inspect_client.js"),
  "internal/debugger/inspect_probe": () =>
    core.loadExtScript("ext:deno_node/internal/debugger/inspect_probe.js"),
  "internal/debugger/inspect_repl": () =>
    core.loadExtScript("ext:deno_node/internal/debugger/inspect_repl.js"),
  "internal/debugger/inspect": () =>
    core.loadExtScript("ext:deno_node/internal/debugger/inspect.js"),
  "internal/zip": () => core.loadExtScript("ext:deno_node/internal/zip.js"),
  "internal/zip/archive": () =>
    core.loadExtScript("ext:deno_node/internal/zip/archive.js"),
  "internal/zip/binary": () =>
    core.loadExtScript("ext:deno_node/internal/zip/binary.js"),
  "internal/zip/buffer": () =>
    core.loadExtScript("ext:deno_node/internal/zip/buffer.js"),
  "internal/zip/compression": () =>
    core.loadExtScript("ext:deno_node/internal/zip/compression.js"),
  "internal/zip/constants": () =>
    core.loadExtScript("ext:deno_node/internal/zip/constants.js"),
  "internal/zip/content-size": () =>
    core.loadExtScript("ext:deno_node/internal/zip/content-size.js"),
  "internal/zip/dos": () =>
    core.loadExtScript("ext:deno_node/internal/zip/dos.js"),
  "internal/zip/entry": () =>
    core.loadExtScript("ext:deno_node/internal/zip/entry.js"),
  "internal/zip/extra-fields": () =>
    core.loadExtScript("ext:deno_node/internal/zip/extra-fields.js"),
  "internal/zip/file": () =>
    core.loadExtScript("ext:deno_node/internal/zip/file.js"),
  "internal/zip/fs-util": () =>
    core.loadExtScript("ext:deno_node/internal/zip/fs-util.js"),
  "internal/zip/header-builders": () =>
    core.loadExtScript("ext:deno_node/internal/zip/header-builders.js"),
  "internal/zip/headers": () =>
    core.loadExtScript("ext:deno_node/internal/zip/headers.js"),
  "internal/vfs/setup": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/setup.js"),
  "internal/vfs/stats": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/stats.js"),
  "internal/vfs/streams": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/streams.js"),
  "internal/vfs/watcher": () =>
    core.loadExtScript("ext:deno_node/internal/vfs/watcher.js"),
  // Lazy so the WHATWG-streams adapter graph (stream/web -> deno_web
  // 06_streams, ~1.8MB of snapshot heap) is only loaded when something
  // actually requires these internals, not eagerly at node:module init.
  "internal/worker/js_transferable": () =>
    core.loadExtScript("ext:deno_node/internal/worker/js_transferable.js"),
  "internal/webstreams/adapters": () =>
    core.loadExtScript("ext:deno_node/internal/webstreams/adapters.js"),
  "internal/webstreams/readablestream": () =>
    core.loadExtScript("ext:deno_node/internal/webstreams/readablestream.js"),
  "internal/webstreams/util": () =>
    core.loadExtScript("ext:deno_node/internal/webstreams/util.js"),
  "_http_agent": () => _httpAgent().default,
  "_http_client": () => _httpClient().default,
  "_http_common": () => _httpCommon().default,
  "_http_incoming": () => _httpIncoming().default,
  "_http_outgoing": () => _httpOutgoing().default,
  "_http_server": () => _httpServer().default,
  "http": () => core.loadExtScript("ext:deno_node/http.ts"),
  "http2": () => core.loadExtScript("ext:deno_node/http2.ts"),
  "https": () => core.loadExtScript("ext:deno_node/https.ts"),
  "internal/http": () =>
    core.loadExtScript("ext:deno_node/internal/http.ts").default,
  "internal/http/agent": () => _httpAgent().default,
  "internal/http/client": () => _httpClient().default,
  "internal/http/common": () => _httpCommon().default,
  "internal/http/incoming": () => _httpIncoming().default,
  "internal/http/outgoing": () => _httpOutgoing().default,
  "internal/http/server": () => _httpServer().default,
  "internal/http2/core": () =>
    core.loadExtScript("ext:deno_node/internal/http2/core.ts").default,
  "internal/http2/util": () =>
    core.loadExtScript("ext:deno_node/internal/http2/util.ts").default,
  "internal/streams/lazy_transform": () =>
    internalStreamsLazyTransform().default,
  "child_process": () => core.loadExtScript("ext:deno_node/child_process.ts"),
  "crypto": () => core.loadExtScript("ext:deno_node/crypto.ts").default,
  "dgram": () => core.loadExtScript("ext:deno_node/dgram.ts").default,
  "zlib": () => core.loadExtScript("ext:deno_node/zlib.js"),
  "tls": () => tls().default,
  "internal/crypto/cipher": () =>
    core.loadExtScript("ext:deno_node/internal/crypto/cipher.ts").default,
  "_tls_common": () =>
    core.loadExtScript("ext:deno_node/_tls_common.ts").default,
  "internal/tls/common": () =>
    core.loadExtScript("ext:deno_node/_tls_common.ts").default,
  "_tls_wrap": () => core.loadExtScript("ext:deno_node/_tls_wrap.js").default,
  "repl": () => repl().default,
  "internal/repl": () => internalRepl().default,
  "fs/promises": () =>
    core.loadExtScript("ext:deno_node/fs/promises.ts").fsPromises,
  "test/reporters": () =>
    core.loadExtScript("ext:deno_node/test/reporters.ts").default,
  "assert/strict": () => assertStrict().default,
  "internal/event_target": () => internalEventTarget().default,
  "internal/fs/utils": () => internalFsUtils().default,
  "readline": () => readline().default,
  "readline/promises": () => readlinePromises().default,
  "internal/child_process": () =>
    core.loadExtScript("ext:deno_node/internal/child_process.ts").default,
  "stream/web": () => core.loadExtScript("ext:deno_node/stream/web.js"),
  "internal/js_stream_socket": () =>
    core.loadExtScript("ext:deno_node/internal/js_stream_socket.js").default,
  "internal/net": () => core.loadExtScript("ext:deno_node/internal/net.ts"),
  "internal/tty": () =>
    core.createLazyLoader("ext:deno_node/internal/tty.js")(),
  "net": () => core.createLazyLoader("node:net")().default,
  // `process` must lazy-resolve to the real `node:process` default export
  // (the proxy at the top of this file is for internal use only). When
  // `getBuiltinModule('process')` is called we want the actual singleton so
  // strict-equality against the global `process` holds.
  "process": () => core.createLazyLoader("node:process")().default,
  // node:stream/net/tty closure - lazy now that process.stdout/stderr/stdin
  // are lazy getters (see process.ts). These are the biggest node snapshot
  // chunk, so keeping them out of the eager heap is the main startup win.
  "stream": () => core.createLazyLoader("node:stream")().default,
  "stream/consumers": () =>
    core.loadExtScript("ext:deno_node/stream/consumers.js"),
  "stream/iter": () => core.loadExtScript("ext:deno_node/stream/iter.js"),
  "stream/promises": () =>
    core.createLazyLoader("node:stream/promises")().default,
  "tty": () => core.createLazyLoader("node:tty")().default,
  // Rarely needed on the cold-start path; keeping these out of the eager
  // `nodeModules` map keeps their bodies (and transitive `loadExtScript`
  // closure) out of the snapshot heap, so they aren't deserialized at every
  // startup. Match the previous `.default`/no-`.default` shape exactly.
  "inspector": () => core.loadExtScript("ext:deno_node/inspector.js"),
  "inspector/promises": () =>
    core.loadExtScript("ext:deno_node/inspector/promises.js"),
  "perf_hooks": () => core.loadExtScript("ext:deno_node/perf_hooks.js").default,
  "querystring": () =>
    core.loadExtScript("ext:deno_node/querystring.js").default,
  "bench": () => core.loadExtScript("ext:deno_node/bench.js").default,
  "bench/reporters": () =>
    core.loadExtScript("ext:deno_node/bench/reporters.js").default,
  "sqlite": () => core.loadExtScript("ext:deno_node/sqlite.ts"),
  "test": () => core.loadExtScript("ext:deno_node/testing.ts").default,
  "trace_events": () =>
    core.loadExtScript("ext:deno_node/trace_events.ts").default,
  "v8": () => core.loadExtScript("ext:deno_node/v8.ts"),
  "sea": () => core.loadExtScript("ext:deno_node/sea.js"),
  "vfs": () => core.loadExtScript("ext:deno_node/vfs.js"),
  "wasi": () => core.loadExtScript("ext:deno_node/wasi.ts").default,
  "zlib/iter": () => core.loadExtScript("ext:deno_node/zlib/iter.js"),
  "_stream_duplex": () =>
    core.loadExtScript("ext:deno_node/internal/streams/duplex.js").default,
  "_stream_passthrough": () =>
    core.loadExtScript("ext:deno_node/internal/streams/passthrough.js").default,
  "_stream_readable": () =>
    core.loadExtScript("ext:deno_node/internal/streams/readable.js").default,
  "_stream_transform": () =>
    core.loadExtScript("ext:deno_node/internal/streams/transform.js").default,
  "_stream_writable": () =>
    core.loadExtScript("ext:deno_node/internal/streams/writable.js").default,
};

function defineLazyNativeModule(name, loader) {
  ObjectDefineProperty(nativeModuleExports, name, {
    __proto__: null,
    get() {
      const value = loader();
      ObjectDefineProperty(nativeModuleExports, name, {
        __proto__: null,
        value,
        writable: true,
        enumerable: true,
        configurable: true,
      });
      return value;
    },
    enumerable: true,
    configurable: true,
  });
}

// Match Node's schemelessBlockList (lib/internal/bootstrap/realm.js): these
// modules can only be loaded with the `node:` scheme, so they appear in
// `builtinModules` as `node:<name>`, and a bare `require("<name>")` looks for a
// package of that name instead. Keep in sync with
// `NODE_SCHEME_ONLY_BUILTIN_NODE_MODULES` in libs/node_resolver.
const schemelessBlockList = new SafeSet([
  "bench",
  "bench/reporters",
  "sea",
  "sqlite",
  "test",
  "test/reporters",
  "vfs",
]);

// NOTE(bartlomieju): keep this list in sync with `ext/node/lib.rs`
function setupBuiltinModules() {
  const nodeModules = {
    buffer,
    console,
    diagnostics_channel: diagnosticsChannel,
    events,
    "internal/async_hooks": internalAsyncHooks,
    "internal/console/constructor": internalConsole,
    "internal/buffer": internalBuffer.default,
    "internal/errors": internalErrors,
    "internal/fs/promises": internalFsPromisesProxy,
    "internal/options": internalOptions,
    "internal/util/debuglog": internalUtilDebuglog.default,
    "internal/util/inspect": internalUtilInspect,
    "internal/util": internalUtil,
    "internal/validators": internalValidators,
    module: Module,
    "path/posix": pathPosix,
    "path/win32": pathWin32,
    path,
    // `process` is registered lazily below (see `lazyNodeModules`) so that
    // `getBuiltinModule('process')` returns the real `node:process` default
    // export rather than the proxy stand-in used elsewhere in this file.
    sys: util,
    url,
    util,
    worker_threads: workerThreads,
  };
  function registerName(name) {
    // `internal/*` modules are only exposed under --expose-internals, so
    // they aren't part of the public builtinModules list.
    if (StringPrototypeStartsWith(name, "internal/")) {
      return;
    }
    if (name === "bench" || name === "bench/reporters") {
      return;
    }
    if (SetPrototypeHas(schemelessBlockList, name)) {
      ArrayPrototypePush(builtinModules, `node:${name}`);
    } else {
      ArrayPrototypePush(builtinModules, name);
    }
  }
  for (const [name, moduleExports] of ObjectEntries(nodeModules)) {
    nativeModuleExports[name] = moduleExports;
    registerName(name);
  }
  for (const [name, loader] of ObjectEntries(lazyNodeModules)) {
    defineLazyNativeModule(name, loader);
    registerName(name);
  }
}
setupBuiltinModules();

// Loading node:module has to bootstrap node:process. `_next_tick.ts`'s
// `nextTick()` returns without queueing anything until `enableNextTick()` runs,
// and that only happens inside `__bootstrapNodeProcess()` (node:process's
// deferred trigger). Anything reaching `process.nextTick` before then - e.g.
// `_events.mjs`'s `addCatch`, which routes a rejected handler promise to the
// `error` event under `captureRejections` - silently loses its callback.
//
// This used to happen by accident: the eager `vm.js` load above did
// `createLazyLoader("node:process")()` at its module body. Now that the builtin
// map is lazy, say it on purpose. node:process's closure is ~7 modules and
// every CommonJS entry point pulls it in anyway.
core.createLazyLoader("node:process")();

function syncExperimentalBuiltinModules() {
  if (getOptionValue("--experimental-bench")) {
    if (!ArrayPrototypeIncludes(builtinModules, "node:bench")) {
      ArrayPrototypePush(
        builtinModules,
        "node:bench",
        "node:bench/reporters",
      );
    }
  }
}
syncExperimentalBuiltinModules();

if (isVfsDisabledByFlags()) {
  delete nativeModuleExports["vfs"];
  const vfsIdx = ArrayPrototypeIndexOf(builtinModules, "node:vfs");
  if (vfsIdx !== -1) {
    ArrayPrototypeSplice(builtinModules, vfsIdx, 1);
  }
}

function pathDirname(filepath) {
  if (filepath == null) {
    throw new Error("Empty filepath.");
  } else if (filepath === "") {
    return ".";
  }
  return op_require_path_dirname(filepath);
}

function pathResolve(...args) {
  return op_require_path_resolve(args);
}

const nativeModulePolyfill = new SafeMap();

const relativeResolveCache = ObjectCreate(null);
let requireDepth = 0;
let statCache = null;
let mainModule = null;
let hasBrokenOnInspectBrk = false;
let hasInspectBrk = false;
// Are we running with --node-modules-dir flag or byonm?
let usesLocalNodeModulesDir = false;
let patched = false;

// module.registerHooks() infrastructure
const hookEntries = [];
// The off-thread `module.register()` chain, as one entry that the ESM resolve
// and load chains run after every in-thread hook. Like Node's, it does not
// apply to `require()`. Null until the first `register()`.
let asyncHooksEntry = null;
const cjsHookResolvedFilenames = new SafeSet();
let insideResolveHook = false;
let insideLoadHook = false;
let utf8Decoder;
let esmLoadLoopRunning = false;
const requireResolveOptionsMarker = Symbol("require.resolve");
const kSourceURL = Symbol("kSourceURL");
// The conditions a resolve hook set on `context.conditions`, carried from the
// terminal `nextResolve` into `Module._resolveFilename()`'s options.
const kHookConditions = Symbol("kHookConditions");
const kHookConditionsImport = Symbol("kHookConditionsImport");

// Build a fresh `context.conditions` array for module resolve/load hooks,
// including any custom conditions passed via CLI `--conditions` / `-C`.
function getDefaultHookConditions(isImport) {
  const userConditions = op_require_user_conditions();
  const base = isImport
    ? ["node", "import", "module-sync", "node-addons"]
    : ["node", "require"];
  if (!userConditions || userConditions.length === 0) {
    return base;
  }
  const result = [];
  for (let i = 0; i < userConditions.length; i++) {
    const cond = userConditions[i];
    if (!ArrayPrototypeIncludes(result, cond)) {
      ArrayPrototypePush(result, cond);
    }
  }
  for (let i = 0; i < base.length; i++) {
    const cond = base[i];
    if (!ArrayPrototypeIncludes(result, cond)) {
      ArrayPrototypePush(result, cond);
    }
  }
  return result;
}

// The conditions a resolve hook left on its context, for the default resolve:
// `undefined` (or the untouched defaults) keeps the defaults, an array
// replaces them (Node's `defaultResolve` in `lib/internal/modules/cjs/loader.js`
// and `lib/internal/modules/esm/hooks.js`), anything else is an error.
function hookConditions(conditions, defaultConditions) {
  if (conditions === undefined || conditions === defaultConditions) {
    return undefined;
  }
  if (!ArrayIsArray(conditions)) {
    throw new internalErrors.ERR_INVALID_ARG_VALUE(
      "context.conditions",
      conditions,
      "expected an array",
    );
  }
  const result = [];
  let same = conditions.length === defaultConditions?.length;
  for (let i = 0; i < conditions.length; i++) {
    const condition = String(conditions[i]);
    if (same && condition !== defaultConditions[i]) same = false;
    ArrayPrototypePush(result, condition);
  }
  // A copy of the defaults (a hook's `{ ...context }`, or an off-thread
  // `module.register()` hook's cloned context) keeps the default resolver.
  return same ? undefined : result;
}

function executeResolveHookChain(specifier, context, parent, isMain, options) {
  // Collect resolve hooks from hookEntries in LIFO order
  const resolveHooks = [];
  for (let i = hookEntries.length - 1; i >= 0; i--) {
    if (hookEntries[i].resolve !== null) {
      ArrayPrototypePush(resolveHooks, hookEntries[i].resolve);
    }
  }
  if (resolveHooks.length === 0) return null;

  let index = 0;
  // Running context accumulates changes across the chain
  let currentContext = context;
  const defaultConditions = context.conditions;

  function nextResolve(spec, ctx) {
    // If ctx provided, merge into running context
    if (ctx !== undefined && ctx !== null) {
      currentContext = { ...currentContext, ...ctx };
    }

    if (index >= resolveHooks.length) {
      const conditions = hookConditions(
        currentContext.conditions,
        defaultConditions,
      );
      // Default resolve: use Module._resolveFilename
      insideResolveHook = true;
      try {
        // Handle node: builtins. A `node:` URL that a resolve hook returns
        // itself is taken as is (and loaded below, like any hook-resolved
        // URL), but default resolution only accepts real, user-requirable
        // builtins, as in Node.js.
        if (StringPrototypeStartsWith(spec, "node:")) {
          if (!isUserRequirableBuiltinId(StringPrototypeSlice(spec, 5))) {
            throw new internalErrors.ERR_UNKNOWN_BUILTIN_MODULE(spec);
          }
          return { url: spec, shortCircuit: true };
        }
        if (nativeModuleCanBeRequiredByUsers(spec)) {
          return { url: "node:" + spec, shortCircuit: true };
        }
        const resolved = Module._resolveFilename(
          spec,
          parent,
          isMain,
          conditions === undefined
            ? options
            : { ...options, [kHookConditions]: conditions },
        );
        let resolvedUrl;
        if (StringPrototypeStartsWith(resolved, "node:")) {
          resolvedUrl = resolved;
        } else {
          resolvedUrl = url.pathToFileURL(resolved).href;
        }
        return { url: resolvedUrl, shortCircuit: true };
      } finally {
        insideResolveHook = false;
      }
    }
    const hook = resolveHooks[index++];
    let nextCalled = false;
    const wrappedNext = (s, c) => {
      nextCalled = true;
      return nextResolve(s, c);
    };
    const result = hook(spec, currentContext, wrappedNext);
    if (!nextCalled && !result?.shortCircuit) {
      throw new internalErrors.ERR_INVALID_RETURN_PROPERTY_VALUE(
        "true",
        "resolve",
        "shortCircuit",
        result?.shortCircuit,
      );
    }
    if (result?.shortCircuit && typeof result?.url !== "string") {
      const err = new TypeError(
        'Expected a URL string to be returned for the "url" from the "resolve" hook',
      );
      err.code = "ERR_INVALID_RETURN_PROPERTY_VALUE";
      throw err;
    }
    return result;
  }

  return nextResolve(specifier, context);
}

function executeLoadHookChain(fileUrl, context) {
  // Collect load hooks from hookEntries in LIFO order; sync hooks always run
  // before async hooks registered via module.register().
  const loadHooks = [];
  for (let i = hookEntries.length - 1; i >= 0; i--) {
    if (hookEntries[i].load !== null) {
      ArrayPrototypePush(loadHooks, hookEntries[i].load);
    }
  }
  if (loadHooks.length > 0 && asyncHooksEntry?.load) {
    ArrayPrototypePush(loadHooks, asyncHooksEntry.load);
  }
  if (loadHooks.length === 0) return null;

  let index = 0;
  let currentContext = context;

  function nextLoad(loadUrl, ctx) {
    if (ctx !== undefined && ctx !== null) {
      currentContext = { ...currentContext, ...ctx };
    }

    if (index >= loadHooks.length) {
      // Default load: read file from disk
      // For builtins, return null source
      if (StringPrototypeStartsWith(loadUrl, "node:")) {
        return { source: null, format: "builtin", shortCircuit: true };
      }
      const filePath = StringPrototypeStartsWith(loadUrl, "file://")
        ? url.fileURLToPath(loadUrl)
        : loadUrl;
      const source = op_require_read_file(filePath);
      return {
        source,
        format: currentContext?.format ?? undefined,
        shortCircuit: true,
      };
    }
    const hook = loadHooks[index++];
    let nextCalled = false;
    const wrappedNext = (u, c) => {
      nextCalled = true;
      return nextLoad(u, c);
    };
    const result = hook(loadUrl, currentContext, wrappedNext);
    if (!nextCalled && !result?.shortCircuit) {
      throw new internalErrors.ERR_INVALID_RETURN_PROPERTY_VALUE(
        "true",
        "load",
        "shortCircuit",
        result?.shortCircuit,
      );
    }
    if (
      result?.shortCircuit &&
      !isValidLoadHookSource(result?.source, result?.format)
    ) {
      const err = new TypeError(
        'Expected a string, an ArrayBuffer, or a TypedArray to be returned for the "source" from the "load" hook',
      );
      err.code = "ERR_INVALID_RETURN_PROPERTY_VALUE";
      throw err;
    }
    return result;
  }

  return nextLoad(fileUrl, context);
}

function isValidLoadHookSource(source, format) {
  if (source === null) {
    return format === "builtin";
  }
  return typeof source === "string" ||
    core.isAnyArrayBuffer(source) ||
    core.isArrayBufferView(source);
}

function loadHookSourceToString(source) {
  if (typeof source === "string") {
    return source;
  }
  if (core.isAnyArrayBuffer(source)) {
    return (utf8Decoder ??= new TextDecoder()).decode(new Uint8Array(source));
  }
  return (utf8Decoder ??= new TextDecoder()).decode(
    new Uint8Array(source.buffer, source.byteOffset, source.byteLength),
  );
}

// ESM resolve hook chain: runs hooks in LIFO order.
// Returns { url } if hooks resolved, or null for fallthrough to default.
function executeEsmResolveHookChain(specifier, context) {
  const resolveHooks = [];
  for (let i = hookEntries.length - 1; i >= 0; i--) {
    if (hookEntries[i].resolve !== null) {
      ArrayPrototypePush(resolveHooks, hookEntries[i].resolve);
    }
  }
  if (asyncHooksEntry?.resolve) {
    ArrayPrototypePush(resolveHooks, asyncHooksEntry.resolve);
  }
  if (resolveHooks.length === 0 && !vfsEsmHooksActive) return null;

  let index = 0;
  let currentContext = context;
  const defaultConditions = context.conditions;

  function nextResolve(spec, ctx) {
    if (ctx !== undefined && ctx !== null) {
      currentContext = { ...currentContext, ...ctx };
    }
    if (index >= resolveHooks.length) {
      if (StringPrototypeStartsWith(spec, "node:")) {
        if (!isBuiltin(spec)) {
          throw new internalErrors.ERR_UNKNOWN_BUILTIN_MODULE(spec);
        }
        return { url: spec, format: "builtin", shortCircuit: true };
      }
      if (vfsHandlers !== null) {
        const vfsResolved = vfsEsmResolve(
          vfsHandlers,
          spec,
          currentContext.parentURL,
          currentContext.conditions,
        );
        if (vfsResolved !== undefined) {
          return {
            url: vfsResolved,
            format: getEsmDefaultFormat(vfsResolved),
            shortCircuit: true,
          };
        }
      }
      const conditions = hookConditions(
        currentContext.conditions,
        defaultConditions,
      );
      if (conditions !== undefined) {
        const resolved = esmResolveWithConditions(
          spec,
          currentContext.parentURL,
          conditions,
        );
        if (resolved !== undefined) {
          return {
            url: resolved,
            format: getEsmDefaultFormat(resolved),
            shortCircuit: true,
          };
        }
      }
      insideResolveHook = true;
      try {
        const resolved = op_module_default_resolve(
          spec,
          currentContext.parentURL ?? "",
        );
        return {
          url: resolved,
          format: getEsmDefaultFormat(resolved),
          shortCircuit: true,
        };
      } catch (resolveErr) {
        // Only fall back to URL resolution for explicit URLs or relative/path
        // specifiers (e.g. ad-hoc schemes like `byop://...` or unresolved
        // relative URLs in `import.meta.resolve`). A missing bare package
        // specifier must not silently resolve as a sibling file URL.
        const isRelativeOrPath = StringPrototypeStartsWith(spec, "/") ||
          StringPrototypeStartsWith(spec, "./") ||
          StringPrototypeStartsWith(spec, "../") ||
          spec === "." || spec === "..";
        if (isRelativeOrPath || URL.canParse(spec)) {
          try {
            const resolved = new URL(spec, currentContext.parentURL).href;
            return { url: resolved, shortCircuit: true };
          } catch {
            return { url: null, shortCircuit: true };
          }
        }
        if (resolveErr && typeof resolveErr.code === "string") {
          throw resolveErr;
        }
        const parentForErr = typeof currentContext.parentURL === "string" &&
            StringPrototypeStartsWith(currentContext.parentURL, "file:")
          ? url.fileURLToPath(currentContext.parentURL)
          : (currentContext.parentURL ?? "");
        throw new internalErrors.ERR_MODULE_NOT_FOUND(spec, parentForErr);
      } finally {
        insideResolveHook = false;
      }
    }
    const hook = resolveHooks[index++];
    let nextCalled = false;
    const wrappedNext = (s, c) => {
      nextCalled = true;
      return nextResolve(s, c);
    };
    const result = hook(spec, currentContext, wrappedNext);
    if (!nextCalled && !result?.shortCircuit) {
      throw new TypeError(
        "resolve hook must return { shortCircuit: true } or call nextResolve",
      );
    }
    return result;
  }

  return nextResolve(specifier, context);
}

// A bare package specifier imported from a file, resolved through the
// package's `exports` with a resolve hook's conditions. Deno's ESM resolver
// takes its conditions from the process, so the package lookup runs on the
// CommonJS resolver in import mode, which walks the same `node_modules` and
// `exports`. Anything else (relative, absolute, a URL, `#imports`) has no
// conditions to apply and returns `undefined` for the default resolver.
function esmResolveWithConditions(specifier, parentURL, conditions) {
  if (
    typeof parentURL !== "string" ||
    !StringPrototypeStartsWith(parentURL, "file:") ||
    nativeModuleCanBeRequiredByUsers(specifier) ||
    (specifier[0] !== "#" &&
      (!RegExpPrototypeTest(EXPORTS_PATTERN, specifier) ||
        RegExpPrototypeTest(RE_URL_SCHEME, specifier)))
  ) {
    return undefined;
  }
  const parentPath = url.fileURLToPath(parentURL);
  const fakeParent = new Module(parentPath, null);
  fakeParent.filename = parentPath;
  fakeParent.paths = Module._nodeModulePaths(pathDirname(parentPath));
  const wasInsideResolveHook = insideResolveHook;
  insideResolveHook = true;
  try {
    const resolved = Module._resolveFilename(specifier, fakeParent, false, {
      [kHookConditions]: conditions,
      [kHookConditionsImport]: true,
    });
    if (!isAbsolute(resolved)) return undefined;
    return url.pathToFileURL(resolved).href;
  } catch (e) {
    // Not in a `node_modules` directory (an import map entry, an `npm:`
    // package in the global cache): the default resolver has it.
    if (e?.code === "MODULE_NOT_FOUND") return undefined;
    throw e;
  } finally {
    insideResolveHook = wasInsideResolveHook;
  }
}

function getEsmDefaultFormat(resolvedUrl) {
  if (typeof resolvedUrl !== "string") return undefined;
  if (StringPrototypeStartsWith(resolvedUrl, "node:")) return "builtin";
  if (StringPrototypeStartsWith(resolvedUrl, "file://")) {
    try {
      const filename = url.fileURLToPath(resolvedUrl);
      const fmt = getLoadHookFormat(filename);
      if (fmt !== undefined) return fmt;
      if (StringPrototypeEndsWith(filename, ".js")) return "commonjs";
    } catch {
      // ignore
    }
  }
  return undefined;
}

const esmResolveHookFormats = new SafeMap();
let resolveFormatOverrideActive = false;
const kDenoEvalUrlRe = /\/\$deno\$eval\.[^/]+$/;

// Match Node's `[eval1]` synthetic parent URL for `--eval` entries so module
// resolve hooks see the same `context.parentURL` shape as in Node while still
// resolving relative specifiers against the working directory.
function normalizeHookParentURL(referrer) {
  if (!referrer) return undefined;
  if (
    StringPrototypeStartsWith(referrer, "file:") &&
    RegExpPrototypeTest(kDenoEvalUrlRe, referrer)
  ) {
    return StringPrototypeReplace(referrer, kDenoEvalUrlRe, "/[eval1]");
  }
  return referrer;
}

function esmResolveHookCallback(specifier, referrer, importAttributes) {
  const attrs = { __proto__: null };
  if (importAttributes !== null && typeof importAttributes === "object") {
    const keys = ObjectKeys(importAttributes);
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      attrs[key] = importAttributes[key];
    }
  }
  const context = {
    conditions: getDefaultHookConditions(true),
    importAttributes: attrs,
    parentURL: normalizeHookParentURL(referrer),
  };
  try {
    const result = executeEsmResolveHookChain(specifier, context);
    const resolvedUrl = result?.url ?? null;
    if (
      resolvedUrl !== null &&
      typeof result?.format === "string" &&
      result.format.length > 0
    ) {
      const attrType = typeof attrs.type === "string" ? attrs.type : "";
      esmResolveHookFormats.set(resolvedUrl + "\0" + attrType, result.format);
      if (attrType === "") {
        esmResolveHookFormats.set(resolvedUrl, result.format);
      }
      if (
        !resolveFormatOverrideActive &&
        result.format !== getEsmDefaultFormat(resolvedUrl)
      ) {
        resolveFormatOverrideActive = true;
        _activateEsmHooks();
      }
    }
    // denext: if no load hook can supply source for a hook-resolved `node:`
    // URL, it must name a builtin, or fail as Node's does. When load hooks are
    // registered, a load hook may still serve source for any non-internal
    // `node:` URL (checked in `check_hook_resolved_builtin` and on load
    // fallthrough).
    if (
      resolvedUrl !== null && StringPrototypeStartsWith(resolvedUrl, "node:") &&
      !isBuiltin(resolvedUrl) && !hasEsmLoadHooks()
    ) {
      throw new internalErrors.ERR_UNKNOWN_BUILTIN_MODULE(resolvedUrl);
    }
    return resolvedUrl;
  } catch (e) {
    // A Node error keeps its class and `code` through the import's rejection
    // (`ERR_PACKAGE_PATH_NOT_EXPORTED`, `ERR_INVALID_ARG_VALUE`, ...).
    if (typeof e?.code === "string" && typeof e?.message === "string") {
      return {
        error: String(e),
        code: e.code,
        name: e.name,
        message: e.message,
      };
    }
    return { error: String(e) };
  }
}

// ESM load hook chain: runs hooks in LIFO order.
// Returns `null` when no load hooks are registered, otherwise
// `{ result, effectiveUrl }` where `result` is the hook chain's return value
// and `effectiveUrl` is the URL the chain ultimately delegated to via
// `nextLoad(newUrl)`: used by the load loop when falling through to Rust
// default loading so the source comes from the URL the user redirected to,
// not the original.
function executeEsmLoadHookChain(
  fileUrl,
  context,
  hasResolveFormatOverride = false,
) {
  const loadHooks = [];
  for (let i = hookEntries.length - 1; i >= 0; i--) {
    if (hookEntries[i].load !== null) {
      ArrayPrototypePush(loadHooks, hookEntries[i].load);
    }
  }
  if (asyncHooksEntry?.load) {
    ArrayPrototypePush(loadHooks, asyncHooksEntry.load);
  }
  if (
    loadHooks.length === 0 && !vfsEsmHooksActive && !hasResolveFormatOverride
  ) {
    return null;
  }

  let index = 0;
  let currentContext = context;
  let effectiveUrl = fileUrl;

  function nextLoad(loadUrl, ctx) {
    effectiveUrl = loadUrl;
    if (ctx !== undefined && ctx !== null) {
      currentContext = { ...currentContext, ...ctx };
    }
    if (index >= loadHooks.length) {
      // End of chain. Synthesize a default load result so user hooks
      // that call `await nextLoad(...)` observe a real `source` they
      // can transform (matches Node, where `defaultLoad` returns the
      // on-disk source).
      if (StringPrototypeStartsWith(loadUrl, "node:")) {
        return { source: null, format: "builtin", shortCircuit: true };
      }
      if (StringPrototypeStartsWith(loadUrl, "file://")) {
        if (vfsHandlers !== null) {
          const vfsLoaded = vfsEsmLoad(vfsHandlers, loadUrl, currentContext);
          if (vfsLoaded !== undefined) {
            return vfsLoaded;
          }
        }
        // When only VFS hooks are active (no user load hooks and no resolve
        // format override), fall through directly to Rust default loading for
        // real-disk modules.
        if (loadHooks.length === 0 && !hasResolveFormatOverride) {
          return { source: null, shortCircuit: true };
        }
        // `type: "bytes"` and WebAssembly modules cannot be faithfully
        // represented as a JS string here; fall through to Rust default
        // loading, which reads the file as bytes and produces a
        // correctly-typed module. (Reading it as a string would otherwise trip
        // "Source code for Bytes module must be provided as bytes".)
        if (
          currentContext?.importAttributes?.type === "bytes" ||
          currentContext?.format === "wasm"
        ) {
          return { source: null, shortCircuit: true };
        }
        if (!currentContext?.format && !getEsmDefaultFormat(loadUrl)) {
          const filePath = url.fileURLToPath(loadUrl);
          if (stat(filePath) === 0) {
            const ext = path.extname(filePath);
            const err = new TypeError(
              'Unknown file extension "' + ext + '" for ' + filePath,
            );
            err.code = "ERR_UNKNOWN_FILE_EXTENSION";
            throw err;
          }
          return { source: null, shortCircuit: true };
        }
        try {
          const source = op_require_read_file(url.fileURLToPath(loadUrl));
          return {
            source,
            format: currentContext?.format,
            shortCircuit: true,
          };
        } catch {
          // Any sync read failure (file absent from disk because it's
          // embedded in a compiled binary's eszip, permission errors,
          // transient IO) falls through to Rust default loading via
          // the load loop, which surfaces a clearer error if the
          // module truly cannot be loaded.
          return { source: null, shortCircuit: true };
        }
      }
      // For other schemes (data:, http(s):, etc.) we cannot synchronously
      // produce source here; fall through to Rust default loading.
      return { source: null, shortCircuit: true };
    }
    const hook = loadHooks[index++];
    let nextCalled = false;
    const wrappedNext = (u, c) => {
      nextCalled = true;
      return nextLoad(u, c);
    };
    const result = hook(loadUrl, currentContext, wrappedNext);
    if (!nextCalled && !result?.shortCircuit) {
      throw new TypeError(
        "load hook must return { shortCircuit: true } or call nextLoad",
      );
    }
    return result;
  }

  const result = nextLoad(fileUrl, context);
  return { result, effectiveUrl };
}

// The `format`s a load hook may return with a `source` (Node's, and the
// `text` / `bytes` import attribute types).
const kKnownLoadHookFormats = new SafeSet([
  "addon",
  "builtin",
  "bytes",
  "commonjs",
  "commonjs-typescript",
  "json",
  "module",
  "module-typescript",
  "text",
  "wasm",
]);

function _startEsmLoadLoop() {
  if (esmLoadLoopRunning) return;
  esmLoadLoopRunning = true;
  (async () => {
    try {
      while (true) {
        const pollPromise = op_module_hooks_poll_load();
        core.unrefOpPromise(pollPromise);
        const req = await pollPromise;
        if (req === null) break;
        const [id, fileUrl, format, rawAttributes] = req;
        const importAttributes = { __proto__: null };
        if (rawAttributes !== null && typeof rawAttributes === "object") {
          const keys = ObjectKeys(rawAttributes);
          for (let i = 0; i < keys.length; i++) {
            const key = keys[i];
            importAttributes[key] = rawAttributes[key];
          }
        }
        const attrType = typeof importAttributes.type === "string"
          ? importAttributes.type
          : "";
        const formatKey = fileUrl + "\0" + attrType;
        let resolveFormat = esmResolveHookFormats.get(formatKey);
        if (resolveFormat !== undefined) {
          esmResolveHookFormats.delete(formatKey);
        } else if (attrType === "") {
          resolveFormat = esmResolveHookFormats.get(fileUrl);
          if (resolveFormat !== undefined) {
            esmResolveHookFormats.delete(fileUrl);
          }
        }
        const hasResolveFormatOverride = typeof resolveFormat === "string" &&
          resolveFormat.length > 0;
        const context = {
          conditions: ["node", "import", "module-sync", "node-addons"],
          format: hasResolveFormatOverride ? resolveFormat : (format || null),
          importAttributes,
        };
        try {
          const chainResult = executeEsmLoadHookChain(
            fileUrl,
            context,
            hasResolveFormatOverride,
          );
          const result = chainResult?.result ?? null;
          const effectiveUrl = chainResult?.effectiveUrl ?? null;
          if (result?.format === "builtin") {
            op_module_hooks_respond_load(id, null, "builtin", null, null);
          } else if (result !== null && result.source != null) {
            const format = result.format || null;
            if (
              format !== null && !SetPrototypeHas(kKnownLoadHookFormats, format)
            ) {
              throw new internalErrors.ERR_UNKNOWN_MODULE_FORMAT(
                format,
                fileUrl,
              );
            }
            const source = loadHookSourceToString(result.source);
            op_module_hooks_respond_load(id, source, format, null, null);
          } else {
            // Fallthrough: tell Rust to use default loading. Pass the URL the
            // hook chain ultimately delegated to (may differ from the original
            // when a hook called `nextLoad(newUrl)`) so source is fetched from
            // there while the module keeps the original URL as its identity.
            op_module_hooks_respond_load(id, null, null, null, effectiveUrl);
          }
        } catch (e) {
          // The import rejects with the thrown error's class and `code`. The
          // message keeps the error's name (`String(e)`): a failed static
          // import is reported by its message alone.
          const isError = e !== null && typeof e === "object";
          let message;
          try {
            message = String(e);
          } catch {
            message = "load hook failed";
          }
          op_module_hooks_respond_load(
            id,
            null,
            null,
            message,
            null,
            isError && typeof e.name === "string" ? e.name : null,
            isError && typeof e.code === "string" ? e.code : null,
          );
        }
      }
    } finally {
      esmLoadLoopRunning = false;
    }
  })();
}

function _activateEsmHooks() {
  let hasResolve = vfsEsmHooksActive;
  let hasLoad = vfsEsmHooksActive;
  for (let i = 0; i < hookEntries.length; i++) {
    if (hookEntries[i].resolve !== null) hasResolve = true;
    if (hookEntries[i].load !== null) hasLoad = true;
  }
  if (asyncHooksEntry?.resolve) hasResolve = true;
  if (asyncHooksEntry?.load) hasLoad = true;
  if (!hasResolve) {
    resolveFormatOverrideActive = false;
    esmResolveHookFormats.clear();
  }
  if (resolveFormatOverrideActive) hasLoad = true;
  op_module_hooks_register(hasResolve ? esmResolveHookCallback : null, hasLoad);
  if (hasLoad) _startEsmLoadLoop();
}

let internalModuleStat = op_require_stat;

function stat(filename) {
  if (statCache !== null) {
    const result = statCache.get(filename);
    if (result !== undefined) {
      return result;
    }
  }
  let result;
  if (vfsHandlers !== null && internalModuleStat === op_require_stat) {
    const vfsRc = vfsHandlers.internalModuleStat(filename);
    if (vfsRc !== undefined) {
      result = vfsRc;
    }
  }
  if (result === undefined) {
    result = internalModuleStat(filename);
  }
  if (statCache !== null && result >= 0) {
    statCache.set(filename, result);
  }

  return result;
}

function readPackageScope(packageJsonPath, isESM = false, base, specifier) {
  if (vfsHandlers !== null) {
    const res = vfsHandlers.readPackageJSON(
      packageJsonPath,
      isESM,
      base,
      specifier,
    );
    if (res !== undefined) {
      if (res === kVfsLoaderNoResult) return null;
      return {
        __proto__: null,
        name: res[0],
        main: res[1],
        type: res[2],
        imports: res[3],
        exports: res[4],
        path: res[5],
      };
    }
  }
  const pkg = op_require_read_package_scope(packageJsonPath);
  if (pkg === null && stat(packageJsonPath) === 0) {
    try {
      const content = op_require_read_file(packageJsonPath);
      JSONParse(content);
    } catch (e) {
      const err = new Error(
        `Invalid package config ${packageJsonPath}: ${e?.message ?? e}`,
      );
      err.code = "ERR_INVALID_PACKAGE_CONFIG";
      throw err;
    }
  }
  return pkg;
}

function readModuleFile(filename) {
  if (vfsHandlers !== null) {
    const vfsContent = vfsHandlers.readModuleFileSync(filename, "utf8");
    if (vfsContent !== undefined) return vfsContent;
  }
  if (
    loadedFsModule !== null &&
    loadedFsModule.readFileSync !== originalFsReadFileSync
  ) {
    return loadedFsModule.readFileSync(filename, "utf8");
  }
  return op_require_read_file(filename);
}

function updateChildren(parent, child, scan) {
  if (!parent) {
    return;
  }

  const children = parent.children;
  if (children && !(scan && ArrayPrototypeIncludes(children, child))) {
    ArrayPrototypePush(children, child);
  }
}

// Given a path inside a node_modules tree, find the package root by
// locating the last "node_modules" path component and taking the next
// segment (or two for scoped packages). Returns null if no node_modules
// component is found.
function findPackageRootFromNodeModules(filepath) {
  // Find the last occurrence of /node_modules/ or \node_modules\ in the path
  let nmIdx = -1;
  let sep = "/";
  const fwdIdx = StringPrototypeLastIndexOf(filepath, "/node_modules/");
  const bwdIdx = StringPrototypeLastIndexOf(filepath, "\\node_modules\\");
  if (fwdIdx !== -1 && fwdIdx > bwdIdx) {
    nmIdx = fwdIdx;
    sep = "/";
  } else if (bwdIdx !== -1) {
    nmIdx = bwdIdx;
    sep = "\\";
  }
  if (nmIdx === -1) return null;

  const afterNm = nmIdx + sep.length + "node_modules".length + sep.length;
  const rest = StringPrototypeSlice(filepath, afterNm);
  const parts = StringPrototypeSplit(rest, sep);
  if (parts.length === 0 || parts[0] === "") return null;

  if (StringPrototypeStartsWith(parts[0], "@") && parts.length > 1) {
    // Scoped package: @scope/name
    return StringPrototypeSlice(filepath, 0, afterNm) + parts[0] + sep +
      parts[1];
  }
  return StringPrototypeSlice(filepath, 0, afterNm) + parts[0];
}

function getNodeCliFlags() {
  const args = [];
  const nodeOptions = compileCacheGetenv("NODE_OPTIONS");
  if (nodeOptions) {
    try {
      const parsed = internalOptions.parseNodeOptionsEnvVar(nodeOptions);
      for (let i = 0; i < parsed.length; i++) {
        ArrayPrototypePush(args, parsed[i]);
      }
    } catch {
      // Ignore malformed NODE_OPTIONS here.
    }
  }
  const execArgv = process?.execArgv;
  if (ArrayIsArray(execArgv)) {
    for (let i = 0; i < execArgv.length; i++) {
      ArrayPrototypePush(args, execArgv[i]);
    }
  }
  return args;
}

function isPreserveSymlinks() {
  if (compileCacheGetenv("NODE_PRESERVE_SYMLINKS") === "1") {
    return true;
  }
  const args = getNodeCliFlags();
  let preserve = false;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--preserve-symlinks") preserve = true;
    else if (arg === "--no-preserve-symlinks") preserve = false;
  }
  return preserve;
}

function isPreserveSymlinksMain() {
  if (compileCacheGetenv("NODE_PRESERVE_SYMLINKS_MAIN") === "1") {
    return true;
  }
  const args = getNodeCliFlags();
  let preserve = false;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--preserve-symlinks-main") preserve = true;
    else if (arg === "--no-preserve-symlinks-main") preserve = false;
  }
  return preserve;
}

function isRequireModuleEnabled() {
  const args = getNodeCliFlags();
  let enabled = true;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--no-experimental-require-module") enabled = false;
    else if (arg === "--experimental-require-module") enabled = true;
  }
  return enabled;
}

function getTraceRequireModuleMode() {
  const args = getNodeCliFlags();
  let mode = "";
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (StringPrototypeStartsWith(arg, "--trace-require-module=")) {
      mode = StringPrototypeSlice(arg, "--trace-require-module=".length);
    } else if (arg === "--trace-require-module" && i + 1 < args.length) {
      mode = args[++i];
    }
  }
  return mode;
}

function tryFile(requestPath, isMain) {
  const rc = stat(requestPath);
  if (rc !== 0) return;
  if (isMain ? isPreserveSymlinksMain() : isPreserveSymlinks()) {
    return pathResolve(requestPath);
  }
  return toRealPath(requestPath);
}

function tryPackage(requestPath, exts, isMain, originalPath) {
  const packageJsonPath = pathResolve(
    requestPath,
    "package.json",
  );
  const pkg = readPackageScope(packageJsonPath)?.main;
  if (!pkg) {
    return tryExtensions(
      pathResolve(requestPath, "index"),
      exts,
      isMain,
    );
  }

  const filename = pathResolve(requestPath, pkg);

  // Find the package root for the path traversal check. For nested
  // package.json files inside node_modules (e.g. pkg/sub/package.json with
  // "main": "../cjs/sub.js"), we allow resolving up to the package root
  // (node_modules/pkg/) rather than restricting to the nested directory.
  const packageRoot = findPackageRootFromNodeModules(requestPath) ??
    requestPath;

  // Ensure the resolved main path doesn't escape the package directory
  // via path traversal (e.g. "main": "../../secret.json")
  if (
    !StringPrototypeStartsWith(filename, packageRoot + "/") &&
    !StringPrototypeStartsWith(filename, packageRoot + "\\") &&
    filename !== packageRoot
  ) {
    const err = new Error(
      `Cannot find module '${filename}'. ` +
        'Please verify that the package.json has a valid "main" entry',
    );
    err.code = "MODULE_NOT_FOUND";
    err.path = pathResolve(requestPath, "package.json");
    err.requestPath = originalPath;
    throw err;
  }
  let actual = tryFile(filename, isMain) ||
    tryExtensions(filename, exts, isMain) ||
    tryExtensions(
      pathResolve(filename, "index"),
      exts,
      isMain,
    );
  if (actual === false) {
    actual = tryExtensions(
      pathResolve(requestPath, "index"),
      exts,
      isMain,
    );
    if (!actual) {
      // eslint-disable-next-line no-restricted-syntax
      const err = new Error(
        `Cannot find module '${filename}'. ` +
          'Please verify that the package.json has a valid "main" entry',
      );
      err.code = "MODULE_NOT_FOUND";
      err.path = pathResolve(
        requestPath,
        "package.json",
      );
      err.requestPath = originalPath;
      throw err;
    } else {
      const displayPackageJsonPath = core.loadExtScript(
        "ext:deno_node/path/mod.ts",
      ).toNamespacedPath(packageJsonPath);
      process.emitWarning(
        `Invalid 'main' field in '${displayPackageJsonPath}' of '${pkg}'. ` +
          "Please either fix that or report it to the module author",
        "DeprecationWarning",
        "DEP0128",
      );
    }
  }
  return actual;
}

const realpathCache = new SafeMap();
function toRealPath(requestPath) {
  const maybeCached = realpathCache.get(requestPath);
  if (maybeCached) {
    return maybeCached;
  }
  let rp;
  if (vfsHandlers !== null) {
    rp = vfsHandlers.realpathModuleSync(requestPath);
  }
  if (rp === undefined) {
    if (
      loadedFsModule !== null &&
      loadedFsModule.realpathSync !== originalFsRealpathSync
    ) {
      rp = loadedFsModule.realpathSync(requestPath);
    } else {
      rp = op_require_real_path(requestPath);
    }
  }
  realpathCache.set(requestPath, rp);
  return rp;
}

function tryExtensions(p, exts, isMain) {
  for (let i = 0; i < exts.length; i++) {
    const filename = tryFile(p + exts[i], isMain);

    if (filename) {
      return filename;
    }
  }
  return false;
}

// Find the longest (possibly multi-dot) extension registered in
// Module._extensions
function findLongestRegisteredExtension(filename) {
  const name = op_require_path_basename(filename);
  let currentExtension;
  let index;
  let startIndex = 0;
  while ((index = StringPrototypeIndexOf(name, ".", startIndex)) !== -1) {
    startIndex = index + 1;
    if (index === 0) continue; // Skip dotfiles like .gitignore
    currentExtension = StringPrototypeSlice(name, index);
    if (Module._extensions[currentExtension]) {
      return currentExtension;
    }
  }
  return ".js";
}

function getExportsForCircularRequire(module) {
  if (
    module.exports &&
    // Skip Proxy module.exports so the warning machinery never invokes the
    // user-visible getPrototypeOf / setPrototypeOf traps. Matches the
    // !isProxy(...) guard in Node's lib/internal/modules/cjs/loader.js.
    !core.isProxy(module.exports) &&
    ObjectGetPrototypeOf(module.exports) === ObjectPrototype &&
    // Exclude transpiled ES6 modules / TypeScript code because those may
    // employ unusual patterns for accessing 'module.exports'. That should
    // be okay because ES6 modules have a different approach to circular
    // dependencies anyway.
    !module.exports.__esModule
  ) {
    // This is later unset once the module is done loading.
    ObjectSetPrototypeOf(
      module.exports,
      CircularRequirePrototypeWarningProxy,
    );
  }

  return module.exports;
}

function emitCircularRequireWarning(prop) {
  process.emitWarning(
    `Accessing non-existent property '${String(prop)}' of module exports ` +
      "inside circular dependency",
  );
}

// A Proxy that can be used as the prototype of a module.exports object and
// warns when non-existent properties are accessed.
const CircularRequirePrototypeWarningProxy = new Proxy({}, {
  get(target, prop) {
    // Allow __esModule access in any case because it is used in the output
    // of transpiled code to determine whether something comes from an
    // ES module, and is not used as a regular key of `module.exports`.
    if (prop in target || prop === "__esModule") return target[prop];
    emitCircularRequireWarning(prop);
    return undefined;
  },

  getOwnPropertyDescriptor(target, prop) {
    if (
      ObjectHasOwn(target, prop) || prop === "__esModule"
    ) {
      return ObjectGetOwnPropertyDescriptor(target, prop);
    }
    emitCircularRequireWarning(prop);
    return undefined;
  },
});

const moduleParentCache = new SafeWeakMap();
function Module(id = "", parent) {
  this.id = id;
  this.path = pathDirname(id);
  // Use ObjectDefineProperty so that user-installed Object.prototype.exports
  // setters/getters are not invoked during module construction. Mirrors
  // setOwnProperty() in Node's lib/internal/util.js.
  ObjectDefineProperty(this, "exports", {
    __proto__: null,
    configurable: true,
    enumerable: true,
    value: {},
    writable: true,
  });
  moduleParentCache.set(this, parent);
  updateChildren(parent, this, false);
  this.filename = null;
  this.loaded = false;
  this.children = [];
}

let parentDeprecationEmitted = false;
function emitParentDeprecation() {
  if (parentDeprecationEmitted) return;
  if (!getOptionValue("--pending-deprecation")) return;
  parentDeprecationEmitted = true;
  process.emitWarning(
    "module.parent is deprecated due to accuracy issues. Please use " +
      "require.main to find program entry point instead.",
    "DeprecationWarning",
    "DEP0144",
  );
}

ObjectDefineProperty(Module.prototype, "parent", {
  __proto__: null,
  configurable: true,
  enumerable: true,
  get() {
    emitParentDeprecation();
    return moduleParentCache.get(this);
  },
  set(value) {
    emitParentDeprecation();
    moduleParentCache.set(this, value);
  },
});

// Match Node.js and stock Deno: `Module.builtinModules` is a writable data
// property (not a getter-only accessor), so subclassing helpers like Jest's
// `class Module extends Base {}; Object.entries(Base).forEach(([k, v]) => Module[k] = v)`
// can assign to `SubModule.builtinModules` without throwing TypeError.
// `syncExperimentalBuiltinModules()` mutates the underlying `builtinModules`
// array in place at module load and again during `initialize()`.
Module.builtinModules = builtinModules;

Module._extensions = ObjectCreate(null);
Module._cache = ObjectCreate(null);
Module._pathCache = ObjectCreate(null);
let modulePaths = [];
let modulePathsInitialized = false;
export let globalPaths = modulePaths;
ObjectDefineProperty(Module, "globalPaths", {
  __proto__: null,
  enumerable: true,
  configurable: true,
  get() {
    if (!modulePathsInitialized) {
      Module._initPaths();
    }
    return globalPaths;
  },
  set(value) {
    modulePathsInitialized = true;
    globalPaths = value;
  },
});

ObjectDefineProperty(Module, "_stat", {
  __proto__: null,
  configurable: true,
  get() {
    return internalModuleStat;
  },
  set(value) {
    internalUtil.emitExperimentalWarning("Module._stat");
    internalModuleStat = value;
    Module.stat = value;
    return true;
  },
});

const CHAR_FORWARD_SLASH = 47;
const TRAILING_SLASH_REGEX = /(?:^|\/)\.?\.$/;

// This only applies to requests of a specific form:
// 1. name/.*
// 2. @scope/name/.*
const EXPORTS_PATTERN = /^((?:@[^/\\%]+\/)?[^./\\%][^/\\%]*)(\/.*)?$/;
function resolveExports(
  modulesPath,
  request,
  parentPath,
  usesLocalNodeModulesDir,
  conditions,
  isImport,
) {
  // The implementation's behavior is meant to mirror resolution in ESM.
  // Indexed, not destructured: a program may delete Array.prototype's
  // iterator (test-require-delete-array-iterator).
  const match = StringPrototypeMatch(request, EXPORTS_PATTERN);
  const name = match?.[1];
  const expansion = match?.[2] ?? "";
  if (!name) {
    return;
  }

  if (vfsHandlers !== null && vfsHandlers.isVfsPath(modulesPath)) {
    return resolveVfsExports(
      vfsHandlers,
      modulesPath,
      name,
      expansion,
      parentPath,
      conditions,
      isImport,
    );
  }

  return op_require_resolve_exports(
    usesLocalNodeModulesDir,
    modulesPath,
    request,
    name,
    expansion,
    parentPath ?? "",
    conditions ?? null,
    !!isImport,
  ) ?? false;
}

// `conditions` (an array) replaces the default `require` conditions for
// package `exports`, as a resolve hook's `context.conditions` does in Node;
// `isImport` resolves them in import mode (an `import` reaching the terminal
// `nextResolve` with custom conditions).
Module._findPath = function (
  request,
  paths,
  isMain,
  parentPath,
  conditions,
  isImport,
) {
  const absoluteRequest = op_require_path_is_absolute(request);
  if (absoluteRequest) {
    paths = [""];
  } else if (!paths || paths.length === 0) {
    return false;
  }

  let cacheKey = request + "\x00" + ArrayPrototypeJoin(paths, "\x00");
  if (conditions != null) {
    cacheKey += "\x00" + (isImport ? "import" : "require") + "\x00" +
      ArrayPrototypeJoin(conditions, "\x00");
  }
  const entry = Module._pathCache[cacheKey];
  if (entry) {
    return entry;
  }

  let exts;
  let trailingSlash = request.length > 0 &&
    StringPrototypeCharCodeAt(request, request.length - 1) ===
      CHAR_FORWARD_SLASH;
  if (!trailingSlash) {
    trailingSlash = RegExpPrototypeTest(TRAILING_SLASH_REGEX, request);
  }

  // As Node: a relative request that leaves its directory ("../x") is still
  // looked up when that directory no longer exists.
  let insidePath = true;
  if (
    op_require_is_request_relative(request) &&
    StringPrototypeStartsWith(path.normalize(request), "..")
  ) {
    insidePath = false;
  }

  // For each path
  for (let i = 0; i < paths.length; i++) {
    // Don't search further if path doesn't exist
    const curPath = paths[i];
    if (insidePath && curPath) {
      let curStat;
      try {
        curStat = stat(curPath);
      } catch (err) {
        if (
          err?.name === "NotCapable" &&
          ArrayPrototypeIncludes(modulePaths, curPath)
        ) {
          continue;
        }
        throw err;
      }
      if (curStat < 1) continue;
    }

    if (!absoluteRequest) {
      const exportsResolved = resolveExports(
        curPath,
        request,
        parentPath,
        usesLocalNodeModulesDir,
        conditions,
        isImport,
      );
      if (exportsResolved) {
        return exportsResolved;
      }
    }

    let basePath;

    if (usesLocalNodeModulesDir) {
      basePath = pathResolve(curPath, request);
    } else {
      const isDenoDirPackage = op_require_is_deno_dir_package(
        curPath,
      );
      const isRelative = op_require_is_request_relative(
        request,
      );
      basePath = (isDenoDirPackage && !isRelative)
        ? pathResolve(curPath, packageSpecifierSubPath(request))
        : pathResolve(curPath, request);
    }
    let filename;

    const rc = stat(basePath);
    if (!trailingSlash) {
      if (rc === 0) { // File.
        filename = (isMain ? isPreserveSymlinksMain() : isPreserveSymlinks())
          ? pathResolve(basePath)
          : toRealPath(basePath);
      }

      if (!filename) {
        // Try it with each of the extensions
        if (exts === undefined) {
          exts = ObjectKeys(Module._extensions);
        }
        filename = tryExtensions(basePath, exts, isMain);
      }
    }

    if (!filename && rc === 1) { // Directory.
      // try it with each of the extensions at "index"
      if (exts === undefined) {
        exts = ObjectKeys(Module._extensions);
      }
      filename = tryPackage(basePath, exts, isMain, request);
    }

    if (filename) {
      Module._pathCache[cacheKey] = filename;
      return filename;
    }
  }

  return false;
};

/**
 * Get a list of potential module directories
 * @param {string} fromPath The directory name of the module
 * @returns {string[]} List of module directories
 */
Module._nodeModulePaths = function (fromPath) {
  if (vfsHandlers !== null) {
    const root = vfsHandlers.getResolutionRoot(fromPath);
    if (root !== undefined) {
      return nodeModulePathsWithRoot(fromPath, root);
    }
  }
  return op_require_node_module_paths(fromPath);
};

Module._resolveLookupPaths = function (request, parent) {
  if (typeof request !== "string") {
    throw new internalErrors.ERR_INVALID_ARG_TYPE(
      "request",
      "string",
      request,
    );
  }

  // Return null for built-in modules, matching Node.js behavior.
  // Libraries like requizzle rely on this to detect native modules.
  if (
    StringPrototypeStartsWith(request, "node:")
      ? StringPrototypeSlice(request, 5) in nativeModuleExports
      : nativeModuleCanBeRequiredByUsers(request)
  ) {
    return null;
  }

  const paths = [];

  if (op_require_is_request_relative(request)) {
    ArrayPrototypePush(
      paths,
      parent?.filename ? op_require_path_dirname(parent.filename) : ".",
    );
    return paths;
  }

  if (
    !usesLocalNodeModulesDir && parent?.filename &&
    parent.filename.length > 0 &&
    !(vfsHandlers !== null && vfsHandlers.isVfsPath(parent.filename))
  ) {
    const denoDirPath = op_require_resolve_deno_dir(
      request,
      parent.filename,
    );
    if (denoDirPath) {
      ArrayPrototypePush(paths, denoDirPath);
    }
  }
  const lookupPathsResult = op_require_resolve_lookup_paths(
    request,
    parent?.paths,
    parent?.filename ?? "",
  );
  if (lookupPathsResult) {
    ArrayPrototypePush(paths, ...new SafeArrayIterator(lookupPathsResult));
  }
  if (!modulePathsInitialized) {
    Module._initPaths();
  }
  for (let i = 0; i < modulePaths.length; i++) {
    ArrayPrototypePush(paths, modulePaths[i]);
  }
  return paths;
};

let inRunMain = false;

Module._load = function (request, parent, isMain) {
  if (
    isMain &&
    parent === null &&
    !inRunMain &&
    Module.runMain !== defaultRunMain
  ) {
    inRunMain = true;
    try {
      return Module.runMain(request);
    } finally {
      inRunMain = false;
    }
  }
  // A `node:`-prefixed `require()` of a specifier that isn't a user-requirable
  // builtin throws ERR_UNKNOWN_BUILTIN_MODULE. This covers unknown ids and
  // `internal/*` modules (Node only exposes those under `--expose-internals`).
  // `require.resolve()` goes through `_resolveFilename` directly and instead
  // reports MODULE_NOT_FOUND, so this check lives here rather than there.
  // Registered load hooks don't change this (as in Node.js); only a resolve
  // hook may claim a `node:` URL, which is checked in the default resolve
  // step (`executeResolveHookChain`) if the hook defers to it.
  if (
    typeof request === "string" &&
    StringPrototypeStartsWith(request, "node:") &&
    !(hasResolveHooks() && !insideResolveHook) &&
    !isUserRequirableBuiltinId(StringPrototypeSlice(request, 5))
  ) {
    throw new internalErrors.ERR_UNKNOWN_BUILTIN_MODULE(request);
  }

  let relResolveCacheIdentifier;
  if (parent) {
    // Fast path for (lazy loaded) modules in the same directory. The indirect
    // caching is required to allow cache invalidation without changing the old
    // cache key names.
    relResolveCacheIdentifier = `${parent.path}\x00${request}`;
    const filename = relativeResolveCache[relResolveCacheIdentifier];
    if (filename !== undefined) {
      const cachedModule = Module._cache[filename];
      if (cachedModule !== undefined) {
        updateChildren(parent, cachedModule, true);
        if (!cachedModule.loaded) {
          return getExportsForCircularRequire(cachedModule);
        }
        return cachedModule.exports;
      }
      delete relativeResolveCache[relResolveCacheIdentifier];
    }
  }

  const filename = Module._resolveFilename(request, parent, isMain);
  const cachedModule = Module._cache[filename];
  if (
    cachedModule !== undefined &&
    !StringPrototypeStartsWith(filename, "node:")
  ) {
    updateChildren(parent, cachedModule, true);
    if (!cachedModule.loaded) {
      return getExportsForCircularRequire(cachedModule);
    }
    return cachedModule.exports;
  }

  const isBuiltinFilename = StringPrototypeStartsWith(filename, "node:") ||
    nativeModuleCanBeRequiredByUsers(filename);
  if (isBuiltinFilename) {
    const builtinFilename = StringPrototypeStartsWith(filename, "node:")
      ? filename
      : "node:" + filename;
    // Slice 'node:' prefix
    const id = StringPrototypeSlice(builtinFilename, 5);

    // Run load hooks for builtins if registered. Node invokes the load hook
    // chain on every require() of a builtin, so do this before the cache
    // lookup; otherwise the second require would short-circuit and the hook
    // wouldn't fire.
    let builtinHookResult = null;
    if (hookEntries.length > 0 && !insideLoadHook) {
      let hasLoadHook = false;
      for (let i = 0; i < hookEntries.length; i++) {
        if (hookEntries[i].load !== null) {
          hasLoadHook = true;
          break;
        }
      }
      if (hasLoadHook) {
        const context = {
          format: "builtin",
          conditions: ["node", "require"],
          importAttributes: { __proto__: null },
        };
        insideLoadHook = true;
        try {
          builtinHookResult = executeLoadHookChain(builtinFilename, context);
        } finally {
          insideLoadHook = false;
        }
      }
    }

    // Hook-overridden builtins are cached under the `node:`-prefixed key.
    // `require("util")` resolves to a bare name, so the early cache lookup
    // above misses; check the prefixed key here so repeated requires reuse
    // the same module instance.
    const cachedBuiltin = Module._cache[builtinFilename];
    if (cachedBuiltin !== undefined) {
      updateChildren(parent, cachedBuiltin, true);
      if (!cachedBuiltin.loaded) {
        return getExportsForCircularRequire(cachedBuiltin);
      }
      return cachedBuiltin.exports;
    }

    if (builtinHookResult != null) {
      const result = builtinHookResult;
      // If the hook changed the format away from "builtin", use the
      // hook-provided source instead of loading the native module.
      // This matches Node.js behavior where hooks can replace builtins
      // by returning a different format (e.g. "commonjs").
      if (
        result.format && result.format !== "builtin" && result.source != null
      ) {
        const mod = new Module(builtinFilename, parent);
        Module._cache[builtinFilename] = mod;
        const source = loadHookSourceToString(result.source);
        if (result.format === "commonjs") {
          mod._compile(source, builtinFilename, "commonjs");
        } else if (result.format === "json") {
          mod.exports = JSONParse(stripBOM(source));
        } else if (result.format === "module") {
          loadESMFromCJS(mod, builtinFilename, source, true);
        } else {
          mod._compile(source, builtinFilename, undefined, true);
        }
        mod.loaded = true;
        return mod.exports;
      }
      if (result.format === "builtin") {
        if (
          StringPrototypeStartsWith(filename, "node:") &&
          !isUserRequirableBuiltinId(id)
        ) {
          throw hookResolvedNonBuiltinError(builtinFilename);
        }
        const module = loadNativeModule(id, id);
        if (module) {
          return module.exports;
        }
        const mod = new Module(builtinFilename, parent);
        mod.exports = {};
        mod.loaded = true;
        Module._cache[builtinFilename] = mod;
        return mod.exports;
      }
    }

    // A `node:` URL that isn't a user-requirable builtin only gets here when a
    // resolve hook returned it and no load hook supplied its source. Don't
    // hand out a runtime-internal module for it.
    if (
      StringPrototypeStartsWith(filename, "node:") &&
      !isUserRequirableBuiltinId(id)
    ) {
      throw hookResolvedNonBuiltinError(builtinFilename);
    }

    maybeEmitNativeModuleDeprecation(id);
    const module = loadNativeModule(id, id);
    if (!module) {
      // TODO:
      // throw new ERR_UNKNOWN_BUILTIN_MODULE(filename);
      throw new Error("Unknown built-in module");
    }

    return module.exports;
  }

  if (cachedModule !== undefined) {
    updateChildren(parent, cachedModule, true);
    if (!cachedModule.loaded) {
      return getExportsForCircularRequire(cachedModule);
    }
    return cachedModule.exports;
  }

  // A resolve hook that redirected `require('zlib')` to a file path must
  // not silently fall back to the native module via the original request,
  // and neither must a bare scheme-only name (`require('test')`) that
  // resolved to a package.
  if (
    !SetPrototypeHas(cjsHookResolvedFilenames, filename) &&
    !SetPrototypeHas(schemelessBlockList, request)
  ) {
    maybeEmitNativeModuleDeprecation(filename);
    const mod = loadNativeModule(filename, request);
    if (mod) {
      return mod.exports;
    }
  }
  // Don't call updateChildren(), Module constructor already does.
  const module = cachedModule || new Module(filename, parent);

  if (isMain) {
    process.mainModule = module;
    mainModule = module;
    module.id = ".";
  }

  Module._cache[filename] = module;
  if (parent !== undefined) {
    relativeResolveCache[relResolveCacheIdentifier] = filename;
  }

  const skipMainCatch = isMain && parent === null &&
    globalThis[SymbolFor("denext.skipCjsMainCatch")] === true;
  const loadModule = () => {
    let threw = true;
    try {
      module.load(filename);
      threw = false;
    } finally {
      if (threw) {
        delete Module._cache[filename];
        SetPrototypeDelete(cjsHookResolvedFilenames, filename);
        if (parent !== undefined) {
          delete relativeResolveCache[relResolveCacheIdentifier];
          const children = parent?.children;
          if (ArrayIsArray(children)) {
            const index = ArrayPrototypeIndexOf(children, module);
            if (index !== -1) {
              ArrayPrototypeSplice(children, index, 1);
            }
          }
        }
      } else if (
        module.exports &&
        // Skip Proxy module.exports so the cleanup pass after a circular
        // require doesn't invoke user-visible getPrototypeOf traps. Matches
        // Node's lib/internal/modules/cjs/loader.js behavior.
        !core.isProxy(module.exports) &&
        ObjectGetPrototypeOf(module.exports) ===
          CircularRequirePrototypeWarningProxy
      ) {
        ObjectSetPrototypeOf(module.exports, ObjectPrototype);
      }
    }
  };
  if (skipMainCatch) {
    loadModule();
  } else {
    try {
      loadModule();
    } catch (err) {
      // For a top-level CommonJS throw in the entry module, fire
      // 'uncaughtExceptionMonitor' and 'uncaughtException' synchronously with
      // origin === 'uncaughtException', matching Node.js semantics.
      //
      // Without this, the throw bubbles up to the ESM wrapper that loads the
      // main CJS module, becomes a module evaluation rejection, and is routed
      // through Deno's unhandled-rejection path.
      if (
        isMain &&
        parent === null &&
        typeof process !== "undefined" &&
        typeof process._fatalException === "function"
      ) {
        if (process._fatalException(err)) {
          return module.exports;
        }
        if (err !== null && typeof err === "object") {
          const set = internals._dispatchedFatalErrors;
          if (set !== undefined) set.add(err);
        }
        // denext: in Node mode (`--unstable-node-errors`) the throw ends the
        // program as an uncaught exception, not as the ESM wrapper's rejection,
        // so it is reported as Node reports a synchronous throw.
        if (
          ArrayPrototypeIncludes(
            op_bootstrap_unstable_args(),
            "--unstable-node-errors",
          )
        ) {
          core.reportUnhandledException(err);
        }
      }
      throw err;
    }
  }

  if (isMain && parent === null) {
    core.processTicksAndRejections();
  }

  return module.exports;
};

Module._resolveFilename = function (
  request,
  parent,
  isMain,
  options,
) {
  if (typeof request !== "string") {
    throw new internalErrors.ERR_INVALID_ARG_TYPE(
      "request",
      "string",
      request,
    );
  }

  // Run resolve hooks if registered (and not already inside a hook)
  if (
    hookEntries.length > 0 && !insideResolveHook &&
    // Dynamic import of CJS goes through an internal self-require to execute
    // the CommonJS module. That is not a user resolve operation and Node's
    // registerHooks tests expect only the original import specifier to be
    // observable.
    request !== parent?.filename
  ) {
    const parentURL = normalizeHookParentURL(
      parent?.[kSourceURL] ??
        (parent?.filename
          ? url.pathToFileURL(parent.filename).href
          : undefined),
    );
    const context = {
      conditions: getDefaultHookConditions(false),
      importAttributes: { __proto__: null },
      parentURL,
    };
    const result = executeResolveHookChain(
      request,
      context,
      parent,
      isMain,
      options,
    );
    if (result != null && result.url != null) {
      if (
        options?.[requireResolveOptionsMarker] &&
        StringPrototypeStartsWith(result.url, "node:")
      ) {
        return StringPrototypeSlice(result.url, 5);
      }
      if (StringPrototypeStartsWith(result.url, "file://")) {
        try {
          const filename = url.fileURLToPath(result.url);
          SetPrototypeAdd(cjsHookResolvedFilenames, filename);
          return filename;
        } catch {
          // Virtual file:// URLs may not have valid OS paths (e.g.
          // file:///virtual.js on Windows). Return the URL as-is and
          // let the load hook handle it.
          SetPrototypeAdd(cjsHookResolvedFilenames, result.url);
          return result.url;
        }
      }
      // node: and other schemes returned as-is
      SetPrototypeAdd(cjsHookResolvedFilenames, result.url);
      return result.url;
    }
  }

  if (nativeModuleCanBeRequiredByUsers(request)) {
    return request;
  }

  // Node rejects `require("file://...")`, but bundlers that emit ESM with a
  // `createRequire()` shim (rolldown, esbuild) turn externalized dependencies
  // into absolute `file://` specifiers -- e.g. Vite's config loader, which
  // always bundles the config to ESM under Deno, so a CommonJS config's
  // `require("pkg")` becomes `__require("file:///.../pkg/entry.mjs")`.
  if (StringPrototypeStartsWith(request, "file://")) {
    // A query or fragment can't be represented as a path, and CommonJS has no
    // per-query module identity (`Module._cache` is keyed by the resolved
    // filename), so `?t=1` and `?t=2` would silently share one cache entry.
    // Leave those unresolved rather than returning a stale module. Any literal
    // `?`/`#` in a URL is a delimiter -- in a path they'd be percent-encoded.
    if (
      !StringPrototypeIncludes(request, "?") &&
      !StringPrototypeIncludes(request, "#")
    ) {
      const filename = op_require_as_file_path(request);
      if (filename) {
        // `_findPath` handles extension and directory (index / package "main")
        // resolution, the same as for any other absolute request.
        const resolved = Module._findPath(
          filename,
          [],
          isMain,
          parent?.filename,
        );
        if (resolved) {
          return resolved;
        }
      }
    }
    // Fall through so the failure is reported by the regular lookup, which
    // attaches the require stack to the `MODULE_NOT_FOUND` error.
  }

  if (StringPrototypeStartsWith(request, "node:")) {
    const id = StringPrototypeSlice(request, 5);
    if (id in nativeModuleExports) {
      return request;
    }
    if (hookEntries.length > 0 && !insideResolveHook) {
      return request;
    }
    // `require.resolve("node:unknown")` reports MODULE_NOT_FOUND, unlike
    // `require("node:unknown")` which throws ERR_UNKNOWN_BUILTIN_MODULE from
    // `Module._load`.
    const err = new Error(`Cannot find module '${request}'`);
    err.code = "MODULE_NOT_FOUND";
    throw err;
  }

  let paths;

  if (typeof options === "object" && options !== null) {
    if (ArrayIsArray(options.paths)) {
      // Validate all path entries are strings before using them.
      for (let i = 0; i < options.paths.length; i++) {
        if (typeof options.paths[i] !== "string") {
          throw new internalErrors.ERR_INVALID_ARG_TYPE(
            "options.paths",
            "string",
            options.paths[i],
          );
        }
      }

      const isRelative = op_require_is_request_relative(request);

      if (isRelative) {
        // Resolve relative entries to absolute paths so _findPath can
        // stat them correctly.
        paths = [];
        for (let i = 0; i < options.paths.length; i++) {
          ArrayPrototypePush(
            paths,
            pathResolve(process.cwd(), options.paths[i]),
          );
        }
      } else {
        const fakeParent = new Module("", null);
        paths = [];

        for (let i = 0; i < options.paths.length; i++) {
          const path = options.paths[i];
          fakeParent.paths = Module._nodeModulePaths(path);
          const lookupPaths = Module._resolveLookupPaths(request, fakeParent);

          for (let j = 0; j < lookupPaths.length; j++) {
            if (!ArrayPrototypeIncludes(paths, lookupPaths[j])) {
              ArrayPrototypePush(paths, lookupPaths[j]);
            }
          }
        }
      }
    } else if (options.paths === undefined) {
      paths = Module._resolveLookupPaths(request, parent);
    } else {
      throw new internalErrors.ERR_INVALID_ARG_VALUE(
        "options.paths",
        options.paths,
      );
    }
  } else {
    paths = Module._resolveLookupPaths(request, parent);
  }

  if (parent?.filename) {
    if (request[0] === "#") {
      const maybeResolved = op_require_package_imports_resolve(
        parent.filename,
        request,
        options?.[kHookConditions],
        !!options?.[kHookConditionsImport],
      );
      if (maybeResolved) {
        return maybeResolved;
      }
    }
  }

  // Try module self resolution first
  const parentPath = trySelfParentPath(parent);
  const selfResolved = parentPath != null &&
      !(vfsHandlers !== null && vfsHandlers.isVfsPath(parentPath))
    ? op_require_try_self(
      parentPath,
      request,
      options?.[kHookConditions],
      !!options?.[kHookConditionsImport],
    )
    : undefined;
  if (selfResolved) {
    const cacheKey = request + "\x00" +
      (paths.length === 1 ? paths[0] : ArrayPrototypeJoin(paths, "\x00"));
    Module._pathCache[cacheKey] = selfResolved;
    return selfResolved;
  }

  // Look up the filename first, since that's the cache key.
  const filename = Module._findPath(
    request,
    paths,
    isMain,
    parentPath,
    options?.[kHookConditions],
    options?.[kHookConditionsImport],
  );
  if (filename) {
    return (isMain ? isPreserveSymlinksMain() : isPreserveSymlinks())
      ? filename
      : toRealPath(filename);
  }
  // fallback and attempt to resolve bare specifiers using
  // the global cache when not using --node-modules-dir
  if (
    !usesLocalNodeModulesDir &&
    ArrayIsArray(options?.paths) &&
    request[0] !== "." &&
    request[0] !== "#" &&
    !request.startsWith("file:///") &&
    !op_require_is_request_relative(request) &&
    !op_require_path_is_absolute(request)
  ) {
    try {
      return Module._resolveFilename(request, parent, isMain, {
        ...options,
        paths: undefined,
      });
    } catch {
      // ignore
    }
  }

  if (
    typeof request === "string" &&
    (StringPrototypeEndsWith(request, "$deno$eval.cjs") ||
      StringPrototypeEndsWith(request, "$deno$eval.cts") ||
      StringPrototypeEndsWith(request, "$deno$stdin.cjs") ||
      StringPrototypeEndsWith(request, "$deno$stdin.cts"))
  ) {
    return request;
  }

  const requireStack = [];
  for (let cursor = parent; cursor; cursor = moduleParentCache.get(cursor)) {
    ArrayPrototypePush(requireStack, cursor.filename || cursor.id);
  }
  let message = `Cannot find module '${request}'`;
  if (requireStack.length > 0) {
    message = message + "\nRequire stack:\n- " +
      ArrayPrototypeJoin(requireStack, "\n- ");
  }
  // eslint-disable-next-line no-restricted-syntax
  const err = new Error(message);
  err.code = "MODULE_NOT_FOUND";
  err.requireStack = requireStack;
  throw err;
};

function trySelfParentPath(parent) {
  if (parent == null) {
    return undefined;
  }
  if (typeof parent.filename === "string") {
    return parent.filename;
  }
  if (parent.id === "<repl>" || parent.id === "internal/preload") {
    return path.join(op_fs_cwd(), "repl");
  }
  return undefined;
}

/**
 * Internal CommonJS API to always require modules before requiring the actual
 * one when calling `require("my-module")`. This is used by require hooks such
 * as `ts-node/register`.
 * @param {string[]} requests List of modules to preload
 */
Module._preloadModules = function (requests) {
  if (!ArrayIsArray(requests) || requests.length === 0) {
    return;
  }

  const parent = new Module("internal/preload", null);
  // All requested files must be resolved against cwd
  parent.paths = Module._nodeModulePaths(process.cwd());
  for (let i = 0; i < requests.length; i++) {
    parent.require(requests[i]);
  }
};

Module.prototype.load = function (filename) {
  if (this.loaded) {
    throw new Error("Module already loaded");
  }

  // Canonicalize the path so it's not pointing to the symlinked directory
  // in `node_modules` directory of the referrer.
  // When load hooks are active, the file may not exist on disk (virtual
  // modules), so we fall back to the original filename.
  let hasLoadHooks = false;
  if (!insideLoadHook) {
    for (let i = 0; i < hookEntries.length; i++) {
      if (hookEntries[i].load !== null) {
        hasLoadHooks = true;
        break;
      }
    }
    if (!hasLoadHooks && asyncHooksEntry?.load) {
      hasLoadHooks = true;
    }
  }
  const preserveSymlink = this === mainModule
    ? isPreserveSymlinksMain()
    : isPreserveSymlinks();
  if (preserveSymlink) {
    this.filename = filename;
  } else if (hasLoadHooks) {
    try {
      this.filename = toRealPath(filename);
    } catch {
      this.filename = filename;
    }
  } else {
    this.filename = toRealPath(filename);
  }
  this.paths = Module._nodeModulePaths(pathDirname(this.filename));

  // Run load hooks if registered
  if (hasLoadHooks) {
    {
      let fileUrl;
      if (StringPrototypeStartsWith(this.filename, "node:")) {
        fileUrl = this.filename;
      } else if (
        StringPrototypeStartsWith(this.filename, "file://") ||
        StringPrototypeIncludes(this.filename, "://") ||
        // A resolve hook's URL with no `//` (`virtual:shared`) is a URL too.
        (SetPrototypeHas(cjsHookResolvedFilenames, this.filename) &&
          RegExpPrototypeTest(RE_URL_SCHEME, this.filename) &&
          !isAbsolute(this.filename))
      ) {
        // Already a URL (e.g. from a resolve hook returning a virtual URL)
        fileUrl = this.filename;
      } else {
        fileUrl = url.pathToFileURL(this.filename).href;
      }
      const context = {
        format: getLoadHookFormat(this.filename),
        conditions: getDefaultHookConditions(false),
        importAttributes: { __proto__: null },
      };
      insideLoadHook = true;
      let result;
      try {
        result = executeLoadHookChain(fileUrl, context);
      } finally {
        insideLoadHook = false;
      }
      if (result != null && result.source != null) {
        const format = result.format;
        const source = loadHookSourceToString(result.source);
        if (format === "module") {
          loadESMFromCJS(this, this.filename, source, true);
        } else if (format === "commonjs") {
          this._compile(source, this.filename, "commonjs");
        } else if (format === "json") {
          try {
            this.exports = JSONParse(stripBOM(source));
          } catch (err) {
            err.message = this.filename + ": " + err.message;
            throw err;
          }
        } else if (format === "addon") {
          // As Node's getExtensionForFormat: an addon is loaded from the
          // file, whatever source the hooks produced.
          Module._extensions[".node"](this, this.filename);
        } else {
          // Format unspecified by hooks: honor the file's registered
          // extension handler the way Node.js does, so native addons (.node)
          // and JSON are routed correctly instead of always compiling as
          // CommonJS JavaScript. Those handlers read/ignore the file
          // themselves, so the source already fetched by the hook chain is
          // discarded.
          const extension = findLongestRegisteredExtension(this.filename);
          if (extension === ".node" || extension === ".json") {
            Module._extensions[extension](this, this.filename);
          } else {
            this._compile(source, this.filename, undefined, true);
          }
        }
        this.loaded = true;
        return;
      }
    }
  }

  const extension = findLongestRegisteredExtension(filename);
  Module._extensions[extension](this, this.filename);
  this.loaded = true;

  // TODO: do caching
};

// Loads a module at the given file path. Returns that module's
// `exports` property.
const moduleRequireDc = diagnosticsChannel.tracingChannel("module.require");

Module.prototype.require = function (id) {
  if (typeof id !== "string") {
    throw new internalErrors.ERR_INVALID_ARG_TYPE("id", "string", id);
  }

  if (id === "") {
    throw new internalErrors.ERR_INVALID_ARG_VALUE(
      "id",
      id,
      "must be a non-empty string",
    );
  }
  requireDepth++;
  // `tracingChannel('module.require').traceSync` publishes:
  //   start: { parentFilename, id } before the load
  //   end:   { parentFilename, id, result } on success (in finally)
  //   error: { parentFilename, id, error } when require throws; end still
  //          fires in finally with the error context, matching Node.
  const parentFilename = this.filename;
  try {
    if (moduleRequireDc.hasSubscribers) {
      return moduleRequireDc.traceSync(
        Module._load,
        { parentFilename, id },
        // deno-lint-ignore no-undef
        Module,
        id,
        this,
        /* isMain */ false,
      );
    }
    return Module._load(id, this, /* isMain */ false);
  } finally {
    requireDepth--;
  }
};

const wrapper = [
  "(function (exports, require, module, __filename, __dirname) { ",
  "\n});",
];

export let wrap = function (script) {
  script = script.replace(/^#!.*?\n/, "");
  return `${Module.wrapper[0]}${script}${Module.wrapper[1]}`;
};

let wrapperProxy = new Proxy(wrapper, {
  set(target, property, value, receiver) {
    patched = true;
    return ReflectSet(target, property, value, receiver);
  },

  defineProperty(target, property, descriptor) {
    patched = true;
    return ObjectDefineProperty(target, property, {
      __proto__: null,
      ...descriptor,
    });
  },
});

ObjectDefineProperty(Module, "wrap", {
  get() {
    return wrap;
  },

  set(value) {
    patched = true;
    wrap = value;
  },
});

ObjectDefineProperty(Module, "wrapper", {
  get() {
    return wrapperProxy;
  },

  set(value) {
    patched = true;
    wrapperProxy = value;
  },
});

// The SyntaxError of a CommonJS module that declares a name the CommonJS
// wrapper passes in (one of Node's retry-as-ESM cases).
const CJS_WRAPPER_REDECLARATION =
  /^Identifier '(?:module|exports|require|__filename|__dirname)' has already been declared$/;

function isEsmSyntaxError(error) {
  return error instanceof SyntaxError && (
    StringPrototypeIncludes(
      error.message,
      "Cannot use import statement outside a module",
    ) ||
    StringPrototypeIncludes(error.message, "Unexpected token 'export'")
  );
}

function enrichCJSError(error) {
  if (isEsmSyntaxError(error)) {
    console.error(
      'To load an ES module, set "type": "module" in the package.json or use ' +
        "the .mjs extension.",
    );
  }
}

// denext: Node's on-disk compile cache (`module.enableCompileCache()`,
// `NODE_COMPILE_CACHE`), as Node 26.5.1's `src/compile_cache.cc`, `src/env.cc`
// and `lib/internal/modules/helpers.js`, for the CommonJS loader. Same cache
// layout (`<dir>/<version>-<arch>-<V8 tag>-<uid>/<crc32 of type + file>`),
// file format (five uint32 headers, then V8's code cache) and
// `NODE_DEBUG_NATIVE=COMPILE_CACHE` messages as Node. ES modules are compiled
// by the runtime's module loader with its own code cache and are not stored
// here.
const kCompileCacheStatus = [
  "FAILED",
  "ENABLED",
  "ALREADY_ENABLED",
  "DISABLED",
];
const kCompileCacheFailed = 0;
const kCompileCacheEnabled = 1;
const kCompileCacheAlreadyEnabled = 2;
const kCompileCacheDisabled = 3;
const kCachedCodeCommonJS = 0;
const kCacheMagicNumber = 0x8adfdbb2;
const kCacheHeaderCount = 5;
const kCacheHeaderBytes = kCacheHeaderCount * 4;
// denext: each entry ends with an HMAC-SHA256 under the per-user key (see
// `ext/node/ops/compile_cache.rs`).
const kCacheMacBytes = 32;

const compileCache = {
  initialized: false,
  debug: undefined,
  // The directory with the version tag; "" while the cache is off.
  dir: "",
  portable: false,
  readOnly: false,
  normalizedDir: "",
  entries: new SafeMap(),
  exitHookInstalled: false,
};

function compileCacheGetenv(name) {
  return op_get_env_no_permission_check(name) ?? undefined;
}

function compileCacheIsDebug() {
  if (compileCache.debug === undefined) {
    // Node's `EnabledDebugList::Parse`: comma-separated, case-insensitive,
    // and a part of a category's name enables it.
    const list = compileCacheGetenv("NODE_DEBUG_NATIVE");
    let enabled = false;
    if (list) {
      const parts = StringPrototypeSplit(list, ",");
      for (let i = 0; i < parts.length; i++) {
        const wanted = StringPrototypeToLowerCase(parts[i]);
        if (wanted !== "" && StringPrototypeIncludes("compile_cache", wanted)) {
          enabled = true;
        }
      }
    }
    compileCache.debug = enabled;
  }
  return compileCache.debug;
}

function compileCacheDebug(message) {
  if (compileCacheIsDebug()) {
    core.print(message, true);
  }
}

function compileCacheFs() {
  return nativeModuleExports["fs"];
}

function uint32ToHex(value) {
  return StringPrototypePadStart(
    NumberPrototypeToString(value >>> 0, 16),
    8,
    "0",
  );
}

function compileCacheHash(bytes) {
  return op_zlib_crc32(bytes, 0) >>> 0;
}

function compileCacheKey(filename, type) {
  const typeByte = new Uint8Array(1);
  typeByte[0] = type;
  const crc = op_zlib_crc32(typeByte, 0);
  return op_zlib_crc32(core.encode(filename), crc) >>> 0;
}

function compileCacheTypeName(type) {
  return type === kCachedCodeCommonJS ? "CommonJS" : "ESM";
}

// libuv's message for a failed fs call, as `uv_strerror()` prints it.
function compileCacheStrerror(err) {
  const match = typeof err?.message === "string"
    ? RegExpPrototypeExec(/^[A-Z0-9_]+: ([^,]+)/, err.message)
    : null;
  return match ? match[1] : String(err?.message ?? err);
}

function compileCacheVersionTag(portable) {
  let tag = `${process.version}-${process.arch}-${
    uint32ToHex(op_v8_cached_data_version_tag())
  }`;
  // (the runtime's own read, as Node's: `process.getuid()` would need
  // --allow-sys=uid). Portable compile caches omit the uid suffix.
  if (!portable) {
    const uid = op_node_compile_cache_uid();
    if (uid !== null) {
      tag += `-${uid}`;
    }
  }
  return tag;
}

function compileCacheHandlerEnable(dir, portable, readOnly = false) {
  const tag = compileCacheVersionTag(portable);
  const base = path.resolve(dir);
  const dirWithTag = base + path.sep + tag;
  compileCacheDebug(
    `[compile cache] resolved path ${dir} + ${tag} -> ${dirWithTag}\n`,
  );
  if (process.permission) {
    if (!readOnly && !process.permission.has("fs.write", dirWithTag)) {
      return {
        status: kCompileCacheFailed,
        message:
          `Skipping compile cache because write permission for ${dirWithTag} is not granted`,
        directory: "",
      };
    }
    if (!process.permission.has("fs.read", dirWithTag)) {
      return {
        status: kCompileCacheFailed,
        message:
          `Skipping compile cache because read permission for ${dirWithTag} is not granted`,
        directory: "",
      };
    }
  }
  if (readOnly) {
    let dirExists = false;
    try {
      dirExists = compileCacheFs().statSync(dirWithTag).isDirectory();
    } catch {
      dirExists = false;
    }
    compileCacheDebug(
      `[compile cache] read-only cache directory ${dirWithTag}...${
        dirExists ? "found" : "not found"
      }\n`,
    );
    if (!dirExists) {
      return {
        status: kCompileCacheFailed,
        message: `Read-only cache directory does not exist: ${dirWithTag}`,
        directory: "",
      };
    }
  } else {
    let error;
    try {
      compileCacheFs().mkdirSync(dirWithTag, { recursive: true, mode: 0o700 });
    } catch (err) {
      error = err;
    }
    compileCacheDebug(
      `[compile cache] creating cache directory ${dirWithTag}...${
        error === undefined ? "success" : compileCacheStrerror(error)
      }\n`,
    );
    if (error !== undefined) {
      return {
        status: kCompileCacheFailed,
        message: `Cannot create cache directory: ${
          compileCacheStrerror(error)
        }`,
        directory: "",
      };
    }
  }
  // denext: V8 runs whatever code cache it is given once the source length
  // and flags match, so only a directory nobody but the current user (or
  // root) can write to may hold one.
  let untrusted;
  try {
    untrusted = op_node_compile_cache_untrusted_dir(dirWithTag);
  } catch (err) {
    untrusted = compileCacheStrerror(err);
  }
  if (untrusted) {
    compileCacheDebug(
      `[compile cache] refusing cache directory ${dirWithTag}: ${untrusted}\n`,
    );
    return {
      status: kCompileCacheFailed,
      message: `Cache directory is not safe to use: ${untrusted}`,
      directory: "",
    };
  }
  // denext: entries are authenticated with the per-user key; without it
  // nothing is read or written.
  if (!op_node_compile_cache_key_available()) {
    const message = "Cannot read or create the compile cache key";
    compileCacheDebug(`[compile cache] ${message}\n`);
    return { status: kCompileCacheFailed, message, directory: "" };
  }
  compileCache.dir = dirWithTag;
  compileCache.portable = portable;
  compileCache.readOnly = readOnly;
  if (portable) {
    compileCache.normalizedDir = path.normalize(dirWithTag);
  }
  return { status: kCompileCacheEnabled, message: "", directory: base };
}

// `Environment::EnableCompileCache`.
function compileCacheEnable(dir, portable, readOnly = false) {
  // denext: a compiled program (`deno compile`, a Deno Desktop app) never
  // loads or writes the cache, whoever asks: its code must be the code it
  // was built and signed with, not bytecode from a directory its user (or
  // anyone setting NODE_COMPILE_CACHE) can write.
  if (Deno.build.standalone) {
    const message = "Disabled in a compiled program";
    compileCacheDebug(`[compile cache] ${message}.\n`);
    return { status: kCompileCacheDisabled, message, directory: "" };
  }
  if (compileCacheGetenv("NODE_V8_COVERAGE")) {
    const message = "Disabled because V8 coverage is being collected";
    compileCacheDebug(`[compile cache] ${message}.\n`);
    return { status: kCompileCacheDisabled, message, directory: "" };
  }
  if (compileCacheGetenv("NODE_DISABLE_COMPILE_CACHE") !== undefined) {
    const message = "Disabled by NODE_DISABLE_COMPILE_CACHE";
    compileCacheDebug(`[compile cache] ${message}.\n`);
    return { status: kCompileCacheDisabled, message, directory: "" };
  }
  if (compileCache.dir !== "") {
    return {
      status: kCompileCacheAlreadyEnabled,
      message: "",
      directory: compileCache.dir,
    };
  }
  const result = compileCacheHandlerEnable(dir, portable, readOnly);
  if (
    result.status === kCompileCacheEnabled && !compileCache.exitHookInstalled
  ) {
    compileCache.exitHookInstalled = true;
    // Node persists the cache in an `AtExit` callback; `unload` is
    // dispatched on a normal exit and by `process.exit()`.
    globalThis.addEventListener("unload", compileCacheFlush);
  }
  if (result.message !== "") {
    compileCacheDebug(`[compile cache] ${result.message}\n`);
  }
  return result;
}

// `Environment::InitializeCompileCache`: `NODE_COMPILE_CACHE` turns the cache
// on before any user module is compiled.
function compileCacheInitialize() {
  if (compileCache.initialized) return;
  compileCache.initialized = true;
  const dir = compileCacheGetenv("NODE_COMPILE_CACHE");
  if (!dir) return;
  const portable = compileCacheGetenv("NODE_COMPILE_CACHE_PORTABLE") === "1";
  const readOnly = compileCacheGetenv("NODE_COMPILE_CACHE_READONLY") === "1";
  if (portable) {
    compileCacheDebug("[compile cache] using relative path\n");
  }
  compileCacheEnable(dir, portable, readOnly);
}

function useCompileCache() {
  compileCacheInitialize();
  return compileCache.dir !== "";
}

function compileCacheReadFile(entry) {
  compileCacheDebug(
    `[compile cache] reading cache from ${entry.cacheFilename} for ${
      compileCacheTypeName(entry.type)
    } ${entry.sourceFilename}...`,
  );
  let data;
  try {
    // denext: only a regular file the current user owns (no symlink, FIFO
    // or device), on top of the directory check.
    const stat = compileCacheFs().lstatSync(entry.cacheFilename);
    const uid = op_node_compile_cache_uid();
    if (!stat.isFile() || (uid !== null && stat.uid !== uid)) {
      compileCacheDebug(" not a regular file owned by the current user\n");
      return;
    }
    data = compileCacheFs().readFileSync(entry.cacheFilename);
  } catch (err) {
    compileCacheDebug(` ${compileCacheStrerror(err)}\n`);
    return;
  }
  if (data.length < kCacheHeaderBytes + kCacheMacBytes) {
    compileCacheDebug(`reading header failed, bytes read ${data.length}\n`);
    return;
  }
  const headerBytes = new Uint8Array(kCacheHeaderBytes);
  for (let i = 0; i < kCacheHeaderBytes; i++) headerBytes[i] = data[i];
  const headers = new Uint32Array(headerBytes.buffer);
  compileCacheDebug(
    `[${headers[0]} ${headers[1]} ${headers[2]} ${headers[3]} ${
      headers[4]
    }]...`,
  );
  if (headers[0] !== kCacheMagicNumber) {
    compileCacheDebug(
      `magic number mismatch: expected ${kCacheMagicNumber}, actual ${
        headers[0]
      }\n`,
    );
    return;
  }
  if (headers[1] !== entry.codeSize) {
    compileCacheDebug(
      `code size mismatch: expected ${entry.codeSize}, actual ${headers[1]}\n`,
    );
    return;
  }
  if (headers[3] !== entry.codeHash) {
    compileCacheDebug(
      `code hash mismatch: expected ${entry.codeHash}, actual ${headers[3]}\n`,
    );
    return;
  }
  const cache = new Uint8Array(
    data.buffer,
    data.byteOffset + kCacheHeaderBytes,
    data.length - kCacheHeaderBytes - kCacheMacBytes,
  );
  const mac = new Uint8Array(
    data.buffer,
    data.byteOffset + data.length - kCacheMacBytes,
    kCacheMacBytes,
  );
  if (headers[2] !== cache.length) {
    compileCacheDebug(
      `cache size mismatch: expected ${headers[2]}, actual ${cache.length}\n`,
    );
    return;
  }
  const cacheHash = compileCacheHash(cache);
  if (headers[4] !== cacheHash) {
    compileCacheDebug(
      `cache hash mismatch: expected ${headers[4]}, actual ${cacheHash}\n`,
    );
    return;
  }
  // denext: only an entry this user's runtime wrote for this very source.
  if (
    !op_node_compile_cache_verify(entry.macName, entry.codeBytes, cache, mac)
  ) {
    compileCacheDebug("authentication failed\n");
    return;
  }
  entry.cache = cache;
  compileCacheDebug(` success, size=${cache.length}\n`);
}

// `CompileCacheHandler::GetOrInsert`.
function compileCacheGetOrInsert(code, filename, type) {
  let filePath = filename;
  if (compileCache.portable && path.isAbsolute(filePath)) {
    const relative = path.relative(
      compileCache.normalizedDir,
      path.normalize(filePath),
    );
    if (relative !== "") {
      filePath = relative;
      compileCacheDebug(
        `[compile cache] using relative path ${filePath} from ${compileCache.dir}\n`,
      );
    }
  }
  const key = compileCacheKey(filePath, type);
  const codeBytes = core.encode(code);
  const codeHash = compileCacheHash(codeBytes);
  const loaded = compileCache.entries.get(key);
  if (loaded !== undefined && loaded.codeHash === codeHash) {
    return loaded;
  }
  const entry = {
    codeHash,
    codeSize: codeBytes.length,
    // denext: what the entry's MAC covers besides V8's code cache.
    codeBytes,
    macName: `${type}:${filePath}`,
    cacheKey: key,
    cacheFilename: compileCache.dir + path.sep + uint32ToHex(key),
    sourceFilename: filename,
    cache: null,
    type,
    refreshed: false,
    persisted: false,
  };
  compileCache.entries.set(key, entry);
  compileCacheReadFile(entry);
  return entry;
}

// `CompileCacheHandler::MaybeSave` for a compiled function.
function compileCacheMaybeSave(entry, fn, rejected) {
  compileCacheDebug(
    `[compile cache] V8 code cache for ${
      compileCacheTypeName(entry.type)
    } ${entry.sourceFilename} was ${
      rejected
        ? "rejected"
        : entry.cache === null
        ? "not initialized"
        : "accepted"
    }, `,
  );
  if (entry.cache !== null && !rejected) {
    compileCacheDebug("keeping the in-memory entry\n");
    return;
  }
  if (compileCache.readOnly) {
    compileCacheDebug("skipping because cache is read-only\n");
    return;
  }
  compileCacheDebug(
    `${
      entry.cache === null ? "initializing" : "refreshing"
    } the in-memory entry\n`,
  );
  const cache = op_node_create_function_code_cache(fn);
  if (cache === undefined) return;
  entry.refreshed = true;
  entry.cache = cache;
}

function compileCacheTempName(filename) {
  const chars =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
  let suffix = "";
  for (let i = 0; i < 6; i++) {
    suffix += chars[MathFloor(MathRandom() * chars.length)];
  }
  return `${filename}.${suffix}`;
}

// denext: a temporary file that wasn't renamed over its entry isn't left in
// the cache directory.
function compileCacheUnlinkTemp(tmp) {
  try {
    compileCacheFs().unlinkSync(tmp);
  } catch {
    // Nothing more to do.
  }
}

// `CompileCacheHandler::Persist`: each new or refreshed entry goes to a
// temporary file that is renamed over the cache file.
function compileCachePersistEntry(entry) {
  const fs = compileCacheFs();
  const typeName = compileCacheTypeName(entry.type);
  if (entry.cache === null) {
    compileCacheDebug(
      `[compile cache] skip persisting ${typeName} ${entry.sourceFilename} because the cache was not initialized\n`,
    );
    return;
  }
  if (!entry.refreshed) {
    compileCacheDebug(
      `[compile cache] skip persisting ${typeName} ${entry.sourceFilename} because cache was the same\n`,
    );
    return;
  }
  if (entry.persisted) {
    compileCacheDebug(
      `[compile cache] skip persisting ${typeName} ${entry.sourceFilename} because cache was already persisted\n`,
    );
    return;
  }
  const headers = new Uint32Array(kCacheHeaderCount);
  headers[0] = kCacheMagicNumber;
  headers[1] = entry.codeSize;
  headers[2] = entry.cache.length;
  headers[3] = entry.codeHash;
  headers[4] = compileCacheHash(entry.cache);
  const mac = op_node_compile_cache_mac(
    entry.macName,
    entry.codeBytes,
    entry.cache,
  );
  if (mac.length !== kCacheMacBytes) {
    compileCacheDebug(
      `[compile cache] skip persisting ${typeName} ${entry.sourceFilename} because the compile cache key is unavailable\n`,
    );
    return;
  }
  compileCacheDebug(
    `[compile cache] Creating temporary file for cache of ${entry.sourceFilename} (${typeName})...`,
  );
  const tmp = compileCacheTempName(entry.cacheFilename);
  let fd;
  try {
    fd = fs.openSync(tmp, "wx", 0o600);
  } catch (err) {
    compileCacheDebug(`failed. ${compileCacheStrerror(err)}\n`);
    return;
  }
  compileCacheDebug(` -> ${tmp}\n`);
  compileCacheDebug(
    `[compile cache] writing cache for ${typeName} ${entry.sourceFilename} to temporary file ${tmp} [${
      headers[0]
    } ${headers[1]} ${headers[2]} ${headers[3]} ${headers[4]}]...`,
  );
  try {
    fs.writeSync(fd, new Uint8Array(headers.buffer));
    fs.writeSync(fd, entry.cache);
    fs.writeSync(fd, mac);
  } catch (err) {
    compileCacheDebug(`failed: ${compileCacheStrerror(err)}\n`);
    try {
      fs.closeSync(fd);
    } catch {
      // Already reported the write failure.
    }
    compileCacheUnlinkTemp(tmp);
    return;
  }
  try {
    fs.closeSync(fd);
  } catch (err) {
    compileCacheDebug(`failed: ${compileCacheStrerror(err)}\n`);
    compileCacheUnlinkTemp(tmp);
    return;
  }
  compileCacheDebug("success\n");
  compileCacheDebug(
    `[compile cache] Renaming ${tmp} to ${entry.cacheFilename}...`,
  );
  try {
    fs.renameSync(tmp, entry.cacheFilename);
  } catch (err) {
    compileCacheDebug(`failed: ${compileCacheStrerror(err)}\n`);
    compileCacheUnlinkTemp(tmp);
    return;
  }
  compileCacheDebug("success\n");
  entry.persisted = true;
}

function compileCachePersist() {
  if (compileCache.readOnly) {
    compileCacheDebug("[compile cache] read-only, skipping persistence.\n");
    compileCache.entries.clear();
    return;
  }
  compileCache.entries.forEach(compileCachePersistEntry);
  compileCacheDebug("[compile cache] Clear deserialized cache.\n");
  compileCache.entries.clear();
}

function compileCacheFlush() {
  if (compileCache.dir === "") return;
  compileCachePersist();
}

/**
 * `module.enableCompileCache([options])`.
 * @param {string | { directory?: string, portable?: boolean, readOnly?: boolean } | undefined} options
 * @returns {{ status: number, message?: string, directory?: string }}
 */
export function enableCompileCache(options) {
  let portable;
  let readOnly;
  let directory;
  if (typeof options === "object" && options !== null) {
    ({ directory, portable, readOnly } = options);
  } else {
    directory = options;
  }
  if (directory === undefined) {
    // denext: the default is a per-user directory under the Deno cache, not
    // Node's `<os.tmpdir()>/node-compile-cache`, so a program that may write
    // the temporary directory can't plant entries for another one.
    directory = compileCacheGetenv("NODE_COMPILE_CACHE") ||
      op_node_compile_cache_default_dir();
    if (directory == null) {
      if (!Deno.build.standalone) {
        return {
          status: kCompileCacheFailed,
          message: "Cannot resolve the Deno cache directory",
        };
      }
      directory = "";
    }
  }
  if (portable === undefined) {
    portable = compileCacheGetenv("NODE_COMPILE_CACHE_PORTABLE") === "1";
  }
  if (readOnly === undefined) {
    readOnly = compileCacheGetenv("NODE_COMPILE_CACHE_READONLY") === "1";
  }
  if (typeof directory !== "string") {
    throw new internalErrors.ERR_INVALID_ARG_TYPE(
      "cacheDir",
      "string",
      directory,
    );
  }
  compileCacheInitialize();
  const native = compileCacheEnable(
    directory,
    portable === true,
    readOnly === true,
  );
  const result = { status: native.status };
  if (native.message) result.message = native.message;
  if (native.directory) result.directory = native.directory;
  return result;
}

/**
 * `module.getCompileCacheDir()`.
 * @returns {string | undefined}
 */
export function getCompileCacheDir() {
  return useCompileCache() ? compileCache.dir : undefined;
}

/**
 * `module.flushCompileCache()`.
 * @param {boolean} [keepDeserializedCache]
 */
export function flushCompileCache(keepDeserializedCache) {
  if (
    typeof keepDeserializedCache !== "boolean" &&
    keepDeserializedCache !== undefined
  ) {
    throw new internalErrors.ERR_INVALID_ARG_TYPE(
      "keepDeserializedCache",
      "boolean",
      keepDeserializedCache,
    );
  }
  compileCacheInitialize();
  compileCacheDebug("[compile cache] module.flushCompileCache() requested.\n");
  compileCacheFlush();
  compileCacheDebug("[compile cache] module.flushCompileCache() finished.\n");
}

const compileCacheStatus = ObjectCreate(null);
for (let i = 0; i < kCompileCacheStatus.length; ++i) {
  compileCacheStatus[kCompileCacheStatus[i]] = i;
}
ObjectFreeze(compileCacheStatus);
export const constants = ObjectFreeze({
  __proto__: null,
  compileCacheStatus,
});

Module.enableCompileCache = enableCompileCache;
Module.getCompileCacheDir = getCompileCacheDir;
Module.flushCompileCache = flushCompileCache;
Module.constants = constants;

function wrapSafe(
  filename,
  content,
  cjsModuleInstance,
  format,
) {
  let f;
  let err;

  if (patched) {
    ({ 0: f, 1: err } = core.evalContext(
      Module.wrap(content),
      url.pathToFileURL(filename).toString(),
      [format !== "module"],
    ));
  } else if (useCompileCache()) {
    const entry = compileCacheGetOrInsert(
      content,
      filename,
      kCachedCodeCommonJS,
    );
    try {
      const { 0: fn, 1: rejected } = op_node_compile_cjs_function(
        content,
        url.pathToFileURL(filename).toString(),
        format !== "module",
        [
          "exports",
          "require",
          "module",
          "__filename",
          "__dirname",
        ],
        entry.cache ?? undefined,
      );
      f = fn;
      compileCacheMaybeSave(entry, fn, rejected);
    } catch (thrown) {
      err = { thrown };
    }
  } else {
    ({ 0: f, 1: err } = core.compileFunction(
      content,
      url.pathToFileURL(filename).toString(),
      [format !== "module"],
      [
        "exports",
        "require",
        "module",
        "__filename",
        "__dirname",
      ],
    ));
  }
  if (err) {
    if (process.mainModule === cjsModuleInstance) {
      enrichCJSError(err.thrown);
    }
    throw err.thrown;
  }
  return f;
}

Module.prototype._compile = function (
  content,
  filename,
  format,
  sourceFromHook = false,
) {
  const useSourceImport = sourceFromHook ||
    SetPrototypeDelete(cjsHookResolvedFilenames, filename);
  if (format === "module") {
    return loadESMFromCJS(this, filename, content, useSourceImport);
  }

  let compiledWrapper;
  try {
    compiledWrapper = wrapSafe(filename, content, this, format);
  } catch (err) {
    if (
      isRequireModuleEnabled() &&
      format !== "commonjs" && err instanceof SyntaxError &&
      (op_require_can_parse_as_esm(content) || isEsmSyntaxError(err))
    ) {
      // denext: a .js file that only fails as CommonJS because it declares
      // one of the wrapper's names (`const require = ...`) has no ESM syntax
      // for the module loader to detect, which would load it as CommonJS
      // again (an empty, half-loaded module). Compile its source as the ES
      // module Node retries it as.
      const redeclaresWrapperName =
        RegExpPrototypeExec(CJS_WRAPPER_REDECLARATION, err.message) !== null &&
        (StringPrototypeEndsWith(filename, ".js") ||
          StringPrototypeEndsWith(filename, ".cjs"));
      return loadESMFromCJS(
        this,
        filename,
        content,
        useSourceImport || redeclaresWrapperName,
      );
    }
    throw err;
  }

  trackCjsModuleForSourceMap(this, filename);

  const dirname = pathDirname(filename);
  const require = makeRequireFunction(this);
  const exports = this.exports;
  const thisValue = exports;
  if (requireDepth === 0) {
    statCache = new SafeMap();
  }

  if (hasInspectBrk && !hasBrokenOnInspectBrk) {
    hasBrokenOnInspectBrk = true;
    op_require_break_on_next_statement();
  }

  const result = compiledWrapper.call(
    thisValue,
    exports,
    require,
    this,
    filename,
    dirname,
  );
  if (requireDepth === 0) {
    statCache = null;
  }
  return result;
};

Module._extensions[".js"] = function (module, filename) {
  // We don't define everything on Module.extensions in
  // order to prevent probing for these files
  if (
    StringPrototypeEndsWith(filename, ".js") ||
    StringPrototypeEndsWith(filename, ".ts") ||
    StringPrototypeEndsWith(filename, ".jsx") ||
    StringPrototypeEndsWith(filename, ".tsx")
  ) {
    return loadMaybeCjs(module, filename);
  } else if (StringPrototypeEndsWith(filename, ".mts")) {
    return loadESMFromCJS(module, filename);
  } else if (StringPrototypeEndsWith(filename, ".cts")) {
    return loadCjs(module, filename);
  } else {
    return loadMaybeCjs(module, filename);
  }
};

// denext: registered, but not enumerable: Node's Module._extensions lists
// only ".js", ".json" and ".node", and those are the extensions a require()
// without one probes for ("./x" never finds "x.mjs" or "x.cjs").
function defineHiddenExtension(extension, loader) {
  ObjectDefineProperty(Module._extensions, extension, {
    __proto__: null,
    value: loader,
    writable: true,
    enumerable: false,
    configurable: true,
  });
}
defineHiddenExtension(".cjs", loadCjs);
defineHiddenExtension(".mjs", loadESMFromCJS);
defineHiddenExtension(".wasm", loadESMFromCJS);

// better-sqlite3 is a nan addon (built against Node's V8 C++ ABI), which
// Deno can't load. The package's entry modules resolve to an implementation
// of its API over node:sqlite instead (DENEXT.md item 51), unless
// DENO_NO_BETTER_SQLITE3_COMPAT is set.
const BETTER_SQLITE3_ENTRY =
  /^(.*[\\/]better-sqlite3(?:[\\/][^\\/]+)?)[\\/]lib[\\/](index|database|sqlite-error)\.js$/;
let betterSqlite3OptedOut;

function isBetterSqlite3OptedOut() {
  if (betterSqlite3OptedOut === undefined) {
    const value = op_get_env_no_permission_check(
      "DENO_NO_BETTER_SQLITE3_COMPAT",
    );
    betterSqlite3OptedOut = value != null && value !== "" && value !== "0";
  }
  return betterSqlite3OptedOut;
}

function maybeBetterSqlite3Override(filename) {
  const match = RegExpPrototypeExec(BETTER_SQLITE3_ENTRY, filename);
  if (match === null) return undefined;
  if (isBetterSqlite3OptedOut()) return undefined;
  const sep = StringPrototypeIncludes(match[1], "/") ? "/" : "\\";
  const pkg = op_require_read_package_scope(match[1] + sep + "package.json");
  if (pkg?.name !== "better-sqlite3") return undefined;
  const { Database, SqliteError } = core.loadExtScript(
    "ext:deno_node/internal/better_sqlite3.js",
  );
  return match[2] === "sqlite-error" ? SqliteError : Database;
}

// better-sqlite3's addon file, `better_sqlite3.node` (or the install's
// placeholder of that name), inside a better-sqlite3 package: a loader that
// evaluates the package's JavaScript itself (Jest's module registry) loads it
// through `bindings`, and gets the implementation's addon shape.
const BETTER_SQLITE3_ADDON = /[\\/]better_sqlite3\.node$/;
// how far `bindings`' candidates sit below the package root
// (lib/binding/node-v<abi>-<platform>-<arch>/, compiled/<v>/<platform>/<arch>/)
const BETTER_SQLITE3_ADDON_DEPTH = 5;

function maybeBetterSqlite3Addon(filename) {
  if (RegExpPrototypeExec(BETTER_SQLITE3_ADDON, filename) === null) {
    return undefined;
  }
  if (isBetterSqlite3OptedOut()) return undefined;
  const sep = StringPrototypeIncludes(filename, "/") ? "/" : "\\";
  let dir = filename;
  for (let i = 0; i <= BETTER_SQLITE3_ADDON_DEPTH; i++) {
    const index = StringPrototypeLastIndexOf(dir, sep);
    if (index <= 0) return undefined;
    dir = StringPrototypeSlice(dir, 0, index);
    const pkg = op_require_read_package_scope(dir + sep + "package.json");
    // the nearest package.json decides
    if (pkg != null) {
      if (pkg.name !== "better-sqlite3") return undefined;
      return core.loadExtScript(
        "ext:deno_node/internal/better_sqlite3.js",
      ).createAddon();
    }
  }
  return undefined;
}

// node-pty is a native addon (`pty.node`, `conpty.node`, a `spawn-helper`),
// built at install or shipped prebuilt. On Unix the package's entry module
// resolves to an implementation of its API over `Deno.openPty` (DENEXT.md
// item 261) whatever the package carries: the package's own JavaScript reads
// the terminal through `tty.ReadStream(fd)`, which the runtime cannot do for
// an arbitrary fd, so with its addon loaded `spawn` started the child and
// never delivered its output or exit (DENEXT.md item 274). When the package
// carries the addon, the entry's `native` export is that addon, loaded on
// first access through the package's own path (`--allow-ffi`, like any addon;
// `null` without it): an app that calls the addon directly depends on that
// (DENEXT.md item 268). On Windows a package that carries the addon loads it
// through its own code, as Node does (item 268); without one the runtime's
// implementation answers. DENO_NO_NODE_PTY_COMPAT=1 opts out of all of it.
const NODE_PTY_ENTRY =
  /^(.*[\\/]node-pty(?:[\\/][^\\/]+)?)[\\/]lib[\\/]index\.js$/;
// where node-pty's `loadNativeModule` (lib/utils.js) looks for its addon,
// in its order: each below the package root, then below `lib/` (a bundled
// copy); the addon is `pty` (Unix, winpty) or `conpty` (ConPTY on Windows).
const NODE_PTY_ADDON_DIRS = [
  ["build", "Release"],
  ["build", "Debug"],
  ["prebuilds"], // + `<platform>-<arch>`
];
let nodePtyOptedOut;

function isNodePtyOptedOut() {
  if (nodePtyOptedOut === undefined) {
    const value = op_get_env_no_permission_check("DENO_NO_NODE_PTY_COMPAT");
    nodePtyOptedOut = value != null && value !== "" && value !== "0";
  }
  return nodePtyOptedOut;
}

/**
 * The addon the node-pty package at `root` carries for this platform, the
 * first where its loader looks, or `undefined` without one.
 */
function nodePtyAddon(root, sep) {
  const platform = process.platform;
  const names = platform === "win32" ? ["conpty", "pty"] : ["pty"];
  const prebuildDir = `${platform}-${process.arch}`;
  const bases = [root, root + sep + "lib"];
  for (let i = 0; i < NODE_PTY_ADDON_DIRS.length; i++) {
    let dir = ArrayPrototypeJoin(NODE_PTY_ADDON_DIRS[i], sep);
    if (NODE_PTY_ADDON_DIRS[i].length === 1) dir += sep + prebuildDir;
    for (let j = 0; j < bases.length; j++) {
      for (let k = 0; k < names.length; k++) {
        const addon = bases[j] + sep + dir + sep + names[k] + ".node";
        try {
          if (op_require_stat(addon) === 0) return addon;
        } catch {
          // unreadable (a read permission the package's own code would also
          // lack): not an addon the package can load
        }
      }
    }
  }
  return undefined;
}

/**
 * node-pty's `native` export on Unix: the package's addon at `addon`, loaded
 * on first access as the package would (`module.require`, so it is the same
 * module the package's own files get). Without `--allow-ffi` for it, or when
 * it does not load, `null`, as without an addon: an ES module import reads
 * every named export, and a program that only spawns must neither need
 * `--allow-ffi` nor be prompted for it.
 */
function defineNodePtyNative(exports, module, addon) {
  let native;
  ObjectDefineProperty(exports, "native", {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      if (native !== undefined) return native;
      native = null;
      try {
        const query = core.ops.op_query_permission;
        if (
          query === undefined ||
          query({ name: "ffi", path: addon })?.state === "granted"
        ) {
          native = module.require(addon);
        }
      } catch {
        // not a loadable addon: as without one
      }
      return native;
    },
    set(value) {
      native = value;
    },
  });
}

function maybeNodePtyOverride(filename, module) {
  const match = RegExpPrototypeExec(NODE_PTY_ENTRY, filename);
  if (match === null) return undefined;
  if (isNodePtyOptedOut()) return undefined;
  const sep = StringPrototypeIncludes(match[1], "/") ? "/" : "\\";
  const pkg = op_require_read_package_scope(match[1] + sep + "package.json");
  if (pkg?.name !== "node-pty") return undefined;
  const addon = nodePtyAddon(match[1], sep);
  if (addon !== undefined && process.platform === "win32") return undefined;
  const { spawn, fork, createTerminal, open, native } = core.loadExtScript(
    "ext:deno_node/internal/node_pty.js",
  );
  const exports = { spawn, fork, createTerminal, open, native };
  if (addon !== undefined) defineNodePtyNative(exports, module, addon);
  return exports;
}

function loadMaybeCjs(module, filename) {
  const override = maybeBetterSqlite3Override(filename) ??
    maybeNodePtyOverride(filename, module);
  if (override !== undefined) {
    module.exports = override;
    return;
  }
  let format;
  if (vfsHandlers !== null && vfsHandlers.isVfsPath(filename)) {
    if (StringPrototypeEndsWith(filename, ".js")) {
      const pkgType = vfsHandlers.getNearestParentPackageJSONType(filename);
      if (pkgType === "module") {
        format = "module";
      } else if (pkgType === "commonjs") {
        format = "commonjs";
      } else {
        format = undefined;
      }
    } else {
      format = "commonjs";
    }
  } else if (
    loadedFsModule !== null &&
    loadedFsModule.readFileSync !== originalFsReadFileSync
  ) {
    format = undefined;
  } else {
    format = op_require_is_maybe_cjs(filename) ? undefined : "module";
  }
  const content = readModuleFile(filename);
  module._compile(content, filename, format);
}

// The format Node's CommonJS loader gives a require() load hook
// (Module._extensions['.js'] / getExtensionForFormat): "json", "addon",
// "commonjs" / "module" by extension, and for .js the nearest package.json's
// "type", or undefined when it has none, so the source is then compiled with
// CommonJS-or-ESM detection as without hooks.
function getLoadHookFormat(filename) {
  if (StringPrototypeEndsWith(filename, ".json")) return "json";
  if (StringPrototypeEndsWith(filename, ".node")) return "addon";
  if (
    StringPrototypeEndsWith(filename, ".mjs") ||
    StringPrototypeEndsWith(filename, ".mts")
  ) {
    return "module";
  }
  if (
    StringPrototypeEndsWith(filename, ".cjs") ||
    StringPrototypeEndsWith(filename, ".cts")
  ) {
    return "commonjs";
  }
  if (StringPrototypeEndsWith(filename, ".wasm")) return "wasm";
  if (StringPrototypeEndsWith(filename, ".js")) {
    const type = nearestPackageJsonType(filename);
    if (type === "module" || type === "commonjs") return type;
  }
  return undefined;
}

// The "type" of the nearest package.json, looked up as Node's
// TraverseParent (src/node_modules.cc) does: each parent directory of the
// file up to, but not including, the root, stopping at a node_modules
// directory.
function nearestPackageJsonType(filename) {
  if (vfsHandlers !== null && vfsHandlers.isVfsPath(filename)) {
    const t = vfsHandlers.getNearestParentPackageJSONType(filename);
    return t === kVfsLoaderNoResult || t === "none" ? undefined : t;
  }
  let currentPath = filename;
  while (true) {
    currentPath = pathDirname(currentPath);
    if (!hasParentPath(currentPath)) return undefined;
    if (
      StringPrototypeEndsWith(currentPath, "/node_modules") ||
      StringPrototypeEndsWith(currentPath, "\\node_modules")
    ) {
      return undefined;
    }
    let pkg;
    try {
      pkg = op_require_read_package_scope(
        pathResolve(currentPath, "package.json"),
      );
    } catch {
      // No read permission there: same as no package.json.
    }
    if (pkg) return pkg.type;
  }
}

function hasParentPath(path) {
  // Module filenames are absolute; a relative one has nothing to walk.
  if (path === "" || path === ".") return false;
  try {
    return pathDirname(path) !== path;
  } catch {
    // The root ("/", "C:\\"): op_require_path_dirname has no parent for it.
    return false;
  }
}

function loadCjs(module, filename) {
  const content = readModuleFile(filename);
  module._compile(content, filename, "commonjs");
}

// Walks the chain of first-requiring parents, innermost first. The chain is
// the require() stack at first load and so is acyclic, but a `seen` guard
// keeps a corrupted cache from spinning here forever.
function getRequireStack(parent) {
  const requireStack = [];
  const seen = new SafeSet();
  for (let cursor = parent; cursor; cursor = moduleParentCache.get(cursor)) {
    if (SetPrototypeHas(seen, cursor)) break;
    SetPrototypeAdd(seen, cursor);
    ArrayPrototypePush(requireStack, cursor.filename || cursor.id);
  }
  return requireStack;
}

function _throwRequireAsyncModule(specifier, module) {
  // Use moduleParentCache directly to avoid triggering the module.parent
  // deprecation getter when --pending-deprecation is set.
  const parentModule = module ? moduleParentCache.get(module) : undefined;
  const parent = parentModule?.filename ?? "<unknown>";
  throw new internalErrors.ERR_REQUIRE_ASYNC_MODULE(
    specifier,
    parent,
    getRequireStack(parentModule),
  );
}

// The CommonJS globals an ES module may reference by mistake.
const CJS_GLOBAL_LIKE = [
  "require",
  "module",
  "exports",
  "__filename",
  "__dirname",
];

// As Node's explainCommonJSGlobalLikeNotDefinedError
// (lib/internal/modules/esm/module_job.js): a ReferenceError for a CommonJS
// global in an ES module says it is an ES module, and why when a "type":
// "module" package.json makes its .js file one.
function explainCommonJSGlobalLikeNotDefinedError(e, filename) {
  if (
    e === null || typeof e !== "object" || e.name !== "ReferenceError" ||
    typeof e.message !== "string"
  ) {
    return;
  }
  const message = e.message;
  let isGlobalLike = false;
  for (let i = 0; i < CJS_GLOBAL_LIKE.length; i++) {
    if (message === `${CJS_GLOBAL_LIKE[i]} is not defined`) {
      isGlobalLike = true;
      break;
    }
  }
  if (!isGlobalLike) return;
  e.message += " in ES module scope";
  if (StringPrototypeStartsWith(e.message, "require ")) {
    e.message += ", you can use import instead";
  }
  if (StringPrototypeEndsWith(filename, ".js")) {
    const pjsonPath = nearestPackageJsonPathWithType(filename, "module");
    if (pjsonPath !== undefined) {
      e.message +=
        "\nThis file is being treated as an ES module because it has a " +
        `'.js' file extension and '${pjsonPath}' contains ` +
        '"type": "module". To treat it as a CommonJS script, rename it ' +
        "to use the '.cjs' file extension.";
    }
  }
}

// The path of the nearest package.json (as nearestPackageJsonType walks), when
// its "type" is `type`.
function nearestPackageJsonPathWithType(filename, type) {
  let currentPath = filename;
  while (true) {
    currentPath = pathDirname(currentPath);
    if (!hasParentPath(currentPath)) return undefined;
    if (
      StringPrototypeEndsWith(currentPath, "/node_modules") ||
      StringPrototypeEndsWith(currentPath, "\\node_modules")
    ) {
      return undefined;
    }
    const pjsonPath = pathResolve(currentPath, "package.json");
    let pkg;
    try {
      pkg = op_require_read_package_scope(pjsonPath);
    } catch {
      // No read permission there: same as no package.json.
    }
    if (pkg) return pkg.type === type ? pjsonPath : undefined;
  }
}

const kHookedCjsExportsSym = SymbolFor("denext.hookedCjsExports");
const kJsIdentifierRegex = /^[A-Za-z_$][A-Za-z0-9_$]*$/;

function isUnderNodeModules(filepath) {
  if (typeof filepath !== "string") return false;
  return StringPrototypeIncludes(filepath, "/node_modules/") ||
    StringPrototypeIncludes(filepath, "\\node_modules\\");
}

let requireModuleWarningEmitted = false;
function maybeEmitRequireModuleWarning(module, filename) {
  if (requireModuleWarningEmitted) return;
  const mode = getTraceRequireModuleMode();
  if (!mode) return;
  const parent = module ? moduleParentCache.get(module) : undefined;
  let shouldEmit = false;
  if (mode === "no-node-modules") {
    if (parent) {
      shouldEmit = !isUnderNodeModules(parent.filename);
    } else {
      shouldEmit = !isUnderNodeModules(filename);
    }
  } else if (mode === "all") {
    shouldEmit = true;
  }
  if (!shouldEmit) return;
  requireModuleWarningEmitted = true;
  let prefix = "";
  if (parent) {
    let from = parent.filename || parent.id;
    const to = module?.id || filename;
    if (from === "internal/preload") {
      from = "--require";
    } else if (from === "<repl>") {
      from = "The REPL";
    } else if (from === ".") {
      from = "The entry point";
    } else if (from) {
      from = `CommonJS module ${from}`;
    }
    if (from && to) {
      prefix = `${from} is loading ES Module ${to} using require().\n`;
    }
  }
  process.emitWarning(
    `${prefix}Support for loading ES Module in require() is an experimental feature and might change at any time`,
    "ExperimentalWarning",
  );
}

function preloadHookedEsmDeps(parentUrl, source, seen) {
  const re = new RegExp(kStaticImportSpecRegex.source, "g");
  let m;
  while ((m = RegExpPrototypeExec(re, source)) !== null) {
    const depSpec = m[2];
    let resolvedUrl;
    try {
      const res = executeEsmResolveHookChain(depSpec, {
        conditions: getDefaultHookConditions(true),
        importAttributes: { __proto__: null },
        parentURL: normalizeHookParentURL(parentUrl),
      });
      resolvedUrl = res?.url ?? null;
    } catch {
      resolvedUrl = null;
    }
    if (!resolvedUrl) {
      try {
        resolvedUrl = op_module_default_resolve(depSpec, parentUrl);
      } catch {
        continue;
      }
    }
    if (
      StringPrototypeStartsWith(resolvedUrl, "node:") ||
      SetPrototypeHas(seen, resolvedUrl)
    ) {
      continue;
    }
    SetPrototypeAdd(seen, resolvedUrl);
    let depPath = null;
    if (StringPrototypeStartsWith(resolvedUrl, "file://")) {
      try {
        depPath = url.fileURLToPath(resolvedUrl);
      } catch {
        depPath = null;
      }
    }
    const defaultFormat = depPath !== null
      ? getLoadHookFormat(depPath)
      : undefined;
    let loadRes = null;
    try {
      const chainRes = executeEsmLoadHookChain(resolvedUrl, {
        format: defaultFormat,
        importAttributes: { __proto__: null },
      });
      loadRes = chainRes?.result ?? null;
    } catch {
      loadRes = null;
    }
    const depFormat = loadRes?.format ?? defaultFormat;
    let depSource = loadRes?.source != null
      ? loadHookSourceToString(loadRes.source)
      : undefined;
    if (depSource === undefined && depPath !== null) {
      try {
        depSource = op_require_read_file(depPath);
      } catch {
        continue;
      }
    }
    if (depSource === undefined) continue;
    if (
      depFormat === "commonjs" ||
      (depFormat === undefined && depPath !== null &&
        StringPrototypeEndsWith(depPath, ".cjs"))
    ) {
      const modId = depPath ?? resolvedUrl;
      let mod = Module._cache[modId];
      if (!mod) {
        mod = new Module(modId, null);
        mod.filename = modId;
        mod.paths = depPath !== null
          ? Module._nodeModulePaths(pathDirname(depPath))
          : [];
        Module._cache[modId] = mod;
        mod._compile(depSource, modId, "commonjs", false);
        mod.loaded = true;
      }
      const store = globalThis[kHookedCjsExportsSym] ??
        (globalThis[kHookedCjsExportsSym] = ObjectCreate(null));
      store[resolvedUrl] = mod.exports;
      let wrapper =
        `const __e = globalThis[Symbol.for("denext.hookedCjsExports")][${
          JSONStringify(resolvedUrl)
        }];\nexport default __e;\n`;
      if (mod.exports !== null && typeof mod.exports === "object") {
        const keys = ObjectKeys(mod.exports);
        for (let i = 0; i < keys.length; i++) {
          const k = keys[i];
          if (k !== "default" && RegExpPrototypeTest(kJsIdentifierRegex, k)) {
            wrapper += `export const ${k} = __e[${JSONStringify(k)}];\n`;
          }
        }
      }
      op_import_sync_with_source(resolvedUrl, wrapper);
    } else {
      preloadHookedEsmDeps(resolvedUrl, depSource, seen);
      op_import_sync_with_source(resolvedUrl, depSource);
    }
  }
}

function loadESMFromCJS(module, filename, code, sourceFromHook = false) {
  if (!isRequireModuleEnabled() && !sourceFromHook) {
    const err = new Error(
      `require() of ES Module ${filename} not supported.\n` +
        `Instead change the require of ${
          op_require_path_basename(filename)
        } to a dynamic import() which is available in all CommonJS modules.`,
    );
    err.code = "ERR_REQUIRE_ESM";
    throw err;
  }
  maybeEmitRequireModuleWarning(module, filename);
  const specifier = url.pathToFileURL(filename).toString();
  if (vfsHandlers !== null && vfsHandlers.isVfsPath(filename)) {
    if (code === undefined) {
      code = vfsHandlers.readModuleFileSync(filename, "utf8");
    }
    sourceFromHook = true;
    preloadVfsEsmDeps(vfsHandlers, specifier, code, new SafeSet([specifier]));
  } else if (
    sourceFromHook && code !== undefined &&
    (hookEntries.length > 0 || asyncHooksEntry?.resolve ||
      asyncHooksEntry?.load)
  ) {
    preloadHookedEsmDeps(specifier, code, new SafeSet([specifier]));
  }
  let namespace;
  try {
    namespace = sourceFromHook && code !== undefined
      ? op_import_sync_with_source(specifier, code)
      : op_import_sync(specifier);
  } catch (e) {
    if (
      e instanceof Error &&
      StringPrototypeIncludes(
        e.message,
        "Top-level await is not allowed in synchronous evaluation",
      )
    ) {
      _throwRequireAsyncModule(specifier, module);
    }
    explainCommonJSGlobalLikeNotDefinedError(e, filename);
    throw e;
  }
  if (ObjectHasOwn(namespace, "module.exports")) {
    module.exports = namespace["module.exports"];
  } else {
    module.exports = namespace;
  }
}

function stripBOM(content) {
  if (StringPrototypeCharCodeAt(content, 0) === 0xfeff) {
    content = StringPrototypeSlice(content, 1);
  }
  return content;
}

// Native extension for .json
Module._extensions[".json"] = function (module, filename) {
  const content = readModuleFile(filename);

  try {
    module.exports = JSONParse(stripBOM(content));
  } catch (err) {
    err.message = filename + ": " + err.message;
    throw err;
  }
};

// Async hooks wrappers for NAPI - called from Rust via V8 function calls.
function napiAsyncHooksEmitInit(asyncId, type, triggerAsyncId, resource) {
  internalAsyncHooksEmitInit(asyncId, type, triggerAsyncId, resource);
}
function napiAsyncHooksEmitBefore(asyncId) {
  internalAsyncHooksEmitBefore(asyncId);
}
function napiAsyncHooksEmitAfter(asyncId) {
  internalAsyncHooksEmitAfter(asyncId);
}
function napiAsyncHooksEmitDestroy(asyncId) {
  internalAsyncHooksEmitDestroy(asyncId);
}

// Native extension for .node
Module._extensions[".node"] = function (module, filename) {
  const betterSqlite3Addon = maybeBetterSqlite3Addon(filename);
  if (betterSqlite3Addon !== undefined) {
    module.exports = betterSqlite3Addon;
    return;
  }
  if (filename.endsWith("cpufeatures.node")) {
    throw new Error("Using cpu-features module is currently not supported");
  }
  try {
    module.exports = op_napi_open(
      filename,
      globalThis,
      buffer.Buffer.from,
      reportError,
      napiAsyncHooksEmitInit,
      napiAsyncHooksEmitBefore,
      napiAsyncHooksEmitAfter,
      napiAsyncHooksEmitDestroy,
    );
  } catch (err) {
    if (
      err instanceof TypeError &&
      typeof err.message === "string" &&
      StringPrototypeStartsWith(err.message, "dlopen(")
    ) {
      const dlopenErr = new Error(err.message);
      dlopenErr.code = "ERR_DLOPEN_FAILED";
      throw dlopenErr;
    }
    throw err;
  }
};

function createRequireFromPath(filename, sourceURL) {
  const proxyPath = op_require_proxy_path(filename) ?? filename;
  const mod = new Module(proxyPath);
  mod.filename = proxyPath;
  mod.paths = Module._nodeModulePaths(mod.path);
  if (sourceURL !== undefined) {
    // Preserve the original URL (with query/hash) for resolve hooks'
    // `context.parentURL`, which would otherwise lose those parts via
    // pathToFileURL(filename).
    mod[kSourceURL] = sourceURL;
  }
  return makeRequireFunction(mod);
}

function makeRequireFunction(mod) {
  const require = function require(path) {
    return mod.require(path);
  };

  function resolve(request, options) {
    options = options == null ? {} : { __proto__: null, ...options };
    options[requireResolveOptionsMarker] = true;
    return Module._resolveFilename(request, mod, false, options);
  }

  require.resolve = resolve;

  function paths(request) {
    return Module._resolveLookupPaths(request, mod);
  }

  resolve.paths = paths;
  // Use ObjectDefineProperty so user-installed Object.prototype.main setters
  // are not invoked when require() is constructed. Mirrors setOwnProperty()
  // in Node's lib/internal/modules/helpers.js.
  ObjectDefineProperty(require, "main", {
    __proto__: null,
    configurable: true,
    enumerable: true,
    value: mainModule,
    writable: true,
  });
  // Enable support to add extra extension types.
  require.extensions = Module._extensions;
  require.cache = Module._cache;

  return require;
}

// Matches to:
// - /foo/...
// - \foo\...
// - C:/foo/...
// - C:\foo\...
const RE_START_OF_ABS_PATH = /^([/\\]|[a-zA-Z]:[/\\])/;
const RE_URL_SCHEME = /^[a-zA-Z][a-zA-Z\d+\-.]*:/;

function isAbsolute(filenameOrUrl) {
  return RE_START_OF_ABS_PATH.test(filenameOrUrl);
}

// Match Node's error reason (see lib/internal/modules/cjs/loader.js).
const kCreateRequireError =
  "must be a file URL object, file URL string, or absolute path string";

function createRequire(filenameOrUrl) {
  let fileUrlStr;
  if (filenameOrUrl instanceof URL) {
    if (filenameOrUrl.protocol !== "file:") {
      throw new internalErrors.ERR_INVALID_ARG_VALUE(
        "filename",
        filenameOrUrl,
        kCreateRequireError,
      );
    }
    fileUrlStr = filenameOrUrl.toString();
  } else if (typeof filenameOrUrl === "string") {
    if (!filenameOrUrl.startsWith("file:") && !isAbsolute(filenameOrUrl)) {
      throw new internalErrors.ERR_INVALID_ARG_VALUE(
        "filename",
        filenameOrUrl,
        kCreateRequireError,
      );
    }
    fileUrlStr = filenameOrUrl;
  } else {
    throw new internalErrors.ERR_INVALID_ARG_VALUE(
      "filename",
      filenameOrUrl,
      kCreateRequireError,
    );
  }
  const filename = op_require_as_file_path(fileUrlStr) ?? fileUrlStr;
  return createRequireFromPath(filename, fileUrlStr);
}

function isBuiltin(moduleName) {
  if (typeof moduleName !== "string") {
    return false;
  }

  if (StringPrototypeStartsWith(moduleName, "node:")) {
    moduleName = StringPrototypeSlice(moduleName, 5);
  } else if (SetPrototypeHas(schemelessBlockList, moduleName)) {
    // These are only builtins with the "node:" scheme
    // see https://github.com/nodejs/node/blob/73025c4dec042e344eeea7912ed39f7b7c4a3991/test/parallel/test-module-isBuiltin.js#L14
    return false;
  }

  if (moduleName === "bench" || moduleName === "bench/reporters") {
    if (!getOptionValue("--experimental-bench")) {
      return false;
    }
  }

  return moduleName in nativeModuleExports &&
    !StringPrototypeStartsWith(moduleName, "internal/");
}

function getBuiltinModule(id) {
  if (typeof id !== "string") {
    throw new internalErrors.ERR_INVALID_ARG_TYPE("id", "string", id);
  }
  if (!isBuiltin(id)) {
    return undefined;
  }

  if (StringPrototypeStartsWith(id, "node:")) {
    // Slice 'node:' prefix
    id = StringPrototypeSlice(id, 5);
  }

  const mod = loadNativeModule(id, id);
  if (mod) {
    return mod.exports;
  }

  return undefined;
}

Module.isBuiltin = isBuiltin;

Module.createRequire = createRequire;

function packageNameFromBareSpecifier(specifier) {
  if (
    op_require_is_request_relative(specifier) ||
    isAbsolute(specifier) ||
    RegExpPrototypeTest(RE_URL_SCHEME, specifier)
  ) {
    return null;
  }

  const parts = StringPrototypeSplit(specifier, "/");
  if (parts[0] === "") {
    return null;
  }
  if (StringPrototypeStartsWith(parts[0], "@")) {
    if (parts.length < 2 || parts[1] === "") {
      return specifier;
    }
    return `${parts[0]}/${parts[1]}`;
  }
  return parts[0];
}

function findClosestPackageJSON(filePath) {
  let currentPath = stat(filePath) === 1 ? filePath : pathDirname(filePath);

  while (true) {
    const packageJsonPath = pathResolve(currentPath, "package.json");
    if (op_require_read_package_scope(packageJsonPath)) {
      return toRealPath(packageJsonPath);
    }

    const parentPath = pathDirname(currentPath);
    if (parentPath === currentPath) {
      return undefined;
    }
    currentPath = parentPath;
  }
}

function basePathFromFileURLOrPath(base) {
  if (base instanceof URL) {
    if (base.protocol !== "file:") {
      throw new internalErrors.ERR_INVALID_URL_SCHEME("file");
    }
    return op_require_as_file_path(base.href);
  }
  if (typeof base !== "string") {
    throw new internalErrors.ERR_INVALID_ARG_TYPE("base", "string", base);
  }
  if (StringPrototypeStartsWith(base, "file:")) {
    return op_require_as_file_path(base);
  }
  return base;
}

function findPackageJSONForBareSpecifier(packageName, base) {
  if (base === undefined) {
    return undefined;
  }

  const basePath = basePathFromFileURLOrPath(base);
  const baseDir = stat(basePath) === 1 ? basePath : pathDirname(basePath);
  const parent = new Module("", null);
  parent.filename = pathResolve(baseDir, "$deno$find_package_json.js");
  parent.paths = Module._nodeModulePaths(baseDir);
  const lookupPaths = Module._resolveLookupPaths(packageName, parent);

  if (lookupPaths === null) {
    return undefined;
  }

  for (let i = 0; i < lookupPaths.length; i++) {
    const lookupPath = lookupPaths[i];
    const candidatePackageJsonPaths = [
      pathResolve(lookupPath, packageName, "package.json"),
      pathResolve(lookupPath, "package.json"),
    ];
    for (let j = 0; j < candidatePackageJsonPaths.length; j++) {
      const packageJsonPath = candidatePackageJsonPaths[j];
      if (op_require_read_package_scope(packageJsonPath)) {
        return toRealPath(packageJsonPath);
      }
    }
  }
  return undefined;
}

function pathFromResolvedFileUrl(resolved) {
  if (!StringPrototypeStartsWith(resolved, "file:")) {
    throw new internalErrors.ERR_INVALID_URL_SCHEME("file");
  }
  return op_require_as_file_path(resolved);
}

function resolveSpecifierForPackageJSON(specifier, base) {
  if (specifier instanceof URL) {
    return specifier.href;
  }
  specifier = String(specifier);
  if (StringPrototypeStartsWith(specifier, "file:")) {
    return specifier;
  }
  if (RegExpPrototypeTest(RE_URL_SCHEME, specifier)) {
    return specifier;
  }

  let parentURL = "data:";
  if (base !== undefined) {
    if (base instanceof URL) {
      parentURL = base.href;
    } else if (typeof base === "string") {
      parentURL = StringPrototypeStartsWith(base, "file:")
        ? base
        : url.pathToFileURL(pathResolve(base)).href;
    } else {
      throw new internalErrors.ERR_INVALID_ARG_TYPE("base", "string", base);
    }
  }
  if (
    specifier === "." || specifier === ".." ||
    StringPrototypeStartsWith(specifier, "./") ||
    StringPrototypeStartsWith(specifier, "../")
  ) {
    return new url.URL(specifier, parentURL).href;
  }
  try {
    return op_module_default_resolve(specifier, parentURL);
  } catch {
    return new url.URL(specifier, parentURL).href;
  }
}

function findPackageJSON(specifier, base = undefined) {
  if (specifier === undefined) {
    throw new internalErrors.ERR_MISSING_ARGS("specifier");
  }
  const specifierString = specifier instanceof URL
    ? specifier.href
    : String(specifier);
  const packageName = packageNameFromBareSpecifier(specifierString);
  if (packageName !== null) {
    const packageJsonPath = findPackageJSONForBareSpecifier(packageName, base);
    if (packageJsonPath !== undefined) {
      return packageJsonPath;
    }
  }

  const resolved = resolveSpecifierForPackageJSON(specifier, base);
  const filePath = pathFromResolvedFileUrl(resolved);
  return findClosestPackageJSON(filePath);
}

Module.findPackageJSON = findPackageJSON;

Module._initPaths = function () {
  const isWindows = process.platform === "win32";
  const nodePath = compileCacheGetenv("NODE_PATH");
  const paths = [];
  if (nodePath) {
    const delimiter = isWindows ? ";" : ":";
    const parts = StringPrototypeSplit(nodePath, delimiter);
    for (let i = 0; i < parts.length; i++) {
      if (parts[i]) {
        ArrayPrototypePush(paths, parts[i]);
      }
    }
  }
  const initPaths = op_require_init_paths();
  for (let i = 0; i < initPaths.length; i++) {
    if (initPaths[i] && !ArrayPrototypeIncludes(paths, initPaths[i])) {
      ArrayPrototypePush(paths, initPaths[i]);
    }
  }
  const homeDir = isWindows
    ? compileCacheGetenv("USERPROFILE")
    : compileCacheGetenv("HOME");
  if (homeDir) {
    const nm = path.resolve(homeDir, ".node_modules");
    const nl = path.resolve(homeDir, ".node_libraries");
    if (!ArrayPrototypeIncludes(paths, nm)) ArrayPrototypePush(paths, nm);
    if (!ArrayPrototypeIncludes(paths, nl)) ArrayPrototypePush(paths, nl);
  }
  const execPath = process.execPath;
  if (execPath) {
    const prefixDir = isWindows
      ? path.resolve(execPath, "..")
      : path.resolve(execPath, "..", "..");
    const prefixLibNode = path.resolve(prefixDir, "lib", "node");
    if (!ArrayPrototypeIncludes(paths, prefixLibNode)) {
      ArrayPrototypePush(paths, prefixLibNode);
    }
  }
  modulePaths = paths;
  modulePathsInitialized = true;
  globalPaths = ArrayPrototypeSlice(modulePaths);
};

function syncBuiltinESMExports() {}

Module.syncBuiltinESMExports = syncBuiltinESMExports;

// Mostly used by tools like ts-node.
function defaultRunMain(main = process.argv[1]) {
  inRunMain = true;
  try {
    return Module._load(main, null, true);
  } finally {
    inRunMain = false;
  }
}
Module.runMain = defaultRunMain;

Module.Module = Module;

nativeModuleExports.module = Module;

// Modules that emit a deprecation warning the first time they are required via
// the CJS loader (`require('_stream_readable')` etc.). Maps the module name to
// [message, code]. Matches Node's `BuiltinModule#compileForPublicLoader` --
// `process.getBuiltinModule()` does NOT trigger these warnings.
const deprecatedNativeModules = ObjectCreate(null);
deprecatedNativeModules._tls_common = [
  "The _tls_common module is deprecated. Use `node:tls` instead.",
  "DEP0192",
];
deprecatedNativeModules._tls_wrap = [
  "The _tls_wrap module is deprecated. Use `node:tls` instead.",
  "DEP0192",
];
deprecatedNativeModules._stream_duplex = [
  "The _stream_duplex module is deprecated. Use `node:stream` instead.",
  "DEP0193",
];
deprecatedNativeModules._stream_passthrough = [
  "The _stream_passthrough module is deprecated. Use `node:stream` instead.",
  "DEP0193",
];
deprecatedNativeModules._stream_readable = [
  "The _stream_readable module is deprecated. Use `node:stream` instead.",
  "DEP0193",
];
deprecatedNativeModules._stream_transform = [
  "The _stream_transform module is deprecated. Use `node:stream` instead.",
  "DEP0193",
];
deprecatedNativeModules._stream_writable = [
  "The _stream_writable module is deprecated. Use `node:stream` instead.",
  "DEP0193",
];
deprecatedNativeModules.punycode = [
  "The `punycode` module is deprecated. Please use a userland " +
  "alternative instead.",
  "DEP0040",
];

const emittedNativeModuleDeprecations = new SafeSet();
function maybeEmitNativeModuleDeprecation(request) {
  const deprecation = deprecatedNativeModules[request];
  if (deprecation === undefined) return;
  if (SetPrototypeHas(emittedNativeModuleDeprecations, request)) return;
  SetPrototypeAdd(emittedNativeModuleDeprecations, request);
  process.emitWarning(
    deprecation[0],
    "DeprecationWarning",
    deprecation[1],
  );
}

function loadNativeModule(_id, request) {
  if (nativeModulePolyfill.has(request)) {
    return nativeModulePolyfill.get(request);
  }
  const modExports = nativeModuleExports[request];
  if (modExports) {
    const nodeMod = new Module(request);
    nodeMod.exports = modExports;
    nodeMod.loaded = true;
    nativeModulePolyfill.set(request, nodeMod);
    return nodeMod;
  }
  return undefined;
}

// Whether `request`, a specifier without the `node:` scheme, names a builtin.
function nativeModuleCanBeRequiredByUsers(request) {
  // `in` rather than bracket access avoids triggering the lazy getters
  // installed by `defineLazyNativeModule`.
  return request in nativeModuleExports &&
    !SetPrototypeHas(schemelessBlockList, request);
}

/**
 * Whether `require("node:<id>")` may load builtin `id`. Like Node.js, the
 * `internal/*` modules are not exposed under the `node:` scheme unless
 * `--expose-internals` is set.
 * @param {string} id
 */
function isUserRequirableBuiltinId(id) {
  return id in nativeModuleExports &&
    (!StringPrototypeStartsWith(id, "internal/") ||
      internalOptions.getOptionValue("--expose-internals") ||
      ArrayPrototypeIncludes(getNodeCliFlags(), "--expose-internals"));
}

/**
 * The error for loading a `node:` URL that a resolve hook returned but that
 * isn't a user-requirable builtin, when no load hook supplied its source.
 * Node.js treats such a URL like any other hook-resolved location and fails
 * reading it as a file; mirror that error.
 * @param {string} url
 */
function hookResolvedNonBuiltinError(url) {
  const err = new Error(`ENOENT: no such file or directory, open '${url}'`);
  err.errno = -2;
  err.code = "ENOENT";
  err.syscall = "open";
  err.path = url;
  return err;
}

function hasResolveHooks() {
  for (let i = 0; i < hookEntries.length; i++) {
    if (hookEntries[i].resolve !== null) {
      return true;
    }
  }
  return false;
}

function hasEsmLoadHooks() {
  for (let i = 0; i < hookEntries.length; i++) {
    if (hookEntries[i].load !== null) {
      return true;
    }
  }
  return Boolean(asyncHooksEntry?.load);
}

/** @param specifier {string} */
function packageSpecifierSubPath(specifier) {
  let parts = StringPrototypeSplit(specifier, "/");
  if (StringPrototypeStartsWith(parts[0], "@")) {
    parts = ArrayPrototypeSlice(parts, 2);
  } else {
    parts = ArrayPrototypeSlice(parts, 1);
  }
  return ArrayPrototypeJoin(parts, "/");
}

// VLQ Base64 decoding for source maps
const BASE64_CHARS =
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const BASE64_LOOKUP = new Int32Array(128);
for (let i = 0; i < 128; i++) BASE64_LOOKUP[i] = -1;
for (let i = 0; i < BASE64_CHARS.length; i++) {
  BASE64_LOOKUP[StringPrototypeCharCodeAt(BASE64_CHARS, i)] = i;
}

const VLQ_BASE_SHIFT = 5;
const VLQ_BASE = 1 << VLQ_BASE_SHIFT; // 32
const VLQ_BASE_MASK = VLQ_BASE - 1; // 31
const VLQ_CONTINUATION_BIT = VLQ_BASE; // 32

/**
 * Decode a single VLQ value from a string iterator.
 * @param {string} str
 * @param {{ pos: number }} iter
 * @returns {number}
 */
function decodeVLQ(str, iter) {
  let result = 0;
  let shift = 0;
  let digit;
  do {
    if (iter.pos >= str.length) {
      return 0;
    }
    const charCode = StringPrototypeCharCodeAt(str, iter.pos++);
    digit = BASE64_LOOKUP[charCode];
    if (digit === -1) {
      return 0;
    }
    result += (digit & VLQ_BASE_MASK) << shift;
    shift += VLQ_BASE_SHIFT;
  } while (digit & VLQ_CONTINUATION_BIT);

  // The sign is encoded in the least significant bit
  const negative = result & 1;
  // Use unsigned right shift, so that the 32nd bit is properly shifted
  // to the 31st, and the 32nd becomes unset.
  result >>>= 1;
  if (!negative) {
    return result;
  }
  // We need to OR here to ensure the 32nd bit (the sign bit in an Int32) is
  // always set for negative numbers. If `result` were 1, (meaning `negative`
  // is true and all other bits were zeros), `result` would now be 0. But -0
  // doesn't flip the 32nd bit as intended.
  return -result | (1 << 31);
}

const kSourceMapFirstEntry = Symbol("kFirstEntry");
const kSourceMapScopes = Symbol("kScopes");

/**
 * Parse VLQ-encoded source map mappings string into an array of mapping entries.
 * @param {string} mappings
 * @param {string[]} sources
 * @param {string[]} names
 * @param {string} sourceRoot
 * @returns {Array<{generatedLine: number, generatedColumn: number, originalSource: string | undefined, originalLine: number | undefined, originalColumn: number | undefined, name: string | undefined}>}
 */
function parseMappings(mappings, sources, names, sourceRoot) {
  const entries = [];
  if (!mappings || typeof mappings !== "string") return entries;

  let generatedLine = 0;
  let previousGeneratedColumn = 0;
  let previousOriginalLine = 0;
  let previousOriginalColumn = 0;
  let previousSource = 0;
  let previousName = 0;
  const iter = { pos: 0 };

  while (iter.pos < mappings.length) {
    const ch = mappings[iter.pos];
    if (ch === ";") {
      generatedLine++;
      previousGeneratedColumn = 0;
      iter.pos++;
      continue;
    }
    if (ch === ",") {
      iter.pos++;
      continue;
    }

    // Decode segment: generatedColumn, [sourceIndex, originalLine, originalColumn, [nameIndex]]
    const generatedColumn = previousGeneratedColumn + decodeVLQ(mappings, iter);
    previousGeneratedColumn = generatedColumn;

    // Check if there are more fields (source mapping)
    if (
      iter.pos < mappings.length &&
      mappings[iter.pos] !== "," &&
      mappings[iter.pos] !== ";"
    ) {
      const sourceIndex = previousSource + decodeVLQ(mappings, iter);
      previousSource = sourceIndex;

      const originalLine = previousOriginalLine +
        decodeVLQ(mappings, iter);
      previousOriginalLine = originalLine;

      const originalColumn = previousOriginalColumn +
        decodeVLQ(mappings, iter);
      previousOriginalColumn = originalColumn;

      let source = sourceIndex >= 0 && sourceIndex < sources.length
        ? sources[sourceIndex]
        : undefined;
      if (
        typeof source === "string" &&
        sourceRoot && !StringPrototypeStartsWith(source, "/") &&
        !RegExpPrototypeTest(/^\w+:\/\//, source)
      ) {
        source = sourceRoot + source;
      }

      let name = undefined;
      // Check for optional name index
      if (
        iter.pos < mappings.length &&
        mappings[iter.pos] !== "," &&
        mappings[iter.pos] !== ";"
      ) {
        const nameIndex = previousName + decodeVLQ(mappings, iter);
        previousName = nameIndex;
        if (names && nameIndex >= 0 && nameIndex < names.length) {
          name = names[nameIndex];
        }
      }

      ArrayPrototypePush(entries, {
        generatedLine,
        generatedColumn,
        originalSource: source,
        originalLine,
        originalColumn,
        name,
      });
    } else {
      // Unmapped segment (only generatedColumn): marks code after it unmapped.
      ArrayPrototypePush(entries, {
        generatedLine,
        generatedColumn,
        originalSource: undefined,
        originalLine: undefined,
        originalColumn: undefined,
        name: undefined,
      });
    }
  }

  return entries;
}

/**
 * Compare two source map entries for sorting/binary search.
 */
function compareEntries(a, b) {
  if (a.generatedLine !== b.generatedLine) {
    return a.generatedLine - b.generatedLine;
  }
  return a.generatedColumn - b.generatedColumn;
}

/**
 * Binary search for the entry that contains the given generated position,
 * matching Node.js's SourceMap.prototype.findEntry semantics.
 */
function findEntryInMappings(entries, line, column) {
  let first = 0;
  let count = entries.length;
  if (count === 0) {
    return null;
  }
  while (count > 1) {
    const step = count >> 1;
    const middle = first + step;
    const entry = entries[middle];
    if (
      line < entry.generatedLine ||
      (line === entry.generatedLine && column < entry.generatedColumn)
    ) {
      count = step;
    } else {
      first = middle;
      count -= step;
    }
  }
  if (
    first === 0 &&
    (line < entries[0].generatedLine ||
      (line === entries[0].generatedLine &&
        column < entries[0].generatedColumn))
  ) {
    return null;
  }
  return entries[first];
}

function cloneSourceMapV3(payload) {
  internalValidators.validateObject(payload, "payload");
  const cloned = { ...payload };
  const keys = ObjectKeys(cloned);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (ArrayIsArray(cloned[key])) {
      cloned[key] = ArrayPrototypeSlice(cloned[key]);
    }
  }
  return cloned;
}

/**
 * SourceMap class implementing Node.js's module.SourceMap API.
 * @see https://nodejs.org/api/module.html#class-modulesourcemap
 */
class SourceMap {
  #payload;
  #lineLengths;
  #mappings;

  /**
   * @param {object} payload - Source Map V3 payload object
   * @param {{ lineLengths?: number[] }} [options]
   */
  constructor(payload, options) {
    this.#payload = cloneSourceMapV3(payload);
    const lineLengths = options?.lineLengths;
    this.#lineLengths = ArrayIsArray(lineLengths) && lineLengths.length
      ? ArrayPrototypeSlice(lineLengths)
      : undefined;

    // Parse mappings - handle both regular and index source maps
    this.#mappings = this.#parseMap(this.#payload);
    // Sort entries by generated position
    ArrayPrototypeSort(this.#mappings, compareEntries);
  }

  /**
   * Parse source map payload into mapping entries.
   * Handles both regular source maps and index source maps (with sections).
   */
  #parseMap(payload) {
    if (payload.sections) {
      // Index Source Map V3
      const entries = [];
      const sections = payload.sections;
      for (let i = 0; i < sections.length; i++) {
        const section = sections[i];
        const offset = section.offset;
        internalValidators.validateInt32(offset.line, "section.offset.line", 0);
        internalValidators.validateInt32(
          offset.column,
          "section.offset.column",
          0,
        );
        const map = section.map;
        const sectionEntries = parseMappings(
          map.mappings,
          map.sources || [],
          map.names || [],
          map.sourceRoot || "",
        );
        // Apply section offset
        for (let j = 0; j < sectionEntries.length; j++) {
          const entry = sectionEntries[j];
          entry.generatedLine += offset.line;
          if (entry.generatedLine === offset.line) {
            entry.generatedColumn += offset.column;
          }
          ArrayPrototypePush(entries, entry);
        }
      }
      return entries;
    }

    return parseMappings(
      payload.mappings,
      payload.sources || [],
      payload.names || [],
      payload.sourceRoot || "",
    );
  }

  /**
   * Getter for the payload used to construct the SourceMap instance.
   * Returns a clone of the original payload.
   */
  get payload() {
    return cloneSourceMapV3(this.#payload);
  }

  get [kSourceMapFirstEntry]() {
    if (this.#mappings.length === 0) return {};
    const entry = this.#mappings[0];
    return {
      generatedLine: entry.generatedLine,
      generatedColumn: entry.generatedColumn,
      originalSource: entry.originalSource,
      originalLine: entry.originalLine,
      originalColumn: entry.originalColumn,
      name: entry.name,
    };
  }

  /**
   * Getter for line lengths, if provided in the constructor options.
   */
  get lineLengths() {
    return this.#lineLengths
      ? ArrayPrototypeSlice(this.#lineLengths)
      : undefined;
  }

  /**
   * Given a 0-indexed line offset and column offset in the generated source,
   * returns an object representing the SourceMap range in the original file
   * if found, or an empty object if not.
   *
   * @param {number} lineOffset - Zero-indexed line number in generated source
   * @param {number} columnOffset - Zero-indexed column number in generated source
   * @returns {{ generatedLine: number, generatedColumn: number, originalSource: string | undefined, originalLine: number | undefined, originalColumn: number | undefined, name: string | undefined } | {}}
   */
  findEntry(lineOffset, columnOffset) {
    if (this.#mappings.length === 0) return {};
    const entry = findEntryInMappings(this.#mappings, lineOffset, columnOffset);
    if (!entry) return {};
    return {
      generatedLine: entry.generatedLine,
      generatedColumn: entry.generatedColumn,
      originalSource: entry.originalSource,
      originalLine: entry.originalLine,
      originalColumn: entry.originalColumn,
      name: entry.name,
    };
  }

  /**
   * Given 1-indexed lineNumber and columnNumber from a call site in the generated
   * source, find the corresponding call site location in the original source.
   *
   * @param {number} lineNumber - 1-indexed line number
   * @param {number} columnNumber - 1-indexed column number
   * @returns {{ name?: string, fileName: string, lineNumber: number, columnNumber: number } | {}}
   */
  findOrigin(lineNumber, columnNumber) {
    const entry = this.findEntry(lineNumber - 1, columnNumber - 1);
    if (
      entry.originalSource === undefined ||
      entry.originalLine === undefined ||
      entry.originalColumn === undefined ||
      entry.generatedLine === undefined ||
      entry.generatedColumn === undefined
    ) {
      return {};
    }
    const lineOffset = lineNumber - entry.generatedLine;
    const columnOffset = columnNumber - entry.generatedColumn;
    return {
      name: entry.name,
      fileName: entry.originalSource,
      lineNumber: entry.originalLine + lineOffset,
      columnNumber: entry.originalColumn + columnOffset,
    };
  }
}

// Cache for findSourceMap: path -> SourceMap | null (null means checked but not found)
const sourceMapCache = new SafeMap();
const cjsSourceMapTokens = new SafeMap();
const reclaimedCjsSourceMaps = new SafeSet();
const cjsSourceMapRegistry = new SafeFinalizationRegistry(({ path, token }) => {
  if (cjsSourceMapTokens.get(path) === token) {
    cjsSourceMapTokens.delete(path);
    sourceMapCache.delete(path);
    SetPrototypeAdd(reclaimedCjsSourceMaps, path);
  }
});

function trackCjsModuleForSourceMap(mod, filename) {
  if (typeof filename !== "string" || filename.length === 0) return;
  let resolvedPath;
  try {
    resolvedPath = op_require_path_resolve([filename]);
  } catch {
    return;
  }
  SetPrototypeDelete(reclaimedCjsSourceMaps, resolvedPath);
  const token = ObjectCreate(null);
  cjsSourceMapTokens.set(resolvedPath, token);
  cjsSourceMapRegistry.register(mod, { path: resolvedPath, token });
}

function getOriginalSourceFromPayload(payload, originalSourcePath) {
  if (!payload || typeof payload !== "object") return undefined;
  if (ArrayIsArray(payload.sources) && ArrayIsArray(payload.sourcesContent)) {
    const idx = ArrayPrototypeIndexOf(payload.sources, originalSourcePath);
    if (idx !== -1) {
      return payload.sourcesContent[idx];
    }
  }
  if (ArrayIsArray(payload.sections)) {
    for (let i = 0; i < payload.sections.length; i++) {
      const found = getOriginalSourceFromPayload(
        payload.sections[i]?.map,
        originalSourcePath,
      );
      if (found !== undefined) return found;
    }
  }
  return undefined;
}

function getSourceLine(sourceMap, originalSourcePath, originalLine) {
  const source = getOriginalSourceFromPayload(
    sourceMap.payload,
    originalSourcePath,
  );
  if (typeof source !== "string") {
    return undefined;
  }
  const lines = RegExpPrototypeSymbolSplit(
    /\r?\n|[\u2028\u2029]/,
    source,
    originalLine + 1,
  );
  return lines[originalLine];
}

// Regex to match //# sourceMappingURL=<url> or //@ sourceMappingURL=<url>
const SOURCE_MAP_URL_RE =
  /\/\/[#@]\s*sourceMappingURL\s*=\s*(\S+)\s*(?:\n|\r\n?)?$/;

/**
 * Extract the sourceMappingURL from the last non-empty line of content.
 * @param {string} content
 * @returns {string | null}
 */
function extractSourceMapUrl(content) {
  // Search backwards from the end for the sourceMappingURL comment.
  // The comment must appear in the last non-empty line.
  const match = RegExpPrototypeExec(SOURCE_MAP_URL_RE, content);
  return match ? match[1] : null;
}

/**
 * Resolve a source map from a sourceMappingURL.
 * Handles both inline data URIs and external file references.
 * @param {string} url - The sourceMappingURL value
 * @param {string} filePath - The path of the file containing the reference
 * @returns {object | null} - Parsed source map payload or null
 */
function resolveSourceMapPayload(url, filePath) {
  // Handle inline base64 data URIs
  if (StringPrototypeStartsWith(url, "data:")) {
    const dataUrlMatch = StringPrototypeMatch(
      url,
      /^data:application\/json;(?:charset=utf-?8;)?base64,(.+)$/,
    );
    if (dataUrlMatch) {
      try {
        const decoded = atob(dataUrlMatch[1]);
        return JSONParse(decoded);
      } catch {
        return null;
      }
    }
    return null;
  }

  // Handle external source map files
  try {
    let mapPath;
    if (
      StringPrototypeStartsWith(url, "/") ||
      RegExpPrototypeTest(/^[a-zA-Z]:\\/, url)
    ) {
      // Absolute path
      mapPath = url;
    } else {
      // Relative path - resolve against the source file's directory
      const dir = op_require_path_dirname(filePath);
      mapPath = op_require_path_resolve([dir, url]);
    }
    const mapContent = op_require_read_file(mapPath);
    if (mapContent) {
      return JSONParse(mapContent);
    }
  } catch {
    // File not found or invalid JSON - return null
  }
  return null;
}

/**
 * @param {string} path
 * @returns {SourceMap | undefined}
 */
export function findSourceMap(path) {
  // Normalize the path to avoid duplicate cache entries for equivalent paths
  // (e.g. "/foo/bar.js" vs "/foo/./bar.js")
  path = op_require_path_resolve([path]);

  if (
    SetPrototypeHas(reclaimedCjsSourceMaps, path) &&
    Module._cache[path] === undefined
  ) {
    return undefined;
  }

  if (sourceMapCache.has(path)) {
    const cached = sourceMapCache.get(path);
    return cached === null ? undefined : cached;
  }

  try {
    const content = op_require_read_file(path);
    if (!content) {
      sourceMapCache.set(path, null);
      return undefined;
    }

    const url = extractSourceMapUrl(content);
    if (!url) {
      sourceMapCache.set(path, null);
      return undefined;
    }

    const payload = resolveSourceMapPayload(url, path);
    if (!payload) {
      sourceMapCache.set(path, null);
      return undefined;
    }

    // Compute lineLengths from the source file content
    const lines = StringPrototypeSplit(
      StringPrototypeReplace(content, /\n$/, ""),
      "\n",
    );
    const lineLengths = [];
    for (let i = 0; i < lines.length; i++) {
      ArrayPrototypePush(lineLengths, lines[i].length);
    }

    const sourceMap = new SourceMap(payload, { lineLengths });
    sourceMapCache.set(path, sourceMap);
    return sourceMap;
  } catch {
    sourceMapCache.set(path, null);
    return undefined;
  }
}

Module.findSourceMap = findSourceMap;
Module.SourceMap = SourceMap;

// denext: the runtime maps stack traces through source maps itself; these
// keep the settings Node's API reports.
let sourceMapsSupport = {
  __proto__: null,
  enabled: true,
  nodeModules: false,
  generatedCode: false,
};

/**
 * Node's `module.setSourceMapsSupport()`.
 * @param {boolean} enabled
 * @param {{ nodeModules?: boolean, generatedCode?: boolean }} [options]
 */
export function setSourceMapsSupport(enabled, options = { __proto__: null }) {
  internalValidators.validateBoolean(enabled, "enabled");
  internalValidators.validateObject(options, "options");
  const { nodeModules = false, generatedCode = false } = options;
  internalValidators.validateBoolean(nodeModules, "options.nodeModules");
  internalValidators.validateBoolean(generatedCode, "options.generatedCode");
  sourceMapsSupport = {
    __proto__: null,
    enabled,
    nodeModules: enabled && nodeModules,
    generatedCode: enabled && generatedCode,
  };
}

/**
 * Node's `module.getSourceMapsSupport()`.
 * @returns {{ enabled: boolean, nodeModules: boolean, generatedCode: boolean }}
 */
export function getSourceMapsSupport() {
  return {
    enabled: sourceMapsSupport.enabled,
    nodeModules: sourceMapsSupport.nodeModules,
    generatedCode: sourceMapsSupport.generatedCode,
  };
}

Module.setSourceMapsSupport = setSourceMapsSupport;
Module.getSourceMapsSupport = getSourceMapsSupport;

/**
 * @param {string} code
 * @param {{ mode?: "strip" | "transform", sourceMap?: boolean, sourceUrl?: string }} [options]
 * @returns {string}
 */
export function stripTypeScriptTypes(code, options = undefined) {
  if (typeof code !== "string") {
    throw new internalErrors.ERR_INVALID_ARG_TYPE("code", "string", code);
  }
  if (
    options !== undefined &&
    (typeof options !== "object" || options === null)
  ) {
    throw new internalErrors.ERR_INVALID_ARG_TYPE("options", "object", options);
  }

  const mode = options?.mode ?? "strip";
  if (mode !== "strip" && mode !== "transform") {
    throw new internalErrors.ERR_INVALID_ARG_VALUE(
      "options.mode",
      mode,
      "must be one of: 'strip', 'transform'",
    );
  }

  if (
    options?.sourceMap !== undefined &&
    typeof options.sourceMap !== "boolean"
  ) {
    throw new internalErrors.ERR_INVALID_ARG_TYPE(
      "options.sourceMap",
      "boolean",
      options.sourceMap,
    );
  }
  if (
    options?.sourceUrl !== undefined &&
    typeof options.sourceUrl !== "string"
  ) {
    throw new internalErrors.ERR_INVALID_ARG_TYPE(
      "options.sourceUrl",
      "string",
      options.sourceUrl,
    );
  }

  const sourceMap = options?.sourceMap === true;
  if (mode === "strip" && sourceMap) {
    throw new internalErrors.ERR_INVALID_ARG_VALUE(
      "options.sourceMap",
      sourceMap,
      "must be one of: false, undefined",
    );
  }

  let result;
  try {
    result = op_node_strip_typescript_types(code, mode, sourceMap);
  } catch (err) {
    if (mode === "strip") {
      const syntaxError = new SyntaxError(err.message);
      syntaxError.code = "ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX";
      throw syntaxError;
    }
    throw err;
  }

  if (!sourceMap && options?.sourceUrl !== undefined) {
    result += `\n\n//# sourceURL=${options.sourceUrl}`;
  }
  return result;
}

Module.stripTypeScriptTypes = stripTypeScriptTypes;

// module.register() asynchronous customization hooks.
//
// Node runs the hooks registered with `module.register()` on a dedicated
// hooks thread and blocks the loading thread on each resolve/load. Deno does
// the same: the first `register()` starts a `node:worker_threads` worker that
// imports each hooks module, runs its `initialize(data)` and serves resolve
// and load requests. On this thread the whole off-thread chain is one entry at
// the bottom of the `registerHooks()` chain (in-thread hooks run first, as in
// Node), whose resolve/load post a request to the worker and block with
// `Atomics.wait` until the worker answers. When an async hook calls
// `nextResolve()`/`nextLoad()` past the end of the off-thread chain, the
// worker asks this thread to run the rest of the chain (Deno's resolver and
// loader, through the same terminal step `registerHooks()` uses), so hooks see
// the URLs Deno resolves (import maps, `npm:`/`jsr:`, package exports) and the
// worker never touches files on the loader's behalf. Hook code runs with the
// process's permissions: a hook that reads a file needs `--allow-read` like any
// other code.
const kHooksWorkerSource = `"use strict";
const workerThreads = require("node:worker_threads");
const path = require("node:path");
const Module = require("node:module");
const { port, lock, preloadModules } = workerThreads.workerData;
// Hooks modules must not reach the channel to the loading thread.
workerThreads.workerData = null;
const lockView = new Int32Array(lock);
const chain = [];
const pending = new Map();
let seq = 0;
const pendingPreloadRegisters = [];
Module[Symbol.for("denext.setHooksThreadRegister")]((url, data) => {
  pendingPreloadRegisters.push({ url, data });
});
if (Array.isArray(preloadModules) && preloadModules.length > 0) {
  for (const mod of preloadModules) {
    const base = path.isAbsolute(mod) ? mod : process.cwd() + "/";
    Module.createRequire(base)(mod);
  }
}
function send(msg, transferList) {
  port.postMessage(msg, transferList);
  Atomics.add(lockView, 0, 1);
  Atomics.notify(lockView, 0);
}
function serializeError(e) {
  if (
    e instanceof Error ||
    (e !== null && typeof e === "object" && typeof e.stack === "string")
  ) {
    return {
      isError: true,
      name: e.name,
      message: e.message,
      stack: e.stack,
      code: e.code,
    };
  }
  if (e !== null && typeof e === "object") {
    // Another thrown object reaches the loading thread as itself when it can
    // be cloned, else as its inspected text (Node reports the hooks
    // thread's value the same way).
    try {
      structuredClone(e);
      return { isError: false, value: e };
    } catch {
      return { isError: false, value: require("node:util").inspect(e) };
    }
  }
  if (typeof e === "function") {
    return { isError: false, value: require("node:util").inspect(e) };
  }
  if (typeof e === "symbol") {
    return { isError: false, value: String(e) };
  }
  return { isError: false, value: e };
}
function reviveError(serialized) {
  if (!serialized?.isError) {
    return serialized?.value;
  }
  const Ctor = serialized.name === "TypeError"
    ? TypeError
    : serialized.name === "RangeError"
    ? RangeError
    : serialized.name === "SyntaxError"
    ? SyntaxError
    : serialized.name === "ReferenceError"
    ? ReferenceError
    : serialized.name === "URIError"
    ? URIError
    : serialized.name === "EvalError"
    ? EvalError
    : Error;
  const err = new Ctor(serialized.message);
  if (serialized.name !== undefined && serialized.name !== Ctor.name) {
    Object.defineProperty(err, "name", {
      __proto__: null,
      value: serialized.name,
      writable: true,
      enumerable: false,
      configurable: true,
    });
  }
  if (serialized.stack !== undefined) err.stack = serialized.stack;
  if (serialized.code !== undefined) err.code = serialized.code;
  return err;
}
function makeError(Ctor, code, message) {
  const err = new Ctor(message);
  err.code = code;
  return err;
}
function callNext(id, kind, arg, context) {
  const s = ++seq;
  port.ref?.();
  return new Promise((resolve, reject) => {
    pending.set(s, { resolve, reject });
    const plainCtx = kind === "resolve"
      ? {
        conditions: context.conditions,
        importAttributes: context.importAttributes,
        parentURL: context.parentURL,
      }
      : {
        format: context.format,
        importAttributes: context.importAttributes,
      };
    send({ type: "next", id, seq: s, kind, arg, context: plainCtx });
  });
}
let importAssertionAlreadyWarned = false;
function emitImportAssertionWarning() {
  if (!importAssertionAlreadyWarned) {
    importAssertionAlreadyWarned = true;
    process.emitWarning(
      "Use \`importAttributes\` instead of \`importAssertions\`",
      "ExperimentalWarning",
    );
  }
}
function defineImportAssertionAlias(ctx) {
  Object.defineProperty(ctx, "importAssertions", {
    __proto__: null,
    configurable: true,
    get() {
      emitImportAssertionWarning();
      return this.importAttributes;
    },
    set(value) {
      emitImportAssertionWarning();
      return (this.importAttributes = value);
    },
  });
  return ctx;
}
function makeHookContext(kind, raw) {
  if (kind === "resolve") {
    return defineImportAssertionAlias({
      conditions: raw?.conditions,
      importAttributes: raw?.importAttributes ?? { __proto__: null },
      parentURL: raw?.parentURL,
    });
  }
  return defineImportAssertionAlias({
    format: raw?.format,
    importAttributes: raw?.importAttributes ?? { __proto__: null },
  });
}
function validateResult(entry, kind, result, nextCalled) {
  const hookName = entry.url + " '" + kind + "'";
  if (result === null || typeof result !== "object") {
    throw makeError(
      TypeError,
      "ERR_INVALID_RETURN_VALUE",
      "Expected an object to be returned from the " + hookName + " hook",
    );
  }
  if (!("importAttributes" in result) && ("importAssertions" in result)) {
    emitImportAssertionWarning();
  }
  if (!nextCalled && result.shortCircuit !== true) {
    throw makeError(
      Error,
      "ERR_LOADER_CHAIN_INCOMPLETE",
      '"' + hookName + '" did not call the next hook in its chain and did ' +
        "not explicitly signal a short circuit. If this is intentional, " +
        "include \`shortCircuit: true\` in the hook's return.",
    );
  }
  if (
    result.format !== undefined &&
    result.format !== null &&
    typeof result.format !== "string"
  ) {
    throw makeError(
      TypeError,
      "ERR_INVALID_RETURN_PROPERTY_VALUE",
      'Expected string to be returned for the "format" from the ' +
        hookName + " hook",
    );
  }
  if (kind === "resolve" && typeof result.url !== "string") {
    throw makeError(
      TypeError,
      "ERR_INVALID_RETURN_PROPERTY_VALUE",
      'Expected a URL string to be returned for the "url" from the ' +
        hookName + " hook",
    );
  }
  if (kind === "resolve" && !URL.canParse(result.url)) {
    throw makeError(
      TypeError,
      "ERR_INVALID_RETURN_PROPERTY_VALUE",
      'Expected a valid URL to be returned for the "url" from the ' +
        hookName + " hook, but got " + JSON.stringify(result.url),
    );
  }
  if (kind === "load") {
    const source = result.source;
    const format = result.format;
    const sourceRequired = (!nextCalled || result.shortCircuit === true) &&
      (format === "module" || format === "module-typescript" ||
        format === "json" || format === "text");
    if (
      (source == null && sourceRequired) ||
      (source != null && typeof source !== "string" &&
        !ArrayBuffer.isView(source) && !(source instanceof ArrayBuffer) &&
        !(source instanceof SharedArrayBuffer))
    ) {
      throw makeError(
        TypeError,
        "ERR_INVALID_RETURN_PROPERTY_VALUE",
        'Expected a string, an ArrayBuffer, or a TypedArray to be returned ' +
          'for the "source" from the ' + hookName + " hook but got type " +
          typeof source,
      );
    }
  }
}
function runChain(id, kind, arg, context) {
  const hooks = [];
  for (let i = chain.length - 1; i >= 0; i--) {
    if (typeof chain[i][kind] === "function") hooks.push(chain[i]);
  }
  let current = makeHookContext(kind, context);
  let index = 0;
  const next = async (nextArg, nextContext) => {
    if (nextContext !== undefined && nextContext !== null) {
      current = defineImportAssertionAlias({ ...current, ...nextContext });
    }
    if (index >= hooks.length) {
      return await callNext(id, kind, nextArg, current);
    }
    const entry = hooks[index++];
    let nextCalled = false;
    const wrappedNext = (a, c) => {
      nextCalled = true;
      return next(a, c);
    };
    const result = await entry[kind](nextArg, current, wrappedNext);
    validateResult(entry, kind, result, nextCalled);
    return result;
  };
  return next(arg, undefined);
}
let activeRequest = null;
process.on("beforeExit", () => {
  if (activeRequest !== null) {
    const req = activeRequest;
    activeRequest = null;
    port.ref?.();
    send({ type: "never-settled", id: req.id, kind: req.kind });
  }
});
process.on("exit", (code) => {
  try {
    send({ type: "exit", code });
  } catch {
    // The port is gone; nothing is waiting.
  }
});
async function registerEntry(url, data) {
  const ns = await import(url);
  const hasGlobalPreload = typeof ns.globalPreload === "function" &&
    typeof ns.initialize !== "function";
  const entry = { url, resolve: ns.resolve, load: ns.load };
  let initResult;
  if (typeof ns.initialize === "function") {
    initResult = await ns.initialize(data);
  }
  chain.push(entry);
  let hasResolve = false;
  let hasLoad = false;
  for (const e of chain) {
    if (typeof e.resolve === "function") hasResolve = true;
    if (typeof e.load === "function") hasLoad = true;
  }
  return { result: initResult, hasResolve, hasLoad, hasGlobalPreload };
}
const preloadInitPromise = (async () => {
  for (const reg of pendingPreloadRegisters) {
    await registerEntry(reg.url, reg.data);
  }
})();
port.on("message", async (msg) => {
  if (msg.type === "next-result") {
    const waiter = pending.get(msg.seq);
    pending.delete(msg.seq);
    if (pending.size === 0 && activeRequest !== null) {
      port.unref?.();
    }
    if (waiter === undefined) return;
    if (msg.ok) waiter.resolve(msg.value);
    else waiter.reject(reviveError(msg.error));
    return;
  }
  activeRequest = { id: msg.id, kind: msg.type };
  port.unref?.();
  try {
    await preloadInitPromise;
    let value;
    if (msg.type === "register") {
      value = await registerEntry(msg.url, msg.data);
    } else {
      const result = await runChain(msg.id, msg.type, msg.arg, msg.context);
      value = { ...result };
    }
    if (activeRequest?.id === msg.id) activeRequest = null;
    port.ref?.();
    send({ type: "done", id: msg.id, ok: true, value });
  } catch (e) {
    if (activeRequest?.id === msg.id) activeRequest = null;
    port.ref?.();
    send({ type: "done", id: msg.id, ok: false, error: serializeError(e) });
  }
});
`;

const AtomicsLoad = Atomics.load;
const AtomicsWait = Atomics.wait;

let asyncHooksState = null;

function serializeAsyncHookError(e) {
  if (
    e instanceof Error ||
    (e !== null && typeof e === "object" && typeof e.stack === "string")
  ) {
    return {
      isError: true,
      name: e.name,
      message: e.message,
      stack: e.stack,
      code: e.code,
    };
  }
  return { isError: false, value: e };
}

function reviveAsyncHookError(serialized) {
  if (!serialized?.isError) {
    return serialized?.value;
  }
  const err = new Error(serialized.message);
  if (serialized.name !== undefined && serialized.name !== "Error") {
    ObjectDefineProperty(err, "name", {
      __proto__: null,
      value: serialized.name,
      writable: true,
      enumerable: false,
      configurable: true,
    });
  }
  let stack = serialized.stack;
  const name = serialized.name ?? "Error";
  if (
    typeof stack === "string" && typeof serialized.code === "string" &&
    StringPrototypeStartsWith(serialized.code, "ERR_") &&
    StringPrototypeStartsWith(stack, name + ": ")
  ) {
    // As Node's own errors with a code print: `TypeError [ERR_X]: ...`.
    stack = name + " [" + serialized.code + "]" +
      StringPrototypeSlice(stack, name.length);
  }
  if (stack !== undefined) err.stack = stack;
  if (serialized.code !== undefined) err.code = serialized.code;
  return err;
}

function asyncHooksRequest(msg, transferList, onNext) {
  const state = asyncHooksState;
  const id = ++state.nextId;
  msg.id = id;
  state.port.postMessage(msg, transferList);
  while (true) {
    const seen = AtomicsLoad(state.lock, 0);
    const received = workerThreads.receiveMessageOnPort(state.port);
    if (received === undefined) {
      AtomicsWait(state.lock, 0, seen);
      continue;
    }
    const reply = received.message;
    if (reply.type === "exit") {
      process.exit(reply.code);
    }
    if (reply.type === "never-settled" && reply.id === id) {
      const err = new Error(
        `Asynchronous loader ${reply.kind} hook never settled`,
      );
      err.code = "ERR_ASYNC_LOADER_REQUEST_NEVER_SETTLED";
      throw err;
    }
    if (reply.type === "next") {
      let response;
      try {
        const value = onNext(reply.arg, reply.context);
        response = {
          type: "next-result",
          seq: reply.seq,
          ok: true,
          value: value !== null && typeof value === "object"
            ? { ...value }
            : value,
        };
      } catch (e) {
        response = {
          type: "next-result",
          seq: reply.seq,
          ok: false,
          error: serializeAsyncHookError(e),
        };
      }
      try {
        state.port.postMessage(response);
      } catch (e) {
        state.port.postMessage({
          type: "next-result",
          seq: reply.seq,
          ok: false,
          error: serializeAsyncHookError(e),
        });
      }
      continue;
    }
    if (reply.id !== id) continue;
    if (reply.ok) return reply.value;
    throw reviveAsyncHookError(reply.error);
  }
}

function asyncResolveHook(specifier, context, nextResolve) {
  return asyncHooksRequest(
    { type: "resolve", arg: specifier, context: { ...context } },
    [],
    nextResolve,
  );
}

function asyncLoadHook(loadUrl, context, nextLoad) {
  return asyncHooksRequest(
    { type: "load", arg: loadUrl, context: { ...context } },
    [],
    nextLoad,
  );
}

const requirePreloadModules = [];
let hooksThreadRegisterHandler = null;

Module[SymbolFor("denext.recordRequirePreload")] = (specifier) => {
  ArrayPrototypePush(requirePreloadModules, specifier);
};

Module[SymbolFor("denext.setHooksThreadRegister")] = (handler) => {
  hooksThreadRegisterHandler = handler;
};

function startAsyncHooksWorker() {
  const lockBuffer = new globalThis.SharedArrayBuffer(4);
  const { port1, port2 } = new workerThreads.MessageChannel();
  const worker = new workerThreads.Worker(kHooksWorkerSource, {
    eval: true,
    execArgv: [],
    workerData: {
      port: port2,
      lock: lockBuffer,
      preloadModules: ArrayPrototypeSlice(requirePreloadModules),
    },
    transferList: [port2],
  });
  worker.unref();
  port1.unref?.();
  asyncHooksState = {
    port: port1,
    lock: new Int32Array(lockBuffer),
    worker,
    nextId: 0,
  };
  asyncHooksEntry = { resolve: null, load: null };
}

function resolveRegisterSpecifier(specifier, parentURL) {
  const parent = parentURL === undefined || parentURL === "data:"
    ? url.pathToFileURL(process.cwd() + "/").href
    : parentURL;
  try {
    return op_module_default_resolve(specifier, parent);
  } catch {
    // A bare specifier names a package; one the resolver can't find is
    // Node's ERR_MODULE_NOT_FOUND, not a path next to the parent.
    if (
      !URL.canParse(specifier) &&
      !StringPrototypeStartsWith(specifier, "/") &&
      !StringPrototypeStartsWith(specifier, "./") &&
      !StringPrototypeStartsWith(specifier, "../") &&
      specifier !== "." && specifier !== ".."
    ) {
      const base = StringPrototypeStartsWith(parent, "file:")
        ? url.fileURLToPath(parent)
        : parent;
      throw new internalErrors.ERR_MODULE_NOT_FOUND(specifier, base);
    }
    // Not resolvable by Deno's resolver (an ad-hoc scheme, or a relative
    // specifier against a non-file parent): resolve it as a URL.
    return new url.URL(specifier, parent).href;
  }
}

/**
 * Register asynchronous module customization hooks that run off the main
 * thread (Node's `module.register()`).
 * @param {string | URL} specifier
 * @param {string | URL | { parentURL?: string | URL, data?: any, transferList?: any[] }} [parentURL]
 * @param {{ parentURL?: string | URL, data?: any, transferList?: any[] }} [options]
 * @returns {any} The value the hooks module's `initialize` returned.
 */
let globalPreloadWarningEmitted = false;
let registerDeprecationEmitted = false;

export function register(specifier, parentURL = undefined, options) {
  if (
    parentURL !== null && typeof parentURL === "object" &&
    !(parentURL instanceof url.URL)
  ) {
    options = parentURL;
    parentURL = options.parentURL;
  }
  if (
    !registerDeprecationEmitted &&
    options?.[SymbolFor("denext.experimentalLoader")] !== true &&
    ArrayPrototypeIncludes(
      op_bootstrap_unstable_args(),
      "--unstable-node-errors",
    )
  ) {
    registerDeprecationEmitted = true;
    if (!process.noDeprecation) {
      if (process.throwDeprecation) {
        const err = new Error(
          "module.register() is deprecated. Use module.registerHooks() instead.",
        );
        err.name = "DeprecationWarning [DEP0205]";
        err.code = "DEP0205";
        throw err;
      }
      process.emitWarning(
        "module.register() is deprecated. Use module.registerHooks() instead.",
        "DeprecationWarning",
        "DEP0205",
      );
    }
  }
  if (process.permission && !process.permission.has("worker")) {
    const err = new Error(
      "Access to this API has been restricted. Use --allow-worker to manage permissions.",
    );
    err.code = "ERR_ACCESS_DENIED";
    err.permission = "WorkerThread";
    if (
      options?.[SymbolFor("denext.experimentalLoader")] === true &&
      ArrayPrototypeIncludes(
        op_bootstrap_unstable_args(),
        "--unstable-node-errors",
      )
    ) {
      core.reportUnhandledException(err);
    }
    throw err;
  }
  if (typeof specifier !== "string" && !(specifier instanceof url.URL)) {
    throw new internalErrors.ERR_INVALID_ARG_TYPE(
      "specifier",
      ["string", "URL"],
      specifier,
    );
  }
  const resolvedUrl = resolveRegisterSpecifier(
    `${specifier}`,
    parentURL == null ? undefined : `${parentURL}`,
  );
  if (hooksThreadRegisterHandler !== null) {
    return hooksThreadRegisterHandler(resolvedUrl, options?.data);
  }
  if (asyncHooksState === null) {
    startAsyncHooksWorker();
  }
  const transferList = options?.transferList ?? [];
  let reply;
  try {
    reply = asyncHooksRequest(
      { type: "register", url: resolvedUrl, data: options?.data },
      transferList,
      () => {
        throw new Error("module.register(): unexpected next hook call");
      },
    );
  } catch (err) {
    // denext: a hooks module named by `--experimental-loader` (the node
    // shim registers it from a preload, marked with this option) that fails
    // to load or initialize ends the program as an uncaught exception, as
    // Node's loader bootstrap does, not as the preload's rejection, in Node
    // mode (`--unstable-node-errors`), where that is reported as Node does.
    if (
      options?.[SymbolFor("denext.experimentalLoader")] === true &&
      ArrayPrototypeIncludes(
        op_bootstrap_unstable_args(),
        "--unstable-node-errors",
      )
    ) {
      core.reportUnhandledException(err);
    }
    throw err;
  }
  if (reply.hasGlobalPreload && !globalPreloadWarningEmitted) {
    globalPreloadWarningEmitted = true;
    process.emitWarning(
      "`globalPreload` has been removed; use `initialize` instead.",
      "Warning",
    );
  }
  asyncHooksEntry.resolve = reply.hasResolve ? asyncResolveHook : null;
  asyncHooksEntry.load = reply.hasLoad ? asyncLoadHook : null;
  _activateEsmHooks();
  return reply.result;
}

// Node exposes it as a static too. (Playwright and tsx probe
// `Module.register`; with this implementation their loaders get the
// `initialize` handshake they wait for. denoland/deno#34868 hid it while it
// was a stub.)
Module.register = register;

/**
 * Register synchronous module loader hooks.
 * @param {{ resolve?: Function, load?: Function }} hooks
 * @returns {{ deregister: () => void }}
 */
export function registerHooks(hooks) {
  const { resolve, load } = hooks;
  if (resolve) {
    internalValidators.validateFunction(resolve, "hooks.resolve");
  }
  if (load) {
    internalValidators.validateFunction(load, "hooks.load");
  }
  const entry = {
    resolve: typeof resolve === "function" ? resolve : null,
    load: typeof load === "function" ? load : null,
  };
  ArrayPrototypePush(hookEntries, entry);

  // Activate ESM hooks in Rust module loader
  _activateEsmHooks();

  return {
    deregister() {
      const idx = ArrayPrototypeIndexOf(hookEntries, entry);
      if (idx !== -1) {
        ArrayPrototypeSplice(hookEntries, idx, 1);
      }
      // Update Rust-side active flags
      _activateEsmHooks();
    },
    [SymbolDispose]() {
      this.deregister();
    },
  };
}

Module.registerHooks = registerHooks;

let initialized = false;

function initialize(args) {
  const {
    usesLocalNodeModulesDir: usesLocalNodeModulesDirArg,
    argv0,
    runningOnMainThread,
    workerId,
    maybeWorkerMetadata,
    nodeDebug,
    nodeClusterUniqueId,
    nodeClusterSchedPolicy,
    warmup = false,
    moduleSpecifier = null,
  } = args;
  if (!warmup) {
    if (initialized) {
      throw new Error("Node runtime already initialized");
    }
    initialized = true;
    if (usesLocalNodeModulesDirArg) {
      usesLocalNodeModulesDir = true;
    }

    internals.__bootstrapNodeProcess(
      argv0,
      Deno.args,
      Deno.version,
      nodeDebug ?? "",
      false,
      runningOnMainThread,
    );
    syncExperimentalBuiltinModules();
    internals.__initWorkerThreads(
      runningOnMainThread,
      workerId,
      maybeWorkerMetadata,
      moduleSpecifier,
    );
    // `child_process.ts` is in `lazy_loaded_js` (see ext/node/lib.rs), so its
    // module body - which registers `internals.__setupChildProcessIpcChannel`
    // - only runs once `loadExtScript` is called. Skip both when there is no
    // IPC pipe configured. (NOTE: under node-defer this `initialize` does not
    // auto-run, so a forked IPC child does not yet get this setup -- known
    // follow-up; see process.ts bootstrap trigger.)
    if (op_node_has_child_ipc_pipe()) {
      core.loadExtScript("ext:deno_node/child_process.ts");
      internals.__setupChildProcessIpcChannel();
    }
    if (nodeClusterUniqueId) {
      core.loadExtScript("ext:deno_node/cluster.ts");
      internals.__initCluster(nodeClusterUniqueId, nodeClusterSchedPolicy);
    }
    // (stream-wrap GothamState registration moved to process.ts's
    // __bootstrapNodeProcess, which this calls above at 3090 -- single
    // registration point that also covers the node-defer path.)
    nativeModuleExports["internal/console/constructor"].bindStreamsLazy(
      nativeModuleExports["console"],
      nativeModuleExports["process"],
    );
    nativeModuleExports["internal/console/constructor"].bindStreamsLazy(
      globalThis.console,
      nativeModuleExports["process"],
    );
  } else {
    internals.__bootstrapNodeProcess(
      undefined,
      undefined,
      undefined,
      undefined,
      true,
    );
    syncExperimentalBuiltinModules();
  }
}

globalThis.nodeBootstrap = initialize;

// node-defer: `initialize()` is the only place that sets
// `usesLocalNodeModulesDir`, but it does not auto-run when node:module is
// loaded lazily (see below). Apply the node_modules-dir mode from the stashed
// bootstrap args at module-eval so `require.resolve(x, { paths })` and the
// bare-specifier resolution fallback behave the same as in the eager path.
if (!initialized && internals.__nodeBootstrapArgs?.usesLocalNodeModulesDir) {
  usesLocalNodeModulesDir = true;
}

// Pre-enable any trace event categories requested via the spawning process's
// --trace-event-categories flag (propagated as an env var by child_process).
// Runs at module-eval (not inside `initialize`, which doesn't auto-run under
// node-defer) so node.async_hooks tracing works in every isolate, including
// worker threads. No-ops unless tracing was explicitly requested, so it never
// forces node:process to load for ordinary programs.
let traceEventsPreEnabled = false;
function preEnableTraceEvents() {
  if (traceEventsPreEnabled) {
    return;
  }
  traceEventsPreEnabled = true;
  const traceCategoriesEnv = op_get_env_no_permission_check(
    "DENO_NODE_TRACE_EVENT_CATEGORIES",
  );
  if (!traceCategoriesEnv) {
    return;
  }
  const categories = traceCategoriesEnv.split(",").filter((c) => c.length > 0);
  if (categories.length === 0) {
    return;
  }
  const traceEvents = core.loadExtScript("ext:deno_node/trace_events.ts");
  // Surface the flag through process.execArgv so test fixtures that probe it
  // (e.g. node's test-trace-events-api) see the same shape they would in Node.
  const proc = nativeModuleExports["process"];
  if (proc && Array.isArray(proc.execArgv)) {
    proc.execArgv.push("--trace-event-categories", traceCategoriesEnv);
  }
  try {
    traceEvents.createTracing({ categories }).enable();
    traceEvents.markCliTracing();
  } catch {
    // Invalid categories must not block startup.
  }
}
preEnableTraceEvents();

// node-defer: node:process's own deferred trigger runs the process half of
// the bootstrap (`__bootstrapNodeProcess`) on first node:* use. The other
// half of `initialize` (worker_threads alias, IPC, cluster, trace_events) used
// to run unconditionally; under node-defer each
// piece is now handled where it belongs:
// - worker_threads MessageChannel/MessagePort alias: at the bottom of
//   ext/node/polyfills/worker_threads.ts module body, so importing
//   node:worker_threads is enough to install the globals.
// - IPC fork bootstrap: 99_main.js runs the full eager bootstrap when
//   `op_node_has_child_ipc_pipe()` is true (forked child path).
// - cluster init / trace_events env-var pre-enable:
//   still pending; only matter when those features are actively used and
//   are tracked as follow-ups, not regressions for ordinary programs.

// `deno test` calls this after every test. Reading `nativeModuleExports`
// loads the module, so a test file that never used `node:http` / `node:https`
// used to load both here (and `node:tls`, `fetch` and the streams with them)
// only to find no agent: each module that holds a global agent says when it
// has been loaded (`internals.__nodeHttpAgentLoaded` / `__nodeHttpsLoaded`),
// and one that hasn't has no global agent to destroy. The HTTP agent is
// `node:_http_agent`'s (`http.globalAgent` reads it), which `node:https`,
// `node:_http_client` and a `require("_http_agent")` load without
// `node:http`: going by `node:http` left the connections of an agent used
// only that way open.
function closeIdleConnections() {
  try {
    const http = internals.__nodeHttpAgentLoaded
      ? nativeModuleExports["_http_agent"]
      : undefined;
    if (http?.globalAgent) {
      http.globalAgent.destroy();
    }
  } catch {
    // Ignore
  }
  try {
    const https = internals.__nodeHttpsLoaded
      ? nativeModuleExports["https"]
      : undefined;
    if (https?.globalAgent) {
      https.globalAgent.destroy();
    }
  } catch {
    // Ignore
  }
}

internals.closeIdleConnections = closeIdleConnections;

// `import` of a module whose `module.registerHooks()` load hook returned
// `format: "commonjs"` with a `source`: as Node's ESM translator for
// CommonJS does, the source is compiled as a CommonJS module under the
// resolved URL (a file path for a `file:` URL) without loading it again, and
// its `require()` calls go through the hooks. The module loader's wrapper
// calls this and re-exports `module.exports`.
function loadHookedCommonJS(moduleUrl, source) {
  let filename = moduleUrl;
  if (StringPrototypeStartsWith(moduleUrl, "file:")) {
    try {
      filename = url.fileURLToPath(moduleUrl);
    } catch {
      // A virtual `file:` URL with no path on this OS keeps the URL.
    }
  }
  const cached = Module._cache[filename];
  if (cached !== undefined) {
    return cached.exports;
  }
  const mod = new Module(filename, null);
  mod.filename = filename;
  mod.paths = filename === moduleUrl
    ? []
    : Module._nodeModulePaths(pathDirname(filename));
  mod[kSourceURL] = moduleUrl;
  Module._cache[filename] = mod;
  let threw = true;
  try {
    mod._compile(source, filename, "commonjs");
    threw = false;
  } finally {
    if (threw) {
      delete Module._cache[filename];
    }
  }
  mod.loaded = true;
  return mod.exports;
}

function nodeModulePathsWithRoot(fromPath, root) {
  const sep = path.sep;
  const resolved = pathResolve(fromPath);
  const paths = [];
  let cur = resolved;
  while (true) {
    const base = op_require_path_basename(cur);
    if (base !== "node_modules") {
      ArrayPrototypePush(paths, pathResolve(cur, "node_modules"));
    }
    if (cur === root) break;
    const parent = pathDirname(cur);
    if (parent === cur) break;
    // Do not walk above root even if casing/normalization differs.
    if (
      parent.length < root.length &&
      !StringPrototypeStartsWith(parent, root)
    ) {
      break;
    }
    cur = parent;
  }
  return paths;
}

function resolveVfsExportsTargetValue(target, conditionSet) {
  if (typeof target === "string") return target;
  if (ArrayIsArray(target)) {
    for (let i = 0; i < target.length; i++) {
      const resolved = resolveVfsExportsTargetValue(target[i], conditionSet);
      if (resolved !== null) return resolved;
    }
    return null;
  }
  if (target !== null && typeof target === "object") {
    const keys = ObjectKeys(target);
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      if (key === "default" || SetPrototypeHas(conditionSet, key)) {
        const resolved = resolveVfsExportsTargetValue(
          target[key],
          conditionSet,
        );
        if (resolved !== null) return resolved;
      }
    }
  }
  return null;
}

function resolveVfsExportsTarget(
  pkgDir,
  exportsField,
  subpath,
  conditionSet,
) {
  let targetValue = null;
  let patternMatch = null;
  if (typeof exportsField === "string" || ArrayIsArray(exportsField)) {
    if (subpath === ".") {
      targetValue = resolveVfsExportsTargetValue(exportsField, conditionSet);
    }
  } else if (exportsField !== null && typeof exportsField === "object") {
    const keys = ObjectKeys(exportsField);
    let isSubpathMap = false;
    for (let i = 0; i < keys.length; i++) {
      if (StringPrototypeStartsWith(keys[i], ".")) {
        isSubpathMap = true;
        break;
      }
    }
    if (!isSubpathMap) {
      if (subpath === ".") {
        targetValue = resolveVfsExportsTargetValue(exportsField, conditionSet);
      }
    } else if (ObjectHasOwn(exportsField, subpath)) {
      targetValue = resolveVfsExportsTargetValue(
        exportsField[subpath],
        conditionSet,
      );
    } else {
      let bestKey = null;
      let bestPrefixLen = -1;
      for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        const starIdx = StringPrototypeIndexOf(key, "*");
        if (starIdx === -1) continue;
        const prefix = StringPrototypeSlice(key, 0, starIdx);
        const suffix = StringPrototypeSlice(key, starIdx + 1);
        if (
          StringPrototypeStartsWith(subpath, prefix) &&
          StringPrototypeEndsWith(subpath, suffix) &&
          subpath.length >= prefix.length + suffix.length &&
          prefix.length > bestPrefixLen
        ) {
          bestKey = key;
          bestPrefixLen = prefix.length;
          patternMatch = StringPrototypeSlice(
            subpath,
            prefix.length,
            subpath.length - suffix.length,
          );
        }
      }
      if (bestKey !== null) {
        const raw = resolveVfsExportsTargetValue(
          exportsField[bestKey],
          conditionSet,
        );
        if (typeof raw === "string") {
          targetValue = StringPrototypeReplace(raw, "*", patternMatch);
        }
      }
    }
  }
  if (
    typeof targetValue !== "string" ||
    !StringPrototypeStartsWith(targetValue, "./")
  ) {
    return null;
  }
  return pathResolve(pkgDir, targetValue);
}

function resolveVfsExports(
  h,
  modulesPath,
  pkgName,
  expansion,
  parentPath,
  conditions,
  isImport,
) {
  const pkgDir = pathResolve(modulesPath, pkgName);
  if (h.internalModuleStat(pkgDir) !== 1) return false;
  const pkgJsonPath = pathResolve(pkgDir, "package.json");
  const pkg = readPackageScope(
    pkgJsonPath,
    !!isImport,
    parentPath,
    pkgName + expansion,
  );
  if (!pkg || pkg.exports === undefined) return false;
  const subpath = expansion ? "." + expansion : ".";
  const condList = conditions ??
    (isImport
      ? ["node", "import", "module-sync", "node-addons", "default"]
      : ["node", "require", "module-sync", "node-addons", "default"]);
  const condSet = new SafeSet(condList);
  const target = resolveVfsExportsTarget(pkgDir, pkg.exports, subpath, condSet);
  if (target === null) {
    throw new internalErrors.ERR_PACKAGE_PATH_NOT_EXPORTED(
      pkgDir,
      subpath,
      parentPath,
    );
  }
  if (h.internalModuleStat(target) !== 0) return false;
  return toRealPath(target);
}

function vfsEsmResolve(h, spec, parentURL, conditions) {
  if (StringPrototypeStartsWith(spec, "file:")) {
    let filePath;
    try {
      filePath = url.fileURLToPath(spec);
    } catch {
      return undefined;
    }
    if (!h.isVfsPath(filePath)) return undefined;
    // Trigger ancestor package.json validation (throws ERR_INVALID_PACKAGE_CONFIG
    // on malformed ancestor package.json).
    h.getNearestParentPackageJSONType(filePath);
    if (h.internalModuleStat(filePath) !== 0) {
      throw new internalErrors.ERR_MODULE_NOT_FOUND(
        filePath,
        parentURL ?? "",
        "module",
      );
    }
    return spec;
  }

  let parentPath = null;
  if (
    typeof parentURL === "string" &&
    StringPrototypeStartsWith(parentURL, "file:")
  ) {
    try {
      const p = url.fileURLToPath(parentURL);
      if (h.isVfsPath(p)) parentPath = p;
    } catch {
      // ignore
    }
  }
  if (parentPath === null) return undefined;

  if (StringPrototypeStartsWith(spec, "node:")) return spec;
  if (nativeModuleCanBeRequiredByUsers(spec)) return "node:" + spec;

  if (
    spec === "." || spec === ".." ||
    StringPrototypeStartsWith(spec, "./") ||
    StringPrototypeStartsWith(spec, "../") ||
    StringPrototypeStartsWith(spec, "/")
  ) {
    const resolvedUrl = new URL(spec, parentURL).href;
    const filePath = url.fileURLToPath(resolvedUrl);
    if (h.isVfsPath(filePath)) {
      h.getNearestParentPackageJSONType(filePath);
      if (h.internalModuleStat(filePath) !== 0) {
        throw new internalErrors.ERR_MODULE_NOT_FOUND(
          filePath,
          parentURL,
          "module",
        );
      }
    }
    return resolvedUrl;
  }

  const match = StringPrototypeMatch(spec, EXPORTS_PATTERN);
  const pkgName = match?.[1];
  const expansion = match?.[2] ?? "";
  if (!pkgName) return undefined;

  const root = h.getResolutionRoot(parentPath);
  const paths = root !== undefined
    ? nodeModulePathsWithRoot(pathDirname(parentPath), root)
    : [];
  const subpath = expansion ? "." + expansion : ".";
  const condSet = new SafeSet(
    conditions ?? ["node", "import", "module-sync", "node-addons", "default"],
  );

  for (let i = 0; i < paths.length; i++) {
    const pkgDir = pathResolve(paths[i], pkgName);
    if (h.internalModuleStat(pkgDir) !== 1) continue;
    const pkgJsonPath = pathResolve(pkgDir, "package.json");
    const pkg = readPackageScope(pkgJsonPath, true, parentURL, spec);
    if (pkg && pkg.exports !== undefined) {
      const target = resolveVfsExportsTarget(
        pkgDir,
        pkg.exports,
        subpath,
        condSet,
      );
      if (target === null) {
        throw new internalErrors.ERR_PACKAGE_PATH_NOT_EXPORTED(
          pkgDir,
          subpath,
          parentURL,
        );
      }
      if (h.internalModuleStat(target) !== 0) {
        throw new internalErrors.ERR_MODULE_NOT_FOUND(
          target,
          parentURL,
          "module",
        );
      }
      return url.pathToFileURL(target).href;
    }
    if (subpath === ".") {
      const resolved = h.legacyMainResolve(pkgDir, pkg?.main, parentURL);
      return url.pathToFileURL(resolved).href;
    }
    const target = pathResolve(pkgDir, StringPrototypeSlice(subpath, 2));
    if (h.internalModuleStat(target) === 0) {
      return url.pathToFileURL(target).href;
    }
    throw new internalErrors.ERR_MODULE_NOT_FOUND(
      target,
      parentURL,
      "module",
    );
  }

  throw new internalErrors.ERR_MODULE_NOT_FOUND(pkgName, parentURL, "package");
}

function vfsEsmLoad(h, loadUrl, context) {
  let filePath;
  try {
    filePath = url.fileURLToPath(loadUrl);
  } catch {
    return undefined;
  }
  if (!h.isVfsPath(filePath)) return undefined;

  const source = h.readModuleFileSync(filePath, "utf8");
  let format;
  if (
    context?.importAttributes?.type === "json" ||
    StringPrototypeEndsWith(filePath, ".json")
  ) {
    format = "json";
  } else if (
    StringPrototypeEndsWith(filePath, ".mjs") ||
    StringPrototypeEndsWith(filePath, ".mts")
  ) {
    format = "module";
  } else if (
    StringPrototypeEndsWith(filePath, ".cjs") ||
    StringPrototypeEndsWith(filePath, ".cts")
  ) {
    format = "commonjs";
  } else if (
    StringPrototypeEndsWith(filePath, ".js") ||
    StringPrototypeEndsWith(filePath, ".ts")
  ) {
    const pkgType = h.getNearestParentPackageJSONType(filePath);
    if (pkgType === "module") {
      format = "module";
    } else if (pkgType === "commonjs") {
      format = "commonjs";
    } else {
      format = op_require_can_parse_as_esm(source) ? "module" : "commonjs";
    }
  } else {
    const pkgType = h.getNearestParentPackageJSONType(filePath);
    if (pkgType === "module") {
      format = h.getFormatOfExtensionlessFile(filePath);
    } else {
      format = op_require_can_parse_as_esm(source) ? "module" : "commonjs";
    }
  }
  return { source, format, shortCircuit: true };
}

const kStaticImportSpecRegex =
  /(?:^|[;\n])\s*(?:import|export)\s+(?:[^'"\n;]*?\s+from\s+)?(['"])([^'"]+)\1/g;

function preloadVfsEsmDeps(h, parentUrl, source, seen) {
  const re = new RegExp(kStaticImportSpecRegex.source, "g");
  let m;
  while ((m = RegExpPrototypeExec(re, source)) !== null) {
    const depSpec = m[2];
    if (
      StringPrototypeStartsWith(depSpec, "node:") ||
      nativeModuleCanBeRequiredByUsers(depSpec)
    ) {
      continue;
    }
    let resolvedUrl;
    try {
      resolvedUrl = vfsEsmResolve(h, depSpec, parentUrl, undefined);
    } catch {
      continue;
    }
    if (
      !resolvedUrl ||
      !StringPrototypeStartsWith(resolvedUrl, "file:") ||
      SetPrototypeHas(seen, resolvedUrl)
    ) {
      continue;
    }
    let depPath;
    try {
      depPath = url.fileURLToPath(resolvedUrl);
    } catch {
      continue;
    }
    if (!h.isVfsPath(depPath)) continue;
    SetPrototypeAdd(seen, resolvedUrl);
    const depSource = h.readModuleFileSync(depPath, "utf8");
    preloadVfsEsmDeps(h, resolvedUrl, depSource, seen);
    op_import_sync_with_source(resolvedUrl, depSource);
  }
}

function purgeModuleCachesForPrefix(mountPoint) {
  if (typeof mountPoint !== "string" || mountPoint.length === 0) return;
  const sep = path.sep;
  const mpPrefix = StringPrototypeEndsWith(mountPoint, sep)
    ? mountPoint
    : mountPoint + sep;
  const matchesMount = (p) =>
    typeof p === "string" &&
    (p === mountPoint || StringPrototypeStartsWith(p, mpPrefix));

  const cacheKeys = ObjectKeys(Module._cache);
  for (let i = 0; i < cacheKeys.length; i++) {
    const key = cacheKeys[i];
    if (matchesMount(key)) {
      delete Module._cache[key];
    }
  }

  const pathCacheKeys = ObjectKeys(Module._pathCache);
  for (let i = 0; i < pathCacheKeys.length; i++) {
    const key = pathCacheKeys[i];
    const val = Module._pathCache[key];
    if (
      matchesMount(val) ||
      StringPrototypeStartsWith(key, mpPrefix) ||
      StringPrototypeStartsWith(key, mountPoint + "\x00") ||
      StringPrototypeIncludes(key, "\x00" + mpPrefix) ||
      StringPrototypeIncludes(key, "\x00" + mountPoint + "\x00") ||
      StringPrototypeEndsWith(key, "\x00" + mountPoint)
    ) {
      delete Module._pathCache[key];
    }
  }

  const relKeys = ObjectKeys(relativeResolveCache);
  for (let i = 0; i < relKeys.length; i++) {
    const key = relKeys[i];
    const nulIdx = StringPrototypeIndexOf(key, "\x00");
    const parentDir = nulIdx === -1
      ? key
      : StringPrototypeSlice(key, 0, nulIdx);
    if (matchesMount(parentDir) || matchesMount(relativeResolveCache[key])) {
      delete relativeResolveCache[key];
    }
  }

  const realpathToDelete = [];
  MapPrototypeForEach(realpathCache, (val, key) => {
    if (matchesMount(key) || matchesMount(val)) {
      ArrayPrototypePush(realpathToDelete, key);
    }
  });
  for (let i = 0; i < realpathToDelete.length; i++) {
    realpathCache.delete(realpathToDelete[i]);
  }

  if (statCache !== null) {
    const statToDelete = [];
    MapPrototypeForEach(statCache, (_val, key) => {
      if (matchesMount(key)) {
        ArrayPrototypePush(statToDelete, key);
      }
    });
    for (let i = 0; i < statToDelete.length; i++) {
      statCache.delete(statToDelete[i]);
    }
  }
}

function createInternalPackageJsonReader() {
  function tupleToConfig(tuple) {
    return {
      __proto__: null,
      exists: true,
      pjsonPath: tuple[5],
      name: tuple[0],
      main: tuple[1],
      type: tuple[2],
      imports: tuple[3],
      exports: tuple[4],
    };
  }
  function emptyConfig(pjsonPath) {
    return {
      __proto__: null,
      exists: false,
      pjsonPath,
      name: undefined,
      main: undefined,
      type: "none",
      imports: undefined,
      exports: undefined,
    };
  }
  return {
    __proto__: null,
    read(pjsonPath, options = {}) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.readPackageJSON(
          pjsonPath,
          false,
          options?.base,
          options?.specifier,
        );
        if (res !== undefined) {
          return res === kVfsLoaderNoResult
            ? emptyConfig(pjsonPath)
            : tupleToConfig(res);
        }
      }
      const pkg = op_require_read_package_scope(pjsonPath);
      if (!pkg) return emptyConfig(pjsonPath);
      return {
        __proto__: null,
        exists: true,
        pjsonPath,
        name: pkg.name,
        main: pkg.main,
        type: pkg.type ?? "none",
        imports: pkg.imports,
        exports: pkg.exports,
      };
    },
    getNearestParentPackageJSON(filePath) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.getNearestParentPackageJSON(filePath);
        if (res !== undefined) {
          if (res === kVfsLoaderNoResult) return undefined;
          return {
            __proto__: null,
            exists: true,
            path: res[5],
            data: {
              __proto__: null,
              name: res[0],
              main: res[1],
              type: res[2],
              imports: res[3],
              exports: res[4],
            },
          };
        }
      }
      return undefined;
    },
    getPackageScopeConfig(resolved) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.getPackageScopeConfig(resolved);
        if (res !== undefined) {
          if (typeof res === "string") return emptyConfig(res);
          return tupleToConfig(res);
        }
      }
      const filePath = StringPrototypeStartsWith(resolved, "file:")
        ? url.fileURLToPath(resolved)
        : resolved;
      return emptyConfig(pathResolve(pathDirname(filePath), "package.json"));
    },
    getPackageType(urlOrPath) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.getPackageType(urlOrPath);
        if (res !== undefined) {
          return res === kVfsLoaderNoResult ? "none" : res;
        }
      }
      return "none";
    },
    purgePackageJSONCacheForPrefix() {},
  };
}

function createInternalModulesEsmGetFormat() {
  const SLASH_CODE = 47; // '/'
  const DOT_CODE = 46; // '.'
  function extname(urlObj) {
    const { pathname } = urlObj;
    for (let i = pathname.length - 1; i > 0; i--) {
      const code = StringPrototypeCharCodeAt(pathname, i);
      if (code === SLASH_CODE) {
        return "";
      }
      if (code === DOT_CODE) {
        return StringPrototypeCharCodeAt(pathname, i - 1) === SLASH_CODE
          ? ""
          : StringPrototypeSlice(pathname, i);
      }
    }
    return "";
  }
  return { extname };
}

function createInternalModulesEsmAssert() {
  function isImportTextEnabled() {
    const args = getNodeCliFlags();
    let enabled = false;
    for (let i = 0; i < args.length; i++) {
      if (args[i] === "--experimental-import-text") enabled = true;
      else if (args[i] === "--no-experimental-import-text") enabled = false;
    }
    return enabled;
  }

  function makeAttrError(Ctor, code, message) {
    const err = new Ctor(message);
    err.code = code;
    return err;
  }

  function validateAttributes(urlStr, format, importAttributes) {
    const textEnabled = isImportTextEnabled();
    const attrs = importAttributes ?? { __proto__: null };
    const keys = ObjectKeys(attrs);
    let type;
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      if (key !== "type") {
        throw makeAttrError(
          TypeError,
          "ERR_IMPORT_ATTRIBUTE_UNSUPPORTED",
          `Import attribute "${key}" with value "${
            attrs[key]
          }" is not supported`,
        );
      }
      type = attrs[key];
      if (typeof type !== "string") {
        throw new internalErrors.ERR_INVALID_ARG_TYPE(
          "importAttributes.type",
          "string",
          type,
        );
      }
      if (type !== "json" && !(textEnabled && type === "text")) {
        throw makeAttrError(
          TypeError,
          "ERR_IMPORT_ATTRIBUTE_UNSUPPORTED",
          `Import attribute "type" with value "${type}" is not supported`,
        );
      }
    }
    const formatNeedsType = format === "json"
      ? "json"
      : (textEnabled && format === "text" ? "text" : undefined);
    if (formatNeedsType !== undefined) {
      if (type === undefined) {
        throw makeAttrError(
          TypeError,
          "ERR_IMPORT_ATTRIBUTE_MISSING",
          `Module "${urlStr}" needs an import attribute of "type: ${formatNeedsType}"`,
        );
      }
      if (type !== formatNeedsType) {
        throw makeAttrError(
          TypeError,
          "ERR_IMPORT_ATTRIBUTE_TYPE_INCOMPATIBLE",
          `Module "${urlStr}" is not of type "${type}"`,
        );
      }
    } else if (type !== undefined) {
      throw makeAttrError(
        TypeError,
        "ERR_IMPORT_ATTRIBUTE_TYPE_INCOMPATIBLE",
        `Module "${urlStr}" is not of type "${type}"`,
      );
    }
    return true;
  }

  return { validateAttributes };
}

function createInternalModulesEsmResolve() {
  function legacyMainResolve(packageJSONUrl, packageConfig, base) {
    if (!(packageJSONUrl instanceof url.URL)) {
      const err = new Error("packageJSONUrl must be an instance of URL");
      err.code = "ERR_INTERNAL_ASSERTION";
      throw err;
    }
    if (typeof base !== "string" && !(base instanceof url.URL)) {
      throw new internalErrors.ERR_INVALID_ARG_TYPE("base", "string", base);
    }
    const pkgPath = url.fileURLToPath(new url.URL(".", packageJSONUrl));
    const main = packageConfig?.main;
    const candidates = [];
    if (typeof main === "string" && main.length > 0) {
      ArrayPrototypePush(
        candidates,
        main,
        `${main}.js`,
        `${main}.json`,
        `${main}.node`,
        `${main}/index.js`,
        `${main}/index.json`,
        `${main}/index.node`,
      );
    }
    ArrayPrototypePush(
      candidates,
      "./index.js",
      "./index.json",
      "./index.node",
    );
    for (let i = 0; i < candidates.length; i++) {
      const candidatePath = path.resolve(pkgPath, candidates[i]);
      if (
        process.permission && !process.permission.has("fs.read", candidatePath)
      ) {
        const err = new Error(
          `Access to this API has been restricted. Use --allow-fs-read to manage permissions.`,
        );
        err.code = "ERR_ACCESS_DENIED";
        err.permission = "FileSystemRead";
        err.resource = path.toNamespacedPath(candidatePath);
        throw err;
      }
      if (stat(candidatePath) === 0) {
        return url.pathToFileURL(candidatePath);
      }
    }
    const baseStr = base instanceof url.URL ? base.href : base;
    if (baseStr === "") {
      throw new internalErrors.ERR_INVALID_URL("");
    }
    const missingPath = path.resolve(
      pkgPath,
      typeof main === "string" && main.length > 0 ? main : "index.js",
    );
    const err = new Error(
      `Cannot find module '${missingPath}' imported from ${baseStr}`,
    );
    err.code = "ERR_MODULE_NOT_FOUND";
    throw err;
  }
  return { legacyMainResolve };
}

function createInternalModulesHelpers() {
  const loaderMethods = {
    __proto__: null,
    internalModuleStat(p) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.internalModuleStat(p);
        if (res !== undefined) return res;
      }
      return op_require_stat(p);
    },
    readFileSync(p, options) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.readModuleFileSync(p, options);
        if (res !== undefined) return res;
      }
      return op_require_read_file(p);
    },
    realpathSync(p) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.realpathModuleSync(p);
        if (res !== undefined) return res;
      }
      return op_require_real_path(p);
    },
    getNearestParentPackageJSON(p) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.getNearestParentPackageJSON(p);
        if (res !== undefined) {
          return res === kVfsLoaderNoResult ? undefined : res;
        }
      }
      return undefined;
    },
    readPackageJSON(p, isESM, base, specifier) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.readPackageJSON(p, isESM, base, specifier);
        if (res !== undefined) {
          return res === kVfsLoaderNoResult ? undefined : res;
        }
      }
      return undefined;
    },
    getPackageType(urlStr) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.getPackageType(urlStr);
        if (res !== undefined) {
          return res === kVfsLoaderNoResult ? undefined : res;
        }
      }
      return undefined;
    },
    getPackageScopeConfig(urlStr) {
      if (vfsHandlers !== null) {
        const res = vfsHandlers.getPackageScopeConfig(urlStr);
        if (res !== undefined) return res;
      }
      return undefined;
    },
    getResolutionRoot(p) {
      if (vfsHandlers !== null) {
        return vfsHandlers.getResolutionRoot(p);
      }
      return undefined;
    },
  };
  return {
    __proto__: null,
    loaderMethods,
    purgeRealpathCacheForPrefix: purgeModuleCachesForPrefix,
  };
}

internals.__vfsModuleLifecycle = {
  __proto__: null,
  onMount(_mountPoint, handlers) {
    vfsHandlers = handlers;
    if (!vfsEsmHooksActive) {
      vfsEsmHooksActive = true;
      _activateEsmHooks();
    }
  },
  onUnmount(mountPoint) {
    purgeModuleCachesForPrefix(mountPoint);
  },
  onUninstall() {
    vfsHandlers = null;
    if (vfsEsmHooksActive) {
      vfsEsmHooksActive = false;
      _activateEsmHooks();
    }
  },
};

internals.loadHookedCommonJS = loadHookedCommonJS;

export {
  builtinModules,
  createRequire,
  findPackageJSON,
  getBuiltinModule,
  isBuiltin,
  Module,
  SourceMap,
  syncBuiltinESMExports,
};
export const _cache = Module._cache;
export const _extensions = Module._extensions;
export const _findPath = Module._findPath;
export const _initPaths = Module._initPaths;
export const _load = Module._load;
export const _nodeModulePaths = Module._nodeModulePaths;
export const _pathCache = Module._pathCache;
export const _preloadModules = Module._preloadModules;
export const _resolveFilename = Module._resolveFilename;
export const _resolveLookupPaths = Module._resolveLookupPaths;
export const _stat = Module._stat;
export const runMain = Module.runMain;

export default Module;
