// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::cell::Cell;
use std::cell::RefCell;
use std::ffi::CString;
use std::ffi::c_int;
use std::rc::Rc;

use deno_core::GarbageCollected;
use deno_core::OpState;
use deno_core::op2;
use deno_core::v8;
use deno_core::v8_static_strings;
use deno_permissions::OpenAccessKind;
use deno_permissions::PermissionsContainer;
use rusqlite::Connection;
use rusqlite::backup;
use rusqlite::ffi as libsqlite3_sys;

use super::DatabaseSync;
use super::SqliteError;
use super::statement::check_error_code;
use super::statement::check_error_code2;
use super::validators;

pub struct BackupJob {
  src_conn: Rc<RefCell<Option<Connection>>>,
  dst_conn: RefCell<Option<Connection>>,
  raw_backup: Cell<Option<*mut libsqlite3_sys::sqlite3_backup>>,
  rate: i32,
}

// SAFETY: we're sure this can be GCed
unsafe impl GarbageCollected for BackupJob {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"BackupJob"
  }
}

impl BackupJob {
  fn finish_inner(&self) {
    if let Some(ptr) = self.raw_backup.take() {
      // SAFETY: `ptr` was created by `sqlite3_backup_init` and has not been
      // finished yet; `dst_conn` is still alive.
      unsafe {
        libsqlite3_sys::sqlite3_backup_finish(ptr);
      }
    }
    let _ = self.dst_conn.borrow_mut().take();
  }
}

impl Drop for BackupJob {
  fn drop(&mut self) {
    self.finish_inner();
  }
}

#[op2(reentrant)]
#[cppgc]
pub fn op_node_database_backup_init<'a>(
  state: Rc<RefCell<OpState>>,
  scope: &mut v8::PinScope<'a, '_>,
  #[cppgc] source_db: &DatabaseSync,
  #[string] path: &str,
  options: v8::Local<'a, v8::Value>,
) -> Result<BackupJob, SqliteError> {
  if source_db.conn.borrow().is_none() {
    return Err(SqliteError::AlreadyClosed);
  }
  let options = BackupOptions::from_value(scope, options)?;
  let src_conn_ref = source_db.conn.borrow();
  let src_conn = src_conn_ref.as_ref().ok_or(SqliteError::AlreadyClosed)?;
  let checked_path = {
    let mut state = state.borrow_mut();
    let permissions = state.borrow_mut::<PermissionsContainer>();
    permissions.check_open(
      Cow::Borrowed(std::path::Path::new(path)),
      OpenAccessKind::Write,
      Some("node:sqlite.backup"),
    )?
  };

  let dst_conn = Connection::open(checked_path).map_err(|e| match e {
    rusqlite::Error::SqliteFailure(err, Some(msg)) => {
      let message = if err.extended_code == rusqlite::ffi::SQLITE_CANTOPEN {
        "unable to open database file".to_string()
      } else {
        msg
      };
      SqliteError::SqliteSysError {
        message: message.clone(),
        errstr: message,
        errcode: err.extended_code as _,
      }
    }
    other_err => SqliteError::from(other_err),
  })?;

  let source_c = CString::new(options.source)?;
  let target_c = CString::new(options.target)?;

  // SAFETY: both handles are valid open connections.
  let raw_backup = unsafe {
    let dst_handle = dst_conn.handle();
    let src_handle = src_conn.handle();
    let ptr = libsqlite3_sys::sqlite3_backup_init(
      dst_handle,
      target_c.as_ptr(),
      src_handle,
      source_c.as_ptr(),
    );
    if ptr.is_null() {
      let err_code = libsqlite3_sys::sqlite3_errcode(dst_handle);
      check_error_code(err_code, dst_handle)?;
      return Err(SqliteError::SqliteSysError {
        message: "unable to initialize backup".to_string(),
        errstr: "unable to initialize backup".to_string(),
        errcode: libsqlite3_sys::SQLITE_ERROR as _,
      });
    }
    ptr
  };

  Ok(BackupJob {
    src_conn: Rc::clone(&source_db.conn),
    dst_conn: RefCell::new(Some(dst_conn)),
    raw_backup: Cell::new(Some(raw_backup)),
    rate: options.rate,
  })
}

