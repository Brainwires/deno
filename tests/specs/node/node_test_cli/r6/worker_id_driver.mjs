// `NODE_TEST_WORKER_ID` assigns an exclusive 1..concurrency ID to each live
// file and hands freed IDs to the next queued file (matching Node 26.15.1):
// with 9 files and `--test-concurrency=3`, all 9 files complete, worker IDs
// never overlap, and a slow file in slot 1 does not starve the remaining files.
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const dir = mkdtempSync(join(tmpdir(), "worker-id-"));
const usage = join(dir, "usage.txt");
const files = [];
for (let i = 1; i <= 9; i++) {
  const file = join(dir, `file-${i}.test.mjs`);
  writeFileSync(
    file,
    `import { test } from "node:test";
import { appendFileSync } from "node:fs";
test("file ${i}", async () => {
  const id = process.env.NODE_TEST_WORKER_ID;
  appendFileSync(process.env.WORKER_USAGE_FILE, "start " + id + "\\n");
  await new Promise((resolve) => setTimeout(resolve, ${i === 1 ? 1500 : 0}));
  appendFileSync(process.env.WORKER_USAGE_FILE, "end " + id + "\\n");
});
`,
  );
  files.push(file);
}
const { status } = spawnSync(
  process.execPath,
  ["--test", "--test-concurrency=3", "--test-reporter=dot", ...files],
  { env: { ...process.env, WORKER_USAGE_FILE: usage }, stdio: "ignore" },
);
const counts = {};
const busy = new Set();
let overlapped = false;
for (const line of readFileSync(usage, "utf8").trim().split("\n")) {
  const [event, id] = line.split(" ");
  if (event === "start") {
    if (busy.has(id)) overlapped = true;
    busy.add(id);
    counts[id] = (counts[id] ?? 0) + 1;
  } else {
    busy.delete(id);
  }
}
rmSync(dir, { recursive: true, force: true });
const ids = Object.keys(counts).map(Number).sort((a, b) => a - b);
const total = Object.values(counts).reduce((a, b) => a + b, 0);
const validIds = ids.every((id) => id >= 1 && id <= 3);
const othersSteal = (counts["1"] ?? 0) < total / 3;
console.log({ status, total, validIds, othersSteal, overlapped });
