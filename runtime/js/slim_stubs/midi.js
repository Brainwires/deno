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
    requestMIDIAccess: stub("navigator.requestMIDIAccess"),
    MIDIAccess: stub("MIDIAccess"),
    MIDIConnectionEvent: stub("MIDIConnectionEvent"),
    MIDIInput: stub("MIDIInput"),
    MIDIInputMap: stub("MIDIInputMap"),
    MIDIMessageEvent: stub("MIDIMessageEvent"),
    MIDIOutput: stub("MIDIOutput"),
    MIDIOutputMap: stub("MIDIOutputMap"),
    MIDIPort: stub("MIDIPort"),
  };
})();
