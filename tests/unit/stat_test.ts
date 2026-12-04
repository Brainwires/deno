// Copyright 2018-2026 the Deno authors. MIT license.

import {
  assert,
  assertEquals,
  assertRejects,
  assertThrows,
  pathToAbsoluteFileUrl,
} from "./test_util.ts";

Deno.test(
  { permissions: { read: true, write: true } },
  function statSyncSuccess() {
    const readmeInfo = Deno.statSync("README.md");
    assert(readmeInfo.isFile);
    assert(!readmeInfo.isSymlink);

    const modulesInfo = Deno.statSync("tests/testdata/symlink_to_subdir");
    assert(modulesInfo.isDirectory);
    assert(!modulesInfo.isSymlink);

    const testsInfo = Deno.statSync("tests");
    assert(testsInfo.isDirectory);
    assert(!testsInfo.isSymlink);

    const tempFile = Deno.makeTempFileSync();
    const tempInfo = Deno.statSync(tempFile);
    const now = Date.now();
    assert(tempInfo.atime !== null && now - tempInfo.atime.valueOf() < 60_000);
    assert(tempInfo.mtime !== null && now - tempInfo.mtime.valueOf() < 60_000);
    assert(tempInfo.ctime !== null && now - tempInfo.ctime.valueOf() < 60_000);
    const mode = tempInfo.mode! & 0o777;
    if (Deno.build.os === "windows") {
      assertEquals(mode, 0o666);
    } else {
      assertEquals(mode, 0o600);
    }

    const readmeInfoByUrl = Deno.statSync(pathToAbsoluteFileUrl("README.md"));
    assert(readmeInfoByUrl.isFile);
    assert(!readmeInfoByUrl.isSymlink);

    const modulesInfoByUrl = Deno.statSync(
      pathToAbsoluteFileUrl("tests/testdata/symlink_to_subdir"),
    );
    assert(modulesInfoByUrl.isDirectory);
    assert(!modulesInfoByUrl.isSymlink);

    const testsInfoByUrl = Deno.statSync(pathToAbsoluteFileUrl("tests"));
    assert(testsInfoByUrl.isDirectory);
    assert(!testsInfoByUrl.isSymlink);

    const tempFileForUrl = Deno.makeTempFileSync();
    const tempInfoByUrl = Deno.statSync(
      new URL(
        `file://${Deno.build.os === "windows" ? "/" : ""}${tempFileForUrl}`,
      ),
    );
    assert(tempInfoByUrl.atime !== null);
    assert(tempInfoByUrl.mtime !== null);
    assert(tempInfoByUrl.ctime !== null);

    Deno.removeSync(tempFile, { recursive: true });
    Deno.removeSync(tempFileForUrl, { recursive: true });
  },
);

Deno.test({ permissions: { read: false } }, function statSyncPerm() {
  assertThrows(() => {
    Deno.statSync("README.md");
  }, Deno.errors.NotCapable);
});

Deno.test({ permissions: { read: true } }, function statSyncNotFound() {
  assertThrows(
    () => {
      Deno.statSync("bad_file_name");
    },
    Deno.errors.NotFound,
    `stat 'bad_file_name'`,
  );
});

Deno.test({ permissions: { read: true } }, function lstatSyncSuccess() {
  const packageInfo = Deno.lstatSync("README.md");
  assert(packageInfo.isFile);
  assert(!packageInfo.isSymlink);

  const packageInfoByUrl = Deno.lstatSync(pathToAbsoluteFileUrl("README.md"));
  assert(packageInfoByUrl.isFile);
  assert(!packageInfoByUrl.isSymlink);

  const modulesInfo = Deno.lstatSync("tests/testdata/symlink_to_subdir");
  assert(!modulesInfo.isDirectory);
  assert(modulesInfo.isSymlink);

  const modulesInfoByUrl = Deno.lstatSync(
    pathToAbsoluteFileUrl("tests/testdata/symlink_to_subdir"),
  );
  assert(!modulesInfoByUrl.isDirectory);
  assert(modulesInfoByUrl.isSymlink);

  const coreInfo = Deno.lstatSync("cli");
  assert(coreInfo.isDirectory);
  assert(!coreInfo.isSymlink);

  const coreInfoByUrl = Deno.lstatSync(pathToAbsoluteFileUrl("cli"));
  assert(coreInfoByUrl.isDirectory);
  assert(!coreInfoByUrl.isSymlink);
});

