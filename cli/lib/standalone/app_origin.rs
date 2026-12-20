// Copyright 2026 the Denext authors. MIT license.

//! The stable page origin of a `deno desktop` app.
//!
//! A desktop app's renderer runs at `<scheme>://<host>` — a custom URL scheme
//! that the embedded webview hands to the runtime, which bridges every request
//! into the app's in-process `Deno.serve` (no TCP loopback, no random port).
//! Because the origin never changes between launches or machines it can be
//! allow-listed by a server that validates the browser `Origin` header, and
//! origin-keyed storage (`localStorage`, IndexedDB, cookies) stays put.
//!
//! The value comes from `desktop.app.origin` in `deno.json`. It is validated
//! and normalized at compile time (`deno desktop`), baked into the binary's
//! metadata, and read back by the desktop runtime, which also compares the
//! WebSocket relay's `Origin` header against it — so the parser lives here,
//! where both the CLI and `denort` can reach it.

use std::fmt;

/// The origin used when `desktop.app.origin` is not configured.
///
/// Stable by construction: `app` is a scheme no browser or platform claims,
/// and `localhost` is the host both Tauri (`tauri://localhost`) and Wails
/// (`wails://wails.localhost`) settle on for the same purpose. Storage is
/// scoped per app bundle by the webview's data store, so two apps sharing the
/// default do not see each other's data.
pub const DEFAULT_APP_ORIGIN: &str = "app://localhost";

/// Schemes that may not be used as a desktop app origin.
///
/// The WHATWG "special" schemes (`http`, `https`, `ws`, `wss`, `file`,
/// `ftp`) have URL-parser behavior a custom-scheme handler cannot emulate and
/// would let the app masquerade as a web origin; `blob`, `data`, `javascript`
/// and `about` are handled inside the engine and WebKit refuses to register a
/// handler for them (`+[WKWebView handlesURLScheme:]`); the rest are reserved
/// by WebKit or Chromium for their own internal pages.
pub const RESERVED_SCHEMES: &[&str] = &[
  // WHATWG special schemes.
  "http",
  "https",
  "ws",
  "wss",
  "file",
  "ftp",
  // Engine-handled schemes.
  "blob",
  "data",
  "javascript",
  "about",
  // Browser-internal schemes.
  "applewebdata",
  "chrome",
  "chrome-devtools",
  "chrome-extension",
  "chrome-untrusted",
  "devtools",
  "filesystem",
  "view-source",
  "webkit",
];

/// Why a `desktop.app.origin` value was rejected. The message is shown to the
/// user verbatim, prefixed with the offending value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppOriginError {
  #[error("origin is empty")]
  Empty,
  #[error(
    "origin must be of the form <scheme>://<host> (e.g. \"myapp://app\")"
  )]
  MissingSeparator,
  #[error("scheme is empty")]
  EmptyScheme,
  #[error("scheme must start with an ASCII letter")]
  SchemeFirstChar,
  #[error(
    "scheme may only contain ASCII letters, digits, '+', '-' and '.' (RFC 3986)"
  )]
  SchemeChars,
  #[error("scheme {0:?} is reserved by browsers and cannot be an app origin")]
  ReservedScheme(String),
  #[error("host is empty")]
  EmptyHost,
  #[error("origin must not carry a port (found ':')")]
  HasPort,
  #[error("origin must not carry userinfo (found '@')")]
  HasUserinfo,
  #[error("origin must not carry a path, query or fragment")]
  HasPath,
  #[error(
    "host may only contain ASCII letters, digits, '-' and '.', with no empty label"
  )]
  HostChars,
  #[error("origin is longer than {} characters", MAX_LEN)]
  TooLong,
}

