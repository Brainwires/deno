// Copyright 2018-2026 the Deno authors. MIT license.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use file_test_runner::RunOptions;
use file_test_runner::TestResult;
use file_test_runner::collection::CollectedCategoryOrTest;
use file_test_runner::collection::CollectedTest;
use file_test_runner::collection::CollectedTestCategory;
use regex::Regex;
use report::CollectedResult;
use report::ErrorInfo;
use serde::Deserialize;
use test_util as util;
use test_util::IS_CI;
use test_util::PathRef;
use test_util::test_runner::FlakyTestTracker;
use test_util::test_runner::Parallelism;
use test_util::test_runner::run_maybe_flaky_test;
use util::tests_path;

mod report;

/// Global counter for generating unique test serial IDs
static TEST_SERIAL_ID: AtomicUsize = AtomicUsize::new(0);

/// denext: where the deadlines read the CPU contention they cannot predict
/// from (see `test_util::test_runner::CpuContention`); set in `main`.
static CPU_CONTENTION: std::sync::OnceLock<
  test_util::test_runner::CpuContention,
> = std::sync::OnceLock::new();

const RUN_ARGS: &[&str] = &["run", "-A", "--quiet", "--unsafe-proto"];

/// denext: the DENO_DIR the tests of one run share. Each test used to get a
/// fresh one (`util::deno_cmd()`), so every test built a V8 code cache for
/// `test/common/` and its own file that nothing read again, and created and
/// removed the directory and its databases (about 68 ms of CPU per test in a
/// debug build, half of it system time). The cache databases are SQLite in
/// WAL mode (rusqlite waits up to 5 s on a lock), so the tests' processes
/// share them safely. `"isolatedDenoDir": true` in config.jsonc, or
/// `DENO_NODE_COMPAT_FRESH_DENO_DIR=1` for the whole run, gives each test a
/// fresh one again. Set in `main`, which removes it at the end.
static SHARED_DENO_DIR: std::sync::OnceLock<util::TempDir> =
  std::sync::OnceLock::new();

/// denext: kills the tests' process trees still running when `main` ends,
/// a failure's unwinding included.
struct KillProcessTreesOnDrop;

impl Drop for KillProcessTreesOnDrop {
  fn drop(&mut self) {
    test_util::process::kill_all_process_trees();
  }
}

/// Creates the run's shared DENO_DIR and warms it (one run of
/// `test/common/index.js`, so the parallel tests start on a code cache of the
/// common modules and on existing databases); removes it when dropped.
struct SharedDenoDir(Option<util::TempDir>);

impl SharedDenoDir {
  fn create() -> Self {
    if std::env::var_os("DENO_NODE_COMPAT_FRESH_DENO_DIR").is_some() {
      return Self(None);
    }
    let dir = util::new_deno_dir();
    let warm = util::deno_cmd_with_deno_dir(&dir)
      .disable_diagnostic_logging()
      .current_dir(tests_path().join("node_compat/runner/suite"))
      .args_vec(RUN_ARGS)
      .arg("test/common/index.js")
      .env("NODE_SKIP_FLAG_CHECK", "1")
      .env("NO_COLOR", "1")
      .piped_output()
      .output();
    if let Err(err) = warm {
      test_util::eprintln!("node_compat: warming the shared DENO_DIR: {err}");
    }
    _ = SHARED_DENO_DIR.set(dir.clone());
    Self(Some(dir))
  }
}

impl Drop for SharedDenoDir {
  fn drop(&mut self) {
    if let Some(dir) = self.0.take() {
      // the static's clone keeps the directory alive; remove it by hand
      _ = std::fs::remove_dir_all(dir.path());
    }
  }
}

const TEST_ARGS: &[&str] =
  &["test", "-A", "--quiet", "--unsafe-proto", "--no-check"];

/// Per-platform value: either a boolean (true = enabled, false = disabled)
/// or an object describing an expected failure.
///
/// Uses `#[serde(untagged)]` so that config.jsonc can use both
/// `"windows": false` (boolean) and `"windows": { "exitCode": 1 }` (object).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum PlatformExpectation {
  Enabled(bool),
  ExpectedFailure(ExpectedFailure),
}

/// Describes an expected test failure: the exit code and/or output pattern.
#[derive(Debug, Clone, Default, Deserialize)]
struct ExpectedFailure {
  #[serde(rename = "exitCode")]
  exit_code: Option<i32>,
  output: Option<String>,
}

/// Configuration for a single test from config.jsonc
///
/// Platform fields (`windows`, `darwin`, `linux`) accept:
///   - `false` — skip the test on that OS
///   - `true` (or omit) — run normally; expected to pass
///   - `{ "exitCode": N, "output": "pattern with [WILDCARD]" }` — run the test
///     but expect it to fail with the given exit code / output
///
/// Top-level `exitCode` and `output` apply to **all** platforms unless a
/// platform-specific entry overrides them.
#[derive(Debug, Clone, Default, Deserialize)]
struct TestConfig {
  #[serde(default)]
  flaky: bool,
  /// When `true`, the test is skipped on all platforms. Requires `reason`.
  #[serde(default)]
  ignore: bool,
  windows: Option<PlatformExpectation>,
  darwin: Option<PlatformExpectation>,
  linux: Option<PlatformExpectation>,
  #[serde(rename = "linuxAarch64")]
  linux_aarch64: Option<PlatformExpectation>,
  #[serde(rename = "linuxX86_64")]
  linux_x86_64: Option<PlatformExpectation>,
  reason: Option<String>,
  /// Expected exit code for all platforms (overridden by per-platform config)
  #[serde(rename = "exitCode")]
  exit_code: Option<i32>,
  /// Expected output pattern (with [WILDCARD] support) for all platforms
  output: Option<String>,
  /// Per-test environment variables, layered on top of the runner's defaults.
  /// Used when a single Node test exercises a code path that needs a config
  /// override (e.g. `node_shared_openssl=1`) which would regress other tests
  /// if applied globally.
  env: Option<HashMap<String, String>>,
  /// Extra `deno run`/`deno test` CLI flags to append for this test only,
  /// appearing after the standard `RUN_ARGS`/`TEST_ARGS` and after any
  /// flags derived from the test source's `// Flags:` directive. Use
  /// sparingly - typically for security knobs like
  /// `--unsafely-ignore-certificate-errors` that one specific test
  /// requires and that we explicitly do not want every test to inherit.
  #[serde(rename = "extraDenoArgs", default)]
  extra_deno_args: Vec<String>,
  /// Overrides the per-test timeout (in milliseconds). Use sparingly - only
  /// for tests that are legitimately slow (e.g. `pummel/` tests that allocate
  /// and copy multi-gigabyte buffers), never to paper over a hang.
  #[serde(rename = "timeoutMs")]
  timeout_ms: Option<u64>,
  /// denext: runs the test with the sequential tests, one at a time, though
  /// it is not under `sequential/` or `pummel/`: a memory-heavy test (a leak
  /// test that fills the heap on purpose) whose peak beside others' gets the
  /// container killed for memory, taking its neighbours with it.
  #[serde(default)]
  sequential: bool,
  /// denext: the platforms where the test is expected to skip itself
  /// (`common.skip()`) because the platform or this build lacks the feature
  /// by design, with the reason. A bare string applies to every platform.
  /// Only labels the skip in the report: a test that skips itself is never
  /// counted as a pass, expected or not.
  #[serde(rename = "expectedSkip")]
  expected_skip: Option<ExpectedSkip>,
  /// denext: runs the test on a fresh, empty DENO_DIR of its own instead of
  /// the run's shared one (see [`SharedDenoDir`]). For a test whose outcome
  /// depends on what is (not) in DENO_DIR. A test whose `env` sets
  /// `DENO_DIR` gets that one.
  #[serde(rename = "isolatedDenoDir", default)]
  isolated_deno_dir: bool,
}

