// Copyright 2026 the Denext authors. MIT license.

//! denext (DENEXT.md item 619): the local IPC namespace of a packaged desktop
//! app, granted as one network entry, `unix:$DENO_DESKTOP_IPC`.
//!
//! denext's `localIpcPath(name)` (`src/desktop/local-ipc.ts` in the denext
//! repo) puts the app's local IPC channels at:
//!
//! - macOS / Linux: `<app data>/ipc/<name>.sock`, `<app data>` being the app's
//!   per-user data folder for its sanitized identifier (the folder
//!   `$DENO_DESKTOP_DATA` names, for an identifier sanitizing leaves alone);
//! - Windows: `\\.\pipe\<appId>.<user>.<name>`, `<appId>` the sanitized
//!   identifier and `<user>` [`user_token`].
//!
//! The token grants the whole namespace: on Unix any socket directly in that
//! folder ([`DesktopIpcNamespace::Folder`]), on Windows any pipe whose path is
//! that prefix and one more name ([`DesktopIpcNamespace::PipePrefix`]). Only
//! a packaged desktop app with an identifier computes one
//! ([`register_desktop_ipc_namespace`], called by the desktop runtime before
//! its permissions are parsed); anywhere else the entry is refused with
//! [`crate::NetDescriptorParseError::DesktopIpcToken`].
//!
//! The functions here are the Rust twin of denext's `sanitizeAppId` and
//! `localIpcUserToken`; the tests pin both to the same vectors.

use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;

use sha2::Digest;

/// The token, after `unix:` in a net, net-connect or net-listen grant (or
/// denial), that names the app's whole local IPC namespace.
pub const DESKTOP_IPC_TOKEN: &str = "$DENO_DESKTOP_IPC";

/// The whole net entry: `unix:$DENO_DESKTOP_IPC`.
pub const DESKTOP_IPC_NET_ENTRY: &str = "unix:$DENO_DESKTOP_IPC";

/// What the Windows pipe paths of the namespace start with before the app
/// identifier.
const PIPE_ROOT: &str = r"\\.\pipe\";

/// A packaged desktop app's local IPC namespace.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DesktopIpcNamespace {
  /// macOS / Linux: any Unix socket directly in this folder
  /// (`<app data>/ipc`), never one in a folder beneath it.
  Folder(PathBuf),
  /// Windows: any pipe whose path is this prefix
  /// (`\\.\pipe\<appId>.<user>.`) followed by one non-empty name with no
  /// `\`, `/` or NUL.
  PipePrefix(String),
}

impl DesktopIpcNamespace {
  /// The namespace of the app whose sanitized identifier is `app_id` on
  /// Windows, for the user `user_token` ([`user_token`]).
  pub fn windows(app_id: &str, user_token: &str) -> Self {
    Self::PipePrefix(format!("{PIPE_ROOT}{app_id}.{user_token}."))
  }

  /// The namespace in the app's data folder `data_dir` (macOS / Linux):
  /// `<data_dir>/ipc`.
  pub fn unix(data_dir: &Path) -> Self {
    Self::Folder(data_dir.join("ipc"))
  }

  /// Whether the socket or pipe `path` is in the namespace, for an allow
  /// rule: matched with its exact spelling, as an exact `unix:` allow rule is
  /// (folding would widen it on a case-sensitive volume). `path` is the
  /// checked socket path (absolute and lexically normalized on Unix).
  pub fn covers(&self, path: &Path) -> bool {
    match self {
      Self::Folder(dir) => {
        path.is_absolute()
          && path.file_name().is_some()
          && path.parent() == Some(dir.as_path())
      }
      Self::PipePrefix(prefix) => path
        .to_str()
        .and_then(|p| p.strip_prefix(prefix.as_str()))
        .is_some_and(is_pipe_name),
    }
  }

