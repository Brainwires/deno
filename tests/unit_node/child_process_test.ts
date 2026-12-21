// Copyright 2018-2026 the Deno authors. MIT license.

import CP from "node:child_process";
import net from "node:net";
import { Buffer } from "node:buffer";
import { createRequire } from "node:module";
import { once } from "node:events";
import * as fs from "node:fs";
import {
  assert,
  assertEquals,
  assertNotStrictEquals,
  assertStrictEquals,
  assertStringIncludes,
  assertThrows,
} from "@std/assert";
import * as path from "@std/path";
import { clearTimeout, setTimeout } from "node:timers";

const { spawn, spawnSync, execFile, execFileSync, ChildProcess } = CP;

function withTimeout<T>(
  timeoutInMS = 10_000,
): ReturnType<typeof Promise.withResolvers<T>> {
  const deferred = Promise.withResolvers<T>();
  const timer = setTimeout(() => {
    deferred.reject("Timeout");
  }, timeoutInMS);
  deferred.promise.then(() => {
    clearTimeout(timer);
  });
  return deferred;
}

// TODO(uki00a): Once Node.js's `parallel/test-child-process-spawn-error.js` works, this test case should be removed.
Deno.test("[node/child_process spawn] The 'error' event is emitted when no binary is found", async () => {
  const deferred = withTimeout<void>();
  const childProcess = spawn("no-such-cmd");
  childProcess.on("error", (_err: Error) => {
    // TODO(@bartlomieju) Assert an error message.
    deferred.resolve();
  });
  await deferred.promise;
});

Deno.test("[node/child_process spawn] The 'exit' event is emitted with an exit code after the child process ends", async () => {
  const deferred = withTimeout<void>();
  const childProcess = spawn(Deno.execPath(), ["--help"], {
    env: { NO_COLOR: "true" },
  });
  try {
    let exitCode = null;
    childProcess.on("exit", (code: number) => {
      deferred.resolve();
      exitCode = code;
    });
    await deferred.promise;
    assertStrictEquals(exitCode, 0);
    assertStrictEquals(childProcess.exitCode, exitCode);
  } finally {
    childProcess.kill();
    childProcess.stdout?.destroy();
    childProcess.stderr?.destroy();
  }
});

Deno.test("[node/child_process disconnect] the method exists", async () => {
  const deferred = withTimeout<void>();
  const childProcess = spawn(Deno.execPath(), ["--help"], {
    env: { NO_COLOR: "true" },
    stdio: ["pipe", "pipe", "pipe", "ipc"],
  });
  try {
    childProcess.disconnect();
    childProcess.on("exit", () => {
      deferred.resolve();
    });
    await deferred.promise;
  } finally {
    childProcess.kill();
    childProcess.stdout?.destroy();
    childProcess.stderr?.destroy();
  }
});

Deno.test({
  name: "[node/child_process spawn] Verify that stdin and stdout work",
  fn: async () => {
    const deferred = withTimeout<void>();
    const childProcess = spawn(Deno.execPath(), ["fmt", "-"], {
      env: { NO_COLOR: "true" },
      stdio: ["pipe", "pipe"],
    });
    try {
      assert(childProcess.stdin, "stdin should be defined");
      assert(childProcess.stdout, "stdout should be defined");
      let data = "";
      childProcess.stdout.on("data", (chunk) => {
        data += chunk;
      });
      childProcess.stdin.write("  console.log('hello')", "utf-8");
      childProcess.stdin.end();
      childProcess.on("close", () => {
        deferred.resolve();
      });
      await deferred.promise;
      assertStrictEquals(data, `console.log("hello");\n`);
    } finally {
      childProcess.kill();
    }
  },
});

Deno.test({
  name: "[node/child_process spawn] stdin and stdout with binary data",
  fn: async () => {
    const deferred = withTimeout<void>();
    const p = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "./testdata/binary_stdio.js",
    );
    const childProcess = spawn(Deno.execPath(), ["run", p], {
      env: { NO_COLOR: "true" },
      stdio: ["pipe", "pipe"],
    });
    try {
      assert(childProcess.stdin, "stdin should be defined");
      assert(childProcess.stdout, "stdout should be defined");
      let data: Buffer;
      childProcess.stdout.on("data", (chunk) => {
        data = chunk;
      });
      const buffer = new Uint8Array([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
      childProcess.stdin.write(buffer);
      childProcess.stdin.end();
      childProcess.on("close", () => {
        deferred.resolve();
      });
      await deferred.promise;
      assertEquals(new Uint8Array(data!), buffer);
    } finally {
      childProcess.kill();
    }
  },
});

async function spawnAndGetEnvValue(
  inputValue: string | number | boolean,
): Promise<string> {
  const deferred = withTimeout<string>();
  const env = spawn(
    `"${Deno.execPath()}" eval -p "Deno.env.toObject().BAZ"`,
    {
      env: { BAZ: String(inputValue), NO_COLOR: "true" },
      shell: true,
    },
  );
  try {
    let envOutput = "";

    assert(env.stdout);
    env.on("error", (err: Error) => deferred.reject(err));
    env.stdout.on("data", (data) => {
      envOutput += data;
    });
    env.on("close", () => {
      deferred.resolve(envOutput.trim());
    });
    return await deferred.promise;
  } finally {
    env.kill();
  }
}

Deno.test({
  ignore: Deno.build.os === "windows",
  name:
    "[node/child_process spawn] Verify that environment values can be numbers",
  async fn() {
    const envOutputValue = await spawnAndGetEnvValue(42);
    assertStrictEquals(envOutputValue, "42");
  },
});

Deno.test({
  ignore: Deno.build.os === "windows",
  name:
    "[node/child_process spawn] Verify that environment values can be booleans",
  async fn() {
    const envOutputValue = await spawnAndGetEnvValue(false);
    assertStrictEquals(envOutputValue, "false");
  },
});

/* Start of ported part */
// Copyright Joyent and Node contributors. All rights reserved. MIT license.
// Ported from Node 15.5.1

// TODO(uki00a): Remove this case once Node's `parallel/test-child-process-spawn-event.js` works.
Deno.test("[child_process spawn] 'spawn' event", async () => {
  const timeout = withTimeout<void>();
  const subprocess = spawn(Deno.execPath(), ["eval", "console.log('ok')"]);

  let didSpawn = false;
  subprocess.on("spawn", function () {
    didSpawn = true;
  });

  function mustNotBeCalled() {
    timeout.reject(new Error("function should not have been called"));
  }

  const promises = [] as Promise<void>[];
  function mustBeCalledAfterSpawn() {
    const deferred = Promise.withResolvers<void>();
    promises.push(deferred.promise);
    return () => {
      if (didSpawn) {
        deferred.resolve();
      } else {
        deferred.reject(
          new Error("function should be called after the 'spawn' event"),
        );
      }
    };
  }

  subprocess.on("error", mustNotBeCalled);
  subprocess.stdout!.on("data", mustBeCalledAfterSpawn());
  subprocess.stdout!.on("end", mustBeCalledAfterSpawn());
  subprocess.stdout!.on("close", mustBeCalledAfterSpawn());
  subprocess.stderr!.on("data", mustNotBeCalled);
  subprocess.stderr!.on("end", mustBeCalledAfterSpawn());
  subprocess.stderr!.on("close", mustBeCalledAfterSpawn());
  subprocess.on("exit", mustBeCalledAfterSpawn());
  subprocess.on("close", mustBeCalledAfterSpawn());

  try {
    await Promise.race([Promise.all(promises), timeout.promise]);
    timeout.resolve();
  } finally {
    subprocess.kill();
  }
});

// TODO(uki00a): Remove this case once Node's `parallel/test-child-process-spawn-shell.js` works.
Deno.test("[child_process spawn] Verify that a shell is executed", async () => {
  const deferred = withTimeout<void>();
  const doesNotExist = spawn("does-not-exist", { shell: true });
  try {
    assertNotStrictEquals(doesNotExist.spawnfile, "does-not-exist");
    doesNotExist.on("error", () => {
      deferred.reject("The 'error' event must not be emitted.");
    });
    doesNotExist.on("exit", (code: number, signal: null) => {
      assertStrictEquals(signal, null);

      if (Deno.build.os === "windows") {
        assertStrictEquals(code, 1); // Exit code of cmd.exe
      } else {
        assertStrictEquals(code, 127); // Exit code of /bin/sh });
      }

      deferred.resolve();
    });
    await deferred.promise;
  } finally {
    doesNotExist.kill();
    doesNotExist.stdout?.destroy();
    doesNotExist.stderr?.destroy();
  }
});

// TODO(uki00a): Remove this case once Node's `parallel/test-child-process-spawn-shell.js` works.
Deno.test({
  ignore: Deno.build.os === "windows",
  name: "[node/child_process spawn] Verify that passing arguments works",
  async fn() {
    const deferred = withTimeout<void>();
    const echo = spawn("echo", ["foo"], {
      shell: true,
    });
    let echoOutput = "";

    try {
      assertStrictEquals(
        echo.spawnargs[echo.spawnargs.length - 1].replace(/"/g, ""),
        "echo foo",
      );
      assert(echo.stdout);
      echo.stdout.on("data", (data) => {
        echoOutput += data;
      });
      echo.on("close", () => {
        assertStrictEquals(echoOutput.trim(), "foo");
        deferred.resolve();
      });
      await deferred.promise;
    } finally {
      echo.kill();
    }
  },
});

// TODO(uki00a): Remove this case once Node's `parallel/test-child-process-spawn-shell.js` works.
Deno.test({
  ignore: Deno.build.os === "windows",
  name: "[node/child_process spawn] Verity that shell features can be used",
  async fn() {
    const deferred = withTimeout<void>();
    const cmd = "echo bar | cat";
    const command = spawn(cmd, {
      shell: true,
    });
    try {
      let commandOutput = "";

      assert(command.stdout);
      command.stdout.on("data", (data) => {
        commandOutput += data;
      });

      command.on("close", () => {
        assertStrictEquals(commandOutput.trim(), "bar");
        deferred.resolve();
      });

      await deferred.promise;
    } finally {
      command.kill();
    }
  },
});

// TODO(uki00a): Remove this case once Node's `parallel/test-child-process-spawn-shell.js` works.
Deno.test({
  ignore: Deno.build.os === "windows",
  name:
    "[node/child_process spawn] Verity that environment is properly inherited",
  async fn() {
    const deferred = withTimeout<void>();
    const env = spawn(
      `"${Deno.execPath()}" eval -p "Deno.env.toObject().BAZ"`,
      {
        env: { BAZ: "buzz", NO_COLOR: "true" },
        shell: true,
      },
    );
    try {
      let envOutput = "";

      assert(env.stdout);
      env.on("error", (err: Error) => deferred.reject(err));
      env.stdout.on("data", (data) => {
        envOutput += data;
      });
      env.on("close", () => {
        assertStrictEquals(envOutput.trim(), "buzz");
        deferred.resolve();
      });
      await deferred.promise;
    } finally {
      env.kill();
    }
  },
});
/* End of ported part */

Deno.test({
  name: "[node/child_process execFile] Get stdout as a string",
  async fn() {
    let child: unknown;
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "./testdata/exec_file_text_output.js",
    );
    const promise = new Promise<string | null>((resolve, reject) => {
      child = execFile(Deno.execPath(), ["run", script], (err, stdout) => {
        if (err) reject(err);
        else if (stdout) resolve(stdout as string);
        else resolve(null);
      });
    });
    try {
      const stdout = await promise;
      assertEquals(stdout, "Hello World!\n");
    } finally {
      if (child instanceof ChildProcess) {
        child.kill();
      }
    }
  },
});

Deno.test({
  name: "[node/child_process execFile] Get stdout as a buffer",
  async fn() {
    let child: unknown;
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "./testdata/exec_file_text_output.js",
    );
    const promise = new Promise<Buffer | null>((resolve, reject) => {
      child = execFile(
        Deno.execPath(),
        ["run", script],
        { encoding: "buffer" },
        (err, stdout) => {
          if (err) reject(err);
          else if (stdout) resolve(stdout as Buffer);
          else resolve(null);
        },
      );
    });
    try {
      const stdout = await promise;
      assert(Buffer.isBuffer(stdout));
      assertEquals(stdout.toString("utf8"), "Hello World!\n");
    } finally {
      if (child instanceof ChildProcess) {
        child.kill();
      }
    }
  },
});

