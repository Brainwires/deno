// Copyright 2018-2026 the Deno authors. MIT license.

(function () {
const { core, internals, primordials } = __bootstrap;
const {
  ArrayIsArray,
  ArrayPrototypeFilter,
  ArrayPrototypeIncludes,
  ArrayPrototypeIndexOf,
  ArrayPrototypePush,
  ArrayPrototypeSlice,
  ArrayPrototypeSort,
  ArrayPrototypeSplice,
  BigInt,
  Error,
  Float64Array,
  FunctionPrototypeApply,
  FunctionPrototypeBind,
  MapPrototypeEntries,
  MapPrototypeGet,
  MapPrototypeSet,
  MathCeil,
  MathMax,
  MathMin,
  MathTrunc,
  Number,
  NumberIsFinite,
  NumberIsNaN,
  NumberMAX_SAFE_INTEGER,
  ObjectDefineProperties,
  ObjectFromEntries,
  ObjectPrototypeIsPrototypeOf,
  ObjectSetPrototypeOf,
  PromisePrototypeThen,
  queueMicrotask,
  ReflectApply,
  ReflectConstruct,
  SafeArrayIterator,
  SafeMap,
  String,
  StringPrototypeSlice,
  StringPrototypeStartsWith,
  Symbol,
  SymbolDispose,
  SymbolFor,
  SymbolToStringTag,
  Uint8ArrayPrototype,
} = primordials;
const {
  Performance,
  performance,
  PerformanceEntry,
  PerformanceMark,
  PerformanceMeasure,
  PerformanceObserver: WebPerformanceObserver,
  PerformanceObserverEntryList,
} = core.loadExtScript("ext:deno_web/15_performance.js");
const { Event, setIsTrusted } = core.loadExtScript("ext:deno_web/02_event.js");
const { markNotSerializable } = core.loadExtScript(
  "ext:deno_web/13_message_port.js",
);
const { EldHistogram, BaseHistogram, op_node_perf_milestones_ago } = core.ops;
const {
  ERR_ILLEGAL_CONSTRUCTOR,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_INVALID_STATE,
  ERR_INVALID_THIS,
  ERR_MISSING_ARGS,
  ERR_OUT_OF_RANGE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const {
  validateArray,
  validateBoolean,
  validateFunction,
  validateInteger,
  validateNumber,
  validateObject,
  validateOneOf,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { customInspectSymbol, kEmptyObject, kEnumerableProperty } = core
  .loadExtScript("ext:deno_node/internal/util.mjs");
const { inspect } = core.loadExtScript(
  "ext:deno_node/internal/util/inspect.mjs",
);

const constants = {
  NODE_PERFORMANCE_ENTRY_TYPE_NODE: 0,
  NODE_PERFORMANCE_ENTRY_TYPE_MARK: 1,
  NODE_PERFORMANCE_ENTRY_TYPE_MEASURE: 2,
  NODE_PERFORMANCE_ENTRY_TYPE_GC: 3,
  NODE_PERFORMANCE_ENTRY_TYPE_FUNCTION: 4,
  NODE_PERFORMANCE_ENTRY_TYPE_HTTP2: 5,
  NODE_PERFORMANCE_ENTRY_TYPE_HTTP: 6,
  NODE_PERFORMANCE_ENTRY_TYPE_DNS: 7,
  NODE_PERFORMANCE_ENTRY_TYPE_NET: 8,
  NODE_PERFORMANCE_GC_MAJOR: 4,
  NODE_PERFORMANCE_GC_MINOR: 1,
  NODE_PERFORMANCE_GC_INCREMENTAL: 8,
  NODE_PERFORMANCE_GC_WEAKCB: 16,
  NODE_PERFORMANCE_GC_FLAGS_NO: 0,
  NODE_PERFORMANCE_GC_FLAGS_CONSTRUCT_RETAINED: 2,
  NODE_PERFORMANCE_GC_FLAGS_FORCED: 4,
  NODE_PERFORMANCE_GC_FLAGS_SYNCHRONOUS_PHANTOM_PROCESSING: 8,
  NODE_PERFORMANCE_GC_FLAGS_ALL_AVAILABLE_GARBAGE: 16,
  NODE_PERFORMANCE_GC_FLAGS_ALL_EXTERNAL_MEMORY: 32,
  NODE_PERFORMANCE_GC_FLAGS_SCHEDULE_IDLE: 64,
};

// Entry types Node.js's PerformanceObserver supports beyond the web spec's
// "mark"/"measure". The web layer's PerformanceObserver filters these out via
// supportedEntryTypes, so this subclass tracks them in a parallel registry.
const NODE_ENTRY_TYPES = [
  "dns",
  "function",
  "gc",
  "http",
  "http2",
  "net",
  "quic",
  "resource",
];

const nodeObservers = [];
const _nodeTypes = Symbol("[[nodeTypes]]");
const _nodeBuffer = Symbol("[[nodeBuffer]]");
const _nodeScheduled = Symbol("[[nodeScheduled]]");
const _nodeCallback = Symbol("[[nodeCallback]]");

function createNodeEntryList(entries) {
  return {
    getEntries() {
      return ArrayPrototypeSlice(entries);
    },
    getEntriesByType(type) {
      return ArrayPrototypeFilter(entries, (e) => e.entryType === type);
    },
    getEntriesByName(name, type) {
      return ArrayPrototypeFilter(
        entries,
        (e) => e.name === name && (type === undefined || e.entryType === type),
      );
    },
  };
}

// Node-compatible PerformanceObserver that throws proper Node.js errors
class PerformanceObserver extends WebPerformanceObserver {
  [_nodeTypes] = [];
  [_nodeBuffer] = [];
  [_nodeScheduled] = false;
  [_nodeCallback] = null;

  constructor(callback) {
    if (typeof callback !== "function") {
      throw new ERR_INVALID_ARG_TYPE("callback", "Function", callback);
    }
    super(callback);
    this[_nodeCallback] = callback;
  }

  static get supportedEntryTypes() {
    return [
      ...new SafeArrayIterator(WebPerformanceObserver.supportedEntryTypes),
      ...new SafeArrayIterator(NODE_ENTRY_TYPES),
    ];
  }

  observe(options) {
    if (typeof options !== "object" || options === null) {
      throw new ERR_INVALID_ARG_TYPE("options", "Object", options);
    }
    if (
      options.entryTypes !== undefined && !ArrayIsArray(options.entryTypes)
    ) {
      throw new ERR_INVALID_ARG_TYPE(
        "options.entryTypes",
        "string[]",
        options.entryTypes,
      );
    }

    const requestedTypes = options.entryTypes !== undefined
      ? options.entryTypes
      : (options.type !== undefined ? [options.type] : []);

    const webTypes = ArrayPrototypeFilter(
      requestedTypes,
      (t) => !ArrayPrototypeIncludes(NODE_ENTRY_TYPES, t),
    );
    const nodeTypes = ArrayPrototypeFilter(
      requestedTypes,
      (t) => ArrayPrototypeIncludes(NODE_ENTRY_TYPES, t),
    );

    if (webTypes.length > 0) {
      if (options.entryTypes !== undefined) {
        super.observe({ entryTypes: webTypes, buffered: options.buffered });
      } else if (webTypes.length === 1) {
        super.observe({ type: webTypes[0], buffered: options.buffered });
      }
    }

    if (nodeTypes.length > 0) {
      this[_nodeTypes] = nodeTypes;
      this[_nodeBuffer] = [];
      if (!ArrayPrototypeIncludes(nodeObservers, this)) {
        ArrayPrototypePush(nodeObservers, this);
      }
    }
  }

  disconnect() {
    super.disconnect();
    const idx = ArrayPrototypeIndexOf(nodeObservers, this);
    if (idx !== -1) ArrayPrototypeSplice(nodeObservers, idx, 1);
    this[_nodeTypes] = [];
    this[_nodeBuffer] = [];
  }
}

function enqueueNodePerformanceEntry(entry) {
  for (let i = 0; i < nodeObservers.length; i++) {
    const obs = nodeObservers[i];
    if (!ArrayPrototypeIncludes(obs[_nodeTypes], entry.entryType)) continue;
    ArrayPrototypePush(obs[_nodeBuffer], entry);
    if (obs[_nodeScheduled]) continue;
    obs[_nodeScheduled] = true;
    queueMicrotask(() => {
      obs[_nodeScheduled] = false;
      const entries = obs[_nodeBuffer];
      obs[_nodeBuffer] = [];
      if (entries.length === 0) return;
      const list = createNodeEntryList(entries);
      try {
        obs[_nodeCallback](list, obs);
      } catch (_e) {
        // Match web observer: callback errors should not crash dispatch.
      }
    });
  }
}

function hasNodeObserverForType(entryType) {
  for (let i = 0; i < nodeObservers.length; i++) {
    if (ArrayPrototypeIncludes(nodeObservers[i][_nodeTypes], entryType)) {
      return true;
    }
  }
  return false;
}

// ---------------------------------------------------------------------------
// PerformanceNodeEntry & PerformanceResourceTiming
// ---------------------------------------------------------------------------

const kEntryName = Symbol("PerformanceNodeEntry.name");
const kEntryType = Symbol("PerformanceNodeEntry.entryType");
const kEntryStartTime = Symbol("PerformanceNodeEntry.startTime");
const kEntryDuration = Symbol("PerformanceNodeEntry.duration");
const kEntryDetail = Symbol("PerformanceNodeEntry.detail");

class PerformanceNodeEntry {
  constructor(name, entryType, startTime, duration, detail) {
    this[kEntryName] = name;
    this[kEntryType] = entryType;
    this[kEntryStartTime] = startTime;
    this[kEntryDuration] = duration;
    this[kEntryDetail] = detail;
  }

  get name() {
    return this[kEntryName];
  }
  get entryType() {
    return this[kEntryType];
  }
  get startTime() {
    return this[kEntryStartTime];
  }
  get duration() {
    return this[kEntryDuration];
  }
  get detail() {
    return this[kEntryDetail];
  }

  toJSON() {
    return {
      name: this[kEntryName],
      entryType: this[kEntryType],
      startTime: this[kEntryStartTime],
      duration: this[kEntryDuration],
      detail: this[kEntryDetail],
    };
  }
}
ObjectSetPrototypeOf(
  PerformanceNodeEntry.prototype,
  PerformanceEntry.prototype,
);

const kRtTimingInfo = Symbol("kRtTimingInfo");
const kRtRequestedUrl = Symbol("kRtRequestedUrl");
const kRtInitiatorType = Symbol("kRtInitiatorType");
const kRtCacheMode = Symbol("kRtCacheMode");
const kRtBodyInfo = Symbol("kRtBodyInfo");
const kRtResponseStatus = Symbol("kRtResponseStatus");
const kRtDeliveryType = Symbol("kRtDeliveryType");
const kSkipThrow = Symbol("kSkipThrow");

function assertResourceTiming(obj) {
  if (obj == null || obj[kRtTimingInfo] === undefined) {
    throw new ERR_INVALID_THIS("PerformanceResourceTiming");
  }
}

class PerformanceResourceTiming {
  constructor(skipThrow = undefined) {
    if (skipThrow !== kSkipThrow) {
      throw new ERR_ILLEGAL_CONSTRUCTOR();
    }
  }

  get name() {
    assertResourceTiming(this);
    return this[kRtRequestedUrl];
  }
  get entryType() {
    assertResourceTiming(this);
    return "resource";
  }
  get startTime() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].startTime;
  }
  get duration() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].endTime - this[kRtTimingInfo].startTime;
  }
  get initiatorType() {
    assertResourceTiming(this);
    return this[kRtInitiatorType];
  }
  get workerStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalServiceWorkerStartTime;
  }
  get redirectStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].redirectStartTime;
  }
  get redirectEnd() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].redirectEndTime;
  }
  get fetchStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].postRedirectStartTime;
  }
  get domainLookupStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalConnectionTimingInfo?.domainLookupStartTime;
  }
  get domainLookupEnd() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalConnectionTimingInfo?.domainLookupEndTime;
  }
  get connectStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalConnectionTimingInfo?.connectionStartTime;
  }
  get connectEnd() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalConnectionTimingInfo?.connectionEndTime;
  }
  get secureConnectionStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalConnectionTimingInfo
      ?.secureConnectionStartTime;
  }
  get nextHopProtocol() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalConnectionTimingInfo
      ?.ALPNNegotiatedProtocol;
  }
  get requestStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalNetworkRequestStartTime;
  }
  get finalResponseHeadersStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].finalNetworkResponseStartTime;
  }
  get firstInterimResponseStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].firstInterimNetworkResponseStartTime ?? 0;
  }
  get responseStart() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].firstInterimNetworkResponseStartTime ||
      this[kRtTimingInfo].finalNetworkResponseStartTime;
  }
  get responseEnd() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].endTime;
  }
  get encodedBodySize() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].encodedBodySize;
  }
  get decodedBodySize() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].decodedBodySize;
  }
  get transferSize() {
    assertResourceTiming(this);
    if (this[kRtCacheMode] === "local") return 0;
    if (this[kRtCacheMode] === "validated") return 300;
    return this[kRtTimingInfo].encodedBodySize + 300;
  }
  get deliveryType() {
    assertResourceTiming(this);
    return this[kRtDeliveryType];
  }
  get responseStatus() {
    assertResourceTiming(this);
    return this[kRtResponseStatus];
  }
  get renderBlockingStatus() {
    assertResourceTiming(this);
    return this[kRtTimingInfo].renderBlocking === true
      ? "blocking"
      : "non-blocking";
  }
  get contentType() {
    assertResourceTiming(this);
    return this[kRtBodyInfo]?.contentType ?? "";
  }
  get contentEncoding() {
    assertResourceTiming(this);
    return this[kRtBodyInfo]?.contentEncoding ?? "";
  }

  toJSON() {
    assertResourceTiming(this);
    return {
      name: this.name,
      entryType: this.entryType,
      startTime: this.startTime,
      duration: this.duration,
      initiatorType: this[kRtInitiatorType],
      nextHopProtocol: this.nextHopProtocol,
      workerStart: this.workerStart,
      redirectStart: this.redirectStart,
      redirectEnd: this.redirectEnd,
      fetchStart: this.fetchStart,
      domainLookupStart: this.domainLookupStart,
      domainLookupEnd: this.domainLookupEnd,
      connectStart: this.connectStart,
      connectEnd: this.connectEnd,
      secureConnectionStart: this.secureConnectionStart,
      requestStart: this.requestStart,
      finalResponseHeadersStart: this.finalResponseHeadersStart,
      firstInterimResponseStart: this.firstInterimResponseStart,
      responseStart: this.responseStart,
      responseEnd: this.responseEnd,
      transferSize: this.transferSize,
      encodedBodySize: this.encodedBodySize,
      decodedBodySize: this.decodedBodySize,
      deliveryType: this.deliveryType,
      responseStatus: this.responseStatus,
      renderBlockingStatus: this.renderBlockingStatus,
      contentType: this.contentType,
      contentEncoding: this.contentEncoding,
    };
  }

  [customInspectSymbol](depth, options) {
    if (depth < 0) return this;
    const opts = {
      ...options,
      depth: options.depth == null ? null : options.depth - 1,
    };
    // deno-lint-ignore deno-internal/prefer-primordials
    return `PerformanceResourceTiming ${inspect(this.toJSON(), opts)}`;
  }
}

