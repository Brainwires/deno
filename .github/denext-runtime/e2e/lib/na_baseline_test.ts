// Copyright 2018-2026 the Deno authors. MIT license.
// The e2e n/a baseline comparison (na_baseline.ts) and the committed
// baseline's shape:
//
//   deno test -A --no-config --no-lock .github/denext-runtime/e2e/lib/

import {
  baselineKey,
  compareNa,
  type NaBaseline,
  parseNaBaseline,
  runnerEnvironment,
} from "./na_baseline.ts";

function assertEquals(actual: unknown, expected: unknown, what: string) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`${what}: got ${a}, want ${e}`);
}

function assertThrows(fn: () => unknown, what: string) {
  try {
    fn();
  } catch {
    return;
  }
  throw new Error(`${what}: did not throw`);
}

const baseline: NaBaseline = {
  "$comment": "x",
  "x86_64-unknown-linux-gnu/cef/default": {
    menus: ["launch: a click on the body fires click"],
    window: ["launch: share() shows the OS share sheet"],
  },
};
const key = baselineKey("x86_64-unknown-linux-gnu", "cef", "default");

Deno.test("an expected n/a passes", () => {
  const r = compareNa(baseline, key, ["menus", "window"], [
    { area: "menus", name: "launch: a click on the body fires click" },
    { area: "window", name: "launch: share() shows the OS share sheet" },
  ], "self-hosted");
  assertEquals(r.unexpected, [], "unexpected");
  assertEquals(r.noLongerNa, [], "noLongerNa");
});

Deno.test("a new n/a is unexpected", () => {
  const r = compareNa(baseline, key, ["menus", "window"], [
    { area: "menus", name: "launch: a click on the body fires click" },
    { area: "menus", name: "launch: a notification shows", reason: "r" },
    { area: "window", name: "launch: share() shows the OS share sheet" },
  ], "self-hosted");
  assertEquals(
    r.unexpected,
    [{ area: "menus", name: "launch: a notification shows", reason: "r" }],
    "unexpected",
  );
});

Deno.test("the same name in another area is unexpected", () => {
  const r = compareNa(baseline, key, ["origin"], [
    { area: "origin", name: "launch: share() shows the OS share sheet" },
  ], "self-hosted");
  assertEquals(r.unexpected.length, 1, "unexpected");
});

Deno.test("a key the baseline lacks expects no n/a", () => {
  const other = baselineKey(
    "x86_64-unknown-linux-gnu",
    "cef",
    "keyring-locked",
  );
  const r = compareNa(baseline, other, ["menus"], [
    { area: "menus", name: "launch: a click on the body fires click" },
  ], "self-hosted");
  assertEquals(r.unexpected.length, 1, "unexpected");
});

Deno.test("a check that now runs is reported, only for areas that ran", () => {
  const r = compareNa(baseline, key, ["menus"], [], "self-hosted");
  assertEquals(
    r.noLongerNa,
    [{ area: "menus", name: "launch: a click on the body fires click" }],
    "noLongerNa",
  );
});

const hosted: NaBaseline = {
  "x86_64-unknown-linux-gnu/cef/default": {
    menus: [
      "launch: a click on the body fires click",
      { check: "launch: a menu accelerator fires", on: "github-hosted" },
    ],
  },
};
const plainNa = {
  area: "menus",
  name: "launch: a click on the body fires click",
};
const hostedNa = { area: "menus", name: "launch: a menu accelerator fires" };

Deno.test("a plain entry is expected on either runner", () => {
  for (const runner of ["github-hosted", "self-hosted"] as const) {
    const na = compareNa(hosted, key, ["menus"], [plainNa], runner);
    assertEquals(na.unexpected, [], `${runner}: unexpected`);
    const ran = compareNa(hosted, key, ["menus"], [], runner);
    assertEquals(
      ran.noLongerNa.filter((c) => c.name === plainNa.name).length,
      1,
      `${runner}: noLongerNa`,
    );
  }
});

Deno.test("a hosted-only entry's n/a is expected on github-hosted", () => {
  const na = [plainNa, hostedNa];
  const r = compareNa(hosted, key, ["menus"], na, "github-hosted");
  assertEquals(r.unexpected, [], "unexpected");
  assertEquals(r.noLongerNa, [], "noLongerNa");
});