#[op2]
#[serde]
pub fn op_node_database_backup_step(
  #[cppgc] job: &BackupJob,
) -> Result<(bool, bool, i32, i32), SqliteError> {
  if job.src_conn.borrow().is_none() {
    return Err(SqliteError::AlreadyClosed);
  }
  let ptr = job.raw_backup.get().ok_or(SqliteError::AlreadyClosed)?;
  // SAFETY: `ptr` is valid while `dst_conn` and `src_conn` are open.
  let r = unsafe { libsqlite3_sys::sqlite3_backup_step(ptr, job.rate) };
  // SAFETY: `ptr` is a valid backup handle.
  let (total_pages, remaining_pages) = unsafe {
    (
      libsqlite3_sys::sqlite3_backup_pagecount(ptr),
      libsqlite3_sys::sqlite3_backup_remaining(ptr),
    )
  };
  match r {
    libsqlite3_sys::SQLITE_DONE => {
      Ok((true, false, total_pages, remaining_pages))
    }
    libsqlite3_sys::SQLITE_OK => {
      Ok((false, false, total_pages, remaining_pages))
    }
    libsqlite3_sys::SQLITE_BUSY | libsqlite3_sys::SQLITE_LOCKED => {
      Ok((false, true, total_pages, remaining_pages))
    }
    other => {
      check_error_code2(other)?;
      unreachable!()
    }
  }
}

#[op2(fast)]
pub fn op_node_database_backup_finish(#[cppgc] job: &BackupJob) {
  job.finish_inner();
}

const DEFAULT_BACKUP_RATE: c_int = 100;

struct BackupOptions<'a> {
  source: String,
  target: String,
  rate: i32,
  progress: Option<v8::Local<'a, v8::Function>>,
}

impl<'a> Default for BackupOptions<'a> {
  fn default() -> Self {
    BackupOptions {
      source: "main".to_string(),
      target: "main".to_string(),
      rate: DEFAULT_BACKUP_RATE,
      progress: None,
    }
  }
}

impl<'a> BackupOptions<'a> {
  fn from_value(
    scope: &mut v8::PinScope<'a, '_>,
    value: v8::Local<'a, v8::Value>,
  ) -> Result<Self, validators::Error> {
    let mut options = BackupOptions::default();

    if value.is_undefined() {
      return Ok(options);
    }

    let Ok(obj) = v8::Local::<v8::Object>::try_from(value) else {
      return Err(validators::Error::InvalidArgType(
        "The \"options\" argument must be an object.".into(),
      ));
    };

    v8_static_strings! {
      SOURCE_STRING = "source",
      TARGET_STRING = "target",
      RATE_STRING = "rate",
      PROGRESS_STRING = "progress",
    }

    let source_string = SOURCE_STRING.v8_string(scope).unwrap();
    if let Some(source_val) = obj.get(scope, source_string.into())
      && !source_val.is_undefined()
    {
      let source_str =
        v8::Local::<v8::String>::try_from(source_val).map_err(|_| {
          validators::Error::InvalidArgType(
            "The \"options.source\" argument must be a string.".into(),
          )
        })?;
      options.source = source_str.to_rust_string_lossy(scope);
    }

    let target_string = TARGET_STRING.v8_string(scope).unwrap();
    if let Some(target_val) = obj.get(scope, target_string.into())
      && !target_val.is_undefined()
    {
      let target_str =
        v8::Local::<v8::String>::try_from(target_val).map_err(|_| {
          validators::Error::InvalidArgType(
            "The \"options.target\" argument must be a string.".into(),
          )
        })?;
      options.target = target_str.to_rust_string_lossy(scope);
    }

    let rate_string = RATE_STRING.v8_string(scope).unwrap();
    if let Some(rate_val) = obj.get(scope, rate_string.into())
      && !rate_val.is_undefined()
    {
      let rate_int = v8::Local::<v8::Integer>::try_from(rate_val)
        .map_err(|_| {
          validators::Error::InvalidArgType(
            "The \"options.rate\" argument must be an integer.".into(),
          )
        })?
        .value();

      options.rate = i32::try_from(rate_int).map_err(|_| {
        validators::Error::InvalidArgType(
          "The \"options.rate\" argument must be an integer.".into(),
        )
      })?;
    }

    let progress_string = PROGRESS_STRING.v8_string(scope).unwrap();
    if let Some(progress_val) = obj.get(scope, progress_string.into())
      && !progress_val.is_undefined()
    {
      let progress_fn = v8::Local::<v8::Function>::try_from(progress_val)
        .map_err(|_| {
          validators::Error::InvalidArgType(
            "The \"options.progress\" argument must be a function.".into(),
          )
        })?;
      options.progress = Some(progress_fn);
    }

    Ok(options)
  }
}

