// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use brotli::enc::StandardAlloc;
use brotli::enc::encode::BrotliEncoderDestroyInstance;
use brotli::enc::encode::BrotliEncoderOperation;
use brotli::enc::encode::BrotliEncoderParameter;
use brotli::enc::encode::BrotliEncoderStateStruct;
use brotli::ffi;
use deno_core::op2;
use deno_core::v8;
use deno_core::v8_static_strings;
use deno_error::JsErrorBox;
use libc::c_ulong;
use zlib::*;

mod alloc;
pub mod mode;
mod stream;

use mode::Flush;
use mode::Mode;

use self::alloc::brotli_alloc;
use self::alloc::brotli_free;
use self::stream::StreamWrapper;

#[inline]
fn check(condition: bool, msg: &str) -> Result<(), JsErrorBox> {
  if condition {
    Ok(())
  } else {
    Err(JsErrorBox::type_error(msg.to_string()))
  }
}

/// The caller of every `write`/`writeSync` op below controls the offsets and
/// lengths, so the window has to be checked against the real backing store
/// before anything indexes with it; it would otherwise panic and take the
/// process down. Go through these rather than open-coding the check, so a new
/// op cannot be written without one.
fn slice_input(input: &[u8], off: u32, len: u32) -> Result<&[u8], JsErrorBox> {
  (off as usize)
    .checked_add(len as usize)
    .and_then(|end| input.get(off as usize..end))
    .ok_or_else(|| JsErrorBox::type_error("invalid input range"))
}

fn slice_output(
  out: &mut [u8],
  off: u32,
  len: u32,
) -> Result<&mut [u8], JsErrorBox> {
  (off as usize)
    .checked_add(len as usize)
    .and_then(|end| out.get_mut(off as usize..end))
    .ok_or_else(|| JsErrorBox::type_error("invalid output range"))
}

#[derive(Default)]
struct ZlibInner {
  dictionary: Option<Vec<u8>>,
  err: i32,
  flush: Flush,
  init_done: bool,
  initial_mode: Mode,
  has_emitted_incomplete_output: bool,
  level: i32,
  mem_level: i32,
  mode: Mode,
  strategy: i32,
  window_bits: i32,
  write_in_progress: bool,
  pending_close: bool,
  gzib_id_bytes_read: u32,
  /// When set, a gzip member boundary is not silently followed by the next
  /// member; the remaining input is left for the caller to reject as trailing
  /// junk.
  reject_garbage_after_end: bool,
  callback: Option<v8::Global<v8::Function>>,
  strm: StreamWrapper,
}

const GZIP_HEADER_ID1: u8 = 0x1f;
const GZIP_HEADER_ID2: u8 = 0x8b;

impl ZlibInner {
  #[allow(clippy::too_many_arguments, reason = "TODO: improve this")]
  fn start_write(
    &mut self,
    input: &[u8],
    in_off: u32,
    in_len: u32,
    out: &mut [u8],
    out_off: u32,
    out_len: u32,
    flush: Flush,
  ) -> Result<(), JsErrorBox> {
    check(self.init_done, "write before init")?;
    check(!self.write_in_progress, "write already in progress")?;
    check(!self.pending_close, "close already in progress")?;

    self.write_in_progress = true;

    let next_in = slice_input(input, in_off, in_len)?.as_ptr() as *mut _;
    let next_out = slice_output(out, out_off, out_len)?.as_mut_ptr();

    self.strm.avail_in = in_len;
    self.strm.next_in = next_in;
    self.strm.avail_out = out_len;
    self.strm.next_out = next_out;

    self.flush = flush;
    Ok(())
  }

  fn do_write(&mut self, flush: Flush) -> Result<(), JsErrorBox> {
    self.flush = flush;
    match self.mode {
      Mode::Deflate | Mode::Gzip | Mode::DeflateRaw => {
        let out_before = self.strm.avail_out;
        self.err = self.strm.deflate(flush);
        if self.mode == Mode::Gzip {
          if self.err == Z_STREAM_END {
            self.has_emitted_incomplete_output = false;
          } else if self.strm.avail_out < out_before {
            self.has_emitted_incomplete_output = true;
          }
        }
      }
      // Auto-detect mode.
      Mode::Unzip if self.strm.avail_in > 0 => 'blck: {
        let mut next_expected_header_byte = Some(0);
        // SAFETY: `self.strm.next_in` is valid pointer to the input buffer.
        // `self.strm.avail_in` is the length of the input buffer that is only set by
        // `start_write`.
        let strm = unsafe {
          std::slice::from_raw_parts(
            self.strm.next_in,
            self.strm.avail_in as usize,
          )
        };

        if self.gzib_id_bytes_read == 0 {
          if strm[0] == GZIP_HEADER_ID1 {
            self.gzib_id_bytes_read = 1;
            next_expected_header_byte = Some(1);

            // Not enough.
            if self.strm.avail_in == 1 {
              break 'blck;
            }
          } else {
            self.mode = Mode::Inflate;
            next_expected_header_byte = None;
          }
        }

        if self.gzib_id_bytes_read == 1 {
          let byte = match next_expected_header_byte {
            Some(i) => strm[i],
            None => break 'blck,
          };
          if byte == GZIP_HEADER_ID2 {
            self.gzib_id_bytes_read = 2;
            self.mode = Mode::Gunzip;
          } else {
            self.mode = Mode::Inflate;
          }
        } else if next_expected_header_byte.is_some() {
          return Err(JsErrorBox::type_error(
            "invalid number of gzip magic number bytes read",
          ));
        }
      }
      _ => {}
    }

    match self.mode {
      Mode::Inflate
        | Mode::Gunzip
        | Mode::InflateRaw
        // We're still reading the header.
        | Mode::Unzip => {
        self.err = self.strm.inflate(self.flush);
        // TODO(@littledivy): Use if let chain when it is stable.
        // https://github.com/rust-lang/rust/issues/53667
        //
        // Data was encoded with dictionary
        if let (Z_NEED_DICT, Some(dictionary)) = (self.err, &self.dictionary) {
          self.err = self.strm.inflate_set_dictionary(dictionary);

          if self.err == Z_OK {
            self.err = self.strm.inflate(flush);
          } else if self.err == Z_DATA_ERROR {
            self.err = Z_NEED_DICT;
          }
        }

        while !self.reject_garbage_after_end
          && self.strm.avail_in > 0
          && self.mode == Mode::Gunzip
          && self.err == Z_STREAM_END
          // SAFETY: `strm` is a valid pointer to zlib strm.
          // `strm.next_in` is initialized to the input buffer.
          && unsafe { *self.strm.next_in } != 0x00
        {
          self.err = self.strm.reset(self.mode);
          self.err = self.strm.inflate(flush);
        }
      }
      _ => {}
    }

    let done = self.strm.avail_out != 0 && self.flush == Flush::Finish;
    // We're are not done yet, but output buffer is full
    if self.err == Z_BUF_ERROR && !done {
      // Set to Z_OK to avoid reporting the error in JS.
      self.err = Z_OK;
    }

