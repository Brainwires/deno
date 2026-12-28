// Copyright 2018-2026 the Deno authors. MIT license.

// deno-lint-ignore-file no-explicit-any

(function () {
const { core, primordials } = __bootstrap;
const { fs: fsConstants } = core.loadExtScript(
  "ext:deno_node/internal_binding/constants.ts",
);
const { codeMap } = core.loadExtScript(
  "ext:deno_node/internal_binding/uv.ts",
);
type BinaryOptionsArgument = any;
type CallbackWithError = any;
type FileOptions = any;
type FileOptionsArgument = any;
type TextOptionsArgument = any;
type WriteFileOptions = any;
const {
  getValidatedEncoding,
  isFd,
  fsReqCallback,
  isFileOptions,
  makeCallback,
  maybeCallback,
} = core.loadExtScript("ext:deno_node/_fs/_fs_common.ts");
type Encodings = any;
const {
  AbortError,
  denoErrorToNodeError,
  denoWriteFileErrorToNodeError,
  ERR_FS_FILE_TOO_LARGE,
  ERR_FS_WATCH_QUEUE_OVERFLOW,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const constants = core.loadExtScript("ext:deno_node/_fs/_fs_constants.ts");
const {
  CFISBIS,
  convertFileInfoToBigIntStats,
  convertFileInfoToStats,
} = core.createLazyLoader("ext:deno_node/internal/fs/stat_utils.ts")();
type statCallback = any;
type statCallbackBigInt = any;
type statOptions = any;
const { copyFile: copyFileImpl, copyFileSync: copyFileSyncImpl } = core
  .createLazyLoader(
    "ext:deno_node/_fs/_fs_copy.ts",
  )();
const { cp, cpSync } = core.loadExtScript("ext:deno_node/_fs/_fs_cp.ts");
const { default: Dir, openDirHandle, openDirHandleSync } = core
  .createLazyLoader(
    "ext:deno_node/_fs/_fs_dir.ts",
  )();
const { exists: existsImpl, existsSync: existsSyncImpl } = core
  .createLazyLoader(
    "ext:deno_node/_fs/_fs_exists.ts",
  )();
const { fstat: fstatImpl, fstatSync: fstatSyncImpl } = core.loadExtScript(
  "ext:deno_node/_fs/_fs_fstat.ts",
);
const { lstat: lstatImpl, lstatSync: lstatSyncImpl } = core.loadExtScript(
  "ext:deno_node/_fs/_fs_lstat.ts",
);
const { lutimes: lutimesImpl, lutimesSync: lutimesSyncImpl } = core
  .createLazyLoader(
    "ext:deno_node/_fs/_fs_lutimes.ts",
  )();
const { read, readSync } = core.createLazyLoader(
  "ext:deno_node/_fs/_fs_read.ts",
)();
const { readdir: readdirImpl, readdirSync: readdirSyncImpl } = core
  .createLazyLoader(
    "ext:deno_node/_fs/_fs_readdir.ts",
  )();
const { EventEmitter } = core.loadExtScript("ext:deno_node/_events.mjs");
const lazyTimers = core.createLazyLoader("node:timers");
const { clearTimeout, setTimeout } = lazyTimers();
type MaybeEmpty<T> = T | null | undefined;
const { deprecate, promisify } = core.loadExtScript("ext:deno_node/util.ts");
// internal/fs/{promises,streams,handle}.ts call `lazyFs()` at top-level to
// build promisified wrappers around members of `node:fs`. Loading them
// eagerly from inside fs.ts would re-enter the partially-loaded `node:fs`
// namespace and hit a TDZ error. Defer to first access of `fs.promises` etc.
const lazyInternalPromises = core.createLazyLoader(
  "ext:deno_node/internal/fs/promises.ts",
);
const lazyInternalStreams = core.createLazyLoader(
  "ext:deno_node/internal/fs/streams.mjs",
);
const lazyInternalHandle = core.createLazyLoader(
  "ext:deno_node/internal/fs/handle.ts",
);
// Backing storage so the lazy getters below can be paired with setters;
// some packages monkey-patch these on the `node:fs` namespace.
let _createReadStream: any;
let _createWriteStream: any;
let _ReadStream: any;
let _WriteStream: any;
let _promises: any;
const { default: SyncWriteStream } = core.loadExtScript(
  "ext:deno_node/internal/fs/sync_write_stream.js",
);
// Utf8Stream is only re-exported, never used at module body. Keep this as
// a thunk so loading fs.ts doesn't immediately pull fast-utf8-stream.js
// (which statically imports node:fs and triggers the whole stream subtree).
const lazyUtf8Stream = core.createLazyLoader(
  "ext:deno_node/internal/streams/fast-utf8-stream.js",
);
const {
  arrayBufferViewToUint8Array,
  BigIntStats,
  constants: fsUtilConstants,
  copyObject,
  Dirent,
  getDirents,
  getOptions,
  getValidatedFd,
  getValidatedPath,
  getValidatedPathToString,
  getValidMode,
  handleErrorFromBinding,
  kMaxUserId,
  Stats,
  stringToFlags,
  toUnixTimestamp,
  validateBufferArray,
  validateOffsetLengthWrite,
  validateRmdirOptions,
  validateRmOptions,
  validateRmOptionsSync,
  validateStringAfterArrayBufferView,
  warnOnNonPortableTemplate,
} = core.createLazyLoader("ext:deno_node/internal/fs/utils.mjs")();
const { vfsState } = core.createLazyLoader(
  "ext:deno_node/internal/fs/utils.mjs",
)();

// node:vfs: while a virtual file system is mounted, `vfsState.handlers`
// (internal/vfs/setup.js) answers the calls on its paths and virtual file
// descriptors, as in Node's lib/fs.js; a handler returns `undefined` for
// anything else, which then reaches the real file system (and Deno's
// permission checks) as before. These route a handler's promise to an
// error-first callback. Node's own setup.js has no `readv`, `writev`,
// `watchFile`, `unwatchFile` or `promisesWatch` handler, which its fs calls
// unconditionally; those are called only when present here.
function vfsResult(promise, callback) {
  if (promise === undefined) return false;
  PromisePrototypeThen(promise, (result) => callback(null, result), callback);
  return true;
}

function vfsVoid(promise, callback) {
  if (promise === undefined) return false;
  PromisePrototypeThen(promise, () => callback(null), callback);
  return true;
}

function vfsCheckAborted(signal, callback) {
  if (signal?.aborted) {
    callback(new AbortError(undefined, { cause: signal.reason }));
    return true;
  }
  return false;
}

function exists(path, callback) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.existsSync(path);
    if (result !== undefined) {
      lazyProcess().default.nextTick(makeCallback(callback), result);
      return;
    }
  }
  return existsImpl(path, callback);
}
function existsSync(path) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.existsSync(path);
    if (result !== undefined) return result;
  }
  return existsSyncImpl(path);
}

function fstat(fd, options, callback) {
  const h = vfsState.handlers;
  if (h !== null) {
    const cb = typeof options === "function" ? options : callback;
    const opts = typeof options === "function" ? undefined : options;
    if (
      vfsResult(h.fstat(fd, opts ?? { __proto__: null, bigint: false }), cb)
    ) {
      return;
    }
  }
  return fstatImpl(fd, options, callback);
}

function fstatSync(fd, options) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.fstatSync(fd, options);
    if (result !== undefined) return result;
  }
  return fstatSyncImpl(fd, options);
}

function lstat(path, options, callback) {
  const h = vfsState.handlers;
  if (h !== null) {
    const cb = typeof options === "function" ? options : callback;
    const opts = typeof options === "function" ? undefined : options;
    if (
      vfsResult(h.lstat(path, opts ?? { __proto__: null, bigint: false }), cb)
    ) {
      return;
    }
  }
  return lstatImpl(path, options, callback);
}

function lstatSync(path, options) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.lstatSync(path, options);
    if (result !== undefined) return result === null ? undefined : result;
  }
  return lstatSyncImpl(path, options);
}

function lutimes(path, atime, mtime, callback) {
  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.lutimes(path, atime, mtime), callback)) return;
  return lutimesImpl(path, atime, mtime, callback);
}

function lutimesSync(path, atime, mtime) {
  const h = vfsState.handlers;
  if (h !== null && h.lutimesSync(path, atime, mtime) !== undefined) return;
  return lutimesSyncImpl(path, atime, mtime);
}

function readdir(path, options, callback) {
  const h = vfsState.handlers;
  if (h !== null) {
    const cb = typeof options === "function" ? options : callback;
    const opts = typeof options === "function" ? undefined : options;
    if (vfsResult(h.readdir(path, getOptions(opts)), cb)) return;
  }
  if (fsBinding.readdir !== defaultBindingReaddir) {
    const cb = makeCallback(typeof options === "function" ? options : callback);
    const opts = getOptions(
      typeof options === "function" ? undefined : options,
    );
    if (!opts?.recursive) {
      const pathStr = getValidatedPathToString(path);
      const withFileTypes = Boolean(opts?.withFileTypes);
      const req = new FSReqCallback();
      req.oncomplete = (err: Error | null, results: any) => {
        if (err) {
          cb(err);
          return;
        }
        if (withFileTypes) {
          getDirents(pathStr, results, cb);
          return;
        }
        cb(null, results);
      };
      fsBinding.readdir(pathStr, opts?.encoding ?? "utf8", withFileTypes, req);
      return;
    }
  }
  return readdirImpl(path, options, callback);
}

function readdirSync(path, options) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.readdirSync(path, options);
    if (result !== undefined) return result;
  }
  if (fsBinding.readdir !== defaultBindingReaddir) {
    const opts = getOptions(options);
    if (!opts?.recursive) {
      const pathStr = getValidatedPathToString(path);
      const withFileTypes = Boolean(opts?.withFileTypes);
      const ctx = {};
      const result = fsBinding.readdir(
        pathStr,
        opts?.encoding ?? "utf8",
        withFileTypes,
        undefined,
        ctx,
      );
      handleErrorFromBinding(ctx);
      return withFileTypes ? getDirents(pathStr, result) : result;
    }
  }
  return readdirSyncImpl(path, options);
}

function copyFile(src, dest, mode, callback) {
  const h = vfsState.handlers;
  if (h !== null) {
    const cb = typeof mode === "function" ? mode : callback;
    const m = typeof mode === "function" ? 0 : mode;
    if (vfsVoid(h.copyFile(src, dest, m), cb)) return;
  }
  return copyFileImpl(src, dest, mode, callback);
}

function copyFileSync(src, dest, mode) {
  const h = vfsState.handlers;
  if (h !== null && h.copyFileSync(src, dest, mode) !== undefined) return;
  return copyFileSyncImpl(src, dest, mode);
}
const { glob, globSync } = core.createLazyLoader(
  "ext:deno_node/_fs/_fs_glob.ts",
)();
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const lazyProcess = core.createLazyLoader("node:process");
const { isIterable } = core.loadExtScript(
  "ext:deno_node/internal/streams/utils.js",
);
type FileHandle = any;
type ErrnoException = any;
type BufferEncoding = any;
const {
  op_fs_read_file_async,
  op_fs_read_file_sync,
  op_node_fs_close,
  op_node_fs_fchmod,
  op_node_fs_fchmod_sync,
  op_node_fs_fchown,
  op_node_fs_fchown_sync,
  op_node_fs_fdatasync,
  op_node_fs_fdatasync_sync,
  op_node_fs_fstat,
  op_node_fs_fstat_sync,
  op_node_fs_fsync,
  op_node_fs_fsync_sync,
  op_node_fs_ftruncate,
  op_node_fs_ftruncate_sync,
  op_node_fs_futimes,
  op_node_fs_futimes_sync,
  op_node_fs_read_deferred,
  op_node_fs_read_file_sync,
  op_node_fs_read_sync,
  op_node_fs_write_deferred,
  op_node_fs_write_sync,
  op_node_lchmod,
  op_node_lchmod_sync,
  op_node_lchown,
  op_node_lchown_sync,
  op_node_mkdtemp,
  op_node_mkdtemp_sync,
  op_node_open,
  op_node_open_sync,
  op_node_rmdir,
  op_node_rmdir_sync,
  op_node_statfs,
  op_node_statfs_sync,
} = core.ops;
const {
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  uvException,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { isMacOS, isWindows } = core.loadExtScript(
  "ext:deno_node/_util/os.ts",
);
const {
  customPromisifyArgs,
  kEmptyObject,
  normalizeEncoding,
  sleep,
} = core.loadExtScript("ext:deno_node/internal/util.mjs");
const lazyPath = core.createLazyLoader("node:path");
const pathModule = lazyPath();
const { basename, relative, resolve, toNamespacedPath } = pathModule;
type Encoding = any;
const {
  parseFileMode,
  validateAbortSignal,
  validateBoolean,
  validateEncoding,
  validateFunction,
  validateInt32,
  validateInteger,
  validateObject,
  validateOneOf,
  validateString,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { isArrayBufferView, isDataView } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const { Blob, markFileBackedBlob } = core.loadExtScript(
  "ext:deno_web/09_file.js",
);
// Re-exported under both names for tests.
const _toUnixTimestamp = toUnixTimestamp;
const assert = core.loadExtScript("ext:deno_node/internal/assert.mjs");
const {
  createFSReqCallback,
  unregisterActiveRequest,
} = core.loadExtScript("ext:deno_node/internal/process/active_resources.ts");

const {
  ArrayBufferIsView,
  ArrayIsArray,
  BigInt,
  BigInt64Array,
  Boolean,
  DataViewPrototypeGetBuffer,
  DataViewPrototypeGetByteLength,
  DataViewPrototypeGetByteOffset,
  DateUTC,
  Error,
  FinalizationRegistryPrototypeRegister,
  FinalizationRegistryPrototypeUnregister,
  Float64Array,
  FunctionPrototypeBind,
  ErrorPrototype,
  MapPrototypeDelete,
  MapPrototypeGet,
  MapPrototypeSet,
  MathMax,
  MathMin,
  MathTrunc,
  Number,
  NumberIsFinite,
  NumberIsNaN,
  ObjectDefineProperty,
  ObjectPrototypeIsPrototypeOf,
  ObjectSetPrototypeOf,
  Promise,
  PromisePrototypeThen,
  PromiseResolve,
  RegExpPrototype,
  RegExpPrototypeTest,
  SafeFinalizationRegistry,
  SafeMap,
  StringPrototypeToString,
  SymbolAsyncIterator,
  SymbolDispose,
  Symbol,
  SymbolFor,
  ArrayPrototypePush,
  ArrayPrototypeShift,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
  TypedArrayPrototypeSet,
  TypedArrayPrototypeSubarray,
  Uint8Array,
  queueMicrotask,
} = primordials;

const lazyAsyncHooks = () =>
  core.loadExtScript("ext:deno_node/internal/async_hooks.ts");
const { kCustomPromisifiedSymbol } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
// As _fs_exists.ts does for its own: `promisify(fs.exists)` resolves with the
// boolean, and through this wrapper.
const existsPromisified = (path) =>
  new Promise((resolve) => exists(path, resolve));
ObjectDefineProperty(existsPromisified, "name", {
  __proto__: null,
  value: "exists",
  configurable: true,
});
ObjectDefineProperty(exists, kCustomPromisifiedSymbol, {
  __proto__: null,
  value: existsPromisified,
  enumerable: false,
  writable: false,
  configurable: true,
});

const { pathFromURL } = core.loadExtScript("ext:deno_web/00_infra.js");
const { URLPrototype } = core.loadExtScript("ext:deno_web/00_url.js");

const {
  kIoMaxLength,
  kReadFileUnknownBufferLength,
} = fsUtilConstants;

const defaultStatOptions = ObjectSetPrototypeOf({ bigint: false }, null);
const defaultStatSyncOptions = ObjectSetPrototypeOf({
  bigint: false,
  throwIfNoEntry: true,
}, null);

function stat(
  path: string | Buffer | URL,
  callback: statCallback,
): void;
function stat(
  path: string | Buffer | URL,
  options: { bigint: false },
  callback: statCallback,
): void;
function stat(
  path: string | Buffer | URL,
  options: { bigint: true },
  callback: statCallbackBigInt,
): void;
function stat(
  path: string | Buffer | URL,
  options:
    | statCallback
    | statCallbackBigInt
    | statOptions = defaultStatOptions,
  callback?: statCallback | statCallbackBigInt,
) {
  if (typeof options === "function") {
    callback = options;
    options = defaultStatOptions;
  }
  callback = makeCallback(callback);
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null && vfsResult(h.stat(path, options), callback)) return;

  // Node's lib/fs.js stat(): validate and support both pre-aborted and
  // in-flight `options.signal`.
  const signal = (options as statOptions)?.signal;
  validateAbortSignal(signal, "options.signal");
  if (signal?.aborted) {
    callback(new AbortError(undefined, { cause: signal.reason }));
    return;
  }
  let settled = false;
  const onAbort = () => {
    if (settled) return;
    settled = true;
    callback(new AbortError(undefined, { cause: signal.reason }));
  };
  if (signal !== undefined) {
    signal.addEventListener("abort", onAbort, { once: true });
  }

  PromisePrototypeThen(
    Deno.stat(path),
    (stat) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener("abort", onAbort);
      callback(null, CFISBIS(stat, options.bigint));
    },
    (err) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener("abort", onAbort);
      // Match Node: `{ throwIfNoEntry: false }` suppresses ENOENT and yields
      // undefined stats, matching the behavior of binding.stat(..., false)
      // in lib/fs.js stat().
      if (
        (options as statOptions)?.throwIfNoEntry === false &&
        ObjectPrototypeIsPrototypeOf(Deno.errors.NotFound.prototype, err)
      ) {
        callback(null, undefined);
        return;
      }
      callback(
        denoErrorToNodeError(err, { syscall: "stat", path }),
      );
    },
  );
}

function statSync(path: string | Buffer | URL): Stats;
function statSync(
  path: string | Buffer | URL,
  options: { bigint: false; throwIfNoEntry: true },
): Stats;
function statSync(
  path: string | Buffer | URL,
  options: { bigint: false; throwIfNoEntry: false },
): Stats | undefined;
function statSync(
  path: string | Buffer | URL,
  options: { bigint: true; throwIfNoEntry: true },
): BigIntStats;
function statSync(
  path: string | Buffer | URL,
  options: { bigint: true; throwIfNoEntry: false },
): BigIntStats | undefined;
function statSync(
  path: string | Buffer | URL,
  options: statOptions = defaultStatSyncOptions,
): Stats | BigIntStats | undefined {
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.statSync(path, options);
    if (result !== undefined) return result === null ? undefined : result;
  }

  try {
    const origin = Deno.statSync(path);
    return CFISBIS(origin, options.bigint);
  } catch (err) {
    if (
      options?.throwIfNoEntry === false &&
      ObjectPrototypeIsPrototypeOf(Deno.errors.NotFound.prototype, err)
    ) {
      return;
    }
    if (ObjectPrototypeIsPrototypeOf(ErrorPrototype, err)) {
      throw denoErrorToNodeError(err as Error, {
        syscall: "stat",
        path,
      });
    } else {
      throw err;
    }
  }
}

// -- realpath --

type RealpathEncoding = BufferEncoding | "buffer";
type RealpathEncodingObj = { encoding?: RealpathEncoding };
type RealpathOptions = RealpathEncoding | RealpathEncodingObj;
type RealpathCallback = (
  err: Error | null,
  path?: string | Buffer,
) => void;

function encodeRealpathResult(
  result: string,
  options?: RealpathEncodingObj,
): string | Buffer {
  if (!options || !options.encoding || options.encoding === "utf8") {
    return result;
  }

  const asBuffer = Buffer.from(result);
  if (options.encoding === "buffer") {
    return asBuffer;
  }
  // deno-lint-ignore deno-internal/prefer-primordials
  return asBuffer.toString(options.encoding);
}

function realpathImpl(
  path: string | Buffer,
  options:
    | RealpathOptions
    | RealpathCallback
    | RealpathEncoding
    | undefined,
  callback: RealpathCallback | undefined,
  syscall: "lstat" | "realpath",
) {
  if (typeof options === "function") {
    callback = options;
  }
  validateFunction(callback, "cb");
  options = getOptions(options) as RealpathEncodingObj;
  const validatedPath = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null && vfsResult(h.realpath(validatedPath, options), callback)) {
    return;
  }

  PromisePrototypeThen(
    Deno.realPath(validatedPath),
    (resolved) =>
      callback!(null, encodeRealpathResult(resolved, options as never)),
    (err) =>
      callback!(
        denoErrorToNodeError(err as Error, {
          syscall,
          path: validatedPath,
        }),
      ),
  );
}

function realpath(
  path: string | Buffer,
  options?: RealpathOptions | RealpathCallback | RealpathEncoding,
  callback?: RealpathCallback,
) {
  // Match Node: `fs.realpath` uses lstat under the hood and emits
  // `syscall: 'lstat'`; `fs.realpath.native` calls the platform realpath
  // and emits `syscall: 'realpath'` (see lib/fs.js).
  realpathImpl(path, options, callback, "lstat");
}

realpath.native = function realpath_native(
  path: string | Buffer,
  options?: RealpathOptions | RealpathCallback | RealpathEncoding,
  callback?: RealpathCallback,
) {
  realpathImpl(path, options, callback, "realpath");
};

