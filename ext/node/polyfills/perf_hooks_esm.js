// Copyright 2018-2026 the Deno authors. MIT license.
import { core } from "ext:core/mod.js";
const mod = core.loadExtScript("ext:deno_node/perf_hooks.js");

export const {
  constants,
  createHistogram,
  createSlidingWindowHistogram,
  enqueueNodePerformanceEntry,
  eventLoopUtilization,
  importHistogram,
  monitorEventLoopDelay,
  Performance,
  performance,
  PerformanceEntry,
  PerformanceMark,
  PerformanceMeasure,
  PerformanceObserver,
  PerformanceObserverEntryList,
  PerformanceResourceTiming,
  timerify,
} = mod;

export default mod.default;