/// Path, relative to a directory of the app, of the file a desktop runtime
/// also reads the app origin and identifier from:
/// `{ "origin": "<scheme>://<host>", "identifier": "<reverse-DNS id>" }`.
///
/// This is how a `deno desktop` CLI that predates `desktop.app.origin` (and
/// therefore rejects that key in `deno.json`) can still configure the origin:
/// the file is embedded like any other asset — `"compile": { "include":
/// [".deno-desktop/app.json"] }` in `deno.json`, or `--include` — and the
/// runtime finds it in the embedded file system next to the entrypoint or in
/// any directory above it, up to the embedded root. A value baked into the
/// binary metadata (from `desktop.app.origin`) takes precedence.
///
/// `identifier` is the app's reverse-DNS id (`desktop.app.identifier`, see
/// [`super::app_id`]). The runtime requires it next to a configured origin;
/// the webview backend itself learns it from its launch configuration
/// (`LAUFEY_APP_ID` or `laufey-launch.json`, written by whatever packages the
/// app), which keeps web storage in a per-app directory. A value baked into
/// the binary metadata takes precedence here too.
///
/// `deepLinks` lists the custom URL schemes the app registers
/// (`desktop.app.deepLinks`); the runtime recognizes launch arguments with
/// those schemes as deep links (see [`super::launch_args`]). The metadata's
/// list, written by a CLI that knows the key, takes precedence.
///
/// `browser` mirrors `desktop.app.browser`: the app may be the system's web
/// browser, so the runtime also delivers `http` / `https` links to it (see
/// [`super::launch_args::accepted_link_schemes`]); opened HTML files arrive
/// like any opened file. `true` here or in the metadata turns it on.
///
/// `singleInstance` mirrors `desktop.app.singleInstance`. The runtime cannot
/// turn the single-instance lock on itself: laufey decides it in the host's
/// `main()`, before the runtime is loaded, from `laufey-launch.json` next to
/// the executable (or `LAUFEY_SINGLE_INSTANCE`). Whatever packages the app
/// writes that file; the key here only records the intent (and, like the
/// lock itself, requires an `identifier`).
///
/// `initialWindow` mirrors `desktop.initialWindow` (width, height, frameless,
/// noActivate, transparentTitlebar, transparent, showOnFirstLoad, overlay,
/// backgroundThrottling, macosHiddenMode), so a
/// stock CLI that rejects the key in deno.json can still configure the
/// bootstrap window (a tray-only app sets `"showOnFirstLoad": false`). The
/// metadata's value, written by a CLI that knows the key, takes precedence.
///
/// `name` mirrors `desktop.app.name`: the app's display name, the title of a
/// window the app leaves untitled. Without it the runtime falls back to the
/// app name baked into the binary, which is the output file's name (a
/// packager's `--output dist/MyApp-arm64` made every untitled window
/// "MyApp-arm64").
///
/// `update.publicKey` mirrors `desktop.update.publicKey`: the public half of
/// the full-app update signing key (`Deno.desktop.updater`). The metadata's
/// value, written by a CLI that knows the key, takes precedence.
///
/// `capabilities` lists the desktop capabilities the app's packaging baked
/// in (`desktop.capabilities`): names such as `"secureStore"` or
/// `"systemStats"` that let the app use those APIs without the broad
/// permission they otherwise need. A name this runtime does not know is
/// kept here and ignored where the list is resolved (a newer packager may
/// bake one an older runtime has no API for).
pub const APP_CONFIG_FILE: &str = ".deno-desktop/app.json";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SerializedAppConfigFile {
  name: Option<String>,
  origin: Option<String>,
  identifier: Option<String>,
  deep_links: Option<Vec<String>>,
  browser: Option<bool>,
  single_instance: Option<bool>,
  initial_window: Option<SerializedInitialWindow>,
  update: Option<SerializedUpdate>,
  allowed_navigation_origins: Option<Vec<String>>,
  capabilities: Option<Vec<String>>,
}

/// `update` in the file.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SerializedUpdate {
  public_key: Option<String>,
  pqc_public_key: Option<String>,
}

/// `initialWindow` in the file: the shape of deno.json's
/// `desktop.initialWindow`, every key optional.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SerializedInitialWindow {
  width: Option<std::num::NonZeroU16>,
  height: Option<std::num::NonZeroU16>,
  frameless: Option<bool>,
  no_activate: Option<bool>,
  transparent_titlebar: Option<bool>,
  transparent: Option<bool>,
  show_on_first_load: Option<bool>,
  overlay: Option<bool>,
  background_throttling: Option<bool>,
  macos_hidden_mode: Option<super::binary::MacosHiddenMode>,
}

/// The validated contents of an [`APP_CONFIG_FILE`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppConfigFile {
  /// `name`: the display name (trimmed; an empty one is none).
  pub name: Option<String>,
  pub origin: Option<AppOrigin>,
  pub identifier: Option<String>,
  /// Normalized with [`super::launch_args::normalize_deep_link_schemes`].
  pub deep_links: Option<Vec<String>>,
  /// `browser`: also receive `http` / `https` links.
  pub browser: Option<bool>,
  pub single_instance: Option<bool>,
  /// `initialWindow`, with deno.json's defaults filled in.
  pub initial_window: Option<super::binary::InitialWindowConfig>,
  /// `update.publicKey` (validated by the runtime where it is used).
  pub update_public_key: Option<String>,
  /// Optional `update.pqcPublicKey` (ML-DSA SPKI/PEM for hybrid verification).
  pub update_pqc_public_key: Option<String>,
  /// `allowedNavigationOrigins`: the origins besides the app's own a
  /// window's top-level frame may load (the navigation guard), normalized
  /// with [`normalize_navigation_origin`].
  pub allowed_navigation_origins: Option<Vec<String>>,
  /// `capabilities`: the baked desktop capability names, deduplicated, in
  /// file order (unknown names included; see [`APP_CONFIG_FILE`]).
  pub capabilities: Option<Vec<String>>,
}

