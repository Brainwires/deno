// Copyright 2018-2026 the Deno authors. MIT license.

use std::cell::Cell;
use std::ffi::CStr;
use std::ffi::CString;
use std::ffi::c_char;
use std::ffi::c_int;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::ptr::null_mut;
use std::rc::Rc;

use deno_core::v8;
use deno_core::v8_static_strings;
use rusqlite::ffi as libsqlite3_sys;

use super::SqliteError;
use super::database::CallbackDepthGuard;
use super::database::DatabaseSync;
use super::database::js_value_to_sqlite;
use super::database::sqlite_result_error;
use super::database::sqlite_value_to_v8;
use super::statement::check_error_code;
use super::validators;

struct ColumnDef {
  visible_index: Option<usize>,
  hidden_index: Option<usize>,
}

struct VirtualTableModuleData {
  context: NonNull<v8::Context>,
  rows_fn: NonNull<v8::Function>,
  columns: Vec<ColumnDef>,
  num_hidden: usize,
  create_table_sql: CString,
  direct_only: bool,
  use_big_int_arguments: bool,
  ignore_next_sqlite_error: Rc<Cell<bool>>,
  suppress_trace: Rc<Cell<bool>>,
  callback_depth: Rc<Cell<usize>>,
  in_gc_drop: Rc<Cell<bool>>,
}

#[repr(C)]
struct VTab {
  base: libsqlite3_sys::sqlite3_vtab,
  module_data: *const VirtualTableModuleData,
}

#[derive(Clone)]
enum StoredSqlValue {
  Null,
  Int(i64),
  Float(f64),
  Text(Vec<u8>),
  Blob(Vec<u8>),
}

impl StoredSqlValue {
  unsafe fn from_sqlite_value(
    value: *mut libsqlite3_sys::sqlite3_value,
  ) -> Self {
    // SAFETY: `value` is a valid sqlite3_value pointer from xFilter's argv.
    unsafe {
      match libsqlite3_sys::sqlite3_value_type(value) {
        libsqlite3_sys::SQLITE_INTEGER => {
          Self::Int(libsqlite3_sys::sqlite3_value_int64(value))
        }
        libsqlite3_sys::SQLITE_FLOAT => {
          Self::Float(libsqlite3_sys::sqlite3_value_double(value))
        }
        libsqlite3_sys::SQLITE_TEXT => {
          let len = libsqlite3_sys::sqlite3_value_bytes(value);
          if len <= 0 {
            Self::Text(Vec::new())
          } else {
            let ptr = libsqlite3_sys::sqlite3_value_text(value);
            if ptr.is_null() {
              Self::Text(Vec::new())
            } else {
              Self::Text(std::slice::from_raw_parts(ptr, len as usize).to_vec())
            }
          }
        }
        libsqlite3_sys::SQLITE_BLOB => {
          let len = libsqlite3_sys::sqlite3_value_bytes(value);
          if len <= 0 {
            Self::Blob(Vec::new())
          } else {
            let ptr = libsqlite3_sys::sqlite3_value_blob(value) as *const u8;
            if ptr.is_null() {
              Self::Blob(Vec::new())
            } else {
              Self::Blob(std::slice::from_raw_parts(ptr, len as usize).to_vec())
            }
          }
        }
        _ => Self::Null,
      }
    }
  }

  unsafe fn write_to_context(&self, ctx: *mut libsqlite3_sys::sqlite3_context) {
    // SAFETY: `ctx` is a valid sqlite3_context pointer.
    unsafe {
      match self {
        Self::Null => libsqlite3_sys::sqlite3_result_null(ctx),
        Self::Int(v) => libsqlite3_sys::sqlite3_result_int64(ctx, *v),
        Self::Float(v) => libsqlite3_sys::sqlite3_result_double(ctx, *v),
        Self::Text(bytes) => {
          static EMPTY: [u8; 1] = [0];
          let ptr = if bytes.is_empty() {
            EMPTY.as_ptr() as *const c_char
          } else {
            bytes.as_ptr() as *const c_char
          };
          libsqlite3_sys::sqlite3_result_text(
            ctx,
            ptr,
            bytes.len() as c_int,
            libsqlite3_sys::SQLITE_TRANSIENT(),
          );
        }
        Self::Blob(bytes) => {
          static EMPTY: [u8; 1] = [0];
          let ptr = if bytes.is_empty() {
            EMPTY.as_ptr() as *const c_void
          } else {
            bytes.as_ptr() as *const c_void
          };
          libsqlite3_sys::sqlite3_result_blob(
            ctx,
            ptr,
            bytes.len() as c_int,
            libsqlite3_sys::SQLITE_TRANSIENT(),
          );
        }
      }
    }
  }
}

#[repr(C)]
struct VTabCursor {
  base: libsqlite3_sys::sqlite3_vtab_cursor,
  module_data: *const VirtualTableModuleData,
  iterator: Option<NonNull<v8::Object>>,
  next_fn: Option<NonNull<v8::Function>>,
  current_row: Option<NonNull<v8::Value>>,
  hidden_values: Vec<StoredSqlValue>,
  rowid: i64,
  eof: bool,
  needs_cleanup: bool,
}

