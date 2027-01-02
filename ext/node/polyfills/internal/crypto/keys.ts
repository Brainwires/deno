// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

// deno-lint-ignore-file no-explicit-any

(function () {
const { core, primordials } = __bootstrap;

const {
  ArrayBufferIsView,
  ArrayPrototypeIncludes,
  ArrayPrototypeSlice,
  ArrayPrototypeSome,
  DataViewPrototype,
  DataViewPrototypeGetBuffer,
  DataViewPrototypeGetByteLength,
  DataViewPrototypeGetByteOffset,
  ObjectDefineProperties,
  ObjectDefineProperty,
  ObjectHasOwn,
  ObjectPrototypeIsPrototypeOf,
  SafeWeakMap,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  SymbolToStringTag,
  TypeError,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
  Uint8Array,
  Uint8ArrayPrototype,
  WeakMapPrototypeGet,
  WeakMapPrototypeSet,
} = primordials;

const {
  op_node_create_ec_jwk,
  op_node_create_ed_raw,
  op_node_create_raw_asymmetric_key,
  op_node_create_akp_jwk,
  op_node_create_private_key,
  op_node_create_public_key,
  op_node_create_rsa_jwk,
  op_node_create_secret_key,
  op_crypto_key_inspect_slots,
  op_node_derive_public_key_from_private_key,
  op_node_export_private_key_der,
  op_node_export_private_key_jwk,
  op_node_export_private_key_pem,
  op_node_export_private_key_raw,
  op_node_export_public_key_der,
  op_node_export_public_key_jwk,
  op_node_export_public_key_pem,
  op_node_export_public_key_raw,
  op_node_export_secret_key,
  op_node_export_secret_key_b64url,
  op_node_get_asymmetric_key_details,
  op_node_get_asymmetric_key_type,
  op_node_get_symmetric_key_size,
  op_node_key_equals,
  op_node_key_type,
} = core.ops;

const {
  cryptoKeyExportNodeKeyMaterial,
  importCryptoKeySync,
} = core.loadExtScript("ext:deno_crypto/00_crypto.js");

const { kHandle } = core.loadExtScript(
  "ext:deno_node/internal/crypto/constants.ts",
);

const {
  ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS,
  ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_INVALID_THIS,
  NodeError,
  NodeTypeError,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { notImplemented } = core.loadExtScript("ext:deno_node/_utils.ts");
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const {
  isAnyArrayBuffer,
  isArrayBufferView,
} = core.loadExtScript("ext:deno_node/internal/util/types.ts");
const { hideStackFrames } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const {
  getKeyObjectHandleRaw,
  getKeyObjectSlot,
  isCryptoKey,
  isKeyObject,
  setKeyObjectSlot,
} = core.loadExtScript("ext:deno_node/internal/crypto/_keys.ts");

const lazyProcess = core.createLazyLoader("node:process");
let warnedCryptoKeyArgument = false;
let warnedNonExtractableFrom = false;

// DEP0203: a CryptoKey passed where node:crypto takes a key.
function warnCryptoKeyArgument() {
  if (warnedCryptoKeyArgument) return;
  warnedCryptoKeyArgument = true;
  lazyProcess().default.emitWarning(
    "Passing a CryptoKey to node:crypto functions is deprecated.",
    "DeprecationWarning",
    "DEP0203",
  );
}
const {
  validateObject,
  validateOneOf,
  validateJwkString,
  validateString,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");

const getArrayBufferOrView = hideStackFrames(
  (
    buffer: ArrayBufferView | ArrayBuffer | string | Buffer,
    name: string,
    encoding?: any,
  ):
    | ArrayBuffer
    | SharedArrayBuffer
    | Buffer
    | DataView
    | BigInt64Array
    | BigUint64Array
    | Float32Array
    | Float64Array
    | Int8Array
    | Int16Array
    | Int32Array
    | Uint8Array
    | Uint8ClampedArray
    | Uint16Array
    | Uint32Array => {
    if (isAnyArrayBuffer(buffer)) {
      return new Uint8Array(buffer);
    }
    if (typeof buffer === "string") {
      if (encoding === "buffer") {
        encoding = "utf8";
      }
      return Buffer.from(buffer, encoding);
    }
    if (ObjectPrototypeIsPrototypeOf(DataViewPrototype, buffer)) {
      return new Uint8Array(
        DataViewPrototypeGetBuffer(buffer),
        DataViewPrototypeGetByteOffset(buffer),
        DataViewPrototypeGetByteLength(buffer),
      );
    }
    if (!isArrayBufferView(buffer)) {
      throw new ERR_INVALID_ARG_TYPE(
        name,
        [
          "string",
          "ArrayBuffer",
          "Buffer",
          "TypedArray",
          "DataView",
        ],
        buffer,
      );
    }
    return buffer;
  },
);

const kConsumePublic = 0;
const kConsumePrivate = 1;
const kCreatePublic = 2;
const kCreatePrivate = 3;

class KeyObject {
  constructor(type: any, handle: any) {
    if (type !== "secret" && type !== "public" && type !== "private") {
      throw new ERR_INVALID_ARG_VALUE("type", type);
    }

    if (typeof handle !== "object") {
      throw new ERR_INVALID_ARG_TYPE("handle", "object", handle);
    }

    setKeyObjectSlot(this, type, handle);
  }

  get type(): any {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined) {
      throw new ERR_INVALID_THIS("KeyObject");
    }
    return slot.type;
  }

  static from(key: CryptoKey): KeyObject {
    if (!isCryptoKey(key)) {
      throw new ERR_INVALID_ARG_TYPE("key", "CryptoKey", key);
    }
    const { extractable } = op_crypto_key_inspect_slots(key);
    if (!extractable && !warnedNonExtractableFrom) {
      warnedNonExtractableFrom = true;
      lazyProcess().default.emitWarning(
        "Passing a non-extractable CryptoKey to KeyObject.from() is deprecated.",
        "DeprecationWarning",
        "DEP0204",
      );
    }
    return keyObjectFromCryptoKey(key);
  }

  equals(otherKeyObject: KeyObject): boolean {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined) {
      throw new ERR_INVALID_THIS("KeyObject");
    }
    if (!isKeyObject(otherKeyObject)) {
      throw new ERR_INVALID_ARG_TYPE(
        "otherKeyObject",
        "KeyObject",
        otherKeyObject,
      );
    }

    return op_node_key_equals(
      slot.handle,
      getKeyObjectHandleRaw(otherKeyObject),
    );
  }

  export(_options?: unknown): string | Buffer | JsonWebKey {
    notImplemented("crypto.KeyObject.prototype.export");
  }
}

function keyObjectEquals(a: KeyObject, b: KeyObject): boolean {
  const slotA = getKeyObjectSlot(a);
  const slotB = getKeyObjectSlot(b);
  if (slotA === undefined || slotB === undefined) {
    return false;
  }
  return op_node_key_equals(slotA.handle, slotB.handle);
}

const cryptoKeyHandles = new SafeWeakMap<CryptoKey, any>();

function toOpBytes(val: any): Uint8Array | undefined {
  if (val === undefined) {
    return undefined;
  }
  if (isAnyArrayBuffer(val)) {
    return new Uint8Array(val);
  }
  if (ObjectPrototypeIsPrototypeOf(DataViewPrototype, val)) {
    return new Uint8Array(
      DataViewPrototypeGetBuffer(val),
      DataViewPrototypeGetByteOffset(val),
      DataViewPrototypeGetByteLength(val),
    );
  }
  if (
    ArrayBufferIsView(val) &&
    !ObjectPrototypeIsPrototypeOf(Uint8ArrayPrototype, val)
  ) {
    return new Uint8Array(
      TypedArrayPrototypeGetBuffer(val),
      TypedArrayPrototypeGetByteOffset(val),
      TypedArrayPrototypeGetByteLength(val),
    );
  }
  return val;
}

// Node.js internal helper exposed on `internal/crypto/keys` to inspect the
// underlying KeyObject handle of a CryptoKey without triggering DEP0204.
// Both `prepareAsymmetricKey(key, ctx).data` and `getCryptoKeyHandle(key)`
// must return the exact same cached handle object, and the handle exposes
// `.export()` matching Node's `KeyObjectHandle.prototype.export`.
function getCryptoKeyHandle(key: CryptoKey): any {
  if (!isCryptoKey(key)) {
    throw new ERR_INVALID_ARG_TYPE("key", "CryptoKey", key);
  }
  let handle = WeakMapPrototypeGet(cryptoKeyHandles, key);
  if (handle === undefined) {
    const { type, data } = cryptoKeyExportNodeKeyMaterial(key);
    if (type === "secret") {
      handle = op_node_create_secret_key(data);
    } else if (type === "public") {
      handle = op_node_create_public_key(data, "der", "spki");
    } else {
      handle = op_node_create_private_key(data, "der", "pkcs8", undefined);
    }
    ObjectDefineProperty(handle, "export", {
      __proto__: null,
      configurable: true,
      writable: true,
      value() {
        if (op_node_key_type(handle) === "secret") {
          return Buffer.from(op_node_export_secret_key(handle));
        }
        return keyObjectFromCryptoKey(key).export();
      },
    });
    WeakMapPrototypeSet(cryptoKeyHandles, key, handle);
  }
  return handle;
}

// The KeyObject for a CryptoKey, without KeyObject.from()'s DEP0204 warning
// (the node:crypto functions that take a CryptoKey warn DEP0203 instead).
function keyObjectFromCryptoKey(key: CryptoKey): KeyObject {
  const handle = getCryptoKeyHandle(key);
  const keyType = op_node_key_type(handle);
  if (keyType === "secret") {
    return new SecretKeyObject(handle);
  } else if (keyType === "public") {
    return new PublicKeyObject(handle);
  }
  return new PrivateKeyObject(handle);
}

function getCryptoKeyHandleForContext(key: CryptoKey, ctx: number) {
  if (ctx === kCreatePrivate) {
    throw new ERR_INVALID_ARG_TYPE(
      "key",
      ["string", "ArrayBuffer", "Buffer", "TypedArray", "DataView"],
      key,
    );
  }
  const { type: keyType } = op_crypto_key_inspect_slots(key);
  if (keyType !== "private") {
    if (ctx === kConsumePrivate || ctx === kCreatePublic) {
      throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(keyType, "private");
    }
    if (keyType !== "public") {
      throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(
        keyType,
        "private or public",
      );
    }
  }
  return getCryptoKeyHandle(key);
}

ObjectDefineProperties(KeyObject.prototype, {
  [SymbolToStringTag]: {
    // @ts-expect-error __proto__ is magic
    __proto__: null,
    configurable: true,
    value: "KeyObject",
  },
});

function getKeyObjectHandle(key: KeyObject, ctx?: number) {
  const slot = getKeyObjectSlot(key);
  if (ctx === undefined) {
    return slot?.handle;
  }
  if (ctx === kCreatePrivate) {
    throw new ERR_INVALID_ARG_TYPE(
      "key",
      ["string", "ArrayBuffer", "Buffer", "TypedArray", "DataView"],
      key,
    );
  }

  const keyType = slot ? slot.type : key.type;
  if (keyType !== "private") {
    if (ctx === kConsumePrivate || ctx === kCreatePublic) {
      throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(keyType, "private");
    }
    if (keyType !== "public") {
      throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(
        keyType,
        "private or public",
      );
    }
  }

  return slot ? slot.handle : key[kHandle];
}

const kAkpAlgs = [
  "ML-DSA-44",
  "ML-DSA-65",
  "ML-DSA-87",
  "ML-KEM-768",
  "ML-KEM-1024",
];
const kOkpCurves = ["Ed25519", "Ed448", "X25519", "X448"];

function getKeyObjectHandleFromJwk(key, ctx) {
  validateObject(key, "key");
  validateOneOf(
    key.kty,
    "key.kty",
    ["RSA", "EC", "OKP", "AKP"],
  );
  const isPublic = ctx === kConsumePublic || ctx === kCreatePublic;

  if (key.kty === "AKP") {
    const alg = key.alg;
    if (typeof alg !== "string" || !ArrayPrototypeIncludes(kAkpAlgs, alg)) {
      throw new NodeError(
        "ERR_CRYPTO_INVALID_JWK",
        'Unsupported JWK AKP "alg"',
      );
    }
    const pub = key.pub;
    if (typeof pub !== "string") {
      throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK AKP key");
    }
    let priv: string | null = null;
    if (!isPublic) {
      const rawPriv = key.priv;
      if (rawPriv === undefined) {
        throw new NodeError(
          "ERR_CRYPTO_INVALID_JWK",
          "JWK does not contain private key material",
        );
      }
      if (typeof rawPriv !== "string") {
        throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK AKP key");
      }
      priv = rawPriv;
    }
    return op_node_create_akp_jwk(alg, pub, priv, isPublic);
  }

  if (key.kty === "OKP") {
    const crv = key.crv;
    if (typeof crv !== "string" || !ArrayPrototypeIncludes(kOkpCurves, crv)) {
      throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK OKP key");
    }
    const x = key.x;
    if (typeof x !== "string") {
      throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK OKP key");
    }
    let d: string | undefined;
    if (!isPublic) {
      const rawD = key.d;
      if (typeof rawD !== "string") {
        throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK OKP key");
      }
      d = rawD;
    }

    const expectedLen = crv === "Ed448" ? 57 : crv === "X448" ? 56 : 32;
    const xData = Buffer.from(x, "base64url");
    if (TypedArrayPrototypeGetByteLength(xData) !== expectedLen) {
      throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK OKP key");
    }
    if (isPublic) {
      return op_node_create_ed_raw(crv, xData, true);
    }

    const dData = Buffer.from(d!, "base64url");
    if (TypedArrayPrototypeGetByteLength(dData) !== expectedLen) {
      throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK OKP key");
    }

    const handle = op_node_create_ed_raw(crv, dData, false);
    const pubHandle = op_node_derive_public_key_from_private_key(handle);
    const derivedPub = op_node_export_public_key_raw(pubHandle, false);
    if (TypedArrayPrototypeGetByteLength(derivedPub) !== expectedLen) {
      throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK OKP key");
    }
    for (let i = 0; i < expectedLen; i++) {
      if (derivedPub[i] !== xData[i]) {
        throw new NodeError("ERR_CRYPTO_INVALID_JWK", "Invalid JWK OKP key");
      }
    }
    return handle;
  }

  if (key.kty === "EC") {
    validateJwkString(key.crv, "key.crv");
    validateJwkString(key.x, "key.x");
    validateJwkString(key.y, "key.y");

    if (!isPublic) {
      validateJwkString(key.d, "key.d");
    }

    return op_node_create_ec_jwk(key, isPublic);
  }

  // RSA
  validateJwkString(key.n, "key.n");
  validateJwkString(key.e, "key.e");

  const jwk = {
    kty: key.kty,
    n: key.n,
    e: key.e,
  };

  if (!isPublic) {
    validateJwkString(key.d, "key.d");
    validateJwkString(key.p, "key.p");
    validateJwkString(key.q, "key.q");
    validateJwkString(key.dp, "key.dp");
    validateJwkString(key.dq, "key.dq");
    validateJwkString(key.qi, "key.qi");
    jwk.d = key.d;
    jwk.p = key.p;
    jwk.q = key.q;
    jwk.dp = key.dp;
    jwk.dq = key.dq;
    jwk.qi = key.qi;
  }

  return op_node_create_rsa_jwk(jwk, isPublic);
}

function isStringOrBuffer(val: unknown): boolean {
  return typeof val === "string" ||
    isArrayBufferView(val) ||
    isAnyArrayBuffer(val) ||
    Buffer.isBuffer(val);
}

// Key types `createPublicKey` / `createPrivateKey` import from the raw-*
// formats, and the ones Node knows but refuses raw input for
// (ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS). Any other name is
// ERR_INVALID_ARG_VALUE; that includes ML-KEM-512, which BoringSSL lacks.
const kRawKeyTypes = [
  "ec",
  "ed25519",
  "x25519",
  "ed448",
  "x448",
  "ml-dsa-44",
  "ml-dsa-65",
  "ml-dsa-87",
  "ml-kem-768",
  "ml-kem-1024",
];
const kRawIncompatibleKeyTypes = ["rsa", "rsa-pss", "dsa", "dh"];

function prepareAsymmetricKey(
  key: any,
  ctx: number,
  objName = "key",
): any {
  if (isKeyObject(key)) {
    const handle = getKeyObjectHandle(key, ctx);
    return {
      // @ts-ignore __proto__ is magic
      __proto__: null,
      data: handle,
      handle,
    };
  } else if (isCryptoKey(key)) {
    warnCryptoKeyArgument();
    const handle = getCryptoKeyHandleForContext(key, ctx);
    return {
      // @ts-ignore __proto__ is magic
      __proto__: null,
      data: handle,
      handle,
    };
  } else if (isArrayBufferView(key) || isAnyArrayBuffer(key)) {
    return {
      // @ts-ignore __proto__ is magic
      __proto__: null,
      format: "pem",
      data: key,
    };
  } else if (typeof key === "string") {
    return {
      // @ts-ignore __proto__ is magic
      __proto__: null,
      format: "pem",
      data: Buffer.from(key, "utf8"),
    };
  } else if (typeof key === "object" && key !== null) {
    const data = key.key;
    if (isKeyObject(data)) {
      const handle = getKeyObjectHandle(data, ctx);
      return {
        // @ts-ignore __proto__ is magic
        __proto__: null,
        data: handle,
        handle,
      };
    } else if (isCryptoKey(data)) {
      warnCryptoKeyArgument();
      const handle = getCryptoKeyHandleForContext(data, ctx);
      return {
        // @ts-ignore __proto__ is magic
        __proto__: null,
        data: handle,
        handle,
      };
    }
    const { encoding, format, properties } = key;
    if (properties !== undefined) {
      validateString(properties, `${objName}.properties`);
    }
    if (format === "jwk") {
      if (typeof data !== "object" || data === null) {
        throw new ERR_INVALID_ARG_TYPE(`${objName}.key`, "object", data);
      }
      return {
        // @ts-ignore __proto__ is magic
        __proto__: null,
        handle: getKeyObjectHandleFromJwk(data, ctx),
        format,
      };
    } else if (
      format === "raw-public" || format === "raw-private" ||
      format === "raw-seed"
    ) {
      const isPrivateKeyInput = ctx === kConsumePrivate ||
        ctx === kCreatePrivate;
      if (isPrivateKeyInput && format === "raw-public") {
        throw new ERR_INVALID_ARG_VALUE(`${objName}.format`, format);
      }
      if (!isArrayBufferView(data) && !isAnyArrayBuffer(data)) {
        throw new ERR_INVALID_ARG_TYPE(
          `${objName}.key`,
          ["ArrayBuffer", "Buffer", "TypedArray", "DataView"],
          data,
        );
      }
      const asymmetricKeyType = key.asymmetricKeyType;
      validateString(asymmetricKeyType, `${objName}.asymmetricKeyType`);
      if (asymmetricKeyType === "ec") {
        validateString(key.namedCurve, `${objName}.namedCurve`);
      }
      if (
        !ArrayPrototypeIncludes(kRawKeyTypes, asymmetricKeyType) &&
        !ArrayPrototypeIncludes(kRawIncompatibleKeyTypes, asymmetricKeyType)
      ) {
        const displayType = StringPrototypeSplit(asymmetricKeyType, "\0")[0];
        throw new NodeTypeError(
          "ERR_INVALID_ARG_VALUE",
          `Invalid asymmetricKeyType: ${displayType}`,
        );
      }
      const keyData = toOpBytes(data);
      return {
        // @ts-ignore __proto__ is magic
        __proto__: null,
        data,
        format,
        handle: op_node_create_raw_asymmetric_key(
          keyData,
          asymmetricKeyType,
          key.namedCurve ?? null,
          format,
        ),
      };
    }
    let keyData: any;
    if (typeof data === "string") {
      const strEncoding = encoding === "buffer" ? "utf8" : encoding;
      keyData = Buffer.from(data, strEncoding);
    } else if (isArrayBufferView(data) || isAnyArrayBuffer(data)) {
      keyData = data;
    } else {
      throw new ERR_INVALID_ARG_TYPE(
        `${objName}.key`,
        getKeyTypes(ctx !== kCreatePrivate),
        data,
      );
    }

    const isPublic = (ctx === kConsumePrivate || ctx === kCreatePrivate)
      ? false
      : undefined;
    return {
      // @ts-ignore __proto__ is magic
      __proto__: null,
      data: keyData,
      ...parseKeyEncoding(key, undefined, isPublic, objName),
    };
  }
  throw new ERR_INVALID_ARG_TYPE(
    objName,
    getKeyTypes(ctx !== kCreatePrivate),
    key,
  );
}

function parseKeyEncoding(
  enc: any,
  keyType: string | undefined,
  isPublic: boolean | undefined,
  objName?: string,
): any {
  if (enc === null || typeof enc !== "object") {
    throw new ERR_INVALID_ARG_TYPE("options", "object", enc);
  }

  const isInput = keyType === undefined;

  const {
    format,
    type,
  } = parseKeyFormatAndType(enc, keyType, isPublic, objName);

  let cipher, passphrase, encoding;
  if (isPublic !== true) {
    ({ cipher, passphrase, encoding } = enc);

    if (!isInput) {
      if (cipher != null) {
        if (typeof cipher !== "string") {
          throw new ERR_INVALID_ARG_VALUE(option("cipher", objName), cipher);
        }
        if (
          format === "der" &&
          (type === "pkcs1" || type === "sec1")
        ) {
          throw new ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS(
            type,
            "does not support encryption",
          );
        }
      } else if (passphrase !== undefined) {
        throw new ERR_INVALID_ARG_VALUE(
          option("cipher", objName),
          cipher,
          "is required when a passphrase is specified",
        );
      }
    }

    if (
      (isInput && passphrase !== undefined &&
        !isStringOrBuffer(passphrase)) ||
      (!isInput && cipher != null && !isStringOrBuffer(passphrase))
    ) {
      throw new ERR_INVALID_ARG_VALUE(
        option("passphrase", objName),
        passphrase,
      );
    }
  }

  if (passphrase !== undefined) {
    if (typeof passphrase === "string") {
      const passEncoding = encoding === "buffer" ? "utf8" : encoding;
      passphrase = Buffer.from(passphrase, passEncoding);
    } else if (
      !isArrayBufferView(passphrase) && !isAnyArrayBuffer(passphrase)
    ) {
      passphrase = getArrayBufferOrView(
        passphrase,
        "key.passphrase",
        encoding,
      );
    }
  }

  return {
    // @ts-ignore __proto__ is magic
    __proto__: null,
    format,
    type,
    cipher,
    passphrase,
  };
}

function option(name: string, objName?: string) {
  return objName === undefined ? `options.${name}` : `${objName}.${name}`;
}

function parseKeyFormatAndType(
  enc: { format?: string; type?: string },
  keyType: string | undefined,
  isPublic: boolean | undefined,
  objName?: string,
): any {
  const { format: formatStr, type: typeStr } = enc;

  const isInput = keyType === undefined;
  const format = parseKeyFormat(
    formatStr,
    isInput ? "pem" : undefined,
    option("format", objName),
  );

  if (format === "raw-public") {
    if (isPublic === false) {
      throw new ERR_INVALID_ARG_VALUE(option("format", objName), format);
    }
    if (
      typeStr !== undefined && typeStr !== "compressed" &&
      typeStr !== "uncompressed"
    ) {
      throw new ERR_INVALID_ARG_VALUE(option("type", objName), typeStr);
    }
    return {
      // @ts-ignore __proto__ is magic
      __proto__: null,
      format,
      type: typeStr ?? "uncompressed",
    };
  }

  if (format === "raw-private" || format === "raw-seed") {
    if (isPublic === true) {
      throw new ERR_INVALID_ARG_VALUE(option("format", objName), format);
    }
    if (typeStr !== undefined) {
      throw new ERR_INVALID_ARG_VALUE(option("type", objName), typeStr);
    }
    return {
      // @ts-ignore __proto__ is magic
      __proto__: null,
      format,
      type: undefined,
    };
  }

  const type = parseKeyType(
    typeStr,
    !isInput || format === "der",
    keyType,
    isPublic,
    option("type", objName),
  );

  return {
    // @ts-ignore __proto__ is magic
    __proto__: null,
    format,
    type,
  };
}

function parseKeyFormat(
  formatStr: string | undefined,
  defaultFormat: any,
  optionName: string,
): any {
  if (formatStr === undefined && defaultFormat !== undefined) {
    return defaultFormat;
  } else if (formatStr === "pem") {
    return "pem";
  } else if (formatStr === "der") {
    return "der";
  } else if (formatStr === "raw-private") {
    return "raw-private";
  } else if (formatStr === "raw-public") {
    return "raw-public";
  } else if (formatStr === "raw-seed") {
    return "raw-seed";
  }
  throw new ERR_INVALID_ARG_VALUE(optionName, formatStr);
}

function parseKeyType(
  typeStr: string | undefined,
  required: boolean,
  keyType: string | undefined,
  isPublic: boolean | undefined,
  optionName: string,
): any {
  if (typeStr === undefined && !required) {
    return undefined;
  } else if (typeStr === "pkcs1") {
    if (keyType !== undefined && keyType !== "rsa") {
      throw new ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS(
        typeStr,
        "can only be used for RSA keys",
      );
    }
    return "pkcs1";
  } else if (typeStr === "spki" && isPublic !== false) {
    return "spki";
  } else if (typeStr === "pkcs8" && isPublic !== true) {
    return "pkcs8";
  } else if (typeStr === "sec1" && isPublic !== true) {
    if (keyType !== undefined && keyType !== "ec") {
      throw new ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS(
        typeStr,
        "can only be used for EC keys",
      );
    }
    return "sec1";
  }
  throw new ERR_INVALID_ARG_VALUE(optionName, typeStr);
}

function parsePublicKeyEncoding(
  enc: any,
  keyType: string | undefined,
  objName?: string,
) {
  return parseKeyEncoding(enc, keyType, keyType ? true : undefined, objName);
}

function parsePrivateKeyEncoding(
  enc: any,
  keyType: string | undefined,
  objName?: string,
) {
  return parseKeyEncoding(enc, keyType, false, objName);
}

function decorateOsslDecoderError(err: unknown): unknown {
  const e = err as any;
  if (
    e && typeof e.message === "string" &&
    StringPrototypeStartsWith(
      e.message,
      "error:1E08010C:DECODER routines::unsupported",
    )
  ) {
    if (e.library === undefined) e.library = "DECODER routines";
  }
  return err;
}

function createPrivateKey(
  key: any,
): PrivateKeyObject {
  const res = prepareAsymmetricKey(key, kCreatePrivate);
  if (ObjectHasOwn(res, "handle")) {
    const type = op_node_key_type(res.handle);
    if (type === "private") {
      return new PrivateKeyObject(res.handle);
    } else {
      throw new TypeError(`Can not create private key from ${type} key`);
    }
  } else {
    let handle;
    try {
      handle = op_node_create_private_key(
        toOpBytes(res.data),
        res.format,
        res.type ?? "",
        toOpBytes(res.passphrase),
      );
    } catch (err) {
      throw decorateOsslDecoderError(err);
    }
    return new PrivateKeyObject(handle);
  }
}

function createPublicKey(
  key: any,
): PublicKeyObject {
  const res = prepareAsymmetricKey(
    key,
    kCreatePublic,
  );
  if (ObjectHasOwn(res, "handle")) {
    const type = op_node_key_type(res.handle);
    if (type === "private") {
      const handle = op_node_derive_public_key_from_private_key(res.handle);
      return new PublicKeyObject(handle);
    } else if (type === "public") {
      return new PublicKeyObject(res.handle);
    } else {
      throw new TypeError(`Can not create private key from ${type} key`);
    }
  } else {
    let handle;
    try {
      handle = op_node_create_public_key(
        toOpBytes(res.data),
        res.format,
        res.type ?? "",
        toOpBytes(res.passphrase),
      );
    } catch (err) {
      throw decorateOsslDecoderError(err);
    }
    return new PublicKeyObject(handle);
  }
}

function getKeyTypes(allowKeyObject: boolean, bufferOnly = false) {
  const types = [
    "ArrayBuffer",
    "Buffer",
    "TypedArray",
    "DataView",
    "string",
    "KeyObject",
    "CryptoKey",
  ];
  if (bufferOnly) {
    return ArrayPrototypeSlice(types, 0, 4);
  } else if (!allowKeyObject) {
    return ArrayPrototypeSlice(types, 0, 5);
  }
  return types;
}

function prepareSecretKey(
  key: string | ArrayBufferView | ArrayBuffer | KeyObject | CryptoKey,
  encoding: string | undefined,
  bufferOnly = false,
): Buffer | ArrayBuffer | ArrayBufferView | any {
  if (!bufferOnly) {
    if (isKeyObject(key)) {
      const slot = getKeyObjectSlot(key);
      if (slot.type !== "secret") {
        throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(slot.type, "secret");
      }
      return slot.handle;
    } else if (isCryptoKey(key)) {
      warnCryptoKeyArgument();
      const keyObj = keyObjectFromCryptoKey(key);
      const slot = getKeyObjectSlot(keyObj);
      if (slot.type !== "secret") {
        throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(slot.type, "secret");
      }
      return slot.handle;
    }
  }
  if (
    typeof key !== "string" &&
    !isArrayBufferView(key) &&
    !isAnyArrayBuffer(key)
  ) {
    throw new ERR_INVALID_ARG_TYPE(
      "key",
      getKeyTypes(!bufferOnly, bufferOnly),
      key,
    );
  }

  return getArrayBufferOrView(key, "key", encoding);
}

class SecretKeyObject extends KeyObject {
  constructor(handle: any) {
    super("secret", handle);
  }

  get symmetricKeySize() {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "secret") {
      throw new ERR_INVALID_THIS("SecretKeyObject");
    }
    return op_node_get_symmetric_key_size(slot.handle);
  }

  [core.hostObjectBrand]() {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "secret") {
      throw new ERR_INVALID_THIS("SecretKeyObject");
    }
    return {
      type: "NodeCryptoKeyObject",
      keyType: "secret",
      keyData: new Uint8Array(op_node_export_secret_key(slot.handle)),
    };
  }

  toCryptoKey(
    algorithm: string | object,
    extractable: boolean,
    usages: string[],
  ): CryptoKey {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "secret") {
      throw new ERR_INVALID_THIS("SecretKeyObject");
    }
    const algName = typeof algorithm === "string"
      ? algorithm
      : (algorithm as { name: string }).name;

    const rawData = new Uint8Array(op_node_export_secret_key(slot.handle));

    if (TypedArrayPrototypeGetByteLength(rawData) === 0) {
      throw new DOMException(
        "Zero-length key is not supported",
        "DataError",
      );
    }

    if (algName === "PBKDF2") {
      if (extractable) {
        throw new DOMException(
          "PBKDF2 keys are not extractable",
          "SyntaxError",
        );
      }
      if (
        usages.length > 0 &&
        ArrayPrototypeSome(
          usages,
          (u: string) =>
            !ArrayPrototypeIncludes(["deriveKey", "deriveBits"], u),
        )
      ) {
        throw new DOMException(
          "Unsupported key usage for a PBKDF2 key",
          "SyntaxError",
        );
      }
    } else if (algName === "HKDF") {
      if (extractable) {
        throw new DOMException(
          "HKDF keys are not extractable",
          "SyntaxError",
        );
      }
      if (
        usages.length > 0 &&
        ArrayPrototypeSome(
          usages,
          (u: string) =>
            !ArrayPrototypeIncludes(["deriveKey", "deriveBits"], u),
        )
      ) {
        throw new DOMException(
          "Unsupported key usage for an HKDF key",
          "SyntaxError",
        );
      }
    } else if (algName === "HMAC") {
      if (usages.length === 0) {
        throw new DOMException(
          "Usages cannot be empty when importing a secret key.",
          "SyntaxError",
        );
      }
      const alg = algorithm as { length?: number };
      if (alg.length !== undefined && alg.length === 0) {
        throw new DOMException(
          "HmacImportParams.length cannot be 0",
          "DataError",
        );
      }
    } else if (algName === "KMAC128" || algName === "KMAC256") {
      if (usages.length === 0) {
        throw new DOMException(
          "Usages cannot be empty when importing a secret key.",
          "SyntaxError",
        );
      }
      const alg = algorithm as { length?: number };
      if (alg.length !== undefined && alg.length === 0) {
        throw new DOMException(
          "KmacImportParams.length cannot be 0",
          "DataError",
        );
      }
    } else {
      if (usages.length === 0) {
        throw new DOMException(
          "Usages cannot be empty when importing a secret key.",
          "SyntaxError",
        );
      }
    }

    return importCryptoKeySync(
      "raw",
      rawData,
      algorithm,
      extractable,
      usages,
    );
  }

  export(options?: { format?: "buffer" | "jwk" }): Buffer | JsonWebKey {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "secret") {
      throw new ERR_INVALID_THIS("SecretKeyObject");
    }
    let format: "buffer" | "jwk" = "buffer";
    if (options !== undefined) {
      validateObject(options, "options");
      validateOneOf(
        options.format,
        "options.format",
        [undefined, "buffer", "jwk"],
      );
      format = options.format ?? "buffer";
    }
    switch (format) {
      case "buffer":
        return Buffer.from(op_node_export_secret_key(slot.handle));
      case "jwk":
        return {
          kty: "oct",
          k: op_node_export_secret_key_b64url(slot.handle),
        };
    }
  }
}

