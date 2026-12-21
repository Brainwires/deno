// Copyright 2026 the Denext authors. MIT license.
import { core } from "ext:core/mod.js";
const mod = core.loadExtScript("ext:deno_node/bench/reporters.js");

export const {
  json,
  spec,
} = mod;

export default mod.default;
