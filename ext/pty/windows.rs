// Copyright 2026 the Denext authors. MIT license.

//! The Windows pseudo-terminal: a ConPTY (`CreatePseudoConsole`, Windows 10
//! 1809 and later, looked up at run time so an older Windows gets a
//! `NotSupported` error instead of a binary that does not load) over two
//! pipes, read and written through tokio's named-pipe support; the child
//! started by `CreateProcessW` with the pseudoconsole attribute and waited
//! on through `RegisterWaitForSingleObject` (the thread pool's wait, no
//! thread of our own). Closing the pseudoconsole ends the child and, once
//! its output has been drained, the output pipe.
//!
//! denext: the child runs in a job object of its own, assigned while it is
//! still suspended (`CREATE_SUSPENDED`, then `AssignProcessToJobObject`, then
//! `ResumeThread`), so every process it starts is in the job from its first
//! instruction and a kill ends the whole tree (`TerminateJobObject`), as
//! closing a Unix terminal ends its session. The job is not kill-on-close:
//! when the child exits by itself, what it left running keeps running, and
//! the job's handle is closed with the child's resource. It allows explicit
//! breakaway (`JOB_OBJECT_LIMIT_BREAKAWAY_OK`, not the silent kind): a
//! process started with `CREATE_BREAKAWAY_FROM_JOB` (a `Deno.Command` with
//! `detached: true`) asked to outlive its parent, as a `setsid` daemon
//! outlives a Unix terminal. Where no job can be made or assigned (a sandbox
//! whose own job refuses nesting) the child still runs, and a kill ends the
//! child alone, as before.

use std::cell::Cell;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::ffi::c_void;
use std::hash::BuildHasher;
use std::hash::RandomState;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::io::FromRawHandle;
use std::os::windows::io::IntoRawHandle;
use std::os::windows::io::OwnedHandle;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use deno_process::PreparedRun;
use deno_process::ProcessError;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::oneshot;
use windows_sys::Wdk::System::Threading::NtQueryInformationProcess;
use windows_sys::Wdk::System::Threading::ProcessBasicInformation;
use windows_sys::Win32::Foundation::BOOLEAN;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Foundation::FALSE;
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Foundation::GENERIC_WRITE;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Foundation::TRUE;
use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::Authorization::SDDL_REVISION_1;
use windows_sys::Win32::Security::PSECURITY_DESCRIPTOR;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::CreateFileW;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_FIRST_PIPE_INSTANCE;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;
use windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING;
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_OUTBOUND;
use windows_sys::Win32::System::Console::COORD;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_BREAKAWAY_OK;
use windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
use windows_sys::Win32::System::JobObjects::JobObjectExtendedLimitInformation;
use windows_sys::Win32::System::JobObjects::SetInformationJobObject;
use windows_sys::Win32::System::JobObjects::TerminateJobObject;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
use windows_sys::Win32::System::Pipes::CreateNamedPipeW;
use windows_sys::Win32::System::Pipes::PIPE_READMODE_BYTE;
use windows_sys::Win32::System::Pipes::PIPE_REJECT_REMOTE_CLIENTS;
use windows_sys::Win32::System::Pipes::PIPE_TYPE_BYTE;
use windows_sys::Win32::System::Pipes::PIPE_WAIT;
use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
use windows_sys::Win32::System::Threading::CREATE_UNICODE_ENVIRONMENT;
use windows_sys::Win32::System::Threading::CreateProcessW;
use windows_sys::Win32::System::Threading::DeleteProcThreadAttributeList;
use windows_sys::Win32::System::Threading::EXTENDED_STARTUPINFO_PRESENT;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::System::Threading::GetExitCodeProcess;
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::Win32::System::Threading::InitializeProcThreadAttributeList;
use windows_sys::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST;
use windows_sys::Win32::System::Threading::PROCESS_BASIC_INFORMATION;
use windows_sys::Win32::System::Threading::PROCESS_INFORMATION;
use windows_sys::Win32::System::Threading::RegisterWaitForSingleObject;
use windows_sys::Win32::System::Threading::ResumeThread;
use windows_sys::Win32::System::Threading::STARTF_USESTDHANDLES;
use windows_sys::Win32::System::Threading::STARTUPINFOEXW;
use windows_sys::Win32::System::Threading::TerminateProcess;
use windows_sys::Win32::System::Threading::UnregisterWaitEx;
use windows_sys::Win32::System::Threading::UpdateProcThreadAttribute;
use windows_sys::Win32::System::Threading::WT_EXECUTEINWAITTHREAD;
use windows_sys::Win32::System::Threading::WT_EXECUTEONLYONCE;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use crate::Exit;
use crate::PtyError;
use crate::WINDOWS_CTRL_C_BYTE;
use crate::WINDOWS_SIGHUP_GRACE_MS;
use crate::WindowsSignalAction;
use crate::classify_windows_signal;
use crate::foreground::Foreground;