function realpathSyncImpl(
  path: string,
  options: RealpathOptions | RealpathEncoding | undefined,
  syscall: "lstat" | "realpath",
): string | Buffer {
  options = getOptions(options) as RealpathEncodingObj;
  const validatedPath = getValidatedPathToString(path);
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.realpathSync(validatedPath, options);
    if (result !== undefined) return result;
  }
  try {
    const result = Deno.realPathSync(validatedPath);
    return encodeRealpathResult(result, options);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, {
      syscall,
      path: validatedPath,
    });
  }
}

function realpathSync(
  path: string,
  options?: RealpathOptions | RealpathEncoding,
): string | Buffer {
  return realpathSyncImpl(path, options, "lstat");
}

realpathSync.native = function realpathSync_native(
  path: string,
  options?: RealpathOptions | RealpathEncoding,
): string | Buffer {
  return realpathSyncImpl(path, options, "realpath");
};

// -- readv --

type ReadvCallback = (
  err: ErrnoException | null,
  bytesRead: number,
  buffers: readonly ArrayBufferView[],
) => void;

function prepareReadvBuffers(
  buffers: readonly ArrayBufferView[],
  allowDirect: boolean,
) {
  const views: Uint8Array[] = [];
  const lengths: number[] = [];
  let length = 0;
  for (let i = 0; i < buffers.length; i++) {
    const view = arrayBufferViewToUint8Array(buffers[i]);
    const viewLength = TypedArrayPrototypeGetByteLength(view);
    ArrayPrototypePush(views, view);
    ArrayPrototypePush(lengths, viewLength);
    length += viewLength;
  }

  if (allowDirect && views.length === 1) {
    return { buffer: views[0], lengths, needsScatter: false, views };
  }

  // A staging buffer preserves one-read semantics while safely supporting
  // duplicate and overlapping views.
  return {
    buffer: new Uint8Array(length),
    lengths,
    needsScatter: true,
    views,
  };
}

function scatterReadvBuffer(
  source: Uint8Array,
  views: Uint8Array[],
  lengths: number[],
  bytesRead: number,
) {
  let offset = 0;
  for (let i = 0; i < views.length && offset < bytesRead; i++) {
    const view = views[i];
    const length = MathMin(
      lengths[i],
      TypedArrayPrototypeGetByteLength(view),
      bytesRead - offset,
    );
    if (length > 0) {
      TypedArrayPrototypeSet(
        view,
        TypedArrayPrototypeSubarray(source, offset, offset + length),
      );
    }
    offset += lengths[i];
  }
}

function readv(
  fd: number,
  buffers: readonly ArrayBufferView[],
  callback: ReadvCallback,
): void;
function readv(
  fd: number,
  buffers: readonly ArrayBufferView[],
  position: number | ReadvCallback,
  callback?: ReadvCallback,
): void {
  if (typeof fd !== "number") {
    throw new ERR_INVALID_ARG_TYPE("fd", "number", fd);
  }
  fd = getValidatedFd(fd);
  validateBufferArray(buffers);
  const cb = maybeCallback(callback || position) as ReadvCallback;
  let pos: number | null = null;
  if (typeof position === "number") {
    validateInteger(position, "position", 0);
    pos = position;
  }
  const h = vfsState.handlers;
  if (h !== null) {
    const promise = h.readv?.(fd, buffers, pos);
    if (promise !== undefined) {
      PromisePrototypeThen(
        promise,
        (read) => cb(null, read, buffers),
        cb,
      );
      return;
    }
  }

  if (buffers.length === 0) {
    lazyProcess().default.nextTick(cb, null, 0, buffers);
    return;
  }
  const { buffer, lengths, views } = prepareReadvBuffers(buffers, false);

  PromisePrototypeThen(
    op_node_fs_read_deferred(fd, buffer, pos === null ? -1n : BigInt(pos)),
    (numRead) => {
      scatterReadvBuffer(buffer, views, lengths, numRead);
      cb(null, numRead, buffers);
    },
    (err) => {
      cb(denoErrorToNodeError(err, { syscall: "read" }), 0, buffers);
    },
  );
}

ObjectDefineProperty(readv, customPromisifyArgs, {
  __proto__: null,
  value: ["bytesRead", "buffers"],
  enumerable: false,
});

interface ReadVResult {
  bytesRead: number;
  buffers: readonly ArrayBufferView[];
}

function readvSync(
  fd: number,
  buffers: readonly ArrayBufferView[],
  position: number | null = null,
): number {
  if (typeof fd !== "number") {
    throw new ERR_INVALID_ARG_TYPE("fd", "number", fd);
  }
  fd = getValidatedFd(fd);
  validateBufferArray(buffers);

  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.readvSync(fd, buffers, position);
    if (result !== undefined) return result;
  }
  if (buffers.length === 0) {
    return 0;
  }
  if (typeof position === "number") {
    validateInteger(position, "position", 0);
  }

  const { buffer, lengths, needsScatter, views } = prepareReadvBuffers(
    buffers,
    true,
  );
  try {
    const numRead = op_node_fs_read_sync(
      fd,
      buffer,
      typeof position === "number" ? BigInt(position) : -1n,
    );
    if (needsScatter) {
      scatterReadvBuffer(buffer, views, lengths, numRead);
    }
    return numRead;
  } catch (err) {
    throw denoErrorToNodeError(err as Error, { syscall: "read" });
  }
}

function readvPromise(
  fd: number,
  buffers: readonly ArrayBufferView[],
  position?: number,
): Promise<ReadVResult> {
  return new Promise((resolve, reject) => {
    readv(fd, buffers, position ?? null, (err, bytesRead, buffers) => {
      if (err) reject(err);
      else resolve({ bytesRead, buffers });
    });
  });
}

// -- readFile --

const readFileDefaultOptions = ObjectSetPrototypeOf({ flag: "r" }, null);

function readFileMaybeDecode(data: Uint8Array, encoding: Encodings): string;
function readFileMaybeDecode(
  data: Uint8Array,
  encoding: null | undefined,
): Buffer;
function readFileMaybeDecode(
  data: Uint8Array,
  encoding: Encodings | null | undefined,
): string | Buffer {
  // deno-lint-ignore deno-internal/prefer-primordials
  const buffer = Buffer.from(data.buffer, data.byteOffset, data.byteLength);
  // deno-lint-ignore deno-internal/prefer-primordials
  if (encoding) return buffer.toString(encoding);
  return buffer;
}

// Node 26's `options.buffer` (`lib/internal/fs/utils.js`,
// `validateReadFileBufferOptions`): a `Buffer`, `TypedArray` or `DataView` to
// read the file into, or a function that takes the file size and returns one.
function validateReadFileBufferOption(options: unknown) {
  // deno-lint-ignore deno-internal/prefer-primordials
  const buffer = (options as { buffer?: unknown } | null)?.buffer;
  if (
    buffer !== undefined && typeof buffer !== "function" &&
    !isArrayBufferView(buffer)
  ) {
    throw new ERR_INVALID_ARG_TYPE(
      "options.buffer",
      ["Buffer", "TypedArray", "DataView", "Function"],
      buffer,
    );
  }
}

// The file's bytes copied into the caller's `options.buffer`, returned as the
// `Buffer` view of the part that holds them (Node's `getReadFileBuffer()`). A
// buffer smaller than the file is `ERR_INVALID_ARG_VALUE`. The size passed to
// a `buffer()` function is the length read, which is the file's size for a
// regular file (Node passes `fstat`'s size, 0 for other files).
function readFileIntoUserBuffer(
  data: Uint8Array,
  options: { buffer?: unknown },
): Buffer {
  const size = TypedArrayPrototypeGetByteLength(data);
  // deno-lint-ignore deno-internal/prefer-primordials
  let buffer = options.buffer;
  const name = typeof buffer === "function"
    ? "options.buffer().byteLength"
    : "options.buffer.byteLength";
  if (typeof buffer === "function") {
    buffer = buffer(size);
    if (!isArrayBufferView(buffer)) {
      throw new ERR_INVALID_ARG_TYPE(
        "options.buffer()",
        ["Buffer", "TypedArray", "DataView"],
        buffer,
      );
    }
  }
  const view = buffer as ArrayBufferView;
  // deno-lint-ignore deno-internal/prefer-primordials
  const target = Buffer.from(view.buffer, view.byteOffset, view.byteLength);
  // deno-lint-ignore deno-internal/prefer-primordials
  if (size > view.byteLength) {
    throw new ERR_INVALID_ARG_VALUE(
      name,
      // deno-lint-ignore deno-internal/prefer-primordials
      view.byteLength,
      `is smaller than the file size of ${size} bytes`,
    );
  }
  TypedArrayPrototypeSet(target, data);
  return TypedArrayPrototypeSubarray(target, 0, size) as Buffer;
}

// Node refuses a regular file larger than `kIoMaxLength` (2 GiB - 1) before
// reading it (`lib/fs.js`, `tryCreateBuffer` / `readFileAfterStat`). The read
// ops take the same limit and answer `null` without reading such a file; the
// size for the message is read again here.
function readFileTooLarge(path: string): never {
  let size = kIoMaxLength + 1;
  try {
    size = statSync(path).size;
  } catch {
    // The file changed or went away since: the limit is still what was hit.
  }
  throw new ERR_FS_FILE_TOO_LARGE(size);
}

function readFileResult(
  data: Uint8Array,
  options: { buffer?: unknown; encoding?: Encodings | null } | undefined,
): string | Buffer {
  // A file without a size (a pipe, a device) is read whole, so its length is
  // checked here.
  const length = TypedArrayPrototypeGetByteLength(data);
  if (length > kIoMaxLength) {
    throw new ERR_FS_FILE_TOO_LARGE(length);
  }
  // deno-lint-ignore deno-internal/prefer-primordials
  if (options?.buffer !== undefined) {
    const buffer = readFileIntoUserBuffer(data, options);
    // deno-lint-ignore deno-internal/prefer-primordials
    return options.encoding ? buffer.toString(options.encoding) : buffer;
  }
  return readFileMaybeDecode(data, options?.encoding);
}

type ReadFileTextCallback = (err: Error | null, data?: string) => void;
type ReadFileBinaryCallback = (err: Error | null, data?: Buffer) => void;
type ReadFileGenericCallback = (
  err: Error | null,
  data?: string | Buffer,
) => void;
type ReadFileCallback =
  | ReadFileTextCallback
  | ReadFileBinaryCallback
  | ReadFileGenericCallback;
type ReadFilePath = string | URL | FileHandle | number;

async function readFileAsync(
  path: string,
  options: FileOptions | undefined,
): Promise<Uint8Array | null> {
  const flagsNumber = stringToFlags(options!.flag, "options.flag");
  const signal = options?.signal;
  if (signal) {
    signal.throwIfAborted();
    const fd = await op_node_open(path, flagsNumber, 0o666);
    try {
      return await readFileFromFd(fd, options);
    } finally {
      op_node_fs_close(fd);
    }
  }

  return await op_fs_read_file_async(
    path,
    undefined,
    flagsNumber,
    kIoMaxLength,
  );
}

function readFileCheckAborted(signal: AbortSignal | undefined) {
  if (signal?.aborted) {
    throw new AbortError(undefined, { cause: signal.reason });
  }
}

function readFileConcatBuffers(buffers: Uint8Array[]): Uint8Array {
  let totalLen = 0;
  for (let i = 0; i < buffers.length; ++i) {
    totalLen += TypedArrayPrototypeGetByteLength(buffers[i]);
  }

  const contents = new Uint8Array(totalLen);
  let n = 0;
  for (let i = 0; i < buffers.length; ++i) {
    const buf = buffers[i];
    TypedArrayPrototypeSet(contents, buf, n);
    n += TypedArrayPrototypeGetByteLength(buf);
  }

  return contents;
}

async function readFileFromFd(fd: number, options?: FileOptions) {
  const signal = options?.signal;
  readFileCheckAborted(signal);

  let isFile: boolean;
  let size: number;
  if (typeof fsBinding.fstat === "function") {
    const statFields = await fsBinding.fstat(fd, false);
    readFileCheckAborted(signal);
    if (ArrayIsArray(statFields) || ArrayBufferIsView(statFields)) {
      isFile = (statFields[1] & fsConstants.S_IFMT) === fsConstants.S_IFREG;
      size = Number(statFields[8] ?? 0);
    } else {
      isFile = Boolean(statFields?.isFile);
      size = isFile ? Number(statFields?.size ?? 0) : 0;
    }
  } else {
    const statFields = op_node_fs_fstat_sync(fd);
    readFileCheckAborted(signal);
    isFile = statFields.isFile;
    size = isFile ? statFields.size : 0;
  }

  if (size > kIoMaxLength) {
    throw new ERR_FS_FILE_TOO_LARGE(size);
  }

  if (isFile && size > 0) {
    // Known size: read into a single buffer with an advancing offset.
    // Mirrors Node's readFileHandle which avoids the subarray-aliasing trap
    // by writing successive reads into different regions of one buffer.
    const buffer = new Uint8Array(size);
    let totalRead = 0;
    while (totalRead < size) {
      readFileCheckAborted(signal);
      const slice = TypedArrayPrototypeSubarray(buffer, totalRead);
      // Use the deferred op so we yield to the event loop between reads,
      // allowing abort signals scheduled via lazyProcess().default.nextTick to fire.
      const nread = await op_node_fs_read_deferred(fd, slice, -1n);
      if (nread === 0) break;
      totalRead += nread;
    }
    readFileCheckAborted(signal);
    return totalRead === size
      ? buffer
      : TypedArrayPrototypeSubarray(buffer, 0, totalRead);
  }

  // Unknown size (pipes, sockets, /dev/stdin): allocate a fresh buffer per
  // iteration so pushed subarrays don't alias a reused read buffer.
  const buffers: Uint8Array[] = [];
  let totalRead = 0;
  while (true) {
    readFileCheckAborted(signal);
    const chunk = new Uint8Array(kReadFileUnknownBufferLength);
    const nread = await op_node_fs_read_deferred(fd, chunk, -1n);
    if (nread === 0) break;
    totalRead += nread;
    if (totalRead > kIoMaxLength) {
      throw new ERR_FS_FILE_TOO_LARGE(totalRead);
    }
    ArrayPrototypePush(buffers, TypedArrayPrototypeSubarray(chunk, 0, nread));
  }

  return readFileConcatBuffers(buffers);
}

function readFile(
  path: ReadFilePath,
  options: TextOptionsArgument,
  callback: ReadFileTextCallback,
): void;
function readFile(
  path: ReadFilePath,
  options: BinaryOptionsArgument,
  callback: ReadFileBinaryCallback,
): void;
function readFile(
  path: ReadFilePath,
  options: null | undefined | FileOptionsArgument,
  callback: ReadFileBinaryCallback,
): void;
function readFile(
  path: string | URL,
  callback: ReadFileBinaryCallback,
): void;
function readFile(
  pathOrRid: ReadFilePath,
  optOrCallback?:
    | FileOptionsArgument
    | ReadFileCallback
    | null
    | undefined,
  callback?: ReadFileCallback,
) {
  if (
    ObjectPrototypeIsPrototypeOf(
      lazyInternalHandle().FileHandle.prototype,
      pathOrRid,
    )
  ) {
    pathOrRid = (pathOrRid as FileHandle).fd;
  } else if (typeof pathOrRid !== "number") {
    pathOrRid = getValidatedPathToString(pathOrRid as string);
  }

  let cb: ReadFileCallback | undefined;
  if (typeof optOrCallback === "function") {
    cb = optOrCallback;
  } else {
    cb = callback;
  }
  // While a hook is enabled, a path is read as Node does it: open, fstat,
  // read and close, each its own FSREQCALLBACK triggered by the previous one.
  if (
    typeof cb === "function" && typeof pathOrRid === "string" &&
    vfsState.handlers === null && lazyAsyncHooks().enabledHooksExist()
  ) {
    const options = getOptions<FileOptions>(
      optOrCallback,
      readFileDefaultOptions,
    );
    validateReadFileBufferOption(options);
    if (!options.signal) {
      readFileAsRequests(pathOrRid, options, cb);
      return;
    }
  }
  if (typeof cb === "function") cb = fsReqCallback(cb);

  const h = vfsState.handlers;
  if (h !== null && cb) {
    const opts = typeof optOrCallback === "function"
      ? undefined
      : optOrCallback;
    if (vfsCheckAborted(opts?.signal, cb)) return;
    if (vfsResult(h.readFile(pathOrRid, opts), cb)) return;
  }

  const options = getOptions<FileOptions>(
    optOrCallback,
    readFileDefaultOptions,
  );
  validateReadFileBufferOption(options);

  let p: Promise<Uint8Array | null>;
  if (typeof pathOrRid === "string") {
    p = readFileAsync(pathOrRid, options);
  } else {
    p = readFileFromFd(pathOrRid as number, options);
  }

  if (cb) {
    PromisePrototypeThen(
      p,
      (data: Uint8Array | null) => {
        let textOrBuffer;
        try {
          if (data === null) readFileTooLarge(pathOrRid as string);
          textOrBuffer = readFileResult(data, options);
        } catch (err) {
          (cb as ReadFileBinaryCallback)(err as Error);
          return;
        }
        (cb as ReadFileBinaryCallback)(null, textOrBuffer as Buffer);
      },
      (err) =>
        cb &&
        cb(
          denoErrorToNodeError(err, {
            path: typeof pathOrRid === "string" ? pathOrRid : undefined,
            syscall:
              typeof pathOrRid !== "string" || err?.name === "IsADirectory" ||
                err?.code === "EISDIR"
                ? "read"
                : "open",
          }),
        ),
    );
  }
}

// fs.close() completes in a microtask; Node's close is a request that
// completes on a later loop turn, after the previous request's `destroy`.
function closeAsRequest(fd: number, callback: (err: Error | null) => void) {
  const cb = fsReqCallback(callback);
  lazyTimers().default.setImmediate(() => {
    let error = null;
    try {
      op_node_fs_close(fd);
    } catch (err) {
      error = denoErrorToNodeError(err as Error, { syscall: "close" });
    }
    cb(error);
  });
}

function readFileAsRequests(
  path: string,
  options: FileOptions,
  callback: (err: any, data?: any) => void,
) {
  open(path, options.flag ?? "r", 0o666, (err, fd) => {
    if (err) return callback(err);
    fstat(fd, (err, stats) => {
      if (err) return close(fd, () => callback(err));
      const size = stats.isFile() ? stats.size : 0;
      const chunks: Uint8Array[] = [];
      let total = 0;
      const finish = () => {
        closeAsRequest(fd, (err) => {
          if (err) return callback(err);
          const data = new Uint8Array(total);
          let offset = 0;
          for (let i = 0; i < chunks.length; i++) {
            TypedArrayPrototypeSet(data, chunks[i], offset);
            offset += TypedArrayPrototypeGetByteLength(chunks[i]);
          }
          let result;
          try {
            result = readFileResult(data, options);
          } catch (e) {
            return callback(e);
          }
          callback(null, result);
        });
      };
      const readMore = () => {
        const buffer = Buffer.allocUnsafe(
          size > 0 ? size - total : kReadFileUnknownBufferLength,
        );
        read(fd, buffer, 0, buffer.length, null, (err, bytesRead) => {
          if (err) return close(fd, () => callback(err));
          if (bytesRead === 0) return finish();
          ArrayPrototypePush(
            chunks,
            TypedArrayPrototypeSubarray(buffer, 0, bytesRead),
          );
          total += bytesRead;
          if (size > 0 && total >= size) return finish();
          readMore();
        });
      };
      readMore();
    });
  });
}

function readFilePromise(
  path: ReadFilePath,
  options?: FileOptionsArgument | null | undefined,
): Promise<any> {
  return new Promise((resolve, reject) => {
    readFile(path, options, (err, data) => {
      if (err) reject(err);
      else resolve(data);
    });
  });
}

function readFileSync(
  path: string | URL | number,
  opt: TextOptionsArgument,
): string;
function readFileSync(
  path: string | URL | number,
  opt?: BinaryOptionsArgument,
): Buffer;
function readFileSync(
  path: string | URL | number,
  opt?: FileOptionsArgument,
): string | Buffer {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.readFileSync(path, opt);
    if (result !== undefined) return result;
  }
  const options = getOptions<FileOptions>(opt, readFileDefaultOptions);
  validateReadFileBufferOption(options);

  let data;
  if (typeof path === "number") {
    data = op_node_fs_read_file_sync(path);
  } else {
    // Validate/convert path to string (throws on invalid types)
    path = getValidatedPathToString(path as unknown as string);

    const flagsNumber = stringToFlags(options?.flag, "options.flag");
    try {
      data = op_fs_read_file_sync(path, flagsNumber, kIoMaxLength);
    } catch (err) {
      throw denoErrorToNodeError(err, { path, syscall: "open" });
    }
    if (data === null) readFileTooLarge(path);
  }
  return readFileResult(data, options);
}

// -- readlink --

type ReadlinkCallback = (
  err: MaybeEmpty<Error>,
  linkString: MaybeEmpty<string | Uint8Array>,
) => void;

interface ReadlinkOptions {
  encoding?: string | null;
}

// Node's readlink(): the link is returned in `options.encoding`, a `Buffer`
// for `"buffer"`; `getOptions()` rejects an unknown encoding with
// `ERR_INVALID_ARG_VALUE`.
function readlinkMaybeEncode(
  data: string,
  encoding: string | null,
): string | Uint8Array {
  if (encoding === null || encoding === "utf8" || encoding === "utf-8") {
    return data;
  }
  const buffer = Buffer.from(data, "utf8");
  if (encoding === "buffer") {
    return buffer;
  }
  // deno-lint-ignore deno-internal/prefer-primordials
  return buffer.toString(encoding);
}

