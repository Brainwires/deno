// Copyright 2018-2026 the Deno authors. MIT license.

// Test that the panic in https://github.com/denoland/deno/issues/11342 does not
// happen when calling worker.terminate() after fixing
// https://github.com/denoland/deno/issues/13705

function getCodeBlobUrl(code) {
  const blob = new Blob([code], { type: "text/javascript" });
  return URL.createObjectURL(blob);
}

const WORKER2 = getCodeBlobUrl(`
  console.log("Worker 2");
  self.postMessage(undefined);

  // Worker 1 terminates this worker while it sleeps synchronously, then
  // closes itself, so the terminate races worker 1's handle being dropped.
  // terminate() interrupts the wait (DENEXT.md item 613), as in browsers, so
  // the line below never prints; the test checks the race doesn't panic.
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1800);
  console.log("Finished sleeping in worker 2");
`);

const WORKER1 = getCodeBlobUrl(`
  console.log("Worker 1");
  const worker = new Worker(${JSON.stringify(WORKER2)}, { type: "module" });

  worker.addEventListener("message", () => {
    console.log("Terminating");
    worker.terminate();
    self.close();
  });
`);

new Worker(WORKER1, { type: "module" });

// Don't kill the process before worker 2 is finished.
setTimeout(() => {}, 3000);
