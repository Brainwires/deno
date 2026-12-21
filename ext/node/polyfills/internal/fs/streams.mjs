// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

import { core, primordials } from "ext:core/mod.js";
const {
  Array,
  Error,
  FunctionPrototypeBind,
  FunctionPrototypeCall,
  MathMin,
  NumberPOSITIVE_INFINITY,
  ObjectDefineProperty,
  ObjectPrototypeHasOwnProperty,
  ObjectPrototypeIsPrototypeOf,
  ObjectSetPrototypeOf,
  PromisePrototypeThen,
  Promise,
  ReflectApply,
  StringPrototypeToString,
  Symbol,
} = primordials;
const {
  ERR_FEATURE_UNAVAILABLE_ON_PLATFORM,
  ERR_INCOMPATIBLE_OPTION_PAIR,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_THIS,
  ERR_METHOD_NOT_IMPLEMENTED,
  ERR_MISSING_OPTION,
  ERR_OUT_OF_RANGE,
  ERR_STREAM_DESTROYED,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { getUserDefaultHighWaterMark } = core.loadExtScript(
  "ext:deno_node/internal/streams/state.js",
);
const { kEmptyObject } = core.loadExtScript("ext:deno_node/internal/util.mjs");
const { deprecate } = core.loadExtScript("ext:deno_node/util.ts");
const {
  validateBoolean,
  validateFunction,
  validateInteger,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { errorOrDestroy } = core.loadExtScript(
  "ext:deno_node/internal/streams/destroy.js",
);
// Resolve the CJS `node:fs` exports object (fs.ts) rather than the ESM
// namespace (fs_esm.ts, whose `export const fsync = mod.fsync` bindings are a
// static snapshot). This mirrors Node's `const fs = require('fs')` and ensures
// monkey-patches/mocks on the `node:fs` namespace (e.g. the `flush` option's
// fsync) are observed. `loadExtScript` caches, so repeat calls are cheap; all
// call sites invoke `lazyFs()` at runtime, never at module-eval time.
const lazyFs = () => core.loadExtScript("ext:deno_node/fs.ts");
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
import {
  copyObject,
  getOptions,
  getValidatedFd,
  validatePath,
} from "ext:deno_node/internal/fs/utils.mjs";
const lazyStream = core.createLazyLoader("node:stream");
const { toPathIfFileURL } = core.loadExtScript(
  "ext:deno_node/internal/url.ts",
);
const { nextTick } = core.loadExtScript("ext:deno_node/_next_tick.ts");
import { FileHandle, kRef, kUnref } from "ext:deno_node/internal/fs/handle.ts";

const kIoDone = Symbol("kIoDone");
const kIsPerformingIO = Symbol("kIsPerformingIO");
const kFs = Symbol("kFs");
const kHandle = Symbol("kHandle");

function _construct(callback) {
  // deno-lint-ignore no-this-alias
  const stream = this;
  if (typeof stream.fd === "number") {
    callback();
    return;
  }

  if (stream.open !== openWriteFs && stream.open !== openReadFs) {
    // Backwards compat for monkey patching open().
    const orgEmit = stream.emit;
    stream.emit = function (...args) {
      if (args[0] === "open") {
        this.emit = orgEmit;
        callback();
        ReflectApply(orgEmit, this, args);
      } else if (args[0] === "error") {
        this.emit = orgEmit;
        callback(args[1]);
      } else {
        ReflectApply(orgEmit, this, args);
      }
    };
    stream.open();
  } else {
    const streamPath = Buffer.isBuffer(stream.path)
      // deno-lint-ignore deno-internal/prefer-primordials -- uses `toString` method from `node:buffer`
      ? stream.path.toString()
      : StringPrototypeToString(stream.path);
    stream[kFs].open(
      streamPath,
      stream.flags,
      stream.mode,
      (er, fd) => {
        if (er) {
          callback(er);
        } else {
          stream.fd = fd;
          callback();
          stream.emit("open", stream.fd);
          stream.emit("ready");
        }
      },
    );
  }
}
/**
 * @param {import("node:fs/promises").FileHandle} handle
 */
const FileHandleOperations = (handle) => {
  return {
    open: (_path, _flags, _mode, _cb) => {
      throw new ERR_METHOD_NOT_IMPLEMENTED("open()");
    },
    close: (_fd, cb) => {
      handle[kUnref]();
      PromisePrototypeThen(handle.close(), () => cb(), cb);
    },
    fsync: (_fd, cb) => {
      PromisePrototypeThen(handle.sync(), () => cb(), cb);
    },
    read: (_fd, buf, offset, length, pos, cb) => {
      PromisePrototypeThen(
        handle.read(buf, offset, length, pos),
        // deno-lint-ignore deno-internal/prefer-primordials
        (r) => cb(null, r.bytesRead, r.buffer),
        (err) => cb(err, 0, buf),
      );
    },
    write: (_fd, buf, offset, length, pos, cb) => {
      PromisePrototypeThen(
        handle.write(buf, offset, length, pos),
        // deno-lint-ignore deno-internal/prefer-primordials
        (r) => cb(null, r.bytesWritten, r.buffer),
        (err) => cb(err, 0, buf),
      );
    },
    writev: (_fd, buffers, pos, cb) => {
      PromisePrototypeThen(
        handle.writev(buffers, pos),
        (r) => cb(null, r.bytesWritten, r.buffers),
        (err) => cb(err, 0, buffers),
      );
    },
  };
};

function close(stream, err, cb) {
  if (stream.fd === null || stream.fd === undefined) {
    cb(err);
  } else if (stream.flush) {
    // The `flush` option fsyncs the descriptor before closing it.
    stream[kFs].fsync(stream.fd, (flushErr) => {
      _closeFd(stream, err || flushErr, cb);
    });
  } else {
    _closeFd(stream, err, cb);
  }
}

function _closeFd(stream, err, cb) {
  stream[kFs].close(stream.fd, (er) => {
    cb(er || err);
  });
  stream.fd = null;
}

function importFd(stream, options) {
  if (typeof options.fd === "number") {
    // When fd is a raw descriptor, we must keep our fingers crossed
    // that the descriptor won't get closed, or worse, replaced with
    // another one
    // https://github.com/nodejs/node/issues/35862
    stream[kFs] = options.fs || lazyFs();
    return options.fd;
  } else if (
    typeof options.fd === "object" &&
    ObjectPrototypeIsPrototypeOf(FileHandle.prototype, options.fd)
  ) {
    // When fd is a FileHandle we can listen for 'close' events
    if (options.fs) {
      // FileHandle is not supported with custom fs operations
      throw new ERR_METHOD_NOT_IMPLEMENTED("FileHandle with fs");
    }
    stream[kHandle] = options.fd;
    stream[kFs] = FileHandleOperations(stream[kHandle]);
    stream[kHandle][kRef]();
    options.fd.on("close", FunctionPrototypeBind(stream.close, stream));
    return options.fd.fd;
  }

  throw new ERR_INVALID_ARG_TYPE(
    "options.fd",
    ["number", "FileHandle"],
    options.fd,
  );
}

function importWindowsHandle(_stream, options) {
  if (options.windowsHandle == null) {
    throw new ERR_MISSING_OPTION("options.windowsHandle");
  }
  if (core.build.os !== "windows") {
    throw new ERR_FEATURE_UNAVAILABLE_ON_PLATFORM("windowsHandle");
  }
  if (options.fs) {
    throw new ERR_METHOD_NOT_IMPLEMENTED("windowsHandle with fs");
  }
  if (typeof options.windowsHandle !== "bigint") {
    throw new ERR_INVALID_ARG_TYPE(
      "options.windowsHandle",
      "bigint",
      options.windowsHandle,
    );
  }
  if (options.windowsHandle < 0n || options.windowsHandle >= (1n << 64n)) {
    throw new ERR_OUT_OF_RANGE(
      "options.windowsHandle",
      ">= 0n and < 2n ** 64n",
      options.windowsHandle,
    );
  }
  throw new ERR_FEATURE_UNAVAILABLE_ON_PLATFORM("windowsHandle");
}

export function ReadStream(path, options) {
  if (!(ObjectPrototypeIsPrototypeOf(ReadStream.prototype, this))) {
    return new ReadStream(path, options);
  }

  // A little bit bigger buffer and water marks by default
  options = copyObject(getOptions(options, kEmptyObject));
  if (options.highWaterMark === undefined) {
    options.highWaterMark = getUserDefaultHighWaterMark() ?? 64 * 1024;
  }

  if (options.autoDestroy === undefined) {
    options.autoDestroy = false;
  }

  if (options.fd != null && options.windowsHandle != null) {
    throw new ERR_INCOMPATIBLE_OPTION_PAIR("windowsHandle", "fd");
  } else if (options.windowsHandle != null) {
    this.fd = getValidatedFd(importWindowsHandle(this, options));
  } else if (options.fd == null) {
    this.fd = null;
    this[kFs] = options.fs || lazyFs();
    validateFunction(this[kFs].open, "options.fs.open");

    // Path will be ignored when fd is specified, so it can be falsy
    this.path = toPathIfFileURL(path);
    this.flags = options.flags === undefined ? "r" : options.flags;
    this.mode = options.mode === undefined ? 0o666 : options.mode;

    validatePath(this.path);
  } else {
    this.fd = getValidatedFd(importFd(this, options));
  }

  options.autoDestroy = options.autoClose === undefined
    ? true
    : options.autoClose;

  validateFunction(this[kFs].read, "options.fs.read");

  if (options.autoDestroy) {
    validateFunction(this[kFs].close, "options.fs.close");
  }

  this.start = options.start;
  this.end = options.end ?? NumberPOSITIVE_INFINITY;
  this.pos = undefined;
  this.bytesRead = 0;
  this[kIsPerformingIO] = false;

  if (this.start !== undefined) {
    validateInteger(this.start, "start", 0);

    this.pos = this.start;
  }

  if (this.end !== NumberPOSITIVE_INFINITY) {
    validateInteger(this.end, "end", 0);

    if (this.start !== undefined && this.start > this.end) {
      throw new ERR_OUT_OF_RANGE(
        "start",
        `<= "end" (here: ${this.end})`,
        this.start,
      );
    }
  }

  ReflectApply(lazyStream().Readable, this, [options]);
}

ObjectSetPrototypeOf(ReadStream.prototype, lazyStream().Readable.prototype);
ObjectSetPrototypeOf(ReadStream, lazyStream().Readable);

// Node's `validateThisInternalField()`: `autoClose` read off anything but a
// stream instance (`fs.WriteStream.prototype.autoClose`) is ERR_INVALID_THIS.
function validateThisInternalField(object, fieldKey, className) {
  if (
    typeof object !== "object" || object === null ||
    !ObjectPrototypeHasOwnProperty(object, fieldKey)
  ) {
    throw new ERR_INVALID_THIS(className);
  }
}

ObjectDefineProperty(ReadStream.prototype, "autoClose", {
  __proto__: null,
  get() {
    validateThisInternalField(this, kFs, "ReadStream");
    return this._readableState.autoDestroy;
  },
  set(val) {
    validateThisInternalField(this, kFs, "ReadStream");
    this._readableState.autoDestroy = val;
  },
});

const openReadFs = deprecate(
  function () {
    // Noop.
  },
  "ReadStream.prototype.open() is deprecated",
  "DEP0135",
);
ReadStream.prototype.open = openReadFs;

ReadStream.prototype._construct = _construct;

ReadStream.prototype._read = async function (n) {
  if (n === 0) {
    n = 64 * 1024;
  }

  n = this.pos !== undefined
    ? MathMin(this.end - this.pos + 1, n)
    : MathMin(this.end - this.bytesRead + 1, n);

  if (n <= 0) {
    // Ignore lint. The `push` method is inherited from the `stream.Readable` class.
    // deno-lint-ignore deno-internal/prefer-primordials
    this.push(null);
    return;
  }

  const buf = Buffer.allocUnsafeSlow(n);

  let error = null;
  let bytesRead = null;
  let buffer = undefined;

  this[kIsPerformingIO] = true;

  await new Promise((resolve) => {
    try {
      this[kFs]
        .read(
          this.fd,
          buf,
          0,
          n,
          this.pos ?? null,
          (_er, _bytesRead, _buf) => {
            error = _er;
            bytesRead = _bytesRead;
            buffer = _buf;
            return resolve(true);
          },
        );
    } catch (err) {
      // `read` threw instead of calling back (an argument it refuses, an
      // `fs` option whose `read` throws). Node.js's `_read` is synchronous,
      // so `Readable.read()` catches the throw and makes it the stream's
      // error; thrown out of this promise's executor it rejected the promise
      // this async `_read` returns, which nothing handles. No I/O is in
      // flight, so the stream is free to close its descriptor.
      error = err;
      resolve(true);
    }
  });

  this[kIsPerformingIO] = false;

  // Tell ._destroy() that it's safe to close the fd now.
  if (this.destroyed) {
    this.emit(kIoDone, error);
    return;
  }

  if (error) {
    errorOrDestroy(this, error);
  } else if (
    typeof bytesRead === "number" &&
    bytesRead > 0
  ) {
    if (this.pos !== undefined) {
      this.pos += bytesRead;
    }

    this.bytesRead += bytesRead;

    if (bytesRead !== buffer.length) {
      // Slow path. Shrink to fit.
      // Copy instead of slice so that we don't retain
      // large backing buffer for small reads.
      const dst = Buffer.allocUnsafeSlow(bytesRead);
      buffer.copy(dst, 0, 0, bytesRead);
      buffer = dst;
    }

    // Ignore lint. The `push` method is inherited from the `stream.Readable` class.
    // deno-lint-ignore deno-internal/prefer-primordials
    this.push(buffer);
  } else {
    // Ignore lint. The `push` method is inherited from the `stream.Readable` class.
    // deno-lint-ignore deno-internal/prefer-primordials
    this.push(null);
  }
};

ReadStream.prototype._destroy = function (err, cb) {
  // Usually for async IO it is safe to close a file descriptor
  // even when there are pending operations. However, due to platform
  // differences file IO is implemented using synchronous operations
  // running in a thread pool. Therefore, file descriptors are not safe
  // to close while used in a pending read or write operation. Wait for
  // any pending IO (kIsPerformingIO) to complete (kIoDone).
  if (this[kIsPerformingIO]) {
    this.once(kIoDone, (er) => close(this, err || er, cb));
  } else {
    close(this, err, cb);
  }
};

ReadStream.prototype.close = function (cb) {
  if (typeof cb === "function") lazyStream().finished(this, cb);
  this.destroy();
};

ObjectDefineProperty(ReadStream.prototype, "pending", {
  __proto__: null,
  get() {
    return this.fd === null;
  },
  configurable: true,
});

export function WriteStream(path, options) {
  if (!(ObjectPrototypeIsPrototypeOf(WriteStream.prototype, this))) {
    return new WriteStream(path, options);
  }

  options = copyObject(getOptions(options, kEmptyObject));

  // Only buffers are supported.
  options.decodeStrings = true;

  if (options.fd != null && options.windowsHandle != null) {
    throw new ERR_INCOMPATIBLE_OPTION_PAIR("windowsHandle", "fd");
  } else if (options.windowsHandle != null) {
    this.fd = getValidatedFd(importWindowsHandle(this, options));
  } else if (options.fd == null) {
    this.fd = null;
    this[kFs] = options.fs || lazyFs();
    validateFunction(this[kFs].open, "options.fs.open");

    // Path will be ignored when fd is specified, so it can be falsy
    this.path = toPathIfFileURL(path);
    this.flags = options.flags === undefined ? "w" : options.flags;
    this.mode = options.mode === undefined ? 0o666 : options.mode;

    validatePath(this.path);
  } else {
    this.fd = getValidatedFd(importFd(this, options));
  }

  options.autoDestroy = options.autoClose === undefined
    ? true
    : options.autoClose;

  if (!this[kFs].write && !this[kFs].writev) {
    throw new ERR_INVALID_ARG_TYPE(
      "options.fs.write",
      "function",
      this[kFs].write,
    );
  }

  if (this[kFs].write) {
    validateFunction(this[kFs].write, "options.fs.write");
  }

  if (this[kFs].writev) {
    validateFunction(this[kFs].writev, "options.fs.writev");
  }

  if (options.autoDestroy) {
    validateFunction(this[kFs].close, "options.fs.close");
  }

  // It's enough to override either, in which case only one will be used.
  if (!this[kFs].write) {
    this._write = null;
  }
  if (!this[kFs].writev) {
    this._writev = null;
  }

  this.flush = options.flush;
  if (this.flush == null) {
    this.flush = false;
  } else {
    validateBoolean(this.flush, "options.flush");
    validateFunction(this[kFs].fsync, "options.fs.fsync");
  }

  this.start = options.start;
  this.pos = undefined;
  this.bytesWritten = 0;
  this[kIsPerformingIO] = false;

  if (this.start !== undefined) {
    validateInteger(this.start, "start", 0);

    this.pos = this.start;
  }

  ReflectApply(lazyStream().Writable, this, [options]);

  if (options.encoding) {
    this.setDefaultEncoding(options.encoding);
  }
}

ObjectSetPrototypeOf(WriteStream.prototype, lazyStream().Writable.prototype);
ObjectSetPrototypeOf(WriteStream, lazyStream().Writable);

ObjectDefineProperty(WriteStream.prototype, "autoClose", {
  __proto__: null,
  get() {
    validateThisInternalField(this, kFs, "WriteStream");
    return this._writableState.autoDestroy;
  },
  set(val) {
    validateThisInternalField(this, kFs, "WriteStream");
    this._writableState.autoDestroy = val;
  },
});

const openWriteFs = deprecate(
  function () {
    // Noop.
  },
  "WriteStream.prototype.open() is deprecated",
  "DEP0135",
);
WriteStream.prototype.open = openWriteFs;

WriteStream.prototype._construct = _construct;

function makeSystemWriteError(msg) {
  const err = new Error(msg);
  err.code = "ERR_SYSTEM_ERROR";
  return err;
}

function writeAll(data, size, pos, cb, retries = 0) {
  this[kFs].write(this.fd, data, 0, size, pos, (er, bytesWritten, buffer) => {
    // No data currently available and operation should be retried later.
    if (er?.code === "EAGAIN") {
      er = null;
      bytesWritten = 0;
    }

    if (this.destroyed || er) {
      return cb(er || new ERR_STREAM_DESTROYED("write"));
    }

    this.bytesWritten += bytesWritten;

    retries = bytesWritten ? 0 : retries + 1;
    size -= bytesWritten;
    if (pos !== undefined && pos !== null) {
      pos += bytesWritten;
    }

    // Try writing non-zero number of bytes up to 5 times.
    if (retries > 5) {
      cb(makeSystemWriteError("write failed"));
    } else if (size) {
      const buf = buffer ?? data;
      FunctionPrototypeCall(
        writeAll,
        this,
        // deno-lint-ignore deno-internal/prefer-primordials
        buf.slice(bytesWritten),
        size,
        pos,
        cb,
        retries,
      );
    } else {
      cb();
    }
  });
}

function writevAll(chunks, size, pos, cb, retries = 0) {
  this[kFs].writev(this.fd, chunks, pos, (er, bytesWritten, buffers) => {
    // No data currently available and operation should be retried later.
    if (er?.code === "EAGAIN") {
      er = null;
      bytesWritten = 0;
    }

    if (this.destroyed || er) {
      return cb(er || new ERR_STREAM_DESTROYED("writev"));
    }

    this.bytesWritten += bytesWritten;

    retries = bytesWritten ? 0 : retries + 1;
    size -= bytesWritten;
    if (pos !== undefined && pos !== null) {
      pos += bytesWritten;
    }

    // Try writing non-zero number of bytes up to 5 times.
    if (retries > 5) {
      cb(makeSystemWriteError("writev failed"));
    } else if (size) {
      const bufs = buffers ?? chunks;
      FunctionPrototypeCall(
        writevAll,
        this,
        // deno-lint-ignore deno-internal/prefer-primordials
        [Buffer.concat(bufs).slice(bytesWritten)],
        size,
        pos,
        cb,
        retries,
      );
    } else {
      cb();
    }
  });
}

WriteStream.prototype._write = function (data, _encoding, cb) {
  this[kIsPerformingIO] = true;
  FunctionPrototypeCall(writeAll, this, data, data.length, this.pos, (er) => {
    this[kIsPerformingIO] = false;
    if (this.destroyed) {
      // Tell ._destroy() that it's safe to close the fd now.
      cb(er);
      return this.emit(kIoDone, er);
    }

    cb(er);
  });

  if (this.pos !== undefined) {
    this.pos += data.length;
  }
};

WriteStream.prototype._writev = function (data, cb) {
  const len = data.length;
  const chunks = new Array(len);
  let size = 0;

  for (let i = 0; i < len; i++) {
    const chunk = data[i].chunk;

    chunks[i] = chunk;
    size += chunk.length;
  }

  this[kIsPerformingIO] = true;
  FunctionPrototypeCall(writevAll, this, chunks, size, this.pos, (er) => {
    this[kIsPerformingIO] = false;
    if (this.destroyed) {
      // Tell ._destroy() that it's safe to close the fd now.
      cb(er);
      return this.emit(kIoDone, er);
    }

    cb(er);
  });

  if (this.pos !== undefined) {
    this.pos += size;
  }
};

WriteStream.prototype._destroy = function (err, cb) {
  // Usually for async IO it is safe to close a file descriptor
  // even when there are pending operations. However, due to platform
  // differences file IO is implemented using synchronous operations
  // running in a thread pool. Therefore, file descriptors are not safe
  // to close while used in a pending read or write operation. Wait for
  // any pending IO (kIsPerformingIO) to complete (kIoDone).
  if (this[kIsPerformingIO]) {
    this.once(kIoDone, (er) => close(this, err || er, cb));
  } else {
    close(this, err, cb);
  }
};

WriteStream.prototype.close = function (cb) {
  if (cb) {
    if (this.closed) {
      nextTick(cb);
      return;
    }
    this.on("close", cb);
  }

  // If we are not autoClosing, we should call
  // destroy on 'finish'.
  if (!this.autoClose) {
    this.on("finish", this.destroy);
  }

  // We use end() instead of destroy() because of
  // https://github.com/nodejs/node/issues/2006
  this.end();
};

// There is no shutdown() for files.
WriteStream.prototype.destroySoon = WriteStream.prototype.end;

ObjectDefineProperty(WriteStream.prototype, "pending", {
  __proto__: null,
  get() {
    return this.fd === null;
  },
  configurable: true,
});

export function createReadStream(path, options) {
  return new ReadStream(path, options);
}

export function createWriteStream(path, options) {
  return new WriteStream(path, options);
}