class AsymmetricKeyObject extends KeyObject {
  constructor(type: any, handle: any) {
    super(type, handle);
  }

  get asymmetricKeyType() {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type === "secret") {
      throw new ERR_INVALID_THIS("AsymmetricKeyObject");
    }
    return op_node_get_asymmetric_key_type(slot.handle);
  }

  get asymmetricKeyDetails() {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type === "secret") {
      throw new ERR_INVALID_THIS("AsymmetricKeyObject");
    }
    return { ...op_node_get_asymmetric_key_details(slot.handle) };
  }
}

class PrivateKeyObject extends AsymmetricKeyObject {
  constructor(handle: any) {
    super("private", handle);
  }

  [core.hostObjectBrand]() {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "private") {
      throw new ERR_INVALID_THIS("PrivateKeyObject");
    }
    return {
      type: "NodeCryptoKeyObject",
      keyType: "private",
      keyData: new Uint8Array(
        op_node_export_private_key_der(slot.handle, "pkcs8", null, null),
      ),
    };
  }

  toCryptoKey(
    algorithm: string | object,
    extractable: boolean,
    usages: string[],
  ): CryptoKey {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "private") {
      throw new ERR_INVALID_THIS("PrivateKeyObject");
    }
    const algName = typeof algorithm === "string"
      ? algorithm
      : (algorithm as { name: string }).name;

    _validateAsymmetricKeyAlgorithm(slot.handle, algName);
    if (typeof algorithm === "object") {
      _validateEcNamedCurve(slot.handle, algorithm);
    }

    if (usages.length === 0) {
      throw new DOMException(
        "Usages cannot be empty when importing a private key.",
        "SyntaxError",
      );
    }

    const pkcs8Data = Buffer.from(
      op_node_export_private_key_der(slot.handle, "pkcs8", null, null),
    );
    return importCryptoKeySync(
      "pkcs8",
      pkcs8Data,
      algorithm,
      extractable,
      usages,
    );
  }

  export(options: any) {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "private") {
      throw new ERR_INVALID_THIS("PrivateKeyObject");
    }
    if (
      options?.format !== undefined &&
      options.format !== "pem" &&
      options.format !== "der" &&
      (options.passphrase !== undefined || options.cipher !== undefined)
    ) {
      throw new ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS(
        options.format,
        "does not support encryption",
      );
    }
    if (options && options.format === "jwk") {
      if (
        (options as { cipher?: unknown }).cipher !== undefined ||
        (options as { passphrase?: unknown }).passphrase !== undefined
      ) {
        throw new ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS(
          "jwk",
          "does not support encryption",
        );
      }
      return { ...op_node_export_private_key_jwk(slot.handle) };
    }
    if (options?.format === "raw-private" || options?.format === "raw-seed") {
      return Buffer.from(
        op_node_export_private_key_raw(slot.handle, options.format),
      );
    }
    const {
      format,
      type,
      cipher,
      passphrase,
    } = parsePrivateKeyEncoding(
      options,
      op_node_get_asymmetric_key_type(slot.handle),
    );

    if (format === "pem") {
      return op_node_export_private_key_pem(
        slot.handle,
        type,
        cipher ?? null,
        toOpBytes(passphrase) ?? null,
      );
    } else {
      return Buffer.from(
        op_node_export_private_key_der(
          slot.handle,
          type,
          cipher ?? null,
          toOpBytes(passphrase) ?? null,
        ),
      );
    }
  }
}

