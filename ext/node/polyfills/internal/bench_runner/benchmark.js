// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/internal/bench_runner/benchmark.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;

const {
  ArrayIsArray,
  ArrayPrototypeJoin,
  ArrayPrototypePush,
  ArrayPrototypeReverse,
  ArrayPrototypeSlice,
  ArrayPrototypeSort,
  Float64Array,
  JSONStringify,
  MathExp,
  MathFloor,
  MathLog,
  MathMax,
  MathMin,
  MathSqrt,
  Number,
  NumberIsFinite,
  NumberMAX_SAFE_INTEGER,
  ObjectFreeze,
  ObjectKeys,
  PromiseWithResolvers,
  SafeSet,
  StringPrototypeToLowerCase,
} = primordials;

const { AsyncResource } = core.loadExtScript("ext:deno_node/async_hooks.ts");
const {
  codes: {
    ERR_INVALID_ARG_TYPE,
    ERR_INVALID_ARG_VALUE,
    ERR_INVALID_STATE,
    ERR_OUT_OF_RANGE,
  },
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { TIMEOUT_MAX } = core.loadExtScript("ext:deno_node/internal/timers.mjs");
const { kEmptyObject } = core.loadExtScript("ext:deno_node/internal/util.mjs");
const {
  validateAbortSignal,
  validateFunction,
  validateInteger,
  validateNumber,
  validateObject,
  validateString,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { structuredClone } = core.loadExtScript(
  "ext:deno_node/internal/worker/js_transferable.js",
);

function hrtime() {
  return globalThis.process.hrtime.bigint();
}

const kDefaultSamples = 30;
const kDefaultWarmup = 10;
const kEmptyDiagnosticChannels = ObjectFreeze([]);
const kEmptyNamePath = ObjectFreeze([]);
const kEmptyParams = ObjectFreeze({ __proto__: null });
const kEmptyTags = ObjectFreeze([]);

// Two-tailed 95% Student's t critical values t_{0.975, df} for df = 1..30.
const kTCritical95 = [
  0,
  12.706204736432095,
  4.302652729911275,
  3.182446305284263,
  2.7764451051977987,
  2.5705818366147395,
  2.4469118487916806,
  2.3646242510102993,
  2.3060041350333704,
  2.2621571627409915,
  2.2281388519649385,
  2.200985160082949,
  2.1788128296634177,
  2.1603686564610127,
  2.1447866879169273,
  2.131449545559323,
  2.1199052992210112,
  2.1098155778331806,
  2.10092204024096,
  2.093024054408263,
  2.0859634472658364,
  2.079613844727662,
  2.0738730679040147,
  2.0686576104190406,
  2.0638985616280205,
  2.059538552753294,
  2.055529438642871,
  2.0518305164802833,
  2.048407141795244,
  2.045229642132703,
  2.0422724563012373,
];
const kZ95 = 1.959963984540054;
const kLog2 = MathLog(2);

function studentTCritical95(df) {
  if (df <= 30) return kTCritical95[df];
  // 4th-order Cornish-Fisher expansion (accurate to >9 digits for df > 30).
  const z = kZ95;
  const z2 = z * z;
  const z3 = z2 * z;
  const z5 = z3 * z2;
  const z7 = z5 * z2;
  const z9 = z7 * z2;
  const g1 = (z3 + z) / 4;
  const g2 = (5 * z5 + 16 * z3 + 3 * z) / 96;
  const g3 = (3 * z7 + 19 * z5 + 17 * z3 - 15 * z) / 384;
  const g4 = (79 * z9 + 776 * z7 + 1482 * z5 - 1920 * z3 - 945 * z) / 92160;
  return z + g1 / df + g2 / (df * df) + g3 / (df * df * df) +
    g4 / (df * df * df * df);
}

// Exact two-sided 95% binomial confidence interval for the median (p = 0.5).
function computeMedianCI95(sorted) {
  const n = sorted.length;
  if (n === 0) {
    return { __proto__: null, lower: NaN, upper: NaN };
  }
  if (n === 1) {
    return { __proto__: null, lower: sorted[0], upper: sorted[0] };
  }
  let lowerIdx = 0;
  if (n <= 1000) {
    // Compute log(n!) incrementally to avoid overflow for any n <= 1000.
    const logFact = new Float64Array(n + 1);
    for (let i = 1; i <= n; i++) {
      logFact[i] = logFact[i - 1] + MathLog(i);
    }
    const logN = logFact[n] - n * kLog2;
    let cdf = 0;
    const half = MathFloor(n / 2);
    for (let k = 0; k < half; k++) {
      const pmf = MathExp(logN - logFact[k] - logFact[n - k]);
      cdf += pmf;
      if (cdf > 0.025) break;
      lowerIdx = k;
    }
  } else {
    const halfWidth = kZ95 * MathSqrt(n) * 0.5;
    lowerIdx = MathMax(0, MathFloor(n * 0.5 - halfWidth));
  }
  const upperIdx = MathMin(n - 1, MathMax(lowerIdx, n - 1 - lowerIdx));
  return {
    __proto__: null,
    lower: sorted[lowerIdx],
    upper: sorted[upperIdx],
  };
}

function validateSkip(skip) {
  if (
    skip !== undefined &&
    typeof skip !== "boolean" &&
    typeof skip !== "string"
  ) {
    throw new ERR_INVALID_ARG_TYPE("options.skip", ["boolean", "string"], skip);
  }
}

function canonicalizeTags(tags, parentTags = kEmptyTags) {
  if (tags === undefined) return parentTags;
  if (!ArrayIsArray(tags)) {
    throw new ERR_INVALID_ARG_TYPE("options.tags", "Array", tags);
  }

  const result = ArrayPrototypeSlice(parentTags);
  const seen = new SafeSet(parentTags);
  for (let i = 0; i < tags.length; i++) {
    validateString(tags[i], `options.tags[${i}]`);
    if (tags[i].length === 0) {
      throw new ERR_INVALID_ARG_VALUE(
        `options.tags[${i}]`,
        tags[i],
        "must not be empty",
      );
    }
    const tag = StringPrototypeToLowerCase(tags[i]);
    if (!seen.has(tag)) {
      seen.add(tag);
      ArrayPrototypePush(result, tag);
    }
  }
  return ObjectFreeze(result);
}

function canonicalizeDiagnosticChannels(
  diagnosticChannels,
  parentDiagnosticChannels = kEmptyDiagnosticChannels,
) {
  if (diagnosticChannels === undefined) return parentDiagnosticChannels;
  if (!ArrayIsArray(diagnosticChannels)) {
    throw new ERR_INVALID_ARG_TYPE(
      "options.diagnosticChannels",
      "Array",
      diagnosticChannels,
    );
  }

  const result = ArrayPrototypeSlice(parentDiagnosticChannels);
  const seen = new SafeSet(parentDiagnosticChannels);
  for (let i = 0; i < diagnosticChannels.length; i++) {
    const name = diagnosticChannels[i];
    if (typeof name === "symbol") continue;
    if (typeof name !== "string") {
      throw new ERR_INVALID_ARG_TYPE(
        `options.diagnosticChannels[${i}]`,
        ["string", "symbol"],
        name,
      );
    }
    if (!seen.has(name)) {
      seen.add(name);
      ArrayPrototypePush(result, name);
    }
  }
  return ObjectFreeze(result);
}

function canonicalizeParams(params) {
  if (params === undefined) return kEmptyParams;
  validateObject(params, "options.params");

  const result = { __proto__: null };
  const keys = ObjectKeys(params);
  ArrayPrototypeSort(keys);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    const value = params[key];
    if (
      typeof value !== "string" &&
      typeof value !== "boolean" &&
      (typeof value !== "number" || !NumberIsFinite(value))
    ) {
      if (typeof value === "number") {
        throw new ERR_OUT_OF_RANGE(
          `options.params.${key}`,
          "a finite number",
          value,
        );
      }
      throw new ERR_INVALID_ARG_TYPE(
        `options.params.${key}`,
        ["string", "number", "boolean"],
        value,
      );
    }
    result[key] = value;
  }
  return ObjectFreeze(result);
}

function validateNodeOptions(options, parentTags, parentDiagnosticChannels) {
  validateObject(options, "options");
  const { diagnosticChannels, only = false, skip, tags } = options;
  if (typeof only !== "boolean") {
    throw new ERR_INVALID_ARG_TYPE("options.only", "boolean", only);
  }
  validateSkip(skip);
  return {
    __proto__: null,
    diagnosticChannels: canonicalizeDiagnosticChannels(
      diagnosticChannels,
      parentDiagnosticChannels,
    ),
    only,
    skip,
    tags: canonicalizeTags(tags, parentTags),
  };
}

function createLocation(loc, fallbackFile) {
  return {
    __proto__: null,
    file: loc?.[2] ?? fallbackFile,
    line: loc?.[0],
    column: loc?.[1],
  };
}

function getNamePath(parent, name) {
  const path = [];
  for (
    let current = parent;
    current?.parent !== null;
    current = current.parent
  ) {
    ArrayPrototypePush(path, current.name);
  }
  ArrayPrototypeReverse(path);
  ArrayPrototypePush(path, name);
  return path;
}

function cloneSample(sample) {
  const result = {
    __proto__: null,
    operations: sample.operations,
    duration_ns: sample.duration_ns,
    rate: sample.rate,
  };
  if (sample.detail !== undefined) {
    result.detail = structuredClone(sample.detail);
  }
  return result;
}

class Suite extends AsyncResource {
  constructor(harness, parent, name, options, fn, loc, isRoot = false) {
    super("BenchSuite");
    const validated = validateNodeOptions(
      options,
      parent?.tags ?? kEmptyTags,
      parent?.diagnosticChannels ?? kEmptyDiagnosticChannels,
    );

    this.harness = harness;
    this.parent = parent;
    this.name = name;
    this.fn = fn;
    this.loc = createLocation(loc, harness.entryFile);
    this.isRoot = isRoot;
    this.fileScope = isRoot
      ? null
      : (parent.isRoot ? harness.getFileScope() : parent.fileScope);
    this.namePath = isRoot
      ? kEmptyNamePath
      : ObjectFreeze(getNamePath(parent, name));
    this.suiteId = isRoot
      ? null
      : JSONStringify([this.loc.file, this.namePath]);
    this.parentId = isRoot || parent.isRoot ? null : parent.suiteId;
    this.diagnosticChannels = validated.diagnosticChannels;
    this.only = validated.only;
    this.skip = validated.skip;
    this.tags = validated.tags;
    this.children = [];
    this.hooks = {
      __proto__: null,
      after: [],
      afterEach: [],
      before: [],
      beforeEach: [],
    };
    this.buildError = null;
    this.buildPromise = null;
    this.finished = false;
    this.completion = PromiseWithResolvers();
  }
}

class Bench extends AsyncResource {
  constructor(harness, parent, name, options, fn, loc) {
    super("Benchmark");
    const validated = validateNodeOptions(
      options,
      parent.tags,
      parent.diagnosticChannels,
    );
    const {
      params,
      samples = kDefaultSamples,
      signal,
      timeout = Infinity,
      warmup = kDefaultWarmup,
    } = options;

    validateUint32(samples, "options.samples", true);
    validateUint32(warmup, "options.warmup");
    validateAbortSignal(signal, "options.signal");
    if (timeout !== Infinity) {
      validateNumber(timeout, "options.timeout", 0, TIMEOUT_MAX);
    }

    this.harness = harness;
    this.parent = parent;
    this.name = name;
    this.fn = fn;
    this.loc = createLocation(loc, harness.entryFile);
    this.diagnosticChannels = validated.diagnosticChannels;
    this.only = validated.only;
    this.skip = validated.skip;
    this.tags = validated.tags;
    this.params = canonicalizeParams(params);
    this.samples = samples;
    this.warmup = warmup;
    this.timeout = timeout;
    this.outerSignal = signal;
    this.fileScope = parent.isRoot ? harness.getFileScope() : parent.fileScope;
    this.namePath = ObjectFreeze(getNamePath(parent, name));
    this.fullName = ArrayPrototypeJoin(this.namePath, " ");
    this.benchId = JSONStringify([
      this.loc.file,
      this.namePath,
      this.params,
    ]);
    this.parentId = parent.suiteId;
    this.finished = false;
    this.result = null;
    this.completion = PromiseWithResolvers();
  }
}

class BenchContext {
  #closed = false;
  #done = false;
  #endCalled = false;
  #index;
  #invalid = false;
  #onDiagnostic;
  #phase;
  #recordCalled = false;
  #sample = null;
  #startCalled = false;
  #startTime;

  constructor(bench, signal, phase, index, onDiagnostic) {
    this.name = bench.name;
    this.params = bench.params;
    this.signal = signal;
    this.#phase = phase;
    this.#index = index;
    this.#onDiagnostic = onDiagnostic;
  }

  get index() {
    return this.#index;
  }

  get phase() {
    return this.#phase;
  }

  diagnostic(message, options = kEmptyObject) {
    if (this.#closed) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE("benchmark sample is no longer active");
    }
    try {
      const clonedMessage = structuredClone(message);
      validateObject(options, "options");
      const { detail, level = "info" } = options;
      validateString(level, "options.level");
      if (level !== "info" && level !== "warning") {
        throw new ERR_INVALID_ARG_VALUE(
          "options.level",
          level,
          "must be 'info' or 'warning'",
        );
      }
      const diagnostic = { __proto__: null, level, message: clonedMessage };
      if (detail !== undefined) diagnostic.detail = structuredClone(detail);
      this.#onDiagnostic(diagnostic);
    } catch (error) {
      this.#invalid = true;
      throw error;
    }
  }

  start() {
    if (this.#closed) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE("benchmark sample is no longer active");
    }
    if (this.#recordCalled) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE(
        "start() cannot be combined with record()",
      );
    }
    if (this.#startCalled) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE(
        "start() must be called exactly once per benchmark sample",
      );
    }
    this.#startCalled = true;
    this.#startTime = hrtime();
  }

  end(operations, options = kEmptyObject) {
    const endTime = hrtime();
    if (this.#closed) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE("benchmark sample is no longer active");
    }
    if (this.#recordCalled) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE(
        "end() cannot be combined with record()",
      );
    }
    if (this.#endCalled) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE(
        "end() must be called exactly once per benchmark sample",
      );
    }
    this.#endCalled = true;
    if (!this.#startCalled) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE("end() cannot be called before start()");
    }

    try {
      validateObject(options, "options");
      const { detail } = options;
      validateInteger(operations, "operations", 1, NumberMAX_SAFE_INTEGER);
      const duration = endTime - this.#startTime;
      if (duration === 0n) {
        throw new ERR_INVALID_STATE(
          "insufficient clock precision for benchmark sample",
        );
      }
      this.#sample = {
        __proto__: null,
        operations,
        duration_ns: duration,
        rate: operations / (Number(duration) / 1e9),
      };
      if (detail !== undefined) {
        this.#sample.detail = structuredClone(detail);
      }
    } catch (error) {
      this.#invalid = true;
      throw error;
    }
    return cloneSample(this.#sample);
  }

  record(sample) {
    if (this.#closed) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE("benchmark sample is no longer active");
    }
    if (this.#recordCalled) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE(
        "record() must be called exactly once per benchmark sample",
      );
    }
    if (this.#startCalled || this.#endCalled) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE(
        "record() cannot be combined with start() or end()",
      );
    }
    this.#recordCalled = true;

    try {
      validateObject(sample, "sample");
      const { detail, duration_ns, operations } = sample;
      validateInteger(
        operations,
        "sample.operations",
        1,
        NumberMAX_SAFE_INTEGER,
      );
      if (typeof duration_ns !== "bigint") {
        throw new ERR_INVALID_ARG_TYPE(
          "sample.duration_ns",
          "bigint",
          duration_ns,
        );
      }
      if (duration_ns <= 0n) {
        throw new ERR_OUT_OF_RANGE(
          "sample.duration_ns",
          "a positive bigint",
          duration_ns,
        );
      }
      if (duration_ns > 9_007_199_254_740_991n) {
        throw new ERR_OUT_OF_RANGE(
          "sample.duration_ns",
          "less than or equal to Number.MAX_SAFE_INTEGER",
          duration_ns,
        );
      }
      this.#sample = {
        __proto__: null,
        operations,
        duration_ns,
        rate: operations / (Number(duration_ns) / 1e9),
      };
      if (detail !== undefined) {
        this.#sample.detail = structuredClone(detail);
      }
    } catch (error) {
      this.#invalid = true;
      throw error;
    }
    return cloneSample(this.#sample);
  }

  done() {
    if (this.#closed) {
      this.#invalid = true;
      throw new ERR_INVALID_STATE("benchmark sample is no longer active");
    }
    if (this.#phase !== "measurement") {
      this.#invalid = true;
      throw new ERR_INVALID_STATE(
        "done() can only be called during a measured sample",
      );
    }
    this.#done = true;
  }

  finish() {
    this.#closed = true;
    if (this.#invalid) {
      throw new ERR_INVALID_STATE(
        "benchmark sample violated the context method contract",
      );
    }
    if (!this.#recordCalled && !this.#startCalled) {
      throw new ERR_INVALID_STATE(
        "benchmark callback did not call start() or record()",
      );
    }
    if (!this.#recordCalled && (!this.#endCalled || this.#sample === null)) {
      throw new ERR_INVALID_STATE(
        "benchmark callback did not call end()",
      );
    }
    return {
      __proto__: null,
      done: this.#done,
      sample: this.#sample,
    };
  }

  close() {
    this.#closed = true;
  }
}