ObjectSetPrototypeOf(
  PerformanceResourceTiming.prototype,
  PerformanceEntry.prototype,
);

ObjectDefineProperties(PerformanceResourceTiming.prototype, {
  name: kEnumerableProperty,
  entryType: kEnumerableProperty,
  startTime: kEnumerableProperty,
  duration: kEnumerableProperty,
  initiatorType: kEnumerableProperty,
  nextHopProtocol: kEnumerableProperty,
  workerStart: kEnumerableProperty,
  redirectStart: kEnumerableProperty,
  redirectEnd: kEnumerableProperty,
  fetchStart: kEnumerableProperty,
  domainLookupStart: kEnumerableProperty,
  domainLookupEnd: kEnumerableProperty,
  connectStart: kEnumerableProperty,
  connectEnd: kEnumerableProperty,
  secureConnectionStart: kEnumerableProperty,
  requestStart: kEnumerableProperty,
  finalResponseHeadersStart: kEnumerableProperty,
  firstInterimResponseStart: kEnumerableProperty,
  responseStart: kEnumerableProperty,
  responseEnd: kEnumerableProperty,
  transferSize: kEnumerableProperty,
  encodedBodySize: kEnumerableProperty,
  decodedBodySize: kEnumerableProperty,
  deliveryType: kEnumerableProperty,
  responseStatus: kEnumerableProperty,
  renderBlockingStatus: kEnumerableProperty,
  contentType: kEnumerableProperty,
  contentEncoding: kEnumerableProperty,
  toJSON: kEnumerableProperty,
  [SymbolToStringTag]: {
    __proto__: null,
    configurable: true,
    enumerable: false,
    writable: false,
    value: "PerformanceResourceTiming",
  },
  // PerformanceEntry.prototype defines Deno.privateCustomInspect, which
  // shadows nodejs.util.inspect.custom. Setting it to undefined cancels the
  // shadowing so util.inspect() invokes our customInspectSymbol method.
  [SymbolFor("Deno.privateCustomInspect")]: {
    __proto__: null,
    value: undefined,
    writable: true,
    enumerable: false,
    configurable: true,
  },
});

