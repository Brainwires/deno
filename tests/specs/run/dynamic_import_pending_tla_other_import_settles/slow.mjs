// Stays in its top-level await until main.mjs releases it.
await new Promise((resolve) => {
  globalThis.releaseSlow = resolve;
  globalThis.slowStarted();
});
export default class Slow {}
