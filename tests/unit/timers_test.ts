// Copyright 2018-2026 the Deno authors. MIT license.

// deno-lint-ignore-file no-console

import {
  assert,
  assertEquals,
  assertNotEquals,
  delay,
  execCode,
  unreachable,
} from "./test_util.ts";

Deno.test(async function functionParameterBindingSuccess() {
  const { promise, resolve } = Promise.withResolvers<void>();
  let count = 0;

  const nullProto = (newCount: number) => {
    count = newCount;
    resolve();
  };

  Reflect.setPrototypeOf(nullProto, null);

  setTimeout(nullProto, 500, 1);
  await promise;
  // count should be reassigned
  assertEquals(count, 1);
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they don't support string eval callbacks.
Deno.test.ignore(async function stringifyAndEvalNonFunctions() {
  // eval can only access global scope
  const global = globalThis as unknown as {
    globalPromise: ReturnType<typeof Promise.withResolvers<void>>;
    globalCount: number;
  };

  global.globalPromise = Promise.withResolvers<void>();
  global.globalCount = 0;

  const notAFunction =
    "globalThis.globalCount++; globalThis.globalPromise.resolve();" as unknown as () =>
      void;

  setTimeout(notAFunction, 500);

  await global.globalPromise.promise;

  // count should be incremented
  assertEquals(global.globalCount, 1);

  Reflect.deleteProperty(global, "globalPromise");
  Reflect.deleteProperty(global, "globalCount");
});

Deno.test(async function timeoutSuccess() {
  const { promise, resolve } = Promise.withResolvers<void>();
  let count = 0;
  setTimeout(() => {
    count++;
    resolve();
  }, 500);
  await promise;
  // count should increment
  assertEquals(count, 1);
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they don't support string eval callbacks.
Deno.test.ignore(async function timeoutEvalNoScopeLeak() {
  // eval can only access global scope
  const global = globalThis as unknown as {
    globalPromise: ReturnType<typeof Promise.withResolvers<Error>>;
  };
  global.globalPromise = Promise.withResolvers();
  setTimeout(
    `
    try {
      console.log(core);
      globalThis.globalPromise.reject(new Error("Didn't throw."));
    } catch (error) {
      globalThis.globalPromise.resolve(error);
    }` as unknown as () => void,
    0,
  );
  const error = await global.globalPromise.promise;
  assertEquals(error.name, "ReferenceError");
  Reflect.deleteProperty(global, "globalPromise");
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they don't support string eval callbacks.
Deno.test.ignore(async function evalPrimordial() {
  const global = globalThis as unknown as {
    globalPromise: ReturnType<typeof Promise.withResolvers<void>>;
  };
  global.globalPromise = Promise.withResolvers<void>();
  const originalEval = globalThis.eval;
  let wasCalled = false;
  globalThis.eval = (argument) => {
    wasCalled = true;
    return originalEval(argument);
  };
  setTimeout(
    "globalThis.globalPromise.resolve();" as unknown as () => void,
    0,
  );
  await global.globalPromise.promise;
  assert(!wasCalled);
  Reflect.deleteProperty(global, "globalPromise");
  globalThis.eval = originalEval;
});

Deno.test(async function timeoutCancelSuccess() {
  let count = 0;
  const id = setTimeout(() => {
    count++;
  }, 1);
  // Cancelled, count should not increment
  clearTimeout(id);
  await delay(600);
  assertEquals(count, 0);
});

Deno.test(async function timeoutCancelMultiple() {
  function uncalled(): never {
    throw new Error("This function should not be called.");
  }

  // Set timers and cancel them in the same order.
  const t1 = setTimeout(uncalled, 10);
  const t2 = setTimeout(uncalled, 10);
  const t3 = setTimeout(uncalled, 10);
  clearTimeout(t1);
  clearTimeout(t2);
  clearTimeout(t3);

  // Set timers and cancel them in reverse order.
  const t4 = setTimeout(uncalled, 20);
  const t5 = setTimeout(uncalled, 20);
  const t6 = setTimeout(uncalled, 20);
  clearTimeout(t6);
  clearTimeout(t5);
  clearTimeout(t4);

  // Sleep until we're certain that the cancelled timers aren't gonna fire.
  await delay(50);
});

Deno.test(async function timeoutCancelInvalidSilentFail() {
  // Expect no panic
  const { promise, resolve } = Promise.withResolvers<void>();
  let count = 0;
  const id = setTimeout(() => {
    count++;
    // Should have no effect
    clearTimeout(id);
    resolve();
  }, 500);
  await promise;
  assertEquals(count, 1);

  // Should silently fail (no panic)
  clearTimeout(2147483647);
});

Deno.test(async function intervalSuccess() {
  const { promise, resolve } = Promise.withResolvers<void>();
  let count = 0;
  const id = setInterval(() => {
    count++;
    clearInterval(id);
    resolve();
  }, 100);
  await promise;
  // Clear interval
  clearInterval(id);
  // count should increment twice
  assertEquals(count, 1);
  // Similar false async leaking alarm.
  // Force next round of polling.
  await delay(0);
});

Deno.test(async function intervalCancelSuccess() {
  let count = 0;
  const id = setInterval(() => {
    count++;
  }, 1);
  clearInterval(id);
  await delay(500);
  assertEquals(count, 0);
});

Deno.test(async function intervalOrdering() {
  const timers = [] as NodeJS.Timeout[];
  let timeouts = 0;
  function onTimeout() {
    ++timeouts;
    for (let i = 1; i < timers.length; i++) {
      clearTimeout(timers[i]);
    }
  }
  for (let i = 0; i < 10; i++) {
    timers[i] = setTimeout(onTimeout, 1);
  }
  await delay(500);
  assertEquals(timeouts, 1);
});

Deno.test(function intervalCancelInvalidSilentFail() {
  // Should silently fail (no panic)
  clearInterval(2147483647);
});

// If a repeating timer is dispatched, the next interval that should first is based on
// when the timer is dispatched, not when the timer handler completes.
Deno.test(async function callbackTakesLongerThanInterval() {
  const { promise, resolve } = Promise.withResolvers<void>();
  const output: number[] = [];
  let last = 0;
  const id = setInterval(() => {
    const now = performance.now();
    if (last > 0) {
      output.push(now - last);
      if (output.length >= 10) {
        resolve();
        clearTimeout(id);
      }
    }
    last = now;
    while (performance.now() - now < 300) {
      /* hot loop */
    }
  }, 100);
  await promise;
  const total = output.reduce((t, n) => t + n, 0) / output.length;
  console.log(output);
  assert(total < 350 && total > 299, "Total was out of range: " + total);
});

// https://github.com/denoland/deno/issues/11398
Deno.test(async function clearTimeoutAfterNextTimerIsDue1() {
  const { promise, resolve } = Promise.withResolvers<void>();

  setTimeout(() => {
    resolve();
  }, 300);

  const interval = setInterval(() => {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 400);
    // Both the interval and the timeout's due times are now in the past.
    clearInterval(interval);
  }, 100);

  await promise;
});

// https://github.com/denoland/deno/issues/11398
Deno.test(async function clearTimeoutAfterNextTimerIsDue2() {
  const { promise, resolve } = Promise.withResolvers<void>();

  const timeout1 = setTimeout(unreachable, 100);

  setTimeout(() => {
    resolve();
  }, 200);

  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 300);
  // Both of the timeouts' due times are now in the past.
  clearTimeout(timeout1);

  await promise;
});

Deno.test(async function fireCallbackImmediatelyWhenDelayOverMaxValue() {
  let count = 0;
  setTimeout(() => {
    count++;
  }, 2 ** 31);
  await delay(1);
  assertEquals(count, 1);
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they bind `this` to the Timeout object.
Deno.test.ignore(async function timeoutCallbackThis() {
  const { promise, resolve } = Promise.withResolvers<void>();
  let capturedThis: unknown;
  const obj = {
    foo() {
      capturedThis = this;
      resolve();
    },
  };
  setTimeout(obj.foo, 1);
  await promise;
  assertEquals(capturedThis, globalThis);
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they don't check `this` binding.
Deno.test.ignore(async function timeoutBindThis() {
  const thisCheckPassed = [null, undefined, globalThis];

  const thisCheckFailed = [
    0,
    "",
    true,
    false,
    {},
    [],
    "foo",
    () => {},
    Object.prototype,
  ];

  for (const thisArg of thisCheckPassed) {
    const { promise, resolve } = Promise.withResolvers<void>();
    let hasThrown = 0;
    try {
      setTimeout.call(thisArg, () => resolve(), 1);
      hasThrown = 1;
    } catch (err) {
      if (err instanceof TypeError) {
        hasThrown = 2;
      } else {
        hasThrown = 3;
      }
    }
    await promise;
    assertEquals(hasThrown, 1);
  }

  for (const thisArg of thisCheckFailed) {
    let hasThrown = 0;
    try {
      setTimeout.call(thisArg, () => {}, 1);
      hasThrown = 1;
    } catch (err) {
      if (err instanceof TypeError) {
        hasThrown = 2;
      } else {
        hasThrown = 3;
      }
    }
    assertEquals(hasThrown, 2);
  }
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they use `+timeout` to convert, not webidl.
Deno.test.ignore(function clearTimeoutShouldConvertToNumber() {
  let called = false;
  const obj = {
    valueOf(): number {
      called = true;
      return 1;
    },
  };
  clearTimeout((obj as unknown) as number);
  assert(called);
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they don't throw on BigInt delay.
Deno.test.ignore(function setTimeoutShouldThrowWithBigint() {
  let hasThrown = 0;
  try {
    setTimeout(() => {}, (1n as unknown) as number);
    hasThrown = 1;
  } catch (err) {
    if (err instanceof TypeError) {
      hasThrown = 2;
    } else {
      hasThrown = 3;
    }
  }
  assertEquals(hasThrown, 2);
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and clearTimeout uses `+timeout` to convert.
Deno.test.ignore(function clearTimeoutShouldThrowWithBigint() {
  let hasThrown = 0;
  try {
    clearTimeout((1n as unknown) as number);
    hasThrown = 1;
  } catch (err) {
    if (err instanceof TypeError) {
      hasThrown = 2;
    } else {
      hasThrown = 3;
    }
  }
  assertEquals(hasThrown, 2);
});

Deno.test(function testFunctionName() {
  assertEquals(clearTimeout.name, "clearTimeout");
  assertEquals(clearInterval.name, "clearInterval");
});

// TODO(bartlomieju): this test is not valid, because Node.js timers are
// used as the default and they have different function parameter lengths.
Deno.test.ignore(function testFunctionParamsLength() {
  assertEquals(setTimeout.length, 1);
  assertEquals(setInterval.length, 1);
  assertEquals(clearTimeout.length, 0);
  assertEquals(clearInterval.length, 0);
});

Deno.test(function clearTimeoutAndClearIntervalNotBeEquals() {
  assertNotEquals(clearTimeout, clearInterval);
});

Deno.test(async function timerOrdering() {
  const array: number[] = [];
  const { promise: donePromise, resolve } = Promise.withResolvers<void>();

  function push(n: number) {
    array.push(n);
    if (array.length === 6) {
      resolve();
    }
  }

  setTimeout(() => {
    push(1);
    setTimeout(() => push(4));
  }, 0);
  setTimeout(() => {
    push(2);
    setTimeout(() => push(5));
  }, 0);
  setTimeout(() => {
    push(3);
    setTimeout(() => push(6));
  }, 0);

  await donePromise;

  assertEquals(array, [1, 2, 3, 4, 5, 6]);
});

Deno.test(async function timerBasicMicrotaskOrdering() {
  let s = "";
  let count = 0;
  const { promise, resolve } = Promise.withResolvers<void>();
  setTimeout(() => {
    Promise.resolve().then(() => {
      count++;
      s += "de";
      if (count === 2) {
        resolve();
      }
    });
  });
  setTimeout(() => {
    count++;
    s += "no";
    if (count === 2) {
      resolve();
    }
  });
  await promise;
  assertEquals(s, "deno");
});

Deno.test(async function timerNestedMicrotaskOrdering() {
  let s = "";
  const { promise, resolve } = Promise.withResolvers<void>();
  s += "0";
  setTimeout(() => {
    s += "4";
    setTimeout(() => (s += "A"));
    Promise.resolve()
      .then(() => {
        setTimeout(() => {
          s += "B";
          resolve();
        });
      })
      .then(() => {
        s += "5";
      });
  });
  setTimeout(() => (s += "6"));
  Promise.resolve().then(() => (s += "2"));
  Promise.resolve().then(() =>
    setTimeout(() => {
      s += "7";
      Promise.resolve()
        .then(() => (s += "8"))
        .then(() => {
          s += "9";
        });
    })
  );
  Promise.resolve().then(() => Promise.resolve().then(() => (s += "3")));
  s += "1";
  await promise;
  assertEquals(s, "0123456789AB");
});

Deno.test(function testQueueMicrotask() {
  assertEquals(typeof queueMicrotask, "function");
});

Deno.test(async function timerIgnoresDateOverride() {
  const OriginalDate = Date;
  const { promise, resolve, reject } = Promise.withResolvers<void>();
  let hasThrown = 0;
  try {
    const overrideCalled: () => number = () => {
      reject("global Date override used over original Date object");
      return 0;
    };
    const DateOverride = () => {
      overrideCalled();
    };
    globalThis.Date = DateOverride as DateConstructor;
    globalThis.Date.now = overrideCalled;
    globalThis.Date.UTC = overrideCalled;
    globalThis.Date.parse = overrideCalled;
    queueMicrotask(() => {
      resolve();
    });
    await promise;
    hasThrown = 1;
  } catch (err) {
    if (typeof err === "string") {
      assertEquals(err, "global Date override used over original Date object");
      hasThrown = 2;
    } else if (err instanceof TypeError) {
      hasThrown = 3;
    } else {
      hasThrown = 4;
    }
  } finally {
    globalThis.Date = OriginalDate;
  }
  assertEquals(hasThrown, 1);
});

Deno.test({
  name: "unrefTimer",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer = setTimeout(() => console.log("1"), 1);
      Deno.unrefTimer(timer);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "");
  },
});

// denext: an unref'd timer that is already due once the main module has run
// still doesn't fire when nothing else keeps the loop alive, as in Node.js
// (libuv runs a loop's timers only while it is alive). A slow or starved
// main module made the 1 ms timer of "unrefTimer" due before the first
// iteration; this one waits it out on purpose.
Deno.test({
  name:
    "unrefTimer - an unref'd timer already due at the end of the main module",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer = setTimeout(() => console.log("1"), 1);
      Deno.unrefTimer(timer);
      const end = Date.now() + 50;
      while (Date.now() < end) {}
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "");
  },
});

Deno.test({
  name: "unrefTimer - mix ref and unref 1",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer1 = setTimeout(() => console.log("1"), 200);
      const timer2 = setTimeout(() => console.log("2"), 400);
      const timer3 = setTimeout(() => console.log("3"), 600);
      Deno.unrefTimer(timer3);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "1\n2\n");
  },
});

Deno.test({
  name: "unrefTimer - mix ref and unref 2",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer1 = setTimeout(() => console.log("1"), 200);
      const timer2 = setTimeout(() => console.log("2"), 400);
      const timer3 = setTimeout(() => console.log("3"), 600);
      Deno.unrefTimer(timer1);
      Deno.unrefTimer(timer2);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "1\n2\n3\n");
  },
});

Deno.test({
  name: "unrefTimer - unref interval",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      let i = 0;
      const timer1 = setInterval(() => {
        console.log("1");
        i++;
        if (i === 5) {
          Deno.unrefTimer(timer1);
        }
      }, 10);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "1\n1\n1\n1\n1\n");
  },
});

Deno.test({
  name: "unrefTimer - unref then ref 1",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer1 = setTimeout(() => console.log("1"), 10);
      Deno.unrefTimer(timer1);
      Deno.refTimer(timer1);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "1\n");
  },
});

Deno.test({
  name: "unrefTimer - unref then ref",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer1 = setTimeout(() => {
        console.log("1");
        Deno.refTimer(timer2);
      }, 10);
      const timer2 = setTimeout(() => console.log("2"), 20);
      Deno.unrefTimer(timer2);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "1\n2\n");
  },
});