    self.write_in_progress = false;
    Ok(())
  }

  fn init_stream(&mut self) -> Result<(), JsErrorBox> {
    match self.mode {
      Mode::Gzip | Mode::Gunzip => self.window_bits += 16,
      Mode::Unzip => self.window_bits += 32,
      Mode::DeflateRaw | Mode::InflateRaw => self.window_bits *= -1,
      _ => {}
    }

    self.err = match self.mode {
      Mode::Deflate | Mode::Gzip | Mode::DeflateRaw => self.strm.deflate_init(
        self.level,
        self.window_bits,
        self.mem_level,
        self.strategy,
      ),
      Mode::Inflate | Mode::Gunzip | Mode::InflateRaw | Mode::Unzip => {
        self.strm.inflate_init(self.window_bits)
      }
      Mode::None => return Err(JsErrorBox::type_error("Unknown mode")),
    };

    self.write_in_progress = false;
    self.init_done = true;

    Ok(())
  }

  fn close(&mut self) -> Result<bool, JsErrorBox> {
    if self.write_in_progress {
      self.pending_close = true;
      return Ok(false);
    }

    self.pending_close = false;
    check(self.init_done, "close before init")?;

    self.strm.end(self.mode);
    self.mode = Mode::None;
    Ok(true)
  }

  fn reset_stream(&mut self) {
    if self.initial_mode == Mode::Unzip {
      self.mode = Mode::Unzip;
      self.gzib_id_bytes_read = 0;
    }
    self.has_emitted_incomplete_output = false;
    self.err = self.strm.reset(self.mode);
    if self.err == Z_OK {
      self.set_dictionary();
    }
  }

  fn set_dictionary(&mut self) {
    let Some(dictionary) = self.dictionary.as_deref() else {
      return;
    };
    if dictionary.is_empty() {
      return;
    }

    self.err = match self.mode {
      Mode::Deflate | Mode::DeflateRaw => {
        self.strm.deflate_set_dictionary(dictionary)
      }
      // The other inflate modes set the dictionary when inflate() returns
      // Z_NEED_DICT in `do_write`.
      Mode::InflateRaw => self.strm.inflate_set_dictionary(dictionary),
      _ => return,
    };
  }

  fn get_error_info(&self) -> Option<(i32, String)> {
    let err_str = match self.err {
      Z_OK | Z_BUF_ERROR => {
        if self.strm.avail_out != 0 && self.flush == Flush::Finish {
          "unexpected end of file"
        } else {
          return None;
        }
      }
      Z_STREAM_END => return None,
      Z_NEED_DICT => {
        if self.dictionary.is_none() {
          "Missing dictionary"
        } else {
          "Bad dictionary"
        }
      }
      _ => "Zlib error",
    };

    let msg = self.strm.msg;
    Some((
      self.err,
      if !msg.is_null() {
        // SAFETY: `msg` is a valid pointer to a null-terminated string.
        unsafe { std::ffi::CStr::from_ptr(msg).to_str().unwrap().to_string() }
      } else {
        err_str.to_string()
      },
    ))
  }

  fn check_error(
    error_info: Option<(i32, String)>,
    scope: &mut v8::PinScope<'_, '_>,
    this: &v8::Global<v8::Object>,
  ) -> bool {
    let Some((err, msg)) = error_info else {
      return true; // No error, nothing to report.
    };

    let this = v8::Local::new(scope, this);
    v8_static_strings! {
      ONERROR_STR = "onerror",
    }

    let onerror_str = ONERROR_STR.v8_string(scope).unwrap();
    let onerror = this.get(scope, onerror_str.into()).unwrap();
    let cb = v8::Local::<v8::Function>::try_from(onerror).unwrap();

    let msg = v8::String::new(scope, &msg).unwrap();
    let err = v8::Integer::new(scope, err);

    cb.call(scope, this.into(), &[msg.into(), err.into()]);

    false
  }
}

pub struct Zlib {
  inner: RefCell<Option<ZlibInner>>,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for Zlib {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"Zlib"
  }
}

impl deno_core::Resource for Zlib {
  fn name(&self) -> Cow<'_, str> {
    "zlib".into()
  }
}

#[op2]
impl Zlib {
  #[constructor]
  #[cppgc]
  fn new(#[smi] mode: Option<i32>) -> Result<Zlib, mode::ModeError> {
    let mode = mode.unwrap_or(Mode::Deflate as i32);
    let mode = Mode::try_from(mode)?;

    let inner = ZlibInner {
      mode,
      initial_mode: mode,
      ..Default::default()
    };

    Ok(Zlib {
      inner: RefCell::new(Some(inner)),
    })
  }

  #[fast]
  pub fn close(&self) -> Result<(), ZlibError> {
    let mut resource = self.inner.borrow_mut();
    let zlib = resource.as_mut().ok_or(ZlibError::NotInitialized)?;

    // If there is a pending write, defer the close until the write is done.
    zlib.close()?;

    Ok(())
  }

  #[fast]
  pub fn set_reject_garbage_after_end(
    &self,
    value: bool,
  ) -> Result<(), ZlibError> {
    let mut zlib = self.inner.borrow_mut();
    let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

    zlib.reject_garbage_after_end = value;

    Ok(())
  }

  #[fast]
  #[reentrant]
  #[smi]
  pub fn reset(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
  ) -> Result<i32, ZlibError> {
    let (err, incomplete) = {
      let mut zlib = self.inner.borrow_mut();
      let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

      if zlib.mode == Mode::Gzip && zlib.has_emitted_incomplete_output {
        zlib.err = Z_STREAM_ERROR;
        (Z_STREAM_ERROR, true)
      } else {
        zlib.reset_stream();
        (zlib.err, false)
      }
    };

    if incomplete {
      let this = v8::Local::new(scope, &this);
      v8_static_strings! {
        ONERROR_STR = "onerror",
      }
      let onerror_str = ONERROR_STR.v8_string(scope).unwrap();
      let onerror = this.get(scope, onerror_str.into()).unwrap();
      let cb = v8::Local::<v8::Function>::try_from(onerror).unwrap();
      let msg = v8::String::new(
        scope,
        "Cannot reset stream after incomplete frame output has been emitted",
      )
      .unwrap();
      let err_val = v8::Integer::new(scope, Z_STREAM_ERROR);
      let code = v8::String::new(scope, "ERR_ZLIB_INCOMPLETE_FRAME").unwrap();
      cb.call(
        scope,
        this.into(),
        &[msg.into(), err_val.into(), code.into()],
      );
    }

    Ok(err)
  }

  #[fast]
  pub fn params(
    &self,
    #[smi] level: i32,
    #[smi] strategy: i32,
  ) -> Result<(), ZlibError> {
    let mut zlib = self.inner.borrow_mut();
    let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

    zlib.err = zlib.strm.deflate_params(level, strategy);
    zlib.level = level;
    zlib.strategy = strategy;

    Ok(())
  }

