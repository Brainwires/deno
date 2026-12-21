// Copyright 2018-2026 the Deno authors. MIT license.

use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

use deno_core::GarbageCollected;
use deno_core::op2;
use deno_core::v8;
use deno_core::v8_static_strings;
use rusqlite::ffi as libsqlite3_sys;

use super::SqliteError;
use super::lru_cache::LRUCache;
use super::statement::InnerStatementPtr;
use super::statement::StatementExecution;
use super::statement::check_error_code;

const MAX_SAFE_JS_INTEGER: i64 = 9_007_199_254_740_991;

struct CachedStatement {
  inner: InnerStatementPtr,
  db: Rc<RefCell<Option<rusqlite::Connection>>>,
  ignore_next_sqlite_error: Rc<Cell<bool>>,
  suppress_trace: Rc<Cell<bool>>,
  is_executing: Cell<bool>,
  had_js_exception: Cell<bool>,
  return_arrays: Cell<bool>,
  use_big_ints: Cell<bool>,
  /// Reassigned from the store's counter whenever the statement is rebound or
  /// reset by `get`/`all`/`run`/`iterate`. A live iterator captures this and
  /// refuses to step once it changes, so it cannot resume over another
  /// caller's bound parameters. Values are drawn from a store-wide sequence
  /// rather than counting up per statement, so that a cache entry evicted and
  /// re-prepared under the same SQL cannot hand a stale iterator a generation
  /// it already recorded.
  iter_generation: Cell<u64>,
}

impl CachedStatement {
  fn is_finalized(&self) -> bool {
    self.inner.get().is_none()
  }

  fn check_error_code_impl(&self, r: i32) -> Result<(), SqliteError> {
    if r != libsqlite3_sys::SQLITE_OK {
      if self.ignore_next_sqlite_error.replace(false) {
        self.had_js_exception.set(true);
        return Ok(());
      }
      let db = self.db.borrow();
      let db = db.as_ref().ok_or(SqliteError::AlreadyClosed)?;
      // SAFETY: `db.handle()` is valid while the connection is borrowed.
      unsafe {
        check_error_code(r, db.handle())?;
      }
    }
    Ok(())
  }

  fn reset(&self) -> Result<(), SqliteError> {
    let raw = self.stmt_ptr()?;
    // SAFETY: `raw` is a valid pointer to a sqlite3_stmt.
    let r = unsafe { libsqlite3_sys::sqlite3_reset(raw) };
    self.check_error_code_impl(r)
  }

  fn clear_bindings(&self) -> Result<(), SqliteError> {
    let raw = self.stmt_ptr()?;
    // SAFETY: `raw` is a valid pointer to a sqlite3_stmt.
    let r = unsafe { libsqlite3_sys::sqlite3_clear_bindings(raw) };
    self.check_error_code_impl(r)
  }

  fn bind_params(
    &self,
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments,
    start_index: usize,
  ) -> Result<(), SqliteError> {
    self.reset()?;
    self.clear_bindings()?;

    let raw = self.stmt_ptr()?;
    let param_count =
      // SAFETY: `raw` is a valid pointer to a sqlite3_stmt.
      unsafe { libsqlite3_sys::sqlite3_bind_parameter_count(raw) };
    let n_params = args.length() as usize - start_index;

    if param_count as usize != n_params {
      return Err(SqliteError::InvalidBindValue(
        "SQLite parameters must be bound using template literal placeholders",
      ));
    }

    for i in 0..n_params {
      let value = args.get((start_index + i) as i32);
      self.bind_value(scope, value, (i + 1) as i32)?;
    }

    Ok(())
  }
}

impl StatementExecution for CachedStatement {
  fn stmt_ptr(&self) -> Result<*mut libsqlite3_sys::sqlite3_stmt, SqliteError> {
    let ptr = self.inner.get();
    match ptr {
      Some(p) => Ok(p),
      None => Err(SqliteError::StatementFinalized),
    }
  }

