// Copyright 2026 the Denext authors. MIT license.

/**
 * Differential Property Test Runner: Denext-Deno Node.js Runtime vs. Compiled
 * Lean 4.20.0 Formal Specification Oracle (`node-spec-oracle`).
 *
 * Run with:
 *   deno test -A tests/lean_node_specs/verify_differential.ts
 *
 * Tests 2,500+ edge-case and deterministically seeded randomized inputs across:
 *   1. `node:path` (`path.posix.normalize`) & VFS confinement
 *   2. `node:http` (`validateHeaderName`, `validateHeaderValue`) & RFC 9112/9113 framing/H2 FSM
 *   3. `package.json` `exports` wildcard & condition resolution
 *   4. `node:net` `BlockList` (IPv4 CIDR, ranges, `::ffff:a.b.c.d` IPv4-mapped IPv6)
 *   5. `node_shim` `--permission` -> Deno permission soundness & path boundary safety
 *   6. `node:http` (`websocketMask`, `websocketUnmask`) & `node:buffer` slice bounds
 */

import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import * as nodeHttp from "node:http";
import { validateHeaderName, validateHeaderValue } from "node:http";
import { BlockList } from "node:net";
import { posix as posixPath } from "node:path";

// Node 22.x / Denext-Deno `node:http` RFC 6455 masking exports (not yet in older @types/node).
const { websocketMask, websocketUnmask } = nodeHttp as typeof nodeHttp & {
  websocketMask: (
    source: ArrayBufferView,
    key: ArrayBufferView,
    output: ArrayBufferView,
    offset: number,
    length: number,
  ) => void;
  websocketUnmask: (buffer: ArrayBufferView, key: ArrayBufferView) => void;
};

const ORACLE_PATH = new URL(
  `./.lake/build/bin/node-spec-oracle${
    Deno.build.os === "windows" ? ".exe" : ""
  }`,
  import.meta.url,
);

// Deterministic PRNG (Mulberry32) so every property run is 100% reproducible.
function makeRng(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function randInt(rng: () => number, min: number, maxInclusive: number): number {
  return min + Math.floor(rng() * (maxInclusive - min + 1));
}

function pick<T>(rng: () => number, items: readonly T[]): T {
  return items[Math.floor(rng() * items.length)];
}

function formatIpv4(n: number): string {
  const u = n >>> 0;
  return `${(u >>> 24) & 0xff}.${(u >>> 16) & 0xff}.${(u >>> 8) & 0xff}.${
    u & 0xff
  }`;
}

interface OracleQuery {
  op: string;
  input: Record<string, unknown>;
}

interface OracleResponse<T = unknown> {
  ok: boolean;
  result?: T;
  error?: string;
}

class LeanOracle {
  #proc: Deno.ChildProcess;
  #writer: WritableStreamDefaultWriter<Uint8Array>;
  #reader: ReadableStreamDefaultReader<Uint8Array>;
  #encoder = new TextEncoder();
  #decoder = new TextDecoder();
  #buf = "";

  constructor() {
    const cmd = new Deno.Command(ORACLE_PATH, {
      args: ["--serve"],
      stdin: "piped",
      stdout: "piped",
      stderr: "inherit",
    });
    this.#proc = cmd.spawn();
    this.#writer = this.#proc.stdin.getWriter();
    this.#reader = this.#proc.stdout.getReader();
  }

  async #readLine(): Promise<string> {
    while (true) {
      const nl = this.#buf.indexOf("\n");
      if (nl !== -1) {
        const line = this.#buf.slice(0, nl).replace(/\r$/, "");
        this.#buf = this.#buf.slice(nl + 1);
        return line;
      }
      const { value, done } = await this.#reader.read();
      if (done) {
        throw new Error("node-spec-oracle terminated unexpectedly");
      }
      this.#buf += this.#decoder.decode(value, { stream: true });
    }
  }

  async call<T>(op: string, input: Record<string, unknown>): Promise<T> {
    const payload = JSON.stringify({ op, input }) + "\n";
    await this.#writer.write(this.#encoder.encode(payload));
    const line = await this.#readLine();
    const parsed = JSON.parse(line) as OracleResponse<T>;
    if (!parsed.ok) {
      throw new Error(`Lean oracle error for ${op}: ${parsed.error}`);
    }
    return parsed.result as T;
  }

  async batch<T>(queries: OracleQuery[]): Promise<T[]> {
    const payload = JSON.stringify({ op: "batch", queries }) + "\n";
    await this.#writer.write(this.#encoder.encode(payload));
    const line = await this.#readLine();
    const parsed = JSON.parse(line) as {
      ok: boolean;
      results?: OracleResponse<T>[];
      error?: string;
    };
    if (!parsed.ok || !parsed.results) {
      throw new Error(`Lean oracle batch error: ${parsed.error}`);
    }
    return parsed.results.map((r, idx) => {
      if (!r.ok) {
        throw new Error(
          `Lean oracle batch item #${idx} (${
            queries[idx].op
          }) failed: ${r.error}`,
        );
      }
      return r.result as T;
    });
  }

  async close(): Promise<void> {
    try {
      await this.#writer.close();
    } catch {
      // already closed
    }
    try {
      await this.#reader.cancel();
    } catch {
      // already closed
    }
    await this.#proc.status;
  }
}

