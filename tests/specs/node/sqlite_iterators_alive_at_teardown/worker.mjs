import { fillWithIterators } from "./fill.mjs";

self.onmessage = ({ data: mode }) => {
  globalThis.live = fillWithIterators(2000);
  if (mode === "close") {
    // The worker ends itself with the iterators alive.
    self.postMessage("ready");
    self.close();
    return;
  }
  self.postMessage("ready");
  if (mode === "busy") {
    // Still allocating when the parent terminates it.
    let junk = [];
    for (;;) {
      junk.push(new Array(64).fill(junk.length));
      if (junk.length > 4096) junk = [];
    }
  }
};
