// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(unix)]
use std::ffi::CStr;
#[cfg(unix)]
use std::ffi::CString;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::io::FromRawFd;
#[cfg(unix)]
use std::os::unix::prelude::ExitStatusExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;
use std::process::ExitStatus;
#[cfg(unix)]
use std::process::Stdio as StdStdio;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use deno_core::AsyncMutFuture;
use deno_core::AsyncRefCell;
use deno_core::JsBuffer;
use deno_core::OpState;
use deno_core::RcRef;
use deno_core::Resource;
use deno_core::ResourceId;
use deno_core::ToV8;
use deno_core::convert::Uint8Array;
use deno_core::op2;
use deno_core::serde_json;
use deno_error::JsErrorBox;
use deno_io::ChildProcessStdio;
use deno_io::ChildStderrResource;
use deno_io::ChildStdinResource;
use deno_io::ChildStdoutResource;
use deno_io::IntoRawIoHandle;
use deno_os::SignalError;
use deno_permissions::PathQueryDescriptor;
use deno_permissions::PermissionsContainer;
use deno_permissions::RunQueryDescriptor;
#[cfg(windows)]
use deno_subprocess_windows::Child as AsyncChild;
#[cfg(windows)]
use deno_subprocess_windows::Command;
#[cfg(windows)]
use deno_subprocess_windows::Stdio as StdStdio;
/// How a batch file (`.bat` / `.cmd`) is started, its arguments escaped
/// against cmd.exe's parsing, for `ext/pty`'s own `CreateProcessW`.
#[cfg(windows)]
pub use deno_subprocess_windows::batch_file_command_line;
/// Runs a spawn that inherits every inheritable handle (Rust's or tokio's
/// `Command::spawn`) while no Deno spawn holds handles meant for its own
/// child. See `deno_subprocess_windows`.
#[cfg(windows)]
pub use deno_subprocess_windows::with_exclusive_inheritance;
use serde::Deserialize;
#[cfg(unix)]
use tokio::process::Child as AsyncChild;

mod embedded_program;
pub mod ipc;
pub use embedded_program::EmbeddedProgram;
pub use embedded_program::EmbeddedProgramReader;
pub use embedded_program::set_embedded_programs;
use ipc::IpcAdvancedStreamResource;
use ipc::IpcJsonStreamResource;
use ipc::IpcRefTracker;

pub const UNSTABLE_FEATURE_NAME: &str = "process";
#[cfg(unix)]
use deno_io::DENO_EXTRA_STDIO_FDS_ENV_VAR;

/// Variables an embedder adds to the environment of every child that runs
/// this process's own executable with an IPC channel (`child_process.fork()`
/// and `spawn(process.execPath, …, { stdio: [..., "ipc"] })`), and of no
/// other child. See [`set_self_fork_env_var`].
static SELF_FORK_ENV: std::sync::LazyLock<Mutex<Vec<(OsString, OsString)>>> =
  std::sync::LazyLock::new(Mutex::default);

/// Give `key=value` to the children this process forks of its own executable
/// (with an IPC channel), on top of the environment they would get anyway,
/// and to no other child. The desktop runtime passes its per-launch worker
/// token this way: a desktop app's executable runs a forked script headless
/// only for its own parent, and the token is not handed to every program
/// the app starts.
pub fn set_self_fork_env_var(
  key: impl Into<OsString>,
  value: impl Into<OsString>,
) {
  let key = key.into();
  let mut env = SELF_FORK_ENV
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner);
  env.retain(|(k, _)| k != &key);
  env.push((key, value.into()));
}

/// The variable an embedder names to hand each child it forks of its own
/// executable that child's working directory. See
/// [`set_self_fork_cwd_env_var`].
static SELF_FORK_CWD_ENV: std::sync::LazyLock<Mutex<Option<OsString>>> =
  std::sync::LazyLock::new(Mutex::default);

/// Also give every child this process forks of its own executable (see
/// [`set_self_fork_env_var`]) `key=<the child's working directory>`. The
/// Windows desktop runtime's executable can be CEF's bootstrap, which moves a
/// process to the executable's directory before the app's code runs; the
/// host puts a fork back in the directory this variable names.
pub fn set_self_fork_cwd_env_var(key: impl Into<OsString>) {
  *SELF_FORK_CWD_ENV
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(key.into());
}

/// The variables of [`set_self_fork_env_var`] (and
/// [`set_self_fork_cwd_env_var`], naming `cwd`) for a child running `cmd`
/// with an IPC channel: none unless `cmd` is exactly the path of this
/// process's own executable that a fork runs ([`current_exe_if`]; the spawn
/// replaces any other name of it with that path at its check), so the
/// variables go only to the file that was checked.
fn self_fork_env(cmd: &Path, cwd: &Path) -> Vec<(OsString, OsString)> {
  let mut env = SELF_FORK_ENV
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
  let cwd_key = SELF_FORK_CWD_ENV
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone();
  if (env.is_empty() && cwd_key.is_none())
    || current_exe_if(cmd).as_deref() != Some(cmd)
  {
    return Vec::new();
  }
  if let Some(key) = cwd_key {
    env.retain(|(k, _)| k != &key);
    env.push((key, cwd.as_os_str().to_owned()));
  }
  env
}

/// Whether spawning `cmd` with an IPC channel (`ipc`) is a fork of this
/// process's own executable that an embedder authorizes itself (the children
/// [`self_fork_env`] gives its variables to): the run permission isn't
/// checked for it, as long as the caller's permissions may authorize it
/// ([`PermissionsContainer::may_authorize_self_fork`], checked in
/// [`check_run_permission`]: not a worker given its own run permission, no
/// run revoke, no `--deny-run` covering it; DENEXT.md item 434). A packaged
/// desktop app forks its own executable for its workers, wherever it is
/// installed, and that path is unknown when the app's permissions are baked;
/// the runtime authorizes such a launch with the per-launch token it hands
/// only its own forks. Without an IPC channel, or with no embedder variable
/// registered (the CLI), spawning the executable needs the permission as any
/// program does.
///
/// Returns the path the fork must run: this executable's own resolved path,
/// the one compared. The spawn runs that path, never `cmd` as given, so a
/// link named `cmd` that is changed after the check can't make it start
/// another program.
fn is_authorized_self_fork(cmd: &Path, ipc: bool) -> Option<PathBuf> {
  if !ipc {
    return None;
  }
  let registered = !SELF_FORK_ENV
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .is_empty()
    || SELF_FORK_CWD_ENV
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .is_some();
  if registered {
    current_exe_if(cmd)
  } else {
    None
  }
}

/// This process's own executable, with every link resolved (on Windows
/// without the `\\?\` prefix), when `cmd` names the same file by whatever
/// path; else `None`. The resolved path is what a fork runs: on Linux,
/// macOS and Windows alike it names the installed executable itself, which
/// only whoever may replace the app can change.
fn current_exe_if(cmd: &Path) -> Option<PathBuf> {
  #[allow(
    clippy::disallowed_methods,
    reason = "compares a resolved command with the running executable on the real fs"
  )]
  fn canonical(p: &Path) -> Option<PathBuf> {
    let path = std::fs::canonicalize(p).ok()?;
    #[cfg(windows)]
    let path = deno_path_util::strip_unc_prefix(path);
    Some(path)
  }
  let exe = canonical(&std::env::current_exe().ok()?)?;
  (canonical(cmd)? == exe).then_some(exe)
}

#[cfg(unix)]
fn clear_nonblocking(fd: i32) -> std::io::Result<()> {
  // SAFETY: fcntl is called with a valid file descriptor supplied by the
  // caller. The command variants used here do not require pointer arguments.
  let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
  if flags < 0 {
    return Err(std::io::Error::last_os_error());
  }

  if flags & libc::O_NONBLOCK == 0 {
    return Ok(());
  }

  // SAFETY: same as above; F_SETFL accepts the updated descriptor flags.
  if unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
    return Err(std::io::Error::last_os_error());
  }

  Ok(())
}

/// Read CRT errno and map it to a Win32 error code for std::io::Error.
///
/// CRT functions like `open_osfhandle` report failures via errno, NOT
/// GetLastError(). Calling `last_os_error()` after a CRT failure reads
/// a stale Win32 error from a prior API call.
#[cfg(windows)]
fn crt_error() -> std::io::Error {
  // SAFETY: _errno() is a standard MSVC CRT function that returns a
  // pointer to the thread-local errno value. Always valid to call.
  unsafe extern "C" {
    fn _errno() -> *mut i32;
  }
  // SAFETY: _errno() returns a valid pointer to thread-local errno.
  let crt_errno = unsafe { *_errno() };
  let win32_code = match crt_errno {
    libc::EMFILE => 4,  // ERROR_TOO_MANY_OPEN_FILES
    libc::EBADF => 6,   // ERROR_INVALID_HANDLE
    libc::ENOMEM => 8,  // ERROR_NOT_ENOUGH_MEMORY
    libc::EINVAL => 87, // ERROR_INVALID_PARAMETER
    _ => 0,             // Unmapped → maps to UV "UNKNOWN"
  };
  std::io::Error::from_raw_os_error(win32_code)
}

#[derive(Copy, Clone, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stdio {
  Inherit,
  Piped,
  Null,
  IpcForInternalUse,
}

impl Stdio {
  pub fn as_stdio(&self) -> StdStdio {
    match &self {
      Stdio::Inherit => StdStdio::inherit(),
      Stdio::Piped => StdStdio::piped(),
      Stdio::Null => StdStdio::null(),
      // IPC uses a pipe internally
      Stdio::IpcForInternalUse => StdStdio::piped(),
    }
  }
}

#[derive(Copy, Clone, Eq, PartialEq)]
pub enum StdioOrFd {
  Stdio(Stdio),
  Fd(i32),
}

impl<'de> Deserialize<'de> for StdioOrFd {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    use serde_json::Value;
    let value = Value::deserialize(deserializer)?;
    match value {
      Value::String(val) => match val.as_str() {
        "inherit" => Ok(StdioOrFd::Stdio(Stdio::Inherit)),
        "piped" => Ok(StdioOrFd::Stdio(Stdio::Piped)),
        "null" => Ok(StdioOrFd::Stdio(Stdio::Null)),
        "ipc_for_internal_use" => {
          Ok(StdioOrFd::Stdio(Stdio::IpcForInternalUse))
        }
        val => Err(serde::de::Error::unknown_variant(
          val,
          &["inherit", "piped", "null"],
        )),
      },
      Value::Number(val) => match val.as_i64() {
        Some(val) if val >= 0 && val <= i32::MAX as i64 => {
          Ok(StdioOrFd::Fd(val as i32))
        }
        _ => Err(serde::de::Error::custom(
          "Expected a non-negative integer file descriptor",
        )),
      },
      _ => Err(serde::de::Error::custom(
        r#"Expected a file descriptor, "inherit", "piped", or "null""#,
      )),
    }
  }
}

#[cfg(unix)]
fn should_clear_supplementary_groups(
  uid: Option<u32>,
  gid: Option<u32>,
) -> bool {
  uid.is_some() || gid.is_some()
}

#[cfg(unix)]
fn should_change_cwd_in_pre_exec(
  uid: Option<u32>,
  gid: Option<u32>,
  set_cwd_on_command: bool,
) -> bool {
  set_cwd_on_command && should_clear_supplementary_groups(uid, gid)
}

#[cfg(unix)]
fn unix_child_effective_identity_will_change(
  uid: Option<u32>,
  gid: Option<u32>,
) -> bool {
  // SAFETY: getegid and geteuid are async-signal-safe and cannot fail.
  let (current_uid, current_gid) =
    unsafe { (libc::geteuid(), libc::getegid()) };
  uid.is_some_and(|uid| uid as libc::uid_t != current_uid)
    || gid.is_some_and(|gid| gid as libc::gid_t != current_gid)
}

#[cfg(unix)]
fn check_identity_syscall_result(result: libc::c_int) -> std::io::Result<()> {
  if result == -1 {
    Err(std::io::Error::last_os_error())
  } else {
    Ok(())
  }
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnixChildSetupStep<'a> {
  ClearSupplementaryGroups,
  SetPrimaryGroupId(u32),
  SetUserId(u32),
  ChangeCurrentDirectory(&'a CStr),
}

#[cfg(unix)]
fn run_unix_child_setup_step(step: UnixChildSetupStep) -> std::io::Result<()> {
  // SAFETY: these calls are async-signal-safe and run from pre_exec. The cwd
  // is converted to a C string before spawning, and a null groups pointer is
  // valid when the group count is zero.
  let result = unsafe {
    match step {
      UnixChildSetupStep::ClearSupplementaryGroups => {
        libc::setgroups(0, std::ptr::null())
      }
      UnixChildSetupStep::SetPrimaryGroupId(gid) => {
        libc::setgid(gid as libc::gid_t)
      }
      UnixChildSetupStep::SetUserId(uid) => libc::setuid(uid as libc::uid_t),
      UnixChildSetupStep::ChangeCurrentDirectory(cwd) => {
        libc::chdir(cwd.as_ptr())
      }
    }
  };
  check_identity_syscall_result(result)
}

#[cfg(unix)]
fn apply_unix_child_setup<'a>(
  uid: Option<u32>,
  gid: Option<u32>,
  cwd: Option<&'a CStr>,
  effective_identity_will_change: bool,
  mut run_step: impl FnMut(UnixChildSetupStep<'a>) -> std::io::Result<()>,
) -> std::io::Result<()> {
  // Preserve same-ID spawns for unprivileged callers, which can reapply their
  // effective IDs even though they cannot alter supplementary groups. Never
  // ignore a group-clearing failure before an effective identity transition.
  if let Err(err) = run_step(UnixChildSetupStep::ClearSupplementaryGroups)
    && (effective_identity_will_change
      || err.raw_os_error() != Some(libc::EPERM))
  {
    return Err(err);
  }
  if let Some(gid) = gid {
    run_step(UnixChildSetupStep::SetPrimaryGroupId(gid))?;
  }
  if let Some(uid) = uid {
    run_step(UnixChildSetupStep::SetUserId(uid))?;
  }
  if let Some(cwd) = cwd {
    run_step(UnixChildSetupStep::ChangeCurrentDirectory(cwd))?;
  }
  Ok(())
}

impl StdioOrFd {
  pub fn as_stdio(&self) -> Result<StdStdio, ProcessError> {
    match &self {
      StdioOrFd::Stdio(val) => Ok(val.as_stdio()),
      StdioOrFd::Fd(fd) => {
        #[cfg(unix)]
        {
          // SAFETY: we dup the fd so the original remains open for the caller.
          let new_fd = unsafe { libc::dup(*fd) };
          if new_fd < 0 {
            return Err(ProcessError::Io(std::io::Error::last_os_error()));
          }
          // SAFETY: new_fd is a valid, freshly duplicated file descriptor.
          let owned_fd =
            unsafe { std::os::unix::io::OwnedFd::from_raw_fd(new_fd) };
          clear_nonblocking(new_fd).map_err(ProcessError::Io)?;
          Ok(StdStdio::from(owned_fd))
        }
        #[cfg(windows)]
        {
          // SAFETY: *fd is a valid CRT file descriptor obtained from fs.openSync
          let handle = unsafe { libc::get_osfhandle(*fd as _) };
          if handle == -1 {
            return Err(ProcessError::Io(std::io::Error::last_os_error()));
          }
          // SAFETY: handle is a valid OS handle returned by get_osfhandle (checked above)
          let borrowed = unsafe {
            std::os::windows::io::BorrowedHandle::borrow_raw(
              handle as std::os::windows::io::RawHandle,
            )
          };
          let owned =
            borrowed.try_clone_to_owned().map_err(ProcessError::Io)?;
          Ok(StdStdio::from(owned))
        }
      }
    }
  }

  pub fn is_ipc(&self) -> bool {
    matches!(self, StdioOrFd::Stdio(Stdio::IpcForInternalUse))
  }
}

#[allow(clippy::disallowed_types, reason = "definition")]
pub type NpmProcessStateProviderRc =
  deno_fs::sync::MaybeArc<dyn NpmProcessStateProvider>;

pub trait NpmProcessStateProvider:
  std::fmt::Debug + deno_fs::sync::MaybeSend + deno_fs::sync::MaybeSync
{
  /// Gets a string containing the serialized npm state of the process.
  ///
  /// This will be set on the `DENO_DONT_USE_INTERNAL_NODE_COMPAT_STATE` environment
  /// variable when doing a `child_process.fork`. The implementor can then check this environment
  /// variable on startup to repopulate the internal npm state.
  fn get_npm_process_state(&self) -> String {
    // This method is only used in the CLI.
    String::new()
  }
}

#[derive(Debug)]
pub struct EmptyNpmProcessStateProvider;

impl NpmProcessStateProvider for EmptyNpmProcessStateProvider {}

/// Marks a runtime whose child processes must not outlive the runtime, even
/// when JavaScript calls `unref()`. File-watcher runs use this because a
/// restart ends the current run but keeps the watcher process alive.
pub struct KillUnrefedChildrenOnDrop;

deno_core::extension!(
  deno_process,
  ops = [
    op_spawn_child,
    op_node_spawn_child,
    op_spawn_wait,
    op_spawn_sync,
    op_spawn_kill,
    op_spawn_child_ref,
    op_spawn_child_unref,
    deprecated::op_run,
    deprecated::op_run_status,
    deprecated::op_kill,
  ],
  lazy_loaded_js = ["40_process.js"],
  options = { get_npm_process_state: Option<NpmProcessStateProviderRc>  },
  state = |state, options| {
    state.put::<NpmProcessStateProviderRc>(options.get_npm_process_state.unwrap_or(deno_fs::sync::MaybeArc::new(EmptyNpmProcessStateProvider)));
  },
);

/// Wraps an async child process handle.
///
/// `pid` is stored separately from the `RefCell` because it's needed for
/// `op_spawn_kill`, where the `RefCell` is borrowed mutably by `op_spawn_wait`.
///
/// `kill_on_drop` controls whether the child process is killed when this
/// resource is dropped (e.g. when the parent process exits). It defaults to
/// `true` for non-detached processes. Calling `unref()` sets it to `false`,
/// allowing the child to outlive the parent — matching Node.js semantics.
struct ChildResource {
  child: RefCell<AsyncChild>,
  pid: u32,
  kill_on_drop: Cell<bool>,
}

impl Resource for ChildResource {
  fn name(&self) -> Cow<'_, str> {
    "child".into()
  }
}