static VIRTUAL_TABLE_MODULE: libsqlite3_sys::sqlite3_module =
  libsqlite3_sys::sqlite3_module {
    iVersion: 0,
    xCreate: Some(vtab_connect),
    xConnect: Some(vtab_connect),
    xBestIndex: Some(vtab_best_index),
    xDisconnect: Some(vtab_disconnect),
    xDestroy: Some(vtab_disconnect),
    xOpen: Some(vtab_open),
    xClose: Some(vtab_close),
    xFilter: Some(vtab_filter),
    xNext: Some(vtab_next),
    xEof: Some(vtab_eof),
    xColumn: Some(vtab_column),
    xRowid: Some(vtab_rowid),
    xUpdate: None,
    xBegin: None,
    xSync: None,
    xCommit: None,
    xRollback: None,
    xFindFunction: None,
    xRename: None,
    xSavepoint: None,
    xRelease: None,
    xRollbackTo: None,
    xShadowName: None,
    xIntegrity: None,
  };

unsafe fn set_vtab_error(p_vtab: *mut libsqlite3_sys::sqlite3_vtab, msg: &str) {
  if p_vtab.is_null() {
    return;
  }
  // SAFETY: `p_vtab` is a valid sqlite3_vtab pointer; zErrMsg is allocated
  // with sqlite3_malloc and freed by SQLite with sqlite3_free.
  unsafe {
    if !(*p_vtab).zErrMsg.is_null() {
      libsqlite3_sys::sqlite3_free((*p_vtab).zErrMsg as *mut c_void);
      (*p_vtab).zErrMsg = null_mut();
    }
    let bytes = msg.as_bytes();
    let buf =
      libsqlite3_sys::sqlite3_malloc((bytes.len() + 1) as c_int) as *mut u8;
    if !buf.is_null() {
      std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
      *buf.add(bytes.len()) = 0;
      (*p_vtab).zErrMsg = buf as *mut c_char;
    }
  }
}

unsafe fn free_cursor_v8_handles(
  cursor: &mut VTabCursor,
  scope: &mut v8::PinScope<'_, '_>,
) {
  // SAFETY: Each raw pointer was created via `v8::Global::into_raw` on this
  // isolate and has not yet been reclaimed.
  unsafe {
    if let Some(p) = cursor.iterator.take() {
      let _ = v8::Global::from_raw(scope, p);
    }
    if let Some(p) = cursor.next_fn.take() {
      let _ = v8::Global::from_raw(scope, p);
    }
    if let Some(p) = cursor.current_row.take() {
      let _ = v8::Global::from_raw(scope, p);
    }
  }
}

fn close_js_iterator(
  scope: &mut v8::PinScope<'_, '_>,
  iter_obj: v8::Local<v8::Object>,
) {
  v8_static_strings! {
    RETURN = "return",
  }
  let return_key = RETURN.v8_string(scope).unwrap();
  let Some(return_val) = iter_obj.get(scope, return_key.into()) else {
    return;
  };
  if return_val.is_null_or_undefined() {
    return;
  }
  let Ok(return_fn) = v8::Local::<v8::Function>::try_from(return_val) else {
    return;
  };
  let _ = return_fn.call(scope, iter_obj.into(), &[]);
}

