// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

// deno-lint-ignore-file no-explicit-any

(function () {
const { core, primordials } = __bootstrap;
const {
  Array,
  ArrayBufferPrototype,
  ArrayBufferPrototypeSlice,
  ArrayIsArray,
  ArrayPrototypeFilter,
  ArrayPrototypeIncludes,
  ArrayPrototypeJoin,
  ArrayPrototypeMap,
  ArrayPrototypePush,
  ArrayPrototypeReduce,
  Boolean,
  DataViewPrototypeGetBuffer,
  DataViewPrototypeGetByteLength,
  DataViewPrototypeGetByteOffset,
  Error,
  JSONParse,
  JSONStringify,
  ObjectDefineProperty,
  ObjectHasOwn,
  ObjectPrototypeIsPrototypeOf,
  RegExpPrototypeTest,
  SafeArrayIterator,
  SafeRegExp,
  SafeSet,
  SafeWeakSet,
  SetPrototypeAdd,
  SetPrototypeHas,
  String,
  StringPrototypeCharCodeAt,
  StringPrototypeIncludes,
  StringPrototypeMatch,
  StringPrototypeReplace,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  StringPrototypeTrim,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
  TypeError,
  Uint8Array,
  WeakSetPrototypeHas,
} = primordials;
const { Buffer } = core.loadExtScript("ext:deno_node/internal/buffer.mjs");
const {
  ERR_CRYPTO_CUSTOM_ENGINE_NOT_SUPPORTED,
  ERR_INVALID_ARG_TYPE,
  ERR_INVALID_ARG_VALUE,
  ERR_OUT_OF_RANGE,
  ERR_TLS_INVALID_PROTOCOL_METHOD,
  ERR_TLS_INVALID_PROTOCOL_VERSION,
  ERR_TLS_PROTOCOL_VERSION_CONFLICT,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { getOptionValue } = core.loadExtScript(
  "ext:deno_node/internal/options.ts",
);
const { kEmptyObject } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
const { isArrayBufferView, isTypedArray, isUint8Array } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const { validateString } = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);
const {
  op_get_env_no_permission_check,
  op_node_get_ca_certificates,
  op_node_validate_crl,
  op_node_load_pfx,
} = core.ops;
const { createPrivateKey, createPublicKey } = core.loadExtScript(
  "ext:deno_node/internal/crypto/keys.ts",
);
const { X509Certificate } = core.loadExtScript(
  "ext:deno_node/internal/crypto/x509.ts",
);
const lazyTls = core.createLazyLoader("node:tls");

let checkedExtraCaEnv = false;

function makeBoringSSLError(
  code: string,
  library: string,
  reason: string,
  message?: string,
) {
  const err = new Error(message ?? reason) as any;
  err.code = code;
  err.library = library;
  err.function = "OPENSSL_internal";
  err.reason = reason;
  return err;
}

function convertProtocols(protocols: any[]) {
  const lengths = new Array(protocols.length);
  const buffer = Buffer.allocUnsafe(
    ArrayPrototypeReduce(
      protocols,
      (total: number, protocol: any, index: number) => {
        const length = Buffer.byteLength(protocol);
        if (length === 0) {
          throw new ERR_INVALID_ARG_VALUE(
            `protocols[${index}]`,
            protocol,
            "must be a non-empty string",
          );
        }
        if (length > 255) {
          throw new ERR_OUT_OF_RANGE(
            `The byte length of the protocol at index ${index} exceeds the maximum length.`,
            "<= 255",
            length,
            true,
          );
        }
        lengths[index] = length;
        return total + 1 + length;
      },
      0,
    ),
  );

  let offset = 0;
  for (let i = 0; i < protocols.length; i++) {
    buffer[offset++] = lengths[i];
    buffer.write(protocols[i], offset);
    offset += lengths[i];
  }

  return buffer;
}

function validateALPNBuffer(buffer: any) {
  let offset = 0;
  while (offset < buffer.length) {
    const len = buffer[offset];
    if (len === 0) {
      throw new ERR_INVALID_ARG_VALUE(
        "ALPNProtocols",
        buffer,
        "must not contain zero-length protocol",
      );
    }
    if (offset + 1 + len > buffer.length) {
      throw new ERR_INVALID_ARG_VALUE(
        "ALPNProtocols",
        buffer,
        "contains truncated protocol",
      );
    }
    offset += 1 + len;
  }
}

function convertALPNProtocols(protocols: any, out: any) {
  if (ArrayIsArray(protocols)) {
    out.ALPNProtocols = convertProtocols(protocols);
  } else if (isUint8Array(protocols)) {
    const buf = Buffer.from(protocols);
    validateALPNBuffer(buf);
    out.ALPNProtocols = buf;
  } else if (isArrayBufferView(protocols)) {
    const buffer = isTypedArray(protocols)
      ? TypedArrayPrototypeGetBuffer(protocols)
      : DataViewPrototypeGetBuffer(protocols);
    const byteOffset = isTypedArray(protocols)
      ? TypedArrayPrototypeGetByteOffset(protocols)
      : DataViewPrototypeGetByteOffset(protocols);
    const byteLength = isTypedArray(protocols)
      ? TypedArrayPrototypeGetByteLength(protocols)
      : DataViewPrototypeGetByteLength(protocols);
    const buf = Buffer.from(
      ArrayBufferPrototypeSlice(buffer, byteOffset, byteOffset + byteLength),
    );
    validateALPNBuffer(buf);
    out.ALPNProtocols = buf;
  }
}

// OpenSSL cipher names are uppercase alphanumeric with hyphens/underscores
// and "=" (for @SECLEVEL=N). Examples: "ECDHE-RSA-AES128-GCM-SHA256",
// "AECDH-NULL-SHA", "@SECLEVEL=2". Meta-keywords like "ALL", "HIGH",
// "DEFAULT" also match. We reject strings where no colon-separated entry
// looks like a valid cipher name, which catches typos like "no-such-cipher".
const CIPHER_NAME_RE = new SafeRegExp(
  "^[!+\\-@]?[A-Z0-9][A-Z0-9_=+\\-]*(?:@[A-Z0-9_=\\-]+)?$",
);
const CIPHER_META_NAMES = new SafeSet([
  "AES",
  "AES128",
  "AES256",
  "AESGCM",
  "ALL",
  "aECDSA",
  "aRSA",
  "CHACHA20",
  "COMPLEMENTOFALL",
  "COMPLEMENTOFDEFAULT",
  "DEFAULT",
  "ECDHE",
  "ECDSA",
  "EECDH",
  "FIPS",
  "HIGH",
  "kECDHE",
  "kEECDH",
  "kRSA",
  "LOW",
  "MEDIUM",
  "PSK",
  "RSA",
  "SHA256",
  "SHA384",
  "SUITEB128",
  "SUITEB128ONLY",
  "SUITEB192",
]);

const SUPPORTED_ECDH_CURVES = new SafeSet([
  "auto",
  "X25519",
  "x25519",
  "P-256",
  "prime256v1",
  "secp256r1",
  "P-384",
  "secp384r1",
  "P-521",
  "secp521r1",
  "X448",
  "x448",
  "X25519MLKEM768",
  "SecP256r1MLKEM768",
  "SecP384r1MLKEM1024",
  "MLKEM768",
  "MLKEM1024",
]);

function validateEcdhCurve(ecdhCurve: string): void {
  if (ecdhCurve === "" || ecdhCurve === "auto") {
    return;
  }
  const parts = StringPrototypeSplit(ecdhCurve, ":");
  for (const raw of new SafeArrayIterator(parts)) {
    const curve = StringPrototypeTrim(raw);
    if (curve === "" || !SetPrototypeHas(SUPPORTED_ECDH_CURVES, curve)) {
      throw new Error("Failed to set ECDH curve");
    }
  }
}

// Ciphers explicitly removed in BoringSSL (finite-field DHE, static RSA
// AES256-SHA256, DES). Rejecting these as NO_CIPHER_MATCH matches BoringSSL
// while preserving legacy cipher strings used by other compat tests.
const UNSUPPORTED_BORINGSSL_TLS12_CIPHERS = new SafeSet([
  "AES256-SHA256",
  "AES128-SHA256",
  "DES-CBC-SHA",
  "DES-CBC3-SHA",
]);

function isUnsupportedBoringSslTls12Cipher(name: string): boolean {
  return SetPrototypeHas(UNSUPPORTED_BORINGSSL_TLS12_CIPHERS, name) ||
    StringPrototypeStartsWith(name, "DHE-") ||
    StringPrototypeStartsWith(name, "EDH-");
}

function validateCipherList(ciphers: string): void {
  if (ciphers === "") {
    return;
  }
  const rawEntries = StringPrototypeSplit(ciphers, ":");
  const tls13Entries: string[] = [];
  const tls12Entries: string[] = [];

  for (const raw of new SafeArrayIterator(rawEntries)) {
    const entry = StringPrototypeTrim(raw);
    if (entry === "") continue;
    // BoringSSL does not support OpenSSL's @SECLEVEL cipher-string command.
    if (StringPrototypeIncludes(entry, "@SECLEVEL=")) {
      throw makeBoringSSLError(
        "ERR_SSL_INVALID_COMMAND",
        "SSL routines",
        "INVALID_COMMAND",
      );
    }
    if (
      StringPrototypeStartsWith(entry, "TLS_") ||
      StringPrototypeStartsWith(entry, "!TLS_")
    ) {
      ArrayPrototypePush(tls13Entries, entry);
    } else {
      ArrayPrototypePush(tls12Entries, entry);
    }
  }

  if (tls13Entries.length === 0 && tls12Entries.length === 0) {
    throw new ERR_INVALID_ARG_VALUE("options.ciphers", ciphers);
  }

  // Validate TLS 1.3 cipher suite list if present.
  if (tls13Entries.length > 0) {
    let matchedTls13 = false;
    for (const entry of new SafeArrayIterator(tls13Entries)) {
      if (StringPrototypeStartsWith(entry, "!")) continue;
      for (const { 0: name } of new SafeArrayIterator(TLS13_SUITES)) {
        if (entry === name) {
          matchedTls13 = true;
          break;
        }
      }
      if (matchedTls13) break;
    }
    if (!matchedTls13) {
      throw makeBoringSSLError(
        "ERR_SSL_NO_CIPHER_MATCH",
        "SSL routines",
        "NO_CIPHER_MATCH",
      );
    }
  }

  // Validate TLS 1.2 cipher list if present.
  if (tls12Entries.length > 0) {
    let hasValidEntry = false;
    for (const entry of new SafeArrayIterator(tls12Entries)) {
      if (!RegExpPrototypeTest(CIPHER_NAME_RE, entry)) {
        continue;
      }
      const normalized = StringPrototypeReplace(
        entry,
        new SafeRegExp("^[!+\\-]"),
        "",
      );
      if (
        StringPrototypeStartsWith(entry, "!") ||
        StringPrototypeStartsWith(entry, "-")
      ) {
        continue;
      }
      const name = StringPrototypeSplit(normalized, "@", 1)[0];
      if (isUnsupportedBoringSslTls12Cipher(name)) {
        continue;
      }
      if (StringPrototypeIncludes(name, "+")) {
        const subterms = StringPrototypeSplit(name, "+");
        let allValid = subterms.length > 0;
        for (const sub of new SafeArrayIterator(subterms)) {
          if (
            isUnsupportedBoringSslTls12Cipher(sub) ||
            (!SetPrototypeHas(CIPHER_META_NAMES, sub) &&
              !StringPrototypeIncludes(sub, "-"))
          ) {
            allValid = false;
            break;
          }
        }
        if (allValid) {
          hasValidEntry = true;
          break;
        }
        continue;
      }
      if (
        SetPrototypeHas(CIPHER_META_NAMES, name) ||
        StringPrototypeIncludes(name, "-")
      ) {
        hasValidEntry = true;
        break;
      }
    }
    if (!hasValidEntry) {
      throw makeBoringSSLError(
        "ERR_SSL_NO_CIPHER_MATCH",
        "SSL routines",
        "NO_CIPHER_MATCH",
      );
    }
  }
}

// The suites rustls offers, in its preference order, with the OpenSSL
// names Node uses and the cipher-string keywords that select each one.
// TLS 1.3 suites are configured by name only (Node routes `TLS_*` entries
// to SSL_CTX_set_ciphersuites); TLS 1.2 suites follow OpenSSL's cipher
// string rules over these keywords.
const TLS13_SUITES: [string, string][] = [
  ["TLS_AES_256_GCM_SHA384", "TLS13_AES_256_GCM_SHA384"],
  ["TLS_AES_128_GCM_SHA256", "TLS13_AES_128_GCM_SHA256"],
  ["TLS_CHACHA20_POLY1305_SHA256", "TLS13_CHACHA20_POLY1305_SHA256"],
];
const TLS12_COMMON = ["ALL", "DEFAULT", "HIGH", "TLSv1.2", "ECDHE", "EECDH"];
const TLS12_SUITES: [string, string, string[]][] = [
  [
    "ECDHE-ECDSA-AES256-GCM-SHA384",
    "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
    [
      "kECDHE",
      "kEECDH",
      "aECDSA",
      "ECDSA",
      "AES",
      "AES256",
      "AESGCM",
      "SHA384",
    ],
  ],
  [
    "ECDHE-ECDSA-AES128-GCM-SHA256",
    "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
    [
      "kECDHE",
      "kEECDH",
      "aECDSA",
      "ECDSA",
      "AES",
      "AES128",
      "AESGCM",
      "SHA256",
    ],
  ],
  [
    "ECDHE-ECDSA-CHACHA20-POLY1305",
    "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
    ["kECDHE", "kEECDH", "aECDSA", "ECDSA", "CHACHA20"],
  ],
  [
    "ECDHE-RSA-AES256-GCM-SHA384",
    "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
    ["kECDHE", "kEECDH", "aRSA", "AES", "AES256", "AESGCM", "SHA384"],
  ],
  [
    "ECDHE-RSA-AES128-GCM-SHA256",
    "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
    ["kECDHE", "kEECDH", "aRSA", "AES", "AES128", "AESGCM", "SHA256"],
  ],
  [
    "ECDHE-RSA-CHACHA20-POLY1305",
    "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
    ["kECDHE", "kEECDH", "aRSA", "CHACHA20"],
  ],
];

function tls12SuiteMatches(index: number, term: string): boolean {
  const { 0: name, 2: tags } = TLS12_SUITES[index];
  if (term === name) return true;
  for (const tag of new SafeArrayIterator(TLS12_COMMON)) {
    if (term === tag) return true;
  }
  for (const tag of new SafeArrayIterator(tags)) {
    if (term === tag) return true;
  }
  return false;
}

// Evaluate an OpenSSL cipher string (`A:B+C:!D:-E:+F:@STRENGTH`) against
// the TLS 1.2 suites rustls offers. Returns indices into TLS12_SUITES.
function selectTls12Suites(cipherList: string[]): number[] {
  let selected: number[] = [];
  const banned = new SafeSet<number>();
  for (const entry of new SafeArrayIterator(cipherList)) {
    if (entry === "" || StringPrototypeStartsWith(entry, "@")) continue;
    const op = entry[0] === "!" || entry[0] === "-" || entry[0] === "+"
      ? entry[0]
      : "";
    const terms = StringPrototypeSplit(
      op === "" ? entry : StringPrototypeSlice(entry, 1),
      "+",
    );
    const matching: number[] = [];
    for (let i = 0; i < TLS12_SUITES.length; i++) {
      let all = true;
      for (const term of new SafeArrayIterator(terms)) {
        if (!tls12SuiteMatches(i, term)) {
          all = false;
          break;
        }
      }
      if (all) ArrayPrototypePush(matching, i);
    }
    if (op === "") {
      for (const i of new SafeArrayIterator(matching)) {
        if (
          !SetPrototypeHas(banned, i) && !ArrayPrototypeIncludes(selected, i)
        ) {
          ArrayPrototypePush(selected, i);
        }
      }
    } else if (op === "+") {
      const moved = ArrayPrototypeFilter(
        selected,
        (i: number) => ArrayPrototypeIncludes(matching, i),
      );
      selected = ArrayPrototypeFilter(
        selected,
        (i: number) => !ArrayPrototypeIncludes(matching, i),
      );
      ArrayPrototypePush(selected, ...new SafeArrayIterator(moved));
    } else {
      selected = ArrayPrototypeFilter(
        selected,
        (i: number) => !ArrayPrototypeIncludes(matching, i),
      );
      if (op === "!") {
        for (const i of new SafeArrayIterator(matching)) {
          SetPrototypeAdd(banned, i);
        }
      }
    }
  }
  return selected;
}

// Map a `ciphers` option onto the rustls suites to enable, as rustls suite
// names, or `undefined` for rustls's defaults. Like Node, `TLS_*` entries
// pick the TLS 1.3 suites (the defaults stay when none is given) and the
// rest is an OpenSSL cipher string for TLS 1.2. Names rustls does not
// implement (CBC, RSA key exchange, DHE, CCM, ...) select nothing; when the
// TLS 1.2 part selects nothing rustls offers, the TLS 1.2 defaults stay
// enabled, so a legacy cipher string keeps connecting instead of failing
// every handshake.
function resolveCipherSuites(
  ciphers: string | undefined | null,
): string[] | undefined {
  if (ciphers == null || ciphers === "") {
    const defaultCiphers = lazyTls().default?.DEFAULT_CIPHERS;
    if (typeof defaultCiphers !== "string" || defaultCiphers === "") {
      return undefined;
    }
    ciphers = defaultCiphers;
  }
  const entries = ArrayPrototypeFilter(
    ArrayPrototypeMap(
      StringPrototypeSplit(ciphers, new SafeRegExp("[:,]")),
      (e: string) => StringPrototypeTrim(e),
    ),
    (e: string) => e !== "",
  );
  const tls13: string[] = [];
  const cipherList: string[] = [];
  for (const entry of new SafeArrayIterator(entries)) {
    if (StringPrototypeStartsWith(entry, "!TLS_")) {
      // BoringSSL ignores exclusions in the TLS 1.3 list.
      continue;
    }
    if (StringPrototypeStartsWith(entry, "TLS_")) {
      for (
        const { 0: name, 1: rustlsName } of new SafeArrayIterator(TLS13_SUITES)
      ) {
        if (entry === name && !ArrayPrototypeIncludes(tls13, rustlsName)) {
          ArrayPrototypePush(tls13, rustlsName);
        }
      }
    } else {
      ArrayPrototypePush(cipherList, entry);
    }
  }
  const out: string[] = tls13.length > 0
    ? tls13
    : ArrayPrototypeMap(TLS13_SUITES, (s: [string, string]) => s[1]);
  if (cipherList.length > 0) {
    let selected = selectTls12Suites(cipherList);
    if (selected.length === 0) {
      selected = ArrayPrototypeMap(TLS12_SUITES, (_s: unknown, i: number) => i);
    }
    for (const i of new SafeArrayIterator(selected)) {
      ArrayPrototypePush(out, TLS12_SUITES[i][1]);
    }
  } else if (tls13.length === 0) {
    return undefined;
  }
  return out;
}

const PEM_ENCRYPTED_KEY_RE = new SafeRegExp(
  "-----BEGIN ENCRYPTED PRIVATE KEY-----|Proc-Type:\\s*4\\s*,\\s*ENCRYPTED",
);

const PEM_CRL_RE = new SafeRegExp(
  "-----BEGIN X509 CRL-----[\\s\\S]*?-----END X509 CRL-----",
  "g",
);
const PEM_CRL_HEADER_FOOTER_RE = new SafeRegExp(
  "-----BEGIN X509 CRL-----|-----END X509 CRL-----|\\s+",
  "g",
);

function validateDerTlv(
  data: Uint8Array,
  start: number,
  end: number,
): number {
  if (start >= end) return -1;
  let pos = start;
  const tag = data[pos++];
  // Tag 0x00 (EOC) is illegal in DER.
  if (tag === 0x00) return -1;
  if ((tag & 0x1f) === 0x1f) {
    if (pos >= end) return -1;
    while ((data[pos] & 0x80) !== 0) {
      pos++;
      if (pos >= end) return -1;
    }
    pos++;
  }
  if (pos >= end) return -1;
  const firstLen = data[pos++];
  // Indefinite length (0x80) is illegal in DER.
  if (firstLen === 0x80) return -1;
  let length: number;
  if (firstLen < 0x80) {
    length = firstLen;
  } else {
    const numOctets = firstLen & 0x7f;
    if (numOctets === 0 || numOctets > 4 || pos + numOctets > end) return -1;
    length = 0;
    for (let i = 0; i < numOctets; i++) {
      length = (length * 256) + data[pos++];
    }
  }
  const contentEnd = pos + length;
  if (contentEnd > end) return -1;
  if ((tag & 0x20) !== 0) {
    let childPos = pos;
    while (childPos < contentEnd) {
      const nextPos = validateDerTlv(data, childPos, contentEnd);
      if (nextPos <= childPos) return -1;
      childPos = nextPos;
    }
    if (childPos !== contentEnd) return -1;
  }
  return contentEnd;
}

function parseAndValidateCrl(crlVal: any): string[] {
  const bytes = toUint8Array(crlVal);
  const str = toStringOrUndefined(crlVal);
  if (str !== undefined && StringPrototypeIncludes(str, "-----BEGIN")) {
    const blocks = StringPrototypeMatch(str, PEM_CRL_RE);
    if (!blocks || blocks.length === 0) {
      const err = new Error("Failed to load CRL") as any;
      err.code = "ERR_CRYPTO_OPERATION_FAILED";
      throw err;
    }
    // Reject trailing non-whitespace text outside PEM blocks (e.g. malformed
    // second block whose header or body was corrupted).
    const stripped = StringPrototypeTrim(
      StringPrototypeReplace(str, PEM_CRL_RE, ""),
    );
    if (stripped.length > 0) {
      const err = new Error("Failed to load CRL") as any;
      err.code = "ERR_CRYPTO_OPERATION_FAILED";
      throw err;
    }
    const valid: string[] = [];
    for (const block of new SafeArrayIterator(blocks)) {
      const b64 = StringPrototypeReplace(block, PEM_CRL_HEADER_FOOTER_RE, "");
      const der = Buffer.from(b64, "base64");
      if (
        der.length === 0 ||
        validateDerTlv(der, 0, der.length) !== der.length
      ) {
        const err = new Error("Failed to load CRL") as any;
        err.code = "ERR_CRYPTO_OPERATION_FAILED";
        throw err;
      }
      try {
        op_node_validate_crl(toUint8Array(block));
      } catch {
        const err = new Error("Failed to load CRL") as any;
        err.code = "ERR_CRYPTO_OPERATION_FAILED";
        throw err;
      }
      ArrayPrototypePush(valid, block);
    }
    return valid;
  }
  if (
    bytes.length === 0 ||
    validateDerTlv(bytes, 0, bytes.length) !== bytes.length
  ) {
    const err = new Error("Failed to load CRL") as any;
    err.code = "ERR_CRYPTO_OPERATION_FAILED";
    throw err;
  }
  try {
    op_node_validate_crl(bytes);
  } catch {
    const err = new Error("Failed to load CRL") as any;
    err.code = "ERR_CRYPTO_OPERATION_FAILED";
    throw err;
  }
  return str !== undefined ? [str] : [];
}

function validateCertAndKeysMatch(
  certOption: any,
  keyPems: string[],
): void {
  if (!certOption || keyPems.length === 0) return;
  const certList = ArrayIsArray(certOption) ? certOption : [certOption];
  let firstCertPem: string | undefined;
  for (const c of new SafeArrayIterator(certList)) {
    if (c == null) continue;
    const s = toStringOrUndefined(c);
    if (s !== undefined && s !== "") {
      firstCertPem = s;
      break;
    }
  }
  if (!firstCertPem) return;

  let certPub: any;
  try {
    certPub = new X509Certificate(firstCertPem).publicKey;
  } catch {
    return;
  }
  let certSpki: any;
  try {
    certSpki = certPub.export({ type: "spki", format: "der" });
  } catch {
    return;
  }

  for (const keyPem of new SafeArrayIterator(keyPems)) {
    let keyPub: any;
    try {
      keyPub = createPublicKey(createPrivateKey(keyPem));
    } catch {
      continue;
    }
    if (keyPub.asymmetricKeyType !== certPub.asymmetricKeyType) {
      throw makeBoringSSLError(
        "ERR_OSSL_X509_KEY_TYPE_MISMATCH",
        "X.509 certificate routines",
        "KEY_TYPE_MISMATCH",
        "error:0b000073:X.509 certificate routines:OPENSSL_internal:KEY_TYPE_MISMATCH",
      );
    }
    let keySpki: any;
    try {
      keySpki = keyPub.export({ type: "spki", format: "der" });
    } catch {
      continue;
    }
    if (Buffer.compare(certSpki, keySpki) !== 0) {
      throw makeBoringSSLError(
        "ERR_OSSL_X509_KEY_VALUES_MISMATCH",
        "X.509 certificate routines",
        "KEY_VALUES_MISMATCH",
        "error:0b000074:X.509 certificate routines:OPENSSL_internal:KEY_VALUES_MISMATCH",
      );
    }
  }
}

// Map legacy secureProtocol strings to [minVersion, maxVersion] pairs.
// Node.js maps these in src/crypto/crypto_context.cc.
const kProtocolMap: Record<string, [string, string]> = {
  "__proto__": null as any,
  "TLSv1_method": ["TLSv1", "TLSv1"],
  "TLSv1_client_method": ["TLSv1", "TLSv1"],
  "TLSv1_server_method": ["TLSv1", "TLSv1"],
  "TLSv1_1_method": ["TLSv1.1", "TLSv1.1"],
  "TLSv1_1_client_method": ["TLSv1.1", "TLSv1.1"],
  "TLSv1_1_server_method": ["TLSv1.1", "TLSv1.1"],
  "TLSv1_2_method": ["TLSv1.2", "TLSv1.2"],
  "TLSv1_2_client_method": ["TLSv1.2", "TLSv1.2"],
  "TLSv1_2_server_method": ["TLSv1.2", "TLSv1.2"],
  "SSLv23_method": ["TLSv1", "TLSv1.3"],
  "SSLv23_client_method": ["TLSv1", "TLSv1.3"],
  "SSLv23_server_method": ["TLSv1", "TLSv1.3"],
  "TLS_method": ["TLSv1", "TLSv1.3"],
  "TLS_client_method": ["TLSv1", "TLSv1.3"],
  "TLS_server_method": ["TLSv1", "TLSv1.3"],
};

const kValidVersions: Set<string> = new SafeSet([
  "TLSv1",
  "TLSv1.1",
  "TLSv1.2",
  "TLSv1.3",
]);

function toStringOrUndefined(val: any): string | undefined {
  if (val == null) return undefined;
  if (typeof val === "string") return val;
  if (
    isArrayBufferView(val) ||
    ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, val)
  ) {
    return new TextDecoder().decode(val);
  }
  return `${val}`;
}

function normalizeCertValue(
  val: any,
): string | string[] | undefined {
  if (val == null) return undefined;
  if (ArrayIsArray(val)) {
    return ArrayPrototypeFilter(
      ArrayPrototypeMap(val, (v: any) => toStringOrUndefined(v)!),
      Boolean,
    );
  }
  return toStringOrUndefined(val);
}

function getProtocolRange(
  options: any,
): { minVersion: string; maxVersion: string } {
  let minVersion = getDefaultMinVersion();
  let maxVersion = getDefaultMaxVersion();

  if (options.secureProtocol) {
    // If secureProtocol is set, minVersion/maxVersion must not also be set.
    // Node raises this conflict before validating the protocol method string.
    if (options.minVersion || options.maxVersion) {
      throw new ERR_TLS_PROTOCOL_VERSION_CONFLICT(
        options.minVersion || options.maxVersion,
        "secureProtocol",
      );
    }

    const range = kProtocolMap[options.secureProtocol];
    if (!range) {
      if (
        options.secureProtocol === "SSLv2_method" ||
        options.secureProtocol === "SSLv2_client_method" ||
        options.secureProtocol === "SSLv2_server_method"
      ) {
        throw new ERR_TLS_INVALID_PROTOCOL_METHOD("SSLv2 methods disabled");
      }
      if (
        options.secureProtocol === "SSLv3_method" ||
        options.secureProtocol === "SSLv3_client_method" ||
        options.secureProtocol === "SSLv3_server_method"
      ) {
        throw new ERR_TLS_INVALID_PROTOCOL_METHOD("SSLv3 methods disabled");
      }
      throw new ERR_TLS_INVALID_PROTOCOL_METHOD(
        `Unknown method: ${options.secureProtocol}`,
      );
    }

    minVersion = range[0];
    maxVersion = range[1];
  } else {
    if (options.minVersion) {
      if (!SetPrototypeHas(kValidVersions, options.minVersion)) {
        throw new ERR_TLS_INVALID_PROTOCOL_VERSION(
          options.minVersion,
          "minVersion",
        );
      }
      minVersion = options.minVersion;
    }
    if (options.maxVersion) {
      if (!SetPrototypeHas(kValidVersions, options.maxVersion)) {
        throw new ERR_TLS_INVALID_PROTOCOL_VERSION(
          options.maxVersion,
          "maxVersion",
        );
      }
      maxVersion = options.maxVersion;
    }
  }

  return { minVersion, maxVersion };
}

function getDefaultMinVersion(): string {
  if (getOptionValue("--tls-min-v1.0")) return "TLSv1";
  if (getOptionValue("--tls-min-v1.1")) return "TLSv1.1";
  if (getOptionValue("--tls-min-v1.2")) return "TLSv1.2";
  if (getOptionValue("--tls-min-v1.3")) return "TLSv1.3";
  return "TLSv1.2";
}

function getDefaultMaxVersion(): string {
  if (getOptionValue("--tls-max-v1.3")) return "TLSv1.3";
  if (getOptionValue("--tls-max-v1.2")) return "TLSv1.2";
  return "TLSv1.3";
}

function isValidKeyCertValue(val: any): boolean {
  return typeof val === "string" ||
    isArrayBufferView(val) ||
    ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, val);
}

