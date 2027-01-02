// Copyright 2026 the Denext authors. MIT license.

use std::borrow::Cow;
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;

use deno_core::OpState;
use deno_core::op2;
use deno_fs::FileSystemRc;
use deno_io::fs::FsStat;
use deno_path_util::normalize_path;
use deno_permissions::OpenAccessKind;
use deno_permissions::PermissionCheckError;
use deno_permissions::PermissionsContainer;

use crate::OsError;
use crate::ProcessEnvGuard;
use crate::check_env_with_maybe_exit;

const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

fn validate_no_nul(label: &str, value: &str) -> Result<(), OsError> {
  if value.contains('\0') {
    return Err(OsError::InvalidWhichInput(format!(
      "{label} must not contain NUL bytes"
    )));
  }
  Ok(())
}

fn validate_inputs(
  command: &str,
  path: Option<&str>,
  cwd: Option<&str>,
  path_ext: Option<&str>,
) -> Result<(), OsError> {
  validate_no_nul("command", command)?;
  if let Some(p) = path {
    validate_no_nul("options.path", p)?;
  }
  if let Some(c) = cwd {
    validate_no_nul("options.cwd", c)?;
  }
  if let Some(pe) = path_ext {
    validate_no_nul("options.pathExt", pe)?;
  }
  Ok(())
}

fn has_path_separator(command: &str, windows: bool) -> bool {
  if windows {
    command.contains('/')
      || command.contains('\\')
      || (command.len() >= 2
        && command.as_bytes()[0].is_ascii_alphabetic()
        && command.as_bytes()[1] == b':')
  } else {
    command.contains('/')
  }
}

fn is_absolute_for_platform(path: &str, windows: bool) -> bool {
  if windows {
    path.starts_with('/')
      || path.starts_with('\\')
      || (path.len() >= 3
        && path.as_bytes()[0].is_ascii_alphabetic()
        && path.as_bytes()[1] == b':'
        && (path.as_bytes()[2] == b'\\' || path.as_bytes()[2] == b'/'))
  } else {
    path.starts_with('/')
  }
}

fn parse_path_ext(raw: &str) -> Vec<String> {
  raw
    .split(';')
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(|s| {
      if s.starts_with('.') {
        s.to_string()
      } else {
        format!(".{s}")
      }
    })
    .collect()
}

fn ends_with_path_ext(name: &str, path_exts: &[String]) -> bool {
  path_exts.iter().any(|ext| {
    name.len() >= ext.len()
      && name
        .as_bytes()
        .get(name.len() - ext.len()..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(ext.as_bytes()))
  })
}

fn expand_candidates_for_base(
  base: PathBuf,
  command: &str,
  windows: bool,
  path_exts: &[String],
) -> Vec<PathBuf> {
  if !windows || path_exts.is_empty() {
    return vec![base];
  }
  if ends_with_path_ext(command, path_exts) {
    return vec![base];
  }
  let mut out = Vec::with_capacity(path_exts.len());
  for ext in path_exts {
    let mut os = base.as_os_str().to_os_string();
    os.push(ext);
    out.push(PathBuf::from(os));
  }
  out
}

fn split_path_entries(path_val: &OsString, windows: bool) -> Vec<PathBuf> {
  if windows == cfg!(windows) {
    std::env::split_paths(path_val).collect()
  } else if windows {
    path_val
      .to_string_lossy()
      .split(';')
      .map(|part| part.trim_matches('"'))
      .map(PathBuf::from)
      .collect()
  } else {
    path_val
      .to_string_lossy()
      .split(':')
      .map(PathBuf::from)
      .collect()
  }
}

fn resolve_cwd(
  fs: &FileSystemRc,
  cwd_opt: Option<&str>,
) -> Result<PathBuf, OsError> {
  match cwd_opt {
    Some(c) if !c.is_empty() => {
      let p = PathBuf::from(c);
      if p.is_absolute() {
        Ok(normalize_path(Cow::Owned(p)).into_owned())
      } else {
        let base = fs.cwd().map_err(|e| OsError::Io(e.into_io_error()))?;
        Ok(normalize_path(Cow::Owned(base.join(p))).into_owned())
      }
    }
    _ => {
      let base = fs.cwd().map_err(|e| OsError::Io(e.into_io_error()))?;
      Ok(normalize_path(Cow::Owned(base)).into_owned())
    }
  }
}