class PublicKeyObject extends AsymmetricKeyObject {
  constructor(handle: any) {
    super("public", handle);
  }

  [core.hostObjectBrand]() {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "public") {
      throw new ERR_INVALID_THIS("PublicKeyObject");
    }
    return {
      type: "NodeCryptoKeyObject",
      keyType: "public",
      keyData: new Uint8Array(
        op_node_export_public_key_der(slot.handle, "spki"),
      ),
    };
  }

  toCryptoKey(
    algorithm: string | object,
    extractable: boolean,
    usages: string[],
  ): CryptoKey {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "public") {
      throw new ERR_INVALID_THIS("PublicKeyObject");
    }
    const algName = typeof algorithm === "string"
      ? algorithm
      : (algorithm as { name: string }).name;

    _validateAsymmetricKeyAlgorithm(slot.handle, algName);
    if (typeof algorithm === "object") {
      _validateEcNamedCurve(slot.handle, algorithm);
    }

    const spkiData = Buffer.from(
      op_node_export_public_key_der(slot.handle, "spki"),
    );
    return importCryptoKeySync(
      "spki",
      spkiData,
      algorithm,
      extractable,
      usages,
    );
  }

  export(options: any) {
    const slot = getKeyObjectSlot(this);
    if (slot === undefined || slot.type !== "public") {
      throw new ERR_INVALID_THIS("PublicKeyObject");
    }
    const asymmetricKeyType = op_node_get_asymmetric_key_type(slot.handle);
    if (options && options.format === "jwk") {
      return { ...op_node_export_public_key_jwk(slot.handle) };
    }
    if (options?.format === "raw-public") {
      let compressed = false;
      if (asymmetricKeyType === "ec") {
        const type = options.type ?? "uncompressed";
        validateOneOf(type, "options.type", ["compressed", "uncompressed"]);
        compressed = type === "compressed";
      }
      return Buffer.from(
        op_node_export_public_key_raw(slot.handle, compressed),
      );
    }

    const {
      format,
      type,
    } = parsePublicKeyEncoding(options, asymmetricKeyType);

    if (format === "pem") {
      return op_node_export_public_key_pem(slot.handle, type);
    } else {
      return Buffer.from(op_node_export_public_key_der(slot.handle, type));
    }
  }
}

