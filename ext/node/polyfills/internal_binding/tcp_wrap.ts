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
// - https://github.com/nodejs/node/blob/master/src/tcp_wrap.cc
// - https://github.com/nodejs/node/blob/master/src/tcp_wrap.h

// TCPWrap is a Rust CppGC object that inherits from LibUvStreamWrap.
// Read/write/shutdown ops come from the LibUvStreamWrap base class.
// TCP-specific ops (bind, listen, connect, accept, etc.) are on TCPWrap itself.
//
// This module adds thin JS wrappers for listen (to create client handles on
// accept) and for re-exporting types.

(function () {
const { core, primordials } = __bootstrap;
const { TCPWrap } = core.ops;
const { AsyncWrap, providerType } = core.loadExtScript(
  "ext:deno_node/internal_binding/async_wrap.ts",
);
const {
  FunctionPrototypeCall,
  ObjectDefineProperty,
  ObjectHasOwn,
  Symbol,
} = primordials;

// Mark TCPWrap as a StreamBase handle, matching Node's StreamBase::AddMethods.
// This allows parser.consume(socket._handle) to detect it as consumable.
TCPWrap.prototype.isStreamBase = true;

// Node's TCPWrap::Listen accepts an optional backlog argument (e.g.
// `handle.listen()` with no arguments in internal dgram/net tests), whereas
// the Rust op expects an i32 SMI.
const nativeListen = TCPWrap.prototype.listen;
TCPWrap.prototype.listen = function (backlog?: number) {
  return FunctionPrototypeCall(
    nativeListen,
    this,
    backlog === undefined ? 511 : backlog | 0,
  );
};

// Fallback `.fd` getter when Rust TCPWrap does not yet define a native
// `#[getter] fn fd`. Uses `fdForIpc()` once per bound/opened handle and
// resets on close. If Rust defines `TCPWrap.prototype.fd`, this is skipped.
if (!ObjectHasOwn(TCPWrap.prototype, "fd")) {
  const kCachedFd = Symbol("kCachedFd");
  const nativeClose = TCPWrap.prototype.close;
  TCPWrap.prototype.close = function (cb?: () => void) {
    this[kCachedFd] = -1;
    return FunctionPrototypeCall(nativeClose, this, cb);
  };
  ObjectDefineProperty(TCPWrap.prototype, "fd", {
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

/** The type of TCP socket. */
enum socketType {
  SOCKET,
  SERVER,
}

class TCPConnectWrap extends AsyncWrap {
  oncomplete!: (
    status: number,
    handle: unknown,
    req: TCPConnectWrap,
    readable: boolean,
    writeable: boolean,
  ) => void;
  address!: string;
  port!: number;
  localAddress!: string;
  localPort!: number;

  constructor() {
    super(providerType.TCPCONNECTWRAP);
  }
}

enum constants {
  SOCKET = socketType.SOCKET,
  SERVER = socketType.SERVER,
  UV_TCP_IPV6ONLY = 1,
  UV_TCP_REUSEPORT = 4,
}

// Transparent `onconnection` accessor on TCPWrap.prototype.
// Rust's `server_connection_cb` invokes `handle.onconnection(status)` with a
// single argument; Node's JS contract expects `onconnection(status, clientHandle)`.
// Defining `onconnection` as an accessor ensures that even if user code or tests
// wrap `server._handle.onconnection` after `listen()`, the wrapper still receives
// an accepted `clientHandle` and forwarding `(err, clientHandle)` to the saved
// callback does not call `accept()` a second time.
const kOnConnectionWrapped = Symbol("kOnConnectionWrapped");
ObjectDefineProperty(TCPWrap.prototype, "onconnection", {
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
      this: InstanceType<typeof TCPWrap>,
      status: number,
      clientHandle?: unknown,
    ) {
      if (arguments.length >= 2) {
        return FunctionPrototypeCall(fn, this, status, clientHandle);
      }
      if (status !== 0) {
        return FunctionPrototypeCall(fn, this, status, undefined);
      }
      const accepted = new TCPWrap(socketType.SOCKET);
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
 * Retained as a no-op for compatibility; `TCPWrap.prototype.onconnection`
 * handles client handle creation and `accept()` transparently.
 */
function setupListenWrap(_serverHandle: InstanceType<typeof TCPWrap>) {}

// Re-export the Rust TCPWrap as TCP.

const _defaultExport = {
  TCPConnectWrap,
  constants,
  TCP: TCPWrap,
  setupListenWrap,
};

return {
  TCP: TCPWrap,
  setupListenWrap,
  TCPConnectWrap,
  socketType,
  constants,
  default: _defaultExport,
};
})();
