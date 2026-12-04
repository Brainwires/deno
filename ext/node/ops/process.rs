// Copyright 2018-2026 the Deno authors. MIT license.

use deno_core::OpState;
use deno_core::op2;
use deno_core::v8;
use deno_permissions::PermissionCheckError;
use deno_permissions::PermissionsContainer;
#[cfg(unix)]
use nix::unistd::Gid;
#[cfg(unix)]
use nix::unistd::Group;
#[cfg(unix)]
use nix::unistd::Uid;
#[cfg(unix)]
use nix::unistd::User;

use crate::ExtNodeSys;

// --- process.title support ---
//
// The argv buffer overwrite technique used here is the standard approach for
// setting the process title visible in `ps`. This is the same technique used by
// Node.js (via libuv's uv_setup_args/uv_set_process_title), nginx, PostgreSQL,
// and many other programs. The OS allocates argv as a contiguous buffer; we
// save its bounds at startup, then overwrite it with the new title.
//
// A mutex guards the write path so concurrent calls from workers don't race
// on the shared argv buffer (matching libuv which also uses a mutex).
//
// References:
// - libuv: https://github.com/libuv/libuv/blob/v1.x/src/unix/proctitle.c
// - Node.js: uses uv_setup_args() in node_main.cc, uv_set_process_title() in node.cc

#[cfg(unix)]
struct ArgvInfo {
  /// Pointer to argv[0] — the start of the contiguous buffer.
  buf_ptr: *mut u8,
  /// Total size of the contiguous argv buffer (argv[0] through end of argv[argc-1]).
  buf_size: usize,
}

// SAFETY: The raw pointer in ArgvInfo points to the process argv buffer which
// is valid for the entire process lifetime and is only accessed under ARGV_MUTEX.
#[cfg(unix)]
unsafe impl Send for ArgvInfo {}
// SAFETY: The raw pointer in ArgvInfo points to the process argv buffer which
// is valid for the entire process lifetime and is only accessed under ARGV_MUTEX.
#[cfg(unix)]
unsafe impl Sync for ArgvInfo {}

/// Saved argv buffer bounds. Initialized once at startup (via .init_array on
/// Linux, or lazily via _NSGetArgv on macOS). Using OnceLock ensures the bounds
/// are captured before any title-set zeroes the buffer.
#[cfg(unix)]
static ARGV_INFO: std::sync::OnceLock<ArgvInfo> = std::sync::OnceLock::new();

/// Mutex guarding argv buffer writes so concurrent workers don't race.
#[cfg(unix)]
static ARGV_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
fn overwrite_argv_buffer(title: &str) {
  let Some(info) = ARGV_INFO.get() else {
    return;
  };
  if info.buf_ptr.is_null() || info.buf_size == 0 {
    return;
  }
  let _guard = ARGV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
  // SAFETY: buf_ptr and buf_size were captured once from the OS-provided argv
  // buffer and remain valid for the process lifetime. The mutex ensures
  // exclusive access.
  unsafe {
    let buf = std::slice::from_raw_parts_mut(info.buf_ptr, info.buf_size);
    let title_bytes = title.as_bytes();
    let copy_len = title_bytes.len().min(info.buf_size - 1);
    buf[..copy_len].copy_from_slice(&title_bytes[..copy_len]);
    buf[copy_len..].fill(0);
  }
}

/// Compute the contiguous argv buffer bounds from argv[0] to the last
/// argument before the first NULL entry.
///
/// A host may take arguments it handled out of argv in place, moving the rest
/// up and leaving NULL entries at the end (GLib, Qt, and laufey's hosts with
/// `--laufey-dbus-activated`). It can't update the argc the C runtime passes
/// to `.init_array` functions, so argc may count those NULL entries: stop at
/// the first one, as Rust's `std::env::args` does.
///
/// The bounds are empty (the title is then left alone) unless the entries
/// lie one after another from argv[0]: the last one must end after argv[0]
/// starts, and the span must hold every argument.
///
/// # Safety
/// `argv` must be a valid pointer to `argc` C string pointers, each either
/// NULL or a valid C string.
#[cfg(unix)]
unsafe fn compute_argv_info(
  argc: usize,
  argv: *mut *mut libc::c_char,
) -> ArgvInfo {
  // SAFETY: argv is valid and has argc entries (guaranteed by caller).
  unsafe {
    let mut count = 0;
    while count < argc && !(*argv.add(count)).is_null() {
      count += 1;
    }
    let empty = ArgvInfo {
      buf_ptr: std::ptr::null_mut(),
      buf_size: 0,
    };
    if count == 0 {
      return empty;
    }
    let start = *argv as *mut u8;
    let last_arg = *argv.add(count - 1);
    let last_arg_len = libc::strlen(last_arg);
    let end = last_arg.add(last_arg_len + 1) as *mut u8;
    // The span is only the argv buffer when the arguments are laid out one
    // after another from argv[0] (as the kernel lays them out). Something
    // else may have pointed entries elsewhere: then leave the title alone.
    if (end as usize) <= (start as usize) {
      return empty;
    }
    let buf_size = end as usize - start as usize;
    let mut args_size = 0usize;
    for i in 0..count {
      args_size =
        args_size.saturating_add(libc::strlen(*argv.add(i)).saturating_add(1));
    }
    if args_size > buf_size {
      return empty;
    }
    ArgvInfo {
      buf_ptr: start,
      buf_size,
    }
  }
}

