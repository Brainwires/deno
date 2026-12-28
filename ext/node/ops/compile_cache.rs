// Copyright 2026 the Denext authors. MIT license.

//! denext: the per-user parts of Node's compile cache
//! (`module.enableCompileCache()`) that JavaScript must not see: the default
//! cache directory under the Deno cache directory, and the key that
//! authenticates every cache entry.
//!
//! V8 runs whatever code cache it is given once the source length and flags
//! match, so an entry must come from this user's own runtime compiling that
//! very source. Each entry carries an HMAC-SHA256, under a per-user key kept
//! in `<DENO_DIR>/node_compile_cache.key`, over the module's cache name, the
//! SHA-256 of its source and V8's code cache. The key never reaches
//! JavaScript, so a program that can write a cache directory (say with only
//! `--allow-write=/tmp`) but not read the key can't make an entry another
//! program accepts, and an entry made for one source is refused for any
//! other, even one with the same length and CRC-32.

use std::borrow::Cow;
use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;

use deno_core::OpState;
use deno_core::op2;
use deno_permissions::OpenAccessKind;
use deno_permissions::PermissionsContainer;
use hmac::Hmac;
use hmac::Mac;
use sha2::Digest;
use sha2::Sha256;

const KEY_LEN: usize = 32;
const MAC_LEN: usize = 32;
const KEY_FILE: &str = "node_compile_cache.key";
const DEFAULT_DIR: &str = "node_compile_cache";
const MAC_DOMAIN: &[u8] = b"denext node compile cache v1\0";

/// The Deno cache directory, resolved as `deno_cache_dir::resolve_deno_dir`
/// does: `DENO_DIR`, then `$XDG_CACHE_HOME/deno`, the OS cache directory's
/// `deno`, and `~/.deno`.
fn deno_dir() -> Option<PathBuf> {
  use sys_traits::EnvCacheDir;
  use sys_traits::EnvCurrentDir;
  use sys_traits::EnvHomeDir;
  use sys_traits::EnvVar;
  use sys_traits::impls::RealSys;

  let sys = RealSys;
  let root = if let Some(dir) = sys.env_var_path("DENO_DIR") {
    dir
  } else if let Some(dir) = sys.env_var_path("XDG_CACHE_HOME") {
    dir.join("deno")
  } else if let Some(dir) = sys.env_cache_dir() {
    dir.join("deno")
  } else {
    sys.env_home_dir()?.join(".deno")
  };
  if root.is_absolute() {
    Some(root)
  } else {
    #[allow(
      clippy::disallowed_methods,
      reason = "resolves a relative DENO_DIR as the CLI does"
    )]
    let cwd = sys.env_current_dir().ok()?;
    Some(cwd.join(root))
  }
}

/// `<DENO_DIR>/node_compile_cache`: the directory `enableCompileCache()`
/// uses when it is given none and `NODE_COMPILE_CACHE` is unset. Unlike
/// Node's `os.tmpdir()`, a program can only write it when it is granted the
/// Deno cache directory.
#[op2]
#[string]
pub fn op_node_compile_cache_default_dir() -> Option<String> {
  Some(deno_dir()?.join(DEFAULT_DIR).to_string_lossy().into_owned())
}

/// The per-user key, once resolved (or handed over: [`use_handed_over_key`]).
static KEY: OnceLock<Option<[u8; KEY_LEN]>> = OnceLock::new();

fn key() -> Option<&'static [u8; KEY_LEN]> {
  KEY
    .get_or_init(|| {
      let dir = deno_dir()?;
      load_or_create_key(&dir).ok()
    })
    .as_ref()
}

/// The per-user key, loaded (or created) now, for the kernel sandbox's
/// re-exec to hand to the confined image: that image can't read
/// `<DENO_DIR>/node_compile_cache.key` (DENO_DIR is read-only there, and only
/// its cache folders), and the key must not be readable to what the
/// confined program starts either, so it reaches that image alone, in a
/// descriptor it reads and closes before any user code runs.
pub fn key_for_handover() -> Option<[u8; KEY_LEN]> {
  key().copied()
}

