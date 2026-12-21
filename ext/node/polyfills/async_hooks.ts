// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

(function () {
const { core, primordials } = __bootstrap;
const {
  validateFunction,
  validateObject,
  validateString,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { ERR_ASYNC_TYPE, ERR_INVALID_ASYNC_ID } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const {
  AsyncHook,
  emitAfter,
  emitBefore,
  emitDestroy: emitDestroyHook,
  emitInit,
  enterAsyncResource,
  exitAsyncResource,
  executionAsyncId: internalExecutionAsyncId,
  triggerAsyncId: internalTriggerAsyncId,
  executionAsyncResource: internalExecutionAsyncResource,
  getDefaultTriggerAsyncId,
  hasHooks,
  constants: { kInit, kDestroy },
  newAsyncId,
} = core.loadExtScript("ext:deno_node/internal/async_hooks.ts");
const { kEmptyObject } = core.loadExtScript("ext:deno_node/internal/util.mjs");

const {
  ObjectDefineProperties,
  ReflectApply,
  FunctionPrototypeBind,
  ArrayPrototypeUnshift,
  NumberIsSafeInteger,
  ObjectFreeze,
  SafeFinalizationRegistry,
  SafeArrayIterator,
  Symbol,
  SymbolDispose,
} = primordials;

const {
  AsyncVariable,
  getAsyncContext,
  setAsyncContext,
} = core;

// FinalizationRegistry to emit the async hook destroy callback when an
// AsyncResource is garbage collected, matching Node.js behaviour.
const asyncResourceRegistry = new SafeFinalizationRegistry(
  (asyncId: number) => emitDestroyHook(asyncId),
);

// Two distinct sentinels, because `getStore()` has to tell three states apart
// without allocating a wrapper for ordinary stores: "no store because we are
// inside `exit()`", "a store whose value happens to be `undefined`", and "no
// store at all", which is the only one that falls back to `defaultValue`.
// Collapsing the first two loses the `disable()` case, where the context still
// holds the sentinel written by `enterWith(undefined)`.
const kExitedStore = Symbol("kExitedStore");
const kUndefinedStore = Symbol("kUndefinedStore");

class AsyncResource {
  type: string;
  #snapshot: unknown;
  #asyncId: number;
  #triggerAsyncId: number;

  constructor(
    type: string,
    opts: number | { triggerAsyncId?: number; requireManualDestroy?: boolean } =
      kEmptyObject,
  ) {
    validateString(type, "type");
    let triggerAsyncId = opts;
    let requireManualDestroy = false;
    if (typeof opts !== "number") {
      triggerAsyncId = opts.triggerAsyncId === undefined
        ? getDefaultTriggerAsyncId()
        : opts.triggerAsyncId;
      requireManualDestroy = !!opts.requireManualDestroy;
    }
    // Unlike emitInitScript, AsyncResource doesn't support null as the
    // triggerAsyncId.
    if (
      !NumberIsSafeInteger(triggerAsyncId) || (triggerAsyncId as number) < -1
    ) {
      throw new ERR_INVALID_ASYNC_ID("triggerAsyncId", triggerAsyncId);
    }
    this.type = type;
    this.#snapshot = getAsyncContext();
    this.#asyncId = newAsyncId();
    this.#triggerAsyncId = triggerAsyncId as number;
    // Fire the init hook so that async_hooks.createHook({ init }) callbacks
    // receive this resource, matching Node.js behaviour.
    if (hasHooks(kInit)) {
      if (type.length === 0) {
        throw new ERR_ASYNC_TYPE(type);
      }
      emitInit(this.#asyncId, type, this.#triggerAsyncId, this);
    }
    // Register with the FinalizationRegistry so emitDestroy is called when
    // this object is garbage collected. Pass `this` as the unregister token so
    // emitDestroy() can cancel the finalizer.
    if (!requireManualDestroy && hasHooks(kDestroy)) {
      asyncResourceRegistry.register(this, this.#asyncId, this);
    }
  }

  asyncId() {
    return this.#asyncId;
  }

  triggerAsyncId() {
    return this.#triggerAsyncId;
  }

  runInAsyncScope(
    fn: (...args: unknown[]) => unknown,
    thisArg: unknown,
    ...args: unknown[]
  ) {
    const previousContext = getAsyncContext();
    emitBefore(this.#asyncId, this.#triggerAsyncId, this);
    try {
      setAsyncContext(this.#snapshot);
      // Enter this resource as the current executionAsyncResource() so that
      // user code inside the scope observes `this` as the active resource.
      const prevResource = enterAsyncResource(this);
      try {
        return ReflectApply(fn, thisArg, args);
      } finally {
        exitAsyncResource(prevResource);
      }
    } finally {
      setAsyncContext(previousContext);
      emitAfter(this.#asyncId);
    }
  }

  emitDestroy() {
    asyncResourceRegistry.unregister(this);
    emitDestroyHook(this.#asyncId);
    return this;
  }

  bind(fn: (...args: unknown[]) => unknown, thisArg) {
    validateFunction(fn, "fn");
    let bound;
    if (thisArg === undefined) {
      // deno-lint-ignore no-this-alias
      const resource = this;
      bound = function (...args) {
        ArrayPrototypeUnshift(args, fn, this);
        return ReflectApply(resource.runInAsyncScope, resource, args);
      };
    } else {
      bound = FunctionPrototypeBind(this.runInAsyncScope, this, fn, thisArg);
    }
    ObjectDefineProperties(bound, {
      "length": {
        __proto__: null,
        configurable: true,
        enumerable: false,
        value: fn.length,
        writable: false,
      },
    });
    return bound;
  }

  static bind(
    fn: (...args: unknown[]) => unknown,
    type?: string,
    thisArg?: AsyncResource,
  ) {
    type = type || fn.name || "bound-anonymous-fn";
    // deno-lint-ignore deno-internal/prefer-primordials -- `bind` is AsyncResource's own method, not Function.prototype.bind
    return (new AsyncResource(type)).bind(fn, thisArg);
  }
}

class AsyncLocalStorage {
  #variable = new AsyncVariable();
  // deno-lint-ignore no-explicit-any
  #defaultValue: any = undefined;
  #name = "";
  enabled = false;

  constructor(
    options: { defaultValue?: unknown; name?: string } = kEmptyObject,
  ) {
    validateObject(options, "options");
    this.#defaultValue = options.defaultValue;
    if (options.name !== undefined) {
      this.#name = `${options.name}`;
    }
  }

  get name() {
    return this.#name;
  }

  // deno-lint-ignore no-explicit-any
  run(store: any, callback: any, ...args: any[]): any {
    // Node's AsyncContextFrame backend (its default since Node 24) runs
    // `run()` through `enterWith()`, and APM agents rely on it: they detect
    // that backend by overriding `enterWith` on a probe instance, and they
    // wrap `enterWith` alone to observe every store change. Only THIS
    // AsyncLocalStorage's slot is restored on exit so `otherAls.enterWith()`
    // called inside `callback` is preserved (matching Node's isolation).
    const priorRaw = this.#variable.get();
    const enterWith = this.enterWith;
    if (enterWith === kEnterWith) {
      this.enabled = true;
      this.#variable.enter(store === undefined ? kUndefinedStore : store);
      try {
        return ReflectApply(callback, null, args);
      } finally {
        if (this.enabled) {
          this.#variable.enter(priorRaw);
        }
      }
    }
    const prior = this.getStore();
    const hadRaw = priorRaw !== undefined;
    ReflectApply(enterWith, this, [store]);
    try {
      return ReflectApply(callback, null, args);
    } finally {
      if (this.enabled) {
        ReflectApply(this.enterWith, this, [prior]);
        if (!hadRaw) {
          this.#variable.enter(undefined);
        }
      }
    }
  }

  // Node 25.9: enters `store` until the returned scope is disposed (`using`).
  withScope(store: unknown): RunScope {
    return new RunScope(this, store);
  }

  // deno-lint-ignore no-explicit-any
  exit(callback: (...args: unknown[]) => any, ...args: any[]): any {
    const priorRaw = this.#variable.get();
    this.#variable.enter(kExitedStore);
    try {
      return ReflectApply(callback, null, args);
    } finally {
      this.#variable.enter(priorRaw);
    }
  }

  // deno-lint-ignore no-explicit-any
  getStore(): any {
    const store = this.#variable.get();
    // `exit()` means "no store", regardless of `enabled` or `defaultValue`.
    if (store === kExitedStore) {
      return undefined;
    }
    if (!this.enabled) {
      return this.#defaultValue;
    }
    // A store explicitly set to `undefined` is not the same as no store, so it
    // must not fall back to `defaultValue`.
    if (store === kUndefinedStore) {
      return undefined;
    }
    return store === undefined ? this.#defaultValue : store;
  }

  enterWith(store: unknown) {
    this.enabled = true;
    this.#variable.enter(store === undefined ? kUndefinedStore : store);
  }

  disable() {
    this.enabled = false;
    this.#variable.enter(undefined);
  }

  static bind(fn: (...args: unknown[]) => unknown) {
    // deno-lint-ignore deno-internal/prefer-primordials -- `bind` is AsyncResource's own static method, not Function.prototype.bind
    return AsyncResource.bind(fn);
  }

  static snapshot() {
    const resource = new AsyncResource("AsyncLocalStorage.snapshot");
    return function (
      cb: (...args: unknown[]) => unknown,
      ...args: unknown[]
    ) {
      return resource.runInAsyncScope(
        cb,
        null,
        ...new SafeArrayIterator(args),
      );
    };
  }
}

const kEnterWith = AsyncLocalStorage.prototype.enterWith;

// The scope `AsyncLocalStorage.prototype.withScope()` returns: Node's
// lib/internal/async_local_storage/run_scope.js.
class RunScope {
  #storage: AsyncLocalStorage;
  #previousStore: unknown;
  #disposed = false;

  constructor(storage: AsyncLocalStorage, store: unknown) {
    this.#storage = storage;
    this.#previousStore = storage.getStore();
    storage.enterWith(store);
  }

  dispose() {
    if (this.#disposed) {
      return;
    }
    this.#disposed = true;
    this.#storage.enterWith(this.#previousStore);
  }

  [SymbolDispose]() {
    this.dispose();
  }
}

// Re-export executionAsyncId from internal
const executionAsyncId = internalExecutionAsyncId;

const triggerAsyncId = internalTriggerAsyncId;

const executionAsyncResource = internalExecutionAsyncResource;

const asyncWrapProviders = ObjectFreeze({
  __proto__: null,
  NONE: 0,
  DIRHANDLE: 1,
  DNSCHANNEL: 2,
  ELDHISTOGRAM: 3,
  FILEHANDLE: 4,
  FILEHANDLECLOSEREQ: 5,
  BLOBREADER: 6,
  FSEVENTWRAP: 7,
  FSREQCALLBACK: 8,
  FSREQPROMISE: 9,
  GETADDRINFOREQWRAP: 10,
  GETNAMEINFOREQWRAP: 11,
  HEAPSNAPSHOT: 12,
  HTTP2SESSION: 13,
  HTTP2STREAM: 14,
  HTTP2PING: 15,
  HTTP2SETTINGS: 16,
  HTTPINCOMINGMESSAGE: 17,
  HTTPCLIENTREQUEST: 18,
  JSSTREAM: 19,
  JSUDPWRAP: 20,
  MESSAGEPORT: 21,
  PIPECONNECTWRAP: 22,
  PIPESERVERWRAP: 23,
  PIPEWRAP: 24,
  PROCESSWRAP: 25,
  PROMISE: 26,
  QUERYWRAP: 27,
  QUIC_ENDPOINT: 28,
  QUIC_LOGSTREAM: 29,
  QUIC_PACKET: 30,
  QUIC_SESSION: 31,
  QUIC_STREAM: 32,
  QUIC_UDP: 33,
  SHUTDOWNWRAP: 34,
  SIGNALWRAP: 35,
  STATWATCHER: 36,
  STREAMPIPE: 37,
  TCPCONNECTWRAP: 38,
  TCPSERVERWRAP: 39,
  TCPWRAP: 40,
  TTYWRAP: 41,
  UDPSENDWRAP: 42,
  UDPWRAP: 43,
  SIGINTWATCHDOG: 44,
  WORKER: 45,
  WORKERHEAPSNAPSHOT: 46,
  WRITEWRAP: 47,
  ZLIB: 48,
  CHECKPRIMEREQUEST: 49,
  PBKDF2REQUEST: 50,
  KEYPAIRGENREQUEST: 51,
  KEYGENREQUEST: 52,
  KEYEXPORTREQUEST: 53,
  CIPHERREQUEST: 54,
  DERIVEBITSREQUEST: 55,
  HASHREQUEST: 56,
  RANDOMBYTESREQUEST: 57,
  RANDOMPRIMEREQUEST: 58,
  SCRYPTREQUEST: 59,
  SIGNREQUEST: 60,
  TLSWRAP: 61,
  VERIFYREQUEST: 62,
});

// Use the AsyncHook from the internal module
function createHook(callbacks: {
  init?: (
    asyncId: number,
    type: string,
    triggerAsyncId: number,
    resource: unknown,
  ) => void;
  before?: (asyncId: number) => void;
  after?: (asyncId: number) => void;
  destroy?: (asyncId: number) => void;
  promiseResolve?: (asyncId: number) => void;
  trackPromises?: boolean;
}) {
  return new AsyncHook(callbacks);
}

return {
  default: {
    AsyncLocalStorage,
    createHook,
    executionAsyncId,
    triggerAsyncId,
    executionAsyncResource,
    asyncWrapProviders,
    AsyncResource,
  },
  AsyncLocalStorage,
  AsyncResource,
  createHook,
  executionAsyncId,
  triggerAsyncId,
  executionAsyncResource,
  asyncWrapProviders,
};
})();
