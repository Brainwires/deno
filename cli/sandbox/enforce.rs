// Copyright 2026 the Denext authors. MIT license.

//! denext: applying the compiled kernel policy (`--kernel-sandbox=enforce`,
//! Mode A; DENEXT.md item 425).
//!
//! - `deno_lib::kernel_plan::plan_for` (shared with `denort`) translates the
//!   policy model's [`CompiledPolicy`] into the enforcers' [`EnforcePlan`].
//! - [`prepare`] (from `check_run`) builds the plan and records it as
//!   pending, or accepts the plan this process already runs under.
//! - [`apply_pending`] runs once the module graph is loaded, before any user
//!   code: the process re-executes itself with the plan (Linux: in a sealed
//!   memfd; macOS: in an unlinked file), and the new image applies it first
//!   thing in `main` ([`startup`]: Landlock and seccomp; `sandbox_init`),
//!   before it opens anything; where `sandbox_init` is missing, macOS
//!   re-executes under `sandbox-exec` instead.
//! - [`guard_user_code`] refuses to create a main worker while a plan is
//!   pending (a code path that runs user code without the graph-first apply
//!   fails closed).
//! - A plan with a broker (Mode B: `--kernel-sandbox=broker`, an `enforce`
//!   the broker closes a gap for, and from the stage where `auto` enforces
//!   the `broker` it chooses) re-executes as the supervisor instead, which
//!   forks the confined worker (`deno_sandbox::supervise`). The worker
//!   leaves the `deno` / `denort` processes it starts a way to the same
//!   broker (`deno_lib::kernel_supervise`).
//! - [`permission_denied_note`]: the note on a permission error the kernel
//!   sandbox probably caused.

#![allow(
  clippy::disallowed_methods,
  reason = "the sandbox acts on the real file system and environment, never a virtual one"
)]
#![cfg_attr(
  not(any(target_os = "linux", target_os = "macos")),
  allow(unused_imports, dead_code, reason = "no Mode A enforcer on this OS")
)]

use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use deno_core::ModuleSpecifier;
use deno_core::anyhow::bail;
use deno_core::error::AnyError;
use deno_lib::kernel_plan::plan_for;
pub use deno_lib::kernel_plan::report_gaps;
#[cfg(target_os = "macos")]
use deno_lib::kernel_plan::uses_sandbox_exec_fallback;
use deno_runtime::deno_permissions::PermissionsOptions;
use deno_runtime::deno_permissions::kernel_sandbox_state;
use deno_sandbox::plan::EnforcePlan;
use sys_traits::BaseFsReadDir;
use sys_traits::boxed::BoxedFsDirEntry;
use sys_traits::boxed::FsReadDirBoxed;

use super::inherit;
use super::policy::CompiledPolicy;
use super::policy::Context;
use super::policy::resolve_prefix;

// ---------------------------------------------------------------------------
// The startup hand-over, the pending plan, applying it
// ---------------------------------------------------------------------------

/// The plan waiting for [`apply_pending`].
static PENDING: OnceLock<EnforcePlan> = OnceLock::new();

/// The pending plan's `enforce` is one `auto` chose ([`set_auto_chosen`]):
/// what the plan can't carry then drops it ([`DROPPED`]) instead of
/// refusing to start.
static AUTO_CHOSEN: AtomicBool = AtomicBool::new(false);

/// `auto`'s pending plan was dropped before the re-exec: the run goes on
/// with Deno's checks only, and nothing waits any more.
static DROPPED: AtomicBool = AtomicBool::new(false);

/// Records that the mode [`prepare`] is called for is one `auto` chose
/// (it never refuses to start).
pub fn set_auto_chosen(auto_chosen: bool) {
  AUTO_CHOSEN.store(auto_chosen, Ordering::Relaxed);
}

/// The first module path the plan's hand-over can't carry: the plan is
/// JSON, which holds UTF-8 paths only.
fn unhandable_module(files: &[PathBuf]) -> Option<&PathBuf> {
  files.iter().find(|f| f.to_str().is_none())
}

/// What the processes this run starts inherit once it is confined: the
/// layers it inherited and its own ([`inherit`]); handed to the re-executed
/// image in a carrier descriptor with the plan.
static PENDING_CARRIED: OnceLock<inherit::Carried> = OnceLock::new();

/// The carried layers for a run with grant `options` and kernel plan
/// `plan`: every layer this process inherited, then its own.
fn carried_for(
  options: &PermissionsOptions,
  cwd: &Path,
  plan: &EnforcePlan,
) -> Result<inherit::Carried, AnyError> {
  let mut layers = inherit::inherited_layers().to_vec();
  layers.push(inherit::layer_for(options, cwd, plan.probe.clone()));
  if layers.len() > inherit::MAX_LAYERS {
    bail!(
      "--kernel-sandbox=enforce refuses to start: {} kernel sandboxes are already nested here",
      layers.len() - 1
    );
  }
  Ok(inherit::Carried {
    format: inherit::CARRIER_FORMAT,
    layers,
  })
}

/// The image after the re-exec: the carrier it inherited must end with this
/// run's own layer (the image before it made it from the same grant), so
/// the processes it starts are told exactly the grant it runs under.
fn check_handed_down(
  options: &PermissionsOptions,
  cwd: &Path,
  plan: &EnforcePlan,
) -> Result<(), AnyError> {
  let own = inherit::layer_for(options, cwd, plan.probe.clone());
  if inherit::inherited_layers().last() != Some(&own) {
    bail!(
      "--kernel-sandbox=enforce refuses to start: the policy handed down to child processes isn't the one this run compiles"
    );
  }
  Ok(())
}

/// The module files of the plan this process started under: each must be a
/// local module of this run's own graph ([`apply_pending`] checks once the
/// graph is loaded).
static VERIFY_MODULES: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// The policy's read denies, resolved: no module file the kernel is told to
/// let the program read may lie inside one.
static READ_DENIES: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// The first of `files` that lies inside a read deny (`denies`, each as
/// written and resolved), as written or resolved.
fn module_inside_a_deny<'a>(
  files: &'a [PathBuf],
  denies: &[PathBuf],
) -> Option<&'a PathBuf> {
  files.iter().find(|file| {
    let resolved = resolve_prefix(file).full();
    denies
      .iter()
      .any(|d| file.starts_with(d) || resolved.starts_with(d))
  })
}

/// Refuses module files that lie inside a read deny (the module rules are
/// added beside the read scope, so a deny there would not hold).
fn check_module_files(files: &[PathBuf]) -> Result<(), AnyError> {
  let Some(denies) = READ_DENIES.get() else {
    return Ok(());
  };
  if let Some(file) = module_inside_a_deny(files, denies) {
    bail!(
      "--kernel-sandbox=enforce refuses to start: the module {} lies inside a --deny-read path",
      file.display()
    );
  }
  Ok(())
}

/// The notice of a run whose `auto`-chosen enforce is dropped because the
/// program's module `file` lies inside a read deny (the main module of
/// `deno run --deny-read=dir dir/main.ts` needs no read grant, but the
/// kernel can't let the run read it and keep the deny).
fn module_inside_a_deny_notice(file: &Path) -> String {
  format!(
    "the kernel sandbox isn't applied to this run: the module {} lies inside a --deny-read path, which the sandbox can't hold while the program loads it (Deno's permission checks still apply)",
    file.display()
  )
}

/// The listed folders of the plan this process started under: each must be
/// a folder this run's own module graph listed ([`apply_pending`] checks
/// once the graph is loaded).
static VERIFY_LISTED: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// The folders the module graphs this process built listed to expand a
/// dynamic import or `require()` built from a template (`import("./" +
/// name)`: deno_graph lists the folder and its subfolders for the modules
/// it could name), recorded by [`ListedDirsRecorder`]. The image before the
/// re-exec hands them over ([`EnforcePlan::listed_dirs`]) so the confined
/// image can list them too and expands the template to the same modules.
static LISTED_DIRS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The file system the CLI's module graphs list folders through: the real
/// one, recording each folder it lists ([`LISTED_DIRS`]). deno_graph lists
/// folders only to expand template imports.
pub struct ListedDirsRecorder<T: FsReadDirBoxed>(pub T);

impl<T: FsReadDirBoxed> BaseFsReadDir for ListedDirsRecorder<T> {
  type ReadDirEntry = BoxedFsDirEntry;

  fn base_fs_read_dir(
    &self,
    path: &Path,
  ) -> std::io::Result<
    Box<dyn Iterator<Item = std::io::Result<Self::ReadDirEntry>>>,
  > {
    let entries = self.0.fs_read_dir_boxed(path)?;
    // only a folder that listed: one that didn't expands to nothing in
    // either image
    record_listed_dir(path);
    Ok(entries)
  }
}

fn record_listed_dir(path: &Path) {
  if path.is_absolute() {
    LISTED_DIRS
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .insert(path.to_path_buf());
  }
}

/// The folders recorded so far ([`LISTED_DIRS`]), sorted.
fn listed_dirs() -> Vec<PathBuf> {
  LISTED_DIRS
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .iter()
    .cloned()
    .collect()
}

/// Whether `dir` is a read deny or lies inside one, as written or resolved
/// (`denies`: the policy's read denies, each as written and resolved).
fn inside_a_deny(dir: &Path, denies: &[PathBuf]) -> bool {
  let resolved = resolve_prefix(dir).full();
  denies
    .iter()
    .any(|d| dir.starts_with(d) || resolved.starts_with(d))
}

/// The policy's read denies, each as written and resolved.
pub(super) fn resolved_read_denies(compiled: &CompiledPolicy) -> Vec<PathBuf> {
  compiled
    .policy
    .fs
    .deny_read
    .iter()
    .flat_map(|d| [d.path.clone(), resolve_prefix(&d.path).full()])
    .collect()
}

/// The listed folders the image before the re-exec hands over: the
/// recorded ones ([`LISTED_DIRS`]) the plan can carry (UTF-8), except a
/// read deny or a folder inside one, whose listing the kernel keeps
/// refusing (the program's checks refuse it too).
fn listed_dirs_to_hand_over(denies: &[PathBuf]) -> Vec<PathBuf> {
  handable_listed_dirs(listed_dirs(), denies)
}