  #[smi]
  pub fn init(
    &self,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] window_bits: i32,
    #[smi] level: i32,
    #[smi] mem_level: i32,
    #[smi] strategy: i32,
    callback: v8::Local<v8::Value>,
    #[buffer] dictionary: Option<&[u8]>,
  ) -> Result<i32, ZlibError> {
    let Ok(callback_fn) = v8::Local::<v8::Function>::try_from(callback) else {
      if dictionary.is_none() {
        use std::io::Write;
        #[cfg(windows)]
        const EOL: &str = "\r\n";
        #[cfg(not(windows))]
        const EOL: &str = "\n";
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(
          format!(
            "WARNING: You are likely using a version of node-tar or npm that \
             is incompatible with this version of Node.js.{EOL}\
             Please use either the version of npm that is bundled with Node.js, or \
             a version of npm (> 5.5.1 or < 5.4.0) or node-tar (> 4.0.1) that is \
             compatible with Node.js 9 and above.{EOL}"
          )
          .as_bytes(),
        );
        let _ = stderr.flush();
        std::process::abort();
      }
      return Err(ZlibError::Other(JsErrorBox::type_error(
        "callback must be a function",
      )));
    };
    let callback = v8::Global::new(scope, callback_fn);
    let mut zlib = self.inner.borrow_mut();
    let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

    if !((window_bits == 0)
      && matches!(zlib.mode, Mode::Inflate | Mode::Gunzip | Mode::Unzip))
    {
      check((8..=15).contains(&window_bits), "invalid windowBits")?;
    }

    check((-1..=9).contains(&level), "invalid level")?;

    check((1..=9).contains(&mem_level), "invalid memLevel")?;

    check(
      strategy == Z_DEFAULT_STRATEGY
        || strategy == Z_FILTERED
        || strategy == Z_HUFFMAN_ONLY
        || strategy == Z_RLE
        || strategy == Z_FIXED,
      "invalid strategy",
    )?;

    zlib.level = level;
    zlib.window_bits = window_bits;
    zlib.mem_level = mem_level;
    zlib.strategy = strategy;

    zlib.flush = Flush::None;
    zlib.err = Z_OK;

    zlib.dictionary = dictionary.map(|buf| buf.to_vec());

    zlib.init_stream()?;
    if zlib.err == Z_OK {
      zlib.set_dictionary();
    }

    zlib.callback = Some(callback);

    Ok(zlib.err)
  }

  #[fast]
  #[reentrant]
  pub fn write_sync(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] flush: i32,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), ZlibError> {
    let err_info = {
      let mut zlib = self.inner.borrow_mut();
      let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

      let flush = Flush::try_from(flush)?;
      zlib.start_write(input, in_off, in_len, out, out_off, out_len, flush)?;
      zlib.do_write(flush)?;

      if write_result.len() >= 2 {
        write_result[0] = zlib.strm.avail_out;
        write_result[1] = zlib.strm.avail_in;
      }
      zlib.get_error_info()
    };

    ZlibInner::check_error(err_info, scope, &this);
    Ok(())
  }

  #[fast]
  #[reentrant]
  fn write(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] flush: i32,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), ZlibError> {
    let err_info = {
      let mut zlib = self.inner.borrow_mut();
      let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

      let flush = Flush::try_from(flush)?;
      zlib.start_write(input, in_off, in_len, out, out_off, out_len, flush)?;
      zlib.do_write(flush)?;

      if write_result.len() >= 2 {
        write_result[0] = zlib.strm.avail_out;
        write_result[1] = zlib.strm.avail_in;
      }
      zlib.get_error_info()
    };

    // Report errors via onerror callback (which defers destroy via
    // process.nextTick). The processCallback is NOT called here — it is
    // scheduled asynchronously from JavaScript to match Node.js behavior
    // where compression runs on the libuv threadpool.
    ZlibInner::check_error(err_info, scope, &this);

    Ok(())
  }
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum ZlibError {
  #[class(type)]
  #[error("zlib not initialized")]
  NotInitialized,
  #[class(inherit)]
  #[error(transparent)]
  Mode(
    #[from]
    #[inherit]
    mode::ModeError,
  ),
  #[class(inherit)]
  #[error(transparent)]
  Other(
    #[from]
    #[inherit]
    JsErrorBox,
  ),
}

#[op2]
#[string]
pub fn op_zlib_err_msg(
  #[cppgc] resource: &Zlib,
) -> Result<Option<String>, ZlibError> {
  let mut zlib = resource.inner.borrow_mut();
  let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

  let msg = zlib.strm.msg;
  if msg.is_null() {
    return Ok(None);
  }

  // SAFETY: `msg` is a valid pointer to a null-terminated string.
  let msg = unsafe {
    std::ffi::CStr::from_ptr(msg)
      .to_str()
      .map_err(|_| JsErrorBox::type_error("invalid error message"))?
      .to_string()
  };

  Ok(Some(msg))
}

#[op2(fast)]
pub fn op_zlib_close_if_pending(
  #[cppgc] resource: &Zlib,
) -> Result<(), ZlibError> {
  let pending_close = {
    let mut zlib = resource.inner.borrow_mut();
    let zlib = zlib.as_mut().ok_or(ZlibError::NotInitialized)?;

    zlib.write_in_progress = false;
    zlib.pending_close
  };
  if pending_close && let Some(mut res) = resource.inner.borrow_mut().take() {
    let _ = res.close();
  }

  Ok(())
}

struct BrotliEncoderCtx {
  inst: BrotliEncoderStateStruct<StandardAlloc>,
  callback: v8::Global<v8::Function>,
}

pub struct BrotliEncoder {
  ctx: Rc<RefCell<Option<BrotliEncoderCtx>>>,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for BrotliEncoder {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"BrotliEncoder"
  }
}

fn encoder_param(i: usize) -> Option<BrotliEncoderParameter> {
  use BrotliEncoderParameter::*;

  Some(match i {
    0 => BROTLI_PARAM_MODE,
    1 => BROTLI_PARAM_QUALITY,
    2 => BROTLI_PARAM_LGWIN,
    3 => BROTLI_PARAM_LGBLOCK,
    4 => BROTLI_PARAM_DISABLE_LITERAL_CONTEXT_MODELING,
    5 => BROTLI_PARAM_SIZE_HINT,
    6 => BROTLI_PARAM_LARGE_WINDOW,
    150 => BROTLI_PARAM_Q9_5,
    151 => BROTLI_METABLOCK_CALLBACK,
    152 => BROTLI_PARAM_STRIDE_DETECTION_QUALITY,
    153 => BROTLI_PARAM_HIGH_ENTROPY_DETECTION_QUALITY,
    154 => BROTLI_PARAM_LITERAL_BYTE_SCORE,
    155 => BROTLI_PARAM_CDF_ADAPTATION_DETECTION,
    156 => BROTLI_PARAM_PRIOR_BITMASK_DETECTION,
    157 => BROTLI_PARAM_SPEED,
    158 => BROTLI_PARAM_SPEED_MAX,
    159 => BROTLI_PARAM_CM_SPEED,
    160 => BROTLI_PARAM_CM_SPEED_MAX,
    161 => BROTLI_PARAM_SPEED_LOW,
    162 => BROTLI_PARAM_SPEED_LOW_MAX,
    164 => BROTLI_PARAM_CM_SPEED_LOW,
    165 => BROTLI_PARAM_CM_SPEED_LOW_MAX,
    166 => BROTLI_PARAM_AVOID_DISTANCE_PREFIX_SEARCH,
    167 => BROTLI_PARAM_CATABLE,
    168 => BROTLI_PARAM_APPENDABLE,
    169 => BROTLI_PARAM_MAGIC_NUMBER,
    171 => BROTLI_PARAM_FAVOR_EFFICIENCY,
    _ => return None,
  })
}

fn encoder_operation(i: u8) -> Result<BrotliEncoderOperation, JsErrorBox> {
  match i {
    0 => Ok(BrotliEncoderOperation::BROTLI_OPERATION_PROCESS),
    1 => Ok(BrotliEncoderOperation::BROTLI_OPERATION_FLUSH),
    2 => Ok(BrotliEncoderOperation::BROTLI_OPERATION_FINISH),
    3 => Ok(BrotliEncoderOperation::BROTLI_OPERATION_EMIT_METADATA),
    _ => Err(JsErrorBox::type_error("invalid Brotli operation")),
  }
}

#[op2]
impl BrotliEncoder {
  #[constructor]
  #[cppgc]
  fn new(#[smi] _mode: i32) -> BrotliEncoder {
    BrotliEncoder {
      ctx: Rc::new(RefCell::new(None)),
    }
  }

  fn init(
    &self,
    #[buffer] params: &[u32],
    #[scoped] callback: v8::Global<v8::Function>,
    #[buffer] dictionary: Option<&[u8]>,
  ) -> bool {
    if params.len() > usize::from(u8::MAX) + 1 {
      return false;
    }

    let inst = {
      let mut state = BrotliEncoderStateStruct::new(StandardAlloc::default());

      for (i, &value) in params.iter().enumerate() {
        if value == 0xFFFFFFFF {
          continue; // Skip setting the parameter, same as C API.
        }
        let Some(parameter) = encoder_param(i) else {
          return false;
        };
        if !state.set_parameter(parameter, value) {
          return false;
        }
      }

      if let Some(dict) = dictionary
        && !dict.is_empty()
      {
        state.set_custom_dictionary(dict.len(), dict);
      }

      state
    };

    self
      .ctx
      .borrow_mut()
      .replace(BrotliEncoderCtx { inst, callback });
    true
  }

