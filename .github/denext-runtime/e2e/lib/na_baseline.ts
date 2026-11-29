// Copyright 2018-2026 the Deno authors. MIT license.
// The e2e n/a baseline (P7): which checks are expected to be n/a on each
// <target>/<backend>/<variant> (../expected-na.json). An n/a outside it is a
// regression (a probe that started reporting "unsupported" turns its
// checks into silent passes otherwise), so run.ts fails on it.
//
// An entry is a check name (n/a expected on every runner) or
// `{ "check": "<name>", "on": "github-hosted" }`: n/a expected only on
// GitHub's images (RUNNER_ENVIRONMENT=github-hosted), for a check our own
// pool for that target runs (the win-arm64 pool's interactive session
// injects input GitHub's windows-11-arm image can't). On a self-hosted
// runner such an entry is not listed at all: its n/a is unexpected, and a
// run of it is no news.

/** A check name, or a check expected n/a only on GitHub's images. */
export type NaEntry = string | { check: string; on: "github-hosted" };

/** expected-na.json: key `<target>/<backend>/<variant>` → area → entries. */
export type NaBaseline = Record<string, Record<string, NaEntry[]> | string>;

/** GitHub's RUNNER_ENVIRONMENT: which kind of runner the job is on. */
export type RunnerEnvironment = "github-hosted" | "self-hosted";

/**
 * RUNNER_ENVIRONMENT's value. GitHub sets it on every runner; unset (a
 * local run, where run.ts only reports n/a anyway) is self-hosted: a host
 * of our own, not GitHub's image.
 */
export function runnerEnvironment(
  value: string | undefined,
): RunnerEnvironment {
  if (value === undefined || value === "") return "self-hosted";
  if (value !== "github-hosted" && value !== "self-hosted") {
    throw new Error(
      `RUNNER_ENVIRONMENT: github-hosted or self-hosted, not ${value}`,
    );
  }
  return value;
}

/**
 * Parses expected-na.json and checks its shape: `$comment` a string, every
 * other key an object of areas, each a list of entries (a check name, or
 * exactly `{ "check": <name>, "on": "github-hosted" }`). The key and area
 * names are checked by na_baseline_test.ts against run.ts.
 */
export function parseNaBaseline(text: string): NaBaseline {
  const data: unknown = JSON.parse(text);
  if (typeof data !== "object" || data === null || Array.isArray(data)) {
    throw new Error("expected-na.json: not an object");
  }
  for (const [key, areas] of Object.entries(data)) {
    if (key === "$comment") {
      if (typeof areas !== "string") {
        throw new Error("expected-na.json: $comment is not a string");
      }
      continue;
    }
    if (typeof areas !== "object" || areas === null || Array.isArray(areas)) {
      throw new Error(`expected-na.json: ${key}: not an object`);
    }
    for (const [area, entries] of Object.entries(areas)) {
      if (!Array.isArray(entries)) {
        throw new Error(`expected-na.json: ${key}/${area}: not a list`);
      }
      for (const entry of entries) checkEntry(`${key}/${area}`, entry);
    }
  }
  return data as NaBaseline;
}

function checkEntry(where: string, entry: unknown) {
  if (typeof entry === "string") return;
  const shown = JSON.stringify(entry);
  const bad = (why: string) =>
    new Error(`expected-na.json: ${where}: ${why}: ${shown}`);
  if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
    throw bad("an entry is a check name or { check, on }");
  }
  const keys = Object.keys(entry).sort();
  if (keys.length !== 2 || keys[0] !== "check" || keys[1] !== "on") {
    throw bad("an object entry has exactly the keys check and on");
  }
  const { check, on } = entry as Record<string, unknown>;
  if (typeof check !== "string") throw bad("check is not a string");
  if (on !== "github-hosted") throw bad('on is not "github-hosted"');
}

export interface NaCheck {
  area: string;
  name: string;
  reason?: string;
}

export interface NaComparison {
  /** The baseline key compared against. */
  key: string;
  /** n/a checks the baseline does not list: failures. */
  unexpected: NaCheck[];
  /** Baseline entries of the areas that ran that were not n/a this time. */
  noLongerNa: NaCheck[];
}

export function baselineKey(
  target: string,
  backend: string,
  variant: string,
): string {
  return `${target}/${backend}/${variant}`;
}

/**
 * Compares this run's n/a checks with the baseline. Only the areas that ran
 * are compared (E2E_AREAS may select a few); a key the baseline lacks
 * expects no n/a at all. `runner` decides the `on: "github-hosted"`
 * entries: listed on github-hosted, absent on self-hosted.
 */
export function compareNa(
  baseline: NaBaseline,
  key: string,
  areasRun: readonly string[],
  na: readonly NaCheck[],
  runner: RunnerEnvironment,
): NaComparison {
  const entry = baseline[key];
  const areas = typeof entry === "object" && entry !== null ? entry : {};
  const expected = (area: string): string[] =>
    (areas[area] ?? []).flatMap((e) =>
      typeof e === "string" ? [e] : e.on === runner ? [e.check] : []
    );
  const unexpected = na.filter((c) => !expected(c.area).includes(c.name));
  const seen = new Set(na.map((c) => `${c.area}\0${c.name}`));
  const noLongerNa: NaCheck[] = [];
  for (const area of areasRun) {
    for (const name of expected(area)) {
      if (!seen.has(`${area}\0${name}`)) noLongerNa.push({ area, name });
    }
  }
  return { key, unexpected, noLongerNa };
}