Deno.test({
  name: "unrefTimer - invalid calls do nothing",
  fn: () => {
    Deno.unrefTimer(NaN);
    Deno.refTimer(NaN);
  },
});

// The global setTimeout / setInterval return Node.js `Timeout` objects; their
// numeric ids (`+timer`) are looked up in core's single timer map, so
// `Deno.unrefTimer` / `Deno.refTimer` reach them.
Deno.test({
  name: "unrefTimer - numeric id of a timeout",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer = setTimeout(() => console.log("kept alive"), 100);
      Deno.unrefTimer(+timer);
      console.log(timer.hasRef());
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "false\n");
  },
});

Deno.test({
  name: "refTimer - numeric id of a timeout",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timer = setTimeout(() => console.log("1"), 10);
      timer.unref();
      Deno.refTimer(+timer);
      console.log(timer.hasRef());
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "true\n1\n");
  },
});

Deno.test({
  name: "unrefTimer - numeric id of an interval",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      let i = 0;
      const timer = setInterval(() => {
        console.log(++i);
        if (i === 3) Deno.unrefTimer(+timer);
        // Bounded, so a broken unref can't hang the test.
        if (i === 20) clearInterval(timer);
      }, 10);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "1\n2\n3\n");
  },
});

Deno.test({
  name: "refTimer - numeric id of an interval",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      let i = 0;
      const timer = setInterval(() => {
        console.log(++i);
        if (i === 3) clearInterval(timer);
      }, 10);
      timer.unref();
      Deno.refTimer(+timer);
      console.log(timer.hasRef());
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "true\n1\n2\n3\n");
  },
});

