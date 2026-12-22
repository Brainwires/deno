// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

(function () {
const { core, internals, primordials } = __bootstrap;
if (!internals.__inspectorNetwork) {
  core.loadExtScript("ext:deno_node/inspector_network_bridge.js");
}
const {
  op_base64_encode_from_buffer,
  op_get_extras_binding_object,
  op_inspector_close,
  op_inspector_connect,
  op_inspector_disconnect,
  op_inspector_dispatch,
  op_inspector_emit_protocol_event,
  op_inspector_enabled,
  op_inspector_open,
  op_inspector_url,
  op_inspector_wait,
} = core.ops;
const lazyProcess = core.createLazyLoader("node:process");
const lazyWorkerThreads = core.createLazyLoader("node:worker_threads");
const { EventEmitter } = core.loadExtScript("ext:deno_node/_events.mjs");
const {
  isUint32,
  validateFunction,
  validateInt32,
  validateObject,
  validateString,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const {
  ERR_INSPECTOR_ALREADY_ACTIVATED,
  ERR_INSPECTOR_ALREADY_CONNECTED,
  ERR_INSPECTOR_CLOSED,
  ERR_INSPECTOR_COMMAND,
  ERR_INSPECTOR_NOT_ACTIVE,
  ERR_INSPECTOR_NOT_CONNECTED,
  ERR_INSPECTOR_NOT_WORKER,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");

function isLoopback(host) {
  const hostLower = StringPrototypeToLowerCase(host);

  return (
    hostLower === "localhost" ||
    StringPrototypeStartsWith(hostLower, "127.") ||
    hostLower === "[::1]" ||
    hostLower === "[0:0:0:0:0:0:0:1]"
  );
}

const {
  ArrayBufferPrototype,
  ArrayPrototypePush,
  ArrayPrototypeShift,
  Error,
  ObjectAssign,
  ObjectDefineProperty,
  ObjectKeys,
  ObjectPrototypeIsPrototypeOf,
  SafeArrayIterator,
  Symbol,
  SymbolDispose,
  SymbolFor,
  JSONParse,
  JSONStringify,
  SafeMap,
  SafeMapIterator,
  StringPrototypeStartsWith,
  StringPrototypeToLowerCase,
  TypeError,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetSymbolToStringTag,
  Uint8Array,
} = primordials;

const kDrainMessages = Symbol("kDrainMessages");
let activeDispatchDepth = 0;
const sessionsPendingDrain = [];
let drainingAllSessions = false;

function drainAllPendingSessions() {
  if (drainingAllSessions) return;
  drainingAllSessions = true;
  try {
    while (sessionsPendingDrain.length > 0 && activeDispatchDepth === 0) {
      const session = ArrayPrototypeShift(sessionsPendingDrain);
      session[kDrainMessages]();
    }
  } finally {
    drainingAllSessions = false;
  }
}

function encodeNetworkData(data) {
  if (data == null) return undefined;
  if (typeof data === "string") {
    // Encode UTF-8 string as base64.
    const buf = core.encode(data);
    return op_base64_encode_from_buffer(
      buf,
      0,
      TypedArrayPrototypeGetByteLength(buf),
    );
  }
  if (TypedArrayPrototypeGetSymbolToStringTag(data) === "Uint8Array") {
    return op_base64_encode_from_buffer(
      data,
      0,
      TypedArrayPrototypeGetByteLength(data),
    );
  }
  if (ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, data)) {
    const view = new Uint8Array(data);
    return op_base64_encode_from_buffer(
      view,
      0,
      TypedArrayPrototypeGetByteLength(view),
    );
  }
  throw new TypeError(
    "Expected data to be a string, Buffer, Uint8Array, or ArrayBuffer",
  );
}

let networkEnabledCount = 0;
let domStorageEnabledCount = 0;

if (internals.__inspectorNetwork) {
  internals.__inspectorNetwork.isEnabled = () =>
    networkEnabledCount > 0 || op_inspector_enabled();
}

class Session extends EventEmitter {
  #connection = null;
  #nextId = 1;
  #messageCallbacks = new SafeMap();
  #pendingMessages = [];
  #queuedForDrain = false;
  #isDraining = false;
  #networkEnabled = false;
  #domStorageEnabled = false;

  connect() {
    if (this.#connection) {
      throw new ERR_INSPECTOR_ALREADY_CONNECTED("The inspector session");
    }
    this.#connection = op_inspector_connect(
      false,
      (m) => this.#enqueueMessage(m),
    );
  }

  connectToMainThread() {
    if (lazyWorkerThreads().isMainThread) {
      throw new ERR_INSPECTOR_NOT_WORKER();
    }
    if (this.#connection) {
      throw new ERR_INSPECTOR_ALREADY_CONNECTED("The inspector session");
    }
    this.#connection = op_inspector_connect(
      true,
      (m) => this.#enqueueMessage(m),
    );
  }

  #onMessage(message) {
    const parsed = JSONParse(message);
    try {
      if (parsed.id) {
        const callback = this.#messageCallbacks.get(parsed.id);
        this.#messageCallbacks.delete(parsed.id);
        if (callback) {
          if (parsed.error) {
            return callback(
              new ERR_INSPECTOR_COMMAND(
                parsed.error.code,
                parsed.error.message,
              ),
            );
          }

          callback(null, parsed.result);
        }
      } else {
        if (
          parsed.method === "Runtime.consoleAPICalled" &&
          parsed.params?.stackTrace?.callFrames?.length > 1
        ) {
          const frames = parsed.params.stackTrace.callFrames;
          while (
            frames.length > 1 &&
            frames[0]?.url === "ext:deno_node/internal/console/constructor.mjs"
          ) {
            ArrayPrototypeShift(frames);
          }
        }
        this.emit(parsed.method, parsed);
        this.emit("inspectorNotification", parsed);
      }
    } catch (error) {
      lazyProcess().default.emitWarning(error);
    }
  }

  #enqueueMessage(message) {
    ArrayPrototypePush(this.#pendingMessages, message);
    if (activeDispatchDepth > 0) {
      if (!this.#queuedForDrain) {
        this.#queuedForDrain = true;
        ArrayPrototypePush(sessionsPendingDrain, this);
      }
      return;
    }
    if (!this.#isDraining) {
      this[kDrainMessages]();
    }
  }

  [kDrainMessages]() {
    this.#queuedForDrain = false;
    if (this.#isDraining) return;
    this.#isDraining = true;
    try {
      while (this.#pendingMessages.length > 0) {
        if (!this.#connection) {
          this.#pendingMessages.length = 0;
          break;
        }
        const nextMessage = ArrayPrototypeShift(this.#pendingMessages);
        this.#onMessage(nextMessage);
      }
    } finally {
      this.#isDraining = false;
    }
  }

  post(method, params, callback) {
    validateString(method, "method");
    if (!callback && typeof params === "function") {
      callback = params;
      params = null;
    }
    if (params) {
      validateObject(params, "params");
    }
    if (callback) {
      validateFunction(callback, "callback");
    }

    if (!this.#connection) {
      throw new ERR_INSPECTOR_NOT_CONNECTED();
    }
    if (method === "Network.enable" && !this.#networkEnabled) {
      this.#networkEnabled = true;
      networkEnabledCount++;
    } else if (method === "Network.disable" && this.#networkEnabled) {
      this.#networkEnabled = false;
      networkEnabledCount--;
    } else if (method === "DOMStorage.enable" && !this.#domStorageEnabled) {
      this.#domStorageEnabled = true;
      domStorageEnabledCount++;
    } else if (method === "DOMStorage.disable" && this.#domStorageEnabled) {
      this.#domStorageEnabled = false;
      domStorageEnabledCount--;
    }
    const id = this.#nextId++;
    const message = { id, method };
    if (params) {
      message.params = params;
    }
    if (callback) {
      this.#messageCallbacks.set(id, callback);
    }
    activeDispatchDepth++;
    try {
      op_inspector_dispatch(this.#connection, JSONStringify(message));
    } finally {
      activeDispatchDepth--;
    }
    if (activeDispatchDepth === 0) {
      drainAllPendingSessions();
    }
  }

  disconnect() {
    if (!this.#connection) {
      return;
    }
    op_inspector_disconnect(this.#connection);
    if (this.#networkEnabled) {
      this.#networkEnabled = false;
      networkEnabledCount--;
    }
    if (this.#domStorageEnabled) {
      this.#domStorageEnabled = false;
      domStorageEnabledCount--;
    }
    this.#connection = null;
    for (
      const { 1: callback } of new SafeMapIterator(this.#messageCallbacks)
    ) {
      lazyProcess().default.nextTick(callback, new ERR_INSPECTOR_CLOSED());
    }
    this.#messageCallbacks.clear();
    this.#nextId = 1;
    this.#pendingMessages.length = 0;
    this.#queuedForDrain = false;
    this.#isDraining = false;
  }
}

function open(port, host, wait) {
  if (op_inspector_enabled()) {
    throw new ERR_INSPECTOR_ALREADY_ACTIVATED();
  }
  // inspectorOpen() currently does not typecheck its arguments and adding
  // such checks would be a potentially breaking change. However, the native
  // open() function requires the port to fit into a 16-bit unsigned integer,
  // causing an integer overflow otherwise, so we at least need to prevent that.
  if (isUint32(port)) {
    validateInt32(port, "port", 0, 65535);
  } else {
    // equiv of handling args[0]->IsUint32()
    port = undefined;
  }
  if (typeof host !== "string") {
    // equiv of handling args[1]->IsString()
    host = undefined;
  }

  if (host && !isLoopback(host)) {
    lazyProcess().default.emitWarning(
      "Binding the inspector to a public IP with an open port is insecure, " +
        "as it allows external hosts to connect to the inspector " +
        "and perform a remote code execution attack. " +
        "Documentation can be found at " +
        "https://nodejs.org/api/cli.html#--inspecthostport",
      "SecurityWarning",
    );
  }

  op_inspector_open(port, host, !!wait);

  return {
    __proto__: null,
    [SymbolDispose]() {
      op_inspector_close();
    },
  };
}

function close() {
  op_inspector_close();
}

function url() {
  const u = op_inspector_url();
  if (u === null) {
    return undefined;
  }
  return u;
}

function waitForDebugger() {
  if (!op_inspector_wait()) {
    throw new ERR_INSPECTOR_NOT_ACTIVE();
  }
}

function requireField(obj, key, message) {
  if (obj === undefined || obj === null || obj[key] === undefined) {
    throw new TypeError(message);
  }
}

function validateHeadersObject(headers, missingMessage) {
  if (typeof headers !== "object" || headers === null) {
    throw new TypeError(missingMessage);
  }
  const keys = ObjectKeys(headers);
  for (const k of new SafeArrayIterator(keys)) {
    if (typeof headers[k] !== "string") {
      throw new TypeError("Invalid header value in event");
    }
  }
}

function validateStorageId(params) {
  requireField(params, "storageId", "Missing storageId in event");
  const storageId = params.storageId;
  if (typeof storageId !== "object" || storageId === null) {
    throw new TypeError("Missing storageId in event");
  }
  requireField(
    storageId,
    "securityOrigin",
    "Missing securityOrigin in storageId",
  );
  requireField(storageId, "storageKey", "Missing storageKey in storageId");
}

function validateNetworkEventParams(eventName, params) {
  validateObject(params, "params");
  switch (eventName) {
    case "Network.requestWillBeSent": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "timestamp", "Missing timestamp in event");
      requireField(params, "wallTime", "Missing wallTime in event");
      requireField(params, "request", "Missing request in event");
      const req = params.request;
      if (typeof req !== "object" || req === null) {
        throw new TypeError("Missing request in event");
      }
      requireField(req, "url", "Missing request.url in event");
      requireField(req, "method", "Missing request.method in event");
      validateHeadersObject(req.headers, "Missing request.headers in event");
      break;
    }
    case "Network.responseReceived": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "timestamp", "Missing timestamp in event");
      requireField(params, "type", "Missing type in event");
      requireField(params, "response", "Missing response in event");
      const res = params.response;
      if (typeof res !== "object" || res === null) {
        throw new TypeError("Missing response in event");
      }
      requireField(res, "url", "Missing response.url in event");
      requireField(res, "status", "Missing response.status in event");
      requireField(res, "statusText", "Missing response.statusText in event");
      validateHeadersObject(res.headers, "Missing response.headers in event");
      break;
    }
    case "Network.loadingFailed": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "timestamp", "Missing timestamp in event");
      requireField(params, "type", "Missing type in event");
      requireField(params, "errorText", "Missing errorText in event");
      break;
    }
    case "Network.loadingFinished": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "timestamp", "Missing timestamp in event");
      break;
    }
    case "Network.dataSent": {
      requireField(params, "requestId", "Missing requestId in event");
      if (!params.finished) {
        requireField(params, "timestamp", "Missing timestamp in event");
        requireField(params, "dataLength", "Missing dataLength in event");
        requireField(params, "data", "Missing data in event");
        if (
          typeof params.data !== "string" &&
          TypedArrayPrototypeGetSymbolToStringTag(params.data) !==
            "Uint8Array" &&
          !ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, params.data)
        ) {
          throw new TypeError("Expected data to be Uint8Array in event");
        }
      }
      break;
    }
    case "Network.dataReceived": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "timestamp", "Missing timestamp in event");
      requireField(params, "dataLength", "Missing dataLength in event");
      requireField(
        params,
        "encodedDataLength",
        "Missing encodedDataLength in event",
      );
      requireField(params, "data", "Missing data in event");
      if (
        typeof params.data !== "string" &&
        TypedArrayPrototypeGetSymbolToStringTag(params.data) !== "Uint8Array" &&
        !ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, params.data)
      ) {
        throw new TypeError("Expected data to be Uint8Array in event");
      }
      break;
    }
    case "Network.webSocketCreated": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "url", "Missing url in event");
      break;
    }
    case "Network.webSocketClosed": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "timestamp", "Missing timestamp in event");
      break;
    }
    case "Network.webSocketHandshakeResponseReceived": {
      requireField(params, "requestId", "Missing requestId in event");
      requireField(params, "timestamp", "Missing timestamp in event");
      requireField(params, "response", "Missing response in event");
      const res = params.response;
      if (typeof res !== "object" || res === null) {
        throw new TypeError("Missing response in event");
      }
      requireField(res, "status", "Missing response.status in event");
      requireField(res, "statusText", "Missing response.statusText in event");
      validateHeadersObject(res.headers, "Missing response.headers in event");
      break;
    }
  }
}