Deno.test({
  name: "[node/child_process execFile] Get stderr",
  async fn() {
    let child: unknown;
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "./testdata/exec_file_text_error.js",
    );
    const promise = new Promise<
      { err: Error | null; stderr?: string | Buffer }
    >((resolve) => {
      child = execFile(Deno.execPath(), ["run", script], (err, _, stderr) => {
        resolve({ err, stderr });
      });
    });
    try {
      const { err, stderr } = await promise;
      if (child instanceof ChildProcess) {
        assertEquals(child.exitCode, 1);
        assertEquals(stderr, "yikes!\n");
      } else {
        throw err;
      }
    } finally {
      if (child instanceof ChildProcess) {
        child.kill();
      }
    }
  },
});

Deno.test({
  name: "[node/child_process execFile] Exceed given maxBuffer limit",
  async fn() {
    let child: unknown;
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "./testdata/exec_file_text_error.js",
    );
    const promise = new Promise<
      { err: Error | null; stderr?: string | Buffer }
    >((resolve) => {
      child = execFile(Deno.execPath(), ["run", script], {
        encoding: "buffer",
        maxBuffer: 3,
      }, (err, _, stderr) => {
        resolve({ err, stderr });
      });
    });
    try {
      const { err, stderr } = await promise;
      if (child instanceof ChildProcess) {
        assert(err);
        assertEquals(
          // deno-lint-ignore no-explicit-any
          (err as any).code,
          "ERR_CHILD_PROCESS_STDIO_MAXBUFFER",
        );
        assertEquals(err.message, "stderr maxBuffer length exceeded");
        assertEquals((stderr as Buffer).toString("utf8"), "yik");
      } else {
        throw err;
      }
    } finally {
      if (child instanceof ChildProcess) {
        child.kill();
      }
    }
  },
});

Deno.test({
  ignore: true,
  name: "[node/child_process] ChildProcess.unref()",
  async fn() {
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_unref.js",
    );
    const childProcess = spawn(Deno.execPath(), [
      "run",
      "-A",
      script,
    ]);
    const deferred = Promise.withResolvers<void>();
    childProcess.on("exit", () => deferred.resolve());
    await deferred.promise;
  },
});

Deno.test({
  ignore: true,
  name: "[node/child_process] child_process.fork",
  async fn() {
    const testdataDir = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
    );
    const script = path.join(
      testdataDir,
      "node_modules",
      "foo",
      "index.js",
    );
    const p = Promise.withResolvers<void>();
    const cp = CP.fork(script, [], { cwd: testdataDir, stdio: "pipe" });
    let output = "";
    cp.on("close", () => p.resolve());
    cp.stdout?.on("data", (data) => {
      output += data;
    });
    await p.promise;
    assertEquals(output, "foo\ntrue\ntrue\ntrue\n");
  },
});

Deno.test({
  name: "[node/child_process] child_process.fork with URL",
  async fn() {
    const testdataDir = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
    );
    const script = path.join(
      testdataDir,
      "node_modules",
      "foo",
      "index.js",
    );
    const scriptUrl = path.toFileUrl(script);
    const p = Promise.withResolvers<void>();
    const cp = CP.fork(scriptUrl, [], { cwd: testdataDir, stdio: "pipe" });
    let output = "";
    cp.on("close", () => p.resolve());
    cp.stdout?.on("data", (data) => {
      output += data;
    });
    await p.promise;
    assertEquals(output, "foo\ntrue\ntrue\ntrue\n");
  },
});

Deno.test("[node/child_process execFileSync] 'inherit' stdout and stderr", () => {
  execFileSync(Deno.execPath(), ["--help"], { stdio: "inherit" });
});

Deno.test(
  "[node/child_process spawn] supports windowsVerbatimArguments option",
  { ignore: Deno.build.os !== "windows" },
  async () => {
    const cmdFinished = Promise.withResolvers<void>();
    let output = "";
    const cp = spawn("cmd", ["/d", "/s", "/c", '"deno ^"--version^""'], {
      stdio: "pipe",
      windowsVerbatimArguments: true,
    });
    cp.on("close", () => cmdFinished.resolve());
    cp.stdout?.on("data", (data) => {
      output += data;
    });
    await cmdFinished.promise;
    assertStringIncludes(output, "deno");
    assertStringIncludes(output, "v8");
    assertStringIncludes(output, "typescript");
  },
);

// denext (DENEXT.md item 648): an unset `windowsHide` stays unset on its way
// to the spawn op, so the op picks the default for the host as it does for
// `Deno.Command` (a console-less parent starts console programs without a
// window); a value the caller set is passed on as a boolean.
Deno.test(
  "[node/child_process spawn] leaves windowsHide unset unless it is given",
  async () => {
    const seen: unknown[] = [];
    const proto = ChildProcess.prototype as unknown as {
      spawn(options: { windowsHide?: unknown }): void;
    };
    const original = proto.spawn;
    proto.spawn = function (options) {
      seen.push(options.windowsHide);
      return original.call(this, options);
    };
    const run = (child: ReturnType<typeof spawn>) =>
      new Promise<void>((resolve, reject) => {
        child.on("error", reject);
        child.on("close", () => resolve());
      });
    const args = ["eval", ""];
    try {
      await run(spawn(Deno.execPath(), args));
      await run(spawn(Deno.execPath(), args, { windowsHide: undefined }));
      await run(spawn(Deno.execPath(), args, { windowsHide: true }));
      await run(spawn(Deno.execPath(), args, { windowsHide: false }));
      await run(execFile(Deno.execPath(), args));
      await run(execFile(Deno.execPath(), args, { windowsHide: true }));
      await run(execFile(Deno.execPath(), args, { windowsHide: false }));
    } finally {
      proto.spawn = original;
    }
    assertEquals(seen, [
      undefined,
      undefined,
      true,
      false,
      undefined,
      true,
      false,
    ]);
  },
);

// A parent without a console (a `detached` one, as a packaged Deno Desktop app
// has none) starts a console program without a window through
// `node:child_process` too when the caller leaves `windowsHide` unset: the
// async path (`spawn`) and the sync one (`execFileSync`), even with a stdio
// stream inherited.
Deno.test(
  "[node/child_process] a console-less parent hides console windows by default",
  { ignore: Deno.build.os !== "windows" },
  async () => {
    const report = `
const k32 = Deno.dlopen("kernel32.dll", {
  GetConsoleWindow: { parameters: [], result: "pointer" },
});
console.log(k32.symbols.GetConsoleWindow() === null ? "no-window" : "window");
`;
    const parent = `
import cp from "node:child_process";
const k32 = Deno.dlopen("kernel32.dll", {
  GetConsoleCP: { parameters: [], result: "u32" },
});
const args = ["eval", "--allow-ffi", ${JSON.stringify(report)}];
// An inherited stdin: windowsHide: true would still give the child a
// (hidden) console here; the unset default gives it none.
const stdio = ["inherit", "pipe", "pipe"];
const sync = cp.execFileSync(Deno.execPath(), args, { stdio })
  .toString().trim();
const async = await new Promise((resolve, reject) => {
  const child = cp.spawn(Deno.execPath(), args, { stdio });
  let out = "";
  child.stdout.on("data", (chunk) => out += chunk);
  child.on("error", reject);
  child.on("close", () => resolve(out.trim()));
});
console.log(
  k32.symbols.GetConsoleCP() === 0 ? "no-console" : "console",
  sync,
  async,
);
`;
    const child = new Deno.Command(Deno.execPath(), {
      args: [
        "eval",
        "--allow-ffi",
        "--allow-run",
        "--allow-read",
        "--allow-env",
        parent,
      ],
      stdout: "piped",
      stderr: "piped",
      detached: true,
    }).spawn();
    const { success, stdout, stderr } = await child.output();
    assert(success, new TextDecoder().decode(stderr));
    assertEquals(
      new TextDecoder().decode(stdout).trim(),
      "no-console no-window no-window",
    );
  },
);

Deno.test(
  "[node/child_process spawn] supports stdio array option",
  async () => {
    const cmdFinished = Promise.withResolvers<void>();
    let output = "";
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_stdio.js",
    );
    const cp = spawn(Deno.execPath(), ["run", "-A", script]);
    cp.stdout?.on("data", (data) => {
      output += data;
    });
    cp.on("close", () => cmdFinished.resolve());
    await cmdFinished.promise;

    assertStringIncludes(output, "foo");
    assertStringIncludes(output, "close");
  },
);

Deno.test(
  "[node/child_process spawn] supports stdio [0, 1, 2] option",
  async () => {
    const cmdFinished = Promise.withResolvers<void>();
    let output = "";
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_stdio_012.js",
    );
    const cp = spawn(Deno.execPath(), ["run", "-A", script]);
    cp.stdout?.on("data", (data) => {
      output += data;
    });
    cp.on("close", () => cmdFinished.resolve());
    await cmdFinished.promise;

    assertStringIncludes(output, "foo");
    assertStringIncludes(output, "close");
  },
);