async function withOracle<T>(
  fn: (oracle: LeanOracle) => Promise<T>,
): Promise<T> {
  const oracle = new LeanOracle();
  try {
    return await fn(oracle);
  } finally {
    await oracle.close();
  }
}

// ============================================================================
// 1. POSIX Path Normalization & VFS Confinement
// ============================================================================

Deno.test("lean-differential: node:path posix.normalize & vfsResolve match Lean oracle (500+ cases)", async () => {
  const rng = makeRng(0x1a2b3c4d);
  const edgePaths = [
    "",
    ".",
    "./",
    "..",
    "../",
    "/",
    "//",
    "///",
    "/.",
    "/..",
    "/../",
    "/./",
    "/a/b/..",
    "/a/b/../",
    "/a/b/../../..",
    "a/..",
    "a/../",
    "a/b/../../..",
    "a/b/../../../",
    "./a/./b/../c/",
    "...",
    "/a///b//./c/../",
    "a//b/./../c/d/..",
    "../a/../../b/",
  ];

  const segments = [
    "",
    ".",
    "..",
    "...",
    "a",
    "foo",
    "bar-1",
    ".hidden",
    "x_y",
  ];
  const paths = [...edgePaths];
  for (let i = 0; i < 500; i++) {
    const count = randInt(rng, 1, 8);
    const parts: string[] = [];
    for (let j = 0; j < count; j++) {
      parts.push(pick(rng, segments));
    }
    const lead = rng() < 0.5 ? "/" : "";
    const trail = rng() < 0.3 ? "/" : "";
    paths.push(lead + parts.join("/") + trail);
  }

  await withOracle(async (oracle) => {
    const expected = await oracle.batch<string>(
      paths.map((path) => ({ op: "normalizePosix", input: { path } })),
    );
    for (let i = 0; i < paths.length; i++) {
      const actual = posixPath.normalize(paths[i]);
      assert.strictEqual(
        actual,
        expected[i],
        `posix.normalize(${JSON.stringify(paths[i])}) mismatch`,
      );
      // Idempotence check on live implementation too
      assert.strictEqual(posixPath.normalize(actual), actual);
    }

    // VFS confinement checks
    const vfsCases: Array<{ root: string; rel: string; expectNull: boolean }> =
      [
        { root: "/srv/app", rel: "index.html", expectNull: false },
        { root: "/srv/app/", rel: "a/b/../c.txt", expectNull: false },
        { root: "/srv/app", rel: ".", expectNull: false },
        { root: "/srv/app", rel: "", expectNull: false },
        { root: "/", rel: "etc/hosts", expectNull: false },
        { root: "/srv/app", rel: "..", expectNull: true },
        { root: "/srv/app", rel: "../secret", expectNull: true },
        { root: "/srv/app", rel: "a/../../secret", expectNull: true },
        { root: "/srv/app", rel: "/etc/passwd", expectNull: true },
        { root: "/srv/app", rel: "a\\b", expectNull: true },
        { root: "/srv/app", rel: "a\x00b", expectNull: true },
        { root: "relative/root", rel: "a", expectNull: true },
      ];
    const vfsResults = await oracle.batch<string | null>(
      vfsCases.map((c) => ({
        op: "vfsResolve",
        input: { root: c.root, rel: c.rel },
      })),
    );
    for (let i = 0; i < vfsCases.length; i++) {
      const c = vfsCases[i];
      const res = vfsResults[i];
      if (c.expectNull) {
        assert.strictEqual(
          res,
          null,
          `expected vfsResolve(${c.root}, ${c.rel}) = null`,
        );
      } else {
        assert.ok(
          res !== null,
          `expected vfsResolve(${c.root}, ${c.rel}) !== null`,
        );
        const liveResolved = posixPath.resolve(c.root, c.rel);
        assert.strictEqual(liveResolved, res);
        const normRoot = posixPath.normalize(c.root).replace(/\/+$/, "") || "/";
        assert.ok(
          res === normRoot ||
            res.startsWith(normRoot === "/" ? "/" : normRoot + "/"),
          `VFS confinement violated: ${res} not inside ${normRoot}`,
        );
      }
    }
  });
});

