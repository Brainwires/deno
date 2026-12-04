// Copyright 2018-2026 the Deno authors. MIT license.

import * as net from "node:net";
import { assert, assertEquals } from "@std/assert";
import * as path from "@std/path";
import * as http from "node:http";
import * as dns from "node:dns";
import * as dnsPromises from "node:dns/promises";
import util from "node:util";
import console from "node:console";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);

Deno.test("[node/net] close event emits after error event - when host is not found", async () => {
  const socket = net.createConnection(27009, "doesnotexist");
  const events: ("error" | "close")[] = [];
  const errorEmitted = Promise.withResolvers<void>();
  const closeEmitted = Promise.withResolvers<void>();
  socket.once("error", () => {
    events.push("error");
    errorEmitted.resolve();
  });
  socket.once("close", () => {
    events.push("close");
    closeEmitted.resolve();
  });
  await Promise.all([errorEmitted.promise, closeEmitted.promise]);

  // `error` happens before `close`
  assertEquals(events, ["error", "close"]);
});

// Regression for https://github.com/denoland/deno/issues/33879. When a handle
// exposes `getAsyncId` borrowed from `TCP.prototype` (or any AsyncWrap-derived
// prototype) but isn't itself a real AsyncWrap, Node silently falls back to a
// fresh async id rather than throwing. The Deno op2 brand check throws
// `TypeError: expected AsyncWrap`, so `_getNewAsyncId` has to swallow that.
Deno.test("[node/net] Socket falls back when handle.getAsyncId has wrong receiver", () => {
  const { TCP } = require("internal/test/binding").internalBinding("tcp_wrap");
  const socket = new net.Socket({
    handle: {
      getAsyncId: TCP.prototype.getAsyncId,
    },
    readable: false,
    writable: false,
    // deno-lint-ignore no-explicit-any
  } as any);
  socket.destroy();
});

Deno.test("[node/net] close event emits after error event - when connection is refused", async () => {
  const socket = net.createConnection(27009, "127.0.0.1");
  const events: ("error" | "close")[] = [];
  const errorEmitted = Promise.withResolvers<void>();
  const closeEmitted = Promise.withResolvers<void>();
  socket.once("error", () => {
    events.push("error");
    errorEmitted.resolve();
  });
  socket.once("close", () => {
    events.push("close");
    closeEmitted.resolve();
  });
  await Promise.all([errorEmitted.promise, closeEmitted.promise]);

  // `error` happens before `close`
  assertEquals(events, ["error", "close"]);
});

// Regression for https://github.com/denoland/deno/issues/34729. The native
// TCPWrap must expose `setKeepAlive` so `socket.setKeepAlive()` toggles
// SO_KEEPALIVE on the underlying socket instead of silently no-op'ing.
// Libraries such as `tedious`/`mssql` enable keepalive right after connecting
// to keep tunneled connections alive; losing it surfaced as ECONNRESET.
Deno.test("[node/net] socket.setKeepAlive() reaches the handle", async () => {
  const server = net.createServer((socket) => {
    socket.end();
  });
  const listening = Promise.withResolvers<void>();
  server.listen(0, "127.0.0.1", () => listening.resolve());
  await listening.promise;
  const { port } = server.address() as net.AddressInfo;

  const done = Promise.withResolvers<void>();
  const socket = net.connect(port, "127.0.0.1", () => {
    // The handle backing a connected TCP socket must implement setKeepAlive.
    // deno-lint-ignore no-explicit-any
    assertEquals(typeof (socket as any)._handle.setKeepAlive, "function");
    // Must not throw and must return the socket for chaining (Node API).
    assertEquals(socket.setKeepAlive(true, 30000), socket);
    socket.setKeepAlive(false);
    socket.destroy();
    done.resolve();
  });
  await done.promise;
  server.close();
});

