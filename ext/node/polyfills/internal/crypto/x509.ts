// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

// deno-lint-ignore-file no-explicit-any

(function () {
const { core, primordials } = __bootstrap;
const {
  ArrayIsArray,
  ArrayPrototypeJoin,
  ArrayPrototypeMap,
  ArrayPrototypePush,
  BigInt,
  BigIntPrototypeToString,
  DataViewPrototype,
  DataViewPrototypeGetBuffer,
  DataViewPrototypeGetByteLength,
  DataViewPrototypeGetByteOffset,
  Date,
  ObjectAssign,
  ObjectPrototypeIsPrototypeOf,
  SafeSet,
  SafeWeakMap,
  SetPrototypeAdd,
  SetPrototypeHas,
  StringFromCharCode,
  StringFromCodePoint,
  StringPrototypeIncludes,
  StringPrototypeToUpperCase,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
  TypedArrayPrototypeSubarray,
  Uint8Array,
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
  NodeError,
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
const x509RawCache = new SafeWeakMap<X509Certificate, Buffer>();
const x509IssuerCerts = new SafeWeakMap<X509Certificate, X509Certificate>();

interface DerElement {
  tag: number;
  start: number;
  contentStart: number;
  end: number;
}

function invalidX509Error(msg: string) {
  return new NodeError("ERR_CRYPTO_INVALID_X509_CERTIFICATE", msg);
}

function readDerElement(
  bytes: Uint8Array,
  offset: number,
  limit: number,
): DerElement {
  if (offset >= limit) {
    throw invalidX509Error("Unexpected end of DER data");
  }
  const start = offset;
  const tag = bytes[offset++];
  if (offset >= limit) {
    throw invalidX509Error("Unexpected end of DER length");
  }
  const lenByte = bytes[offset++];
  let length: number;
  if ((lenByte & 0x80) === 0) {
    length = lenByte;
  } else {
    const octets = lenByte & 0x7f;
    if (octets === 0 || octets > 6 || offset + octets > limit) {
      throw invalidX509Error("Invalid DER length encoding");
    }
    length = 0;
    for (let i = 0; i < octets; i++) {
      length = (length * 256) + bytes[offset++];
    }
  }
  const end = offset + length;
  if (end > limit) {
    throw invalidX509Error("DER element exceeds bounds");
  }
  return { tag, start, contentStart: offset, end };
}

function readDerChildren(bytes: Uint8Array, parent: DerElement): DerElement[] {
  const children: DerElement[] = [];
  let offset = parent.contentStart;
  while (offset < parent.end) {
    const child = readDerElement(bytes, offset, parent.end);
    ArrayPrototypePush(children, child);
    offset = child.end;
  }
  return children;
}

function decodeDerOid(bytes: Uint8Array, start: number, end: number): string {
  if (start >= end) {
    throw invalidX509Error("Empty OID");
  }
  const first = bytes[start];
  const arcs: string[] = [];
  if (first < 40) {
    ArrayPrototypePush(arcs, "0", `${first}`);
  } else if (first < 80) {
    ArrayPrototypePush(arcs, "1", `${first - 40}`);
  } else {
    ArrayPrototypePush(arcs, "2", `${first - 80}`);
  }
  let pos = start + 1;
  while (pos < end) {
    let val = 0n;
    let more = true;
    while (more) {
      if (pos >= end) {
        throw invalidX509Error("Truncated OID arc");
      }
      const b = bytes[pos++];
      val = (val << 7n) | BigInt(b & 0x7f);
      more = (b & 0x80) !== 0;
    }
    ArrayPrototypePush(arcs, BigIntPrototypeToString(val));
  }
  return ArrayPrototypeJoin(arcs, ".");
}

function decodeAsn1String(
  bytes: Uint8Array,
  tag: number,
  start: number,
  end: number,
): string {
  const slice = TypedArrayPrototypeSubarray(bytes, start, end);
  switch (tag) {
    case 0x0c: // UTF8String
    case 0x12: // NumericString
    case 0x13: // PrintableString
    case 0x15: // VideotexString
    case 0x16: // IA5String
    case 0x19: // GraphicString
    case 0x1a: // VisibleString
      // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.prototype.toString(encoding) has no primordial
      return Buffer.from(slice).toString("utf8");
    case 0x14: // TeletexString / T61String
      // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.prototype.toString(encoding) has no primordial
      return Buffer.from(slice).toString("latin1");
    case 0x1e: { // BMPString (UTF-16BE)
      if ((end - start) % 2 !== 0) {
        throw invalidX509Error("Invalid BMPString length");
      }
      let out = "";
      for (let i = start; i < end; i += 2) {
        out += StringFromCharCode((bytes[i] << 8) | bytes[i + 1]);
      }
      return out;
    }
    case 0x1c: { // UniversalString (UTF-32BE)
      if ((end - start) % 4 !== 0) {
        throw invalidX509Error("Invalid UniversalString length");
      }
      let out = "";
      for (let i = start; i < end; i += 4) {
        const cp = ((bytes[i] * 0x1000000) +
          (bytes[i + 1] << 16) +
          (bytes[i + 2] << 8) +
          bytes[i + 3]) >>> 0;
        out += StringFromCodePoint(cp);
      }
      return out;
    }
    default:
      // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.prototype.toString(encoding) has no primordial
      return StringPrototypeToUpperCase(Buffer.from(slice).toString("hex"));
  }
}

function parseX509Name(bytes: Uint8Array, nameEl: DerElement) {
  if (nameEl.tag !== 0x30) {
    throw invalidX509Error("Invalid X509 Name");
  }
  const rdnEls = readDerChildren(bytes, nameEl);
  const rdns: Array<Array<{ oid: string; value: string }>> = [];
  for (let i = 0; i < rdnEls.length; i++) {
    const rdnEl = rdnEls[i];
    if (rdnEl.tag !== 0x31) {
      throw invalidX509Error("Invalid X509 RDN");
    }
    const attrEls = readDerChildren(bytes, rdnEl);
    if (attrEls.length === 0) {
      throw invalidX509Error("Empty RDN in X509 Name");
    }
    const rdn: Array<{ oid: string; value: string }> = [];
    for (let j = 0; j < attrEls.length; j++) {
      const attrEl = attrEls[j];
      if (attrEl.tag !== 0x30) {
        throw invalidX509Error("Invalid X509 AttributeTypeAndValue");
      }
      const pair = readDerChildren(bytes, attrEl);
      if (pair.length !== 2 || pair[0].tag !== 0x06) {
        throw invalidX509Error("Invalid X509 AttributeTypeAndValue fields");
      }
      const oid = decodeDerOid(bytes, pair[0].contentStart, pair[0].end);
      const value = decodeAsn1String(
        bytes,
        pair[1].tag,
        pair[1].contentStart,
        pair[1].end,
      );
      ArrayPrototypePush(rdn, { oid, value });
    }
    ArrayPrototypePush(rdns, rdn);
  }
  return {
    rdns,
    raw: Buffer.from(
      TypedArrayPrototypeSubarray(bytes, nameEl.start, nameEl.end),
    ),
  };
}

function parseCertificateStructure(handle: number) {
  const bytes = op_node_x509_get_raw(handle);
  const certEl = readDerElement(bytes, 0, bytes.length);
  if (certEl.tag !== 0x30) {
    throw invalidX509Error("Certificate is not a DER SEQUENCE");
  }
  const certFields = readDerChildren(bytes, certEl);
  if (certFields.length < 3) {
    throw invalidX509Error("Certificate missing required fields");
  }
  const tbsEl = certFields[0];
  if (tbsEl.tag !== 0x30) {
    throw invalidX509Error("TBSCertificate is not a DER SEQUENCE");
  }
  const tbsFields = readDerChildren(bytes, tbsEl);
  const hasVersion = tbsFields.length > 0 && tbsFields[0].tag === 0xa0;
  const fieldOffset = hasVersion ? 1 : 0;
  return { bytes, certFields, tbsEl, tbsFields, hasVersion, fieldOffset };
}

function toViewBytes(view: ArrayBufferView): Uint8Array {
  if (ObjectPrototypeIsPrototypeOf(DataViewPrototype, view)) {
    return new Uint8Array(
      DataViewPrototypeGetBuffer(view),
      DataViewPrototypeGetByteOffset(view),
      DataViewPrototypeGetByteLength(view),
    );
  }
  return new Uint8Array(
    TypedArrayPrototypeGetBuffer(view as Uint8Array),
    TypedArrayPrototypeGetByteOffset(view as Uint8Array),
    TypedArrayPrototypeGetByteLength(view as Uint8Array),
  );
}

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

    let handle: number;
    try {
      handle = op_node_x509_parse(buffer);
    } catch (err) {
      const e = err as Error & { code?: string };
      if (
        e && typeof e === "object" && e.code === undefined &&
        e.message === "invalid version"
      ) {
        e.code = "ERR_OSSL_PEM_NO_START_LINE";
      }
      throw err;
    }
    WeakMapPrototypeSet(x509Handles, this, handle);
  }

  [core.hostObjectBrand]() {
    const handle = getX509Handle(this);
    const chain: Uint8Array[] = [];
    const seen = new SafeSet<X509Certificate>();
    SetPrototypeAdd(seen, this);
    ArrayPrototypePush(chain, op_node_x509_get_raw(handle));
    let current: X509Certificate | undefined = this.issuerCertificate;
    while (
      current !== undefined &&
      isX509Certificate(current) &&
      !SetPrototypeHas(seen, current)
    ) {
      SetPrototypeAdd(seen, current);
      ArrayPrototypePush(chain, op_node_x509_get_raw(getX509Handle(current)));
      current = current.issuerCertificate;
    }
    return {
      type: "X509Certificate",
      data: chain.length > 0 ? chain[0] : op_node_x509_get_raw(handle),
      chain,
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
    return WeakMapPrototypeGet(x509IssuerCerts, this);
  }

  get issuerName() {
    const handle = getX509Handle(this);
    const { bytes, tbsFields, fieldOffset } = parseCertificateStructure(handle);
    const issuerEl = tbsFields[fieldOffset + 2];
    if (issuerEl === undefined) {
      throw invalidX509Error("Certificate missing issuer field");
    }
    return parseX509Name(bytes, issuerEl);
  }

  get keyUsage(): string[] | undefined {
    return getKeyUsageFromHandle(getX509Handle(this));
  }

  get publicKey(): PublicKeyObject {
    const handle = op_node_x509_public_key(getX509Handle(this));
    return new PublicKeyObject(handle);
  }

  get raw(): Buffer {
    const handle = getX509Handle(this);
    let cached = WeakMapPrototypeGet(x509RawCache, this);
    if (cached === undefined) {
      cached = Buffer.from(op_node_x509_get_raw(handle));
      WeakMapPrototypeSet(x509RawCache, this, cached);
    }
    return cached;
  }

  get extensions() {
    const handle = getX509Handle(this);
    const { bytes, tbsFields, fieldOffset } = parseCertificateStructure(handle);
    let extWrapper: DerElement | undefined;
    for (let i = fieldOffset + 6; i < tbsFields.length; i++) {
      if (tbsFields[i].tag === 0xa3) {
        extWrapper = tbsFields[i];
        break;
      }
    }
    if (extWrapper === undefined) {
      return [];
    }
    const wrapperChildren = readDerChildren(bytes, extWrapper);
    if (wrapperChildren.length !== 1 || wrapperChildren[0].tag !== 0x30) {
      throw invalidX509Error("Invalid extensions sequence");
    }
    const extEls = readDerChildren(bytes, wrapperChildren[0]);
    const result: Array<{ oid: string; critical: boolean; value: Buffer }> = [];
    for (let i = 0; i < extEls.length; i++) {
      const extEl = extEls[i];
      if (extEl.tag !== 0x30) {
        throw invalidX509Error("Invalid extension element");
      }
      const fields = readDerChildren(bytes, extEl);
      if (fields.length < 2 || fields.length > 3 || fields[0].tag !== 0x06) {
        throw invalidX509Error("Invalid extension fields");
      }
      const oid = decodeDerOid(bytes, fields[0].contentStart, fields[0].end);
      let critical = false;
      let valEl: DerElement;
      if (fields.length === 3) {
        if (
          fields[1].tag !== 0x01 || fields[1].end - fields[1].contentStart !== 1
        ) {
          throw invalidX509Error("Invalid extension critical flag");
        }
        critical = bytes[fields[1].contentStart] !== 0;
        valEl = fields[2];
      } else {
        valEl = fields[1];
      }
      if (valEl.tag !== 0x04) {
        throw invalidX509Error("Invalid extension extnValue");
      }
      ArrayPrototypePush(result, {
        oid,
        critical,
        value: Buffer.from(
          TypedArrayPrototypeSubarray(bytes, valEl.contentStart, valEl.end),
        ),
      });
    }
    return result;
  }

  get serialNumber(): string {
    return op_node_x509_get_serial_number(getX509Handle(this));
  }

  get signature() {
    const handle = getX509Handle(this);
    const { bytes, certFields } = parseCertificateStructure(handle);
    const sigAlgEl = certFields[1];
    const sigValEl = certFields[2];
    if (sigAlgEl.tag !== 0x30 || sigValEl.tag !== 0x03) {
      throw invalidX509Error("Invalid certificate signature structure");
    }
    const algFields = readDerChildren(bytes, sigAlgEl);
    if (algFields.length < 1 || algFields[0].tag !== 0x06) {
      throw invalidX509Error("Invalid signatureAlgorithm");
    }
    const oid = decodeDerOid(
      bytes,
      algFields[0].contentStart,
      algFields[0].end,
    );
    const algorithm: { oid: string; parameters?: Buffer } = { oid };
    if (algFields.length >= 2) {
      const paramEl = algFields[1];
      algorithm.parameters = Buffer.from(
        TypedArrayPrototypeSubarray(bytes, paramEl.start, paramEl.end),
      );
    }
    if (sigValEl.contentStart >= sigValEl.end) {
      throw invalidX509Error("Invalid signatureValue BIT STRING");
    }
    const value = Buffer.from(
      TypedArrayPrototypeSubarray(
        bytes,
        sigValEl.contentStart + 1,
        sigValEl.end,
      ),
    );
    return { algorithm, value };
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

  get subjectName() {
    const handle = getX509Handle(this);
    const { bytes, tbsFields, fieldOffset } = parseCertificateStructure(handle);
    const subjectEl = tbsFields[fieldOffset + 4];
    if (subjectEl === undefined) {
      throw invalidX509Error("Certificate missing subject field");
    }
    return parseX509Name(bytes, subjectEl);
  }

  get tbs(): Buffer {
    const handle = getX509Handle(this);
    const { bytes, tbsEl } = parseCertificateStructure(handle);
    return Buffer.from(
      TypedArrayPrototypeSubarray(bytes, tbsEl.start, tbsEl.end),
    );
  }

  get version(): number {
    const handle = getX509Handle(this);
    const { bytes, tbsFields, hasVersion } = parseCertificateStructure(handle);
    if (!hasVersion) {
      return 1;
    }
    const verChildren = readDerChildren(bytes, tbsFields[0]);
    if (verChildren.length !== 1 || verChildren[0].tag !== 0x02) {
      throw invalidX509Error("Invalid X509 version field");
    }
    const verInt = verChildren[0];
    if (verInt.end - verInt.contentStart !== 1) {
      throw invalidX509Error("Unsupported X509 version");
    }
    const rawVersion = bytes[verInt.contentStart];
    if (rawVersion > 2) {
      throw invalidX509Error("Unsupported X509 version");
    }
    return rawVersion + 1;
  }

  toJSON(): string {
    return op_node_x509_to_string(getX509Handle(this));
  }

  toLegacyObject(): any {
    const obj = op_node_x509_to_legacy_object(getX509Handle(this));
    if (obj.raw) {
      obj.raw = Buffer.from(obj.raw);
    }
    if (obj.pubkey) {
      obj.pubkey = Buffer.from(obj.pubkey);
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

function createX509CertificateFromSnapshot(
  snapshot: unknown,
): X509Certificate {
  if (!ArrayIsArray(snapshot) || snapshot.length === 0) {
    throw new NodeError(
      "ERR_CRYPTO_OPERATION_FAILED",
      "Failed to create X509Certificate from snapshot",
    );
  }
  const certs: X509Certificate[] = [];
  for (let i = 0; i < snapshot.length; i++) {
    const entry = snapshot[i];
    if (!isArrayBufferView(entry)) {
      throw new NodeError(
        "ERR_CRYPTO_OPERATION_FAILED",
        "Failed to create X509Certificate from snapshot",
      );
    }
    const bytes = toViewBytes(entry);
    if (bytes.length === 0) {
      throw new NodeError(
        "ERR_CRYPTO_OPERATION_FAILED",
        "Failed to create X509Certificate from snapshot",
      );
    }
    try {
      const el = readDerElement(bytes, 0, bytes.length);
      if (el.tag !== 0x30 || el.end !== bytes.length) {
        throw new NodeError(
          "ERR_CRYPTO_OPERATION_FAILED",
          "Failed to create X509Certificate from snapshot",
        );
      }
      ArrayPrototypePush(certs, new X509Certificate(entry));
    } catch {
      throw new NodeError(
        "ERR_CRYPTO_OPERATION_FAILED",
        "Failed to create X509Certificate from snapshot",
      );
    }
  }
  for (let i = 0; i < certs.length - 1; i++) {
    WeakMapPrototypeSet(x509IssuerCerts, certs[i], certs[i + 1]);
  }
  return certs[0];
}

// Registered eagerly from `02_register_cloneable.js` so workers can resurrect a
// transferred X509Certificate before this module is loaded.
function deserializeX509Certificate(
  data: { data: ArrayBuffer; chain?: Array<ArrayBuffer | Uint8Array> },
) {
  if (ArrayIsArray(data.chain) && data.chain.length > 0) {
    return createX509CertificateFromSnapshot(
      ArrayPrototypeMap(data.chain, (item) => Buffer.from(item)),
    );
  }
  return new X509Certificate(Buffer.from(data.data));
}

return {
  X509Certificate,
  createX509CertificateFromSnapshot,
  deserializeX509Certificate,
  isX509Certificate,
  default: {
    X509Certificate,
    createX509CertificateFromSnapshot,
    isX509Certificate,
  },
};
})();