function arithmeticMean(values) {
  let sum = 0;
  let compensation = 0;
  for (let i = 0; i < values.length; i++) {
    const adjusted = values[i] - compensation;
    const next = sum + adjusted;
    compensation = (next - sum) - adjusted;
    sum = next;
  }
  return sum / values.length;
}

function summarizeSamples(samples) {
  const rates = [];
  let min = Infinity;
  let max = -Infinity;
  for (let i = 0; i < samples.length; i++) {
    const rate = samples[i].rate;
    ArrayPrototypePush(rates, rate);
    min = MathMin(min, rate);
    max = MathMax(max, rate);
  }

  const n = rates.length;
  const mean = arithmeticMean(rates);
  let sumSq = 0;
  for (let i = 0; i < n; i++) {
    const difference = rates[i] - mean;
    sumSq += difference * difference;
  }
  const variance = sumSq / n;
  const stddev = MathSqrt(variance);

  const sorted = ArrayPrototypeSlice(rates);
  ArrayPrototypeSort(sorted, (a, b) => a - b);
  const middle = MathFloor(sorted.length / 2);
  const median = sorted.length % 2 === 0
    ? (sorted[middle - 1] + sorted[middle]) / 2
    : sorted[middle];

  let ciLower = mean;
  let ciUpper = mean;
  if (n >= 2 && stddev > 0) {
    // Sample standard error = sqrt(sumSq / (n * (n - 1))) = stddev / sqrt(n - 1).
    const se = stddev / MathSqrt(n - 1);
    const margin = studentTCritical95(n - 1) * se;
    ciLower = mean - margin;
    ciUpper = mean + margin;
  }

  const medianCI = computeMedianCI95(sorted);

  let skewness = 0;
  if (n >= 3 && stddev > 0) {
    let m3 = 0;
    for (let i = 0; i < n; i++) {
      const z = (rates[i] - mean) / stddev;
      m3 += z * z * z;
    }
    skewness = m3 / n;
  }

  return {
    __proto__: null,
    mean,
    median,
    min,
    max,
    stddev,
    coefficientOfVariation: stddev / mean,
    confidenceInterval: {
      __proto__: null,
      lower: ciLower,
      upper: ciUpper,
    },
    medianConfidenceInterval: {
      __proto__: null,
      lower: medianCI.lower,
      upper: medianCI.upper,
    },
    skewness,
  };
}

function normalizeArgs(type, name, options, fn) {
  if (typeof name === "function") {
    fn = name;
    name = fn.name || "<anonymous>";
    options = kEmptyObject;
  } else if (name !== null && typeof name === "object") {
    fn = options;
    options = name;
    name = fn?.name || "<anonymous>";
  } else if (typeof options === "function") {
    fn = options;
    options = kEmptyObject;
  }

  validateFunction(fn, `${type} function`);
  validateString(name, `${type} name`);
  if (name.length === 0) {
    throw new ERR_INVALID_ARG_VALUE(`${type} name`, name, "must not be empty");
  }
  validateObject(options, "options");
  return { __proto__: null, fn, name, options };
}

return {
  Bench,
  BenchContext,
  Suite,
  normalizeArgs,
  summarizeSamples,
};
})();
