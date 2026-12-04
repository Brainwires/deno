import { describe, it } from "node:test";

describe("suite", () => {
  it("inner", () => {});
});

await Promise.reject(new Error("boom from a top-level await"));
