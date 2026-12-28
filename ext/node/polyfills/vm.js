// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

(function () {
const { core, primordials } = __bootstrap;
// Pre-evaluate node:process in the realm that imported node:vm so that any
// vm context's `import('node:process')` returns the cached module rather
// than instantiating node:process inside the sandbox (where `Deno` is not
// defined and process.ts's body would throw `ReferenceError: Deno is not
// defined`). node:process is `lazy_loaded_esm` now, so without this nudge
// the first instantiation can happen from a sandbox realm. Loader is
// memoized; repeat calls are cheap.
core.createLazyLoader("node:process")();
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const {
  customInspectSymbol,
  emitExperimentalWarning,
  kEmptyObject,
} = core.loadExtScript("ext:deno_node/internal/util.mjs");
const { isModuleNamespaceObject } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const { inspect } = core.loadExtScript(
  "ext:deno_node/internal/util/inspect.mjs",
);
const {
  op_vm_compile_function,
  op_vm_create_context,
  op_vm_create_context_without_contextify,
  op_vm_create_script,
  op_vm_dynamic_import_dispatcher_register,
  op_vm_is_context,
  op_vm_measure_memory,
  op_vm_module_create_cached_data,
  op_vm_module_create_source_text_module,
  op_vm_module_create_synthetic_module,
  op_vm_module_evaluate,
  op_vm_module_get_exception,
  op_vm_module_get_identifier,
  op_vm_module_get_module_requests,
  op_vm_module_get_namespace,
  op_vm_module_get_status,
  op_vm_module_has_async_graph,
  op_vm_module_has_top_level_await,
  op_vm_module_instantiate,
  op_vm_module_link,
  op_vm_module_set_synthetic_export,
  op_vm_script_create_cached_data,
  op_vm_script_get_source_map_url,
  op_vm_script_run_in_context,
} = core.ops;
const {
  validateArray,
  validateBoolean,
  validateBuffer,
  validateInt32,
  validateObject,
  validateOneOf,
  validateString,
  validateStringArray,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const {
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_INVALID_THIS,
  ERR_MODULE_LINK_MISMATCH,
  ERR_VM_DYNAMIC_IMPORT_CALLBACK_MISSING,
  ERR_VM_MODULE_ALREADY_LINKED,
  ERR_VM_MODULE_CANNOT_CREATE_CACHED_DATA,
  ERR_VM_MODULE_DIFFERENT_CONTEXT,
  ERR_VM_MODULE_LINK_FAILURE,
  ERR_VM_MODULE_NOT_MODULE,
  ERR_VM_MODULE_STATUS,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");

const {
  ArrayIsArray,
  ArrayPrototypeForEach,
  ArrayPrototypeIndexOf,
  ArrayPrototypeMap,
  ArrayPrototypePush,
  ArrayPrototypeSome,
  JSONStringify,
  MathFloor,
  MathMax,
  ObjectAssign,
  ObjectDefineProperty,
  ObjectFreeze,
  ObjectGetOwnPropertyDescriptor,
  ObjectGetPrototypeOf,
  ObjectPrototypeHasOwnProperty,
  ObjectSetPrototypeOf,
  PromisePrototypeThen,
  PromiseReject,
  PromiseResolve,
  SafeMap,
  SafePromiseAll,
  SafeSet,
  SafeSetIterator,
  SafeWeakMap,
  SafeWeakRef,
  SetPrototypeAdd,
  SetPrototypeDelete,
  Symbol,
  SymbolToStringTag,
  TypeError,
  WeakMapPrototypeGet,
  WeakMapPrototypeSet,
  WeakRefPrototypeDeref,
} = primordials;

const kParsingContext = Symbol("script parsing context");
const importModuleDynamicallyMap = new SafeWeakMap();

// `import()` in a script compiled with an `importModuleDynamically` callback
// reaches the callback through the script's host-defined options, which hold
// a symbol this map keys the callback by, as Node.js's module registries do.
// The map is weak and only the compiled code holds the symbol, so the
// callback, and the Script / function / module its closure captures as the
// referrer, are collected with the code.
const dynamicImportCallbacks = new SafeWeakMap();
let dynamicImportDispatcherRegistered = false;
function dispatchDynamicImport(
  key,
  specifier,
  attributes,
  phase = "evaluation",
) {
  const callback = WeakMapPrototypeGet(dynamicImportCallbacks, key);
  if (callback === undefined) {
    throw new ERR_VM_DYNAMIC_IMPORT_CALLBACK_MISSING();
  }
  const nullProtoAttributes = ObjectAssign({ __proto__: null }, attributes);
  return callback(specifier, nullProtoAttributes, phase);
}

const USE_MAIN_CONTEXT_DEFAULT_LOADER = Symbol(
  "USE_MAIN_CONTEXT_DEFAULT_LOADER",
);
const DONT_CONTEXTIFY = Symbol("DONT_CONTEXTIFY");

class Script {
  #inner;

  constructor(code, options = kEmptyObject) {
    code = `${code}`;
    if (typeof options === "string") {
      options = { filename: options };
    } else {
      validateObject(options, "options");
    }

    const {
      filename = "evalmachine.<anonymous>",
      lineOffset = 0,
      columnOffset = 0,
      cachedData,
      produceCachedData = false,
      importModuleDynamically,
      [kParsingContext]: parsingContext,
    } = options;

    validateString(filename, "options.filename");
    validateInt32(lineOffset, "options.lineOffset");
    validateInt32(columnOffset, "options.columnOffset");
    if (cachedData !== undefined) {
      validateBuffer(cachedData, "options.cachedData");
    }
    validateBoolean(produceCachedData, "options.produceCachedData");

    const referrer = { value: undefined };
    const effectiveImportModuleDynamically =
      importModuleDynamically === undefined && parsingContext !== undefined
        ? WeakMapPrototypeGet(importModuleDynamicallyMap, parsingContext)
        : importModuleDynamically;
    const importModuleDynamicallyId = getImportModuleDynamicallyId(
      effectiveImportModuleDynamically,
      "options.importModuleDynamically",
      () => referrer.value,
    );

    const result = op_vm_create_script(
      code,
      filename,
      lineOffset,
      columnOffset,
      cachedData !== undefined,
      produceCachedData,
      parsingContext,
      importModuleDynamicallyId,
    );
    this.#inner = result.value;
    referrer.value = this;
    this.cachedDataProduced = result.cachedDataProduced;
    this.cachedDataRejected = result.cachedDataRejected;
    this.cachedData = result.cachedData
      ? Buffer.from(result.cachedData)
      : undefined;
  }

  #runInContext(contextifiedObject, options = kEmptyObject) {
    validateObject(options, "options");

    let timeout = options.timeout;
    if (timeout === undefined) {
      timeout = -1;
    } else {
      validateUint32(timeout, "options.timeout", true);
    }

    const {
      displayErrors = true,
      breakOnSigint = false,
    } = options;

    validateBoolean(displayErrors, "options.displayErrors");
    validateBoolean(breakOnSigint, "options.breakOnSigint");

    //if (breakOnSigint && process.listenerCount('SIGINT') > 0) {
    //  return sigintHandlersWrap(super.runInContext, this, args);
    //}

    return op_vm_script_run_in_context(
      this.#inner,
      contextifiedObject,
      timeout,
      displayErrors,
      breakOnSigint,
    );
  }

  runInThisContext(options) {
    return this.#runInContext(null, options);
  }

  runInContext(contextifiedObject, options) {
    validateContext(contextifiedObject);
    return this.#runInContext(contextifiedObject, options);
  }

  runInNewContext(contextObject, options) {
    const context = createContext(contextObject, getContextOptions(options));
    return this.runInContext(context, options);
  }

  get sourceMapURL() {
    return op_vm_script_get_source_map_url(this.#inner);
  }

  createCachedData() {
    return Buffer.from(op_vm_script_create_cached_data(this.#inner));
  }
}

function finishDynamicImportResult(result) {
  if (isModuleNamespaceObject(result)) {
    return result;
  }
  if (!isModule(result)) {
    throw new ERR_VM_MODULE_NOT_MODULE();
  }
  if (result.status === "errored") {
    throw result.error;
  }
  return PromisePrototypeThen(result.evaluate(), () => result.namespace);
}

function validateImportModuleDynamically(value, name) {
  if (
    value !== undefined &&
    value !== USE_MAIN_CONTEXT_DEFAULT_LOADER &&
    typeof value !== "function"
  ) {
    throw new ERR_INVALID_ARG_TYPE(
      name,
      "function",
      value,
    );
  }
}

function getImportModuleDynamicallyId(value, name, getReferrer) {
  validateImportModuleDynamically(value, name);
  if (value === USE_MAIN_CONTEXT_DEFAULT_LOADER) {
    return -1;
  }
  if (value === undefined) {
    return 0;
  }
  if (!dynamicImportDispatcherRegistered) {
    op_vm_dynamic_import_dispatcher_register(dispatchDynamicImport);
    dynamicImportDispatcherRegistered = true;
  }
  const key = Symbol("vm dynamic import");
  WeakMapPrototypeSet(
    dynamicImportCallbacks,
    key,
    (specifier, importAttributes, phase) => {
      return PromisePrototypeThen(
        PromiseResolve(
          value(specifier, getReferrer(), importAttributes, phase),
        ),
        finishDynamicImportResult,
      );
    },
  );
  return key;
}

function validateContext(contextifiedObject) {
  if (!isContext(contextifiedObject)) {
    throw new ERR_INVALID_ARG_TYPE(
      "contextifiedObject",
      "vm.Context",
      contextifiedObject,
    );
  }
}

function getContextOptions(options) {
  if (!options) {
    return {};
  }
  const contextOptions = {
    name: options.contextName,
    origin: options.contextOrigin,
    codeGeneration: undefined,
    microtaskMode: options.microtaskMode,
  };
  if (contextOptions.name !== undefined) {
    validateString(contextOptions.name, "options.contextName");
  }
  if (contextOptions.origin !== undefined) {
    validateString(contextOptions.origin, "options.contextOrigin");
  }
  if (options.contextCodeGeneration !== undefined) {
    validateObject(
      options.contextCodeGeneration,
      "options.contextCodeGeneration",
    );
    const { strings, wasm } = options.contextCodeGeneration;
    if (strings !== undefined) {
      validateBoolean(strings, "options.contextCodeGeneration.strings");
    }
    if (wasm !== undefined) {
      validateBoolean(wasm, "options.contextCodeGeneration.wasm");
    }
    contextOptions.codeGeneration = { strings, wasm };
  }
  if (options.microtaskMode !== undefined) {
    validateString(options.microtaskMode, "options.microtaskMode");
  }
  return contextOptions;
}

let defaultContextNameIndex = 1;
const liveContextRefs = new SafeSet();
function trackLiveContext(ctx) {
  SetPrototypeAdd(liveContextRefs, new SafeWeakRef(ctx));
}

function createContext(
  // deno-lint-ignore deno-internal/prefer-primordials
  contextObject = {},
  options = kEmptyObject,
) {
  if (contextObject === DONT_CONTEXTIFY) {
    validateObject(options, "options");

    const {
      name = `VM Context ${defaultContextNameIndex++}`,
      origin,
      codeGeneration,
      microtaskMode,
      importModuleDynamically,
    } = options;

    validateString(name, "options.name");
    if (origin !== undefined) {
      validateString(origin, "options.origin");
    }
    if (codeGeneration !== undefined) {
      validateObject(codeGeneration, "options.codeGeneration");
    }

    let strings = true;
    let wasm = true;
    if (codeGeneration !== undefined) {
      ({ strings = true, wasm = true } = codeGeneration);
      validateBoolean(strings, "options.codeGeneration.strings");
      validateBoolean(wasm, "options.codeGeneration.wasm");
    }

    validateOneOf(microtaskMode, "options.microtaskMode", [
      "afterEvaluate",
      undefined,
    ]);
    validateImportModuleDynamically(
      importModuleDynamically,
      "options.importModuleDynamically",
    );
    const microtaskQueue = microtaskMode === "afterEvaluate";

    const context = op_vm_create_context_without_contextify(
      strings,
      wasm,
      microtaskQueue,
    );
    WeakMapPrototypeSet(
      importModuleDynamicallyMap,
      context,
      importModuleDynamically,
    );
    trackLiveContext(context);
    return context;
  }

  if (isContext(contextObject)) {
    return contextObject;
  }

  validateObject(options, "options");

  const {
    name = `VM Context ${defaultContextNameIndex++}`,
    origin,
    codeGeneration,
    microtaskMode,
    importModuleDynamically,
  } = options;

  validateString(name, "options.name");
  if (origin !== undefined) {
    validateString(origin, "options.origin");
  }
  if (codeGeneration !== undefined) {
    validateObject(codeGeneration, "options.codeGeneration");
  }

  let strings = true;
  let wasm = true;
  if (codeGeneration !== undefined) {
    ({ strings = true, wasm = true } = codeGeneration);
    validateBoolean(strings, "options.codeGeneration.strings");
    validateBoolean(wasm, "options.codeGeneration.wasm");
  }

  validateOneOf(microtaskMode, "options.microtaskMode", [
    "afterEvaluate",
    undefined,
  ]);
  validateImportModuleDynamically(
    importModuleDynamically,
    "options.importModuleDynamically",
  );
  const microtaskQueue = microtaskMode === "afterEvaluate";

  op_vm_create_context(
    contextObject,
    name,
    origin,
    strings,
    wasm,
    microtaskQueue,
  );
  WeakMapPrototypeSet(
    importModuleDynamicallyMap,
    contextObject,
    importModuleDynamically,
  );
  trackLiveContext(contextObject);
  return contextObject;
}

function createScript(code, options) {
  return new Script(code, options);
}

function runInContext(code, contextifiedObject, options) {
  validateContext(contextifiedObject);
  if (typeof options === "string") {
    options = {
      filename: options,
      [kParsingContext]: contextifiedObject,
    };
  } else {
    options = {
      ...options,
      [kParsingContext]: contextifiedObject,
    };
  }
  return createScript(code, options)
    .runInContext(contextifiedObject, options);
}

function runInNewContext(code, contextObject, options) {
  if (typeof options === "string") {
    options = { filename: options };
  }
  contextObject = createContext(contextObject, getContextOptions(options));
  options = { ...options, [kParsingContext]: contextObject };
  return createScript(code, options).runInNewContext(contextObject, options);
}

function runInThisContext(code, options) {
  if (typeof options === "string") {
    options = { filename: options };
  }
  return createScript(code, options).runInThisContext(options);
}

function isContext(object) {
  validateObject(object, "object", { allowArray: true });
  return op_vm_is_context(object);
}

function compileFunction(code, params, options = kEmptyObject) {
  validateString(code, "code");
  if (params !== undefined) {
    validateStringArray(params, "params");
  }
  validateObject(options, "options");
  const {
    filename = "",
    columnOffset = 0,
    lineOffset = 0,
    cachedData = undefined,
    produceCachedData = false,
    parsingContext = undefined,
    contextExtensions = [],
    importModuleDynamically,
  } = options;

  validateString(filename, "options.filename");
  validateInt32(columnOffset, "options.columnOffset");
  validateInt32(lineOffset, "options.lineOffset");
  if (cachedData !== undefined) {
    validateBuffer(cachedData, "options.cachedData");
  }
  validateBoolean(produceCachedData, "options.produceCachedData");
  if (parsingContext !== undefined) {
    if (
      typeof parsingContext !== "object" ||
      parsingContext === null ||
      !isContext(parsingContext)
    ) {
      throw new ERR_INVALID_ARG_TYPE(
        "options.parsingContext",
        "Context",
        parsingContext,
      );
    }
  }
  validateArray(contextExtensions, "options.contextExtensions");
  ArrayPrototypeForEach(contextExtensions, (extension, i) => {
    const name = `options.contextExtensions[${i}]`;
    validateObject(extension, name, { nullable: true });
  });

  const referrer = { value: undefined };
  const effectiveImportModuleDynamically =
    importModuleDynamically === undefined && parsingContext !== undefined
      ? WeakMapPrototypeGet(importModuleDynamicallyMap, parsingContext)
      : importModuleDynamically;
  const importModuleDynamicallyId = getImportModuleDynamicallyId(
    effectiveImportModuleDynamically,
    "options.importModuleDynamically",
    () => referrer.value,
  );

  const result = op_vm_compile_function(
    code,
    filename,
    lineOffset,
    columnOffset,
    cachedData !== undefined,
    produceCachedData,
    parsingContext,
    contextExtensions,
    params,
    importModuleDynamicallyId,
  );
  referrer.value = result.value;

  result.value.cachedDataProduced = result.cachedDataProduced;
  result.value.cachedDataRejected = result.cachedDataRejected;
  result.value.cachedData = result.cachedData
    ? Buffer.from(result.cachedData)
    : undefined;

  return result.value;
}

function countLiveOtherContexts() {
  let count = 0;
  for (const ref of new SafeSetIterator(liveContextRefs)) {
    if (WeakRefPrototypeDeref(ref) === undefined) {
      SetPrototypeDelete(liveContextRefs, ref);
    } else {
      count++;
    }
  }
  return count;
}

function buildMemoryMeasurement(totalBytes, detailed) {
  const estimate = MathMax(0, MathFloor(totalBytes));
  const total = {
    jsMemoryEstimate: estimate,
    jsMemoryRange: [estimate, estimate],
  };
  if (!detailed) {
    return { total };
  }
  const otherCount = countLiveOtherContexts();
  const other = [];
  let perOther = 0;
  if (otherCount > 0) {
    perOther = MathFloor(estimate / (otherCount + 1));
    for (let i = 0; i < otherCount; i++) {
      ArrayPrototypePush(other, {
        jsMemoryEstimate: perOther,
        jsMemoryRange: [perOther, perOther],
      });
    }
  }
  const currentEstimate = MathMax(0, estimate - perOther * otherCount);
  const current = {
    jsMemoryEstimate: currentEstimate,
    jsMemoryRange: [currentEstimate, currentEstimate],
  };
  return { total, current, other };
}

function measureMemory(options = kEmptyObject) {
  emitExperimentalWarning("vm.measureMemory");
  validateObject(options, "options");
  const { mode = "summary", execution = "default" } = options;
  validateOneOf(mode, "options.mode", ["summary", "detailed"]);
  validateOneOf(execution, "options.execution", ["default", "eager"]);

  const detailed = mode === "detailed";
  const eager = execution === "eager";
  return PromisePrototypeThen(PromiseResolve(), () => {
    const usedBytes = op_vm_measure_memory(eager);
    return buildMemoryMeasurement(usedBytes, detailed);
  });
}

const constants = {
  __proto__: null,
  USE_MAIN_CONTEXT_DEFAULT_LOADER,
  DONT_CONTEXTIFY,
};

ObjectFreeze(constants);

// vm.Module / vm.SourceTextModule (experimental in Node).
//
// Status integers map to the V8 ModuleStatus enum:
//   0=Uninstantiated, 1=Instantiating, 2=Instantiated,
//   3=Evaluating, 4=Evaluated, 5=Errored
const STATUS_NAMES = [
  "unlinked",
  "linking",
  "linked",
  "evaluating",
  "evaluated",
  "errored",
];

const kWrap = Symbol("kWrap");
const kContext = Symbol("kContext");
const kLink = Symbol("kLink");
const kLinkGraph = Symbol("kLinkGraph");
const kLinkingStatus = Symbol("kLinkingStatus");
const kError = Symbol("kError");
const kNoError = Symbol("kNoError");
const kModuleRequests = Symbol("kModuleRequests");
const kDependencySpecifiers = Symbol("kDependencySpecifiers");
let defaultModuleIdIndex = 0;
const perContextModuleIds = new SafeWeakMap();

function getDefaultModuleIdentifier(context) {
  if (context === undefined) {
    return `vm:module(${defaultModuleIdIndex++})`;
  }
  const curId = WeakMapPrototypeGet(perContextModuleIds, context) ?? 0;
  WeakMapPrototypeSet(perContextModuleIds, context, curId + 1);
  return `vm:module(${curId})`;
}

function validateModuleThis(self, className) {
  if (
    typeof self !== "object" ||
    self === null ||
    !ObjectPrototypeHasOwnProperty(self, kWrap)
  ) {
    throw new ERR_INVALID_THIS(className);
  }
}

function getConstructorOf(obj) {
  let cur = obj;
  while (cur) {
    const descriptor = ObjectGetOwnPropertyDescriptor(cur, "constructor");
    if (
      descriptor !== undefined &&
      typeof descriptor.value === "function" &&
      descriptor.value.name !== ""
    ) {
      return descriptor.value;
    }
    cur = ObjectGetPrototypeOf(cur);
  }
  return null;
}

function isModule(object) {
  return typeof object === "object" && object !== null &&
    ObjectPrototypeHasOwnProperty(object, kWrap);
}

function buildModuleRequests(wrap) {
  const raw = op_vm_module_get_module_requests(wrap);
  const out = [];
  for (let i = 0; i < raw.length; i++) {
    const r = raw[i];
    const attrs = { __proto__: null };
    // Object.assign on a null-proto target copies enumerable string keys.
    ObjectAssign(attrs, r.attributes);
    ObjectFreeze(attrs);
    out[i] = ObjectFreeze({
      __proto__: null,
      specifier: r.specifier,
      attributes: attrs,
      phase: r.phase,
    });
  }
  return ObjectFreeze(out);
}

class Module {
  constructor() {
    if (new.target === Module) {
      throw new TypeError("Module is not a constructor");
    }
    this[kLinkingStatus] = null;
    this[kError] = kNoError;
  }

  get identifier() {
    validateModuleThis(this, "Module");
    return op_vm_module_get_identifier(this[kWrap]);
  }

  get context() {
    validateModuleThis(this, "Module");
    return this[kContext];
  }

  get namespace() {
    validateModuleThis(this, "Module");
    const status = op_vm_module_get_status(this[kWrap]);
    if (status < 2) {
      throw new ERR_VM_MODULE_STATUS("must not be unlinked or linking");
    }
    return op_vm_module_get_namespace(this[kWrap]);
  }

  get status() {
    validateModuleThis(this, "Module");
    if (this[kError] !== kNoError) {
      return "errored";
    }
    if (this[kLinkingStatus] !== null) {
      return this[kLinkingStatus];
    }
    return STATUS_NAMES[op_vm_module_get_status(this[kWrap])];
  }

  get error() {
    validateModuleThis(this, "Module");
    if (this[kError] !== kNoError) {
      return this[kError];
    }
    if (this.status !== "errored") {
      throw new ERR_VM_MODULE_STATUS("must be errored");
    }
    return op_vm_module_get_exception(this[kWrap]);
  }

  async link(linker) {
    validateModuleThis(this, "Module");
    if (typeof linker !== "function") {
      throw new ERR_INVALID_ARG_TYPE("linker", "function", linker);
    }
    if (this.status === "linked") {
      throw new ERR_VM_MODULE_ALREADY_LINKED();
    }
    if (this.status !== "unlinked") {
      throw new ERR_VM_MODULE_STATUS("must be unlinked");
    }
    this[kLinkingStatus] = "linking";
    try {
      await this[kLink](linker);
    } catch (e) {
      this[kError] = e;
      throw e;
    } finally {
      this[kLinkingStatus] = null;
    }
  }

  // Two-phase linking so cyclic imports are supported. First walk the whole
  // dependency graph, calling the linker for each module and recording its
  // resolved dependencies via `op_vm_module_link`, WITHOUT instantiating.
  // Then instantiate once at the root - V8 instantiates the entire graph in
  // a single pass. Decoupling linking from instantiation is what lets a
  // module that (transitively) imports itself resolve: the `visited` set
  // short-circuits the cycle once a module has recorded its resolutions.
  async [kLink](linker) {
    await this[kLinkGraph](linker, new SafeSet());
    op_vm_module_instantiate(this[kWrap]);
  }

  async [kLinkGraph](linker, visited) {
    if (visited.has(this)) {
      return;
    }
    visited.add(this);

    // Synthetic modules have no module requests and are already linked on
    // construction; nothing to resolve. `op_vm_module_get_status` is used
    // instead of the `status` getter because the latter reports "linking"
    // for the root while `link()` is in flight.
    const requests = this[kModuleRequests];
    if (requests === undefined || op_vm_module_get_status(this[kWrap]) !== 0) {
      return;
    }

    const specifiers = [];
    const linkerPromises = [];
    for (let i = 0; i < requests.length; i++) {
      const { specifier, attributes } = requests[i];
      ArrayPrototypePush(specifiers, specifier);
      const p = PromiseResolve(
        linker(specifier, this, { attributes, assert: attributes }),
      );
      ArrayPrototypePush(linkerPromises, p);
    }
    const resolvedModules = await SafePromiseAll(linkerPromises);

    const wraps = [];
    for (let i = 0; i < resolvedModules.length; i++) {
      const m = resolvedModules[i];
      if (!isModule(m)) {
        throw new ERR_VM_MODULE_NOT_MODULE();
      }
      if (m.context !== this[kContext]) {
        throw new ERR_VM_MODULE_DIFFERENT_CONTEXT();
      }
      if (m.status === "errored") {
        throw new ERR_VM_MODULE_LINK_FAILURE(
          `request for '${specifiers[i]}' resolved to an errored module`,
          m.error,
        );
      }
      ArrayPrototypePush(wraps, m[kWrap]);
    }

    // Record this module's resolutions before recursing so a dependency that
    // imports back into this module finds it already in `visited`.
    op_vm_module_link(this[kWrap], specifiers, wraps);

    for (let i = 0; i < resolvedModules.length; i++) {
      await resolvedModules[i][kLinkGraph](linker, visited);
    }
  }

  evaluate(options = kEmptyObject) {
    try {
      validateModuleThis(this, "Module");
      validateObject(options, "options");
      let timeout = options.timeout;
      if (timeout === undefined) {
        timeout = -1;
      } else {
        validateUint32(timeout, "options.timeout", true);
      }
      const { breakOnSigint = false } = options;
      validateBoolean(breakOnSigint, "options.breakOnSigint");
      const status = op_vm_module_get_status(this[kWrap]);
      // Allow evaluate from linked (2), evaluated (4), errored (5);
      // reject unlinked (0), linking (1), and currently evaluating (3).
      if (status < 2 || status === 3) {
        throw new ERR_VM_MODULE_STATUS(
          "must be one of linked, evaluated, or errored",
        );
      }
      // Return the V8 Promise directly so that synthetic modules with sync
      // evaluation steps produce a synchronously-resolved Promise (matching
      // Node's behavior).
      return op_vm_module_evaluate(this[kWrap], timeout, breakOnSigint);
    } catch (e) {
      return PromiseReject(e);
    }
  }

  [customInspectSymbol](depth, options) {
    validateModuleThis(this, "Module");
    const ctor = getConstructorOf(this) || Module;
    if (typeof depth === "number" && depth < 0) {
      const label = `[${ctor.name}]`;
      return options?.stylize ? options.stylize(label, "special") : label;
    }

    const o = { __proto__: { constructor: ctor } };
    o.status = this.status;
    o.identifier = this.identifier;
    o.context = this.context;

    ObjectSetPrototypeOf(o, ObjectGetPrototypeOf(this));
    ObjectDefineProperty(o, SymbolToStringTag, {
      __proto__: null,
      value: ctor.name,
      configurable: true,
    });

    return inspect(o, { ...options, customInspect: false });
  }
}

class SourceTextModule extends Module {
  constructor(sourceText, options = kEmptyObject) {
    super();
    if (typeof sourceText !== "string") {
      throw new ERR_INVALID_ARG_TYPE("sourceText", "string", sourceText);
    }
    validateObject(options, "options");
    const {
      context,
      lineOffset = 0,
      columnOffset = 0,
      cachedData,
      importModuleDynamically,
      initializeImportMeta,
    } = options;
    if (context !== undefined) {
      validateContext(context);
    }
    const identifier = options.identifier !== undefined
      ? options.identifier
      : getDefaultModuleIdentifier(context);
    validateString(identifier, "options.identifier");
    validateInt32(lineOffset, "options.lineOffset");
    validateInt32(columnOffset, "options.columnOffset");
    if (cachedData !== undefined) {
      validateBuffer(cachedData, "options.cachedData");
    }
    if (
      initializeImportMeta !== undefined &&
      typeof initializeImportMeta !== "function"
    ) {
      throw new ERR_INVALID_ARG_TYPE(
        "options.initializeImportMeta",
        "function",
        initializeImportMeta,
      );
    }

    const referrer = { value: undefined };
    const effectiveImportModuleDynamically =
      importModuleDynamically === undefined && context !== undefined
        ? WeakMapPrototypeGet(importModuleDynamicallyMap, context)
        : importModuleDynamically;
    const importModuleDynamicallyId = getImportModuleDynamicallyId(
      effectiveImportModuleDynamically,
      "options.importModuleDynamically",
      () => referrer.value,
    );
    const wrappedInitializeImportMeta = initializeImportMeta !== undefined
      ? (meta) => initializeImportMeta(meta, referrer.value)
      : undefined;

    this[kContext] = context;
    this[kWrap] = op_vm_module_create_source_text_module(
      sourceText,
      identifier,
      lineOffset,
      columnOffset,
      context,
      importModuleDynamicallyId,
      wrappedInitializeImportMeta,
      cachedData !== undefined,
    );
    referrer.value = this;
    this[kModuleRequests] = buildModuleRequests(this[kWrap]);
    this[kDependencySpecifiers] = undefined;
  }

  get moduleRequests() {
    validateModuleThis(this, "SourceTextModule");
    return this[kModuleRequests];
  }

  get dependencySpecifiers() {
    validateModuleThis(this, "SourceTextModule");
    if (this[kDependencySpecifiers] === undefined) {
      this[kDependencySpecifiers] = ObjectFreeze(
        ArrayPrototypeMap(this[kModuleRequests], (r) => r.specifier),
      );
    }
    return this[kDependencySpecifiers];
  }

  linkRequests(modules) {
    validateModuleThis(this, "SourceTextModule");
    if (this.status !== "unlinked") {
      throw new ERR_VM_MODULE_STATUS("must be unlinked");
    }
    validateArray(modules, "modules");
    const requests = this[kModuleRequests];
    if (modules.length !== requests.length) {
      throw new ERR_MODULE_LINK_MISMATCH(
        `Expected ${requests.length} modules, got ${modules.length}`,
      );
    }
    // Validate each provided module first (type + context), then check for
    // cache-key collisions: two requests sharing (specifier, attributes)
    // must map to the same module instance, matching Node's V8 binding
    // behavior. We use this single pass to keep the error precedence
    // identical to Node's tests.
    const seen = new SafeMap();
    const specifiers = [];
    const wraps = [];
    for (let i = 0; i < modules.length; i++) {
      const m = modules[i];
      if (!isModule(m)) {
        throw new ERR_VM_MODULE_NOT_MODULE();
      }
      if (m.context !== this[kContext]) {
        throw new ERR_VM_MODULE_DIFFERENT_CONTEXT();
      }
      const { specifier, attributes } = requests[i];
      const key = `${specifier}\0${JSONStringify(attributes)}`;
      if (seen.has(key)) {
        if (seen.get(key) !== m) {
          throw new ERR_MODULE_LINK_MISMATCH(
            `Different modules linked to the same cache key '${specifier}'`,
          );
        }
      } else {
        seen.set(key, m);
      }
      ArrayPrototypePush(specifiers, specifier);
      ArrayPrototypePush(wraps, m[kWrap]);
    }

    op_vm_module_link(this[kWrap], specifiers, wraps);
  }

  instantiate() {
    validateModuleThis(this, "SourceTextModule");
    if (this.status !== "unlinked") {
      throw new ERR_VM_MODULE_STATUS("must be unlinked");
    }
    op_vm_module_instantiate(this[kWrap]);
  }

  hasAsyncGraph() {
    validateModuleThis(this, "SourceTextModule");
    if (op_vm_module_get_status(this[kWrap]) < 2) {
      throw new ERR_VM_MODULE_STATUS("must be instantiated");
    }
    return op_vm_module_has_async_graph(this[kWrap]);
  }

  hasTopLevelAwait() {
    validateModuleThis(this, "SourceTextModule");
    return op_vm_module_has_top_level_await(this[kWrap]);
  }

  createCachedData() {
    validateModuleThis(this, "SourceTextModule");
    const status = this.status;
    if (
      status === "evaluating" ||
      status === "evaluated" ||
      status === "errored"
    ) {
      throw new ERR_VM_MODULE_CANNOT_CREATE_CACHED_DATA();
    }
    return Buffer.from(op_vm_module_create_cached_data(this[kWrap]));
  }
}

class SyntheticModule extends Module {
  constructor(exportNames, evaluateCallback, options = kEmptyObject) {
    super();
    if (
      !ArrayIsArray(exportNames) ||
      ArrayPrototypeSome(exportNames, (e) => typeof e !== "string")
    ) {
      throw new ERR_INVALID_ARG_TYPE(
        "exportNames",
        "Array of unique strings",
        exportNames,
      );
    }
    ArrayPrototypeForEach(exportNames, (name, i) => {
      if (ArrayPrototypeIndexOf(exportNames, name, i + 1) !== -1) {
        throw new ERR_INVALID_ARG_VALUE(
          `exportNames.${name}`,
          name,
          "is duplicated",
        );
      }
    });
    if (typeof evaluateCallback !== "function") {
      throw new ERR_INVALID_ARG_TYPE(
        "evaluateCallback",
        "function",
        evaluateCallback,
      );
    }
    validateObject(options, "options");
    const { context } = options;
    if (context !== undefined) {
      validateContext(context);
    }
    const identifier = options.identifier !== undefined
      ? options.identifier
      : getDefaultModuleIdentifier(context);
    validateString(identifier, "options.identifier");

    this[kContext] = context;
    this[kWrap] = op_vm_module_create_synthetic_module(
      identifier,
      exportNames,
      context,
      evaluateCallback,
      this,
    );
    // Synthetic modules have no dependencies; instantiate immediately so
    // the module enters the `linked` state and is ready for evaluation.
    op_vm_module_instantiate(this[kWrap]);
  }

  link() {
    validateModuleThis(this, "SyntheticModule");
    // No-op for synthetic modules. The base `Module.link` would otherwise
    // throw ERR_VM_MODULE_ALREADY_LINKED because the constructor already
    // instantiated us.
  }

  setExport(name, value) {
    validateModuleThis(this, "SyntheticModule");
    validateString(name, "name");
    const status = op_vm_module_get_status(this[kWrap]);
    if (status < 2) {
      throw new ERR_VM_MODULE_STATUS("must be linked");
    }
    op_vm_module_set_synthetic_export(this[kWrap], name, value);
  }
}

return {
  default: {
    Module,
    Script,
    SourceTextModule,
    SyntheticModule,
    constants,
    createContext,
    createScript,
    runInContext,
    runInNewContext,
    runInThisContext,
    isContext,
    compileFunction,
    measureMemory,
  },
  Module,
  Script,
  SourceTextModule,
  SyntheticModule,
  constants,
  createContext,
  createScript,
  runInContext,
  runInNewContext,
  runInThisContext,
  isContext,
  compileFunction,
  measureMemory,
};
})();