/// Of `dirs`, the listed folders a plan carries and the kernel may let the
/// run list: UTF-8, and not a read deny or inside one (`denies`).
pub(super) fn handable_listed_dirs(
  dirs: Vec<PathBuf>,
  denies: &[PathBuf],
) -> Vec<PathBuf> {
  dirs
    .into_iter()
    .filter(|dir| dir.to_str().is_some())
    .filter(|dir| !inside_a_deny(dir, denies))
    .collect()
}

/// The confined image: each listed folder handed over must be one its own
/// module graph listed (`own`, sorted), plain (absolute, no `..`) and
/// outside the read denies; anything else would let the kernel list a
/// folder this run doesn't need.
fn check_listed_dirs(
  handed_over: &[PathBuf],
  own: &[PathBuf],
  denies: &[PathBuf],
) -> Result<(), AnyError> {
  use std::path::Component;
  for dir in handed_over {
    let plain = dir.is_absolute()
      && dir
        .components()
        .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    if !plain || inside_a_deny(dir, denies) || own.binary_search(dir).is_err() {
      bail!(
        "--kernel-sandbox=enforce refuses to continue: {} was handed over as a folder this program's module graph lists, but it isn't one",
        dir.display()
      );
    }
  }
  Ok(())
}

/// macOS: the plan handed over through the `sandbox-exec` fallback.
#[cfg(target_os = "macos")]
static INHERITED: OnceLock<EnforcePlan> = OnceLock::new();

/// Called first thing in `main`, while the process has one thread: a plan
/// handed over by the image before this one is applied (Linux) or recorded
/// (macOS, already applied by `sandbox-exec`). A variable without a valid
/// plan, or a plan that can't be applied, ends the process: the hand-over
/// never fails open.
pub fn startup() {
  // first, while the process has one thread: the diagnostics the image
  // before a re-exec printed (applied below once this process is known to
  // be that re-executed image)
  let printed = take_printed_handover();
  // the supervisor image of --kernel-sandbox=broker: it forks the confined
  // worker, stays behind as its broker and never returns
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  match deno_sandbox::supervise::take_handoff() {
    // ... or the supervisor image of an explicit warn (Linux): it observes
    // the run instead of brokering for it
    #[cfg(target_os = "linux")]
    Ok(Some(handoff)) if handoff.trace.is_some() => trace_supervise(handoff),
    Ok(Some(handoff)) => supervise(handoff),
    Ok(None) => {}
    Err(err) => refuse_at_startup(&err),
  }
  // (after the supervisor: the worker it starts is the image that reads it)
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  let compile_cache_key_fd = take_compile_cache_key_fd();
  #[cfg(target_os = "linux")]
  {
    let result =
      deno_sandbox::enforce_linux::take_inherited_plan().and_then(|plan| {
        match plan {
          Some(plan) => deno_sandbox::enforce_linux::apply_self(&plan),
          None => Ok(()),
        }
      });
    if let Err(err) = result {
      refuse_at_startup(&err);
    }
    if let Some(plan) = deno_sandbox::enforce_linux::applied_plan() {
      use_cache_overlay(plan);
      // this process confines itself: a dial it inherited belongs to an
      // ancestor's broker, which answers for that ancestor's grant
      deno_lib::kernel_supervise::drop_inherited_dial();
    }
    take_broker(
      deno_sandbox::enforce_linux::applied_plan()
        .and_then(|plan| plan.broker.as_ref()),
    );
    if deno_sandbox::enforce_linux::applied_plan().is_some()
      || deno_sandbox::inherit::kernel_reports_marked()
    {
      mark_confined();
    }
    // the policy handed down by a confined ancestor (or, in the image after
    // the re-exec, by the image before it), measured now the plan applies
    inherit::load_at_startup();
    adopt_broker_of_a_parent(
      deno_sandbox::enforce_linux::applied_plan().is_some(),
    );
  }
  #[cfg(target_os = "macos")]
  {
    match deno_sandbox::macos::take_inherited_plan() {
      Ok(Some(plan)) => {
        // (a dial this process inherited is given up before it confines
        // itself, as on Linux)
        deno_lib::kernel_supervise::drop_inherited_dial();
        if let Err(err) = apply_inherited_macos(&plan) {
          refuse_at_startup(&err);
        }
        use_cache_overlay(&plan);
        take_broker(plan.broker.as_ref());
        let _ = INHERITED.set(plan);
        mark_confined();
      }
      Ok(None) => {
        take_broker(None);
        if deno_sandbox::inherit::kernel_reports_marked() {
          mark_confined();
        }
      }
      Err(err) => refuse_at_startup(&err),
    }
    inherit::load_at_startup();
    adopt_broker_of_a_parent(INHERITED.get().is_some());
  }
  if confined_at_startup() {
    deno_lib::util::logger::suppress_already_printed(printed);
    // the compile cache key the image before this one loaded (only an
    // image confined at startup takes a descriptor the variable names)
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(fd) = compile_cache_key_fd {
      use_compile_cache_key_fd(fd);
    }
    // the workspace's glob members as the image before this one found them
    // (this one can't list the folders their globs walk)
    if let Some(plan) = applied_plan() {
      deno_config::workspace::use_member_configs(plan.member_configs.clone());
    }
  }
}

/// The variable naming the fingerprints of the records the image before a
/// re-exec printed (its startup diagnostics: warnings about the flags, the
/// config, the environment), comma-separated hex: the re-executed image
/// runs the same startup again and hides each of them once
/// (`deno_lib::util::logger::suppress_already_printed`), so they print one
/// time. Set only by [`reexec_env`] (one this process inherited is dropped
/// there), read only by an image confined at startup, and removed from the
/// environment before anything else runs, so neither the program nor its
/// children see it.
const PRINTED_ENV_VAR: &str = "DENO_INTERNAL_KERNEL_PRINTED";

/// Takes [`PRINTED_ENV_VAR`] out of the environment (whatever this process
/// is) and parses it.
fn take_printed_handover() -> Vec<u64> {
  #[allow(clippy::disallowed_methods, reason = "the process's own environment")]
  let Some(value) = std::env::var_os(PRINTED_ENV_VAR) else {
    return Vec::new();
  };
  // SAFETY: called first thing in `main` (from `startup`), while the process
  // has one thread
  unsafe { std::env::remove_var(PRINTED_ENV_VAR) };
  value.to_str().map(parse_printed).unwrap_or_default()
}

/// [`PRINTED_ENV_VAR`]'s value for `fingerprints`.
fn format_printed(fingerprints: &[u64]) -> String {
  fingerprints
    .iter()
    .map(|f| format!("{f:x}"))
    .collect::<Vec<_>>()
    .join(",")
}

/// Parses [`PRINTED_ENV_VAR`]'s value (at most what [`format_printed`] can
/// hand over; anything that isn't a fingerprint is skipped: the worst a
/// malformed value does is hide nothing).
fn parse_printed(value: &str) -> Vec<u64> {
  value
    .split(',')
    .take(1024)
    .filter_map(|f| u64::from_str_radix(f, 16).ok())
    .collect()
}

/// The variable naming the descriptor that holds Node's compile cache key
/// (`deno_node::ops::compile_cache`) for the image after a re-exec: that
/// image can't read `<DENO_DIR>/node_compile_cache.key` (the plan grants
/// DENO_DIR's cache folders only, read-only), and an implicit read of it
/// would reach what the confined program starts too, which could then forge
/// cache entries another run accepts. So the image before the re-exec loads
/// the key, writes it into a pipe whose read end only the re-executed image
/// keeps, and that image reads it and closes the descriptor first thing,
/// before any user code (or a child) could. Set only by [`reexec_env`] (one
/// this process inherited is dropped there) and removed from the
/// environment at startup.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const COMPILE_CACHE_KEY_FD_ENV_VAR: &str =
  "DENO_INTERNAL_NODE_COMPILE_CACHE_KEY_FD";

/// Takes [`COMPILE_CACHE_KEY_FD_ENV_VAR`] out of the environment and parses
/// it; the descriptor is read only once this process is known to be the
/// confined image ([`use_compile_cache_key_fd`]).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn take_compile_cache_key_fd() -> Option<i32> {
  #[allow(clippy::disallowed_methods, reason = "the process's own environment")]
  let value = std::env::var_os(COMPILE_CACHE_KEY_FD_ENV_VAR)?;
  // SAFETY: called from `startup`, first thing in `main`, while the process
  // has one thread
  unsafe { std::env::remove_var(COMPILE_CACHE_KEY_FD_ENV_VAR) };
  value.to_str()?.parse::<i32>().ok().filter(|fd| *fd > 2)
}

/// Reads the compile cache key from the pipe `fd` names and closes it. A
/// descriptor that isn't a pipe is left alone; a short read hands over
/// nothing (the compile cache then runs without its key: disabled).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn use_compile_cache_key_fd(fd: i32) {
  use std::io::Read;
  use std::os::fd::FromRawFd;

  use deno_runtime::deno_node::ops::compile_cache;

  // SAFETY: an all-zero stat is a valid out parameter
  let mut stat: libc::stat = unsafe { std::mem::zeroed() };
  // SAFETY: fstat only writes `stat`; a closed fd fails with EBADF
  if unsafe { libc::fstat(fd, &mut stat) } != 0
    || stat.st_mode & libc::S_IFMT != libc::S_IFIFO
  {
    return;
  }
  // SAFETY: the image before this one left this pipe for this image alone;
  // it is owned (and closed) here, before anything else opens a descriptor
  let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
  let mut key = [0u8; compile_cache::HANDOVER_KEY_LEN];
  if file.read_exact(&mut key).is_ok() {
    compile_cache::use_handed_over_key(key);
  }
}