function validateKeyCertOption(
  val: any,
  name: string,
  allowKeyObjects: boolean,
) {
  if (!val) return; // falsy values (false, null, undefined, 0, '') are skipped
  if (isValidKeyCertValue(val)) return;
  if (ArrayIsArray(val)) {
    for (let i = 0; i < val.length; i++) {
      const item = val[i];
      if (!item) continue;
      if (isValidKeyCertValue(item)) continue;
      // For key, objects like { pem, passphrase } are allowed inside arrays
      if (
        allowKeyObjects && typeof item === "object" && item !== null
      ) continue;
      throw new ERR_INVALID_ARG_TYPE(
        name,
        ["string", "Buffer", "TypedArray", "DataView"],
        item,
      );
    }
    return;
  }
  throw new ERR_INVALID_ARG_TYPE(
    name,
    ["string", "Buffer", "TypedArray", "DataView"],
    val,
  );
}

function toUint8Array(val: any): Uint8Array {
  if (typeof val === "string") {
    return new TextEncoder().encode(val);
  }
  if (ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, val)) {
    return new Uint8Array(val);
  }
  if (isArrayBufferView(val)) {
    const buffer = isTypedArray(val)
      ? TypedArrayPrototypeGetBuffer(val)
      : DataViewPrototypeGetBuffer(val);
    const byteOffset = isTypedArray(val)
      ? TypedArrayPrototypeGetByteOffset(val)
      : DataViewPrototypeGetByteOffset(val);
    const byteLength = isTypedArray(val)
      ? TypedArrayPrototypeGetByteLength(val)
      : DataViewPrototypeGetByteLength(val);
    return new Uint8Array(buffer, byteOffset, byteLength);
  }
  return new TextEncoder().encode(String(val));
}

