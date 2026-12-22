// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.
//
// Ported from Node.js lib/internal/tls/wrap.js

(function () {
const { core, primordials } = __bootstrap;
const {
  ArrayFrom,
  ArrayPrototypeFind,
  ArrayPrototypeForEach,
  ArrayPrototypeIncludes,
  ArrayPrototypeJoin,
  ArrayPrototypePush,
  ArrayPrototypeSome,
  DataViewPrototypeGetBuffer,
  DataViewPrototypeGetByteLength,
  DataViewPrototypeGetByteOffset,
  Error,
  FunctionPrototypeApply,
  FunctionPrototypeBind,
  FunctionPrototypeCall,
  JSONParse,
  JSONStringify,
  ObjectDefineProperty,
  ObjectPrototypeIsPrototypeOf,
  ObjectSetPrototypeOf,
  RegExpPrototypeExec,
  RegExpPrototypeTest,
  SafeArrayIterator,
  SafeRegExp,
  String,
  StringFromCharCode,
  StringPrototypeCharCodeAt,
  StringPrototypeEndsWith,
  StringPrototypeIncludes,
  StringPrototypeIndexOf,
  StringPrototypeMatch,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  StringPrototypeSubstring,
  StringPrototypeToLowerCase,
  Symbol,
  SymbolFor,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
  Uint8Array,
} = primordials;
const { op_get_env_no_permission_check } = core.ops;
const {
  ArrayIsArray,
  ObjectAssign,
  StringPrototypeReplace,
} = core.loadExtScript("ext:deno_node/internal/primordials.mjs");
const assert = core.loadExtScript(
  "ext:deno_node/internal/assert.mjs",
);
const net = core.createLazyLoader("node:net")().default;
const {
  SecureContext,
  convertALPNProtocols,
  createSecureContext,
  translatePeerCertificate,
} = core.loadExtScript("ext:deno_node/_tls_common.ts");
const { JSStreamSocket } = core.loadExtScript(
  "ext:deno_node/internal/js_stream_socket.js",
);
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const {
  connResetException,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_TLS_ALPN_CALLBACK_INVALID_RESULT,
  ERR_TLS_ALPN_CALLBACK_WITH_PROTOCOLS,
  ERR_TLS_CERT_ALTNAME_INVALID,
  ERR_TLS_HANDSHAKE_TIMEOUT,
  ERR_TLS_INVALID_STATE,
  ERR_TLS_REQUIRED_SERVER_NAME,
  ERR_TLS_SNI_FROM_SERVER,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { getOptionValue } = core.loadExtScript(
  "ext:deno_node/internal/options.ts",
);
const { debuglog } = core.loadExtScript(
  "ext:deno_node/internal/util/debuglog.ts",
);
const {
  constants: TCPConstants,
  TCP,
} = core.loadExtScript("ext:deno_node/internal_binding/tcp_wrap.ts");
const { kMaybeDestroy } = core.loadExtScript(
  "ext:deno_node/internal/stream_base_commons.ts",
);
const { kReinitializeHandle } = core.loadExtScript(
  "ext:deno_node/internal/net.ts",
);
const {
  constants: PipeConstants,
  Pipe,
} = core.loadExtScript("ext:deno_node/internal_binding/pipe_wrap.ts");
const { kEmptyObject } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
const { nextTick } = core.loadExtScript("ext:deno_node/_next_tick.ts");
const { domainToASCII } = core.loadExtScript(
  "ext:deno_node/internal/idna.ts",
);
const {
  validateBuffer,
  validateFunction,
  validateInt32,
  validateNumber,
  validateObject,
  validateString,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { isArrayBufferView, isTypedArray } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const { op_node_fill_random, op_tls_canonicalize_ipv4_address } = core.ops;
const { default: tlsWrap } = core.loadExtScript(
  "ext:deno_node/internal_binding/tls_wrap.ts",
);
const { ownerSymbol } = core.loadExtScript(
  "ext:deno_node/internal_binding/symbols.ts",
);
const { X509Certificate } = core.loadExtScript(
  "ext:deno_node/internal/crypto/x509.ts",
);

const lazyTls = core.createLazyLoader("node:tls");
const lazyFs = core.createLazyLoader("node:fs");
const lazyTimers = core.createLazyLoader("node:timers");

const kConnectOptions = Symbol("connect-options");
const kHandshakeTimer = Symbol("handshake-timer");
const kIsVerified = Symbol("verified");
const kPendingSession = Symbol("pendingSession");
const kRes = Symbol("res");
const kSecureContext = Symbol("secureContext");
const kErrorEmitted = Symbol("error-emitted");
const noop = () => {};

function getTlsKeylogPath() {
  const fromOpt = getOptionValue("--tls-keylog");
  if (typeof fromOpt === "string" && fromOpt.length > 0) {
    return fromOpt;
  }
  const execArgv = globalThis.process?.execArgv;
  if (ArrayIsArray(execArgv)) {
    for (let i = 0; i < execArgv.length; i++) {
      const arg = execArgv[i];
      if (
        typeof arg === "string" &&
        StringPrototypeStartsWith(arg, "--tls-keylog=")
      ) {
        return StringPrototypeSlice(arg, "--tls-keylog=".length);
      }
    }
  }
  return undefined;
}

// Use the matching prototype getter so a forged accessor on the view can't
// redirect us to a different ArrayBuffer / out-of-bounds region.
function getViewBuffer(view) {
  return isTypedArray(view)
    ? TypedArrayPrototypeGetBuffer(view)
    : DataViewPrototypeGetBuffer(view);
}
function getViewByteOffset(view) {
  return isTypedArray(view)
    ? TypedArrayPrototypeGetByteOffset(view)
    : DataViewPrototypeGetByteOffset(view);
}
function getViewByteLength(view) {
  return isTypedArray(view)
    ? TypedArrayPrototypeGetByteLength(view)
    : DataViewPrototypeGetByteLength(view);
}

let debug = debuglog("tls", (fn) => {
  debug = fn;
});

function canonicalizeIP(ip) {
  return op_tls_canonicalize_ipv4_address(ip);
}

function getDefaultProtocolVersions() {
  const tls = lazyTls().default;
  return {
    minVersion: tls.DEFAULT_MIN_VERSION,
    maxVersion: tls.DEFAULT_MAX_VERSION,
  };
}

const kTLSSessionStatePrefix = Buffer.from("\0nodejs:tls:session:2\0");
const kTLSServerSessionPrefix = Buffer.from("\0nodejs:tls:server-session:2\0");

function wrapServerSessionState(session, servername) {
  const nameBuf = Buffer.from(servername || "", "utf8");
  const nameLen = Buffer.allocUnsafe(2);
  nameLen.writeUInt16BE(nameBuf.length, 0);
  // deno-lint-ignore deno-internal/prefer-primordials
  return Buffer.concat([
    kTLSServerSessionPrefix,
    nameLen,
    nameBuf,
    session,
  ]);
}

function unwrapServerSessionState(session) {
  if (typeof session === "string") {
    session = Buffer.from(session, "latin1");
  } else if (!Buffer.isBuffer(session) && isArrayBufferView(session)) {
    session = Buffer.from(
      getViewBuffer(session),
      getViewByteOffset(session),
      getViewByteLength(session),
    );
  }
  if (
    !Buffer.isBuffer(session) ||
    session.length < kTLSServerSessionPrefix.length + 2 ||
    Buffer.compare(
        session.subarray(0, kTLSServerSessionPrefix.length),
        kTLSServerSessionPrefix,
      ) !== 0
  ) {
    return undefined;
  }
  const start = kTLSServerSessionPrefix.length;
  const nameLen = session.readUInt16BE(start);
  const nameStart = start + 2;
  const nameEnd = nameStart + nameLen;
  if (session.length < nameEnd) {
    return undefined;
  }
  return {
    // deno-lint-ignore deno-internal/prefer-primordials
    servername: session.toString("utf8", nameStart, nameEnd),
    session: session.subarray(nameEnd),
  };
}

function makeRawServerSession(raw) {
  if (!raw || raw.length === 0) {
    return Buffer.from([0x30, 0x00]);
  }
  if (raw[0] === 0x30) {
    return raw;
  }
  const len = raw.length;
  let header;
  if (len < 0x80) {
    header = Buffer.from([0x30, len]);
  } else if (len < 0x100) {
    header = Buffer.from([0x30, 0x81, len]);
  } else {
    header = Buffer.from([0x30, 0x82, (len >> 8) & 0xff, len & 0xff]);
  }
  // deno-lint-ignore deno-internal/prefer-primordials
  return Buffer.concat([header, raw]);
}

function getSessionServerIdentity(options, socket) {
  return options?.servername ||
    options?.host ||
    options?.socket?._host ||
    socket?._parent?._host ||
    "localhost";
}

function wrapSessionState(session, options, authorized, socket) {
  if (!Buffer.isBuffer(session) || options?.isServer) {
    return session;
  }
  const servername = Buffer.from(
    getSessionServerIdentity(options, socket),
    "utf8",
  );
  const flags = Buffer.from([authorized ? 1 : 0]);
  const servernameLength = Buffer.allocUnsafe(2);
  servernameLength.writeUInt16BE(servername.length, 0);
  // deno-lint-ignore deno-internal/prefer-primordials
  return Buffer.concat([
    kTLSSessionStatePrefix,
    flags,
    servernameLength,
    servername,
    session,
  ]);
}

function unwrapSessionState(session) {
  if (
    !Buffer.isBuffer(session) ||
    session.length < kTLSSessionStatePrefix.length + 3 ||
    Buffer.compare(
        session.subarray(0, kTLSSessionStatePrefix.length),
        kTLSSessionStatePrefix,
      ) !== 0
  ) {
    return undefined;
  }
  const start = kTLSSessionStatePrefix.length;
  const flags = session[start];
  const servernameLength = session.readUInt16BE(start + 1);
  const servernameStart = start + 3;
  const servernameEnd = servernameStart + servernameLength;
  if (session.length < servernameEnd) {
    return undefined;
  }
  return {
    // deno-lint-ignore deno-internal/prefer-primordials
    servername: session.toString("utf8", servernameStart, servernameEnd),
    authorized: (flags & 1) !== 0,
    session: session.subarray(servernameEnd),
  };
}

function getSessionForReuse(session, options, socket) {
  if (typeof session === "string") {
    session = Buffer.from(session, "latin1");
  }
  if (options?.isServer) {
    return session;
  }
  if (!Buffer.isBuffer(session) && isArrayBufferView(session)) {
    session = Buffer.from(
      getViewBuffer(session),
      getViewByteOffset(session),
      getViewByteLength(session),
    );
  }
  const wrapped = unwrapSessionState(session);
  if (wrapped !== undefined) {
    const servername = getSessionServerIdentity(options, socket);
    if (wrapped.servername !== servername) {
      debug(
        "ignore session for %s: authenticated for %s",
        servername,
        wrapped.servername,
      );
      return undefined;
    }
    if (!wrapped.authorized && options?.rejectUnauthorized !== false) {
      debug(
        "ignore unauthorized session for verified client connection to %s",
        servername,
      );
      return undefined;
    }
    return wrapped.session;
  }
  if (Buffer.isBuffer(session) && options?.rejectUnauthorized !== false) {
    debug(
      "ignore raw session for verified client connection to %s",
      getSessionServerIdentity(options, socket),
    );
    return undefined;
  }
  return session;
}

function emitPendingSession(socket) {
  const sessions = socket[kPendingSession];
  socket[kPendingSession] = null;
  if (sessions) {
    const opts = socket[kConnectOptions] || socket._tlsOptions;
    for (let i = 0; i < sessions.length; i++) {
      socket.emit(
        "session",
        wrapSessionState(sessions[i], opts, socket.authorized, socket),
      );
    }
  }
}

// A new client session arrived (a TLS 1.2 handshake, or a TLS 1.3
// NewSessionTicket). Like Node, hold it until the server's identity was
// checked in onConnectSecure. Signature matches Node's (sessionId, session).
function onnewsessionclient(sessionId, session) {
  const owner = this._owner;
  if (!owner) return;
  const raw = session !== undefined ? session : sessionId;
  if (!raw) return;
  const buf = Buffer.from(
    getViewBuffer(raw),
    getViewByteOffset(raw),
    getViewByteLength(raw),
  );
  owner._session = buf;
  if (owner[kIsVerified]) {
    const opts = owner[kConnectOptions] || owner._tlsOptions;
    owner.emit(
      "session",
      wrapSessionState(buf, opts, owner.authorized, owner),
    );
  } else {
    if (!owner[kPendingSession]) owner[kPendingSession] = [];
    ArrayPrototypePush(owner[kPendingSession], buf);
  }
}

function onkeylog(line) {
  const owner = this._owner;
  if (!owner || !line) return;
  const buf = Buffer.from(
    getViewBuffer(line),
    getViewByteOffset(line),
    getViewByteLength(line),
  );
  owner.emit("keylog", buf);
  if (
    owner._tlsOptions?.isServer &&
    owner._tlsOptions.server &&
    owner._tlsOptions.server.listenerCount("keylog") > 0
  ) {
    owner._tlsOptions.server.emit("keylog", buf, owner);
  }
}

function onocspresponse(resp) {
  const owner = this._owner;
  if (!owner) return;
  const buf = resp
    ? Buffer.from(
      getViewBuffer(resp),
      getViewByteOffset(resp),
      getViewByteLength(resp),
    )
    : null;
  owner.emit("OCSPResponse", buf);
}

function toBufferLike(value) {
  if (!value) {
    return undefined;
  }
  if (typeof value === "string") {
    return Buffer.from(value);
  }
  if (isArrayBufferView(value)) {
    return Buffer.from(
      getViewBuffer(value),
      getViewByteOffset(value),
      getViewByteLength(value),
    );
  }
  return undefined;
}

function getContextCertValue(socket) {
  const context = socket._acceptedContext ??
    socket._tlsOptions?.secureContext?.context ??
    socket._tlsOptions?.secureContext;
  let cert = context?.cert ?? socket._tlsOptions?.cert;
  if (ArrayIsArray(cert)) {
    cert = cert[0];
  }
  return toBufferLike(cert);
}

function getContextCAValue(socket) {
  const context = socket._acceptedContext ??
    socket._tlsOptions?.secureContext?.context ??
    socket._tlsOptions?.secureContext;
  return context?.ca ?? socket._tlsOptions?.ca;
}

function setIssuerCertificate(cert, issuer) {
  if (issuer) {
    ObjectDefineProperty(cert, "issuerCertificate", {
      __proto__: null,
      configurable: true,
      enumerable: true,
      value: issuer,
      writable: false,
    });
  }
  return cert;
}

const pemCertificatePattern = new SafeRegExp(
  "-----BEGIN CERTIFICATE-----[\\s\\S]*?-----END CERTIFICATE-----",
  "g",
);

function splitPEMCertificates(value) {
  const str = typeof value === "string" ? value : String(value);
  return StringPrototypeMatch(str, pemCertificatePattern) ?? [];
}

function toLegacyCACertificates(ca) {
  if (!ca) {
    return [];
  }
  const values = ArrayIsArray(ca) ? ca : [ca];
  const certs = [];
  for (const value of new SafeArrayIterator(values)) {
    if (typeof value === "string") {
      for (const pem of new SafeArrayIterator(splitPEMCertificates(value))) {
        ArrayPrototypePush(certs, new X509Certificate(pem).toLegacyObject());
      }
    } else {
      const input = toBufferLike(value) ?? value;
      ArrayPrototypePush(certs, new X509Certificate(input).toLegacyObject());
    }
  }
  return certs;
}

function sameDistinguishedName(a, b) {
  return JSONStringify(a) === JSONStringify(b);
}

function completePeerCertificateChainFromCA(lastCert, ca) {
  const caCerts = toLegacyCACertificates(ca);
  let current = lastCert;
  for (;;) {
    if (
      !current?.issuer ||
      sameDistinguishedName(current.subject, current.issuer)
    ) {
      return current;
    }
    const issuer = ArrayPrototypeFind(
      caCerts,
      (cert) => sameDistinguishedName(cert.subject, current.issuer),
    );
    if (!issuer) {
      return current;
    }
    current.issuerCertificate = issuer;
    current = issuer;
  }
}

function getPeerCertificateChain(handle) {
  return handle?.getPeerCertificateChain?.()?.certificates ?? null;
}

function buildPeerLegacyCertificate(socket) {
  const handle = socket._handle;
  const cert = handle?.getPeerCertificate?.(true);
  if (!cert) {
    return {};
  }
  if (cert.raw && !Buffer.isBuffer(cert.raw)) {
    cert.raw = Buffer.from(
      getViewBuffer(cert.raw),
      getViewByteOffset(cert.raw),
      getViewByteLength(cert.raw),
    );
  }

  const chain = getPeerCertificateChain(handle);
  if (chain?.length) {
    let current = cert;
    const seen = cert.fingerprint256 ? [cert.fingerprint256] : [];
    for (let i = 1; i < chain.length; i++) {
      const issuer = new X509Certificate(chain[i]).toLegacyObject();
      if (
        issuer.fingerprint256 &&
        ArrayPrototypeIncludes(seen, issuer.fingerprint256)
      ) {
        continue;
      }
      if (issuer.fingerprint256) {
        ArrayPrototypePush(seen, issuer.fingerprint256);
      }
      current.issuerCertificate = issuer;
      current = issuer;
    }
    current = completePeerCertificateChainFromCA(
      current,
      getContextCAValue(socket),
    );
    // Self-signed root: issuerCertificate points to itself (matches Node.js)
    if (
      current.subject && current.issuer &&
      sameDistinguishedName(current.subject, current.issuer)
    ) {
      current.issuerCertificate = current;
    }
  }

  return translatePeerCertificate(cert) || {};
}

// ---------------------------------------------------------------------------
// TLSWrap callbacks - called on the native TLSWrap handle (this === handle)
// ---------------------------------------------------------------------------

function onhandshakedone() {
  debug("client onhandshakedone");
  const owner = this._owner;
  if (owner) owner._finishInit();
}

function onerror(err) {
  const owner = this._owner;
  if (!owner) return;

  debug(
    "%s onerror %s had? %j",
    owner._tlsOptions?.isServer ? "server" : "client",
    err,
    owner._hadError,
  );

  if (owner._hadError) return;
  owner._hadError = true;

  // For JS-stream transports (e.g. duplexPair), synchronously flush any
  // pending fatal TLS alert buffered by rustls before destroy() tears down
  // the underlying stream so the peer receives the alert instead of silently
  // hanging (deferring via _flushEncOut loses the race against destroy()).
  if (typeof this._flushEncOut === "function") {
    const alert = typeof this.drainEncOut === "function"
      ? this.drainEncOut()
      : null;
    if (
      alert && getViewByteLength(alert) > 0 && this._parentWrap?.stream &&
      !this._parentWrap.stream.destroyed &&
      !this._parentWrap.stream.writableEnded
    ) {
      try {
        this._parentWrap.stream.write(new Uint8Array(alert));
      } catch {
        // Ignore write errors on an already-closed transport.
      }
    } else {
      this._flushEncOut();
    }
  }

  // Snapshot peer address and handle before destroy() clears `_handle` so
  // `remoteAddress`/`remoteFamily`/`remotePort` and `getProtocol()` remain
  // readable inside 'error' / 'tlsClientError' listeners, then clear before
  // 'close' fires (matching Node's `_closeAfterHandlingError`).
  if (typeof owner._getpeername === "function") {
    owner._getpeername();
  }
  owner._closingHandle = owner._handle;
  owner._closeAfterHandlingError = true;
  owner.destroy(err);
}

// ---------------------------------------------------------------------------
// initRead - start data flowing from the TLSWrap handle
// ---------------------------------------------------------------------------
function initRead(tlsSocket, socket) {
  debug(
    "%s initRead",
    tlsSocket._tlsOptions?.isServer ? "server" : "client",
    "handle?",
    !!tlsSocket._handle,
    "buffered?",
    !!socket && socket.readableLength,
  );
  if (!tlsSocket._handle) return;

  // If the underlying socket already has buffered data, feed it to TLSWrap
  if (socket?.readableLength) {
    let buf;
    while ((buf = socket.read()) !== null) {
      tlsSocket._handle.receive(buf);
    }
  }

  tlsSocket.read(0);
}

// ---------------------------------------------------------------------------
// TLSSocket - the main class
// ---------------------------------------------------------------------------

function TLSSocket(socket, opts) {
  const tlsOptions = { ...opts };

  if (tlsOptions.ALPNProtocols) {
    convertALPNProtocols(tlsOptions.ALPNProtocols, tlsOptions);
  }

  this._tlsOptions = tlsOptions;
  this._secureEstablished = false;
  this._securePending = false;
  this._newSessionPending = false;
  this._controlReleased = false;
  this._started = false;
  this._closingHandle = null;
  this._keyCertContext = null;
  this.secureConnecting = true;
  this._SNICallback = null;
  this.servername = null;
  this.alpnProtocol = null;
  this.authorized = false;
  this.authorizationError = null;
  this[kRes] = null;
  this[kSecureContext] = null;
  this[kIsVerified] = false;
  this[kPendingSession] = null;
  this._session = null;

  let wrap;
  let handle;

  if (socket) {
    if (
      ObjectPrototypeIsPrototypeOf(net.Socket.prototype, socket) &&
      socket._handle
    ) {
      // If the handle is a native TCP or Pipe, we can attach directly.
      // For other handles (e.g. TLSWrap from another TLS connection),
      // wrap via JSStreamSocket so TLSWrap gets a JS stream interface.
      const h = socket._handle;
      if (
        ObjectPrototypeIsPrototypeOf(TCP.prototype, h) ||
        ObjectPrototypeIsPrototypeOf(Pipe.prototype, h)
      ) {
        wrap = socket;
      } else {
        wrap = new JSStreamSocket(socket);
      }
    } else {
      wrap = new JSStreamSocket(socket);
    }
    handle = wrap._handle;
  } else {
    wrap = null;
  }

  // Just a documented property to make secure sockets
  // distinguishable from regular ones.
  this.encrypted = true;

  // Validate SNICallback early (before _wrapHandle eagerly inits TLS)
  if (tlsOptions.isServer && tlsOptions.SNICallback) {
    validateFunction(tlsOptions.SNICallback, "options.SNICallback");
  }

  FunctionPrototypeCall(net.Socket, this, {
    handle: this._wrapHandle(wrap, handle),
    allowHalfOpen: socket ? socket.allowHalfOpen : tlsOptions.allowHalfOpen,
    autoDestroy: true,
    pauseOnCreate: tlsOptions.pauseOnConnect,
    manualStart: true,
    highWaterMark: tlsOptions.highWaterMark,
    onread: !socket ? tlsOptions.onread : null,
    signal: tlsOptions.signal,
  });

  // Proxy for API compatibility
  this.ssl = this._handle;
  this.socket = socket ?? null;

  this.on("error", this._tlsError);

  this._init(socket, wrap);

  // Implement kMaybeDestroy so that onStreamRead (stream_base_commons.ts)
  // can auto-destroy the socket when EOF is received. Without this, the
  // native TCP handle keeps a ref on the event loop forever.
  this[kMaybeDestroy] = () => {
    if (!this.destroyed) {
      const rDone = this._readableState?.ended || this.readableEnded;
      const wDone = this._writableState?.finished || this.writableFinished;
      if (rDone && wDone) {
        this.destroy();
      }
    }
  };
  this.on("finish", this[kMaybeDestroy]);

  // Read on next tick so the caller has a chance to setup listeners
  nextTick(initRead, this, socket);
}
ObjectSetPrototypeOf(TLSSocket.prototype, net.Socket.prototype);
ObjectSetPrototypeOf(TLSSocket, net.Socket);

// Override kReinitializeHandle so that Happy Eyeballs (autoSelectFamily)
// re-creates the TLSWrap when falling back to a different address.
// The base Socket version replaces _handle with a raw TCP handle, which
// doesn't have TLS methods like start(). We need to re-wrap it.
TLSSocket.prototype[kReinitializeHandle] = function (handle) {
  const oldHandle = this._handle;
  // Save callbacks from the old TLSWrap that were set up by _init() and
  // _initSocketHandle(). These need to be restored on the new TLSWrap.
  const savedOnread = oldHandle?.onread;
  const savedOnhandshakedone = oldHandle?.onhandshakedone;
  const savedOnhandshakestart = oldHandle?.onhandshakestart;
  const savedOnerror = oldHandle?.onerror;
  const savedOnnewsession = oldHandle?.onnewsession;
  const savedOnkeylog = oldHandle?.onkeylog;
  const savedOnocspresponse = oldHandle?.onocspresponse;

  if (oldHandle) {
    oldHandle.close();
  }

  // Keep the same SecureContext across handle swaps (autoSelectFamily), so a
  // single-use context is shared and released only when the socket closes.
  if (this[kSecureContext] && !this._tlsOptions.secureContext) {
    this._tlsOptions.secureContext = this[kSecureContext];
  }

  // Re-wrap the new TCP handle with a TLSWrap. This creates the
  // rustls config, attaches to the TCP handle, and sets up read
  // interception + proxy methods (connect, bind, etc.).
  const tlsHandle = this._wrapHandle(null, handle);

  this._handle = tlsHandle;
  this._handle[ownerSymbol] = this;
  this.ssl = this._handle;
  this[kRes] = tlsHandle;

  // Restore callbacks on the new TLSWrap.
  if (savedOnread) this._handle.onread = savedOnread;
  if (savedOnhandshakedone) {
    this._handle.onhandshakedone = savedOnhandshakedone;
  }
  if (savedOnhandshakestart) {
    this._handle.onhandshakestart = savedOnhandshakestart;
  }
  if (savedOnerror) this._handle.onerror = savedOnerror;
  if (savedOnnewsession) this._handle.onnewsession = savedOnnewsession;
  if (savedOnkeylog) this._handle.onkeylog = savedOnkeylog;
  if (savedOnocspresponse) this._handle.onocspresponse = savedOnocspresponse;

  // Re-apply verify mode and ALPN from TLS options.
  const options = this._tlsOptions;
  const requestCert = !!options.requestCert || !options.isServer;
  const rejectUnauthorized = !!options.rejectUnauthorized;
  if (requestCert || rejectUnauthorized) {
    this._handle.setVerifyMode(requestCert, rejectUnauthorized);
  }
  if (options.ALPNProtocols) {
    this._handle.setAlpnProtocols(options.ALPNProtocols);
  }
  // Offer the session given to setSession() on the new handle too.
  if (this._session) {
    this._handle.setSession(this._session);
  }
  if (this._maxSendFragment !== undefined) {
    this._handle.setMaxSendFragment(this._maxSendFragment);
  }

  this._undestroy();
  this._sockname = undefined;
};

function closeSingleUseContext(secureContext) {
  if (
    secureContext != null && secureContext.singleUse &&
    secureContext.context != null
  ) {
    secureContext.context.close?.();
    secureContext.context = null;
  }
}

function onSocketCloseDestroySSL() {
  // Run after 'close' listeners, matching Node's setImmediate(destroySSL, this).
  lazyTimers().default.setImmediate(destroySSL, this);
  this[kRes] = null;
}

function destroySSL(self) {
  self._destroySSL();
}

tlsWrap.TLSWrap.prototype.close = function close(cb) {
  // Signal to Rust that this TLSWrap is being closed, so it won't
  // send buffered application data after a failed identity check.
  this.setClosing();

  let ssl;
  const owner = this._owner;
  if (owner) {
    ssl = owner.ssl;
    owner.ssl = null;
  }

  // deno-lint-ignore no-this-alias
  const self = this;
  const done = () => {
    if (owner && owner._closingHandle === self) {
      owner._closingHandle = null;
    }
    self.cancelWrite();
    if (ssl) {
      ssl.destroySsl();
    }
    // Close the native TCP handle to remove it from the event loop.
    if (self._nativeTcpHandle) {
      self._nativeTcpHandle.readStop();
      self._nativeTcpHandle.close();
      self._nativeTcpHandle = null;
    }
    if (cb) cb();
  };

  if (this._parentWrap) {
    if (this._parentWrap._handle === null) {
      nextTick(done);
      return;
    }

    if (this._parentWrap._handle === this._parent) {
      this._parentWrap.once("close", done);
      this._parentWrap.destroy();
      return;
    }
  }

  // Defer so callers can register "close" listeners after destroy().
  nextTick(done);
};

TLSSocket.prototype._wrapHandle = function (wrap, handle) {
  const options = this._tlsOptions;
  if (!handle) {
    handle = options.pipe
      ? new Pipe(PipeConstants.SOCKET)
      : new TCP(TCPConstants.SOCKET);
  }

  // Wrap socket's handle with TLSWrap
  const context = options.secureContext ||
    options.credentials ||
    createSecureContext(options);
  const secureContext = {
    ...(context?.context ?? context),
    rejectUnauthorized: !!options.rejectUnauthorized,
    requestCert: options.requestCert === true,
    requestOCSP: options.requestOCSP === true,
  };

  // Get the native TCP handle for attachment
  const nativeHandle = handle;

  // Derive servername for SNI. Default to host, or the wrapped socket's host.
  let servername = options.servername ?? options.host ?? wrap?._host;
  if (servername && StringPrototypeEndsWith(servername, ".")) {
    servername = StringPrototypeSlice(servername, 0, -1);
  }

  const res = tlsWrap.wrap(
    nativeHandle,
    secureContext,
    !!options.isServer,
    servername,
  );

  // If TLS initialization failed (e.g. missing cert/key), store the error
  // so it can be emitted asynchronously instead of crashing the process.
  if (res._initError) {
    this._initError = res._initError;
  }

  res._parent = handle; // C++ "wrap" object: TCPWrap, etc.
  res._parentWrap = wrap; // JS object: net.Socket, etc.
  res._secureContext = context;
  this[kSecureContext] = context;
  res.reading = handle.reading;
  res._owner = this;
  res[ownerSymbol] = this; // For onWriteComplete to find the socket
  this[kRes] = res;

  // Wrap native verifyError() (which returns a string code) so direct
  // `socket.ssl.verifyError()` calls return an Error | null, matching Node.
  const nativeVerifyError = res.verifyError;
  if (typeof nativeVerifyError === "function") {
    res.verifyError = function verifyError() {
      return makeVerifyError(FunctionPrototypeCall(nativeVerifyError, res));
    };
  }

  if (this.listenerCount("close", onSocketCloseDestroySSL) === 0) {
    this.on("close", onSocketCloseDestroySSL);
  }

  // Set ownerSymbol on the parent handle so that connect callbacks
  // (which receive the TCP handle, not the TLSWrap) can find the socket.
  // If we are wrapping a net.Socket that still needs to emit its connect
  // event, keep the raw socket as owner until that event has fired.
  if (
    !(ObjectPrototypeIsPrototypeOf(net.Socket.prototype, wrap) &&
      !wrap.remoteAddress)
  ) {
    handle[ownerSymbol] = this;
  }

  // Proxy methods from the parent TCP handle that callers expect on _handle.
  // In Node, TLSWrap is a StreamBase that delegates these to the underlying
  // stream. We proxy them explicitly here.
  const proxyMethods = [
    "setNetPermToken",
    "getsockname",
    "getpeername",
    "connect",
    "connect6",
    "bind",
    "bind6",
    "listen",
    "ref",
    "unref",
    "setNoDelay",
    "setKeepAlive",
  ];
  for (const method of new SafeArrayIterator(proxyMethods)) {
    if (typeof handle[method] === "function") {
      res[method] = FunctionPrototypeBind(handle[method], handle);
    }
  }

  // Proxy the reading property
  defineHandleReading(this, handle);

  // Proxy fd from the underlying TCP/Pipe handle (matching Node's TLSWrap.fd).
  ObjectDefineProperty(res, "fd", {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      const parent = res._nativeTcpHandle || res._parent;
      return parent && typeof parent.fd === "number" ? parent.fd : -1;
    },
  });

  // For JS streams (pull-based enc out), wrap write methods to drain
  // buffered encrypted output after each write op returns.
  if (res._flushEncOut) {
    const flush = res._flushEncOut;
    for (
      const method of new SafeArrayIterator([
        "writeBuffer",
        "writeUtf8String",
        "writeAsciiString",
        "writeLatin1String",
        "writeUcs2String",
        "writev",
      ])
    ) {
      const orig = res[method];
      if (typeof orig === "function") {
        res[method] = function (...args) {
          const ret = FunctionPrototypeApply(orig, res, args);
          flush();
          return ret;
        };
      }
    }
  }

  if (wrap) {
    wrap.on("close", () => this.destroy());
  }

  return res;
};

function defineHandleReading(socket, handle) {
  ObjectDefineProperty(handle, "reading", {
    __proto__: null,
    get: () => {
      return socket[kRes].reading;
    },
    set: (value) => {
      socket[kRes].reading = value;
    },
  });
}

TLSSocket.prototype._destroySSL = function _destroySSL() {
  if (this.ssl) {
    this.ssl.destroySsl();
    this.ssl = null;
  }
  closeSingleUseContext(this[kSecureContext]);
  this[kSecureContext] = null;
  this[kPendingSession] = null;
  this[kIsVerified] = false;
};

TLSSocket.prototype.disableRenegotiation = function disableRenegotiation() {
  // Renegotiation not supported by rustls - this is a no-op
};

TLSSocket.prototype.setKeyCert = function setKeyCert(context) {
  const sc = ObjectPrototypeIsPrototypeOf(SecureContext.prototype, context)
    ? context
    : createSecureContext(context);
  const ctx = sc?.context;
  if (!ctx || (!ctx.cert && !ctx.hasExplicitCa && !ctx.crls?.length)) {
    throw new Error("SetKeyCert");
  }
  this._keyCertContext = sc;
};

// Constructor guts - sets up callbacks on the TLSWrap handle
TLSSocket.prototype._init = function (socket, wrap) {
  const options = this._tlsOptions;
  const ssl = this._handle;
  this.server = options.server;

  debug(
    "%s _init",
    options.isServer ? "server" : "client",
    "handle?",
    !!ssl,
  );

  const requestCert = !!options.requestCert || !options.isServer;
  const rejectUnauthorized = !!options.rejectUnauthorized;

  this._requestCert = requestCert;
  this._rejectUnauthorized = rejectUnauthorized;
  if (requestCert || rejectUnauthorized) {
    ssl.setVerifyMode(requestCert, rejectUnauthorized);
  }

  ssl.onkeylog = onkeylog;

  const tlsKeylogPath = getTlsKeylogPath();
  if (tlsKeylogPath) {
    this.on("keylog", (line) => {
      try {
        lazyFs().default.appendFileSync(tlsKeylogPath, line, { mode: 0o600 });
      } catch {
        // Ignore keylog write failures (matches Node warning behavior).
      }
    });
  }

  if (options.isServer) {
    ssl.onhandshakestart = noop;
    ssl.onhandshakedone = function () {
      debug("server onhandshakedone");
      const owner = this._owner;
      if (!owner) return;
      if (owner._newSessionPending) {
        owner._securePending = true;
        return;
      }
      owner._finishInit();
    };
    ssl.onnewsession = function onnewsessionserver(sessionId, session) {
      const owner = this._owner;
      if (!owner || !sessionId || !session) return;
      const idBuf = Buffer.from(
        getViewBuffer(sessionId),
        getViewByteOffset(sessionId),
        getViewByteLength(sessionId),
      );
      const rawBuf = Buffer.from(
        getViewBuffer(session),
        getViewByteOffset(session),
        getViewByteLength(session),
      );
      owner._session = makeRawServerSession(rawBuf);
      const server = owner.server;
      if (!server || server.listenerCount("newSession") === 0) {
        return;
      }
      const servername = typeof owner.servername === "string"
        ? owner.servername
        : "";
      const wrapped = wrapServerSessionState(rawBuf, servername);
      owner._newSessionPending = true;
      this.setNewSessionPending?.(true);
      let doneCalled = false;
      const done = () => {
        if (doneCalled) return;
        doneCalled = true;
        owner._newSessionPending = false;
        if (owner.destroyed || !owner._handle) {
          this.setNewSessionPending?.(false);
          return;
        }
        if (owner._securePending) {
          owner._securePending = false;
          owner._finishInit();
        }
        if (!owner.destroyed && owner._handle) {
          owner._handle.newSessionDone?.();
          owner._handle._flushEncOut?.();
        }
      };
      try {
        server.emit("newSession", idBuf, wrapped, done);
      } catch (err) {
        owner._newSessionPending = false;
        this.setNewSessionPending?.(false);
        server.emit("error", err);
      }
    };

    // Enable Acceptor-based handshake when SNICallback, ALPNCallback,
    // OCSPRequest, resumeSession, or newSession listener is set so we can
    // intercept the ClientHello and invoke the callbacks before completing
    // the TLS handshake.
    const sniCb = options.SNICallback;
    const alpnCb = options.ALPNCallback;
    const hasOcspListener = !!(
      this.server && this.server.listenerCount("OCSPRequest") > 0
    );
    const hasResumeSessionListener = !!(
      this.server && this.server.listenerCount("resumeSession") > 0
    );
    const hasNewSessionListener = !!(
      this.server && this.server.listenerCount("newSession") > 0
    );
    if (
      sniCb || alpnCb || hasOcspListener ||
      hasResumeSessionListener || hasNewSessionListener
    ) {
      ssl.enableClientHelloCb();
      ssl.onclienthello = function () {
        const owner = this._owner;
        if (!owner || owner.destroyed) return;
        const handle = owner._handle;
        if (!handle) return;

        const servername = handle.getServername() || "";
        // Pin servername early so tlsClientError handlers see it (matches Node).
        owner.servername = servername || false;
        const alpnProtocols = handle.getClientHelloAlpn();
        const sessionIdRaw = handle.getClientHelloSessionId?.();
        const sessionId = sessionIdRaw && getViewByteLength(sessionIdRaw) > 0
          ? Buffer.from(
            getViewBuffer(sessionIdRaw),
            getViewByteOffset(sessionIdRaw),
            getViewByteLength(sessionIdRaw),
          )
          : null;

        const mergeWithDefaultContext = (sniCtx) => {
          const defaultCtx =
            (owner._tlsOptions.secureContext ?? owner[kSecureContext])?.context;
          if (!sniCtx) {
            return defaultCtx;
          }
          const ctx = sniCtx.context;
          if (!ctx) {
            return null; // Signals invalid SNI context
          }
          if (!defaultCtx) {
            return ctx;
          }
          const mergedCrls = [];
          if (defaultCtx.crls?.length) {
            ArrayPrototypePush(
              mergedCrls,
              ...new SafeArrayIterator(defaultCtx.crls),
            );
          }
          if (ctx.crls?.length) {
            ArrayPrototypePush(mergedCrls, ...new SafeArrayIterator(ctx.crls));
          }
          const hasExplicitCa = !!ctx.hasExplicitCa;
          return {
            ...defaultCtx,
            ...ctx,
            cert: ctx.cert ?? defaultCtx.cert,
            key: ctx.key ?? defaultCtx.key,
            ca: hasExplicitCa ? ctx.ca : defaultCtx.ca,
            useDefaultCA: hasExplicitCa
              ? false
              : (defaultCtx.useDefaultCA ?? true),
            hasExplicitCa: hasExplicitCa || !!defaultCtx.hasExplicitCa,
            crls: mergedCrls.length > 0 ? mergedCrls : undefined,
            minVersion: ctx.minVersion ?? defaultCtx.minVersion,
            maxVersion: ctx.maxVersion ?? defaultCtx.maxVersion,
            ecdhCurve: ctx.ecdhCurve ?? defaultCtx.ecdhCurve,
            sigalgs: ctx.sigalgs ?? defaultCtx.sigalgs,
            ciphers: ctx.ciphers ?? defaultCtx.ciphers,
            cipherSuites: ctx.ciphers != null
              ? ctx.cipherSuites
              : defaultCtx.cipherSuites,
            ticketKeys: ctx.ticketKeys ?? defaultCtx.ticketKeys,
            sessionTimeout: ctx.sessionTimeout ?? defaultCtx.sessionTimeout,
            sessionIdContext: ctx.sessionIdContext ??
              defaultCtx.sessionIdContext,
            honorCipherOrder: ctx.honorCipherOrder ??
              defaultCtx.honorCipherOrder,
            secureOptions: ctx.secureOptions ?? defaultCtx.secureOptions,
          };
        };

        const completeAccept = (mergedContext, selectedAlpn, ocspResp) => {
          if (owner.destroyed || !owner._handle) return;
          owner._acceptedContext = mergedContext;
          handle.finishAccept(
            mergedContext,
            selectedAlpn != null ? String(selectedAlpn) : null,
            ocspResp ?? null,
          );
          handle._flushEncOut?.();
        };

        const finish = (ctx, selectedAlpn) => {
          if (owner.destroyed) return;
          const baseCtx = mergeWithDefaultContext(ctx);
          if (ctx && baseCtx === null) {
            // ctx is not a valid SecureContext -- Node's C++ layer
            // rejects this as "Invalid SNI context". Destroy the
            // underlying TCP socket so the client sees ECONNRESET,
            // then destroy the TLS socket with an error which
            // triggers the "tlsClientError" event via onSocketTLSError.
            const rawSocket = owner._parent || handle._parentWrap;
            if (rawSocket && typeof rawSocket.destroy === "function") {
              rawSocket.destroy();
            }
            owner.destroy(new Error("Invalid SNI context"));
            return;
          }
          if (!baseCtx) {
            owner.destroy(new Error("No SecureContext available"));
            return;
          }
          const mergedContext = {
            ...baseCtx,
            requestCert: owner._tlsOptions.requestCert === true,
            rejectUnauthorized: !!owner._tlsOptions.rejectUnauthorized,
          };

          // Handle server-side OCSPRequest event if listeners exist.
          if (
            owner.server &&
            owner.server.listenerCount("OCSPRequest") > 0 &&
            mergedContext.cert
          ) {
            const pems = splitPEMCertificates(mergedContext.cert);
            const leafDer = pems.length > 0
              ? new X509Certificate(pems[0]).raw
              : null;
            let issuerDer = pems.length > 1
              ? new X509Certificate(pems[1]).raw
              : null;
            if (!issuerDer && mergedContext.ca) {
              const caVals = ArrayIsArray(mergedContext.ca)
                ? mergedContext.ca
                : [mergedContext.ca];
              for (const cv of new SafeArrayIterator(caVals)) {
                const caPems = splitPEMCertificates(cv);
                if (caPems.length > 0) {
                  issuerDer = new X509Certificate(caPems[0]).raw;
                  break;
                }
              }
            }
            let ocspOnce = false;
            try {
              owner.server.emit(
                "OCSPRequest",
                leafDer,
                issuerDer,
                (err, resp) => {
                  if (ocspOnce || owner.destroyed) return;
                  ocspOnce = true;
                  if (err) {
                    owner.destroy(err);
                    return;
                  }
                  const respBuf = resp ? toBufferLike(resp) : null;
                  completeAccept(mergedContext, selectedAlpn, respBuf);
                },
              );
              return;
            } catch (err) {
              owner.destroy(err);
              return;
            }
          }

          completeAccept(mergedContext, selectedAlpn, null);
        };

        const handleAlpn = (sniCtx) => {
          if (owner.destroyed) return;
          let selectedAlpn = null;
          owner._keyCertContext = null;
          if (alpnCb && alpnProtocols.length > 0) {
            const protocols = ArrayFrom(alpnProtocols);
            try {
              selectedAlpn = FunctionPrototypeCall(alpnCb, owner, {
                servername,
                protocols,
              });
            } catch (err) {
              owner.destroy(err);
              return;
            }
            if (selectedAlpn == null) {
              // Callback returned undefined/null -- reject ALPN.
              owner.destroy();
              return;
            }
            selectedAlpn = String(selectedAlpn);
            if (!ArrayPrototypeIncludes(protocols, selectedAlpn)) {
              owner.destroy(new ERR_TLS_ALPN_CALLBACK_INVALID_RESULT());
              return;
            }
          }
          finish(owner._keyCertContext || sniCtx, selectedAlpn);
        };

        const runSni = () => {
          if (owner.destroyed) return;
          // Node only invokes SNICallback when the ClientHello actually
          // contains a servername (empty servername skips SNICallback).
          if (sniCb && servername !== "") {
            try {
              sniCb(servername, (err, ctx) => {
                if (owner.destroyed) return;
                if (err) {
                  owner.destroy(err);
                  return;
                }
                handleAlpn(ctx);
              });
            } catch (err) {
              owner.destroy(err);
            }
          } else {
            handleAlpn(null);
          }
        };

        if (
          sessionId &&
          owner.server &&
          owner.server.listenerCount("resumeSession") > 0
        ) {
          let resumeOnce = false;
          try {
            owner.server.emit("resumeSession", sessionId, (err, data) => {
              if (resumeOnce || owner.destroyed || !owner._handle) return;
              resumeOnce = true;
              if (err) {
                owner.destroy(err);
                return;
              }
              if (data != null) {
                const unwrapped = unwrapServerSessionState(data);
                if (unwrapped !== undefined) {
                  if (unwrapped.servername === servername) {
                    handle.setResumedSession?.(sessionId, unwrapped.session);
                  }
                } else {
                  let rawBuf = null;
                  if (typeof data === "string") {
                    rawBuf = Buffer.from(data, "latin1");
                  } else if (Buffer.isBuffer(data)) {
                    rawBuf = data;
                  } else if (isArrayBufferView(data)) {
                    rawBuf = Buffer.from(
                      getViewBuffer(data),
                      getViewByteOffset(data),
                      getViewByteLength(data),
                    );
                  }
                  if (rawBuf && rawBuf.length > 0) {
                    handle.setResumedSession?.(sessionId, rawBuf);
                  }
                }
              }
              runSni();
            });
          } catch (err) {
            owner.destroy(err);
          }
        } else {
          runSni();
        }
      };
    }
  } else {
    ssl.onhandshakestart = noop;
    ssl.onhandshakedone = onhandshakedone;
    ssl.onnewsession = onnewsessionclient;
    ssl.onocspresponse = onocspresponse;

    if (options.session) {
      const session = getSessionForReuse(options.session, options, this);
      if (session !== undefined) {
        const buf = Buffer.from(session);
        this._session = buf;
        ssl.setSession(buf);
      }
    }
  }

  if (options.ALPNProtocols) {
    ssl.setAlpnProtocols(options.ALPNProtocols);
  }

  ssl.onerror = onerror;

  // Set SNICallback (already validated in constructor)
  if (options.isServer && options.SNICallback) {
    this._SNICallback = options.SNICallback;
  }

  if (options.handshakeTimeout > 0) {
    this[kHandshakeTimer] = core.createSystemTimer(
      () => {
        core.cancelTimer(this[kHandshakeTimer]);
        this[kHandshakeTimer] = null;
        this._handleTimeout();
      },
      options.handshakeTimeout,
    );
  }

  if (
    wrap === socket &&
    ObjectPrototypeIsPrototypeOf(net.Socket.prototype, socket)
  ) {
    this._parent = socket;

    this.connecting = socket.connecting || !socket._handle;
    socket.once("connect", () => {
      if (this.destroyed) {
        return;
      }

      this.connecting = false;
      const finishAttach = () => {
        if (this.destroyed) {
          return;
        }
        // If the original socket created its own TCP handle during
        // connect() (because it had no handle when we wrapped it),
        // re-attach the TLS wrap to the socket's actual TCP handle.
        if (ssl && socket._handle && ssl._nativeTcpHandle !== socket._handle) {
          const nativeHandle = socket._handle;
          ssl._attachNativeHandle(nativeHandle);
          nativeHandle[ownerSymbol] = this;
        } else if (ssl && socket._handle) {
          socket._handle[ownerSymbol] = this;
          ssl._installNativeOnread?.(socket._handle);
        }
        nextTick(() => {
          if (!this.destroyed) {
            this.emit("connect");
          }
        });
      };
      // If writes were queued on the plain net.Socket before passing it to
      // TLSSocket/tls.connect, let those writes drain on the raw TCP handle
      // before taking over ownerSymbol and sending the TLS ClientHello.
      if (socket.writableLength > 0) {
        socket.write(Buffer.alloc(0), finishAttach);
      } else {
        finishAttach();
      }
    });
  } else if (ObjectPrototypeIsPrototypeOf(net.Socket.prototype, socket)) {
    // Wrapped via JSStreamSocket (e.g. TLS-over-TLS inception). Do not
    // try to attach the inner socket's TLSWrap handle as a native TCPWrap.
    this._parent = socket;
    this.connecting = false;
  }

  if (wrap) {
    wrap.on("error", (err) => this._emitTLSError(err));
  } else {
    assert(!socket);
    this.connecting = true;
    // If the user creates `new tls.TLSSocket()` directly and calls
    // `.connect(port)` without going through `tls.connect()`, start the TLS
    // handshake automatically once the underlying TCP connection establishes.
    if (!options.isServer) {
      this.once("connect", () => {
        if (!this.destroyed && !this._started) {
          this._start();
        }
      });
    }
  }

  // Auto-start server-side TLS when the underlying socket is already
  // connected. This handles the STARTTLS pattern where a plain TCP socket
  // is wrapped with `new TLSSocket(socket, { isServer: true })` after a
  // plaintext exchange (SMTP, IMAP, XMPP, PostgreSQL, etc.).
  // Use nextTick so the caller can attach event listeners first.
  // Client-side sockets are started by tls.connect() instead.
  if (options.isServer && wrap && !this.connecting) {
    nextTick(() => {
      if (!this.destroyed) this._start();
    });
  }
};

TLSSocket.prototype.renegotiate = function (options, callback) {
  validateObject(options, "options");
  if (callback !== undefined) {
    validateFunction(callback, "callback");
  }
  if (this.destroyed) {
    return;
  }
  // Renegotiation is unsupported by BoringSSL/rustls.
  if (callback) {
    const err = new Error(
      "TLS session renegotiation is unsupported by this TLS implementation",
    );
    err.code = "ERR_TLS_RENEGOTIATION_UNSUPPORTED";
    nextTick(callback, err);
  }
  return false;
};

TLSSocket.prototype.exportKeyingMaterial = function exportKeyingMaterial(
  length,
  label,
  context,
) {
  validateUint32(length, "length", true);
  validateString(label, "label");
  if (context !== undefined) {
    validateBuffer(context, "context");
  }
  if (!this._secureEstablished || !this._handle) {
    throw new ERR_TLS_INVALID_STATE();
  }
  const out = this._handle.exportKeyingMaterial(
    length,
    label,
    context !== undefined ? context : null,
  );
  if (!out) {
    throw new ERR_TLS_INVALID_STATE();
  }
  return Buffer.from(
    getViewBuffer(out),
    getViewByteOffset(out),
    getViewByteLength(out),
  );
};

TLSSocket.prototype.setMaxSendFragment = function setMaxSendFragment(size) {
  validateInt32(size, "size");
  // Like Node, the handle answers 1 when the size is in OpenSSL's range
  // (512..16384) and 0 otherwise. Kept so a re-created handle (Happy
  // Eyeballs) gets it too.
  const ok = this._handle.setMaxSendFragment(size) === 1;
  if (ok) this._maxSendFragment = size;
  return ok;
};

TLSSocket.prototype._handleTimeout = function () {
  this._emitTLSError(new ERR_TLS_HANDSHAKE_TIMEOUT());
};

TLSSocket.prototype._emitTLSError = function (err) {
  const e = this._tlsError(err);
  if (e) this.emit("error", e);
};

TLSSocket.prototype._tlsError = function (err) {
  this.emit("_tlsError", err);
  if (this._controlReleased) return err;
  return null;
};

TLSSocket.prototype._releaseControl = function () {
  if (this._controlReleased) return false;
  this._controlReleased = true;
  this.removeListener("error", this._tlsError);
  return true;
};

TLSSocket.prototype._finishInit = function () {
  if (!this._handle) return;

  try {
    const alpnOut = {};
    this._handle.getAlpnNegotiatedProtocol(alpnOut);
    this.alpnProtocol = alpnOut.alpnProtocol || false;
    if (this.servername === null) {
      const sni = this._handle.getServername?.();
      if (sni !== undefined && sni !== null && sni !== "") {
        this.servername = sni;
      } else if (this._tlsOptions?.isServer) {
        this.servername = false;
      } else {
        this.servername = this._tlsOptions?.servername ?? null;
      }
    }
  } catch (_e) {
    // getAlpnNegotiatedProtocol/getServername may not be available
  }

  debug(
    "%s _finishInit",
    this._tlsOptions?.isServer ? "server" : "client",
    "handle?",
    !!this._handle,
    "alpn",
    this.alpnProtocol,
    "servername",
    this.servername,
  );

  this._secureEstablished = true;
  this._tlsUpgraded = true;
  if (this._tlsOptions?.isServer && !this._session) {
    this._session = Buffer.from([0x30, 0x00]);
  }
  if (this[kHandshakeTimer]) {
    core.cancelTimer(this[kHandshakeTimer]);
    this[kHandshakeTimer] = null;
  }
  this.emit("secure");
};

TLSSocket.prototype._start = function () {
  debug(
    "%s _start",
    this._tlsOptions?.isServer ? "server" : "client",
    "handle?",
    !!this._handle,
    "connecting?",
    this.connecting,
  );
  if (this.connecting) {
    this.once("connect", this._start);
    return;
  }

  if (!this._handle) return;
  this._started = true;

  // If TLS init failed (e.g. unsupported protocol on client side),
  // emit the error and tear down instead of proceeding with the handshake.
  if (this._initError) {
    const err = this._initError;
    this._initError = null;
    this.destroy(err);
    return;
  }

  this._handle.start();

  // For JS streams, drain any encrypted output produced by start()
  // (e.g. TLS ClientHello). This is pull-based: Rust buffers the data
  // and JS flushes it after the op returns.
  if (this._handle._flushEncOut) {
    this._handle._flushEncOut();
  }

  // Start reading on the underlying native TCP handle so that encrypted
  // data flows to the TLSWrap via the JS onread interceptor.
  const tcpHandle = this._handle._nativeTcpHandle;
  if (tcpHandle) {
    // readStart caches the onread callback on first call. If it was already
    // called (e.g. by net.Socket.resume), we need to stop and restart to
    // pick up the new interceptor callback.
    tcpHandle.readStop();
    tcpHandle.readStart();
  }

  // Kick-start the TLS readable side. During start(), the handshake cycle
  // may have received and processed a close_notify (peer called end() before
  // we set up event listeners). The decrypted EOF is buffered in pending_eof
  // because inner.onread wasn't set yet. Call readStart() directly on the
  // TLSWrap to install onread and flush any pending data/EOF.
  if (this._handle) {
    this._handle.readStart();
  }
};

TLSSocket.prototype.setServername = function (name) {
  if (typeof name !== "string") {
    throw new ERR_INVALID_ARG_TYPE("name", "string", name);
  }
  if (this._tlsOptions?.isServer) {
    throw new ERR_TLS_SNI_FROM_SERVER();
  }
  this._handle?.setServername(name);
};

TLSSocket.prototype.setSession = function (session) {
  const raw = session
    ? getSessionForReuse(
      session,
      this[kConnectOptions] || this._tlsOptions,
      this,
    )
    : undefined;
  this._session = raw ? Buffer.from(raw) : null;
  // The buffer names a session the native layer keeps (see
  // ext/node/ops/tls_session.rs). The native layer offers it only to a
  // connection whose server name matches the one it was issued for, and
  // onConnectSecure still runs checkServerIdentity() on a resumed session.
  if (this._handle?.setSession) {
    this._handle.setSession(this._session ?? Buffer.alloc(0));
  }
};

TLSSocket.prototype.getTLSTicket = function getTLSTicket() {
  const ticket = this._handle?.getTLSTicket?.();
  return ticket
    ? Buffer.from(
      getViewBuffer(ticket),
      getViewByteOffset(ticket),
      getViewByteLength(ticket),
    )
    : undefined;
};

TLSSocket.prototype.getPeerCertificate = function (detailed) {
  if (!this._handle) {
    return null;
  }
  if (!detailed) {
    const cert = this._handle.getPeerCertificate(false);
    return translatePeerCertificate(cert) || {};
  }
  return buildPeerLegacyCertificate(this);
};

TLSSocket.prototype.getCertificate = function () {
  const cert = getContextCertValue(this);
  if (!cert) {
    return this._handle ? {} : null;
  }
  return translatePeerCertificate(
    new X509Certificate(cert).toLegacyObject(),
  ) ||
    {};
};

TLSSocket.prototype.getEphemeralKeyInfo = function () {
  if (!this._handle || this._tlsOptions?.isServer) {
    return null;
  }
  const out = {};
  return this._handle.getEphemeralKeyInfo?.(out) === 0 ? out : {};
};

TLSSocket.prototype.getSharedSigalgs = function getSharedSigalgs() {
  if (!this._handle) {
    return null;
  }
  // BoringSSL's SSL_get_shared_sigalgs() always returns an empty list.
  return [];
};

TLSSocket.prototype.isSessionReused = function () {
  if (this._handle?.isSessionReused) {
    return this._handle.isSessionReused();
  }
  return false;
};

// Proxy TLSSocket handle methods
function makeSocketMethodProxy(name) {
  return function socketMethodProxy(...args) {
    if (this._handle) {
      const method = this._handle[name];
      return method != null
        ? FunctionPrototypeApply(method, this._handle, args)
        : undefined;
    }
    return null;
  };
}

TLSSocket.prototype.getCipher = function getCipher() {
  if (!this._handle) {
    return null;
  }
  const out = {};
  return this._handle.getCipher(out) === 0 ? out : null;
};

TLSSocket.prototype.getProtocol = function getProtocol() {
  const handle = this._handle || this._closingHandle;
  if (!handle) {
    return null;
  }
  const out = {};
  return handle.getProtocol(out) === 0 ? out.protocol : null;
};

TLSSocket.prototype.getFinished = function getFinished() {
  const data = this._handle?.getFinished();
  return data
    ? Buffer.from(
      getViewBuffer(data),
      getViewByteOffset(data),
      getViewByteLength(data),
    )
    : undefined;
};

TLSSocket.prototype.getPeerFinished = function getPeerFinished() {
  const data = this._handle?.getPeerFinished();
  return data
    ? Buffer.from(
      getViewBuffer(data),
      getViewByteOffset(data),
      getViewByteLength(data),
    )
    : undefined;
};

TLSSocket.prototype.getSession = function getSession() {
  if (!this._session) return null;
  return wrapSessionState(
    this._session,
    this[kConnectOptions] || this._tlsOptions,
    this.authorized,
    this,
  );
};

TLSSocket.prototype.getPeerX509Certificate = function getPeerX509Certificate() {
  const chain = getPeerCertificateChain(this._handle);
  if (!chain?.length) {
    return undefined;
  }
  const leaf = new X509Certificate(chain[0]);
  let current = leaf;
  for (let i = 1; i < chain.length; i++) {
    const issuer = new X509Certificate(chain[i]);
    setIssuerCertificate(current, issuer);
    current = issuer;
  }
  return leaf;
};

TLSSocket.prototype.getX509Certificate = function getX509Certificate() {
  const cert = getContextCertValue(this);
  return cert ? new X509Certificate(cert) : undefined;
};

ArrayPrototypeForEach(["enableTrace"], (method) => {
  TLSSocket.prototype[method] = makeSocketMethodProxy(method);
});

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

function makeVerifyError(code) {
  if (!code) return null;
  if (typeof code !== "string") return code;
  const message = {
    CERT_HAS_EXPIRED: "certificate has expired",
    CERT_NOT_YET_VALID: "certificate is not yet valid",
    CERT_REVOKED: "certificate revoked",
    CERT_SIGNATURE_FAILURE: "certificate signature failure",
    DEPTH_ZERO_SELF_SIGNED_CERT: "self-signed certificate",
    INVALID_PURPOSE: "unsupported certificate purpose",
    PATH_LENGTH_EXCEEDED: "path length constraint exceeded",
    SELF_SIGNED_CERT_IN_CHAIN: "self-signed certificate in certificate chain",
    UNABLE_TO_GET_ISSUER_CERT: "unable to get issuer certificate",
    UNABLE_TO_GET_ISSUER_CERT_LOCALLY:
      "unable to get local issuer certificate (if this certificate is trusted by your system, try running Node.js with --use-system-ca)",
    UNABLE_TO_VERIFY_LEAF_SIGNATURE:
      "unable to verify the first certificate (if this certificate is trusted by your system, try running Node.js with --use-system-ca)",
    UNHANDLED_CRITICAL_EXTENSION: "unhandled critical extension",
    UNSPECIFIED: "Issuer has name constraints but leaf has no SANs",
  }[code] ?? code;
  const err = new Error(message);
  err.code = code;
  return err;
}

function onServerSocketSecure() {
  if (this._requestCert) {
    const verifyError = makeVerifyError(this._handle.verifyError());
    if (verifyError) {
      this.authorizationError = verifyError.code;

      if (this._rejectUnauthorized) {
        this.destroy();
        return;
      }
    } else if (this._handle.getPeerCertificate(false) == null) {
      // `rejectUnauthorized: false` lets the handshake complete even when
      // the client presented no certificate. rustls only invokes the
      // client cert verifier when a cert is actually presented, so
      // `verifyError()` is empty in this case. Match Node's behaviour
      // and surface "no client cert" as an authorization error rather
      // than reporting `authorized = true`.
      this.authorizationError = "UNABLE_TO_GET_ISSUER_CERT";
      if (this._rejectUnauthorized) {
        this.destroy();
        return;
      }
    } else {
      this.authorized = true;
    }
  }

  if (!this.destroyed && this._releaseControl()) {
    debug("server emit secureConnection");
    this.secureConnecting = false;
    this._tlsOptions.server.emit("secureConnection", this);
  }
}

function onSocketTLSError(err) {
  if (!this._controlReleased && !this[kErrorEmitted]) {
    this[kErrorEmitted] = true;
    debug("server emit tlsClientError:", err);
    this._tlsOptions.server.emit("tlsClientError", err, this);
  }
}

function onSocketClose(err) {
  if (err) return;
  if (!this._controlReleased && !this[kErrorEmitted]) {
    this[kErrorEmitted] = true;
    const connReset = connResetException("socket hang up");
    this._tlsOptions.server.emit("tlsClientError", connReset, this);
  }
}

// Match a servername against the [pattern, context] pairs from addContext().
// Returns a SecureContext if found, null otherwise (use default).
// Patterns can be exact ("a.example.com") or wildcard ("*.test.com").
function matchContextByServername(contexts, servername) {
  if (!servername || contexts.length === 0) return null;
  const name = StringPrototypeToLowerCase(servername);
  for (let i = contexts.length - 1; i >= 0; i--) {
    const pair = contexts[i];
    const pattern = pair[0];
    const ctx = pair[1];
    const pat = StringPrototypeToLowerCase(pattern);
    if (pat === name) {
      return ObjectPrototypeIsPrototypeOf(SecureContext.prototype, ctx)
        ? ctx
        : createSecureContext(ctx);
    }
    // Wildcard match: "*.test.com" matches "b.test.com" but not
    // "a.b.test.com" (only one level).
    if (StringPrototypeStartsWith(pat, "*.")) {
      const suffix = StringPrototypeSlice(pat, 1); // ".test.com"
      if (
        StringPrototypeEndsWith(name, suffix) &&
        StringPrototypeIndexOf(name, ".") === name.length - suffix.length
      ) {
        return ObjectPrototypeIsPrototypeOf(SecureContext.prototype, ctx)
          ? ctx
          : createSecureContext(ctx);
      }
    }
  }
  return null;
}

function tlsConnectionListener(rawSocket) {
  debug("net.Server.on(connection): new TLSSocket");
  // When addContext() has been called but no explicit SNICallback is set,
  // provide a default callback that matches servernames against _contexts.
  // This mirrors Node's native OpenSSL SNI callback behavior.
  let sniCallback = this._SNICallback;
  if (!sniCallback && this._contexts.length > 0) {
    const contexts = this._contexts;
    sniCallback = (servername, cb) => {
      cb(null, matchContextByServername(contexts, servername));
    };
  }
  const socket = new TLSSocket(rawSocket, {
    secureContext: this._sharedCreds,
    isServer: true,
    server: this,
    requestCert: this.requestCert,
    rejectUnauthorized: this.rejectUnauthorized,
    ALPNProtocols: this.ALPNProtocols,
    ALPNCallback: this.ALPNCallback,
    SNICallback: sniCallback,
    pauseOnConnect: this.pauseOnConnect,
    handshakeTimeout: this._handshakeTimeout,
  });

  // Validate PSK identity hint length (OpenSSL/BoringSSL PSK_MAX_IDENTITY_LEN = 128).
  if (
    typeof this.pskIdentityHint === "string" &&
    Buffer.byteLength(this.pskIdentityHint, "utf8") > 128
  ) {
    const err = new Error("Failed to set PSK identity hint");
    err.code = "ERR_TLS_PSK_SET_IDENTITY_HINT_FAILED";
    this.emit("tlsClientError", err, socket);
    socket.destroy();
    rawSocket.destroy();
    return;
  }

  // TLS init can fail synchronously (e.g. missing cert/key, unsupported
  // protocol).  Emit as tlsClientError like Node does for handshake
  // failures instead of letting it surface as an uncaught exception.
  if (socket._initError) {
    const err = socket._initError;
    socket._initError = null;
    this.emit("tlsClientError", err, rawSocket);
    socket.destroy();
    rawSocket.destroy();
    return;
  }

  // Start the TLS handshake for server-side sockets
  socket._start();

  socket.on("secure", onServerSocketSecure);

  socket[kErrorEmitted] = false;
  socket.on("close", onSocketClose);
  socket.on("_tlsError", onSocketTLSError);
  socket.on("error", onSocketTLSError);
}

function Server(options, listener) {
  if (!ObjectPrototypeIsPrototypeOf(Server.prototype, this)) {
    return new Server(options, listener);
  }

  if (typeof options === "function") {
    listener = options;
    options = kEmptyObject;
  } else if (options == null || typeof options === "object") {
    options ??= kEmptyObject;
  } else {
    throw new ERR_INVALID_ARG_TYPE("options", "object", options);
  }

  this._contexts = [];
  this.requestCert = options.requestCert === true;
  this.rejectUnauthorized = options.rejectUnauthorized !== false;
  if (options.pskIdentityHint !== undefined) {
    validateString(options.pskIdentityHint, "options.pskIdentityHint");
    this.pskIdentityHint = options.pskIdentityHint;
  }

  if (options.ALPNProtocols) {
    if (options.ALPNCallback) {
      throw new ERR_TLS_ALPN_CALLBACK_WITH_PROTOCOLS();
    }
    convertALPNProtocols(options.ALPNProtocols, this);
  }

  if (options.sessionTimeout != null) {
    validateInt32(
      options.sessionTimeout,
      "options.sessionTimeout",
      0,
    );
  }

  if (options.ticketKeys != null) {
    if (!isArrayBufferView(options.ticketKeys)) {
      throw new ERR_INVALID_ARG_TYPE(
        "options.ticketKeys",
        ["Buffer", "TypedArray", "DataView"],
        options.ticketKeys,
      );
    }
    if (getViewByteLength(options.ticketKeys) !== 48) {
      throw new ERR_INVALID_ARG_VALUE(
        "options.ticketKeys",
        getViewByteLength(options.ticketKeys),
        "must be exactly 48 bytes",
      );
    }
  }
  // Like Node, a server without ticketKeys gets random per-server keys.
  this._ticketKeys = options.ticketKeys == null
    ? randomTicketKeys()
    : Buffer.from(
      getViewBuffer(options.ticketKeys),
      getViewByteOffset(options.ticketKeys),
      getViewByteLength(options.ticketKeys),
    );

  this.setSecureContext(options);

  if (options.handshakeTimeout != null) {
    validateNumber(options.handshakeTimeout, "options.handshakeTimeout");
  }
  this._handshakeTimeout = options.handshakeTimeout || (120 * 1000);

  this._SNICallback = options.SNICallback;

  if (this._SNICallback) {
    validateFunction(this._SNICallback, "options.SNICallback");
  }

  if (options.ALPNCallback) {
    validateFunction(options.ALPNCallback, "options.ALPNCallback");
    this.ALPNCallback = options.ALPNCallback;
  }

  // Constructor call
  FunctionPrototypeCall(net.Server, this, options, tlsConnectionListener);

  if (listener) {
    this.on("secureConnection", listener);
  }
}

ObjectSetPrototypeOf(Server.prototype, net.Server.prototype);
ObjectSetPrototypeOf(Server, net.Server);

Server.prototype[SymbolFor("nodejs.rejection")] = function (
  err,
  event,
  sock,
) {
  if (event === "secureConnection" || event === "connection") {
    sock?.destroy(err);
  } else {
    this.emit("error", err);
  }
};

Server.prototype.setSecureContext = function (options) {
  validateObject(options, "options");
  const useVersionDefaults = !options.secureProtocol && !options.minVersion &&
    !options.maxVersion;
  const defaults = useVersionDefaults
    ? getDefaultProtocolVersions()
    : undefined;

  // Server always has a default sessionIdContext (matching Node's wrap.js),
  // unlike a raw `new tls.TLSSocket({ isServer: true, secureContext })`.
  const sessionIdContext = options.sessionIdContext ?? "deno-tls-server";

  this._sharedCreds = createSecureContext({
    allowPartialTrustChain: options.allowPartialTrustChain,
    ca: options.ca,
    cert: options.cert,
    ciphers: options.ciphers,
    clientCertEngine: options.clientCertEngine,
    crl: options.crl,
    dhparam: options.dhparam,
    ecdhCurve: options.ecdhCurve,
    honorCipherOrder: options.honorCipherOrder !== undefined
      ? !!options.honorCipherOrder
      : true,
    key: options.key,
    maxVersion: options.maxVersion ?? defaults?.maxVersion,
    minVersion: options.minVersion ?? defaults?.minVersion,
    passphrase: options.passphrase,
    pfx: options.pfx,
    privateKeyEngine: options.privateKeyEngine,
    privateKeyIdentifier: options.privateKeyIdentifier,
    secureOptions: options.secureOptions,
    secureProtocol: options.secureProtocol,
    sessionIdContext,
    sessionTimeout: options.sessionTimeout,
    sigalgs: options.sigalgs,
    ticketKeys: options.ticketKeys,
  });
  applyServerSessionOptions(this, options);
};

function randomTicketKeys() {
  const keys = Buffer.alloc(48);
  op_node_fill_random(keys);
  return keys;
}

// The native server config reads the ticket keys and session lifetime from
// the context it is built from (ext/node/ops/tls_session.rs).
function applyServerSessionOptions(server, options) {
  const context = server._sharedCreds?.context;
  if (!context) return;
  if (options.ticketKeys != null || server._ticketKeys === undefined) {
    server._ticketKeys = options.ticketKeys == null
      ? randomTicketKeys()
      : Buffer.from(
        getViewBuffer(options.ticketKeys),
        getViewByteOffset(options.ticketKeys),
        getViewByteLength(options.ticketKeys),
      );
  }
  context.ticketKeys = server._ticketKeys;
  if (options.sessionTimeout != null) {
    context.sessionTimeout = options.sessionTimeout;
  }
}

Server.prototype.addContext = function (servername, context) {
  if (!servername) {
    throw new ERR_TLS_REQUIRED_SERVER_NAME();
  }
  const sc = ObjectPrototypeIsPrototypeOf(SecureContext.prototype, context)
    ? context
    : createSecureContext(context);
  ArrayPrototypePush(this._contexts, [servername, sc]);
};

Server.prototype.getTicketKeys = function getTicketKeys() {
  return Buffer.from(this._ticketKeys);
};

Server.prototype.setTicketKeys = function setTicketKeys(keys) {
  if (!isArrayBufferView(keys)) {
    throw new ERR_INVALID_ARG_TYPE(
      "keys",
      ["Buffer", "TypedArray", "DataView"],
      keys,
    );
  }
  if (getViewByteLength(keys) !== 48) {
    throw new Error("Session ticket keys must be a 48-byte buffer");
  }
  this._ticketKeys = Buffer.from(
    getViewBuffer(keys),
    getViewByteOffset(keys),
    getViewByteLength(keys),
  );
  if (this._sharedCreds?.context) {
    this._sharedCreds.context.ticketKeys = this._ticketKeys;
  }
};

// ---------------------------------------------------------------------------
// connect
// ---------------------------------------------------------------------------

function onConnectEnd() {
  if (!this._hadError) {
    const options = this[kConnectOptions];
    this._hadError = true;
    const error = connResetException(
      "Client network socket disconnected " +
        "before secure TLS connection was " +
        "established",
    );
    error.path = options.path;
    error.host = options.host;
    error.port = options.port;
    error.localAddress = options.localAddress;
    this.destroy(error);
  }
}

function onConnectSecure() {
  const options = this[kConnectOptions];

  let verifyError = makeVerifyError(this._handle.verifyError());

  // Verify that server's identity matches its certificate's names.
  // Run this even on resumed sessions: rustls defers NotValidForName to
  // the JS layer, so a name-mismatched handshake can succeed at the TLS
  // layer (and have its session cached) before checkServerIdentity()
  // destroys it. Re-running here ensures a later resumption of that
  // session can't bypass the hostname check.
  if (!verifyError) {
    const hostname = options.servername ||
      options.host ||
      options.socket?._host ||
      "localhost";
    const cert = this.getPeerCertificate(true);
    verifyError = options.checkServerIdentity(hostname, cert);
  }

  if (verifyError) {
    this.authorized = false;
    this.authorizationError = verifyError.code || verifyError.message;

    if (options.rejectUnauthorized !== false) {
      this.destroy(verifyError);
      return;
    }
    debug(
      "client emit secureConnect. rejectUnauthorized: %s, " +
        "authorizationError: %s",
      options.rejectUnauthorized,
      this.authorizationError,
    );
  } else {
    this.authorized = true;
    debug("client emit secureConnect. authorized:", this.authorized);
  }

  // A TLS 1.3 server sends its tickets after the handshake, so a session can
  // still be missing here. Node's getSession() then returns a session that
  // can't resume; this one names no session the native layer keeps, so
  // setSession() with it offers nothing.
  if (!this._session && this.getProtocol() === "TLSv1.3") {
    this._session = Buffer.from("deno-tls13-unresumable-session");
  }

  this.secureConnecting = false;
  this.emit("secureConnect");

  this[kIsVerified] = true;
  emitPendingSession(this);

  this.removeListener("end", onConnectEnd);
}

function normalizeConnectArgs(listArgs) {
  const args = net._normalizeArgs(listArgs);
  const options = args[0];
  const cb = args[1];

  if (listArgs[1] !== null && typeof listArgs[1] === "object") {
    ObjectAssign(options, listArgs[1]);
  } else if (listArgs[2] !== null && typeof listArgs[2] === "object") {
    ObjectAssign(options, listArgs[2]);
  }

  return cb ? [options, cb] : [options];
}

function connect(...args) {
  const tlsMod = lazyTls().default;
  const defaultCiphers = tlsMod?.DEFAULT_CIPHERS ?? DEFAULT_CIPHERS;
  const makeSecureContext = tlsMod?.createSecureContext ?? createSecureContext;

  if (args.length === 0) {
    makeSecureContext({ ciphers: defaultCiphers });
  }
  args = normalizeConnectArgs(args);
  let options = args[0];
  const cb = args[1];
  const allowUnauthorized = getAllowUnauthorized();

  options = {
    rejectUnauthorized: !allowUnauthorized,
    ciphers: defaultCiphers,
    checkServerIdentity,
    minDHSize: 1024,
    ...options,
  };

  if (!options.secureProtocol && !options.minVersion && !options.maxVersion) {
    const defaults = getDefaultProtocolVersions();
    options.minVersion = defaults.minVersion;
    options.maxVersion = defaults.maxVersion;
  }

  if (!options.keepAlive) {
    options.singleUse = true;
  }

  validateFunction(
    options.checkServerIdentity,
    "options.checkServerIdentity",
  );
  validateNumber(options.minDHSize, "options.minDHSize", 1);

  // Reject IP addresses in servername (RFC 6066)
  if (options.servername && net.isIP(options.servername)) {
    throw new ERR_INVALID_ARG_VALUE(
      "options.servername",
      options.servername,
      "must not be an IP address",
    );
  }

  const context = options.secureContext || makeSecureContext(options);

  // Default servername to host for SNI (matches Node.js behavior)
  if (!options.servername && options.host && !net.isIP(options.host)) {
    options.servername = options.host;
  }

  const tlssock = new TLSSocket(options.socket, {
    allowHalfOpen: options.allowHalfOpen,
    pipe: !!options.path,
    secureContext: context,
    isServer: false,
    requestCert: true,
    rejectUnauthorized: options.rejectUnauthorized !== false,
    ALPNProtocols: options.ALPNProtocols,
    requestOCSP: options.requestOCSP,
    highWaterMark: options.highWaterMark,
    host: options.host,
    servername: options.servername,
    onread: options.onread,
    signal: options.signal,
  });

  options.rejectUnauthorized = options.rejectUnauthorized !== false;

  tlssock[kConnectOptions] = options;

  // Apply the session before the connection can start so it is offered
  // when rustls creates the ClientConnection in start().
  if (options.session) {
    tlssock.setSession(options.session);
  }

  if (cb) {
    tlssock.once("secureConnect", cb);
  }

  if (!options.socket) {
    if (options.timeout) {
      tlssock.setTimeout(options.timeout);
    }
    tlssock.connect(options, tlssock._start);
  }

  tlssock._releaseControl();

  if (options.servername) {
    tlssock.setServername(options.servername);
  }

  if (options.socket) {
    tlssock._start();
  }

  tlssock.on("secure", onConnectSecure);
  tlssock.prependListener("end", onConnectEnd);

  return tlssock;
}

function getAllowUnauthorized() {
  return op_get_env_no_permission_check("NODE_TLS_REJECT_UNAUTHORIZED") ===
    "0";
}

function createServer(options, listener) {
  return new Server(options, listener);
}

// ---------------------------------------------------------------------------
// checkServerIdentity - certificate hostname verification
// ---------------------------------------------------------------------------

const jsonStringPattern = new SafeRegExp(
  '^"(?:[^"\\\\\\u0000-\\u001f]|\\\\(?:["\\\\/bfnrt]|u[0-9a-fA-F]{4}))*"',
);

const fqdnDotPattern = new SafeRegExp("[.]$");
const upperCasePattern = new SafeRegExp("[A-Z]", "g");
const nonAsciiPattern = new SafeRegExp("[^\\u0021-\\u007F]", "u");
// An ASCII host that may be a non-canonical IPv4 spelling: octal / hex /
// short / decimal forms ("0177.0.0.1", "0x7f.0.0.1", "127.1", "2130706433").
const numericHostPattern = new SafeRegExp("^[0-9a-fx.]+$", "i");

function splitEscapedAltNames(altNames) {
  const result = [];
  let currentToken = "";
  let offset = 0;
  while (offset !== altNames.length) {
    const nextSep = StringPrototypeIndexOf(altNames, ",", offset);
    const nextQuote = StringPrototypeIndexOf(altNames, '"', offset);
    if (nextQuote !== -1 && (nextSep === -1 || nextQuote < nextSep)) {
      currentToken += StringPrototypeSubstring(altNames, offset, nextQuote);
      const match = RegExpPrototypeExec(
        jsonStringPattern,
        StringPrototypeSubstring(altNames, nextQuote),
      );
      if (!match) {
        const err = new Error("Invalid alt name format");
        err.code = "ERR_TLS_CERT_ALTNAME_FORMAT";
        throw err;
      }
      currentToken += JSONParse(match[0]);
      offset = nextQuote + match[0].length;
    } else if (nextSep !== -1) {
      currentToken += StringPrototypeSubstring(altNames, offset, nextSep);
      ArrayPrototypePush(result, currentToken);
      currentToken = "";
      offset = nextSep + 2;
    } else {
      currentToken += StringPrototypeSubstring(altNames, offset);
      offset = altNames.length;
    }
  }
  ArrayPrototypePush(result, currentToken);
  return result;
}

function unfqdn(host) {
  return StringPrototypeReplace(host, fqdnDotPattern, "");
}

function toLowerCase(c) {
  return StringFromCharCode(32 + StringPrototypeCharCodeAt(c, 0));
}

function splitHost(host) {
  return StringPrototypeSplit(
    StringPrototypeReplace(unfqdn(host), upperCasePattern, toLowerCase),
    ".",
  );
}

function check(hostParts, pattern, wildcards) {
  if (!pattern) return false;

  const patternParts = splitHost(pattern);

  if (hostParts.length !== patternParts.length) return false;
  if (ArrayPrototypeIncludes(patternParts, "")) return false;

  const isBad = (s) => RegExpPrototypeTest(nonAsciiPattern, s);
  if (ArrayPrototypeSome(patternParts, isBad)) return false;

  for (let i = hostParts.length - 1; i > 0; i -= 1) {
    if (hostParts[i] !== patternParts[i]) return false;
  }

  const hostSubdomain = hostParts[0];
  const patternSubdomain = patternParts[0];
  const patternSubdomainParts = StringPrototypeSplit(
    patternSubdomain,
    "*",
    3,
  );

  if (
    patternSubdomainParts.length === 1 ||
    StringPrototypeIncludes(patternSubdomain, "xn--")
  ) {
    return hostSubdomain === patternSubdomain;
  }

  if (!wildcards) return false;
  if (patternSubdomainParts.length > 2) return false;
  if (patternParts.length <= 2) return false;

  const prefix = patternSubdomainParts[0];
  const suffix = patternSubdomainParts[1];
  if (prefix.length + suffix.length > hostSubdomain.length) return false;
  if (!StringPrototypeStartsWith(hostSubdomain, prefix)) return false;
  if (!StringPrototypeEndsWith(hostSubdomain, suffix)) return false;

  return true;
}

function checkServerIdentity(hostname, cert) {
  const subject = cert.subject;
  const altNames = cert.subjectaltname;
  const dnsNames = [];
  const ips = [];

  hostname = "" + hostname;
  let hostnameIP = hostname;
  if (
    StringPrototypeStartsWith(hostname, "[") &&
    StringPrototypeEndsWith(hostname, "]")
  ) {
    const inner = StringPrototypeSlice(hostname, 1, -1);
    if (net.isIP(inner) === 6) {
      hostnameIP = inner;
    }
  }

  // Node normalizes every host with domainToASCII() (the WHATWG host parser:
  // IDNA mapping plus IPv4 canonicalization). Keep the op off the common
  // all-ASCII handshake path: an ASCII host needs it only when it could be a
  // non-canonical IPv4 spelling (numericHostPattern), since check()
  // lowercases on its own and rejects non-ASCII patterns.
  const hostnameASCII = RegExpPrototypeTest(nonAsciiPattern, hostname) ||
      RegExpPrototypeTest(numericHostPattern, hostname)
    ? domainToASCII(hostname)
    : hostname;

  // Remove trailing dots for error messages and matching.
  hostname = unfqdn(hostname);
  const hostnameASCIIWithoutFQDN = unfqdn(hostnameASCII);
  const hostnameIsIP = net.isIP(hostnameIP);
  const hostnameASCIIIsIP = net.isIP(hostnameASCIIWithoutFQDN);

  // Reject hostnames containing WHATWG forbidden host code points so the
  // certificate is never validated against a shortened host that was not
  // requested. IP literals are exempt because IPv6 uses "[", "]" and ":".
  if (
    !hostnameIsIP &&
    RegExpPrototypeTest(
      // deno-lint-ignore no-control-regex
      new SafeRegExp(/[\u0000\u0009\u000A\u000D\u0020#%/:<>?@[\]\\^|]/),
      hostname,
    )
  ) {
    return new ERR_TLS_CERT_ALTNAME_INVALID(
      "Host contains a forbidden host code point",
      hostname,
      cert,
    );
  }

  if (altNames) {
    const splitAltNames = StringPrototypeIncludes(altNames, '"')
      ? splitEscapedAltNames(altNames)
      : StringPrototypeSplit(altNames, ", ");
    ArrayPrototypeForEach(splitAltNames, (name) => {
      if (StringPrototypeStartsWith(name, "DNS:")) {
        ArrayPrototypePush(dnsNames, StringPrototypeSlice(name, 4));
      } else if (StringPrototypeStartsWith(name, "IP Address:")) {
        ArrayPrototypePush(
          ips,
          canonicalizeIP(StringPrototypeSlice(name, 11)),
        );
      }
    });
  }

  // Non-canonical IP address spellings can be interpreted differently by
  // domainToASCII() and the operating system resolver. Reject them instead of
  // validating a certificate against an address that may not be the peer
  // (CVE-2026-105483: "127.0.0.1" in fullwidth digits, U+FF11 U+FF12 U+FF17,
  // or with an ideographic full stop, U+3002, fell through to the DNS-name
  // path as "127.0.0.1" and matched a DNS SAN or CN;
  // CVE-2026-106069 / -106072: "0127.0.0.1" is 87.0.0.1 to the URL parser
  // and 127.0.0.1 to some resolvers).
  if (!hostnameIsIP && hostnameASCIIIsIP) {
    return new ERR_TLS_CERT_ALTNAME_INVALID(
      "Host is a non-canonical IP address",
      hostname,
      cert,
    );
  }

  let valid = false;
  let reason = "Unknown reason";

  // An IP literal must not be IDNA-normalized: domainToASCII() returns '' for
  // an IPv6 literal (it is not a domain), so matching against the normalized
  // host would skip IP-SAN matching for IPv6 entirely. Match IP hosts against
  // the hostname as given; net.isIP() rejects non-ASCII, so there is no IDNA
  // confusion to guard against here.
  if (hostnameIsIP) {
    valid = ArrayPrototypeIncludes(ips, canonicalizeIP(hostnameIP));
    if (!valid) {
      reason = `IP: ${hostname} is not in the cert's list: ` +
        ArrayPrototypeJoin(ips, ", ");
    }
  } else if (dnsNames.length > 0 || subject?.CN) {
    // Match on the IDNA-normalized host: splitHost() only splits on U+002E,
    // but IDNA also maps U+3002, U+FF0E and U+FF61 to a label separator, so
    // "foo<U+3002>bar.example.com" must be seen as the four-label
    // "foo.bar.example.com" rather than a single label matching "*".
    // domainToASCII() returns '' for a host IDNA rejects; that empty host is
    // then matched by no pattern, which is the intended fail-closed outcome.
    const hostParts = splitHost(hostnameASCII);
    const wildcard = (pattern) => check(hostParts, pattern, true);

    if (dnsNames.length > 0) {
      valid = ArrayPrototypeSome(dnsNames, wildcard);
      if (!valid) {
        reason =
          `Host: ${hostname}. is not in the cert's altnames: ${altNames}`;
      }
    } else {
      const cn = subject.CN;

      if (ArrayIsArray(cn)) {
        valid = ArrayPrototypeSome(cn, wildcard);
      } else if (cn) {
        valid = wildcard(cn);
      }

      if (!valid) {
        reason = `Host: ${hostname}. is not cert's CN: ${cn}`;
      }
    }
  } else {
    reason = "Cert does not contain a DNS name";
  }

  if (!valid) {
    return new ERR_TLS_CERT_ALTNAME_INVALID(reason, hostname, cert);
  }
}

// Order matters. Mirrors ALL_CIPHER_SUITES from rustls/src/suites.rs but
// using openssl cipher names instead.
const DEFAULT_CIPHERS = ArrayPrototypeJoin([
  // TLSv1.3 suites (by their TLS 1.3 names: `ciphers` is honoured, and
  // OpenSSL's AES256-GCM-SHA384 / AES128-GCM-SHA256 are TLS 1.2 RSA suites,
  // which left a default context offering TLS 1.3 with ChaCha20 only)
  "TLS_AES_256_GCM_SHA384",
  "TLS_AES_128_GCM_SHA256",
  "TLS_CHACHA20_POLY1305_SHA256",
  // TLSv1.2 suites
  "ECDHE-ECDSA-AES256-GCM-SHA384",
  "ECDHE-ECDSA-AES128-GCM-SHA256",
  "ECDHE-ECDSA-CHACHA20-POLY1305",
  "ECDHE-RSA-AES256-GCM-SHA384",
  "ECDHE-RSA-AES128-GCM-SHA256",
  "ECDHE-RSA-CHACHA20-POLY1305",
], ":");

return {
  checkServerIdentity,
  connect,
  createServer,
  DEFAULT_CIPHERS,
  Server,
  TLSSocket,
  unfqdn,
  default: {
    TLSSocket,
    connect,
    createServer,
    checkServerIdentity,
    DEFAULT_CIPHERS,
    Server,
    unfqdn,
  },
};
})();
