// Copyright 2018-2026 the Deno authors. MIT license.

// This module is intentionally thin: every WebCrypto algorithm body
// (`SubtleCrypto.{digest,encrypt,decrypt,sign,verify,deriveBits,deriveKey,
// importKey,exportKey,wrapKey,unwrapKey,generateKey,getPublicKey,
// encapsulateKey,encapsulateBits,decapsulateKey,decapsulateBits,supports}`,
// and the `Crypto.{getRandomValues,randomUUID,subtle}` members) is
// implemented natively on the cppgc-wrapped Rust classes in
// `ext/crypto/{crypto,subtle_crypto,crypto_key}.rs` and the per-algorithm
// modules they delegate to. What remains in JS is bookkeeping the v8 layer
// requires us to do outside cppgc: the privateCustomInspect decoration on
// the three prototypes, the lazy minting of the `Crypto` / `SubtleCrypto`
// singletons (cppgc allocations can't run at snapshot-build time), the
// structured-clone resurrection callback, and the small `deriveBits`
// forwarder that gives the spec-mandated `Function.length === 2`.

(function () {
const { core, primordials, internals } = __bootstrap;
const {
  op_crypto_is_crypto_key,
  op_crypto_is_seeded,
  op_crypto_key_clone_data,
  op_crypto_key_equals,
  op_crypto_key_inspect_slots,
  op_crypto_random_uuid_batch,
  Crypto,
  CryptoKey,
  SubtleCrypto,
} = core.ops;
const {
  ArrayBufferPrototype,
  FunctionPrototypeCall,
  MathTrunc,
  NumberIsFinite,
  ObjectAssign,
  ObjectDefineProperty,
  ObjectGetOwnPropertyDescriptor,
  ObjectPrototypeIsPrototypeOf,
  Promise,
  SafeArrayIterator,
  StringPrototypeSlice,
  SymbolFor,
  TypeError,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetSymbolToStringTag,
} = primordials;

const webidl = core.loadExtScript("ext:deno_webidl/00_webidl.js");
const { markNotSerializable } = core.loadExtScript(
  "ext:deno_web/13_message_port.js",
);
const {
  createFilteredInspectProxy,
  inspect: consoleInspect,
} = core.loadExtScript("ext:deno_web/01_console.js");
const { kKeyObject } = internals;
markNotSerializable(Crypto.prototype);
markNotSerializable(SubtleCrypto.prototype);

// op2-generated interface constructors expose the macro's internal
// new-target signal (`_: bool`) as a formal parameter, giving the
// constructor's `.length` a value of 1. Per Web IDL, the interface
// object's `.length` is the minimum-overload required-argument count -- 0
// for all three classes (`Crypto`, `CryptoKey`, `SubtleCrypto` have no
// constructor exposed). Also pin the `prototype` slot to non-writable:
// V8's FunctionTemplate-derived constructors default to a writable
// prototype, but Web IDL requires
// `{ writable: false, enumerable: false, configurable: false }`. The
// `configurable: false` slot is already set, and ECMAScript permits
// downgrading `writable: true -> false` on a non-configurable property.
function applyWebIdlInterfaceShape(interface_) {
  ObjectDefineProperty(interface_, "length", {
    __proto__: null,
    value: 0,
    writable: false,
    enumerable: false,
    configurable: true,
  });
  ObjectDefineProperty(interface_, "prototype", {
    __proto__: null,
    writable: false,
  });
}

// `CryptoKey` is the cppgc-wrapped Rust class imported above; the `type`,
// `extractable`, `usages` and `algorithm` getters and the underlying state
// all live in Rust (`ext/crypto/crypto_key.rs`). The JS shim attaches the
// structured-clone hostObjectBrand and custom inspect hooks to the prototype
// so `CryptoKey` instances carry zero own symbol properties and read their
// immutable native internal slots directly.
const CryptoKeyPrototype = CryptoKey.prototype;
ObjectDefineProperty(CryptoKeyPrototype, core.hostObjectBrand, {
  __proto__: null,
  value: function () {
    return op_crypto_key_clone_data(this);
  },
  enumerable: false,
  configurable: true,
  writable: true,
});
ObjectDefineProperty(
  CryptoKeyPrototype,
  SymbolFor("Deno.privateCustomInspect"),
  {
    __proto__: null,
    value: function (inspect, inspectOptions) {
      if (!op_crypto_is_crypto_key(this)) {
        if (typeof inspect !== "function") {
          const err = new TypeError(
            'Value of "this" must be of type CryptoKey',
          );
          err.code = "ERR_INVALID_THIS";
          throw err;
        }
        return inspect(
          createFilteredInspectProxy({
            object: this,
            evaluate: false,
            keys: [
              "type",
              "extractable",
              "algorithm",
              "usages",
            ],
          }),
          inspectOptions,
        );
      }
      const slots = op_crypto_key_inspect_slots(this);
      ObjectDefineProperty(slots, "constructor", {
        __proto__: null,
        value: CryptoKey,
        writable: true,
        enumerable: false,
        configurable: true,
      });
      return inspect(
        createFilteredInspectProxy({
          object: slots,
          evaluate: true,
          keys: [
            "type",
            "extractable",
            "algorithm",
            "usages",
          ],
        }),
        inspectOptions,
      );
    },
    enumerable: false,
    configurable: true,
    writable: true,
  },
);
ObjectDefineProperty(
  CryptoKeyPrototype,
  SymbolFor("nodejs.util.inspect.custom"),
  {
    __proto__: null,
    value: function (depth, options, inspectFn) {
      const slots = op_crypto_key_inspect_slots(this);
      if (depth < 0) {
        return "[CryptoKey]";
      }
      const opts = options != null
        ? ObjectAssign({ __proto__: null }, options, {
          depth: options.depth == null ? null : options.depth - 1,
        })
        : { __proto__: null };
      const fn = typeof inspectFn === "function" ? inspectFn : consoleInspect;
      return `CryptoKey ${fn(slots, opts)}`;
    },
    enumerable: false,
    configurable: true,
    writable: true,
  },
);
webidl.configureInterface(CryptoKey);
applyWebIdlInterfaceShape(CryptoKey);

// Structured-clone resurrection. The host-object brand stamped onto every
// CryptoKey by `make_crypto_key` (`ext/crypto/make_key.rs`) returns a
// snapshot with shape `{ type: "CryptoKey", keyType, extractable, usages,
// algorithm, keyData }`; the static method `CryptoKey.fromCloneData(data)`
// (`ext/crypto/node_interop.rs::from_clone_data`) parses the snapshot back
// into a freshly-minted cppgc instance.
core.registerCloneableResource(
  "CryptoKey",
  (data) => CryptoKey.fromCloneData(data),
);

function rejectWith(err) {
  return new Promise((_, reject) => reject(err));
}

function resolveWith(val) {
  return new Promise((resolve) => resolve(val));
}

function invalidThisError() {
  const err = new TypeError("Illegal invocation");
  err.code = "ERR_INVALID_THIS";
  return err;
}

// `SubtleCrypto.prototype.deriveBits` is a cppgc method declared with three
// formal params (`algorithm`, `baseKey`, `length`). The op2 macro has no
// way to declare an *optional* param while keeping the macro-level
// minimum-arg check, so we cannot use `#[required(2)]` (it would also cap
// the `Function.length` slot to 2 and route through `async_op_2`, which
// silently drops the third user argument before it reaches Rust -- see
// `setUpAsyncStub` in `libs/core/00_infra.js`). The spec (and WebIDL idl
// harness) requires `Function.length === 2` for
// `deriveBits(AlgorithmIdentifier, CryptoKey, optional unsigned long?)`,
// and methods must be plain functions (not `AsyncFunction`), so wrap the
// cppgc method in a plain forwarder whose declared params give `length === 2`.
const SubtleCryptoPrototype = SubtleCrypto.prototype;
const cppgcDeriveBits = SubtleCryptoPrototype.deriveBits;
const deriveBitsForwarder = {
  deriveBits(algorithm, baseKey, length = undefined) {
    if (this === undefined || this !== subtleSingleton) {
      return rejectWith(invalidThisError());
    }
    try {
      webidl.requiredArguments(
        arguments.length,
        2,
        "Failed to execute 'deriveBits' on 'SubtleCrypto'",
      );
      return FunctionPrototypeCall(
        cppgcDeriveBits,
        this,
        algorithm,
        baseKey,
        length,
      );
    } catch (err) {
      return rejectWith(err);
    }
  },
}.deriveBits;
ObjectDefineProperty(SubtleCryptoPrototype, "deriveBits", {
  __proto__: null,
  value: deriveBitsForwarder,
  writable: true,
  enumerable: true,
  configurable: true,
});

// Per WebIDL, SubtleCrypto methods return Promises and are plain functions
// (NOT `AsyncFunction` instances). Brand-check `this` first so an invalid
// receiver always rejects with `ERR_INVALID_THIS`, then forward to the cppgc
// method inside a `try`/`catch` so converter-level throws become rejected
// promises rather than synchronous exceptions.
function makePromiseForwarder(name, methodName, arity, isAsync) {
  const cppgc = SubtleCryptoPrototype[methodName];
  const prefix = `Failed to execute '${name}' on 'SubtleCrypto'`;
  const wrapper = {
    [methodName](...args) {
      if (this === undefined || this !== subtleSingleton) {
        return rejectWith(invalidThisError());
      }
      try {
        webidl.requiredArguments(args.length, arity, prefix);
        const res = FunctionPrototypeCall(
          cppgc,
          this,
          ...new SafeArrayIterator(args),
        );
        return isAsync ? res : resolveWith(res);
      } catch (err) {
        return rejectWith(err);
      }
    },
  }[methodName];
  // `Function.length` of `(...args) => ...` is 0, but the WebIDL idl-harness
  // test (`SubtleCrypto interface: operation <name>(...)`) requires it to
  // match the operation's required-argument count per the spec.
  ObjectDefineProperty(wrapper, "length", {
    __proto__: null,
    value: arity,
    configurable: true,
  });
  ObjectDefineProperty(SubtleCryptoPrototype, name, {
    __proto__: null,
    value: wrapper,
    writable: true,
    enumerable: true,
    configurable: true,
  });
}
makePromiseForwarder("digest", "digest", 2, true);
makePromiseForwarder("encrypt", "encrypt", 3, true);
makePromiseForwarder("decrypt", "decrypt", 3, true);
makePromiseForwarder("sign", "sign", 3, true);
makePromiseForwarder("verify", "verify", 4, true);
makePromiseForwarder("deriveKey", "deriveKey", 5, true);
makePromiseForwarder("importKey", "importKey", 5, false);
makePromiseForwarder("exportKey", "exportKey", 2, true);
makePromiseForwarder("generateKey", "generateKey", 3, true);
makePromiseForwarder("getPublicKey", "getPublicKey", 2, false);
makePromiseForwarder("wrapKey", "wrapKey", 4, true);
makePromiseForwarder("unwrapKey", "unwrapKey", 7, false);
makePromiseForwarder("encapsulateBits", "encapsulateBits", 2, true);
makePromiseForwarder("encapsulateKey", "encapsulateKey", 5, false);
makePromiseForwarder("decapsulateBits", "decapsulateBits", 3, true);
makePromiseForwarder("decapsulateKey", "decapsulateKey", 6, false);

// `SubtleCrypto`'s prototype keeps a single privateCustomInspect helper so
// `Deno.inspect(crypto.subtle)` prints `SubtleCrypto {}` rather than the
// internal cppgc shape.
ObjectAssign(SubtleCryptoPrototype, {
  [SymbolFor("Deno.privateCustomInspect")](inspect, inspectOptions) {
    return `${this.constructor.name} ${inspect({}, inspectOptions)}`;
  },
});

const cppgcSupports = SubtleCrypto.supports;
const supportsForwarder = {
  supports(operation, algorithm, lengthOrHash = undefined) {
    if (arguments.length < 2) {
      const err = new TypeError(
        `Failed to execute 'supports' on 'SubtleCrypto': 2 arguments required, but only ${arguments.length} present.`,
      );
      err.code = "ERR_MISSING_ARGS";
      throw err;
    }
    if (lengthOrHash !== undefined && lengthOrHash !== null) {
      if (typeof lengthOrHash === "number") {
        const trunc = MathTrunc(lengthOrHash);
        if (
          !NumberIsFinite(lengthOrHash) ||
          trunc < 0 ||
          trunc > 0xffffffff
        ) {
          const err = new TypeError(
            "Failed to execute 'supports' on 'SubtleCrypto': Value is outside the 'unsigned long' value range.",
          );
          err.code = "ERR_OUT_OF_RANGE";
          throw err;
        }
      } else if (typeof lengthOrHash === "symbol") {
        throw new TypeError(
          "Failed to execute 'supports' on 'SubtleCrypto': Cannot convert a Symbol value to a string.",
        );
      }
    }
    return cppgcSupports(operation, algorithm, lengthOrHash);
  },
}.supports;
ObjectDefineProperty(SubtleCrypto, "supports", {
  __proto__: null,
  value: supportsForwarder,
  writable: true,
  enumerable: true,
  configurable: true,
});

webidl.configureInterface(SubtleCrypto);
applyWebIdlInterfaceShape(SubtleCrypto);

// The `SubtleCrypto` singleton (reachable as `globalThis.crypto.subtle`) is
// minted lazily: `SubtleCrypto.create()` (a static method on the cppgc
// class) allocates the cppgc-wrapped instance, because the cppgc heap
// isn't attached to the V8 isolate at snapshot-build time. The first
// runtime read of `crypto.subtle` calls `getSubtleSingleton`, which also
// stamps the `webidl.brand` symbol onto the instance so the
// `assertBranded` checks at the top of every method body pass. The same
// call hands `webidl.brand` and `kKeyObject` to Rust so freshly-minted
// `CryptoKey`s carry both brands.
let subtleSingleton;
function getSubtleSingleton() {
  if (subtleSingleton === undefined) {
    Crypto.registerSymbols(webidl.brand, kKeyObject);
    subtleSingleton = SubtleCrypto.create();
    subtleSingleton[webidl.brand] = webidl.brand;
  }
  return subtleSingleton;
}

// `Crypto` is the cppgc-wrapped Rust class imported above. `getRandomValues`
// and the `subtle` getter are implemented natively in `crypto.rs`. The normal
// `randomUUID` path batches complete UUID strings so calls after a refill stay
// in JS; seeded runtimes use the native method to preserve exact RNG call order.
const CryptoPrototype = Crypto.prototype;
const cppgcGetRandomValues = CryptoPrototype.getRandomValues;
const cppgcRandomUUID = CryptoPrototype.randomUUID;

let arrayBufferGetImmutable;
let checkedImmutableGetter = false;

function getRandomValues(typedArray) {
  if (arguments.length === 0) {
    return FunctionPrototypeCall(cppgcGetRandomValues, this);
  }
  if (this === cryptoSingleton && core.isTypedArray(typedArray)) {
    if (!checkedImmutableGetter) {
      checkedImmutableGetter = true;
      arrayBufferGetImmutable = ObjectGetOwnPropertyDescriptor(
        ArrayBufferPrototype,
        "immutable",
      )?.get;
    }
    if (arrayBufferGetImmutable !== undefined) {
      const byteLength = TypedArrayPrototypeGetByteLength(typedArray);
      if (byteLength > 0 && byteLength <= 65536) {
        const tag = TypedArrayPrototypeGetSymbolToStringTag(typedArray);
        if (
          tag !== "Float16Array" &&
          tag !== "Float32Array" &&
          tag !== "Float64Array"
        ) {
          const buffer = TypedArrayPrototypeGetBuffer(typedArray);
          if (
            core.isArrayBuffer(buffer) &&
            FunctionPrototypeCall(arrayBufferGetImmutable, buffer)
          ) {
            const err = new TypeError(
              "The 'buf' argument must not be backed by an immutable ArrayBuffer",
            );
            err.code = "ERR_INVALID_ARG_VALUE";
            throw err;
          }
        }
      }
    }
  }
  return FunctionPrototypeCall(cppgcGetRandomValues, this, typedArray);
}

ObjectDefineProperty(CryptoPrototype, "getRandomValues", {
  __proto__: null,
  value: getRandomValues,
  writable: true,
  enumerable: true,
  configurable: true,
});

const UUID_STRING_BYTES = 36;
const UUID_BATCH_SIZE = 128;
let uuidBatchData;
let uuidBatch = UUID_BATCH_SIZE;

function randomUUID() {
  if (this !== cryptoSingleton || usesSeededRng) {
    return FunctionPrototypeCall(cppgcRandomUUID, this);
  }
  if (uuidBatch === UUID_BATCH_SIZE) {
    uuidBatchData = op_crypto_random_uuid_batch();
    uuidBatch = 0;
  }
  const start = uuidBatch++ * UUID_STRING_BYTES;
  return StringPrototypeSlice(
    uuidBatchData,
    start,
    start + UUID_STRING_BYTES,
  );
}

ObjectDefineProperty(CryptoPrototype, "randomUUID", {
  __proto__: null,
  value: randomUUID,
  writable: true,
  enumerable: true,
  configurable: true,
});
ObjectDefineProperty(CryptoPrototype, SymbolFor("Deno.privateCustomInspect"), {
  __proto__: null,
  value: function (inspect, inspectOptions) {
    return inspect(
      createFilteredInspectProxy({
        object: this,
        evaluate: ObjectPrototypeIsPrototypeOf(CryptoPrototype, this),
        keys: ["subtle"],
      }),
      inspectOptions,
    );
  },
  enumerable: false,
  configurable: true,
  writable: true,
});
webidl.configureInterface(Crypto);
applyWebIdlInterfaceShape(Crypto);

let cryptoSingleton;
let usesSeededRng = false;
function getCryptoSingleton() {
  if (cryptoSingleton === undefined) {
    cryptoSingleton = Crypto.create(getSubtleSingleton());
    usesSeededRng = op_crypto_is_seeded();
    // Stamp the WebIDL brand so `Reflect.getPrototypeOf(crypto)` and
    // the IDL `Crypto interface: operation randomUUID()` invariants
    // resolve through the same brand-check path as `SubtleCrypto`.
    cryptoSingleton[webidl.brand] = webidl.brand;
  }
  return cryptoSingleton;
}

// Bridge functions for Node.js KeyObject interop -- thin trampolines onto
// the cppgc static methods declared on the `CryptoKey` class in
// `ext/crypto/crypto_key.rs` (which delegate to `node_interop.rs`).
function cryptoKeyExportNodeKeyMaterial(cryptoKey) {
  return CryptoKey.exportNodeMaterial(cryptoKey);
}

function importCryptoKeySync(format, keyData, algorithm, extractable, usages) {
  return CryptoKey.importSync(format, keyData, algorithm, extractable, usages);
}

return {
  Crypto,
  get crypto() {
    return getCryptoSingleton();
  },
  CryptoKey,
  cryptoKeyEquals: op_crypto_key_equals,
  cryptoKeyExportNodeKeyMaterial,
  importCryptoKeySync,
  isCryptoKey: op_crypto_is_crypto_key,
  SubtleCrypto,
};
})();