Deno.test("[node/net] the port is available immediately after close callback", async () => {
  const deferred = Promise.withResolvers<void>();

  // This simulates what get-port@5.1.1 does.
  const getAvailablePort = (port: number) =>
    new Promise((resolve, reject) => {
      const server = net.createServer();
      server.on("error", reject);
      server.listen({ port }, () => {
        // deno-lint-ignore no-explicit-any
        const { port } = server.address() as any;
        server.close(() => {
          resolve(port);
        });
      });
    });

  const port = await getAvailablePort(5555);

  const httpServer = http.createServer();
  httpServer.on("error", (e) => deferred.reject(e));
  httpServer.listen(port, () => {
    httpServer.close(() => deferred.resolve());
  });
  await deferred.promise;
});

Deno.test("[node/net] net.connect().unref() works", async () => {
  const ctl = new AbortController();
  const server = Deno.serve({
    signal: ctl.signal,
    port: 0, // any available port will do
    handler: () => new Response("hello"),
    onListen: async ({ port, hostname }) => {
      hostname = Deno.build.os === "windows" ? "localhost" : hostname;
      const { stdout, stderr } = await new Deno.Command(Deno.execPath(), {
        args: [
          "eval",
          `
            import * as net from "node:net";
            const socket = net.connect(${port}, "${hostname}", () => {
              console.log("connected");
              socket.unref();
              socket.on("data", (data) => data.toString());
              socket.write("GET / HTTP/1.1\\n\\n");
            });
          `,
        ],
        cwd: path.dirname(path.fromFileUrl(import.meta.url)),
      }).output();
      if (stderr.length > 0) {
        console.log(new TextDecoder().decode(stderr));
      }
      assertEquals(new TextDecoder().decode(stdout), "connected\n");
      ctl.abort();
    },
  });
  await server.finished;
});

Deno.test({
  name: "[node/net] throws permission error instead of unknown error",
  permissions: "none",
  fn: () => {
    try {
      const s = new net.Server();
      s.listen(3000);
    } catch (e) {
      assert(e instanceof Deno.errors.NotCapable);
    }
  },
});

Deno.test("[node/net] connection event has socket value", async () => {
  const deferred = Promise.withResolvers<void>();
  const deferred2 = Promise.withResolvers<void>();

  const server = net.createServer();
  server.on("error", deferred.reject);
  server.on("connection", (socket) => {
    assert(socket !== undefined);
    socket.end();
    server.close(() => {
      deferred.resolve();
    });
  });
  server.listen(async () => {
    // deno-lint-ignore no-explicit-any
    const { port } = server.address() as any;

    const conn = await Deno.connect({
      port,
      transport: "tcp",
    });

    for await (const _ of conn.readable) {
      //
    }

    deferred2.resolve();
  });

  await Promise.all([deferred.promise, deferred2.promise]);
});

/// We need to make sure that any shared buffers are never used concurrently by two reads.
// https://github.com/denoland/deno/issues/20188
Deno.test("[node/net] multiple Sockets should get correct server data", async () => {
  const socketCount = 9;

  class TestSocket {
    dataReceived: ReturnType<typeof Promise.withResolvers<void>> = Promise
      .withResolvers<void>();
    events: string[] = [];
    socket: net.Socket | undefined;
  }

  const finished = Promise.withResolvers<void>();
  const serverSocketsClosed: ReturnType<typeof Promise.withResolvers<void>>[] =
    [];
  const server = net.createServer();
  server.on("connection", (socket) => {
    assert(socket !== undefined);
    const i = serverSocketsClosed.push(Promise.withResolvers<void>());
    socket.on("data", (data) => {
      socket.write(new TextDecoder().decode(data));
    });
    socket.on("close", () => {
      serverSocketsClosed[i - 1].resolve();
    });
  });

  const sockets: TestSocket[] = [];
  for (let i = 0; i < socketCount; i++) {
    sockets[i] = new TestSocket();
  }

  server.listen(async () => {
    // deno-lint-ignore no-explicit-any
    const { port } = server.address() as any;

    for (let i = 0; i < socketCount; i++) {
      const socket = sockets[i].socket = net.createConnection(port);
      socket.on("data", (data) => {
        const count = sockets[i].events.length;
        sockets[i].events.push(new TextDecoder().decode(data));
        if (count === 0) {
          // Trigger an immediate second write
          sockets[i].socket?.write(`${i}`.repeat(3));
        } else {
          sockets[i].dataReceived.resolve();
        }
      });
    }

    for (let i = 0; i < socketCount; i++) {
      sockets[i].socket?.write(`${i}`.repeat(3));
    }

    await Promise.all(sockets.map((socket) => socket.dataReceived.promise));

    for (let i = 0; i < socketCount; i++) {
      sockets[i].socket?.end();
    }

    server.close(() => {
      finished.resolve();
    });
  });

  await finished.promise;
  await Promise.all(serverSocketsClosed.map(({ promise }) => promise));

  for (let i = 0; i < socketCount; i++) {
    assertEquals(sockets[i].events, [`${i}`.repeat(3), `${i}`.repeat(3)]);
  }
});

