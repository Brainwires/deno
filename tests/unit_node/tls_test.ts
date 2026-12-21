// Copyright 2018-2026 the Deno authors. MIT license.

import {
  assert,
  assertEquals,
  assertMatch,
  assertStringIncludes,
  assertThrows,
} from "@std/assert";
import { deadline } from "@std/async/deadline";
import { delay } from "@std/async/delay";
import { dirname, fromFileUrl, join } from "@std/path";
import * as tls from "node:tls";
import * as net from "node:net";
import * as stream from "node:stream";
import { setImmediate } from "node:timers";
import { Buffer } from "node:buffer";
import process from "node:process";
import { execCode } from "../unit/test_util.ts";

const tlsTestdataDir = fromFileUrl(
  new URL("../testdata/tls", import.meta.url),
);
const key = Deno.readTextFileSync(join(tlsTestdataDir, "localhost.key"));
const cert = Deno.readTextFileSync(join(tlsTestdataDir, "localhost.crt"));
const rootCaCert = Deno.readTextFileSync(join(tlsTestdataDir, "RootCA.pem"));

// Regression test for https://github.com/denoland/deno/issues/30724
// TLS over a back-to-back Duplex pair (like native-duplexpair used by
// tedious/mssql) previously panicked with "RefCell already borrowed"
// because encOut synchronously wrote to the paired stream, re-entering
// the same CppGC RefCell.
Deno.test("tls over js-backed duplex pair does not panic", async () => {
  const server = tls.createServer({ cert, key }, (socket) => {
    socket.on("error", () => {});
    socket.write("hello from server");
    socket.end();
  });

  const { promise: listening, resolve: resolveListening } = Promise
    .withResolvers<void>();
  server.listen(0, () => resolveListening());
  await listening;
  const { port } = server.address() as net.AddressInfo;

  // Raw TCP connection to the TLS server.
  const rawSocket = net.connect(port, "localhost");
  const { promise: connected, resolve: resolveConnected } = Promise
    .withResolvers<void>();
  rawSocket.on("connect", () => resolveConnected());
  await connected;

  // Wrap rawSocket in a plain Duplex (NOT a net.Socket) to trigger
  // JSStreamSocket in _tls_wrap.js, mimicking tedious/mssql TLS-over-TDS.
  const wrapper = new stream.Duplex({
    read() {},
    write(
      chunk: Uint8Array,
      _enc: string,
      cb: (err?: Error | null) => void,
    ) {
      if (rawSocket.destroyed) {
        cb();
        return;
      }
      rawSocket.write(chunk, cb);
    },
  });
  rawSocket.on("data", (d: Uint8Array) => wrapper.push(d));
  rawSocket.on("end", () => wrapper.push(null));

  const tlsSocket = tls.connect({
    socket: wrapper as net.Socket,
    rejectUnauthorized: false,
  });

  const received = await new Promise<string>((resolve, reject) => {
    let data = "";
    tlsSocket.on("error", reject);
    tlsSocket.on("data", (chunk: Uint8Array) => {
      data += chunk.toString();
    });
    tlsSocket.on("end", () => resolve(data));
  });

  assertEquals(received, "hello from server");

  tlsSocket.destroy();
  rawSocket.destroy();
  server.close();
});

// Back-to-back Duplex pair (mimics native-duplexpair used by tedious/mssql):
// bytes written to one end surface as "data" on the other. A TLSSocket over
// one end (a plain Duplex, not a net.Socket) takes the JSStreamSocket path.
function backToBackDuplexPair() {
  const socket1 = new stream.Duplex({
    read() {},
    write(chunk: Uint8Array, _enc: string, cb: () => void) {
      socket2.push(chunk);
      cb();
    },
    final(cb: () => void) {
      socket2.push(null);
      cb();
    },
  });
  const socket2 = new stream.Duplex({
    read() {},
    write(chunk: Uint8Array, _enc: string, cb: () => void) {
      socket1.push(chunk);
      cb();
    },
    final(cb: () => void) {
      socket1.push(null);
      cb();
    },
  });
  return { socket1, socket2 };
}

// Wrap a raw socket's transport in a TLSSocket that runs over a back-to-back
// Duplex pair (the JSStreamSocket path). Both peers in the tests below use this
// so close_notify propagation is actually exercised: a native peer would still
// observe the TCP FIN even when the close_notify is dropped, hiding the bug.
function wrapJsBackedTls(
  raw: net.Socket,
  // deno-lint-ignore no-explicit-any
  options: any,
): tls.TLSSocket {
  const { socket1, socket2 } = backToBackDuplexPair();
  raw.pipe(socket2);
  socket2.pipe(raw);
  raw.on("error", () => {});
  const sock = options.isServer
    ? new tls.TLSSocket(socket1 as net.Socket, options)
    : tls.connect({ socket: socket1 as net.Socket, ...options });
  sock.on("error", () => {});
  return sock;
}

// Regression test: a server-side TLSSocket over a JS-backed Duplex pair
// (JSStreamSocket path, like tedious/mssql TLS-over-TDS) must send the TLS
// close_notify and end the underlying stream when `.end()` is called. Otherwise
// the peer never observes EOF and hangs (surfaces in tedious/Prisma as
// "Connection lost - socket hang up"). Covered under TLS 1.2 (what tedious/MSSQL
// negotiates) and the default TLS 1.3.
for (const maxVersion of ["TLSv1.2", "TLSv1.3"] as const) {
  Deno.test(
    `tls js-backed duplex server propagates close_notify on end() (${maxVersion})`,
    async () => {
      const { promise, resolve, reject } = Promise.withResolvers<string>();
      let serverTls: tls.TLSSocket | undefined;
      let serverRaw: net.Socket | undefined;
      let clientTls: tls.TLSSocket | undefined;
      let clientRaw: net.Socket | undefined;

      const server = net.createServer((raw: net.Socket) => {
        serverRaw = raw;
        serverTls = wrapJsBackedTls(raw, {
          isServer: true,
          key,
          cert,
          maxVersion,
        });
        serverTls.on("secure", () => {
          serverTls!.write("hello from server");
          // Close on a later tick, so the connection is idle when `.end()` runs
          // (the pooled-connection pattern). Ending synchronously here would let
          // the close_notify ride the write's flush and mask the bug.
          setImmediate(() => serverTls!.end());
        });
      });

      server.listen(0, () => {
        const { port } = server.address() as net.AddressInfo;
        clientRaw = net.connect(port, "localhost", () => {
          clientTls = wrapJsBackedTls(clientRaw!, {
            servername: "localhost",
            rejectUnauthorized: false,
            maxVersion,
          });
          let data = "";
          clientTls.on("data", (chunk: Uint8Array) => {
            data += chunk.toString();
          });
          // If close_notify/EOF is not propagated, "end" never fires and the
          // deadline below fails the test fast instead of hanging.
          clientTls.on("end", () => resolve(data));
        });
        clientRaw.on("error", reject);
      });

      const received = await deadline(promise, 10_000);
      assertEquals(received, "hello from server");
      clientTls?.destroy();
      serverTls?.destroy();
      clientRaw?.destroy();
      serverRaw?.destroy();
      server.close();
    },
  );
}

// Symmetric to the above: a client-side TLSSocket over a JS-backed Duplex pair
// must also propagate close_notify/EOF on `.end()` so the peer sees the end.
for (const maxVersion of ["TLSv1.2", "TLSv1.3"] as const) {
  Deno.test(
    `tls js-backed duplex client propagates close_notify on end() (${maxVersion})`,
    async () => {
      const { promise, resolve, reject } = Promise.withResolvers<void>();
      let serverTls: tls.TLSSocket | undefined;
      let serverRaw: net.Socket | undefined;
      let clientTls: tls.TLSSocket | undefined;
      let clientRaw: net.Socket | undefined;

      const server = net.createServer((raw: net.Socket) => {
        serverRaw = raw;
        serverTls = wrapJsBackedTls(raw, {
          isServer: true,
          key,
          cert,
          maxVersion,
        });
        serverTls.resume();
        // The client's close_notify/EOF must surface here as "end".
        serverTls.on("end", () => resolve());
      });

      server.listen(0, () => {
        const { port } = server.address() as net.AddressInfo;
        clientRaw = net.connect(port, "localhost", () => {
          clientTls = wrapJsBackedTls(clientRaw!, {
            servername: "localhost",
            rejectUnauthorized: false,
            maxVersion,
          });
          clientTls.on("secureConnect", () => {
            clientTls!.write("hello from client");
            // Close on a later tick (idle connection); see the server-side test.
            setImmediate(() => clientTls!.end());
          });
        });
        clientRaw.on("error", reject);
      });

      await deadline(promise, 10_000);
      clientTls?.destroy();
      serverTls?.destroy();
      clientRaw?.destroy();
      serverRaw?.destroy();
      server.close();
    },
  );
}

// `.end()` called before the handshake completes: the native shutdown defers
// the close_notify until the handshake finishes, so the underlying stream must
// only be ended afterwards. Ending it eagerly would tear the transport down
// mid-handshake and the peer would never see EOF.
for (const maxVersion of ["TLSv1.2", "TLSv1.3"] as const) {
  Deno.test(
    `tls js-backed duplex client end() during handshake still sends close_notify (${maxVersion})`,
    async () => {
      const { promise, resolve, reject } = Promise.withResolvers<void>();
      let sawSecure = false;
      let serverTls: tls.TLSSocket | undefined;
      let serverRaw: net.Socket | undefined;
      let clientTls: tls.TLSSocket | undefined;
      let clientRaw: net.Socket | undefined;

      const server = net.createServer((raw: net.Socket) => {
        serverRaw = raw;
        serverTls = wrapJsBackedTls(raw, {
          isServer: true,
          key,
          cert,
          maxVersion,
        });
        serverTls.resume();
        // Reached only if the handshake completed and the deferred close_notify
        // was produced and flushed (not if the transport was torn down early).
        serverTls.on("end", () => resolve());
      });

      server.listen(0, () => {
        const { port } = server.address() as net.AddressInfo;
        clientRaw = net.connect(port, "localhost", () => {
          clientTls = wrapJsBackedTls(clientRaw!, {
            servername: "localhost",
            rejectUnauthorized: false,
            maxVersion,
          });
          clientTls.on("secureConnect", () => {
            sawSecure = true;
          });
          // Ends before the handshake can complete, exercising the deferred path.
          clientTls.end();
        });
        clientRaw.on("error", reject);
      });

      await deadline(promise, 10_000);
      assert(sawSecure, "handshake should complete before EOF is propagated");
      clientTls?.destroy();
      serverTls?.destroy();
      clientRaw?.destroy();
      serverRaw?.destroy();
      server.close();
    },
  );
}