function readlinkGetEncoding(
  optOrCallback?: ReadlinkOptions | ReadlinkCallback,
): string | null {
  if (typeof optOrCallback === "function") {
    return null;
  }
  return getOptions(optOrCallback, kEmptyObject).encoding ?? null;
}

function readlink(
  path: string | Buffer | URL,
  optOrCallback: ReadlinkCallback | ReadlinkOptions,
  callback?: ReadlinkCallback,
) {
  path = getValidatedPathToString(path);

  let cb: ReadlinkCallback | undefined;
  if (typeof optOrCallback === "function") {
    cb = optOrCallback;
  } else {
    cb = callback;
  }
  cb = makeCallback(cb);

  const h = vfsState.handlers;
  if (
    h !== null &&
    vfsResult(
      h.readlink(
        path,
        typeof optOrCallback === "function" ? undefined : optOrCallback,
      ),
      cb,
    )
  ) return;

  const encoding = readlinkGetEncoding(optOrCallback);

  PromisePrototypeThen(
    Deno.readLink(path),
    (data: string) => {
      const res = readlinkMaybeEncode(data, encoding);
      if (cb) cb(null, res);
    },
    (err: Error) => {
      if (cb) {
        (cb as (e: Error) => void)(denoErrorToNodeError(err, {
          syscall: "readlink",
          path,
        }));
      }
    },
  );
}

const readlinkPromise = promisify(readlink) as (
  path: string | Buffer | URL,
  opt?: ReadlinkOptions,
) => Promise<string | Uint8Array>;

function readlinkSync(
  path: string | Buffer | URL,
  opt?: ReadlinkOptions,
): string | Uint8Array {
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.readlinkSync(path, opt);
    if (result !== undefined) return result;
  }
  const encoding = readlinkGetEncoding(opt);

  try {
    return readlinkMaybeEncode(Deno.readLinkSync(path), encoding);
  } catch (error) {
    throw denoErrorToNodeError(error, {
      syscall: "readlink",
      path,
    });
  }
}

// -- statfs --

type StatFsCallback<T> = (err: Error | null, stats?: StatFs<T>) => void;

type StatFsOptions = {
  bigint?: boolean;
};

class StatFs<T> {
  type: T;
  bsize: T;
  frsize: T;
  blocks: T;
  bfree: T;
  bavail: T;
  files: T;
  ffree: T;
  constructor(
    type: T,
    bsize: T,
    frsize: T,
    blocks: T,
    bfree: T,
    bavail: T,
    files: T,
    ffree: T,
  ) {
    this.type = type;
    this.bsize = bsize;
    this.frsize = frsize;
    this.blocks = blocks;
    this.bfree = bfree;
    this.bavail = bavail;
    this.files = files;
    this.ffree = ffree;
  }
}

type StatFsOpResult = {
  type: number;
  bsize: number;
  blocks: number;
  bfree: number;
  bavail: number;
  files: number;
  ffree: number;
};

function opResultToStatFs(
  result: StatFsOpResult,
  bigint: true,
): StatFs<bigint>;
function opResultToStatFs(
  result: StatFsOpResult,
  bigint: false,
): StatFs<number>;
function opResultToStatFs(
  result: StatFsOpResult,
  bigint: boolean,
): StatFs<bigint> | StatFs<number> {
  if (!bigint) {
    return new StatFs(
      result.type,
      result.bsize,
      // Deno's statfs op does not expose a separate fragment size; it equals
      // the block size on the platforms we support (matches Node in practice).
      result.bsize,
      result.blocks,
      result.bfree,
      result.bavail,
      result.files,
      result.ffree,
    );
  }
  return new StatFs(
    BigInt(result.type),
    BigInt(result.bsize),
    BigInt(result.bsize),
    BigInt(result.blocks),
    BigInt(result.bfree),
    BigInt(result.bavail),
    BigInt(result.files),
    BigInt(result.ffree),
  );
}

function statfs(
  path: string | Buffer | URL,
  callback: StatFsCallback<number>,
): void;
function statfs(
  path: string | Buffer | URL,
  options: { bigint?: false },
  callback: StatFsCallback<number>,
): void;
function statfs(
  path: string | Buffer | URL,
  options: { bigint: true },
  callback: StatFsCallback<bigint>,
): void;
function statfs(
  path: string | Buffer | URL,
  options: StatFsOptions | StatFsCallback<number> | undefined,
  callback?: StatFsCallback<number> | StatFsCallback<bigint>,
): void {
  if (typeof options === "function") {
    callback = options;
    options = undefined;
  }
  // @ts-expect-error callback type is known to be valid
  callback = makeCallback(callback);
  path = getValidatedPathToString(path);
  const bigint = typeof options?.bigint === "boolean" ? options.bigint : false;
  const h = vfsState.handlers;
  if (h !== null) {
    try {
      const result = h.statfsSync(path, options);
      if (result !== undefined) {
        lazyProcess().default.nextTick(callback, null, result);
        return;
      }
    } catch (err) {
      lazyProcess().default.nextTick(callback, err);
      return;
    }
  }

  PromisePrototypeThen(
    op_node_statfs(path, bigint),
    (statFs) => {
      callback(
        null,
        opResultToStatFs(statFs, bigint),
      );
    },
    (err: Error) =>
      callback(denoErrorToNodeError(err, {
        syscall: "statfs",
        path,
      })),
  );
}

function statfsSync(
  path: string | Buffer | URL,
  options?: { bigint?: false },
): StatFs<number>;
function statfsSync(
  path: string | Buffer | URL,
  options: { bigint: true },
): StatFs<bigint>;
function statfsSync(
  path: string | Buffer | URL,
  options?: StatFsOptions,
): StatFs<number> | StatFs<bigint> {
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.statfsSync(path, options);
    if (result !== undefined) return result;
  }
  const bigint = typeof options?.bigint === "boolean" ? options.bigint : false;

  try {
    const result = op_node_statfs_sync(
      path,
      bigint,
    );
    return opResultToStatFs(result, bigint);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, {
      syscall: "statfs",
      path,
    });
  }
}

// Approximates POSIX access(2) for an already-stat'd file: returns whether
// `mode` (an R_OK/W_OK/X_OK mask) is permitted given `info`.
//
// This consults the process's effective uid/gid (via `Deno.uid()`/`Deno.gid()`)
// and only the file's owner, primary-group and other bits. Real access(2) uses
// the real ids and every supplementary group, so a file reachable only through
// a supplementary group is reported here as inaccessible; the common
// owner/group/other cases are covered.
function fileModeAllowsAccess(info: Deno.FileInfo, mode: number): boolean {
  let m = +mode || 0;
  let fileMode = +(info.mode ?? 0);
  if (Deno.build.os === "windows") {
    m &= ~fsConstants.X_OK;
  } else if (info.uid === Deno.uid()) {
    fileMode >>= 6;
  } else if (info.gid === Deno.gid()) {
    fileMode >>= 3;
  }
  return (m & fileMode) === m;
}

function access(
  path: string | Buffer | URL,
  mode: number | CallbackWithError,
  callback?: CallbackWithError,
) {
  if (typeof mode === "function") {
    callback = mode;
    mode = fsConstants.F_OK;
  }

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.access(path, mode), callback)) return;

  // deno-lint-ignore deno-internal/prefer-primordials
  path = getValidatedPath(path).toString();
  mode = getValidMode(mode, "access");
  const accessMode = mode as number;
  const cb = makeCallback(callback);

  // deno-lint-ignore deno-internal/prefer-primordials
  Deno.stat(path).then(
    (info) => {
      if (info.mode === null) {
        cb(null);
        return;
      }

      if (fileModeAllowsAccess(info, accessMode)) {
        cb(null);
      } else {
        const e: any = new Error(
          `EACCES: permission denied, access '${path}'`,
        );
        e.path = path;
        e.syscall = "access";
        e.errno = codeMap.get("EACCES");
        e.code = "EACCES";
        cb(e);
      }
    },
    (err) => {
      // deno-lint-ignore deno-internal/prefer-primordials
      if (err instanceof Deno.errors.NotFound) {
        const e: any = new Error(
          `ENOENT: no such file or directory, access '${path}'`,
        );
        e.path = path;
        e.syscall = "access";
        e.errno = codeMap.get("ENOENT");
        e.code = "ENOENT";
        cb(e);
      } else {
        cb(err);
      }
    },
  );
}

function accessSync(path: string | Buffer | URL, mode?: number) {
  const h = vfsState.handlers;
  if (h !== null && h.accessSync(path, mode) !== undefined) return;
  // deno-lint-ignore deno-internal/prefer-primordials
  path = getValidatedPath(path).toString();
  mode = getValidMode(mode, "access");
  try {
    // deno-lint-ignore deno-internal/prefer-primordials
    const info = Deno.statSync(path.toString());
    if (info.mode === null) {
      return;
    }
    if (fileModeAllowsAccess(info, mode as number)) {
      // all required flags exist
    } else {
      const e: any = new Error(`EACCES: permission denied, access '${path}'`);
      e.path = path;
      e.syscall = "access";
      e.errno = codeMap.get("EACCES");
      e.code = "EACCES";
      throw e;
    }
  } catch (err) {
    // deno-lint-ignore deno-internal/prefer-primordials
    if (err instanceof Deno.errors.NotFound) {
      const e: any = new Error(
        `ENOENT: no such file or directory, access '${path}'`,
      );
      e.path = path;
      e.syscall = "access";
      e.errno = codeMap.get("ENOENT");
      e.code = "ENOENT";
      throw e;
    } else {
      throw err;
    }
  }
}

/**
 * TODO: Also accept 'data' parameter as a Node polyfill Buffer type once these
 * are implemented. See https://github.com/denoland/deno/issues/3403
 */
function appendFile(
  path: string | number | URL,
  data: string | Uint8Array,
  options: Encodings | WriteFileOptions | CallbackWithError,
  callback?: CallbackWithError,
) {
  callback = maybeCallback(callback || options);
  options = getOptions(options, { encoding: "utf8", mode: 0o666, flag: "a" });

  // Don't make changes directly on options object
  options = copyObject(options);

  // Force append behavior when using a supplied file descriptor
  if (!options.flag || isFd(path)) {
    options.flag = "a";
  }

  const h = vfsState.handlers;
  if (h !== null) {
    if (vfsCheckAborted(options.signal, callback)) return;
    if (vfsVoid(h.appendFile(path, data, options), callback)) return;
  }

  writeFile(path, data, options, callback);
}

/**
 * TODO: Also accept 'data' parameter as a Node polyfill Buffer type once these
 * are implemented. See https://github.com/denoland/deno/issues/3403
 */
function appendFileSync(
  path: string | number | URL,
  data: string | Uint8Array,
  options?: Encodings | WriteFileOptions,
) {
  options = getOptions(options, { encoding: "utf8", mode: 0o666, flag: "a" });

  // Don't make changes directly on options object
  options = copyObject(options);

  // Force append behavior when using a supplied file descriptor
  if (!options.flag || isFd(path)) {
    options.flag = "a";
  }

  const h = vfsState.handlers;
  if (h !== null && h.appendFileSync(path, data, options) !== undefined) {
    return;
  }

  writeFileSync(path, data, options);
}

function chmod(
  path: string | Buffer | URL,
  mode: string | number,
  callback: CallbackWithError,
) {
  path = getValidatedPathToString(path);
  mode = parseFileMode(mode, "mode");

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.chmod(path, mode), callback)) return;

  PromisePrototypeThen(
    Deno.chmod(path, mode),
    () => callback(null),
    (err: Error) =>
      callback(denoErrorToNodeError(err, { syscall: "chmod", path })),
  );
}

function chmodSync(path: string | Buffer | URL, mode: string | number) {
  path = getValidatedPathToString(path);
  mode = parseFileMode(mode, "mode");

  const h = vfsState.handlers;
  if (h !== null && h.chmodSync(path, mode) !== undefined) return;

  try {
    Deno.chmodSync(path, mode);
  } catch (error) {
    throw denoErrorToNodeError(error as Error, { syscall: "chmod", path });
  }
}

// A failed fs call's error as Node reports it: `CODE: description, syscall
// 'path' -> 'dest'` with `errno`, `code`, `syscall`, `path` and `dest`
// (`uvException`). An error that isn't an OS error is left as it is.
function fsCallError(
  err: unknown,
  syscall: string,
  path?: string,
  dest?: string,
): Error {
  if (!ObjectPrototypeIsPrototypeOf(ErrorPrototype, err)) return err as Error;
  return denoErrorToNodeError(err as Error, { syscall, path, dest });
}

function fsCallErrorCallback(
  callback: CallbackWithError,
  syscall: string,
  path?: string,
) {
  return (err: unknown) => callback(fsCallError(err, syscall, path));
}

function chown(
  path: string | Buffer | URL,
  uid: number,
  gid: number,
  callback: CallbackWithError,
) {
  callback = makeCallback(callback);
  // deno-lint-ignore deno-internal/prefer-primordials
  path = getValidatedPath(path).toString();
  validateInteger(uid, "uid", -1, kMaxUserId);
  validateInteger(gid, "gid", -1, kMaxUserId);
  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.chown(path, uid, gid), callback)) return;

  // deno-lint-ignore deno-internal/prefer-primordials
  Deno.chown(path, uid, gid).then(
    () => callback(null),
    fsCallErrorCallback(callback, "chown", path as string),
  );
}

function chownSync(
  path: string | Buffer | URL,
  uid: number,
  gid: number,
) {
  // deno-lint-ignore deno-internal/prefer-primordials
  path = getValidatedPath(path).toString();
  validateInteger(uid, "uid", -1, kMaxUserId);
  validateInteger(gid, "gid", -1, kMaxUserId);
  const h = vfsState.handlers;
  if (h !== null && h.chownSync(path, uid, gid) !== undefined) return;

  try {
    Deno.chownSync(path, uid, gid);
  } catch (err) {
    throw fsCallError(err, "chown", path as string);
  }
}

function defaultCloseCallback(err: Error | null) {
  if (err !== null) throw err;
}

function close(
  fd: number,
  callback: CallbackWithError = defaultCloseCallback,
) {
  fd = getValidatedFd(fd);
  if (callback !== defaultCloseCallback) {
    callback = makeCallback(callback);
  }

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.close(fd), callback)) return;

  // Defer to a microtask rather than a JS `setTimeout(0)`. Both make the
  // callback asynchronous, but a real timer trips Deno's test sanitizer as a
  // leaked timeout when a test ends before the timer fires. Node.js' libuv
  // libc-backed `close` is invisible to userland timer queues; a microtask
  // matches that more closely.
  queueMicrotask(() => {
    let error = null;
    try {
      op_node_fs_close(fd);
    } catch (err) {
      error = ObjectPrototypeIsPrototypeOf(ErrorPrototype, err)
        ? denoErrorToNodeError(err as Error, { syscall: "close" })
        : new Error("[non-error thrown]");
    }
    callback(error);
  });
}

function closeSync(fd: number) {
  fd = getValidatedFd(fd);

  const h = vfsState.handlers;
  if (h !== null && h.closeSync(fd) !== undefined) return;
  try {
    op_node_fs_close(fd);
  } catch (err) {
    // Node's `EBADF: bad file descriptor, close` with `errno`, `code` and
    // `syscall`.
    if (ObjectPrototypeIsPrototypeOf(ErrorPrototype, err)) {
      throw denoErrorToNodeError(err as Error, { syscall: "close" });
    }
    throw err;
  }
}

function fchown(
  fd: number,
  uid: number,
  gid: number,
  callback: CallbackWithError,
) {
  validateInteger(fd, "fd", 0, 2147483647);
  validateInteger(uid, "uid", -1, kMaxUserId);
  validateInteger(gid, "gid", -1, kMaxUserId);
  callback = makeCallback(callback);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.fchown(fd), callback)) return;

  PromisePrototypeThen(
    op_node_fs_fchown(fd, uid, gid),
    () => callback(null),
    fsCallErrorCallback(callback, "fchown"),
  );
}

function fchmod(
  fd: number,
  mode: string | number,
  callback: CallbackWithError,
) {
  validateInteger(fd, "fd", 0, 2147483647);
  mode = parseFileMode(mode, "mode");
  callback = makeCallback(callback);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.fchmod(fd, mode), callback)) return;

  PromisePrototypeThen(
    op_node_fs_fchmod(fd, mode),
    () => callback(null),
    fsCallErrorCallback(callback, "fchmod"),
  );
}

function fchownSync(
  fd: number,
  uid: number,
  gid: number,
) {
  validateInteger(fd, "fd", 0, 2147483647);
  validateInteger(uid, "uid", -1, kMaxUserId);
  validateInteger(gid, "gid", -1, kMaxUserId);
  const h = vfsState.handlers;
  if (h !== null && h.fchownSync(fd) !== undefined) return;

  try {
    op_node_fs_fchown_sync(fd, uid, gid);
  } catch (err) {
    throw fsCallError(err, "fchown");
  }
}

function ftruncate(
  fd: number,
  lenOrCallback: number | CallbackWithError = 0,
  maybeCallback?: CallbackWithError,
) {
  let len: number = 0;
  let callback: CallbackWithError | undefined;
  if (typeof lenOrCallback === "function") {
    callback = lenOrCallback;
  } else {
    len = lenOrCallback;
    callback = maybeCallback;
  }

  // Match Node: validate fd and len before any async work (lib/fs.js).
  if (typeof fd !== "number") {
    throw new ERR_INVALID_ARG_TYPE("fd", "number", fd);
  }
  validateInteger(len, "len");
  len = MathMax(0, len);

  if (!callback) throw new Error("No callback function supplied");

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.ftruncate(fd, len), callback)) return;

  PromisePrototypeThen(
    op_node_fs_ftruncate(fd, len),
    () => callback(null),
    fsCallErrorCallback(callback, "ftruncate"),
  );
}

function ftruncateSync(fd: number, len: number = 0) {
  if (typeof fd !== "number") {
    throw new ERR_INVALID_ARG_TYPE("fd", "number", fd);
  }
  validateInteger(len, "len");

  const h = vfsState.handlers;
  if (h !== null && h.ftruncateSync(fd, len < 0 ? 0 : len) !== undefined) {
    return;
  }
  try {
    op_node_fs_ftruncate_sync(fd, MathMax(0, len));
  } catch (err) {
    throw fsCallError(err, "ftruncate");
  }
}

function _getValidTime(
  time: number | string | Date,
  name: string,
): number | Date {
  if (typeof time === "string") {
    time = Number(time);
  }

  if (
    typeof time === "number" &&
    (NumberIsNaN(time) || !NumberIsFinite(time))
  ) {
    throw new Deno.errors.InvalidData(
      `invalid ${name}, must not be infinity or NaN`,
    );
  }

  return toUnixTimestamp(time);
}

function futimes(
  fd: number,
  atime: number | string | Date,
  mtime: number | string | Date,
  callback: CallbackWithError,
) {
  if (!callback) {
    throw new Deno.errors.InvalidData("No callback function supplied");
  }
  if (typeof fd !== "number") {
    throw new ERR_INVALID_ARG_TYPE("fd", "number", fd);
  }

  validateInteger(fd, "fd", 0, 2147483647);

  atime = _getValidTime(atime, "atime");
  mtime = _getValidTime(mtime, "mtime");

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.futimes(fd, atime, mtime), callback)) return;

  const atimeSecs = MathTrunc(atime as number);
  const atimeNanos = MathTrunc(
    ((atime as number) - atimeSecs) * 1e9,
  );
  const mtimeSecs = MathTrunc(mtime as number);
  const mtimeNanos = MathTrunc(
    ((mtime as number) - mtimeSecs) * 1e9,
  );
  PromisePrototypeThen(
    op_node_fs_futimes(fd, atimeSecs, atimeNanos, mtimeSecs, mtimeNanos),
    () => callback(null),
    fsCallErrorCallback(callback, "futime"),
  );
}

function fchmodSync(fd: number, mode: string | number) {
  validateInteger(fd, "fd", 0, 2147483647);

  const h = vfsState.handlers;
  if (
    h !== null && h.fchmodSync(fd, parseFileMode(mode, "mode")) !== undefined
  ) {
    return;
  }

  try {
    op_node_fs_fchmod_sync(fd, parseFileMode(mode, "mode"));
  } catch (err) {
    throw fsCallError(err, "fchmod");
  }
}

function fdatasync(
  fd: number,
  callback: CallbackWithError,
) {
  validateInt32(fd, "fd", 0);
  {
    const h = vfsState.handlers;
    if (h !== null && vfsVoid(h.fdatasync(fd), callback)) return;
  }
  PromisePrototypeThen(
    op_node_fs_fdatasync(fd),
    () => callback(null),
    fsCallErrorCallback(callback, "fdatasync"),
  );
}

