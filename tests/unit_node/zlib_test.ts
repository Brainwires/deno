// Copyright 2018-2026 the Deno authors. MIT license.

import { assert, assertEquals, assertThrows } from "@std/assert";
import { fromFileUrl, relative } from "@std/path";
import { randomBytes } from "node:crypto";
import {
  BrotliCompress,
  brotliCompress,
  brotliCompressSync,
  BrotliDecompress,
  brotliDecompress,
  brotliDecompressSync,
  constants,
  crc32,
  createBrotliCompress,
  createBrotliDecompress,
  createDeflate,
  createDeflateRaw,
  createGunzip,
  createGzip,
  createInflate,
  createZstdCompress,
  createZstdDecompress,
  deflateRawSync,
  deflateSync,
  gunzip,
  gzip,
  gzipSync,
  inflateRawSync,
  inflateSync,
  unzipSync,
  zstdCompress,
  zstdCompressSync,
  zstdDecompress,
  zstdDecompressSync,
} from "node:zlib";
import * as zlib from "node:zlib";
import { Buffer } from "node:buffer";
import { createReadStream, createWriteStream } from "node:fs";
import { Readable } from "node:stream";
import { buffer } from "node:stream/consumers";

Deno.test("brotli compression sync", () => {
  const buf = Buffer.from("hello world");
  const compressed = brotliCompressSync(buf);
  const decompressed = brotliDecompressSync(compressed);
  assertEquals(decompressed.toString(), "hello world");
});

// Regression test for CVE-2026-111497: a brotli stream that declares a single
// block type then issues a block switch is a format error. The sync path used
// to swallow the decoder error and return the partially decoded output instead
// of throwing (also a memory-amplification concern). Vector from Node's own
// test suite (test/parallel/test-zlib-invalid-input.js).
Deno.test("brotli decompress rejects invalid block switch", async () => {
  const invalidBlockSwitch = Buffer.from(
    "200010414141fcffff07002228f00b60f7f41f000000",
    "hex",
  );

  assertThrows(() => brotliDecompressSync(invalidBlockSwitch), Error);

  const { promise, resolve, reject } = Promise.withResolvers<void>();
  const brotli = createBrotliDecompress();
  brotli.resume();
  brotli.on("error", () => resolve());
  brotli.on("end", () => reject(new Error("expected an error, got end")));
  for (let i = 0; i < invalidBlockSwitch.length; i++) {
    brotli.write(invalidBlockSwitch.subarray(i, i + 1));
  }
  brotli.end();
  await promise;
});

Deno.test("brotli decoder errors carry Node's code and message", async () => {
  // Node's code is `ERR_` + the C decoder's error name, which keeps its
  // group's `_ERROR_FORMAT_` prefix.
  const invalid = Buffer.from("not brotli at all, really");
  const check = (err: unknown) => {
    const e = err as { code?: string; message: string; errno?: number };
    assertEquals(e.code, "ERR__ERROR_FORMAT_PADDING_2");
    assertEquals(e.message, "Decompression failed");
    assertEquals(e.errno, constants.BROTLI_DECODER_ERROR_FORMAT_PADDING_2);
  };
  check(assertThrows(() => brotliDecompressSync(invalid)));
  const { promise, resolve } = Promise.withResolvers<unknown>();
  brotliDecompress(invalid, (err) => resolve(err));
  check(await promise);
  const stream = createBrotliDecompress();
  const streamError = new Promise((resolve) => stream.on("error", resolve));
  stream.end(invalid);
  check(await streamError);
});

Deno.test("zstd errors carry Node's code, errno and message", async () => {
  // Node reports ZSTD_getErrorString() as the message, the ZSTD_ErrorCode as
  // errno, and its name as the code.
  const invalid = Buffer.from("not zstd data at all");
  const check = (err: unknown) => {
    const e = err as { code?: string; message: string; errno?: number };
    assertEquals(e.code, "ZSTD_error_prefix_unknown");
    assertEquals(e.message, "Unknown frame descriptor");
    assertEquals(e.errno, constants.ZSTD_error_prefix_unknown);
  };
  assertEquals(constants.ZSTD_error_prefix_unknown, 10);
  check(assertThrows(() => zstdDecompressSync(invalid)));
  const { promise, resolve } = Promise.withResolvers<unknown>();
  zstdDecompress(invalid, (err) => resolve(err));
  check(await promise);
  const stream = createZstdDecompress();
  const streamError = new Promise((resolve) => stream.on("error", resolve));
  stream.end(invalid);
  check(await streamError);
});

Deno.test("brotli compression async", async () => {
  const buf = Buffer.from("hello world");
  const compressed: Buffer = await new Promise((resolve) =>
    brotliCompress(buf, (_, res) => {
      return resolve(res);
    })
  );
  assertEquals(compressed instanceof Buffer, true);
  const decompressed: Buffer = await new Promise((resolve) =>
    brotliDecompress(compressed, (_, res) => {
      return resolve(res);
    })
  );
  assertEquals(decompressed.toString(), "hello world");
});

Deno.test("gzip compression sync", () => {
  const buf = Buffer.from("hello world");
  const compressed = gzipSync(buf);
  const decompressed = unzipSync(compressed);
  assertEquals(decompressed.toString(), "hello world");
});

