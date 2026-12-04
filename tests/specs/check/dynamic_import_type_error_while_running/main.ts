// Not statically analyzable: dyn.ts is outside the initial graph and is
// type-checked only when this import runs.
const specifier = "./dyn.ts";
await import(specifier);