let resourceTimingBuffer = [];
let resourceTimingSecondaryBuffer = [];
let resourceTimingBufferSizeLimit = 250;
let resourceTimingBufferFullPending = false;

function dispatchResourceTimingBufferFull() {
  const ev = new Event("resourcetimingbufferfull");
  setIsTrusted(ev, true);
  performance.dispatchEvent(ev);
}

function bufferResourceTiming(entry) {
  if (
    resourceTimingBuffer.length < resourceTimingBufferSizeLimit &&
    !resourceTimingBufferFullPending
  ) {
    ArrayPrototypePush(resourceTimingBuffer, entry);
    return;
  }

  if (!resourceTimingBufferFullPending) {
    resourceTimingBufferFullPending = true;
    const { setImmediate } = core.loadExtScript("ext:deno_node/timers.ts");
    setImmediate(() => {
      while (resourceTimingSecondaryBuffer.length > 0) {
        const excessNumberBefore = resourceTimingSecondaryBuffer.length;
        dispatchResourceTimingBufferFull();

        const numbersToPreserve = MathMax(
          MathMin(
            resourceTimingBufferSizeLimit - resourceTimingBuffer.length,
            resourceTimingSecondaryBuffer.length,
          ),
          0,
        );
        const excessNumberAfter = resourceTimingSecondaryBuffer.length -
          numbersToPreserve;
        for (let idx = 0; idx < numbersToPreserve; idx++) {
          ArrayPrototypePush(
            resourceTimingBuffer,
            resourceTimingSecondaryBuffer[idx],
          );
        }
        if (excessNumberBefore <= excessNumberAfter) {
          resourceTimingSecondaryBuffer = [];
        } else {
          resourceTimingSecondaryBuffer = ArrayPrototypeSlice(
            resourceTimingSecondaryBuffer,
            numbersToPreserve,
          );
        }
      }
      resourceTimingBufferFullPending = false;
    });
  }

  ArrayPrototypePush(resourceTimingSecondaryBuffer, entry);
}

function markResourceTiming(
  timingInfo,
  requestedUrl,
  initiatorType,
  _global,
  cacheMode = "",
  bodyInfo,
  responseStatus,
  deliveryType = "",
) {
  const entry = new PerformanceResourceTiming(kSkipThrow);
  entry[kRtTimingInfo] = timingInfo;
  entry[kRtRequestedUrl] = requestedUrl;
  entry[kRtInitiatorType] = initiatorType;
  entry[kRtCacheMode] = cacheMode;
  entry[kRtBodyInfo] = bodyInfo;
  entry[kRtResponseStatus] = responseStatus;
  entry[kRtDeliveryType] = deliveryType;

  enqueueNodePerformanceEntry(entry);
  bufferResourceTiming(entry);
  return entry;
}

// ---------------------------------------------------------------------------
// eventLoopUtilization & PerformanceNodeTiming
// ---------------------------------------------------------------------------

const eventLoopUtilization = (util1, util2) => {
  // TODO(@marvinhagemeister): Return actual non-stubbed values
  if (util2) {
    return {
      idle: util1.idle - util2.idle,
      active: util1.active - util2.active,
      utilization: 0,
    };
  }
  return { idle: 0, active: 0, utilization: 0 };
};

performance.eventLoopUtilization = eventLoopUtilization;

let nodeMilestones = null;
function getNodeMilestones() {
  if (nodeMilestones === null) {
    const ago = new Float64Array(3);
    op_node_perf_milestones_ago(ago);
    const now = performance.now();
    let nodeStart = now - ago[0];
    let v8Start = now - ago[1];
    let environment = now - ago[2];
    // Deno's performance.timeOrigin is initialized after process/V8 start,
    // which can yield negative offsets; rebase into (0, now) while preserving
    // strict ordering 0 < nodeStart < v8Start < environment < bootstrapComplete.
    if (!(nodeStart > 0)) {
      const base = MathMax(now * 0.01, 1e-4);
      const rawV8Gap = NumberIsFinite(ago[0] - ago[1]) && ago[0] > ago[1]
        ? ago[0] - ago[1]
        : 0;
      const rawEnvGap = NumberIsFinite(ago[1] - ago[2]) && ago[1] > ago[2]
        ? ago[1] - ago[2]
        : 0;
      const totalSpan = rawV8Gap + rawEnvGap;
      const budget = MathMax(now * 0.25, base * 4);
      const scale = totalSpan > budget && totalSpan > 0
        ? budget / totalSpan
        : 1;
      nodeStart = base;
      v8Start = nodeStart + MathMax(rawV8Gap * scale, base * 0.5);
      environment = v8Start + MathMax(rawEnvGap * scale, base * 0.5);
    }
    nodeMilestones = [nodeStart, v8Start, environment];
  }
  return nodeMilestones;
}

function nodeTimingMark(name) {
  const val = internals.__nodeTimingMarks?.[name];
  if (name === "bootstrapComplete") {
    const env = getNodeMilestones()[2];
    if (typeof val === "number" && val > env) {
      return val;
    }
    return env + 1e-4;
  }
  return val ?? -1;
}

const uvLoopCount = 0;

class PerformanceNodeTiming {
  constructor() {
    ObjectDefineProperties(this, {
      name: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        value: "node",
      },
      entryType: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        value: "node",
      },
      startTime: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        value: 0,
      },
      duration: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => performance.now(),
      },
      nodeStart: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => getNodeMilestones()[0],
      },
      v8Start: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => getNodeMilestones()[1],
      },
      environment: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => getNodeMilestones()[2],
      },
      bootstrapComplete: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => nodeTimingMark("bootstrapComplete"),
      },
      loopStart: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => nodeTimingMark("loopStart"),
      },
      loopExit: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => nodeTimingMark("loopExit"),
      },
      idleTime: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => 0,
      },
      uvMetricsInfo: {
        __proto__: null,
        enumerable: true,
        configurable: true,
        get: () => ({
          loopCount: uvLoopCount,
          events: 0,
          eventsWaiting: 0,
        }),
      },
      uvMetricsInfoBigInt: {
        __proto__: null,
        enumerable: false,
        configurable: true,
        get: () => ({
          loopCount: BigInt(uvLoopCount),
          events: 0n,
          eventsWaiting: 0n,
        }),
      },
    });
  }

  [customInspectSymbol](depth, options) {
    if (depth < 0) return this;
    const opts = {
      ...options,
      depth: options.depth == null ? null : options.depth - 1,
    };
    // deno-lint-ignore deno-internal/prefer-primordials
    return `PerformanceNodeTiming ${inspect(this.toJSON(), opts)}`;
  }

  toJSON() {
    return {
      name: "node",
      entryType: "node",
      startTime: this.startTime,
      duration: this.duration,
      nodeStart: this.nodeStart,
      v8Start: this.v8Start,
      bootstrapComplete: this.bootstrapComplete,
      environment: this.environment,
      loopStart: this.loopStart,
      loopExit: this.loopExit,
      idleTime: this.idleTime,
    };
  }
}
ObjectSetPrototypeOf(
  PerformanceNodeTiming.prototype,
  PerformanceEntry.prototype,
);

performance.nodeTiming = new PerformanceNodeTiming();