/// Uses `key`, which the image before a kernel sandbox re-exec loaded
/// ([`key_for_handover`]), instead of reading the key file. Call it before
/// any compile cache op runs; it does nothing once the key is resolved.
pub fn use_handed_over_key(key: [u8; KEY_LEN]) {
  let _ = KEY.set(Some(key));
}

/// The key's length in bytes.
pub const HANDOVER_KEY_LEN: usize = KEY_LEN;

#[allow(
  clippy::disallowed_methods,
  reason = "requires real fs: the per-user key lives in the Deno cache \
   directory, outside the program's file system view and permissions"
)]
fn load_or_create_key(deno_dir: &Path) -> std::io::Result<[u8; KEY_LEN]> {
  use std::io::Write;

  create_private_dir(deno_dir)?;
  if let Some(reason) = compile_cache_untrusted_dir(deno_dir) {
    return Err(std::io::Error::other(reason));
  }
  let path = deno_dir.join(KEY_FILE);
  match read_key(&path) {
    Ok(key) => return Ok(key),
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
    Err(err) => return Err(err),
  }
  let mut key = [0u8; KEY_LEN];
  {
    use rand::RngCore;
    rand::rngs::OsRng.fill_bytes(&mut key);
  }
  // Written in full to a private temporary file, then linked into place:
  // the link fails if another process made the key first, and that key is
  // read instead.
  let tmp =
    deno_dir.join(format!("{KEY_FILE}.{}.{:016x}", std::process::id(), {
      use rand::RngCore;
      rand::rngs::OsRng.next_u64()
    }));
  let mut options = std::fs::OpenOptions::new();
  options.write(true).create_new(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
  }
  let result = (|| {
    let mut file = options.open(&tmp)?;
    file.write_all(&key)?;
    file.sync_all()?;
    drop(file);
    std::fs::hard_link(&tmp, &path)
  })();
  let _ = std::fs::remove_file(&tmp);
  match result {
    Ok(()) => Ok(key),
    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
      read_key(&path)
    }
    Err(err) => Err(err),
  }
}

#[allow(
  clippy::disallowed_methods,
  reason = "requires real fs: see load_or_create_key"
)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
  let mut builder = std::fs::DirBuilder::new();
  builder.recursive(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::DirBuilderExt;
    builder.mode(0o700);
  }
  builder.create(dir)
}

/// The key, from a regular file of exactly `KEY_LEN` bytes that the current
/// user owns and nobody else can read or write.
#[allow(
  clippy::disallowed_methods,
  reason = "requires real fs: see load_or_create_key"
)]
fn read_key(path: &Path) -> std::io::Result<[u8; KEY_LEN]> {
  use std::io::Read;

  let mut options = std::fs::OpenOptions::new();
  options.read(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(libc::O_NOFOLLOW);
  }
  let mut file = options.open(path)?;
  let metadata = file.metadata()?;
  if !metadata.is_file() || metadata.len() != KEY_LEN as u64 {
    return Err(std::io::Error::other(format!(
      "'{}' is not a {KEY_LEN}-byte file",
      path.display()
    )));
  }
  #[cfg(unix)]
  {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    if metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
      return Err(std::io::Error::other(format!(
        "'{}' is not private to the current user",
        path.display()
      )));
    }
  }
  let mut key = [0u8; KEY_LEN];
  file.read_exact(&mut key)?;
  Ok(key)
}

fn entry_mac(
  key: &[u8; KEY_LEN],
  name: &str,
  source: &[u8],
  payload: &[u8],
) -> Hmac<Sha256> {
  let mut mac =
    <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length");
  mac.update(MAC_DOMAIN);
  mac.update(&(name.len() as u64).to_le_bytes());
  mac.update(name.as_bytes());
  mac.update(&Sha256::digest(source));
  mac.update(&(payload.len() as u64).to_le_bytes());
  mac.update(payload);
  mac
}