Deno.test({
  name: "[node/child_process spawn] supports Deno child fd 3 pipe",
  ignore: Deno.build.os === "windows",
  async fn() {
    const cmdFinished = Promise.withResolvers<void>();
    let output = "";
    let stderr = "";
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_extra_stdio_fd3.js",
    );
    const cp = spawn(Deno.execPath(), ["run", "-A", script], {
      stdio: ["ignore", "ignore", "pipe", "pipe"],
    });
    const extra = cp.stdio[3];
    if (!extra) {
      throw new Error("missing fd 3 pipe");
    }
    extra.on("data", (data) => {
      output += data;
    });
    cp.stderr?.on("data", (data) => {
      stderr += data;
    });
    cp.on("close", (code) => {
      assertEquals(code, 0, stderr);
      assertEquals(stderr, "");
      assertEquals(output, "hello from fd 3");
      cmdFinished.resolve();
    });
    await cmdFinished.promise;
  },
});

// A descriptor a parent that is not Deno passes on fd 3 (a pipe, or a file it
// opened) is reachable through node:fs's fd APIs, as in Node. node:fs used to
// know only the fds a Deno parent announced, so `fs.fstatSync(3)` threw EBADF
// and a server reading its start-up token from fd 3 came up without it. It
// needs the permission adopting the fd with `net.Socket({ fd })` needs:
// unscoped read and write for a pipe or a file.
Deno.test({
  name: "[node/child_process spawn] node:fs reads fd 3 from a non-Deno parent",
  ignore: Deno.build.os === "windows",
  async fn() {
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_inherited_fd3_fs.mjs",
    );
    const run = async (
      flags: string[],
      fd3: "pipe" | number,
    ) => {
      const cp = spawn("env", [
        "-u",
        "DENO_EXTRA_STDIO_FDS",
        Deno.execPath(),
        "run",
        ...flags,
        script,
      ], { stdio: ["ignore", "pipe", "pipe", fd3] });
      let stdout = "";
      let stderr = "";
      cp.stdout?.on("data", (d) => stdout += d);
      cp.stderr?.on("data", (d) => stderr += d);
      const extra = cp.stdio[3];
      if (extra) {
        // A refused child exits without reading: a reset is expected there.
        extra.on("error", () => {});
        // deno-lint-ignore no-explicit-any
        (extra as any).end("token-123\n");
      }
      const [code] = await once(cp, "close");
      assertEquals(code, 0, stderr);
      return stdout.trim().split("\n");
    };

    const flags = ["--allow-read", "--allow-write"];
    assertEquals(await run(flags, "pipe"), [
      "fstatSync: stream",
      "fstat: stream",
      "worker fstatSync: ok",
      "readSync: token-123",
      "fstatSync after close: EBADF",
    ]);

    const file = Deno.makeTempFileSync();
    Deno.writeTextFileSync(file, "token-from-file\n");
    const fd = fs.openSync(file, "r");
    try {
      assertEquals(await run(["-A"], fd), [
        "fstatSync: file",
        "fstat: file",
        "worker fstatSync: ok",
        "readSync: token-from-file",
        "fstatSync after close: EBADF",
      ]);
    } finally {
      fs.closeSync(fd);
      Deno.removeSync(file);
    }

    // Scoped read access does not cover a descriptor with no path.
    const [refused] = await run([`--allow-read=${script}`], "pipe");
    assertEquals(refused, "refused: ERR_ACCESS_DENIED");
  },
});

Deno.test({
  name:
    "[node/child_process spawn] concurrent spawns with extra pipe fds keep handles valid (#35994)",
  async fn() {
    // Playwright launches Firefox/WebKit with two extra pipe fds (3 and 4)
    // for its "pipe" browser-protocol transport. On Windows the child end of
    // each extra pipe used to be closed twice, which - under concurrent
    // spawns - raced with handle-value reuse and intermittently failed a
    // sibling spawn with "The handle is invalid. (os error 6)". Spawn a batch
    // concurrently to stress handle reuse and assert none of them fail.
    const isWindows = Deno.build.os === "windows";
    const command = isWindows ? "cmd.exe" : "/bin/sh";
    const args = isWindows ? ["/c", "exit 0"] : ["-c", "exit 0"];

    const spawnOne = () =>
      new Promise<void>((resolve, reject) => {
        const cp = spawn(command, args, {
          stdio: ["ignore", "pipe", "pipe", "pipe", "pipe"],
        });
        cp.on("error", reject);
        // Drain every piped stream so the child's exit is observed promptly
        // and no pipe keeps the process from closing.
        for (const stream of cp.stdio) {
          // deno-lint-ignore no-explicit-any
          const s = stream as any;
          if (s && typeof s.resume === "function") {
            s.resume();
          }
        }
        cp.on("close", (code) => {
          if (code !== 0) {
            reject(new Error(`child exited with code ${code}`));
          } else {
            resolve();
          }
        });
      });

    const BATCH = 24;
    await Promise.all(Array.from({ length: BATCH }, () => spawnOne()));
  },
});

Deno.test({
  name:
    "[node/child_process spawn] Deno child fd 3 stays claimable by net.Socket",
  ignore: Deno.build.os === "windows",
  async fn() {
    const cmdFinished = Promise.withResolvers<void>();
    let output = "";
    let stderr = "";
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_extra_stdio_fd3_socket.js",
    );
    const cp = spawn(Deno.execPath(), ["run", "-A", script], {
      stdio: ["ignore", "ignore", "pipe", "pipe"],
    });
    const extra = cp.stdio[3];
    if (!extra) {
      throw new Error("missing fd 3 pipe");
    }
    extra.on("data", (data) => {
      output += data;
    });
    cp.stderr?.on("data", (data) => {
      stderr += data;
    });
    cp.on("close", (code) => {
      assertEquals(code, 0, stderr);
      assertEquals(stderr, "");
      assertEquals(output, "hello from fd 3 and from fd 3 socket");
      cmdFinished.resolve();
    });
    await cmdFinished.promise;
  },
});

Deno.test({
  name:
    "[node/child_process spawn] Deno child adopts a TCP fd passed as extra stdio",
  ignore: Deno.build.os === "windows",
  async fn() {
    const cmdFinished = Promise.withResolvers<void>();
    const received = Promise.withResolvers<string>();
    const serverClosed = Promise.withResolvers<void>();
    let stderr = "";
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_extra_stdio_fd3_tcp.js",
    );
    const server = net.createServer((conn) => {
      let data = "";
      conn.on("data", (chunk) => {
        data += chunk;
      });
      conn.on("end", () => received.resolve(data));
    });
    server.listen(0, "127.0.0.1", () => {
      const address = server.address() as net.AddressInfo;
      const client = net.connect(address.port, "127.0.0.1", () => {
        client.pause();
        // Grab a raw duplicate of the connected TCP fd to pass through the
        // child's stdio slot 3. The dup is intentionally left open here; only
        // the child writes to the connection, and its shutdown() delivers the
        // FIN to the server regardless of this process's remaining handles.
        // deno-lint-ignore no-explicit-any
        const rawFd = (client as any)._handle.fdForIpc();
        assert(rawFd >= 0);
        const cp = spawn(Deno.execPath(), ["run", script], {
          stdio: ["ignore", "ignore", "pipe", rawFd],
        });
        cp.stderr?.on("data", (data) => {
          stderr += data;
        });
        cp.on("close", (code) => {
          client.destroy();
          server.close(() => serverClosed.resolve());
          assertEquals(code, 0, stderr);
          assertEquals(stderr, "");
          cmdFinished.resolve();
        });
      });
    });
    await cmdFinished.promise;
    assertEquals(await received.promise, "hello from fd 3 tcp");
    await serverClosed.promise;
  },
});

Deno.test({
  name:
    "[node/child_process spawn] Deno child adopts a listening TCP fd passed as extra stdio",
  ignore: Deno.build.os === "windows",
  async fn() {
    const cmdFinished = Promise.withResolvers<void>();
    const received = Promise.withResolvers<string>();
    let stderr = "";
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_extra_stdio_fd3_tcp_listen.js",
    );
    // Create a listening socket, then hand a raw dup of it to the child and
    // close our copy; the kernel keeps the socket listening through the dup
    // (which is intentionally left open in this process).
    const bootstrap = net.createServer();
    bootstrap.listen(0, "127.0.0.1", () => {
      const address = bootstrap.address() as net.AddressInfo;
      // deno-lint-ignore no-explicit-any
      const rawFd = (bootstrap as any)._handle.fdForIpc();
      assert(rawFd >= 0);
      bootstrap.close(() => {
        const cp = spawn(Deno.execPath(), ["run", script], {
          stdio: ["ignore", "ignore", "pipe", rawFd],
        });
        cp.stderr?.on("data", (data) => {
          stderr += data;
        });
        cp.on("close", (code) => {
          assertEquals(code, 0, stderr);
          assertEquals(stderr, "");
          cmdFinished.resolve();
        });
        // The kernel queues this connection on the still-listening socket
        // until the child adopts fd 3 and accepts it.
        const client = net.connect(address.port, "127.0.0.1");
        let data = "";
        client.on("data", (chunk) => {
          data += chunk;
        });
        client.on("end", () => received.resolve(data));
        client.on("error", (err) => received.reject(err));
      });
    });
    await cmdFinished.promise;
    assertEquals(await received.promise, "hello from fd 3 listener");
  },
});

Deno.test({
  name: "[node/child_process spawn] supports SIGIOT signal",
  ignore: Deno.build.os === "windows",
  async fn() {
    // Note: attempting to kill Deno with SIGABRT causes the process to zombify on certain OSX builds
    // eg: 22.5.0 Darwin Kernel Version 22.5.0: Mon Apr 24 20:53:19 PDT 2023; root:xnu-8796.121.2~5/RELEASE_ARM64_T6020 arm64
    // M2 Pro running Ventura 13.4

    // Spawn an infinite cat
    const cp = spawn("cat", ["-"]);
    const p = withTimeout<void>();
    const pStdout = withTimeout<void>();
    const pStderr = withTimeout<void>();
    cp.on("exit", () => p.resolve());
    cp.stdout.on("close", () => pStdout.resolve());
    cp.stderr.on("close", () => pStderr.resolve());
    cp.kill("SIGIOT");
    await p.promise;
    await pStdout.promise;
    await pStderr.promise;
    assert(cp.killed);
    // SIGIOT is an alias for SIGABRT on POSIX systems, so Node reports the
    // canonical signal name from the OS exit status.
    assertEquals(cp.signalCode, "SIGABRT");
  },
});

Deno.test({
  name:
    "[node/child_process spawn] AbortSignal aborts the child and emits AbortError",
  async fn() {
    const ac = new AbortController();
    const cp = spawn(
      Deno.execPath(),
      ["eval", "setInterval(() => {}, 1000)"],
      { signal: ac.signal },
    );
    const error = withTimeout<Error>();
    const exit = withTimeout<void>();
    cp.on("error", (err) => error.resolve(err));
    cp.on("exit", () => exit.resolve());
    cp.on("spawn", () => ac.abort());
    const err = await error.promise;
    assertEquals(err.name, "AbortError");
    await exit.promise;
  },
});

