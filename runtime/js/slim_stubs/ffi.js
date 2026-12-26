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
    dlopen: stub("Deno.dlopen"),
    UnsafeCallback: stub("Deno.UnsafeCallback"),
    UnsafePointer: stub("Deno.UnsafePointer"),
    UnsafePointerView: stub("Deno.UnsafePointerView"),
    UnsafeFnPointer: stub("Deno.UnsafeFnPointer"),
  };
})();