/// The MAC a cache entry for `name` (the module's cache name: its type and
/// path, relative in portable mode) with this `source` and V8 `payload`
/// carries. Empty when the per-user key is unavailable, in which case
/// nothing is written.
#[op2]
#[buffer]
pub fn op_node_compile_cache_mac(
  #[string] name: &str,
  #[buffer] source: &[u8],
  #[buffer] payload: &[u8],
) -> Vec<u8> {
  let Some(key) = key() else {
    return Vec::new();
  };
  entry_mac(key, name, source, payload)
    .finalize()
    .into_bytes()
    .to_vec()
}

/// Whether `mac` authenticates a cache entry for `name` with this `source`
/// and V8 `payload` (constant-time). `false` when the key is unavailable.
#[op2(fast)]
pub fn op_node_compile_cache_verify(
  #[string] name: &str,
  #[buffer] source: &[u8],
  #[buffer] payload: &[u8],
  #[buffer] mac: &[u8],
) -> bool {
  let Some(key) = key() else {
    return false;
  };
  mac.len() == MAC_LEN
    && entry_mac(key, name, source, payload)
      .verify_slice(mac)
      .is_ok()
}

/// Whether the per-user key is available, so entries can be authenticated.
#[op2(fast)]
pub fn op_node_compile_cache_key_available() -> bool {
  key().is_some()
}

/// The current user's id, for the cache directory's tag and the owner check
/// on each entry (`uv_os_getuid` in Node's `CompileCacheHandler`). Node's
/// compile cache reads it internally, so `enableCompileCache()` must not
/// need `--allow-sys=uid`: a program that can read the cache directory sees
/// the same id as the owner of the files the runtime writes there. `None`
/// on Windows, as `process.getuid` is undefined there.
#[op2]
#[smi]
pub fn op_node_compile_cache_uid() -> Option<u32> {
  #[cfg(unix)]
  {
    // SAFETY: getuid() takes no arguments and cannot fail.
    Some(unsafe { libc::getuid() })
  }
  #[cfg(not(unix))]
  {
    None
  }
}

/// denext: whether Node's compile cache may load code from `dir`, the
/// version-tagged cache directory `module.enableCompileCache()` just created.
/// V8's code cache check (magic number, version and flag hashes, source
/// length) is not a MAC, and its deserializer trusts the bytes it is given,
/// so the cache must only ever hold files the current user wrote. On Unix
/// `dir` must be a real directory owned by the current user that nobody
/// else can write to, and every directory above it, along the path as given
/// and along its canonical path, must be owned by the current user or root
/// and not writable by others unless it has the sticky bit (`/tmp`); a
/// symlink on the way must be owned by the current user or root. Group write
/// on the current user's directory is allowed when the group is the user's
/// private group. Returns
/// the reason the directory is refused, or `None`. Elsewhere the per-user
/// temporary directory and ACLs apply, and this returns `None`.
#[op2(stack_trace)]
#[string]
pub fn op_node_compile_cache_untrusted_dir(
  state: &mut OpState,
  #[string] dir: String,
) -> Result<Option<String>, deno_permissions::PermissionCheckError> {
  let checked = state.borrow_mut::<PermissionsContainer>().check_open(
    Cow::Borrowed(Path::new(&dir)),
    OpenAccessKind::Read,
    Some("node:module.enableCompileCache()"),
  )?;
  Ok(compile_cache_untrusted_dir(&checked))
}