// ---------------------------------------------------------------------------
// Augment global performance with Node.js resource timing, timeline sorting,
// milestone resolution in measure(), and toJSON().
// ---------------------------------------------------------------------------

const webGetEntries = performance.getEntries;
const webGetEntriesByType = performance.getEntriesByType;
const webGetEntriesByName = performance.getEntriesByName;
const webClearResourceTimings = performance.clearResourceTimings;
const webMark = performance.mark;
const webMeasure = performance.measure;

const NODE_TIMING_MILESTONES = [
  "nodeStart",
  "v8Start",
  "environment",
  "bootstrapComplete",
  "loopStart",
  "loopExit",
];

function resolveMilestone(val) {
  if (
    typeof val === "string" &&
    ArrayPrototypeIncludes(NODE_TIMING_MILESTONES, val)
  ) {
    return performance.nodeTiming[val];
  }
  return val;
}

function comparePerformanceEntries(a, b) {
  if (a.startTime < b.startTime) return -1;
  if (a.startTime > b.startTime) return 1;
  return 0;
}

performance.markResourceTiming = markResourceTiming;

performance.clearResourceTimings = function clearResourceTimings(
  name = undefined,
) {
  if (name === undefined) {
    resourceTimingBuffer = [];
  } else {
    const str = `${name}`;
    resourceTimingBuffer = ArrayPrototypeFilter(
      resourceTimingBuffer,
      (e) => e.name !== str,
    );
  }
  return ReflectApply(webClearResourceTimings, this, []);
};

performance.setResourceTimingBufferSize = function setResourceTimingBufferSize(
  maxSize,
) {
  if (arguments.length === 0) {
    throw new ERR_MISSING_ARGS("maxSize");
  }
  if (typeof maxSize === "bigint") {
    const err = new ERR_INVALID_ARG_TYPE("maxSize", "number", maxSize);
    err.message = "maxSize is a BigInt and cannot be converted to a number.";
    throw err;
  }
  if (typeof maxSize === "symbol") {
    const err = new ERR_INVALID_ARG_TYPE("maxSize", "number", maxSize);
    err.message = "maxSize is a Symbol and cannot be converted to a number.";
    throw err;
  }
  const n = Number(maxSize);
  if (!NumberIsFinite(n) || n === 0) {
    resourceTimingBufferSizeLimit = 0;
  } else {
    resourceTimingBufferSizeLimit = MathTrunc(n) >>> 0;
  }
};

performance.getEntries = function getEntries() {
  const entries = [
    ...new SafeArrayIterator(ReflectApply(webGetEntries, this, [])),
    ...new SafeArrayIterator(resourceTimingBuffer),
  ];
  return ArrayPrototypeSort(entries, comparePerformanceEntries);
};

performance.getEntriesByType = function getEntriesByType(type) {
  if (arguments.length === 0) {
    throw new ERR_MISSING_ARGS("type");
  }
  const t = `${type}`;
  if (t === "resource") {
    return ArrayPrototypeSort(
      ArrayPrototypeSlice(resourceTimingBuffer),
      comparePerformanceEntries,
    );
  }
  const entries = ReflectApply(webGetEntriesByType, this, [t]);
  return ArrayPrototypeSort(entries, comparePerformanceEntries);
};

performance.getEntriesByName = function getEntriesByName(
  name,
  type = undefined,
) {
  if (arguments.length === 0) {
    throw new ERR_MISSING_ARGS("name");
  }
  const n = `${name}`;
  const t = type === undefined ? undefined : `${type}`;
  if (t === "resource") {
    const filtered = ArrayPrototypeFilter(
      resourceTimingBuffer,
      (e) => e.name === n,
    );
    return ArrayPrototypeSort(filtered, comparePerformanceEntries);
  }
  const webRes = t === undefined
    ? ReflectApply(webGetEntriesByName, this, [n])
    : ReflectApply(webGetEntriesByName, this, [n, t]);
  if (t === undefined && resourceTimingBuffer.length > 0) {
    const resFiltered = ArrayPrototypeFilter(
      resourceTimingBuffer,
      (e) => e.name === n,
    );
    const merged = [
      ...new SafeArrayIterator(webRes),
      ...new SafeArrayIterator(resFiltered),
    ];
    return ArrayPrototypeSort(merged, comparePerformanceEntries);
  }
  return ArrayPrototypeSort(webRes, comparePerformanceEntries);
};

performance.mark = function mark(_name, options = undefined) {
  if (arguments.length === 0) {
    throw new ERR_MISSING_ARGS("name");
  }
  if (options !== undefined && options !== null) {
    if (
      options.startTime !== undefined && typeof options.startTime !== "number"
    ) {
      throw new ERR_INVALID_ARG_TYPE(
        "options.startTime",
        "number",
        options.startTime,
      );
    }
  }
  return ReflectApply(webMark, this, arguments);
};

performance.measure = function measure(
  name,
  startOrOptions = undefined,
  endMark = undefined,
) {
  if (arguments.length === 0) {
    throw new ERR_MISSING_ARGS("name");
  }
  let arg2 = startOrOptions;
  let arg3 = endMark;
  let resolvedPositional = false;
  if (typeof arg2 === "string") {
    const resolved = resolveMilestone(arg2);
    if (resolved !== arg2) {
      arg2 = resolved;
      resolvedPositional = true;
    }
  } else if (typeof arg2 === "object" && arg2 !== null) {
    const hasStart = arg2.start !== undefined;
    const hasEnd = arg2.end !== undefined;
    if (
      (hasStart && typeof arg2.start === "string") ||
      (hasEnd && typeof arg2.end === "string")
    ) {
      arg2 = { ...arg2 };
      if (hasStart) arg2.start = resolveMilestone(arg2.start);
      if (hasEnd) arg2.end = resolveMilestone(arg2.end);
    }
  }
  if (typeof arg3 === "string") {
    const resolved = resolveMilestone(arg3);
    if (resolved !== arg3) {
      arg3 = resolved;
      resolvedPositional = true;
    }
  }
  if (resolvedPositional) {
    const opts = { __proto__: null };
    if (arg2 !== undefined) opts.start = arg2;
    if (arg3 !== undefined) opts.end = arg3;
    return ReflectApply(webMeasure, this, [name, opts]);
  }
  if (arg3 !== undefined) {
    return ReflectApply(webMeasure, this, [name, arg2, arg3]);
  }
  if (arg2 !== undefined) {
    return ReflectApply(webMeasure, this, [name, arg2]);
  }
  return ReflectApply(webMeasure, this, [name]);
};

performance.toJSON = function toJSON() {
  return {
    nodeTiming: this.nodeTiming,
    timeOrigin: this.timeOrigin,
    eventLoopUtilization: this.eventLoopUtilization(),
  };
};

// ---------------------------------------------------------------------------
// timerify
// ---------------------------------------------------------------------------

function processTimerifyComplete(name, start, args, histogram) {
  const duration = performance.now() - start;
  if (histogram !== undefined) {
    histogram.record(MathMax(1, MathCeil(duration * 1e6)));
  }
  const entry = new PerformanceNodeEntry(
    name,
    "function",
    start,
    duration,
    args,
  );
  for (let i = 0; i < args.length; i++) {
    entry[i] = args[i];
  }
  enqueueNodePerformanceEntry(entry);
}

const timerify = (fn, options = kEmptyObject) => {
  validateFunction(fn, "fn");
  validateObject(options, "options");

  const histogram = options.histogram;
  if (
    histogram !== undefined &&
    (!ObjectPrototypeIsPrototypeOf(RecordableHistogram.prototype, histogram))
  ) {
    throw new ERR_INVALID_ARG_TYPE(
      "options.histogram",
      "RecordableHistogram",
      histogram,
    );
  }

  function timerified(...args) {
    const isConstructorCall = new.target !== undefined;
    const start = performance.now();
    const result = isConstructorCall
      ? ReflectConstruct(fn, args, fn)
      : FunctionPrototypeApply(fn, this, args);
    if (
      !isConstructorCall &&
      result !== null &&
      (typeof result === "object" || typeof result === "function") &&
      typeof result.finally === "function"
    ) {
      // `result` may be an arbitrary user thenable, not necessarily a native Promise.
      // deno-lint-ignore deno-internal/prefer-primordials
      return result.finally(
        FunctionPrototypeBind(
          processTimerifyComplete,
          result,
          fn.name,
          start,
          args,
          histogram,
        ),
      );
    }
    processTimerifyComplete(fn.name, start, args, histogram);
    return result;
  }

  ObjectDefineProperties(timerified, {
    length: {
      __proto__: null,
      configurable: false,
      enumerable: true,
      value: fn.length,
    },
    name: {
      __proto__: null,
      configurable: false,
      enumerable: true,
      value: `timerified ${fn.name}`,
    },
  });

  return timerified;
};

