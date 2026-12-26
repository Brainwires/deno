// Copyright 2026 the Denext authors. MIT license.
(function () {
  const { primordials } = __bootstrap;
  const { Error } = primordials;
  return {
    UnsafeWindowSurface: function UnsafeWindowSurface() {
      throw new Error(
        "Deno.UnsafeWindowSurface is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
      );
    },
  };
})();