impl Drop for ChildResource {
  fn drop(&mut self) {
    if self.kill_on_drop.get() {
      #[cfg(unix)]
      {
        // Send SIGKILL to the child process. Best-effort; ignore errors
        // (e.g. the process may have already exited).
        // SAFETY: libc::kill is safe to call with any pid/signal combination;
        // it simply returns an error for invalid inputs.
        unsafe {
          libc::kill(self.pid as i32, libc::SIGKILL);
        }
      }
      #[cfg(windows)]
      {
        let _ = deno_subprocess_windows::process_kill(
          self.pid as i32,
          /* SIGTERM */ 15,
        );
      }
    }
  }
}

/// How a Windows child's console window is treated (DENEXT.md item 646).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
  not(windows),
  allow(dead_code, reason = "decided on Windows only; unit-tested everywhere")
)]
enum WindowsConsoleMode {
  /// Today's behaviour: a console program shares the parent's console, or
  /// gets a new visible one when the parent has none.
  Default,
  /// `windowsHide: true`, Node's `windowsHide`: `CREATE_NO_WINDOW` unless a
  /// stdio handle is inherited, and `SW_HIDE` for any window.
  Hide,
  /// The unset default in a parent without a console: `CREATE_NO_WINDOW`
  /// whatever the stdio (there is no console to share), and no `SW_HIDE`, so
  /// a GUI program the caller starts still shows its window.
  NoConsoleWindow,
}

/// denext (DENEXT.md item 646): what a spawn does about the child's console
/// window. An explicit `windowsHide` wins; left unset, a parent with no
/// console (a packaged Deno Desktop app, any GUI-subsystem host) starts
/// console programs without a window instead of flashing a new console, and a
/// parent with a console keeps upstream's behaviour.
#[cfg_attr(
  not(windows),
  allow(dead_code, reason = "decided on Windows only; unit-tested everywhere")
)]
fn windows_console_mode(
  windows_hide: Option<bool>,
  host_has_console: bool,
) -> WindowsConsoleMode {
  match windows_hide {
    Some(true) => WindowsConsoleMode::Hide,
    Some(false) => WindowsConsoleMode::Default,
    None if host_has_console => WindowsConsoleMode::Default,
    None => WindowsConsoleMode::NoConsoleWindow,
  }
}

/// Whether this process is attached to a console now (asked per spawn: a
/// process can attach or free one at any time). `GetConsoleCP` fails, and
/// answers 0, only without one. Not `GetConsoleWindow`: a process started
/// with `CREATE_NO_WINDOW` has a console without a window, and its children
/// should keep sharing that console as upstream's do.
#[cfg(windows)]
fn host_has_console() -> bool {
  // SAFETY: GetConsoleCP takes no arguments and only reads process state.
  unsafe { windows_sys::Win32::System::Console::GetConsoleCP() != 0 }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnArgs {
  cmd: String,
  args: Vec<String>,
  cwd: Option<String>,
  clear_env: bool,
  env: Vec<(String, String)>,
  #[cfg(unix)]
  gid: Option<u32>,
  #[cfg(unix)]
  uid: Option<u32>,
  #[cfg(windows)]
  windows_raw_arguments: bool,
  /// `None` when the caller left it unset (`Deno.Command`'s default): see
  /// [`windows_console_mode`].
  #[cfg(windows)]
  #[serde(default)]
  windows_hide: Option<bool>,
  ipc: Option<i32>,

  serialization: Option<ChildIpcSerialization>,

  #[serde(flatten)]
  stdio: ChildStdio,

  input: Option<JsBuffer>,

  extra_stdio: Vec<StdioOrFd>,
  detached: bool,
  needs_npm_process_state: bool,
  #[cfg(unix)]
  argv0: Option<String>,

  #[serde(default)]
  timeout: Option<u64>,
  #[cfg(unix)]
  #[serde(default)]
  #[cfg_attr(
    windows,
    allow(dead_code, reason = "deserialized from JS but only used on Unix")
  )]
  kill_signal: Option<KillSignal>,
  /// Maximum number of bytes that may accumulate in stdout/stderr before the
  /// child is killed. Mirrors Node.js `child_process.spawnSync({ maxBuffer })`.
  /// `None` means unlimited.
  #[serde(default)]
  max_buffer: Option<u64>,
  /// denext: `env` is the parent's whole environment, filled in by the caller
  /// rather than chosen (`node:child_process` without `options.env`). Under
  /// `--clean-run-env` it is then cut down as an inherited one would be.
  #[serde(default)]
  default_env: bool,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
#[cfg_attr(
  windows,
  allow(dead_code, reason = "deserialized from JS but only used on Unix")
)]
enum KillSignal {
  String(String),
  Number(i32),
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChildIpcSerialization {
  Json,
  Advanced,
}

impl std::fmt::Display for ChildIpcSerialization {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "{}",
      match self {
        ChildIpcSerialization::Json => "json",
        ChildIpcSerialization::Advanced => "advanced",
      }
    )
  }
}