Deno.test({
  name:
    "[node/child_process] kill() on an exited process returns false and does not throw",
  async fn() {
    // Regression for https://github.com/denoland/deno/issues/28882 — killing
    // a process that has already exited must not surface a spurious error
    // (PermissionError on Windows / ESRCH on Unix), it should just return
    // false like Node.js does.
    const cp = spawn(Deno.execPath(), ["eval", "Deno.exit(0)"]);
    const exit = withTimeout<void>();
    cp.on("exit", () => exit.resolve());
    await exit.promise;
    assertEquals(cp.kill("SIGTERM"), false);
  },
});

Deno.test({
  name:
    "[node/child_process spawn] child inherits Deno.env when options.env is not provided",
  async fn() {
    const deferred = withTimeout<string>();
    Deno.env.set("BAR", "BAR");
    const env = spawn(
      `"${Deno.execPath()}" eval -p "Deno.env.toObject().BAR"`,
      {
        shell: true,
      },
    );
    try {
      let envOutput = "";

      assert(env.stdout);
      env.on("error", (err: Error) => deferred.reject(err));
      env.stdout.on("data", (data) => {
        envOutput += data;
      });
      env.on("close", () => {
        deferred.resolve(envOutput.trim());
      });
      await deferred.promise;
    } finally {
      env.kill();
      Deno.env.delete("BAR");
    }
    const value = await deferred.promise;
    assertEquals(value, "BAR");
  },
});

Deno.test({
  name:
    "[node/child_process spawn] child doesn't inherit Deno.env when options.env is provided",
  async fn() {
    const deferred = withTimeout<string>();
    Deno.env.set("BAZ", "BAZ");
    const env = spawn(
      `"${Deno.execPath()}" eval -p "Deno.env.toObject().BAZ"`,
      {
        env: {},
        shell: true,
      },
    );
    try {
      let envOutput = "";

      assert(env.stdout);
      env.on("error", (err: Error) => deferred.reject(err));
      env.stdout.on("data", (data) => {
        envOutput += data;
      });
      env.on("close", () => {
        deferred.resolve(envOutput.trim());
      });
      await deferred.promise;
    } finally {
      env.kill();
      Deno.env.delete("BAZ");
    }
    const value = await deferred.promise;
    assertEquals(value, "undefined");
  },
});

// Regression test for https://github.com/denoland/deno/issues/20373
Deno.test(async function undefinedValueInEnvVar() {
  const deferred = withTimeout<string>();
  const env = spawn(
    `"${Deno.execPath()}" eval -p "Deno.env.toObject().BAZ"`,
    {
      env: {
        BAZ: "BAZ",
        NO_COLOR: "true",
        UNDEFINED_ENV: undefined,
        // deno-lint-ignore no-explicit-any
        NULL_ENV: null as any,
      },
      shell: true,
    },
  );
  try {
    let envOutput = "";

    assert(env.stdout);
    env.on("error", (err: Error) => deferred.reject(err));
    env.stdout.on("data", (data) => {
      envOutput += data;
    });
    env.on("close", () => {
      deferred.resolve(envOutput.trim());
    });
    await deferred.promise;
  } finally {
    env.kill();
  }
  const value = await deferred.promise;
  assertEquals(value, "BAZ");
});

// Regression test for https://github.com/denoland/deno/issues/20373
Deno.test(function spawnSyncUndefinedValueInEnvVar() {
  const ret = spawnSync(
    `"${Deno.execPath()}" eval -p "Deno.env.toObject().BAZ"`,
    {
      env: {
        BAZ: "BAZ",
        NO_COLOR: "true",
        UNDEFINED_ENV: undefined,
        // deno-lint-ignore no-explicit-any
        NULL_ENV: null as any,
      },
      shell: true,
    },
  );

  assertEquals(ret.status, 0);
  assertEquals(ret.stdout.toString("utf-8").trim(), "BAZ");
});

Deno.test(function spawnSyncDoesNotInheritUnsetParentEnv() {
  const probeKey = "DENO_CHILD_PROCESS_TEST_PROBE";
  Deno.env.set(probeKey, "leaked");
  try {
    const ret = spawnSync(
      `"${Deno.execPath()}" eval -p "Deno.env.get('${probeKey}') ?? '<unset>'"`,
      {
        env: { NO_COLOR: "true" },
        shell: true,
      },
    );
    assertEquals(ret.status, 0);
    assertEquals(ret.stdout.toString("utf-8").trim(), "<unset>");
  } finally {
    Deno.env.delete(probeKey);
  }
});

Deno.test(function spawnSyncStdioUndefined() {
  const ret = spawnSync(
    `"${Deno.execPath()}" eval "console.log('hello');console.error('world')"`,
    {
      stdio: [undefined, undefined, undefined],
      shell: true,
    },
  );

  assertEquals(ret.status, 0);
  assertEquals(ret.stdout.toString("utf-8").trim(), "hello");
  assertEquals(ret.stderr.toString("utf-8").trim(), "world");
});

Deno.test(function spawnSyncProcessStdioUsesFileDescriptors() {
  const ret = spawnSync(Deno.execPath(), ["eval", ""], {
    stdio: [process.stdin, process.stdout, process.stderr],
  });

  assertEquals(ret.status, 0);
  assertEquals(ret.stdout, null);
  assertEquals(ret.stderr, null);
});

Deno.test(function spawnSyncExitNonZero() {
  const ret = spawnSync(
    `"${Deno.execPath()}" eval "Deno.exit(22)"`,
    { shell: true },
  );

  assertEquals(ret.status, 22);
});

// https://github.com/denoland/deno/issues/21630
Deno.test(async function forkIpcKillDoesNotHang() {
  const testdataDir = path.join(
    path.dirname(path.fromFileUrl(import.meta.url)),
    "testdata",
  );
  const script = path.join(
    testdataDir,
    "node_modules",
    "foo",
    "index.js",
  );
  const p = Promise.withResolvers<void>();
  const cp = CP.fork(script, [], {
    cwd: testdataDir,
    stdio: ["inherit", "inherit", "inherit", "ipc"],
  });
  cp.on("close", () => p.resolve());
  cp.kill();

  await p.promise;
});

Deno.test(async function stripForkEnableSourceMaps() {
  const testdataDir = path.join(
    path.dirname(path.fromFileUrl(import.meta.url)),
    "testdata",
  );
  const script = path.join(
    testdataDir,
    "node_modules",
    "foo",
    "check_argv.js",
  );
  const p = Promise.withResolvers<void>();
  const cp = CP.fork(script, [], {
    cwd: testdataDir,
    stdio: "pipe",
    execArgv: ["--enable-source-maps"],
  });
  let output = "";
  cp.on("close", () => p.resolve());
  cp.stdout?.on("data", (data) => {
    output += data;
    cp.kill();
  });
  await p.promise;
  assertEquals(output, "2\n");
});

Deno.test(async function execFileWithUndefinedTimeout() {
  const { promise, resolve, reject } = Promise.withResolvers<void>();
  CP.execFile(
    "git",
    ["--version"],
    { timeout: undefined, encoding: "utf8" },
    (err) => {
      if (err) {
        reject(err);
        return;
      }
      resolve();
    },
  );
  await promise;
});

Deno.test(async function spawnCommandNotFoundErrno() {
  const { promise, resolve } = Promise.withResolvers<void>();
  const cp = CP.spawn("no-such-command");
  cp.on("error", (err) => {
    const errno = Deno.build.os === "windows" ? -4058 : -2;
    // @ts-ignore: errno missing from typings
    assertEquals(err.errno, errno);
    resolve();
  });
  await promise;
});

// https://github.com/denoland/deno/issues/23045
Deno.test(function spawnCommandNullStdioArray() {
  const ret = spawnSync(
    `"${Deno.execPath()}" eval "console.log('hello');console.error('world')"`,
    {
      stdio: [null, null, null],
      shell: true,
    },
  );

  assertEquals(ret.status, 0);
});

Deno.test(
  function stdinInherit() {
    const script = `
      function timeoutPromise(promise, timeout) {
        return new Promise((resolve, reject) => {
          const timeoutId = setTimeout(() => {
            Deno.exit(69);
          }, timeout);
          promise.then((value) => {
            clearTimeout(timeoutId);
            resolve(value);
          }, (reason) => {
            clearTimeout(timeoutId);
            reject(reason);
          });
        });
      }

      await timeoutPromise(Deno.stdin.read(new Uint8Array(1)), 100)
    `;

    const output = spawnSync(Deno.execPath(), ["eval", script], {
      stdio: "inherit",
    });

    // We want to timeout to occur because the stdin isn't 'null'
    assertEquals(output.status, 69);
    assertEquals(output.stdout, null);
    assertEquals(output.stderr, null);
  },
);

Deno.test(
  async function ipcSerialization() {
    const timeout = withTimeout<void>();
    const script = `
      if (typeof process.send !== "function") {
        console.error("process.send is not a function");
        process.exit(1);
      }

      class BigIntWrapper {
        constructor(value) {
          this.value = value;
        }
        toJSON() {
          return this.value.toString();
        }
      }

      const makeSab = (arr) => {
        const sab = new SharedArrayBuffer(arr.length);
        const buf = new Uint8Array(sab);
        for (let i = 0; i < arr.length; i++) {
          buf[i] = arr[i];
        }
        return buf;
      };


      const inputs = [
        "foo",
        {
          foo: "bar",
        },
        42,
        true,
        null,
        new Uint8Array([1, 2, 3]),
        {
          foo: new Uint8Array([1, 2, 3]),
          bar: makeSab([4, 5, 6]),
        },
        [1, { foo: 2 }, [3, 4]],
        new BigIntWrapper(42n),
      ];
      for (const input of inputs) {
        process.send(input);
      }
    `;
    const file = await Deno.makeTempFile();
    await Deno.writeTextFile(file, script);
    const child = CP.fork(file, [], {
      stdio: ["inherit", "inherit", "inherit", "ipc"],
    });
    const expect = [
      "foo",
      {
        foo: "bar",
      },
      42,
      true,
      null,
      [1, 2, 3],
      {
        foo: [1, 2, 3],
        bar: [4, 5, 6],
      },
      [1, { foo: 2 }, [3, 4]],
      "42",
    ];
    let i = 0;

    child.on("message", (message) => {
      assertEquals(message, expect[i]);
      i++;
    });
    child.on("close", () => timeout.resolve());
    await timeout.promise;
    assertEquals(i, expect.length);
  },
);

