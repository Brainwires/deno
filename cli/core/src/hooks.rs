// Copyright 2026 the Denext authors. MIT license.

//! Process-wide runtime hooks wired once by the `deno` binary crate so
//! `deno_cli_core` and sibling subcommand crates stay decoupled without
//! dependency cycles.

use std::sync::Arc;
use std::sync::OnceLock;

use deno_core::error::AnyError;
use deno_core::futures::future::LocalBoxFuture;

use crate::args::CompileFlags;
use crate::args::Flags;
use crate::type_checker::NativeCheck;

pub type BundleProviderFactory =
  fn(Arc<Flags>) -> Arc<dyn deno_bundle_runtime::BundleProvider>;

pub type NativeCheckRunner =
  for<'a> fn(NativeCheck<'a>) -> LocalBoxFuture<'a, Result<bool, AnyError>>;

pub type LintTestExtensionFactory = fn() -> deno_core::Extension;

pub type CompileRunner =
  fn(Flags, CompileFlags) -> LocalBoxFuture<'static, Result<(), AnyError>>;

static BUNDLE_PROVIDER_FACTORY: OnceLock<BundleProviderFactory> =
  OnceLock::new();
static NATIVE_CHECK_RUNNER: OnceLock<NativeCheckRunner> = OnceLock::new();
static LINT_TEST_EXTENSION: OnceLock<LintTestExtensionFactory> =
  OnceLock::new();
static COMPILE_RUNNER: OnceLock<CompileRunner> = OnceLock::new();

pub fn register_bundle_provider_factory(f: BundleProviderFactory) {
  let _ = BUNDLE_PROVIDER_FACTORY.set(f);
}

pub fn create_bundle_provider(
  flags: Arc<Flags>,
) -> Option<Arc<dyn deno_bundle_runtime::BundleProvider>> {
  BUNDLE_PROVIDER_FACTORY.get().map(|f| f(flags))
}

pub fn register_native_check_runner(f: NativeCheckRunner) {
  let _ = NATIVE_CHECK_RUNNER.set(f);
}

pub async fn run_native_check(
  check: NativeCheck<'_>,
) -> Result<bool, AnyError> {
  let Some(runner) = NATIVE_CHECK_RUNNER.get() else {
    deno_core::anyhow::bail!("native check runner hook not registered");
  };
  runner(check).await
}

pub fn register_lint_test_extension(f: LintTestExtensionFactory) {
  let _ = LINT_TEST_EXTENSION.set(f);
}

pub fn lint_test_extension() -> Option<deno_core::Extension> {
  LINT_TEST_EXTENSION.get().map(|f| f())
}

pub fn register_compile_runner(f: CompileRunner) {
  let _ = COMPILE_RUNNER.set(f);
}

pub async fn run_compile(
  flags: Flags,
  compile_flags: CompileFlags,
) -> Result<(), AnyError> {
  let Some(runner) = COMPILE_RUNNER.get() else {
    deno_core::anyhow::bail!("compile runner hook not registered");
  };
  runner(flags, compile_flags).await
}
