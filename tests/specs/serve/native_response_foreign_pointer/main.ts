// Regression test: a `Response`'s native response is a raw pointer in a
// `v8::External` under a plain symbol, which user code can read and write.
// The runtime must ignore a pointer it did not hand out (or one it already
// freed) instead of taking from or freeing it: a forged pointer (made with
// FFI here, the only way to make an External from JS; a pointer copied from
// another Response is the same case once that Response freed it) must fall
// back to the normal response path, and dropping it must be a no-op.

const ac = new AbortController();

function nativeSymbol(r: Response): symbol {
  const sym = Object.getOwnPropertySymbols(r).find((s) =>
    s.description === "serve native response"
  );
  if (sym === undefined) throw new Error("no native response symbol");
  return sym;
}

// A Response with a custom header takes the native path, not the fast one.
const init = { headers: { "x-test": "1" } };

const server = Deno.serve(
  { port: 0, onListen() {}, signal: ac.signal },
  (req) => {
    const path = new URL(req.url).pathname;
    const r = new Response(path.slice(1), init);
    // deno-lint-ignore no-explicit-any
    (r as any)[nativeSymbol(r)] = Deno.UnsafePointer.create(0xdead0000n);
    return r;
  },
);
const port = (server.addr as Deno.NetAddr).port;

const forged = await fetch(`http://127.0.0.1:${port}/forged`);
console.log(
  "forged: served normally:",
  (await forged.text()) === "forged" && forged.headers.get("x-test") === "1",
);

// Dropping a forged pointer (reading `headers` drops the native response)
// is a no-op.
{
  const r = new Response("x", init);
  // deno-lint-ignore no-explicit-any
  (r as any)[nativeSymbol(r)] = Deno.UnsafePointer.create(0xdead0000n);
  r.headers;
  console.log("dropped forged: ok");
}

ac.abort();
await server.finished;
console.log("done");