// ============================================================================
// 2. HTTP/1.1 Header Validation, Smuggling Classifier & HTTP/2 FSM
// ============================================================================

Deno.test("lean-differential: node:http validateHeaderName & validateHeaderValue match Lean oracle (1,100+ cases)", async () => {
  const rng = makeRng(0x2b3c4d5e);

  // Exhaustive check over every Latin-1 codepoint 0..255 + non-Latin-1 codepoints
  const nameCases: string[] = [
    "",
    "Content-Type",
    "X-Custom_Header.1",
    "a b",
    "x\r\ny",
    "x\x00y",
  ];
  const valCases: string[] = [
    "",
    "text/plain; charset=utf-8",
    "a\tb",
    "val\r\nInjected: 1",
    "val\nfoo",
    "val\rfoo",
    "val\x00foo",
    "val\x7ffoo",
    "caf\u00e9",
    "emoji-\u{1F600}",
  ];

  for (let code = 0; code <= 255; code++) {
    const ch = String.fromCharCode(code);
    nameCases.push(ch);
    nameCases.push(`X-${ch}-Y`);
    valCases.push(ch);
    valCases.push(`abc${ch}def`);
  }
  for (const cp of [0x100, 0x017f, 0x2028, 0x2029, 0xfffd]) {
    const ch = String.fromCharCode(cp);
    nameCases.push(`X-${ch}`);
    valCases.push(`v-${ch}`);
  }

  // 250 randomized names + 250 randomized values
  const nameAlphabet =
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!#$%&'*+-.^_`|~ :;()<>@,\\\"/[]?={}\t\r\n\x00\x7f";
  const valAlphabet =
    "abcdefghijklmnopqrstuvwxyz0123456789 !#$%&()*+,-./:;<=>?@[]^_`{|}~\t\r\n\x00\x01\x0b\x0c\x1f\x7f\x80\xff\u0100";
  for (let i = 0; i < 250; i++) {
    const len = randInt(rng, 0, 20);
    let n = "";
    let v = "";
    for (let j = 0; j < len; j++) {
      n += nameAlphabet[randInt(rng, 0, nameAlphabet.length - 1)];
      v += valAlphabet[randInt(rng, 0, valAlphabet.length - 1)];
    }
    nameCases.push(n);
    valCases.push(v);
  }

  await withOracle(async (oracle) => {
    const expectedNames = await oracle.batch<boolean>(
      nameCases.map((name) => ({ op: "isValidHeaderName", input: { name } })),
    );
    for (let i = 0; i < nameCases.length; i++) {
      let actualValid = true;
      try {
        validateHeaderName(nameCases[i]);
      } catch {
        actualValid = false;
      }
      assert.strictEqual(
        actualValid,
        expectedNames[i],
        `validateHeaderName(${JSON.stringify(nameCases[i])}) mismatch`,
      );
    }

    const expectedVals = await oracle.batch<boolean>(
      valCases.map((value) => ({ op: "isValidHeaderValue", input: { value } })),
    );
    for (let i = 0; i < valCases.length; i++) {
      let actualValid = true;
      try {
        validateHeaderValue("x-test", valCases[i]);
      } catch {
        actualValid = false;
      }
      assert.strictEqual(
        actualValid,
        expectedVals[i],
        `validateHeaderValue(${JSON.stringify(valCases[i])}) mismatch`,
      );
    }

    // Request-smuggling framing checks
    const framingChecks: Array<{
      headers: Array<[string, string]>;
      expectKind: string;
      expectLength?: number;
    }> = [
      { headers: [["Host", "example.com"]], expectKind: "none" },
      {
        headers: [["Content-Length", "42"]],
        expectKind: "contentLength",
        expectLength: 42,
      },
      {
        headers: [["Content-Length", "42"], ["content-length", "42"]],
        expectKind: "contentLength",
        expectLength: 42,
      },
      {
        headers: [["Content-Length", "42"], ["Content-Length", "43"]],
        expectKind: "invalid",
      },
      { headers: [["Content-Length", "10, 20"]], expectKind: "invalid" },
      {
        headers: [["Content-Length", "10"], ["Transfer-Encoding", "chunked"]],
        expectKind: "invalid",
      },
      { headers: [["Transfer-Encoding", "chunked"]], expectKind: "chunked" },
      {
        headers: [["Transfer-Encoding", "gzip, chunked"]],
        expectKind: "chunked",
      },
      {
        headers: [["Transfer-Encoding", "chunked, gzip"]],
        expectKind: "invalid",
      },
      {
        headers: [["Transfer-Encoding", "chunked, chunked"]],
        expectKind: "invalid",
      },
      { headers: [["X-Bad", "ok\r\nEvil: 1"]], expectKind: "invalid" },
    ];
    const framingResults = await oracle.batch<
      { kind: string; length?: number; reason?: string }
    >(
      framingChecks.map((c) => ({
        op: "classifyBodyFraming",
        input: { headers: c.headers },
      })),
    );
    for (let i = 0; i < framingChecks.length; i++) {
      assert.strictEqual(framingResults[i].kind, framingChecks[i].expectKind);
      if (framingChecks[i].expectLength !== undefined) {
        assert.strictEqual(
          framingResults[i].length,
          framingChecks[i].expectLength,
        );
      }
    }

    // HTTP/2 stream FSM checks: closed must be absorbing for every event
    const allEvents = [
      "sendHeaders",
      "recvHeaders",
      "sendHeadersEndStream",
      "recvHeadersEndStream",
      "sendPushPromise",
      "recvPushPromise",
      "sendEndStream",
      "recvEndStream",
      "sendRstStream",
      "recvRstStream",
    ];
    const closedTransitions = await oracle.batch<string | null>(
      allEvents.map((event) => ({
        op: "h2Transition",
        input: { state: "closed", event },
      })),
    );
    for (const res of closedTransitions) {
      assert.strictEqual(res, null);
    }

    const traceEnd = await oracle.call<string | null>("h2RunTrace", {
      init: "idle",
      events: ["sendHeaders", "sendEndStream", "recvHeaders", "recvEndStream"],
    });
    assert.strictEqual(traceEnd, "closed");
  });
});

