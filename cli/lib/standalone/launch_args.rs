// Copyright 2026 the Denext authors. MIT license.

//! Deep links and opened files of a `deno desktop` app.
//!
//! An app declares the custom URL schemes it handles in `deno.json`
//! (`desktop.app.deepLinks`, e.g. `["acme"]` for `acme://…` links). The OS
//! hands such a link, or a file opened with the app, to the app in one of two
//! shapes:
//!
//! - as a URL delivered to the running process (macOS: the `openURLs` Apple
//!   Event, which laufey forwards through `on_open_url`); a file arrives as a
//!   `file://` URL there. See [`classify_open_url`].
//! - as an argument of a new process (Windows, Linux, and a directly executed
//!   macOS binary), either at a cold start or forwarded from a second launch
//!   by laufey's single-instance lock. See [`parse_launch_args`].
//!
//! The rules live here so the CLI (which registers the schemes and bakes them
//! into the binary metadata) and `denort` (which reads them back, or from an
//! embedded `.deno-desktop/app.json`) agree.
//!
//! Everything classified here is untrusted input: any program running as the
//! same user can start the app with arbitrary arguments or open any URL with
//! it.

use std::path::Path;
use std::path::PathBuf;

use url::Url;

/// Schemes that may not be registered as deep links: registering these as an
/// app handler is almost never intended and would hijack normal browsing.
pub const RESERVED_DEEP_LINK_SCHEMES: &[&str] =
  &["http", "https", "file", "ftp", "ws", "wss"];

/// The web schemes every app receives besides its deep links, in
/// [`classify_open_url`] and [`parse_launch_args`]: the OS hands an `http` /
/// `https` link to an app only when it is registered as a browser (its
/// packaging declares the schemes, and the user chose it), and anything
/// that can start the app can pass any argument anyway, so the runtime
/// delivers them to every app and the app decides (denext forwards them only
/// to an app it packaged as a browser). They stay
/// [`RESERVED_DEEP_LINK_SCHEMES`]: an app never declares them as deep links,
/// never registers them as its own and never takes them as an auth-session
/// callback.
pub const WEB_URL_SCHEMES: &[&str] = &["http", "https"];

/// The schemes a browser app (`desktop.app.browser`, `"browser": true` in
/// `.deno-desktop/app.json`) receives besides its deep links: the same as
/// [`WEB_URL_SCHEMES`], which every app now receives.
pub const BROWSER_LINK_SCHEMES: &[&str] = WEB_URL_SCHEMES;

/// The link schemes the app receives: its normalized deep-link schemes, plus
/// [`BROWSER_LINK_SCHEMES`] when it is a browser app. Pass the result as the
/// `schemes` of [`classify_open_url`] and [`parse_launch_args`]; scheme
/// registration keeps using the deep links alone. (Both functions accept
/// [`WEB_URL_SCHEMES`] for every app, so the browser flag no longer changes
/// which links are delivered.)
pub fn accepted_link_schemes(
  deep_links: &[String],
  browser: bool,
) -> Vec<String> {
  let mut out = deep_links.to_vec();
  if browser {
    for scheme in BROWSER_LINK_SCHEMES {
      if !out.iter().any(|s| s == scheme) {
        out.push(scheme.to_string());
      }
    }
  }
  out
}

/// The host backend's own option that takes a value (`--runtime <path>`).
/// Its value is an existing file and must not be mistaken for an opened file.
const HOST_OPTIONS_WITH_VALUE: &[&str] = &["--runtime"];

/// Validate a deep-link URL scheme. Follows the RFC 3986 `scheme` grammar,
/// `ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`, and rejects
/// [`RESERVED_DEEP_LINK_SCHEMES`]. The error is the reason, without the
/// scheme.
pub fn validate_deep_link_scheme(scheme: &str) -> Result<(), &'static str> {
  match scheme.chars().next() {
    None => return Err("scheme is empty"),
    Some(c) if !c.is_ascii_alphabetic() => {
      return Err("scheme must start with an ASCII letter");
    }
    _ => {}
  }
  if !scheme
    .chars()
    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
  {
    return Err("scheme may only contain letters, digits, '+', '-', and '.'");
  }
  if RESERVED_DEEP_LINK_SCHEMES.contains(&scheme) {
    return Err("scheme is reserved and cannot be used as a deep link");
  }
  Ok(())
}

