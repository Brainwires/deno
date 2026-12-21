// deno-lint-ignore-file
// Copyright 2026 the Denext authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.
// Ported from Node.js v26.15.1 (lib/internal/streams/iter/webidl.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  Number,
  NumberIsNaN,
  ObjectPrototypeIsPrototypeOf,
  RangeError,
  TypeError,
} = primordials;
const webidl = core.loadExtScript("ext:deno_webidl/00_webidl.js");
const {
  converters: baseConverters,
  createDictionaryConverter,
  createEnumConverter,
  createSequenceConverter,
} = webidl;
const { AbortSignalPrototype } = core.loadExtScript(
  "ext:deno_web/03_abort_signal.js",
);
const { isUint8Array } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const {
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_OUT_OF_RANGE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");

const converters = { __proto__: null };

function formatError(err, opts, fallbackCode) {
  if (err && typeof err === "object" && err.code) {
    return err;
  }
  const msg = err?.message ?? String(err);
  const out = new TypeError(msg);
  out.code = opts?.code ?? fallbackCode ?? "ERR_INVALID_ARG_TYPE";
  return out;
}

function makeIntConverter(enforceRange) {
  const fn = baseConverters["unsigned long long"];
  return function (value, prefix, context, opts) {
    const mergedOpts = enforceRange
      ? { __proto__: null, ...opts, enforceRange: true }
      : opts;
    try {
      return fn(value, prefix, context, mergedOpts);
    } catch (err) {
      if (enforceRange) {
        if (
          typeof value === "symbol" || typeof value === "bigint" ||
          (typeof value === "string" && NumberIsNaN(Number(value)))
        ) {
          throw formatError(err, opts, "ERR_INVALID_ARG_TYPE");
        }
        const out = new TypeError(err?.message ?? String(err));
        out.code = opts?.code ?? "ERR_OUT_OF_RANGE";
        throw out;
      }
      throw formatError(err, opts, "ERR_INVALID_ARG_TYPE");
    }
  };
}

const unsignedLongLongRaw = makeIntConverter(false);
const enforceRangeUnsignedLongLongRaw = makeIntConverter(true);

// Node's webidl converters take `(value, options)` whereas Deno's take
// `(value, prefix, context, opts)`. Bridge both call shapes cleanly.
function wrapConverter(denoConv, defaultCode = "ERR_INVALID_ARG_TYPE") {
  return function (value, prefixOrOpts, context, opts) {
    let prefix = "";
    let ctx = "";
    let o = opts;
    if (typeof prefixOrOpts === "object" && prefixOrOpts !== null) {
      prefix = prefixOrOpts.prefix ?? "";
      ctx = prefixOrOpts.context ?? "";
      o = prefixOrOpts;
    } else if (typeof prefixOrOpts === "string") {
      prefix = prefixOrOpts;
      ctx = context ?? "";
    }
    try {
      return denoConv(value, prefix, ctx, o);
    } catch (err) {
      throw formatError(err, o, defaultCode);
    }
  };
}

converters.AbortSignal = function (value, prefixOrOpts, context, opts) {
  const o = typeof prefixOrOpts === "object" && prefixOrOpts !== null
    ? prefixOrOpts
    : opts;
  if (!ObjectPrototypeIsPrototypeOf(AbortSignalPrototype, value)) {
    const name = o?.context ?? context ?? "signal";
    throw new ERR_INVALID_ARG_TYPE(name, "AbortSignal", value);
  }
  return value;
};

const rawBackpressurePolicy = createEnumConverter("BackpressurePolicy", [
  "strict",
  "unbounded",
  "drop-oldest",
  "drop-newest",
]);
converters.BackpressurePolicy = wrapConverter(
  rawBackpressurePolicy,
  "ERR_INVALID_ARG_VALUE",
);
converters.unsignedLongLong = wrapConverter(unsignedLongLongRaw);
converters.enforceRangeUnsignedLongLong = wrapConverter(
  enforceRangeUnsignedLongLongRaw,
  "ERR_OUT_OF_RANGE",
);
converters.WriterChunk = function (value, prefixOrOpts, context, opts) {
  if (isUint8Array(value)) return value;
  const o = typeof prefixOrOpts === "object" && prefixOrOpts !== null
    ? prefixOrOpts
    : opts;
  const prefix = typeof prefixOrOpts === "string"
    ? prefixOrOpts
    : (o?.prefix ?? "");
  const ctx = typeof prefixOrOpts === "string"
    ? (context ?? "")
    : (o?.context ?? "");
  try {
    return baseConverters.USVString(value, prefix, ctx, o);
  } catch (err) {
    throw formatError(err, o, "ERR_INVALID_ARG_TYPE");
  }
};
converters.WriterChunkSequence = wrapConverter(
  createSequenceConverter(converters.WriterChunk),
);

function makeDict(name, ...dicts) {
  const raw = createDictionaryConverter(name, ...dicts);
  return wrapConverter(raw, "ERR_INVALID_ARG_TYPE");
}

const signalMember = {
  __proto__: null,
  key: "signal",
  converter: converters.AbortSignal,
};
const budgetMember = {
  __proto__: null,
  key: "budget",
  converter: converters.unsignedLongLong,
};
const backpressureMember = {
  __proto__: null,
  key: "backpressure",
  converter: converters.BackpressurePolicy,
  defaultValue: "strict",
};
const limitMember = {
  __proto__: null,
  key: "limit",
  converter: converters.enforceRangeUnsignedLongLong,
};

converters.WriteOptions = makeDict("WriteOptions", [
  signalMember,
]);
converters.PushStreamOptions = makeDict(
  "PushStreamOptions",
  [budgetMember, backpressureMember, signalMember],
);
converters.PullOptions = makeDict("PullOptions", [
  signalMember,
]);
converters.PipeToOptions = makeDict("PipeToOptions", [
  {
    __proto__: null,
    key: "preventClose",
    converter: baseConverters.boolean,
    defaultValue: false,
  },
  {
    __proto__: null,
    key: "preventFail",
    converter: baseConverters.boolean,
    defaultValue: false,
  },
  signalMember,
]);
converters.PipeToSyncOptions = makeDict(
  "PipeToSyncOptions",
  [
    {
      __proto__: null,
      key: "failOnIncompleteClose",
      converter: baseConverters.boolean,
      defaultValue: false,
    },
    {
      __proto__: null,
      key: "preventClose",
      converter: baseConverters.boolean,
      defaultValue: false,
    },
    {
      __proto__: null,
      key: "preventFail",
      converter: baseConverters.boolean,
      defaultValue: false,
    },
  ],
);
converters.ConsumeOptions = makeDict("ConsumeOptions", [
  limitMember,
  signalMember,
]);
converters.ConsumeSyncOptions = makeDict(
  "ConsumeSyncOptions",
  [limitMember],
);
const encodingMember = {
  __proto__: null,
  key: "encoding",
  converter: baseConverters.DOMString,
  defaultValue: "utf-8",
};
converters.TextConsumeOptions = makeDict(
  "TextConsumeOptions",
  [limitMember, signalMember],
  [encodingMember],
);
converters.TextConsumeSyncOptions = makeDict(
  "TextConsumeSyncOptions",
  [limitMember],
  [encodingMember],
);
converters.MergeOptions = makeDict("MergeOptions", [
  signalMember,
]);
converters.BroadcastOptions = makeDict(
  "BroadcastOptions",
  [budgetMember, backpressureMember, signalMember],
);
converters.ShareOptions = makeDict(
  "ShareOptions",
  [budgetMember, backpressureMember, signalMember],
);
converters.ShareSyncOptions = makeDict(
  "ShareSyncOptions",
  [budgetMember, backpressureMember],
);
converters.DuplexDirectionOptions = makeDict(
  "DuplexDirectionOptions",
  [
    budgetMember,
    {
      __proto__: null,
      key: "backpressure",
      converter: converters.BackpressurePolicy,
    },
  ],
);
converters.DuplexOptions = makeDict("DuplexOptions", [
  {
    __proto__: null,
    key: "a",
    converter: converters.DuplexDirectionOptions,
  },
  {
    __proto__: null,
    key: "b",
    converter: converters.DuplexDirectionOptions,
  },
  budgetMember,
  backpressureMember,
  signalMember,
]);

return { converters };
})();
