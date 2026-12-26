// Copyright 2026 the Denext authors. MIT license.
import { primordials } from "ext:core/mod.js";
const { Error } = primordials;

export function ImageBitmap() {
  throw new Error(
    "ImageBitmap is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
  );
}

export function createImageBitmap() {
  throw new Error(
    "createImageBitmap is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
  );
}

export function deserializeImageBitmap() {
  throw new Error(
    "ImageBitmap is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
  );
}