/// The read end of a pipe holding Node's compile cache key, for the image
/// after the re-exec ([`COMPILE_CACHE_KEY_FD_ENV_VAR`]); `None` when the key
/// can't be loaded (the confined run's compile cache is then disabled, as
/// it would be anyway).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn compile_cache_key_pipe() -> Option<std::os::fd::OwnedFd> {
  use std::io::Write;
  use std::os::fd::FromRawFd;

  let key = deno_runtime::deno_node::ops::compile_cache::key_for_handover()?;
  let mut fds = [0i32; 2];
  // SAFETY: `fds` holds the two descriptors pipe() writes
  if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
    return None;
  }
  // SAFETY: both were just created and are owned here
  let (read, write) = unsafe {
    (
      std::os::fd::OwnedFd::from_raw_fd(fds[0]),
      std::os::fd::OwnedFd::from_raw_fd(fds[1]),
    )
  };
  for fd in fds {
    // close-on-exec: nothing this image starts inherits either end; the
    // read end is let through the re-exec alone, right before it
    // ([`pass_compile_cache_key_on_exec`])
    // SAFETY: a valid descriptor
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
  }
  // (32 bytes: well under any pipe buffer, so the write never blocks)
  let mut write = std::fs::File::from(write);
  write.write_all(&key).ok()?;
  drop(write);
  Some(read)
}

/// Lets the compile cache key's read end ([`compile_cache_key_pipe`])
/// through the exec that follows: the re-exec keeps the descriptors its
/// `keep` names with their flags as they are (the policy carrier is never
/// close-on-exec), so this one, close-on-exec until now, would be closed by
/// it and the confined image would find no key. Called right before each
/// exec, after which the image before the re-exec runs nothing; when the
/// exec fails, the descriptor is closed with its owner.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn pass_compile_cache_key_on_exec(fd: Option<i32>) {
  let Some(fd) = fd else {
    return;
  };
  // SAFETY: changing the flags of a descriptor this image owns
  unsafe {
    let flags = libc::fcntl(fd, libc::F_GETFD);
    if flags >= 0 {
      libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
    }
  }
}

/// A `deno` started inside a brokered run (it applies no plan of its own:
/// `own_plan` is false, and the kernel-verified carrier of a confined
/// ancestor was accepted) takes the way to that run's broker its parent
/// left: its own operations then get what its parent's get, where before
/// they met the kernel's refusals alone (no socket under a host-scoped
/// network, no change directly in a folder that holds a write deny). What
/// it may ask for is still decided by its own checks first, against its
/// grant intersected with the inherited one.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn adopt_broker_of_a_parent(own_plan: bool) {
  if own_plan {
    return;
  }
  deno_lib::kernel_supervise::adopt_inherited_dial(
    !inherit::inherited_layers().is_empty(),
  );
}

/// The worker's end of the broker channel, when the supervisor left one:
/// this process's broker if the plan it runs under has one (`expected`),
/// closed otherwise (a channel nobody compiled is never used). A plan with
/// a broker and no channel is refused later, in [`prepare`].
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn take_broker(expected: Option<&deno_sandbox::plan::BrokerPlan>) {
  match deno_sandbox::supervise::take_broker_fd() {
    Ok(Some(fd)) if expected.is_some() => {
      // the broker holds the network: every socket of this process is
      // asked of it from here on (before any module or user code runs)
      deno_lib::kernel_supervise::install_channel(
        fd,
        expected.is_some_and(|broker| broker.net.is_some()),
      );
      // the `deno` / `denort` processes this run starts reach the same
      // broker
      deno_lib::kernel_supervise::offer_dial();
    }
    Ok(_) => {}
    Err(err) => refuse_at_startup(&err),
  }
}

/// The supervisor image: starts the broker for the plan's policy, forks
/// the worker (which re-executes under the plan exactly as `enforce` does,
/// with its end of the broker channel) and exits as the worker exits. On
/// Linux it also answers the worker's exec system calls where the plan
/// hands them over (a strict exec scope, `deno_sandbox::exec_gate`), with
/// or without a broker.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn supervise(handoff: deno_sandbox::supervise::Handoff) -> ! {
  use deno_sandbox::supervise::BROKER_FD_ENV_VAR;

  #[cfg(target_os = "linux")]
  if let Some(files) = handoff.plan.exec_gate().map(|files| files.to_vec()) {
    use deno_sandbox::plan::EXEC_GATE_FD_ENV_VAR;
    let broker = handoff.plan.broker.clone();
    let exec_worker = |broker_fd: Option<i32>,
                       gate_fd: i32|
     -> std::io::Error {
      let mut env = handoff.env_os();
      env.retain(|(k, _)| k != BROKER_FD_ENV_VAR && k != EXEC_GATE_FD_ENV_VAR);
      if let Some(broker_fd) = broker_fd {
        env.push((BROKER_FD_ENV_VAR.into(), broker_fd.to_string().into()));
      }
      env.push((EXEC_GATE_FD_ENV_VAR.into(), gate_fd.to_string().into()));
      // everything this image holds is what the first image kept for the
      // worker, and the channels
      deno_sandbox::enforce_linux::reexec(&handoff.plan, env, |_| true)
    };
    let serve = move |sock: Option<std::os::fd::OwnedFd>,
                      gate: std::os::fd::OwnedFd|
          -> std::io::Result<()> {
      deno_sandbox::exec_gate::spawn_gate(gate, &files)?;
      match (&broker, sock) {
        (Some(broker), Some(sock)) => {
          deno_lib::kernel_supervise::serve_broker(broker, sock)
        }
        _ => Ok(()),
      }
    };
    deno_sandbox::supervise::run_with_gate(
      handoff.plan.broker.is_some(),
      exec_worker,
      serve,
    )
  }
  let Some(broker) = handoff.plan.broker.clone() else {
    refuse_at_startup("the supervisor's hand-over has no broker policy");
  };
  let exec_worker = |broker_fd: i32| -> std::io::Error {
    let mut env = handoff.env_os();
    env.retain(|(k, _)| k != BROKER_FD_ENV_VAR);
    env.push((BROKER_FD_ENV_VAR.into(), broker_fd.to_string().into()));
    // everything this image holds is what the first image kept for the
    // worker (the launcher's descriptors, the policy carrier) and the
    // channel
    #[cfg(target_os = "linux")]
    {
      deno_sandbox::enforce_linux::reexec(&handoff.plan, env, |_| true)
    }
    #[cfg(target_os = "macos")]
    {
      match &handoff.sandbox_exec_profile {
        None => deno_sandbox::macos::reexec_self(
          &handoff.plan,
          &handoff.exe,
          env,
          |_| true,
        ),
        Some(profile) => deno_sandbox::macos::reexec_under_sandbox_exec(
          profile,
          &handoff.plan,
          env,
          |_| true,
        ),
      }
    }
  };
  let serve = move |sock: std::os::fd::OwnedFd| -> std::io::Result<()> {
    deno_lib::kernel_supervise::serve_broker(&broker, sock)
  };
  deno_sandbox::supervise::run(exec_worker, serve)
}

/// The supervisor image of an explicit `--kernel-sandbox=warn` on Linux:
/// forks the run under a tracing filter and reports what `enforce` would
/// refuse its native code and child processes (`deno_sandbox::trace`).
/// Nothing is refused; the run isn't confined.
#[cfg(target_os = "linux")]
fn trace_supervise(handoff: deno_sandbox::supervise::Handoff) -> ! {
  use deno_sandbox::trace::TRACED_ENV_VAR;
  let Some(trace) = handoff.trace.clone() else {
    refuse_at_startup("the supervisor's hand-over has no trace policy");
  };
  let exec_worker = |traced: bool| -> std::io::Error {
    let mut env = handoff.env_os();
    env.retain(|(k, _)| k != TRACED_ENV_VAR);
    // names the run (this process, once it executes) and says whether the
    // filter is in place; without it the run goes on unobserved and
    // doesn't try for an observer again
    env.push((
      TRACED_ENV_VAR.into(),
      deno_sandbox::trace::traced_env_value(traced).into(),
    ));
    deno_sandbox::supervise::exec_self(&handoff.exe, env)
  };
  deno_sandbox::supervise::run_traced(exec_worker, trace)
}

/// Re-executes this program as the tracing supervisor of an explicit
/// `--kernel-sandbox=warn` (Linux), with the `enforce` plan of the run's
/// grant to report against. The run starts again beneath it, unconfined,
/// with the descriptors it inherited. Returns only on failure (the run
/// then goes on as it is, without an observer).
#[cfg(target_os = "linux")]
pub(super) fn exec_trace_supervisor(
  plan: &EnforcePlan,
  trace: deno_sandbox::supervise::TraceHandoff,
) -> std::io::Error {
  use std::os::unix::ffi::OsStringExt;
  // what this image printed must reach the terminal: the exec discards
  // anything still buffered
  log::logger().flush();
  {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
  }
  // neither the supervisor image nor the run beneath it is started with
  // the loader variables an env file set: the run loads its env files
  // again, as this image did
  crate::util::env::remove_env_file_loader_variables();
  let handoff = deno_sandbox::supervise::Handoff {
    plan: plan.clone(),
    env: std::env::vars_os()
      .map(|(k, v)| (k.into_vec(), v.into_vec()))
      .collect(),
    exe: "/proc/self/exe".into(),
    sandbox_exec_profile: None,
    trace: Some(trace),
  };
  deno_sandbox::supervise::exec_supervisor(&handoff, keep_fd)
}

/// The image after the re-exec, confined by `plan`: its caches move to the
/// plan's cache overlay (item 451). Only an applied plan sets it, never the
/// environment, so an unconfined run never reads an overlay; one without an
/// overlay's shape refuses (the hand-over never widens).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn use_cache_overlay(plan: &EnforcePlan) {
  if let Some(overlay) = &plan.cache_overlay
    && !deno_resolver::cache::set_sandbox_overlay(overlay.clone())
  {
    refuse_at_startup(&format!("{} is not a cache overlay", overlay.display()));
  }
}

pub use deno_lib::kernel_apply::create_cache_overlay;

