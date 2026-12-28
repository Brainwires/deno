// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::sync::OnceLock;

use deno_runtime::deno_telemetry::OtelRuntimeConfig;

use crate::shared::ReleaseChannel;

pub fn otel_runtime_config() -> OtelRuntimeConfig {
  OtelRuntimeConfig {
    runtime_name: Cow::Borrowed("deno"),
    runtime_version: Cow::Borrowed(crate::version::DENO_VERSION_INFO.deno),
  }
}

const TYPESCRIPT: &str = "6.0.3";

/// Build-time version, commit, and release pin metadata provided by the
/// binary entrypoint (`deno_build_info::SEED`) before `DENO_VERSION_INFO` is
/// first read, so `deno_lib` stays decoupled from version bumps, git hashes,
/// and release pin environment variables.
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

const FALLBACK_BUILD_INFO_SEED: BuildInfoSeed = BuildInfoSeed {
  deno_version: "0.0.0-dev",
  upstream_deno_version: "0.0.0",
  git_commit_hash: "UNKNOWN",
  git_commit_hash_short: "UNKNOWN",
  is_canary: false,
  is_rc: false,
  denext_version: None,
  denort_sha256s: None,
  denort_slim_sha256s: None,
  profile: "debug",
  target: "unknown",
};

static BUILD_INFO_SEED: OnceLock<BuildInfoSeed> = OnceLock::new();

/// Initialize build metadata from the binary entrypoint's `deno_build_info::SEED`.
/// Subsequent calls are ignored.
pub fn init_build_info(seed: BuildInfoSeed) {
  let _ = BUILD_INFO_SEED.set(seed);
}

fn build_info_seed() -> &'static BuildInfoSeed {
  BUILD_INFO_SEED.get().unwrap_or(&FALLBACK_BUILD_INFO_SEED)
}

/// The fork's own version (`cli/lib/version.txt`, e.g. `3.0.0-denext.N`).
pub fn deno_version() -> &'static str {
  build_info_seed().deno_version
}

/// denext: the upstream Deno release this fork is built from
/// (`cli/lib/upstream_version.txt`; DENEXT.md "Versioning"). The fork's own
/// version ([`deno_version`], `3.0.0-denext.N`) names no upstream release, so
/// everything that means upstream Deno uses this instead: the release channel
/// and the `engines.deno` check.
pub fn upstream_deno_version() -> &'static str {
  build_info_seed().upstream_deno_version
}

/// denext (DENEXT.md item 188): the SHA-256 of every `denort` archive of
/// this CLI's release, as `<target>=<sha256>` entries separated by commas.
pub fn denort_sha256s() -> Option<&'static str> {
  build_info_seed().denort_sha256s
}

/// denext: the SHA-256 of every `denort-slim` archive of this CLI's release,
/// same format and security model as [`denort_sha256s`].
pub fn denort_slim_sha256s() -> Option<&'static str> {
  build_info_seed().denort_slim_sha256s
}

/// The Node.js version that Deno reports through `process.version` /
/// `process.versions.node`, used to enforce package.json `engines.node`
/// constraints.
///
/// Re-exported from `ext/node`, which is the single source of truth shared with
/// the `process.version` polyfill, so the engines check and the reported value
/// can never drift.
pub use deno_node::NODE_VERSION;

pub static DENO_VERSION_INFO: std::sync::LazyLock<DenoVersionInfo> =
  std::sync::LazyLock::new(|| {
    let seed = build_info_seed();

    #[cfg(not(all(
      debug_assertions,
      target_os = "macos",
      target_arch = "x86_64"
    )))]
    let release_channel = libsui::find_section("denover")
      .ok()
      .flatten()
      .and_then(|buf| std::str::from_utf8(buf).ok())
      .and_then(|str_| ReleaseChannel::deserialize(str_).ok())
      .unwrap_or_else(|| {
        if seed.is_canary {
          ReleaseChannel::Canary
        } else if seed.is_rc {
          ReleaseChannel::Rc
        } else {
          release_channel_from_version_string(seed.upstream_deno_version)
        }
      });

    #[cfg(all(debug_assertions, target_os = "macos", target_arch = "x86_64"))]
    let release_channel = if seed.is_canary {
      ReleaseChannel::Canary
    } else if seed.is_rc {
      ReleaseChannel::Rc
    } else {
      release_channel_from_version_string(seed.upstream_deno_version)
    };

    let denext = denext_version(seed.denext_version, seed.deno_version)
      .filter(|_| release_channel != ReleaseChannel::Canary);

    let deno: &'static str = if release_channel == ReleaseChannel::Canary {
      Box::leak(
        format!("{}+{}", seed.deno_version, seed.git_commit_hash_short)
          .into_boxed_str(),
      )
    } else if let Some(denext) = denext {
      denext
    } else {
      seed.deno_version
    };

    let user_agent: &'static str =
      Box::leak(format!("Deno/{deno}").into_boxed_str());

    DenoVersionInfo {
      deno,

      release_channel,

      git_hash: seed.git_commit_hash,

      user_agent,

      typescript: TYPESCRIPT,

      denext,
    }
  });

