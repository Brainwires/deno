// Copyright 2026 the Denext authors. MIT license.
// The default snapshot location needs no grant: the confined image reads it.
Deno.test("snap", async (t) => {
  await t.assertSnapshot({ value: 1 });
});
