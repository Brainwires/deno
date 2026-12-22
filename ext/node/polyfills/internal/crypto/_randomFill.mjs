// Copyright 2018-2026 the Deno authors. MIT license.

(function () {
const { core, primordials } = __bootstrap;
const { op_node_fill_random, op_node_fill_random_async } = core.ops;
const {
  ArrayBufferPrototype,
  ArrayBufferPrototypeGetByteLength,
  DataViewPrototypeGetBuffer,
  DataViewPrototypeGetByteLength,
  DataViewPrototypeGetByteOffset,
  FunctionPrototypeCall,
  MathMin,
  NumberIsNaN,
  ObjectGetOwnPropertyDescriptor,
  PromisePrototypeThen,
  SharedArrayBufferPrototypeGetByteLength,
  TypedArrayPrototypeGetBuffer,
  TypedArrayPrototypeGetByteLength,
  TypedArrayPrototypeGetByteOffset,
  TypedArrayPrototypeGetLength,
  TypedArrayPrototypeGetSymbolToStringTag,
  TypedArrayPrototypeSet,
  Uint8Array,
} = primordials;

const arrayBufferGetImmutable = ObjectGetOwnPropertyDescriptor(
  ArrayBufferPrototype,
  "immutable",
)?.get;

const { Buffer, kMaxLength } = core.loadExtScript(
  "ext:deno_node/internal/buffer.mjs",
);
const {
  isAnyArrayBuffer,
  isArrayBuffer,
  isArrayBufferView,
  isDataView,
  isTypedArray,
} = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);

function getTypedArrayElementSize(view) {
  switch (TypedArrayPrototypeGetSymbolToStringTag(view)) {
    case "Int8Array":
    case "Uint8Array":
    case "Uint8ClampedArray":
      return 1;
    case "Int16Array":
    case "Uint16Array":
    case "Float16Array":
      return 2;
    case "Int32Array":
    case "Uint32Array":
    case "Float32Array":
      return 4;
    case "Float64Array":
    case "BigInt64Array":
    case "BigUint64Array":
      return 8;
    default:
      return 1;
  }
}

function getBufferMetadata(buf) {
  if (isTypedArray(buf)) {
    return {
      buffer: TypedArrayPrototypeGetBuffer(buf),
      byteOffset: TypedArrayPrototypeGetByteOffset(buf),
      byteLength: TypedArrayPrototypeGetByteLength(buf),
      elementLength: TypedArrayPrototypeGetLength(buf),
      elementSize: getTypedArrayElementSize(buf),
    };
  }
  if (isDataView(buf)) {
    const byteLength = DataViewPrototypeGetByteLength(buf);
    return {
      buffer: DataViewPrototypeGetBuffer(buf),
      byteOffset: DataViewPrototypeGetByteOffset(buf),
      byteLength,
      elementLength: byteLength,
      elementSize: 1,
    };
  }
  const byteLength = isArrayBuffer(buf)
    ? ArrayBufferPrototypeGetByteLength(buf)
    : SharedArrayBufferPrototypeGetByteLength(buf);
  return {
    buffer: buf,
    byteOffset: 0,
    byteLength,
    elementLength: byteLength,
    elementSize: 1,
  };
}
const {
  ERR_INVALID_ARG_TYPE,
  ERR_OUT_OF_RANGE,
  NodeTypeError,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");

function assertMutableArrayBuffer(buffer) {
  if (
    arrayBufferGetImmutable !== undefined &&
    isArrayBuffer(buffer) &&
    FunctionPrototypeCall(arrayBufferGetImmutable, buffer)
  ) {
    throw new NodeTypeError(
      "ERR_INVALID_ARG_VALUE",
      "The 'buf' argument must not be backed by an immutable ArrayBuffer",
    );
  }
}
const {
  validateFunction,
  validateNumber,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");

const kMaxInt32 = 2 ** 31 - 1;
const kMaxPossibleLength = MathMin(kMaxLength, kMaxInt32);

// Mirrors Node's lib/internal/crypto/random.js assertOffset().
function assertOffset(offset, elementSize, length) {
  validateNumber(offset, "offset");
  offset *= elementSize;

  const maxLength = MathMin(length, kMaxPossibleLength);
  if (NumberIsNaN(offset) || offset > maxLength || offset < 0) {
    throw new ERR_OUT_OF_RANGE("offset", `>= 0 && <= ${maxLength}`, offset);
  }

  return offset >>> 0;
}

// Mirrors Node's lib/internal/crypto/random.js assertSize().
function assertSize(size, elementSize, offset, length) {
  validateNumber(size, "size");
  size *= elementSize;

  if (NumberIsNaN(size) || size > kMaxPossibleLength || size < 0) {
    throw new ERR_OUT_OF_RANGE(
      "size",
      `>= 0 && <= ${kMaxPossibleLength}`,
      size,
    );
  }

  if (size + offset > length) {
    throw new ERR_OUT_OF_RANGE(
      "size + offset",
      `<= ${length}`,
      size + offset,
    );
  }

  return size >>> 0;
}

function randomFill(buf, offset, size, cb) {
  if (!isAnyArrayBuffer(buf) && !isArrayBufferView(buf)) {
    throw new ERR_INVALID_ARG_TYPE(
      "buf",
      ["ArrayBuffer", "ArrayBufferView"],
      buf,
    );
  }

  const {
    buffer,
    byteOffset,
    byteLength,
    elementLength,
    elementSize,
  } = getBufferMetadata(buf);

  if (typeof offset === "function") {
    cb = offset;
    offset = 0;
    // Size is a length here; assertSize() turns it into a number of bytes.
    size = elementLength;
  } else if (typeof size === "function") {
    cb = size;
    size = elementLength - offset;
  } else {
    validateFunction(cb, "callback");
  }

  offset = assertOffset(offset, elementSize, byteLength);

  if (size === undefined) {
    size = byteLength - offset;
  } else {
    size = assertSize(size, elementSize, offset, byteLength);
  }

  if (size === 0) {
    cb(null, buf);
    return;
  }

  assertMutableArrayBuffer(buffer);

  PromisePrototypeThen(op_node_fill_random_async(size), (randomData) => {
    const randomBuf = Buffer.from(TypedArrayPrototypeGetBuffer(randomData));
    const target = new Uint8Array(buffer, byteOffset + offset, size);
    TypedArrayPrototypeSet(
      target,
      new Uint8Array(TypedArrayPrototypeGetBuffer(randomBuf), 0, size),
    );
    cb(null, buf);
  }, (err) => cb(err));
}

function randomFillSync(buf, offset = 0, size) {
  if (!isAnyArrayBuffer(buf) && !isArrayBufferView(buf)) {
    throw new ERR_INVALID_ARG_TYPE(
      "buf",
      ["ArrayBuffer", "ArrayBufferView"],
      buf,
    );
  }

  const {
    buffer,
    byteOffset,
    byteLength,
    elementSize,
  } = getBufferMetadata(buf);

  offset = assertOffset(offset, elementSize, byteLength);

  if (size === undefined) {
    size = byteLength - offset;
  } else {
    size = assertSize(size, elementSize, offset, byteLength);
  }

  if (size === 0) {
    return buf;
  }

  assertMutableArrayBuffer(buffer);

  const bytes = new Uint8Array(buffer, byteOffset + offset, size);
  op_node_fill_random(bytes);

  return buf;
}

return { default: randomFill, randomFill, randomFillSync };
})();
