// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

(function () {
const { core, primordials } = __bootstrap;
const {
  ArrayPrototypePush,
  ArrayPrototypeSlice,
  PromisePrototypeThen,
  PromiseReject,
  PromiseResolve,
  PromiseWithResolvers,
  ReflectApply,
  SymbolDispose,
} = primordials;

const {
  AbortError,
  NodeError,
  codes,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const {
  validateAbortSignal,
  validateBoolean,
  validateFunction,
  validateInteger,
  validateObject,
  validateOneOf,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { addAbortListener } = core.loadExtScript(
  "ext:deno_node/internal/events/abort_listener.mjs",
);
const {
  createAbortError,
  defineWrapperProperties,
} = core.loadExtScript("ext:deno_node/internal/util/wrapped_function.js");
const { kEmptyObject } = core.loadExtScript("ext:deno_node/internal/util.mjs");
const { TIMEOUT_MAX } = core.loadExtScript(
  "ext:deno_node/internal/timers.mjs",
);
const { clearTimeout, setTimeout } = core.loadExtScript(
  "ext:deno_node/timers.ts",
);
const lazyBindingMod = core.createLazyLoader(
  "ext:deno_node/internal_binding/mod.ts",
);

const ERR_THROTTLED = codes.ERR_THROTTLED ??
  class ERR_THROTTLED extends NodeError {
    constructor() {
      super("ERR_THROTTLED", "The call was dropped by the throttled function");
    }
  };

function markPromiseAsHandled(promise) {
  PromisePrototypeThen(promise, undefined, () => {});
}

let timersBinding;

/**
 * @typedef {object} ThrottleOptions
 * @property {number} [concurrency] The maximum number of unsettled invocations.
 * @property {number} [maxPending] The maximum number of queued calls.
 * @property {'queue'|'drop'} [overflow] How calls exceeding the limit are handled.
 * @property {AbortSignal} [signal] An AbortSignal that cancels pending and future calls.
 * @property {boolean} [strict] Whether to enforce the limit over a rolling interval.
 */

/**
 * Creates a function that invokes `fn` at most `limit` times per `interval`.
 * @param {Function} fn
 * @param {number} limit
 * @param {number} interval
 * @param {ThrottleOptions} [options]
 * @returns {Function}
 */
function throttle(fn, limit, interval, options = kEmptyObject) {
  validateFunction(fn, "fn");
  validateInteger(limit, "limit", 1);
  validateInteger(interval, "interval", 0, TIMEOUT_MAX);
  validateObject(options, "options");

  const {
    concurrency = Infinity,
    maxPending = Infinity,
    overflow = "queue",
    signal,
    strict = false,
  } = options;

  if (concurrency !== Infinity) {
    validateInteger(concurrency, "options.concurrency", 1);
  }
  if (maxPending !== Infinity) {
    validateInteger(maxPending, "options.maxPending", 0);
  }
  validateOneOf(overflow, "options.overflow", ["queue", "drop"]);
  validateAbortSignal(signal, "options.signal");
  validateBoolean(strict, "options.strict");

  if (signal?.aborted) {
    throw new AbortError(undefined, { __proto__: null, cause: signal.reason });
  }

  timersBinding ??= lazyBindingMod().getBinding("timers");

  let abortError;
  let abortListener;
  let activeCount = 0;
  let pendingCalls = [];
  let pendingIndex = 0;
  let refed = true;
  let strictIndex = 0;
  let strictTicks = [];
  let timeout;
  let windowCount = 0;
  let windowStart;

  function pendingCount() {
    return pendingCalls.length - pendingIndex;
  }

  function dequeue() {
    const call = pendingCalls[pendingIndex];
    pendingCalls[pendingIndex++] = undefined;

    if (pendingIndex === pendingCalls.length) {
      pendingCalls = [];
      pendingIndex = 0;
      stopListeningForAbort();
    } else if (pendingIndex > 1024 && pendingIndex * 2 >= pendingCalls.length) {
      pendingCalls = ArrayPrototypeSlice(pendingCalls, pendingIndex);
      pendingIndex = 0;
    }

    return call;
  }

  function rejectPending(error) {
    const calls = pendingCalls;
    const start = pendingIndex;
    pendingCalls = [];
    pendingIndex = 0;
    stopListeningForAbort();
    for (let i = start; i < calls.length; i++) {
      calls[i].reject(error);
    }
  }

  function resetLimiter() {
    strictIndex = 0;
    strictTicks = [];
    windowCount = 0;
    windowStart = undefined;
  }

  function cancelWithError(error) {
    if (timeout !== undefined) {
      clearTimeout(timeout);
      timeout = undefined;
    }
    resetLimiter();
    rejectPending(error);
  }

  function cancel(reason) {
    cancelWithError(createAbortError(reason));
  }

  function abort() {
    if (abortError === undefined) {
      abortError = createAbortError(signal.reason);
    }
    cancelWithError(abortError);
  }

  function listenForAbort() {
    if (signal !== undefined && abortListener === undefined) {
      abortListener = addAbortListener(signal, abort);
    }
  }

  function stopListeningForAbort() {
    if (abortListener !== undefined) {
      abortListener[SymbolDispose]();
      abortListener = undefined;
    }
  }

  function ref() {
    refed = true;
    timeout?.ref();
    return throttled;
  }

  function unref() {
    refed = false;
    timeout?.unref();
    return throttled;
  }

  function hasImmediateCapacity() {
    if (
      signal?.aborted ||
      pendingCount() !== 0 ||
      activeCount >= concurrency
    ) {
      return false;
    }

    const now = timersBinding.getLibuvNow();
    if (strict) {
      let index = strictIndex;
      while (
        index < strictTicks.length &&
        now - strictTicks[index] >= interval
      ) {
        index++;
      }
      return strictTicks.length - index < limit;
    }

    return windowStart === undefined ||
      now - windowStart >= interval ||
      windowCount < limit;
  }

  function pruneStrictTicks(now) {
    while (
      strictIndex < strictTicks.length &&
      now - strictTicks[strictIndex] >= interval
    ) {
      strictIndex++;
    }

    if (strictIndex === strictTicks.length) {
      strictIndex = 0;
      strictTicks = [];
    } else if (strictIndex > 1024 && strictIndex * 2 >= strictTicks.length) {
      strictTicks = ArrayPrototypeSlice(strictTicks, strictIndex);
      strictIndex = 0;
    }
  }

  function hasCapacity(now) {
    if (strict) {
      pruneStrictTicks(now);
      return strictTicks.length - strictIndex < limit;
    }

    if (windowStart === undefined || now - windowStart >= interval) {
      windowCount = 0;
      windowStart = now;
    }
    return windowCount < limit;
  }

  function reserve(now) {
    if (strict) {
      ArrayPrototypePush(strictTicks, now);
    } else {
      windowCount++;
    }
  }

  function onSettled() {
    activeCount--;
    drain();
  }

  function invoke(call) {
    activeCount++;
    let resultPromise;
    try {
      resultPromise = PromiseResolve(ReflectApply(fn, throttled, call.args));
    } catch (error) {
      resultPromise = PromiseReject(error);
    }
    call.resolve(resultPromise);
    PromisePrototypeThen(resultPromise, onSettled, onSettled);
  }

  function drop() {
    const promise = PromiseReject(new ERR_THROTTLED());
    markPromiseAsHandled(promise);
    return promise;
  }

  function schedule() {
    if (
      timeout !== undefined ||
      pendingCount() === 0 ||
      activeCount >= concurrency
    ) {
      return;
    }

    const now = timersBinding.getLibuvNow();
    if (hasCapacity(now)) {
      drain();
      return;
    }

    const delay = strict
      ? strictTicks[strictIndex] + interval - now
      : windowStart + interval - now;
    timeout = setTimeout(onTimeout, delay);
    if (!refed) timeout.unref();
  }

  function drain() {
    if (signal?.aborted) {
      abort();
      return;
    }

    while (pendingCount() !== 0 && activeCount < concurrency) {
      const now = timersBinding.getLibuvNow();
      if (!hasCapacity(now)) break;
      const call = dequeue();
      reserve(now);
      invoke(call);
    }

    schedule();
  }

  function onTimeout() {
    timeout = undefined;
    drain();
  }

  function throttled(...callArgs) {
    if (signal?.aborted) abort();
    if (abortError !== undefined) return PromiseReject(abortError);

    const now = timersBinding.getLibuvNow();
    const canInvoke = pendingCount() === 0 &&
      activeCount < concurrency &&
      hasCapacity(now);
    if (
      !canInvoke &&
      (overflow === "drop" || pendingCount() >= maxPending)
    ) {
      return drop();
    }

    const call = PromiseWithResolvers();
    call.args = callArgs;

    if (canInvoke) {
      reserve(now);
      invoke(call);
    } else {
      ArrayPrototypePush(pendingCalls, call);
      listenForAbort();
      schedule();
    }

    return call.promise;
  }

  defineWrapperProperties(throttled, fn, {
    __proto__: null,
    cancel,
    hasImmediateCapacity,
    ref,
    unref,
  }, {
    __proto__: null,
    pending() {
      return pendingCount() === 0
        ? null
        : pendingCalls[pendingCalls.length - 1].promise;
    },
    pendingCount,
    activeCount() {
      return activeCount;
    },
  });

  return throttled;
}

return {
  throttle,
  default: throttle,
};
})();