Deno.test("brotli compression", {
  ignore: true,
}, async () => {
  const promise = Promise.withResolvers<void>();
  const compress = createBrotliCompress();
  const filePath = relative(
    Deno.cwd(),
    fromFileUrl(new URL("./testdata/lorem_ipsum.txt", import.meta.url)),
  );
  const input = createReadStream(filePath);
  const output = createWriteStream("lorem_ipsum.txt.br");

  const stream = input.pipe(compress).pipe(output);

  stream.on("finish", () => {
    const decompress = createBrotliDecompress();
    const input2 = createReadStream("lorem_ipsum.txt.br");
    const output2 = createWriteStream("lorem_ipsum.txt");

    const stream2 = input2.pipe(decompress).pipe(output2);
    stream2.on("close", () => promise.resolve());
  });

  await Promise.all([
    promise.promise,
    new Promise<void>((r) => stream.on("close", r)),
  ]);

  const content = Deno.readTextFileSync("lorem_ipsum.txt");
  assert(content.startsWith("Lorem ipsum dolor sit amet"), content);
  try {
    Deno.removeSync("lorem_ipsum.txt.br");
  } catch {
    // pass
  }
  try {
    Deno.removeSync("lorem_ipsum.txt");
  } catch {
    // pass
  }
});

Deno.test("brotli end-to-end with 4097 bytes", () => {
  const a = "a".repeat(4097);
  const compressed = brotliCompressSync(a);
  const decompressed = brotliDecompressSync(compressed);
  assertEquals(decompressed.toString(), a);
});

Deno.test(
  "zlib create deflate with dictionary",
  async () => {
    const { promise, resolve } = Promise.withResolvers<void>();
    const handle = createDeflate({
      dictionary: Buffer.alloc(0),
    });

    handle.on("close", () => resolve());
    handle.end();
    handle.destroy();

    await promise;
  },
);

// Expected bytes were produced by Node.js for the same input and dictionary.
// https://github.com/denoland/deno/issues/37035
Deno.test("zlib deflate and inflate use dictionary", async () => {
  const dictionary = Buffer.from("hello world hello world");
  const input = Buffer.from("hello world");
  const raw = Buffer.from("43620200", "hex");
  const wrapped = Buffer.from("78bb69e708d9436202001a0b045d", "hex");

  assertEquals(deflateRawSync(input, { dictionary }), raw);
  assertEquals(deflateSync(input, { dictionary }), wrapped);
  assertEquals(inflateRawSync(raw, { dictionary }), input);
  assertEquals(inflateSync(wrapped, { dictionary }), input);

  // The dictionary is applied again after a reset.
  const deflate = createDeflateRaw({ dictionary });
  deflate.reset();
  const chunks: Buffer[] = [];
  deflate.on("data", (chunk: Buffer) => chunks.push(chunk));
  const { promise, resolve } = Promise.withResolvers<void>();
  deflate.on("end", () => resolve());
  deflate.end(input);
  await promise;
  assertEquals(Buffer.concat(chunks), raw);
});

Deno.test(
  "zlib flush i32",
  function () {
    assertThrows(() =>
      createDeflate({
        // @ts-expect-error: passing non-int flush value
        flush: "",
      }), TypeError);
  },
);

Deno.test("should work with dataview", () => {
  const buf = Buffer.from("hello world");
  const compressed = brotliCompressSync(
    new DataView(buf.buffer, buf.byteOffset, buf.byteLength),
  );
  const decompressed = brotliDecompressSync(compressed);
  assertEquals(decompressed.toString(), "hello world");
});

Deno.test("should work with a buffer from an encoded string", () => {
  const encoder = new TextEncoder();
  const buffer = encoder.encode("hello world");
  const buf = Buffer.from(buffer);
  const compressed = brotliCompressSync(buf);
  const decompressed = brotliDecompressSync(compressed);
  assertEquals(decompressed.toString(), "hello world");
});

// https://github.com/denoland/deno/issues/24572
Deno.test("Brotli quality 10 doesn't panic", () => {
  const e = brotliCompressSync("abc", {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: 10,
    },
  });
  assertEquals(
    new Uint8Array(e.buffer, e.byteOffset, e.byteLength),
    new Uint8Array([11, 1, 128, 97, 98, 99, 3]),
  );
});

Deno.test(
  "zlib compression with dataview",
  () => {
    const buf = Buffer.from("hello world");
    const compressed = gzipSync(
      new DataView(buf.buffer, buf.byteOffset, buf.byteLength),
    );
    const decompressed = unzipSync(compressed);
    assertEquals(decompressed.toString(), "hello world");
  },
);

Deno.test("zlib compression with an encoded string", () => {
  const encoder = new TextEncoder();
  const buffer = encoder.encode("hello world");
  const compressed = gzipSync(buffer);
  const decompressed = unzipSync(compressed);
  assertEquals(decompressed.toString(), "hello world");
});

Deno.test("brotli large chunk size", async () => {
  const input = new Uint8Array(1000000);
  for (let i = 0; i < input.length; i++) {
    input[i] = Math.random() * 256;
  }
  const output = await buffer(
    Readable.from([input])
      .pipe(createBrotliCompress())
      .pipe(createBrotliDecompress()),
  );
  assertEquals(output.length, input.length);
});

Deno.test("brotli decompress flush restore size", async () => {
  const input = new Uint8Array(1000000);
  const output = await buffer(
    Readable.from([input])
      .pipe(createBrotliCompress())
      .pipe(createBrotliDecompress()),
  );
  assertEquals(output.length, input.length);
});