Deno.test({ permissions: { read: false } }, function lstatSyncPerm() {
  assertThrows(() => {
    Deno.lstatSync("assets/hello.txt");
  }, Deno.errors.NotCapable);
});

Deno.test({ permissions: { read: true } }, function lstatSyncNotFound() {
  assertThrows(
    () => {
      Deno.lstatSync("bad_file_name");
    },
    Deno.errors.NotFound,
    `stat 'bad_file_name'`,
  );
});

Deno.test(
  { permissions: { read: true, write: true } },
  async function statSuccess() {
    const readmeInfo = await Deno.stat("README.md");
    assert(readmeInfo.isFile);
    assert(!readmeInfo.isSymlink);

    const readmeInfoByUrl = await Deno.stat(
      pathToAbsoluteFileUrl("README.md"),
    );
    assert(readmeInfoByUrl.isFile);
    assert(!readmeInfoByUrl.isSymlink);

    const modulesInfo = await Deno.stat("tests/testdata/symlink_to_subdir");
    assert(modulesInfo.isDirectory);
    assert(!modulesInfo.isSymlink);

    const modulesInfoByUrl = await Deno.stat(
      pathToAbsoluteFileUrl("tests/testdata/symlink_to_subdir"),
    );
    assert(modulesInfoByUrl.isDirectory);
    assert(!modulesInfoByUrl.isSymlink);

    const testsInfo = await Deno.stat("tests");
    assert(testsInfo.isDirectory);
    assert(!testsInfo.isSymlink);

    const testsInfoByUrl = await Deno.stat(pathToAbsoluteFileUrl("tests"));
    assert(testsInfoByUrl.isDirectory);
    assert(!testsInfoByUrl.isSymlink);

    const tempFile = await Deno.makeTempFile();
    const tempInfo = await Deno.stat(tempFile);
    assert(tempInfo.atime !== null);
    assert(tempInfo.mtime !== null);
    assert(tempInfo.ctime !== null);

    const tempFileForUrl = await Deno.makeTempFile();
    const tempInfoByUrl = await Deno.stat(
      new URL(
        `file://${Deno.build.os === "windows" ? "/" : ""}${tempFileForUrl}`,
      ),
    );
    assert(tempInfoByUrl.atime !== null);
    assert(tempInfoByUrl.mtime !== null);
    assert(tempInfoByUrl.ctime !== null);
    Deno.removeSync(tempFile, { recursive: true });
    Deno.removeSync(tempFileForUrl, { recursive: true });
  },
);

Deno.test({ permissions: { read: false } }, async function statPerm() {
  await assertRejects(async () => {
    await Deno.stat("README.md");
  }, Deno.errors.NotCapable);
});

Deno.test({ permissions: { read: true } }, async function statNotFound() {
  await assertRejects(
    async () => {
      await Deno.stat("bad_file_name");
    },
    Deno.errors.NotFound,
    `stat 'bad_file_name'`,
  );
});

Deno.test({ permissions: { read: true } }, async function lstatSuccess() {
  const readmeInfo = await Deno.lstat("README.md");
  assert(readmeInfo.isFile);
  assert(!readmeInfo.isSymlink);

  const readmeInfoByUrl = await Deno.lstat(pathToAbsoluteFileUrl("README.md"));
  assert(readmeInfoByUrl.isFile);
  assert(!readmeInfoByUrl.isSymlink);

  const modulesInfo = await Deno.lstat("tests/testdata/symlink_to_subdir");
  assert(!modulesInfo.isDirectory);
  assert(modulesInfo.isSymlink);

  const modulesInfoByUrl = await Deno.lstat(
    pathToAbsoluteFileUrl("tests/testdata/symlink_to_subdir"),
  );
  assert(!modulesInfoByUrl.isDirectory);
  assert(modulesInfoByUrl.isSymlink);

  const coreInfo = await Deno.lstat("cli");
  assert(coreInfo.isDirectory);
  assert(!coreInfo.isSymlink);

  const coreInfoByUrl = await Deno.lstat(pathToAbsoluteFileUrl("cli"));
  assert(coreInfoByUrl.isDirectory);
  assert(!coreInfoByUrl.isSymlink);
});