function futimesSync(
  fd: number,
  atime: number | string | Date,
  mtime: number | string | Date,
) {
  if (typeof fd !== "number") {
    throw new ERR_INVALID_ARG_TYPE("fd", "number", fd);
  }

  validateInteger(fd, "fd", 0, 2147483647);

  atime = _getValidTime(atime, "atime");
  mtime = _getValidTime(mtime, "mtime");

  const h = vfsState.handlers;
  if (h !== null && h.futimesSync(fd, atime, mtime) !== undefined) return;

  const atimeSecs = MathTrunc(atime as number);
  const atimeNanos = MathTrunc(
    ((atime as number) - atimeSecs) * 1e9,
  );
  const mtimeSecs = MathTrunc(mtime as number);
  const mtimeNanos = MathTrunc(
    ((mtime as number) - mtimeSecs) * 1e9,
  );
  try {
    op_node_fs_futimes_sync(fd, atimeSecs, atimeNanos, mtimeSecs, mtimeNanos);
  } catch (err) {
    throw fsCallError(err, "futime");
  }
}

const lchmod:
  | ((
    path: string | Buffer | URL,
    mode: number,
    callback: CallbackWithError,
  ) => void)
  | undefined = !isMacOS ? undefined : (
    path: string | Buffer | URL,
    mode: number,
    callback: CallbackWithError,
  ) => {
    path = getValidatedPathToString(path);
    mode = parseFileMode(mode, "mode");
    callback = makeCallback(callback);

    const h = vfsState.handlers;
    if (h !== null && vfsVoid(h.lchmod(path, mode), callback)) return;

    PromisePrototypeThen(
      op_node_lchmod(path, mode),
      () => callback(null),
      (err: Error) => callback(err),
    );
  };

const lchmodSync:
  | ((
    path: string | Buffer | URL,
    mode: number,
  ) => void)
  | undefined = !isMacOS
    ? undefined
    : (path: string | Buffer | URL, mode: number) => {
      path = getValidatedPathToString(path);
      mode = parseFileMode(mode, "mode");
      return op_node_lchmod_sync(path, mode);
    };

function lchown(
  path: string | Buffer | URL,
  uid: number,
  gid: number,
  callback: CallbackWithError,
) {
  callback = makeCallback(callback);
  path = getValidatedPathToString(path);
  validateInteger(uid, "uid", -1, kMaxUserId);
  validateInteger(gid, "gid", -1, kMaxUserId);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.lchown(path, uid, gid), callback)) return;

  PromisePrototypeThen(
    op_node_lchown(path, uid, gid),
    () => callback(null),
    callback,
  );
}

function fdatasyncSync(fd: number) {
  validateInt32(fd, "fd", 0);

  const h = vfsState.handlers;
  if (h !== null && h.fdatasyncSync(fd) !== undefined) return;
  try {
    op_node_fs_fdatasync_sync(fd);
  } catch (err) {
    throw fsCallError(err, "fdatasync");
  }
}

function fsync(
  fd: number,
  callback: CallbackWithError,
) {
  validateInt32(fd, "fd", 0);
  {
    const h = vfsState.handlers;
    if (h !== null && vfsVoid(h.fsync(fd), callback)) return;
  }
  PromisePrototypeThen(
    op_node_fs_fsync(fd),
    () => callback(null),
    fsCallErrorCallback(callback, "fsync"),
  );
}

function lchownSync(
  path: string | Buffer | URL,
  uid: number,
  gid: number,
) {
  path = getValidatedPathToString(path);
  validateInteger(uid, "uid", -1, kMaxUserId);
  validateInteger(gid, "gid", -1, kMaxUserId);
  const h = vfsState.handlers;
  if (h !== null && h.lchownSync(path, uid, gid) !== undefined) return;

  op_node_lchown_sync(path, uid, gid);
}

function fsyncSync(fd: number) {
  validateInt32(fd, "fd", 0);

  const h = vfsState.handlers;
  if (h !== null && h.fsyncSync(fd) !== undefined) return;
  try {
    op_node_fs_fsync_sync(fd);
  } catch (err) {
    throw fsCallError(err, "fsync");
  }
}

function link(
  existingPath: string | Buffer | URL,
  newPath: string | Buffer | URL,
  callback: CallbackWithError,
) {
  existingPath = getValidatedPathToString(existingPath);
  newPath = getValidatedPathToString(newPath);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.link(existingPath, newPath), callback)) return;

  // Match Node: errors carry both `path` and `dest` (see lib/fs.js link).
  PromisePrototypeThen(
    Deno.link(existingPath, newPath),
    () => callback(null),
    (err) =>
      callback(
        denoErrorToNodeError(err as Error, {
          syscall: "link",
          path: existingPath as string,
          dest: newPath as string,
        }),
      ),
  );
}

function linkSync(
  existingPath: string | Buffer | URL,
  newPath: string | Buffer | URL,
) {
  existingPath = getValidatedPathToString(existingPath);
  newPath = getValidatedPathToString(newPath);

  const h = vfsState.handlers;
  if (h !== null && h.linkSync(existingPath, newPath) !== undefined) return;

  try {
    Deno.linkSync(existingPath, newPath);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, {
      syscall: "link",
      path: existingPath as string,
      dest: newPath as string,
    });
  }
}

function unlink(
  path: string | Buffer | URL,
  callback: (err?: Error) => void,
): void {
  path = getValidatedPathToString(path);
  validateFunction(callback, "callback");
  callback = fsReqCallback(callback);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.unlink(path), callback)) return;

  PromisePrototypeThen(
    Deno.remove(path),
    () => callback(),
    (err: Error) =>
      callback(denoErrorToNodeError(err, { syscall: "unlink", path })),
  );
}

function unlinkSync(path: string | Buffer | URL): void {
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null && h.unlinkSync(path) !== undefined) return;
  try {
    Deno.removeSync(path);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, { syscall: "unlink", path });
  }
}

function rename(
  oldPath: string | Buffer | URL,
  newPath: string | Buffer | URL,
  callback: (err?: Error) => void,
) {
  oldPath = getValidatedPathToString(oldPath, "oldPath");
  newPath = getValidatedPathToString(newPath, "newPath");
  validateFunction(callback, "callback");
  callback = fsReqCallback(callback);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.rename(oldPath, newPath), callback)) return;

  PromisePrototypeThen(
    Deno.rename(oldPath, newPath),
    () => callback(),
    (err: Error) =>
      callback(denoErrorToNodeError(err, {
        syscall: "rename",
        path: oldPath,
        dest: newPath,
      })),
  );
}

function renameSync(
  oldPath: string | Buffer | URL,
  newPath: string | Buffer | URL,
) {
  oldPath = getValidatedPathToString(oldPath, "oldPath");
  newPath = getValidatedPathToString(newPath, "newPath");

  const h = vfsState.handlers;
  if (h !== null && h.renameSync(oldPath, newPath) !== undefined) return;

  try {
    Deno.renameSync(oldPath, newPath);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, {
      syscall: "rename",
      path: oldPath,
      dest: newPath,
    });
  }
}

type rmOptions = {
  force?: boolean;
  maxRetries?: number;
  recursive?: boolean;
  retryDelay?: number;
};

type rmCallback = (err: Error | null) => void;

// The errors Node's rm / rmSync retry, `maxRetries` times with a linear
// backoff of `retryDelay` ms: on Windows a file that is still open or being
// scanned can't go yet (EBUSY, ENOTEMPTY, EPERM).
function isRmRetryable(code: string | undefined): boolean {
  return code === "EBUSY" || code === "EMFILE" || code === "ENFILE" ||
    code === "ENOTEMPTY" || code === "EPERM";
}

// Windows refuses to delete a read-only file, which Node's rm deletes anyway.
// Clear the attribute on everything under `path` before the next try; symlinks
// are left alone, so nothing outside the tree changes.
function makeTreeWritableSync(path: string) {
  try {
    const info = lstatSync(path);
    if (info.isSymbolicLink()) return;
    if (info.isDirectory()) {
      const entries = readdirSync(path) as string[];
      for (let i = 0; i < entries.length; i++) {
        makeTreeWritableSync(resolve(path, entries[i]));
      }
    } else {
      chmodSync(path, 0o666);
    }
  } catch {
    // Best effort: the retry reports whatever still blocks the removal.
  }
}

function rm(path: string | URL, callback: rmCallback): void;
function rm(
  path: string | URL,
  options: rmOptions,
  callback: rmCallback,
): void;
function rm(
  path: string | URL,
  optionsOrCallback: rmOptions | rmCallback,
  maybeCallback?: rmCallback,
) {
  const callback = typeof optionsOrCallback === "function"
    ? optionsOrCallback
    : maybeCallback;
  const options = typeof optionsOrCallback === "object"
    ? optionsOrCallback
    : undefined;

  if (!callback) throw new Error("No callback function supplied");

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.rm(path, options), callback)) return;

  validateRmOptions(
    path,
    options,
    false,
    (err: Error | null, options: rmOptions) => {
      if (err) {
        return callback(err);
      }

      let tries = 0;
      let madeWritable = false;
      const attempt = () =>
        PromisePrototypeThen(
          Deno.remove(path, { recursive: options?.recursive }),
          () => callback(null),
          (err) => {
            if (
              options?.force &&
              ObjectPrototypeIsPrototypeOf(Deno.errors.NotFound.prototype, err)
            ) {
              return callback(null);
            }
            const nodeErr = denoErrorToNodeError(err, { syscall: "rm" });
            const code = (nodeErr as NodeJS.ErrnoException).code;
            if (isWindows && code === "EPERM" && !madeWritable) {
              madeWritable = true;
              makeTreeWritableSync(getValidatedPathToString(path));
              return attempt();
            }
            if (!isRmRetryable(code) || tries >= (options?.maxRetries ?? 0)) {
              return callback(nodeErr);
            }
            tries++;
            setTimeout(attempt, tries * (options?.retryDelay ?? 100));
          },
        );
      attempt();
    },
  );
}

function rmSync(path: string | URL, options?: rmOptions) {
  const h = vfsState.handlers;
  if (h !== null && h.rmSync(path, options) !== undefined) return;
  options = validateRmOptionsSync(path, options, false);
  const pathStr = getValidatedPathToString(path);
  let madeWritable = false;
  for (let tries = 0;;) {
    try {
      Deno.removeSync(path, { recursive: options?.recursive });
      return;
    } catch (err: unknown) {
      if (
        options?.force &&
        ObjectPrototypeIsPrototypeOf(Deno.errors.NotFound.prototype, err)
      ) {
        return;
      }
      let nodeErr = denoErrorToNodeError(err, { syscall: "rm", path: pathStr });
      let code = (nodeErr as NodeJS.ErrnoException).code;
      if (isWindows && code === "EPERM" && !madeWritable) {
        madeWritable = true;
        makeTreeWritableSync(pathStr);
        continue;
      }
      if (isMacOS && options?.recursive && code === "EACCES") {
        // Match Node on macOS: when unlinking inside a non-writable directory
        // fails with EACCES, attempting to remove the non-empty directory
        // reports ENOTEMPTY.
        try {
          op_node_rmdir_sync(pathStr);
          return;
        } catch (rmdirErr: unknown) {
          const rmdirNodeErr = denoErrorToNodeError(rmdirErr as Error, {
            syscall: "rm",
            path: pathStr,
          });
          if ((rmdirNodeErr as NodeJS.ErrnoException).code === "ENOTEMPTY") {
            nodeErr = rmdirNodeErr;
            code = "ENOTEMPTY";
          }
        }
      }
      if (!isRmRetryable(code) || tries >= (options?.maxRetries ?? 0)) {
        throw nodeErr;
      }
      tries++;
      sleep(tries * (options?.retryDelay ?? 100));
    }
  }
}

type rmdirOptions = {
  maxRetries?: number;
  recursive?: boolean;
  retryDelay?: number;
};

type rmdirCallback = (err?: Error) => void;

function rmdir(
  path: string | Buffer | URL,
  callback: rmdirCallback,
): void;
function rmdir(
  path: string | Buffer | URL,
  options: rmdirOptions,
  callback: rmdirCallback,
): void;
function rmdir(
  path: string | Buffer | URL,
  options: rmdirOptions | rmdirCallback | undefined,
  callback?: rmdirCallback,
) {
  if (typeof options === "function") {
    callback = options;
    options = undefined;
  }

  if (options?.recursive !== undefined) {
    // The `recursive` option was deprecated and removed in Node. Throw with a
    // clear message rather than silently doing the wrong thing.
    throw new ERR_INVALID_ARG_VALUE(
      "options.recursive",
      options.recursive,
      "is no longer supported",
    );
  }

  validateFunction(callback, "cb");
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.rmdir(path), callback)) return;

  validateRmdirOptions(options);
  PromisePrototypeThen(
    op_node_rmdir(path),
    (_) => callback(),
    (err: Error) =>
      callback(
        denoErrorToNodeError(err, { syscall: "rmdir", path }),
      ),
  );
}

function rmdirSync(path: string | Buffer | URL, options?: rmdirOptions) {
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null && h.rmdirSync(path) !== undefined) return;

  if (options?.recursive !== undefined) {
    throw new ERR_INVALID_ARG_VALUE(
      "options.recursive",
      options.recursive,
      "is no longer supported",
    );
  }

  validateRmdirOptions(options);
  try {
    op_node_rmdir_sync(path);
  } catch (err) {
    throw (denoErrorToNodeError(err as Error, { syscall: "rmdir", path }));
  }
}

// -- mkdir --

type MkdirCallback =
  | ((err: Error | null, path?: string) => void)
  | CallbackWithError;

/**
 * On Windows, recursive mkdir through a file returns EEXIST instead of
 * ENOTDIR. Check if any component of the path is a file and fix the error.
 */
function fixMkdirError(
  err: Error,
  path: string,
): Error {
  const nodeErr = denoErrorToNodeError(err, { syscall: "mkdir", path });
  if (!isWindows) return nodeErr;
  if ((nodeErr as NodeJS.ErrnoException).code !== "EEXIST") return nodeErr;
  let cursor = resolve(path, "..");
  while (true) {
    try {
      const stat = Deno.statSync(cursor);
      if (!stat.isDirectory) {
        return uvException({
          errno: codeMap.get("ENOTDIR")!,
          syscall: "mkdir",
          path,
        });
      }
      break;
    } catch {
      const parent = resolve(cursor, "..");
      if (parent === cursor) break;
      cursor = parent;
    }
  }
  return nodeErr;
}

/** Find the first component of `path` that does not exist. */
function findFirstNonExistent(path: string): string | undefined {
  let cursor = resolve(path);
  while (true) {
    try {
      Deno.statSync(cursor);
      return undefined;
    } catch {
      const parent = resolve(cursor, "..");
      if (parent === cursor) {
        return toNamespacedPath(cursor);
      }
      try {
        Deno.statSync(parent);
        return toNamespacedPath(cursor);
      } catch {
        cursor = parent;
      }
    }
  }
}

type MkdirOptions =
  | { recursive?: boolean; mode?: number | undefined }
  | number
  | boolean;

function mkdir(
  path: string | URL,
  options?: MkdirOptions | MkdirCallback,
  callback?: MkdirCallback,
) {
  path = getValidatedPath(path) as string;

  let mode = 0o777;
  let recursive = false;

  if (typeof options == "function") {
    callback = options;
  } else if (typeof options === "number" || typeof options === "string") {
    // Match Node: a number or string second arg is a file mode
    // (see lib/fs.js mkdir).
    mode = parseFileMode(options, "mode");
  } else if (typeof options === "boolean") {
    recursive = options;
  } else if (options) {
    if (options.recursive !== undefined) recursive = options.recursive;
    if (options.mode !== undefined) {
      mode = parseFileMode(options.mode, "options.mode");
    }
  }
  validateBoolean(recursive, "options.recursive");

  const h = vfsState.handlers;
  if (h !== null) {
    const promise = h.mkdir(
      path,
      typeof options === "function" ? undefined : options,
    );
    if (promise !== undefined) {
      const cb = makeCallback(callback);
      PromisePrototypeThen(promise, (r) => cb(null, r.result), cb);
      return;
    }
  }

  let firstNonExistent: string | undefined;
  try {
    firstNonExistent = recursive ? findFirstNonExistent(path) : undefined;
  } catch (err) {
    if (typeof callback === "function") {
      callback(
        denoErrorToNodeError(err as Error, { syscall: "mkdir", path }),
      );
    }
    return;
  }

  PromisePrototypeThen(
    Deno.mkdir(path, { recursive, mode }),
    () => {
      if (typeof callback === "function") {
        callback(null, firstNonExistent);
      }
    },
    (err: Error) => {
      if (typeof callback === "function") {
        callback(
          recursive
            ? fixMkdirError(err as Error, path as string)
            : denoErrorToNodeError(err as Error, { syscall: "mkdir", path }),
        );
      }
    },
  );
}

function mkdirSync(
  path: string | URL,
  options?: MkdirOptions,
): string | undefined {
  path = getValidatedPath(path) as string;

  let mode = 0o777;
  let recursive = false;

  if (typeof options === "number" || typeof options === "string") {
    // Match Node: a number or string second arg is a file mode
    // (see lib/fs.js mkdirSync).
    mode = parseFileMode(options, "mode");
  } else if (typeof options === "boolean") {
    recursive = options;
  } else if (options) {
    if (options.recursive !== undefined) recursive = options.recursive;
    if (options.mode !== undefined) {
      mode = parseFileMode(options.mode, "options.mode");
    }
  }
  validateBoolean(recursive, "options.recursive");

  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.mkdirSync(path, options);
    if (result !== undefined) return result.result;
  }

  let firstNonExistent: string | undefined;
  try {
    firstNonExistent = recursive ? findFirstNonExistent(path) : undefined;
    Deno.mkdirSync(path, { recursive, mode });
  } catch (err) {
    throw recursive
      ? fixMkdirError(err as Error, path)
      : denoErrorToNodeError(err as Error, { syscall: "mkdir", path });
  }

  return firstNonExistent;
}

// -- mkdtemp --

type MkdtempCallback = (
  err: Error | null,
  directory?: string,
) => void;
type MkdtempBufferCallback = (
  err: Error | null,
  directory?: Buffer<ArrayBufferLike>,
) => void;

function mkdtemp(
  prefix: string | Buffer | Uint8Array | URL,
  callback: MkdtempCallback,
): void;
function mkdtemp(
  prefix: string | Buffer | Uint8Array | URL,
  options: { encoding: "buffer" } | "buffer",
  callback: MkdtempBufferCallback,
): void;
function mkdtemp(
  prefix: string | Buffer | Uint8Array | URL,
  options: { encoding: string } | string,
  callback: MkdtempCallback,
): void;
function mkdtemp(
  prefix: string | Buffer | Uint8Array | URL,
  options: { encoding: string } | string | MkdtempCallback | undefined,
  callback?: MkdtempCallback | MkdtempBufferCallback,
) {
  if (typeof options === "function") {
    callback = options;
    options = undefined;
  }
  callback = makeCallback(callback);
  const encoding = parseMkdtempEncoding(options);
  const rawPrefix = prefix;
  prefix = getValidatedPathToString(prefix, "prefix");

  const h = vfsState.handlers;
  if (h !== null && vfsResult(h.mkdtemp(rawPrefix, options), callback)) return;

  warnOnNonPortableTemplate(prefix);

  PromisePrototypeThen(
    op_node_mkdtemp(prefix),
    (path: string) => callback(null, decodeMkdtemp(path, encoding)),
    (err: Error) =>
      callback(denoErrorToNodeError(err, {
        syscall: "mkdtemp",
        path: `${prefix}XXXXXX`,
      })),
  );
}

function mkdtempSync(
  prefix: string | Buffer | Uint8Array | URL,
  options?: { encoding: "buffer" } | "buffer",
): Buffer<ArrayBufferLike>;
function mkdtempSync(
  prefix: string | Buffer | Uint8Array | URL,
  options?: { encoding: string } | string,
): string;
function mkdtempSync(
  prefix: string | Buffer | Uint8Array | URL,
  options?: { encoding: string } | string,
): string | Buffer<ArrayBufferLike> {
  const encoding = parseMkdtempEncoding(options);
  const rawPrefix = prefix;
  prefix = getValidatedPathToString(prefix, "prefix");

  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.mkdtempSync(rawPrefix, options);
    if (result !== undefined) return result;
  }

  warnOnNonPortableTemplate(prefix);

  try {
    const path = op_node_mkdtemp_sync(prefix) as string;
    return decodeMkdtemp(path, encoding);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, {
      syscall: "mkdtemp",
      path: `${prefix}XXXXXX`,
    });
  }
}

const kMkstempChars =
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

function randomMkstempSuffix(): string {
  const bytes = new Uint8Array(6);
  globalThis.crypto.getRandomValues(bytes);
  let out = "";
  for (let i = 0; i < 6; i++) {
    out += kMkstempChars[bytes[i] % kMkstempChars.length];
  }
  return out;
}

function mkstempSync(
  prefix: string | Buffer | Uint8Array | URL,
  options?: { encoding?: string } | string,
): { path: string | Buffer<ArrayBufferLike>; fd: number } {
  const isBufPrefix = Buffer.isBuffer(prefix);
  const encoding = parseMkdtempEncoding(
    isBufPrefix
      ? { ...(typeof options === "object" ? options : {}), encoding: "buffer" }
      : options,
  );
  const prefixStr = getValidatedPathToString(prefix, "prefix");

  const h = vfsState.handlers;
  if (h !== null && typeof h.mkstempSync === "function") {
    const result = h.mkstempSync(prefix, options);
    if (result !== undefined) return result;
  }

  warnOnNonPortableTemplate(prefixStr);

  const flags = constants.O_RDWR | constants.O_CREAT | constants.O_EXCL;
  for (let attempt = 0; attempt < 128; attempt++) {
    const candidate = `${prefixStr}${randomMkstempSuffix()}`;
    try {
      const fd = op_node_open_sync(candidate, flags, 0o600) as number;
      return {
        __proto__: null,
        path: decodeMkdtemp(candidate, encoding),
        fd,
      } as { path: string | Buffer<ArrayBufferLike>; fd: number };
    } catch (err) {
      const nodeErr = denoErrorToNodeError(err as Error, {
        syscall: "mkstemp",
        path: `${prefixStr}XXXXXX`,
      });
      if ((nodeErr as NodeJS.ErrnoException).code === "EEXIST") {
        continue;
      }
      throw nodeErr;
    }
  }
  throw uvException({
    errno: codeMap.get("EEXIST")!,
    syscall: "mkstemp",
    path: `${prefixStr}XXXXXX`,
  });
}

