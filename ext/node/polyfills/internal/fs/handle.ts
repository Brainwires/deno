// Copyright 2018-2026 the Deno authors. MIT license.

// deno-lint-ignore-file no-explicit-any no-node-globals

import { core, primordials } from "ext:core/mod.js";
const { EventEmitter } = core.loadExtScript("ext:deno_node/_events.mjs");
const lazyFs = core.createLazyLoader("node:fs");
const lazyReadline = core.createLazyLoader("node:readline");
const lazyBuffer = core.createLazyLoader("node:buffer");
import { op_node_fs_close } from "ext:core/ops";
import type {
  BinaryOptionsArgument,
  FileOptionsArgument,
  TextOptionsArgument,
} from "ext:deno_node/_fs/_fs_common.ts";
// writev loaded lazily from node:fs via lazyFs

export interface WriteVResult {
  bytesWritten: number;
  buffers: ReadonlyArray<ArrayBufferView>;
}

function writevPromise(
  fd: number,
  buffers: ArrayBufferView[],
  position?: number,
): Promise<WriteVResult> {
  return new Promise((resolve, reject) => {
    lazyFs().writev(fd, buffers, position, (err, bytesWritten, buffers) => {
      if (err) reject(err);
      else resolve({ bytesWritten, buffers });
    });
  });
}
// readvPromise loaded lazily from node:fs via lazyFs
const { fstatPromise } = core.loadExtScript("ext:deno_node/_fs/_fs_fstat.ts");
// fchown, ftruncate, futimes loaded lazily from node:fs via lazyFs
const { kEmptyObject, promisify } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);

