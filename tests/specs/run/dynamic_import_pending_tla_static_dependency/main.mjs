// denoland/deno#37261: an `import()` of a module still in its top-level
// await because it is a static dependency of another dynamic import must
// wait for that top-level await.
const started = new Promise((resolve) => globalThis.slowStarted = resolve);
const first = import("./parent.mjs");
await started;
await new Promise((resolve) => setTimeout(resolve, 0));
const second = import("./slow.mjs").then(
  (ns) => `default is ${typeof ns.default}`,
  (e) => `threw ${e.message}`,
);
globalThis.releaseSlow();
const third = await second;
console.log(JSON.stringify({
  second: third,
  parent: (await first).parent,
}));