performance.timerify = timerify;

// ---------------------------------------------------------------------------
// Histogram / RecordableHistogram / EventLoopDelayHistogram / SlidingWindowHistogram
// ---------------------------------------------------------------------------

const NUMBER_MAX_SAFE_INTEGER = NumberMAX_SAFE_INTEGER;
const EMPTY_HISTOGRAM_MIN = 9223372036854776000;
const EMPTY_HISTOGRAM_MIN_BIGINT = 9223372036854775807n;
const BIGINT_MAX = 0x7FFFFFFFFFFFFFFFn;
const kMaxSlidingWindowHistogramChunks = 1024;
const kMaxChunkDuration = 18_446_744_073_709;
const kQrdeDequantizationModes = ["none", "hdr", "all"];

const _handle = Symbol("[[handle]]");
const _isEld = Symbol("[[isEld]]");
const _recordable = Symbol("[[recordable]]");
const _cloneId = Symbol("[[cloneId]]");
const _slidingState = Symbol("[[slidingState]]");
const _samplePerIteration = Symbol("[[samplePerIteration]]");
const _sampleImmediate = Symbol("[[sampleImmediate]]");
const _sampleEnabled = Symbol("[[sampleEnabled]]");

let nextHistogramCloneId = 1;
const histogramCloneRegistry = new SafeMap();

function getHistogramCloneId(histogram) {
  if (histogram[_cloneId] === undefined) {
    histogram[_cloneId] = nextHistogramCloneId++;
  }
  MapPrototypeSet(
    histogramCloneRegistry,
    histogram[_cloneId],
    histogram[_handle],
  );
  return histogram[_cloneId];
}

function isHistogram(obj) {
  return obj != null && obj[_handle] !== undefined;
}

function assertHistogram(obj) {
  if (!isHistogram(obj)) {
    throw new ERR_INVALID_THIS("Histogram");
  }
}

function rethrowNativeError(err, argName = "options", argValue = undefined) {
  const msg = typeof err?.message === "string" ? err.message : String(err);
  if (StringPrototypeStartsWith(msg, "ERR_INVALID_STATE: ")) {
    throw new ERR_INVALID_STATE(StringPrototypeSlice(msg, 19));
  }
  if (StringPrototypeStartsWith(msg, "ERR_INVALID_ARG_VALUE: ")) {
    throw new ERR_INVALID_ARG_VALUE(
      argName,
      argValue,
      StringPrototypeSlice(msg, 23),
    );
  }
  throw err;
}

function toBaseHandle(hist) {
  if (hist[_isEld]) {
    return hist[_handle].snapshot();
  }
  return hist[_handle];
}

function validateHistogramBounds(lowest, highest, figures) {
  if (typeof lowest !== "bigint") {
    validateInteger(lowest, "options.lowest", 1, NUMBER_MAX_SAFE_INTEGER);
  } else if (lowest < 1n || lowest > BIGINT_MAX) {
    throw new ERR_OUT_OF_RANGE(
      "options.lowest",
      `>= 1n && <= ${BIGINT_MAX}n`,
      lowest,
    );
  }
  if (typeof highest !== "bigint") {
    validateInteger(highest, "options.highest", 1, NUMBER_MAX_SAFE_INTEGER);
  } else if (highest < 1n || highest > BIGINT_MAX) {
    throw new ERR_OUT_OF_RANGE(
      "options.highest",
      `>= 1n && <= ${BIGINT_MAX}n`,
      highest,
    );
  }
  const loBig = typeof lowest === "bigint" ? lowest : BigInt(lowest);
  const hiBig = typeof highest === "bigint" ? highest : BigInt(highest);
  const minHi = 2n * loBig;
  if (hiBig < minHi) {
    throw new ERR_OUT_OF_RANGE(
      "options.highest",
      `>= 2 * options.lowest (${minHi}n)`,
      highest,
    );
  }
  validateInteger(figures, "options.figures", 1, 5);
  return { loBig, hiBig };
}

class Histogram {
  constructor(handle) {
    if (handle === undefined) {
      throw new ERR_ILLEGAL_CONSTRUCTOR();
    }
    this[_handle] = handle;
  }

  get count() {
    assertHistogram(this);
    return this[_handle]?.count;
  }
  get countBigInt() {
    assertHistogram(this);
    return this[_handle]?.countBigInt;
  }
  get min() {
    assertHistogram(this);
    const h = this[_handle];
    if (h == null) return undefined;
    if (h.count === 0) return EMPTY_HISTOGRAM_MIN;
    return h.min;
  }
  get minBigInt() {
    assertHistogram(this);
    const h = this[_handle];
    if (h == null) return undefined;
    if (h.countBigInt === 0n) return EMPTY_HISTOGRAM_MIN_BIGINT;
    return BigInt(h.minBigInt);
  }
  get max() {
    assertHistogram(this);
    return this[_handle]?.max;
  }
  get maxBigInt() {
    assertHistogram(this);
    const h = this[_handle];
    if (h == null) return undefined;
    return BigInt(h.maxBigInt);
  }
  get mean() {
    assertHistogram(this);
    const h = this[_handle];
    if (h == null) return undefined;
    if (h.count === 0) return NaN;
    return h.mean;
  }
  get stddev() {
    assertHistogram(this);
    const h = this[_handle];
    if (h == null) return undefined;
    if (h.count === 0) return NaN;
    return h.stddev;
  }
  get skewness() {
    assertHistogram(this);
    return this[_handle]?.skewness;
  }
  get kurtosis() {
    assertHistogram(this);
    return this[_handle]?.kurtosis;
  }
  get exceeds() {
    assertHistogram(this);
    const h = this[_handle];
    if (h == null) return undefined;
    return h.exceeds ?? 0;
  }
  get exceedsBigInt() {
    assertHistogram(this);
    const h = this[_handle];
    if (h == null) return undefined;
    return BigInt(h.exceedsBigInt ?? 0);
  }
  get resetCount() {
    assertHistogram(this);
    return this[_handle]?.resetCount;
  }
  get ewmaMean() {
    assertHistogram(this);
    return this[_handle]?.ewmaMean;
  }
  get ewmaStddev() {
    assertHistogram(this);
    return this[_handle]?.ewmaStddev;
  }
  get ewmaErrorRate() {
    assertHistogram(this);
    return this[_handle]?.ewmaErrorRate;
  }

  cdf(value) {
    assertHistogram(this);
    validateNumber(value, "value");
    return this[_handle]?.cdf(value);
  }

  ccdf(value) {
    assertHistogram(this);
    validateNumber(value, "value");
    const h = this[_handle];
    if (h == null) return undefined;
    return 1 - h.cdf(value);
  }

  countAt(value) {
    assertHistogram(this);
    validateNumber(value, "value");
    return this[_handle]?.countAt(value);
  }

  burnRate(sloTarget) {
    assertHistogram(this);
    validateNumber(sloTarget, "sloTarget");
    if (NumberIsNaN(sloTarget) || sloTarget <= 0 || sloTarget >= 1) {
      throw new ERR_OUT_OF_RANGE("sloTarget", "> 0 && < 1", sloTarget);
    }
    const h = this[_handle];
    if (h == null) return undefined;
    return h.ewmaErrorRate / (1 - sloTarget);
  }

  meanCI(options = kEmptyObject) {
    assertHistogram(this);
    validateObject(options, "options");
    const { confidence = 0.95 } = options;
    validateNumber(confidence, "options.confidence");
    if (NumberIsNaN(confidence) || confidence <= 0 || confidence >= 1) {
      throw new ERR_OUT_OF_RANGE(
        "options.confidence",
        "> 0 && < 1",
        confidence,
      );
    }
    const h = this[_handle];
    if (h == null) return undefined;
    const res = h.meanCi(confidence);
    return {
      __proto__: null,
      mean: res[0],
      lower: res[1],
      upper: res[2],
    };
  }