/// Creates the folders and files the plan writes on the user's behalf (the
/// coverage and profile folders, `deno test`'s JUnit report) before the
/// re-exec: a Landlock rule needs its path to exist. A report file is
/// created empty when absent (the run writes it over at the end).
fn create_runtime_dirs(ctx: &Context) -> Result<(), AnyError> {
  for dir in ctx.coverage_dir.iter().chain(&ctx.profile_dirs) {
    std::fs::create_dir_all(dir).map_err(|err| {
      deno_core::anyhow::anyhow!(
        "--kernel-sandbox=enforce: creating the output folder {} failed: {err}",
        dir.display()
      )
    })?;
  }
  for file in ctx.report_files.iter().chain(&ctx.audit_file) {
    let created = file
      .parent()
      .map_or(Ok(()), std::fs::create_dir_all)
      .and_then(|_| {
        std::fs::OpenOptions::new()
          .write(true)
          .create(true)
          .truncate(false)
          .open(file)
          .map(|_| ())
      });
    created.map_err(|err| {
      deno_core::anyhow::anyhow!(
        "--kernel-sandbox=enforce: creating the report file {} failed: {err}",
        file.display()
      )
    })?;
  }
  Ok(())
}

/// The Seatbelt profile for a plan: its macOS part, with the program's
/// module files readable.
#[cfg(target_os = "macos")]
fn macos_profile(plan: &EnforcePlan) -> Result<String, String> {
  Ok(deno_sandbox::seatbelt::cli_profile(
    &macos_plan_with_modules(plan)?,
  ))
}

/// A plan's macOS part with the program's module files readable and the
/// folders its graph listed listable (a literal filter on a folder is its
/// listing, never a file beneath it): what the enforce profile is written
/// from, and warn mode's reporting profile (item 472).
#[cfg(target_os = "macos")]
pub(super) fn macos_plan_with_modules(
  plan: &EnforcePlan,
) -> Result<deno_sandbox::plan::MacosPlan, String> {
  let Some(macos) = &plan.macos else {
    return Err("the plan has no macOS part".to_string());
  };
  let mut macos = macos.clone();
  if let deno_sandbox::plan::SbScope::Filters { filters } = &mut macos.read {
    // a literal on a folder lists its entries and reads none of them
    for file in plan.module_files.iter().chain(&plan.listed_dirs) {
      let file = resolve_prefix(file).full();
      if let Some(text) = file.to_str() {
        filters.push(deno_sandbox::plan::SbFilter::Literal(text.to_string()));
      }
    }
  }
  Ok(macos)
}

/// macOS, the image after the re-exec, first thing in `main` (before it
/// opens a cache or any other file): applies the handed-over plan with
/// `sandbox_init`, unless the `sandbox-exec` fallback already applied it,
/// and measures that it holds. Anything that can't be measured refuses.
#[cfg(target_os = "macos")]
fn apply_inherited_macos(plan: &EnforcePlan) -> Result<(), String> {
  match deno_sandbox::macos::is_sandboxed() {
    // the sandbox-exec fallback: applied by the exec (prepare compares the
    // plan with its own and measures again)
    Some(true) => return Ok(()),
    Some(false) => {}
    None => {
      return Err(
        "whether the process is sandboxed can't be measured here (no sandbox_check)"
          .to_string(),
      );
    }
  }
  let profile = macos_profile(plan)?;
  deno_sandbox::macos::apply_profile(&profile)?;
  if deno_sandbox::macos::is_sandboxed() != Some(true) {
    return Err("the profile was applied but doesn't show".to_string());
  }
  if let Some(probe) = &plan.probe
    && deno_sandbox::macos::refuses_read(probe) != Some(true)
  {
    return Err(format!(
      "{} is still readable with the profile applied: it doesn't hold here",
      probe.display()
    ));
  }
  Ok(())
}

/// Tells the config loaders this process runs confined by this runtime's
/// kernel sandbox: an unreadable `.npmrc` then counts as absent, as the
/// policy never makes it readable
/// (`deno_resolver::npmrc::set_kernel_confined`). Decided from the plan this
/// process applied or, for a child of a confined process, the sandbox's own
/// marker as the kernel reports it
/// (`deno_sandbox::inherit::kernel_reports_marked`), never from a variable a
/// parent could set; nothing in the environment says so either. Being
/// confined by something else is not enough: no-new-privileges with a seccomp
/// filter is any hardened container's (Kubernetes'
/// `allowPrivilegeEscalation: false`), and a Seatbelt profile any sandboxed
/// app's; an `.npmrc` such a process can't read is an error, as it is with
/// no sandbox, and never a registry mapping dropped with a warning that
/// names the kernel sandbox.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn mark_confined() {
  deno_resolver::npmrc::set_kernel_confined();
}

/// Whether the kernel reports this process as sandboxed without a plan of
/// its own (macOS: any Seatbelt sandbox, which a second profile can't be
/// stacked under).
#[cfg(target_os = "macos")]
fn kernel_reports_confined() -> bool {
  deno_sandbox::macos::is_sandboxed() == Some(true)
}

fn refuse_at_startup(err: &str) -> ! {
  #[allow(clippy::print_stderr, reason = "nothing else is set up yet")]
  {
    eprintln!(
      "error: --kernel-sandbox=enforce: the sandbox handed over from the starting process can't be applied: {err}"
    );
  }
  std::process::exit(1);
}

/// Whether this process started confined by a handed-over plan (Linux: the
/// re-executed image): remote modules are then read from the cache only.
pub fn confined_at_startup() -> bool {
  #[cfg(target_os = "linux")]
  {
    deno_sandbox::enforce_linux::applied_plan().is_some()
  }
  #[cfg(target_os = "macos")]
  {
    INHERITED.get().is_some()
  }
  #[cfg(not(any(target_os = "linux", target_os = "macos")))]
  {
    false
  }
}

/// Whether the kernel reports this process confined by a sandbox it didn't
/// apply itself (a child of a confined process).
///
/// Linux: this runtime's sandbox, told by its marker
/// (`deno_sandbox::inherit::kernel_reports_marked`). No-new-privileges and a
/// seccomp filter alone are any container's (Docker's
/// `--security-opt no-new-privileges` with its default seccomp profile,
/// Kubernetes' `allowPrivilegeEscalation: false`), and Linux stacks another
/// domain under them, so they must not turn `auto` or the harnesses' forced
/// enforce off. macOS: any Seatbelt sandbox, as macOS can't stack a second
/// profile under one.
pub fn confined_by_a_parent() -> bool {
  #[cfg(target_os = "linux")]
  {
    !confined_at_startup() && deno_sandbox::inherit::kernel_reports_marked()
  }
  #[cfg(target_os = "macos")]
  {
    !confined_at_startup() && kernel_reports_confined()
  }
  #[cfg(not(any(target_os = "linux", target_os = "macos")))]
  {
    false
  }
}

/// Whether [`prepare`] accepted the plan this process started under as the
/// one this run compiles (equal, measured, its hand-down checked).
static ACCEPTED: std::sync::atomic::AtomicBool =
  std::sync::atomic::AtomicBool::new(false);

/// Whether this image accepted the plan handed over to it
/// ([`prepare`]'s comparison passed). False in a process no plan was handed
/// to.
pub fn accepted_handed_over_plan() -> bool {
  ACCEPTED.load(Ordering::Relaxed)
}

fn start_enforcing() {
  ACCEPTED.store(true, Ordering::Relaxed);
  kernel_sandbox_state::set_enforcing();
  deno_core::error::set_permission_denied_note(permission_denied_note);
}

/// Builds the plan for a run whose mode is `enforce` and whose policy has
/// no fatal gap, then: accepts the plan this process already runs under
/// (equal plan, measured), or records it for [`apply_pending`]. Errors
/// mean refusing to start.
pub fn prepare(
  compiled: &CompiledPolicy,
  ctx: &Context,
  options: &PermissionsOptions,
) -> Result<(), AnyError> {
  // before the plan is built (it names only folders that exist), and only
  // in the image that isn't confined yet (the next one finds them)
  if !confined_at_startup() {
    create_runtime_dirs(ctx)?;
  }
  let (plan, gaps) = plan_for(compiled, ctx);
  let fatal: Vec<String> = gaps
    .iter()
    .filter(|g| g.is_fatal_under_enforce())
    .map(|g| format!("  - {}: {}", g.rule, g.detail))
    .collect();
  if !fatal.is_empty() {
    bail!(
      "--kernel-sandbox=enforce refuses to start: the OS can't hold these rules here:\n{}\nUse --kernel-sandbox=warn to run with Deno's checks only, or --kernel-sandbox-report for the whole policy.",
      fatal.join("\n")
    );
  }
  let Some(plan) = plan else {
    bail!("--kernel-sandbox=enforce refuses to start: no plan for this OS");
  };
  // a strict exec scope with no supervising process for its exec calls
  // (Linux) runs, held by the path rules alone, and says so each time
  // (the image after the re-exec doesn't repeat it)
  if compiled.policy.os == super::policy::TargetOs::Linux
    && compiled.policy.fs.exec == super::policy::ExecScope::Listed
    && compiled.policy.fs.exec_gate.is_none()
  {
    log::warn!(
      "{} --kernel-sandbox-exec=strict: {}",
      crate::colors::yellow("Warning"),
      super::policy::STRICT_EXEC_PATH_ONLY
    );
  }
  // the broker's copy of the network grant, as the flags wrote it (both
  // images run this with the same options, so the plans still compare);
  // only the broker's platforms fill it, so the binding is mutable only there
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  let plan = {
    let mut plan = plan;
    deno_lib::kernel_supervise::fill_broker_net(
      &mut plan,
      compiled,
      options,
      ctx.inspector_port,
    );
    plan
  };
  let _ = READ_DENIES.set(resolved_read_denies(compiled));
  #[cfg(target_os = "linux")]
  {
    if let Some(applied) = deno_sandbox::enforce_linux::applied_plan() {
      // the plan applied at startup must be exactly this run's, and the
      // kernel must say so too; anything else refuses rather than run under
      // a policy this run didn't compile
      if applied.without_measured_lists() == plan.without_measured_lists()
        && deno_sandbox::enforce_linux::status_confined()
      {
        // a plan that hands exec calls to its supervisor runs only with
        // this process's filter for them in place
        if plan.exec_gate().is_some() && !deno_sandbox::exec_gate::installed() {
          bail!(
            "--kernel-sandbox=enforce refuses to start: the supervisor of this run's exec scope isn't in place"
          );
        }
        check_broker(&plan)?;
        check_handed_down(options, &ctx.cwd, &plan)?;
        let _ = VERIFY_MODULES.set(applied.module_files.clone());
        let _ = VERIFY_LISTED.set(applied.listed_dirs.clone());
        start_enforcing();
        return Ok(());
      }
      bail!(
        "--kernel-sandbox=enforce refuses to start: the sandbox this process started under isn't the one this run compiles"
      );
    }
  }
  #[cfg(target_os = "macos")]
  {
    if let Some(inherited) = INHERITED.get() {
      let measured = deno_sandbox::macos::is_sandboxed() == Some(true)
        && plan.probe.as_deref().is_none_or(|probe| {
          deno_sandbox::macos::refuses_read(probe) == Some(true)
        });
      if inherited.without_measured_lists() == plan.without_measured_lists()
        && measured
      {
        check_broker(&plan)?;
        check_handed_down(options, &ctx.cwd, &plan)?;
        let _ = VERIFY_MODULES.set(inherited.module_files.clone());
        let _ = VERIFY_LISTED.set(inherited.listed_dirs.clone());
        start_enforcing();
        return Ok(());
      }
      bail!(
        "--kernel-sandbox=enforce refuses to start: the sandbox this process started under isn't the one this run compiles"
      );
    }
    if deno_sandbox::macos::is_sandboxed() == Some(true) {
      bail!(
        "--kernel-sandbox=enforce refuses to start: this process already runs inside another Seatbelt sandbox (an app sandbox, an agent's sandbox, sandbox-exec), and macOS doesn't stack a second profile"
      );
    }
  }
  let carried = carried_for(options, &ctx.cwd, &plan)?;
  if PENDING.set(plan).is_err() || PENDING_CARRIED.set(carried).is_err() {
    bail!("--kernel-sandbox=enforce: the plan was prepared twice");
  }
  Ok(())
}