Deno.test("createBrotliCompress params", async () => {
  const compress = createBrotliCompress({
    params: {
      [constants.BROTLI_PARAM_QUALITY]: 11,
    },
  });

  const input = new Uint8Array(10000);
  for (let i = 0; i < input.length; i++) {
    input[i] = Math.random() * 256;
  }
  const output = await buffer(
    Readable.from([input])
      .pipe(compress)
      .pipe(createBrotliDecompress()),
  );
  assertEquals(output.length, input.length);
});

Deno.test("gzip() and gzipSync() accept ArrayBuffer", async () => {
  const deffered = Promise.withResolvers<void>();
  const buf = new ArrayBuffer(0);
  let output: Buffer;
  gzip(buf, (_err, data) => {
    output = data;
    deffered.resolve();
  });
  await deffered.promise;
  assert(output! instanceof Buffer);
  const outputSync = gzipSync(buf);
  assert(outputSync instanceof Buffer);
});

Deno.test("crc32()", () => {
  assertEquals(crc32("hello world"), 222957957);
  // @ts-expect-error: passing an object
  assertThrows(() => crc32({}), TypeError);
});

Deno.test("crc32 doesn't overflow", () => {
  let checksum = 0;
  checksum = crc32(Buffer.from("H4sIAAAAAAAACg==", "base64"), checksum);
  checksum = crc32("aaa", checksum);
  assertEquals(checksum, 1466848669);
});

Deno.test("crc32 large input", () => {
  let checkSum = 0xffffffff;
  for (let i = 0; i < 2 ** 16; i++) {
    checkSum = crc32("", checkSum);
  }
  assertEquals(checkSum, 0xffffffff);
});

Deno.test("BrotliCompress", async () => {
  const deffered = Promise.withResolvers<void>();
  // @ts-ignore: BrotliCompress is not typed
  const brotliCompress = new BrotliCompress();
  // @ts-ignore: BrotliDecompress is not typed
  const brotliDecompress = new BrotliDecompress();

  brotliCompress.pipe(brotliDecompress);

  let data = "";
  brotliDecompress.on("data", (v: Buffer) => {
    data += v.toString();
  });

  brotliDecompress.on("end", () => {
    deffered.resolve();
  });

  brotliCompress.write("hello");
  brotliCompress.end();

  await deffered.promise;
  assertEquals(data, "hello");
});

Deno.test("ERR_BUFFER_TOO_LARGE works correctly", () => {
  assertThrows(
    () => {
      deflateSync(randomBytes(1024), {
        maxOutputLength: 1,
      });
    },
    "Cannot create a Buffer larger than 1 bytes",
  );
});

// https://github.com/denoland/deno/issues/30829
Deno.test("gunzip doesn't cause stack overflow with 64MiB data", async () => {
  const data = Buffer.alloc(64 * 1024 * 1024);
  const compressed = gzipSync(data);

  const { promise, resolve, reject } = Promise.withResolvers<void>();

  gunzip(compressed, (err, result) => {
    if (err) {
      reject(err);
      return;
    }
    if (!result) {
      reject(new Error("expected gunzip to return a Buffer"));
      return;
    }
    if (result.length !== data.length) {
      reject(
        new Error(`expected ${data.length} bytes, got ${result.length}`),
      );
      return;
    }
    resolve();
  });

  await promise;
});

function deterministicZstdInput(length: number): Buffer {
  const input = Buffer.allocUnsafe(length);
  let state = 0x12345678;
  for (let index = 0; index < input.length; index++) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    input[index] = state >>> 24;
  }
  return input;
}

function assertZstdRoundTrip(compressed: Buffer, input: Buffer): void {
  const result = zstdDecompressSync(compressed, {
    info: true,
  }) as unknown as {
    buffer: Buffer;
    engine: { bytesWritten: number };
  };
  assertEquals(result.buffer, input);
  assertEquals(result.engine.bytesWritten, compressed.byteLength);
}

function zstdCompressAsync(
  input: Buffer,
  chunkSize: number,
): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    zstdCompress(input, { chunkSize }, (error, result) => {
      if (error) {
        reject(error);
        return;
      }
      resolve(result);
    });
  });
}

Deno.test("zstd multi-chunk compression does not append an empty frame", async () => {
  const input = deterministicZstdInput(128);
  const chunkSize = constants.Z_MIN_CHUNK;
  const reference = zstdCompressSync(input);
  assert(reference.byteLength > chunkSize);
  const syncCompressed = zstdCompressSync(input, { chunkSize });
  const asyncCompressed = await zstdCompressAsync(input, chunkSize);

  for (const compressed of [syncCompressed, asyncCompressed]) {
    assertEquals(compressed.byteLength, reference.byteLength);
    assertZstdRoundTrip(compressed, input);
  }
});

Deno.test("zstd streaming compression supports an explicit flush", async () => {
  const input = deterministicZstdInput(384);
  const compressor = createZstdCompress({
    chunkSize: constants.Z_MIN_CHUNK,
  });
  const compressedPromise = buffer(compressor);

  compressor.write(input.subarray(0, 128));
  compressor.write(input.subarray(128, 256));
  await new Promise<void>((resolve) =>
    compressor.flush(constants.ZSTD_e_flush, resolve)
  );
  compressor.end(input.subarray(256));

  assertZstdRoundTrip(await compressedPromise, input);
});