/// Normalize one `allowedNavigationOrigins` entry: an exact origin
/// (`scheme://host[:port]`, optionally with a trailing `/`), serialized as
/// a browser does (lowercase scheme and host, no default port). Anything
/// else (a path, a query, a fragment, credentials, a wildcard, no host) is
/// an error.
pub fn normalize_navigation_origin(input: &str) -> Result<String, String> {
  let trimmed = input.trim();
  if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.contains('*') {
    return Err(format!("{input:?} is not an origin"));
  }
  if !trimmed.contains("://") {
    return Err(format!("{input:?} is not an origin (scheme://host[:port])"));
  }
  let url = url::Url::parse(trimmed)
    .map_err(|e| format!("{input:?} is not an origin: {e}"))?;
  let path_ok = matches!(url.path(), "" | "/");
  if !url.username().is_empty()
    || url.password().is_some()
    || url.query().is_some()
    || url.fragment().is_some()
    || !path_ok
    || trimmed.ends_with('?')
    || trimmed.ends_with('#')
  {
    return Err(format!(
      "{input:?} is not an origin: only scheme://host[:port] is allowed"
    ));
  }
  let Some(host) = url.host_str().filter(|h| !h.is_empty()) else {
    return Err(format!("{input:?} is not an origin: it has no host"));
  };
  let host = host.to_ascii_lowercase();
  let mut origin = format!("{}://{host}", url.scheme());
  if let Some(port) = url.port() {
    origin.push_str(&format!(":{port}"));
  }
  Ok(origin)
}

/// Parse the contents of an [`APP_CONFIG_FILE`]. Every key is optional; an
/// error for malformed JSON, unknown keys (a typo must not silently fall back
/// to the default origin or to shared storage), an invalid origin, an
/// invalid identifier, an invalid deep-link scheme or a non-boolean
/// `singleInstance`.
pub fn parse_app_config_file(bytes: &[u8]) -> Result<AppConfigFile, String> {
  let config: SerializedAppConfigFile =
    serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
  let deep_links = config
    .deep_links
    .map(|schemes| {
      super::launch_args::normalize_deep_link_schemes(&schemes)
        .map_err(|e| format!("invalid deepLinks: {e}"))
    })
    .transpose()?;
  let origin = match config.origin {
    None => None,
    Some(origin) => Some(
      AppOrigin::parse(&origin)
        .map_err(|e| format!("invalid origin {origin:?}: {e}"))?,
    ),
  };
  if let Some(identifier) = &config.identifier {
    super::app_id::validate_app_identifier(identifier)
      .map_err(|e| format!("invalid identifier: {e}"))?;
  }
  let (update_public_key, update_pqc_public_key) = match config.update {
    Some(u) => (
      u.public_key.filter(|k| !k.trim().is_empty()),
      u.pqc_public_key.filter(|k| !k.trim().is_empty()),
    ),
    None => (None, None),
  };
  let allowed_navigation_origins = config
    .allowed_navigation_origins
    .map(|origins| {
      let mut out: Vec<String> = Vec::with_capacity(origins.len());
      for origin in &origins {
        let origin = normalize_navigation_origin(origin)
          .map_err(|e| format!("invalid allowedNavigationOrigins: {e}"))?;
        if !out.contains(&origin) {
          out.push(origin);
        }
      }
      Ok::<_, String>(out)
    })
    .transpose()?;
  let capabilities = config.capabilities.map(|names| {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
      if !out.contains(&name) {
        out.push(name);
      }
    }
    out
  });
  let name = config
    .name
    .map(|n| n.trim().to_string())
    .filter(|n| !n.is_empty());
  if let Some(name) = &name
    && (name.chars().count() > 256 || name.chars().any(char::is_control))
  {
    return Err(format!(
      "invalid name {name:?}: at most 256 characters, no control characters"
    ));
  }
  Ok(AppConfigFile {
    name,
    update_public_key,
    update_pqc_public_key,
    allowed_navigation_origins,
    capabilities,
    origin,
    identifier: config.identifier,
    deep_links,
    browser: config.browser,
    single_instance: config.single_instance,
    initial_window: config.initial_window.map(|w| {
      let defaults = super::binary::InitialWindowConfig::default();
      super::binary::InitialWindowConfig {
        width: w.width.map(|v| v.get()).unwrap_or(defaults.width),
        height: w.height.map(|v| v.get()).unwrap_or(defaults.height),
        frameless: w.frameless.unwrap_or(defaults.frameless),
        no_activate: w.no_activate.unwrap_or(defaults.no_activate),
        transparent_titlebar: w
          .transparent_titlebar
          .unwrap_or(defaults.transparent_titlebar),
        transparent: w.transparent.unwrap_or(defaults.transparent),
        show_on_first_load: w
          .show_on_first_load
          .unwrap_or(defaults.show_on_first_load),
        overlay: w.overlay.unwrap_or(defaults.overlay),
        background_throttling: w
          .background_throttling
          .unwrap_or(defaults.background_throttling),
        macos_hidden_mode: w
          .macos_hidden_mode
          .unwrap_or(defaults.macos_hidden_mode),
      }
    }),
  })
}

