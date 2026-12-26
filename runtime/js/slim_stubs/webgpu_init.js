// Copyright 2026 the Denext authors. MIT license.
(function () {
  const { primordials } = __bootstrap;
  const { Error, Proxy } = primordials;
  function unavailable(name) {
    throw new Error(
      `${name} is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.`,
    );
  }
  function stub(name) {
    return function () {
      unavailable(name);
    };
  }
  const webgpuMod = new Proxy(
    {},
    {
      get(_target, prop) {
        if (typeof prop === "symbol") return undefined;
        if (prop === "initGPU") {
          return function () {
            unavailable("navigator.gpu");
          };
        }
        if (prop === "gpu") {
          unavailable("navigator.gpu");
        }
        if (prop === "denoNsWebGPU") {
          unavailable("Deno.webgpu");
        }
        return stub(prop);
      },
    },
  );
  return {
    loadWebGPU() {
      return webgpuMod;
    },
  };
})();
