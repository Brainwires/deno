// Copyright 2026 the Denext authors. MIT license.
export function OffscreenCanvas() {
  throw new Error(
    "OffscreenCanvas is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
  );
}

export function ImageBitmapRenderingContext() {
  throw new Error(
    "ImageBitmapRenderingContext is not available in the slim standalone runtime. Recompile with --full-runtime to include optional extensions.",
  );
}
