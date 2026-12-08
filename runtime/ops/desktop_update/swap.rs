// Copyright 2026 the Denext authors. MIT license.

//! Swapping the install for the staged app, rolling back, and the state that
//! makes both survive a crash.
//!
//! A running app cannot replace itself, so the swap runs in a HELPER: the
//! app's own executable started as `<exe> run denext-update-helper <mode>
//! <pid>` (handled by the runtime before anything else starts; `run <arg>` is
//! also the laufey hosts' headless form, so no window or Dock icon appears).
//! It takes no paths: it finds the install from its own location and reads
//! the state file next to it.
//!
//! **The state file** (`.<name>.denext-update.json`, next to the install)
//! moves through `staged` → `swapping` → `swapped` → `idle` (confirmed), or
//! → `rollingBack` → `idle` (the version added to `rejectedVersions`). It is
//! written atomically (a temporary file renamed over it) BEFORE each step, so
//! whatever was interrupted is visible to the next process. It also keeps
//! what outlives one update: the rejected versions and the highest manifest
//! `sequence` accepted. The state file, the helper log and the helper lock
//! are opened without following a symlink and only when this user owns them
//! ([`open_private`]).
//!
//! **The swap.** macOS and Linux exchange the staged directory (or AppImage
//! file) with the install in ONE atomic rename (`renamex_np(RENAME_SWAP)` /
//! `renameat2(RENAME_EXCHANGE)`), then move the previous app to `<name>.old`:
//! there is no moment without an app at the install path. Where the file
//! system cannot exchange (`EINVAL` / `ENOTSUP` / `ENOSYS`: FAT, exFAT, some
//! network file systems), a single-file AppImage is kept at `.old` first (a
//! hard link to the install, or a copy synced to disk where links fail) and
//! the staged file is then renamed over the install, which replaces it
//! atomically: the install path names an app throughout, and an interruption
//! leaves the previous app installed. A directory there, and every install
//! on Windows, which has no directory exchange, takes two renames: install →
//! `.old`, staged → install. A failed second rename
//! is undone (retried, and checked); a swap that cannot be undone in place
//! is left `swapping` and recovered at once by the helper ([`rollback`]), as
//! the next launch's watchdog would. The rollback exchanges `.old` back the
//! same way. What remains is a hard crash (power loss) BETWEEN the two
//! renames of the fallback: the install path is then empty and `.old` holds
//! the previous app, with the state `swapping` recording it for the next
//! helper run. Windows retries a sharing violation (an antivirus scan) for a
//! few seconds. The helper's working directory is the install's parent,
//! never inside it.
//!
//! **Confirm or roll back.** The new app is relaunched with
//! `--denext-updated-from=<version>`. Its first launch is its trial
//! (`launches` 0 → 1); [`confirm`] marks it good and deletes `.old`. If a
//! launch starts while the update is still unconfirmed from an earlier
//! launch (it crashed, hung, or never confirmed), the runtime spawns the
//! helper in `rollback` mode and exits; the helper checks `.old` as the apply
//! checked the staged app (it sits where anything running as the user can
//! write, named by a state file it can write too), puts it back, records the
//! version as `rejected` (it is never offered again), and relaunches the
//! previous app with `--denext-update-rolled-back=<version>`. An interrupted
//! swap or rollback is recovered the same way. A `.old` that fails the check
//! is left where it is and the installed app keeps running
//! ([`rollback_verified`]).
//!
//! **What is touched.** Only paths proven to be copies of this app's install
//! ([`super::layout::is_install_copy`]: the packager's marker) are swapped or
//! deleted as the install, `.old` or a failed install; anything else at those
//! names is left alone and the step is refused. The staged app is held
//! through its private staging directory ([`super::staging`]) from the
//! helper's check to the rename: its digest ([`tree_digest`]) is taken
//! through that directory before the OS re-check, must equal the one
//! recorded when it was staged, and is taken again right before the swap,
//! which renames from the held directory ([`apply_swap_verified`]). So a
//! staged app changed, or a staging directory replaced, after verification
//! is never swapped in.

#![allow(
  clippy::disallowed_methods,
  reason = "the updater swaps the app install, outside any user permission \
            sandbox, by design"
)]

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use serde::Deserialize;
use serde::Serialize;

use super::error::UpdateError;
use super::error::UpdateErrorCode as Code;
use super::error::err;
use super::layout::InstallKind;
use super::layout::InstallLayout;
use super::layout::is_install_copy;
use super::treecheck::FileSink;
use super::treecheck::TreeEntry;

/// The helper's argv marker: `<exe> run denext-update-helper <mode> <pid>`.
pub const HELPER_ARG: &str = "denext-update-helper";
/// Passed to the relaunched new app.
pub const UPDATED_FROM_ARG: &str = "--denext-updated-from=";
/// Passed to the relaunched previous app after a rollback.
pub const ROLLED_BACK_ARG: &str = "--denext-update-rolled-back=";
/// How long the helper waits for the app to exit.
pub const HELPER_WAIT: Duration = Duration::from_secs(300);
/// The watchdog stops spawning recovery helpers after this many attempts.
pub const MAX_HELPER_ATTEMPTS: u32 = 3;
/// How long a launch that finds the unconfirmed trial still running waits
/// for it to end (or to confirm) before taking itself for a second instance.
/// A trial that ended without confirming may still be shutting its web
/// engine down (CEF on Windows takes seconds, past the point where it gave
/// up the single-instance lock): a launch made then started the unconfirmed
/// version as a plain instance instead of rolling it back.
pub const TRIAL_EXIT_WAIT: Duration = Duration::from_secs(20);
/// Windows and Linux: how long the helper then waits for the app's other
/// processes (a CEF subprocess outliving its browser process, an earlier
/// launch) to leave the install.
#[cfg(any(windows, target_os = "linux"))]
pub const HELPER_WAIT_INSTALL_PROCESSES: Duration = Duration::from_secs(60);

/// How long a startup cleanup waits for processes still running from the
/// failed install (the rollback helper that relaunched the app, exiting).
#[cfg(windows)]
const HELPER_EXIT_GRACE: Duration = Duration::from_secs(5);
const STATE_SCHEMA: u32 = 1;

/// Where an update is.
#[derive(
  Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
  /// Nothing pending.
  #[default]
  Idle,
  /// Verified and extracted next to the install; waiting for apply.
  Staged,
  /// The helper is swapping (interrupted if seen at startup).
  Swapping,
  /// Swapped; the new version is on trial until confirmed.
  Swapped,
  /// The helper is rolling back (interrupted if seen at startup).
  RollingBack,
}

/// The state file.
///
/// Read by more than one version of the app: the version that staged an
/// update, the new version on trial and, after a rollback, the old one
/// again. A field one of them doesn't know is ignored and one it lacks takes
/// its default, so a version that added a field never makes the state
/// unreadable to another (which lost the rollback's `rejected` version and
/// re-offered the update that had just failed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateState {
  pub schema: u32,
  pub phase: Phase,
  /// The install this state belongs to (refused if it differs).
  pub install: String,
  /// The version being replaced.
  pub from: Option<String>,
  /// The version being installed.
  pub to: Option<String>,
  /// The staged app's name inside the extraction directory.
  pub entry: Option<String>,
  /// Unix `dev:ino` of the install before the swap (tells an interrupted
  /// atomic exchange apart from one that never happened).
  pub install_id: Option<String>,
  /// Launches of the swapped-in version so far (its trial is launch 1).
  pub launches: u32,
  /// The trial launch's process: while it runs, another launch (a second
  /// instance) is not a sign that the trial failed.
  pub trial_pid: Option<u32>,
  /// When that process started (an OS-specific token, see
  /// [`process_start_token`]), so a later process that reuses the trial's
  /// PID is not taken for the trial still running.
  pub trial_started: Option<u64>,
  /// Recovery helpers the watchdog started for the current phase.
  pub helper_attempts: u32,
  /// The last version rolled back after failing to start. Kept for the
  /// runtimes that read only this field (an app rolled back to an older
  /// version may run one); [`Self::rejected_versions`] is the whole set.
  pub rejected: Option<String>,
  /// Every version rolled back after failing to start and newer than the
  /// confirmed version, oldest first, at most [`MAX_REJECTED`]. A single
  /// `rejected` forgot the earlier failures as soon as a second version
  /// failed, and re-offered them.
  pub rejected_versions: Vec<String>,
  /// The highest manifest `sequence` accepted for this install (see
  /// `manifest.rs`): a lower one is a replayed manifest.
  pub manifest_sequence: Option<u64>,
  /// The arguments to relaunch the app with.
  pub relaunch_args: Vec<String>,
  /// [`tree_digest`] of the staged app, recorded when it was verified and
  /// staged; the helper re-checks it before swapping.
  pub staged_digest: Option<String>,
  /// The app process that asked for the swap (`applyAndRelaunch`). The apply
  /// helper only swaps for this process, and stands down when it is cleared
  /// (the app's quit was refused, so the request was withdrawn).
  pub apply_pid: Option<u32>,
  /// `.old` / staging still need deleting.
  pub cleanup: bool,
  /// Why the last step failed, if it did.
  pub last_error: Option<String>,
  /// Fields a newer version wrote that this one does not know: written back
  /// as they were, so going through an older version does not drop them.
  #[serde(flatten)]
  pub other: serde_json::Map<String, serde_json::Value>,
}

/// The most rejected versions kept (the oldest are dropped first).
pub const MAX_REJECTED: usize = 32;

impl UpdateState {
  pub fn new(layout: &InstallLayout) -> Self {
    Self {
      schema: STATE_SCHEMA,
      install: layout.install.to_string_lossy().into_owned(),
      ..Default::default()
    }
  }

  /// A fresh state that keeps what outlives one update from `previous`: the
  /// rejected versions, the manifest sequence and unknown fields.
  pub fn carried_from(
    layout: &InstallLayout,
    previous: Option<UpdateState>,
  ) -> Self {
    let mut state = Self::new(layout);
    if let Some(p) = previous {
      state.rejected = p.rejected;
      state.rejected_versions = p.rejected_versions;
      state.manifest_sequence = p.manifest_sequence;
      state.other = p.other;
    }
    state
  }

  /// Every rejected version: [`Self::rejected_versions`] plus a `rejected`
  /// written by a runtime that knew only that field (the migration).
  pub fn all_rejected(&self) -> Vec<String> {
    let mut all = self.rejected_versions.clone();
    if let Some(r) = &self.rejected
      && !all.contains(r)
    {
      all.push(r.clone());
    }
    all
  }

  /// Add `version` to the rejected set (bounded) and make it `rejected`.
  pub fn reject(&mut self, version: &str) {
    let mut all = self.all_rejected();
    all.retain(|v| v != version);
    all.push(version.to_string());
    let excess = all.len().saturating_sub(MAX_REJECTED);
    all.drain(..excess);
    self.rejected_versions = all;
    self.rejected = Some(version.to_string());
  }

  /// `confirmed` runs and is good: forget the rejected versions it makes
  /// moot (no newer than it: the downgrade guard refuses them anyway). A
  /// rejected version NEWER than it stays rejected. Unparseable entries are
  /// dropped; an unparseable `confirmed` keeps the set as it is.
  pub fn forget_rejected_up_to(&mut self, confirmed: &str) {
    use super::manifest::compare_versions;
    use super::manifest::parse_version;
    let Ok(confirmed) = parse_version(confirmed, "confirmed") else {
      return;
    };
    let kept: Vec<String> = self
      .all_rejected()
      .into_iter()
      .filter(|v| {
        parse_version(v, "rejected").is_ok_and(|v| {
          compare_versions(&v, &confirmed) == std::cmp::Ordering::Greater
        })
      })
      .collect();
    self.rejected = kept.last().cloned();
    self.rejected_versions = kept;
  }

  /// Raise the manifest sequence high-water mark to `sequence`; `true` when
  /// it changed.
  pub fn record_sequence(&mut self, sequence: Option<u64>) -> bool {
    match sequence {
      Some(s) if self.manifest_sequence.is_none_or(|c| s > c) => {
        self.manifest_sequence = Some(s);
        true
      }
      _ => false,
    }
  }

  /// The staged app's path, when one is named.
  pub fn staged_path(&self, layout: &InstallLayout) -> Option<PathBuf> {
    let entry = self.entry.as_deref()?;
    // The entry is a single plain name (it came from the safe extractor).
    if entry.is_empty()
      || entry.contains(['/', '\\', ':', '\0'])
      || entry == "."
      || entry == ".."
    {
      return None;
    }
    Some(layout.extract_dir().join(entry))
  }
}

/// Read the state for `layout` (`None`: no state, unreadable, or another
/// install's).
pub fn read_state(layout: &InstallLayout) -> Option<UpdateState> {
  use std::io::Read;
  let mut bytes = Vec::new();
  open_private(&layout.state_path(), std::fs::OpenOptions::new().read(true))
    .ok()?
    .read_to_end(&mut bytes)
    .ok()?;
  let state: UpdateState = serde_json::from_slice(&bytes).ok()?;
  (state.schema == STATE_SCHEMA
    && Path::new(&state.install) == layout.install.as_path())
  .then_some(state)
}

/// Write the state atomically (temporary file + rename, synced).
pub fn write_state(
  layout: &InstallLayout,
  state: &UpdateState,
) -> Result<(), UpdateError> {
  let path = layout.state_path();
  let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
  let bytes = serde_json::to_vec_pretty(state)
    .map_err(|e| UpdateError::io("state", e))?;
  let write = || -> std::io::Result<()> {
    // A temporary file of this name is a leftover of a crashed write by an
    // earlier process with this PID (or planted): never written through.
    let _ = std::fs::remove_file(&tmp);
    let mut f = open_private(
      &tmp,
      std::fs::OpenOptions::new().write(true).create_new(true),
    )?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    drop(f);
    rename_retry(&tmp, &path)
  };
  write().map_err(|e| {
    let _ = std::fs::remove_file(&tmp);
    UpdateError::io(path.display(), e)
  })
}

/// Persist the manifest `sequence` a verified manifest carried as the
/// install's high-water mark (a no-op when it is not higher).
pub fn record_manifest_sequence(
  layout: &InstallLayout,
  sequence: Option<u64>,
) -> Result<(), UpdateError> {
  if sequence.is_none() {
    return Ok(());
  }
  let mut state =
    read_state(layout).unwrap_or_else(|| UpdateState::new(layout));
  if state.record_sequence(sequence) {
    write_state(layout, &state)?;
  }
  Ok(())
}