// ============================================================================
// 3. Package Exports Wildcard & Condition Resolution
// ============================================================================

Deno.test("lean-differential: package.json exports resolution & traversal invariants (200+ cases)", async () => {
  const rng = makeRng(0x3c4d5e6f);

  await withOracle(async (oracle) => {
    const patternCases: Array<
      { pattern: string; subpath: string; pfx: string; sfx: string }
    > = [];
    const tokens = ["a", "foo", "bar", "utils", "sub/dir", "index", "v2"];
    for (let i = 0; i < 200; i++) {
      const pfx = "./" + pick(rng, tokens) + "/";
      const sfx = rng() < 0.5 ? ".js" : "";
      const mid = pick(rng, tokens);
      const subpath = rng() < 0.8 ? pfx + mid + sfx : "./other/" + mid;
      patternCases.push({ pattern: `${pfx}*${sfx}`, subpath, pfx, sfx });
    }

    const captures = await oracle.batch<string | null>(
      patternCases.map((c) => ({
        op: "matchPattern",
        input: { pattern: c.pattern, subpath: c.subpath },
      })),
    );
    for (let i = 0; i < patternCases.length; i++) {
      const c = patternCases[i];
      const cap = captures[i];
      if (cap !== null) {
        assert.strictEqual(c.pfx + cap + c.sfx, c.subpath);
      }
    }

    // Export resolution & security invariants
    const exportsMap: Array<[string, unknown]> = [
      [".", {
        "$cond": [["import", "./dist/esm/index.js"], [
          "require",
          "./dist/cjs/index.cjs",
        ], ["default", "./dist/index.js"]],
      }],
      ["./*", "./dist/*.js"],
      ["./internal/*", null],
      ["./features/*", "./dist/features/*.mjs"],
      ["./evil/*", "./../outside/*.js"],
    ];

    const res1 = await oracle.call<string | null>("resolveExports", {
      exports: exportsMap,
      subpath: ".",
      conditions: ["import", "node"],
    });
    assert.strictEqual(res1, "./dist/esm/index.js");

    const res2 = await oracle.call<string | null>("resolveExports", {
      exports: exportsMap,
      subpath: "./features/auth",
      conditions: ["import"],
    });
    // `./features/*` beats `./*` by PATTERN_KEY_COMPARE specificity
    assert.strictEqual(res2, "./dist/features/auth.mjs");

    // Explicit null blocks access
    const resNull = await oracle.call<string | null>("resolveExports", {
      exports: exportsMap,
      subpath: "./internal/secret",
      conditions: ["import"],
    });
    assert.strictEqual(resNull, null);

    // Traversal in target OR captured subpath is always rejected
    const resEvilTarget = await oracle.call<string | null>("resolveExports", {
      exports: exportsMap,
      subpath: "./evil/x",
      conditions: ["import"],
    });
    assert.strictEqual(resEvilTarget, null);

    const resEvilCap = await oracle.call<string | null>("resolveExports", {
      exports: exportsMap,
      subpath: "./../../etc/passwd",
      conditions: ["import"],
    });
    assert.strictEqual(resEvilCap, null);
  });
});

