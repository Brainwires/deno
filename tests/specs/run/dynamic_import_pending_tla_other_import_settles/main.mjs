// denoland/deno#37259: an `import()` of a module still in its top-level
// await, made from code that another dynamic import's settling resumed, must
// wait for that top-level await.
const started = new Promise((resolve) => globalThis.slowStarted = resolve);
const first = import("./slow.mjs");
await started;
await import("./other.mjs");
const second = import("./slow.mjs").then(
  (ns) => `default is ${typeof ns.default}`,
  (e) => `threw ${e.message}`,
);
globalThis.releaseSlow();
console.log(JSON.stringify({
  second: await second,
  first: `default is ${typeof (await first).default}`,
}));