Deno.test(async function clearTimeoutNumericIdOfTimeout() {
  let fired = false;
  const timer = setTimeout(() => {
    fired = true;
  }, 10);
  clearTimeout(+timer);
  await delay(30);
  assert(!fired);
});

Deno.test(async function clearIntervalNumericIdOfInterval() {
  let ticks = 0;
  const timer = setInterval(() => {
    ticks++;
  }, 5);
  clearInterval(+timer);
  await delay(30);
  assertEquals(ticks, 0);
});

Deno.test({
  name: "timeout converted to an interval in its callback keeps a live id",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const core = Deno[Deno.internal].core;
      let n = 0;
      let oldId = 0;
      const timer = setTimeout(function () {
        n++;
        if (n === 1) {
          oldId = +timer;
          this._repeat = 10;
          return;
        }
        if (n === 2) {
          console.log(+timer !== oldId);
          console.log(core.getTimer(oldId) === undefined);
          console.log(core.getTimer(+timer)[core.kTimerOwner] === timer);
          // The new id reaches the timer: once unref'd, the process exits.
          Deno.unrefTimer(+timer);
          console.log(timer.hasRef());
        }
        // Bounded, so a broken unref can't hang the test.
        if (n === 20) clearInterval(timer);
      }, 10);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "true\ntrue\ntrue\nfalse\n");
  },
});

