// Copyright 2026 the Denext authors. MIT license.
import { core } from "ext:core/mod.js";
const mod = core.loadExtScript("ext:deno_node/bench.js");

export const {
  after,
  afterEach,
  before,
  beforeEach,
  bench,
  createRunner,
  describe,
  run,
  runFile,
  suite,
} = mod;

export default mod.default;