Deno.test("zstd exact-fill compression does not append an empty frame", async () => {
  const input = deterministicZstdInput(128);
  const reference = zstdCompressSync(input);
  const chunkSize = reference.byteLength;
  assert(chunkSize > constants.Z_MIN_CHUNK);

  const syncCompressed = zstdCompressSync(input, {
    chunkSize,
  });
  const asyncCompressed = await zstdCompressAsync(input, chunkSize);

  for (const compressed of [syncCompressed, asyncCompressed]) {
    assertEquals(compressed.byteLength, reference.byteLength);
    assertZstdRoundTrip(compressed, input);
  }
});

// denoland/deno#37146: a zstd stream is one or more frames, and skippable
// frames are skipped (RFC 8878 section 3.1); every frame is decoded, as Node.
// 8-byte skippable frame header (magic 0x184D2A50, length 3) + 3-byte payload.
const zstdSkippableFrame = Buffer.concat([
  Buffer.from([0x50, 0x2a, 0x4d, 0x18, 3, 0, 0, 0]),
  Buffer.from("xyz"),
]);

Deno.test("zstd decompression decodes every frame", () => {
  const a = zstdCompressSync(Buffer.from("hello "));
  const b = zstdCompressSync(Buffer.from("world"));
  const skip = zstdSkippableFrame;

  assertEquals(
    zstdDecompressSync(Buffer.concat([a, b])).toString(),
    "hello world",
  );
  assertEquals(
    zstdDecompressSync(Buffer.concat([skip, a])).toString(),
    "hello ",
  );
  assertEquals(
    zstdDecompressSync(Buffer.concat([a, skip])).toString(),
    "hello ",
  );
  assertEquals(
    zstdDecompressSync(Buffer.concat([a, skip, b, skip])).toString(),
    "hello world",
  );
  // Every input byte is consumed.
  const twoFrames = Buffer.concat([a, skip, b]);
  assertZstdRoundTrip(twoFrames, Buffer.from("hello world"));
});

Deno.test("zstd async decompression decodes every frame", async () => {
  const a = zstdCompressSync(Buffer.from("hello "));
  const b = zstdCompressSync(Buffer.from("world"));
  const result = await new Promise<Buffer>((resolve, reject) => {
    zstdDecompress(Buffer.concat([a, zstdSkippableFrame, b]), (err, out) => {
      if (err) reject(err);
      else resolve(out);
    });
  });
  assertEquals(result.toString(), "hello world");
});

Deno.test("zstd decompression decodes every frame with a small output buffer", async () => {
  // Incompressible frames larger than the output chunk, so frame ends meet a
  // full output buffer and the retry loops.
  const first = deterministicZstdInput(300);
  const second = deterministicZstdInput(500).subarray(200);
  const input = Buffer.concat([first, second]);
  const compressed = Buffer.concat([
    zstdCompressSync(first),
    zstdSkippableFrame,
    zstdCompressSync(second),
  ]);
  const chunkSize = constants.Z_MIN_CHUNK;
  assertEquals(zstdDecompressSync(compressed, { chunkSize }), input);
  const asyncResult = await new Promise<Buffer>((resolve, reject) => {
    zstdDecompress(compressed, { chunkSize }, (err, out) => {
      if (err) reject(err);
      else resolve(out);
    });
  });
  assertEquals(asyncResult, input);
});

Deno.test("zstd streaming decompression decodes frames split across writes", async () => {
  const a = zstdCompressSync(Buffer.from("hello "));
  const b = zstdCompressSync(Buffer.from("world"));
  const compressed = Buffer.concat([a, zstdSkippableFrame, b]);
  // One byte per write: every frame boundary and magic number is split.
  const decompressor = createZstdDecompress();
  const output = buffer(decompressor);
  for (let i = 0; i < compressed.length; i++) {
    decompressor.write(compressed.subarray(i, i + 1));
  }
  decompressor.end();
  assertEquals((await output).toString(), "hello world");
});

Deno.test("zstd decompression stops at trailing input that is not a frame", () => {
  const a = zstdCompressSync(Buffer.from("hello "));
  const b = zstdCompressSync(Buffer.from("world"));
  const junk = Buffer.from("not a zstd frame");
  // As Node: input after the last frame that starts no frame is ignored...
  assertEquals(
    zstdDecompressSync(Buffer.concat([a, b, junk])).toString(),
    "hello world",
  );
  // ...or refused with rejectGarbageAfterEnd.
  const err = assertThrows(() =>
    zstdDecompressSync(
      Buffer.concat([a, b, junk]),
      {
        rejectGarbageAfterEnd: true,
      } as Parameters<typeof zstdDecompressSync>[1],
    )
  ) as { code?: string };
  assertEquals(err.code, "ERR_TRAILING_JUNK_AFTER_STREAM_END");
  // Junk before the first frame is still a decode error.
  assertThrows(() => zstdDecompressSync(Buffer.concat([junk, a])));
});

