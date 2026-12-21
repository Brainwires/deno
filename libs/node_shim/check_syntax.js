// Copyright 2026 the Denext authors. MIT license.

// denext: `node --check [file]`. Compiles the file (or stdin) the way Node
// loads it (an ES module or a CommonJS module using Module.wrap, the latter
// retried as a module when its error is module syntax) without running it.
import { readFileSync } from "node:fs";
import Module from "node:module";
import { dirname, join, resolve } from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";
import { Script, SourceTextModule } from "node:vm";

// The error reports the file's position, not this module's frames.
Error.stackTraceLimit = 0;

const arg = Deno.args[0];
const isStdin = arg === undefined || arg === "-";
const file = isStdin ? "[stdin]" : resolve(arg);
// A hashbang line is a comment to Node; keep the columns.
const source = readFileSync(isStdin ? 0 : file, "utf8").replace(/^#!/, "//");

function getInputType() {
  const opts = process.env.NODE_OPTIONS || "";
  const match = /(?:^|[\s"])--input-type=([^\s"]+)/.exec(opts);
  return match ? match[1] : "";
}

function packageType(dir) {
  for (;;) {
    try {
      return JSON.parse(readFileSync(join(dir, "package.json"), "utf8")).type;
    } catch {
      const parent = dirname(dir);
      if (parent === dir) return undefined;
      dir = parent;
    }
  }
}

function checkModule() {
  const identifier = isStdin ? "[stdin]" : pathToFileURL(file).href;
  new SourceTextModule(source, { identifier });
}

function checkCommonJs() {
  new Script(Module.wrap(source), { filename: file });
}

const moduleSyntax =
  /Cannot use import statement|Unexpected token 'export'|Cannot use 'import\.meta'|await is only valid/;

try {
  if (isStdin) {
    const inputType = getInputType();
    if (inputType === "module" || inputType === "module-typescript") {
      checkModule();
    } else if (
      inputType === "commonjs" || inputType === "commonjs-typescript"
    ) {
      checkCommonJs();
    } else {
      try {
        checkCommonJs();
      } catch (error) {
        if (
          !(error instanceof SyntaxError) || !moduleSyntax.test(error.message)
        ) {
          throw error;
        }
        checkModule();
      }
    }
  } else if (
    /\.m[jt]s$/.test(file) ||
    (!/\.c[jt]s$/.test(file) && packageType(dirname(file)) === "module")
  ) {
    checkModule();
  } else {
    try {
      checkCommonJs();
    } catch (error) {
      if (
        !(error instanceof SyntaxError) || !moduleSyntax.test(error.message)
      ) {
        throw error;
      }
      checkModule();
    }
  }
} catch (error) {
  if (isStdin && error instanceof SyntaxError) {
    process.stderr.write(`${file}:1\n\n${error.name}: ${error.message}\n`);
    process.exit(1);
  }
  throw error;
}