Deno.test({ permissions: { read: false } }, async function lstatPerm() {
  await assertRejects(async () => {
    await Deno.lstat("README.md");
  }, Deno.errors.NotCapable);
});

Deno.test({ permissions: { read: true } }, async function lstatNotFound() {
  await assertRejects(
    async () => {
      await Deno.lstat("bad_file_name");
    },
    Deno.errors.NotFound,
    `stat 'bad_file_name'`,
  );
});

Deno.test(
  {
    ignore: Deno.build.os !== "windows",
    permissions: { read: true, write: true },
  },
  function statNoUnixFields() {
    const enc = new TextEncoder();
    const data = enc.encode("Hello");
    const tempDir = Deno.makeTempDirSync();
    const filename = tempDir + "/test.txt";
    Deno.writeFileSync(filename, data, { mode: 0o666 });
    const s = Deno.statSync(filename);
    assert(s.dev !== 0);
    assert(s.ino !== null);
    assert(s.nlink !== null);
    assert(s.uid === null);
    assert(s.gid === null);
    assert(s.rdev === null);
    assert(s.blksize === null);
    assert(s.blocks !== null);
    assert(s.isBlockDevice === null);
    assert(s.isCharDevice === null);
    assert(s.isFifo === null);
    assert(s.isSocket === null);
  },
);

Deno.test(
  {
    ignore: Deno.build.os === "windows",
    permissions: { read: true, write: true },
  },
  function statUnixFields() {
    const enc = new TextEncoder();
    const data = enc.encode("Hello");
    const tempDir = Deno.makeTempDirSync();
    const filename = tempDir + "/test.txt";
    const filename2 = tempDir + "/test2.txt";
    Deno.writeFileSync(filename, data, { mode: 0o666 });
    // Create a link
    Deno.linkSync(filename, filename2);
    const s = Deno.statSync(filename);
    assert(s.dev !== null);
    assert(s.ino !== null);
    assertEquals(s.mode! & 0o666, 0o666);
    assertEquals(s.nlink, 2);
    assert(s.uid !== null);
    assert(s.gid !== null);
    assert(s.rdev !== null);
    assert(s.blksize !== null);
    assert(s.blocks !== null);
    assert(!s.isBlockDevice);
    assert(!s.isCharDevice);
    assert(!s.isFifo);
    assert(!s.isSocket);
  },
);

Deno.test(
  { permissions: { read: false, write: true } },
  async function fsFileStatFailPermissions() {
    const testDir = Deno.makeTempDirSync();
    const filename = testDir + "/file.txt";
    using file = await Deno.open(filename, {
      read: false,
      write: true,
      create: true,
    });

    await assertRejects(
      () => file.stat(),
      Deno.errors.NotCapable,
      "Requires read access to",
    );
    assertThrows(
      () => file.statSync(),
      Deno.errors.NotCapable,
      "Requires read access to",
    );
  },
);

// denext: the stat times keep sub-millisecond precision in `*Ns`
// (denoland/deno#36983's read side). `2 ** -7` s keeps every float
// conversion exact, and the 812500 ns past its millisecond are a multiple of
// NTFS's 100 ns.
const SUB_MS_ATIME = 1_600_000_000.5078125;
const SUB_MS_MTIME = 1_700_000_000.0078125;
const SUB_MS_ATIME_NS = 1_600_000_000_507_812_500n;
const SUB_MS_MTIME_NS = 1_700_000_000_007_812_500n;

/** Whether the file system under `dir` keeps times finer than a millisecond:
 * one of a few new files' kernel-set times has a part past its millisecond.
 * (FAT keeps 10 ms or 2 s, HFS+ whole seconds.) The integration test
 * `run::stat_submillisecond_precision` checks the same times against the
 * file's own metadata, which this probe can't. */