// Every compression/decompression backend whose native handle writes the
// post-write avail_out/avail_in pair back into `_writeState`. Decoders are
// paired with valid compressed input so the write reaches the result buffer
// instead of bailing out on a decode error.
const raw = new Uint8Array(16).fill(0x61);
const writeStateCases: [() => unknown, Uint8Array][] = [
  [createDeflate, raw],
  [createGzip, raw],
  [createGunzip, gzipSync(raw)],
  [createBrotliCompress, raw],
  [createBrotliDecompress, brotliCompressSync(raw)],
  [createZstdCompress, raw],
  [createZstdDecompress, zstdCompressSync(raw)],
];

// The native zlib/brotli/zstd bindings must not retain a pointer into the JS
// `_writeState` buffer across calls. The result buffer is passed per write and
// bounds checked, so detaching it (e.g. via a structuredClone transfer) before
// a write is harmless rather than writing into a freed backing store.
Deno.test("zlib writeSync does not write through a detached _writeState", () => {
  const output = new Uint8Array(128);

  // Each of these would crash or corrupt the heap before the fix. With the
  // buffer detached the result write must be a no-op; the only thing asserted
  // is that the process survives and nothing lands in the freed backing store.
  for (const [factory, input] of writeStateCases) {
    // deno-lint-ignore no-explicit-any
    const stream = factory() as any;
    const handle = stream._handle;
    const state = stream._writeState;
    // Detach the underlying ArrayBuffer, freeing the backing store.
    structuredClone(state.buffer, { transfer: [state.buffer] });
    assertEquals(state.buffer.byteLength, 0);
    handle.writeSync(
      0,
      input,
      0,
      input.length,
      output,
      0,
      output.length,
      state,
    );
    assertEquals(state.buffer.byteLength, 0);
  }
});

// Guards the other direction: with a live buffer the per-write result must
// actually be written. A regression that dropped or misrouted the argument
// would silently leave `_writeState` untouched and pass the detach test above.
Deno.test("zlib writeSync populates _writeState per call", () => {
  const SENTINEL = 0xffffffff;
  const input = new Uint8Array(32).fill(0x61);
  const output = new Uint8Array(128);

  // Decoders need valid input to reach the result write, so only the encoders
  // are exercised here; the shared native path covers the decoders.
  for (
    const factory of [
      createDeflate,
      createGzip,
      createBrotliCompress,
      createZstdCompress,
    ]
  ) {
    // deno-lint-ignore no-explicit-any
    const stream = factory() as any;
    const handle = stream._handle;
    const state = stream._writeState;
    state[0] = SENTINEL;
    state[1] = SENTINEL;
    // flush 0 means "process / no flush" across zlib, brotli and zstd.
    handle.writeSync(
      0,
      input,
      0,
      input.length,
      output,
      0,
      output.length,
      state,
    );
    // avail_out and avail_in were written, replacing the sentinel, and stay
    // within the bounds of the output and input buffers.
    assert(state[0] !== SENTINEL, "avail_out was not written");
    assert(state[1] !== SENTINEL, "avail_in was not written");
    assert(state[0] <= output.length, "avail_out out of range");
    assert(state[1] <= input.length, "avail_in out of range");
  }
});

// Same regression as the writeSync detach test above, but for the async
// `handle.write` op. That op is a separately duplicated native function which
// also writes the result pair back into `_writeState`, so it carries its own
// copy of the bounds check and needs its own coverage. The op is invoked
// directly (rather than through the stream) so the detach is observed against
// the freed backing store before any other state mutates. brotli/zstd run
// `processCallback` synchronously from the op, which then reads the now-detached
// state and throws downstream; that throw is unrelated to the native result
// write under test and is swallowed. Surviving the call with the buffer still
// detached is the assertion.
Deno.test("zlib write does not write through a detached _writeState", () => {
  const output = new Uint8Array(128);

  for (const [factory, input] of writeStateCases) {
    // deno-lint-ignore no-explicit-any
    const stream = factory() as any;
    const handle = stream._handle;
    const state = stream._writeState;
    // Detach the underlying ArrayBuffer, freeing the backing store.
    structuredClone(state.buffer, { transfer: [state.buffer] });
    assertEquals(state.buffer.byteLength, 0);
    try {
      handle.write(
        0,
        input,
        0,
        input.length,
        output,
        0,
        output.length,
        state,
      );
    } catch {
      // Expected for the engines whose op runs processCallback synchronously:
      // it reads the detached state and throws. The native result write (the
      // thing under test) already happened as a no-op before the callback.
    }
    assertEquals(state.buffer.byteLength, 0);
  }
});