unsafe fn advance_cursor(
  cursor: &mut VTabCursor,
  data: &VirtualTableModuleData,
  scope: &mut v8::PinScope<'_, '_>,
) -> c_int {
  v8_static_strings! {
    DONE = "done",
    VALUE = "value",
  }

  v8::tc_scope!(tc_scope, scope);

  // SAFETY: `iterator` and `next_fn` are valid live global handles owned by `cursor`.
  unsafe {
    let (Some(iter_ptr), Some(next_ptr)) = (cursor.iterator, cursor.next_fn)
    else {
      cursor.eof = true;
      cursor.needs_cleanup = false;
      return libsqlite3_sys::SQLITE_OK;
    };

    let iter_local: v8::Local<v8::Object> =
      std::mem::transmute(iter_ptr.as_ptr());
    let next_local: v8::Local<v8::Function> =
      std::mem::transmute(next_ptr.as_ptr());

    let step_res = next_local.call(tc_scope, iter_local.into(), &[]);
    if tc_scope.has_caught() {
      cursor.eof = true;
      cursor.needs_cleanup = false;
      data.ignore_next_sqlite_error.set(true);
      tc_scope.rethrow();
      return libsqlite3_sys::SQLITE_ERROR;
    }

    let Some(step_val) = step_res else {
      cursor.eof = true;
      cursor.needs_cleanup = false;
      data.ignore_next_sqlite_error.set(true);
      return libsqlite3_sys::SQLITE_ERROR;
    };

    if !step_val.is_object() {
      cursor.eof = true;
      cursor.needs_cleanup = false;
      set_vtab_error(
        cursor.base.pVtab,
        "iterator's next() method must return an object",
      );
      return libsqlite3_sys::SQLITE_ERROR;
    }

    let step_obj = v8::Local::<v8::Object>::try_from(step_val).unwrap();
    let done_key = DONE.v8_string(tc_scope).unwrap();
    let done_val = step_obj.get(tc_scope, done_key.into());
    if tc_scope.has_caught() {
      cursor.eof = true;
      cursor.needs_cleanup = false;
      data.ignore_next_sqlite_error.set(true);
      tc_scope.rethrow();
      return libsqlite3_sys::SQLITE_ERROR;
    }

    if done_val.is_some_and(|v| v.boolean_value(tc_scope)) {
      cursor.eof = true;
      cursor.needs_cleanup = false;
      if let Some(p) = cursor.current_row.take() {
        let _ = v8::Global::from_raw(tc_scope, p);
      }
      return libsqlite3_sys::SQLITE_OK;
    }

    let value_key = VALUE.v8_string(tc_scope).unwrap();
    let value_val = step_obj.get(tc_scope, value_key.into());
    if tc_scope.has_caught() {
      cursor.eof = true;
      cursor.needs_cleanup = false;
      data.ignore_next_sqlite_error.set(true);
      tc_scope.rethrow();
      return libsqlite3_sys::SQLITE_ERROR;
    }

    if let Some(p) = cursor.current_row.take() {
      let _ = v8::Global::from_raw(tc_scope, p);
    }
    let val = value_val.unwrap_or_else(|| v8::undefined(tc_scope).into());
    cursor.current_row = Some(v8::Global::new(tc_scope, val).into_raw());
    cursor.eof = false;
    cursor.needs_cleanup = true;
    cursor.rowid += 1;

    libsqlite3_sys::SQLITE_OK
  }
}

unsafe extern "C" fn vtab_connect(
  db: *mut libsqlite3_sys::sqlite3,
  p_aux: *mut c_void,
  _argc: c_int,
  _argv: *const *const c_char,
  pp_vtab: *mut *mut libsqlite3_sys::sqlite3_vtab,
  _pz_err: *mut *mut c_char,
) -> c_int {
  // SAFETY: `p_aux` points to live `VirtualTableModuleData` registered with
  // `sqlite3_create_module_v2`, and `db` / `pp_vtab` are valid SQLite pointers.
  unsafe {
    let data = &*(p_aux as *const VirtualTableModuleData);
    if data.direct_only {
      let r = libsqlite3_sys::sqlite3_vtab_config(
        db,
        libsqlite3_sys::SQLITE_VTAB_DIRECTONLY,
      );
      if r != libsqlite3_sys::SQLITE_OK {
        return r;
      }
    }

    let r =
      libsqlite3_sys::sqlite3_declare_vtab(db, data.create_table_sql.as_ptr());
    if r != libsqlite3_sys::SQLITE_OK {
      return r;
    }

    let vtab = Box::into_raw(Box::new(VTab {
      base: libsqlite3_sys::sqlite3_vtab {
        pModule: std::ptr::null(),
        nRef: 0,
        zErrMsg: null_mut(),
      },
      module_data: p_aux as *const VirtualTableModuleData,
    }));
    *pp_vtab = &mut (*vtab).base;
    libsqlite3_sys::SQLITE_OK
  }
}

unsafe extern "C" fn vtab_disconnect(
  p_vtab: *mut libsqlite3_sys::sqlite3_vtab,
) -> c_int {
  // SAFETY: `p_vtab` was allocated via `Box::into_raw` in `vtab_connect`.
  unsafe {
    let _ = Box::from_raw(p_vtab as *mut VTab);
  }
  libsqlite3_sys::SQLITE_OK
}