Deno.test(async function ipcSerializationAdvanced() {
  const timeout = withTimeout<void>();
  const script = `
      if (typeof process.send !== "function") {
        console.error("process.send is not a function");
        process.exit(1);
      }

      class BigIntWrapper {
        constructor(value) {
          this.value = value;
        }
        toJSON() {
          return this.value.toString();
        }
      }

      const makeSab = (arr) => {
        const sab = new SharedArrayBuffer(arr.length);
        const buf = new Uint8Array(sab);
        for (let i = 0; i < arr.length; i++) {
          buf[i] = arr[i];
        }
        return buf;
      };


      const inputs = [
        "foo",
        {
          foo: "bar",
        },
        42,
        true,
        null,
        new Uint8Array([1, 2, 3]),
        // Empty typed arrays / buffers used to panic the IPC deserializer
        // because a zero-length ArrayBuffer has a null backing store.
        new Uint8Array([]),
        Buffer.alloc(0),
        {
          foo: new Uint8Array([1, 2, 3]),
          bar: makeSab([4, 5, 6]),
          baz: new Uint8Array([]),
        },
        [1, { foo: 2 }, [3, 4]],
        42n,
      ];
      for (const input of inputs) {
        process.send(input);
      }
    `;
  const makeSab = (arr: number[]) => {
    const sab = new SharedArrayBuffer(arr.length);
    const buf = new Uint8Array(sab);
    for (let i = 0; i < arr.length; i++) {
      buf[i] = arr[i];
    }
    return buf;
  };

  const file = await Deno.makeTempFile();
  await Deno.writeTextFile(file, script);
  const child = CP.fork(file, [], {
    stdio: ["inherit", "inherit", "inherit", "ipc"],
    serialization: "advanced",
  });
  const expect = [
    "foo",
    {
      foo: "bar",
    },
    42,
    true,
    null,
    new Uint8Array([1, 2, 3]),
    new Uint8Array([]),
    Buffer.alloc(0),
    {
      foo: new Uint8Array([1, 2, 3]),
      bar: makeSab([4, 5, 6]),
      baz: new Uint8Array([]),
    },
    [1, { foo: 2 }, [3, 4]],
    42n,
  ];
  let i = 0;

  child.on("message", (message) => {
    assertEquals(message, expect[i]);
    i++;
  });
  child.on("close", () => timeout.resolve());
  await timeout.promise;
  assertEquals(i, expect.length);
});

// https://github.com/denoland/deno/issues/37041 (port of denoland/deno#37219)
Deno.test({
  ignore: Deno.build.os !== "linux",
  name:
    "[node/child_process fork] grandchild does not inherit the IPC channel fd",
  async fn() {
    const timeout = withTimeout<void>();
    // The forked child spawns `ls` with only stdout piped and sends the
    // grandchild's fd listing back over IPC. The listing must not contain
    // the parent's IPC channel socket: the adopted NODE_CHANNEL_FD is
    // close-on-exec, so `spawn()` from the child must not pass it on.
    const script = `
      import { spawnSync } from "node:child_process";
      const fds = spawnSync("ls", ["-l", "/proc/self/fd"], {
        stdio: ["ignore", "pipe", "ignore"],
      });
      process.send(fds.stdout.toString());
    `;
    const file = await Deno.makeTempFile({ suffix: ".mjs" });
    try {
      await Deno.writeTextFile(file, script);
      const child = CP.fork(file, [], {
        stdio: ["ignore", "ignore", "inherit", "ipc"],
      });
      let received = false;
      child.on("message", (fds: string) => {
        received = true;
        assert(
          !fds.includes("socket:"),
          `grandchild inherited the IPC channel:\n${fds}`,
        );
      });
      child.on("close", () => timeout.resolve());
      await timeout.promise;
      assert(received, "forked child did not send its grandchild fd listing");
    } finally {
      await Deno.remove(file);
    }
  },
});

// denext: the same on every Unix (macOS has no /proc), for both
// serializations, the channel on fd 3 ("ipc" fourth in `stdio`).
for (const serialization of ["json", "advanced"] as const) {
  Deno.test({
    ignore: Deno.build.os === "windows",
    name:
      `[node/child_process fork] the IPC channel fd is close-on-exec (${serialization})`,
    async fn() {
      const timeout = withTimeout<void>();
      // `[ -e /dev/fd/3 ]` stats the shell's own fd 3 without opening one.
      const script = `
        import { spawnSync } from "node:child_process";
        const r = spawnSync("sh", ["-c", "if [ -e /dev/fd/3 ]; then echo open; else echo closed; fi"], {
          stdio: ["ignore", "pipe", "ignore"],
        });
        process.send(r.stdout.toString().trim());
      `;
      const file = await Deno.makeTempFile({ suffix: ".mjs" });
      try {
        await Deno.writeTextFile(file, script);
        const child = CP.fork(file, [], {
          stdio: ["ignore", "ignore", "inherit", "ipc"],
          serialization,
        });
        const messages: string[] = [];
        child.on("message", (m: string) => messages.push(m));
        child.on("close", () => timeout.resolve());
        await timeout.promise;
        assertEquals(messages, ["closed"]);
      } finally {
        await Deno.remove(file);
      }
    },
  });
}

Deno.test(async function childProcessExitsGracefully() {
  const testdataDir = path.join(
    path.dirname(path.fromFileUrl(import.meta.url)),
    "testdata",
  );
  const script = path.join(
    testdataDir,
    "node_modules",
    "foo",
    "index.js",
  );
  const p = Promise.withResolvers<void>();
  const cp = CP.fork(script, [], {
    cwd: testdataDir,
    stdio: ["inherit", "inherit", "inherit", "ipc"],
  });
  cp.on("close", () => p.resolve());

  await p.promise;
});

Deno.test(async function killMultipleTimesNoError() {
  const loop = `
    while (true) {
      await new Promise((resolve) => setTimeout(resolve, 10000));
    }
  `;

  const timeout = withTimeout<void>();
  const file = await Deno.makeTempFile();
  await Deno.writeTextFile(file, loop);
  const child = CP.fork(file, [], {
    stdio: ["inherit", "inherit", "inherit", "ipc"],
  });
  child.on("close", () => {
    timeout.resolve();
  });
  assertEquals(child.kill(), true);
  child.kill();

  // Sending a signal does not implicitly disconnect the IPC channel.
  assertEquals(child.connected, true);
  child.disconnect();

  await timeout.promise;
});

// A forked child that writes to stderr and exits at once: its exit
// disconnects the IPC channel, and the channel's EOF can be read in the same
// turn, after that. Reading it must not disconnect a second time (that threw
// ERR_IPC_DISCONNECTED, emitted as an 'error' on the child). Several children
// at once make the two land together; before the fix about one exit in five
// raised the error.
Deno.test(async function forkExitAndChannelEofTogetherNoError() {
  const file = await Deno.makeTempFile({ suffix: ".js" });
  await Deno.writeTextFile(
    file,
    `console.error("x".repeat(100));\nDeno.exit(3);\n`,
  );
  const errors: string[] = [];
  const codes: (number | null)[] = [];
  const one = () =>
    new Promise<void>((resolve) => {
      const child = CP.fork(file, [], {
        stdio: ["ignore", "ignore", "pipe", "ipc"],
      });
      child.on("error", (e) => errors.push(String(e)));
      child.stderr!.on("data", () => {});
      child.on("close", (code) => {
        codes.push(code);
        resolve();
      });
    });
  try {
    for (let round = 0; round < 6; round++) {
      await Promise.all(Array.from({ length: 8 }, one));
    }
  } finally {
    await Deno.remove(file);
  }
  assertEquals(errors, []);
  assertEquals(codes.length, 48);
  assert(codes.every((code) => code === 3), String(codes));
});

// A forked child that sends a message much larger than the IPC pipe's buffer
// and exits at once (Node's parallel/test-child-process-send-utf8.js). The
// parent doesn't read until the child has had time to exit, so the child's
// write can't finish before then. On Windows the write used to be reported
// done while still queued, and the child's exit cancelled the rest: the parent
// got no message (or UnexpectedEof). It must arrive whole.
Deno.test(async function forkLargeMessageThenExitArrivesWhole() {
  const file = await Deno.makeTempFile({ suffix: ".mjs" });
  await Deno.writeTextFile(
    file,
    `import process from "node:process";\nprocess.send("ß".repeat(400_000));\n`,
  );
  try {
    const message = withTimeout<string>(30_000);
    const exited = withTimeout<number | null>(30_000);
    const child = CP.fork(file, [], {
      stdio: ["inherit", "inherit", "inherit", "ipc"],
    });
    child.on("message", (m) => message.resolve(m as string));
    child.on("exit", (code) => exited.resolve(code));
    // Keep this thread from reading the channel for a while.
    const end = Date.now() + 1500;
    while (Date.now() < end) {
      // busy
    }
    const received = await message.promise;
    assertEquals(received.length, 400_000);
    assert(received === "ß".repeat(400_000), "the message arrived altered");
    assertEquals(await exited.promise, 0);
  } finally {
    await Deno.remove(file);
  }
});

// A child writes 1 MB to an extra stdio pipe (fd 3) and ends; its event loop
// is then empty and it exits. The parent doesn't read until the child has had
// time to exit, so the write can't finish before then. On Windows a named-pipe
// write was reported done while its `WriteFile` was still queued, nothing
// kept the child alive, and its exit cancelled the rest: the parent got part
// of the data (DENEXT.md item 536). It must arrive whole, as with libuv.
Deno.test(async function extraStdioLargeWriteThenExitArrivesWhole() {
  const size = 1_000_000;
  const file = await Deno.makeTempFile({ suffix: ".mjs" });
  await Deno.writeTextFile(
    file,
    `import { Buffer } from "node:buffer";
import { Socket } from "node:net";
import process from "node:process";
const socket = new Socket({ fd: 3, readable: false, writable: true });
socket.on("error", (err) => {
  console.error(err);
  process.exitCode = 1;
});
socket.end(Buffer.alloc(${size}, "x"));
`,
  );
  try {
    const closed = withTimeout<number | null>(30_000);
    const child = CP.spawn(Deno.execPath(), ["run", "-A", file], {
      stdio: ["ignore", "inherit", "inherit", "pipe"],
    });
    let received = 0;
    child.stdio[3]!.on("data", (chunk: Buffer) => received += chunk.length);
    child.on("close", (code) => closed.resolve(code));
    // Keep this thread from reading the pipe for a while.
    const end = Date.now() + 1500;
    while (Date.now() < end) {
      // busy
    }
    assertEquals(await closed.promise, 0);
    assertEquals(received, size);
  } finally {
    await Deno.remove(file);
  }
});