Deno.test("[node/net] BlockList doesn't leak resources", () => {
  const blockList = new net.BlockList();
  blockList.addAddress("1.1.1.1");
  assert(blockList.check("1.1.1.1"));
});

Deno.test("[node/net] BlockList stores large ranges compactly", () => {
  const blockList = new net.BlockList();
  blockList.addRange("0.0.0.0", "255.255.255.255");
  assert(blockList.check("1.2.3.4"));
  assert(blockList.check("::ffff:1.2.3.4", "ipv6"));
  assertEquals(blockList.rules, ["Range: IPv4 0.0.0.0-255.255.255.255"]);
});

Deno.test("[node/net] net.Server can listen on the same port immediately after it's closed", async () => {
  const serverClosed = Promise.withResolvers<void>();
  const server = net.createServer();
  server.on("error", (e) => {
    console.error(e);
  });
  server.listen(0, () => {
    // deno-lint-ignore no-explicit-any
    const { port } = server.address() as any;
    server.close();
    server.listen(port, () => {
      server.close(() => {
        serverClosed.resolve();
      });
    });
  });
  await serverClosed.promise;
});

Deno.test("dns.resolve with ttl", async () => {
  const d1 = Promise.withResolvers();
  dns.resolve4("www.example.com", { ttl: true }, (err, addresses) => {
    if (err) {
      d1.reject(err);
    } else {
      d1.resolve(addresses);
    }
  });
  // deno-lint-ignore no-explicit-any
  const ret1 = await d1.promise as any[];
  assert(ret1.length > 0);
  assert(typeof ret1[0].ttl === "number");

  const d2 = Promise.withResolvers();
  dns.resolve4("www.example.com", (err, addresses) => {
    if (err) {
      d2.reject(err);
    } else {
      d2.resolve(addresses);
    }
  });
  const ret2 = await d2.promise as string[];
  assert(ret2.length > 0);
  assert(typeof ret2[0] === "string");
});

Deno.test("[node/dns] dns.lookup (all=true) util promisify", async () => {
  const lookup = util.promisify(dns.lookup);
  const result = await lookup("localhost", { all: true });
  assert(Array.isArray(result));
  assert(typeof result[0].address === "string");
  assert(typeof result[0].family === "number");
});

Deno.test("[node/dns] resolve IPv6 addresses", async () => {
  const resolveResults = await dnsPromises.resolve("deno.land", "AAAA");
  for (const address of resolveResults) {
    await dnsPromises.lookup(address);
  }

  const resolve6Results = await dnsPromises.resolve6("deno.land");
  for (const address of resolve6Results) {
    await dnsPromises.lookup(address);
  }

  const resolve6ttlResults = await dnsPromises.resolve6("deno.land", {
    ttl: true,
  });
  for (const { address } of resolve6ttlResults) {
    await dnsPromises.lookup(address);
  }
});