/// denext: `expectedSkip` in config.jsonc: one reason for every platform, or
/// a reason per platform.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum ExpectedSkip {
  All(String),
  PerPlatform {
    windows: Option<String>,
    darwin: Option<String>,
    linux: Option<String>,
  },
}

impl ExpectedSkip {
  fn reason_for_this_platform(&self) -> Option<&str> {
    match self {
      ExpectedSkip::All(reason) => Some(reason),
      ExpectedSkip::PerPlatform {
        windows,
        darwin,
        linux,
      } => match std::env::consts::OS {
        "windows" => windows.as_deref(),
        "macos" => darwin.as_deref(),
        "linux" => linux.as_deref(),
        _ => None,
      },
    }
  }
}

/// The full config.json structure
#[derive(Debug, Deserialize)]
struct NodeCompatConfig {
  tests: HashMap<String, TestConfig>,
}

/// Data attached to each collected test
#[derive(Debug, Clone)]
struct NodeCompatTestData {
  test_path: String,
}

fn main() {
  let ci_hash = test_util::hash::check_ci_hash("node_compat", |hasher| {
    let tests = test_util::tests_path();
    hasher
      .hash_dir(tests.join("node_compat"))
      .hash_dir(tests.join("util"))
      .hash_file(test_util::deno_exe_path())
      .hash_file(test_util::test_server_path());
  });
  if matches!(ci_hash, test_util::hash::CiHashStatus::Skip) {
    return;
  }

  let cli_args = parse_cli_args();
  let config = load_config();
  let cli_filter = file_test_runner::collection::parse_cli_arg_filter();
  let mut category = collect_all_tests();

  if let Some(filter) = &cli_filter {
    // With a filter, run any matching test from the full suite
    // e.g. `cargo test --test node_compat -- test-assert`
    category.filter_children(filter);
  } else if !cli_args.report {
    // Without a filter, only run tests listed in config.jsonc
    let config_tests: std::collections::HashSet<&str> =
      config.tests.keys().map(|s| s.as_str()).collect();
    category.children.retain(|child| match child {
      CollectedCategoryOrTest::Test(t) => {
        config_tests.contains(t.data.test_path.as_str())
      }
      _ => true,
    });
  }

  // Apply sharding if CI_SHARD_INDEX / CI_SHARD_TOTAL are set
  let category =
    if let Some(shard) = test_util::test_runner::ShardConfig::from_env() {
      test_util::test_runner::filter_to_shard(category, &shard)
    } else {
      category
    };

  if category.is_empty() {
    return;
  }

  // denext: one DENO_DIR for the run (removed at the end, a failure's
  // unwinding included)
  let _shared_deno_dir = SharedDenoDir::create();
  // denext: each test leads a process group of its own (so a timeout kills
  // its grandchildren too); those groups no longer get the terminal's
  // Ctrl+C, so the harness kills them on a signal and when it ends
  test_util::process::kill_process_trees_on_signal();
  let _kill_trees = KillProcessTreesOnDrop;

  // Partition into sequential and parallel tests.
  //
  // `pummel/` is upstream Node's stress suite: several of its tests allocate
  // multi-gigabyte buffers or spin the CPU deliberately. Running a handful of
  // them concurrently starves a CI runner badly enough that the machine stops
  // responding, so they get the same one-at-a-time treatment as `sequential/`.
  //
  // denext: a test marked `"sequential": true` in config.jsonc (a
  // memory-heavy leak test) runs with them too.
  const SEQUENTIAL_TEST_DIRS: &[&str] = &["sequential/", "pummel/"];
  let (sequential_category, parallel_category) = category.partition(|test| {
    SEQUENTIAL_TEST_DIRS
      .iter()
      .any(|dir| test.data.test_path.starts_with(dir))
      || config
        .tests
        .get(&test.data.test_path)
        .is_some_and(|c| c.sequential)
  });

  let parallelism = Parallelism::default();

  // denext: the per-test timeouts scale with the CPU each running test gets
  // (as Node's test.py and common.platformTimeout do): 1 on a runner with a
  // CPU or more per test, longer where tests share one, never unbounded.
  let cpus = test_util::test_runner::AvailableCpus::detect();
  let timeout_factor = test_util::test_runner::timeout_scale_factor(
    cpus.count,
    parallelism.max_parallelism().get(),
  );
  let sequential_timeout_factor =
    test_util::test_runner::timeout_scale_factor(cpus.count, 1);
  // and a test's deadline moves out by the time it is starved of CPU by
  // anything else on the host (sibling containers, other harnesses)
  let contention = CPU_CONTENTION
    .get_or_init(|| test_util::test_runner::CpuContention::detect(cpus.count));
  test_util::eprintln!(
    "node_compat: {:.2} CPU(s) ({}), {} test(s) at once: timeout factor {:.2} ({:.2} for the sequential tests); starved time from {}",
    cpus.count,
    cpus.source,
    parallelism.max_parallelism().get(),
    timeout_factor,
    sequential_timeout_factor,
    contention.describe(),
  );
  let flaky_test_tracker = Arc::new(FlakyTestTracker::default());

  // Shared state for collecting results
  let results: Arc<Mutex<HashMap<String, CollectedResult>>> =
    Arc::new(Mutex::new(HashMap::new()));

  let reporter = test_util::test_runner::get_test_reporter(
    "node_compat",
    flaky_test_tracker.clone(),
  );

  let config = Arc::new(config);
  let all_tests_flaky = *IS_CI && !cli_args.report;

  // Run sequential tests with parallelism=1
  let sequential_summary = file_test_runner::run_tests_summary(
    &sequential_category,
    RunOptions {
      parallelism: file_test_runner::Parallelism::from_usize(1),
      reporter: reporter.clone(),
    },
    {
      let cli_args = cli_args.clone();
      let config = config.clone();
      let flaky_test_tracker = flaky_test_tracker.clone();
      let results = results.clone();
      move |test| {
        let test_config = config.tests.get(&test.data.test_path);
        run_maybe_flaky_test(
          &test.name,
          test_config.is_some_and(|c| c.flaky) || all_tests_flaky,
          &flaky_test_tracker,
          None,
          || {
            run_test(
              &cli_args,
              test,
              test_config,
              &results,
              sequential_timeout_factor,
            )
          },
        )
      }
    },
  );
  // denext (DENEXT.md item 451): the parallel tests run even when a
  // sequential one failed, so one run lists every failure (the forced
  // kernel sandbox beds compare the whole list); both are checked below

  // Run parallel tests
  let summary = file_test_runner::run_tests_summary(
    &parallel_category,
    RunOptions {
      parallelism: parallelism.max_parallelism(),
      reporter: reporter.clone(),
    },
    {
      let flaky_test_tracker = flaky_test_tracker.clone();
      let results = results.clone();
      let cli_args = cli_args.clone();
      let config = config.clone();
      move |test| {
        let test_config = config.tests.get(&test.data.test_path);
        run_maybe_flaky_test(
          &test.name,
          test_config.is_some_and(|c| c.flaky) || all_tests_flaky,
          &flaky_test_tracker,
          Some(&parallelism),
          || run_test(&cli_args, test, test_config, &results, timeout_factor),
        )
      }
    },
  );

  if !cli_args.report {
    sequential_summary.panic_on_failures();
    summary.panic_on_failures();
  } else if std::env::var("CI").is_ok() {
    report::generate_report(&results.lock().unwrap());
  }
  if let test_util::hash::CiHashStatus::RunThenCommit(pending) = ci_hash {
    pending.commit();
  }
}