/// `ProcThreadAttributeValue(22, FALSE, TRUE, FALSE)`.
const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
/// `GetExitCodeProcess` for a process that is still running.
const STILL_ACTIVE: u32 = 259;

type Hpcon = *mut c_void;
type CreatePseudoConsoleFn = unsafe extern "system" fn(
  size: COORD,
  input: HANDLE,
  output: HANDLE,
  flags: u32,
  pseudoconsole: *mut Hpcon,
) -> i32;
type ResizePseudoConsoleFn =
  unsafe extern "system" fn(pseudoconsole: Hpcon, size: COORD) -> i32;
type ClosePseudoConsoleFn = unsafe extern "system" fn(pseudoconsole: Hpcon);

/// The ConPTY entry points of this machine's kernel32, or none.
#[derive(Clone, Copy)]
struct ConPtyApi {
  create: CreatePseudoConsoleFn,
  resize: ResizePseudoConsoleFn,
  close: ClosePseudoConsoleFn,
}

fn conpty_api() -> Result<ConPtyApi, PtyError> {
  fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
  }
  // SAFETY: kernel32 is always loaded; the symbols are looked up by name and
  // only used with their documented signatures.
  unsafe {
    let kernel32 = GetModuleHandleW(wide("kernel32.dll").as_ptr());
    if kernel32.is_null() {
      return Err(not_supported());
    }
    let create = GetProcAddress(kernel32, c"CreatePseudoConsole".as_ptr() as _);
    let resize = GetProcAddress(kernel32, c"ResizePseudoConsole".as_ptr() as _);
    let close = GetProcAddress(kernel32, c"ClosePseudoConsole".as_ptr() as _);
    match (create, resize, close) {
      (Some(create), Some(resize), Some(close)) => Ok(ConPtyApi {
        create: std::mem::transmute::<
          unsafe extern "system" fn() -> isize,
          CreatePseudoConsoleFn,
        >(create),
        resize: std::mem::transmute::<
          unsafe extern "system" fn() -> isize,
          ResizePseudoConsoleFn,
        >(resize),
        close: std::mem::transmute::<
          unsafe extern "system" fn() -> isize,
          ClosePseudoConsoleFn,
        >(close),
      }),
      _ => Err(not_supported()),
    }
  }
}

fn not_supported() -> PtyError {
  PtyError::NotSupported(
    "Pseudo-terminals need ConPTY, which this Windows does not have (Windows 10 version 1809 or later)"
      .to_string(),
  )
}

/// A console size: `COORD` is `i16`, so a dimension past `i16::MAX` is
/// clamped.
fn coord(cols: u16, rows: u16) -> COORD {
  COORD {
    X: cols.min(i16::MAX as u16) as i16,
    Y: rows.min(i16::MAX as u16) as i16,
  }
}

fn hresult(rc: i32) -> io::Result<()> {
  if rc < 0 {
    // the low word of a Win32 HRESULT is the error code
    Err(io::Error::from_raw_os_error(rc & 0xffff))
  } else {
    Ok(())
  }
}

/// The pseudoconsole handle, closed once: on the child's exit (`lib.rs`,
/// after the wait) or when the last of the master and the child resource
/// drops. The close runs on a thread of its own because
/// `ClosePseudoConsole` waits for conhost, which may still be delivering
/// output to the pipe this thread reads.
struct PseudoConsole {
  api: ConPtyApi,
  hpc: std::cell::Cell<Hpcon>,
}

struct SendHpcon(Hpcon);
// SAFETY: a ConPTY handle may be closed from any thread.
unsafe impl Send for SendHpcon {}

impl PseudoConsole {
  fn close(&self) {
    let hpc = self.hpc.replace(std::ptr::null_mut());
    if hpc.is_null() {
      return;
    }
    let api = self.api;
    let hpc = SendHpcon(hpc);
    std::thread::spawn(move || {
      let hpc = hpc;
      // SAFETY: the handle was created by CreatePseudoConsole and is closed
      // exactly once.
      unsafe { (api.close)(hpc.0) };
    });
  }
}

impl Drop for PseudoConsole {
  fn drop(&mut self) {
    self.close();
  }
}

pub struct Pty {
  console: Rc<PseudoConsole>,
  /// The program the terminal started; the handle keeps its id from being
  /// reused for as long as the terminal is open.
  pid: u32,
  process: Arc<OwnedHandle>,
}

pub struct ReadHalf(NamedPipeServer);
pub struct WriteHalf(Arc<NamedPipeServer>);

pub struct Waiter {
  process: Arc<OwnedHandle>,
  console: Rc<PseudoConsole>,
  waiting: Option<Waiting>,
}