// Node accepts `cert` as <string>|<Buffer>|<Array<string|Buffer>>. Multiple PEM
// blocks can be concatenated in a single string, so flatten array forms into
// one PEM-encoded string for the rustls path. Anything that can't be coerced
// to a PEM string is skipped.
function normalizeCertPem(val: any): string | undefined {
  if (val == null) return undefined;
  if (ArrayIsArray(val)) {
    const parts: string[] = [];
    for (const item of new SafeArrayIterator(val)) {
      if (item == null) continue;
      const s = toStringOrUndefined(item);
      if (s !== undefined && s !== "") ArrayPrototypePush(parts, s);
    }
    if (parts.length === 0) return undefined;
    return ArrayPrototypeJoin(parts, "\n");
  }
  return toStringOrUndefined(val);
}

// Node accepts `key` as <string>|<Buffer>|<Array<string|Buffer|Object>> where
// the object form is `{ pem, passphrase? }`. rustls_pemfile cannot read
// encrypted PKCS#1/PKCS#8 blocks, so decrypt any passphrase-protected entries
// via `createPrivateKey` and re-export as unencrypted PKCS#8 PEM before
// concatenating. Returns both the joined PEM string and individual decrypted
// key PEMs for key/cert matching validation.
function normalizeKeyPems(
  val: any,
  defaultPassphrase: any,
): { joined: string | undefined; parts: string[] } {
  if (val == null) return { joined: undefined, parts: [] };
  const items = ArrayIsArray(val) ? val : [val];
  const parts: string[] = [];
  for (const item of new SafeArrayIterator(items)) {
    if (item == null) continue;
    let pem: string | undefined;
    let passphrase = defaultPassphrase;
    if (
      typeof item === "object" && !isArrayBufferView(item) &&
      !ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, item)
    ) {
      pem = toStringOrUndefined((item as any).pem ?? (item as any).key);
      if ((item as any).passphrase != null) {
        passphrase = (item as any).passphrase;
      }
    } else {
      pem = toStringOrUndefined(item);
    }
    if (pem === undefined || pem === "") continue;
    const isEncrypted = RegExpPrototypeTest(PEM_ENCRYPTED_KEY_RE, pem);
    if (isEncrypted || passphrase != null) {
      try {
        const keyObject = createPrivateKey({
          key: pem,
          passphrase: passphrase != null ? String(passphrase) : "",
        });
        pem = keyObject.export({ format: "pem", type: "pkcs8" }) as string;
      } catch (e: any) {
        if (isEncrypted) {
          throw makeBoringSSLError(
            "ERR_OSSL_EVP_BAD_DECRYPT",
            "Cipher functions",
            "BAD_DECRYPT",
            e?.message && StringPrototypeIncludes(e.message, "bad decrypt")
              ? e.message
              : "error:1e000065:Cipher functions:OPENSSL_internal:BAD_DECRYPT",
          );
        }
        // Unencrypted key with an ignored passphrase -- fall through with the
        // original PEM.
      }
    }
    ArrayPrototypePush(parts, pem);
  }
  if (parts.length === 0) return { joined: undefined, parts: [] };
  return { joined: ArrayPrototypeJoin(parts, "\n"), parts };
}

