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
  const webrtcProxy = new Proxy(
    {},
    {
      get(_target, prop) {
        if (typeof prop === "symbol") return undefined;
        if (prop === "webrtcNs") {
          unavailable("Deno.webrtc");
        }
        return stub(prop);
      },
    },
  );
  const mediaDevicesMod = {
    getMediaDevices() {
      unavailable("navigator.mediaDevices");
    },
    MediaDevices: stub("MediaDevices"),
    MediaDeviceInfo: stub("MediaDeviceInfo"),
    InputDeviceInfo: stub("InputDeviceInfo"),
    OverconstrainedError: stub("OverconstrainedError"),
  };
  const encodedTransformMod = new Proxy(
    {},
    {
      get(_target, prop) {
        if (typeof prop === "symbol") return undefined;
        return stub(prop);
      },
    },
  );
  const sframeMod = new Proxy(
    {},
    {
      get(_target, prop) {
        if (typeof prop === "symbol") return undefined;
        return stub(prop);
      },
    },
  );
  const transferMod = {
    transferSteps: stub("RTCDataChannel"),
    transferReceivingSteps: stub("RTCDataChannel"),
  };
  return {
    module(name) {
      switch (name) {
        case "mediaDevices":
          return mediaDevicesMod;
        case "encodedTransform":
          return encodedTransformMod;
        case "sframe":
          return sframeMod;
        case "transfer":
          return transferMod;
        default:
          return webrtcProxy;
      }
    },
  };
})();
