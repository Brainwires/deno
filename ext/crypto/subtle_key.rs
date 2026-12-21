// Copyright 2018-2026 the Deno authors. MIT license.

//! `WebIdlConverter` that extracts every field a `SubtleCrypto` method
//! needs from a `CryptoKey` argument, eagerly and synchronously, so the
//! async impl body can be moved into `spawn_blocking` with no v8 deps.
//!
//! Used by every method that takes a `CryptoKey`: `encrypt`, `decrypt`,
//! `sign`, `verify`, `wrapKey`, `unwrapKey`, `deriveBits`, `deriveKey`,
//! `exportKey`, `encapsulateKey`, `encapsulateBits`, `decapsulateKey`,
//! `decapsulateBits`, and `getPublicKey`.

use std::borrow::Cow;

use deno_core::v8;
use deno_core::webidl::ContextFn;
use deno_core::webidl::WebIdlConverter;
use deno_core::webidl::WebIdlError;

use crate::CryptoError;
use crate::crypto_key::CryptoKey;
use crate::crypto_key::CryptoKeyType;
use crate::shared::RawKeyData;
use crate::shared::ShaHash;

/// A snapshot of the `CryptoKey` slots a `SubtleCrypto` method body cares
/// about. Built once during argument coercion from the immutable native
/// internal slots on `CryptoKey` so the per-algorithm dispatch is immune to
/// user mutations on `key.algorithm` / `key.usages` and can run off the v8
/// stack inside `spawn_blocking`.
#[allow(
  dead_code,
  reason = "fields are read by SubtleCrypto methods that are still being ported"
)]
pub struct SubtleKey {
  pub algorithm_name: String,
  /// AES-`*` key length in bits (`128` / `192` / `256`). `None` for any
  /// algorithm whose `algorithm` dictionary doesn't carry one.
  pub algorithm_length: Option<u32>,
  /// Hash for RSA-* and HMAC keys. `None` for any algorithm whose
  /// `algorithm` dictionary doesn't carry one.
  pub algorithm_hash: Option<ShaHash>,
  /// ECDSA / ECDH `namedCurve`. `None` for non-EC keys.
  pub algorithm_named_curve: Option<String>,
  pub usages: Vec<String>,
  pub key_type: CryptoKeyType,
  pub extractable: bool,
  pub raw: RawKeyData,
}

impl SubtleKey {
  pub fn from_crypto_key(key: &CryptoKey) -> Self {
    Self {
      algorithm_name: key.algorithm_name().to_string(),
      algorithm_length: key.algorithm_length(),
      algorithm_hash: key.algorithm_hash(),
      algorithm_named_curve: key.algorithm_named_curve().map(str::to_string),
      usages: key.internal_usages().to_vec(),
      key_type: key.key_type(),
      extractable: key.extractable_(),
      raw: key.raw_data().clone(),
    }
  }

  pub fn has_usage(&self, usage: &str) -> bool {
    self.usages.iter().any(|u| u == usage)
  }
}

/// Converter wrapper for `CryptoKey` arguments that defers non-`CryptoKey`
/// failures to the op body so they surface as `TypeError` with
/// `code = "ERR_INVALID_ARG_TYPE"`.
pub enum SubtleKeyArg {
  Valid(SubtleKey),
  Invalid(String),
}

impl SubtleKeyArg {
  pub fn into_key(self) -> Result<SubtleKey, CryptoError> {
    match self {
      Self::Valid(k) => Ok(k),
      Self::Invalid(msg) => Err(CryptoError::InvalidArgType(msg)),
    }
  }
}

impl<'a> WebIdlConverter<'a> for SubtleKeyArg {
  type Options = ();

  fn convert<'b>(
    scope: &mut v8::PinScope<'a, '_>,
    value: v8::Local<'a, v8::Value>,
    _prefix: Cow<'static, str>,
    _context: ContextFn<'b>,
    _options: &Self::Options,
  ) -> Result<Self, WebIdlError> {
    let Some(key_ptr) =
      deno_core::cppgc::try_unwrap_cppgc_object::<CryptoKey>(scope, value)
    else {
      return Ok(Self::Invalid(
        "The \"key\" argument must be an instance of CryptoKey".to_string(),
      ));
    };
    Ok(Self::Valid(SubtleKey::from_crypto_key(&key_ptr)))
  }
}

/// Converter wrapper for `sequence<KeyUsage>` arguments that rejects
/// non-object primitives (e.g. `""`, `1`, `false`) and non-iterables (`{}`)
/// with `TypeError [ERR_INVALID_ARG_TYPE]`.
pub enum KeyUsages {
  Valid(Vec<String>),
  Invalid(String),
}

impl KeyUsages {
  pub fn into_vec(self) -> Result<Vec<String>, CryptoError> {
    match self {
      Self::Valid(v) => Ok(v),
      Self::Invalid(msg) => Err(CryptoError::InvalidArgType(msg)),
    }
  }
}

impl<'a> WebIdlConverter<'a> for KeyUsages {
  type Options = ();

  fn convert<'b>(
    scope: &mut v8::PinScope<'a, '_>,
    value: v8::Local<'a, v8::Value>,
    prefix: Cow<'static, str>,
    context: ContextFn<'b>,
    _options: &Self::Options,
  ) -> Result<Self, WebIdlError> {
    if !value.is_object() {
      return Ok(Self::Invalid(
        "The \"keyUsages\" argument must be an iterable object".to_string(),
      ));
    }
    match Vec::<String>::convert(
      scope,
      value,
      prefix,
      context,
      &Default::default(),
    ) {
      Ok(v) => Ok(Self::Valid(v)),
      Err(e) => Ok(Self::Invalid(e.to_string())),
    }
  }
}