function _validateAsymmetricKeyAlgorithm(
  handle: any,
  algName: string,
) {
  const keyType = op_node_get_asymmetric_key_type(handle);

  if (keyType === "ed25519" || keyType === "x25519") {
    const expectedAlg = keyType === "ed25519" ? "Ed25519" : "X25519";
    if (algName !== expectedAlg) {
      throw new DOMException("Invalid key type", "DataError");
    }
  } else if (keyType === "ed448" || keyType === "x448") {
    const expectedAlg = keyType === "ed448" ? "Ed448" : "X448";
    if (algName !== expectedAlg) {
      throw new DOMException("Invalid key type", "DataError");
    }
  }
}

function _validateEcNamedCurve(
  handle: any,
  algorithm: object,
) {
  const details = op_node_get_asymmetric_key_details(handle);
  const alg = algorithm as { namedCurve?: string };
  if (alg.namedCurve && details?.namedCurve) {
    const curveMap: Record<string, string> = {
      "prime256v1": "P-256",
      "secp384r1": "P-384",
      "secp521r1": "P-521",
      "P-256": "P-256",
      "P-384": "P-384",
      "P-521": "P-521",
    };
    const keyCurve = curveMap[details.namedCurve] || details.namedCurve;
    if (keyCurve !== alg.namedCurve) {
      throw new DOMException("Named curve mismatch", "DataError");
    }
  }
}