  #[fast]
  fn params(&self) {
    // no-op
  }

  #[fast]
  fn reset(&self) {}

  #[fast]
  #[reentrant]
  pub fn write(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] flush: u8,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let operation = encoder_operation(flush)?;
    let input_slice = slice_input(input, in_off, in_len)?;
    let output_slice = slice_output(out, out_off, out_len)?;

    let mut avail_in = in_len as usize;
    let mut avail_out = out_len as usize;
    let callback = {
      let mut ctx = self.ctx.borrow_mut();
      let ctx = ctx.as_mut().expect("BrotliEncoder not initialized");

      ctx.inst.compress_stream(
        operation,
        &mut avail_in,
        input_slice,
        &mut 0,
        &mut avail_out,
        output_slice,
        &mut 0,
        &mut None,
        &mut |_, _, _, _| (),
      );

      if write_result.len() >= 2 {
        write_result[0] = avail_out as u32;
        write_result[1] = avail_in as u32;
      }

      v8::Local::new(scope, &ctx.callback)
    };
    let this = v8::Local::new(scope, &this);
    let _ = callback.call(scope, this.into(), &[]);

    Ok(())
  }

  #[fast]
  pub fn write_sync(
    &self,
    #[smi] flush: u8,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let operation = encoder_operation(flush)?;
    let input_slice = slice_input(input, in_off, in_len)?;
    let output_slice = slice_output(out, out_off, out_len)?;

    let mut ctx = self.ctx.borrow_mut();
    let ctx = ctx.as_mut().expect("BrotliEncoder not initialized");

    let mut avail_in = in_len as usize;
    let mut avail_out = out_len as usize;
    ctx.inst.compress_stream(
      operation,
      &mut avail_in,
      input_slice,
      &mut 0,
      &mut avail_out,
      output_slice,
      &mut 0,
      &mut None,
      &mut |_, _, _, _| (),
    );

    if write_result.len() >= 2 {
      write_result[0] = avail_out as u32;
      write_result[1] = avail_in as u32;
    }

    Ok(())
  }

  #[fast]
  fn close(&self) {
    let mut ctx = self.ctx.borrow_mut();
    if let Some(mut ctx) = ctx.take() {
      BrotliEncoderDestroyInstance(&mut ctx.inst);
    }
  }
}

struct BrotliDecoderCtx {
  inst: *mut ffi::decompressor::ffi::BrotliDecoderState,
  callback: v8::Global<v8::Function>,
  // Must stay allocated and unmodified until BrotliDecoderDestroyInstance
  // returns in Drop below.
  _dictionary: Option<Box<[u8]>>,
}

impl Drop for BrotliDecoderCtx {
  fn drop(&mut self) {
    if !self.inst.is_null() {
      // SAFETY: `self.inst` is a valid pointer to a BrotliDecoderState and
      // `self._dictionary` is still alive until after this drop body completes.
      unsafe {
        ffi::decompressor::ffi::BrotliDecoderDestroyInstance(self.inst);
      }
      self.inst = std::ptr::null_mut();
    }
  }
}

/// Node's `code` for a Brotli decoder error: `ERR_` followed by the C
/// decoder's `BrotliDecoderErrorString()`, whose names keep the `_ERROR_..._`
/// prefix of the error's group (`ERR__ERROR_FORMAT_PADDING_2`). The Rust
/// decoder's names drop the leading underscore and spell `CL_SPACE`
/// `FL_SPACE`, so they are mapped back to the C names here.
fn brotli_decoder_error_code(
  error_code: ffi::decompressor::ffi::BrotliDecoderErrorCode,
) -> String {
  let name = ffi::decompressor::ffi::BrotliDecoderErrorString(error_code);
  if name.is_null() {
    return "ERR_INVALID".to_string();
  }
  // SAFETY: the decoder returns a pointer to a static NUL-terminated string.
  let name = unsafe { std::ffi::CStr::from_ptr(name as *const _) };
  match name.to_str() {
    Ok("ERROR_FORMAT_FL_SPACE") => "ERR__ERROR_FORMAT_CL_SPACE".to_string(),
    Ok(name) => format!("ERR__{name}"),
    Err(_) => "ERR_INVALID".to_string(),
  }
}

pub struct BrotliDecoder {
  ctx: Rc<RefCell<Option<BrotliDecoderCtx>>>,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for BrotliDecoder {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"BrotliDecoder"
  }
}

fn decoder_param(
  i: u32,
) -> Option<ffi::decompressor::ffi::interface::BrotliDecoderParameter> {
  const _: () = {
    assert!(
      std::mem::size_of::<
        ffi::decompressor::ffi::interface::BrotliDecoderParameter,
      >()
        == std::mem::size_of::<u32>(),
    );
  };
  match i {
    0 => Some(ffi::decompressor::ffi::interface::BrotliDecoderParameter::BROTLI_DECODER_PARAM_DISABLE_RING_BUFFER_REALLOCATION),
    1 => Some(ffi::decompressor::ffi::interface::BrotliDecoderParameter::BROTLI_DECODER_PARAM_LARGE_WINDOW),
    _ => None
  }
}

#[op2]
impl BrotliDecoder {
  #[constructor]
  #[cppgc]
  fn new(#[smi] _mode: i32) -> BrotliDecoder {
    BrotliDecoder {
      ctx: Rc::new(RefCell::new(None)),
    }
  }

  fn init(
    &self,
    #[buffer] params: &[u32],
    #[scoped] callback: v8::Global<v8::Function>,
    #[buffer] dictionary: Option<&[u8]>,
  ) -> bool {
    let dict_box = dictionary
      .filter(|d| !d.is_empty())
      .map(|d| d.to_vec().into_boxed_slice());

    // SAFETY: creates new brotli decoder instance. `params` is a valid slice of
    // u32 values. If `dict_box` is Some, it is stored in `BrotliDecoderCtx` and
    // outlives `state` because `BrotliDecoderCtx::drop` destroys `state` first.
    let inst = unsafe {
      let state = ffi::decompressor::ffi::BrotliDecoderCreateInstance(
        Some(brotli_alloc),
        Some(brotli_free),
        std::ptr::null_mut(),
      );
      for (i, &value) in params.iter().enumerate() {
        if let Some(param) = decoder_param(i as u32) {
          ffi::decompressor::ffi::BrotliDecoderSetParameter(
            state,
            param as i32,
            value,
          );
        }
      }
      if let Some(ref dict) = dict_box {
        // 0 = BROTLI_SHARED_DICTIONARY_RAW
        let ok = ffi::decompressor::ffi::BrotliDecoderAttachDictionary(
          state,
          0,
          dict.len(),
          dict.as_ptr(),
        );
        if ok == 0 {
          ffi::decompressor::ffi::BrotliDecoderDestroyInstance(state);
          return false;
        }
      }

      state
    };

    self.ctx.borrow_mut().replace(BrotliDecoderCtx {
      inst,
      callback,
      _dictionary: dict_box,
    });
    true
  }

  #[fast]
  fn params(&self) {
    // no-op
  }

  #[fast]
  fn reset(&self) {}

