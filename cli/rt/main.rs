// Copyright 2018-2026 the Deno authors. MIT license.

fn init_build_info() {
  let s = deno_build_info::SEED;
  deno_lib::version::init_build_info(deno_lib::version::BuildInfoSeed {
    deno_version: s.deno_version,
    upstream_deno_version: s.upstream_deno_version,
    git_commit_hash: s.git_commit_hash,
    git_commit_hash_short: s.git_commit_hash_short,
    is_canary: s.is_canary,
    is_rc: s.is_rc,
    denext_version: s.denext_version,
    denort_sha256s: s.denort_sha256s,
    denort_slim_sha256s: s.denort_slim_sha256s,
    profile: s.profile,
    target: s.target,
  });
}

pub fn main() {
  // We have a lib.rs and main.rs in order to be able
  // to run tests without building a binary on the CI.
  //
  // Prefer to keep this file simple and mostly empty.
  init_build_info();
  denort::main()
}