/// Open one of the updater's own files next to the install (the state, its
/// temporary copy, the helper log, the helper lock) without following a
/// symlink at its name, and only when it is a regular file this user owns.
/// The install's parent may be writable by others (a shared `/opt`, a
/// group-writable folder): another user must not be able to point the
/// updater's writes at a file of their choosing through a symlink, nor feed
/// it a state file (which names what to swap and roll back) of their own.
/// Unix: `O_NOFOLLOW` and the owner checked against the effective uid on the
/// opened file (no race with the check). Windows: the reparse point itself
/// is opened (`FILE_FLAG_OPEN_REPARSE_POINT`) and refused; ownership is left
/// to the install directory's ACL.
pub fn open_private(
  path: &Path,
  opts: &mut std::fs::OpenOptions,
) -> std::io::Result<std::fs::File> {
  let refuse = |why: &str| {
    std::io::Error::new(
      std::io::ErrorKind::PermissionDenied,
      format!("{}: {why}", path.display()),
    )
  };
  #[cfg(unix)]
  {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::OpenOptionsExt;
    let f = opts.custom_flags(libc::O_NOFOLLOW).open(path)?;
    let meta = f.metadata()?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if !meta.is_file() {
      return Err(refuse("not a regular file"));
    }
    if meta.uid() != me {
      return Err(refuse("owned by another user"));
    }
    Ok(f)
  }
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_FLAG_OPEN_REPARSE_POINT`.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let f = opts.custom_flags(OPEN_REPARSE_POINT).open(path)?;
    let meta = f.metadata()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
      return Err(refuse("not a regular file"));
    }
    Ok(f)
  }
  #[cfg(not(any(unix, windows)))]
  {
    let _ = refuse;
    opts.open(path)
  }
}

fn exists(path: &Path) -> bool {
  std::fs::symlink_metadata(path).is_ok()
}

/// `dev:ino` of `path` (Unix), else `None`.
pub fn file_id(path: &Path) -> Option<String> {
  #[cfg(unix)]
  {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path).ok()?;
    Some(format!("{}:{}", m.dev(), m.ino()))
  }
  #[cfg(not(unix))]
  {
    let _ = path;
    None
  }
}

/// Atomically exchange `a` and `b` (both must exist). `Ok(false)` when the
/// OS or file system cannot (then nothing changed).
pub fn exchange(a: &Path, b: &Path) -> std::io::Result<bool> {
  #[cfg(any(target_os = "macos", target_os = "linux"))]
  {
    use std::os::unix::ffi::OsStrExt;
    let ca = std::ffi::CString::new(a.as_os_str().as_bytes())?;
    let cb = std::ffi::CString::new(b.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    // SAFETY: valid NUL-terminated paths.
    let rc =
      unsafe { libc::renamex_np(ca.as_ptr(), cb.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(target_os = "linux")]
    // SAFETY: valid NUL-terminated paths; renameat2's documented signature.
    let rc = unsafe {
      libc::syscall(
        libc::SYS_renameat2,
        libc::AT_FDCWD,
        ca.as_ptr(),
        libc::AT_FDCWD,
        cb.as_ptr(),
        libc::RENAME_EXCHANGE,
      ) as libc::c_int
    };
    exchange_result(rc)
  }
  #[cfg(not(any(target_os = "macos", target_os = "linux")))]
  {
    let _ = (a, b);
    Ok(false)
  }
}

/// An exchange call's return code as [`exchange`]'s result: `Ok(false)` for
/// the errors that mean the OS or file system cannot exchange.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn exchange_result(rc: libc::c_int) -> std::io::Result<bool> {
  if rc == 0 {
    return Ok(true);
  }
  let e = std::io::Error::last_os_error();
  match e.raw_os_error() {
    Some(libc::ENOTSUP) | Some(libc::EINVAL) | Some(libc::ENOSYS) => Ok(false),
    #[allow(unreachable_patterns, reason = "EOPNOTSUPP == ENOTSUP on Linux")]
    Some(libc::EOPNOTSUPP) => Ok(false),
    _ => Err(e),
  }
}

/// `rename`, retried on Windows while something (an antivirus scan, a
/// just-exited process) briefly holds the path.
pub fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    match std::fs::rename(from, to) {
      Ok(()) => return Ok(()),
      Err(e) if cfg!(windows) && Instant::now() < deadline => {
        // ERROR_ACCESS_DENIED (5) / ERROR_SHARING_VIOLATION (32).
        if matches!(e.raw_os_error(), Some(5) | Some(32)) {
          std::thread::sleep(Duration::from_millis(200));
          continue;
        }
        return Err(e);
      }
      Err(e) => return Err(e),
    }
  }
}

/// A digest of the tree at `root` (a directory or a single file): SHA-256
/// over every entry's relative path, kind, and for a file its size and
/// SHA-256, for a symlink its target, in a fixed (sorted) order. Two trees
/// have the same digest only if they have the same entries and contents.
pub fn tree_digest(root: &Path) -> std::io::Result<String> {
  tree_listing(root).map(|(digest, _)| digest)
}

/// [`tree_digest`] and, from the same reads, every file and symlink of the
/// tree ([`TreeEntry`]: the Windows tree manifest check compares it).
pub fn tree_listing(root: &Path) -> std::io::Result<(String, Vec<TreeEntry>)> {
  use sha2::Digest;
  fn walk(
    dir: &Path,
    rel: &str,
    out: &mut sha2::Sha256,
    files: &mut Vec<TreeEntry>,
  ) -> std::io::Result<()> {
    let mut names: Vec<std::ffi::OsString> = std::fs::read_dir(dir)?
      .map(|e| e.map(|e| e.file_name()))
      .collect::<std::io::Result<_>>()?;
    names.sort();
    for name in names {
      let path = dir.join(&name);
      let name = name.to_string_lossy();
      let rel = if rel.is_empty() {
        name.into_owned()
      } else {
        format!("{rel}/{name}")
      };
      entry(&path, &rel, out, files)?;
    }
    Ok(())
  }
  fn entry(
    path: &Path,
    rel: &str,
    out: &mut sha2::Sha256,
    files: &mut Vec<TreeEntry>,
  ) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    let ft = meta.file_type();
    // Length-prefixed fields: no name can be confused with a separator.
    let mut field = |tag: &str, value: &str| {
      super::staging::digest_field(out, tag, value);
    };
    if ft.is_symlink() {
      let target = std::fs::read_link(path)?;
      field("l", rel);
      field("t", &target.to_string_lossy());
      files.push(TreeEntry::Symlink {
        rel: rel.to_string(),
      });
    } else if ft.is_dir() {
      field("d", rel);
      walk(path, rel, out, files)?;
    } else {
      let mut sink = FileSink::default();
      std::io::copy(&mut std::fs::File::open(path)?, &mut sink)?;
      let (sha, pe) = sink.finish();
      field("f", rel);
      field("s", &meta.len().to_string());
      field("h", &sha);
      files.push(TreeEntry::File {
        rel: rel.to_string(),
        size: meta.len(),
        sha256: sha,
        pe,
      });
    }
    Ok(())
  }
  let mut out = sha2::Sha256::new();
  let mut files = Vec::new();
  entry(root, "", &mut out, &mut files)?;
  Ok((faster_hex::hex_string(&out.finalize()), files))
}

/// A tree the rollback checks and then puts back at the install path (`.old`,
/// a directory or an AppImage file; or the previous app still in the staging
/// directory), held open from its check to its move, so that what moves is
/// what was checked (see [`rollback_verified`]). Unix: opened with
/// `O_NOFOLLOW`, refused unless this user owns it; its digest is read through
/// the descriptor ([`Self::digest`]), and [`Self::is_at`] tells whether a path
/// still names the held tree (so a tree renamed away and replaced at its name
/// is noticed, before a move and after it). Windows has no descriptor-relative
/// reads in std: the tree is read by path, and who may replace it is the
/// install directory's ACL, as for the staging directory (`staging.rs`).
pub struct HeldTree {
  path: PathBuf,
  #[cfg(unix)]
  file: std::fs::File,
  #[cfg(unix)]
  id: (u64, u64),
  #[cfg(unix)]
  is_dir: bool,
}

impl HeldTree {
  pub fn open(path: &Path) -> std::io::Result<Self> {
    let refuse = |why: &str| {
      std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("{}: {why}", path.display()),
      )
    };
    #[cfg(unix)]
    {
      use std::os::unix::fs::MetadataExt;
      use std::os::unix::fs::OpenOptionsExt;
      let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| {
          if e.raw_os_error() == Some(libc::ELOOP) {
            refuse("a symlink")
          } else {
            e
          }
        })?;
      let meta = file.metadata()?;
      // SAFETY: geteuid has no preconditions and cannot fail.
      let me = unsafe { libc::geteuid() };
      if meta.uid() != me {
        return Err(refuse("owned by another user"));
      }
      if !meta.is_dir() && !meta.is_file() {
        return Err(refuse("not a directory or a regular file"));
      }
      Ok(Self {
        path: path.to_path_buf(),
        id: (meta.dev(), meta.ino()),
        is_dir: meta.is_dir(),
        file,
      })
    }
    #[cfg(not(unix))]
    {
      let meta = std::fs::symlink_metadata(path)?;
      if meta.file_type().is_symlink() {
        return Err(refuse("a symlink or junction"));
      }
      if !meta.is_dir() && !meta.is_file() {
        return Err(refuse("not a directory or a regular file"));
      }
      Ok(Self {
        path: path.to_path_buf(),
      })
    }
  }

  /// [`tree_digest`] of the held tree, read through the descriptor (Unix).
  pub fn digest(&self) -> std::io::Result<String> {
    #[cfg(unix)]
    {
      use std::io::Seek;
      use std::os::fd::AsRawFd;

      use sha2::Digest;
      if self.is_dir {
        return super::staging::digest_held_dir(self.file.as_raw_fd());
      }
      // A single file (an AppImage): `tree_digest`'s fields for a root file.
      let mut file = self.file.try_clone()?;
      file.seek(std::io::SeekFrom::Start(0))?;
      let mut sink = FileSink::default();
      let len = std::io::copy(&mut file, &mut sink)?;
      let (sha, _) = sink.finish();
      let mut out = sha2::Sha256::new();
      super::staging::digest_field(&mut out, "f", "");
      super::staging::digest_field(&mut out, "s", &len.to_string());
      super::staging::digest_field(&mut out, "h", &sha);
      Ok(faster_hex::hex_string(&out.finalize()))
    }
    #[cfg(not(unix))]
    tree_digest(&self.path)
  }

  /// Whether `path` names the held tree (Unix: the same device and inode);
  /// always `true` on Windows.
  pub fn is_at(&self, path: &Path) -> bool {
    #[cfg(unix)]
    {
      use std::os::unix::fs::MetadataExt;
      std::fs::symlink_metadata(path)
        .is_ok_and(|m| (m.dev(), m.ino()) == self.id)
    }
    #[cfg(not(unix))]
    {
      let _ = path;
      true
    }
  }

  /// Whether the path it was opened at still names it.
  pub fn still_at_path(&self) -> bool {
    self.is_at(&self.path)
  }
}

/// The trial record: written by the apply helper into the private staging
/// directory ([`super::staging::PrivateDir`], this user's, 0700, held open
/// through the apply) last before the swap, and deleted when the version is
/// confirmed ([`mark_confirmed`]; the cleanup removes the directory). It
/// binds a rollback to the app the swap replaced: a rollback puts back only
/// a tree whose [`tree_digest`] is `previous_digest`, and compares the tree's
/// embedded version with `from` taken from here, not from the state file.
/// This is a consistency binding, not a defence against a same-user writer:
/// a process running as the user can write the staging directory as it can
/// the state file, so it can plant an older release of the app at `.old` and
/// a record naming it; what binds identity is the OS signature check on
/// `.old` against the installed app (`codesign` team requirement and
/// notarization on macOS, Authenticode identity on Windows), and the
/// no-downgrade rule holds for signed releases only as far as the trial
/// record is intact. It does close what the state file left open by
/// accident: a rollback that puts back whatever sits at `.old` because the
/// state says so, with no tie to the app that was actually installed, and
/// the rejected version coming from the state's `to` rather than from the
/// app installed (denext, DENEXT.md 211).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrialRecord {
  pub schema: u32,
  /// The version compiled into the app that was installed before the swap.
  pub from: String,
  /// The version swapped in (informational).
  pub to: Option<String>,
  /// [`tree_digest`] of the app that was installed before the swap, taken by
  /// the helper right before it swapped.
  pub previous_digest: String,
}

/// The trial record's file name inside the staging directory.
pub const TRIAL_RECORD: &str = "trial.json";
const TRIAL_RECORD_SCHEMA: u32 = 1;
/// The most bytes read of a trial record.
const TRIAL_RECORD_MAX_BYTES: u64 = 64 * 1024;

/// The trial record of the update being rolled back, read through the
/// private staging directory (`None`: no staging directory of this user's,
/// one that was replaced at its path, no record, or not one of this schema).
pub fn read_trial_record(layout: &InstallLayout) -> Option<TrialRecord> {
  let staging = super::staging::PrivateDir::open(&layout.staging_dir()).ok()?;
  if !staging.still_at_path() {
    return None;
  }
  let bytes = staging
    .read_file(TRIAL_RECORD, TRIAL_RECORD_MAX_BYTES)
    .ok()?;
  let record: TrialRecord = serde_json::from_slice(&bytes).ok()?;
  (record.schema == TRIAL_RECORD_SCHEMA
    && !record.from.is_empty()
    && !record.previous_digest.is_empty())
  .then_some(record)
}

/// Delete the trial record (the version is confirmed; the cleanup removes
/// the staging directory itself); best effort, a failure is logged.
pub fn remove_trial_record(layout: &InstallLayout) {
  let path = layout.staging_dir().join(TRIAL_RECORD);
  match std::fs::remove_file(&path) {
    Ok(()) => {}
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
    Err(e) => log_line(
      layout,
      &format!("the trial record {} was not removed: {e}", path.display()),
    ),
  }
}

/// Remove `path` only if it is a copy of this app's install (see
/// [`is_install_copy`]); `true` when nothing is left there. Anything else at
/// that name is left in place (`false`).
pub fn remove_install_copy(layout: &InstallLayout, path: &Path) -> bool {
  remove_install_copy_by(layout, path, remove_path)
}

/// [`remove_install_copy`] with one attempt per entry and no waiting: for
/// cleanup that must not stall (after a rollback, at startup). A file still
/// in use (the helper's own executable on Windows, a subprocess's open file)
/// is left, and with it the marker, so the next cleanup finishes the tree.
pub fn remove_install_copy_now(layout: &InstallLayout, path: &Path) -> bool {
  remove_install_copy_by(layout, path, remove_path_once)
}

fn remove_install_copy_by(
  layout: &InstallLayout,
  path: &Path,
  remove: fn(&Path) -> bool,
) -> bool {
  if !exists(path) {
    return true;
  }
  if !is_install_copy(layout.kind, path) {
    log_line(
      layout,
      &format!(
        "{} is not a copy of this app's install; left in place",
        path.display()
      ),
    );
    return false;
  }
  // The marker goes last: a removal that fails part-way (a file in use on
  // Windows) leaves a tree that is still provably this app's, so the next
  // cleanup can finish it.
  match layout.kind {
    InstallKind::AppImage => remove(path),
    kind => remove_marker_last(path, super::layout::marker_path(kind), remove),
  }
}

/// Remove the directory `dir` with the entry `keep` (a relative path, one
/// name per element) removed after everything else in each directory on its
/// way. `true` when `dir` is gone.
fn remove_marker_last(
  dir: &Path,
  keep: &[&str],
  remove: fn(&Path) -> bool,
) -> bool {
  let Some((first, rest)) = keep.split_first() else {
    return remove(dir);
  };
  // A symlink (or a file) is removed itself, never followed.
  if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_dir()) {
    return remove(dir);
  }
  let Ok(entries) = std::fs::read_dir(dir) else {
    return !exists(dir);
  };
  let mut ok = true;
  for entry in entries.flatten() {
    if entry.file_name() != std::ffi::OsStr::new(first) {
      ok &= remove(&entry.path());
    }
  }
  if !ok {
    return false;
  }
  let kept = dir.join(first);
  let kept_gone = if rest.is_empty() {
    remove(&kept)
  } else {
    remove_marker_last(&kept, rest, remove)
  };
  kept_gone && (std::fs::remove_dir(dir).is_ok() || !exists(dir))
}

/// [`remove_path`] with a single attempt (no retries, no sleeping).
pub fn remove_path_once(path: &Path) -> bool {
  let Ok(m) = std::fs::symlink_metadata(path) else {
    return true;
  };
  let r = if m.file_type().is_dir() {
    std::fs::remove_dir_all(path)
  } else {
    std::fs::remove_file(path)
  };
  r.is_ok() || !exists(path)
}

/// Remove a file or directory tree; `true` when nothing is left.
pub fn remove_path(path: &Path) -> bool {
  let Ok(m) = std::fs::symlink_metadata(path) else {
    return true;
  };
  for _ in 0..if cfg!(windows) { 10 } else { 1 } {
    let r = if m.file_type().is_dir() {
      std::fs::remove_dir_all(path)
    } else {
      std::fs::remove_file(path)
    };
    if r.is_ok() || !exists(path) {
      return true;
    }
    std::thread::sleep(Duration::from_millis(200));
  }
  false
}

static TRASH_SEQ: std::sync::atomic::AtomicU32 =
  std::sync::atomic::AtomicU32::new(0);

/// The prefix of the names [`discard_path`] gives what it is deleting.
fn trash_prefix(layout: &InstallLayout) -> String {
  format!(".{}.denext-trash-", layout.name)
}

/// Remove `path` (staging, the previous app) without making the caller wait
/// for a large tree: it is renamed out of the way at once, so its name is
/// free for the next step right away, and deleted on a background thread.
/// These used to be deleted on the JavaScript thread, freezing the app for
/// as long as deleting a whole previous app takes. Falls back to deleting in
/// place when it cannot be renamed. What a process that exited mid-delete
/// leaves behind is removed by [`sweep_trash`].
pub fn discard_path(layout: &InstallLayout, path: &Path) -> bool {
  if !exists(path) {
    return true;
  }
  move_to_trash(layout, path) || remove_path(path)
}

/// [`remove_install_copy`] without the wait of [`discard_path`]: a provable
/// copy of this app's install (the previous app, a failed install) is renamed
/// away whole, so it stays provably ours, and deleted in the background.
/// Anything else at that name is left in place (`false`), as
/// [`remove_install_copy`] does; when the rename fails it removes in place,
/// marker last.
pub fn discard_install_copy(layout: &InstallLayout, path: &Path) -> bool {
  if !exists(path) || !is_install_copy(layout.kind, path) {
    // Nothing there, or not this app's: remove_install_copy answers (and
    // logs what it leaves in place).
    return remove_install_copy(layout, path);
  }
  move_to_trash(layout, path) || remove_install_copy_now(layout, path)
}

/// Rename `path` to a fresh trash name next to the install and delete it on
/// a background thread; `false` when it can't be renamed.
fn move_to_trash(layout: &InstallLayout, path: &Path) -> bool {
  let trash = layout.parent.join(format!(
    "{}{}-{}",
    trash_prefix(layout),
    std::process::id(),
    TRASH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
  ));
  if std::fs::rename(path, &trash).is_err() {
    return false;
  }
  std::thread::spawn(move || {
    remove_path(&trash);
  });
  true
}

/// Delete (in the background) whatever an earlier [`discard_path`] did not
/// get to.
pub fn sweep_trash(layout: &InstallLayout) {
  let prefix = trash_prefix(layout);
  let Ok(entries) = std::fs::read_dir(&layout.parent) else {
    return;
  };
  let found: Vec<PathBuf> = entries
    .filter_map(|e| e.ok())
    .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
    .map(|e| e.path())
    .collect();
  if !found.is_empty() {
    std::thread::spawn(move || {
      for p in found {
        remove_path(&p);
      }
    });
  }
}

/// A seam for fault injection in tests: called before each rename step with
/// its name; an `Err` aborts the step as if the rename had failed.
pub type FaultHook<'a> = &'a dyn Fn(&str) -> std::io::Result<()>;

fn no_fault(_: &str) -> std::io::Result<()> {
  Ok(())
}

fn step(
  hook: FaultHook,
  name: &str,
  f: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
  hook(name)?;
  f()
}

/// How often an undo (putting the previous app back) is tried.
const UNDO_ATTEMPTS: u32 = 5;

/// Undo a rename: `from` back to `to`, tried [`UNDO_ATTEMPTS`] times (each
/// try is a [`rename_retry`], which on Windows already outlasts a sharing
/// violation), and checked: a failed undo used to be ignored, which could
/// leave the install path empty while the state claimed the previous app was
/// in place.
fn undo_rename(hook: FaultHook, from: &Path, to: &Path) -> std::io::Result<()> {
  let mut last = None;
  for attempt in 0..UNDO_ATTEMPTS {
    if attempt > 0 {
      std::thread::sleep(Duration::from_millis(250));
    }
    match step(hook, "undo", || rename_retry(from, to)) {
      Ok(()) => return Ok(()),
      // Already back (an earlier try that reported an error but moved it).
      Err(_) if exists(to) && !exists(from) => return Ok(()),
      Err(e) => last = Some(e),
    }
  }
  Err(last.unwrap_or_else(|| std::io::Error::other("undo failed")))
}

/// [`apply_swap_verified`] with no OS signature re-check (the tests of the
/// swap mechanics). The Windows tree check still runs: it is not part of the
/// verifier.
#[cfg(test)]
pub fn apply_swap(
  layout: &InstallLayout,
  state: &mut UpdateState,
) -> Result<(), UpdateError> {
  apply_swap_with(layout, state, &no_fault)
}

/// [`apply_swap`] with a fault hook.
#[cfg(test)]
pub fn apply_swap_with(
  layout: &InstallLayout,
  state: &mut UpdateState,
  hook: FaultHook,
) -> Result<(), UpdateError> {
  apply_swap_verified(layout, state, &accept_staged, hook)
}

/// Record why the staged app is refused and refuse it (nothing swapped).
fn refuse_staged(
  layout: &InstallLayout,
  state: &mut UpdateState,
  why: &str,
) -> Result<(), UpdateError> {
  refuse_staged_with(layout, state, UpdateError::new(Code::BundleMismatch, why))
}

/// [`refuse_staged`] for a refusal with its own code (the OS signature
/// re-check, the Windows tree check). The state goes back to `staged` with
/// `last_error` set to `"<code>: <message>"`, the form the error takes
/// across the op boundary, so the app can tell why the apply failed after
/// it is relaunched. The staged app is left where it is, as for every
/// refusal here: the next download replaces it (`begin()` makes the staging
/// directory fresh), and an apply retried re-checks it in full.
fn refuse_staged_with(
  layout: &InstallLayout,
  state: &mut UpdateState,
  e: UpdateError,
) -> Result<(), UpdateError> {
  state.phase = Phase::Staged;
  record_refusal(layout, state, e)
}

/// Record a refusal in the state, whatever its phase, and refuse.
fn record_refusal(
  layout: &InstallLayout,
  state: &mut UpdateState,
  e: UpdateError,
) -> Result<(), UpdateError> {
  state.last_error = Some(e.to_string());
  let _ = write_state(layout, state);
  err(e.code, format!("{}; nothing was swapped", e.message))
}

/// The helper's `apply`: check the staged app and swap it into place. On
/// failure the install is left as it was (the previous app) and the state
/// goes back to `staged` with `last_error`. On success the state is
/// `swapped` (trial pending) and the staging directory is removed.
///
/// The staged app is held through its private staging directory
/// ([`super::staging`]) from the first check to the rename, so a staging
/// directory renamed away and replaced after the check is not what moves.
/// Its digest is taken through that directory BEFORE `verify` runs, must
/// match the one recorded when it was staged, and is taken again right
/// before the swap: the tree swapped in is the tree that was verified, with
/// the state file (which anything running as the user can write) only a
/// cross-check, never the reference.
pub fn apply_swap_verified(
  layout: &InstallLayout,
  state: &mut UpdateState,
  verify: StagedVerifier<'_>,
  hook: FaultHook,
) -> Result<(), UpdateError> {
  if state.phase != Phase::Staged {
    // Not `refuse_staged_with`: there is no staged app to go back to, and
    // the phase may be a trial or a swap the recovery still has to see.
    return record_refusal(
      layout,
      state,
      UpdateError::new(Code::NotStaged, "nothing is staged"),
    );
  }
  let missing = UpdateError::new(
    Code::NotStaged,
    "the staged app or the install is missing",
  );
  let (Some(staged_path), Some(entry)) =
    (state.staged_path(layout), state.entry.clone())
  else {
    return refuse_staged_with(
      layout,
      state,
      UpdateError::new(Code::NotStaged, "the state names no staged app"),
    );
  };
  let staging = match super::staging::PrivateDir::open(&layout.staging_dir()) {
    Ok(dir) => dir,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
      return refuse_staged_with(layout, state, missing);
    }
    Err(e) => {
      return refuse_staged(
        layout,
        state,
        &format!("the staging directory is not private to this user ({e})"),
      );
    }
  };
  let staged = match staging.staged("extract", entry.as_ref()) {
    Ok(s) => s,
    Err(_) => return refuse_staged_with(layout, state, missing),
  };
  if !exists(&staged_path) || !exists(&layout.install) {
    return refuse_staged_with(layout, state, missing);
  }
  if !is_install_copy(layout.kind, &layout.install)
    || !is_install_copy(layout.kind, &staged_path)
  {
    return refuse_staged_with(
      layout,
      state,
      UpdateError::new(
        Code::UnsupportedLayout,
        "the install or the staged app is not a packaged app (no install \
         marker)",
      ),
    );
  }
  if let Err(e) = super::treecheck::refuse_case_only_exe_rename(
    &layout.install,
    &staged_path,
    &layout.exe_rel,
  ) {
    return refuse_staged_with(layout, state, e);
  }
  // What this helper will swap, pinned before anything checks it. It must
  // be what was verified and staged.
  let pinned = staged.listing().ok();
  let (pinned, entries) = match pinned {
    Some((digest, entries)) => (Some(digest), entries),
    None => (None, Vec::new()),
  };
  if pinned.is_none() || pinned != state.staged_digest {
    return refuse_staged(
      layout,
      state,
      "the staged app changed after it was verified",
    );
  }
  // The OS check reads the staged app by path: the path must name the held
  // directory before and after it.
  if !staging.still_at_path() {
    return refuse_staged(layout, state, "the staging directory was replaced");
  }
  // The OS signature re-check, then (Windows) the staged app's files against
  // the signed executable's tree manifest, as the pinning walk read them,
  // for the app the installed one was built as and the version the state
  // names (which `verify` has already matched against the staged app's own).
  // A refusal is recorded like every other one here.
  let app_id =
    super::embedded::installed_metadata(layout).and_then(|m| m.app_identifier);
  if let Err(e) = verify(layout, state).and_then(|()| {
    super::treecheck::verify_for_platform(
      layout,
      &staged_path,
      &entries,
      app_id.as_deref(),
      state.to.as_deref(),
    )
  }) {
    return refuse_staged_with(layout, state, e);
  }
  if !staging.still_at_path() {
    return refuse_staged(layout, state, "the staging directory was replaced");
  }
  let old = layout.old_path();
  if exists(&old) && !remove_install_copy(layout, &old) {
    return refuse_staged_with(
      layout,
      state,
      UpdateError::new(
        Code::Io,
        format!(
          "cannot remove a leftover {} (it is not a previous install of this \
           app, or is in use); move it away to update",
          old.display()
        ),
      ),
    );
  }
  // Again right before the swap: unchanged since it was pinned (and so
  // since it was verified).
  if staged.digest().ok() != pinned {
    return refuse_staged(
      layout,
      state,
      "the staged app changed while it was verified",
    );
  }
  // The trial record (see [`TrialRecord`]): the app installed now, by its
  // digest and its compiled version, is the only thing a rollback may put
  // back. Written into the staging directory through the held descriptor,
  // last before the swap; without it nothing is swapped (the rollback would
  // be refused).
  {
    let previous_digest = match tree_digest(&layout.install) {
      Ok(d) => d,
      Err(e) => {
        return refuse_staged_with(
          layout,
          state,
          UpdateError::io(
            format!(
              "reading the installed app at {}",
              layout.install.display()
            ),
            e,
          ),
        );
      }
    };
    let from = super::embedded::installed_metadata(layout)
      .and_then(|m| m.app_version)
      .or_else(|| state.from.clone())
      .unwrap_or_default();
    let record = TrialRecord {
      schema: TRIAL_RECORD_SCHEMA,
      from,
      to: state.to.clone(),
      previous_digest,
    };
    let bytes = match serde_json::to_vec(&record) {
      Ok(b) => b,
      Err(e) => {
        return refuse_staged_with(
          layout,
          state,
          UpdateError::io("encoding the trial record", e),
        );
      }
    };
    if let Err(e) = staging.write_file(TRIAL_RECORD, &bytes) {
      return refuse_staged_with(
        layout,
        state,
        UpdateError::io(
          format!("writing the trial record into {}", staging.path().display()),
          e,
        ),
      );
    }
  }
  state.phase = Phase::Swapping;
  state.install_id = file_id(&layout.install);
  state.last_error = None;
  write_state(layout, state)?;

  // `Err((error, undone))`: `undone` when the previous app is at the install
  // path again (the swap can be retried), else the state stays `swapping`
  // for a recovery ([`rollback`]).
  let result = (|| -> Result<(), (std::io::Error, bool)> {
    let exchanged = if hook("exchange").is_ok() {
      staged
        .exchange_with(&layout.install)
        .map_err(|e| (e, true))?
    } else {
      false
    };
    if exchanged {
      // The install is the new app; `staged` holds the previous one.
      if let Err(e) = step(hook, "old", || staged.move_to(&old)) {
        // Put the previous app back (exchange again) before failing.
        let undone = step(hook, "undo", || {
          match staged.exchange_with(&layout.install) {
            Ok(true) => Ok(()),
            Ok(false) => Err(std::io::Error::other("cannot exchange back")),
            Err(e) => Err(e),
          }
        })
        .is_ok();
        return Err((e, undone));
      }
      return Ok(());
    }
    if cfg!(unix) && layout.kind == InstallKind::AppImage {
      // A single file: the previous app is kept at `.old` first (a hard
      // link, or a synced copy), then the staged file is renamed over the
      // install, which replaces it in one atomic step. The install path
      // names an app throughout; nothing needs undoing if the rename fails.
      keep_previous_file(layout, hook, &old).map_err(|e| (e, true))?;
      if let Err(e) =
        step(hook, "staged->install", || staged.move_to(&layout.install))
      {
        // The previous app is still installed; `.old` is only its copy.
        remove_install_copy(layout, &old);
        return Err((e, true));
      }
      return Ok(());
    }
    step(hook, "install->old", || rename_retry(&layout.install, &old))
      .map_err(|e| (e, true))?;
    if let Err(e) =
      step(hook, "staged->install", || staged.move_to(&layout.install))
    {
      // Undo: the previous app back at the install path.
      let undone = undo_rename(hook, &old, &layout.install).is_ok();
      return Err((e, undone));
    }
    Ok(())
  })();

  match result {
    Ok(()) => {
      state.phase = Phase::Swapped;
      state.launches = 0;
      state.helper_attempts = 0;
      state.entry = None;
      state.staged_digest = None;
      state.apply_pid = None;
      write_state(layout, state)?;
      // The emptied extraction directory goes; the staging directory stays
      // until the confirm or the rollback, holding the trial record. Only
      // this helper's own staging directory: whatever was put at its path
      // instead is not ours to touch.
      if staging.still_at_path() {
        remove_path(&staging.path().join("extract"));
      }
      Ok(())
    }
    Err((e, true)) => {
      state.phase = Phase::Staged;
      state.last_error = Some(format!("swap failed: {e}"));
      let _ = write_state(layout, state);
      err(Code::Io, format!("the swap failed and was undone: {e}"))
    }
    Err((e, false)) => {
      // Still `swapping` (as written before the first rename): what is where
      // is exactly what [`rollback`] recovers from.
      state.last_error = Some(format!("swap failed and was not undone: {e}"));
      let _ = write_state(layout, state);
      err(
        Code::Io,
        format!("the swap failed and could not be undone in place: {e}"),
      )
    }
  }
}

/// What the name of a copy of the installed AppImage starts with: it is
/// written under this prefix and a random suffix ([`new_old_copy_path`])
/// before it is renamed to `.old` ([`keep_previous_file`]), so `.old` is
/// either absent or a complete copy.
fn old_copy_prefix(layout: &InstallLayout) -> String {
  format!(".{}.denext-old-copy", layout.name)
}

/// A fresh, unpredictable name for a copy, so nobody else who can write the
/// install directory can plant something at it beforehand.
fn new_old_copy_path(layout: &InstallLayout) -> PathBuf {
  layout.parent.join(format!(
    "{}-{}",
    old_copy_prefix(layout),
    uuid::Uuid::new_v4().simple()
  ))
}

/// The leftovers of interrupted copies in the install directory: the names
/// [`new_old_copy_path`] makes, and the fixed one earlier runtimes used.
fn old_copy_leftovers(layout: &InstallLayout) -> Vec<PathBuf> {
  let prefix = old_copy_prefix(layout);
  let Ok(entries) = std::fs::read_dir(&layout.parent) else {
    return Vec::new();
  };
  entries
    .filter_map(|e| e.ok())
    .filter(|e| {
      let name = e.file_name();
      let name = name.to_string_lossy();
      *name == *prefix
        || name
          .strip_prefix(&prefix)
          .is_some_and(|rest| rest.starts_with('-'))
    })
    .map(|e| e.path())
    .collect()
}

/// Remove what interrupted copies left ([`old_copy_leftovers`]): a file or a
/// symlink (never followed); anything else at such a name is not ours.
fn remove_copy_leftovers(layout: &InstallLayout) {
  for path in old_copy_leftovers(layout) {
    remove_copy_leftover(&path);
  }
}

fn remove_copy_leftover(tmp: &Path) {
  if std::fs::symlink_metadata(tmp).is_ok_and(|m| !m.file_type().is_dir()) {
    let _ = std::fs::remove_file(tmp);
  }
}

/// Copy `from` to a new file at `to`, created exclusively: nothing may exist
/// at `to`, and a symlink there is never followed (`O_EXCL`, plus
/// `O_NOFOLLOW` on unix), so the copy can only ever write a file it created.
/// The copy is written through that handle, given `from`'s permissions and
/// synced.
fn copy_to_new_file(from: &Path, to: &Path) -> std::io::Result<()> {
  let mut src = std::fs::File::open(from)?;
  let permissions = src.metadata()?.permissions();
  let mut opts = std::fs::OpenOptions::new();
  opts.write(true).create_new(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    opts.custom_flags(libc::O_NOFOLLOW).mode(0o600);
  }
  let mut dst = opts.open(to)?;
  std::io::copy(&mut src, &mut dst)?;
  dst.set_permissions(permissions)?;
  dst.sync_all()
}

/// Flush `dir`'s entries (a link, a rename in it) to disk. Best effort: not
/// every file system lets a directory be synced.
fn sync_dir(dir: &Path) {
  #[cfg(unix)]
  if let Ok(d) = std::fs::File::open(dir) {
    let _ = d.sync_all();
  }
  #[cfg(not(unix))]
  let _ = dir;
}

/// Keep the installed AppImage at `.old` while it stays installed: a hard
/// link to it, or, where the file system has no hard links (FAT, exFAT, the
/// file systems that cannot exchange either), a copy written to a new file
/// under a random name ([`new_old_copy_path`], [`copy_to_new_file`]), synced
/// and then renamed to `.old`. The directory is
/// synced afterwards, so `.old` is on disk before the staged file replaces
/// the install. An interruption leaves the previous app installed (the
/// recovery sees the install unchanged and goes back to `staged`) and at most
/// a complete `.old`, which the next apply removes as a leftover copy.
fn keep_previous_file(
  layout: &InstallLayout,
  hook: FaultHook,
  old: &Path,
) -> std::io::Result<()> {
  let install = &layout.install;
  if step(hook, "link", || std::fs::hard_link(install, old)).is_err() {
    remove_copy_leftovers(layout);
    let tmp = new_old_copy_path(layout);
    let copied = step(hook, "copy", || {
      copy_to_new_file(install, &tmp)?;
      rename_retry(&tmp, old)
    });
    if let Err(e) = copied {
      // Only a file this copy created is removed: `create_new` refused
      // anything that was already at the name.
      if !matches!(e.kind(), std::io::ErrorKind::AlreadyExists) {
        remove_copy_leftover(&tmp);
      }
      return Err(e);
    }
  }
  sync_dir(&layout.parent);
  Ok(())
}

/// What the helper asks before a rollback puts a tree back at the install
/// path (see [`rollback_verified`]); injected, so the tests run the
/// mechanics on fake apps.
pub struct PreviousChecks<'a> {
  /// The checks of the tree that would go back (`.old`, or the previous app
  /// still in the staging directory): the layout, the version it must carry
  /// (the trial marker's `from`), and the tree.
  pub verify:
    &'a dyn Fn(&InstallLayout, &str, &Path) -> Result<(), UpdateError>,
  /// The version compiled into the installed app (the version on trial),
  /// which the rollback marks rejected; `None` when it can't be read.
  pub installed_version:
    &'a dyn Fn(&InstallLayout, &UpdateState) -> Option<String>,
}

/// The rollback's checks, by reference.
pub type PreviousVerifier<'a> = &'a PreviousChecks<'a>;

#[cfg(test)]
fn accept_verify(
  _: &InstallLayout,
  _: &str,
  _: &Path,
) -> Result<(), UpdateError> {
  Ok(())
}

/// The fixture app's version: its `version` file.
#[cfg(test)]
fn fixture_installed_version(
  layout: &InstallLayout,
  _: &UpdateState,
) -> Option<String> {
  std::fs::read_to_string(layout.install.join("version")).ok()
}

/// Checks that accept every tree (tests of the rollback mechanics); the
/// installed version is the fixture's.
#[cfg(test)]
pub const ACCEPT_PREVIOUS: PreviousChecks<'static> = PreviousChecks {
  verify: &accept_verify,
  installed_version: &fixture_installed_version,
};

/// [`rollback_verified`] with no check of what goes back (the tests of the
/// rollback mechanics).
#[cfg(test)]
pub fn rollback(
  layout: &InstallLayout,
  state: &mut UpdateState,
) -> Result<Option<String>, UpdateError> {
  rollback_with(layout, state, &no_fault)
}

/// [`rollback`] with a fault hook.
#[cfg(test)]
pub fn rollback_with(
  layout: &InstallLayout,
  state: &mut UpdateState,
  hook: FaultHook,
) -> Result<Option<String>, UpdateError> {
  rollback_verified(layout, state, &ACCEPT_PREVIOUS, hook)
}

/// Refuse a rollback: the tree that would go back to the install path is
/// not one the updater accepts (see [`rollback_verified`]). Nothing has
/// moved. The state goes idle with `last_error` set to `"<code>: <message>"`
/// (as the apply's refusals record themselves), `cleanup` off: what sits at
/// `.old` or in the staging directory is not this app's previous install,
/// so it is not deleted as one. The next launch starts the installed app.
fn refuse_rollback(
  layout: &InstallLayout,
  state: &mut UpdateState,
  e: UpdateError,
) -> UpdateError {
  let e =
    UpdateError::new(e.code, format!("{}; nothing was rolled back", e.message));
  state.phase = Phase::Idle;
  state.launches = 0;
  state.helper_attempts = 0;
  state.entry = None;
  state.install_id = None;
  state.cleanup = false;
  state.last_error = Some(e.to_string());
  let _ = write_state(layout, state);
  e
}

/// The helper's `rollback`: restore `.old` after a version failed its trial
/// (`swapped`), or recover an interrupted `swapping` / `rollingBack`.
/// Returns the version that was rolled back (`None` when nothing was
/// swapped in, e.g. an interrupted swap that had not happened yet).
///
/// The tree the rollback puts at the install path (`.old`, or after an
/// interrupted exchange the previous app still in the staging directory)
/// sits where anything running as the user can write, and is named by a
/// state file it can write too. So before anything is recorded or moved it
/// is checked, as the apply checks a staged app, and held from the check to
/// the move ([`HeldTree`]):
/// - the trial record the apply wrote into the private staging directory
///   ([`TrialRecord`]) names the app that was installed before the swap by
///   its digest and its compiled version: with no record nothing goes back,
///   whatever the state says, and the check runs whether or not anything is
///   at the install path (nothing is skipped for an emptied one);
/// - the tree is opened and held (`O_NOFOLLOW`, this user's), its digest is
///   read through the descriptor and must be the record's, then `verify`
///   (`verify_previous_for_helper`: the install marker, the embedded version
///   equal to the record's `from`, the OS code signature against the
///   installed app) runs on the path, which must name the held tree before
///   and after it (`codesign` reads by path);
/// - right before it moves, the digest is read again and must be unchanged
///   and the path must still name it; after an exchange the install path
///   must name the held tree, else the exchange is undone (another tree was
///   put at `.old`'s name in between) and the rollback fails;
/// - the version marked rejected is the one compiled into the installed app
///   (the version on trial), not the state's `to`.
///
/// A tree that fails is left where it is, nothing moves, and the refusal is
/// recorded ([`refuse_rollback`]): the installed app, which passed the
/// apply's checks, keeps running. A `rollingBack` run resumed after its
/// exchange already ran checks nothing (`.old` then holds the failed app, and
/// nothing goes back).
pub fn rollback_verified(
  layout: &InstallLayout,
  state: &mut UpdateState,
  checks: PreviousVerifier<'_>,
  hook: FaultHook,
) -> Result<Option<String>, UpdateError> {
  let old = layout.old_path();
  let failed = layout.failed_path();
  let install = &layout.install;
  let resuming = state.phase == Phase::RollingBack;
  let replaced = |tree: &Path| {
    UpdateError::new(
      Code::BundleMismatch,
      format!("{} was replaced while it was being checked", tree.display()),
    )
  };
  // The check of what `tree` would put at the install path (see above);
  // a refusal records itself. Returns the held tree and its digest.
  let check = |state: &mut UpdateState,
               tree: &Path|
   -> Result<(HeldTree, String), UpdateError> {
    let Some(record) = read_trial_record(layout) else {
      return Err(refuse_rollback(
        layout,
        state,
        UpdateError::new(
          Code::NotStaged,
          "no trial record: the staging directory records no update to \
           roll back",
        ),
      ));
    };
    let (from, expected_digest) = (record.from, record.previous_digest);
    let held = match HeldTree::open(tree) {
      Ok(h) => h,
      Err(e) => {
        return Err(refuse_rollback(
          layout,
          state,
          UpdateError::new(
            Code::UnsupportedLayout,
            format!(
              "{}: not a previous install of this app: {e}",
              tree.display()
            ),
          ),
        ));
      }
    };
    let digest = match held.digest() {
      Ok(d) => d,
      Err(e) => {
        return Err(refuse_rollback(
          layout,
          state,
          UpdateError::io(tree.display(), e),
        ));
      }
    };
    if expected_digest != digest {
      return Err(refuse_rollback(
        layout,
        state,
        UpdateError::new(
          Code::BundleMismatch,
          format!(
            "{} is not the app that was installed before the trial (its \
             digest is not the trial record's)",
            tree.display()
          ),
        ),
      ));
    }
    if !held.still_at_path() {
      return Err(refuse_rollback(layout, state, replaced(tree)));
    }
    if let Err(e) = (checks.verify)(layout, &from, tree) {
      return Err(refuse_rollback(layout, state, e));
    }
    if !held.still_at_path() {
      return Err(refuse_rollback(layout, state, replaced(tree)));
    }
    Ok((held, digest))
  };
  // A version that failed its trial is rejected. The mark is recorded when
  // the rollback starts (below, once what goes back has passed its check),
  // so a resumed rollback still knows.
  let reject = match state.phase {
    Phase::Swapped => true,
    Phase::RollingBack => {
      state.rejected.is_some() && state.rejected == state.to
    }
    Phase::Swapping => {
      // Was the swap interrupted after it happened?
      let swapped = if !exists(install) {
        // Mid two-rename: the install is at `.old`.
        false
      } else if cfg!(windows) || state.install_id.is_none() {
        exists(&old)
      } else {
        file_id(install) != state.install_id
      };
      if exists(install) && !swapped {
        // Never happened: the previous app is in place, the staged app is
        // intact. Back to `staged` (it may be applied again).
        state.phase = Phase::Staged;
        state.last_error =
          Some("the swap was interrupted before it ran".into());
        write_state(layout, state)?;
        return Ok(None);
      }
      if swapped && !exists(&old) {
        // An atomic exchange whose follow-up rename was interrupted: the
        // previous app is still in the staging directory. What moves next
        // to the install, and from there back to the install path, is
        // checked before it moves (and again, held, as `.old`).
        if let Some(staged) = state.staged_path(layout)
          && exists(&staged)
        {
          check(state, &staged)?;
          rename_retry(&staged, &old)
            .map_err(|e| UpdateError::io(old.display(), e))?;
        }
      }
      false
    }
    Phase::Idle | Phase::Staged => {
      return err(Code::NotStaged, "there is no update to roll back");
    }
  };
  // `.old` goes back to the install path, unless an earlier run of this
  // rollback already exchanged it in (then `.old` holds the failed app and
  // nothing goes back): checked first, and held from here to its move.
  let exchanged_already = resuming
    && exists(install)
    && exists(&old)
    && state.install_id.is_some()
    && file_id(install) != state.install_id;
  let held_old = if exists(&old) && !exchanged_already {
    Some(check(state, &old)?)
  } else {
    None
  };
  // The version that failed its trial: the one compiled into the installed
  // app. The state's `to` is writable by anything running as the user, which
  // could so mark any version of its choosing rejected.
  let mut rolled_back = None;
  if state.phase == Phase::Swapped {
    match (checks.installed_version)(layout, state) {
      Some(version) => {
        state.reject(&version);
        rolled_back = Some(version);
      }
      None => log_line(
        layout,
        "the installed app's version can't be read: no version is marked \
         rejected",
      ),
    }
  } else if reject {
    rolled_back = state.rejected.clone();
  }
  state.phase = Phase::RollingBack;
  // What is at the install path as the rollback starts (the failed app):
  // a resumed rollback compares it with what is there now to tell whether
  // its exchange already ran. Recorded once, never by the resumed run.
  if !resuming {
    state.install_id = file_id(install);
  }
  write_state(layout, state)?;

  // Right before `.old` moves: unchanged since it was checked, and still
  // what the path names.
  let unchanged = |held: &HeldTree, pinned: &str| -> std::io::Result<()> {
    if held.digest().ok().as_deref() != Some(pinned) {
      return Err(std::io::Error::other(format!(
        "{} changed after it was checked",
        old.display()
      )));
    }
    if !held.still_at_path() {
      return Err(std::io::Error::other(format!(
        "{} was replaced after it was checked",
        old.display()
      )));
    }
    Ok(())
  };
  let not_the_checked_tree = |undone: &str| {
    std::io::Error::other(format!(
      "{} was replaced during the rollback; {undone}",
      old.display()
    ))
  };
  // Restore: the failed install aside, `.old` back. Each step is checked so
  // a rerun after an interruption picks up where this one stopped.
  let restore = (|| -> std::io::Result<()> {
    if exists(install)
      && exists(&old)
      && state.install_id.is_some()
      && file_id(install) != state.install_id
    {
      // An earlier run exchanged them and stopped: the previous app is
      // installed and `.old` holds the failed one.
      park_failed(layout, hook, &old, &failed);
      return Ok(());
    }
    if exists(&old) {
      let Some((held, pinned)) = &held_old else {
        return Err(std::io::Error::other(format!(
          "{} appeared after the check",
          old.display()
        )));
      };
      if exists(install) {
        if exists(&failed) {
          remove_install_copy(layout, &failed);
        }
        unchanged(held, pinned)?;
        // The previous app back in ONE atomic step where the OS can.
        let exchanged = if hook("rollback-exchange").is_ok() {
          exchange(&old, install)?
        } else {
          false
        };
        if exchanged {
          if !held.is_at(install) {
            // Another tree was put at `.old`'s name between the check and
            // the exchange: exchange back (the failed app sits at `.old`
            // now) and fail; the rerun checks `.old` again.
            let undone = exchange(&old, install).is_ok_and(|x| x);
            return Err(not_the_checked_tree(if undone {
              "the exchange was undone"
            } else {
              "THE EXCHANGE COULD NOT BE UNDONE"
            }));
          }
          park_failed(layout, hook, &old, &failed);
          return Ok(());
        }
        step(hook, "install->failed", || rename_retry(install, &failed))?;
      }
      if let Err(e) = unchanged(held, pinned) {
        if !exists(install) && exists(&failed) {
          let _ = undo_rename(hook, &failed, install);
        }
        return Err(e);
      }
      if let Err(e) = step(hook, "old->install", || rename_retry(&old, install))
      {
        // Never leave the install path empty: the failed app back (checked
        // and retried; if even that fails the state stays `rollingBack`
        // and the next helper run puts `.old` back).
        if !exists(install) && exists(&failed) {
          let _ = undo_rename(hook, &failed, install);
        }
        return Err(e);
      }
      if !held.is_at(install) {
        // Not the checked tree (see above): back to `.old`, the failed app
        // back to the install path, and fail.
        let moved_back = rename_retry(install, &old).is_ok();
        if moved_back && exists(&failed) {
          let _ = undo_rename(hook, &failed, install);
        }
        return Err(not_the_checked_tree(if moved_back {
          "the rename was undone"
        } else {
          "THE RENAME COULD NOT BE UNDONE"
        }));
      }
    } else if !exists(install) && exists(&failed) {
      // Nothing to restore; at least put an app back.
      rename_retry(&failed, install)?;
    }
    Ok(())
  })();
  if let Err(e) = restore {
    state.last_error = Some(format!("rollback failed: {e}"));
    let _ = write_state(layout, state);
    return err(Code::Io, format!("the rollback failed: {e}"));
  }
  // The previous app is back: record that before anything else. Deleting the
  // failed install and staging comes after the relaunch
  // ([`remove_rollback_leftovers`]); until then `cleanup` stays set, so the
  // next start finishes it whatever happens to this process.
  state.phase = Phase::Idle;
  state.launches = 0;
  state.helper_attempts = 0;
  state.entry = None;
  state.install_id = None;
  state.cleanup = true;
  state.last_error = None;
  write_state(layout, state)?;
  Ok(rolled_back)
}

/// After the rollback's exchange the failed app sits at `.old`: move it to
/// the failed-install name. The rollback is complete without this (the
/// previous app is installed), so a failure only leaves it at `.old`, where
/// the cleanup after the rollback deletes it as well.
fn park_failed(
  layout: &InstallLayout,
  hook: FaultHook,
  old: &Path,
  failed: &Path,
) {
  if let Err(e) = step(hook, "old->failed", || rename_retry(old, failed)) {
    log_line(
      layout,
      &format!(
        "the failed install stays at {} for cleanup: {e}",
        old.display()
      ),
    );
  }
}

/// Roll back and delete what is left ([`rollback`], then
/// [`remove_rollback_leftovers`]).
#[cfg(test)]
pub fn rollback_and_clean(
  layout: &InstallLayout,
  state: &mut UpdateState,
) -> Result<Option<String>, UpdateError> {
  let rolled_back = rollback(layout, state)?;
  remove_rollback_leftovers(layout, state);
  Ok(rolled_back)
}

/// After a rollback: the failed install and staging, best effort and bounded
/// (one attempt per entry, never waiting on a file in use; the marker goes
/// last). What can't go stays, with `cleanup` set, for the next start.
/// `true` when both are gone.
pub fn remove_rollback_leftovers(
  layout: &InstallLayout,
  state: &mut UpdateState,
) -> bool {
  // After a rollback `.old` is never the previous app (that is installed
  // again): only a failed one an interrupted exchange left there.
  let failed_gone = remove_install_copy_now(layout, &layout.old_path())
    & remove_install_copy_now(layout, &layout.failed_path());
  let staging_gone = remove_path_once(&layout.staging_dir());
  log_line(
    layout,
    &format!(
      "rollback cleanup: failed install removed: {failed_gone}, staging \
       removed: {staging_gone}"
    ),
  );
  if failed_gone && staging_gone && state.cleanup {
    state.cleanup = false;
    let _ = write_state(layout, state);
  }
  failed_gone && staging_gone
}

/// Confirm the running (swapped-in) version: the state goes `idle` first,
/// then `.old` and any staging are deleted (a crash in between leaves
/// `cleanup`, finished at the next start). `Ok(false)` when there was
/// nothing to confirm.
pub fn confirm(layout: &InstallLayout) -> Result<bool, UpdateError> {
  let Some(mut state) = mark_confirmed(layout)? else {
    return Ok(false);
  };
  cleanup(layout, &mut state);
  Ok(true)
}

/// The state half of [`confirm`]: record the running version as good
/// (`idle`, `cleanup` pending) and return the state for a [`cleanup`] or
/// [`cleanup_without_waiting`] (the `confirm()` op runs on the JavaScript
/// thread). `None` when there was nothing to confirm.
pub fn mark_confirmed(
  layout: &InstallLayout,
) -> Result<Option<UpdateState>, UpdateError> {
  let Some(mut state) = read_state(layout) else {
    return Ok(None);
  };
  if state.phase != Phase::Swapped {
    return Ok(None);
  }
  state.phase = Phase::Idle;
  state.launches = 0;
  state.helper_attempts = 0;
  if let Some(to) = state.to.clone() {
    state.forget_rejected_up_to(&to);
  }
  state.cleanup = true;
  state.last_error = None;
  write_state(layout, &state)?;
  // The version is good: its trial record (see [`TrialRecord`]) goes, so a
  // later forged `swapped` state finds nothing to roll back to.
  remove_trial_record(layout);
  Ok(Some(state))
}

/// Delete `.old`, a failed install and staging; clear `cleanup` when done.
pub fn cleanup(layout: &InstallLayout, state: &mut UpdateState) {
  // Right after a rollback the helper that relaunched this app may still be
  // exiting from the failed install's executable: give it a moment, bounded.
  #[cfg(windows)]
  if exists(&layout.failed_path()) {
    let _ = wait_for_processes_in(&layout.failed_path(), HELPER_EXIT_GRACE);
  }
  let done = discard_install_copy(layout, &layout.old_path())
    & discard_install_copy(layout, &layout.failed_path())
    & discard_path(layout, &layout.staging_dir());
  if done {
    cleanup_done(layout, state);
  }
}

/// [`cleanup`] for the JavaScript thread (`confirm()`): only renames. The
/// previous app, a failed install and staging are each moved to a trash
/// name at once (so `.old` is gone when `confirm()` returns, even if the app
/// exits right after) and deleted on a background thread. What would block
/// (waiting on Windows for processes still running from a failed install, a
/// deletion in place when the rename fails) is never done here: that path
/// stays, with `cleanup` set, for the next start's [`cleanup`].
pub fn cleanup_without_waiting(
  layout: &InstallLayout,
  state: &mut UpdateState,
) {
  let quick = |path: &Path, install_copy: bool| -> bool {
    if !exists(path) {
      return true;
    }
    // Anything at an install name that isn't provably this app's is left in
    // place (the next `cleanup` logs it).
    if install_copy && !is_install_copy(layout.kind, path) {
      return false;
    }
    move_to_trash(layout, path)
  };
  let done = quick(&layout.old_path(), true)
    & quick(&layout.failed_path(), true)
    & quick(&layout.staging_dir(), false);
  if done {
    cleanup_done(layout, state);
  }
}

/// Clear `cleanup` once everything is gone, on the state as it is NOW (a
/// re-read), not on the copy the cleanup started from: the app may have
/// recorded a manifest sequence or staged an update meanwhile.
fn cleanup_done(layout: &InstallLayout, state: &mut UpdateState) {
  if !state.cleanup {
    return;
  }
  state.cleanup = false;
  if let Some(mut current) = read_state(layout)
    && current.phase == Phase::Idle
    && current.cleanup
  {
    current.cleanup = false;
    let _ = write_state(layout, &current);
  }
}

/// What the runtime does at startup about a pending update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupAction {
  /// Start normally. `trial` is set on the first launch of a new version.
  Continue { trial: bool },
  /// Spawn the helper in `rollback` mode and exit without starting.
  RollBack,
}

/// The startup watchdog: decide (and record) what this launch does. It never
/// fails the launch: a state it cannot read or write means "continue".
pub fn startup_action(layout: &InstallLayout) -> StartupAction {
  startup_action_with(layout, TRIAL_EXIT_WAIT)
}

/// [`startup_action`], waiting at most `trial_exit_wait` for a trial that is
/// still running to end or confirm.
fn startup_action_with(
  layout: &InstallLayout,
  trial_exit_wait: Duration,
) -> StartupAction {
  let deadline = Instant::now() + trial_exit_wait;
  let mut waiting_for = None;
  loop {
    let Some(mut state) = read_state(layout) else {
      return StartupAction::Continue { trial: false };
    };
    return match state.phase {
      Phase::Idle => {
        if state.cleanup {
          cleanup(layout, &mut state);
        }
        sweep_trash(layout);
        StartupAction::Continue { trial: false }
      }
      Phase::Staged => StartupAction::Continue { trial: false },
      Phase::Swapped if state.launches == 0 => {
        state.launches = 1;
        state.trial_pid = Some(std::process::id());
        state.trial_started = process_start_token(std::process::id());
        // If this cannot be recorded a crash goes undetected, but the launch
        // still starts (the update stays unconfirmed until confirm()).
        let _ = write_state(layout, &state);
        StartupAction::Continue { trial: true }
      }
      Phase::Swapped
        if state
          .trial_pid
          .is_some_and(|pid| trial_running(pid, state.trial_started)) =>
      {
        // The trial launch is still running: a second instance, or a launch
        // made while a trial that ended unconfirmed is still exiting. Wait
        // (bounded) for it to end or confirm, re-reading the state, so the
        // latter rolls back instead of starting the unconfirmed version.
        let pid = state.trial_pid.unwrap_or_default();
        let now = Instant::now();
        if now < deadline {
          if waiting_for != Some(pid) {
            waiting_for = Some(pid);
            log_line(
              layout,
              &format!(
                "the unconfirmed trial (pid {pid}) is still running: waiting \
                 up to {} s for it to end or confirm",
                trial_exit_wait.as_secs()
              ),
            );
          }
          std::thread::sleep((deadline - now).min(Duration::from_millis(100)));
          continue;
        }
        if waiting_for.is_some() {
          log_line(
            layout,
            &format!(
              "the unconfirmed trial (pid {pid}) still runs: starting as a \
               second instance"
            ),
          );
        }
        // The trial launch is still running: this is a second instance.
        StartupAction::Continue { trial: false }
      }
      Phase::Swapped | Phase::Swapping | Phase::RollingBack => {
        if state.helper_attempts >= MAX_HELPER_ATTEMPTS {
          // Give up rather than loop: start whatever is installed.
          state.phase = Phase::Idle;
          state.last_error = Some(
            "recovery did not complete after several attempts; left as is"
              .into(),
          );
          state.cleanup = false;
          let _ = write_state(layout, &state);
          return StartupAction::Continue { trial: false };
        }
        state.helper_attempts += 1;
        // Only roll back when the attempt is recorded (no unbounded loop).
        if write_state(layout, &state).is_ok() {
          StartupAction::RollBack
        } else {
          StartupAction::Continue { trial: false }
        }
      }
    };
  }
}

/// Parse the helper's argv (`<exe> run denext-update-helper <mode> <pid>`).
pub fn parse_helper_args(args: &[String]) -> Option<(HelperMode, u32)> {
  if args.len() != 5 || args[1] != "run" || args[2] != HELPER_ARG {
    return None;
  }
  let mode = match args[3].as_str() {
    "apply" => HelperMode::Apply,
    "rollback" => HelperMode::Rollback,
    _ => return None,
  };
  Some((mode, args[4].parse().ok()?))
}

/// What the helper was started to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperMode {
  Apply,
  Rollback,
}

impl HelperMode {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Apply => "apply",
      Self::Rollback => "rollback",
    }
  }
}

/// Append a line to the helper log next to the install (the helper has no
/// console). Capped: a log over 256 KiB is truncated first.
pub fn log_line(layout: &InstallLayout, line: &str) {
  let path = layout
    .parent
    .join(format!(".{}.denext-update.log", layout.name));
  if std::fs::symlink_metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
    let _ = std::fs::remove_file(&path);
  }
  if let Ok(mut f) =
    open_private(&path, std::fs::OpenOptions::new().create(true).append(true))
  {
    let now = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map(|d| d.as_secs())
      .unwrap_or(0);
    let _ = writeln!(f, "{now} [{}] {line}", std::process::id());
  }
}

/// The helper's lock file, next to the install, so a second helper (a
/// second `applyAndRelaunch`, a watchdog retry) never runs a step
/// concurrently with the first.
pub fn helper_lock_path(layout: &InstallLayout) -> PathBuf {
  layout
    .parent
    .join(format!(".{}.denext-update.lock", layout.name))
}

/// The held helper lock: an OS lock on the lock file (`flock` on Unix,
/// `LockFileEx` on Windows, through [`std::fs::File::try_lock`]), held for
/// as long as this value lives and released by the OS however the helper
/// ends, a crash included.
///
/// The lock used to be the file's EXISTENCE, holding the helper's PID: a
/// helper that died left it behind, and the next one judged it stale by
/// whether that PID was alive, which a reused PID fooled one way and a
/// racing takeover (two helpers deleting and recreating it) the other. Now
/// only the OS lock decides, and the file is never deleted: removing a lock
/// file while another process has it open would let a third lock a new file
/// of the same name while the first still holds the old one. Its content (the
/// holder's PID) is for a person reading the directory; it is never trusted,
/// and a file this runtime can't parse is simply locked over, never deleted.
pub struct HelperLock {
  _file: std::fs::File,
}

/// Take the helper lock, unless another helper holds it.
pub fn take_helper_lock(layout: &InstallLayout) -> Option<HelperLock> {
  let path = helper_lock_path(layout);
  let mut file = match open_private(
    &path,
    std::fs::OpenOptions::new()
      .read(true)
      .write(true)
      .create(true)
      .truncate(false),
  ) {
    Ok(f) => f,
    Err(e) => {
      log_line(layout, &format!("cannot open the helper lock: {e}"));
      return None;
    }
  };
  match file.try_lock() {
    Ok(()) => {}
    Err(std::fs::TryLockError::WouldBlock) => return None,
    Err(std::fs::TryLockError::Error(e)) => {
      log_line(layout, &format!("cannot lock the helper lock: {e}"));
      return None;
    }
  }
  if file.set_len(0).is_ok() {
    let _ = write!(file, "{}", std::process::id());
  }
  Some(HelperLock { _file: file })
}

/// Whether the apply `pid` asked for is still requested (not withdrawn).
fn apply_requested(layout: &InstallLayout, pid: u32) -> bool {
  read_state(layout)
    .is_some_and(|s| s.phase == Phase::Staged && s.apply_pid == Some(pid))
}

/// What the helper re-checks about the staged app right before it swaps it
/// in (see [`run_helper`]).
pub type StagedVerifier<'a> =
  &'a dyn Fn(&InstallLayout, &UpdateState) -> Result<(), UpdateError>;

/// A verifier that accepts everything (tests of the swap mechanics).
#[cfg(test)]
pub fn accept_staged(
  _: &InstallLayout,
  _: &UpdateState,
) -> Result<(), UpdateError> {
  Ok(())
}

/// Run the helper. Returns the process exit code.
///
/// The helper is the app's own executable started from argv (`<exe> run
/// denext-update-helper <mode> <pid>`), so anyone can start it, and its
/// input is the state file next to the install, which anything running as
/// the user can write. It takes no paths: the install, `.old`, the staging
/// directory and the state, log and lock files all derive from its own
/// location, the staged app is a single plain name inside the staging
/// directory, and only paths proven to be copies of this app's install are
/// swapped or deleted. It runs no code but the app's own executable (the
/// relaunch). What a forged state could still ask for is a swap of some
/// other app tree placed in the staging directory, or a rollback to one
/// placed at `.old`: so before an apply, `verify` checks the staged app
/// again as `stage()` did (its OS code signature against the running app's
/// signer, its own version newer than the installed one and not rejected),
/// and before a rollback `verify_previous` checks the tree that would go
/// back the same way (the install marker, its embedded version equal to the
/// trial record's `from`, its OS code signature against the installed app;
/// the tree's digest must be the trial record's, see [`rollback_verified`]),
/// so the helper can't be used to put an app the updater would refuse in
/// place of a signed one (on macOS the app may modify its own bundle where
/// another program may not).
pub fn run_helper(
  layout: &InstallLayout,
  mode: HelperMode,
  pid: u32,
  verify: StagedVerifier<'_>,
  verify_previous: PreviousVerifier<'_>,
) -> i32 {
  let Some(_lock) = take_helper_lock(layout) else {
    log_line(layout, "another update helper is running; nothing to do");
    return 1;
  };
  log_line(
    layout,
    &format!("helper {} waiting for pid {pid}", mode.as_str()),
  );
  // Wait in short steps: an apply the app withdrew (its quit was refused)
  // ends the wait at once, instead of swapping whenever the app exits later.
  let deadline = Instant::now() + HELPER_WAIT;
  loop {
    if wait_for_exit(pid, Duration::from_secs(1)) {
      break;
    }
    if mode == HelperMode::Apply && !apply_requested(layout, pid) {
      log_line(layout, "the app withdrew the update; nothing changed");
      return 0;
    }
    if Instant::now() >= deadline {
      log_line(layout, "the app did not exit in time; nothing changed");
      return 1;
    }
  }
  if mode == HelperMode::Apply && !apply_requested(layout, pid) {
    log_line(layout, "the update was withdrawn before the app exited");
    return 0;
  }
  // The app's CEF subprocesses (the zygotes, the GPU process) can outlive
  // the process that was waited for by seconds, and a crashed trial's by
  // longer. Wait for every process running from the install to leave before
  // swapping. Windows refuses to rename a directory while a process holds
  // one of its files open without delete sharing (CEF opens the .pak / ICU
  // data that way), so the renames below would run out of retries. Linux
  // renames it anyway, and a process still running from the old app then
  // opens the new one's files by path (a zygote forking a GPU process that
  // loads its libraries and data). (This helper runs from the install too;
  // it is not waited for.)
  #[cfg(any(windows, target_os = "linux"))]
  if !wait_for_processes_in(&layout.install, HELPER_WAIT_INSTALL_PROCESSES) {
    log_line(
      layout,
      "processes still run from the install; trying the swap anyway",
    );
  }
  let Some(mut state) = read_state(layout) else {
    log_line(layout, "no update state for this install");
    return 1;
  };
  match mode {
    HelperMode::Apply => {
      match apply_swap_verified(layout, &mut state, verify, &no_fault) {
        Ok(()) => {
          let from = state.from.clone().unwrap_or_default();
          log_line(layout, &format!("swapped {from} -> {:?}", state.to));
          relaunch(layout, &state, Some(format!("{UPDATED_FROM_ARG}{from}")))
        }
        Err(e) => {
          log_line(layout, &format!("apply failed: {e}"));
          helper_after_failed_apply(
            layout,
            verify_previous,
            &mut |state, marker| relaunch(layout, state, marker),
          )
        }
      }
    }
    HelperMode::Rollback => helper_rollback(
      layout,
      &mut state,
      verify_previous,
      &mut |state, marker| relaunch(layout, state, marker),
    ),
  }
}

/// After a failed apply: the previous app is in place (`staged`): relaunch
/// it. A swap that could not be undone in place (`swapping`) is recovered
/// right here, as the next launch's watchdog would: there may be no app at
/// the install path to launch. Anything else (the state unreadable): leave
/// it for the next start.
fn helper_after_failed_apply(
  layout: &InstallLayout,
  verify_previous: PreviousVerifier<'_>,
  relaunch: &mut dyn FnMut(&UpdateState, Option<String>) -> i32,
) -> i32 {
  match read_state(layout) {
    Some(state) if state.phase == Phase::Staged => {
      relaunch(&state, None);
      1
    }
    Some(mut state) if state.phase == Phase::Swapping => {
      log_line(layout, "the swap was not undone: recovering now");
      helper_rollback(layout, &mut state, verify_previous, relaunch);
      1
    }
    _ => 1,
  }
}

/// The helper's rollback: check what goes back, restore and record it, log,
/// relaunch the previous app, and only then delete the failed install (best
/// effort, bounded), so a file that can't be deleted never holds up the
/// relaunch. On Windows this helper runs from the failed install's own
/// executable, which can't be deleted while it runs: the relaunched app's
/// startup cleanup removes it. A refused rollback ([`refuse_rollback`])
/// relaunches nothing: the installed app is left for the next launch.
fn helper_rollback(
  layout: &InstallLayout,
  state: &mut UpdateState,
  verify_previous: PreviousVerifier<'_>,
  relaunch: &mut dyn FnMut(&UpdateState, Option<String>) -> i32,
) -> i32 {
  match rollback_verified(layout, state, verify_previous, &no_fault) {
    Ok(rolled_back) => {
      log_line(layout, &format!("rolled back {rolled_back:?}"));
      let code =
        relaunch(state, rolled_back.map(|v| format!("{ROLLED_BACK_ARG}{v}")));
      if cfg!(windows) {
        log_line(
          layout,
          "rollback cleanup: left to the relaunched app (this helper runs \
           from the failed install)",
        );
      } else {
        remove_rollback_leftovers(layout, state);
      }
      code
    }
    Err(e) => {
      log_line(layout, &format!("rollback failed: {e}"));
      1
    }
  }
}

/// Whether the trial launch (process `pid`, started at `started`) is still
/// running. A bare PID check took any later process that reused the PID for
/// the trial, so a crashed trial was never rolled back while that process
/// lived.
fn trial_running(pid: u32, started: Option<u64>) -> bool {
  if wait_for_exit(pid, Duration::ZERO) {
    return false;
  }
  match (started, process_start_token(pid)) {
    (Some(recorded), Some(now)) => recorded == now,
    // The start time is unknown (an older state file, or the OS wouldn't
    // say): the PID alone decides, as before.
    _ => true,
  }
}

/// When process `pid` started, as an opaque token that differs between two
/// processes that held the same PID (`None`: unknown).
pub fn process_start_token(pid: u32) -> Option<u64> {
  #[cfg(target_os = "linux")]
  {
    // Field 22 of /proc/<pid>/stat: start time in clock ticks since boot.
    // The command name (field 2) may hold spaces and parentheses, so count
    // from the last ')'.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(19)?.parse().ok()
  }
  #[cfg(target_os = "macos")]
  {
    // SAFETY: proc_bsdinfo is plain old data; all-zero is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a properly sized, writable proc_bsdinfo.
    let n = unsafe {
      libc::proc_pidinfo(
        pid as libc::c_int,
        libc::PROC_PIDTBSDINFO,
        0,
        &mut info as *mut _ as *mut libc::c_void,
        size,
      )
    };
    (n == size)
      .then(|| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
  }
  #[cfg(windows)]
  {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: plain Win32 calls on out-parameters we own; the handle is
    // closed.
    unsafe {
      let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
      if h.is_null() {
        return None;
      }
      let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
      };
      let (mut created, mut exited, mut kernel, mut user) =
        (zero, zero, zero, zero);
      let ok =
        GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user);
      CloseHandle(h);
      (ok != 0).then(|| {
        (u64::from(created.dwHighDateTime) << 32)
          | u64::from(created.dwLowDateTime)
      })
    }
  }
  #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
  {
    let _ = pid;
    None
  }
}