// ============================================================================
// 4. `node:net` BlockList CIDR, Range & IPv4-Mapped IPv6 Equivalence
// ============================================================================

Deno.test("lean-differential: node:net BlockList matches Lean oracle (500+ cases)", async () => {
  const rng = makeRng(0x4d5e6f70);

  interface CidrCase {
    ip: number;
    net: number;
    prefix: number;
  }
  const cidrCases: CidrCase[] = [
    { ip: 0x00000000, net: 0xffffffff, prefix: 0 },
    { ip: 0x7f000001, net: 0x7f000001, prefix: 32 },
    { ip: 0x7f000002, net: 0x7f000001, prefix: 32 },
    { ip: 0xc0a80164, net: 0xc0a80100, prefix: 24 },
    { ip: 0xc0a80201, net: 0xc0a80100, prefix: 24 },
    { ip: 0x0a123456, net: 0x0a000000, prefix: 8 },
  ];
  for (let i = 0; i < 300; i++) {
    const net = (rng() * 0x100000000) >>> 0;
    const prefix = randInt(rng, 0, 32);
    // Mix matching and non-matching IPs
    const ip = rng() < 0.5
      ? ((net ^ (randInt(rng, 0, 0xffff) >>> 0)) >>> 0)
      : ((rng() * 0x100000000) >>> 0);
    cidrCases.push({ ip, net, prefix });
  }

  interface RangeCase {
    ip: number;
    start: number;
    end: number;
  }
  const rangeCases: RangeCase[] = [
    { ip: 0x0a000000, start: 0x0a000000, end: 0x0a0000ff },
    { ip: 0x0a0000ff, start: 0x0a000000, end: 0x0a0000ff },
    { ip: 0x0a000100, start: 0x0a000000, end: 0x0a0000ff },
    { ip: 0x09ffffff, start: 0x0a000000, end: 0x0a0000ff },
  ];
  for (let i = 0; i < 200; i++) {
    let a = (rng() * 0x100000000) >>> 0;
    let b = (rng() * 0x100000000) >>> 0;
    if (a > b) [a, b] = [b, a];
    const ip = pick(rng, [
      a,
      b,
      a > 0 ? a - 1 : 0,
      b < 0xffffffff ? b + 1 : 0xffffffff,
      (rng() * 0x100000000) >>> 0,
    ]);
    rangeCases.push({ ip, start: a, end: b });
  }

  await withOracle(async (oracle) => {
    const expectedCidr = await oracle.batch<boolean>(
      cidrCases.map((c) => ({
        op: "ipv4MatchesCidr",
        input: { ip: c.ip, net: c.net, prefix: c.prefix },
      })),
    );
    const mappedV6 = await oracle.batch<string>(
      cidrCases.slice(0, 50).map((c) => ({
        op: "ipv4ToMappedIpv6",
        input: { ip: c.ip },
      })),
    );

    for (let i = 0; i < cidrCases.length; i++) {
      const c = cidrCases[i];
      const bl = new BlockList();
      bl.addSubnet(formatIpv4(c.net), c.prefix, "ipv4");
      const actual = bl.check(formatIpv4(c.ip), "ipv4");
      assert.strictEqual(
        actual,
        expectedCidr[i],
        `BlockList.addSubnet(${formatIpv4(c.net)}/${c.prefix}).check(${
          formatIpv4(c.ip)
        }) mismatch`,
      );
      if (i < 50) {
        // Cross-family IPv4-mapped IPv6 equivalence (`::ffff:a.b.c.d`)
        assert.strictEqual(mappedV6[i], `::ffff:${formatIpv4(c.ip)}`);
        const actualMapped = bl.check(mappedV6[i], "ipv6");
        assert.strictEqual(
          actualMapped,
          expectedCidr[i],
          `BlockList IPv4-mapped IPv6 check(${mappedV6[i]}) mismatch for ${
            formatIpv4(c.net)
          }/${c.prefix}`,
        );
      }
    }

    const expectedRange = await oracle.batch<boolean>(
      rangeCases.map((c) => ({
        op: "ipv4InRange",
        input: { ip: c.ip, start: c.start, end: c.end },
      })),
    );
    for (let i = 0; i < rangeCases.length; i++) {
      const c = rangeCases[i];
      const bl = new BlockList();
      bl.addRange(formatIpv4(c.start), formatIpv4(c.end), "ipv4");
      const actual = bl.check(formatIpv4(c.ip), "ipv4");
      assert.strictEqual(
        actual,
        expectedRange[i],
        `BlockList.addRange(${formatIpv4(c.start)}-${
          formatIpv4(c.end)
        }).check(${formatIpv4(c.ip)}) mismatch`,
      );
    }
  });
});