fn build_candidates(
  command: &str,
  path_val: Option<&OsString>,
  path_exts: &[String],
  windows: bool,
  mut get_cwd: impl FnMut() -> Result<PathBuf, OsError>,
) -> Result<Vec<PathBuf>, OsError> {
  if command.is_empty() {
    return Ok(Vec::new());
  }

  let mut cached_cwd: Option<PathBuf> = None;
  let mut resolve_cwd_cached =
    |cache: &mut Option<PathBuf>| -> Result<PathBuf, OsError> {
      if let Some(dir) = cache.as_ref() {
        return Ok(dir.clone());
      }
      let dir = get_cwd()?;
      *cache = Some(dir.clone());
      Ok(dir)
    };

  if has_path_separator(command, windows) {
    let base = if is_absolute_for_platform(command, windows) {
      normalize_path(Cow::Borrowed(Path::new(command))).into_owned()
    } else {
      let base_cwd = resolve_cwd_cached(&mut cached_cwd)?;
      normalize_path(Cow::Owned(base_cwd.join(command))).into_owned()
    };
    return Ok(expand_candidates_for_base(
      base, command, windows, path_exts,
    ));
  }

  let Some(path_val) = path_val else {
    return Ok(Vec::new());
  };
  if path_val.is_empty() {
    return Ok(Vec::new());
  }

  let mut candidates = Vec::new();
  for entry in split_path_entries(path_val, windows) {
    let dir = if entry.as_os_str().is_empty() {
      if windows {
        continue;
      }
      resolve_cwd_cached(&mut cached_cwd)?
    } else if is_absolute_for_platform(&entry.to_string_lossy(), windows) {
      entry
    } else {
      resolve_cwd_cached(&mut cached_cwd)?.join(entry)
    };
    let base = normalize_path(Cow::Owned(dir.join(command))).into_owned();
    candidates.extend(expand_candidates_for_base(
      base, command, windows, path_exts,
    ));
  }
  Ok(candidates)
}

#[cfg(unix)]
fn is_executable_stat(path: &Path, stat: &FsStat) -> bool {
  if !stat.is_file || (stat.mode & 0o111) == 0 {
    return false;
  }
  use std::os::unix::ffi::OsStrExt;
  let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
    return false;
  };
  // SAFETY: `c_path` is a valid NUL-terminated path string.
  unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(not(unix))]
fn is_executable_stat(_path: &Path, stat: &FsStat) -> bool {
  stat.is_file
}

fn collect_candidates_from_state(
  state: &mut OpState,
  command: &str,
  path_opt: Option<&str>,
  cwd_opt: Option<&str>,
  path_ext_opt: Option<&str>,
) -> Result<Vec<PathBuf>, OsError> {
  validate_inputs(command, path_opt, cwd_opt, path_ext_opt)?;
  if command.is_empty() {
    return Ok(Vec::new());
  }

  let windows = cfg!(windows);

  let path_exts: Vec<String> = if windows {
    if let Some(ext_override) = path_ext_opt {
      parse_path_ext(ext_override)
    } else if check_env_with_maybe_exit(state, "PATHEXT")?.is_break() {
      parse_path_ext(DEFAULT_PATHEXT)
    } else {
      let raw = ProcessEnvGuard::lock()
        .var_os("PATHEXT")
        .and_then(|v| v.into_string().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_PATHEXT.to_string());
      parse_path_ext(&raw)
    }
  } else {
    Vec::new()
  };

  let path_val: Option<OsString> = if has_path_separator(command, windows) {
    None
  } else if let Some(custom_path) = path_opt {
    Some(OsString::from(custom_path))
  } else {
    if check_env_with_maybe_exit(state, "PATH")?.is_break() {
      return Ok(Vec::new());
    }
    ProcessEnvGuard::lock().var_os("PATH")
  };

  let fs = state.borrow::<FileSystemRc>().clone();
  build_candidates(command, path_val.as_ref(), &path_exts, windows, || {
    resolve_cwd(&fs, cwd_opt)
  })
}

fn path_to_string(path: PathBuf) -> Result<String, OsError> {
  path
    .into_os_string()
    .into_string()
    .map_err(OsError::InvalidUtf8)
}

