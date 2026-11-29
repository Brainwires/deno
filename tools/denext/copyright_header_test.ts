// Copyright 2026 the Denext authors. MIT license.

// denext: the copyright checker's header rule (tools/copyright_header.js).
// Run with:
//   deno test tools/denext/copyright_header_test.ts

import assert from "node:assert/strict";
import {
  COPYRIGHT_YEAR,
  copyrightProblem,
  DENEXT_COPYRIGHT_LINE,
  DENO_COPYRIGHT_LINE,
  isCopyrightLine,
} from "../copyright_header.js";

Deno.test("isCopyrightLine: Deno's exact line", () => {
  assert.equal(isCopyrightLine(DENO_COPYRIGHT_LINE), true);
  assert.equal(
    isCopyrightLine("Copyright 2018-2025 the Deno authors. MIT license."),
    false,
  );
  assert.equal(
    isCopyrightLine(
      "Copyright 2018-2026 the Deno authors. All rights reserved. MIT license.",
    ),
    false,
  );
  assert.equal(
    isCopyrightLine("Copyright 2026 the Deno authors. MIT license."),
    false,
  );
});

Deno.test("isCopyrightLine: the Denext line and its years", () => {
  assert.equal(isCopyrightLine(DENEXT_COPYRIGHT_LINE), true);
  assert.equal(
    isCopyrightLine("Copyright 2026 the Denext authors. MIT license."),
    true,
  );
  // Before the fork, after this year, a backward or empty range.
  for (
    const years of [
      "2025",
      `${COPYRIGHT_YEAR + 1}`,
      `2026-${COPYRIGHT_YEAR + 1}`,
      "2026-2026",
      "2026-2025",
      "2018-2026",
      "26",
    ]
  ) {
    assert.equal(
      isCopyrightLine(`Copyright ${years} the Denext authors. MIT license.`),
      false,
      years,
    );
  }
  for (
    const text of [
      "Copyright 2026 the denext authors. MIT license.",
      "Copyright 2026 the Denext authors. MIT license",
      "Copyright 2026 the Denext authors. MIT license. ",
      "Copyright 2026 the Denext authors. Apache-2.0 license.",
      " Copyright 2026 the Denext authors. MIT license.",
    ]
  ) {
    assert.equal(isCopyrightLine(text), false, text);
  }
});

Deno.test("copyrightProblem: // files", () => {
  assert.equal(copyrightProblem("a.rs", `// ${DENO_COPYRIGHT_LINE}\n`), null);
  assert.equal(
    copyrightProblem("a.ts", `// ${DENEXT_COPYRIGHT_LINE}\n\nfoo();\n`),
    null,
  );
  assert.equal(
    copyrightProblem("a.js", `// ${DENEXT_COPYRIGHT_LINE}\r\nfoo();\r\n`),
    null,
  );
  // Lines allowed before it: a shebang, lint directives, blanks, another
  // copyright or a port note.
  assert.equal(
    copyrightProblem(
      "a.js",
      `#!/usr/bin/env -S deno run\n// deno-lint-ignore-file\n\n// ${DENEXT_COPYRIGHT_LINE}\n`,
    ),
    null,
  );
  assert.equal(
    copyrightProblem(
      "a.js",
      `// Copyright Joyent, Inc. and Node.js contributors.\n// ${DENO_COPYRIGHT_LINE}\n`,
    ),
    null,
  );
  // Anything else first, a missing header or the wrong comment marker.
  assert.match(
    copyrightProblem("a.ts", `import "x";\n// ${DENEXT_COPYRIGHT_LINE}\n`)!,
    /^Copyright header is missing: a\.ts \(incorrect line is 'import "x";'\)$/,
  );
  assert.notEqual(copyrightProblem("a.ts", "foo();\n"), null);
  assert.notEqual(copyrightProblem("a.ts", ""), null);
  assert.notEqual(
    copyrightProblem("a.ts", `# ${DENEXT_COPYRIGHT_LINE}\n`),
    null,
  );
  assert.notEqual(
    copyrightProblem(
      "a.ts",
      `// Copyright 2018-2026 the Denext authors. MIT license.\n`,
    ),
    null,
  );
});

Deno.test("copyrightProblem: Cargo.toml takes it on its first line", () => {
  assert.equal(
    copyrightProblem("x/Cargo.toml", `# ${DENO_COPYRIGHT_LINE}\n[package]\n`),
    null,
  );
  assert.equal(
    copyrightProblem("x/Cargo.toml", `# ${DENEXT_COPYRIGHT_LINE}\n[package]\n`),
    null,
  );
  assert.equal(
    copyrightProblem("x/Cargo.toml", `\n# ${DENEXT_COPYRIGHT_LINE}\n`),
    "Copyright header is missing: x/Cargo.toml",
  );
  assert.equal(
    copyrightProblem("x/Cargo.toml", `// ${DENEXT_COPYRIGHT_LINE}\n`),
    "Copyright header is missing: x/Cargo.toml",
  );
});
