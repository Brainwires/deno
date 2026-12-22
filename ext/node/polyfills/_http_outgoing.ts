// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

// deno-lint-ignore-file no-explicit-any

import { core, primordials } from "ext:core/mod.js";
const {
  Array,
  ArrayIsArray,
  ArrayPrototypeJoin,
  ArrayPrototypePush,
  ArrayPrototypePushApply,
  ArrayPrototypeShift,
  ArrayPrototypeUnshift,
  FunctionPrototypeBind,
  FunctionPrototypeCall,
  MathFloor,
  NumberPrototypeToString,
  ObjectCreate,
  ObjectDefineProperties,
  ObjectDefineProperty,
  ObjectKeys,
  ObjectPrototypeIsPrototypeOf,
  ObjectSetPrototypeOf,
  ObjectValues,
  SafeRegExp,
  SafeSet,
  String,
  StringPrototypeToLowerCase,
  StringPrototypeToString,
  Symbol,
  SymbolIterator,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
} = primordials;
const { getDefaultHighWaterMark } = core.loadExtScript(
  "ext:deno_node/internal/streams/state.js",
);
const assert = core.loadExtScript(
  "ext:deno_node/internal/assert.mjs",
);
const { EventEmitter: EE } = core.loadExtScript("ext:deno_node/_events.mjs");
import { Stream } from "node:stream";
const { deprecate } = core.loadExtScript("ext:deno_node/util.ts");
import type { Socket } from "node:net";
const {
  kNeedDrain,
  kOutHeaders,
  utcDate,
} = core.loadExtScript("ext:deno_node/internal/http.ts");
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
import {
  _checkInvalidHeaderChar as checkInvalidHeaderChar,
  _checkIsHttpToken as checkIsHttpToken,
  chunkExpression as RE_TE_CHUNKED,
  isLenient,
} from "node:_http_common";
const {
  defaultTriggerAsyncIdScope,
  symbols,
} = core.loadExtScript("ext:deno_node/internal/async_hooks.ts");
const { async_id_symbol } = symbols;
const {
  ERR_HTTP_BODY_NOT_ALLOWED,
  ERR_HTTP_CONTENT_LENGTH_MISMATCH,
  ERR_HTTP_HEADERS_SENT,
  ERR_HTTP_INVALID_HEADER_VALUE,
  ERR_HTTP_TRAILER_INVALID,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_INVALID_CHAR,
  ERR_INVALID_HTTP_TOKEN,
  ERR_METHOD_NOT_IMPLEMENTED,
  ERR_STREAM_ALREADY_FINISHED,
  ERR_STREAM_CANNOT_PIPE,
  ERR_STREAM_DESTROYED,
  ERR_STREAM_NULL_VALUES,
  ERR_STREAM_WRITE_AFTER_END,
  ERR_UNKNOWN_ENCODING,
  errnoException,
  hideStackFrames,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const {
  kLastWriteWasAsync,
  streamBaseState,
} = core.loadExtScript("ext:deno_node/internal_binding/stream_wrap.ts");
const {
  validateObject,
  validateOneOf,
  validateString,
} = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);
const { isUint8Array } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);

const { debuglog } = core.loadExtScript(
  "ext:deno_node/internal/util/debuglog.ts",
);
let debug = debuglog("http", (fn) => {
  debug = fn;
});

const HIGH_WATER_MARK = getDefaultHighWaterMark();

export const kUniqueHeaders = Symbol("kUniqueHeaders");
export const kHighWaterMark = Symbol("kHighWaterMark");
const kCorked = Symbol("corked");
const kSocket = Symbol("kSocket");
const kChunkedBuffer = Symbol("kChunkedBuffer");
const kChunkedLength = Symbol("kChunkedLength");
const kBytesWritten = Symbol("kBytesWritten");
const kWritableFinished = Symbol("kWritableFinished");
const kEndCallbacks = Symbol("kEndCallbacks");
const kFlushError = Symbol("kFlushError");
const kErrored = Symbol("kErrored");
const kLenientCache = Symbol("kLenientCache");
export const kRejectNonStandardBodyWrites = Symbol(
  "kRejectNonStandardBodyWrites",
);
// denext: set once a body byte has been handed to the message (`write()`,
// `end(chunk)`); `node:http`'s client never retries such a request on a
// stale keep-alive socket (the server may already have taken the body).
export const kBodyWritten = Symbol("kBodyWritten");

const nop = () => {};

const RE_CONN_CLOSE = new SafeRegExp(/(?:^|\W)close(?:$|\W)/i);

function isCookieField(s: string) {
  return s.length === 6 && StringPrototypeToLowerCase(s) === "cookie";
}

function isContentDispositionField(s: string) {
  return s.length === 19 &&
    StringPrototypeToLowerCase(s) === "content-disposition";
}

function isLenientHeaderValidation(msg: any) {
  if (msg.httpValidation !== undefined) {
    return msg.httpValidation !== "strict";
  }
  const serverHttpValidation = msg.req?.socket?.server?.httpValidation;
  if (serverHttpValidation !== undefined) {
    return serverHttpValidation !== "strict";
  }
  if (typeof msg.insecureHTTPParser === "boolean") {
    return msg.insecureHTTPParser;
  }
  const serverOption = msg.req?.socket?.server?.insecureHTTPParser;
  if (typeof serverOption === "boolean") {
    return serverOption;
  }
  return isLenient();
}

export function OutgoingMessage(options?: any) {
  FunctionPrototypeCall(Stream, this);

  this[kHighWaterMark] = options?.highWaterMark ?? getDefaultHighWaterMark();
  this[kRejectNonStandardBodyWrites] = options?.rejectNonStandardBodyWrites ??
    false;

  // Queue that holds all currently pending data, until the response will be
  // assigned to the socket (until it will its turn in the HTTP pipeline).
  this.outputData = [];

  // `outputSize` is an approximate measure of how much data is queued on this
  // response. `_onPendingData` will be invoked to update similar global
  // per-connection counter. That counter will be used to pause/unpause the
  // TCP socket and HTTP Parser and thus handle the backpressure.
  this.outputSize = 0;

  this.writable = true;
  this.destroyed = false;

  this._last = false;
  this.chunkedEncoding = false;
  this.shouldKeepAlive = true;
  this.maxRequestsOnConnectionReached = false;
  this._defaultKeepAlive = true;
  this.useChunkedEncodingByDefault = true;
  this.sendDate = false;
  this._removedConnection = false;
  this._removedContLen = false;
  this._removedTE = false;

  this._contentLength = null;
  this._hasBody = true;
  this._trailer = "";
  this[kNeedDrain] = false;

  this.finished = false;
  this._headerSent = false;
  this[kCorked] = 0;
  this._closed = false;

  this[kSocket] = null;
  this._header = null;
  this[kOutHeaders] = null;

  this._keepAliveTimeout = 0;

  this._onPendingData = nop;

  this.strictContentLength = false;
  this[kBytesWritten] = 0;
  // Set here, not first in `write_`, so every message keeps one hidden class
  // (denext, DENEXT.md item 621).
  this[kBodyWritten] = false;
  this[kChunkedBuffer] = [];
  this[kChunkedLength] = 0;
  this[kWritableFinished] = false;
  this[kEndCallbacks] = null;
  this[kFlushError] = null;
  this[kErrored] = null;
  this[kLenientCache] = null;

  this._bodyWriter = null;
}