function validateAndNormalizeDOMStorageParams(eventName, params) {
  validateObject(params, "params");
  switch (eventName) {
    case "DOMStorage.domStorageItemAdded": {
      validateStorageId(params);
      requireField(params, "key", "Missing key in event");
      requireField(params, "newValue", "Missing newValue in event");
      return params;
    }
    case "DOMStorage.domStorageItemRemoved": {
      validateStorageId(params);
      requireField(params, "key", "Missing key in event");
      return params;
    }
    case "DOMStorage.domStorageItemUpdated": {
      validateStorageId(params);
      requireField(params, "key", "Missing key in event");
      requireField(params, "oldValue", "Missing oldValue in event");
      requireField(params, "newValue", "Missing newValue in event");
      return params;
    }
    case "DOMStorage.domStorageItemsCleared": {
      validateStorageId(params);
      return params;
    }
    case "DOMStorage.registerStorage": {
      requireField(params, "isLocalStorage", "Missing isLocalStorage in event");
      requireField(params, "storageMap", "Missing storageMap in event");
      const map = params.storageMap;
      if (typeof map !== "object" || map === null) {
        throw new TypeError("Missing storageMap in event");
      }
      let keys;
      try {
        keys = ObjectKeys(map);
      } catch {
        throw new Error("Failed to get property names from storageMap");
      }
      const copy = { __proto__: null };
      for (const k of new SafeArrayIterator(keys)) {
        try {
          copy[k] = map[k];
        } catch {
          throw new Error("Failed to get value from storageMap");
        }
      }
      return ObjectAssign({ __proto__: null }, params, { storageMap: copy });
    }
  }
  return params;
}