pub struct Killer {
  process: Arc<OwnedHandle>,
  /// The job the child runs in (none where it could not be put in one);
  /// closed with the killer, which does not end what is still in it.
  job: Option<Arc<OwnedHandle>>,
  /// Shared ConPTY handle so `SIGHUP` can call `ClosePseudoConsole` cleanly.
  console: Rc<PseudoConsole>,
  /// Shared ConPTY input pipe so `SIGINT` can write ETX (`\x03` / Ctrl+C).
  input: Arc<NamedPipeServer>,
  /// Ensures repeated `SIGHUP` calls only arm one grace-fallback timer.
  sighup_fallback_armed: Cell<bool>,
}

pub struct Spawned {
  pub pid: u32,
  pub pty: Pty,
  pub reader: ReadHalf,
  pub writer: WriteHalf,
  pub waiter: Waiter,
  pub killer: Killer,
}

static PIPE_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A pipe name no other process can predict: this process's id, a counter
/// and 64 random bits. (`RandomState` is seeded from the OS's random source
/// and keyed differently each call.)
fn pipe_name() -> String {
  let n = PIPE_COUNTER.fetch_add(1, Ordering::Relaxed);
  let random = RandomState::new().hash_one(n);
  format!(
    r"\\.\pipe\__deno_pty_{}_{}_{:016x}",
    // SAFETY: no preconditions.
    unsafe { GetCurrentProcessId() },
    n,
    random
  )
}

/// Full access for the pipe's owner (this process's user) and no one else:
/// a protected DACL, so the default one's read access for Everyone and
/// Anonymous is not there to let another process open the pipe.
const PIPE_SDDL: &str = "D:P(A;;GA;;;OW)";

/// A security descriptor, freed with `LocalFree`.
struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
  fn owner_only() -> io::Result<Self> {
    let sddl: Vec<u16> =
      OsStr::new(PIPE_SDDL).encode_wide().chain(Some(0)).collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated SDDL string; the descriptor it allocates is
    // freed on drop.
    if unsafe {
      ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl.as_ptr(),
        SDDL_REVISION_1,
        &mut sd,
        std::ptr::null_mut(),
      )
    } == FALSE
    {
      return Err(io::Error::last_os_error());
    }
    Ok(Self(sd))
  }
}

impl Drop for SecurityDescriptor {
  fn drop(&mut self) {
    // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
    unsafe { LocalFree(self.0 as _) };
  }
}

