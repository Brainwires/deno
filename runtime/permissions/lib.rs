// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::fmt::Debug;
use std::hash::Hash;
use std::io::Write;
use std::net::IpAddr;
use std::net::Ipv6Addr;
use std::net::SocketAddr;
use std::ops::Deref;
use std::path::Path;
use std::path::PathBuf;
use std::string::ToString;
use std::sync::Arc;
use std::sync::OnceLock;

use capacity_builder::StringBuilder;
use deno_path_util::normalize_path;
use deno_path_util::url_to_file_path;
use deno_terminal::colors;
use deno_unsync::sync::AtomicFlag;
use fqdn::FQDN;
use ipnet::IpNet;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::de;
use url::Url;

pub mod broker;
#[cfg(unix)]
pub mod checked_open;
pub mod desktop_ipc;
mod ipc_pipe;
pub mod kernel_broker;
pub mod kernel_sandbox_state;
pub mod prompter;
mod runtime_descriptor_parser;
pub mod which;

use prompter::MAYBE_CURRENT_STACKTRACE;
use prompter::PERMISSION_EMOJI;
use prompter::permission_prompt;
pub use runtime_descriptor_parser::RuntimePermissionDescriptorParser;

use self::prompter::PromptResponse;
use self::which::WhichSys;

#[derive(Debug, Eq, PartialEq)]
pub enum BrokerResponse {
  Allow,
  Deny { message: Option<String> },
}

use self::broker::has_broker;
use self::broker::maybe_check_with_broker;

pub type OtelAuditFn =
  fn(permission: &str, value: &str, stack: Option<&[String]>);

pub enum AuditSink {
  File(Mutex<std::fs::File>),
  Otel(OtelAuditFn),
}

pub static AUDIT_SINK: OnceLock<AuditSink> = OnceLock::new();

/// denext (DENEXT.md item 129): the write roots of a jailed npm lifecycle
/// script whose OS sandbox confines it. See [`set_jail_symlink_roots`].
static JAIL_SYMLINK_ROOTS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// denext (DENEXT.md item 129): lets [`PermissionsContainer::check_symlink`]
/// accept a symlink whose link path and resolved target both lie within
/// `roots`, without unscoped read and write. Set only by the lifecycle-script
/// jail's permission clamp, and only where an OS sandbox (Landlock, Seatbelt)
/// confines the script: there any program it starts (`ln -s`) may already
/// create symlinks beneath those roots, and the sandbox, not this check, is
/// what holds writes through them. Process-wide and set at most once; nothing
/// else sets it, so the permission model elsewhere is unchanged.
pub fn set_jail_symlink_roots(roots: Vec<PathBuf>) {
  let _ = JAIL_SYMLINK_ROOTS.set(roots);
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
#[error("{}", custom_message.as_ref().cloned().unwrap_or_else(|| format!("Requires {access}, {}", format_permission_error(.name))))]
#[class("NotCapable")]
pub struct PermissionDeniedError {
  pub access: String,
  pub name: &'static str,
  pub custom_message: Option<String>,
  pub state: PermissionState,
}

fn format_permission_error(name: &'static str) -> String {
  permission_error_hint(
    name,
    is_standalone(),
    kernel_sandbox_state::grants_unknown(),
  )
}

/// What a `NotCapable` error tells the user to do. denext (DENEXT.md item
/// 450): inside an ancestor's kernel sandbox whose grants are unknown, no
/// flag can grant it, and the error says why.
fn permission_error_hint(
  name: &str,
  standalone: bool,
  grants_unknown: bool,
) -> String {
  let note = if grants_unknown {
    kernel_sandbox_state::GRANTS_UNKNOWN_NOTE
  } else {
    ""
  };
  if standalone {
    format!(
      "specify the required permissions during compilation using `deno compile --allow-{name}`{note}"
    )
  } else {
    format!("run again with the --allow-{name} flag{note}")
  }
}

/// A permission's name as prompts and errors write it: the directional net
/// permissions read "net connect" / "net listen" rather than their hyphenated
/// identifiers.
fn pretty_permission_name(name: &str) -> &str {
  match name {
    "net-connect" => "net connect",
    "net-listen" => "net listen",
    "midi" => "MIDI",
    other => other,
  }
}

fn write_audit<T>(flag_name: &str, value: T)
where
  T: Serialize,
{
  let Some(sink) = AUDIT_SINK.get() else {
    return;
  };

  let get_stack = MAYBE_CURRENT_STACKTRACE.lock();
  let stack = get_stack.as_ref().map(|s| s());

  match sink {
    AuditSink::File(file) => {
      let mut file = file.lock();

      let mut map = serde_json::Map::with_capacity(6);
      let _ = map.insert("v".into(), serde_json::Value::Number(1.into()));
      let _ = map.insert(
        "datetime".into(),
        #[allow(
          clippy::disallowed_methods,
          reason = "TODO: support passing in a sys here"
        )]
        serde_json::Value::String(
          chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        ),
      );
      let _ = map.insert(
        "permission".into(),
        serde_json::to_value(flag_name).unwrap(),
      );
      let _ = map.insert("value".into(), serde_json::to_value(&value).unwrap());

      if let Some(ref stack) = stack {
        let _ =
          map.insert("stack".into(), serde_json::to_value(stack).unwrap());
      }

      let _ = file.write_all(
        format!("{}\n", serde_json::to_string(&map).unwrap()).as_bytes(),
      );
    }
    AuditSink::Otel(report_fn) => {
      let value_str = serde_json::to_value(&value)
        .map(|v| match v {
          serde_json::Value::String(s) => s,
          other => other.to_string(),
        })
        .unwrap_or_default();

      report_fn(flag_name, &value_str, stack.as_deref());
    }
  }
}

/// Fast exit from permission check routines if this permission
/// is in the "fully-granted" state.
macro_rules! audit_and_skip_check_if_is_permission_fully_granted {
  ($this:expr, $flag_name:expr, $value:expr) => {
    write_audit($flag_name, $value);

    if $this.is_allow_all() {
      return Ok(());
    }
  };
}

static DEBUG_LOG_ENABLED: Lazy<bool> =
  Lazy::new(|| log::log_enabled!(log::Level::Debug));

/// Quadri-state value for storing permission state
#[derive(
  Eq, PartialEq, Default, Debug, Clone, Copy, Deserialize, PartialOrd,
)]
pub enum PermissionState {
  Granted = 0,
  GrantedPartial = 1,
  #[default]
  Prompt = 2,
  Denied = 3,
  DeniedPartial = 4,
  Ignored = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAccessKind {
  Read,
  ReadNoFollow,
  Write,
  WriteNoFollow,
  ReadWrite,
  ReadWriteNoFollow,
}

impl OpenAccessKind {
  pub fn is_no_follow(&self) -> bool {
    match self {
      OpenAccessKind::ReadNoFollow
      | OpenAccessKind::WriteNoFollow
      | OpenAccessKind::ReadWriteNoFollow => true,
      OpenAccessKind::Read
      | OpenAccessKind::Write
      | OpenAccessKind::ReadWrite => false,
    }
  }

  pub fn is_read(&self) -> bool {
    match self {
      OpenAccessKind::Read
      | OpenAccessKind::ReadNoFollow
      | OpenAccessKind::ReadWrite
      | OpenAccessKind::ReadWriteNoFollow => true,
      OpenAccessKind::Write | OpenAccessKind::WriteNoFollow => false,
    }
  }

  pub fn is_write(&self) -> bool {
    match self {
      OpenAccessKind::Read | OpenAccessKind::ReadNoFollow => false,
      OpenAccessKind::Write
      | OpenAccessKind::WriteNoFollow
      | OpenAccessKind::ReadWrite
      | OpenAccessKind::ReadWriteNoFollow => true,
    }
  }
}

#[derive(Debug)]
pub struct PathWithRequested<'a> {
  pub path: Cow<'a, Path>,
  /// Custom requested display name when differs from resolved.
  pub requested: Option<Cow<'a, str>>,
}

impl<'a> PathWithRequested<'a> {
  pub fn only_path(path: Cow<'a, Path>) -> Self {
    Self {
      path,
      requested: None,
    }
  }

  pub fn display(&self) -> std::path::Display<'_> {
    match &self.requested {
      Some(requested) => Path::new(requested.as_ref()).display(),
      None => self.path.display(),
    }
  }

  pub fn as_owned(&self) -> PathBufWithRequested {
    PathBufWithRequested {
      path: self.path.to_path_buf(),
      requested: self.requested.as_ref().map(|r| r.to_string()),
    }
  }

  pub fn into_owned(self) -> PathBufWithRequested {
    PathBufWithRequested {
      path: self.path.into_owned(),
      requested: self.requested.map(|r| r.into_owned()),
    }
  }
}

impl Deref for PathWithRequested<'_> {
  type Target = Path;

  fn deref(&self) -> &Self::Target {
    &self.path
  }
}

impl AsRef<Path> for PathWithRequested<'_> {
  fn as_ref(&self) -> &Path {
    &self.path
  }
}

impl<'a> AsRef<PathWithRequested<'a>> for PathWithRequested<'a> {
  fn as_ref(&self) -> &PathWithRequested<'a> {
    self
  }
}

#[derive(Debug, Clone)]
pub struct PathBufWithRequested {
  pub path: PathBuf,
  /// Custom requested display name when differs from resolved.
  pub requested: Option<String>,
}

impl PathBufWithRequested {
  pub fn only_path(path: PathBuf) -> Self {
    Self {
      path,
      requested: None,
    }
  }

  pub fn as_path_with_requested(&self) -> PathWithRequested<'_> {
    PathWithRequested {
      path: Cow::Borrowed(self.path.as_path()),
      requested: self.requested.as_deref().map(Cow::Borrowed),
    }
  }
}

impl Deref for PathBufWithRequested {
  type Target = Path;

  fn deref(&self) -> &Self::Target {
    &self.path
  }
}

/// denext: the scope a checked path's operation is held to when it opens
/// the path race-safely ([`checked_open`]): the allow roots and denies of
/// the access the check granted, as they stood at the check. Empty when
/// nothing narrows the access (everything granted, nothing denied), for the
/// paths that name the opener's own objects (`/proc`, `/dev`), and off Unix.
#[derive(Clone, Default)]
pub struct OpenScopeRef(#[cfg(unix)] Option<Arc<checked_open::OpenScope>>);

impl std::fmt::Debug for OpenScopeRef {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    #[cfg(unix)]
    let scoped = self.0.is_some();
    #[cfg(not(unix))]
    let scoped = false;
    write!(
      f,
      "OpenScopeRef({})",
      if scoped { "scoped" } else { "none" }
    )
  }
}

#[derive(Debug)]
pub struct CheckedPath<'a> {
  // these are private to prevent someone constructing this outside the crate
  path: PathWithRequested<'a>,
  canonicalized: bool,
  scope: OpenScopeRef,
}

impl<'a> CheckedPath<'a> {
  pub fn unsafe_new(path: Cow<'a, Path>) -> Self {
    Self {
      path: PathWithRequested {
        path,
        requested: None,
      },
      canonicalized: false,
      scope: OpenScopeRef::default(),
    }
  }

  pub fn canonicalized(&self) -> bool {
    self.canonicalized
  }

  /// denext: the scope to open this path in ([`checked_open::open_checked`],
  /// [`checked_open::parent_checked`]), when the access is a scoped one.
  /// With one, the operation must go through those: the open is then the
  /// check, and a symlink swapped in after [`PermissionsContainer::check_open`]
  /// leads nowhere the permissions don't allow.
  #[cfg(unix)]
  pub fn open_scope(&self) -> Option<&checked_open::OpenScope> {
    self.scope.0.as_deref()
  }

  pub fn display(&self) -> std::path::Display<'_> {
    self.path.display()
  }

  pub fn into_path_with_requested(self) -> PathWithRequested<'a> {
    self.path
  }

  pub fn as_owned(&self) -> CheckedPathBuf {
    CheckedPathBuf {
      path: self.path.as_owned(),
      canonicalized: self.canonicalized,
      scope: self.scope.clone(),
    }
  }

  pub fn into_owned(self) -> CheckedPathBuf {
    CheckedPathBuf {
      path: self.path.into_owned(),
      canonicalized: self.canonicalized,
      scope: self.scope.clone(),
    }
  }

  pub fn into_path(self) -> Cow<'a, Path> {
    self.path.path
  }

  pub fn into_owned_path(self) -> PathBuf {
    self.path.path.into_owned()
  }
}

impl<'a> AsRef<PathWithRequested<'a>> for CheckedPath<'a> {
  fn as_ref(&self) -> &PathWithRequested<'a> {
    &self.path
  }
}

impl Deref for CheckedPath<'_> {
  type Target = Path;

  fn deref(&self) -> &Self::Target {
    &self.path.path
  }
}

impl AsRef<Path> for CheckedPath<'_> {
  fn as_ref(&self) -> &Path {
    &self.path.path
  }
}

#[derive(Debug, Clone)]
pub struct CheckedPathBuf {
  path: PathBufWithRequested,
  canonicalized: bool,
  scope: OpenScopeRef,
}

impl CheckedPathBuf {
  pub fn unsafe_new(path: PathBuf) -> Self {
    Self {
      path: PathBufWithRequested::only_path(path),
      canonicalized: false,
      scope: OpenScopeRef::default(),
    }
  }

  /// denext: see [`CheckedPath::open_scope`].
  #[cfg(unix)]
  pub fn open_scope(&self) -> Option<&checked_open::OpenScope> {
    self.scope.0.as_deref()
  }

  pub fn as_checked_path(&self) -> CheckedPath<'_> {
    CheckedPath {
      path: self.path.as_path_with_requested(),
      canonicalized: self.canonicalized,
      scope: self.scope.clone(),
    }
  }

  pub fn into_path_buf(self) -> PathBuf {
    self.path.path
  }
}

impl Deref for CheckedPathBuf {
  type Target = Path;

  fn deref(&self) -> &Self::Target {
    &self.path.path
  }
}

impl AsRef<Path> for CheckedPathBuf {
  fn as_ref(&self) -> &Path {
    &self.path.path
  }
}

/// `AllowPartial` prescribes how to treat a permission which is partially
/// denied due to a `--deny-*` flag affecting a subscope of the queried
/// permission.
///
/// `TreatAsGranted` is used in place of `TreatAsPartialGranted` when we don't
/// want to wastefully check for partial denials when, say, checking read
/// access for a file.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
#[allow(clippy::enum_variant_names, reason = "more clear")]
enum AllowPartial {
  TreatAsGranted,
  TreatAsDenied,
  TreatAsPartialGranted,
}

impl From<bool> for AllowPartial {
  fn from(value: bool) -> Self {
    if value {
      Self::TreatAsGranted
    } else {
      Self::TreatAsDenied
    }
  }
}

struct PromptOptions<'a> {
  name: &'static str,
  msg: &'a str,
  api_name: Option<&'a str>,
  info: Option<&'a str>,
  is_unary: bool,
}

impl PermissionState {
  #[inline(always)]
  fn log_perm_access(
    name: &'static str,
    info: impl FnOnce() -> Option<String>,
  ) {
    // Eliminates log overhead (when logging is disabled),
    // log_enabled!(Debug) check in a hot path still has overhead
    // TODO(AaronO): generalize or upstream this optimization
    if *DEBUG_LOG_ENABLED {
      log::debug!(
        "{}",
        colors::bold(&format!(
          "{}️  Granted {}",
          PERMISSION_EMOJI,
          Self::fmt_access(name, info().as_deref())
        ))
      );
    }
  }

  fn fmt_access(name: &'static str, info: Option<&str>) -> String {
    let pretty_name = pretty_permission_name(name);
    format!(
      "{} access{}",
      pretty_name,
      info.map(|info| format!(" to {info}")).unwrap_or_default(),
    )
  }

  fn permission_denied_error(
    name: &'static str,
    info: Option<&str>,
    state: PermissionState,
  ) -> PermissionDeniedError {
    PermissionDeniedError {
      access: Self::fmt_access(name, info),
      name,
      custom_message: None,
      state,
    }
  }

  fn prompt(
    options: PromptOptions<'_>,
  ) -> (Result<(), PermissionDeniedError>, bool) {
    let PromptOptions {
      name,
      msg,
      api_name,
      info,
      is_unary,
    } = options;
    match permission_prompt(msg, name, api_name, is_unary) {
      PromptResponse::Allow => {
        Self::log_perm_access(name, || info.map(|i| i.to_string()));
        (Ok(()), false)
      }
      PromptResponse::AllowAll => {
        Self::log_perm_access(name, || info.map(|i| i.to_string()));
        (Ok(()), true)
      }
      PromptResponse::Deny => (
        Err(Self::permission_denied_error(
          name,
          info,
          PermissionState::Denied,
        )),
        false,
      ),
    }
  }

  #[inline]
  fn check(
    self,
    name: &'static str,
    api_name: Option<&str>,
    stringify_value_fn: impl Fn() -> Option<String>,
    info: impl Fn() -> Option<String>,
    prompt: bool,
  ) -> (Result<(), PermissionDeniedError>, bool, bool) {
    if let Some(resp) = maybe_check_with_broker(name, &stringify_value_fn) {
      match resp {
        BrokerResponse::Allow => {
          Self::log_perm_access(name, info);
          return (Ok(()), false, false);
        }
        BrokerResponse::Deny { message } => {
          return (
            Err(PermissionDeniedError {
              access: Self::fmt_access(name, info().as_deref()),
              name,
              custom_message: message,
              state: PermissionState::Denied,
            }),
            false,
            false,
          );
        }
      }
    }

    match self {
      PermissionState::Granted => {
        Self::log_perm_access(name, info);
        (Ok(()), false, false)
      }
      PermissionState::Prompt if prompt => {
        let info = info();
        let pretty_name = pretty_permission_name(name);
        let msg = StringBuilder::<String>::build(|builder| {
          builder.append(pretty_name);
          builder.append(" access");
          if let Some(info) = &info {
            builder.append(" to ");
            builder.append(info);
          }
        })
        .unwrap();
        let (result, is_allow_all) = Self::prompt(PromptOptions {
          name,
          msg: &msg,
          api_name,
          info: info.as_deref(),
          is_unary: true,
        });
        (result, true, is_allow_all)
      }
      state => {
        let err = Self::permission_denied_error(name, info().as_deref(), state);
        (Err(err), false, false)
      }
    }
  }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnitPermission {
  pub name: &'static str,
  pub description: &'static str,
  pub state: PermissionState,
  pub prompt: bool,
}

impl UnitPermission {
  pub fn query(&self) -> PermissionState {
    self.state
  }

  pub fn request(&mut self) -> PermissionState {
    if self.state == PermissionState::Prompt {
      if PromptResponse::Allow
        == permission_prompt(
          &format!("access to {}", self.description),
          self.name,
          Some("Deno.permissions.query()"),
          false,
        )
      {
        self.state = PermissionState::Granted;
      } else {
        self.state = PermissionState::Denied;
      }
    }
    self.state
  }

  pub fn revoke(&mut self) -> PermissionState {
    if self.state == PermissionState::Granted {
      self.state = PermissionState::Prompt;
    }
    self.state
  }

  pub fn check(
    &mut self,
    stringify_value_fn: impl Fn() -> Option<String>,
    info: impl Fn() -> Option<String>,
  ) -> Result<(), PermissionDeniedError> {
    let (result, prompted, _is_allow_all) =
      self
        .state
        .check(self.name, None, stringify_value_fn, info, self.prompt);
    if prompted {
      if result.is_ok() {
        self.state = PermissionState::Granted;
      } else {
        self.state = PermissionState::Denied;
      }
    }
    result
  }
}

/// A normalized environment variable name. On Windows this will
/// be uppercase and on other platforms it will stay as-is.
#[derive(Clone, Eq, PartialEq, Hash, Debug, Ord, PartialOrd)]
pub struct EnvVarName {
  inner: String,
}

impl EnvVarName {
  pub fn new(env: Cow<'_, str>) -> Self {
    EnvVarNameRef::new(env).into_owned()
  }

  pub fn as_env_var_name_ref(&self) -> EnvVarNameRef<'static> {
    EnvVarNameRef {
      inner: Cow::Owned(self.inner.clone()),
    }
  }
}

impl AsRef<str> for EnvVarName {
  fn as_ref(&self) -> &str {
    self.inner.as_ref()
  }
}

/// A normalized environment variable name. On Windows this will
/// be uppercase and on other platforms it will stay as-is.
#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub struct EnvVarNameRef<'a> {
  inner: Cow<'a, str>,
}

impl<'a> EnvVarNameRef<'a> {
  pub fn new(env: Cow<'a, str>) -> Self {
    Self {
      inner: if cfg!(windows) {
        Cow::Owned(env.to_uppercase())
      } else {
        env
      },
    }
  }

  pub fn into_owned(self) -> EnvVarName {
    EnvVarName {
      inner: self.inner.into_owned(),
    }
  }
}

impl AsRef<str> for EnvVarNameRef<'_> {
  fn as_ref(&self) -> &str {
    self.inner.as_ref()
  }
}

impl PartialEq<EnvVarNameRef<'_>> for EnvVarName {
  fn eq(&self, other: &EnvVarNameRef<'_>) -> bool {
    self.inner == other.inner
  }
}

pub trait AllowDescriptor: Debug + Eq + Clone + Hash {
  type QueryDesc<'a>: QueryDescriptor<AllowDesc = Self, DenyDesc = Self::DenyDesc>;
  type DenyDesc: DenyDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering;
  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering;
}

pub trait DenyDescriptor: Debug + Eq + Clone + Hash {
  fn cmp_deny(&self, other: &Self) -> Ordering;
}

pub trait QueryDescriptor: Debug {
  type AllowDesc: AllowDescriptor;
  type DenyDesc: DenyDescriptor;

  fn flag_name() -> &'static str;
  fn display_name(&self) -> Cow<'_, str>;

  fn from_allow(allow: &Self::AllowDesc) -> Self;

  fn as_allow(&self) -> Option<Self::AllowDesc>;
  fn as_deny(&self) -> Self::DenyDesc;

  /// Generic check function to check this descriptor against a `UnaryPermission`.
  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError>;

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool;
  fn matches_deny(&self, other: &Self::DenyDesc) -> bool;

  /// Gets if this query descriptor should revoke the provided allow descriptor.
  fn revokes(&self, other: &Self::AllowDesc) -> bool;
  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool;
  fn overlaps_deny(&self, other: &Self::DenyDesc) -> bool;
}

fn format_display_name(display_name: Cow<'_, str>) -> Cow<'_, str> {
  if display_name.starts_with('<') && display_name.ends_with('>') {
    display_name
  } else {
    Cow::Owned(format!("\"{}\"", display_name))
  }
}

#[derive(Debug, Clone, Eq, PartialEq)]
enum AllowOrDenyDescRef<'a, TAllowDesc: AllowDescriptor> {
  Allow(&'a TAllowDesc),
  Deny {
    desc: &'a TAllowDesc::DenyDesc,
    order: u8,
  },
}

#[derive(Debug, Clone, Eq, PartialEq)]
enum UnaryPermissionDesc<TAllowDesc: AllowDescriptor> {
  Granted(TAllowDesc),
  FlagDenied(TAllowDesc::DenyDesc),
  FlagIgnored(TAllowDesc::DenyDesc),
  PromptDenied(TAllowDesc::DenyDesc),
}

impl<TAllowDesc: AllowDescriptor> std::cmp::PartialOrd
  for UnaryPermissionDesc<TAllowDesc>
{
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl<TAllowDesc: AllowDescriptor> std::cmp::Ord
  for UnaryPermissionDesc<TAllowDesc>
{
  fn cmp(&self, other: &Self) -> Ordering {
    match self.allow_or_deny_desc() {
      AllowOrDenyDescRef::Allow(self_desc) => {
        match other.allow_or_deny_desc() {
          AllowOrDenyDescRef::Allow(other_desc) => {
            self_desc.cmp_allow(other_desc)
          }
          AllowOrDenyDescRef::Deny {
            desc: other_desc, ..
          } => match self_desc.cmp_deny(other_desc) {
            Ordering::Equal => {
              self.kind_precedence().cmp(&other.kind_precedence())
            }
            ord => ord,
          },
        }
      }
      AllowOrDenyDescRef::Deny {
        desc: self_desc,
        order: self_order,
      } => {
        match other.allow_or_deny_desc() {
          AllowOrDenyDescRef::Allow(other_desc) => {
            match other_desc.cmp_deny(self_desc) {
              Ordering::Equal => {
                self.kind_precedence().cmp(&other.kind_precedence())
              }
              // flip because we compared the other to self above
              Ordering::Less => Ordering::Greater,
              Ordering::Greater => Ordering::Less,
            }
          }
          AllowOrDenyDescRef::Deny {
            desc: other_desc,
            order: other_order,
          } => match self_desc.cmp_deny(other_desc) {
            Ordering::Equal => self_order.cmp(&other_order),
            ordering => ordering,
          },
        }
      }
    }
  }
}

impl<TAllowDesc: AllowDescriptor> UnaryPermissionDesc<TAllowDesc> {
  fn allow_or_deny_desc(&self) -> AllowOrDenyDescRef<'_, TAllowDesc> {
    match self {
      UnaryPermissionDesc::Granted(desc) => AllowOrDenyDescRef::Allow(desc),
      UnaryPermissionDesc::FlagDenied(desc) => {
        AllowOrDenyDescRef::Deny { desc, order: 0 }
      }
      UnaryPermissionDesc::PromptDenied(desc) => {
        AllowOrDenyDescRef::Deny { desc, order: 1 }
      }
      UnaryPermissionDesc::FlagIgnored(desc) => {
        AllowOrDenyDescRef::Deny { desc, order: 2 }
      }
    }
  }

  fn kind_precedence(&self) -> u8 {
    match self {
      UnaryPermissionDesc::FlagDenied(_) => 0,
      UnaryPermissionDesc::PromptDenied(_) => 1,
      UnaryPermissionDesc::FlagIgnored(_) => 2,
      UnaryPermissionDesc::Granted(_) => 3,
    }
  }
}

#[derive(Debug, Clone)]
struct UnaryPermissionDescriptors<TAllowDesc: AllowDescriptor> {
  inner: Vec<UnaryPermissionDesc<TAllowDesc>>,
  has_flag_denied: bool,
  has_prompt_denied: bool,
  has_flag_ignored: bool,
  /// denext: bumped by every change to `inner`, so what is derived from the
  /// list (the scopes of race-safe opens) knows when to derive it again.
  /// Not part of equality.
  generation: u64,
}

impl<TAllowDesc: AllowDescriptor> PartialEq
  for UnaryPermissionDescriptors<TAllowDesc>
{
  fn eq(&self, other: &Self) -> bool {
    self.inner == other.inner
      && self.has_flag_denied == other.has_flag_denied
      && self.has_prompt_denied == other.has_prompt_denied
      && self.has_flag_ignored == other.has_flag_ignored
  }
}

impl<TAllowDesc: AllowDescriptor> Eq
  for UnaryPermissionDescriptors<TAllowDesc>
{
}

impl<TAllowDesc: AllowDescriptor> Default
  for UnaryPermissionDescriptors<TAllowDesc>
{
  fn default() -> Self {
    Self {
      inner: Default::default(),
      has_flag_denied: false,
      has_prompt_denied: false,
      has_flag_ignored: false,
      generation: 0,
    }
  }
}

impl<TAllowDesc: AllowDescriptor> UnaryPermissionDescriptors<TAllowDesc> {
  pub fn with_capacity(capacity: usize) -> Self {
    Self {
      inner: Vec::with_capacity(capacity),
      ..Default::default()
    }
  }

  pub fn iter(&self) -> impl Iterator<Item = &UnaryPermissionDesc<TAllowDesc>> {
    self.inner.iter()
  }

  pub fn has_any_denied_or_ignored(&self) -> bool {
    self.has_flag_denied || self.has_prompt_denied || self.has_flag_ignored
  }

  pub fn has_prompt_denied(&self) -> bool {
    self.has_prompt_denied
  }

  pub fn insert(&mut self, item: UnaryPermissionDesc<TAllowDesc>) {
    match &item {
      UnaryPermissionDesc::Granted(_) => {}
      UnaryPermissionDesc::FlagDenied(_) => {
        self.has_flag_denied = true;
      }
      UnaryPermissionDesc::FlagIgnored(_) => {
        self.has_flag_ignored = true;
      }
      UnaryPermissionDesc::PromptDenied(_) => {
        self.has_prompt_denied = true;
      }
    }
    if let Err(insert_index) = self.inner.binary_search(&item) {
      self.inner.insert(insert_index, item);
      self.generation += 1;
    }
  }

  pub fn revoke_granted(&mut self, desc: &TAllowDesc::QueryDesc<'_>) {
    self.generation += 1;
    self.inner.retain(|v| match v {
      UnaryPermissionDesc::Granted(v) => !desc.revokes(v),
      UnaryPermissionDesc::FlagDenied(_)
      | UnaryPermissionDesc::FlagIgnored(_)
      | UnaryPermissionDesc::PromptDenied(_) => true,
    })
  }

  pub fn revoke_all_granted(&mut self) {
    self.generation += 1;
    self.inner.retain(|v| match v {
      UnaryPermissionDesc::Granted(_) => false,
      UnaryPermissionDesc::FlagDenied(_)
      | UnaryPermissionDesc::FlagIgnored(_)
      | UnaryPermissionDesc::PromptDenied(_) => true,
    })
  }
}

#[derive(Debug, Eq, PartialEq)]
pub struct UnaryPermission<TAllowDesc: AllowDescriptor> {
  granted_global: bool,
  flag_denied_global: bool,
  flag_ignored_global: bool,
  prompt_denied_global: bool,
  descriptors: UnaryPermissionDescriptors<TAllowDesc>,
  prompt: bool,
}

impl<TAllowDesc: AllowDescriptor> Default for UnaryPermission<TAllowDesc> {
  fn default() -> Self {
    UnaryPermission {
      granted_global: Default::default(),
      flag_denied_global: Default::default(),
      flag_ignored_global: Default::default(),
      prompt_denied_global: Default::default(),
      descriptors: Default::default(),
      prompt: Default::default(),
    }
  }
}

impl<TAllowDesc: AllowDescriptor> Clone for UnaryPermission<TAllowDesc> {
  fn clone(&self) -> Self {
    Self {
      granted_global: self.granted_global,
      flag_denied_global: self.flag_denied_global,
      flag_ignored_global: self.flag_ignored_global,
      prompt_denied_global: self.prompt_denied_global,
      descriptors: self.descriptors.clone(),
      prompt: self.prompt,
    }
  }
}

impl<
  TAllowDesc: AllowDescriptor<DenyDesc = TDenyDesc>,
  TDenyDesc: DenyDescriptor,
> UnaryPermission<TAllowDesc>
{
  pub fn allow_all() -> Self {
    Self {
      granted_global: true,
      ..Default::default()
    }
  }

  /// denext: what tells one state of this permission's scopes from
  /// another (see [`PermissionsContainer::open_scope`]).
  #[cfg(unix)]
  fn scope_stamp(&self) -> ScopeStamp {
    ScopeStamp {
      flags: [
        self.granted_global,
        self.flag_denied_global,
        self.flag_ignored_global,
        self.prompt_denied_global,
      ],
      generation: self.descriptors.generation,
    }
  }

  /// denext: the allow roots (`None`: everywhere) and the denies of this
  /// permission as paths, each scope in its spelling and, where that
  /// differs, its resolved location.
  fn scope_paths(&self) -> (Option<Vec<PathBuf>>, Vec<PathBuf>)
  where
    TAllowDesc: AsRef<PathDescriptor>,
    TAllowDesc::DenyDesc: AsRef<PathDescriptor>,
  {
    fn push(out: &mut Vec<PathBuf>, desc: &PathDescriptor) {
      out.push(desc.path.clone());
      if let Some(resolved) = &desc.resolved {
        out.push(resolved.path.clone());
      }
    }
    let mut roots = Vec::new();
    let mut denies = Vec::new();
    for desc in self.descriptors.iter() {
      match desc {
        UnaryPermissionDesc::Granted(d) => push(&mut roots, d.as_ref()),
        UnaryPermissionDesc::FlagDenied(d)
        | UnaryPermissionDesc::FlagIgnored(d) => push(&mut denies, d.as_ref()),
        // A prompt denial refuses that path and the paths above it, never
        // the ones beneath (`stronger_than_deny`, as `query` matches it), so
        // it is no deny of a subtree here: an access beneath it the grant
        // allows must open. (Node's `cp` asks for the folders above a
        // `--allow-read=.` grant and records the refusals; every later open
        // in the granted folder was refused.) The path and its ancestors
        // are refused by the permission check before anything is opened.
        UnaryPermissionDesc::PromptDenied(_) => {}
      }
    }
    // As `query_desc` decides: a scope that names the path wins; only a
    // path no scope names falls to the global ignore / deny (and a global
    // prompt denial covers no path at all). So the granted roots stay open
    // under `"ignore": true` or `--deny-read` with no list (they made the
    // scope allow nothing: `"read": { "allow": [...], "ignore": true }` in
    // deno.json couldn't open its own allow list), and the unscoped grant
    // reaches everywhere only with neither.
    let roots = if self.granted_global
      && !self.flag_denied_global
      && !self.flag_ignored_global
    {
      None
    } else {
      Some(roots)
    };
    (roots, denies)
  }

  pub fn is_allow_all(&self) -> bool {
    self.granted_global
      && !self.flag_denied_global
      && !self.prompt_denied_global
      && !self.flag_ignored_global
      && !self.descriptors.has_any_denied_or_ignored()
      && !has_broker()
  }

  /// Returns true if no flag-set or prompt-set state has been recorded for
  /// this permission, i.e. it is effectively unused.
  ///
  /// When this returns true the runtime can safely route a direction-aware
  /// net check (`check_net_connect`/`check_net_listen`) to the corresponding
  /// directional permission without missing any configured allow/deny rules.
  pub fn is_empty(&self) -> bool {
    !self.granted_global
      && !self.flag_denied_global
      && !self.flag_ignored_global
      && !self.prompt_denied_global
      && self.descriptors.inner.is_empty()
  }

  pub fn check_all_api(
    &mut self,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      TAllowDesc::QueryDesc::flag_name(),
      ()
    );
    self.check_desc(None, false, api_name)
  }

  fn check_desc(
    &mut self,
    desc: Option<&TAllowDesc::QueryDesc<'_>>,
    assert_non_partial: bool,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    let (result, prompted, is_allow_all) = self
      .query_desc(desc, AllowPartial::from(!assert_non_partial))
      .check(
        TAllowDesc::QueryDesc::flag_name(),
        api_name,
        || desc.map(|d| d.display_name().to_string()),
        || desc.map(|d| format_display_name(d.display_name()).into_owned()),
        self.prompt,
      );
    if prompted {
      if result.is_ok() {
        if is_allow_all {
          self.insert_granted(None);
        } else {
          self.insert_granted(desc);
        }
      } else {
        self.insert_prompt_denied(desc.map(|d| d.as_deny()));
      }
    }
    result
  }

  fn query_desc(
    &self,
    desc: Option<&TAllowDesc::QueryDesc<'_>>,
    allow_partial: AllowPartial,
  ) -> PermissionState {
    if let Some(state) =
      self.query_allowed_desc_for_exact_match(desc, allow_partial)
    {
      state
    } else if self.flag_ignored_global {
      PermissionState::Ignored
    } else if matches!(allow_partial, AllowPartial::TreatAsDenied)
      && self.is_partial_flag_denied(desc)
    {
      PermissionState::DeniedPartial
    } else if self.flag_denied_global
      || desc.is_none()
        && (self.prompt_denied_global || self.descriptors.has_prompt_denied())
    {
      PermissionState::Denied
    } else if self.granted_global {
      self.query_allowed_desc(desc, allow_partial)
    } else {
      PermissionState::Prompt
    }
  }

  fn query_allowed_desc_for_exact_match(
    &self,
    desc: Option<&TAllowDesc::QueryDesc<'_>>,
    allow_partial: AllowPartial,
  ) -> Option<PermissionState> {
    let desc = desc?;
    for item in self.descriptors.iter() {
      match item {
        UnaryPermissionDesc::Granted(v) => {
          if desc.matches_allow(v) {
            return Some(self.query_allowed_desc(Some(desc), allow_partial));
          }
        }
        UnaryPermissionDesc::FlagDenied(v) => {
          if desc.matches_deny(v) {
            return Some(PermissionState::Denied);
          }
        }
        UnaryPermissionDesc::FlagIgnored(v) => {
          if desc.matches_deny(v) {
            return Some(PermissionState::Ignored);
          }
        }
        UnaryPermissionDesc::PromptDenied(v) => {
          if desc.stronger_than_deny(v) {
            return Some(PermissionState::Denied);
          }
        }
      }
    }
    None
  }

  fn query_allowed_desc(
    &self,
    desc: Option<&TAllowDesc::QueryDesc<'_>>,
    allow_partial: AllowPartial,
  ) -> PermissionState {
    match allow_partial {
      AllowPartial::TreatAsGranted => PermissionState::Granted,
      AllowPartial::TreatAsDenied => {
        if self.is_partial_flag_denied(desc) {
          PermissionState::DeniedPartial
        } else {
          PermissionState::Granted
        }
      }
      AllowPartial::TreatAsPartialGranted => {
        if self.is_partial_flag_denied(desc) {
          PermissionState::GrantedPartial
        } else {
          PermissionState::Granted
        }
      }
    }
  }

  fn request_desc(
    &mut self,
    desc: Option<&TAllowDesc::QueryDesc<'_>>,
  ) -> PermissionState {
    let state = self.query_desc(desc, AllowPartial::TreatAsPartialGranted);
    if state == PermissionState::Granted {
      self.insert_granted(desc);
      return state;
    }
    if state != PermissionState::Prompt {
      return state;
    }
    if !self.prompt {
      return PermissionState::Denied;
    }
    let maybe_formatted_display_name =
      desc.map(|d| format_display_name(d.display_name()));
    let message = StringBuilder::<String>::build(|builder| {
      builder
        .append(pretty_permission_name(TAllowDesc::QueryDesc::flag_name()));
      builder.append(" access");
      if let Some(display_name) = &maybe_formatted_display_name {
        builder.append(" to ");
        builder.append(display_name)
      }
    })
    .unwrap();
    match permission_prompt(
      &message,
      TAllowDesc::QueryDesc::flag_name(),
      Some("Deno.permissions.request()"),
      true,
    ) {
      PromptResponse::Allow => {
        self.insert_granted(desc);
        PermissionState::Granted
      }
      PromptResponse::Deny => {
        self.insert_prompt_denied(desc.map(|d| d.as_deny()));
        PermissionState::Denied
      }
      PromptResponse::AllowAll => {
        self.insert_granted(None);
        PermissionState::Granted
      }
    }
  }

  fn revoke_desc(
    &mut self,
    desc: Option<&TAllowDesc::QueryDesc<'_>>,
  ) -> PermissionState {
    match desc {
      Some(desc) => {
        self.descriptors.revoke_granted(desc);
      }
      None => {
        self.granted_global = false;
        // Revoke global is a special case where the entire granted list is
        // cleared. It's inconsistent with the granular case where only
        // descriptors stronger than the revoked one are purged.
        self.descriptors.revoke_all_granted();
      }
    }
    self.query_desc(desc, AllowPartial::TreatAsPartialGranted)
  }

  fn is_partial_flag_denied(
    &self,
    query: Option<&TAllowDesc::QueryDesc<'_>>,
  ) -> bool {
    match query {
      None => {
        self.descriptors.has_flag_denied || self.descriptors.has_flag_ignored
      }
      Some(query) => self.descriptors.iter().any(|desc| match desc {
        UnaryPermissionDesc::FlagIgnored(v)
        | UnaryPermissionDesc::FlagDenied(v) => query.overlaps_deny(v),
        UnaryPermissionDesc::Granted(_)
        | UnaryPermissionDesc::PromptDenied(_) => false,
      }),
    }
  }

  fn insert_granted(
    &mut self,
    query: Option<&TAllowDesc::QueryDesc<'_>>,
  ) -> bool {
    let desc = match query.map(|q| q.as_allow()) {
      Some(Some(allow_desc)) => Some(allow_desc),
      Some(None) => {
        // the user was prompted for this descriptor in order to not
        // expose anything about the system to the program, but the
        // descriptor wasn't valid so no permission was raised
        return false;
      }
      None => None,
    };
    Self::list_insert(
      desc.map(UnaryPermissionDesc::Granted),
      &mut self.granted_global,
      &mut self.descriptors,
    );
    true
  }

  fn insert_prompt_denied(&mut self, desc: Option<TDenyDesc>) {
    Self::list_insert(
      desc.map(UnaryPermissionDesc::PromptDenied),
      &mut self.prompt_denied_global,
      &mut self.descriptors,
    );
  }

  fn list_insert(
    desc: Option<UnaryPermissionDesc<TAllowDesc>>,
    list_global: &mut bool,
    descriptors: &mut UnaryPermissionDescriptors<TAllowDesc>,
  ) {
    match desc {
      Some(desc) => {
        descriptors.insert(desc);
      }
      None => *list_global = true,
    }
  }

  fn create_child_permissions<E>(
    &mut self,
    flag: ChildUnaryPermissionArg,
    parse: impl Fn(&str) -> Result<Option<TAllowDesc>, E>,
  ) -> Result<UnaryPermission<TAllowDesc>, ChildPermissionError>
  where
    ChildPermissionError: From<E>,
  {
    let mut perms = Self::default();

    match flag {
      ChildUnaryPermissionArg::Inherit => {
        perms.clone_from(self);
      }
      ChildUnaryPermissionArg::Granted => {
        if self.check_all_api(None).is_err() {
          return Err(ChildPermissionError::Escalation);
        }
        perms.granted_global = true;
      }
      ChildUnaryPermissionArg::NotGranted => {}
      ChildUnaryPermissionArg::GrantedList(granted_list) => {
        for result in granted_list.iter().filter_map(|i| parse(i).transpose()) {
          let desc = result?;
          if TAllowDesc::QueryDesc::from_allow(&desc)
            .check_in_permission(self, None)
            .is_err()
          {
            return Err(ChildPermissionError::Escalation);
          }
          perms.descriptors.insert(UnaryPermissionDesc::Granted(desc));
        }
      }
    }
    perms.flag_denied_global = self.flag_denied_global;
    perms.prompt_denied_global = self.prompt_denied_global;
    perms.prompt = self.prompt;
    perms.flag_ignored_global = self.flag_ignored_global;
    for item in self.descriptors.iter() {
      match item {
        UnaryPermissionDesc::Granted(_) => {
          // ignore
        }
        UnaryPermissionDesc::FlagDenied(_)
        | UnaryPermissionDesc::FlagIgnored(_)
        | UnaryPermissionDesc::PromptDenied(_) => {
          perms.descriptors.insert(item.clone());
        }
      }
    }

    Ok(perms)
  }
}

#[derive(Clone, Debug)]
pub struct PathQueryDescriptor<'a> {
  path: Cow<'a, Path>,
  /// Case-folded on Windows (normalized on macOS) for the file system's
  /// comparison; same as `path` on other platforms. Used by PartialEq,
  /// starts_with, etc.
  cmp_path: PathBuf,
  /// Custom requested display name when differs from resolved.
  requested: Option<String>,
  is_windows_device_path: bool,
}

impl PartialEq for PathQueryDescriptor<'_> {
  fn eq(&self, other: &Self) -> bool {
    self.cmp_path == other.cmp_path
  }
}

impl Eq for PathQueryDescriptor<'_> {}

impl PartialEq<PathDescriptor> for PathQueryDescriptor<'_> {
  fn eq(&self, other: &PathDescriptor) -> bool {
    self.cmp_path == other.cmp_path
  }
}

/// Returns a normalized copy of the path for filesystem-aware comparison.
///
/// - Windows (NTFS): case-folded per character, as NTFS compares names
///   through its `$UpCase` table (ASCII only before DENEXT.md 225, which let
///   `Ärger` and `ärger`, one name on NTFS, compare as two), and a named
///   stream compared as its file: `b::$DATA` and `b:evil` are `b` (every
///   component, so `a:x\b` compares as `a\b`). `comparison_key` applies the
///   rest of the Windows normalization before this; the path handed to the
///   operation is never changed.
/// - macOS (APFS/HFS+): NFKD-normalized and Unicode-case-folded, because
///   APFS resolves Unicode-equivalent and case-differing paths to the same
///   inode (e.g. `ß`/`ss`, `ﬁ`/`fi`, NFC/NFD forms, upper/lower).
/// - Other platforms: returns a clone (case-sensitive, no normalization).
#[inline]
#[cfg(windows)]
fn comparison_path(path: &Path) -> PathBuf {
  use std::path::Component;
  let fold = |s: &str| s.chars().map(windows_fold_char).collect::<String>();
  let mut out = PathBuf::new();
  for component in path.components() {
    match component {
      Component::Normal(name) => {
        let name = name.to_string_lossy();
        let plain = win32_name_without_stream(&name);
        if !plain.is_empty() {
          out.push(fold(plain));
        }
      }
      other => out.push(fold(&other.as_os_str().to_string_lossy())),
    }
  }
  out
}

/// One character as NTFS compares it: the single UTF-16 unit the Windows
/// upcase table maps it to (`RtlUpcaseUnicodeChar`), which is the table
/// `format` writes into a volume's `$UpCase` (so a character outside the BMP
/// stays itself, and a character the table doesn't map, such as `ß`, stays
/// itself too). The table is asked rather than Unicode's simple uppercase
/// mapping, which differs from it: Unicode maps `ı` (U+0131) to `I` and `ſ`
/// (U+017F) to `S`, which NTFS keeps apart, and the two have drifted on other
/// letters over the years, so a fold from Unicode's table widened an allow
/// scope onto a sibling name (`ſettings` under a grant for `settings`) or
/// missed a deny scope. No normalization: NTFS stores names as given, so `é`
/// and `e` + U+0301 are two names (denext, DENEXT.md 225). The ASCII range is
/// folded inline.
#[cfg(windows)]
fn windows_fold_char(c: char) -> char {
  if c.is_ascii() {
    return c.to_ascii_uppercase();
  }
  let Ok(unit) = u16::try_from(c as u32) else {
    return c;
  };
  // SAFETY: `RtlUpcaseUnicodeChar` takes one UTF-16 unit by value and
  // returns one; it has no pointer arguments and no preconditions.
  let upper = unsafe {
    windows_sys::Wdk::System::SystemServices::RtlUpcaseUnicodeChar(unit)
  };
  // A surrogate (never returned for a BMP scalar, but the table is data) is
  // not a scalar value: keep the character.
  char::from_u32(u32::from(upper)).unwrap_or(c)
}

/// A Windows name without a named stream and stream type (`b::$DATA`,
/// `b:evil`, `b:evil:$DATA` are all `b`): everything from the first `:` on
/// is the stream, which NTFS opens on the file named before it. Nothing
/// before the colon (`:evil` alone) names the directory the name sits in.
#[cfg(any(windows, test))]
fn win32_name_without_stream(name: &str) -> &str {
  name.split(':').next().unwrap_or("")
}

/// How many bytes of a Windows name remain once the trailing dots and spaces
/// Win32 removes before the file system sees the name are removed (`a.`,
/// `a `, `a. . .` are `a`; a name of only dots and spaces is nothing).
#[cfg(any(windows, test))]
fn win32_trimmed_name_len(name: &[u8]) -> usize {
  let mut end = name.len();
  while end > 0 && matches!(name[end - 1], b'.' | b' ') {
    end -= 1;
  }
  end
}

#[inline]
#[cfg(target_os = "macos")]
fn comparison_path(path: &Path) -> PathBuf {
  use unicode_normalization::UnicodeNormalization;
  // NFKD handles canonical decomposition (NFC->NFD) and compatibility
  // decomposition (ligatures like fi->fi). Uppercase then lowercase
  // approximates Unicode case folding (maps ss->SS->ss, etc.).
  let s = path.to_string_lossy();
  let normalized: String = s.nfkd().collect();
  PathBuf::from(normalized.to_uppercase().to_lowercase())
}

#[inline]
#[cfg(not(any(windows, target_os = "macos")))]
fn comparison_path(path: &Path) -> PathBuf {
  path.to_path_buf()
}

/// On Windows, strips a `\\?\` verbatim (extended-length) prefix from a path
/// when it can be losslessly represented without it, so that the permission
/// system treats `\\?\C:\foo` and `C:\foo` as the same path. The two forms
/// refer to the same file, so a grant for one must apply to the other (see
/// denoland/deno#18597).
///
/// `dunce::simplified` only strips the prefix when it is actually safe to do
/// so: it leaves verbatim paths that contain `.`/`..` components (taken
/// literally in verbatim mode), reserved device names (e.g. `CON`), or that
/// are too long to be expressed as a regular path, because those forms are
/// *not* equivalent to their stripped counterparts.
#[cfg(windows)]
#[inline]
fn strip_verbatim_prefix(path: Cow<'_, Path>) -> Cow<'_, Path> {
  let simplified = dunce::simplified(path.as_ref());
  if simplified.as_os_str().len() == path.as_os_str().len() {
    path
  } else {
    Cow::Owned(simplified.to_path_buf())
  }
}

#[cfg(not(windows))]
#[inline]
fn strip_verbatim_prefix(path: Cow<'_, Path>) -> Cow<'_, Path> {
  path
}

/// On Windows, a name the file system generated as the 8.3 alias of a long
/// name (`LONGNA~1` for `longname`) opens the same entry as the long name but
/// compares as another string, so a grant or a deny scope written with one
/// spelling didn't match a path written with the other: the no-follow checks
/// (rename, remove, symlink, mkdir, lstat) keep the final name as given, and
/// a flag such as `--deny-write=C:\Users\RUNNER~1\x` was compared as written.
/// This replaces every component that exists with its long name
/// (`GetLongPathNameW`, which also gives each the case it is stored with).
/// A generated alias always holds a `~`, so a path without one is returned
/// as it is, with no system call. The names past the last existing entry are
/// kept as given: an alias is only generated for an entry that exists, so a
/// `~` name that doesn't exist yet (`new~1`, or a deny scope for a path to
/// be created later) is its own name and aliases nothing at that moment; the
/// queries are normalised again at every check, so a scope written as a long
/// name matches whenever the entry comes to exist, and a scope written as a
/// short name for an entry that doesn't exist yet matches that spelling only.
/// Used for the comparison key only (`comparison_key`): the path the
/// operation is handed keeps its names as given (denext, DENEXT.md 225).
#[cfg(windows)]
fn windows_long_path(path: Cow<'_, Path>) -> Cow<'_, Path> {
  if !path.as_os_str().as_encoded_bytes().contains(&b'~') {
    return path;
  }
  match windows_long_path_lookup(&path) {
    Some(long) => Cow::Owned(long),
    None => path,
  }
}

#[cfg(windows)]
fn windows_long_path_lookup(path: &Path) -> Option<PathBuf> {
  use std::os::windows::ffi::OsStrExt;
  use std::os::windows::ffi::OsStringExt;

  use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;

  let mut tail = Vec::new();
  let mut current = path.to_path_buf();
  let mut buf = vec![0u16; 1024];
  loop {
    let wide: Vec<u16> = current
      .as_os_str()
      .encode_wide()
      .chain(std::iter::once(0))
      .collect();
    // SAFETY: `wide` is NUL-terminated and `buf` is a writable buffer of
    // `buf.len()` UTF-16 units; the call writes at most that many.
    let mut len = unsafe {
      GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
    };
    if len as usize > buf.len() {
      buf.resize(len as usize, 0);
      // SAFETY: as above, with the buffer the call asked for.
      len = unsafe {
        GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
      };
    }
    if len == 0 || len as usize > buf.len() {
      // Not there (or not readable): keep this name as given and look at
      // its parent. At the root nothing resolved.
      tail.push(current.file_name()?.to_owned());
      current = current.parent()?.to_path_buf();
      continue;
    }
    let mut long =
      PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize]));
    for name in tail.into_iter().rev() {
      long.push(name);
    }
    return Some(long);
  }
}

/// The comparison form of a path (`cmp_path`). Only the key: the path
/// itself, which the operation is handed, stays as `normalize_path` left it
/// (replacing names in the operation's path broke every read inside a
/// compiled binary whose own path holds an 8.3 alias: its virtual file
/// system is keyed on the executable's path as spelled). On Windows, for a
/// non-verbatim path, the names as the file system will see them (denext,
/// DENEXT.md 225):
/// - a named stream is cut off every name (`b:evil`, `b::$DATA` are `b`,
///   and `a:x\b` is `a\b`): NTFS opens a stream on the file named before
///   the colon, so a write to `b::$DATA` is a write to `b`;
/// - the trailing dots and spaces of every name are removed, as Win32
///   removes them before the file system sees the name (`base\a.` and
///   `base\a ` open `base\a`; `normalize_path` removes them too, but only
///   from a path that also needs another normalization, so `base\a.\b` and
///   a deny scope written that way were compared as written and matched
///   nothing; a name of only dots and spaces is dropped);
/// - every existing name is replaced by its long name (`windows_long_path`,
///   so an 8.3 alias compares as the name it opens);
/// - then `comparison_path`'s case fold.
///
/// A verbatim path (`\\?\`, which `strip_verbatim_prefix` keeps when a name
/// ends in a dot or a space or holds a `:`, since without the prefix it would
/// name another entry) is folded only: Win32 hands it to the file system
/// unchanged, so it names the literal entry, and its prefix keeps it from
/// matching a scope written without one.
#[cfg(windows)]
fn comparison_key(path: &Path) -> PathBuf {
  use std::path::Component;
  if matches!(
    path.components().next(),
    Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim()
  ) {
    return comparison_path(path);
  }
  let plain = windows_strip_streams(Cow::Borrowed(path));
  let plain = windows_trim_names(plain);
  let plain = windows_long_path(plain);
  comparison_path(&plain)
}

#[cfg(not(windows))]
#[inline]
fn comparison_key(path: &Path) -> PathBuf {
  comparison_path(path)
}

/// Every name of the path cut at its first `:` (see [`comparison_key`]); a
/// name that is only a stream (`base\:evil`, a stream of the directory) is
/// dropped. The path itself when no name holds a colon.
#[cfg(windows)]
fn windows_strip_streams(path: Cow<'_, Path>) -> Cow<'_, Path> {
  use std::path::Component;
  let has_colon = |name: &OsStr| name.as_encoded_bytes().contains(&b':');
  if !path
    .components()
    .any(|c| matches!(c, Component::Normal(name) if has_colon(name)))
  {
    return path;
  }
  let mut out = PathBuf::new();
  for component in path.components() {
    match component {
      Component::Normal(name) if has_colon(name) => {
        let bytes = name.as_encoded_bytes();
        let colon = bytes.iter().position(|b| *b == b':').unwrap_or(0);
        if colon > 0 {
          // SAFETY: a prefix of a valid encoded `OsStr` cut before an ASCII
          // byte.
          out.push(unsafe {
            OsStr::from_encoded_bytes_unchecked(&bytes[..colon])
          });
        }
      }
      other => out.push(other.as_os_str()),
    }
  }
  Cow::Owned(out)
}

/// Every name of the path without its trailing dots and spaces (see
/// [`comparison_key`]); the path itself when no name has any.
#[cfg(windows)]
fn windows_trim_names(path: Cow<'_, Path>) -> Cow<'_, Path> {
  use std::path::Component;
  fn trimmed(name: &OsStr) -> Option<&OsStr> {
    let bytes = name.as_encoded_bytes();
    let end = win32_trimmed_name_len(bytes);
    // SAFETY: a prefix of a valid encoded `OsStr` cut before ASCII bytes.
    (end != bytes.len())
      .then(|| unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[..end]) })
  }
  if !path
    .components()
    .any(|c| matches!(c, Component::Normal(name) if trimmed(name).is_some()))
  {
    return path;
  }
  let mut out = PathBuf::new();
  for component in path.components() {
    match component {
      Component::Normal(name) => match trimmed(name) {
        Some(cut) if cut.is_empty() => {}
        Some(cut) => out.push(cut),
        None => out.push(name),
      },
      other => out.push(other.as_os_str()),
    }
  }
  Cow::Owned(out)
}

/// A relative path made absolute against `cwd`, as Win32 does it. On
/// Windows a path with a drive and no root (`x:meta`, `D:dir\\f`) is
/// relative to that drive's own current directory, not to `cwd`, and
/// `Path::join` returned it unchanged: the permission layer then compared a
/// path that isn't absolute, so `x:meta`, which the OS opens as `meta` on
/// the drive `X:`, missed a deny scope on that drive. On the drive of `cwd`
/// it is joined to `cwd`; on another drive it is resolved the way the file
/// system call will resolve it (`GetFullPathNameW`, lexical, with that
/// drive's current directory). Every other relative path, and every path
/// elsewhere, is `cwd.join(path)` (denext, DENEXT.md 225).
#[cfg(windows)]
fn join_cwd(cwd: &Path, path: &Path) -> PathBuf {
  use std::path::Component;
  use std::path::Prefix;
  let mut components = path.components();
  let drive = match components.next() {
    Some(Component::Prefix(prefix)) if !path.has_root() => {
      match prefix.kind() {
        Prefix::Disk(drive) => drive,
        _ => return cwd.join(path),
      }
    }
    _ => return cwd.join(path),
  };
  let cwd_drive = match cwd.components().next() {
    Some(Component::Prefix(prefix)) => match prefix.kind() {
      Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d),
      _ => None,
    },
    _ => None,
  };
  if cwd_drive.is_some_and(|d| d.eq_ignore_ascii_case(&drive)) {
    return cwd.join(components.as_path());
  }
  windows_full_path_name(path).unwrap_or_else(|| cwd.join(path))
}

#[cfg(not(windows))]
#[inline]
fn join_cwd(cwd: &Path, path: &Path) -> PathBuf {
  cwd.join(path)
}

/// `GetFullPathNameW`: the absolute form the file system calls give a path
/// (lexical; nothing is opened). `None` on failure.
#[cfg(windows)]
fn windows_full_path_name(path: &Path) -> Option<PathBuf> {
  use std::os::windows::ffi::OsStrExt;
  use std::os::windows::ffi::OsStringExt;

  use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;

  let wide: Vec<u16> = path
    .as_os_str()
    .encode_wide()
    .chain(std::iter::once(0))
    .collect();
  let mut buf = vec![0u16; 1024];
  loop {
    // SAFETY: `wide` is NUL-terminated and `buf` is a writable buffer of
    // `buf.len()` UTF-16 units; the call writes at most that many, and the
    // file-part pointer may be null.
    let len = unsafe {
      GetFullPathNameW(
        wide.as_ptr(),
        buf.len() as u32,
        buf.as_mut_ptr(),
        std::ptr::null_mut(),
      )
    } as usize;
    if len == 0 {
      return None;
    }
    if len < buf.len() {
      return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])));
    }
    // Too small: `len` is the size needed, terminator included.
    buf.resize(len, 0);
  }
}

impl<'a> PathQueryDescriptor<'a> {
  pub fn new(
    sys: &impl sys_traits::EnvCurrentDir,
    path: Cow<'a, Path>,
  ) -> Result<Self, PathResolveError> {
    let path_bytes = path.as_os_str().as_encoded_bytes();
    if path_bytes.is_empty() {
      return Err(PathResolveError::EmptyPath);
    }
    let path = strip_verbatim_prefix(path);
    let path_bytes = path.as_os_str().as_encoded_bytes();
    let is_windows_device_path = cfg!(windows)
      && path_bytes.starts_with(br"\\.\")
      && !path_bytes.contains(&b':');
    let (path, requested) = if is_windows_device_path {
      // On Windows, normalize_path doesn't work with device-prefix-style
      // paths. We pass these through.
      (path, None)
    } else if path.is_absolute() {
      (normalize_path(path), None)
    } else {
      let cwd = sys
        .env_current_dir()
        .map_err(PathResolveError::CwdResolve)?;
      (
        normalize_path(Cow::Owned(join_cwd(&cwd, path.as_ref()))),
        Some(path.to_string_lossy().into_owned()),
      )
    };
    let cmp_path = comparison_key(&path);
    Ok(Self {
      path,
      cmp_path,
      requested,
      is_windows_device_path,
    })
  }

  pub fn new_known_absolute(path: Cow<'a, Path>) -> Self {
    let path = strip_verbatim_prefix(path);
    let path_bytes = path.as_os_str().as_encoded_bytes();
    let is_windows_device_path = cfg!(windows)
      && path_bytes.starts_with(br"\\.\")
      && !path_bytes.contains(&b':');
    let path = if is_windows_device_path {
      // On Windows, normalize_path doesn't work with device-prefix-style
      // paths. We pass these through.
      path
    } else {
      normalize_path(path)
    };
    let cmp_path = comparison_key(&path);
    Self {
      path,
      cmp_path,
      requested: None,
      is_windows_device_path,
    }
  }

  pub fn with_requested(self, requested: String) -> Self {
    Self {
      requested: Some(requested),
      ..self
    }
  }

  pub fn starts_with(&self, base: &PathDescriptor) -> bool {
    self.cmp_path.starts_with(&base.cmp_path)
  }

  pub fn display_name(&self) -> Cow<'_, str> {
    match &self.requested {
      Some(requested) => Cow::Borrowed(requested.as_str()),
      None => self.path.to_string_lossy(),
    }
  }

  pub fn as_descriptor(&self) -> PathDescriptor {
    PathDescriptor {
      path: self.path.to_path_buf(),
      cmp_path: self.cmp_path.clone(),
      requested: self.requested.clone(),
      is_windows_device_path: self.is_windows_device_path,
      resolved: None,
    }
  }

  pub fn into_descriptor(self) -> PathDescriptor {
    PathDescriptor {
      path: self.path.into_owned(),
      cmp_path: self.cmp_path,
      requested: self.requested,
      is_windows_device_path: self.is_windows_device_path,
      resolved: None,
    }
  }

  pub fn into_ffi(self) -> FfiQueryDescriptor<'a> {
    FfiQueryDescriptor(self)
  }

  pub fn into_read(self) -> ReadQueryDescriptor<'a> {
    ReadQueryDescriptor(self)
  }

  pub fn into_write(self) -> WriteQueryDescriptor<'a> {
    WriteQueryDescriptor(self)
  }
}

#[derive(Clone, Debug)]
pub struct ReadQueryDescriptor<'a>(pub PathQueryDescriptor<'a>);

impl QueryDescriptor for ReadQueryDescriptor<'_> {
  type AllowDesc = ReadDescriptor;
  type DenyDesc = ReadDescriptor;

  fn flag_name() -> &'static str {
    "read"
  }

  fn display_name(&self) -> Cow<'_, str> {
    self.0.display_name()
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    allow.0.as_query_descriptor().into_read()
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    Some(self.0.as_descriptor().into_read())
  }

  fn as_deny(&self) -> Self::DenyDesc {
    self.0.as_descriptor().into_read()
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), true, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    other.0.covers_for_allow(&self.0)
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    other.0.covers_for_deny(&self.0)
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self.matches_allow(other)
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    other.0.lies_within(&self.0)
  }

  fn overlaps_deny(&self, other: &Self::DenyDesc) -> bool {
    self.stronger_than_deny(other)
  }
}

#[derive(Clone, Debug)]
pub struct PathDescriptor {
  path: PathBuf,
  /// Case-folded on Windows (normalized on macOS) for the file system's
  /// comparison; same as `path` on other platforms. Used by PartialEq, Hash,
  /// starts_with, cmp_*.
  cmp_path: PathBuf,
  /// Custom requested display name when differs from resolved.
  requested: Option<String>,
  is_windows_device_path: bool,
  /// denext: where a scope leads once its symlinks are resolved, when that
  /// differs from `path` (see [`ResolvedScope`]). Set only on the
  /// `--allow-read` / `--allow-write` scopes the runtime parses from options
  /// and on a worker's scopes, and on the `--deny-read` / `--deny-write` /
  /// `--ignore-read` / `--deny-ffi` scopes; never compared by `PartialEq` /
  /// `Hash`.
  resolved: Option<Box<ResolvedScope>>,
}

/// denext: the resolved location of a scope. An access is checked on
/// the path it names and again on the path the kernel reaches (its symlinks
/// resolved), so a scope that is itself reached through a symlink (macOS's
/// `/tmp` -> `/private/tmp`, a temp directory under `/var` -> `/private/var`,
/// a Windows junction, a project folder behind a link) must also cover its
/// resolved location, or every access under it would be refused. A deny or
/// ignore scope records its resolved location too, so an access that names
/// that location (or reaches it through some other link) is refused as well
/// (`SpecialFilePathQueryDescriptor::resolve_deny_scope`). Resolved once,
/// when the scope is parsed: a link swapped after that is not followed again
/// (see the TOCTOU note on `PermissionsContainer::check_resolved_path`).
#[derive(Clone, Debug)]
pub struct ResolvedScope {
  path: PathBuf,
  cmp_path: PathBuf,
}

impl PartialEq for PathDescriptor {
  fn eq(&self, other: &Self) -> bool {
    self.cmp_path == other.cmp_path
  }
}

impl Eq for PathDescriptor {}

impl Hash for PathDescriptor {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.cmp_path.hash(state);
  }
}

impl PathDescriptor {
  pub fn new(
    sys: &impl sys_traits::EnvCurrentDir,
    path: Cow<'_, Path>,
  ) -> Result<Self, PathResolveError> {
    PathQueryDescriptor::new(sys, path).map(|p| p.into_descriptor())
  }

  pub fn new_known_cwd(path: Cow<'_, Path>, cwd: &Path) -> Self {
    let path = strip_verbatim_prefix(path);
    let path_bytes = path.as_os_str().as_encoded_bytes();
    let is_windows_device_path = cfg!(windows)
      && path_bytes.starts_with(br"\\.\")
      && !path_bytes.contains(&b':');
    let (path, display) = if is_windows_device_path {
      // On Windows, normalize_path doesn't work with device-prefix-style
      // paths. We pass these through.
      (path, None)
    } else if path.is_absolute() {
      (normalize_path(path), None)
    } else {
      (
        normalize_path(Cow::Owned(join_cwd(cwd, path.as_ref()))),
        Some(path.to_string_lossy().into_owned()),
      )
    };
    let cmp_path = comparison_key(&path);
    Self {
      path: path.into_owned(),
      cmp_path,
      requested: display,
      is_windows_device_path,
      resolved: None,
    }
  }

  pub fn new_known_absolute(path: Cow<'_, Path>) -> Self {
    PathQueryDescriptor::new_known_absolute(path).into_descriptor()
  }

  pub fn starts_with(&self, base: &PathQueryDescriptor) -> bool {
    self.cmp_path.starts_with(&base.cmp_path)
  }

  /// denext: whether `query` lies within this allow scope as written or
  /// within the scope's resolved location ([`ResolvedScope`]).
  fn covers_for_allow(&self, query: &PathQueryDescriptor) -> bool {
    query.cmp_path.starts_with(&self.cmp_path)
      || self
        .resolved
        .as_ref()
        .is_some_and(|resolved| query.cmp_path.starts_with(&resolved.cmp_path))
  }

  /// denext: whether `query` lies within this deny (or ignore) scope as
  /// written or within the scope's resolved location ([`ResolvedScope`]).
  fn covers_for_deny(&self, query: &PathQueryDescriptor) -> bool {
    self.covers_for_allow(query)
  }

  /// denext: whether this deny (or ignore) scope, as written or at its
  /// resolved location ([`ResolvedScope`]), lies within `base`: a recursive
  /// operation on `base` would reach it.
  fn lies_within(&self, base: &PathQueryDescriptor) -> bool {
    self.cmp_path.starts_with(&base.cmp_path)
      || self
        .resolved
        .as_ref()
        .is_some_and(|resolved| resolved.cmp_path.starts_with(&base.cmp_path))
  }

  /// denext: records where this allow scope leads once its symlinks are
  /// resolved (see [`ResolvedScope`]); nothing when that is the scope itself.
  pub fn with_resolved(mut self, resolved: Option<PathBuf>) -> Self {
    self.resolved = resolved.and_then(|path| {
      let query = PathQueryDescriptor::new_known_absolute(Cow::Owned(path));
      (query.cmp_path != self.cmp_path).then(|| {
        Box::new(ResolvedScope {
          path: query.path.into_owned(),
          cmp_path: query.cmp_path,
        })
      })
    });
    self
  }

  /// denext: the scope's resolved location as a query, when it has one.
  fn resolved_query(&self) -> Option<PathQueryDescriptor<'static>> {
    self.resolved.as_ref().map(|resolved| PathQueryDescriptor {
      path: Cow::Owned(resolved.path.clone()),
      cmp_path: resolved.cmp_path.clone(),
      requested: None,
      is_windows_device_path: false,
    })
  }

  pub fn display_name(&self) -> Cow<'_, str> {
    match &self.requested {
      Some(requested) => Cow::Borrowed(requested.as_str()),
      None => self.path.to_string_lossy(),
    }
  }

  pub fn as_query_descriptor(&self) -> PathQueryDescriptor<'static> {
    PathQueryDescriptor {
      path: Cow::Owned(self.path.clone()),
      cmp_path: self.cmp_path.clone(),
      requested: self.requested.clone(),
      is_windows_device_path: self.is_windows_device_path,
    }
  }

  pub fn into_ffi(self) -> FfiDescriptor {
    FfiDescriptor(self)
  }

  pub fn into_read(self) -> ReadDescriptor {
    ReadDescriptor(self)
  }

  pub fn into_write(self) -> WriteDescriptor {
    WriteDescriptor(self)
  }

  pub fn into_path_buf(self) -> PathBuf {
    self.path
  }

  fn cmp_allow_allow(&self, other: &PathDescriptor) -> Ordering {
    if self.cmp_path == other.cmp_path {
      Ordering::Equal
    } else if other.cmp_path.starts_with(&self.cmp_path) {
      Ordering::Greater
    } else if self.cmp_path.starts_with(&other.cmp_path) {
      Ordering::Less
    } else {
      self.cmp_path.cmp(&other.cmp_path)
    }
  }

  fn cmp_allow_deny(&self, other: &PathDescriptor) -> Ordering {
    if other.cmp_path.starts_with(&self.cmp_path) {
      Ordering::Greater
    } else if self.cmp_path.starts_with(&other.cmp_path) {
      Ordering::Less
    } else {
      Ordering::Greater
    }
  }

  fn cmp_deny_deny(&self, other: &PathDescriptor) -> Ordering {
    self.cmp_allow_allow(other)
  }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub struct ReadDescriptor(pub PathDescriptor);

impl AsRef<PathDescriptor> for ReadDescriptor {
  fn as_ref(&self) -> &PathDescriptor {
    &self.0
  }
}

impl AsRef<PathDescriptor> for WriteDescriptor {
  fn as_ref(&self) -> &PathDescriptor {
    &self.0
  }
}

/// denext: see [`UnaryPermission::scope_stamp`].
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScopeStamp {
  flags: [bool; 4],
  generation: u64,
}

/// denext: the scopes of race-safe opens, derived from the read and write
/// permissions and kept until those change (a scope holds its roots open).
#[cfg(unix)]
#[derive(Default)]
struct OpenScopeCache {
  stamp: Option<(ScopeStamp, ScopeStamp)>,
  read: Option<Arc<checked_open::OpenScope>>,
  write: Option<Arc<checked_open::OpenScope>>,
  read_write: Option<Arc<checked_open::OpenScope>>,
}

#[cfg(unix)]
impl std::fmt::Debug for OpenScopeCache {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("OpenScopeCache")
      .field("stamp", &self.stamp)
      .finish_non_exhaustive()
  }
}

impl AllowDescriptor for ReadDescriptor {
  type QueryDesc<'a> = ReadQueryDescriptor<'a>;
  type DenyDesc = ReadDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.0.cmp_allow_allow(&other.0)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    self.0.cmp_allow_deny(&other.0)
  }
}

impl DenyDescriptor for ReadDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    self.0.cmp_deny_deny(&other.0)
  }
}

#[derive(Clone, Debug)]
pub struct WriteQueryDescriptor<'a>(pub PathQueryDescriptor<'a>);

impl QueryDescriptor for WriteQueryDescriptor<'_> {
  type AllowDesc = WriteDescriptor;
  type DenyDesc = WriteDescriptor;

  fn flag_name() -> &'static str {
    "write"
  }

  fn display_name(&self) -> Cow<'_, str> {
    self.0.display_name()
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    WriteQueryDescriptor(allow.0.as_query_descriptor())
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    Some(WriteDescriptor(self.0.as_descriptor()))
  }

  fn as_deny(&self) -> Self::DenyDesc {
    WriteDescriptor(self.0.as_descriptor())
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), true, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    other.0.covers_for_allow(&self.0)
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    other.0.covers_for_deny(&self.0)
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self.matches_allow(other)
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    other.0.lies_within(&self.0)
  }

  fn overlaps_deny(&self, other: &Self::DenyDesc) -> bool {
    self.stronger_than_deny(other)
  }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub struct WriteDescriptor(pub PathDescriptor);

impl AllowDescriptor for WriteDescriptor {
  type QueryDesc<'a> = WriteQueryDescriptor<'a>;
  type DenyDesc = WriteDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.0.cmp_allow_allow(&other.0)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    self.0.cmp_allow_deny(&other.0)
  }
}

impl DenyDescriptor for WriteDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    self.0.cmp_deny_deny(&other.0)
  }
}

#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub enum SubdomainWildcards {
  Enabled,
  #[default]
  Disabled,
}

/// Normalize IPv4-mapped IPv6 addresses (e.g. `::ffff:127.0.0.1`) to
/// their IPv4 equivalent so that permission checks treat them identically
/// to the bare IPv4 form.
fn normalize_ip(ip: IpAddr) -> IpAddr {
  match ip {
    IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
      Some(v4) => IpAddr::V4(v4),
      None => IpAddr::V6(v6),
    },
    ip => ip,
  }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub enum Host {
  Fqdn(FQDN),
  FqdnWithSubdomainWildcard(FQDN),
  Ip(IpAddr),
  Vsock(u32),
  IpSubnet(IpNet),
  UnixSocket(PathBuf),
  /// denext (DENEXT.md item 619): `unix:$DENO_DESKTOP_IPC`, a packaged
  /// desktop app's whole local IPC namespace (see [`desktop_ipc`]).
  UnixSocketNamespace(desktop_ipc::DesktopIpcNamespace),
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
#[class(uri)]
pub enum HostParseError {
  #[error("invalid IPv6 address: '{0}'")]
  InvalidIpv6(String),
  #[error("invalid host: '{0}'")]
  InvalidHost(String),
  #[error("invalid empty host: '{0}'")]
  InvalidEmptyHost(String),
  #[error("invalid host '{host}': {error}")]
  Fqdn {
    #[source]
    error: fqdn::Error,
    host: String,
  },
}

/// `--allow-net=unix:<path>` rules.
///
/// A leading `/` is an absolute POSIX path on every host, including
/// `deno compile --target=<unix>` from Windows (`Path::is_absolute()` on
/// Windows requires a drive letter, so `/var/run/docker.sock` would be
/// rejected). Otherwise fall back to host semantics so Windows named pipes
/// (`\\.\pipe\foo`) remain expressible as a scoped rule.
///
/// Host-side paths follow `PathQueryDescriptor`: `\\?\` verbatim prefixes
/// are stripped when lossless, and `\\.\` device paths are passed through
/// without `normalize_path` (that helper does not preserve the device
/// prefix). On Windows a leading `\` without a drive (`unix:\foo`) is not
/// absolute — use a drive letter, `\\.\pipe\name`, or a POSIX `/path`.
fn parse_unix_socket_allow_path(
  hostname: &str,
  rest: &str,
) -> Result<PathBuf, NetDescriptorParseError> {
  if rest.is_empty() {
    return Err(NetDescriptorParseError::InvalidUnixSocket(
      hostname.to_string(),
    ));
  }
  if rest.starts_with('/') {
    return Ok(normalize_posix_unix_socket_path(rest));
  }
  let path = strip_verbatim_prefix(Cow::Owned(PathBuf::from(rest)));
  let path_bytes = path.as_os_str().as_encoded_bytes();
  let is_windows_device_path = cfg!(windows)
    && path_bytes.starts_with(br"\\.\")
    && !path_bytes.contains(&b':');
  if is_windows_device_path {
    return Ok(path.into_owned());
  }
  if path.is_absolute() {
    return Ok(normalize_path(path).into_owned());
  }
  #[cfg(windows)]
  if rest.starts_with('\\') {
    return Err(NetDescriptorParseError::InvalidUnixSocketWindowsSlash(
      hostname.to_string(),
    ));
  }
  Err(NetDescriptorParseError::InvalidUnixSocket(
    hostname.to_string(),
  ))
}

/// denext (DENEXT.md item 619): `hostname`, a `unix:` value that starts
/// with `$DENO_DESKTOP_IPC`, as the namespace `namespace` (what the desktop
/// runtime registered): refused when it is anything but the whole entry
/// `unix:$DENO_DESKTOP_IPC`, or when no namespace was registered (not a
/// packaged desktop app with an identifier).
fn parse_desktop_ipc_entry(
  hostname: &str,
  namespace: Option<&desktop_ipc::DesktopIpcNamespace>,
) -> Result<NetDescriptor, NetDescriptorParseError> {
  match namespace {
    Some(ns) if hostname == desktop_ipc::DESKTOP_IPC_NET_ENTRY => {
      Ok(NetDescriptor(Host::UnixSocketNamespace(ns.clone()), None))
    }
    _ => Err(NetDescriptorParseError::DesktopIpcToken(
      hostname.to_string(),
    )),
  }
}

fn normalize_posix_unix_socket_path(path: &str) -> PathBuf {
  debug_assert!(path.starts_with('/'));
  let mut out: Vec<&str> = Vec::new();
  for part in path.split('/') {
    match part {
      "" | "." => {}
      ".." => {
        let _ = out.pop();
      }
      p => out.push(p),
    }
  }
  if out.is_empty() {
    PathBuf::from("/")
  } else {
    PathBuf::from(format!("/{}", out.join("/")))
  }
}

/// Strip IPv6 zone index from an address string if present.
/// (e.g., fe80::1%eth0 or fe80::1%18)
fn strip_ipv6_zone_index(addr: &str) -> &str {
  if let Some(idx) = addr.find('%') {
    &addr[..idx]
  } else {
    addr
  }
}

impl Host {
  fn parse_for_query(s: &str) -> Result<Self, HostParseError> {
    Self::parse_inner(s, SubdomainWildcards::Disabled)
  }

  #[cfg(test)]
  fn parse_for_list(s: &str) -> Result<Self, HostParseError> {
    Self::parse_inner(s, SubdomainWildcards::Enabled)
  }

  fn parse_inner(
    s: &str,
    subdomain_wildcards: SubdomainWildcards,
  ) -> Result<Self, HostParseError> {
    if s.starts_with('[') && s.ends_with(']') {
      let ip_str = &s[1..s.len() - 1];
      let ip = strip_ipv6_zone_index(ip_str)
        .parse::<Ipv6Addr>()
        .map_err(|_| HostParseError::InvalidIpv6(s.to_string()))?;
      return Ok(Host::Ip(normalize_ip(IpAddr::V6(ip))));
    }
    let (without_trailing_dot, has_trailing_dot) =
      s.strip_suffix('.').map_or((s, false), |s| (s, true));

    let ip_result =
      strip_ipv6_zone_index(without_trailing_dot).parse::<IpAddr>();

    if let Ok(ip) = ip_result {
      if has_trailing_dot {
        return Err(HostParseError::InvalidHost(
          without_trailing_dot.to_string(),
        ));
      }
      Ok(Host::Ip(normalize_ip(ip)))
    } else if let Ok(ip_subnet) = s.parse::<IpNet>() {
      Ok(Host::IpSubnet(ip_subnet))
    } else {
      let lower = if s.chars().all(|c| c.is_ascii_lowercase()) {
        Cow::Borrowed(s)
      } else {
        Cow::Owned(s.to_ascii_lowercase())
      };
      let mut host_or_suffix = lower.as_ref();
      let mut has_subdomain_wildcard = false;
      if matches!(subdomain_wildcards, SubdomainWildcards::Enabled)
        && let Some(suffix) = lower.strip_prefix("*.")
      {
        host_or_suffix = suffix;
        has_subdomain_wildcard = true;
      }
      let fqdn = {
        use std::str::FromStr;
        FQDN::from_str(host_or_suffix).map_err(|e| HostParseError::Fqdn {
          error: e,
          host: s.to_string(),
        })?
      };
      if fqdn.is_root() {
        return Err(HostParseError::InvalidEmptyHost(s.to_string()));
      }
      if has_subdomain_wildcard {
        Ok(Host::FqdnWithSubdomainWildcard(fqdn))
      } else {
        Ok(Host::Fqdn(fqdn))
      }
    }
  }

  #[cfg(test)]
  #[track_caller]
  fn must_parse(s: &str) -> Self {
    Self::parse_for_list(s).unwrap()
  }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct NetDescriptor(pub Host, pub Option<u32>);

impl QueryDescriptor for NetDescriptor {
  type AllowDesc = NetDescriptor;
  type DenyDesc = NetDescriptor;

  fn flag_name() -> &'static str {
    "net"
  }

  fn display_name(&self) -> Cow<'_, str> {
    Cow::from(format!("{}", self))
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    allow.clone()
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    Some(self.clone())
  }

  fn as_deny(&self) -> Self::DenyDesc {
    self.clone()
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    if other.1.is_some() && self.1 != other.1 {
      return false;
    }
    match (&other.0, &self.0) {
      (Host::Fqdn(a), Host::Fqdn(b)) => a == b,
      (Host::FqdnWithSubdomainWildcard(a), Host::Fqdn(b)) => {
        b.is_subdomain_of(a)
      }
      (
        Host::FqdnWithSubdomainWildcard(a),
        Host::FqdnWithSubdomainWildcard(b),
      ) => a == b,
      (Host::Ip(a), Host::Ip(b)) => a == b,
      (Host::Vsock(a), Host::Vsock(b)) => a == b,
      // Allow rules must use the exact spelling. macOS volumes may be either
      // case-sensitive or case-insensitive, and folding here would broaden an
      // allow rule on a case-sensitive volume.
      (Host::UnixSocket(a), Host::UnixSocket(b)) => a == b,
      // denext (DENEXT.md item 619): a socket or pipe of the app's IPC
      // namespace, by its exact spelling
      (Host::UnixSocketNamespace(ns), Host::UnixSocket(b)) => ns.covers(b),
      (Host::UnixSocketNamespace(a), Host::UnixSocketNamespace(b)) => a == b,
      (Host::IpSubnet(a), Host::Ip(b)) => a.contains(b),
      _ => false,
    }
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    if other.1.is_some() && self.1 != other.1 {
      return false;
    }
    match (&other.0, &self.0) {
      // Deny rules conservatively fold socket paths on platforms whose usual
      // filesystems are case-insensitive, preventing a case-variant spelling
      // from bypassing the rule.
      // The same key as every path scope (`comparison_key`): on Windows an
      // 8.3 alias reads as its long name and the fold is NTFS's, so a socket
      // path spelled with an alias of a denied one is denied too (denext,
      // DENEXT.md 225).
      (Host::UnixSocket(a), Host::UnixSocket(b)) => {
        comparison_key(a) == comparison_key(b)
      }
      // denext (DENEXT.md item 619): a denied namespace holds for every
      // spelling of its sockets and pipes
      (Host::UnixSocketNamespace(ns), Host::UnixSocket(b)) => {
        ns.covers_for_deny(b, comparison_key)
      }
      _ => self.matches_allow(other),
    }
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self.matches_allow(other)
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    self.matches_deny(other)
  }

  fn overlaps_deny(&self, _other: &Self::DenyDesc) -> bool {
    false
  }
}

impl NetDescriptor {
  /// The unspecified address (`0.0.0.0`, `::`, the IPv4-mapped
  /// `::ffff:0.0.0.0`) names this host: a connection to it reaches the
  /// loopback address of its family. A connect-direction deny rule for
  /// loopback therefore holds for it too; this is the descriptor such a rule
  /// is also held against (`Permissions::check_connect_unspecified_deny`).
  /// Only connections: a listener on the unspecified address is not one on
  /// loopback alone, and allow rules are not widened.
  fn unspecified_as_loopback(&self) -> Option<NetDescriptor> {
    let Host::Ip(ip) = &self.0 else {
      return None;
    };
    let ip = normalize_ip(*ip);
    if !ip.is_unspecified() {
      return None;
    }
    let loopback = match ip {
      IpAddr::V4(_) => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
      IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
    };
    Some(NetDescriptor(Host::Ip(loopback), self.1))
  }
}

impl AllowDescriptor for NetDescriptor {
  type QueryDesc<'a> = NetDescriptor;
  type DenyDesc = NetDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    match (self.1.is_some(), other.1.is_some()) {
      (true, false) => Ordering::Less,
      (false, true) => Ordering::Greater,
      (true, true) | (false, false) => match self.0.cmp(&other.0) {
        Ordering::Equal => self.1.cmp(&other.1),
        ordering => ordering,
      },
    }
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    match self.cmp_allow(other) {
      Ordering::Equal => Ordering::Greater,
      ordering => ordering,
    }
  }
}

impl DenyDescriptor for NetDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    self.cmp_allow(other)
  }
}

impl NetDescriptor {
  pub fn into_import(self) -> ImportDescriptor {
    ImportDescriptor(self)
  }

  pub fn into_connect(self) -> NetConnectDescriptor {
    NetConnectDescriptor(self)
  }

  pub fn into_listen(self) -> NetListenDescriptor {
    NetListenDescriptor(self)
  }
}

/// Direction-specific net descriptor for outbound connections.
/// Used by `--allow-net-connect` / `--deny-net-connect`.
#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct NetConnectDescriptor(pub NetDescriptor);

impl QueryDescriptor for NetConnectDescriptor {
  type AllowDesc = NetConnectDescriptor;
  type DenyDesc = NetConnectDescriptor;

  fn flag_name() -> &'static str {
    "net-connect"
  }

  fn display_name(&self) -> Cow<'_, str> {
    self.0.display_name()
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    Self(NetDescriptor::from_allow(&allow.0))
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    self.0.as_allow().map(NetConnectDescriptor)
  }

  fn as_deny(&self) -> Self::DenyDesc {
    Self(self.0.as_deny())
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    self.0.matches_allow(&other.0)
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.matches_deny(&other.0)
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self.0.revokes(&other.0)
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.stronger_than_deny(&other.0)
  }

  fn overlaps_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.overlaps_deny(&other.0)
  }
}

impl AllowDescriptor for NetConnectDescriptor {
  type QueryDesc<'a> = NetConnectDescriptor;
  type DenyDesc = NetConnectDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.0.cmp_allow(&other.0)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    AllowDescriptor::cmp_deny(&self.0, &other.0)
  }
}

impl DenyDescriptor for NetConnectDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    DenyDescriptor::cmp_deny(&self.0, &other.0)
  }
}

impl NetConnectDescriptor {
  pub fn parse_for_list(s: &str) -> Result<Self, NetDescriptorParseError> {
    Ok(NetConnectDescriptor(NetDescriptor::parse_for_list(s)?))
  }
}

impl fmt::Display for NetConnectDescriptor {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    fmt::Display::fmt(&self.0, f)
  }
}

/// Direction-specific net descriptor for inbound listeners.
/// Used by `--allow-net-listen` / `--deny-net-listen`.
#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct NetListenDescriptor(pub NetDescriptor);

impl QueryDescriptor for NetListenDescriptor {
  type AllowDesc = NetListenDescriptor;
  type DenyDesc = NetListenDescriptor;

  fn flag_name() -> &'static str {
    "net-listen"
  }

  fn display_name(&self) -> Cow<'_, str> {
    self.0.display_name()
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    Self(NetDescriptor::from_allow(&allow.0))
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    self.0.as_allow().map(NetListenDescriptor)
  }

  fn as_deny(&self) -> Self::DenyDesc {
    Self(self.0.as_deny())
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    self.0.matches_allow(&other.0)
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.matches_deny(&other.0)
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self.0.revokes(&other.0)
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.stronger_than_deny(&other.0)
  }

  fn overlaps_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.overlaps_deny(&other.0)
  }
}

impl AllowDescriptor for NetListenDescriptor {
  type QueryDesc<'a> = NetListenDescriptor;
  type DenyDesc = NetListenDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.0.cmp_allow(&other.0)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    AllowDescriptor::cmp_deny(&self.0, &other.0)
  }
}

impl DenyDescriptor for NetListenDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    DenyDescriptor::cmp_deny(&self.0, &other.0)
  }
}

impl NetListenDescriptor {
  pub fn parse_for_list(s: &str) -> Result<Self, NetDescriptorParseError> {
    Ok(NetListenDescriptor(NetDescriptor::parse_for_list(s)?))
  }
}

impl fmt::Display for NetListenDescriptor {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    fmt::Display::fmt(&self.0, f)
  }
}

#[derive(Debug, thiserror::Error)]
pub enum NetDescriptorParseError {
  #[error("invalid value '{0}': URLs are not supported, only domains and IPs")]
  Url(String),
  #[error("invalid IPv6 address in '{hostname}': '{ip}'")]
  InvalidIpv6 { hostname: String, ip: String },
  #[error("invalid port in '{hostname}': '{port}'")]
  InvalidPort { hostname: String, port: String },
  #[error("invalid host: '{0}'")]
  InvalidHost(String),
  #[error("invalid empty port in '{0}'")]
  EmptyPort(String),
  #[error("ipv6 addresses must be enclosed in square brackets: '{0}'")]
  Ipv6MissingSquareBrackets(String),
  #[error("{0}")]
  Host(#[from] HostParseError),
  #[error("invalid vsock: '{0}'")]
  InvalidVsock(String),
  #[error("invalid unix socket: '{0}' (path must be absolute and non-empty)")]
  InvalidUnixSocket(String),
  #[error(
    "invalid unix socket: '{0}' (on Windows a leading '\\' is not an absolute path; use a drive letter, \\\\.\\pipe\\name, or a POSIX /path)"
  )]
  InvalidUnixSocketWindowsSlash(String),
  /// denext (DENEXT.md item 619).
  #[error(
    "invalid unix socket: '{0}' ({reason})",
    reason = desktop_ipc_token_reason(.0)
  )]
  DesktopIpcToken(String),
}

/// Why `entry`, a `unix:` value with the desktop IPC token, was refused.
fn desktop_ipc_token_reason(entry: &str) -> &'static str {
  if entry == desktop_ipc::DESKTOP_IPC_NET_ENTRY {
    "unix:$DENO_DESKTOP_IPC names the local IPC namespace of a packaged desktop app; only a `deno desktop` app built with an app identifier (denext: desktop.app.identifier) can grant it"
  } else {
    "$DENO_DESKTOP_IPC stands alone after unix: (unix:$DENO_DESKTOP_IPC grants the whole namespace); it takes no path or suffix"
  }
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum NetDescriptorFromUrlParseError {
  #[class(type)]
  #[error("Missing host in url: '{0}'")]
  MissingHost(Url),
  #[class(inherit)]
  #[error("{0}")]
  Host(#[from] HostParseError),
}

impl NetDescriptor {
  pub fn parse_for_query(
    hostname: &str,
  ) -> Result<Self, NetDescriptorParseError> {
    Self::parse_inner(hostname, SubdomainWildcards::Disabled)
  }

  pub fn parse_for_list(
    hostname: &str,
  ) -> Result<Self, NetDescriptorParseError> {
    Self::parse_inner(hostname, SubdomainWildcards::Enabled)
  }

  fn parse_inner(
    hostname: &str,
    subdomain_wildcards: SubdomainWildcards,
  ) -> Result<Self, NetDescriptorParseError> {
    #[cfg(unix)]
    if let Some(vsock) = hostname.strip_prefix("vsock:") {
      let mut split = vsock.split(':');
      let Some(cid) = split.next().and_then(|c| {
        if c == "-1" {
          Some(u32::MAX)
        } else {
          c.parse().ok()
        }
      }) else {
        return Err(NetDescriptorParseError::InvalidVsock(hostname.into()));
      };
      let Some(port) = split.next().and_then(|p| p.parse().ok()) else {
        return Err(NetDescriptorParseError::InvalidVsock(hostname.into()));
      };
      return Ok(NetDescriptor(Host::Vsock(cid), Some(port)));
    }

    if let Some(rest) = hostname.strip_prefix("unix:") {
      if rest.starts_with(desktop_ipc::DESKTOP_IPC_TOKEN) {
        return parse_desktop_ipc_entry(
          hostname,
          desktop_ipc::registered_desktop_ipc_namespace(),
        );
      }
      let path = parse_unix_socket_allow_path(hostname, rest)?;
      return Ok(NetDescriptor(Host::UnixSocket(path), None));
    }

    if hostname.starts_with("http://") || hostname.starts_with("https://") {
      return Err(NetDescriptorParseError::Url(hostname.to_string()));
    }

    if let Ok(socket) = hostname.parse::<SocketAddr>() {
      return Ok(NetDescriptor(
        Host::Ip(normalize_ip(socket.ip())),
        Some(socket.port().into()),
      ));
    }

    // If this is a IPv6 address enclosed in square brackets, parse it as such.
    if hostname.starts_with('[') {
      if let Some((ip, after)) = hostname.split_once(']') {
        let ip_str = &ip[1..];
        let ip =
          strip_ipv6_zone_index(ip_str)
            .parse::<Ipv6Addr>()
            .map_err(|_| NetDescriptorParseError::InvalidIpv6 {
              hostname: hostname.to_string(),
              ip: ip_str.to_string(),
            })?;
        let port = if let Some(port) = after.strip_prefix(':') {
          let port = port.parse::<u16>().map_err(|_| {
            NetDescriptorParseError::InvalidPort {
              hostname: hostname.to_string(),
              port: port.to_string(),
            }
          })?;
          Some(port)
        } else if after.is_empty() {
          None
        } else {
          return Err(NetDescriptorParseError::InvalidHost(
            hostname.to_string(),
          ));
        };
        return Ok(NetDescriptor(
          Host::Ip(normalize_ip(IpAddr::V6(ip))),
          port.map(Into::into),
        ));
      } else {
        return Err(NetDescriptorParseError::InvalidHost(hostname.to_string()));
      }
    }

    // Otherwise it is an IPv4 address or a FQDN with an optional port.
    let (host, port) = match hostname.split_once(':') {
      Some((_, "")) => {
        return Err(NetDescriptorParseError::EmptyPort(hostname.to_string()));
      }
      Some((host, port)) => (host, port),
      None => (hostname, ""),
    };
    let host = Host::parse_inner(host, subdomain_wildcards)?;

    let port = if port.is_empty() {
      None
    } else {
      let port = port.parse::<u16>().map_err(|_| {
        // If the user forgot to enclose an IPv6 address in square brackets, we
        // should give them a hint. There are always at least two colons in an
        // IPv6 address, so this heuristic finds likely a bare IPv6 address.
        if port.contains(':') {
          NetDescriptorParseError::Ipv6MissingSquareBrackets(
            hostname.to_string(),
          )
        } else {
          NetDescriptorParseError::InvalidPort {
            hostname: hostname.to_string(),
            port: port.to_string(),
          }
        }
      })?;
      Some(port)
    };

    Ok(NetDescriptor(host, port.map(Into::into)))
  }

  pub fn from_url(url: &Url) -> Result<Self, NetDescriptorFromUrlParseError> {
    let host = url.host_str().ok_or_else(|| {
      NetDescriptorFromUrlParseError::MissingHost(url.clone())
    })?;
    let host = Host::parse_for_query(host)?;
    let port = url.port_or_known_default();
    Ok(NetDescriptor(host, port.map(Into::into)))
  }

  pub fn from_vsock(
    cid: u32,
    port: u32,
  ) -> Result<Self, NetDescriptorParseError> {
    Ok(NetDescriptor(Host::Vsock(cid), Some(port)))
  }
}

impl fmt::Display for NetDescriptor {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match &self.0 {
      Host::Fqdn(fqdn) => write!(f, "{fqdn}"),
      Host::FqdnWithSubdomainWildcard(fqdn) => write!(f, "*.{fqdn}"),
      Host::IpSubnet(ip_subnet) => write!(f, "{ip_subnet}"),
      Host::Ip(IpAddr::V4(ip)) => write!(f, "{ip}"),
      Host::Ip(IpAddr::V6(ip)) => write!(f, "[{ip}]"),
      Host::Vsock(cid) => write!(f, "vsock:{cid}"),
      Host::UnixSocket(path) => write!(f, "unix:{}", path.display()),
      Host::UnixSocketNamespace(_) => {
        f.write_str(desktop_ipc::DESKTOP_IPC_NET_ENTRY)
      }
    }?;
    if let Some(port) = self.1 {
      write!(f, ":{}", port)?;
    }
    Ok(())
  }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub struct ImportDescriptor(NetDescriptor);

impl QueryDescriptor for ImportDescriptor {
  type AllowDesc = ImportDescriptor;
  type DenyDesc = ImportDescriptor;

  fn flag_name() -> &'static str {
    "import"
  }

  fn display_name(&self) -> Cow<'_, str> {
    self.0.display_name()
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    Self(NetDescriptor::from_allow(&allow.0))
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    self.0.as_allow().map(ImportDescriptor)
  }

  fn as_deny(&self) -> Self::DenyDesc {
    Self(self.0.as_deny())
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    self.0.matches_allow(&other.0)
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.matches_deny(&other.0)
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self.0.revokes(&other.0)
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.stronger_than_deny(&other.0)
  }

  fn overlaps_deny(&self, other: &Self::DenyDesc) -> bool {
    self.0.overlaps_deny(&other.0)
  }
}

impl ImportDescriptor {
  pub fn parse_for_list(
    specifier: &str,
  ) -> Result<Self, NetDescriptorParseError> {
    Ok(ImportDescriptor(NetDescriptor::parse_for_list(specifier)?))
  }

  pub fn from_url(url: &Url) -> Result<Self, NetDescriptorFromUrlParseError> {
    Ok(ImportDescriptor(NetDescriptor::from_url(url)?))
  }
}

impl AllowDescriptor for ImportDescriptor {
  type QueryDesc<'a> = ImportDescriptor;
  type DenyDesc = ImportDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.0.cmp_allow(&other.0)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    AllowDescriptor::cmp_deny(&self.0, &other.0)
  }
}

impl DenyDescriptor for ImportDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    DenyDescriptor::cmp_deny(&self.0, &other.0)
  }
}

#[derive(Debug, thiserror::Error)]
#[error("Empty env not allowed")]
pub struct EnvDescriptorParseError;

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub enum EnvDescriptor {
  Name(EnvVarName),
  PrefixPattern(EnvVarName),
}

fn cmp_env_descriptor(a: &EnvDescriptor, b: &EnvDescriptor) -> Ordering {
  match a {
    EnvDescriptor::Name(self_name) => match b {
      EnvDescriptor::Name(other_name) => self_name.cmp(other_name),
      EnvDescriptor::PrefixPattern(_) => Ordering::Less,
    },
    EnvDescriptor::PrefixPattern(self_pattern) => match b {
      EnvDescriptor::Name(_) => Ordering::Greater,
      // for patterns, prefer more specific items first
      EnvDescriptor::PrefixPattern(other_pattern) => {
        other_pattern.cmp(self_pattern)
      }
    },
  }
}

impl EnvDescriptor {
  pub fn new(env: Cow<'_, str>) -> Self {
    if let Some(prefix_pattern) = env.as_ref().strip_suffix('*') {
      Self::PrefixPattern(EnvVarName::new(Cow::Borrowed(prefix_pattern)))
    } else {
      Self::Name(EnvVarName::new(env))
    }
  }
}

impl AllowDescriptor for EnvDescriptor {
  type QueryDesc<'a> = EnvQueryDescriptor<'a>;
  type DenyDesc = EnvDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    cmp_env_descriptor(self, other)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    match cmp_env_descriptor(self, other) {
      Ordering::Equal => Ordering::Greater,
      ordering => ordering,
    }
  }
}

impl DenyDescriptor for EnvDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    cmp_env_descriptor(self, other)
  }
}

#[derive(Clone, Debug)]
enum EnvQueryDescriptorInner<'a> {
  Name(EnvVarNameRef<'a>),
  PrefixPattern(EnvVarNameRef<'a>),
}

#[derive(Clone, Debug)]
pub struct EnvQueryDescriptor<'a>(EnvQueryDescriptorInner<'a>);

impl<'a> EnvQueryDescriptor<'a> {
  pub fn new(env: Cow<'a, str>) -> Self {
    Self(EnvQueryDescriptorInner::Name(EnvVarNameRef::new(env)))
  }
}

impl QueryDescriptor for EnvQueryDescriptor<'_> {
  type AllowDesc = EnvDescriptor;
  type DenyDesc = EnvDescriptor;

  fn flag_name() -> &'static str {
    "env"
  }

  fn display_name(&self) -> Cow<'_, str> {
    Cow::from(match &self.0 {
      EnvQueryDescriptorInner::Name(env_var_name) => env_var_name.as_ref(),
      EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
        env_var_name.as_ref()
      }
    })
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    match allow {
      Self::AllowDesc::Name(s) => {
        Self(EnvQueryDescriptorInner::Name(s.as_env_var_name_ref()))
      }
      Self::AllowDesc::PrefixPattern(s) => Self(
        EnvQueryDescriptorInner::PrefixPattern(s.as_env_var_name_ref()),
      ),
    }
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    Some(match &self.0 {
      EnvQueryDescriptorInner::Name(env_var_name) => {
        Self::AllowDesc::Name(env_var_name.clone().into_owned())
      }
      EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
        Self::AllowDesc::PrefixPattern(env_var_name.clone().into_owned())
      }
    })
  }

  fn as_deny(&self) -> Self::DenyDesc {
    match &self.0 {
      EnvQueryDescriptorInner::Name(env_var_name) => {
        Self::DenyDesc::Name(env_var_name.clone().into_owned())
      }
      EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
        Self::DenyDesc::PrefixPattern(env_var_name.clone().into_owned())
      }
    }
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    match other {
      Self::AllowDesc::Name(n) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => n == env_var_name,
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          env_var_name.as_ref().starts_with(n.as_ref())
        }
      },
      Self::AllowDesc::PrefixPattern(p) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => {
          env_var_name.as_ref().starts_with(p.as_ref())
        }
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          env_var_name.as_ref().starts_with(p.as_ref())
        }
      },
    }
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    match other {
      Self::AllowDesc::Name(n) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => n == env_var_name,
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          env_var_name.as_ref().starts_with(n.as_ref())
        }
      },
      Self::AllowDesc::PrefixPattern(p) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => {
          env_var_name.as_ref().starts_with(p.as_ref())
        }
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          p == env_var_name
        }
      },
    }
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    match other {
      Self::AllowDesc::Name(n) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => n == env_var_name,
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          env_var_name.as_ref().starts_with(n.as_ref())
        }
      },
      Self::AllowDesc::PrefixPattern(p) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => {
          env_var_name.as_ref().starts_with(p.as_ref())
        }
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          p == env_var_name
        }
      },
    }
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    match other {
      Self::AllowDesc::Name(n) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => n == env_var_name,
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          env_var_name.as_ref().starts_with(n.as_ref())
        }
      },
      Self::AllowDesc::PrefixPattern(p) => match &self.0 {
        EnvQueryDescriptorInner::Name(env_var_name) => {
          env_var_name.as_ref().starts_with(p.as_ref())
        }
        EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
          p == env_var_name
        }
      },
    }
  }

  fn overlaps_deny(&self, _other: &Self::DenyDesc) -> bool {
    false
  }
}

impl AsRef<str> for EnvQueryDescriptor<'_> {
  fn as_ref(&self) -> &str {
    match &self.0 {
      EnvQueryDescriptorInner::Name(env_var_name) => env_var_name.as_ref(),
      EnvQueryDescriptorInner::PrefixPattern(env_var_name) => {
        env_var_name.as_ref()
      }
    }
  }
}

#[derive(Clone, Debug)]
pub enum RunQueryDescriptor<'a> {
  Path(PathQueryDescriptor<'a>),
  /// This variant won't actually grant permissions because the path of
  /// the executable is unresolved. It's mostly used so that prompts and
  /// everything works the same way as when the command is resolved,
  /// meaning that a script can't tell
  /// if a command is resolved or not based on how long something
  /// takes to ask for permissions.
  Name(String),
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum PathResolveError {
  #[class(inherit)]
  #[error("failed resolving cwd: {0}")]
  CwdResolve(#[source] std::io::Error),
  #[class(inherit)]
  #[error(transparent)]
  Canonicalize(std::io::Error),
  #[class(inherit)]
  #[error(transparent)]
  NotFound(std::io::Error),
  #[class(generic)]
  #[error("Empty path is not allowed")]
  EmptyPath,
}

impl PathResolveError {
  pub fn kind(&self) -> std::io::ErrorKind {
    match self {
      Self::CwdResolve(e) | Self::Canonicalize(e) | Self::NotFound(e) => {
        e.kind()
      }
      Self::EmptyPath => std::io::ErrorKind::InvalidData,
    }
  }

  pub fn into_io_error(self) -> std::io::Error {
    match self {
      Self::CwdResolve(e) | Self::Canonicalize(e) | Self::NotFound(e) => e,
      PathResolveError::EmptyPath => {
        std::io::Error::new(self.kind(), format!("{}", self))
      }
    }
  }
}

impl<'a> RunQueryDescriptor<'a> {
  pub fn parse(
    requested: &'a str,
    sys: &impl which::WhichSys,
  ) -> Result<Self, PathResolveError> {
    if AllowRunDescriptor::is_path(requested) {
      let path = Path::new(requested);
      let resolved = PathQueryDescriptor::new(sys, Cow::Borrowed(path))?;
      Ok(RunQueryDescriptor::Path(resolved))
    } else {
      let cwd = sys
        .env_current_dir()
        .map_err(PathResolveError::CwdResolve)?;
      match which::which_in(sys.clone(), requested, sys.env_var_os("PATH"), cwd)
      {
        Ok(resolved) => {
          // The same key every other path gets (`comparison_key`): a command
          // found through a PATH entry spelled with an 8.3 alias compared as
          // the alias, so it missed an allow or a deny scope written long,
          // and the other way round (denext, DENEXT.md 225).
          let cmp_path = comparison_key(&resolved);
          Ok(RunQueryDescriptor::Path(PathQueryDescriptor {
            path: Cow::Owned(resolved),
            cmp_path,
            requested: Some(requested.to_string()),
            is_windows_device_path: false,
          }))
        }
        Err(_) => Ok(RunQueryDescriptor::Name(requested.to_string())),
      }
    }
  }
}

impl QueryDescriptor for RunQueryDescriptor<'_> {
  type AllowDesc = AllowRunDescriptor;
  type DenyDesc = DenyRunDescriptor;

  fn flag_name() -> &'static str {
    "run"
  }

  fn display_name(&self) -> Cow<'_, str> {
    match self {
      RunQueryDescriptor::Path(path) => path.display_name(),
      RunQueryDescriptor::Name(name) => Cow::Borrowed(name),
    }
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    RunQueryDescriptor::Path(allow.0.as_query_descriptor())
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    match self {
      RunQueryDescriptor::Path(path) => {
        Some(AllowRunDescriptor(path.as_descriptor()))
      }
      RunQueryDescriptor::Name(_) => None,
    }
  }

  fn as_deny(&self) -> Self::DenyDesc {
    match self {
      RunQueryDescriptor::Path(path) => match &path.requested {
        Some(requested) => {
          if requested.contains('/')
            || (cfg!(windows) && requested.contains("\\"))
          {
            DenyRunDescriptor::Path(path.as_descriptor())
          } else {
            DenyRunDescriptor::Name(requested.clone())
          }
        }
        None => DenyRunDescriptor::Path(path.as_descriptor()),
      },
      RunQueryDescriptor::Name(name) => DenyRunDescriptor::Name(name.clone()),
    }
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    match self {
      RunQueryDescriptor::Path(path) => *path == other.0,
      RunQueryDescriptor::Name(_) => false,
    }
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    match other {
      DenyRunDescriptor::Name(deny_desc) => match self {
        RunQueryDescriptor::Path(path) => {
          denies_run_name(deny_desc, &path.path)
        }
        RunQueryDescriptor::Name(query) => query == deny_desc,
      },
      DenyRunDescriptor::Path(deny_desc) => match self {
        RunQueryDescriptor::Path(path) => path.starts_with(deny_desc),
        RunQueryDescriptor::Name(query) => {
          denies_run_name(query, &deny_desc.path)
        }
      },
    }
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    match self {
      RunQueryDescriptor::Path(path) => {
        if *path == other.0 {
          return true;
        }
        match &path.requested {
          Some(requested) if AllowRunDescriptor::is_path(requested) => false,
          None => false, // is path
          Some(requested) => denies_run_name(requested, &other.0.path),
        }
      }
      RunQueryDescriptor::Name(query) => denies_run_name(query, &other.0.path),
    }
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    self.matches_deny(other)
  }

  fn overlaps_deny(&self, _other: &Self::DenyDesc) -> bool {
    false
  }
}

pub enum RunDescriptorArg {
  Name(String),
  Path(PathBuf),
}

pub enum AllowRunDescriptorParseResult {
  /// An error occurred getting the descriptor that should
  /// be surfaced as a warning when launching deno, but should
  /// be ignored when creating a worker.
  Unresolved(Box<which::Error>),
  Descriptor(AllowRunDescriptor),
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum RunDescriptorParseError {
  #[class(generic)]
  #[error("{0}")]
  Which(#[from] which::Error),
  #[class(inherit)]
  #[error("{0}")]
  PathResolve(#[from] PathResolveError),
  #[class(generic)]
  #[error("Empty run query is not allowed")]
  EmptyRunQuery,
}

#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub struct AllowRunDescriptor(pub PathDescriptor);

impl AllowRunDescriptor {
  pub fn parse(
    text: &str,
    cwd: &Path,
    sys: &impl WhichSys,
  ) -> Result<AllowRunDescriptorParseResult, which::Error> {
    let is_path = Self::is_path(text);
    let path = if is_path {
      Cow::Borrowed(Path::new(text))
    } else {
      match which::which_in(
        sys.clone(),
        text,
        sys.env_var_os("PATH"),
        cwd.to_path_buf(),
      ) {
        Ok(path) => Cow::Owned(path),
        Err(err) => match err {
          which::Error::CannotGetCurrentDirAndPathListEmpty => {
            return Err(err);
          }
          which::Error::CannotFindBinaryPath
          | which::Error::CannotCanonicalize => {
            return Ok(AllowRunDescriptorParseResult::Unresolved(Box::new(
              err,
            )));
          }
        },
      }
    };
    let path = PathDescriptor::new_known_cwd(path, cwd);
    Ok(AllowRunDescriptorParseResult::Descriptor(
      AllowRunDescriptor(path),
    ))
  }

  pub fn is_path(text: &str) -> bool {
    if cfg!(windows) {
      text.contains('/') || text.contains('\\') || Path::new(text).is_absolute()
    } else {
      text.contains('/')
    }
  }
}

impl AllowDescriptor for AllowRunDescriptor {
  type QueryDesc<'a> = RunQueryDescriptor<'a>;
  type DenyDesc = DenyRunDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.0.cmp_allow_allow(&other.0)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    match other {
      DenyRunDescriptor::Name(_) => Ordering::Less,
      DenyRunDescriptor::Path(_) => Ordering::Greater,
    }
  }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub enum DenyRunDescriptor {
  /// Warning: You may want to construct with `RunDescriptor::from()` for case
  /// handling.
  Name(String),
  /// Warning: You may want to construct with `RunDescriptor::from()` for case
  /// handling.
  Path(PathDescriptor),
}

impl DenyDescriptor for DenyRunDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    match self {
      DenyRunDescriptor::Name(self_name) => match other {
        DenyRunDescriptor::Name(other_name) => self_name.cmp(other_name),
        DenyRunDescriptor::Path(_) => Ordering::Greater,
      },
      DenyRunDescriptor::Path(self_path) => match other {
        DenyRunDescriptor::Name(_) => Ordering::Less,
        DenyRunDescriptor::Path(other_path) => {
          self_path.cmp_deny_deny(other_path)
        }
      },
    }
  }
}

impl DenyRunDescriptor {
  pub fn parse(text: &str, cwd: &Path) -> Self {
    if text.contains('/') || cfg!(windows) && text.contains('\\') {
      let path =
        PathDescriptor::new_known_cwd(Cow::Borrowed(Path::new(&text)), cwd);
      DenyRunDescriptor::Path(path)
    } else {
      DenyRunDescriptor::Name(text.to_string())
    }
  }
}

fn denies_run_name(name: &str, cmd_path: &Path) -> bool {
  // On Windows the command's own name is read as the file system compares
  // it: an 8.3 alias (`LONGTO~1.EXE`) as its long name, and every letter
  // through NTFS's fold, so `--deny-run=longtool` covers the alias and
  // `Ärger.exe` under `--deny-run=ärger`; elsewhere the ASCII-only case
  // folding stays as it was. Compared character by character, which also
  // keeps a name whose byte length falls inside a character of the stem
  // from panicking (denext, DENEXT.md 225).
  #[cfg(windows)]
  let cmd_path = windows_long_path(Cow::Borrowed(cmd_path));
  let Some(file_stem) = cmd_path.file_stem() else {
    return false;
  };
  let Some(file_stem) = file_stem.to_str() else {
    return false;
  };
  #[cfg(windows)]
  let fold = windows_fold_char;
  #[cfg(not(windows))]
  let fold = |c: char| c.to_ascii_lowercase();
  let mut stem = file_stem.chars();
  for expected in name.chars() {
    match stem.next() {
      Some(c) if fold(c) == fold(expected) => {}
      _ => return false,
    }
  }
  // be broad and consider anything like `deno.something` as matching deny perms
  let suffix = stem.as_str();
  suffix.is_empty() || suffix.starts_with('.')
}

pub struct SpecialFilePathQueryDescriptor<'a> {
  path: Cow<'a, Path>,
  requested: Option<String>,
  canonicalized: bool,
}

impl<'a> SpecialFilePathQueryDescriptor<'a> {
  /// Construct from a `PathQueryDescriptor` without resolving symlinks.
  ///
  /// Used by no-follow access modes (lstat, readlink, readdir, etc.) where
  /// canonicalizing would change semantics by resolving the final path
  /// component. The /proc, /dev, /sys prefix guard in `check_special_file`
  /// still applies — it just uses the un-resolved path.
  pub fn from_path_query_no_canonicalize(
    path: PathQueryDescriptor<'a>,
  ) -> Self {
    let PathQueryDescriptor {
      path, requested, ..
    } = path;
    Self {
      path,
      requested,
      canonicalized: false,
    }
  }

  pub fn parse(
    sys: &(impl sys_traits::FsCanonicalize + sys_traits::FsReadLink),
    path: PathQueryDescriptor<'a>,
  ) -> Result<Self, PathResolveError> {
    let PathQueryDescriptor {
      is_windows_device_path,
      path,
      cmp_path: _,
      requested,
    } = path;
    let needs_canonicalization =
      !is_windows_device_path && !is_linux_special_path(&path);
    if needs_canonicalization {
      let original_path = path;
      let new_path =
        canonicalize_path_maybe_not_exists_following_links(sys, &original_path)
          .map_err(PathResolveError::Canonicalize)?;
      Ok(Self {
        requested: requested
          .or_else(|| Some(original_path.to_string_lossy().into_owned())),
        path: Cow::Owned(new_path),
        canonicalized: true,
      })
    } else {
      Ok(Self {
        path,
        requested,
        canonicalized: false,
      })
    }
  }

  /// For a no-follow access (lstat, unlink, rename, symlink, mkdir, …) the
  /// kernel still follows every component but the last, so a symlinked
  /// directory in the path can point anywhere. Returns the path with its
  /// parent resolved and the final name kept as given, for re-checking deny
  /// rules; `None` when the path is not resolved (device paths, the Linux
  /// `/proc` and `/dev` trees, the root).
  pub fn resolve_parent_for_no_follow(
    sys: &(impl sys_traits::FsCanonicalize + sys_traits::FsReadLink),
    path: &PathQueryDescriptor<'_>,
  ) -> Result<Option<PathBuf>, PathResolveError> {
    if path.is_windows_device_path || is_linux_special_path(&path.path) {
      return Ok(None);
    }
    let (Some(parent), Some(name)) =
      (path.path.parent(), path.path.file_name())
    else {
      return Ok(None);
    };
    let parent =
      canonicalize_path_maybe_not_exists_following_links(sys, parent)
        .map_err(PathResolveError::Canonicalize)?;
    // The final name is kept as given; the comparison of the result reads an
    // 8.3 alias as its long name and a stream as its file (`comparison_key`,
    // DENEXT.md 225). `push_name`: a `x:meta` name is not a drive.
    let mut parent = parent;
    push_name(&mut parent, name);
    Ok(Some(parent))
  }
}

impl SpecialFilePathQueryDescriptor<'_> {
  /// denext: where the allow scope `scope` lies once its symlinks are
  /// resolved, through the same resolution an access gets
  /// ([`canonicalize_path_maybe_not_exists_following_links`]); see
  /// [`ResolvedScope`]. The directories above the scope are resolved (a
  /// scope under macOS's `/tmp` or `/var`, a project behind a link, a
  /// junction on the way). A scope that is itself a symlink names the link,
  /// not its target: its target is granted only when the link is owned by
  /// root (Unix), a system link such as macOS's `/tmp` -> `private/tmp` that
  /// code running as the user cannot have planted or changed; a link the
  /// user owns (`node_modules/x -> /elsewhere`) keeps its target out of the
  /// scope. `None` for a device path, the Linux `/proc` and `/dev` trees
  /// (whose magic links are never resolved for an access either), or a scope
  /// that does not resolve.
  pub fn resolve_allow_scope(
    sys: &(
       impl sys_traits::FsCanonicalize
       + sys_traits::FsReadLink
       + sys_traits::FsMetadata
     ),
    scope: &PathDescriptor,
  ) -> Option<PathBuf> {
    use sys_traits::FsMetadataValue;
    if scope.is_windows_device_path || is_linux_special_path(&scope.path) {
      return None;
    }
    let follow_final = match sys.fs_symlink_metadata(&scope.path) {
      Ok(metadata) if metadata.file_type() == sys_traits::FileType::Symlink => {
        cfg!(unix) && metadata.uid().is_ok_and(|uid| uid == 0)
      }
      _ => true,
    };
    if follow_final {
      return canonicalize_path_maybe_not_exists_following_links(
        sys,
        &scope.path,
      )
      .ok();
    }
    let (Some(parent), Some(name)) =
      (scope.path.parent(), scope.path.file_name())
    else {
      return None;
    };
    let mut resolved =
      canonicalize_path_maybe_not_exists_following_links(sys, parent).ok()?;
    push_name(&mut resolved, name);
    Some(resolved)
  }

  /// denext: where the deny (or ignore) scope `scope` lies once its symlinks
  /// are resolved, through the same resolution an access gets. A deny scope
  /// is otherwise compared only as written, against the path an access
  /// names and the path it resolves to: with `--deny-read=/tmp/secret` on
  /// macOS (`/tmp` -> `/private/tmp`), `/private/tmp/secret/x` matched
  /// neither, and any symlink on the way to a deny scope gave it a second
  /// name that was not denied.
  ///
  /// Unlike an allow scope ([`Self::resolve_allow_scope`]), a deny scope that
  /// is itself a symlink covers its target too, whoever owns the link. For
  /// an allow scope, following a link the user owns would widen the grant
  /// to wherever that link points (a planted link would be an escalation),
  /// so only root-owned system links are followed. For a deny scope the
  /// direction is reversed: covering the target as well only takes access
  /// away, so following the link is the safe reading of a rule that names
  /// it, and refusing only the link's own name would leave its target
  /// reachable under its real name. The link itself stays denied as
  /// written. Resolved once, when the scope is parsed, before any program
  /// code runs, so the program cannot steer it; a link changed afterwards
  /// is not followed again (the TOCTOU note on
  /// `PermissionsContainer::check_resolved_path` applies). `None` for a
  /// device path, the Linux `/proc` and `/dev` trees, or a scope that does
  /// not resolve.
  ///
  /// A deny scope covers names, not files: another hard link to a denied
  /// file (a second directory entry for the same inode, which no path
  /// resolution leads back to the scope) is outside it. Keep what a deny
  /// scope protects off file systems where an allowed directory can hold
  /// such a link, or out of reach of `--allow-write` there.
  pub fn resolve_deny_scope(
    sys: &(impl sys_traits::FsCanonicalize + sys_traits::FsReadLink),
    scope: &PathDescriptor,
  ) -> Option<PathBuf> {
    if scope.is_windows_device_path || is_linux_special_path(&scope.path) {
      return None;
    }
    canonicalize_path_maybe_not_exists_following_links(sys, &scope.path).ok()
  }
}

/// On Linux, /proc and /dev contain magic links that we don't want to resolve.
fn is_linux_special_path(path: &Path) -> bool {
  cfg!(target_os = "linux")
    && (path.starts_with("/proc") || path.starts_with("/dev"))
}

/// The most symlinks followed while resolving one path (Linux's MAXSYMLINKS).
const MAX_SYMLINK_HOPS: usize = 40;

/// `path` with the single name `name` appended. `PathBuf::push` parses its
/// argument as a path, and on Windows a name such as `x:meta` (the stream
/// `meta` of the file `x`) parses as the drive-relative path `x:` + `meta`,
/// which replaced the whole path: a write to `base\other\x:meta` under a
/// scoped grant was resolved to the drive `X:` and failed with "the system
/// cannot find the path specified" (denext, DENEXT.md 225). The name is
/// appended as text after a separator instead.
fn push_name(path: &mut PathBuf, name: &OsStr) {
  #[cfg(windows)]
  {
    let bytes = path.as_os_str().as_encoded_bytes();
    let needs_separator = !bytes.is_empty()
      && !matches!(bytes.last(), Some(b'\\' | b'/'))
      && !(bytes.len() == 2 && bytes[1] == b':');
    let mut text = std::mem::take(path).into_os_string();
    if needs_separator {
      text.push("\\");
    }
    text.push(name);
    *path = PathBuf::from(text);
  }
  #[cfg(not(windows))]
  path.push(name);
}

/// A path whose last name holds a stream (`x:meta`, `x::$DATA`), split into
/// the path of the file (`x`) and the stream suffix (`:meta`); a name that
/// is only a stream (`:evil`, a stream of the folder) splits into the folder
/// and the suffix. `None` when the last name holds no colon.
#[cfg(windows)]
fn windows_split_final_stream(
  path: &Path,
) -> Option<(PathBuf, std::ffi::OsString)> {
  let name = path.file_name()?;
  let bytes = name.as_encoded_bytes();
  let colon = bytes.iter().position(|b| *b == b':')?;
  let parent = path.parent()?;
  // SAFETY: both halves of a valid encoded `OsStr` split at an ASCII byte.
  let (file_name, stream) = unsafe {
    (
      OsStr::from_encoded_bytes_unchecked(&bytes[..colon]),
      OsStr::from_encoded_bytes_unchecked(&bytes[colon..]),
    )
  };
  let mut file = parent.to_path_buf();
  if !file_name.is_empty() {
    push_name(&mut file, file_name);
  }
  Some((file, stream.to_owned()))
}

/// Like `deno_path_util::fs::canonicalize_path_maybe_not_exists`, but a
/// component that does not resolve because it is a symlink to a path that does
/// not exist yet (a dangling symlink) is followed to its target instead of
/// being kept as named. Without this, a write through a dangling symlink is
/// checked against the symlink's own location while the kernel creates the
/// file at the target. The chain is followed at most `MAX_SYMLINK_HOPS` times;
/// a longer chain or a cycle is an error.
fn canonicalize_path_maybe_not_exists_following_links(
  sys: &(impl sys_traits::FsCanonicalize + sys_traits::FsReadLink),
  path: &Path,
) -> std::io::Result<PathBuf> {
  #[cfg(windows)]
  if let Some((file, stream)) = windows_split_final_stream(path) {
    // The file is resolved and the stream suffix put back as text: the
    // canonicalization's own clean-up of a `\\?\` result rebuilds the path
    // name by name with `PathBuf::push`, so an existing `x:meta` came back
    // as the drive `X:` (denext, DENEXT.md 225).
    let resolved =
      canonicalize_path_maybe_not_exists_following_links(sys, &file)?;
    let mut text = resolved.into_os_string();
    text.push(stream);
    return Ok(PathBuf::from(text));
  }
  let mut path = path.to_path_buf();
  let mut hops = 0;
  'resolve: loop {
    let mut names_stack: Vec<std::ffi::OsString> = Vec::new();
    let mut current: &Path = &path;
    loop {
      match sys.fs_canonicalize(current) {
        Ok(mut canonicalized_path) => {
          for name in names_stack.into_iter().rev() {
            push_name(&mut canonicalized_path, &name);
          }
          return Ok(canonicalized_path);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
          // `current` does not resolve. When it is a symlink, its target (or
          // a later link in the chain) is missing: continue from the target.
          if let Ok(target) = sys.fs_read_link(current) {
            hops += 1;
            if hops > MAX_SYMLINK_HOPS {
              return Err(too_many_symlinks_error());
            }
            let mut next = if target.is_absolute() {
              target
            } else {
              match current.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => {
                  parent.join(target)
                }
                _ => target,
              }
            };
            for name in names_stack.into_iter().rev() {
              push_name(&mut next, &name);
            }
            path = next;
            continue 'resolve;
          }
          names_stack.push(match current.file_name() {
            Some(name) => name.to_owned(),
            None => return Err(err),
          });
          current = match current.parent() {
            // A relative path runs out of ancestors at the empty path; resolve
            // the rest against the current directory.
            Some(parent) if parent.as_os_str().is_empty() => Path::new("."),
            Some(parent) => parent,
            None => return Err(err),
          };
        }
        Err(err) => return Err(err),
      }
    }
  }
}

fn too_many_symlinks_error() -> std::io::Error {
  #[cfg(unix)]
  {
    std::io::Error::from_raw_os_error(libc::ELOOP)
  }
  #[cfg(not(unix))]
  {
    std::io::Error::other("too many levels of symbolic links")
  }
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum SysDescriptorParseError {
  #[class(type)]
  #[error("unknown system info kind \"{0}\"")]
  InvalidKind(String),
  #[class(generic)]
  #[error("Empty sys not allowed")]
  Empty, // Error
}

#[derive(Clone, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub struct SysDescriptor(String);

impl SysDescriptor {
  pub fn parse(kind: String) -> Result<Self, SysDescriptorParseError> {
    match kind.as_str() {
      "hostname" | "inspector" | "osRelease" | "osUptime" | "loadavg"
      | "networkInterfaces" | "systemMemoryInfo" | "uid" | "gid" | "cpus"
      | "homedir" | "getegid" | "statfs" | "getPriority" | "setPriority"
      | "userInfo" | "setegid" | "seteuid" | "setgid" | "setuid" | "ca"
      | "umask"
      // denext: reading this process's / any process's /proc entries (see
      // `linux_special_read_sys_kind`).
      | "processInfo" | "processes" => Ok(Self(kind)),

      // the underlying permission check changed to `userInfo` to better match the API,
      // alias this to avoid breaking existing projects with `--allow-sys=username`
      "username" => Ok(Self("userInfo".into())),
      _ => Err(SysDescriptorParseError::InvalidKind(kind)),
    }
  }

  pub fn into_string(self) -> String {
    self.0
  }

  /// denext: `processInfo` and `processes` (Linux `/proc` reads, see
  /// `linux_special_read_sys_kind`) are granted only by a grant that names
  /// them (`--allow-sys=processes`, `sys: ["processes"]`, or a prompt for that
  /// name), or by `--allow-all`; a bare `--allow-sys` doesn't include them,
  /// because other processes' command lines and this process's memory map
  /// are more than the OS information the other names expose.
  pub fn is_named_only(&self) -> bool {
    matches!(self.0.as_str(), "processInfo" | "processes")
  }

  /// The flag that grants a named-only name, as prompts write it.
  fn named_only_flag(&self) -> String {
    format!("sys={}", self.0)
  }

  /// The refusal message for a named-only name.
  fn named_only_hint(&self, access: &str) -> String {
    let name = &self.0;
    if is_standalone() {
      format!(
        "Requires {access}, specify the required permissions during compilation using `deno compile --allow-sys={name}` (a bare --allow-sys does not grant it)"
      )
    } else {
      format!(
        "Requires {access}, run again with the --allow-sys={name} flag (a bare --allow-sys does not grant it)"
      )
    }
  }
}

impl QueryDescriptor for SysDescriptor {
  type AllowDesc = SysDescriptor;
  type DenyDesc = SysDescriptor;

  fn flag_name() -> &'static str {
    "sys"
  }

  fn display_name(&self) -> Cow<'_, str> {
    Cow::from(self.0.to_string())
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    allow.clone()
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    Some(self.clone())
  }

  fn as_deny(&self) -> Self::DenyDesc {
    self.clone()
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    if self.is_named_only() {
      return perm.check_named_only(self, api_name);
    }
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    self == other
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    self == other
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self == other
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    self == other
  }

  fn overlaps_deny(&self, _other: &Self::DenyDesc) -> bool {
    false
  }
}

impl AllowDescriptor for SysDescriptor {
  type QueryDesc<'a> = SysDescriptor;
  type DenyDesc = SysDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.cmp(other)
  }

  fn cmp_deny(&self, _other: &Self::DenyDesc) -> Ordering {
    Ordering::Greater
  }
}

impl DenyDescriptor for SysDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    self.cmp(other)
  }
}

fn midi_kind(sysex: bool) -> MidiDescriptor {
  if sysex {
    MidiDescriptor::Sysex
  } else {
    MidiDescriptor::Devices
  }
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum MidiDescriptorParseError {
  #[class(type)]
  #[error(
    "unknown midi access kind \"{0}\" (expected \"devices\" or \"sysex\")"
  )]
  InvalidKind(String),
}

/// denext: what `--allow-midi` grants (Web MIDI, `ext/midi`). `Devices` is
/// access to MIDI ports (listing, opening, sending and receiving channel,
/// system common and real-time messages); `Sysex` adds system exclusive
/// messages, which can reprogram or reflash a device, so it is asked for
/// separately, as browsers prompt for it separately. A `Sysex` grant covers
/// `Devices`, and a `Devices` denial covers `Sysex`. A bare `--allow-midi` is
/// `--allow-midi=devices` (the CLI layer writes it so), while `--allow-all`
/// and a prompt's "allow all" grant both.
#[derive(Clone, Copy, Eq, PartialEq, Hash, Debug, PartialOrd, Ord)]
pub enum MidiDescriptor {
  Devices,
  Sysex,
}

impl MidiDescriptor {
  pub fn parse(kind: &str) -> Result<Self, MidiDescriptorParseError> {
    match kind {
      "devices" => Ok(Self::Devices),
      "sysex" => Ok(Self::Sysex),
      _ => Err(MidiDescriptorParseError::InvalidKind(kind.to_string())),
    }
  }

  pub fn as_str(&self) -> &'static str {
    match self {
      Self::Devices => "devices",
      Self::Sysex => "sysex",
    }
  }
}

impl QueryDescriptor for MidiDescriptor {
  type AllowDesc = MidiDescriptor;
  type DenyDesc = MidiDescriptor;

  fn flag_name() -> &'static str {
    "midi"
  }

  fn display_name(&self) -> Cow<'_, str> {
    Cow::Borrowed(self.as_str())
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    *allow
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    Some(*self)
  }

  fn as_deny(&self) -> Self::DenyDesc {
    *self
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      self.as_str()
    );
    perm.check_desc(Some(self), false, api_name)
  }

  /// A `sysex` grant also grants `devices`.
  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    self == other || *other == MidiDescriptor::Sysex
  }

  /// A `devices` denial also denies `sysex`.
  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    self == other || *other == MidiDescriptor::Devices
  }

  /// Revoking `devices` also revokes a `sysex` grant (which covers it).
  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self == other || *self == MidiDescriptor::Devices
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    self.matches_deny(other)
  }

  /// A `sysex` denial leaves `devices` whole (not "partially denied").
  fn overlaps_deny(&self, _other: &Self::DenyDesc) -> bool {
    false
  }
}

impl AllowDescriptor for MidiDescriptor {
  type QueryDesc<'a> = MidiDescriptor;
  type DenyDesc = MidiDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.cmp(other)
  }

  fn cmp_deny(&self, _other: &Self::DenyDesc) -> Ordering {
    Ordering::Greater
  }
}

impl DenyDescriptor for MidiDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    self.cmp(other)
  }
}

#[derive(Clone, Eq, PartialEq, Debug)]
pub struct FfiQueryDescriptor<'a>(pub PathQueryDescriptor<'a>);

impl QueryDescriptor for FfiQueryDescriptor<'_> {
  type AllowDesc = FfiDescriptor;
  type DenyDesc = FfiDescriptor;

  fn flag_name() -> &'static str {
    "ffi"
  }

  fn display_name(&self) -> Cow<'_, str> {
    self.0.display_name()
  }

  fn from_allow(allow: &Self::AllowDesc) -> Self {
    allow.0.as_query_descriptor().into_ffi()
  }

  fn as_allow(&self) -> Option<Self::AllowDesc> {
    Some(FfiDescriptor(self.0.as_descriptor()))
  }

  fn as_deny(&self) -> Self::DenyDesc {
    FfiDescriptor(self.0.as_descriptor())
  }

  fn check_in_permission(
    &self,
    perm: &mut UnaryPermission<Self::AllowDesc>,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      perm,
      Self::flag_name(),
      ()
    );
    perm.check_desc(Some(self), true, api_name)
  }

  fn matches_allow(&self, other: &Self::AllowDesc) -> bool {
    self.0.starts_with(&other.0)
  }

  fn matches_deny(&self, other: &Self::DenyDesc) -> bool {
    other.0.covers_for_deny(&self.0)
  }

  fn revokes(&self, other: &Self::AllowDesc) -> bool {
    self.matches_allow(other)
  }

  fn stronger_than_deny(&self, other: &Self::DenyDesc) -> bool {
    other.0.lies_within(&self.0)
  }

  fn overlaps_deny(&self, other: &Self::DenyDesc) -> bool {
    self.stronger_than_deny(other)
  }
}

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
pub struct FfiDescriptor(pub PathDescriptor);

impl AllowDescriptor for FfiDescriptor {
  type QueryDesc<'a> = FfiQueryDescriptor<'a>;
  type DenyDesc = FfiDescriptor;

  fn cmp_allow(&self, other: &Self) -> Ordering {
    self.0.cmp_allow_allow(&other.0)
  }

  fn cmp_deny(&self, other: &Self::DenyDesc) -> Ordering {
    self.0.cmp_allow_deny(&other.0)
  }
}

impl DenyDescriptor for FfiDescriptor {
  fn cmp_deny(&self, other: &Self) -> Ordering {
    self.0.cmp_deny_deny(&other.0)
  }
}

impl UnaryPermission<ReadDescriptor> {
  pub fn query(&self, desc: Option<&ReadQueryDescriptor>) -> PermissionState {
    self.query_desc(desc, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(
    &mut self,
    path: Option<&ReadQueryDescriptor>,
  ) -> PermissionState {
    self.request_desc(path)
  }

  pub fn revoke(
    &mut self,
    desc: Option<&ReadQueryDescriptor>,
  ) -> PermissionState {
    self.revoke_desc(desc)
  }

  pub fn check(
    &mut self,
    desc: &ReadQueryDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      ReadQueryDescriptor::flag_name(),
      desc.display_name()
    );
    self.check_desc(Some(desc), true, api_name)
  }

  #[inline]
  pub fn check_partial(
    &mut self,
    desc: &ReadQueryDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      ReadQueryDescriptor::flag_name(),
      desc.display_name()
    );
    self.check_desc(Some(desc), false, api_name)
  }

  pub fn check_all(
    &mut self,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      ReadQueryDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, api_name)
  }
}

impl UnaryPermission<WriteDescriptor> {
  pub fn query(&self, path: Option<&WriteQueryDescriptor>) -> PermissionState {
    self.query_desc(path, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(
    &mut self,
    path: Option<&WriteQueryDescriptor>,
  ) -> PermissionState {
    self.request_desc(path)
  }

  pub fn revoke(
    &mut self,
    path: Option<&WriteQueryDescriptor>,
  ) -> PermissionState {
    self.revoke_desc(path)
  }

  pub fn check(
    &mut self,
    path: &WriteQueryDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      WriteQueryDescriptor::flag_name(),
      path.display_name()
    );
    self.check_desc(Some(path), true, api_name)
  }

  #[inline]
  pub fn check_partial(
    &mut self,
    path: &WriteQueryDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      WriteQueryDescriptor::flag_name(),
      path.display_name()
    );
    self.check_desc(Some(path), false, api_name)
  }

  pub fn check_all(
    &mut self,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      WriteQueryDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, api_name)
  }
}

impl UnaryPermission<NetDescriptor> {
  pub fn query(&self, host: Option<&NetDescriptor>) -> PermissionState {
    self.query_desc(host, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(&mut self, host: Option<&NetDescriptor>) -> PermissionState {
    self.request_desc(host)
  }

  pub fn revoke(&mut self, host: Option<&NetDescriptor>) -> PermissionState {
    self.revoke_desc(host)
  }

  pub fn check(
    &mut self,
    host: &NetDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      NetDescriptor::flag_name(),
      host.display_name()
    );
    self.check_desc(Some(host), false, api_name)
  }

  pub fn check_all(&mut self) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      NetDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, None)
  }

  /// Check if a resolved IP address is explicitly denied.
  ///
  /// This is used after DNS resolution to ensure that deny rules written as
  /// IP literals (e.g. `--deny-net=127.0.0.1`) also block connections made
  /// via hostname aliases that resolve to the denied IP (e.g. numeric forms
  /// like `2130706433` which the OS resolver maps to `127.0.0.1`).
  ///
  /// Only checks deny rules — the allow check has already been performed
  /// against the original hostname.
  pub fn check_resolved_ip_deny(
    &mut self,
    desc: &NetDescriptor,
  ) -> Result<(), PermissionDeniedError> {
    check_deny_only(self, desc)
  }
}

/// Checks a descriptor against the deny rules of a permission, ignoring
/// everything that would grant it.
///
/// Used by the post-DNS-resolution checks, where the allow side has already
/// been decided by an earlier check against the hostname the user wrote and
/// only the deny rules still have something to say about the address that
/// hostname turned out to point at.
fn check_deny_only<TAllow, TQuery>(
  perm: &UnaryPermission<TAllow>,
  desc: &TQuery,
) -> Result<(), PermissionDeniedError>
where
  TAllow: AllowDescriptor,
  TQuery: QueryDescriptor<AllowDesc = TAllow, DenyDesc = TAllow::DenyDesc>,
{
  let info = format_display_name(desc.display_name()).into_owned();
  let denied = || {
    PermissionState::permission_denied_error(
      TQuery::flag_name(),
      Some(info.as_str()),
      PermissionState::Denied,
    )
  };
  if perm.flag_denied_global {
    return Err(denied());
  }
  for item in perm.descriptors.iter() {
    match item {
      UnaryPermissionDesc::FlagDenied(v)
      | UnaryPermissionDesc::FlagIgnored(v)
        if desc.matches_deny(v) =>
      {
        return Err(denied());
      }
      _ => {}
    }
  }
  Ok(())
}

/// The denial for a destination that IP-address deny rules cannot be checked
/// against because its name did not resolve locally. See
/// `PermissionsContainer::check_net_connect_unresolved`.
/// denext: whether the operator said the proxy resolves names the local
/// resolver can't (`DENO_PROXY_RESOLVES_NAMES=1`), read once with the proxy
/// variables before any user code runs (see [`snapshot_proxy_resolves_names`]).
static PROXY_RESOLVES_NAMES: std::sync::OnceLock<bool> =
  std::sync::OnceLock::new();

/// The environment variable that turns [`proxy_resolves_names`] on.
pub const PROXY_RESOLVES_NAMES_ENV: &str = "DENO_PROXY_RESOLVES_NAMES";

/// Reads `DENO_PROXY_RESOLVES_NAMES` now if it wasn't read yet. Called with
/// the proxy variables' snapshot (`deno_fetch::snapshot_proxy_env`), before
/// any user code runs, so a program can't turn it on with `Deno.env.set()`.
pub fn snapshot_proxy_resolves_names() {
  proxy_resolves_names();
}

/// Whether a proxied destination whose name doesn't resolve locally may go
/// to the proxy under an IP-address deny rule (by default it is refused, see
/// [`PermissionsContainer::check_net_connect_unresolved`]). On a network
/// where only the proxy can resolve outside names, every proxied request
/// would otherwise fail once any IP-address `--deny-net` rule exists. The
/// operator opts in with `DENO_PROXY_RESOLVES_NAMES=1` and accepts that such
/// names are then held to name-form rules only: the proxy picks their
/// addresses. A name that does resolve locally is still checked by address.
#[allow(
  clippy::disallowed_methods,
  reason = "operator configuration, read once before user code runs"
)]
pub fn proxy_resolves_names() -> bool {
  *PROXY_RESOLVES_NAMES.get_or_init(|| {
    std::env::var_os(PROXY_RESOLVES_NAMES_ENV).is_some_and(|v| v == "1")
  })
}

fn unresolved_destination_denied(
  flag_name: &'static str,
  host: &str,
  port: u16,
  api_name: &str,
) -> PermissionDeniedError {
  let info = format!("\"{host}:{port}\"");
  let mut err = PermissionState::permission_denied_error(
    flag_name,
    Some(info.as_str()),
    PermissionState::Denied,
  );
  err.custom_message = Some(format!(
    "Requires {}, which {api_name} could not resolve locally to check against the IP address --deny-{flag_name} rules, so it is denied (a proxy would resolve it on its own; set {PROXY_RESOLVES_NAMES_ENV}=1 where only the proxy can resolve names)",
    err.access
  ));
  err
}

/// Whether a permission has a deny rule written as an IP address or subnet
/// that could apply to a connection on `port` (a rule without a port applies
/// to every port).
///
/// Such a rule can only be enforced against an address, so a destination that
/// is a name has to be resolved before the rule can say anything about it.
fn has_ip_deny_rule_for_port<TAllow: AllowDescriptor>(
  perm: &UnaryPermission<TAllow>,
  port: u16,
  net: impl Fn(&TAllow::DenyDesc) -> &NetDescriptor,
) -> bool {
  perm.descriptors.iter().any(|item| match item {
    UnaryPermissionDesc::FlagDenied(v)
    | UnaryPermissionDesc::FlagIgnored(v) => {
      let NetDescriptor(host, rule_port) = net(v);
      matches!(host, Host::Ip(_) | Host::IpSubnet(_))
        && rule_port.is_none_or(|p| p == u32::from(port))
    }
    _ => false,
  })
}

impl UnaryPermission<NetConnectDescriptor> {
  pub fn query(&self, host: Option<&NetConnectDescriptor>) -> PermissionState {
    self.query_desc(host, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(
    &mut self,
    host: Option<&NetConnectDescriptor>,
  ) -> PermissionState {
    self.request_desc(host)
  }

  pub fn revoke(
    &mut self,
    host: Option<&NetConnectDescriptor>,
  ) -> PermissionState {
    self.revoke_desc(host)
  }

  pub fn check(
    &mut self,
    host: &NetConnectDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      NetConnectDescriptor::flag_name(),
      host.display_name()
    );
    self.check_desc(Some(host), false, api_name)
  }

  pub fn check_all(&mut self) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      NetConnectDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, None)
  }

  /// Check if a resolved IP address is explicitly denied (deny-only check),
  /// as `UnaryPermission<NetDescriptor>::check_resolved_ip_deny` does.
  pub fn check_resolved_ip_deny(
    &mut self,
    desc: &NetConnectDescriptor,
  ) -> Result<(), PermissionDeniedError> {
    check_deny_only(self, desc)
  }
}

impl UnaryPermission<NetListenDescriptor> {
  pub fn query(&self, host: Option<&NetListenDescriptor>) -> PermissionState {
    self.query_desc(host, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(
    &mut self,
    host: Option<&NetListenDescriptor>,
  ) -> PermissionState {
    self.request_desc(host)
  }

  pub fn revoke(
    &mut self,
    host: Option<&NetListenDescriptor>,
  ) -> PermissionState {
    self.revoke_desc(host)
  }

  pub fn check(
    &mut self,
    host: &NetListenDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      NetListenDescriptor::flag_name(),
      host.display_name()
    );
    self.check_desc(Some(host), false, api_name)
  }

  pub fn check_all(&mut self) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      NetListenDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, None)
  }

  /// Check if a resolved IP address is explicitly denied (deny-only check),
  /// as `UnaryPermission<NetDescriptor>::check_resolved_ip_deny` does.
  pub fn check_resolved_ip_deny(
    &mut self,
    desc: &NetListenDescriptor,
  ) -> Result<(), PermissionDeniedError> {
    check_deny_only(self, desc)
  }
}

impl UnaryPermission<ImportDescriptor> {
  pub fn query(&self, host: Option<&ImportDescriptor>) -> PermissionState {
    self.query_desc(host, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(
    &mut self,
    host: Option<&ImportDescriptor>,
  ) -> PermissionState {
    self.request_desc(host)
  }

  pub fn revoke(&mut self, host: Option<&ImportDescriptor>) -> PermissionState {
    self.revoke_desc(host)
  }

  pub fn check(
    &mut self,
    host: &ImportDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      ImportDescriptor::flag_name(),
      host.display_name()
    );
    self.check_desc(Some(host), false, api_name)
  }

  pub fn check_all(&mut self) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      ImportDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, None)
  }

  /// Check if a resolved IP address is explicitly denied.
  ///
  /// The `--deny-import` check runs against the specifier's hostname before
  /// any DNS lookup, so a name that resolves to a denied IP (a wildcard DNS
  /// alias like `127.0.0.1.nip.io`, or simply an attacker-controlled record
  /// pointing at loopback) passes it. Re-checking the address the connection
  /// actually goes to closes that gap, mirroring
  /// `UnaryPermission<NetDescriptor>::check_resolved_ip_deny`.
  ///
  /// Only checks deny rules — the allow check has already been performed
  /// against the original hostname.
  pub fn check_resolved_ip_deny(
    &mut self,
    desc: &ImportDescriptor,
  ) -> Result<(), PermissionDeniedError> {
    check_deny_only(self, desc)
  }

  /// Whether any deny rule is written as an IP address or subnet.
  ///
  /// Resolving a hostname to compare it against the deny list is only ever
  /// useful when such a rule exists, and resolving costs a DNS lookup on a
  /// path that otherwise touches the network zero times (a cached module), so
  /// callers use this to skip the lookup entirely for the common case of no
  /// address-based deny rules.
  pub fn has_ip_deny_rules(&self) -> bool {
    self.descriptors.iter().any(|item| match item {
      UnaryPermissionDesc::FlagDenied(ImportDescriptor(NetDescriptor(
        host,
        _,
      )))
      | UnaryPermissionDesc::FlagIgnored(ImportDescriptor(NetDescriptor(
        host,
        _,
      ))) => matches!(host, Host::Ip(_) | Host::IpSubnet(_)),
      _ => false,
    })
  }
}

impl UnaryPermission<EnvDescriptor> {
  pub fn query(&self, env: Option<&str>) -> PermissionState {
    self.query_desc(
      env
        .map(|env| EnvQueryDescriptor::new(Cow::Borrowed(env)))
        .as_ref(),
      AllowPartial::TreatAsPartialGranted,
    )
  }

  pub fn request(&mut self, env: Option<&str>) -> PermissionState {
    self.request_desc(
      env
        .map(|env| EnvQueryDescriptor::new(Cow::Borrowed(env)))
        .as_ref(),
    )
  }

  pub fn revoke(&mut self, env: Option<&str>) -> PermissionState {
    self.revoke_desc(
      env
        .map(|env| EnvQueryDescriptor::new(Cow::Borrowed(env)))
        .as_ref(),
    )
  }

  pub fn check(
    &mut self,
    env: &str,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      EnvQueryDescriptor::flag_name(),
      env
    );
    self.check_desc(
      Some(&EnvQueryDescriptor::new(Cow::Borrowed(env))),
      false,
      api_name,
    )
  }

  pub fn check_all(&mut self) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      EnvQueryDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, true, None)
  }
}

impl UnaryPermission<SysDescriptor> {
  pub fn query(&self, kind: Option<&SysDescriptor>) -> PermissionState {
    match kind {
      Some(kind) if kind.is_named_only() => self.named_only_state(kind),
      _ => self.query_desc(kind, AllowPartial::TreatAsPartialGranted),
    }
  }

  pub fn request(&mut self, kind: Option<&SysDescriptor>) -> PermissionState {
    match kind {
      Some(kind) if kind.is_named_only() => self.request_named_only(kind),
      _ => self.request_desc(kind),
    }
  }

  pub fn revoke(&mut self, kind: Option<&SysDescriptor>) -> PermissionState {
    let state = self.revoke_desc(kind);
    match kind {
      Some(kind) if kind.is_named_only() => self.named_only_state(kind),
      _ => state,
    }
  }

  pub fn check(
    &mut self,
    kind: &SysDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    if kind.is_named_only() {
      write_audit(SysDescriptor::flag_name(), kind.display_name());
      return self.check_named_only(kind, api_name);
    }
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      SysDescriptor::flag_name(),
      kind.display_name()
    );
    self.check_desc(Some(kind), false, api_name)
  }

  /// denext: the state of a name that only a grant naming it holds (see
  /// [`SysDescriptor::is_named_only`]): an unscoped grant counts for nothing,
  /// denials and ignores apply as usual.
  fn named_only_state(&self, kind: &SysDescriptor) -> PermissionState {
    self
      .query_allowed_desc_for_exact_match(
        Some(kind),
        AllowPartial::TreatAsPartialGranted,
      )
      .unwrap_or(if self.flag_ignored_global {
        PermissionState::Ignored
      } else if self.flag_denied_global {
        PermissionState::Denied
      } else {
        PermissionState::Prompt
      })
  }

  /// denext: the state of a named-only name when every permission is granted
  /// unscoped ([`Permissions::all_allowed_unscoped`], `--allow-all`): granted
  /// unless a deny or ignore rule (naming it, or the whole of sys) or a
  /// prompt's denial holds it. `-A --deny-read=x` leaves sys alone.
  fn named_only_state_under_allow_all(
    &self,
    kind: &SysDescriptor,
  ) -> PermissionState {
    for item in self.descriptors.iter() {
      match item {
        UnaryPermissionDesc::FlagDenied(v) if kind.matches_deny(v) => {
          return PermissionState::Denied;
        }
        UnaryPermissionDesc::FlagIgnored(v) if kind.matches_deny(v) => {
          return PermissionState::Ignored;
        }
        UnaryPermissionDesc::PromptDenied(v) if kind.stronger_than_deny(v) => {
          return PermissionState::Denied;
        }
        _ => {}
      }
    }
    if self.flag_ignored_global {
      PermissionState::Ignored
    } else if self.flag_denied_global || self.prompt_denied_global {
      PermissionState::Denied
    } else {
      PermissionState::Granted
    }
  }

  /// denext: a prompt for a named-only sys name offers yes or no (no "allow
  /// all sys", which wouldn't grant it) and names the flag that does.
  fn prompt_named_only(
    &mut self,
    kind: &SysDescriptor,
    api_name: Option<&str>,
  ) -> PermissionState {
    let msg =
      format!("sys access to {}", format_display_name(kind.display_name()));
    match permission_prompt(&msg, &kind.named_only_flag(), api_name, false) {
      PromptResponse::Allow | PromptResponse::AllowAll => {
        self.insert_granted(Some(kind));
        PermissionState::Granted
      }
      PromptResponse::Deny => {
        self.insert_prompt_denied(Some(kind.clone()));
        PermissionState::Denied
      }
    }
  }

  fn request_named_only(&mut self, kind: &SysDescriptor) -> PermissionState {
    match self.named_only_state(kind) {
      PermissionState::Prompt if self.prompt => {
        self.prompt_named_only(kind, Some("Deno.permissions.request()"))
      }
      PermissionState::Prompt => PermissionState::Denied,
      state => state,
    }
  }

  fn check_named_only(
    &mut self,
    kind: &SysDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    let info = || Some(format_display_name(kind.display_name()).into_owned());
    let mut state = self.named_only_state(kind);
    if state == PermissionState::Prompt && self.prompt && !has_broker() {
      state = self.prompt_named_only(kind, api_name);
    }
    let (result, _, _) = state.check(
      SysDescriptor::flag_name(),
      api_name,
      || Some(kind.display_name().into_owned()),
      info,
      false,
    );
    result.map_err(|mut err| {
      if err.custom_message.is_none() {
        err.custom_message = Some(kind.named_only_hint(&err.access));
      }
      err
    })
  }

  pub fn check_all(&mut self) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      SysDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, None)
  }
}

impl UnaryPermission<MidiDescriptor> {
  pub fn query(&self, kind: MidiDescriptor) -> PermissionState {
    self.query_desc(Some(&kind), AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(&mut self, kind: MidiDescriptor) -> PermissionState {
    self.request_desc(Some(&kind))
  }

  pub fn revoke(&mut self, kind: MidiDescriptor) -> PermissionState {
    self.revoke_desc(Some(&kind))
  }

  pub fn check(
    &mut self,
    kind: MidiDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      MidiDescriptor::flag_name(),
      kind.as_str()
    );
    self.check_desc(Some(&kind), false, api_name)
  }
}

impl UnaryPermission<AllowRunDescriptor> {
  pub fn query(&self, cmd: Option<&RunQueryDescriptor>) -> PermissionState {
    self.query_desc(cmd, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(
    &mut self,
    cmd: Option<&RunQueryDescriptor>,
  ) -> PermissionState {
    self.request_desc(cmd)
  }

  pub fn revoke(
    &mut self,
    cmd: Option<&RunQueryDescriptor>,
  ) -> PermissionState {
    self.revoke_desc(cmd)
  }

  pub fn check(
    &mut self,
    cmd: &RunQueryDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    self.check_desc(Some(cmd), false, api_name)
  }

  pub fn check_all(
    &mut self,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    self.check_desc(None, false, api_name)
  }

  /// Queries without prompting
  pub fn query_all(&mut self, api_name: Option<&str>) -> bool {
    if self.is_allow_all() {
      return true;
    }
    let (result, _prompted, _is_allow_all) =
      self.query_desc(None, AllowPartial::TreatAsDenied).check(
        RunQueryDescriptor::flag_name(),
        api_name,
        || None,
        || None,
        /* prompt */ false,
      );
    result.is_ok()
  }
}

impl UnaryPermission<FfiDescriptor> {
  pub fn query(&self, path: Option<&FfiQueryDescriptor>) -> PermissionState {
    self.query_desc(path, AllowPartial::TreatAsPartialGranted)
  }

  pub fn request(
    &mut self,
    path: Option<&FfiQueryDescriptor>,
  ) -> PermissionState {
    self.request_desc(path)
  }

  pub fn revoke(
    &mut self,
    path: Option<&FfiQueryDescriptor>,
  ) -> PermissionState {
    self.revoke_desc(path)
  }

  pub fn check(
    &mut self,
    path: &FfiQueryDescriptor,
    api_name: Option<&str>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      FfiQueryDescriptor::flag_name(),
      path.display_name()
    );
    self.check_desc(Some(path), true, api_name)
  }

  pub fn check_partial(
    &mut self,
    path: Option<&FfiQueryDescriptor>,
  ) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      FfiQueryDescriptor::flag_name(),
      path.as_ref().map(|path| path.display_name())
    );
    self.check_desc(path, false, None)
  }

  pub fn check_all(&mut self) -> Result<(), PermissionDeniedError> {
    audit_and_skip_check_if_is_permission_fully_granted!(
      self,
      FfiQueryDescriptor::flag_name(),
      ()
    );
    self.check_desc(None, false, Some("all"))
  }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Permissions {
  // WARNING: update the methods below if ever adding anything here
  pub read: UnaryPermission<ReadDescriptor>,
  pub write: UnaryPermission<WriteDescriptor>,
  pub net: UnaryPermission<NetDescriptor>,
  pub net_connect: UnaryPermission<NetConnectDescriptor>,
  pub net_listen: UnaryPermission<NetListenDescriptor>,
  pub env: UnaryPermission<EnvDescriptor>,
  pub sys: UnaryPermission<SysDescriptor>,
  pub run: UnaryPermission<AllowRunDescriptor>,
  pub ffi: UnaryPermission<FfiDescriptor>,
  pub import: UnaryPermission<ImportDescriptor>,
  /// denext: Web MIDI (`--allow-midi[=devices,sysex]`).
  pub midi: UnaryPermission<MidiDescriptor>,
  /// The direction-specific net model (`--{allow,deny}-net-{connect,listen}`)
  /// is in effect. Decided once, from the options the permissions were built
  /// with (a worker takes its parent's), so nothing the program does later
  /// (a prompt answered for the legacy `name: "net"`) can switch models and
  /// drop the directional deny rules.
  net_directional: bool,
  /// denext: `--clean-run-env[=<VARS>]`. `Some` spawns programs with a
  /// minimal inherited environment (plus these names); see
  /// [`PermissionsOptions::clean_run_env`]. A worker takes its parent's.
  clean_run_env: Option<Vec<String>>,
  /// Whether these permissions may authorize an embedder's fork of its own
  /// executable without the run permission (`deno_process`'s self-fork,
  /// DENEXT.md item 434): the program's own permissions, as built, or a
  /// worker's that inherit every permission from such a parent. A worker
  /// given any permission of its own (`"none"`, `run: false`, a list) and any
  /// `Deno.permissions.revoke(...)` turn it off for good, since the fork
  /// starts with the permissions as built.
  self_fork: bool,
}

impl Permissions {
  /// Whether the directional net model is in effect: built from options with
  /// a `--{allow,deny}-net-{connect,listen}` flag (or its config-file
  /// equivalent) and no legacy `net` one, or a worker of such a parent.
  ///
  /// Otherwise the legacy `net` permission serves *both* directions: the
  /// default no-flag case (so prompts and errors keep the "net access"
  /// wording), plain `--allow-net` / `--deny-net`, and `--allow-all` (which
  /// fills all three fields, so `-A` keeps behaving like legacy `net`,
  /// spawned workers included).
  ///
  /// The CLI/config layer guarantees the legacy and directional options are
  /// mutually exclusive. The model never changes afterwards: a prompt answered
  /// for the legacy `name: "net"` can't switch it and drop the directional
  /// deny rules.
  fn net_directional_active(&self) -> bool {
    self.net_directional
  }

  /// Holds the connect-direction deny rules against the loopback address a
  /// connection to `desc` reaches when `desc` is the unspecified address
  /// (see [`NetDescriptor::unspecified_as_loopback`]); nothing otherwise.
  fn check_connect_unspecified_deny(
    &mut self,
    desc: &NetDescriptor,
  ) -> Result<(), PermissionDeniedError> {
    let Some(loopback) = desc.unspecified_as_loopback() else {
      return Ok(());
    };
    if self.net_directional_active() {
      self
        .net_connect
        .check_resolved_ip_deny(&loopback.into_connect())
    } else {
      self.net.check_resolved_ip_deny(&loopback)
    }
  }

  pub fn all_granted(&self) -> bool {
    // Net is "fully granted" if either the legacy `--allow-net` field
    // grants all, or both directional permissions grant all. The two
    // models are mutually exclusive at the CLI layer, so this avoids
    // requiring the directional fields to be populated when the user is
    // running in legacy mode (and vice versa).
    let net_granted = self.net.is_allow_all()
      || (self.net_connect.is_allow_all() && self.net_listen.is_allow_all());
    self.read.is_allow_all()
      && self.write.is_allow_all()
      && net_granted
      && self.env.is_allow_all()
      && self.sys.is_allow_all()
      && self.run.is_allow_all()
      && self.ffi.is_allow_all()
      && self.import.is_allow_all()
      && self.midi.is_allow_all()
  }

  /// denext: every permission granted unscoped (`--allow-all`, or each
  /// `--allow-*` flag bare), whatever deny or ignore rules sit beside the
  /// grants. As upstream, `-A --deny-read=x` keeps every permission but what
  /// the deny names, so the named-only sys names `-A` grants
  /// ([`SysDescriptor::is_named_only`]) stay granted next to a deny that
  /// doesn't name them. [`Self::all_granted`] (no deny anywhere) stays the
  /// test for "all permissions" (`check_has_all_permissions`), as upstream.
  fn all_allowed_unscoped(&self) -> bool {
    let net_granted = self.net.granted_global
      || (self.net_connect.granted_global && self.net_listen.granted_global);
    !has_broker()
      && self.read.granted_global
      && self.write.granted_global
      && net_granted
      && self.env.granted_global
      && self.sys.granted_global
      && self.run.granted_global
      && self.ffi.granted_global
      && self.import.granted_global
      && self.midi.granted_global
  }

  /// denext: whether `--allow-all` grants the named-only sys name `kind`
  /// ([`Self::all_allowed_unscoped`] and no rule holding the name).
  fn allow_all_grants_named_only(&self, kind: &SysDescriptor) -> bool {
    kind.is_named_only()
      && self.all_allowed_unscoped()
      && self.sys.named_only_state_under_allow_all(kind)
        == PermissionState::Granted
  }

  fn disable_prompting(&mut self) {
    self.read.prompt = false;
    self.write.prompt = false;
    self.net.prompt = false;
    self.env.prompt = false;
    self.sys.prompt = false;
    self.run.prompt = false;
    self.ffi.prompt = false;
    self.import.prompt = false;
    self.midi.prompt = false;
  }
}

#[derive(Clone, Debug, Eq, PartialEq, Default, Serialize, Deserialize)]
pub struct PermissionsOptions {
  pub allow_env: Option<Vec<String>>,
  pub deny_env: Option<Vec<String>>,
  pub ignore_env: Option<Vec<String>>,
  pub allow_net: Option<Vec<String>>,
  pub deny_net: Option<Vec<String>>,
  pub allow_net_connect: Option<Vec<String>>,
  pub deny_net_connect: Option<Vec<String>>,
  pub allow_net_listen: Option<Vec<String>>,
  pub deny_net_listen: Option<Vec<String>>,
  pub allow_ffi: Option<Vec<String>>,
  pub deny_ffi: Option<Vec<String>>,
  pub allow_read: Option<Vec<String>>,
  pub deny_read: Option<Vec<String>>,
  pub ignore_read: Option<Vec<String>>,
  pub allow_run: Option<Vec<String>>,
  pub deny_run: Option<Vec<String>>,
  pub allow_sys: Option<Vec<String>>,
  pub deny_sys: Option<Vec<String>>,
  pub allow_write: Option<Vec<String>>,
  pub deny_write: Option<Vec<String>>,
  pub allow_import: Option<Vec<String>>,
  pub deny_import: Option<Vec<String>>,
  /// denext: `--allow-midi[=devices,sysex]` (Web MIDI). An empty list grants
  /// both kinds (`--allow-all`); the CLI layer turns a bare `--allow-midi`
  /// into `["devices"]`, so system exclusive messages always need an explicit
  /// `sysex`.
  #[serde(default)]
  pub allow_midi: Option<Vec<String>>,
  /// denext: `--deny-midi[=devices,sysex]`.
  #[serde(default)]
  pub deny_midi: Option<Vec<String>>,
  pub prompt: bool,
  /// denext: `--clean-run-env[=<VARS>]`. When `Some`, a spawned program
  /// inherits only a minimal environment (`PATH`, `HOME`, the locale, the
  /// terminal type, the temp directory, the user name and, on Windows, the
  /// system variables programs need to start) plus the names listed here
  /// (`NAME`, or `PREFIX*`), instead of the whole environment. Variables the
  /// caller passes in `env` are still set, and a caller that passes
  /// `clearEnv: true` chooses the whole environment itself. `None` (the
  /// default) keeps the inherited environment.
  #[serde(default)]
  pub clean_run_env: Option<Vec<String>>,
}

#[derive(Debug, thiserror::Error)]
pub enum PermissionsFromOptionsError {
  #[error("{0}")]
  PathResolve(#[from] PathResolveError),
  #[error("{0}")]
  MidiDescriptorParse(#[from] MidiDescriptorParseError),
  #[error("{0}")]
  SysDescriptorParse(#[from] SysDescriptorParseError),
  #[error("{0}")]
  NetDescriptorParse(#[from] NetDescriptorParseError),
  #[error("{0}")]
  EnvDescriptorParse(#[from] EnvDescriptorParseError),
  #[error("{0}")]
  RunDescriptorParse(#[from] RunDescriptorParseError),
  #[error("Empty command name not allowed in --allow-run=...")]
  RunEmptyCommandName,
}

impl Permissions {
  pub fn new_unary_with_ignore<TAllow: AllowDescriptor>(
    allow_list: Option<Vec<TAllow>>,
    deny_list: Option<Vec<TAllow::DenyDesc>>,
    ignore_list: Option<Vec<TAllow::DenyDesc>>,
    prompt: bool,
  ) -> UnaryPermission<TAllow> {
    let mut descriptors = UnaryPermissionDescriptors::with_capacity(
      allow_list.as_ref().map(|v| v.len()).unwrap_or(0)
        + ignore_list.as_ref().map(|v| v.len()).unwrap_or(0)
        + deny_list.as_ref().map(|v| v.len()).unwrap_or(0),
    );
    let granted_global = global_from_option(allow_list.as_ref());
    let flag_denied_global = global_from_option(deny_list.as_ref());
    let flag_ignored_global = global_from_option(ignore_list.as_ref());
    for item in allow_list.unwrap_or_default() {
      descriptors.insert(UnaryPermissionDesc::Granted(item));
    }
    for item in deny_list.unwrap_or_default() {
      descriptors.insert(UnaryPermissionDesc::FlagDenied(item));
    }
    for item in ignore_list.unwrap_or_default() {
      descriptors.insert(UnaryPermissionDesc::FlagIgnored(item));
    }
    UnaryPermission::<TAllow> {
      granted_global,
      flag_denied_global,
      flag_ignored_global,
      descriptors,
      prompt,
      ..Default::default()
    }
  }

  pub fn new_unary<TAllow: AllowDescriptor>(
    allow_list: Option<Vec<TAllow>>,
    deny_list: Option<Vec<TAllow::DenyDesc>>,
    prompt: bool,
  ) -> UnaryPermission<TAllow> {
    Self::new_unary_with_ignore(allow_list, deny_list, None, prompt)
  }

  pub const fn new_all(allow_state: bool) -> UnitPermission {
    unit_permission_from_flag_bools(
      allow_state,
      false,
      "all",
      "all",
      false, // never prompt for all
    )
  }

  pub fn from_options(
    parser: &dyn PermissionDescriptorParser,
    opts: &PermissionsOptions,
  ) -> Result<Self, PermissionsFromOptionsError> {
    fn resolve_allow_run(
      parser: &dyn PermissionDescriptorParser,
      allow_run: &[String],
    ) -> Result<Vec<AllowRunDescriptor>, PermissionsFromOptionsError> {
      let mut new_allow_run = Vec::with_capacity(allow_run.len());
      for unresolved in allow_run {
        if unresolved.is_empty() {
          return Err(PermissionsFromOptionsError::RunEmptyCommandName);
        }
        match parser.parse_allow_run_descriptor(unresolved)? {
          AllowRunDescriptorParseResult::Descriptor(descriptor) => {
            new_allow_run.push(descriptor);
          }
          AllowRunDescriptorParseResult::Unresolved(err) => {
            log::info!(
              "{} Failed to resolve '{}' for allow-run: {}",
              colors::gray("Info"),
              unresolved,
              err
            );
          }
        }
      }
      Ok(new_allow_run)
    }

    fn parse_maybe_vec<T: Eq + PartialEq + Hash, E>(
      items: Option<&[String]>,
      parse: impl Fn(&str) -> Result<T, E>,
    ) -> Result<Option<Vec<T>>, PermissionsFromOptionsError>
    where
      PermissionsFromOptionsError: From<E>,
    {
      match items {
        Some(items) => Ok(Some(
          items
            .iter()
            .map(|item| parse(item))
            .collect::<Result<Vec<_>, _>>()?,
        )),
        None => Ok(None),
      }
    }

    // denext: deny and ignore scopes also cover their resolved location
    // (see `SpecialFilePathQueryDescriptor::resolve_deny_scope`), so a deny
    // written through a symlink can't be reached under the other name.
    let deny_scope = |desc: PathDescriptor| {
      let resolved = parser.resolve_deny_scope(&desc);
      desc.with_resolved(resolved)
    };
    let mut deny_write = parse_maybe_vec(opts.deny_write.as_deref(), |item| {
      parser
        .parse_write_descriptor(item)
        .map(|desc| WriteDescriptor(deny_scope(desc.0)))
    })?;
    let allow_run = opts
      .allow_run
      .as_ref()
      .and_then(|raw_allow_run| {
        match resolve_allow_run(parser, raw_allow_run) {
          Ok(resolved_allow_run) => {
            if resolved_allow_run.is_empty() && !raw_allow_run.is_empty() {
              None // convert to no permissions if now empty
            } else {
              Some(Ok(resolved_allow_run))
            }
          }
          Err(err) => Some(Err(err)),
        }
      })
      .transpose()?;
    // add the allow_run list to deny_write
    if let Some(allow_run_vec) = &allow_run
      && !allow_run_vec.is_empty()
    {
      let deny_write = deny_write.get_or_insert_with(Default::default);
      deny_write.extend(
        allow_run_vec
          .iter()
          .map(|item| WriteDescriptor(deny_scope(item.0.clone()))),
      );
    }

    // The directional model: a directional option and no legacy `net` one
    // (the CLI refuses the mix; `--allow-all` fills the legacy field).
    let net_directional = opts.allow_net.is_none()
      && opts.deny_net.is_none()
      && (opts.allow_net_connect.is_some()
        || opts.deny_net_connect.is_some()
        || opts.allow_net_listen.is_some()
        || opts.deny_net_listen.is_some());

    Ok(Self {
      net_directional,
      clean_run_env: opts.clean_run_env.clone(),
      self_fork: true,
      read: Permissions::new_unary_with_ignore(
        parse_maybe_vec(opts.allow_read.as_deref(), |item| {
          parser.parse_read_descriptor(item).map(|desc| {
            let resolved = parser.resolve_allow_scope(&desc.0);
            ReadDescriptor(desc.0.with_resolved(resolved))
          })
        })?,
        parse_maybe_vec(opts.deny_read.as_deref(), |item| {
          parser
            .parse_read_descriptor(item)
            .map(|desc| ReadDescriptor(deny_scope(desc.0)))
        })?,
        parse_maybe_vec(opts.ignore_read.as_deref(), |text| {
          parser
            .parse_read_descriptor(text)
            .map(|desc| ReadDescriptor(deny_scope(desc.0)))
        })?,
        opts.prompt,
      ),
      write: Permissions::new_unary(
        parse_maybe_vec(opts.allow_write.as_deref(), |item| {
          parser.parse_write_descriptor(item).map(|desc| {
            let resolved = parser.resolve_allow_scope(&desc.0);
            WriteDescriptor(desc.0.with_resolved(resolved))
          })
        })?,
        deny_write,
        opts.prompt,
      ),
      net: Permissions::new_unary(
        parse_maybe_vec(opts.allow_net.as_deref(), |item| {
          parser.parse_net_descriptor(item)
        })?,
        parse_maybe_vec(opts.deny_net.as_deref(), |item| {
          parser.parse_net_descriptor(item)
        })?,
        opts.prompt,
      ),
      net_connect: Permissions::new_unary(
        parse_maybe_vec(opts.allow_net_connect.as_deref(), |item| {
          parser.parse_net_descriptor(item).map(|d| d.into_connect())
        })?,
        parse_maybe_vec(opts.deny_net_connect.as_deref(), |item| {
          parser.parse_net_descriptor(item).map(|d| d.into_connect())
        })?,
        opts.prompt,
      ),
      net_listen: Permissions::new_unary(
        parse_maybe_vec(opts.allow_net_listen.as_deref(), |item| {
          parser.parse_net_descriptor(item).map(|d| d.into_listen())
        })?,
        parse_maybe_vec(opts.deny_net_listen.as_deref(), |item| {
          parser.parse_net_descriptor(item).map(|d| d.into_listen())
        })?,
        opts.prompt,
      ),
      env: Permissions::new_unary_with_ignore(
        parse_maybe_vec(opts.allow_env.as_deref(), |item| {
          parser.parse_env_descriptor(item)
        })?,
        parse_maybe_vec(opts.deny_env.as_deref(), |text| {
          parser.parse_env_descriptor(text)
        })?,
        parse_maybe_vec(opts.ignore_env.as_deref(), |text| {
          parser.parse_env_descriptor(text)
        })?,
        opts.prompt,
      ),
      sys: Permissions::new_unary(
        parse_maybe_vec(opts.allow_sys.as_deref(), |text| {
          parser.parse_sys_descriptor(text)
        })?,
        parse_maybe_vec(opts.deny_sys.as_deref(), |text| {
          parser.parse_sys_descriptor(text)
        })?,
        opts.prompt,
      ),
      run: Permissions::new_unary(
        allow_run,
        parse_maybe_vec(opts.deny_run.as_deref(), |text| {
          parser.parse_deny_run_descriptor(text)
        })?,
        opts.prompt,
      ),
      ffi: Permissions::new_unary(
        parse_maybe_vec(opts.allow_ffi.as_deref(), |text| {
          parser.parse_ffi_descriptor(text)
        })?,
        parse_maybe_vec(opts.deny_ffi.as_deref(), |text| {
          parser
            .parse_ffi_descriptor(text)
            .map(|desc| FfiDescriptor(deny_scope(desc.0)))
        })?,
        opts.prompt,
      ),
      import: Permissions::new_unary(
        parse_maybe_vec(opts.allow_import.as_deref(), |item| {
          parser.parse_import_descriptor(item)
        })?,
        parse_maybe_vec(opts.deny_import.as_deref(), |item| {
          parser.parse_import_descriptor(item)
        })?,
        opts.prompt,
      ),
      midi: Permissions::new_unary(
        parse_maybe_vec(opts.allow_midi.as_deref(), MidiDescriptor::parse)?,
        parse_maybe_vec(opts.deny_midi.as_deref(), MidiDescriptor::parse)?,
        opts.prompt,
      ),
    })
  }

  /// Create a set of permissions that explicitly allow everything.
  pub fn allow_all() -> Self {
    Self {
      read: UnaryPermission::allow_all(),
      write: UnaryPermission::allow_all(),
      net: UnaryPermission::allow_all(),
      net_connect: UnaryPermission::allow_all(),
      net_listen: UnaryPermission::allow_all(),
      env: UnaryPermission::allow_all(),
      sys: UnaryPermission::allow_all(),
      run: UnaryPermission::allow_all(),
      ffi: UnaryPermission::allow_all(),
      import: UnaryPermission::allow_all(),
      midi: UnaryPermission::allow_all(),
      net_directional: false,
      clean_run_env: None,
      self_fork: true,
    }
  }

  /// Create a set of permissions that enable nothing, but will allow prompting.
  pub fn none_with_prompt() -> Self {
    Self::none(true)
  }

  /// Create a set of permissions that enable nothing, and will not allow prompting.
  pub fn none_without_prompt() -> Self {
    Self::none(false)
  }

  fn none(prompt: bool) -> Self {
    Self {
      read: Permissions::new_unary(None, None, prompt),
      write: Permissions::new_unary(None, None, prompt),
      net: Permissions::new_unary(None, None, prompt),
      net_connect: Permissions::new_unary(None, None, prompt),
      net_listen: Permissions::new_unary(None, None, prompt),
      env: Permissions::new_unary(None, None, prompt),
      sys: Permissions::new_unary(None, None, prompt),
      run: Permissions::new_unary(None, None, prompt),
      ffi: Permissions::new_unary(None, None, prompt),
      import: Permissions::new_unary(None, None, prompt),
      midi: Permissions::new_unary(None, None, prompt),
      net_directional: false,
      clean_run_env: None,
      self_fork: true,
    }
  }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum CheckSpecifierKind {
  /// A graph root explicitly selected by the host application.
  StaticRoot,
  Static,
  Dynamic,
}

fn has_windows_network_path_prefix(path: &Path) -> bool {
  let bytes = path.as_os_str().as_encoded_bytes();
  let is_separator = |byte| matches!(byte, b'/' | b'\\');
  if bytes.starts_with(br"\\?\")
    && bytes.len() >= 7
    && bytes[4].is_ascii_alphabetic()
    && bytes[5] == b':'
    && bytes[6] == b'\\'
  {
    return false;
  }
  bytes.len() >= 2 && is_separator(bytes[0]) && is_separator(bytes[1])
}

fn is_windows_network_path(path: &Path) -> bool {
  cfg!(windows) && has_windows_network_path_prefix(path)
}

/// The host a Windows network path names: `server` in `\\server\share\...`
/// or `\\?\UNC\server\share\...` (either separator). `None` for a
/// device-namespace path (`\\.\...`, `\\?\GLOBALROOT\...`) or an empty
/// host.
fn windows_network_path_host(path: &Path) -> Option<&str> {
  if !has_windows_network_path_prefix(path) {
    return None;
  }
  let path = path.to_str()?;
  let mut components = path[2..].split(['/', '\\']);
  let host = match components.next()? {
    "?" | "." => {
      if !components.next()?.eq_ignore_ascii_case("UNC") {
        return None;
      }
      components.next()?
    }
    host => host,
  };
  (!host.is_empty()).then_some(host)
}

/// The import check for a module on a Windows network path: the host it names
/// must be allowed by `--allow-import` (or the user grants it at the prompt).
/// The default import allow list names web hosts with their ports, so a share
/// host is denied unless it is granted. A path whose host can't be read, or
/// isn't a valid host name (WebDAV `host@SSL` forms), needs full import
/// access.
fn check_windows_network_import_host(
  import: &mut UnaryPermission<ImportDescriptor>,
  path: &Path,
) -> Result<(), PermissionCheckError> {
  let descriptor = windows_network_path_host(path)
    .and_then(|host| NetDescriptor::parse_for_query(host).ok())
    .map(ImportDescriptor);
  match descriptor {
    Some(descriptor) => import.check(&descriptor, Some("import()"))?,
    None => import.check_all()?,
  }
  Ok(())
}

pub fn is_windows_network_file_url(specifier: &Url) -> bool {
  specifier.scheme() == "file"
    && url_to_file_path(specifier)
      .is_ok_and(|path| is_windows_network_path(&path))
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum ChildPermissionError {
  #[class("NotCapable")]
  #[error("Can't escalate parent thread permissions")]
  Escalation,
  #[class(inherit)]
  #[error("{0}")]
  MidiDescriptorParse(#[from] MidiDescriptorParseError),
  #[class(inherit)]
  #[error("{0}")]
  PathResolve(#[from] PathResolveError),
  #[class(uri)]
  #[error("{0}")]
  NetDescriptorParse(#[from] NetDescriptorParseError),
  #[class(generic)]
  #[error("{0}")]
  EnvDescriptorParse(#[from] EnvDescriptorParseError),
  #[class(inherit)]
  #[error("{0}")]
  SysDescriptorParse(#[from] SysDescriptorParseError),
  #[class(inherit)]
  #[error("{0}")]
  RunDescriptorParse(#[from] RunDescriptorParseError),
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum PermissionCheckError {
  #[class(inherit)]
  #[error(transparent)]
  PermissionDenied(#[from] PermissionDeniedError),
  #[class(uri)]
  #[error("Invalid file path.\n  Specifier: {0}")]
  InvalidFilePath(Url),
  #[class(inherit)]
  #[error(transparent)]
  NetDescriptorForUrlParse(#[from] NetDescriptorFromUrlParseError),
  #[class(inherit)]
  #[error(transparent)]
  SysDescriptorParse(#[from] SysDescriptorParseError),
  #[class(inherit)]
  #[error(transparent)]
  PathResolve(#[from] PathResolveError),
  #[class(uri)]
  #[error(transparent)]
  HostParse(#[from] HostParseError),
  #[class(inherit)]
  #[error(transparent)]
  Io(std::io::Error),
}

/// What `check_open_grants` leaves to its caller: nothing when every
/// permission is granted, else the special-file check of the path.
enum OpenGrants<'a> {
  AllGranted(CheckedPath<'a>),
  Special(SpecialFilePathQueryDescriptor<'a>),
}

fn ignored_to_not_found(err: PermissionDeniedError) -> PermissionCheckError {
  #[cfg(target_arch = "wasm32")]
  fn not_found() -> std::io::Error {
    std::io::Error::new(
      std::io::ErrorKind::NotFound,
      "No such file or directory (os error 2)",
    )
  }

  #[cfg(all(not(windows), not(target_arch = "wasm32")))]
  fn not_found() -> std::io::Error {
    std::io::Error::from_raw_os_error(libc::ENOENT)
  }

  #[cfg(windows)]
  fn not_found() -> std::io::Error {
    std::io::Error::from_raw_os_error(
      windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32,
    )
  }

  if err.state == PermissionState::Ignored {
    PermissionCheckError::Io(not_found())
  } else {
    PermissionCheckError::PermissionDenied(err)
  }
}

impl PermissionCheckError {
  pub fn kind(&self) -> std::io::ErrorKind {
    match self {
      PermissionCheckError::PermissionDenied(_) => std::io::ErrorKind::Other,
      PermissionCheckError::InvalidFilePath(_) => std::io::ErrorKind::Other,
      PermissionCheckError::NetDescriptorForUrlParse(_)
      | PermissionCheckError::HostParse(_)
      | PermissionCheckError::SysDescriptorParse(_) => {
        std::io::ErrorKind::Other
      }
      PermissionCheckError::PathResolve(e) => e.kind(),
      PermissionCheckError::Io(e) => e.kind(),
    }
  }

  pub fn into_io_error(self) -> std::io::Error {
    match self {
      Self::PermissionDenied(_)
      | Self::InvalidFilePath(_)
      | Self::NetDescriptorForUrlParse(_)
      | Self::SysDescriptorParse(_)
      | Self::HostParse(_) => {
        std::io::Error::new(self.kind(), format!("{}", self))
      }
      Self::PathResolve(e) => e.into_io_error(),
      Self::Io(e) => e,
    }
  }
}

/// Addresses a host resolved to, keyed by the host and port asked about.
type ResolvedHostsCache = Arc<Mutex<HashMap<(String, u16), Vec<IpAddr>>>>;

/// Wrapper struct for `Permissions` that can be shared across threads.
///
/// We need a way to have internal mutability for permissions as they might get
/// passed to a future that will prompt the user for permission (and in such
/// case might need to be mutated). Also for the Web Worker API we need a way
/// to send permissions to a new thread.
#[derive(Clone, Debug)]
pub struct PermissionsContainer {
  descriptor_parser: Arc<dyn PermissionDescriptorParser>,
  inner: Arc<Mutex<Permissions>>,
  /// denext: see [`PermissionsContainer::open_scope`].
  #[cfg(unix)]
  open_scopes: Arc<Mutex<OpenScopeCache>>,
  /// Hosts already resolved for the import deny check. See
  /// [`PermissionsContainer::resolve_host`].
  resolved_import_hosts: ResolvedHostsCache,
}

/// denext: [`linux_special_read_sys_kind`] for the path as written, held
/// only when the path the kernel reaches (its symlinks resolved) is in the same
/// class: `/sys/devices/system/cpu/cpu0/node0` is a link to
/// `/sys/devices/system/node/node0`, and `cpuN/{subsystem,firmware_node,
/// driver}` lead elsewhere in sysfs, so the written path alone would let
/// `--allow-sys=cpus` reach attributes no class maps. `/proc/self` and
/// `/proc/thread-self` resolve to `/proc/<own pid>` and
/// `/proc/<own pid>/task/<tid>`, which stay `processInfo`. A path that can't be
/// resolved (missing, or no permission) is in no class.
///
/// The open then follows the written path again. That can't reach anything
/// else: every link on these paths is made by the kernel (procfs and sysfs
/// take no `symlink(2)` from anyone, root included), the classes never name a
/// per-process link (`cwd`, `root`, `exe`, `fd/*`, `map_files` are excluded),
/// and the one value that differs between the two walks, a pid, is either this
/// process's own (it can't be reused while the process lives, and only its own
/// threads are under its `task/`) or another process's listing file, which is
/// `processes` whatever process it names. Remounting `/proc` or `/sys` needs
/// privileges this check can't hold against anyway.
#[allow(
  clippy::disallowed_methods,
  reason = "procfs / sysfs links are resolved by the kernel, which sys_traits doesn't abstract"
)]
fn linux_special_read_sys_kind_checked(path: &Path) -> Option<&'static str> {
  let own_pid = proc_self_pid();
  let resolved = std::fs::canonicalize(path).ok()?;
  linux_special_read_sys_kind_resolved(path, &resolved, own_pid)
}

/// denext: this process's pid as the mounted `/proc` numbers it (the target
/// of its `self` link). That is the number `/proc/<pid>` paths are compared
/// with: under a `/proc` that belongs to another pid namespace,
/// `getpid()` is a different number (or names another process there).
/// `None` when the link can't be read, and then no number is this process.
#[allow(
  clippy::disallowed_methods,
  reason = "procfs links are resolved by the kernel, which sys_traits doesn't abstract"
)]
fn proc_self_pid() -> Option<u32> {
  std::fs::read_link("/proc/self")
    .ok()?
    .to_str()?
    .parse()
    .ok()
}

/// The class of `path` when `resolved` (`path` with its links resolved) is in
/// the same one, else `None`.
fn linux_special_read_sys_kind_resolved(
  path: &Path,
  resolved: &Path,
  own_pid: Option<u32>,
) -> Option<&'static str> {
  let kind = linux_special_read_sys_kind(path, own_pid)?;
  (linux_special_read_sys_kind(resolved, own_pid) == Some(kind)).then_some(kind)
}

/// denext: the `--allow-sys` name that grants *reading* a Linux `/proc` or
/// `/sys` path (with the read grant on the path, which the caller checks), or
/// `None` when the path stays behind `--allow-all` (writes never come here).
/// `path` is absolute and lexically normalized, as `check_special_file` gets
/// it (the `/proc` and `/sys` trees are not canonicalized, so `..` was
/// removed by name and the path is opened as written).
///
/// - System information, the data the matching APIs already gate:
///   `/proc/{cpuinfo,stat}` and `/sys/devices/system/cpu/**` → `cpus`;
///   `/proc/meminfo` → `systemMemoryInfo`; `/proc/loadavg` → `loadavg`;
///   `/proc/uptime` → `osUptime`; `/proc/version` → `osRelease`; a cgroup
///   limit or usage file (`/sys/fs/cgroup/**/<controller>.{max,current}`) →
///   `systemMemoryInfo` for `memory.*`, `cpus` for `cpu.*` / `cpuset.*`,
///   `processes` for `pids.*`.
/// - This process (`/proc/self`, `/proc/thread-self`, `/proc/<own pid>`, and
///   `task/<tid>/` under the first and the last) →
///   `processInfo` for `status`, `stat`, `statm`, `maps`, `cgroup`, `limits`,
///   `cmdline`, `comm`.
/// - Any other process's read-only listing (`/proc` itself, and
///   `/proc/<pid>/{stat,status,cmdline,comm}` with `task/<tid>/` too) →
///   `processes`. A number is this process only when it is `own_pid` (see
///   [`proc_self_pid`]); a thread id of this process counts as another
///   process (the narrower rule).
///
/// `processInfo` and `processes` take effect only when named
/// ([`SysDescriptor::is_named_only`]); a bare `--allow-sys` grants the
/// system-information classes only.
/// - Everything else (`mem`, `root`, `cwd`, `exe`, `fd/*`, `map_files`,
///   `environ` (which the caller holds to every permission), `/proc/sys`, the
///   rest of `/sys`, devices) → `None`.
fn linux_special_read_sys_kind(
  path: &Path,
  own_pid: Option<u32>,
) -> Option<&'static str> {
  use std::path::Component;
  let mut parts = Vec::new();
  for component in path.components() {
    match component {
      Component::RootDir => {}
      Component::Normal(name) => parts.push(name.to_str()?),
      // `..` or a prefix: not a normalized absolute path. (`components()`
      // drops `.`.)
      _ => return None,
    }
  }
  let is_number =
    |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
  match parts.as_slice() {
    ["proc"] => Some("processes"),
    ["proc", "cpuinfo" | "stat"] => Some("cpus"),
    ["proc", "meminfo"] => Some("systemMemoryInfo"),
    ["proc", "loadavg"] => Some("loadavg"),
    ["proc", "uptime"] => Some("osUptime"),
    ["proc", "version"] => Some("osRelease"),
    ["proc", who, rest @ ..] => {
      let own = match *who {
        "self" | "thread-self" => true,
        pid if is_number(pid) => {
          own_pid.is_some() && pid.parse::<u32>().ok() == own_pid
        }
        _ => return None,
      };
      let file = match rest {
        [file] => *file,
        // `thread-self` is already a task directory.
        ["task", tid, file] if *who != "thread-self" && is_number(tid) => *file,
        _ => return None,
      };
      match file {
        "status" | "stat" | "statm" | "maps" | "cgroup" | "limits"
        | "cmdline" | "comm"
          if own =>
        {
          Some("processInfo")
        }
        "stat" | "status" | "cmdline" | "comm" => Some("processes"),
        _ => None,
      }
    }
    ["sys", "devices", "system", "cpu", ..] => Some("cpus"),
    ["sys", "fs", "cgroup", .., file] => {
      let (controller, _) = file.split_once('.')?;
      let (_, suffix) = file.rsplit_once('.')?;
      if suffix != "max" && suffix != "current" {
        return None;
      }
      match controller {
        "memory" => Some("systemMemoryInfo"),
        "cpu" | "cpuset" => Some("cpus"),
        "pids" => Some("processes"),
        _ => None,
      }
    }
    _ => None,
  }
}

impl PermissionsContainer {
  pub fn new(
    descriptor_parser: Arc<dyn PermissionDescriptorParser>,
    perms: Permissions,
  ) -> Self {
    Self {
      descriptor_parser,
      inner: Arc::new(Mutex::new(perms)),
      #[cfg(unix)]
      open_scopes: Default::default(),
      resolved_import_hosts: Default::default(),
    }
  }

  pub fn deep_clone(&self) -> PermissionsContainer {
    Self {
      descriptor_parser: self.descriptor_parser.clone(),
      inner: Arc::new(Mutex::new(self.inner.lock().clone())),
      #[cfg(unix)]
      open_scopes: Default::default(),
      resolved_import_hosts: Default::default(),
    }
  }

  /// Creates an independent snapshot with user prompting disabled.
  ///
  /// Existing grants and denials are preserved, but the snapshot does not
  /// observe later permission changes. Permission brokers are still consulted
  /// when the snapshot is checked.
  pub fn deep_clone_without_prompt(&self) -> PermissionsContainer {
    let mut permissions = self.inner.lock().clone();
    permissions.disable_prompting();
    Self {
      descriptor_parser: self.descriptor_parser.clone(),
      inner: Arc::new(Mutex::new(permissions)),
      #[cfg(unix)]
      open_scopes: Default::default(),
      resolved_import_hosts: Default::default(),
    }
  }

  pub fn allow_all(
    descriptor_parser: Arc<dyn PermissionDescriptorParser>,
  ) -> Self {
    Self::new(descriptor_parser, Permissions::allow_all())
  }

  /// denext: the `--clean-run-env` pass-through list when a spawned program
  /// gets a minimal environment, `None` when it inherits the whole one. See
  /// [`PermissionsOptions::clean_run_env`].
  pub fn clean_run_env(&self) -> Option<Vec<String>> {
    self.inner.lock().clean_run_env.clone()
  }

  pub fn create_child_permissions(
    &self,
    child_permissions_arg: ChildPermissionsArg,
  ) -> Result<PermissionsContainer, ChildPermissionError> {
    let mut worker_perms = Permissions::none_without_prompt();
    // Only a worker that inherits every permission keeps the parent's say
    // over a self-fork (DENEXT.md item 434): a fork starts with the
    // permissions the program was built with, more than a narrowed worker's.
    let inherits_all = child_permissions_arg == ChildPermissionsArg::inherit();

    let mut inner = self.inner.lock();

    // WARNING: When adding a permission here, ensure it is handled
    // in the worker_perms.all block above
    // denext: a worker's read / write scope also covers its resolved
    // location (see `ResolvedScope`), but only where the parent's own grants
    // reach that location: a scope through a symlink that leads outside what
    // the parent may access is not widened (the worker gets what the parent
    // has there), so it can't be an escalation.
    let parent_read = matches!(
      child_permissions_arg.read,
      ChildUnaryPermissionArg::GrantedList(_)
    )
    .then(|| inner.read.clone());
    let parent_write = matches!(
      child_permissions_arg.write,
      ChildUnaryPermissionArg::GrantedList(_)
    )
    .then(|| inner.write.clone());
    worker_perms.read = inner.read.create_child_permissions(
      child_permissions_arg.read,
      |text| {
        let desc = self.descriptor_parser.parse_read_descriptor(text)?.0;
        let resolved = self.descriptor_parser.resolve_allow_scope(&desc);
        let desc = desc.with_resolved(resolved);
        let desc = match (desc.resolved_query(), &parent_read) {
          (Some(query), Some(parent))
            if parent.query(Some(&query.clone().into_read()))
              != PermissionState::Granted =>
          {
            desc.with_resolved(None)
          }
          _ => desc,
        };
        Ok::<_, PathResolveError>(Some(ReadDescriptor(desc)))
      },
    )?;
    worker_perms.write = inner.write.create_child_permissions(
      child_permissions_arg.write,
      |text| {
        let desc = self.descriptor_parser.parse_write_descriptor(text)?.0;
        let resolved = self.descriptor_parser.resolve_allow_scope(&desc);
        let desc = desc.with_resolved(resolved);
        let desc = match (desc.resolved_query(), &parent_write) {
          (Some(query), Some(parent))
            if parent.query(Some(&query.clone().into_write()))
              != PermissionState::Granted =>
          {
            desc.with_resolved(None)
          }
          _ => desc,
        };
        Ok::<_, PathResolveError>(Some(WriteDescriptor(desc)))
      },
    )?;
    worker_perms.import = inner.import.create_child_permissions(
      child_permissions_arg.import,
      |text| {
        Ok::<_, NetDescriptorParseError>(Some(
          self.descriptor_parser.parse_import_descriptor(text)?,
        ))
      },
    )?;
    // The `ChildPermissionsArg` API only exposes a single `net` key — there is
    // no separate `net-connect` / `net-listen` knob — so the child's `net` arg
    // is routed to exactly one model, matching the parent's. Routing it to both
    // the legacy and directional fields would let a child re-enable a direction
    // the parent split off: in directional mode a `net: [...]` child would
    // populate the legacy `net` field, and the child's `check_net_*` dispatch
    // (which keys off the directional fields) would then ignore the parent's
    // connect/listen split entirely. So:
    //   - legacy parent  -> route to legacy `net`, leave directional empty;
    //   - directional parent -> route to BOTH directional fields (each clamped
    //     against the matching parent direction), leave legacy `net` empty.
    // The directional clamp means `net: ["host"]` only succeeds if the parent
    // permits *both* connect and listen to `host`; that is stricter than the
    // legacy model but never an escalation.
    let parent_directional = inner.net_directional_active();
    worker_perms.net_directional = parent_directional;
    // A worker spawns with the same environment rule as its parent.
    worker_perms.clean_run_env = inner.clean_run_env.clone();
    let (legacy_arg, directional_arg) = if parent_directional {
      (
        ChildUnaryPermissionArg::NotGranted,
        child_permissions_arg.net.clone(),
      )
    } else {
      (
        child_permissions_arg.net.clone(),
        ChildUnaryPermissionArg::NotGranted,
      )
    };
    worker_perms.net =
      inner.net.create_child_permissions(legacy_arg, |text| {
        Ok::<_, NetDescriptorParseError>(Some(
          self.descriptor_parser.parse_net_descriptor(text)?,
        ))
      })?;
    worker_perms.net_connect = inner.net_connect.create_child_permissions(
      directional_arg.clone(),
      |text| {
        Ok::<_, NetDescriptorParseError>(Some(
          self
            .descriptor_parser
            .parse_net_descriptor(text)?
            .into_connect(),
        ))
      },
    )?;
    worker_perms.net_listen =
      inner
        .net_listen
        .create_child_permissions(directional_arg, |text| {
          Ok::<_, NetDescriptorParseError>(Some(
            self
              .descriptor_parser
              .parse_net_descriptor(text)?
              .into_listen(),
          ))
        })?;
    worker_perms.env = inner.env.create_child_permissions(
      child_permissions_arg.env,
      |text| {
        Ok::<_, EnvDescriptorParseError>(Some(
          self.descriptor_parser.parse_env_descriptor(text)?,
        ))
      },
    )?;
    let parse_sys = |text: &str| {
      Ok::<_, SysDescriptorParseError>(Some(
        self.descriptor_parser.parse_sys_descriptor(text)?,
      ))
    };
    worker_perms.sys = if inner.all_allowed_unscoped() {
      // denext: under --allow-all a worker may also be given the sys names
      // a bare grant leaves out (`SysDescriptor::is_named_only`), but not
      // one a deny holds. Nothing prompts here, so the parent's own state
      // needs no update.
      let mut parent_sys = inner.sys.clone();
      for name in ["processInfo", "processes"] {
        let desc = SysDescriptor(name.to_string());
        if inner.allow_all_grants_named_only(&desc) {
          parent_sys.insert_granted(Some(&desc));
        }
      }
      parent_sys
        .create_child_permissions(child_permissions_arg.sys, parse_sys)?
    } else {
      inner
        .sys
        .create_child_permissions(child_permissions_arg.sys, parse_sys)?
    };
    worker_perms.self_fork = inner.self_fork && inherits_all;
    worker_perms.run = inner.run.create_child_permissions(
      child_permissions_arg.run,
      |text| match self.descriptor_parser.parse_allow_run_descriptor(text)? {
        AllowRunDescriptorParseResult::Unresolved(_) => {
          Ok::<_, RunDescriptorParseError>(None)
        }
        AllowRunDescriptorParseResult::Descriptor(desc) => Ok(Some(desc)),
      },
    )?;
    worker_perms.ffi = inner.ffi.create_child_permissions(
      child_permissions_arg.ffi,
      |text| {
        Ok::<_, PathResolveError>(Some(
          self.descriptor_parser.parse_ffi_descriptor(text)?,
        ))
      },
    )?;
    worker_perms.midi = inner
      .midi
      .create_child_permissions(child_permissions_arg.midi, |text| {
        MidiDescriptor::parse(text).map(Some)
      })?;

    Ok(PermissionsContainer::new(
      self.descriptor_parser.clone(),
      worker_perms,
    ))
  }

  #[inline(always)]
  pub fn check_specifier(
    &self,
    specifier: &Url,
    kind: CheckSpecifierKind,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    match specifier.scheme() {
      "file" => {
        let path = url_to_file_path(specifier).map_err(|_| {
          PermissionCheckError::InvalidFilePath(specifier.clone())
        })?;
        let is_windows_network_path = is_windows_network_path(&path);
        if is_windows_network_path {
          // Loading code from a network share reaches the host the path
          // names, so it is an import from that host: denied unless
          // `--allow-import` covers it, for every kind, roots included (a
          // worker's root is chosen by code). The read checks below still
          // apply on top of this.
          check_windows_network_import_host(&mut inner.import, &path)?;
        }

        if inner.read.is_allow_all() {
          if kind == CheckSpecifierKind::Dynamic || is_windows_network_path {
            write_audit(ReadQueryDescriptor::flag_name(), specifier);
          }

          return Ok(());
        }
        if kind != CheckSpecifierKind::Dynamic
          && (kind == CheckSpecifierKind::StaticRoot
            || !is_windows_network_path)
        {
          return Ok(());
        }

        inner
          .read
          .check(
            // a file: specifier will always go to absolute
            &PathQueryDescriptor::new_known_absolute(Cow::Borrowed(&path))
              .into_read(),
            Some("import()"),
          )
          .map_err(ignored_to_not_found)?;
        // denext: the module is then read by name, links followed: the
        // resolved path is checked too, as `check_open` checks a read's
        // (`check_resolved_path`). A path that doesn't resolve is left to
        // the load, which reports it.
        drop(inner);
        if let Ok(query) = self
          .descriptor_parser
          .parse_path_query(Cow::Borrowed(&path))
        {
          let given = query.path.to_path_buf();
          if let Ok(resolved) =
            self.descriptor_parser.parse_special_file_descriptor(query)
            && resolved.canonicalized
          {
            self.check_resolved_path(
              &given,
              &resolved.path,
              OpenAccessKind::Read,
              Some("import()"),
            )?;
          }
        }
        Ok(())
      }
      "data" => Ok(()),
      "blob" => Ok(()),
      _ => {
        if inner.import.is_allow_all() {
          write_audit(ImportDescriptor::flag_name(), specifier);

          return Ok(()); // avoid allocation below
        }

        let desc = self
          .descriptor_parser
          .parse_import_descriptor_from_url(specifier)?;
        inner.import.check(&desc, Some("import()"))?;
        drop(inner); // the resolved check takes the lock itself, around a DNS lookup
        self.check_import_resolved_host(specifier)
      }
    }
  }

  #[must_use = "the resolved return value to mitigate time-of-check to time-of-use issues"]
  #[inline(always)]
  pub fn check_open<'a>(
    &self,
    path: Cow<'a, Path>,
    access_kind: OpenAccessKind,
    api_name: Option<&str>,
  ) -> Result<CheckedPath<'a>, PermissionCheckError> {
    self.check_open_with_requested(path, access_kind, None, api_name)
  }

  /// denext: checks a file that is already open by where it really is: the
  /// check `check_open` makes of a path, made of the object the descriptor
  /// holds. An operation that can't open through the race-safe opens
  /// (`checked_open`) checks its path, opens it, then calls this before it
  /// reads or hands out anything: a symlink swapped in between the check
  /// and the open leads to a file that is refused here, and the caller
  /// drops the descriptor. For reads only: an open that creates or
  /// truncates has changed the file before this runs.
  ///
  /// A file unlinked since it was opened is refused (it can't be told
  /// from a swapped one). Where the system can't report a descriptor's
  /// path (Linux without `/proc`, platforms with no such query) nothing
  /// more is checked: the path check that came before stands alone, as it
  /// did before this existed.
  #[cfg(unix)]
  pub fn check_opened(
    &self,
    file: &impl std::os::fd::AsFd,
    access_kind: OpenAccessKind,
    api_name: Option<&str>,
  ) -> Result<(), PermissionCheckError> {
    match checked_open::opened_path(file.as_fd()) {
      checked_open::OpenedPath::At(path) => self
        .check_open(Cow::Owned(path), access_kind, api_name)
        .map(|_| ()),
      checked_open::OpenedPath::Unlinked => {
        Err(PermissionCheckError::Io(std::io::Error::new(
          std::io::ErrorKind::PermissionDenied,
          "the file was removed while it was being opened",
        )))
      }
      checked_open::OpenedPath::Unknown => Ok(()),
    }
  }

  /// denext: see the Unix `check_opened`; nothing more is checked here.
  #[cfg(not(unix))]
  pub fn check_opened<T>(
    &self,
    _file: &T,
    _access_kind: OpenAccessKind,
    _api_name: Option<&str>,
  ) -> Result<(), PermissionCheckError> {
    Ok(())
  }

  /// Only the special-file part of [`Self::check_open`] (`/proc/<pid>/environ`
  /// needs env access, `/proc/<pid>/mem` and the like need every
  /// permission), for a path reached some other way than through
  /// `check_open`: a `Deno.Root` reaches paths beneath its held directory
  /// without a per-path allow check, and checks each path it opens or stats
  /// here, both the path as resolved within the root and, after an open, the
  /// opened object's own location. With every permission granted it passes.
  pub fn check_special_file_at(
    &self,
    path: &Path,
    access_kind: OpenAccessKind,
    api_name: Option<&str>,
  ) -> Result<(), PermissionCheckError> {
    if self.inner.lock().all_granted() {
      return Ok(());
    }
    let path = self
      .descriptor_parser
      .parse_path_query(Cow::Borrowed(path))?;
    let special_path = if access_kind.is_no_follow() {
      SpecialFilePathQueryDescriptor::from_path_query_no_canonicalize(path)
    } else {
      self.descriptor_parser.parse_special_file_descriptor(path)?
    };
    self.check_special_file(special_path, access_kind, api_name)?;
    Ok(())
  }

  /// As `check_open()`, but permission error messages will anonymize the path
  /// by replacing it with the given `display`.
  #[must_use = "the resolved return value to mitigate time-of-check to time-of-use issues"]
  #[inline(always)]
  pub fn check_open_blind<'a>(
    &self,
    path: Cow<'a, Path>,
    access_kind: OpenAccessKind,
    display: &str,
    api_name: Option<&str>,
  ) -> Result<CheckedPath<'a>, PermissionCheckError> {
    self.check_open_with_requested(path, access_kind, Some(display), api_name)
  }

  /// `node:fs.existsSync()` / `node:fs.exists()`: as `check_open()` for a
  /// read, except that a special file the grants don't reach (`/proc`,
  /// `/dev`, `/sys`, Windows device paths, which need `--allow-all` or the
  /// whole env permission) is `Ok(None)` instead of an error, so the caller
  /// answers `false` as Node does. Every other refusal (a path outside the
  /// read grants, a deny scope, a refused prompt) is still an error.
  /// See https://github.com/denoland/deno/issues/37062.
  #[must_use = "the resolved return value to mitigate time-of-check to time-of-use issues"]
  pub fn check_exists<'a>(
    &self,
    path: Cow<'a, Path>,
    api_name: Option<&str>,
  ) -> Result<Option<CheckedPath<'a>>, PermissionCheckError> {
    let special_path = match self.check_open_grants(
      path,
      OpenAccessKind::Read,
      None,
      api_name,
    )? {
      OpenGrants::AllGranted(path) => return Ok(Some(path)),
      OpenGrants::Special(special_path) => special_path,
    };
    match self.check_special_file(special_path, OpenAccessKind::Read, api_name)
    {
      Ok(path) => Ok(Some(path)),
      Err(PermissionCheckError::PermissionDenied(_)) => Ok(None),
      Err(err) => Err(err),
    }
  }

  #[inline(always)]
  fn check_open_with_requested<'a>(
    &self,
    path: Cow<'a, Path>,
    access_kind: OpenAccessKind,
    blind_requested: Option<&str>,
    api_name: Option<&str>,
  ) -> Result<CheckedPath<'a>, PermissionCheckError> {
    match self.check_open_grants(
      path,
      access_kind,
      blind_requested,
      api_name,
    )? {
      OpenGrants::AllGranted(path) => Ok(path),
      OpenGrants::Special(special_path) => {
        let path =
          self.check_special_file(special_path, access_kind, api_name)?;
        Ok(self.with_open_scope(path, access_kind))
      }
    }
  }

  /// denext: `path`, checked for `access_kind`, with the scope its
  /// operation opens it in (see [`CheckedPath::open_scope`]).
  #[cfg_attr(
    not(unix),
    allow(
      unused_mut,
      unused_variables,
      reason = "the open scope is narrowed on unix only"
    )
  )]
  fn with_open_scope<'a>(
    &self,
    mut path: CheckedPath<'a>,
    access_kind: OpenAccessKind,
  ) -> CheckedPath<'a> {
    #[cfg(unix)]
    {
      path.scope = OpenScopeRef(self.open_scope(&path, access_kind));
    }
    path
  }

  /// denext: the scope an access of `access_kind` to `path` is opened in:
  /// the allow roots and denies of the read permission, the write
  /// permission, or both (a root of one inside a root of the other; every
  /// deny), as they are now. `None` when nothing narrows the access (it is
  /// granted everywhere and nothing is denied), when a permission broker
  /// decides instead, and for the kernel's own trees (`/dev`, Linux `/proc`
  /// and `/sys`: [`checked_open::opens_by_name`]), which the special-file
  /// check decides.
  ///
  /// The scopes are derived once and kept until the read or write
  /// permission changes (a prompt's answer, a revoke).
  #[cfg(unix)]
  fn open_scope(
    &self,
    path: &Path,
    access_kind: OpenAccessKind,
  ) -> Option<Arc<checked_open::OpenScope>> {
    if has_broker() || checked_open::opens_by_name(path) {
      return None;
    }
    let inner = self.inner.lock();
    let read = access_kind.is_read() && !inner.read.is_allow_all();
    let write = access_kind.is_write() && !inner.write.is_allow_all();
    if !read && !write {
      return None;
    }
    let stamp = (inner.read.scope_stamp(), inner.write.scope_stamp());
    let mut cache = self.open_scopes.lock();
    if cache.stamp != Some(stamp) {
      *cache = OpenScopeCache {
        stamp: Some(stamp),
        ..Default::default()
      };
    }
    // an access that reads and writes where only one of the two is
    // narrowed is held to that one
    let slot = match (read, write) {
      (true, false) => &mut cache.read,
      (false, true) => &mut cache.write,
      _ => &mut cache.read_write,
    };
    if let Some(scope) = slot {
      return Some(scope.clone());
    }
    let (roots, denies) = match (read, write) {
      (true, false) => inner.read.scope_paths(),
      (false, true) => inner.write.scope_paths(),
      _ => {
        let (read_roots, mut denies) = inner.read.scope_paths();
        let (write_roots, write_denies) = inner.write.scope_paths();
        denies.extend(write_denies);
        (
          checked_open::intersect_roots(read_roots, write_roots),
          denies,
        )
      }
    };
    // a scope that can't be built (a path that isn't absolute) holds
    // nothing: every open in it is refused
    let scope = checked_open::OpenScope::new(roots, denies)
      .unwrap_or_else(|_| checked_open::OpenScope::nothing());
    let scope = Arc::new(scope);
    *slot = Some(scope.clone());
    Some(scope)
  }

  /// denext: the denies an access of `access_kind` is held to, as paths
  /// (each scope as written and resolved): those of the read permission,
  /// the write permission or both, as they are now. For an operation held to
  /// a directory it opened itself (`Deno.openRoot`), whose allow is that
  /// directory.
  pub fn open_denies(&self, access_kind: OpenAccessKind) -> Vec<PathBuf> {
    let inner = self.inner.lock();
    let mut denies = Vec::new();
    if access_kind.is_read() {
      denies.extend(inner.read.scope_paths().1);
    }
    if access_kind.is_write() {
      denies.extend(inner.write.scope_paths().1);
    }
    denies
  }

  /// The grant half of `check_open()`: the read / write allow and deny
  /// scopes, for the path as given and as resolved. The special-file check
  /// on the returned descriptor is the caller's.
  #[inline(always)]
  fn check_open_grants<'a>(
    &self,
    path: Cow<'a, Path>,
    access_kind: OpenAccessKind,
    blind_requested: Option<&str>,
    api_name: Option<&str>,
  ) -> Result<OpenGrants<'a>, PermissionCheckError> {
    let path = {
      let mut inner = self.inner.lock();
      if inner.all_granted() {
        write_audit(ReadQueryDescriptor::flag_name(), &path);
        write_audit(WriteQueryDescriptor::flag_name(), &path);
        return Ok(OpenGrants::AllGranted(CheckedPath {
          path: PathWithRequested {
            path,
            requested: None,
          },
          canonicalized: false,
          scope: OpenScopeRef::default(),
        }));
      }
      let should_check_read =
        access_kind.is_read() && !inner.read.is_allow_all();
      let should_check_write =
        access_kind.is_write() && !inner.write.is_allow_all();
      let path_descriptor =
        self.descriptor_parser.parse_path_query(path.clone())?;
      let path_descriptor = match blind_requested {
        Some(display) => {
          path_descriptor.with_requested(format!("<{}>", display))
        }
        None => path_descriptor,
      };
      if !should_check_read && !should_check_write {
        write_audit(ReadQueryDescriptor::flag_name(), &path);
        write_audit(WriteQueryDescriptor::flag_name(), &path);
        drop(inner);
        path_descriptor
      } else {
        // Use partial-deny semantics here: the operations gated by
        // `check_open` (open, stat, lstat, readDir, readFile, writeFile, …)
        // act on a single path and do not recurse, so a deny scope that lies
        // *under* the queried path should not block the operation. The strict
        // `check` (which fails on partial denies inside the requested scope)
        // remains in use for recursive operations like `fs::remove_all`.
        let path = if should_check_read {
          let inner = &mut inner.read;
          let desc = path_descriptor.into_read();
          inner
            .check_partial(&desc, api_name)
            .map_err(ignored_to_not_found)?;
          desc.0
        } else {
          path_descriptor
        };
        if should_check_write {
          let inner = &mut inner.write;
          let desc = path.into_write();
          inner.check_partial(&desc, api_name)?;
          desc.0
        } else {
          path
        }
      }
    };

    let special_path = if access_kind.is_no_follow() {
      // Don't canonicalize: lstat/readlink/readdir need to operate on the
      // un-resolved path. The /proc, /dev, /sys prefix guard inside
      // `check_special_file` still fires when the caller-supplied path is
      // itself a kernel-magic location (e.g. `/proc/self/root/...`).
      // The kernel still follows the parent directories, so a symlinked
      // directory can point outside the allow scopes or into a deny scope:
      // re-check the path with its parent resolved.
      if self.needs_resolved_check(access_kind)
        && let Some(resolved) =
          self.descriptor_parser.resolve_no_follow_path(&path)?
      {
        self.check_resolved_path(
          &path.path,
          &resolved,
          access_kind,
          api_name,
        )?;
      }
      SpecialFilePathQueryDescriptor::from_path_query_no_canonicalize(path)
    } else {
      let given = self
        .needs_resolved_check(access_kind)
        .then(|| path.path.clone());
      let special_path =
        self.descriptor_parser.parse_special_file_descriptor(path)?;
      if special_path.canonicalized
        && let Some(given) = given
      {
        self.check_resolved_path(
          &given,
          &special_path.path,
          access_kind,
          api_name,
        )?;
      }
      special_path
    };
    Ok(OpenGrants::Special(special_path))
  }

  /// The no-follow write checks (`check_write_partial`, `check_write`) use the
  /// path as given, but the kernel follows its parent directories: re-check
  /// the path with its parent resolved against the allow and deny scopes.
  /// `recursive` also refuses a deny scope inside the resolved path, as
  /// `check_write` does for the path as given.
  fn check_no_follow_write_resolved(
    &self,
    desc: &WriteQueryDescriptor<'_>,
    recursive: bool,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    if !self.needs_resolved_check(OpenAccessKind::WriteNoFollow) {
      return Ok(());
    }
    let Some(resolved) =
      self.descriptor_parser.resolve_no_follow_path(&desc.0)?
    else {
      return Ok(());
    };
    if !recursive {
      return self.check_resolved_path(
        &desc.0.path,
        &resolved,
        OpenAccessKind::WriteNoFollow,
        Some(api_name),
      );
    }
    if resolved == desc.0.path {
      return Ok(());
    }
    self.check_write_resolved(&resolved, api_name)
  }

  /// The strict write check for a path the kernel resolved (a symlink
  /// followed to the place a change lands): the resolved path must lie
  /// within an `--allow-write` scope (or the scope's resolved location, see
  /// [`ResolvedScope`]), and is refused when a `--deny-write` scope covers it
  /// or lies inside it, as [`Self::check_write`] does for the path as given
  /// (denext, DENEXT.md 224 for the deny half, 286 for the allow half). The
  /// TOCTOU window of [`Self::check_resolved_path`] applies.
  pub fn check_write_resolved(
    &self,
    resolved: &Path,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    if self.inner.lock().write.is_allow_all() {
      return Ok(());
    }
    let resolved = self
      .descriptor_parser
      .parse_path_query(Cow::Borrowed(resolved))?
      .into_write();
    let mut inner = self.inner.lock();
    if inner.write.query(Some(&resolved)) != PermissionState::Granted
      || inner.write.is_partial_flag_denied(Some(&resolved))
    {
      inner.write.check(&resolved, Some(api_name))?;
    }
    Ok(())
  }

  /// Whether any read deny exists: a `--deny-read` or `--ignore-read`
  /// scope, or a read denied at a prompt. Without one,
  /// [`Self::check_read_not_denied`] refuses nothing.
  /// A number that changes whenever the read denies do (a read denied at a
  /// prompt adds one; nothing removes one), for caches of deny verdicts.
  pub fn read_deny_generation(&self) -> usize {
    let inner = self.inner.lock();
    let read = &inner.read;
    let denies = read
      .descriptors
      .inner
      .iter()
      .filter(|d| !matches!(d, UnaryPermissionDesc::Granted(_)))
      .count();
    denies * 8
      + usize::from(read.flag_denied_global) * 4
      + usize::from(read.flag_ignored_global) * 2
      + usize::from(read.prompt_denied_global)
  }

  pub fn has_read_deny_rules(&self) -> bool {
    let inner = self.inner.lock();
    let read = &inner.read;
    read.flag_denied_global
      || read.flag_ignored_global
      || read.prompt_denied_global
      || read.descriptors.has_any_denied_or_ignored()
  }

  /// The deny half of the read check alone: refuses `path` when a
  /// `--deny-read` or `--ignore-read` scope (or a read denied at a prompt)
  /// covers it, whatever the allow scopes say. For reads that are exempt
  /// from the allow scopes but never from a deny (a BYONM `node_modules`
  /// file, DENEXT.md item 435).
  pub fn check_read_not_denied(
    &self,
    path: &Path,
    api_name: Option<&str>,
  ) -> Result<(), PermissionCheckError> {
    if !self.has_read_deny_rules() {
      return Ok(());
    }
    let desc = self
      .descriptor_parser
      .parse_path_query(Cow::Owned(path.to_path_buf()))?
      .into_read();
    let mut inner = self.inner.lock();
    if matches!(
      inner.read.query(Some(&desc)),
      PermissionState::Denied | PermissionState::Ignored
    ) {
      inner
        .read
        .check_partial(&desc, api_name)
        .map_err(ignored_to_not_found)?;
    }
    Ok(())
  }

  /// Whether an access of `access_kind` needs the re-check of its resolved
  /// path: some kind of access it performs is not granted for every path
  /// (a scoped allow, a deny or ignore rule, prompting or a broker).
  fn needs_resolved_check(&self, access_kind: OpenAccessKind) -> bool {
    let inner = self.inner.lock();
    (access_kind.is_read() && !inner.read.is_allow_all())
      || (access_kind.is_write() && !inner.write.is_allow_all())
  }

  /// Re-checks an access against the path the kernel reaches: `resolved` is
  /// `given` with its symlinks (Windows junctions and other reparse points
  /// included) resolved, all of them for an access that follows the final
  /// link, the parent's for a no-follow one. The checks in
  /// `check_open_with_requested` use the path as given, so without this a
  /// symlink inside an allowed directory would reach a file outside every
  /// `--allow-*` scope (`--allow-read=/safe` and `/safe/link -> /etc/passwd`)
  /// or inside a `--deny-*` scope. The resolved path must be granted on its
  /// own: by an allow scope as written, by the resolved location of one
  /// ([`ResolvedScope`], which keeps `--allow-read=/tmp` working where `/tmp`
  /// is a link to `/private/tmp`), or by the user at a prompt, which names
  /// the resolved path. Only a deny that covers the resolved path itself
  /// refuses the access, matching the partial-deny semantics of those checks
  /// (a deny scope under a resolved directory does not block a non-recursive
  /// operation on it). (denext, DENEXT.md 69 for the deny half, 286 for the
  /// allow half.)
  ///
  /// TOCTOU: the check resolves the path, then the operation opens it by
  /// name. A symlink swapped in between (by this program, another process,
  /// or another user with write access to a directory on the path) is
  /// followed by the kernel without a new check. Closing that window needs
  /// the open itself to be confined (an fd-relative, `RESOLVE_BENEATH` style
  /// walk, or a broker that opens and hands back the descriptor); that is a
  /// later phase, not this check.
  fn check_resolved_path(
    &self,
    given: &Path,
    resolved: &Path,
    access_kind: OpenAccessKind,
    api_name: Option<&str>,
  ) -> Result<(), PermissionCheckError> {
    if resolved == given {
      // Nothing to resolve: the checks on the path as given cover it.
      return Ok(());
    }
    let resolved = self
      .descriptor_parser
      .parse_path_query(Cow::Owned(resolved.to_path_buf()))?;
    let mut inner = self.inner.lock();
    if access_kind.is_read() && !inner.read.is_allow_all() {
      let desc = resolved.clone().into_read();
      if inner.read.query(Some(&desc)) != PermissionState::Granted {
        inner
          .read
          .check_partial(&desc, api_name)
          .map_err(ignored_to_not_found)?;
      }
    }
    if access_kind.is_write() && !inner.write.is_allow_all() {
      let desc = resolved.into_write();
      if inner.write.query(Some(&desc)) != PermissionState::Granted {
        inner.write.check_partial(&desc, api_name)?;
      }
    }
    Ok(())
  }

  #[inline(always)]
  pub fn check_read_all(
    &self,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    self
      .inner
      .lock()
      .read
      .check_all(Some(api_name))
      .map_err(ignored_to_not_found)
  }

  #[inline(always)]
  pub fn query_read_all(&self) -> bool {
    self.inner.lock().read.query(None) == PermissionState::Granted
  }

  #[inline(always)]
  pub fn check_write_all(
    &self,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    self.inner.lock().write.check_all(Some(api_name))?;
    Ok(())
  }

  /// denext: whether write access is granted everywhere, without asking
  /// (the write twin of [`Self::query_read_all`]).
  #[inline(always)]
  pub fn query_write_all(&self) -> bool {
    self.inner.lock().write.query(None) == PermissionState::Granted
  }

  /// denext: whether every permission is granted (`--allow-all`), without
  /// an error to build: what [`Self::check_has_all_permissions`] asks.
  #[inline(always)]
  pub fn has_all_permissions(&self) -> bool {
    self.inner.lock().all_granted()
  }

  /// Checks the creation of a symlink at `link` pointing to `target`
  /// (`Deno.symlink()`, `node:fs.symlink`). That takes unscoped read and
  /// write, since a link's target is only resolved when it is traversed;
  /// inside a confined lifecycle-script jail (see [`set_jail_symlink_roots`])
  /// a link within the jail's write roots to a target within them passes
  /// with the scoped grants too. On refusal the unscoped check's error is
  /// returned.
  pub fn check_symlink(
    &self,
    target: &Path,
    link: &Path,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    self.check_symlink_with_jail_roots(
      JAIL_SYMLINK_ROOTS.get().map(|roots| roots.as_slice()),
      target,
      link,
      api_name,
    )
  }

  fn check_symlink_with_jail_roots(
    &self,
    jail_roots: Option<&[PathBuf]>,
    target: &Path,
    link: &Path,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let err = match self
      .check_write_all(api_name)
      .and_then(|()| self.check_read_all(api_name))
    {
      Ok(()) => return Ok(()),
      Err(err) => err,
    };
    match jail_roots {
      Some(roots)
        if self.jail_symlink_within_roots(roots, target, link, api_name) =>
      {
        Ok(())
      }
      _ => Err(err),
    }
  }

  /// Whether a symlink at `link` to `target` stays within `roots`: the link
  /// with its parent resolved, and the target resolved from that parent the
  /// way the kernel will (through existing links, a missing tail kept as
  /// named), both beneath a root, and both granted by this container
  /// (write for the link; read and write for the target).
  fn jail_symlink_within_roots(
    &self,
    roots: &[PathBuf],
    target: &Path,
    link: &Path,
    api_name: &str,
  ) -> bool {
    use std::path::Component;
    // `..` is folded against the (resolved) parent only while it leads the
    // target: after a name, that name may be a link the kernel follows
    // first, so folding it away would check a different place.
    let mut seen_name = false;
    for component in target.components() {
      match component {
        Component::ParentDir if seen_name => return false,
        Component::ParentDir | Component::CurDir => {}
        Component::Normal(_) => seen_name = true,
        Component::RootDir | Component::Prefix(_) => {}
      }
    }
    let within = |path: &Path| roots.iter().any(|root| path.starts_with(root));
    let parser = &self.descriptor_parser;
    let Ok(link_query) = parser.parse_path_query(Cow::Borrowed(link)) else {
      return false;
    };
    let Ok(Some(link_path)) = parser.resolve_no_follow_path(&link_query) else {
      return false;
    };
    let Some(link_parent) = link_path.parent() else {
      return false;
    };
    let Ok(target_query) =
      parser.parse_path_query(Cow::Owned(link_parent.join(target)))
    else {
      return false;
    };
    let Ok(target_path) = parser.parse_special_file_descriptor(target_query)
    else {
      return false;
    };
    if !target_path.canonicalized {
      return false;
    }
    let target_path = target_path.path.into_owned();
    // denext (DENEXT.md item 297): a target outside the roots passes only
    // when it is an existing program the script may read (node-gyp links
    // `build/node_gyp_bins/python3` to the system Python). The script can
    // already run any program it can read, so a link to one adds no reach;
    // writes through the link stay with the OS sandbox, which checks the
    // resolved path, as for every link.
    let target_ok = if within(&target_path) {
      self
        .check_open(
          Cow::Borrowed(target_path.as_path()),
          OpenAccessKind::ReadWrite,
          Some(api_name),
        )
        .is_ok()
    } else {
      parser.is_executable_file(&target_path)
        && self
          .check_open(
            Cow::Borrowed(target_path.as_path()),
            OpenAccessKind::Read,
            Some(api_name),
          )
          .is_ok()
    };
    within(&link_path)
      && target_ok
      && self
        .check_open(
          Cow::Owned(link_path),
          OpenAccessKind::WriteNoFollow,
          Some(api_name),
        )
        .is_ok()
  }

  #[inline(always)]
  pub fn check_write_partial<'a>(
    &self,
    path: Cow<'a, Path>,
    api_name: &str,
  ) -> Result<CheckedPath<'a>, PermissionCheckError> {
    let mut guard = self.inner.lock();
    let inner = &mut guard.write;
    if inner.is_allow_all() {
      write_audit(WriteQueryDescriptor::flag_name(), &path);
      Ok(CheckedPath {
        path: PathWithRequested {
          path,
          requested: None,
        },
        canonicalized: false,
        scope: OpenScopeRef::default(),
      })
    } else {
      let desc = self.descriptor_parser.parse_path_query(path)?.into_write();
      inner.check_partial(&desc, Some(api_name))?;
      drop(guard);
      self.check_no_follow_write_resolved(&desc, false, api_name)?;
      // skip checking for special permissions because we consider
      // write_partial as WriteNoFollow because it's only used for
      // fs::remove
      Ok(self.with_open_scope(
        CheckedPath {
          path: PathWithRequested {
            path: desc.0.path,
            requested: desc.0.requested.map(Cow::Owned),
          },
          canonicalized: false,
          scope: OpenScopeRef::default(),
        },
        OpenAccessKind::WriteNoFollow,
      ))
    }
  }

  /// Strict counterpart of [`Self::check_write_partial`]: every path below the
  /// query must be allowed. Use this for recursive write operations such as
  /// `fs::remove_all`, where a deny scope *inside* the requested tree must still
  /// block the operation. (`check_open` deliberately uses partial semantics, so
  /// recursive callers must not route through it.)
  #[inline(always)]
  pub fn check_write<'a>(
    &self,
    path: Cow<'a, Path>,
    api_name: &str,
  ) -> Result<CheckedPath<'a>, PermissionCheckError> {
    let mut guard = self.inner.lock();
    let inner = &mut guard.write;
    if inner.is_allow_all() {
      write_audit(WriteQueryDescriptor::flag_name(), &path);
      Ok(CheckedPath {
        path: PathWithRequested {
          path,
          requested: None,
        },
        canonicalized: false,
        scope: OpenScopeRef::default(),
      })
    } else {
      let desc = self.descriptor_parser.parse_path_query(path)?.into_write();
      inner.check(&desc, Some(api_name))?;
      drop(guard);
      self.check_no_follow_write_resolved(&desc, true, api_name)?;
      // skip checking for special permissions because this is treated as
      // WriteNoFollow (it's only used for the recursive `fs::remove` path)
      Ok(self.with_open_scope(
        CheckedPath {
          path: PathWithRequested {
            path: desc.0.path,
            requested: desc.0.requested.map(Cow::Owned),
          },
          canonicalized: false,
          scope: OpenScopeRef::default(),
        },
        OpenAccessKind::WriteNoFollow,
      ))
    }
  }

  #[inline(always)]
  pub fn check_run(
    &self,
    cmd: &RunQueryDescriptor,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    self.inner.lock().run.check(cmd, Some(api_name))?;
    Ok(())
  }

  #[inline(always)]
  pub fn check_run_all(
    &mut self,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    self.inner.lock().run.check_all(Some(api_name))?;
    Ok(())
  }

  #[inline(always)]
  pub fn query_run_all(&mut self, api_name: &str) -> bool {
    self.inner.lock().run.query_all(Some(api_name))
  }

  #[inline(always)]
  pub fn check_sys(
    &self,
    kind: &str,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let kind = self.descriptor_parser.parse_sys_descriptor(kind)?;
    let mut inner = self.inner.lock();
    // denext: `--allow-all` grants the names a bare --allow-sys leaves out
    // (next to a deny that doesn't name them, too).
    if inner.allow_all_grants_named_only(&kind) {
      return Ok(());
    }
    inner.sys.check(&kind, Some(api_name))?;
    Ok(())
  }

  #[inline(always)]
  pub fn check_env(&self, var: &str) -> Result<(), PermissionCheckError> {
    self.inner.lock().env.check(var, None)?;
    Ok(())
  }

  #[inline(always)]
  pub fn check_env_all(&self) -> Result<(), PermissionCheckError> {
    self.inner.lock().env.check_all()?;
    Ok(())
  }

  #[inline(always)]
  pub fn check_sys_all(&self) -> Result<(), PermissionCheckError> {
    self.inner.lock().sys.check_all()?;
    Ok(())
  }

  /// denext: Web MIDI access (`navigator.requestMIDIAccess`), with system
  /// exclusive messages when `sysex`. A refusal of `sysex` names
  /// `--allow-midi=sysex`, since a bare `--allow-midi` doesn't grant it.
  pub fn check_midi(
    &self,
    sysex: bool,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let result = self
      .inner
      .lock()
      .midi
      .check(midi_kind(sysex), Some(api_name));
    result.map_err(|mut err| {
      if sysex && err.custom_message.is_none() {
        let hint = if is_standalone() {
          "specify the required permissions during compilation using `deno compile --allow-midi=sysex`"
        } else {
          "run again with the --allow-midi=sysex flag"
        };
        err.custom_message = Some(format!("Requires {}, {hint}", err.access));
      }
      PermissionCheckError::from(err)
    })
  }

  pub fn query_midi(&self, sysex: bool) -> PermissionState {
    let inner = self.inner.lock();
    if inner.midi.is_allow_all() {
      return PermissionState::Granted;
    }
    inner.midi.query(midi_kind(sysex))
  }

  pub fn revoke_midi(&self, sysex: bool) -> PermissionState {
    self.lock_for_revoke().midi.revoke(midi_kind(sysex))
  }

  pub fn request_midi(&self, sysex: bool) -> PermissionState {
    self.inner.lock().midi.request(midi_kind(sysex))
  }

  #[inline(always)]
  pub fn check_ffi_all(&self) -> Result<(), PermissionCheckError> {
    self.inner.lock().ffi.check_all()?;
    Ok(())
  }

  #[inline(always)]
  pub fn check_has_all_permissions(
    &self,
    context_path: &Path,
  ) -> Result<(), PermissionCheckError> {
    let inner = self.inner.lock();
    if inner.all_granted() {
      Ok(())
    } else {
      let display_name = format_display_name(context_path.to_string_lossy());
      Err(
        PermissionState::permission_denied_error(
          "all",
          Some(display_name.as_ref()),
          PermissionState::Denied,
        )
        .into(),
      )
    }
  }

  /// Checks special file access, returning the failed permission type if
  /// not successful.
  #[must_use = "the resolved return value to mitigate time-of-check to time-of-use issues"]
  pub fn check_special_file<'a>(
    &self,
    path: SpecialFilePathQueryDescriptor<'a>,
    access_kind: OpenAccessKind,
    api_name: Option<&str>,
  ) -> Result<CheckedPath<'a>, PermissionCheckError> {
    let requested = path.requested;
    let canonicalized = path.canonicalized;
    let path = path.path;

    // Safe files with no major additional side-effects.
    if cfg!(unix)
      && (path == OsStr::new("/dev/random")
        || path == OsStr::new("/dev/urandom")
        || path == OsStr::new("/dev/zero")
        || path == OsStr::new("/dev/null"))
    {
      return Ok(CheckedPath {
        path: PathWithRequested {
          path,
          requested: requested.map(Cow::Owned),
        },
        canonicalized,
        scope: OpenScopeRef::default(),
      });
    }

    // We allow /dev/tty access specifically for checking isatty() or reading input,
    // but we BLOCK write access to prevent permission prompt spoofing attacks.
    if cfg!(unix) && path == OsStr::new("/dev/tty") && !access_kind.is_write() {
      return Ok(CheckedPath {
        path: PathWithRequested {
          path,
          requested: requested.map(Cow::Owned),
        },
        canonicalized,
        scope: OpenScopeRef::default(),
      });
    }

    /// We'll allow opening /proc/self/fd/{n} without additional permissions under the following conditions:
    ///
    /// 1. n > 2. This allows for opening bash-style redirections, but not stdio
    /// 2. the fd referred to by n is a pipe
    #[cfg(unix)]
    fn is_fd_file_is_pipe(path: &Path) -> bool {
      if let Some(fd) = path.file_name()
        && let Ok(s) = std::str::from_utf8(fd.as_encoded_bytes())
        && let Ok(n) = s.parse::<i32>()
        && n > 2
      {
        // SAFETY: This is proper use of the stat syscall
        unsafe {
          let mut stat = std::mem::zeroed::<libc::stat>();
          if libc::fstat(n, &mut stat as _) == 0
            && ((stat.st_mode & libc::S_IFMT) & libc::S_IFIFO) != 0
          {
            return true;
          }
        };
      }
      false
    }

    // On unixy systems, we allow opening /dev/fd/XXX for valid FDs that
    // are pipes.
    #[cfg(unix)]
    if path.starts_with("/dev/fd") && is_fd_file_is_pipe(&path) {
      return Ok(CheckedPath {
        path: PathWithRequested {
          path,
          requested: requested.map(Cow::Owned),
        },
        canonicalized,
        scope: OpenScopeRef::default(),
      });
    }

    if cfg!(target_os = "linux") {
      // On Linux, we also allow opening /proc/self/fd/XXX for valid FDs that
      // are pipes.
      #[cfg(unix)]
      if path.starts_with("/proc/self/fd") && is_fd_file_is_pipe(&path) {
        return Ok(CheckedPath {
          path: PathWithRequested {
            path,
            requested: requested.map(Cow::Owned),
          },
          canonicalized,
          scope: OpenScopeRef::default(),
        });
      }
      if path.starts_with("/dev")
        || path.starts_with("/proc")
        || path.starts_with("/sys")
      {
        // denext: a process's environment block is a control surface: it
        // takes every permission with no deny, as any other. (Upstream's
        // `path.ends_with("/environ")` sent it to `--allow-env`, but
        // `Path::ends_with` matches whole components, so it held for the
        // path `/environ` alone and every `/proc/<pid>/environ` fell through
        // to the check below.) Kept that way on purpose: `--allow-env`
        // would reach another process's block too, say an installer's
        // tokens from a lifecycle script whose own environment was scrubbed.
        if path.file_name() == Some(OsStr::new("environ")) {
          self.check_has_all_permissions(&path)?;
        } else if path.starts_with("/proc/pressure/") {
          // Allow /proc/pressure/* files with just --allow-read since they are
          // read-only system monitoring files that only expose performance metrics
        } else if let Some(kind) = (!access_kind.is_write())
          .then(|| linux_special_read_sys_kind_checked(&path))
          .flatten()
        {
          // denext: the read grant on the path was checked by the caller; the
          // information it exposes is what this --allow-sys name gates.
          self.check_sys(kind, api_name.unwrap_or("Deno.open()"))?;
        } else {
          self.check_has_all_permissions(&path)?;
        }
      }
    } else if cfg!(unix) {
      if path.starts_with("/dev") {
        self.check_has_all_permissions(&path)?;
      }
    } else if cfg!(target_os = "windows") {
      // \\.\nul is allowed
      let s = path.as_os_str().as_encoded_bytes();
      if s.eq_ignore_ascii_case(br#"\\.\nul"#) {
        return Ok(CheckedPath {
          path: PathWithRequested {
            path,
            requested: requested.map(Cow::Owned),
          },
          canonicalized,
          scope: OpenScopeRef::default(),
        });
      }

      fn is_normalized_windows_drive_path(path: &Path) -> bool {
        let s = path.as_os_str().as_encoded_bytes();
        if s.starts_with(br#"\\"#) {
          // \\?\X:\
          if s.starts_with(br#"\\?\"#) && s.len() >= 7 {
            s[4].is_ascii_alphabetic() && s[5] == b':' && s[6] == b'\\'
          } else {
            false
          }
        } else {
          // the input path was normalized with strip_unc_prefix, so it's a
          // normalized windows drive path
          true
        }
      }

      // If this is a normalized drive path, accept it
      if !is_normalized_windows_drive_path(&path) {
        self.check_has_all_permissions(&path)?;
      }
    } else {
      unimplemented!()
    }
    Ok(CheckedPath {
      path: PathWithRequested {
        path,
        requested: requested.map(Cow::Owned),
      },
      canonicalized,
      scope: OpenScopeRef::default(),
    })
  }

  /// Outbound-connection net permission check from a URL (e.g. `fetch`, `new
  /// WebSocket`). Consults the legacy `--allow-net`/`--deny-net` permission
  /// when populated, otherwise the direction-specific
  /// `--allow-net-connect`/`--deny-net-connect` permission. The legacy and
  /// new flag forms are mutually exclusive at the CLI level, so at most one
  /// of the two is configured at a time.
  #[inline(always)]
  pub fn check_net_connect_url(
    &mut self,
    url: &Url,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    if !inner.net_directional_active() {
      audit_and_skip_check_if_is_permission_fully_granted!(
        inner.net,
        NetDescriptor::flag_name(),
        url
      );
      let desc = self.descriptor_parser.parse_net_descriptor_from_url(url)?;
      inner.net.check(&desc, Some(api_name))?;
      inner.check_connect_unspecified_deny(&desc)?;
      return Ok(());
    }
    audit_and_skip_check_if_is_permission_fully_granted!(
      inner.net_connect,
      NetConnectDescriptor::flag_name(),
      url
    );
    let desc = self
      .descriptor_parser
      .parse_net_descriptor_from_url(url)?
      .into_connect();
    inner.net_connect.check(&desc, Some(api_name))?;
    inner.check_connect_unspecified_deny(&desc.0)?;
    Ok(())
  }

  /// Outbound-connection net permission check from a (host, port) pair.
  ///
  /// Used by every op that needs to "talk to" an address: `Deno.connect`,
  /// `Deno.connectTls`, `Deno.connectQuic`, `Deno.DatagramConn.send`,
  /// `Deno.resolveDns`, `fetch`, the WebSocket constructor, the Node compat
  /// `net`/`dns`/`dgram` shims, etc.
  #[inline(always)]
  pub fn check_net_connect<T: AsRef<str>>(
    &mut self,
    host: &(T, Option<u16>),
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    if !inner.net_directional_active() {
      let legacy = &mut inner.net;
      audit_and_skip_check_if_is_permission_fully_granted!(
        legacy,
        NetDescriptor::flag_name(),
        {
          let hostname = Host::parse_for_query(host.0.as_ref())?;
          let descriptor = NetDescriptor(hostname, host.1.map(Into::into));
          descriptor.display_name().into_owned()
        }
      );
      let hostname = Host::parse_for_query(host.0.as_ref())?;
      let descriptor = NetDescriptor(hostname, host.1.map(Into::into));
      legacy.check(&descriptor, Some(api_name))?;
      inner.check_connect_unspecified_deny(&descriptor)?;
      return Ok(());
    }
    let connect = &mut inner.net_connect;
    audit_and_skip_check_if_is_permission_fully_granted!(
      connect,
      NetConnectDescriptor::flag_name(),
      {
        let hostname = Host::parse_for_query(host.0.as_ref())?;
        let descriptor = NetDescriptor(hostname, host.1.map(Into::into));
        descriptor.display_name().into_owned()
      }
    );
    let hostname = Host::parse_for_query(host.0.as_ref())?;
    let descriptor =
      NetConnectDescriptor(NetDescriptor(hostname, host.1.map(Into::into)));
    connect.check(&descriptor, Some(api_name))?;
    inner.check_connect_unspecified_deny(&descriptor.0)?;
    Ok(())
  }

  /// Inbound-listener net permission check from a (host, port) pair.
  ///
  /// Used by `Deno.listen`, `Deno.listenTls`, `Deno.serve`,
  /// `Deno.listenDatagram`, `Deno.QuicEndpoint`, the Node compat
  /// `net.listen`, `dgram.createSocket`, `inspector.open`, etc.
  #[inline(always)]
  pub fn check_net_listen<T: AsRef<str>>(
    &mut self,
    host: &(T, Option<u16>),
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    if !inner.net_directional_active() {
      let legacy = &mut inner.net;
      audit_and_skip_check_if_is_permission_fully_granted!(
        legacy,
        NetDescriptor::flag_name(),
        {
          let hostname = Host::parse_for_query(host.0.as_ref())?;
          let descriptor = NetDescriptor(hostname, host.1.map(Into::into));
          descriptor.display_name().into_owned()
        }
      );
      let hostname = Host::parse_for_query(host.0.as_ref())?;
      let descriptor = NetDescriptor(hostname, host.1.map(Into::into));
      legacy.check(&descriptor, Some(api_name))?;
      return Ok(());
    }
    let listen = &mut inner.net_listen;
    audit_and_skip_check_if_is_permission_fully_granted!(
      listen,
      NetListenDescriptor::flag_name(),
      {
        let hostname = Host::parse_for_query(host.0.as_ref())?;
        let descriptor = NetDescriptor(hostname, host.1.map(Into::into));
        descriptor.display_name().into_owned()
      }
    );
    let hostname = Host::parse_for_query(host.0.as_ref())?;
    let descriptor =
      NetListenDescriptor(NetDescriptor(hostname, host.1.map(Into::into)));
    listen.check(&descriptor, Some(api_name))?;
    Ok(())
  }

  /// After resolving a hostname to an IP address, check that the resolved
  /// IP is not in the connect-direction deny list (the legacy `net` one
  /// outside the directional model).
  ///
  /// This prevents bypassing IP-literal deny rules via numeric hostname
  /// aliases or attacker-controlled DNS.
  #[inline(always)]
  pub fn check_net_connect_resolved(
    &mut self,
    resolved_ip: &std::net::IpAddr,
    port: u16,
    // the denial names the resolved address rather than the API that reached
    // it, so the API name is only here to keep call sites uniform
    _api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    let desc =
      NetDescriptor(Host::Ip(normalize_ip(*resolved_ip)), Some(port.into()));
    inner.check_connect_unspecified_deny(&desc)?;
    if inner.net_directional_active() {
      inner
        .net_connect
        .check_resolved_ip_deny(&desc.into_connect())?;
    } else {
      inner.net.check_resolved_ip_deny(&desc)?;
    }
    Ok(())
  }

  /// After resolving a hostname to an IP address, check that the resolved
  /// IP is not in the listen-direction deny list (the legacy `net` one
  /// outside the directional model).
  #[inline(always)]
  pub fn check_net_listen_resolved(
    &mut self,
    resolved_ip: &std::net::IpAddr,
    port: u16,
    _api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    let desc =
      NetDescriptor(Host::Ip(normalize_ip(*resolved_ip)), Some(port.into()));
    if inner.net_directional_active() {
      inner
        .net_listen
        .check_resolved_ip_deny(&desc.into_listen())?;
    } else {
      inner.net.check_resolved_ip_deny(&desc)?;
    }
    Ok(())
  }

  /// After resolving a module specifier's hostname to an IP address, check
  /// that the resolved IP is not in the import deny list. This prevents
  /// bypassing IP-literal `--deny-import` rules via hostname aliases that
  /// resolve to the denied IP.
  #[inline(always)]
  pub fn check_import_resolved(
    &mut self,
    resolved_ip: &std::net::IpAddr,
    port: u16,
    _api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    // As the net checks do: `::ffff:127.0.0.1` is 127.0.0.1 to the socket,
    // so it must be to the deny list.
    let desc = ImportDescriptor(NetDescriptor(
      Host::Ip(normalize_ip(*resolved_ip)),
      Some(port.into()),
    ));
    inner.import.check_resolved_ip_deny(&desc)?;
    Ok(())
  }

  /// Checks the addresses a URL's hostname resolves to against the import
  /// deny list.
  ///
  /// The deny check that runs on the specifier sees only the hostname the
  /// user wrote, which says nothing about where that name points: a wildcard
  /// DNS alias like `127.0.0.1.nip.io`, or any record aimed at a denied
  /// address, passes it. The connector re-checks each address it is about to
  /// connect to, but a module served from the HTTP cache opens no connection
  /// at all, so the check has to happen here as well to decide whether the
  /// module may be loaded rather than merely whether it may be fetched.
  fn check_import_resolved_host(
    &self,
    url: &Url,
  ) -> Result<(), PermissionCheckError> {
    if !self.inner.lock().import.has_ip_deny_rules() {
      return Ok(());
    }
    // an IP literal was already compared against the deny rules directly
    let Some(url::Host::Domain(host)) = url.host() else {
      return Ok(());
    };
    let Some(port) = url.port_or_known_default() else {
      return Ok(());
    };
    // Resolve before taking the lock: `resolve_host` may block on DNS and must
    // not hold the permissions lock while it does.
    let ips = self.resolve_host(host, port);
    if ips.is_empty() {
      return Ok(());
    }
    let inner = self.inner.lock();
    for ip in ips {
      let desc = ImportDescriptor(NetDescriptor(
        Host::Ip(normalize_ip(ip)),
        Some(port.into()),
      ));
      check_deny_only(&inner.import, &desc)?;
    }
    Ok(())
  }

  /// Resolves a host for the deny check, memoized for the life of the
  /// container.
  ///
  /// This is a blocking `getaddrinfo` on the caller's thread — deliberately, on
  /// a path already gated by `has_ip_deny_rules` (so it never runs unless an
  /// IP-literal `--deny-import` rule exists) and only reached from the
  /// synchronous [`Self::check_specifier`]. The lookup it duplicates for a live
  /// fetch is redone by the connector anyway; its unique job is the cached
  /// path, where no connection is opened and thus no other lookup happens.
  ///
  /// A failed lookup yields no addresses rather than an error: nothing is
  /// denied by a name that resolves to nothing, and the fetch this check
  /// precedes will report the resolution failure with far better context.
  /// Results are memoized because a graph commonly pulls dozens of modules
  /// from one host, and because the connector — which runs its own lookup at
  /// connect time — is what ultimately decides where a connection goes.
  fn resolve_host(&self, host: &str, port: u16) -> Vec<std::net::IpAddr> {
    let key = (host.to_string(), port);
    if let Some(ips) = self.resolved_import_hosts.lock().get(&key) {
      return ips.clone();
    }
    let lookup_host = if is_localhost_subdomain(host) {
      "localhost"
    } else {
      host
    };
    let ips = std::net::ToSocketAddrs::to_socket_addrs(&(lookup_host, port))
      .map(|addrs| addrs.map(|addr| addr.ip()).collect::<Vec<_>>())
      .unwrap_or_default();
    self.resolved_import_hosts.lock().insert(key, ips.clone());
    ips
  }

  /// Whether the connect-direction deny list (the legacy `net` one outside
  /// the directional model) has a rule written as an IP address or subnet
  /// that could apply to `port`.
  pub fn has_net_connect_ip_deny_rules(&self, port: u16) -> bool {
    let inner = self.inner.lock();
    if inner.net_directional_active() {
      has_ip_deny_rule_for_port(&inner.net_connect, port, |d| &d.0)
    } else {
      has_ip_deny_rule_for_port(&inner.net, port, |d| d)
    }
  }

  /// Whether the import deny list has a rule written as an IP address or
  /// subnet that could apply to `port`.
  pub fn has_import_ip_deny_rules(&self, port: u16) -> bool {
    has_ip_deny_rule_for_port(&self.inner.lock().import, port, |d| &d.0)
  }

  /// Fails closed for a destination name that could not be resolved locally
  /// while an IP-address connect deny rule could apply to it.
  ///
  /// For a request routed through a proxy, the runtime never connects to the
  /// destination itself: the proxy resolves the name and connects. The only
  /// way to hold an IP-address deny rule against such a destination is to
  /// resolve the name here and compare the addresses, and when the name does
  /// not resolve here (a name only the proxy's resolver knows, a split-horizon
  /// zone, a transient failure) there is nothing to compare. Letting the
  /// request through would let `--deny-net=10.0.0.5` be reached as any name
  /// that resolves to it only at the proxy, so deny instead.
  ///
  /// Residual risk, by design out of reach of a client-side check: the proxy
  /// resolves the name again on its own, and may get a different answer than
  /// the local resolver did (split-horizon DNS, DNS rebinding between the two
  /// lookups). IP-address deny rules are a hard boundary only for direct
  /// connections; name-form rules hold through a proxy because they are
  /// compared before any lookup.
  pub fn check_net_connect_unresolved(
    &mut self,
    host: &str,
    port: u16,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    if !self.has_net_connect_ip_deny_rules(port) || proxy_resolves_names() {
      return Ok(());
    }
    let flag_name = if self.inner.lock().net_directional_active() {
      NetConnectDescriptor::flag_name()
    } else {
      NetDescriptor::flag_name()
    };
    Err(unresolved_destination_denied(flag_name, host, port, api_name).into())
  }

  /// [`Self::check_net_connect_unresolved`] for module loading under
  /// `--deny-import`.
  pub fn check_import_unresolved(
    &mut self,
    host: &str,
    port: u16,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    if !self.has_import_ip_deny_rules(port) || proxy_resolves_names() {
      return Ok(());
    }
    Err(
      unresolved_destination_denied(
        ImportDescriptor::flag_name(),
        host,
        port,
        api_name,
      )
      .into(),
    )
  }

  /// Checks a (host, port) pair against the connect-direction deny rules only,
  /// by the name as written, without consulting any allow rule.
  ///
  /// For the hop to a proxy configured by the operator through the
  /// environment (`HTTP_PROXY` / `HTTPS_PROXY`), which is deliberately not
  /// subject to `--allow-net`: it is configuration, not something the program
  /// chose. An explicit deny still has to hold, though, and the connector only
  /// compares the proxy's resolved addresses with IP-address deny rules, so a
  /// name-form rule such as `--deny-net=proxy.internal` would otherwise never
  /// be consulted.
  pub fn check_net_connect_deny_only<T: AsRef<str>>(
    &mut self,
    host: &(T, Option<u16>),
    _api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let hostname = Host::parse_for_query(host.0.as_ref())?;
    let desc = NetDescriptor(hostname, host.1.map(Into::into));
    let mut inner = self.inner.lock();
    inner.check_connect_unspecified_deny(&desc)?;
    if inner.net_directional_active() {
      check_deny_only(&inner.net_connect, &desc.into_connect())?;
    } else {
      check_deny_only(&inner.net, &desc)?;
    }
    Ok(())
  }

  /// Vsock connect-direction permission check.
  #[inline(always)]
  pub fn check_net_connect_vsock(
    &mut self,
    cid: u32,
    port: u32,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    if !inner.net_directional_active() {
      audit_and_skip_check_if_is_permission_fully_granted!(
        inner.net,
        NetDescriptor::flag_name(),
        format!("{cid}:{port}")
      );
      let desc = NetDescriptor(Host::Vsock(cid), Some(port));
      inner.net.check(&desc, Some(api_name))?;
      return Ok(());
    }
    audit_and_skip_check_if_is_permission_fully_granted!(
      inner.net_connect,
      NetConnectDescriptor::flag_name(),
      format!("{cid}:{port}")
    );
    let desc =
      NetConnectDescriptor(NetDescriptor(Host::Vsock(cid), Some(port)));
    inner.net_connect.check(&desc, Some(api_name))?;
    Ok(())
  }

  /// Vsock listen-direction permission check.
  #[inline(always)]
  pub fn check_net_listen_vsock(
    &mut self,
    cid: u32,
    port: u32,
    api_name: &str,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    if !inner.net_directional_active() {
      audit_and_skip_check_if_is_permission_fully_granted!(
        inner.net,
        NetDescriptor::flag_name(),
        format!("{cid}:{port}")
      );
      let desc = NetDescriptor(Host::Vsock(cid), Some(port));
      inner.net.check(&desc, Some(api_name))?;
      return Ok(());
    }
    audit_and_skip_check_if_is_permission_fully_granted!(
      inner.net_listen,
      NetListenDescriptor::flag_name(),
      format!("{cid}:{port}")
    );
    let desc = NetListenDescriptor(NetDescriptor(Host::Vsock(cid), Some(port)));
    inner.net_listen.check(&desc, Some(api_name))?;
    Ok(())
  }

  /// Network permission check for connecting to (or sending to) a Unix
  /// domain socket endpoint.
  ///
  /// `path` must already be resolved to an absolute path (typically by the
  /// caller's earlier `check_open` pass). Matched lexically against
  /// `--allow-net=unix:<absolute-path>` (or `--allow-net-connect=unix:...`)
  /// rules. Both sides are lexically normalized (`.`/`..` components removed;
  /// rules at parse time, the query path by `check_open`), but symlinks are
  /// deliberately not resolved, mirroring `check_open`'s symlink-location
  /// semantics: a rule scopes the socket *location*, not the inode it points
  /// at.
  ///
  /// Abstract socket paths (Linux, leading NUL) are not absolute, so they
  /// cannot be expressed as a scoped `unix:` rule and are only reachable via
  /// an unscoped grant.
  pub fn check_net_unix_socket_connect(
    &mut self,
    path: &Path,
    api_name: Option<&str>,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    let desc = NetDescriptor(Host::UnixSocket(path.to_path_buf()), None);
    if inner.net_directional_active() {
      audit_and_skip_check_if_is_permission_fully_granted!(
        inner.net_connect,
        NetConnectDescriptor::flag_name(),
        format!("unix:{}", path.display())
      );
      inner.net_connect.check(&desc.into_connect(), api_name)?;
    } else {
      audit_and_skip_check_if_is_permission_fully_granted!(
        inner.net,
        NetDescriptor::flag_name(),
        format!("unix:{}", path.display())
      );
      inner.net.check(&desc, api_name)?;
    }
    Ok(())
  }

  /// Network permission check for listening on (binding) a Unix domain
  /// socket endpoint: the listen-direction counterpart of
  /// [`Self::check_net_unix_socket_connect`], with the same path rules.
  pub fn check_net_unix_socket_listen(
    &mut self,
    path: &Path,
    api_name: Option<&str>,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    let desc = NetDescriptor(Host::UnixSocket(path.to_path_buf()), None);
    if inner.net_directional_active() {
      audit_and_skip_check_if_is_permission_fully_granted!(
        inner.net_listen,
        NetListenDescriptor::flag_name(),
        format!("unix:{}", path.display())
      );
      inner.net_listen.check(&desc.into_listen(), api_name)?;
    } else {
      audit_and_skip_check_if_is_permission_fully_granted!(
        inner.net,
        NetDescriptor::flag_name(),
        format!("unix:{}", path.display())
      );
      inner.net.check(&desc, api_name)?;
    }
    Ok(())
  }

  #[inline(always)]
  pub fn check_ffi<'a>(
    &mut self,
    path: Cow<'a, Path>,
  ) -> Result<Cow<'a, Path>, PermissionCheckError> {
    let mut inner = self.inner.lock();
    let inner = &mut inner.ffi;
    if inner.is_allow_all() {
      write_audit(FfiQueryDescriptor::flag_name(), &path);
      Ok(path)
    } else {
      let desc = self.descriptor_parser.parse_path_query(path)?.into_ffi();
      inner.check(&desc, None)?;
      Ok(desc.0.path)
    }
  }

  #[must_use = "the resolved return value to mitigate time-of-check to time-of-use issues"]
  #[inline(always)]
  pub fn check_ffi_partial_no_path(
    &mut self,
  ) -> Result<(), PermissionCheckError> {
    let mut inner = self.inner.lock();
    let inner = &mut inner.ffi;
    if !inner.is_allow_all() {
      inner.check_partial(None)?;
    } else {
      write_audit(FfiQueryDescriptor::flag_name(), ());
    }
    Ok(())
  }

  #[must_use = "the resolved return value to mitigate time-of-check to time-of-use issues"]
  #[inline(always)]
  pub fn check_ffi_partial_with_path<'a>(
    &mut self,
    path: Cow<'a, Path>,
  ) -> Result<Cow<'a, Path>, PermissionCheckError> {
    let mut inner = self.inner.lock();
    let inner = &mut inner.ffi;
    if inner.is_allow_all() {
      write_audit(FfiQueryDescriptor::flag_name(), &path);
      Ok(path)
    } else {
      let desc = self.descriptor_parser.parse_path_query(path)?.into_ffi();
      inner.check_partial(Some(&desc))?;
      Ok(desc.0.path)
    }
  }

  // query

  /// denext: whether reading `path` is granted without asking, both by the
  /// path as given and by the path it resolves to (all symlinks followed, a
  /// missing tail kept as written). Never prompts: a path that would need a
  /// prompt is not granted.
  ///
  /// Used to filter what a file watcher reports. A recursive watch is
  /// checked once, on its root, but it reports on everything below: a
  /// `--deny-read` (or `--ignore-read`) scope inside the watched tree, and
  /// whatever a symlink inside the tree leads to (some watcher backends
  /// follow links into other directories). Each reported path has to be
  /// readable on its own for the event to reveal it.
  pub fn query_read_reachable(&self, path: &Path) -> bool {
    if self.inner.lock().read.is_allow_all() {
      return true;
    }
    let granted = |query: PathQueryDescriptor<'_>| {
      matches!(
        self.inner.lock().read.query(Some(&query.into_read())),
        PermissionState::Granted | PermissionState::GrantedPartial
      )
    };
    let Ok(query) = self
      .descriptor_parser
      .parse_path_query(Cow::Owned(path.to_path_buf()))
    else {
      return false;
    };
    if !granted(query.clone()) {
      return false;
    }
    let given = query.path.clone().into_owned();
    match self.descriptor_parser.parse_special_file_descriptor(query) {
      Ok(special) if special.canonicalized && special.path != given => {
        match self.descriptor_parser.parse_path_query(special.path) {
          Ok(resolved) => granted(resolved),
          Err(_) => false,
        }
      }
      Ok(_) => true,
      Err(_) => false,
    }
  }

  #[inline(always)]
  pub fn query_read(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    let inner = self.inner.lock();
    let permission = &inner.read;
    if permission.is_allow_all() {
      return Ok(PermissionState::Granted);
    }
    Ok(
      permission.query(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_read(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn query_write(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    let inner = self.inner.lock();
    let permission = &inner.write;
    if permission.is_allow_all() {
      return Ok(PermissionState::Granted);
    }
    Ok(
      permission.query(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_write(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn query_net(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    // The legacy `name: "net"` descriptor operates on the legacy `net`
    // permission field only. The new direction-specific descriptors
    // (`name: "net-connect"` / `name: "net-listen"`) operate on the
    // matching directional fields. Keeping the legacy descriptor on its
    // own field preserves the existing
    // `Deno.permissions.{query,request,revoke}({name: "net"})` behavior
    // bit-for-bit, and avoids firing two prompts (one per direction)
    // when code that hasn't migrated calls `request({name: "net"})`.
    let inner = self.inner.lock();
    let permission = &inner.net;
    if permission.is_allow_all() {
      return Ok(PermissionState::Granted);
    }
    Ok(
      permission.query(
        match host {
          None => None,
          Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
        }
        .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn query_net_connect(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    let inner = self.inner.lock();
    let query_desc = match host {
      None => None,
      Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
    };
    // Mirror the `check_net_connect` dispatch exactly so `query()` never
    // disagrees with enforcement. In the legacy model the `net` permission
    // answers for both directions; in the directional model we must return the
    // directional state directly (including `Denied`) rather than folding in
    // the always-`Prompt` empty legacy permission, which would mask a hard
    // deny as `prompt`.
    if !inner.net_directional_active() {
      Ok(inner.net.query(query_desc.as_ref()))
    } else {
      Ok(
        inner.net_connect.query(
          query_desc
            .as_ref()
            .map(|d| NetConnectDescriptor(d.clone()))
            .as_ref(),
        ),
      )
    }
  }

  #[inline(always)]
  pub fn query_net_listen(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    let inner = self.inner.lock();
    let query_desc = match host {
      None => None,
      Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
    };
    // See `query_net_connect` for why this mirrors the check dispatch instead
    // of folding the legacy and directional states together.
    if !inner.net_directional_active() {
      Ok(inner.net.query(query_desc.as_ref()))
    } else {
      Ok(
        inner.net_listen.query(
          query_desc
            .as_ref()
            .map(|d| NetListenDescriptor(d.clone()))
            .as_ref(),
        ),
      )
    }
  }

  #[inline(always)]
  pub fn query_env(&self, var: Option<&str>) -> PermissionState {
    let inner = self.inner.lock();
    let permission = &inner.env;
    if permission.is_allow_all() {
      return PermissionState::Granted;
    }
    permission.query(var)
  }

  #[inline(always)]
  pub fn query_sys(
    &self,
    kind: Option<&str>,
  ) -> Result<PermissionState, SysDescriptorParseError> {
    let kind = kind
      .map(|kind| self.descriptor_parser.parse_sys_descriptor(kind))
      .transpose()?;
    let inner = self.inner.lock();
    let permission = &inner.sys;
    let named_only = kind.as_ref().is_some_and(|kind| kind.is_named_only());
    if kind
      .as_ref()
      .is_some_and(|kind| inner.allow_all_grants_named_only(kind))
      || !named_only && permission.is_allow_all()
    {
      return Ok(PermissionState::Granted);
    }
    Ok(permission.query(kind.as_ref()))
  }

  #[inline(always)]
  pub fn query_run(
    &self,
    cmd: Option<&str>,
  ) -> Result<PermissionState, RunDescriptorParseError> {
    let inner = self.inner.lock();
    let permission = &inner.run;
    if permission.is_allow_all() {
      return Ok(PermissionState::Granted);
    }
    Ok(
      permission.query(
        cmd
          .map(|request| self.descriptor_parser.parse_run_query(request))
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn query_ffi(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    let inner = self.inner.lock();
    let permission = &inner.ffi;
    if permission.is_allow_all() {
      return Ok(PermissionState::Granted);
    }
    Ok(
      permission.query(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_ffi(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn query_import(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    let inner = self.inner.lock();
    let permission = &inner.import;
    if permission.is_allow_all() {
      return Ok(PermissionState::Granted);
    }
    Ok(
      permission.query(
        match host {
          None => None,
          Some(h) => {
            Some(self.descriptor_parser.parse_net_query(h)?.into_import())
          }
        }
        .as_ref(),
      ),
    )
  }

  // revoke

  #[inline(always)]
  pub fn revoke_read(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    Ok(
      self.lock_for_revoke().read.revoke(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_read(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn revoke_write(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    Ok(
      self.lock_for_revoke().write.revoke(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_write(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn revoke_net(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    // The legacy `name: "net"` descriptor revokes only from the legacy
    // `net` field. Use `name: "net-connect"` / `name: "net-listen"` to
    // revoke directional grants.
    Ok(
      self.lock_for_revoke().net.revoke(
        match host {
          None => None,
          Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
        }
        .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn revoke_net_connect(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    let mut inner = self.lock_for_revoke();
    let query_desc = match host {
      None => None,
      Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
    };
    // Mirror the check/query dispatch. In the legacy model the host lives in
    // the shared `net` permission, so revoking one direction necessarily
    // revokes the other too (there is only one grant); in the directional
    // model only the connect grant is touched.
    if !inner.net_directional_active() {
      Ok(inner.net.revoke(query_desc.as_ref()))
    } else {
      Ok(
        inner.net_connect.revoke(
          query_desc
            .as_ref()
            .map(|d| NetConnectDescriptor(d.clone()))
            .as_ref(),
        ),
      )
    }
  }

  #[inline(always)]
  pub fn revoke_net_listen(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    let mut inner = self.lock_for_revoke();
    let query_desc = match host {
      None => None,
      Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
    };
    // See `revoke_net_connect` for the shared-field semantics.
    if !inner.net_directional_active() {
      Ok(inner.net.revoke(query_desc.as_ref()))
    } else {
      Ok(
        inner.net_listen.revoke(
          query_desc
            .as_ref()
            .map(|d| NetListenDescriptor(d.clone()))
            .as_ref(),
        ),
      )
    }
  }

  #[inline(always)]
  pub fn revoke_env(&self, var: Option<&str>) -> PermissionState {
    self.lock_for_revoke().env.revoke(var)
  }

  #[inline(always)]
  pub fn revoke_sys(
    &self,
    kind: Option<&str>,
  ) -> Result<PermissionState, SysDescriptorParseError> {
    Ok(
      self.lock_for_revoke().sys.revoke(
        kind
          .map(|kind| self.descriptor_parser.parse_sys_descriptor(kind))
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn revoke_run(
    &self,
    cmd: Option<&str>,
  ) -> Result<PermissionState, RunDescriptorParseError> {
    let cmd = cmd
      .map(|request| self.descriptor_parser.parse_run_query(request))
      .transpose()?;
    // Revoking any run permission also revokes the say over a self-fork
    // (DENEXT.md item 434).
    Ok(self.lock_for_revoke().run.revoke(cmd.as_ref()))
  }

  /// The permissions, locked for a revoke. Any revoke also ends the say over
  /// a self-fork: a fork starts with the permissions the program was built
  /// with, so after a revoke it would have more than its parent.
  fn lock_for_revoke(&self) -> parking_lot::MutexGuard<'_, Permissions> {
    let mut inner = self.inner.lock();
    inner.self_fork = false;
    inner
  }

  /// Whether a fork of the embedder's own executable (`cmd`) may skip the
  /// run check (`deno_process`'s self-fork): only for the program's own
  /// permissions or a worker's that inherit run, never after a run revoke,
  /// and never when a `--deny-run` covers `cmd` (DENEXT.md item 434).
  /// Otherwise the fork is checked like any other program.
  pub fn may_authorize_self_fork(&self, cmd: &RunQueryDescriptor) -> bool {
    let inner = self.inner.lock();
    inner.self_fork
      && inner.run.query(Some(cmd)) != PermissionState::Denied
      && !inner.run.is_partial_flag_denied(Some(cmd))
  }

  #[inline(always)]
  pub fn revoke_ffi(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    Ok(
      self.lock_for_revoke().ffi.revoke(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_ffi(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn revoke_import(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    Ok(
      self.lock_for_revoke().import.revoke(
        match host {
          None => None,
          Some(h) => {
            Some(self.descriptor_parser.parse_net_query(h)?.into_import())
          }
        }
        .as_ref(),
      ),
    )
  }

  // request

  #[inline(always)]
  pub fn request_read(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    Ok(
      self.inner.lock().read.request(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_read(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn request_write(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    Ok(
      self.inner.lock().write.request(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_write(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn request_net(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    // The legacy `name: "net"` descriptor requests on the legacy `net`
    // field only, preserving the existing prompt text and single-prompt
    // behavior. To prompt for a specific direction, use
    // `name: "net-connect"` or `name: "net-listen"`.
    let query_desc = match host {
      None => None,
      Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
    };
    let mut inner = self.inner.lock();
    if inner.net_directional_active() {
      // Under the directional flags the legacy field grants nothing, so a
      // prompt for it would only mislead: answer with its state instead.
      return Ok(inner.net.query(query_desc.as_ref()));
    }
    Ok(inner.net.request(query_desc.as_ref()))
  }

  #[inline(always)]
  pub fn request_net_connect(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    let mut inner = self.inner.lock();
    let query_desc = match host {
      None => None,
      Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
    };
    if !inner.net_directional_active() {
      return Ok(inner.net.request(query_desc.as_ref()));
    }
    Ok(
      inner.net_connect.request(
        query_desc
          .as_ref()
          .map(|d| NetConnectDescriptor(d.clone()))
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn request_net_listen(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    let mut inner = self.inner.lock();
    let query_desc = match host {
      None => None,
      Some(h) => Some(self.descriptor_parser.parse_net_query(h)?),
    };
    if !inner.net_directional_active() {
      return Ok(inner.net.request(query_desc.as_ref()));
    }
    Ok(
      inner.net_listen.request(
        query_desc
          .as_ref()
          .map(|d| NetListenDescriptor(d.clone()))
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn request_env(&self, var: Option<&str>) -> PermissionState {
    self.inner.lock().env.request(var)
  }

  #[inline(always)]
  pub fn request_sys(
    &self,
    kind: Option<&str>,
  ) -> Result<PermissionState, SysDescriptorParseError> {
    let kind = kind
      .map(|kind| self.descriptor_parser.parse_sys_descriptor(kind))
      .transpose()?;
    let mut inner = self.inner.lock();
    if kind
      .as_ref()
      .is_some_and(|kind| inner.allow_all_grants_named_only(kind))
    {
      return Ok(PermissionState::Granted);
    }
    Ok(inner.sys.request(kind.as_ref()))
  }

  #[inline(always)]
  pub fn request_run(
    &self,
    cmd: Option<&str>,
  ) -> Result<PermissionState, RunDescriptorParseError> {
    Ok(
      self.inner.lock().run.request(
        cmd
          .map(|request| self.descriptor_parser.parse_run_query(request))
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn request_ffi(
    &self,
    path: Option<&str>,
  ) -> Result<PermissionState, PathResolveError> {
    Ok(
      self.inner.lock().ffi.request(
        path
          .map(|path| {
            Ok::<_, PathResolveError>(
              self
                .descriptor_parser
                .parse_path_query(Cow::Borrowed(Path::new(path)))?
                .into_ffi(),
            )
          })
          .transpose()?
          .as_ref(),
      ),
    )
  }

  #[inline(always)]
  pub fn request_import(
    &self,
    host: Option<&str>,
  ) -> Result<PermissionState, NetDescriptorParseError> {
    Ok(
      self.inner.lock().import.request(
        match host {
          None => None,
          Some(h) => {
            Some(self.descriptor_parser.parse_net_query(h)?.into_import())
          }
        }
        .as_ref(),
      ),
    )
  }
}

const fn unit_permission_from_flag_bools(
  allow_flag: bool,
  deny_flag: bool,
  name: &'static str,
  description: &'static str,
  prompt: bool,
) -> UnitPermission {
  UnitPermission {
    name,
    description,
    state: if deny_flag {
      PermissionState::Denied
    } else if allow_flag {
      PermissionState::Granted
    } else {
      PermissionState::Prompt
    },
    prompt,
  }
}

fn global_from_option<T>(flag: Option<&Vec<T>>) -> bool {
  matches!(flag, Some(v) if v.is_empty())
}

#[derive(Debug, Eq, PartialEq)]
pub enum ChildUnitPermissionArg {
  Inherit,
  Granted,
  NotGranted,
}

impl<'de> Deserialize<'de> for ChildUnitPermissionArg {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: Deserializer<'de>,
  {
    struct ChildUnitPermissionArgVisitor;
    impl de::Visitor<'_> for ChildUnitPermissionArgVisitor {
      type Value = ChildUnitPermissionArg;

      fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("\"inherit\" or boolean")
      }

      fn visit_unit<E>(self) -> Result<ChildUnitPermissionArg, E>
      where
        E: de::Error,
      {
        Ok(ChildUnitPermissionArg::NotGranted)
      }

      fn visit_str<E>(self, v: &str) -> Result<ChildUnitPermissionArg, E>
      where
        E: de::Error,
      {
        if v == "inherit" {
          Ok(ChildUnitPermissionArg::Inherit)
        } else {
          Err(de::Error::invalid_value(de::Unexpected::Str(v), &self))
        }
      }

      fn visit_bool<E>(self, v: bool) -> Result<ChildUnitPermissionArg, E>
      where
        E: de::Error,
      {
        match v {
          true => Ok(ChildUnitPermissionArg::Granted),
          false => Ok(ChildUnitPermissionArg::NotGranted),
        }
      }
    }
    deserializer.deserialize_any(ChildUnitPermissionArgVisitor)
  }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ChildUnaryPermissionArg {
  Inherit,
  Granted,
  NotGranted,
  GrantedList(Vec<String>),
}

impl<'de> Deserialize<'de> for ChildUnaryPermissionArg {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: Deserializer<'de>,
  {
    struct ChildUnaryPermissionArgVisitor;
    impl<'de> de::Visitor<'de> for ChildUnaryPermissionArgVisitor {
      type Value = ChildUnaryPermissionArg;

      fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("\"inherit\" or boolean or string[]")
      }

      fn visit_unit<E>(self) -> Result<ChildUnaryPermissionArg, E>
      where
        E: de::Error,
      {
        Ok(ChildUnaryPermissionArg::NotGranted)
      }

      fn visit_str<E>(self, v: &str) -> Result<ChildUnaryPermissionArg, E>
      where
        E: de::Error,
      {
        if v == "inherit" {
          Ok(ChildUnaryPermissionArg::Inherit)
        } else {
          Err(de::Error::invalid_value(de::Unexpected::Str(v), &self))
        }
      }

      fn visit_bool<E>(self, v: bool) -> Result<ChildUnaryPermissionArg, E>
      where
        E: de::Error,
      {
        match v {
          true => Ok(ChildUnaryPermissionArg::Granted),
          false => Ok(ChildUnaryPermissionArg::NotGranted),
        }
      }

      fn visit_seq<V>(
        self,
        mut v: V,
      ) -> Result<ChildUnaryPermissionArg, V::Error>
      where
        V: de::SeqAccess<'de>,
      {
        let mut granted_list = vec![];
        while let Some(value) = v.next_element::<String>()? {
          granted_list.push(value);
        }
        Ok(ChildUnaryPermissionArg::GrantedList(granted_list))
      }
    }
    deserializer.deserialize_any(ChildUnaryPermissionArgVisitor)
  }
}

/// Directly deserializable from JS worker and test permission options.
#[derive(Debug, Eq, PartialEq)]
pub struct ChildPermissionsArg {
  env: ChildUnaryPermissionArg,
  net: ChildUnaryPermissionArg,
  ffi: ChildUnaryPermissionArg,
  import: ChildUnaryPermissionArg,
  read: ChildUnaryPermissionArg,
  run: ChildUnaryPermissionArg,
  sys: ChildUnaryPermissionArg,
  write: ChildUnaryPermissionArg,
  /// denext: Web MIDI; a list takes `"devices"` / `"sysex"`.
  midi: ChildUnaryPermissionArg,
}

impl ChildPermissionsArg {
  pub fn inherit() -> Self {
    ChildPermissionsArg {
      env: ChildUnaryPermissionArg::Inherit,
      net: ChildUnaryPermissionArg::Inherit,
      ffi: ChildUnaryPermissionArg::Inherit,
      import: ChildUnaryPermissionArg::Inherit,
      read: ChildUnaryPermissionArg::Inherit,
      run: ChildUnaryPermissionArg::Inherit,
      sys: ChildUnaryPermissionArg::Inherit,
      write: ChildUnaryPermissionArg::Inherit,
      midi: ChildUnaryPermissionArg::Inherit,
    }
  }

  pub fn none() -> Self {
    ChildPermissionsArg {
      env: ChildUnaryPermissionArg::NotGranted,
      net: ChildUnaryPermissionArg::NotGranted,
      ffi: ChildUnaryPermissionArg::NotGranted,
      import: ChildUnaryPermissionArg::NotGranted,
      read: ChildUnaryPermissionArg::NotGranted,
      run: ChildUnaryPermissionArg::NotGranted,
      sys: ChildUnaryPermissionArg::NotGranted,
      write: ChildUnaryPermissionArg::NotGranted,
      midi: ChildUnaryPermissionArg::NotGranted,
    }
  }
}

impl<'de> Deserialize<'de> for ChildPermissionsArg {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: Deserializer<'de>,
  {
    struct ChildPermissionsArgVisitor;
    impl<'de> de::Visitor<'de> for ChildPermissionsArgVisitor {
      type Value = ChildPermissionsArg;

      fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("\"inherit\" or \"none\" or object")
      }

      fn visit_unit<E>(self) -> Result<ChildPermissionsArg, E>
      where
        E: de::Error,
      {
        Ok(ChildPermissionsArg::inherit())
      }

      fn visit_str<E>(self, v: &str) -> Result<ChildPermissionsArg, E>
      where
        E: de::Error,
      {
        if v == "inherit" {
          Ok(ChildPermissionsArg::inherit())
        } else if v == "none" {
          Ok(ChildPermissionsArg::none())
        } else {
          Err(de::Error::invalid_value(de::Unexpected::Str(v), &self))
        }
      }

      fn visit_map<V>(self, mut v: V) -> Result<ChildPermissionsArg, V::Error>
      where
        V: de::MapAccess<'de>,
      {
        let mut child_permissions_arg = ChildPermissionsArg::none();
        while let Some((key, value)) =
          v.next_entry::<String, serde_json::Value>()?
        {
          if key == "env" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.env = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.env) {e}"))
            })?;
          } else if key == "net" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.net = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.net) {e}"))
            })?;
          } else if key == "ffi" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.ffi = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.ffi) {e}"))
            })?;
          } else if key == "import" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.import = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.import) {e}"))
            })?;
          } else if key == "read" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.read = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.read) {e}"))
            })?;
          } else if key == "run" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.run = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.run) {e}"))
            })?;
          } else if key == "sys" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.sys = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.sys) {e}"))
            })?;
          } else if key == "write" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.write = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.write) {e}"))
            })?;
          } else if key == "midi" {
            let arg = serde_json::from_value::<ChildUnaryPermissionArg>(value);
            child_permissions_arg.midi = arg.map_err(|e| {
              de::Error::custom(format!("(deno.permissions.midi) {e}"))
            })?;
          } else {
            return Err(de::Error::custom("unknown permission name"));
          }
        }
        Ok(child_permissions_arg)
      }
    }
    deserializer.deserialize_any(ChildPermissionsArgVisitor)
  }
}

/// Parses and normalizes permissions.
///
/// This trait is necessary because this crate doesn't have access
/// to the file system.
pub trait PermissionDescriptorParser: Debug + Send + Sync {
  fn parse_read_descriptor(
    &self,
    text: &str,
  ) -> Result<ReadDescriptor, PathResolveError>;

  fn parse_write_descriptor(
    &self,
    text: &str,
  ) -> Result<WriteDescriptor, PathResolveError>;

  fn parse_net_descriptor(
    &self,
    text: &str,
  ) -> Result<NetDescriptor, NetDescriptorParseError>;

  fn parse_net_descriptor_from_url(
    &self,
    url: &Url,
  ) -> Result<NetDescriptor, NetDescriptorFromUrlParseError> {
    NetDescriptor::from_url(url)
  }

  fn parse_import_descriptor(
    &self,
    text: &str,
  ) -> Result<ImportDescriptor, NetDescriptorParseError>;

  fn parse_import_descriptor_from_url(
    &self,
    url: &Url,
  ) -> Result<ImportDescriptor, NetDescriptorFromUrlParseError> {
    ImportDescriptor::from_url(url)
  }

  fn parse_env_descriptor(
    &self,
    text: &str,
  ) -> Result<EnvDescriptor, EnvDescriptorParseError>;

  fn parse_sys_descriptor(
    &self,
    text: &str,
  ) -> Result<SysDescriptor, SysDescriptorParseError>;

  fn parse_allow_run_descriptor(
    &self,
    text: &str,
  ) -> Result<AllowRunDescriptorParseResult, RunDescriptorParseError>;

  fn parse_deny_run_descriptor(
    &self,
    text: &str,
  ) -> Result<DenyRunDescriptor, PathResolveError>;

  fn parse_ffi_descriptor(
    &self,
    text: &str,
  ) -> Result<FfiDescriptor, PathResolveError>;

  // queries

  fn parse_path_query<'a>(
    &self,
    path: Cow<'a, Path>,
  ) -> Result<PathQueryDescriptor<'a>, PathResolveError>;

  fn parse_special_file_descriptor<'a>(
    &self,
    path: PathQueryDescriptor<'a>,
  ) -> Result<SpecialFilePathQueryDescriptor<'a>, PathResolveError>;

  /// The path a no-follow access reaches: its parent with symlinks resolved
  /// and its final name as given (see
  /// `SpecialFilePathQueryDescriptor::resolve_parent_for_no_follow`). Used
  /// only to re-check deny rules. `None` when the parser does not resolve
  /// paths.
  fn resolve_no_follow_path(
    &self,
    _path: &PathQueryDescriptor<'_>,
  ) -> Result<Option<PathBuf>, PathResolveError> {
    Ok(None)
  }

  /// denext: where the allow scope `path` lies once its symlinks are
  /// resolved (a missing tail kept as written, as for a query; a final link
  /// the user owns kept as named, see
  /// `SpecialFilePathQueryDescriptor::resolve_allow_scope`), recorded on the
  /// scope so that the resolved-path check of an access under it holds (see
  /// [`ResolvedScope`]). `None` when the parser does not resolve paths or
  /// the scope does not resolve (a cycle, a device path).
  fn resolve_allow_scope(&self, _path: &PathDescriptor) -> Option<PathBuf> {
    None
  }

  /// denext (DENEXT.md item 297): whether `path`, already resolved, is an
  /// existing regular file with an execute bit (a program), for the
  /// lifecycle-script jail's symlink rule. `false` when the parser has no
  /// file system access.
  fn is_executable_file(&self, _path: &Path) -> bool {
    false
  }

  /// denext: where the deny (or ignore) scope `path` lies once its symlinks
  /// are resolved, the final one included (see
  /// `SpecialFilePathQueryDescriptor::resolve_deny_scope`), recorded on the
  /// scope so that an access reaching that location under another name is
  /// still refused (see [`ResolvedScope`]). `None` when the parser does not
  /// resolve paths or the scope does not resolve.
  fn resolve_deny_scope(&self, _path: &PathDescriptor) -> Option<PathBuf> {
    None
  }

  fn parse_net_query(
    &self,
    text: &str,
  ) -> Result<NetDescriptor, NetDescriptorParseError>;

  fn parse_run_query<'a>(
    &self,
    requested: &'a str,
  ) -> Result<RunQueryDescriptor<'a>, RunDescriptorParseError>;
}

static IS_STANDALONE: AtomicFlag = AtomicFlag::lowered();

pub fn mark_standalone() {
  IS_STANDALONE.raise();
}

pub fn is_standalone() -> bool {
  IS_STANDALONE.is_raised()
}

/// Whether `host` is a subdomain of `localhost`, such as `app.localhost`.
///
/// RFC 6761 section 6.3 reserves these names for the loopback address, and
/// browsers resolve them like `localhost`. Not every system resolver does
/// (glibc without nss-myhostname sends them to DNS), so Deno resolves
/// `localhost` in their place.
pub fn is_localhost_subdomain(host: &str) -> bool {
  let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
  name.len() > ".localhost".len() && name.ends_with(".localhost")
}

#[cfg(test)]
mod tests {
  use std::net::Ipv4Addr;

  use fqdn::fqdn;
  use prompter::tests::*;
  use serde_json::json;
  use sys_traits::EnvCurrentDir;

  use super::*;
  use crate::prompter::set_prompter;

  // Creates vector of strings, Vec<String>
  macro_rules! svec {
      ($($x:expr),*) => (vec![$($x.to_string()),*]);
  }

  #[derive(Debug, Clone)]
  struct TestPermissionDescriptorParser;

  impl TestPermissionDescriptorParser {
    fn join_path_with_root(&self, path: &str) -> PathDescriptor {
      let path = if path.starts_with("C:\\") {
        PathBuf::from(path)
      } else {
        PathBuf::from("/").join(path)
      };
      let cmp_path = comparison_key(&path);
      PathDescriptor {
        path,
        cmp_path,
        requested: None,
        is_windows_device_path: false,
        resolved: None,
      }
    }
  }

  impl PermissionDescriptorParser for TestPermissionDescriptorParser {
    fn parse_read_descriptor(
      &self,
      text: &str,
    ) -> Result<ReadDescriptor, PathResolveError> {
      Ok(ReadDescriptor(self.join_path_with_root(text)))
    }

    fn parse_write_descriptor(
      &self,
      text: &str,
    ) -> Result<WriteDescriptor, PathResolveError> {
      Ok(WriteDescriptor(self.join_path_with_root(text)))
    }

    fn parse_net_descriptor(
      &self,
      text: &str,
    ) -> Result<NetDescriptor, NetDescriptorParseError> {
      NetDescriptor::parse_for_list(text)
    }

    fn parse_import_descriptor(
      &self,
      text: &str,
    ) -> Result<ImportDescriptor, NetDescriptorParseError> {
      ImportDescriptor::parse_for_list(text)
    }

    fn parse_env_descriptor(
      &self,
      text: &str,
    ) -> Result<EnvDescriptor, EnvDescriptorParseError> {
      Ok(EnvDescriptor::new(Cow::Borrowed(text)))
    }

    fn parse_sys_descriptor(
      &self,
      text: &str,
    ) -> Result<SysDescriptor, SysDescriptorParseError> {
      SysDescriptor::parse(text.to_string())
    }

    fn parse_allow_run_descriptor(
      &self,
      text: &str,
    ) -> Result<AllowRunDescriptorParseResult, RunDescriptorParseError> {
      Ok(AllowRunDescriptorParseResult::Descriptor(
        AllowRunDescriptor(self.join_path_with_root(text)),
      ))
    }

    fn parse_deny_run_descriptor(
      &self,
      text: &str,
    ) -> Result<DenyRunDescriptor, PathResolveError> {
      if AllowRunDescriptor::is_path(text) {
        Ok(DenyRunDescriptor::Path(self.join_path_with_root(text)))
      } else {
        Ok(DenyRunDescriptor::Name(text.to_string()))
      }
    }

    fn parse_ffi_descriptor(
      &self,
      text: &str,
    ) -> Result<FfiDescriptor, PathResolveError> {
      Ok(FfiDescriptor(self.join_path_with_root(text)))
    }

    fn parse_path_query<'a>(
      &self,
      path: Cow<'a, Path>,
    ) -> Result<PathQueryDescriptor<'a>, PathResolveError> {
      let cmp_path = comparison_key(&path);
      Ok(PathQueryDescriptor {
        path,
        cmp_path,
        requested: None,
        is_windows_device_path: false,
      })
    }

    fn parse_net_query(
      &self,
      text: &str,
    ) -> Result<NetDescriptor, NetDescriptorParseError> {
      NetDescriptor::parse_for_query(text)
    }

    fn parse_run_query<'a>(
      &self,
      requested: &'a str,
    ) -> Result<RunQueryDescriptor<'a>, RunDescriptorParseError> {
      RunQueryDescriptor::parse(requested, &sys_traits::impls::RealSys)
        .map_err(Into::into)
    }

    fn parse_special_file_descriptor<'a>(
      &self,
      path: PathQueryDescriptor<'a>,
    ) -> Result<SpecialFilePathQueryDescriptor<'a>, PathResolveError> {
      Ok(SpecialFilePathQueryDescriptor {
        path: path.path,
        requested: None,
        canonicalized: false,
      })
    }
  }

  #[test]
  fn deep_clone_without_prompt_preserves_state_without_prompting() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let permissions = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/allowed"]),
        deny_read: Some(svec!["/denied"]),
        prompt: true,
        ..Default::default()
      },
    )
    .unwrap();
    let permissions = PermissionsContainer::new(Arc::new(parser), permissions);
    let snapshot = permissions.deep_clone_without_prompt();

    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    prompt_value.set(true);

    assert!(
      snapshot
        .check_open(
          Cow::Borrowed(Path::new("/unresolved")),
          OpenAccessKind::Read,
          None,
        )
        .is_err()
    );
    assert!(
      snapshot
        .check_open(
          Cow::Borrowed(Path::new("/allowed/file")),
          OpenAccessKind::Read,
          None,
        )
        .is_ok()
    );
    assert!(
      snapshot
        .check_open(
          Cow::Borrowed(Path::new("/denied/file")),
          OpenAccessKind::Read,
          None,
        )
        .is_err()
    );

    assert_eq!(
      permissions.query_read(Some("/unresolved")).unwrap(),
      PermissionState::Prompt
    );
    assert!(
      permissions
        .check_open(
          Cow::Borrowed(Path::new("/unresolved")),
          OpenAccessKind::Read,
          None,
        )
        .is_ok()
    );
    assert_eq!(
      snapshot.query_read(Some("/unresolved")).unwrap(),
      PermissionState::Prompt
    );
  }

  #[test]
  fn check_paths() {
    set_prompter(Box::new(TestPrompter));
    let allowlist = svec!["/a/specific/dir/name", "/a/specific", "/b/c"];

    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(allowlist.clone()),
        allow_write: Some(allowlist.clone()),
        allow_ffi: Some(allowlist),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    let cases = [
      // Inside of /a/specific and /a/specific/dir/name
      ("/a/specific/dir/name", true),
      // Inside of /a/specific but outside of /a/specific/dir/name
      ("/a/specific/dir", true),
      // Inside of /a/specific and /a/specific/dir/name
      ("/a/specific/dir/name/inner", true),
      // Inside of /a/specific but outside of /a/specific/dir/name
      ("/a/specific/other/dir", true),
      // Exact match with /b/c
      ("/b/c", true),
      // Sub path within /b/c
      ("/b/c/sub/path", true),
      // Sub path within /b/c, needs normalizing
      ("/b/c/sub/path/../path/.", true),
      // Inside of /b but outside of /b/c
      ("/b/e", false),
      // Inside of /a but outside of /a/specific
      ("/a/b", false),
    ];

    for (path, is_ok) in cases {
      assert_eq!(
        perms
          .check_open(
            Cow::Borrowed(Path::new(path)),
            OpenAccessKind::Read,
            Some("api")
          )
          .is_ok(),
        is_ok
      );
      assert_eq!(
        perms
          .check_open(
            Cow::Borrowed(Path::new(path)),
            OpenAccessKind::Write,
            Some("api")
          )
          .is_ok(),
        is_ok
      );
      assert_eq!(
        perms.check_ffi(Cow::Borrowed(Path::new(path))).is_ok(),
        is_ok
      );
    }
  }

  /// denext: a global ignore or deny (`"ignore": true`, `--deny-read` with
  /// no list) refuses only what no scope names, as the query decides: the
  /// granted roots still open, the rest doesn't.
  #[test]
  #[cfg(unix)]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn a_global_ignore_or_deny_leaves_the_granted_roots_open() {
    set_prompter(Box::new(TestPrompter));
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("granted")).unwrap();
    std::fs::create_dir_all(root.join("other")).unwrap();
    std::fs::write(root.join("granted/f"), "f").unwrap();
    std::fs::write(root.join("other/o"), "o").unwrap();
    let opts = checked_open::CheckedOpenOptions::new().read(true);
    for (ignore, deny) in [(Some(vec![]), None), (None, Some(vec![]))] {
      let parser = TestPermissionDescriptorParser;
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_read: Some(vec![root.join("granted").display().to_string()]),
          ignore_read: ignore,
          deny_read: deny,
          ..Default::default()
        },
      )
      .unwrap();
      let perms = PermissionsContainer::new(Arc::new(parser), perms);
      let file = root.join("granted/f");
      let checked = perms
        .check_open(Cow::Borrowed(&file), OpenAccessKind::Read, Some("api"))
        .unwrap();
      let scope = checked.open_scope().expect("a scoped read");
      assert!(checked_open::open_checked(scope, &file, &opts).is_ok());
      assert!(
        checked_open::open_checked(scope, &root.join("other/o"), &opts)
          .is_err()
      );
    }
  }

  /// denext: a prompt denial of a folder above a grant (node:fs.cp asks for
  /// the folders above `--allow-read=.`) refuses that folder, as the query
  /// does, but not the granted paths beneath it: their opens still succeed.
  #[test]
  #[cfg(unix)]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn a_prompt_denied_ancestor_leaves_the_grant_beneath_it_open() {
    set_prompter(Box::new(TestPrompter));
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    prompt_value.set(false);
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("granted")).unwrap();
    std::fs::write(root.join("granted/f"), "f").unwrap();
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![root.join("granted").display().to_string()]),
        prompt: true,
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    // the folder above the grant: asked, refused (the test prompter denies)
    assert!(
      perms
        .check_open(Cow::Borrowed(&root), OpenAccessKind::Read, Some("api"))
        .is_err()
    );
    let file = root.join("granted/f");
    let checked = perms
      .check_open(Cow::Borrowed(&file), OpenAccessKind::Read, Some("api"))
      .unwrap();
    let scope = checked.open_scope().expect("a scoped read");
    let opts = checked_open::CheckedOpenOptions::new().read(true);
    assert!(checked_open::open_checked(scope, &file, &opts).is_ok());
    // the refused folder itself stays refused
    assert!(
      perms
        .check_open(Cow::Borrowed(&root), OpenAccessKind::Read, Some("api"))
        .is_err()
    );
  }

  /// denext: a scoped access hands its operation the scope to open in; an
  /// access nothing narrows, and the kernel's own trees, hand none; a
  /// change to the permissions makes new scopes.
  #[test]
  #[cfg(unix)]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn check_open_hands_out_the_open_scope() {
    set_prompter(Box::new(TestPrompter));
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("data/secret")).unwrap();
    std::fs::create_dir_all(root.join("other")).unwrap();
    std::fs::write(root.join("data/f"), "f").unwrap();
    std::fs::write(root.join("data/secret/key"), "key").unwrap();
    std::fs::write(root.join("other/o"), "o").unwrap();
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![
          text(&root.join("data")),
          "/dev/null".to_string(),
        ]),
        deny_read: Some(vec![text(&root.join("data/secret"))]),
        allow_write: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let opts = checked_open::CheckedOpenOptions::new().read(true);
    let file = root.join("data/f");
    let checked = perms
      .check_open(Cow::Borrowed(&file), OpenAccessKind::Read, Some("api"))
      .unwrap();
    let scope = checked.open_scope().expect("a scoped read");
    assert!(checked_open::open_checked(scope, &file, &opts).is_ok());
    // the scope holds what the check held: the deny, and the outside
    for outside in ["data/secret/key", "other/o"] {
      assert!(
        checked_open::open_checked(scope, &root.join(outside), &opts)
          .unwrap_err()
          .is_not_capable(),
        "{outside}"
      );
    }
    // the same scope the next time (its roots stay open)
    let again = perms
      .check_open(Cow::Borrowed(&file), OpenAccessKind::Read, Some("api"))
      .unwrap();
    assert!(std::ptr::eq(scope, again.open_scope().unwrap()));
    // an owned copy keeps it
    assert!(again.as_owned().open_scope().is_some());
    // unscoped write with nothing denied: nothing to hold the open to; a
    // read and write is held to the read's scope
    let write = perms
      .check_open(Cow::Borrowed(&file), OpenAccessKind::Write, Some("api"))
      .unwrap();
    assert!(write.open_scope().is_none());
    let both = perms
      .check_open(Cow::Borrowed(&file), OpenAccessKind::ReadWrite, Some("api"))
      .unwrap();
    let both_scope = both.open_scope().expect("held to the read scope");
    assert!(
      checked_open::open_checked(both_scope, &root.join("other/o"), &opts)
        .unwrap_err()
        .is_not_capable()
    );
    // the remove checks hand one out too
    let partial = perms
      .check_write_partial(Cow::Borrowed(&file), "api")
      .unwrap();
    assert!(partial.open_scope().is_none(), "write is unscoped here");
    // the kernel's own trees are opened by name
    let null = perms
      .check_open(
        Cow::Borrowed(Path::new("/dev/null")),
        OpenAccessKind::Read,
        Some("api"),
      )
      .unwrap();
    assert!(null.open_scope().is_none());
    // a revoke changes the scope: the old one is not handed out again
    let desc = perms
      .descriptor_parser
      .parse_path_query(Cow::Owned(root.join("data")))
      .unwrap()
      .into_read();
    perms.inner.lock().read.revoke(Some(&desc));
    assert!(
      perms
        .check_open(Cow::Borrowed(&file), OpenAccessKind::Read, Some("api"))
        .is_err()
    );

    // a scoped write: the remove checks carry the write scope
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_write: Some(vec![text(&root.join("data"))]),
        deny_write: Some(vec![text(&root.join("data/secret"))]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let partial = perms
      .check_write_partial(Cow::Borrowed(&file), "api")
      .unwrap();
    let scope = partial.open_scope().expect("a scoped write");
    assert!(checked_open::parent_checked(scope, &file).is_ok());
    assert!(
      checked_open::parent_checked(scope, &root.join("data/secret/key"))
        .unwrap_err()
        .is_not_capable()
    );
    assert!(
      perms
        .check_write(Cow::Borrowed(&root.join("data/f")), "api")
        .unwrap()
        .open_scope()
        .is_some()
    );
  }

  #[test]
  #[cfg(target_os = "macos")]
  fn check_paths_macos_unicode_normalization() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;

    // Deny a path containing ß — on APFS this is the same file as one with "ss"
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/data"]),
        deny_read: Some(svec!["/data/file_\u{00df}.txt"]),
        allow_write: Some(svec!["/data"]),
        deny_write: Some(svec!["/data/file_\u{00df}.txt"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);

    // Access via "ss" form must also be denied (APFS treats ß and ss as same file)
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/data/file_ss.txt")),
          OpenAccessKind::Read,
          Some("api")
        )
        .is_err(),
      "deny-read bypass via ß/ss equivalence"
    );
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/data/file_ss.txt")),
          OpenAccessKind::Write,
          Some("api")
        )
        .is_err(),
      "deny-write bypass via ß/ss equivalence"
    );

    // NFC é (U+00E9) vs NFD e + combining accent (U+0065 U+0301)
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/data"]),
        deny_read: Some(svec!["/data/file_\u{00e9}.txt"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/data/file_e\u{0301}.txt")),
          OpenAccessKind::Read,
          Some("api")
        )
        .is_err(),
      "deny-read bypass via NFC/NFD equivalence"
    );

    // Case insensitivity: APFS is case-insensitive by default
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/data"]),
        deny_read: Some(svec!["/data/SECRET.txt"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/data/secret.txt")),
          OpenAccessKind::Read,
          Some("api")
        )
        .is_err(),
      "deny-read bypass via case insensitivity"
    );

    // fi ligature (U+FB01) vs "fi" — NFKD compatibility decomposition
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/data"]),
        deny_read: Some(svec!["/data/file_\u{fb01}.txt"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/data/file_fi.txt")),
          OpenAccessKind::Read,
          Some("api")
        )
        .is_err(),
      "deny-read bypass via fi ligature equivalence"
    );
  }

  #[test]
  fn test_check_net_with_values() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec![
          "localhost",
          "deno.land",
          "github.com:3000",
          "127.0.0.1",
          "172.16.0.2:8000",
          "www.github.com:443",
          "80.example.com:80",
          "443.example.com:443",
          "*.discord.gg"
        ]),
        ..Default::default()
      },
    )
    .unwrap();

    let domain_tests = vec![
      ("localhost", 1234, true),
      ("deno.land", 0, true),
      ("deno.land", 3000, true),
      ("deno.lands", 0, false),
      ("deno.lands", 3000, false),
      ("github.com", 3000, true),
      ("github.com", 0, false),
      ("github.com", 2000, false),
      ("github.net", 3000, false),
      ("127.0.0.1", 0, true),
      ("127.0.0.1", 3000, true),
      ("127.0.0.2", 0, false),
      ("127.0.0.2", 3000, false),
      ("172.16.0.2", 8000, true),
      ("172.16.0.2", 0, false),
      ("172.16.0.2", 6000, false),
      ("172.16.0.1", 8000, false),
      ("443.example.com", 444, false),
      ("80.example.com", 81, false),
      ("80.example.com", 80, true),
      ("discord.gg", 0, true),
      ("foo.discord.gg", 0, true),
      // Just some random hosts that should err
      ("somedomain", 0, false),
      ("192.168.0.1", 0, false),
    ];

    for (host, port, is_ok) in domain_tests {
      let host = Host::parse_for_query(host).unwrap();
      let descriptor = NetDescriptor(host, Some(port));
      assert_eq!(
        is_ok,
        perms.net.check(&descriptor, None).is_ok(),
        "{descriptor}",
      );
    }
  }

  #[test]
  fn test_check_net_only_flag() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec![]), // this means `--allow-net` is present without values following `=` sign
        ..Default::default()
      },
    )
    .unwrap();

    let domain_tests = vec![
      ("localhost", 1234),
      ("deno.land", 0),
      ("deno.land", 3000),
      ("deno.lands", 0),
      ("deno.lands", 3000),
      ("github.com", 3000),
      ("github.com", 0),
      ("github.com", 2000),
      ("github.net", 3000),
      ("127.0.0.1", 0),
      ("127.0.0.1", 3000),
      ("127.0.0.2", 0),
      ("127.0.0.2", 3000),
      ("172.16.0.2", 8000),
      ("172.16.0.2", 0),
      ("172.16.0.2", 6000),
      ("172.16.0.1", 8000),
      ("somedomain", 0),
      ("192.168.0.1", 0),
    ];

    for (host_str, port) in domain_tests {
      let host = Host::parse_for_query(host_str).unwrap();
      let descriptor = NetDescriptor(host, Some(port));
      assert!(
        perms.net.check(&descriptor, None).is_ok(),
        "expected {host_str}:{port} to pass"
      );
    }
  }

  #[test]
  fn test_check_net_no_flag() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: None,
        ..Default::default()
      },
    )
    .unwrap();

    let domain_tests = vec![
      ("localhost", 1234),
      ("deno.land", 0),
      ("deno.land", 3000),
      ("deno.lands", 0),
      ("deno.lands", 3000),
      ("github.com", 3000),
      ("github.com", 0),
      ("github.com", 2000),
      ("github.net", 3000),
      ("127.0.0.1", 0),
      ("127.0.0.1", 3000),
      ("127.0.0.2", 0),
      ("127.0.0.2", 3000),
      ("172.16.0.2", 8000),
      ("172.16.0.2", 0),
      ("172.16.0.2", 6000),
      ("172.16.0.1", 8000),
      ("somedomain", 0),
      ("192.168.0.1", 0),
    ];

    for (host_str, port) in domain_tests {
      let host = Host::parse_for_query(host_str).unwrap();
      let descriptor = NetDescriptor(host, Some(port));
      assert!(
        perms.net.check(&descriptor, None).is_err(),
        "expected {host_str}:{port} to fail"
      );
    }
  }

  #[test]
  fn test_check_net_deny_resolved_ip() {
    // Regression test: deny rules written as IP literals must also block
    // connections after DNS resolution, preventing bypasses via numeric
    // hostname aliases (e.g. 2130706433 → 127.0.0.1).
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec![]),
        deny_net: Some(svec!["127.0.0.1"]),
        ..Default::default()
      },
    )
    .unwrap();

    // The resolved IP 127.0.0.1 should be denied regardless of original
    // hostname.
    let denied_ip = std::net::IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let desc = NetDescriptor(Host::Ip(denied_ip), Some(12345));
    assert!(
      perms.net.check_resolved_ip_deny(&desc).is_err(),
      "resolved 127.0.0.1 should be denied"
    );

    // A different IP should not be denied.
    let allowed_ip = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));
    let desc = NetDescriptor(Host::Ip(allowed_ip), Some(12345));
    assert!(
      perms.net.check_resolved_ip_deny(&desc).is_ok(),
      "resolved 192.168.1.1 should not be denied"
    );
  }

  #[test]
  fn test_check_net_resolved_ipv4_mapped_ipv6() {
    for deny_rule in ["127.0.0.1", "127.0.0.0/8", "127.0.0.1:8080"] {
      let parser = TestPermissionDescriptorParser;
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_net: Some(svec!["example.com"]),
          deny_net: Some(vec![deny_rule.to_string()]),
          prompt: false,
          ..Default::default()
        },
      )
      .unwrap();
      let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

      // The hostname is allowed before DNS resolution.
      assert!(
        perms
          .check_net_connect(&("example.com", Some(8080)), "api")
          .is_ok()
      );
      for ip in ["127.0.0.1", "::ffff:127.0.0.1"] {
        assert!(
          perms
            .check_net_connect_resolved(&ip.parse().unwrap(), 8080, "api")
            .is_err(),
          "resolved {ip}:8080 should be denied by {deny_rule}"
        );
      }

      // Unrelated addresses remain allowed by the post-resolution check.
      for ip in ["192.168.1.1", "::ffff:192.168.1.1", "::1"] {
        assert!(
          perms
            .check_net_connect_resolved(&ip.parse().unwrap(), 8080, "api")
            .is_ok(),
          "resolved {ip}:8080 should not be denied by {deny_rule}"
        );
      }
      if deny_rule == "127.0.0.1:8080" {
        assert!(
          perms
            .check_net_connect_resolved(
              &"::ffff:127.0.0.1".parse().unwrap(),
              9090,
              "api"
            )
            .is_ok()
        );
      }
    }
  }

  // The unspecified address names this host: connecting to it reaches
  // loopback, so a loopback deny rule holds for a connection to it, spelled
  // as an address or reached through a name, in the legacy and the
  // directional model.
  #[test]
  fn test_net_deny_loopback_covers_unspecified_address() {
    for (deny_net, deny_net_connect) in [
      (Some(svec!["127.0.0.1"]), None),
      (None, Some(svec!["127.0.0.1"])),
    ] {
      let directional = deny_net_connect.is_some();
      let parser = TestPermissionDescriptorParser;
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_net: (!directional).then(Vec::new),
          deny_net,
          allow_net_connect: directional.then(Vec::new),
          allow_net_listen: directional.then(Vec::new),
          deny_net_connect,
          prompt: false,
          ..Default::default()
        },
      )
      .unwrap();
      let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
      assert!(
        perms
          .check_net_connect(&("0.0.0.0", Some(8080)), "api")
          .is_err(),
        "directional: {directional}"
      );
      assert!(
        perms
          .check_net_connect_url(
            &Url::parse("http://0.0.0.0:8080/").unwrap(),
            "api"
          )
          .is_err(),
        "directional: {directional}"
      );
      assert!(
        perms
          .check_net_connect_deny_only(&("0.0.0.0", Some(8080)), "api")
          .is_err(),
        "directional: {directional}"
      );
      assert!(
        perms
          .check_net_connect(&("192.168.1.1", Some(8080)), "api")
          .is_ok(),
        "directional: {directional}"
      );
    }

    for (deny_rule, denied, allowed) in [
      ("127.0.0.1", "0.0.0.0", "::"),
      ("127.0.0.0/8", "0.0.0.0", "::"),
      ("127.0.0.1:8080", "0.0.0.0", "::"),
      ("[::1]", "::", "0.0.0.0"),
      ("[::1]:8080", "::", "0.0.0.0"),
    ] {
      let parser = TestPermissionDescriptorParser;
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_net: Some(vec![]),
          deny_net: Some(vec![deny_rule.to_string()]),
          prompt: false,
          ..Default::default()
        },
      )
      .unwrap();
      let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

      assert!(
        perms
          .check_net_connect(&(denied, Some(8080)), "api")
          .is_err(),
        "{denied}:8080 should be denied by {deny_rule}"
      );
      assert!(
        perms
          .check_net_connect_resolved(&denied.parse().unwrap(), 8080, "api")
          .is_err(),
        "resolved {denied}:8080 should be denied by {deny_rule}"
      );
      // Connections only: a listener on the unspecified address is not one
      // on loopback alone, and keeps the rule for its own spelling.
      assert!(
        perms.check_net_listen(&(denied, Some(8080)), "api").is_ok(),
        "a listener on {denied}:8080 should not be denied by {deny_rule}"
      );
      // The other family's unspecified address is another address.
      assert!(
        perms
          .check_net_connect(&(allowed, Some(8080)), "api")
          .is_ok(),
        "{allowed}:8080 should not be denied by {deny_rule}"
      );
      assert!(
        perms
          .check_net_connect_resolved(&allowed.parse().unwrap(), 8080, "api")
          .is_ok(),
        "resolved {allowed}:8080 should not be denied by {deny_rule}"
      );
      // A port-scoped rule keeps its port.
      if deny_rule.ends_with(":8080") {
        assert!(
          perms
            .check_net_connect(&(denied, Some(9090)), "api")
            .is_ok(),
          "{denied}:9090 should not be denied by {deny_rule}"
        );
      }
    }

    // A rule for another address says nothing about the unspecified one.
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(vec![]),
        deny_net: Some(svec!["192.168.1.1"]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_net_connect(&("0.0.0.0", Some(8080)), "api")
        .is_ok()
    );

    // The IPv4-mapped spelling is the IPv4 unspecified address.
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(vec![]),
        deny_net: Some(svec!["127.0.0.1"]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_net_connect_resolved(
          &"::ffff:0.0.0.0".parse().unwrap(),
          8080,
          "api"
        )
        .is_err()
    );
  }

  // A proxied request is resolved and connected by the proxy, so IP-address
  // deny rules can only be held against a destination name through a local
  // lookup: a name that does not resolve locally has to fail closed whenever
  // such a rule could apply to its port, and only then.
  #[test]
  fn test_net_connect_unresolved_fails_closed_under_ip_deny_rules() {
    let container = |deny: &[&str], directional: bool| {
      let parser = TestPermissionDescriptorParser;
      let deny: Vec<String> = deny.iter().map(|s| s.to_string()).collect();
      let opts = if directional {
        PermissionsOptions {
          allow_net_connect: Some(svec![]),
          deny_net_connect: Some(deny),
          prompt: false,
          ..Default::default()
        }
      } else {
        PermissionsOptions {
          allow_net: Some(svec![]),
          deny_net: Some(deny),
          prompt: false,
          ..Default::default()
        }
      };
      let perms = Permissions::from_options(&parser, &opts).unwrap();
      PermissionsContainer::new(Arc::new(parser), perms)
    };
    for directional in [false, true] {
      for rule in ["10.0.0.5", "10.0.0.0/8", "[::1]", "10.0.0.5:8080"] {
        let mut perms = container(&[rule], directional);
        assert!(perms.has_net_connect_ip_deny_rules(8080), "{rule}");
        let err = perms
          .check_net_connect_unresolved("only.at.proxy", 8080, "fetch()")
          .unwrap_err();
        assert!(
          err.to_string().contains("\"only.at.proxy:8080\""),
          "{rule}: {err}"
        );
      }
      // A port-scoped IP rule for another port cannot apply.
      let mut perms = container(&["10.0.0.5:9090"], directional);
      assert!(!perms.has_net_connect_ip_deny_rules(8080));
      perms
        .check_net_connect_unresolved("only.at.proxy", 8080, "fetch()")
        .unwrap();
      // Name-form rules are compared before any lookup, so they never make
      // an unresolvable name fail.
      let mut perms = container(&["evil.example.com"], directional);
      assert!(!perms.has_net_connect_ip_deny_rules(8080));
      perms
        .check_net_connect_unresolved("only.at.proxy", 8080, "fetch()")
        .unwrap();
    }
    // Import deny rules are separate from net ones.
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        deny_import: Some(svec!["10.0.0.0/8"]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(perms.has_import_ip_deny_rules(443));
    assert!(!perms.has_net_connect_ip_deny_rules(443));
    assert!(
      perms
        .check_import_unresolved("only.at.proxy", 443, "import()")
        .is_err()
    );
  }

  // The hop to an environment proxy is not subject to `--allow-net`, but a
  // name-form `--deny-net` naming the proxy host has to stop it.
  #[test]
  fn test_net_connect_deny_only_by_name() {
    for directional in [false, true] {
      let parser = TestPermissionDescriptorParser;
      let opts = if directional {
        PermissionsOptions {
          allow_net_connect: Some(svec!["example.com"]),
          deny_net_connect: Some(svec!["proxy.internal", "localhost:3128"]),
          prompt: false,
          ..Default::default()
        }
      } else {
        PermissionsOptions {
          allow_net: Some(svec!["example.com"]),
          deny_net: Some(svec!["proxy.internal", "localhost:3128"]),
          prompt: false,
          ..Default::default()
        }
      };
      let perms = Permissions::from_options(&parser, &opts).unwrap();
      let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
      for (host, port) in [("proxy.internal", 8080), ("localhost", 3128)] {
        assert!(
          perms
            .check_net_connect_deny_only(&(host, Some(port)), "fetch() proxy")
            .is_err(),
          "{host}:{port}"
        );
      }
      // Not allowed, but not denied either: the deny-only check passes it.
      for (host, port) in [("other.proxy", 8080), ("localhost", 8080)] {
        perms
          .check_net_connect_deny_only(&(host, Some(port)), "fetch() proxy")
          .unwrap();
      }
    }
  }

  // denext: which --allow-sys name, if any, grants reading a /proc or /sys
  // path; everything else stays behind --allow-all.
  #[test]
  fn linux_special_read_sys_kinds() {
    let own = Some(4242);
    let kind = |p: &str| linux_special_read_sys_kind(Path::new(p), own);
    for (path, expected) in [
      ("/proc/cpuinfo", Some("cpus")),
      ("/proc/stat", Some("cpus")),
      ("/proc/meminfo", Some("systemMemoryInfo")),
      ("/proc/loadavg", Some("loadavg")),
      ("/proc/uptime", Some("osUptime")),
      ("/proc/version", Some("osRelease")),
      ("/sys/devices/system/cpu", Some("cpus")),
      (
        "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
        Some("cpus"),
      ),
      ("/sys/fs/cgroup/memory.max", Some("systemMemoryInfo")),
      (
        "/sys/fs/cgroup/user.slice/memory.current",
        Some("systemMemoryInfo"),
      ),
      ("/sys/fs/cgroup/memory.swap.max", Some("systemMemoryInfo")),
      ("/sys/fs/cgroup/cpu.max", Some("cpus")),
      ("/sys/fs/cgroup/pids.current", Some("processes")),
      // This process.
      ("/proc/self/status", Some("processInfo")),
      ("/proc/self/stat", Some("processInfo")),
      ("/proc/self/statm", Some("processInfo")),
      ("/proc/self/maps", Some("processInfo")),
      ("/proc/self/cgroup", Some("processInfo")),
      ("/proc/self/limits", Some("processInfo")),
      ("/proc/thread-self/status", Some("processInfo")),
      ("/proc/4242/maps", Some("processInfo")),
      ("/proc/self/task/4243/status", Some("processInfo")),
      ("/proc/4242/task/4243/limits", Some("processInfo")),
      ("/proc/self/comm", Some("processInfo")),
      ("/proc/self/cmdline", Some("processInfo")),
      ("/proc/4242/cmdline", Some("processInfo")),
      // Other processes: the listing only.
      ("/proc", Some("processes")),
      ("/proc/1/stat", Some("processes")),
      ("/proc/1/status", Some("processes")),
      ("/proc/1/cmdline", Some("processes")),
      ("/proc/1/comm", Some("processes")),
      ("/proc/1/task/7/comm", Some("processes")),
      // Another process's (or a thread of this one's) private files.
      ("/proc/1/maps", None),
      ("/proc/1/limits", None),
      ("/proc/4243/maps", None),
      ("/proc/1/task/7/maps", None),
      // Control surfaces.
      ("/proc/self/mem", None),
      ("/proc/self/root", None),
      ("/proc/self/root/etc/shadow", None),
      ("/proc/self/cwd", None),
      ("/proc/self/exe", None),
      ("/proc/self/fd/3", None),
      ("/proc/self/map_files/7f-80", None),
      ("/proc/self/oom_score_adj", None),
      ("/proc/self/attr/current", None),
      ("/proc/self/environ", None),
      ("/proc/1/mem", None),
      ("/proc/1/task/7/mem", None),
      ("/proc/thread-self/task/7/status", None),
      ("/proc/self", None),
      ("/proc/sys/kernel/hostname", None),
      ("/proc/kcore", None),
      ("/sys/kernel/debug", None),
      ("/sys/fs/cgroup/cgroup.procs", None),
      ("/sys/fs/cgroup/memory.pressure", None),
      ("/sys/fs/cgroup/io.max", None),
      ("/dev/sda", None),
      // A `..` left in the path is never matched (`.` is a no-op the path
      // components drop, as the kernel does).
      ("/proc/self/../1/mem", None),
      ("/proc/self/../cpuinfo", None),
      ("/proc/./cpuinfo", Some("cpus")),
    ] {
      assert_eq!(kind(path), expected, "{path}");
    }
    // With this process's number unknown, no number is this process.
    let unknown = |p: &str| linux_special_read_sys_kind(Path::new(p), None);
    assert_eq!(unknown("/proc/4242/maps"), None);
    assert_eq!(unknown("/proc/4242/cmdline"), Some("processes"));
    assert_eq!(unknown("/proc/self/maps"), Some("processInfo"));
  }

  // denext: the pid compared with `/proc/<pid>` paths is the one the mounted
  // /proc gives this process.
  #[cfg(target_os = "linux")]
  #[test]
  fn proc_self_pid_is_the_proc_self_link() {
    #[allow(clippy::disallowed_methods, reason = "the host's procfs")]
    let link = std::fs::read_link("/proc/self").unwrap();
    assert_eq!(
      proc_self_pid().map(|pid| pid.to_string()),
      Some(link.to_string_lossy().into_owned())
    );
  }

  // denext: the process names are granted only when named: a bare sys grant
  // doesn't hold them, for checks, queries, requests and worker permissions.
  #[test]
  fn sys_process_names_need_a_named_grant() {
    let parser = TestPermissionDescriptorParser;
    let make = |allow: Option<Vec<String>>, deny: Option<Vec<String>>| {
      PermissionsContainer::new(
        Arc::new(TestPermissionDescriptorParser),
        Permissions::from_options(
          &parser,
          &PermissionsOptions {
            allow_sys: allow,
            deny_sys: deny,
            prompt: false,
            ..Default::default()
          },
        )
        .unwrap(),
      )
    };
    let bare = make(Some(vec![]), None);
    for name in ["processInfo", "processes"] {
      let err = bare.check_sys(name, "test").unwrap_err().to_string();
      assert!(err.contains(&format!("--allow-sys={name}")), "{err}");
      assert!(
        err.contains("a bare --allow-sys does not grant it"),
        "{err}"
      );
      assert_eq!(bare.query_sys(Some(name)).unwrap(), PermissionState::Prompt);
      assert_eq!(
        bare.request_sys(Some(name)).unwrap(),
        PermissionState::Denied
      );
      assert!(bare.check_sys(name, "test").is_err());
      let named = make(Some(vec![name.to_string()]), None);
      assert!(named.check_sys(name, "test").is_ok());
      assert_eq!(
        named.query_sys(Some(name)).unwrap(),
        PermissionState::Granted
      );
      let denied = make(Some(vec![name.to_string()]), Some(svec![name]));
      assert!(denied.check_sys(name, "test").is_err());
      // A worker of a bare-sys parent can't be given the name.
      let child = || {
        let mut child = ChildPermissionsArg::none();
        child.sys =
          ChildUnaryPermissionArg::GrantedList(vec![name.to_string()]);
        child
      };
      assert!(bare.create_child_permissions(child()).is_err());
      let mut granted = ChildPermissionsArg::none();
      granted.sys = ChildUnaryPermissionArg::Granted;
      let worker = bare.create_child_permissions(granted).unwrap();
      assert!(worker.check_sys(name, "test").is_err());
      // Named in the parent, or --allow-all: the worker may have it.
      assert!(named.create_child_permissions(child()).is_ok());
      let all = PermissionsContainer::new(
        Arc::new(TestPermissionDescriptorParser),
        Permissions::allow_all(),
      );
      assert!(all.check_sys(name, "test").is_ok());
      assert_eq!(all.query_sys(Some(name)).unwrap(), PermissionState::Granted);
      let worker = all.create_child_permissions(child()).unwrap();
      assert!(worker.check_sys(name, "test").is_ok());
    }
    // The other names are still in a bare grant.
    assert!(bare.check_sys("cpus", "test").is_ok());
    assert_eq!(
      bare.query_sys(Some("osRelease")).unwrap(),
      PermissionState::Granted
    );
    assert_eq!(bare.query_sys(None).unwrap(), PermissionState::Granted);
  }

  // denext: `-A` next to a deny keeps every grant the deny doesn't name, as
  // upstream does, so the process names `-A` grants stay granted; a deny
  // that names them (or the whole of sys) still holds.
  #[test]
  fn sys_process_names_under_allow_all_with_denies() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let all = |extra: PermissionsOptions| {
      let opts = PermissionsOptions {
        allow_env: Some(vec![]),
        allow_net: Some(vec![]),
        allow_ffi: Some(vec![]),
        allow_read: Some(vec![]),
        allow_run: Some(vec![]),
        allow_sys: Some(vec![]),
        allow_write: Some(vec![]),
        allow_import: Some(vec![]),
        allow_midi: Some(vec![]),
        prompt: false,
        ..extra
      };
      PermissionsContainer::new(
        Arc::new(TestPermissionDescriptorParser),
        Permissions::from_options(&parser, &opts).unwrap(),
      )
    };
    let child = |name: &str| {
      let mut child = ChildPermissionsArg::none();
      child.sys = ChildUnaryPermissionArg::GrantedList(vec![name.to_string()]);
      child
    };
    for (label, extra) in [
      (
        "deny-read",
        PermissionsOptions {
          deny_read: Some(svec!["/secret"]),
          ..Default::default()
        },
      ),
      (
        "deny-net",
        PermissionsOptions {
          deny_net: Some(svec!["169.254.169.254"]),
          ..Default::default()
        },
      ),
      (
        "deny-env",
        PermissionsOptions {
          deny_env: Some(vec![]),
          ..Default::default()
        },
      ),
      (
        "deny-sys=hostname",
        PermissionsOptions {
          deny_sys: Some(svec!["hostname"]),
          ..Default::default()
        },
      ),
    ] {
      let perms = all(extra);
      assert!(!perms.inner.lock().all_granted(), "{label}");
      for name in ["processInfo", "processes"] {
        assert!(perms.check_sys(name, "test").is_ok(), "{label}: {name}");
        assert_eq!(
          perms.query_sys(Some(name)).unwrap(),
          PermissionState::Granted,
          "{label}: {name}"
        );
        assert_eq!(
          perms.request_sys(Some(name)).unwrap(),
          PermissionState::Granted,
          "{label}: {name}"
        );
        let worker = perms.create_child_permissions(child(name)).unwrap();
        assert!(worker.check_sys(name, "test").is_ok(), "{label}: {name}");
      }
      // What a deny names stays denied.
      if label == "deny-sys=hostname" {
        assert!(perms.check_sys("hostname", "test").is_err());
      }
      // "All permissions" still means no deny anywhere, as upstream.
      assert!(
        perms
          .check_has_all_permissions(Path::new("/dev/x"))
          .is_err(),
        "{label}"
      );
    }
    // A deny naming a process name, or the whole of sys, still holds it.
    for (label, deny_sys) in [
      ("named", svec!["processInfo", "processes"]),
      ("global", vec![]),
    ] {
      let perms = all(PermissionsOptions {
        deny_sys: Some(deny_sys),
        ..Default::default()
      });
      for name in ["processInfo", "processes"] {
        assert!(perms.check_sys(name, "test").is_err(), "{label}: {name}");
        assert_eq!(
          perms.query_sys(Some(name)).unwrap(),
          PermissionState::Denied,
          "{label}: {name}"
        );
        assert_eq!(
          perms.request_sys(Some(name)).unwrap(),
          PermissionState::Denied,
          "{label}: {name}"
        );
        assert!(
          perms.create_child_permissions(child(name)).is_err(),
          "{label}: {name}"
        );
      }
    }
    // An ignore of the name holds it too.
    let ignored = all(PermissionsOptions {
      deny_read: Some(svec!["/secret"]),
      ..Default::default()
    });
    ignored.inner.lock().sys.descriptors.insert(
      UnaryPermissionDesc::FlagIgnored(SysDescriptor(
        "processInfo".to_string(),
      )),
    );
    assert!(ignored.check_sys("processInfo", "test").is_err());
    assert!(ignored.check_sys("processes", "test").is_ok());
    // Not every permission unscoped: the names need naming, deny or not.
    let partial = PermissionsContainer::new(
      Arc::new(TestPermissionDescriptorParser),
      Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_read: Some(vec![]),
          allow_sys: Some(vec![]),
          deny_read: Some(svec!["/secret"]),
          prompt: false,
          ..Default::default()
        },
      )
      .unwrap(),
    );
    assert!(partial.check_sys("processInfo", "test").is_err());
    // A revoked grant ends it.
    let revoked = all(PermissionsOptions {
      deny_read: Some(svec!["/secret"]),
      ..Default::default()
    });
    revoked.revoke_read(None).unwrap();
    assert!(revoked.check_sys("processInfo", "test").is_err());
  }

  // denext: a class holds only when the resolved path is in it too.
  #[test]
  fn linux_special_read_sys_kind_follows_links() {
    let own = Some(4242);
    let kind = |path: &str, resolved: &str| {
      linux_special_read_sys_kind_resolved(
        Path::new(path),
        Path::new(resolved),
        own,
      )
    };
    // The proc links resolve into the same class.
    assert_eq!(
      kind("/proc/self/status", "/proc/4242/status"),
      Some("processInfo")
    );
    assert_eq!(
      kind("/proc/thread-self/stat", "/proc/4242/task/4243/stat"),
      Some("processInfo")
    );
    assert_eq!(
      kind("/proc/self/comm", "/proc/4242/comm"),
      Some("processInfo")
    );
    assert_eq!(
      kind(
        "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
        "/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq"
      ),
      Some("cpus")
    );
    // A link out of the class is in none.
    for (path, resolved) in [
      (
        "/sys/devices/system/cpu/cpu0/node0/meminfo",
        "/sys/devices/system/node/node0/meminfo",
      ),
      (
        "/sys/devices/system/cpu/cpu0/firmware_node/path",
        "/sys/devices/LNXSYSTM:00/LNXCPU:00/path",
      ),
      ("/sys/devices/system/cpu/cpu0/subsystem", "/sys/bus/cpu"),
      // The pid differs between the walks only for this process.
      ("/proc/self/status", "/proc/1/status"),
      ("/proc/self/maps", "/proc/4243/maps"),
    ] {
      assert_eq!(kind(path, resolved), None, "{path} -> {resolved}");
    }
  }

  // denext: the /proc and /sys classes through check_open, with the paths
  // normalized the way the runtime parser does it.
  #[cfg(target_os = "linux")]
  #[test]
  fn check_open_proc_sys_classes() {
    set_prompter(Box::new(TestPrompter));
    let container = |allow_sys: Option<Vec<String>>, deny_sys: Vec<String>| {
      let parser =
        runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(
          sys_traits::impls::RealSys,
        );
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_read: Some(vec![]),
          allow_write: Some(vec![]),
          allow_sys,
          deny_sys: (!deny_sys.is_empty()).then_some(deny_sys),
          prompt: false,
          ..Default::default()
        },
      )
      .unwrap();
      PermissionsContainer::new(Arc::new(parser), perms)
    };
    let read = |perms: &PermissionsContainer, path: &str| {
      perms
        .check_open(
          Cow::Owned(PathBuf::from(path)),
          OpenAccessKind::Read,
          Some("test"),
        )
        .map(|checked| checked.into_owned_path())
    };
    let write = |perms: &PermissionsContainer, path: &str| {
      perms
        .check_open(
          Cow::Owned(PathBuf::from(path)),
          OpenAccessKind::Write,
          Some("test"),
        )
        .is_ok()
    };
    let own = format!("/proc/{}", std::process::id());
    let classes = [
      (
        "cpus",
        vec!["/proc/cpuinfo", "/proc/stat", "/sys/devices/system/cpu"],
      ),
      ("systemMemoryInfo", vec!["/proc/meminfo"]),
      ("loadavg", vec!["/proc/loadavg"]),
      ("osUptime", vec!["/proc/uptime"]),
      ("osRelease", vec!["/proc/version"]),
      (
        "processInfo",
        vec![
          "/proc/self/status",
          "/proc/thread-self/stat",
          "/proc/self/maps",
        ],
      ),
      (
        "processes",
        vec!["/proc", "/proc/1/stat", "/proc/1/cmdline"],
      ),
    ];
    // Read alone: every class still needs more (it needed --allow-all).
    let none = container(None, vec![]);
    for (_, paths) in &classes {
      for path in paths {
        assert!(read(&none, path).is_err(), "{path}");
      }
    }
    for (kind, paths) in &classes {
      let granted = container(Some(vec![kind.to_string()]), vec![]);
      for path in paths {
        assert!(read(&granted, path).is_ok(), "{kind}: {path}");
        // Never for a write.
        assert!(!write(&granted, path), "{kind}: write {path}");
      }
      // Unscoped --allow-sys grants the system-information names but not
      // the process ones, which take effect only when named; a deny of the
      // name refuses it.
      let all = container(Some(vec![]), vec![]);
      let denied = container(Some(vec![]), vec![kind.to_string()]);
      let named_only = matches!(*kind, "processInfo" | "processes");
      for path in paths {
        assert_eq!(read(&all, path).is_ok(), !named_only, "{kind}: {path}");
        assert!(read(&denied, path).is_err(), "{kind}: denied {path}");
      }
    }
    // --allow-all reads them all.
    let allow_all = PermissionsContainer::new(
      Arc::new(TestPermissionDescriptorParser),
      Permissions::allow_all(),
    );
    for (kind, paths) in &classes {
      for path in paths {
        assert!(read(&allow_all, path).is_ok(), "all: {kind}: {path}");
      }
    }
    let own_status = format!("{own}/status");
    assert!(
      read(&container(Some(svec!["processInfo"]), vec![]), &own_status).is_ok()
    );
    // The control surfaces still need --allow-all, with every sys name and
    // through `..`, `task/<tid>` and thread-self.
    let every = container(Some(vec![]), vec![]);
    for path in [
      "/proc/self/mem".to_string(),
      "/proc/self/root/etc/passwd".to_string(),
      "/proc/self/cwd".to_string(),
      "/proc/self/exe".to_string(),
      "/proc/self/fd/0".to_string(),
      "/proc/1/maps".to_string(),
      "/proc/1/mem".to_string(),
      "/proc/self/../1/mem".to_string(),
      "/proc/self/../1/root".to_string(),
      "/proc/thread-self/../1/mem".to_string(),
      format!("{own}/task/{}/mem", std::process::id()),
      format!("{own}/task/{}/../../../1/mem", std::process::id()),
      "/proc/1/task/1/mem".to_string(),
      "/proc/self/map_files".to_string(),
      "/proc/sys/kernel/hostname".to_string(),
      "/sys/kernel/mm".to_string(),
      "/dev/sda".to_string(),
    ] {
      assert!(read(&every, &path).is_err(), "{path}");
    }
    for path in [
      "/proc/self/oom_score_adj",
      "/proc/self/attr/current",
      "/proc/sys/kernel/hostname",
      "/sys/devices/system/cpu/cpu0/online",
      "/sys/fs/cgroup/memory.max",
      "/proc/self/status",
    ] {
      assert!(!write(&every, path), "write {path}");
    }
    // `..` is removed by name before the check: what is checked is what is
    // opened.
    assert_eq!(
      read(
        &container(Some(svec!["cpus"]), vec![]),
        "/proc/self/../cpuinfo"
      )
      .unwrap(),
      PathBuf::from("/proc/cpuinfo")
    );
    // environ: every permission with no deny; all of --allow-env (or -A
    // next to a deny) isn't enough.
    assert!(read(&every, "/proc/self/environ").is_err());
    let parser = || {
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(
        sys_traits::impls::RealSys,
      )
    };
    let read_and_env = PermissionsContainer::new(
      Arc::new(parser()),
      Permissions::from_options(
        &parser(),
        &PermissionsOptions {
          allow_read: Some(vec![]),
          allow_env: Some(vec![]),
          prompt: false,
          ..Default::default()
        },
      )
      .unwrap(),
    );
    for path in [
      "/proc/self/environ".to_string(),
      "/proc/thread-self/environ".to_string(),
      format!("{own}/environ"),
      "/proc/1/environ".to_string(),
    ] {
      assert!(read(&read_and_env, &path).is_err(), "{path}");
      assert!(read(&allow_all, &path).is_ok(), "all: {path}");
    }
    // A path that doesn't exist resolves to nothing: no class.
    assert!(read(&every, "/proc/self/denext-no-such-file").is_err());
    // /proc/self and /proc/thread-self resolve into this process's entries.
    let process_info = container(Some(svec!["processInfo"]), vec![]);
    assert!(read(&process_info, "/proc/self/status").is_ok());
    assert!(read(&process_info, "/proc/thread-self/status").is_ok());
    // A link under /sys/devices/system/cpu that leads elsewhere in sysfs
    // (`cpuN/node0`, `subsystem`, `firmware_node`, `driver`, where the host
    // has them) needs --allow-all, through the link and below it.
    let cpus = container(Some(svec!["cpus"]), vec![]);
    #[allow(clippy::disallowed_methods, reason = "the host's sysfs")]
    let links: Vec<PathBuf> = std::fs::read_dir("/sys/devices/system/cpu/cpu0")
      .map(|entries| {
        entries
          .filter_map(|e| e.ok())
          .filter(|e| e.file_type().is_ok_and(|t| t.is_symlink()))
          .map(|e| e.path())
          .filter(|p| {
            std::fs::canonicalize(p)
              .is_ok_and(|r| !r.starts_with("/sys/devices/system/cpu"))
          })
          .collect()
      })
      .unwrap_or_default();
    for link in &links {
      let link = link.display().to_string();
      assert!(read(&cpus, &link).is_err(), "{link}");
      assert!(read(&every, &link).is_err(), "{link}");
    }
    // Every CPU device has kernel links out of its directory (`subsystem`
    // at least), so this part always checks something.
    assert!(!links.is_empty(), "no links under cpu0");
    #[allow(clippy::disallowed_methods, reason = "the host's sysfs")]
    let has_node0 =
      std::fs::metadata("/sys/devices/system/cpu/cpu0/node0/meminfo").is_ok();
    if has_node0 {
      assert!(
        read(&cpus, "/sys/devices/system/cpu/cpu0/node0/meminfo").is_err()
      );
    }
    // A file of cpu0's own still reads with `cpus`.
    assert!(read(&cpus, "/sys/devices/system/cpu/online").is_ok());
  }

  #[test]
  fn permission_error_hint_notes_unknown_grants() {
    assert_eq!(
      permission_error_hint("read", false, false),
      "run again with the --allow-read flag"
    );
    assert_eq!(
      permission_error_hint("read", false, true),
      format!(
        "run again with the --allow-read flag{}",
        kernel_sandbox_state::GRANTS_UNKNOWN_NOTE
      )
    );
    assert!(
      permission_error_hint("net", true, true)
        .starts_with("specify the required permissions during compilation using `deno compile --allow-net`")
    );
    assert!(
      permission_error_hint("net", true, true).contains("grants unknown")
    );
  }

  // denext (DENEXT.md item 470): a check made after the open, of the object
  // the descriptor holds: a link swapped in between a path check and the
  // open leads to a file that is refused, and so is a file unlinked since.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn check_opened_checks_where_the_file_is() {
    use sys_traits::EnvTempDir;
    set_prompter(Box::new(TestPrompter));
    let sys = sys_traits::impls::RealSys;
    let base = sys.env_temp_dir().unwrap().join(format!(
      "deno_permissions_check_opened_{}",
      std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("allowed/denied")).unwrap();
    std::fs::create_dir_all(base.join("outside")).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let allowed = base.join("allowed");
    std::fs::write(allowed.join("file"), "inside").unwrap();
    std::fs::write(allowed.join("denied/file"), "denied").unwrap();
    std::fs::write(base.join("outside/secret"), "secret").unwrap();

    let parser =
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(sys);
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![allowed.display().to_string()]),
        deny_read: Some(vec![allowed.join("denied").display().to_string()]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let opened = |path: &Path| {
      let file = std::fs::File::open(path).unwrap();
      perms.check_opened(&file, OpenAccessKind::Read, Some("api"))
    };

    // a file where the grant says
    opened(&allowed.join("file")).unwrap();
    // the path check passes for a regular file; then the name is swapped
    // for a link out of the grant, and the open follows it
    let name = allowed.join("swapped");
    std::fs::write(&name, "inside").unwrap();
    perms
      .check_open(Cow::Borrowed(&name), OpenAccessKind::Read, Some("api"))
      .unwrap();
    std::fs::remove_file(&name).unwrap();
    std::os::unix::fs::symlink(base.join("outside/secret"), &name).unwrap();
    let err = opened(&name).unwrap_err();
    assert!(
      matches!(err, PermissionCheckError::PermissionDenied(_)),
      "{err:?}"
    );
    // ... or for a link into a denied folder inside the grant
    std::fs::remove_file(&name).unwrap();
    std::os::unix::fs::symlink(allowed.join("denied/file"), &name).unwrap();
    assert!(opened(&name).is_err());
    // a link that stays inside the grant is the file it leads to
    std::fs::remove_file(&name).unwrap();
    std::os::unix::fs::symlink(allowed.join("file"), &name).unwrap();
    opened(&name).unwrap();

    // a file unlinked since it was opened can't be told from a swapped one
    let gone = allowed.join("gone");
    std::fs::write(&gone, "x").unwrap();
    let file = std::fs::File::open(&gone).unwrap();
    std::fs::remove_file(&gone).unwrap();
    let err = perms
      .check_opened(&file, OpenAccessKind::Read, Some("api"))
      .unwrap_err();
    assert!(matches!(err, PermissionCheckError::Io(_)), "{err:?}");

    // a descriptor with no path (a pipe) is left to the check before it
    let (reader, _writer) = std::io::pipe().unwrap();
    perms
      .check_opened(&reader, OpenAccessKind::Read, Some("api"))
      .unwrap();

    let _ = std::fs::remove_dir_all(&base);
  }

  // denext: a dynamic `file:` import is read by name, links followed: its
  // resolved path is checked as a read's is.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn check_specifier_checks_where_a_link_leads() {
    use sys_traits::EnvTempDir;
    set_prompter(Box::new(TestPrompter));
    let sys = sys_traits::impls::RealSys;
    let base = sys.env_temp_dir().unwrap().join(format!(
      "deno_permissions_check_specifier_{}",
      std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("allowed/denied")).unwrap();
    std::fs::create_dir_all(base.join("outside")).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let allowed = base.join("allowed");
    std::fs::write(allowed.join("mod.js"), "").unwrap();
    std::fs::write(allowed.join("denied/mod.js"), "").unwrap();
    std::fs::write(base.join("outside/secret.json"), "{}").unwrap();
    std::os::unix::fs::symlink(
      base.join("outside/secret.json"),
      allowed.join("out.json"),
    )
    .unwrap();
    std::os::unix::fs::symlink("../outside", allowed.join("dir")).unwrap();
    std::os::unix::fs::symlink("denied/mod.js", allowed.join("hidden.js"))
      .unwrap();
    std::os::unix::fs::symlink("mod.js", allowed.join("inside.js")).unwrap();

    let parser =
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(sys);
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![allowed.display().to_string()]),
        deny_read: Some(vec![allowed.join("denied").display().to_string()]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let check = |path: PathBuf, kind| {
      perms.check_specifier(&Url::from_file_path(path).unwrap(), kind)
    };
    let dynamic = CheckSpecifierKind::Dynamic;

    check(allowed.join("mod.js"), dynamic).unwrap();
    // a link that stays in the scope, and a name that doesn't exist (the
    // load reports that)
    check(allowed.join("inside.js"), dynamic).unwrap();
    check(allowed.join("missing.js"), dynamic).unwrap();
    // a link out of the scope: the file, and a folder on the way
    assert!(check(allowed.join("out.json"), dynamic).is_err());
    assert!(check(allowed.join("dir/secret.json"), dynamic).is_err());
    // a link into a denied folder
    assert!(check(allowed.join("hidden.js"), dynamic).is_err());
    // a static import is the graph's, checked when it was built
    check(allowed.join("out.json"), CheckSpecifierKind::Static).unwrap();

    let _ = std::fs::remove_dir_all(&base);
  }

  // denext (DENEXT.md item 129): a confined lifecycle-script jail lets a
  // scoped `deno` create symlinks whose link and target both stay within its
  // write roots (electron's app bundle); without the jail roots, or for a
  // target or link outside them, symlinks still need unscoped grants.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_check_symlink_jail_roots() {
    use sys_traits::EnvTempDir;
    set_prompter(Box::new(TestPrompter));
    let sys = sys_traits::impls::RealSys;
    let base = sys.env_temp_dir().unwrap().join(format!(
      "deno_permissions_jail_symlink_{}",
      std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("pkg/Versions/A")).unwrap();
    std::fs::create_dir_all(base.join("other")).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let pkg = base.join("pkg");
    std::os::unix::fs::symlink(&base, pkg.join("out")).unwrap();

    let parser =
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(sys);
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(vec![base.join("other/secret").display().to_string()]),
        allow_write: Some(vec![pkg.display().to_string()]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let roots = vec![pkg.clone()];
    let check = |roots: Option<&[PathBuf]>, target: &str, link: PathBuf| {
      perms
        .check_symlink_with_jail_roots(roots, Path::new(target), &link, "api")
        .is_ok()
    };
    let current = pkg.join("Versions/Current");

    // scoped write: refused without the jail's roots, as upstream
    assert!(!check(None, "A", current.clone()));
    // within the roots: a relative target, one through another link, and
    // one that doesn't exist yet
    assert!(check(Some(&roots), "A", current.clone()));
    std::os::unix::fs::symlink("A", &current).unwrap();
    assert!(check(Some(&roots), "Versions/Current/A", pkg.join("bin")));
    assert!(check(
      Some(&roots),
      "Versions/Current/Libs",
      pkg.join("Libs")
    ));
    assert!(check(Some(&roots), "../pkg/Versions", pkg.join("v")));
    // a target outside the roots
    assert!(!check(Some(&roots), "/", pkg.join("root")));
    assert!(!check(Some(&roots), "../other", pkg.join("o")));
    assert!(!check(Some(&roots), "Versions/../../other", pkg.join("o2")));
    // `..` after a link the kernel follows first
    assert!(!check(Some(&roots), "out/../pkg/x", pkg.join("o3")));
    // a target behind a link that leaves the roots
    assert!(!check(Some(&roots), "out/other", pkg.join("o4")));
    // a link outside the roots
    assert!(!check(
      Some(&roots),
      &pkg.display().to_string(),
      base.join("other/l")
    ));
    // roots wider than the write grant: the grant still applies
    let wide = vec![base.clone()];
    assert!(!check(Some(&wide), "pkg", base.join("other/l")));
    assert!(!check(Some(&wide), "../other", pkg.join("o5")));

    // denext (DENEXT.md item 297): a target outside the roots that is a
    // readable program passes (node-gyp's `node_gyp_bins/python3`), named
    // directly or through a link; a plain file, a directory, a missing
    // path or a program under a deny-read path does not
    use std::os::unix::fs::PermissionsExt;
    let program = base.join("other/python3");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
      .unwrap();
    std::fs::write(base.join("other/data"), "x").unwrap();
    std::fs::set_permissions(
      base.join("other/data"),
      std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    std::fs::write(base.join("other/secret"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(
      base.join("other/secret"),
      std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(&program, base.join("python")).unwrap();
    let program_text = program.display().to_string();
    // refused without the jail's roots, as upstream
    assert!(!check(None, &program_text, pkg.join("python3")));
    assert!(check(Some(&roots), &program_text, pkg.join("python3")));
    assert!(check(Some(&roots), "../other/python3", pkg.join("p2")));
    assert!(check(Some(&roots), "../python", pkg.join("p3")));
    assert!(check(Some(&roots), "out/other/python3", pkg.join("p4")));
    assert!(!check(Some(&roots), "../other/data", pkg.join("p5")));
    assert!(!check(Some(&roots), "../other", pkg.join("p6")));
    assert!(!check(Some(&roots), "../other/missing", pkg.join("p7")));
    assert!(!check(Some(&roots), "../other/secret", pkg.join("p8")));
    // the link itself must still lie within the roots
    assert!(!check(Some(&roots), &program_text, base.join("other/p9")));
    let _ = std::fs::remove_dir_all(&base);
  }

  /// A scratch tree for the resolved-path tests: `base/safe` (the allow
  /// scope) holding `file.txt`, `inner -> file.txt`, `link ->
  /// ../outside/secret.txt`, `dirlink -> ../outside` and `dangling ->
  /// ../outside/new.txt` (missing), `base/outside` holding `secret.txt` and
  /// `dir/`, and `rootlink -> base` beside `base` (a root reached through a
  /// symlink, as macOS's `/tmp` -> `/private/tmp`). Returns the canonical
  /// `base` and `rootlink`.
  #[cfg(unix)]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn resolved_scope_tree(name: &str) -> (PathBuf, PathBuf) {
    use sys_traits::EnvTempDir;
    let parent = sys_traits::impls::RealSys
      .env_temp_dir()
      .unwrap()
      .join(format!("deno_permissions_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&parent);
    std::fs::create_dir_all(parent.join("base/safe")).unwrap();
    std::fs::create_dir_all(parent.join("base/outside/dir")).unwrap();
    let parent = std::fs::canonicalize(&parent).unwrap();
    let base = parent.join("base");
    std::fs::write(base.join("safe/file.txt"), "ok").unwrap();
    std::fs::write(base.join("outside/secret.txt"), "secret").unwrap();
    let safe = base.join("safe");
    std::os::unix::fs::symlink("file.txt", safe.join("inner")).unwrap();
    std::os::unix::fs::symlink("../outside/secret.txt", safe.join("link"))
      .unwrap();
    std::os::unix::fs::symlink("../outside", safe.join("dirlink")).unwrap();
    std::os::unix::fs::symlink("../outside/new.txt", safe.join("dangling"))
      .unwrap();
    std::os::unix::fs::symlink(&base, parent.join("rootlink")).unwrap();
    (base, parent.join("rootlink"))
  }

  #[cfg(unix)]
  fn resolved_scope_perms(
    read: &[&Path],
    write: &[&Path],
  ) -> PermissionsContainer {
    let to_strings = |paths: &[&Path]| {
      Some(
        paths
          .iter()
          .map(|path| path.display().to_string())
          .collect::<Vec<_>>(),
      )
    };
    let parser =
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(
        sys_traits::impls::RealSys,
      );
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: to_strings(read),
        allow_write: to_strings(write),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    PermissionsContainer::new(Arc::new(parser), perms)
  }

  // denext (DENEXT.md 286): an allow scope holds on the path an access
  // reaches, not only on the path it names. Before, only the deny scopes
  // were re-checked on the resolved path, so a symlink inside an allowed
  // directory reached any file.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_allow_scope_checked_on_resolved_target() {
    set_prompter(Box::new(TestPrompter));
    let (base, _) = resolved_scope_tree("allow_resolved");
    let safe = base.join("safe");
    let perms = resolved_scope_perms(&[&safe], &[&safe]);
    let open = |path: PathBuf, kind: OpenAccessKind| {
      perms
        .check_open(Cow::Owned(path), kind, Some("api"))
        .is_ok()
    };
    use OpenAccessKind::*;

    // within the scope, a link inside it included
    assert!(open(safe.join("file.txt"), Read));
    assert!(open(safe.join("inner"), Read));
    assert!(open(safe.join("inner"), Write));
    assert!(open(safe.join("new.txt"), Write));
    // the link itself, not followed (lstat, readlink, unlink)
    assert!(open(safe.join("link"), ReadNoFollow));
    assert!(open(safe.join("link"), WriteNoFollow));
    assert!(
      perms
        .check_write_partial(Cow::Owned(safe.join("link")), "api")
        .is_ok()
    );

    // a link to a file outside the scope
    assert!(!open(safe.join("link"), Read));
    assert!(!open(safe.join("link"), Write));
    assert!(!open(safe.join("link"), ReadWrite));
    // through a linked directory: an existing and a missing final name
    assert!(!open(safe.join("dirlink/secret.txt"), Read));
    assert!(!open(safe.join("dirlink/secret.txt"), ReadNoFollow));
    assert!(!open(safe.join("dirlink/new.txt"), Write));
    assert!(!open(safe.join("dirlink/new.txt"), WriteNoFollow));
    assert!(!open(safe.join("dirlink"), Read)); // readDir, realPath
    // a dangling link: a write creates the file at the target
    assert!(!open(safe.join("dangling"), Write));
    // `..` is lexical in the path as given; after a linked directory the
    // name still resolves through it
    assert!(open(safe.join("dirlink/../file.txt"), Read));
    assert!(!open(safe.join("dirlink/dir/../secret.txt"), Read));
    // the no-follow write checks (remove, rename, recursive remove)
    assert!(
      perms
        .check_write_partial(Cow::Owned(safe.join("dirlink/secret.txt")), "api")
        .is_err()
    );
    assert!(
      perms
        .check_write(Cow::Owned(safe.join("dirlink/dir")), "api")
        .is_err()
    );
    // the strict check on a path a change lands on (chmod, chown, cp)
    assert!(
      perms
        .check_write_resolved(&safe.join("file.txt"), "api")
        .is_ok()
    );
    assert!(
      perms
        .check_write_resolved(&base.join("outside/secret.txt"), "api")
        .is_err()
    );
    // the error names the resolved path
    let err = perms
      .check_open(Cow::Owned(safe.join("link")), Read, Some("api"))
      .unwrap_err()
      .to_string();
    assert!(err.contains("outside"), "{err}");

    // the outside tree, once allowed, is reachable through the links
    let wide = resolved_scope_perms(&[&safe, &base.join("outside")], &[&safe]);
    assert!(
      wide
        .check_open(Cow::Owned(safe.join("link")), Read, Some("api"))
        .is_ok()
    );
    assert!(
      wide
        .check_open(Cow::Owned(safe.join("dangling")), Write, Some("api"))
        .is_err()
    );
    let _ = std::fs::remove_dir_all(base.parent().unwrap());
  }

  // denext (DENEXT.md 286): a scope written through a symlinked root (macOS's
  // `/tmp`, a temp folder under `/var`, a project behind a link) also covers
  // its resolved location, so the resolved-path check keeps legitimate
  // accesses working; a link out of it is still refused.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_allow_scope_under_a_symlinked_root() {
    set_prompter(Box::new(TestPrompter));
    let (base, rootlink) = resolved_scope_tree("allow_resolved_root");
    let scope = rootlink.join("safe");
    let perms = resolved_scope_perms(&[&scope], &[&scope]);
    let open = |path: PathBuf, kind: OpenAccessKind| {
      perms
        .check_open(Cow::Owned(path), kind, Some("api"))
        .is_ok()
    };
    use OpenAccessKind::*;
    assert!(open(scope.join("file.txt"), Read));
    assert!(open(scope.join("inner"), Read));
    assert!(open(scope.join("new.txt"), Write));
    assert!(open(scope.join("new.txt"), WriteNoFollow));
    assert!(open(scope.clone(), Read));
    // the same files by their resolved names
    assert!(open(base.join("safe/file.txt"), Read));
    assert!(open(base.join("safe/new.txt"), Write));
    assert!(
      perms
        .check_write_resolved(&base.join("safe/file.txt"), "api")
        .is_ok()
    );
    // still refused: links out of the scope, and the rest of the root
    assert!(!open(scope.join("link"), Read));
    assert!(!open(scope.join("dirlink/new.txt"), Write));
    assert!(!open(base.join("outside/secret.txt"), Read));
    assert!(!open(rootlink.join("outside/secret.txt"), Read));
    let _ = std::fs::remove_dir_all(base.parent().unwrap());
  }

  // denext (DENEXT.md 286): a scope that is itself a link the user owns
  // names the link, not its target; a root-owned system link (macOS's `/tmp`)
  // grants its target.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_allow_scope_that_is_a_link() {
    set_prompter(Box::new(TestPrompter));
    let (base, _) = resolved_scope_tree("allow_resolved_link_scope");
    let safe = base.join("safe");
    let perms = resolved_scope_perms(&[&safe.join("dirlink")], &[]);
    let open = |path: PathBuf| {
      perms
        .check_open(Cow::Owned(path), OpenAccessKind::Read, Some("api"))
        .is_ok()
    };
    assert!(!open(safe.join("dirlink/secret.txt")));
    assert!(!open(base.join("outside/secret.txt")));
    assert!(!open(safe.join("dirlink")));
    let _ = std::fs::remove_dir_all(base.parent().unwrap());

    #[cfg(target_os = "macos")]
    {
      let tmp = Path::new("/tmp");
      assert!(std::fs::symlink_metadata(tmp).unwrap().is_symlink());
      let perms = resolved_scope_perms(&[tmp], &[tmp]);
      let name = format!("deno_permissions_tmp_scope_{}", std::process::id());
      for kind in [OpenAccessKind::Read, OpenAccessKind::Write] {
        assert!(
          perms
            .check_open(Cow::Owned(tmp.join(&name)), kind, Some("api"))
            .is_ok()
        );
        assert!(
          perms
            .check_open(
              Cow::Owned(Path::new("/private/tmp").join(&name)),
              kind,
              Some("api")
            )
            .is_ok()
        );
      }
    }
  }

  #[cfg(unix)]
  fn deny_scope_perms(
    deny_read: &[&Path],
    deny_write: &[&Path],
    ignore_read: &[&Path],
  ) -> PermissionsContainer {
    let to_strings = |paths: &[&Path]| {
      (!paths.is_empty()).then(|| {
        paths
          .iter()
          .map(|path| path.display().to_string())
          .collect::<Vec<_>>()
      })
    };
    let parser =
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(
        sys_traits::impls::RealSys,
      );
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        allow_write: Some(vec![]),
        deny_read: to_strings(deny_read),
        deny_write: to_strings(deny_write),
        ignore_read: to_strings(ignore_read),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    PermissionsContainer::new(Arc::new(parser), perms)
  }

  // A deny scope written through a symlinked directory (macOS's `/tmp`, any
  // link on the way) was compared only as written, against the path an
  // access names and the path it resolves to, so the deny scope's own
  // resolved location was reachable by its real name.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_deny_scope_written_through_a_link() {
    set_prompter(Box::new(TestPrompter));
    let (base, rootlink) = resolved_scope_tree("deny_resolved_root");
    let deny = rootlink.join("outside");
    let perms = deny_scope_perms(&[&deny], &[&deny], &[]);
    let open = |path: PathBuf, kind: OpenAccessKind| {
      perms
        .check_open(Cow::Owned(path), kind, Some("api"))
        .is_ok()
    };
    use OpenAccessKind::*;
    // as written, and by the real name
    for path in [
      deny.join("secret.txt"),
      base.join("outside/secret.txt"),
      base.join("outside/dir"),
      base.join("outside/new.txt"),
    ] {
      assert!(!open(path.clone(), Read), "{}", path.display());
      assert!(!open(path.clone(), ReadNoFollow), "{}", path.display());
      assert!(!open(path.clone(), Write), "{}", path.display());
      assert!(!open(path.clone(), WriteNoFollow), "{}", path.display());
    }
    // through a link elsewhere that leads into the real location
    assert!(!open(base.join("safe/link"), Read));
    assert!(!open(base.join("safe/dirlink/secret.txt"), Read));
    // a recursive operation over a tree holding the real location
    assert!(perms.check_write(Cow::Owned(base.clone()), "api").is_err());
    assert!(
      perms
        .check_write_resolved(&base.join("outside/secret.txt"), "api")
        .is_err()
    );
    // the rest of the tree is untouched
    assert!(open(base.join("safe/file.txt"), Read));
    assert!(open(base.join("safe/new.txt"), Write));
    assert!(open(base.clone(), Read));
    assert!(perms.query_read_reachable(&base.join("safe/file.txt")));
    assert!(!perms.query_read_reachable(&base.join("outside/secret.txt")));
    assert!(!perms.query_read_reachable(&base.join("safe/link")));

    // `--ignore-read` scopes resolve the same way (reads look like NotFound)
    let perms = deny_scope_perms(&[], &[], &[&deny]);
    assert!(
      perms
        .check_open(
          Cow::Owned(base.join("outside/secret.txt")),
          Read,
          Some("api"),
        )
        .is_err()
    );
    assert!(!perms.query_read_reachable(&base.join("outside/secret.txt")));
    let _ = std::fs::remove_dir_all(base.parent().unwrap());
  }

  // A deny scope that is itself a link covers its target too, whoever owns
  // the link: for a deny, that only takes access away (an allow scope keeps
  // a user-owned link's target out, see `test_allow_scope_that_is_a_link`).
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_deny_scope_that_is_a_link() {
    set_prompter(Box::new(TestPrompter));
    let (base, _) = resolved_scope_tree("deny_resolved_link_scope");
    let safe = base.join("safe");
    let perms =
      deny_scope_perms(&[&safe.join("dirlink")], &[&safe.join("link")], &[]);
    let open = |path: PathBuf, kind: OpenAccessKind| {
      perms
        .check_open(Cow::Owned(path), kind, Some("api"))
        .is_ok()
    };
    use OpenAccessKind::*;
    // the link's own name, and its target by the real name
    assert!(!open(safe.join("dirlink"), ReadNoFollow));
    assert!(!open(safe.join("dirlink/secret.txt"), Read));
    assert!(!open(base.join("outside/secret.txt"), Read));
    assert!(!open(base.join("outside/dir"), Read));
    assert!(!open(base.join("outside/secret.txt"), Write));
    assert!(open(safe.join("file.txt"), Read));
    assert!(open(safe.join("file.txt"), Write));
    let _ = std::fs::remove_dir_all(base.parent().unwrap());

    #[cfg(target_os = "macos")]
    {
      let name = format!("deno_permissions_tmp_deny_{}", std::process::id());
      let deny = Path::new("/tmp").join(&name);
      let perms = deny_scope_perms(&[&deny], &[&deny], &[]);
      for kind in [Read, Write, ReadNoFollow, WriteNoFollow] {
        for path in [deny.join("x"), Path::new("/private/tmp").join(&name)] {
          assert!(
            perms
              .check_open(Cow::Owned(path.clone()), kind, Some("api"))
              .is_err(),
            "{} {kind:?}",
            path.display()
          );
        }
      }
    }
  }

  // denext (DENEXT.md 286): a worker's scope covers its resolved location
  // only where the parent's grants reach it.
  #[cfg(unix)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_worker_allow_scope_resolved_within_parent() {
    set_prompter(Box::new(TestPrompter));
    let (base, rootlink) = resolved_scope_tree("allow_resolved_worker");
    let scope = rootlink.join("safe");
    let parent = resolved_scope_perms(&[&scope], &[&scope]);
    let child_arg = |paths: &[&Path]| ChildPermissionsArg {
      read: ChildUnaryPermissionArg::GrantedList(
        paths
          .iter()
          .map(|path| path.display().to_string())
          .collect(),
      ),
      ..ChildPermissionsArg::none()
    };
    // a scope under the symlinked root: its resolved location comes along
    let child = parent
      .create_child_permissions(child_arg(&[&scope]))
      .unwrap();
    for path in [scope.join("file.txt"), base.join("safe/file.txt")] {
      assert!(
        child
          .check_open(Cow::Owned(path), OpenAccessKind::Read, Some("api"))
          .is_ok()
      );
    }
    // a scope through a link out of the parent's grants: not widened
    let child = parent
      .create_child_permissions(child_arg(&[&scope.join("dirlink")]))
      .unwrap();
    for path in [
      scope.join("dirlink/secret.txt"),
      base.join("outside/secret.txt"),
    ] {
      assert!(
        child
          .check_open(Cow::Owned(path), OpenAccessKind::Read, Some("api"))
          .is_err()
      );
    }
    let _ = std::fs::remove_dir_all(base.parent().unwrap());
  }

  // denext (DENEXT.md 286): a Windows junction or directory symlink inside
  // an allowed directory is resolved like a Unix symlink.
  #[cfg(windows)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_allow_scope_checked_through_a_junction() {
    use sys_traits::EnvTempDir;
    set_prompter(Box::new(TestPrompter));
    let parent = sys_traits::impls::RealSys
      .env_temp_dir()
      .unwrap()
      .join(format!("deno_permissions_junction_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&parent);
    std::fs::create_dir_all(parent.join("safe")).unwrap();
    std::fs::create_dir_all(parent.join("outside")).unwrap();
    std::fs::write(parent.join("outside/secret.txt"), "secret").unwrap();
    std::fs::write(parent.join("safe/file.txt"), "ok").unwrap();
    // Joined by component: `cmd`'s `mklink` would read a `/junction` in a
    // forward-slash path as a switch.
    let junction = parent.join("safe").join("junction");
    let status = std::process::Command::new("cmd")
      .args(["/C", "mklink", "/J"])
      .arg(&junction)
      .arg(parent.join("outside"))
      .output()
      .unwrap();
    assert!(status.status.success(), "{status:?}");
    let safe = parent.join("safe");
    let parser =
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(
        sys_traits::impls::RealSys,
      );
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![safe.display().to_string()]),
        allow_write: Some(vec![safe.display().to_string()]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let open = |path: PathBuf, kind: OpenAccessKind| {
      perms
        .check_open(Cow::Owned(path), kind, Some("api"))
        .is_ok()
    };
    assert!(open(safe.join("file.txt"), OpenAccessKind::Read));
    assert!(!open(junction.join("secret.txt"), OpenAccessKind::Read));
    assert!(!open(junction.join("new.txt"), OpenAccessKind::Write));
    assert!(!open(
      junction.join("secret.txt"),
      OpenAccessKind::WriteNoFollow
    ));
    let _ = std::fs::remove_dir(&junction);
    let _ = std::fs::remove_dir_all(&parent);
  }

  // A deny scope written through a junction also covers the junction's
  // target, by its real name.
  #[cfg(windows)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_deny_scope_written_through_a_junction() {
    use sys_traits::EnvTempDir;
    set_prompter(Box::new(TestPrompter));
    let parent =
      sys_traits::impls::RealSys
        .env_temp_dir()
        .unwrap()
        .join(format!(
          "deno_permissions_deny_junction_{}",
          std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&parent);
    std::fs::create_dir_all(parent.join("real/secret")).unwrap();
    std::fs::write(parent.join("real/secret/file.txt"), "secret").unwrap();
    std::fs::write(parent.join("real/ok.txt"), "ok").unwrap();
    let junction = parent.join("junction");
    let status = std::process::Command::new("cmd")
      .args(["/C", "mklink", "/J"])
      .arg(&junction)
      .arg(parent.join("real"))
      .output()
      .unwrap();
    assert!(status.status.success(), "{status:?}");
    let deny = junction.join("secret").display().to_string();
    let parser =
      runtime_descriptor_parser::RuntimePermissionDescriptorParser::new(
        sys_traits::impls::RealSys,
      );
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        allow_write: Some(vec![]),
        deny_read: Some(vec![deny.clone()]),
        deny_write: Some(vec![deny]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let open = |path: PathBuf, kind: OpenAccessKind| {
      perms
        .check_open(Cow::Owned(path), kind, Some("api"))
        .is_ok()
    };
    let real = parent.join("real/secret/file.txt");
    assert!(!open(
      junction.join("secret/file.txt"),
      OpenAccessKind::Read
    ));
    assert!(!open(real.clone(), OpenAccessKind::Read));
    assert!(!open(real.clone(), OpenAccessKind::Write));
    assert!(!open(real, OpenAccessKind::WriteNoFollow));
    assert!(open(parent.join("real/ok.txt"), OpenAccessKind::Read));
    let _ = std::fs::remove_dir(&junction);
    let _ = std::fs::remove_dir_all(&parent);
  }

  #[test]
  fn test_check_import_deny_resolved_ipv4_mapped() {
    // A name whose AAAA record is `::ffff:127.0.0.1` reaches 127.0.0.1, so a
    // `--deny-import=127.0.0.1` rule must refuse it as it refuses the bare
    // address (the net checks normalize the same way).
    set_prompter(Box::new(TestPrompter));
    for deny_rule in ["127.0.0.1", "127.0.0.1:443"] {
      let parser = TestPermissionDescriptorParser;
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_import: Some(svec!["example.com"]),
          deny_import: Some(vec![deny_rule.to_string()]),
          prompt: false,
          ..Default::default()
        },
      )
      .unwrap();
      let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
      for ip in ["127.0.0.1", "::ffff:127.0.0.1"] {
        assert!(
          perms
            .check_import_resolved(&ip.parse().unwrap(), 443, "api")
            .is_err(),
          "resolved {ip}:443 should be denied by {deny_rule}"
        );
      }
      for ip in ["192.168.1.1", "::ffff:192.168.1.1", "::1"] {
        assert!(
          perms
            .check_import_resolved(&ip.parse().unwrap(), 443, "api")
            .is_ok(),
          "resolved {ip}:443 should not be denied by {deny_rule}"
        );
      }
    }
  }

  #[test]
  fn test_check_net_deny_resolved_ip_subnet() {
    // Regression test: subnet-based deny rules (e.g. --deny-net=127.0.0.0/8)
    // must also block resolved IPs that fall within the subnet, preventing
    // bypasses via numeric hostname aliases (e.g. 2130706433 → 127.0.0.1).
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec![]),
        deny_net: Some(svec!["127.0.0.0/8"]),
        ..Default::default()
      },
    )
    .unwrap();

    // 127.0.0.1 falls within the 127.0.0.0/8 subnet — should be denied.
    let denied_ip = std::net::IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let desc = NetDescriptor(Host::Ip(denied_ip), Some(8000));
    assert!(
      perms.net.check_resolved_ip_deny(&desc).is_err(),
      "resolved 127.0.0.1 should be denied by 127.0.0.0/8 subnet rule"
    );

    // 127.1.2.3 also falls within 127.0.0.0/8 — should be denied.
    let denied_ip2 = std::net::IpAddr::V4(Ipv4Addr::new(127, 1, 2, 3));
    let desc = NetDescriptor(Host::Ip(denied_ip2), Some(9000));
    assert!(
      perms.net.check_resolved_ip_deny(&desc).is_err(),
      "resolved 127.1.2.3 should be denied by 127.0.0.0/8 subnet rule"
    );

    // 192.168.1.1 is outside the subnet — should not be denied.
    let allowed_ip = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));
    let desc = NetDescriptor(Host::Ip(allowed_ip), Some(8000));
    assert!(
      perms.net.check_resolved_ip_deny(&desc).is_ok(),
      "resolved 192.168.1.1 should not be denied by 127.0.0.0/8 subnet rule"
    );
  }

  #[test]
  fn test_check_net_url() {
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec![
          "localhost",
          "deno.land",
          "github.com:3000",
          "127.0.0.1",
          "172.16.0.2:8000",
          "www.github.com:443"
        ]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    let url_tests = vec![
      // Any protocol + port for localhost should be ok, since we don't specify
      ("http://localhost", true),
      ("https://localhost", true),
      ("https://localhost:4443", true),
      ("tcp://localhost:5000", true),
      ("udp://localhost:6000", true),
      // Correct domain + any port and protocol should be ok incorrect shouldn't
      ("https://deno.land/std/example/welcome.ts", true),
      ("https://deno.land:3000/std/example/welcome.ts", true),
      ("https://deno.lands/std/example/welcome.ts", false),
      ("https://deno.lands:3000/std/example/welcome.ts", false),
      // Correct domain + port should be ok all other combinations should err
      ("https://github.com:3000/denoland/deno", true),
      ("https://github.com/denoland/deno", false),
      ("https://github.com:2000/denoland/deno", false),
      ("https://github.net:3000/denoland/deno", false),
      // Correct ipv4 address + any port should be ok others should err
      ("tcp://127.0.0.1", true),
      ("https://127.0.0.1", true),
      ("tcp://127.0.0.1:3000", true),
      ("https://127.0.0.1:3000", true),
      ("tcp://127.0.0.2", false),
      ("https://127.0.0.2", false),
      ("tcp://127.0.0.2:3000", false),
      ("https://127.0.0.2:3000", false),
      // Correct address + port should be ok all other combinations should err
      ("tcp://172.16.0.2:8000", true),
      ("https://172.16.0.2:8000", true),
      ("tcp://172.16.0.2", false),
      ("https://172.16.0.2", false),
      ("tcp://172.16.0.2:6000", false),
      ("https://172.16.0.2:6000", false),
      ("tcp://172.16.0.1:8000", false),
      ("https://172.16.0.1:8000", false),
      // Testing issue #6531 (Network permissions check doesn't account for well-known default ports) so we dont regress
      ("https://www.github.com:443/robots.txt", true),
    ];

    for (url_str, is_ok) in url_tests {
      let u = Url::parse(url_str).unwrap();
      assert_eq!(
        is_ok,
        perms.check_net_connect_url(&u, "api()").is_ok(),
        "{}",
        u
      );
    }
  }

  #[test]
  fn check_specifiers() {
    set_prompter(Box::new(TestPrompter));
    let read_allowlist = if cfg!(target_os = "windows") {
      svec!["C:\\a"]
    } else {
      svec!["/a"]
    };
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(read_allowlist),
        allow_import: Some(svec!["localhost"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);

    let mut fixtures = vec![
      (
        Url::parse("http://localhost:4545/mod.ts").unwrap(),
        CheckSpecifierKind::Static,
        true,
      ),
      (
        Url::parse("http://localhost:4545/mod.ts").unwrap(),
        CheckSpecifierKind::Dynamic,
        true,
      ),
      (
        Url::parse("http://deno.land/x/mod.ts").unwrap(),
        CheckSpecifierKind::Dynamic,
        false,
      ),
      (
        Url::parse("data:text/plain,Hello%2C%20Deno!").unwrap(),
        CheckSpecifierKind::Dynamic,
        true,
      ),
    ];

    if cfg!(target_os = "windows") {
      // a root on a share still needs import access to its host
      fixtures.push((
        Url::parse("file://server/share/entry.ts").unwrap(),
        CheckSpecifierKind::StaticRoot,
        false,
      ));
      fixtures.push((
        Url::parse("file://server/share/dependency.ts").unwrap(),
        CheckSpecifierKind::Static,
        false,
      ));
      fixtures.push((
        Url::parse("file://server/share/dependency.ts").unwrap(),
        CheckSpecifierKind::Dynamic,
        false,
      ));
      fixtures.push((
        Url::parse("file:///C:/a/mod.ts").unwrap(),
        CheckSpecifierKind::Dynamic,
        true,
      ));
      fixtures.push((
        Url::parse("file:///C:/b/mod.ts").unwrap(),
        CheckSpecifierKind::Static,
        true,
      ));
      fixtures.push((
        Url::parse("file:///C:/b/mod.ts").unwrap(),
        CheckSpecifierKind::Dynamic,
        false,
      ));
    } else {
      fixtures.push((
        Url::parse("file:///a/mod.ts").unwrap(),
        CheckSpecifierKind::Dynamic,
        true,
      ));
      fixtures.push((
        Url::parse("file:///b/mod.ts").unwrap(),
        CheckSpecifierKind::Static,
        true,
      ));
      fixtures.push((
        Url::parse("file:///b/mod.ts").unwrap(),
        CheckSpecifierKind::Dynamic,
        false,
      ));
    }

    for (specifier, kind, expected) in fixtures {
      assert_eq!(
        perms.check_specifier(&specifier, kind).is_ok(),
        expected,
        "{}",
        specifier,
      );
    }
  }

  // `localhost` matches no deny rule as written, so a specifier check that
  // stopped at the hostname would let it through — including for a module
  // already in the cache, which never reaches the connector's own check.
  #[test]
  fn check_specifier_resolved_ip_deny() {
    set_prompter(Box::new(TestPrompter));
    let container = |deny_import: Vec<String>| {
      let parser = TestPermissionDescriptorParser;
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_import: Some(vec![]),
          deny_import: Some(deny_import),
          ..Default::default()
        },
      )
      .unwrap();
      PermissionsContainer::new(Arc::new(parser), perms)
    };
    let specifier = Url::parse("http://localhost:4545/mod.ts").unwrap();
    let check = |perms: PermissionsContainer| {
      perms
        .check_specifier(&specifier, CheckSpecifierKind::Static)
        .is_ok()
    };

    assert!(!check(container(svec!["127.0.0.1", "[::1]"])));
    // a subnet covering the resolved address denies it just the same
    assert!(!check(container(svec!["127.0.0.0/8", "[::1]"])));
    // a deny rule for an address `localhost` does not resolve to
    assert!(check(container(svec!["192.0.2.1"])));
    // no IP-literal rule at all, so nothing is resolved
    assert!(check(container(svec!["example.com"])));
  }

  #[test]
  fn windows_network_path_prefixes() {
    for path in [
      r"\\server\share\module.ts",
      r"//server/share/module.ts",
      r"/\server/share/module.ts",
      r"\\?\UNC\server\share\module.ts",
    ] {
      assert!(has_windows_network_path_prefix(Path::new(path)), "{path}");
    }

    for path in [
      r"C:\project\module.ts",
      r"\\?\C:\project\module.ts",
      r"\project\module.ts",
      r"/project/module.ts",
    ] {
      assert!(!has_windows_network_path_prefix(Path::new(path)), "{path}");
    }
  }

  #[test]
  fn windows_network_path_hosts() {
    for (path, host) in [
      (r"\\server\share\module.ts", Some("server")),
      (r"//server/share/module.ts", Some("server")),
      (r"/\server/share/module.ts", Some("server")),
      (r"\\server", Some("server")),
      (r"\\?\UNC\server\share\module.ts", Some("server")),
      (r"\\?\unc\server\share\module.ts", Some("server")),
      (r"//?/UNC/server/share/module.ts", Some("server")),
      (r"\\.\UNC\server\share\module.ts", Some("server")),
      (r"\\10.0.0.1\share\module.ts", Some("10.0.0.1")),
      (r"\\host@SSL\DavWWWRoot\module.ts", Some("host@SSL")),
      // device namespace paths name no host
      (r"\\.\pipe\name", None),
      (r"\\?\GLOBALROOT\Device\module.ts", None),
      (r"\\?\UNC", None),
      (r"\\\server\share", None),
      (r"\\?\C:\project\module.ts", None),
      (r"C:\project\module.ts", None),
      (r"/project/module.ts", None),
    ] {
      assert_eq!(windows_network_path_host(Path::new(path)), host, "{path}");
    }
  }

  #[cfg(windows)]
  #[test]
  fn network_file_import_requires_import_access_to_host() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let container = |options: PermissionsOptions| {
      PermissionsContainer::new(
        Arc::new(TestPermissionDescriptorParser),
        Permissions::from_options(&parser, &options).unwrap(),
      )
    };
    let entry = Url::parse("file://server/share/entry.ts").unwrap();
    let dependency = Url::parse("file://server/share/dependency.ts").unwrap();
    let other_host = Url::parse("file://attacker/share/evil.ts").unwrap();
    let device = Url::parse("file:///%5C.%5Cpipe%5Cname").unwrap();
    let all_kinds = [
      CheckSpecifierKind::StaticRoot,
      CheckSpecifierKind::Static,
      CheckSpecifierKind::Dynamic,
    ];

    // denied by default: --allow-read alone (even all of it) is not enough,
    // and neither is the default import allow list
    let perms = container(PermissionsOptions {
      allow_read: Some(vec![]),
      ..Default::default()
    });
    for kind in all_kinds {
      assert!(perms.check_specifier(&entry, kind).is_err(), "{kind:?}");
      assert!(
        perms.check_specifier(&other_host, kind).is_err(),
        "{kind:?}"
      );
    }

    // import access to the host, plus read access for anything but a root
    let perms = container(PermissionsOptions {
      allow_import: Some(svec!["server"]),
      ..Default::default()
    });
    assert!(
      perms
        .check_specifier(&entry, CheckSpecifierKind::StaticRoot)
        .is_ok()
    );
    assert!(
      perms
        .check_specifier(&dependency, CheckSpecifierKind::Static)
        .is_err()
    );
    for kind in all_kinds {
      assert!(
        perms.check_specifier(&other_host, kind).is_err(),
        "{kind:?}"
      );
    }
    let perms = container(PermissionsOptions {
      allow_read: Some(svec![r"\\server\share"]),
      allow_import: Some(svec!["server"]),
      ..Default::default()
    });
    for kind in all_kinds {
      assert!(perms.check_specifier(&dependency, kind).is_ok(), "{kind:?}");
      assert!(
        perms.check_specifier(&other_host, kind).is_err(),
        "{kind:?}"
      );
    }

    // --deny-import names the host
    let perms = container(PermissionsOptions {
      allow_read: Some(vec![]),
      allow_import: Some(vec![]),
      deny_import: Some(svec!["attacker"]),
      ..Default::default()
    });
    assert!(
      perms
        .check_specifier(&entry, CheckSpecifierKind::StaticRoot)
        .is_ok()
    );
    for kind in all_kinds {
      assert!(
        perms.check_specifier(&other_host, kind).is_err(),
        "{kind:?}"
      );
    }

    // a path with no host needs all import access
    let perms = container(PermissionsOptions {
      allow_read: Some(vec![]),
      allow_import: Some(svec!["server"]),
      ..Default::default()
    });
    assert!(
      perms
        .check_specifier(&device, CheckSpecifierKind::StaticRoot)
        .is_err()
    );
    let perms = container(PermissionsOptions {
      allow_read: Some(vec![]),
      allow_import: Some(vec![]),
      ..Default::default()
    });
    assert!(
      perms
        .check_specifier(&device, CheckSpecifierKind::StaticRoot)
        .is_ok()
    );
  }

  #[cfg(windows)]
  #[test]
  fn windows_file_url_path_classification() {
    for specifier in [
      "file://server/share/module.ts",
      r"file:\\server\share\module.ts",
      "file:///%2Fserver/share/module.ts",
      "file:///%5Cserver/share/module.ts",
      "file:///%2F%2Fserver/share/module.ts",
    ] {
      let path = url_to_file_path(&Url::parse(specifier).unwrap()).unwrap();
      assert!(is_windows_network_path(&path), "{specifier}: {path:?}");
    }

    for specifier in [
      "file:///C:/project/module.ts",
      "file://localhost/C:/project/module.ts",
      // one leading separator: the root of the current drive, not a share
      "file:////server/share/module.ts",
    ] {
      let path = url_to_file_path(&Url::parse(specifier).unwrap()).unwrap();
      assert!(!is_windows_network_path(&path), "{specifier}: {path:?}");
    }
  }

  #[cfg(windows)]
  #[test]
  fn exact_unc_read_descriptor_allows_network_file_import() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec![r"\\server\share\allowed.ts"]),
        allow_import: Some(svec!["server"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);

    assert!(
      perms
        .check_specifier(
          &Url::parse("file://server/share/allowed.ts").unwrap(),
          CheckSpecifierKind::Static,
        )
        .is_ok()
    );
    assert!(
      perms
        .check_specifier(
          &Url::parse("file://server/share/other.ts").unwrap(),
          CheckSpecifierKind::Static,
        )
        .is_err()
    );
  }

  #[test]
  fn test_query() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms1 = Permissions::allow_all();
    let perms2 = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo"]),
        allow_write: Some(svec!["/foo"]),
        allow_ffi: Some(svec!["/foo"]),
        allow_net: Some(svec!["127.0.0.1:8000"]),
        allow_env: Some(svec!["HOME"]),
        allow_sys: Some(svec!["hostname"]),
        allow_run: Some(svec!["/deno"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms3 = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        deny_read: Some(svec!["/foo"]),
        deny_write: Some(svec!["/foo"]),
        deny_ffi: Some(svec!["/foo"]),
        deny_net: Some(svec!["127.0.0.1:8000"]),
        deny_env: Some(svec!["HOME"]),
        deny_sys: Some(svec!["hostname"]),
        deny_run: Some(svec!["deno"]),
        deny_import: Some(svec!["example.com:443"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms4 = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(svec!["/foo"]),
        allow_write: Some(vec![]),
        deny_write: Some(svec!["/foo"]),
        allow_ffi: Some(vec![]),
        deny_ffi: Some(svec!["/foo"]),
        allow_net: Some(vec![]),
        deny_net: Some(svec!["127.0.0.1:8000"]),
        allow_env: Some(vec![]),
        deny_env: Some(svec!["HOME"]),
        allow_sys: Some(vec![]),
        deny_sys: Some(svec!["hostname"]),
        allow_run: Some(vec![]),
        deny_run: Some(svec!["deno"]),
        allow_import: Some(vec![]),
        deny_import: Some(svec!["example.com:443"]),
        ..Default::default()
      },
    )
    .unwrap();
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };
    let write_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_write()
    };
    let ffi_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_ffi()
    };
    #[rustfmt::skip]
    {
      assert_eq!(perms1.read.query(None), PermissionState::Granted);
      assert_eq!(perms1.read.query(Some(&read_query("/foo"))), PermissionState::Granted);
      assert_eq!(perms2.read.query(None), PermissionState::Prompt);
      assert_eq!(perms2.read.query(Some(&read_query("/foo"))), PermissionState::Granted);
      assert_eq!(perms2.read.query(Some(&read_query("/foo/bar"))), PermissionState::Granted);
      assert_eq!(perms3.read.query(None), PermissionState::Prompt);
      assert_eq!(perms3.read.query(Some(&read_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms3.read.query(Some(&read_query("/foo/bar"))), PermissionState::Denied);
      assert_eq!(perms4.read.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.read.query(Some(&read_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms4.read.query(Some(&read_query("/foo/bar"))), PermissionState::Denied);
      assert_eq!(perms4.read.query(Some(&read_query("/bar"))), PermissionState::Granted);
      assert_eq!(perms1.write.query(None), PermissionState::Granted);
      assert_eq!(perms1.write.query(Some(&write_query("/foo"))), PermissionState::Granted);
      assert_eq!(perms2.write.query(None), PermissionState::Prompt);
      assert_eq!(perms2.write.query(Some(&write_query("/foo"))), PermissionState::Granted);
      assert_eq!(perms2.write.query(Some(&write_query("/foo/bar"))), PermissionState::Granted);
      assert_eq!(perms3.write.query(None), PermissionState::Prompt);
      assert_eq!(perms3.write.query(Some(&write_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms3.write.query(Some(&write_query("/foo/bar"))), PermissionState::Denied);
      assert_eq!(perms4.write.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.write.query(Some(&write_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms4.write.query(Some(&write_query("/foo/bar"))), PermissionState::Denied);
      assert_eq!(perms4.write.query(Some(&write_query("/bar"))), PermissionState::Granted);
      assert_eq!(perms1.ffi.query(None), PermissionState::Granted);
      assert_eq!(perms1.ffi.query(Some(&ffi_query("/foo"))), PermissionState::Granted);
      assert_eq!(perms2.ffi.query(None), PermissionState::Prompt);
      assert_eq!(perms2.ffi.query(Some(&ffi_query("/foo"))), PermissionState::Granted);
      assert_eq!(perms2.ffi.query(Some(&ffi_query("/foo/bar"))), PermissionState::Granted);
      assert_eq!(perms3.ffi.query(None), PermissionState::Prompt);
      assert_eq!(perms3.ffi.query(Some(&ffi_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms3.ffi.query(Some(&ffi_query("/foo/bar"))), PermissionState::Denied);
      assert_eq!(perms4.ffi.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.ffi.query(Some(&ffi_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms4.ffi.query(Some(&ffi_query("/foo/bar"))), PermissionState::Denied);
      assert_eq!(perms4.ffi.query(Some(&ffi_query("/bar"))), PermissionState::Granted);
      assert_eq!(perms1.net.query(None), PermissionState::Granted);
      assert_eq!(perms1.net.query(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), None))), PermissionState::Granted);
      assert_eq!(perms2.net.query(None), PermissionState::Prompt);
      assert_eq!(perms2.net.query(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)))), PermissionState::Granted);
      assert_eq!(perms3.net.query(None), PermissionState::Prompt);
      assert_eq!(perms3.net.query(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)))), PermissionState::Denied);
      assert_eq!(perms4.net.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.net.query(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)))), PermissionState::Denied);
      assert_eq!(perms4.net.query(Some(&NetDescriptor(Host::must_parse("192.168.0.1"), Some(8000)))), PermissionState::Granted);
      assert_eq!(perms1.env.query(None), PermissionState::Granted);
      assert_eq!(perms1.env.query(Some("HOME")), PermissionState::Granted);
      assert_eq!(perms2.env.query(None), PermissionState::Prompt);
      assert_eq!(perms2.env.query(Some("HOME")), PermissionState::Granted);
      assert_eq!(perms3.env.query(None), PermissionState::Prompt);
      assert_eq!(perms3.env.query(Some("HOME")), PermissionState::Denied);
      assert_eq!(perms4.env.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.env.query(Some("HOME")), PermissionState::Denied);
      assert_eq!(perms4.env.query(Some("AWAY")), PermissionState::Granted);
      let sys_desc = |name: &str| SysDescriptor::parse(name.to_string()).unwrap();
      assert_eq!(perms1.sys.query(None), PermissionState::Granted);
      assert_eq!(perms1.sys.query(Some(&sys_desc("osRelease"))), PermissionState::Granted);
      assert_eq!(perms2.sys.query(None), PermissionState::Prompt);
      assert_eq!(perms2.sys.query(Some(&sys_desc("hostname"))), PermissionState::Granted);
      assert_eq!(perms3.sys.query(None), PermissionState::Prompt);
      assert_eq!(perms3.sys.query(Some(&sys_desc("hostname"))), PermissionState::Denied);
      assert_eq!(perms4.sys.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.sys.query(Some(&sys_desc("hostname"))), PermissionState::Denied);
      assert_eq!(perms4.sys.query(Some(&sys_desc("uid"))), PermissionState::Granted);
      assert_eq!(perms1.run.query(None), PermissionState::Granted);
      let deno_run_query = RunQueryDescriptor::Path(PathQueryDescriptor::new_known_absolute(Cow::Owned(PathBuf::from("/deno"))).with_requested("deno".to_string()));
      let node_run_query = RunQueryDescriptor::Path(
        PathQueryDescriptor::new_known_absolute(Cow::Owned(PathBuf::from("/node"))).with_requested("node".to_string())
      );
      assert_eq!(perms1.run.query(Some(&deno_run_query)), PermissionState::Granted);
      assert_eq!(perms1.write.query(Some(&write_query("/deno"))), PermissionState::Granted);
      assert_eq!(perms2.run.query(None), PermissionState::Prompt);
      assert_eq!(perms2.run.query(Some(&deno_run_query)), PermissionState::Granted);
      assert_eq!(perms2.write.query(Some(&write_query("/deno"))), PermissionState::Denied);
      assert_eq!(perms3.run.query(None), PermissionState::Prompt);
      assert_eq!(perms3.run.query(Some(&deno_run_query)), PermissionState::Denied);
      assert_eq!(perms4.run.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.run.query(Some(&deno_run_query)), PermissionState::Denied);
      assert_eq!(perms4.run.query(Some(&node_run_query)), PermissionState::Granted);
      assert_eq!(perms3.import.query(None), PermissionState::Prompt);
      assert_eq!(perms3.import.query(Some(&ImportDescriptor(NetDescriptor(Host::must_parse("example.com"), Some(443))))), PermissionState::Denied);
      assert_eq!(perms4.import.query(None), PermissionState::GrantedPartial);
      assert_eq!(perms4.import.query(Some(&ImportDescriptor(NetDescriptor(Host::must_parse("example.com"), Some(443))))), PermissionState::Denied);
      assert_eq!(perms4.import.query(Some(&ImportDescriptor(NetDescriptor(Host::must_parse("deno.land"), Some(443))))), PermissionState::Granted);
    };
    #[rustfmt::skip]
    {
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_read: Some(svec!["/foo/specific"]),
          deny_read: Some(svec!["/foo"]),
          allow_write: Some(svec!["/foo/specific"]),
          deny_write: Some(svec!["/foo"]),
          allow_ffi: Some(svec!["/foo/specific"]),
          deny_ffi: Some(svec!["/foo"]),
          ..Default::default()
        },
      )
      .unwrap();
      assert_eq!(perms.read.query(Some(&read_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms.read.query(Some(&read_query("/"))), PermissionState::Prompt);
      assert_eq!(perms.read.query(Some(&read_query("/foo/specific"))), PermissionState::Granted);
      assert_eq!(perms.read.query(Some(&read_query("/foo/specific/data.txt"))), PermissionState::Granted);
      assert_eq!(perms.write.query(Some(&write_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms.write.query(Some(&write_query("/foo/specific"))), PermissionState::Granted);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo/specific"))), PermissionState::Granted);
    };
    #[rustfmt::skip]
    {
      // flipped above
      let perms = Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_read: Some(svec!["/foo"]),
          deny_read: Some(svec!["/foo/specific"]),
          allow_write: Some(svec!["/foo"]),
          deny_write: Some(svec!["/foo/specific"]),
          allow_ffi: Some(svec!["/foo"]),
          deny_ffi: Some(svec!["/foo/specific"]),
          ..Default::default()
        },
      )
      .unwrap();
      assert_eq!(perms.read.query(Some(&read_query("/foo"))), PermissionState::GrantedPartial);
      assert_eq!(perms.read.query(Some(&read_query("/foo/bar"))), PermissionState::Granted);
      assert_eq!(perms.read.query(Some(&read_query("/"))), PermissionState::Prompt);
      assert_eq!(perms.read.query(Some(&read_query("/foo/specific"))), PermissionState::Denied);
      assert_eq!(perms.read.query(Some(&read_query("/foo/specific/data.txt"))), PermissionState::Denied);
      assert_eq!(perms.write.query(Some(&write_query("/foo"))), PermissionState::GrantedPartial);
      assert_eq!(perms.write.query(Some(&write_query("/foo/bar"))), PermissionState::Granted);
      assert_eq!(perms.write.query(Some(&write_query("/foo/specific"))), PermissionState::Denied);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo"))), PermissionState::GrantedPartial);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo/bar"))), PermissionState::Granted);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo/specific"))), PermissionState::Denied);
    };
  }

  #[test]
  fn test_request() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms: Permissions = Permissions::none_with_prompt();
    let mut perms_no_prompt: Permissions = Permissions::none_without_prompt();
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };
    let write_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_write()
    };
    let ffi_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_ffi()
    };
    #[rustfmt::skip]
    {
      let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
      prompt_value.set(true);
      assert_eq!(perms.read.request(Some(&read_query("/foo"))), PermissionState::Granted);
      assert_eq!(perms.read.query(None), PermissionState::Prompt);
      prompt_value.set(false);
      assert_eq!(perms.read.request(Some(&read_query("/foo/bar"))), PermissionState::Granted);
      prompt_value.set(false);
      assert_eq!(perms.write.request(Some(&write_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms.write.query(Some(&write_query("/foo/bar"))), PermissionState::Prompt);
      prompt_value.set(true);
      assert_eq!(perms.write.request(None), PermissionState::Denied);
      prompt_value.set(false);
      assert_eq!(perms.ffi.request(Some(&ffi_query("/foo"))), PermissionState::Denied);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo/bar"))), PermissionState::Prompt);
      prompt_value.set(true);
      assert_eq!(perms.ffi.request(None), PermissionState::Denied);
      prompt_value.set(true);
      assert_eq!(perms.net.request(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), None))), PermissionState::Granted);
      prompt_value.set(false);
      assert_eq!(perms.net.request(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)))), PermissionState::Granted);
      prompt_value.set(true);
      assert_eq!(perms.env.request(Some("HOME")), PermissionState::Granted);
      assert_eq!(perms.env.query(None), PermissionState::Prompt);
      prompt_value.set(false);
      assert_eq!(perms.env.request(Some("HOME")), PermissionState::Granted);
      prompt_value.set(true);
      let sys_desc = |name: &str| SysDescriptor::parse(name.to_string()).unwrap();
      assert_eq!(perms.sys.request(Some(&sys_desc("hostname"))), PermissionState::Granted);
      assert_eq!(perms.sys.query(None), PermissionState::Prompt);
      prompt_value.set(false);
      assert_eq!(perms.sys.request(Some(&sys_desc("hostname"))), PermissionState::Granted);
      prompt_value.set(true);
      let run_query = RunQueryDescriptor::Path(PathQueryDescriptor::new_known_absolute(Cow::Owned(PathBuf::from("/deno"))).with_requested("deno".to_string()));
      assert_eq!(perms.run.request(Some(&run_query)), PermissionState::Granted);
      assert_eq!(perms.run.query(None), PermissionState::Prompt);
      prompt_value.set(false);
      assert_eq!(perms.run.request(Some(&run_query)), PermissionState::Granted);
      assert_eq!(perms_no_prompt.read.request(Some(&read_query("/foo"))), PermissionState::Denied);
    };
  }

  #[test]
  fn test_revoke() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo", "/foo/baz"]),
        allow_write: Some(svec!["/foo", "/foo/baz"]),
        allow_ffi: Some(svec!["/foo", "/foo/baz"]),
        allow_net: Some(svec!["127.0.0.1", "127.0.0.1:8000"]),
        allow_env: Some(svec!["HOME"]),
        allow_sys: Some(svec!["hostname"]),
        allow_run: Some(svec!["/deno"]),
        ..Default::default()
      },
    )
    .unwrap();
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };
    let write_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_write()
    };
    let ffi_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_ffi()
    };
    #[rustfmt::skip]
    {
      assert_eq!(perms.read.revoke(Some(&read_query("/foo/bar"))), PermissionState::Prompt);
      assert_eq!(perms.read.query(Some(&read_query("/foo"))), PermissionState::Prompt);
      assert_eq!(perms.read.query(Some(&read_query("/foo/baz"))), PermissionState::Granted);
      assert_eq!(perms.write.revoke(Some(&write_query("/foo/bar"))), PermissionState::Prompt);
      assert_eq!(perms.write.query(Some(&write_query("/foo"))), PermissionState::Prompt);
      assert_eq!(perms.write.query(Some(&write_query("/foo/baz"))), PermissionState::Granted);
      assert_eq!(perms.ffi.revoke(Some(&ffi_query("/foo/bar"))), PermissionState::Prompt);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo"))), PermissionState::Prompt);
      assert_eq!(perms.ffi.query(Some(&ffi_query("/foo/baz"))), PermissionState::Granted);
      assert_eq!(perms.net.revoke(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), Some(9000)))), PermissionState::Prompt);
      assert_eq!(perms.net.query(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), None))), PermissionState::Prompt);
      assert_eq!(perms.net.query(Some(&NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)))), PermissionState::Granted);
      assert_eq!(perms.env.revoke(Some("HOME")), PermissionState::Prompt);
      assert_eq!(perms.env.revoke(Some("hostname")), PermissionState::Prompt);
      let run_query = RunQueryDescriptor::Path(PathQueryDescriptor::new_known_absolute(Cow::Owned(PathBuf::from("/deno"))).with_requested("deno".to_string()));
      assert_eq!(perms.run.revoke(Some(&run_query)), PermissionState::Prompt);
    };
  }

  #[test]
  fn test_check() {
    set_prompter(Box::new(TestPrompter));
    let mut perms = Permissions::none_with_prompt();
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };
    let write_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_write()
    };
    let ffi_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_ffi()
    };

    prompt_value.set(true);
    assert!(perms.read.check(&read_query("/foo"), None).is_ok());
    prompt_value.set(false);
    assert!(perms.read.check(&read_query("/foo"), None).is_ok());
    assert!(perms.read.check(&read_query("/bar"), None).is_err());

    prompt_value.set(true);
    assert!(perms.write.check(&write_query("/foo"), None).is_ok());
    prompt_value.set(false);
    assert!(perms.write.check(&write_query("/foo"), None).is_ok());
    assert!(perms.write.check(&write_query("/bar"), None).is_err());

    prompt_value.set(true);
    assert!(perms.ffi.check(&ffi_query("/foo"), None).is_ok());
    prompt_value.set(false);
    assert!(perms.ffi.check(&ffi_query("/foo"), None).is_ok());
    assert!(perms.ffi.check(&ffi_query("/bar"), None).is_err());

    prompt_value.set(true);
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)),
          None
        )
        .is_ok()
    );
    prompt_value.set(false);
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)),
          None
        )
        .is_ok()
    );
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("127.0.0.1"), Some(8001)),
          None
        )
        .is_err()
    );
    assert!(
      perms
        .net
        .check(&NetDescriptor(Host::must_parse("127.0.0.1"), None), None)
        .is_err()
    );
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("deno.land"), Some(8000)),
          None
        )
        .is_err()
    );
    assert!(
      perms
        .net
        .check(&NetDescriptor(Host::must_parse("deno.land"), None), None)
        .is_err()
    );

    let cwd = sys_traits::impls::RealSys.env_current_dir().unwrap();
    prompt_value.set(true);
    assert!(
      perms
        .run
        .check(
          &RunQueryDescriptor::Path(
            PathQueryDescriptor::new_known_absolute(Cow::Owned(
              cwd.join("cat")
            ))
            .with_requested("cat".to_string()),
          ),
          None
        )
        .is_ok()
    );
    prompt_value.set(false);
    assert!(
      perms
        .run
        .check(
          &RunQueryDescriptor::Path(
            PathQueryDescriptor::new_known_absolute(Cow::Owned(
              cwd.join("cat")
            ))
            .with_requested("cat".to_string())
          ),
          None
        )
        .is_ok()
    );
    assert!(
      perms
        .run
        .check(
          &RunQueryDescriptor::Path(
            PathQueryDescriptor::new_known_absolute(Cow::Owned(cwd.join("ls")))
              .with_requested("ls".to_string())
          ),
          None
        )
        .is_err()
    );

    prompt_value.set(true);
    assert!(perms.env.check("HOME", None).is_ok());
    prompt_value.set(false);
    assert!(perms.env.check("HOME", None).is_ok());
    assert!(perms.env.check("PATH", None).is_err());

    prompt_value.set(true);
    assert!(perms.env.check("hostname", None).is_ok());
    prompt_value.set(false);
    assert!(perms.env.check("hostname", None).is_ok());
    assert!(perms.env.check("osRelease", None).is_err());
  }

  #[test]
  fn test_check_fail() {
    set_prompter(Box::new(TestPrompter));
    let mut perms = Permissions::none_with_prompt();
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };
    let write_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_write()
    };
    let ffi_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_ffi()
    };

    prompt_value.set(false);
    assert!(perms.read.check(&read_query("/foo"), None).is_err());
    prompt_value.set(true);
    assert!(perms.read.check(&read_query("/foo"), None).is_err());
    assert!(perms.read.check(&read_query("/bar"), None).is_ok());
    prompt_value.set(false);
    assert!(perms.read.check(&read_query("/bar"), None).is_ok());

    prompt_value.set(false);
    assert!(perms.write.check(&write_query("/foo"), None).is_err());
    prompt_value.set(true);
    assert!(perms.write.check(&write_query("/foo"), None).is_err());
    assert!(perms.write.check(&write_query("/bar"), None).is_ok());
    prompt_value.set(false);
    assert!(perms.write.check(&write_query("/bar"), None).is_ok());

    prompt_value.set(false);
    assert!(perms.ffi.check(&ffi_query("/foo"), None).is_err());
    prompt_value.set(true);
    assert!(perms.ffi.check(&ffi_query("/foo"), None).is_err());
    assert!(perms.ffi.check(&ffi_query("/bar"), None).is_ok());
    prompt_value.set(false);
    assert!(perms.ffi.check(&ffi_query("/bar"), None).is_ok());

    prompt_value.set(false);
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)),
          None
        )
        .is_err()
    );
    prompt_value.set(true);
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("127.0.0.1"), Some(8000)),
          None
        )
        .is_err()
    );
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("127.0.0.1"), Some(8001)),
          None
        )
        .is_ok()
    );
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("deno.land"), Some(8000)),
          None
        )
        .is_ok()
    );
    prompt_value.set(false);
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("127.0.0.1"), Some(8001)),
          None
        )
        .is_ok()
    );
    assert!(
      perms
        .net
        .check(
          &NetDescriptor(Host::must_parse("deno.land"), Some(8000)),
          None
        )
        .is_ok()
    );

    prompt_value.set(false);
    let cwd = sys_traits::impls::RealSys.env_current_dir().unwrap();
    assert!(
      perms
        .run
        .check(
          &RunQueryDescriptor::Path(
            PathQueryDescriptor::new_known_absolute(Cow::Owned(
              cwd.join("cat")
            ))
            .with_requested("cat".to_string())
          ),
          None
        )
        .is_err()
    );
    prompt_value.set(true);
    assert!(
      perms
        .run
        .check(
          &RunQueryDescriptor::Path(
            PathQueryDescriptor::new_known_absolute(Cow::Owned(
              cwd.join("cat")
            ))
            .with_requested("cat".to_string())
          ),
          None
        )
        .is_err()
    );
    assert!(
      perms
        .run
        .check(
          &RunQueryDescriptor::Path(
            PathQueryDescriptor::new_known_absolute(Cow::Owned(cwd.join("ls")))
              .with_requested("ls".to_string())
          ),
          None
        )
        .is_ok()
    );
    prompt_value.set(false);
    assert!(
      perms
        .run
        .check(
          &RunQueryDescriptor::Path(
            PathQueryDescriptor::new_known_absolute(Cow::Owned(cwd.join("ls")))
              .with_requested("ls".to_string())
          ),
          None
        )
        .is_ok()
    );

    prompt_value.set(false);
    assert!(perms.env.check("HOME", None).is_err());
    prompt_value.set(true);
    assert!(perms.env.check("HOME", None).is_err());
    assert!(perms.env.check("PATH", None).is_ok());
    prompt_value.set(false);
    assert!(perms.env.check("PATH", None).is_ok());

    prompt_value.set(false);
    let sys_desc = |name: &str| SysDescriptor::parse(name.to_string()).unwrap();
    assert!(perms.sys.check(&sys_desc("hostname"), None).is_err());
    prompt_value.set(true);
    assert!(perms.sys.check(&sys_desc("hostname"), None).is_err());
    assert!(perms.sys.check(&sys_desc("osRelease"), None).is_ok());
    prompt_value.set(false);
    assert!(perms.sys.check(&sys_desc("osRelease"), None).is_ok());
  }

  #[test]
  #[cfg(windows)]
  fn test_env_windows() {
    set_prompter(Box::new(TestPrompter));
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    let mut perms = Permissions::allow_all();
    perms.env = UnaryPermission {
      granted_global: false,
      ..Permissions::new_unary(
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("HOME"))])),
        None,
        false,
      )
    };

    prompt_value.set(true);
    assert!(perms.env.check("HOME", None).is_ok());
    prompt_value.set(false);
    assert!(perms.env.check("HOME", None).is_ok());
    assert!(perms.env.check("hOmE", None).is_ok());

    assert_eq!(perms.env.revoke(Some("HomE")), PermissionState::Prompt);
  }

  #[test]
  fn test_env_wildcards() {
    set_prompter(Box::new(TestPrompter));
    let _prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    let mut perms = Permissions::allow_all();
    perms.env = UnaryPermission {
      granted_global: false,
      ..Permissions::new_unary(
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("HOME_*"))])),
        None,
        false,
      )
    };
    assert_eq!(perms.env.query(Some("HOME")), PermissionState::Prompt);
    assert_eq!(perms.env.query(Some("HOME_")), PermissionState::Granted);
    assert_eq!(perms.env.query(Some("HOME_TEST")), PermissionState::Granted);

    // assert no privilege escalation
    let parser = TestPermissionDescriptorParser;
    assert!(
      perms
        .env
        .create_child_permissions(
          ChildUnaryPermissionArg::GrantedList(vec!["HOME_SUB".to_string()]),
          |value| parser.parse_env_descriptor(value).map(Some),
        )
        .is_ok()
    );
    assert!(
      perms
        .env
        .create_child_permissions(
          ChildUnaryPermissionArg::GrantedList(vec!["HOME*".to_string()]),
          |value| parser.parse_env_descriptor(value).map(Some),
        )
        .is_err()
    );
    assert!(
      perms
        .env
        .create_child_permissions(
          ChildUnaryPermissionArg::GrantedList(vec!["OUTSIDE".to_string()]),
          |value| parser.parse_env_descriptor(value).map(Some),
        )
        .is_err()
    );
    assert!(
      perms
        .env
        .create_child_permissions(
          // ok because this is a subset of HOME_*
          ChildUnaryPermissionArg::GrantedList(vec!["HOME_S*".to_string()]),
          |value| parser.parse_env_descriptor(value).map(Some),
        )
        .is_ok()
    );
    {
      let mut perms = Permissions::none_without_prompt();
      perms.env = UnaryPermission {
        granted_global: false,
        ..Permissions::new_unary(
          Some(Vec::from([
            EnvDescriptor::new(Cow::Borrowed("PREFIX_ALLOWED*")),
            EnvDescriptor::new(Cow::Borrowed("PREFIX_EXPLICIT_ALLOWED")),
          ])),
          Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("PREFIX*"))])),
          false,
        )
      };
      assert_eq!(
        perms.env.query(Some("PREFIX_TEST")),
        PermissionState::Denied
      );
      assert_eq!(
        perms.env.query(Some("PREFIX_ALLOWED_TEST")),
        PermissionState::Granted
      );
      assert_eq!(
        perms.env.query(Some("PREFIX_EXPLICIT_ALLOWED")),
        PermissionState::Granted
      );
    }
  }

  #[test]
  fn test_env_ignore() {
    set_prompter(Box::new(TestPrompter));
    let _prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    {
      let mut perms = Permissions::none_without_prompt();
      perms.env = UnaryPermission {
        granted_global: false,
        ..Permissions::new_unary_with_ignore(
          Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("ALLOWED_*"))])),
          Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("DENIED_*"))])),
          Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("IGNORED_*"))])),
          false,
        )
      };
      assert_eq!(
        perms.env.query(Some("ALLOWED_TEST")),
        PermissionState::Granted
      );
      assert_eq!(
        perms.env.query(Some("IGNORED_TEST")),
        PermissionState::Ignored
      );
      assert_eq!(
        perms.env.query(Some("DENIED_TEST")),
        PermissionState::Denied
      );
    }
    {
      let mut perms = Permissions::none_without_prompt();
      perms.env = UnaryPermission {
        granted_global: false,
        ..Permissions::new_unary_with_ignore(
          Some(Vec::from([EnvDescriptor::new(Cow::Borrowed(
            "PREFIX_ALLOWED*",
          ))])),
          Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("PREFIX*"))])),
          Some(Vec::from([EnvDescriptor::new(Cow::Borrowed(
            "PREFIX_IGNORED*",
          ))])),
          false,
        )
      };
      assert_eq!(
        perms.env.query(Some("PREFIX_TEST")),
        PermissionState::Denied
      );
      assert_eq!(
        perms.env.query(Some("PREFIX_IGNORED_TEST")),
        PermissionState::Ignored
      );
      assert_eq!(
        perms.env.query(Some("PREFIX_ALLOWED_TEST")),
        PermissionState::Granted
      );
    }
  }

  #[test]
  fn test_read_ignore() {
    set_prompter(Box::new(TestPrompter));
    let _prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    let parser = TestPermissionDescriptorParser;
    {
      let mut perms = Permissions::none_without_prompt();
      perms.read = UnaryPermission {
        granted_global: false,
        ..Permissions::new_unary_with_ignore(
          Some(Vec::from([ReadDescriptor(
            parser.join_path_with_root("allowed"),
          )])),
          Some(Vec::from([ReadDescriptor(
            parser.join_path_with_root("denied"),
          )])),
          Some(Vec::from([ReadDescriptor(
            parser.join_path_with_root("ignored"),
          )])),
          false,
        )
      };
      let allowed_query = parser
        .parse_path_query(Cow::Borrowed(Path::new("/allowed")))
        .unwrap()
        .into_read();
      assert_eq!(
        perms.read.query(Some(&allowed_query)),
        PermissionState::Granted
      );
      let ignored_query = parser
        .parse_path_query(Cow::Borrowed(Path::new("/ignored")))
        .unwrap()
        .into_read();
      assert_eq!(
        perms.read.query(Some(&ignored_query)),
        PermissionState::Ignored
      );
      let denied_query = parser
        .parse_path_query(Cow::Borrowed(Path::new("/denied")))
        .unwrap()
        .into_read();
      assert_eq!(
        perms.read.query(Some(&denied_query)),
        PermissionState::Denied
      );
    }
    {
      let mut perms = Permissions::none_without_prompt();
      perms.read = UnaryPermission {
        granted_global: false,
        ..Permissions::new_unary_with_ignore(
          Some(Vec::from([ReadDescriptor(
            parser.join_path_with_root("prefix/allowed"),
          )])),
          Some(Vec::from([ReadDescriptor(
            parser.join_path_with_root("prefix"),
          )])),
          Some(Vec::from([ReadDescriptor(
            parser.join_path_with_root("prefix/ignored"),
          )])),
          false,
        )
      };
      let denied_query = parser
        .parse_path_query(Cow::Borrowed(Path::new("/prefix/test")))
        .unwrap()
        .into_read();
      assert_eq!(
        perms.read.query(Some(&denied_query)),
        PermissionState::Denied
      );
      let ignored_query = parser
        .parse_path_query(Cow::Borrowed(Path::new("/prefix/ignored/test")))
        .unwrap()
        .into_read();
      assert_eq!(
        perms.read.query(Some(&ignored_query)),
        PermissionState::Ignored
      );
      let allowed_query = parser
        .parse_path_query(Cow::Borrowed(Path::new("/prefix/allowed/test")))
        .unwrap()
        .into_read();
      assert_eq!(
        perms.read.query(Some(&allowed_query)),
        PermissionState::Granted
      );
    }
  }

  #[test]
  fn test_check_partial_denied() {
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_write: Some(vec![]),
        deny_write: Some(svec!["/foo/bar"]),
        ..Default::default()
      },
    )
    .unwrap();

    let write_query = parser
      .parse_path_query(Cow::Borrowed(Path::new("/foo")))
      .unwrap()
      .into_write();
    perms.write.check_partial(&write_query, None).unwrap();
    assert!(perms.write.check(&write_query, None).is_err());
  }

  // Regression test for https://github.com/denoland/deno/issues/27622.
  // Querying a path that is an ancestor of a denied path must succeed for
  // single-path read/write operations (`check_partial`), even though the
  // strict `check` continues to reject it.
  #[test]
  fn test_check_partial_ancestor_of_deny() {
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(svec!["/mnt"]),
        allow_write: Some(vec![]),
        deny_write: Some(svec!["/foo/bar"]),
        ..Default::default()
      },
    )
    .unwrap();

    let root_read = parser
      .parse_path_query(Cow::Borrowed(Path::new("/")))
      .unwrap()
      .into_read();
    perms.read.check_partial(&root_read, None).unwrap();
    assert!(perms.read.check(&root_read, None).is_err());

    let foo_write = parser
      .parse_path_query(Cow::Borrowed(Path::new("/foo")))
      .unwrap()
      .into_write();
    perms.write.check_partial(&foo_write, None).unwrap();
    assert!(perms.write.check(&foo_write, None).is_err());

    // The actually-denied path is still denied under partial semantics.
    let mnt_read = parser
      .parse_path_query(Cow::Borrowed(Path::new("/mnt")))
      .unwrap()
      .into_read();
    assert!(perms.read.check_partial(&mnt_read, None).is_err());
    let mnt_sub_read = parser
      .parse_path_query(Cow::Borrowed(Path::new("/mnt/sub")))
      .unwrap()
      .into_read();
    assert!(perms.read.check_partial(&mnt_sub_read, None).is_err());
  }

  // Recursive remove must keep strict deny semantics: `check_write` rejects an
  // ancestor of a denied path, while the partial checks used by single-path ops
  // (`check_write_partial`, `check_open`) allow it. Without this, a recursive
  // `Deno.remove("/foo", { recursive: true })` under `--deny-write=/foo/bar`
  // would delete the denied descendant.
  #[test]
  fn test_check_write_strict_for_recursive_remove() {
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_write: Some(vec![]),
        deny_write: Some(svec!["/foo/bar"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);

    // Strict write check (used by recursive remove) rejects the ancestor.
    assert!(
      perms
        .check_write(Cow::Borrowed(Path::new("/foo")), "Deno.removeSync()")
        .is_err(),
      "recursive remove of an ancestor of a denied path must be blocked"
    );

    // Partial checks (used by non-recursive remove and other single-path ops)
    // allow the ancestor.
    perms
      .check_write_partial(
        Cow::Borrowed(Path::new("/foo")),
        "Deno.removeSync()",
      )
      .unwrap();
    perms
      .check_open(
        Cow::Borrowed(Path::new("/foo")),
        OpenAccessKind::WriteNoFollow,
        Some("api"),
      )
      .unwrap();

    // The denied path itself is rejected by every variant.
    assert!(
      perms
        .check_write(Cow::Borrowed(Path::new("/foo/bar")), "Deno.removeSync()")
        .is_err()
    );
    assert!(
      perms
        .check_write_partial(
          Cow::Borrowed(Path::new("/foo/bar")),
          "Deno.removeSync()"
        )
        .is_err()
    );
  }

  #[test]
  fn test_check_allow_global_deny_global() {
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(vec![]),
        allow_write: Some(vec![]),
        deny_write: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();

    assert!(perms.read.check_all(None).is_err());
    let read_query = parser
      .parse_path_query(Cow::Borrowed(Path::new("/foo")))
      .unwrap()
      .into_read();
    assert!(perms.read.check(&read_query, None).is_err());

    assert!(perms.write.check_all(None).is_err());
    let write_query = parser
      .parse_path_query(Cow::Borrowed(Path::new("/foo")))
      .unwrap()
      .into_write();
    assert!(perms.write.check(&write_query, None).is_err());
  }

  #[test]
  fn test_net_fully_qualified_domain_name() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec!["allowed.domain", "1.1.1.1"]),
        deny_net: Some(svec!["denied.domain", "2.2.2.2"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
    let cases = [
      ("allowed.domain.", true),
      ("1.1.1.1", true),
      ("denied.domain.", false),
      ("2.2.2.2", false),
    ];

    for (host, is_ok) in cases {
      assert_eq!(perms.check_net_connect(&(host, None), "api").is_ok(), is_ok);
    }
  }

  #[test]
  fn test_net_ip_subnet() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec!["10.0.0.0/24"]),
        deny_net: Some(svec!["192.168.1.0/24", "172.16.0.0/12"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
    let cases = [
      ("10.0.0.1", true),
      ("192.168.1.1", false),
      ("172.16.0.1", false),
    ];

    for (host, is_ok) in cases {
      assert_eq!(perms.check_net_connect(&(host, None), "api").is_ok(), is_ok);
    }
  }

  #[test]
  fn test_net_ipv4_mapped_ipv6() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;

    // Deny an IPv4 address, verify IPv4-mapped IPv6 form is also denied
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(vec![]),
        deny_net: Some(svec!["127.0.0.1"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    // Direct IPv4 is denied
    assert!(
      perms
        .check_net_connect(&("127.0.0.1", None), "api")
        .is_err()
    );
    // IPv4-mapped IPv6 form must also be denied
    assert!(
      perms
        .check_net_connect(&("::ffff:127.0.0.1", None), "api")
        .is_err()
    );
    // Regular IPv6 loopback is a different address, should be allowed
    assert!(perms.check_net_connect(&("::1", None), "api").is_ok());
    // Other IPv4 addresses should be allowed
    assert!(
      perms
        .check_net_connect(&("192.168.1.1", None), "api")
        .is_ok()
    );

    // Allow an IPv4-mapped IPv6, verify it's accessible via IPv4 too
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec!["[::ffff:10.0.0.1]"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    assert!(perms.check_net_connect(&("10.0.0.1", None), "api").is_ok());
    assert!(
      perms
        .check_net_connect(&("::ffff:10.0.0.1", None), "api")
        .is_ok()
    );

    // Port-qualified: deny 127.0.0.1:8080, verify IPv4-mapped form
    // with port is also denied (exercises the SocketAddr parse path)
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(vec![]),
        deny_net: Some(svec!["127.0.0.1:8080"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    assert!(
      perms
        .check_net_connect(&("127.0.0.1", Some(8080)), "api")
        .is_err()
    );
    assert!(
      perms
        .check_net_connect(&("::ffff:127.0.0.1", Some(8080)), "api")
        .is_err()
    );
    // Different port should be allowed
    assert!(
      perms
        .check_net_connect(&("::ffff:127.0.0.1", Some(9090)), "api")
        .is_ok()
    );
  }

  // denext: Web MIDI. A `devices` grant never grants `sysex`; a `sysex`
  // grant covers `devices`; a `devices` denial covers `sysex`.
  #[test]
  fn test_midi_permission() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let from = |opts: PermissionsOptions| {
      Permissions::from_options(&parser, &opts).unwrap()
    };
    use MidiDescriptor::Devices;
    use MidiDescriptor::Sysex;

    let devices = from(PermissionsOptions {
      allow_midi: Some(svec!["devices"]),
      ..Default::default()
    });
    assert_eq!(devices.midi.query(Devices), PermissionState::Granted);
    assert_eq!(devices.midi.query(Sysex), PermissionState::Prompt);

    let sysex = from(PermissionsOptions {
      allow_midi: Some(svec!["sysex"]),
      ..Default::default()
    });
    assert_eq!(sysex.midi.query(Devices), PermissionState::Granted);
    assert_eq!(sysex.midi.query(Sysex), PermissionState::Granted);

    // `--allow-all` (an empty list) grants both
    let all = from(PermissionsOptions {
      allow_midi: Some(vec![]),
      ..Default::default()
    });
    assert!(all.midi.is_allow_all());
    assert_eq!(all.midi.query(Sysex), PermissionState::Granted);

    let deny_sysex = from(PermissionsOptions {
      allow_midi: Some(vec![]),
      deny_midi: Some(svec!["sysex"]),
      ..Default::default()
    });
    assert_eq!(deny_sysex.midi.query(Devices), PermissionState::Granted);
    assert_eq!(deny_sysex.midi.query(Sysex), PermissionState::Denied);

    let deny_devices = from(PermissionsOptions {
      allow_midi: Some(svec!["sysex"]),
      deny_midi: Some(svec!["devices"]),
      ..Default::default()
    });
    assert_eq!(deny_devices.midi.query(Devices), PermissionState::Denied);
    assert_eq!(deny_devices.midi.query(Sysex), PermissionState::Denied);

    let none = from(PermissionsOptions::default());
    assert_eq!(none.midi.query(Devices), PermissionState::Prompt);

    assert!(
      Permissions::from_options(
        &parser,
        &PermissionsOptions {
          allow_midi: Some(svec!["everything"]),
          ..Default::default()
        }
      )
      .is_err()
    );

    // revoking `devices` also drops a `sysex` grant; revoking `sysex` alone
    // keeps `devices`
    let mut perms = from(PermissionsOptions {
      allow_midi: Some(svec!["sysex"]),
      ..Default::default()
    });
    assert_eq!(perms.midi.revoke(Sysex), PermissionState::Prompt);
    assert_eq!(perms.midi.query(Devices), PermissionState::Prompt);
    let mut perms = from(PermissionsOptions {
      allow_midi: Some(svec!["devices", "sysex"]),
      ..Default::default()
    });
    assert_eq!(perms.midi.revoke(Sysex), PermissionState::Prompt);
    assert_eq!(perms.midi.query(Devices), PermissionState::Granted);
    assert_eq!(perms.midi.revoke(Devices), PermissionState::Prompt);

    // prompts: a granted `devices` prompt doesn't grant `sysex`, and a
    // denied `devices` prompt denies `sysex` too
    #[rustfmt::skip]
    {
      let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
      let mut perms = Permissions::none_with_prompt();
      prompt_value.set(true);
      assert_eq!(perms.midi.request(Devices), PermissionState::Granted);
      assert_eq!(perms.midi.query(Sysex), PermissionState::Prompt);
      prompt_value.set(false);
      assert!(perms.midi.check(Sysex, None).is_err());
      assert_eq!(perms.midi.query(Devices), PermissionState::Granted);
      let mut perms = Permissions::none_with_prompt();
      prompt_value.set(false);
      assert_eq!(perms.midi.request(Devices), PermissionState::Denied);
      assert_eq!(perms.midi.query(Sysex), PermissionState::Denied);
    };

    // the refusal names the flag that grants it
    let container = PermissionsContainer::new(
      Arc::new(TestPermissionDescriptorParser),
      Permissions::none_without_prompt(),
    );
    let err = container.check_midi(true, "navigator.requestMIDIAccess()");
    assert!(
      err
        .unwrap_err()
        .to_string()
        .ends_with("--allow-midi=sysex flag"),
    );
    let err = container.check_midi(false, "navigator.requestMIDIAccess()");
    assert!(err.unwrap_err().to_string().ends_with("--allow-midi flag"));
    let container = PermissionsContainer::new(
      Arc::new(TestPermissionDescriptorParser),
      from(PermissionsOptions {
        allow_midi: Some(svec!["devices"]),
        ..Default::default()
      }),
    );
    assert!(container.check_midi(false, "x").is_ok());
    assert!(container.check_midi(true, "x").is_err());
    assert_eq!(container.query_midi(true), PermissionState::Prompt);
  }

  #[test]
  fn test_deserialize_child_permissions_arg() {
    set_prompter(Box::new(TestPrompter));
    assert_eq!(
      ChildPermissionsArg::inherit(),
      ChildPermissionsArg {
        env: ChildUnaryPermissionArg::Inherit,
        net: ChildUnaryPermissionArg::Inherit,
        ffi: ChildUnaryPermissionArg::Inherit,
        import: ChildUnaryPermissionArg::Inherit,
        read: ChildUnaryPermissionArg::Inherit,
        run: ChildUnaryPermissionArg::Inherit,
        sys: ChildUnaryPermissionArg::Inherit,
        write: ChildUnaryPermissionArg::Inherit,
        midi: ChildUnaryPermissionArg::Inherit,
      }
    );
    assert_eq!(
      ChildPermissionsArg::none(),
      ChildPermissionsArg {
        env: ChildUnaryPermissionArg::NotGranted,
        net: ChildUnaryPermissionArg::NotGranted,
        ffi: ChildUnaryPermissionArg::NotGranted,
        import: ChildUnaryPermissionArg::NotGranted,
        read: ChildUnaryPermissionArg::NotGranted,
        run: ChildUnaryPermissionArg::NotGranted,
        sys: ChildUnaryPermissionArg::NotGranted,
        write: ChildUnaryPermissionArg::NotGranted,
        midi: ChildUnaryPermissionArg::NotGranted,
      }
    );
    assert_eq!(
      serde_json::from_value::<ChildPermissionsArg>(json!("inherit")).unwrap(),
      ChildPermissionsArg::inherit()
    );
    assert_eq!(
      serde_json::from_value::<ChildPermissionsArg>(json!("none")).unwrap(),
      ChildPermissionsArg::none()
    );
    assert_eq!(
      serde_json::from_value::<ChildPermissionsArg>(json!({})).unwrap(),
      ChildPermissionsArg::none()
    );
    assert_eq!(
      serde_json::from_value::<ChildPermissionsArg>(json!({
        "env": ["foo", "bar"],
      }))
      .unwrap(),
      ChildPermissionsArg {
        env: ChildUnaryPermissionArg::GrantedList(svec!["foo", "bar"]),
        ..ChildPermissionsArg::none()
      }
    );
    assert_eq!(
      serde_json::from_value::<ChildPermissionsArg>(json!({
        "env": true,
        "net": true,
        "ffi": true,
        "import": true,
        "read": true,
        "run": true,
        "sys": true,
        "write": true,
        "midi": true,
      }))
      .unwrap(),
      ChildPermissionsArg {
        env: ChildUnaryPermissionArg::Granted,
        net: ChildUnaryPermissionArg::Granted,
        ffi: ChildUnaryPermissionArg::Granted,
        import: ChildUnaryPermissionArg::Granted,
        read: ChildUnaryPermissionArg::Granted,
        run: ChildUnaryPermissionArg::Granted,
        sys: ChildUnaryPermissionArg::Granted,
        write: ChildUnaryPermissionArg::Granted,
        midi: ChildUnaryPermissionArg::Granted,
      }
    );
    assert_eq!(
      serde_json::from_value::<ChildPermissionsArg>(json!({
        "env": false,
        "net": false,
        "ffi": false,
        "import": false,
        "read": false,
        "run": false,
        "sys": false,
        "write": false,
        "midi": false,
      }))
      .unwrap(),
      ChildPermissionsArg {
        env: ChildUnaryPermissionArg::NotGranted,
        net: ChildUnaryPermissionArg::NotGranted,
        ffi: ChildUnaryPermissionArg::NotGranted,
        import: ChildUnaryPermissionArg::NotGranted,
        read: ChildUnaryPermissionArg::NotGranted,
        run: ChildUnaryPermissionArg::NotGranted,
        sys: ChildUnaryPermissionArg::NotGranted,
        write: ChildUnaryPermissionArg::NotGranted,
        midi: ChildUnaryPermissionArg::NotGranted,
      }
    );
    assert_eq!(
      serde_json::from_value::<ChildPermissionsArg>(json!({
        "env": ["foo", "bar"],
        "net": ["foo", "bar:8000"],
        "ffi": ["foo", "file:///bar/baz"],
        "import": ["example.com"],
        "read": ["foo", "file:///bar/baz"],
        "run": ["foo", "file:///bar/baz", "./qux"],
        "sys": ["hostname", "osRelease"],
        "write": ["foo", "file:///bar/baz"],
        "midi": ["sysex"],
      }))
      .unwrap(),
      ChildPermissionsArg {
        env: ChildUnaryPermissionArg::GrantedList(svec!["foo", "bar"]),
        net: ChildUnaryPermissionArg::GrantedList(svec!["foo", "bar:8000"]),
        ffi: ChildUnaryPermissionArg::GrantedList(svec![
          "foo",
          "file:///bar/baz"
        ]),
        import: ChildUnaryPermissionArg::GrantedList(svec!["example.com"]),
        read: ChildUnaryPermissionArg::GrantedList(svec![
          "foo",
          "file:///bar/baz"
        ]),
        run: ChildUnaryPermissionArg::GrantedList(svec![
          "foo",
          "file:///bar/baz",
          "./qux"
        ]),
        sys: ChildUnaryPermissionArg::GrantedList(svec![
          "hostname",
          "osRelease"
        ]),
        write: ChildUnaryPermissionArg::GrantedList(svec![
          "foo",
          "file:///bar/baz"
        ]),
        midi: ChildUnaryPermissionArg::GrantedList(svec!["sysex"]),
      }
    );
  }

  // DENEXT.md item 434: the say over a self-fork stays with the program's
  // own permissions and workers that inherit run from them; a worker with
  // its own run permission, a run revoke and a run deny lose it.
  #[test]
  fn self_fork_authorization_follows_the_run_permission() {
    let parser = TestPermissionDescriptorParser;
    // a path every parser here resolves alike: on Windows `/app/bin` has no
    // drive, so the query resolves it onto the current drive while the test
    // parser keeps a deny as written, and they wouldn't compare
    let (app, other) = if cfg!(windows) {
      ("C:\\app\\bin", "C:\\other")
    } else {
      ("/app/bin", "/other")
    };
    let cmd = parser.parse_run_query(app).unwrap();
    let container = |opts: PermissionsOptions| {
      PermissionsContainer::new(
        Arc::new(TestPermissionDescriptorParser),
        Permissions::from_options(&TestPermissionDescriptorParser, &opts)
          .unwrap(),
      )
    };
    let main = container(Default::default());
    assert!(main.may_authorize_self_fork(&cmd));
    let inherit = main
      .create_child_permissions(ChildPermissionsArg::inherit())
      .unwrap();
    assert!(inherit.may_authorize_self_fork(&cmd));
    assert!(
      inherit
        .create_child_permissions(ChildPermissionsArg::inherit())
        .unwrap()
        .may_authorize_self_fork(&cmd)
    );
    for arg in [
      ChildPermissionsArg::none(),
      ChildPermissionsArg {
        run: ChildUnaryPermissionArg::NotGranted,
        ..ChildPermissionsArg::inherit()
      },
    ] {
      let narrowed = main.create_child_permissions(arg).unwrap();
      assert!(!narrowed.may_authorize_self_fork(&cmd));
      // ... and its own workers, inheriting or not.
      assert!(
        !narrowed
          .create_child_permissions(ChildPermissionsArg::inherit())
          .unwrap()
          .may_authorize_self_fork(&cmd)
      );
    }
    // A worker narrowed in any other permission loses it too.
    let narrowed_read = main
      .create_child_permissions(ChildPermissionsArg {
        read: ChildUnaryPermissionArg::NotGranted,
        ..ChildPermissionsArg::inherit()
      })
      .unwrap();
    assert!(!narrowed_read.may_authorize_self_fork(&cmd));
    // Any revoke ends it, not only a run revoke.
    for revoke in [
      &(|c: &PermissionsContainer| {
        c.revoke_net(None).unwrap();
      }) as &dyn Fn(&PermissionsContainer),
      &|c| {
        c.revoke_read(None).unwrap();
      },
      &|c| {
        c.revoke_write(None).unwrap();
      },
      &|c| {
        c.revoke_env(None);
      },
      &|c| {
        c.revoke_sys(None).unwrap();
      },
      &|c| {
        c.revoke_ffi(None).unwrap();
      },
      &|c| {
        c.revoke_import(None).unwrap();
      },
      &|c| {
        c.revoke_midi(false);
      },
    ] {
      let c = container(Default::default());
      revoke(&c);
      assert!(!c.may_authorize_self_fork(&cmd));
    }
    let revoked = container(Default::default());
    revoked.revoke_run(None).unwrap();
    assert!(!revoked.may_authorize_self_fork(&cmd));
    let revoked_one = container(Default::default());
    revoked_one.revoke_run(Some(other)).unwrap();
    assert!(!revoked_one.may_authorize_self_fork(&cmd));
    // deep clones keep it either way
    assert!(!revoked.deep_clone().may_authorize_self_fork(&cmd));
    assert!(
      main
        .deep_clone_without_prompt()
        .may_authorize_self_fork(&cmd)
    );
    for deny in [vec![], vec![app.to_string()]] {
      let denied = container(PermissionsOptions {
        deny_run: Some(deny),
        ..Default::default()
      });
      assert!(!denied.may_authorize_self_fork(&cmd));
    }
    // a deny of another program leaves it
    let other = container(PermissionsOptions {
      deny_run: Some(vec![other.to_string()]),
      ..Default::default()
    });
    assert!(other.may_authorize_self_fork(&cmd));
  }

  #[test]
  fn test_create_child_permissions() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let main_perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_env: Some(vec![]),
        allow_net: Some(svec!["*.foo", "bar"]),
        ..Default::default()
      },
    )
    .unwrap();
    let main_perms = PermissionsContainer::new(Arc::new(parser), main_perms);
    assert_eq!(
      main_perms
        .create_child_permissions(ChildPermissionsArg {
          env: ChildUnaryPermissionArg::Inherit,
          net: ChildUnaryPermissionArg::GrantedList(svec!["foo"]),
          ffi: ChildUnaryPermissionArg::NotGranted,
          ..ChildPermissionsArg::none()
        })
        .unwrap()
        .inner
        .lock()
        .clone(),
      Permissions {
        env: Permissions::new_unary(Some(Vec::new()), None, false),
        net: Permissions::new_unary(
          Some(Vec::from([NetDescriptor::parse_for_list("foo").unwrap()])),
          None,
          false
        ),
        // run is not inherited (DENEXT.md item 434)
        self_fork: false,
        ..Permissions::none_without_prompt()
      }
    );
    assert!(
      main_perms
        .create_child_permissions(ChildPermissionsArg {
          net: ChildUnaryPermissionArg::Granted,
          ..ChildPermissionsArg::none()
        })
        .is_err()
    );
    assert!(
      main_perms
        .create_child_permissions(ChildPermissionsArg {
          net: ChildUnaryPermissionArg::GrantedList(svec!["foo", "bar", "baz"]),
          ..ChildPermissionsArg::none()
        })
        .is_err()
    );
    assert!(
      main_perms
        .create_child_permissions(ChildPermissionsArg {
          ffi: ChildUnaryPermissionArg::GrantedList(svec!["foo"]),
          ..ChildPermissionsArg::none()
        })
        .is_err()
    );
  }

  #[test]
  fn test_create_child_permissions_with_prompt() {
    set_prompter(Box::new(TestPrompter));
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    let main_perms = Permissions::from_options(
      &TestPermissionDescriptorParser,
      &PermissionsOptions {
        prompt: true,
        ..Default::default()
      },
    )
    .unwrap();
    let main_perms = PermissionsContainer::new(
      Arc::new(TestPermissionDescriptorParser),
      main_perms,
    );
    prompt_value.set(true);
    let worker_perms = main_perms
      .create_child_permissions(ChildPermissionsArg {
        read: ChildUnaryPermissionArg::Granted,
        run: ChildUnaryPermissionArg::GrantedList(svec!["foo", "bar"]),
        ..ChildPermissionsArg::none()
      })
      .unwrap();
    // The worker's own run list leaves the self-fork to the run check
    // (DENEXT.md item 434); otherwise the two are the same.
    let mut worker_inner = worker_perms.inner.lock().clone();
    assert!(!worker_inner.self_fork);
    worker_inner.self_fork = true;
    assert_eq!(main_perms.inner.lock().clone(), worker_inner);
    assert_eq!(
      main_perms
        .inner
        .lock()
        .run
        .descriptors
        .iter()
        .filter_map(|d| match d {
          UnaryPermissionDesc::Granted(d) => Some(d.clone()),
          _ => None,
        })
        .collect::<Vec<_>>(),
      Vec::from([
        AllowRunDescriptor(PathDescriptor::new_known_absolute(Cow::Owned(
          PathBuf::from("/bar")
        ))),
        AllowRunDescriptor(PathDescriptor::new_known_absolute(Cow::Owned(
          PathBuf::from("/foo")
        ))),
      ])
    );
  }

  #[test]
  fn test_create_child_permissions_with_inherited_denied_list() {
    set_prompter(Box::new(TestPrompter));
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    let parser = TestPermissionDescriptorParser;
    let main_perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        prompt: true,
        ..Default::default()
      },
    )
    .unwrap();
    let main_perms =
      PermissionsContainer::new(Arc::new(parser.clone()), main_perms);
    prompt_value.set(false);
    assert!(
      main_perms
        .inner
        .lock()
        .write
        .check(
          &parser
            .parse_path_query(Cow::Borrowed(Path::new("foo")))
            .unwrap()
            .into_write(),
          None
        )
        .is_err()
    );
    let worker_perms = main_perms
      .create_child_permissions(ChildPermissionsArg::none())
      .unwrap();
    assert_eq!(
      worker_perms
        .inner
        .lock()
        .write
        .descriptors
        .iter()
        .filter_map(|d| match d {
          UnaryPermissionDesc::FlagDenied(d) => Some(d.clone()),
          _ => None,
        })
        .collect::<Vec<_>>(),
      main_perms
        .inner
        .lock()
        .write
        .descriptors
        .iter()
        .filter_map(|d| match d {
          UnaryPermissionDesc::FlagDenied(d) => Some(d.clone()),
          _ => None,
        })
        .collect::<Vec<_>>()
    );
  }

  #[test]
  fn test_host_parse_for_query() {
    let hosts = &[
      ("deno.land", Some(Host::Fqdn(fqdn!("deno.land")))),
      ("DENO.land", Some(Host::Fqdn(fqdn!("deno.land")))),
      ("deno.land.", Some(Host::Fqdn(fqdn!("deno.land")))),
      (
        "1.1.1.1",
        Some(Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)))),
      ),
      (
        "::1",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)))),
      ),
      (
        "[::1]",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)))),
      ),
      ("[::1", None),
      ("::1]", None),
      ("deno. land", None),
      ("1. 1.1.1", None),
      ("1.1.1.1.", None),
      ("1::1.", None),
      ("deno.land.", Some(Host::Fqdn(fqdn!("deno.land")))),
      (".deno.land", None),
      ("*.deno.land", None),
      // IPv4-mapped IPv6 addresses are normalized to IPv4
      (
        "::ffff:1.1.1.1",
        Some(Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)))),
      ),
      (
        "[::ffff:127.0.0.1]",
        Some(Host::Ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)))),
      ),
      // IPv6 addresses with zone indices
      (
        "fe80::1%18",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
      (
        "[fe80::1%18]",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
      (
        "fe80::1%eth0",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
      (
        "[fe80::1%eth0]",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
    ];

    for (host_str, expected) in hosts {
      assert_eq!(
        Host::parse_for_query(host_str).ok(),
        *expected,
        "{host_str}"
      );
    }
  }

  #[test]
  fn test_host_parse_for_list() {
    let hosts = &[
      ("deno.land", Some(Host::Fqdn(fqdn!("deno.land")))),
      (
        "*.deno.land",
        Some(Host::FqdnWithSubdomainWildcard(fqdn!("deno.land"))),
      ),
      ("DENO.land", Some(Host::Fqdn(fqdn!("deno.land")))),
      ("deno.land.", Some(Host::Fqdn(fqdn!("deno.land")))),
      (
        "1.1.1.1",
        Some(Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)))),
      ),
      (
        "::1",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)))),
      ),
      (
        "[::1]",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)))),
      ),
      ("[::1", None),
      ("::1]", None),
      ("deno. land", None),
      ("1. 1.1.1", None),
      ("1.1.1.1.", None),
      ("1::1.", None),
      ("deno.land.", Some(Host::Fqdn(fqdn!("deno.land")))),
      (".deno.land", None),
      // IPv4-mapped IPv6 addresses are normalized to IPv4
      (
        "::ffff:1.1.1.1",
        Some(Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)))),
      ),
      (
        "[::ffff:127.0.0.1]",
        Some(Host::Ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)))),
      ),
      // IPv6 addresses with zone indices
      (
        "fe80::1%18",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
      (
        "[fe80::1%18]",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
      (
        "fe80::1%eth0",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
      (
        "[fe80::1%eth0]",
        Some(Host::Ip(IpAddr::V6(Ipv6Addr::new(
          0xfe80, 0, 0, 0, 0, 0, 0, 1,
        )))),
      ),
    ];

    for (host_str, expected) in hosts {
      assert_eq!(Host::parse_for_list(host_str).ok(), *expected, "{host_str}");
    }
  }

  #[test]
  fn test_net_descriptor_parse_for_query() {
    let cases = &[
      (
        "deno.land",
        Some(NetDescriptor(Host::Fqdn(fqdn!("deno.land")), None)),
      ),
      (
        "DENO.land",
        Some(NetDescriptor(Host::Fqdn(fqdn!("deno.land")), None)),
      ),
      (
        "deno.land:8000",
        Some(NetDescriptor(Host::Fqdn(fqdn!("deno.land")), Some(8000))),
      ),
      ("*.deno.land", None),
      ("deno.land:", None),
      ("deno.land:a", None),
      ("deno. land:a", None),
      ("deno.land.: a", None),
      (
        "1.1.1.1",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))),
          None,
        )),
      ),
      ("1.1.1.1.", None),
      ("1.1.1.1..", None),
      (
        "1.1.1.1:8000",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))),
          Some(8000),
        )),
      ),
      ("::", None),
      (":::80", None),
      ("::80", None),
      (
        "[::]",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0))),
          None,
        )),
      ),
      ("[::1", None),
      ("::1]", None),
      ("::1]", None),
      ("[::1]:", None),
      ("[::1]:a", None),
      (
        "[::1]:443",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1))),
          Some(443),
        )),
      ),
      ("", None),
      ("deno.land..", None),
      // IPv6 addresses with zone indices (bracketed with port)
      (
        "[fe80::1%18]:1234",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))),
          Some(1234),
        )),
      ),
      (
        "[fe80::1%eth0]:8080",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))),
          Some(8080),
        )),
      ),
    ];

    for (input, expected) in cases {
      assert_eq!(
        NetDescriptor::parse_for_query(input).ok(),
        *expected,
        "'{input}'"
      );
    }
  }

  #[test]
  fn test_net_descriptor_parse_for_list() {
    let cases = &[
      (
        "deno.land",
        Some(NetDescriptor(Host::Fqdn(fqdn!("deno.land")), None)),
      ),
      (
        "DENO.land",
        Some(NetDescriptor(Host::Fqdn(fqdn!("deno.land")), None)),
      ),
      (
        "deno.land:8000",
        Some(NetDescriptor(Host::Fqdn(fqdn!("deno.land")), Some(8000))),
      ),
      (
        "*.deno.land",
        Some(NetDescriptor(
          Host::FqdnWithSubdomainWildcard(fqdn!("deno.land")),
          None,
        )),
      ),
      ("deno.land:", None),
      ("deno.land:a", None),
      ("deno. land:a", None),
      ("deno.land.: a", None),
      (
        "1.1.1.1",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))),
          None,
        )),
      ),
      ("1.1.1.1.", None),
      ("1.1.1.1..", None),
      (
        "1.1.1.1:8000",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))),
          Some(8000),
        )),
      ),
      ("::", None),
      (":::80", None),
      ("::80", None),
      (
        "[::]",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0))),
          None,
        )),
      ),
      ("[::1", None),
      ("::1]", None),
      ("::1]", None),
      ("[::1]:", None),
      ("[::1]:a", None),
      (
        "[::1]:443",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1))),
          Some(443),
        )),
      ),
      ("", None),
      ("deno.land..", None),
      // IPv6 addresses with zone indices (bracketed with port)
      (
        "[fe80::1%18]:1234",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))),
          Some(1234),
        )),
      ),
      (
        "[fe80::1%eth0]:8080",
        Some(NetDescriptor(
          Host::Ip(IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))),
          Some(8080),
        )),
      ),
      // Unix socket rules are POSIX paths on every host (including Windows
      // `deno compile --target=linux`). Lexically normalize `.`/`..` at parse
      // time so the rule matches the call-side path.
      (
        "unix:/var/run/docker.sock",
        Some(NetDescriptor(
          Host::UnixSocket(PathBuf::from("/var/run/docker.sock")),
          None,
        )),
      ),
      (
        "unix:/var/run/../run/./docker.sock",
        Some(NetDescriptor(
          Host::UnixSocket(PathBuf::from("/var/run/docker.sock")),
          None,
        )),
      ),
      ("unix:", None),
      ("unix:relative.sock", None),
      #[cfg(unix)]
      ("unix:C:\\sockets\\app.sock", None),
      #[cfg(windows)]
      (
        r"unix:C:\sockets\app.sock",
        Some(NetDescriptor(
          Host::UnixSocket(
            normalize_path(Cow::Owned(PathBuf::from(r"C:\sockets\app.sock")))
              .into_owned(),
          ),
          None,
        )),
      ),
      #[cfg(windows)]
      (
        r"unix:\\.\pipe\app",
        Some(NetDescriptor(
          Host::UnixSocket(PathBuf::from(r"\\.\pipe\app")),
          None,
        )),
      ),
      #[cfg(windows)]
      (r"unix:\foo", None),
    ];

    for (input, expected) in cases {
      assert_eq!(
        NetDescriptor::parse_for_list(input).ok(),
        *expected,
        "'{input}'"
      );
    }
  }

  #[cfg(windows)]
  #[test]
  fn test_net_unix_named_pipe_match() {
    // Same construction as PermissionsContainer::check_net_unix_socket:
    // the query is the call-side path, not re-parsed as a unix: rule.
    let allow = NetDescriptor::parse_for_list(r"unix:\\.\pipe\app").unwrap();
    let query_hit =
      NetDescriptor(Host::UnixSocket(PathBuf::from(r"\\.\pipe\app")), None);
    let query_miss =
      NetDescriptor(Host::UnixSocket(PathBuf::from(r"\\.\pipe\other")), None);
    assert!(query_hit.matches_allow(&allow));
    assert!(!query_miss.matches_allow(&allow));
  }

  // --- unix:$DENO_DESKTOP_IPC (denext, DENEXT.md item 619) ---

  fn unix_socket(path: &str) -> NetDescriptor {
    NetDescriptor(Host::UnixSocket(PathBuf::from(path)), None)
  }

  #[test]
  fn desktop_ipc_token_is_refused_without_a_registered_namespace() {
    // nothing in this test binary registers one (only the desktop runtime
    // does), so the entry is refused, with the reason
    assert!(desktop_ipc::registered_desktop_ipc_namespace().is_none());
    let err = NetDescriptor::parse_for_list("unix:$DENO_DESKTOP_IPC")
      .unwrap_err()
      .to_string();
    assert!(err.contains("packaged desktop app"), "{err}");
    assert!(err.contains("desktop.app.identifier"), "{err}");
    for entry in [
      "unix:$DENO_DESKTOP_IPC/x.sock",
      r"unix:$DENO_DESKTOP_IPC\x",
      "unix:$DENO_DESKTOP_IPCX",
    ] {
      let err = NetDescriptor::parse_for_list(entry)
        .unwrap_err()
        .to_string();
      assert!(err.contains("stands alone"), "{entry}: {err}");
    }
    // the token is the whole value after `unix:`; anywhere else it is a path
    assert!(NetDescriptor::parse_for_list("unix:/x/$DENO_DESKTOP_IPC").is_ok());
  }

  #[test]
  fn desktop_ipc_token_parses_to_the_registered_namespace() {
    let ns = desktop_ipc::DesktopIpcNamespace::windows("app", "dabd1db8d35a");
    let desc =
      parse_desktop_ipc_entry("unix:$DENO_DESKTOP_IPC", Some(&ns)).unwrap();
    assert_eq!(
      desc,
      NetDescriptor(Host::UnixSocketNamespace(ns.clone()), None)
    );
    // shown (and handed to a worker) as the token, which parses back to it
    assert_eq!(desc.to_string(), "unix:$DENO_DESKTOP_IPC");
    // with a namespace, a suffix is still refused
    assert!(
      parse_desktop_ipc_entry("unix:$DENO_DESKTOP_IPC/x", Some(&ns)).is_err()
    );
  }

  #[test]
  fn desktop_ipc_namespace_grants_its_pipes_only() {
    let ns = desktop_ipc::DesktopIpcNamespace::windows(
      "com.example.app",
      "dabd1db8d35a",
    );
    let allow =
      parse_desktop_ipc_entry("unix:$DENO_DESKTOP_IPC", Some(&ns)).unwrap();
    let mine = unix_socket(r"\\.\pipe\com.example.app.dabd1db8d35a.hub-1-2");
    let other_app = unix_socket(r"\\.\pipe\com.example.evil.dabd1db8d35a.hub");
    let other_user = unix_socket(r"\\.\pipe\com.example.app.9a57d239a892.hub");
    assert!(mine.matches_allow(&allow));
    assert!(!other_app.matches_allow(&allow));
    assert!(!other_user.matches_allow(&allow));
    // a namespace is no grant to a socket path elsewhere
    assert!(!unix_socket("/tmp/x.sock").matches_allow(&allow));
    // a namespace entry is covered by the same namespace (a worker's grant
    // inside its parent's), not by one exact pipe
    assert!(allow.matches_allow(&allow));
    assert!(!allow.matches_allow(&unix_socket(
      r"\\.\pipe\com.example.app.dabd1db8d35a.hub"
    )));

    let mut perm = Permissions::new_unary::<NetDescriptor>(
      Some(vec![allow.clone()]),
      None,
      false,
    );
    assert!(perm.check(&mine, None).is_ok());
    assert!(perm.check(&other_app, None).is_err());
    assert!(perm.check(&other_user, None).is_err());

    // an exact denial inside the namespace wins, and so does a denied
    // namespace, for any case spelling
    let admin = unix_socket(r"\\.\pipe\com.example.app.dabd1db8d35a.admin");
    let mut perm = Permissions::new_unary::<NetDescriptor>(
      Some(vec![allow.clone()]),
      Some(vec![admin.clone()]),
      false,
    );
    assert!(perm.check(&mine, None).is_ok());
    assert!(perm.check(&admin, None).is_err());
    let mut perm = Permissions::new_unary::<NetDescriptor>(
      Some(vec![]),
      Some(vec![allow]),
      false,
    );
    assert!(perm.check(&mine, None).is_err());
    assert!(
      perm
        .check(
          &unix_socket(r"\\.\PIPE\COM.example.app.DABD1DB8D35A.hub"),
          None
        )
        .is_err()
    );
    assert!(perm.check(&other_app, None).is_ok());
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
  fn desktop_ipc_namespace_grants_sockets_in_its_folder_only() {
    let ns = desktop_ipc::DesktopIpcNamespace::unix(Path::new(&abs(
      "/home/u/.local/share/com.example.app",
    )));
    let allow =
      parse_desktop_ipc_entry("unix:$DENO_DESKTOP_IPC", Some(&ns)).unwrap();
    let mut perm =
      Permissions::new_unary::<NetDescriptor>(Some(vec![allow]), None, false);
    assert!(
      perm
        .check(
          &unix_socket(&abs(
            "/home/u/.local/share/com.example.app/ipc/hub-1-2.sock"
          )),
          None
        )
        .is_ok()
    );
    for no in [
      "/home/u/.local/share/other.app/ipc/hub.sock",
      "/home/u/.local/share/com.example.app/hub.sock",
      "/home/u/.local/share/com.example.app/ipc/sub/hub.sock",
      "/var/run/docker.sock",
    ] {
      assert!(perm.check(&unix_socket(&abs(no)), None).is_err(), "{no}");
    }
  }

  /// The 8.3 alias of `path` (`GetShortPathNameW`), or `None` when the
  /// volume generates none for it.
  #[cfg(windows)]
  fn windows_short_path(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide: Vec<u16> = path
      .as_os_str()
      .encode_wide()
      .chain(std::iter::once(0))
      .collect();
    let mut buf = vec![0u16; 1024];
    // SAFETY: `wide` is NUL-terminated and `buf` holds `buf.len()` units.
    let len = unsafe {
      GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
    } as usize;
    if len == 0 || len >= buf.len() {
      return None;
    }
    let short = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]));
    (short.as_os_str() != path.as_os_str()).then_some(short)
  }

  /// A long-named directory in the temp dir: its canonical (long) path and
  /// its 8.3 alias; `None` (the test is skipped) when the volume has no 8.3
  /// names. The CI runner's temp dir is itself under `RUNNER~1`.
  #[cfg(windows)]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn windows_alias_fixture(tag: &str) -> Option<(PathBuf, PathBuf)> {
    use sys_traits::EnvTempDir;
    use sys_traits::FsCanonicalize;
    let sys = sys_traits::impls::RealSys;
    let dir = sys.env_temp_dir().unwrap().join(format!(
      "deno_permissions_longname_{tag}_{}",
      std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let long = sys.fs_canonicalize(&dir).unwrap();
    match windows_short_path(&long) {
      Some(short) => Some((long, short)),
      // No 8.3 names on this volume: nothing to test.
      None => {
        let _ = std::fs::remove_dir_all(&dir);
        None
      }
    }
  }

  /// A Unix-socket deny scope matched the socket path with the plain fold:
  /// a path spelled with an 8.3 alias of the denied one got past it (and a
  /// deny written as the alias missed the long path).
  #[cfg(windows)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_net_unix_socket_deny_reads_8dot3_aliases() {
    let Some((long, short)) = windows_alias_fixture("socket") else {
      return;
    };
    let socket = |dir: &Path| dir.join("app.sock");
    let deny_long = NetDescriptor::parse_for_list(&format!(
      "unix:{}",
      socket(&long).display()
    ))
    .unwrap();
    let deny_short = NetDescriptor::parse_for_list(&format!(
      "unix:{}",
      socket(&short).display()
    ))
    .unwrap();
    let query_short = NetDescriptor(Host::UnixSocket(socket(&short)), None);
    let query_long = NetDescriptor(Host::UnixSocket(socket(&long)), None);
    assert!(
      query_short.matches_deny(&deny_long),
      "{short:?} vs {long:?}"
    );
    assert!(
      query_long.matches_deny(&deny_short),
      "{long:?} vs {short:?}"
    );
    // Allow rules keep the exact spelling.
    assert!(!query_short.matches_allow(&deny_long));
    std::fs::remove_dir_all(&long).unwrap();
  }

  /// A run deny by name compared the command's file name as spelled: its 8.3
  /// alias got past `--deny-run=<long name>`.
  #[cfg(windows)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn test_denies_run_name_reads_8dot3_aliases() {
    let Some((long, _)) = windows_alias_fixture("run") else {
      return;
    };
    let tool = long.join("longtoolname.exe");
    std::fs::write(&tool, "").unwrap();
    // No 8.3 name for the file: nothing to test.
    if let Some(short) = windows_short_path(&tool) {
      assert!(denies_run_name("longtoolname", &short), "{short:?}");
      assert!(!denies_run_name("othertool", &short), "{short:?}");
    }
    std::fs::remove_dir_all(&long).unwrap();
  }

  /// A relative path with a drive and no root (`x:meta`) is relative to that
  /// drive, as Win32 opens it; `Path::join` left it as it was, so the
  /// descriptor held a path that isn't absolute and missed a deny scope on
  /// that drive.
  #[cfg(windows)]
  #[test]
  fn test_drive_relative_path_is_resolved_on_its_drive() {
    let cwd = Path::new("C:\\w");
    let other =
      PathDescriptor::new_known_cwd(Cow::Borrowed(Path::new("x:meta")), cwd);
    assert!(other.path.is_absolute(), "{:?}", other.path);
    assert!(
      other
        .path
        .as_os_str()
        .as_encoded_bytes()
        .to_ascii_uppercase()
        .starts_with(b"X:\\"),
      "{:?}",
      other.path
    );
    assert!(other.path.ends_with("meta"), "{:?}", other.path);
    let deny =
      PathDescriptor::new_known_absolute(Cow::Borrowed(Path::new("X:\\")));
    assert!(
      other.starts_with(&deny.as_query_descriptor()),
      "{:?}",
      other.path
    );
    // On the drive of the current directory it is joined to it.
    let same =
      PathDescriptor::new_known_cwd(Cow::Borrowed(Path::new("c:sub\\f")), cwd);
    assert_eq!(same.path, PathBuf::from("C:\\w\\sub\\f"));
    // Every other relative path is joined as before.
    let plain = PathDescriptor::new_known_cwd(
      Cow::Borrowed(Path::new("sub\\x:meta")),
      cwd,
    );
    assert_eq!(plain.path, PathBuf::from("C:\\w\\sub\\x:meta"));
  }

  #[cfg(windows)]
  #[test]
  fn test_unix_leading_backslash_error() {
    let err = NetDescriptor::parse_for_list(r"unix:\foo").unwrap_err();
    let msg = err.to_string();
    assert!(
      msg.contains("leading '\\' is not an absolute path"),
      "{msg}"
    );
  }

  #[test]
  fn test_denies_run_name() {
    let cases = [
      #[cfg(windows)]
      ("deno", "C:\\deno.exe", true),
      #[cfg(windows)]
      ("deno", "C:\\sub\\deno.cmd", true),
      #[cfg(windows)]
      ("deno", "C:\\sub\\DeNO.cmd", true),
      #[cfg(windows)]
      ("DEno", "C:\\sub\\deno.cmd", true),
      #[cfg(windows)]
      ("deno", "C:\\other\\sub\\deno.batch", true),
      #[cfg(windows)]
      ("deno", "C:\\other\\sub\\deno", true),
      #[cfg(windows)]
      ("denort", "C:\\other\\sub\\deno.exe", false),
      ("deno", "/home/test/deno", true),
      ("deno", "/home/test/denot", false),
      // A name whose byte length falls inside a character of the stem
      // (`split_at` panicked here).
      ("abc", "/home/test/\u{e9}\u{e9}", false),
      ("\u{e9}", "/home/test/\u{e9}.sh", true),
      #[cfg(windows)]
      ("\u{e4}rger", "C:\\sub\\\u{c4}rger.exe", true),
      #[cfg(windows)]
      ("\u{e4}rger", "C:\\sub\\\u{c4}rgerx.exe", false),
    ];
    for (name, cmd_path, denies) in cases {
      assert_eq!(
        denies_run_name(name, Path::new(cmd_path)),
        denies,
        "{} {}",
        name,
        cmd_path
      );
    }
  }

  #[test]
  fn test_env_check_all() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_env: Some(vec![]),
        deny_env: Some(svec!["FOO"]),
        ..Default::default()
      },
    )
    .unwrap();

    assert!(perms.env.check_all().is_err());
  }

  #[test]
  fn test_env_sorting() {
    let mut items = vec![
      EnvDescriptor::new("TEST".into()),
      EnvDescriptor::new("TEST*".into()),
      EnvDescriptor::new("TEST2*".into()),
      EnvDescriptor::new("TEST_TEST".into()),
    ];
    items.sort_by(|a, b| a.cmp_allow(b));
    assert_eq!(
      items
        .into_iter()
        .map(|i| match i {
          EnvDescriptor::Name(name) => name.inner,
          EnvDescriptor::PrefixPattern(name) => format!("{}*", name.inner),
        })
        .collect::<Vec<_>>(),
      vec![
        "TEST".to_string(),
        "TEST_TEST".to_string(),
        "TEST2*".to_string(),
        "TEST*".to_string(),
      ]
    )
  }

  #[test]
  fn test_format_display_name() {
    assert_eq!(format_display_name(Cow::Borrowed("123")), "\"123\"");
    assert_eq!(format_display_name(Cow::Borrowed("<other>")), "<other>");
  }

  #[test]
  fn test_path_ordering_multiple_allows_and_denies() {
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };

    // Test multiple overlapping allows and denies
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo/bar/baz", "/foo/qux"]),
        deny_read: Some(svec!["/foo/bar", "/foo"]),
        ..Default::default()
      },
    )
    .unwrap();

    // Most specific allow wins over less specific denies
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar/baz"))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar/baz/file.txt"))),
      PermissionState::Granted
    );

    // Deny /foo/bar blocks this
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar/other"))),
      PermissionState::Denied
    );

    // Allow /foo/qux works despite deny /foo
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/qux"))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/qux/file.txt"))),
      PermissionState::Granted
    );

    // Deny /foo blocks everything else under /foo
    assert_eq!(
      perms.read.query(Some(&read_query("/foo"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/other"))),
      PermissionState::Denied
    );

    // Unrelated path is prompt
    assert_eq!(
      perms.read.query(Some(&read_query("/bar"))),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_env_ordering_multiple_patterns() {
    // Test multiple overlapping env patterns
    let mut perms = Permissions::none_without_prompt();
    perms.env = UnaryPermission {
      granted_global: false,
      ..Permissions::new_unary(
        Some(Vec::from([
          EnvDescriptor::new(Cow::Borrowed("NODE_ENV")),
          EnvDescriptor::new(Cow::Borrowed("NODE_DEBUG_*")),
          EnvDescriptor::new(Cow::Borrowed("DENO_*")),
        ])),
        Some(Vec::from([
          EnvDescriptor::new(Cow::Borrowed("NODE_*")),
          EnvDescriptor::new(Cow::Borrowed("DENO_SECRET")),
        ])),
        true,
      )
    };

    // Exact match NODE_ENV beats pattern NODE_*
    assert_eq!(perms.env.query(Some("NODE_ENV")), PermissionState::Granted);

    // More specific pattern NODE_DEBUG_* beats less specific NODE_*
    assert_eq!(
      perms.env.query(Some("NODE_DEBUG_NATIVE")),
      PermissionState::Granted
    );

    // NODE_* deny blocks other NODE_ vars
    assert_eq!(perms.env.query(Some("NODE_PATH")), PermissionState::Denied);
    assert_eq!(
      perms.env.query(Some("NODE_OPTIONS")),
      PermissionState::Denied
    );

    // DENO_* allow works for most vars
    assert_eq!(perms.env.query(Some("DENO_DIR")), PermissionState::Granted);

    // But DENO_SECRET exact deny overrides DENO_* allow
    assert_eq!(
      perms.env.query(Some("DENO_SECRET")),
      PermissionState::Denied
    );

    assert_eq!(perms.env.query(Some("PATH")), PermissionState::Prompt);
  }

  #[test]
  fn test_env_ordering_nested_patterns() {
    // Test increasingly specific patterns
    let mut perms = Permissions::none_without_prompt();
    perms.env = UnaryPermission {
      granted_global: false,
      ..Permissions::new_unary(
        Some(Vec::from([
          EnvDescriptor::new(Cow::Borrowed("PREFIX_SUBPREFIX_ALLOWED*")),
          EnvDescriptor::new(Cow::Borrowed("PREFIX_ALLOWED*")),
        ])),
        Some(Vec::from([
          EnvDescriptor::new(Cow::Borrowed("PREFIX_SUBPREFIX*")),
          EnvDescriptor::new(Cow::Borrowed("PREFIX*")),
        ])),
        false,
      )
    };

    // Most specific allow pattern wins
    assert_eq!(
      perms.env.query(Some("PREFIX_SUBPREFIX_ALLOWED_VAR")),
      PermissionState::Granted
    );

    // Less specific deny blocks this
    assert_eq!(
      perms.env.query(Some("PREFIX_SUBPREFIX_OTHER")),
      PermissionState::Denied
    );

    // Medium specific allow wins
    assert_eq!(
      perms.env.query(Some("PREFIX_ALLOWED_VAR")),
      PermissionState::Granted
    );

    // Least specific deny blocks everything else
    assert_eq!(
      perms.env.query(Some("PREFIX_OTHER")),
      PermissionState::Denied
    );
  }

  #[test]
  fn test_net_ordering_with_ports() {
    let parser = TestPermissionDescriptorParser;

    // Test that host:port combinations are properly ordered
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec!["example.com:8080", "example.com:443"]),
        deny_net: Some(svec!["example.com"]),
        ..Default::default()
      },
    )
    .unwrap();

    assert_eq!(
      perms.net.query(Some(&NetDescriptor(
        Host::must_parse("example.com"),
        Some(8080)
      ))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.net.query(Some(&NetDescriptor(
        Host::must_parse("example.com"),
        Some(443)
      ))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.net.query(Some(&NetDescriptor(
        Host::must_parse("example.com"),
        Some(20)
      ))),
      PermissionState::Denied
    );
    assert_eq!(
      perms
        .net
        .query(Some(&NetDescriptor(Host::must_parse("example.com"), None))),
      PermissionState::Denied
    );
  }

  #[test]
  fn test_path_ordering_same_specificity() {
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };

    // When allow and deny have the same path, deny should win
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo/bar"]),
        deny_read: Some(svec!["/foo/bar"]),
        ..Default::default()
      },
    )
    .unwrap();

    // Deny should take precedence when specificity is equal
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar/file.txt"))),
      PermissionState::Denied
    );
  }

  #[test]
  fn test_env_ordering_same_specificity() {
    // When allow and deny have the same env var, deny should win
    let mut perms = Permissions::none_without_prompt();
    perms.env = UnaryPermission {
      granted_global: false,
      ..Permissions::new_unary(
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("TEST_VAR"))])),
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("TEST_VAR"))])),
        false,
      )
    };

    // Deny should take precedence
    assert_eq!(perms.env.query(Some("TEST_VAR")), PermissionState::Denied);
  }

  #[test]
  fn test_env_ordering_pattern_same_specificity() {
    // When allow and deny have the same pattern, deny should win
    let mut perms = Permissions::none_without_prompt();
    perms.env = UnaryPermission {
      granted_global: false,
      ..Permissions::new_unary(
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("TEST_*"))])),
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("TEST_*"))])),
        false,
      )
    };

    // Deny should take precedence
    assert_eq!(perms.env.query(Some("TEST_VAR")), PermissionState::Denied);
    assert_eq!(
      perms.env.query(Some("TEST_ANOTHER")),
      PermissionState::Denied
    );
  }

  #[test]
  fn test_path_ordering_sibling_directories() {
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };

    // Test sibling directories (unrelated paths)
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo/a"]),
        deny_read: Some(svec!["/foo/b"]),
        ..Default::default()
      },
    )
    .unwrap();

    assert_eq!(
      perms.read.query(Some(&read_query("/foo/a"))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/a/file.txt"))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/b"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/b/file.txt"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/c"))),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_write_ordering_deep_nesting() {
    let parser = TestPermissionDescriptorParser;
    let write_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_write()
    };

    // Test deeply nested paths with multiple levels
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_write: Some(svec!["/a/b/c/d/e/f"]),
        deny_write: Some(svec!["/a/b/c", "/a/b/c/d/e"]),
        ..Default::default()
      },
    )
    .unwrap();

    // Most specific allow wins
    assert_eq!(
      perms.write.query(Some(&write_query("/a/b/c/d/e/f"))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.write.query(Some(&write_query("/a/b/c/d/e/f/g"))),
      PermissionState::Granted
    );

    // Deny at /a/b/c/d/e blocks this level
    assert_eq!(
      perms.write.query(Some(&write_query("/a/b/c/d/e"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.write.query(Some(&write_query("/a/b/c/d/e/other"))),
      PermissionState::Denied
    );

    // Deny at /a/b/c blocks broader access
    assert_eq!(
      perms.write.query(Some(&write_query("/a/b/c"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.write.query(Some(&write_query("/a/b/c/d"))),
      PermissionState::Denied
    );

    // Parent paths are prompt
    assert_eq!(
      perms.write.query(Some(&write_query("/a/b"))),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_ffi_ordering_similar_paths() {
    let parser = TestPermissionDescriptorParser;
    let ffi_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_ffi()
    };

    // Test paths that share common prefixes but aren't ancestors
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_ffi: Some(svec!["/usr/lib/custom", "/usr/lib64"]),
        deny_ffi: Some(svec!["/usr/lib"]),
        ..Default::default()
      },
    )
    .unwrap();

    // Allow should work for specific paths
    assert_eq!(
      perms.ffi.query(Some(&ffi_query("/usr/lib/custom"))),
      PermissionState::Granted
    );
    assert_eq!(
      perms
        .ffi
        .query(Some(&ffi_query("/usr/lib/custom/mylib.so"))),
      PermissionState::Granted
    );

    // /usr/lib64 is not under /usr/lib, so should be prompt (not denied)
    assert_eq!(
      perms.ffi.query(Some(&ffi_query("/usr/lib64"))),
      PermissionState::Granted
    );

    // Deny blocks /usr/lib
    assert_eq!(
      perms.ffi.query(Some(&ffi_query("/usr/lib"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.ffi.query(Some(&ffi_query("/usr/lib/other.so"))),
      PermissionState::Denied
    );
  }

  #[test]
  fn test_env_ordering_empty_prefix_pattern() {
    // Test edge case: what if someone tries a pattern that matches everything?
    let mut perms = Permissions::none_without_prompt();
    perms.env = UnaryPermission {
      granted_global: false,
      ..Permissions::new_unary(
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed(
          "ALLOWED_VAR",
        ))])),
        Some(Vec::from([EnvDescriptor::new(Cow::Borrowed("ALLOWED_*"))])),
        false,
      )
    };

    // Exact name ALLOWED_VAR should win over pattern ALLOWED_*
    assert_eq!(
      perms.env.query(Some("ALLOWED_VAR")),
      PermissionState::Granted
    );

    // Pattern ALLOWED_* should deny others
    assert_eq!(
      perms.env.query(Some("ALLOWED_OTHER")),
      PermissionState::Denied
    );
  }

  #[test]
  fn test_cmp_read_descriptors() {
    let parser = TestPermissionDescriptorParser;
    let parse_granted = |text: &str| {
      UnaryPermissionDesc::Granted(parser.parse_read_descriptor(text).unwrap())
    };
    let parse_flag_denied = |text: &str| {
      UnaryPermissionDesc::FlagDenied::<ReadDescriptor>(
        parser.parse_read_descriptor(text).unwrap(),
      )
    };
    let parse_prompt_denied = |text: &str| {
      UnaryPermissionDesc::PromptDenied::<ReadDescriptor>(
        parser.parse_read_descriptor(text).unwrap(),
      )
    };

    // Test path hierarchy: child < parent for granted
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_granted("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/foo/bar/baz"),
      &parse_granted("/foo/bar"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/a/b/c/d"),
      &parse_granted("/a"),
      Ordering::Less,
    );

    // Test path hierarchy: child < parent for flag denied
    check_comparison(
      &parse_flag_denied("/foo/bar"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("/foo/bar/baz"),
      &parse_flag_denied("/foo/bar"),
      Ordering::Less,
    );

    // Test path hierarchy: child < parent for prompt denied
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_prompt_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar/baz"),
      &parse_prompt_denied("/foo/bar"),
      Ordering::Less,
    );

    // Test equal paths with same type
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_granted("/foo/bar"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_flag_denied("/foo/bar"),
      &parse_flag_denied("/foo/bar"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_prompt_denied("/foo/bar"),
      Ordering::Equal,
    );

    // Test unrelated paths (lexicographic ordering)
    check_comparison(
      &parse_granted("/aaa"),
      &parse_granted("/bbb"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/xyz"),
      &parse_granted("/abc"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("/aaa"),
      &parse_flag_denied("/zzz"),
      Ordering::Less,
    );

    // Test different types with same path
    // FlagDenied < PromptDenied < Granted (by kind_precedence)
    check_comparison(
      &parse_flag_denied("/foo"),
      &parse_granted("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/foo"),
      &parse_granted("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("/foo"),
      &parse_prompt_denied("/foo"),
      Ordering::Less,
    );

    // Test different types with parent/child relationship
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/foo"),
      &parse_flag_denied("/foo/bar"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_granted("/foo"),
      Ordering::Less,
    );

    // Test root vs subdirectories
    check_comparison(
      &parse_granted("/"),
      &parse_granted("/foo"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("/"),
      &parse_flag_denied("/foo"),
      Ordering::Greater,
    );

    // Test deeply nested paths
    check_comparison(
      &parse_granted("/a/b/c/d/e/f"),
      &parse_granted("/a/b/c"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/a/b/c"),
      &parse_granted("/a/b/d"),
      Ordering::Less,
    );

    // Test paths with similar prefixes but different branches
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_granted("/foo/baz"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/prefix123"),
      &parse_granted("/prefix456"),
      Ordering::Less,
    );

    // Test two deny types with different descriptors (non-equal paths)
    check_comparison(
      &parse_flag_denied("/aaa"),
      &parse_prompt_denied("/bbb"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("/xyz"),
      &parse_prompt_denied("/abc"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_flag_denied("/foo/baz"),
      Ordering::Less,
    );

    // Test transitivity: FlagDenied < PromptDenied < Granted with same path
    check_comparison(
      &parse_flag_denied("/test"),
      &parse_prompt_denied("/test"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/test"),
      &parse_granted("/test"),
      Ordering::Less,
    );
    // Transitive: FlagDenied < Granted
    check_comparison(
      &parse_flag_denied("/test"),
      &parse_granted("/test"),
      Ordering::Less,
    );

    // Test mixed types with sibling paths
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_prompt_denied("/foo/baz"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("/foo/aaa"),
      &parse_granted("/foo/zzz"),
      Ordering::Less,
    );

    // Test PromptDenied(child) vs FlagDenied(parent)
    check_comparison(
      &parse_prompt_denied("/foo/bar/baz"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/a/b/c"),
      &parse_flag_denied("/a/b"),
      Ordering::Less,
    );
  }

  #[test]
  fn test_cmp_write_descriptors() {
    let parser = TestPermissionDescriptorParser;
    let parse_granted = |text: &str| {
      UnaryPermissionDesc::Granted(parser.parse_write_descriptor(text).unwrap())
    };
    let parse_flag_denied = |text: &str| {
      UnaryPermissionDesc::FlagDenied::<WriteDescriptor>(
        parser.parse_write_descriptor(text).unwrap(),
      )
    };
    let parse_prompt_denied = |text: &str| {
      UnaryPermissionDesc::PromptDenied::<WriteDescriptor>(
        parser.parse_write_descriptor(text).unwrap(),
      )
    };

    // Test path hierarchy: child < parent for granted
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_granted("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/foo/bar/baz"),
      &parse_granted("/foo/bar"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/a/b/c/d"),
      &parse_granted("/a"),
      Ordering::Less,
    );

    // Test path hierarchy: child < parent for flag denied
    check_comparison(
      &parse_flag_denied("/foo/bar"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("/foo/bar/baz"),
      &parse_flag_denied("/foo/bar"),
      Ordering::Less,
    );

    // Test path hierarchy: child < parent for prompt denied
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_prompt_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar/baz"),
      &parse_prompt_denied("/foo/bar"),
      Ordering::Less,
    );

    // Test equal paths with same type
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_granted("/foo/bar"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_flag_denied("/foo/bar"),
      &parse_flag_denied("/foo/bar"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_prompt_denied("/foo/bar"),
      Ordering::Equal,
    );

    // Test unrelated paths (lexicographic ordering)
    check_comparison(
      &parse_granted("/aaa"),
      &parse_granted("/bbb"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/xyz"),
      &parse_granted("/abc"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("/aaa"),
      &parse_flag_denied("/zzz"),
      Ordering::Less,
    );

    // Test different types with same path
    // FlagDenied < PromptDenied < Granted (by kind_precedence)
    check_comparison(
      &parse_flag_denied("/foo"),
      &parse_granted("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/foo"),
      &parse_granted("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("/foo"),
      &parse_prompt_denied("/foo"),
      Ordering::Less,
    );

    // Test different types with parent/child relationship
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/foo"),
      &parse_flag_denied("/foo/bar"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_granted("/foo"),
      Ordering::Less,
    );

    // Test root vs subdirectories
    check_comparison(
      &parse_granted("/"),
      &parse_granted("/foo"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("/"),
      &parse_flag_denied("/foo"),
      Ordering::Greater,
    );

    // Test deeply nested paths
    check_comparison(
      &parse_granted("/a/b/c/d/e/f"),
      &parse_granted("/a/b/c"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/a/b/c"),
      &parse_granted("/a/b/d"),
      Ordering::Less,
    );

    // Test paths with similar prefixes but different branches
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_granted("/foo/baz"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/prefix123"),
      &parse_granted("/prefix456"),
      Ordering::Less,
    );

    // Test two deny types with different descriptors
    check_comparison(
      &parse_flag_denied("/aaa"),
      &parse_prompt_denied("/bbb"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_flag_denied("/foo/baz"),
      Ordering::Less,
    );

    // Test PromptDenied(child) vs FlagDenied(parent)
    check_comparison(
      &parse_prompt_denied("/foo/bar/baz"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
  }

  #[test]
  fn test_cmp_net_descriptors() {
    let parser = TestPermissionDescriptorParser;
    let parse_granted = |text: &str| {
      UnaryPermissionDesc::Granted(parser.parse_net_descriptor(text).unwrap())
    };
    let parse_flag_denied = |text: &str| {
      UnaryPermissionDesc::FlagDenied::<NetDescriptor>(
        parser.parse_net_descriptor(text).unwrap(),
      )
    };
    let parse_prompt_denied = |text: &str| {
      UnaryPermissionDesc::PromptDenied::<NetDescriptor>(
        parser.parse_net_descriptor(text).unwrap(),
      )
    };

    // Test host hierarchy: more specific < less specific for granted
    check_comparison(
      &parse_granted("example.com:8080"),
      &parse_granted("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("sub.example.com"),
      &parse_granted("example.com"),
      Ordering::Less,
    );

    // Test host hierarchy: more specific < less specific for flag denied
    check_comparison(
      &parse_flag_denied("example.com:8080"),
      &parse_flag_denied("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("sub.example.com"),
      &parse_flag_denied("example.com"),
      Ordering::Less,
    );

    // Test host hierarchy: more specific < less specific for prompt denied
    check_comparison(
      &parse_prompt_denied("example.com:8080"),
      &parse_prompt_denied("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("sub.example.com"),
      &parse_prompt_denied("example.com"),
      Ordering::Less,
    );

    // Test equal descriptors with same type
    check_comparison(
      &parse_granted("example.com:8080"),
      &parse_granted("example.com:8080"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_flag_denied("example.com"),
      &parse_flag_denied("example.com"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_prompt_denied("example.com:443"),
      &parse_prompt_denied("example.com:443"),
      Ordering::Equal,
    );

    // Test unrelated hosts (lexicographic ordering)
    check_comparison(
      &parse_granted("aaa.com"),
      &parse_granted("bbb.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("xyz.org"),
      &parse_granted("abc.org"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("aaa.com"),
      &parse_flag_denied("zzz.com"),
      Ordering::Less,
    );

    // Test different types with same descriptor
    // FlagDenied < PromptDenied < Granted (by kind_precedence)
    check_comparison(
      &parse_flag_denied("example.com"),
      &parse_granted("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("example.com"),
      &parse_granted("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("example.com"),
      &parse_prompt_denied("example.com"),
      Ordering::Less,
    );

    // Test different types with hierarchy relationship
    check_comparison(
      &parse_granted("example.com:8080"),
      &parse_flag_denied("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("example.com"),
      &parse_flag_denied("example.com:8080"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_prompt_denied("example.com:8080"),
      &parse_granted("example.com"),
      Ordering::Less,
    );

    // Test port variations
    check_comparison(
      &parse_granted("example.com:80"),
      &parse_granted("example.com:443"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("example.com:9000"),
      &parse_granted("example.com:8080"),
      Ordering::Greater,
    );

    // Test IP addresses
    check_comparison(
      &parse_granted("127.0.0.1:8080"),
      &parse_granted("127.0.0.1"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("192.168.1.1"),
      &parse_granted("10.0.0.1"),
      Ordering::Greater,
    );

    // Test IPv6 addresses
    check_comparison(
      &parse_granted("[::1]:8080"),
      &parse_granted("[::1]"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("[2001:db8::1]"),
      &parse_granted("[::1]"),
      Ordering::Greater,
    );

    // Test two deny types with different hosts
    check_comparison(
      &parse_flag_denied("aaa.com"),
      &parse_prompt_denied("bbb.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("example.com:8080"),
      &parse_flag_denied("example.com:9000"),
      Ordering::Less,
    );

    // Test PromptDenied(specific) vs FlagDenied(general)
    check_comparison(
      &parse_prompt_denied("sub.example.com"),
      &parse_flag_denied("example.com"),
      Ordering::Less,
    );
  }

  #[test]
  fn test_cmp_env_descriptors() {
    let parser = TestPermissionDescriptorParser;
    let parse_granted = |text: &str| {
      UnaryPermissionDesc::Granted(parser.parse_env_descriptor(text).unwrap())
    };
    let parse_flag_denied = |text: &str| {
      UnaryPermissionDesc::FlagDenied::<EnvDescriptor>(
        parser.parse_env_descriptor(text).unwrap(),
      )
    };
    let parse_prompt_denied = |text: &str| {
      UnaryPermissionDesc::PromptDenied::<EnvDescriptor>(
        parser.parse_env_descriptor(text).unwrap(),
      )
    };

    // Test variable name ordering for granted
    check_comparison(
      &parse_granted("AAA"),
      &parse_granted("BBB"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("XYZ"),
      &parse_granted("ABC"),
      Ordering::Greater,
    );

    // Test variable name ordering for flag denied
    check_comparison(
      &parse_flag_denied("HOME"),
      &parse_flag_denied("PATH"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("ZZZ"),
      &parse_flag_denied("AAA"),
      Ordering::Greater,
    );

    // Test variable name ordering for prompt denied
    check_comparison(
      &parse_prompt_denied("FOO"),
      &parse_prompt_denied("BAR"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_prompt_denied("TEST_VAR"),
      &parse_prompt_denied("TEST_VAR2"),
      Ordering::Less,
    );

    // Test equal descriptors with same type
    check_comparison(
      &parse_granted("PATH"),
      &parse_granted("PATH"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_flag_denied("HOME"),
      &parse_flag_denied("HOME"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_prompt_denied("USER"),
      &parse_prompt_denied("USER"),
      Ordering::Equal,
    );

    // Test different types with same variable
    // FlagDenied < PromptDenied < Granted (by kind_precedence)
    check_comparison(
      &parse_flag_denied("PATH"),
      &parse_granted("PATH"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("PATH"),
      &parse_granted("PATH"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("PATH"),
      &parse_prompt_denied("PATH"),
      Ordering::Less,
    );

    // Test different types with different variables
    check_comparison(
      &parse_granted("AAA"),
      &parse_flag_denied("BBB"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("AAA"),
      &parse_granted("BBB"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("XXX"),
      &parse_granted("AAA"),
      Ordering::Greater,
    );

    // Test common environment variables
    check_comparison(
      &parse_granted("HOME"),
      &parse_granted("PATH"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("USER"),
      &parse_granted("HOME"),
      Ordering::Greater,
    );

    // Test two deny types with different variables
    check_comparison(
      &parse_flag_denied("AAA"),
      &parse_prompt_denied("ZZZ"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("HOME"),
      &parse_flag_denied("PATH"),
      Ordering::Less,
    );
  }

  #[test]
  fn test_cmp_sys_descriptors() {
    let parser = TestPermissionDescriptorParser;
    let parse_granted = |text: &str| {
      UnaryPermissionDesc::Granted(parser.parse_sys_descriptor(text).unwrap())
    };
    let parse_flag_denied = |text: &str| {
      UnaryPermissionDesc::FlagDenied::<SysDescriptor>(
        parser.parse_sys_descriptor(text).unwrap(),
      )
    };
    let parse_prompt_denied = |text: &str| {
      UnaryPermissionDesc::PromptDenied::<SysDescriptor>(
        parser.parse_sys_descriptor(text).unwrap(),
      )
    };

    // Test system info kind ordering for granted
    check_comparison(
      &parse_granted("hostname"),
      &parse_granted("osRelease"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("uid"),
      &parse_granted("hostname"),
      Ordering::Greater,
    );

    // Test system info kind ordering for flag denied
    check_comparison(
      &parse_flag_denied("cpus"),
      &parse_flag_denied("loadavg"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("osRelease"),
      &parse_flag_denied("cpus"),
      Ordering::Greater,
    );

    // Test system info kind ordering for prompt denied
    check_comparison(
      &parse_prompt_denied("hostname"),
      &parse_prompt_denied("loadavg"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("uid"),
      &parse_prompt_denied("gid"),
      Ordering::Greater,
    );

    // Test equal descriptors with same type
    check_comparison(
      &parse_granted("hostname"),
      &parse_granted("hostname"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_flag_denied("osRelease"),
      &parse_flag_denied("osRelease"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_prompt_denied("cpus"),
      &parse_prompt_denied("cpus"),
      Ordering::Equal,
    );

    // Test different types with same kind
    // FlagDenied < PromptDenied < Granted (by kind_precedence)
    check_comparison(
      &parse_flag_denied("hostname"),
      &parse_granted("hostname"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("hostname"),
      &parse_granted("hostname"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("hostname"),
      &parse_prompt_denied("hostname"),
      Ordering::Less,
    );

    // Test different types with different kinds
    check_comparison(
      &parse_granted("cpus"),
      &parse_flag_denied("loadavg"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("cpus"),
      &parse_granted("loadavg"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("uid"),
      &parse_granted("hostname"),
      Ordering::Less,
    );

    // Test various system info kinds
    check_comparison(
      &parse_granted("gid"),
      &parse_granted("uid"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("loadavg"),
      &parse_granted("hostname"),
      Ordering::Greater,
    );

    // Test two deny types with different kinds
    check_comparison(
      &parse_flag_denied("cpus"),
      &parse_prompt_denied("uid"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("hostname"),
      &parse_flag_denied("osRelease"),
      Ordering::Less,
    );
  }

  #[test]
  fn test_cmp_ffi_descriptors() {
    let parser = TestPermissionDescriptorParser;
    let parse_granted = |text: &str| {
      UnaryPermissionDesc::Granted(parser.parse_ffi_descriptor(text).unwrap())
    };
    let parse_flag_denied = |text: &str| {
      UnaryPermissionDesc::FlagDenied::<FfiDescriptor>(
        parser.parse_ffi_descriptor(text).unwrap(),
      )
    };
    let parse_prompt_denied = |text: &str| {
      UnaryPermissionDesc::PromptDenied::<FfiDescriptor>(
        parser.parse_ffi_descriptor(text).unwrap(),
      )
    };

    // Test path hierarchy: child < parent for granted
    check_comparison(
      &parse_granted("/foo/bar"),
      &parse_granted("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/foo/bar/baz.so"),
      &parse_granted("/foo/bar"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/lib/native/module.so"),
      &parse_granted("/lib"),
      Ordering::Less,
    );

    // Test path hierarchy: child < parent for flag denied
    check_comparison(
      &parse_flag_denied("/foo/bar"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("/foo/bar/baz.dylib"),
      &parse_flag_denied("/foo/bar"),
      Ordering::Less,
    );

    // Test path hierarchy: child < parent for prompt denied
    check_comparison(
      &parse_prompt_denied("/foo/bar"),
      &parse_prompt_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar/baz.dll"),
      &parse_prompt_denied("/foo/bar"),
      Ordering::Less,
    );

    // Test equal paths with same type
    check_comparison(
      &parse_granted("/lib/native.so"),
      &parse_granted("/lib/native.so"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_flag_denied("/lib/native.so"),
      &parse_flag_denied("/lib/native.so"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_prompt_denied("/lib/native.so"),
      &parse_prompt_denied("/lib/native.so"),
      Ordering::Equal,
    );

    // Test unrelated paths (lexicographic ordering)
    check_comparison(
      &parse_granted("/aaa/lib.so"),
      &parse_granted("/bbb/lib.so"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/xyz/lib.so"),
      &parse_granted("/abc/lib.so"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("/aaa/lib.so"),
      &parse_flag_denied("/zzz/lib.so"),
      Ordering::Less,
    );

    // Test different types with same path
    // FlagDenied < PromptDenied < Granted (by kind_precedence)
    check_comparison(
      &parse_flag_denied("/lib/native.so"),
      &parse_granted("/lib/native.so"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/lib/native.so"),
      &parse_granted("/lib/native.so"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("/lib/native.so"),
      &parse_prompt_denied("/lib/native.so"),
      Ordering::Less,
    );

    // Test different types with parent/child relationship
    check_comparison(
      &parse_granted("/foo/bar/lib.so"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/foo"),
      &parse_flag_denied("/foo/bar/lib.so"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar/lib.so"),
      &parse_granted("/foo"),
      Ordering::Less,
    );

    // Test root vs subdirectories
    check_comparison(
      &parse_granted("/"),
      &parse_granted("/foo"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("/"),
      &parse_flag_denied("/foo"),
      Ordering::Greater,
    );

    // Test deeply nested paths
    check_comparison(
      &parse_granted("/a/b/c/d/e/f.so"),
      &parse_granted("/a/b/c"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/a/b/c"),
      &parse_granted("/a/b/d"),
      Ordering::Less,
    );

    // Test paths with similar prefixes but different branches
    check_comparison(
      &parse_granted("/foo/bar.so"),
      &parse_granted("/foo/baz.so"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("/lib/native1.so"),
      &parse_granted("/lib/native2.so"),
      Ordering::Less,
    );

    // Test two deny types with different paths
    check_comparison(
      &parse_flag_denied("/aaa/lib.so"),
      &parse_prompt_denied("/bbb/lib.so"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("/foo/bar.so"),
      &parse_flag_denied("/foo/baz.so"),
      Ordering::Less,
    );

    // Test PromptDenied(child) vs FlagDenied(parent)
    check_comparison(
      &parse_prompt_denied("/foo/bar/lib.so"),
      &parse_flag_denied("/foo"),
      Ordering::Less,
    );
  }

  #[test]
  fn test_cmp_import_descriptors() {
    let parser = TestPermissionDescriptorParser;
    let parse_granted = |text: &str| {
      UnaryPermissionDesc::Granted(
        parser.parse_import_descriptor(text).unwrap(),
      )
    };
    let parse_flag_denied = |text: &str| {
      UnaryPermissionDesc::FlagDenied::<ImportDescriptor>(
        parser.parse_import_descriptor(text).unwrap(),
      )
    };
    let parse_prompt_denied = |text: &str| {
      UnaryPermissionDesc::PromptDenied::<ImportDescriptor>(
        parser.parse_import_descriptor(text).unwrap(),
      )
    };

    // Test host hierarchy: more specific < less specific for granted
    check_comparison(
      &parse_granted("example.com:8080"),
      &parse_granted("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("sub.example.com"),
      &parse_granted("example.com"),
      Ordering::Less,
    );

    // Test host hierarchy: more specific < less specific for flag denied
    check_comparison(
      &parse_flag_denied("example.com:8080"),
      &parse_flag_denied("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("sub.example.com"),
      &parse_flag_denied("example.com"),
      Ordering::Less,
    );

    // Test host hierarchy: more specific < less specific for prompt denied
    check_comparison(
      &parse_prompt_denied("example.com:8080"),
      &parse_prompt_denied("example.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("sub.example.com"),
      &parse_prompt_denied("example.com"),
      Ordering::Less,
    );

    // Test equal descriptors with same type
    check_comparison(
      &parse_granted("deno.land"),
      &parse_granted("deno.land"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_flag_denied("deno.land"),
      &parse_flag_denied("deno.land"),
      Ordering::Equal,
    );
    check_comparison(
      &parse_prompt_denied("deno.land:443"),
      &parse_prompt_denied("deno.land:443"),
      Ordering::Equal,
    );

    // Test unrelated hosts (lexicographic ordering)
    check_comparison(
      &parse_granted("aaa.com"),
      &parse_granted("bbb.com"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("xyz.org"),
      &parse_granted("abc.org"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_flag_denied("aaa.com"),
      &parse_flag_denied("zzz.com"),
      Ordering::Less,
    );

    // Test different types with same descriptor
    // FlagDenied < PromptDenied < Granted (by kind_precedence)
    check_comparison(
      &parse_flag_denied("deno.land"),
      &parse_granted("deno.land"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("deno.land"),
      &parse_granted("deno.land"),
      Ordering::Less,
    );
    check_comparison(
      &parse_flag_denied("deno.land"),
      &parse_prompt_denied("deno.land"),
      Ordering::Less,
    );

    // Test different types with hierarchy relationship
    check_comparison(
      &parse_granted("deno.land:8080"),
      &parse_flag_denied("deno.land"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("deno.land"),
      &parse_flag_denied("deno.land:8080"),
      Ordering::Greater,
    );
    check_comparison(
      &parse_prompt_denied("deno.land:8080"),
      &parse_granted("deno.land"),
      Ordering::Less,
    );

    // Test port variations
    check_comparison(
      &parse_granted("deno.land:80"),
      &parse_granted("deno.land:443"),
      Ordering::Less,
    );
    check_comparison(
      &parse_granted("deno.land:9000"),
      &parse_granted("deno.land:8080"),
      Ordering::Greater,
    );

    // Test two deny types with different hosts
    check_comparison(
      &parse_flag_denied("aaa.land"),
      &parse_prompt_denied("zzz.land"),
      Ordering::Less,
    );
    check_comparison(
      &parse_prompt_denied("deno.land:8080"),
      &parse_flag_denied("deno.land:9000"),
      Ordering::Less,
    );

    // Test PromptDenied(specific) vs FlagDenied(general)
    check_comparison(
      &parse_prompt_denied("sub.deno.land"),
      &parse_flag_denied("deno.land"),
      Ordering::Less,
    );
  }

  #[track_caller]
  fn check_comparison<TAllowDesc: AllowDescriptor>(
    first: &UnaryPermissionDesc<TAllowDesc>,
    second: &UnaryPermissionDesc<TAllowDesc>,
    expected: Ordering,
  ) {
    assert_eq!(first.cmp(second), expected);
    assert_eq!(
      second.cmp(first),
      match expected {
        Ordering::Less => Ordering::Greater,
        Ordering::Greater => Ordering::Less,
        Ordering::Equal => Ordering::Equal,
      },
      "failed second to first"
    );
  }

  #[test]
  #[cfg(windows)]
  fn check_path_case_insensitive() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["C:\\Users\\Admin"]),
        deny_read: Some(svec!["C:\\Users\\Admin\\Secret"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);

    // Matching case should be allowed
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("C:\\Users\\Admin\\file.txt")),
          OpenAccessKind::Read,
          Some("api"),
        )
        .is_ok()
    );

    // Different case should also be allowed
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("c:\\users\\admin\\file.txt")),
          OpenAccessKind::Read,
          Some("api"),
        )
        .is_ok()
    );

    // Deny with matching case should block
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("C:\\Users\\Admin\\Secret\\data.txt")),
          OpenAccessKind::Read,
          Some("api"),
        )
        .is_err()
    );

    // Deny with different case should also block
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("c:\\users\\admin\\secret\\data.txt")),
          OpenAccessKind::Read,
          Some("api"),
        )
        .is_err()
    );
  }

  #[test]
  #[cfg(windows)]
  fn path_descriptor_verbatim_prefix_equivalent() {
    // A `\\?\` verbatim (extended-length) path and its regular form refer to
    // the same file, so the permission system must treat them as equal
    // (denoland/deno#18597).
    let regular = PathDescriptor::new_known_absolute(Cow::Borrowed(Path::new(
      "C:\\Users\\Admin",
    )));
    let verbatim = PathDescriptor::new_known_absolute(Cow::Borrowed(
      Path::new("\\\\?\\C:\\Users\\Admin"),
    ));
    assert_eq!(regular, verbatim);
    // The stored path is the simplified form, not the verbatim one.
    assert_eq!(verbatim.path, PathBuf::from("C:\\Users\\Admin"));

    // A `\\?\` query is contained by a grant made with the regular path...
    let query = PathQueryDescriptor::new_known_absolute(Cow::Borrowed(
      Path::new("\\\\?\\C:\\Users\\Admin\\file.txt"),
    ));
    assert!(query.starts_with(&regular));
    // ...and a regular query is contained by a grant made with a `\\?\` path.
    let query = PathQueryDescriptor::new_known_absolute(Cow::Borrowed(
      Path::new("C:\\Users\\Admin\\file.txt"),
    ));
    assert!(query.starts_with(&verbatim));

    // An unrelated verbatim path is not contained.
    let query = PathQueryDescriptor::new_known_absolute(Cow::Borrowed(
      Path::new("\\\\?\\C:\\Other\\file.txt"),
    ));
    assert!(!query.starts_with(&regular));
  }

  /// A single-letter name with a stream (`x:meta`) is appended to the
  /// resolved parent as a name: `PathBuf::push` read it as the drive `X:`,
  /// so the checked path of a write beside a deny scope pointed at another
  /// drive and the write failed.
  #[cfg(windows)]
  #[test]
  #[allow(clippy::disallowed_methods, reason = "a real directory tree")]
  fn canonicalize_keeps_a_single_letter_stream_name() {
    use sys_traits::EnvTempDir;
    use sys_traits::FsCanonicalize;
    let sys = sys_traits::impls::RealSys;
    let base = sys.env_temp_dir().unwrap().join(format!(
      "deno_permissions_stream_name_{}",
      std::process::id()
    ));
    // `Path::join("x:meta")` itself reads the name as the drive `X:`.
    let named = |dir: &Path, name: &str| {
      let mut path = dir.to_path_buf();
      push_name(&mut path, OsStr::new(name));
      path
    };
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("other")).unwrap();
    std::fs::write(base.join("x"), "x").unwrap();
    // The form the permission layer compares (no `\\?\` prefix).
    let canonical_base = sys.fs_canonicalize(&base).unwrap();
    let ends_with_stream = |path: &Path, tail: &[u8]| {
      path.starts_with(&canonical_base)
        && path.as_os_str().as_encoded_bytes().ends_with(tail)
    };
    // The stream doesn't exist yet (a write creates it), then it does (a
    // read opens it).
    let stream = named(&base, "x:meta");
    let resolved =
      canonicalize_path_maybe_not_exists_following_links(&sys, &stream)
        .unwrap();
    assert!(ends_with_stream(&resolved, b"\\x:meta"), "{resolved:?}");
    std::fs::write(&stream, "m").unwrap();
    let resolved =
      canonicalize_path_maybe_not_exists_following_links(&sys, &stream)
        .unwrap();
    assert!(ends_with_stream(&resolved, b"\\x:meta"), "{resolved:?}");
    assert_eq!(std::fs::read_to_string(&resolved).unwrap(), "m");
    // A stream of a folder.
    let resolved = canonicalize_path_maybe_not_exists_following_links(
      &sys,
      &named(&base.join("other"), ":evil"),
    )
    .unwrap();
    assert!(ends_with_stream(&resolved, b"other:evil"), "{resolved:?}");
    // The no-follow resolution keeps the name as given.
    let query = PathQueryDescriptor::new_known_absolute(Cow::Owned(named(
      &base.join("other"),
      "y:meta",
    )));
    let no_follow =
      SpecialFilePathQueryDescriptor::resolve_parent_for_no_follow(
        &sys, &query,
      )
      .unwrap()
      .unwrap();
    assert!(
      ends_with_stream(&no_follow, b"\\other\\y:meta"),
      "{no_follow:?}"
    );
    std::fs::remove_dir_all(&base).unwrap();
  }

  /// The Win32 name rules the Windows normalisation applies (DENEXT.md 225),
  /// on every OS: trailing dots and spaces go, a stream suffix starts at the
  /// first colon.
  #[test]
  fn win32_name_trimming_and_streams() {
    for (name, kept) in [
      ("a.", "a"),
      ("a ", "a"),
      ("a. . .", "a"),
      ("a.txt", "a.txt"),
      ("a.txt.", "a.txt"),
      (" a", " a"),
      ("...", ""),
      ("  ", ""),
      ("ä.", "ä"),
    ] {
      assert_eq!(
        &name.as_bytes()[..win32_trimmed_name_len(name.as_bytes())],
        kept.as_bytes(),
        "{name:?}"
      );
    }
    for (name, plain) in [
      ("b", "b"),
      ("b:evil", "b"),
      ("b::$DATA", "b"),
      ("b:evil:$DATA", "b"),
      (":evil", ""),
      ("b.txt:Zone.Identifier", "b.txt"),
    ] {
      assert_eq!(win32_name_without_stream(name), plain, "{name:?}");
    }
  }

  /// A path's names as Win32 opens them: trailing dots and spaces removed
  /// from every name, a stream compared as its file but kept for the
  /// operation, a verbatim path left literal (DENEXT.md 225).
  #[test]
  #[cfg(windows)]
  fn path_descriptor_trailing_dots_spaces_and_streams() {
    let desc = |p: &str| {
      PathQueryDescriptor::new_known_absolute(Cow::Owned(PathBuf::from(p)))
    };
    let plain = desc("C:\\w\\base\\a\\b");
    // Trailing dots and spaces, on the final name and on a parent.
    for spelled in [
      "C:\\w\\base\\a\\b.",
      "C:\\w\\base\\a\\b ",
      "C:\\w\\base\\a\\b. . .",
      "C:\\w\\base\\a.\\b",
      "C:\\w\\base\\a \\b",
      "C:\\w\\base\\a. \\b",
      "C:\\w\\base\\...\\a\\b",
    ] {
      let d = desc(spelled);
      assert_eq!(d, plain, "{spelled:?}");
    }
    // The operation's path is as given (Win32 removes the same dots).
    assert_eq!(
      desc("C:\\w\\base\\a.\\b").path,
      Path::new("C:\\w\\base\\a.\\b")
    );
    // A stream is compared as its file; the operation keeps the path as
    // given, stream included.
    for spelled in [
      "C:\\w\\base\\a\\b::$DATA",
      "C:\\w\\base\\a\\b:evil",
      "C:\\w\\base\\a\\b.:evil",
      "C:\\w\\base\\a\\b\\:evil",
    ] {
      let d = desc(spelled);
      assert_eq!(d, plain, "{spelled:?}");
      assert_eq!(d.path, Path::new(spelled), "{spelled:?}");
      let deny = PathDescriptor::new_known_absolute(Cow::Borrowed(Path::new(
        "C:\\w\\base\\a\\b",
      )));
      assert!(d.starts_with(&deny), "{spelled:?}");
    }
    // A stream on a parent (not openable, but compared as the file).
    let d = desc("C:\\w\\base\\a:evil\\b");
    assert_eq!(d, plain);
    assert_eq!(d.path, Path::new("C:\\w\\base\\a:evil\\b"));
    // An alias with a stream compares as the alias's long name would (the
    // lookup sees the name without the stream); here nothing exists, so
    // the key is the spelling itself.
    assert_eq!(
      desc("C:\\no-such-dir-7f3a\\x~1:evil"),
      desc("C:\\no-such-dir-7f3a\\x~1")
    );
    // A verbatim path names the literal entry and matches no plain scope.
    let verbatim = desc("\\\\?\\C:\\w\\base\\a.");
    assert_ne!(verbatim, desc("C:\\w\\base\\a"));
    assert!(
      verbatim
        .path
        .as_os_str()
        .as_encoded_bytes()
        .starts_with(b"\\\\?\\")
    );
    assert!(!verbatim.starts_with(&PathDescriptor::new_known_absolute(
      Cow::Borrowed(Path::new("C:\\w\\base"))
    )));
  }

  /// The Windows fold is the OS upcase table's (what NTFS's `$UpCase` is
  /// generated from): case-insensitive for every letter it maps, and no
  /// wider (DENEXT.md 225).
  #[test]
  #[cfg(windows)]
  fn windows_fold_is_the_upcase_table() {
    let desc = |p: &str| {
      PathQueryDescriptor::new_known_absolute(Cow::Owned(PathBuf::from(p)))
    };
    assert_eq!(desc("C:\\x\\Ärger"), desc("c:\\X\\ÄRGER"));
    assert_eq!(desc("C:\\x\\папка"), desc("C:\\x\\ПАПКА"));
    assert_eq!(windows_fold_char('a'), 'A');
    assert_eq!(windows_fold_char('ä'), 'Ä');
    assert_eq!(windows_fold_char('я'), 'Я');
    // Outside the BMP: unchanged.
    assert_eq!(windows_fold_char('𐐨'), '𐐨');
    // The Kelvin sign is not `k`: `K` is.
    assert_ne!(windows_fold_char('k'), '\u{212A}');
    assert_eq!(windows_fold_char('\u{212A}'), '\u{212A}');
    // `ß` has no single-unit uppercase in the table.
    assert_ne!(desc("C:\\x\\straße"), desc("C:\\x\\STRASSE"));
    // Unicode's simple uppercase of `ı` and `ſ` is ASCII; the OS table (and
    // so NTFS) keeps them apart from `I` and `S`.
    assert_ne!(windows_fold_char('\u{131}'), 'I');
    assert_ne!(windows_fold_char('\u{17F}'), 'S');
  }

  /// `check_exists` (node:fs.existsSync) reports a special file the grants
  /// don't reach as absent, and still refuses a path outside the grants or in
  /// a deny scope (denoland/deno#37062).
  #[test]
  #[cfg(unix)]
  fn check_exists_absorbs_only_the_special_file_refusal() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/"]),
        deny_read: Some(svec!["/denied"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    let exists = |path: &str| {
      perms
        .check_exists(Cow::Owned(PathBuf::from(path)), Some("api"))
        .map(|checked| checked.is_some())
    };
    // /dev needs --allow-all on every unix.
    assert!(!exists("/dev/denext-no-such-device").unwrap());
    // check_open refuses the same path.
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/dev/denext-no-such-device")),
          OpenAccessKind::Read,
          Some("api"),
        )
        .is_err()
    );
    assert!(exists("/dev/null").unwrap());
    assert!(exists("/home/file.txt").unwrap());
    assert!(exists("/denied/file.txt").is_err());

    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/allowed"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_exists(Cow::Borrowed(Path::new("/elsewhere")), Some("api"))
        .is_err()
    );
    assert!(
      perms
        .check_exists(Cow::Borrowed(Path::new("/allowed/x")), Some("api"))
        .unwrap()
        .is_some()
    );
  }

  /// A stream name reaches the file's own scope: a denied file's default
  /// stream (`::$DATA`) and a named stream of it are denied (DENEXT.md 225).
  #[test]
  #[cfg(windows)]
  fn check_open_denies_a_streams_file() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["C:\\Users\\Admin"]),
        deny_read: Some(svec!["C:\\Users\\Admin\\Secret"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    for denied in [
      "C:\\Users\\Admin\\Secret\\data.txt::$DATA",
      "C:\\Users\\Admin\\Secret\\data.txt:evil",
      "C:\\Users\\Admin\\Secret::$INDEX_ALLOCATION\\data.txt",
      "C:\\Users\\Admin\\Secret:evil",
    ] {
      assert!(
        perms
          .check_open(
            Cow::Borrowed(Path::new(denied)),
            OpenAccessKind::Read,
            Some("api"),
          )
          .is_err(),
        "{denied:?}"
      );
    }
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new(
            "C:\\Users\\Admin\\file.txt:Zone.Identifier"
          )),
          OpenAccessKind::Read,
          Some("api"),
        )
        .is_ok()
    );
  }

  #[test]
  fn test_is_allow_all_edge_cases() {
    let parser = TestPermissionDescriptorParser;

    // granted_global alone => is_allow_all true
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.read.is_allow_all());

    // granted_global + flag_ignored_global => is_allow_all false
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        ignore_read: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(!perms.read.is_allow_all());

    // granted_global + flag_denied_global => is_allow_all false
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(!perms.read.is_allow_all());

    // granted_global + specific deny descriptor => is_allow_all false
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(svec!["/secret"]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(!perms.read.is_allow_all());

    // granted_global + specific ignore descriptor => is_allow_all false
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        ignore_read: Some(svec!["/secret"]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(!perms.read.is_allow_all());

    // specific allow only (not global) => is_allow_all false
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo"]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(!perms.read.is_allow_all());

    // no permissions at all => is_allow_all false
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        ..Default::default()
      },
    )
    .unwrap();
    assert!(!perms.read.is_allow_all());
  }

  #[test]
  fn test_revoke_and_requery_state_transitions() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };

    // Revoke specific path, then query child path
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo"]),
        ..Default::default()
      },
    )
    .unwrap();
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar"))),
      PermissionState::Granted
    );
    perms.read.revoke(Some(&read_query("/foo")));
    // After revoking /foo, child path /foo/bar should also be prompt
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar"))),
      PermissionState::Prompt
    );

    // Revoke after prompt-granted
    let mut perms = Permissions::none_with_prompt();
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    prompt_value.set(true);
    assert_eq!(
      perms.read.request(Some(&read_query("/foo"))),
      PermissionState::Granted
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/foo"))),
      PermissionState::Granted
    );
    perms.read.revoke(Some(&read_query("/foo")));
    assert_eq!(
      perms.read.query(Some(&read_query("/foo"))),
      PermissionState::Prompt
    );

    // Revoke global, then check specific descriptor still denied
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(svec!["/secret"]),
        ..Default::default()
      },
    )
    .unwrap();
    assert_eq!(
      perms.read.query(Some(&read_query("/foo"))),
      PermissionState::Granted
    );
    perms.read.revoke(None);
    // /secret should still be denied (flag deny persists after revoke)
    assert_eq!(
      perms.read.query(Some(&read_query("/secret"))),
      PermissionState::Denied
    );
    // Other paths should be prompt after global revoke
    assert_eq!(
      perms.read.query(Some(&read_query("/foo"))),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_prompt_denied_accumulation_and_stronger_than() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };

    let mut perms = Permissions::none_with_prompt();
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();

    // Deny /foo at prompt, then check /foo/bar
    // Unlike flag denials, prompt denials use stronger_than_deny which only
    // blocks when the query path encompasses the denied path (parent of
    // denied), not child paths.
    prompt_value.set(false);
    assert_eq!(
      perms.read.request(Some(&read_query("/foo"))),
      PermissionState::Denied
    );
    // /foo/bar is a child of prompt-denied /foo, but prompt denials don't
    // propagate to children -- only flag denials do
    assert_eq!(
      perms.read.query(Some(&read_query("/foo/bar"))),
      PermissionState::Prompt
    );
    // /foo itself should still be denied
    assert_eq!(
      perms.read.query(Some(&read_query("/foo"))),
      PermissionState::Denied
    );

    // Deny /bar/baz at prompt, then check /bar (parent) -- parent
    // encompasses the denied child, so stronger_than_deny returns true
    prompt_value.set(false);
    assert_eq!(
      perms.read.request(Some(&read_query("/bar/baz"))),
      PermissionState::Denied
    );
    // Parent path /bar is "stronger than" prompt-deny of /bar/baz, so it
    // is also denied
    assert_eq!(
      perms.read.query(Some(&read_query("/bar"))),
      PermissionState::Denied
    );

    // Multiple prompt denials accumulate
    prompt_value.set(false);
    assert_eq!(
      perms.read.request(Some(&read_query("/x"))),
      PermissionState::Denied
    );
    prompt_value.set(false);
    assert_eq!(
      perms.read.request(Some(&read_query("/y"))),
      PermissionState::Denied
    );
    // Both should remain denied
    assert_eq!(
      perms.read.query(Some(&read_query("/x"))),
      PermissionState::Denied
    );
    assert_eq!(
      perms.read.query(Some(&read_query("/y"))),
      PermissionState::Denied
    );
    // Unrelated path still promptable
    assert_eq!(
      perms.read.query(Some(&read_query("/z"))),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_allow_deny_ignore_three_way_interaction() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let read_query = |path: &str| {
      parser
        .parse_path_query(Cow::Owned(PathBuf::from(path)))
        .unwrap()
        .into_read()
    };

    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/home"]),
        deny_read: Some(svec!["/home/secret"]),
        ignore_read: Some(svec!["/home/.cache"]),
        ..Default::default()
      },
    )
    .unwrap();

    // Regular file under /home => allowed
    assert_eq!(
      perms.read.query(Some(&read_query("/home/file.txt"))),
      PermissionState::Granted
    );
    // File under /home/secret => denied
    assert_eq!(
      perms.read.query(Some(&read_query("/home/secret/key"))),
      PermissionState::Denied
    );
    // File under /home/.cache => ignored (stealth deny)
    assert_eq!(
      perms.read.query(Some(&read_query("/home/.cache/data"))),
      PermissionState::Ignored
    );
    // /home itself => GrantedPartial (has deny and ignore holes)
    assert_eq!(
      perms.read.query(Some(&read_query("/home"))),
      PermissionState::GrantedPartial
    );
    // Outside /home => prompt
    assert_eq!(
      perms.read.query(Some(&read_query("/etc/passwd"))),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_check_all_api_with_specific_allows_only() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;

    // Specific allows only (not global) => check_all should fail
    // (no prompt available)
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/foo"]),
        prompt: false,
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.read.check_all(None).is_err());

    // Global allow => check_all should succeed
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.read.check_all(None).is_ok());

    // Global allow + specific deny => check_all still succeeds because
    // check_desc uses AllowPartial::TreatAsGranted for non-partial checks
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(svec!["/secret"]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.read.check_all(None).is_ok());

    // Global allow + global deny => check_all should fail
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        deny_read: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.read.check_all(None).is_err());

    // Prompt-granted paths only => check_all should fail (not global,
    // no prompt)
    let mut perms = Permissions::none_with_prompt();
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    prompt_value.set(true);
    let read_query = parser
      .parse_path_query(Cow::Owned(PathBuf::from("/foo")))
      .unwrap()
      .into_read();
    assert!(perms.read.check(&read_query, None).is_ok());
    // Even though /foo was granted via prompt, check_all queries global
    // state. With prompt enabled it will try to prompt for global, and
    // the prompter returns true, so it grants global
    prompt_value.set(false);
    // Now prompter will deny the global prompt
    assert!(perms.read.check_all(None).is_err());
  }

  #[test]
  fn test_import_permission_check_and_deny() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;

    // Import with allow and deny
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_import: Some(svec!["deno.land:443", "jsr.io:443"]),
        deny_import: Some(svec!["evil.com:443"]),
        ..Default::default()
      },
    )
    .unwrap();

    // Allowed host
    assert!(
      perms
        .import
        .check(
          &ImportDescriptor(NetDescriptor(
            Host::must_parse("deno.land"),
            Some(443)
          )),
          None,
        )
        .is_ok()
    );

    // Denied host
    assert!(
      perms
        .import
        .check(
          &ImportDescriptor(NetDescriptor(
            Host::must_parse("evil.com"),
            Some(443)
          )),
          None,
        )
        .is_err()
    );

    // Not in allow list => denied (no prompt)
    assert!(
      perms
        .import
        .check(
          &ImportDescriptor(NetDescriptor(
            Host::must_parse("unknown.com"),
            Some(443)
          )),
          None,
        )
        .is_err()
    );

    // Global import allow with deny override
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_import: Some(vec![]),
        deny_import: Some(svec!["evil.com:443"]),
        ..Default::default()
      },
    )
    .unwrap();

    // Allowed (global grant)
    assert!(
      perms
        .import
        .check(
          &ImportDescriptor(NetDescriptor(
            Host::must_parse("deno.land"),
            Some(443)
          )),
          None,
        )
        .is_ok()
    );

    // Denied (explicit deny overrides global allow)
    assert!(
      perms
        .import
        .check(
          &ImportDescriptor(NetDescriptor(
            Host::must_parse("evil.com"),
            Some(443)
          )),
          None,
        )
        .is_err()
    );

    // check_all with global allow + specific deny succeeds because
    // check_desc uses AllowPartial::TreatAsGranted
    assert!(perms.import.check_all().is_ok());

    // check_all with global allow + global deny fails
    let mut perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_import: Some(vec![]),
        deny_import: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.import.check_all().is_err());
  }

  #[test]
  fn test_check_open_read_write() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;

    // ReadWrite requires both read AND write
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/data"]),
        allow_write: Some(svec!["/data"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);

    // ReadWrite on allowed path => ok
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/data/file.txt")),
          OpenAccessKind::ReadWrite,
          Some("api"),
        )
        .is_ok()
    );

    // ReadWrite on path with only read => err
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(svec!["/readonly"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/readonly/file.txt")),
          OpenAccessKind::ReadWrite,
          Some("api"),
        )
        .is_err()
    );

    // ReadWrite on path with only write => err
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_write: Some(svec!["/writeonly"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/writeonly/file.txt")),
          OpenAccessKind::ReadWrite,
          Some("api"),
        )
        .is_err()
    );
  }

  #[test]
  fn test_allow_run_auto_deny_write() {
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_run: Some(svec!["/usr/bin/node"]),
        allow_write: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser), perms);

    // Writing to allowed run path should be denied
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/usr/bin/node")),
          OpenAccessKind::Write,
          Some("api"),
        )
        .is_err()
    );

    // Writing to other paths should be allowed (global write is granted)
    assert!(
      perms
        .check_open(
          Cow::Borrowed(Path::new("/tmp/file.txt")),
          OpenAccessKind::Write,
          Some("api"),
        )
        .is_ok()
    );
  }

  #[test]
  fn test_net_fqdn_with_subdomain_wildcard() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec!["*.example.com"]),
        deny_net: Some(svec!["*.evil.com"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    // Subdomain should match wildcard allow
    assert!(
      perms
        .check_net_connect(&("sub.example.com", None), "api")
        .is_ok()
    );
    assert!(
      perms
        .check_net_connect(&("deep.sub.example.com", None), "api")
        .is_ok()
    );

    // Bare domain DOES match wildcard: *.example.com matches example.com
    // because the fqdn crate's is_subdomain_of is inclusive (a domain is a
    // subdomain of itself). This is intentional and consistent with the
    // existing test_check_net_with_values test for *.discord.gg.
    assert!(
      perms
        .check_net_connect(&("example.com", None), "api")
        .is_ok()
    );

    // Subdomain of denied wildcard should be denied
    assert!(
      perms
        .check_net_connect(&("sub.evil.com", None), "api")
        .is_err()
    );

    // Bare domain also matches wildcard deny (same inclusive semantics)
    assert!(perms.check_net_connect(&("evil.com", None), "api").is_err());

    // Unrelated domain should prompt (denied since no-prompt by default
    // in test)
    assert!(
      perms
        .check_net_connect(&("other.com", None), "api")
        .is_err()
    );
  }

  #[cfg(unix)]
  #[test]
  fn test_net_unix_socket_path_equivalence() {
    // Regression test: on case-insensitive filesystems a case-variant
    // spelling of a socket path names the same socket, so it must not slip
    // past a `--deny-net=unix:<path>` rule.
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec![]),
        deny_net: Some(svec!["unix:/run/app/Control.sock"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    // Exact spelling is denied.
    assert!(
      perms
        .check_net_unix_socket_connect(Path::new("/run/app/Control.sock"), None)
        .is_err()
    );

    // A case-variant spelling resolves to the same socket where the
    // filesystem is case-insensitive, so it must be denied there too. On
    // case-sensitive platforms it is a genuinely different path.
    let case_variant_result = perms
      .check_net_unix_socket_connect(Path::new("/run/app/control.sock"), None)
      .is_err();
    if cfg!(any(target_os = "macos", windows)) {
      assert!(case_variant_result, "case variant must not bypass the deny");
    }

    // Allow matching remains exact because macOS also supports case-sensitive
    // volumes, where the case variant may name a different socket.
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(svec!["unix:/run/app/Control.sock"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);

    assert!(
      perms
        .check_net_unix_socket_connect(Path::new("/run/app/Control.sock"), None)
        .is_ok()
    );
    assert!(
      perms
        .check_net_unix_socket_connect(Path::new("/run/app/control.sock"), None)
        .is_err()
    );
    assert!(
      perms
        .check_net_unix_socket_connect(Path::new("/run/app/other.sock"), None)
        .is_err()
    );
  }

  #[test]
  fn test_empty_descriptor_edge_cases() {
    let parser = TestPermissionDescriptorParser;

    // Some(vec![]) means "grant all" (global grant)
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_read: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.read.is_allow_all());

    // None means "no grant" (prompt mode)
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        ..Default::default()
      },
    )
    .unwrap();
    assert!(!perms.read.is_allow_all());
    let read_query = parser
      .parse_path_query(Cow::Owned(PathBuf::from("/foo")))
      .unwrap()
      .into_read();
    assert_eq!(perms.read.query(Some(&read_query)), PermissionState::Prompt);

    // Some(vec![]) for env means "grant all env"
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_env: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.env.is_allow_all());
    assert_eq!(perms.env.query(None), PermissionState::Granted);

    // Some(vec![]) for net means "grant all net"
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert!(perms.net.is_allow_all());
    assert_eq!(perms.net.query(None), PermissionState::Granted);
  }

  mod proptests {
    use std::cmp::Ordering;
    use std::net::Ipv4Addr;

    use proptest::prelude::*;

    use super::*;

    // -- Strategies --

    fn arb_host() -> impl Strategy<Value = Host> {
      prop_oneof![
        any::<[u8; 4]>().prop_map(|b| Host::Ip(IpAddr::V4(Ipv4Addr::new(
          b[0], b[1], b[2], b[3]
        )))),
        "[a-z]{1,5}(\\.[a-z]{1,5}){1,3}".prop_filter_map("valid fqdn", |s| {
          use std::str::FromStr;
          fqdn::FQDN::from_str(&s).ok().map(Host::Fqdn)
        }),
      ]
    }

    fn arb_port() -> impl Strategy<Value = Option<u32>> {
      prop_oneof![Just(None), (1u32..=65535).prop_map(Some),]
    }

    fn arb_net_descriptor() -> impl Strategy<Value = NetDescriptor> {
      (arb_host(), arb_port()).prop_map(|(h, p)| NetDescriptor(h, p))
    }

    fn arb_env_descriptor() -> impl Strategy<Value = EnvDescriptor> {
      prop_oneof![
        "[A-Z_]{1,10}"
          .prop_map(|s| EnvDescriptor::Name(EnvVarName::new(Cow::Owned(s)))),
        "[A-Z_]{1,10}".prop_map(|s| EnvDescriptor::PrefixPattern(
          EnvVarName::new(Cow::Owned(s))
        )),
      ]
    }

    fn arb_unary_perm_desc_net()
    -> impl Strategy<Value = UnaryPermissionDesc<NetDescriptor>> {
      (arb_net_descriptor(), 0..4u8).prop_map(|(desc, kind)| match kind {
        0 => UnaryPermissionDesc::Granted(desc),
        1 => UnaryPermissionDesc::FlagDenied(desc),
        2 => UnaryPermissionDesc::FlagIgnored(desc),
        _ => UnaryPermissionDesc::PromptDenied(desc),
      })
    }

    fn arb_unary_perm_desc_env()
    -> impl Strategy<Value = UnaryPermissionDesc<EnvDescriptor>> {
      (arb_env_descriptor(), 0..4u8).prop_map(|(desc, kind)| match kind {
        0 => UnaryPermissionDesc::Granted(desc),
        1 => UnaryPermissionDesc::FlagDenied(desc.clone()),
        2 => UnaryPermissionDesc::FlagIgnored(desc.clone()),
        _ => UnaryPermissionDesc::PromptDenied(desc.clone()),
      })
    }

    // -- 1. Descriptor ordering invariants --

    // Transitivity: if a <= b and b <= c then a <= c
    proptest! {
      #[test]
      fn net_descriptor_ord_transitivity(
        a in arb_unary_perm_desc_net(),
        b in arb_unary_perm_desc_net(),
        c in arb_unary_perm_desc_net(),
      ) {
        let ab = a.cmp(&b);
        let bc = b.cmp(&c);
        let ac = a.cmp(&c);
        if ab != Ordering::Greater && bc != Ordering::Greater {
          prop_assert_ne!(ac, Ordering::Greater,
            "transitivity violated: a={:?}, b={:?}, c={:?}", a, b, c);
        }
        if ab != Ordering::Less && bc != Ordering::Less {
          prop_assert_ne!(ac, Ordering::Less,
            "transitivity violated: a={:?}, b={:?}, c={:?}", a, b, c);
        }
      }

      #[test]
      fn env_descriptor_ord_transitivity(
        a in arb_unary_perm_desc_env(),
        b in arb_unary_perm_desc_env(),
        c in arb_unary_perm_desc_env(),
      ) {
        let ab = a.cmp(&b);
        let bc = b.cmp(&c);
        let ac = a.cmp(&c);
        if ab != Ordering::Greater && bc != Ordering::Greater {
          prop_assert_ne!(ac, Ordering::Greater,
            "transitivity violated: a={:?}, b={:?}, c={:?}", a, b, c);
        }
        if ab != Ordering::Less && bc != Ordering::Less {
          prop_assert_ne!(ac, Ordering::Less,
            "transitivity violated: a={:?}, b={:?}, c={:?}", a, b, c);
        }
      }

      // Antisymmetry: if a <= b and b <= a then a == b
      #[test]
      fn net_descriptor_ord_antisymmetry(
        a in arb_unary_perm_desc_net(),
        b in arb_unary_perm_desc_net(),
      ) {
        let ab = a.cmp(&b);
        let ba = b.cmp(&a);
        match (ab, ba) {
          (Ordering::Less, Ordering::Less) => {
            prop_assert!(false, "antisymmetry violated: a < b and b < a, a={:?}, b={:?}", a, b);
          }
          (Ordering::Greater, Ordering::Greater) => {
            prop_assert!(false, "antisymmetry violated: a > b and b > a, a={:?}, b={:?}", a, b);
          }
          (Ordering::Equal, other) => {
            prop_assert_eq!(other, Ordering::Equal,
              "antisymmetry violated: a == b but b != a, a={:?}, b={:?}", a, b);
          }
          (_, Ordering::Equal) => {
            prop_assert_eq!(ab, Ordering::Equal,
              "antisymmetry violated: b == a but a != b, a={:?}, b={:?}", a, b);
          }
          _ => {} // Less/Greater is fine
        }
      }

      // Reflexivity: a == a
      #[test]
      fn net_descriptor_ord_reflexivity(
        a in arb_unary_perm_desc_net(),
      ) {
        prop_assert_eq!(a.cmp(&a), Ordering::Equal,
          "reflexivity violated: a={:?}", a);
      }

      // Binary search correctness: after inserting into descriptors,
      // the vec remains sorted
      #[test]
      fn net_descriptors_remain_sorted_after_inserts(
        descs in prop::collection::vec(arb_unary_perm_desc_net(), 1..20),
      ) {
        let mut descriptors = UnaryPermissionDescriptors::<NetDescriptor>::default();
        for d in &descs {
          descriptors.insert(d.clone());
        }
        let inner = &descriptors.inner;
        for i in 1..inner.len() {
          prop_assert!(inner[i - 1] <= inner[i],
            "not sorted at index {}: {:?} > {:?}", i, inner[i-1], inner[i]);
        }
      }

      #[test]
      fn env_descriptors_remain_sorted_after_inserts(
        descs in prop::collection::vec(arb_unary_perm_desc_env(), 1..20),
      ) {
        let mut descriptors = UnaryPermissionDescriptors::<EnvDescriptor>::default();
        for d in &descs {
          descriptors.insert(d.clone());
        }
        let inner = &descriptors.inner;
        for i in 1..inner.len() {
          prop_assert!(inner[i - 1] <= inner[i],
            "not sorted at index {}: {:?} > {:?}", i, inner[i-1], inner[i]);
        }
      }
    }

    // -- 2. Allow/deny resolution consistency --
    // query_desc() should never return Granted when a matching FlagDenied
    // descriptor exists in the list.

    proptest! {
      #[test]
      fn net_query_never_granted_when_flag_denied(
        allow_descs in prop::collection::vec(arb_net_descriptor(), 0..5),
        deny_descs in prop::collection::vec(arb_net_descriptor(), 1..5),
        query in arb_net_descriptor(),
      ) {
        set_prompter(Box::new(TestPrompter));

        let mut perm = UnaryPermission::<NetDescriptor>::default();
        for d in &allow_descs {
          perm.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }
        for d in &deny_descs {
          perm.descriptors.insert(UnaryPermissionDesc::FlagDenied(d.clone()));
        }

        // If the query matches any deny descriptor, the result must not be Granted
        let matches_any_deny = deny_descs.iter().any(|d| query.matches_deny(d));
        if matches_any_deny {
          let state = perm.query_desc(
            Some(&query),
            AllowPartial::TreatAsPartialGranted,
          );
          prop_assert_ne!(state, PermissionState::Granted,
            "query returned Granted despite matching FlagDenied: query={:?}, deny={:?}", query, deny_descs);
          prop_assert_ne!(state, PermissionState::GrantedPartial,
            "query returned GrantedPartial despite matching FlagDenied: query={:?}, deny={:?}", query, deny_descs);
        }
      }
    }

    // -- 3. Path containment symmetry --
    // For paths: matches_allow(allow) && stronger_than_deny(deny_at_same_path)
    // should be consistent with containment direction.

    proptest! {
      #[test]
      fn path_containment_properties(
        base_segments in prop::collection::vec("[a-z]{1,5}", 1..5),
        extra_segments in prop::collection::vec("[a-z]{1,5}", 0..3),
      ) {
        let parser = TestPermissionDescriptorParser;

        let base_path = format!("/{}", base_segments.join("/"));
        let child_path = if extra_segments.is_empty() {
          base_path.clone()
        } else {
          format!("{}/{}", base_path, extra_segments.join("/"))
        };

        let base_desc = parser.parse_read_descriptor(&base_path).unwrap();
        let child_allow_desc = parser.parse_read_descriptor(&child_path).unwrap();

        let child_query = parser.parse_path_query(
          Cow::Owned(PathBuf::from(&child_path)),
        ).unwrap().into_read();
        let base_query = parser.parse_path_query(
          Cow::Owned(PathBuf::from(&base_path)),
        ).unwrap().into_read();

        // A child path should match_allow on a base (parent) allow descriptor
        prop_assert!(child_query.matches_allow(&base_desc),
          "child {} should match_allow base {}", child_path, base_path);

        // A base path should be stronger_than_deny of a child deny
        prop_assert!(base_query.stronger_than_deny(&child_allow_desc),
          "base {} should be stronger_than_deny of child {}", base_path, child_path);

        // If child matches allow on base, then child matches deny on base too
        // (because matches_deny delegates to same containment check for paths)
        prop_assert!(child_query.matches_deny(&base_desc),
          "matches_deny should agree with matches_allow for paths");

        // overlaps_deny is same as stronger_than_deny for paths
        prop_assert_eq!(
          base_query.overlaps_deny(&child_allow_desc),
          base_query.stronger_than_deny(&child_allow_desc),
          "overlaps_deny should agree with stronger_than_deny for paths"
        );
      }
    }

    // -- 4. Child permission escalation --
    // Child processes should never obtain permissions that the parent's
    // check() method would deny.

    proptest! {
      #[test]
      fn child_net_permissions_cannot_escalate(
        parent_allow in prop::collection::vec(arb_net_descriptor(), 0..5),
        parent_deny in prop::collection::vec(arb_net_descriptor(), 0..3),
        child_request in prop::collection::vec(arb_net_descriptor(), 0..5),
        query in arb_net_descriptor(),
      ) {
        set_prompter(Box::new(TestPrompter));
        let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
        prompt_value.set(false);

        // Build parent permissions
        let mut parent = UnaryPermission::<NetDescriptor>::default();
        for d in &parent_allow {
          parent.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }
        for d in &parent_deny {
          parent.descriptors.insert(UnaryPermissionDesc::FlagDenied(d.clone()));
        }

        // Try to create child permissions with the requested list
        let child_strs: Vec<String> = child_request.iter().map(|d| d.to_string()).collect();
        let child_result = parent.create_child_permissions(
          ChildUnaryPermissionArg::GrantedList(child_strs),
          |s| NetDescriptor::parse_for_list(s).map(Some),
        );

        if let Ok(child) = child_result {
          // For any query: if parent would deny, child must also deny
          let parent_state = parent.query_desc(
            Some(&query),
            AllowPartial::TreatAsDenied,
          );
          let child_state = child.query_desc(
            Some(&query),
            AllowPartial::TreatAsDenied,
          );

          if parent_state == PermissionState::Denied {
            prop_assert_ne!(child_state, PermissionState::Granted,
              "child escalated! query={:?}, parent_state={:?}, child_state={:?}",
              query, parent_state, child_state);
          }
        }
        // If child creation failed (Escalation), that's the correct behavior
      }

      #[test]
      fn child_inherit_preserves_denials(
        parent_allow in prop::collection::vec(arb_net_descriptor(), 0..3),
        parent_deny in prop::collection::vec(arb_net_descriptor(), 1..3),
        query in arb_net_descriptor(),
      ) {
        set_prompter(Box::new(TestPrompter));

        let mut parent = UnaryPermission::<NetDescriptor>::default();
        for d in &parent_allow {
          parent.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }
        for d in &parent_deny {
          parent.descriptors.insert(UnaryPermissionDesc::FlagDenied(d.clone()));
        }

        let child = parent.create_child_permissions(
          ChildUnaryPermissionArg::Inherit,
          |s: &str| NetDescriptor::parse_for_list(s).map(Some),
        ).unwrap();

        // Inherited child should have identical query results
        let parent_state = parent.query_desc(Some(&query), AllowPartial::TreatAsDenied);
        let child_state = child.query_desc(Some(&query), AllowPartial::TreatAsDenied);
        prop_assert_eq!(parent_state, child_state,
          "inherited child diverged from parent: query={:?}", query);
      }
    }

    // -- 5. Net descriptor round-trip --
    // Parsing display_name() back through parse should yield an equivalent
    // descriptor.

    proptest! {
      #[test]
      fn net_descriptor_display_roundtrip(
        desc in arb_net_descriptor(),
      ) {
        let display = desc.display_name().to_string();
        // parse_for_list supports wildcards (superset of parse_for_query)
        if let Ok(parsed) = NetDescriptor::parse_for_list(&display) {
          prop_assert_eq!(&parsed, &desc,
            "round-trip failed: display={:?}, original={:?}, parsed={:?}",
            display, desc, parsed);
        }
        // If parsing fails, skip (some edge cases with subnet display may differ)
      }

      // Also test with port
      #[test]
      fn net_descriptor_display_roundtrip_with_port(
        host in arb_host(),
        port in 1u32..=65535,
      ) {
        let desc = NetDescriptor(host, Some(port));
        let display = desc.display_name().to_string();
        if let Ok(parsed) = NetDescriptor::parse_for_list(&display) {
          prop_assert_eq!(&parsed, &desc,
            "round-trip with port failed: display={:?}", display);
        }
      }
    }

    // -- 6. Global flag_denied overrides granted descriptors --

    proptest! {
      #[test]
      fn global_deny_overrides_all_grants_net(
        allow_descs in prop::collection::vec(arb_net_descriptor(), 1..5),
        query in arb_net_descriptor(),
      ) {
        set_prompter(Box::new(TestPrompter));

        let mut perm = UnaryPermission::<NetDescriptor> {
          flag_denied_global: true,
          ..Default::default()
        };
        for d in &allow_descs {
          perm.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }

        let state = perm.query_desc(Some(&query), AllowPartial::TreatAsDenied);
        prop_assert_eq!(state, PermissionState::Denied,
          "flag_denied_global should deny everything: query={:?}", query);

        // Also check global query (None)
        let state_global = perm.query_desc(None, AllowPartial::TreatAsDenied);
        prop_assert_eq!(state_global, PermissionState::Denied,
          "flag_denied_global should deny global query too");
      }

      #[test]
      fn global_deny_overrides_granted_global_net(
        query in arb_net_descriptor(),
      ) {
        set_prompter(Box::new(TestPrompter));

        let perm = UnaryPermission::<NetDescriptor> {
          granted_global: true,
          flag_denied_global: true,
          ..Default::default()
        };

        let state = perm.query_desc(Some(&query), AllowPartial::TreatAsDenied);
        prop_assert_eq!(state, PermissionState::Denied,
          "flag_denied_global should override granted_global: query={:?}", query);
      }
    }

    // -- 7. Revoke consistency --
    // After revoke_desc(), query_desc() should never return Granted for
    // the revoked descriptor.

    proptest! {
      #[test]
      fn revoke_prevents_granted_net(
        allow_descs in prop::collection::vec(arb_net_descriptor(), 1..5),
        revoke_idx in 0usize..5,
      ) {
        set_prompter(Box::new(TestPrompter));

        let mut perm = UnaryPermission::<NetDescriptor>::default();
        for d in &allow_descs {
          perm.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }

        let idx = revoke_idx % allow_descs.len();
        let to_revoke = &allow_descs[idx];

        perm.revoke_desc(Some(to_revoke));

        // After revoking, the descriptor should not be Granted
        let state = perm.query_desc(
          Some(to_revoke),
          AllowPartial::TreatAsDenied,
        );
        prop_assert_ne!(state, PermissionState::Granted,
          "revoked descriptor still Granted: {:?}", to_revoke);
      }

      #[test]
      fn revoke_global_clears_all_grants_net(
        allow_descs in prop::collection::vec(arb_net_descriptor(), 1..5),
        query in arb_net_descriptor(),
      ) {
        set_prompter(Box::new(TestPrompter));

        let mut perm = UnaryPermission::<NetDescriptor> {
          granted_global: true,
          ..Default::default()
        };
        for d in &allow_descs {
          perm.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }

        // Revoke global
        perm.revoke_desc(None);

        prop_assert!(!perm.granted_global,
          "granted_global should be false after global revoke");

        // No descriptor should be Granted anymore (should be Prompt)
        let state = perm.query_desc(Some(&query), AllowPartial::TreatAsDenied);
        prop_assert_ne!(state, PermissionState::Granted,
          "query still Granted after global revoke: {:?}", query);
      }
    }

    // -- 8. Idempotent insert --
    // Inserting the same descriptor twice should not change the vec length.

    proptest! {
      #[test]
      fn idempotent_insert_net(
        desc in arb_unary_perm_desc_net(),
      ) {
        let mut descriptors = UnaryPermissionDescriptors::<NetDescriptor>::default();
        descriptors.insert(desc.clone());
        let len_after_first = descriptors.inner.len();

        descriptors.insert(desc.clone());
        let len_after_second = descriptors.inner.len();

        prop_assert_eq!(len_after_first, len_after_second,
          "duplicate insert changed vec length: desc={:?}", desc);
      }

      #[test]
      fn idempotent_insert_env(
        desc in arb_unary_perm_desc_env(),
      ) {
        let mut descriptors = UnaryPermissionDescriptors::<EnvDescriptor>::default();
        descriptors.insert(desc.clone());
        let len_after_first = descriptors.inner.len();

        descriptors.insert(desc.clone());
        let len_after_second = descriptors.inner.len();

        prop_assert_eq!(len_after_first, len_after_second,
          "duplicate insert changed vec length: desc={:?}", desc);
      }
    }

    // -- 9. Net matches_allow reflexivity --
    // Any NetDescriptor should matches_allow itself.

    proptest! {
      #[test]
      fn net_matches_allow_reflexive(
        desc in arb_net_descriptor(),
      ) {
        prop_assert!(desc.matches_allow(&desc),
          "descriptor should match its own allow: {:?}", desc);
      }

      #[test]
      fn net_matches_deny_reflexive(
        desc in arb_net_descriptor(),
      ) {
        prop_assert!(desc.matches_deny(&desc),
          "descriptor should match its own deny: {:?}", desc);
      }

      #[test]
      fn net_stronger_than_deny_reflexive(
        desc in arb_net_descriptor(),
      ) {
        prop_assert!(desc.stronger_than_deny(&desc),
          "descriptor should be stronger_than_deny of itself: {:?}", desc);
      }
    }

    // -- 10. Child NotGranted has no grants --
    // A child created with NotGranted should never return Granted.

    proptest! {
      #[test]
      fn child_not_granted_denies_everything_net(
        parent_allow in prop::collection::vec(arb_net_descriptor(), 1..5),
        query in arb_net_descriptor(),
      ) {
        set_prompter(Box::new(TestPrompter));
        let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
        prompt_value.set(false);

        let mut parent = UnaryPermission::<NetDescriptor>::default();
        for d in &parent_allow {
          parent.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }

        let child = parent.create_child_permissions(
          ChildUnaryPermissionArg::NotGranted,
          |s: &str| NetDescriptor::parse_for_list(s).map(Some),
        ).unwrap();

        let state = child.query_desc(Some(&query), AllowPartial::TreatAsDenied);
        prop_assert_ne!(state, PermissionState::Granted,
          "NotGranted child returned Granted: query={:?}", query);
        prop_assert_ne!(state, PermissionState::GrantedPartial,
          "NotGranted child returned GrantedPartial: query={:?}", query);
      }

      #[test]
      fn child_not_granted_global_not_granted_net(
        parent_allow in prop::collection::vec(arb_net_descriptor(), 0..3),
      ) {
        set_prompter(Box::new(TestPrompter));
        let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
        prompt_value.set(false);

        let mut parent = UnaryPermission::<NetDescriptor> {
          granted_global: true,
          ..Default::default()
        };
        for d in &parent_allow {
          parent.descriptors.insert(UnaryPermissionDesc::Granted(d.clone()));
        }

        let child = parent.create_child_permissions(
          ChildUnaryPermissionArg::NotGranted,
          |s: &str| NetDescriptor::parse_for_list(s).map(Some),
        ).unwrap();

        prop_assert!(!child.granted_global,
          "NotGranted child should not have granted_global");

        let state = child.query_desc(None, AllowPartial::TreatAsDenied);
        prop_assert_ne!(state, PermissionState::Granted,
          "NotGranted child global query returned Granted");
      }
    }
  }

  #[test]
  fn test_check_net_connect_allow_only() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_connect: Some(svec!["deno.land", "127.0.0.1:8000"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    // Allowed hosts pass connect, but the listen direction is unaffected
    // and remains in the prompt-denied state.
    assert!(
      perms
        .check_net_connect(&("deno.land", None), "api()")
        .is_ok()
    );
    assert!(
      perms
        .check_net_connect(&("127.0.0.1", Some(8000)), "api()")
        .is_ok()
    );
    assert!(
      perms
        .check_net_connect(&("evil.com", None), "api()")
        .is_err()
    );
    // Listen should be denied regardless of host because no listen
    // permission was granted.
    assert!(
      perms
        .check_net_listen(&("deno.land", None), "api()")
        .is_err()
    );
  }

  #[test]
  fn test_check_net_listen_allow_only() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_listen: Some(svec!["127.0.0.1:8080", "0.0.0.0:9000"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    assert!(
      perms
        .check_net_listen(&("127.0.0.1", Some(8080)), "api()")
        .is_ok()
    );
    assert!(
      perms
        .check_net_listen(&("0.0.0.0", Some(9000)), "api()")
        .is_ok()
    );
    assert!(
      perms
        .check_net_listen(&("127.0.0.1", Some(9999)), "api()")
        .is_err()
    );
    // Granting listen access must not grant connect access.
    assert!(
      perms
        .check_net_connect(&("127.0.0.1", Some(8080)), "api()")
        .is_err()
    );
  }

  #[test]
  fn test_check_net_connect_deny_only() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        deny_net_connect: Some(svec!["evil.example.com"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    // Denied connect target is rejected.
    assert!(
      perms
        .check_net_connect(&("evil.example.com", None), "api()")
        .is_err()
    );
    // Same host on listen is not denied — directional rules don't bleed
    // across directions. Querying the listen side returns `Prompt` (no allow,
    // not denied) rather than the `Denied` it would be if the connect-deny
    // had bled across.
    assert_eq!(
      perms.query_net_listen(Some("evil.example.com")).unwrap(),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_check_net_listen_deny_blocks_even_with_connect_allow() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        // Allow outbound to anything, then deny listening on 0.0.0.0:22.
        allow_net_connect: Some(svec![]),
        deny_net_listen: Some(svec!["0.0.0.0:22"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    // Connect anywhere is granted (bare --allow-net-connect).
    assert!(
      perms
        .check_net_connect(&("any.example.com", Some(80)), "api()")
        .is_ok()
    );
    // But the listen deny still applies — the connect allow does not
    // grant inbound capability.
    assert!(
      perms
        .check_net_listen(&("0.0.0.0", Some(22)), "api()")
        .is_err()
    );
  }

  #[test]
  fn test_check_net_directional_wildcard_host() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_connect: Some(svec!["*.example.com"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    assert!(
      perms
        .check_net_connect(&("foo.example.com", None), "api()")
        .is_ok()
    );
    assert!(
      perms
        .check_net_connect(&("bar.example.com", Some(443)), "api()")
        .is_ok()
    );
    // An unrelated domain must NOT be granted.
    assert!(
      perms
        .check_net_connect(&("other.com", None), "api()")
        .is_err()
    );
  }

  #[test]
  fn test_check_net_directional_specific_port() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_listen: Some(svec!["127.0.0.1:8080"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    assert!(
      perms
        .check_net_listen(&("127.0.0.1", Some(8080)), "api()")
        .is_ok()
    );
    // Wrong port must be denied.
    assert!(
      perms
        .check_net_listen(&("127.0.0.1", Some(8081)), "api()")
        .is_err()
    );
  }

  #[test]
  fn test_query_net_directional_flags_independent_of_legacy() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_connect: Some(svec!["deno.land"]),
        allow_net_listen: Some(svec!["deno.land"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    // Direction-specific descriptors reflect their own permission grants.
    assert_eq!(
      perms.query_net_connect(Some("deno.land")).unwrap(),
      PermissionState::Granted
    );
    assert_eq!(
      perms.query_net_listen(Some("deno.land")).unwrap(),
      PermissionState::Granted
    );
    // The legacy `name: "net"` descriptor operates on the legacy `net`
    // permission field only (which is empty here), so it returns Prompt.
    // Code using directional permissions should query the matching
    // directional descriptor instead of `name: "net"`.
    assert_eq!(
      perms.query_net(Some("deno.land")).unwrap(),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_query_net_with_partial_directional() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        // Only connect granted — listen is not.
        allow_net_connect: Some(svec!["deno.land"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    assert_eq!(
      perms.query_net_connect(Some("deno.land")).unwrap(),
      PermissionState::Granted
    );
    assert_eq!(
      perms.query_net_listen(Some("deno.land")).unwrap(),
      PermissionState::Prompt
    );
    // The legacy net field is empty.
    assert_eq!(
      perms.query_net(Some("deno.land")).unwrap(),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_legacy_allow_net_satisfies_directional_checks() {
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        // Legacy flag.
        allow_net: Some(svec!["deno.land", "127.0.0.1:8080"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    // Both connect and listen succeed against the legacy allow list — the
    // CLI mutual-exclusion check guarantees the directional fields are
    // empty in legacy mode, so the directional check dispatches into the
    // legacy `net` permission.
    assert!(
      perms
        .check_net_connect(&("deno.land", None), "api()")
        .is_ok()
    );
    assert!(
      perms
        .check_net_listen(&("127.0.0.1", Some(8080)), "api()")
        .is_ok()
    );
    // And a host not on the legacy allow list still errs in both
    // directions.
    assert!(
      perms
        .check_net_connect(&("evil.com", None), "api()")
        .is_err()
    );
    assert!(
      perms
        .check_net_listen(&("evil.com", None), "api()")
        .is_err()
    );
  }

  #[test]
  fn test_query_net_connect_denied_reports_denied() {
    // Regression: in directional mode the legacy `net` permission is empty, so
    // a naive "more permissive of legacy/directional" fold would mask a hard
    // deny as `Prompt` (legacy empty -> Prompt outranks directional Denied).
    // `query` must agree with `check`/`request` and report `Denied`.
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        deny_net_connect: Some(svec!["evil.com"]),
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    // query agrees with enforcement: denied host is `Denied`, not `Prompt`.
    assert_eq!(
      perms.query_net_connect(Some("evil.com")).unwrap(),
      PermissionState::Denied
    );
    assert!(
      perms
        .check_net_connect(&("evil.com", None), "api()")
        .is_err()
    );
    // A host that is neither allowed nor denied still prompts.
    assert_eq!(
      perms.query_net_connect(Some("good.com")).unwrap(),
      PermissionState::Prompt
    );
    // The deny is connect-only; the listen direction is unaffected.
    assert_eq!(
      perms.query_net_listen(Some("evil.com")).unwrap(),
      PermissionState::Prompt
    );
  }

  #[test]
  fn test_child_permissions_directional_no_escalation() {
    // A worker's single `net` arg must clamp against BOTH directions of a
    // directional parent and must not leak into the child's legacy `net`
    // field (which would re-enable the direction the parent split off).
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;

    // Parent allows connect AND listen to deno.land.
    let parent = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_connect: Some(svec!["deno.land"]),
        allow_net_listen: Some(svec!["deno.land"]),
        ..Default::default()
      },
    )
    .unwrap();
    let parent = PermissionsContainer::new(Arc::new(parser.clone()), parent);

    // `net: ["deno.land"]` is permitted because the parent grants both
    // directions for that host.
    let child = parent
      .create_child_permissions(ChildPermissionsArg {
        net: ChildUnaryPermissionArg::GrantedList(svec!["deno.land"]),
        ..ChildPermissionsArg::none()
      })
      .unwrap();
    {
      let inner = child.inner.lock();
      // Legacy `net` must stay empty in directional mode — the dispatch keys
      // off the directional fields, so a populated legacy field would bypass
      // the split.
      assert!(inner.net.is_empty());
      assert!(inner.net_directional_active());
    }
    let mut child = child;
    assert!(
      child
        .check_net_connect(&("deno.land", None), "api()")
        .is_ok()
    );
    assert!(
      child
        .check_net_listen(&("deno.land", None), "api()")
        .is_ok()
    );

    // Now a parent that only allows the connect direction.
    let connect_only = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_connect: Some(svec!["deno.land"]),
        ..Default::default()
      },
    )
    .unwrap();
    let connect_only =
      PermissionsContainer::new(Arc::new(parser.clone()), connect_only);
    // `net: ["deno.land"]` would require the listen direction too, which the
    // parent does not have — this must be rejected as an escalation rather
    // than silently granting inbound capability.
    assert!(
      connect_only
        .create_child_permissions(ChildPermissionsArg {
          net: ChildUnaryPermissionArg::GrantedList(svec!["deno.land"]),
          ..ChildPermissionsArg::none()
        })
        .is_err()
    );
  }

  #[test]
  fn test_clean_run_env_from_options_and_inherited_by_workers() {
    let parser = TestPermissionDescriptorParser;
    // Off by default, including for `allow_all` and `none`.
    let perms =
      Permissions::from_options(&parser, &Default::default()).unwrap();
    let perms = PermissionsContainer::new(
      Arc::new(TestPermissionDescriptorParser),
      perms,
    );
    assert_eq!(perms.clean_run_env(), None);
    assert_eq!(
      PermissionsContainer::allow_all(Arc::new(TestPermissionDescriptorParser))
        .clean_run_env(),
      None
    );

    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_run: Some(svec![]),
        clean_run_env: Some(svec!["GIT_DIR", "MY_APP_*"]),
        ..Default::default()
      },
    )
    .unwrap();
    let perms = PermissionsContainer::new(
      Arc::new(TestPermissionDescriptorParser),
      perms,
    );
    assert_eq!(perms.clean_run_env(), Some(svec!["GIT_DIR", "MY_APP_*"]));
    // A worker spawns under its parent's rule, whatever it is granted.
    let worker = perms
      .create_child_permissions(ChildPermissionsArg::none())
      .unwrap();
    assert_eq!(worker.clean_run_env(), Some(svec!["GIT_DIR", "MY_APP_*"]));
    assert_eq!(
      perms.deep_clone_without_prompt().clean_run_env(),
      Some(svec!["GIT_DIR", "MY_APP_*"])
    );

    // An empty list is on, with nothing passed through.
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        clean_run_env: Some(vec![]),
        ..Default::default()
      },
    )
    .unwrap();
    assert_eq!(
      PermissionsContainer::new(
        Arc::new(TestPermissionDescriptorParser),
        perms
      )
      .clean_run_env(),
      Some(vec![])
    );
  }

  #[test]
  fn test_clean_run_env_options_deserialize_without_the_field() {
    // Options serialized before the field existed (a compiled program's
    // metadata) read as off.
    let mut value =
      serde_json::to_value(PermissionsOptions::default()).unwrap();
    value.as_object_mut().unwrap().remove("clean_run_env");
    let options: PermissionsOptions = serde_json::from_value(value).unwrap();
    assert_eq!(options.clean_run_env, None);
  }

  #[test]
  fn test_legacy_net_request_cannot_switch_out_of_directional() {
    // Regression: the model used to be read from which fields were populated,
    // so a granted prompt for the legacy `name: "net"` filled the legacy field
    // and switched every check back to it, dropping `--deny-net-connect`.
    set_prompter(Box::new(TestPrompter));
    let prompt_value = PERMISSION_PROMPT_STUB_VALUE_SETTER.lock();
    prompt_value.set(true);
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_net_listen: Some(svec!["127.0.0.1"]),
        deny_net_connect: Some(svec!["evil.com"]),
        prompt: true,
        ..Default::default()
      },
    )
    .unwrap();
    let mut perms = PermissionsContainer::new(Arc::new(parser), perms);
    // No prompt: the legacy field grants nothing under the directional flags.
    assert_eq!(
      perms.request_net(Some("evil.com")).unwrap(),
      PermissionState::Prompt
    );
    assert!(perms.inner.lock().net_directional_active());
    assert!(
      perms
        .check_net_connect(&("evil.com", Some(443)), "api()")
        .is_err()
    );
    // A directional prompt still works, and keeps the model.
    assert_eq!(
      perms.request_net_listen(Some("0.0.0.0:8080")).unwrap(),
      PermissionState::Granted
    );
    assert!(perms.inner.lock().net_directional_active());
    assert!(
      perms
        .check_net_connect(&("evil.com", Some(443)), "api()")
        .is_err()
    );
  }

  #[test]
  fn test_allow_all_net_stays_legacy() {
    // `--allow-all` populates all three net fields (net, net_connect,
    // net_listen). It must NOT count as directional mode, otherwise `-A` would
    // route through the directional model and a spawned worker would lose its
    // legacy `net` grant (e.g. `query({name: "net"})` would report prompt).
    set_prompter(Box::new(TestPrompter));
    let parser = TestPermissionDescriptorParser;
    let perms = Permissions::allow_all();
    assert!(!perms.net_directional_active());
    let parent = PermissionsContainer::new(Arc::new(parser.clone()), perms);

    // A worker inheriting net keeps the legacy `net` field populated.
    let child = parent
      .create_child_permissions(ChildPermissionsArg {
        net: ChildUnaryPermissionArg::Inherit,
        ..ChildPermissionsArg::none()
      })
      .unwrap();
    {
      let inner = child.inner.lock();
      assert!(!inner.net.is_empty());
      assert!(!inner.net_directional_active());
    }
    assert_eq!(
      child.query_net(Some("example.com")).unwrap(),
      PermissionState::Granted
    );
    let mut child = child;
    assert!(
      child
        .check_net_connect(&("example.com", Some(443)), "api()")
        .is_ok()
    );
    assert!(
      child
        .check_net_listen(&("0.0.0.0", Some(8080)), "api()")
        .is_ok()
    );
  }

  #[test]
  fn localhost_subdomains() {
    for host in [
      "app.localhost",
      "a.b.localhost",
      "App.LocalHost",
      "x.localhost.",
    ] {
      assert!(is_localhost_subdomain(host), "{host}");
    }
    for host in [
      "localhost",
      "localhost.",
      ".localhost",
      "localhost.com",
      "notlocalhost",
      "example.com",
    ] {
      assert!(!is_localhost_subdomain(host), "{host}");
    }
  }
}