#[derive(Clone)]
struct CliArgs {
  inspect_brk: bool,
  inspect_wait: bool,
  report: bool,
}

// Run with: `cargo test --test node_compat -- <filter>`
// For example: `cargo test --test node_compat -- test-assert`
// Debug with: `cargo test --test node_compat -- test-assert --inspect-brk`
fn parse_cli_args() -> CliArgs {
  let mut inspect_brk = false;
  let mut inspect_wait = false;
  let mut report = false;

  for arg in std::env::args() {
    match arg.as_str() {
      "--inspect-brk" => inspect_brk = true,
      "--inspect-wait" => inspect_wait = true,
      "--report" => report = true,
      _ => {}
    }
  }

  CliArgs {
    inspect_brk,
    inspect_wait,
    report,
  }
}

fn load_config() -> NodeCompatConfig {
  let config_path = tests_path().join("node_compat").join("config.jsonc");
  let config_content = std::fs::read_to_string(&config_path).unwrap();
  jsonc_parser::parse_to_serde_value(&config_content, &Default::default())
    .unwrap()
}

// Directories that don't contain runnable tests
// from https://github.com/denoland/std/pull/2787#discussion_r1001237016
//
// `async-hooks/` is collected: it is the `node:async_hooks` suite, and only the
// tests listed in config.jsonc run without a filter.
const IGNORED_TEST_DIRS: &[&str] = &[
  "addons",
  "benchmark",
  "cctest",
  "common",
  "doctool",
  "embedding",
  "fixtures",
  "fuzzers",
  "js-native-api",
  "known_issues",
  "node-api",
  "overlapped-checker",
  "testpy",
  "tick-processor",
  "tools",
  "v8-updates",
  "wpt",
];

/// Collect all test files from the suite directory.
fn collect_all_tests() -> CollectedTestCategory<NodeCompatTestData> {
  ensure_dir_fixtures();
  let suite_dir = suite_test_dir();
  let mut children = Vec::new();

  // Scan all subdirectories in the test suite
  for subdir_entry in std::fs::read_dir(&suite_dir).unwrap().flatten() {
    let subdir_name = match subdir_entry.file_name().to_str() {
      Some(name) => name.to_string(),
      None => continue,
    };

    // Skip hidden directories (includes .tmp*)
    if subdir_name.starts_with('.') {
      continue;
    }

    // Skip directories that don't contain runnable tests
    if IGNORED_TEST_DIRS.contains(&subdir_name.as_str()) {
      continue;
    }

    if !subdir_entry.file_type().is_ok_and(|t| t.is_dir()) {
      continue;
    }

    // Recursively collect test files from this subdirectory
    collect_test_files_recursive(
      &subdir_entry.path(),
      &subdir_name,
      &mut children,
    );
  }

  wrap_in_category(children)
}

fn collect_test_files_recursive(
  dir: &std::path::Path,
  relative_prefix: &str,
  children: &mut Vec<CollectedCategoryOrTest<NodeCompatTestData>>,
) {
  for entry in std::fs::read_dir(dir).unwrap().flatten() {
    let file_name = match entry.file_name().to_str() {
      Some(name) => name.to_string(),
      None => continue,
    };

    // Skip hidden files/directories
    if file_name.starts_with('.') {
      continue;
    }

    let file_type = match entry.file_type() {
      Ok(ft) => ft,
      Err(_) => continue,
    };

    if file_type.is_dir() {
      // Recurse into subdirectory
      let new_prefix = format!("{}/{}", relative_prefix, file_name);
      collect_test_files_recursive(&entry.path(), &new_prefix, children);
    } else {
      // Only include test-*.{js,mjs,cjs,ts} files
      if !file_name.starts_with("test-") {
        continue;
      }
      if !file_name.ends_with(".js")
        && !file_name.ends_with(".mjs")
        && !file_name.ends_with(".cjs")
        && !file_name.ends_with(".ts")
      {
        continue;
      }

      let test_name = format!("{}/{}", relative_prefix, file_name);
      children.push(create_collected_test(&test_name));
    }
  }
}