unsafe extern "C" fn vtab_best_index(
  p_vtab: *mut libsqlite3_sys::sqlite3_vtab,
  p_info: *mut libsqlite3_sys::sqlite3_index_info,
) -> c_int {
  // SAFETY: `p_vtab` and `p_info` are valid SQLite pointers.
  unsafe {
    let vtab = &*(p_vtab as *const VTab);
    let data = &*vtab.module_data;

    let n_constraint = (*p_info).nConstraint;
    let constraints = if n_constraint > 0 && !(*p_info).aConstraint.is_null() {
      std::slice::from_raw_parts((*p_info).aConstraint, n_constraint as usize)
    } else {
      &[]
    };
    let usages = if n_constraint > 0 && !(*p_info).aConstraintUsage.is_null() {
      std::slice::from_raw_parts_mut(
        (*p_info).aConstraintUsage,
        n_constraint as usize,
      )
    } else {
      &mut []
    };

    let mut used_hidden = vec![false; data.num_hidden];
    let mut has_unusable_hidden = vec![false; data.num_hidden];
    let mut hidden_order: Vec<usize> = Vec::new();

    for (i, c) in constraints.iter().enumerate() {
      if c.iColumn < 0 || (c.iColumn as usize) >= data.columns.len() {
        continue;
      }
      let Some(hidden_idx) = data.columns[c.iColumn as usize].hidden_index
      else {
        continue;
      };
      if c.op as i32 != libsqlite3_sys::SQLITE_INDEX_CONSTRAINT_EQ {
        continue;
      }
      if c.usable == 0 {
        has_unusable_hidden[hidden_idx] = true;
        continue;
      }
      if !used_hidden[hidden_idx] {
        used_hidden[hidden_idx] = true;
        hidden_order.push(hidden_idx);
        usages[i].argvIndex = hidden_order.len() as c_int;
        usages[i].omit = 1;
      }
    }

    // Reject plans where a hidden column equality constraint is unavailable
    // (e.g., wrong join order), forcing SQLite to pick a join order that
    // supplies the parameter before invoking xFilter.
    for h in 0..data.num_hidden {
      if has_unusable_hidden[h] && !used_hidden[h] {
        return libsqlite3_sys::SQLITE_CONSTRAINT;
      }
    }

    if !hidden_order.is_empty() {
      let mut encoded = String::new();
      for (i, h) in hidden_order.iter().enumerate() {
        if i > 0 {
          encoded.push(',');
        }
        encoded.push_str(&h.to_string());
      }
      let bytes = encoded.as_bytes();
      let buf =
        libsqlite3_sys::sqlite3_malloc((bytes.len() + 1) as c_int) as *mut u8;
      if buf.is_null() {
        return libsqlite3_sys::SQLITE_NOMEM;
      }
      std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
      *buf.add(bytes.len()) = 0;
      (*p_info).idxStr = buf as *mut c_char;
      (*p_info).needToFreeIdxStr = 1;
      (*p_info).estimatedCost = 10.0 / (hidden_order.len() as f64);
      (*p_info).estimatedRows = 10;
    } else {
      (*p_info).idxStr = null_mut();
      (*p_info).needToFreeIdxStr = 0;
      (*p_info).estimatedCost = 1_000_000.0;
      (*p_info).estimatedRows = 1000;
    }

    libsqlite3_sys::SQLITE_OK
  }
}

unsafe extern "C" fn vtab_open(
  p_vtab: *mut libsqlite3_sys::sqlite3_vtab,
  pp_cursor: *mut *mut libsqlite3_sys::sqlite3_vtab_cursor,
) -> c_int {
  // SAFETY: `p_vtab` and `pp_cursor` are valid SQLite pointers.
  unsafe {
    let vtab = &*(p_vtab as *const VTab);
    let data = &*vtab.module_data;
    let cursor = Box::into_raw(Box::new(VTabCursor {
      base: libsqlite3_sys::sqlite3_vtab_cursor { pVtab: p_vtab },
      module_data: vtab.module_data,
      iterator: None,
      next_fn: None,
      current_row: None,
      hidden_values: vec![StoredSqlValue::Null; data.num_hidden],
      rowid: 0,
      eof: true,
      needs_cleanup: false,
    }));
    *pp_cursor = &mut (*cursor).base;
    libsqlite3_sys::SQLITE_OK
  }
}

unsafe extern "C" fn vtab_close(
  p_cursor: *mut libsqlite3_sys::sqlite3_vtab_cursor,
) -> c_int {
  // SAFETY: `p_cursor` was allocated via `Box::into_raw` in `vtab_open`.
  unsafe {
    let mut cursor = Box::from_raw(p_cursor as *mut VTabCursor);
    let data = &*cursor.module_data;

    // Never enter V8 during GC teardown (StatementSync::drop / DatabaseSync::drop).
    if !data.in_gc_drop.get() {
      let _depth_guard = CallbackDepthGuard::new(&data.callback_depth);
      let context_local: v8::Local<v8::Context> =
        std::mem::transmute(data.context.as_ptr());
      v8::callback_scope!(unsafe cb_scope, context_local);
      v8::scope!(scope, cb_scope);
      v8::tc_scope!(tc_scope, scope);

      if cursor.needs_cleanup {
        cursor.needs_cleanup = false;
        if let Some(iter_ptr) = cursor.iterator {
          let iter_local: v8::Local<v8::Object> =
            std::mem::transmute(iter_ptr.as_ptr());
          close_js_iterator(tc_scope, iter_local);
          if tc_scope.has_caught() {
            // SQLite ignores xClose's return value, so do NOT set
            // `ignore_next_sqlite_error`: doing so would leak to the next
            // unrelated statement or swallow an active SQLite error.
            // Suppress SQLite's immediately-following SQLITE_TRACE_PROFILE
            // callback inside sqlite3VdbeHalt so entering V8 for query
            // tracing does not clobber this pending exception.
            data.suppress_trace.set(true);
            tc_scope.rethrow();
          }
        }
      }

      free_cursor_v8_handles(&mut cursor, tc_scope);
    }
  }
  libsqlite3_sys::SQLITE_OK
}