Deno.test("[node/net] Socket.remoteFamily returns string", async () => {
  const deferred = Promise.withResolvers<void>();
  const server = net.createServer((socket) => {
    // Default-host listen() binds dual-stack, so IPv4 connections arrive
    // through the IPv6 socket as IPv4-mapped addresses with family "IPv6".
    assertEquals(typeof socket.remoteFamily, "string");
    socket.end();
    server.close(() => deferred.resolve());
  });
  server.listen(0, () => {
    const { port } = server.address() as net.AddressInfo;
    const client = net.createConnection(port, "127.0.0.1");
    client.on("end", () => client.destroy());
  });
  await deferred.promise;
});

Deno.test("[node/net] listen on :: with ipv6Only: false accepts IPv4 connections", async () => {
  const server = net.createServer((socket) => socket.end("ok"));
  const listening = Promise.withResolvers<void>();
  server.once("error", listening.reject);
  server.listen({ host: "::", port: 0, ipv6Only: false }, listening.resolve);
  await listening.promise;
  const { port } = server.address() as net.AddressInfo;

  try {
    for (const host of ["127.0.0.1", "::1"]) {
      const received = Promise.withResolvers<string>();
      const client = net.connect({ host, port });
      let data = "";
      client.setEncoding("utf8");
      client.on("data", (chunk) => data += chunk);
      client.on("end", () => received.resolve(data));
      client.on("error", received.reject);
      assertEquals(await received.promise, "ok", `connect via ${host}`);
    }
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

Deno.test("[node/net] listen on :: with ipv6Only: true leaves the IPv4 port free", async () => {
  const listen = (server: net.Server, options: net.ListenOptions) => {
    const listening = Promise.withResolvers<void>();
    server.once("error", listening.reject);
    server.listen(options, listening.resolve);
    return listening.promise;
  };
  const server6 = net.createServer();
  const server4 = net.createServer();
  await listen(server6, { host: "::", port: 0, ipv6Only: true });
  const { port } = server6.address() as net.AddressInfo;

  try {
    // Binding the same port on IPv4 only works if the IPv6 socket
    // has IPV6_V6ONLY set.
    await listen(server4, { host: "0.0.0.0", port });
  } finally {
    await new Promise((resolve) => server6.close(resolve));
    if (server4.listening) {
      await new Promise((resolve) => server4.close(resolve));
    }
  }
});

// A server listening with no host binds `::` dual-stack on every OS, as in
// Node, so clients reach it over IPv4 and IPv6 (DENEXT.md item 611). Windows
// used to bind 0.0.0.0 only, and a client to [::1] was refused.
Deno.test("[node/net] listen with no host accepts IPv4 and IPv6 clients", async () => {
  const server = net.createServer((socket) => socket.end("ok"));
  const listening = Promise.withResolvers<void>();
  server.once("error", listening.reject);
  server.listen(0, listening.resolve);
  await listening.promise;
  const { address, family, port } = server.address() as net.AddressInfo;
  assertEquals(address, "::");
  assertEquals(family, "IPv6");

  try {
    for (const host of ["127.0.0.1", "::1"]) {
      const received = Promise.withResolvers<string>();
      const client = net.connect({ host, port });
      let data = "";
      client.setEncoding("utf8");
      client.on("data", (chunk) => data += chunk);
      client.on("end", () => received.resolve(data));
      client.on("error", received.reject);
      assertEquals(await received.promise, "ok", `connect via ${host}`);
    }
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

// A local IPC path: a named pipe on Windows, a Unix socket elsewhere
// (DENEXT.md item 464). More clients than libuv's four pending instances
// stay connected at once, and the server still accepts the next one: the
// pipe's instance limit used to be 4, after which it never accepted again.
Deno.test("[node/net] a path server keeps accepting past four open connections", async () => {
  const dir = Deno.build.os === "windows"
    ? undefined
    : await Deno.makeTempDir();
  const ipcPath = Deno.build.os === "windows"
    ? `\\\\.\\pipe\\deno-test-${crypto.randomUUID()}`
    : path.join(dir!, "s.sock");
  const server = net.createServer((socket) => {
    socket.on("error", () => {});
    socket.on("data", (chunk) => socket.write(chunk));
  });
  const listening = Promise.withResolvers<void>();
  server.once("error", listening.reject);
  server.listen(ipcPath, listening.resolve);
  await listening.promise;

  const clients: net.Socket[] = [];
  const echo = (id: number) => {
    const done = Promise.withResolvers<void>();
    const client = net.connect(ipcPath);
    clients.push(client);
    client.once("error", done.reject);
    client.once("connect", () => client.write(`hello ${id}`));
    client.once("data", (chunk) => {
      assertEquals(String(chunk), `hello ${id}`);
      done.resolve();
    });
    return done.promise;
  };
  try {
    // Ten at once, all held open...
    await Promise.all(Array.from({ length: 10 }, (_, i) => echo(i)));
    // ...and one more after them.
    await echo(10);
    assertEquals(clients.length, 11);
  } finally {
    for (const client of clients) client.destroy();
    await new Promise((resolve) => server.close(resolve));
    if (dir) await Deno.remove(dir, { recursive: true });
  }
});

// A server socket on a local IPC path that calls end() while its client
// says nothing: the client reads EOF and both sockets close (DENEXT.md item
// 535). A Windows named pipe has no half-close; as libuv does, the end that
// shut down closes the pipe once the peer has been quiet for 50 ms. Before,
// the pipe stayed open and neither side ever saw the end.
Deno.test("[node/net] a path socket's end() reaches a quiet peer as EOF", async () => {
  const dir = Deno.build.os === "windows"
    ? undefined
    : await Deno.makeTempDir();
  const ipcPath = Deno.build.os === "windows"
    ? `\\\\.\\pipe\\deno-test-${crypto.randomUUID()}`
    : path.join(dir!, "s.sock");
  const serverSideClosed = Promise.withResolvers<void>();
  const server = net.createServer((socket) => {
    socket.on("error", serverSideClosed.reject);
    socket.on("close", () => serverSideClosed.resolve());
    socket.end("bye");
    server.close();
  });
  const listening = Promise.withResolvers<void>();
  server.once("error", listening.reject);
  server.listen(ipcPath, listening.resolve);
  await listening.promise;

  const clientClosed = Promise.withResolvers<string>();
  const client = net.connect(ipcPath);
  let received = "";
  client.setEncoding("utf8");
  client.on("data", (chunk) => received += chunk);
  client.on("error", clientClosed.reject);
  client.on("close", () => clientClosed.resolve(received));
  const timeout = setTimeout(() => {
    clientClosed.reject(new Error("the client never read EOF"));
    serverSideClosed.reject(new Error("the server socket never closed"));
  }, 10_000);
  try {
    assertEquals(await clientClosed.promise, "bye");
    await serverSideClosed.promise;
  } finally {
    clearTimeout(timeout);
    client.destroy();
    if (dir) await Deno.remove(dir, { recursive: true });
  }
});

// A Windows named pipe has one owner (DENEXT.md item 499): the first
// instance is created with FILE_FLAG_FIRST_PIPE_INSTANCE, so a second server
// on a name that is already served fails with EADDRINUSE instead of becoming
// one more instance of that pipe, and the first server keeps its clients.
Deno.test({
  name:
    "[node/net] a second server on a served named pipe fails with EADDRINUSE",
  ignore: Deno.build.os !== "windows",
}, async () => {
  const ipcPath = `\\\\.\\pipe\\deno-test-${crypto.randomUUID()}`;
  const first = net.createServer((socket) => {
    socket.on("error", () => {});
    socket.on("data", (chunk) => socket.write(chunk));
  });
  const listening = Promise.withResolvers<void>();
  first.once("error", listening.reject);
  first.listen(ipcPath, listening.resolve);
  await listening.promise;

  const second = net.createServer(() => {
    throw new Error("the second server must never get a connection");
  });
  const clients: net.Socket[] = [];
  const echo = (text: string) => {
    const done = Promise.withResolvers<void>();
    const client = net.connect(ipcPath);
    clients.push(client);
    client.once("error", done.reject);
    client.once("connect", () => client.write(text));
    client.once("data", (chunk) => {
      assertEquals(String(chunk), text);
      done.resolve();
    });
    return done.promise;
  };
  try {
    const refused = Promise.withResolvers<NodeJS.ErrnoException>();
    second.once("error", refused.resolve);
    second.once(
      "listening",
      () => refused.reject(new Error("the second listen succeeded")),
    );
    second.listen(ipcPath);
    const err = await refused.promise;
    assertEquals(err.code, "EADDRINUSE");
    assertEquals(second.listening, false);

    // The first server still answers, before and after its first accept
    // (the accept creates the pipe's next instance).
    await echo("one");
    await echo("two");
  } finally {
    for (const client of clients) client.destroy();
    await new Promise((resolve) => first.close(resolve));
  }
});

// A pipe client can verify its server's user (DENEXT.md item 554): the
// connected socket names the process that serves the pipe, the account that
// process runs as and the pipe's owner, next to this process's own account.
// The lookups themselves, and what a failed one answers, are checked in
// libs/core/uv_compat/pipe_security.rs.
Deno.test({
  name:
    "[node/net] Deno.pipeServerIdentity names a named pipe's server as this process and user",
  ignore: Deno.build.os !== "windows",
}, async () => {
  const ipcPath = `\\\\.\\pipe\\deno-test-${crypto.randomUUID()}`;
  const accepted = Promise.withResolvers<net.Socket>();
  const server = net.createServer((socket) => {
    socket.on("error", () => {});
    accepted.resolve(socket);
  });
  const listening = Promise.withResolvers<void>();
  server.once("error", listening.reject);
  server.listen(ipcPath, listening.resolve);
  await listening.promise;

  const client = net.connect(ipcPath);
  try {
    const connected = Promise.withResolvers<void>();
    client.once("error", connected.reject);
    client.once("connect", connected.resolve);
    await connected.promise;

    const identity = Deno.pipeServerIdentity(client);
    assert(identity !== null);
    assertEquals(identity.pid, Deno.pid);
    assert(
      /^S-1-5-\d+(-\d+)*$/.test(identity.currentUserSid ?? ""),
      `${identity.currentUserSid}`,
    );
    assertEquals(identity.userSid, identity.currentUserSid);
    assertEquals(identity.ownerSid, identity.currentUserSid);
    assertEquals(Object.keys(identity).sort(), [
      "currentUserSid",
      "ownerSid",
      "pid",
      "userSid",
    ]);

    // The server's end of the connection has no pipe server.
    assertEquals(Deno.pipeServerIdentity(await accepted.promise), null);
  } finally {
    client.destroy();
    await new Promise((resolve) => server.close(resolve));
  }
  // A destroyed socket has no handle left to ask.
  assertEquals(Deno.pipeServerIdentity(client), null);
});

Deno.test("[node/net] Deno.pipeServerIdentity is null for what is not a Windows named pipe client", async () => {
  // @ts-expect-error not an object
  assertEquals(Deno.pipeServerIdentity(undefined), null);
  assertEquals(Deno.pipeServerIdentity({}), null);
  assertEquals(Deno.pipeServerIdentity({ _handle: {} }), null);
  assertEquals(Deno.pipeServerIdentity(new net.Socket()), null);

  // A TCP connection.
  const tcp = net.createServer((socket) => socket.on("error", () => {}));
  await new Promise<void>((resolve) => tcp.listen(0, "127.0.0.1", resolve));
  const { port } = tcp.address() as net.AddressInfo;
  const tcpClient = net.connect(port, "127.0.0.1");
  try {
    await new Promise<void>((resolve, reject) => {
      tcpClient.once("error", reject);
      tcpClient.once("connect", resolve);
    });
    assertEquals(Deno.pipeServerIdentity(tcpClient), null);
  } finally {
    tcpClient.destroy();
    await new Promise((resolve) => tcp.close(resolve));
  }

  // A Unix socket: its file's permissions say who may connect.
  if (Deno.build.os === "windows") return;
  const dir = await Deno.makeTempDir();
  const unix = net.createServer((socket) => socket.on("error", () => {}));
  try {
    const ipcPath = path.join(dir, "s.sock");
    await new Promise<void>((resolve) => unix.listen(ipcPath, resolve));
    const unixClient = net.connect(ipcPath);
    try {
      await new Promise<void>((resolve, reject) => {
        unixClient.once("error", reject);
        unixClient.once("connect", resolve);
      });
      assertEquals(Deno.pipeServerIdentity(unixClient), null);
    } finally {
      unixClient.destroy();
    }
  } finally {
    await new Promise((resolve) => unix.close(resolve));
    await Deno.remove(dir, { recursive: true });
  }
});

// `readableAll` / `writableAll` change who may open the path (a mode on a
// Unix socket, an ACE for Everyone on a Windows named pipe; item 499). The
// server listens and serves its own account either way; what the pipe's
// DACL then holds is checked in libs/core/uv_compat/pipe_security.rs.
Deno.test("[node/net] a path server listens with readableAll and writableAll", async () => {
  const dir = Deno.build.os === "windows"
    ? undefined
    : await Deno.makeTempDir();
  const options = [
    { readableAll: true },
    { writableAll: true },
    { readableAll: true, writableAll: true },
  ];
  try {
    for (const [i, option] of options.entries()) {
      const ipcPath = Deno.build.os === "windows"
        ? `\\\\.\\pipe\\deno-test-${crypto.randomUUID()}`
        : path.join(dir!, `s${i}.sock`);
      const server = net.createServer((socket) => {
        socket.on("error", () => {});
        socket.on("data", (chunk) => socket.write(chunk));
      });
      const listening = Promise.withResolvers<void>();
      server.once("error", listening.reject);
      server.listen({ path: ipcPath, ...option }, listening.resolve);
      await listening.promise;
      const client = net.connect(ipcPath);
      try {
        const echoed = Promise.withResolvers<string>();
        client.once("error", echoed.reject);
        client.once("connect", () => client.write("hello"));
        client.once("data", (chunk) => echoed.resolve(String(chunk)));
        assertEquals(await echoed.promise, "hello");
      } finally {
        client.destroy();
        await new Promise((resolve) => server.close(resolve));
      }
    }
  } finally {
    if (dir) await Deno.remove(dir, { recursive: true });
  }
});

// denext: `net.Socket({ fd: pipe.fd })` on a bound pipe opens the descriptor
// in a second handle (Node's test-net-connect-options-fd). Both handles
// report the number, but only the socket's owns it: closing the first handle
// must neither close the descriptor under the socket, nor, once the socket
// has closed it, close whatever was given the number since.
Deno.test({
  name: "[node/net] a bound pipe whose fd a socket opened no longer owns it",
  ignore: Deno.build.os === "windows",
  async fn() {
    const { Pipe, constants } = require("internal/test/binding")
      .internalBinding("pipe_wrap");
    const fs = require("node:fs");
    // A short directory: a unix socket path is at most ~100 bytes.
    const dir = await Deno.makeTempDir({ dir: "/tmp", prefix: "nfd" });
    const serverPath = path.join(dir, "s");
    const server = net.createServer((socket) => socket.pipe(socket));
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(serverPath, resolve);
    });

    const open = async (name: string) => {
      const handle = new Pipe(constants.SOCKET);
      assert(handle.bind(path.join(dir, name)) >= 0);
      const fd: number = handle.fd;
      assert(fd > 2);
      const socket = new net.Socket({ fd, readable: true, writable: true });
      await new Promise<void>((resolve, reject) => {
        socket.once("error", reject);
        socket.connect({ path: serverPath }, resolve);
      });
      // deno-lint-ignore no-explicit-any
      assertEquals((socket as any)._handle.fd, fd);
      assertEquals(handle.fd, fd);
      return { handle, socket, fd };
    };
    const echo = (socket: net.Socket, text: string) =>
      new Promise<string>((resolve, reject) => {
        // A socket whose descriptor was closed under it never answers.
        const timer = setTimeout(
          () => reject(new Error("no echo: the socket lost its descriptor")),
          10_000,
        );
        socket.once("error", reject);
        socket.once("data", (chunk) => {
          clearTimeout(timer);
          resolve(String(chunk));
        });
        socket.write(text);
      });
    const closed = (socket: net.Socket) =>
      new Promise<void>((resolve) => {
        socket.once("close", () => resolve());
        socket.destroy();
      });

    try {
      for (let round = 0; round < 10; round++) {
        // The first handle is closed while the socket is in use.
        const a = await open(`a${round}`);
        a.handle.close();
        assertEquals(await echo(a.socket, `ping ${round}`), `ping ${round}`);
        await closed(a.socket);

        // The socket closes first and the number goes to a file.
        const b = await open(`b${round}`);
        await closed(b.socket);
        const files: number[] = [];
        while (files.length < 16 && files.at(-1) !== b.fd) {
          files.push(fs.openSync(serverPath + ".txt", "a+"));
        }
        b.handle.close();
        for (const file of files) {
          // Throws EBADF if the handle closed a number it no longer owns.
          fs.fstatSync(file);
          fs.closeSync(file);
        }
      }
    } finally {
      await new Promise((resolve) => server.close(resolve));
      await Deno.remove(dir, { recursive: true });
    }
  },
});

// Happy eyeballs (`autoSelectFamily`): a connect the stack refuses at once is
// the attempt's synchronous result, as libuv returns it from
// `uv_tcp_connect`, so the next address is tried in order however late the
// process gets the CPU back. It used to arrive on a later loop turn, behind
// the attempt timer, and was reported as a timeout. TCP to a multicast address
// is refused at once on Linux and macOS (EAFNOSUPPORT / ENETUNREACH).
Deno.test({
  name:
    "[node/net] autoSelectFamily: an attempt refused at once fails before its attempt timer",
  ignore: Deno.build.os === "windows",
}, async () => {
  const closed = net.createServer();
  await new Promise<void>((resolve) => closed.listen(0, "127.0.0.1", resolve));
  const { port } = closed.address() as net.AddressInfo;
  await new Promise((resolve) => closed.close(resolve));

  const events: string[] = [];
  const done = Promise.withResolvers<void>();
  const socket = net.createConnection({
    host: "example.org",
    port,
    // Answers from the check phase (after I/O), so the first attempt's
    // connect is next polled after the timers phase of the next tick, where
    // the attempt timer is due once the loop has been blocked past it.
    // deno-lint-ignore no-explicit-any
    lookup: ((_host: string, _opts: unknown, cb: any) =>
      setImmediate(() =>
        cb(null, [
          { address: "224.0.0.1", family: 4 },
          { address: "127.0.0.1", family: 4 },
        ])
      )) as unknown as net.LookupFunction,
    autoSelectFamily: true,
    autoSelectFamilyAttemptTimeout: 10,
  });
  socket.on("connectionAttempt", (address) => {
    events.push(`attempt ${address}`);
    if (address === "224.0.0.1") {
      // Block the loop past the attempt timer before any I/O is polled.
      process.nextTick(() => {
        const until = performance.now() + 50;
        while (performance.now() < until) {
          // busy
        }
      });
    }
  });
  socket.on("connectionAttemptFailed", (address) => {
    events.push(`failed ${address}`);
  });
  socket.on("connectionAttemptTimeout", (address) => {
    events.push(`timeout ${address}`);
  });
  socket.on("error", () => done.resolve());
  socket.on("connect", () => done.resolve());
  await done.promise;
  socket.destroy();
  assertEquals(events, [
    "attempt 224.0.0.1",
    "failed 224.0.0.1",
    "attempt 127.0.0.1",
    "failed 127.0.0.1",
  ]);
});