Deno.test("a hosted-only entry's n/a is unexpected on self-hosted", () => {
  const na = [plainNa, hostedNa];
  const r = compareNa(hosted, key, ["menus"], na, "self-hosted");
  assertEquals(r.unexpected, [hostedNa], "unexpected");
});

Deno.test("a hosted-only entry that runs on self-hosted is no news", () => {
  const r = compareNa(hosted, key, ["menus"], [plainNa], "self-hosted");
  assertEquals(r.unexpected, [], "unexpected");
  assertEquals(r.noLongerNa, [], "noLongerNa");
});

Deno.test("a hosted-only entry that runs on github-hosted is reported", () => {
  const r = compareNa(hosted, key, ["menus"], [plainNa], "github-hosted");
  assertEquals(r.noLongerNa, [hostedNa], "noLongerNa");
});

Deno.test("RUNNER_ENVIRONMENT: unset is self-hosted, others refused", () => {
  assertEquals(runnerEnvironment(undefined), "self-hosted", "unset");
  assertEquals(runnerEnvironment(""), "self-hosted", "empty");
  assertEquals(runnerEnvironment("github-hosted"), "github-hosted", "hosted");
  assertEquals(runnerEnvironment("self-hosted"), "self-hosted", "self");
  assertThrows(() => runnerEnvironment("GitHub-hosted"), "other value");
});

Deno.test("malformed entries are refused", () => {
  const k = "x86_64-unknown-linux-gnu/cef/default";
  const bad: unknown[] = [
    { check: "c" },
    { on: "github-hosted" },
    { check: "c", on: "self-hosted" },
    { check: "c", on: "github-hosted", why: "x" },
    { check: 1, on: "github-hosted" },
    { name: "c", on: "github-hosted" },
    ["c"],
    null,
    3,
  ];
  for (const entry of bad) {
    const text = JSON.stringify({ [k]: { menus: [entry] } });
    assertThrows(() => parseNaBaseline(text), JSON.stringify(entry));
  }
  assertThrows(
    () => parseNaBaseline(JSON.stringify({ [k]: { menus: "c" } })),
    "an area that is not a list",
  );
  assertThrows(
    () => parseNaBaseline(JSON.stringify({ [k]: ["c"] })),
    "a key that is not an object",
  );
  assertThrows(
    () => parseNaBaseline(JSON.stringify({ "$comment": 1 })),
    "a $comment that is not a string",
  );
  const good = {
    [k]: { menus: ["c", { check: "d", on: "github-hosted" }] },
  };
  assertEquals(
    parseNaBaseline(JSON.stringify(good)),
    good,
    "a well-formed baseline",
  );
});

Deno.test("the committed expected-na.json is well formed", async () => {
  const file = new URL("../expected-na.json", import.meta.url);
  const data = parseNaBaseline(await Deno.readTextFile(file));
  // The areas run.ts registers (its AREAS map), so a new area is known here
  // the moment it can run, and none drifts out of this list (webview,
  // sidecarint were missing from a copy of it).
  const runTs = await Deno.readTextFile(new URL("../run.ts", import.meta.url));
  const areas = new Set(
    [...runTs.matchAll(/^ {2}([a-z0-9]+): \(\) => import\("\.\/areas\//gm)]
      .map((m) => m[1]),
  );
  if (!areas.has("window") || !areas.has("webview")) {
    throw new Error(`run.ts's AREAS did not parse: ${[...areas].join(", ")}`);
  }
  for (const [k, v] of Object.entries(data)) {
    if (k === "$comment") continue;
    if (
      !/^[a-z0-9_]+-[a-z0-9_]+-[a-z0-9_]+(-[a-z0-9_]+)?\/(webview|cef)\/[a-z-]+$/
        .test(k)
    ) {
      throw new Error(`bad key ${k}`);
    }
    if (typeof v !== "object") throw new Error(`${k}: not an object`);
    for (const area of Object.keys(v)) {
      if (!areas.has(area)) throw new Error(`${k}: unknown area ${area}`);
    }
  }
});
