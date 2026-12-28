// Copyright 2018-2026 the Deno authors. MIT license.

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;

use file_test_runner::RunOptions;
use file_test_runner::TestResult;
use file_test_runner::collection::CollectedTest;
use file_test_runner::collection::CollectedTestCategory;
use test_util::TestMacroCase;
use test_util::test_runner::FlakyTestTracker;
use test_util::test_runner::Parallelism;
use test_util::test_runner::run_maybe_flaky_test;

pub fn run_integration_suite(suite_name: &str, module_path: &str, file: &str) {
  let ci_hash = test_util::hash::check_ci_hash(suite_name, |hasher| {
    let tests = test_util::tests_path();
    hasher
      .hash_dir(tests.join("integration"))
      .hash_dir(tests.join("util"))
      .hash_dir(tests.join("testdata"))
      .hash_dir(tests.join("registry"))
      .hash_file(test_util::deno_exe_path())
      .hash_file(test_util::test_server_path())
      .hash_file(test_util::denort_exe_path());
  });
  if matches!(ci_hash, test_util::hash::CiHashStatus::Skip) {
    return;
  }

  let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
  let mut main_category: CollectedTestCategory<&'static TestMacroCase> =
    CollectedTestCategory {
      name: module_path.to_string(),
      path: PathBuf::from(file),
      children: Default::default(),
    };
  test_util::collect_and_filter_tests(&mut main_category);

  let main_category =
    if let Some(shard) = test_util::test_runner::ShardConfig::from_env() {
      test_util::test_runner::filter_to_shard(main_category, &shard)
    } else {
      main_category
    };

  if main_category.is_empty() {
    return; // no tests to run for the filter
  }

  let run_test = move |test: &CollectedTest<&'static TestMacroCase>,
                       flaky_test_tracker: &FlakyTestTracker,
                       parallelism: Option<&Parallelism>| {
    if test.data.ignore {
      return TestResult::Ignored;
    }
    let run_test = || {
      let _test_timeout_holder = test.data.timeout.map(|timeout_secs| {
        test_util::test_runner::with_timeout(
          test.name.clone(),
          std::time::Duration::from_secs(timeout_secs as u64),
        )
      });
      let (mut captured_output, result) =
        test_util::print::with_captured_output(|| {
          TestResult::from_maybe_panic_or_result(AssertUnwindSafe(|| {
            (test.data.func)();
            TestResult::Passed { duration: None }
          }))
        });
      match result {
        TestResult::Passed { .. } | TestResult::Ignored => result,
        TestResult::Failed { output, duration } => {
          if !captured_output.is_empty() {
            captured_output.push(b'\n');
          }
          captured_output.extend_from_slice(&output);
          TestResult::Failed {
            duration,
            output: captured_output,
          }
        }
        // no support for sub tests
        TestResult::SubTests { .. } => unreachable!(),
      }
    };
    run_maybe_flaky_test(
      &test.name,
      test.data.flaky || *test_util::IS_CI,
      flaky_test_tracker,
      parallelism,
      run_test,
    )
  };

  let (watcher_tests, main_tests) =
    main_category.partition(|t| t.name.contains("::watcher::"));

  // watcher tests are really flaky, so run them sequentially
  let flaky_test_tracker = Arc::new(FlakyTestTracker::default());
  let reporter = test_util::test_runner::get_test_reporter(
    suite_name,
    flaky_test_tracker.clone(),
  );
  if !watcher_tests.is_empty() {
    file_test_runner::run_tests(
      &watcher_tests,
      RunOptions {
        parallelism: file_test_runner::Parallelism::from_usize(1),
        reporter: reporter.clone(),
      },
      {
        let flaky_test_tracker = flaky_test_tracker.clone();
        move |test| run_test(test, &flaky_test_tracker, None)
      },
    );
  }
  if !main_tests.is_empty() {
    let parallelism = Parallelism::default();
    file_test_runner::run_tests(
      &main_tests,
      RunOptions {
        parallelism: parallelism.max_parallelism(),
        reporter: reporter.clone(),
      },
      move |test| run_test(test, &flaky_test_tracker, Some(&parallelism)),
    );
  }
  if let test_util::hash::CiHashStatus::RunThenCommit(pending) = ci_hash {
    pending.commit();
  }
}