  #[fast]
  #[reentrant]
  pub fn write(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] flush: i32,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let (error_info, callback) = {
      let ctx = self.ctx.borrow();
      let ctx = ctx.as_ref().expect("BrotliDecoder not initialized");

      let mut next_in = slice_input(input, in_off, in_len)?.as_ptr();
      let mut next_out = slice_output(out, out_off, out_len)?.as_mut_ptr();

      let mut avail_in = in_len as usize;
      let mut avail_out = out_len as usize;

      // SAFETY: `inst`, `next_in`, `next_out`, `avail_in`, and `avail_out` are valid pointers.
      let error_info = unsafe {
        let res = ffi::decompressor::ffi::BrotliDecoderDecompressStream(
          ctx.inst,
          &mut avail_in,
          &mut next_in,
          &mut avail_out,
          &mut next_out,
          std::ptr::null_mut(),
        );

        if write_result.len() >= 2 {
          write_result[0] = avail_out as u32;
          write_result[1] = avail_in as u32;
        }

        if matches!(
          res,
          ffi::decompressor::ffi::interface::BrotliDecoderResult::BROTLI_DECODER_RESULT_ERROR
        ) {
          let error_code =
            ffi::decompressor::ffi::BrotliDecoderGetErrorCode(ctx.inst);
          Some((
            "Decompression failed",
            error_code as i32,
            brotli_decoder_error_code(error_code),
          ))
        } else if flush == 2
          && avail_out > 0
          && matches!(
            res,
            ffi::decompressor::ffi::interface::BrotliDecoderResult::BROTLI_DECODER_RESULT_NEEDS_MORE_INPUT
          )
        {
          Some((
            "unexpected end of file",
            Z_BUF_ERROR,
            "Z_BUF_ERROR".to_string(),
          ))
        } else {
          None
        }
      };

      (error_info, v8::Local::new(scope, &ctx.callback))
    };

    let this = v8::Local::new(scope, &this);

    if let Some((msg_str, err, code)) = error_info {
      v8_static_strings! {
        ONERROR_STR = "onerror",
      }
      let onerror_str = ONERROR_STR.v8_string(scope).unwrap();
      let onerror = this.get(scope, onerror_str.into()).unwrap();
      let cb = v8::Local::<v8::Function>::try_from(onerror).unwrap();
      let msg = v8::String::new(scope, msg_str).unwrap();
      let err = v8::Integer::new(scope, err);
      let code = v8::String::new(scope, &code).unwrap();
      cb.call(scope, this.into(), &[msg.into(), err.into(), code.into()]);
    } else {
      let _ = callback.call(scope, this.into(), &[]);
    }

    Ok(())
  }

  #[fast]
  #[reentrant]
  pub fn write_sync(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] flush: i32,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let error_info = {
      let mut ctx = self.ctx.borrow_mut();
      let ctx = ctx.as_mut().expect("BrotliDecoder not initialized");

      let mut next_in = slice_input(input, in_off, in_len)?.as_ptr();
      let mut next_out = slice_output(out, out_off, out_len)?.as_mut_ptr();

      let mut avail_in = in_len as usize;
      let mut avail_out = out_len as usize;

      // SAFETY: `ctx.inst`, `next_in`, `next_out`, `avail_in`, and `avail_out`
      // are valid pointers.
      unsafe {
        let res = ffi::decompressor::ffi::BrotliDecoderDecompressStream(
          ctx.inst,
          &mut avail_in,
          &mut next_in,
          &mut avail_out,
          &mut next_out,
          std::ptr::null_mut(),
        );

        if write_result.len() >= 2 {
          write_result[0] = avail_out as u32;
          write_result[1] = avail_in as u32;
        }

        // A malformed or truncated stream must surface an error instead of
        // silently returning the partial output decoded so far.
        if matches!(
          res,
          ffi::decompressor::ffi::interface::BrotliDecoderResult::BROTLI_DECODER_RESULT_ERROR
        ) {
          let error_code =
            ffi::decompressor::ffi::BrotliDecoderGetErrorCode(ctx.inst);
          Some((
            "Decompression failed",
            error_code as i32,
            brotli_decoder_error_code(error_code),
          ))
        } else if flush == 2
          && avail_out > 0
          && matches!(
            res,
            ffi::decompressor::ffi::interface::BrotliDecoderResult::BROTLI_DECODER_RESULT_NEEDS_MORE_INPUT
          )
        {
          Some((
            "unexpected end of file",
            Z_BUF_ERROR,
            "Z_BUF_ERROR".to_string(),
          ))
        } else {
          None
        }
      }
    };

    if let Some((msg_str, err, code)) = error_info {
      let this = v8::Local::new(scope, &this);
      v8_static_strings! {
        ONERROR_STR = "onerror",
      }
      let onerror_str = ONERROR_STR.v8_string(scope).unwrap();
      let onerror = this.get(scope, onerror_str.into()).unwrap();
      let cb = v8::Local::<v8::Function>::try_from(onerror).unwrap();
      let msg = v8::String::new(scope, msg_str).unwrap();
      let err = v8::Integer::new(scope, err);
      let code = v8::String::new(scope, &code).unwrap();
      cb.call(scope, this.into(), &[msg.into(), err.into(), code.into()]);
    }

    Ok(())
  }

  #[fast]
  fn close(&self) {
    let mut ctx = self.ctx.borrow_mut();
    let _ = ctx.take();
  }
}

// Zstd Compression/Decompression support
use zstd::zstd_safe;

/// A zstd error as Node's binding reports it (`ZstdContext::GetErrorInfo` in
/// `src/node_zlib.cc`): the library's message for the error, the
/// `ZSTD_ErrorCode` as `errno`, and its name as `code`
/// (`ZSTD_error_prefix_unknown`).
#[derive(Debug, thiserror::Error, deno_error::JsError)]
#[class(generic)]
#[error("{message}")]
#[property("errno" = self.errno)]
#[property("code" = self.code.clone())]
struct ZstdError {
  message: String,
  errno: i32,
  code: String,
}

impl ZstdError {
  fn from_code(code: zstd_safe::ErrorCode) -> JsErrorBox {
    // SAFETY: ZSTD_getErrorCode only classifies the value; any size_t is valid.
    let error = unsafe { zstd_safe::zstd_sys::ZSTD_getErrorCode(code) };
    JsErrorBox::from_err(ZstdError {
      message: zstd_safe::get_error_name(code).to_string(),
      errno: error as i32,
      // The bindings' variants carry the C names.
      code: format!("{error:?}"),
    })
  }
}

struct ZstdCompressCtx {
  encoder: zstd_safe::CCtx<'static>,
  callback: v8::Global<v8::Function>,
  frame_ended: bool,
  emitted_in_frame: bool,
  pledged_src_size: Option<u64>,
  total_in: u64,
}

struct ZstdWriteResult {
  avail_out: usize,
  avail_in: usize,
}

impl ZstdCompressCtx {
  fn compress(
    &mut self,
    flush: u8,
    input: &[u8],
    output: &mut [u8],
  ) -> Result<ZstdWriteResult, JsErrorBox> {
    use zstd_safe::zstd_sys::ZSTD_EndDirective;

    let end_op = match flush {
      1 => ZSTD_EndDirective::ZSTD_e_flush,
      2 => ZSTD_EndDirective::ZSTD_e_end,
      _ => ZSTD_EndDirective::ZSTD_e_continue,
    };

    // Once a frame has completed, empty flushes/ends (including exact-fill
    // retries or a trailing stream.end() after flush(ZSTD_e_end)) must not
    // start a spurious empty frame until new input arrives.
    if self.frame_ended && input.is_empty() {
      return Ok(ZstdWriteResult {
        avail_out: output.len(),
        avail_in: 0,
      });
    }
    if !input.is_empty() {
      self.frame_ended = false;
    }

    let input_len = input.len();
    let output_len = output.len();
    if let Some(pledged) = self.pledged_src_size {
      let projected = self.total_in.saturating_add(input_len as u64);
      if projected > pledged
        || (end_op == ZSTD_EndDirective::ZSTD_e_end && projected != pledged)
      {
        return Err(JsErrorBox::from_err(ZstdError {
          message: "Src size is incorrect".to_string(),
          errno: zstd_safe::zstd_sys::ZSTD_ErrorCode::ZSTD_error_srcSize_wrong
            as i32,
          code: "ZSTD_error_srcSize_wrong".to_string(),
        }));
      }
    }
    let mut input = zstd_safe::InBuffer::around(input);
    let mut output = zstd_safe::OutBuffer::around(output);
    let remaining = self
      .encoder
      .compress_stream2(&mut output, &mut input, end_op)
      .map_err(ZstdError::from_code)?;
    self.total_in = self.total_in.saturating_add(input.pos() as u64);
    let avail_in = input_len - input.pos();
    let avail_out = output_len - output.pos();

    if end_op == ZSTD_EndDirective::ZSTD_e_end
      && remaining == 0
      && avail_in == 0
    {
      self.frame_ended = true;
      self.emitted_in_frame = false;
    } else if output.pos() > 0 {
      self.emitted_in_frame = true;
    }

    Ok(ZstdWriteResult {
      avail_out,
      avail_in,
    })
  }
}