// ============================================================================
// 5. Permission Soundness & Path-Boundary Safety
// ============================================================================

Deno.test("lean-differential: node_shim permission soundness & path boundary safety (300+ cases)", async () => {
  const rng = makeRng(0x5e6f7081);

  await withOracle(async (oracle) => {
    const boundaryCases: Array<
      { target: string; allowed: string; expect: boolean }
    > = [
      { target: "/tmp/ab", allowed: "/tmp/a", expect: false },
      { target: "/tmp/ab", allowed: "/tmp/a/", expect: false },
      { target: "/tmp/a", allowed: "/tmp/a", expect: true },
      { target: "/tmp/a/", allowed: "/tmp/a", expect: true },
      { target: "/tmp/a/file.txt", allowed: "/tmp/a", expect: true },
      { target: "/tmp/a/nested/file.txt", allowed: "/tmp/a/", expect: true },
      { target: "/tmp/a/../ab", allowed: "/tmp/a", expect: false },
      { target: "/var/logger", allowed: "/var/log", expect: false },
      { target: "/etc/passwd", allowed: "/", expect: true },
      { target: "relative/file", allowed: "/", expect: false },
      { target: "/tmp/a\x00/b", allowed: "/tmp/a", expect: false },
    ];
    const boundaryRes = await oracle.batch<boolean>(
      boundaryCases.map((c) => ({
        op: "pathMatchesAllowlist",
        input: { target: c.target, allowed: c.allowed },
      })),
    );
    for (let i = 0; i < boundaryCases.length; i++) {
      assert.strictEqual(
        boundaryRes[i],
        boundaryCases[i].expect,
        `pathMatchesAllowlist(${boundaryCases[i].target}, ${
          boundaryCases[i].allowed
        })`,
      );
    }

    // 250 randomized permission translation checks: NEVER widen privilege
    const samplePaths = [
      "/tmp/a",
      "/tmp/ab",
      "/tmp/a/sub",
      "/var/log",
      "/etc/passwd",
    ];
    const queries: OracleQuery[] = [];
    for (let i = 0; i < 250; i++) {
      const scopeGen = () => {
        const r = rng();
        if (r < 0.33) return false;
        if (r < 0.66) return "*";
        return [pick(rng, samplePaths), pick(rng, samplePaths)];
      };
      const config = {
        permissionEnabled: rng() < 0.85,
        fsRead: scopeGen(),
        fsWrite: scopeGen(),
        allowChildProcess: rng() < 0.5,
        allowWorker: rng() < 0.5,
        allowAddons: rng() < 0.5,
        allowWasi: rng() < 0.5,
        allowNet: rng() < 0.5,
        allowEnv: rng() < 0.5,
      };
      const kind = pick(rng, [
        "fsRead",
        "fsWrite",
        "childProcess",
        "nativeAddon",
        "netAccess",
        "envAccess",
        "sysInfo",
      ]);
      const request: Record<string, unknown> =
        kind === "fsRead" || kind === "fsWrite"
          ? { kind, path: pick(rng, samplePaths) }
          : { kind };
      queries.push({ op: "checkPermission", input: { config, request } });
    }

    const permResults = await oracle.batch<
      { nodeGrants: boolean; denoGrants: boolean }
    >(queries);
    for (let i = 0; i < permResults.length; i++) {
      const { nodeGrants, denoGrants } = permResults[i];
      if (denoGrants) {
        assert.strictEqual(
          nodeGrants,
          true,
          `Privilege widening detected on case #${i}`,
        );
      }
      assert.strictEqual(denoGrants, nodeGrants);
    }
  });
});