#[cfg(unix)]
deno_error::js_error_wrapper!(nix::Error, JsNixError, |err| {
  match err {
    nix::Error::ECHILD => "NotFound",
    nix::Error::EINVAL => "TypeError",
    nix::Error::ENOENT => "NotFound",
    nix::Error::ENOTTY => "BadResource",
    nix::Error::EPERM => "PermissionDenied",
    nix::Error::ESRCH => "NotFound",
    nix::Error::ELOOP => "FilesystemLoop",
    nix::Error::ENOTDIR => "NotADirectory",
    nix::Error::ENETUNREACH => "NetworkUnreachable",
    nix::Error::EISDIR => "IsADirectory",
    nix::Error::UnknownErrno => "Error",
    &nix::Error::ENOTSUP => unreachable!(),
    _ => "Error",
  }
});

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum ProcessError {
  #[class(inherit)]
  #[error("Failed to spawn '{command}': {error}")]
  SpawnFailed {
    command: String,
    #[source]
    #[inherit]
    error: Box<ProcessError>,
  },
  #[class(inherit)]
  #[error("{0}")]
  Io(#[from] std::io::Error),
  #[cfg(unix)]
  #[class(inherit)]
  #[error(transparent)]
  Nix(JsNixError),
  #[class(inherit)]
  #[error("failed resolving cwd: {0}")]
  FailedResolvingCwd(#[source] std::io::Error),
  #[class(inherit)]
  #[error(transparent)]
  Permission(#[from] deno_permissions::PermissionCheckError),
  #[class(inherit)]
  #[error(transparent)]
  RunPermission(#[from] CheckRunPermissionError),
  #[class(inherit)]
  #[error(transparent)]
  Resource(deno_core::error::ResourceError),
  #[class(generic)]
  #[error(transparent)]
  BorrowMut(std::cell::BorrowMutError),
  #[class(generic)]
  #[error(transparent)]
  Which(deno_permissions::which::Error),
  #[class(type)]
  #[error("Child process has already terminated.")]
  ChildProcessAlreadyTerminated,
  #[class(type)]
  #[error("Invalid pid")]
  InvalidPid,
  #[class(inherit)]
  #[error(transparent)]
  Signal(#[from] SignalError),
  #[class(inherit)]
  #[error(transparent)]
  Other(#[from] JsErrorBox),
  #[class(type)]
  #[error("Missing cmd")]
  MissingCmd, // only for Deno.run
}

impl ProcessError {
  /// Returns `true` if this error was caused by the OS rejecting the target
  /// file as not being in an executable format (`ENOEXEC`). This happens for
  /// e.g. shell scripts without a shebang line. POSIX `execvp`/`posix_spawnp`
  /// fall back to running such files with `/bin/sh`; glibc's `posix_spawnp`
  /// (used by Rust's `std::process::Command` on Linux) does not, so Deno
  /// performs this fallback explicitly to match Node.js/libuv behavior.
  #[cfg(unix)]
  fn is_enoexec(&self) -> bool {
    match self {
      ProcessError::SpawnFailed { error, .. } => error.is_enoexec(),
      ProcessError::Io(err) => err.raw_os_error() == Some(libc::ENOEXEC),
      _ => false,
    }
  }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildStdio {
  stdin: StdioOrFd,
  stdout: StdioOrFd,
  stderr: StdioOrFd,
}

#[derive(ToV8)]
pub struct ChildStatus {
  success: bool,
  code: i32,
  signal: Option<String>,
}

impl TryFrom<ExitStatus> for ChildStatus {
  type Error = SignalError;

  fn try_from(status: ExitStatus) -> Result<Self, Self::Error> {
    let code = status.code();
    #[cfg(unix)]
    let signal = status.signal();
    #[cfg(not(unix))]
    let signal: Option<i32> = None;

    let status = if let Some(signal) = signal {
      #[cfg(unix)]
      let name = deno_signals::signal_int_to_str(signal)?;
      // denext: a signal a kernel sandbox refusal can end a child with
      #[cfg(unix)]
      deno_permissions::kernel_sandbox_state::note_child_signaled(name);
      ChildStatus {
        success: false,
        code: 128 + signal,
        #[cfg(unix)]
        signal: Some(name.to_string()),
        #[cfg(not(unix))]
        signal: None,
      }
    } else {
      let code = code.expect("Should have either an exit code or a signal.");
      // denext: under the kernel sandbox, a failing child may have been
      // refused something it inherited the rules for
      if code != 0 {
        deno_permissions::kernel_sandbox_state::note_child_failed(code);
      }

      ChildStatus {
        success: code == 0,
        code,
        signal: None,
      }
    };

    Ok(status)
  }
}

#[derive(ToV8)]
pub struct SpawnOutput {
  pid: u32,
  status: ChildStatus,
  stdout: Option<Uint8Array>,
  stderr: Option<Uint8Array>,
  killed_by_timeout: bool,
  killed_by_max_buffer: bool,
}

type CreateCommand = (
  Command,
  Option<ResourceId>,
  Vec<Option<i64>>,
  Vec<deno_io::RawBiPipeHandle>,
  // denext (DENEXT.md item 232): the checks that passed for a program the app
  // carries, for the spawn to hold. Returned, not kept in the OpState, so a
  // failure before the spawn drops it (and its handle) with the command.
  Option<embedded_program::VerifiedProgram>,
);

/// denext (DENEXT.md item 259): what `Deno.Command` resolves and checks
/// before it spawns, for another extension that starts a program the same
/// way (`ext/pty`, `Deno.openPty`). The program is resolved as
/// `Deno.Command` resolves it (a path, or a name on the environment's
/// `PATH`), the environment and working directory are computed once and
/// used for both the check and the spawn, and the run permission is checked
/// on the resolved path (`--allow-run` and its allow-list, the `LD_*` /
/// `DYLD_*` rule, an embedded program's hash, item 232). Nothing here spawns:
/// the caller does, from these fields, then calls
/// [`PreparedRun::verify_after_spawn`].
pub struct PreparedRun {
  /// The program to exec: the resolved path or, on Linux, the handle an
  /// embedded program was verified through (`/proc/self/fd/N`).
  pub program: PathBuf,
  /// What the child's `argv[0]` names: the resolved path.
  pub argv0: PathBuf,
  /// The child's working directory.
  pub cwd: PathBuf,
  /// The child's whole environment (the caller clears the inherited one).
  pub envs: Vec<(OsString, OsString)>,
  verified: Option<embedded_program::VerifiedProgram>,
}

impl PreparedRun {
  /// Right after the spawn: refuses (and ends, through `kill`) a child whose
  /// program changed between the check and the exec (DENEXT.md item 232).
  pub fn verify_after_spawn(
    self,
    kill: impl FnOnce(),
  ) -> Result<(), ProcessError> {
    let Some(verified) = self.verified else {
      return Ok(());
    };
    if verified.unchanged() {
      return Ok(());
    }
    kill();
    Err(changed_since_check_error())
  }
}

/// Resolves `cmd` and checks the run permission exactly as
/// `Deno.Command` does (see [`PreparedRun`]). `min_fd` is one above the
/// highest file descriptor the child is handed (its stdio), so on Linux the
/// handle an embedded program execs from is numbered past them.
pub fn prepare_run(
  state: &mut OpState,
  cmd: &str,
  cwd: Option<&str>,
  envs: &[(String, String)],
  clear_env: bool,
  api_name: &str,
  min_fd: i32,
) -> Result<PreparedRun, ProcessError> {
  #[cfg_attr(
    not(target_os = "linux"),
    allow(unused_mut, reason = "only Linux execs the verified handle")
  )]
  let (cmd, run_env, mut verified) = compute_run_cmd_and_check_permissions(
    cmd, cwd, envs, clear_env, state, api_name,
    /* allow_cwd_inherit */ false, /* ipc */ false,
  )?;
  #[cfg(target_os = "linux")]
  let program = verified
    .as_mut()
    .and_then(|v| v.exec_path(min_fd))
    .unwrap_or_else(|| cmd.clone());
  #[cfg(not(target_os = "linux"))]
  let program = {
    let _ = min_fd;
    cmd.clone()
  };
  Ok(PreparedRun {
    program,
    argv0: cmd,
    cwd: run_env.cwd,
    envs: run_env
      .envs
      .into_iter()
      .map(|(k, v)| (k.into_inner(), v))
      .collect(),
    verified,
  })
}

/// denext: an anonymous memory file for the npm resolution state handed to
/// a child (closed on exec; the caller duplicates it for the child).
#[cfg(target_os = "linux")]
fn npm_process_state_memfd() -> Result<std::fs::File, std::io::Error> {
  // SAFETY: libc call with a NUL-terminated name
  let fd = unsafe {
    libc::memfd_create(c"deno_npm_state".as_ptr(), libc::MFD_CLOEXEC)
  };
  if fd < 0 {
    return Err(std::io::Error::last_os_error());
  }
  // SAFETY: `fd` is a new descriptor this function owns
  Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

pub fn npm_process_state_tempfile(
  contents: &[u8],
) -> Result<deno_io::RawIoHandle, std::io::Error> {
  // denext: an anonymous memory file where there is one, so no temp folder
  // write is needed (a process the kernel sandbox confines may have none,
  // DENEXT.md item 425); else a temp file
  #[cfg(target_os = "linux")]
  let mut temp_file = match npm_process_state_memfd() {
    Ok(file) => file,
    Err(_) => tempfile::tempfile()?,
  };
  #[cfg(not(target_os = "linux"))]
  let mut temp_file = tempfile::tempfile()?;
  temp_file.write_all(contents)?;
  let handle = temp_file.into_raw_io_handle();
  #[cfg(windows)]
  {
    use windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT;
    // make the handle inheritable
    // SAFETY: Win32 call, handle is valid
    unsafe {
      windows_sys::Win32::Foundation::SetHandleInformation(
        handle as _,
        HANDLE_FLAG_INHERIT,
        HANDLE_FLAG_INHERIT,
      );
    }
    Ok(handle)
  }
  #[cfg(unix)]
  {
    // SAFETY: libc call, fd is valid
    let inheritable = unsafe {
      // duplicate the FD to get a new one that doesn't have the CLOEXEC flag set
      // so it can be inherited by the child process
      libc::dup(handle)
    };
    // SAFETY: libc call, fd is valid
    unsafe {
      // close the old one
      libc::close(handle);
    }
    Ok(inheritable)
  }
}

pub const NPM_RESOLUTION_STATE_FD_ENV_VAR_NAME: &str =
  "DENO_DONT_USE_INTERNAL_NODE_COMPAT_STATE_FD";

fn create_command(
  state: &mut OpState,
  mut args: SpawnArgs,
  api_name: &str,
  allow_cwd_inherit: bool,
  // When `true` (Unix only), the resolved command is run as an argument to
  // `/bin/sh` instead of being exec'd directly. Used as a fallback when a
  // direct spawn fails with `ENOEXEC` (e.g. a shebang-less shell script), to
  // match the POSIX `execvp` / Node.js behavior. Always `false` on Windows.
  wrap_in_shell: bool,
) -> Result<CreateCommand, ProcessError> {
  // denext: an environment the caller filled in from the parent's own (not
  // one it chose) gets the `--clean-run-env` cut an inherited one gets. What
  // the caller added or changed on the way (`node:child_process` translating
  // flags for a Deno child, say) differs from the parent's value and stays.
  if args.default_env
    && args.clear_env
    && let Some(pass_through) =
      state.borrow::<PermissionsContainer>().clean_run_env()
  {
    let parent = deno_os::env_vars_os_for_child_process()
      .into_iter()
      .map(|(k, v)| (EnvVarKey::new(k), v))
      .collect::<HashMap<_, _>>();
    args.env.retain(|(key, value)| {
      clean_run_env_keeps(OsStr::new(key), &pass_through)
        || parent
          .get(&EnvVarKey::from_str(key))
          .is_none_or(|parent_value| parent_value != OsStr::new(value))
    });
  }

  let maybe_npm_process_state = if args.needs_npm_process_state {
    let provider = state.borrow::<NpmProcessStateProviderRc>();
    let process_state = provider.get_npm_process_state();
    let fd = npm_process_state_tempfile(process_state.as_bytes())?;
    args.env.push((
      NPM_RESOLUTION_STATE_FD_ENV_VAR_NAME.to_string(),
      (fd as usize).to_string(),
    ));
    Some(fd)
  } else {
    None
  };

  // A child with an IPC channel (`fork()`, or `stdio: [..., "ipc"]`).
  let ipc = args.ipc.is_some_and(|fd| fd >= 0) || args.stdio.stdin.is_ipc();
  #[cfg_attr(
    not(target_os = "linux"),
    allow(unused_mut, reason = "only Linux execs the verified handle")
  )]
  let (cmd, run_env, mut verified) = compute_run_cmd_and_check_permissions(
    &args.cmd,
    args.cwd.as_deref(),
    &args.env,
    args.clear_env,
    state,
    api_name,
    allow_cwd_inherit,
    ipc,
  )?;

  // `argv0` is applied below, and only off Windows.
  #[cfg(not(windows))]
  if let Some(argv0) = &args.argv0
    && !wrap_in_shell
  {
    check_argv0(state, &args.cmd, &cmd, argv0, api_name)?;
  }

  // On Unix, optionally run the command through `/bin/sh` so that files which
  // the kernel can't exec directly (e.g. shell scripts without a shebang) are
  // still executed. This mirrors glibc's `execvp` (`maybe_script_execute`),
  // which on `ENOEXEC` re-execs `/bin/sh` with argv `[sh, file, args...]` —
  // the original argv[0] is dropped and replaced by the shell. Node.js/libuv
  // inherit this from `execvp`; Rust's `posix_spawn` on Linux does not, so we
  // replicate it. The user args (`args.args`, i.e. argv[1..]) are appended
  // below; `argv0` is intentionally skipped (see below) to match libc.
  // Computed before `cmd` moves into the command; applied once the IPC
  // channel is known (only a forked child gets it).
  let self_fork_env = if wrap_in_shell {
    Vec::new()
  } else {
    self_fork_env(&cmd, &run_env.cwd)
  };

  // denext (DENEXT.md item 232): on Linux a program the app carries runs from
  // the handle it was hashed through, numbered above every fd the child gets.
  #[cfg(target_os = "linux")]
  let exec_path = if wrap_in_shell {
    None
  } else {
    let max_target =
      args.ipc.unwrap_or(0).max(3 + args.extra_stdio.len() as i32);
    verified.as_mut().and_then(|v| v.exec_path(max_target + 1))
  };
  #[cfg(all(unix, not(target_os = "linux")))]
  let exec_path: Option<PathBuf> = None;

  #[cfg(unix)]
  let mut command = if wrap_in_shell {
    let mut command = Command::new("/bin/sh");
    command.arg(&cmd);
    command
  } else if let Some(exec_path) = &exec_path {
    let mut command = Command::new(exec_path);
    // argv[0] is the program's path, as when it runs from it.
    command.arg0(&cmd);
    command
  } else {
    Command::new(cmd)
  };
  #[cfg(windows)]
  let mut command = {
    let _ = wrap_in_shell;
    Command::new(cmd)
  };

  #[cfg(windows)]
  {
    if args.detached {
      command.detached();
    }

    if args.windows_raw_arguments {
      command.verbatim_arguments(true);
    }
    match windows_console_mode(args.windows_hide, host_has_console()) {
      WindowsConsoleMode::Hide => {
        command.windows_hide(true);
      }
      WindowsConsoleMode::NoConsoleWindow => {
        command.no_console_window(true);
      }
      WindowsConsoleMode::Default => {}
    }
    command.args(args.args);
  }

  #[cfg(not(windows))]
  {
    // `argv0` overrides the executable's own argv[0]; when wrapping in a shell
    // it would incorrectly apply to `/bin/sh`, so skip it in that case.
    if let Some(ref argv0) = args.argv0
      && !wrap_in_shell
    {
      command.arg0(argv0);
    }
    command.args(args.args);
  }

  #[cfg(unix)]
  let uid = args.uid;
  #[cfg(unix)]
  let gid = args.gid;
  #[cfg(unix)]
  let move_cwd_to_pre_exec =
    should_change_cwd_in_pre_exec(uid, gid, run_env.set_cwd_on_command);
  // Rust applies built-in uid/gid changes before current_dir, but applies
  // current_dir before user pre_exec callbacks. Defer it into our callback so
  // replacing the built-in identity setup preserves uid/gid-before-cwd order.
  #[cfg(unix)]
  let pre_exec_cwd = if move_cwd_to_pre_exec {
    Some(
      CString::new(run_env.cwd.as_os_str().as_bytes()).map_err(|err| {
        ProcessError::Io(std::io::Error::new(
          std::io::ErrorKind::InvalidInput,
          err,
        ))
      })?,
    )
  } else {
    None
  };

  #[cfg(unix)]
  if run_env.set_cwd_on_command && !move_cwd_to_pre_exec {
    command.current_dir(&run_env.cwd);
  }
  #[cfg(windows)]
  if run_env.set_cwd_on_command {
    command.current_dir(&run_env.cwd);
  }
  command.env_clear();
  command.envs(run_env.envs.into_iter().map(|(k, v)| (k.into_inner(), v)));

  if args.stdio.stdin.is_ipc() {
    args.ipc = Some(0);
  } else if args.input.is_some() {
    command.stdin(StdStdio::piped());
  } else {
    command.stdin(args.stdio.stdin.as_stdio()?);
  }

  command.stdout(match args.stdio.stdout {
    StdioOrFd::Stdio(Stdio::Inherit) => {
      let cs = state.borrow::<ChildProcessStdio>();
      StdStdio::from(cs.stdout.try_clone().map_err(ProcessError::Io)?)
    }
    value => value.as_stdio()?,
  });
  command.stderr(match args.stdio.stderr {
    StdioOrFd::Stdio(Stdio::Inherit) => {
      let cs = state.borrow::<ChildProcessStdio>();
      StdStdio::from(cs.stderr.try_clone().map_err(ProcessError::Io)?)
    }
    value => value.as_stdio()?,
  });
  // Only a child with an IPC channel (a fork) gets them.
  if args.ipc.is_some_and(|fd| fd >= 0) {
    command.envs(self_fork_env);
  }

  #[cfg(unix)]
  // TODO(bartlomieju):
  #[allow(
    clippy::undocumented_unsafe_blocks,
    reason = "TODO: add safety comment"
  )]
  unsafe {
    let mut extra_pipe_fds = Vec::new();
    let mut child_extra_stdio_fds = Vec::new();
    let mut fds_to_dup = Vec::new();
    let mut fds_to_close = Vec::new();
    let mut ipc_rid = None;
    if let Some(fd) = maybe_npm_process_state {
      fds_to_close.push(fd);
    }
    if let Some(ipc) = args.ipc
      && ipc >= 0
    {
      let (ipc_fd1, ipc_fd2) = deno_io::bi_pipe_pair_raw()?;
      fds_to_dup.push((ipc_fd2, ipc, false));
      fds_to_close.push(ipc_fd2);
      /* One end returned to parent process (this) */
      let pipe_rid = match args.serialization {
        Some(ChildIpcSerialization::Json) | None => {
          state.resource_table.add(IpcJsonStreamResource::new(
            ipc_fd1 as _,
            IpcRefTracker::new(state.external_ops_tracker.clone()),
          )?)
        }
        Some(ChildIpcSerialization::Advanced) => {
          state.resource_table.add(IpcAdvancedStreamResource::new(
            ipc_fd1 as _,
            IpcRefTracker::new(state.external_ops_tracker.clone()),
          )?)
        }
      };

      /* The other end passed to child process via NODE_CHANNEL_FD */
      command.env("NODE_CHANNEL_FD", format!("{}", ipc));
      command.env(
        "NODE_CHANNEL_SERIALIZATION_MODE",
        args
          .serialization
          .unwrap_or(ChildIpcSerialization::Json)
          .to_string(),
      );
      ipc_rid = Some(pipe_rid);
    }

    for (i, stdio) in args.extra_stdio.into_iter().enumerate() {
      // index 0 in `extra_stdio` actually refers to fd 3
      // because we handle stdin,stdout,stderr specially
      let target_fd = (i + 3) as i32;
      match stdio {
        StdioOrFd::Stdio(Stdio::Piped) => {
          let (fd1, fd2) = deno_io::bi_pipe_pair_raw()?;
          fds_to_dup.push((fd2, target_fd, false));
          fds_to_close.push(fd2);
          child_extra_stdio_fds.push(target_fd);
          extra_pipe_fds.push(Some(fd1 as i64));
        }
        StdioOrFd::Fd(fd) => {
          // Dup the caller's fd onto the target fd slot in the child. The
          // trailing `true` requests that O_NONBLOCK be cleared on the dup'd
          // fd: Deno opens piped stdio non-blocking for async reads from JS,
          // but a child doing blocking reads on the inherited fd would
          // otherwise fail with EAGAIN.
          fds_to_dup.push((fd, target_fd, true));
          child_extra_stdio_fds.push(target_fd);
          extra_pipe_fds.push(None);
        }
        _ => {
          extra_pipe_fds.push(None);
        }
      }
    }

    inherit_pinned_child_fds(&mut command);

    let detached = args.detached;
    let should_clear_groups = should_clear_supplementary_groups(uid, gid);
    if detached || !fds_to_dup.is_empty() || should_clear_groups {
      command.pre_exec(move || {
        if should_clear_groups {
          // Keep the identity change in one checked sequence. Command::uid
          // clears groups itself, but does not report every failure.
          let effective_identity_will_change =
            unix_child_effective_identity_will_change(uid, gid);
          apply_unix_child_setup(
            uid,
            gid,
            pre_exec_cwd.as_deref(),
            effective_identity_will_change,
            run_unix_child_setup_step,
          )?;
        }
        if detached {
          libc::setsid();
        }
        for &(src, dst, should_clear_nonblocking) in &fds_to_dup {
          if src >= 0 && dst >= 0 {
            if src != dst {
              if libc::dup2(src, dst) < 0 {
                return Err(std::io::Error::last_os_error());
              }
              libc::close(src);
            }
            // Caller-provided fds (e.g. another child's piped stdout) are
            // non-blocking; clear it so the exec'd child can do blocking reads.
            if should_clear_nonblocking {
              clear_nonblocking(dst)?;
            }
            // Clear CLOEXEC so the fd survives exec.
            if libc::fcntl(dst, libc::F_SETFD, 0) < 0 {
              return Err(std::io::Error::last_os_error());
            }
          }
        }
        Ok(())
      });
    }

    if !child_extra_stdio_fds.is_empty() {
      let mut value = String::new();
      for (i, fd) in child_extra_stdio_fds.iter().enumerate() {
        if i > 0 {
          value.push(',');
        }
        value.push_str(&fd.to_string());
      }
      command.env(DENO_EXTRA_STDIO_FDS_ENV_VAR, value);
    } else {
      command.env_remove(DENO_EXTRA_STDIO_FDS_ENV_VAR);
    }

    Ok((command, ipc_rid, extra_pipe_fds, fds_to_close, verified))
  }

  #[cfg(windows)]
  {
    let mut extra_pipe_fds: Vec<Option<i64>> =
      Vec::with_capacity(args.extra_stdio.len());

    let mut ipc_rid = None;
    let mut handles_to_close = Vec::with_capacity(1);
    if let Some(handle) = maybe_npm_process_state {
      // The child finds this handle by the number in its environment; list
      // it so the child inherits it (and nothing another spawn is creating).
      command.inherit_handle(handle as _);
      handles_to_close.push(handle);
    }
    if let Some(ipc) = args.ipc
      && ipc >= 0
    {
      let (hd1, hd2) = deno_io::bi_pipe_pair_raw()?;

      /* One end returned to parent process (this) */
      let pipe_rid = match args.serialization {
        Some(ChildIpcSerialization::Json) | None => {
          state.resource_table.add(IpcJsonStreamResource::new(
            hd1 as _,
            IpcRefTracker::new(state.external_ops_tracker.clone()),
          )?)
        }
        Some(ChildIpcSerialization::Advanced) => {
          state.resource_table.add(IpcAdvancedStreamResource::new(
            hd1 as _,
            IpcRefTracker::new(state.external_ops_tracker.clone()),
          )?)
        }
      };

      /* The other end passed to child process via NODE_CHANNEL_FD */
      command.env("NODE_CHANNEL_FD", format!("{}", hd2 as i64));
      command.env(
        "NODE_CHANNEL_SERIALIZATION_MODE",
        args
          .serialization
          .unwrap_or(ChildIpcSerialization::Json)
          .to_string(),
      );

      // Passed by value in NODE_CHANNEL_FD: list it for this child.
      command.inherit_handle(hd2 as _);
      handles_to_close.push(hd2);

      ipc_rid = Some(pipe_rid);
    }

    for (i, stdio) in args.extra_stdio.into_iter().enumerate() {
      // index 0 in `extra_stdio` actually refers to fd 3
      // because we handle stdin,stdout,stderr specially
      let target_fd = (i + 3) as i32;
      match stdio {
        StdioOrFd::Stdio(Stdio::Piped) => {
          let (fd1, fd2) = match deno_io::bi_pipe_pair_raw() {
            Ok(fds) => fds,
            Err(e) => {
              log::warn!(
                "Failed to create bidirectional pipe for fd {target_fd}: {e}"
              );
              command.extra_handle(None);
              extra_pipe_fds.push(None);
              continue;
            }
          };
          // Ownership of `fd2` transfers to the command: the spawn
          // machinery (`uv_stdio_create`) duplicates it into the child's
          // stdio buffer and closes this original handle itself. Do NOT
          // also push it onto `handles_to_close` - closing it a second
          // time races with handle-value reuse on Windows and
          // intermittently fails a concurrent spawn with
          // `ERROR_INVALID_HANDLE` (os error 6). See issue #35994.
          command.extra_handle(Some(fd2));
          // `fd1`, the parent's end, stays a raw Windows HANDLE here: the
          // Deno API (`spawn_child`) wraps it in a `BiPipeResource`, which
          // takes a HANDLE, and node:child_process (`spawn_child_node`)
          // turns it into a CRT fd for `Pipe.open(fd)` (denext, DENEXT.md
          // item 615).
          extra_pipe_fds.push(Some(fd1 as i64));
        }
        StdioOrFd::Fd(fd) => {
          // SAFETY: fd is a valid CRT file descriptor passed from the JS stdio array
          let handle = unsafe { libc::get_osfhandle(fd as _) };
          if handle == -1 {
            return Err(ProcessError::Io(std::io::Error::last_os_error()));
          }
          command.extra_handle(Some(handle as _));
          extra_pipe_fds.push(None);
        }
        _ => {
          // no handle, push an empty handle so we get the right fds for following handles
          command.extra_handle(None);
          extra_pipe_fds.push(None);
        }
      }
    }

    Ok((command, ipc_rid, extra_pipe_fds, handles_to_close, verified))
  }
}

#[derive(ToV8)]
struct Child {
  rid: ResourceId,
  pid: u32,
  stdin_rid: Option<ResourceId>,
  stdout_rid: Option<ResourceId>,
  stderr_rid: Option<ResourceId>,
  ipc_pipe_rid: Option<ResourceId>,
  extra_pipe_rids: Vec<Option<ResourceId>>,
}

#[derive(ToV8)]
struct NodeChild {
  rid: ResourceId,
  pid: u32,
  stdin_fd: Option<i64>,
  stdout_fd: Option<i64>,
  stderr_fd: Option<i64>,
  ipc_pipe_rid: Option<ResourceId>,
  extra_pipe_fds: Vec<Option<i64>>,
}

/// Spawn a child process, returning the raw child and its PID.
/// Shared by both the Deno API and Node compat spawn paths.
/// denext (DENEXT.md item 232): the name a spawn error gives the program. On
/// Linux a program the app carries runs from its handle (`/proc/self/fd/N`),
/// which names nothing the app knows: the error names the program's path.
fn spawn_error_name(
  program: &std::ffi::OsStr,
  verified: Option<&embedded_program::VerifiedProgram>,
) -> String {
  #[cfg(target_os = "linux")]
  if let Some(verified) = verified
    && Path::new(program).starts_with("/proc/self/fd")
  {
    return verified.path().to_string_lossy().into_owned();
  }
  #[cfg(not(target_os = "linux"))]
  let _ = verified;
  program.to_string_lossy().into_owned()
}

fn spawn_command(
  command: Command,
  verified: Option<&embedded_program::VerifiedProgram>,
) -> Result<(AsyncChild, u32), ProcessError> {
  #[cfg(windows)]
  let mut command = command;
  #[cfg(not(windows))]
  let mut command = tokio::process::Command::from(command);
  // Note: we do NOT set `command.kill_on_drop(true)` here. Instead,
  // `ChildResource` implements its own `Drop` that kills the child process
  // by PID when `kill_on_drop` is true. This allows `unref()` to disable
  // kill-on-drop, so the child can outlive the parent (matching Node.js
  // semantics for `child_process.unref()`).

  #[cfg(unix)]
  let mut spawned = command.spawn();
  #[cfg(not(unix))]
  let spawned = command.spawn();
  // denext: a program the check just wrote from the app's embedded copy can
  // be "text file busy" for a moment on Unix. A fork on another thread of this
  // process between the temporary file's open and its close copies the write
  // handle, and that child holds it until its own exec closes it
  // (close-on-exec), so the kernel refuses to exec the file meanwhile. The
  // handle goes away by itself within milliseconds: try again, bounded (about
  // 1.5 s in all), instead of failing the spawn.
  #[cfg(unix)]
  if verified.is_some() {
    let mut delay = std::time::Duration::from_millis(1);
    for _ in 0..12 {
      if !matches!(&spawned, Err(e)
        if e.kind() == std::io::ErrorKind::ExecutableFileBusy)
      {
        break;
      }
      std::thread::sleep(delay);
      delay = (delay * 2).min(std::time::Duration::from_millis(250));
      spawned = command.spawn();
    }
  }
  let child = match spawned {
    Ok(child) => child,
    Err(err) => {
      #[cfg(not(windows))]
      let command = command.as_std();
      let command_name = spawn_error_name(command.get_program(), verified);

      if let Some(cwd) = command.get_current_dir() {
        // launching a sub process always depends on the real
        // file system so using these methods directly is ok
        #[allow(clippy::disallowed_methods, reason = "requires real fs")]
        if !cwd.exists() {
          return Err(
            std::io::Error::new(
              std::io::ErrorKind::NotFound,
              format!(
                "Failed to spawn '{}': No such cwd '{}'",
                command_name,
                cwd.to_string_lossy()
              ),
            )
            .into(),
          );
        }

        #[allow(clippy::disallowed_methods, reason = "requires real fs")]
        if !cwd.is_dir() {
          return Err(
            std::io::Error::new(
              std::io::ErrorKind::NotFound,
              format!(
                "Failed to spawn '{}': cwd is not a directory '{}'",
                command_name,
                cwd.to_string_lossy()
              ),
            )
            .into(),
          );
        }
      }

      return Err(ProcessError::SpawnFailed {
        command: command_name,
        error: Box::new(err.into()),
      });
    }
  };

  let pid = child.id().expect("Process ID should be set.");
  Ok((child, pid))
}

/// Spawn for the Deno API: wraps child stdio in resource table entries.
/// denext (DENEXT.md item 232): ends a child whose program changed between the
/// check and the exec.
fn refuse_if_changed_since_check(
  verified: Option<embedded_program::VerifiedProgram>,
  child: &mut AsyncChild,
) -> Result<(), ProcessError> {
  let Some(verified) = verified else {
    return Ok(());
  };
  if verified.unchanged() {
    return Ok(());
  }
  // Unix only: on Windows the held handle's share mode keeps the file as it
  // was, so `unchanged()` is always true there.
  #[cfg(unix)]
  let _ = child.start_kill();
  #[cfg(windows)]
  let _ = child;
  Err(changed_since_check_error())
}

fn changed_since_check_error() -> ProcessError {
  CheckRunPermissionError::Other(JsErrorBox::new(
    "NotCapable",
    "Refusing to run a program the app carries: it changed while it was being started",
  ))
  .into()
}

fn spawn_child(
  state: &mut OpState,
  command: Command,
  verified: Option<embedded_program::VerifiedProgram>,
  ipc_pipe_rid: Option<ResourceId>,
  extra_pipe_fds: Vec<Option<i64>>,
  detached: bool,
) -> Result<Child, ProcessError> {
  let (mut child, pid) = spawn_command(command, verified.as_ref())?;
  refuse_if_changed_since_check(verified, &mut child)?;

  #[cfg(not(windows))]
  let stdin_rid = child
    .stdin
    .take()
    .map(|stdin| state.resource_table.add(ChildStdinResource::from(stdin)));

  #[cfg(windows)]
  let stdin_rid = child
    .stdin
    .take()
    .map(deno_io::ChildStdinWriter::from_std)
    .transpose()?
    .map(|stdin| state.resource_table.add(ChildStdinResource::from(stdin)));

  #[cfg(not(windows))]
  let stdout_rid = child
    .stdout
    .take()
    .map(|stdout| state.resource_table.add(ChildStdoutResource::from(stdout)));

  #[cfg(windows)]
  let stdout_rid = child
    .stdout
    .take()
    .map(deno_io::ChildStdoutReader::from_std)
    .transpose()?
    .map(|stdout| state.resource_table.add(ChildStdoutResource::from(stdout)));

  #[cfg(not(windows))]
  let stderr_rid = child
    .stderr
    .take()
    .map(|stderr| state.resource_table.add(ChildStderrResource::from(stderr)));

  #[cfg(windows)]
  let stderr_rid = child
    .stderr
    .take()
    .map(deno_io::ChildStderrReader::from_std)
    .transpose()?
    .map(|stderr| state.resource_table.add(ChildStderrResource::from(stderr)));

  // Convert extra pipe fds to resource IDs for the Deno API.
  let extra_pipe_rids = extra_pipe_fds
    .into_iter()
    .map(|maybe_fd| {
      maybe_fd
        .map(|fd| {
          let resource = deno_io::BiPipeResource::from_raw_handle(
            fd as deno_io::RawBiPipeHandle,
          )?;
          Ok(state.resource_table.add(resource))
        })
        .transpose()
    })
    .collect::<Result<Vec<_>, std::io::Error>>()
    .map_err(ProcessError::Io)?;

  let child_rid = state.resource_table.add(ChildResource {
    child: RefCell::new(child),
    pid,
    kill_on_drop: Cell::new(!detached),
  });

  Ok(Child {
    rid: child_rid,
    pid,
    stdin_rid,
    stdout_rid,
    stderr_rid,
    ipc_pipe_rid,
    extra_pipe_rids,
  })
}

/// denext (DENEXT.md item 615): the parent ends of the extra stdio pipes
/// `create_command` made on Windows are raw HANDLEs; node:child_process
/// opens them with `Pipe.open(fd)`, which takes a CRT fd, so wrap each one
/// (the CRT fd then owns the HANDLE). On a failure every HANDLE and CRT fd
/// in the list is closed, none leaks.
#[cfg(windows)]
fn extra_pipe_handles_to_crt_fds(
  handles: Vec<Option<i64>>,
) -> Result<Vec<Option<i64>>, ProcessError> {
  let mut fds = Vec::with_capacity(handles.len());
  let mut rest = handles.into_iter();
  while let Some(handle) = rest.next() {
    let Some(handle) = handle else {
      fds.push(None);
      continue;
    };
    // SAFETY: `handle` is a pipe HANDLE from `bi_pipe_pair_raw` that this
    // list owns; on success the CRT fd takes it over.
    let crt_fd = unsafe { libc::open_osfhandle(handle as isize, 0) };
    if crt_fd == -1 {
      let err = crt_error();
      for handle in std::iter::once(handle).chain(rest.flatten()) {
        // SAFETY: each HANDLE is owned by this list and not wrapped yet.
        unsafe {
          windows_sys::Win32::Foundation::CloseHandle(handle as _);
        }
      }
      for fd in fds.into_iter().flatten() {
        // SAFETY: each fd was opened above and is owned by this list.
        unsafe {
          libc::close(fd as i32);
        }
      }
      return Err(ProcessError::Io(err));
    }
    fds.push(Some(crt_fd as i64));
  }
  Ok(fds)
}

/// Extract a raw OS file descriptor from a tokio child stdio handle.
/// On Unix, uses `into_owned_fd()`. On Windows, uses `into_owned_handle()`
/// + `open_osfhandle` to produce a CRT fd.
macro_rules! child_stdio_to_fd {
  ($child:expr, $field:ident) => {{
    #[cfg(not(windows))]
    {
      $child
        .$field
        .take()
        .map(|h| {
          use std::os::unix::io::IntoRawFd;
          h.into_owned_fd()
            .map(|fd| fd.into_raw_fd() as i64)
            .map_err(ProcessError::Io)
        })
        .transpose()?
    }
    #[cfg(windows)]
    {
      $child
        .$field
        .take()
        .map(|h| {
          use std::os::windows::io::IntoRawHandle;
          let raw_handle = h.into_raw_handle();
          // SAFETY: raw_handle is a valid OS handle from the child process.
          let crt_fd = unsafe { libc::open_osfhandle(raw_handle as isize, 0) };
          if crt_fd == -1 {
            return Err(ProcessError::Io(crt_error()));
          }
          Ok(crt_fd as i64)
        })
        .transpose()?
    }
  }};
}

/// Spawn for Node compat: returns raw OS file descriptors for stdio
/// instead of resource IDs, so the Node polyfill can use Pipe.open(fd).
fn spawn_child_node(
  state: &mut OpState,
  command: Command,
  verified: Option<embedded_program::VerifiedProgram>,
  ipc_pipe_rid: Option<ResourceId>,
  extra_pipe_fds: Vec<Option<i64>>,
  detached: bool,
) -> Result<NodeChild, ProcessError> {
  // node:child_process opens each extra pipe with `Pipe.open(fd)`, which
  // takes a CRT fd on Windows; `create_command` hands out the HANDLE.
  #[cfg(windows)]
  let extra_pipe_fds = extra_pipe_handles_to_crt_fds(extra_pipe_fds)?;
  let (mut child, pid) = spawn_command(command, verified.as_ref())?;
  refuse_if_changed_since_check(verified, &mut child)?;

  let stdin_fd = child_stdio_to_fd!(child, stdin);
  let stdout_fd = child_stdio_to_fd!(child, stdout);
  let stderr_fd = child_stdio_to_fd!(child, stderr);

  {
    let fd_table = state.borrow_mut::<deno_io::FdTable>();
    for fd in [stdin_fd, stdout_fd, stderr_fd]
      .into_iter()
      .flatten()
      .chain(extra_pipe_fds.iter().flatten().copied())
    {
      fd_table.register_uv_adoptable(fd as i32);
    }
  }

  let child_rid = state.resource_table.add(ChildResource {
    child: RefCell::new(child),
    pid,
    kill_on_drop: Cell::new(!detached),
  });

  Ok(NodeChild {
    rid: child_rid,
    pid,
    stdin_fd,
    stdout_fd,
    stderr_fd,
    ipc_pipe_rid,
    extra_pipe_fds,
  })
}

#[allow(
  clippy::too_many_arguments,
  reason = "the spawn inputs the permission check reads"
)]
fn compute_run_cmd_and_check_permissions(
  arg_cmd: &str,
  arg_cwd: Option<&str>,
  arg_envs: &[(String, String)],
  arg_clear_env: bool,
  state: &mut OpState,
  api_name: &str,
  allow_cwd_inherit: bool,
  ipc: bool,
) -> Result<
  (PathBuf, RunEnv, Option<embedded_program::VerifiedProgram>),
  ProcessError,
