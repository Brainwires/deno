// Copyright 2026 the Denext authors. MIT license.
import { assertEquals, assertRejects, assertThrows } from "./test_util.ts";
import * as path from "@std/path";
import { toFileUrl } from "@std/path/to-file-url";

const IS_WINDOWS = Deno.build.os === "windows";
const PATH_SEP = IS_WINDOWS ? ";" : ":";

function assertPathEquals(
  actual: string | undefined,
  expected: string | undefined,
) {
  if (IS_WINDOWS && actual !== undefined && expected !== undefined) {
    assertEquals(actual.toLowerCase(), expected.toLowerCase());
  } else {
    assertEquals(actual, expected);
  }
}

function makeExecutable(filePath: string) {
  if (IS_WINDOWS) {
    Deno.writeTextFileSync(filePath, "@echo off\r\necho ok\r\n");
  } else {
    Deno.writeTextFileSync(filePath, "#!/bin/sh\necho ok\n");
    Deno.chmodSync(filePath, 0o755);
  }
}

Deno.test(
  { permissions: { read: true, write: true, env: true } },
  async function whichFindsExecutableInPath() {
    const tmp = Deno.makeTempDirSync({ prefix: "deno_which_test_" });
    const dirA = path.join(tmp, "a");
    const dirB = path.join(tmp, "b");
    Deno.mkdirSync(dirA);
    Deno.mkdirSync(dirB);

    const cmdName = IS_WINDOWS ? "mytool.cmd" : "mytool";
    const lookupName = "mytool";
    const binA = path.join(dirA, cmdName);
    const binB = path.join(dirB, cmdName);
    makeExecutable(binA);
    makeExecutable(binB);

    try {
      const customPath = `${dirA}${PATH_SEP}${dirB}`;
      assertPathEquals(
        await Deno.which(lookupName, { path: customPath }),
        binA,
      );
      assertPathEquals(
        Deno.whichSync(lookupName, { path: customPath }),
        binA,
      );

      // Reversing order resolves the first matching entry.
      const reversedPath = `${dirB}${PATH_SEP}${dirA}`;
      assertPathEquals(
        await Deno.which(lookupName, { path: reversedPath }),
        binB,
      );
      assertPathEquals(
        Deno.whichSync(lookupName, { path: reversedPath }),
        binB,
      );

      // Also works via the PATH environment variable.
      const prevPath = Deno.env.get("PATH");
      try {
        Deno.env.set("PATH", customPath);
        assertPathEquals(await Deno.which(lookupName), binA);
        assertPathEquals(Deno.whichSync(lookupName), binA);
      } finally {
        if (prevPath !== undefined) {
          Deno.env.set("PATH", prevPath);
        } else {
          Deno.env.delete("PATH");
        }
      }
    } finally {
      Deno.removeSync(tmp, { recursive: true });
    }
  },
);