const secureContextBrand = new SafeWeakSet<object>();

class SecureContext {
  singleUse?: boolean;
  context: {
    ca?: string | string[];
    useDefaultCA?: boolean;
    hasExplicitCa?: boolean;
    allowPartialTrustChain?: boolean;
    honorCipherOrder?: boolean;
    crls?: string[];
    cert?: string;
    key?: string;
    minVersion: string;
    maxVersion: string;
    ciphers?: string;
    cipherSuites?: string[];
    passphrase?: string;
    sigalgs?: string;
    ecdhCurve?: string;
    secureOptions?: number;
    sessionIdContext?: string;
  } | null;

  constructor(options: any = kEmptyObject) {
    if (options.ciphers != null) {
      validateString(options.ciphers, "options.ciphers");
      validateCipherList(options.ciphers);
    }
    if (options.key && options.passphrase != null) {
      validateString(options.passphrase, "options.passphrase");
    }
    if (options.clientCertEngine != null) {
      validateString(options.clientCertEngine, "options.clientCertEngine");
      // OpenSSL engines are not supported in Deno (which uses rustls).
      // Match Node's behaviour when OpenSSL fails to load the engine: throw
      // an Error whose message contains "could not load the shared library"
      // and carries an `opensslErrorStack` array.
      const err = new Error(
        `error:25066067:DSO support routines:dlfcn_load:could not load the shared library`,
      ) as any;
      err.opensslErrorStack = [
        `error:25070067:DSO support routines:DSO_load:could not load the shared library`,
        `error:260B6084:engine routines:dynamic_load:dso not found`,
      ];
      err.library = "DSO support routines";
      err.function = "dlfcn_load";
      err.reason = "could not load the shared library";
      err.code = "ERR_OSSL_DSO_COULD_NOT_LOAD_THE_SHARED_LIBRARY";
      throw err;
    }
    if (options.privateKeyEngine != null) {
      validateString(options.privateKeyEngine, "options.privateKeyEngine");
    }
    if (options.privateKeyIdentifier != null) {
      validateString(
        options.privateKeyIdentifier,
        "options.privateKeyIdentifier",
      );
    }
    if (
      options.privateKeyEngine != null &&
      options.privateKeyIdentifier != null
    ) {
      throw new ERR_CRYPTO_CUSTOM_ENGINE_NOT_SUPPORTED();
    }
    if (options.ecdhCurve != null) {
      validateString(options.ecdhCurve, "options.ecdhCurve");
      validateEcdhCurve(options.ecdhCurve);
    }
    if (options.dhparam != null) {
      validateKeyCertOption(options.dhparam, "options.dhparam", false);
      if (options.dhparam === "auto") {
        const err = new Error(
          "Automatic DH parameter selection is not supported",
        ) as any;
        err.code = "ERR_CRYPTO_UNSUPPORTED_OPERATION";
        throw err;
      }
    }
    if (options.sigalgs != null) {
      validateString(options.sigalgs, "options.sigalgs");
      if (options.sigalgs === "") {
        throw new ERR_INVALID_ARG_VALUE("options.sigalgs", options.sigalgs);
      }
    }
    // Validate cert before key - Node.js processes cert first (SetCert before SetKey)
    validateKeyCertOption(options.cert, "options.cert", false);
    validateKeyCertOption(options.key, "options.key", true);
    validateKeyCertOption(options.ca, "options.ca", false);

    // Load PFX / PKCS#12 data: extract the cert + private key so they can
    // be used by the underlying TLS implementation. Any additional certs
    // present in the PFX are merged into `ca`. Caller-supplied `cert`/`key`
    // (and `ca`) take precedence, matching Node, which loads PFX first and
    // then layers explicit cert/key on top.
    //
    // In BoringSSL, each loadPKCS12 overwrites the active cert/key slot so
    // the last PFX in an array wins.
    let pfxCert: string | undefined;
    let pfxKey: string | undefined;
    let pfxCa: string[] | undefined;
    if (options.pfx != null) {
      const pfxItems = ArrayIsArray(options.pfx) ? options.pfx : [options.pfx];
      for (const item of new SafeArrayIterator(pfxItems)) {
        if (item == null) continue;
        let buf: any = item;
        let passphrase: any = options.passphrase;
        if (
          typeof item === "object" && !isArrayBufferView(item) &&
          !ObjectPrototypeIsPrototypeOf(ArrayBufferPrototype, item) &&
          ((item as any).buf !== undefined ||
            (item as any).passphrase !== undefined)
        ) {
          buf = (item as any).buf;
          if ((item as any).passphrase != null) {
            passphrase = (item as any).passphrase;
          }
        }
        if (buf == null) continue;
        const pfxData = toUint8Array(buf);
        const pfxPassphrase = passphrase != null ? String(passphrase) : null;
        let loaded: any;
        try {
          loaded = op_node_load_pfx(pfxData, pfxPassphrase);
        } catch (e: any) {
          const msg = typeof e?.message === "string" ? e.message : "";
          if (
            StringPrototypeIncludes(msg, "PFX contains no usable private key")
          ) {
            throw new Error("Unable to load private key from PFX data");
          }
          if (StringPrototypeIncludes(msg, "failed to decrypt PFX contents")) {
            const err = new Error("Unsupported PKCS12 PFX data") as any;
            err.code = "ERR_CRYPTO_UNSUPPORTED_OPERATION";
            throw err;
          }
          throw e;
        }
        pfxCert = loaded.cert;
        pfxKey = loaded.key;
        if (loaded.ca?.length) {
          if (pfxCa === undefined) pfxCa = [];
          ArrayPrototypePush(pfxCa, ...new SafeArrayIterator(loaded.ca));
        }
      }
    }

    // Validate and collect CRL data (all PEM blocks in concatenated bundles).
    const parsedCrls: string[] = [];
    if (options.crl != null) {
      const crls = ArrayIsArray(options.crl) ? options.crl : [options.crl];
      for (const crl of new SafeArrayIterator(crls)) {
        if (crl == null) continue;
        validateKeyCertOption(crl, "options.crl", false);
        const validBlocks = parseAndValidateCrl(crl);
        ArrayPrototypePush(parsedCrls, ...new SafeArrayIterator(validBlocks));
      }
    }

    const { joined: normalizedKey, parts: normalizedKeyParts } =
      normalizeKeyPems(options.key, options.passphrase);
    if (options.cert && normalizedKeyParts.length > 0) {
      validateCertAndKeysMatch(options.cert, normalizedKeyParts);
    }

    const { minVersion, maxVersion } = getProtocolRange(options);

    const hasExplicitCa = options.ca != null;
    const useDefaultCA = !hasExplicitCa;
    const effectiveCa = hasExplicitCa ? options.ca : pfxCa;

    // Trigger the NODE_EXTRA_CA_CERTS load check once when a default-CA
    // SecureContext is constructed so missing-file warnings emit even if no
    // handshake is performed (matching Node's OpenSSL context init).
    if (
      useDefaultCA &&
      !checkedExtraCaEnv &&
      op_get_env_no_permission_check("NODE_EXTRA_CA_CERTS")
    ) {
      checkedExtraCaEnv = true;
      try {
        op_node_get_ca_certificates("extra");
      } catch {
        // Ignore permission errors in restricted Deno environments.
      }
    }

    if (options.singleUse) {
      this.singleUse = true;
    }

    this.context = {
      ca: effectiveCa != null ? normalizeCertValue(effectiveCa) : undefined,
      useDefaultCA,
      hasExplicitCa,
      allowPartialTrustChain: Boolean(options.allowPartialTrustChain),
      honorCipherOrder: options.honorCipherOrder !== undefined
        ? Boolean(options.honorCipherOrder)
        : undefined,
      crls: parsedCrls.length > 0 ? parsedCrls : undefined,
      cert: normalizeCertPem(options.cert) ?? pfxCert,
      key: normalizedKey ?? pfxKey,
      minVersion,
      maxVersion,
      ciphers: options.ciphers,
      cipherSuites: resolveCipherSuites(options.ciphers),
      passphrase: options.passphrase,
      sigalgs: options.sigalgs,
      ecdhCurve: options.ecdhCurve,
      secureOptions: options.secureOptions,
      sessionIdContext: options.sessionIdContext,
    };
    secureContextBrand.add(this.context);
    ObjectDefineProperty(this.context, "_external", {
      __proto__: null,
      configurable: true,
      enumerable: false,
      get(this: object) {
        if (!WeakSetPrototypeHas(secureContextBrand, this)) {
          throw new TypeError("Illegal invocation");
        }
        return this;
      },
    });
    (this.context as any).close = function close(this: object) {
      if (!WeakSetPrototypeHas(secureContextBrand, this)) {
        throw new TypeError("Illegal invocation");
      }
    };
    (this.context as any).setOptions = function setOptions(
      this: any,
      opts?: number,
    ) {
      if (!WeakSetPrototypeHas(secureContextBrand, this)) {
        throw new TypeError("Illegal invocation");
      }
      if (typeof opts === "number") {
        this.secureOptions = (this.secureOptions || 0) | opts;
      }
    };
    (this.context as any).addCACert = function addCACert(
      this: any,
      cert: any,
    ) {
      if (!WeakSetPrototypeHas(secureContextBrand, this)) {
        throw new TypeError("Illegal invocation");
      }
      validateKeyCertOption(cert, "cert", false);
      const normalized = toStringOrUndefined(cert);
      if (normalized === undefined) {
        return;
      }
      if (this.ca === undefined) {
        this.ca = normalized;
      } else if (ArrayIsArray(this.ca)) {
        ArrayPrototypePush(this.ca, normalized);
      } else {
        this.ca = [this.ca, normalized];
      }
    };
    (this.context as any).addCRL = function addCRL(
      this: any,
      crl: any,
    ) {
      if (!WeakSetPrototypeHas(secureContextBrand, this)) {
        throw new TypeError("Illegal invocation");
      }
      validateKeyCertOption(crl, "crl", false);
      const validBlocks = parseAndValidateCrl(crl);
      if (validBlocks.length === 0) return;
      if (this.crls === undefined) {
        this.crls = validBlocks;
      } else {
        ArrayPrototypePush(this.crls, ...new SafeArrayIterator(validBlocks));
      }
    };
  }

