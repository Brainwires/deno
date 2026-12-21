// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  ArrayPrototypeForEach,
  ArrayPrototypeIncludes,
  ArrayPrototypePush,
  ArrayPrototypeShift,
  SafeSet,
  SetPrototypeHas,
  StringFromCharCode,
  StringPrototypeIndexOf,
  StringPrototypeSlice,
  TypedArrayPrototypeGetLength,
  TypedArrayPrototypeSubarray,
} = primordials;

const kDiagnosticsFilterArgs = [
  "tests",
  "suites",
  "pass",
  "fail",
  "cancelled",
  "skipped",
  "todo",
  "duration_ms",
];
const kExecutionOrderedEvents = new SafeSet([
  "test:enqueue",
  "test:dequeue",
  "test:complete",
  "test:log",
]);
const kFailureSubtests = "subtestsFailed";

let _v8Header = null;
function getV8Header() {
  if (_v8Header === null) {
    const { DefaultSerializer } = globalThis.process.getBuiltinModule(
      "node:v8",
    );
    const Buffer = core.loadExtScript(
      "ext:deno_node/internal/buffer.mjs",
    ).Buffer;
    const s = new DefaultSerializer();
    s.writeHeader();
    _v8Header = Buffer.from(s.releaseBuffer());
  }
  return _v8Header;
}

class FileTest {
  #rawBuffer = [];
  #rawBufferSize = 0;
  #pendingPartialV8Header = false;
  #reportedChildren = 0;
  #reportBuffer = [];

  constructor(options = undefined) {
    const opts = options ?? { __proto__: null };
    const path = globalThis.process.getBuiltinModule("node:path");
    const { PassThrough } = core.loadExtScript(
      "ext:deno_node/internal/streams/passthrough.js",
    );
    const cwd = opts?.harness?.config?.cwd ?? globalThis.process.cwd();
    this.name = opts.name ?? "";
    this.loc = {
      __proto__: null,
      file: this.name ? path.resolve(cwd, this.name) : cwd,
      line: 1,
      column: 1,
    };
    this.error = null;
    this.failedSubtests = false;
    this.reporter = new PassThrough({ __proto__: null, objectMode: true });
  }

  isClearToSend() {
    return true;
  }