/// Normalize configured deep-link schemes the way the CLI registers them:
/// trimmed, lower-cased, empty entries dropped, duplicates removed (first
/// occurrence kept), each validated with [`validate_deep_link_scheme`].
pub fn normalize_deep_link_schemes(
  schemes: &[String],
) -> Result<Vec<String>, String> {
  let mut out: Vec<String> = Vec::with_capacity(schemes.len());
  for scheme in schemes {
    let scheme = scheme.trim().to_ascii_lowercase();
    if scheme.is_empty() {
      continue;
    }
    validate_deep_link_scheme(&scheme).map_err(|reason| {
      format!("invalid deep-link scheme {scheme:?}: {reason}")
    })?;
    if !out.contains(&scheme) {
      out.push(scheme);
    }
  }
  Ok(out)
}

/// A URL the OS routed to the running app, classified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedItem {
  /// Any non-`file:` URL, passed through as delivered.
  Url(String),
  /// A `file:` URL, decoded to a filesystem path.
  File(PathBuf),
}

/// Classify a URL delivered by the OS to the running app (macOS
/// `openURLs`): a `file:` URL that maps to a local path is a
/// [`OpenedItem::File`], a URL whose scheme (case-insensitive) is one of the
/// app's declared deep-link `schemes` (as normalized by
/// [`normalize_deep_link_schemes`]) or one of [`WEB_URL_SCHEMES`] is an
/// [`OpenedItem::Url`] carrying the string unchanged, and anything else is
/// `None`: dropped.
///
/// The OS routes the schemes the bundle declares, but a bundle can declare
/// more than the app's deep links (`CFBundleURLTypes` edited after packaging,
/// another tool's entry), and `open -a <App> <url>` hands any URL to it, so
/// the declared list is checked here as on every other OS. A `file:` URL with
/// a remote host (a network share) has no local path and is dropped too.
pub fn classify_open_url(url: &str, schemes: &[String]) -> Option<OpenedItem> {
  let parsed = Url::parse(url).ok()?;
  if parsed.scheme() == "file" {
    return deno_path_util::url_to_file_path(&parsed)
      .ok()
      .filter(|path| !is_remote_path(path))
      .map(OpenedItem::File);
  }
  is_link_scheme(parsed.scheme(), schemes)
    .then(|| OpenedItem::Url(url.to_string()))
}

/// Whether a parsed URL's (lower-cased) `scheme` is delivered as a link: one
/// of the app's declared `schemes`, or a web scheme ([`WEB_URL_SCHEMES`]).
fn is_link_scheme(scheme: &str, schemes: &[String]) -> bool {
  WEB_URL_SCHEMES.contains(&scheme) || schemes.iter().any(|s| s == scheme)
}

/// The local path of a `file:` URL argument, when it exists (never a
/// network location, which is not even looked at).
fn local_file_url(
  url: &Url,
  exists: &impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
  deno_path_util::url_to_file_path(url)
    .ok()
    .filter(|path| !is_remote_path(path) && exists(path))
    .map(normalize)
}

/// The absolute, normalized path an argument names, relative ones resolved
/// against `cwd` (an absolute one, else they are ignored), when it exists
/// and is not a network location.
fn local_path(
  arg: &str,
  cwd: Option<&Path>,
  exists: &impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
  if arg.is_empty() {
    return None;
  }
  let path = Path::new(arg);
  let path = if path.is_absolute() {
    path.to_path_buf()
  } else {
    cwd?.join(path)
  };
  let path = normalize(path);
  (!is_remote_path(&path) && exists(&path)).then_some(path)
}