function keepsSubMillisecondTimes(dir: string): boolean {
  for (let i = 0; i < 5; i++) {
    const probe = Deno.makeTempFileSync({ dir });
    const info = Deno.statSync(probe);
    Deno.removeSync(probe);
    for (const ns of [info.mtimeNs, info.atimeNs, info.ctimeNs]) {
      if (ns != null && ns % 1_000_000n !== 0n) return true;
    }
  }
  return false;
}

Deno.test(
  { permissions: { read: true, write: true } },
  async function statTimesKeepSubMillisecondPrecision() {
    const dir = Deno.makeTempDirSync();
    try {
      const path = `${dir}/file.txt`;
      Deno.writeTextFileSync(path, "");
      Deno.utimeSync(path, SUB_MS_ATIME, SUB_MS_MTIME);
      using file = Deno.openSync(path);
      using root = Deno.openRootSync(dir);
      const infos: [string, Deno.FileInfo][] = [
        ["Deno.statSync", Deno.statSync(path)],
        ["Deno.stat", await Deno.stat(path)],
        ["Deno.lstatSync", Deno.lstatSync(path)],
        ["Deno.lstat", await Deno.lstat(path)],
        ["FsFile.statSync", file.statSync()],
        ["FsFile.stat", await file.stat()],
        ["Root.statSync", root.statSync("file.txt")],
        ["Root.lstat", await root.lstat("file.txt")],
      ];
      const exact = keepsSubMillisecondTimes(dir);
      for (const [api, info] of infos) {
        assertEquals(typeof info.mtimeNs, "bigint", api);
        assertEquals(typeof info.atimeNs, "bigint", api);
        if (exact) {
          assertEquals(info.mtimeNs, SUB_MS_MTIME_NS, `${api} mtimeNs`);
          assertEquals(info.atimeNs, SUB_MS_ATIME_NS, `${api} atimeNs`);
          // The Dates keep the whole milliseconds.
          assertEquals(info.mtime!.getTime(), 1_700_000_000_007, api);
          assertEquals(info.atime!.getTime(), 1_600_000_000_507, api);
        } else {
          // A coarser file system rounds down, by less than its 2 s at most.
          for (
            const [ns, want] of [
              [info.mtimeNs!, SUB_MS_MTIME_NS],
              [info.atimeNs!, SUB_MS_ATIME_NS],
            ]
          ) {
            assert(ns <= want && want - ns < 2_000_000_000n, `${api}: ${ns}`);
          }
        }
      }
    } finally {
      Deno.removeSync(dir, { recursive: true });
    }
  },
);

Deno.test(
  { permissions: { read: true, write: true } },
  function statTimesBeforeTheEpochKeepSubMillisecondPrecision() {
    const dir = Deno.makeTempDirSync();
    try {
      const path = `${dir}/file.txt`;
      Deno.writeTextFileSync(path, "");
      if (!keepsSubMillisecondTimes(dir)) return;
      // -1.5078125 s: the part past the millisecond takes its sign, and the
      // Date truncates toward zero as before.
      Deno.utimeSync(path, -1.5078125, -1.5078125);
      const info = Deno.statSync(path);
      assertEquals(info.mtimeNs, -1_507_812_500n);
      assertEquals(info.mtime!.getTime(), -1507);
      assertEquals((Deno.lstatSync(path)).atimeNs, -1_507_812_500n);
    } finally {
      Deno.removeSync(dir, { recursive: true });
    }
  },
);

Deno.test(
  { permissions: { read: true, write: true } },
  async function statTimesNsMatchTheirDates() {
    // Every `*Ns` is null exactly where its Date is, and truncates to it.
    const path = Deno.makeTempFileSync();
    try {
      for (const info of [Deno.statSync(path), await Deno.stat(path)]) {
        for (
          const k of ["mtime", "atime", "birthtime", "ctime"] as const
        ) {
          const date = info[k];
          const ns = info[`${k}Ns` as const];
          if (date === null) {
            assertEquals(ns, null, k);
          } else {
            assertEquals(ns! / 1_000_000n, BigInt(date.getTime()), k);
          }
        }
      }
    } finally {
      Deno.removeSync(path);
    }
  },
);