function broadcastToFrontend(eventName, params) {
  validateString(eventName, "eventName");
  if (params) {
    validateObject(params, "params");
  }
  op_inspector_emit_protocol_event(eventName, JSONStringify(params ?? {}));
}

function broadcastNetworkEvent(eventName, params) {
  if (params !== undefined) {
    validateObject(params, "params");
  }
  if (networkEnabledCount === 0) return;
  validateNetworkEventParams(eventName, params);
  broadcastToFrontend(eventName, params);
}

function broadcastNetworkData(eventName, params) {
  if (params !== undefined) {
    validateObject(params, "params");
  }
  if (networkEnabledCount === 0) return;
  validateNetworkEventParams(eventName, params);
  if (params && params.data !== undefined) {
    const encoded = encodeNetworkData(params.data);
    if (encoded !== params.data) {
      params = ObjectAssign({ __proto__: null }, params, { data: encoded });
    }
  }
  broadcastToFrontend(eventName, params);
}

function broadcastDOMStorageEvent(eventName, params) {
  if (params !== undefined) {
    validateObject(params, "params");
  }
  if (domStorageEnabledCount === 0) return;
  const normalized = validateAndNormalizeDOMStorageParams(eventName, params);
  broadcastToFrontend(eventName, normalized);
}

const Network = {
  requestWillBeSent: (params) =>
    broadcastNetworkEvent("Network.requestWillBeSent", params),
  responseReceived: (params) =>
    broadcastNetworkEvent("Network.responseReceived", params),
  loadingFinished: (params) =>
    broadcastNetworkEvent("Network.loadingFinished", params),
  loadingFailed: (params) =>
    broadcastNetworkEvent("Network.loadingFailed", params),
  dataReceived: (params) =>
    broadcastNetworkData("Network.dataReceived", params),
  dataSent: (params) => broadcastNetworkData("Network.dataSent", params),
  webSocketCreated: (params) =>
    broadcastNetworkEvent("Network.webSocketCreated", params),
  webSocketHandshakeResponseReceived: (params) =>
    broadcastNetworkEvent("Network.webSocketHandshakeResponseReceived", params),
  webSocketClosed: (params) =>
    broadcastNetworkEvent("Network.webSocketClosed", params),
};

const DOMStorage = {
  domStorageItemAdded: (params) =>
    broadcastDOMStorageEvent("DOMStorage.domStorageItemAdded", params),
  domStorageItemRemoved: (params) =>
    broadcastDOMStorageEvent("DOMStorage.domStorageItemRemoved", params),
  domStorageItemUpdated: (params) =>
    broadcastDOMStorageEvent("DOMStorage.domStorageItemUpdated", params),
  domStorageItemsCleared: (params) =>
    broadcastDOMStorageEvent("DOMStorage.domStorageItemsCleared", params),
  registerStorage: (params) =>
    broadcastDOMStorageEvent("DOMStorage.registerStorage", params),
};

const inspectorConsole = op_get_extras_binding_object().console;

const inspectorExports = {
  close,
  console: inspectorConsole,
  DOMStorage,
  Network,
  open,
  Session,
  url,
  waitForDebugger,
};

ObjectDefineProperty(inspectorExports, SymbolFor("denext.nodeInspectCli"), {
  __proto__: null,
  value(argv) {
    const proc = lazyProcess();
    const { start } = core.loadExtScript(
      "ext:deno_node/internal/debugger/inspect.js",
    );
    return start(argv, proc.stdin, proc.stdout);
  },
});

return inspectorExports;
})();