/// Upper bound on the serialized origin. Generous for anything a person would
/// type, small enough that it cannot be used to stuff the metadata or a header.
pub const MAX_LEN: usize = 255;

/// A validated, normalized desktop app origin: `<scheme>://<host>`.
///
/// Both parts are lower-cased. Schemes are case-insensitive by RFC 3986 and
/// the URL parser lower-cases them; the host is lower-cased here because a
/// non-special scheme's host is opaque to the URL parser (it is *not*
/// lower-cased by the browser), so the runtime must navigate to exactly the
/// string it later expects in the `Origin` header.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppOrigin {
  scheme: String,
  host: String,
}

impl AppOrigin {
  /// Parse and validate a `desktop.app.origin` value. Accepts
  /// `scheme://host` with an optional single trailing `/` (what
  /// `new URL(origin).href` prints), and nothing else.
  pub fn parse(input: &str) -> Result<Self, AppOriginError> {
    let input = input.trim();
    if input.is_empty() {
      return Err(AppOriginError::Empty);
    }
    if input.len() > MAX_LEN {
      return Err(AppOriginError::TooLong);
    }
    let (scheme, rest) = input
      .split_once("://")
      .ok_or(AppOriginError::MissingSeparator)?;
    validate_scheme(scheme)?;
    // A lone trailing slash is the URL serializer's doing, not a path.
    let host = rest.strip_suffix('/').unwrap_or(rest);
    validate_host(host)?;
    Ok(Self {
      scheme: scheme.to_ascii_lowercase(),
      host: host.to_ascii_lowercase(),
    })
  }

  /// [`DEFAULT_APP_ORIGIN`], parsed.
  pub fn default_origin() -> Self {
    Self::parse(DEFAULT_APP_ORIGIN)
      .expect("DEFAULT_APP_ORIGIN is a valid origin")
  }

  /// The URL scheme (`myapp` in `myapp://app`). This is what gets registered
  /// with the webview as a custom scheme handler.
  pub fn scheme(&self) -> &str {
    &self.scheme
  }

  /// The host (`app` in `myapp://app`). What `location.host` reports.
  pub fn host(&self) -> &str {
    &self.host
  }

  /// The serialized origin, `scheme://host`, exactly as a browser serializes
  /// it into `location.origin` and the `Origin` request header.
  pub fn as_origin_string(&self) -> String {
    format!("{}://{}", self.scheme, self.host)
  }

  /// The URL the webview navigates to on startup: the origin plus `/`.
  pub fn root_url(&self) -> String {
    format!("{}://{}/", self.scheme, self.host)
  }

  /// Whether an `Origin` request header value names exactly this origin.
  ///
  /// The comparison is byte-exact against the normalized serialization: a
  /// browser emits the origin it navigated to, which is the lower-cased form
  /// the runtime produced from this value. Anything else — `null`, a foreign
  /// origin, a same-scheme different host, trailing garbage — is a mismatch.
  pub fn matches_origin_header(&self, header_value: &str) -> bool {
    let value = header_value.trim_matches([' ', '\t']);
    let Some(rest) = value.strip_prefix(self.scheme.as_str()) else {
      return false;
    };
    let Some(host) = rest.strip_prefix("://") else {
      return false;
    };
    host == self.host
  }
}

impl fmt::Display for AppOrigin {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}://{}", self.scheme, self.host)
  }
}

/// RFC 3986 `scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`, minus the
/// schemes in [`RESERVED_SCHEMES`].
fn validate_scheme(scheme: &str) -> Result<(), AppOriginError> {
  let mut chars = scheme.chars();
  match chars.next() {
    None => return Err(AppOriginError::EmptyScheme),
    Some(c) if !c.is_ascii_alphabetic() => {
      return Err(AppOriginError::SchemeFirstChar);
    }
    Some(_) => {}
  }
  if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
    return Err(AppOriginError::SchemeChars);
  }
  let lower = scheme.to_ascii_lowercase();
  if RESERVED_SCHEMES.contains(&lower.as_str()) {
    return Err(AppOriginError::ReservedScheme(lower));
  }
  Ok(())
}

