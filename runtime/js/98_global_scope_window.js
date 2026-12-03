// Copyright 2018-2026 the Deno authors. MIT license.

import { core, primordials } from "ext:core/mod.js";
import {
  op_bootstrap_language,
  op_bootstrap_numcpus,
  op_bootstrap_user_agent,
} from "ext:core/ops";
import {
  loadEncodedTransform,
  loadOpfs,
  loadSFrame,
  selfDescriptor,
} from "ext:runtime/98_global_scope_shared.js";
const {
  ObjectDefineProperties,
  ObjectPrototypeIsPrototypeOf,
  SymbolFor,
  StringPrototypeToUpperCase,
  StringPrototypeSlice,
  ObjectDefineProperty,
  SymbolToStringTag,
} = primordials;

const location = core.loadExtScript("ext:deno_web/12_location.js");
const console = core.loadExtScript("ext:deno_web/01_console.js");
const webidl = core.loadExtScript("ext:deno_webidl/00_webidl.js");
const globalInterfaces = core.loadExtScript(
  "ext:deno_web/04_global_interfaces.js",
);
const loadLocks = core.createLazyLoader("ext:deno_web/locks.js");
import {
  NavigatorUAData,
  navigatorUAData,
} from "ext:runtime/97_navigator_user_agent_data.js";
// `localStorage`, `sessionStorage`, `Storage`, `alert`/`confirm`/`prompt`,
// and `navigator.gpu` are rarely accessed on the cold-start path. Their
// implementations come from `lazy_loaded_js` polyfills that we don't want
// to evaluate at snapshot build time. The descriptor entries below resolve
// each polyfill on first read.
let _webStorage;
const lazyWebStorage = () =>
  _webStorage ??
    (_webStorage = core.loadExtScript("ext:deno_webstorage/01_webstorage.js"));
let _prompt;
const lazyPrompt = () =>
  _prompt ?? (_prompt = core.loadExtScript("ext:runtime/41_prompt.js"));
let _webgpu;
const lazyWebGPU = () =>
  (_webgpu ??
    (_webgpu = core.loadExtScript("ext:deno_webgpu/00_init.js"))).loadWebGPU();
function loadWebGPU() {
  return lazyWebGPU();
}
// denext: Web MIDI (`navigator.requestMIDIAccess`, ext/midi), loaded on
// first use.
let _midi;
const lazyMidi = () =>
  _midi ?? (_midi = core.loadExtScript("ext:deno_midi/01_midi.js"));

/**
 * @param {string} arch
 * @param {string} platform
 * @returns {string}
 */
function getNavigatorPlatform(arch, platform) {
  switch (platform) {
    case "darwin":
      // On macOS, modern browsers return 'MacIntel' even if running on Apple Silicon.
      return "MacIntel";

    case "windows":
      // On Windows, modern browsers return 'Win32' even if running on a 64-bit version of Windows.
      // https://developer.mozilla.org/en-US/docs/Web/API/Navigator/platform#usage_notes
      return "Win32";

    case "linux":
      return `Linux ${arch}`;

    case "freebsd":
      if (arch === "x86_64") {
        return "FreeBSD amd64";
      }
      return `FreeBSD ${arch}`;

    case "solaris":
      return `SunOS ${arch}`;

    case "aix":
      return "AIX";

    default:
      return `${StringPrototypeToUpperCase(platform[0])}${
        StringPrototypeSlice(platform, 1)
      } ${arch}`;
  }
}

class Navigator {
  constructor() {
    webidl.illegalConstructor();
  }

  [SymbolFor("Deno.privateCustomInspect")](inspect, inspectOptions) {
    return inspect(
      console.createFilteredInspectProxy({
        object: this,
        evaluate: ObjectPrototypeIsPrototypeOf(NavigatorPrototype, this),
        keys: [
          "hardwareConcurrency",
          "userAgent",
          "language",
          "languages",
          "platform",
          "userAgentData",
        ],
      }),
      inspectOptions,
    );
  }
}

const navigator = webidl.createBranded(Navigator);

// `navigator.mediaDevices` (ext/webrtc's 02_media_devices.js): loaded on
// first access.
let _mediaDevicesMod;
const loadMediaDevices = () =>
  _mediaDevicesMod ??
    (_mediaDevicesMod = core.loadExtScript("ext:deno_webrtc/00_frontend.js")
      .module("mediaDevices"));

// wpt100:identity: WebRTC (ext/webrtc's 01_webrtc.js) for the Window-only
// RTCIdentityAssertion; the module loads once (98_global_scope_shared.js
// loads the same one).
let _webrtcWindowMod;
const loadWebRtcWindow = () =>
  _webrtcWindowMod ??
    (_webrtcWindowMod = core.loadExtScript("ext:deno_webrtc/00_frontend.js")
      .module("webrtc"));

function memoizeLazy(f) {
  let v_ = null;
  return () => {
    if (v_ === null) {
      v_ = f();
    }
    return v_;
  };
}

const numCpus = memoizeLazy(() => op_bootstrap_numcpus());
const userAgent = memoizeLazy(() => op_bootstrap_user_agent());
const language = memoizeLazy(() => op_bootstrap_language());
const platform = memoizeLazy(() =>
  getNavigatorPlatform(core.build.arch, core.build.os)
);

