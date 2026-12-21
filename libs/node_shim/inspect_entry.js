// Copyright 2026 the Denext authors. MIT license.

// denext: `node inspect ...` / `node debug ...` CLI debugger entrypoint.
import inspector from "node:inspector";
import process from "node:process";

const subcommand = Deno.args[0] ?? "inspect";
const inspectArgs = Deno.args.slice(1);
process.argv = [process.execPath, subcommand, ...inspectArgs];

process.nextTick(() => {
  inspector[Symbol.for("denext.nodeInspectCli")](inspectArgs);
});