  fn step(&self) -> Result<bool, SqliteError> {
    let raw = self.stmt_ptr()?;
    // SAFETY: `raw` is a valid pointer to a sqlite3_stmt.
    unsafe {
      let r = libsqlite3_sys::sqlite3_step(raw);
      if r == libsqlite3_sys::SQLITE_DONE {
        return Ok(true);
      }
      if r != libsqlite3_sys::SQLITE_ROW {
        if self.ignore_next_sqlite_error.replace(false) {
          self.had_js_exception.set(true);
          return Ok(true);
        }
        self.check_error_code_impl(r)?;
      }
    }
    Ok(false)
  }

  fn return_arrays(&self) -> bool {
    self.return_arrays.get()
  }

  fn use_big_ints(&self) -> bool {
    self.use_big_ints.get()
  }

  fn check_bind_result(&self, r: i32) -> Result<(), SqliteError> {
    self.check_error_code_impl(r)
  }
}

pub struct SQLTagStore {
  db: Rc<RefCell<Option<rusqlite::Connection>>>,
  statements: Rc<RefCell<Vec<InnerStatementPtr>>>,
  cache: RefCell<LRUCache<String, Rc<CachedStatement>>>,
  capacity: u32,
  return_arrays: bool,
  use_big_ints: bool,
  db_object: v8::Global<v8::Object>,
  authorizer_depth: Rc<Cell<usize>>,
  ignore_next_sqlite_error: Rc<Cell<bool>>,
  suppress_trace: Rc<Cell<bool>>,
  iter_contexts: RefCell<Vec<*mut SQLTagStoreIteratorContext>>,
  /// Monotonic source for `CachedStatement::iter_generation`.
  next_iter_generation: Cell<u64>,
}

struct SQLTagStoreIteratorContext {
  store: *const SQLTagStore,
  store_ref: v8::Global<v8::Value>,
  sql: String,
  expected_generation: u64,
  finished: Cell<bool>,
  finalized_functions: Cell<u8>,
  next_func: RefCell<Option<v8::Weak<v8::Function>>>,
  return_func: RefCell<Option<v8::Weak<v8::Function>>>,
}

impl Drop for SQLTagStore {
  fn drop(&mut self) {
    for ctx_ptr in self.iter_contexts.borrow().iter() {
      // SAFETY: Each pointer was allocated via `Box::into_raw` in `iterate()`
      // and has not been freed yet (freed contexts are removed from the vec).
      unsafe {
        drop(Box::from_raw(*ctx_ptr));
      }
    }
  }
}

fn release_iterator_context(ctx_ptr: *mut SQLTagStoreIteratorContext) {
  // SAFETY: `ctx_ptr` was allocated with `Box::into_raw` in `iterate()` and
  // remains valid until both callback functions have been finalized.
  let ctx = unsafe { &*ctx_ptr };
  let finalized_functions = ctx.finalized_functions.get() + 1;
  ctx.finalized_functions.set(finalized_functions);
  if finalized_functions != 2 {
    return;
  }

  // SAFETY: `ctx.store_ref` keeps the JS wrapper, and therefore this cppgc
  // object, alive until the context is dropped below.
  let store = unsafe { &*ctx.store };
  store
    .iter_contexts
    .borrow_mut()
    .retain(|ptr| *ptr != ctx_ptr);

  // SAFETY: Both callback functions are gone, so no `v8::External` can reach
  // this context again.
  unsafe {
    drop(Box::from_raw(ctx_ptr));
  }
}

// SAFETY: we're sure this can be GCed
unsafe impl GarbageCollected for SQLTagStore {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"SQLTagStore"
  }
}