/// Wait up to `timeout` for process `pid` to exit.
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
  #[cfg(unix)]
  {
    let deadline = Instant::now() + timeout;
    loop {
      // SAFETY: signal 0 only checks for existence.
      let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
      if !alive {
        return true;
      }
      if Instant::now() >= deadline {
        return false;
      }
      std::thread::sleep(Duration::from_millis(100));
    }
  }
  #[cfg(windows)]
  {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    // SAFETY: plain Win32 calls; the handle is closed.
    unsafe {
      let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
      if h.is_null() {
        return true; // gone (or never existed)
      }
      let r = WaitForSingleObject(h, timeout.as_millis() as u32);
      CloseHandle(h);
      r == WAIT_OBJECT_0
    }
  }
}

/// Windows: wait up to `timeout` until no process other than this one runs
/// an executable from inside `dir`. `true` when none is left.
#[cfg(windows)]
pub fn wait_for_processes_in(dir: &Path, timeout: Duration) -> bool {
  let deadline = Instant::now() + timeout;
  let prefix = windows_path_key(dir, true);
  loop {
    let running = processes_in(&prefix);
    if running.is_empty() {
      return true;
    }
    let now = Instant::now();
    let done = now >= deadline;
    // Wait on one of them (at most a second, then look again: others may
    // have started or ended meanwhile).
    let wait = if done {
      0
    } else {
      (deadline - now).as_millis().min(1000) as u32
    };
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    // SAFETY: handles opened by processes_in, each closed once.
    unsafe {
      WaitForSingleObject(running[0], wait);
      for h in running {
        CloseHandle(h);
      }
    }
    if done {
      return false;
    }
  }
}

