// `worker.terminate()` must stop a worker spinning in a TurboFan-optimized
// loop within a few seconds (denoland/rusty_v8#2088).
const guard = setTimeout(() => {
  console.log("timed out: a worker kept the test from finishing");
  Deno.exit(1);
}, 90_000);

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function check(variant) {
  const buffer = new SharedArrayBuffer(4);
  const counter = new Int32Array(buffer);
  const worker = new Worker(new URL("./worker.mjs", import.meta.url), {
    type: "module",
  });
  const running = new Promise((resolve, reject) => {
    worker.onmessage = resolve;
    worker.onerror = (e) => {
      e.preventDefault();
      reject(new Error(`${variant}: ${e.message}`));
    };
  });
  worker.postMessage({ variant, buffer });
  await running;
  // Let it spin in the optimized loop.
  await delay(500);
  const before = Atomics.load(counter, 0);
  await delay(100);
  if (Atomics.load(counter, 0) === before) {
    console.log(`${variant}: the loop was not running before terminate()`);
    Deno.exit(1);
  }
  worker.terminate();
  // Stopped once the counter holds still for 500 ms; give it 5 s.
  const deadline = Date.now() + 5_000;
  let last = Atomics.load(counter, 0);
  let stillSince = Date.now();
  while (Date.now() - stillSince < 500) {
    if (Date.now() > deadline) {
      console.log(`${variant}: still running 5 s after terminate()`);
      Deno.exit(1);
    }
    await delay(25);
    const now = Atomics.load(counter, 0);
    if (now !== last) {
      last = now;
      stillSince = Date.now();
    }
  }
  console.log(`${variant}: stopped`);
}

for (const variant of ["numeric", "fill", "push"]) {
  await check(variant);
}
clearTimeout(guard);