#[cfg(target_os = "linux")]
#[used]
#[unsafe(link_section = ".init_array")]
static ARGV_INIT_FN: unsafe extern "C" fn(
  libc::c_int,
  *mut *mut libc::c_char,
  *mut *mut libc::c_char,
) = {
  unsafe extern "C" fn init(
    argc: libc::c_int,
    argv: *mut *mut libc::c_char,
    _envp: *mut *mut libc::c_char,
  ) {
    if argv.is_null() || argc <= 0 {
      return;
    }
    // SAFETY: argc and argv are provided by the OS at process init and are valid.
    let info = unsafe { compute_argv_info(argc as usize, argv) };
    let _ = ARGV_INFO.set(info);
  }
  init
};

#[cfg(target_os = "macos")]
fn init_macos_argv_info() {
  ARGV_INFO.get_or_init(|| {
    // SAFETY: _NSGetArgc/_NSGetArgv are stable macOS APIs that return
    // pointers to the process's argc/argv, valid for the process lifetime.
    unsafe {
      unsafe extern "C" {
        fn _NSGetArgc() -> *mut libc::c_int;
        fn _NSGetArgv() -> *mut *mut *mut libc::c_char;
      }

      let argc = *_NSGetArgc() as usize;
      let argv = *_NSGetArgv();
      if argv.is_null() || argc == 0 {
        return ArgvInfo {
          buf_ptr: std::ptr::null_mut(),
          buf_size: 0,
        };
      }
      compute_argv_info(argc, argv)
    }
  });
}

#[cfg(target_os = "macos")]
fn set_process_title(title: &str) {
  init_macos_argv_info();
  overwrite_argv_buffer(title);

  // Also set the pthread name (visible in Activity Monitor / debugger, 63 char limit)
  let truncated = &title.as_bytes()[..title.len().min(63)];
  if let Ok(c_title) = std::ffi::CString::new(truncated) {
    // SAFETY: c_title is a valid null-terminated C string.
    unsafe {
      libc::pthread_setname_np(c_title.as_ptr());
    }
  }
}

#[cfg(target_os = "linux")]
fn set_process_title(title: &str) {
  overwrite_argv_buffer(title);

  // Also set the kernel thread name via prctl (15 char limit, visible in /proc/self/comm)
  let truncated = &title.as_bytes()[..title.len().min(15)];
  if let Ok(c_title) = std::ffi::CString::new(truncated) {
    // SAFETY: c_title is a valid null-terminated C string.
    unsafe {
      libc::prctl(libc::PR_SET_NAME, c_title.as_ptr() as libc::c_ulong);
    }
  }
}

#[cfg(target_os = "windows")]
fn set_process_title(title: &str) {
  let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
  // SAFETY: FFI call, wide is null-terminated
  unsafe {
    windows_sys::Win32::System::Console::SetConsoleTitleW(wide.as_ptr());
  }
}

#[cfg(not(any(
  target_os = "macos",
  target_os = "linux",
  target_os = "windows"
)))]
fn set_process_title(_title: &str) {
  // No-op on unsupported platforms
}