ObjectSetPrototypeOf(OutgoingMessage.prototype, Stream.prototype);
ObjectSetPrototypeOf(OutgoingMessage, Stream);

ObjectDefineProperties(OutgoingMessage.prototype, {
  _isLenientHeaderValidation: {
    __proto__: null,
    value: function _isLenientHeaderValidation() {
      this[kLenientCache] ??= isLenientHeaderValidation(this);
      return this[kLenientCache];
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  errored: {
    __proto__: null,
    get: function errored() {
      return this[kErrored];
    },
    enumerable: true,
    configurable: true,
  },
  writableFinished: {
    __proto__: null,
    get: function writableFinished() {
      return this[kWritableFinished];
    },
    enumerable: true,
    configurable: true,
  },
  writableObjectMode: {
    __proto__: null,
    get: function writableObjectMode() {
      return false;
    },
    enumerable: true,
    configurable: true,
  },
  writableLength: {
    __proto__: null,
    get: function writableLength() {
      let bufferedLength = this[kChunkedLength];
      if (bufferedLength !== 0) {
        bufferedLength += NumberPrototypeToString(bufferedLength, 16).length +
          4 +
          (!this._headerSent && this._header !== null
            ? this._header.length
            : 0);
      }
      return this.outputSize + bufferedLength +
        (this[kSocket] ? this[kSocket].writableLength : 0);
    },
    enumerable: true,
    configurable: true,
  },
  writableHighWaterMark: {
    __proto__: null,
    get: function writableHighWaterMark() {
      return this[kSocket]
        ? this[kSocket].writableHighWaterMark
        : this[kHighWaterMark] || HIGH_WATER_MARK;
    },
    enumerable: true,
    configurable: true,
  },
  writableCorked: {
    __proto__: null,
    get: function writableCorked() {
      return this[kCorked];
    },
    enumerable: true,
    configurable: true,
  },
  connection: {
    __proto__: null,
    get: function connection() {
      return this[kSocket];
    },
    set: function connection(val) {
      this.socket = val;
    },
    enumerable: true,
    configurable: true,
  },
  closed: {
    __proto__: null,
    get: function closed() {
      return this._closed;
    },
    enumerable: true,
    configurable: true,
  },
  writableEnded: {
    __proto__: null,
    get: function writableEnded() {
      return this.finished;
    },
    enumerable: true,
    configurable: true,
  },
  writableNeedDrain: {
    __proto__: null,
    get: function writableNeedDrain() {
      return !this.destroyed && !this.finished && this[kNeedDrain];
    },
    enumerable: true,
    configurable: true,
  },
  cork: {
    __proto__: null,
    value: function cork() {
      // kCorked counts every cork, with or without a socket, as Node 26 does:
      // end() sets it to 1 and calls uncork() to drop it to 0, so an uncork
      // that skipped the count while a socket was attached left it at 1, and
      // the socket setter then re-corked the next socket for good (a request
      // ended before its socket connected never let its successor's bytes out
      // on a reused keep-alive socket).
      this[kCorked]++;
      if (this.socket) {
        this.socket.cork();
      }
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  uncork: {
    __proto__: null,
    value: function uncork() {
      this[kCorked]--;
      const socket = this[kSocket];
      try {
        if (this[kCorked] || this[kChunkedBuffer].length === 0) {
          return;
        }
        const len = this[kChunkedLength];
        const buf = this[kChunkedBuffer];
        if (this.destroyed || socket?.destroyed) {
          const error = this[kErrored] || socket?._writableState?.errored ||
            new ERR_STREAM_DESTROYED("write");
          for (let n = 2; n < buf.length; n += 3) {
            if (buf[n] !== nop) {
              (globalThis as any).process.nextTick(buf[n], error);
            }
          }
          buf.length = 0;
          this[kChunkedLength] = 0;
          return;
        }
        const callbacks = [];
        this._send(NumberPrototypeToString(len, 16), "latin1", null);
        this._send(crlf_buf, null, null);
        for (let n = 0; n < buf.length; n += 3) {
          this._send(buf[n + 0], buf[n + 1], null);
          ArrayPrototypePush(callbacks, buf[n + 2]);
        }
        this._send(crlf_buf, null, (err: any) => {
          for (let i = 0; i < callbacks.length; i++) {
            callbacks[i](err);
          }
          // write() returned false based on the byte length of the coalesced
          // chunks, but net.Socket counts string chunks in UTF-16 code units
          // and may stay below its own highWaterMark, so it never emits 'drain'.
          if (
            !err && this.writableNeedDrain && !this.destroyed &&
            this.writableLength === 0
          ) {
            this[kNeedDrain] = false;
            this.emit("drain");
          }
        });
        buf.length = 0;
        this[kChunkedLength] = 0;
      } finally {
        if (socket) {
          socket.uncork();
        }
      }
      if (this[kNeedDrain] && this.writableLength === 0) {
        this[kNeedDrain] = false;
        this.emit("drain");
      }
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  setTimeout: {
    __proto__: null,
    value: function setTimeout(
      msecs: number,
      callback?: (...args: unknown[]) => void,
    ) {
      if (callback) {
        this.on("timeout", callback);
      }

      if (!this.socket) {
        this.once("socket", function socketSetTimeoutOnConnect(socket: any) {
          socket.setTimeout(msecs);
        });
      } else {
        this.socket.setTimeout(msecs);
      }
      return this;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  // It's possible that the socket will be destroyed, and removed from
  // any messages, before ever calling this.  In that case, just skip
  // it, since something else is destroying this connection anyway.
  destroy: {
    __proto__: null,
    value: function destroy(error: unknown) {
      if (this.destroyed) {
        return this;
      }
      this.destroyed = true;
      this[kErrored] = error;
      if (this[kChunkedBuffer].length !== 0) {
        this[kCorked] = 1;
        this.uncork();
      }
      if (this[kEndCallbacks] !== null) {
        this[kFlushError] ??= getEndCallbackError(this);
        flushEndCallbacks(this, this[kFlushError]);
      }

      if (this.socket) {
        this.socket.destroy(error);
      } else {
        // Node 26: a message that never got a socket (a pipelined response
        // still queued behind another) closes now rather than waiting for a
        // socket that, once its connection is gone, never comes.
        (globalThis as any).process.nextTick(emitDestroyNT, this);
      }

      return this;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  setHeader: {
    __proto__: null,
    value: function setHeader(name: string, value: string) {
      if (this._header) {
        throw new ERR_HTTP_HEADERS_SENT("set");
      }
      validateHeaderName(name);
      validateHeaderValue(name, value, this._isLenientHeaderValidation());

      let headers = this[kOutHeaders];
      if (headers === null) {
        this[kOutHeaders] = headers = ObjectCreate(null);
      }

      name = StringPrototypeToString(name);
      headers[StringPrototypeToLowerCase(name)] = [name, value];
      return this;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  appendHeader: {
    __proto__: null,
    value: function appendHeader(name, value) {
      if (this._header) {
        throw new ERR_HTTP_HEADERS_SENT("append");
      }
      validateHeaderName(name);
      validateHeaderValue(name, value, this._isLenientHeaderValidation());

      name = StringPrototypeToString(name);

      const field = StringPrototypeToLowerCase(name);
      const headers = this[kOutHeaders];
      if (headers === null || !headers[field]) {
        return this.setHeader(name, value);
      }

      // Prepare the field for appending, if required
      if (!ArrayIsArray(headers[field][1])) {
        headers[field][1] = [headers[field][1]];
      }

      const existingValues = headers[field][1];
      if (ArrayIsArray(value)) {
        for (let i = 0, length = value.length; i < length; i++) {
          ArrayPrototypePush(existingValues, StringPrototypeToString(value[i]));
        }
      } else {
        ArrayPrototypePush(existingValues, StringPrototypeToString(value));
      }

      return this;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  // Returns a shallow copy of the current outgoing headers.
  getHeaders: {
    __proto__: null,
    value: function getHeaders() {
      const headers = this[kOutHeaders];
      const ret = ObjectCreate(null);
      if (headers) {
        const keys = ObjectKeys(headers);
        // Retain for(;;) loop for performance reasons
        // Refs: https://github.com/nodejs/node/pull/30958
        for (let i = 0; i < keys.length; ++i) {
          const key = keys[i];
          const val = headers[key][1];
          ret[key] = val;
        }
      }
      return ret;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  hasHeader: {
    __proto__: null,
    value: function hasHeader(name: string) {
      validateString(name, "name");
      return this[kOutHeaders] !== null &&
        !!this[kOutHeaders][StringPrototypeToLowerCase(name)];
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  removeHeader: {
    __proto__: null,
    value: function removeHeader(name: string) {
      validateString(name, "name");

      if (this._header) {
        throw new ERR_HTTP_HEADERS_SENT("remove");
      }

      const key = StringPrototypeToLowerCase(name);

      switch (key) {
        case "connection":
          this._removedConnection = true;
          break;
        case "content-length":
          this._removedContLen = true;
          break;
        case "transfer-encoding":
          this._removedTE = true;
          break;
        case "date":
          this.sendDate = false;
          break;
      }

      if (this[kOutHeaders] !== null) {
        delete this[kOutHeaders][key];
      }
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  getHeader: {
    __proto__: null,
    value: function getHeader(name: string) {
      validateString(name, "name");

      const headers = this[kOutHeaders];
      if (headers === null) {
        return;
      }

      const entry = headers[StringPrototypeToLowerCase(name)];
      return entry && entry[1];
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  // Returns an array of the names of the current outgoing headers.
  getHeaderNames: {
    __proto__: null,
    value: function getHeaderNames() {
      return this[kOutHeaders] !== null ? ObjectKeys(this[kOutHeaders]) : [];
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  // Returns an array of the names of the current outgoing raw headers.
  getRawHeaderNames: {
    __proto__: null,
    value: function getRawHeaderNames() {
      const headersMap = this[kOutHeaders];
      if (headersMap === null) return [];

      const values = ObjectValues(headersMap);
      const headers = new Array(values.length);
      // Retain for(;;) loop for performance reasons
      // Refs: https://github.com/nodejs/node/pull/30958
      for (let i = 0, l = values.length; i < l; i++) {
        headers[i] = (values as any)[i][0];
      }

      return headers;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  // Match Node: call the standalone write_() helper with `this` as the
  // first argument instead of a method call on `this`. This keeps the
  // chunk-type validation reachable when callers pass a fake `this` via
  // `outgoingMessage.write.call(fake)` (see lib/_http_outgoing.js).
  write: {
    __proto__: null,
    value: function write(
      chunk: string | Uint8Array | Buffer,
      encoding: string | null,
      callback: () => void,
    ): boolean {
      if (typeof encoding === "function") {
        callback = encoding;
        encoding = null;
      }
      const ret = write_(this, chunk, encoding, callback, false);
      if (!ret) {
        this[kNeedDrain] = true;
      }
      return ret;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  addTrailers: {
    __proto__: null,
    value: function addTrailers(headers: any) {
      this._trailer = "";
      const keys = ObjectKeys(headers);
      const isArray = ArrayIsArray(headers);
      const lenient = this._isLenientHeaderValidation();
      let field, value;
      for (let i = 0, l = keys.length; i < l; i++) {
        if (isArray) {
          field = headers[keys[i]][0];
          value = headers[keys[i]][1];
        } else {
          field = keys[i];
          value = headers[field];
        }
        validateHeaderName(field, "Trailer name");
        const isArrayValue = ArrayIsArray(value);
        if (
          isArrayValue && value.length > 1 &&
          (!this[kUniqueHeaders] ||
            !this[kUniqueHeaders].has(StringPrototypeToLowerCase(field)))
        ) {
          for (let j = 0, vl = value.length; j < vl; j++) {
            if (checkInvalidHeaderChar(value[j], lenient)) {
              debug('Trailer "%s"[%d] contains invalid characters', field, j);
              throw new ERR_INVALID_CHAR("trailer content", field);
            }
            this._trailer += field + ": " + value[j] + "\r\n";
          }
        } else {
          if (isArrayValue) {
            value = ArrayPrototypeJoin(value, "; ");
          }
          if (checkInvalidHeaderChar(value, lenient)) {
            debug('Trailer "%s" contains invalid characters', field);
            throw new ERR_INVALID_CHAR("trailer content", field);
          }
          this._trailer += field + ": " + value + "\r\n";
        }
      }
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  end: {
    __proto__: null,
    value: function end(chunk: any, encoding: any, callback: any) {
      if (typeof chunk === "function") {
        callback = chunk;
        chunk = null;
        encoding = null;
      } else if (typeof encoding === "function") {
        callback = encoding;
        encoding = null;
      }

      let finishCallback: any = null;

      if (chunk) {
        if (this.finished) {
          _onError(
            this,
            new ERR_STREAM_WRITE_AFTER_END(),
            typeof callback !== "function" ? nop : callback,
          );
          return this;
        }

        chunk = decodeLossyEncodedChunk(chunk, encoding);

        if (tryDirectEnd(this, chunk, encoding, callback)) {
          return this;
        }

        if (this.socket) {
          this.socket.cork();
        }

        if (maybePrepareFinalChunk(this, chunk, encoding)) {
          if (typeof callback === "function") {
            queueEndCallback(this, callback);
            callback = undefined;
          }
          finishCallback = FunctionPrototypeBind(onFinish, undefined, this);
        }

        write_(this, chunk, encoding, finishCallback, true);
      } else if (this.finished) {
        if (typeof callback === "function") {
          queueEndCallback(this, callback);
        }
        return this;
      } else if (tryDirectEmptyEnd(this, callback)) {
        return this;
      } else if (!this._header) {
        if (this.socket) {
          this.socket.cork();
        }

        this._contentLength = 0;
        this._implicitHeader();
      }

      if (typeof callback === "function") {
        queueEndCallback(this, callback);
      }

      if (
        _checkStrictContentLength(this) &&
        this[kBytesWritten] !== this._contentLength
      ) {
        throw new ERR_HTTP_CONTENT_LENGTH_MISMATCH(
          this[kBytesWritten],
          this._contentLength,
        );
      }

      if (this[kChunkedBuffer].length !== 0) {
        this[kSocket]?.cork();
        this[kCorked] = 1;
        this.uncork();
      }

      if (finishCallback === null) {
        finishCallback = FunctionPrototypeBind(onFinish, undefined, this);

        if (this._hasBody && this.chunkedEncoding) {
          this._send(
            "0\r\n" + this._trailer + "\r\n",
            "latin1",
            finishCallback,
          );
        } else if (!this._headerSent || this.writableLength || chunk) {
          this._send("", "latin1", finishCallback);
        } else {
          (globalThis as any).process.nextTick(finishCallback);
        }
      }

      if (this.socket) {
        // Fully uncork connection on end().
        this.socket._writableState.corked = 1;
        this.socket.uncork();
      }
      this[kCorked] = 1;
      this.uncork();

      this.finished = true;

      // There is the first message on the outgoing queue, and we've sent
      // everything to the socket.
      if (
        this.outputData.length === 0 &&
        this.socket &&
        this.socket._httpMessage === this
      ) {
        this._finish();
      }

      return this;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  flushHeaders: {
    __proto__: null,
    value: function flushHeaders() {
      if (!this._header) {
        this._implicitHeader();
      }

      // Force-flush the headers.
      this._send("");
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  pipe: {
    __proto__: null,
    value: function pipe() {
      // OutgoingMessage should be write-only. Piping from it is disabled.
      this.emit("error", new ERR_STREAM_CANNOT_PIPE());
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _implicitHeader: {
    __proto__: null,
    value: function _implicitHeader() {
      throw new ERR_METHOD_NOT_IMPLEMENTED("_implicitHeader()");
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _finish: {
    __proto__: null,
    value: function _finish() {
      assert(this.socket);
      this.emit("prefinish");
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  // This logic is probably a bit confusing. Let me explain a bit:
  //
  // In both HTTP servers and clients it is possible to queue up several
  // outgoing messages. This is easiest to imagine in the case of a client.
  // Take the following situation:
  //
  //    req1 = client.request('GET', '/');
  //    req2 = client.request('POST', '/');
  //
  // When the user does
  //
  //   req2.write('hello world\n');
  //
  // it's possible that the first request has not been completely flushed to
  // the socket yet. Thus the outgoing messages need to be prepared to queue
  // up data internally before sending it on further to the socket's queue.
  //
  // This function, outgoingFlush(), is called by both the Server and Client
  // to attempt to flush any pending messages out to the socket.
  _flush: {
    __proto__: null,
    value: function _flush() {
      const socket = this.socket;

      if (socket && socket.writable) {
        // There might be remaining data in this.output; write it out
        const ret = this._flushOutput(socket);

        if (this.finished) {
          // This is a queue to the server or client to bring in the next this.
          this._finish();
        } else if (this[kNeedDrain] && ret !== false) {
          this[kNeedDrain] = false;
          this.emit("drain");
        }
      }
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _flushOutput: {
    __proto__: null,
    value: function _flushOutput(socket: Socket) {
      // The corks taken before the socket was attached were already moved
      // onto it by the `socket` setter.
      const outputLength = this.outputData.length;
      if (outputLength <= 0) {
        return undefined;
      }

      const outputData = this.outputData;
      socket.cork();
      let ret;
      // Retain for(;;) loop for performance reasons
      // Refs: https://github.com/nodejs/node/pull/30958
      for (let i = 0; i < outputLength; i++) {
        const { data, encoding, callback } = outputData[i];
        ret = socket.write(data, encoding, callback);
        outputData[i].data = null;
      }
      socket.uncork();

      this.outputData = [];
      this._onPendingData(-this.outputSize);
      this.outputSize = 0;

      return ret;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  /** Right after socket is ready, we need to writeHeader() to setup the request and
   *  client. This is invoked by onSocket(). */
  _flushHeaders: {
    __proto__: null,
    value: function _flushHeaders() {
      if (!this._headerSent) {
        this._headerSent = true;
        this._writeHeader();
      }
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _send: {
    __proto__: null,
    value: function _send(
      data: any,
      encoding?: string | null,
      callback?: () => void,
    ) {
      // This is a shameful hack to get the headers and first body chunk onto
      // the same packet. Future versions of Node are going to take care of
      // this at a lower level and in a more general way.
      if (!this._headerSent && this._header !== null) {
        if (
          typeof data === "string" &&
          (encoding === "utf8" || encoding === "latin1" || !encoding)
        ) {
          data = this._header + data;
        } else {
          const header = this._header;
          ArrayPrototypeUnshift(this.outputData, {
            data: header,
            encoding: "latin1",
            callback: null,
          });
          this.outputSize += header.length;
          this._onPendingData(header.length);
        }
        this._headerSent = true;
      }
      return this._writeRaw(data, encoding, callback);
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _writeHeader: {
    __proto__: null,
    value: function _writeHeader() {
      throw new ERR_METHOD_NOT_IMPLEMENTED("_writeHeader()");
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _flushBuffer: {
    __proto__: null,
    value: function _flushBuffer() {
      const outputLength = this.outputData.length;
      if (outputLength <= 0 || !this.socket || !this._bodyWriter) {
        return undefined;
      }

      const { data, encoding, callback } = ArrayPrototypeShift(
        this.outputData,
      );
      this._flushingBuffer = true;
      let ret;
      try {
        ret = this._writeRaw(data, encoding, callback);
      } finally {
        this._flushingBuffer = false;
      }
      if (this.outputData.length > 0) {
        this.once("drain", this._flushBuffer);
      }

      return ret;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _writeRaw: {
    __proto__: null,
    value: function _writeRaw(
      data: any,
      encoding?: string | null,
      callback?: () => void,
    ) {
      const conn = this.socket;
      if (conn?.destroyed) {
        return false;
      }

      if (typeof encoding === "function") {
        callback = encoding;
        encoding = null;
      }

      if (conn && conn._httpMessage === this && conn.writable) {
        // There might be pending data in the this.output buffer.
        if (this.outputData.length) {
          this._flushOutput(conn);
        }
        this._recordRetryData?.(data, encoding, callback);
        // Directly write to socket.
        return conn.write(data, encoding, callback);
      }
      // Buffer, as long as we're not destroyed.
      ArrayPrototypePush(this.outputData, { data, encoding, callback });
      this.outputSize += data.length;
      this._onPendingData(data.length);
      return this.outputSize < this[kHighWaterMark];
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _renderHeaders: {
    __proto__: null,
    value: function _renderHeaders() {
      if (this._header) {
        throw new ERR_HTTP_HEADERS_SENT("render");
      }

      const headersMap = this[kOutHeaders];

      const headers: any = {};

      if (headersMap !== null) {
        const keys = ObjectKeys(headersMap);
        // Retain for(;;) loop for performance reasons
        // Refs: https://github.com/nodejs/node/pull/30958
        for (let i = 0, l = keys.length; i < l; i++) {
          const key = keys[i];
          headers[headersMap[key][0]] = headersMap[key][1];
        }
      }
      return headers;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _storeHeader: {
    __proto__: null,
    value: function _storeHeader(firstLine: string, headers: any) {
      // firstLine in the case of request is: 'GET /index.html HTTP/1.1\r\n'
      // in the case of response it is: 'HTTP/1.1 200 OK\r\n'
      const state = {
        connection: false,
        contLen: false,
        te: false,
        date: false,
        expect: false,
        trailer: false,
        header: firstLine,
      };
      const lenient = this._isLenientHeaderValidation();

      if (headers) {
        if (headers === this[kOutHeaders]) {
          // kOutHeaders format: { lowercase: [OriginalName, value] }
          // deno-lint-ignore guard-for-in
          for (const key in headers) {
            const entry = headers[key];
            this._storeHeaderEntry(state, entry[0], entry[1], false, lenient);
          }
        } else if (ArrayIsArray(headers)) {
          if (headers.length && ArrayIsArray(headers[0])) {
            // Array of arrays: [[name, value], ...]
            for (let i = 0; i < headers.length; i++) {
              const entry = headers[i];
              this._storeHeaderEntry(state, entry[0], entry[1], true, lenient);
            }
          } else {
            // Flat array: [name, value, name, value, ...]
            if (headers.length % 2 !== 0) {
              throw new ERR_INVALID_ARG_VALUE("headers", headers);
            }

            for (let n = 0; n < headers.length; n += 2) {
              this._storeHeaderEntry(
                state,
                headers[n],
                headers[n + 1],
                true,
                lenient,
              );
            }
          }
        } else {
          // Plain object: { name: value }
          const keys = ObjectKeys(headers);
          for (let i = 0; i < keys.length; i++) {
            const k = keys[i];
            this._storeHeaderEntry(state, k, headers[k], true, lenient);
          }
        }
      }

      // Date header
      if (this.sendDate && !state.date) {
        state.header += "Date: " + utcDate() + "\r\n";
      }

      // Force the connection to close when the response is a 204 No Content or
      // a 304 Not Modified and the user has set a "Transfer-Encoding: chunked"
      // header.
      //
      // RFC 2616 mandates that 204 and 304 responses MUST NOT have a body but
      // node.js used to send out a zero chunk anyway to accommodate clients
      // that don't have special handling for those responses.
      //
      // It was pointed out that this might confuse reverse proxies to the point
      // of creating security liabilities, so suppress the zero chunk and force
      // the connection to close.
      if (
        this.chunkedEncoding && (this.statusCode === 204 ||
          this.statusCode === 304)
      ) {
        debug(
          this.statusCode + " response should not use chunked encoding," +
            " closing connection.",
        );
        this.chunkedEncoding = false;
        this.shouldKeepAlive = false;
      }

      if (this._removedConnection) {
        this._last = !this.shouldKeepAlive;
      } else if (!state.connection) {
        const shouldSendKeepAlive = this.shouldKeepAlive &&
          (state.contLen || this.useChunkedEncodingByDefault || this.agent);
        if (shouldSendKeepAlive && this.maxRequestsOnConnectionReached) {
          state.header += "Connection: close\r\n";
        } else if (shouldSendKeepAlive) {
          state.header += "Connection: keep-alive\r\n";
          if (this._keepAliveTimeout && this._defaultKeepAlive) {
            const timeoutSeconds = MathFloor(this._keepAliveTimeout / 1000);
            let max = "";
            if (~~this._maxRequestsPerSocket > 0) {
              max = `, max=${this._maxRequestsPerSocket}`;
            }
            state.header += `Keep-Alive: timeout=${timeoutSeconds}${max}\r\n`;
          }
        } else {
          this._last = true;
          state.header += "Connection: close\r\n";
        }
      }

      if (!state.contLen && !state.te) {
        if (!this._hasBody) {
          // Make sure we don't end the 0\r\n\r\n at the end of the message.
          this.chunkedEncoding = false;
        } else if (!this.useChunkedEncodingByDefault) {
          this._last = true;
        } else if (
          !state.trailer &&
          !this._removedContLen &&
          typeof this._contentLength === "number"
        ) {
          state.header += "Content-Length: " + this._contentLength + "\r\n";
        } else if (!this._removedTE) {
          state.header += "Transfer-Encoding: chunked\r\n";
          this.chunkedEncoding = true;
        } else {
          // We should only be able to get here if both Content-Length and
          // Transfer-Encoding are removed by the user.
          // See: test/parallel/test-http-remove-header-stays-removed.js
          debug("Both Content-Length and Transfer-Encoding are removed");

          // We can't keep alive in this case, because with no header info the body
          // is defined as all data until the connection is closed.
          this._last = true;
        }
      }

      // Test non-chunked message does not have trailer header set,
      // message will be terminated by the first empty line after the
      // header fields, regardless of the header fields present in the
      // message, and thus cannot contain a message body or 'trailers'.
      if (this.chunkedEncoding !== true && state.trailer) {
        throw new ERR_HTTP_TRAILER_INVALID();
      }

      const { header } = state;
      this._header = header + "\r\n";

      // Wait until the first body chunk, or close(), is sent to flush,
      // UNLESS we're sending Expect: 100-continue.
      if (state.expect) this._send("");
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _storeHeaderEntry: {
    __proto__: null,
    value: function _storeHeaderEntry(
      state: any,
      field: string,
      value: any,
      validate: boolean,
      lenient = false,
    ) {
      if (validate) {
        validateHeaderName(field);
      }

      // If key is content-disposition and there is content-length
      // encode the value in latin1 (RFC 6266 section 4.3 / Node PR #46528).
      if (isContentDispositionField(field) && this._contentLength) {
        if (ArrayIsArray(value)) {
          for (let i = 0; i < value.length; i++) {
            value[i] = Buffer.from(value[i], "latin1");
          }
        } else {
          value = Buffer.from(value, "latin1");
        }
      }

      if (ArrayIsArray(value)) {
        if (
          (value.length < 2 || !isCookieField(field)) &&
          (!this[kUniqueHeaders] ||
            !this[kUniqueHeaders].has(StringPrototypeToLowerCase(field)))
        ) {
          for (let j = 0; j < value.length; j++) {
            if (validate) {
              validateHeaderValue(field, value[j], lenient);
            }
            state.header += field + ": " + value[j] + "\r\n";
            this._matchHeader(state, field, value[j]);
          }
          return;
        }
        value = ArrayPrototypeJoin(value, "; ");
      }
      if (validate) {
        validateHeaderValue(field, value, lenient);
      }
      state.header += field + ": " + value + "\r\n";
      this._matchHeader(state, field, value);
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  _matchHeader: {
    __proto__: null,
    value: function _matchHeader(
      state: any,
      field: string,
      value: any,
    ) {
      // Ignore lint to keep the code as similar to Nodejs as possible
      // deno-lint-ignore no-this-alias
      const self = this;
      if (field.length < 4 || field.length > 17) {
        return;
      }
      field = StringPrototypeToLowerCase(field);
      switch (field) {
        case "connection":
          state.connection = true;
          self._removedConnection = false;
          if (RE_CONN_CLOSE.exec(value) !== null) {
            self._last = true;
          } else {
            self.shouldKeepAlive = true;
          }
          break;
        case "transfer-encoding":
          state.te = true;
          self._removedTE = false;
          if (RE_TE_CHUNKED.exec(value) !== null) {
            self.chunkedEncoding = true;
          }
          break;
        case "content-length":
          state.contLen = true;
          self._contentLength = +value;
          self._removedContLen = false;
          break;
        case "date":
        case "expect":
        case "trailer":
          state[field] = true;
          break;
        case "keep-alive":
          self._defaultKeepAlive = false;
          break;
      }
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  [EE.captureRejectionSymbol]: {
    __proto__: null,
    value: function (err: any, _event: any) {
      this.destroy(err);
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
  setHeaders: {
    __proto__: null,
    value: function setHeaders(headers: any) {
      if (this._header) {
        throw new ERR_HTTP_HEADERS_SENT("set");
      }

      if (
        !headers ||
        ArrayIsArray(headers) ||
        typeof headers.keys !== "function" ||
        typeof headers.get !== "function"
      ) {
        throw new ERR_INVALID_ARG_TYPE(
          "headers",
          ["Headers", "Map"],
          headers,
        );
      }

      let cookies = null;
      const iterator = headers[SymbolIterator]();
      while (true) {
        // deno-lint-ignore deno-internal/prefer-primordials
        const { done, value: entry } = iterator.next();
        if (done) {
          break;
        }
        const key = entry[0];
        const value = entry[1];
        if (key === "set-cookie") {
          if (ArrayIsArray(value)) {
            cookies ??= [];
            ArrayPrototypePushApply(cookies, value);
          } else {
            cookies ??= [];
            ArrayPrototypePush(cookies, value);
          }
          continue;
        }
        this.setHeader(key, value);
      }
      if (cookies != null) {
        this.setHeader("set-cookie", cookies);
      }

      return this;
    },
    writable: true,
    enumerable: true,
    configurable: true,
  },
});

ObjectDefineProperty(OutgoingMessage.prototype, "socket", {
  __proto__: null,
  get: function (this: any) {
    return this[kSocket];
  },
  set: function (this: any, val: any) {
    for (let n = 0; n < this[kCorked]; n++) {
      val?.cork();
      this[kSocket]?.uncork();
    }
    this[kSocket] = val;
  },
});

ObjectDefineProperty(OutgoingMessage.prototype, "_headers", {
  __proto__: null,
  get: deprecate(
    function (this: any) {
      return this.getHeaders();
    },
    "OutgoingMessage.prototype._headers is deprecated",
    "DEP0066",
  ),
  set: deprecate(
    function (this: any, val: any) {
      if (val == null) {
        this[kOutHeaders] = null;
      } else if (typeof val === "object") {
        const headers = this[kOutHeaders] = ObjectCreate(null);
        const keys = ObjectKeys(val);
        // Retain for(;;) loop for performance reasons
        // Refs: https://github.com/nodejs/node/pull/30958
        for (let i = 0; i < keys.length; ++i) {
          const name = keys[i];
          headers[StringPrototypeToLowerCase(name)] = [name, val[name]];
        }
      }
    },
    "OutgoingMessage.prototype._headers is deprecated",
    "DEP0066",
  ),
});

ObjectDefineProperty(OutgoingMessage.prototype, "_headerNames", {
  __proto__: null,
  get: deprecate(
    function (this: any) {
      const headers = this[kOutHeaders];
      if (headers !== null) {
        const out = ObjectCreate(null);
        const keys = ObjectKeys(headers);
        // Retain for(;;) loop for performance reasons
        // Refs: https://github.com/nodejs/node/pull/30958
        for (let i = 0; i < keys.length; ++i) {
          const key = keys[i];
          const val = headers[key][0];
          out[key] = val;
        }
        return out;
      }
      return null;
    },
    "OutgoingMessage.prototype._headerNames is deprecated",
    "DEP0066",
  ),
  set: deprecate(
    function (this: any, val: any) {
      if (typeof val === "object" && val !== null) {
        const headers = this[kOutHeaders];
        if (!headers) {
          return;
        }
        const keys = ObjectKeys(val);
        // Retain for(;;) loop for performance reasons
        // Refs: https://github.com/nodejs/node/pull/30958
        for (let i = 0; i < keys.length; ++i) {
          const header = headers[keys[i]];
          if (header) {
            header[0] = val[keys[i]];
          }
        }
      }
    },
    "OutgoingMessage.prototype._headerNames is deprecated",
    "DEP0066",
  ),
});

export function isValidHeaderName(name: unknown): boolean {
  return typeof name === "string" && checkIsHttpToken(name);
}

const kHttpValidationValues = ["strict", "relaxed"];

export function isValidHeaderValue(
  value: unknown,
  options?: { httpValidation?: "strict" | "relaxed" },
): boolean {
  let lenient = false;
  if (options !== undefined) {
    validateObject(options, "options");
    const { httpValidation } = options;
    if (httpValidation === "relaxed") {
      lenient = true;
    } else if (httpValidation !== undefined && httpValidation !== "strict") {
      validateOneOf(
        httpValidation,
        "options.httpValidation",
        kHttpValidationValues,
      );
    }
  }
  if (value === undefined || typeof value === "symbol") {
    return false;
  }
  return !checkInvalidHeaderChar(value, lenient);
}

export const validateHeaderName = hideStackFrames(
  (name: string, label?: string): void => {
    if (!isValidHeaderName(name)) {
      throw new ERR_INVALID_HTTP_TOKEN(label || "Header name", name);
    }
  },
);

export const validateHeaderValue = hideStackFrames(
  (name: string, value: string, lenient?: boolean): void => {
    if (value === undefined) {
      throw new ERR_HTTP_INVALID_HEADER_VALUE(value, name);
    }
    if (checkInvalidHeaderChar(value, lenient)) {
      debug('Header "%s" contains invalid characters', name);
      throw new ERR_INVALID_CHAR("header content", name);
    }
  },
);

export function parseUniqueHeadersOption(headers) {
  if (!ArrayIsArray(headers)) {
    return null;
  }

  const unique = new SafeSet();
  const l = headers.length;
  for (let i = 0; i < l; i++) {
    unique.add(StringPrototypeToLowerCase(headers[i]));
  }

  return unique;
}

ObjectDefineProperty(OutgoingMessage.prototype, "headersSent", {
  __proto__: null,
  configurable: true,
  enumerable: true,
  get: function () {
    return !!this._header;
  },
});

// deno-lint-ignore camelcase
const crlf_buf = Buffer.from("\r\n");

function _checkStrictContentLength(msg: any) {
  return (
    msg.strictContentLength &&
    msg._contentLength != null &&
    msg._hasBody &&
    !msg._removedContLen &&
    !msg.chunkedEncoding &&
    !msg.hasHeader("transfer-encoding")
  );
}

// Encodings for which `Buffer.byteLength()` is only an upper bound of the
// number of bytes `Buffer.from()` actually produces (e.g. base64 skips
// whitespace and stops at invalid characters, hex stops at the first
// invalid pair).
function decodeLossyEncodedChunk(chunk: any, encoding: string | null) {
  if (typeof chunk === "string" && typeof encoding === "string") {
    switch (StringPrototypeToLowerCase(encoding)) {
      case "base64":
      case "base64url":
      case "hex":
        return Buffer.from(chunk, encoding);
    }
  }
  return chunk;
}

function write_(
  msg: any,
  chunk: any,
  encoding: string | null,
  callback: any,
  fromEnd: boolean,
): boolean {
  if (typeof callback !== "function") {
    callback = nop;
  }

  if (chunk === null) {
    throw new ERR_STREAM_NULL_VALUES();
  } else if (typeof chunk !== "string" && !isUint8Array(chunk)) {
    throw new ERR_INVALID_ARG_TYPE(
      "chunk",
      ["string", "Buffer", "Uint8Array"],
      chunk,
    );
  }

  chunk = decodeLossyEncodedChunk(chunk, encoding);

  let err;
  if (msg.finished) {
    err = new ERR_STREAM_WRITE_AFTER_END();
  } else if (msg.destroyed) {
    err = new ERR_STREAM_DESTROYED("write");
  }

  if (err) {
    if (!msg.destroyed) {
      _onError(msg, err, callback);
    } else {
      (globalThis as any).process.nextTick(callback, err);
    }
    return false;
  }

  let len;

  if (msg.strictContentLength) {
    len ??= typeof chunk === "string"
      ? Buffer.byteLength(chunk, encoding)
      : TypedArrayPrototypeGetByteLength(chunk);

    if (
      _checkStrictContentLength(msg) &&
      (fromEnd
        ? msg[kBytesWritten] + len !== msg._contentLength
        : msg[kBytesWritten] + len > msg._contentLength)
    ) {
      throw new ERR_HTTP_CONTENT_LENGTH_MISMATCH(
        len + msg[kBytesWritten],
        msg._contentLength,
      );
    }

    msg[kBytesWritten] += len;
  }

  if (!msg._header) {
    if (fromEnd) {
      len ??= typeof chunk === "string"
        ? Buffer.byteLength(chunk, encoding)
        : TypedArrayPrototypeGetByteLength(chunk);
      msg._contentLength = len;
    }
    msg._implicitHeader();
  }

  if (!msg._hasBody) {
    if (msg[kRejectNonStandardBodyWrites]) {
      throw new ERR_HTTP_BODY_NOT_ALLOWED();
    }
    debug(
      "This type of response MUST NOT have a body. " +
        "Ignoring write() calls.",
    );
    (globalThis as any).process.nextTick(callback);
    return true;
  }

  if (chunk.length !== 0) {
    msg[kBodyWritten] = true;
  }

  if (
    msg.chunkedEncoding &&
    typeof chunk === "string" &&
    encoding &&
    !Buffer.isEncoding(encoding)
  ) {
    throw new ERR_UNKNOWN_ENCODING(encoding);
  }

  // Auto-corking
  if (!fromEnd && msg.socket && !msg.socket.writableCorked) {
    msg.cork();
    (globalThis as any).process.nextTick(connectionCorkNT, msg);
  }

  let ret;
  if (msg.chunkedEncoding && chunk.length !== 0) {
    len ??= typeof chunk === "string"
      ? Buffer.byteLength(chunk, encoding)
      : TypedArrayPrototypeGetByteLength(chunk);
    if (msg[kCorked]) {
      if (
        typeof chunk !== "string" &&
        !ObjectPrototypeIsPrototypeOf(Buffer.prototype, chunk)
      ) {
        chunk = Buffer.from(
          TypedArrayPrototypeGetBuffer(chunk),
          TypedArrayPrototypeGetByteOffset(chunk),
          TypedArrayPrototypeGetByteLength(chunk),
        );
      }
      ArrayPrototypePush(msg[kChunkedBuffer], chunk, encoding, callback);
      msg[kChunkedLength] += len;
      ret = msg.writableLength < msg.writableHighWaterMark;
    } else {
      msg._send(NumberPrototypeToString(len, 16), "latin1", null);
      msg._send(crlf_buf, null, null);
      msg._send(chunk, encoding, null);
      ret = msg._send(crlf_buf, null, callback);
    }
  } else if (
    msg.chunkedEncoding &&
    msg[kCorked] &&
    msg[kChunkedBuffer].length !== 0
  ) {
    ArrayPrototypePush(msg[kChunkedBuffer], chunk, encoding, callback);
    ret = msg.writableLength < msg.writableHighWaterMark;
  } else {
    ret = msg._send(chunk, encoding, callback);
  }

  return ret;
}

function maybePrepareFinalChunk(msg: any, chunk: any, encoding: any) {
  if (typeof chunk !== "string" && !isUint8Array(chunk)) {
    return false;
  }
  if (msg.destroyed || msg.strictContentLength) {
    return false;
  }
  if (!msg._header) {
    msg._contentLength = typeof chunk === "string"
      ? Buffer.byteLength(chunk, encoding)
      : TypedArrayPrototypeGetByteLength(chunk);
    msg._implicitHeader();
  }
  return !!msg._header && msg._hasBody && !msg.chunkedEncoding;
}

function emitDestroyNT(self: any) {
  if (!self._closed) {
    self._closed = true;
    self.emit("close");
  }
}

function connectionCorkNT(msg: any) {
  if (msg[kCorked]) {
    msg.uncork();
  }
}

function tryDirectEnd(
  msg: any,
  chunk: any,
  encoding: string | null,
  callback: any,
) {
  if (
    typeof chunk !== "string" ||
    msg.req === undefined ||
    msg.strictContentLength ||
    msg._header !== null ||
    msg.outputData.length !== 0 ||
    msg[kChunkedLength] !== 0 ||
    msg._bodyWriter !== null ||
    !msg._hasBody ||
    msg._trailer !== "" ||
    msg._removedContLen ||
    msg._removedTE ||
    msg.chunkedEncoding ||
    msg.statusCode === 204 ||
    msg.statusCode === 304
  ) {
    return false;
  }

  const normalizedEncoding = normalizeDirectStringEncoding(encoding);
  if (normalizedEncoding === null) {
    return false;
  }

  const headers = msg[kOutHeaders];
  if (
    headers !== null &&
    (headers["transfer-encoding"] !== undefined ||
      headers.trailer !== undefined)
  ) {
    return false;
  }

  const socket = msg.socket;
  const writableState = socket?._writableState;
  if (
    socket == null ||
    socket.destroyed ||
    !socket.writable ||
    socket.connecting ||
    socket._httpMessage !== msg ||
    socket._handle?.isStreamBase !== true ||
    typeof socket._handle.writeUtf8String !== "function" ||
    (normalizedEncoding === "latin1" &&
      typeof socket._handle.writeLatin1String !== "function") ||
    writableState === undefined ||
    writableState.corked !== 0 ||
    writableState.length !== 0 ||
    writableState.needDrain
  ) {
    return false;
  }

  const len = Buffer.byteLength(chunk, normalizedEncoding);
  msg._contentLength = len;
  msg._implicitHeader();

  // The normal write fallback is _header-aware if header generation caused a
  // guard to trip.
  if (!msg._hasBody || msg.chunkedEncoding || msg._header === null) {
    return false;
  }

  if (typeof callback === "function") {
    queueEndCallback(msg, callback);
  }

  const data = msg._header + chunk;
  const finish = FunctionPrototypeBind(onFinish, undefined, msg);
  const result = writeDirectString(socket, data, normalizedEncoding, finish);

  msg._headerSent = true;
  msg.finished = true;

  if (
    msg.outputData.length === 0 &&
    socket._httpMessage === msg
  ) {
    msg._finish();
  }

  if (result === 0) {
    (globalThis as any).process.nextTick(finish);
  } else if (result < 0) {
    socket.destroy(errnoException(result, "write"));
  }

  return true;
}

function tryDirectEmptyEnd(
  msg: any,
  callback: any,
) {
  if (
    msg.req === undefined ||
    msg.strictContentLength ||
    msg._headerSent ||
    msg.outputData.length !== 0 ||
    msg[kChunkedLength] !== 0 ||
    msg._bodyWriter !== null ||
    !msg._hasBody ||
    msg._trailer !== "" ||
    msg._removedContLen ||
    msg._removedTE ||
    msg.chunkedEncoding ||
    msg.statusCode === 204 ||
    msg.statusCode === 304
  ) {
    return false;
  }

  const headers = msg[kOutHeaders];
  if (
    headers !== null &&
    (headers["transfer-encoding"] !== undefined ||
      headers.trailer !== undefined)
  ) {
    return false;
  }

  const socket = msg.socket;
  const writableState = socket?._writableState;
  if (
    socket == null ||
    socket.destroyed ||
    !socket.writable ||
    socket.connecting ||
    socket._httpMessage !== msg ||
    socket._handle?.isStreamBase !== true ||
    typeof socket._handle.writeLatin1String !== "function" ||
    writableState === undefined ||
    writableState.corked !== 0 ||
    writableState.length !== 0 ||
    writableState.needDrain
  ) {
    return false;
  }

  if (msg._header === null) {
    msg._contentLength = 0;
    msg._implicitHeader();
  }

  if (!msg._hasBody || msg.chunkedEncoding || msg._header === null) {
    return false;
  }

  if (typeof callback === "function") {
    queueEndCallback(msg, callback);
  }

  const finish = FunctionPrototypeBind(onFinish, undefined, msg);
  const result = writeDirectString(socket, msg._header, "latin1", finish);

  msg._headerSent = true;
  msg.finished = true;

  if (
    msg.outputData.length === 0 &&
    socket._httpMessage === msg
  ) {
    msg._finish();
  }

  if (result === 0) {
    (globalThis as any).process.nextTick(finish);
  } else if (result < 0) {
    socket.destroy(errnoException(result, "write"));
  }

  return true;
}

function normalizeDirectStringEncoding(encoding: string | null) {
  if (encoding === null || encoding === undefined) {
    return "utf8";
  }

  switch (StringPrototypeToLowerCase(String(encoding))) {
    case "utf8":
    case "utf-8":
      return "utf8";
    case "latin1":
    case "binary":
      return "latin1";
    default:
      return null;
  }
}

function writeDirectString(
  socket: any,
  data: string,
  encoding: string,
  finish: () => void,
) {
  const handle = socket._handle;
  // This terminal response write bypasses stream_base_commons completion
  // bookkeeping; the caller finishes the ServerResponse directly.
  socket._unrefTimer?.();

  const req = {
    oncomplete(status: number) {
      if (status < 0) {
        socket.destroy(errnoException(status, "write"));
        return;
      }
      finish();
    },
  };

  let err;
  switch (encoding) {
    case "latin1":
      err = handle.writeLatin1String(req, data);
      break;
    default:
      err = handle.writeUtf8String(req, data);
      break;
  }

  if (err !== 0) {
    return err;
  }

  return streamBaseState[kLastWriteWasAsync] ? 1 : 0;
}

function flushEndCallbacks(msg: any, err: any) {
  const callbacks = msg[kEndCallbacks];
  if (callbacks === null) return;
  msg[kEndCallbacks] = null;
  for (let i = 0; i < callbacks.length; i++) {
    callbacks[i](err);
  }
}

function getEndCallbackError(msg: any) {
  return msg[kErrored] ??
    msg[kSocket]?.errored ??
    new ERR_STREAM_DESTROYED("end");
}

function queueEndCallback(msg: any, callback: any) {
  if (msg[kWritableFinished]) {
    callback(new ERR_STREAM_ALREADY_FINISHED("end"));
    return;
  }
  if (msg[kFlushError] !== null) {
    (globalThis as any).process.nextTick(callback, msg[kFlushError]);
    return;
  }
  msg[kEndCallbacks] ??= [];
  ArrayPrototypePush(msg[kEndCallbacks], callback);
}

function onFinish(outmsg: any, err: any) {
  if (
    err ||
    outmsg[kErrored] ||
    outmsg[kSocket]?.errored ||
    outmsg[kSocket]?._hadError ||
    outmsg?.destroyed ||
    outmsg?.socket?.destroyed
  ) {
    outmsg[kFlushError] = err ?? getEndCallbackError(outmsg);
    flushEndCallbacks(outmsg, outmsg[kFlushError]);
    return;
  }
  outmsg[kWritableFinished] = true;
  flushEndCallbacks(outmsg, null);
  outmsg.emit("finish");
}

function _onError(msg: any, err: any, callback: any) {
  if (msg.destroyed) {
    return;
  }
  const triggerAsyncId = msg.socket ? msg.socket[async_id_symbol] : undefined;
  defaultTriggerAsyncIdScope(
    triggerAsyncId,
    (globalThis as any).process.nextTick,
    emitErrorNt,
    msg,
    err,
    callback,
  );
}

function emitErrorNt(msg: any, err: any, callback: any) {
  callback(err);
  if (typeof msg.emit === "function" && !msg.destroyed && !msg._closed) {
    msg.emit("error", err);
  }
}

export default {
  kUniqueHeaders,
  kHighWaterMark,
  kRejectNonStandardBodyWrites,
  kBodyWritten,
  isValidHeaderName,
  isValidHeaderValue,
  validateHeaderName,
  validateHeaderValue,
  parseUniqueHeadersOption,
  OutgoingMessage,
};