> {
  let clean_run_env = state.borrow::<PermissionsContainer>().clean_run_env();
  let run_env = compute_run_env(
    arg_cwd,
    arg_envs,
    arg_clear_env,
    allow_cwd_inherit,
    clean_run_env.as_deref(),
  )
  .map_err(|e| ProcessError::SpawnFailed {
    command: arg_cmd.to_string(),
    error: Box::new(e),
  })?;
  let cmd =
    resolve_cmd(arg_cmd, &run_env).map_err(|e| ProcessError::SpawnFailed {
      command: arg_cmd.to_string(),
      error: Box::new(e),
    })?;
  let self_fork_exe = is_authorized_self_fork(&cmd, ipc);
  check_run_permission(
    state,
    &RunQueryDescriptor::Path(
      PathQueryDescriptor::new_known_absolute(Cow::Borrowed(&cmd))
        .with_requested(arg_cmd.to_string()),
    ),
    &run_env,
    api_name,
    self_fork_exe.is_some(),
  )?;
  // A fork of this executable runs the resolved path the check compared,
  // not `cmd`, which may name something else by now.
  let cmd = self_fork_exe.unwrap_or(cmd);
  // denext (DENEXT.md item 232): a program the app carries runs only as it
  // was packaged, whoever spawns it.
  // It runs the path that was checked, not the spelling the app used.
  match embedded_program::check(&cmd) {
    Ok(Some(verified)) => {
      let checked = verified.path().to_path_buf();
      Ok((checked, run_env, Some(verified)))
    }
    Ok(None) => Ok((cmd, run_env, None)),
    Err(message) => Err(
      CheckRunPermissionError::Other(JsErrorBox::new("NotCapable", message))
        .into(),
    ),
  }
}

/// denext (`--clean-run-env`): what a spawned program still inherits. None
/// of these makes a program run code it was not asked to; the variables that
/// do (`BASH_ENV`, `NODE_OPTIONS`, `PYTHONSTARTUP`, `VIMINIT`, `GIT_*`,
/// `LD_*` / `DYLD_*`, …) are exactly what the option keeps out.
const CLEAN_RUN_ENV_NAMES: &[&str] = &[
  "PATH", "HOME", "LANG", "TERM", "TMPDIR", "TEMP", "TMP", "USER", "USERNAME",
];

/// Prefixes of [`CLEAN_RUN_ENV_NAMES`] (the locale categories).
const CLEAN_RUN_ENV_PREFIXES: &[&str] = &["LC_"];

/// On Windows, what programs need to start and find the system and the user's
/// folders.
#[cfg(windows)]
const CLEAN_RUN_ENV_WINDOWS_NAMES: &[&str] = &[
  "SystemRoot",
  "SystemDrive",
  "windir",
  "ComSpec",
  "PATHEXT",
  "USERPROFILE",
  "APPDATA",
  "LOCALAPPDATA",
];

/// denext: whether `--clean-run-env` lets a spawned program inherit the
/// variable `key`: a name of the minimal set, or one `pass_through` names
/// (`NAME`, or `PREFIX*` for every name that starts with `PREFIX`). Names
/// compare as the OS does: ignoring case on Windows, exactly elsewhere. A
/// name that isn't Unicode is never kept.
fn clean_run_env_keeps(key: &OsStr, pass_through: &[String]) -> bool {
  let Some(key) = key.to_str() else {
    return false;
  };
  fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) {
      a.eq_ignore_ascii_case(b)
    } else {
      a == b
    }
  }
  fn starts_with(key: &str, prefix: &str) -> bool {
    key
      .get(..prefix.len())
      .is_some_and(|start| same(start, prefix))
  }
  #[cfg(windows)]
  let windows_names = CLEAN_RUN_ENV_WINDOWS_NAMES;
  #[cfg(not(windows))]
  let windows_names: &[&str] = &[];
  CLEAN_RUN_ENV_NAMES
    .iter()
    .chain(windows_names)
    .any(|name| same(key, name))
    || CLEAN_RUN_ENV_PREFIXES
      .iter()
      .any(|prefix| starts_with(key, prefix))
    || pass_through
      .iter()
      .any(|entry| match entry.strip_suffix('*') {
        Some(prefix) => starts_with(key, prefix),
        None => same(key, entry),
      })
}

#[derive(Debug)]
struct EnvVarKey {
  inner: OsString,
  // Windows treats env vars as case insensitive, so use
  // a normalized value for comparisons instead of the raw
  // case sensitive value
  #[cfg(windows)]
  normalized: OsString,
}

impl EnvVarKey {
  pub fn new(value: OsString) -> Self {
    Self {
      #[cfg(windows)]
      normalized: value.to_ascii_uppercase(),
      inner: value,
    }
  }

  pub fn from_str(value: &str) -> Self {
    Self::new(OsString::from(value))
  }

  pub fn into_inner(self) -> OsString {
    self.inner
  }

  pub fn comparison_value(&self) -> &OsString {
    #[cfg(windows)]
    {
      &self.normalized
    }
    #[cfg(not(windows))]
    {
      &self.inner
    }
  }
}

impl std::hash::Hash for EnvVarKey {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.comparison_value().hash(state);
  }
}

impl std::cmp::Eq for EnvVarKey {}
impl std::cmp::PartialEq for EnvVarKey {
  fn eq(&self, other: &Self) -> bool {
    self.comparison_value() == other.comparison_value()
  }
}

/// denext: variables every child process gets with the values pinned here
/// at startup, whatever environment the caller passes (`clearEnv`, an `env`
/// without them, or other values for them). Inside a jailed npm lifecycle
/// script the CLI pins the jail's own variable, so a `deno` the script starts
/// through `node:child_process` or `Deno.Command` clamps itself to the jail
/// even when the caller dropped or rewrote the variable; inside a kernel
/// sandbox it pins the inherited policy's carrier the same way.
static PINNED_CHILD_ENV: std::sync::Mutex<Vec<(OsString, OsString)>> =
  std::sync::Mutex::new(Vec::new());

/// Pins `key` = `value` into every child's environment (see
/// [`PINNED_CHILD_ENV`]); only the first call for a key takes effect.
pub fn pin_child_env_var(key: OsString, value: OsString) {
  let mut pinned = PINNED_CHILD_ENV.lock().unwrap();
  if !pinned.iter().any(|(k, _)| *k == key) {
    pinned.push((key, value));
  }
}

/// denext: descriptors every child process this crate starts inherits
/// (`Deno.Command`, `node:child_process`), and no other child does: they
/// stay close-on-exec in this process, and the flag is cleared in each such
/// child between the fork and the exec. The kernel sandbox's broker dial
/// is kept this way, so a process started by other code (a jailed npm
/// lifecycle script, whose confinement is narrower than this run's) never
/// gets it.
#[cfg(unix)]
static PINNED_CHILD_FDS: std::sync::Mutex<Vec<i32>> =
  std::sync::Mutex::new(Vec::new());

/// Pins `fd` into every child this crate starts (see [`PINNED_CHILD_FDS`]).
/// The caller keeps it open and close-on-exec.
#[cfg(unix)]
pub fn pin_child_fd(fd: i32) {
  let mut pinned = PINNED_CHILD_FDS.lock().unwrap();
  if !pinned.contains(&fd) {
    pinned.push(fd);
  }
}

/// The pinned descriptors (see [`PINNED_CHILD_FDS`]).
#[cfg(unix)]
pub fn pinned_child_fds() -> Vec<i32> {
  PINNED_CHILD_FDS.lock().unwrap().clone()
}

/// Has the child of `command` keep the pinned descriptors across its exec.
#[cfg(unix)]
fn inherit_pinned_child_fds(command: &mut Command) {
  let fds = pinned_child_fds();
  if fds.is_empty() {
    return;
  }
  // SAFETY: `fcntl` is async-signal-safe, and the closure allocates nothing
  // (the list was copied before the fork)
  unsafe {
    command.pre_exec(move || {
      for &fd in &fds {
        // one that is closed by now is simply not inherited
        libc::fcntl(fd, libc::F_SETFD, 0);
      }
      Ok(())
    });
  }
}

/// Pins `key` = `value` like [`pin_child_env_var`], replacing an earlier
/// value: a compiled program that applies its own kernel sandbox in place
/// replaces the carrier it inherited with the one that holds its own layer
/// too (DENEXT.md item 473).
pub fn repin_child_env_var(key: OsString, value: OsString) {
  let mut pinned = PINNED_CHILD_ENV.lock().unwrap();
  pinned.retain(|(k, _)| *k != key);
  pinned.push((key, value));
}

/// Sets the pinned variables over whatever `envs` holds.
fn apply_pinned_child_env(
  envs: &mut HashMap<EnvVarKey, OsString>,
  pinned: &[(OsString, OsString)],
) {
  for (key, value) in pinned {
    envs.insert(EnvVarKey::new(key.clone()), value.clone());
  }
}

struct RunEnv {
  envs: HashMap<EnvVarKey, OsString>,
  /// Best-effort cwd used for resolving relative cmd paths and PATH lookups.
  /// When the cwd cannot be determined and the caller permits inheritance
  /// (see `set_cwd_on_command`), this is set to `"."` as a placeholder.
  cwd: PathBuf,
  /// When `false`, the spawned `Command` should not have its cwd set
  /// explicitly so that the child inherits the parent's (possibly unlinked)
  /// cwd. This matches Node.js semantics for `child_process.spawn` and is
  /// only enabled for Node-compat code paths.
  set_cwd_on_command: bool,
}

