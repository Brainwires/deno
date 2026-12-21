// Copyright 2018-2026 the Deno authors. MIT license.

//! WebCrypto `CryptoKey` as a cppgc-wrapped Rust object.
//!
//! The class identity (`CryptoKey`, `CryptoKey.prototype`) and the per-key
//! state -- `type`, `extractable`, `algorithm`, `usages`, and the internal
//! handle pointing at the key material in [`crate::key_store`] -- all live
//! on this Rust struct. The JS shim only attaches the inspector hook and
//! the structured-clone `hostObjectBrand` to the prototype/instance.

use std::ffi::CStr;

use deno_core::GarbageCollected;
use deno_core::cppgc::try_unwrap_cppgc_object;
use deno_core::op2;
use deno_core::v8;
use deno_core::webidl::WebIdlInterfaceConverter;

use crate::make_key::AlgorithmDict;
use crate::make_key::build_algorithm_object;
use crate::make_key::build_host_object_snapshot;
use crate::make_key::build_usages_array;
use crate::shared::RawKeyData;
use crate::shared::ShaHash;
use crate::shared::SharedError;

/// `CryptoKey.type` — the lowercase string returned by the `type` getter.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CryptoKeyType {
  Public,
  Private,
  Secret,
}

impl CryptoKeyType {
  fn as_str(self) -> &'static str {
    match self {
      Self::Public => "public",
      Self::Private => "private",
      Self::Secret => "secret",
    }
  }
}

pub struct CryptoKey {
  key_type: CryptoKeyType,
  extractable: bool,
  /// The cached `KeyUsage` array returned by the `usages` getter (`SameObject`).
  /// Mutable from user JS; internal operations read `internal_usages` instead.
  usages: v8::Global<v8::Value>,
  /// The cached algorithm dictionary returned by the `algorithm` getter
  /// (`SameObject`). Mutable from user JS; internal operations read
  /// `internal_algorithm` instead.
  algorithm: v8::Global<v8::Value>,
  /// Immutable native internal `[[algorithm]]` slot.
  internal_algorithm: AlgorithmDict,
  /// Immutable native internal `[[usages]]` slot.
  internal_usages: Vec<String>,
  /// Immutable native key material backing this key.
  raw: RawKeyData,
}

impl WebIdlInterfaceConverter for CryptoKey {
  const NAME: &'static str = "CryptoKey";
}

// SAFETY: All v8 values are stored in `v8::Global`, which is its own
// strong root for V8's GC; cppgc has no Rust-side fields to trace.
unsafe impl GarbageCollected for CryptoKey {
  fn trace(&self, _visitor: &mut v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static CStr {
    c"CryptoKey"
  }
}

#[op2]
impl CryptoKey {
  /// `new CryptoKey()` is illegal per the WebCrypto spec.
  #[constructor]
  #[cppgc]
  fn constructor(_: bool) -> Result<CryptoKey, SharedError> {
    Err(SharedError::IllegalConstructor)
  }

  #[getter]
  #[string]
  #[rename("type")]
  fn r#type(&self) -> &'static str {
    self.key_type.as_str()
  }

  #[getter]
  fn extractable(&self) -> bool {
    self.extractable
  }

