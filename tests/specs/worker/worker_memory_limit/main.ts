// Usage: main.ts <memoryMb> <mode>. Starts a worker with `deno.memoryMb`
// (`worker_grow.ts` for "grow", else `worker.ts` sent the mode), prints what it
// reports or the error event's message, then shows that the parent is still
// alive by running a second, unlimited worker. The worker must answer within
// 30 s, or the watchdog says so and fails the run (an error event that never
// comes would otherwise hang it).
const [memoryMb, mode] = Deno.args;

const watchdog = setTimeout(() => {
  console.log("no message or error event from the worker within 30 s");
  Deno.exit(1);
}, 30_000);

function runAnotherWorker() {
  const worker = new Worker(import.meta.resolve("./worker.ts"), {
    type: "module",
  });
  worker.onmessage = (e) => {
    console.log(`parent still running, second worker: ${e.data}`);
    worker.terminate();
  };
  worker.postMessage("fixed");
}

const worker = new Worker(
  import.meta.resolve(mode === "grow" ? "./worker_grow.ts" : "./worker.ts"),
  { type: "module", deno: { memoryMb: Number(memoryMb) } },
);

worker.onmessage = (e) => {
  clearTimeout(watchdog);
  console.log(e.data);
  worker.terminate();
  runAnotherWorker();
};

worker.onerror = (e) => {
  clearTimeout(watchdog);
  e.preventDefault();
  console.log(e.message);
  runAnotherWorker();
};

worker.postMessage(mode);