#[cfg(unix)]
#[allow(
  clippy::disallowed_methods,
  reason = "requires real fs: ownership and modes of the on-disk cache \
   directory and its ancestors, which the FileSystem trait doesn't expose"
)]
pub(crate) fn compile_cache_untrusted_dir(dir: &Path) -> Option<String> {
  use std::os::unix::fs::MetadataExt;

  // SAFETY: geteuid has no preconditions and cannot fail.
  let uid = unsafe { libc::geteuid() };
  let trusted_owner = |owner: u32| owner == uid || owner == 0;
  // Writable by someone other than its owner. Group write counts unless the
  // directory is the current user's and its group is the user's private
  // group (umask 002 with user private groups), as OpenSSH's
  // `secure_permissions()` allows.
  let writable_by_others = |metadata: &std::fs::Metadata| {
    let mode = metadata.mode();
    if mode & 0o002 != 0 {
      return true;
    }
    mode & 0o020 != 0
      && !(metadata.uid() == uid && is_private_group(metadata.gid(), uid))
  };
  let open_writable = |metadata: &std::fs::Metadata| {
    writable_by_others(metadata) && metadata.mode() & 0o1000 == 0
  };

  if !dir.is_absolute() {
    return Some(format!("'{}' is not an absolute path", dir.display()));
  }
  // The path as given: the cache's reads and writes go through it.
  for ancestor in dir.ancestors() {
    let metadata = match std::fs::symlink_metadata(ancestor) {
      Ok(metadata) => metadata,
      Err(err) => return Some(format!("'{}': {err}", ancestor.display())),
    };
    if !trusted_owner(metadata.uid()) {
      return Some(format!(
        "'{}' is not owned by the current user or root",
        ancestor.display()
      ));
    }
    if metadata.is_dir() && open_writable(&metadata) {
      return Some(format!(
        "'{}' is writable by other users",
        ancestor.display()
      ));
    }
  }
  // The canonical path: where a symlink on the way leads.
  let canonical = match std::fs::canonicalize(dir) {
    Ok(canonical) => canonical,
    Err(err) => return Some(format!("'{}': {err}", dir.display())),
  };
  for ancestor in canonical.ancestors() {
    let metadata = match canonical_ancestor_metadata(ancestor) {
      Ok(metadata) => metadata,
      Err(err) => return Some(format!("'{}': {err}", ancestor.display())),
    };
    if !trusted_owner(metadata.uid()) {
      return Some(format!(
        "'{}' is not owned by the current user or root",
        ancestor.display()
      ));
    }
    if open_writable(&metadata) {
      return Some(format!(
        "'{}' is writable by other users",
        ancestor.display()
      ));
    }
  }
  // The cache directory itself: the current user's, and only theirs to write.
  let metadata = match std::fs::symlink_metadata(dir) {
    Ok(metadata) => metadata,
    Err(err) => return Some(format!("'{}': {err}", dir.display())),
  };
  if !metadata.is_dir() {
    return Some(format!("'{}' is not a directory", dir.display()));
  }
  if metadata.uid() != uid {
    return Some(format!(
      "'{}' is not owned by the current user",
      dir.display()
    ));
  }
  if writable_by_others(&metadata) {
    return Some(format!("'{}' is writable by other users", dir.display()));
  }
  None
}

/// The metadata of a folder on the canonical path of a compile cache
/// directory, which must be a folder and not a symlink (one swapped in since
/// the path was canonicalized is refused).
///
/// denext: read without opening the folder for reading, so the walk works
/// under the kernel sandbox, which refuses reading a folder outside the read
/// grant (the ancestors of a granted cache folder usually are) but not its
/// metadata. Linux: an `O_PATH | O_NOFOLLOW` descriptor (`fstat` needs no
/// read access, and Landlock doesn't mediate it). Elsewhere (macOS, whose
/// Seatbelt profile refuses `file-read-data` but allows
/// `file-read-metadata`): `lstat`, the folder required.
#[cfg(unix)]
#[allow(
  clippy::disallowed_methods,
  reason = "requires real fs: see compile_cache_untrusted_dir"
)]
fn canonical_ancestor_metadata(
  ancestor: &Path,
) -> std::io::Result<std::fs::Metadata> {
  #[cfg(any(target_os = "linux", target_os = "android"))]
  {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
      .read(true)
      .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_PATH)
      .open(ancestor)
      .and_then(|file| file.metadata())
  }
  #[cfg(not(any(target_os = "linux", target_os = "android")))]
  {
    let metadata = std::fs::symlink_metadata(ancestor)?;
    if !metadata.is_dir() {
      // what the `O_NOFOLLOW | O_DIRECTORY` open of a symlink or a file
      // fails with
      return Err(std::io::Error::from_raw_os_error(libc::ENOTDIR));
    }
    Ok(metadata)
  }
}