#[op2(fast)]
pub fn op_node_process_set_title(#[string] title: &str) {
  set_process_title(title);
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum ProcessError {
  #[class(inherit)]
  #[error(transparent)]
  Permission(
    #[from]
    #[inherit]
    PermissionCheckError,
  ),
  #[class(generic)]
  #[error("{0} identifier does not exist: {1}")]
  #[property("code" = "ERR_UNKNOWN_CREDENTIAL")]
  UnknownCredential(String, String),
  #[class(inherit)]
  #[error(transparent)]
  Io(#[from] std::io::Error),
  #[class(generic)]
  #[error("Operation not supported on this platform")]
  NotSupported,
  #[class(type)]
  #[error("Invalid {0} parameter")]
  InvalidParam(String),
  #[class(inherit)]
  #[error(transparent)]
  Run(
    #[from]
    #[inherit]
    deno_process::ProcessError,
  ),
}

#[cfg(unix)]
impl From<nix::Error> for ProcessError {
  fn from(err: nix::Error) -> Self {
    ProcessError::Io(std::io::Error::from_raw_os_error(err as i32))
  }
}

#[cfg(unix)]
fn kill(pid: i32, sig: i32) -> i32 {
  // SAFETY: FFI call to libc
  if unsafe { libc::kill(pid, sig) } < 0 {
    std::io::Error::last_os_error().raw_os_error().unwrap()
  } else {
    0
  }
}

#[cfg(not(unix))]
fn kill(pid: i32, sig: i32) -> i32 {
  if (pid == 0 || pid == std::process::id() as i32)
    && terminate_self_after_flush(sig)
  {
    return 0;
  }
  match deno_subprocess_windows::process_kill(pid, sig) {
    Ok(_) => 0,
    Err(e) => e.as_uv_error(),
  }
}

/// denext: the process signalling itself on Windows, where it ends at once
/// (`TerminateProcess`, exit code 1) for SIGINT, SIGTERM, SIGKILL and
/// SIGQUIT, as in libuv. Node first runs its at-exit work when no JS
/// listener has the signal (`node_process_methods.cc`'s `Kill` calls
/// `RunAtExit` for a signal to its own pid that nothing handles), so
/// `--cpu-prof` / `--heap-prof` profiles and coverage are written; on Unix
/// the runtime does that work when the signal arrives
/// (`register_before_default_action`). Here the arrival is emulated: the
/// before-default hooks (registered for SIGINT on Windows: the console's
/// Ctrl+C) and the exit hooks run, then the process ends. The hooks wait for
/// the isolate threads to flush, and the calling thread is one of them, so
/// when any hook is registered they run on another thread and this returns
/// `true` (the process ends once they are done, as after a signal on Unix).
/// Otherwise the exit hooks run here and `false` lets the caller end the
/// process at once. A signal a JS listener has, or any other signal, is
/// left to the caller as before (`false`).
#[cfg(not(unix))]
fn terminate_self_after_flush(sig: i32) -> bool {
  const SIGQUIT: i32 = 3;
  const SIGKILL: i32 = 9;
  if !matches!(sig, deno_signals::SIGINT | deno_signals::SIGTERM)
    && sig != SIGKILL
    && sig != SIGQUIT
  {
    return false;
  }
  if deno_signals::has_listener(sig) {
    return false;
  }
  if !deno_signals::has_before_default_action(deno_signals::SIGINT) {
    deno_signals::run_exit();
    return false;
  }
  std::thread::spawn(|| {
    deno_signals::run_before_default_action(deno_signals::SIGINT);
    deno_signals::run_exit();
    // SAFETY: ends this process, as TerminateProcess on its own pseudo
    // handle does; nothing is borrowed.
    unsafe {
      windows_sys::Win32::System::Threading::TerminateProcess(
        windows_sys::Win32::System::Threading::GetCurrentProcess(),
        1,
      );
    }
  });
  true
}

#[op2(fast, stack_trace)]
pub fn op_node_process_kill(
  state: &mut OpState,
  #[smi] pid: i32,
  #[smi] sig: i32,
) -> Result<i32, deno_permissions::PermissionCheckError> {
  if pid != std::process::id() as i32 {
    state
      .borrow_mut::<PermissionsContainer>()
      .check_run_all("process.kill")?;
  }
  Ok(kill(pid, sig))
}

/// `process.abort()`. Node's `ABORT_NO_BACKTRACE()` is `_exit(134)` on Windows,
/// where Rust's `abort()` is `__fastfail` (exit code 0xC0000409); SIGABRT
/// elsewhere.
#[op2(fast)]
pub fn op_process_abort() {
  #[cfg(windows)]
  {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    use windows_sys::Win32::System::Threading::TerminateProcess;
    // SAFETY: Win32 call on the pseudo handle of this process; it does not
    // return on success.
    unsafe {
      TerminateProcess(GetCurrentProcess(), 134);
    }
  }
  std::process::abort();
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
enum Id {
  Number(u32),
  Name(String),
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
fn get_group_id(name: &str) -> Result<Gid, ProcessError> {
  let group = Group::from_name(name)?;

  if let Some(group) = group {
    Ok(group.gid)
  } else {
    Err(ProcessError::UnknownCredential(
      "Group".to_string(),
      name.to_string(),
    ))
  }
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
fn serialize_id<'a>(
  scope: &mut v8::PinScope<'a, '_>,
  value: v8::Local<'a, v8::Value>,
) -> Result<Id, ProcessError> {
  if value.is_number() {
    let num = value.uint32_value(scope).unwrap();
    return Ok(Id::Number(num));
  }

  if value.is_string() {
    let name = value.to_string(scope).unwrap();
    return Ok(Id::Name(name.to_rust_string_lossy(scope)));
  }

  Err(ProcessError::InvalidParam("id".to_string()))
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setegid<'a>(
  scope: &mut v8::PinScope<'a, '_>,
  state: &mut OpState,
  id: v8::Local<'a, v8::Value>,
) -> Result<(), ProcessError> {
  {
    let permissions = state.borrow_mut::<PermissionsContainer>();
    permissions.check_sys("setegid", "node:process.setegid")?;
  }

  let gid = match serialize_id(scope, id)? {
    Id::Number(number) => Gid::from_raw(number),
    Id::Name(name) => get_group_id(&name)?,
  };

  nix::unistd::setegid(gid)?;

  Ok(())
}

#[cfg(any(target_os = "android", target_os = "windows"))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setegid(
  _scope: &mut v8::PinScope<'_, '_>,
  _state: &mut OpState,
  _id: v8::Local<'_, v8::Value>,
) -> Result<(), ProcessError> {
  Err(ProcessError::NotSupported)
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
fn get_user_id(name: &str) -> Result<Uid, ProcessError> {
  let user = User::from_name(name)?;

  if let Some(user) = user {
    Ok(user.uid)
  } else {
    Err(ProcessError::UnknownCredential(
      "User".to_string(),
      name.to_string(),
    ))
  }
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
#[op2(fast, stack_trace)]
pub fn op_node_process_seteuid<'a>(
  scope: &mut v8::PinScope<'a, '_>,
  state: &mut OpState,
  id: v8::Local<'a, v8::Value>,
) -> Result<(), ProcessError> {
  {
    let permissions = state.borrow_mut::<PermissionsContainer>();
    permissions.check_sys("seteuid", "node:process.seteuid")?;
  }

  let uid = match serialize_id(scope, id)? {
    Id::Number(number) => Uid::from_raw(number),
    Id::Name(name) => get_user_id(&name)?,
  };

  nix::unistd::seteuid(uid)?;

  Ok(())
}

#[cfg(any(target_os = "android", target_os = "windows"))]
#[op2(fast, stack_trace)]
pub fn op_node_process_seteuid(
  _scope: &mut v8::PinScope<'_, '_>,
  _state: &mut OpState,
  _id: v8::Local<'_, v8::Value>,
) -> Result<(), ProcessError> {
  Err(ProcessError::NotSupported)
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setgid<'a>(
  scope: &mut v8::PinScope<'a, '_>,
  state: &mut OpState,
  id: v8::Local<'a, v8::Value>,
) -> Result<(), ProcessError> {
  {
    let permissions = state.borrow_mut::<PermissionsContainer>();
    permissions.check_sys("setgid", "node:process.setgid")?;
  }

  let gid = match serialize_id(scope, id)? {
    Id::Number(number) => Gid::from_raw(number),
    Id::Name(name) => get_group_id(&name)?,
  };

  nix::unistd::setgid(gid)?;

  Ok(())
}

#[cfg(any(target_os = "android", target_os = "windows"))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setgid(
  _scope: &mut v8::PinScope<'_, '_>,
  _state: &mut OpState,
  _id: v8::Local<'_, v8::Value>,
) -> Result<(), ProcessError> {
  Err(ProcessError::NotSupported)
}

#[cfg(not(any(target_os = "android", target_os = "windows")))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setuid<'a>(
  scope: &mut v8::PinScope<'a, '_>,
  state: &mut OpState,
  id: v8::Local<'a, v8::Value>,
) -> Result<(), ProcessError> {
  {
    let permissions = state.borrow_mut::<PermissionsContainer>();
    permissions.check_sys("setuid", "node:process.setuid")?;
  }

  let uid = match serialize_id(scope, id)? {
    Id::Number(number) => Uid::from_raw(number),
    Id::Name(name) => get_user_id(&name)?,
  };

  nix::unistd::setuid(uid)?;

  Ok(())
}

#[cfg(any(target_os = "android", target_os = "windows"))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setuid(
  _scope: &mut v8::PinScope<'_, '_>,
  _state: &mut OpState,
  _id: v8::Local<'_, v8::Value>,
) -> Result<(), ProcessError> {
  Err(ProcessError::NotSupported)
}

/// `process.setgroups(groups)`: each entry a gid or a group name (the caller
/// has checked the types). Behind `--allow-sys` (all of it: a scoped grant
/// names no kind for this call).
#[cfg(not(any(target_os = "android", target_os = "windows")))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setgroups<'a>(
  scope: &mut v8::PinScope<'a, '_>,
  state: &mut OpState,
  groups: v8::Local<'a, v8::Array>,
) -> Result<(), ProcessError> {
  state.borrow::<PermissionsContainer>().check_sys_all()?;

  let mut gids: Vec<libc::gid_t> = Vec::with_capacity(groups.length() as usize);
  for i in 0..groups.length() {
    let Some(value) = groups.get_index(scope, i) else {
      return Err(ProcessError::InvalidParam("groups".to_string()));
    };
    let gid = match serialize_id(scope, value)? {
      Id::Number(number) => number,
      Id::Name(name) => get_group_id(&name)?.as_raw(),
    };
    gids.push(gid as libc::gid_t);
  }

  // SAFETY: `gids` holds `gids.len()` initialized gids for the whole call.
  #[allow(clippy::unnecessary_cast, reason = "the count type differs by OS")]
  let ret = unsafe { libc::setgroups(gids.len() as _, gids.as_ptr()) };
  if ret != 0 {
    return Err(std::io::Error::last_os_error().into());
  }
  Ok(())
}