#[op2(reentrant, stack_trace)]
#[smi]
pub fn op_node_database_backup<'a>(
  state: Rc<RefCell<OpState>>,
  scope: &mut v8::PinScope<'a, '_>,
  #[cppgc] source_db: &DatabaseSync,
  #[string] path: &str,
  options: v8::Local<'a, v8::Value>,
) -> Result<Option<i32>, SqliteError> {
  use rusqlite::backup::StepResult::Busy;
  use rusqlite::backup::StepResult::Done;
  use rusqlite::backup::StepResult::Locked;
  use rusqlite::backup::StepResult::More;

  if source_db.conn.borrow().is_none() {
    return Err(SqliteError::AlreadyClosed);
  }
  let options = BackupOptions::from_value(scope, options)?;
  let src_conn_ref = source_db.conn.borrow();
  let src_conn = src_conn_ref.as_ref().ok_or(SqliteError::AlreadyClosed)?;
  let checked_path = {
    let mut state = state.borrow_mut();
    let permissions = state.borrow_mut::<PermissionsContainer>();
    permissions.check_open(
      Cow::Borrowed(std::path::Path::new(path)),
      OpenAccessKind::Write,
      Some("node:sqlite.backup"),
    )?
  };

  let mut dst_conn = Connection::open(checked_path).map_err(|e| match e {
    rusqlite::Error::SqliteFailure(err, Some(msg)) => {
      let message = if err.extended_code == rusqlite::ffi::SQLITE_CANTOPEN {
        "unable to open database file".to_string()
      } else {
        msg
      };
      SqliteError::SqliteSysError {
        message: message.clone(),
        errstr: message,
        errcode: err.extended_code as _,
      }
    }
    other_err => SqliteError::from(other_err),
  })?;
  let backup = backup::Backup::new_with_names(
    src_conn,
    options.source.as_str(),
    &mut dst_conn,
    options.target.as_str(),
  )?;

  v8_static_strings! {
    TOTAL_PAGES_STRING = "totalPages",
    REMAINING_PAGES_STRING = "remainingPages",
  }

  loop {
    let step_result = backup.step(options.rate)?;
    if let Some(progress_fn) = options.progress {
      let progress = backup.progress();
      if progress.remaining != 0 {
        let js_progress_obj = v8::Object::new(scope);
        let total_pages_string = TOTAL_PAGES_STRING.v8_string(scope).unwrap();
        let remaining_pages_string =
          REMAINING_PAGES_STRING.v8_string(scope).unwrap();

        let total_pages_js = v8::Integer::new(scope, progress.pagecount);
        let remaining_pages_js = v8::Integer::new(scope, progress.remaining);
        js_progress_obj.set(
          scope,
          total_pages_string.into(),
          total_pages_js.into(),
        );
        js_progress_obj.set(
          scope,
          remaining_pages_string.into(),
          remaining_pages_js.into(),
        );

        let recv = v8::null(scope).into();
        let res = progress_fn.call(scope, recv, &[js_progress_obj.into()]);
        if res.is_none() {
          // JS exception occurred in progress callback
          return Ok(None);
        }
      }
    }
    match step_result {
      Done => return Ok(Some(backup.progress().pagecount)),
      More | Busy | Locked | _ => continue,
    }
  }
}