for (
  const [alpnServer, alpnClient, expected] of [
    [["a", "b"], ["a"], ["a"]],
    [["a", "b"], ["b"], ["b"]],
    [["a", "b"], ["a", "b"], ["a"]],
    [["a", "b"], [], []],
    [[], ["a", "b"], []],
  ]
) {
  Deno.test(`tls.connect sends correct ALPN: '${alpnServer}' + '${alpnClient}' = '${expected}'`, async () => {
    const listener = Deno.listenTls({
      port: 0,
      key,
      cert,
      alpnProtocols: alpnServer,
    });
    const outgoing = tls.connect({
      host: "localhost",
      port: listener.addr.port,
      ALPNProtocols: alpnClient,
      secureContext: {
        ca: rootCaCert,
        // deno-lint-ignore no-explicit-any
      } as any,
    });

    const conn = await listener.accept();
    const handshake = await conn.handshake();
    assertEquals(handshake.alpnProtocol, expected[0] || null);
    conn.close();
    outgoing.destroy();
    listener.close();
    await new Promise((resolve) => outgoing.on("close", resolve));
  });
}

Deno.test("tls.connect makes tls connection", async () => {
  const ctl = new AbortController();
  let port;
  const serve = Deno.serve({
    port: 0,
    key,
    cert,
    signal: ctl.signal,
    onListen: (listen) => port = listen.port,
  }, () => new Response("hello"));

  await delay(200);

  const conn = tls.connect({
    port,
    secureContext: {
      ca: rootCaCert,
      // deno-lint-ignore no-explicit-any
    } as any,
  });
  conn.write(`GET / HTTP/1.1
Host: localhost
Connection: close

`);
  const chunk = Promise.withResolvers<Uint8Array>();
  conn.on("data", (received) => {
    conn.destroy();
    ctl.abort();
    chunk.resolve(received);
  });

  await serve.finished;

  const text = new TextDecoder().decode(await chunk.promise);
  const bodyText = text.split("\r\n\r\n").at(-1)?.trim();
  assertEquals(bodyText, "hello");
});

// https://github.com/denoland/deno/pull/20120
Deno.test("tls.connect mid-read tcp->tls upgrade", async () => {
  const { promise, resolve } = Promise.withResolvers<void>();
  const ctl = new AbortController();
  const serve = Deno.serve({
    port: 0,
    key,
    cert,
    signal: ctl.signal,
  }, () => new Response("hello"));

  await delay(200);

  const conn = tls.connect({
    host: "localhost",
    port: serve.addr.port,
    secureContext: {
      ca: rootCaCert,
      // deno-lint-ignore no-explicit-any
    } as any,
  });

  conn.setEncoding("utf8");
  conn.write(`GET / HTTP/1.1\nHost: www.google.com\n\n`);

  conn.on("data", (_) => {
    conn.destroy();
    ctl.abort();
  });
  conn.on("close", resolve);

  await serve.finished;
  await promise;
});

Deno.test(
  { name: "tls.connect after-read tls upgrade" },
  async () => {
    const { promise, resolve } = Promise.withResolvers<void>();
    const ctl = new AbortController();
    const serve = Deno.serve({
      port: 0,
      key,
      cert,
      signal: ctl.signal,
    }, () => new Response("hello"));

    await delay(200);

    const socket = net.connect({
      host: "localhost",
      port: serve.addr.port,
    });
    socket.on("connect", () => {
      socket.on("data", () => {});
      socket.on("close", resolve);

      socket.removeAllListeners("data");

      const conn = tls.connect({
        host: "localhost",
        port: serve.addr.port,
        socket,
        secureContext: {
          ca: rootCaCert,
          key: null,
          cert: null,
          // deno-lint-ignore no-explicit-any
        } as any,
      });

      conn.setEncoding("utf8");
      conn.write(`GET / HTTP/1.1\nHost: www.google.com\n\n`);

      conn.on("data", (e) => {
        assertStringIncludes(e, "hello");
        conn.destroy();
        ctl.abort();
      });
    });

    await serve.finished;
    await promise;
  },
);

Deno.test("tls.createServer creates a TLS server", async () => {
  const deferred = Promise.withResolvers<void>();
  const server = tls.createServer(
    // deno-lint-ignore no-explicit-any
    { host: "0.0.0.0", key, cert } as any,
    (socket: net.Socket) => {
      socket.write("welcome!\n");
      socket.setEncoding("utf8");
      socket.pipe(socket).on("data", (data) => {
        if (data.toString().trim() === "goodbye") {
          socket.destroy();
        }
      });
      socket.on("close", () => deferred.resolve());
    },
  );
  server.listen(0, async () => {
    const tcpConn = await Deno.connect({
      // deno-lint-ignore no-explicit-any
      port: (server.address() as any).port,
    });
    const conn = await Deno.startTls(tcpConn, {
      hostname: "localhost",
      caCerts: [rootCaCert],
    });

    const buf = new Uint8Array(100);
    await conn.read(buf);
    let text: string;
    text = new TextDecoder().decode(buf);
    assertEquals(text.replaceAll("\0", ""), "welcome!\n");
    buf.fill(0);

    await conn.write(new TextEncoder().encode("hey\n"));
    await conn.read(buf);
    text = new TextDecoder().decode(buf);
    assertEquals(text.replaceAll("\0", ""), "hey\n");
    buf.fill(0);

    await conn.write(new TextEncoder().encode("goodbye\n"));
    await conn.read(buf);
    text = new TextDecoder().decode(buf);
    assertEquals(text.replaceAll("\0", ""), "goodbye\n");

    conn.close();
    server.close();
  });
  await deferred.promise;
  await new Promise<void>((resolve) => server.on("close", resolve));
});

Deno.test("TLSSocket can construct without options", () => {
  // deno-lint-ignore no-explicit-any
  new tls.TLSSocket(new stream.PassThrough() as any);
});

// Regression test for https://github.com/denoland/deno/issues/33743
// `setServername` must throw with Node's `code` property set, not a plain
// `TypeError`/`Error`.
Deno.test("TLSSocket.setServername - throws ERR_INVALID_ARG_TYPE for non-string", () => {
  // deno-lint-ignore no-explicit-any
  const sock: any = new tls.TLSSocket(new stream.PassThrough() as any);
  const err = assertThrows(() => sock.setServername(123), TypeError);
  assertEquals((err as { code?: string }).code, "ERR_INVALID_ARG_TYPE");
});

Deno.test("TLSSocket.setServername - throws ERR_TLS_SNI_FROM_SERVER on server-side socket", () => {
  // deno-lint-ignore no-explicit-any
  const sock: any = new tls.TLSSocket(new stream.PassThrough() as any, {
    isServer: true,
  });
  const err = assertThrows(() => sock.setServername("example.com"));
  assertEquals((err as { code?: string }).code, "ERR_TLS_SNI_FROM_SERVER");
});

