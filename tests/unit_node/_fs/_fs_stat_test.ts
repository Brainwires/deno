// Copyright 2018-2026 the Deno authors. MIT license.
import {
  assertCallbackErrorUncaught,
  assertStats,
  assertStatsBigInt,
} from "../_test_utils.ts";
import {
  BigIntStats,
  closeSync,
  fstat,
  fstatSync,
  lstatSync,
  openSync,
  promises,
  stat,
  Stats,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { assert, assertEquals, fail } from "@std/assert";

Deno.test({
  name: "ASYNC: get a file Stats",
  async fn() {
    const file = Deno.makeTempFileSync();
    await new Promise<Stats>((resolve, reject) => {
      stat(file, (err, stat) => {
        if (err) reject(err);
        resolve(stat);
      });
    })
      .then((stat) => assertStats(stat, Deno.statSync(file)), () => fail())
      .finally(() => Deno.removeSync(file));
  },
});

Deno.test({
  name: "SYNC: get a file Stats",
  fn() {
    const file = Deno.makeTempFileSync();
    assertStats(statSync(file), Deno.statSync(file));
  },
});

Deno.test({
  name: "ASYNC: get a file BigInt Stats",
  async fn() {
    const file = Deno.makeTempFileSync();
    await new Promise<BigIntStats>((resolve, reject) => {
      stat(file, { bigint: true }, (err, stat) => {
        if (err) reject(err);
        resolve(stat);
      });
    })
      .then(
        (stat) => assertStatsBigInt(stat, Deno.statSync(file)),
        () => fail(),
      )
      .finally(() => Deno.removeSync(file));
  },
});

Deno.test({
  name: "SYNC: get a file BigInt Stats",
  fn() {
    const file = Deno.makeTempFileSync();
    assertStatsBigInt(statSync(file, { bigint: true }), Deno.statSync(file));
  },
});

Deno.test("[std/node/fs] stat callback isn't called twice if error is thrown", async () => {
  const tempFile = await Deno.makeTempFile();
  const importUrl = new URL("node:fs", import.meta.url);
  await assertCallbackErrorUncaught({
    prelude: `import { stat } from ${JSON.stringify(importUrl)}`,
    invocation: `stat(${JSON.stringify(tempFile)}, `,
    async cleanup() {
      await Deno.remove(tempFile);
    },
  });
});

Deno.test({
  name: "[std/node/fs] stat default methods",
  fn() {
    // stats ctor is private
    // deno-lint-ignore no-explicit-any
    const stats = new (Stats as any)();
    assertEquals(stats.isFile(), false);
    assertEquals(stats.isDirectory(), false);
    assertEquals(stats.isBlockDevice(), false);
    assertEquals(stats.isCharacterDevice(), false);
    assertEquals(stats.isSymbolicLink(), false);
    assertEquals(stats.isFIFO(), false);
    assertEquals(stats.isSocket(), false);
  },
});

Deno.test({
  name: "[node/fs] stat invalid path error",
  async fn() {
    try {
      await new Promise<Stats>((resolve, reject) => {
        stat(
          // deno-lint-ignore no-explicit-any
          undefined as any,
          (err, stats) => err ? reject(err) : resolve(stats),
        );
      });
      fail();
    } catch (err) {
      assert(err instanceof TypeError);
      // deno-lint-ignore no-explicit-any
      assertEquals((err as any).code, "ERR_INVALID_ARG_TYPE");
    }
  },
});

Deno.test({
  name: "[node/fs] statSync invalid path error",
  fn() {
    try {
      // deno-lint-ignore no-explicit-any
      statSync(undefined as any);
      fail();
    } catch (err) {
      assert(err instanceof TypeError);
      // deno-lint-ignore no-explicit-any
      assertEquals((err as any).code, "ERR_INVALID_ARG_TYPE");
    }
  },
});

// denext: Stats keep the file system's sub-millisecond times, as Node's do
// (denoland/deno#36983's read side). `2 ** -7` s keeps every float conversion
// exact, and the 812500 ns past its millisecond are a multiple of NTFS's
// 100 ns.
Deno.test({
  name: "[node/fs] stat times keep sub-millisecond precision",
  async fn() {
    const dir = Deno.makeTempDirSync();
    try {
      const path = `${dir}/file.txt`;
      writeFileSync(path, "");
      utimesSync(path, 1_600_000_000.5078125, 1_700_000_000.0078125);
      // Whether the file system keeps times finer than a millisecond (FAT and
      // HFS+ don't): one of a few new files' kernel-set times has a part past
      // its millisecond. The integration test
      // `run::stat_submillisecond_precision` checks against the file's own
      // metadata, which this probe can't.
      let exact = false;
      for (let i = 0; i < 5 && !exact; i++) {
        const probe = `${dir}/probe${i}`;
        writeFileSync(probe, "");
        const { mtimeNs, ctimeNs } = statSync(probe, { bigint: true });
        exact = mtimeNs % 1_000_000n !== 0n || ctimeNs % 1_000_000n !== 0n;
      }

      const fd = openSync(path, "r");
      try {
        const bigints: [string, BigIntStats][] = [
          ["statSync", statSync(path, { bigint: true })],
          ["lstatSync", lstatSync(path, { bigint: true })],
          ["fstatSync", fstatSync(fd, { bigint: true })],
          ["promises.stat", await promises.stat(path, { bigint: true })],
          [
            "stat",
            await new Promise<BigIntStats>((resolve, reject) =>
              stat(
                path,
                { bigint: true },
                (err, s) => err ? reject(err) : resolve(s),
              )
            ),
          ],
          [
            "fstat",
            await new Promise<BigIntStats>((resolve, reject) =>
              fstat(
                fd,
                { bigint: true },
                (err, s) => err ? reject(err) : resolve(s),
              )
            ),
          ],
        ];
        const numbers: [string, Stats][] = [
          ["statSync", statSync(path)],
          ["lstatSync", lstatSync(path)],
          ["fstatSync", fstatSync(fd)],
          ["promises.stat", await promises.stat(path)],
        ];
        if (!exact) {
          for (const [api, s] of bigints) {
            const want = 1_700_000_000_007_812_500n;
            assert(
              s.mtimeNs <= want && want - s.mtimeNs < 2_000_000_000n,
              `${api}: ${s.mtimeNs}`,
            );
          }
          return;
        }
        for (const [api, s] of bigints) {
          assertEquals(s.mtimeNs, 1_700_000_000_007_812_500n, `${api} mtimeNs`);
          assertEquals(s.atimeNs, 1_600_000_000_507_812_500n, `${api} atimeNs`);
          assertEquals(s.mtimeMs, 1_700_000_000_007n, `${api} mtimeMs`);
          assertEquals(s.mtime.getTime(), 1_700_000_000_007, `${api} mtime`);
        }
        for (const [api, s] of numbers) {
          // Node: `sec * 1e3 + nsec / 1e6`, and the Date rounds it.
          assertEquals(s.mtimeMs, 1_700_000_000_007.8125, `${api} mtimeMs`);
          assertEquals(s.atimeMs, 1_600_000_000_507.8125, `${api} atimeMs`);
          assertEquals(s.mtime.getTime(), 1_700_000_000_008, `${api} mtime`);
          assertEquals(s.atime.getTime(), 1_600_000_000_508, `${api} atime`);
        }
      } finally {
        closeSync(fd);
      }
    } finally {
      Deno.removeSync(dir, { recursive: true });
    }
  },
});