// While Deno's own `node` is on PATH for its children
// (DENO_NODE_SHIM_ACTIVE), a shell command is checked for starting that
// `node` on an npm script. On Windows the check lowercased the program name
// with a primordial its module didn't export, so every shell exec there threw
// a TypeError (`execSync("echo hi", { shell: true })` included).
Deno.test(async function shellExecWithNodeShimActive() {
  const file = await Deno.makeTempFile({ suffix: ".mjs" });
  await Deno.writeTextFile(
    file,
    `import { exec, execSync } from "node:child_process";
import process from "node:process";
const sync = execSync("echo hi", { shell: true }).toString().trim();
exec("echo there", (err, stdout) => {
  if (err) throw err;
  process.stdout.write(sync + " " + stdout.trim());
});
`,
  );
  try {
    const { code, stdout, stderr } = await new Deno.Command(Deno.execPath(), {
      args: ["run", "-A", file],
      env: { DENO_NODE_SHIM_ACTIVE: "1" },
    }).output();
    const dec = new TextDecoder();
    assertEquals(code, 0, dec.decode(stderr));
    assertEquals(dec.decode(stdout), "hi there");
  } finally {
    await Deno.remove(file);
  }
});

Deno.test({
  name: "[node/child_process] SIGSTOP and SIGCONT preserve child state",
  ignore: Deno.build.os === "windows",
  async fn() {
    const child = CP.spawn(
      Deno.execPath(),
      [
        "eval",
        `
          await Deno.stdout.write(new TextEncoder().encode("ready\\n"));
          for await (const chunk of Deno.stdin.readable) {
            await Deno.stdout.write(chunk);
          }
        `,
      ],
      { stdio: ["pipe", "pipe", "inherit"] },
    );
    const output: string[] = [];
    const ready = withTimeout<void>();
    const closed = withTimeout<void>();
    child.stdout.on("data", (chunk) => {
      output.push(chunk.toString());
      if (output.join("").includes("ready\n")) {
        ready.resolve();
      }
    });
    child.on("close", () => closed.resolve());

    try {
      await ready.promise;
      assertEquals(child.kill("SIGSTOP"), true);
      assertEquals(child.killed, true);
      assertEquals(child.signalCode, null);
      assertEquals(child.exitCode, null);
      assertEquals(child.stdout.destroyed, false);

      assertEquals(child.kill("SIGCONT"), true);
      assertEquals(child.signalCode, null);
      assertEquals(child.exitCode, null);
      assertEquals(child.stdout.destroyed, false);

      const resumed = withTimeout<void>();
      // Accumulate locally instead of reading `output`: that array is filled
      // by the listener registered above, so relying on it here would make
      // this assertion depend on listener invocation order.
      let echoed = "";
      child.stdout.on("data", (chunk) => {
        echoed += chunk.toString();
        if (echoed.includes("resumed\n")) {
          resumed.resolve();
        }
      });
      child.stdin.write("resumed\n");
      await resumed.promise;
      assertEquals(child.signalCode, null);
      assertEquals(child.exitCode, null);

      assertEquals(child.kill("SIGSTOP"), true);
      // `killed` is already true, but disposal must still send SIGTERM.
      child[Symbol.dispose]();
      child.kill("SIGCONT");
      await closed.promise;
      assertEquals(child.signalCode, "SIGTERM");
      assertEquals(child.exitCode, null);
    } finally {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGKILL");
      }
      child.stdout.destroy();
      child.stdin.destroy();
    }
  },
});

Deno.test({
  name: "[node/child_process] SIGSTOP and SIGCONT preserve IPC channel",
  ignore: Deno.build.os === "windows",
  async fn() {
    const file = await Deno.makeTempFile();
    await Deno.writeTextFile(
      file,
      `
        process.on("message", (message) => process.send(message));
        setInterval(() => {}, 10000);
      `,
    );
    const child = CP.fork(file, [], {
      stdio: ["ignore", "ignore", "inherit", "ipc"],
    });
    const response = withTimeout<string>();
    const closed = withTimeout<void>();
    child.on("message", (message) => {
      if (typeof message === "string") {
        response.resolve(message);
      } else {
        response.reject(new TypeError("expected a string IPC response"));
      }
    });
    child.on("close", () => closed.resolve());

    try {
      assertEquals(child.kill("SIGSTOP"), true);
      assertEquals(child.connected, true);
      assertEquals(child.send("resumed"), true);
      assertEquals(child.kill("SIGCONT"), true);
      assertEquals(await response.promise, "resumed");
      assertEquals(child.signalCode, null);
      assertEquals(child.exitCode, null);
      assertEquals(child.kill("SIGTERM"), true);
      await closed.promise;
      assertEquals(child.signalCode, "SIGTERM");
      assertEquals(child.exitCode, null);
    } finally {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGKILL");
      }
      if (child.connected) {
        child.disconnect();
      }
    }
  },
});

Deno.test({
  name: "[node/child_process] windows reports the delivered signal",
  ignore: Deno.build.os !== "windows",
  async fn() {
    // Windows has no POSIX termination status, so `signalCode` comes from the
    // signal `kill()` recorded locally. The POSIX stop/resume tests above are
    // skipped here, making this the only coverage of that fallback.
    const child = CP.spawn(
      Deno.execPath(),
      ["eval", "setInterval(() => {}, 10000)"],
      { stdio: ["ignore", "ignore", "inherit"] },
    );
    const closed = withTimeout<void>();
    child.on("close", () => closed.resolve());

    assertEquals(child.kill("SIGTERM"), true);
    assertEquals(child.killed, true);
    await closed.promise;
    assertEquals(child.signalCode, "SIGTERM");
    assertEquals(child.exitCode, null);
  },
});

// A Windows exit code is an unsigned DWORD, reported as is by Node (an
// exit(-1) is 4294967295, a breakpoint 2147483651); POSIX keeps the low byte.
Deno.test("[node/child_process] exit code -1 is reported as Node does", async () => {
  const expected = Deno.build.os === "windows" ? 0xFFFFFFFF : 255;
  const args = ["eval", "Deno.exit(-1)"];
  const child = CP.spawn(Deno.execPath(), args, { stdio: "ignore" });
  const exited = withTimeout<number | null>();
  child.on("exit", (code) => exited.resolve(code));
  assertEquals(await exited.promise, expected);
  assertEquals(child.exitCode, expected);
  assertEquals(CP.spawnSync(Deno.execPath(), args).status, expected);
});

// Make sure that you receive messages sent before a "message" event listener is set up
Deno.test(async function bufferMessagesIfNoListener() {
  const code = `
    process.on("message", (_) => {
      process.channel.unref();
    });
    process.send("hello");
    process.send("world");
    console.error("sent messages");
  `;
  const file = await Deno.makeTempFile();
  await Deno.writeTextFile(file, code);
  const timeout = withTimeout<void>();
  const child = CP.fork(file, [], {
    stdio: ["inherit", "inherit", "pipe", "ipc"],
  });

  let got = 0;
  child.on("message", (message) => {
    if (got++ === 0) {
      assertEquals(message, "hello");
    } else {
      assertEquals(message, "world");
    }
  });
  child.on("close", () => {
    timeout.resolve();
  });
  let stderr = "";
  child.stderr?.on("data", (data) => {
    stderr += data;
    if (stderr.includes("sent messages")) {
      // now that we've set up the listeners, and the child
      // has sent the messages, we can let it exit
      child.send("ready");
    }
  });
  await timeout.promise;
  assertEquals(got, 2);
});

Deno.test(async function sendAfterClosedThrows() {
  const code = ``;
  const file = await Deno.makeTempFile();
  await Deno.writeTextFile(file, code);
  const timeout = withTimeout<void>();
  const child = CP.fork(file, [], {
    stdio: ["inherit", "inherit", "inherit", "ipc"],
  });
  child.on("error", (err) => {
    assert("code" in err);
    assertEquals(err.code, "ERR_IPC_CHANNEL_CLOSED");
    timeout.resolve();
  });
  child.on("close", () => {
    child.send("ready");
  });

  await timeout.promise;
});

Deno.test(async function noWarningsFlag() {
  const code = ``;
  const file = await Deno.makeTempFile();
  await Deno.writeTextFile(file, code);
  const timeout = withTimeout<void>();
  const child = CP.fork(file, [], {
    execArgv: ["--no-warnings"],
    stdio: ["inherit", "inherit", "inherit", "ipc"],
  });
  child.on("close", () => {
    timeout.resolve();
  });

  await timeout.promise;
});

Deno.test({
  name: "[node/child_process] spawnSync supports input option",
  fn() {
    const text = "  console.log('hello')";
    const expected = `console.log("hello");\n`;
    {
      const { stdout } = spawnSync(Deno.execPath(), ["fmt", "-"], {
        input: text,
      });
      assertEquals(stdout.toString(), expected);
    }
    {
      const { stdout } = spawnSync(Deno.execPath(), ["fmt", "-"], {
        input: Buffer.from(text),
      });
      assertEquals(stdout.toString(), expected);
    }
    {
      const { stdout } = spawnSync(Deno.execPath(), ["fmt", "-"], {
        input: new TextEncoder().encode(text),
      });
      assertEquals(stdout.toString(), expected);
    }
    {
      const b = Buffer.from(text);
      const { stdout } = spawnSync(Deno.execPath(), ["fmt", "-"], {
        input: new DataView(b.buffer, b.byteOffset, b.byteLength),
      });
      assertEquals(stdout.toString(), expected);
    }

    assertThrows(
      () => {
        spawnSync(Deno.execPath(), ["fmt", "-"], {
          // deno-lint-ignore no-explicit-any
          input: {} as any,
        });
      },
      Error,
      'The "input" argument must be of type string or an instance of Buffer, TypedArray, or DataView. Received an instance of Object',
    );
  },
});

// Regression test for https://github.com/denoland/deno/issues/25776
Deno.test(async function killSignalZero() {
  const child = CP.spawn(Deno.execPath(), [
    "eval",
    "setTimeout(() => {}, 60_000)",
  ]);
  try {
    // Signal 0 checks if the process exists without sending a signal
    const alive = child.kill(0);
    assertEquals(alive, true);
    // The child should not be marked as killed
    assertEquals(child.killed, false);
  } finally {
    child.kill();
    await new Promise((resolve) => child.on("close", resolve));
  }
});

Deno.test(async function experimentalFlag() {
  const code = ``;
  const file = await Deno.makeTempFile();
  await Deno.writeTextFile(file, code);
  const timeout = withTimeout<void>();
  const child = CP.fork(file, [], {
    execArgv: ["--experimental-vm-modules"],
    stdio: ["inherit", "inherit", "inherit", "ipc"],
  });
  child.on("close", () => {
    timeout.resolve();
  });

  await timeout.promise;
});

