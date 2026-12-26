// Copyright 2026 the Denext authors. MIT license.
// Slim no-op/stub implementation of `deno_telemetry` used when the `otel`
// feature is disabled (e.g. `denort-slim`). Keeps `OtelConfig` / `OtelSpan` /
// `OTEL_GLOBALS` type-compatible with `deno_http` and `deno_lib` without
// linking OpenTelemetry, OTLP, or prost.

use std::cell::RefCell;
use std::rc::Rc;

use once_cell::sync::OnceCell;

use crate::OtelConfig;
use crate::OtelConsoleConfig;
use crate::OtelRuntimeConfig;
use crate::TelemetrySys;

deno_core::extension!(
  deno_telemetry,
  lazy_loaded_js = [
    "ext:deno_telemetry/telemetry.ts" = "telemetry_slim.js",
    "util.ts",
  ],
);

#[derive(Debug, Clone)]
pub struct KeyValue {
  pub key: String,
  pub value: String,
}

impl KeyValue {
  pub fn new(key: impl Into<String>, value: impl ToString) -> Self {
    Self {
      key: key.into(),
      value: value.to_string(),
    }
  }
}

#[derive(Debug, Clone, Default)]
pub struct InstrumentationScope;

#[derive(Debug, Clone, Default)]
pub struct Histogram<T>(std::marker::PhantomData<T>);

impl<T> Histogram<T> {
  pub fn record(&self, _value: T, _attributes: &[KeyValue]) {}
}

#[derive(Debug, Clone, Default)]
pub struct HistogramBuilder<T>(std::marker::PhantomData<T>);

impl<T> HistogramBuilder<T> {
  pub fn with_unit(self, _unit: impl Into<String>) -> Self {
    self
  }
  pub fn with_description(self, _desc: impl Into<String>) -> Self {
    self
  }
  pub fn with_boundaries(self, _bounds: Vec<f64>) -> Self {
    self
  }
  pub fn build(self) -> Histogram<T> {
    Histogram(std::marker::PhantomData)
  }
}

#[derive(Debug, Clone, Default)]
pub struct UpDownCounter<T>(std::marker::PhantomData<T>);

impl<T> UpDownCounter<T> {
  pub fn add(&self, _value: T, _attributes: &[KeyValue]) {}
}

#[derive(Debug, Clone, Default)]
pub struct UpDownCounterBuilder<T>(std::marker::PhantomData<T>);

impl<T> UpDownCounterBuilder<T> {
  pub fn with_unit(self, _unit: impl Into<String>) -> Self {
    self
  }
  pub fn with_description(self, _desc: impl Into<String>) -> Self {
    self
  }
  pub fn build(self) -> UpDownCounter<T> {
    UpDownCounter(std::marker::PhantomData)
  }
}

#[derive(Debug, Clone, Default)]
pub struct Meter;

impl Meter {
  pub fn f64_histogram(&self, _name: &'static str) -> HistogramBuilder<f64> {
    HistogramBuilder(std::marker::PhantomData)
  }
  pub fn u64_histogram(&self, _name: &'static str) -> HistogramBuilder<u64> {
    HistogramBuilder(std::marker::PhantomData)
  }
  pub fn i64_up_down_counter(
    &self,
    _name: &'static str,
  ) -> UpDownCounterBuilder<i64> {
    UpDownCounterBuilder(std::marker::PhantomData)
  }
}

pub trait MeterProvider {
  fn meter_with_scope(&self, _scope: InstrumentationScope) -> Meter {
    Meter
  }
}

#[derive(Debug, Clone, Default)]
pub struct StubMeterProvider;

impl MeterProvider for StubMeterProvider {}

#[derive(Debug)]
pub struct OtelGlobals {
  pub meter_provider: StubMeterProvider,
  pub builtin_instrumentation_scope: InstrumentationScope,
  pub config: OtelConfig,
}

impl OtelGlobals {
  pub fn has_tracing(&self) -> bool {
    false
  }

  pub fn has_metrics(&self) -> bool {
    false
  }
}

pub static OTEL_GLOBALS: OnceCell<OtelGlobals> = OnceCell::new();

#[derive(Debug, Clone)]
pub struct OtelSpan(pub Rc<RefCell<Box<OtelSpanState>>>);

#[derive(Debug)]
pub struct StubSpanData {
  pub attributes: Vec<KeyValue>,
}

#[derive(Debug)]
pub enum OtelSpanState {
  Recording(StubSpanData),
  Done,
}

// SAFETY: `OtelSpan` is never constructed in slim mode, and holds no V8 handles.
unsafe impl deno_core::GarbageCollected for OtelSpan {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"OtelSpan"
  }
}

pub fn init(
  _sys: &impl TelemetrySys,
  _rt_config: OtelRuntimeConfig,
  config: OtelConfig,
) -> deno_core::anyhow::Result<()> {
  if config.metrics_enabled
    || config.tracing_enabled
    || config.console != OtelConsoleConfig::Ignore
  {
    return Err(deno_core::anyhow::anyhow!(
      "OpenTelemetry (OTEL) is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions."
    ));
  }
  Ok(())
}

pub fn handle_log(_record: &log::Record) {}