/// Computes the current environment, which will then be used to inform
/// permissions and finally spawning. This is very important to compute
/// ahead of time so that the environment used to verify permissions is
/// the same environment used to spawn the sub command. This protects against
/// someone doing timing attacks by changing the environment on a worker.
///
/// `allow_cwd_inherit` controls whether spawning is allowed to proceed when
/// no explicit cwd was passed and `current_dir()` fails (e.g. the parent's
/// cwd has been unlinked). Only Node-compat ops opt into this; Deno's own
/// `Deno.run` / `Deno.Command` keep the existing strict behavior.
///
/// `clean_run_env` (denext, `--clean-run-env`): when `Some`, only the
/// variables [`clean_run_env_keeps`] keeps are inherited; `arg_envs` are
/// still set on top, and with `arg_clear_env` nothing is inherited anyway.
fn compute_run_env(
  arg_cwd: Option<&str>,
  arg_envs: &[(String, String)],
  arg_clear_env: bool,
  allow_cwd_inherit: bool,
  clean_run_env: Option<&[String]>,
) -> Result<RunEnv, ProcessError> {
  #[allow(
    clippy::disallowed_methods,
    reason = "ok for now because launching a sub process requires the real fs"
  )]
  let current_dir = std::env::current_dir();
  let (cwd, set_cwd_on_command) = match arg_cwd {
    Some(cwd_arg) => {
      let arg_path = Path::new(cwd_arg);
      if arg_path.is_absolute() {
        (
          deno_path_util::normalize_path(Cow::Borrowed(arg_path)).into_owned(),
          true,
        )
      } else {
        let base = current_dir.map_err(ProcessError::FailedResolvingCwd)?;
        (resolve_path(cwd_arg, &base), true)
      }
    }
    None => match current_dir {
      Ok(c) => (c, true),
      Err(_) if allow_cwd_inherit => (PathBuf::from("."), false),
      Err(e) => return Err(ProcessError::FailedResolvingCwd(e)),
    },
  };
  let mut envs = if arg_clear_env {
    arg_envs
      .iter()
      .map(|(k, v)| (EnvVarKey::from_str(k), OsString::from(v)))
      .collect()
  } else {
    // The inherited environment, including variables the embedder provides
    // without `setenv` (`deno_os::set_env_overlay_var`), but not the ones it
    // keeps to this process (`set_env_overlay_var_not_inherited`).
    let mut envs = deno_os::env_vars_os_for_child_process()
      .into_iter()
      .filter(|(k, _)| {
        clean_run_env
          .is_none_or(|pass_through| clean_run_env_keeps(k, pass_through))
      })
      .map(|(k, v)| (EnvVarKey::new(k), v))
      .collect::<HashMap<_, _>>();
    for (key, value) in arg_envs {
      envs.insert(EnvVarKey::from_str(key), OsString::from(value));
    }
    envs
  };
  apply_pinned_child_env(&mut envs, &PINNED_CHILD_ENV.lock().unwrap());
  Ok(RunEnv {
    envs,
    cwd,
    set_cwd_on_command,
  })
}

fn resolve_cmd(cmd: &str, env: &RunEnv) -> Result<PathBuf, ProcessError> {
  let is_path = cmd.contains('/');
  #[cfg(windows)]
  let is_path = is_path || cmd.contains('\\') || Path::new(&cmd).is_absolute();
  if is_path {
    let cmd_path = Path::new(cmd);
    if cmd_path.is_absolute() {
      Ok(deno_path_util::normalize_path(Cow::Borrowed(cmd_path)).into_owned())
    } else if !env.set_cwd_on_command {
      // Relative cmd path can't be resolved without a known cwd.
      Err(ProcessError::FailedResolvingCwd(std::io::Error::from(
        std::io::ErrorKind::NotFound,
      )))
    } else {
      Ok(resolve_path(cmd, &env.cwd))
    }
  } else {
    let path = env.envs.get(&EnvVarKey::new(OsString::from("PATH")));
    // When the cwd is unknown (`set_cwd_on_command == false`) `env.cwd` is
    // a placeholder `"."`. PATH-resolvable names don't need a real cwd; for
    // unqualified names that fall back to a cwd-relative search this is a
    // best-effort lookup that will simply miss when the parent's cwd has
    // been unlinked.
    match deno_permissions::which::which_in(
      sys_traits::impls::RealSys,
      cmd,
      path.cloned(),
      env.cwd.clone(),
    ) {
      Ok(cmd) => Ok(cmd),
      Err(deno_permissions::which::Error::CannotFindBinaryPath) => {
        Err(std::io::Error::from(std::io::ErrorKind::NotFound).into())
      }
      Err(err) => Err(ProcessError::Which(err)),
    }
  }
}

fn resolve_path(path: &str, cwd: &Path) -> PathBuf {
  deno_path_util::normalize_path(Cow::Owned(cwd.join(path))).into_owned()
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum CheckRunPermissionError {
  #[class(inherit)]
  #[error(transparent)]
  Permission(#[from] deno_permissions::PermissionCheckError),
  #[class(inherit)]
  #[error("{0}")]
  Other(JsErrorBox),
}

fn check_run_permission(
  state: &mut OpState,
  cmd: &RunQueryDescriptor,
  run_env: &RunEnv,
  api_name: &str,
  // An embedder-authorized fork of this executable (is_authorized_self_fork):
  // only the LD_* / DYLD_* check below applies to it, when the caller's
  // permissions may authorize it (DENEXT.md item 434).
  self_fork: bool,
) -> Result<(), CheckRunPermissionError> {
  let permissions = state.borrow_mut::<PermissionsContainer>();
  if !permissions.query_run_all(api_name) {
    // error the same on all platforms
    let env_var_names = get_requires_allow_all_env_vars(run_env);
    if !env_var_names.is_empty() {
      // we don't allow users to launch subprocesses with any LD_ or DYLD_*
      // env vars set because this allows executing code (ex. LD_PRELOAD)
      return Err(CheckRunPermissionError::Other(JsErrorBox::new(
        "NotCapable",
        format!(
          "Requires --allow-run permissions to spawn subprocess with {0} environment variable{1}. Alternatively, spawn with {2} environment variable{1} unset.",
          env_var_names.join(", "),
          if env_var_names.len() != 1 { "s" } else { "" },
          if env_var_names.len() != 1 {
            "these"
          } else {
            "the"
          }
        ),
      )));
    }
    if !self_fork || !permissions.may_authorize_self_fork(cmd) {
      permissions.check_run(cmd, api_name)?;
    }
  }
  // denext: the kernel sandbox's warn mode says what is known about the
  // program inside a sandbox (DENEXT.md item 472)
  if deno_permissions::kernel_sandbox_state::is_warning() {
    let program = match cmd {
      RunQueryDescriptor::Path(path) => path.display_name().into_owned(),
      RunQueryDescriptor::Name(name) => name.clone(),
    };
    deno_permissions::kernel_sandbox_state::note_spawn(&program);
  }
  Ok(())
}

/// A program started under a name other than its own. A multi-call program
/// (BusyBox, Toybox, a single-binary coreutils) decides what it is by
/// `argv[0]`, so a run grant for one of its names (`--allow-run=ls`) would
/// otherwise run every one of them (`sh`). Only an unscoped `--allow-run` may
/// choose `argv[0]`. A scoped grant keeps the program's name: the command as
/// it was spelled, or the file name of that spelling or of the resolved
/// program. This executable is exempt (`node:child_process` starts it as
/// `node`; a grant to run it is a grant to run anything already).
pub fn check_argv0(
  state: &mut OpState,
  spelled: &str,
  resolved: &Path,
  argv0: &str,
  api_name: &str,
) -> Result<(), CheckRunPermissionError> {
  let argv0_os = OsStr::new(argv0);
  let is_name_of =
    |path: &Path| path.file_name().is_some_and(|name| name == argv0_os);
  if argv0 == spelled
    || argv0_os == resolved.as_os_str()
    || is_name_of(Path::new(spelled))
    || is_name_of(resolved)
    || std::env::current_exe().is_ok_and(|exe| exe == resolved)
  {
    return Ok(());
  }
  let permissions = state.borrow_mut::<PermissionsContainer>();
  if permissions.query_run_all(api_name) {
    return Ok(());
  }
  Err(CheckRunPermissionError::Other(JsErrorBox::new(
    "NotCapable",
    format!(
      "Requires --allow-run permissions to spawn subprocess with an argv0 ({argv0:?}) other than the program's name. Alternatively, spawn without the argv0 option."
    ),
  )))
}

fn get_requires_allow_all_env_vars(env: &RunEnv) -> Vec<&str> {
  fn requires_allow_all(key: &str) -> bool {
    fn starts_with_ignore_case(key: &str, search_value: &str) -> bool {
      if let Some((key, _)) = key.split_at_checked(search_value.len()) {
        search_value.eq_ignore_ascii_case(key)
      } else {
        false
      }
    }

    let key = key.trim();
    // we could be more targted here, but there are quite a lot of
    // LD_* and DYLD_* env variables
    starts_with_ignore_case(key, "LD_") || starts_with_ignore_case(key, "DYLD_")
  }

  fn is_empty(value: &OsString) -> bool {
    value.is_empty()
  }

  let mut found_envs = env
    .envs
    .iter()
    .filter_map(|(k, v)| {
      let key = k.comparison_value().to_str()?;
      if requires_allow_all(key) && !is_empty(v) {
        Some(key)
      } else {
        None
      }
    })
    .collect::<Vec<_>>();
  found_envs.sort();
  found_envs
}

/// A spawn that failed never hands its IPC channel to JavaScript, so nothing
/// would close the parent's end: close it here (DENEXT.md item 465). Before,
/// each failed `spawn(..., { stdio: [..., "ipc"] })` (a missing program) left
/// the channel's resource and its descriptors open for the process's life.
fn close_ipc_of_failed_spawn<T>(
  state: &mut OpState,
  child: &Result<T, ProcessError>,
  pipe_rid: Option<ResourceId>,
) {
  if child.is_err()
    && let Some(rid) = pipe_rid
    && let Ok(resource) = state.resource_table.take_any(rid)
  {
    resource.close();
  }
}

#[op2(stack_trace)]
fn op_spawn_child(
  state: &mut OpState,
  #[serde] args: SpawnArgs,
  #[string] api_name: String,
) -> Result<Child, ProcessError> {
  let detached = args.detached;
  #[cfg(unix)]
  let retry_args = args.clone();
  let (command, pipe_rid, extra_pipe_fds, handles_to_close, verified) =
    create_command(
      state, args, &api_name, /* allow_cwd_inherit */ false,
      /* wrap_in_shell */ false,
    )?;
  let child =
    spawn_child(state, command, verified, pipe_rid, extra_pipe_fds, detached);
  close_ipc_of_failed_spawn(state, &child, pipe_rid);
  for handle in handles_to_close {
    deno_io::close_raw_handle(handle);
  }
  #[cfg(unix)]
  if matches!(&child, Err(err) if err.is_enoexec()) {
    let (command, pipe_rid, extra_pipe_fds, handles_to_close, verified) =
      create_command(
        state, retry_args, &api_name, /* allow_cwd_inherit */ false,
        /* wrap_in_shell */ true,
      )?;
    let child =
      spawn_child(state, command, verified, pipe_rid, extra_pipe_fds, detached);
    close_ipc_of_failed_spawn(state, &child, pipe_rid);
    for handle in handles_to_close {
      deno_io::close_raw_handle(handle);
    }
    return child;
  }
  child
}

/// Node compat version of op_spawn_child: returns raw OS file descriptors
/// for stdio instead of resource IDs.
#[op2(stack_trace)]
fn op_node_spawn_child(
  state: &mut OpState,
  #[serde] args: SpawnArgs,
  #[string] api_name: String,
) -> Result<NodeChild, ProcessError> {
  let detached = args.detached;
  #[cfg(unix)]
  let retry_args = args.clone();
  // `child_process.spawn` in Node tolerates the parent's cwd being unlinked
  // by inheriting it, so allow cwd inheritance for Node-compat spawns.
  let (command, pipe_rid, extra_pipe_fds, handles_to_close, verified) =
    create_command(
      state, args, &api_name, /* allow_cwd_inherit */ true,
      /* wrap_in_shell */ false,
    )?;
  let child = spawn_child_node(
    state,
    command,
    verified,
    pipe_rid,
    extra_pipe_fds,
    detached,
  );
  close_ipc_of_failed_spawn(state, &child, pipe_rid);
  for handle in handles_to_close {
    deno_io::close_raw_handle(handle);
  }
  #[cfg(unix)]
  if matches!(&child, Err(err) if err.is_enoexec()) {
    let (command, pipe_rid, extra_pipe_fds, handles_to_close, verified) =
      create_command(
        state, retry_args, &api_name, /* allow_cwd_inherit */ true,
        /* wrap_in_shell */ true,
      )?;
    let child = spawn_child_node(
      state,
      command,
      verified,
      pipe_rid,
      extra_pipe_fds,
      detached,
    );
    close_ipc_of_failed_spawn(state, &child, pipe_rid);
    for handle in handles_to_close {
      deno_io::close_raw_handle(handle);
    }
    return child;
  }
  child
}

#[op2]
#[allow(
  clippy::await_holding_refcell_ref,
  reason = "ref is dropped before await points"
)]
async fn op_spawn_wait(
  state: Rc<RefCell<OpState>>,
  #[smi] rid: ResourceId,
) -> Result<ChildStatus, ProcessError> {
  let resource = state
    .borrow_mut()
    .resource_table
    .get::<ChildResource>(rid)
    .map_err(ProcessError::Resource)?;
  let result = resource
    .child
    .try_borrow_mut()
    .map_err(ProcessError::BorrowMut)?
    .wait()
    .await?
    .try_into()?;
  if let Ok(resource) = state.borrow_mut().resource_table.take_any(rid) {
    resource.close();
  }
  Ok(result)
}

#[op2(stack_trace)]
fn op_spawn_sync(
  state: &mut OpState,
  #[serde] args: SpawnArgs,
) -> Result<SpawnOutput, ProcessError> {
  let stdout = matches!(args.stdio.stdout, StdioOrFd::Stdio(Stdio::Piped));
  let stderr = matches!(args.stdio.stderr, StdioOrFd::Stdio(Stdio::Piped));
  let input = args.input.clone();
  let timeout = args.timeout;
  let max_buffer = args.max_buffer;
  #[cfg(unix)]
  let kill_signal = args.kill_signal.clone();
  #[cfg(unix)]
  let retry_args = args.clone();
  // `verified` is held for the spawn (DENEXT.md item 232).
  #[cfg_attr(
    windows,
    allow(unused_mut, reason = "the ENOEXEC retry is Unix-only")
  )]
  let (mut command, _, _, _, mut verified) = create_command(
    state,
    args,
    "Deno.Command().outputSync()",
    /* allow_cwd_inherit */ false,
    /* wrap_in_shell */ false,
  )?;

  // When a timeout is specified on Unix, create a new process group so the
  // watchdog can kill the entire tree (shell + children), not just the shell.
  //
  // The `maxBuffer` kill path deliberately does NOT force a new group. Node's
  // spawnSync defaults `maxBuffer` to 1 MiB, so doing so would move every
  // spawnSync child with a piped stdout/stderr into its own process group,
  // detaching it from the controlling terminal's foreground group. That breaks
  // TTY operations like `setRawMode` on inherited stdin: a background-group
  // `tcsetattr` raises SIGTTOU, which stops the child and hangs the parent.
  // Node enforces `maxBuffer` by killing only the direct child, so the
  // maxBuffer reader threads below do the same (see `kill_child`).
  #[cfg(unix)]
  if timeout.is_some_and(|t| t > 0) {
    command.process_group(0);
  }

  let mut child = match command.spawn() {
    Ok(child) => child,
    // A shebang-less script (or other file the kernel can't exec directly)
    // fails with `ENOEXEC` on Linux; retry it through `/bin/sh` to match the
    // POSIX `execvp` / Node.js behavior.
    #[cfg(unix)]
    Err(err) if err.raw_os_error() == Some(libc::ENOEXEC) => {
      let (mut command, _, _, _, retry_verified) = create_command(
        state,
        retry_args,
        "Deno.Command().outputSync()",
        /* allow_cwd_inherit */ false,
        /* wrap_in_shell */ true,
      )?;
      verified = retry_verified;
      if timeout.is_some_and(|t| t > 0) {
        command.process_group(0);
      }
      command.spawn().map_err(|e| ProcessError::SpawnFailed {
        command: command.get_program().to_string_lossy().into_owned(),
        error: Box::new(e.into()),
      })?
    }
    Err(err) => {
      return Err(ProcessError::SpawnFailed {
        command: spawn_error_name(command.get_program(), verified.as_ref()),
        error: Box::new(err.into()),
      });
    }
  };
  // As the asynchronous spawns do (DENEXT.md item 232): a program that changed
  // between the check and the exec is ended, and the spawn refused.
  #[cfg(unix)]
  if verified.as_ref().is_some_and(|v| !v.unchanged()) {
    let _ = child.kill();
    let _ = child.wait();
    return Err(changed_since_check_error());
  }
  drop(verified);
  #[cfg(unix)]
  let pid = child.id();
  #[cfg(windows)]
  let pid = child.id().expect("Process ID should be set.");
  if let Some(input) = input {
    let mut stdin = child.stdin.take().ok_or_else(|| {
      ProcessError::Io(std::io::Error::other("stdin is not available"))
    })?;
    stdin.write_all(&input)?;
    stdin.flush()?;
  }

  // Resolve the configured kill signal once so it can be shared with the
  // background threads that enforce timeout and maxBuffer. On Windows there
  // are no real Unix signals, but the signal is still tracked so JS can
  // surface the configured `killSignal` to callers.
  #[cfg(unix)]
  let kill_signal_int: i32 = match &kill_signal {
    Some(KillSignal::Number(n)) => *n,
    Some(KillSignal::String(s)) => {
      deno_signals::signal_str_to_int(s).unwrap_or(libc::SIGTERM)
    }
    None => libc::SIGTERM,
  };

  #[cfg(unix)]
  let child_pid_for_kill = child.id();
  #[cfg(windows)]
  let child_pid_for_kill = child.id().expect("Process ID should be set.");

  // How far the kill should reach.
  enum KillScope {
    // Signal the child's whole process group. Only valid on the timeout path,
    // where `process_group(0)` above made the child a group leader; this also
    // reaps shell-wrapped subprocesses.
    ProcessGroup,
    // Signal only the direct child. Used by the maxBuffer path, matching Node,
    // which never moves the child into a new group for `maxBuffer`.
    Child,
  }

  // Kill the spawned child with the requested scope.
  let kill_child: Arc<dyn Fn(KillScope) + Send + Sync> =
    Arc::new(move |scope: KillScope| {
      #[cfg(unix)]
      {
        // A negative PID targets the process group. There is a minor race
        // window if the child has already exited and the PID was recycled; in
        // practice the watchdog and readers race against EOF / wait()
        // returning so this window is negligible.
        let pid = child_pid_for_kill as i32;
        let target = match scope {
          KillScope::ProcessGroup => -pid,
          KillScope::Child => pid,
        };
        // SAFETY: `target` references the just-spawned child (or its group).
        unsafe {
          libc::kill(target, kill_signal_int);
        }
      }
      #[cfg(windows)]
      {
        // Windows has no process groups here; both scopes terminate the direct
        // child.
        let _ = scope;
        // SAFETY: standard Win32 calls; child_pid_for_kill is a valid PID.
        unsafe {
          let handle = windows_sys::Win32::System::Threading::OpenProcess(
            windows_sys::Win32::System::Threading::PROCESS_TERMINATE,
            false.into(),
            child_pid_for_kill,
          );
          if !handle.is_null() {
            windows_sys::Win32::System::Threading::TerminateProcess(handle, 1);
            windows_sys::Win32::Foundation::CloseHandle(handle);
          }
        }
      }
    });

  // Take stdout/stderr pipes from child so we can read them in background
  // threads. This lets us drop the pipes on timeout to unblock the readers
  // (matching libuv's behavior of stopping pipe reads after process kill).
  let child_stdout = child.stdout.take();
  let child_stderr = child.stderr.take();

  let killed_by_max_buffer = Arc::new(AtomicBool::new(false));

  // Read a pipe to EOF, enforcing `max_buffer` if set. On overflow the first
  // reader to notice flips `killed_by_max_buffer` (CAS-style) and kills the
  // child; the subsequent EOF lets both reader threads return.
  fn read_with_limit<R: std::io::Read>(
    mut pipe: R,
    max_buffer: Option<u64>,
    killed_by_max_buffer: Arc<AtomicBool>,
    kill_child: Arc<dyn Fn(KillScope) + Send + Sync>,
  ) -> Vec<u8> {
    let mut buf = Vec::new();
    // No limit: fall back to read_to_end so we don't waste cycles checking.
    let Some(limit) = max_buffer else {
      let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
      return buf;
    };
    let mut tmp = [0u8; 64 * 1024];
    let mut overflowed = false;
    loop {
      match pipe.read(&mut tmp) {
        Ok(0) => break,
        Ok(n) => {
          if !overflowed {
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() as u64 > limit {
              overflowed = true;
              if !killed_by_max_buffer.swap(true, Ordering::SeqCst) {
                // Kill only the direct child (matching Node); no process
                // group is created for the maxBuffer path.
                kill_child(KillScope::Child);
              }
            }
          }
          // After overflow, drain the pipe without buffering further so
          // the child's pending writes don't keep the pipe open.
        }
        Err(_) => break,
      }
    }
    buf
  }

  let stdout_handle = child_stdout.map(|pipe| {
    let killed = killed_by_max_buffer.clone();
    let kill_child = kill_child.clone();
    std::thread::spawn(move || {
      read_with_limit(pipe, max_buffer, killed, kill_child)
    })
  });
  let stderr_handle = child_stderr.map(|pipe| {
    let killed = killed_by_max_buffer.clone();
    let kill_child = kill_child.clone();
    std::thread::spawn(move || {
      read_with_limit(pipe, max_buffer, killed, kill_child)
    })
  });

  // If timeout is specified, spawn a thread that will kill the child
  // after the timeout expires. Uses a condvar so the timer thread can be
  // cancelled promptly when the child exits before the deadline.
  let killed_by_timeout = Arc::new(AtomicBool::new(false));
  let cancel = Arc::new((Mutex::new(false), Condvar::new()));
  if let Some(timeout_ms) = timeout
    && timeout_ms > 0
  {
    let killed = killed_by_timeout.clone();
    let cancel2 = cancel.clone();
    let kill_child = kill_child.clone();
    std::thread::spawn(move || {
      let (lock, cvar) = &*cancel2;
      let guard = lock.lock().unwrap();
      let timeout = std::time::Duration::from_millis(timeout_ms);
      let (guard, wait_result) = cvar
        .wait_timeout_while(guard, timeout, |cancelled| !*cancelled)
        .unwrap();
      // If cancelled or woken before the timeout, the child already exited.
      if *guard || !wait_result.timed_out() {
        return;
      }
      killed.store(true, Ordering::SeqCst);
      // Kill the whole process group: a new group was created above when a
      // timeout is set, so this also reaps shell-wrapped subprocesses.
      kill_child(KillScope::ProcessGroup);
    });
  }
  drop(kill_child);

  #[cfg(unix)]
  let status = child.wait().map_err(|e| ProcessError::SpawnFailed {
    command: command.get_program().to_string_lossy().into_owned(),
    error: Box::new(e.into()),
  })?;
  #[cfg(windows)]
  let status =
    child
      .wait_blocking()
      .map_err(|e| ProcessError::SpawnFailed {
        command: command.get_program().to_string_lossy().into_owned(),
        error: Box::new(e.into()),
      })?;

  // Cancel the timeout thread if it's still waiting.
  {
    let (lock, cvar) = &*cancel;
    let mut cancelled = lock.lock().unwrap();
    *cancelled = true;
    cvar.notify_one();
  }

  let timed_out = killed_by_timeout.load(Ordering::SeqCst);
  let buffered_overflow = killed_by_max_buffer.load(Ordering::SeqCst);

  // Collect stdout/stderr from background reader threads.
  // On Unix, the process group kill ensures all children are dead and
  // pipes reach EOF, so join() completes immediately.
  // On Windows, TerminateProcess closes the child's pipe ends, so
  // join() also completes promptly for the direct child. In the rare
  // case of orphaned grandchildren holding pipes, we use a short
  // join timeout to avoid blocking indefinitely.
  let collect_pipe = |handle: Option<std::thread::JoinHandle<Vec<u8>>>| {
    let h = handle?;
    #[cfg(unix)]
    {
      h.join().ok()
    }
    #[cfg(windows)]
    {
      if timed_out || buffered_overflow {
        // Brief timeout to avoid blocking on orphaned grandchildren.
        let start = std::time::Instant::now();
        loop {
          if h.is_finished() {
            return h.join().ok();
          }
          if start.elapsed() > std::time::Duration::from_millis(200) {
            return None;
          }
          std::thread::sleep(std::time::Duration::from_millis(10));
        }
      } else {
        h.join().ok()
      }
    }
  };
  let stdout_bytes = collect_pipe(stdout_handle).unwrap_or_default();
  let stderr_bytes = collect_pipe(stderr_handle).unwrap_or_default();

  Ok(SpawnOutput {
    pid,
    status: status.try_into()?,
    stdout: if stdout {
      Some(stdout_bytes.into())
    } else {
      None
    },
    stderr: if stderr {
      Some(stderr_bytes.into())
    } else {
      None
    },
    killed_by_timeout: timed_out,
    killed_by_max_buffer: buffered_overflow,
  })
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum SignalArg {
  String(String),
  Int(i32),
}

