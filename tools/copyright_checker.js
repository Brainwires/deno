#!/usr/bin/env -S deno run --allow-read=. --allow-run=git --config=tests/config/deno.json
// Copyright 2018-2026 the Deno authors. MIT license.

// deno-lint-ignore-file no-console

import { getSources, ROOT_PATH } from "./util.js";
import {
  COPYRIGHT_YEAR,
  copyrightProblem,
  DENEXT_COPYRIGHT_LINE,
  DENO_COPYRIGHT_LINE,
} from "./copyright_header.js";

const buffer = new Uint8Array(1024);
const textDecoder = new TextDecoder();

async function readFirstPartOfFile(filePath) {
  const file = await Deno.open(filePath, { read: true });
  try {
    const byteCount = await file.read(buffer);
    return textDecoder.decode(buffer.slice(0, byteCount ?? 0));
  } finally {
    file.close();
  }
}

export async function checkCopyright() {
  const sourceFiles = await getSources(ROOT_PATH, [
    // js and ts
    "*.js",
    "*.mjs",
    "*.jsx",
    "*.ts",
    "*.tsx",
    ":!:.github/mtime_cache/action.js",
    ":!:cli/test/src/bench/mitata.rs",
    ":!:cli/quality/src/doc/prism.css",
    ":!:cli/quality/src/doc/prism.js",
    ":!:cli/core/src/vitest/js/vendor/**",
    ":!:cli/tools/init/templates/**",
    ":!:cli/tsc/*typescript.js",
    ":!:cli/tsc/compiler.d.ts",
    ":!:cli/tsc/dts/**",
    ":!:tests/bench/testdata/**",
    ":!:tests/node_compat/test/**",
    ":!:tests/npm_matrix/cases/**",
    ":!:tests/registry/**",
    ":!:tests/specs/**",
    ":!:tests/testdata/**",
    ":!:tests/unit_node/testdata/**",
    ":!:tests/wpt/suite/**",
    ":!:libs/config/testdata/**",
    ":!:libs/eszip/testdata/**",
    ":!:ext/node/polyfills/deps/**",

    // rust
    "*.rs",
    ":!:ops/optimizer_tests/**",
    ":!:libs/vendor/**",

    // c
    "*.c",
    ":!:ext/node_http/llhttp/c/**",

    // toml
    "*Cargo.toml",
  ]);

  const errors = [];

  // denext: a file carries Deno's header, or the Denext one when upstream
  // Deno never had it (tools/copyright_header.js).
  for (const file of new Set(sourceFiles)) {
    const problem = copyrightProblem(file, await readFirstPartOfFile(file));
    if (problem !== null) errors.push(problem);
  }

  // check the main license file
  const licenseText = Deno.readTextFileSync(ROOT_PATH + "/LICENSE.md");
  if (
    !licenseText.includes(`Copyright 2018-${COPYRIGHT_YEAR} the Deno authors`)
  ) {
    errors.push(`LICENSE.md has old copyright year`);
  }

  if (errors.length > 0) {
    // show all the errors at the same time to prevent overlap with
    // other running scripts that may be outputting
    console.error(errors.join("\n"));
    console.error(
      `Expected copyright (Deno's on a file from upstream, Denext's on a file upstream never had):\n\`\`\`\n${DENO_COPYRIGHT_LINE}\n${DENEXT_COPYRIGHT_LINE}\n\`\`\``,
    );
    throw new Error(`Copyright checker had ${errors.length} errors.`);
  }
}

if (import.meta.main) {
  await checkCopyright();
}
