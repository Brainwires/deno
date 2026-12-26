// Copyright 2026 the Denext authors. MIT license.
// Lightweight no-op/stub telemetry module for slim standalone builds
// (`deno_telemetry` compiled without the `otel` feature).

(function () {
  const { internals, primordials } = __bootstrap;
  const { Error, Proxy, Symbol } = primordials;

  const DID_NOT_ENTER = Symbol("DID_NOT_ENTER");
  const SPAN_KEY = Symbol("SPAN_KEY");

  function slimUnavailableError(api) {
    return new Error(
      `${api} is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.`,
    );
  }

  const ContextManager = {
    active() {
      return undefined;
    },
    with(_ctx, fn, thisArg, ...args) {
      return fn.apply(thisArg, args);
    },
  };

  function currentSnapshot() {
    return undefined;
  }

  function restoreSnapshot() {}

  function enterSpan() {
    return DID_NOT_ENTER;
  }

  function exitSpan() {}

  function builtinTracer() {
    return {
      startSpan() {
        return {
          setAttribute() {},
          setAttributes() {},
          setStatus() {},
          updateName() {},
          end() {},
        };
      },
    };
  }

  function Span() {
    throw slimUnavailableError("Deno.telemetry");
  }

  function baggageEntryMetadataFromString() {
    throw slimUnavailableError("Deno.telemetry");
  }

  function W3CBaggagePropagator() {
    throw slimUnavailableError("Deno.telemetry");
  }

  function CompositePropagator() {
    throw slimUnavailableError("Deno.telemetry");
  }

  function bootstrap() {
    throw slimUnavailableError("OpenTelemetry (Deno.telemetry)");
  }

  const telemetry = new Proxy(
    {},
    {
      get(_target, prop) {
        if (typeof prop === "symbol") {
          return undefined;
        }
        throw slimUnavailableError(`Deno.telemetry.${prop}`);
      },
    },
  );

  const otelState = {
    TRACING_ENABLED: false,
    METRICS_ENABLED: false,
    PROPAGATORS: [],
    getOtelSpan: undefined,
  };

  internals.__telemetry = {
    builtinTracer,
    ContextManager,
    DID_NOT_ENTER,
    enterSpan,
    exitSpan,
    get PROPAGATORS() {
      return [];
    },
    restoreSnapshot,
    get TRACING_ENABLED() {
      return false;
    },
  };

  return {
    otelState,
    enterSpan,
    exitSpan,
    currentSnapshot,
    restoreSnapshot,
    SPAN_KEY,
    Span,
    ContextManager,
    baggageEntryMetadataFromString,
    W3CBaggagePropagator,
    CompositePropagator,
    builtinTracer,
    bootstrap,
    telemetry,
  };
})();