#[op2(stack_trace)]
fn op_spawn_kill(
  state: &mut OpState,
  #[smi] rid: ResourceId,
  #[serde] signal: SignalArg,
) -> Result<(), ProcessError> {
  if let Ok(child_resource) = state.resource_table.get::<ChildResource>(rid) {
    deprecated::kill(child_resource.pid as i32, &signal)?;
    return Ok(());
  }
  Err(ProcessError::ChildProcessAlreadyTerminated)
}

/// Disable kill-on-drop for a child process, allowing it to outlive the parent.
/// Called from JS `ChildProcess.unref()`.
#[op2(fast)]
fn op_spawn_child_unref(
  state: &mut OpState,
  #[smi] rid: ResourceId,
) -> Result<(), deno_core::error::ResourceError> {
  let resource = state.resource_table.get::<ChildResource>(rid)?;
  if !state.has::<KillUnrefedChildrenOnDrop>() {
    resource.kill_on_drop.set(false);
  }
  Ok(())
}

/// Re-enable kill-on-drop for a child process.
/// Called from JS `ChildProcess.ref()`.
#[op2(fast)]
fn op_spawn_child_ref(
  state: &mut OpState,
  #[smi] rid: ResourceId,
) -> Result<(), deno_core::error::ResourceError> {
  let resource = state.resource_table.get::<ChildResource>(rid)?;
  resource.kill_on_drop.set(true);
  Ok(())
}

mod deprecated {
  use deno_core::FromV8;
  #[cfg(windows)]
  use deno_subprocess_windows::Child;
  #[cfg(not(windows))]
  use tokio::process::Child;

  use super::*;

  #[derive(FromV8)]
  pub struct RunArgs {
    cmd: Vec<String>,
    cwd: Option<String>,
    env: Vec<(String, String)>,
    #[from_v8(serde)]
    stdin: StdioOrFd,
    #[from_v8(serde)]
    stdout: StdioOrFd,
    #[from_v8(serde)]
    stderr: StdioOrFd,
  }

  struct ChildResource {
    child: AsyncRefCell<Child>,
  }

  impl Resource for ChildResource {
    fn name(&self) -> Cow<'_, str> {
      "child".into()
    }
  }

  impl ChildResource {
    fn borrow_mut(self: Rc<Self>) -> AsyncMutFuture<Child> {
      RcRef::map(self, |r| &r.child).borrow_mut()
    }
  }

  #[derive(ToV8)]
  // TODO(@AaronO): maybe find a more descriptive name or a convention for return structs
  pub struct RunInfo {
    rid: ResourceId,
    pid: Option<u32>,
    stdin_rid: Option<ResourceId>,
    stdout_rid: Option<ResourceId>,
    stderr_rid: Option<ResourceId>,
  }

  #[op2(stack_trace)]
  pub fn op_run(
    state: &mut OpState,
    #[scoped] run_args: RunArgs,
  ) -> Result<RunInfo, ProcessError> {
    let args = run_args.cmd;
    let cmd = args.first().ok_or(ProcessError::MissingCmd)?;
    // `verified` is held for the spawn (DENEXT.md item 232).
    #[cfg_attr(
      not(target_os = "linux"),
      allow(unused_mut, reason = "only Linux execs the verified handle")
    )]
    let (cmd, run_env, mut verified) = compute_run_cmd_and_check_permissions(
      cmd,
      run_args.cwd.as_deref(),
      &run_args.env,
      /* clear env */ false,
      state,
      "Deno.run()",
      /* allow_cwd_inherit */ false,
      /* ipc */ false,
    )?;

    #[cfg(windows)]
    let mut c = Command::new(cmd);
    // On Linux from the handle the program was hashed through, as
    // `create_command` runs it (no fd but stdio goes to this child).
    #[cfg(target_os = "linux")]
    let mut c = match verified.as_mut().and_then(|v| v.exec_path(3)) {
      Some(exec_path) => {
        let mut c = tokio::process::Command::new(exec_path);
        c.arg0(&cmd);
        c
      }
      None => tokio::process::Command::new(cmd),
    };
    #[cfg(all(not(windows), not(target_os = "linux")))]
    let mut c = tokio::process::Command::new(cmd);
    for arg in args.iter().skip(1) {
      c.arg(arg);
    }
    if run_env.set_cwd_on_command {
      c.current_dir(&run_env.cwd);
    }

    c.env_clear();
    for (key, value) in run_env.envs {
      c.env(key.inner, value);
    }

    // TODO: make this work with other resources, eg. sockets
    c.stdin(run_args.stdin.as_stdio()?);
    c.stdout(match run_args.stdout {
      StdioOrFd::Stdio(Stdio::Inherit) => {
        let cs = state.borrow::<ChildProcessStdio>();
        StdStdio::from(cs.stdout.try_clone().map_err(ProcessError::Io)?)
      }
      value => value.as_stdio()?,
    });
    c.stderr(match run_args.stderr {
      StdioOrFd::Stdio(Stdio::Inherit) => {
        let cs = state.borrow::<ChildProcessStdio>();
        StdStdio::from(cs.stderr.try_clone().map_err(ProcessError::Io)?)
      }
      value => value.as_stdio()?,
    });

    // We want to kill child when it's closed
    c.kill_on_drop(true);

    // Spawn the command.
    let mut child = c.spawn()?;
    // As Deno.Command's spawn does (DENEXT.md item 232).
    #[cfg(not(windows))]
    super::refuse_if_changed_since_check(verified, &mut child)?;
    #[cfg(windows)]
    drop(verified);
    let pid = child.id();

    let stdin_rid = match child.stdin.take() {
      Some(child_stdin) => {
        #[cfg(windows)]
        let child_stdin = deno_io::ChildStdinWriter::from_std(child_stdin)?;
        let rid = state
          .resource_table
          .add(ChildStdinResource::from(child_stdin));
        Some(rid)
      }
      None => None,
    };

    let stdout_rid = match child.stdout.take() {
      Some(child_stdout) => {
        #[cfg(windows)]
        let child_stdout = deno_io::ChildStdoutReader::from_std(child_stdout)?;
        let rid = state
          .resource_table
          .add(ChildStdoutResource::from(child_stdout));
        Some(rid)
      }
      None => None,
    };

    let stderr_rid = match child.stderr.take() {
      Some(child_stderr) => {
        #[cfg(windows)]
        let child_stderr = deno_io::ChildStderrReader::from_std(child_stderr)?;
        let rid = state
          .resource_table
          .add(ChildStderrResource::from(child_stderr));
        Some(rid)
      }
      None => None,
    };

    let child_resource = ChildResource {
      child: AsyncRefCell::new(child),
    };
    let child_rid = state.resource_table.add(child_resource);

    Ok(RunInfo {
      rid: child_rid,
      pid,
      stdin_rid,
      stdout_rid,
      stderr_rid,
    })
  }

  #[derive(ToV8)]
  pub struct ProcessStatus {
    got_signal: bool,
    exit_code: i32,
    exit_signal: i32,
  }

  #[op2]
  pub async fn op_run_status(
    state: Rc<RefCell<OpState>>,
    #[smi] rid: ResourceId,
  ) -> Result<ProcessStatus, ProcessError> {
    let resource = state
      .borrow_mut()
      .resource_table
      .get::<ChildResource>(rid)
      .map_err(ProcessError::Resource)?;
    let mut child = resource.borrow_mut().await;
    let run_status = child.wait().await?;
    let code = run_status.code();

    #[cfg(unix)]
    let signal = run_status.signal();
    #[cfg(not(unix))]
    let signal = Default::default();

    code
      .or(signal)
      .expect("Should have either an exit code or a signal.");
    let got_signal = signal.is_some();

    Ok(ProcessStatus {
      got_signal,
      exit_code: code.unwrap_or(-1),
      exit_signal: signal.unwrap_or(-1),
    })
  }

  #[cfg(unix)]
  pub fn kill(pid: i32, signal: &SignalArg) -> Result<(), ProcessError> {
    let signo = match signal {
      SignalArg::Int(n) => *n,
      SignalArg::String(s) => deno_signals::signal_str_to_int(s)
        .map_err(SignalError::InvalidSignalStr)?,
    };
    use nix::sys::signal::Signal;
    use nix::sys::signal::kill as unix_kill;
    use nix::unistd::Pid;

    // Signal 0 is special, it checks if the process exists without sending a signal
    let sig = if signo == 0 {
      None
    } else {
      Some(
        Signal::try_from(signo)
          .map_err(|e| ProcessError::Nix(JsNixError(e)))?,
      )
    };

    unix_kill(Pid::from_raw(pid), sig)
      .map_err(|e| ProcessError::Nix(JsNixError(e)))
  }

  /// Returns whether the process with the given pid is still running.
  ///
  /// Opens the process with `PROCESS_QUERY_LIMITED_INFORMATION` and checks its
  /// exit code. A process that has fully exited cannot be opened (so this
  /// returns `false`), and one that is still running reports `STILL_ACTIVE`.
  #[cfg(not(unix))]
  fn process_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::FALSE;
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;

    // SAFETY: Win32 call
    let handle =
      unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if handle.is_null() {
      return false;
    }
    let mut status: u32 = 0;
    // SAFETY: Win32 call
    let alive = unsafe {
      GetExitCodeProcess(handle, &mut status) != FALSE && status == 259 // STILL_ACTIVE
    };
    // SAFETY: Win32 call
    unsafe {
      CloseHandle(handle);
    }
    alive
  }

  #[cfg(not(unix))]
  pub fn kill(pid: i32, signal: &SignalArg) -> Result<(), ProcessError> {
    use std::io::Error;
    use std::io::ErrorKind::NotFound;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
    use windows_sys::Win32::Foundation::FALSE;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_TERMINATE;
    use windows_sys::Win32::System::Threading::TerminateProcess;

    let signo = match signal {
      SignalArg::Int(n) => *n,
      SignalArg::String(s) => deno_signals::signal_str_to_int(s)
        .map_err(SignalError::InvalidSignalStr)?,
    };

    if signo == 0 {
      // Signal 0 is a health check: verify the process is still alive.
      if process_is_alive(pid as u32) {
        return Ok(());
      } else {
        return Err(Error::from(NotFound).into());
      }
    }

    // On Windows, SIGINT/SIGTERM/SIGKILL/SIGQUIT/SIGABRT all result in
    // process termination via TerminateProcess, matching libuv behavior.
    // SIGABRT is 22 on Windows (CRT), unlike 6 on Unix.
    if !matches!(signo, 2 | 3 | 9 | 15 | 22) {
      return Err(
        SignalError::InvalidSignalStr(deno_signals::InvalidSignalStrError(
          format!("{signo}"),
        ))
        .into(),
      );
    }

    if pid <= 0 {
      Err(ProcessError::InvalidPid)
    } else {
      let handle =
        // SAFETY: Win32 call
        unsafe { OpenProcess(PROCESS_TERMINATE, FALSE, pid as u32) };

      if handle.is_null() {
        // SAFETY: Win32 call
        let err = match unsafe { GetLastError() } {
          ERROR_INVALID_PARAMETER => Error::from(NotFound), // Invalid `pid`.
          // `OpenProcess(PROCESS_TERMINATE, ...)` can fail with
          // `ERROR_ACCESS_DENIED` in the brief window while the child is
          // exiting (or if the pid has been reused). If the process is no
          // longer alive, treat it as `NotFound` (mirroring the Unix `ESRCH`
          // behavior) instead of surfacing a misleading `PermissionError`.
          // See https://github.com/denoland/deno/issues/28882
          ERROR_ACCESS_DENIED if !process_is_alive(pid as u32) => {
            Error::from(NotFound)
          }
          errno => Error::from_raw_os_error(errno as i32),
        };
        Err(err.into())
      } else {
        // SAFETY: Win32 calls
        unsafe {
          let is_terminated = TerminateProcess(handle, 1);
          CloseHandle(handle);
          match is_terminated {
            FALSE => Err(Error::last_os_error().into()),
            TRUE => Ok(()),
            _ => unreachable!(),
          }
        }
      }
    }
  }

  #[op2(stack_trace)]
  pub fn op_kill(
    state: &mut OpState,
    #[smi] pid: i32,
    #[serde] signal: SignalArg,
    #[string] api_name: String,
  ) -> Result<(), ProcessError> {
    if pid != std::process::id() as i32 {
      state
        .borrow_mut::<PermissionsContainer>()
        .check_run_all(&api_name)?;
    }
    kill(pid, &signal)
  }
}

#[cfg(all(test, unix))]
mod tests {
  use std::ffi::CString;