pub struct ZstdCompress {
  ctx: Rc<RefCell<Option<ZstdCompressCtx>>>,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for ZstdCompress {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"ZstdCompress"
  }
}

#[op2]
impl ZstdCompress {
  #[constructor]
  #[cppgc]
  fn new(#[smi] _mode: i32) -> ZstdCompress {
    ZstdCompress {
      ctx: Rc::new(RefCell::new(None)),
    }
  }

  fn init(
    &self,
    #[buffer] params: &[u32],
    #[scoped] callback: v8::Global<v8::Function>,
    pledged_src_size: f64,
    #[buffer] dictionary: Option<&[u8]>,
  ) -> bool {
    use zstd_safe::CParameter;
    use zstd_safe::Strategy;

    // Default compression level is 3
    let Some(mut encoder) = zstd_safe::CCtx::try_create() else {
      return false;
    };
    if encoder
      .set_parameter(CParameter::CompressionLevel(3))
      .is_err()
    {
      return false;
    }

    // Set pledged source size if provided (non-negative value)
    let pledged = if pledged_src_size >= 0.0 {
      let sz = pledged_src_size as u64;
      if encoder.set_pledged_src_size(Some(sz)).is_err() {
        return false;
      }
      Some(sz)
    } else {
      None
    };

    if let Some(dict) = dictionary
      && encoder.load_dictionary(dict).is_err()
    {
      return false;
    }

    // Apply compression parameters
    for (i, &value) in params.iter().enumerate() {
      if value == 0xFFFFFFFF {
        continue; // Skip unset parameters
      }
      // Map parameter index to zstd parameter
      // ZSTD_c_compressionLevel = 100, ZSTD_c_windowLog = 101, etc.
      let param = match i {
        100 => CParameter::CompressionLevel(value as i32),
        101 => CParameter::WindowLog(value),
        102 => CParameter::HashLog(value),
        103 => CParameter::ChainLog(value),
        104 => CParameter::SearchLog(value),
        105 => CParameter::MinMatch(value),
        106 => CParameter::TargetLength(value),
        107 => {
          // Strategy: 1=fast, 2=dfast, 3=greedy, 4=lazy, 5=lazy2, 6=btlazy2, 7=btopt, 8=btultra, 9=btultra2
          let strategy = match value {
            1 => Strategy::ZSTD_fast,
            2 => Strategy::ZSTD_dfast,
            3 => Strategy::ZSTD_greedy,
            4 => Strategy::ZSTD_lazy,
            5 => Strategy::ZSTD_lazy2,
            6 => Strategy::ZSTD_btlazy2,
            7 => Strategy::ZSTD_btopt,
            8 => Strategy::ZSTD_btultra,
            9 => Strategy::ZSTD_btultra2,
            _ => return false, // Invalid strategy value
          };
          CParameter::Strategy(strategy)
        }
        160 => CParameter::EnableLongDistanceMatching(value != 0),
        161 => CParameter::LdmHashLog(value),
        162 => CParameter::LdmMinMatch(value),
        163 => CParameter::LdmBucketSizeLog(value),
        164 => CParameter::LdmHashRateLog(value),
        200 => CParameter::ContentSizeFlag(value != 0),
        201 => CParameter::ChecksumFlag(value != 0),
        202 => CParameter::DictIdFlag(value != 0),
        240 => CParameter::NbWorkers(value),
        241 => CParameter::JobSize(value),
        242 => CParameter::OverlapSizeLog(value),
        _ => continue, // Skip unknown parameters
      };
      if encoder.set_parameter(param).is_err() {
        return false;
      }
    }

    self.ctx.borrow_mut().replace(ZstdCompressCtx {
      encoder,
      callback,
      frame_ended: false,
      emitted_in_frame: false,
      pledged_src_size: pledged,
      total_in: 0,
    });
    true
  }

  #[fast]
  fn params(&self) {
    // no-op
  }

  #[fast]
  #[reentrant]
  fn reset(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
  ) {
    let incomplete = {
      let mut ctx = self.ctx.borrow_mut();
      if let Some(ctx) = ctx.as_mut() {
        if ctx.emitted_in_frame {
          true
        } else {
          let _ = ctx.encoder.reset(zstd_safe::ResetDirective::SessionOnly);
          ctx.frame_ended = false;
          ctx.emitted_in_frame = false;
          ctx.total_in = 0;
          if let Some(pledged) = ctx.pledged_src_size {
            let _ = ctx.encoder.set_pledged_src_size(Some(pledged));
          }
          false
        }
      } else {
        false
      }
    };

    if incomplete {
      let this = v8::Local::new(scope, &this);
      v8_static_strings! {
        ONERROR_STR = "onerror",
      }
      let onerror_str = ONERROR_STR.v8_string(scope).unwrap();
      let onerror = this.get(scope, onerror_str.into()).unwrap();
      let cb = v8::Local::<v8::Function>::try_from(onerror).unwrap();
      let msg = v8::String::new(
        scope,
        "Cannot reset stream after incomplete frame output has been emitted",
      )
      .unwrap();
      let err_val = v8::Integer::new(scope, Z_STREAM_ERROR);
      let code = v8::String::new(scope, "ERR_ZLIB_INCOMPLETE_FRAME").unwrap();
      cb.call(
        scope,
        this.into(),
        &[msg.into(), err_val.into(), code.into()],
      );
    }
  }

  #[fast]
  #[reentrant]
  pub fn write(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] flush: u8,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let callback = {
      let mut ctx = self.ctx.borrow_mut();
      let ctx = ctx.as_mut().expect("ZstdCompress not initialized");

      let input_slice = slice_input(input, in_off, in_len)?;
      let output_slice = slice_output(out, out_off, out_len)?;
      let result = ctx.compress(flush, input_slice, output_slice)?;

      if write_result.len() >= 2 {
        write_result[0] = result.avail_out as u32;
        write_result[1] = result.avail_in as u32;
      }

      v8::Local::new(scope, &ctx.callback)
    };

    let this = v8::Local::new(scope, &this);
    let _ = callback.call(scope, this.into(), &[]);

    Ok(())
  }

  #[fast]
  pub fn write_sync(
    &self,
    #[smi] flush: u8,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let mut ctx = self.ctx.borrow_mut();
    let ctx = ctx.as_mut().expect("ZstdCompress not initialized");

    let input_slice = slice_input(input, in_off, in_len)?;
    let output_slice = slice_output(out, out_off, out_len)?;
    let result = ctx.compress(flush, input_slice, output_slice)?;

    if write_result.len() >= 2 {
      write_result[0] = result.avail_out as u32;
      write_result[1] = result.avail_in as u32;
    }

    Ok(())
  }

  #[fast]
  fn close(&self) {
    let mut ctx = self.ctx.borrow_mut();
    let _ = ctx.take();
  }
}

