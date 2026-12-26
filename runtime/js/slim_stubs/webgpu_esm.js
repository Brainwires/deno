// Copyright 2026 the Denext authors. MIT license.
import { primordials } from "ext:core/mod.js";
const { Error } = primordials;

export function deserializeGPUPipelineError() {
  throw new Error(
    "WebGPU is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
  );
}