fn suite_test_dir() -> std::path::PathBuf {
  tests_path()
    .join("node_compat/runner/suite/test")
    .to_path_buf()
}

/// Restore directory-only fixtures that git can't track.
///
/// The vendored Node.js suite contains a few empty directories that the
/// individual tests rely on (e.g. `test/fixtures/wasi/subdir` is asserted
/// by `test-wasi-readdir.js`). Git does not preserve empty directories on
/// checkout, so we recreate them here before the runner enumerates tests.
fn ensure_dir_fixtures() {
  let suite = suite_test_dir();
  // Extend this when more directory-only fixtures are needed.
  let p = suite.join("fixtures/wasi/subdir");
  if !p.exists() {
    let _ = std::fs::create_dir_all(&p);
  }
}

fn create_collected_test(
  test_name: &str,
) -> CollectedCategoryOrTest<NodeCompatTestData> {
  let test_file_path = suite_test_dir().join(test_name);
  let full_name = format!("node_compat::{}", test_name.replace('/', "::"));

  CollectedCategoryOrTest::Test(CollectedTest {
    name: full_name,
    path: test_file_path,
    line_and_column: None,
    data: NodeCompatTestData {
      test_path: test_name.to_string(),
    },
  })
}

fn wrap_in_category(
  children: Vec<CollectedCategoryOrTest<NodeCompatTestData>>,
) -> CollectedTestCategory<NodeCompatTestData> {
  CollectedTestCategory {
    name: "node_compat".to_string(),
    path: tests_path().join("node_compat").to_path_buf(),
    children,
  }
}

fn platform_expectation(config: &TestConfig) -> Option<&PlatformExpectation> {
  let os = std::env::consts::OS;
  let arch = std::env::consts::ARCH;
  match (os, arch) {
    ("linux", "aarch64") => {
      config.linux_aarch64.as_ref().or(config.linux.as_ref())
    }
    ("linux", "x86_64") => {
      config.linux_x86_64.as_ref().or(config.linux.as_ref())
    }
    _ => match os {
      "windows" => config.windows.as_ref(),
      "linux" => config.linux.as_ref(),
      "macos" => config.darwin.as_ref(),
      _ => None,
    },
  }
}

fn should_ignore(config: &TestConfig) -> Option<&str> {
  if config.ignore {
    return Some(
      config
        .reason
        .as_deref()
        .expect("tests with `ignore: true` must have a `reason`"),
    );
  }
  if let Some(PlatformExpectation::Enabled(false)) =
    platform_expectation(config)
  {
    let os = std::env::consts::OS;
    return Some(config.reason.as_deref().unwrap_or(match os {
      "windows" => "disabled on windows",
      "linux" => "disabled on linux",
      "macos" => "disabled on macos",
      _ => "disabled on this platform",
    }));
  }
  None
}

/// Resolve the expected-failure expectation for the current platform.
///
/// Returns `Some(ExpectedFailure)` if the test is expected to fail
/// (either from a platform-specific object or from top-level fields),
/// or `None` if the test is expected to pass.
fn resolve_expected_failure(config: &TestConfig) -> Option<ExpectedFailure> {
  // 1. Platform-specific object takes precedence
  if let Some(PlatformExpectation::ExpectedFailure(ef)) =
    platform_expectation(config)
  {
    return Some(ef.clone());
  }

  // 2. Fall back to top-level exitCode / output
  if config.exit_code.is_some() || config.output.is_some() {
    return Some(ExpectedFailure {
      exit_code: config.exit_code,
      output: config.output.clone(),
    });
  }

  None
}

fn uses_node_test_module(source: &str) -> bool {
  source.contains("'node:test'") || source.contains("\"node:test\"")
}

/// Node's permission-model flags on a test's `// Flags:` line. denext: they
/// map onto Deno's permission flags in place of `-A` (see
/// `node_shim::node_permission_flags`).
const NODE_PERMISSION_FLAGS: &[&str] = &[
  "--permission",
  "--experimental-permission",
  "--permission-audit",
  "--allow-fs-read",
  "--allow-fs-write",
  "--allow-fs-vfs",
  "--allow-child-process",
  "--allow-worker",
  "--allow-wasi",
  "--allow-addons",
  "--allow-net",
  "--allow-inspector",
  "--allow-ffi",
  "--allow-openssl-store",
];

fn is_node_permission_flag(flag: &str) -> bool {
  let name = flag.split('=').next().unwrap_or(flag);
  NODE_PERMISSION_FLAGS.contains(&name)
}

/// The flags a test's `// Flags:` line asks for, sorted by where they go.
#[derive(Default)]
struct TestFlags {
  v8_flags: Vec<String>,
  node_options: Vec<String>,
  deno_args: Vec<String>,
  /// denext: Node permission-model flags (`--permission`, `--allow-fs-read=`,
  /// ...), handed to `node_shim::node_permission_flags`.
  permission_flags: Vec<String>,
}

