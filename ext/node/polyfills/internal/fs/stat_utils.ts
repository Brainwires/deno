// Copyright 2018-2026 the Deno authors. MIT license.

import { core, primordials } from "ext:core/mod.js";
import { BigIntStats, Stats } from "ext:deno_node/internal/fs/utils.mjs";
const { isWindows } = core.loadExtScript("ext:deno_node/_util/os.ts");

const {
  BigInt,
  Date,
  DatePrototypeGetTime,
  Number,
  ObjectDefineProperties,
} = primordials;

export type statOptions = {
  bigint: boolean;
  throwIfNoEntry?: boolean;
};

export type statCallbackBigInt = (
  err: Error | null,
  stat?: BigIntStats,
) => void;

export type statCallback = (err: Error | null, stat?: Stats) => void;

// denext: a stat time in nanoseconds since the Unix epoch. `Deno.FileInfo`'s
// `*Ns` fields keep the file system's full precision; an object without them
// (made by hand) falls back to its `Date`'s whole milliseconds.
function timeNs(date: Date | null, ns: bigint | null | undefined): bigint {
  if (typeof ns === "bigint") return ns;
  return BigInt(DatePrototypeGetTime(date ?? new Date(0))) * 1000000n;
}

// Milliseconds with their fraction, as Node's `Stats` holds them
// (`sec * 1e3 + nsec / 1e6`): split before converting, so the fraction keeps
// its digits however large the time is.
function msFromNs(ns: bigint): number {
  const ms = ns / 1000000n;
  return Number(ms) + Number(ns - ms * 1000000n) / 1e6;
}

export function convertFileInfoToStats(origin: Deno.FileInfo): Stats {
  const stats = new Stats(
    origin.dev,
    origin.mode || 0,
    origin.nlink || 0,
    isWindows ? 0 : origin.uid,
    isWindows ? 0 : origin.gid,
    isWindows ? 0 : origin.rdev,
    isWindows ? 4096 : origin.blksize,
    origin.ino || 0,
    origin.size,
    origin.blocks || 0,
    msFromNs(timeNs(origin.atime, origin.atimeNs)),
    msFromNs(timeNs(origin.mtime, origin.mtimeNs)),
    msFromNs(timeNs(origin.ctime, origin.ctimeNs)),
    msFromNs(timeNs(origin.birthtime, origin.birthtimeNs)),
  );

  return defineStatExtraProps(stats, origin);
}

function toBigInt(number?: number | null): bigint {
  if (number === null || number === undefined) return 0n;
  return BigInt(number);
}

export function convertFileInfoToBigIntStats(
  origin: Deno.FileInfo,
): BigIntStats {
  const bigIntStats = new BigIntStats(
    toBigInt(origin.dev),
    toBigInt(origin.mode),
    toBigInt(origin.nlink),
    toBigInt(origin.uid),
    toBigInt(origin.gid),
    toBigInt(origin.rdev),
    isWindows ? 4096n : toBigInt(origin.blksize),
    toBigInt(origin.ino),
    toBigInt(origin.size),
    toBigInt(origin.blocks),
    timeNs(origin.atime, origin.atimeNs),
    timeNs(origin.mtime, origin.mtimeNs),
    timeNs(origin.ctime, origin.ctimeNs),
    timeNs(origin.birthtime, origin.birthtimeNs),
  );

  return defineStatExtraProps(bigIntStats, origin);
}

const defineStatExtraProps = <T extends Stats | BigIntStats>(
  stats: T,
  origin: Deno.FileInfo,
): T => {
  ObjectDefineProperties(stats, {
    isDirectory: {
      __proto__: null,
      value: () => origin.isDirectory,
      writable: true,
      configurable: true,
    },
    isFile: {
      __proto__: null,
      value: () => origin.isFile,
      writable: true,
      configurable: true,
    },
    isSymbolicLink: {
      __proto__: null,
      value: () => origin.isSymlink,
      writable: true,
      configurable: true,
    },
    isBlockDevice: {
      __proto__: null,
      value: () => isWindows ? false : origin.isBlockDevice,
      writable: true,
      configurable: true,
    },
    isFIFO: {
      __proto__: null,
      value: () => isWindows ? false : origin.isFifo,
      writable: true,
      configurable: true,
    },
    isCharacterDevice: {
      __proto__: null,
      value: () => isWindows ? false : origin.isCharDevice,
      writable: true,
      configurable: true,
    },
    isSocket: {
      __proto__: null,
      value: () => isWindows ? false : origin.isSocket,
      writable: true,
      configurable: true,
    },
  });
  return stats;
};

export function CFISBIS(fileInfo: Deno.FileInfo, bigInt: false): Stats;
export function CFISBIS(fileInfo: Deno.FileInfo, bigInt: true): BigIntStats;
export function CFISBIS(
  fileInfo: Deno.FileInfo,
  bigInt: boolean,
): Stats | BigIntStats {
  if (bigInt) return convertFileInfoToBigIntStats(fileInfo);
  return convertFileInfoToStats(fileInfo);
}
