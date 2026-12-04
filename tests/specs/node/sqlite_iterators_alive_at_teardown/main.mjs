import { fillWithIterators } from "./fill.mjs";

// A crash in teardown kills the process; a hang is cut short here.
const guard = setTimeout(() => {
  console.log("timed out");
  Deno.exit(1);
}, 60_000);

function runWorker(mode) {
  const worker = new Worker(new URL("./worker.mjs", import.meta.url), {
    type: "module",
  });
  return new Promise((resolve, reject) => {
    worker.onerror = (e) => {
      e.preventDefault();
      reject(new Error(`worker (${mode}) failed: ${e.message}`));
    };
    worker.onmessage = () => {
      if (mode !== "close") worker.terminate();
      // Give a closing worker's teardown time to run.
      setTimeout(resolve, mode === "close" ? 200 : 0);
    };
    worker.postMessage(mode);
  });
}

for (let i = 0; i < 3; i++) {
  for (const mode of ["terminate", "busy", "close"]) {
    await runWorker(mode);
  }
}
console.log("workers done");

// The main isolate exits with its own iterators alive.
globalThis.live = fillWithIterators(2000);
clearTimeout(guard);
console.log("main done");