struct ZstdDecompressCtx {
  decoder: zstd_safe::DCtx<'static>,
  callback: v8::Global<v8::Function>,
  frames: ZstdFrameState,
  /// `rejectGarbageAfterEnd`: input that ends in the first bytes of what
  /// could be another frame's magic number is trailing junk, not a pass.
  reject_garbage_after_end: bool,
}

/// Input after the last complete frame that is not a frame, found by the
/// decoder itself (Node's `ZstdDecompressContext::GetErrorInfo`): only the
/// first bytes of a magic number were left when the input ended. The JS side
/// turns it into `ERR_TRAILING_JUNK_AFTER_STREAM_END`.
#[derive(Debug, thiserror::Error, deno_error::JsError)]
#[class(type)]
#[error("Trailing garbage found after the compressed stream")]
#[property("code" = "ERR_TRAILING_JUNK_AFTER_STREAM_END")]
struct ZstdTrailingJunkError;

/// `ZSTD_e_end`, the finish flush of a zstd stream.
const ZSTD_FLUSH_END: i32 = 2;

/// Where a zstd decompression stands between frames, as Node's
/// `ZstdDecompressContext` (`src/node_zlib.cc`). A zstd stream is one or more
/// frames (RFC 8878 section 3.1), and `ZSTD_decompressStream` returns at the
/// end of each one, so a write keeps decoding while input and output space
/// remain. After a complete frame the next bytes must start a zstd frame
/// (`28 b5 2f fd`) or a skippable one (`5? 2a 4d 18`); anything else is
/// trailing input, left unconsumed (`avail_in > 0`) for the JS side to drop,
/// or to refuse with `rejectGarbageAfterEnd`, and every later write is
/// ignored.
#[derive(Default)]
struct ZstdFrameState {
  frame_complete: bool,
  decoding_frame_after_complete: bool,
  ignoring_trailing_input: bool,
  frame_prefix_size: usize,
  possible_frame_types: u8,
}

const ZSTD_FRAME_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
const ZSTD_SKIPPABLE_MAGIC: [u8; 4] = [0x50, 0x2a, 0x4d, 0x18];

impl ZstdDecompressCtx {
  fn reset_frames(&mut self) {
    self.frames = ZstdFrameState::default();
  }

  /// Decompresses `input` into `output`, across frame boundaries. Returns
  /// `(avail_out, avail_in)`.
  fn decompress(
    &mut self,
    flush: i32,
    input: &[u8],
    output: &mut [u8],
  ) -> Result<(usize, usize), JsErrorBox> {
    use zstd_safe::InBuffer;
    use zstd_safe::OutBuffer;

    let input_len = input.len();
    let output_len = output.len();
    let state = &mut self.frames;
    if state.ignoring_trailing_input {
      return Ok((output_len, input_len));
    }
    // The JS processing loop retries with no input when the previous call
    // filled the output buffer; that retry must not start a new frame.
    if state.frame_complete && input.is_empty() {
      return Ok((output_len, input_len));
    }

    let mut in_buffer = InBuffer::around(input);
    let mut out_buffer = OutBuffer::around(output);
    loop {
      if state.frame_complete {
        state.decoding_frame_after_complete = true;
        state.frame_prefix_size = 0;
        state.possible_frame_types = 0b11;
      }

      if state.decoding_frame_after_complete && state.frame_prefix_size < 4 {
        // Peek at the next frame's magic number; the bytes stay in the input
        // for the decoder (a prefix split across writes is followed on).
        let mut offset = 0;
        while state.frame_prefix_size < 4
          && in_buffer.pos() + offset < input_len
        {
          let index = state.frame_prefix_size;
          let byte = input[in_buffer.pos() + offset];
          if byte != ZSTD_FRAME_MAGIC[index] {
            state.possible_frame_types &= !0b01;
          }
          if (index == 0 && (byte & 0xf0) != ZSTD_SKIPPABLE_MAGIC[0])
            || (index != 0 && byte != ZSTD_SKIPPABLE_MAGIC[index])
          {
            state.possible_frame_types &= !0b10;
          }
          state.frame_prefix_size += 1;
          offset += 1;
        }
        if state.possible_frame_types == 0 {
          state.frame_complete = true;
          state.decoding_frame_after_complete = false;
          state.ignoring_trailing_input = true;
          break;
        }
      }

      let result = self
        .decoder
        .decompress_stream(&mut out_buffer, &mut in_buffer);
      let remaining = match result {
        Ok(remaining) => remaining,
        Err(code) => {
          state.frame_complete = false;
          return Err(ZstdError::from_code(code));
        }
      };
      state.frame_complete = remaining == 0;
      if state.frame_complete {
        state.decoding_frame_after_complete = false;
      }
      if !(state.frame_complete
        && in_buffer.pos() < input_len
        && out_buffer.pos() < output_len)
      {
        break;
      }
    }

    // The input ended (the finish flush, all of it consumed, output space
    // left) inside a frame. After a complete frame with fewer than four bytes
    // of the next magic number, those bytes are trailing junk: refused under
    // `rejectGarbageAfterEnd`, else dropped. Anything else is a truncated
    // frame. As Node's `ZstdDecompressContext::GetErrorInfo`
    // (nodejs/node#65865).
    if flush == ZSTD_FLUSH_END
      && !state.frame_complete
      && in_buffer.pos() == input_len
      && out_buffer.pos() < output_len
    {
      if state.decoding_frame_after_complete && state.frame_prefix_size < 4 {
        if self.reject_garbage_after_end {
          return Err(JsErrorBox::from_err(ZstdTrailingJunkError));
        }
      } else {
        return Err(JsErrorBox::from_err(ZstdError {
          message: "unexpected end of file".to_string(),
          errno: Z_BUF_ERROR,
          code: "Z_BUF_ERROR".to_string(),
        }));
      }
    }

    Ok((output_len - out_buffer.pos(), input_len - in_buffer.pos()))
  }
}

pub struct ZstdDecompress {
  ctx: Rc<RefCell<Option<ZstdDecompressCtx>>>,
}

// SAFETY: we're sure this can be GCed
unsafe impl deno_core::GarbageCollected for ZstdDecompress {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"ZstdDecompress"
  }
}

#[op2]
impl ZstdDecompress {
  #[constructor]
  #[cppgc]
  fn new(#[smi] _mode: i32) -> ZstdDecompress {
    ZstdDecompress {
      ctx: Rc::new(RefCell::new(None)),
    }
  }

  fn init(
    &self,
    #[buffer] params: &[u32],
    #[scoped] callback: v8::Global<v8::Function>,
    _pledged_src_size: f64, // Unused for decompression, but needed for API consistency
    reject_garbage_after_end: bool,
    #[buffer] dictionary: Option<&[u8]>,
  ) -> bool {
    use zstd::zstd_safe::DParameter;

    let Some(mut decoder) = zstd_safe::DCtx::try_create() else {
      return false;
    };

    if let Some(dict) = dictionary
      && decoder.load_dictionary(dict).is_err()
    {
      return false;
    }

    // Apply decompression parameters
    for (i, &value) in params.iter().enumerate() {
      if value == 0xFFFFFFFF {
        continue; // Skip unset parameters
      }
      // ZSTD_d_windowLogMax = 100
      let param = match i {
        100 => DParameter::WindowLogMax(value),
        _ => continue, // Skip unknown parameters
      };
      if decoder.set_parameter(param).is_err() {
        return false;
      }
    }

    self.ctx.borrow_mut().replace(ZstdDecompressCtx {
      decoder,
      callback,
      frames: ZstdFrameState::default(),
      reject_garbage_after_end,
    });
    true
  }