unsafe extern "C" fn vtab_filter(
  p_cursor: *mut libsqlite3_sys::sqlite3_vtab_cursor,
  _idx_num: c_int,
  idx_str: *const c_char,
  argc: c_int,
  argv: *mut *mut libsqlite3_sys::sqlite3_value,
) -> c_int {
  // SAFETY: `p_cursor` and `argv` are valid pointers supplied by SQLite.
  unsafe {
    let cursor = &mut *(p_cursor as *mut VTabCursor);
    let data = &*cursor.module_data;
    let _depth_guard = CallbackDepthGuard::new(&data.callback_depth);

    let context_local: v8::Local<v8::Context> =
      std::mem::transmute(data.context.as_ptr());
    v8::callback_scope!(unsafe cb_scope, context_local);
    v8::scope!(scope, cb_scope);

    {
      v8::tc_scope!(tc_scope, scope);

      // If xFilter is re-invoked on a cursor with an open unexhausted iterator
      // (e.g., correlated subquery), close the previous iterator first.
      if cursor.needs_cleanup {
        cursor.needs_cleanup = false;
        if let Some(iter_ptr) = cursor.iterator {
          let iter_local: v8::Local<v8::Object> =
            std::mem::transmute(iter_ptr.as_ptr());
          close_js_iterator(tc_scope, iter_local);
          if tc_scope.has_caught() {
            free_cursor_v8_handles(cursor, tc_scope);
            data.ignore_next_sqlite_error.set(true);
            tc_scope.rethrow();
            return libsqlite3_sys::SQLITE_ERROR;
          }
        }
      }

      free_cursor_v8_handles(cursor, tc_scope);
      cursor.rowid = 0;
      cursor.eof = true;
      cursor.needs_cleanup = false;
      cursor.hidden_values = vec![StoredSqlValue::Null; data.num_hidden];

      let mut js_args: Vec<v8::Local<v8::Value>> =
        vec![v8::undefined(tc_scope).into(); data.num_hidden];

      if !idx_str.is_null() && argc > 0 && !argv.is_null() {
        let argv_slice = std::slice::from_raw_parts(argv, argc as usize);
        let idx_s = CStr::from_ptr(idx_str).to_string_lossy();
        for (arg_i, part) in idx_s.split(',').enumerate() {
          if arg_i >= argv_slice.len() {
            break;
          }
          if let Ok(hidden_idx) = part.parse::<usize>()
            && hidden_idx < data.num_hidden
          {
            let val_ptr = argv_slice[arg_i];
            cursor.hidden_values[hidden_idx] =
              StoredSqlValue::from_sqlite_value(val_ptr);
            let Some(js_val) =
              sqlite_value_to_v8(tc_scope, val_ptr, data.use_big_int_arguments)
            else {
              data.ignore_next_sqlite_error.set(true);
              tc_scope.rethrow();
              return libsqlite3_sys::SQLITE_ERROR;
            };
            js_args[hidden_idx] = js_val;
          }
        }
      }

      let rows_fn: v8::Local<v8::Function> =
        std::mem::transmute(data.rows_fn.as_ptr());
      let recv = v8::undefined(tc_scope).into();
      let rows_res = rows_fn.call(tc_scope, recv, &js_args);
      if tc_scope.has_caught() {
        data.ignore_next_sqlite_error.set(true);
        tc_scope.rethrow();
        return libsqlite3_sys::SQLITE_ERROR;
      }

      let Some(iterable_val) = rows_res else {
        data.ignore_next_sqlite_error.set(true);
        return libsqlite3_sys::SQLITE_ERROR;
      };

      if !iterable_val.is_object() {
        set_vtab_error(
          cursor.base.pVtab,
          "rows() must return an iterable object",
        );
        return libsqlite3_sys::SQLITE_ERROR;
      }

      let iterable_obj =
        v8::Local::<v8::Object>::try_from(iterable_val).unwrap();
      let sym_iter = v8::Symbol::get_iterator(tc_scope);
      let iter_method_val = iterable_obj.get(tc_scope, sym_iter.into());
      if tc_scope.has_caught() {
        data.ignore_next_sqlite_error.set(true);
        tc_scope.rethrow();
        return libsqlite3_sys::SQLITE_ERROR;
      }

      let Some(iter_method_val) = iter_method_val else {
        set_vtab_error(
          cursor.base.pVtab,
          "rows() must return an iterable object",
        );
        return libsqlite3_sys::SQLITE_ERROR;
      };

      let Ok(iter_method) =
        v8::Local::<v8::Function>::try_from(iter_method_val)
      else {
        set_vtab_error(
          cursor.base.pVtab,
          "rows() must return an iterable object",
        );
        return libsqlite3_sys::SQLITE_ERROR;
      };

      let iter_res = iter_method.call(tc_scope, iterable_obj.into(), &[]);
      if tc_scope.has_caught() {
        data.ignore_next_sqlite_error.set(true);
        tc_scope.rethrow();
        return libsqlite3_sys::SQLITE_ERROR;
      }

      let Some(iter_val) = iter_res else {
        data.ignore_next_sqlite_error.set(true);
        return libsqlite3_sys::SQLITE_ERROR;
      };

      if !iter_val.is_object() {
        set_vtab_error(
          cursor.base.pVtab,
          "Symbol.iterator method must return an object",
        );
        return libsqlite3_sys::SQLITE_ERROR;
      }

      let iter_obj = v8::Local::<v8::Object>::try_from(iter_val).unwrap();
      v8_static_strings! {
        NEXT = "next",
      }
      let next_key = NEXT.v8_string(tc_scope).unwrap();
      let next_val = iter_obj.get(tc_scope, next_key.into());
      if tc_scope.has_caught() {
        data.ignore_next_sqlite_error.set(true);
        tc_scope.rethrow();
        return libsqlite3_sys::SQLITE_ERROR;
      }

      let Some(next_val) = next_val else {
        set_vtab_error(cursor.base.pVtab, "iterator must have a next() method");
        return libsqlite3_sys::SQLITE_ERROR;
      };

      let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        set_vtab_error(cursor.base.pVtab, "iterator must have a next() method");
        return libsqlite3_sys::SQLITE_ERROR;
      };

      cursor.iterator = Some(v8::Global::new(tc_scope, iter_obj).into_raw());
      cursor.next_fn = Some(v8::Global::new(tc_scope, next_fn).into_raw());
    }

    advance_cursor(cursor, data, scope)
  }
}