/// A pipe whose end for this process is opened overlapped (for tokio); the
/// other end, synchronous, goes to the pseudoconsole. `ours_readable` picks
/// which direction the data flows.
fn overlapped_pipe(
  ours_readable: bool,
) -> io::Result<(OwnedHandle, OwnedHandle)> {
  const PIPE_BUFFER_CAPACITY: u32 = 64 * 1024;
  let descriptor = SecurityDescriptor::owner_only()?;
  let security = SECURITY_ATTRIBUTES {
    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
    lpSecurityDescriptor: descriptor.0,
    // neither end is inherited by any child
    bInheritHandle: FALSE,
  };
  let mut tries = 0;
  loop {
    tries += 1;
    let name = pipe_name();
    let wide_name: Vec<u16> =
      OsStr::new(&name).encode_wide().chain(Some(0)).collect();
    let mut flags = FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED;
    flags |= if ours_readable {
      PIPE_ACCESS_INBOUND
    } else {
      PIPE_ACCESS_OUTBOUND
    };
    // SAFETY: Win32 call with a NUL-terminated name.
    let ours = unsafe {
      CreateNamedPipeW(
        wide_name.as_ptr(),
        flags,
        PIPE_TYPE_BYTE
          | PIPE_READMODE_BYTE
          | PIPE_WAIT
          | PIPE_REJECT_REMOTE_CLIENTS,
        1,
        PIPE_BUFFER_CAPACITY,
        PIPE_BUFFER_CAPACITY,
        0,
        &security,
      )
    };
    if ours == INVALID_HANDLE_VALUE {
      // SAFETY: no preconditions.
      let error = unsafe { GetLastError() };
      if tries < 10 && error == ERROR_ACCESS_DENIED {
        continue;
      }
      return Err(io::Error::from_raw_os_error(error as i32));
    }
    // SAFETY: a handle this function owns.
    let ours = unsafe { OwnedHandle::from_raw_handle(ours as _) };
    let access = if ours_readable {
      GENERIC_WRITE
    } else {
      GENERIC_READ
    };
    // SAFETY: Win32 call with a NUL-terminated name.
    let theirs = unsafe {
      CreateFileW(
        wide_name.as_ptr(),
        access,
        0,
        std::ptr::null(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
      )
    };
    if theirs == INVALID_HANDLE_VALUE {
      return Err(io::Error::last_os_error());
    }
    // SAFETY: a handle this function owns.
    let theirs = unsafe { OwnedHandle::from_raw_handle(theirs as _) };
    return Ok((ours, theirs));
  }
}

/// `std`'s quoting of one argument for `CreateProcessW` (what the C runtime's
/// and `CommandLineToArgvW`'s parsing undo).
fn append_arg(
  line: &mut Vec<u16>,
  arg: &OsStr,
  force_quotes: bool,
) -> io::Result<()> {
  let wide: Vec<u16> = arg.encode_wide().collect();
  // a NUL would end the command line there, dropping what follows
  if wide.contains(&0) {
    return Err(io::Error::new(
      io::ErrorKind::InvalidInput,
      "nul byte found in provided data",
    ));
  }
  let quote = force_quotes
    || wide.is_empty()
    || wide.iter().any(|&c| c == b' ' as u16 || c == b'\t' as u16);
  if quote {
    line.push(b'"' as u16);
  }
  let mut backslashes = 0;
  for &c in &wide {
    if c == b'\\' as u16 {
      backslashes += 1;
    } else {
      if c == b'"' as u16 {
        line.extend(std::iter::repeat_n(b'\\' as u16, backslashes + 1));
      }
      backslashes = 0;
    }
    line.push(c);
  }
  if quote {
    line.extend(std::iter::repeat_n(b'\\' as u16, backslashes));
    line.push(b'"' as u16);
  }
  Ok(())
}

/// The program `CreateProcessW` starts and its command line, both
/// NUL-terminated. A batch file runs through `cmd.exe`, its arguments
/// escaped against cmd's parsing exactly as `Deno.Command` does it
/// (BatBadBut, CVE-2024-24576); the C runtime's quoting alone would let an
/// argument such as `a&calc` run a second command.
fn program_and_command_line(
  program: &OsStr,
  argv0: &OsStr,
  args: &[String],
) -> io::Result<(Vec<u16>, Vec<u16>)> {
  let mut argv: Vec<&OsStr> = Vec::with_capacity(args.len() + 1);
  argv.push(argv0);
  argv.extend(args.iter().map(OsStr::new));
  if let Some(batch) = deno_process::batch_file_command_line(program, &argv)? {
    return Ok(batch);
  }
  let program: Vec<u16> = program.encode_wide().chain(Some(0)).collect();
  let mut line = Vec::new();
  append_arg(&mut line, argv0, true)?;
  for arg in args {
    line.push(b' ' as u16);
    append_arg(&mut line, OsStr::new(arg), false)?;
  }
  line.push(0);
  Ok((program, line))
}

/// The environment block: `k=v\0`... `\0`, sorted as Windows keeps it.
fn environment_block(envs: &[(OsString, OsString)]) -> io::Result<Vec<u16>> {
  let mut sorted: Vec<&(OsString, OsString)> = envs.iter().collect();
  sorted.sort_by_cached_key(|(k, _)| k.to_ascii_uppercase());
  let mut block = Vec::new();
  for (k, v) in sorted {
    for part in [k.as_os_str(), v.as_os_str()] {
      if part.encode_wide().any(|c| c == 0) {
        return Err(io::Error::new(
          io::ErrorKind::InvalidInput,
          "nul byte found in provided data",
        ));
      }
    }
    block.extend(k.encode_wide());
    block.push(b'=' as u16);
    block.extend(v.encode_wide());
    block.push(0);
  }
  block.push(0);
  Ok(block)
}

/// The `lpValue` `UpdateProcThreadAttribute` takes for
/// `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`: the `HPCON` itself, as Microsoft's
/// ConPTY sample passes it.
fn attribute_value(hpc: Hpcon) -> *mut c_void {
  hpc
}

/// A `PROC_THREAD_ATTRIBUTE_LIST` with the pseudoconsole attribute.
struct AttributeList {
  buffer: Vec<u8>,
}

impl AttributeList {
  fn new(hpc: Hpcon) -> io::Result<Self> {
    let mut size = 0usize;
    // SAFETY: the sizing call, which fails by design.
    unsafe {
      InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
    }
    let mut buffer = vec![0u8; size];
    let list = buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    // SAFETY: `buffer` is as large as the sizing call asked for.
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) }
      == FALSE
    {
      return Err(io::Error::last_os_error());
    }
    // SAFETY: the attribute's value is the handle itself, not a pointer to
    // it: the list keeps the value pointer as given, and `CreateProcessW`
    // reads it later, so a pointer to a local here would name a stack slot
    // this function has returned from (the child then attached to garbage:
    // its output never arrived, or it failed with STATUS_DLL_INIT_FAILED).
    // The handle lives in the `PseudoConsole` past `CreateProcessW` (denext).
    if unsafe {
      UpdateProcThreadAttribute(
        list,
        0,
        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
        attribute_value(hpc),
        std::mem::size_of::<Hpcon>(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
      )
    } == FALSE
    {
      let err = io::Error::last_os_error();
      // SAFETY: initialized above.
      unsafe { DeleteProcThreadAttributeList(list) };
      return Err(err);
    }
    Ok(Self { buffer })
  }

  fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
    self.buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST
  }
}

impl Drop for AttributeList {
  fn drop(&mut self) {
    // SAFETY: initialized in `new`.
    unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
  }
}