#[cfg(any(target_os = "android", target_os = "windows"))]
#[op2(fast, stack_trace)]
pub fn op_node_process_setgroups(
  _scope: &mut v8::PinScope<'_, '_>,
  _state: &mut OpState,
  _groups: v8::Local<'_, v8::Array>,
) -> Result<(), ProcessError> {
  Err(ProcessError::NotSupported)
}

/// `process.initgroups(user, extraGroup)`: `user` a uid or a user name,
/// `extraGroup` a gid or a group name. Behind `--allow-sys`, as
/// [`op_node_process_setgroups`].
#[cfg(not(any(target_os = "android", target_os = "windows")))]
#[op2(fast, stack_trace)]
pub fn op_node_process_initgroups<'a>(
  scope: &mut v8::PinScope<'a, '_>,
  state: &mut OpState,
  user: v8::Local<'a, v8::Value>,
  extra_group: v8::Local<'a, v8::Value>,
) -> Result<(), ProcessError> {
  state.borrow::<PermissionsContainer>().check_sys_all()?;

  // As Node: a uid is looked up for its name, a name is used as given.
  let user = match serialize_id(scope, user)? {
    Id::Number(uid) => match User::from_uid(Uid::from_raw(uid))? {
      Some(user) => user.name,
      None => {
        return Err(ProcessError::UnknownCredential(
          "User".to_string(),
          uid.to_string(),
        ));
      }
    },
    Id::Name(name) => name,
  };
  let gid = match serialize_id(scope, extra_group)? {
    Id::Number(number) => number,
    Id::Name(name) => get_group_id(&name)?.as_raw(),
  };
  let user = std::ffi::CString::new(user)
    .map_err(|_| ProcessError::InvalidParam("user".to_string()))?;

  // SAFETY: `user` is a valid NUL-terminated C string for the whole call.
  let ret = unsafe { libc::initgroups(user.as_ptr(), gid as _) };
  if ret != 0 {
    return Err(std::io::Error::last_os_error().into());
  }
  Ok(())
}