Deno.test({
  name: "timer map returns to its baseline once timers end",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const core = Deno[Deno.internal].core;
      const base = core.getActiveTimers().length;
      for (let i = 0; i < 50; i++) setTimeout(() => {}, 1);
      const cleared = setTimeout(() => {}, 1000);
      clearTimeout(+cleared);
      const closed = setTimeout(() => {}, 1000);
      closed.close();
      const refreshed = setTimeout(() => {}, 1);
      setTimeout(() => refreshed.refresh(), 5);
      let ticks = 0;
      const interval = setInterval(() => {
        if (++ticks === 3) clearInterval(+interval);
      }, 1);
      let n = 0;
      const converted = setTimeout(function () {
        if (++n === 1) this._repeat = 1;
        else if (n === 3) clearInterval(converted);
      }, 1);
      console.log(core.getActiveTimers().length - base);
      setTimeout(() => {
        // Only this callback's own timer is still tracked.
        console.log(core.getActiveTimers().length - base);
      }, 100);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "54\n1\n");
  },
});

// As in Node.js, a numeric id reaches a timer only once the timer handed it
// out (`[Symbol.toPrimitive]()`, e.g. `+timer`). A guessed id does nothing,
// which also keeps runtime-internal (system) timers, such as a node:net
// socket's idle timeout, out of reach. These tests read the id through the
// internal `timerId` symbol, which doesn't hand it out.
Deno.test({
  name: "numeric timer APIs leave system timers alone",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      import net from "node:net";
      const socket = new net.Socket();
      socket.setTimeout(30, () => {
        console.log("socket timeout");
        socket.destroy();
      });
      const symbol = (o, name) =>
        Object.getOwnPropertySymbols(o).find((s) => s.description === name);
      const systemTimer = socket[symbol(socket, "timeout")];
      const id = systemTimer[symbol(systemTimer, "timerId")];
      console.log(typeof id);
      Deno.refTimer(id);
      console.log(systemTimer.hasRef());
      systemTimer.ref();
      Deno.unrefTimer(id);
      console.log(systemTimer.hasRef());
      systemTimer.unref();
      clearTimeout(id);
      clearInterval(id);
      clearTimeout(String(id));
      console.log(systemTimer._destroyed);
      // The system timer is unref'd: keep the process alive past it.
      setTimeout(() => {}, 200);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "number\nfalse\ntrue\nfalse\nsocket timeout\n");
  },
});

