// Hot loops that TurboFan optimizes (warmed up first), each bumping a shared
// counter so the parent can see whether the loop still runs after
// `terminate()`. denoland/rusty_v8#2088: on V8 15.0 an optimized loop calling
// `Array.prototype.fill` was never interrupted by `terminate_execution()`.
const loops = {
  // A loop with no calls.
  numeric(counter, limit) {
    let x = 0.5;
    for (let i = 0; i !== limit; i++) {
      x = x * 1.000001 + i % 7;
      counter[0] = i;
    }
    return x;
  },
  // The issue's script: a fresh array longer than 16 elements, filled. V8
  // initialises it with a loop of its own, whose stack check elision took the
  // enclosing loop's interrupt check with it (DENEXT.md item 639).
  fill(counter, limit) {
    let x;
    for (let i = 0; i !== limit; i++) {
      x = new Array(64).fill(1);
      counter[0] = i;
    }
    return x;
  },
  // The issue's script (d): a growing array of objects.
  push(counter, limit) {
    let a = [];
    for (let i = 0; i !== limit; i++) {
      a.push({ x: a.length });
      if (a.length > 4096) a = [];
      counter[0] = i;
    }
    return a;
  },
};

self.onmessage = ({ data: { variant, buffer } }) => {
  const counter = new Int32Array(buffer);
  const loop = loops[variant];
  // Warm up with bounded runs so the loop is optimized before it spins.
  for (let i = 0; i < 2000; i++) loop(counter, 2000);
  self.postMessage("running");
  // `i !== -1` never holds: the same optimized loop, now unbounded.
  loop(counter, -1);
};