pub struct DenoVersionInfo {
  /// Human-readable version of the current Deno binary.
  ///
  /// For stable release, a semver, eg. `v1.46.2`.
  /// For canary release, a semver + 7-char git hash, eg. `v1.46.3+asdfqwq`.
  pub deno: &'static str,

  pub release_channel: ReleaseChannel,

  /// A full git hash.
  pub git_hash: &'static str,

  /// A user-agent header that will be used in HTTP client.
  pub user_agent: &'static str,

  pub typescript: &'static str,

  /// The denext release this build is (see [`DenoVersionInfo::denext`]).
  denext: Option<&'static str>,
}

impl DenoVersionInfo {
  /// A denext release build's version (`DENEXT_VERSION` at compile time,
  /// e.g. `3.0.0-denext.1`; earlier `3.0.0-rc.N`, and `2.9.7-denext.22`
  /// before the fork took its own version), or `None` for any other build.
  pub fn denext(&self) -> Option<&'static str> {
    self.denext
  }

  /// denext: the identity marker of this fork's runtime (DENEXT.md item 99),
  /// on every build of it, release or not: the release's version
  /// ([`DenoVersionInfo::denext`]) or else the fork's own version
  /// ([`deno_version`]). It is `Deno.build.denext` and the
  /// `denext <version> (Brainwires)` line of `deno --version`, which upstream
  /// Deno has neither of, so a program can tell this runtime from upstream
  /// Deno by more than its version.
  pub fn denext_runtime(&self) -> &'static str {
    denext_runtime(self.denext)
  }

  /// For stable release, a semver like, eg. `v1.46.2`.
  /// For canary release a full git hash, eg. `9bdab6fb6b93eb43b1930f40987fa4997287f9c8`.
  pub fn version_or_git_hash(&self) -> &'static str {
    if self.release_channel == ReleaseChannel::Canary {
      self.git_hash
    } else {
      deno_version()
    }
  }
}

/// A denext release build's version: `DENEXT_VERSION` at compile time (the
/// release, e.g. `3.0.0-denext.1`; see DENEXT.md "Versioning" and "Release
/// archives"), used only when it is this build's Deno version (a release:
/// `3.0.0-denext.1`) or extends it with `-` or `+` (a CI build:
/// `3.0.0-denext.1+ci.42`). It becomes `Deno.version.deno`, `deno --version` and
/// the user agent, so the binary says which build it is; it marks the build
/// as denext's, so `deno compile` takes the release's own `denort`
/// (cli/standalone/binary.rs, `denext_denort`) and `deno upgrade` refuses to
/// replace it with upstream Deno (cli/tools/upgrade.rs).
fn denext_version(
  denext: Option<&'static str>,
  deno: &str,
) -> Option<&'static str> {
  denext.filter(|v| {
    v.strip_prefix(deno).is_some_and(|rest| {
      rest.is_empty() || (rest.len() > 1 && rest.starts_with(['-', '+']))
    })
  })
}

