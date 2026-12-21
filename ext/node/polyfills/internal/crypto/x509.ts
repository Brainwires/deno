// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

// deno-lint-ignore-file no-explicit-any

(function () {
const { core, primordials } = __bootstrap;
const {
  ArrayPrototypePush,
  Date,
  ObjectAssign,
  SafeWeakMap,
  StringPrototypeIncludes,
  WeakMapPrototypeGet,
  WeakMapPrototypeHas,
  WeakMapPrototypeSet,
} = primordials;
const {
  op_node_x509_ca,
  op_node_x509_check_email,
  op_node_x509_check_host,
  op_node_x509_check_ip,
  op_node_x509_check_issued,
  op_node_x509_check_private_key,
  op_node_x509_fingerprint,
  op_node_x509_fingerprint256,
  op_node_x509_fingerprint512,
  op_node_x509_get_info_access,
  op_node_x509_get_issuer,
  op_node_x509_get_raw,
  op_node_x509_get_serial_number,
  op_node_x509_get_signature_algorithm_name,
  op_node_x509_get_signature_algorithm_oid,
  op_node_x509_get_subject,
  op_node_x509_get_subject_alt_name,
  op_node_x509_get_valid_from,
  op_node_x509_get_valid_to,
  op_node_x509_key_usage,
  op_node_x509_parse,
  op_node_x509_public_key,
  op_node_x509_to_legacy_object,
  op_node_x509_to_string,
  op_node_x509_verify,
} = core.ops;

const {
  PublicKeyObject,
} = core.loadExtScript("ext:deno_node/internal/crypto/keys.ts");
const {
  getKeyObjectSlot,
} = core.loadExtScript("ext:deno_node/internal/crypto/_keys.ts");
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const {
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_INVALID_THIS,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { isArrayBufferView } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const {
  validateBoolean,
  validateObject,
  validateString,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const { inspect } = core.loadExtScript("ext:deno_node/util.ts");
const { customInspectSymbol: kInspect, kEmptyObject } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);

function getFlags(options = kEmptyObject): number {
  validateObject(options, "options");
  const {
    subject = "default",
    wildcards = true,
    partialWildcards = true,
    multiLabelWildcards = false,
    singleLabelSubdomains = false,
  } = { ...options };
  let flags = 0;
  validateString(subject, "options.subject");
  validateBoolean(wildcards, "options.wildcards");
  validateBoolean(partialWildcards, "options.partialWildcards");
  validateBoolean(multiLabelWildcards, "options.multiLabelWildcards");
  validateBoolean(singleLabelSubdomains, "options.singleLabelSubdomains");
  switch (subject) {
    case "default":
      break;
    case "always":
      flags |= 0x1;
      break;
    case "never":
      flags |= 0x2;
      break;
    default:
      throw new ERR_INVALID_ARG_VALUE("options.subject", subject);
  }
  if (!wildcards) flags |= 0x4;
  if (!partialWildcards) flags |= 0x8;
  if (multiLabelWildcards) flags |= 0x10;
  if (singleLabelSubdomains) flags |= 0x20;
  return flags;
}

const x509Handles = new SafeWeakMap<X509Certificate, number>();

function getX509Handle(self: unknown): number {
  if (typeof self !== "object" || self === null) {
    throw new ERR_INVALID_THIS("X509Certificate");
  }
  const handle = WeakMapPrototypeGet(x509Handles, self as X509Certificate);
  if (handle === undefined) {
    throw new ERR_INVALID_THIS("X509Certificate");
  }
  return handle;
}

function getKeyUsageFromHandle(handle: number): string[] | undefined {
  const flags = op_node_x509_key_usage(handle);
  if (flags === 0) return undefined;
  const result: string[] = [];
  if (flags & 0x01) ArrayPrototypePush(result, "DigitalSignature");
  if (flags >> 1 & 0x01) ArrayPrototypePush(result, "NonRepudiation");
  if (flags >> 2 & 0x01) ArrayPrototypePush(result, "KeyEncipherment");
  if (flags >> 3 & 0x01) ArrayPrototypePush(result, "DataEncipherment");
  if (flags >> 4 & 0x01) ArrayPrototypePush(result, "KeyAgreement");
  if (flags >> 5 & 0x01) ArrayPrototypePush(result, "KeyCertSign");
  if (flags >> 6 & 0x01) ArrayPrototypePush(result, "CRLSign");
  if (flags >> 7 & 0x01) ArrayPrototypePush(result, "EncipherOnly");
  if (flags >> 8 & 0x01) ArrayPrototypePush(result, "DecipherOnly");
  return result;
}

class X509Certificate {
  constructor(buffer: any) {
    if (typeof buffer === "string") {
      buffer = Buffer.from(buffer);
    }

    if (!isArrayBufferView(buffer)) {
      throw new ERR_INVALID_ARG_TYPE(
        "buffer",
        ["string", "Buffer", "TypedArray", "DataView"],
        buffer,
      );
    }

    WeakMapPrototypeSet(x509Handles, this, op_node_x509_parse(buffer));
  }

  [core.hostObjectBrand]() {
    const handle = getX509Handle(this);
    return {
      type: "X509Certificate",
      data: op_node_x509_get_raw(handle),
    };
  }

  [kInspect](depth: number, options: any) {
    const handle = getX509Handle(this);
    if (depth < 0) {
      return this;
    }

    const opts = {
      ...options,
      depth: options.depth == null ? null : options.depth - 1,
    };

    const validFrom = op_node_x509_get_valid_from(handle);
    const validTo = op_node_x509_get_valid_to(handle);
    return `X509Certificate ${
      inspect({
        subject: op_node_x509_get_subject(handle) || undefined,
        subjectAltName: op_node_x509_get_subject_alt_name(handle) ?? undefined,
        issuer: op_node_x509_get_issuer(handle),
        infoAccess: op_node_x509_get_info_access(handle) ?? undefined,
        validFrom,
        validTo,
        validFromDate: new Date(validFrom),
        validToDate: new Date(validTo),
        fingerprint: op_node_x509_fingerprint(handle),
        fingerprint256: op_node_x509_fingerprint256(handle),
        fingerprint512: op_node_x509_fingerprint512(handle),
        keyUsage: getKeyUsageFromHandle(handle),
        serialNumber: op_node_x509_get_serial_number(handle),
      }, opts)
    }`;
  }

  get ca(): boolean {
    return op_node_x509_ca(getX509Handle(this));
  }

  checkEmail(
    email: string,
    options?: any,
  ): string | undefined {
    const handle = getX509Handle(this);
    validateString(email, "email");
    if (StringPrototypeIncludes(email, "\0")) {
      throw new ERR_INVALID_ARG_VALUE("email", email);
    }
    const flags = getFlags(options);
    if (op_node_x509_check_email(handle, email, flags)) {
      return email;
    }
  }

  checkHost(name: string, options?: any): string | undefined {
    const handle = getX509Handle(this);
    validateString(name, "name");
    if (StringPrototypeIncludes(name, "\0")) {
      throw new ERR_INVALID_ARG_VALUE("name", name);
    }
    const flags = getFlags(options);
    return op_node_x509_check_host(handle, name, flags) ?? undefined;
  }

  checkIP(ip: string, options?: unknown): string | undefined {
    const handle = getX509Handle(this);
    validateString(ip, "ip");
    getFlags(options);
    return op_node_x509_check_ip(handle, ip) ?? undefined;
  }

  checkIssued(otherCert: X509Certificate): boolean {
    const handle = getX509Handle(this);
    if (!isX509Certificate(otherCert)) {
      throw new ERR_INVALID_ARG_TYPE(
        "otherCert",
        "X509Certificate",
        otherCert,
      );
    }
    return op_node_x509_check_issued(
      handle,
      WeakMapPrototypeGet(x509Handles, otherCert)!,
    );
  }

  checkPrivateKey(privateKey: KeyObject): boolean {
    const handle = getX509Handle(this);
    const slot = getKeyObjectSlot(privateKey);
    if (slot === undefined) {
      throw new ERR_INVALID_ARG_TYPE(
        "privateKey",
        "KeyObject",
        privateKey,
      );
    }
    if (slot.type !== "private") {
      throw new ERR_INVALID_ARG_VALUE("privateKey", privateKey);
    }
    return op_node_x509_check_private_key(handle, slot.handle);
  }

  get fingerprint(): string {
    return op_node_x509_fingerprint(getX509Handle(this));
  }

  get fingerprint256(): string {
    return op_node_x509_fingerprint256(getX509Handle(this));
  }

  get fingerprint512(): string {
    return op_node_x509_fingerprint512(getX509Handle(this));
  }

  get infoAccess(): string | undefined {
    return op_node_x509_get_info_access(getX509Handle(this)) ?? undefined;
  }

  get issuer(): string {
    return op_node_x509_get_issuer(getX509Handle(this));
  }

  get issuerCertificate(): X509Certificate | undefined {
    getX509Handle(this);
    return undefined;
  }

  get keyUsage(): string[] | undefined {
    return getKeyUsageFromHandle(getX509Handle(this));
  }

  get publicKey(): PublicKeyObject {
    const handle = op_node_x509_public_key(getX509Handle(this));
    return new PublicKeyObject(handle);
  }

  get raw(): Buffer {
    return Buffer.from(op_node_x509_get_raw(getX509Handle(this)));
  }

  get serialNumber(): string {
    return op_node_x509_get_serial_number(getX509Handle(this));
  }

  get signatureAlgorithm(): string | undefined {
    return op_node_x509_get_signature_algorithm_name(getX509Handle(this)) ??
      undefined;
  }

  get signatureAlgorithmOid(): string {
    return op_node_x509_get_signature_algorithm_oid(getX509Handle(this));
  }

  get subject(): string {
    return op_node_x509_get_subject(getX509Handle(this)) || undefined;
  }

  get subjectAltName(): string | undefined {
    return op_node_x509_get_subject_alt_name(getX509Handle(this)) ?? undefined;
  }

  toJSON(): string {
    return op_node_x509_to_string(getX509Handle(this));
  }

  toLegacyObject(): any {
    const obj = op_node_x509_to_legacy_object(getX509Handle(this));
    if (obj.raw) {
      obj.raw = Buffer.from(obj.raw);
    }
    if (obj.subject) {
      obj.subject = ObjectAssign({ __proto__: null }, obj.subject);
    }
    if (obj.issuer) {
      obj.issuer = ObjectAssign({ __proto__: null }, obj.issuer);
    }
    if (obj.infoAccess) {
      obj.infoAccess = ObjectAssign({ __proto__: null }, obj.infoAccess);
    }
    return obj;
  }

  toString(): string {
    return op_node_x509_to_string(getX509Handle(this));
  }

  get validFrom(): string {
    return op_node_x509_get_valid_from(getX509Handle(this));
  }

  get validFromDate(): Date {
    return new Date(op_node_x509_get_valid_from(getX509Handle(this)));
  }

  get validTo(): string {
    return op_node_x509_get_valid_to(getX509Handle(this));
  }

  get validToDate(): Date {
    return new Date(op_node_x509_get_valid_to(getX509Handle(this)));
  }

  verify(publicKey: KeyObject): boolean {
    const handle = getX509Handle(this);
    const slot = getKeyObjectSlot(publicKey);
    if (slot === undefined) {
      throw new ERR_INVALID_ARG_TYPE(
        "publicKey",
        "KeyObject",
        publicKey,
      );
    }
    if (slot.type !== "public") {
      throw new ERR_INVALID_ARG_VALUE("publicKey", publicKey);
    }
    return op_node_x509_verify(handle, slot.handle);
  }
}

function isX509Certificate(value: unknown): value is X509Certificate {
  return typeof value === "object" && value !== null &&
    WeakMapPrototypeHas(x509Handles, value as X509Certificate);
}

// Registered eagerly from `02_register_cloneable.js` so workers can resurrect a
// transferred X509Certificate before this module is loaded.
function deserializeX509Certificate(data: { data: ArrayBuffer }) {
  return new X509Certificate(Buffer.from(data.data));
}

return {
  X509Certificate,
  deserializeX509Certificate,
  isX509Certificate,
  default: {
    X509Certificate,
    isX509Certificate,
  },
};
})();