impl SQLTagStore {
  #[allow(
    clippy::too_many_arguments,
    reason = "shares DatabaseSync interior state handles"
  )]
  pub fn create(
    db: Rc<RefCell<Option<rusqlite::Connection>>>,
    statements: Rc<RefCell<Vec<InnerStatementPtr>>>,
    capacity: u32,
    return_arrays: bool,
    use_big_ints: bool,
    db_object: v8::Global<v8::Object>,
    authorizer_depth: Rc<Cell<usize>>,
    ignore_next_sqlite_error: Rc<Cell<bool>>,
    suppress_trace: Rc<Cell<bool>>,
  ) -> Self {
    SQLTagStore {
      db,
      statements,
      cache: RefCell::new(LRUCache::new(capacity as usize)),
      capacity,
      return_arrays,
      use_big_ints,
      db_object,
      authorizer_depth,
      ignore_next_sqlite_error,
      suppress_trace,
      iter_contexts: RefCell::new(Vec::new()),
      next_iter_generation: Cell::new(0),
    }
  }

  /// Hands out the next generation value for this store, so no iterator
  /// holding an older one can be mistaken for current. The counter wraps, but
  /// only after 2^64 rebinds, by which point no iterator from the previous lap
  /// can still be alive.
  fn bump_iter_generation(&self) -> u64 {
    let generation = self.next_iter_generation.get().wrapping_add(1);
    self.next_iter_generation.set(generation);
    generation
  }

  /// Invalidates any live iterator over `stmt` by moving it to a fresh
  /// generation.
  fn invalidate_iter(&self, stmt: &CachedStatement) {
    stmt.iter_generation.set(self.bump_iter_generation());
  }

  // Parse template literal strings and interpolated values to build
  // SQL query with ? placeholders.
  fn parse_template<'a>(
    scope: &mut v8::PinScope<'a, '_>,
    args: &v8::FunctionCallbackArguments,
  ) -> Result<String, SqliteError> {
    if args.length() < 1 {
      return Err(SqliteError::Validation(
        super::validators::Error::InvalidArgType(
          "First argument must be an array of strings (template literal)."
            .into(),
        ),
      ));
    }

    let first = args.get(0);
    if !first.is_array() {
      return Err(SqliteError::Validation(
        super::validators::Error::InvalidArgType(
          "First argument must be an array of strings (template literal)."
            .into(),
        ),
      ));
    }

    let strings: v8::Local<v8::Array> = first.try_into().unwrap();
    let n_strings = strings.length();
    let n_params = (args.length() - 1) as u32;

    let mut sql = String::new();
    for i in 0..n_strings {
      let str_val = strings
        .get_index(scope, i)
        .ok_or(super::validators::Error::V8Exception)?;
      if !str_val.is_string() {
        return Err(SqliteError::Validation(
          super::validators::Error::InvalidArgType(
            "Template literal parts must be strings.".into(),
          ),
        ));
      }
      sql.push_str(&str_val.to_rust_string_lossy(scope));
      if i < n_params {
        sql.push('?');
      }
    }

    Ok(sql)
  }

  // Prepare or retrieve a cached statement.
  fn prepare_statement<'a>(
    &self,
    scope: &mut v8::PinScope<'a, '_>,
    args: &v8::FunctionCallbackArguments,
  ) -> Result<(String, Rc<CachedStatement>), SqliteError> {
    if self.db.borrow().is_none() {
      return Err(SqliteError::AlreadyClosed);
    }

    let sql = Self::parse_template(scope, args)?;

    {
      let mut cache = self.cache.borrow_mut();
      if let Some(stmt) = cache.get_mut(&sql) {
        if !stmt.is_finalized() {
          if stmt.is_executing.get() {
            return Err(SqliteError::StatementExecuting);
          }
          // Update settings from store
          stmt.return_arrays.set(self.return_arrays);
          stmt.use_big_ints.set(self.use_big_ints);
          // Rebinding for this caller resets the statement out from under any
          // live iterator over the same tagged literal.
          self.invalidate_iter(stmt);
          return Ok((sql, Rc::clone(stmt)));
        }
        // Statement is finalized, remove it
        cache.erase(&sql);
      }
    }

    let raw_stmt = {
      let db = self.db.borrow();
      let db = db.as_ref().ok_or(SqliteError::AlreadyClosed)?;
      // SAFETY: lifetime of the connection is guaranteed by reference counting.
      let raw_handle = unsafe { db.handle() };
      let mut raw_stmt = std::ptr::null_mut();

      // SAFETY: `sql` points to valid memory.
      let r = unsafe {
        libsqlite3_sys::sqlite3_prepare_v2(
          raw_handle,
          sql.as_ptr() as *const _,
          sql.len() as i32,
          &mut raw_stmt,
          std::ptr::null_mut(),
        )
      };
      if r != libsqlite3_sys::SQLITE_OK {
        if self.ignore_next_sqlite_error.replace(false) {
          return Err(super::validators::Error::V8Exception.into());
        }
        check_error_code(r, raw_handle)?;
      }
      raw_stmt
    };

    if raw_stmt.is_null() {
      return Err(SqliteError::InvalidBindValue(
        "SQL template contains no statements",
      ));
    }

    let stmt_cell = Rc::new(Cell::new(Some(raw_stmt)));
    self.statements.borrow_mut().push(stmt_cell.clone());

    let cached_stmt = Rc::new(CachedStatement {
      inner: stmt_cell,
      db: Rc::clone(&self.db),
      ignore_next_sqlite_error: Rc::clone(&self.ignore_next_sqlite_error),
      suppress_trace: Rc::clone(&self.suppress_trace),
      is_executing: Cell::new(false),
      had_js_exception: Cell::new(false),
      return_arrays: Cell::new(self.return_arrays),
      use_big_ints: Cell::new(self.use_big_ints),
      iter_generation: Cell::new(self.bump_iter_generation()),
    });

    self
      .cache
      .borrow_mut()
      .put(sql.clone(), Rc::clone(&cached_stmt));
    Ok((sql, cached_stmt))
  }
}

