// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

(function () {
const { core, primordials } = __bootstrap;
const {
  ArrayPrototypeIncludes,
  ObjectPrototypeIsPrototypeOf,
  SafeMap,
} = primordials;
const { getAsyncContext, setAsyncContext } = core;

const lazyOptions = core.createLazyLoader("ext:deno_node/internal/options.ts");
const lazyProcess = core.createLazyLoader("node:process");

function activeCurrent() {
  return getAsyncContext();
}

function activeSet(frame: unknown) {
  setAsyncContext(frame);
}

function activeExchange(frame: unknown) {
  const prior = getAsyncContext();
  setAsyncContext(frame);
  return prior;
}

function activeDisable(store: unknown) {
  const cur = getAsyncContext();
  if (cur && typeof cur.disable === "function") {
    cur.disable(store);
  }
}

let enabled_: boolean | undefined;

function checkEnabled(): boolean {
  let enabled = true;
  try {
    const opt = lazyOptions().getOptionValue("--async-context-frame");
    if (opt === false) {
      enabled = false;
    }
  } catch {
    // ignore
  }
  try {
    const proc = lazyProcess().default;
    if (
      proc &&
      ArrayPrototypeIncludes(proc.execArgv, "--no-async-context-frame")
    ) {
      enabled = false;
    }
  } catch {
    // ignore
  }

  if (enabled) {
    AsyncContextFrame.current = activeCurrent;
    AsyncContextFrame.set = activeSet;
    AsyncContextFrame.exchange = activeExchange;
    AsyncContextFrame.disable = activeDisable;
  }

  return enabled;
}

class InactiveAsyncContextFrame extends SafeMap {
  static get enabled(): boolean {
    enabled_ ??= checkEnabled();
    return enabled_;
  }

  static current(): unknown {
    return undefined;
  }

  static set(_frame: unknown): void {}

  static exchange(_frame: unknown): unknown {
    return undefined;
  }

  static disable(_store: unknown): void {}
}

class AsyncContextFrame extends InactiveAsyncContextFrame {
  constructor(store: unknown, data: unknown) {
    const cur = AsyncContextFrame.current();
    super(
      ObjectPrototypeIsPrototypeOf(SafeMap.prototype, cur) ? cur : undefined,
    );
    this.set(store, data);
  }

  disable(store: unknown): void {
    this.delete(store);
  }
}

return AsyncContextFrame;
})();