  // Backward compat: current _tls_wrap.js accesses .ca, .cert, .key directly
  get ca() {
    return this.context?.ca;
  }
  get cert() {
    return this.context?.cert;
  }
  get key() {
    return this.context?.key;
  }
}

function createSecureContext(options: any = kEmptyObject) {
  return new SecureContext(options);
}

const ALTNAME_NEEDS_ESCAPE_RE = new SafeRegExp('[\\x00-\\x1f\\x7f",]');

function escapeSubjectAltName(altNames: string): string {
  // Fast path: nothing to escape (no control chars, quotes, or embedded commas
  // inside a single entry).
  const entries = StringPrototypeSplit(altNames, ", ");
  let changed = false;
  const escaped: string[] = [];
  for (const entry of new SafeArrayIterator(entries)) {
    let prefix = "";
    if (StringPrototypeStartsWith(entry, "DNS:")) {
      prefix = "DNS:";
    } else if (StringPrototypeStartsWith(entry, "URI:")) {
      prefix = "URI:";
    } else if (StringPrototypeStartsWith(entry, "email:")) {
      prefix = "email:";
    }
    if (prefix !== "") {
      const value = StringPrototypeSlice(entry, prefix.length);
      if (
        !StringPrototypeStartsWith(value, '"') &&
        RegExpPrototypeTest(ALTNAME_NEEDS_ESCAPE_RE, value)
      ) {
        ArrayPrototypePush(escaped, prefix + JSONStringify(value));
        changed = true;
        continue;
      }
    }
    ArrayPrototypePush(escaped, entry);
  }
  return changed ? ArrayPrototypeJoin(escaped, ", ") : altNames;
}