struct ExecGuard<'a>(&'a Cell<bool>);

impl<'a> ExecGuard<'a> {
  fn acquire(flag: &'a Cell<bool>) -> Result<Self, SqliteError> {
    if flag.get() {
      return Err(SqliteError::StatementExecuting);
    }
    flag.set(true);
    Ok(Self(flag))
  }
}

impl Drop for ExecGuard<'_> {
  fn drop(&mut self) {
    self.0.set(false);
  }
}

struct ResetGuard<'a> {
  stmt: &'a CachedStatement,
  suppress_trace: bool,
  prev_suppress_trace: bool,
}

impl<'a> ResetGuard<'a> {
  fn new(stmt: &'a CachedStatement) -> Self {
    Self {
      stmt,
      suppress_trace: true,
      prev_suppress_trace: stmt.suppress_trace.get(),
    }
  }

  fn finish(mut self) {
    self.suppress_trace = false;
  }
}

impl Drop for ResetGuard<'_> {
  fn drop(&mut self) {
    if self.suppress_trace {
      self.stmt.suppress_trace.set(true);
      let _ = self.stmt.reset();
    } else {
      let _ = self.stmt.reset();
    }
    self.stmt.suppress_trace.set(self.prev_suppress_trace);
  }
}

#[op2]
impl SQLTagStore {
  #[constructor]
  #[cppgc]
  fn new(_: bool) -> Result<SQLTagStore, SqliteError> {
    Err(SqliteError::InvalidConstructor)
  }

