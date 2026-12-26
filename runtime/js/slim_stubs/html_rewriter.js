// Copyright 2026 the Denext authors. MIT license.
(function () {
  const { primordials } = __bootstrap;
  const { Error } = primordials;
  return {
    HTMLRewriter: function HTMLRewriter() {
      throw new Error(
        "HTMLRewriter is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
      );
    },
  };
})();