function translatePeerCertificate(c: any) {
  if (!c) {
    return null;
  }

  if (c.issuerCertificate != null) {
    if (c.issuerCertificate === c) {
      // Self-signed root CA: issuer is itself. Intentional self-assignment
      // to preserve the circular reference (matches Node.js behavior).
      c.issuerCertificate = c;
    } else {
      c.issuerCertificate = translatePeerCertificate(c.issuerCertificate);
    }
  }

  if (typeof c.subjectaltname === "string") {
    c.subjectaltname = escapeSubjectAltName(c.subjectaltname);
  }

  if (typeof c.infoAccess === "string") {
    const info = c.infoAccess;
    c.infoAccess = { __proto__: null };

    StringPrototypeReplace(
      info,
      new SafeRegExp("([^\\n:]*):([^\\n]*)(?:\\n|$)", "g"),
      (_all: string, key: string, value: string) => {
        const normalized = StringPrototypeCharCodeAt(value, 0) === 0x22
          ? JSONParse(value)
          : value;
        if (ObjectHasOwn(c.infoAccess, key)) {
          ArrayPrototypePush(c.infoAccess[key], normalized);
        } else {
          c.infoAccess[key] = [normalized];
        }
        return "";
      },
    );
  }

  return c;
}

return {
  SecureContext,
  convertALPNProtocols,
  createSecureContext,
  translatePeerCertificate,
  default: {
    SecureContext,
    createSecureContext,
    translatePeerCertificate,
  },
};
})();
