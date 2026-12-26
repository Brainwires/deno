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
    openPty: stub("Deno.openPty"),
    spawnPty: stub("Deno.openPty"),
    foregroundProcess: stub("Deno.openPty"),
  };
})();