Deno.test("tls.connect() throws InvalidData when there's error in certificate", async () => {
  // Uses execCode to avoid `--unsafely-ignore-certificate-errors` option applied
  const [status, output] = await execCode(`
    import tls from "node:tls";
    const conn = tls.connect({
      host: "localhost",
      port: 4557,
    });

    conn.on("error", (err) => {
      console.log(err);
    });
  `);

  assertEquals(status, 0);
  assertStringIncludes(
    output,
    "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  );
});

Deno.test("tls.rootCertificates is not empty", () => {
  assert(tls.rootCertificates.length > 0);
  assert(Object.isFrozen(tls.rootCertificates));
  assert(tls.rootCertificates instanceof Array);
  assert(tls.rootCertificates.every((cert) => typeof cert === "string"));
  assertThrows(() => {
    (tls.rootCertificates as string[]).push("new cert");
  }, TypeError);
});

Deno.test("TLSSocket.alpnProtocol is set for client", async () => {
  const listener = Deno.listenTls({
    hostname: "::1",
    port: 0,
    key,
    cert,
    alpnProtocols: ["a"],
  });
  const outgoing = tls.connect({
    host: "::1",
    servername: "localhost",
    port: listener.addr.port,
    ALPNProtocols: ["a"],
    secureContext: {
      ca: rootCaCert,
      // deno-lint-ignore no-explicit-any
    } as any,
  });

  const conn = await listener.accept();
  const handshake = await conn.handshake();
  assertEquals(handshake.alpnProtocol, "a");
  conn.close();
  outgoing.destroy();
  listener.close();
  await new Promise((resolve) => outgoing.on("close", resolve));
});

Deno.test({ name: "tls connect upgrade tcp" }, async () => {
  const { promise, resolve } = Promise.withResolvers<void>();

  const socket = new net.Socket();
  socket.connect(443, "google.com");
  socket.on("connect", () => {
    const secure = tls.connect({ socket });
    secure.on("secureConnect", () => resolve());
  });

  await promise;
  socket.destroy();
});

Deno.test("tlssocket._handle._parentWrap is set", () => {
  // Note: This feature is used in popular 'http2-wrapper' module
  // https://github.com/szmarczak/http2-wrapper/blob/51eeaf59ff9344fb192b092241bfda8506983620/source/utils/js-stream-socket.js#L6
  const parentWrap =
    // deno-lint-ignore no-explicit-any
    ((new tls.TLSSocket(new stream.PassThrough() as any, {}) as any)
      // deno-lint-ignore no-explicit-any
      ._handle as any)!
      ._parentWrap;
  // _parentWrap is a JSStreamSocket wrapping the PassThrough (since
  // PassThrough is not a net.Socket, TLSSocket wraps it in JSStreamSocket).
  assert(parentWrap != null);
});

Deno.test("net.Socket reinitialize preserves TLS upgrade state", () => {
  const socket = new net.Socket();
  const reinitializeHandle = Object.getOwnPropertySymbols(net.Socket.prototype)
    .find((symbol) => symbol.description === "kReinitializeHandle");

  assert(reinitializeHandle, "expected kReinitializeHandle symbol");
  const reinitializeHandleSymbol = reinitializeHandle as symbol;

  let closed = false;
  const afterConnectTls = function () {};
  const verifyError = () => null;
  const parentWrap = new stream.PassThrough();

  // deno-lint-ignore no-explicit-any
  (socket as any)._handle = {
    close() {
      closed = true;
    },
    afterConnectTls,
    verifyError,
    _parentWrap: parentWrap,
  };

  const newHandle = {};
  // deno-lint-ignore no-explicit-any
  (socket as any)[reinitializeHandleSymbol](newHandle);

  assert(closed);
  // deno-lint-ignore no-explicit-any
  assertEquals((newHandle as any).afterConnectTls, afterConnectTls);
  // deno-lint-ignore no-explicit-any
  assertEquals(typeof (newHandle as any).afterConnectTlsResolve, "function");
  // deno-lint-ignore no-explicit-any
  assert((newHandle as any).upgrading instanceof Promise);
  // deno-lint-ignore no-explicit-any
  assertEquals((newHandle as any).verifyError, verifyError);
  // deno-lint-ignore no-explicit-any
  assertEquals((newHandle as any)._parent, newHandle);
  // deno-lint-ignore no-explicit-any
  assertEquals((newHandle as any)._parentWrap, parentWrap);
});

Deno.test({
  name: "tls connect upgrade js socket wrapper",
  sanitizeOps: false,
  sanitizeResources: false,
}, async () => {
  const { promise, resolve } = Promise.withResolvers<void>();

  class SocketWrapper extends stream.Duplex {
    socket: net.Socket;

    constructor() {
      super();
      this.socket = new net.Socket();
    }

    // deno-lint-ignore no-explicit-any
    override _write(chunk: any, encoding: any, callback: any) {
      this.socket.write(chunk, encoding, callback);
    }

    override _read() {
    }

    connect(port: number, host: string) {
      this.socket.connect(port, host);
      this.socket.on("data", (data) => this.push(data));
      this.socket.on("end", () => this.push(null));
    }
  }

  const socket = new SocketWrapper();
  socket.connect(443, "google.com");

  const secure = tls.connect({ socket, host: "google.com" });
  secure.on("secureConnect", () => resolve());

  await promise;
  socket.destroy();
});

Deno.test({
  name: "[node/tls] tls.Server.unref() works",
  ignore: Deno.build.os === "windows",
}, async () => {
  const { stdout, stderr } = await new Deno.Command(Deno.execPath(), {
    args: [
      "eval",
      `
        import * as tls from "node:tls";
        
        const key = Deno.readTextFileSync("${
        join(tlsTestdataDir, "localhost.key")
      }");
        const cert = Deno.readTextFileSync("${
        join(tlsTestdataDir, "localhost.crt")
      }");
        
        const server = tls.createServer({ key, cert }, (socket) => {
          socket.end("hello\\n");
        });

        server.unref();
        server.listen(0, () => {});
      `,
    ],
    cwd: dirname(fromFileUrl(import.meta.url)),
  }).output();

  if (stderr.length > 0) {
    throw new Error(`stderr: ${new TextDecoder().decode(stderr)}`);
  }
  assertEquals(new TextDecoder().decode(stdout), "");
});

Deno.test("mTLS client certificate authentication", async () => {
  const clientKey = key;
  const clientCert = cert;

  const server = tls.createServer({
    key,
    cert,
    requestCert: true,
    rejectUnauthorized: true,
    ca: [rootCaCert],
  }, (socket) => {
    socket.write("mTLS success!");
    socket.end();
  });

  const { promise, resolve, reject } = Promise.withResolvers<string>();

  server.listen(0, () => {
    // deno-lint-ignore no-explicit-any
    const port = (server.address() as any)?.port;

    const client = tls.connect({
      host: "localhost",
      port,
      key: clientKey,
      cert: clientCert,
      ca: rootCaCert,
    });

    client.setEncoding("utf8");
    let data = "";
    client.on("data", (chunk) => {
      data += chunk;
    });

    client.on("end", () => {
      client.destroy();
      resolve(data);
    });

    client.on("error", (err) => {
      reject(err);
    });
  });

  const result = await promise;
  assertEquals(result, "mTLS success!");
  server.close();
  await new Promise<void>((resolve) => server.on("close", resolve));
});

// webpki rejects X.509v1 certificates at parse time, so `ext/node` builds and
// verifies those chains itself. OpenSSL (and therefore Node) accepts them, so
// a v1 cert with a genuinely signed chain has to keep working, while one that
// merely *names* a trusted issuer must not.
const v1Key = Deno.readTextFileSync(join(tlsTestdataDir, "localhost_v1.key"));
const v1Cert = Deno.readTextFileSync(join(tlsTestdataDir, "localhost_v1.crt"));
const v1ForgedKey = Deno.readTextFileSync(
  join(tlsTestdataDir, "localhost_v1_forged.key"),
);
const v1ForgedCert = Deno.readTextFileSync(
  join(tlsTestdataDir, "localhost_v1_forged.crt"),
);
const v1ViaNonCaKey = Deno.readTextFileSync(
  join(tlsTestdataDir, "localhost_v1_via_non_ca.key"),
);
const v1ViaNonCaCert = Deno.readTextFileSync(
  join(tlsTestdataDir, "localhost_v1_via_non_ca.crt"),
);

async function withV1Server(
  serverOptions: tls.TlsOptions,
  fn: (port: number) => Promise<void>,
) {
  const server = tls.createServer(serverOptions, (socket) => {
    socket.end("hello");
  });
  server.on("tlsClientError", () => {});
  await new Promise<void>((resolve) => server.listen(0, resolve));
  try {
    await fn((server.address() as net.AddressInfo).port);
  } finally {
    server.close();
    await new Promise<void>((resolve) => server.on("close", resolve));
  }
}

Deno.test("tls.connect accepts X.509v1 server cert signed by the CA", async () => {
  await withV1Server({ key: v1Key, cert: v1Cert }, async (port) => {
    const authorized = await new Promise<boolean>((resolve, reject) => {
      const client = tls.connect({
        host: "localhost",
        servername: "localhost",
        port,
        ca: rootCaCert,
      });
      client.on("secureConnect", () => {
        const { authorized } = client;
        client.destroy();
        resolve(authorized);
      });
      client.on("error", reject);
    });

    assert(authorized);
  });
});

Deno.test("tls.connect rejects X.509v1 server cert not signed by the CA", async () => {
  await withV1Server(
    { key: v1ForgedKey, cert: v1ForgedCert },
    async (port) => {
      const error = await new Promise<Error>((resolve, reject) => {
        const client = tls.connect({
          host: "localhost",
          servername: "localhost",
          port,
          ca: rootCaCert,
        });
        client.on("secureConnect", () => {
          client.destroy();
          reject(new Error("unexpectedly accepted forged X.509v1 server cert"));
        });
        client.on("error", resolve);
      });

      // Node (OpenSSL) finds the CA by the leaf's issuer name, then fails
      // the signature check.
      assertEquals(
        (error as Error & { code?: string }).code,
        "CERT_SIGNATURE_FAILURE",
      );
    },
  );
});

Deno.test("tls.connect rejects X.509v1 chain through a non-CA cert", async () => {
  await withV1Server(
    // `cert` carries the v1 leaf followed by `localhost.crt`, which really
    // signed it but has basicConstraints CA:FALSE.
    { key: v1ViaNonCaKey, cert: v1ViaNonCaCert + cert },
    async (port) => {
      const error = await new Promise<Error>((resolve, reject) => {
        const client = tls.connect({
          host: "localhost",
          servername: "localhost",
          port,
          ca: rootCaCert,
        });
        client.on("secureConnect", () => {
          client.destroy();
          reject(new Error("unexpectedly accepted a non-CA issuer"));
        });
        client.on("error", resolve);
      });

      // Rejected either way; the code differs from Node's. Node 24 reports
      // `UNSPECIFIED` ("key usage does not include certificate signing")
      // and Deno's OpenSSL-aligned path `INVALID_PURPOSE`.
      assertEquals(
        (error as Error & { code?: string }).code,
        "INVALID_PURPOSE",
      );
    },
  );
});

Deno.test("tls.connect rejectUnauthorized:false proceeds for untrusted X.509v1 server cert", async () => {
  await withV1Server({ key: v1Key, cert: v1Cert }, async (port) => {
    // No `ca`, so the chain can't be built -- the connection must still come
    // up with the error reported via `authorizationError`, like Node does.
    const socket = await new Promise<tls.TLSSocket>((resolve, reject) => {
      const client = tls.connect({
        host: "localhost",
        servername: "localhost",
        port,
        rejectUnauthorized: false,
      });
      client.on("secureConnect", () => resolve(client));
      client.on("error", reject);
    });

    try {
      assertEquals(socket.authorized, false);
      // Node reports the OpenSSL error code here, not an Error object.
      assertEquals(
        socket.authorizationError as unknown as string,
        "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
      );
    } finally {
      socket.destroy();
    }
  });
});

Deno.test("tls.connect rejectUnauthorized:false proceeds for forged X.509v1 server cert", async () => {
  await withV1Server(
    { key: v1ForgedKey, cert: v1ForgedCert },
    async (port) => {
      const socket = await new Promise<tls.TLSSocket>((resolve, reject) => {
        const client = tls.connect({
          host: "localhost",
          servername: "localhost",
          port,
          ca: rootCaCert,
          rejectUnauthorized: false,
        });
        client.on("secureConnect", () => resolve(client));
        client.on("error", reject);
      });

      try {
        assertEquals(socket.authorized, false);
        assertEquals(
          socket.authorizationError as unknown as string,
          "CERT_SIGNATURE_FAILURE",
        );
      } finally {
        socket.destroy();
      }
    },
  );
});

Deno.test(
  "requestCert + rejectUnauthorized:false: no client cert => authorized=false",
  async () => {
    const server = tls.createServer({
      key,
      cert,
      ca: [rootCaCert],
      requestCert: true,
      rejectUnauthorized: false,
    }, (socket) => {
      // deno-lint-ignore no-explicit-any
      const s = socket as any;
      socket.write(
        JSON.stringify({
          authorized: s.authorized,
          authorizationError: s.authorizationError?.code ??
            s.authorizationError,
          peerCertSubject: socket.getPeerCertificate()?.subject,
        }),
      );
      socket.end();
    });

    const { promise, resolve, reject } = Promise.withResolvers<string>();

    server.listen(0, () => {
      // deno-lint-ignore no-explicit-any
      const port = (server.address() as any)?.port;

      const client = tls.connect({
        host: "localhost",
        port,
        ca: rootCaCert,
      });

      client.setEncoding("utf8");
      let data = "";
      client.on("data", (chunk) => {
        data += chunk;
      });
      client.on("end", () => {
        client.destroy();
        resolve(data);
      });
      client.on("error", (err) => reject(err));
    });

    const result = JSON.parse(await promise);
    assertEquals(result.authorized, false);
    assertEquals(result.authorizationError, "UNABLE_TO_GET_ISSUER_CERT");
    assertEquals(result.peerCertSubject, undefined);
    server.close();
    await new Promise<void>((resolve) => server.on("close", resolve));
  },
);

Deno.test(
  "tls PFX: cert+key from pfx are used for handshake",
  async () => {
    // Regression test for https://github.com/denoland/deno/issues/34202:
    // the cert/key embedded in PFX must be extracted into the SecureContext
    // so the TLS handshake doesn't fail with no-server-cert.
    const pfx = Buffer.from(
      Deno.readFileSync(join(tlsTestdataDir, "localhost.pfx")),
    );

    const server = tls.createServer({
      pfx,
      passphrase: "testpass",
      requestCert: true,
      rejectUnauthorized: false,
    }, (socket) => {
      // deno-lint-ignore no-explicit-any
      const s = socket as any;
      socket.write(JSON.stringify({
        authorized: s.authorized,
        authorizationError: s.authorizationError?.code ?? s.authorizationError,
      }));
      socket.end();
    });

    const { promise, resolve, reject } = Promise.withResolvers<string>();

    server.listen(0, () => {
      // deno-lint-ignore no-explicit-any
      const port = (server.address() as any)?.port;
      const client = tls.connect({
        host: "localhost",
        port,
        pfx,
        passphrase: "testpass",
        rejectUnauthorized: false,
      });
      client.setEncoding("utf8");
      let data = "";
      client.on("data", (chunk) => {
        data += chunk;
      });
      client.on("end", () => {
        // deno-lint-ignore no-explicit-any
        const ce = (client as any).authorizationError;
        client.destroy();
        resolve(JSON.stringify({
          server: JSON.parse(data),
          // deno-lint-ignore no-explicit-any
          clientAuthorized: (client as any).authorized,
          clientAuthorizationError: ce?.code ?? ce,
        }));
      });
      client.on("error", reject);
    });

    const result = JSON.parse(await promise);
    assertEquals(result.server.authorized, false);
    assertEquals(
      result.server.authorizationError,
      "DEPTH_ZERO_SELF_SIGNED_CERT",
    );
    assertEquals(result.clientAuthorized, false);
    assertEquals(
      result.clientAuthorizationError,
      "DEPTH_ZERO_SELF_SIGNED_CERT",
    );
    server.close();
    await new Promise<void>((resolve) => server.on("close", resolve));
  },
);

Deno.test("tls.getCACertificates returns bundled certificates", () => {
  const certs = tls.getCACertificates("bundled");
  assert(Array.isArray(certs));
  assert(certs.length > 0);
  assert(certs.every((cert) => typeof cert === "string"));
  assert(certs.every((cert) => cert.startsWith("-----BEGIN CERTIFICATE-----")));
});

Deno.test("tls.getCACertificates defaults to 'default'", () => {
  const certs = tls.getCACertificates();
  assert(Array.isArray(certs));
  assert(certs.length > 0);
});

Deno.test("tls.getCACertificates 'system' returns array", () => {
  const certs = tls.getCACertificates("system");
  assert(Array.isArray(certs));
  assert(certs.every((cert) => typeof cert === "string"));
});

Deno.test("tls.getCACertificates 'extra' returns empty array without NODE_EXTRA_CA_CERTS", () => {
  const certs = tls.getCACertificates("extra");
  assert(Array.isArray(certs));
  assertEquals(certs.length, 0);
});

Deno.test("tls.getCACertificates throws on invalid type", () => {
  assertThrows(
    () => {
      // deno-lint-ignore no-explicit-any
      (tls as any).getCACertificates("invalid");
    },
    TypeError,
  );
});

Deno.test("tls.setDefaultCACertificates exists", () => {
  // deno-lint-ignore no-explicit-any
  assertEquals(typeof (tls as any).setDefaultCACertificates, "function");
});

Deno.test("tls.setDefaultCACertificates validates input - must be array", () => {
  assertThrows(
    () => {
      // deno-lint-ignore no-explicit-any
      (tls as any).setDefaultCACertificates("not an array");
    },
    TypeError,
    "must be an instance of Array",
  );
});

Deno.test("tls.setDefaultCACertificates validates input - array elements must be strings or ArrayBufferView", () => {
  assertThrows(
    () => {
      // deno-lint-ignore no-explicit-any
      (tls as any).setDefaultCACertificates([123, 456]);
    },
    TypeError,
    "must be of type string or an instance of ArrayBufferView",
  );
});

Deno.test("tls.setDefaultCACertificates accepts valid certificate array", () => {
  // deno-lint-ignore no-explicit-any
  (tls as any).setDefaultCACertificates([rootCaCert]);
});

Deno.test("tls default options ignore runtime NODE_OPTIONS and execArgv mutations", async () => {
  const [status, output] = await execCode(`
    process.env.NODE_OPTIONS = "--tls-min-v1.0 --use-system-ca";
    process.execArgv.push("--tls-min-v1.0", "--use-system-ca");
    const tls = await import("node:tls");
    console.log(tls.DEFAULT_MIN_VERSION);
  `);
  assertEquals(status, 0);
  assertEquals(output.trim(), "TLSv1.2");
});

// https://github.com/denoland/deno/issues/31759
// Server-side STARTTLS: new tls.TLSSocket(socket, { isServer: true }) must
// auto-start the TLS handshake without requiring an explicit _start() call.
// This is used by SMTP, IMAP, XMPP, and similar STARTTLS protocols.
Deno.test("tls.TLSSocket server-side STARTTLS auto-starts handshake", async () => {
  const { promise, resolve, reject } = Promise.withResolvers<void>();

  const server = net.createServer((rawSocket) => {
    rawSocket.write("READY");
    rawSocket.once("data", (data) => {
      if (data.toString() === "STARTTLS") {
        rawSocket.write("OK", () => {
          // Server-side STARTTLS: no explicit _start() call
          const tlsSocket = new tls.TLSSocket(rawSocket, {
            isServer: true,
            key,
            cert,
            // deno-lint-ignore no-explicit-any
          } as any);
          tlsSocket.on("secure", () => {
            tlsSocket.write("SECURE");
          });
          tlsSocket.on("error", () => {});
        });
      }
    });
  });

  server.listen(0, () => {
    // deno-lint-ignore no-explicit-any
    const port = (server.address() as any).port;
    const socket = net.connect({ host: "localhost", port });
    socket.once("data", (greeting) => {
      assertEquals(greeting.toString(), "READY");
      socket.write("STARTTLS");
      socket.once("data", (response) => {
        assertEquals(response.toString(), "OK");
        const tlsSocket = tls.connect({
          socket,
          host: "localhost",
          ca: rootCaCert,
        });
        tlsSocket.on("secureConnect", () => {
          assert(tlsSocket.authorized);
        });
        tlsSocket.setEncoding("utf8");
        tlsSocket.on("data", (d) => {
          assertEquals(d, "SECURE");
          tlsSocket.destroy();
          server.close();
          resolve();
        });
        tlsSocket.on("error", (err: Error) => {
          server.close();
          reject(err);
        });
      });
    });
  });

  await promise;
});

// https://github.com/denoland/deno/issues/33296
// Regression test: tls.connect({ socket, host }) must send SNI derived from host.
// pg (PostgreSQL client) does STARTTLS: exchanges plaintext over TCP then calls
// tls.connect({ socket, host }) to upgrade. Without SNI, SNI-dependent servers
// (e.g. Neon PostgreSQL) drop the connection.
Deno.test("tls.connect socket upgrade sends SNI from host option", async () => {
  const { promise, resolve, reject } = Promise.withResolvers<void>();

  // Server that checks SNI was received
  const server = net.createServer((rawSocket) => {
    rawSocket.once("data", (data) => {
      if (data.toString() === "STARTTLS") {
        rawSocket.write("OK", () => {
          const tlsSocket = new tls.TLSSocket(rawSocket, {
            isServer: true,
            key,
            cert,
            // deno-lint-ignore no-explicit-any
          } as any);
          // deno-lint-ignore no-explicit-any
          (tlsSocket as any)._start();
          tlsSocket.on("secure", () => {
            tlsSocket.write("hello");
          });
          tlsSocket.on("error", () => {});
        });
      }
    });
  });

  server.listen(0, () => {
    // deno-lint-ignore no-explicit-any
    const port = (server.address() as any).port;
    const socket = net.connect({ host: "localhost", port });
    socket.on("connect", () => {
      // Exchange plaintext first (like pg SSLRequest/S)
      socket.write("STARTTLS");
      socket.once("data", (data) => {
        assertEquals(data.toString(), "OK");
        // Upgrade to TLS with host but no explicit servername
        const tlsSocket = tls.connect({
          socket,
          host: "localhost",
          ca: rootCaCert,
        });
        tlsSocket.on("secureConnect", () => {
          assert(tlsSocket.authorized, "Connection should be authorized");
          tlsSocket.destroy();
          server.close();
          resolve();
        });
        tlsSocket.on("error", (err: Error) => {
          server.close();
          reject(err);
        });
      });
    });
  });

  await promise;
});

// https://github.com/denoland/deno/issues/33296
// Regression test: tls.connect({ socket }) without host should derive SNI
// from the underlying socket's _host property.
Deno.test("tls.connect socket upgrade derives SNI from socket._host", async () => {
  const { promise, resolve, reject } = Promise.withResolvers<void>();

  const server = net.createServer((rawSocket) => {
    rawSocket.once("data", (data) => {
      if (data.toString() === "STARTTLS") {
        rawSocket.write("OK", () => {
          const tlsSocket = new tls.TLSSocket(rawSocket, {
            isServer: true,
            key,
            cert,
            // deno-lint-ignore no-explicit-any
          } as any);
          // deno-lint-ignore no-explicit-any
          (tlsSocket as any)._start();
          tlsSocket.on("secure", () => {
            tlsSocket.write("hello");
          });
          tlsSocket.on("error", () => {});
        });
      }
    });
  });

  server.listen(0, () => {
    // deno-lint-ignore no-explicit-any
    const port = (server.address() as any).port;
    // Connect with host="localhost" so socket._host is set
    const socket = net.connect({ host: "localhost", port });
    socket.on("connect", () => {
      socket.write("STARTTLS");
      socket.once("data", (data) => {
        assertEquals(data.toString(), "OK");
        // Upgrade without host or servername - should use socket._host
        const tlsSocket = tls.connect({
          socket,
          // No host or servername!
          ca: rootCaCert,
          rejectUnauthorized: false,
        });
        tlsSocket.on("secureConnect", () => {
          tlsSocket.destroy();
          server.close();
          resolve();
        });
        tlsSocket.on("error", (err: Error) => {
          server.close();
          reject(err);
        });
      });
    });
  });

  await promise;
});

// https://github.com/denoland/deno/issues/30170
// https://github.com/denoland/deno/issues/33391
// TLS server without cert/key should emit tlsClientError, not crash with
// an uncaught exception on stdout.  With a real TLS client the cert
// resolver is asked for a certificate, returns None, and rustls aborts
// the handshake with a fatal alert — surfaced as "no suitable signature
// algorithm" server-side.
Deno.test("tls server without certs emits tlsClientError instead of crashing", async () => {
  const { promise, resolve, reject } = Promise.withResolvers<Error>();

  // Server with no cert/key — the cert resolver always returns None.
  const server = tls.createServer((_socket) => {
    reject(new Error("should not reach request handler"));
  });

  server.on("tlsClientError", (err: Error) => {
    resolve(err);
  });

  server.listen(0, () => {
    // deno-lint-ignore no-explicit-any
    const port = (server.address() as any).port;
    const client = tls.connect({
      port,
      host: "127.0.0.1",
      rejectUnauthorized: false,
    });
    client.on("error", () => {});
  });

  const err = await promise;
  assertMatch(
    err.message,
    /NO_CERTIFICATE_SET|no suitable signature algorithm/i,
  );

  server.close();
  await new Promise<void>((r) => server.on("close", r));
});

Deno.test("tls.connect strips trailing dot from servername", async () => {
  const listener = Deno.listenTls({
    port: 0,
    key,
    cert,
  });

  const conn = tls.connect({
    host: "localhost",
    port: listener.addr.port,
    // Use trailing dot - should be normalized to "localhost"
    servername: "localhost.",
    secureContext: {
      ca: rootCaCert,
      // deno-lint-ignore no-explicit-any
    } as any,
  });

  const serverConn = await listener.accept();

  const { promise: connected, resolve: resolveConnected } = Promise
    .withResolvers<void>();
  conn.on("secureConnect", () => {
    assert(conn.authorized, "Connection should be authorized");
    resolveConnected();
  });

  conn.on("error", (err: Error) => {
    // Should not get a certificate error with trailing dot
    throw err;
  });

  await connected;
  conn.destroy();
  serverConn.close();
  listener.close();
  await new Promise((resolve) => conn.on("close", resolve));
});

// https://github.com/denoland/deno/issues/33743
Deno.test("TLSSocket.setServername throws Node-compatible coded errors", () => {
  const clientSocket = new tls.TLSSocket(new net.Socket());
  const typeErr = assertThrows(
    // @ts-expect-error testing invalid input
    () => clientSocket.setServername(123),
    TypeError,
  );
  assertEquals(
    (typeErr as TypeError & { code?: string }).code,
    "ERR_INVALID_ARG_TYPE",
  );
  clientSocket.destroy();

  const serverSocket = new tls.TLSSocket(new net.Socket(), { isServer: true });
  const sniErr = assertThrows(
    // @ts-ignore setServername is missing from the bundled @types/node
    () => serverSocket.setServername("example.com"),
    Error,
    "Cannot issue SNI from a TLS server-side socket",
  );
  assertEquals(
    (sniErr as Error & { code?: string }).code,
    "ERR_TLS_SNI_FROM_SERVER",
  );
  serverSocket.destroy();
});

// Regression: tls.createSecureContext must accept the documented array forms
// of `cert`, `key` and `pfx`. An empty `pfx: []` (as produced by playwright's
// APIRequestContext) used to throw "not enough data", and array forms of
// cert/key were silently coerced via String() into unusable values.
Deno.test("[node/tls] createSecureContext accepts array cert/key/pfx", () => {
  // Empty pfx array is a no-op (regression test for #34371).
  const ctx1 = tls.createSecureContext({ pfx: [] });
  assert(ctx1);

  // Cert as Buffer[] is concatenated into a single PEM string
  // (regression test for #34367).
  const ctx2 = tls.createSecureContext({
    cert: [cert],
    key: [{ pem: key }],
  });
  assertStringIncludes(ctx2.context.cert as string, "BEGIN CERTIFICATE");
  assertStringIncludes(ctx2.context.key as string, "PRIVATE KEY");

  // Multiple PEM blocks via array stay parseable: both certs are present.
  const ctx3 = tls.createSecureContext({ cert: [cert, cert] });
  const certBlocks =
    (ctx3.context.cert as string).match(/BEGIN CERTIFICATE/g) ?? [];
  assertEquals(certBlocks.length, 2);

  // A malformed pfx still throws.
  assertThrows(
    () => tls.createSecureContext({ pfx: "short" }),
    Error,
    "not enough data",
  );
  assertThrows(
    () => tls.createSecureContext({ pfx: ["short"] }),
    Error,
    "not enough data",
  );
});

// https://github.com/denoland/deno/issues/34336
// Default OpenSSL 3 PFX bundles use a SHA-256 MAC, and Node accepts them.
// Older bundles can use SHA-1, SHA-384, or SHA-512.
for (const alg of ["sha1", "sha256", "sha384", "sha512"] as const) {
  Deno.test(`tls.createSecureContext accepts pfx with ${alg} MAC`, () => {
    const pfx = Buffer.from(
      Deno.readFileSync(join(tlsTestdataDir, `localhost_${alg}.pfx`)),
    );
    const ctx = tls.createSecureContext({ pfx, passphrase: "secret" });
    assert(ctx);
  });
}

Deno.test("tls.createSecureContext rejects pfx with wrong passphrase", () => {
  const pfx = Buffer.from(
    Deno.readFileSync(join(tlsTestdataDir, "localhost_sha256.pfx")),
  );
  assertThrows(
    () => tls.createSecureContext({ pfx, passphrase: "wrong" }),
    Error,
    "mac verify failure",
  );
});

// https://github.com/denoland/deno/issues/34434
// `openssl pkcs12 -export` without -legacy emits PBES2 + PBKDF2 + AES-256-CBC
// for both the cert bag and the shrouded key bag. This is the default shape
// on OpenSSL 3.x and the one Node interoperates with; -legacy (SHA-1/RC2-40)
// is the only shape the old code path accepted, and Node rejects that one.
Deno.test("tls.createSecureContext accepts modern pfx (PBES2/AES-256-CBC)", () => {
  const pfx = Buffer.from(
    Deno.readFileSync(join(tlsTestdataDir, "localhost_modern.pfx")),
  );
  const ctx = tls.createSecureContext({ pfx, passphrase: "secret" });
  assert(ctx);
});

// A modern (MAC'd) PFX with the wrong passphrase fails at MAC verification,
// before any bag is decrypted, so the error matches the legacy fixtures.
Deno.test("tls.createSecureContext rejects modern pfx with wrong passphrase", () => {
  const pfx = Buffer.from(
    Deno.readFileSync(join(tlsTestdataDir, "localhost_modern.pfx")),
  );
  assertThrows(
    () => tls.createSecureContext({ pfx, passphrase: "wrong" }),
    Error,
    "mac verify failure",
  );
});

// A PFX produced without a MAC (`openssl pkcs12 -export -nomac`) is still
// accepted, matching Node/OpenSSL which treat the MAC as optional. The certs
// are stored in plaintext and only the key is shrouded, so a wrong passphrase
// gets past the (absent) MAC and surfaces as a key-decrypt failure rather than
// "mac verify failure"; this exercises the PBES2 shrouded-key path directly.
Deno.test("tls.createSecureContext accepts modern pfx without a MAC", () => {
  const pfx = Buffer.from(
    Deno.readFileSync(join(tlsTestdataDir, "localhost_modern_nomac.pfx")),
  );
  const ctx = tls.createSecureContext({ pfx, passphrase: "secret" });
  assert(ctx);
});

Deno.test("tls.createSecureContext reports key decrypt failure on bad passphrase", () => {
  const pfx = Buffer.from(
    Deno.readFileSync(join(tlsTestdataDir, "localhost_modern_nomac.pfx")),
  );
  assertThrows(
    () => tls.createSecureContext({ pfx, passphrase: "wrong" }),
    Error,
    "failed to decrypt PFX private key",
  );
});

// A PFX bundling a chain (`-certfile RootCA.pem`) carries more than one cert
// bag. The first bag is taken as the leaf and the rest become the CA chain,
// so `ca` must hold exactly the RootCA cert and the leaf must not leak into
// it. This also exercises decrypting an EncryptedData envelope that holds
// multiple cert bags.
Deno.test("tls.createSecureContext extracts the CA chain from a pfx", () => {
  const pfx = Buffer.from(
    Deno.readFileSync(join(tlsTestdataDir, "localhost_modern_chain.pfx")),
  );
  const ctx = tls.createSecureContext({ pfx, passphrase: "secret" });
  // deno-lint-ignore no-explicit-any
  const context = (ctx as any).context;
  assert(typeof context.cert === "string" && context.cert.length > 0);
  assert(globalThis.Array.isArray(context.ca));
  assertEquals(context.ca.length, 1);
  // The chained CA cert landed in `ca`, distinct from the leaf cert.
  assert(context.ca[0].includes("BEGIN CERTIFICATE"));
  assert(context.ca[0] !== context.cert);
});

// IDNA maps U+3002 (and U+FF0E, U+FF61) to a label separator, but splitHost()
// only splits on U+002E. Matching on the raw hostname would therefore see
// "foo<U+3002>bar.example.com" as the three labels ["foo。bar", "example",
// "com"], letting the single wildcard in "*.example.com" stand in for what is
// really two labels.
Deno.test("tls.checkServerIdentity does not let a confusable pass as a label separator", () => {
  const cert = {
    subject: { CN: "*.example.com" },
    subjectaltname: "DNS:*.example.com",
  };

  // deno-lint-ignore no-explicit-any
  const err = tls.checkServerIdentity("foo。bar.example.com", cert as any);
  assert(err instanceof Error, "confusable host must not match the wildcard");
  assertEquals(
    // deno-lint-ignore no-explicit-any
    (err as any).code,
    "ERR_TLS_CERT_ALTNAME_INVALID",
  );

  // The ASCII host it normalizes to is genuinely four labels, and is rejected
  // the same way.
  assert(
    // deno-lint-ignore no-explicit-any
    tls.checkServerIdentity("foo.bar.example.com", cert as any) instanceof
      Error,
  );
});

// The normalization must not cost a legitimate internationalized host its
// match: "bücher.example.com" is one label under IDNA, so the wildcard covers
// it.
Deno.test("tls.checkServerIdentity matches a U-label host against a wildcard", () => {
  const cert = {
    subject: { CN: "*.example.com" },
    subjectaltname: "DNS:*.example.com",
  };

  assertEquals(
    // deno-lint-ignore no-explicit-any
    tls.checkServerIdentity("bücher.example.com", cert as any),
    undefined,
  );
  // The all-ASCII common path is unchanged.
  assertEquals(
    // deno-lint-ignore no-explicit-any
    tls.checkServerIdentity("www.example.com", cert as any),
    undefined,
  );
});

// Regression test for https://github.com/denoland/deno/issues/35820
// Writing through a TLS socket whose underlying handle was already closed
// made the encrypted write fail synchronously inside the write op. The
// JS write-completion callback then ran while the op still held the
// OpState borrow, and the callback's process.nextTick panicked with
// "RefCell already borrowed". The callback must be deferred to the event
// loop instead, surfacing a normal error. The test pins all three halves of
// that contract: the completion is delivered, it is not delivered from inside
// the write call, and a process.nextTick from it does not panic.
Deno.test("tls write after underlying handle closed does not panic", async () => {
  const serverSockets = new Set<tls.TLSSocket>();
  const server = tls.createServer({ cert, key }, (socket) => {
    serverSockets.add(socket);
    socket.on("error", () => {});
  });

  const { promise: listening, resolve: resolveListening } = Promise
    .withResolvers<void>();
  server.listen(0, resolveListening);
  await listening;

  const port = (server.address() as net.AddressInfo).port;
  const raw = net.connect(port, "127.0.0.1");
  raw.on("error", () => {});

  const { promise: errored, resolve: resolveErrored } = Promise
    .withResolvers<void>();
  const { promise: written, resolve: resolveWritten } = Promise
    .withResolvers<void>();

  let inWriteCall = false;
  let completedSynchronously = false;
  let completionRan = false;

  const tlsSock = tls.connect({
    socket: raw,
    rejectUnauthorized: false,
  }, () => {
    // Close the raw handle out from under the TLS wrap, then write:
    // the encrypted output write fails synchronously (EBADF).
    // deno-lint-ignore no-explicit-any
    (raw as any)._handle?.close(() => {});
    inWriteCall = true;
    tlsSock.write("hello", () => {
      completionRan = true;
      completedSynchronously = inWriteCall;
      // The exact panic trigger from #35820: reaching another op
      // (op_node_new_async_id) from the write-completion callback. If the
      // completion still ran inside the write op, this aborts the process
      // with "RefCell already borrowed".
      process.nextTick(resolveWritten);
    });
    inWriteCall = false;
  });
  tlsSock.on("error", () => resolveErrored());

  await deadline(errored, 10_000);
  // The completion must actually be delivered — dropping it would leave the
  // writable side stalled with no error — and it must not be delivered from
  // inside the write call itself.
  await deadline(written, 10_000);
  assert(completionRan, "write completion callback never ran");
  assert(
    !completedSynchronously,
    "write completion callback ran synchronously from write()",
  );

  tlsSock.destroy();
  raw.destroy();
  for (const socket of serverSockets) {
    socket.destroy();
  }
  const { promise: closed, resolve: resolveClosed } = Promise
    .withResolvers<void>();
  server.close(() => resolveClosed());
  await closed;
});

function startTlsEchoServer(): Promise<tls.Server> {
  const { promise, resolve } = Promise.withResolvers<tls.Server>();
  const server = tls.createServer({ cert, key }, (socket: net.Socket) => {
    socket.write("pong");
    socket.end();
  });
  server.listen(0, "127.0.0.1", () => resolve(server));
  return promise;
}

function closeServer(server: tls.Server): Promise<void> {
  const { promise, resolve } = Promise.withResolvers<void>();
  server.close(() => resolve());
  return promise;
}

// deno-lint-ignore no-explicit-any
function connectTlsClient(options: any, session?: Buffer | null) {
  const { promise, resolve, reject } = Promise.withResolvers<{
    isReused: boolean;
    session: Buffer | null;
    attemptedAddresses: string[] | undefined;
  }>();
  let sessionData: Buffer | null = null;
  let isReused = false;
  const client = tls.connect({ rejectUnauthorized: false, ...options });
  if (session !== undefined) {
    // deno-lint-ignore no-explicit-any
    (client as any).setSession(session);
  }
  client.on("session", (s: Buffer) => {
    sessionData = s;
  });
  client.on("secureConnect", () => {
    isReused = client.isSessionReused();
    client.end();
  });
  client.on("data", () => {});
  client.on("close", () => {
    resolve({
      isReused,
      session: sessionData,
      // deno-lint-ignore no-explicit-any
      attemptedAddresses: (client as any).autoSelectFamilyAttemptedAddresses,
    });
  });
  client.on("error", reject);
  client.resume();
  return deadline(promise, 5000);
}

// Regression test for https://github.com/denoland/deno/issues/36228
// Multiple client connections to the same host without options.session
// must not automatically resume TLS sessions (which breaks database connection
// pools like mssql/tedious where the server does not support session resumption).
// Session resumption must be strictly opt-in via options.session or setSession().
Deno.test("tls client session resumption is opt-in per connection", async (t) => {
  const server = await startTlsEchoServer();
  const { port } = server.address() as net.AddressInfo;
  let firstSession: Buffer | null = null;

  await t.step("initial connection is a full handshake", async () => {
    const res = await connectTlsClient({ port, host: "127.0.0.1" });
    assertEquals(res.isReused, false);
    assert(res.session !== null, "expected session data from connection 1");
    firstSession = res.session;
  });

  await t.step(
    "connection without options.session does not resume",
    async () => {
      const res = await connectTlsClient({ port, host: "127.0.0.1" });
      assertEquals(res.isReused, false);
    },
  );

  await t.step("options.session enables resumption", async () => {
    const res = await connectTlsClient({
      port,
      host: "127.0.0.1",
      session: firstSession!,
    });
    assertEquals(res.isReused, true);
  });

  await t.step("setSession() enables resumption", async () => {
    const res = await connectTlsClient(
      { port, host: "127.0.0.1" },
      firstSession,
    );
    assertEquals(res.isReused, true);
  });

  await t.step("malformed session buffer does not resume", async () => {
    const res = await connectTlsClient({
      port,
      host: "127.0.0.1",
      session: Buffer.from("invalid-session-data"),
    });
    assertEquals(res.isReused, false);
  });

  await t.step(
    "session for a different host:port does not resume",
    async () => {
      // Another server has its own ticket keys, so a session issued by the
      // first server is offered but cannot be decrypted, and the handshake
      // is a full one.
      const serverB = await startTlsEchoServer();
      try {
        const { port: portB } = serverB.address() as net.AddressInfo;
        const res = await connectTlsClient({
          port: portB,
          host: "127.0.0.1",
          session: firstSession!,
        });
        assertEquals(res.isReused, false);
      } finally {
        await closeServer(serverB);
      }
    },
  );

  await closeServer(server);
});

// Opt-in resumption must keep working when a process-level custom CA is
// installed: rustls only offers a stored session when the config's verifier
// is the same instance the session was stored under, so build_client_config
// must stay on the cached-verifier path after setDefaultCACertificates().
Deno.test("tls client session resumption works with setDefaultCACertificates", async () => {
  // deno-lint-ignore no-explicit-any
  (tls as any).setDefaultCACertificates([rootCaCert]);
  const server = await startTlsEchoServer();
  try {
    const { port } = server.address() as net.AddressInfo;
    const res1 = await connectTlsClient({ port, host: "127.0.0.1" });
    assertEquals(res1.isReused, false);
    assert(res1.session !== null, "expected session data");
    const res2 = await connectTlsClient({
      port,
      host: "127.0.0.1",
      session: res1.session!,
    });
    assertEquals(res2.isReused, true);
  } finally {
    await closeServer(server);
  }
});

// When autoSelectFamily falls back to another address, kReinitializeHandle
// re-creates the TLSWrap; a session that passed setSession() validation must
// stay applied to the new handle.
Deno.test("tls autoSelectFamily fallback preserves a validated session", async () => {
  const server = await startTlsEchoServer();
  try {
    const { port } = server.address() as net.AddressInfo;
    // Resolve to an unreachable ::1 first so the connection falls back to
    // 127.0.0.1, re-creating the TLS handle for the second attempt.
    const lookup = (
      _host: string,
      opts: { all?: boolean },
      cb: (
        err: Error | null,
        addr: string | { address: string; family: number }[],
        family?: number,
      ) => void,
    ) => {
      if (opts.all) {
        cb(null, [
          { address: "::1", family: 6 },
          { address: "127.0.0.1", family: 4 },
        ]);
      } else {
        cb(null, "127.0.0.1", 4);
      }
    };
    const options = {
      port,
      host: "happy-eyeballs.example",
      lookup,
      autoSelectFamily: true,
    };
    const res1 = await connectTlsClient(options);
    assertEquals(res1.isReused, false);
    assert(res1.session !== null, "expected session data");

    const res2 = await connectTlsClient({ ...options, session: res1.session! });
    // Both addresses must have been attempted, proving the resumed
    // handshake ran on the re-created fallback handle.
    assertEquals(res2.attemptedAddresses, [
      `::1:${port}`,
      `127.0.0.1:${port}`,
    ]);
    assertEquals(res2.isReused, true);
  } finally {
    await closeServer(server);
  }
});

// tedious (npm:mssql, @prisma/adapter-mssql) calls
// setMaxSendFragment(packetSize) so that each TLS record carries at most one
// TDS packet: SQL Server drops the connection when a record crosses a packet
// boundary. Node coalesces a writev batch into one SSL_write (TLSWrap::DoWrite)
// and OpenSSL cuts it at the max send fragment, so a corked 4096/4096/54
// batch goes out as one record without the setting and as 4096/4096/54 with
// it (both checked against Node 24). The test uses tedious's topology, TLS over
// a back-to-back Duplex pair, and reads the records off the encrypted side.
for (const version of ["TLSv1.2", "TLSv1.3"] as const) {
  for (const maxSendFragment of [undefined, 4096]) {
    Deno.test(
      `tls setMaxSendFragment(${maxSendFragment}) caps TLS records like Node (${version})`,
      async () => {
        const chunkSizes = [4096, 4096, 54];
        const total = chunkSizes.reduce((a, b) => a + b, 0);
        const expected = maxSendFragment === undefined
          ? [total]
          : [4096, 4096, 54];
        const { promise, resolve, reject } = Promise.withResolvers<void>();

        const server = tls.createServer({ key, cert }, (sock) => {
          let received = 0;
          let acked = false;
          sock.on("data", (d: Uint8Array) => {
            if (!acked) {
              // The first byte marks the end of the handshake; nothing else
              // is sent until this reply arrives.
              acked = true;
              sock.write("k");
              return;
            }
            received += d.length;
            if (received >= total) sock.write("done");
          });
          sock.on("error", () => {});
        });

        // client -> server records, captured once the handshake is through
        // (under TLS 1.3 the client's Finished is an application_data record
        // too).
        let capture = false;
        const recordLens: number[] = [];
        let wire = Buffer.alloc(0);
        const parseRecords = (chunk: Uint8Array) => {
          wire = Buffer.concat([wire, chunk]);
          while (wire.length >= 5) {
            const len = wire.readUInt16BE(3);
            if (wire.length < 5 + len) break;
            if (wire[0] === 23 && capture) recordLens.push(len);
            wire = wire.subarray(5 + len);
          }
        };

        let clientTls: tls.TLSSocket | undefined;
        let raw: net.Socket | undefined;
        server.listen(0, () => {
          const { port } = server.address() as net.AddressInfo;
          raw = net.connect(port, "localhost", () => {
            const { socket1, socket2 } = backToBackDuplexPair();
            raw!.pipe(socket2);
            socket2.pipe(raw!);
            socket2.on("data", parseRecords);
            clientTls = tls.connect({
              socket: socket1 as net.Socket,
              servername: "localhost",
              rejectUnauthorized: false,
              minVersion: version,
              maxVersion: version,
            });
            clientTls.on("error", reject);
            clientTls.on("secureConnect", () => {
              if (maxSendFragment !== undefined) {
                assertEquals(
                  clientTls!.setMaxSendFragment(maxSendFragment),
                  true,
                );
              }
              clientTls!.write("p");
            });
            let started = false;
            clientTls.on("data", () => {
              if (started) {
                resolve();
                return;
              }
              started = true;
              capture = true;
              clientTls!.cork();
              for (const size of chunkSizes) {
                clientTls!.write(Buffer.alloc(size, 0x78));
              }
              clientTls!.uncork();
            });
          });
          raw.on("error", reject);
        });

        try {
          await deadline(promise, 10_000);
          // Every record carries the same cipher overhead (explicit nonce and
          // tag, plus the inner content type under TLS 1.3).
          const sum = recordLens.reduce((a, b) => a + b, 0);
          assertEquals(recordLens.length, expected.length, `${recordLens}`);
          const overhead = (sum - total) / recordLens.length;
          assert(
            Number.isInteger(overhead) && overhead >= 0 && overhead <= 64,
            `records ${recordLens}`,
          );
          assertEquals(recordLens.map((l) => l - overhead), expected);
        } finally {
          clientTls?.destroy();
          raw?.destroy();
          server.close();
        }
      },
    );
  }
}

Deno.test("tls setMaxSendFragment validates its argument like Node", async () => {
  const server = tls.createServer({ key, cert }, (sock) => {
    sock.on("error", () => {});
  });
  const { promise, resolve, reject } = Promise.withResolvers<void>();
  server.listen(0, () => {
    const { port } = server.address() as net.AddressInfo;
    const client = tls.connect({
      port,
      host: "localhost",
      rejectUnauthorized: false,
    });
    client.on("error", reject);
    client.on("secureConnect", () => {
      try {
        assertEquals(client.setMaxSendFragment(511), true);
        assertEquals(client.setMaxSendFragment(16385), true);
        assertEquals(client.setMaxSendFragment(512), true);
        assertEquals(client.setMaxSendFragment(16384), true);
        assertThrows(
          () => client.setMaxSendFragment(1.5),
          RangeError,
        );
        assertThrows(
          // deno-lint-ignore no-explicit-any
          () => client.setMaxSendFragment("4096" as any),
          TypeError,
        );
        resolve();
      } catch (e) {
        reject(e);
      } finally {
        client.destroy();
      }
    });
  });
  try {
    await deadline(promise, 10_000);
  } finally {
    server.close();
  }
});

// Node 26.12.1's test-tls-check-server-identity.js cases that the vendored
// suite (Node 26.5.1) predates: CVE-2026-105483 (nodejs/node 9731991b3c) and
// CVE-2026-106069 / -106072 (9ccbc81ece), with the IPv6 "IP Address:" cases
// added alongside them. A host that net.isIP() rejects but that domainToASCII()
// turns into an IP address (fullwidth digits, an ideographic full stop, octal,
// hex, short and decimal IPv4 spellings) is refused outright: the resolver may
// read it as another address than the URL parser does. Before: the fullwidth
// and ideographic-dot spellings normalized to "127.0.0.1" and matched a DNS
// SAN, a wildcard SAN and the CN; the ASCII spellings were refused only
// because they matched no DNS name.
Deno.test("tls.checkServerIdentity refuses a non-canonical IP host (Node 26.12.1 cases)", () => {
  type Case = {
    host: string;
    cert: { subject: Record<string, string>; subjectaltname?: string };
    error?: string;
  };
  const nonCanonical = "Host is a non-canonical IP address";
  const cases: Case[] = [
    // An "IP Address:" SAN also matches an IPv6 host: domainToASCII("::1") is
    // "" (an IPv6 literal is not a domain), which must not skip IP-SAN
    // matching.
    { host: "::1", cert: { subject: {}, subjectaltname: "IP Address:::1" } },
    {
      host: "2001:db8::1",
      cert: { subject: {}, subjectaltname: "IP Address:2001:DB8:0:0:0:0:0:1" },
    },
    {
      host: "::1",
      cert: { subject: {}, subjectaltname: "IP Address:::2" },
      error: "IP: ::1 is not in the cert's list: ::2",
    },
    // Non-canonical IP addresses are rejected instead of being matched against
    // the address domainToASCII() produces.
    ...[
      ["0127.0.0.1", "87.0.0.1"],
      ["0177.0.0.1", "127.0.0.1"],
      ["0x7f.0.0.1", "127.0.0.1"],
      ["2130706433", "127.0.0.1"],
      ["127.1", "127.0.0.1"],
      ["１２７.0.0.1", "127.0.0.1"], // Fullwidth digits.
      ["127。0.0.1", "127.0.0.1"], // Ideographic full stop.
    ].map(([host, normalized]) => ({
      host,
      cert: { subjectaltname: `DNS:${normalized}`, subject: {} },
      error: nonCanonical,
    })),
    {
      host: "0127.0.0.1",
      cert: {
        subjectaltname: "IP Address:87.0.0.1",
        subject: { CN: "87.0.0.1" },
      },
      error: nonCanonical,
    },
    {
      host: "0127.0.0.1",
      cert: {
        subjectaltname: "IP Address:87.0.0.1",
        subject: { CN: "Example Operator" },
      },
      error: nonCanonical,
    },
    {
      host: "1.2.3.example",
      cert: { subjectaltname: "DNS:1.2.3.example", subject: {} },
    },
    // The shapes CVE-2026-105483 was reported with: a wildcard SAN, the CN and
    // an IP SAN matching the normalized address; and fullwidth octal digits.
    {
      host: "１２７.0.0.1",
      cert: { subjectaltname: "DNS:*.0.0.1", subject: {} },
      error: nonCanonical,
    },
    {
      host: "１２７.0.0.1",
      cert: { subject: { CN: "127.0.0.1" } },
      error: nonCanonical,
    },
    {
      host: "１２７.0.0.1",
      cert: { subjectaltname: "IP Address:127.0.0.1", subject: {} },
      error: nonCanonical,
    },
    {
      host: "０１２７.0.0.1",
      cert: { subjectaltname: "DNS:87.0.0.1", subject: {} },
      error: nonCanonical,
    },
    // A canonical IP host stays on the IP-SAN path, and a trailing dot is
    // still removed before matching.
    {
      host: "127.0.0.1",
      cert: { subjectaltname: "DNS:127.0.0.1", subject: {} },
      error: "IP: 127.0.0.1 is not in the cert's list: ",
    },
    {
      host: "127.0.0.1",
      cert: { subjectaltname: "IP Address:127.0.0.1", subject: {} },
    },
    {
      host: "example.com.",
      cert: { subjectaltname: "DNS:example.com", subject: {} },
    },
  ];
  for (const { host, cert, error } of cases) {
    const err = tls.checkServerIdentity(
      host,
      cert as unknown as tls.PeerCertificate,
    ) as (Error & { code?: string }) | undefined;
    const label = `${JSON.stringify(host)} against ${JSON.stringify(cert)}`;
    if (error === undefined) {
      assertEquals(err, undefined, `${label} must be accepted`);
    } else {
      assert(err instanceof Error, `${label} must be rejected`);
      assertEquals(err.code, "ERR_TLS_CERT_ALTNAME_INVALID", label);
      assertEquals(
        err.message,
        `Hostname/IP does not match certificate's altnames: ${error}`,
        label,
      );
    }
  }
});

// End to end (CVE-2026-105483): the server's certificate names 127.0.0.1 as a
// DNS SAN only. Before: "１２７.0.0.1" and "127。0.0.1" were authorized — they
// normalized to "127.0.0.1" and matched the DNS SAN — while "127.0.0.1" itself
// was refused, an IP host matching IP SANs only. Every spelling is resolved to
// the server's address here, as Node's own test does, so the outcome is the
// identity check's alone.
Deno.test("tls.connect refuses a non-canonical IP host against a DNS SAN", async () => {
  const ipAsDnsKey = Deno.readTextFileSync(
    join(tlsTestdataDir, "ip_as_dns.key"),
  );
  const ipAsDnsCert = Deno.readTextFileSync(
    join(tlsTestdataDir, "ip_as_dns.crt"),
  );
  const server = tls.createServer(
    { key: ipAsDnsKey, cert: ipAsDnsCert },
    (socket) => socket.end(),
  );
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as net.AddressInfo).port;
  const lookup = ((
    _host: string,
    options: { all?: boolean },
    cb: (...args: unknown[]) => void,
  ) =>
    options.all
      ? cb(null, [{ address: "127.0.0.1", family: 4 }])
      : cb(null, "127.0.0.1", 4)) as unknown as net.LookupFunction;
  const connect = (host: string) =>
    new Promise<string>((resolve) => {
      const socket = tls.connect({ host, port, ca: rootCaCert, lookup }, () => {
        resolve(`authorized=${socket.authorized}`);
        socket.destroy();
      });
      socket.on("error", (err: Error & { code?: string }) => {
        resolve(`error ${err.code}: ${err.message}`);
      });
    });
  try {
    for (
      const host of [
        "１２７.0.0.1",
        "127。0.0.1",
        "0127.0.0.1",
        "127.1",
      ]
    ) {
      const outcome = await deadline(connect(host), 10_000);
      assertStringIncludes(
        outcome,
        "error ERR_TLS_CERT_ALTNAME_INVALID",
        JSON.stringify(host),
      );
      assertStringIncludes(
        outcome,
        "Host is a non-canonical IP address",
        JSON.stringify(host),
      );
    }
    // The canonical spelling is an IP host: matched against IP SANs only.
    const outcome = await deadline(connect("127.0.0.1"), 10_000);
    assertStringIncludes(outcome, "error ERR_TLS_CERT_ALTNAME_INVALID");
    assertStringIncludes(outcome, "IP: 127.0.0.1 is not in the cert's list");
  } finally {
    server.close();
  }
});

