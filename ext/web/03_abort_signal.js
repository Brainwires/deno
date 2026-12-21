// Copyright 2018-2026 the Deno authors. MIT license.

// @ts-check
/// <reference path="../../core/internal.d.ts" />

(function () {
const { core, primordials } = __bootstrap;
const {
  ArrayIsArray,
  ArrayPrototypePush,
  Error,
  FunctionPrototypeApply,
  ObjectAssign,
  ObjectGetOwnPropertyDescriptor,
  ObjectPrototypeIsPrototypeOf,
  SafeFinalizationRegistry,
  SafeSet,
  SafeSetIterator,
  SafeWeakRef,
  SetPrototypeAdd,
  SetPrototypeDelete,
  Symbol,
  SymbolFor,
  TypeError,
  TypeErrorPrototype,
  WeakRefPrototypeDeref,
} = primordials;

const webidl = core.loadExtScript("ext:deno_webidl/00_webidl.js");
const { assert } = core.loadExtScript("ext:deno_web/00_infra.js");
const { createFilteredInspectProxy } = core.loadExtScript(
  "ext:deno_web/01_console.js",
);
const {
  defineEventHandler,
  Event,
  EventTarget,
  listenerCount,
  setIsTrusted,
} = core.loadExtScript("ext:deno_web/02_event.js");

const add = Symbol("[[add]]");
const signalAbort = Symbol("[[signalAbort]]");
const remove = Symbol("[[remove]]");
const runAbortSteps = Symbol("[[runAbortSteps]]");
const abortReason = Symbol("[[abortReason]]");
const abortAlgos = Symbol("[[abortAlgos]]");
const dependent = Symbol("[[dependent]]");
const sourceSignals = Symbol("[[sourceSignals]]");
const dependentSignals = Symbol("[[dependentSignals]]");
const signal = Symbol("[[signal]]");
const timerId = Symbol("[[timerId]]");
const activeDependents = Symbol("[[activeDependents]]");

const illegalConstructorKey = Symbol("illegalConstructorKey");

// When a dependent signal created by AbortSignal.any() is GC'd, clean up
// its WeakRef from each source signal's dependentSignals set.
// This prevents unbounded growth of the set when .any() is called in a loop.
const dependentSignalCleanupRegistry = new SafeFinalizationRegistry(
  (prevent) => {
    const sourceSignal = WeakRefPrototypeDeref(prevent.ref);
    if (sourceSignal === undefined) return;
    const deps = sourceSignal[dependentSignals];
    if (deps === null) return;
    SetPrototypeDelete(deps, prevent.weak);
  },
);

// Keep timed AbortSignals alive while they have active 'abort' listeners, and
// cancel their timer if they are GC'd before firing.
const gcPersistentTimedSignals = new SafeSet();
const timedSignalCleanupRegistry = new SafeFinalizationRegistry((holder) => {
  if (holder.id !== null) {
    core.cancelTimer(holder.id);
    holder.id = null;
  }
});

// Node's default abort reason captures no stack frames so that retaining the
// signal does not retain objects on the caller's stack.
function createDefaultAbortReason() {
  const desc = ObjectGetOwnPropertyDescriptor(Error, "stackTraceLimit");
  const canSetLimit = desc === undefined ||
    (desc.writable === true || desc.set !== undefined);
  if (!canSetLimit) {
    return new DOMException("This operation was aborted", "AbortError");
  }
  // deno-lint-ignore deno-internal/prefer-primordials
  const prevLimit = Error.stackTraceLimit;
  // deno-lint-ignore deno-internal/prefer-primordials
  Error.stackTraceLimit = 0;
  try {
    return new DOMException("This operation was aborted", "AbortError");
  } finally {
    // deno-lint-ignore deno-internal/prefer-primordials
    Error.stackTraceLimit = prevLimit;
  }
}

class AbortSignal extends EventTarget {
  [abortReason] = undefined;
  [abortAlgos] = null;
  [dependent] = false;
  [sourceSignals] = null;
  [dependentSignals] = null;
  [timerId] = null;
  [webidl.brand] = webidl.brand;

  static any(signals) {
    const prefix = "Failed to execute 'AbortSignal.any'";
    // Node tags these validation errors with `ERR_INVALID_ARG_TYPE`; the
    // WebIDL machinery otherwise throws plain (code-less) TypeErrors.
    try {
      webidl.requiredArguments(arguments.length, 1, prefix);
    } catch (e) {
      e.code = "ERR_INVALID_ARG_TYPE";
      throw e;
    }
    // Validate array elements up front so a non-AbortSignal member reports
    // Node's `signals[i] is not of type AbortSignal.` message. Non-array
    // iterables fall through to the sequence converter below.
    if (ArrayIsArray(signals)) {
      for (let i = 0; i < signals.length; i++) {
        if (!ObjectPrototypeIsPrototypeOf(AbortSignalPrototype, signals[i])) {
          const err = new TypeError(
            `signals[${i}] is not of type AbortSignal.`,
          );
          err.code = "ERR_INVALID_ARG_TYPE";
          throw err;
        }
      }
    }
    try {
      return createDependentAbortSignal(signals, prefix);
    } catch (e) {
      if (
        ObjectPrototypeIsPrototypeOf(TypeErrorPrototype, e) &&
        e.code === undefined
      ) {
        e.code = "ERR_INVALID_ARG_TYPE";
      }
      throw e;
    }
  }

  static abort(reason = undefined) {
    if (reason !== undefined) {
      reason = webidl.converters.any(reason);
    }
    const signal = new AbortSignal(illegalConstructorKey);
    signal[signalAbort](reason);
    return signal;
  }

  static timeout(millis) {
    const prefix = "Failed to execute 'AbortSignal.timeout'";
    webidl.requiredArguments(arguments.length, 1, prefix);
    millis = webidl.converters["unsigned long long"](
      millis,
      prefix,
      "Argument 1",
      {
        enforceRange: true,
      },
    );

    const signal = new AbortSignal(illegalConstructorKey);
    const weakSignal = new SafeWeakRef(signal);
    const holder = { id: null };
    const id = core.createSystemTimer(
      () => {
        if (holder.id !== null) {
          core.cancelTimer(holder.id);
          holder.id = null;
        }
        const sig = WeakRefPrototypeDeref(weakSignal);
        if (sig !== undefined) {
          sig[timerId] = null;
          SetPrototypeDelete(gcPersistentTimedSignals, sig);
          sig[signalAbort](
            new DOMException(
              "The operation was aborted due to timeout",
              "TimeoutError",
            ),
          );
        }
      },
      millis,
      false, // start unrefed (like Node.js)
    );
    holder.id = id;
    signal[timerId] = id;
    timedSignalCleanupRegistry.register(signal, holder);
    return signal;
  }

  [add](algorithm) {
    if (this.aborted) {
      return;
    }
    this[abortAlgos] ??= new SafeSet();
    SetPrototypeAdd(this[abortAlgos], algorithm);
  }

  [signalAbort](reason = createDefaultAbortReason()) {
    if (this.aborted) {
      return;
    }
    this[abortReason] = reason;

    const dependentSignalsToAbort = [];
    if (this[dependentSignals] !== null) {
      for (const weakRef of new SafeSetIterator(this[dependentSignals])) {
        const dependentSignal = WeakRefPrototypeDeref(weakRef);
        if (
          dependentSignal !== undefined &&
          dependentSignal[abortReason] === undefined
        ) {
          dependentSignal[abortReason] = this[abortReason];
          ArrayPrototypePush(dependentSignalsToAbort, dependentSignal);
        }
      }
    }

    this[runAbortSteps]();

    if (dependentSignalsToAbort.length !== 0) {
      for (let i = 0; i < dependentSignalsToAbort.length; ++i) {
        const dependentSignal = dependentSignalsToAbort[i];
        dependentSignal[runAbortSteps]();
      }
    }
  }

  [runAbortSteps]() {
    const algos = this[abortAlgos];
    this[abortAlgos] = null;

    if (algos !== null) {
      for (const algorithm of new SafeSetIterator(algos)) {
        algorithm();
      }
    }

    if (listenerCount(this, "abort") > 0) {
      const event = new Event("abort");
      setIsTrusted(event, true);
      super.dispatchEvent(event);
    }

    // release strong references from source signals now that abort has been delivered
    if (this[sourceSignals] !== null) {
      for (const weakRef of new SafeSetIterator(this[sourceSignals])) {
        const sourceSignal = WeakRefPrototypeDeref(weakRef);
        if (sourceSignal === undefined) continue;
        if (sourceSignal[activeDependents]) {
          SetPrototypeDelete(sourceSignal[activeDependents], this);
        }
        // An aborted signal never fires again, so its listeners no longer
        // keep another source's timer (and the event loop) alive: the
        // timer of `AbortSignal.any([timeout(10), timeout(60000)])` would
        // hold the process for a minute after the signal aborted.
        unrefTimerSourceIfIdle(sourceSignal);
      }
    }
  }

  [remove](algorithm) {
    this[abortAlgos] && SetPrototypeDelete(this[abortAlgos], algorithm);
  }

  constructor(key = null) {
    if (key !== illegalConstructorKey) {
      const err = new TypeError("Illegal constructor");
      err.code = "ERR_ILLEGAL_CONSTRUCTOR";
      throw err;
    }
    super();
  }

  get aborted() {
    webidl.assertBranded(this, AbortSignalPrototype);
    return this[abortReason] !== undefined;
  }

  get reason() {
    webidl.assertBranded(this, AbortSignalPrototype);
    return this[abortReason];
  }

  throwIfAborted() {
    webidl.assertBranded(this, AbortSignalPrototype);
    if (this[abortReason] !== undefined) {
      throw this[abortReason];
    }
  }

  // `addEventListener` and `removeEventListener` have to be overridden in
  // order to have the timer block the event loop while there are listeners.
  // `[add]` and `[remove]` don't ref and unref the timer because they can
  // only be used by Deno internals, which use it to essentially cancel async
  // ops which would block the event loop.
  addEventListener() {
    FunctionPrototypeApply(super.addEventListener, this, arguments);
    if (listenerCount(this, "abort") > 0) {
      if (this[timerId] !== null) {
        SetPrototypeAdd(gcPersistentTimedSignals, this);
        core.refTimer(this[timerId]);
      } else if (this[sourceSignals] !== null) {
        // While this dependent signal has 'abort' listeners, keep it strongly
        // reachable from each source signal so that an upstream abort can
        // still reach us. The source-to-dependent edge stored in
        // `dependentSignals` is a WeakRef; without this strong backref,
        // a GC between `AbortSignal.any(...)` and `source.abort()` will
        // collect us and the abort silently fails to propagate.
        for (const weakRef of new SafeSetIterator(this[sourceSignals])) {
          const sourceSignal = WeakRefPrototypeDeref(weakRef);
          if (sourceSignal === undefined) continue;
          sourceSignal[activeDependents] ??= new SafeSet();
          SetPrototypeAdd(sourceSignal[activeDependents], this);
          if (sourceSignal[timerId] !== null) {
            // For timer sources, also keep the event loop alive.
            SetPrototypeAdd(gcPersistentTimedSignals, sourceSignal);
            core.refTimer(sourceSignal[timerId]);
          }
        }
      }
    }
  }

  removeEventListener() {
    FunctionPrototypeApply(super.removeEventListener, this, arguments);
    if (listenerCount(this, "abort") === 0) {
      if (this[timerId] !== null) {
        // A dependent signal may still be listening for this timer.
        unrefTimerSourceIfIdle(this);
      } else if (this[sourceSignals] !== null) {
        for (const weakRef of new SafeSetIterator(this[sourceSignals])) {
          const sourceSignal = WeakRefPrototypeDeref(weakRef);
          if (sourceSignal === undefined) continue;
          // Release the strong backref that addEventListener installed; the
          // dependent is now free to be GC'd if nothing else holds it.
          if (sourceSignal[activeDependents]) {
            SetPrototypeDelete(sourceSignal[activeDependents], this);
          }
          // Timer source: stop refing the event loop only if nothing else
          // still listens for it.
          unrefTimerSourceIfIdle(sourceSignal);
        }
      }
    }
  }

  [SymbolFor("nodejs.util.inspect.custom")](depth, inspectOptions, inspect) {
    if (depth < 0) {
      return this;
    }
    const opts = ObjectAssign({}, inspectOptions, {
      depth: inspectOptions?.depth === null
        ? null
        : (inspectOptions?.depth ?? 2) - 1,
    });
    return `${this.constructor.name} ${
      inspect({ aborted: this.aborted }, opts)
    }`;
  }

  [SymbolFor("nodejs.util.inspect.custom")](depth, inspectOptions, inspect) {
    if (depth < 0) {
      return this;
    }
    const opts = ObjectAssign({}, inspectOptions, {
      depth: inspectOptions?.depth === null
        ? null
        : (inspectOptions?.depth ?? 2) - 1,
    });
    return `${this.constructor.name} ${
      inspect({ signal: this[signal] }, opts)
    }`;
  }

  [SymbolFor("Deno.privateCustomInspect")](inspect, inspectOptions) {
    // Node's util.inspect formats AbortSignal with only `{ aborted }` (matching
    // lib/internal/abort_controller.js), while Deno.inspect shows aborted,
    // reason, and onabort. Distinguish via util.inspect's single-quote default.
    const isNodeInspect = inspectOptions?.quotes?.[0] === "'";
    return inspect(
      createFilteredInspectProxy({
        object: this,
        evaluate: ObjectPrototypeIsPrototypeOf(AbortSignalPrototype, this) &&
          this[webidl.brand] === webidl.brand,
        keys: isNodeInspect ? ["aborted"] : [
          "aborted",
          "reason",
          "onabort",
        ],
      }),
      inspectOptions,
    );
  }
}
defineEventHandler(AbortSignal.prototype, "abort");

webidl.configureInterface(AbortSignal);
const AbortSignalPrototype = AbortSignal.prototype;

class AbortController {
  [signal] = new AbortSignal(illegalConstructorKey);

  constructor() {
    this[webidl.brand] = webidl.brand;
  }

  get signal() {
    webidl.assertBranded(this, AbortControllerPrototype);
    return this[signal];
  }

  abort(reason) {
    webidl.assertBranded(this, AbortControllerPrototype);
    this[signal][signalAbort](reason);
  }

  [SymbolFor("nodejs.util.inspect.custom")](depth, inspectOptions, inspect) {
    if (depth < 0) {
      return this;
    }
    const opts = ObjectAssign({}, inspectOptions, {
      depth: inspectOptions?.depth === null
        ? null
        : (inspectOptions?.depth ?? 2) - 1,
    });
    return `${this.constructor.name} ${
      inspect({ signal: this[signal] }, opts)
    }`;
  }

  [SymbolFor("Deno.privateCustomInspect")](inspect, inspectOptions) {
    return inspect(
      createFilteredInspectProxy({
        object: this,
        evaluate:
          ObjectPrototypeIsPrototypeOf(AbortControllerPrototype, this) &&
          this[webidl.brand] === webidl.brand,
        keys: [
          "signal",
        ],
      }),
      inspectOptions,
    );
  }
}

webidl.configureInterface(AbortController);
const AbortControllerPrototype = AbortController.prototype;

webidl.converters.AbortSignal = webidl.createInterfaceConverter(
  "AbortSignal",
  AbortSignal.prototype,
);
webidl.converters["sequence<AbortSignal>"] = webidl.createSequenceConverter(
  webidl.converters.AbortSignal,
);

function newSignal() {
  return new AbortSignal(illegalConstructorKey);
}

/**
 * Unref the timer of an `AbortSignal.timeout()` source once nothing that can
 * still fire listens for it: neither the source itself nor a dependent
 * (`AbortSignal.any()`) signal that is not aborted yet.
 */
function unrefTimerSourceIfIdle(sourceSignal) {
  if (sourceSignal[timerId] === null) return;
  if (listenerCount(sourceSignal, "abort") > 0) return;
  if (sourceSignal[dependentSignals] !== null) {
    for (const depRef of new SafeSetIterator(sourceSignal[dependentSignals])) {
      const dep = WeakRefPrototypeDeref(depRef);
      if (
        dep !== undefined && dep[abortReason] === undefined &&
        listenerCount(dep, "abort") > 0
      ) {
        return;
      }
    }
  }
  SetPrototypeDelete(gcPersistentTimedSignals, sourceSignal);
  core.unrefTimer(sourceSignal[timerId]);
}

function createDependentAbortSignal(signals, prefix) {
  signals = webidl.converters["sequence<AbortSignal>"](
    signals,
    prefix,
    "Argument 1",
  );

  const resultSignal = new AbortSignal(illegalConstructorKey);
  for (let i = 0; i < signals.length; ++i) {
    const signal = signals[i];
    if (signal[abortReason] !== undefined) {
      resultSignal[abortReason] = signal[abortReason];
      return resultSignal;
    }
  }

  resultSignal[dependent] = true;
  resultSignal[sourceSignals] = new SafeSet();
  for (let i = 0; i < signals.length; ++i) {
    const signal = signals[i];
    if (!signal[dependent]) {
      signal[dependentSignals] ??= new SafeSet();
      const signalRef = new SafeWeakRef(signal);
      const resultRef = new SafeWeakRef(resultSignal);
      SetPrototypeAdd(resultSignal[sourceSignals], signalRef);
      SetPrototypeAdd(signal[dependentSignals], resultRef);
      // When resultSignal is GC'd, remove its WeakRef from signal's dependentSignals
      dependentSignalCleanupRegistry.register(resultSignal, {
        ref: signalRef,
        weak: resultRef,
      });
    } else {
      for (
        const sourceSignalRef of new SafeSetIterator(
          signal[sourceSignals],
        )
      ) {
        const sourceSignal = WeakRefPrototypeDeref(sourceSignalRef);
        if (sourceSignal === undefined) continue;
        assert(sourceSignal[abortReason] === undefined);
        assert(!sourceSignal[dependent]);

        // Check if already tracking this source
        let alreadyTracked = false;
        for (
          const existingRef of new SafeSetIterator(
            resultSignal[sourceSignals],
          )
        ) {
          if (WeakRefPrototypeDeref(existingRef) === sourceSignal) {
            alreadyTracked = true;
            break;
          }
        }
        if (alreadyTracked) continue;

        sourceSignal[dependentSignals] ??= new SafeSet();
        const newSourceRef = new SafeWeakRef(sourceSignal);
        const resultRef = new SafeWeakRef(resultSignal);
        SetPrototypeAdd(resultSignal[sourceSignals], newSourceRef);
        SetPrototypeAdd(sourceSignal[dependentSignals], resultRef);
        dependentSignalCleanupRegistry.register(resultSignal, {
          ref: newSourceRef,
          weak: resultRef,
        });
      }
    }
  }

  return resultSignal;
}

// Not [Serializable]: structuredClone throws a DataCloneError.
{
  const { markNotSerializable } = core.loadExtScript(
    "ext:deno_web/13_message_port.js",
  );
  markNotSerializable(AbortController.prototype);
}

return {
  AbortController,
  AbortSignal,
  AbortSignalPrototype,
  add,
  createDependentAbortSignal,
  newSignal,
  remove,
  signalAbort,
  timerId,
};
})();