Deno.test({
  name: "numeric timer APIs ignore a guessed id of a user timer",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const first = setTimeout(() => {}, 1000);
      const firstId = +first;
      clearTimeout(firstId);
      const timer = setTimeout(() => console.log("fired"), 20);
      const kTimerId = Object.getOwnPropertySymbols(timer)
        .find((s) => s.description === "timerId");
      // The neighbouring id, never handed out by the timer itself.
      const guessed = timer[kTimerId];
      console.log(guessed === firstId + 1);
      clearTimeout(guessed);
      clearInterval(guessed);
      clearTimeout(String(guessed));
      Deno.unrefTimer(guessed);
      console.log(timer._destroyed, timer.hasRef());
      // Once handed out, the same id works.
      const other = setTimeout(() => console.log("unexpected"), 10);
      clearTimeout(+other);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "true\nfalse true\nfired\n");
  },
});

Deno.test({
  name: "AbortSignal.timeout() with no listeners",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const signal = AbortSignal.timeout(2000);

      // This unref timer expires before the signal, and if it does expire, then
      // it means the signal has kept the event loop alive.
      const timer = setTimeout(() => console.log("Unexpected!"), 1500);
      Deno.unrefTimer(timer);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "");
  },
});

Deno.test({
  name: "AbortSignal.timeout() with listeners",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const signal = AbortSignal.timeout(1000);
      signal.addEventListener("abort", () => console.log("Event fired!"));
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "Event fired!\n");
  },
});