/// A plan with a broker runs only with its broker answering (the plan's
/// kernel rules alone would refuse what Deno's rules allow).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_broker(plan: &EnforcePlan) -> Result<(), AnyError> {
  deno_lib::kernel_supervise::check_broker(plan).map_err(|why| {
    deno_core::anyhow::anyhow!(
      "--kernel-sandbox=broker refuses to start: {why}"
    )
  })
}

/// The local files of the static module graph of `roots`, loaded first (the
/// first image fetches and caches what it needs while it still can).
///
/// Only the modules the program can run: the code dependencies reachable
/// from `roots` (dynamic imports the graph holds included), never a module
/// reached through a type-only edge (`import type`, `@ts-types`, `/// <reference
/// types>`, `compilerOptions.types`, an npm package's `.d.ts`). The image
/// before the re-exec type-checks (its graph holds the types too) and the
/// confined one doesn't (its graph is code only), and both must list the
/// same files: the confined image checks that each file handed over is one
/// of its own.
async fn graph_module_files(
  factory: &crate::factory::CliFactory,
  roots: &[ModuleSpecifier],
) -> Result<Vec<PathBuf>, AnyError> {
  use crate::graph_container::ModuleGraphContainer;
  // an `npm:` entrypoint of a project that manages its own node_modules
  // ("manual") can't be a graph root (the run resolves it in node_modules,
  // which the policy reads; there is nothing to fetch): its own imports load
  // from node_modules at run time (item 451)
  let byonm = factory.npm_resolver().await?.is_byonm();
  let roots: Vec<ModuleSpecifier> = roots
    .iter()
    .filter(|r| !(byonm && r.scheme() == "npm"))
    .cloned()
    .collect();
  if roots.is_empty() {
    return Ok(Vec::new());
  }
  // a root of a scheme the runtime doesn't load is an external module of
  // the graph, which loads without error: refused here as the module load
  // would refuse it, so the error comes from the image that isn't confined
  // (`deno run <task>`'s task fallback runs there)
  if let Some(root) = roots.iter().find(|r| !runtime_loads_scheme(r.scheme())) {
    return Err(
      deno_resolver::loader::UnsupportedSchemeError { url: root.clone() }
        .into(),
    );
  }
  let container = factory.main_module_graph_container().await?;
  container
    .check_specifiers(&roots, Default::default())
    .await?;
  let graph = container.graph();
  let mut files = code_module_files(&graph, &roots);
  files.extend(code_source_map_files(factory, &graph, &roots)?);
  files.sort();
  files.dedup();
  Ok(files)
}

/// Resolves each `deno run` / `deno serve` root through the workspace's import
/// map the way `CliModuleLoader::inner_resolve` does at execution time, so a
/// mapped relative specifier such as `deno run ./thing.ts` with
/// `"./thing.ts": "./src/app.ts"` builds its static graph from the mapped
/// target (`./src/app.ts`) in both images. Synthetic modules and files inside
/// an npm package bypass the import map, matching `CliModuleLoader`.
async fn resolve_main_roots(
  factory: &crate::factory::CliFactory,
  roots: &[ModuleSpecifier],
) -> Result<Vec<ModuleSpecifier>, AnyError> {
  use node_resolver::InNpmPackageChecker;
  let workspace_resolver = factory.workspace_resolver().await?;
  let Some(import_map) = workspace_resolver.maybe_import_map() else {
    return Ok(roots.to_vec());
  };
  let in_npm_pkg_checker = factory.in_npm_pkg_checker()?;
  let referrer =
    deno_path_util::resolve_path(".", factory.cli_options()?.initial_cwd())?;
  Ok(
    roots
      .iter()
      .map(|root| {
        if deno_resolver::npm::is_synthetic_module(root)
          || (root.scheme() == "file"
            && in_npm_pkg_checker.in_npm_package(root))
        {
          return root.clone();
        }
        import_map
          .resolve(root.as_str(), &referrer)
          .unwrap_or_else(|_| root.clone())
      })
      .collect(),
  )
}

/// The local files of the modules reachable from `roots` through code
/// edges only (see [`graph_module_files`]), sorted.
fn code_module_files(
  graph: &deno_graph::ModuleGraph,
  roots: &[ModuleSpecifier],
) -> Vec<PathBuf> {
  let mut files: Vec<PathBuf> = graph
    .walk(
      roots.iter(),
      deno_graph::WalkOptions {
        check_js: deno_graph::CheckJsOption::False,
        follow_dynamic: true,
        kind: deno_graph::GraphKind::CodeOnly,
        prefer_fast_check_graph: false,
      },
    )
    .filter_map(|(_, entry)| match entry {
      deno_graph::ModuleEntryRef::Module(m) => Some(m.specifier()),
      _ => None,
    })
    .filter(|specifier| specifier.scheme() == "file")
    .filter_map(|specifier| specifier.to_file_path().ok())
    .collect();
  files.sort();
  files.dedup();
  files
}

/// External source maps (`//# sourceMappingURL=...`) referenced by reachable
/// code modules and the existing local original source files they name, so
/// stack traces stay source-mapped under confinement.
///
/// Only valid source maps and existing regular files inside the project
/// (`initial_cwd`, the workspace root, or the module's own directory) and
/// outside every `--deny-read` are included; symlinks resolving outside those
/// roots and files inside a read deny are skipped rather than widening the
/// sandbox. Both the first image and the confined image derive this list from
/// the same `CodeOnly` graph, so `VERIFY_MODULES` checks every handed-over
/// entry.
fn code_source_map_files(
  factory: &crate::factory::CliFactory,
  graph: &deno_graph::ModuleGraph,
  roots: &[ModuleSpecifier],
) -> Result<Vec<PathBuf>, AnyError> {
  let cli_options = factory.cli_options()?;
  let file_fetcher = factory.file_fetcher()?;
  let read_denies = READ_DENIES.get().map(|d| &d[..]).unwrap_or(&[]);

  let mut base_roots = Vec::new();
  push_root_forms(&mut base_roots, cli_options.initial_cwd());
  if let Ok(ws_root) = cli_options.workspace().root_dir_url().to_file_path() {
    push_root_forms(&mut base_roots, &ws_root);
  }

  let mut files = Vec::new();
  for (_, entry) in graph.walk(
    roots.iter(),
    deno_graph::WalkOptions {
      check_js: deno_graph::CheckJsOption::False,
      follow_dynamic: true,
      kind: deno_graph::GraphKind::CodeOnly,
      prefer_fast_check_graph: false,
    },
  ) {
    let deno_graph::ModuleEntryRef::Module(deno_graph::Module::Js(module)) =
      entry
    else {
      continue;
    };
    let sm_specifier = match module
      .maybe_source_map_dependency
      .as_ref()
      .map(|dep| &dep.dependency)
    {
      Some(deno_graph::Resolution::Ok(resolved_sm)) => {
        resolved_sm.specifier.clone()
      }
      _ => {
        // `deno_graph` does not always populate `maybe_source_map_dependency`
        // for local `.js` modules, while V8 resolves trailing
        // `//# sourceMappingURL=` comments directly via `load_external_source_map`.
        let Some(spec) = source_mapping_url_from_source(
          &module.specifier,
          &module.source.text,
        ) else {
          continue;
        };
        spec
      }
    };

    let mut allowed_roots = base_roots.clone();
    if module.specifier.scheme() == "file"
      && let Ok(mod_path) = module.specifier.to_file_path()
      && let Some(mod_dir) = mod_path.parent()
    {
      push_root_forms(&mut allowed_roots, mod_dir);
    }

    let sm_specifier = &sm_specifier;
    let source_map = if sm_specifier.scheme() == "data" {
      match sourcemap::decode_data_url(sm_specifier.as_str()) {
        Ok(sourcemap::DecodedMap::Regular(sm)) => Some(sm),
        _ => None,
      }
    } else if sm_specifier.scheme() == "file" {
      let Ok(sm_path) = sm_specifier.to_file_path() else {
        continue;
      };
      if !source_map_path_allowed(&sm_path, &allowed_roots, read_denies) {
        continue;
      }
      let Ok(Some(file)) =
        file_fetcher.get_cached_source_or_local(sm_specifier)
      else {
        continue;
      };
      match sourcemap::SourceMap::from_slice(&file.source) {
        Ok(sm) => {
          files.push(sm_path);
          Some(sm)
        }
        Err(_) => None,
      }
    } else if matches!(sm_specifier.scheme(), "http" | "https") {
      // Cache-only read (no network); remote source maps allowed by
      // `--allow-import` were already fetched into the cache by deno_graph.
      let Ok(Some(file)) =
        file_fetcher.get_cached_source_or_local(sm_specifier)
      else {
        continue;
      };
      sourcemap::SourceMap::from_slice(&file.source).ok()
    } else {
      None
    };

    let Some(sm) = source_map else {
      continue;
    };
    collect_source_map_original_files(
      &module.specifier,
      &sm,
      &allowed_roots,
      read_denies,
      &mut files,
    );
  }
  Ok(files)
}