  ksTest(other) {
    assertHistogram(this);
    if (!isHistogram(other)) {
      throw new ERR_INVALID_ARG_TYPE("other", "Histogram", other);
    }
    const h = this[_handle];
    if (h == null) return undefined;
    if (this[_isEld]) {
      return toBaseHandle(this).ksTest(toBaseHandle(other));
    }
    if (other[_isEld]) {
      return h.ksTestEld(other[_handle]);
    }
    return h.ksTest(other[_handle]);
  }

  welchTest(other, options = kEmptyObject) {
    assertHistogram(this);
    if (!isHistogram(other)) {
      throw new ERR_INVALID_ARG_TYPE("other", "Histogram", other);
    }
    validateObject(options, "options");
    const { confidence = 0.95 } = options;
    validateNumber(confidence, "options.confidence");
    if (NumberIsNaN(confidence) || confidence <= 0 || confidence >= 1) {
      throw new ERR_OUT_OF_RANGE(
        "options.confidence",
        "> 0 && < 1",
        confidence,
      );
    }
    const h = this[_handle];
    if (h == null) return undefined;
    const res = toBaseHandle(this).welchTest(toBaseHandle(other), confidence);
    return {
      __proto__: null,
      tStatistic: res[0],
      degreesOfFreedom: res[1],
      pValue: res[2],
      confidenceInterval: {
        __proto__: null,
        lower: res[3],
        upper: res[4],
      },
    };
  }

  mannWhitneyTest(other) {
    assertHistogram(this);
    if (!isHistogram(other)) {
      throw new ERR_INVALID_ARG_TYPE("other", "Histogram", other);
    }
    const h = this[_handle];
    if (h == null) return undefined;
    const res = toBaseHandle(this).mannWhitneyTest(toBaseHandle(other));
    return {
      __proto__: null,
      uStatistic: res[0],
      zScore: res[1],
      pValue: res[2],
    };
  }

  cohensD(other) {
    assertHistogram(this);
    if (!isHistogram(other)) {
      throw new ERR_INVALID_ARG_TYPE("other", "Histogram", other);
    }
    const h = this[_handle];
    if (h == null) return undefined;
    return toBaseHandle(this).cohensD(toBaseHandle(other));
  }

  cliffsD(other) {
    assertHistogram(this);
    if (!isHistogram(other)) {
      throw new ERR_INVALID_ARG_TYPE("other", "Histogram", other);
    }
    const h = this[_handle];
    if (h == null) return undefined;
    return toBaseHandle(this).cliffsD(toBaseHandle(other));
  }

  linearBuckets(stepSize) {
    assertHistogram(this);
    validateInteger(stepSize, "stepSize", 1);
    // deno-lint-ignore deno-internal/prefer-primordials
    const map = new Map();
    const h = this[_handle];
    if (h == null) return map;
    const flat = h.linearBuckets(stepSize);
    for (let i = 0; i < flat.length; i += 2) {
      MapPrototypeSet(map, flat[i], flat[i + 1]);
    }
    return map;
  }

  logBuckets(firstBucket, base) {
    assertHistogram(this);
    validateInteger(firstBucket, "firstBucket", 1);
    validateNumber(base, "base");
    if (NumberIsNaN(base) || base <= 1) {
      throw new ERR_OUT_OF_RANGE("base", "> 1", base);
    }
    // deno-lint-ignore deno-internal/prefer-primordials
    const map = new Map();
    const h = this[_handle];
    if (h == null) return map;
    const flat = h.logBuckets(firstBucket, base);
    for (let i = 0; i < flat.length; i += 2) {
      MapPrototypeSet(map, flat[i], flat[i + 1]);
    }
    return map;
  }

  percentile(p) {
    assertHistogram(this);
    validateNumber(p, "percentile");
    if (NumberIsNaN(p) || p <= 0 || p > 100) {
      throw new ERR_OUT_OF_RANGE("percentile", "> 0 && <= 100", p);
    }
    return this[_handle]?.percentile(p);
  }

  percentileBigInt(p) {
    assertHistogram(this);
    validateNumber(p, "percentile");
    if (NumberIsNaN(p) || p <= 0 || p > 100) {
      throw new ERR_OUT_OF_RANGE("percentile", "> 0 && <= 100", p);
    }
    const h = this[_handle];
    if (h == null) return undefined;
    return BigInt(h.percentileBigInt(p));
  }

  percentileCI(percentile, options = kEmptyObject) {
    assertHistogram(this);
    validateNumber(percentile, "percentile");
    if (NumberIsNaN(percentile) || percentile <= 0 || percentile > 100) {
      throw new ERR_OUT_OF_RANGE("percentile", "> 0 && <= 100", percentile);
    }
    validateObject(options, "options");
    const { confidence = 0.95 } = options;
    validateNumber(confidence, "options.confidence");
    if (NumberIsNaN(confidence) || confidence <= 0 || confidence >= 1) {
      throw new ERR_OUT_OF_RANGE(
        "options.confidence",
        "> 0 && < 1",
        confidence,
      );
    }
    const h = this[_handle];
    if (h == null) return undefined;
    const res = h.percentileCi(percentile, confidence);
    return {
      __proto__: null,
      value: res[0],
      lower: res[1],
      upper: res[2],
    };
  }

  get percentiles() {
    assertHistogram(this);
    // deno-lint-ignore deno-internal/prefer-primordials
    const out = new Map();
    const h = this[_handle];
    if (h == null) return out;
    const flat = h.percentiles();
    for (let i = 0; i < flat.length; i += 2) {
      MapPrototypeSet(out, flat[i], flat[i + 1]);
    }
    return out;
  }

  get percentilesBigInt() {
    assertHistogram(this);
    // deno-lint-ignore deno-internal/prefer-primordials
    const out = new Map();
    const h = this[_handle];
    if (h == null) return out;
    const flat = h.percentilesBigInt();
    for (let i = 0; i < flat.length; i += 2) {
      MapPrototypeSet(out, flat[i], BigInt(flat[i + 1]));
    }
    return out;
  }

  percentilesAt(percentiles) {
    assertHistogram(this);
    validateArray(percentiles, "percentiles");
    for (let i = 0; i < percentiles.length; i++) {
      validateNumber(percentiles[i], `percentiles[${i}]`);
      if (
        NumberIsNaN(percentiles[i]) ||
        percentiles[i] <= 0 ||
        percentiles[i] > 100
      ) {
        throw new ERR_OUT_OF_RANGE(
          `percentiles[${i}]`,
          "> 0 && <= 100",
          percentiles[i],
        );
      }
    }
    const sorted = ArrayPrototypeSort(
      ArrayPrototypeSlice(percentiles),
      (a, b) => a - b,
    );
    const input = new Float64Array(sorted);
    // deno-lint-ignore deno-internal/prefer-primordials
    const map = new Map();
    const h = this[_handle];
    if (h == null) return map;
    const vals = h.percentilesAt(input);
    for (let i = 0; i < sorted.length; i++) {
      MapPrototypeSet(map, sorted[i], vals[i]);
    }
    return map;
  }