  use super::UnixChildSetupStep;
  use super::apply_unix_child_setup;
  use super::check_identity_syscall_result;
  use super::should_change_cwd_in_pre_exec;
  use super::should_clear_supplementary_groups;
  use super::unix_child_effective_identity_will_change;

  #[test]
  fn supplementary_groups_are_only_cleared_for_identity_options() {
    assert!(!should_clear_supplementary_groups(None, None));
    assert!(should_clear_supplementary_groups(Some(1000), None));
    assert!(should_clear_supplementary_groups(None, Some(1000)));
    assert!(should_clear_supplementary_groups(Some(1000), Some(1000)));
    assert!(!should_change_cwd_in_pre_exec(None, None, true));
    assert!(!should_change_cwd_in_pre_exec(Some(1000), None, false));
    assert!(should_change_cwd_in_pre_exec(Some(1000), None, true));
    assert!(should_change_cwd_in_pre_exec(None, Some(1000), true));

    // SAFETY: getegid and geteuid are async-signal-safe and cannot fail.
    let (current_uid, current_gid) =
      unsafe { (libc::geteuid() as u32, libc::getegid() as u32) };
    assert!(!unix_child_effective_identity_will_change(
      Some(current_uid),
      Some(current_gid)
    ));
    assert!(unix_child_effective_identity_will_change(
      Some(current_uid.wrapping_add(1)),
      Some(current_gid)
    ));
    assert!(unix_child_effective_identity_will_change(
      Some(current_uid),
      Some(current_gid.wrapping_add(1))
    ));
  }

  #[test]
  fn identity_syscall_failure_returns_os_error() {
    // SAFETY: -1 is not a valid file descriptor, so this only sets errno.
    assert_eq!(unsafe { libc::close(-1) }, -1);
    let error = check_identity_syscall_result(-1).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EBADF));
  }

  #[test]
  fn identity_change_clears_groups_before_setting_ids() {
    let cwd = CString::new("/work").unwrap();
    let mut steps = Vec::new();
    apply_unix_child_setup(
      Some(1000),
      Some(2000),
      Some(cwd.as_c_str()),
      true,
      |step| {
        steps.push(step);
        Ok(())
      },
    )
    .unwrap();
    assert_eq!(
      steps,
      [
        UnixChildSetupStep::ClearSupplementaryGroups,
        UnixChildSetupStep::SetPrimaryGroupId(2000),
        UnixChildSetupStep::SetUserId(1000),
        UnixChildSetupStep::ChangeCurrentDirectory(cwd.as_c_str()),
      ]
    );
  }

  #[test]
  fn identity_transition_stops_when_group_clear_fails() {
    let mut steps = Vec::new();
    let error =
      apply_unix_child_setup(Some(1000), Some(2000), None, true, |step| {
        steps.push(step);
        Err(std::io::Error::from_raw_os_error(libc::EPERM))
      })
      .unwrap_err();
    assert_eq!(steps, [UnixChildSetupStep::ClearSupplementaryGroups]);
    assert_eq!(error.raw_os_error(), Some(libc::EPERM));
  }

  #[test]
  fn unchanged_identity_tolerates_group_clear_permission_denied() {
    let mut steps = Vec::new();
    apply_unix_child_setup(Some(1000), Some(2000), None, false, |step| {
      steps.push(step);
      if matches!(step, UnixChildSetupStep::ClearSupplementaryGroups) {
        Err(std::io::Error::from_raw_os_error(libc::EPERM))
      } else {
        Ok(())
      }
    })
    .unwrap();
    assert_eq!(
      steps,
      [
        UnixChildSetupStep::ClearSupplementaryGroups,
        UnixChildSetupStep::SetPrimaryGroupId(2000),
        UnixChildSetupStep::SetUserId(1000),
      ]
    );
  }

  #[test]
  fn unchanged_identity_stops_on_other_group_clear_errors() {
    let mut steps = Vec::new();
    let error =
      apply_unix_child_setup(Some(1000), Some(2000), None, false, |step| {
        steps.push(step);
        Err(std::io::Error::from_raw_os_error(libc::EIO))
      })
      .unwrap_err();
    assert_eq!(steps, [UnixChildSetupStep::ClearSupplementaryGroups]);
    assert_eq!(error.raw_os_error(), Some(libc::EIO));
  }

  #[test]
  fn identity_change_returns_chdir_error_after_setting_ids() {
    let cwd = CString::new("/missing").unwrap();
    let mut steps = Vec::new();
    let error = apply_unix_child_setup(
      Some(1000),
      Some(2000),
      Some(cwd.as_c_str()),
      true,
      |step| {
        let is_chdir =
          matches!(step, UnixChildSetupStep::ChangeCurrentDirectory(_));
        steps.push(step);
        if is_chdir {
          Err(std::io::Error::from_raw_os_error(libc::ENOENT))
        } else {
          Ok(())
        }
      },
    )
    .unwrap_err();
    assert_eq!(
      steps,
      [
        UnixChildSetupStep::ClearSupplementaryGroups,
        UnixChildSetupStep::SetPrimaryGroupId(2000),
        UnixChildSetupStep::SetUserId(1000),
        UnixChildSetupStep::ChangeCurrentDirectory(cwd.as_c_str()),
      ]
    );
    assert_eq!(error.raw_os_error(), Some(libc::ENOENT));
  }
}

#[cfg(test)]
mod self_fork_tests {
  use std::sync::Arc;

  use deno_core::OpState;
  use deno_permissions::Permissions;
  use deno_permissions::PermissionsContainer;
  use deno_permissions::RuntimePermissionDescriptorParser;

  /// Whether a process with no permissions may spawn `cmd` (with `env`, and
  /// an IPC channel when `ipc`).
  fn may_spawn(cmd: &std::path::Path, ipc: bool, env: &[(&str, &str)]) -> bool {
    may_spawn_as(no_permissions(), cmd, ipc, env)
  }

  fn no_permissions() -> PermissionsContainer {
    let parser =
      RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
    PermissionsContainer::new(
      Arc::new(parser),
      Permissions::none_without_prompt(),
    )
  }

  /// Whether a process holding `permissions` may spawn `cmd`.
  fn may_spawn_as(
    permissions: PermissionsContainer,
    cmd: &std::path::Path,
    ipc: bool,
    env: &[(&str, &str)],
  ) -> bool {
    let mut state = OpState::new(None);
    state.put(permissions);
    let env: Vec<(String, String)> = env
      .iter()
      .map(|(k, v)| (k.to_string(), v.to_string()))
      .collect();
    super::compute_run_cmd_and_check_permissions(
      cmd.to_str().unwrap(),
      None,
      &env,
      // Only `env`: `cargo test` runs this with LD_LIBRARY_PATH set, which
      // alone needs --allow-run.
      true,
      &mut state,
      "Deno.Command().spawn()",
      true,
      ipc,
    )
    .is_ok()
  }

  // denext (DENEXT.md item 232): through the op's own check, with the grant's
  // permission check already passed by allow-all.
  #[test]
  #[allow(
    clippy::disallowed_methods,
    reason = "the file the spawn checks is on the real file system"
  )]
  fn a_registered_program_is_checked_at_spawn() {
    use sha2::Digest;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("prog");
    let bytes: &'static [u8] = b"packaged";
    super::set_embedded_programs(vec![super::EmbeddedProgram {
      path: program.clone(),
      sha256: sha2::Sha256::digest(bytes).into(),
      read: Arc::new(move || Ok(bytes.to_vec())),
    }]);
    let spawn_as = |cmd: &str| {
      let mut state = OpState::new(None);
      let parser =
        RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
      state.put(PermissionsContainer::new(
        Arc::new(parser),
        Permissions::allow_all(),
      ));
      super::compute_run_cmd_and_check_permissions(
        cmd,
        None,
        &[],
        true,
        &mut state,
        "Deno.Command().spawn()",
        true,
        false,
      )
      .map(|(cmd, _, verified)| (cmd, verified))
    };
    let spawn = || spawn_as(program.to_str().unwrap()).map(|(_, v)| v);
    // Written from the app on the first spawn, held for it.
    assert!(spawn().ok().flatten().is_some());
    assert_eq!(std::fs::read(&program).unwrap(), bytes);
    // Swapped: refused, and the bytes are gone.
    let swap = dir.path().join("swap");
    std::fs::write(&swap, b"something else").unwrap();
    std::fs::rename(&swap, &program).unwrap();
    let err = spawn().err().expect("a swapped program is refused");
    assert!(err.to_string().contains("Refusing to run"), "{err}");
    assert!(!program.exists());
    // The next start runs the packaged bytes again.
    assert!(spawn().ok().flatten().is_some());
    // Where the run grant takes another spelling of the path (case on macOS
    // and Windows), the spawn is checked too, and runs the path it checked.
    if cfg!(any(target_os = "macos", windows)) {
      let other = program.to_str().unwrap().replace("prog", "PROG");
      let (cmd, verified) = spawn_as(&other).unwrap();
      assert!(verified.is_some());
      assert_eq!(cmd, program);
    }

    // A spawn that fails after the check, here on a stdout fd that does not
    // exist, keeps nothing of it: no check in the OpState for the next spawn
    // to take, and the handle closed. (Unix: on Windows an fd that does not
    // exist is the CRT's invalid parameter handler.)
    #[cfg(unix)]
    {
      let mut state = OpState::new(None);
      let parser =
        RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
      state.put(PermissionsContainer::new(
        Arc::new(parser),
        Permissions::allow_all(),
      ));
      let args: super::SpawnArgs =
        deno_core::serde_json::from_value(deno_core::serde_json::json!({
          "cmd": program.to_str().unwrap(),
          "args": [],
          "cwd": null,
          "clearEnv": true,
          "env": [],
          "gid": null,
          "uid": null,
          "windowsRawArguments": false,
          "ipc": null,
          "serialization": null,
          "stdin": "null",
          "stdout": 987_654,
          "stderr": "null",
          "input": null,
          "extraStdio": [],
          "detached": false,
          "needsNpmProcessState": false,
          "argv0": null,
        }))
        .unwrap();
      let failed = super::create_command(
        &mut state,
        args,
        "Deno.Command().spawn()",
        false,
        false,
      );
      assert!(failed.is_err());
      assert!(!state.has::<super::embedded_program::VerifiedProgram>());
      #[cfg(target_os = "linux")]
      assert!(
        !std::fs::read_dir("/proc/self/fd")
          .unwrap()
          .flatten()
          .any(|fd| std::fs::read_link(fd.path())
            .is_ok_and(|to| to == program)),
        "the checked program's handle is still open"
      );
    }

    // Between the check and the exec, per platform.
    #[cfg(unix)]
    a_program_swapped_between_the_check_and_the_exec_is_ended(dir.path());
    #[cfg(target_os = "linux")]
    a_program_busy_for_a_moment_is_spawned(dir.path());
    #[cfg(windows)]
    a_held_program_cannot_be_swapped_before_the_exec(dir.path());
    super::set_embedded_programs(Vec::new());
  }

  /// Registers `bytes` as the program the app carries at `path`.
  fn register_program(path: &std::path::Path, bytes: &'static [u8]) {
    use sha2::Digest;
    super::set_embedded_programs(vec![super::EmbeddedProgram {
      path: path.to_path_buf(),
      sha256: sha2::Sha256::digest(bytes).into(),
      read: Arc::new(move || Ok(bytes.to_vec())),
    }]);
  }

  /// The command a `Deno.Command` spawn of `cmd` would run, through the op's
  /// own checks (allow-all, so only the program's check applies).
  fn checked_command(cmd: &std::path::Path) -> super::CreateCommand {
    checked_command_result(cmd).unwrap()
  }

  fn checked_command_result(
    cmd: &std::path::Path,
  ) -> Result<super::CreateCommand, super::ProcessError> {
    let mut state = OpState::new(None);
    let parser =
      RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
    state.put(PermissionsContainer::new(
      Arc::new(parser),
      Permissions::allow_all(),
    ));
    let args: super::SpawnArgs =
      deno_core::serde_json::from_value(deno_core::serde_json::json!({
        "cmd": cmd.to_str().unwrap(),
        "args": [],
        "cwd": null,
        // Windows programs want `SystemRoot` and the like.
        "clearEnv": cfg!(unix),
        "env": [],
        "gid": null,
        "uid": null,
        "windowsRawArguments": false,
        "ipc": null,
        "serialization": null,
        "stdin": "null",
        "stdout": "null",
        "stderr": "null",
        "input": null,
        "extraStdio": [],
        "detached": false,
        "needsNpmProcessState": false,
        "argv0": null,
      }))
      .unwrap();
    super::create_command(
      &mut state,
      args,
      "Deno.Command().spawn()",
      false,
      false,
    )
  }

  // A program written from its embedded copy is "text file busy" while any
  // process holds a write handle to it: a fork on another thread that copied
  // the handle while it was open (denext tests run 43386607716, Linux libs:
  // ETXTBSY at the spawn). The spawn tries again until the handle is gone.
  #[cfg(target_os = "linux")]
  #[allow(
    clippy::disallowed_methods,
    reason = "the file the spawn checks is on the real file system"
  )]
  fn a_program_busy_for_a_moment_is_spawned(dir: &std::path::Path) {
    let program = dir.join("busy");
    register_program(&program, b"#!/bin/sh\nexit 0\n");
    let (command, _, _, _, verified) = checked_command(&program);
    assert!(verified.is_some());
    // A write handle, as the forked child's copy: no exec while it is open.
    // The check wrote the program read-only (0o500), so make it writable for
    // the open and read-only again: the handle keeps its write access, and the
    // spawn below meets the same file and mode the check left.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))
      .unwrap();
    let writer = std::fs::OpenOptions::new()
      .write(true)
      .open(&program)
      .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o500))
      .unwrap();
    // Without the retry this spawn fails at once with ETXTBSY.
    assert_eq!(
      std::process::Command::new(&program)
        .spawn()
        .map(|_| ())
        .unwrap_err()
        .kind(),
      std::io::ErrorKind::ExecutableFileBusy,
      "a write handle held open makes the exec fail",
    );
    let release = std::thread::spawn(move || {
      std::thread::sleep(std::time::Duration::from_millis(100));
      drop(writer);
    });
    let rt = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap();
    rt.block_on(async {
      let (mut child, _) =
        super::spawn_command(command, verified.as_ref()).unwrap();
      assert!(child.wait().await.unwrap().success());
    });
    release.join().unwrap();
  }

  // The macOS leg of DENEXT.md item 232 (also run on Linux): outside Linux the
  // spawn runs the program's path, so a program swapped after the check and
  // before the exec is caught by the compare right after the spawn, which ends
  // the child and refuses the spawn. A `#!` script runs its path on Linux too.
  // The same two calls as `spawn_child`.
  #[cfg(unix)]
  #[allow(
    clippy::disallowed_methods,
    reason = "the file the spawn checks is on the real file system"
  )]
  fn a_program_swapped_between_the_check_and_the_exec_is_ended(
    dir: &std::path::Path,
  ) {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    let program = dir.join("sleeper");
    register_program(&program, b"#!/bin/sh\nexec /bin/sleep 30\n");
    let rt = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap();
    rt.block_on(async {
      // Unchanged: the child runs.
      let (command, _, _, _, verified) = checked_command(&program);
      assert!(verified.is_some());
      let (mut child, _) =
        super::spawn_command(command, verified.as_ref()).unwrap();
      assert!(
        super::refuse_if_changed_since_check(verified, &mut child).is_ok()
      );
      assert!(child.try_wait().unwrap().is_none(), "the child runs");
      child.start_kill().unwrap();
      child.wait().await.unwrap();

      // Swapped after the check: the spawn is refused and its child ended.
      let (command, _, _, _, verified) = checked_command(&program);
      assert!(verified.is_some());
      let swap = dir.join("swap");
      std::fs::write(&swap, b"#!/bin/sh\nexec /bin/sleep 31\n").unwrap();
      std::fs::set_permissions(&swap, std::fs::Permissions::from_mode(0o700))
        .unwrap();
      std::fs::rename(&swap, &program).unwrap();
      let (mut child, _) =
        super::spawn_command(command, verified.as_ref()).unwrap();
      let err = super::refuse_if_changed_since_check(verified, &mut child)
        .expect_err("a program swapped before the exec is refused");
      assert!(
        err
          .to_string()
          .contains("it changed while it was being started"),
        "{err}"
      );
      let status =
        tokio::time::timeout(std::time::Duration::from_secs(10), child.wait())
          .await
          .expect("the child is ended")
          .unwrap();
      assert_eq!(status.signal(), Some(libc::SIGKILL), "{status:?}");

      // A change that stays is refused at the next spawn's check, which
      // removes it; the one after writes the packaged bytes again.
      assert!(checked_command_result(&program).is_err());
      assert!(!program.exists());
      let (_, _, _, _, verified) = checked_command(&program);
      assert!(verified.is_some());
      assert_eq!(
        std::fs::read(&program).unwrap(),
        b"#!/bin/sh\nexec /bin/sleep 30\n"
      );
    });
  }

  // The Windows leg of DENEXT.md item 232: the check holds the program open
  // sharing read only, so from the check to the exec nothing can write,
  // replace or remove it, and the spawn runs what was checked. The same two
  // calls as `spawn_child`.
  #[cfg(windows)]
  #[allow(
    clippy::disallowed_methods,
    reason = "the file the spawn checks is on the real file system"
  )]
  fn a_held_program_cannot_be_swapped_before_the_exec(dir: &std::path::Path) {
    let program = dir.join("whoami.exe");
    let bytes: &'static [u8] = std::fs::read(r"C:\Windows\System32\whoami.exe")
      .unwrap()
      .leak();
    register_program(&program, bytes);
    let (command, _, _, _, verified) = checked_command(&program);
    assert!(verified.is_some());
    let swap = dir.join("swap.exe");
    std::fs::write(&swap, b"something else").unwrap();
    assert!(std::fs::rename(&swap, &program).is_err());
    assert!(std::fs::write(&program, b"something else").is_err());
    assert!(std::fs::remove_file(&program).is_err());
    let (mut child, _) =
      super::spawn_command(command, verified.as_ref()).unwrap();
    assert!(super::refuse_if_changed_since_check(verified, &mut child).is_ok());
    let status = child.wait_blocking().unwrap();
    assert!(status.success(), "{status:?}");
    assert_eq!(std::fs::read(&program).unwrap(), bytes);
    // Released once the spawn returned.
    std::fs::rename(&swap, &program).unwrap();
  }

  // One test: the registrations are process-wide, and the checks before
  // them must see none.
  #[test]
  fn self_fork_env_goes_only_to_this_executable() {
    let exe = super::current_exe_if(&std::env::current_exe().unwrap()).unwrap();
    let cwd = std::path::Path::new("/some/dir");
    // Nothing registered: nothing added.
    assert!(super::self_fork_env(&exe, cwd).is_empty());
    // ... and forking this executable needs the run permission (the CLI).
    assert!(!may_spawn(&exe, true, &[]));
    super::set_self_fork_env_var("DENO_PROCESS_TEST_SELF_FORK", "a");
    super::set_self_fork_env_var("DENO_PROCESS_TEST_SELF_FORK", "b");
    assert_eq!(
      super::self_fork_env(&exe, cwd),
      vec![("DENO_PROCESS_TEST_SELF_FORK".into(), "b".into())]
    );
    // The same path with a `.` in it is the same path (another name of the
    // file, a link, gets nothing: see below).
    let dir = exe.parent().unwrap();
    let via_dot = dir.join(".").join(exe.file_name().unwrap());
    assert_eq!(super::self_fork_env(&via_dot, cwd).len(), 1);
    // Any other program gets nothing.
    let other = if cfg!(windows) {
      std::path::Path::new("C:\\Windows\\System32\\cmd.exe")
    } else {
      std::path::Path::new("/bin/sh")
    };
    assert!(super::self_fork_env(other, cwd).is_empty());
    assert!(
      super::self_fork_env(std::path::Path::new("/no/such/program"), cwd)
        .is_empty()
    );
    // The child's working directory, once a variable is named for it.
    super::set_self_fork_cwd_env_var("DENO_PROCESS_TEST_SELF_FORK_CWD");
    assert_eq!(
      super::self_fork_env(&exe, cwd),
      vec![
        ("DENO_PROCESS_TEST_SELF_FORK".into(), "b".into()),
        ("DENO_PROCESS_TEST_SELF_FORK_CWD".into(), "/some/dir".into()),
      ]
    );
    assert!(super::self_fork_env(other, cwd).is_empty());

    // With the embedder's variables registered, a fork of this executable
    // with an IPC channel needs no run permission, by any path to it ...
    assert!(may_spawn(&exe, true, &[]));
    assert!(may_spawn(&via_dot, true, &[]));
    // ... and the spawn runs the resolved executable, never the name it was
    // given, which could name another program by the time it starts.
    #[cfg(unix)]
    {
      let links = tempfile::tempdir().unwrap();
      let link = links.path().join("app");
      std::os::unix::fs::symlink(&exe, &link).unwrap();
      let mut state = OpState::new(None);
      state.put(no_permissions());
      let (cmd, _, _) = super::compute_run_cmd_and_check_permissions(
        link.to_str().unwrap(),
        None,
        &[],
        true,
        &mut state,
        "Deno.Command().spawn()",
        true,
        true,
      )
      .unwrap();
      assert_eq!(cmd, exe);
      assert_eq!(super::self_fork_env(&cmd, cwd).len(), 2);
      assert!(super::self_fork_env(&link, cwd).is_empty());
    }
    // ... but spawning it without an IPC channel still does,
    assert!(!may_spawn(&exe, false, &[]));
    // as does any other program, with one or not,
    assert!(!may_spawn(other, true, &[]));
    assert!(!may_spawn(other, false, &[]));
    // and a fork with an LD_* / DYLD_* variable (code injection).
    assert!(!may_spawn(&exe, true, &[("LD_PRELOAD", "/tmp/x.so")]));
    assert!(!may_spawn(
      &exe,
      true,
      &[("DYLD_INSERT_LIBRARIES", "/tmp/x")]
    ));

    // DENEXT.md item 434: only the caller's own say counts. A worker given
    // its own run permission ("none", run: false), a run revoke, or a
    // --deny-run covering the executable leaves the fork to the run check,
    // which refuses it (NotCapable); a worker inheriting run keeps it.
    use deno_permissions::ChildPermissionsArg;
    let main = no_permissions();
    assert!(may_spawn_as(
      main
        .create_child_permissions(ChildPermissionsArg::inherit())
        .unwrap(),
      &exe,
      true,
      &[]
    ));
    let none_worker = main
      .create_child_permissions(ChildPermissionsArg::none())
      .unwrap();
    assert!(!may_spawn_as(none_worker.clone(), &exe, true, &[]));
    assert!(!may_spawn_as(
      none_worker
        .create_child_permissions(ChildPermissionsArg::inherit())
        .unwrap(),
      &exe,
      true,
      &[]
    ));
    let revoked = no_permissions();
    revoked.revoke_run(None).unwrap();
    assert!(!may_spawn_as(revoked, &exe, true, &[]));
    // A fork starts with the permissions as built: after any revoke, or in a
    // worker narrowed in any permission, it is checked like any program.
    let revoked_net = no_permissions();
    revoked_net.revoke_net(None).unwrap();
    assert!(!may_spawn_as(revoked_net, &exe, true, &[]));
    let narrowed: ChildPermissionsArg =
      deno_core::serde_json::from_value(deno_core::serde_json::json!({
        "env": "inherit", "net": "inherit", "ffi": "inherit",
        "import": "inherit", "read": false, "run": "inherit",
        "sys": "inherit", "write": "inherit", "midi": "inherit",
      }))
      .unwrap();
    assert!(!may_spawn_as(
      main.create_child_permissions(narrowed).unwrap(),
      &exe,
      true,
      &[]
    ));
    let parser =
      RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
    let denied = PermissionsContainer::new(
      Arc::new(RuntimePermissionDescriptorParser::new(
        sys_traits::impls::RealSys,
      )),
      Permissions::from_options(
        &parser,
        &deno_permissions::PermissionsOptions {
          deny_run: Some(vec![]),
          ..Default::default()
        },
      )
      .unwrap(),
    );
    let mut state = OpState::new(None);
    state.put(denied);
    let err = super::compute_run_cmd_and_check_permissions(
      exe.to_str().unwrap(),
      None,
      &[],
      true,
      &mut state,
      "Deno.Command().spawn()",
      true,
      true,
    )
    .err()
    .expect("a --deny-run app's fork is refused");
    assert_eq!(
      deno_error::JsErrorClass::get_class(&err),
      "NotCapable",
      "{err}"
    );
    // The program's own permissions, untouched, still fork.
    assert!(may_spawn_as(main, &exe, true, &[]));
  }
}

