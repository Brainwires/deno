// Copyright 2026 the Denext authors. MIT license.
(function () {
  const { internals, primordials } = __bootstrap;
  const { Error } = primordials;
  function stub(name) {
    return function () {
      throw new Error(
        `${name} is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.`,
      );
    };
  }
  internals.formatToCronSchedule = stub("Deno.cron");
  internals.parseScheduleToString = stub("Deno.cron");
  return {
    cron: stub("Deno.cron"),
  };
})();