  qrde(options = kEmptyObject) {
    assertHistogram(this);
    validateObject(options, "options");
    const {
      bins,
      probabilities,
      dequantize = "hdr",
      cache = false,
    } = options;
    if (bins !== undefined && probabilities !== undefined) {
      throw new ERR_INVALID_ARG_VALUE(
        "options",
        options,
        '"bins" and "probabilities" are mutually exclusive',
      );
    }

    let boundaries;
    if (probabilities === undefined) {
      const binCount = bins ?? 100;
      validateInteger(binCount, "options.bins", 1, 1000);
      boundaries = new Float64Array(binCount + 1);
      for (let i = 0; i <= binCount; i++) {
        boundaries[i] = i / binCount;
      }
    } else {
      validateArray(probabilities, "options.probabilities", 2);
      const length = probabilities.length;
      if (length > 1001) {
        throw new ERR_OUT_OF_RANGE(
          "options.probabilities.length",
          ">= 2 && <= 1001",
          length,
        );
      }
      boundaries = new Float64Array(length);
      let previous = -1;
      for (let i = 0; i < length; i++) {
        const prob = probabilities[i];
        validateNumber(prob, `options.probabilities[${i}]`, 0, 1);
        if (prob <= previous) {
          throw new ERR_INVALID_ARG_VALUE(
            "options.probabilities",
            probabilities,
            "must be strictly increasing",
          );
        }
        boundaries[i] = prob;
        previous = prob;
      }
      if (boundaries[0] !== 0 || boundaries[length - 1] !== 1) {
        throw new ERR_INVALID_ARG_VALUE(
          "options.probabilities",
          probabilities,
          "must start with 0 and end with 1",
        );
      }
    }

    validateOneOf(dequantize, "options.dequantize", kQrdeDequantizationModes);
    validateBoolean(cache, "options.cache");
    let mode = 0;
    if (dequantize === "hdr") mode = 1;
    else if (dequantize === "all") mode = 2;

    const h = this[_handle];
    if (h == null) return undefined;
    // Snapshot synchronously at call time, then run QRDE off-thread so large
    // histograms do not block the event loop (e.g. worker termination).
    const boundariesArr = [];
    for (let i = 0; i < boundaries.length; i++) {
      ArrayPrototypePush(boundariesArr, boundaries[i]);
    }
    const snap = h.prepareQrde(cache);
    return PromisePrototypeThen(
      snap.qrdeCompute(boundariesArr, mode),
      (res) => ({
        __proto__: null,
        probabilities: boundaries,
        quantiles: new Float64Array(res[0]),
        densities: new Float64Array(res[1]),
        count: BigInt(res[2]),
        bucketCount: res[3],
        corrections: res[4],
        dequantize,
      }),
    );
  }

  export() {
    assertHistogram(this);
    return this[_handle]?.exportCbor();
  }

  snapshot() {
    assertHistogram(this);
    return new Histogram(this[_handle].snapshot());
  }

  diff(other) {
    assertHistogram(this);
    if (!isHistogram(other)) {
      throw new ERR_INVALID_ARG_TYPE("other", "Histogram", other);
    }
    try {
      const handle = other[_isEld]
        ? this[_handle].diffEld(other[_handle])
        : this[_handle].diffBase(other[_handle]);
      return new Histogram(handle);
    } catch (err) {
      rethrowNativeError(err, "other", other);
    }
  }

  reset() {
    assertHistogram(this);
    this[_handle]?.reset();
  }

  toJSON() {
    assertHistogram(this);
    return {
      count: this.count,
      min: this.min,
      max: this.max,
      mean: this.mean,
      exceeds: this.exceeds,
      stddev: this.stddev,
      skewness: this.skewness,
      kurtosis: this.kurtosis,
      ewmaMean: this.ewmaMean,
      ewmaStddev: this.ewmaStddev,
      ewmaErrorRate: this.ewmaErrorRate,
      percentiles: ObjectFromEntries(MapPrototypeEntries(this.percentiles)),
    };
  }

  [customInspectSymbol](depth, options) {
    if (depth < 0) {
      return this;
    }
    const opts = {
      ...options,
      depth: options.depth == null ? null : options.depth - 1,
    };
    return `Histogram ${
      inspect({
        min: this.min,
        max: this.max,
        mean: this.mean,
        exceeds: this.exceeds,
        stddev: this.stddev,
        skewness: this.skewness,
        kurtosis: this.kurtosis,
        count: this.count,
        percentiles: this.percentiles,
      }, opts)
    }`;
  }

  [core.hostObjectBrand]() {
    return {
      type: "EventLoopDelayHistogram",
      cbor: this[_handle].exportCbor(),
      exceeds: this.exceedsBigInt,
    };
  }
}

class RecordableHistogram extends Histogram {
  constructor(handle, cloneId) {
    super(handle);
    this[_recordable] = true;
    this[_cloneId] = cloneId;
  }

  record(val) {
    if (this[_recordable] === undefined) {
      throw new ERR_INVALID_THIS("RecordableHistogram");
    }
    if (typeof val === "bigint") {
      if (val < 0n || val > BIGINT_MAX) {
        throw new ERR_OUT_OF_RANGE(
          "val",
          `>= 0n && <= ${BIGINT_MAX}n`,
          val,
        );
      }
      this[_handle].record(val);
      return;
    }
    validateInteger(val, "val", 0);
    this[_handle].record(BigInt(val));
  }

  recordDelta() {
    if (this[_recordable] === undefined) {
      throw new ERR_INVALID_THIS("RecordableHistogram");
    }
    this[_handle].recordDelta();
  }

  recordCorrected(val, expectedInterval) {
    if (this[_recordable] === undefined) {
      throw new ERR_INVALID_THIS("RecordableHistogram");
    }
    if (typeof val === "bigint") {
      if (typeof expectedInterval !== "bigint") {
        throw new ERR_INVALID_ARG_TYPE(
          "expectedInterval",
          "bigint",
          expectedInterval,
        );
      }
      if (val < 0n || val > BIGINT_MAX) {
        throw new ERR_OUT_OF_RANGE("val", `>= 0n && <= ${BIGINT_MAX}n`, val);
      }
      if (expectedInterval < 1n || expectedInterval > BIGINT_MAX) {
        throw new ERR_OUT_OF_RANGE(
          "expectedInterval",
          `>= 1n && <= ${BIGINT_MAX}n`,
          expectedInterval,
        );
      }
      this[_handle].recordCorrected(val, expectedInterval);
      return;
    }
    validateInteger(val, "val", 0);
    validateInteger(expectedInterval, "expectedInterval", 1);
    this[_handle].recordCorrected(BigInt(val), BigInt(expectedInterval));
  }

  add(other) {
    if (this[_recordable] === undefined) {
      throw new ERR_INVALID_THIS("RecordableHistogram");
    }
    if (other == null || other[_recordable] === undefined) {
      throw new ERR_INVALID_ARG_TYPE("other", "RecordableHistogram", other);
    }
    this[_handle].add(other[_handle]);
  }

  subtract(other) {
    if (this[_recordable] === undefined) {
      throw new ERR_INVALID_THIS("RecordableHistogram");
    }
    if (other == null || other[_recordable] === undefined) {
      throw new ERR_INVALID_ARG_TYPE("other", "RecordableHistogram", other);
    }
    this[_handle].subtract(other[_handle]);
  }

  [core.hostObjectBrand]() {
    return {
      type: "RecordableHistogram",
      id: getHistogramCloneId(this),
      cbor: this[_handle].exportCbor(),
      exceeds: this.exceedsBigInt,
    };
  }
}

class EventLoopDelayHistogram extends Histogram {
  constructor(handle, samplePerIteration = false) {
    super(handle);
    this[_isEld] = true;
    this[_samplePerIteration] = samplePerIteration;
    this[_sampleImmediate] = null;
    this[_sampleEnabled] = false;
  }

  enable() {
    if (!this[_isEld]) {
      throw new ERR_INVALID_THIS("ELDHistogram");
    }
    const started = this[_handle].enable();
    if (started && this[_samplePerIteration]) {
      const { setImmediate } = core.loadExtScript("ext:deno_node/timers.ts");
      this[_sampleEnabled] = true;
      const scheduleSample = () => {
        if (!this[_sampleEnabled]) return;
        const imm = setImmediate(() => {
          if (!this[_sampleEnabled]) return;
          this[_handle].recordSample();
          scheduleSample();
        });
        imm.unref();
        this[_sampleImmediate] = imm;
      };
      scheduleSample();
    }
    return started;
  }

  disable() {
    if (!this[_isEld]) {
      throw new ERR_INVALID_THIS("ELDHistogram");
    }
    this[_sampleEnabled] = false;
    if (this[_sampleImmediate] !== null) {
      const { clearImmediate } = core.loadExtScript("ext:deno_node/timers.ts");
      clearImmediate(this[_sampleImmediate]);
      this[_sampleImmediate] = null;
    }
    return this[_handle].disable();
  }

  [SymbolDispose]() {
    this.disable();
  }
}

class SlidingWindowHistogram {
  constructor(state) {
    if (state === undefined) {
      throw new ERR_ILLEGAL_CONSTRUCTOR();
    }
    this[_slidingState] = state;
  }

  record(val) {
    const state = this[_slidingState];
    if (state === undefined) {
      throw new ERR_INVALID_THIS("SlidingWindowHistogram");
    }
    let bigVal;
    if (typeof val === "bigint") {
      if (val < 0n || val > BIGINT_MAX) {
        throw new ERR_OUT_OF_RANGE("val", `>= 0n && <= ${BIGINT_MAX}n`, val);
      }
      bigVal = val;
    } else {
      validateInteger(val, "val", 0);
      bigVal = BigInt(val);
    }
    advanceSlidingWindow(state, true);
    state.chunks[state.head].record(bigVal);
    if (!state.timeBased) {
      state.recordsInChunk++;
    }
  }