Deno.test({
  name: "AbortSignal.timeout() with removed listeners",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const signal = AbortSignal.timeout(2000);

      const callback = () => console.log("Unexpected: Event fired");
      signal.addEventListener("abort", callback);

      setTimeout(() => {
        console.log("Removing the listener.");
        signal.removeEventListener("abort", callback);
      }, 500);

      Deno.unrefTimer(
        setTimeout(() => console.log("Unexpected: Unref timer"), 1500)
      );
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "Removing the listener.\n");
  },
});

Deno.test({
  name: "AbortSignal.timeout() with onabort set to null",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const signal = AbortSignal.timeout(2000);

      signal.onabort = () => console.log("Unexpected: Event fired");
      signal.onabort = null;

      Deno.unrefTimer(
        setTimeout(() => console.log("Unexpected: Unref timer"), 1500)
      );
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "");
  },
});

Deno.test({
  name: "AbortSignal.timeout() with listener for a non-abort event",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const signal = AbortSignal.timeout(2000);

      signal.addEventListener("someOtherEvent", () => {
        console.log("Unexpected: someOtherEvent called");
      });

      Deno.unrefTimer(
        setTimeout(() => console.log("Unexpected: Unref timer"), 1500)
      );
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "");
  },
});

// An aborted AbortSignal.any() never fires again: its listeners must not keep
// its other timeout sources (and the event loop) alive. Node exits here.
Deno.test({
  name: "AbortSignal.any() of timeouts releases the later timer once aborted",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const signal = AbortSignal.any([
        AbortSignal.timeout(100),
        AbortSignal.timeout(2000),
      ]);
      signal.addEventListener("abort", () => console.log("aborted"));

      Deno.unrefTimer(
        setTimeout(() => console.log("Unexpected: Unref timer"), 1500)
      );
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "aborted\n");
  },
});