// deno-lint-ignore no-explicit-any
type AnyOptions = any;

interface SessionRun {
  reused: boolean;
  sessions: Buffer[];
  latest: Buffer | null;
  ticketAtSession: Buffer | undefined;
  ticketAtConnect: Buffer | undefined;
  cipher: string | undefined;
  version: string | null;
}

function runSessionClient(options: AnyOptions): Promise<SessionRun> {
  const { promise, resolve, reject } = Promise.withResolvers<SessionRun>();
  const run: SessionRun = {
    reused: false,
    sessions: [],
    latest: null,
    ticketAtSession: undefined,
    ticketAtConnect: undefined,
    cipher: undefined,
    version: null,
  };
  const client = tls.connect({ rejectUnauthorized: false, ...options });
  client.on("session", (s: Buffer) => {
    if (run.sessions.length === 0) {
      // deno-lint-ignore no-explicit-any
      run.ticketAtSession = (client as any).getTLSTicket();
      assertEquals(s.compare(client.getSession()!), 0);
    }
    run.sessions.push(s);
  });
  client.on("secureConnect", () => {
    run.reused = client.isSessionReused();
    // deno-lint-ignore no-explicit-any
    run.ticketAtConnect = (client as any).getTLSTicket();
    run.cipher = client.getCipher()?.name;
    run.version = client.getProtocol();
  });
  client.on("data", () => client.end());
  client.on("close", () => {
    run.latest = client.getSession() ?? null;
    resolve(run);
  });
  client.on("error", reject);
  return deadline(promise, 5000);
}