  #[getter]
  fn usages<'s>(
    &self,
    scope: &mut v8::PinScope<'s, '_>,
  ) -> v8::Local<'s, v8::Value> {
    v8::Local::new(scope, &self.usages)
  }

  #[getter]
  fn algorithm<'s>(
    &self,
    scope: &mut v8::PinScope<'s, '_>,
  ) -> v8::Local<'s, v8::Value> {
    v8::Local::new(scope, &self.algorithm)
  }

  /// Internal `CryptoKey.exportNodeMaterial(key)` — used by the
  /// `ext/node/polyfills/internal/crypto/keys.ts` interop bridge.
  /// Returns `{ type, data: Uint8Array }`.
  #[rename("exportNodeMaterial")]
  #[required(1)]
  #[static_method]
  fn export_node_material<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: v8::Local<'s, v8::Value>,
  ) -> Result<v8::Local<'s, v8::Value>, crate::CryptoError> {
    crate::node_interop::export_node_key_material(scope, key)
  }

  /// Internal `CryptoKey.fromCloneData(data)` — reconstructs a
  /// `CryptoKey` from the snapshot produced by the host-object brand
  /// during structured clone. Used by the JS `registerCloneableResource`
  /// callback.
  #[rename("fromCloneData")]
  #[required(1)]
  #[static_method]
  fn from_clone_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
  ) -> Result<v8::Local<'s, v8::Object>, crate::CryptoError> {
    crate::node_interop::from_clone_data(scope, data)
  }

  /// Internal `CryptoKey.importSync(format, keyData, algorithm,
  /// extractable, usages)` — synchronous version of
  /// `SubtleCrypto.importKey` for `ext/node/polyfills/internal/crypto/keys.ts`.
  #[rename("importSync")]
  #[required(5)]
  #[static_method]
  fn import_sync<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    #[webidl] format: crate::subtle_export_key::KeyFormat,
    key_data: v8::Local<'s, v8::Value>,
    #[webidl] algorithm: crate::subtle_import_key::ImportAlgorithm,
    extractable: bool,
    #[webidl] usages: Vec<String>,
  ) -> Result<v8::Local<'s, v8::Object>, crate::CryptoError> {
    crate::node_interop::import_sync(
      scope,
      format,
      key_data,
      algorithm,
      extractable,
      usages,
    )
  }
}

#[allow(
  dead_code,
  reason = "wired up incrementally as each SubtleCrypto method moves into Rust"
)]
impl CryptoKey {
  pub fn key_type(&self) -> CryptoKeyType {
    self.key_type
  }

  pub fn extractable_(&self) -> bool {
    self.extractable
  }

  pub fn algorithm_name(&self) -> &str {
    &self.internal_algorithm.name
  }

  pub fn algorithm_length(&self) -> Option<u32> {
    self.internal_algorithm.length
  }

  pub fn algorithm_hash(&self) -> Option<ShaHash> {
    match self.internal_algorithm.hash_name.as_deref()? {
      "SHA-1" => Some(ShaHash::Sha1),
      "SHA-256" => Some(ShaHash::Sha256),
      "SHA-384" => Some(ShaHash::Sha384),
      "SHA-512" => Some(ShaHash::Sha512),
      "SHA3-256" => Some(ShaHash::Sha3_256),
      "SHA3-384" => Some(ShaHash::Sha3_384),
      "SHA3-512" => Some(ShaHash::Sha3_512),
      _ => None,
    }
  }

  pub fn algorithm_named_curve(&self) -> Option<&str> {
    self.internal_algorithm.named_curve.as_deref()
  }

  pub fn internal_algorithm(&self) -> &AlgorithmDict {
    &self.internal_algorithm
  }

  pub fn internal_usages(&self) -> &[String] {
    &self.internal_usages
  }

  pub fn raw_data(&self) -> &RawKeyData {
    &self.raw
  }
}

impl CryptoKey {
  /// Construct a `CryptoKey` from its slot values. Used by the Rust-side
  /// `make_crypto_key` helper that replaces the legacy JS `constructKey`.
  #[allow(clippy::too_many_arguments, reason = "slot-by-slot constructor")]
  pub fn from_parts(
    scope: &mut v8::PinScope<'_, '_>,
    key_type: CryptoKeyType,
    extractable: bool,
    usages: v8::Local<v8::Value>,
    algorithm: v8::Local<v8::Value>,
    internal_algorithm: AlgorithmDict,
    internal_usages: Vec<String>,
    raw: RawKeyData,
  ) -> Self {
    Self {
      key_type,
      extractable,
      usages: v8::Global::new(scope, usages),
      algorithm: v8::Global::new(scope, algorithm),
      internal_algorithm,
      internal_usages,
      raw,
    }
  }
}