/// Linux: wait up to `timeout` until no process other than this one runs an
/// executable from inside `dir` (an install directory, or an AppImage file:
/// the FUSE process serving a mount of it). `true` when none is left.
///
/// An AppImage helper is itself started through the image (`spawn_helper`),
/// so the type-2 AppImage runtime mounted the image again for it: that
/// mount's FUSE server runs the image file too, and lives as long as this
/// process. It is no relation of this process's by ppid (the runtime forks
/// it, libfuse's fuse_daemonize forks again and calls setsid, and the
/// runtime reaps the middle one before it execs AppRun), and it serves from
/// that fork without exec, so its command line is the runtime's own. What
/// ties it to this process is the runtime's keepalive pipe: the server holds
/// the write end, and this process (the runtime exec'd into AppRun and the
/// app) the read end. A process running `dir` itself that holds a pipe this
/// process holds is that server, and is left out. Another launch's mount
/// still counts.
///
/// A detached sidecar the app let go running across the update is left out
/// too (DENEXT.md item 501, see [`DETACHED_SIDECAR_MARKER`]): it outlives
/// the app by design, so waiting for it only held the swap for the whole
/// timeout.
#[cfg(target_os = "linux")]
pub fn wait_for_processes_in(dir: &Path, timeout: Duration) -> bool {
  let deadline = Instant::now() + timeout;
  // /proc/<pid>/exe names the executable with every symlink resolved.
  let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
  let own_pipes = linux_pipes_of("/proc/self");
  loop {
    if linux_processes_in(&dir, &own_pipes).is_empty() {
      return true;
    }
    if Instant::now() >= deadline {
      return false;
    }
    std::thread::sleep(Duration::from_millis(100));
  }
}

/// Linux: the pipes (their inode numbers) a process (`/proc/<pid>` or
/// `/proc/self`) has open; empty where its descriptors can't be read.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn linux_pipes_of(
  proc_dir: impl AsRef<Path>,
) -> std::collections::HashSet<u64> {
  let Ok(fds) = std::fs::read_dir(proc_dir.as_ref().join("fd")) else {
    return Default::default();
  };
  fds
    .flatten()
    .filter_map(|fd| std::fs::read_link(fd.path()).ok())
    .filter_map(|target| {
      target
        .to_str()?
        .strip_prefix("pipe:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
    })
    .collect()
}

/// Linux: the PIDs of the processes other than this one whose executable is
/// `dir` or inside it. The executable is `/proc/<pid>/exe`; where that can't
/// be read (a process that is not dumpable, as Chromium's sandboxed ones
/// are) and the process is this user's, the first argument of its command
/// line when that is an absolute path (with its symlinks resolved). Kernel
/// threads and zombies have neither. A process running `dir` itself (an
/// AppImage file) that holds one of `own_pipes` (the FUSE server of the
/// mount this process runs from, see [`wait_for_processes_in`]) is left
/// out, and so is a detached sidecar let go across the update
/// ([`linux_is_detached_sidecar`]).
#[cfg(target_os = "linux")]
fn linux_processes_in(
  dir: &Path,
  own_pipes: &std::collections::HashSet<u64>,
) -> Vec<u32> {
  linux_processes_in_at(Path::new("/proc"), std::process::id(), dir, own_pipes)
}

/// [`linux_processes_in`] over the process directories in `proc_root`
/// (`/proc`; a stand-in tree in the tests), leaving out `me`.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn linux_processes_in_at(
  proc_root: &Path,
  me: u32,
  dir: &Path,
  own_pipes: &std::collections::HashSet<u64>,
) -> Vec<u32> {
  use std::os::unix::ffi::OsStrExt;
  use std::os::unix::fs::MetadataExt;
  // SAFETY: geteuid has no preconditions.
  let uid = unsafe { libc::geteuid() };
  let Ok(entries) = std::fs::read_dir(proc_root) else {
    return Vec::new();
  };
  let mut out = Vec::new();
  for entry in entries.flatten() {
    let Some(pid) = entry
      .file_name()
      .to_str()
      .and_then(|name| name.parse::<u32>().ok())
    else {
      continue;
    };
    if pid == me {
      continue;
    }
    let proc_dir = entry.path();
    let exe = match std::fs::read_link(proc_dir.join("exe")) {
      // A replaced or deleted executable reads "<path> (deleted)".
      Ok(exe) => {
        let bytes = exe.as_os_str().as_bytes();
        PathBuf::from(std::ffi::OsStr::from_bytes(
          bytes.strip_suffix(b" (deleted)").unwrap_or(bytes),
        ))
      }
      Err(_) => {
        let ours = std::fs::metadata(&proc_dir).is_ok_and(|m| m.uid() == uid);
        let argv0 = ours
          .then(|| std::fs::read(proc_dir.join("cmdline")).ok())
          .flatten()
          .and_then(|cmdline| {
            let first = cmdline.split(|b| *b == 0).next()?.to_vec();
            (first.first() == Some(&b'/'))
              .then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&first)))
          });
        match argv0 {
          Some(argv0) => std::fs::canonicalize(&argv0).unwrap_or(argv0),
          None => continue,
        }
      }
    };
    if !exe.starts_with(dir) {
      continue;
    }
    if exe == dir
      && !own_pipes.is_empty()
      && !linux_pipes_of(&proc_dir).is_disjoint(own_pipes)
    {
      continue;
    }
    if linux_is_detached_sidecar(&proc_dir) {
      continue;
    }
    out.push(pid);
  }
  out
}

/// denext (DENEXT.md item 501): the variable denext's detached sidecar
/// launcher (`spawnDetachedProcess` in denext's
/// `src/desktop/sidecar-launch.ts`, `SIDECAR_DETACHED_ENV` in
/// `src/desktop/sidecar.ts`) starts a detached sidecar with, as one
/// `NAME=value` entry of its environment. Only that launcher sets it, on the
/// detached sidecar itself (the sidecar takes it out of its own environment
/// at start, so a child it starts does not inherit it). Before an update the
/// app stops every detached sidecar but the ones that survive updates
/// (`detached.keepAcrossUpdates` or a `detached.version`), which it lets go
/// running, so one still running when the helper looks is one of those.
#[cfg(any(target_os = "linux", test))]
const DETACHED_SIDECAR_MARKER: &[u8] = b"DENEXT_SIDECAR_DETACHED=1";

/// Whether `environ` (`/proc/<pid>/environ`: `NAME=value` entries, each
/// ended by a NUL) holds [`DETACHED_SIDECAR_MARKER`] as a whole entry.
#[cfg(any(target_os = "linux", test))]
fn environ_marks_detached_sidecar(environ: &[u8]) -> bool {
  environ
    .split(|b| *b == 0)
    .any(|entry| entry == DETACHED_SIDECAR_MARKER)
}

/// Linux: whether the process `proc_dir` (`/proc/<pid>`) is a detached
/// sidecar ([`DETACHED_SIDECAR_MARKER`] in the environment it was started
/// with). `/proc/<pid>/environ` is the block `execve` was given, so the
/// sidecar taking the variable out of its environment later does not change
/// it. It is readable only for this user's dumpable processes: one it can't
/// be read for is not taken for a sidecar and is waited for, as before. Not
/// a trust decision: any process of this user can carry the marker (or
/// rewrite that block), and all it gains is not being waited for; on Linux
/// the swap renames the install whether or not a process runs from it.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn linux_is_detached_sidecar(proc_dir: &Path) -> bool {
  std::fs::read(proc_dir.join("environ"))
    .is_ok_and(|environ| environ_marks_detached_sidecar(&environ))
}

/// A path as a case-insensitive comparison key: `\\?\` stripped, `/` as
/// `\`, lower-cased, and (`dir`) ending in `\`.
#[cfg(windows)]
fn windows_path_key(path: &Path, dir: bool) -> String {
  let mut s = path.to_string_lossy().replace('/', "\\");
  if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
    s = format!("\\\\{rest}");
  } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
    s = rest.to_string();
  }
  let mut s = s.to_lowercase();
  if dir && !s.ends_with('\\') {
    s.push('\\');
  }
  s
}

/// Handles (SYNCHRONIZE) of the processes other than this one whose
/// executable is under `prefix` (a [`windows_path_key`] of a directory).
#[cfg(windows)]
fn processes_in(prefix: &str) -> Vec<windows_sys::Win32::Foundation::HANDLE> {
  use windows_sys::Win32::Foundation::CloseHandle;
  use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
  use windows_sys::Win32::System::Diagnostics::ToolHelp::CreateToolhelp32Snapshot;
  use windows_sys::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W;
  use windows_sys::Win32::System::Diagnostics::ToolHelp::Process32FirstW;
  use windows_sys::Win32::System::Diagnostics::ToolHelp::Process32NextW;
  use windows_sys::Win32::System::Diagnostics::ToolHelp::TH32CS_SNAPPROCESS;
  use windows_sys::Win32::System::Threading::OpenProcess;
  use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
  use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
  use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
  let me = std::process::id();
  let mut out = Vec::new();
  // SAFETY: a process snapshot walked with a correctly sized entry; every
  // handle is closed or returned.
  unsafe {
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap == INVALID_HANDLE_VALUE {
      return out;
    }
    let mut entry: PROCESSENTRY32W = std::mem::zeroed();
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut more = Process32FirstW(snap, &mut entry) != 0;
    while more {
      let pid = entry.th32ProcessID;
      if pid != 0 && pid != me {
        let h = OpenProcess(
          PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
          0,
          pid,
        );
        if !h.is_null() {
          let mut buf = vec![0u16; 32768];
          let mut len = buf.len() as u32;
          let inside =
            QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0
              && windows_path_key(
                Path::new(&String::from_utf16_lossy(&buf[..len as usize])),
                false,
              )
              .starts_with(prefix);
          if inside {
            out.push(h);
          } else {
            CloseHandle(h);
          }
        }
      }
      more = Process32NextW(snap, &mut entry) != 0;
    }
    CloseHandle(snap);
  }
  out
}

/// Whether `exe` is the executable of a Windows app on laufey's `cef`
/// backend: CEF's bootstrap, with CEF's support files (`libcef.dll`) next to
/// it. The bootstrap moves a browser-type process (the app, a headless
/// worker) to the executable's directory, so whoever starts one passes the
/// working directory it should have in `LAUFEY_CWD`, which laufey's host
/// changes back to. Every other executable (the webview backend, macOS,
/// Linux) keeps the working directory it is started in and gets no
/// `LAUFEY_CWD`.
pub fn is_windows_cef_executable(exe: &Path) -> bool {
  cfg!(windows)
    && exe
      .parent()
      .is_some_and(|dir| dir.join("libcef.dll").is_file())
}

/// Start `program` detached from this process (its own process group /
/// no console, outliving us), with the working directory `cwd`.
pub fn spawn_detached(
  program: &Path,
  args: &[String],
  cwd: &Path,
  env: &[(&str, Option<&str>)],
) -> std::io::Result<()> {
  let mut cmd = std::process::Command::new(program);
  cmd
    .args(args)
    .current_dir(cwd)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
  for (k, v) in env {
    match v {
      Some(v) => cmd.env(k, v),
      None => cmd.env_remove(k),
    };
  }
  #[cfg(unix)]
  {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
    // Linux: the process gets no descriptor of this one beyond stdio. An
    // AppImage app holds its mount's keepalive pipe (the AppImage runtime
    // doesn't make it close-on-exec): handed down, it would keep that
    // mount's FUSE server, which runs the image file, alive for as long as
    // the helper or the relaunched app runs, so the helper's wait for the
    // install's processes would wait for itself.
    #[cfg(target_os = "linux")]
    // SAFETY: the closure only makes async-signal-safe calls
    // (`mark_descriptors_close_on_exec`).
    unsafe {
      cmd.pre_exec(|| {
        mark_descriptors_close_on_exec();
        Ok(())
      });
    }
    cmd.spawn().map(|_| ())
  }
  #[cfg(windows)]
  {
    use std::os::windows::process::CommandExt;
    // The `cef` backend's executable is CEF's bootstrap, which moves the
    // process to the executable's directory: inside the install, which the
    // helper then can't rename. laufey's host changes back to the directory
    // this names (and removes the variable).
    if is_windows_cef_executable(program) {
      cmd.env("LAUFEY_CWD", cwd);
    }
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    cmd.creation_flags(
      DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB,
    );
    // Rust's spawn hands the child every inheritable handle in the process:
    // never while a `Deno.Command` spawn holds its child's pipe ends, which
    // this long-lived helper would otherwise keep open.
    deno_process::with_exclusive_inheritance(|| match cmd.spawn() {
      Ok(_) => Ok(()),
      // A job that forbids breakaway: start inside it instead.
      Err(_) => {
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        cmd.spawn().map(|_| ())
      }
    })
  }
}