ObjectDefineProperties(Navigator.prototype, {
  gpu: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      const webgpu = loadWebGPU();
      webgpu.initGPU();
      return webgpu.gpu;
    },
  },
  hardwareConcurrency: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return numCpus();
    },
  },
  userAgent: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return userAgent();
    },
  },
  language: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return language();
    },
  },
  languages: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return [language()];
    },
  },
  mediaDevices: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return loadMediaDevices().getMediaDevices();
    },
  },
  locks: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return loadLocks().locks;
    },
  },
  platform: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return platform();
    },
  },
  userAgentData: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return navigatorUAData;
    },
  },
  // The origin's StorageManager (ext/opfs, DENEXT.md item 593).
  storage: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      webidl.assertBranded(this, NavigatorPrototype);
      return loadOpfs().storage;
    },
  },
  requestMIDIAccess: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    writable: true,
    value: function requestMIDIAccess(options = undefined) {
      webidl.assertBranded(this, NavigatorPrototype);
      return lazyMidi().requestMIDIAccess(options);
    },
  },
});
const NavigatorPrototype = Navigator.prototype;
ObjectDefineProperty(NavigatorPrototype, SymbolToStringTag, {
  __proto__: null,
  value: "Navigator",
  writable: false,
  enumerable: false,
  configurable: true,
});

const mainRuntimeGlobalProperties = {
  Location: location.locationConstructorDescriptor,
  location: location.locationDescriptor,
  Window: globalInterfaces.windowConstructorDescriptor,
  self: selfDescriptor,
  Navigator: core.propNonEnumerable(Navigator),
  navigator: core.propGetterOnly(() => navigator),
  NavigatorUAData: core.propNonEnumerable(NavigatorUAData),
  MediaDevices: core.propNonEnumerableLazyLoaded(
    (m) => m.MediaDevices,
    loadMediaDevices,
  ),
  MediaDeviceInfo: core.propNonEnumerableLazyLoaded(
    (m) => m.MediaDeviceInfo,
    loadMediaDevices,
  ),
  InputDeviceInfo: core.propNonEnumerableLazyLoaded(
    (m) => m.InputDeviceInfo,
    loadMediaDevices,
  ),
  OverconstrainedError: core.propNonEnumerableLazyLoaded(
    (m) => m.OverconstrainedError,
    loadMediaDevices,
  ),
  // wpt100:identity
  RTCIdentityAssertion: core.propNonEnumerableLazyLoaded(
    (m) => m.RTCIdentityAssertion,
    loadWebRtcWindow,
  ),
  RTCRtpScriptTransform: core.propNonEnumerableLazyLoaded(
    (m) => m.RTCRtpScriptTransform,
    loadEncodedTransform,
  ),
  RTCRtpSFrameDecryptor: core.propNonEnumerableLazyLoaded(
    (m) => m.RTCRtpSFrameDecryptor,
    loadSFrame,
  ),
  RTCRtpSFrameEncryptor: core.propNonEnumerableLazyLoaded(
    (m) => m.RTCRtpSFrameEncryptor,
    loadSFrame,
  ),
  alert: core.propWritableLazyLoaded((p) => p.alert, lazyPrompt),
  confirm: core.propWritableLazyLoaded((p) => p.confirm, lazyPrompt),
  prompt: core.propWritableLazyLoaded((p) => p.prompt, lazyPrompt),
  // Match the previous descriptor shape (get-only with a silent `set() {}`):
  // `webstorage_test.ts` relies on `globalThis.localStorage = 1` being
  // silently ignored rather than throwing.
  localStorage: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return lazyWebStorage().localStorage();
    },
    set() {},
  },
  sessionStorage: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return lazyWebStorage().sessionStorage();
    },
    set() {},
  },
  Storage: core.propNonEnumerableLazyLoaded((w) => w.Storage, lazyWebStorage),
  MIDIAccess: core.propNonEnumerableLazyLoaded((m) => m.MIDIAccess, lazyMidi),
  MIDIConnectionEvent: core.propNonEnumerableLazyLoaded(
    (m) => m.MIDIConnectionEvent,
    lazyMidi,
  ),
  MIDIInput: core.propNonEnumerableLazyLoaded((m) => m.MIDIInput, lazyMidi),
  MIDIInputMap: core.propNonEnumerableLazyLoaded(
    (m) => m.MIDIInputMap,
    lazyMidi,
  ),
  MIDIMessageEvent: core.propNonEnumerableLazyLoaded(
    (m) => m.MIDIMessageEvent,
    lazyMidi,
  ),
  MIDIOutput: core.propNonEnumerableLazyLoaded((m) => m.MIDIOutput, lazyMidi),
  MIDIOutputMap: core.propNonEnumerableLazyLoaded(
    (m) => m.MIDIOutputMap,
    lazyMidi,
  ),
  MIDIPort: core.propNonEnumerableLazyLoaded((m) => m.MIDIPort, lazyMidi),
};

// Not [Serializable]: structuredClone throws a DataCloneError.
{
  const { markNotSerializable } = core.loadExtScript(
    "ext:deno_web/13_message_port.js",
  );
  markNotSerializable(Navigator.prototype);
}

export { mainRuntimeGlobalProperties, memoizeLazy };
