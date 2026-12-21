// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

(function () {
const { core, primordials } = __bootstrap;
// deno-lint-ignore camelcase
const async_wrap = core.loadExtScript(
  "ext:deno_node/internal_binding/async_wrap.ts",
);
const { ERR_ASYNC_CALLBACK, ERR_INVALID_ARG_TYPE, ERR_INVALID_ARG_VALUE } = core
  .loadExtScript(
    "ext:deno_node/internal/errors.ts",
  );
const { asyncIdSymbol, ownerSymbol } = core.loadExtScript(
  "ext:deno_node/internal_binding/symbols.ts",
);
const {
  ArrayPrototypeIncludes,
  ArrayPrototypeIndexOf,
  ArrayPrototypePush,
  ArrayPrototypePop,
  ArrayPrototypeSlice,
  ArrayPrototypeSplice,
  Error,
  ErrorCaptureStackTrace,
  String,
  FunctionPrototypeApply,
  ObjectDefineProperty,
  ObjectKeys,
  ObjectPrototypeHasOwnProperty,
  SafeFinalizationRegistry,
  SafeSet,
  StringPrototypeStartsWith,
  Symbol,
} = primordials;
const {
  AsyncVariable,
  getAsyncContext,
  kNoAsyncContextRestore,
  setAsyncContext,
} = core;

interface ActiveHooks {
  array: AsyncHook[];
  // deno-lint-ignore camelcase
  call_depth: number;
  // deno-lint-ignore camelcase
  tmp_array: AsyncHook[] | null;
  // deno-lint-ignore camelcase
  tmp_fields: number[] | null;
}

// Properties in active_hooks are used to keep track of the set of hooks being
// executed in case another hook is enabled/disabled. The new set of hooks is
// then restored once the active set of hooks is finished executing.
// deno-lint-ignore camelcase
const active_hooks: ActiveHooks = {
  // Array of all AsyncHooks that will be iterated whenever an async event
  // fires. Using var instead of (preferably const) in order to assign
  // active_hooks.tmp_array if a hook is enabled/disabled during hook
  // execution.
  array: [],
  // Use a counter to track nested calls of async hook callbacks and make sure
  // the active_hooks.array isn't altered mid execution.
  // deno-lint-ignore camelcase
  call_depth: 0,
  // Use to temporarily store and updated active_hooks.array if the user
  // enables or disables a hook while hooks are being processed. If a hook is
  // enabled() or disabled() during hook execution then the current set of
  // active hooks is duplicated and set equal to active_hooks.tmp_array. Any
  // subsequent changes are on the duplicated array. When all hooks have
  // completed executing active_hooks.tmp_array is assigned to
  // active_hooks.array.
  // deno-lint-ignore camelcase
  tmp_array: null,
  // Keep track of the field counts held in active_hooks.tmp_array. Because the
  // async_hook_fields can't be reassigned, store each uint32 in an array that
  // is written back to async_hook_fields when active_hooks.array is restored.
  // deno-lint-ignore camelcase
  tmp_fields: null,
};

const lazyProcess = core.createLazyLoader("node:process");
const registerDestroyHook = async_wrap.registerDestroyHook;
const {
  async_hook_fields,
  // deno-lint-ignore camelcase
  asyncIdFields: async_id_fields,
  newAsyncId,
  constants,
} = async_wrap;

// The current execution context, as Node keeps it: the ids live in
// async_id_fields, and entering a context saves the previous pair on a stack.
// The main script runs as async id 1 (Node's bootstrap context).
const { UidFields } = async_wrap;
async_id_fields[UidFields.kExecutionAsyncId] = 1;
const asyncIdsStack: number[] = [];

function executionAsyncId(): number {
  return async_id_fields[UidFields.kExecutionAsyncId];
}

function triggerAsyncId(): number {
  return async_id_fields[UidFields.kTriggerAsyncId];
}

// The resource of each entered callback, as Node's execution_async_resources
// stack: executionAsyncResource() is the resource of executionAsyncId().
const resourcesStack: unknown[] = [];
let currentResource: unknown = undefined;

function pushAsyncContext(
  asyncId: number,
  triggerAsyncId: number,
  resource?: unknown,
) {
  ArrayPrototypePush(
    asyncIdsStack,
    async_id_fields[UidFields.kExecutionAsyncId],
    async_id_fields[UidFields.kTriggerAsyncId],
  );
  ArrayPrototypePush(resourcesStack, currentResource);
  currentResource = resource;
  async_hook_fields[kStackLength] = asyncIdsStack.length / 2;
  async_id_fields[UidFields.kExecutionAsyncId] = asyncId;
  async_id_fields[UidFields.kTriggerAsyncId] = triggerAsyncId;
}

function popAsyncContext(): boolean {
  if (asyncIdsStack.length === 0) return false;
  async_id_fields[UidFields.kTriggerAsyncId] = ArrayPrototypePop(
    asyncIdsStack,
  )!;
  async_id_fields[UidFields.kExecutionAsyncId] = ArrayPrototypePop(
    asyncIdsStack,
  )!;
  currentResource = ArrayPrototypePop(resourcesStack);
  async_hook_fields[kStackLength] = asyncIdsStack.length / 2;
  return asyncIdsStack.length > 0;
}

// Per-async-context "current resource" tracked via the AsyncVariable
// machinery (V8 ContinuationPreservedEmbedderData). This propagates across
// promises and await transitions automatically. The top-level resource is a
// shared singleton used before any specific resource has been entered.
// deno-lint-ignore no-explicit-any
const topLevelResource: any = { __proto__: null };
// deno-lint-ignore no-explicit-any
const executionResourceVariable: any = new AsyncVariable();

// deno-lint-ignore no-explicit-any
function executionAsyncResource(): any {
  if (currentResource !== undefined && asyncIdsStack.length > 0) {
    return lookupPublicResource(currentResource);
  }
  const r = executionResourceVariable.get();
  return r === undefined ? topLevelResource : r;
}

// Enter a new "current resource" scope. The returned value is the previous
// async context snapshot that must be restored by exitAsyncResource.
// deno-lint-ignore no-explicit-any
function enterAsyncResource(resource: any): any {
  return executionResourceVariable.enter(resource);
}

// deno-lint-ignore no-explicit-any
function exitAsyncResource(previousContext: any): void {
  setAsyncContext(previousContext);
}

// deno-lint-ignore no-explicit-any
function enterAsyncResourceIfActive(resource: any): any {
  if (active_hooks.array.length > 0) {
    return executionResourceVariable.enter(resource);
  }
  return executionResourceVariable.enterIfActive(resource);
}

// deno-lint-ignore no-explicit-any
function exitAsyncResourceIfActive(previousContext: any): void {
  if (previousContext !== kNoAsyncContextRestore) {
    setAsyncContext(previousContext);
    return;
  }

  const currentContext = getAsyncContext();
  if (
    currentContext !== null &&
    currentContext !== undefined &&
    ObjectKeys(currentContext).length > 0
  ) {
    setAsyncContext(undefined);
  }
}

// Node's AsyncWrap keeps the async context frame that was current when the
// wrap was created, and MakeCallback runs every native callback of the wrap
// (a socket read, a write or connect completion, an accepted connection, an
// HTTP parser event) in that frame, between the wrap's `before` and `after`
// hooks, restoring the caller's frame afterwards. The runtime's native
// handles call JS directly, so the polyfills capture the frame on the JS
// object (`obj[kAsyncContextFrame]`) and enter it with
// `enterNativeCallback()` / `exitNativeCallback()`.
//
// An empty frame is stored as `null`: `getAsyncContext()` reports an empty
// context as `undefined`, and a missing capture must stay distinguishable
// (it leaves the current context alone).
const kAsyncContextFrame = Symbol("kAsyncContextFrame");

// deno-lint-ignore no-explicit-any
function captureAsyncContextFrame(): any {
  const frame = getAsyncContext();
  return frame === undefined ? null : frame;
}

// Enters a native callback run in `frame` (from `captureAsyncContextFrame()`)
// as async resource `asyncId` / `resource`. Returns the caller's context, to
// hand to `exitNativeCallback()`. A non-number `asyncId` enters only the
// frame.
function enterNativeCallback(
  // deno-lint-ignore no-explicit-any
  frame: any,
  asyncId: number | undefined,
  triggerAsyncId: number | undefined,
  resource?: unknown,
  // deno-lint-ignore no-explicit-any
): any {
  const prior = getAsyncContext();
  if (frame !== undefined) setAsyncContext(frame);
  if (typeof asyncId === "number") {
    if (resource !== undefined) {
      // As enterAsyncResourceIfActive(): only worth an allocation while a
      // hook or an async context mapping can observe it.
      if (active_hooks.array.length > 0) {
        executionResourceVariable.enter(resource);
      } else {
        executionResourceVariable.enterIfActive(resource);
      }
    }
    try {
      emitBefore(asyncId, triggerAsyncId ?? 0, resource);
    } catch (e) {
      setAsyncContext(prior);
      throw e;
    }
  }
  return prior;
}

// `threw`: the callback threw. As after MakeCallback, the `after` hook then
// waits for the uncaught exception to be handled (afterUncaughtException()),
// so the handler still runs as the callback's resource (a domain's
// uncaught-exception handler needs that).
function exitNativeCallback(
  // deno-lint-ignore no-explicit-any
  prior: any,
  asyncId: number | undefined,
  threw = false,
): void {
  try {
    if (typeof asyncId === "number" && !threw) emitAfter(asyncId);
  } finally {
    setAsyncContext(prior);
  }
}

// Node's ReqWrap: a request (a connect, a shutdown, a write, a DNS query) is
// an async resource from the moment it is made, `oncomplete` runs between its
// `before` / `after` hooks (MakeCallback), and it is destroyed after that.
// Only while a hook is enabled: otherwise the request is left untouched, so
// the common path pays one length check.
// deno-lint-ignore no-explicit-any
function initReqWrap(req: any, type: string, triggerAsyncId?: number): void {
  if (active_hooks.array.length === 0) return;
  // The JS-made requests carry no native AsyncWrap id.
  const asyncId = newAsyncId();
  const trigger = triggerAsyncId ?? getDefaultTriggerAsyncId();
  emitInitNative(asyncId, type, trigger, req);
  req[kReqWrapAsyncId] = asyncId;
  let oncomplete = req.oncomplete;
  // deno-lint-ignore no-explicit-any
  const wrapped = function (this: unknown, ...args: any[]) {
    const prior = enterNativeCallback(undefined, asyncId, trigger, req);
    let threw = true;
    try {
      const ret = FunctionPrototypeApply(oncomplete, this, args);
      threw = false;
      return ret;
    } finally {
      exitNativeCallback(prior, asyncId, threw);
      destroyReqWrap(req);
    }
  };
  ObjectDefineProperty(req, "oncomplete", {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return typeof oncomplete === "function" ? wrapped : oncomplete;
    },
    set(value) {
      oncomplete = value;
    },
  });
}

const kReqWrapAsyncId = Symbol("kReqWrapAsyncId");

// A request that finished without calling `oncomplete` (a synchronous
// completion or failure) is destroyed without `before` / `after`.
// deno-lint-ignore no-explicit-any
function destroyReqWrap(req: any): void {
  const asyncId = req[kReqWrapAsyncId];
  if (asyncId === undefined) return;
  req[kReqWrapAsyncId] = undefined;
  emitDestroy(asyncId);
}

function shouldAbortOnUncaught(process: { execArgv?: string[] }): boolean {
  if (
    process.execArgv &&
    ArrayPrototypeIncludes(process.execArgv, "--abort-on-uncaught-exception")
  ) {
    return true;
  }
  try {
    return !!core.loadExtScript("ext:deno_node/internal/options.ts")
      .getOptionValue("--abort-on-uncaught-exception");
  } catch {
    return false;
  }
}

// As Node: an exception thrown by a hook callback is fatal. Its stack goes
// to stderr and the process exits with code 1 (aborts under
// --abort-on-uncaught-exception), without reaching 'uncaughtException'.
function fatalError(e: unknown): never {
  const process = lazyProcess().default;
  // deno-lint-ignore no-explicit-any
  const stack = (e as any)?.stack;
  if (typeof stack === "string") {
    process._rawDebug(stack);
  } else {
    const o = { message: String(e), stack: undefined };
    ErrorCaptureStackTrace(o, fatalError);
    process._rawDebug(o.stack);
  }
  if (shouldAbortOnUncaught(process)) {
    process.abort();
  }
  process.exit(1);
}

function corruptedStack(actual: number, expected: number): never {
  const process = lazyProcess().default;
  process._rawDebug(
    `Error: async hook stack has become corrupted (actual: ${actual}, ` +
      `expected: ${expected})`,
  );
  if (shouldAbortOnUncaught(process)) {
    process.abort();
  }
  process.exit(1);
}

// Calls `symbol`'s callback of every active hook (a hook created with
// `trackPromises: false` sits out promise events), keeping the set of hooks
// fixed while they run.
function emitHook(
  symbol: symbol,
  asyncId: number,
  isPromiseHook = false,
): void {
  active_hooks.call_depth += 1;
  try {
    const hooks = active_hooks.array;
    for (let i = 0; i < hooks.length; i++) {
      const hook = hooks[i];
      if (isPromiseHook && hook[kNoPromiseHook]) continue;
      if (typeof hook[symbol] === "function") hook[symbol](asyncId);
    }
  } catch (e) {
    fatalError(e);
  } finally {
    active_hooks.call_depth -= 1;
  }
  if (active_hooks.call_depth === 0 && active_hooks.tmp_array !== null) {
    restoreActiveHooks();
  }
}

// Track asyncIds for which emitDestroy has already been called while hooks
// are active, so emitBefore on a destroyed asyncId triggers corruptedStack
// (matching Node's behavior in test-emit-before-on-destroyed.js).
const destroyedAsyncIds = new SafeSet();

// Emit functions that work with the internal hook system
function emitBefore(
  asyncId: number,
  triggerAsyncId = 0,
  _resource?: unknown,
  isPromiseHook = false,
): void {
  if (
    active_hooks.array.length > 0 &&
    destroyedAsyncIds.has(asyncId)
  ) {
    corruptedStack(executionAsyncId(), asyncId);
  }
  pushAsyncContext(asyncId, triggerAsyncId, _resource);
  if (!hasHooks(kBefore)) return;
  try {
    emitHook(before_symbol, asyncId, isPromiseHook);
  } catch (e) {
    // Clean up stack corruption on hook errors (Node.js pattern)
    popAsyncContext();
    throw e;
  }
}

function emitAfter(asyncId: number): void {
  // As Node's popAsyncContext: leaving a callback that is not the current one
  // means the stack no longer matches the callbacks, which Node treats as
  // fatal while hooks are enabled (the main script runs as id 1).
  const current = async_id_fields[UidFields.kExecutionAsyncId];
  if (current !== asyncId && active_hooks.array.length > 0) {
    corruptedStack(current, asyncId);
  }
  try {
    if (hasHooks(kAfter)) emitHook(after_symbol, asyncId);
  } finally {
    // Always pop stack even if hooks throw (Node.js pattern)
    popAsyncContext();
  }
}

// As Node, `destroy` hooks never run synchronously: the ids are queued and
// emitted from a native immediate (the start of the next check phase, before
// the JS immediates), so a resource's `destroy` follows its `after` and the
// rest of the callback that destroyed it. Once the queue grows past Node's
// threshold (16384 pending destroys), a microtask is also scheduled so a
// continuous microtask chain cannot starve destroy hooks indefinitely.
const kDestroyMicrotaskThreshold = 16384;
let destroyQueue: number[] = [];
let destroyMicrotaskScheduled = false;

const promiseDestroyRegistry = new SafeFinalizationRegistry(
  (asyncId: number) => emitDestroy(asyncId),
);

function registerDestroyFinalizer(
  target: object,
  asyncId: number,
  unregisterToken?: object,
): void {
  if (unregisterToken !== undefined) {
    promiseDestroyRegistry.register(target, asyncId, unregisterToken);
  } else {
    promiseDestroyRegistry.register(target, asyncId);
  }
}

function unregisterDestroyFinalizer(unregisterToken: object): void {
  promiseDestroyRegistry.unregister(unregisterToken);
}

// Once an uncaught exception is handled, Node emits the `after` hooks of every
// callback the throw unwound and empties the id stack.
function afterUncaughtException(): void {
  if (asyncIdsStack.length === 0) return;
  if (hasHooks(kAfter)) {
    do {
      emitAfter(executionAsyncId());
    } while (asyncIdsStack.length > 0);
  } else {
    while (popAsyncContext());
  }
}

// The `after` hooks of a callback entered while no hook was enabled (so its
// context was never pushed).
function emitAfterHooks(asyncId: number): void {
  if (hasHooks(kAfter)) emitHook(after_symbol, asyncId);
}

function emitDestroy(asyncId: number): void {
  if (!hasHooks(kDestroy) || !(asyncId > 0)) return;
  if (destroyQueue.length === 0) core.queueNativeImmediate(runDestroyQueue);
  ArrayPrototypePush(destroyQueue, asyncId);
  if (
    !destroyMicrotaskScheduled &&
    destroyQueue.length >= kDestroyMicrotaskThreshold
  ) {
    destroyMicrotaskScheduled = true;
    globalThis.queueMicrotask(runDestroyQueue);
  }
}

function runDestroyQueue(): void {
  destroyMicrotaskScheduled = false;
  // Destroys queued by the destroy hooks themselves run in the next batch.
  while (destroyQueue.length > 0) {
    const ids = destroyQueue;
    destroyQueue = [];
    for (let i = 0; i < ids.length; i++) {
      const id = ids[i];
      if (hasHooks(kDestroy)) emitHook(destroy_symbol, id);
      if (active_hooks.array.length > 0 && id > 0) {
        if (destroyedAsyncIds.size > 65536) {
          destroyedAsyncIds.clear();
        }
        destroyedAsyncIds.add(id);
      }
    }
  }
}
const {
  kInit,
  kBefore,
  kAfter,
  kDestroy,
  kPromiseResolve,
  kTotals,
  kCheck,
  kStackLength,
} = constants;

// deno-lint-ignore camelcase
const resource_symbol = Symbol("resource");
// Alias to the same symbol used by `internal_binding/symbols.ts` so that
// `socket[asyncIdSymbol]` (set in net.ts/dgram.ts) and
// `socket[require('internal/async_hooks').symbols.async_id_symbol]`
// (read by Node test fixtures) refer to the same slot on objects.
// deno-lint-ignore camelcase
const async_id_symbol = asyncIdSymbol;
// deno-lint-ignore camelcase
const trigger_async_id_symbol = Symbol("trigger_async_id");
// deno-lint-ignore camelcase
const init_symbol = Symbol("init");
// deno-lint-ignore camelcase
const before_symbol = Symbol("before");
// deno-lint-ignore camelcase
const after_symbol = Symbol("after");
// deno-lint-ignore camelcase
const destroy_symbol = Symbol("destroy");
// deno-lint-ignore camelcase
const promise_resolve_symbol = Symbol("promiseResolve");
// Set on a hook created with `trackPromises: false`.
const kNoPromiseHook = Symbol("kNoPromiseHook");

const symbols = {
  // deno-lint-ignore camelcase
  async_id_symbol,
  // deno-lint-ignore camelcase
  trigger_async_id_symbol,
  // deno-lint-ignore camelcase
  init_symbol,
  // deno-lint-ignore camelcase
  before_symbol,
  // deno-lint-ignore camelcase
  after_symbol,
  // deno-lint-ignore camelcase
  destroy_symbol,
  // deno-lint-ignore camelcase
  promise_resolve_symbol,
};

// deno-lint-ignore no-explicit-any
function lookupPublicResource(resource: any) {
  if (typeof resource !== "object" || resource === null) return resource;
  // TODO(addaleax): Merge this with owner_symbol and use it across all
  // AsyncWrap instances.
  const publicResource = resource[resource_symbol];
  if (publicResource !== undefined) {
    return publicResource;
  }
  return resource;
}

// Used by C++ to call all init() callbacks. Because some state can be setup
// from C++ there's no need to perform all the same operations as in
// emitInitScript.
function emitInitNative(
  asyncId: number,
  // deno-lint-ignore no-explicit-any
  type: any,
  triggerAsyncId: number,
  // deno-lint-ignore no-explicit-any
  resource: any,
  isPromiseHook = false,
) {
  active_hooks.call_depth += 1;
  resource = lookupPublicResource(resource);
  // Use a single try/catch for all hooks to avoid setting up one per iteration.
  try {
    for (let i = 0; i < active_hooks.array.length; i++) {
      if (isPromiseHook && active_hooks.array[i][kNoPromiseHook]) continue;
      if (typeof active_hooks.array[i][init_symbol] === "function") {
        active_hooks.array[i][init_symbol](
          asyncId,
          type,
          triggerAsyncId,
          resource,
        );
      }
    }
  } catch (e) {
    fatalError(e);
  } finally {
    active_hooks.call_depth -= 1;
  }

  // Hooks can only be restored if there have been no recursive hook calls.
  // Also the active hooks do not need to be restored if enable()/disable()
  // weren't called during hook execution, in which case active_hooks.tmp_array
  // will be null.
  if (active_hooks.call_depth === 0 && active_hooks.tmp_array !== null) {
    restoreActiveHooks();
  }
}

function getHookArrays(): [AsyncHook[], number[] | Uint32Array] {
  if (active_hooks.call_depth === 0) {
    return [active_hooks.array, async_hook_fields];
  }
  // If this hook is being enabled while in the middle of processing the array
  // of currently active hooks then duplicate the current set of active hooks
  // and store this there. This shouldn't fire until the next time hooks are
  // processed.
  if (active_hooks.tmp_array === null) {
    storeActiveHooks();
  }
  return [active_hooks.tmp_array!, active_hooks.tmp_fields!];
}

function storeActiveHooks() {
  active_hooks.tmp_array = ArrayPrototypeSlice(active_hooks.array);
  // Don't want to make the assumption that kInit to kDestroy are indexes 0 to
  // 4. So do this the long way.
  active_hooks.tmp_fields = [];
  copyHooks(active_hooks.tmp_fields, async_hook_fields);
}

function copyHooks(
  destination: number[] | Uint32Array,
  source: number[] | Uint32Array,
) {
  destination[kInit] = source[kInit];
  destination[kBefore] = source[kBefore];
  destination[kAfter] = source[kAfter];
  destination[kDestroy] = source[kDestroy];
  destination[kPromiseResolve] = source[kPromiseResolve];
}

// Then restore the correct hooks array in case any hooks were added/removed
// during hook callback execution.
function restoreActiveHooks() {
  active_hooks.array = active_hooks.tmp_array!;
  copyHooks(async_hook_fields, active_hooks.tmp_fields!);

  active_hooks.tmp_array = null;
  active_hooks.tmp_fields = null;
}

// Promises as async resources (type PROMISE), through V8's promise hooks:
// Node's lib/internal/async_hooks.js.
function getOrSetAsyncId(object: object): number {
  if (ObjectPrototypeHasOwnProperty(object, async_id_symbol)) {
    // deno-lint-ignore no-explicit-any
    return (object as any)[async_id_symbol];
  }
  // deno-lint-ignore no-explicit-any
  return (object as any)[async_id_symbol] = newAsyncId();
}

// deno-lint-ignore no-explicit-any
function trackPromise(promise: any, parent?: any) {
  if (promise[async_id_symbol]) return;
  // Get trigger id from parent async id before making the async id of the
  // child so if a new one must be made it will be lower than the child.
  const triggerAsyncId = parent
    ? getOrSetAsyncId(parent)
    : getDefaultTriggerAsyncId();
  promise[async_id_symbol] = newAsyncId();
  promise[trigger_async_id_symbol] = triggerAsyncId;
}

// A promise the runtime creates for itself (an op's, a lazy module load's)
// is no async resource: Node's equivalents create none.
const kInternalPromise = Symbol("kInternalPromise");

// deno-lint-ignore no-explicit-any
function promiseInitHook(promise: any, parent?: any) {
  if (core.isCreatingInternalPromise() || promiseFromRuntimeOrPolyfill()) {
    promise[kInternalPromise] = true;
    return;
  }
  trackPromise(promise, parent);
  if (hasHooks(kDestroy)) {
    promiseDestroyRegistry.register(promise, promise[async_id_symbol]);
  }
  if (!hasHooks(kInit)) return;
  emitInitNative(
    promise[async_id_symbol],
    "PROMISE",
    promise[trigger_async_id_symbol],
    promise,
    true,
  );
}

// deno-lint-ignore no-explicit-any
function promiseTrackingInitHook(promise: any, parent?: any) {
  if (core.isCreatingInternalPromise()) {
    promise[kInternalPromise] = true;
    return;
  }
  trackPromise(promise, parent);
  if (hasHooks(kDestroy)) {
    promiseDestroyRegistry.register(promise, promise[async_id_symbol]);
  }
}

// deno-lint-ignore no-explicit-any
function promiseBeforeHook(promise: any) {
  if (promise[kInternalPromise]) return;
  trackPromise(promise);
  emitBefore(
    promise[async_id_symbol],
    promise[trigger_async_id_symbol],
    promise,
    true,
  );
}

// deno-lint-ignore no-explicit-any
function promiseAfterHook(promise: any) {
  if (promise[kInternalPromise]) return;
  trackPromise(promise);
  const asyncId = promise[async_id_symbol];
  if (hasHooks(kAfter)) emitHook(after_symbol, asyncId, true);
  if (asyncId === executionAsyncId()) {
    // Not true if async_hooks was enabled during the promise callback: then
    // its `before` was never seen.
    popAsyncContext();
  }
}

// Whether the runtime itself, not JS, created or settled a promise: nothing
// but the promise hook machinery is on the stack. A module's evaluation
// promise is one (V8 makes it, and Deno runs a CommonJS main and builtins
// through modules, where Node's CommonJS main has none). JS that creates or
// settles a promise is on the stack, even when it does so through a native
// builtin.
function promiseFromRuntime(): boolean {
  // deno-lint-ignore deno-internal/prefer-primordials -- the stack trace API's own settings
  const prepare = Error.prepareStackTrace;
  // deno-lint-ignore deno-internal/prefer-primordials -- as above
  const limit = Error.stackTraceLimit;
  // Count the call sites instead of formatting them: cheap, and it can't fail
  // the way formatting does near a stack overflow.
  // deno-lint-ignore deno-internal/prefer-primordials -- as above
  Error.prepareStackTrace = countCallSites;
  // this function, the hook, the dispatcher: a fourth frame is the JS that
  // made or settled the promise
  // deno-lint-ignore deno-internal/prefer-primordials -- as above
  Error.stackTraceLimit = 4;
  try {
    const holder: { stack?: unknown } = {};
    ErrorCaptureStackTrace(holder);
    return (holder.stack as number) < 4;
  } catch {
    return false;
  } finally {
    // deno-lint-ignore deno-internal/prefer-primordials -- as above
    Error.prepareStackTrace = prepare;
    // deno-lint-ignore deno-internal/prefer-primordials -- as above
    Error.stackTraceLimit = limit;
  }
}

function countCallSites(_error: unknown, callSites: unknown[]): number {
  return callSites.length;
}

// As promiseFromRuntime(), and also a promise the Node polyfills create for
// themselves (an `ext:` frame outside core made it): a callback API implemented over op
// promises (fs, dns, ...) must not report them, as Node's C++ requests make
// none.
function promiseFromRuntimeOrPolyfill(): boolean {
  // deno-lint-ignore deno-internal/prefer-primordials -- the stack trace API's own settings
  const prepare = Error.prepareStackTrace;
  // deno-lint-ignore deno-internal/prefer-primordials -- as above
  const limit = Error.stackTraceLimit;
  // deno-lint-ignore deno-internal/prefer-primordials -- as above
  Error.prepareStackTrace = creatorIsInternal;
  // room for a few primordials frames above the creator's (see below)
  // deno-lint-ignore deno-internal/prefer-primordials -- as above
  Error.stackTraceLimit = 9;
  try {
    const holder: { stack?: unknown } = {};
    ErrorCaptureStackTrace(holder);
    return holder.stack === true;
  } catch {
    return false;
  } finally {
    // deno-lint-ignore deno-internal/prefer-primordials -- as above
    Error.prepareStackTrace = prepare;
    // deno-lint-ignore deno-internal/prefer-primordials -- as above
    Error.stackTraceLimit = limit;
  }
}

// deno-lint-ignore no-explicit-any
function creatorIsInternal(_error: unknown, callSites: any[]): boolean {
  // this function's caller, the hook, the dispatcher: a fourth frame is the
  // code that made the promise
  // (past builtins such as `Promise.prototype.then`, which have no file).
  if (callSites.length < 4) return true;
  for (let i = 3; i < callSites.length; i++) {
    const fileName = callSites[i].getFileName();
    if (typeof fileName === "string") {
      // The primordials' helpers are passed through like builtins: the code
      // that called one made the promise. (Those that make promises do so in
      // the internal promise scope, so this only attributes a new helper
      // that forgot to.)
      if (fileName === "ext:core/00_primordials.js") continue;
      // Not core's frames: they are the event loop running a promise job (a
      // reaction to a user promise is the user's).
      return StringPrototypeStartsWith(fileName, "ext:") &&
        !StringPrototypeStartsWith(fileName, "ext:core/");
    }
  }
  return false;
}

// deno-lint-ignore no-explicit-any
function promiseResolveHook(promise: any) {
  if (promise[kInternalPromise]) return;
  if (promise[async_id_symbol] === undefined && promiseFromRuntime()) {
    promise[kInternalPromise] = true;
    return;
  }
  trackPromise(promise);
  emitHook(promise_resolve_symbol, promise[async_id_symbol], true);
}

let wantPromiseHook = false;
let stopPromiseHook: (() => void) | undefined;
function updatePromiseHookMode() {
  wantPromiseHook = true;
  if (stopPromiseHook) stopPromiseHook();
  const { promiseHooks } = core.loadExtScript("ext:deno_node/v8.ts");
  stopPromiseHook = promiseHooks.createHook({
    init: hasHooks(kInit) ? promiseInitHook : promiseTrackingInitHook,
    before: promiseBeforeHook,
    after: promiseAfterHook,
    settled: hasHooks(kPromiseResolve) ? promiseResolveHook : undefined,
  });
}

function disablePromiseHookIfNecessary() {
  if (!wantPromiseHook && stopPromiseHook) {
    stopPromiseHook();
    stopPromiseHook = undefined;
  }
}

// While a hook is enabled, a `queueMicrotask()` callback is a `Microtask`
// resource, as Node's queueMicrotask (an AsyncResource with a manual destroy).
function microtaskResource(callback: () => void): () => void {
  const asyncId = newAsyncId();
  const triggerAsyncId = getDefaultTriggerAsyncId();
  const resource = { callback };
  emitInitNative(asyncId, "Microtask", triggerAsyncId, resource);
  return function runMicrotask() {
    const prior = executionResourceVariable.enter(resource);
    try {
      emitBefore(asyncId, triggerAsyncId, resource);
      callback();
      // On a throw, `after` waits for the uncaught exception to be handled.
      emitAfter(asyncId);
    } finally {
      emitDestroy(asyncId);
      setAsyncContext(prior);
    }
  };
}

function enableHooks() {
  async_hook_fields[kCheck] += 1;
  core.setMicrotaskResourceHook(microtaskResource);
}

function disableHooks() {
  async_hook_fields[kCheck] -= 1;
  core.setMicrotaskResourceHook(null);
  destroyedAsyncIds.clear();

  wantPromiseHook = false;

  // Delay the call to `disablePromiseHook()` because we might currently be
  // between the `before` and `after` calls of a Promise.
  globalThis.queueMicrotask(disablePromiseHookIfNecessary);
}

// Return the triggerAsyncId meant for the constructor calling it. It's up to
// the user to safeguard this call and make sure it's zero'd out when the
// constructor is complete.
function getDefaultTriggerAsyncId() {
  const defaultTriggerAsyncId =
    async_id_fields[UidFields.kDefaultTriggerAsyncId];
  // If defaultTriggerAsyncId isn't set, use the executionAsyncId
  if (defaultTriggerAsyncId < 0) {
    return async_id_fields[UidFields.kExecutionAsyncId];
  }
  return defaultTriggerAsyncId;
}

function defaultTriggerAsyncIdScope(
  triggerAsyncId: number | undefined,
  // deno-lint-ignore no-explicit-any
  block: (...arg: any[]) => void,
  ...args: unknown[]
) {
  if (triggerAsyncId === undefined) {
    return FunctionPrototypeApply(block, null, args);
  }
  // CHECK(NumberIsSafeInteger(triggerAsyncId))
  // CHECK(triggerAsyncId > 0)
  const oldDefaultTriggerAsyncId =
    async_id_fields[UidFields.kDefaultTriggerAsyncId];
  async_id_fields[UidFields.kDefaultTriggerAsyncId] = triggerAsyncId;

  try {
    return FunctionPrototypeApply(block, null, args);
  } finally {
    async_id_fields[UidFields.kDefaultTriggerAsyncId] =
      oldDefaultTriggerAsyncId;
  }
}

function hasHooks(key: number) {
  return async_hook_fields[key] > 0;
}

function enabledHooksExist() {
  return active_hooks.array.length > 0;
}

function hasAsyncIdStack() {
  return hasHooks(kStackLength);
}

type Fn = (...args: unknown[]) => unknown;

class AsyncHook {
  [init_symbol]: Fn;
  [before_symbol]: Fn;
  [after_symbol]: Fn;
  [destroy_symbol]: Fn;
  [promise_resolve_symbol]: Fn;
  [kNoPromiseHook]: boolean;

  constructor({
    init,
    before,
    after,
    destroy,
    promiseResolve,
    trackPromises,
  }: {
    init: Fn;
    before: Fn;
    after: Fn;
    destroy: Fn;
    promiseResolve: Fn;
    trackPromises?: boolean;
  }) {
    if (init !== undefined && typeof init !== "function") {
      throw new ERR_ASYNC_CALLBACK("hook.init");
    }
    if (before !== undefined && typeof before !== "function") {
      throw new ERR_ASYNC_CALLBACK("hook.before");
    }
    if (after !== undefined && typeof after !== "function") {
      throw new ERR_ASYNC_CALLBACK("hook.after");
    }
    if (destroy !== undefined && typeof destroy !== "function") {
      throw new ERR_ASYNC_CALLBACK("hook.destroy");
    }
    if (promiseResolve !== undefined && typeof promiseResolve !== "function") {
      throw new ERR_ASYNC_CALLBACK("hook.promiseResolve");
    }
    if (trackPromises !== undefined && typeof trackPromises !== "boolean") {
      throw new ERR_INVALID_ARG_TYPE("trackPromises", "boolean", trackPromises);
    }

    this[init_symbol] = init;
    this[before_symbol] = before;
    this[after_symbol] = after;
    this[destroy_symbol] = destroy;
    this[promise_resolve_symbol] = promiseResolve;
    if (trackPromises === false) {
      if (promiseResolve) {
        throw new ERR_INVALID_ARG_VALUE(
          "trackPromises",
          trackPromises,
          "must not be false when promiseResolve is enabled",
        );
      }
      this[kNoPromiseHook] = true;
    } else {
      // Default to tracking promises for now.
      this[kNoPromiseHook] = false;
    }
  }

  enable() {
    // The set of callbacks for a hook should be the same regardless of whether
    // enable()/disable() are run during their execution. The following
    // references are reassigned to the tmp arrays if a hook is currently being
    // processed.
    // deno-lint-ignore camelcase
    const { 0: hooks_array, 1: hook_fields } = getHookArrays();

    // Each hook is only allowed to be added once.
    if (ArrayPrototypeIncludes(hooks_array, this)) {
      return this;
    }

    // deno-lint-ignore camelcase
    const prev_kTotals = hook_fields[kTotals];

    // createHook() has already enforced that the callbacks are all functions,
    // so here simply increment the count of whether each callbacks exists or
    // not.
    hook_fields[kTotals] = hook_fields[kInit] += +!!this[init_symbol];
    hook_fields[kTotals] += hook_fields[kBefore] += +!!this[before_symbol];
    hook_fields[kTotals] += hook_fields[kAfter] += +!!this[after_symbol];
    hook_fields[kTotals] += hook_fields[kDestroy] += +!!this[destroy_symbol];
    hook_fields[kTotals] += hook_fields[kPromiseResolve] +=
      +!!this[promise_resolve_symbol];
    ArrayPrototypePush(hooks_array, this);

    if (prev_kTotals === 0 && hook_fields[kTotals] > 0) {
      enableHooks();
    }

    if (!this[kNoPromiseHook]) {
      updatePromiseHookMode();
    }

    return this;
  }

  disable() {
    // deno-lint-ignore camelcase
    const { 0: hooks_array, 1: hook_fields } = getHookArrays();

    const index = ArrayPrototypeIndexOf(hooks_array, this);
    if (index === -1) {
      return this;
    }

    // deno-lint-ignore camelcase
    const prev_kTotals = hook_fields[kTotals];

    hook_fields[kTotals] = hook_fields[kInit] -= +!!this[init_symbol];
    hook_fields[kTotals] += hook_fields[kBefore] -= +!!this[before_symbol];
    hook_fields[kTotals] += hook_fields[kAfter] -= +!!this[after_symbol];
    hook_fields[kTotals] += hook_fields[kDestroy] -= +!!this[destroy_symbol];
    hook_fields[kTotals] += hook_fields[kPromiseResolve] -=
      +!!this[promise_resolve_symbol];
    ArrayPrototypeSplice(hooks_array, index, 1);

    if (prev_kTotals > 0 && hook_fields[kTotals] === 0) {
      disableHooks();
    }

    return this;
  }
}

return {
  asyncIdSymbol,
  ownerSymbol,
  newAsyncId,
  emitInit: emitInitNative,
  constants,
  executionAsyncId,
  triggerAsyncId,
  executionAsyncResource,
  enterAsyncResource,
  exitAsyncResource,
  enterAsyncResourceIfActive,
  exitAsyncResourceIfActive,
  kAsyncContextFrame,
  captureAsyncContextFrame,
  enterNativeCallback,
  exitNativeCallback,
  emitBefore,
  emitAfter,
  emitDestroy,
  emitAfterHooks,
  initReqWrap,
  destroyReqWrap,
  runDestroyQueue,
  afterUncaughtException,
  getDefaultTriggerAsyncId,
  defaultTriggerAsyncIdScope,
  enabledHooksExist,
  hasHooks,
  hasAsyncIdStack,
  AsyncHook,
  registerDestroyHook,
  registerDestroyFinalizer,
  unregisterDestroyFinalizer,
  async_id_symbol,
  trigger_async_id_symbol,
  init_symbol,
  before_symbol,
  after_symbol,
  destroy_symbol,
  promise_resolve_symbol,
  symbols,
};
})();
