// Copyright 2026 the Denext authors. MIT license.
// A request on a reused keep-alive socket that the server closes after
// reading it, before any response byte: node:http resends it on a new
// connection only when that can't repeat anything the server may have acted
// on (an idempotent method, no body). Anything else fails with the socket
// error and reaches the server exactly once, as in Node, which resends
// nothing (denoland/deno#36786).
import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { once } from "node:events";
import http from "node:http";

const seen = new Map();
const server = http.createServer((req, res) => {
  let body = "";
  req.setEncoding("utf8");
  req.on("data", (chunk) => body += chunk);
  req.on("end", () => {
    const key = `${req.method} ${req.url}`;
    const count = (seen.get(key) ?? 0) + 1;
    seen.set(key, count);
    if (req.url.startsWith("/drop") && count === 1) {
      // Took the request, then the connection goes away with no response.
      req.socket.destroy();
      return;
    }
    res.end(`${key} ${body}`);
  });
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
const port = server.address().port;
const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });

function request(method, path, body) {
  // The body is framed with an explicit Content-Length: as in Node, a GET /
  // HEAD / DELETE / OPTIONS request gets no Content-Length or chunked framing
  // by default, so end(body) would put the bytes on the wire unframed and the
  // server would answer them with a 400 instead of taking the request.
  const headers = body === undefined
    ? {}
    : { "content-length": Buffer.byteLength(body) };
  return new Promise((resolve) => {
    const req = http.request(
      { host: "127.0.0.1", port, method, path, agent, headers },
      (res) => {
        let data = "";
        res.setEncoding("utf8");
        res.on("data", (c) => data += c);
        res.on("end", () => resolve({ ok: data, reused: req.reusedSocket }));
      },
    );
    req.on("error", (err) => resolve({ err, reused: req.reusedSocket }));
    if (body === undefined) req.end();
    else req.end(body);
  });
}

async function warm(name) {
  const freed = once(agent, "free");
  const { ok } = await request("GET", `/warm-${name}`);
  assert.equal(ok, `GET /warm-${name} `);
  await freed;
}

const cases = [
  // method, body, resent
  ["POST", "payload", false],
  ["POST", undefined, false],
  ["PATCH", "payload", false],
  ["PUT", "payload", false],
  ["DELETE", "payload", false],
  ["GET", undefined, true],
  ["HEAD", undefined, true],
  ["DELETE", undefined, true],
  ["PUT", undefined, true],
];
const deadline = setTimeout(() => {
  console.error("a request did not settle");
  process.exit(1);
}, 20_000);
try {
  for (const [method, body, resent] of cases) {
    const name = `${method}-${body === undefined ? "empty" : "body"}`;
    await warm(name);
    const path = `/drop-${name}`;
    const result = await request(method, path, body);
    const key = `${method} ${path}`;
    if (resent) {
      assert.equal(result.err, undefined, `${name}: ${result.err}`);
      // the resend runs on a brand-new connection
      assert.equal(result.reused, false);
      assert.equal(seen.get(key), 2);
    } else {
      assert.ok(
        result.err,
        `${name} must fail, got ${JSON.stringify(result.ok)}`,
      );
      assert.equal(result.err.code, "ECONNRESET", `${name}: ${result.err}`);
      assert.equal(result.reused, true);
      // a resend would reach the server after the error
      await new Promise((resolve) => setTimeout(resolve, 100));
      assert.equal(seen.get(key), 1, `${name} reached the server twice`);
    }
    console.log(`${name}: ${resent ? "resent" : "ECONNRESET, sent once"}`);
  }
} finally {
  clearTimeout(deadline);
  agent.destroy();
  server.closeAllConnections();
  server.close();
}
