// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and other Node contributors.
//
// Permission is hereby granted, free of charge, to any person obtaining a
// copy of this software and associated documentation files (the
// "Software"), to deal in the Software without restriction, including
// without limitation the rights to use, copy, modify, merge, publish,
// distribute, sublicense, and/or sell copies of the Software, and to permit
// persons to whom the Software is furnished to do so, subject to the
// following conditions:
//
// The above copyright notice and this permission notice shall be included
// in all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
// OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
// MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
// NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
// DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
// OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
// USE OR OTHER DEALINGS IN THE SOFTWARE.

// This module ports:
// - https://github.com/nodejs/node/blob/master/src/pipe_wrap.cc
// - https://github.com/nodejs/node/blob/master/src/pipe_wrap.h
//
// PipeWrap is a Rust CppGC object that inherits from LibUvStreamWrap.
// Read/write/shutdown ops come from the LibUvStreamWrap base class.
// Pipe-specific ops (bind, listen, connect, accept, open, fchmod,
// setPendingInstances) are on PipeWrap itself.

(function () {
const { core, primordials } = __bootstrap;
const { op_node_create_pipe, PipeWrap } = core.ops;
const { AsyncWrap, providerType } = core.loadExtScript(
  "ext:deno_node/internal_binding/async_wrap.ts",
);
const { ceilPowOf2 } = core.loadExtScript(
  "ext:deno_node/internal_binding/_listen.ts",
);
const { codeMap } = core.loadExtScript(
  "ext:deno_node/internal_binding/uv.ts",
);
const { fs } = core.loadExtScript(
  "ext:deno_node/internal_binding/constants.ts",
);

const {
  FunctionPrototypeCall,
  MapPrototypeGet,
  ObjectDefineProperty,
  ObjectHasOwn,
  Symbol,
} = primordials;

// Mark PipeWrap as a StreamBase handle, matching Node's StreamBase::AddMethods.
PipeWrap.prototype.isStreamBase = true;

// PipeWrap in Rust exposes `#[getter] fn fd`; install a fallback only if absent.
if (!ObjectHasOwn(PipeWrap.prototype, "fd")) {
  const kCachedFd = Symbol("kCachedFd");
  const nativeClose = PipeWrap.prototype.close;
  PipeWrap.prototype.close = function (cb?: () => void) {
    this[kCachedFd] = -1;
    return FunctionPrototypeCall(nativeClose, this, cb);
  };
  ObjectDefineProperty(PipeWrap.prototype, "fd", {
    __proto__: null,
    get: function () {
      if (typeof this[kCachedFd] === "number" && this[kCachedFd] >= 0) {
        return this[kCachedFd];
      }
      const fd = typeof this.fdForIpc === "function" ? this.fdForIpc() : -1;
      if (fd >= 0) {
        this[kCachedFd] = fd;
      }
      return fd;
    },
    configurable: true,
    enumerable: false,
  });
}

/** The type of pipe socket. */
enum socketType {
  SOCKET,
  SERVER,
  IPC,
}

enum constants {
  SOCKET = socketType.SOCKET,
  SERVER = socketType.SERVER,
  IPC = socketType.IPC,
  UV_READABLE = 1,
  UV_WRITABLE = 2,
}

class PipeConnectWrap extends AsyncWrap {
  oncomplete!: (
    status: number,
    handle: unknown,
    req: PipeConnectWrap,
    readable: boolean,
    writeable: boolean,
  ) => void;
  address!: string;

  constructor() {
    super(providerType.PIPECONNECTWRAP);
  }
}

// Translate UV_READABLE/UV_WRITABLE flags to POSIX mode bits before calling
// the native fchmod op (which takes raw chmod bits).
const nativeFchmod = PipeWrap.prototype.fchmod;
PipeWrap.prototype.fchmod = function (mode: number): number {
  if (
    mode !== constants.UV_READABLE &&
    mode !== constants.UV_WRITABLE &&
    mode !== (constants.UV_WRITABLE | constants.UV_READABLE)
  ) {
    return MapPrototypeGet(codeMap, "EINVAL");
  }

  // The "other" bits are spelled out: Windows has no S_IROTH / S_IWOTH
  // constant, and there the op reads them as "Everyone may read / write the
  // named pipe" (DENEXT.md item 499).
  let desiredMode = 0;
  if (mode & constants.UV_READABLE) {
    desiredMode |= fs.S_IRUSR | fs.S_IRGRP | fs.S_IROTH | 0o004;
  }
  if (mode & constants.UV_WRITABLE) {
    desiredMode |= fs.S_IWUSR | fs.S_IWGRP | fs.S_IWOTH | 0o002;
  }

  return FunctionPrototypeCall(nativeFchmod, this, desiredMode);
};

// Round up the backlog to the next power of two (matching the previous
// implementation). TCP uses the raw backlog; pipes historically rounded.
const nativeListen = PipeWrap.prototype.listen;
PipeWrap.prototype.listen = function (backlog: number): number {
  return FunctionPrototypeCall(nativeListen, this, ceilPowOf2(backlog + 1));
};

// Transparent `onconnection` accessor on PipeWrap.prototype, matching TCPWrap.
const kOnConnectionWrapped = Symbol("kOnConnectionWrapped");
ObjectDefineProperty(PipeWrap.prototype, "onconnection", {
  __proto__: null,
  get: function () {
    return this[kOnConnectionWrapped];
  },
  set: function (fn: unknown) {
    if (typeof fn !== "function") {
      this[kOnConnectionWrapped] = fn;
      return;
    }
    this[kOnConnectionWrapped] = function (
      this: InstanceType<typeof PipeWrap>,
      status: number,
      clientHandle?: unknown,
    ) {
      if (arguments.length >= 2) {
        return FunctionPrototypeCall(fn, this, status, clientHandle);
      }
      if (status !== 0) {
        return FunctionPrototypeCall(fn, this, status, undefined);
      }
      const accepted = new PipeWrap(socketType.SOCKET);
      const acceptErr = this.accept(accepted);
      if (acceptErr !== 0) {
        return FunctionPrototypeCall(fn, this, acceptErr, undefined);
      }
      return FunctionPrototypeCall(fn, this, 0, accepted);
    };
  },
  configurable: true,
  enumerable: true,
});

/**
 * Retained as a no-op for compatibility; `PipeWrap.prototype.onconnection`
 * handles client handle creation and `accept()` transparently.
 */
function setupListenWrap(_serverHandle: InstanceType<typeof PipeWrap>) {}

// Re-export the Rust PipeWrap as Pipe.

/** Create an anonymous pipe pair. Returns [readFd, writeFd]. */
function createPipe(): [number, number] {
  return op_node_create_pipe();
}

const _defaultExport = {
  Pipe: PipeWrap,
  PipeConnectWrap,
  constants,
  setupListenWrap,
  createPipe,
};

return {
  Pipe: PipeWrap,
  setupListenWrap,
  createPipe,
  PipeConnectWrap,
  socketType,
  constants,
  default: _defaultExport,
};
})();