function mkstemp(
  prefix: string | Buffer | Uint8Array | URL,
  options:
    | { encoding?: string }
    | string
    | ((err: Error | null, res?: { path: string | Buffer; fd: number }) => void)
    | undefined,
  callback?: (
    err: Error | null,
    res?: { path: string | Buffer; fd: number },
  ) => void,
) {
  if (typeof options === "function") {
    callback = options;
    options = undefined;
  }
  callback = makeCallback(callback);
  const isBufPrefix = Buffer.isBuffer(prefix);
  const encoding = parseMkdtempEncoding(
    isBufPrefix
      ? { ...(typeof options === "object" ? options : {}), encoding: "buffer" }
      : options,
  );
  const prefixStr = getValidatedPathToString(prefix, "prefix");

  const h = vfsState.handlers;
  if (
    h !== null && typeof h.mkstemp === "function" &&
    vfsResult(h.mkstemp(prefix, options), callback)
  ) {
    return;
  }

  warnOnNonPortableTemplate(prefixStr);

  const flags = constants.O_RDWR | constants.O_CREAT | constants.O_EXCL;
  let attempt = 0;
  const tryOnce = () => {
    const candidate = `${prefixStr}${randomMkstempSuffix()}`;
    PromisePrototypeThen(
      op_node_open(candidate, flags, 0o600),
      (fd: number) =>
        callback!(null, {
          __proto__: null,
          path: decodeMkdtemp(candidate, encoding),
          fd,
        } as { path: string | Buffer; fd: number }),
      (err: Error) => {
        const nodeErr = denoErrorToNodeError(err, {
          syscall: "mkstemp",
          path: `${prefixStr}XXXXXX`,
        });
        if (
          (nodeErr as NodeJS.ErrnoException).code === "EEXIST" &&
          ++attempt < 128
        ) {
          tryOnce();
          return;
        }
        callback!(nodeErr);
      },
    );
  };
  tryOnce();
}

// Mirrors Node's lib/fs.js mkdtempDisposableSync(): create the temp dir and
// return an object with .path, .remove(), and Symbol.dispose. cwd is captured
// at creation time so a later lazyProcess().default.chdir() doesn't break removal.
function mkdtempDisposableSync(
  prefix: string | Buffer | Uint8Array | URL,
  options?: { encoding: string } | string,
) {
  const cwd = lazyProcess().default.cwd();
  const path = mkdtempSync(prefix, options as { encoding: string }) as string;
  const fullPath = resolve(cwd, path);
  const remove = () => {
    rmSync(fullPath, {
      force: true,
      maxRetries: 0,
      recursive: true,
      retryDelay: 0,
    });
  };
  return {
    path,
    remove,
    [SymbolDispose]() {
      remove();
    },
  };
}

function decodeMkdtemp(str: string, encoding: Encoding): string;
function decodeMkdtemp(
  str: string,
  encoding: "buffer",
): Buffer<ArrayBufferLike>;
function decodeMkdtemp(
  str: string,
  encoding: Encoding | "buffer",
): string | Buffer<ArrayBufferLike> {
  if (encoding === "utf8") return str;
  const buffer = Buffer.from(str);
  if (encoding === "buffer") return buffer;
  // deno-lint-ignore deno-internal/prefer-primordials
  return buffer.toString(encoding);
}

function parseMkdtempEncoding(
  options: string | { encoding?: string } | undefined,
): Encoding | "buffer" {
  let encoding: string | undefined;

  if (typeof options === "undefined" || options === null) {
    encoding = "utf8";
  } else if (typeof options === "string") {
    encoding = options;
  } else if (typeof options === "object") {
    encoding = options.encoding ?? "utf8";
  } else {
    throw new ERR_INVALID_ARG_TYPE("options", ["string", "Object"], options);
  }

  if (encoding === "buffer") {
    return encoding;
  }

  const parsedEncoding = normalizeEncoding(encoding);
  if (!parsedEncoding) {
    throw new ERR_INVALID_ARG_VALUE(
      "encoding",
      encoding,
      "is invalid encoding",
    );
  }

  return parsedEncoding;
}

// -- open --

type OpenFlags =
  | "a"
  | "ax"
  | "a+"
  | "ax+"
  | "as"
  | "as+"
  | "r"
  | "r+"
  | "rs"
  | "rs+"
  | "w"
  | "wx"
  | "w+"
  | "wx+"
  | number
  | string;

type OpenCallback = (err: Error | null, fd?: number) => void;

function open(path: string | Buffer | URL, callback: OpenCallback): void;
function open(
  path: string | Buffer | URL,
  flags: OpenFlags,
  callback: OpenCallback,
): void;
function open(
  path: string | Buffer | URL,
  flags: OpenFlags,
  mode: number,
  callback: OpenCallback,
): void;
function open(
  path: string | Buffer | URL,
  flags: OpenCallback | OpenFlags,
  mode?: OpenCallback | number,
  callback?: OpenCallback,
) {
  path = getValidatedPathToString(path);
  if (arguments.length < 3) {
    callback = flags as any;
    flags = "r";
    mode = 0o666;
  } else if (typeof mode === "function") {
    callback = mode;
    mode = 0o666;
  } else {
    mode = parseFileMode(mode, "mode", 0o666);
  }
  flags = stringToFlags(flags);
  callback = makeCallback(callback);

  const h = vfsState.handlers;
  if (h !== null && vfsResult(h.open(path, flags, mode), callback)) return;

  const request = createFSReqCallback();
  let openPromise: Promise<number>;
  try {
    openPromise = op_node_open(path, flags, mode);
  } catch (err) {
    unregisterActiveRequest(request);
    throw err;
  }
  PromisePrototypeThen(
    openPromise,
    (rid: number) => {
      unregisterActiveRequest(request);
      callback(null, rid);
    },
    (err: Error) => {
      unregisterActiveRequest(request);
      callback(denoErrorToNodeError(err, { syscall: "open", path }));
    },
  );
}

function openSync(path: string | Buffer | URL): number;
function openSync(
  path: string | Buffer | URL,
  flags?: OpenFlags,
): number;
function openSync(path: string | Buffer | URL, mode?: number): number;
function openSync(
  path: string | Buffer | URL,
  flags?: OpenFlags,
  mode?: number,
): number;
function openSync(
  path: string | Buffer | URL,
  flags: OpenFlags = "r",
  maybeMode?: number,
) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.openSync(path, flags, maybeMode);
    if (result !== undefined) return result;
  }
  path = getValidatedPathToString(path);
  flags = stringToFlags(flags);
  const mode = parseFileMode(maybeMode, "mode", 0o666);

  try {
    return op_node_open_sync(path, flags, mode);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, { syscall: "open", path });
  }
}

// -- opendir --

type OpendirOptions = {
  encoding?: string;
  bufferSize?: number;
  recursive?: boolean;
};
type OpendirCallback = (err?: Error | null, dir?: Dir) => void;

function _opendirGetPathString(
  path: string | Buffer | URL,
): string {
  if (Buffer.isBuffer(path)) {
    // deno-lint-ignore deno-internal/prefer-primordials
    return path.toString();
  }

  return StringPrototypeToString(path);
}

// Node's `lib/internal/fs/dir.js`: the directory is opened first (an
// `opendir` error), then `Dir` validates `options.bufferSize`.
function validateOpendirOptions(
  options: OpendirOptions | OpendirCallback | undefined,
) {
  if (
    options === null || options === undefined || typeof options === "function"
  ) {
    return { encoding: "utf8", bufferSize: 32 };
  }
  if (typeof options === "object") {
    const copied = { encoding: "utf8", bufferSize: 32, ...options };
    getOptions(copied, { encoding: "utf8" });
    validateUint32(copied.bufferSize, "options.bufferSize", true);
    return copied;
  }
  const normalized = getOptions(options, { encoding: "utf8" });
  return { bufferSize: 32, ...normalized };
}

function opendir(
  path: string | Buffer | URL,
  options: OpendirOptions | OpendirCallback,
  callback?: OpendirCallback,
) {
  callback = typeof options === "function" ? options : callback;
  validateFunction(callback, "callback");

  const h = vfsState.handlers;
  if (h !== null) {
    try {
      const result = h.opendirSync(path, options);
      if (result !== undefined) {
        lazyProcess().default.nextTick(callback, null, result);
        return;
      }
    } catch (err) {
      lazyProcess().default.nextTick(callback, err);
      return;
    }
  }

  path = _opendirGetPathString(getValidatedPath(path));
  const validatedOptions = validateOpendirOptions(options);

  PromisePrototypeThen(
    openDirHandle(path),
    (handle) => {
      let dir;
      try {
        dir = new Dir(path, validatedOptions, handle);
      } catch (err) {
        return callback(err as Error);
      }
      callback(null, dir);
    },
    (err) => callback(err),
  );
}

function opendirSync(
  path: string | Buffer | URL,
  options?: OpendirOptions,
): Dir {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.opendirSync(path, options);
    if (result !== undefined) return result;
  }
  path = _opendirGetPathString(getValidatedPath(path));
  const validatedOptions = validateOpendirOptions(options);
  const handle = openDirHandleSync(path);
  return new Dir(path, validatedOptions, handle);
}

function createFileBackedBlob(
  pathStr: string,
  expectedSize: number,
  expectedMtimeMs: number,
  type: string,
  sliceStart = 0,
  sliceEnd = expectedSize,
): Blob {
  const blobSize = MathMax(0, sliceEnd - sliceStart);
  const blob = markFileBackedBlob(new Blob([], { type }));

  async function readVerifiedBytes(): Promise<Uint8Array> {
    let currentStat: Stats;
    try {
      currentStat = await new Promise((resolve, reject) => {
        stat(pathStr, (err, st) => (err ? reject(err) : resolve(st)));
      });
    } catch {
      throw new DOMException(
        "The requested file could not be read, typically due to permission problems that have occurred after a reference to a file was acquired.",
        "NotReadableError",
      );
    }
    if (
      currentStat.size !== expectedSize ||
      currentStat.mtimeMs !== expectedMtimeMs
    ) {
      throw new DOMException(
        "The requested file could not be read, typically due to permission problems that have occurred after a reference to a file was acquired.",
        "NotReadableError",
      );
    }
    if (blobSize === 0) {
      return new Uint8Array(0);
    }
    try {
      if (sliceStart === 0 && sliceEnd === expectedSize) {
        return await op_fs_read_file_async(pathStr, undefined, 0);
      }
      const fd = await op_node_open(pathStr, stringToFlags("r"), 0o666);
      try {
        const buffer = new Uint8Array(blobSize);
        let totalRead = 0;
        while (totalRead < blobSize) {
          const chunkEnd = MathMin(totalRead + kIoMaxLength, blobSize);
          const slice = TypedArrayPrototypeSubarray(
            buffer,
            totalRead,
            chunkEnd,
          );
          const nread = await op_node_fs_read_deferred(
            fd,
            slice,
            BigInt(sliceStart + totalRead),
          );
          if (nread === 0) break;
          totalRead += nread;
        }
        return totalRead === blobSize
          ? buffer
          : TypedArrayPrototypeSubarray(buffer, 0, totalRead);
      } finally {
        op_node_fs_close(fd);
      }
    } catch {
      throw new DOMException(
        "The requested file could not be read, typically due to permission problems that have occurred after a reference to a file was acquired.",
        "NotReadableError",
      );
    }
  }

  ObjectDefineProperty(blob, "size", {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return blobSize;
    },
  });
  ObjectDefineProperty(blob, "bytes", {
    __proto__: null,
    configurable: true,
    writable: true,
    value() {
      return readVerifiedBytes();
    },
  });
  ObjectDefineProperty(blob, "arrayBuffer", {
    __proto__: null,
    configurable: true,
    writable: true,
    value() {
      return PromisePrototypeThen(readVerifiedBytes(), (bytes) => {
        // deno-lint-ignore deno-internal/prefer-primordials
        const buf = bytes.buffer;
        // deno-lint-ignore deno-internal/prefer-primordials
        const off = bytes.byteOffset;
        // deno-lint-ignore deno-internal/prefer-primordials
        const len = bytes.byteLength;
        // deno-lint-ignore deno-internal/prefer-primordials
        return buf.slice(off, off + len);
      });
    },
  });
  ObjectDefineProperty(blob, "text", {
    __proto__: null,
    configurable: true,
    writable: true,
    value() {
      return PromisePrototypeThen(
        readVerifiedBytes(),
        (bytes) => new Blob([bytes]).text(),
      );
    },
  });
  ObjectDefineProperty(blob, "stream", {
    __proto__: null,
    configurable: true,
    writable: true,
    value() {
      const { ReadableStream } = core.loadExtScript(
        "ext:deno_web/06_streams.js",
      );
      return new ReadableStream({
        async pull(controller) {
          try {
            const bytes = await readVerifiedBytes();
            // deno-lint-ignore deno-internal/prefer-primordials
            if (bytes.byteLength > 0) {
              controller.enqueue(bytes);
            }
            controller.close();
          } catch (err) {
            controller.error(err);
          }
        },
      });
    },
  });
  ObjectDefineProperty(blob, "slice", {
    __proto__: null,
    configurable: true,
    writable: true,
    value(start = 0, end = blobSize, contentType = "") {
      const relativeStart = start < 0
        ? MathMax(blobSize + start, 0)
        : MathMin(start, blobSize);
      let relativeEnd = end < 0
        ? MathMax(blobSize + end, 0)
        : MathMin(end, blobSize);
      if (relativeEnd < relativeStart) relativeEnd = relativeStart;
      return createFileBackedBlob(
        pathStr,
        expectedSize,
        expectedMtimeMs,
        contentType,
        sliceStart + relativeStart,
        sliceStart + relativeEnd,
      );
    },
  });

  return blob;
}

/**
 * Returns a `Blob` whose data is read from the given file.
 */
function openAsBlob(
  path: string | Buffer | URL,
  options: { type?: string } = kEmptyObject,
): Promise<Blob> {
  validateObject(options, "options");
  const type = options.type === undefined ? "" : options.type;
  validateString(type, "options.type");
  const pathStr = getValidatedPathToString(path);
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.openAsBlob(pathStr, options);
    if (result !== undefined) return PromiseResolve(result);
  }
  return new Promise((resolve, reject) => {
    stat(pathStr, (err, st) => {
      if (err) {
        reject(err);
      } else {
        resolve(createFileBackedBlob(pathStr, st.size, st.mtimeMs, type));
      }
    });
  });
}

function openAsBlobSync(
  path: string | Buffer | URL,
  options: { type?: string } = kEmptyObject,
): Blob {
  validateObject(options, "options");
  const type = options.type === undefined ? "" : options.type;
  validateString(type, "options.type");
  const pathStr = getValidatedPathToString(path);
  const h = vfsState.handlers;
  if (h !== null && typeof h.openAsBlobSync === "function") {
    const result = h.openAsBlobSync(pathStr, options);
    if (result !== undefined) return result;
  }
  const st = statSync(pathStr);
  return createFileBackedBlob(pathStr, st.size, st.mtimeMs, type);
}

// -- write --

type WriteCallback = (
  err: ErrnoException | null,
  written?: number,
  strOrBuffer?: string | ArrayBufferView,
) => void;

type WriteOptions = {
  offset?: number;
  length?: number;
  position?: number | null;
};

function writeSync(
  fd: number,
  buffer: ArrayBufferView | string,
  offsetOrOptions?: number | WriteOptions | null,
  length?: number | null,
  position?: number | null,
): number {
  fd = getValidatedFd(fd);

  const innerWriteSync = (
    fd: number,
    buffer: ArrayBufferView | Uint8Array,
    offset: number,
    length: number,
    position: number | null | undefined,
  ) => {
    buffer = arrayBufferViewToUint8Array(buffer);
    const pos = typeof position === "number" && position >= 0 ? position : -1;
    try {
      return op_node_fs_write_sync(
        fd,
        (buffer as Uint8Array).subarray(offset, offset + length),
        pos,
      );
    } catch (err) {
      throw fsCallError(err, "write");
    }
  };

  let offset = offsetOrOptions;
  if (isArrayBufferView(buffer)) {
    if (typeof offset === "object") {
      ({
        offset = 0,
        // deno-lint-ignore deno-internal/prefer-primordials
        length = buffer.byteLength - (offset as number),
        position = null,
      } = offsetOrOptions ?? kEmptyObject);
    }
    if (position === undefined) {
      position = null;
    }
    if (offset == null) {
      offset = 0;
    } else {
      validateInteger(offset, "offset", 0);
    }
    if (typeof length !== "number") {
      // deno-lint-ignore deno-internal/prefer-primordials
      length = buffer.byteLength - offset;
    }
    // deno-lint-ignore deno-internal/prefer-primordials
    validateOffsetLengthWrite(offset, length, buffer.byteLength);
    const h = vfsState.handlers;
    if (h !== null) {
      const result = h.writeSync(fd, buffer, offset, length, position);
      if (result !== undefined) return result;
    }
    return innerWriteSync(fd, buffer, offset, length, position);
  }
  // Here the call signature is
  // `fs.writeSync(fd, string[, position[, encoding]])`: as in Node's
  // lib/fs.js, the third argument is the position and the fourth the encoding.
  validateStringAfterArrayBufferView(buffer, "buffer");
  validateEncoding(buffer, length);
  if (offset === undefined) {
    offset = null;
  }
  {
    const h = vfsState.handlers;
    if (h !== null) {
      const bufAsBuffer = Buffer.from(buffer, length);
      const result = h.writeSync(
        fd,
        bufAsBuffer,
        0,
        bufAsBuffer.length,
        offset,
      );
      if (result !== undefined) return result;
    }
  }
  buffer = Buffer.from(buffer, length);
  return innerWriteSync(
    fd,
    buffer,
    0,
    buffer.length,
    offset as number | null,
  );
}

/** Writes the buffer to the file of the given descriptor.
 * https://nodejs.org/api/fs.html#fswritefd-buffer-offset-length-position-callback
 * https://github.com/nodejs/node/blob/42ad4137aadda69c51e1df48eee9bc2e5cebca5c/lib/fs.js#L797
 */
function write(
  fd: number,
  buffer: ArrayBufferView | string,
  offsetOrOptions?: number | WriteOptions | WriteCallback | null,
  length?: number | WriteCallback | null,
  position?: number | WriteCallback | null,
  callback?: WriteCallback,
) {
  fd = getValidatedFd(fd);

  const innerWrite = async (
    fd: number,
    buffer: ArrayBufferView | Uint8Array,
    offset: number,
    length: number,
    position: number | null | undefined,
  ) => {
    buffer = arrayBufferViewToUint8Array(buffer);
    const pos = typeof position === "number" && position >= 0 ? position : -1;
    return await op_node_fs_write_deferred(
      fd,
      (buffer as Uint8Array).subarray(offset, offset + length),
      pos,
    );
  };

  let offset = offsetOrOptions;
  if (isArrayBufferView(buffer)) {
    callback = maybeCallback(callback || position || length || offset);

    if (typeof offset === "object") {
      ({
        offset = 0,
        // deno-lint-ignore deno-internal/prefer-primordials
        length = buffer.byteLength - (offset as number),
        position = null,
      } = offsetOrOptions ?? kEmptyObject);
    }
    if (offset == null || typeof offset === "function") {
      offset = 0;
    } else {
      validateInteger(offset, "offset", 0);
    }
    if (typeof length !== "number") {
      // deno-lint-ignore deno-internal/prefer-primordials
      length = buffer.byteLength - offset;
    }
    if (typeof position !== "number") {
      position = null;
    }
    // deno-lint-ignore deno-internal/prefer-primordials
    validateOffsetLengthWrite(offset, length, buffer.byteLength);
    const h = vfsState.handlers;
    if (h !== null) {
      const promise = h.write(fd, buffer, offset, length, position);
      if (promise !== undefined) {
        PromisePrototypeThen(
          promise,
          (bytesWritten) => callback!(null, bytesWritten, buffer),
          callback!,
        );
        return;
      }
    }
    // deno-lint-ignore deno-internal/prefer-primordials
    innerWrite(fd, buffer, offset, length, position).then(
      (nwritten) => {
        callback!(null, nwritten, buffer);
      },
      (err) => callback!(fsCallError(err, "write")),
    );
    return;
  }

  // Here the call signature is
  // `fs.write(fd, string[, position[, encoding]], callback)`

  validateStringAfterArrayBufferView(buffer, "buffer");

  if (typeof position !== "function") {
    if (typeof offset === "function") {
      position = offset;
      offset = null;
    } else {
      position = length;
    }
    length = "utf-8";
  }

  const str = buffer;
  validateEncoding(str, length);
  callback = maybeCallback(position);

  const h = vfsState.handlers;
  if (h !== null) {
    const bufAsBuffer = Buffer.from(str, length);
    const promise = h.write(fd, bufAsBuffer, 0, bufAsBuffer.length, offset);
    if (promise !== undefined) {
      PromisePrototypeThen(
        promise,
        (bytesWritten) => callback(null, bytesWritten, str),
        callback,
      );
      return;
    }
  }
  buffer = Buffer.from(str, length);

  // deno-lint-ignore deno-internal/prefer-primordials
  innerWrite(fd, buffer, 0, buffer.length, offset).then(
    (nwritten) => {
      // Node's callback gets the string that was passed, not its bytes.
      callback(null, nwritten, str);
    },
    (err) => callback(fsCallError(err, "write")),
  );
}