  /// Whether `path` is in the namespace, for a deny rule: folded with
  /// `key` (the comparison key every path scope uses) on Unix, and ASCII
  /// case-insensitively on Windows (pipe names are case-insensitive), so a
  /// case-variant spelling can't slip past the denial. A pipe path is denied
  /// on its prefix alone, whatever follows it.
  pub(crate) fn covers_for_deny(
    &self,
    path: &Path,
    key: fn(&Path) -> PathBuf,
  ) -> bool {
    match self {
      Self::Folder(dir) => {
        path.file_name().is_some()
          && path.parent().is_some_and(|parent| key(parent) == key(dir))
      }
      Self::PipePrefix(prefix) => path.to_str().is_some_and(|p| {
        p.len() >= prefix.len()
          && p.is_char_boundary(prefix.len())
          && p[..prefix.len()].eq_ignore_ascii_case(prefix)
      }),
    }
  }

  /// The Windows pipe prefix, if this is one.
  pub fn pipe_prefix(&self) -> Option<&str> {
    match self {
      Self::PipePrefix(prefix) => Some(prefix),
      Self::Folder(_) => None,
    }
  }
}

/// One pipe name after the prefix: not empty, no separator, no NUL.
fn is_pipe_name(rest: &str) -> bool {
  !rest.is_empty() && !rest.contains(['\\', '/', '\0'])
}

/// The identifier denext names the channels with: every UTF-16 code unit
/// outside `[A-Za-z0-9._-]` replaced by `-` (denext's `sanitizeAppId`, a
/// regular expression without the `u` flag, so a character outside the Basic
/// Multilingual Plane becomes two). `None` when no ASCII letter or digit is
/// left (denext throws there).
pub fn sanitize_app_id(app_id: &str) -> Option<String> {
  let mut out = String::with_capacity(app_id.len());
  for c in app_id.chars() {
    if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
      out.push(c);
    } else {
      for _ in 0..c.len_utf16() {
        out.push('-');
      }
    }
  }
  out
    .bytes()
    .any(|b| b.is_ascii_alphanumeric())
    .then_some(out)
}

/// The per-user part of a Windows pipe name (denext's `localIpcUserToken`):
/// the first 12 hex digits of the SHA-256 of `profile:<folder>` (the profile
/// folder trimmed, `/` as `\`, lowercased: Windows paths are
/// case-insensitive) when the profile folder is set and not blank, else of
/// `user:<name>` (the user name lowercased, empty when unset).
///
/// `profile` is `USERPROFILE` when it is set (even empty), else `HOME`;
/// `user` is `USERNAME`. Stable for a user, different between users, and not
/// the name itself; not a secret.
pub fn user_token(profile: Option<&str>, user: Option<&str>) -> String {
  let profile = profile.map(str::trim).filter(|p| !p.is_empty());
  let source = match profile {
    Some(profile) => {
      format!("profile:{}", profile.replace('/', "\\").to_lowercase())
    }
    None => format!("user:{}", user.unwrap_or("").to_lowercase()),
  };
  let digest = sha2::Sha256::digest(source.as_bytes());
  let mut hex = String::with_capacity(12);
  for byte in &digest[..6] {
    hex.push_str(&format!("{byte:02x}"));
  }
  hex
}

/// [`user_token`] from the environment, read through `env`, as denext reads
/// it: `USERPROFILE` (else `HOME`) and `USERNAME`.
pub fn user_token_from_env(
  env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> String {
  let lossy = |v: std::ffi::OsString| v.to_string_lossy().into_owned();
  let profile = env("USERPROFILE").or_else(|| env("HOME")).map(lossy);
  let user = env("USERNAME").map(lossy);
  user_token(profile.as_deref(), user.as_deref())
}

static REGISTERED: OnceLock<DesktopIpcNamespace> = OnceLock::new();

/// Makes `namespace` what `unix:$DENO_DESKTOP_IPC` names in this process.
/// The desktop runtime calls it once, before it parses the app's baked
/// permissions, and only for a packaged app with an identifier whose grant
/// holds the token. A second call with the same namespace is a no-op; one
/// with another is refused (`Err` with the namespace already registered):
/// one process never names two.
pub fn register_desktop_ipc_namespace(
  namespace: DesktopIpcNamespace,
) -> Result<(), &'static DesktopIpcNamespace> {
  let registered = REGISTERED.get_or_init(|| namespace.clone());
  if *registered == namespace {
    Ok(())
  } else {
    Err(registered)
  }
}

/// The namespace [`register_desktop_ipc_namespace`] registered, if any.
pub fn registered_desktop_ipc_namespace() -> Option<&'static DesktopIpcNamespace>
{
  REGISTERED.get()
}