// The same with a once listener (as `events.once()` adds), which the event
// target drops without going through removeEventListener.
Deno.test({
  name: "AbortSignal.any() of timeouts with a once listener releases the timer",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const signal = AbortSignal.any([
        AbortSignal.timeout(100),
        AbortSignal.timeout(2000),
      ]);
      signal.addEventListener("abort", () => console.log("aborted"), {
        once: true,
      });

      Deno.unrefTimer(
        setTimeout(() => console.log("Unexpected: Unref timer"), 1500)
      );
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "aborted\n");
  },
});

// A listener removed from a timeout source leaves the timer refed while an
// AbortSignal.any() over it still listens.
Deno.test({
  name:
    "AbortSignal.timeout() stays refed for a listening AbortSignal.any() after its own listener goes",
  permissions: { run: true, read: true },
  fn: async () => {
    const [statusCode, output] = await execCode(`
      const timeout = AbortSignal.timeout(500);
      const signal = AbortSignal.any([timeout]);
      signal.addEventListener("abort", () => console.log("aborted"));
      const own = () => {};
      timeout.addEventListener("abort", own);
      timeout.removeEventListener("abort", own);
    `);
    assertEquals(statusCode, 0);
    assertEquals(output, "aborted\n");
  },
});

Deno.test({
  name: "AbortSignal.timeout() with large delay does not abort immediately",
  fn: async () => {
    const signal = AbortSignal.timeout(2 ** 53 - 1);
    await delay(50);
    assert(!signal.aborted);
  },
});

// Regression test for https://github.com/denoland/deno/issues/19866
Deno.test({
  name: "regression for #19866",
  fn: async () => {
    const timeoutsFired = [];

    // deno-lint-ignore require-await
    async function start(n: number) {
      let i = 0;
      const intervalId = setInterval(() => {
        i++;
        if (i > 2) {
          clearInterval(intervalId!);
        }
        timeoutsFired.push(n);
      }, 20);
    }

    for (let n = 0; n < 100; n++) {
      start(n);
    }

    // 3s should be plenty of time for all the intervals to fire
    // but it might still be flaky on CI.
    await new Promise((resolve) => setTimeout(resolve, 3000));
    assertEquals(timeoutsFired.length, 300);
  },
});

// Regression test for https://github.com/denoland/deno/issues/20367
Deno.test({
  name: "regression for #20367",
  fn: async () => {
    const { promise, resolve } = Promise.withResolvers<number>();
    const start = performance.now();
    setTimeout(() => {
      const end = performance.now();
      resolve(end - start);
    }, 1000);
    clearTimeout(setTimeout(() => {}, 1000));

    const result = await promise;
    assert(result >= 1000);
  },
});

// Regression test for https://github.com/denoland/deno/issues/20663
Deno.test({
  name: "regression for #20663",
  fn: () => {
    AbortSignal.timeout(2000);
  },
});