ObjectDefineProperty(write, customPromisifyArgs, {
  __proto__: null,
  value: ["bytesWritten", "buffer"],
  enumerable: false,
});

// -- writev --

interface WriteVResult {
  bytesWritten: number;
  buffers: ReadonlyArray<ArrayBufferView>;
}

type writeVCallback = (
  err: ErrnoException | null,
  bytesWritten: number,
  buffers: ReadonlyArray<ArrayBufferView>,
) => void;

/**
 * Write an array of `ArrayBufferView`s to the file specified by `fd` using`writev()`.
 *
 * `position` is the offset from the beginning of the file where this data
 * should be written. If `typeof position !== 'number'`, the data will be written
 * at the current position.
 *
 * The callback will be given three arguments: `err`, `bytesWritten`, and`buffers`. `bytesWritten` is how many bytes were written from `buffers`.
 *
 * If this method is `util.promisify()` ed, it returns a promise for an`Object` with `bytesWritten` and `buffers` properties.
 *
 * It is unsafe to use `fs.writev()` multiple times on the same file without
 * waiting for the callback. For this scenario, use {@link createWriteStream}.
 *
 * On Linux, positional writes don't work when the file is opened in append mode.
 * The kernel ignores the position argument and always appends the data to
 * the end of the file.
 * @since v12.9.0
 */
function writev(
  fd: number,
  buffers: ReadonlyArray<ArrayBufferView>,
  position?: number | null,
  callback?: writeVCallback,
): void {
  const innerWritev = async (fd, buffers, position) => {
    const chunks: Buffer[] = [];
    for (let i = 0; i < buffers.length; i++) {
      if (Buffer.isBuffer(buffers[i])) {
        // deno-lint-ignore deno-internal/prefer-primordials
        chunks.push(buffers[i]);
      } else {
        // deno-lint-ignore deno-internal/prefer-primordials
        chunks.push(Buffer.from(buffers[i]));
      }
    }
    const pos = typeof position === "number" ? position : -1;
    // deno-lint-ignore deno-internal/prefer-primordials
    const buffer = Buffer.concat(chunks);
    return await op_node_fs_write_deferred(fd, buffer, pos);
  };

  fd = getValidatedFd(fd);
  validateBufferArray(buffers);
  callback = maybeCallback(callback || position);

  const h = vfsState.handlers;
  if (h !== null) {
    const promise = h.writev?.(
      fd,
      buffers,
      typeof position === "number" ? position : null,
    );
    if (promise !== undefined) {
      PromisePrototypeThen(
        promise,
        (written) => callback(null, written, buffers),
        callback,
      );
      return;
    }
  }

  if (buffers.length === 0) {
    lazyProcess().default.nextTick(callback, null, 0, buffers);
    return;
  }

  if (typeof position !== "number") position = null;

  // deno-lint-ignore deno-internal/prefer-primordials
  innerWritev(fd, buffers, position).then(
    (nwritten) => callback(null, nwritten, buffers),
    (err) => callback(err),
  );
}

/**
 * For detailed information, see the documentation of the asynchronous version of
 * this API: {@link writev}.
 * @since v12.9.0
 * @return The number of bytes written.
 */
function writevSync(
  fd: number,
  buffers: ArrayBufferView[],
  position?: number | null,
): number {
  const innerWritev = (fd, buffers, position) => {
    const chunks: Buffer[] = [];
    for (let i = 0; i < buffers.length; i++) {
      if (Buffer.isBuffer(buffers[i])) {
        // deno-lint-ignore deno-internal/prefer-primordials
        chunks.push(buffers[i]);
      } else {
        // deno-lint-ignore deno-internal/prefer-primordials
        chunks.push(Buffer.from(buffers[i]));
      }
    }
    const pos = typeof position === "number" ? position : -1;
    // deno-lint-ignore deno-internal/prefer-primordials
    const buffer = Buffer.concat(chunks);
    return op_node_fs_write_sync(fd, buffer, pos);
  };

  fd = getValidatedFd(fd);
  validateBufferArray(buffers);

  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.writevSync(fd, buffers, position);
    if (result !== undefined) return result;
  }

  if (buffers.length === 0) {
    return 0;
  }

  if (typeof position !== "number") position = null;

  return innerWritev(fd, buffers, position);
}

// -- writeFile --

type WriteFileSyncData =
  | string
  | DataView
  | NodeJS.TypedArray
  | Iterable<NodeJS.TypedArray | string>;

type WriteFileData =
  | string
  | DataView
  | NodeJS.TypedArray
  | AsyncIterable<NodeJS.TypedArray | string>;

const {
  kWriteFileMaxChunkSize,
} = fsUtilConstants;

interface Writer {
  write(p: NodeJS.TypedArray): Promise<number>;
  writeSync(p: NodeJS.TypedArray): number;
}

async function _writeFileGetRid(
  pathOrRid: string | number,
  flag: string = "w",
): Promise<number> {
  if (typeof pathOrRid === "number") {
    return pathOrRid;
  }
  try {
    return await op_node_open(pathOrRid, stringToFlags(flag), 0o666);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, {
      syscall: "open",
      path: pathOrRid,
    });
  }
}

function _writeFileGetRidSync(
  pathOrRid: string | number,
  flag: string = "w",
): number {
  if (typeof pathOrRid === "number") {
    return pathOrRid;
  }
  try {
    return op_node_open_sync(pathOrRid, stringToFlags(flag), 0o666);
  } catch (err) {
    throw denoErrorToNodeError(err as Error, {
      syscall: "open",
      path: pathOrRid,
    });
  }
}

function writeFile(
  pathOrRid: string | number | URL | FileHandle,
  data: WriteFileData,
  options: Encodings | CallbackWithError | WriteFileOptions | undefined,
  callback?: CallbackWithError,
) {
  let flag: string | undefined;
  let mode: number | undefined;
  let signal: AbortSignal | undefined;

  if (typeof options === "function") {
    callback = options;
    options = undefined;
  }

  validateFunction(callback, "callback");
  callback = fsReqCallback(callback);

  {
    const h = vfsState.handlers;
    if (h !== null) {
      const opts = getOptions(options, {
        encoding: "utf8",
        mode: 0o666,
        flag: "w",
      });
      if (vfsCheckAborted(opts.signal, callback)) return;
      if (vfsVoid(h.writeFile(pathOrRid, data, opts), callback)) return;
    }
  }

  if (ObjectPrototypeIsPrototypeOf(URLPrototype, pathOrRid)) {
    pathOrRid = pathFromURL(pathOrRid as URL);
  } else if (
    ObjectPrototypeIsPrototypeOf(
      lazyInternalHandle().FileHandle.prototype,
      pathOrRid,
    )
  ) {
    pathOrRid = (pathOrRid as FileHandle).fd;
  }

  if (isFileOptions(options)) {
    flag = options.flag;
    mode = options.mode;
    signal = options.signal;
  }

  const flush = (typeof options === "object" && options !== null)
    ? ((options as WriteFileOptions).flush ?? false)
    : false;
  validateBoolean(flush, "options.flush");

  const encoding = getValidatedEncoding(options) || "utf8";

  if (!ArrayBufferIsView(data) && !_isCustomIterable(data)) {
    validateStringAfterArrayBufferView(data, "data");
    data = Buffer.from(data, encoding);
  } else if (ArrayBufferIsView(data)) {
    const buf = isDataView(data)
      ? DataViewPrototypeGetBuffer(data)
      : TypedArrayPrototypeGetBuffer(data);
    const byteOffset = isDataView(data)
      ? DataViewPrototypeGetByteOffset(data)
      : TypedArrayPrototypeGetByteOffset(data);
    const byteLength = isDataView(data)
      ? DataViewPrototypeGetByteLength(data)
      : TypedArrayPrototypeGetByteLength(data);
    const copy = new Uint8Array(byteLength);
    TypedArrayPrototypeSet(copy, new Uint8Array(buf, byteOffset, byteLength));
    data = copy;
  }

  // Node opens the path with fs.open(), which validates it at once: a null
  // byte is ERR_INVALID_ARG_VALUE, thrown, not passed to the callback.
  if (typeof pathOrRid !== "number") {
    getValidatedPath(pathOrRid);
  }

  const isRid = typeof pathOrRid === "number";
  let file;

  let error: Error | null = null;
  let syscall = "write";
  (async () => {
    try {
      const fd = await _writeFileGetRid(pathOrRid as string | number, flag);
      file = {
        write(p: NodeJS.TypedArray) {
          // Use the deferred op to yield to the event loop between writes,
          // allowing abort signals scheduled via lazyProcess().default.nextTick to fire.
          return op_node_fs_write_deferred(fd, p, -1);
        },
        writeSync(p: NodeJS.TypedArray) {
          return op_node_fs_write_sync(fd, p, -1);
        },
        close() {
          op_node_fs_close(fd);
        },
      };
      _checkAborted(signal);

      if (!isRid && mode) {
        await Deno.chmod(pathOrRid as string, mode);
        _checkAborted(signal);
      }

      await _writeAll(
        file,
        data as (Exclude<WriteFileData, string>),
        encoding,
        signal,
      );

      if (flush) {
        syscall = "fsync";
        await new Promise<void>((resolve, reject) => {
          fsExports.fsync(fd, (err: Error | null) => {
            if (err) reject(err);
            else resolve();
          });
        });
      }
    } catch (e) {
      error = denoWriteFileErrorToNodeError(e as Error, { syscall });
    } finally {
      // Make sure to close resource
      if (!isRid && file) file.close();
      callback(error);
    }
  })();
}

function writeFileSync(
  pathOrRid: string | number | URL,
  data: WriteFileSyncData,
  options?: Encodings | WriteFileOptions,
) {
  let flag: string | undefined;
  let mode: number | undefined;

  const h = vfsState.handlers;
  if (h !== null && h.writeFileSync(pathOrRid, data, options) !== undefined) {
    return;
  }

  pathOrRid = ObjectPrototypeIsPrototypeOf(URLPrototype, pathOrRid)
    ? pathFromURL(pathOrRid as URL)
    : pathOrRid as string | number;

  if (isFileOptions(options)) {
    flag = options.flag;
    mode = options.mode;
  }

  const flush = (typeof options === "object" && options !== null)
    ? ((options as WriteFileOptions).flush ?? false)
    : false;
  validateBoolean(flush, "options.flush");

  const encoding = getValidatedEncoding(options) || "utf8";

  // Match Node: fs.writeFileSync only accepts string or ArrayBufferView for
  // data (see lib/fs.js). The async Promise variant supports custom
  // iterables, but the sync version does not.
  const isStringData = typeof data === "string";
  if (!ArrayBufferIsView(data)) {
    validateStringAfterArrayBufferView(data, "data");
  }

  // As in writeFile(): a path with a null byte is ERR_INVALID_ARG_VALUE.
  if (typeof pathOrRid !== "number") {
    getValidatedPath(pathOrRid);
  }

  const isRid = typeof pathOrRid === "number";
  if (
    !isRid && isStringData && !flush &&
    (encoding === "utf8" || encoding === "utf-8") &&
    typeof fsBinding.writeFileUtf8 === "function"
  ) {
    fsBinding.writeFileUtf8(
      pathOrRid,
      data,
      stringToFlags(flag ?? "w"),
      mode ?? 0o666,
    );
    return;
  }

  if (!ArrayBufferIsView(data)) {
    data = Buffer.from(data, encoding);
  }

  const customOpen = !isRid && fsExports.openSync !== openSync;
  const customWrite = fsExports.writeSync !== writeSync;
  const customClose = !isRid && fsExports.closeSync !== closeSync;
  let file;

  let error: Error | null = null;
  let syscall = "write";
  try {
    const fd = customOpen
      ? fsExports.openSync(pathOrRid, flag ?? "w", mode ?? 0o666)
      : _writeFileGetRidSync(pathOrRid, flag);
    file = {
      write(p: NodeJS.TypedArray) {
        return PromiseResolve(op_node_fs_write_sync(fd, p, -1));
      },
      writeSync(p: NodeJS.TypedArray) {
        return customWrite
          ? fsExports.writeSync(fd, p, 0, TypedArrayPrototypeGetByteLength(p))
          : op_node_fs_write_sync(fd, p, -1);
      },
      close() {
        if (customClose) {
          fsExports.closeSync(fd);
        } else {
          op_node_fs_close(fd);
        }
      },
    };

    if (!isRid && mode && !customOpen) {
      Deno.chmodSync(pathOrRid as string, mode);
    }

    _writeAllSync(
      file,
      data as (Exclude<WriteFileSyncData, string>),
      encoding,
    );

    if (flush) {
      syscall = "fsync";
      fsExports.fsyncSync(fd);
    }
  } catch (e) {
    error = denoWriteFileErrorToNodeError(e as Error, { syscall });
  } finally {
    // Make sure to close resource
    if (!isRid && file) file.close();
  }

  if (error) throw error;
}

function _writeAllSync(
  w: Writer,
  data: Exclude<WriteFileSyncData, string>,
  encoding: BufferEncoding,
) {
  if (!_isCustomIterable(data)) {
    // deno-lint-ignore deno-internal/prefer-primordials
    data = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    // deno-lint-ignore deno-internal/prefer-primordials
    let remaining = data.byteLength;
    while (remaining > 0) {
      const bytesWritten = w.writeSync(
        // deno-lint-ignore deno-internal/prefer-primordials
        data.subarray(data.byteLength - remaining),
      );
      remaining -= bytesWritten;
    }
  } else {
    // deno-lint-ignore deno-internal/prefer-primordials
    for (const buf of data) {
      let toWrite = ArrayBufferIsView(buf) ? buf : Buffer.from(buf, encoding);
      toWrite = new Uint8Array(
        // deno-lint-ignore deno-internal/prefer-primordials
        toWrite.buffer,
        // deno-lint-ignore deno-internal/prefer-primordials
        toWrite.byteOffset,
        // deno-lint-ignore deno-internal/prefer-primordials
        toWrite.byteLength,
      );
      // deno-lint-ignore deno-internal/prefer-primordials
      let remaining = toWrite.byteLength;
      while (remaining > 0) {
        const bytesWritten = w.writeSync(
          // deno-lint-ignore deno-internal/prefer-primordials
          toWrite.subarray(toWrite.byteLength - remaining),
        );
        remaining -= bytesWritten;
      }
    }
  }
}

async function _writeAll(
  w: Writer,
  data: Exclude<WriteFileData, string>,
  encoding: BufferEncoding,
  signal?: AbortSignal,
) {
  if (!_isCustomIterable(data)) {
    // deno-lint-ignore deno-internal/prefer-primordials
    data = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    // deno-lint-ignore deno-internal/prefer-primordials
    let remaining = data.byteLength;
    while (remaining > 0) {
      const writeSize = MathMin(kWriteFileMaxChunkSize, remaining);
      // deno-lint-ignore deno-internal/prefer-primordials
      const offset = data.byteLength - remaining;
      const bytesWritten = await w.write(
        data.subarray(offset, offset + writeSize),
      );
      remaining -= bytesWritten;
      _checkAborted(signal);
    }
  } else {
    // deno-lint-ignore deno-internal/prefer-primordials
    for await (const buf of data) {
      _checkAborted(signal);
      let toWrite = ArrayBufferIsView(buf) ? buf : Buffer.from(buf, encoding);
      toWrite = new Uint8Array(
        // deno-lint-ignore deno-internal/prefer-primordials
        toWrite.buffer,
        // deno-lint-ignore deno-internal/prefer-primordials
        toWrite.byteOffset,
        // deno-lint-ignore deno-internal/prefer-primordials
        toWrite.byteLength,
      );
      // deno-lint-ignore deno-internal/prefer-primordials
      let remaining = toWrite.byteLength;
      while (remaining > 0) {
        const writeSize = MathMin(kWriteFileMaxChunkSize, remaining);
        // deno-lint-ignore deno-internal/prefer-primordials
        const offset = toWrite.byteLength - remaining;
        const bytesWritten = await w.write(
          toWrite.subarray(offset, offset + writeSize),
        );
        remaining -= bytesWritten;
        _checkAborted(signal);
      }
    }
  }

  _checkAborted(signal);
}

function _isCustomIterable(
  obj: unknown,
): obj is
  | Iterable<NodeJS.TypedArray | string>
  | AsyncIterable<NodeJS.TypedArray | string> {
  return isIterable(obj) && !ArrayBufferIsView(obj) &&
    typeof obj !== "string";
}

function _checkAborted(signal?: AbortSignal) {
  if (signal?.aborted) {
    throw new AbortError();
  }
}

// -- truncate --

function truncate(
  path: string | URL,
  lenOrCallback: number | CallbackWithError = 0,
  maybeCallback?: CallbackWithError,
) {
  let len: number = 0;
  let callback: CallbackWithError | undefined;
  if (typeof lenOrCallback === "function") {
    callback = lenOrCallback;
  } else {
    len = lenOrCallback;
    callback = maybeCallback;
  }

  // Match Node: validate len before any async work (lib/fs.js truncate).
  validateInteger(len, "len");
  len = MathMax(0, len);

  if (!callback) throw new Error("No callback function supplied");

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.truncate(path, len), callback)) return;

  // Match Node: open with 'r+', ftruncate, close so ENOENT and other
  // errors surface with a path/syscall='open' rather than the raw
  // truncate error.
  open(path, "r+", (openErr, fd) => {
    if (openErr) {
      callback(openErr);
      return;
    }
    ftruncate(fd as number, len, (ftErr) => {
      close(fd as number, (closeErr) => {
        callback(ftErr || closeErr || null);
      });
    });
  });
}

function truncateSync(path: string | URL, len: number = 0) {
  validateInteger(len, "len");
  len = MathMax(0, len);

  const h = vfsState.handlers;
  if (h !== null && h.truncateSync(path, len) !== undefined) return;
  // Match Node: open with 'r+', ftruncate, close.
  const fd = openSync(path, "r+");
  try {
    ftruncateSync(fd, len);
  } finally {
    closeSync(fd);
  }
}

// -- utimes --

function getValidTime(
  time: number | string | Date,
  name: string,
): number {
  if (typeof time === "string") {
    time = Number(time);
  }

  if (
    typeof time === "number" &&
    (NumberIsNaN(time) || !NumberIsFinite(time))
  ) {
    throw new Deno.errors.InvalidData(
      `invalid ${name}, must not be infinity or NaN`,
    );
  }

  return toUnixTimestamp(time);
}

function utimes(
  path: string | URL,
  atime: number | string | Date,
  mtime: number | string | Date,
  callback: CallbackWithError,
) {
  // deno-lint-ignore deno-internal/prefer-primordials
  path = getValidatedPath(path).toString();

  if (!callback) {
    throw new Deno.errors.InvalidData("No callback function supplied");
  }

  atime = getValidTime(atime, "atime");
  mtime = getValidTime(mtime, "mtime");

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.utimes(path, atime, mtime), callback)) return;

  PromisePrototypeThen(
    Deno.utime(path, atime, mtime),
    () => callback(null),
    fsCallErrorCallback(callback, "utime", path as string),
  );
}

function utimesSync(
  path: string | URL,
  atime: number | string | Date,
  mtime: number | string | Date,
) {
  // deno-lint-ignore deno-internal/prefer-primordials
  path = getValidatedPath(path).toString();
  atime = getValidTime(atime, "atime");
  mtime = getValidTime(mtime, "mtime");

  const h = vfsState.handlers;
  if (h !== null && h.utimesSync(path, atime, mtime) !== undefined) return;

  try {
    Deno.utimeSync(path, atime, mtime);
  } catch (err) {
    throw fsCallError(err, "utime", path as string);
  }
}

// -- symlink --

type SymlinkType = "file" | "dir" | "junction";

function symlink(
  target: string | Buffer | URL,
  path: string | Buffer | URL,
  linkType?: SymlinkType | CallbackWithError,
  callback?: CallbackWithError,
) {
  if (callback === undefined) {
    callback = linkType as CallbackWithError;
    linkType = undefined;
  } else {
    validateOneOf(linkType, "type", [
      "dir",
      "file",
      "junction",
      null,
      undefined,
    ]);
  }

  callback = makeCallback(callback);
  target = getValidatedPathToString(target, "target");
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null && vfsVoid(h.symlink(target, path, linkType), callback)) {
    return;
  }

  if (isWindows && !linkType) {
    let absoluteTarget;
    try {
      // Symlinks targets can be relative to the newly created path.
      // Calculate absolute file name of the symlink target, and check
      // if it is a directory. Ignore resolve error to keep symlink
      // errors consistent between platforms if invalid path is
      // provided.
      absoluteTarget = pathModule.resolve(path, "..", target);
    } catch {
      // Continue regardless of error.
    }
    if (absoluteTarget !== undefined) {
      stat(absoluteTarget, (err, stat) => {
        const resolvedType = !err && stat.isDirectory() ? "dir" : "file";

        PromisePrototypeThen(
          Deno.symlink(
            target,
            path,
            { type: resolvedType },
          ),
          () => callback(null),
          (err) =>
            callback(symlinkError(err, target as string, path as string)),
        );
      });
      return;
    }
  }

  PromisePrototypeThen(
    Deno.symlink(
      target,
      path,
      { type: linkType ?? "file" },
    ),
    () => callback(null),
    (err) => callback(symlinkError(err, target as string, path as string)),
  );
}