/// Brand check for `CryptoKey` cppgc objects without touching JS prototypes,
/// symbols, or `Symbol.hasInstance`.
#[op2(fast)]
pub fn op_crypto_is_crypto_key<'s>(
  scope: &mut v8::PinScope<'s, '_>,
  value: v8::Local<'s, v8::Value>,
) -> bool {
  try_unwrap_cppgc_object::<CryptoKey>(scope, value).is_some()
}

/// Produce the structured-clone snapshot directly from the immutable native
/// internal slots of a `CryptoKey`. Rejects non-`CryptoKey` receivers with
/// `TypeError [ERR_INVALID_THIS]`.
#[op2]
pub fn op_crypto_key_clone_data<'s>(
  scope: &mut v8::PinScope<'s, '_>,
  value: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, SharedError> {
  let key = try_unwrap_cppgc_object::<CryptoKey>(scope, value)
    .ok_or(SharedError::InvalidThis)?;
  let usages: Vec<&str> =
    key.internal_usages.iter().map(String::as_str).collect();
  Ok(build_host_object_snapshot(
    scope,
    key.key_type,
    key.extractable,
    &usages,
    &key.internal_algorithm,
    &key.raw,
  ))
}

/// Build a fresh `{ type, extractable, algorithm, usages }` snapshot from
/// the native internal slots for `Deno.privateCustomInspect` / `util.inspect`.
/// Rejects non-`CryptoKey` receivers with `TypeError [ERR_INVALID_THIS]`.
#[op2]
pub fn op_crypto_key_inspect_slots<'s>(
  scope: &mut v8::PinScope<'s, '_>,
  value: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Object>, SharedError> {
  let key = try_unwrap_cppgc_object::<CryptoKey>(scope, value)
    .ok_or(SharedError::InvalidThis)?;
  let obj = v8::Object::new(scope);

  let type_key = v8::String::new_from_one_byte(
    scope,
    b"type",
    v8::NewStringType::Internalized,
  )
  .unwrap();
  let type_val = v8::String::new(scope, key.key_type.as_str()).unwrap();
  obj.create_data_property(scope, type_key.into(), type_val.into());

  let ext_key = v8::String::new_from_one_byte(
    scope,
    b"extractable",
    v8::NewStringType::Internalized,
  )
  .unwrap();
  let ext_val = v8::Boolean::new(scope, key.extractable);
  obj.create_data_property(scope, ext_key.into(), ext_val.into());

  let alg_key = v8::String::new_from_one_byte(
    scope,
    b"algorithm",
    v8::NewStringType::Internalized,
  )
  .unwrap();
  let alg_val = build_algorithm_object(scope, &key.internal_algorithm);
  obj.create_data_property(scope, alg_key.into(), alg_val.into());

  let usages_key = v8::String::new_from_one_byte(
    scope,
    b"usages",
    v8::NewStringType::Internalized,
  )
  .unwrap();
  let usages_refs: Vec<&str> =
    key.internal_usages.iter().map(String::as_str).collect();
  let usages_val = build_usages_array(scope, &usages_refs);
  obj.create_data_property(scope, usages_key.into(), usages_val.into());

  Ok(obj)
}

/// Deep-equality comparison of the native internal slots of two `CryptoKey`s
/// for `assert.deepStrictEqual`.
#[op2(fast)]
pub fn op_crypto_key_equals<'s>(
  scope: &mut v8::PinScope<'s, '_>,
  a: v8::Local<'s, v8::Value>,
  b: v8::Local<'s, v8::Value>,
) -> bool {
  let Some(ka) = try_unwrap_cppgc_object::<CryptoKey>(scope, a) else {
    return false;
  };
  let Some(kb) = try_unwrap_cppgc_object::<CryptoKey>(scope, b) else {
    return false;
  };
  ka.key_type == kb.key_type
    && ka.extractable == kb.extractable
    && ka.internal_algorithm == kb.internal_algorithm
    && ka.internal_usages == kb.internal_usages
    && ka.raw == kb.raw
}