/// A bare host: DNS-style labels of ASCII letters, digits and `-`, joined by
/// `.`. No port, userinfo, path, query or fragment — an origin has none of
/// those, and a value carrying one would silently differ from what the
/// browser reports as `location.origin`.
fn validate_host(host: &str) -> Result<(), AppOriginError> {
  if host.is_empty() {
    return Err(AppOriginError::EmptyHost);
  }
  if host.contains(['/', '?', '#']) {
    return Err(AppOriginError::HasPath);
  }
  if host.contains('@') {
    return Err(AppOriginError::HasUserinfo);
  }
  if host.contains(':') {
    return Err(AppOriginError::HasPort);
  }
  let labels_ok = host.split('.').all(|label| {
    !label.is_empty()
      && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
  });
  if !labels_ok {
    return Err(AppOriginError::HostChars);
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn default_origin_is_valid_and_stable() {
    let origin = AppOrigin::default_origin();
    assert_eq!(origin.scheme(), "app");
    assert_eq!(origin.host(), "localhost");
    assert_eq!(origin.as_origin_string(), DEFAULT_APP_ORIGIN);
    assert_eq!(origin.root_url(), "app://localhost/");
    assert_eq!(origin.to_string(), DEFAULT_APP_ORIGIN);
  }

  #[test]
  fn parses_scheme_and_host() {
    let origin = AppOrigin::parse("myapp://app").unwrap();
    assert_eq!(origin.scheme(), "myapp");
    assert_eq!(origin.host(), "app");
    assert_eq!(origin.as_origin_string(), "myapp://app");
    assert_eq!(origin.root_url(), "myapp://app/");
  }

  #[test]
  fn accepts_the_url_serializer_form() {
    // `new URL("myapp://app").href` is "myapp://app/" — a lone trailing
    // slash is not a path.
    assert_eq!(
      AppOrigin::parse("myapp://app/").unwrap(),
      AppOrigin::parse("myapp://app").unwrap()
    );
    // Surrounding whitespace is tolerated (a deno.json value), interior is not.
    assert!(AppOrigin::parse("  myapp://app \n").is_ok());
    assert_eq!(
      AppOrigin::parse("myapp://my app"),
      Err(AppOriginError::HostChars)
    );
  }

  #[test]
  fn normalizes_to_lowercase() {
    let origin = AppOrigin::parse("MyApp://App.Local").unwrap();
    assert_eq!(origin.as_origin_string(), "myapp://app.local");
  }

  #[test]
  fn scheme_follows_rfc_3986() {
    assert!(AppOrigin::parse("my-app+v2.0://app").is_ok());
    assert_eq!(
      AppOrigin::parse("1app://app"),
      Err(AppOriginError::SchemeFirstChar)
    );
    assert_eq!(
      AppOrigin::parse("-app://app"),
      Err(AppOriginError::SchemeFirstChar)
    );
    assert_eq!(
      AppOrigin::parse("my_app://app"),
      Err(AppOriginError::SchemeChars)
    );
    assert_eq!(
      AppOrigin::parse("my app://app"),
      Err(AppOriginError::SchemeChars)
    );
    assert_eq!(AppOrigin::parse("://app"), Err(AppOriginError::EmptyScheme));
  }

  #[test]
  fn rejects_reserved_schemes_case_insensitively() {
    for scheme in RESERVED_SCHEMES {
      let err = AppOrigin::parse(&format!("{scheme}://app")).unwrap_err();
      assert_eq!(
        err,
        AppOriginError::ReservedScheme((*scheme).to_string()),
        "{scheme} must be reserved"
      );
    }
    assert_eq!(
      AppOrigin::parse("HTTPS://app"),
      Err(AppOriginError::ReservedScheme("https".into()))
    );
    assert_eq!(
      AppOrigin::parse("File://app"),
      Err(AppOriginError::ReservedScheme("file".into()))
    );
  }

  #[test]
  fn requires_the_scheme_host_shape() {
    assert_eq!(AppOrigin::parse(""), Err(AppOriginError::Empty));
    assert_eq!(AppOrigin::parse("   "), Err(AppOriginError::Empty));
    assert_eq!(
      AppOrigin::parse("myapp"),
      Err(AppOriginError::MissingSeparator)
    );
    assert_eq!(
      AppOrigin::parse("myapp:app"),
      Err(AppOriginError::MissingSeparator)
    );
    assert_eq!(AppOrigin::parse("myapp://"), Err(AppOriginError::EmptyHost));
    assert_eq!(
      AppOrigin::parse("myapp:///"),
      Err(AppOriginError::EmptyHost)
    );
  }

  #[test]
  fn rejects_authority_and_path_extras() {
    assert_eq!(
      AppOrigin::parse("myapp://app:8080"),
      Err(AppOriginError::HasPort)
    );
    assert_eq!(
      AppOrigin::parse("myapp://user@app"),
      Err(AppOriginError::HasUserinfo)
    );
    assert_eq!(
      AppOrigin::parse("myapp://app/index.html"),
      Err(AppOriginError::HasPath)
    );
    assert_eq!(
      AppOrigin::parse("myapp://app//"),
      Err(AppOriginError::HasPath)
    );
    assert_eq!(
      AppOrigin::parse("myapp://app?x=1"),
      Err(AppOriginError::HasPath)
    );
    assert_eq!(
      AppOrigin::parse("myapp://app#top"),
      Err(AppOriginError::HasPath)
    );
    // IPv6 literals carry ':' and brackets — not a valid origin host here.
    assert_eq!(
      AppOrigin::parse("myapp://[::1]"),
      Err(AppOriginError::HasPort)
    );
  }

  #[test]
  fn host_labels_are_dns_like() {
    assert!(AppOrigin::parse("myapp://app.example-1.local").is_ok());
    assert_eq!(
      AppOrigin::parse("myapp://.app"),
      Err(AppOriginError::HostChars)
    );
    assert_eq!(
      AppOrigin::parse("myapp://app."),
      Err(AppOriginError::HostChars)
    );
    assert_eq!(
      AppOrigin::parse("myapp://a..b"),
      Err(AppOriginError::HostChars)
    );
    assert_eq!(
      AppOrigin::parse("myapp://app_1"),
      Err(AppOriginError::HostChars)
    );
    assert_eq!(
      AppOrigin::parse("myapp://äpp"),
      Err(AppOriginError::HostChars)
    );
  }

  #[test]
  fn rejects_overlong_values() {
    let long = format!("myapp://{}", "a".repeat(MAX_LEN));
    assert_eq!(AppOrigin::parse(&long), Err(AppOriginError::TooLong));
  }

  #[test]
  fn app_config_file() {
    assert_eq!(
      parse_app_config_file(br#"{ "origin": "MyApp://App/" }"#)
        .unwrap()
        .origin,
      Some(AppOrigin::parse("myapp://app").unwrap())
    );
    assert_eq!(
      parse_app_config_file(b"{}").unwrap(),
      AppConfigFile::default()
    );
    assert!(
      parse_app_config_file(br#"{ "origin": "https://app" }"#)
        .unwrap_err()
        .contains("reserved")
    );
    // A typo is an error, not a silent fallback to the default origin.
    assert!(
      parse_app_config_file(br#"{ "orgin": "myapp://app" }"#)
        .unwrap_err()
        .contains("orgin")
    );
    assert!(parse_app_config_file(b"not json").is_err());
    assert!(parse_app_config_file(br#"{ "origin": 1 }"#).is_err());
  }

  #[test]
  fn app_config_file_initial_window() {
    let config = parse_app_config_file(
      br#"{ "initialWindow": { "width": 320, "showOnFirstLoad": false } }"#,
    )
    .unwrap();
    assert_eq!(
      config.initial_window,
      Some(super::super::binary::InitialWindowConfig {
        width: 320,
        show_on_first_load: false,
        ..Default::default()
      })
    );
    assert_eq!(
      parse_app_config_file(br#"{ "initialWindow": {} }"#)
        .unwrap()
        .initial_window,
      Some(Default::default())
    );
    assert_eq!(parse_app_config_file(b"{}").unwrap().initial_window, None);
    // A layer-shell overlay (an unset key is an ordinary window).
    assert_eq!(
      parse_app_config_file(
        br#"{ "initialWindow": { "overlay": true, "noActivate": true } }"#
      )
      .unwrap()
      .initial_window,
      Some(super::super::binary::InitialWindowConfig {
        overlay: true,
        no_activate: true,
        ..Default::default()
      })
    );
    // An unthrottled bootstrap window (an unset key is throttled).
    assert_eq!(
      parse_app_config_file(
        br#"{ "initialWindow": { "backgroundThrottling": false } }"#
      )
      .unwrap()
      .initial_window,
      Some(super::super::binary::InitialWindowConfig {
        background_throttling: false,
        ..Default::default()
      })
    );
    assert!(
      parse_app_config_file(
        br#"{ "initialWindow": { "backgroundThrottling": true } }"#
      )
      .unwrap()
      .initial_window
      .unwrap()
      .background_throttling
    );
    // a bootstrap window hidden by ordering it out (an unset key keeps it
    // ordered in, invisible)
    assert_eq!(
      parse_app_config_file(
        br#"{ "initialWindow": { "macosHiddenMode": "orderOut" } }"#
      )
      .unwrap()
      .initial_window,
      Some(super::super::binary::InitialWindowConfig {
        macos_hidden_mode: super::super::binary::MacosHiddenMode::OrderOut,
        ..Default::default()
      })
    );
    for bad in [
      r#"{ "initialWindow": { "macosHiddenMode": "hidden" } }"#,
      r#"{ "initialWindow": { "macosHiddenMode": true } }"#,
      r#"{ "initialWindow": { "backgroundThrottling": "no" } }"#,
      r#"{ "initialWindow": { "backgroundThrotling": false } }"#,
      r#"{ "initialWindow": { "overlay": "yes" } }"#,
      r#"{ "initialWindow": { "width": 0 } }"#,
      r#"{ "initialWindow": { "showOnFirstLod": false } }"#,
      r#"{ "initialWindow": { "frameless": "yes" } }"#,
      r#"{ "initialWindow": true }"#,
    ] {
      assert!(parse_app_config_file(bad.as_bytes()).is_err(), "{bad}");
    }
  }

  #[test]
  fn app_config_file_name() {
    let name =
      |json: &str| parse_app_config_file(json.as_bytes()).map(|c| c.name);
    assert_eq!(name("{}").unwrap(), None);
    assert_eq!(
      name(r#"{ "name": "Hangar" }"#).unwrap().as_deref(),
      Some("Hangar")
    );
    assert_eq!(
      name(r#"{ "name": "  My App " }"#).unwrap().as_deref(),
      Some("My App")
    );
    assert_eq!(name(r#"{ "name": "   " }"#).unwrap(), None);
    assert!(name(r#"{ "name": "a\nb" }"#).is_err());
    assert!(name(r#"{ "name": 3 }"#).is_err());
    assert!(name(&format!(r#"{{ "name": "{}" }}"#, "x".repeat(257))).is_err());
  }

  #[test]
  fn app_config_file_identifier() {
    assert_eq!(
      parse_app_config_file(
        br#"{ "origin": "myapp://app", "identifier": "com.example.myapp" }"#
      )
      .unwrap(),
      AppConfigFile {
        origin: Some(AppOrigin::parse("myapp://app").unwrap()),
        identifier: Some("com.example.myapp".to_string()),
        ..Default::default()
      }
    );
    // Either key may appear alone; the runtime decides whether the
    // combination is acceptable.
    assert_eq!(
      parse_app_config_file(br#"{ "identifier": "com.example.myapp" }"#)
        .unwrap()
        .identifier
        .as_deref(),
      Some("com.example.myapp")
    );
    // Strictly validated: the id becomes a directory name.
    for bad in [
      r#"{ "identifier": "" }"#,
      r#"{ "identifier": "notes" }"#,
      r#"{ "identifier": "com.acme/../evil" }"#,
      r#"{ "identifier": "com.acme app" }"#,
      r#"{ "identifier": 1 }"#,
    ] {
      assert!(parse_app_config_file(bad.as_bytes()).is_err(), "{bad}");
    }
    assert!(
      parse_app_config_file(br#"{ "identifer": "com.example.myapp" }"#)
        .unwrap_err()
        .contains("identifer")
    );
  }

  #[test]
  fn app_config_file_deep_links_and_single_instance() {
    let config = parse_app_config_file(
      br#"{ "identifier": "com.example.myapp", "deepLinks": [" MyApp ", "acme", "acme"], "singleInstance": true }"#,
    )
    .unwrap();
    assert_eq!(
      config.deep_links,
      Some(vec!["myapp".to_string(), "acme".to_string()])
    );
    assert_eq!(config.single_instance, Some(true));
    let config =
      parse_app_config_file(br#"{ "singleInstance": false }"#).unwrap();
    assert_eq!(config.single_instance, Some(false));
    assert_eq!(config.deep_links, None);
    assert_eq!(
      parse_app_config_file(br#"{ "deepLinks": [] }"#)
        .unwrap()
        .deep_links,
      Some(vec![])
    );
    // Strict, like the other keys.
    for bad in [
      r#"{ "singleInstance": "yes" }"#,
      r#"{ "singleInstance": 1 }"#,
      r#"{ "deepLinks": "acme" }"#,
      r#"{ "deepLinks": ["http"] }"#,
      r#"{ "deepLinks": ["1acme"] }"#,
      r#"{ "deepLinks": [1] }"#,
      r#"{ "single_instance": true }"#,
      r#"{ "deeplinks": ["acme"] }"#,
    ] {
      assert!(parse_app_config_file(bad.as_bytes()).is_err(), "{bad}");
    }
    let err =
      parse_app_config_file(br#"{ "deepLinks": ["https"] }"#).unwrap_err();
    assert!(err.contains("deepLinks"), "{err}");
    assert!(err.contains("reserved"), "{err}");
  }

  #[test]
  fn app_config_file_browser() {
    let config = parse_app_config_file(
      br#"{ "identifier": "com.example.browser", "deepLinks": ["acme"], "browser": true }"#,
    )
    .unwrap();
    assert_eq!(config.browser, Some(true));
    assert_eq!(config.deep_links, Some(vec!["acme".to_string()]));
    assert_eq!(
      parse_app_config_file(br#"{ "browser": false }"#)
        .unwrap()
        .browser,
      Some(false)
    );
    assert_eq!(parse_app_config_file(b"{}").unwrap().browser, None);
    for bad in [
      r#"{ "browser": "yes" }"#,
      r#"{ "browser": 1 }"#,
      r#"{ "Browser": true }"#,
      // A browser still never declares http / https as deep links.
      r#"{ "browser": true, "deepLinks": ["https"] }"#,
    ] {
      assert!(parse_app_config_file(bad.as_bytes()).is_err(), "{bad}");
    }
  }

  #[test]
  fn app_config_file_allowed_navigation_origins() {
    let config = parse_app_config_file(
      br#"{ "allowedNavigationOrigins": ["https://Auth.Example.com/", "https://auth.example.com:443", "http://127.0.0.1:9000", "myapp://Other"] }"#,
    )
    .unwrap();
    assert_eq!(
      config.allowed_navigation_origins,
      Some(vec![
        "https://auth.example.com".to_string(),
        "http://127.0.0.1:9000".to_string(),
        "myapp://other".to_string(),
      ])
    );
    assert_eq!(
      parse_app_config_file(b"{}")
        .unwrap()
        .allowed_navigation_origins,
      None
    );
    assert_eq!(
      parse_app_config_file(br#"{ "allowedNavigationOrigins": [] }"#)
        .unwrap()
        .allowed_navigation_origins,
      Some(vec![])
    );
    for bad in [
      r#"{ "allowedNavigationOrigins": "https://a.example" }"#,
      r#"{ "allowedNavigationOrigins": [1] }"#,
      r#"{ "allowedNavigationOrigins": ["*"] }"#,
      r#"{ "allowedNavigationOrigins": ["https://*.example.com"] }"#,
      r#"{ "allowedNavigationOrigins": ["https://a.example/path"] }"#,
      r#"{ "allowedNavigationOrigins": ["https://a.example/?q"] }"#,
      r#"{ "allowedNavigationOrigins": ["https://a.example#x"] }"#,
      r#"{ "allowedNavigationOrigins": ["https://u:p@a.example"] }"#,
      r#"{ "allowedNavigationOrigins": ["a.example"] }"#,
      r#"{ "allowedNavigationOrigins": ["file:///etc"] }"#,
      r#"{ "allowedNavigationOrigins": [""] }"#,
      r#"{ "allowednavigationorigins": [] }"#,
    ] {
      assert!(parse_app_config_file(bad.as_bytes()).is_err(), "{bad}");
    }
  }

  #[test]
  fn app_config_file_capabilities() {
    let config = parse_app_config_file(
      br#"{ "capabilities": ["secureStore", "systemStats", "secureStore", "notYetKnown"] }"#,
    )
    .unwrap();
    assert_eq!(
      config.capabilities,
      Some(vec![
        "secureStore".to_string(),
        "systemStats".to_string(),
        "notYetKnown".to_string(),
      ])
    );
    assert_eq!(parse_app_config_file(b"{}").unwrap().capabilities, None);
    assert_eq!(
      parse_app_config_file(br#"{ "capabilities": [] }"#)
        .unwrap()
        .capabilities,
      Some(vec![])
    );
    for bad in [
      r#"{ "capabilities": "secureStore" }"#,
      r#"{ "capabilities": [1] }"#,
      r#"{ "capabilities": [null] }"#,
      r#"{ "capabilities": ["secureStore", true] }"#,
      r#"{ "capabilities": { "secureStore": true } }"#,
    ] {
      assert!(parse_app_config_file(bad.as_bytes()).is_err(), "{bad}");
    }
  }

  #[test]
  fn origin_header_match_is_exact() {
    let origin = AppOrigin::parse("myapp://app").unwrap();
    assert!(origin.matches_origin_header("myapp://app"));
    // Header values may carry surrounding whitespace after a lenient split.
    assert!(origin.matches_origin_header(" myapp://app\t"));

    assert!(!origin.matches_origin_header("null"));
    assert!(!origin.matches_origin_header(""));
    assert!(!origin.matches_origin_header("https://app"));
    assert!(!origin.matches_origin_header("myapp://evil"));
    assert!(!origin.matches_origin_header("myapp://app.evil"));
    assert!(!origin.matches_origin_header("myapp://appx"));
    assert!(!origin.matches_origin_header("myapp://app/"));
    assert!(!origin.matches_origin_header("myapp://app:80"));
    assert!(!origin.matches_origin_header("xmyapp://app"));
    // A browser never upper-cases what it navigated to; a spoofer might.
    assert!(!origin.matches_origin_header("MYAPP://APP"));
  }
}
