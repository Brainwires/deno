// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT license.
// Ported from Node.js v26.15.1 (lib/internal/fs/recursive_watch.js).

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  Promise,
  SafeArrayIterator,
  SafeMap,
  SafeMapIterator,
  SafeSet,
  SafeSetIterator,
  StringPrototypeStartsWith,
  SymbolAsyncIterator,
} = primordials;

const { EventEmitter } = core.loadExtScript("ext:deno_node/_events.mjs");
const assert = core.loadExtScript("ext:deno_node/internal/assert.mjs");
const {
  AbortError,
  codes: {
    ERR_INVALID_ARG_VALUE,
  },
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const lazyFsUtils = core.createLazyLoader(
  "ext:deno_node/internal/fs/utils.mjs",
);
const {
  createIgnoreMatcher,
  kFSWatchStart,
  validateIgnoreOption,
} = core.loadExtScript("ext:deno_node/internal/fs/watchers.js");
const { kEmptyObject } = core.loadExtScript("ext:deno_node/internal/util.mjs");
const {
  validateAbortSignal,
  validateBoolean,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");
const lazyPath = core.createLazyLoader("node:path");
const lazyEventTarget = core.createLazyLoader(
  "ext:deno_node/internal/event_target.mjs",
);
const lazyFs = () => core.loadExtScript("ext:deno_node/fs.ts");

const kIsAIX = core.build.os === "aix";
const kDirectoryWatchReportsEntries = core.build.os === "linux";

function isPathMissingForWatch(error, file) {
  if (error.code === "ENOENT") {
    return true;
  }
  if (!kIsAIX || error.code !== "ENODEV") {
    return false;
  }
  try {
    return lazyFs().statSync(file, { throwIfNoEntry: false }) === undefined;
  } catch {
    return false;
  }
}

class FSWatcher extends EventEmitter {
  #options = null;
  #closed = false;
  #entries = new SafeSet();
  #watchers = new SafeMap();
  #symbolicLinks = new SafeSet();
  #rootPath = "";
  #ignoreMatcher = null;

  constructor(options = kEmptyObject) {
    super();

    assert(typeof options === "object");

    const { persistent, recursive, signal, encoding, ignore } = options;
    let { throwIfNoEntry } = options;

    if (recursive != null) {
      validateBoolean(recursive, "options.recursive");
    }

    if (persistent != null) {
      validateBoolean(persistent, "options.persistent");
    }

    if (signal != null) {
      validateAbortSignal(signal, "options.signal");
    }

    if (throwIfNoEntry != null) {
      validateBoolean(throwIfNoEntry, "options.throwIfNoEntry");
    } else {
      throwIfNoEntry = true;
    }

    if (encoding != null) {
      if (typeof encoding !== "string") {
        throw new ERR_INVALID_ARG_VALUE("options.encoding", encoding);
      }
    }

    validateIgnoreOption(ignore, "options.ignore");
    this.#ignoreMatcher = createIgnoreMatcher(ignore);
    this.#rootPath = lazyPath().resolve();
    this.#options = { persistent, recursive, signal, encoding, throwIfNoEntry };
  }

  close() {
    if (this.#closed) {
      return;
    }

    this.#closed = true;

    for (const { 1: watcher } of new SafeMapIterator(this.#watchers)) {
      watcher.close();
    }
    this.#watchers.clear();
    this.#entries.clear();
    this.#symbolicLinks.clear();
    this.emit("close");
  }

  #emit(eventType, file) {
    this.emit("change", eventType, lazyPath().relative(this.#rootPath, file));
  }

  #forget(file) {
    const watcher = this.#watchers.get(file);
    if (watcher !== undefined) {
      watcher.close();
      this.#watchers.delete(file);
    }
    this.#entries.delete(file);
    this.#symbolicLinks.delete(file);

    const childPrefix = file + lazyPath().sep;
    for (const entry of new SafeSetIterator(this.#entries)) {
      if (StringPrototypeStartsWith(entry, childPrefix)) {
        this.#entries.delete(entry);
        this.#symbolicLinks.delete(entry);
        const childWatcher = this.#watchers.get(entry);
        if (childWatcher !== undefined) {
          childWatcher.close();
          this.#watchers.delete(entry);
        }
      }
    }
  }

  #watch(file, onChange) {
    if (this.#closed) {
      return false;
    }
    if (this.#watchers.has(file)) {
      return true;
    }
    const fs = lazyFs();
    let watcher;
    try {
      watcher = fs.watch(
        file,
        { persistent: this.#options.persistent, throwIfNoEntry: true },
        onChange,
      );
    } catch (err) {
      if (
        isPathMissingForWatch(err, file) &&
        (file !== this.#rootPath || !this.#options.throwIfNoEntry)
      ) {
        return false;
      }
      throw err;
    }
    this.#watchers.set(file, watcher);
    return true;
  }

  #scanFolder(folder, initial) {
    if (
      !this.#watch(
        folder,
        (_eventType, filename) => this.#onFolderEvent(folder, filename),
      )
    ) {
      this.#forget(folder);
      return;
    }

    const fs = lazyFs();
    const { join: pathJoin, relative: pathRelative } = lazyPath();
    let entries;
    try {
      entries = fs.readdirSync(folder, { withFileTypes: true });
    } catch (error) {
      if (error.code === "ENOENT" || error.code === "ENOTDIR") {
        if (
          folder === this.#rootPath && initial &&
          (error.code !== "ENOENT" || this.#options.throwIfNoEntry)
        ) {
          throw error;
        }
        if (!initial && !this.#closed) {
          this.#emit("rename", folder);
        }
        this.#forget(folder);
      } else {
        this.emit("error", error);
      }
      return;
    }

    for (const entry of new SafeArrayIterator(entries)) {
      if (this.#closed) {
        break;
      }
      const file = pathJoin(folder, entry.name);
      if (
        !this.#entries.has(file) &&
        !this.#ignoreMatcher?.(pathRelative(this.#rootPath, file))
      ) {
        this.#addEntry(file, entry, initial);
      }
    }
  }

  #addEntry(file, entry, initial) {
    this.#entries.add(file);
    if (!initial) {
      this.#emit("rename", file);
    }
    if (entry.isSymbolicLink()) {
      this.#symbolicLinks.add(file);
      if (!this.#watch(file, () => this.#emit("rename", file))) {
        this.#forget(file);
      }
    } else if (entry.isDirectory()) {
      this.#scanFolder(file, initial);
    } else if (!kDirectoryWatchReportsEntries) {
      if (!this.#watch(file, () => this.#onEntryEvent(file))) {
        this.#forget(file);
      }
    }
  }

  #onFolderEvent(folder, filename) {
    if (this.#closed) {
      return;
    }
    const fs = lazyFs();
    const { join: pathJoin, relative: pathRelative } = lazyPath();
    if (!kDirectoryWatchReportsEntries || filename == null) {
      if (fs.statSync(folder, { throwIfNoEntry: false }) === undefined) {
        this.#emit("rename", folder);
        this.#forget(folder);
      } else {
        this.#scanFolder(folder, false);
      }
      return;
    }
    const file = pathJoin(folder, filename);

    if (!this.#entries.has(file)) {
      if (this.#ignoreMatcher?.(pathRelative(this.#rootPath, file))) {
        return;
      }
      const entry = fs.lstatSync(file, { throwIfNoEntry: false });
      if (entry !== undefined) {
        this.#addEntry(file, entry, false);
      } else if (
        folder === this.#rootPath &&
        fs.statSync(folder, { throwIfNoEntry: false }) === undefined
      ) {
        this.#emit("rename", folder);
        this.#forget(folder);
      }
      return;
    }

    this.#onEntryEvent(file);
  }

  #onEntryEvent(file) {
    if (this.#closed) {
      return;
    }
    const fs = lazyFs();
    const stats = fs.statSync(file, { throwIfNoEntry: false });
    if (stats === undefined) {
      this.#emit("rename", file);
      this.#forget(file);
    } else if (this.#symbolicLinks.has(file)) {
      this.#emit("rename", file);
    } else if (stats.isDirectory()) {
      this.#scanFolder(file, false);
    } else {
      this.#emit("change", file);
    }
  }

  #watchRootFile(file) {
    const fs = lazyFs();
    const pathBasename = lazyPath().basename;
    this.#entries.add(file);
    if (
      !this.#watch(file, () => {
        if (this.#closed) {
          return;
        }
        if (fs.statSync(file, { throwIfNoEntry: false }) === undefined) {
          this.#emit("rename", file);
          this.#forget(file);
        } else {
          this.emit("change", "change", pathBasename(file));
        }
      })
    ) {
      this.#forget(file);
    }
  }

  [kFSWatchStart](filename) {
    const { resolve: pathResolve } = lazyPath();
    filename = pathResolve(lazyFsUtils().getValidatedPathToString(filename));

    try {
      const file = lazyFs().statSync(filename);

      this.#rootPath = filename;
      this.#closed = false;

      if (file.isDirectory()) {
        this.#scanFolder(filename, true);
      } else {
        this.#watchRootFile(filename);
      }
    } catch (error) {
      if (this.#options.throwIfNoEntry || error.code !== "ENOENT") {
        error.filename = filename;
        this.close();
        throw error;
      }
    }
  }

  ref() {
    for (const { 1: watcher } of new SafeMapIterator(this.#watchers)) {
      watcher.ref();
    }
  }

  unref() {
    for (const { 1: watcher } of new SafeMapIterator(this.#watchers)) {
      watcher.unref();
    }
  }

  [SymbolAsyncIterator]() {
    const { signal } = this.#options;
    const promiseExecutor = signal == null
      ? (resolve) => {
        this.once("change", (eventType, filename) => {
          resolve({ __proto__: null, value: { eventType, filename } });
        });
      }
      : (resolve, reject) => {
        const onAbort = () => {
          this.close();
          reject(new AbortError(undefined, { cause: signal.reason }));
        };
        if (signal.aborted) return onAbort();
        const { kResistStopPropagation } = lazyEventTarget();
        signal.addEventListener("abort", onAbort, {
          __proto__: null,
          once: true,
          [kResistStopPropagation]: true,
        });
        this.once("change", (eventType, filename) => {
          signal.removeEventListener("abort", onAbort);
          resolve({ __proto__: null, value: { eventType, filename } });
        });
      };
    return {
      next:
        () => (this.#closed
          ? { __proto__: null, done: true }
          : new Promise(promiseExecutor)),
      return: () => {
        this.close();
        return { __proto__: null, done: true };
      },
      [SymbolAsyncIterator]() {
        return this;
      },
    };
  }
}

return {
  FSWatcher,
  kFSWatchStart,
};
})();
