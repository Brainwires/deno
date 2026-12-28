// Regression test: a `Response`'s native response handle lives under a plain
// symbol, which user code can read and write. With cppgc-managed
// `NativeResponseCell` handles, forging a foreign pointer (made with FFI here,
// the only way to make an External from JS) must fail closed with a TypeError
// instead of dereferencing or freeing an untrusted address — both when served
// and when dropped.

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

let serveError: unknown = null;
const server = Deno.serve(
  {
    port: 0,
    onListen() {},
    signal: ac.signal,
    onError(err) {
      serveError = err;
      return new Response("rejected", { status: 500 });
    },
  },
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
  "forged serve rejected:",
  forged.status === 500 &&
    (await forged.text()) === "rejected" &&
    serveError instanceof TypeError &&
    serveError.message === "expected NativeResponseCell",
);

// Dropping a forged pointer (reading `headers` drops the native response)
// fails closed with TypeError rather than dereferencing or freeing it.
{
  const r = new Response("x", init);
  // deno-lint-ignore no-explicit-any
  (r as any)[nativeSymbol(r)] = Deno.UnsafePointer.create(0xdead0000n);
  let dropError: unknown = null;
  try {
    r.headers;
  } catch (e) {
    dropError = e;
  }
  console.log(
    "forged drop rejected:",
    dropError instanceof TypeError &&
      dropError.message === "expected NativeResponseCell",
  );
}

ac.abort();
await server.finished;
console.log("done");