#[cfg(any(target_os = "android", target_os = "windows"))]
#[op2(fast, stack_trace)]
pub fn op_node_process_initgroups(
  _scope: &mut v8::PinScope<'_, '_>,
  _state: &mut OpState,
  _user: v8::Local<'_, v8::Value>,
  _extra_group: v8::Local<'_, v8::Value>,
) -> Result<(), ProcessError> {
  Err(ProcessError::NotSupported)
}

/// `process.execve(file, args, env)`: replaces this process with `file`.
///
/// The program is resolved and checked exactly as `Deno.Command` checks it
/// (`--allow-run` and its allow-list, the `LD_*` / `DYLD_*` rule, an embedded
/// program's hash). `args` is the whole `argv`, `env` the whole environment
/// as `[key, value, key, value, ...]`. Rust's buffered stdout / stderr are
/// flushed and fds 0-2 are put back in blocking mode first, and `SIGPIPE`
/// goes back to its default action, as the new program expects. Returns only
/// when execve(2) failed: its errno, with the process left as it was.
#[cfg(unix)]
#[op2(stack_trace)]
#[smi]
pub fn op_node_process_execve(
  state: &mut OpState,
  #[string] file: String,
  #[scoped] args: Vec<String>,
  #[scoped] env: Vec<String>,
) -> Result<i32, ProcessError> {
  use std::ffi::CString;
  use std::io::Write;
  use std::os::unix::ffi::OsStrExt;

  let invalid = |what: &str| ProcessError::InvalidParam(what.to_string());
  let envs: Vec<(String, String)> = env
    .as_chunks::<2>()
    .0
    .iter()
    .map(|[key, value]| (key.clone(), value.clone()))
    .collect();
  // No fd is handed over: an embedded program's handle may take fd 3 up.
  let run = deno_process::prepare_run(
    state,
    &file,
    None,
    &envs,
    /* clear_env */ true,
    "node:process.execve",
    3,
  )?;

  // `args[0]` is the name the program is started under.
  if let Some(argv0) = args.first() {
    deno_process::check_argv0(
      state,
      &file,
      &run.argv0,
      argv0,
      "node:process.execve",
    )
    .map_err(deno_process::ProcessError::from)?;
  }

  let program = CString::new(run.program.as_os_str().as_bytes())
    .map_err(|_| invalid("execPath"))?;
  let argv = args
    .into_iter()
    .map(CString::new)
    .collect::<Result<Vec<_>, _>>()
    .map_err(|_| invalid("args"))?;
  let envp = run
    .envs
    .iter()
    .map(|(key, value)| {
      let mut entry = key.as_bytes().to_vec();
      entry.push(b'=');
      entry.extend_from_slice(value.as_bytes());
      CString::new(entry)
    })
    .collect::<Result<Vec<_>, _>>()
    .map_err(|_| invalid("env"))?;
  let mut argv_ptrs: Vec<*const libc::c_char> =
    argv.iter().map(|arg| arg.as_ptr()).collect();
  argv_ptrs.push(std::ptr::null());
  let mut envp_ptrs: Vec<*const libc::c_char> =
    envp.iter().map(|entry| entry.as_ptr()).collect();
  envp_ptrs.push(std::ptr::null());

  // Outside Linux the program runs by its path: refuse an embedded program
  // that changed since it was checked (DENEXT.md item 232). On Linux it runs
  // from the handle it was hashed through, which `run` keeps open until the
  // exec.
  #[cfg(not(target_os = "linux"))]
  run.verify_after_spawn(|| {})?;
  #[cfg(target_os = "linux")]
  let _verified_handle = run;

  let _ = std::io::stdout().flush();
  let _ = std::io::stderr().flush();
  let mut stdio_flags = [-1; 3];
  for (fd, saved) in stdio_flags.iter_mut().enumerate() {
    // SAFETY: fcntl on fds 0-2 only reads and sets their status flags.
    unsafe {
      let flags = libc::fcntl(fd as libc::c_int, libc::F_GETFL);
      if flags >= 0 && flags & libc::O_NONBLOCK != 0 {
        *saved = flags;
        libc::fcntl(
          fd as libc::c_int,
          libc::F_SETFL,
          flags & !libc::O_NONBLOCK,
        );
      }
    }
  }
  // SAFETY: restores the default disposition of SIGPIPE; the previous one
  // is put back if the exec fails.
  let old_sigpipe = unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };

  // SAFETY: every pointer is a NUL-terminated C string kept alive above, and
  // both arrays end with a null pointer.
  unsafe {
    libc::execve(program.as_ptr(), argv_ptrs.as_ptr(), envp_ptrs.as_ptr());
  }
  let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);

  // SAFETY: puts back what was changed above.
  unsafe {
    libc::signal(libc::SIGPIPE, old_sigpipe);
    for (fd, saved) in stdio_flags.iter().enumerate() {
      if *saved >= 0 {
        libc::fcntl(fd as libc::c_int, libc::F_SETFL, *saved);
      }
    }
  }
  Ok(errno)
}

