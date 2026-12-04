// Copyright 2018-2026 the Deno authors. MIT license.

import { BigIntStats, Stats } from "node:fs";
import process from "node:process";
import {
  assert,
  assertEquals,
  assertNotStrictEquals,
  assertStrictEquals,
  assertStringIncludes,
} from "@std/assert";

/**
 * Asserts that a callback-style API calls its callback once when the callback
 * throws, and that the throw surfaces as an uncaught exception (Node's
 * behaviour) instead of reaching the callback a second time as an error.
 */
export async function assertCallbackThrowUncaughtOnce(
  invoke: (callback: (...args: unknown[]) => void) => void,
) {
  const thrown = new Error("thrown by the callback");
  let calls = 0;
  const { promise, resolve } = Promise.withResolvers<unknown>();
  const onUncaught = (err: unknown) => resolve(err);
  process.on("uncaughtException", onUncaught);
  try {
    invoke(() => {
      calls++;
      throw thrown;
    });
    assertStrictEquals(await promise, thrown);
    // A second call would come from the same promise chain: give it a turn.
    await new Promise((r) => setTimeout(r, 10));
    assertEquals(calls, 1);
  } finally {
    process.off("uncaughtException", onUncaught);
  }
}

/** Asserts that an error thrown in a callback will not be wrongly caught. */
export async function assertCallbackErrorUncaught(
  { prelude, invocation, cleanup }: {
    /** Any code which needs to run before the actual invocation (notably, any import statements). */
    prelude?: string;
    /**
     * The start of the invocation of the function, e.g. `open("foo.txt", `.
     * The callback will be added after it.
     */
    invocation: string;
    /** Called after the subprocess is finished but before running the assertions, e.g. to clean up created files. */
    cleanup?: () => Promise<void> | void;
  },
) {
  // Since the error has to be uncaught, and that will kill the Deno process,
  // the only way to test this is to spawn a subprocess.
  const p = new Deno.Command(Deno.execPath(), {
    args: [
      "eval",
      `${prelude ?? ""}
  
        ${invocation}(err) => {
          // If the bug is present and the callback is called again with an error,
          // don't throw another error, so if the subprocess fails we know it had the correct behaviour.
          if (!err) throw new Error("success");
        });`,
    ],
    stderr: "piped",
  });
  const { stderr, success } = await p.output();
  const error = new TextDecoder().decode(stderr);
  await cleanup?.();
  assert(!success);
  assertStringIncludes(error, "Error: success");
}

const numberFields = [
  "dev",
  "mode",
  "nlink",
  "uid",
  "gid",
  "rdev",
  "blksize",
  "ino",
  "size",
  "blocks",
  "atimeMs",
  "mtimeMs",
  "ctimeMs",
  "birthtimeMs",
];

const bigintFields = [
  ...numberFields,
  "atimeNs",
  "mtimeNs",
  "ctimeNs",
  "birthtimeNs",
];

const dateFields = [
  "atime",
  "mtime",
  "ctime",
  "birthtime",
];

const timeFields = ["atime", "mtime", "birthtime", "ctime"] as const;

/** A stat time of `expected` in nanoseconds: `Deno.FileInfo`'s exact `*Ns`
 * field, else its Date's whole milliseconds. */
function expectedTimeNs(
  expected: Deno.FileInfo,
  k: typeof timeFields[number],
): bigint {
  return expected[`${k}Ns` as const] ??
    BigInt(expected[k]!.getTime()) * 1000000n;
}

/** Milliseconds with their fraction, as Node's `Stats.*Ms` hold them. */
function msFromNs(ns: bigint): number {
  const ms = ns / 1000000n;
  return Number(ms) + Number(ns - ms * 1000000n) / 1e6;
}

export function assertStats(actual: Stats, expected: Deno.FileInfo) {
  [...numberFields, ...dateFields].forEach(function (k) {
    assert(k in actual, `${k} should be in Stats`);
    assertNotStrictEquals(
      actual[k as keyof Stats],
      undefined,
      `${k} should not be undefined`,
    );
    assertNotStrictEquals(
      actual[k as keyof Stats],
      null,
      `${k} should not be null`,
    );
  });

  numberFields.forEach((k) => {
    assertStrictEquals(
      typeof actual[k as keyof Stats],
      "number",
      `${k} should be a number`,
    );
  });

  dateFields.forEach((k) => {
    assert(actual[k as keyof Stats] instanceof Date, `${k} should be a Date`);
  });

  // Some properties from Deno.FileInfo may be null,
  // while node:fs Stats always has number / Date properties.
  // So we only check properties that are not null in Deno.FileInfo.
  assertEquals(actual.dev, expected.dev);
  if (expected.gid) assertEquals(actual.gid, expected.gid, "Stats.gid");
  assertEquals(actual.size, expected.size, "Stats.size");
  if (expected.blksize) {
    assertEquals(actual.blksize, expected.blksize, "Stats.blksize");
  }
  if (expected.blocks) {
    assertEquals(actual.blocks, expected.blocks, "Stats.blocks");
  }
  if (expected.ino) assertEquals(actual.ino, expected.ino, "Stats.ino");
  if (expected.mode) assertEquals(actual.mode, expected.mode, "Stats.mode");
  if (expected.nlink) assertEquals(actual.nlink, expected.nlink, "Stats.nlink");
  if (expected.rdev) assertEquals(actual.rdev, expected.rdev, "Stats.rdev");
  if (expected.uid) assertEquals(actual.uid, expected.uid, "Stats.uid");
  for (const k of timeFields) {
    if (!expected[k]?.getTime()) continue;
    // Stats keeps the file system's sub-millisecond precision as a fraction
    // of `*Ms` (Node: `sec * 1e3 + nsec / 1e6`), and its Date rounds it.
    const ms = msFromNs(expectedTimeNs(expected, k));
    assertEquals(actual[`${k}Ms` as const], ms, `Stats.${k}Ms`);
    assertEquals(actual[k].getTime(), Math.round(ms), `Stats.${k}`);
  }
  assertEquals(actual.isFile(), expected.isFile, "Stats.isFile");
  assertEquals(actual.isDirectory(), expected.isDirectory, "Stats.isDirectory");
  assertEquals(
    actual.isSymbolicLink(),
    expected.isSymlink,
    "Stats.isSymbolicLink",
  );
  assertEquals(
    actual.isBlockDevice(),
    Deno.build.os === "windows" ? false : expected.isBlockDevice,
    "Stats.isBlockDevice",
  );
  assertEquals(
    actual.isFIFO(),
    Deno.build.os === "windows" ? false : expected.isFifo,
    "Stats.isFIFO",
  );
  assertEquals(
    actual.isCharacterDevice(),
    Deno.build.os === "windows" ? false : expected.isCharDevice,
    "Stats.isCharacterDevice",
  );
  assertEquals(
    actual.isSocket(),
    Deno.build.os === "windows" ? false : expected.isSocket,
    "Stats.isSocket",
  );
}

