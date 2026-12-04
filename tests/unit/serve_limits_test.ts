// Copyright 2026 the Denext authors. MIT license.

// Deno.serve's connection limits (DENEXT.md item 613): headersTimeout,
// keepAliveTimeout, maxHeaderSize, maxRequestBodySize and the HTTP/2 limits.

import * as http2 from "node:http2";
import {
  assert,
  assertEquals,
  assertStringIncludes,
  assertThrows,
  delay,
} from "./test_util.ts";

const encoder = new TextEncoder();
const decoder = new TextDecoder();

type Server = Deno.HttpServer<Deno.NetAddr>;

async function startServer(
  options: Partial<Deno.ServeTcpOptions>,
  handler: Deno.ServeHandler<Deno.NetAddr> = () => new Response("ok"),
): Promise<{ server: Server; port: number }> {
  const { promise, resolve } = Promise.withResolvers<number>();
  const server = Deno.serve({
    hostname: "127.0.0.1",
    port: 0,
    onListen: ({ port }) => resolve(port),
    ...options,
    handler,
  });
  return { server, port: await promise };
}

/** Reads until the peer closes the connection, or `timeoutMs` passes. */
async function readUntilClosed(
  conn: Deno.Conn,
  timeoutMs = 10_000,
): Promise<{ text: string; closed: boolean }> {
  const chunks: Uint8Array[] = [];
  const buf = new Uint8Array(4096);
  const timer = setTimeout(() => conn.close(), timeoutMs);
  let closed = false;
  try {
    while (true) {
      const n = await conn.read(buf);
      if (n === null) {
        closed = true;
        break;
      }
      chunks.push(buf.slice(0, n));
    }
  } catch {
    // Closed by the timer (or reset by the server).
  } finally {
    clearTimeout(timer);
  }
  let text = "";
  for (const chunk of chunks) text += decoder.decode(chunk);
  return { text, closed };
}

/** Reads one HTTP/1.1 response that carries a Content-Length. */
async function readResponse(conn: Deno.Conn): Promise<string> {
  let text = "";
  const buf = new Uint8Array(4096);
  while (true) {
    const headEnd = text.indexOf("\r\n\r\n");
    if (headEnd !== -1) {
      const length = Number(
        /content-length: (\d+)/i.exec(text.slice(0, headEnd))?.[1] ?? 0,
      );
      if (text.length >= headEnd + 4 + length) return text;
    }
    const n = await conn.read(buf);
    if (n === null) return text;
    text += decoder.decode(buf.subarray(0, n));
  }
}