fn parse_flags(source: &str) -> TestFlags {
  let mut v8_flags = Vec::new();
  let mut node_options = Vec::new();
  let mut deno_args = Vec::new();
  let mut permission_flags = Vec::new();

  let re = Regex::new(r"^// Flags: (.+)$").unwrap();
  for line in source.lines() {
    if let Some(captures) = re.captures(line) {
      let flags_str = captures.get(1).unwrap().as_str();
      let mut loader_next = false;
      let mut condition_next = false;
      for flag in flags_str.split_whitespace() {
        // denext: `--experimental-loader <module>` goes in NODE_OPTIONS, which
        // the runtime reads whatever the subcommand.
        if loader_next {
          loader_next = false;
          node_options.push(format!("--experimental-loader={flag}"));
          continue;
        }
        if condition_next {
          condition_next = false;
          deno_args.push(format!("--conditions={flag}"));
          continue;
        }
        if flag == "-C" || flag == "--conditions" {
          condition_next = true;
          continue;
        }
        if flag.starts_with("--conditions=") {
          deno_args.push(flag.to_string());
          continue;
        }
        if flag == "--experimental-loader" || flag == "--loader" {
          loader_next = true;
          continue;
        }
        if flag.starts_with("--experimental-loader=")
          || flag.starts_with("--loader=")
        {
          node_options.push(flag.to_string());
          continue;
        }
        // V8 treats `--foo-bar` and `--foo_bar` as the same flag, and Node's
        // test suite uses both spellings interchangeably. Normalize underscores
        // to hyphens before matching so we don't have to enumerate both forms.
        let normalized = if flag.starts_with("--") {
          flag.replace('_', "-")
        } else {
          flag.to_string()
        };
        if is_node_permission_flag(&normalized) {
          permission_flags.push(flag.to_string());
          continue;
        }
        match normalized.as_str() {
          "--expose-externalize-string" => {
            v8_flags.push("--expose-externalize-string".to_string());
          }
          "--expose-gc" => {
            v8_flags.push("--expose-gc".to_string());
          }
          "--js-immutable-arraybuffer" => {
            v8_flags.push("--js-immutable-arraybuffer".to_string());
          }
          "--minor-ms" => {
            v8_flags.push("--minor-ms".to_string());
          }
          "--no-concurrent-array-buffer-sweeping" => {
            v8_flags.push("--no-concurrent-array-buffer-sweeping".to_string());
          }
          "--no-warnings" => {
            node_options.push("--no-warnings".to_string());
          }
          "--pending-deprecation" => {
            node_options.push("--pending-deprecation".to_string());
          }
          "--expose-internals" | "--expose_internals" => {
            node_options.push("--expose-internals".to_string());
          }
          "--experimental-vfs"
          | "--no-experimental-vfs"
          | "--experimental-bench"
          | "--no-experimental-bench" => {
            node_options.push(flag.to_string());
          }
          "--preserve-symlinks"
          | "--preserve-symlinks-main"
          | "--no-experimental-require-module"
          | "--experimental-require-module"
          | "--experimental-import-text"
          | "--no-experimental-import-text" => {
            node_options.push(flag.to_string());
          }
          n if n.starts_with("--trace-require-module=") => {
            node_options.push(flag.to_string());
          }
          "--network-family-autoselection"
          | "--no-network-family-autoselection"
          | "--enable-network-family-autoselection" => {
            node_options.push(flag.to_string());
          }
          n if n
            .starts_with("--network-family-autoselection-attempt-timeout=") =>
          {
            node_options.push(flag.to_string());
          }
          "--tls-min-v1.0"
          | "--tls-min-v1.1"
          | "--tls-min-v1.2"
          | "--tls-min-v1.3"
          | "--tls-max-v1.2"
          | "--tls-max-v1.3"
          | "--use-bundled-ca"
          | "--no-use-bundled-ca"
          | "--use-openssl-ca"
          | "--no-use-openssl-ca"
          | "--use-system-ca"
          | "--no-use-system-ca" => {
            node_options.push(flag.to_string());
          }
          n if n.starts_with("--dns-result-order=") => {
            node_options.push(flag.to_string());
          }
          // node:http reads these from NODE_OPTIONS.
          "--insecure-http-parser" | "--no-insecure-http-parser" => {
            node_options.push(flag.to_string());
          }
          n if n.starts_with("--max-http-header-size=") => {
            node_options.push(flag.to_string());
          }
          "--allow-natives-syntax" => {
            v8_flags.push("--allow-natives-syntax".to_string());
          }
          "--experimental-shadow-realm" => {
            v8_flags.push("--harmony-shadow-realm".to_string());
          }
          n if n.starts_with("--title=") => {
            node_options.push(flag.to_string());
          }
          // denext: the diagnostic report's options, which the node shim
          // also passes in NODE_OPTIONS.
          n if n.starts_with("--report-") => {
            node_options.push(n.to_string());
          }
          // Inspector tests opt in to the inspector via `--inspect=PORT`
          // (commonly `--inspect=0` to pick a random port). Forward to
          // Deno, normalizing the bare port form to `127.0.0.1:PORT` since
          // Deno's CLI expects `host:port`.
          n if n == "--inspect" || n.starts_with("--inspect=") => {
            let mapped = match n.strip_prefix("--inspect=") {
              None | Some("") => "--inspect=127.0.0.1:0".to_string(),
              Some(rest) if rest.chars().all(|c| c.is_ascii_digit()) => {
                format!("--inspect=127.0.0.1:{}", rest)
              }
              Some(rest) => format!("--inspect={}", rest),
            };
            deno_args.push(mapped);
          }
          "--experimental-network-inspection" => {
            // Deno emits Network.* events when the inspector is attached;
            // no separate opt-in flag.
          }
          _ => {}
        }
      }
      break; // Only process the first Flags: line
    }
  }

  TestFlags {
    v8_flags,
    node_options,
    deno_args,
    permission_flags,
  }
}

fn truncate_output(output: &str, max_len: usize) -> String {
  if output.len() > max_len {
    format!("{} ...", &output[..output.floor_char_boundary(max_len)])
  } else {
    output.to_string()
  }
}

/// Common setup for running a node compat test (shared between PTY and piped paths).
struct TestSetup {
  test_suite_path: PathRef,
  uses_node_test: bool,
  args: Vec<String>,
  env_vars: HashMap<String, String>,
  timeout: Duration,
  /// denext: the timeout as written, before scaling by the CPU per test
  written_timeout: Duration,
  /// denext: a fresh DENO_DIR for this test instead of the shared one
  isolated_deno_dir: bool,
}