/// Whether `path` names a network location (`\\server\share`, `\\?\UNC\…`)
/// or a device namespace (`\\.\…`): checking whether it exists would make
/// Windows connect to that server and offer the user's credentials (NTLM), so
/// a launch argument naming one is never looked at.
fn is_remote_path(path: &Path) -> bool {
  #[cfg(windows)]
  {
    use std::path::Component;
    use std::path::Prefix;
    if let Some(Component::Prefix(prefix)) = path.components().next() {
      return !matches!(
        prefix.kind(),
        Prefix::Disk(_) | Prefix::VerbatimDisk(_)
      );
    }
    false
  }
  #[cfg(not(windows))]
  {
    let _ = path;
    false
  }
}

/// Deep links and files found in a process's arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchTargets {
  /// Arguments that are absolute URLs with a registered deep-link scheme or
  /// a web scheme ([`WEB_URL_SCHEMES`]), as given.
  pub urls: Vec<String>,
  /// Arguments that name an existing path (a plain path, relative ones
  /// resolved against the launch's working directory, or a `file:` URL),
  /// as absolute, lexically normalized paths.
  pub files: Vec<PathBuf>,
}

/// Find the deep links and files in `args` — a process's arguments after the
/// executable name.
///
/// - An absolute URL whose scheme (case-insensitive) is one of `schemes` (as
///   normalized by [`normalize_deep_link_schemes`]) or one of
///   [`WEB_URL_SCHEMES`] is a URL.
/// - A `file:` URL whose local path exists is a file (a Linux launcher's
///   `%u` passes an opened document, an `.html` file say, this way).
/// - Anything that names an existing path (`exists`) is a file. A relative
///   path is resolved against `cwd`; without an absolute `cwd` it is ignored.
/// - Everything else is ignored: an argument starting with `-` (a flag, which
///   also keeps option values like `--flag=/path` out), the value that
///   follows the host's `--runtime` option, and anything else.
/// - A `--` ends the options and marks an OS launch: the Windows scheme
///   registration runs `"<exe>" -- "%1"` (see
///   `scheme_handler::windows::command_line`), and so does a browser app's
///   `.html` file association. After it exactly one argument is accepted:
///   a link with a declared or web scheme (a URL), or an existing local path
///   or local `file:` URL (a file; a relative path is resolved against
///   `cwd`, and an argument starting with `-` is a path there). An argument
///   that parses as a URL with another scheme is nothing (a one-letter
///   "scheme" is a Windows drive, `C:\x.html`, so a path). A link that
///   closes the quotes around `%1` adds more arguments, and then nothing
///   after the `--` counts (no file the link named is opened).
/// - A network path (`\\server\share\x`, also as a `file:` URL with a
///   host) is never checked for existence or taken as a file: on Windows the
///   check alone connects to the server with the user's credentials.
pub fn parse_launch_args(
  args: &[String],
  cwd: Option<&Path>,
  schemes: &[String],
  exists: impl Fn(&Path) -> bool,
) -> LaunchTargets {
  let cwd = cwd.filter(|c| c.is_absolute());
  let mut targets = LaunchTargets::default();
  let mut iter = args.iter();
  while let Some(arg) = iter.next() {
    if arg == "--" {
      // An OS launch: one link with a declared or web scheme, one existing
      // local file, or nothing.
      if let [only] = iter.as_slice() {
        match Url::parse(only) {
          Ok(url) if is_link_scheme(url.scheme(), schemes) => {
            targets.urls.push(only.clone());
          }
          Ok(url) if url.scheme() == "file" => {
            targets.files.extend(local_file_url(&url, &exists));
          }
          // Another scheme is never a path, but a drive letter is one.
          Ok(url) if url.scheme().len() > 1 => {}
          _ => targets.files.extend(local_path(only, cwd, &exists)),
        }
      }
      break;
    }
    if HOST_OPTIONS_WITH_VALUE.contains(&arg.as_str()) {
      iter.next();
      continue;
    }
    if arg.starts_with('-') || arg.is_empty() {
      continue;
    }
    if let Ok(url) = Url::parse(arg) {
      if is_link_scheme(url.scheme(), schemes) {
        targets.urls.push(arg.clone());
        continue;
      }
      if url.scheme() == "file" {
        targets.files.extend(local_file_url(&url, &exists));
        continue;
      }
    }
    targets.files.extend(local_path(arg, cwd, &exists));
  }
  targets
}