// Some npm packages (e.g. pngjs's synchronous inflate) call the low-level
// `_handle.writeSync()` directly using Node's binding signature, which omits
// the trailing write-state buffer argument and instead reads the result back
// from the stream's `_writeState`. Moving the result buffer to a per-write
// argument must not break that calling convention: the handle injects the
// stream's `_writeState` when the caller leaves it out.
Deno.test("zlib writeSync works with the Node 7-argument signature", () => {
  // zlib stream of an empty payload, decoded with the low-level handle.
  const input = Buffer.from([0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
  const output = Buffer.allocUnsafe(1024);
  // deno-lint-ignore no-explicit-any
  const stream = createInflate() as any;
  const state = stream._writeState;
  state[0] = 0xffffffff;
  state[1] = 0xffffffff;
  // Note: only seven arguments, no trailing write-state buffer.
  stream._handle.writeSync(
    constants.Z_FINISH,
    input,
    0,
    input.length,
    output,
    0,
    output.length,
  );
  // The avail_out/avail_in pair was written back into `_writeState`.
  assert(state[0] !== 0xffffffff, "avail_out was not written");
  assert(state[1] !== 0xffffffff, "avail_in was not written");
  assert(state[0] <= output.length, "avail_out out of range");
  assert(state[1] <= input.length, "avail_in out of range");
});

// Callers that drive `_handle.writeSync()` directly (see above) choose the
// offsets and lengths themselves. The Brotli encoder ops used to index the
// backing store with them unchecked, which panicked the process; they must
// report an out-of-range window as an error instead.
Deno.test("brotli writeSync rejects out-of-range offsets", () => {
  const input = Buffer.from("hello");
  const output = Buffer.allocUnsafe(1024);
  // deno-lint-ignore no-explicit-any
  const handle = (createBrotliCompress() as any)._handle;

  const writeSync = (
    inOff: number,
    inLen: number,
    outOff: number,
    outLen: number,
  ) =>
    handle.writeSync(
      constants.BROTLI_OPERATION_PROCESS,
      input,
      inOff,
      inLen,
      output,
      outOff,
      outLen,
    );

  assertThrows(() => writeSync(0, input.length + 1, 0, output.length));
  assertThrows(() => writeSync(input.length, 1, 0, output.length));
  assertThrows(() => writeSync(0xffffffff, 1, 0, output.length));
  assertThrows(() => writeSync(0, input.length, 0, output.length + 1));
  assertThrows(() => writeSync(0, input.length, output.length, 1));
  assertThrows(() => writeSync(0, input.length, 0xffffffff, 1));
  // The in-range window still works.
  writeSync(0, input.length, 0, output.length);
});

Deno.test("Brotli encoder validates direct handle operations", () => {
  const input = Buffer.alloc(0);
  const output = Buffer.allocUnsafe(1024);
  const operations = [
    constants.BROTLI_OPERATION_PROCESS,
    constants.BROTLI_OPERATION_FLUSH,
    constants.BROTLI_OPERATION_FINISH,
    constants.BROTLI_OPERATION_EMIT_METADATA,
  ];

  for (const operation of operations) {
    // deno-lint-ignore no-explicit-any
    const handle = (createBrotliCompress() as any)._handle;
    handle.writeSync(
      operation,
      input,
      0,
      input.length,
      output,
      0,
      output.length,
    );
  }

  const invalidOperation = constants.BROTLI_OPERATION_EMIT_METADATA + 1;
  for (const method of ["writeSync", "write"] as const) {
    // deno-lint-ignore no-explicit-any
    const handle = (createBrotliCompress() as any)._handle;
    assertThrows(
      () =>
        handle[method](
          invalidOperation,
          input,
          0,
          input.length,
          output,
          0,
          output.length,
        ),
      TypeError,
      "invalid Brotli operation",
    );
  }
});

Deno.test("Brotli encoder rejects oversized direct init parameters", () => {
  // deno-lint-ignore no-explicit-any
  const handle = (createBrotliCompress() as any)._handle;
  const params = new Uint32Array(257);
  params.fill(0xffffffff);
  assertEquals(handle.init(params, () => {}), false);
});

// Ported from Node's test/parallel/test-zlib-reject-garbage-after-end.js as
// of v26.10.0 (nodejs/node#65865), whose zstd cases expect every concatenated
// frame to be decoded. The vendored node_compat copy (Node 26.5) expects zstd
// to stop after the first frame, so it is ignored there and its cases run
// here (DENEXT.md item 632).
// Copyright Joyent and Node contributors. All rights reserved. MIT license.
// https://github.com/nodejs/node/blob/v26.10.0/test/parallel/test-zlib-reject-garbage-after-end.js

// deno-lint-ignore no-explicit-any
type AnyFn = (...args: any[]) => any;

function assertTrailingJunkError(err: unknown) {
  const e = err as { code?: string; name?: string };
  assertEquals(e?.code, "ERR_TRAILING_JUNK_AFTER_STREAM_END", String(err));
  assertEquals(e?.name, "TypeError", String(err));
}

function rejectGarbageCallAsync(
  fn: AnyFn,
  input: Buffer,
  options?: object,
): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    fn(input, options, (err: Error | null, result: Buffer) => {
      if (err) reject(err);
      else resolve(result);
    });
  });
}

async function rejectGarbageCollect(
  // deno-lint-ignore no-explicit-any
  stream: any,
  ...inputs: Buffer[]
): Promise<Buffer> {
  const chunks: Buffer[] = [];
  stream.on("data", (chunk: Buffer) => chunks.push(chunk));
  const done = new Promise<void>((resolve, reject) => {
    stream.on("end", resolve);
    stream.on("error", reject);
  });
  for (let i = 0; i < inputs.length - 1; i++) {
    stream.write(inputs[i]);
  }
  stream.end(inputs[inputs.length - 1]);
  await done;
  return Buffer.concat(chunks);
}

async function assertRejectsTrailingJunk(promise: Promise<unknown>) {
  let error: unknown;
  try {
    await promise;
  } catch (e) {
    error = e;
  }
  assert(error !== undefined, "expected a rejection");
  assertTrailingJunkError(error);
}

function assertThrowsTrailingJunk(fn: () => unknown) {
  let error: unknown;
  try {
    fn();
  } catch (e) {
    error = e;
  }
  assert(error !== undefined, "expected a throw");
  assertTrailingJunkError(error);
}