impl TestSetup {
  fn new(
    cli_args: &CliArgs,
    data: &NodeCompatTestData,
    test_config: Option<&TestConfig>,
    timeout_factor: f64,
  ) -> Self {
    let test_suite_path = tests_path().join("node_compat/runner/suite");
    let test_path = format!("test/{}", data.test_path);
    let full_test_path = test_suite_path.join(&test_path);

    let source = full_test_path.read_to_string();
    let uses_node_test = uses_node_test_module(&source);
    let TestFlags {
      v8_flags,
      mut node_options,
      deno_args: extra_deno_args,
      permission_flags,
    } = parse_flags(&source);

    let mut args: Vec<String> = if uses_node_test {
      TEST_ARGS.iter().map(|s| s.to_string()).collect()
    } else {
      RUN_ARGS.iter().map(|s| s.to_string()).collect()
    };
    // denext: under Node's `--permission`, the test gets the Deno grants its
    // flags map to instead of `-A`, and the flags in NODE_OPTIONS for
    // `process.permission`, as the node shim launches such a script.
    if let Some((permission_args, permission_options)) =
      node_shim::node_permission_flags(&permission_flags)
    {
      args.retain(|arg| arg != "-A");
      args.splice(1..1, permission_args);
      node_options.extend(permission_options);
    }

    if !v8_flags.is_empty() {
      args.push(format!("--v8-flags={}", v8_flags.join(",")));
    }
    for arg in &extra_deno_args {
      args.push(arg.clone());
    }
    // Per-test extra args from config.jsonc, e.g. security knobs that
    // only one specific test needs.
    if let Some(extra) = test_config {
      for arg in &extra.extra_deno_args {
        args.push(arg.clone());
      }
    }
    // denext: tells a whole-test `common.skip()` from a one-case
    // `common.printSkipMessage()` (see self_skip_reason). `deno test` hides
    // the skip line anyway, so node:test files go without it.
    if !uses_node_test {
      args.push("--preload".to_string());
      args.push(
        tests_path()
          .join("node_compat/skip_probe_preload.mjs")
          .to_string(),
      );
    }
    if cli_args.inspect_brk {
      args.push("--inspect-brk".to_string());
    }
    if cli_args.inspect_wait {
      args.push("--inspect-wait".to_string());
    }
    args.push(test_path.clone());

    let serial_id = TEST_SERIAL_ID.fetch_add(1, Ordering::SeqCst);

    let mut env_vars = HashMap::new();
    env_vars.insert("NODE_TEST_KNOWN_GLOBALS".to_string(), "0".to_string());
    env_vars.insert("NODE_SKIP_FLAG_CHECK".to_string(), "1".to_string());
    env_vars.insert("NODE_OPTIONS".to_string(), node_options.join(" "));
    env_vars.insert("NO_COLOR".to_string(), "1".to_string());
    env_vars.insert("TEST_SERIAL_ID".to_string(), serial_id.to_string());
    if std::env::var("TERM").as_deref() == Ok("dumb") {
      env_vars.insert("TERM".to_string(), "".to_string());
    }

    // Per-test env overrides win over the defaults above.
    if let Some(extra) = test_config.and_then(|c| c.env.as_ref()) {
      for (key, value) in extra {
        env_vars.insert(key.clone(), value.clone());
      }
    }

    let timeout =
      Duration::from_millis(test_config.and_then(|c| c.timeout_ms).unwrap_or(
        if cfg!(target_os = "macos") {
          20_000
        } else {
          10_000
        },
      ));
    let written_timeout = timeout;
    // denext: scaled by the CPU per running test (1 when uncontended)
    let timeout =
      test_util::test_runner::scale_timeout(timeout, timeout_factor);

    let isolated_deno_dir = test_config.is_some_and(|c| c.isolated_deno_dir)
      || env_vars.contains_key("DENO_DIR");

    TestSetup {
      test_suite_path,
      uses_node_test,
      args,
      env_vars,
      timeout,
      written_timeout,
      isolated_deno_dir,
    }
  }

  fn run_piped(&self) -> (bool, String, Option<i32>) {
    /// How long the rest of a test's output is waited for once the test
    /// has exited.
    const OUTPUT_END_GRACE: Duration = Duration::from_secs(2);

    let mut cmd = match SHARED_DENO_DIR.get() {
      Some(shared) if !self.isolated_deno_dir => {
        util::deno_cmd_with_deno_dir(shared)
      }
      _ => util::deno_cmd(),
    }
    .disable_diagnostic_logging()
    // denext: the test and everything it starts form one tree, killed on
    // a timeout and when the test ends (see `util::process::ProcessTree`)
    .own_process_group();
    cmd = cmd.current_dir(&self.test_suite_path);
    for arg in &self.args {
      cmd = cmd.arg(arg);
    }
    for (key, value) in &self.env_vars {
      cmd = cmd.env(key, value);
    }

    let contention = CPU_CONTENTION
      .get()
      .unwrap_or(&test_util::test_runner::CpuContention::None);
    let mark = contention.mark();
    let mut child = cmd.piped_output().spawn().unwrap();
    // denext: the output is read as it comes, so a test that times out
    // still shows what it printed (a hang is told from slowness), even when
    // a grandchild keeps the pipes open after the kill
    let stdout = util::process::OutputCapture::new(child.stdout.take());
    let stderr = util::process::OutputCapture::new(child.stderr.take());
    let tree = util::process::ProcessTree::new(&child);
    let rx = tree.wait_in_thread(child);

    // the written (CPU-scaled) timeout plus the time the test was starved
    // of CPU (8 times the written timeout in all, at most), re-read at each
    // deadline until it holds
    let status = loop {
      let deadline =
        contention.deadline(&mark, self.timeout, self.written_timeout);
      let now = std::time::Instant::now();
      if now >= deadline {
        break None;
      }
      match rx.recv_timeout(deadline - now) {
        Ok(status) => break Some(status),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break None,
      }
    };
    match status {
      Some(Ok(status)) => {
        // denext: the tree was killed before the status was sent, so the
        // pipes are at their end, unless a process that left the tree's
        // process group (a `detached: true` grandchild) still holds one:
        // the rest of the output is waited for only this long, where a
        // join of the reader threads waited for that process to end
        let end_by = std::time::Instant::now() + OUTPUT_END_GRACE;
        stdout.wait_for_end(end_by);
        stderr.wait_for_end(end_by);
        let success = status.success();
        let exit_code = status.code();
        let mut output_str = format!("{}\n{}", stdout.text(), stderr.text());
        // denext: how a failed run ended, so a process that died without a
        // word (a signal, an abort) is told apart from one that exited
        if !success {
          output_str.push_str(&format!("\n[{}]", describe_status(&status)));
        }
        (success, output_str, exit_code)
      }
      Some(Err(err)) => {
        (false, format!("Failed to wait for the test: {err}"), None)
      }
      None => {
        tree.kill();
        // what was printed before the kill (and in a moment after it)
        let _ = rx.recv_timeout(Duration::from_secs(2));
        let elapsed = mark.elapsed();
        let starved = contention.starved_since(&mark);
        let output_str = format!(
          "Test timed out after {}ms (written timeout {}ms, {}ms scaled, {}ms of the run starved of CPU)\n--- output before the timeout ---\n{}\n{}",
          elapsed.as_millis(),
          self.written_timeout.as_millis(),
          self.timeout.as_millis(),
          starved.as_millis(),
          stdout.text(),
          stderr.text(),
        );
        (false, output_str, None)
      }
    }
  }

