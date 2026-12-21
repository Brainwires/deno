// Copyright 2018-2026 the Deno authors. MIT license.

mod backup;
mod database;
mod lru_cache;
mod session;
mod sql_tag_store;
mod statement;
mod validators;
mod virtual_table;

pub use backup::op_node_database_backup;
pub use backup::op_node_database_backup_finish;
pub use backup::op_node_database_backup_init;
pub use backup::op_node_database_backup_step;
pub use database::DatabaseSync;
pub use database::DatabaseSyncLimits;
pub use database::op_node_sqlite_set_query_trace;
pub use database::op_node_sqlite_total_changes;
pub use session::Session;
pub use sql_tag_store::SQLTagStore;
pub use statement::StatementSync;
pub use statement::op_node_sqlite_statement_info;

deno_core::extension!(
  deno_node_sqlite,
  ops = [
    op_node_database_backup,
    op_node_database_backup_init,
    op_node_database_backup_step,
    op_node_database_backup_finish,
    op_node_sqlite_set_query_trace,
    op_node_sqlite_statement_info,
    op_node_sqlite_total_changes,
  ],
  objects = [
    DatabaseSync,
    DatabaseSyncLimits,
    Session,
    SQLTagStore,
    StatementSync,
  ],
);

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum SqliteError {
  #[class(inherit)]
  #[error(transparent)]
  #[property("code" = self.code())]
  Permission(#[from] deno_permissions::PermissionCheckError),
  #[class(generic)]
  #[error(transparent)]
  #[property("code" = self.code())]
  SqliteError(rusqlite::Error),
  #[class(generic)]
  #[error("{message}")]
  #[property("code" = self.code())]
  #[property("errstr" = self.errstr())]
  SqliteSysError {
    message: String,
    errstr: String,
    #[property]
    errcode: f64,
  },
  #[class(generic)]
  #[error("Database is already in use")]
  #[property("code" = self.code())]
  InUse,
  #[class(generic)]
  #[error("Failed to load SQLite extension: {0}")]
  #[property("code" = self.code())]
  LoadExensionFailed(String),
  #[class(generic)]
  #[error("Failed to bind parameter. {0}")]
  #[property("code" = self.code())]
  FailedBind(&'static str),
  #[class(type)]
  #[error("Provided value cannot be bound to SQLite parameter {0}.")]
  #[property("code" = self.code())]
  InvalidBindType(i32),
  #[class(type)]
  #[error("{0}")]
  #[property("code" = self.code())]
  InvalidBindValue(&'static str),
  #[class(generic)]
  #[error(
    "Cannot create bare named parameter '{0}' because of conflicting names '{1}' and '{2}'."
  )]
  #[property("code" = self.code())]
  DuplicateNamedParameter(String, String, String),
  #[class(generic)]
  #[error("Unknown named parameter '{0}'")]
  #[property("code" = self.code())]
  UnknownNamedParameter(String),
  #[class(generic)]
  #[error("unknown column type")]
  #[property("code" = self.code())]
  UnknownColumnType,
  #[class(generic)]
  #[error("failed to get SQL")]
  #[property("code" = self.code())]
  GetSqlFailed,
  #[class(generic)]
  #[error("database is not open")]
  #[property("code" = self.code())]
  AlreadyClosed,
  #[class(generic)]
  #[error("database is already open")]
  #[property("code" = self.code())]
  AlreadyOpen,
  #[class(generic)]
  #[error("failed to create session")]
  #[property("code" = self.code())]
  SessionCreateFailed,
  #[class(generic)]
  #[error("failed to retrieve changeset")]
  #[property("code" = self.code())]
  SessionChangesetFailed,
  #[class(generic)]
  #[error("session is not open")]
  #[property("code" = self.code())]
  SessionClosed,
  #[class(generic)]
  #[error("session is currently in use")]
  #[property("code" = self.code())]
  SessionInUse,
  #[class(generic)]
  #[error("session cannot be closed while in a callback")]
  #[property("code" = self.code())]
  SessionInCallback,
  #[class(type)]
  #[error("Illegal constructor")]
  #[property("code" = self.code())]
  InvalidConstructor,
  #[class(generic)]
  #[error("Expanded SQL text would exceed configured limits")]
  #[property("code" = self.code())]
  InvalidExpandedSql,
  #[class(range)]
  #[error("Value is too large to be represented as a JavaScript number: {0}")]
  #[property("code" = self.code())]
  NumberTooLarge(i64),
  #[class(type)]
  #[error("Invalid callback: {0}")]
  #[property("code" = self.code())]
  InvalidCallback(&'static str),
  #[class(type)]
  #[error("String contains a null byte: {0}")]
  #[property("code" = self.code())]
  FromNullError(#[from] std::ffi::NulError),
  #[class(type)]
  #[error("FromUtf8Error: {0}")]
  #[property("code" = self.code())]
  FromUtf8Error(#[from] std::str::Utf8Error),
  #[class(inherit)]
  #[error(transparent)]
  #[property("code" = self.code())]
  Validation(#[from] validators::Error),
  #[class(generic)]
  #[error("statement has been finalized")]
  #[property("code" = self.code())]
  StatementFinalized,
  #[class(generic)]
  #[error("database cannot be closed while in a callback")]
  #[property("code" = self.code())]
  ActiveCallback,
  #[class(generic)]
  #[error("database cannot be deserialized while in a callback")]
  #[property("code" = self.code())]
  ActiveCallbackDeserialize,
  #[class(generic)]
  #[error("database cannot be accessed from an authorizer callback")]
  #[property("code" = self.code())]
  InAuthorizerCallback,
  #[class(generic)]
  #[error("statement is already being executed")]
  #[property("code" = self.code())]
  StatementExecuting,
  #[class(generic)]
  #[error("extension loading is not allowed")]
  #[property("code" = self.code())]
  LoadExtensionNotAllowed,
  #[class(generic)]
  #[error(
    "Cannot enable extension loading because it was disabled at database creation."
  )]
  #[property("code" = self.code())]
  LoadExtensionDisabledAtCreation,
  #[class(generic)]
  #[error(
    "Cannot raise the \"attach\" limit: ATTACH DATABASE is disabled without full permissions for the database path."
  )]
  #[property("code" = self.code())]
  AttachLimitDenied,
  #[class(generic)]
  #[error("Cannot create a string longer than 0x1fffffe8 characters")]
  #[property("code" = self.code())]
  StringTooLong,
  #[class(generic)]
  #[error(
    "The \"buffer\" argument was resized or detached while reading options"
  )]
  #[property("code" = self.code())]
  BufferResized,
}