Deno.test(
  { permissions: { read: true, write: true } },
  async function whichSkipsDirectoriesAndNonExecutables() {
    const tmp = Deno.makeTempDirSync({ prefix: "deno_which_skip_" });
    const dirA = path.join(tmp, "a");
    const dirB = path.join(tmp, "b");
    const dirC = path.join(tmp, "c");
    Deno.mkdirSync(dirA);
    Deno.mkdirSync(dirB);
    Deno.mkdirSync(dirC);

    try {
      // Directory with the same name must not match.
      Deno.mkdirSync(path.join(dirA, IS_WINDOWS ? "tool.exe" : "tool"));

      if (IS_WINDOWS) {
        // Extensionless file must not match on Windows when PATHEXT is set.
        Deno.writeTextFileSync(path.join(dirB, "tool"), "not executable");
        const realBin = path.join(dirC, "tool.cmd");
        makeExecutable(realBin);
        const searchPath = `${dirA}${PATH_SEP}${dirB}${PATH_SEP}${dirC}`;
        assertPathEquals(
          await Deno.which("tool", { path: searchPath, pathExt: ".EXE;.CMD" }),
          realBin,
        );
        assertPathEquals(
          Deno.whichSync("tool", { path: searchPath, pathExt: ".EXE;.CMD" }),
          realBin,
        );
      } else {
        // Non-executable regular file (0o644) must be skipped on Unix.
        const nonExec = path.join(dirB, "tool");
        Deno.writeTextFileSync(nonExec, "#!/bin/sh\n");
        Deno.chmodSync(nonExec, 0o644);

        const realBin = path.join(dirC, "tool");
        makeExecutable(realBin);

        const searchPath = `${dirA}${PATH_SEP}${dirB}${PATH_SEP}${dirC}`;
        assertEquals(await Deno.which("tool", { path: searchPath }), realBin);
        assertEquals(Deno.whichSync("tool", { path: searchPath }), realBin);

        // If only the non-executable file exists, returns undefined.
        assertEquals(await Deno.which("tool", { path: dirB }), undefined);
        assertEquals(Deno.whichSync("tool", { path: dirB }), undefined);
      }
    } finally {
      Deno.removeSync(tmp, { recursive: true });
    }
  },
);

Deno.test(
  { permissions: { read: true, write: true } },
  async function whichHandlesAbsoluteRelativeAndCwd() {
    const tmp = Deno.makeTempDirSync({ prefix: "deno_which_rel_" });
    const binDir = path.join(tmp, "bin");
    Deno.mkdirSync(binDir);
    const exeName = IS_WINDOWS ? "hello.cmd" : "hello";
    const exePath = path.join(binDir, exeName);
    makeExecutable(exePath);

    try {
      const pathExt = IS_WINDOWS ? ".EXE;.CMD" : undefined;

      // Absolute path with separator (does not need env permission).
      assertPathEquals(await Deno.which(exePath, { pathExt }), exePath);
      assertPathEquals(Deno.whichSync(exePath, { pathExt }), exePath);

      // Relative path with separator resolved against options.cwd (string).
      const rel = IS_WINDOWS ? `.\\bin\\hello` : `./bin/hello`;
      assertPathEquals(
        await Deno.which(rel, { cwd: tmp, pathExt }),
        exePath,
      );
      assertPathEquals(
        Deno.whichSync(rel, { cwd: tmp, pathExt }),
        exePath,
      );

      // Relative path resolved against options.cwd as a file URL.
      assertPathEquals(
        await Deno.which(rel, { cwd: toFileUrl(tmp), pathExt }),
        exePath,
      );
      assertPathEquals(
        Deno.whichSync(rel, { cwd: toFileUrl(tmp), pathExt }),
        exePath,
      );

      // Relative PATH entry resolved against options.cwd.
      assertPathEquals(
        await Deno.which("hello", { path: "bin", cwd: tmp, pathExt }),
        exePath,
      );
      assertPathEquals(
        Deno.whichSync("hello", { path: "bin", cwd: tmp, pathExt }),
        exePath,
      );
    } finally {
      Deno.removeSync(tmp, { recursive: true });
    }
  },
);

Deno.test(
  {
    ignore: IS_WINDOWS,
    permissions: { read: true, write: true },
  },
  async function whichFollowsSymlinksAndSkipsBrokenSymlinks() {
    const tmp = Deno.makeTempDirSync({ prefix: "deno_which_sym_" });
    const dirA = path.join(tmp, "a");
    const dirB = path.join(tmp, "b");
    Deno.mkdirSync(dirA);
    Deno.mkdirSync(dirB);

    try {
      const target = path.join(tmp, "real_bin");
      makeExecutable(target);

      // Broken symlink in dirA, valid symlink in dirB.
      Deno.symlinkSync(
        path.join(tmp, "does_not_exist"),
        path.join(dirA, "sym"),
      );
      const validLink = path.join(dirB, "sym");
      Deno.symlinkSync(target, validLink);

      const searchPath = `${dirA}:${dirB}`;
      assertEquals(await Deno.which("sym", { path: searchPath }), validLink);
      assertEquals(Deno.whichSync("sym", { path: searchPath }), validLink);
    } finally {
      Deno.removeSync(tmp, { recursive: true });
    }
  },
);