  fn run_pty(&self) -> (bool, String, Option<i32>) {
    let deno_exe = util::deno_exe_path();
    let args: Vec<&str> = self.args.iter().map(|s| s.as_str()).collect();

    // PTY needs the full environment (inherit + our overrides)
    let mut env_vars = self.env_vars.clone();
    for (key, value) in std::env::vars() {
      env_vars.entry(key).or_insert(value);
    }

    let pty_output = util::pty::run_in_pty(
      deno_exe.as_path(),
      &args,
      self.test_suite_path.as_path(),
      Some(env_vars),
      self.timeout,
    );

    let output_text = String::from_utf8_lossy(&pty_output.output).to_string();
    let success = pty_output.exit_code == Some(0);
    (success, output_text, pty_output.exit_code)
  }

  fn debugging_command_text(&self) -> String {
    let node_options = self
      .env_vars
      .get("NODE_OPTIONS")
      .map(|s| s.as_str())
      .unwrap_or("");
    let args_str = self
      .args
      .iter()
      .map(|a| {
        if a.contains(' ') {
          format!("'{}'", a)
        } else {
          a.clone()
        }
      })
      .collect::<Vec<_>>()
      .join(" ");
    // Surface any test-specific env vars (set via TestConfig.env) so the
    // copy-pasted command reproduces the failure faithfully.
    let well_known: &[&str] = &[
      "NODE_TEST_KNOWN_GLOBALS",
      "NODE_SKIP_FLAG_CHECK",
      "NODE_OPTIONS",
      "NO_COLOR",
      "TEST_SERIAL_ID",
    ];
    let mut extras = self
      .env_vars
      .iter()
      .filter(|(k, _)| !well_known.contains(&k.as_str()))
      .map(|(k, v)| format!("{}='{}'", k, v.replace("'", "\\'")))
      .collect::<Vec<_>>();
    extras.sort();
    let extras_str = if extras.is_empty() {
      String::new()
    } else {
      format!("{} ", extras.join(" "))
    };
    format!(
      "Command: {}",
      deno_terminal::colors::gray(format!(
        "{}NODE_TEST_KNOWN_GLOBALS=0 NODE_SKIP_FLAG_CHECK=1 NODE_OPTIONS='{}' deno {}",
        extras_str,
        node_options.replace("'", "\\'"),
        args_str,
      ))
    )
  }
}

/// Written to stderr by skip_probe_preload.mjs when the test exited through
/// `common.skip()`.
const COMMON_SKIP_MARKER: &str =
  "denext-node-compat: exited through common.skip()";

/// denext: why a test that exited 0 skipped itself, if it did.
///
/// Node's `common.skip(msg)` prints `1..0 # Skipped: <msg>` and exits 0.
/// `common.printSkipMessage(msg)` prints the same line for one case of a
/// test that goes on to run (and pass) the others, so the line alone does not
/// make a skip: the run counts as one only when skip_probe_preload.mjs saw
/// the process exit through `common.skip()`. A test run under `deno test`
/// (one that imports `node:test`) has its pre-test output hidden by
/// `--quiet`, so the line never shows: there a file that exited before any
/// test ran (`0 passed | 0 failed` after Deno's "called `Deno.exit(0)` from
/// outside any test" note) skipped itself.
fn self_skip_reason(output: &str, uses_node_test: bool) -> Option<String> {
  static SKIP_LINE: std::sync::LazyLock<Regex> =
    std::sync::LazyLock::new(|| {
      Regex::new(r"(?m)^1\.\.0 # Skipped:[ \t]*(.*?)\r?$").unwrap()
    });
  // common.skip() prints its line and exits at once, so the last skip line
  // is the one it printed.
  if output.contains(COMMON_SKIP_MARKER)
    && let Some(captures) = SKIP_LINE.captures_iter(output).last()
  {
    let message = captures.get(1).map(|m| m.as_str().trim()).unwrap_or("");
    return Some(if message.is_empty() {
      "(no reason given)".to_string()
    } else {
      message.to_string()
    });
  }
  if uses_node_test
    && output.contains("called `Deno.exit(0)` from outside any test")
    && output.contains("| 0 passed | 0 failed")
  {
    return Some("exited before any test ran".to_string());
  }
  None
}

fn make_collected_result(
  success: bool,
  output_text: &str,
  uses_node_test: bool,
  timeout: Duration,
  timed_out: bool,
  exit_code: Option<i32>,
) -> CollectedResult {
  if success {
    CollectedResult {
      passed: Some(true),
      error: None,
      uses_node_test,
      ignore_reason: None,
    }
  } else {
    CollectedResult {
      passed: Some(false),
      error: Some(ErrorInfo {
        code: exit_code,
        stderr: if output_text.is_empty() {
          None
        } else {
          Some(truncate_output(output_text, 2000))
        },
        timeout: if timed_out {
          Some(timeout.as_millis() as u64)
        } else {
          None
        },
        message: None,
      }),
      uses_node_test,
      ignore_reason: None,
    }
  }
}

