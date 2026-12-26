// Copyright 2026 the Denext authors. MIT license.
export function deserializeGPUPipelineError() {
  throw new Error(
    "WebGPU is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
  );
}