Deno.test(
  { permissions: { read: true, env: true } },
  async function whichNotFoundAndEmptyCommand() {
    assertEquals(await Deno.which(""), undefined);
    assertEquals(Deno.whichSync(""), undefined);

    const missing = "denext_definitely_missing_binary_9f3a1c";
    assertEquals(await Deno.which(missing), undefined);
    assertEquals(Deno.whichSync(missing), undefined);
    assertEquals(await Deno.which(missing, { path: "" }), undefined);
    assertEquals(Deno.whichSync(missing, { path: "" }), undefined);
  },
);

Deno.test(
  { permissions: { read: false, env: false } },
  async function whichRejectsInvalidInputsAndNulBytes() {
    await assertRejects(
      () => Deno.which("sh\0"),
      TypeError,
    );
    assertThrows(
      () => Deno.whichSync("sh\0"),
      TypeError,
    );
    await assertRejects(
      () => Deno.which("sh", { path: "/usr/bin\0" }),
      TypeError,
    );
    assertThrows(
      () => Deno.whichSync("sh", { path: "/usr/bin\0" }),
      TypeError,
    );
    await assertRejects(
      () => Deno.which("sh", { cwd: "/tmp\0" }),
      TypeError,
    );
    assertThrows(
      () => Deno.whichSync("sh", { cwd: "/tmp\0" }),
      TypeError,
    );
    await assertRejects(
      () => Deno.which("sh", { pathExt: ".EXE\0" }),
      TypeError,
    );
    assertThrows(
      () => Deno.whichSync("sh", { pathExt: ".EXE\0" }),
      TypeError,
    );

    // Non-string command / invalid options types throw TypeError.
    await assertRejects(
      // @ts-expect-error testing runtime type validation
      () => Deno.which(123),
      TypeError,
    );
    assertThrows(
      // @ts-expect-error testing runtime type validation
      () => Deno.whichSync(123),
      TypeError,
    );
    await assertRejects(
      // @ts-expect-error testing runtime type validation
      () => Deno.which("sh", null),
      TypeError,
    );
    assertThrows(
      // @ts-expect-error testing runtime type validation
      () => Deno.whichSync("sh", null),
      TypeError,
    );
  },
);

Deno.test(
  { permissions: { env: false, read: true } },
  async function whichRequiresEnvPermissionForPath() {
    await assertRejects(
      () => Deno.which("sh"),
      Deno.errors.NotCapable,
    );
    assertThrows(
      () => Deno.whichSync("sh"),
      Deno.errors.NotCapable,
    );

    // Custom options.path (and pathExt on Windows) works without env permission.
    const resAsync = await Deno.which(
      "denext_missing_cmd",
      { path: ".", pathExt: ".EXE" },
    );
    assertEquals(resAsync, undefined);
    const resSync = Deno.whichSync(
      "denext_missing_cmd",
      { path: ".", pathExt: ".EXE" },
    );
    assertEquals(resSync, undefined);
  },
);

Deno.test(
  { permissions: { env: true, read: false } },
  async function whichRequiresReadPermission() {
    await assertRejects(
      () => Deno.which("sh", { path: "/usr/bin", pathExt: ".EXE" }),
      Deno.errors.NotCapable,
    );
    assertThrows(
      () => Deno.whichSync("sh", { path: "/usr/bin", pathExt: ".EXE" }),
      Deno.errors.NotCapable,
    );
    await assertRejects(
      () => Deno.which(Deno.execPath()),
      Deno.errors.NotCapable,
    );
    assertThrows(
      () => Deno.whichSync(Deno.execPath()),
      Deno.errors.NotCapable,
    );
  },
);