function startSessionServer(options: AnyOptions = {}): Promise<tls.Server> {
  const { promise, resolve } = Promise.withResolvers<tls.Server>();
  const server = tls.createServer(
    { cert, key, ...options },
    (socket: net.Socket) => socket.end("x"),
  );
  server.listen(0, "127.0.0.1", () => resolve(server));
  return promise;
}

Deno.test("tls 1.3 sessions are real, unique and resumable", async () => {
  const server = await startSessionServer();
  try {
    const { port } = server.address() as net.AddressInfo;
    const opts = { port, host: "127.0.0.1" };
    const first = await runSessionClient(opts);
    assertEquals(first.reused, false);
    assertEquals(first.version, "TLSv1.3");
    assert(first.sessions.length >= 1, "expected a 'session' event");
    assertEquals(
      new Set(first.sessions.map((s) => s.toString("hex"))).size,
      first.sessions.length,
      "each ticket must be its own session",
    );
    assert(first.ticketAtSession, "getTLSTicket() after a ticket arrived");

    // A resumed TLS 1.3 connection gets fresh tickets ('session' events),
    // like BoringSSL.
    const second = await runSessionClient({ ...opts, session: first.latest });
    assertEquals(second.reused, true);
    assert(second.sessions.length >= 1, "resumed connection got no tickets");
    assert(!second.sessions[0].equals(first.latest!));

    // The same buffer resumes again (its lineage was refilled).
    const third = await runSessionClient({ ...opts, session: first.latest });
    assertEquals(third.reused, true);
  } finally {
    await closeServer(server);
  }
});

