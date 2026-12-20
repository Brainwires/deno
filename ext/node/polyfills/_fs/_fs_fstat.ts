// Copyright 2018-2026 the Deno authors. MIT license.

(function () {
const { core, primordials } = __bootstrap;
const { op_node_fs_fstat, op_node_fs_fstat_sync } = core.ops;

const {
  BigInt,
  Date,
  Error,
  Promise,
  PromisePrototypeThen,
} = primordials;

const lazyStatUtils = core.createLazyLoader(
  "ext:deno_node/internal/fs/stat_utils.ts",
);
const lazyFsUtils = core.createLazyLoader(
  "ext:deno_node/internal/fs/utils.mjs",
);
// deno-lint-ignore no-explicit-any
let fsCommon: any;
const lazyFsCommon = () =>
  fsCommon ??= core.loadExtScript("ext:deno_node/_fs/_fs_common.ts");
const { AbortError, denoErrorToNodeError } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const { validateAbortSignal } = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);

function nodeFsStatToFileInfo(stat) {
  return {
    isFile: stat.isFile,
    isDirectory: stat.isDirectory,
    isSymlink: stat.isSymlink,
    size: stat.size,
    mtime: stat.mtimeMs != null ? new Date(stat.mtimeMs) : null,
    atime: stat.atimeMs != null ? new Date(stat.atimeMs) : null,
    birthtime: stat.birthtimeMs != null ? new Date(stat.birthtimeMs) : null,
    ctime: stat.ctimeMs != null ? new Date(stat.ctimeMs) : null,
    dev: stat.dev,
    ino: stat.ino ?? 0,
    mode: stat.mode,
    nlink: stat.nlink ?? 0,
    uid: stat.uid,
    gid: stat.gid,
    rdev: stat.rdev,
    blksize: stat.blksize,
    blocks: stat.blocks ?? 0,
    isBlockDevice: stat.isBlockDevice,
    isCharDevice: stat.isCharDevice,
    isFifo: stat.isFifo,
    isSocket: stat.isSocket,
    mtimeNs: timeNs(stat.mtimeMs, stat.mtimeSubMsNs),
    atimeNs: timeNs(stat.atimeMs, stat.atimeSubMsNs),
    birthtimeNs: timeNs(stat.birthtimeMs, stat.birthtimeSubMsNs),
    ctimeNs: timeNs(stat.ctimeMs, stat.ctimeSubMsNs),
  };
}

// denext: a time as exact nanoseconds since the Unix epoch from its whole
// milliseconds and the nanoseconds past them, or null when it is unknown.
function timeNs(ms, subMsNs) {
  if (ms == null) return null;
  return BigInt(ms) * 1000000n + BigInt(subMsNs ?? 0);
}

function fstat(
  fd,
  optionsOrCallback,
  maybeCallback,
) {
  fd = lazyFsUtils().getValidatedFd(fd);
  const callback = typeof optionsOrCallback === "function"
    ? optionsOrCallback
    : maybeCallback;
  const options = typeof optionsOrCallback === "object"
    ? optionsOrCallback
    : { bigint: false };

  if (!callback) throw new Error("No callback function supplied");
  const signal = options?.signal;
  validateAbortSignal(signal, "options.signal");
  const cb = lazyFsCommon().maybeFsReqCallback(callback);
  if (signal?.aborted) {
    cb(new AbortError(undefined, { cause: signal.reason }));
    return;
  }
  let settled = false;
  const onAbort = () => {
    if (settled) return;
    settled = true;
    cb(new AbortError(undefined, { cause: signal.reason }));
  };
  if (signal !== undefined) {
    signal.addEventListener("abort", onAbort, { once: true });
  }

  PromisePrototypeThen(
    op_node_fs_fstat(fd),
    (stat) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener("abort", onAbort);
      cb(
        null,
        lazyStatUtils().CFISBIS(nodeFsStatToFileInfo(stat), options.bigint),
      );
    },
    (err) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener("abort", onAbort);
      cb(denoErrorToNodeError(err, { syscall: "fstat" }));
    },
  );
}

function fstatSync(
  fd,
  options,
) {
  fd = lazyFsUtils().getValidatedFd(fd);
  try {
    const stat = op_node_fs_fstat_sync(fd);
    return lazyStatUtils().CFISBIS(
      nodeFsStatToFileInfo(stat),
      options?.bigint || false,
    );
  } catch (err) {
    throw denoErrorToNodeError(err, { syscall: "fstat" });
  }
}

function fstatPromise(
  fd,
  options,
) {
  return new Promise((resolve, reject) => {
    fstat(fd, options, (err, stats) => {
      if (err) reject(err);
      else resolve(stats);
    });
  });
}

return { fstat, fstatSync, fstatPromise };
})();