/// Whether `gid` is the private group of the user `uid`: the user's primary
/// group, named after the user, with no member but the user. A lookup that
/// fails is not a private group.
#[cfg(unix)]
fn is_private_group(gid: u32, uid: u32) -> bool {
  use std::ffi::CStr;

  let mut buf = vec![0 as libc::c_char; 16 * 1024];
  // SAFETY: an all-zero `passwd` is a valid value for getpwuid_r to fill.
  let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
  let mut found: *mut libc::passwd = std::ptr::null_mut();
  // SAFETY: the pointers are valid for the call and `buf.len()` is the
  // buffer's size; getpwuid_r writes only within them.
  let rc = unsafe {
    libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut found)
  };
  if rc != 0 || found.is_null() || pwd.pw_name.is_null() || pwd.pw_gid != gid {
    return false;
  }
  // SAFETY: getpwuid_r succeeded, so pw_name is a NUL-terminated string in
  // `buf`, which is still alive.
  let user = unsafe { CStr::from_ptr(pwd.pw_name) }.to_bytes().to_vec();

  let mut group_buf = vec![0 as libc::c_char; 64 * 1024];
  // SAFETY: an all-zero `group` is a valid value for getgrgid_r to fill.
  let mut grp: libc::group = unsafe { std::mem::zeroed() };
  let mut found: *mut libc::group = std::ptr::null_mut();
  // SAFETY: as for getpwuid_r above.
  let rc = unsafe {
    libc::getgrgid_r(
      gid,
      &mut grp,
      group_buf.as_mut_ptr(),
      group_buf.len(),
      &mut found,
    )
  };
  if rc != 0 || found.is_null() || grp.gr_name.is_null() {
    return false;
  }
  // SAFETY: getgrgid_r succeeded, so gr_name is a NUL-terminated string in
  // `group_buf`, which is still alive.
  if unsafe { CStr::from_ptr(grp.gr_name) }.to_bytes() != user.as_slice() {
    return false;
  }
  let mut member = grp.gr_mem;
  if member.is_null() {
    return true;
  }
  loop {
    // SAFETY: gr_mem is a NULL-terminated array of NUL-terminated strings
    // in `group_buf`; `member` stays within it until the NULL entry.
    let name = unsafe { *member };
    if name.is_null() {
      return true;
    }
    // SAFETY: see above.
    if unsafe { CStr::from_ptr(name) }.to_bytes() != user.as_slice() {
      return false;
    }
    // SAFETY: the entry wasn't the terminating NULL, so the next one exists.
    member = unsafe { member.add(1) };
  }
}

#[cfg(not(unix))]
pub(crate) fn compile_cache_untrusted_dir(_dir: &Path) -> Option<String> {
  None
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn mac_binds_name_source_and_payload() {
    let key = [7u8; KEY_LEN];
    let mac = entry_mac(&key, "a.js", b"source", b"payload")
      .finalize()
      .into_bytes();
    assert!(
      entry_mac(&key, "a.js", b"source", b"payload")
        .verify_slice(&mac)
        .is_ok()
    );
    assert!(
      entry_mac(&key, "b.js", b"source", b"payload")
        .verify_slice(&mac)
        .is_err()
    );
    assert!(
      entry_mac(&key, "a.js", b"sourcf", b"payload")
        .verify_slice(&mac)
        .is_err()
    );
    assert!(
      entry_mac(&key, "a.js", b"source", b"payloae")
        .verify_slice(&mac)
        .is_err()
    );
    assert!(
      entry_mac(&[8u8; KEY_LEN], "a.js", b"source", b"payload")
        .verify_slice(&mac)
        .is_err()
    );
  }
}