const rejectGarbageCases: {
  label: string;
  compress: AnyFn;
  decompress: AnyFn;
  decompressSync: AnyFn;
  createDecompress: AnyFn;
  defaultOutput: string;
  trailingInput?: Buffer;
}[] = [
  {
    label: "inflate",
    compress: zlib.deflateSync,
    decompress: zlib.inflate,
    decompressSync: zlib.inflateSync,
    createDecompress: zlib.createInflate,
    defaultOutput: "a",
  },
  {
    label: "inflateRaw",
    compress: zlib.deflateRawSync,
    decompress: zlib.inflateRaw,
    decompressSync: zlib.inflateRawSync,
    createDecompress: zlib.createInflateRaw,
    defaultOutput: "a",
  },
  {
    label: "gunzip",
    compress: zlib.gzipSync,
    decompress: zlib.gunzip,
    decompressSync: zlib.gunzipSync,
    createDecompress: zlib.createGunzip,
    defaultOutput: "aa",
  },
  {
    label: "unzip",
    compress: zlib.gzipSync,
    decompress: zlib.unzip,
    decompressSync: zlib.unzipSync,
    createDecompress: zlib.createUnzip,
    defaultOutput: "aa",
  },
  {
    label: "brotli",
    compress: zlib.brotliCompressSync,
    decompress: zlib.brotliDecompress,
    decompressSync: zlib.brotliDecompressSync,
    createDecompress: zlib.createBrotliDecompress,
    defaultOutput: "a",
  },
  {
    label: "zstd",
    compress: zlib.zstdCompressSync,
    decompress: zlib.zstdDecompress,
    decompressSync: zlib.zstdDecompressSync,
    createDecompress: zlib.createZstdDecompress,
    defaultOutput: "a",
    trailingInput: Buffer.from("trailing junk"),
  },
];

for (
  const {
    label,
    compress,
    decompress,
    decompressSync,
    createDecompress,
    defaultOutput,
    trailingInput,
  } of rejectGarbageCases
) {
  Deno.test(`rejectGarbageAfterEnd rejects trailing input for ${label}`, async () => {
    const compressed = compress(Buffer.from("a"));
    const withTrailingInput = Buffer.concat([
      compressed,
      trailingInput ?? compressed,
    ]);

    assertEquals(decompressSync(withTrailingInput).toString(), defaultOutput);
    assertEquals(
      (await rejectGarbageCallAsync(decompress, withTrailingInput)).toString(),
      defaultOutput,
    );
    assertEquals(
      (await rejectGarbageCollect(createDecompress(), withTrailingInput))
        .toString(),
      defaultOutput,
    );

    assertThrowsTrailingJunk(() =>
      decompressSync(withTrailingInput, { rejectGarbageAfterEnd: true })
    );
    await assertRejectsTrailingJunk(
      rejectGarbageCallAsync(decompress, withTrailingInput, {
        rejectGarbageAfterEnd: true,
      }),
    );
    await assertRejectsTrailingJunk(
      rejectGarbageCollect(
        createDecompress({ rejectGarbageAfterEnd: true }),
        withTrailingInput,
      ),
    );
  });
}

Deno.test("rejectGarbageAfterEnd must be a boolean", () => {
  const compressed = zlib.deflateSync(Buffer.from("a"));

  for (const value of [1, "true", null]) {
    for (
      const fn of [
        // A wrong type on purpose: the option must be a boolean.
        () =>
          zlib.inflateSync(
            compressed,
            { rejectGarbageAfterEnd: value } as unknown as zlib.ZlibOptions,
          ),
        () =>
          zlib.createInflate(
            { rejectGarbageAfterEnd: value } as unknown as zlib.ZlibOptions,
          ),
      ]
    ) {
      const err = assertThrows(fn) as { code?: string; name?: string };
      assertEquals(err.code, "ERR_INVALID_ARG_TYPE");
      assertEquals(err.name, "TypeError");
    }
  }
});

Deno.test("zstd decompresses concatenated frames regardless of chunking", async () => {
  const first = zlib.zstdCompressSync("a");
  const second = zlib.zstdCompressSync("b");
  const skippable = Buffer.alloc(12);
  skippable.writeUInt32LE(0x184d2a50, 0);
  skippable.writeUInt32LE(4, 4);
  skippable.write("meta", 8);

  for (
    const input of [
      Buffer.concat([first, second]),
      Buffer.concat([first, skippable, second]),
    ]
  ) {
    for (const rejectGarbageAfterEnd of [false, true]) {
      const options = { rejectGarbageAfterEnd };
      assertEquals(
        zlib.zstdDecompressSync(input, options as unknown as zlib.ZstdOptions)
          .toString(),
        "ab",
      );
      assertEquals(
        (await rejectGarbageCallAsync(zlib.zstdDecompress, input, options))
          .toString(),
        "ab",
      );

      for (let split = 0; split <= input.length; split++) {
        assertEquals(
          (await rejectGarbageCollect(
            zlib.createZstdDecompress(options as unknown as zlib.ZstdOptions),
            input.subarray(0, split),
            input.subarray(split),
          )).toString(),
          "ab",
          `split at byte ${split}`,
        );
      }
    }
  }
});