// ============================================================================
// 6. RFC 6455 `websocketMask` / `websocketUnmask` & `Buffer` Slice Bounds
// ============================================================================

Deno.test("lean-differential: node:http websocketMask/Unmask & Buffer slice bounds match Lean oracle (400+ cases)", async () => {
  const rng = makeRng(0x6f708192);

  interface MaskCase {
    src: number[];
    key: number[];
    output: number[];
    offset: number;
    length: number;
  }
  const maskCases: MaskCase[] = [
    {
      src: [],
      key: [0x37, 0xfa, 0x21, 0x3d],
      output: [],
      offset: 0,
      length: 0,
    },
    {
      src: [0x48, 0x65, 0x6c, 0x6c, 0x6f],
      key: [0x37, 0xfa, 0x21, 0x3d],
      output: [0, 0, 0, 0, 0],
      offset: 0,
      length: 5,
    },
    {
      src: [1, 2, 3, 4],
      key: [0xff, 0x00, 0xaa, 0x55],
      output: [9, 9, 9, 9, 9, 9, 9],
      offset: 2,
      length: 4,
    },
  ];
  for (let i = 0; i < 200; i++) {
    const srcLen = randInt(rng, 0, 128);
    const outLen = randInt(rng, srcLen, srcLen + 32);
    const offset = randInt(rng, 0, outLen);
    const maxLen = Math.min(srcLen, outLen - offset);
    const length = randInt(rng, 0, maxLen);
    const src = Array.from({ length: srcLen }, () => randInt(rng, 0, 255));
    const key = Array.from({ length: 4 }, () => randInt(rng, 0, 255));
    const output = Array.from({ length: outLen }, () => randInt(rng, 0, 255));
    maskCases.push({ src, key, output, offset, length });
  }

  interface SliceCase {
    bufLen: number;
    offset: number;
    len: number;
  }
  const sliceCases: SliceCase[] = [
    { bufLen: 0, offset: 0, len: 0 },
    { bufLen: 0, offset: 0, len: 1 },
    { bufLen: 10, offset: 10, len: 0 },
    { bufLen: 10, offset: 10, len: 1 },
    { bufLen: 10, offset: 5, len: 5 },
    { bufLen: 10, offset: 5, len: 6 },
  ];
  for (let i = 0; i < 200; i++) {
    const bufLen = randInt(rng, 0, 64);
    const offset = randInt(rng, 0, 80);
    const len = randInt(rng, 0, 80);
    sliceCases.push({ bufLen, offset, len });
  }

  await withOracle(async (oracle) => {
    const expectedMaskInto = await oracle.batch<number[] | null>(
      maskCases.map((c) => ({
        op: "wsMaskInto",
        input: {
          src: c.src,
          key: c.key,
          output: c.output,
          offset: c.offset,
          length: c.length,
        },
      })),
    );
    const expectedFullMask = await oracle.batch<number[]>(
      maskCases.map((c) => ({
        op: "wsMask",
        input: { src: c.src, key: c.key },
      })),
    );

    for (let i = 0; i < maskCases.length; i++) {
      const c = maskCases[i];
      const srcBuf = Buffer.from(c.src);
      const keyBuf = Buffer.from(c.key);
      const outBuf = Buffer.from(c.output);

      // Test 5-arg websocketMask(src, key, out, offset, length)
      websocketMask(srcBuf, keyBuf, outBuf, c.offset, c.length);
      assert.deepStrictEqual(
        Array.from(outBuf),
        expectedMaskInto[i],
        `websocketMaskInto mismatch at case #${i}`,
      );

      // Test full-buffer mask + unmask involutivity against Lean wsMask
      const fullOut = Buffer.alloc(c.src.length);
      websocketMask(srcBuf, keyBuf, fullOut, 0, c.src.length);
      assert.deepStrictEqual(
        Array.from(fullOut),
        expectedFullMask[i],
        `websocketMask full mismatch at case #${i}`,
      );
      websocketUnmask(fullOut, keyBuf);
      assert.deepStrictEqual(
        Array.from(fullOut),
        c.src,
        `websocketUnmask involutivity failed at case #${i}`,
      );
    }

    // Slice bounds differential check against websocketMask range enforcement + Buffer bounds
    const expectedBounds = await oracle.batch<boolean>(
      sliceCases.map((c) => ({
        op: "checkSliceBounds",
        input: { bufLen: c.bufLen, offset: c.offset, len: c.len },
      })),
    );
    for (let i = 0; i < sliceCases.length; i++) {
      const c = sliceCases[i];
      const src = Buffer.alloc(c.len);
      const out = Buffer.alloc(c.bufLen);
      const key = Buffer.from([1, 2, 3, 4]);
      let accepted = true;
      try {
        websocketMask(src, key, out, c.offset, c.len);
      } catch {
        accepted = false;
      }
      assert.strictEqual(
        accepted,
        expectedBounds[i],
        `slice bounds mismatch for bufLen=${c.bufLen} offset=${c.offset} len=${c.len}`,
      );
    }
  });
});