#[op2(stack_trace)]
#[string]
pub fn op_which_sync(
  state: &mut OpState,
  #[string] command: &str,
  #[string] path: Option<String>,
  #[string] cwd: Option<String>,
  #[string] path_ext: Option<String>,
) -> Result<Option<String>, OsError> {
  let candidates = collect_candidates_from_state(
    state,
    command,
    path.as_deref(),
    cwd.as_deref(),
    path_ext.as_deref(),
  )?;
  if candidates.is_empty() {
    return Ok(None);
  }

  let fs = state.borrow::<FileSystemRc>().clone();
  for candidate in candidates {
    let checked = match state.borrow_mut::<PermissionsContainer>().check_open(
      Cow::Borrowed(&candidate),
      OpenAccessKind::Read,
      Some("Deno.whichSync()"),
    ) {
      Ok(checked) => checked,
      Err(PermissionCheckError::Io(e))
        if e.kind() == std::io::ErrorKind::NotFound =>
      {
        continue;
      }
      Err(err) => return Err(OsError::Permission(err)),
    };
    if let Ok(stat) = fs.stat_sync(&checked)
      && is_executable_stat(&checked, &stat)
    {
      return Ok(Some(path_to_string(candidate)?));
    }
  }
  Ok(None)
}

#[op2(stack_trace)]
#[string]
pub async fn op_which_async(
  state: Rc<RefCell<OpState>>,
  #[string] command: String,
  #[string] path: Option<String>,
  #[string] cwd: Option<String>,
  #[string] path_ext: Option<String>,
) -> Result<Option<String>, OsError> {
  let (candidates, fs) = {
    let mut state = state.borrow_mut();
    let candidates = collect_candidates_from_state(
      &mut state,
      &command,
      path.as_deref(),
      cwd.as_deref(),
      path_ext.as_deref(),
    )?;
    let fs = state.borrow::<FileSystemRc>().clone();
    (candidates, fs)
  };

  for candidate in candidates {
    let checked = {
      let mut state = state.borrow_mut();
      match state.borrow_mut::<PermissionsContainer>().check_open(
        Cow::Borrowed(&candidate),
        OpenAccessKind::Read,
        Some("Deno.which()"),
      ) {
        Ok(checked) => checked.as_owned(),
        Err(PermissionCheckError::Io(e))
          if e.kind() == std::io::ErrorKind::NotFound =>
        {
          continue;
        }
        Err(err) => return Err(OsError::Permission(err)),
      }
    };
    if let Ok(stat) = fs.stat_async(checked.clone()).await
      && is_executable_stat(&checked, &stat)
    {
      return Ok(Some(path_to_string(candidate)?));
    }
  }
  Ok(None)
}

#[cfg(test)]
mod tests {
  use std::ffi::OsString;
  use std::path::PathBuf;

  use super::*;

  #[test]
  fn rejects_nul_bytes_in_inputs() {
    assert!(validate_inputs("sh\0", None, None, None).is_err());
    assert!(validate_inputs("sh", Some("/usr/bin\0"), None, None).is_err());
    assert!(validate_inputs("sh", None, Some("/tmp\0"), None).is_err());
    assert!(validate_inputs("sh", None, None, Some(".EXE\0")).is_err());
    assert!(validate_inputs("", Some("/usr/bin\0"), None, None).is_err());
    assert!(
      validate_inputs("sh", Some("/usr/bin"), Some("/tmp"), Some(".EXE"))
        .is_ok()
    );
  }

  #[test]
  fn path_separator_detection_unix_and_windows() {
    assert!(!has_path_separator("deno", false));
    assert!(has_path_separator("./deno", false));
    assert!(has_path_separator("/usr/bin/deno", false));
    assert!(!has_path_separator("foo\\bar", false));

    assert!(!has_path_separator("deno", true));
    assert!(has_path_separator(".\\deno", true));
    assert!(has_path_separator("./deno", true));
    assert!(has_path_separator("C:deno.exe", true));
    assert!(has_path_separator("C:\\bin\\deno.exe", true));
  }

  #[test]
  fn parse_and_expand_pathext() {
    let exts = parse_path_ext(".COM; .EXE ;BAT;;.CMD");
    assert_eq!(exts, vec![".COM", ".EXE", ".BAT", ".CMD"]);

    // Command without PATHEXT extension expands in PATHEXT order.
    let expanded = expand_candidates_for_base(
      PathBuf::from("C:\\bin\\tool"),
      "tool",
      true,
      &exts,
    );
    assert_eq!(
      expanded,
      vec![
        PathBuf::from("C:\\bin\\tool.COM"),
        PathBuf::from("C:\\bin\\tool.EXE"),
        PathBuf::from("C:\\bin\\tool.BAT"),
        PathBuf::from("C:\\bin\\tool.CMD"),
      ]
    );

    // Command already ending with a PATHEXT extension (case-insensitive) stays as-is.
    let exact = expand_candidates_for_base(
      PathBuf::from("C:\\bin\\tool.exe"),
      "tool.exe",
      true,
      &exts,
    );
    assert_eq!(exact, vec![PathBuf::from("C:\\bin\\tool.exe")]);

    // Command with a non-PATHEXT dot still appends PATHEXT.
    let dotted = expand_candidates_for_base(
      PathBuf::from("C:\\bin\\my.tool"),
      "my.tool",
      true,
      &exts,
    );
    assert_eq!(dotted.len(), 4);
    assert_eq!(dotted[1], PathBuf::from("C:\\bin\\my.tool.EXE"));
  }