  #[fast]
  fn params(&self) {
    // no-op
  }

  #[fast]
  fn reset(&self) {
    let mut ctx = self.ctx.borrow_mut();
    if let Some(ctx) = ctx.as_mut() {
      let _ = ctx.decoder.reset(zstd_safe::ResetDirective::SessionOnly);
      ctx.reset_frames();
    }
  }

  #[fast]
  #[reentrant]
  pub fn write(
    &self,
    #[this] this: v8::Global<v8::Object>,
    scope: &mut v8::PinScope<'_, '_>,
    #[smi] flush: i32,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let callback = {
      let mut ctx = self.ctx.borrow_mut();
      let ctx = ctx.as_mut().expect("ZstdDecompress not initialized");

      let input_slice = slice_input(input, in_off, in_len)?;
      let output_slice = slice_output(out, out_off, out_len)?;

      let (avail_out, avail_in) =
        ctx.decompress(flush, input_slice, output_slice)?;

      if write_result.len() >= 2 {
        write_result[0] = avail_out as u32;
        write_result[1] = avail_in as u32;
      }

      v8::Local::new(scope, &ctx.callback)
    };

    let this = v8::Local::new(scope, &this);
    let _ = callback.call(scope, this.into(), &[]);

    Ok(())
  }

  #[fast]
  pub fn write_sync(
    &self,
    #[smi] flush: i32,
    #[buffer] input: &[u8],
    #[smi] in_off: u32,
    #[smi] in_len: u32,
    #[buffer] out: &mut [u8],
    #[smi] out_off: u32,
    #[smi] out_len: u32,
    #[buffer] write_result: &mut [u32],
  ) -> Result<(), JsErrorBox> {
    let mut ctx = self.ctx.borrow_mut();
    let ctx = ctx.as_mut().expect("ZstdDecompress not initialized");

    let input_slice = slice_input(input, in_off, in_len)?;
    let output_slice = slice_output(out, out_off, out_len)?;

    let (avail_out, avail_in) =
      ctx.decompress(flush, input_slice, output_slice)?;

    if write_result.len() >= 2 {
      write_result[0] = avail_out as u32;
      write_result[1] = avail_in as u32;
    }

    Ok(())
  }

  #[fast]
  fn close(&self) {
    let mut ctx = self.ctx.borrow_mut();
    let _ = ctx.take();
  }
}

const CRC32C_TABLE: [u32; 256] = {
  let mut table = [0u32; 256];
  let mut i = 0;
  while i < 256 {
    let mut c = i as u32;
    let mut j = 0;
    while j < 8 {
      c = if (c & 1) != 0 {
        0x82f6_3b78 ^ (c >> 1)
      } else {
        c >> 1
      };
      j += 1;
    }
    table[i] = c;
    i += 1;
  }
  table
};

fn crc32c_append(initial: u32, data: &[u8]) -> u32 {
  let mut crc = !initial;
  for &b in data {
    crc = CRC32C_TABLE[((crc ^ (b as u32)) & 0xff) as usize] ^ (crc >> 8);
  }
  !crc
}

#[op2(fast)]
pub fn op_zlib_crc32_string(#[string] data: &str, value: u32) -> u32 {
  // SAFETY: `data` is a valid buffer.
  unsafe {
    zlib::crc32(value as c_ulong, data.as_ptr(), data.len() as u32) as u32
  }
}

#[op2(fast)]
pub fn op_zlib_crc32(#[buffer] data: &[u8], value: u32) -> u32 {
  // SAFETY: `data` is a valid buffer.
  unsafe {
    zlib::crc32(value as c_ulong, data.as_ptr(), data.len() as u32) as u32
  }
}

#[op2(fast)]
pub fn op_zlib_crc32c_string(#[string] data: &str, value: u32) -> u32 {
  crc32c_append(value, data.as_bytes())
}

#[op2(fast)]
pub fn op_zlib_crc32c(#[buffer] data: &[u8], value: u32) -> u32 {
  crc32c_append(value, data)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn brotli_decoder_error_codes_match_node() {
    use ffi::decompressor::ffi::BrotliDecoderErrorCode as Code;
    for (code, expected) in [
      (
        Code::BROTLI_DECODER_ERROR_FORMAT_PADDING_2,
        "ERR__ERROR_FORMAT_PADDING_2",
      ),
      (
        Code::BROTLI_DECODER_ERROR_FORMAT_CL_SPACE,
        "ERR__ERROR_FORMAT_CL_SPACE",
      ),
      (
        Code::BROTLI_DECODER_ERROR_DICTIONARY_NOT_SET,
        "ERR__ERROR_DICTIONARY_NOT_SET",
      ),
      (
        Code::BROTLI_DECODER_ERROR_ALLOC_RING_BUFFER_1,
        "ERR__ERROR_ALLOC_RING_BUFFER_1",
      ),
      (
        Code::BROTLI_DECODER_ERROR_UNREACHABLE,
        "ERR__ERROR_UNREACHABLE",
      ),
    ] {
      assert_eq!(brotli_decoder_error_code(code), expected);
    }
  }

  #[test]
  fn brotli_encoder_operation_values() {
    assert!(matches!(
      encoder_operation(0),
      Ok(BrotliEncoderOperation::BROTLI_OPERATION_PROCESS)
    ));
    assert!(matches!(
      encoder_operation(1),
      Ok(BrotliEncoderOperation::BROTLI_OPERATION_FLUSH)
    ));
    assert!(matches!(
      encoder_operation(2),
      Ok(BrotliEncoderOperation::BROTLI_OPERATION_FINISH)
    ));
    assert!(matches!(
      encoder_operation(3),
      Ok(BrotliEncoderOperation::BROTLI_OPERATION_EMIT_METADATA)
    ));
    for operation in 4..=u8::MAX {
      assert!(encoder_operation(operation).is_err());
    }
  }

  #[test]
  fn brotli_encoder_parameter_values() {
    for parameter in [0, 6, 150, 162, 164, 171] {
      assert!(encoder_param(parameter).is_some());
    }
    for parameter in [7, 149, 163, 170, 172, 256] {
      assert!(encoder_param(parameter).is_none());
    }
  }

  #[test]
  fn zlib_start_write() {
    // buffer, length, should pass
    type WriteVector = (&'static [u8], u32, u32, bool);
    const WRITE_VECTORS: [WriteVector; 8] = [
      (b"Hello", 5, 0, true),
      (b"H", 1, 0, true),
      (b"", 0, 0, true),
      // Overrun the buffer
      (b"H", 5, 0, false),
      (b"ello", 5, 0, false),
      (b"Hello", 5, 1, false),
      (b"H", 1, 1, false),
      (b"", 0, 1, false),
    ];

    for (input, len, offset, expected) in WRITE_VECTORS.iter() {
      let mut stream = ZlibInner {
        mode: Mode::Inflate,
        ..Default::default()
      };

      stream.init_stream().unwrap();
      assert_eq!(stream.err, Z_OK);
      assert_eq!(
        stream
          .start_write(input, *offset, *len, &mut [], 0, 0, Flush::None)
          .is_ok(),
        *expected
      );
      assert_eq!(stream.err, Z_OK);
      stream.close().unwrap();
    }
  }

  #[test]
  fn crc32c_rfc3720_vectors() {
    assert_eq!(crc32c_append(0, b"123456789"), 0xe306_9283);
    assert_eq!(crc32c_append(0, &[0x00; 32]), 0x8a91_36aa);
    assert_eq!(crc32c_append(0, &[0xff; 32]), 0x62a8_ab43);
    assert_eq!(crc32c_append(0xffff_ffff, b""), 0xffff_ffff);
    let part1 = crc32c_append(0, b"1234");
    assert_eq!(crc32c_append(part1, b"56789"), 0xe306_9283);
  }
}