Deno.test("tls 1.2 session resumes and reports the offered ticket", async () => {
  const server = await startSessionServer({ maxVersion: "TLSv1.2" });
  try {
    const { port } = server.address() as net.AddressInfo;
    const opts = { port, host: "127.0.0.1" };
    const first = await runSessionClient(opts);
    assertEquals(first.reused, false);
    assertEquals(first.sessions.length, 1);
    const ticket = first.ticketAtSession;
    assert(ticket && ticket.length > 0, "server issued no ticket");
    for (let i = 0; i < 2; i++) {
      const again = await runSessionClient({ ...opts, session: first.latest });
      assertEquals(again.reused, true);
      // OpenSSL keeps the offered TLS 1.2 session: no new 'session' event,
      // and getTLSTicket() is the ticket that was offered.
      assertEquals(again.sessions.length, 0);
      assertEquals(
        again.ticketAtConnect?.toString("hex"),
        ticket.toString("hex"),
      );
    }
  } finally {
    await closeServer(server);
  }
});

Deno.test("tls server ticketKeys are shared and rotated", async () => {
  const keys = Buffer.alloc(48, 7);
  const a = await startSessionServer({ ticketKeys: keys });
  const b = await startSessionServer({ ticketKeys: keys });
  const c = await startSessionServer();
  try {
    assertEquals(a.getTicketKeys().compare(keys), 0);
    // Without ticketKeys a server gets random keys, as in Node.
    assert(!c.getTicketKeys().equals(Buffer.alloc(48)));
    const portOf = (s: tls.Server) => (s.address() as net.AddressInfo).port;
    const opts = { host: "127.0.0.1", maxVersion: "TLSv1.2" };
    const first = await runSessionClient({ ...opts, port: portOf(a) });
    // Same keys on another server: resumes.
    const onB = await runSessionClient({
      ...opts,
      port: portOf(b),
      session: first.latest,
    });
    assertEquals(onB.reused, true);
    // Other keys: full handshake.
    const onC = await runSessionClient({
      ...opts,
      port: portOf(c),
      session: first.latest,
    });
    assertEquals(onC.reused, false);
    // Rotated keys: full handshake; restored keys: resumes again.
    b.setTicketKeys(Buffer.alloc(48, 9));
    const rotated = await runSessionClient({
      ...opts,
      port: portOf(b),
      session: first.latest,
    });
    assertEquals(rotated.reused, false);
    b.setTicketKeys(keys);
    const restored = await runSessionClient({
      ...opts,
      port: portOf(b),
      session: first.latest,
    });
    assertEquals(restored.reused, true);
  } finally {
    await closeServer(a);
    await closeServer(b);
    await closeServer(c);
  }
});