#[cfg(not(unix))]
#[op2(stack_trace)]
#[smi]
pub fn op_node_process_execve(
  _state: &mut OpState,
  #[string] _file: String,
  #[scoped] _args: Vec<String>,
  #[scoped] _env: Vec<String>,
) -> Result<i32, ProcessError> {
  Err(ProcessError::NotSupported)
}

/// Fills `out` with the 16 fields of `process.resourceUsage()`, in the same
/// order as the returned object:
///
/// 0 userCPUTime, 1 systemCPUTime, 2 maxRSS, 3 sharedMemorySize,
/// 4 unsharedDataSize, 5 unsharedStackSize, 6 minorPageFault, 7 majorPageFault,
/// 8 swappedOut, 9 fsRead, 10 fsWrite, 11 ipcSent, 12 ipcReceived,
/// 13 signalsCount, 14 voluntaryContextSwitches, 15 involuntaryContextSwitches.
///
/// CPU times are in microseconds. This follows libuv's `uv_getrusage` unit
/// conventions for the platforms supported by Deno: on Unix the values come
/// from `getrusage(2)`, with max RSS normalized to kilobytes on Apple
/// platforms. Fields unavailable on a platform are reported as `0`.
#[op2(fast)]
pub fn op_node_process_resource_usage(#[buffer] out: &mut [f64]) {
  if out.len() < 16 {
    return;
  }
  let usage = get_resource_usage();
  out[..16].copy_from_slice(&usage);
}

#[cfg(unix)]
fn get_resource_usage() -> [f64; 16] {
  let mut rusage = std::mem::MaybeUninit::uninit();

  // SAFETY: libc call, rusage is initialized on success.
  let ret = unsafe { libc::getrusage(libc::RUSAGE_SELF, rusage.as_mut_ptr()) };
  if ret != 0 {
    return [0.0; 16];
  }

  // SAFETY: getrusage returned 0, so rusage is initialized.
  let r = unsafe { rusage.assume_init() };

  let micros = |tv: libc::timeval| -> f64 {
    (tv.tv_sec as f64) * 1_000_000.0 + (tv.tv_usec as f64)
  };
  let max_rss = max_rss_in_kb(r.ru_maxrss);

  [
    micros(r.ru_utime),   // userCPUTime
    micros(r.ru_stime),   // systemCPUTime
    max_rss,              // maxRSS
    r.ru_ixrss as f64,    // sharedMemorySize
    r.ru_idrss as f64,    // unsharedDataSize
    r.ru_isrss as f64,    // unsharedStackSize
    r.ru_minflt as f64,   // minorPageFault
    r.ru_majflt as f64,   // majorPageFault
    r.ru_nswap as f64,    // swappedOut
    r.ru_inblock as f64,  // fsRead
    r.ru_oublock as f64,  // fsWrite
    r.ru_msgsnd as f64,   // ipcSent
    r.ru_msgrcv as f64,   // ipcReceived
    r.ru_nsignals as f64, // signalsCount
    r.ru_nvcsw as f64,    // voluntaryContextSwitches
    r.ru_nivcsw as f64,   // involuntaryContextSwitches
  ]
}