/// Whether this process ignores Ctrl+C: the `CONSOLE_IGNORE_CTRL_C` bit of
/// its process parameters' `ConsoleFlags` (what `SetConsoleCtrlHandler(NULL,
/// …)` sets and clears; Windows has no call that reads it). `ConsoleFlags`
/// follows `ConsoleHandle`, the second pointer-sized slot past the four
/// leading `ULONG`s, on every architecture.
fn ignores_ctrl_c() -> bool {
  // SAFETY: a plain C struct that NtQueryInformationProcess fills.
  let mut basic: PROCESS_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
  let mut length = 0u32;
  // SAFETY: the buffer is a PROCESS_BASIC_INFORMATION of the given size.
  let status = unsafe {
    NtQueryInformationProcess(
      GetCurrentProcess(),
      ProcessBasicInformation,
      &mut basic as *mut PROCESS_BASIC_INFORMATION as *mut c_void,
      std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32,
      &mut length,
    )
  };
  if status < 0 || basic.PebBaseAddress.is_null() {
    return false;
  }
  // SAFETY: this process's PEB and its process parameters stay mapped for
  // the life of the process; the flag word is read, never written.
  unsafe {
    let parameters = (*basic.PebBaseAddress).ProcessParameters;
    if parameters.is_null() {
      return false;
    }
    let flags = std::ptr::read_volatile(std::ptr::addr_of!(
      (*parameters).Reserved2[1]
    ) as *const u32);
    flags & 1 != 0
  }
}

/// denext: Ctrl+C typed in the terminal (0x03 on the ConPTY's input) raises
/// CTRL_C_EVENT for the console's processes, but a process that ignores
/// Ctrl+C never sees it, and that is inherited: a Deno started with
/// CREATE_NEW_PROCESS_GROUP or under `SetConsoleCtrlHandler(NULL, TRUE)` (an
/// ssh session's process, a CI runner's step) passed it to the shell and
/// every command the shell ran, which Ctrl+C then could not stop. The child
/// is created with this process's flag cleared and the flag set again once
/// `CreateProcessW` returns. In between, a Ctrl+C on this process's own
/// console would reach it; the lock keeps concurrent spawns from restoring
/// the flag under one another.
fn with_ctrl_c_processed<T>(create: impl FnOnce() -> T) -> T {
  static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
  let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
  if !ignores_ctrl_c() {
    return create();
  }
  // SAFETY: a NULL handler only clears and sets the ignore flag.
  unsafe { SetConsoleCtrlHandler(None, FALSE) };
  let result = create();
  // SAFETY: as above.
  unsafe { SetConsoleCtrlHandler(None, TRUE) };
  result
}