fn denext_runtime(denext: Option<&'static str>) -> &'static str {
  denext.unwrap_or_else(deno_version)
}

/// denext: the line `deno --version` adds after upstream's lines
/// (DENEXT.md item 99), naming this fork's runtime and its version.
pub fn denext_version_line(version: &str) -> String {
  format!("denext {version} (Brainwires)")
}

fn release_channel_from_version_string(version: &str) -> ReleaseChannel {
  let v = deno_semver::Version::parse_standard(version).ok();
  match v.and_then(|v| v.pre.first().map(|s| s.as_str().to_string())) {
    Some(ref s) if s == "alpha" => ReleaseChannel::Alpha,
    Some(ref s) if s == "beta" => ReleaseChannel::Beta,
    Some(ref s) if s == "rc" => ReleaseChannel::Rc,
    _ => ReleaseChannel::Stable,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn denext_version_is_or_extends_the_deno_version() {
    // the fork's own version (3.0.0-denext.N, after 3.0.0-rc.N): a release
    // build is exactly it
    assert_eq!(
      denext_version(Some("3.0.0-denext.1"), "3.0.0-denext.1"),
      Some("3.0.0-denext.1")
    );
    assert_eq!(
      denext_version(Some("3.0.0-denext.1+ci.42"), "3.0.0-denext.1"),
      Some("3.0.0-denext.1+ci.42")
    );
    assert_eq!(
      denext_version(Some("3.0.0-denext.10"), "3.0.0-denext.1"),
      None
    );
    assert_eq!(
      denext_version(Some("3.0.0-rc.1"), "3.0.0-rc.1"),
      Some("3.0.0-rc.1")
    );
    // a CI build marks itself with build metadata, same precedence
    assert_eq!(
      denext_version(Some("3.0.0-rc.1+ci.42"), "3.0.0-rc.1"),
      Some("3.0.0-rc.1+ci.42")
    );
    assert_eq!(denext_version(Some("3.0.0-rc.2"), "3.0.0-rc.1"), None);
    assert_eq!(denext_version(Some("3.0.0-rc.10"), "3.0.0-rc.1"), None);
    assert_eq!(denext_version(Some(""), "3.0.0-rc.1"), None);
    assert_eq!(denext_version(None, "3.0.0-rc.1"), None);
    // the old scheme: the upstream version plus `-denext.N`
    assert_eq!(denext_version(None, "2.9.7"), None);
    assert_eq!(
      denext_version(Some("2.9.7-denext.15"), "2.9.7"),
      Some("2.9.7-denext.15")
    );
    assert_eq!(
      denext_version(Some("2.9.7+denext.15"), "2.9.7"),
      Some("2.9.7+denext.15")
    );
    // only a suffix on this build's own version
    assert_eq!(denext_version(Some(""), "2.9.7"), None);
    assert_eq!(denext_version(Some("2.9.7-"), "2.9.7"), None);
    assert_eq!(denext_version(Some("2.9.71"), "2.9.7"), None);
    assert_eq!(denext_version(Some("1.0.0-denext.1"), "2.9.7"), None);
    // a denext version is still semver, on the stable channel
    assert_eq!(
      release_channel_from_version_string("2.9.7-denext.15"),
      ReleaseChannel::Stable
    );
    assert!(deno_semver::Version::parse_standard("2.9.7-denext.15").is_ok());
  }

  #[test]
  fn denext_runtime_marks_every_build_of_the_fork() {
    // a release build: the release's version
    assert_eq!(denext_runtime(Some("3.0.0-rc.3")), "3.0.0-rc.3");
    assert_eq!(denext_runtime(Some("3.0.0-rc.3+ci.42")), "3.0.0-rc.3+ci.42");
    // any other build of the fork (tests, a local build): its own version
    assert_eq!(denext_runtime(None), deno_version());
    assert!(!DENO_VERSION_INFO.denext_runtime().is_empty());
    assert_eq!(
      denext_version_line("3.0.0-rc.3"),
      "denext 3.0.0-rc.3 (Brainwires)"
    );
    assert_eq!(
      denext_version_line("3.0.0-denext.1"),
      "denext 3.0.0-denext.1 (Brainwires)"
    );
  }

  #[test]
  fn fork_versions_are_semver_and_sort_after_the_old_scheme() {
    let v = |s: &str| deno_semver::Version::parse_standard(s).unwrap();
    assert!(v("2.9.7-denext.22") < v("3.0.0-rc.1"));
    assert!(v("3.0.0-rc.1") < v("3.0.0-rc.2"));
    assert!(v("3.0.0-rc.9") < v("3.0.0-rc.10"));
    assert!(v("3.0.0-rc.10") < v("3.0.0"));
    // 3.0.0-denext.N is semver too, on the stable channel. Plain semver puts
    // it below 3.0.0-rc.1 (`d` < `r`); nothing in the fork compares its own
    // versions, and denext and the release gate (tag_gate.py) order every
    // denext.N after every rc.N.
    assert!(v("3.0.0-denext.1") < v("3.0.0-denext.2"));
    assert!(v("3.0.0-denext.9") < v("3.0.0-denext.10"));
    assert_eq!(
      release_channel_from_version_string("3.0.0-denext.1"),
      ReleaseChannel::Stable
    );
    // this checkout's own versions parse
    assert!(deno_semver::Version::parse_standard(deno_version()).is_ok());
    assert!(
      deno_semver::Version::parse_standard(upstream_deno_version()).is_ok()
    );
  }

  #[test]
  fn the_release_channel_is_the_upstream_versions() {
    // 3.0.0-rc.N / 3.0.0-denext.N name the fork's release, not an upstream
    // release candidate: the channel follows the upstream version it is
    // built from.
    let seed = build_info_seed();
    if seed.is_canary || seed.is_rc {
      return;
    }
    assert_eq!(
      release_channel_from_version_string(seed.upstream_deno_version),
      DENO_VERSION_INFO.release_channel
    );
  }
}