/// An error SQLite itself reported carries its extended result code and that
/// code's description, as Node's `errcode` / `errstr`, whichever API raised
/// it (`exec()` and `prepare()` go through rusqlite).
impl From<rusqlite::Error> for SqliteError {
  fn from(err: rusqlite::Error) -> Self {
    match err {
      rusqlite::Error::SqliteFailure(failure, message) => {
        let errcode = failure.extended_code;
        // SAFETY: sqlite3_errstr returns a static, NUL-terminated string for
        // any result code.
        let errstr = unsafe {
          std::ffi::CStr::from_ptr(rusqlite::ffi::sqlite3_errstr(errcode))
        }
        .to_string_lossy()
        .into_owned();
        Self::SqliteSysError {
          message: message.unwrap_or_else(|| errstr.clone()),
          errstr,
          errcode: errcode as f64,
        }
      }
      other => Self::SqliteError(other),
    }
  }
}

#[derive(Debug, PartialEq, Eq)]
#[allow(non_camel_case_types, reason = "matches Node.js error code naming")]
enum ErrorCode {
  ERR_SQLITE_ERROR,
  ERR_ILLEGAL_CONSTRUCTOR,
  ERR_INVALID_STATE,
  ERR_OUT_OF_RANGE,
  ERR_LOAD_SQLITE_EXTENSION,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_ACCESS_DENIED,
  ERR_STRING_TOO_LONG,
}

impl std::fmt::Display for ErrorCode {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}", self.as_str())
  }
}

impl ErrorCode {
  pub fn as_str(&self) -> &str {
    match self {
      Self::ERR_SQLITE_ERROR => "ERR_SQLITE_ERROR",
      Self::ERR_ILLEGAL_CONSTRUCTOR => "ERR_ILLEGAL_CONSTRUCTOR",
      Self::ERR_INVALID_ARG_TYPE => "ERR_INVALID_ARG_TYPE",
      Self::ERR_INVALID_ARG_VALUE => "ERR_INVALID_ARG_VALUE",
      Self::ERR_INVALID_STATE => "ERR_INVALID_STATE",
      Self::ERR_OUT_OF_RANGE => "ERR_OUT_OF_RANGE",
      Self::ERR_LOAD_SQLITE_EXTENSION => "ERR_LOAD_SQLITE_EXTENSION",
      Self::ERR_ACCESS_DENIED => "ERR_ACCESS_DENIED",
      Self::ERR_STRING_TOO_LONG => "ERR_STRING_TOO_LONG",
    }
  }
}