Deno.test("tls session resumes with an explicit ca", async () => {
  const server = await startSessionServer();
  try {
    const { port } = server.address() as net.AddressInfo;
    const opts = { port, host: "localhost", ca: [rootCaCert] };
    const first = await runSessionClient({ ...opts, rejectUnauthorized: true });
    assertEquals(first.reused, false);
    const second = await runSessionClient({
      ...opts,
      rejectUnauthorized: true,
      session: first.latest,
    });
    assertEquals(second.reused, true);
    // A session is offered only to the server name it was issued for.
    const insecure = await runSessionClient({
      ...opts,
      servername: "localhost",
    });
    const sameName = await runSessionClient({
      ...opts,
      servername: "localhost",
      session: insecure.latest,
    });
    assertEquals(sameName.reused, true);
    const otherName = await runSessionClient({
      ...opts,
      servername: "example.com",
      session: sameName.latest,
    });
    assertEquals(otherName.reused, false);
  } finally {
    await closeServer(server);
  }
});

Deno.test("tls ciphers option selects rustls suites", async () => {
  const server = await startSessionServer();
  try {
    const { port } = server.address() as net.AddressInfo;
    const opts = { port, host: "127.0.0.1" };
    const tls12 = await runSessionClient({
      ...opts,
      maxVersion: "TLSv1.2",
      ciphers: "ECDHE-RSA-CHACHA20-POLY1305",
    });
    assertEquals(tls12.cipher, "ECDHE-RSA-CHACHA20-POLY1305");
    const keyword = await runSessionClient({
      ...opts,
      maxVersion: "TLSv1.2",
      ciphers: "HIGH:!CHACHA20:!AES256",
    });
    assertEquals(keyword.cipher, "ECDHE-RSA-AES128-GCM-SHA256");
    const tls13 = await runSessionClient({
      ...opts,
      ciphers: "TLS_CHACHA20_POLY1305_SHA256",
    });
    assertEquals(tls13.cipher, "TLS_CHACHA20_POLY1305_SHA256");
    // Only TLS 1.3 suites named: TLS 1.3 only, as in Node.
    assertEquals(tls13.version, "TLSv1.3");
  } finally {
    await closeServer(server);
  }
});