  #skipReporting() {
    return this.#reportedChildren > 0 &&
      (!this.error || this.error.failureType === kFailureSubtests);
  }

  #checkNestedComment(comment) {
    const firstSpaceIndex = StringPrototypeIndexOf(comment, " ");
    if (firstSpaceIndex === -1) return false;
    const secondSpaceIndex = StringPrototypeIndexOf(
      comment,
      " ",
      firstSpaceIndex + 1,
    );
    return secondSpaceIndex === -1 &&
      ArrayPrototypeIncludes(
        kDiagnosticsFilterArgs,
        StringPrototypeSlice(comment, 0, firstSpaceIndex),
      );
  }

  #handleReportItem(item) {
    if (this.name !== "") {
      item.data.entryFile = this.loc.file;
    }
    const isTopLevel = item.data.nesting === 0;
    if (isTopLevel) {
      if (item.type === "test:plan" && this.#skipReporting()) {
        return;
      }
      if (
        item.type === "test:diagnostic" &&
        this.#checkNestedComment(item.data.message)
      ) {
        return;
      }
    }
    if (item.data.details?.error) {
      const { deserializeError } = core.loadExtScript(
        "ext:deno_node/internal/test/file_runner.ts",
      );
      item.data.details.error = deserializeError(item.data.details.error);
    }
    this.reporter.write(item);
  }

  #accumulateReportItem(item) {
    if (item.type !== "test:pass" && item.type !== "test:fail") return;
    this.#reportedChildren++;
    if (item.data.nesting === 0 && item.type === "test:fail") {
      this.failedSubtests = true;
    }
  }

  #drainReportBuffer() {
    if (this.#reportBuffer.length > 0) {
      ArrayPrototypeForEach(
        this.#reportBuffer,
        (ast) => this.#handleReportItem(ast),
      );
      this.#reportBuffer = [];
    }
  }

  addToReport(item) {
    if (SetPrototypeHas(kExecutionOrderedEvents, item.type)) {
      this.#handleReportItem(item);
      return;
    }
    this.#accumulateReportItem(item);
    if (!this.isClearToSend()) {
      ArrayPrototypePush(this.#reportBuffer, item);
      return;
    }
    this.#drainReportBuffer();
    this.#handleReportItem(item);
  }

  drain() {
    this.#drainRawBuffer();
    this.#drainReportBuffer();
  }

  parseMessage(readData) {
    const Buffer = core.loadExtScript(
      "ext:deno_node/internal/buffer.mjs",
    ).Buffer;
    const v8Header = getV8Header();
    const kV8HeaderLength = TypedArrayPrototypeGetLength(v8Header);
    const kSerializedSizeHeader = 4 + kV8HeaderLength;

    let dataLength = TypedArrayPrototypeGetLength(readData);
    if (this.#pendingPartialV8Header) {
      // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.concat
      readData = Buffer.concat([
        TypedArrayPrototypeSubarray(v8Header, 0, 1),
        readData,
      ]);
      dataLength = TypedArrayPrototypeGetLength(readData);
      this.#pendingPartialV8Header = false;
    }

    if (dataLength === 0) return;
    const partialV8Header = readData[dataLength - 1] === v8Header[0];

    if (partialV8Header) {
      readData = TypedArrayPrototypeSubarray(readData, 0, dataLength - 1);
      dataLength--;
    }

    if (dataLength > 0) {
      if (
        this.#rawBuffer[0] &&
        TypedArrayPrototypeGetLength(this.#rawBuffer[0]) < kSerializedSizeHeader
      ) {
        // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.concat
        this.#rawBuffer[0] = Buffer.concat([this.#rawBuffer[0], readData]);
      } else {
        ArrayPrototypePush(this.#rawBuffer, Buffer.from(readData));
      }
      this.#rawBufferSize += dataLength;
      this.#processRawBuffer();
    }

    if (partialV8Header) {
      this.#pendingPartialV8Header = true;
    }
  }

  #drainRawBuffer() {
    const v8Header = getV8Header();
    if (this.#pendingPartialV8Header) {
      ArrayPrototypePush(
        this.#rawBuffer,
        TypedArrayPrototypeSubarray(v8Header, 0, 1),
      );
      this.#rawBufferSize++;
      this.#pendingPartialV8Header = false;
    }

    while (this.#rawBuffer.length > 0) {
      const prevBufferLength = this.#rawBuffer.length;
      const prevBufferSize = this.#rawBufferSize;
      this.#processRawBuffer();

      if (
        this.#rawBuffer.length === prevBufferLength &&
        this.#rawBufferSize === prevBufferSize
      ) {
        const bufferHead = this.#rawBuffer[0];
        this.addToReport({
          __proto__: null,
          type: "test:stdout",
          data: {
            __proto__: null,
            file: this.name,
            message: StringFromCharCode(bufferHead[0]),
          },
        });

        if (TypedArrayPrototypeGetLength(bufferHead) === 1) {
          ArrayPrototypeShift(this.#rawBuffer);
        } else {
          this.#rawBuffer[0] = TypedArrayPrototypeSubarray(bufferHead, 1);
        }
        this.#rawBufferSize--;
      }
    }
  }

  #processRawBuffer() {
    const Buffer = core.loadExtScript(
      "ext:deno_node/internal/buffer.mjs",
    ).Buffer;
    const { DefaultDeserializer } = globalThis.process.getBuiltinModule(
      "node:v8",
    );
    const v8Header = getV8Header();
    const kV8HeaderLength = TypedArrayPrototypeGetLength(v8Header);
    const kSerializedSizeHeader = 4 + kV8HeaderLength;

    while (this.#rawBuffer.length > 0) {
      const bufferHead = this.#rawBuffer[0];
      // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.prototype.indexOf
      const headerIndex = bufferHead.indexOf(v8Header);

      if (headerIndex !== 0) {
        const nonSerialized = headerIndex === -1
          ? bufferHead
          : TypedArrayPrototypeSubarray(bufferHead, 0, headerIndex);
        this.addToReport({
          __proto__: null,
          type: "test:stdout",
          data: {
            __proto__: null,
            file: this.name,
            // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.prototype.toString
            message: Buffer.from(nonSerialized).toString("utf-8"),
          },
        });
        this.#rawBufferSize -= TypedArrayPrototypeGetLength(nonSerialized);
        if (headerIndex === -1) {
          ArrayPrototypeShift(this.#rawBuffer);
        } else {
          this.#rawBuffer[0] = TypedArrayPrototypeSubarray(
            bufferHead,
            headerIndex,
          );
        }
        continue;
      }

      if (TypedArrayPrototypeGetLength(bufferHead) < kSerializedSizeHeader) {
        break;
      }

      const fullMessageSize = ((
        (bufferHead[kV8HeaderLength] << 24) |
        (bufferHead[kV8HeaderLength + 1] << 16) |
        (bufferHead[kV8HeaderLength + 2] << 8) |
        bufferHead[kV8HeaderLength + 3]
      ) >>> 0) + kSerializedSizeHeader;
      if (this.#rawBufferSize < fullMessageSize) {
        break;
      }

      const concatenatedBuffer = this.#rawBuffer.length === 1
        ? bufferHead
        // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.concat
        : Buffer.concat(this.#rawBuffer, this.#rawBufferSize);

      if (
        fullMessageSize - kSerializedSizeHeader < kV8HeaderLength ||
        // deno-lint-ignore deno-internal/prefer-primordials -- Buffer.prototype.indexOf
        concatenatedBuffer.indexOf(v8Header, kSerializedSizeHeader) !==
          kSerializedSizeHeader
      ) {
        this.addToReport({
          __proto__: null,
          type: "test:stdout",
          data: {
            __proto__: null,
            file: this.name,
            message: StringFromCharCode(bufferHead[0]),
          },
        });
        if (TypedArrayPrototypeGetLength(bufferHead) === 1) {
          ArrayPrototypeShift(this.#rawBuffer);
        } else {
          this.#rawBuffer[0] = TypedArrayPrototypeSubarray(bufferHead, 1);
        }
        this.#rawBufferSize--;
        continue;
      }

      const deserializer = new DefaultDeserializer(
        TypedArrayPrototypeSubarray(
          concatenatedBuffer,
          kSerializedSizeHeader,
          fullMessageSize,
        ),
      );
      deserializer.readHeader();
      const item = deserializer.readValue();

      const remaining = TypedArrayPrototypeSubarray(
        concatenatedBuffer,
        fullMessageSize,
      );
      this.#rawBufferSize = TypedArrayPrototypeGetLength(remaining);
      this.#rawBuffer = this.#rawBufferSize !== 0 ? [remaining] : [];

      this.addToReport(item);
    }
  }
}

function run(options) {
  return core.loadExtScript("ext:deno_node/testing.ts").run(options);
}

const defaultExport = {
  __proto__: null,
  FileTest,
  run,
};

return {
  FileTest,
  run,
  default: defaultExport,
};
})();
