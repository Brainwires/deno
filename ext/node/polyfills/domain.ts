// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.
// This code has been inspired by https://github.com/bevry/domain-browser/commit/8bce7f4a093966ca850da75b024239ad5d0b33c6
// deno-lint-ignore-file no-process-global

(function () {
const { core, primordials } = __bootstrap;
const { ERR_UNHANDLED_ERROR } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const { AsyncHook } = core.loadExtScript(
  "ext:deno_node/internal/async_hooks.ts",
);
const {
  ArrayPrototypeEvery,
  ArrayPrototypeIndexOf,
  ArrayPrototypeLastIndexOf,
  ArrayPrototypePush,
  ArrayPrototypeSlice,
  ArrayPrototypeSplice,
  ErrorPrototype,
  FunctionPrototypeCall,
  ObjectDefineProperty,
  ObjectPrototypeIsPrototypeOf,
  PromisePrototype,
  ReflectApply,
  SafeMap,
  SafeSet,
  SafeWeakMap,
  SafeWeakRef,
  SetPrototypeAdd,
  SetPrototypeDelete,
  StringPrototypeEndsWith,
  Symbol,
  WeakMapPrototypeGet,
  WeakMapPrototypeSet,
  WeakRefPrototypeDeref,
} = primordials;
const { EventEmitter } = core.loadExtScript("ext:deno_node/_events.mjs");
const lazyProcess = core.createLazyLoader("node:process");
function getProcess() {
  return lazyProcess().default;
}

const kWeak = Symbol("kWeak");

class WeakDomainRef {
  #weak;
  #strong = null;
  #refCount = 0;

  constructor(domain) {
    this.#weak = new SafeWeakRef(domain);
  }

  get() {
    return this.#strong ?? WeakRefPrototypeDeref(this.#weak);
  }

  incRef() {
    if (this.#refCount === 0) {
      this.#strong = WeakRefPrototypeDeref(this.#weak) ?? null;
    }
    this.#refCount++;
  }

  decRef() {
    if (this.#refCount > 0) {
      this.#refCount--;
      if (this.#refCount === 0) {
        this.#strong = null;
      }
    }
  }
}

const stack = [];
let active = null;

// Map asyncId -> WeakDomainRef for tracking async operations without leaking
// domains when destroy hooks do not run.
const pairing = new SafeMap();
const pinnedIds = new SafeSet();
const vmPromises = new SafeWeakMap();

// Async hook to track domain associations across async operations
const asyncHook = new AsyncHook({
  init(asyncId, type, _triggerAsyncId, resource) {
    const proc = getProcess();
    if (proc.domain !== null && proc.domain !== undefined) {
      // Record which domain this async operation belongs to
      const ref = proc.domain[kWeak];
      pairing.set(asyncId, ref);
      // One-shot native request wraps (crypto *REQUEST, FSREQCALLBACK) pass a
      // transient resource object and always fire destroy; pin the domain ref
      // until destroy so GC does not drop it before the callback runs.
      const pinUntilDestroy = typeof resource !== "object" ||
        resource === null ||
        type === "FSREQCALLBACK" ||
        (typeof type === "string" && StringPrototypeEndsWith(type, "REQUEST"));
      if (pinUntilDestroy) {
        ref.incRef();
        SetPrototypeAdd(pinnedIds, asyncId);
      }
      // Promises from other realms (e.g. vm) must not get a .domain property
      // (it would expose host objects to the sandbox); hold the domain alive
      // via vmPromises instead.
      if (typeof resource === "object" && resource !== null) {
        if (
          type !== "PROMISE" ||
          ObjectPrototypeIsPrototypeOf(PromisePrototype, resource)
        ) {
          ObjectDefineProperty(resource, "domain", {
            __proto__: null,
            configurable: true,
            enumerable: false,
            value: proc.domain,
            writable: true,
          });
        } else {
          WeakMapPrototypeSet(vmPromises, resource, proc.domain);
        }
      }
    }
  },
  before(asyncId) {
    const current = pairing.get(asyncId);
    if (current !== undefined) {
      current.incRef();
      const domain = current.get();
      if (domain !== undefined && domain !== null) {
        domain.enter();
      }
    }
  },
  after(asyncId) {
    const current = pairing.get(asyncId);
    if (current !== undefined) {
      const domain = current.get();
      current.decRef();
      if (domain !== undefined && domain !== null) {
        domain.exit();
      }
    }
  },
  destroy(asyncId) {
    if (SetPrototypeDelete(pinnedIds, asyncId)) {
      const ref = pairing.get(asyncId);
      if (ref !== undefined) {
        ref.decRef();
      }
    }
    pairing.delete(asyncId);
  },
});

function create() {
  return new Domain();
}

function createDomain() {
  return new Domain();
}

class Domain extends EventEmitter {
  members = [];

  constructor() {
    super();
    this[kWeak] = new WeakDomainRef(this);
    patchEventEmitter();
    asyncHook.enable();

    this.on("removeListener", updateExceptionCapture);
    this.on("newListener", updateExceptionCapture);
  }

  add(ee) {
    if (ee.domain === this) {
      return;
    }

    if (ee.domain) {
      ee.domain.remove(ee);
    }

    if (this.domain && (ObjectPrototypeIsPrototypeOf(Domain.prototype, ee))) {
      for (let d = this.domain; d; d = d.domain) {
        if (ee === d) return;
      }
    }

    ObjectDefineProperty(ee, "domain", {
      __proto__: null,
      configurable: true,
      enumerable: false,
      value: this,
      writable: true,
    });
    ArrayPrototypePush(this.members, ee);
  }

  remove(ee) {
    ee.domain = null;
    const index = ArrayPrototypeIndexOf(this.members, ee);
    if (index !== -1) {
      ArrayPrototypeSplice(this.members, index, 1);
    }
  }

  bind(fn) {
    // deno-lint-ignore no-this-alias
    const self = this;
    function runBound() {
      self.enter();
      const ret = ReflectApply(fn, this, arguments);
      self.exit();
      return ret;
    }
    ObjectDefineProperty(runBound, "domain", {
      __proto__: null,
      configurable: true,
      enumerable: false,
      value: this,
      writable: true,
    });
    return runBound;
  }

  intercept(fn) {
    // deno-lint-ignore no-this-alias
    const self = this;
    function runIntercepted() {
      const first = arguments[0];
      if (first && ObjectPrototypeIsPrototypeOf(ErrorPrototype, first)) {
        first.domainBound = fn;
        first.domainThrown = false;
        ObjectDefineProperty(first, "domain", {
          __proto__: null,
          configurable: true,
          enumerable: false,
          value: self,
          writable: true,
        });
        self.emit("error", first);
        return;
      }
      self.enter();
      const ret = ReflectApply(fn, this, ArrayPrototypeSlice(arguments, 1));
      self.exit();
      return ret;
    }
    return runIntercepted;
  }

  run(fn, ...args) {
    this.enter();
    const ret = ReflectApply(fn, this, args);
    this.exit();
    return ret;
  }

  dispose() {
    this._disposed = true;
    this.removeAllListeners();
    return this;
  }

  enter() {
    active = getProcess().domain = this;
    ArrayPrototypePush(stack, this);
    updateExceptionCapture();
    return this;
  }

  exit() {
    // Don't do anything if this domain is not on the stack.
    const index = ArrayPrototypeLastIndexOf(stack, this);
    if (index === -1) return this;
    // Exit all domains until this one.
    ArrayPrototypeSplice(stack, index);
    active = stack.length === 0 ? undefined : stack[stack.length - 1];
    getProcess().domain = active;
    updateExceptionCapture();
    return this;
  }

  _errorHandler(er) {
    return domainUncaughtExceptionHandler(er, this);
  }
}

let exceptionCaptureActive = false;

function updateExceptionCapture() {
  const proc = getProcess();
  const shouldCapture = !ArrayPrototypeEvery(
    stack,
    (domain) => domain.listenerCount("error") === 0,
  );

  if (shouldCapture) {
    if (!exceptionCaptureActive) {
      exceptionCaptureActive = true;
      proc.setUncaughtExceptionCaptureCallback(null);
      proc.setUncaughtExceptionCaptureCallback(
        domainUncaughtExceptionHandler,
      );
    }
  } else if (exceptionCaptureActive) {
    exceptionCaptureActive = false;
    proc.setUncaughtExceptionCaptureCallback(null);
  }
}

getProcess().on("newListener", (name, listener) => {
  if (
    name === "uncaughtException" &&
    listener !== domainUncaughtExceptionClear
  ) {
    // The first uncaughtException listener must clear the domain stack before
    // user code runs.
    const proc = getProcess();
    proc.removeListener(name, domainUncaughtExceptionClear);
    proc.prependListener(name, domainUncaughtExceptionClear);
  }
});

getProcess().on("removeListener", (name, listener) => {
  if (
    name === "uncaughtException" &&
    listener !== domainUncaughtExceptionClear
  ) {
    const proc = getProcess();
    const listeners = proc.listeners("uncaughtException");
    if (
      listeners.length === 1 &&
      listeners[0] === domainUncaughtExceptionClear
    ) {
      proc.removeListener(name, domainUncaughtExceptionClear);
    }
  }
});

function domainUncaughtExceptionClear() {
  stack.length = 0;
  active = getProcess().domain = null;
  updateExceptionCapture();
}

function domainUncaughtExceptionHandler(er, targetDomain) {
  const proc = getProcess();
  let caught = false;
  const curDomain = targetDomain ?? proc.domain;
  if (!curDomain || curDomain._disposed) {
    // No active domain or domain has been disposed, re-throw
    throw er;
  }

  if (
    (typeof er === "object" && er !== null) || typeof er === "function"
  ) {
    ObjectDefineProperty(er, "domain", {
      __proto__: null,
      configurable: true,
      enumerable: false,
      value: curDomain,
      writable: true,
    });
    er.domainThrown = true;
  }

  // Run the error handler outside of its domain, but within its parent.
  // A domain may have been entered more than once, so remove all adjacent
  // entries for the currently active domain.
  while (active === curDomain) {
    curDomain.exit();
  }

  if (stack.length === 0) {
    // Without a domain error listener, leave the error for the process-level
    // uncaughtException handler instead of emitting an error event that throws.
    if (curDomain.listenerCount("error") > 0) {
      exceptionCaptureActive = false;
      proc.setUncaughtExceptionCaptureCallback(null);
      try {
        caught = curDomain.emit("error", er);
      } finally {
        updateExceptionCapture();
      }
    }
  } else {
    try {
      caught = curDomain.emit("error", er);
    } catch (handlerError) {
      // Let the parent domain handle errors thrown by a child domain's handler.
      // If there is no parent, pass the error on to the process-level handler.
      updateExceptionCapture();
      if (stack.length > 0) {
        active = proc.domain = stack[stack.length - 1];
        caught = domainUncaughtExceptionHandler(handlerError, active);
      } else {
        throw handlerError;
      }
    }
  }

  // An uncaught exception ends the current turn. No entered domains should
  // remain active when unrelated work begins on a later turn.
  domainUncaughtExceptionClear();

  return caught;
}

let patched = false;
/** Patches EventEmitter method to make it domain-aware.
 * This happens at top-level of domain module in Node. That works because
 * Node uses cjs for internal modules. We do this patching at constructor
 * of Domain class to best approximate that behavior. */
function patchEventEmitter() {
  if (patched) return;
  patched = true;

  EventEmitter.usingDomains = true;

  const eventInit = EventEmitter.init;
  EventEmitter.init = function (opts) {
    ObjectDefineProperty(this, "domain", {
      __proto__: null,
      configurable: true,
      enumerable: false,
      value: null,
      writable: true,
    });
    if (active && !ObjectPrototypeIsPrototypeOf(Domain.prototype, this)) {
      this.domain = active;
    }

    return FunctionPrototypeCall(eventInit, this, opts);
  };

  const eventEmit = EventEmitter.prototype.emit;
  EventEmitter.prototype.emit = function emit(...args) {
    const proc = getProcess();
    const domain = this.domain;

    const type = args[0];
    const shouldEmitError = type === "error" &&
      this.listenerCount(type) > 0;

    // Just call original emit if current EE instance has an error listener,
    // there's no active domain, `.domain` is not a Domain instance, or this
    // is process.
    if (
      shouldEmitError || domain === null || domain === undefined ||
      !ObjectPrototypeIsPrototypeOf(Domain.prototype, domain) ||
      this === proc
    ) {
      return ReflectApply(eventEmit, this, args);
    }

    if (type === "error") {
      const er = args.length > 1 && args[1]
        ? args[1]
        : new ERR_UNHANDLED_ERROR();

      if (typeof er === "object") {
        er.domainEmitter = this;
        ObjectDefineProperty(er, "domain", {
          __proto__: null,
          configurable: true,
          enumerable: false,
          value: domain,
          writable: true,
        });
        er.domainThrown = false;
      }

      // Remove the current domain (and its duplicates) from the domains stack and
      // set the active domain to its parent (if any) so that the domain's error
      // handler doesn't run in its own context. This prevents any event emitter
      // created or any exception thrown in that error handler from recursively
      // executing that error handler.
      const origDomainsStack = ArrayPrototypeSlice(stack);
      const origActiveDomain = proc.domain;

      // Travel the domains stack from top to bottom to find the first domain
      // instance that is not a duplicate of the current active domain.
      let idx = stack.length - 1;
      while (idx > -1 && proc.domain === stack[idx]) {
        --idx;
      }

      // Change the stack to not contain the current active domain, and only the
      // domains above it on the stack.
      if (idx < 0) {
        stack.length = 0;
      } else {
        ArrayPrototypeSplice(stack, idx + 1);
      }

      // Change the current active domain
      if (stack.length > 0) {
        active = proc.domain = stack[stack.length - 1];
      } else {
        active = proc.domain = null;
      }

      updateExceptionCapture();

      domain.emit("error", er);

      // Now that the domain's error handler has completed, restore the domains
      // stack in place and the active domain to their original values.
      stack.length = 0;
      for (let i = 0; i < origDomainsStack.length; i++) {
        ArrayPrototypePush(stack, origDomainsStack[i]);
      }
      active = proc.domain = origActiveDomain;
      updateExceptionCapture();

      return false;
    }

    domain.enter();
    const ret = ReflectApply(eventEmit, this, args);
    domain.exit();

    return ret;
  };

  if (typeof globalThis.addEventListener === "function") {
    globalThis.addEventListener("unhandledrejection", (event) => {
      const proc = getProcess();
      if (proc.listenerCount("unhandledRejection") > 0) {
        return;
      }
      const promise = event.promise;
      if (promise === null || promise === undefined) {
        return;
      }
      const domain = promise.domain ?? WeakMapPrototypeGet(vmPromises, promise);
      if (
        !domain ||
        !ObjectPrototypeIsPrototypeOf(Domain.prototype, domain) ||
        domain._disposed ||
        domain.listenerCount("error") === 0
      ) {
        return;
      }
      if (domainUncaughtExceptionHandler(event.reason, domain)) {
        event.preventDefault();
      }
    });
  }
}

patchEventEmitter();

const defaultExport = {
  get _stack() {
    return stack;
  },
  set _stack(v) {
    stack.length = 0;
    if (v) {
      for (let i = 0; i < v.length; i++) {
        ArrayPrototypePush(stack, v[i]);
      }
    }
  },
  get active() {
    return active;
  },
  set active(v) {
    active = v;
  },
  create,
  createDomain,
  Domain,
};

return {
  default: defaultExport,
  _stack: stack,
  create,
  get active() {
    return active;
  },
  createDomain,
  Domain,
};
})();