// CreateReadStreamOptions, CreateWriteStreamOptions types from node:fs/promises
// Node's fsCall() uses internal/assert: a method called on something that
// isn't a FileHandle rejects with ERR_INTERNAL_ASSERTION.
const assert = core.loadExtScript("ext:deno_node/internal/assert.mjs");
const {
  denoErrorToNodeError,
  ERR_INVALID_STATE,
  ERR_OPERATION_FAILED,
  ERR_OUT_OF_RANGE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { readableStreamCancel } = core.loadExtScript(
  "ext:deno_web/06_streams.js",
);
const {
  validateAbortSignal,
  validateBoolean,
  validateInteger,
  validateObject,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { isDataView } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const lazyProcess = core.createLazyLoader("node:process");

// Promisified wrappers must NOT be built at module body: handle.ts is loaded
// during `fs.promises` evaluation, and calling `lazyFs()` here re-enters
// `node:fs`'s still-evaluating module body. Its `export const promises =
// mod.promises` then re-triggers `get promises` -> `lazyInternalPromises()
// .default` which is in TDZ. Build the wrappers on first call instead.
let _fchmodPromise: any;
const fchmodPromise = (
  fd: number,
  mode: string | number,
): Promise<void> => {
  _fchmodPromise ??= promisify(lazyFs().fchmod);
  return _fchmodPromise(fd, mode);
};
let _fdatasyncPromise: any;
const fdatasyncPromise = (fd: number): Promise<void> => {
  _fdatasyncPromise ??= promisify(lazyFs().fdatasync);
  return _fdatasyncPromise(fd);
};
let _fsyncPromise: any;
const fsyncPromise = (fd: number): Promise<void> => {
  _fsyncPromise ??= promisify(lazyFs().fsync);
  return _fsyncPromise(fd);
};

const {
  ArrayPrototypePush,
  DataViewPrototypeGetByteLength,
  Error,
  MathMin,
  ObjectAssign,
  ObjectPrototypeIsPrototypeOf,
  Promise,
  PromisePrototypeCatch,
  PromisePrototypeThen,
  PromiseReject,
  SafePromisePrototypeFinally,
  PromiseResolve,
  SafeArrayIterator,
  SafeSet,
  SafeSetIterator,
  Symbol,
  SymbolAsyncDispose,
  SymbolAsyncIterator,
  SymbolDispose,
  SymbolIterator,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeSubarray,
  Uint8ArrayPrototype,
} = primordials;

const kNullProto = { __proto__: null };
const kDefaultChunkSize = 131072;
const kNone = -1;
const kCloseSync = Symbol("kCloseSync");

let _iterPull: any;
let _iterUtils: any;
function lazyIterStreams() {
  _iterPull ??= core.loadExtScript(
    "ext:deno_node/internal/streams/iter/pull.js",
  );
  _iterUtils ??= core.loadExtScript(
    "ext:deno_node/internal/streams/iter/utils.js",
  );
  return { pullMod: _iterPull, utilsMod: _iterUtils };
}

function promiseWithResolvers<T = any>() {
  let resolve!: (v: T | PromiseLike<T>) => void;
  let reject!: (reason?: any) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { __proto__: null, promise, resolve, reject };
}

function getByteLength(buffer: ArrayBufferView): number {
  return isDataView(buffer)
    ? DataViewPrototypeGetByteLength(buffer)
    : TypedArrayPrototypeGetByteLength(buffer);
}

const kRefs = Symbol("kRefs");
const kClosePromise = Symbol("kClosePromise");
const kCloseResolve = Symbol("kCloseResolve");
const kCloseReject = Symbol("kCloseReject");
export const kRef = Symbol("kRef");
export const kUnref = Symbol("kUnref");
const kLocked = Symbol("kLocked");

// See `fchmodPromise` above for why these are deferred.
let _ftruncatePromise: any;
const ftruncatePromise = (...args: any[]) => {
  _ftruncatePromise ??= promisify(lazyFs().ftruncate);
  return _ftruncatePromise(...new SafeArrayIterator(args));
};
let _fchownPromise: any;
const fchownPromise = (...args: any[]) => {
  _fchownPromise ??= promisify(lazyFs().fchown);
  return _fchownPromise(...new SafeArrayIterator(args));
};
let _futimesPromise: any;
const futimesPromise = (...args: any[]) => {
  _futimesPromise ??= promisify(lazyFs().futimes);
  return _futimesPromise(...new SafeArrayIterator(args));
};

interface WriteResult {
  bytesWritten: number;
  buffer: Buffer | string;
}

interface ReadResult {
  bytesRead: number;
  buffer: Buffer;
}

export class FileHandle extends EventEmitter {
  #rid: number;
  [kRefs]: number;
  [kClosePromise]?: Promise<void> | null;
  [kCloseResolve]?: () => void;
  [kCloseReject]?: (err: Error) => void;
  [kLocked]: boolean;

  constructor(rid: number | { fd: number }) {
    super();
    this.#rid = typeof rid === "object" && rid !== null ? rid.fd : rid;

    this[kRefs] = 1;
    this[kClosePromise] = null;
    this[kLocked] = false;
  }

  get fd() {
    return this.#rid;
  }

  read(
    buffer: ArrayBufferView,
    offset?: number,
    length?: number,
    position?: number | null,
  ): Promise<ReadResult>;
  read(
    buffer: ArrayBufferView,
    options?: any,
  ): Promise<ReadResult>;
  read(options?: any): Promise<ReadResult>;
  read(
    bufferOrOpt?: ArrayBufferView | any,
    offsetOrOpt?: number | any,
    length?: number,
    position?: number | null,
  ): Promise<ReadResult> {
    // Normalize arguments to mirror Node's lib/internal/fs/promises.js
    // FileHandle.read: when length/position are nullish in any of the three
    // overload shapes, fall back to buffer-relative defaults rather than
    // letting them reach fs.read() as `undefined`/`null` and get coerced
    // to 0.
    let buf: ArrayBufferView;
    let offset: number;
    if (ObjectPrototypeIsPrototypeOf(Uint8ArrayPrototype, bufferOrOpt)) {
      buf = bufferOrOpt as ArrayBufferView;
      if (offsetOrOpt == null || typeof offsetOrOpt === "object") {
        // fileHandle.read(buffer, options)
        const opts = (offsetOrOpt ?? {}) as {
          offset?: number;
          length?: number;
          position?: number | null;
        };
        offset = opts.offset ?? 0;
        length = opts.length ?? getByteLength(buf) - offset;
        position = opts.position ?? null;
      } else {
        // fileHandle.read(buffer, offset, length, position)
        offset = offsetOrOpt as number;
        if (length == null) length = getByteLength(buf) - offset;
        if (position == null) position = null;
      }
    } else {
      // fileHandle.read(options): Node's validateObject(options, 'options',
      // kValidateObjectAllowNullable) rejects anything else (a number, an
      // array) with ERR_INVALID_ARG_TYPE.
      if (bufferOrOpt !== undefined) {
        try {
          validateObject(bufferOrOpt, "options", { nullable: true });
        } catch (err) {
          return PromiseReject(err);
        }
      }
      const opts = (bufferOrOpt ?? {}) as {
        buffer?: ArrayBufferView;
        offset?: number;
        length?: number;
        position?: number | null;
      };
      // `opts` is a plain options object; `.buffer` is a normal property,
      // not the TypedArray `.buffer` getter.
      // deno-lint-ignore deno-internal/prefer-primordials
      buf = opts.buffer ?? lazyBuffer().Buffer.alloc(16384);
      offset = opts.offset ?? 0;
      length = opts.length ?? getByteLength(buf) - offset;
      position = opts.position ?? null;
    }
    return fsCall(readPromise, "read", this, buf, offset, length, position);
  }

  truncate(len?: number): Promise<void> {
    return fsCall(ftruncatePromise, "ftruncate", this, len);
  }

  readFile(
    opt?: TextOptionsArgument | BinaryOptionsArgument | FileOptionsArgument,
  ): Promise<string | Buffer> {
    return fsCall(lazyFs().promises.readFile, "readFile", this, opt);
  }

  write(
    buffer: Buffer,
    offset: number,
    length: number,
    position: number,
  ): Promise<WriteResult>;
  write(str: string, position: number, encoding: string): Promise<WriteResult>;
  write(
    bufferOrStr: Uint8Array | string,
    offsetOrPosition: number,
    lengthOrEncoding: number | string,
    position?: number,
  ): Promise<WriteResult> {
    return fsCall(
      writePromise,
      "write",
      this,
      bufferOrStr,
      offsetOrPosition,
      lengthOrEncoding,
      position,
    );
  }

  writeFile(data, options): Promise<void> {
    return fsCall(
      lazyFs().promises.writeFile,
      "writeFile",
      this,
      data,
      options,
    );
  }

  writev(buffers: ArrayBufferView[], position?: number): Promise<WriteVResult> {
    return fsCall(writevPromise, "writev", this, buffers, position);
  }

  readv(
    buffers: readonly ArrayBufferView[],
    position?: number,
  ): Promise<any> {
    return fsCall(lazyFs().readvPromise, "readv", this, buffers, position);
  }

  [kRef]() {
    this[kRefs]++;
  }

  [kUnref]() {
    this[kRefs]--;
    // Use #rid (the backing storage) rather than `this.fd` so user code that
    // overrides FileHandle.prototype.fd can't perturb internal close logic.
    // Mirrors Node's lib/internal/fs/promises.js use of `this[kFd]` here.
    if (this[kRefs] > 0 || this.#rid === -1) {
      return;
    }

    PromisePrototypeThen(
      this.#close(),
      this[kCloseResolve],
      this[kCloseReject],
    );
  }

  #close(): Promise<void> {
    return new Promise((resolve, reject) => {
      try {
        op_node_fs_close(this.#rid);
        this.#rid = -1;
        resolve();
      } catch (err) {
        reject(denoErrorToNodeError(err as Error, { syscall: "close" }));
      }
    });
  }

  close(): Promise<void> {
    if (this.#rid === -1) {
      return PromiseResolve();
    }

    if (this[kClosePromise]) {
      return this[kClosePromise];
    }

    this[kRefs]--;
    if (this[kRefs] === 0) {
      this[kClosePromise] = SafePromisePrototypeFinally(
        this.#close(),
        () => {
          this[kClosePromise] = null;
        },
      );
    } else {
      this[kClosePromise] = SafePromisePrototypeFinally(
        new Promise((resolve, reject) => {
          this[kCloseResolve] = resolve as () => void;
          this[kCloseReject] = reject;
        }),
        () => {
          this[kClosePromise] = null;
          this[kCloseReject] = undefined;
          this[kCloseResolve] = undefined;
        },
      );
    }

    this.emit("close");
    return this[kClosePromise];
  }

  stat(): Promise<any>;
  stat(options: { bigint: false }): Promise<any>;
  stat(options: { bigint: true }): Promise<any>;
  stat(options?: { bigint: boolean }): Promise<any> {
    return fsCall(fstatPromise, "fstat", this, options);
  }

  chmod(mode: any): Promise<void> {
    return fsCall(fchmodPromise, "fchmod", this, mode);
  }

  datasync(): Promise<void> {
    return fsCall(fdatasyncPromise, "fdatasync", this);
  }

  sync(): Promise<void> {
    return fsCall(fsyncPromise, "fsync", this);
  }

  utimes(
    atime: number | string | Date,
    mtime: number | string | Date,
  ): Promise<void> {
    return fsCall(futimesPromise, "futimes", this, atime, mtime);
  }

  chown(uid: number, gid: number): Promise<void> {
    return fsCall(fchownPromise, "fchown", this, uid, gid);
  }

  createReadStream(options?: any): any {
    return new (lazyFs().ReadStream)(undefined, { ...options, fd: this });
  }

  createWriteStream(options?: any): any {
    return new (lazyFs().WriteStream)(undefined, { ...options, fd: this });
  }

  readLines(options?: any): any {
    return lazyReadline().createInterface({
      input: this.createReadStream(options),
      crlfDelay: Infinity,
    });
  }

  readableWebStream(
    options: { autoClose?: boolean; type?: string } = kEmptyObject,
  ): ReadableStream<Uint8Array> {
    if (this.fd === -1) {
      throw new ERR_INVALID_STATE("The FileHandle is closed");
    }
    if (this[kClosePromise]) {
      throw new ERR_INVALID_STATE("The FileHandle is closing");
    }
    if (this[kLocked]) {
      throw new ERR_INVALID_STATE("The FileHandle is locked");
    }
    this[kLocked] = true;

    validateObject(options, "options");
    const autoClose = options?.autoClose ?? false;
    const type = options?.type ?? "bytes";
    validateBoolean(autoClose, "options.autoClose");

    if (type !== "bytes") {
      lazyProcess().default.emitWarning(
        'A non-"bytes" options.type has no effect. A byte-oriented steam is ' +
          "always created.",
        "ExperimentalWarning",
      );
    }

    const ondone = async () => {
      this[kUnref]();
      if (autoClose) {
        await PromisePrototypeCatch(this.close(), () => {});
      }
    };

    const readable = new ReadableStream({
      type: "bytes",
      autoAllocateChunkSize: 16384,

      pull: async (controller) => {
        const view = controller.byobRequest!.view! as Uint8Array;
        const { bytesRead } = await this.read(
          view,
          0,
          TypedArrayPrototypeGetByteLength(view),
        );

        if (bytesRead === 0) {
          controller.close();
          await ondone();
        }

        controller.byobRequest!.respond(bytesRead);
      },

      cancel: async () => {
        await ondone();
      },
    });

    this[kRef]();
    this.once("close", () => {
      readableStreamCancel(readable);
    });

    return readable;
  }

  [kCloseSync]() {
    if (this.#rid === -1) {
      return;
    }
    this[kRefs]--;
    if (this[kRefs] <= 0) {
      try {
        op_node_fs_close(this.#rid);
        this.#rid = -1;
      } catch (err) {
        throw denoErrorToNodeError(err as Error, { syscall: "close" });
      }
      this.emit("close");
    }
  }

  #lockForIteration(fd: number) {
    if (this.#rid === kNone || this.#rid !== fd) {
      throw new ERR_INVALID_STATE("The FileHandle is closed");
    }
    if (this[kClosePromise]) {
      throw new ERR_INVALID_STATE("The FileHandle is closing");
    }
    if (this[kLocked]) {
      throw new ERR_INVALID_STATE("The FileHandle is locked");
    }
    this[kLocked] = true;
  }

  pull(...args: any[]) {
    if (this.#rid === kNone) {
      throw new ERR_INVALID_STATE("The FileHandle is closed");
    }
    if (this[kClosePromise]) {
      throw new ERR_INVALID_STATE("The FileHandle is closing");
    }
    if (this[kLocked]) {
      throw new ERR_INVALID_STATE("The FileHandle is locked");
    }

    const { pullMod, utilsMod } = lazyIterStreams();
    const { transforms, options = kNullProto } = utilsMod.parsePullArgs(args);

    const {
      autoClose = false,
      chunkSize: readSize = kDefaultChunkSize,
      signal,
    } = options;
    let {
      start: pos = kNone,
      limit: remaining = kNone,
    } = options;

    // deno-lint-ignore no-this-alias
    const handle = this;
    const fd = this.#rid;

    validateBoolean(autoClose, "options.autoClose");

    if (pos !== kNone) {
      validateInteger(pos, "options.start", 0);
    }
    if (remaining !== kNone) {
      validateInteger(remaining, "options.limit", 1);
    }
    if (readSize !== undefined) {
      validateInteger(readSize, "options.chunkSize", 1);
    }
    if (signal !== undefined) {
      validateAbortSignal(signal, "options.signal");
    }

    const source = {
      __proto__: null,
      async *[SymbolAsyncIterator]() {
        handle.#lockForIteration(fd);
        handle[kRef]();
        try {
          if (signal) {
            while (remaining !== 0) {
              if (signal.aborted) {
                throw signal.reason;
              }
              const toRead = remaining > 0
                ? MathMin(readSize, remaining)
                : readSize;
              const buf = lazyBuffer().Buffer.allocUnsafe(toRead);
              const { bytesRead } = await readPromise(
                fd,
                buf,
                0,
                toRead,
                pos >= 0 ? pos : null,
              );
              if (bytesRead === 0) break;
              if (pos >= 0) pos += bytesRead;
              if (remaining > 0) remaining -= bytesRead;
              yield [
                bytesRead < toRead
                  ? TypedArrayPrototypeSubarray(buf, 0, bytesRead)
                  : buf,
              ];
            }
          } else {
            while (remaining !== 0) {
              const toRead = remaining > 0
                ? MathMin(readSize, remaining)
                : readSize;
              const buf = lazyBuffer().Buffer.allocUnsafe(toRead);
              const { bytesRead } = await readPromise(
                fd,
                buf,
                0,
                toRead,
                pos >= 0 ? pos : null,
              );
              if (bytesRead === 0) break;
              if (pos >= 0) pos += bytesRead;
              if (remaining > 0) remaining -= bytesRead;
              yield [
                bytesRead < toRead
                  ? TypedArrayPrototypeSubarray(buf, 0, bytesRead)
                  : buf,
              ];
            }
          }
        } finally {
          handle[kLocked] = false;
          handle[kUnref]();
          if (autoClose) {
            await handle.close();
          }
        }
      },
    };

    if (transforms.length > 0) {
      const pullArgs = [...new SafeArrayIterator(transforms)];
      if (options) {
        ArrayPrototypePush(pullArgs, options);
      }
      return pullMod.pull(source, ...new SafeArrayIterator(pullArgs));
    }
    return source;
  }

  pullSync(...args: any[]) {
    if (this.#rid === kNone) {
      throw new ERR_INVALID_STATE("The FileHandle is closed");
    }
    if (this[kClosePromise]) {
      throw new ERR_INVALID_STATE("The FileHandle is closing");
    }
    if (this[kLocked]) {
      throw new ERR_INVALID_STATE("The FileHandle is locked");
    }

    const { pullMod, utilsMod } = lazyIterStreams();
    const { transforms, options = kNullProto } = utilsMod.parsePullArgs(args);

    const {
      autoClose = false,
      chunkSize: readSize = kDefaultChunkSize,
    } = options;
    let {
      start: pos = kNone,
      limit: remaining = kNone,
    } = options;

    // deno-lint-ignore no-this-alias
    const handle = this;
    const fd = this.#rid;

    validateBoolean(autoClose, "options.autoClose");

    if (pos !== kNone) {
      validateInteger(pos, "options.start", 0);
    }
    if (remaining !== kNone) {
      validateInteger(remaining, "options.limit", 1);
    }
    if (readSize !== undefined) {
      validateInteger(readSize, "options.chunkSize", 1);
    }

    function cleanup() {
      handle[kLocked] = false;
      handle[kUnref]();
      if (autoClose) {
        handle[kCloseSync]();
      }
    }

    const source = {
      __proto__: null,
      [SymbolIterator]() {
        let started = false;
        let done = false;
        return {
          __proto__: null,
          next() {
            if (done) {
              return { value: undefined, done: true };
            }
            if (!started) {
              handle.#lockForIteration(fd);
              handle[kRef]();
              started = true;
            }
            if (remaining === 0) {
              done = true;
              cleanup();
              return { value: undefined, done: true };
            }
            const toRead = remaining > 0
              ? MathMin(readSize, remaining)
              : readSize;
            const buf = lazyBuffer().Buffer.allocUnsafe(toRead);
            let bytesRead: number;
            try {
              bytesRead = lazyFs().readSync(
                fd,
                buf,
                0,
                toRead,
                pos >= 0 ? pos : null,
              ) || 0;
            } catch (err) {
              done = true;
              cleanup();
              throw err;
            }
            if (bytesRead === 0) {
              done = true;
              cleanup();
              return { value: undefined, done: true };
            }
            if (pos >= 0) pos += bytesRead;
            if (remaining > 0) remaining -= bytesRead;
            const chunk = bytesRead < toRead
              ? TypedArrayPrototypeSubarray(buf, 0, bytesRead)
              : buf;
            return { value: [chunk], done: false };
          },
          return() {
            if (!done) {
              done = true;
              if (started) cleanup();
            }
            return { value: undefined, done: true };
          },
        };
      },
    };

    if (transforms.length > 0) {
      return pullMod.pullSync(source, ...new SafeArrayIterator(transforms));
    }
    return source;
  }

  writer(options: any = kNullProto) {
    if (this.#rid === kNone) {
      throw new ERR_INVALID_STATE("The FileHandle is closed");
    }
    if (this[kClosePromise]) {
      throw new ERR_INVALID_STATE("The FileHandle is closing");
    }
    if (this[kLocked]) {
      throw new ERR_INVALID_STATE("The FileHandle is locked");
    }

    const { utilsMod } = lazyIterStreams();

    validateObject(options, "options");
    const {
      autoClose = false,
      chunkSize: syncWriteThreshold = kDefaultChunkSize,
    } = options;
    let {
      start: pos = kNone,
      limit: bytesRemaining = kNone,
    } = options;

    // deno-lint-ignore no-this-alias
    const handle = this;
    const fd = this.#rid;
    let totalBytesWritten = 0;
    let closed = false;
    let closing = false;
    let pendingEnd: any = null;
    let endingCleanup = false;
    let errored = false;
    let error: any;
    let asyncPending = 0;
    let released = false;
    const pendingWrites = new SafeSet();
    let writeQueue: Promise<any> = PromiseResolve();

    validateBoolean(autoClose, "options.autoClose");

    if (pos !== kNone) {
      validateInteger(pos, "options.start", 0);
    }
    if (bytesRemaining !== kNone) {
      validateInteger(bytesRemaining, "options.limit", 1);
    }
    if (syncWriteThreshold !== undefined) {
      validateInteger(syncWriteThreshold, "options.chunkSize", 1);
    }

    this[kLocked] = true;
    handle[kRef]();

    async function writeAll(
      buf: Uint8Array,
      offset: number,
      length: number,
      position: number,
      signal: any,
    ) {
      let retries = 0;
      while (length > 0) {
        const res = await writePromise(
          fd,
          buf as any,
          offset,
          length,
          position >= 0 ? position : (null as any),
        );
        const bytesWritten = res.bytesWritten || 0;

        signal?.throwIfAborted();

        if (bytesWritten === 0) {
          if (++retries > 5) {
            throw new ERR_OPERATION_FAILED("write failed after retries");
          }
        } else {
          retries = 0;
        }

        totalBytesWritten += bytesWritten;
        offset += bytesWritten;
        length -= bytesWritten;
        if (position >= 0) position += bytesWritten;
      }
    }

    async function writevAll(
      buffers: Uint8Array[],
      position: number,
      signal: any,
    ) {
      let totalSize = 0;
      for (let i = 0; i < buffers.length; i++) {
        totalSize += TypedArrayPrototypeGetByteLength(buffers[i]);
      }

      let retries = 0;
      while (totalSize > 0) {
        const res = await writevPromise(
          fd,
          buffers,
          position >= 0 ? position : undefined,
        );
        const bytesWritten = res.bytesWritten || 0;

        signal?.throwIfAborted();

        if (bytesWritten === 0) {
          if (++retries > 5) {
            throw new ERR_OPERATION_FAILED("writev failed after retries");
          }
        } else {
          retries = 0;
        }

        totalBytesWritten += bytesWritten;
        totalSize -= bytesWritten;
        if (position >= 0) position += bytesWritten;

        if (totalSize > 0) {
          // deno-lint-ignore deno-internal/prefer-primordials
          const remaining = lazyBuffer().Buffer.concat(buffers);
          const wrote = bytesWritten;
          await writeAll(
            remaining,
            wrote,
            remaining.length - wrote,
            position,
            signal,
          );
          return;
        }
      }
    }

    function releaseAfterFailure() {
      if (!errored || asyncPending !== 0 || released) return;
      released = true;
      handle[kLocked] = false;
      handle[kUnref]();
      if (autoClose) {
        handle[kCloseSync]();
      }
    }

    function finishEnd() {
      if (!closing || errored || asyncPending !== 0 || endingCleanup) return;
      endingCleanup = true;
      PromisePrototypeThen(cleanup(), () => {
        endingCleanup = false;
        if (errored) return;
        closing = false;
        closed = true;
        pendingEnd.resolve(totalBytesWritten);
        pendingEnd = null;
      }, (err: any) => {
        endingCleanup = false;
        if (errored) return;
        closing = false;
        closed = true;
        pendingEnd.reject(err);
        pendingEnd = null;
      });
    }

    function ignoreWriteQueueResult() {}

    function enqueueWrite(start: () => Promise<any>, signal: any) {
      const operation = PromisePrototypeThen(writeQueue, () => {
        if (errored) throw error;
        signal?.throwIfAborted();
        return start();
      });
      writeQueue = PromisePrototypeThen(
        operation,
        ignoreWriteQueueResult,
        ignoreWriteQueueResult,
      );
      return operation;
    }

    function trackOperation(operation: Promise<any>) {
      const { promise, resolve, reject } = promiseWithResolvers();
      const pending = { __proto__: null, reject };
      pendingWrites.add(pending);
      asyncPending++;
      PromisePrototypeThen(operation, (value: any) => {
        const active = pendingWrites.delete(pending);
        asyncPending--;
        releaseAfterFailure();
        if (active) resolve(value);
        finishEnd();
      }, (err: any) => {
        const active = pendingWrites.delete(pending);
        asyncPending--;
        releaseAfterFailure();
        if (active) reject(err);
        finishEnd();
      });
      return promise;
    }

    function writeSyncAll(
      buf: Uint8Array,
      offset: number,
      length: number,
      position: number,
    ) {
      let retries = 0;
      while (length > 0) {
        const bytesWritten = lazyFs().writeSync(
          fd,
          buf,
          offset,
          length,
          position >= 0 ? position : null,
        ) || 0;
        if (bytesWritten === 0) {
          if (++retries > 5) {
            throw new ERR_OPERATION_FAILED("write failed after retries");
          }
        } else {
          retries = 0;
        }
        totalBytesWritten += bytesWritten;
        offset += bytesWritten;
        length -= bytesWritten;
        if (position >= 0) position += bytesWritten;
      }
    }

    async function cleanup() {
      if (released) return;
      released = true;
      handle[kLocked] = false;
      handle[kUnref]();
      if (autoClose) {
        await handle.close();
      }
    }

    return {
      __proto__: null,
      write(chunk: any, opts: any = kNullProto) {
        chunk = utilsMod.toWriterUint8Array(chunk);
        const signal = utilsMod.getWriterSignal(opts);
        if (errored) {
          return PromiseReject(error);
        }
        if (closed) {
          return PromiseReject(
            new ERR_INVALID_STATE.TypeError("The writer is closed"),
          );
        }
        if (closing) {
          return PromiseReject(
            new ERR_INVALID_STATE.TypeError("The writer is closing"),
          );
        }
        if (signal?.aborted) {
          return PromiseReject(signal.reason);
        }
        const byteLength = TypedArrayPrototypeGetByteLength(chunk);
        if (bytesRemaining >= 0 && byteLength > bytesRemaining) {
          return PromiseReject(
            new ERR_OUT_OF_RANGE(
              "write",
              `<= ${bytesRemaining} bytes`,
              byteLength,
            ),
          );
        }
        if (bytesRemaining > 0) bytesRemaining -= byteLength;
        const position = pos;
        if (pos >= 0) pos += byteLength;
        return trackOperation(enqueueWrite(
          () => writeAll(chunk, 0, byteLength, position, signal),
          signal,
        ));
      },

      writev(chunks: any, opts: any = kNullProto) {
        chunks = utilsMod.convertChunks(chunks);
        const signal = utilsMod.getWriterSignal(opts);
        if (errored) {
          return PromiseReject(error);
        }
        if (closed) {
          return PromiseReject(
            new ERR_INVALID_STATE.TypeError("The writer is closed"),
          );
        }
        if (closing) {
          return PromiseReject(
            new ERR_INVALID_STATE.TypeError("The writer is closing"),
          );
        }
        if (signal?.aborted) {
          return PromiseReject(signal.reason);
        }
        let totalSize = 0;
        for (let i = 0; i < chunks.length; i++) {
          totalSize += TypedArrayPrototypeGetByteLength(chunks[i]);
        }
        if (bytesRemaining >= 0 && totalSize > bytesRemaining) {
          return PromiseReject(
            new ERR_OUT_OF_RANGE(
              "writev",
              `<= ${bytesRemaining} bytes`,
              totalSize,
            ),
          );
        }
        if (bytesRemaining > 0) bytesRemaining -= totalSize;
        const position = pos;
        if (pos >= 0) pos += totalSize;
        return trackOperation(enqueueWrite(
          () => writevAll(chunks, position, signal),
          signal,
        ));
      },

      writeSync(chunk: any) {
        chunk = utilsMod.toWriterUint8Array(chunk);
        if (errored || closed || closing || asyncPending) return false;
        const length = TypedArrayPrototypeGetByteLength(chunk);
        if (length > syncWriteThreshold) return false;
        if (length === 0) return true;
        if (bytesRemaining >= 0 && length > bytesRemaining) return false;
        const position = pos;
        let bytesWritten: number;
        try {
          bytesWritten = lazyFs().writeSync(
            fd,
            chunk,
            0,
            length,
            position >= 0 ? position : null,
          ) || 0;
        } catch {
          return false;
        }
        totalBytesWritten += bytesWritten;
        if (position >= 0) {
          pos = position + bytesWritten;
        }
        if (bytesWritten === length) {
          if (bytesRemaining > 0) bytesRemaining -= length;
          return true;
        }
        writeSyncAll(
          chunk,
          bytesWritten,
          length - bytesWritten,
          position >= 0 ? position + bytesWritten : -1,
        );
        if (bytesRemaining > 0) bytesRemaining -= length;
        return true;
      },

      writevSync(chunks: any) {
        chunks = utilsMod.convertChunks(chunks);
        if (errored || closed || closing || asyncPending) return false;
        let totalSize = 0;
        for (let i = 0; i < chunks.length; i++) {
          totalSize += TypedArrayPrototypeGetByteLength(chunks[i]);
        }
        if (totalSize > syncWriteThreshold) return false;
        if (totalSize === 0) return true;
        if (bytesRemaining >= 0 && totalSize > bytesRemaining) return false;
        const position = pos;
        let bytesWritten: number;
        try {
          bytesWritten = lazyFs().writevSync(
            fd,
            chunks,
            position >= 0 ? position : null,
          ) || 0;
        } catch {
          return false;
        }
        totalBytesWritten += bytesWritten;
        if (position >= 0) {
          pos = position + bytesWritten;
        }
        if (bytesWritten === totalSize) {
          if (bytesRemaining > 0) bytesRemaining -= totalSize;
          return true;
        }
        // deno-lint-ignore deno-internal/prefer-primordials
        const rest = lazyBuffer().Buffer.concat(chunks);
        writeSyncAll(
          rest,
          bytesWritten,
          TypedArrayPrototypeGetByteLength(rest) - bytesWritten,
          position >= 0 ? position + bytesWritten : -1,
        );
        if (bytesRemaining > 0) bytesRemaining -= totalSize;
        return true;
      },

      end(opts: any = kNullProto) {
        const signal = utilsMod.getWriterSignal(opts);
        if (errored) {
          return PromiseReject(error);
        }
        if (closed) {
          return PromiseResolve(totalBytesWritten);
        }
        if (closing) {
          return pendingEnd.promise;
        }
        if (signal?.aborted) {
          return PromiseReject(signal.reason);
        }
        closing = true;
        pendingEnd = promiseWithResolvers();
        finishEnd();
        return pendingEnd.promise;
      },

      endSync() {
        if (errored) return -1;
        if (closed) return totalBytesWritten;
        if (closing) return -1;
        if (asyncPending) return -1;
        closed = true;
        released = true;
        handle[kLocked] = false;
        handle[kUnref]();
        if (autoClose) {
          handle[kCloseSync]();
        }
        return totalBytesWritten;
      },

      fail(reason?: any) {
        if (closed || errored) return;
        errored = true;
        error = reason;
        closing = false;
        closed = true;
        pendingEnd?.reject(reason);
        pendingEnd = null;
        for (const pending of new SafeSetIterator(pendingWrites)) {
          pending.reject(reason);
        }
        pendingWrites.clear();
        releaseAfterFailure();
      },

      [SymbolAsyncDispose]() {
        if (closing) {
          return pendingEnd?.promise ?? PromiseResolve();
        }
        if (!closed && !errored) {
          this.fail();
        }
        return PromiseResolve();
      },

      [SymbolDispose]() {
        this.fail();
      },
    };
  }

  [SymbolAsyncDispose]() {
    return this.close();
  }

  appendFile(
    data: string | ArrayBufferView | ArrayBuffer | DataView,
    options?: string | { encoding?: string; mode?: number; flag?: string },
  ): Promise<void> {
    const resolvedOptions = typeof options === "string"
      ? { encoding: options }
      : (options ?? {});

    const optsWithAppend = {
      ...resolvedOptions,
      flag: resolvedOptions.flag ?? "a",
    };

    return fsCall(
      lazyFs().promises.writeFile,
      "writeFile",
      this,
      data,
      optsWithAppend,
    );
  }
}

function readPromise(
  rid: number,
  buffer: ArrayBufferView,
  offset?: number,
  length?: number,
  position?: number | null,
): Promise<ReadResult>;
function readPromise(
  rid: number,
  buffer: ArrayBufferView,
  options?: any,
): Promise<ReadResult>;
function readPromise(
  rid: number,
  options?: any,
): Promise<ReadResult>;
function readPromise(
  rid: number,
  bufferOrOpt?: ArrayBufferView | any,
  offsetOrOpt?: number | any,
  length?: number,
  position?: number | null,
): Promise<ReadResult> {
  if (ObjectPrototypeIsPrototypeOf(Uint8ArrayPrototype, bufferOrOpt)) {
    if (
      typeof offsetOrOpt !== "number" && typeof length !== "number" &&
      typeof position !== "number"
    ) {
      // fileHandle.read(buffer) or fileHandle.read(buffer, options)
      const opts = (offsetOrOpt ?? {}) as any;
      return new Promise((resolve, reject) => {
        lazyFs().read(
          rid,
          bufferOrOpt,
          opts,
          (err: Error, bytesRead: number, buffer: Buffer) => {
            if (err) reject(err);
            else resolve({ buffer, bytesRead });
          },
        );
      });
    }

    return new Promise((resolve, reject) => {
      lazyFs().read(
        rid,
        bufferOrOpt,
        offsetOrOpt,
        length,
        position,
        (err: Error, bytesRead: number, buffer: Buffer) => {
          if (err) reject(err);
          else resolve({ buffer, bytesRead });
        },
      );
    });
  } else {
    return new Promise((resolve, reject) => {
      lazyFs().read(
        rid,
        bufferOrOpt,
        (err: Error, bytesRead: number, buffer: Buffer) => {
          if (err) reject(err);
          else resolve({ buffer, bytesRead });
        },
      );
    });
  }
}

function writePromise(
  rid: number,
  buffer: Buffer,
  offset: number,
  length: number,
  position: number,
): Promise<WriteResult>;
function writePromise(
  rid: number,
  str: string,
  position: number,
  encoding: string,
): Promise<WriteResult>;
function writePromise(
  rid: number,
  bufferOrStr: Uint8Array | string,
  offsetOrPosition: number,
  lengthOrEncoding: number | string,
  position?: number,
): Promise<WriteResult> {
  if (ObjectPrototypeIsPrototypeOf(Uint8ArrayPrototype, bufferOrStr)) {
    const buffer = bufferOrStr;
    const offset = offsetOrPosition;
    const length = lengthOrEncoding;

    return new Promise((resolve, reject) => {
      lazyFs().write(
        rid,
        buffer,
        offset,
        length,
        position,
        (err: Error, bytesWritten: number, buffer: Buffer) => {
          if (err) reject(err);
          else resolve({ buffer, bytesWritten });
        },
      );
    });
  } else {
    const str = bufferOrStr;
    const position = offsetOrPosition;
    const encoding = lengthOrEncoding;

    return new Promise((resolve, reject) => {
      lazyFs().write(
        rid,
        str,
        position,
        encoding,
        (err: Error, bytesWritten: number, buffer: Buffer) => {
          if (err) reject(err);
          else resolve({ buffer, bytesWritten });
        },
      );
    });
  }
}

function assertNotClosed(rid: number, syscall: string) {
  if (rid === -1) {
    const err = new Error("file closed");
    throw ObjectAssign(err, {
      code: "EBADF",
      syscall,
    });
  }
}

type FileHandleFn<P, R> = (...args: [number, ...P[]]) => Promise<R>;

async function fsCall<P, R, T extends FileHandleFn<P, R>>(
  fn: T,
  fnName: string,
  handle: FileHandle,
  ...args: P[]
): Promise<R> {
  assert(
    handle[kRefs] !== undefined,
    "handle must be an instance of FileHandle",
  );
  assertNotClosed(handle.fd, fnName);
  try {
    handle[kRef]();
    return await fn(handle.fd, ...new SafeArrayIterator(args));
  } finally {
    handle[kUnref]();
  }
}

export default {
  FileHandle,
};