/// Whether `path` is a Windows pipe in the registered namespace: such a
/// pipe needs no file system grant (`check_open` would ask for every
/// permission for a device path), only the network grant, which the net
/// check after it still makes. Never true on Unix, whose sockets are files
/// the namespace's folder grants cover.
pub fn registered_namespace_covers_pipe(path: &Path) -> bool {
  registered_desktop_ipc_namespace().is_some_and(|ns| {
    matches!(ns, DesktopIpcNamespace::PipePrefix(_)) && ns.covers(path)
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn identity(p: &Path) -> PathBuf {
    p.to_path_buf()
  }

  fn lower(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
  }

  // The vectors denext's `localIpcUserToken` gives (the first 12 hex digits
  // of the SHA-256 of `user:alice`, `profile:c:\users\alice`, `user:`).
  // denext's `tests/desktop-local-ipc.test.ts` is to pin the same pairs
  // (DENEXT.md item 619), so the two definitions can't drift apart.
  #[test]
  fn user_token_matches_denext_vectors() {
    assert_eq!(user_token(None, Some("alice")), "dabd1db8d35a");
    assert_eq!(user_token(None, Some("Alice")), "dabd1db8d35a");
    assert_eq!(
      user_token(Some(r"C:\Users\Alice"), Some("bob")),
      "9a57d239a892"
    );
    assert_eq!(user_token(Some("c:/users/alice"), None), "9a57d239a892");
    assert_eq!(
      user_token(Some(r"  C:\Users\Alice  "), None),
      "9a57d239a892"
    );
    // a blank profile falls back to the user name, and no name is `user:`
    assert_eq!(
      user_token(Some("  "), Some("bob")),
      user_token(None, Some("bob"))
    );
    assert_eq!(user_token(Some(""), None), "0a478cd08199");
    assert_eq!(user_token(None, None), "0a478cd08199");
    assert_ne!(
      user_token(None, Some("alice")),
      user_token(None, Some("bob"))
    );
  }

  #[test]
  fn user_token_from_env_reads_userprofile_then_home() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
      move |name: &str| {
        vars
          .iter()
          .find(|(k, _)| *k == name)
          .map(|(_, v)| std::ffi::OsString::from(v))
      }
    };
    let profile = user_token(Some(r"C:\Users\Alice"), None);
    assert_eq!(
      user_token_from_env(env(&[
        ("USERPROFILE", r"C:\Users\Alice"),
        ("HOME", "/home/x"),
        ("USERNAME", "bob"),
      ])),
      profile
    );
    assert_eq!(
      user_token_from_env(env(&[("HOME", r"C:\Users\Alice")])),
      profile
    );
    // set but empty: no fallback to HOME (denext's `??`), then the user name
    assert_eq!(
      user_token_from_env(env(&[
        ("USERPROFILE", ""),
        ("HOME", r"C:\Users\Alice"),
        ("USERNAME", "bob"),
      ])),
      user_token(None, Some("bob"))
    );
  }

  #[test]
  fn sanitize_app_id_matches_denext() {
    assert_eq!(
      sanitize_app_id("com.example.app").unwrap(),
      "com.example.app"
    );
    assert_eq!(sanitize_app_id("My App/1").unwrap(), "My-App-1");
    assert_eq!(sanitize_app_id(r"a\b:c").unwrap(), "a-b-c");
    // one UTF-16 code unit each: é is one, an emoji two
    assert_eq!(sanitize_app_id("café").unwrap(), "caf-");
    assert_eq!(sanitize_app_id("a😀b").unwrap(), "a--b");
    assert_eq!(sanitize_app_id("..."), None);
    assert_eq!(sanitize_app_id(""), None);
    assert_eq!(sanitize_app_id("éé"), None);
  }

  #[test]
  fn windows_namespace_covers_one_pipe_name_after_the_prefix() {
    let ns = DesktopIpcNamespace::windows("com.example.app", "dabd1db8d35a");
    assert_eq!(
      ns.pipe_prefix(),
      Some(r"\\.\pipe\com.example.app.dabd1db8d35a.")
    );
    for ok in [
      r"\\.\pipe\com.example.app.dabd1db8d35a.hub",
      r"\\.\pipe\com.example.app.dabd1db8d35a.hub-123-7",
      r"\\.\pipe\com.example.app.dabd1db8d35a.a.b",
    ] {
      assert!(ns.covers(Path::new(ok)), "{ok}");
    }
    for no in [
      // the prefix alone, another app, another user, a sub path
      r"\\.\pipe\com.example.app.dabd1db8d35a.",
      r"\\.\pipe\com.example.app2.dabd1db8d35a.hub",
      r"\\.\pipe\com.example.ap.p.dabd1db8d35a.hub",
      r"\\.\pipe\com.example.app.9a57d239a892.hub",
      r"\\.\pipe\com.example.app.dabd1db8d35a.a\b",
      r"\\.\pipe\com.example.app.dabd1db8d35a.a/b",
      "\\\\.\\pipe\\com.example.app.dabd1db8d35a.a\0",
      // another spelling of the device path is not the namespace's
      r"//./pipe/com.example.app.dabd1db8d35a.hub",
      r"\\?\pipe\com.example.app.dabd1db8d35a.hub",
      // allow rules keep their exact spelling
      r"\\.\PIPE\com.example.app.dabd1db8d35a.hub",
      r"\\.\pipe\COM.example.app.dabd1db8d35a.hub",
      r"\\.\pipe\com.example.app",
      "/tmp/com.example.app.dabd1db8d35a.hub",
    ] {
      assert!(!ns.covers(Path::new(no)), "{no}");
    }
    // a deny folds case and holds for the whole prefix
    assert!(ns.covers_for_deny(
      Path::new(r"\\.\PIPE\COM.example.app.DABD1DB8D35A.hub"),
      identity
    ));
    assert!(ns.covers_for_deny(
      Path::new(r"\\.\pipe\com.example.app.dabd1db8d35a.a\b"),
      identity
    ));
    assert!(!ns.covers_for_deny(
      Path::new(r"\\.\pipe\com.example.app.9a57d239a892.hub"),
      identity
    ));
  }

  /// An absolute path on this OS for a Unix-style test path: Windows needs a
  /// drive (`/home/u` alone is relative there), so it gets `C:` in front.
  fn abs(path: &str) -> String {
    if cfg!(windows) && path.starts_with('/') {
      format!("C:{path}")
    } else {
      path.to_string()
    }
  }

  #[test]
  fn unix_namespace_covers_sockets_directly_in_the_folder() {
    let ns = DesktopIpcNamespace::unix(Path::new(&abs(
      "/home/u/.local/share/com.example.app",
    )));
    assert_eq!(
      ns,
      DesktopIpcNamespace::Folder(PathBuf::from(abs(
        "/home/u/.local/share/com.example.app/ipc"
      )))
    );
    assert_eq!(ns.pipe_prefix(), None);
    assert!(ns.covers(Path::new(&abs(
      "/home/u/.local/share/com.example.app/ipc/a.sock"
    ))));
    assert!(ns.covers(Path::new(&abs(
      "/home/u/.local/share/com.example.app/ipc/hub-1-2.sock"
    ))));
    for no in [
      "/home/u/.local/share/com.example.app/ipc",
      "/home/u/.local/share/com.example.app/ipc/sub/a.sock",
      "/home/u/.local/share/com.example.app/a.sock",
      "/home/u/.local/share/com.example.app2/ipc/a.sock",
      "/home/u/.local/share/other.app/ipc/a.sock",
      "/home/u/.local/share/com.example.app/ipc/../a.sock",
      "/home/u/.local/share/com.example.app/x/../ipc/a.sock",
      "/home/u/.local/share/com.example.app/IPC/a.sock",
      "home/u/.local/share/com.example.app/ipc/a.sock",
    ] {
      assert!(!ns.covers(Path::new(&abs(no))), "{no}");
    }
    assert!(ns.covers_for_deny(
      Path::new(&abs("/HOME/u/.local/share/com.example.app/IPC/a.sock")),
      lower
    ));
    assert!(!ns.covers_for_deny(
      Path::new(&abs("/home/u/.local/share/com.example.app/IPC/a.sock")),
      identity
    ));
  }
}