function toBigInt(num?: number | null) {
  if (num === undefined || num === null) return null;
  return BigInt(num);
}

export function assertStatsBigInt(
  actual: BigIntStats,
  expected: Deno.FileInfo,
) {
  [...bigintFields, ...dateFields].forEach(function (k) {
    assert(k in actual, `${k} should be in BigIntStats`);
    assertNotStrictEquals(
      actual[k as keyof BigIntStats],
      undefined,
      `${k} should not be undefined`,
    );
    assertNotStrictEquals(
      actual[k as keyof BigIntStats],
      null,
      `${k} should not be null`,
    );
  });

  bigintFields.forEach((k) => {
    assertStrictEquals(
      typeof actual[k as keyof BigIntStats],
      "bigint",
      `${k} should be a bigint`,
    );
  });

  dateFields.forEach((k) => {
    assert(
      actual[k as keyof BigIntStats] instanceof Date,
      `${k} should be a Date`,
    );
  });

  // Some properties from Deno.FileInfo may be null,
  // while node:fs BigIntStats always has bigint / Date properties.
  // So we only check properties that are not null in Deno.FileInfo.
  assertEquals(actual.dev, toBigInt(expected.dev), "BigIntStats.dev");
  if (expected.gid) {
    assertEquals(actual.gid, toBigInt(expected.gid), "BigIntStats.gid");
  }
  assertEquals(actual.size, toBigInt(expected.size), "BigIntStats.size");
  if (expected.blksize) {
    assertEquals(
      actual.blksize,
      toBigInt(expected.blksize),
      "BigIntStats.blksize",
    );
  }
  if (expected.blocks) {
    assertEquals(
      actual.blocks,
      toBigInt(expected.blocks),
      "BigIntStats.blocks",
    );
  }
  if (expected.ino) {
    assertEquals(actual.ino, toBigInt(expected.ino), "BigIntStats.ino");
  }
  if (expected.mode) {
    assertEquals(actual.mode, toBigInt(expected.mode), "BigIntStats.mode");
  }
  if (expected.nlink) {
    assertEquals(actual.nlink, toBigInt(expected.nlink), "BigIntStats.nlink");
  }
  if (expected.rdev) {
    assertEquals(actual.rdev, toBigInt(expected.rdev), "BigIntStats.rdev");
  }
  if (expected.uid) {
    assertEquals(actual.uid, toBigInt(expected.uid), "BigIntStats.uid");
  }
  for (const k of timeFields) {
    if (!expected[k]?.getTime()) continue;
    // BigIntStats' `*Ns` are exact; `*Ms` and the Date truncate them.
    const ns = expectedTimeNs(expected, k);
    assertEquals(actual[`${k}Ns` as const], ns, `BigIntStats.${k}Ns`);
    assertEquals(
      actual[`${k}Ms` as const],
      ns / 1000000n,
      `BigIntStats.${k}Ms`,
    );
    assertEquals(
      actual[k].getTime(),
      expected[k]!.getTime(),
      `BigIntStats.${k}`,
    );
  }
  assertEquals(
    actual.isBlockDevice(),
    Deno.build.os === "windows" ? false : expected.isBlockDevice,
    "BigIntStats.isBlockDevice",
  );
  assertEquals(
    actual.isFIFO(),
    Deno.build.os === "windows" ? false : expected.isFifo,
    "BigIntStats.isFIFO",
  );
  assertEquals(
    actual.isCharacterDevice(),
    Deno.build.os === "windows" ? false : expected.isCharDevice,
    "BigIntStats.isCharacterDevice",
  );
  assertEquals(
    actual.isSocket(),
    Deno.build.os === "windows" ? false : expected.isSocket,
    "BigIntStats.isSocket",
  );
}