pub fn spawn(
  run: PreparedRun,
  args: &[String],
  cols: u16,
  rows: u16,
) -> Result<Spawned, PtyError> {
  let api = conpty_api()?;
  // the console reads the child's input from `input_theirs` and writes its
  // output to `output_theirs`; this process keeps the overlapped ends
  let (output_ours, output_theirs) = overlapped_pipe(true)?;
  let (input_ours, input_theirs) = overlapped_pipe(false)?;
  let size = coord(cols, rows);
  let mut hpc: Hpcon = std::ptr::null_mut();
  // SAFETY: the pipe ends are open handles.
  hresult(unsafe {
    (api.create)(
      size,
      input_theirs.as_raw_handle() as HANDLE,
      output_theirs.as_raw_handle() as HANDLE,
      0,
      &mut hpc,
    )
  })?;
  let console = Rc::new(PseudoConsole {
    api,
    hpc: std::cell::Cell::new(hpc),
  });
  // conhost holds its own references to the pipe ends
  drop(input_theirs);
  drop(output_theirs);

  let mut attributes = AttributeList::new(hpc)?;
  let (program, mut line) = program_and_command_line(
    run.program.as_os_str(),
    run.argv0.as_os_str(),
    args,
  )?;
  let mut environment = environment_block(&run.envs)?;
  let cwd: Vec<u16> =
    run.cwd.as_os_str().encode_wide().chain(Some(0)).collect();
  // SAFETY: a plain C struct, the fields it needs set below.
  let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
  startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
  // No standard handles of this process's: left unset, a child whose
  // parent's stdio is redirected (a pipe, a file) can end up with those
  // instead of the pseudoconsole's, its output going past the terminal.
  // Null handles under STARTF_USESTDHANDLES make it take the console's (as
  // Windows Terminal starts its ConPTY clients).
  startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
  startup.lpAttributeList = attributes.as_ptr();
  // SAFETY: a plain C struct that CreateProcessW fills.
  let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
  // SAFETY: every pointer names a NUL-terminated buffer that outlives the
  // call; no handle is inherited (the console attribute carries the pty).
  let ok = with_ctrl_c_processed(|| unsafe {
    CreateProcessW(
      program.as_ptr(),
      line.as_mut_ptr(),
      std::ptr::null(),
      std::ptr::null(),
      FALSE,
      // suspended until it is in its job (denext)
      EXTENDED_STARTUPINFO_PRESENT
        | CREATE_UNICODE_ENVIRONMENT
        | CREATE_SUSPENDED,
      environment.as_mut_ptr() as *mut c_void,
      cwd.as_ptr(),
      &startup.StartupInfo,
      &mut info,
    )
  });
  if ok == FALSE {
    let err = io::Error::last_os_error();
    return Err(
      ProcessError::SpawnFailed {
        command: run.argv0.to_string_lossy().into_owned(),
        error: Box::new(ProcessError::Io(err)),
      }
      .into(),
    );
  }
  // SAFETY: CreateProcessW gave this process the handle; owned from here.
  let process =
    Arc::new(unsafe { OwnedHandle::from_raw_handle(info.hProcess as _) });
  let pid = info.dwProcessId;
  // denext: in its job before it runs a single instruction, so nothing it
  // starts can be outside it.
  let job = job_for(&process).map(Arc::new);
  // SAFETY: the primary thread's handle CreateProcessW gave this process.
  let resumed = unsafe { ResumeThread(info.hThread) };
  // SAFETY: as above; not needed past the resume.
  unsafe {
    CloseHandle(info.hThread);
  }
  if resumed == u32::MAX {
    let err = io::Error::last_os_error();
    terminate(&process, job.as_deref());
    return Err(
      ProcessError::SpawnFailed {
        command: run.argv0.to_string_lossy().into_owned(),
        error: Box::new(ProcessError::Io(err)),
      }
      .into(),
    );
  }
  run.verify_after_spawn(|| {
    terminate(&process, job.as_deref());
  })?;

  // SAFETY: both are the overlapped server ends created above, handed over
  // whole.
  let reader =
    unsafe { NamedPipeServer::from_raw_handle(output_ours.into_raw_handle())? };
  // SAFETY: as above.
  let writer = Arc::new(unsafe {
    NamedPipeServer::from_raw_handle(input_ours.into_raw_handle())?
  });
  Ok(Spawned {
    pid,
    pty: Pty {
      console: console.clone(),
      pid,
      process: process.clone(),
    },
    reader: ReadHalf(reader),
    writer: WriteHalf(writer.clone()),
    waiter: Waiter {
      process: process.clone(),
      console: console.clone(),
      waiting: None,
    },
    killer: Killer {
      process,
      job,
      console,
      input: writer,
      sighup_fallback_armed: Cell::new(false),
    },
  })
}

/// A job for the suspended child, allowing explicit breakaway only (see the
/// module's notes), or none where one cannot be made or assigned.
fn job_for(process: &OwnedHandle) -> Option<OwnedHandle> {
  // SAFETY: null security attributes (a handle no child inherits) and a
  // null name (an anonymous job) are valid arguments.
  let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
  if handle.is_null() {
    return None;
  }
  // SAFETY: a new, open job handle nothing else owns.
  let job = unsafe { OwnedHandle::from_raw_handle(handle as _) };
  // SAFETY: the struct holds only integers, so all zeroes is a valid value.
  let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION =
    unsafe { std::mem::zeroed() };
  limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
  // SAFETY: `limits` outlives the call, and the length is its size.
  let set = unsafe {
    SetInformationJobObject(
      job.as_raw_handle() as HANDLE,
      JobObjectExtendedLimitInformation,
      (&raw const limits).cast(),
      std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    )
  };
  if set == FALSE {
    return None;
  }
  // SAFETY: both handles are open. A process already in a job (this one's,
  // when the runtime runs in one) gets a nested job.
  let assigned = unsafe {
    AssignProcessToJobObject(
      job.as_raw_handle() as HANDLE,
      process.as_raw_handle() as HANDLE,
    )
  };
  (assigned != FALSE).then_some(job)
}

/// Ends the child and, through its job, everything it started that has not
/// broken away (exit code 1 for each, as `Deno.kill` on Windows).
fn terminate(process: &OwnedHandle, job: Option<&OwnedHandle>) -> bool {
  if let Some(job) = job {
    // SAFETY: an open job handle this process owns.
    if unsafe { TerminateJobObject(job.as_raw_handle() as HANDLE, 1) } != FALSE
    {
      return true;
    }
  }
  // SAFETY: a process handle this process owns.
  unsafe { TerminateProcess(process.as_raw_handle() as HANDLE, 1) != FALSE }
}

impl Pty {
  pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
    let hpc = self.console.hpc.get();
    if hpc.is_null() {
      return Err(io::Error::new(
        io::ErrorKind::BrokenPipe,
        "the pseudoconsole is closed",
      ));
    }
    // SAFETY: an open pseudoconsole handle.
    hresult(unsafe { (self.console.api.resize)(hpc, coord(cols, rows)) })
  }

  /// The terminal's foreground process, found in the process tree below
  /// the program the terminal started (see `foreground.rs`: Windows has no
  /// foreground process group).
  pub fn foreground(&self) -> Option<Foreground> {
    crate::foreground::foreground_of_tree(
      self.pid,
      self.process.as_raw_handle() as HANDLE,
    )
  }

  /// A ConPTY is not a device with a name.
  pub fn tty_name(&self) -> Option<String> {
    None
  }
}