// denext: `--clean-run-env`.
#[cfg(test)]
mod clean_run_env_tests {
  use std::ffi::OsStr;
  use std::ffi::OsString;

  use super::EnvVarKey;
  use super::clean_run_env_keeps;
  use super::compute_run_env;

  fn keeps(key: &str, pass_through: &[&str]) -> bool {
    let pass_through: Vec<String> =
      pass_through.iter().map(|s| s.to_string()).collect();
    clean_run_env_keeps(OsStr::new(key), &pass_through)
  }

  #[test]
  fn keeps_the_minimal_set() {
    for key in [
      "PATH", "HOME", "LANG", "LC_ALL", "LC_CTYPE", "TERM", "TMPDIR", "TEMP",
      "TMP", "USER", "USERNAME",
    ] {
      assert!(keeps(key, &[]), "{key}");
    }
  }

  #[test]
  fn drops_variables_that_run_code() {
    for key in [
      "BASH_ENV",
      "ENV",
      "NODE_OPTIONS",
      "PYTHONSTARTUP",
      "PYTHONPATH",
      "PERL5OPT",
      "RUBYOPT",
      "VIMINIT",
      "GIT_DIR",
      "GIT_SSH_COMMAND",
      "GIT_CONFIG_GLOBAL",
      "LD_PRELOAD",
      "DYLD_INSERT_LIBRARIES",
      "PROMPT_COMMAND",
      "EDITOR",
      "PAGER",
      // a prefix of a kept name is not the name
      "PATHS",
      "LC",
    ] {
      assert!(!keeps(key, &[]), "{key}");
    }
  }

  #[test]
  fn passes_through_listed_names_and_prefixes() {
    assert!(keeps("GIT_DIR", &["GIT_DIR"]));
    assert!(!keeps("GIT_DIR_X", &["GIT_DIR"]));
    assert!(keeps("MY_APP_TOKEN", &["MY_APP_*"]));
    assert!(keeps("MY_APP_", &["MY_APP_*"]));
    assert!(!keeps("MY_AP", &["MY_APP_*"]));
    assert!(!keeps("OTHER", &["GIT_DIR", "MY_APP_*"]));
  }

  #[test]
  fn compares_names_as_the_os_does() {
    assert_eq!(keeps("Path", &[]), cfg!(windows));
    assert_eq!(keeps("git_dir", &["GIT_DIR"]), cfg!(windows));
    assert_eq!(keeps("lc_all", &[]), cfg!(windows));
    assert_eq!(keeps("SystemRoot", &[]), cfg!(windows));
    assert_eq!(keeps("COMSPEC", &[]), cfg!(windows));
  }

  // a pinned variable survives a cleared environment, an environment
  // without it and one that rewrites it; nothing is added unpinned
  #[test]
  fn pinned_child_env_wins() {
    use std::collections::HashMap;

    use super::apply_pinned_child_env;
    let key = OsString::from("DENO_TEST_PINNED");
    let pinned = (key.clone(), OsString::from("jail"));
    let mut cleared = HashMap::new();
    apply_pinned_child_env(&mut cleared, std::slice::from_ref(&pinned));
    assert_eq!(
      cleared.get(&EnvVarKey::new(key.clone())),
      Some(&OsString::from("jail"))
    );
    let mut rewritten = HashMap::from([
      (
        EnvVarKey::new(key.clone()),
        OsString::from("{\"write\":[\"/\"]}"),
      ),
      (EnvVarKey::from_str("PATH"), OsString::from("/bin")),
    ]);
    apply_pinned_child_env(&mut rewritten, std::slice::from_ref(&pinned));
    assert_eq!(
      rewritten.get(&EnvVarKey::new(key.clone())),
      Some(&OsString::from("jail"))
    );
    assert_eq!(rewritten.len(), 2);
    let mut unpinned = HashMap::new();
    apply_pinned_child_env(&mut unpinned, &[]);
    // two pinned variables (the jail's and the kernel policy's) both apply
    let both = [
      pinned.clone(),
      (OsString::from("DENO_TEST_PINNED_2"), OsString::from("7")),
    ];
    let mut two = HashMap::new();
    apply_pinned_child_env(&mut two, &both);
    assert_eq!(two.len(), 2);
    assert!(unpinned.is_empty());
  }

  #[cfg(unix)]
  #[test]
  fn drops_a_name_that_is_not_unicode() {
    use std::os::unix::ffi::OsStrExt;
    assert!(!clean_run_env_keeps(
      OsStr::from_bytes(b"PATH\xff"),
      &["*".to_string()]
    ));
  }

  fn env_of(
    envs: &[(String, String)],
    clear_env: bool,
    clean: Option<&[String]>,
  ) -> std::collections::HashMap<EnvVarKey, OsString> {
    compute_run_env(None, envs, clear_env, false, clean)
      .unwrap()
      .envs
  }

  fn has(
    envs: &std::collections::HashMap<EnvVarKey, OsString>,
    key: &str,
  ) -> bool {
    envs.contains_key(&EnvVarKey::from_str(key))
  }

  // `cargo test` runs the test with `CARGO_MANIFEST_DIR` set, a variable
  // the minimal set does not keep.
  #[test]
  fn cuts_the_inherited_environment_only_when_on() {
    let inherited = "CARGO_MANIFEST_DIR";
    if std::env::var_os(inherited).is_none() {
      return;
    }
    let explicit = vec![("DENO_TEST_EXPLICIT".to_string(), "1".to_string())];

    // Off: everything is inherited (stock behaviour).
    let envs = env_of(&explicit, false, None);
    assert!(has(&envs, inherited));
    assert!(has(&envs, "DENO_TEST_EXPLICIT"));

    // On: the inherited variable is gone, the explicit one stays, and so
    // does the minimal set.
    let envs = env_of(&explicit, false, Some(&[]));
    assert!(!has(&envs, inherited));
    assert!(has(&envs, "DENO_TEST_EXPLICIT"));
    if std::env::var_os("PATH").is_some() {
      assert!(has(&envs, "PATH"));
    }

    // Passed through by name or prefix.
    let envs = env_of(&explicit, false, Some(&["CARGO_*".to_string()]));
    assert!(has(&envs, inherited));

    // `clearEnv`: the caller's environment, exactly, whether on or off.
    let chosen = vec![
      (inherited.to_string(), "chosen".to_string()),
      ("NODE_OPTIONS".to_string(), "--require x".to_string()),
    ];
    for clean in [None, Some(&[] as &[String])] {
      let envs = env_of(&chosen, true, clean);
      assert_eq!(envs.len(), 2);
      assert!(has(&envs, inherited));
      assert!(has(&envs, "NODE_OPTIONS"));
    }
  }

  // A spawn whose `env` is the parent's own, filled in by the caller
  // (`node:child_process` without `options.env`): cut down like an
  // inherited one under the option, except what the caller added or changed.
  #[cfg(unix)]
  #[test]
  fn cuts_a_defaulted_environment_but_keeps_what_the_caller_set() {
    use std::sync::Arc;

    use deno_core::OpState;
    use deno_permissions::Permissions;
    use deno_permissions::PermissionsContainer;
    use deno_permissions::PermissionsOptions;
    use deno_permissions::RuntimePermissionDescriptorParser;

    let inherited = "CARGO_MANIFEST_DIR";
    let Some(inherited_value) = std::env::var_os(inherited) else {
      return;
    };
    let inherited_value = inherited_value.into_string().unwrap();

    let spawn_envs = |clean: Option<Vec<String>>, default_env: bool| {
      let mut state = OpState::new(None);
      let parser =
        RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
      let permissions = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_run: Some(vec![]),
          clean_run_env: clean,
          ..Default::default()
        },
      )
      .unwrap();
      state.put(PermissionsContainer::new(Arc::new(parser), permissions));
      let args: super::SpawnArgs =
        deno_core::serde_json::from_value(deno_core::serde_json::json!({
          "cmd": "/bin/sh",
          "args": [],
          "cwd": null,
          "clearEnv": true,
          "defaultEnv": default_env,
          "env": [
            [inherited, inherited_value],
            ["DENO_TEST_ADDED", "1"],
            ["LANG", "C"],
          ],
          "gid": null,
          "uid": null,
          "windowsRawArguments": false,
          "ipc": null,
          "serialization": null,
          "stdin": "null",
          "stdout": "null",
          "stderr": "null",
          "input": null,
          "extraStdio": [],
          "detached": false,
          "needsNpmProcessState": false,
          "argv0": null,
        }))
        .unwrap();
      let (command, ..) = super::create_command(
        &mut state,
        args,
        "node:child_process",
        false,
        false,
      )
      .unwrap();
      command
        .get_envs()
        .filter_map(|(k, v)| v.map(|_| k.to_str().unwrap().to_string()))
        .collect::<Vec<_>>()
    };

    let all = |envs: &[String]| {
      [inherited, "DENO_TEST_ADDED", "LANG"]
        .iter()
        .all(|k| envs.iter().any(|e| e == k))
    };
    // Off, or an environment the caller chose: as passed.
    assert!(all(&spawn_envs(None, true)));
    assert!(all(&spawn_envs(Some(vec![]), false)));
    // On, defaulted: the parent's unchanged variable is cut.
    let envs = spawn_envs(Some(vec![]), true);
    assert!(!envs.iter().any(|e| e == inherited), "{envs:?}");
    assert!(envs.iter().any(|e| e == "DENO_TEST_ADDED"), "{envs:?}");
    assert!(envs.iter().any(|e| e == "LANG"), "{envs:?}");
    // ... unless passed through.
    assert!(all(&spawn_envs(Some(vec![inherited.to_string()]), true)));
  }
}

#[cfg(all(test, windows))]
mod windows_tests {
  /// denext (DENEXT.md item 615): an extra stdio pipe's parent end reaches
  /// node:child_process as a CRT fd that refers to the pipe's HANDLE, and
  /// reaches the Deno API as the HANDLE itself (a `BiPipeResource`).
  #[test]
  fn extra_pipe_handles_become_crt_fds_for_node() {
    let (ours, theirs) = deno_io::bi_pipe_pair_raw().unwrap();
    let fds =
      super::extra_pipe_handles_to_crt_fds(vec![None, Some(ours as i64), None])
        .unwrap();
    assert_eq!(fds.len(), 3);
    assert!(fds[0].is_none() && fds[2].is_none());
    let fd = fds[1].unwrap() as i32;
    // SAFETY: `fd` is the CRT fd just opened.
    let handle = unsafe { libc::get_osfhandle(fd) };
    assert_eq!(handle, ours as isize);
    // SAFETY: the CRT fd owns `ours`; `theirs` is still ours to close.
    unsafe {
      libc::close(fd);
      windows_sys::Win32::Foundation::CloseHandle(theirs as _);
    }
  }

  #[test]
  fn extra_pipe_handle_is_a_bi_pipe_resource_for_deno() {
    let (ours, theirs) = deno_io::bi_pipe_pair_raw().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap();
    runtime.block_on(async {
      // The HANDLE `create_command` hands out must open as a named pipe;
      // a CRT fd number in its place fails here with "The handle is
      // invalid".
      let resource =
        deno_io::BiPipeResource::from_raw_handle(ours as _).unwrap();
      drop(resource);
    });
    // SAFETY: `theirs` is ours to close.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(theirs as _) };
  }
}

// denext (DENEXT.md item 646): `Deno.Command`'s `windowsHide` and the default
// for a parent without a console.
#[cfg(test)]
mod windows_console_mode_tests {
  use super::WindowsConsoleMode;
  use super::windows_console_mode;

  #[test]
  fn explicit_windows_hide_wins() {
    for host_has_console in [true, false] {
      assert_eq!(
        windows_console_mode(Some(true), host_has_console),
        WindowsConsoleMode::Hide
      );
      assert_eq!(
        windows_console_mode(Some(false), host_has_console),
        WindowsConsoleMode::Default
      );
    }
  }

  #[test]
  fn unset_keeps_a_console_host_unchanged() {
    assert_eq!(
      windows_console_mode(None, true),
      WindowsConsoleMode::Default
    );
  }

  #[test]
  fn unset_in_a_console_less_host_starts_no_console_window() {
    assert_eq!(
      windows_console_mode(None, false),
      WindowsConsoleMode::NoConsoleWindow
    );
  }
}
