// Copyright 2026 the Denext authors. MIT license.

// denext: prints each stat API's times in nanoseconds (and node:fs Stats'
// fractional milliseconds) for `run::stat_submillisecond_precision`, which
// compares them with the file's own metadata.

import { closeSync, fstatSync, lstatSync, openSync, statSync } from "node:fs";
import { stat as statPromise } from "node:fs/promises";

const path = "file.txt";
Deno.writeTextFileSync(path, "");
// 2 ** -7 s past the second: exact in floating point, 812500 ns past the ms.
Deno.utimeSync(path, 1_600_000_000.5078125, 1_700_000_000.0078125);

const lines: string[] = [];
const fileInfo = (api: string, info: Deno.FileInfo) => {
  for (const k of ["atime", "mtime", "birthtime", "ctime"] as const) {
    lines.push(`${api} ${k} ns ${info[`${k}Ns` as const]}`);
  }
};
const bigint = (api: string, s: import("node:fs").BigIntStats) => {
  for (const k of ["atime", "mtime", "birthtime", "ctime"] as const) {
    lines.push(`${api} ${k} ns ${s[`${k}Ns` as const]}`);
  }
};
const number = (api: string, s: import("node:fs").Stats) => {
  for (const k of ["atime", "mtime", "birthtime", "ctime"] as const) {
    lines.push(`${api} ${k} ms ${s[`${k}Ms` as const]}`);
  }
};

fileInfo("Deno.statSync", Deno.statSync(path));
fileInfo("Deno.stat", await Deno.stat(path));
fileInfo("Deno.lstatSync", Deno.lstatSync(path));
{
  using file = Deno.openSync(path);
  fileInfo("FsFile.statSync", file.statSync());
  fileInfo("FsFile.stat", await file.stat());
}
{
  const fd = openSync(path, "r");
  bigint("node.fstatSync", fstatSync(fd, { bigint: true }));
  number("node.fstatSync", fstatSync(fd));
  closeSync(fd);
}
{
  using root = Deno.openRootSync(".");
  fileInfo("Root.statSync", root.statSync(path));
}
bigint("node.statSync", statSync(path, { bigint: true }));
bigint("node.lstatSync", lstatSync(path, { bigint: true }));
bigint("node.promises.stat", await statPromise(path, { bigint: true }));
number("node.statSync", statSync(path));

console.log(lines.join("\n"));