fn run_test(
  cli_args: &CliArgs,
  test: &CollectedTest<NodeCompatTestData>,
  test_config: Option<&TestConfig>,
  results: &Arc<Mutex<HashMap<String, CollectedResult>>>,
  timeout_factor: f64,
) -> TestResult {
  let data = &test.data;

  // Check platform-specific ignores
  if let Some(reason) = test_config.and_then(|c| should_ignore(c)) {
    results.lock().unwrap().insert(
      data.test_path.clone(),
      CollectedResult {
        passed: None,
        error: None,
        uses_node_test: false,
        ignore_reason: Some(reason.to_string()),
      },
    );
    return TestResult::Ignored;
  }

  // Skip pseudo-tty tests when PTY is not supported (e.g., Windows CI)
  let is_pseudo_tty_test = data.test_path.starts_with("pseudo-tty/");
  if is_pseudo_tty_test && !util::pty::Pty::is_supported() {
    results.lock().unwrap().insert(
      data.test_path.clone(),
      CollectedResult {
        passed: None,
        error: None,
        uses_node_test: false,
        ignore_reason: Some("PTY not supported on this platform".to_string()),
      },
    );
    return TestResult::Ignored;
  }

  let setup = TestSetup::new(cli_args, data, test_config, timeout_factor);

  let (success, output_text, exit_code) = if is_pseudo_tty_test {
    setup.run_pty()
  } else {
    setup.run_piped()
  };

  let debugging_command_text = setup.debugging_command_text();

  // Check for expected failure configuration
  if let Some(ef) = test_config.and_then(resolve_expected_failure) {
    return handle_expected_failure(
      &ef,
      success,
      exit_code,
      setup.uses_node_test,
      &output_text,
      &debugging_command_text,
      &data.test_path,
      results,
    );
  }

  // denext: a test that skipped itself is a skip, not a pass. CI never fails
  // on one; `expectedSkip` marks the platforms where the skip is by design.
  if success
    && let Some(message) = self_skip_reason(&output_text, setup.uses_node_test)
  {
    let reason = match test_config
      .and_then(|c| c.expected_skip.as_ref())
      .and_then(|e| e.reason_for_this_platform())
    {
      Some(expected) => format!("expected skip ({expected}): {message}"),
      None => format!("skipped itself: {message}"),
    };
    if *file_test_runner::NO_CAPTURE {
      test_util::eprintln!("{}", debugging_command_text);
    }
    results.lock().unwrap().insert(
      data.test_path.clone(),
      CollectedResult {
        passed: None,
        error: None,
        uses_node_test: setup.uses_node_test,
        ignore_reason: Some(reason),
      },
    );
    return TestResult::Ignored;
  }

  let collected = make_collected_result(
    success,
    &output_text,
    setup.uses_node_test,
    setup.timeout,
    !success && output_text.starts_with("Test timed out"),
    exit_code,
  );

  results
    .lock()
    .unwrap()
    .insert(data.test_path.clone(), collected);

  if success {
    if *file_test_runner::NO_CAPTURE {
      test_util::eprintln!("{}", debugging_command_text);
    }
    TestResult::Passed { duration: None }
  } else {
    TestResult::Failed {
      duration: None,
      output: format!("{}\n{}", output_text, debugging_command_text)
        .into_bytes(),
    }
  }
}

/// Handle a test that has an expected-failure configuration.
///
/// Returns `Passed` when the test fails in the expected way (matching exit code
/// and/or output pattern), and `Failed` otherwise.
#[allow(clippy::too_many_arguments, reason = "all arguments are needed")]
fn handle_expected_failure(
  ef: &ExpectedFailure,
  success: bool,
  actual_exit_code: Option<i32>,
  uses_node_test: bool,
  output_text: &str,
  debugging_command_text: &str,
  test_path: &str,
  results: &Arc<Mutex<HashMap<String, CollectedResult>>>,
) -> TestResult {
  if success {
    // Test passed but was expected to fail
    results.lock().unwrap().insert(
      test_path.to_string(),
      CollectedResult {
        passed: Some(false),
        error: Some(ErrorInfo {
          code: actual_exit_code,
          stderr: None,
          timeout: None,
          message: Some("expected test to fail but it passed".to_string()),
        }),
        uses_node_test,
        ignore_reason: None,
      },
    );
    return TestResult::Failed {
      duration: None,
      output: format!(
        "Test was expected to fail but passed\n{}",
        debugging_command_text
      )
      .into_bytes(),
    };
  }

  // When exitCode/output are omitted, any value is accepted.
  let exit_code_matches =
    ef.exit_code.is_none_or(|ec| actual_exit_code == Some(ec));
  let output_matches = ef.output.as_ref().is_none_or(|pattern| {
    util::wildcard_match_detailed(pattern, output_text).is_success()
  });

  if exit_code_matches && output_matches {
    // Failed as expected — treat as a pass
    results.lock().unwrap().insert(
      test_path.to_string(),
      CollectedResult {
        passed: Some(true),
        error: None,
        uses_node_test,
        ignore_reason: None,
      },
    );
    if *file_test_runner::NO_CAPTURE {
      test_util::eprintln!("{}", debugging_command_text);
    }
    return TestResult::Passed { duration: None };
  }

  // Failed, but not in the expected way
  let mut mismatch_details = String::new();
  if !exit_code_matches {
    mismatch_details.push_str(&format!(
      "Exit code mismatch: expected {:?}, got {:?}\n",
      ef.exit_code, actual_exit_code
    ));
  }
  if !output_matches {
    let match_result = ef
      .output
      .as_ref()
      .map(|pattern| util::wildcard_match_detailed(pattern, output_text));
    if let Some(util::WildcardMatchResult::Fail(detail)) = match_result {
      mismatch_details
        .push_str(&format!("Output mismatch detail:\n{}\n", detail));
    } else {
      mismatch_details.push_str("Output did not match expected pattern\n");
    }
  }

  results.lock().unwrap().insert(
    test_path.to_string(),
    CollectedResult {
      passed: Some(false),
      error: Some(ErrorInfo {
        code: actual_exit_code,
        stderr: Some(truncate_output(output_text, 2000)),
        timeout: None,
        message: Some(mismatch_details.clone()),
      }),
      uses_node_test,
      ignore_reason: None,
    },
  );
  TestResult::Failed {
    duration: None,
    output: format!(
      "Test failed but not in the expected way:\n{}\nActual output:\n{}\n{}",
      mismatch_details, output_text, debugging_command_text
    )
    .into_bytes(),
  }
}

/// denext: how a test's process ended, for a failure report: its exit code,
/// or (Unix) the signal that ended it and whether it dumped core.
fn describe_status(status: &std::process::ExitStatus) -> String {
  if let Some(code) = status.code() {
    return format!("exit code {code}");
  }
  #[cfg(unix)]
  {
    use std::os::unix::process::ExitStatusExt;
    if let Some(signal) = status.signal() {
      return format!(
        "killed by signal {signal}{}",
        if status.core_dumped() {
          " (core dumped)"
        } else {
          ""
        }
      );
    }
  }
  format!("{status}")
}