impl tokio::io::AsyncRead for ReadHalf {
  fn poll_read(
    mut self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
    buf: &mut tokio::io::ReadBuf<'_>,
  ) -> std::task::Poll<io::Result<()>> {
    match std::pin::Pin::new(&mut self.0).poll_read(cx, buf) {
      // the console went away with the child: the terminal's end-of-file
      std::task::Poll::Ready(Err(err))
        if err.kind() == io::ErrorKind::BrokenPipe =>
      {
        std::task::Poll::Ready(Ok(()))
      }
      other => other,
    }
  }
}

impl tokio::io::AsyncWrite for WriteHalf {
  fn poll_write(
    self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
    buf: &[u8],
  ) -> std::task::Poll<io::Result<usize>> {
    loop {
      match self.0.try_write(buf) {
        Ok(n) => return std::task::Poll::Ready(Ok(n)),
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
          std::task::ready!(self.0.poll_write_ready(cx))?;
        }
        Err(err) => return std::task::Poll::Ready(Err(err)),
      }
    }
  }

  fn poll_flush(
    self: std::pin::Pin<&mut Self>,
    _cx: &mut std::task::Context<'_>,
  ) -> std::task::Poll<io::Result<()>> {
    std::task::Poll::Ready(Ok(()))
  }

  fn poll_shutdown(
    self: std::pin::Pin<&mut Self>,
    _cx: &mut std::task::Context<'_>,
  ) -> std::task::Poll<io::Result<()>> {
    // A terminal has no half-close; the pipe closes with the resource.
    std::task::Poll::Ready(Ok(()))
  }
}

/// A registered wait on the process handle, delivered through a oneshot.
struct Waiting {
  rx: oneshot::Receiver<()>,
  wait_object: HANDLE,
  tx: *mut Option<oneshot::Sender<()>>,
}

impl Drop for Waiting {
  fn drop(&mut self) {
    // SAFETY: unregisters the wait and blocks until any running callback has
    // returned, so the box is ours to free afterwards.
    unsafe {
      UnregisterWaitEx(self.wait_object, INVALID_HANDLE_VALUE);
      drop(Box::from_raw(self.tx));
    }
  }
}

unsafe extern "system" fn wait_callback(
  ptr: *mut c_void,
  _timer_fired: BOOLEAN,
) {
  // SAFETY: the box registered with the wait, alive until `Waiting` drops.
  let complete = unsafe { &mut *(ptr as *mut Option<oneshot::Sender<()>>) };
  if let Some(tx) = complete.take() {
    let _ = tx.send(());
  }
}

fn exit_code(process: &OwnedHandle) -> io::Result<Option<u32>> {
  let mut code = 0u32;
  // SAFETY: an open process handle.
  if unsafe { GetExitCodeProcess(process.as_raw_handle() as HANDLE, &mut code) }
    == FALSE
  {
    return Err(io::Error::last_os_error());
  }
  Ok((code != STILL_ACTIVE).then_some(code))
}

impl Waiter {
  pub async fn wait(&mut self) -> io::Result<Exit> {
    let code = loop {
      if let Some(code) = exit_code(&self.process)? {
        break code;
      }
      if self.waiting.is_none() {
        let (tx, rx) = oneshot::channel();
        let tx = Box::into_raw(Box::new(Some(tx)));
        let mut wait_object: HANDLE = std::ptr::null_mut();
        // SAFETY: the thread pool calls `wait_callback` once with the box,
        // which `Waiting` frees after unregistering.
        let rc = unsafe {
          RegisterWaitForSingleObject(
            &mut wait_object,
            self.process.as_raw_handle() as HANDLE,
            Some(wait_callback),
            tx as *mut c_void,
            INFINITE,
            WT_EXECUTEINWAITTHREAD | WT_EXECUTEONLYONCE,
          )
        };
        if rc == FALSE {
          let err = io::Error::last_os_error();
          // SAFETY: never registered, so still ours.
          drop(unsafe { Box::from_raw(tx) });
          return Err(err);
        }
        self.waiting = Some(Waiting {
          rx,
          wait_object,
          tx,
        });
      }
      let waiting = self.waiting.as_mut().expect("set above");
      let _ = (&mut waiting.rx).await;
      self.waiting = None;
    };
    // the child is gone: let conhost flush and close the output pipe
    self.console.close();
    Ok(Exit {
      code: Some(code as i32),
      signal: None,
    })
  }
}