/// Linux, in a forked child before exec: every descriptor above stderr
/// close-on-exec. `close_range(CLOSE_RANGE_CLOEXEC)` (Linux 5.11), else
/// `fcntl` on each one below the descriptor limit. Only async-signal-safe
/// calls; std's own exec-error pipe is close-on-exec already.
#[cfg(target_os = "linux")]
fn mark_descriptors_close_on_exec() {
  const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
  // SAFETY: close_range with CLOSE_RANGE_CLOEXEC closes nothing; it only
  // sets a flag.
  let r = unsafe {
    libc::syscall(
      libc::SYS_close_range,
      3 as libc::c_uint,
      libc::c_uint::MAX,
      CLOSE_RANGE_CLOEXEC,
    )
  };
  if r == 0 {
    return;
  }
  let mut limit = libc::rlimit {
    rlim_cur: 0,
    rlim_max: 0,
  };
  // SAFETY: getrlimit writes the struct it is given.
  let max = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0
  {
    limit.rlim_cur.min(1 << 16) as libc::c_int
  } else {
    1024
  };
  for fd in 3..max {
    // SAFETY: fcntl on a descriptor that may not be open fails with EBADF.
    unsafe {
      let flags = libc::fcntl(fd, libc::F_GETFD);
      if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
        libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
      }
    }
  }
}

/// Start the helper (`<exe> run denext-update-helper <mode> <our pid>`): the
/// installed executable (an AppImage's file, not its mount), working
/// directory the install's parent. It must not be handed to the running app
/// as a second instance: every laufey host runs a `run <script>` launch
/// headless before its single-instance check (a launch file that pins the
/// app id makes laufey ignore LAUFEY_SINGLE_INSTANCE, which is set here only
/// for an app without one).
pub fn spawn_helper(
  layout: &InstallLayout,
  mode: HelperMode,
) -> std::io::Result<()> {
  // An app the kernel sandbox holds can't start a helper that replaces its
  // install: a child inherits the sandbox. Its outside helper, forked
  // before the sandbox applied, starts the same command (fixed then, for
  // this install) instead.
  if let Some(spawn) = OUTSIDE_SPAWNER.get() {
    return spawn(mode);
  }
  let exe = layout.exe();
  // Every host finds the runtime the installed app ships (a macOS bundle's
  // `libruntime.dylib`, the `<App>.dll` (`<App>.runtime.dll` behind CEF's
  // bootstrap) / `<App>.so` next to the executable)
  // for a headless launch too, and a packaged host ignores
  // LAUFEY_RUNTIME_PATH, so the helper needs no pointer to it.
  let (args, env) = helper_command(mode, std::process::id());
  let env: Vec<(&str, Option<&str>)> =
    env.iter().map(|(k, v)| (*k, Some(*v))).collect();
  spawn_detached(&exe, &args, &layout.parent, &env)
}

/// How a confined app starts the helper (see [`spawn_helper`]).
type OutsideSpawner =
  Box<dyn Fn(HelperMode) -> std::io::Result<()> + Send + Sync>;

static OUTSIDE_SPAWNER: std::sync::OnceLock<OutsideSpawner> =
  std::sync::OnceLock::new();

/// Makes [`spawn_helper`] start the helper through `spawn` (the app's
/// outside helper, DENEXT.md item 504). The first call wins.
pub fn set_outside_spawner(spawn: OutsideSpawner) {
  let _ = OUTSIDE_SPAWNER.set(spawn);
}

/// The helper's arguments (after the executable) for the app `pid`, and
/// the variables its environment adds: what [`spawn_helper`] runs, and what
/// a confined app fixes for its outside helper before it confines itself.
pub fn helper_command(
  mode: HelperMode,
  pid: u32,
) -> (Vec<String>, [(&'static str, &'static str); 1]) {
  (
    vec![
      "run".into(),
      HELPER_ARG.into(),
      mode.as_str().into(),
      pid.to_string(),
    ],
    [("LAUFEY_SINGLE_INSTANCE", "0")],
  )
}

/// The runtime library a macOS bundle's host loads, in the host's own search
/// order: `Contents/Frameworks/libruntime.dylib`, then
/// `Contents/MacOS/libruntime.dylib` (`exe` is `Contents/MacOS/<exe>`).
pub fn bundle_runtime_path(exe: &Path) -> Option<PathBuf> {
  let macos = exe.parent()?;
  let candidates = [
    macos.parent()?.join("Frameworks").join("libruntime.dylib"),
    macos.join("libruntime.dylib"),
  ];
  candidates.into_iter().find(|p| p.is_file())
}

/// Relaunch the installed app with the recorded arguments plus `marker`.
fn relaunch(
  layout: &InstallLayout,
  state: &UpdateState,
  marker: Option<String>,
) -> i32 {
  let args = relaunch_argv(&state.relaunch_args, marker);
  let env = [("LAUFEY_SINGLE_INSTANCE", None)];
  let r = if layout.kind == InstallKind::MacBundle {
    // Through LaunchServices, so the bundle's LSEnvironment and activation
    // apply as for any launch.
    let mut open_args = vec![
      "-n".to_string(),
      layout.install.to_string_lossy().into_owned(),
    ];
    if !args.is_empty() {
      open_args.push("--args".into());
      open_args.extend(args);
    }
    spawn_detached(Path::new("/usr/bin/open"), &open_args, &layout.parent, &env)
  } else {
    spawn_detached(&layout.exe(), &args, &layout.parent, &env)
  };
  match r {
    Ok(()) => 0,
    Err(e) => {
      log_line(layout, &format!("relaunch failed: {e}"));
      1
    }
  }
}

/// The relaunch arguments: the recorded ones without old markers, and
/// `marker` before a `--` (where `split_launch_markers` reads markers; after
/// it every argument is positional), else at the end.
fn relaunch_argv(recorded: &[String], marker: Option<String>) -> Vec<String> {
  let mut args: Vec<String> = Vec::with_capacity(recorded.len() + 1);
  let mut options_ended = false;
  for a in recorded {
    if !options_ended && a == "--" {
      options_ended = true;
    } else if !options_ended && is_update_marker(a) {
      continue;
    }
    args.push(a.clone());
  }
  if let Some(marker) = marker {
    let at = args.iter().position(|a| a == "--").unwrap_or(args.len());
    args.insert(at, marker);
  }
  args
}

/// Whether `arg` is one of the updater's relaunch markers.
pub fn is_update_marker(arg: &str) -> bool {
  arg.starts_with(UPDATED_FROM_ARG) || arg.starts_with(ROLLED_BACK_ARG)
}

#[cfg(test)]
mod tests {
  use super::super::treecheck::tests as treecheck_tests;
  use super::*;