unsafe extern "C" fn vtab_next(
  p_cursor: *mut libsqlite3_sys::sqlite3_vtab_cursor,
) -> c_int {
  // SAFETY: `p_cursor` is a valid VTabCursor pointer.
  unsafe {
    let cursor = &mut *(p_cursor as *mut VTabCursor);
    let data = &*cursor.module_data;
    let _depth_guard = CallbackDepthGuard::new(&data.callback_depth);

    let context_local: v8::Local<v8::Context> =
      std::mem::transmute(data.context.as_ptr());
    v8::callback_scope!(unsafe cb_scope, context_local);
    v8::scope!(scope, cb_scope);

    advance_cursor(cursor, data, scope)
  }
}

unsafe extern "C" fn vtab_eof(
  p_cursor: *mut libsqlite3_sys::sqlite3_vtab_cursor,
) -> c_int {
  // SAFETY: `p_cursor` is a valid VTabCursor pointer.
  unsafe {
    let cursor = &*(p_cursor as *const VTabCursor);
    if cursor.eof { 1 } else { 0 }
  }
}

unsafe extern "C" fn vtab_column(
  p_cursor: *mut libsqlite3_sys::sqlite3_vtab_cursor,
  ctx: *mut libsqlite3_sys::sqlite3_context,
  col: c_int,
) -> c_int {
  // SAFETY: `p_cursor` and `ctx` are valid SQLite pointers.
  unsafe {
    let cursor = &mut *(p_cursor as *mut VTabCursor);
    let data = &*cursor.module_data;

    if col < 0 || (col as usize) >= data.columns.len() {
      libsqlite3_sys::sqlite3_result_null(ctx);
      return libsqlite3_sys::SQLITE_OK;
    }

    let col_def = &data.columns[col as usize];
    if let Some(hidden_idx) = col_def.hidden_index {
      if let Some(val) = cursor.hidden_values.get(hidden_idx) {
        val.write_to_context(ctx);
      } else {
        libsqlite3_sys::sqlite3_result_null(ctx);
      }
      return libsqlite3_sys::SQLITE_OK;
    }

    let Some(visible_idx) = col_def.visible_index else {
      libsqlite3_sys::sqlite3_result_null(ctx);
      return libsqlite3_sys::SQLITE_OK;
    };

    let Some(row_ptr) = cursor.current_row else {
      libsqlite3_sys::sqlite3_result_null(ctx);
      return libsqlite3_sys::SQLITE_OK;
    };

    let _depth_guard = CallbackDepthGuard::new(&data.callback_depth);
    let context_local: v8::Local<v8::Context> =
      std::mem::transmute(data.context.as_ptr());
    v8::callback_scope!(unsafe cb_scope, context_local);
    v8::scope!(scope, cb_scope);
    v8::tc_scope!(tc_scope, scope);

    let row_val: v8::Local<v8::Value> = std::mem::transmute(row_ptr.as_ptr());
    if !row_val.is_object() {
      libsqlite3_sys::sqlite3_result_null(ctx);
      return libsqlite3_sys::SQLITE_OK;
    }

    let row_obj = v8::Local::<v8::Object>::try_from(row_val).unwrap();
    let cell = row_obj.get_index(tc_scope, visible_idx as u32);
    if tc_scope.has_caught() {
      cursor.needs_cleanup = false;
      data.ignore_next_sqlite_error.set(true);
      sqlite_result_error(ctx, "");
      tc_scope.rethrow();
      return libsqlite3_sys::SQLITE_ERROR;
    }

    if let Some(val) = cell {
      js_value_to_sqlite(tc_scope, ctx, val);
      if tc_scope.has_caught() {
        cursor.needs_cleanup = false;
        data.ignore_next_sqlite_error.set(true);
        sqlite_result_error(ctx, "");
        tc_scope.rethrow();
        return libsqlite3_sys::SQLITE_ERROR;
      }
    } else {
      libsqlite3_sys::sqlite3_result_null(ctx);
    }

    libsqlite3_sys::SQLITE_OK
  }
}

