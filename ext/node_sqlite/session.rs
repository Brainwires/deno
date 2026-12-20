// Copyright 2018-2026 the Deno authors. MIT license.

use std::cell::Cell;
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use deno_core::FromV8;
use deno_core::GarbageCollected;
use deno_core::op2;
use deno_core::v8;
use deno_core::v8_static_strings;
use rusqlite::ffi;

use super::SqliteError;
use super::validators;

#[derive(Default)]
pub struct SessionOptions {
  pub table: Option<String>,
  pub db: Option<String>,
}

impl FromV8<'_> for SessionOptions {
  type Error = validators::Error;

  fn from_v8(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<v8::Value>,
  ) -> Result<Self, validators::Error> {
    use validators::Error;

    if value.is_undefined() {
      return Ok(SessionOptions::default());
    }

    let obj = v8::Local::<v8::Object>::try_from(value).map_err(|_| {
      Error::InvalidArgType(
        "The \"options\" argument must be an object.".into(),
      )
    })?;

    let mut options = SessionOptions::default();

    v8_static_strings! {
      TABLE_STRING = "table",
      DB_STRING = "db",
    }

    let table_string = TABLE_STRING.v8_string(scope).unwrap();
    if let Some(table_value) = obj.get(scope, table_string.into())
      && !table_value.is_undefined()
    {
      if !table_value.is_string() {
        return Err(Error::InvalidArgType(
          "The \"options.table\" argument must be a string.".into(),
        ));
      }
      let table =
        v8::Local::<v8::String>::try_from(table_value).map_err(|_| {
          Error::InvalidArgType(
            "The \"options.table\" argument must be a string.".into(),
          )
        })?;
      options.table = Some(table.to_rust_string_lossy(scope).to_string());
    }

    let db_string = DB_STRING.v8_string(scope).unwrap();
    if let Some(db_value) = obj.get(scope, db_string.into())
      && !db_value.is_undefined()
    {
      if !db_value.is_string() {
        return Err(Error::InvalidArgType(
          "The \"options.db\" argument must be a string.".into(),
        ));
      }
      let db = v8::Local::<v8::String>::try_from(db_value).map_err(|_| {
        Error::InvalidArgType(
          "The \"options.db\" argument must be a string.".into(),
        )
      })?;
      options.db = Some(db.to_rust_string_lossy(scope).to_string());
    }

    Ok(options)
  }
}

pub struct Session {
  pub(crate) inner: InnerSessionPtr,

  // Hold a reference to the database connection and JS DatabaseSync wrapper so
  // the database stays alive while the session is reachable.
  pub(crate) db: Rc<RefCell<Option<rusqlite::Connection>>>,
  pub(crate) sessions: Rc<RefCell<Vec<InnerSessionPtr>>>,
  pub(crate) authorizer_depth: Rc<Cell<usize>>,
  pub(crate) callback_depth: Rc<Cell<usize>>,
  pub(crate) ignore_next_sqlite_error: Rc<Cell<bool>>,
  pub(crate) in_use: Cell<bool>,
  pub(crate) _db_object: Option<v8::Global<v8::Object>>,
}

pub(crate) type InnerSessionPtr = Rc<Cell<Option<*mut ffi::sqlite3_session>>>;

// SAFETY: we're sure this can be GCed
unsafe impl GarbageCollected for Session {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"Session"
  }
}

impl Drop for Session {
  fn drop(&mut self) {
    // Never delete a session during GC inside a SQLite callback (e.g., an
    // authorizer or trace callback fired from SQLite's pre-update hook while
    // walking the connection's session list). Leave it in `self.sessions` so
    // `DatabaseSync::close()` / `Drop` deletes it safely later.
    if self.callback_depth.get() > 0 || self.in_use.get() {
      return;
    }
    let _ = self.delete();
  }
}

impl Session {
  fn delete(&self) -> Result<(), SqliteError> {
    let ptr = self.inner.take().ok_or(SqliteError::SessionClosed)?;
    let mut sessions = self.sessions.borrow_mut();
    if let Some(pos) = sessions
      .iter()
      .position(|session| Rc::ptr_eq(session, &self.inner))
    {
      sessions.remove(pos);
    }
    if self.db.borrow().is_none() {
      return Ok(());
    }
    // Safety: `ptr` is a valid session. Double free is prevented by taking
    // the pointer from `inner` before deleting it.
    unsafe {
      ffi::sqlite3session_delete(ptr);
    }

    Ok(())
  }
}