  /// Only a Windows executable with CEF's files next to it (CEF's bootstrap)
  /// is handed `LAUFEY_CWD`.
  #[test]
  fn only_a_windows_cef_executable_needs_laufey_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("App.exe");
    std::fs::write(&exe, b"").unwrap();
    assert!(!is_windows_cef_executable(&exe));
    std::fs::write(tmp.path().join("libcef.dll"), b"").unwrap();
    assert_eq!(is_windows_cef_executable(&exe), cfg!(windows));
  }

  #[test]
  fn relaunch_puts_the_marker_before_the_terminator() {
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let marker = || Some(format!("{UPDATED_FROM_ARG}1.0.0"));
    assert_eq!(
      relaunch_argv(&a(&["--", "acme://x"]), marker()),
      a(&["--denext-updated-from=1.0.0", "--", "acme://x"])
    );
    assert_eq!(
      relaunch_argv(&a(&["--denext-update-rolled-back=2", "f.txt"]), marker()),
      a(&["f.txt", "--denext-updated-from=1.0.0"])
    );
    // A positional argument after `--` is kept as it is.
    assert_eq!(
      relaunch_argv(&a(&["--", "--denext-updated-from=x"]), None),
      a(&["--", "--denext-updated-from=x"])
    );
  }

  /// The helper's wait for processes running from the install: a process
  /// started from a copy of a system executable in a scratch directory keeps
  /// the wait from finishing until it exits; one elsewhere does not count.
  #[cfg(windows)]
  #[test]
  fn waits_for_processes_running_from_the_install() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let system = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into());
    let ping = dir.join("ping.exe");
    std::fs::copy(Path::new(&system).join("System32").join("ping.exe"), &ping)
      .unwrap();
    assert!(wait_for_processes_in(&dir, Duration::ZERO));
    let mut child = std::process::Command::new(&ping)
      .args(["-n", "4", "127.0.0.1"])
      .stdout(std::process::Stdio::null())
      .spawn()
      .unwrap();
    // canonicalize gives the `\\?\` form (as an install path is); the plain
    // form names the same directory.
    let plain = PathBuf::from(
      dir
        .to_string_lossy()
        .trim_start_matches("\\\\?\\")
        .to_string(),
    );
    assert!(!wait_for_processes_in(&dir, Duration::from_millis(300)));
    assert!(!wait_for_processes_in(&plain, Duration::from_millis(300)));
    assert!(wait_for_processes_in(&dir, Duration::from_secs(30)));
    child.wait().unwrap();
    assert_eq!(
      windows_path_key(Path::new("\\\\?\\C:\\A/b"), true),
      "c:\\a\\b\\"
    );
  }

  /// The Linux helper's wait for processes running from the install: a
  /// process started from a copy of a system executable in a scratch
  /// directory keeps the wait from finishing until it exits (also when the
  /// directory is named through a symlink); one elsewhere does not count,
  /// and neither does this process.
  #[cfg(target_os = "linux")]
  #[test]
  fn waits_for_processes_running_from_the_install_linux() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("App");
    std::fs::create_dir(&dir).unwrap();
    let link = tmp.path().join("AppLink");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    let sleep = dir.join("sleep");
    std::fs::copy(which_sleep(), &sleep).unwrap();
    assert!(wait_for_processes_in(&dir, Duration::ZERO));
    // A process elsewhere (the system's own sleep) does not count.
    let mut elsewhere = std::process::Command::new(which_sleep())
      .arg("30")
      .spawn()
      .unwrap();
    wait_until_running(&elsewhere, &which_sleep());
    assert!(wait_for_processes_in(&dir, Duration::from_millis(300)));
    elsewhere.kill().unwrap();
    elsewhere.wait().unwrap();
    let mut child = spawn_retrying(std::process::Command::new(&sleep).arg("2"));
    wait_until_running(&child, &sleep);
    assert!(!wait_for_processes_in(&dir, Duration::from_millis(300)));
    assert!(!wait_for_processes_in(&link, Duration::from_millis(300)));
    let started = Instant::now();
    assert!(wait_for_processes_in(&dir, Duration::from_secs(30)));
    // It waited for the process to end, not for the timeout.
    assert!(started.elapsed() < Duration::from_secs(20));
    child.wait().unwrap();
    // A process whose executable was deleted ("<path> (deleted)") still
    // counts.
    let mut child = spawn_retrying(std::process::Command::new(&sleep).arg("2"));
    wait_until_running(&child, &sleep);
    std::fs::remove_file(&sleep).unwrap();
    assert!(!wait_for_processes_in(&dir, Duration::from_millis(300)));
    assert!(wait_for_processes_in(&dir, Duration::from_secs(30)));
    child.wait().unwrap();
  }

  /// DENEXT.md item 501: the marker is one whole `NAME=value` entry of the
  /// NUL-separated block, with exactly the value `1`.
  #[test]
  fn the_detached_sidecar_marker_is_a_whole_environ_entry() {
    assert!(environ_marks_detached_sidecar(
      b"DENEXT_SIDECAR_DETACHED=1\0"
    ));
    assert!(environ_marks_detached_sidecar(
      b"HOME=/home/u\0DENEXT_SIDECAR_DETACHED=1\0PATH=/usr/bin\0"
    ));
    // No trailing NUL (a block cut short) still names it.
    assert!(environ_marks_detached_sidecar(
      b"A=b\0DENEXT_SIDECAR_DETACHED=1"
    ));
    for not_marked in [
      &b""[..],
      b"\0",
      b"HOME=/home/u\0",
      b"DENEXT_SIDECAR_DETACHED=0\0",
      b"DENEXT_SIDECAR_DETACHED=\0",
      b"DENEXT_SIDECAR_DETACHED=11\0",
      b"DENEXT_SIDECAR_DETACHED=1 \0",
      b"XDENEXT_SIDECAR_DETACHED=1\0",
      b"DENEXT_SIDECAR_CHILD=srv\0",
      b"FOO=DENEXT_SIDECAR_DETACHED=1\0",
    ] {
      assert!(
        !environ_marks_detached_sidecar(not_marked),
        "{}",
        String::from_utf8_lossy(not_marked)
      );
    }
  }

  /// DENEXT.md item 501: the Linux scan over a stand-in `/proc`: a process
  /// running from the install with the marker in its environment is left
  /// out; one without it (or with another value), or whose environment
  /// can't be read, still counts; one running from elsewhere never does,
  /// marker or not; and neither does this process.
  #[cfg(unix)]
  #[test]
  fn the_install_scan_leaves_out_detached_sidecars() {
    let tmp = tempfile::tempdir().unwrap();
    let install = tmp.path().join("App");
    std::fs::create_dir_all(install.join("bin")).unwrap();
    let app = install.join("bin").join("app");
    std::fs::write(&app, b"").unwrap();
    let elsewhere = tmp.path().join("other");
    std::fs::write(&elsewhere, b"").unwrap();
    let proc_root = tmp.path().join("proc");
    let marked: &[u8] = b"HOME=/h\0DENEXT_SIDECAR_DETACHED=1\0";
    let fake = |pid: u32, exe: &Path, environ: Option<&[u8]>| {
      let dir = proc_root.join(pid.to_string());
      std::fs::create_dir_all(&dir).unwrap();
      std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
      if let Some(environ) = environ {
        std::fs::write(dir.join("environ"), environ).unwrap();
      }
    };
    // The surviving sidecar: left out.
    fake(100, &app, Some(marked));
    // The app's other processes: counted.
    fake(101, &app, Some(b"HOME=/h\0"));
    fake(102, &app, Some(b"DENEXT_SIDECAR_DETACHED=0\0"));
    fake(103, &app, None);
    // A sidecar whose executable was replaced still is one.
    let deleted = PathBuf::from(format!("{} (deleted)", app.display()));
    fake(104, &deleted, Some(marked));
    // Elsewhere: never counted.
    fake(105, &elsewhere, Some(marked));
    fake(106, &elsewhere, Some(b""));
    // This process: never counted.
    fake(107, &app, Some(b""));
    // Not a process directory.
    std::fs::create_dir_all(proc_root.join("self")).unwrap();
    let mut found =
      linux_processes_in_at(&proc_root, 107, &install, &Default::default());
    found.sort_unstable();
    assert_eq!(found, vec![101, 102, 103]);
    assert!(linux_is_detached_sidecar(&proc_root.join("100")));
    assert!(!linux_is_detached_sidecar(&proc_root.join("101")));
    assert!(!linux_is_detached_sidecar(&proc_root.join("103")));
  }

  /// DENEXT.md item 501, on the real `/proc`: a process started from the
  /// install with `DENEXT_SIDECAR_DETACHED=1` (as denext's detached launcher
  /// starts one) does not hold the helper's wait; the same program started
  /// without it does. Each is looked for once it runs the copy
  /// ([`wait_until_running`]): before that, the plain one was missed and the
  /// sidecar's check passed whatever its environment.
  #[cfg(target_os = "linux")]
  #[test]
  fn a_detached_sidecar_does_not_hold_the_wait_linux() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("App");
    std::fs::create_dir(&dir).unwrap();
    let sleep = dir.join("sleep");
    std::fs::copy(which_sleep(), &sleep).unwrap();
    let mut sidecar = spawn_retrying(
      std::process::Command::new(&sleep)
        .arg("30")
        .env("DENEXT_SIDECAR_DETACHED", "1"),
    );
    wait_until_running(&sidecar, &sleep);
    let started = Instant::now();
    assert!(wait_for_processes_in(&dir, Duration::from_secs(10)));
    assert!(started.elapsed() < Duration::from_secs(5));
    let mut plain =
      spawn_retrying(std::process::Command::new(&sleep).arg("30"));
    wait_until_running(&plain, &sleep);
    assert!(!wait_for_processes_in(&dir, Duration::from_millis(300)));
    plain.kill().unwrap();
    plain.wait().unwrap();
    sidecar.kill().unwrap();
    sidecar.wait().unwrap();
  }

  /// The helper's own AppImage mount, as the type-2 runtime leaves it: a
  /// FUSE server that runs the image file, orphaned (no ppid link to the
  /// helper), with the runtime's own argv (it serves from a fork, without
  /// exec) and the keepalive pipe the helper holds the other end of. It must
  /// not hold the wait; another launch's server (no pipe shared) does. The
  /// stand-ins: a shell copied to the image's path, its stdin a pipe from
  /// this process, and one with nothing shared.
  #[cfg(target_os = "linux")]
  #[test]
  fn the_helpers_own_fuse_server_does_not_hold_the_wait_linux() {
    use std::process::Stdio;
    let tmp = tempfile::tempdir().unwrap();
    let tmp_path = std::fs::canonicalize(tmp.path()).unwrap();
    let image = tmp_path.join("App.AppImage");
    std::fs::copy(which_sh(), &image).unwrap();
    // Each holds no descriptor of this process's beyond stdio (as the helper
    // and its server hold none of the app's: spawn_detached), not a pipe the
    // test harness left open (cargo's jobserver), which both would share.
    let spawn = |stdin: Stdio| {
      use std::os::unix::process::CommandExt;
      let mut cmd = std::process::Command::new(&image);
      cmd
        .args(["-c", "sleep 30; :"])
        .stdin(stdin)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
      // SAFETY: only async-signal-safe calls.
      unsafe {
        cmd.pre_exec(|| {
          mark_descriptors_close_on_exec();
          Ok(())
        });
      }
      spawn_retrying(&mut cmd)
    };
    let mut own = spawn(Stdio::piped());
    let mut other = spawn(Stdio::null());
    // Until they have exec'd, /proc/<pid>/exe is this test binary.
    let started = Instant::now();
    for pid in [own.id(), other.id()] {
      while std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .as_deref()
        != Some(image.as_path())
      {
        assert!(started.elapsed() < Duration::from_secs(10), "never ran");
        std::thread::sleep(Duration::from_millis(20));
      }
    }
    // Another launch's server holds the wait.
    assert!(!wait_for_processes_in(&image, Duration::from_millis(300)));
    other.kill().unwrap();
    other.wait().unwrap();
    // The helper's own does not.
    assert!(wait_for_processes_in(&image, Duration::from_secs(3)));
    assert!(own.try_wait().unwrap().is_none(), "the server is still up");
    own.kill().unwrap();
    own.wait().unwrap();
  }

  /// A process started detached (the helper, the relaunch) inherits none of
  /// this process's descriptors beyond stdio: an AppImage app's is the
  /// keepalive pipe of the FUSE server of its mount, which would then stay
  /// mounted (its server running the image, holding the helper's wait) for
  /// as long as the helper and the relaunched app run.
  #[cfg(target_os = "linux")]
  #[test]
  fn spawn_detached_hands_down_no_descriptors_linux() {
    use std::os::fd::AsRawFd;
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("fds");
    let null = std::fs::File::open("/dev/null").unwrap();
    // SAFETY: F_DUPFD duplicates an open descriptor; the copy is not
    // close-on-exec.
    let fd = unsafe { libc::fcntl(null.as_raw_fd(), libc::F_DUPFD, 900) };
    assert!(fd >= 900);
    spawn_detached(
      &which_sh(),
      &[
        "-c".into(),
        "ls /proc/self/fd > \"$0.tmp\" && mv \"$0.tmp\" \"$0\"".into(),
        out.to_string_lossy().into_owned(),
      ],
      tmp.path(),
      &[],
    )
    .unwrap();
    let started = Instant::now();
    while !out.exists() {
      assert!(started.elapsed() < Duration::from_secs(10), "never ran");
      std::thread::sleep(Duration::from_millis(20));
    }
    // SAFETY: `fd` is the descriptor F_DUPFD returned above.
    unsafe { libc::close(fd) };
    let listing = std::fs::read_to_string(&out).unwrap();
    let fds: Vec<&str> = listing.split_whitespace().collect();
    assert!(fds.contains(&"1"), "{fds:?}");
    assert!(!fds.contains(&fd.to_string().as_str()), "{fds:?}");
  }

  /// Spawns a just-written executable. Another test thread that forks while
  /// the copy's write descriptor is open leaves it open in the child for a
  /// moment, so the exec fails `ETXTBSY` ("Text file busy"); retry that
  /// (bounded, like `ext/process`'s spawn) instead of failing the test.
  #[cfg(target_os = "linux")]
  fn spawn_retrying(cmd: &mut std::process::Command) -> std::process::Child {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut delay = Duration::from_millis(1);
    loop {
      match cmd.spawn() {
        Err(e)
          if e.kind() == std::io::ErrorKind::ExecutableFileBusy
            && Instant::now() < deadline =>
        {
          std::thread::sleep(delay);
          delay = (delay * 2).min(Duration::from_millis(250));
        }
        other => return other.unwrap(),
      }
    }
  }

  /// Waits until `child` runs `exe`. `Command::spawn` returns as soon as the
  /// child's exec is under way, not done: glibc's `posix_spawn` is a
  /// `CLONE_VFORK` clone, and the kernel wakes the parent (`exec_mmap`'s
  /// `exec_mm_release`) before it switches the child to its new memory. Until
  /// the switch, `/proc/<pid>/exe` and `/proc/<pid>/environ` are still the
  /// spawning test binary's, so a scan made at once doesn't see the process
  /// as running from the install at all.
  #[cfg(target_os = "linux")]
  fn wait_until_running(child: &std::process::Child, exe: &Path) {
    let exe = std::fs::canonicalize(exe).unwrap();
    let link = format!("/proc/{}/exe", child.id());
    let started = Instant::now();
    while std::fs::read_link(&link).ok().as_deref() != Some(exe.as_path()) {
      assert!(
        started.elapsed() < Duration::from_secs(10),
        "{} never ran",
        exe.display()
      );
      std::thread::sleep(Duration::from_millis(5));
    }
  }

  #[cfg(target_os = "linux")]
  fn which_sh() -> PathBuf {
    ["/usr/bin/sh", "/bin/sh"]
      .iter()
      .map(PathBuf::from)
      .find(|p| p.is_file())
      .expect("sh(1)")
  }

  #[cfg(target_os = "linux")]
  fn which_sleep() -> PathBuf {
    ["/usr/bin/sleep", "/bin/sleep"]
      .iter()
      .map(PathBuf::from)
      .find(|p| p.is_file())
      .expect("sleep(1)")
  }

  fn exchange_supported(dir: &Path) -> bool {
    let a = dir.join(".xa");
    let b = dir.join(".xb");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    let ok = exchange(&a, &b).unwrap_or(false);
    std::fs::remove_dir(&a).unwrap();
    std::fs::remove_dir(&b).unwrap();
    ok
  }

  struct Fixture {
    _tmp: tempfile::TempDir,
    layout: InstallLayout,
  }

  /// The fixture's executable, as the platform's packager names it.
  const FIXTURE_EXE: &str = if cfg!(windows) { "App.exe" } else { "app" };

  /// An install `App` holding `version`, and a staged `App` holding `new`.
  /// Each holds the main executable as a PE image without a tree manifest
  /// (a Windows app from before the manifest): the apply path's Windows tree
  /// check reads both the installed and the staged one.
  fn fixture(staged: Option<&str>) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let parent = std::fs::canonicalize(tmp.path()).unwrap();
    let install = parent.join("App");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("version"), "1.0.0").unwrap();
    std::fs::write(install.join(super::super::layout::INSTALL_MARKER), "{}")
      .unwrap();
    std::fs::write(install.join(FIXTURE_EXE), treecheck_tests::minimal_pe())
      .unwrap();
    let layout = InstallLayout {
      kind: InstallKind::AppDir,
      install,
      parent,
      name: "App".into(),
      exe_rel: PathBuf::from(FIXTURE_EXE),
    };
    let mut state = UpdateState::new(&layout);
    if let Some(v) = staged {
      make_private_staging(&layout);
      let dir = layout.extract_dir().join("App");
      std::fs::create_dir_all(&dir).unwrap();
      std::fs::write(dir.join("version"), v).unwrap();
      std::fs::write(dir.join(super::super::layout::INSTALL_MARKER), "{}")
        .unwrap();
      std::fs::write(dir.join(FIXTURE_EXE), treecheck_tests::minimal_pe())
        .unwrap();
      state.staged_digest = Some(tree_digest(&dir).unwrap());
      state.phase = Phase::Staged;
      state.from = Some("1.0.0".into());
      state.to = Some(v.into());
      state.entry = Some("App".into());
    }
    write_state(&layout, &state).unwrap();
    Fixture { _tmp: tmp, layout }
  }

  /// The staging directory as `begin()` creates it: owned by this user,
  /// private to it (0700).
  fn make_private_staging(l: &InstallLayout) {
    std::fs::create_dir_all(l.staging_dir()).unwrap();
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      std::fs::set_permissions(
        l.staging_dir(),
        std::fs::Permissions::from_mode(0o700),
      )
      .unwrap();
    }
  }

  /// Plant `version` as a marked app tree at `dir` (what another user with
  /// write access to the install's parent could put there).
  fn plant_app(dir: &Path, version: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("version"), version).unwrap();
    std::fs::write(dir.join(super::super::layout::INSTALL_MARKER), "{}")
      .unwrap();
  }

  /// What the apply writes into the staging directory last before its swap
  /// (see `TrialRecord`), for the tests that simulate an interrupted swap by
  /// hand.
  fn write_fixture_trial_record(l: &InstallLayout) {
    let s = read_state(l).unwrap();
    let record = TrialRecord {
      schema: TRIAL_RECORD_SCHEMA,
      from: "1.0.0".into(),
      to: s.to.clone(),
      previous_digest: tree_digest(&l.install).unwrap(),
    };
    std::fs::write(
      l.staging_dir().join(TRIAL_RECORD),
      serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
  }

  /// Point the recorded trial at a process that has exited.
  fn mark_trial_exited(l: &InstallLayout) {
    let mut child = if cfg!(windows) {
      std::process::Command::new("cmd")
        .args(["/C", "exit 0"])
        .spawn()
    } else {
      std::process::Command::new("true").spawn()
    }
    .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    let mut s = read_state(l).unwrap();
    s.trial_pid = Some(pid);
    write_state(l, &s).unwrap();
  }

  fn installed(l: &InstallLayout) -> String {
    std::fs::read_to_string(l.install.join("version")).unwrap()
  }

  #[test]
  fn the_state_file_reads_across_versions() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let path = l.state_path();
    let mut json: serde_json::Value =
      serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    // A field a newer version added, and one an older version didn't write:
    // the state still reads (it used to be dropped as unreadable).
    json["someFutureField"] = serde_json::json!({ "x": 1 });
    json.as_object_mut().unwrap().remove("trialStarted");
    json.as_object_mut().unwrap().remove("lastError");
    json["rejected"] = serde_json::json!("3.0.0");
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let s = read_state(l).expect("readable");
    assert_eq!(s.rejected.as_deref(), Some("3.0.0"));
    assert_eq!(s.trial_started, None);
    // The single `rejected` an older runtime wrote is part of the set.
    assert_eq!(s.all_rejected(), vec!["3.0.0".to_string()]);
    // A field this version does not know survives its write.
    write_state(l, &s).unwrap();
    let json: serde_json::Value =
      serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["someFutureField"], serde_json::json!({ "x": 1 }));
  }

  #[test]
  fn rejected_versions_are_a_bounded_set() {
    let f = fixture(None);
    let mut s = UpdateState::new(&f.layout);
    s.rejected = Some("1.5.0".into()); // what an older runtime wrote
    s.reject("2.0.0");
    s.reject("3.0.0");
    s.reject("2.0.0"); // again: moved to the end, not duplicated
    assert_eq!(s.all_rejected(), vec!["1.5.0", "3.0.0", "2.0.0"]);
    assert_eq!(s.rejected.as_deref(), Some("2.0.0"));
    for i in 0..(MAX_REJECTED + 5) {
      s.reject(&format!("9.0.{i}"));
    }
    assert_eq!(s.all_rejected().len(), MAX_REJECTED);
    assert_eq!(
      s.all_rejected().first().map(String::as_str),
      Some("9.0.5"),
      "the oldest are dropped first"
    );
    // Confirming a version forgets the rejected ones it makes moot and keeps
    // the newer ones.
    let mut s = UpdateState::new(&f.layout);
    for v in ["1.5.0", "2.0.0", "3.0.0", "not-a-version"] {
      s.reject(v);
    }
    s.forget_rejected_up_to("2.0.0");
    assert_eq!(s.all_rejected(), vec!["3.0.0"]);
    assert_eq!(s.rejected.as_deref(), Some("3.0.0"));
    s.forget_rejected_up_to("3.0.0");
    assert!(s.all_rejected().is_empty());
    assert_eq!(s.rejected, None);
  }

  #[test]
  fn confirm_keeps_newer_rejected_versions_and_the_sequence() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    s.reject("1.5.0");
    s.reject("4.0.0");
    s.manifest_sequence = Some(77);
    write_state(l, &s).unwrap();
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert!(confirm(l).unwrap());
    let s = read_state(l).unwrap();
    assert_eq!(s.all_rejected(), vec!["4.0.0"]);
    assert_eq!(s.manifest_sequence, Some(77));
  }

  /// confirm() on the JavaScript thread: `.old` is renamed away before it
  /// returns (deleted in the background); what can't be moved now, or isn't
  /// provably this app's, stays with `cleanup` set for the next start.
  #[test]
  fn confirm_without_waiting_moves_the_previous_app_at_once() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert!(l.old_path().exists());
    let mut s = mark_confirmed(l).unwrap().expect("a swapped update");
    cleanup_without_waiting(l, &mut s);
    assert!(!l.old_path().exists());
    assert!(!read_state(l).unwrap().cleanup);
    assert_eq!(installed(l), "2.0.0");

    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    std::fs::remove_file(
      l.old_path().join(super::super::layout::INSTALL_MARKER),
    )
    .unwrap();
    let mut s = mark_confirmed(l).unwrap().unwrap();
    cleanup_without_waiting(l, &mut s);
    assert!(l.old_path().exists(), "not provably ours: left in place");
    assert!(read_state(l).unwrap().cleanup);
  }

  #[test]
  fn the_manifest_sequence_only_grows() {
    let f = fixture(None);
    let l = &f.layout;
    record_manifest_sequence(l, Some(5)).unwrap();
    assert_eq!(read_state(l).unwrap().manifest_sequence, Some(5));
    record_manifest_sequence(l, Some(3)).unwrap();
    record_manifest_sequence(l, None).unwrap();
    assert_eq!(read_state(l).unwrap().manifest_sequence, Some(5));
    record_manifest_sequence(l, Some(9)).unwrap();
    assert_eq!(read_state(l).unwrap().manifest_sequence, Some(9));
    // A new stage keeps it (and the rejected set).
    let mut s = read_state(l).unwrap();
    s.reject("3.0.0");
    let fresh = UpdateState::carried_from(l, Some(s));
    assert_eq!(fresh.manifest_sequence, Some(9));
    assert_eq!(fresh.all_rejected(), vec!["3.0.0"]);
    assert_eq!(fresh.phase, Phase::Idle);
  }

  #[cfg(unix)]
  #[test]
  fn state_and_log_never_follow_a_symlink() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let elsewhere = l.parent.join("elsewhere.json");
    std::fs::rename(l.state_path(), &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, l.state_path()).unwrap();
    // A state file reached through a symlink is not read...
    assert!(read_state(l).is_none());
    // ...and a log planted as a symlink is not written through.
    let log = l.parent.join(format!(".{}.denext-update.log", l.name));
    let target = l.parent.join("victim");
    std::fs::write(&target, b"keep").unwrap();
    std::os::unix::fs::symlink(&target, &log).unwrap();
    log_line(l, "hello");
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    // Writing the state replaces the link itself, never its target.
    let s = UpdateState::new(l);
    write_state(l, &s).unwrap();
    assert!(
      !std::fs::symlink_metadata(l.state_path())
        .unwrap()
        .file_type()
        .is_symlink()
    );
    assert!(
      std::fs::read_to_string(&elsewhere)
        .unwrap()
        .contains("staged")
    );
  }

  #[test]
  fn a_reused_trial_pid_is_not_the_trial() {
    let me = std::process::id();
    let token = process_start_token(me);
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
      assert!(token.is_some(), "this OS reports process start times");
    }
    // This very process, recorded with its own start time: running.
    assert!(trial_running(me, token));
    // An older state file without a start time: the PID decides.
    assert!(trial_running(me, None));
    if let Some(t) = token {
      // The same PID with another start time is another process: the
      // trial is gone (it used to count as still running).
      assert!(!trial_running(me, Some(t.wrapping_add(1))));
    }
    // An exited process is not running.
    let mut child = if cfg!(windows) {
      std::process::Command::new("cmd")
        .args(["/C", "exit 0"])
        .spawn()
    } else {
      std::process::Command::new("true").spawn()
    }
    .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert!(!trial_running(pid, None));
  }

  #[test]
  fn apply_confirm_round_trip() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert_eq!(installed(l), "2.0.0");
    assert!(l.old_path().join("version").exists());
    // The extraction directory is gone; the staging directory stays with
    // the trial record until the confirm.
    assert!(!l.extract_dir().exists());
    assert!(l.staging_dir().join(TRIAL_RECORD).is_file());
    assert_eq!(read_state(l).unwrap().phase, Phase::Swapped);
    // First launch: the trial.
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    assert!(confirm(l).unwrap());
    assert!(!l.old_path().exists());
    let s = read_state(l).unwrap();
    assert_eq!(s.phase, Phase::Idle);
    assert!(!s.cleanup);
    assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
    assert!(!confirm(l).unwrap());
  }

  #[test]
  fn an_unproven_leftover_old_is_never_deleted() {
    // Something else sits where `.old` goes (not a copy of the install):
    // the swap refuses instead of deleting it, and leaves the install alone.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::create_dir_all(l.old_path()).unwrap();
    std::fs::write(l.old_path().join("user-file"), "keep me").unwrap();
    let mut s = read_state(l).unwrap();
    let e = apply_swap(l, &mut s).unwrap_err();
    assert_eq!(e.code, Code::Io);
    assert_eq!(installed(l), "1.0.0");
    assert_eq!(
      std::fs::read_to_string(l.old_path().join("user-file")).unwrap(),
      "keep me"
    );
    // Cleanup leaves it too (and stays pending).
    let mut s = read_state(l).unwrap();
    s.cleanup = true;
    cleanup(l, &mut s);
    assert!(l.old_path().join("user-file").exists());
    assert!(!is_install_copy(l.kind, &l.old_path()));
    // A proven previous install at `.old` is removed, marker last.
    std::fs::remove_dir_all(l.old_path()).unwrap();
    std::fs::create_dir_all(l.old_path().join("sub")).unwrap();
    std::fs::write(l.old_path().join("sub/f"), "x").unwrap();
    std::fs::write(
      l.old_path().join(super::super::layout::INSTALL_MARKER),
      "{}",
    )
    .unwrap();
    assert!(remove_install_copy(l, &l.old_path()));
    assert!(!l.old_path().exists());
  }

  #[test]
  fn an_unmarked_install_or_stage_is_never_swapped() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::remove_file(l.install.join(super::super::layout::INSTALL_MARKER))
      .unwrap();
    let mut s = read_state(l).unwrap();
    let e = apply_swap(l, &mut s).unwrap_err();
    assert_eq!(e.code, Code::UnsupportedLayout);
    assert_eq!(installed(l), "1.0.0");
    assert!(!l.old_path().exists());

    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let staged = read_state(l).unwrap().staged_path(l).unwrap();
    std::fs::remove_file(staged.join(super::super::layout::INSTALL_MARKER))
      .unwrap();
    let mut s = read_state(l).unwrap();
    assert_eq!(
      apply_swap(l, &mut s).unwrap_err().code,
      Code::UnsupportedLayout
    );
    assert_eq!(installed(l), "1.0.0");
  }

  #[test]
  fn a_stage_changed_after_verification_is_never_swapped() {
    for change in ["edit", "add", "missing digest"] {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      let staged = read_state(l).unwrap().staged_path(l).unwrap();
      match change {
        "edit" => std::fs::write(staged.join("version"), "6.6.6").unwrap(),
        "add" => std::fs::write(staged.join("extra"), "x").unwrap(),
        _ => {
          let mut s = read_state(l).unwrap();
          s.staged_digest = None;
          write_state(l, &s).unwrap();
        }
      }
      let mut s = read_state(l).unwrap();
      let e = apply_swap(l, &mut s).unwrap_err();
      assert_eq!(e.code, Code::BundleMismatch, "{change}");
      assert_eq!(installed(l), "1.0.0", "{change}");
      assert_eq!(read_state(l).unwrap().phase, Phase::Staged, "{change}");
    }
  }

  /// The staging directory sits in the install's parent, which other users
  /// may be able to write (`/Applications` is writable by the admin group):
  /// one that is not private to this user, or a symlink in its place, is
  /// never swapped from.
  #[cfg(unix)]
  #[test]
  fn a_staging_directory_others_can_reach_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    for how in ["group-writable", "world-readable", "symlink"] {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      let staging = l.staging_dir();
      match how {
        "group-writable" => std::fs::set_permissions(
          &staging,
          std::fs::Permissions::from_mode(0o770),
        )
        .unwrap(),
        "world-readable" => std::fs::set_permissions(
          &staging,
          std::fs::Permissions::from_mode(0o755),
        )
        .unwrap(),
        _ => {
          let elsewhere = l.parent.join("elsewhere");
          std::fs::rename(&staging, &elsewhere).unwrap();
          std::os::unix::fs::symlink(&elsewhere, &staging).unwrap();
        }
      }
      let mut s = read_state(l).unwrap();
      let e = apply_swap(l, &mut s).unwrap_err();
      assert_eq!(e.code, Code::BundleMismatch, "{how}: {}", e.message);
      assert_eq!(installed(l), "1.0.0", "{how}");
      assert_eq!(read_state(l).unwrap().phase, Phase::Staged, "{how}");
    }
  }

  /// The verify-then-swap race (5.0-gate review A, L1): after the staged
  /// app was verified, something with write access to the install's parent
  /// renames the staging directory away and puts another app tree at the
  /// same path. The swap moves what was verified (through the directory it
  /// holds open), never the tree now at the path.
  #[cfg(unix)]
  #[test]
  fn a_staging_directory_replaced_after_verification_is_not_swapped_in() {
    for exchanged in [true, false] {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      if exchanged && !exchange_supported(&l.parent) {
        continue;
      }
      let mut s = read_state(l).unwrap();
      let hook = |name: &str| -> std::io::Result<()> {
        if name == "exchange" {
          std::fs::rename(l.staging_dir(), l.parent.join(".moved-away"))?;
          make_private_staging(l);
          plant_app(&l.extract_dir().join("App"), "6.6.6");
          if !exchanged {
            return Err(std::io::Error::other("no exchange here"));
          }
        }
        Ok(())
      };
      apply_swap_with(l, &mut s, &hook).unwrap();
      assert_eq!(installed(l), "2.0.0", "exchanged={exchanged}");
      assert_eq!(
        std::fs::read_to_string(l.old_path().join("version")).unwrap(),
        "1.0.0",
        "exchanged={exchanged}"
      );
      // The planted tree is left where it was put, not swapped or deleted.
      assert_eq!(
        std::fs::read_to_string(l.extract_dir().join("App/version")).unwrap(),
        "6.6.6",
        "exchanged={exchanged}"
      );
      assert_eq!(read_state(l).unwrap().phase, Phase::Swapped);
    }
  }

  /// The digest the helper swaps against is the one it computed itself
  /// before verifying, not the state file's (which anything running as the
  /// user can write): a staged app changed while it was being verified is
  /// refused, even when the state names the changed tree's digest.
  #[test]
  fn the_helper_swaps_only_the_tree_it_verified() {
    if run_alone("the_helper_swaps_only_the_tree_it_verified") {
      return;
    }
    for forge in [true, false] {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      let staged = read_state(l).unwrap().staged_path(l).unwrap();
      // The state is forged to name the tree as it will be after the change
      // (or names the tree as staged: the change is still caught).
      let forged = {
        let t = tempfile::tempdir().unwrap();
        let copy = t.path().join("App");
        plant_app(&copy, "6.6.6");
        tree_digest(&copy).unwrap()
      };
      let mut exited = if cfg!(windows) {
        std::process::Command::new("cmd")
          .args(["/C", "exit 0"])
          .spawn()
      } else {
        std::process::Command::new("true").spawn()
      }
      .unwrap();
      let pid = exited.id();
      exited.wait().unwrap();
      let mut s = read_state(l).unwrap();
      if forge {
        s.staged_digest = Some(forged);
      }
      s.apply_pid = Some(pid);
      write_state(l, &s).unwrap();
      // The change lands while the staged app is being verified.
      let verify = |_: &InstallLayout, _: &UpdateState| {
        std::fs::write(staged.join("version"), "6.6.6").unwrap();
        Ok(())
      };
      run_helper(l, HelperMode::Apply, pid, &verify, &ACCEPT_PREVIOUS);
      assert_eq!(installed(l), "1.0.0", "forge={forge}");
      assert_eq!(read_state(l).unwrap().phase, Phase::Staged, "forge={forge}");
    }
  }

  #[test]
  fn tree_digest_covers_names_contents_and_shape() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    std::fs::create_dir_all(a.join("d")).unwrap();
    std::fs::write(a.join("d/f"), "1").unwrap();
    let base = tree_digest(&a).unwrap();
    assert_eq!(base, tree_digest(&a).unwrap());
    std::fs::write(a.join("d/f"), "2").unwrap();
    assert_ne!(base, tree_digest(&a).unwrap());
    std::fs::write(a.join("d/f"), "1").unwrap();
    assert_eq!(base, tree_digest(&a).unwrap());
    std::fs::rename(a.join("d/f"), a.join("d/g")).unwrap();
    assert_ne!(base, tree_digest(&a).unwrap());
    std::fs::rename(a.join("d/g"), a.join("d/f")).unwrap();
    std::fs::create_dir(a.join("e")).unwrap();
    assert_ne!(base, tree_digest(&a).unwrap());
  }

  /// A process that runs until killed (stands in for the app, or another
  /// helper).
  fn long_running() -> std::process::Child {
    if cfg!(windows) {
      std::process::Command::new("cmd")
        .args(["/C", "ping -n 60 127.0.0.1 >NUL"])
        .spawn()
    } else {
      std::process::Command::new("sleep").arg("60").spawn()
    }
    .unwrap()
  }

  /// Runs the test `name` (in this module) alone, in a child test process;
  /// `true` in this process, once it passed there, and `false` in the child,
  /// which then runs the body.
  ///
  /// For the tests that check the helper lock is free right after it was
  /// released. On macOS `posix_spawn` copies the spawning process's whole
  /// descriptor table into the child, close-on-exec descriptors included
  /// (they close only once the new image is activated), and a child whose
  /// exec failed is torn down after `posix_spawn` has returned; Linux's
  /// fork-based spawn has the same window. A process spawned by another test
  /// thread while a test held the lock could so keep it held for a moment
  /// after the test released it, and the test's next take found it locked.
  /// In a process of its own, nothing spawns while the test holds the lock.
  fn run_alone(name: &str) -> bool {
    const CHILD: &str = "DENEXT_SWAP_TEST_ALONE";
    if std::env::var_os(CHILD).is_some() {
      return false;
    }
    let module = module_path!().split_once("::").unwrap().1;
    let out = std::process::Command::new(std::env::current_exe().unwrap())
      .args([&format!("{module}::{name}"), "--exact", "--test-threads=1"])
      .env(CHILD, "1")
      .stdin(std::process::Stdio::null())
      .output()
      .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
      out.status.success() && stdout.contains("1 passed"),
      "{name} in its own process:\n{stdout}{}",
      String::from_utf8_lossy(&out.stderr)
    );
    true
  }

  #[test]
  fn one_helper_at_a_time() {
    if run_alone("one_helper_at_a_time") {
      return;
    }
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    // The OS lock decides: while one is held (its own open file, as another
    // helper process's would be), a second take is refused.
    let lock = take_helper_lock(l).expect("free");
    assert!(take_helper_lock(l).is_none());
    drop(lock);
    // Released when dropped (and by the OS when a helper dies); the file
    // stays, it is never deleted.
    assert!(helper_lock_path(l).exists());
    let lock = take_helper_lock(l).expect("released");
    drop(lock);
    // What the file says is never trusted: a live process's PID, or
    // garbage, in an unlocked file is no lock, and the file is kept.
    let other = long_running();
    for content in [other.id().to_string(), "garbage\u{0}".to_string()] {
      std::fs::write(helper_lock_path(l), &content).unwrap();
      let lock = take_helper_lock(l).expect("unlocked is free");
      #[cfg(not(windows))]
      assert_eq!(
        std::fs::read_to_string(helper_lock_path(l)).unwrap(),
        std::process::id().to_string()
      );
      drop(lock);
    }
    let mut other = other;
    other.kill().unwrap();
    other.wait().unwrap();
  }

  #[test]
  fn a_withdrawn_apply_is_never_swapped() {
    // The app asked for the swap, its quit was refused, and it withdrew the
    // request: the waiting helper stands down without waiting for the app.
    if run_alone("a_withdrawn_apply_is_never_swapped") {
      return;
    }
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    // The staged app gets an executable, so the relaunch after the swap
    // starts it: a relaunch whose exec failed would hold the helper's lock
    // for a moment after the helper released it (see `run_alone`).
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      let staged = read_state(l).unwrap().staged_path(l).unwrap();
      let app = l.exe_in(&staged);
      std::fs::write(&app, "#!/bin/sh\n").unwrap();
      std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755))
        .unwrap();
      let mut s = read_state(l).unwrap();
      s.staged_digest = Some(tree_digest(&staged).unwrap());
      write_state(l, &s).unwrap();
    }
    let mut app = long_running();
    let mut s = read_state(l).unwrap();
    s.apply_pid = None;
    write_state(l, &s).unwrap();
    let start = Instant::now();
    assert_eq!(
      run_helper(
        l,
        HelperMode::Apply,
        app.id(),
        &accept_staged,
        &ACCEPT_PREVIOUS
      ),
      0
    );
    assert!(start.elapsed() < Duration::from_secs(30));
    assert_eq!(installed(l), "1.0.0");
    assert_eq!(read_state(l).unwrap().phase, Phase::Staged);
    // A request for another process is not this one's either.
    let mut s = read_state(l).unwrap();
    s.apply_pid = Some(app.id().wrapping_add(1));
    write_state(l, &s).unwrap();
    assert_eq!(
      run_helper(
        l,
        HelperMode::Apply,
        app.id(),
        &accept_staged,
        &ACCEPT_PREVIOUS
      ),
      0
    );
    assert_eq!(installed(l), "1.0.0");
    app.kill().unwrap();
    app.wait().unwrap();
    // Requested by the process that exited: swapped.
    let mut s = read_state(l).unwrap();
    s.apply_pid = Some(app.id());
    write_state(l, &s).unwrap();
    let code = run_helper(
      l,
      HelperMode::Apply,
      app.id(),
      &accept_staged,
      &ACCEPT_PREVIOUS,
    );
    assert_eq!(installed(l), "2.0.0");
    // The relaunch started the new app (on Windows the fixture has none).
    #[cfg(unix)]
    assert_eq!(code, 0);
    #[cfg(windows)]
    let _ = code;
    // The helper released its lock.
    assert!(take_helper_lock(l).is_some());
  }

  #[test]
  fn unconfirmed_second_launch_rolls_back_and_rejects() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    // While the trial (here: this test process) runs past the wait, another
    // launch is a second instance, not a failed trial.
    let started = Instant::now();
    assert_eq!(
      startup_action_with(l, Duration::from_millis(300)),
      StartupAction::Continue { trial: false }
    );
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(read_state(l).unwrap().helper_attempts, 0);
    // Crash before confirm(): the next launch rolls back.
    mark_trial_exited(l);
    assert_eq!(startup_action(l), StartupAction::RollBack);
    let mut s = read_state(l).unwrap();
    assert_eq!(
      rollback_and_clean(l, &mut s).unwrap().as_deref(),
      Some("2.0.0")
    );
    assert_eq!(installed(l), "1.0.0");
    assert!(!l.old_path().exists());
    assert!(!l.failed_path().exists());
    let s = read_state(l).unwrap();
    assert_eq!(s.phase, Phase::Idle);
    assert_eq!(s.rejected.as_deref(), Some("2.0.0"));
    assert_eq!(s.all_rejected(), vec!["2.0.0"]);
    assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
  }

  /// A process that exits on its own after about a second (stands in for a
  /// trial still shutting its web engine down), reaped by a thread so that
  /// it doesn't linger as a zombie.
  fn exits_soon() -> u32 {
    let mut child = if cfg!(windows) {
      std::process::Command::new("cmd")
        .args(["/C", "ping -n 2 127.0.0.1 >NUL"])
        .spawn()
    } else {
      std::process::Command::new("sleep").arg("1").spawn()
    }
    .unwrap();
    let pid = child.id();
    let _ = std::thread::spawn(move || child.wait());
    pid
  }

  /// A launch made while the unconfirmed trial is still exiting (CEF on
  /// Windows shuts down for seconds after the app ended) waits for it, then
  /// rolls back: it used to take itself for a second instance and start the
  /// unconfirmed version without rolling it back.
  #[test]
  fn a_launch_waits_for_an_exiting_trial_then_rolls_back() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    let pid = exits_soon();
    let mut s = read_state(l).unwrap();
    s.trial_pid = Some(pid);
    s.trial_started = process_start_token(pid);
    write_state(l, &s).unwrap();
    assert!(trial_running(pid, s.trial_started), "the trial still runs");
    let started = Instant::now();
    assert_eq!(
      startup_action_with(l, Duration::from_secs(60)),
      StartupAction::RollBack
    );
    assert!(
      started.elapsed() < Duration::from_secs(60),
      "the wait ends when the trial does"
    );
    assert_eq!(read_state(l).unwrap().helper_attempts, 1);
  }

  /// A trial that confirms while a second launch waits for it releases that
  /// launch at once, as a second instance of the confirmed version.
  #[test]
  fn a_trial_that_confirms_during_the_wait_releases_the_launch() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    // The trial is this test process: it keeps running.
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    let started = Instant::now();
    let decided = std::thread::scope(|scope| {
      let launch =
        scope.spawn(|| startup_action_with(l, Duration::from_secs(60)));
      std::thread::sleep(Duration::from_millis(500));
      // Only the record (the waiting launch, seeing it, does the cleanup;
      // two cleanups at once are not what this checks).
      assert!(mark_confirmed(l).unwrap().is_some());
      launch.join().unwrap()
    });
    assert_eq!(decided, StartupAction::Continue { trial: false });
    assert!(started.elapsed() < Duration::from_secs(60));
    let s = read_state(l).unwrap();
    assert_eq!(s.phase, Phase::Idle);
    assert_eq!(s.helper_attempts, 0);
    assert_eq!(s.rejected, None);
  }

  /// The apply refuses a staged app whose executable differs from the
  /// installed one only in case, whatever put it in the staging directory:
  /// the digest in the state matches it, and outside Windows no tree check
  /// reads the name.
  #[test]
  fn apply_refuses_a_case_only_rename_of_the_executable() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let dir = l.extract_dir().join("App");
    let renamed = FIXTURE_EXE.to_uppercase();
    assert_ne!(renamed, FIXTURE_EXE);
    std::fs::rename(dir.join(FIXTURE_EXE), dir.join(&renamed)).unwrap();
    let mut s = read_state(l).unwrap();
    s.staged_digest = Some(tree_digest(&dir).unwrap());
    write_state(l, &s).unwrap();
    let e = apply_swap(l, &mut s).unwrap_err();
    assert_eq!(e.code, Code::BundleMismatch, "{}", e.message);
    assert!(e.message.contains("only the case differs"), "{}", e.message);
    assert_eq!(installed(l), "1.0.0");
    let s = read_state(l).unwrap();
    assert_eq!(s.phase, Phase::Staged);
    assert!(
      s.last_error
        .unwrap_or_default()
        .contains("only the case differs")
    );
  }

  /// A refusal by the OS signature re-check or the Windows tree check at
  /// apply time is recorded in the state as `"<code>: <message>"`, like the
  /// helper's other refusals, so the relaunched app can tell why. The staged
  /// app stays (nothing swapped) for a retry.
  #[test]
  fn an_apply_time_refusal_is_recorded() {
    let check =
      |l: &InstallLayout, e: UpdateError, code: Code, needle: &str| {
        assert_eq!(e.code, code, "{}", e.message);
        assert!(e.message.contains("nothing was swapped"), "{}", e.message);
        assert_eq!(installed(l), "1.0.0");
        let s = read_state(l).unwrap();
        assert_eq!(s.phase, Phase::Staged);
        let last = s.last_error.unwrap_or_default();
        assert!(
          last.starts_with(&format!("{}: ", code.as_str()))
            && last.contains(needle),
          "{last}"
        );
        assert_eq!(
          std::fs::read_to_string(l.extract_dir().join("App/version")).unwrap(),
          "2.0.0"
        );
      };

    // The OS signature re-check refuses.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    let verify = |_: &InstallLayout, _: &UpdateState| {
      err(
        Code::OsSignature,
        "the staged app is signed by someone else",
      )
    };
    let e = apply_swap_verified(l, &mut s, &verify, &no_fault).unwrap_err();
    check(l, e, Code::OsSignature, "signed by someone else");

    // Windows: the tree check refuses (the running app carries a tree
    // manifest, the staged one none).
    if cfg!(windows) {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      std::fs::write(
        l.install.join(FIXTURE_EXE),
        treecheck_tests::pe_with_resource(
          super::super::treecheck::RESOURCE_NAME,
          &treecheck_tests::manifest_json(&[]),
          &[1033],
        ),
      )
      .unwrap();
      let mut s = read_state(l).unwrap();
      let e = apply_swap(l, &mut s).unwrap_err();
      check(l, e, Code::OsSignature, "no signed tree manifest");
    }
  }

  /// The checks before the staged app is pinned refuse with their own code,
  /// and the relaunched app reads why from the state like any other refusal.
  /// The phase is left as it was: `nothing is staged` must not turn a state
  /// that has no staged app into one that claims it has.
  #[test]
  fn an_early_refusal_is_recorded() {
    let check = |l: &InstallLayout,
                 s: &mut UpdateState,
                 code: Code,
                 needle: &str,
                 phase: Phase| {
      let e = apply_swap(l, s).unwrap_err();
      assert_eq!(e.code, code, "{}", e.message);
      assert!(e.message.contains(needle), "{}", e.message);
      assert_eq!(
        e.message.matches("nothing was swapped").count(),
        1,
        "{}",
        e.message
      );
      let read = read_state(l).unwrap();
      assert_eq!(read.phase, phase, "{needle}");
      let last = read.last_error.unwrap_or_default();
      assert!(
        last.starts_with(&format!("{}: ", code.as_str()))
          && last.contains(needle),
        "{needle}: {last:?}"
      );
    };

    // The state has nothing staged.
    let f = fixture(None);
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    check(l, &mut s, Code::NotStaged, "nothing is staged", Phase::Idle);
    assert_eq!(installed(l), "1.0.0");

    // The state names no staged app.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    s.entry = None;
    check(
      l,
      &mut s,
      Code::NotStaged,
      "names no staged app",
      Phase::Staged,
    );

    // The staging directory is gone.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::remove_dir_all(l.staging_dir()).unwrap();
    let mut s = read_state(l).unwrap();
    check(l, &mut s, Code::NotStaged, "is missing", Phase::Staged);
    assert_eq!(installed(l), "1.0.0");

    // The staged app is gone from it.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::remove_dir_all(l.extract_dir().join("App")).unwrap();
    let mut s = read_state(l).unwrap();
    check(l, &mut s, Code::NotStaged, "is missing", Phase::Staged);
    assert_eq!(installed(l), "1.0.0");

    // The install is gone.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::remove_dir_all(&l.install).unwrap();
    let mut s = read_state(l).unwrap();
    check(l, &mut s, Code::NotStaged, "is missing", Phase::Staged);

    // No install marker: not a packaged app.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::remove_file(l.install.join(super::super::layout::INSTALL_MARKER))
      .unwrap();
    let mut s = read_state(l).unwrap();
    check(
      l,
      &mut s,
      Code::UnsupportedLayout,
      "not a packaged app",
      Phase::Staged,
    );
    assert_eq!(installed(l), "1.0.0");

    // A leftover `.old` that is not a previous install of this app.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::create_dir_all(l.old_path()).unwrap();
    std::fs::write(l.old_path().join("user-file"), "keep me").unwrap();
    let mut s = read_state(l).unwrap();
    check(
      l,
      &mut s,
      Code::Io,
      "cannot remove a leftover",
      Phase::Staged,
    );
    assert_eq!(installed(l), "1.0.0");
    assert!(l.old_path().join("user-file").exists());
    assert!(l.extract_dir().join("App/version").exists());
  }

  #[test]
  fn interrupted_swap_is_undone() {
    // Every rename step of the swap fails in turn: the previous app stays
    // (or is put back) at the install path and the state is `staged`.
    for failing in ["old", "install->old", "staged->install"] {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      if failing == "old" && !exchange_supported(&l.parent) {
        continue; // no atomic exchange here: the step does not exist
      }
      let mut s = read_state(l).unwrap();
      let no_exchange = failing != "old";
      let hook = |name: &str| -> std::io::Result<()> {
        if (name == "exchange" && no_exchange) || name == failing {
          return Err(std::io::Error::other("injected"));
        }
        Ok(())
      };
      let e = apply_swap_with(l, &mut s, &hook).unwrap_err();
      assert_eq!(e.code, Code::Io, "{failing}");
      assert_eq!(installed(l), "1.0.0", "{failing}");
      let s = read_state(l).unwrap();
      assert_eq!(s.phase, Phase::Staged, "{failing}");
      assert!(s.last_error.is_some());
      // The staged app is intact for a retry.
      assert_eq!(
        std::fs::read_to_string(l.extract_dir().join("App/version")).unwrap(),
        "2.0.0",
        "{failing}"
      );
      assert!(!l.old_path().exists(), "{failing}");
    }
  }

  /// Give the installed app the executable `running` and the staged app
  /// `staged`, and record the staged tree's digest again (as `stage()` would
  /// have recorded it).
  fn set_executables(l: &InstallLayout, running: &[u8], staged: &[u8]) {
    std::fs::write(l.exe(), running).unwrap();
    let mut s = read_state(l).unwrap();
    let dir = s.staged_path(l).unwrap();
    std::fs::write(l.exe_in(&dir), staged).unwrap();
    s.staged_digest = Some(tree_digest(&dir).unwrap());
    write_state(l, &s).unwrap();
  }

  /// An executable whose signed tree manifest lists `files`.
  fn exe_listing(files: &[(&str, &[u8])]) -> Vec<u8> {
    treecheck_tests::pe_with_resource(
      super::super::treecheck::RESOURCE_NAME,
      &treecheck_tests::manifest_json(files),
      &[1033],
    )
  }

  /// The apply's Windows tree check (5.0-gate review A, M2) over a staged
  /// app on disk: its loose files must be the ones its executable's signed
  /// manifest lists, and a running app with a manifest refuses a staged app
  /// without one. Elsewhere the OS signature seals every file (macOS) or
  /// there is none (Linux), and each of these applies.
  #[test]
  fn the_apply_holds_the_staged_tree_to_its_signed_manifest() {
    use super::super::layout::INSTALL_MARKER;
    let plain = treecheck_tests::minimal_pe;
    let listing = |version: &[u8]| {
      exe_listing(&[("version", version), (INSTALL_MARKER, b"{}")])
    };
    // (case, the running executable, the staged one, applies on Windows)
    let cases = [
      (
        "both list the tree",
        listing(b"2.0.0"),
        listing(b"2.0.0"),
        true,
      ),
      ("neither has a manifest", plain(), plain(), true),
      (
        "the first update with one",
        plain(),
        listing(b"2.0.0"),
        true,
      ),
      ("a downgrade to none", listing(b"2.0.0"), plain(), false),
      (
        "a loose file changed",
        listing(b"2.0.0"),
        listing(b"9.9.9"),
        false,
      ),
      (
        "an unlisted loose file",
        plain(),
        exe_listing(&[("version", b"2.0.0")]),
        false,
      ),
    ];
    for (case, running, staged, on_windows) in cases {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      set_executables(l, &running, &staged);
      let mut s = read_state(l).unwrap();
      let result = apply_swap(l, &mut s);
      if on_windows || !cfg!(windows) {
        result.unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(installed(l), "2.0.0", "{case}");
        assert_eq!(read_state(l).unwrap().phase, Phase::Swapped, "{case}");
        continue;
      }
      let e = result.unwrap_err();
      assert_eq!(e.code, Code::OsSignature, "{case}: {}", e.message);
      assert!(e.message.contains("the staged app's files"), "{case}");
      assert_eq!(installed(l), "1.0.0", "{case}");
      assert_eq!(read_state(l).unwrap().phase, Phase::Staged, "{case}");
      assert!(!l.old_path().exists(), "{case}");
      // Left staged, untouched, for the next attempt to refuse again.
      assert_eq!(
        std::fs::read(l.extract_dir().join("App").join(FIXTURE_EXE)).unwrap(),
        staged,
        "{case}"
      );
    }
  }

  /// Whether the running app carries a manifest decides whether a staged
  /// app without one may be swapped in, so an install whose executable
  /// can't be read is never swapped on Windows: the check fails closed
  /// rather than read it as an app from before the manifest.
  #[test]
  fn an_unreadable_installed_executable_fails_closed_on_windows() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    std::fs::remove_file(l.exe()).unwrap();
    let mut s = read_state(l).unwrap();
    let result = apply_swap(l, &mut s);
    if cfg!(windows) {
      let e = result.unwrap_err();
      assert_eq!(e.code, Code::Io, "{}", e.message);
      assert_eq!(installed(l), "1.0.0");
      assert_eq!(read_state(l).unwrap().phase, Phase::Staged);
    } else {
      result.unwrap();
      assert_eq!(installed(l), "2.0.0");
    }
    // An installed executable that is not a PE image is refused too.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    set_executables(l, b"#!/bin/sh\n", &treecheck_tests::minimal_pe());
    let mut s = read_state(l).unwrap();
    let result = apply_swap(l, &mut s);
    if cfg!(windows) {
      assert_eq!(result.unwrap_err().code, Code::OsSignature);
      assert_eq!(installed(l), "1.0.0");
    } else {
      result.unwrap();
    }
  }

  /// A swap whose second rename fails AND whose undo fails: never reported
  /// as undone; the state stays `swapping`, and the recovery the helper then
  /// runs (the rollback) puts the previous app back, also on the atomic
  /// exchange path.
  #[test]
  fn a_swap_that_cannot_be_undone_is_recovered() {
    for exchanged in [false, true] {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      if exchanged && !exchange_supported(&l.parent) {
        continue;
      }
      let mut s = read_state(l).unwrap();
      let hook = |name: &str| -> std::io::Result<()> {
        let fail = match name {
          "exchange" => !exchanged,
          "old" => exchanged,
          "staged->install" | "undo" => true,
          _ => false,
        };
        if fail {
          return Err(std::io::Error::other("injected"));
        }
        Ok(())
      };
      let e = apply_swap_with(l, &mut s, &hook).unwrap_err();
      assert!(e.message.contains("could not be undone"), "{}", e.message);
      let s = read_state(l).unwrap();
      assert_eq!(s.phase, Phase::Swapping, "exchanged={exchanged}");
      // The helper's recovery, as `run_helper` runs it after the failure.
      let mut relaunched = Vec::new();
      helper_after_failed_apply(l, &ACCEPT_PREVIOUS, &mut |state, marker| {
        relaunched.push((state.phase, marker));
        0
      });
      assert_eq!(installed(l), "1.0.0", "exchanged={exchanged}");
      assert_eq!(relaunched, vec![(Phase::Idle, None)]);
      let s = read_state(l).unwrap();
      assert_eq!(s.phase, Phase::Idle);
      assert!(s.all_rejected().is_empty(), "not the version's fault");
    }
  }

  /// The rollback's atomic exchange: the previous app is back in one step;
  /// if moving the failed app aside then fails, the rollback still
  /// completes and the failed app is cleaned from `.old`; if the helper is
  /// killed right after the exchange, the resumed rollback sees that it ran
  /// (the install changed since it started) and does not swap back.
  #[cfg(any(target_os = "macos", target_os = "linux"))]
  #[test]
  fn rollback_by_exchange_and_its_crash_points() {
    let f = fixture(Some("2.0.0"));
    if !exchange_supported(&f.layout.parent) {
      return;
    }
    // The exchange ran, `.old` -> failed did not.
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    let mut s = read_state(l).unwrap();
    let hook = |name: &str| -> std::io::Result<()> {
      if name == "old->failed" {
        return Err(std::io::Error::other("injected"));
      }
      Ok(())
    };
    assert_eq!(
      rollback_with(l, &mut s, &hook).unwrap().as_deref(),
      Some("2.0.0")
    );
    assert_eq!(installed(l), "1.0.0");
    assert_eq!(
      std::fs::read_to_string(l.old_path().join("version")).unwrap(),
      "2.0.0"
    );
    assert!(remove_rollback_leftovers(l, &mut s));
    assert!(!l.old_path().exists());
    assert_eq!(installed(l), "1.0.0");

    // Killed right after the exchange (the state still `rollingBack`).
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    let mut s = read_state(l).unwrap();
    s.reject("2.0.0");
    s.phase = Phase::RollingBack;
    s.install_id = file_id(&l.install);
    write_state(l, &s).unwrap();
    assert!(exchange(&l.old_path(), &l.install).unwrap());
    assert_eq!(installed(l), "1.0.0");
    let mut s = read_state(l).unwrap();
    assert_eq!(
      rollback_and_clean(l, &mut s).unwrap().as_deref(),
      Some("2.0.0")
    );
    assert_eq!(installed(l), "1.0.0", "the resumed rollback swapped back");
    assert!(!l.old_path().exists());
    assert!(!l.failed_path().exists());
  }

  #[test]
  fn helper_killed_mid_two_rename_swap_recovers() {
    // The helper died between install -> .old and staged -> install: no
    // install. The next run of the helper (from .old's copy, or a rerun)
    // restores the previous app.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    write_fixture_trial_record(l);
    let mut s = read_state(l).unwrap();
    s.phase = Phase::Swapping;
    s.install_id = file_id(&l.install);
    write_state(l, &s).unwrap();
    std::fs::rename(&l.install, l.old_path()).unwrap();
    assert_eq!(startup_action(l), StartupAction::RollBack);
    let mut s = read_state(l).unwrap();
    assert_eq!(rollback_and_clean(l, &mut s).unwrap(), None);
    assert_eq!(installed(l), "1.0.0");
    let s = read_state(l).unwrap();
    assert_eq!(s.phase, Phase::Idle);
    assert_eq!(
      s.rejected, None,
      "an interrupted swap is not the version's fault"
    );
  }

  #[cfg(any(target_os = "macos", target_os = "linux"))]
  #[test]
  fn helper_killed_after_atomic_exchange_recovers() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    write_fixture_trial_record(l);
    let mut s = read_state(l).unwrap();
    s.phase = Phase::Swapping;
    s.install_id = file_id(&l.install);
    write_state(l, &s).unwrap();
    let staged = s.staged_path(l).unwrap();
    if !exchange(&staged, &l.install).unwrap() {
      return; // this file system cannot exchange
    }
    // Killed before `staged -> .old`: the new app is installed, the old one
    // sits in staging.
    let mut s = read_state(l).unwrap();
    assert_eq!(rollback_and_clean(l, &mut s).unwrap(), None);
    assert_eq!(installed(l), "1.0.0");
    assert_eq!(read_state(l).unwrap().phase, Phase::Idle);
  }

  #[test]
  fn swap_interrupted_before_it_ran_keeps_the_stage() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    s.phase = Phase::Swapping;
    s.install_id = file_id(&l.install);
    write_state(l, &s).unwrap();
    let mut s = read_state(l).unwrap();
    assert_eq!(rollback_and_clean(l, &mut s).unwrap(), None);
    assert_eq!(installed(l), "1.0.0");
    assert_eq!(read_state(l).unwrap().phase, Phase::Staged);
  }

  /// An AppImage install `App.AppImage` holding "1.0.0", and a staged one
  /// holding "2.0.0".
  #[cfg(unix)]
  fn appimage_fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let parent = std::fs::canonicalize(tmp.path()).unwrap();
    let install = parent.join("App.AppImage");
    std::fs::write(&install, "1.0.0").unwrap();
    let layout = InstallLayout {
      kind: InstallKind::AppImage,
      install,
      parent,
      name: "App.AppImage".into(),
      exe_rel: PathBuf::new(),
    };
    make_private_staging(&layout);
    std::fs::create_dir_all(layout.extract_dir()).unwrap();
    let staged = layout.extract_dir().join("App.AppImage");
    std::fs::write(&staged, "2.0.0").unwrap();
    let mut state = UpdateState::new(&layout);
    state.staged_digest = Some(tree_digest(&staged).unwrap());
    state.phase = Phase::Staged;
    state.from = Some("1.0.0".into());
    state.to = Some("2.0.0".into());
    state.entry = Some("App.AppImage".into());
    write_state(&layout, &state).unwrap();
    Fixture { _tmp: tmp, layout }
  }

  /// Where the file system cannot exchange, an AppImage swap keeps the
  /// previous app at `.old` (a hard link, else a synced copy) and renames the
  /// staged file over the install: at no step is the install path empty.
  #[cfg(unix)]
  #[test]
  fn appimage_swap_without_exchange_never_empties_the_install() {
    use std::os::unix::fs::MetadataExt;
    for link_fails in [false, true] {
      let f = appimage_fixture();
      let l = &f.layout;
      let before = std::fs::metadata(&l.install).unwrap().ino();
      let mut s = read_state(l).unwrap();
      let empty_at = std::cell::RefCell::new(Vec::<String>::new());
      let hook = |name: &str| -> std::io::Result<()> {
        if std::fs::read_to_string(&l.install).is_err() {
          empty_at.borrow_mut().push(name.to_string());
        }
        if name == "exchange" || (name == "link" && link_fails) {
          return Err(std::io::Error::other("injected"));
        }
        Ok(())
      };
      apply_swap_with(l, &mut s, &hook).unwrap();
      assert_eq!(
        empty_at.borrow().as_slice(),
        &[] as &[String],
        "link_fails={link_fails}: the install path was empty"
      );
      assert_eq!(std::fs::read_to_string(&l.install).unwrap(), "2.0.0");
      assert_eq!(std::fs::read_to_string(l.old_path()).unwrap(), "1.0.0");
      let old_ino = std::fs::metadata(l.old_path()).unwrap().ino();
      assert_eq!(old_ino == before, !link_fails, "link_fails={link_fails}");
      assert!(old_copy_leftovers(l).is_empty());
      assert_eq!(read_state(l).unwrap().phase, Phase::Swapped);
      // `.old` is the previous app the rollback checks and puts back.
      let mut s = read_state(l).unwrap();
      rollback_and_clean(l, &mut s).unwrap();
      assert_eq!(std::fs::read_to_string(&l.install).unwrap(), "1.0.0");
      assert_eq!(read_state(l).unwrap().phase, Phase::Idle);
    }
  }

  /// The copy of the previous app is written to a new file under a random
  /// name: a symlink someone else plants at a predictable name (the fixed
  /// name earlier runtimes copied to) after the leftovers are removed is
  /// never followed, and the file it points to is never written.
  #[cfg(unix)]
  #[test]
  fn appimage_copy_never_follows_a_planted_symlink() {
    let f = appimage_fixture();
    let l = &f.layout;
    let victim_dir = tempfile::tempdir().unwrap();
    let victim = victim_dir.path().join("victim");
    std::fs::write(&victim, "victim").unwrap();
    // The fixed name earlier runtimes copied to.
    let planted = l.parent.join(format!(".{}.denext-old-copy", l.name));
    let mut s = read_state(l).unwrap();
    let hook = |name: &str| -> std::io::Result<()> {
      if name == "exchange" || name == "link" {
        return Err(std::io::Error::other("injected"));
      }
      if name == "copy" {
        // Planted between the leftover removal and the copy.
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
      }
      Ok(())
    };
    apply_swap_with(l, &mut s, &hook).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "victim");
    assert_eq!(std::fs::read_to_string(&l.install).unwrap(), "2.0.0");
    assert_eq!(std::fs::read_to_string(l.old_path()).unwrap(), "1.0.0");
  }

  /// The copy's name is unpredictable, and its file is created exclusively:
  /// anything already at the name (a symlink, a file) is refused untouched.
  #[cfg(unix)]
  #[test]
  fn appimage_copy_is_created_exclusively() {
    let f = appimage_fixture();
    let l = &f.layout;
    assert_ne!(new_old_copy_path(l), new_old_copy_path(l));
    let victim = l.parent.join("victim");
    std::fs::write(&victim, "victim").unwrap();
    let to = new_old_copy_path(l);
    std::os::unix::fs::symlink(&victim, &to).unwrap();
    let e = copy_to_new_file(&l.install, &to).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "victim");
    let to = new_old_copy_path(l);
    std::fs::write(&to, "theirs").unwrap();
    let e = copy_to_new_file(&l.install, &to).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "theirs");
    // A fresh name: a copy with the install's bytes and mode.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
      &l.install,
      std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let to = new_old_copy_path(l);
    copy_to_new_file(&l.install, &to).unwrap();
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "1.0.0");
    let mode = std::fs::metadata(&to).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    // Leftovers (the copies, a link at the fixed name earlier runtimes
    // used) are removed without being followed.
    let planted = l.parent.join(old_copy_prefix(l));
    std::os::unix::fs::symlink(&victim, &planted).unwrap();
    assert_eq!(old_copy_leftovers(l).len(), 4);
    remove_copy_leftovers(l);
    assert!(old_copy_leftovers(l).is_empty());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "victim");
  }

  /// A step of that swap fails: the previous app stays installed, no `.old`
  /// or partial copy is left, and the stage is kept for a retry.
  #[cfg(unix)]
  #[test]
  fn appimage_swap_without_exchange_fails_in_place() {
    for failing in ["copy", "staged->install"] {
      let f = appimage_fixture();
      let l = &f.layout;
      let mut s = read_state(l).unwrap();
      let hook = |name: &str| -> std::io::Result<()> {
        if name == "exchange" || name == "link" || name == failing {
          return Err(std::io::Error::other("injected"));
        }
        Ok(())
      };
      let e = apply_swap_with(l, &mut s, &hook).unwrap_err();
      assert!(e.message.contains("was undone"), "{failing}: {}", e.message);
      assert_eq!(std::fs::read_to_string(&l.install).unwrap(), "1.0.0");
      assert!(!l.old_path().exists(), "{failing}");
      assert!(old_copy_leftovers(l).is_empty(), "{failing}");
      assert_eq!(read_state(l).unwrap().phase, Phase::Staged, "{failing}");
      assert_eq!(
        std::fs::read_to_string(l.extract_dir().join("App.AppImage")).unwrap(),
        "2.0.0"
      );
    }
  }

  /// The helper killed after `.old` was linked, before the rename: the
  /// previous app is installed, the recovery keeps the stage, and the next
  /// apply removes the leftover `.old` and swaps.
  #[cfg(unix)]
  #[test]
  fn appimage_swap_killed_after_the_link_recovers() {
    let f = appimage_fixture();
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    s.phase = Phase::Swapping;
    s.install_id = file_id(&l.install);
    write_state(l, &s).unwrap();
    std::fs::hard_link(&l.install, l.old_path()).unwrap();
    let mut s = read_state(l).unwrap();
    assert_eq!(rollback(l, &mut s).unwrap(), None);
    assert_eq!(std::fs::read_to_string(&l.install).unwrap(), "1.0.0");
    assert_eq!(read_state(l).unwrap().phase, Phase::Staged);
    let mut s = read_state(l).unwrap();
    let hook = |name: &str| -> std::io::Result<()> {
      if name == "exchange" {
        return Err(std::io::Error::other("injected"));
      }
      Ok(())
    };
    apply_swap_with(l, &mut s, &hook).unwrap();
    assert_eq!(std::fs::read_to_string(&l.install).unwrap(), "2.0.0");
    assert_eq!(std::fs::read_to_string(l.old_path()).unwrap(), "1.0.0");
  }

  /// What the helper checks about the tree a rollback puts back, as the
  /// fixture can model it: the install marker, and the `version` file equal
  /// to the state's `from` (the real helper reads the embedded version and
  /// the OS code signature: `verify_previous_for_helper`).
  fn fixture_previous_verifier(
    l: &InstallLayout,
    from: &str,
    tree: &Path,
  ) -> Result<(), UpdateError> {
    if !is_install_copy(l.kind, tree) {
      return err(
        Code::UnsupportedLayout,
        format!(
          "{} is not a packaged app (no install marker)",
          tree.display()
        ),
      );
    }
    let version =
      std::fs::read_to_string(tree.join("version")).unwrap_or_default();
    if version != from {
      return err(
        Code::VersionMismatch,
        format!(
          "{} is version {version}, the trial marker names {from:?}",
          tree.display(),
        ),
      );
    }
    Ok(())
  }

  /// The fixture's checks: `fixture_previous_verifier` and the fixture's
  /// installed version.
  const FIXTURE_CHECKS: PreviousChecks<'static> = PreviousChecks {
    verify: &fixture_previous_verifier,
    installed_version: &fixture_installed_version,
  };

  /// A byte-identical copy of the tree at `from` at `to`.
  #[cfg(unix)]
  fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
      let entry = entry.unwrap();
      let target = to.join(entry.file_name());
      if entry.file_type().unwrap().is_dir() {
        copy_tree(&entry.path(), &target);
      } else {
        std::fs::copy(entry.path(), target).unwrap();
      }
    }
  }

  /// Replace the tree at `path` with a byte-identical copy (another inode
  /// at the same name): what a racing writer does between a check and a
  /// move. The original is left at `<path>.moved` (used by the Unix-only
  /// test that races the check).
  #[cfg(unix)]
  fn replace_with_identical_copy(path: &Path) {
    let copy = path.with_extension("copy");
    let moved = path.with_extension("moved");
    copy_tree(path, &copy);
    std::fs::rename(path, &moved).unwrap();
    std::fs::rename(&copy, path).unwrap();
  }

  /// A forged state file (anything running as the user can write it) next
  /// to a planted tree: `.old` with the state `swapped`, as if a version
  /// were on trial, or a tree in the staging directory with the state
  /// `swapping` and an install id that differs, as if an exchange had been
  /// interrupted. The rollback used to exchange the planted tree in, with no
  /// check at all (the apply re-checks everything; the rollback checked
  /// nothing), and relaunch it. Now the tree that would go back to the
  /// install path passes the same checks as a staged app first; a tree that
  /// fails them is left where it is, nothing moves, the refusal is recorded,
  /// and the next launch starts the installed app.
  #[test]
  fn a_rollback_puts_back_only_a_tree_it_verified() {
    let refused = |l: &InstallLayout, code: Code| {
      assert_eq!(installed(l), "1.0.0");
      let s = read_state(l).unwrap();
      assert_eq!(s.phase, Phase::Idle, "{:?}", s.last_error);
      let last = s.last_error.clone().unwrap_or_default();
      assert!(last.starts_with(&format!("{}: ", code.as_str())), "{last}");
      assert!(last.contains("nothing was rolled back"), "{last}");
      assert!(!s.cleanup, "a refused rollback deletes nothing");
      assert_eq!(s.rejected, None, "no version was rolled back");
      assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
    };

    // `.old` planted (another version of the app, say), the state `swapped`.
    let f = fixture(None);
    let l = &f.layout;
    plant_app(&l.old_path(), "0.9.0");
    let mut s = read_state(l).unwrap();
    s.phase = Phase::Swapped;
    s.from = Some("1.0.0".into());
    s.to = Some("2.0.0".into());
    s.launches = 1;
    write_state(l, &s).unwrap();
    assert_eq!(startup_action(l), StartupAction::RollBack);
    let mut s = read_state(l).unwrap();
    // No apply ran, so there is no trial record: there is nothing to roll
    // back to, whatever the state names.
    let e =
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
    assert_eq!(e.code, Code::NotStaged, "{}", e.message);
    assert!(e.message.contains("no trial record"), "{}", e.message);
    refused(l, Code::NotStaged);
    assert_eq!(
      std::fs::read_to_string(l.old_path().join("version")).unwrap(),
      "0.9.0",
      "the planted tree is left where it was"
    );

    // The same planted `.old` where a real trial's record exists (the apply
    // ran, then `.old` was replaced): its digest is not the record's.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    std::fs::remove_dir_all(l.old_path()).unwrap();
    plant_app(&l.old_path(), "0.9.0");
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    mark_trial_exited(l);
    assert_eq!(startup_action(l), StartupAction::RollBack);
    let mut s = read_state(l).unwrap();
    let e =
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
    assert_eq!(e.code, Code::BundleMismatch, "{}", e.message);
    assert_eq!(installed(l), "2.0.0");
    let st = read_state(l).unwrap();
    assert_eq!(st.phase, Phase::Idle);
    assert!(!st.cleanup);
    assert_eq!(st.rejected, None);
    assert_eq!(
      std::fs::read_to_string(l.old_path().join("version")).unwrap(),
      "0.9.0"
    );
    // A planted `.old` with the right version but other contents: the same.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    std::fs::remove_dir_all(l.old_path()).unwrap();
    plant_app(&l.old_path(), "1.0.0");
    mark_trial_exited(l);
    let mut s = read_state(l).unwrap();
    let e =
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
    assert_eq!(e.code, Code::BundleMismatch, "{}", e.message);
    assert_eq!(installed(l), "2.0.0");

    // `.old` without the install marker (not a packaged app at all).
    let f = fixture(None);
    let l = &f.layout;
    std::fs::create_dir_all(l.old_path()).unwrap();
    std::fs::write(l.old_path().join("version"), "1.0.0").unwrap();
    let mut s = read_state(l).unwrap();
    s.phase = Phase::Swapped;
    s.from = Some("1.0.0".into());
    s.to = Some("2.0.0".into());
    s.launches = 1;
    write_state(l, &s).unwrap();
    let mut s = read_state(l).unwrap();
    let e =
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
    // Refused before anything is opened: no trial record.
    assert_eq!(e.code, Code::NotStaged, "{}", e.message);
    refused(l, Code::NotStaged);
    assert!(l.old_path().join("version").exists());

    // The `swapping` path: no `.old`, a planted staged tree, and an install
    // id that differs (so the swap reads as an interrupted exchange whose
    // previous app still sits in staging). It used to be moved to `.old`
    // and exchanged in from there. (Windows tells an interrupted exchange
    // by `.old` alone, so there the forgery reads as a swap that never ran.)
    #[cfg(unix)]
    {
      let f = fixture(Some("0.9.0"));
      let l = &f.layout;
      let mut s = read_state(l).unwrap();
      s.phase = Phase::Swapping;
      s.install_id = Some("0:0".into());
      write_state(l, &s).unwrap();
      let mut s = read_state(l).unwrap();
      let e =
        rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
      assert_eq!(e.code, Code::NotStaged, "{}", e.message);
      refused(l, Code::NotStaged);
      assert!(
        !l.old_path().exists(),
        "the planted tree was not moved next to the install"
      );
      assert!(l.extract_dir().join("App").join("version").exists());
    }

    // A real trial's `.old` passes the same check: the rollback works.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    mark_trial_exited(l);
    assert_eq!(startup_action(l), StartupAction::RollBack);
    let mut s = read_state(l).unwrap();
    assert_eq!(
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault)
        .unwrap()
        .as_deref(),
      Some("2.0.0")
    );
    assert_eq!(installed(l), "1.0.0");
    assert_eq!(read_state(l).unwrap().phase, Phase::Idle);
  }

  /// The tree a rollback puts back is held from its check to its move
  /// (N2 of the denext.8 delta audit): a byte-identical copy put at `.old`'s
  /// name while the verifier runs (what a racing writer in the install's
  /// parent does, timed on `codesign`'s exit) is noticed before the move,
  /// and one put there right before the exchange is noticed after it and
  /// exchanged back. Before: the check passed on one tree and the exchange
  /// installed another. (Unix: identity is device and inode; on Windows the
  /// install directory's ACL is the boundary.)
  #[cfg(unix)]
  #[test]
  fn a_rollback_puts_back_only_the_tree_it_held() {
    // Replaced during the verifier.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    mark_trial_exited(l);
    assert_eq!(startup_action(l), StartupAction::RollBack);
    let old = l.old_path();
    let swapping_verify = |layout: &InstallLayout, from: &str, tree: &Path| {
      fixture_previous_verifier(layout, from, tree)?;
      replace_with_identical_copy(&old);
      Ok(())
    };
    let checks = PreviousChecks {
      verify: &swapping_verify,
      installed_version: &fixture_installed_version,
    };
    let mut s = read_state(l).unwrap();
    let e = rollback_verified(l, &mut s, &checks, &no_fault).unwrap_err();
    assert_eq!(e.code, Code::BundleMismatch, "{}", e.message);
    assert!(e.message.contains("replaced"), "{}", e.message);
    assert_eq!(installed(l), "2.0.0", "the trial app stays installed");
    let st = read_state(l).unwrap();
    assert_eq!(st.phase, Phase::Idle, "{:?}", st.last_error);
    assert!(!st.cleanup);
    assert_eq!(st.rejected, None);
    assert_eq!(
      std::fs::read_to_string(old.join("version")).unwrap(),
      "1.0.0",
      "the copy is left at .old"
    );
    assert!(old.with_extension("moved").join("version").exists());

    // Replaced right before the exchange (or the two-rename move where the
    // file system can't exchange).
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    mark_trial_exited(l);
    let old = l.old_path();
    let hook = |name: &str| -> std::io::Result<()> {
      if (name == "rollback-exchange" || name == "old->install")
        && !old.with_extension("moved").exists()
      {
        replace_with_identical_copy(&old);
      }
      Ok(())
    };
    let mut s = read_state(l).unwrap();
    let e = rollback_verified(l, &mut s, &FIXTURE_CHECKS, &hook).unwrap_err();
    assert_eq!(e.code, Code::Io, "{}", e.message);
    assert!(e.message.contains("replaced"), "{}", e.message);
    assert_eq!(installed(l), "2.0.0", "the move was undone");
    assert!(std::fs::read_dir(&old).is_ok(), "the copy is back at .old");
    let st = read_state(l).unwrap();
    assert_eq!(st.phase, Phase::RollingBack, "{:?}", st.last_error);
    assert!(
      st.last_error
        .as_deref()
        .unwrap_or_default()
        .contains("replaced"),
      "{:?}",
      st.last_error
    );
  }

  /// A rollback is bound to the trial by the record the apply wrote into the
  /// private staging directory, not by the state file (N3, N8 of the
  /// denext.8 delta audit): without the record nothing goes back, whatever
  /// the state's `from` and `to` say; the version marked rejected is the
  /// one installed, not the state's `to`; a `.old` whose digest is not the
  /// record's is refused, with the install path emptied too (the check is
  /// never skipped).
  #[test]
  fn a_rollback_is_bound_to_the_trial_record() {
    // The record is written by the apply and removed by confirm.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    let previous = tree_digest(&l.install).unwrap();
    apply_swap(l, &mut s).unwrap();
    let record = read_trial_record(l).unwrap();
    assert_eq!(record.from, "1.0.0");
    assert_eq!(record.to.as_deref(), Some("2.0.0"));
    assert_eq!(record.previous_digest, previous);
    assert_eq!(tree_digest(&l.old_path()).unwrap(), previous);
    assert!(confirm(l).unwrap());
    assert!(read_trial_record(l).is_none());
    assert!(!l.staging_dir().join(TRIAL_RECORD).exists());

    // A forged state (`from`, `to`) changes nothing: the record's `from` is
    // what `.old` must be, and the installed version is what is rejected.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    mark_trial_exited(l);
    let mut s = read_state(l).unwrap();
    s.from = Some("0.0.1".into());
    s.to = Some("9.9.9".into());
    write_state(l, &s).unwrap();
    let mut s = read_state(l).unwrap();
    assert_eq!(
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault)
        .unwrap()
        .as_deref(),
      Some("2.0.0")
    );
    assert_eq!(installed(l), "1.0.0");
    let st = read_state(l).unwrap();
    assert_eq!(st.rejected.as_deref(), Some("2.0.0"));
    assert_eq!(st.all_rejected(), vec!["2.0.0"]);

    // The record removed: nothing goes back.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    mark_trial_exited(l);
    std::fs::remove_file(l.staging_dir().join(TRIAL_RECORD)).unwrap();
    let mut s = read_state(l).unwrap();
    let e =
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
    assert_eq!(e.code, Code::NotStaged, "{}", e.message);
    assert_eq!(installed(l), "2.0.0");
    assert_eq!(read_state(l).unwrap().rejected, None);

    // A record that is a symlink, or a staging directory others can enter,
    // is no record.
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      let mut s = read_state(l).unwrap();
      apply_swap(l, &mut s).unwrap();
      mark_trial_exited(l);
      let path = l.staging_dir().join(TRIAL_RECORD);
      let real = l.parent.join("elsewhere.json");
      std::fs::rename(&path, &real).unwrap();
      std::os::unix::fs::symlink(&real, &path).unwrap();
      let mut s = read_state(l).unwrap();
      let e =
        rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
      assert_eq!(e.code, Code::NotStaged, "{}", e.message);
      assert_eq!(installed(l), "2.0.0");
      std::fs::remove_file(&path).unwrap();
      std::fs::rename(&real, &path).unwrap();
      std::fs::set_permissions(
        l.staging_dir(),
        std::fs::Permissions::from_mode(0o755),
      )
      .unwrap();
      let mut s = read_state(l).unwrap();
      let e =
        rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
      assert_eq!(e.code, Code::NotStaged, "{}", e.message);
    }

    // The install path emptied (the app renamed away) and `.old` planted:
    // the check runs all the same, and the planted tree is not the record's.
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    mark_trial_exited(l);
    std::fs::rename(&l.install, l.parent.join("renamed-away")).unwrap();
    std::fs::remove_dir_all(l.old_path()).unwrap();
    plant_app(&l.old_path(), "1.0.0");
    let mut s = read_state(l).unwrap();
    let e =
      rollback_verified(l, &mut s, &FIXTURE_CHECKS, &no_fault).unwrap_err();
    assert_eq!(e.code, Code::BundleMismatch, "{}", e.message);
    assert!(!l.install.exists(), "nothing was put at the install path");
    assert!(l.old_path().join("version").exists());
    assert_eq!(read_state(l).unwrap().phase, Phase::Idle);
  }

  #[test]
  fn interrupted_rollback_resumes() {
    for failing in ["install->failed", "old->install"] {
      let f = fixture(Some("2.0.0"));
      let l = &f.layout;
      let mut s = read_state(l).unwrap();
      apply_swap(l, &mut s).unwrap();
      let mut s = read_state(l).unwrap();
      // The two-rename restore (no exchange), failing at `failing`.
      let hook = |name: &str| -> std::io::Result<()> {
        if name == failing || name == "rollback-exchange" {
          return Err(std::io::Error::other("injected"));
        }
        Ok(())
      };
      assert!(rollback_with(l, &mut s, &hook).is_err(), "{failing}");
      // Never an empty install path.
      assert!(l.install.exists(), "{failing}");
      // A rerun (the next helper) completes it.
      let mut s = read_state(l).unwrap();
      assert_eq!(s.phase, Phase::RollingBack, "{failing}");
      assert_eq!(
        rollback_and_clean(l, &mut s).unwrap().as_deref(),
        Some("2.0.0")
      );
      assert_eq!(installed(l), "1.0.0", "{failing}");
      assert!(!l.failed_path().exists());
    }
  }

  #[cfg(unix)]
  #[test]
  fn undeletable_failed_install_is_cleaned_at_next_start() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: getuid has no preconditions.
    if unsafe { libc::getuid() } == 0 {
      return; // root ignores the mode bits this relies on
    }
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    // The new install holds a read-only directory with a file: removing the
    // failed install fails (as a running exe does on Windows).
    let locked = l.install.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("f"), b"x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555))
      .unwrap();
    let mut s = read_state(l).unwrap();
    assert_eq!(
      rollback_and_clean(l, &mut s).unwrap().as_deref(),
      Some("2.0.0")
    );
    assert_eq!(installed(l), "1.0.0");
    assert!(l.failed_path().exists());
    assert!(read_state(l).unwrap().cleanup);
    std::fs::set_permissions(
      l.failed_path().join("locked"),
      std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
    assert!(!l.failed_path().exists());
    assert!(!read_state(l).unwrap().cleanup);
  }

  /// The helper's rollback relaunches the previous app before it deletes
  /// anything, and a failed install that refuses deletion (a file in use, as
  /// the helper's own executable is on Windows) neither delays nor blocks the
  /// relaunch: one attempt per entry, the marker kept, `cleanup` left set.
  #[cfg(unix)]
  #[test]
  fn helper_rollback_relaunches_before_a_stuck_cleanup() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: getuid has no preconditions.
    if unsafe { libc::getuid() } == 0 {
      return; // root ignores the mode bits this relies on
    }
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    // Every deletion attempt inside the (soon failed) install is refused.
    let locked = l.install.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("f"), b"x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555))
      .unwrap();
    let log = || {
      std::fs::read_to_string(
        l.parent.join(format!(".{}.denext-update.log", l.name)),
      )
      .unwrap_or_default()
    };
    let mut relaunches = Vec::new();
    let mut s = read_state(l).unwrap();
    let started = Instant::now();
    let code =
      helper_rollback(l, &mut s, &ACCEPT_PREVIOUS, &mut |state, marker| {
        // At the relaunch the rollback is recorded and logged, and nothing
        // has been deleted yet.
        assert_eq!(state.phase, Phase::Idle);
        relaunches.push((
          read_state(l).map(|s| (s.phase, s.cleanup)),
          marker,
          log().contains("rolled back Some(\"2.0.0\")"),
          l.failed_path().join("locked").exists(),
        ));
        0
      });
    assert_eq!(code, 0);
    assert!(
      started.elapsed() < Duration::from_secs(5),
      "{:?}",
      started.elapsed()
    );
    assert_eq!(
      relaunches,
      vec![(
        Some((Phase::Idle, true)),
        Some(format!("{ROLLED_BACK_ARG}2.0.0")),
        true,
        true,
      )]
    );
    assert_eq!(installed(l), "1.0.0");
    // The undeletable part stays, still provably this app's (marker kept),
    // for the next start.
    assert!(l.failed_path().join("locked").exists());
    assert!(is_install_copy(l.kind, &l.failed_path()));
    assert!(read_state(l).unwrap().cleanup);
    assert!(log().contains("rollback cleanup: failed install removed: false"));
    std::fs::set_permissions(
      l.failed_path().join("locked"),
      std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
    assert!(!l.failed_path().exists());
    assert!(!read_state(l).unwrap().cleanup);
  }

  #[test]
  fn watchdog_gives_up_after_repeated_attempts() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    assert_eq!(startup_action(l), StartupAction::Continue { trial: true });
    mark_trial_exited(l);
    for _ in 0..MAX_HELPER_ATTEMPTS {
      assert_eq!(startup_action(l), StartupAction::RollBack);
    }
    assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
    assert_eq!(read_state(l).unwrap().phase, Phase::Idle);
  }

  #[test]
  fn state_of_another_install_is_ignored() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    s.install = "/elsewhere/App".into();
    write_state(l, &s).unwrap();
    assert!(read_state(l).is_none());
    // A garbled state file too.
    std::fs::write(l.state_path(), b"{").unwrap();
    assert!(read_state(l).is_none());
    assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
  }

  #[test]
  fn staged_entry_names_are_plain() {
    let f = fixture(None);
    let l = &f.layout;
    let mut s = UpdateState::new(l);
    for bad in ["../x", "a/b", "..", "", "a\\b"] {
      s.entry = Some(bad.into());
      assert!(s.staged_path(l).is_none(), "{bad}");
    }
  }

  #[test]
  fn confirm_crash_before_cleanup_finishes_at_next_start() {
    let f = fixture(Some("2.0.0"));
    let l = &f.layout;
    let mut s = read_state(l).unwrap();
    apply_swap(l, &mut s).unwrap();
    // Simulate: the state reached idle+cleanup but .old was not deleted.
    let mut s = read_state(l).unwrap();
    s.phase = Phase::Idle;
    s.cleanup = true;
    write_state(l, &s).unwrap();
    assert!(l.old_path().exists());
    assert_eq!(startup_action(l), StartupAction::Continue { trial: false });
    assert!(!l.old_path().exists());
    assert!(!read_state(l).unwrap().cleanup);
  }

  #[test]
  fn bundle_runtime_follows_the_host_search_order() {
    let t = tempfile::tempdir().unwrap();
    let macos = t.path().join("A.app/Contents/MacOS");
    let frameworks = t.path().join("A.app/Contents/Frameworks");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::create_dir_all(&frameworks).unwrap();
    let exe = macos.join("host");
    assert_eq!(bundle_runtime_path(&exe), None);
    std::fs::write(macos.join("libruntime.dylib"), b"").unwrap();
    assert_eq!(
      bundle_runtime_path(&exe),
      Some(macos.join("libruntime.dylib"))
    );
    std::fs::write(frameworks.join("libruntime.dylib"), b"").unwrap();
    assert_eq!(
      bundle_runtime_path(&exe),
      Some(frameworks.join("libruntime.dylib"))
    );
  }

  #[test]
  fn helper_args() {
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
      parse_helper_args(&a(&["x", "run", HELPER_ARG, "apply", "42"])),
      Some((HelperMode::Apply, 42))
    );
    assert_eq!(
      parse_helper_args(&a(&["x", "run", HELPER_ARG, "rollback", "7"])),
      Some((HelperMode::Rollback, 7))
    );
    assert_eq!(
      parse_helper_args(&a(&["x", "run", HELPER_ARG, "rm", "7"])),
      None
    );
    assert_eq!(parse_helper_args(&a(&["x", "run", "main.ts"])), None);
    assert_eq!(
      parse_helper_args(&a(&["x", "run", HELPER_ARG, "apply", "-1"])),
      None
    );
  }

  #[test]
  fn waits_for_an_exited_process() {
    let mut child = if cfg!(windows) {
      std::process::Command::new("cmd")
        .args(["/C", "exit 0"])
        .spawn()
    } else {
      std::process::Command::new("true").spawn()
    }
    .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert!(wait_for_exit(pid, Duration::from_secs(5)));
    // Our own pid never exits within the timeout.
    let start = Instant::now();
    assert!(!wait_for_exit(
      std::process::id(),
      Duration::from_millis(300)
    ));
    assert!(start.elapsed() >= Duration::from_millis(250));
  }
}