#[cfg(all(unix, target_vendor = "apple"))]
fn max_rss_in_kb(ru_maxrss: libc::c_long) -> f64 {
  // macOS and iOS report ru_maxrss in bytes, unlike other Unix platforms.
  (ru_maxrss / 1024) as f64
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn max_rss_in_kb(ru_maxrss: libc::c_long) -> f64 {
  ru_maxrss as f64
}

#[cfg(windows)]
fn get_resource_usage() -> [f64; 16] {
  use windows_sys::Win32::Foundation::FILETIME;
  use windows_sys::Win32::System::ProcessStatus::GetProcessMemoryInfo;
  use windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS;
  use windows_sys::Win32::System::Threading::GetCurrentProcess;
  use windows_sys::Win32::System::Threading::GetProcessTimes;

  let mut usage = [0.0f64; 16];

  // CPU times via GetProcessTimes. FILETIME is in 100-nanosecond intervals.
  let filetime_micros = |ft: FILETIME| -> f64 {
    let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    (ticks as f64) / 10.0
  };

  let mut creation_time = std::mem::MaybeUninit::<FILETIME>::uninit();
  let mut exit_time = std::mem::MaybeUninit::<FILETIME>::uninit();
  let mut kernel_time = std::mem::MaybeUninit::<FILETIME>::uninit();
  let mut user_time = std::mem::MaybeUninit::<FILETIME>::uninit();

  // SAFETY: Win32 call with valid out-pointers.
  let ret = unsafe {
    GetProcessTimes(
      GetCurrentProcess(),
      creation_time.as_mut_ptr(),
      exit_time.as_mut_ptr(),
      kernel_time.as_mut_ptr(),
      user_time.as_mut_ptr(),
    )
  };
  if ret != 0 {
    // SAFETY: GetProcessTimes succeeded, both are initialized.
    unsafe {
      usage[0] = filetime_micros(user_time.assume_init()); // userCPUTime
      usage[1] = filetime_micros(kernel_time.assume_init()); // systemCPUTime
    }
  }

  // Memory counters via GetProcessMemoryInfo, matching libuv's uv_getrusage.
  let mut counters = std::mem::MaybeUninit::<PROCESS_MEMORY_COUNTERS>::uninit();
  // SAFETY: Win32 call with a properly sized PROCESS_MEMORY_COUNTERS buffer.
  let mem_ret = unsafe {
    GetProcessMemoryInfo(
      GetCurrentProcess(),
      counters.as_mut_ptr(),
      std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
    )
  };
  if mem_ret != 0 {
    // SAFETY: GetProcessMemoryInfo succeeded, so counters is initialized.
    let counters = unsafe { counters.assume_init() };
    usage[2] = (counters.PeakWorkingSetSize / 1024) as f64; // maxRSS (KB)
    usage[7] = counters.PageFaultCount as f64; // majorPageFault
  }

  usage
}

#[cfg(not(any(unix, windows)))]
fn get_resource_usage() -> [f64; 16] {
  [0.0; 16]
}

#[cfg(all(test, unix))]
mod argv_tests {
  use super::compute_argv_info;

  #[test]
  fn argv_info_spans_every_argument() {
    let mut buf = b"prog\0--flag\0".to_vec();
    let base = buf.as_mut_ptr() as *mut libc::c_char;
    // SAFETY: both pointers point into `buf`, at NUL-terminated strings.
    let mut argv = unsafe { [base, base.add(5), std::ptr::null_mut()] };
    // SAFETY: argv has 2 valid entries.
    let info = unsafe { compute_argv_info(2, argv.as_mut_ptr()) };
    assert_eq!(info.buf_ptr as *const u8, buf.as_ptr());
    assert_eq!(info.buf_size, buf.len());
  }

  #[test]
  fn argv_info_stops_at_an_argument_a_host_took_out() {
    // A host took argv[1] out after the C runtime counted it: argc is still
    // 2, argv[1] is NULL.
    let mut buf = b"prog\0--laufey-dbus-activated\0".to_vec();
    let base = buf.as_mut_ptr() as *mut libc::c_char;
    let mut argv = [base, std::ptr::null_mut(), std::ptr::null_mut()];
    // SAFETY: argv has 2 entries, each NULL or a valid C string.
    let info = unsafe { compute_argv_info(2, argv.as_mut_ptr()) };
    assert_eq!(info.buf_ptr as *const u8, buf.as_ptr());
    assert_eq!(info.buf_size, "prog\0".len());
  }

  #[test]
  fn argv_info_is_empty_when_the_last_argument_is_before_argv0() {
    // A host pointed argv[1] at storage before argv[0]: the span would be
    // negative.
    let mut buf = b"--flag\0prog\0".to_vec();
    let base = buf.as_mut_ptr() as *mut libc::c_char;
    // SAFETY: both pointers point into `buf`, at NUL-terminated strings.
    let mut argv = unsafe { [base.add(7), base, std::ptr::null_mut()] };
    // SAFETY: argv has 2 valid entries.
    let info = unsafe { compute_argv_info(2, argv.as_mut_ptr()) };
    assert!(info.buf_ptr.is_null());
    assert_eq!(info.buf_size, 0);
  }

  #[test]
  fn argv_info_is_empty_when_the_arguments_do_not_fit_the_span() {
    // Every entry points at the same string: the arguments' total size is
    // larger than the span, so it isn't one argv buffer.
    let mut buf = b"prog\0".to_vec();
    let base = buf.as_mut_ptr() as *mut libc::c_char;
    let mut argv = [base, base, std::ptr::null_mut()];
    // SAFETY: argv has 2 valid entries.
    let info = unsafe { compute_argv_info(2, argv.as_mut_ptr()) };
    assert!(info.buf_ptr.is_null());
    assert_eq!(info.buf_size, 0);
  }

  #[test]
  fn argv_info_is_empty_without_arguments() {
    let mut argv: [*mut libc::c_char; 2] =
      [std::ptr::null_mut(), std::ptr::null_mut()];
    // SAFETY: argv has 1 entry, NULL.
    let info = unsafe { compute_argv_info(1, argv.as_mut_ptr()) };
    assert!(info.buf_ptr.is_null());
    assert_eq!(info.buf_size, 0);
  }
}

#[cfg(all(test, unix, target_vendor = "apple"))]
mod tests {
  use super::max_rss_in_kb;

  #[test]
  fn max_rss_converts_apple_bytes_to_kilobytes() {
    assert_eq!(max_rss_in_kb(1536), 1.0);
  }
}

#[cfg(all(test, unix, not(target_vendor = "apple")))]
mod tests {
  use super::max_rss_in_kb;

  #[test]
  fn max_rss_preserves_non_apple_unix_kilobytes() {
    assert_eq!(max_rss_in_kb(1536), 1536.0);
  }
}

/// Returns the cgroup-constrained memory limit, or 0 if unconstrained.
/// This matches Node.js `process.constrainedMemory()` semantics.
#[op2(fast, stack_trace)]
#[number]
pub fn op_node_process_constrained_memory<TSys: ExtNodeSys + 'static>(
  state: &mut OpState,
) -> Result<u64, PermissionCheckError> {
  #[cfg(any(target_os = "android", target_os = "linux"))]
  {
    state
      .borrow_mut::<PermissionsContainer>()
      .check_sys("systemMemoryInfo", "node:process.constrainedMemory")?;
    let sys = state.borrow::<TSys>();
    Ok(cgroup::cgroup_memory_limit(sys).unwrap_or(0))
  }
  #[cfg(not(any(target_os = "android", target_os = "linux")))]
  {
    let _ = state;
    Ok(0)
  }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod cgroup {
  pub enum CgroupVersion<'a> {
    V1 { cgroup_relpath: &'a str },
    V2 { cgroup_relpath: &'a str },
    None,
  }

  pub fn parse_self_cgroup(self_cgroup_content: &str) -> CgroupVersion<'_> {
    let mut cgroup_version = CgroupVersion::None;

    for line in self_cgroup_content.lines() {
      let split = line.split(":").collect::<Vec<_>>();

      match &split[..] {
        // cgroup v1 memory controller — takes priority, break immediately
        [_, "memory", cgroup_v1_relpath] => {
          cgroup_version = CgroupVersion::V1 {
            cgroup_relpath: cgroup_v1_relpath
              .strip_prefix("/")
              .unwrap_or(cgroup_v1_relpath),
          };
          break;
        }
        // cgroup v2 (but keep looking for v1 memory in hybrid mode)
        ["0", "", cgroup_v2_relpath] => {
          cgroup_version = CgroupVersion::V2 {
            cgroup_relpath: cgroup_v2_relpath
              .strip_prefix("/")
              .unwrap_or(cgroup_v2_relpath),
          };
        }
        _ => {}
      }
    }

    cgroup_version
  }

  /// Read the cgroup memory limit from the filesystem.
  /// Returns `None` if cgroup info cannot be read or parsed.
  pub fn cgroup_memory_limit<TSys: sys_traits::FsRead>(
    sys: &TSys,
  ) -> Option<u64> {
    let self_cgroup = sys.fs_read_to_string("/proc/self/cgroup").ok()?;

    match parse_self_cgroup(&self_cgroup) {
      CgroupVersion::V1 { cgroup_relpath } => {
        let limit_path = std::path::Path::new("/sys/fs/cgroup/memory")
          .join(cgroup_relpath)
          .join("memory.limit_in_bytes");
        sys
          .fs_read_to_string(limit_path)
          .ok()
          .and_then(|s| s.trim().parse::<u64>().ok())
      }
      CgroupVersion::V2 { cgroup_relpath } => {
        let limit_path = std::path::Path::new("/sys/fs/cgroup")
          .join(cgroup_relpath)
          .join("memory.max");
        sys
          .fs_read_to_string(limit_path)
          .ok()
          .and_then(|s| s.trim().parse::<u64>().ok())
      }
      CgroupVersion::None => None,
    }
  }

  #[cfg(test)]
  mod tests {
    use super::*;

    #[test]
    fn test_parse_self_cgroup_v2() {
      let self_cgroup = "0::/user.slice/user-1000.slice/session-3.scope";
      let cgroup_version = parse_self_cgroup(self_cgroup);
      assert!(matches!(
        cgroup_version,
        CgroupVersion::V2 { cgroup_relpath } if cgroup_relpath == "user.slice/user-1000.slice/session-3.scope"
      ));
    }

    #[test]
    fn test_parse_self_cgroup_hybrid() {
      let self_cgroup = r#"12:rdma:/
11:blkio:/user.slice
10:devices:/user.slice
9:cpu,cpuacct:/user.slice
8:pids:/user.slice/user-1000.slice/session-3.scope
7:memory:/user.slice/user-1000.slice/session-3.scope
6:perf_event:/
5:freezer:/
4:net_cls,net_prio:/
3:hugetlb:/
2:cpuset:/
1:name=systemd:/user.slice/user-1000.slice/session-3.scope
0::/user.slice/user-1000.slice/session-3.scope
"#;
      let cgroup_version = parse_self_cgroup(self_cgroup);
      assert!(matches!(
        cgroup_version,
        CgroupVersion::V1 { cgroup_relpath } if cgroup_relpath == "user.slice/user-1000.slice/session-3.scope"
      ));
    }

    #[test]
    fn test_parse_self_cgroup_v1() {
      let self_cgroup = r#"11:hugetlb:/
10:pids:/user.slice/user-1000.slice
9:perf_event:/
8:devices:/user.slice
7:net_cls,net_prio:/
6:memory:/
5:blkio:/
4:cpuset:/
3:cpu,cpuacct:/
2:freezer:/
1:name=systemd:/user.slice/user-1000.slice/session-2.scope
"#;
      let cgroup_version = parse_self_cgroup(self_cgroup);
      assert!(matches!(
        cgroup_version,
        CgroupVersion::V1 { cgroup_relpath } if cgroup_relpath.is_empty()
      ));
    }
  }
}