fn source_mapping_url_from_source(
  module_specifier: &ModuleSpecifier,
  source: &str,
) -> Option<ModuleSpecifier> {
  let raw = source.lines().rev().find_map(|line| {
    let trimmed = line.trim();
    trimmed
      .strip_prefix("//# sourceMappingURL=")
      .or_else(|| trimmed.strip_prefix("//@ sourceMappingURL="))
      .map(str::trim)
      .filter(|s| !s.is_empty())
  })?;
  ModuleSpecifier::parse(raw)
    .ok()
    .or_else(|| module_specifier.join(raw).ok())
}

fn push_root_forms(roots: &mut Vec<PathBuf>, dir: &Path) {
  let written = dir.to_path_buf();
  let resolved = resolve_prefix(dir).full();
  if !roots.contains(&written) {
    roots.push(written);
  }
  if !roots.contains(&resolved) {
    roots.push(resolved);
  }
}

fn source_map_path_allowed(
  path: &Path,
  allowed_roots: &[PathBuf],
  read_denies: &[PathBuf],
) -> bool {
  if !path.is_absolute() || path.to_str().is_none() || !path.is_file() {
    return false;
  }
  if inside_a_deny(path, read_denies) {
    return false;
  }
  let resolved = resolve_prefix(path).full();
  let in_roots =
    |p: &Path| allowed_roots.iter().any(|root| p.starts_with(root));
  in_roots(path) && in_roots(&resolved)
}

fn collect_source_map_original_files(
  module_specifier: &ModuleSpecifier,
  source_map: &sourcemap::SourceMap,
  allowed_roots: &[PathBuf],
  read_denies: &[PathBuf],
  out: &mut Vec<PathBuf>,
) {
  for source in source_map.sources() {
    // Match `deno_core::SourceMapper::apply_source_map` URL resolution.
    let resolved_url = match deno_core::resolve_url(source) {
      Ok(u) if u.scheme() == "blob" => continue,
      Ok(u) => u,
      Err(_) => match module_specifier.join(source) {
        Ok(u) => u,
        Err(_) => continue,
      },
    };
    if resolved_url.scheme() != "file" {
      continue;
    }
    let Ok(path) = resolved_url.to_file_path() else {
      continue;
    };
    if source_map_path_allowed(&path, allowed_roots, read_denies) {
      out.push(path);
    }
  }
}

/// Whether the runtime loads a main module of `scheme` (any other is an
/// "Unsupported scheme" error at the module load).
fn runtime_loads_scheme(scheme: &str) -> bool {
  matches!(
    scheme,
    "file" | "http" | "https" | "blob" | "data" | "jsr" | "npm" | "node"
  )
}

