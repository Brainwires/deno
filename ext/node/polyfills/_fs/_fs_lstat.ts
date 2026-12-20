// Copyright 2018-2026 the Deno authors. MIT license.

(function () {
const { core, primordials } = __bootstrap;
const { AbortError, denoErrorToNodeError } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const { validateAbortSignal } = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);

const lazyStatUtils = core.createLazyLoader(
  "ext:deno_node/internal/fs/stat_utils.ts",
);
const lazyFsUtils = core.createLazyLoader(
  "ext:deno_node/internal/fs/utils.mjs",
);
const { promisify } = core.loadExtScript("ext:deno_node/internal/util.mjs");

const {
  Error,
  PromisePrototypeThen,
  ObjectPrototypeIsPrototypeOf,
} = primordials;

function lstat(
  path,
  optionsOrCallback,
  maybeCallback,
) {
  const callback = typeof optionsOrCallback === "function"
    ? optionsOrCallback
    : maybeCallback;
  const options = typeof optionsOrCallback === "object"
    ? optionsOrCallback
    : { bigint: false };

  if (!callback) throw new Error("No callback function supplied");

  // Match Node: errors carry the requested path (see lib/fs.js lstat).
  const validatedPath = lazyFsUtils().getValidatedPathToString(path);
  const signal = options?.signal;
  validateAbortSignal(signal, "options.signal");
  if (signal?.aborted) {
    callback(new AbortError(undefined, { cause: signal.reason }));
    return;
  }
  let settled = false;
  const onAbort = () => {
    if (settled) return;
    settled = true;
    callback(new AbortError(undefined, { cause: signal.reason }));
  };
  if (signal !== undefined) {
    signal.addEventListener("abort", onAbort, { once: true });
  }
  PromisePrototypeThen(
    Deno.lstat(validatedPath),
    (stat) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener("abort", onAbort);
      callback(null, lazyStatUtils().CFISBIS(stat, options.bigint));
    },
    (err) => {
      if (settled) return;
      settled = true;
      signal?.removeEventListener("abort", onAbort);
      // Match Node: `{ throwIfNoEntry: false }` suppresses ENOENT and yields
      // undefined stats (see lib/fs.js lstat()).
      if (
        options?.throwIfNoEntry === false &&
        ObjectPrototypeIsPrototypeOf(Deno.errors.NotFound.prototype, err)
      ) {
        callback(null, undefined);
        return;
      }
      callback(
        denoErrorToNodeError(err, {
          syscall: "lstat",
          path: validatedPath,
        }),
      );
    },
  );
}

const lstatPromise = promisify(lstat);

function lstatSync(
  path,
  options,
) {
  const validatedPath = lazyFsUtils().getValidatedPathToString(path);
  try {
    const origin = Deno.lstatSync(validatedPath);
    return lazyStatUtils().CFISBIS(origin, options?.bigint || false);
  } catch (err) {
    if (
      options?.throwIfNoEntry === false &&
      ObjectPrototypeIsPrototypeOf(Deno.errors.NotFound.prototype, err)
    ) {
      return;
    }
    throw denoErrorToNodeError(err, {
      syscall: "lstat",
      path: validatedPath,
    });
  }
}

return { lstat, lstatPromise, lstatSync };
})();