impl From<ErrorCode> for deno_error::PropertyValue {
  fn from(code: ErrorCode) -> Self {
    deno_error::PropertyValue::from(code.as_str().to_string())
  }
}

impl SqliteError {
  fn errstr(&self) -> String {
    match self {
      Self::SqliteSysError { errstr, .. } => errstr.clone(),
      _ => unreachable!(),
    }
  }

  fn code(&self) -> ErrorCode {
    match self {
      Self::InvalidConstructor => ErrorCode::ERR_ILLEGAL_CONSTRUCTOR,
      Self::InvalidBindType(_) => ErrorCode::ERR_INVALID_ARG_TYPE,
      Self::InvalidBindValue(_) | Self::FromNullError(_) => {
        ErrorCode::ERR_INVALID_ARG_VALUE
      }
      Self::FailedBind(_)
      | Self::UnknownNamedParameter(_)
      | Self::DuplicateNamedParameter(..)
      | Self::AlreadyClosed
      | Self::InUse
      | Self::AlreadyOpen
      | Self::StatementFinalized
      | Self::ActiveCallback
      | Self::ActiveCallbackDeserialize
      | Self::InAuthorizerCallback
      | Self::StatementExecuting
      | Self::SessionInUse
      | Self::SessionInCallback
      | Self::LoadExtensionNotAllowed
      | Self::LoadExtensionDisabledAtCreation
      | Self::BufferResized => ErrorCode::ERR_INVALID_STATE,
      Self::NumberTooLarge(_) => ErrorCode::ERR_OUT_OF_RANGE,
      Self::LoadExensionFailed(_) => ErrorCode::ERR_LOAD_SQLITE_EXTENSION,
      Self::AttachLimitDenied => ErrorCode::ERR_ACCESS_DENIED,
      Self::StringTooLong => ErrorCode::ERR_STRING_TOO_LONG,
      _ => ErrorCode::ERR_SQLITE_ERROR,
    }
  }
}

/// Throw a `SqliteError` directly on V8 using `obj.set("code", ...)` so that
/// any `Error.prototype.code` setter runs with Node.js-compatible semantics
/// (e.g. closing the database from an error setter during `run()` / `get()`).
pub(crate) fn throw_sqlite_error(
  scope: &mut deno_core::v8::PinScope<'_, '_>,
  err: &SqliteError,
) {
  use deno_core::v8;
  deno_core::v8_static_strings! {
    CODE = "code",
    ERRCODE = "errcode",
    ERRSTR = "errstr",
  }
  let msg = v8::String::new(scope, &err.to_string()).unwrap();
  let js_err = match err {
    SqliteError::NumberTooLarge(_) => v8::Exception::range_error(scope, msg),
    SqliteError::InvalidBindType(_)
    | SqliteError::InvalidBindValue(_)
    | SqliteError::InvalidConstructor
    | SqliteError::InvalidCallback(_)
    | SqliteError::FromNullError(_)
    | SqliteError::FromUtf8Error(_) => v8::Exception::type_error(scope, msg),
    _ => v8::Exception::error(scope, msg),
  };
  if let Some(obj) = js_err.to_object(scope) {
    v8::tc_scope!(tc_scope, scope);
    if let SqliteError::SqliteSysError {
      errcode, errstr, ..
    } = err
    {
      let errcode_key = ERRCODE.v8_string(tc_scope).unwrap().into();
      let errcode_val = v8::Number::new(tc_scope, *errcode).into();
      let _ = obj.set(tc_scope, errcode_key, errcode_val);
      if tc_scope.has_caught() {
        tc_scope.rethrow();
        return;
      }
      let errstr_key = ERRSTR.v8_string(tc_scope).unwrap().into();
      if let Some(errstr_val) = v8::String::new(tc_scope, errstr) {
        let _ = obj.set(tc_scope, errstr_key, errstr_val.into());
        if tc_scope.has_caught() {
          tc_scope.rethrow();
          return;
        }
      }
    }
    let code_key = CODE.v8_string(tc_scope).unwrap().into();
    let code_val = v8::String::new(tc_scope, err.code().as_str())
      .unwrap()
      .into();
    let _ = obj.set(tc_scope, code_key, code_val);
    if tc_scope.has_caught() {
      tc_scope.rethrow();
      return;
    }
  }
  scope.throw_exception(js_err);
}
