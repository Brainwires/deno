// Copyright 2026 the Denext authors. MIT license.
import { assertEquals } from "./test_util.ts";

// denoland/deno#37267: on V8 15.0, `JSON.parse` stored a value under the key
// of an earlier sibling object when both start with the same escaped key and
// their second keys are different escaped one-character strings, once the
// objects are nested one level deep.
Deno.test(function jsonParseEscapedKeysInNestedObjects() {
  const text = String.raw`{"a":{"\r":0,"\\":0},"b":{"\r":0,"\"":0}}`;
  const o = JSON.parse(text);
  assertEquals(Object.keys(o.a), ["\r", "\\"]);
  assertEquals(Object.keys(o.b), ["\r", '"']);
  assertEquals(JSON.stringify(o), text);
});

Deno.test(function jsonParseEscapedKeysInNestedArray() {
  const text = String.raw`[[{"\r":1,"\\":1},{"\r":1,"\"":1}]]`;
  const o = JSON.parse(text);
  assertEquals(Object.keys(o[0][0]), ["\r", "\\"]);
  assertEquals(Object.keys(o[0][1]), ["\r", '"']);
});

Deno.test(function jsonParseEscapedKeysAtTopLevelArray() {
  // The issue's control case, which parsed correctly.
  const text = String.raw`[{"\r":1,"\\":1},{"\r":1,"\"":1}]`;
  const o = JSON.parse(text);
  assertEquals(Object.keys(o[0]), ["\r", "\\"]);
  assertEquals(Object.keys(o[1]), ["\r", '"']);
});

// Every pair of different one-character escapes as the second key, after the
// same escaped first key, in sibling objects nested in an object and in an
// array, with and without a reviver.
Deno.test(function jsonParseEscapedKeyPairs() {
  const escapes: [string, string][] = [
    [String.raw`\r`, "\r"],
    [String.raw`\n`, "\n"],
    [String.raw`\t`, "\t"],
    [String.raw`\b`, "\b"],
    [String.raw`\f`, "\f"],
    [String.raw`\/`, "/"],
    [String.raw`\\`, "\\"],
    [String.raw`\"`, '"'],
    [String.raw`\u0041`, "A"],
    [String.raw`\u00e9`, "\u00e9"],
  ];
  const failures: string[] = [];
  for (const [firstRaw, first] of escapes) {
    for (const [aRaw, a] of escapes) {
      for (const [bRaw, b] of escapes) {
        if (a === b || a === first || b === first) continue;
        const inner1 = `{"${firstRaw}":1,"${aRaw}":2}`;
        const inner2 = `{"${firstRaw}":3,"${bRaw}":4}`;
        const texts = [
          `{"x":${inner1},"y":${inner2}}`,
          `[${inner1},${inner2}]`,
          `[[${inner1},${inner2}]]`,
        ];
        for (const text of texts) {
          for (const reviver of [undefined, (_k: string, v: unknown) => v]) {
            const o = JSON.parse(text, reviver);
            const [o1, o2] = Array.isArray(o)
              ? (Array.isArray(o[0]) ? o[0] : o)
              : [o.x, o.y];
            const got = [Object.entries(o1), Object.entries(o2)];
            const want = [[[first, 1], [a, 2]], [[first, 3], [b, 4]]];
            if (JSON.stringify(got) !== JSON.stringify(want)) {
              failures.push(
                `${text}${reviver ? " (reviver)" : ""}: got ${
                  JSON.stringify(got)
                }`,
              );
            }
          }
        }
      }
    }
  }
  assertEquals(failures, []);
});
