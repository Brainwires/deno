// Copyright 2018-2026 the Deno authors. MIT license.
// deno-lint-ignore-file no-explicit-any

(function () {
const { core, internals, primordials } = __bootstrap;
const {
  ArrayBufferIsView,
  ArrayPrototypeSlice,
  ArrayPrototypeSort,
  Boolean,
  DataViewPrototypeGetBuffer,
  DataViewPrototypeGetByteLength,
  DataViewPrototypeGetByteOffset,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
  Uint8Array,
} = primordials;

const {
  isValidHeaderName,
  isValidHeaderValue,
  OutgoingMessage,
  validateHeaderName,
  validateHeaderValue,
} = core.createLazyLoader("node:_http_outgoing")();
const { ClientRequest } = core.createLazyLoader("node:_http_client")();
const httpAgent = core.createLazyLoader("node:_http_agent")();
const { Agent } = httpAgent;
const httpProxy = core.createLazyLoader("node:_http_proxy")();
const { setGlobalProxyFromEnv } = httpProxy;
const { IncomingMessage } = core.createLazyLoader("node:_http_incoming")();
const {
  _connectionListener,
  Server: ServerImpl,
  ServerResponse,
  STATUS_CODES,
} = core.createLazyLoader("node:_http_server")();
const { getMaxHTTPHeaderSize, methods, parsers } = core.createLazyLoader(
  "node:_http_common",
)();
const { validateInteger } = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);
const {
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_OUT_OF_RANGE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { isDataView, isUint8Array } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const METHODS = ArrayPrototypeSort(ArrayPrototypeSlice(methods));

interface RequestOptions {
  agent?: Agent;
  auth?: string;
  createConnection?: () => unknown;
  defaultPort?: number;
  family?: number;
  headers?: Record<string, string>;
  hints?: number;
  host?: string;
  hostname?: string;
  insecureHTTPParser?: boolean;
  localAddress?: string;
  lookup?: () => void;
  maxHeaderSize?: number;
  method?: string;
  path?: string;
  port?: number;
  protocol?: string;
  setHost?: boolean;
  socketPath?: string;
  timeout?: number;
  signal?: AbortSignal;
  href?: string;
}

type ServerHandler = (req: any, res: any) => void;

function createServer(opts: any, requestListener?: ServerHandler) {
  return new ServerImpl(opts, requestListener);
}

function request(...args: any[]) {
  return new ClientRequest(args[0], args[1], args[2]);
}

function get(...args: any[]) {
  const req = request(args[0], args[1], args[2]);
  req.end();
  return req;
}

function setMaxIdleHTTPParsers(max: number) {
  validateInteger(max, "max", 1);
  parsers.max = max;
}

function viewByteLength(view: ArrayBufferView): number {
  return isDataView(view)
    ? DataViewPrototypeGetByteLength(view)
    : TypedArrayPrototypeGetByteLength(view);
}

function viewToUint8Array(view: ArrayBufferView, len?: number): Uint8Array {
  if (isUint8Array(view)) {
    return len === undefined ? view : view;
  }
  if (isDataView(view)) {
    return new Uint8Array(
      DataViewPrototypeGetBuffer(view),
      DataViewPrototypeGetByteOffset(view),
      len ?? DataViewPrototypeGetByteLength(view),
    );
  }
  return new Uint8Array(
    TypedArrayPrototypeGetBuffer(view),
    TypedArrayPrototypeGetByteOffset(view),
    len ?? TypedArrayPrototypeGetByteLength(view),
  );
}

function maskKeyToBytes(key: ArrayBufferView): Uint8Array {
  if (!ArrayBufferIsView(key)) {
    throw new ERR_INVALID_ARG_TYPE(
      "mask",
      ["Buffer", "TypedArray", "DataView"],
      key,
    );
  }
  if (viewByteLength(key) !== 4) {
    throw new ERR_INVALID_ARG_VALUE("mask", key, "must be 4 bytes long");
  }
  return viewToUint8Array(key, 4);
}

function xorMaskBytes(
  source: ArrayBufferView,
  output: ArrayBufferView,
  offset: number,
  length: number,
  keyBytes: Uint8Array,
) {
  const srcBytes = viewToUint8Array(source);
  const dstBytes = viewToUint8Array(output);
  const k0 = keyBytes[0];
  const k1 = keyBytes[1];
  const k2 = keyBytes[2];
  const k3 = keyBytes[3];
  const k = [k0, k1, k2, k3];
  const srcStart = TypedArrayPrototypeGetByteOffset(srcBytes);
  const dstStart = TypedArrayPrototypeGetByteOffset(dstBytes) + offset;
  if (
    TypedArrayPrototypeGetBuffer(srcBytes) ===
      TypedArrayPrototypeGetBuffer(dstBytes) &&
    dstStart > srcStart &&
    dstStart < srcStart + length
  ) {
    for (let i = length - 1; i >= 0; i--) {
      dstBytes[offset + i] = srcBytes[i] ^ k[i & 3];
    }
    return;
  }
  let i = 0;
  const end4 = length - 3;
  for (; i < end4; i += 4) {
    dstBytes[offset + i] = srcBytes[i] ^ k0;
    dstBytes[offset + i + 1] = srcBytes[i + 1] ^ k1;
    dstBytes[offset + i + 2] = srcBytes[i + 2] ^ k2;
    dstBytes[offset + i + 3] = srcBytes[i + 3] ^ k3;
  }
  for (; i < length; i++) {
    dstBytes[offset + i] = srcBytes[i] ^ k[i & 3];
  }
}

function isBackedByImmutableBuffer(view: ArrayBufferView): boolean {
  const buf = isDataView(view)
    ? DataViewPrototypeGetBuffer(view)
    : TypedArrayPrototypeGetBuffer(view);
  return Boolean((buf as { immutable?: boolean }).immutable);
}

function websocketMask(
  source: ArrayBufferView,
  key: ArrayBufferView,
  output: ArrayBufferView,
  offset: number,
  length: number,
) {
  if (!ArrayBufferIsView(source)) {
    throw new ERR_INVALID_ARG_TYPE(
      "source",
      ["Buffer", "TypedArray", "DataView"],
      source,
    );
  }
  const keyBytes = maskKeyToBytes(key);
  if (!ArrayBufferIsView(output)) {
    throw new ERR_INVALID_ARG_TYPE(
      "output",
      ["Buffer", "TypedArray", "DataView"],
      output,
    );
  }
  if (isBackedByImmutableBuffer(output)) {
    throw new ERR_INVALID_ARG_VALUE(
      "output",
      output,
      "must not be backed by an immutable ArrayBuffer",
    );
  }
  const outputLength = viewByteLength(output);
  validateInteger(offset, "offset", 0, outputLength);
  validateInteger(length, "length", 0, viewByteLength(source));
  if (length > outputLength - offset) {
    throw new ERR_OUT_OF_RANGE("length", `<= ${outputLength - offset}`, length);
  }
  xorMaskBytes(source, output, offset, length, keyBytes);
}

function websocketUnmask(buffer: ArrayBufferView, key: ArrayBufferView) {
  if (!ArrayBufferIsView(buffer)) {
    throw new ERR_INVALID_ARG_TYPE(
      "buffer",
      ["Buffer", "TypedArray", "DataView"],
      buffer,
    );
  }
  if (isBackedByImmutableBuffer(buffer)) {
    throw new ERR_INVALID_ARG_VALUE(
      "buffer",
      buffer,
      "must not be backed by an immutable ArrayBuffer",
    );
  }
  const keyBytes = maskKeyToBytes(key);
  xorMaskBytes(buffer, buffer, 0, viewByteLength(buffer), keyBytes);
}

// Initialize global proxy from environment when NODE_USE_ENV_PROXY / --use-env-proxy
// is active so malformed proxy URLs fail at module load time as in Node.js.
httpProxy.getGlobalProxyConfig();

// Says that this module is loaded, for a check that must not load it to
// look. (`closeIdleConnections` in node:module goes by the agent's module,
// `internals.__nodeHttpAgentLoaded`, which is loaded without this one too.)
internals.__nodeHttpLoaded = true;

return {
  _connectionListener,
  Agent,
  ClientRequest,
  get CloseEvent() {
    return globalThis.CloseEvent;
  },
  createServer,
  get,
  get globalAgent() {
    return httpAgent.globalAgent;
  },
  set globalAgent(value) {
    httpAgent.setGlobalAgent(value);
  },
  IncomingMessage,
  isValidHeaderName,
  isValidHeaderValue,
  // `--max-http-header-size`, 16 KiB by default, as in Node.
  get maxHeaderSize() {
    return getMaxHTTPHeaderSize();
  },
  get MessageEvent() {
    return globalThis.MessageEvent;
  },
  METHODS,
  OutgoingMessage,
  request,
  Server: ServerImpl,
  ServerImpl,
  ServerResponse,
  setGlobalProxyFromEnv,
  setMaxIdleHTTPParsers,
  STATUS_CODES,
  validateHeaderName,
  validateHeaderValue,
  get WebSocket() {
    return globalThis.WebSocket;
  },
  websocketMask,
  websocketUnmask,
};
})();