  #[reentrant]
  fn get<'a>(
    &self,
    scope: &mut v8::PinScope<'a, '_>,
    #[varargs] args: Option<&v8::FunctionCallbackArguments>,
  ) -> Result<v8::Local<'a, v8::Value>, SqliteError> {
    if self.authorizer_depth.get() > 0 {
      return Err(SqliteError::InAuthorizerCallback);
    }
    let args = args.ok_or(SqliteError::Validation(
      super::validators::Error::InvalidArgType(
        "First argument must be an array of strings (template literal).".into(),
      ),
    ))?;

    let (_, stmt) = match self.prepare_statement(scope, args) {
      Ok(v) => v,
      Err(SqliteError::Validation(super::validators::Error::V8Exception)) => {
        return Ok(v8::undefined(scope).into());
      }
      Err(e) => return Err(e),
    };
    let _exec_guard = ExecGuard::acquire(&stmt.is_executing)?;
    stmt.bind_params(scope, args, 1)?;

    let reset = ResetGuard::new(&stmt);
    stmt.had_js_exception.set(false);
    let entry = match stmt.read_row(scope) {
      Ok(entry) => entry,
      Err(err) => {
        drop(reset);
        drop(_exec_guard);
        crate::throw_sqlite_error(scope, &err);
        return Ok(v8::undefined(scope).into());
      }
    };
    if !stmt.had_js_exception.get() {
      reset.finish();
    }
    let result = entry.unwrap_or_else(|| v8::undefined(scope).into());

    Ok(result)
  }

  #[reentrant]
  fn run<'a>(
    &self,
    scope: &mut v8::PinScope<'a, '_>,
    #[varargs] args: Option<&v8::FunctionCallbackArguments>,
  ) -> Result<v8::Local<'a, v8::Value>, SqliteError> {
    if self.authorizer_depth.get() > 0 {
      return Err(SqliteError::InAuthorizerCallback);
    }
    let args = args.ok_or(SqliteError::Validation(
      super::validators::Error::InvalidArgType(
        "First argument must be an array of strings (template literal).".into(),
      ),
    ))?;

    let (_, stmt) = match self.prepare_statement(scope, args) {
      Ok(v) => v,
      Err(SqliteError::Validation(super::validators::Error::V8Exception)) => {
        return Ok(v8::undefined(scope).into());
      }
      Err(e) => return Err(e),
    };
    let _exec_guard = ExecGuard::acquire(&stmt.is_executing)?;
    stmt.bind_params(scope, args, 1)?;

    let reset = ResetGuard::new(&stmt);
    stmt.had_js_exception.set(false);
    if let Err(err) = stmt.step() {
      drop(reset);
      drop(_exec_guard);
      crate::throw_sqlite_error(scope, &err);
      return Ok(v8::undefined(scope).into());
    }
    if stmt.had_js_exception.get() {
      drop(reset);
      return Ok(v8::undefined(scope).into());
    }
    reset.finish();

    let db = self.db.borrow();
    let db = db.as_ref().ok_or(SqliteError::AlreadyClosed)?;

    v8_static_strings! {
      LAST_INSERT_ROW_ID = "lastInsertRowid",
      CHANGES = "changes",
    }

    let obj = v8::Object::new(scope);

    let last_insert_row_id_str = LAST_INSERT_ROW_ID.v8_string(scope).unwrap();
    let last_insert_rowid = db.last_insert_rowid();
    let last_insert_row_id_val = if self.use_big_ints {
      v8::BigInt::new_from_i64(scope, last_insert_rowid).into()
    } else if last_insert_rowid.abs() <= MAX_SAFE_JS_INTEGER {
      v8::Number::new(scope, last_insert_rowid as f64).into()
    } else {
      return Err(SqliteError::NumberTooLarge(last_insert_rowid));
    };

    obj
      .create_data_property(
        scope,
        last_insert_row_id_str.into(),
        last_insert_row_id_val,
      )
      .unwrap();

    let changes_str = CHANGES.v8_string(scope).unwrap();
    let changes = db.changes();
    let changes_val = if self.use_big_ints {
      v8::BigInt::new_from_u64(scope, changes).into()
    } else if changes <= MAX_SAFE_JS_INTEGER as u64 {
      v8::Number::new(scope, changes as f64).into()
    } else {
      return Err(SqliteError::NumberTooLarge(changes as i64));
    };

    obj
      .create_data_property(scope, changes_str.into(), changes_val)
      .unwrap();

    Ok(obj.into())
  }

  #[reentrant]
  fn all<'a>(
    &self,
    scope: &mut v8::PinScope<'a, '_>,
    #[varargs] args: Option<&v8::FunctionCallbackArguments>,
  ) -> Result<v8::Local<'a, v8::Value>, SqliteError> {
    if self.authorizer_depth.get() > 0 {
      return Err(SqliteError::InAuthorizerCallback);
    }
    let args = args.ok_or(SqliteError::Validation(
      super::validators::Error::InvalidArgType(
        "First argument must be an array of strings (template literal).".into(),
      ),
    ))?;

    let (_, stmt) = match self.prepare_statement(scope, args) {
      Ok(v) => v,
      Err(SqliteError::Validation(super::validators::Error::V8Exception)) => {
        return Ok(v8::undefined(scope).into());
      }
      Err(e) => return Err(e),
    };
    let _exec_guard = ExecGuard::acquire(&stmt.is_executing)?;
    stmt.bind_params(scope, args, 1)?;

    let reset = ResetGuard::new(&stmt);
    stmt.had_js_exception.set(false);
    let mut arr = vec![];
    while let Some(result) = stmt.read_row(scope)? {
      arr.push(result);
    }
    if !stmt.had_js_exception.get() {
      reset.finish();
    }

    let arr = v8::Array::new_with_elements(scope, &arr);
    Ok(arr.into())
  }

  #[reentrant]
  fn iterate<'a>(
    &self,
    scope: &mut v8::PinScope<'a, '_>,
    #[varargs] params: Option<&v8::FunctionCallbackArguments>,
  ) -> Result<v8::Local<'a, v8::Value>, SqliteError> {
    if self.authorizer_depth.get() > 0 {
      return Err(SqliteError::InAuthorizerCallback);
    }
    v8_static_strings! {
      ITERATOR = "Iterator",
      PROTOTYPE = "prototype",
      NEXT = "next",
      RETURN = "return",
      DONE = "done",
      VALUE = "value",
      __STATEMENT_REF = "__statement_ref",
    }

    let args = params.ok_or(SqliteError::Validation(
      super::validators::Error::InvalidArgType(
        "First argument must be an array of strings (template literal).".into(),
      ),
    ))?;
    // `args.this()` is stored in the iterator context below and keeps the
    // SQLTagStore cppgc wrapper alive for detached `next`/`return` callbacks.

    let (sql, stmt) = match self.prepare_statement(scope, args) {
      Ok(v) => v,
      Err(SqliteError::Validation(super::validators::Error::V8Exception)) => {
        return Ok(v8::undefined(scope).into());
      }
      Err(e) => return Err(e),
    };

    let expected_generation = {
      let _exec_guard = ExecGuard::acquire(&stmt.is_executing)?;
      stmt.bind_params(scope, args, 1)?;
      stmt.iter_generation.get()
    };

    let store_ref = v8::Global::new(scope, args.this().cast::<v8::Value>());
    let iter_ctx = Box::into_raw(Box::new(SQLTagStoreIteratorContext {
      store: self as *const SQLTagStore,
      store_ref,
      sql,
      expected_generation,
      finished: Cell::new(false),
      finalized_functions: Cell::new(0),
      next_func: RefCell::new(None),
      return_func: RefCell::new(None),
    }));
    self.iter_contexts.borrow_mut().push(iter_ctx);

    let iterate_next = |scope: &mut v8::PinScope<'_, '_>,
                        fargs: v8::FunctionCallbackArguments,
                        mut rv: v8::ReturnValue| {
      let data = v8::Local::<v8::External>::try_from(fargs.data())
        .expect("Iterator#next expected external data");
      // SAFETY: `data` points to a live iterator context kept alive by the
      // callback functions' weak handles.
      let ctx =
        unsafe { &*(data.value() as *const SQLTagStoreIteratorContext) };
      // SAFETY: The context's strong JS wrapper reference keeps the store's
      // cppgc object alive.
      let store = unsafe { &*ctx.store };

      let names = &[
        DONE.v8_string(scope).unwrap().into(),
        VALUE.v8_string(scope).unwrap().into(),
      ];

      let stmt = store.cache.borrow().peek(&ctx.sql).map(Rc::clone);

      // If the cached statement was evicted mid-iteration, finish the iterator
      // instead of re-preparing and restarting from the first row.
      let Some(stmt) = stmt else {
        let values =
          &[v8::Boolean::new(scope, true).into(), v8::null(scope).into()];
        let null = v8::null(scope).into();
        let result =
          v8::Object::with_prototype_and_properties(scope, null, names, values);
        rv.set(result.into());
        return;
      };

      if ctx.finished.get() {
        let values =
          &[v8::Boolean::new(scope, true).into(), v8::null(scope).into()];
        let null = v8::null(scope).into();
        let result =
          v8::Object::with_prototype_and_properties(scope, null, names, values);
        rv.set(result.into());
        return;
      }

      if store.authorizer_depth.get() > 0 {
        let msg = v8::String::new(
          scope,
          "database cannot be accessed from an authorizer callback",
        )
        .unwrap();
        let err = v8::Exception::error(scope, msg);
        let code_key = v8::String::new(scope, "code").unwrap();
        let code_val = v8::String::new(scope, "ERR_INVALID_STATE").unwrap();
        err.to_object(scope).unwrap().set(
          scope,
          code_key.into(),
          code_val.into(),
        );
        scope.throw_exception(err);
        return;
      }

      if stmt.is_executing.get() {
        deno_core::error::throw_op_error(
          scope,
          &SqliteError::StatementExecuting,
        );
        return;
      }

      if stmt.iter_generation.get() != ctx.expected_generation {
        let msg = v8::String::new(
          scope,
          "This iterator was invalidated because the statement was reset by calling get(), all(), run(), or iterate() on the same tagged template.",
        )
        .unwrap();
        let err = v8::Exception::error(scope, msg);
        let code_key = v8::String::new(scope, "code").unwrap();
        let code_val = v8::String::new(scope, "ERR_INVALID_STATE").unwrap();
        err.to_object(scope).unwrap().set(
          scope,
          code_key.into(),
          code_val.into(),
        );
        scope.throw_exception(err);
        return;
      }

      stmt.is_executing.set(true);
      let _exec_guard = ExecGuard(&stmt.is_executing);
      stmt.had_js_exception.set(false);

      match stmt.read_row(scope) {
        Ok(Some(row)) => {
          let values = &[v8::Boolean::new(scope, false).into(), row];
          let null = v8::null(scope).into();
          let result = v8::Object::with_prototype_and_properties(
            scope, null, names, values,
          );
          rv.set(result.into());
        }
        Ok(None) => {
          ctx.finished.set(true);
          if stmt.had_js_exception.get() {
            let prev = stmt.suppress_trace.replace(true);
            let _ = stmt.reset();
            stmt.suppress_trace.set(prev);
          } else {
            let _ = stmt.reset();
          }
          let values =
            &[v8::Boolean::new(scope, true).into(), v8::null(scope).into()];
          let null = v8::null(scope).into();
          let result = v8::Object::with_prototype_and_properties(
            scope, null, names, values,
          );
          rv.set(result.into());
        }
        Err(err) => {
          ctx.finished.set(true);
          let prev = stmt.suppress_trace.replace(true);
          let _ = stmt.reset();
          stmt.suppress_trace.set(prev);
          deno_core::error::throw_op_error(scope, &err);
        }
      }
    };

    let iterate_return = |scope: &mut v8::PinScope<'_, '_>,
                          fargs: v8::FunctionCallbackArguments,
                          mut rv: v8::ReturnValue| {
      let data = v8::Local::<v8::External>::try_from(fargs.data())
        .expect("Iterator#return expected external data");
      // SAFETY: `data` points to a live iterator context kept alive by the
      // callback functions' weak handles.
      let ctx =
        unsafe { &*(data.value() as *const SQLTagStoreIteratorContext) };
      // SAFETY: The context's strong JS wrapper reference keeps the store's
      // cppgc object alive.
      let store = unsafe { &*ctx.store };

      let stmt = store.cache.borrow().peek(&ctx.sql).map(Rc::clone);

      if let Some(ref stmt) = stmt
        && stmt.iter_generation.get() == ctx.expected_generation
        && stmt.is_executing.get()
      {
        deno_core::error::throw_op_error(
          scope,
          &SqliteError::StatementExecuting,
        );
        return;
      }

      if !ctx.finished.get() && store.authorizer_depth.get() > 0 {
        let msg = v8::String::new(
          scope,
          "database cannot be accessed from an authorizer callback",
        )
        .unwrap();
        let err = v8::Exception::error(scope, msg);
        let code_key = v8::String::new(scope, "code").unwrap();
        let code_val = v8::String::new(scope, "ERR_INVALID_STATE").unwrap();
        err.to_object(scope).unwrap().set(
          scope,
          code_key.into(),
          code_val.into(),
        );
        scope.throw_exception(err);
        return;
      }

      ctx.finished.set(true);
      // Only reset the statement if it is still the one this iterator was
      // bound to. A get()/all()/run()/iterate() on the same tagged template
      // rebinds the shared statement for another caller, and resetting it here
      // — e.g. while `for...of` unwinds after next() reported the
      // invalidation — would restart that caller's iteration from the first
      // row.
      if let Some(stmt) = stmt
        && stmt.iter_generation.get() == ctx.expected_generation
      {
        stmt.is_executing.set(true);
        let _exec_guard = ExecGuard(&stmt.is_executing);
        let _ = stmt.reset();
      }

      let names = &[
        DONE.v8_string(scope).unwrap().into(),
        VALUE.v8_string(scope).unwrap().into(),
      ];
      let values =
        &[v8::Boolean::new(scope, true).into(), v8::null(scope).into()];
      let null = v8::null(scope).into();
      let result =
        v8::Object::with_prototype_and_properties(scope, null, names, values);
      rv.set(result.into());
    };

    let external = v8::External::new(scope, iter_ctx as _);
    let next_func = v8::Function::builder(iterate_next)
      .data(external.into())
      .build(scope)
      .expect("Failed to create Iterator#next function");
    let return_func = v8::Function::builder(iterate_return)
      .data(external.into())
      .build(scope)
      .expect("Failed to create Iterator#return function");

    let weak_next = v8::Weak::with_finalizer(
      scope,
      next_func,
      Box::new(move |_| release_iterator_context(iter_ctx)),
    );
    let weak_return = v8::Weak::with_finalizer(
      scope,
      return_func,
      Box::new(move |_| release_iterator_context(iter_ctx)),
    );
    // SAFETY: `iter_ctx` was allocated above and is kept alive by the weak
    // handles stored inside it.
    unsafe {
      *(*iter_ctx).next_func.borrow_mut() = Some(weak_next);
      *(*iter_ctx).return_func.borrow_mut() = Some(weak_return);
    }

    let global = scope.get_current_context().global(scope);
    let iter_str = ITERATOR.v8_string(scope).unwrap();
    let js_iterator = global
      .get(scope, iter_str.into())
      .ok_or(super::validators::Error::V8Exception)?;
    let js_iterator =
      v8::Local::<v8::Object>::try_from(js_iterator).map_err(|_| {
        super::validators::Error::InvalidArgType(
          "Iterator must be an object.".into(),
        )
      })?;

    let proto_str = PROTOTYPE.v8_string(scope).unwrap();
    let js_iterator_proto = js_iterator
      .get(scope, proto_str.into())
      .ok_or(super::validators::Error::V8Exception)?;
    if !js_iterator_proto.is_object() && !js_iterator_proto.is_null() {
      return Err(
        super::validators::Error::InvalidArgType(
          "Iterator.prototype must be an object or null.".into(),
        )
        .into(),
      );
    }

    let names = &[
      NEXT.v8_string(scope).unwrap().into(),
      RETURN.v8_string(scope).unwrap().into(),
    ];
    let values: &[v8::Local<v8::Value>] =
      &[next_func.into(), return_func.into()];
    let iterator = v8::Object::with_prototype_and_properties(
      scope,
      js_iterator_proto,
      names,
      values,
    );
    // SAFETY: `iter_ctx` was allocated above and remains alive at least until
    // both generated callback functions are finalized.
    let store_ref = v8::Local::new(scope, unsafe { &(*iter_ctx).store_ref });
    let attrs = v8::PropertyAttribute::READ_ONLY
      | v8::PropertyAttribute::DONT_ENUM
      | v8::PropertyAttribute::DONT_DELETE;
    let store_ref_key = __STATEMENT_REF.v8_string(scope).unwrap().into();
    iterator
      .define_own_property(scope, store_ref_key, store_ref, attrs)
      .unwrap();

    Ok(iterator.into())
  }

  #[getter]
  #[number]
  fn size(&self) -> u64 {
    self.cache.borrow().size() as u64
  }

  #[getter]
  #[number]
  fn capacity(&self) -> u64 {
    self.capacity as u64
  }

  #[getter]
  fn db(&self) -> v8::Global<v8::Object> {
    self.db_object.clone()
  }

  #[fast]
  #[undefined]
  fn clear(&self) {
    self.cache.borrow_mut().clear();
  }
}