Deno.test("tls backpressure pause/resume preserves strict FIFO byte order", async () => {
  const totalChunks = 128; // 128 * 64 KiB = 8 MiB
  const chunkSize = 65536;
  const server = tls.createServer({ cert, key }, (sock) => {
    sock.on("error", () => {});
    let i = 0;
    function writeMore() {
      while (i < totalChunks) {
        const buf = Buffer.allocUnsafe(chunkSize);
        const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
        const base = i * (chunkSize / 4);
        for (let j = 0; j < chunkSize / 4; j++) {
          dv.setUint32(j * 4, base + j, true);
        }
        i++;
        if (!sock.write(buf)) {
          sock.once("drain", writeMore);
          return;
        }
      }
      sock.end();
    }
    writeMore();
  });

  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { port } = server.address() as net.AddressInfo;
    await new Promise<void>((resolve, reject) => {
      const sock = tls.connect({
        host: "127.0.0.1",
        port,
        rejectUnauthorized: false,
      });
      let expectedOffset = 0;
      let rem: Uint8Array = Buffer.alloc(0);
      let chunks = 0;
      let resumeTimer: ReturnType<typeof setTimeout> | undefined;
      const clearTimer = () => {
        if (resumeTimer !== undefined) {
          clearTimeout(resumeTimer);
          resumeTimer = undefined;
        }
      };

      sock.on("data", (chunk: Buffer) => {
        chunks++;
        if (chunks % 3 === 0) {
          sock.pause();
          clearTimer();
          resumeTimer = setTimeout(() => {
            resumeTimer = undefined;
            if (!sock.destroyed) sock.resume();
          }, 1);
        }
        const data = rem.length > 0 ? Buffer.concat([rem, chunk]) : chunk;
        const usable = data.length - (data.length % 4);
        const dv = new DataView(data.buffer, data.byteOffset, usable);
        for (let o = 0; o < usable; o += 4) {
          const got = dv.getUint32(o, true);
          const exp = (expectedOffset + o) / 4;
          if (got !== exp) {
            clearTimer();
            sock.destroy();
            reject(
              new Error(
                `TLS FIFO mismatch at byte ${
                  expectedOffset + o
                }: got ${got}, expected ${exp}`,
              ),
            );
            return;
          }
        }
        expectedOffset += usable;
        rem = data.subarray(usable);
      });
      sock.on("end", () => {
        clearTimer();
        assertEquals(expectedOffset + rem.length, totalChunks * chunkSize);
      });
      sock.on("close", () => {
        clearTimer();
        resolve();
      });
      sock.on("error", (err) => {
        clearTimer();
        reject(err);
      });
    });
  } finally {
    await closeServer(server);
  }
});
