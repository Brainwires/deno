// Copyright 2018-2026 the Deno authors. MIT license.
import {
  assert,
  assertEquals,
  assertRejects,
  assertThrows,
  fail,
} from "@std/assert";
import { existsSync, lstatSync, rm, rmSync, symlinkSync } from "node:fs";
import { rm as rmPromise } from "node:fs/promises";
import { join } from "@std/path";

Deno.test({
  name: "ASYNC: removing empty folder",
  async fn() {
    const dir = Deno.makeTempDirSync();
    await new Promise<void>((resolve, reject) => {
      rm(dir, { recursive: true }, (err) => {
        if (err) reject(err);
        resolve();
      });
    })
      .then(() => assertEquals(existsSync(dir), false), () => fail())
      .finally(() => {
        if (existsSync(dir)) Deno.removeSync(dir);
      });
  },
});

Deno.test({
  name: "ASYNC: removing non-empty folder",
  async fn() {
    const dir = Deno.makeTempDirSync();
    using _file1 = Deno.createSync(join(dir, "file1.txt"));
    using _file2 = Deno.createSync(join(dir, "file2.txt"));
    Deno.mkdirSync(join(dir, "some_dir"));
    using _file = Deno.createSync(join(dir, "some_dir", "file.txt"));
    await new Promise<void>((resolve, reject) => {
      rm(dir, { recursive: true }, (err) => {
        if (err) reject(err);
        resolve();
      });
    })
      .then(() => assertEquals(existsSync(dir), false), () => fail())
      .finally(() => {
        if (existsSync(dir)) Deno.removeSync(dir, { recursive: true });
      });
  },
  ignore: Deno.build.os === "windows",
});

Deno.test({
  name: "ASYNC: removing a file",
  async fn() {
    const file = Deno.makeTempFileSync();
    await new Promise<void>((resolve, reject) => {
      rm(file, (err) => {
        if (err) reject(err);
        resolve();
      });
    });

    assertEquals(existsSync(file), false);
  },
});

Deno.test({
  name: "ASYNC: remove should fail if target does not exist",
  async fn() {
    const removePromise = new Promise<void>((resolve, reject) => {
      rm("/path/to/noexist.text", (err) => {
        if (err) reject(err);
        resolve();
      });
    });
    await assertRejects(() => removePromise, Error);
  },
});

Deno.test({
  name:
    "ASYNC: remove should not fail if target does not exist and force option is true",
  async fn() {
    await new Promise<void>((resolve, reject) => {
      rm("/path/to/noexist.text", { force: true }, (err) => {
        if (err) reject(err);
        resolve();
      });
    });
  },
});

Deno.test({
  name: "SYNC: removing empty folder",
  fn() {
    const dir = Deno.makeTempDirSync();
    rmSync(dir, { recursive: true });
    assertEquals(existsSync(dir), false);
  },
});

Deno.test({
  name: "SYNC: removing non-empty folder",
  fn() {
    const dir = Deno.makeTempDirSync();
    using _file1 = Deno.createSync(join(dir, "file1.txt"));
    using _file2 = Deno.createSync(join(dir, "file2.txt"));
    Deno.mkdirSync(join(dir, "some_dir"));
    using _file = Deno.createSync(join(dir, "some_dir", "file.txt"));
    rmSync(dir, { recursive: true });
    assertEquals(existsSync(dir), false);
  },
  ignore: Deno.build.os === "windows",
});

Deno.test({
  name: "SYNC: removing a file",
  fn() {
    const file = Deno.makeTempFileSync();

    rmSync(file);

    assertEquals(existsSync(file), false);
  },
});

Deno.test({
  name: "SYNC: remove should fail if target does not exist",
  fn() {
    assertThrows(() => rmSync("/path/to/noexist.text"), Error);
  },
});

Deno.test({
  name:
    "SYNC: remove should not fail if target does not exist and force option is true",
  fn() {
    rmSync("/path/to/noexist.text", { force: true });
  },
});

Deno.test({
  name: "SYNC: remove symlinks",
  fn() {
    const baseDir = Deno.makeTempDirSync();
    const dir = `${baseDir}/foo`;
    const link = `${baseDir}/bar`;
    Deno.mkdirSync(dir);
    symlinkSync(dir, link);

    rmSync(link);

    assertEquals(lstatSync(link, { throwIfNoEntry: false }), undefined);
    assert(lstatSync(dir, { throwIfNoEntry: false }));
  },
});

Deno.test({
  name: "ASYNC: remove symlinks",
  async fn() {
    const baseDir = await Deno.makeTempDir();
    const dir = `${baseDir}/foo`;
    const link = `${baseDir}/bar`;
    Deno.mkdirSync(dir);
    symlinkSync(dir, link);

    await rmPromise(link);

    assertEquals(lstatSync(link, { throwIfNoEntry: false }), undefined);
    assert(lstatSync(dir, { throwIfNoEntry: false }));
  },
});

// Node removes read-only files (Windows refuses to delete one unless the
// filesystem takes POSIX deletes; rm clears the attribute and tries again).
Deno.test("SYNC: removing a folder that holds a read-only file", () => {
  const dir = Deno.makeTempDirSync();
  const file = join(dir, "read_only_file");
  Deno.writeTextFileSync(file, "x");
  Deno.chmodSync(file, 0o444);
  rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  assertEquals(existsSync(dir), false);
});

Deno.test("ASYNC: removing a folder that holds a read-only file", async () => {
  const dir = Deno.makeTempDirSync();
  const file = join(dir, "read_only_file");
  Deno.writeTextFileSync(file, "x");
  Deno.chmodSync(file, 0o444);
  await rmPromise(dir, { recursive: true, force: true, maxRetries: 3 });
  assertEquals(existsSync(dir), false);
});

// Only the errors Node retries wait out `retryDelay`; ENOENT fails at once.
Deno.test("SYNC: maxRetries doesn't delay an error that isn't retried", () => {
  const missing = join(Deno.makeTempDirSync(), "missing");
  const start = performance.now();
  assertThrows(
    () => rmSync(missing, { maxRetries: 3, retryDelay: 1000 }),
    Error,
    "ENOENT",
  );
  assert(performance.now() - start < 900);
});

Deno.test("ASYNC: maxRetries doesn't delay an error that isn't retried", async () => {
  const missing = join(Deno.makeTempDirSync(), "missing");
  const start = performance.now();
  await assertRejects(
    () => rmPromise(missing, { maxRetries: 3, retryDelay: 1000 }),
    Error,
    "ENOENT",
  );
  assert(performance.now() - start < 900);
});