Deno.test("zstd trailing junk handling is independent of chunking", async () => {
  const compressed = zlib.zstdCompressSync("a");
  const laterFrame = zlib.zstdCompressSync("b");
  const junk = Buffer.from("trailing junk");

  assertEquals(
    (await rejectGarbageCollect(
      zlib.createZstdDecompress(),
      compressed,
      junk,
      laterFrame,
    )).toString(),
    "a",
  );
  await assertRejectsTrailingJunk(
    rejectGarbageCollect(
      zlib.createZstdDecompress(
        { rejectGarbageAfterEnd: true } as unknown as zlib.ZstdOptions,
      ),
      compressed,
      junk,
    ),
  );
});

Deno.test("zstd handles incomplete trailing frame identifiers as junk", async () => {
  const compressed = zlib.zstdCompressSync("a");
  const framePrefix = zlib.zstdCompressSync("b").subarray(0, 3);

  for (let length = 1; length <= framePrefix.length; length++) {
    const trailing = framePrefix.subarray(0, length);
    assertEquals(
      zlib.zstdDecompressSync(Buffer.concat([compressed, trailing])).toString(),
      "a",
    );
    assertThrowsTrailingJunk(() =>
      zlib.zstdDecompressSync(
        Buffer.concat([compressed, trailing]),
        { rejectGarbageAfterEnd: true } as unknown as zlib.ZstdOptions,
      )
    );
    assertEquals(
      (await rejectGarbageCollect(
        zlib.createZstdDecompress(),
        compressed,
        trailing,
      )).toString(),
      "a",
    );
  }
});

Deno.test("zstd reports errors in subsequent frames", async () => {
  const first = zlib.zstdCompressSync("a");
  const second = zlib.zstdCompressSync("b", {
    params: {
      [zlib.constants.ZSTD_c_checksumFlag]: 1,
    },
  });
  second[second.length - 1] ^= 1;
  const input = Buffer.concat([first, second]);

  const err = assertThrows(() => zlib.zstdDecompressSync(input)) as {
    code?: string;
  };
  assertEquals(err.code, "ZSTD_error_checksum_wrong");
  let streamError: { code?: string } | undefined;
  try {
    await rejectGarbageCollect(zlib.createZstdDecompress(), first, second);
  } catch (e) {
    streamError = e as { code?: string };
  }
  assertEquals(streamError?.code, "ZSTD_error_checksum_wrong");
});

Deno.test("zstd decompresses multiple frames across output buffers", async () => {
  const firstInput = Buffer.allocUnsafe(1024);
  const secondInput = Buffer.allocUnsafe(1024);
  for (let i = 0; i < firstInput.length; i++) {
    firstInput[i] = i;
    secondInput[i] = i + 1;
  }
  const input = Buffer.concat([
    zlib.zstdCompressSync(firstInput),
    zlib.zstdCompressSync(secondInput),
  ]);
  const expected = Buffer.concat([firstInput, secondInput]);
  const options = { chunkSize: 64 };

  assertEquals(zlib.zstdDecompressSync(input, options), expected);
  assertEquals(
    await rejectGarbageCollect(zlib.createZstdDecompress(options), input),
    expected,
  );
});

// Node >= 26.10 (nodejs/node#65865): input that ends inside a frame is
// "unexpected end of file" (Z_BUF_ERROR); one that ends in part of another
// frame's magic number after a complete frame is trailing junk, dropped or
// refused under rejectGarbageAfterEnd (DENEXT.md item 632).
Deno.test("zstd input that ends inside a frame is an unexpected end of file", async () => {
  const compressed = zlib.zstdCompressSync(Buffer.from("hello world"));
  const truncated = compressed.subarray(0, compressed.length - 2);
  const err = assertThrows(() => zlib.zstdDecompressSync(truncated)) as {
    code?: string;
    errno?: number;
    message?: string;
  };
  assertEquals(
    [err.code, err.errno, err.message],
    ["Z_BUF_ERROR", zlib.constants.Z_BUF_ERROR, "unexpected end of file"],
  );
  let streamError: { code?: string } | undefined;
  try {
    await rejectGarbageCollect(zlib.createZstdDecompress(), truncated);
  } catch (e) {
    streamError = e as { code?: string };
  }
  assertEquals(streamError?.code, "Z_BUF_ERROR");
  // A complete frame followed by a whole magic number and nothing else is a
  // truncated second frame, not junk.
  const magic = compressed.subarray(0, 4);
  assertEquals(
    (assertThrows(() =>
      zlib.zstdDecompressSync(Buffer.concat([compressed, magic]))
    ) as { code?: string }).code,
    "Z_BUF_ERROR",
  );
});

Deno.test("zstd trailing partial magic across writes is junk at the end", async () => {
  const compressed = zlib.zstdCompressSync(Buffer.from("a"));
  const prefix = zlib.zstdCompressSync(Buffer.from("b")).subarray(0, 2);
  // The prefix arrives in a write of its own, before the end.
  assertEquals(
    (await rejectGarbageCollect(
      zlib.createZstdDecompress(),
      compressed,
      prefix.subarray(0, 1),
      prefix.subarray(1),
    )).toString(),
    "a",
  );
  await assertRejectsTrailingJunk(
    rejectGarbageCollect(
      zlib.createZstdDecompress(
        { rejectGarbageAfterEnd: true } as unknown as zlib.ZstdOptions,
      ),
      compressed,
      prefix.subarray(0, 1),
      prefix.subarray(1),
    ),
  );
});
