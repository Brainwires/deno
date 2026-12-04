// Copyright 2026 the Denext authors. MIT license.

// A worker that spins in a synchronous loop, bumping a shared counter, is
// stopped by terminate(): the counter stops moving.

const counter = new Int32Array(new SharedArrayBuffer(8));
const url = URL.createObjectURL(
  new Blob([
    `onmessage = (e) => {
      const counter = new Int32Array(e.data);
      Atomics.store(counter, 1, 1);
      while (true) Atomics.add(counter, 0, 1);
    };`,
  ], { type: "application/javascript" }),
);

const delay = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitUntilSpinning() {
  for (let i = 0; i < 1000 && Atomics.load(counter, 1) === 0; i++) {
    await delay(10);
  }
  if (Atomics.load(counter, 1) === 0) throw new Error("worker never started");
}

async function assertStopped() {
  // Give the interrupt time to land, then check the counter stays put.
  await delay(200);
  const count = Atomics.load(counter, 0);
  await delay(200);
  if (Atomics.load(counter, 0) !== count) {
    console.log("still running");
    Deno.exit(1);
  }
}

const mode = Deno.args[0];
const worker = new Worker(url, { type: "module" });
worker.postMessage(counter.buffer);
if (mode === "before_start") {
  // The worker thread is most likely still creating its isolate.
  worker.terminate();
  await assertStopped();
} else if (mode === "dispose") {
  await waitUntilSpinning();
  await worker[Symbol.asyncDispose]();
  const count = Atomics.load(counter, 0);
  await delay(100);
  if (Atomics.load(counter, 0) !== count) {
    console.log("still running");
    Deno.exit(1);
  }
} else {
  await waitUntilSpinning();
  worker.terminate();
  await assertStopped();
}
URL.revokeObjectURL(url);
console.log("stopped");