// Regression test for https://github.com/denoland/deno/issues/26784
// process.stdout partial writes were silently dropped, causing data
// truncation when piping >64KB through a subprocess.
Deno.test(async function stdoutPipePartialWriteNotTruncated() {
  // Child script: pipe a file to stdout via createReadStream
  const pipeScript = await Deno.makeTempFile({ suffix: ".mjs" });
  await Deno.writeTextFile(
    pipeScript,
    `import fs from "node:fs";fs.createReadStream(process.argv[2]).pipe(process.stdout);`,
  );
  // Create a file >65536 bytes with multiple lines (triggers chunked reads)
  const dataFile = await Deno.makeTempFile();
  const content = "x".repeat(40000) + "\n" + "y".repeat(40000) + "\n";
  await Deno.writeTextFile(dataFile, content);
  try {
    const output = execFileSync(Deno.execPath(), [
      "run",
      "--allow-read",
      pipeScript,
      dataFile,
    ], { encoding: "utf-8", maxBuffer: 50 * 1024 * 1024 });
    assertEquals(output.length, content.length);
    assertEquals(output, content);
  } finally {
    await Deno.remove(pipeScript);
    await Deno.remove(dataFile);
  }
});

Deno.test(async function stdoutWriteMultipleChunksNotTruncated() {
  // Child script: write two large chunks to stdout directly
  const script = await Deno.makeTempFile({ suffix: ".mjs" });
  await Deno.writeTextFile(
    script,
    `const chunk1 = "A".repeat(50000);const chunk2 = "B".repeat(50000);process.stdout.write(chunk1);process.stdout.write(chunk2);`,
  );
  try {
    const output = execFileSync(Deno.execPath(), ["run", script], {
      encoding: "utf-8",
      maxBuffer: 50 * 1024 * 1024,
    });
    assertEquals(output.length, 100000);
    assertEquals(output, "A".repeat(50000) + "B".repeat(50000));
  } finally {
    await Deno.remove(script);
  }
});

Deno.test(function spawnSyncShellMetacharactersEscaped() {
  // Shell metacharacters in args should be escaped, not interpreted.
  // On Unix, & would launch a background process; on Windows, it
  // would chain a second command. Either way echo should print
  // the literal string.
  const ret = spawnSync(
    Deno.execPath(),
    ["eval", "console.log(Deno.args[0])", "--", "a&b|c<d>e"],
    { shell: true, encoding: "utf-8" },
  );
  assertEquals(ret.status, 0);
  assertEquals(ret.stdout.trim(), "a&b|c<d>e");
});

Deno.test({
  name: "spawn shell preserves pre-quoted arguments",
  ignore: Deno.build.os === "windows",
  async fn() {
    for (const quote of ["'", '"']) {
      const deferred = withTimeout<number | null>();
      const child = spawn(
        "printf",
        [`${quote}<%s>\\n${quote}`, `${quote}hello world${quote}`],
        { shell: true },
      );
      let stdout = "";
      child.stdout!.setEncoding("utf-8");
      child.stdout!.on("data", (chunk) => stdout += chunk);
      child.on("error", deferred.reject);
      child.on("close", deferred.resolve);
      assertEquals(await deferred.promise, 0);
      assertEquals(stdout, "<hello world>\n");
    }
  },
});

Deno.test({
  name: "execFile shell takes non-string arguments as their string form",
  ignore: Deno.build.os === "windows",
  async fn() {
    const { promise, resolve, reject } = Promise.withResolvers<string>();
    CP.execFile(
      "printf",
      ["<%s|%s|%s>", 42, true, 1n] as unknown as string[],
      { shell: true, encoding: "utf-8" },
      (err, stdout) => err ? reject(err) : resolve(stdout),
    );
    assertEquals(await promise, "<42|true|1>");

    const ret = spawnSync("printf", ["<%s>", 7] as unknown as string[], {
      shell: true,
      encoding: "utf-8",
    });
    assertEquals(ret.status, 0);
    assertEquals(ret.stdout, "<7>");
  },
});

Deno.test({
  name: "spawnSync shell preserves pre-quoted arguments",
  ignore: Deno.build.os === "windows",
  fn() {
    for (const quote of ["'", '"']) {
      const ret = spawnSync(
        "printf",
        [`${quote}<%s>\\n${quote}`, `${quote}hello world${quote}`],
        { shell: true, encoding: "utf-8" },
      );
      assertEquals(ret.status, 0);
      assertEquals(ret.stdout, "<hello world>\n");
    }

    const breakout = spawnSync(
      "printf",
      ["'%s\\n'", "'safe'; printf injected; 'still-safe'"],
      { shell: true, encoding: "utf-8" },
    );
    assertEquals(breakout.status, 0);
    assertEquals(
      breakout.stdout,
      "safe'; printf injected; 'still-safe\n",
    );
  },
});

Deno.test(function spawnSyncReturnsPid() {
  const ret = spawnSync(Deno.execPath(), ["eval", "console.log('hi')"]);
  assertEquals(ret.status, 0);
  assertEquals(typeof ret.pid, "number");
  assert(ret.pid > 0);
});

Deno.test({
  name: "spawnWithNumericFdInStdioArray",
  ignore: Deno.build.os === "windows",
  async fn() {
    const fs = await import("node:fs");
    const tmpFile = Deno.makeTempFileSync();
    try {
      const fd = fs.openSync(tmpFile, "w");
      const child = spawn("/bin/sh", [
        "-c",
        "echo hello from child >&3",
      ], {
        stdio: ["ignore", "pipe", "pipe", fd],
      });
      const { promise, resolve } = Promise.withResolvers<number>();
      child.on("close", (code: number) => {
        resolve(code);
      });
      const code = await promise;
      fs.closeSync(fd);
      assertEquals(code, 0);
      const content = Deno.readTextFileSync(tmpFile);
      assertEquals(content, "hello from child\n");
    } finally {
      Deno.removeSync(tmpFile);
    }
  },
});

Deno.test({
  name: "spawnSyncWithNumericFdStdin",
  ignore: Deno.build.os === "windows",
  async fn() {
    const fs = await import("node:fs");
    const tmpFile = Deno.makeTempFileSync();
    try {
      Deno.writeTextFileSync(tmpFile, "hello-from-fd\n");
      const fd = fs.openSync(tmpFile, "r");
      const out = execFileSync(Deno.execPath(), [
        "eval",
        "import fs from 'node:fs'; process.stdout.write(fs.readFileSync(0,'utf8'));",
      ], {
        stdio: [fd, "pipe", "inherit"],
      });
      fs.closeSync(fd);
      assertEquals(out.toString(), "hello-from-fd\n");
    } finally {
      Deno.removeSync(tmpFile);
    }
  },
});

Deno.test({
  name:
    "[child_process ipc] a received handle that fails to open throws its errno error",
  ignore: Deno.build.os === "windows",
}, () => {
  // A handle received over IPC is wrapped with `open(fd)`, which returns a
  // negative libuv error number. It was looked up as an error code name, so
  // the receiver threw a TypeError from `errnoException(undefined)` instead
  // of the open error.
  const { createIpcHandle } = createRequire(import.meta.url)(
    "internal/child_process",
  );
  const messages = [
    { type: "net.Socket", nativeKind: "tcp" },
    { type: "net.Socket", nativeKind: "pipe" },
    { type: "net.Server", nativeKind: "tcp" },
    { type: "net.Server", nativeKind: "pipe" },
    { type: "net.Native", nativeKind: "tcp", socketType: 0 },
    { type: "net.Native", nativeKind: "pipe", socketType: 1 },
  ];
  for (const message of messages) {
    const err = assertThrows(
      () => createIpcHandle({ cmd: "NODE_HANDLE", ...message }, -1),
      Error,
      "open EBADF",
      JSON.stringify(message),
    ) as Error & { code: string; errno: number; syscall: string };
    assertEquals(err.code, "EBADF");
    assertEquals(err.syscall, "open");
    assert(err.errno < 0);
  }
});

Deno.test({
  name:
    "[child_process] a node invocation with arguments it can't parse exits with 9",
}, async () => {
  // Node's child exits with 9 (`<argv0>: <message>` on stderr) on a command
  // line it can't parse; spawnSync() threw the node shim's parse error instead.
  const args = ["--experimental-test-tag-filter=", "main.js"];
  const sync = CP.spawnSync(Deno.execPath(), args);
  assertEquals(sync.status, 9);
  assertEquals(
    sync.stderr.toString(),
    `${Deno.execPath()}: --experimental-test-tag-filter= requires an argument\n`,
  );
  const { promise, resolve } = Promise.withResolvers<number | null>();
  CP.spawn(Deno.execPath(), args).on("exit", resolve);
  assertEquals(await promise, 9);
});

// Node's single-executable and snapshot builders have no Deno counterpart
// but `deno compile`: a `node` given their flags refuses with exit 9 instead
// of running the script or starting the REPL.
Deno.test("node SEA / snapshot flags are refused", async () => {
  const tmp = Deno.makeTempDirSync();
  try {
    const script = path.join(tmp, "entry.js");
    Deno.writeTextFileSync(script, 'console.log("ran the script");');
    const cases = [
      ["--experimental-sea-config", "sea.json"],
      ["--build-sea", "sea.json"],
      ["--build-snapshot", script],
      ["--snapshot-blob", "snap.blob", script],
    ];
    for (const args of cases) {
      const child = CP.spawnSync(Deno.execPath(), args, {
        cwd: tmp,
        encoding: "utf8",
        input: "",
      });
      assertEquals(child.status, 9, `${args}: ${child.stderr}`);
      assertEquals(child.stdout, "", `${args}`);
      assertStringIncludes(child.stderr, `${args[0]} is not supported`);
      assertStringIncludes(child.stderr, "deno compile");
    }

    // A `node` that is Deno itself (the shim on PATH) refuses the same way.
    if (Deno.build.os !== "windows") {
      const node = path.join(tmp, "node");
      Deno.symlinkSync(Deno.execPath(), node);
      for (const args of cases) {
        const out = await new Deno.Command(node, {
          args,
          cwd: tmp,
          stdin: "null",
          stdout: "piped",
          stderr: "piped",
        }).output();
        const stderr = new TextDecoder().decode(out.stderr);
        assertEquals(out.code, 9, `${args}: ${stderr}`);
        assertEquals(new TextDecoder().decode(out.stdout), "", `${args}`);
        assertStringIncludes(stderr, "deno compile");
      }
    }
  } finally {
    Deno.removeSync(tmp, { recursive: true });
  }
});