unsafe extern "C" fn vtab_rowid(
  p_cursor: *mut libsqlite3_sys::sqlite3_vtab_cursor,
  p_rowid: *mut libsqlite3_sys::sqlite3_int64,
) -> c_int {
  // SAFETY: `p_cursor` and `p_rowid` are valid SQLite pointers.
  unsafe {
    let cursor = &*(p_cursor as *const VTabCursor);
    *p_rowid = cursor.rowid;
  }
  libsqlite3_sys::SQLITE_OK
}

unsafe extern "C" fn vtab_module_destroy(p_aux: *mut c_void) {
  // SAFETY: `p_aux` was created via `Box::into_raw` in `create_module`.
  // Intentionally do not re-enter V8 here because SQLite may call this
  // destructor during isolate teardown / GC.
  unsafe {
    let _ = Box::from_raw(p_aux as *mut VirtualTableModuleData);
  }
}

pub(crate) fn create_module<'a>(
  db_sync: &DatabaseSync,
  scope: &mut v8::PinScope<'a, '_>,
  name_val: v8::Local<'a, v8::Value>,
  options_val: v8::Local<'a, v8::Value>,
) -> Result<(), SqliteError> {
  if db_sync.authorizer_depth.get() > 0 {
    return Err(SqliteError::InAuthorizerCallback);
  }

  if !name_val.is_string() {
    return Err(
      validators::Error::InvalidArgType(
        "The \"name\" argument must be a string.".into(),
      )
      .into(),
    );
  }
  let name = name_val.to_rust_string_lossy(scope);

  if options_val.is_null() || !options_val.is_object() {
    return Err(
      validators::Error::InvalidArgType(
        "The \"options\" argument must be an object.".into(),
      )
      .into(),
    );
  }
  let options_obj = v8::Local::<v8::Object>::try_from(options_val).unwrap();

  v8_static_strings! {
    COLUMNS = "columns",
    ROWS = "rows",
    DIRECT_ONLY = "directOnly",
    USE_BIG_INT_ARGUMENTS = "useBigIntArguments",
    NAME = "name",
    TYPE = "type",
    HIDDEN = "hidden",
  }

  let columns_key = COLUMNS.v8_string(scope).unwrap();
  let Some(columns_val) = options_obj.get(scope, columns_key.into()) else {
    return Ok(());
  };
  if !columns_val.is_array() {
    return Err(
      validators::Error::InvalidArgType(
        "The \"options.columns\" argument must be an array.".into(),
      )
      .into(),
    );
  }
  let columns_arr = v8::Local::<v8::Array>::try_from(columns_val).unwrap();
  let col_len = columns_arr.length();
  if col_len == 0 {
    return Err(
      validators::Error::InvalidArgValue(
        "The \"options.columns\" array must not be empty.".into(),
      )
      .into(),
    );
  }

  let name_key = NAME.v8_string(scope).unwrap();
  let type_key = TYPE.v8_string(scope).unwrap();
  let hidden_key = HIDDEN.v8_string(scope).unwrap();

  let mut columns = Vec::with_capacity(col_len as usize);
  let mut ddl_parts = Vec::with_capacity(col_len as usize);
  let mut num_visible = 0usize;
  let mut num_hidden = 0usize;

  for i in 0..col_len {
    let Some(col_val) = columns_arr.get_index(scope, i) else {
      return Ok(());
    };
    if col_val.is_null() || !col_val.is_object() {
      return Err(
        validators::Error::InvalidArgType(
          "Each column definition must be an object.".into(),
        )
        .into(),
      );
    }
    let col_obj = v8::Local::<v8::Object>::try_from(col_val).unwrap();

    let Some(col_name_val) = col_obj.get(scope, name_key.into()) else {
      return Ok(());
    };
    if !col_name_val.is_string() {
      return Err(
        validators::Error::InvalidArgType(
          "The column \"name\" property must be a string.".into(),
        )
        .into(),
      );
    }
    let col_name = col_name_val.to_rust_string_lossy(scope);

    let Some(col_type_val) = col_obj.get(scope, type_key.into()) else {
      return Ok(());
    };
    if !col_type_val.is_string() {
      return Err(
        validators::Error::InvalidArgType(
          "The column \"type\" property must be a string.".into(),
        )
        .into(),
      );
    }
    let col_type_raw = col_type_val.to_rust_string_lossy(scope);
    let col_type = match col_type_raw.to_ascii_uppercase().as_str() {
      "INTEGER" => "INTEGER",
      "REAL" => "REAL",
      "TEXT" => "TEXT",
      "BLOB" => "BLOB",
      "ANY" => "ANY",
      _ => {
        return Err(
          validators::Error::InvalidArgValue(
            "The column \"type\" property must be one of INTEGER, REAL, TEXT, BLOB, or ANY."
              .into(),
          )
          .into(),
        );
      }
    };

    let Some(col_hidden_val) = col_obj.get(scope, hidden_key.into()) else {
      return Ok(());
    };
    let hidden = if col_hidden_val.is_undefined() {
      false
    } else if col_hidden_val.is_boolean() {
      col_hidden_val.is_true()
    } else {
      return Err(
        validators::Error::InvalidArgType(
          "The column \"hidden\" property must be a boolean.".into(),
        )
        .into(),
      );
    };

    let escaped_name = col_name.replace('"', "\"\"");
    if hidden {
      ddl_parts.push(format!("\"{escaped_name}\" {col_type} HIDDEN"));
      columns.push(ColumnDef {
        visible_index: None,
        hidden_index: Some(num_hidden),
      });
      num_hidden += 1;
    } else {
      ddl_parts.push(format!("\"{escaped_name}\" {col_type}"));
      columns.push(ColumnDef {
        visible_index: Some(num_visible),
        hidden_index: None,
      });
      num_visible += 1;
    }
  }

  let rows_key = ROWS.v8_string(scope).unwrap();
  let Some(rows_val) = options_obj.get(scope, rows_key.into()) else {
    return Ok(());
  };
  let Ok(rows_fn) = v8::Local::<v8::Function>::try_from(rows_val) else {
    return Err(
      validators::Error::InvalidArgType(
        "The \"options.rows\" argument must be a function.".into(),
      )
      .into(),
    );
  };

  let direct_only_key = DIRECT_ONLY.v8_string(scope).unwrap();
  let Some(direct_only_val) = options_obj.get(scope, direct_only_key.into())
  else {
    return Ok(());
  };
  let direct_only = if direct_only_val.is_undefined() {
    false
  } else if direct_only_val.is_boolean() {
    direct_only_val.is_true()
  } else {
    return Err(
      validators::Error::InvalidArgType(
        "The \"options.directOnly\" argument must be a boolean.".into(),
      )
      .into(),
    );
  };

  let use_bigint_key = USE_BIG_INT_ARGUMENTS.v8_string(scope).unwrap();
  let Some(use_bigint_val) = options_obj.get(scope, use_bigint_key.into())
  else {
    return Ok(());
  };
  let use_big_int_arguments = if use_bigint_val.is_undefined() {
    false
  } else if use_bigint_val.is_boolean() {
    use_bigint_val.is_true()
  } else {
    return Err(
      validators::Error::InvalidArgType(
        "The \"options.useBigIntArguments\" argument must be a boolean.".into(),
      )
      .into(),
    );
  };

  let create_table_sql =
    CString::new(format!("CREATE TABLE x({})", ddl_parts.join(", ")))?;
  let name_cstring = CString::new(name)?;

  // Re-check that the database is still open after reading all option/column
  // getters, which may have closed it.
  let db = db_sync.conn.borrow();
  let conn = db.as_ref().ok_or(SqliteError::AlreadyClosed)?;
  // SAFETY: `conn` is open for the duration of the borrow.
  let raw_handle = unsafe { conn.handle() };

  let context = v8::Global::new(scope, scope.get_current_context()).into_raw();
  let rows_fn_global = v8::Global::new(scope, rows_fn).into_raw();

  let module_data = Box::into_raw(Box::new(VirtualTableModuleData {
    context,
    rows_fn: rows_fn_global,
    columns,
    num_hidden,
    create_table_sql,
    direct_only,
    use_big_int_arguments,
    ignore_next_sqlite_error: Rc::clone(&db_sync.ignore_next_sqlite_error),
    suppress_trace: Rc::clone(&db_sync.suppress_trace),
    callback_depth: Rc::clone(&db_sync.callback_depth),
    in_gc_drop: Rc::clone(&db_sync.in_gc_drop),
  }));

  // SAFETY: `raw_handle` is a valid sqlite3 connection handle, `VIRTUAL_TABLE_MODULE`
  // has static lifetime, and `module_data` is freed by `vtab_module_destroy`.
  let r = unsafe {
    libsqlite3_sys::sqlite3_create_module_v2(
      raw_handle,
      name_cstring.as_ptr(),
      &VIRTUAL_TABLE_MODULE,
      module_data as *mut c_void,
      Some(vtab_module_destroy),
    )
  };

  if r != libsqlite3_sys::SQLITE_OK {
    check_error_code(r, raw_handle)?;
  }

  Ok(())
}
