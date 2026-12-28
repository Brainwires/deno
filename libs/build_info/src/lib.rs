// Copyright 2026 the Denext authors. MIT license.

/// Build-time version, commit, and release pin metadata captured once in a
/// leaf crate so version/commit/pin bumps do not invalidate `deno_lib`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BuildInfoSeed {
  pub deno_version: &'static str,
  pub upstream_deno_version: &'static str,
  pub git_commit_hash: &'static str,
  pub git_commit_hash_short: &'static str,
  pub is_canary: bool,
  pub is_rc: bool,
  pub denext_version: Option<&'static str>,
  pub denort_sha256s: Option<&'static str>,
  pub denort_slim_sha256s: Option<&'static str>,
  pub profile: &'static str,
  pub target: &'static str,
}

pub const SEED: BuildInfoSeed = BuildInfoSeed {
  deno_version: env!("DENO_VERSION"),
  upstream_deno_version: env!("UPSTREAM_DENO_VERSION"),
  git_commit_hash: env!("GIT_COMMIT_HASH"),
  git_commit_hash_short: env!("GIT_COMMIT_HASH_SHORT"),
  is_canary: option_env!("DENO_CANARY").is_some(),
  is_rc: option_env!("DENO_RC").is_some(),
  denext_version: option_env!("DENEXT_VERSION"),
  denort_sha256s: option_env!("DENEXT_DENORT_SHA256S"),
  denort_slim_sha256s: option_env!("DENEXT_DENORT_SLIM_SHA256S"),
  profile: env!("PROFILE"),
  target: env!("TARGET"),
};