impl Killer {
  /// Delivers a signal to the ConPTY child:
  /// - `0`: liveness check only.
  /// - `SIGINT` (`2`): writes ETX (`\x03` / Ctrl+C) to the ConPTY input pipe
  ///   so the foreground program is interrupted without killing the shell.
  /// - `SIGHUP` (`1`): closes the pseudoconsole (`ClosePseudoConsole`, which
  ///   delivers `CTRL_CLOSE_EVENT` to attached processes) and falls back to
  ///   terminating the process/job after `WINDOWS_SIGHUP_GRACE_MS` if it is
  ///   still running.
  /// - All other signals (`SIGTERM`, `SIGKILL`, etc.): terminate immediately,
  ///   with the exit code `Deno.kill` gives on Windows.
  pub fn kill(&self, signal: i32) -> Result<(), PtyError> {
    if exit_code(&self.process)?.is_some() {
      return Err(
        io::Error::new(io::ErrorKind::NotFound, "No such process").into(),
      );
    }
    match classify_windows_signal(signal) {
      WindowsSignalAction::LivenessCheck => Ok(()),
      WindowsSignalAction::CtrlC => self.send_ctrl_c(),
      WindowsSignalAction::CloseConsoleWithFallback => {
        self.close_console_with_fallback();
        Ok(())
      }
      WindowsSignalAction::Terminate => {
        if !terminate(&self.process, self.job.as_deref()) {
          return Err(io::Error::last_os_error().into());
        }
        Ok(())
      }
    }
  }

  fn send_ctrl_c(&self) -> Result<(), PtyError> {
    const CTRL_C: [u8; 1] = [WINDOWS_CTRL_C_BYTE];
    match self.input.try_write(&CTRL_C) {
      Ok(n) if n > 0 => Ok(()),
      Ok(_) => {
        self.spawn_ctrl_c_write();
        Ok(())
      }
      Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
        self.spawn_ctrl_c_write();
        Ok(())
      }
      Err(err) => Err(err.into()),
    }
  }

  fn spawn_ctrl_c_write(&self) {
    const CTRL_C: [u8; 1] = [WINDOWS_CTRL_C_BYTE];
    let input = self.input.clone();
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
      handle.spawn(async move {
        loop {
          if input.writable().await.is_err() {
            return;
          }
          match input.try_write(&CTRL_C) {
            Ok(0) => continue,
            Ok(_) => return,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(_) => return,
          }
        }
      });
    }
  }

  fn close_console_with_fallback(&self) {
    self.console.close();
    if self.sighup_fallback_armed.replace(true) {
      return;
    }
    let process = self.process.clone();
    let job = self.job.clone();
    std::thread::spawn(move || {
      // Wait up to the grace period for the process to exit cleanly after
      // `ClosePseudoConsole` delivers `CTRL_CLOSE_EVENT`. If the process
      // exits sooner, `WaitForSingleObject` wakes immediately without
      // terminating or holding the handles open.
      // SAFETY: `process` is an open process handle owned by the `Arc`.
      let waited = unsafe {
        WaitForSingleObject(
          process.as_raw_handle() as HANDLE,
          WINDOWS_SIGHUP_GRACE_MS,
        )
      };
      if waited == WAIT_TIMEOUT && matches!(exit_code(&process), Ok(None)) {
        terminate(&process, job.as_deref());
      }
    });
  }

  pub fn kill_on_drop(&self) {
    // best effort: the runtime is ending with the child running
    terminate(&self.process, self.job.as_deref());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  // denext: the pseudoconsole attribute's value is the handle, never the
  // address of a copy of it.
  #[test]
  fn pseudoconsole_attribute_value_is_the_handle() {
    let hpc = 0x1234usize as Hpcon;
    assert_eq!(attribute_value(hpc), hpc);
  }

  #[test]
  fn pipe_names_are_not_predictable() {
    let a = pipe_name();
    let b = pipe_name();
    assert_ne!(a, b);
    // the part after the counter is random, not a function of it
    let random = |name: &str| name.rsplit('_').next().unwrap().to_string();
    assert_eq!(random(&a).len(), 16);
    assert_ne!(random(&a), random(&b));
  }

  #[test]
  fn pipes_admit_their_owner_only() {
    SecurityDescriptor::owner_only().unwrap();
    let (ours, theirs) = overlapped_pipe(true).unwrap();
    drop((ours, theirs));
  }

  #[test]
  fn command_line_refuses_nul() {
    let err = program_and_command_line(
      OsStr::new(r"C:\x\a.exe"),
      OsStr::new(r"C:\x\a.exe"),
      &["a\0b".to_string()],
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
  }

  #[test]
  fn batch_file_arguments_are_escaped_for_cmd() {
    let (program, line) = program_and_command_line(
      OsStr::new(r"C:\x\t.cmd"),
      OsStr::new(r"C:\x\t.cmd"),
      &["a&echo pwned".to_string()],
    )
    .unwrap();
    let program = String::from_utf16_lossy(&program).to_ascii_lowercase();
    assert!(program.ends_with("\\cmd.exe\0"), "{program}");
    let line = String::from_utf16_lossy(&line);
    assert!(line.contains("\"a&echo pwned\""), "{line}");
  }
}