// A chain of immediates used to starve the reactor, which was polled once in
// 61 loop iterations: a `Deno.Conn` echo took about 118 immediates. A due
// timer is checked beside it (timers were not starved).
Deno.test(async function ioAndTimersProgressBetweenImmediates() {
  const listener = Deno.listen({ hostname: "127.0.0.1", port: 0 });
  const echo = (async () => {
    const conn = await listener.accept();
    const buf = new Uint8Array(16);
    while (true) {
      const n = await conn.read(buf);
      if (n === null) break;
      await conn.write(buf.subarray(0, n));
    }
    conn.close();
  })();
  const client = await Deno.connect({
    hostname: "127.0.0.1",
    port: (listener.addr as Deno.NetAddr).port,
  });

  let ticks = 0;
  let done = false;
  const chain = () => {
    ticks++;
    const end = performance.now() + 5;
    while (performance.now() < end);
    if (!done) setImmediate(chain);
  };
  setImmediate(chain);

  const echoTicks: number[] = [];
  const timerTicks: number[] = [];
  try {
    const buf = new Uint8Array(16);
    for (let i = 0; i < 5; i++) {
      let start = ticks;
      await client.write(new Uint8Array([1]));
      await client.read(buf);
      echoTicks.push(ticks - start);

      start = ticks;
      await new Promise((resolve) => setTimeout(resolve, 1));
      timerTicks.push(ticks - start);
    }
  } finally {
    done = true;
    client.close();
    await echo;
    listener.close();
  }
  assert(
    Math.max(...echoTicks) <= 16,
    `an echo took ${echoTicks} immediates; it should take a few`,
  );
  assert(
    Math.max(...timerTicks) <= 8,
    `a 1 ms timer took ${timerTicks} immediates; it should take one or two`,
  );
});

// A chain of 1 ms timers, each set from the previous one's callback (as
// common/prof.js in Node.js's tests does), takes about 1 ms a hop, as in
// Node.js: never less than the 1 ms asked for, and not a timer wheel tick
// more (the wheel rounded each deadline up to the end of its millisecond and
// the hop took 2 ms or more). The median hop is compared, not the total, so
// a few hops a loaded runner stretches don't fail it: 1.75 ms leaves the
// expected ~1.1 ms more than half a millisecond of headroom per hop while
// staying under the 2 ms floor of the rounding it catches. On Windows a wait
// lasts until the next system timer tick (about 15.6 ms unless a process
// raises the resolution, which Node.js doesn't either), so only the lower
// bound is checked there.
Deno.test(async function chainedOneMillisecondTimersTakeAboutOneMillisecond() {
  const hops: number[] = [];
  let last = performance.now();
  await new Promise<void>((resolve) => {
    const hop = () => {
      const now = performance.now();
      hops.push(now - last);
      last = now;
      if (hops.length === 200) resolve();
      else setTimeout(hop, 1);
    };
    last = performance.now();
    setTimeout(hop, 1);
  });
  const sorted = hops.toSorted((a, b) => a - b);
  // A hop starts before `setTimeout` is called, so it is at least the 1 ms
  // (less floating-point error).
  assert(sorted[0] >= 0.999, `a 1 ms timer fired after ${sorted[0]} ms`);
  if (Deno.build.os !== "windows") {
    const median = sorted[sorted.length >> 1];
    // What a 1 ms wait costs on this host at all: a virtualised or busy host
    // (GitHub's macOS VMs) wakes a 1 ms OS timer after ~2 ms, so the bound is
    // the OS's own 1 ms wait (a blocking `Atomics.wait`, the same kernel timer
    // path) plus 0.5 ms, and never tighter than 1.75 ms. The regression this
    // guards against (the deadline rounded up to the next millisecond) adds a
    // whole millisecond on top of the host's wait, so it still fails.
    const cell = new Int32Array(new SharedArrayBuffer(4));
    const native: number[] = [];
    for (let i = 0; i < 50; i++) {
      const t0 = performance.now();
      Atomics.wait(cell, 0, 0, 1);
      native.push(performance.now() - t0);
    }
    const hostMedian = native.toSorted((a, b) => a - b)[native.length >> 1];
    const bound = Math.max(1.75, hostMedian + 0.5);
    assert(
      median < bound,
      `the median hop took ${median.toFixed(3)} ms (bound ${
        bound.toFixed(3)
      } ms; this host's 1 ms wait takes ${hostMedian.toFixed(3)} ms); hops: ${
        hops.map((h) => h.toFixed(2)).join(" ")
      }`,
    );
  }
});