// Node's symlink errors carry the target as `path` and the link as `dest`
// (`lib/fs.js` symlink, `src/node_file.cc` Symlink: `EEXIST: file already
// exists, symlink '<target>' -> '<path>'`).
function symlinkError(err: unknown, target: string, path: string): Error {
  return fsCallError(err, "symlink", target, path);
}

function symlinkSync(
  target: string | Buffer | URL,
  path: string | Buffer | URL,
  type?: SymlinkType,
) {
  validateOneOf(type, "type", ["dir", "file", "junction", null, undefined]);
  target = getValidatedPathToString(target, "target");
  path = getValidatedPathToString(path);

  const h = vfsState.handlers;
  if (h !== null && h.symlinkSync(target, path, type) !== undefined) return;

  if (isWindows && !type) {
    const absoluteTarget = pathModule.resolve(path, "..", target);
    if (
      statSync(absoluteTarget, { bigint: false, throwIfNoEntry: false })
        ?.isDirectory()
    ) {
      type = "dir";
    }
  }

  try {
    Deno.symlinkSync(target, path, { type: type ?? "file" });
  } catch (err) {
    throw symlinkError(err, target as string, path as string);
  }
}

// -- watch --

// denext: the poll's stat is synchronous. An async one is an op the watcher
// can't cancel, so stop() (unwatchFile) during a poll left it running past
// the stop: a pending op the test sanitizer reports as a leak, and work a
// stopped watcher still did. With the stat taken at once, the only awaited
// step is the interval sleep, which stop() aborts. (Node's libuv stats on
// its thread pool; this costs one stat syscall on the main thread a poll.)
const statForPoll = (
  filename: string,
  bigint: boolean,
): Stats | BigIntStats => {
  try {
    return bigint
      ? statSync(filename, { bigint: true })
      : statSync(filename, { bigint: false });
  } catch {
    return bigint ? emptyBigIntStats : emptyStats;
  }
};
const emptyStats = new Stats(
  0,
  0,
  0,
  0,
  0,
  0,
  0,
  0,
  0,
  0,
  DateUTC(1970, 0, 1, 0, 0, 0),
  DateUTC(1970, 0, 1, 0, 0, 0),
  DateUTC(1970, 0, 1, 0, 0, 0),
  DateUTC(1970, 0, 1, 0, 0, 0),
) as unknown as Stats;
const emptyBigIntStats = new BigIntStats(
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
  0n,
) as unknown as BigIntStats;

// Mirrors libuv's `uv_fs_poll_t` field comparison so chmod/chown,
// file replacement, and sub-mtime-resolution changes all fire "change".
function statsChanged(
  prev: Stats | BigIntStats,
  curr: Stats | BigIntStats,
): boolean {
  return prev.mtimeMs !== curr.mtimeMs ||
    prev.ctimeMs !== curr.ctimeMs ||
    prev.size !== curr.size ||
    prev.mode !== curr.mode ||
    prev.uid !== curr.uid ||
    prev.gid !== curr.gid ||
    prev.ino !== curr.ino ||
    prev.dev !== curr.dev;
}

function asyncIterableToCallback<T>(
  iter: AsyncIterable<T>,
  callback: (val: T, done?: boolean) => void,
  errCallback: (e: unknown) => void,
) {
  const iterator = iter[SymbolAsyncIterator]();
  function next() {
    // deno-lint-ignore deno-internal/prefer-primordials
    PromisePrototypeThen(iterator.next(), (obj: IteratorResult<T>) => {
      if (obj.done) {
        callback(obj.value, true);
        return;
      }
      callback(obj.value);
      next();
    }, errCallback);
  }
  next();
}

// Mirrors Node's `validateIgnoreOption` /
// `createIgnoreMatcher` from `lib/internal/fs/watchers.js`.
// Accepts a string (minimatch glob), RegExp, function, or array of those.
// Returns a function `(filename) => boolean` (or `null` if `ignore` is nullish).
type IgnoreOption =
  | string
  | RegExp
  | ((filename: string) => boolean)
  | (string | RegExp | ((filename: string) => boolean))[]
  | undefined
  | null;

let _lazyMinimatch: any = null;
function getMinimatch() {
  _lazyMinimatch ??= core.createLazyLoader("ext:deno_node/deps/minimatch.js");
  return _lazyMinimatch();
}

function validateIgnoreOptionElement(value: unknown, name: string) {
  if (typeof value === "string") {
    if (value.length === 0) {
      throw new ERR_INVALID_ARG_VALUE(
        name,
        value,
        "must be a non-empty string",
      );
    }
    return;
  }
  if (ObjectPrototypeIsPrototypeOf(RegExpPrototype, value)) return;
  if (typeof value === "function") return;
  throw new ERR_INVALID_ARG_TYPE(
    name,
    ["string", "RegExp", "Function"],
    value,
  );
}

function validateIgnoreOption(value: unknown, name: string) {
  if (value == null) return;
  if (ArrayIsArray(value)) {
    for (let i = 0; i < value.length; i++) {
      validateIgnoreOptionElement(value[i], `${name}[${i}]`);
    }
    return;
  }
  validateIgnoreOptionElement(value, name);
}

function createIgnoreMatcher(
  ignore: IgnoreOption,
): ((filename: string) => boolean) | null {
  if (ignore == null) return null;
  const matchers = ArrayIsArray(ignore) ? ignore : [ignore];
  const compiled: Array<(filename: string) => boolean> = [];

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
        // Allow patterns without slashes to match the basename
        // e.g. '*.log' matches 'subdir/file.log'.
        matchBase: true,
      });
      ArrayPrototypePush(
        compiled,
        // deno-lint-ignore deno-internal/prefer-primordials
        (filename: string) => mm.match(filename),
      );
    } else if (ObjectPrototypeIsPrototypeOf(RegExpPrototype, matcher)) {
      ArrayPrototypePush(
        compiled,
        (filename: string) => RegExpPrototypeTest(matcher as RegExp, filename),
      );
    } else {
      // Function
      ArrayPrototypePush(compiled, matcher as (filename: string) => boolean);
    }
  }

  return (filename: string) => {
    for (let i = 0; i < compiled.length; i++) {
      if (compiled[i](filename)) return true;
    }
    return false;
  };
}

type watchOptions = {
  persistent?: boolean;
  recursive?: boolean;
  encoding?: string;
  signal?: AbortSignal;
  ignore?: IgnoreOption;
};

type watchListener = (
  eventType: string,
  filename: string | Buffer,
) => void;

// Match Node: `encoding: 'buffer'` returns a Buffer, any other named encoding
// returns the filename re-encoded from utf8. Default ('utf8' or absent) leaves
// the string unchanged. https://github.com/nodejs/node/blob/main/lib/internal/fs/watchers.js
function encodeWatchFilename(
  filename: string,
  encoding: string | undefined,
): string | Buffer {
  if (!encoding || encoding === "utf8" || encoding === "utf-8") {
    return filename;
  }
  const asBuffer = Buffer.from(filename);
  if (encoding === "buffer") {
    return asBuffer;
  }
  // deno-lint-ignore deno-internal/prefer-primordials
  return asBuffer.toString(encoding as BufferEncoding);
}

function watch(
  filename: string | URL,
  options: watchOptions,
  listener: watchListener,
): FSWatcher;
function watch(
  filename: string | URL,
  listener: watchListener,
): FSWatcher;
function watch(
  filename: string | URL,
  options: watchOptions,
): FSWatcher;
function watch(filename: string | URL): FSWatcher;
function watch(
  filename: string | URL,
  optionsOrListener?: watchOptions | watchListener,
  optionsOrListener2?: watchOptions | watchListener,
) {
  const listener = typeof optionsOrListener === "function"
    ? optionsOrListener
    : typeof optionsOrListener2 === "function"
    ? optionsOrListener2
    : undefined;
  // Node's watch() runs the options through getOptions(): a string is the
  // encoding, and an unknown encoding is ERR_INVALID_ARG_VALUE.
  const options = typeof optionsOrListener === "object" ||
      typeof optionsOrListener === "string"
    ? getOptions(optionsOrListener)
    : typeof optionsOrListener2 === "object"
    ? optionsOrListener2
    : undefined;

  validateIgnoreOption(options?.ignore, "options.ignore");

  {
    const h = vfsState.handlers;
    if (h !== null) {
      const result = h.watch(filename, options, listener);
      if (result !== undefined) return result;
    }
  }

  // deno-lint-ignore deno-internal/prefer-primordials
  const watchPath = getValidatedPath(filename).toString();

  // Match Node: validate non-boolean `recursive`/`persistent` up front.
  // https://github.com/nodejs/node/blob/main/lib/internal/fs/recursive_watch.js
  if (options != null && options.recursive != null) {
    validateBoolean(options.recursive, "options.recursive");
  }
  if (options != null && options.persistent != null) {
    validateBoolean(options.persistent, "options.persistent");
  }
  if (options != null && options.throwIfNoEntry != null) {
    validateBoolean(options.throwIfNoEntry, "options.throwIfNoEntry");
  }
  const throwIfNoEntry = options?.throwIfNoEntry;
  const recursive = options?.recursive || false;
  const encoding = options?.encoding;
  validateIgnoreOption(options?.ignore, "options.ignore");
  const ignoreMatcher = createIgnoreMatcher(options?.ignore);

  // Open the underlying Deno.FsWatcher, but defer any failure to an
  // 'error' event on the returned FSWatcher rather than throwing
  // synchronously with a raw `Deno.errors.NotFound`. Editors that
  // atomically save (write to <file>.tmp.<pid>.<ts> then rename over
  // the original) can race the inotify watch and produce a transient
  // ENOENT here; callers using EventEmitter-style error handling
  // (chokidar, vite) can't recover from a sync throw of a Deno error.
  // See denoland/deno#34396.
  const notFoundProto = Deno.errors.NotFound.prototype;
  const makeWatchNodeError = (e: unknown): Error => {
    // The notify crate's PathNotFound/WatchNotFound error messages don't
    // include the "(os error N)" suffix that `denoErrorToNodeError` parses,
    // so detect NotFound by class and build a Node-style ENOENT manually.
    let err: Error;
    if (ObjectPrototypeIsPrototypeOf(notFoundProto, e)) {
      err = uvException({
        errno: codeMap.get("ENOENT")!,
        syscall: "watch",
        path: watchPath,
      });
    } else {
      err = denoErrorToNodeError(e as Error, {
        syscall: "watch",
        path: watchPath,
      });
    }
    (err as any).filename = watchPath;
    return err;
  };

  let iterator: Deno.FsWatcher | undefined;
  let openError: Error | undefined;
  let resolvedWatchPath = watchPath;
  let watchIsDir = true;
  try {
    // Pre-validate path existence so missing-path failures surface as a
    // typed `Deno.errors.NotFound` consistently across platforms.
    const watchStat = Deno.lstatSync(watchPath);
    watchIsDir = watchStat.isDirectory;
    iterator = Deno.watchFs(watchPath, { recursive });
    // Resolve the watched path once so we can compute relative paths.
    // Use realPathSync to resolve symlinks (e.g. macOS /var -> /private/var)
    // since Deno.watchFs returns real (symlink-resolved) paths.
    resolvedWatchPath = realpathSync(watchPath) as string;
  } catch (e) {
    if (iterator) {
      try {
        iterator.close();
      } catch { /* ignore */ }
      iterator = undefined;
    }
    const nodeErr = makeWatchNodeError(e);
    if (
      throwIfNoEntry === false &&
      (nodeErr as NodeJS.ErrnoException).code === "ENOENT"
    ) {
      // Suppress ENOENT when throwIfNoEntry is explicitly false.
    } else if (throwIfNoEntry === true) {
      throw nodeErr;
    } else {
      openError = nodeErr;
    }
  }

  if (iterator) {
    // Node's `persistent: false`: the watcher does not keep the process alive.
    if (options?.persistent === false) {
      iterator.unref();
    }
    asyncIterableToCallback<Deno.FsEvent>(iterator, (val, done) => {
      if (done) return;
      // Node.js returns the relative path from the watched directory for
      // recursive directory watches, and basename for non-recursive or file watches.
      const filename = recursive && watchIsDir
        ? relative(resolvedWatchPath, val.paths[0])
        : basename(val.paths[0]);
      if (ignoreMatcher !== null && ignoreMatcher(filename)) {
        return;
      }
      // On macOS FSEvents, watching an already-existing single file can deliver
      // a coalesced "create" flag on modification; Node reports this as "change".
      const eventType = (!watchIsDir && val.kind === "create")
        ? "change"
        : convertDenoFsEventToNodeFsEvent(val.kind);
      fsWatcher[kFSWatcherEmitChange](
        eventType,
        encodeWatchFilename(filename, encoding),
      );
    }, (e) => {
      fsWatcher.emit("error", makeWatchNodeError(e));
    });
  }

  const fsWatcher = new FSWatcher(() => {
    if (!iterator) return;
    try {
      iterator.close();
    } catch (e) {
      if (
        ObjectPrototypeIsPrototypeOf(Deno.errors.BadResource.prototype, e)
      ) {
        // already closed
        return;
      }
      throw e;
    }
  }, () => iterator);

  if (listener) {
    fsWatcher.on(
      "change",
      FunctionPrototypeBind(listener, { _handle: fsWatcher }),
    );
  }

  // Match Node's `fs.watch` AbortSignal handling:
  // https://github.com/nodejs/node/blob/main/lib/fs.js
  validateAbortSignal(options?.signal, "options.signal");
  if (options?.signal) {
    const signal = options.signal;
    if (signal.aborted) {
      lazyProcess().default.nextTick(() => fsWatcher.close());
    } else {
      const onAbort = () => fsWatcher.close();
      signal.addEventListener("abort", onAbort, { once: true });
      fsWatcher.once("close", () => {
        signal.removeEventListener("abort", onAbort);
      });
    }
  }

  if (openError) {
    lazyProcess().default.nextTick(() => {
      fsWatcher.emit("error", openError);
    });
  }

  return fsWatcher;
}

// Node's `fs.promises.watch` is an async generator
// (lib/internal/fs/watchers.js): the path and options are validated, and the
// watcher started, by the first `next()`, so a bad argument rejects that call
// instead of throwing from `watch()`, and an iterator never consumed watches
// nothing.
async function* watchPromise(
  filename: string | Buffer | URL,
  options: {
    persistent?: boolean;
    recursive?: boolean;
    encoding?: string;
    maxQueue?: number;
    overflow?: "ignore" | "error";
    signal?: AbortSignal;
    ignore?: IgnoreOption;
  } = kEmptyObject,
): AsyncGenerator<{ eventType: string; filename: string | Buffer | null }> {
  // deno-lint-ignore deno-internal/prefer-primordials
  const watchPath = getValidatedPath(filename).toString();
  validateObject(options, "options");
  const {
    persistent = true,
    recursive = false,
    encoding = "utf8",
    maxQueue = 2048,
    overflow = "ignore",
    signal,
    ignore,
  } = options;
  validateBoolean(persistent, "options.persistent");
  validateBoolean(recursive, "options.recursive");
  validateInteger(maxQueue, "options.maxQueue");
  validateOneOf(overflow, "options.overflow", ["ignore", "error"]);
  validateAbortSignal(signal, "options.signal");
  validateIgnoreOption(ignore, "options.ignore");
  if (encoding && !Buffer.isEncoding(encoding)) {
    throw new ERR_INVALID_ARG_VALUE(
      "encoding",
      encoding,
      "is invalid encoding",
    );
  }
  // Match Node: surface signal abort as a thrown AbortError carrying
  // `signal.reason` as `cause`.
  if (signal?.aborted) {
    throw new AbortError(undefined, { cause: signal.reason });
  }

  const ignoreMatcher = createIgnoreMatcher(ignore);
  const watcher = Deno.watchFs(watchPath, { recursive });
  type WatchEvent = { eventType: string; filename: string | Buffer | null };
  const queue: WatchEvent[] = [];
  let waitingResolve: ((value: WatchEvent | undefined) => void) | null = null;
  let waitingReject: ((err: unknown) => void) | null = null;
  let closed = false;
  let hasPumpError = false;
  let pumpError: unknown = null;
  const onAbort = () => {
    closed = true;
    watcher.close();
    if (waitingResolve !== null) {
      const resolve = waitingResolve;
      waitingResolve = null;
      waitingReject = null;
      resolve(undefined);
    }
  };
  let pumpPromise: Promise<void> | null = null;
  try {
    // Node's `persistent: false`: a pending `next()` does not keep the process
    // alive (lib/internal/fs/watchers.js starts the handle unref'd).
    if (!persistent) {
      watcher.unref();
    }
    signal?.addEventListener("abort", onAbort, { once: true });
    const resolvedWatchPath = realpathSync(watchPath) as string;
    const events = watcher[SymbolAsyncIterator]();
    // Drain Deno's watcher into a bounded JS queue so `maxQueue` / `overflow`
    // are enforced even while the consumer is paused between iterations.
    pumpPromise = (async () => {
      try {
        while (!closed) {
          // deno-lint-ignore deno-internal/prefer-primordials
          const { value: event, done } = await events.next();
          if (done || closed) break;
          const fname = recursive
            ? relative(resolvedWatchPath, event.paths[0])
            : basename(event.paths[0]);
          if (ignoreMatcher !== null && ignoreMatcher(fname)) {
            continue;
          }
          const item: WatchEvent = {
            eventType: convertDenoFsEventToNodeFsEvent(event.kind),
            filename: encodeWatchFilename(fname, encoding),
          };
          if (waitingResolve !== null) {
            const resolve = waitingResolve;
            waitingResolve = null;
            waitingReject = null;
            resolve(item);
          } else if (queue.length >= maxQueue) {
            if (overflow === "error") {
              pumpError = new ERR_FS_WATCH_QUEUE_OVERFLOW(maxQueue);
              hasPumpError = true;
              closed = true;
              watcher.close();
              break;
            }
            lazyProcess().default.emitWarning("fs.watch maxQueue exceeded");
          } else {
            ArrayPrototypePush(queue, item);
          }
        }
      } catch (err) {
        if (!closed) {
          pumpError = err;
          hasPumpError = true;
          closed = true;
          if (waitingReject !== null) {
            const reject = waitingReject;
            waitingResolve = null;
            waitingReject = null;
            reject(err);
          }
        }
      } finally {
        closed = true;
        if (waitingResolve !== null) {
          if (hasPumpError) {
            const reject = waitingReject!;
            waitingResolve = null;
            waitingReject = null;
            reject(pumpError);
          } else {
            const resolve = waitingResolve;
            waitingResolve = null;
            waitingReject = null;
            resolve(undefined);
          }
        }
      }
    })();

    while (true) {
      if (signal?.aborted) {
        throw new AbortError(undefined, { cause: signal.reason });
      }
      if (hasPumpError) {
        throw pumpError;
      }
      if (queue.length > 0) {
        yield ArrayPrototypeShift(queue)!;
        continue;
      }
      if (closed) {
        break;
      }
      const nextItem = await new Promise<WatchEvent | undefined>(
        (resolve, reject) => {
          waitingResolve = resolve;
          waitingReject = reject;
        },
      );
      if (signal?.aborted) {
        throw new AbortError(undefined, { cause: signal.reason });
      }
      if (hasPumpError) {
        throw pumpError;
      }
      if (nextItem === undefined) {
        break;
      }
      yield nextItem;
    }
    if (signal?.aborted) {
      throw new AbortError(undefined, { cause: signal.reason });
    }
  } finally {
    closed = true;
    signal?.removeEventListener("abort", onAbort);
    watcher.close();
    if (pumpPromise !== null) {
      await pumpPromise;
    }
  }
}

type WatchFileListener = (curr: Stats, prev: Stats) => void;
type WatchFileOptions = {
  bigint?: boolean;
  persistent?: boolean;
  interval?: number;
};

function watchFile(
  filename: string | Buffer | URL,
  listener: WatchFileListener,
): StatWatcher;
function watchFile(
  filename: string | Buffer | URL,
  options: WatchFileOptions,
  listener: WatchFileListener,
): StatWatcher;
function watchFile(
  filename: string | Buffer | URL,
  listenerOrOptions: WatchFileListener | WatchFileOptions,
  listener?: WatchFileListener,
): StatWatcher {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.watchFile?.(filename, listenerOrOptions, listener);
    if (result !== undefined) return result;
  }
  const watchPath = resolve(getValidatedPathToString(filename));
  const handler = typeof listenerOrOptions === "function"
    ? listenerOrOptions
    : listener!;
  validateFunction(handler, "listener");
  const {
    bigint = false,
    persistent = true,
    interval = 5007,
  } = typeof listenerOrOptions === "object" ? listenerOrOptions : {};

  let watcher = MapPrototypeGet(statWatchers, watchPath);
  if (watcher === undefined) {
    watcher = new StatWatcher(bigint);
    watcher[kFSStatWatcherStart](watchPath, persistent, interval);
    MapPrototypeSet(statWatchers, watchPath, watcher);
  }

  watcher.addListener("change", handler);
  return watcher;
}