fn normalize(path: PathBuf) -> PathBuf {
  deno_path_util::normalize_path(std::borrow::Cow::Owned(path)).into_owned()
}

/// The argument a Windows jump-list task starts the app with, before the
/// dock menu item's id (laufey's `LAUFEY_MENU_CAP_JUMP_LIST`).
pub const DOCK_ITEM_ARG_PREFIX: &str = "--laufey-dock-item=";

/// The longest dock menu item id a jump-list task carries (laufey's cap).
const DOCK_ITEM_MAX_ID_BYTES: usize = 512;

/// The dock menu item a Windows jump-list task's launch carries, as laufey
/// writes the task: `args` (a process's arguments after the executable) are
/// exactly one argument, [`DOCK_ITEM_ARG_PREFIX`] followed by a non-empty id
/// of at most 512 bytes. Anything else is not a task's launch, so a deep link
/// (always after `--`) can never pass for one. The app's own launch (a task
/// clicked while it wasn't running) and a second instance's are both
/// checked: laufey turns a forwarded one into the click itself only once the
/// app has set its dock menu.
pub fn dock_item_from_args(args: &[String]) -> Option<&str> {
  let [arg] = args else {
    return None;
  };
  let id = arg.strip_prefix(DOCK_ITEM_ARG_PREFIX)?;
  (!id.is_empty() && id.len() <= DOCK_ITEM_MAX_ID_BYTES).then_some(id)
}

#[cfg(test)]
mod dock_item_tests {
  use super::*;

  fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
  }

  #[test]
  fn dock_item_launch() {
    assert_eq!(
      dock_item_from_args(&strings(&["--laufey-dock-item=new-window"])),
      Some("new-window")
    );
    assert_eq!(
      dock_item_from_args(&strings(&["--laufey-dock-item=a b"])),
      Some("a b")
    );
    for not_one in [
      &[][..],
      &["--laufey-dock-item="][..],
      &["--laufey-dock-item"][..],
      &["--laufey-dock-item=a", "acme://x"][..],
      &["--", "--laufey-dock-item=a"][..],
      &["acme://x", "--laufey-dock-item=a"][..],
    ] {
      assert_eq!(dock_item_from_args(&strings(not_one)), None, "{not_one:?}");
    }
    let max = format!("{DOCK_ITEM_ARG_PREFIX}{}", "a".repeat(512));
    assert!(dock_item_from_args(&[max]).is_some());
    let over = format!("{DOCK_ITEM_ARG_PREFIX}{}", "a".repeat(513));
    assert_eq!(dock_item_from_args(&[over]), None);
    // Not a launch target either.
    let targets = parse_launch_args(
      &strings(&["--laufey-dock-item=x"]),
      None,
      &strings(&["acme"]),
      |_| true,
    );
    assert_eq!(targets, LaunchTargets::default());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
  }

  #[test]
  fn scheme_validation() {
    for ok in ["acme", "acme+x", "a-b.c", "MyApp"] {
      assert_eq!(validate_deep_link_scheme(ok), Ok(()), "{ok}");
    }
    for bad in ["", "1abc", "ac me", "ac/me", "a:b", "é"] {
      assert!(validate_deep_link_scheme(bad).is_err(), "{bad:?}");
    }
    for reserved in RESERVED_DEEP_LINK_SCHEMES {
      assert!(validate_deep_link_scheme(reserved).is_err(), "{reserved}");
    }
    assert_eq!(
      normalize_deep_link_schemes(&strings(&[" Acme ", "", "acme", "myapp"]))
        .unwrap(),
      strings(&["acme", "myapp"])
    );
    let err =
      normalize_deep_link_schemes(&strings(&["acme", "HTTP"])).unwrap_err();
    assert!(err.contains("\"http\""), "{err}");
    assert!(err.contains("reserved"), "{err}");
  }

  #[test]
  fn open_urls_split_files_from_links() {
    let schemes = strings(&["acme"]);
    assert_eq!(
      classify_open_url("acme://open/doc/42?x=1", &schemes),
      Some(OpenedItem::Url("acme://open/doc/42?x=1".to_string()))
    );
    assert_eq!(
      classify_open_url("ACME:upper", &schemes),
      Some(OpenedItem::Url("ACME:upper".to_string()))
    );
    // http / https reach every app (the app decides what to do with them).
    for web in ["https://example.com/", "HTTP://Example.com/a?b#c"] {
      assert_eq!(
        classify_open_url(web, &schemes),
        Some(OpenedItem::Url(web.to_string())),
        "{web}"
      );
      assert_eq!(
        classify_open_url(web, &[]),
        Some(OpenedItem::Url(web.to_string()))
      );
    }
    // A scheme the app didn't declare (another entry in the bundle, `open
    // -a <App> <url>`) is dropped, the other reserved ones too.
    for other in [
      "other:thing",
      "ftp://example.com/",
      "ws://example.com/",
      "wss://example.com/",
      "javascript:alert(1)",
      "acmex://y",
      "not a url",
      "",
    ] {
      assert_eq!(classify_open_url(other, &schemes), None, "{other:?}");
    }
    assert_eq!(classify_open_url("acme://x", &[]), None);
    #[cfg(unix)]
    {
      // Percent-encoded, as AppKit delivers it.
      assert_eq!(
        classify_open_url("file:///Users/me/My%20Notes.txt", &[]),
        Some(OpenedItem::File(PathBuf::from("/Users/me/My Notes.txt")))
      );
      // A remote file URL has no local path.
      assert_eq!(
        classify_open_url("file://server/share/x.txt", &schemes),
        None
      );
    }
    #[cfg(windows)]
    {
      assert_eq!(
        classify_open_url("file:///C:/Users/me/My%20Notes.txt", &[]),
        Some(OpenedItem::File(PathBuf::from(
          "C:\\Users\\me\\My Notes.txt"
        )))
      );
      // A network share is never an opened file.
      assert_eq!(classify_open_url("file://server/share/x.txt", &[]), None);
    }
  }

  #[test]
  fn after_the_terminator_one_web_link_or_local_file_counts() {
    let schemes = strings(&["acme"]);
    let none = |_: &Path| false;
    // Windows' `"<exe>" -- "%1"` for an http(s) link.
    for link in ["https://example.com/a?b", "http://a.test/"] {
      let targets =
        parse_launch_args(&strings(&["--", link]), None, &schemes, none);
      assert_eq!(targets.urls, strings(&[link]), "{link}");
      assert!(targets.files.is_empty());
    }
    // A file that doesn't exist, a network file URL, an empty argument or a
    // relative path without a working directory: nothing.
    let all = |_: &Path| true;
    for args in [
      &["--", "file://server/share/x.html"][..],
      &["--", ""],
      &["--", "https://a.test/", "page.html"],
    ] {
      let targets =
        parse_launch_args(&strings(args), Some(Path::new("/")), &schemes, all);
      assert_eq!(targets, LaunchTargets::default(), "{args:?}");
    }
    let targets =
      parse_launch_args(&strings(&["--", "page.html"]), None, &schemes, all);
    assert_eq!(targets, LaunchTargets::default());
    let targets = parse_launch_args(
      &strings(&["--", "/x/missing.html"]),
      None,
      &schemes,
      none,
    );
    assert_eq!(targets, LaunchTargets::default());
  }

  #[cfg(unix)]
  #[test]
  fn after_the_terminator_a_local_file_counts_unix() {
    let existing = ["/home/me/page.html", "/home/me/-notes.html"];
    let exists = |p: &Path| existing.iter().any(|e| Path::new(e) == p);
    let cwd = Some(Path::new("/home/me"));
    let schemes = strings(&["acme"]);
    for arg in [
      "/home/me/page.html",
      "page.html",
      "./work/../page.html",
      "file:///home/me/page.html",
    ] {
      let targets =
        parse_launch_args(&strings(&["--", arg]), cwd, &schemes, exists);
      assert!(targets.urls.is_empty(), "{arg}");
      assert_eq!(
        targets.files,
        vec![PathBuf::from("/home/me/page.html")],
        "{arg}"
      );
    }
    // After `--` a leading `-` is a file name, not a flag.
    let targets = parse_launch_args(
      &strings(&["--", "-notes.html"]),
      cwd,
      &schemes,
      exists,
    );
    assert_eq!(targets.files, vec![PathBuf::from("/home/me/-notes.html")]);
  }

  #[cfg(windows)]
  #[test]
  fn after_the_terminator_a_local_file_counts_windows() {
    // Windows' `.html` association: `"<exe>" -- "%1"` with the file's path.
    let exists = |p: &Path| p == Path::new("C:\\Users\\me\\page.html");
    let cwd = Some(Path::new("C:\\Users\\me"));
    let schemes = strings(&["acme"]);
    for arg in [
      "C:\\Users\\me\\page.html",
      "page.html",
      "file:///C:/Users/me/page.html",
    ] {
      let targets =
        parse_launch_args(&strings(&["--", arg]), cwd, &schemes, exists);
      assert_eq!(
        targets.files,
        vec![PathBuf::from("C:\\Users\\me\\page.html")],
        "{arg}"
      );
    }
    // A network share is never looked at.
    let targets = parse_launch_args(
      &strings(&["--", "\\\\server\\share\\page.html"]),
      cwd,
      &schemes,
      |_| panic!("looked at a network path"),
    );
    assert_eq!(targets, LaunchTargets::default());
  }

  #[test]
  fn after_the_terminator_only_one_declared_link_counts() {
    let schemes = strings(&["acme"]);
    let all = |_: &Path| true;
    // The OS deep-link launch: `"<exe>" -- "%1"`.
    let targets =
      parse_launch_args(&strings(&["--", "acme://a?x=1"]), None, &schemes, all);
    assert_eq!(targets.urls, strings(&["acme://a?x=1"]));
    assert!(targets.files.is_empty());
    // A link that broke out of its quotes added arguments: nothing after
    // the `--` counts, not even the link, and no path it named is opened.
    for args in [
      &["--", "acme://a", "C:\\secret.txt"][..],
      &["--", "acme://a", "acme://b"],
      &["--", "acme://a", "--runtime", "acme://b"],
      &["--", "/etc/passwd", "acme://a"],
      &["--", "other://a"],
      &["--", "ftp://example.com/x.html"],
      &["--", "--", "acme://a"],
      &["--"],
    ] {
      let targets =
        parse_launch_args(&strings(args), Some(Path::new("/")), &schemes, all);
      assert_eq!(targets, LaunchTargets::default(), "{args:?}");
    }
    // What came before the `--` (the host's own options) is unaffected.
    let targets = parse_launch_args(
      &strings(&["--runtime", "/x/lib.so", "--", "acme://a"]),
      None,
      &schemes,
      all,
    );
    assert_eq!(targets.urls, strings(&["acme://a"]));
    // Without the terminator `--runtime` swallows the next argument.
    let targets = parse_launch_args(
      &strings(&["acme://a", "--runtime", "acme://b"]),
      None,
      &schemes,
      |_| false,
    );
    assert_eq!(targets.urls, strings(&["acme://a"]));
  }

  #[test]
  fn network_paths_are_never_looked_at() {
    let looked = std::cell::RefCell::new(Vec::<PathBuf>::new());
    let exists = |p: &Path| {
      looked.borrow_mut().push(p.to_path_buf());
      true
    };
    let args = if cfg!(windows) {
      strings(&[
        "\\\\server\\share\\x.txt",
        "//server/share/x.txt",
        "\\\\?\\UNC\\server\\share\\x.txt",
        "\\\\.\\pipe\\x",
        "file://server/share/x.txt",
      ])
    } else {
      strings(&["file://server/share/x.txt"])
    };
    let targets = parse_launch_args(
      &args,
      Some(Path::new("/")),
      &strings(&["acme"]),
      exists,
    );
    assert!(targets.files.is_empty(), "{targets:?}");
    assert!(looked.borrow().is_empty(), "{:?}", looked.borrow());
  }

  #[cfg(unix)]
  #[test]
  fn launch_args_unix() {
    let existing = [
      "/home/me/notes.txt",
      "/home/me/work/a b.md",
      "/opt/app/libruntime.so",
      "/tmp",
    ];
    let exists = |p: &Path| existing.iter().any(|e| Path::new(e) == p);
    let schemes = strings(&["acme", "myapp"]);
    let args = strings(&[
      "--runtime",
      "/opt/app/libruntime.so",
      "acme://open/doc/42",
      "ACME://Upper",
      "MyApp:bare",
      "https://example.com",
      "other://x",
      "--flag",
      "--flag=/home/me/notes.txt",
      "-psn_0_12345",
      "",
      "notes.txt",
      "work/../work/a b.md",
      "file:///home/me/notes.txt",
      "file:///home/me/missing.txt",
      "/home/me/missing.txt",
      "/tmp/",
      "plain words",
    ]);
    let targets =
      parse_launch_args(&args, Some(Path::new("/home/me")), &schemes, exists);
    assert_eq!(
      targets.urls,
      strings(&[
        "acme://open/doc/42",
        "ACME://Upper",
        "MyApp:bare",
        "https://example.com",
      ])
    );
    assert_eq!(
      targets.files,
      vec![
        PathBuf::from("/home/me/notes.txt"),
        PathBuf::from("/home/me/work/a b.md"),
        PathBuf::from("/home/me/notes.txt"),
        PathBuf::from("/tmp"),
      ]
    );

    // Without a usable working directory, relative paths are ignored.
    for cwd in [None, Some(Path::new("relative"))] {
      let targets =
        parse_launch_args(&strings(&["notes.txt"]), cwd, &schemes, exists);
      assert!(targets.files.is_empty(), "{cwd:?}");
    }
    // No registered schemes: no URLs at all.
    let targets = parse_launch_args(&strings(&["acme://x"]), None, &[], exists);
    assert_eq!(targets, LaunchTargets::default());
    // `--runtime` as the last argument has no value to skip.
    let targets = parse_launch_args(
      &strings(&["acme://x", "--runtime"]),
      None,
      &schemes,
      exists,
    );
    assert_eq!(targets.urls, strings(&["acme://x"]));
  }

  #[cfg(windows)]
  #[test]
  fn launch_args_windows() {
    let existing = ["C:\\Users\\me\\notes.txt", "D:\\data"];
    let exists = |p: &Path| existing.iter().any(|e| Path::new(e) == p);
    let schemes = strings(&["acme"]);
    let args = strings(&[
      "acme://open/doc/42",
      "C:\\Users\\me\\notes.txt",
      "notes.txt",
      "D:\\data\\",
      "file:///C:/Users/me/notes.txt",
      "C:\\missing.txt",
      "/flag",
    ]);
    let targets = parse_launch_args(
      &args,
      Some(Path::new("C:\\Users\\me")),
      &schemes,
      exists,
    );
    assert_eq!(targets.urls, strings(&["acme://open/doc/42"]));
    assert_eq!(
      targets.files,
      vec![
        PathBuf::from("C:\\Users\\me\\notes.txt"),
        PathBuf::from("C:\\Users\\me\\notes.txt"),
        PathBuf::from("D:\\data"),
        PathBuf::from("C:\\Users\\me\\notes.txt"),
      ]
    );
  }

  #[test]
  fn every_app_accepts_http_and_https() {
    let deep_links = strings(&["acme"]);
    assert_eq!(BROWSER_LINK_SCHEMES, WEB_URL_SCHEMES);
    assert_eq!(accepted_link_schemes(&deep_links, false), deep_links);
    let browser = accepted_link_schemes(&deep_links, true);
    assert_eq!(browser, strings(&["acme", "http", "https"]));
    assert_eq!(
      accepted_link_schemes(&[], true),
      strings(&["http", "https"])
    );

    // macOS openURLs: http / https with or without the browser flag.
    for url in ["https://example.com/a?b#c", "HTTP://Example.com/"] {
      assert_eq!(
        classify_open_url(url, &accepted_link_schemes(&deep_links, false)),
        Some(OpenedItem::Url(url.to_string())),
        "{url}"
      );
      assert_eq!(
        classify_open_url(url, &browser),
        Some(OpenedItem::Url(url.to_string())),
        "{url}"
      );
    }
    // Still nothing else: exactly the two web schemes.
    for other in ["ftp://example.com/", "ws://example.com/", "javascript:1"] {
      assert_eq!(classify_open_url(other, &browser), None, "{other}");
    }
    assert_eq!(
      classify_open_url("acme://x", &browser),
      Some(OpenedItem::Url("acme://x".to_string()))
    );

    // Launch arguments, cold start and second instance alike.
    let args = strings(&["https://example.com/page", "http://a.test/"]);
    let none = |_: &Path| false;
    for schemes in [
      accepted_link_schemes(&deep_links, false),
      browser.clone(),
      vec![],
    ] {
      let targets = parse_launch_args(&args, None, &schemes, none);
      assert_eq!(targets.urls, args, "{schemes:?}");
    }
    // The Windows `-- "%1"` launch takes one browser link too.
    let targets = parse_launch_args(
      &strings(&["--", "https://example.com/"]),
      None,
      &browser,
      none,
    );
    assert_eq!(targets.urls, strings(&["https://example.com/"]));

    // Declaring them as deep links stays refused.
    for scheme in WEB_URL_SCHEMES {
      assert!(RESERVED_DEEP_LINK_SCHEMES.contains(scheme));
      assert!(validate_deep_link_scheme(scheme).is_err(), "{scheme}");
      assert!(normalize_deep_link_schemes(&strings(&[scheme])).is_err());
    }
  }

  #[cfg(unix)]
  #[test]
  fn file_url_arguments_become_paths() {
    // A Linux launcher's `%u` passes an opened HTML file as a `file:` URL.
    let existing = ["/home/me/page.html", "/home/me/My Page.xhtml"];
    let exists = |p: &Path| existing.iter().any(|e| Path::new(e) == p);
    let targets = parse_launch_args(
      &strings(&[
        "file:///home/me/page.html",
        "file:///home/me/My%20Page.xhtml",
        "file:///home/me/missing.html",
      ]),
      None,
      &accepted_link_schemes(&[], true),
      exists,
    );
    assert!(targets.urls.is_empty(), "{targets:?}");
    assert_eq!(
      targets.files,
      vec![
        PathBuf::from("/home/me/page.html"),
        PathBuf::from("/home/me/My Page.xhtml"),
      ]
    );
    // And the macOS openURLs delivery of the same file.
    assert_eq!(
      classify_open_url(
        "file:///home/me/page.html",
        &accepted_link_schemes(&[], true)
      ),
      Some(OpenedItem::File(PathBuf::from("/home/me/page.html")))
    );
  }

  #[cfg(windows)]
  #[test]
  fn file_url_arguments_become_paths() {
    let exists = |p: &Path| p == Path::new("C:\\Users\\me\\page.html");
    let targets = parse_launch_args(
      &strings(&["file:///C:/Users/me/page.html"]),
      None,
      &accepted_link_schemes(&[], true),
      exists,
    );
    assert_eq!(
      targets.files,
      vec![PathBuf::from("C:\\Users\\me\\page.html")]
    );
  }
}
