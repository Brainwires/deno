// Copyright 2026 the Denext authors. MIT license.
(function () {
  const { primordials } = __bootstrap;
  const { Error } = primordials;
  function stub(name) {
    return function () {
      throw new Error(
        `${name} is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.`,
      );
    };
  }
  return {
    openKv: stub("Deno.openKv"),
    AtomicOperation: stub("Deno.AtomicOperation"),
    Kv: stub("Deno.Kv"),
    KvU64: stub("Deno.KvU64"),
    KvListIterator: stub("Deno.KvListIterator"),
  };
})();