function createSecretKey(
  key: string | ArrayBufferView | ArrayBuffer | KeyObject | CryptoKey,
  encoding?: string,
): KeyObject {
  if (isCryptoKey(key)) {
    if (key.type !== "secret") {
      throw new ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE(key.type, "secret");
    }
    return KeyObject.from(key);
  }
  const preparedKey = prepareSecretKey(key, encoding, true);
  if (isArrayBufferView(preparedKey) || isAnyArrayBuffer(preparedKey)) {
    const handle = op_node_create_secret_key(preparedKey);
    return new SecretKeyObject(handle);
  } else {
    const type = op_node_key_type(preparedKey);
    if (type === "secret") {
      return new SecretKeyObject(preparedKey);
    } else {
      throw new TypeError(`can not create secret key from ${type} key`);
    }
  }
}

// Deserializer for KeyObjects transferred via structured clone. Registered
// eagerly (so workers can resurrect a KeyObject before this module loads) from
// `02_register_cloneable.js`; the impl stays lazy here.
function deserializeNodeCryptoKeyObject(data) {
  switch (data.keyType) {
    case "secret": {
      const handle = op_node_create_secret_key(data.keyData);
      return new SecretKeyObject(handle);
    }
    case "public": {
      const handle = op_node_create_public_key(
        data.keyData,
        "der",
        "spki",
        undefined,
      );
      return new PublicKeyObject(handle);
    }
    case "private": {
      const handle = op_node_create_private_key(
        data.keyData,
        "der",
        "pkcs8",
        undefined,
      );
      return new PrivateKeyObject(handle);
    }
    default:
      throw new TypeError(
        `Unsupported KeyObject type for structured clone: ${data.keyType}`,
      );
  }
}

return {
  getArrayBufferOrView,
  toOpBytes,
  deserializeNodeCryptoKeyObject,
  KeyObject,
  keyObjectEquals,
  kConsumePublic,
  kConsumePrivate,
  kCreatePublic,
  kCreatePrivate,
  createPrivateKey,
  createPublicKey,
  createSecretKey,
  prepareSecretKey,
  prepareAsymmetricKey,
  getKeyObjectHandle,
  getCryptoKeyHandle,
  keyObjectFromCryptoKey,
  warnCryptoKeyArgument,
  SecretKeyObject,
  PrivateKeyObject,
  PublicKeyObject,
  default: {
    createPrivateKey,
    createPublicKey,
    createSecretKey,
    getCryptoKeyHandle,
    getKeyObjectHandle,
    kConsumePrivate,
    kConsumePublic,
    kCreatePrivate,
    kCreatePublic,
    KeyObject,
    keyObjectEquals,
    prepareAsymmetricKey,
    prepareSecretKey,
    SecretKeyObject,
    PrivateKeyObject,
    PublicKeyObject,
  },
};
})();