Deno.test(
  { permissions: { net: true } },
  async function serveHeadersTimeoutAnswers408ToASlowHead() {
    const { server, port } = await startServer({ headersTimeout: 300 });
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(encoder.encode("GET / HTTP/1.1\r\nHost: a\r\n"));
      const started = Date.now();
      const { text, closed } = await readUntilClosed(conn);
      assert(closed, "the server closes the connection");
      assert(text.startsWith("HTTP/1.1 408 "), text);
      assert(Date.now() - started >= 200, "not before the timeout");
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveHeadersTimeoutClosesASilentConnection() {
    const { server, port } = await startServer({ headersTimeout: 300 });
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      const { text, closed } = await readUntilClosed(conn);
      assert(closed, "the server closes the connection");
      // Nothing was asked, so nothing is answered.
      assertEquals(text, "");
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveHeadersTimeoutAllowsAHeadSentInPieces() {
    const { server, port } = await startServer({ headersTimeout: 2000 });
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(encoder.encode("GET / HTTP/1.1\r\n"));
      await delay(100);
      await conn.write(encoder.encode("Host: a\r\n"));
      await delay(100);
      await conn.write(encoder.encode("\r\n"));
      const response = await readResponse(conn);
      assert(response.startsWith("HTTP/1.1 200 "), response);
      assert(response.endsWith("ok"), response);
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveHeadersTimeoutNullTurnsItOff() {
    const { server, port } = await startServer({
      headersTimeout: null,
      keepAliveTimeout: null,
    });
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(encoder.encode("GET / HTTP/1.1\r\nHost: a\r\n"));
      // Well past any timeout these tests use, the connection is still open
      // and the request completes.
      await delay(600);
      await conn.write(encoder.encode("\r\n"));
      const response = await readResponse(conn);
      assert(response.startsWith("HTTP/1.1 200 "), response);
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveKeepAliveTimeoutClosesAnIdleConnection() {
    const { server, port } = await startServer({
      keepAliveTimeout: 300,
      headersTimeout: 5000,
    });
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      const request = encoder.encode("GET / HTTP/1.1\r\nHost: a\r\n\r\n");
      await conn.write(request);
      let response = await readResponse(conn);
      assert(response.startsWith("HTTP/1.1 200 "), response);

      // A request inside the idle window reuses the connection.
      await delay(100);
      await conn.write(request);
      response = await readResponse(conn);
      assert(response.startsWith("HTTP/1.1 200 "), response);

      // Past it the connection is closed, without a response.
      const started = Date.now();
      const { text, closed } = await readUntilClosed(conn);
      assert(closed, "the server closes the idle connection");
      assertEquals(text, "");
      assert(Date.now() - started >= 200, "not before the timeout");
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveKeepAliveTimeoutHandsOverToHeadersTimeout() {
    // Once the next request has started, the idle timeout no longer applies:
    // the head has `headersTimeout` from its first byte.
    const { server, port } = await startServer({
      keepAliveTimeout: 200,
      headersTimeout: 5000,
    });
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(encoder.encode("GET / HTTP/1.1\r\nHost: a\r\n\r\n"));
      await readResponse(conn);
      await conn.write(encoder.encode("GET / HTTP/1.1\r\n"));
      await delay(500);
      await conn.write(encoder.encode("Host: a\r\n\r\n"));
      const response = await readResponse(conn);
      assert(response.startsWith("HTTP/1.1 200 "), response);
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveMaxHeaderSizeAnswers431() {
    const { server, port } = await startServer({ maxHeaderSize: 1024 });
    try {
      let conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(
        encoder.encode(
          `GET / HTTP/1.1\r\nHost: a\r\nX-Fill: ${"a".repeat(2048)}\r\n\r\n`,
        ),
      );
      const { text } = await readUntilClosed(conn);
      assert(text.startsWith("HTTP/1.1 431 "), text);
      conn.close();

      conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(
        encoder.encode(
          `GET / HTTP/1.1\r\nHost: a\r\nX-Fill: ${"a".repeat(512)}\r\n\r\n`,
        ),
      );
      const response = await readResponse(conn);
      assert(response.startsWith("HTTP/1.1 200 "), response);
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

// A malformed head followed by input the server never reads still gets its
// 400: the server half-closes and drains instead of closing with the input
// unread, which makes the kernel reset the connection (and on Windows the
// reset discards the 400 before the client reads it).
Deno.test(
  { permissions: { net: true } },
  async function serveBadRequestAnswers400WithUnreadInput() {
    const { server, port } = await startServer({});
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      const request = encoder.encode(
        `GET / HTTP/1.1\r\nHost: a\r\nNo colon here\r\n\r\n${
          "x".repeat(32 * 1024)
        }`,
      );
      for (let written = 0; written < request.length;) {
        written += await conn.write(request.subarray(written));
      }
      const { text } = await readUntilClosed(conn);
      assert(text.startsWith("HTTP/1.1 400 "), text);
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveMaxHeaderSizeNullAllowsALargeHead() {
    const { server, port } = await startServer({ maxHeaderSize: null });
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(
        encoder.encode(
          `GET / HTTP/1.1\r\nHost: a\r\nX-Fill: ${
            "a".repeat(100 * 1024)
          }\r\n\r\n`,
        ),
      );
      const response = await readResponse(conn);
      assert(response.startsWith("HTTP/1.1 200 "), response);
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveMaxRequestBodySizeRefusesALongContentLength() {
    let handled = 0;
    const { server, port } = await startServer(
      { maxRequestBodySize: 10 },
      async (req) => {
        handled++;
        return new Response(await req.text());
      },
    );
    try {
      let conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(
        encoder.encode(
          "POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 20\r\n\r\n" +
            "a".repeat(20),
        ),
      );
      const { text } = await readUntilClosed(conn);
      assert(text.startsWith("HTTP/1.1 413 "), text);
      assertEquals(handled, 0);
      conn.close();

      // `Expect: 100-continue` is refused before the body is asked for.
      conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(
        encoder.encode(
          "POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 20\r\n" +
            "Expect: 100-continue\r\n\r\n",
        ),
      );
      const refused = await readUntilClosed(conn);
      assert(refused.text.startsWith("HTTP/1.1 413 "), refused.text);
      conn.close();

      const response = await fetch(`http://127.0.0.1:${port}/`, {
        method: "POST",
        body: "0123456789",
      });
      assertEquals(await response.text(), "0123456789");
      assertEquals(handled, 1);
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveMaxRequestBodySizeFailsAChunkedBodyRead() {
    const { promise: error, resolve } = Promise.withResolvers<unknown>();
    const { server, port } = await startServer(
      { maxRequestBodySize: 10 },
      async (req) => {
        try {
          await req.arrayBuffer();
          resolve(undefined);
        } catch (e) {
          resolve(e);
        }
        return new Response("handled");
      },
    );
    try {
      const conn = await Deno.connect({ hostname: "127.0.0.1", port });
      await conn.write(
        encoder.encode(
          "POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n" +
            "8\r\naaaaaaaa\r\n",
        ),
      );
      await delay(50);
      await conn.write(encoder.encode("8\r\nbbbbbbbb\r\n0\r\n\r\n"));
      const e = await error;
      assert(e instanceof Deno.errors.Http, String(e));
      assertStringIncludes(String(e), "maxRequestBodySize");
      const { text, closed } = await readUntilClosed(conn);
      assert(text.startsWith("HTTP/1.1 200 "), text);
      assert(closed, "the connection is not reused");
      conn.close();
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveMaxRequestBodySizeDefaultsToNoLimit() {
    const { server, port } = await startServer(
      {},
      async (req) => new Response(String((await req.arrayBuffer()).byteLength)),
    );
    try {
      const size = 8 * 1024 * 1024;
      const response = await fetch(`http://127.0.0.1:${port}/`, {
        method: "POST",
        body: new Uint8Array(size),
      });
      assertEquals(await response.text(), String(size));
    } finally {
      await server.shutdown();
    }
  },
);

Deno.test(function serveRejectsInvalidLimits() {
  const handler = () => new Response("ok");
  for (
    const options of [
      { headersTimeout: -1 },
      { keepAliveTimeout: NaN },
      { maxHeaderSize: "1024" },
      { maxRequestBodySize: true },
      { http2: 5 },
      { http2: null },
      { http2: { maxConcurrentStreams: -5 } },
    ]
  ) {
    assertThrows(
      // deno-lint-ignore no-explicit-any
      () => Deno.serve({ port: 0, ...(options as any) }, handler),
      TypeError,
      "Invalid",
    );
  }
});

function http2Session(port: number): Promise<http2.ClientHttp2Session> {
  const { promise, resolve, reject } = Promise.withResolvers<
    http2.ClientHttp2Session
  >();
  const session = http2.connect(`http://127.0.0.1:${port}`);
  session.once("remoteSettings", () => resolve(session));
  session.once("error", reject);
  return promise;
}

function http2Request(
  session: http2.ClientHttp2Session,
  headers: http2.OutgoingHttpHeaders,
  body?: Uint8Array,
): Promise<{ status: number; text: string }> {
  const { promise, resolve, reject } = Promise.withResolvers<
    { status: number; text: string }
  >();
  const req = session.request(headers);
  let status = 0;
  let text = "";
  req.on("response", (h) => status = Number(h[":status"]));
  req.setEncoding("utf8");
  req.on("data", (chunk) => text += chunk);
  req.on("end", () => resolve({ status, text }));
  req.on("error", reject);
  req.end(body);
  return promise;
}

Deno.test(
  { permissions: { net: true } },
  async function serveHttp2AdvertisesItsLimits() {
    const { server, port } = await startServer({
      http2: { maxConcurrentStreams: 7, maxHeaderListSize: 4096 },
    });
    const session = await http2Session(port);
    try {
      assertEquals(session.remoteSettings.maxConcurrentStreams, 7);
      assertEquals(session.remoteSettings.maxHeaderListSize, 4096);
    } finally {
      session.close();
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveHttp2DefaultLimits() {
    const { server, port } = await startServer({});
    const session = await http2Session(port);
    try {
      assertEquals(session.remoteSettings.maxConcurrentStreams, 200);
      assertEquals(session.remoteSettings.maxHeaderListSize, 16384);
    } finally {
      session.close();
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveHttp2MaxHeaderListSizeFollowsMaxHeaderSize() {
    const { server, port } = await startServer({ maxHeaderSize: 32768 });
    const session = await http2Session(port);
    try {
      assertEquals(session.remoteSettings.maxHeaderListSize, 32768);
    } finally {
      session.close();
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveHttp2KeepAliveTimeoutSendsGoaway() {
    const { server, port } = await startServer({ keepAliveTimeout: 300 });
    const session = await http2Session(port);
    try {
      const { promise: goaway, resolve } = Promise.withResolvers<number>();
      session.once("goaway", (code: number) => resolve(code));
      const response = await http2Request(session, { ":path": "/" });
      assertEquals(response.status, 200);
      const started = Date.now();
      assertEquals(await goaway, http2.constants.NGHTTP2_NO_ERROR);
      assert(Date.now() - started >= 200, "not before the timeout");
    } finally {
      session.close();
      await server.shutdown();
    }
  },
);

Deno.test(
  { permissions: { net: true } },
  async function serveHttp2MaxRequestBodySize() {
    const { promise: error, resolve } = Promise.withResolvers<unknown>();
    const { server, port } = await startServer(
      { maxRequestBodySize: 10 },
      async (req) => {
        if (req.headers.get("x-stream") === null) {
          return new Response(await req.text());
        }
        try {
          await req.arrayBuffer();
          resolve(undefined);
        } catch (e) {
          resolve(e);
        }
        return new Response("handled");
      },
    );
    const session = await http2Session(port);
    try {
      // A declared length over the limit never reaches the handler.
      let response = await http2Request(session, {
        ":method": "POST",
        ":path": "/",
        "content-length": "20",
      }, encoder.encode("a".repeat(20)));
      assertEquals(response.status, 413);

      // One within it does.
      response = await http2Request(session, {
        ":method": "POST",
        ":path": "/",
        "content-length": "10",
      }, encoder.encode("0123456789"));
      assertEquals(response.status, 200);
      assertEquals(response.text, "0123456789");

      // A body without a length fails its read past the limit.
      response = await http2Request(session, {
        ":method": "POST",
        ":path": "/",
        "x-stream": "1",
      }, encoder.encode("a".repeat(20)));
      assertEquals(response.text, "handled");
      const e = await error;
      assert(e instanceof Deno.errors.Http, String(e));
      assertStringIncludes(String(e), "maxRequestBodySize");
    } finally {
      session.close();
      await server.shutdown();
    }
  },
);