  snapshot() {
    const state = this[_slidingState];
    if (state === undefined) {
      throw new ERR_INVALID_THIS("SlidingWindowHistogram");
    }
    advanceSlidingWindow(state, false);
    const merged = new BaseHistogram(
      state.loBig,
      state.hiBig,
      state.figures,
      0,
      0,
    );
    for (let i = 0; i < state.chunks.length; i++) {
      merged.add(state.chunks[i]);
    }
    return new Histogram(merged);
  }

  reset() {
    const state = this[_slidingState];
    if (state === undefined) {
      throw new ERR_INVALID_THIS("SlidingWindowHistogram");
    }
    for (let i = 0; i < state.chunks.length; i++) {
      state.chunks[i].reset();
    }
    state.head = 0;
    state.recordsInChunk = 0;
    state.epochMs = performance.now();
    state.lastGen = 0;
  }
}
markNotSerializable(SlidingWindowHistogram.prototype);

function advanceSlidingWindow(state, isRecord) {
  const n = state.chunks.length;
  if (state.timeBased) {
    const elapsed = MathMax(0, performance.now() - state.epochMs);
    const curGen = MathTrunc(elapsed / state.chunkDurationMs);
    const delta = curGen - state.lastGen;
    if (delta > 0) {
      if (delta >= n) {
        for (let i = 0; i < n; i++) {
          state.chunks[i].reset();
        }
        state.head = curGen % n;
      } else {
        for (let step = 0; step < delta; step++) {
          state.head = (state.head + 1) % n;
          state.chunks[state.head].reset();
        }
      }
      state.lastGen = curGen;
    }
  } else if (isRecord && state.recordsInChunk >= state.recordsPerChunk) {
    state.head = (state.head + 1) % n;
    state.chunks[state.head].reset();
    state.recordsInChunk = 0;
  }
}

function snapshotHistogram(data) {
  if (data && data.cbor) {
    const handle = BaseHistogram.importCbor(data.cbor);
    if (data.exceeds) {
      handle.setExceeds(BigInt(data.exceeds));
    }
    return new Histogram(handle);
  }
  const handle = new BaseHistogram(
    1n,
    BigInt(NUMBER_MAX_SAFE_INTEGER),
    3,
    0,
    0,
  );
  return new Histogram(handle);
}

// Registered eagerly from `02_register_cloneable.js`; impl stays lazy here.
function deserializeRecordableHistogram(data) {
  const handle = MapPrototypeGet(histogramCloneRegistry, data.id);
  if (handle !== undefined) {
    return new RecordableHistogram(handle, data.id);
  }
  if (data && data.cbor) {
    const imported = BaseHistogram.importCbor(data.cbor);
    if (data.exceeds) {
      imported.setExceeds(BigInt(data.exceeds));
    }
    return new RecordableHistogram(imported);
  }
  throw new Error("Unable to deserialize RecordableHistogram");
}

function createHistogram(options = kEmptyObject) {
  validateObject(options, "options");
  const {
    lowest = 1,
    highest = NUMBER_MAX_SAFE_INTEGER,
    figures = 3,
    halfLife = 0,
    threshold = 0,
  } = options;
  const { loBig, hiBig } = validateHistogramBounds(lowest, highest, figures);
  validateNumber(halfLife, "options.halfLife");
  if (NumberIsNaN(halfLife) || halfLife < 0) {
    throw new ERR_OUT_OF_RANGE("options.halfLife", ">= 0", halfLife);
  }
  validateNumber(threshold, "options.threshold");
  if (NumberIsNaN(threshold) || threshold < 0) {
    throw new ERR_OUT_OF_RANGE("options.threshold", ">= 0", threshold);
  }
  try {
    const handle = new BaseHistogram(
      loBig,
      hiBig,
      figures,
      halfLife,
      threshold,
    );
    return new RecordableHistogram(handle);
  } catch (err) {
    rethrowNativeError(err, "options", options);
  }
}

function createSlidingWindowHistogram(options) {
  validateObject(options, "options");
  const {
    chunks,
    chunkDuration,
    recordsPerChunk,
    lowest = 1,
    highest = NUMBER_MAX_SAFE_INTEGER,
    figures = 3,
  } = options;
  validateInteger(
    chunks,
    "options.chunks",
    1,
    kMaxSlidingWindowHistogramChunks,
  );
  const { loBig, hiBig } = validateHistogramBounds(lowest, highest, figures);

  const timeBased = chunkDuration !== undefined;
  if (timeBased === (recordsPerChunk !== undefined)) {
    throw new ERR_INVALID_ARG_VALUE(
      "options",
      options,
      'must specify exactly one of "chunkDuration" or "recordsPerChunk"',
    );
  }

  let chunkDurationMs = 0;
  let recordsLimit = 0;
  if (timeBased) {
    validateInteger(
      chunkDuration,
      "options.chunkDuration",
      1,
      kMaxChunkDuration,
    );
    chunkDurationMs = chunkDuration;
  } else {
    validateInteger(
      recordsPerChunk,
      "options.recordsPerChunk",
      1,
      NUMBER_MAX_SAFE_INTEGER,
    );
    recordsLimit = recordsPerChunk;
  }

  const chunkHandles = [];
  try {
    for (let i = 0; i < chunks; i++) {
      ArrayPrototypePush(
        chunkHandles,
        new BaseHistogram(loBig, hiBig, figures, 0, 0),
      );
    }
  } catch (err) {
    rethrowNativeError(err, "options", options);
  }

  return new SlidingWindowHistogram({
    chunks: chunkHandles,
    head: 0,
    timeBased,
    chunkDurationMs,
    recordsPerChunk: recordsLimit,
    recordsInChunk: 0,
    epochMs: performance.now(),
    lastGen: 0,
    loBig,
    hiBig,
    figures,
  });
}

function importHistogram(data) {
  if (!ObjectPrototypeIsPrototypeOf(Uint8ArrayPrototype, data)) {
    throw new ERR_INVALID_ARG_TYPE("data", "Uint8Array", data);
  }
  try {
    const handle = BaseHistogram.importCbor(data);
    return new RecordableHistogram(handle);
  } catch (err) {
    rethrowNativeError(err, "data", data);
  }
}

function monitorEventLoopDelay(options = kEmptyObject) {
  validateObject(options, "options");
  const { samplePerIteration = false, resolution = 10 } = options;
  validateBoolean(samplePerIteration, "options.samplePerIteration");
  validateInteger(resolution, "options.resolution", 1);

  const {
    lowest = samplePerIteration ? 1 : 1000,
    highest = BIGINT_MAX,
    figures = 3,
  } = options;
  const { loBig, hiBig } = validateHistogramBounds(lowest, highest, figures);

  try {
    return new EventLoopDelayHistogram(
      new EldHistogram(resolution, samplePerIteration, loBig, hiBig, figures),
      samplePerIteration,
    );
  } catch (err) {
    rethrowNativeError(err, "options", options);
  }
}

return {
  default: {
    Performance,
    performance,
    PerformanceEntry,
    PerformanceMark,
    PerformanceMeasure,
    PerformanceObserver,
    PerformanceObserverEntryList,
    PerformanceResourceTiming,
    monitorEventLoopDelay,
    createHistogram,
    createSlidingWindowHistogram,
    importHistogram,
    eventLoopUtilization,
    timerify,
    constants,
  },
  Performance,
  PerformanceEntry,
  PerformanceMark,
  PerformanceMeasure,
  PerformanceObserver,
  PerformanceObserverEntryList,
  PerformanceResourceTiming,
  Histogram,
  RecordableHistogram,
  SlidingWindowHistogram,
  kHandle: _handle,
  kSkipThrow,
  constants,
  createHistogram,
  createSlidingWindowHistogram,
  importHistogram,
  deserializeRecordableHistogram,
  enqueueNodePerformanceEntry,
  eventLoopUtilization,
  hasNodeObserverForType,
  monitorEventLoopDelay,
  performance,
  snapshotHistogram,
  timerify,
};
})();