Deno.test({
  name:
    "[child_process] node --permission maps onto Deno's permissions, and a child inherits it",
}, async () => {
  // Node's `--permission` used to be dropped: the script ran with `-A`.
  const dir = await Deno.makeTempDir();
  try {
    const script = path.join(dir, "main.cjs");
    await Deno.writeTextFile(
      script,
      `const cp = require("child_process");
const fs = require("fs");
const path = require("path");
const tryWrite = () => {
  try {
    fs.writeFileSync(path.join(__dirname, "out.txt"), "x");
    return "written";
  } catch (e) {
    return e.code + " " + e.permission;
  }
};
if (process.argv[2] === "child") {
  console.log("child " + tryWrite());
} else {
  const has = process.permission.has;
  console.log([has("fs.read"), has("fs.write"), has("child"), has("worker")].join());
  console.log("parent " + tryWrite());
  const r = cp.spawnSync(process.execPath, [__filename, "child"], { encoding: "utf8" });
  console.log(r.stdout.trim());
}
`,
    );
    const out = CP.spawnSync(Deno.execPath(), [
      "--no-warnings",
      "--permission",
      "--allow-fs-read=*",
      "--allow-child-process",
      script,
    ], { encoding: "utf8" });
    assertEquals(out.stderr, "");
    assertEquals(
      out.stdout,
      "true,false,true,false\n" +
        "parent ERR_ACCESS_DENIED FileSystemWrite\n" +
        "child ERR_ACCESS_DENIED FileSystemWrite\n",
    );
    assertEquals(
      await Deno.stat(path.join(dir, "out.txt")).then(() => true, () => false),
      false,
    );
  } finally {
    await Deno.remove(dir, { recursive: true });
  }
});

// denext: `--input-type` applies only to string input (`--eval`, `--print`,
// stdin); a Node child given it with a script file fails with
// ERR_INPUT_TYPE_NOT_ALLOWED and exit code 1, from the command line or from
// NODE_OPTIONS (node_compat's es-module/test-esm-type-field-errors.js).
Deno.test("[node/child_process] --input-type with a script file is ERR_INPUT_TYPE_NOT_ALLOWED", async () => {
  const dir = await Deno.makeTempDir();
  try {
    const script = path.join(dir, "main.mjs");
    await Deno.writeTextFile(script, 'console.log("ran");\n');
    const fromEnv = CP.spawnSync(Deno.execPath(), [script], {
      encoding: "utf8",
      env: { ...process.env, NODE_OPTIONS: "--input-type=module" },
    });
    assertEquals(fromEnv.status, 1);
    assertEquals(fromEnv.stdout, "");
    assertStringIncludes(fromEnv.stderr, "ERR_INPUT_TYPE_NOT_ALLOWED");
    const fromArgs = CP.spawnSync(
      Deno.execPath(),
      ["--input-type", "module", script],
      { encoding: "utf8" },
    );
    assertEquals(fromArgs.status, 1);
    assertStringIncludes(fromArgs.stderr, "ERR_INPUT_TYPE_NOT_ALLOWED");
    // String input still takes it.
    const evaled = CP.spawnSync(
      Deno.execPath(),
      ["--input-type=module", "-e", 'console.log("eval")'],
      { encoding: "utf8" },
    );
    assertEquals(evaled.status, 0);
    assertEquals(evaled.stdout, "eval\n");
    // Without it the script runs.
    const plain = CP.spawnSync(Deno.execPath(), [script], { encoding: "utf8" });
    assertEquals(plain.status, 0);
    assertEquals(plain.stdout, "ran\n");
  } finally {
    await Deno.remove(dir, { recursive: true });
  }
});

// A spawn that fails must not leave its IPC channel open (DENEXT.md item
// 464): the parent's end was created before the spawn and nothing closed it.
// The resource sanitizer of this test is the check.
Deno.test("[node/child_process] a failed spawn with an IPC channel leaves no resource open", async () => {
  for (let i = 0; i < 3; i++) {
    const closed = Promise.withResolvers<void>();
    const failed = Promise.withResolvers<NodeJS.ErrnoException>();
    const child = CP.spawn("/nonexistent/deno-test-no-such-program", ["x"], {
      stdio: ["ignore", "ignore", "ignore", "ipc"],
    });
    child.once("error", failed.resolve);
    child.once("close", () => closed.resolve());
    const err = await failed.promise;
    assertEquals(err.code, "ENOENT");
    await closed.promise;
    assertEquals(child.connected, false);
  }
});

// denext: a handle sent right behind a plain message (DENEXT.md item 478).
// On Linux one read of the channel returns both messages and the handle's
// descriptor, which the reader gave to the first message: the handle message
// arrived without it and was never acknowledged, so the sender held every
// later send back for good (cluster's worker sends `{ ack }` and then a
// socket: test-cluster-send-handle-twice hung). Each round the parent stays
// off its event loop while the child writes both messages, so they are read
// together.
Deno.test({
  name:
    "[node/child_process] a handle sent right after a message arrives with it",
  ignore: Deno.build.os === "windows",
  async fn() {
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_ipc_handle_after_message.js",
    );
    const rounds = 8;
    const done = withTimeout<void>(30_000);
    const exited = Promise.withResolvers<void>();
    const child = CP.fork(script, [], { stdio: "inherit" });
    child.once("exit", () => exited.resolve());
    child.once("error", done.reject);
    const idle = new Int32Array(new SharedArrayBuffer(4));
    const received: string[] = [];
    const go = (round: number) => {
      child.send({ round }, (err) => {
        if (err) {
          done.reject(err);
          return;
        }
        // The message is written. Block this thread while the child answers.
        Atomics.wait(idle, 0, 0, 100);
      });
    };
    // deno-lint-ignore no-explicit-any
    child.on("message", (message: any, handle?: net.Server) => {
      try {
        if (message === "ready") {
          go(0);
        } else if (message.plain !== undefined) {
          assertEquals(handle, undefined);
          received.push(`plain ${message.plain}`);
        } else {
          assert(handle instanceof net.Server);
          assert(handle.address() !== null);
          handle.close();
          received.push(`handle ${message.handle}`);
          if (message.handle + 1 < rounds) {
            go(message.handle + 1);
          } else {
            child.send("done");
            done.resolve();
          }
        }
      } catch (err) {
        done.reject(err);
      }
    });
    try {
      await done.promise;
      await exited.promise;
    } finally {
      child.kill();
    }
    assertEquals(
      received,
      Array.from({ length: rounds }, (_, i) => [`plain ${i}`, `handle ${i}`])
        .flat(),
    );
  },
});

// denext: the same socket sent twice. Like Node, the first send takes the
// socket's native handle (`socket._handle = null`), so the second finds none
// and sends its message alone; the child got a second copy of the descriptor
// before.
Deno.test({
  name:
    "[node/child_process] a socket sent twice goes with the first message only",
  ignore: Deno.build.os === "windows",
  async fn() {
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_ipc_socket_sent_twice.js",
    );
    const server = net.createServer();
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    const { port } = server.address() as net.AddressInfo;
    const accepted = once(server, "connection");
    const client = net.connect(port, "127.0.0.1");
    const [socket] = await accepted as [net.Socket];
    const answer = new Promise<string>((resolve, reject) => {
      let data = "";
      client.setEncoding("utf8");
      client.on("data", (chunk) => data += chunk);
      client.on("end", () => resolve(data));
      client.on("error", reject);
    });
    const done = withTimeout<void>(30_000);
    const exited = Promise.withResolvers<number | null>();
    const child = CP.fork(script, [], { stdio: "inherit" });
    child.once("exit", (code) => exited.resolve(code));
    child.once("error", done.reject);
    // deno-lint-ignore no-explicit-any
    const reports: any[] = [];
    // deno-lint-ignore no-explicit-any
    child.on("message", (message: any) => {
      if (message === "ready") {
        child.send("first", socket);
        // deno-lint-ignore no-explicit-any
        assertEquals((socket as any)._handle, null);
        child.send("second", socket);
        return;
      }
      reports.push(message);
      if (message.message === "second") {
        done.resolve();
      }
    });
    try {
      await done.promise;
      assertEquals(await exited.promise, 0);
      assertEquals(reports, [
        { message: "first", handle: true },
        { message: "second", handle: false },
      ]);
      // The child's copy answers; the connection ends once the child closed
      // it and the parent closed its own after the child acknowledged it.
      assertEquals(await answer, "from child");
    } finally {
      child.kill();
      client.destroy();
      server.close();
    }
  },
});

// denext: a descriptor a misbehaving peer attaches to a plain message is
// never claimed by a NODE_HANDLE message. It stayed open, registered for
// adoption, until the process exited; channel teardown now closes it.
Deno.test({
  name:
    "[node/child_process] a stray descriptor from the peer is closed when the channel goes away",
  ignore: Deno.build.os === "windows",
  async fn() {
    const script = path.join(
      path.dirname(path.fromFileUrl(import.meta.url)),
      "testdata",
      "child_process_ipc_stray_fd.js",
    );
    const done = withTimeout<void>(30_000);
    const exited = Promise.withResolvers<number | null>();
    const child = CP.fork(script, [], {
      stdio: ["inherit", "pipe", "inherit", "ipc"],
    });
    let output = "";
    child.stdout!.setEncoding("utf8");
    child.stdout!.on("data", (chunk) => output += chunk);
    child.once("exit", (code) => exited.resolve(code));
    child.once("error", done.reject);
    // deno-lint-ignore no-explicit-any
    const messages: any[] = [];
    // deno-lint-ignore no-explicit-any
    child.on("message", (message: any, handle?: unknown) => {
      messages.push([message, handle]);
      if (message === "sent") {
        child.disconnect();
        done.resolve();
      }
    });
    try {
      await done.promise;
      assertEquals(await exited.promise, 0);
      assertEquals(output, "stray descriptor closed\n");
      assertEquals(messages, [
        [{ stray: true }, undefined],
        ["sent", undefined],
      ]);
    } finally {
      child.kill();
    }
  },
});

// denext: `node -e` exposes the builtin modules as globals. They load on first
// use, as Node's do, instead of all being evaluated before the string runs.
Deno.test(function spawnSyncEvalBuiltinGlobalsAreLazy() {
  const code = `
    const d = Object.getOwnPropertyDescriptor(globalThis, "zlib");
    const out = [typeof d.get, d.enumerable];
    out.push(typeof fs.readFileSync, fs === require("fs"));
    out.push(Object.getOwnPropertyDescriptor(globalThis, "fs").get() === fs);
    var http = 5;
    out.push(http);
    const net = require("net");
    out.push(typeof net.connect);
    os = 7;
    out.push(os, Object.getOwnPropertyDescriptor(globalThis, "os").writable);
    function url() {}
    out.push(typeof url, console === require("console"));
    out.push(typeof Object.getOwnPropertyDescriptor(globalThis, "zlib").get);
    console.log(JSON.stringify(out));
  `;
  const ret = spawnSync(Deno.execPath(), ["-e", code], {
    encoding: "utf8",
  });
  assertEquals(ret.stderr, "");
  assertEquals(
    JSON.parse(ret.stdout),
    [
      "function",
      false,
      "function",
      true,
      true,
      5,
      "function",
      7,
      true,
      "function",
      true,
      "function",
    ],
  );
  assertEquals(ret.status, 0);
});
