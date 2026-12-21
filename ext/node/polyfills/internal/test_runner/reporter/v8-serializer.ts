// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  SymbolAsyncIterator,
  SymbolIterator,
  TypedArrayPrototypeGetLength,
  TypedArrayPrototypeSet,
} = primordials;

function getV8() {
  return globalThis.process.getBuiltinModule("node:v8");
}

function getBuffer() {
  return core.loadExtScript("ext:deno_node/internal/buffer.mjs").Buffer;
}

function getFileRunner() {
  return core.loadExtScript("ext:deno_node/internal/test/file_runner.ts");
}

async function* v8Reporter(source) {
  const { DefaultSerializer } = getV8();
  const Buffer = getBuffer();
  const { serializeError } = getFileRunner();
  const headerSerializer = new DefaultSerializer();
  headerSerializer.writeHeader();
  const headerLength = TypedArrayPrototypeGetLength(
    headerSerializer.releaseBuffer(),
  );

  const iterator = source[SymbolAsyncIterator]
    ? source[SymbolAsyncIterator]()
    : source[SymbolIterator]();

  while (true) {
    // deno-lint-ignore deno-internal/prefer-primordials
    const { done, value: item } = await iterator.next();
    if (done) break;
    const serializer = new DefaultSerializer();
    const originalError = item?.data?.details?.error;
    if (originalError) {
      item.data.details.error = serializeError(originalError);
    }
    serializer.writeHeader();
    serializer.writeRawBytes(Buffer.allocUnsafe(4));
    serializer.writeHeader();
    serializer.writeValue(item);

    if (originalError) {
      item.data.details.error = originalError;
    }

    const serializedMessage = serializer.releaseBuffer();
    const serializedMessageLength =
      TypedArrayPrototypeGetLength(serializedMessage) - (4 + headerLength);

    TypedArrayPrototypeSet(
      serializedMessage,
      [
        (serializedMessageLength >> 24) & 0xFF,
        (serializedMessageLength >> 16) & 0xFF,
        (serializedMessageLength >> 8) & 0xFF,
        serializedMessageLength & 0xFF,
      ],
      headerLength,
    );
    yield serializedMessage;
  }
}

return {
  v8Reporter,
  default: v8Reporter,
};
})();
