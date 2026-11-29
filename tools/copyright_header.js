// Copyright 2026 the Denext authors. MIT license.

// denext: the header rule copyright_checker.js applies, without its file
// listing, so it can be tested on its own (tools/denext/copyright_header_test.ts).
//
// A file carries one of two headers:
// - Deno's exact line, on every file that came from upstream denoland/deno
//   (changed by us or not);
// - `Copyright <year>[-<year>] the Denext authors. MIT license.`, on a file
//   upstream Deno never had (DENEXT.md, "Copyright headers"). The years lie
//   between 2026, when the fork began, and `COPYRIGHT_YEAR`; a range runs
//   forward.

export const COPYRIGHT_YEAR = 2026;

const DENEXT_FIRST_YEAR = 2026;

export const DENO_COPYRIGHT_LINE =
  `Copyright 2018-${COPYRIGHT_YEAR} the Deno authors. MIT license.`;

/** The header a new fork-written file takes. */
export const DENEXT_COPYRIGHT_LINE =
  `Copyright ${COPYRIGHT_YEAR} the Denext authors. MIT license.`;

const DENEXT_LINE_RE =
  /^Copyright (\d{4})(?:-(\d{4}))? the Denext authors\. MIT license\.$/;

/** Whether `text` (a header without its comment marker) is an accepted line. */
export function isCopyrightLine(text) {
  if (text === DENO_COPYRIGHT_LINE) return true;
  const m = DENEXT_LINE_RE.exec(text);
  if (m === null) return false;
  const start = Number(m[1]);
  if (start < DENEXT_FIRST_YEAR || start > COPYRIGHT_YEAR) return false;
  if (m[2] === undefined) return true;
  const end = Number(m[2]);
  return end > start && end <= COPYRIGHT_YEAR;
}

// Lines allowed before the copyright line of a `//` file.
const ACCEPTABLE_LINE_RE =
  /^(\/\/ deno-lint-.*|\/\/ Copyright.*|\/\/ Ported.*|\s*|#!\/.*)$/;

function withoutCr(line) {
  return line.endsWith("\r") ? line.slice(0, -1) : line;
}

function isCommentedCopyrightLine(line, marker) {
  return line.startsWith(marker) && isCopyrightLine(line.slice(marker.length));
}

/**
 * The problem with the header of `file` whose text starts with `text`, or
 * `null` when it carries an accepted header.
 */
export function copyrightProblem(file, text) {
  const lines = text.split("\n").map(withoutCr);
  if (file.endsWith("Cargo.toml")) {
    return isCommentedCopyrightLine(lines[0], "# ")
      ? null
      : "Copyright header is missing: " + file;
  }
  let i = 0;
  while (
    i < lines.length - 1 &&
    !isCommentedCopyrightLine(lines[i], "// ") &&
    ACCEPTABLE_LINE_RE.test(lines[i])
  ) {
    i++;
  }
  if (isCommentedCopyrightLine(lines[i], "// ")) return null;
  return `Copyright header is missing: ${file} (incorrect line is '${
    lines[i]
  }')`;
}