#[op2]
impl Session {
  #[constructor]
  #[cppgc]
  fn create(_: bool) -> Session {
    unreachable!()
  }

  // Closes the session.
  #[fast]
  #[undefined]
  fn close(&self) -> Result<(), SqliteError> {
    if self.in_use.get() {
      return Err(SqliteError::SessionInUse);
    }
    if self.db.borrow().is_none() {
      return Err(SqliteError::AlreadyClosed);
    }
    if self.inner.get().is_none() {
      return Err(SqliteError::SessionClosed);
    }
    if self.callback_depth.get() > 0 {
      return Err(SqliteError::SessionInCallback);
    }

    self.delete()
  }

  // Retrieves a changeset containing all changes since the changeset
  // was created. Can be called multiple times.
  //
  // This method is a wrapper around `sqlite3session_changeset()`.
  #[buffer]
  #[reentrant]
  fn changeset(&self) -> Result<Box<[u8]>, SqliteError> {
    if self.in_use.get() {
      return Err(SqliteError::SessionInUse);
    }
    if self.db.borrow().is_none() {
      return Err(SqliteError::AlreadyClosed);
    }
    if self.authorizer_depth.get() > 0 {
      return Err(SqliteError::InAuthorizerCallback);
    }
    let ptr = self.inner.get().ok_or(SqliteError::SessionClosed)?;

    struct InUseGuard<'a>(&'a Cell<bool>);
    impl Drop for InUseGuard<'_> {
      fn drop(&mut self) {
        self.0.set(false);
      }
    }
    self.in_use.set(true);
    let _guard = InUseGuard(&self.in_use);

    session_buffer_op(
      ptr,
      ffi::sqlite3session_changeset,
      &self.ignore_next_sqlite_error,
    )
  }

  // Similar to the method above, but generates a more compact patchset.
  //
  // This method is a wrapper around `sqlite3session_patchset()`.
  #[buffer]
  #[reentrant]
  fn patchset(&self) -> Result<Box<[u8]>, SqliteError> {
    if self.in_use.get() {
      return Err(SqliteError::SessionInUse);
    }
    if self.db.borrow().is_none() {
      return Err(SqliteError::AlreadyClosed);
    }
    if self.authorizer_depth.get() > 0 {
      return Err(SqliteError::InAuthorizerCallback);
    }
    let ptr = self.inner.get().ok_or(SqliteError::SessionClosed)?;

    struct InUseGuard<'a>(&'a Cell<bool>);
    impl Drop for InUseGuard<'_> {
      fn drop(&mut self) {
        self.0.set(false);
      }
    }
    self.in_use.set(true);
    let _guard = InUseGuard(&self.in_use);

    session_buffer_op(
      ptr,
      ffi::sqlite3session_patchset,
      &self.ignore_next_sqlite_error,
    )
  }
}

fn session_buffer_op(
  s: *mut ffi::sqlite3_session,
  f: unsafe extern "C" fn(
    *mut ffi::sqlite3_session,
    *mut i32,
    *mut *mut c_void,
  ) -> i32,
  ignore_next_sqlite_error: &Cell<bool>,
) -> Result<Box<[u8]>, SqliteError> {
  let mut n_buffer = 0;
  let mut p_buffer = std::ptr::null_mut();

  // Safety: `s` is a valid session and the buffer is allocated
  // by sqlite3 and will be freed later.
  let r = unsafe { f(s, &mut n_buffer, &mut p_buffer) };
  if r != ffi::SQLITE_OK {
    if ignore_next_sqlite_error.replace(false) {
      return Ok(Default::default());
    }
    return Err(SqliteError::SessionChangesetFailed);
  }

  if n_buffer == 0 {
    return Ok(Default::default());
  }

  // Safety: n_buffer is the size of the buffer.
  let buffer = unsafe {
    std::slice::from_raw_parts(p_buffer as *const u8, n_buffer as usize)
  }
  .to_vec()
  .into_boxed_slice();

  // Safety: free sqlite allocated buffer, we copied it into the JS buffer.
  unsafe {
    ffi::sqlite3_free(p_buffer);
  }

  Ok(buffer)
}