/// Whether a plan waits for [`apply_pending`].
pub fn is_pending() -> bool {
  PENDING.get().is_some()
    && !DROPPED.load(Ordering::Relaxed)
    && !kernel_sandbox_state::is_enforcing()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
/// The environment the re-executed image gets: scrubbed to the plan's list
/// when it has one, the loader variables an env file set held back, with
/// `DENO_DIR` pinned to the one this image resolved (so both compile the
/// same policy).
fn reexec_env(
  plan: &EnforcePlan,
  deno_dir: Option<&Path>,
  carrier_fd: i32,
  compile_cache_key_fd: Option<i32>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
  use deno_sandbox::inherit::POLICY_ENV_VAR;
  #[allow(clippy::disallowed_methods, reason = "the process's own environment")]
  let env: Vec<_> = std::env::vars_os()
    .filter(|(k, _)| k.to_str().is_some_and(|k| plan.keeps_env(k)))
    .filter(|(k, _)| k != POLICY_ENV_VAR)
    // a dial this process inherited is not the new image's: it confines
    // itself, and the descriptors don't survive the exec
    .filter(|(k, _)| {
      k != deno_runtime::deno_permissions::kernel_broker::dial::DIAL_ENV_VAR
    })
    // only this image says what it printed
    .filter(|(k, _)| k != PRINTED_ENV_VAR)
    // only a supervisor names the channel for the new image's exec calls
    .filter(|(k, _)| k != deno_sandbox::plan::EXEC_GATE_FD_ENV_VAR)
    .filter(|(k, _)| k != COMPILE_CACHE_KEY_FD_ENV_VAR)
    .collect();
  // the loader's and libc's variables an env file set are for the program,
  // not for this runtime: the new image starts without them, as this one
  // did, and sets them again where this one loaded the env files
  let mut env = crate::util::env::hold_env_file_loader_variables(
    env,
    &crate::util::env::env_file_loader_variables(),
  );
  if let Some(dir) = deno_dir {
    env.retain(|(k, _)| k != "DENO_DIR");
    env.push(("DENO_DIR".into(), dir.as_os_str().to_os_string()));
  }
  // the carrier of the layers this run's children inherit (it replaces one
  // this process inherited: the new one holds those layers too)
  env.push((POLICY_ENV_VAR.into(), carrier_fd.to_string().into()));
  if let Some(fd) = compile_cache_key_fd {
    env.push((COMPILE_CACHE_KEY_FD_ENV_VAR.into(), fd.to_string().into()));
  }
  // what this image printed, which the next one doesn't print again
  let printed = deno_lib::util::logger::printed_record_fingerprints();
  if !printed.is_empty() {
    env.push((PRINTED_ENV_VAR.into(), format_printed(&printed).into()));
  }
  env
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
/// The carrier the re-executed image and its children inherit.
fn seal_carrier() -> Result<std::os::fd::OwnedFd, AnyError> {
  let Some(carried) = PENDING_CARRIED.get() else {
    bail!("--kernel-sandbox=enforce: no policy to hand down was prepared");
  };
  deno_sandbox::inherit::seal(&carried.to_bytes()).map_err(|err| {
    deno_core::anyhow::anyhow!(
      "--kernel-sandbox=enforce: the policy for child processes can't be handed down: {err}"
    )
  })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
/// Descriptors the re-executed image keeps: those this process inherited
/// (the launcher's capabilities) and the ones runtime variables name.
fn keep_fd(fd: i32) -> bool {
  if deno_runtime::deno_io::is_inherited_fd(fd) {
    return true;
  }
  #[allow(clippy::disallowed_methods, reason = "the process's own environment")]
  [
    "NODE_CHANNEL_FD",
    deno_runtime::deno_process::NPM_RESOLUTION_STATE_FD_ENV_VAR_NAME,
  ]
  .iter()
  .filter_map(|name| std::env::var(name).ok())
  .filter_map(|v| v.trim().parse::<i32>().ok())
  .any(|named| named == fd)
}

/// The plan this process started confined by (the image after the re-exec),
/// if any.
fn applied_plan() -> Option<&'static EnforcePlan> {
  #[cfg(target_os = "linux")]
  {
    deno_sandbox::enforce_linux::applied_plan()
  }
  #[cfg(target_os = "macos")]
  {
    INHERITED.get()
  }
  #[cfg(not(any(target_os = "linux", target_os = "macos")))]
  {
    None
  }
}

/// Whether this process is the image a deny ceiling re-executed (D1 / D2):
/// the plan it started confined by refuses only the run's denies. Read from
/// that plan, which the image before this one decided, handed over and this
/// one applied (or found applied) before anything else ran; never worked
/// out again from the flags, the environment or the terminals. Only macOS
/// holds a ceiling today (Linux applies none, so no image there starts
/// under one).
pub fn started_under_a_deny_ceiling() -> bool {
  applied_plan().is_some_and(|plan| plan.is_deny_ceiling())
}

pub use deno_sandbox::plan::PlanEntry;

/// The image after the re-exec of a `deno test` / `deno bench`: the modules
/// the image before it found, filtered and type-checked
/// ([`apply_pending_with_entries`]). `None` in any other process: the
/// command finds its modules itself. The caller checks each against its
/// own include patterns before it uses them.
pub fn handed_over_entries() -> Option<Vec<PlanEntry>> {
  let plan = applied_plan()?;
  // a confined image of a plain run carries none: only a test / bench
  // hand-over names entries, and it always names at least one
  (!plan.entries.is_empty()).then(|| plan.entries.clone())
}

/// The local files of `entries` (a doc-test source such as a Markdown file
/// isn't a module of the graph, but the confined image reads it to extract
/// its code blocks).
fn entry_files(entries: &[PlanEntry]) -> Vec<PathBuf> {
  let mut files: Vec<PathBuf> = entries
    .iter()
    .filter_map(|e| ModuleSpecifier::parse(&e.specifier).ok())
    .filter(|url| url.scheme() == "file")
    .filter_map(|url| url.to_file_path().ok())
    .collect();
  files.sort();
  files.dedup();
  files
}

/// The snapshot files `deno test` reads without a permission check beside
/// the modules of `entries` it runs (`__snapshots__/<file name>.snap`, the
/// default location `cli/ops/testing.rs` derives from the test module
/// itself): runner-managed data, as the coverage folder is, derived only
/// from entries the confined image checks against its own patterns.
fn snapshot_files(entries: &[PlanEntry]) -> Vec<PathBuf> {
  let mut files: Vec<PathBuf> = entries
    .iter()
    .filter(|e| e.run)
    .filter_map(|e| ModuleSpecifier::parse(&e.specifier).ok())
    .filter(|url| url.scheme() == "file")
    .filter_map(|url| url.to_file_path().ok())
    .filter_map(|path| {
      let name = path.file_name()?.to_string_lossy().into_owned();
      Some(
        path
          .parent()?
          .join("__snapshots__")
          .join(format!("{name}.snap")),
      )
    })
    .collect();
  files.sort();
  files.dedup();
  files
}

/// Applies the pending plan once the module graph of `roots` is loaded
/// (remote modules cached), before any user code runs. The process
/// re-executes under the plan (Linux, macOS), so this returns only an error
/// there.
pub async fn apply_pending(
  factory: &crate::factory::CliFactory,
  roots: &[ModuleSpecifier],
) -> Result<(), AnyError> {
  let resolved_roots = resolve_main_roots(factory, roots).await?;
  apply_pending_with_entries(factory, &resolved_roots, &[], false).await
}

/// [`apply_pending`] for `deno test` / `deno bench` (`EnforceCoverage::
/// AfterSetup`): after the type check, with the modules the command runs
/// (`entries`), which the confined image runs without finding them again
/// ([`handed_over_entries`]); their local files are readable to it. In the
/// confined image, each module file handed over must be one of the graph's
/// or of the entries'. `snapshots` (`deno test`): the existing snapshot
/// files beside the modules it runs are readable too ([`snapshot_files`];
/// writing them, `--update-snapshots`, isn't covered: `auto` runs that as
/// `warn`).
pub async fn apply_pending_with_entries(
  factory: &crate::factory::CliFactory,
  roots: &[ModuleSpecifier],
  entries: &[PlanEntry],
  snapshots: bool,
) -> Result<(), AnyError> {
  // the permission check that prepares the plan runs on first use
  factory.root_permissions_container()?;
  // warn mode's observer applies where enforce would confine the process:
  // the graph loaded, no user code run yet (item 472)
  if super::warn::is_pending() {
    // a graph that doesn't load is the run's own error to report: no
    // observer then (it would report the program's modules)
    if let Ok(files) = graph_module_files(factory, roots).await {
      // (with the folders the graph load listed, which enforce lists)
      super::warn::apply_observer(files, listed_dirs());
    }
    return Ok(());
  }
  if let Some(handed_over) = VERIFY_MODULES.get() {
    // the image before this one listed these as the graph's modules: each
    // must be one of this run's own, or the hand-over widened something
    let mut files = graph_module_files(factory, roots).await?;
    files.extend(entry_files(entries));
    if snapshots {
      // each derived from a checked entry; the image before this one handed
      // over only those that existed
      files.extend(snapshot_files(entries));
    }
    files.sort();
    files.dedup();
    check_module_files(handed_over)?;
    if let Some(stray) =
      handed_over.iter().find(|f| files.binary_search(f).is_err())
    {
      bail!(
        "--kernel-sandbox=enforce refuses to continue: {} was handed over as a module of this program, but it isn't one",
        stray.display()
      );
    }
    // ... and each listed folder one its own graph listed (the graph load
    // above listed them again, under the plan's listing rules)
    check_listed_dirs(
      VERIFY_LISTED.get().map(|d| &d[..]).unwrap_or(&[]),
      &listed_dirs(),
      READ_DENIES.get().map(|d| &d[..]).unwrap_or(&[]),
    )?;
    // the point where the image before this one re-executed: what is
    // printed from here on, this image prints first
    deno_lib::util::logger::end_already_printed();
    return Ok(());
  }
  let Some(pending) = PENDING.get() else {
    // no re-exec follows: nothing to hand over
    deno_lib::util::logger::stop_recording_printed();
    return Ok(());
  };
  if kernel_sandbox_state::is_enforcing() {
    return Ok(());
  }
  // graph first: the static graph is fetched and cached while the network
  // and the caches are still open; its local files stay readable
  let mut plan = pending.clone();
  plan.module_files = graph_module_files(factory, roots).await?;
  plan.module_files.extend(entry_files(entries));
  if snapshots {
    // a read rule names an existing file; a snapshot file a test creates
    // needs --update-snapshots, which enforce doesn't cover
    plan
      .module_files
      .extend(snapshot_files(entries).into_iter().filter(|f| f.is_file()));
  }
  plan.module_files.sort();
  plan.module_files.dedup();
  plan.entries = entries.to_vec();
  plan.member_configs = deno_config::workspace::collected_member_configs();
  // the folders the graph load listed for template imports: the confined
  // image can't list a folder its grant doesn't cover, so its graph would
  // expand the template to fewer modules than these files and refuse
  plan.listed_dirs =
    listed_dirs_to_hand_over(READ_DENIES.get().map(|d| &d[..]).unwrap_or(&[]));
  if AUTO_CHOSEN.load(Ordering::Relaxed)
    && let Some(file) = module_inside_a_deny(
      &plan.module_files,
      READ_DENIES.get().map(|d| &d[..]).unwrap_or(&[]),
    )
  {
    // a mode `auto` chose never refuses to start: as for a path the plan
    // can't carry, the run goes on with Deno's checks only, and says so;
    // an explicit enforce refuses below
    DROPPED.store(true, Ordering::Relaxed);
    log::warn!(
      "{} {}",
      crate::colors::yellow("Warning"),
      module_inside_a_deny_notice(file)
    );
    return Ok(());
  }
  check_module_files(&plan.module_files)?;
  if let Some(file) = unhandable_module(&plan.module_files) {
    // a mode `auto` chose never refuses to start: the run goes on with
    // Deno's checks only, and says so
    if AUTO_CHOSEN.load(Ordering::Relaxed) {
      DROPPED.store(true, Ordering::Relaxed);
      log::warn!(
        "{} the kernel sandbox isn't applied to this run: the module {} has a path that isn't UTF-8, which the sandbox's plan can't carry (Deno's permission checks still apply)",
        crate::colors::yellow("Warning"),
        file.display()
      );
      return Ok(());
    }
    bail!(
      "--kernel-sandbox=enforce refuses to start: the module {} has a path that isn't UTF-8, which the sandbox's plan can't carry; rename it, or use --kernel-sandbox=off",
      file.display()
    );
  }
  // the lockfile the graph load updated is written now: the confined image
  // can't write it (unless a grant covers it), and the re-exec runs no
  // exit hook (item 451)
  if let Some(lockfile) = factory.maybe_lockfile().await? {
    lockfile.write_if_changed()?;
  }
  let plan = &plan;
  let deno_dir = factory.deno_dir().ok().map(|d| d.root.clone());
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  let carrier = seal_carrier()?;
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  let carrier_fd = {
    use std::os::fd::AsRawFd;
    carrier.as_raw_fd()
  };
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  let compile_cache_key = compile_cache_key_pipe();
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  let compile_cache_key_fd = compile_cache_key.as_ref().map(|fd| {
    use std::os::fd::AsRawFd;
    fd.as_raw_fd()
  });
  #[cfg(any(target_os = "linux", target_os = "macos"))]
  let keep = |fd: i32| {
    fd == carrier_fd || Some(fd) == compile_cache_key_fd || keep_fd(fd)
  };
  // what this image printed (the type check's `Check`, downloads, warnings)
  // must reach the terminal: the exec discards anything still buffered
  // (item 451)
  log::logger().flush();
  {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
  }
  // a broker, or a strict exec scope whose exec calls a supervisor answers:
  // the supervisor image first, which starts the confined one
  #[cfg(target_os = "linux")]
  if deno_lib::kernel_supervise::needs_supervisor(plan) {
    let mode = if plan.broker.is_some() {
      "broker"
    } else {
      "enforce"
    };
    let env =
      reexec_env(plan, deno_dir.as_deref(), carrier_fd, compile_cache_key_fd);
    pass_compile_cache_key_on_exec(compile_cache_key_fd);
    let err = exec_supervisor(plan, env, "/proc/self/exe".into(), None, keep);
    drop(carrier);
    bail!("--kernel-sandbox={mode}: starting the supervisor failed: {err}");
  }
  #[cfg(target_os = "linux")]
  {
    let env =
      reexec_env(plan, deno_dir.as_deref(), carrier_fd, compile_cache_key_fd);
    pass_compile_cache_key_on_exec(compile_cache_key_fd);
    let err = deno_sandbox::enforce_linux::reexec(plan, env, keep);
    drop(carrier);
    bail!(
      "--kernel-sandbox=enforce: re-executing under the sandbox failed: {err}"
    );
  }
  #[cfg(target_os = "macos")]
  {
    // re-executed, as on Linux: the new image applies the profile before it
    // opens anything, and nothing this image opened read-write (the caches)
    // or read (.npmrc, the environment) carries over
    let profile = macos_profile(plan).map_err(|err| {
      deno_core::anyhow::anyhow!("--kernel-sandbox=enforce: {err}")
    })?;
    let exe = std::env::current_exe()
      .and_then(|exe| exe.canonicalize())
      .map_err(|err| {
        deno_core::anyhow::anyhow!("--kernel-sandbox=enforce: {err}")
      })?;
    let env =
      reexec_env(plan, deno_dir.as_deref(), carrier_fd, compile_cache_key_fd);
    if plan.broker.is_some() {
      let fallback = if uses_sandbox_exec_fallback() {
        let Some(exe) = exe.to_str() else {
          bail!("--kernel-sandbox=broker: the runtime's path is not UTF-8");
        };
        Some(deno_sandbox::seatbelt::with_self_exec(&profile, exe))
      } else {
        None
      };
      pass_compile_cache_key_on_exec(compile_cache_key_fd);
      let err = exec_supervisor(plan, env, exe.clone(), fallback, keep);
      drop(carrier);
      bail!("--kernel-sandbox=broker: starting the supervisor failed: {err}");
    }
    if !uses_sandbox_exec_fallback() {
      pass_compile_cache_key_on_exec(compile_cache_key_fd);
      let err = deno_sandbox::macos::reexec_self(plan, &exe, env, keep);
      drop(carrier);
      bail!(
        "--kernel-sandbox=enforce: re-executing under the sandbox failed: {err}"
      );
    }
    // sandbox-exec execs this binary under the profile, so the profile
    // lets it run exactly this binary (the process stays confined)
    let Some(exe) = exe.to_str() else {
      bail!("--kernel-sandbox=enforce: the runtime's path is not UTF-8");
    };
    let profile = deno_sandbox::seatbelt::with_self_exec(&profile, exe);
    pass_compile_cache_key_on_exec(compile_cache_key_fd);
    let err =
      deno_sandbox::macos::reexec_under_sandbox_exec(&profile, plan, env, keep);
    drop(carrier);
    bail!(
      "--kernel-sandbox=enforce: re-executing under sandbox-exec failed: {err}"
    );
  }
  #[cfg(not(any(target_os = "linux", target_os = "macos")))]
  {
    let _ = (plan, deno_dir);
    bail!("--kernel-sandbox=enforce: no Mode A enforcer for this OS");
  }
}

/// Re-executes this program as the supervisor of `plan`'s broker (see
/// `deno_sandbox::supervise`); returns only on failure.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exec_supervisor(
  plan: &EnforcePlan,
  env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
  exe: PathBuf,
  sandbox_exec_profile: Option<String>,
  keep: impl Fn(i32) -> bool,
) -> std::io::Error {
  use std::os::unix::ffi::OsStringExt;
  // the supervisor image is started with this process's environment: the
  // loader variables an env file set are not for it either (`env`, the
  // worker's, holds them back already)
  crate::util::env::remove_env_file_loader_variables();
  let handoff = deno_sandbox::supervise::Handoff {
    plan: plan.clone(),
    env: env
      .into_iter()
      .map(|(k, v)| (k.into_vec(), v.into_vec()))
      .collect(),
    exe,
    sandbox_exec_profile,
    trace: None,
  };
  deno_sandbox::supervise::exec_supervisor(&handoff, keep)
}

/// Refuses to create a main worker while a plan is pending: a path that
/// would run user code without applying it fails closed.
pub fn guard_user_code() -> Result<(), std::io::Error> {
  if is_pending() {
    return Err(std::io::Error::other(
      "--kernel-sandbox=enforce is not supported for this command yet: it can't apply the sandbox before user code runs, so it refuses to start",
    ));
  }
  Ok(())
}

pub use deno_lib::kernel_inherit::permission_denied_note;

#[cfg(test)]
mod tests {
  use super::*;

  fn entry(specifier: &str, run: bool, doc: bool) -> PlanEntry {
    PlanEntry {
      specifier: specifier.to_string(),
      run,
      doc,
    }
  }

  /// The snapshot files are the default location `cli/ops/testing.rs`
  /// derives, beside modules that run, and nothing for a doc-only source or
  /// a remote module.
  #[cfg(unix)]
  #[test]
  fn snapshot_files_beside_run_entries() {
    let files = snapshot_files(&[
      entry("file:///w/a_test.ts", true, false),
      entry("file:///w/sub/b_test.ts", true, true),
      entry("file:///w/README.md", false, true),
      entry("https://example.com/c_test.ts", true, false),
    ]);
    assert_eq!(
      files,
      vec![
        PathBuf::from("/w/__snapshots__/a_test.ts.snap"),
        PathBuf::from("/w/sub/__snapshots__/b_test.ts.snap"),
      ]
    );
  }

  #[test]
  fn main_module_schemes() {
    for scheme in ["file", "https", "http", "data", "blob", "jsr", "npm"] {
      assert!(runtime_loads_scheme(scheme), "{scheme}");
    }
    // `deno run main:foo` is the task `main:foo`
    assert!(!runtime_loads_scheme("main"));
    assert!(!runtime_loads_scheme("ext"));
  }

  /// The module graph's file system records each folder it lists (a
  /// template import's expansion), never one that didn't list; the hand-over
  /// leaves out a read deny and what lies inside it.
  #[test]
  fn listed_dirs_are_recorded_and_handed_over() {
    use sys_traits::FsDirEntry as _;
    use sys_traits::boxed::FsReadDirBoxed as _;
    let root = std::env::temp_dir()
      .join(format!("deno-listed-dirs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("lib/secret")).unwrap();
    let sys = crate::sys::CliSys::default();
    let recorder = ListedDirsRecorder(sys);
    let names: Vec<_> = recorder
      .fs_read_dir_boxed(&root.join("lib"))
      .unwrap()
      .map(|e| e.unwrap().path().into_owned())
      .collect();
    assert_eq!(names, vec![root.join("lib/secret")]);
    let empty = recorder
      .fs_read_dir_boxed(&root.join("lib/secret"))
      .unwrap();
    assert_eq!(empty.count(), 0);
    assert!(recorder.fs_read_dir_boxed(&root.join("missing")).is_err());
    let recorded = listed_dirs();
    assert!(recorded.contains(&root.join("lib")));
    assert!(recorded.contains(&root.join("lib/secret")));
    assert!(!recorded.contains(&root.join("missing")));
    let handed = listed_dirs_to_hand_over(&[root.join("lib/secret")]);
    assert!(handed.contains(&root.join("lib")));
    assert!(!handed.contains(&root.join("lib/secret")));
    let _ = std::fs::remove_dir_all(&root);
  }

  /// A module inside a read deny is found, as written; `auto`'s notice
  /// names it (an explicit enforce refuses through [`check_module_files`]).
  #[cfg(unix)]
  #[test]
  fn module_inside_a_deny_is_found() {
    let files =
      vec![PathBuf::from("/w/main.ts"), PathBuf::from("/w/hidden/a.ts")];
    assert_eq!(module_inside_a_deny(&files, &[]), None);
    assert_eq!(
      module_inside_a_deny(&files, &[PathBuf::from("/w/hidden")]),
      Some(&files[1])
    );
    assert_eq!(
      module_inside_a_deny(&files, &[PathBuf::from("/w/hid")]),
      None
    );
    let notice = module_inside_a_deny_notice(&files[1]);
    assert!(notice.contains("/w/hidden/a.ts lies inside a --deny-read path"));
    assert!(notice.contains("Deno's permission checks still apply"));
  }

  /// warn's observer lets the run list the folders enforce hands over, by
  /// the same rule: never a read deny or a folder inside one.
  #[cfg(unix)]
  #[test]
  fn observed_listed_dirs_match_the_hand_over() {
    let dirs = vec![
      PathBuf::from("/w/lib"),
      PathBuf::from("/w/lib/secret"),
      PathBuf::from("/w/lib/secret/inner"),
      PathBuf::from("/w/src"),
    ];
    assert_eq!(
      handable_listed_dirs(dirs.clone(), &[PathBuf::from("/w/lib/secret")]),
      vec![PathBuf::from("/w/lib"), PathBuf::from("/w/src")]
    );
    assert_eq!(handable_listed_dirs(dirs.clone(), &[]), dirs);
  }

  /// The confined image accepts only listed folders its own graph listed,
  /// plain and outside the read denies.
  #[cfg(unix)]
  #[test]
  fn handed_over_listed_dirs_are_checked() {
    let own = vec![PathBuf::from("/w"), PathBuf::from("/w/src")];
    let denies = vec![PathBuf::from("/w/src")];
    assert!(check_listed_dirs(&[], &own, &denies).is_ok());
    assert!(check_listed_dirs(&own[..1], &own, &denies).is_ok());
    for bad in [
      "/w/src",       // a deny
      "/w/other",     // not listed by this graph
      "/w/../etc",    // not plain
      "w",            // relative
      "/w/src/inner", // inside a deny (and not listed)
    ] {
      let err = check_listed_dirs(&[PathBuf::from(bad)], &own, &denies)
        .unwrap_err()
        .to_string();
      assert!(err.contains("isn't one"), "{bad}: {err}");
    }
  }

  #[test]
  fn printed_fingerprints_round_trip() {
    let fingerprints = vec![0, 1, u64::MAX, 0xdead_beef];
    assert_eq!(parse_printed(&format_printed(&fingerprints)), fingerprints);
    assert_eq!(format_printed(&[]), "");
    assert!(parse_printed("").is_empty());
    // anything else hides nothing
    assert_eq!(parse_printed("zz,10,"), vec![0x10]);
  }

  /// Source map original-source collection accepts only existing regular files
  /// inside the project roots and outside `--deny-read`; paths escaping the
  /// project, symlinks pointing outside, missing files and denied files are
  /// all skipped.
  #[cfg(unix)]
  #[test]
  fn source_map_original_files_respect_roots_and_denies() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(project.join("secret")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(project.join("original.ts"), "throw new Error();\n")
      .unwrap();
    std::fs::write(project.join("secret/hidden.ts"), "secret\n").unwrap();
    std::fs::write(outside.join("escape.ts"), "outside\n").unwrap();
    std::os::unix::fs::symlink(
      outside.join("escape.ts"),
      project.join("link_out.ts"),
    )
    .unwrap();

    let mut allowed_roots = Vec::new();
    push_root_forms(&mut allowed_roots, &project);
    let read_denies = vec![
      project.join("secret"),
      resolve_prefix(&project.join("secret")).full(),
    ];

    let map_json = deno_core::serde_json::json!({
      "version": 3,
      "file": "external.js",
      "sources": [
        "original.ts",
        "missing.ts",
        "secret/hidden.ts",
        "../outside/escape.ts",
        "link_out.ts",
        "blob:https://example.com/123"
      ],
      "names": [],
      "mappings": "AAAA"
    });
    let sm = sourcemap::SourceMap::from_slice(
      &deno_core::serde_json::to_vec(&map_json).unwrap(),
    )
    .unwrap();
    let module_specifier =
      ModuleSpecifier::from_file_path(project.join("external.js")).unwrap();

    let mut out = Vec::new();
    collect_source_map_original_files(
      &module_specifier,
      &sm,
      &allowed_roots,
      &read_denies,
      &mut out,
    );
    assert_eq!(out, vec![project.join("original.ts")]);

    let sm_url = source_mapping_url_from_source(
      &module_specifier,
      "throw new Error();\n//# sourceMappingURL=external.js.map\n",
    );
    assert_eq!(
      sm_url,
      Some(
        ModuleSpecifier::from_file_path(project.join("external.js.map"))
          .unwrap()
      )
    );
  }
}
