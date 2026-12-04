import { it } from "node:test";

it("first", () => {});

throw new Error("boom after node:test registration");