function createReadStream(path, options) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.createReadStream(path, options);
    if (result !== undefined) return result;
  }
  return lazyInternalStreams().createReadStream(path, options);
}

function createWriteStream(path, options) {
  const h = vfsState.handlers;
  if (h !== null) {
    const result = h.createWriteStream(path, options);
    if (result !== undefined) return result;
  }
  return lazyInternalStreams().createWriteStream(path, options);
}

function unwatchFile(
  filename: string | Buffer | URL,
  listener?: WatchFileListener,
) {
  const h = vfsState.handlers;
  if (h !== null && h.unwatchFile?.(filename, listener)) return;
  const watchPath = resolve(getValidatedPathToString(filename));
  const watcher = MapPrototypeGet(statWatchers, watchPath);

  if (!watcher) {
    return;
  }

  if (typeof listener === "function") {
    const beforeListenerCount = watcher.listenerCount("change");
    watcher.removeListener("change", listener);
    if (watcher.listenerCount("change") < beforeListenerCount) {
      watcher[kFSStatWatcherAddOrCleanRef]("clean");
    }
  } else {
    watcher.removeAllListeners("change");
    watcher[kFSStatWatcherAddOrCleanRef]("cleanAll");
  }

  if (watcher.listenerCount("change") === 0) {
    watcher.stop();
    MapPrototypeDelete(statWatchers, watchPath);
  }
}

const statWatchers = new SafeMap<string, StatWatcher>();

const kFSStatWatcherStart = SymbolFor("kFSStatWatcherStart");
const kFSStatWatcherAddOrCleanRef = SymbolFor("kFSStatWatcherAddOrCleanRef");

class StatWatcher extends EventEmitter {
  #bigint: boolean;
  #refCount = 0;
  #abortController = new AbortController();
  #refed = true;
  // The current in-flight interval timer, ref'd / unref'd when ref()/unref()
  // is called between polls so the process can exit while nothing is changing.
  #timer: Timeout | null = null;

  // Node's STATWATCHER resource, reported while a hook is enabled.
  #asyncId: number | undefined;
  #triggerAsyncId = 0;

  constructor(bigint: boolean) {
    super();
    this.#bigint = bigint;
  }
  // A change is a native callback of the watcher (MakeCallback).
  #emitChange(curr: unknown, prev: unknown) {
    const asyncId = this.#asyncId;
    if (asyncId === undefined) {
      this.emit("change", curr, prev);
      return;
    }
    const hooks = lazyAsyncHooks();
    const prior = hooks.enterNativeCallback(
      undefined,
      asyncId,
      this.#triggerAsyncId,
      this,
    );
    let threw = true;
    try {
      this.emit("change", curr, prev);
      threw = false;
    } finally {
      hooks.exitNativeCallback(prior, asyncId, threw);
    }
  }
  [kFSStatWatcherStart](
    filename: string,
    persistent: boolean,
    interval: number,
  ) {
    const hooks = lazyAsyncHooks();
    if (hooks.enabledHooksExist()) {
      this.#asyncId = hooks.newAsyncId();
      this.#triggerAsyncId = hooks.getDefaultTriggerAsyncId();
      hooks.emitInit(
        this.#asyncId,
        "STATWATCHER",
        this.#triggerAsyncId,
        this,
      );
    }
    if (persistent) {
      this.#refCount++;
    } else {
      // Node's StatWatcher start: `if (!persistent) this.unref()`, so the
      // polling timer does not keep the process alive.
      this.unref();
    }

    const bigint = this.#bigint;
    (async () => {
      // after watchFile has added its listener (it does once start returns),
      // as an asynchronous first stat was
      await PromiseResolve();
      if (this.#abortController.signal.aborted) return;
      let prev = statForPoll(filename, bigint);

      // libuv emits an initial "change" only when the first stat fails.
      if (prev === emptyStats || prev === emptyBigIntStats) {
        this.#emitChange(prev, prev);
      }

      try {
        while (true) {
          await this.#sleep(interval);
          const curr = statForPoll(filename, bigint);
          if (statsChanged(prev, curr)) {
            this.#emitChange(curr, prev);
            prev = curr;
          }
        }
      } catch (e) {
        if (
          ObjectPrototypeIsPrototypeOf(DOMException.prototype, e) &&
          e.name === "AbortError"
        ) {
          return;
        }
        this.emit("error", e);
      }
    })();
  }
  #sleep(ms: number): Promise<void> {
    return new Promise((resolve, reject) => {
      const signal = this.#abortController.signal;
      if (signal.aborted) {
        reject(signal.reason);
        return;
      }
      const abort = () => {
        clearTimeout(timer);
        this.#timer = null;
        reject(signal.reason);
      };
      const done = () => {
        signal.removeEventListener("abort", abort);
        this.#timer = null;
        resolve();
      };
      const timer = setTimeout(done, ms);
      if (!this.#refed) {
        timer.unref();
      }
      this.#timer = timer;
      signal.addEventListener("abort", abort, { once: true });
    });
  }
  [kFSStatWatcherAddOrCleanRef](addOrClean: "add" | "clean" | "cleanAll") {
    if (addOrClean === "add") {
      this.#refCount++;
    } else if (addOrClean === "clean") {
      this.#refCount--;
    } else {
      this.#refCount = 0;
    }
  }
  stop() {
    if (this.#abortController.signal.aborted) {
      return;
    }
    this.#abortController.abort();
    if (this.#asyncId !== undefined) {
      lazyAsyncHooks().emitDestroy(this.#asyncId);
      this.#asyncId = undefined;
    }
    // Match Node: stop fires asynchronously so listeners removed
    // synchronously after stop() are not called (see
    // StatWatcher.prototype.stop in lib/internal/fs/watchers.js).
    lazyProcess().default.nextTick(() => this.emit("stop"));
  }
  // Node's ref/unref toggle whether the StatWatcher's internal handle keeps
  // the event loop alive (see lib/internal/fs/watchers.js). In Deno the
  // handle is the interval Timeout used between poll iterations, so we
  // ref/unref that.
  ref() {
    this.#refed = true;
    this.#timer?.ref();
    return this;
  }
  unref() {
    this.#refed = false;
    this.#timer?.unref();
    return this;
  }
}

const kFSWatcherEmitChange = Symbol("kFSWatcherEmitChange");
const kFSWatchStart = SymbolFor("kFSWatchStart");

class FSEvent {
  #closer: () => void;
  #watcher: () => Deno.FsWatcher | undefined;
  #closed = false;
  onchange?: (status: number, eventType: string, filename: string) => void;

  constructor(
    closer: () => void,
    getter: () => Deno.FsWatcher | undefined,
  ) {
    this.#closer = closer;
    this.#watcher = getter;
  }

  close() {
    if (this.#closed) return;
    this.#closed = true;
    this.#closer();
  }

  ref() {
    this.#watcher()?.ref();
  }

  unref() {
    this.#watcher()?.unref();
  }
}

class FSWatcher extends EventEmitter {
  #closed = false;
  _handle: FSEvent | null;

  // Node's FSEVENTWRAP, reported while a hook is enabled.
  #asyncId: number | undefined;
  #triggerAsyncId = 0;

  constructor(
    closer: () => void,
    getter: () => Deno.FsWatcher | undefined,
  ) {
    super();
    this._handle = new FSEvent(closer, getter);
    this._handle.onchange = (
      status: number,
      eventType: string,
      filename: string,
    ) => {
      if (status < 0) {
        if (this._handle !== null) {
          this._handle.close();
          this._handle = null;
        }
        const error: any = uvException({
          errno: status,
          syscall: "watch",
          path: filename,
        });
        error.filename = filename;
        this.emit("error", error);
      } else {
        this.emit("change", eventType, filename);
      }
    };
    const hooks = lazyAsyncHooks();
    if (hooks.enabledHooksExist()) {
      this.#asyncId = hooks.newAsyncId();
      this.#triggerAsyncId = hooks.getDefaultTriggerAsyncId();
      hooks.emitInit(this.#asyncId, "FSEVENTWRAP", this.#triggerAsyncId, this);
    }
  }
  [kFSWatchStart]() {
    assert(
      ObjectPrototypeIsPrototypeOf(FSEvent.prototype, this._handle),
      "handle must be a FSEvent",
    );
  }
  // A change is a native callback of the watcher handle (MakeCallback).
  [kFSWatcherEmitChange](eventType: string, filename: unknown) {
    const asyncId = this.#asyncId;
    if (asyncId === undefined) {
      this.emit("change", eventType, filename);
      return;
    }
    const hooks = lazyAsyncHooks();
    const prior = hooks.enterNativeCallback(
      undefined,
      asyncId,
      this.#triggerAsyncId,
      this,
    );
    let threw = true;
    try {
      this.emit("change", eventType, filename);
      threw = false;
    } finally {
      hooks.exitNativeCallback(prior, asyncId, threw);
    }
  }
  close() {
    if (this._handle === null) {
      return;
    }
    assert(
      ObjectPrototypeIsPrototypeOf(FSEvent.prototype, this._handle),
      "handle must be a FSEvent",
    );
    if (this.#closed) {
      return;
    }
    this.#closed = true;
    const handle = this._handle;
    this._handle = null;
    handle.close();
    this.emit("close");
    if (this.#asyncId !== undefined) {
      lazyAsyncHooks().emitDestroy(this.#asyncId);
    }
  }
  ref() {
    if (this._handle) this._handle.ref();
    return this;
  }
  unref() {
    if (this._handle) this._handle.unref();
    return this;
  }
}

type NodeFsEventType = "rename" | "change";

function convertDenoFsEventToNodeFsEvent(
  kind: Deno.FsEvent["kind"],
): NodeFsEventType {
  if (kind === "create" || kind === "remove") {
    return "rename";
  } else if (kind === "rename") {
    return "rename";
  } else {
    return "change";
  }
}

// Match Node: the public `fs.Stats` export is deprecated (DEP0180).
// Internal call sites use the un-deprecated `Stats` directly (see
// emptyStats above). See lib/internal/fs/utils.js `Stats: deprecate(...)`.
const DeprecatedStats = deprecate(
  Stats,
  "fs.Stats constructor is deprecated.",
  "DEP0180",
);

const fsExports = {
  // For tests
  _toUnixTimestamp,
  access,
  accessSync,
  appendFile,
  appendFileSync,
  BigIntStats,
  CFISBIS,
  chmod,
  chmodSync,
  chown,
  chownSync,
  close,
  closeSync,
  constants,
  convertFileInfoToBigIntStats,
  convertFileInfoToStats,
  copyFile,
  copyFileSync,
  cp,
  cpSync,
  get createReadStream() {
    return _createReadStream ?? (_createReadStream = createReadStream);
  },
  set createReadStream(v) {
    _createReadStream = v;
  },
  get createWriteStream() {
    return _createWriteStream ?? (_createWriteStream = createWriteStream);
  },
  set createWriteStream(v) {
    _createWriteStream = v;
  },
  Dir,
  Dirent,
  exists,
  existsSync,
  fchmod,
  fchmodSync,
  fchown,
  fchownSync,
  fdatasync,
  fdatasyncSync,
  fstat,
  fstatSync,
  fsync,
  fsyncSync,
  ftruncate,
  ftruncateSync,
  futimes,
  futimesSync,
  glob,
  globSync,
  lchmod,
  lchmodSync,
  lchown,
  lchownSync,
  link,
  linkSync,
  lstat,
  lstatSync,
  lutimes,
  lutimesSync,
  mkdir,
  mkdirSync,
  mkdtemp,
  mkdtempDisposableSync,
  mkdtempSync,
  mkstemp,
  mkstempSync,
  open,
  openAsBlob,
  openAsBlobSync,
  opendir,
  opendirSync,
  openSync,
  get promises() {
    return _promises ?? (_promises = lazyInternalPromises().default);
  },
  set promises(v) {
    _promises = v;
  },
  read,
  readdir,
  readdirSync,
  readFile,
  readFilePromise,
  readFileSync,
  readlink,
  readlinkPromise,
  readlinkSync,
  get ReadStream() {
    return _ReadStream ?? (_ReadStream = lazyInternalStreams().ReadStream);
  },
  set ReadStream(v) {
    _ReadStream = v;
  },
  readSync,
  readv,
  readvPromise,
  readvSync,
  realpath,
  realpathSync,
  rename,
  renameSync,
  rm,
  rmdir,
  rmdirSync,
  rmSync,
  stat,
  Stats: DeprecatedStats,
  statfs,
  statfsSync,
  statSync,
  symlink,
  symlinkSync,
  SyncWriteStream,
  truncate,
  truncateSync,
  unlink,
  unlinkSync,
  unwatchFile,
  get Utf8Stream() {
    return lazyUtf8Stream().default;
  },
  utimes,
  utimesSync,
  watch,
  watchFile,
  watchPromise,
  write,
  writeFile,
  writeFileSync,
  get WriteStream() {
    return _WriteStream ?? (_WriteStream = lazyInternalStreams().WriteStream);
  },
  set WriteStream(v) {
    _WriteStream = v;
  },
  writeSync,
  writev,
  writevSync,
};
const fsBinding: Record<string, any> = core.createLazyLoader(
  "ext:deno_node/internal_binding/mod.ts",
)().getBinding("fs");

const kSetCancel = Symbol("kSetCancel");
const kIsCancelled = Symbol("kIsCancelled");

class FSReqCallback {
  bigint: boolean;
  oncomplete: ((err: Error | null, ...args: any[]) => void) | null = null;
  #cancelFn: (() => void) | null = null;
  #cancelled = false;

  constructor(bigint = false) {
    this.bigint = Boolean(bigint);
  }

  cancel() {
    if (this.#cancelled) return;
    this.#cancelled = true;
    const fn = this.#cancelFn;
    this.#cancelFn = null;
    if (fn !== null) fn();
  }

  [kSetCancel](fn: (() => void) | null) {
    this.#cancelFn = fn;
  }

  get [kIsCancelled]() {
    return this.#cancelled;
  }
}

function direntToUvType(d: Dirent): number {
  if (d.isFile()) return fsConstants.UV_DIRENT_FILE;
  if (d.isDirectory()) return fsConstants.UV_DIRENT_DIR;
  if (d.isSymbolicLink()) return fsConstants.UV_DIRENT_LINK;
  if (d.isFIFO()) return fsConstants.UV_DIRENT_FIFO;
  if (d.isSocket()) return fsConstants.UV_DIRENT_SOCKET;
  if (d.isCharacterDevice()) return fsConstants.UV_DIRENT_CHAR;
  if (d.isBlockDevice()) return fsConstants.UV_DIRENT_BLOCK;
  return fsConstants.UV_DIRENT_UNKNOWN;
}

function defaultBindingReaddir(
  path: string,
  encoding: string | undefined,
  types: boolean,
  req?: any,
  ctx?: any,
) {
  if (req) {
    readdirImpl(
      path,
      { encoding: encoding ?? "utf8", withFileTypes: Boolean(types) },
      (err: Error | null, entries: any) => {
        if (err) {
          req.oncomplete(err);
          return;
        }
        if (types) {
          const names: any[] = [];
          const typeArr: number[] = [];
          for (let i = 0; i < entries.length; i++) {
            ArrayPrototypePush(names, entries[i].name);
            ArrayPrototypePush(typeArr, direntToUvType(entries[i]));
          }
          req.oncomplete(null, [names, typeArr]);
        } else {
          req.oncomplete(null, entries);
        }
      },
    );
    return;
  }
  try {
    const entries = readdirSyncImpl(path, {
      encoding: encoding ?? "utf8",
      withFileTypes: Boolean(types),
    });
    if (types) {
      const names: any[] = [];
      const typeArr: number[] = [];
      for (let i = 0; i < entries.length; i++) {
        ArrayPrototypePush(names, entries[i].name);
        ArrayPrototypePush(typeArr, direntToUvType(entries[i]));
      }
      return [names, typeArr];
    }
    return entries;
  } catch (err) {
    if (ctx) {
      ctx.error = err;
      return;
    }
    throw err;
  }
}

const fileHandleGcRegistry = new SafeFinalizationRegistry(
  (info: { fd: number; path: string }) => {
    try {
      op_node_fs_close(info.fd);
    } catch { /* ignore */ }
    const err = new Error(
      "A FileHandle object was closed during garbage collection. " +
        "This used to be allowed with a deprecation warning but is now " +
        "considered an error. Please close FileHandle objects explicitly. " +
        `(fd=${info.fd}, path=${info.path})`,
    );
    (err as any).code = "ERR_INVALID_STATE";
    lazyProcess().default.nextTick(() => {
      throw err;
    });
  },
);

function bindingOpenFileHandle(
  path: string | Buffer | URL,
  flags: number,
  mode: number,
  _req?: any,
  ctx?: any,
) {
  const pathStr = getValidatedPathToString(path);
  let fd: number;
  try {
    fd = op_node_open_sync(pathStr, flags, mode);
  } catch (err) {
    const nodeErr = denoErrorToNodeError(err as Error, {
      syscall: "open",
      path: pathStr,
    }) as NodeJS.ErrnoException;
    if (ctx) {
      ctx.errno = nodeErr.errno;
      ctx.code = nodeErr.code;
      ctx.syscall = "open";
      ctx.path = pathStr;
      return;
    }
    throw nodeErr;
  }
  const BindingFileHandle = fsBinding.FileHandle;
  const handle = new BindingFileHandle(fd);
  handle.close = () => {
    FinalizationRegistryPrototypeUnregister(fileHandleGcRegistry, handle);
    op_node_fs_close(fd);
  };
  FinalizationRegistryPrototypeRegister(
    fileHandleGcRegistry,
    handle,
    { fd, path: pathStr },
    handle,
  );
  return handle;
}

function bindingStat(
  path: string | Buffer | URL,
  bigint: boolean,
  req?: any,
  throwIfNoEntry = true,
) {
  const pathStr = getValidatedPathToString(path);
  if (req && typeof req === "object") {
    const timer = lazyTimers().default.setImmediate(() => {
      if (typeof req[kSetCancel] === "function") req[kSetCancel](null);
      if (req[kIsCancelled]) return;
      stat(
        pathStr,
        { bigint: Boolean(bigint), throwIfNoEntry } as any,
        (err: Error | null, stats: any) => {
          if (req[kIsCancelled]) return;
          req.oncomplete?.(err, stats);
        },
      );
    });
    if (typeof req[kSetCancel] === "function") {
      req[kSetCancel](() => {
        lazyTimers().default.clearImmediate(timer);
        const err = uvException({
          errno: MapPrototypeGet(codeMap, "ECANCELED")!,
          syscall: "stat",
          path: pathStr,
        });
        lazyProcess().default.nextTick(() => {
          req.oncomplete?.(err);
        });
      });
    }
    return;
  }
  return statSync(pathStr, { bigint: Boolean(bigint), throwIfNoEntry } as any);
}

function bindingFstat(
  fd: number,
  bigint: boolean,
  req?: any,
) {
  const buildFields = (stat: any) => {
    const mode = (stat.mode ?? 0) | (stat.isFile ? fsConstants.S_IFREG : 0);
    if (bigint) {
      const fields = new BigInt64Array(18);
      fields[0] = BigInt(stat.dev ?? 0);
      fields[1] = BigInt(mode);
      fields[2] = BigInt(stat.nlink ?? 0);
      fields[3] = BigInt(stat.uid ?? 0);
      fields[4] = BigInt(stat.gid ?? 0);
      fields[5] = BigInt(stat.rdev ?? 0);
      fields[6] = BigInt(stat.blksize ?? 0);
      fields[7] = BigInt(stat.ino ?? 0);
      fields[8] = BigInt(stat.size ?? 0);
      fields[9] = BigInt(stat.blocks ?? 0);
      return fields;
    }
    const fields = new Float64Array(18);
    fields[0] = stat.dev ?? 0;
    fields[1] = mode;
    fields[2] = stat.nlink ?? 0;
    fields[3] = stat.uid ?? 0;
    fields[4] = stat.gid ?? 0;
    fields[5] = stat.rdev ?? 0;
    fields[6] = stat.blksize ?? 0;
    fields[7] = stat.ino ?? 0;
    fields[8] = stat.size ?? 0;
    fields[9] = stat.blocks ?? 0;
    return fields;
  };
  if (req && typeof req === "object" && typeof req.oncomplete === "function") {
    PromisePrototypeThen(
      op_node_fs_fstat(fd),
      (stat: any) => req.oncomplete(null, buildFields(stat)),
      (err: Error) =>
        req.oncomplete(denoErrorToNodeError(err, { syscall: "fstat" })),
    );
    return;
  }
  return buildFields(op_node_fs_fstat_sync(fd));
}

fsBinding.FSReqCallback = FSReqCallback;
fsBinding.readdir = defaultBindingReaddir;
fsBinding.openFileHandle = bindingOpenFileHandle;
fsBinding.stat = bindingStat;
fsBinding.fstat = bindingFstat;

// `writeFile`/`writeFileSync` call `fsExports.fsync`/`fsyncSync` (rather than
// the local bindings) so the `flush` option honors monkey-patches/mocks made
// on the `node:fs` namespace, matching Node's `lib/fs.js`.
return fsExports;
})();