  #[test]
  fn build_candidates_unix_path_and_separators() {
    let path_val = OsString::from("/first/bin:rel/bin::/last/bin");
    let candidates =
      build_candidates("mycmd", Some(&path_val), &[], false, || {
        Ok(PathBuf::from("/work"))
      })
      .unwrap();
    assert_eq!(
      candidates,
      vec![
        PathBuf::from("/first/bin/mycmd"),
        PathBuf::from("/work/rel/bin/mycmd"),
        PathBuf::from("/work/mycmd"),
        PathBuf::from("/last/bin/mycmd"),
      ]
    );

    // Relative command with separator ignores PATH and resolves against cwd.
    let direct = build_candidates(
      "./sub/../bin/mycmd",
      Some(&path_val),
      &[],
      false,
      || Ok(PathBuf::from("/work")),
    )
    .unwrap();
    assert_eq!(direct, vec![PathBuf::from("/work/bin/mycmd")]);

    // Absolute command does not even consult cwd.
    let abs = build_candidates(
      "/usr/local/bin/mycmd",
      Some(&path_val),
      &[],
      false,
      || panic!("cwd should not be requested for absolute command"),
    )
    .unwrap();
    assert_eq!(abs, vec![PathBuf::from("/usr/local/bin/mycmd")]);

    // Empty command returns no candidates.
    assert!(
      build_candidates("", Some(&path_val), &[], false, || {
        Ok(PathBuf::from("/work"))
      })
      .unwrap()
      .is_empty()
    );
  }

  #[test]
  fn build_candidates_windows_skips_empty_path_entries() {
    let exts = parse_path_ext(".EXE;.CMD");
    let path_val = OsString::from("C:\\bin;;\"C:\\Program Files\\Tool\"");
    let candidates =
      build_candidates("mycmd", Some(&path_val), &exts, true, || {
        Ok(PathBuf::from("C:\\work"))
      })
      .unwrap();
    assert_eq!(
      candidates,
      vec![
        PathBuf::from("C:\\bin").join("mycmd.EXE"),
        PathBuf::from("C:\\bin").join("mycmd.CMD"),
        PathBuf::from("C:\\Program Files\\Tool").join("mycmd.EXE"),
        PathBuf::from("C:\\Program Files\\Tool").join("mycmd.CMD"),
      ]
    );
  }

  #[cfg(unix)]
  #[test]
  fn unix_executable_stat_checks_file_and_mode() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let exec_path = dir.path().join("run_me");
    let non_exec_path = dir.path().join("readme.txt");
    let sub_dir = dir.path().join("subdir");

    #[allow(clippy::disallowed_methods, reason = "unit test fixture setup")]
    {
      std::fs::write(&exec_path, "#!/bin/sh\n").unwrap();
      std::fs::set_permissions(
        &exec_path,
        std::fs::Permissions::from_mode(0o755),
      )
      .unwrap();
      std::fs::write(&non_exec_path, "plain text").unwrap();
      std::fs::set_permissions(
        &non_exec_path,
        std::fs::Permissions::from_mode(0o644),
      )
      .unwrap();
      std::fs::create_dir(&sub_dir).unwrap();
    }

    let make_stat = |is_file: bool, mode: u32| FsStat {
      is_file,
      is_directory: !is_file,
      is_symlink: false,
      size: 0,
      mtime: None,
      atime: None,
      birthtime: None,
      ctime: None,
      mtime_sub_ms_ns: 0,
      atime_sub_ms_ns: 0,
      birthtime_sub_ms_ns: 0,
      ctime_sub_ms_ns: 0,
      dev: 0,
      ino: None,
      mode,
      nlink: None,
      uid: 0,
      gid: 0,
      rdev: 0,
      blksize: 0,
      blocks: None,
      is_block_device: false,
      is_char_device: false,
      is_fifo: false,
      is_socket: false,
    };

    assert!(is_executable_stat(&exec_path, &make_stat(true, 0o100755)));
    assert!(!is_executable_stat(
      &non_exec_path,
      &make_stat(true, 0o100644)
    ));
    assert!(!is_executable_stat(&sub_dir, &make_stat(false, 0o040755)));
  }
}
