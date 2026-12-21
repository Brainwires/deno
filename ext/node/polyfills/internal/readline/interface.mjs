// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and other Node contributors.
//
// Permission is hereby granted, free of charge, to any person obtaining a
// copy of this software and associated documentation files (the
// "Software"), to deal in the Software without restriction, including
// without limitation the rights to use, copy, modify, merge, publish,
// distribute, sublicense, and/or sell copies of the Software, and to permit
// persons to whom the Software is furnished to do so, subject to the
// following conditions:
//
// The above copyright notice and this permission notice shall be included
// in all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
// OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
// MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
// NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
// DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
// OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
// USE OR OTHER DEALINGS IN THE SOFTWARE.

// deno-lint-ignore-file no-inner-declarations no-this-alias

(function () {
const { core, primordials } = __bootstrap;
const { op_get_env_no_permission_check } = core.ops;

const {
  ERR_INVALID_ARG_VALUE,
  ERR_USE_AFTER_CLOSE,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const {
  //   inspect,
  getStringWidth,
  stripVTControlCharacters,
} = core.loadExtScript("ext:deno_node/internal/util/inspect.mjs");
const { EventEmitter, kFirstEventParam } = core.loadExtScript(
  "ext:deno_node/_events.mjs",
);
const { emitKeypressEvents } = core.loadExtScript(
  "ext:deno_node/internal/readline/emitKeypressEvents.mjs",
);
const {
  charLengthAt,
  charLengthLeft,
  commonPrefix,
  kSubstringSearch,
  reverseString,
} = core.loadExtScript("ext:deno_node/internal/readline/utils.mjs");
const {
  clearScreenDown,
  cursorTo,
  moveCursor,
} = core.loadExtScript("ext:deno_node/internal/readline/callbacks.mjs");
const lazyProcess = core.createLazyLoader("node:process");
const lazyFs = core.createLazyLoader("node:fs");
const lazyOs = core.createLazyLoader("node:os");
const lazyPath = core.createLazyLoader("node:path");
const lazyTimers = core.createLazyLoader("node:timers");

const { StringDecoder } = core.loadExtScript(
  "ext:deno_node/string_decoder.ts",
);
const {
  kAddHistory,
  kAddNewLineOnTTY,
  kBeforeEdit,
  kDecoder,
  kDeleteLeft,
  kDeleteLineLeft,
  kDeleteLineRight,
  kDeleteRight,
  kDeleteWordLeft,
  kDeleteWordRight,
  kGetDisplayPos,
  kHistoryNext,
  kHistoryPrev,
  kInsertString,
  kIsMultiline,
  kLastCommandErrored,
  kLine,
  kLineBuffer,
  kMoveCursor,
  kMoveDownOrHistoryNext,
  kMoveUpOrHistoryPrev,
  kMultilineMove,
  kMultilinePrompt,
  kNormalWrite,
  kOldPrompt,
  kOnLine,
  kPreviousCursor,
  kPreviousCursorCols,
  kPreviousKey,
  kPreviousLine,
  kPreviousPrevRows,
  kPrompt,
  kQuestionCallback,
  kRefreshLine,
  kRestorePreviousState,
  kSavePreviousState,
  kSawKeyPress,
  kSawReturnAt,
  kSetLine,
  kSetRawMode,
  kTabComplete,
  kTabCompleter,
  kTtyWrite,
  kWordLeft,
  kWordRight,
  kWriteToOutput,
} = core.loadExtScript("ext:deno_node/internal/readline/symbols.mjs");
const {
  validateAbortSignal,
  validateArray,
  validateNumber,
  validateString,
  validateUint32,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");

const {
  ArrayFrom,
  ArrayPrototypeFilter,
  ArrayPrototypeIndexOf,
  ArrayPrototypeJoin,
  ArrayPrototypeMap,
  ArrayPrototypePop,
  ArrayPrototypePush,
  ArrayPrototypePushApply,
  ArrayPrototypeReverse,
  ArrayPrototypeShift,
  ArrayPrototypeSplice,
  ArrayPrototypeUnshift,
  Boolean,
  DateNow,
  FunctionPrototypeBind,
  FunctionPrototypeCall,
  MathCeil,
  MathFloor,
  MathMax,
  MathMaxApply,
  NumberIsFinite,
  ObjectDefineProperties,
  ObjectSetPrototypeOf,
  RegExpPrototypeExec,
  RegExpPrototypeSymbolSplit,
  SafeRegExp,
  SafeStringIterator,
  StringPrototypeCodePointAt,
  StringPrototypeEndsWith,
  StringPrototypeIncludes,
  StringPrototypeMatch,
  StringPrototypeRepeat,
  StringPrototypeReplace,
  StringPrototypeReplaceAll,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  StringPrototypeTrim,
  Symbol,
  SymbolAsyncIterator,
} = primordials;

const kDebounceHistoryMS = 15;
const kHistorySize = 30;
const kMincrlfDelay = 100;
const kHistorySplitRegex = new SafeRegExp(/\r?\n+/);

// ReplHistory private symbols
const kTimer = Symbol("_kTimer");
const kWriting = Symbol("_kWriting");
const kPending = Symbol("_kPending");
const kRemoveHistoryDuplicates = Symbol("_kRemoveHistoryDuplicates");
const kHistoryHandle = Symbol("_kHistoryHandle");
const kHistoryPath = Symbol("_kHistoryPath");
const kContext = Symbol("_kContext");
const kIsFlushing = Symbol("_kIsFlushing");
const kHistory = Symbol("_kHistory");
const kSize = Symbol("_kSize");
const kIndex = Symbol("_kIndex");
const kNormalizeLineEndings = Symbol("_kNormalizeLineEndings");
const kWriteHistoryOutput = Symbol("_kWriteHistoryOutput");
const kHistOnLine = Symbol("_kHistOnLine");
const kHistOnExit = Symbol("_kHistOnExit");
const kInitializeHistory = Symbol("_kInitializeHistory");
const kHandleHistoryInitError = Symbol("_kHandleHistoryInitError");
const kValidateOptions = Symbol("_kValidateOptions");
const kResolveHistoryPath = Symbol("_kResolveHistoryPath");
const kReplHistoryMessage = Symbol("_kReplHistoryMessage");
const kFlushHistory = Symbol("_kFlushHistory");
const kGetHistoryPath = Symbol("_kGetHistoryPath");
const kCloseHandle = Symbol("_kCloseHandle");

class ReplHistory {
  constructor(context, options) {
    options = options || { __proto__: null };
    this[kValidateOptions](options);

    this[kHistoryPath] = ReplHistory[kGetHistoryPath](options);
    this[kContext] = context;
    this[kTimer] = null;
    this[kWriting] = false;
    this[kPending] = false;
    this[kRemoveHistoryDuplicates] = options.removeHistoryDuplicates ??
      context.removeHistoryDuplicates ?? false;
    this[kHistoryHandle] = null;
    this[kIsFlushing] = false;
    this[kSize] = options.size ?? context.historySize ?? kHistorySize;
    this[kHistory] = options.history ?? [];
    this[kIndex] = -1;
    this._boundOnLine = null;
  }

  initialize(onReadyCallback) {
    // Empty string disables persistent history
    if (this[kHistoryPath] === "") {
      this.historyPrev = this[kContext]._historyPrev;
      this[kContext]._historyPrev = FunctionPrototypeBind(
        this[kReplHistoryMessage],
        this,
      );
      return onReadyCallback(null, this[kContext]);
    }

    const resolvedPath = this[kResolveHistoryPath]();
    if (!resolvedPath) {
      ReplHistory[kWriteHistoryOutput](
        this[kContext],
        "\nError: Could not get the home directory.\n" +
          "REPL session history will not be persisted.\n",
      );
      this.historyPrev = this[kContext]._historyPrev;
      this[kContext]._historyPrev = FunctionPrototypeBind(
        this[kReplHistoryMessage],
        this,
      );
      return onReadyCallback(null, this[kContext]);
    }

    this[kContext].pause();
    this[kInitializeHistory](onReadyCallback);
  }

  addHistory(isMultiline, lastCommandErrored) {
    const line = this[kContext].line;

    if (line.length === 0) return "";
    if (this[kSize] === 0) return line;
    if (StringPrototypeTrim(line).length === 0) return line;

    // Avoid saving intermediate lines while building a multiline command.
    if (isMultiline && this[kIndex] === -1) {
      ArrayPrototypeShift(this[kHistory]);
    } else if (lastCommandErrored) {
      // Remove the previous broken command when editing history to fix it.
      ArrayPrototypeShift(this[kHistory]);
    }

    const normalizedLine = ReplHistory[kNormalizeLineEndings](line, "\n", "\r");

    if (this[kHistory].length === 0 || this[kHistory][0] !== normalizedLine) {
      if (this[kRemoveHistoryDuplicates]) {
        const dupIndex = ArrayPrototypeIndexOf(this[kHistory], normalizedLine);
        if (dupIndex !== -1) ArrayPrototypeSplice(this[kHistory], dupIndex, 1);
      }

      ArrayPrototypeUnshift(this[kHistory], normalizedLine);

      if (this[kHistory].length > this[kSize]) {
        ArrayPrototypePop(this[kHistory]);
      }
    }

    this[kIndex] = -1;

    const finalLine = isMultiline
      ? reverseString(this[kHistory][0])
      : this[kHistory][0];

    this[kContext].emit("history", this[kHistory]);

    return finalLine;
  }

  canNavigateToNext() {
    return this[kIndex] > -1 && this[kHistory].length > 0;
  }

  navigateToNext(substringSearch) {
    if (!this.canNavigateToNext()) {
      return null;
    }
    const search = substringSearch || "";
    let index = this[kIndex] - 1;

    while (
      index >= 0 &&
      (!StringPrototypeStartsWith(this[kHistory][index], search) ||
        this[kContext].line === this[kHistory][index])
    ) {
      index--;
    }

    this[kIndex] = index;

    if (index === -1) {
      return search;
    }

    return ReplHistory[kNormalizeLineEndings](
      this[kHistory][index],
      "\r",
      "\n",
    );
  }

  canNavigateToPrevious() {
    return this[kHistory].length !== this[kIndex] && this[kHistory].length > 0;
  }

  navigateToPrevious(substringSearch = "") {
    if (!this.canNavigateToPrevious()) {
      return null;
    }
    const search = substringSearch || "";
    let index = this[kIndex] + 1;

    while (
      index < this[kHistory].length &&
      (!StringPrototypeStartsWith(this[kHistory][index], search) ||
        this[kContext].line === this[kHistory][index])
    ) {
      index++;
    }

    this[kIndex] = index;

    if (index === this[kHistory].length) {
      return search;
    }

    return ReplHistory[kNormalizeLineEndings](
      this[kHistory][index],
      "\r",
      "\n",
    );
  }

  get size() {
    return this[kSize];
  }
  get isFlushing() {
    return this[kIsFlushing];
  }
  get history() {
    return this[kHistory];
  }
  set history(value) {
    this[kHistory] = value;
  }
  get index() {
    return this[kIndex];
  }
  set index(value) {
    this[kIndex] = value;
  }

  static [kGetHistoryPath](options) {
    let historyPath = options.filePath;
    if (typeof historyPath === "string") {
      historyPath = StringPrototypeTrim(historyPath);
    }
    return historyPath;
  }

  static [kNormalizeLineEndings](line, from, to) {
    return reverseString(line, from, to);
  }

  static [kWriteHistoryOutput](context, message) {
    if (typeof context._writeToOutput === "function") {
      context._writeToOutput(message);
      if (typeof context._refreshLine === "function") {
        context._refreshLine();
      }
    }
  }

  [kResolveHistoryPath]() {
    if (!this[kHistoryPath]) {
      try {
        const pathMod = lazyPath().default;
        const osMod = lazyOs().default;
        const joinPath = pathMod.join;
        this[kHistoryPath] = joinPath(osMod.homedir(), ".node_repl_history");
        return this[kHistoryPath];
      } catch {
        return null;
      }
    }
    return this[kHistoryPath];
  }

  [kValidateOptions](options) {
    if (typeof options.history !== "undefined") {
      validateArray(options.history, "history");
    }
    if (typeof options.size !== "undefined") {
      validateNumber(options.size, "size", 0);
    }
  }

  async [kInitializeHistory](onReadyCallback) {
    const fs = lazyFs().default;
    try {
      const hnd = await fs.promises.open(this[kHistoryPath], "a+", 0o0600);
      await hnd.close();

      let data;
      try {
        data = await fs.promises.readFile(this[kHistoryPath], "utf8");
      } catch (err) {
        return this[kHandleHistoryInitError](err, onReadyCallback);
      }

      const loadedHistory = data
        ? RegExpPrototypeSymbolSplit(kHistorySplitRegex, data, this[kSize])
        : [];

      if (this[kHistory].length > 0) {
        ArrayPrototypePushApply(this[kHistory], loadedHistory);
        if (this[kHistory].length > this[kSize]) {
          ArrayPrototypeSplice(this[kHistory], this[kSize]);
        }
      } else {
        this[kHistory] = loadedHistory;
      }

      validateArray(this[kHistory], "history");

      const handle = await fs.promises.open(this[kHistoryPath], "r+");
      this[kHistoryHandle] = handle;

      const stat = await handle.stat();
      if (stat.isFile()) {
        await handle.truncate(0);
      }

      this._boundOnLine = FunctionPrototypeBind(this[kHistOnLine], this);
      this[kContext].on("line", this._boundOnLine);
      this[kContext].once(
        "exit",
        FunctionPrototypeBind(this[kHistOnExit], this),
      );

      this[kContext].once("flushHistory", () => {
        if (!this[kContext].closed) {
          this[kContext].resume();
          onReadyCallback(null, this[kContext]);
        }
      });

      await this[kFlushHistory]();
    } catch (err) {
      await this[kCloseHandle]();
      return this[kHandleHistoryInitError](err, onReadyCallback);
    }
  }

  [kHandleHistoryInitError](_err, onReadyCallback) {
    ReplHistory[kWriteHistoryOutput](
      this[kContext],
      "\nError: Could not open history file.\n" +
        "REPL session history will not be persisted.\n",
    );
    this.historyPrev = this[kContext]._historyPrev;
    this[kContext]._historyPrev = FunctionPrototypeBind(
      this[kReplHistoryMessage],
      this,
    );
    this[kContext].resume();
    return onReadyCallback(null, this[kContext]);
  }

  [kHistOnLine]() {
    this[kIsFlushing] = true;
    const timers = lazyTimers();
    if (this[kTimer]) {
      timers.clearTimeout(this[kTimer]);
    }
    this[kTimer] = timers.setTimeout(
      () => this[kFlushHistory](),
      kDebounceHistoryMS,
    );
  }

  async [kFlushHistory]() {
    this[kTimer] = null;
    if (this[kWriting]) {
      this[kPending] = true;
      return;
    }

    this[kWriting] = true;
    const historyData = ArrayPrototypeJoin(this[kHistory], "\n");

    try {
      await this[kHistoryHandle].write(historyData, 0, "utf8");
      this[kWriting] = false;

      if (this[kPending]) {
        this[kPending] = false;
        this[kHistOnLine]();
      } else {
        this[kIsFlushing] = Boolean(this[kTimer]);
        if (!this[kIsFlushing]) {
          this[kContext].emit("flushHistory");
        }
      }
    } catch {
      this[kWriting] = false;
    }
  }

  async [kHistOnExit]() {
    if (this[kIsFlushing]) {
      this[kContext].once(
        "flushHistory",
        FunctionPrototypeBind(this[kHistOnExit], this),
      );
      return;
    }
    if (this._boundOnLine) {
      this[kContext].off("line", this._boundOnLine);
    }
    await this[kCloseHandle]();
  }

  async [kCloseHandle]() {
    if (this[kHistoryHandle] !== null) {
      const handle = this[kHistoryHandle];
      this[kHistoryHandle] = null;
      try {
        await handle.close();
      } catch {
        // ignore close errors
      }
    }
  }

  get hasOpenHandle() {
    return this[kHistoryHandle] !== null;
  }

  closeHandle() {
    return this[kCloseHandle]();
  }

  [kReplHistoryMessage]() {
    if (this[kHistory].length === 0) {
      ReplHistory[kWriteHistoryOutput](
        this[kContext],
        "\nPersistent history support disabled. " +
          "Set the NODE_REPL_HISTORY environment\nvariable to " +
          "a valid, user-writable path to enable.\n",
      );
    }
    this[kContext]._historyPrev = this.historyPrev;
    return this[kContext]._historyPrev();
  }
}

const kHistoryAccessorDescriptors = {
  __proto__: null,
  history: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return this.historyManager.history;
    },
    set(newHistory) {
      return (this.historyManager.history = newHistory);
    },
  },
  historyIndex: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return this.historyManager.index;
    },
    set(historyIndex) {
      return (this.historyManager.index = historyIndex);
    },
  },
  historySize: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return this.historyManager.size;
    },
  },
  isFlushing: {
    __proto__: null,
    configurable: true,
    enumerable: true,
    get() {
      return this.historyManager.isFlushing;
    },
  },
};

/**
 * The end of a line is signaled by either one of the following:
 *  - \r\n
 *  - \n
 *  - \r followed by something other than \n
 *  - \u2028 (Unicode 'LINE SEPARATOR')
 *  - \u2029 (Unicode 'PARAGRAPH SEPARATOR')
 */
const lineEnding = new SafeRegExp(/\r?\n|\r(?!\n)|\u2028|\u2029/g);

const kLeadingNewline = new SafeRegExp(/^\n/);
const kWordLeftRegex = new SafeRegExp(/^\s*(?:[^\w\s]+|\w+)?/);
const kWordRightRegex = new SafeRegExp(/^(?:\s+|[^\w\s]+|\w+)\s*/);
const kDeleteWordRightRegex = new SafeRegExp(/^(?:\s+|\W+|\w+)\s*/);

const kLineObjectStream = Symbol("line object stream");
const kQuestionCancel = Symbol("kQuestionCancel");
const kQuestion = Symbol("kQuestion");
const kKillRing = Symbol("kKillRing");
const kKillRingCursor = Symbol("kKillRingCursor");
const kYank = Symbol("kYank");
const kYankPop = Symbol("kYankPop");
const kUndoStack = Symbol("kUndoStack");
const kRedoStack = Symbol("kRedoStack");
const kUndo = Symbol("kUndo");
const kRedo = Symbol("kRedo");
const kPushToUndoStack = Symbol("kPushToUndoStack");

// GNU readline library - keyseq-timeout is 500ms (default)
const ESCAPE_CODE_TIMEOUT = 500;

function InterfaceConstructor(input, output, completer, terminal) {
  this[kSawReturnAt] = 0;
  // TODO(BridgeAR): Document this property. The name is not ideal, so we
  // might want to expose an alias and document that instead.
  this.isCompletionEnabled = true;
  this[kSawKeyPress] = false;
  this[kPreviousKey] = null;
  this.escapeCodeTimeout = ESCAPE_CODE_TIMEOUT;
  this.tabSize = 8;
  FunctionPrototypeCall(EventEmitter, this);

  let crlfDelay;
  let prompt = "> ";
  let signal;
  let historyOptions;
  let removeHistoryDuplicates = false;

  if (input?.input) {
    // An options object was given
    output = input.output;
    completer = input.completer;
    terminal = input.terminal;
    const history = input.history;
    const historySize = input.historySize;
    signal = input.signal;
    if (input.tabSize !== undefined) {
      validateUint32(input.tabSize, "tabSize", true);
      this.tabSize = input.tabSize;
    }
    removeHistoryDuplicates = input.removeHistoryDuplicates;
    if (input.prompt !== undefined) {
      prompt = input.prompt;
    }
    if (input.escapeCodeTimeout !== undefined) {
      if (NumberIsFinite(input.escapeCodeTimeout)) {
        this.escapeCodeTimeout = input.escapeCodeTimeout;
      } else {
        throw new ERR_INVALID_ARG_VALUE(
          "input.escapeCodeTimeout",
          this.escapeCodeTimeout,
        );
      }
    }

    if (signal) {
      validateAbortSignal(signal, "options.signal");
    }

    crlfDelay = input.crlfDelay;
    input = input.input;

    historyOptions = {
      __proto__: null,
      size: historySize,
      history,
      removeHistoryDuplicates,
    };
  }

  this.removeHistoryDuplicates = !!removeHistoryDuplicates;
  this.setupHistoryManager(historyOptions ?? { __proto__: null });

  if (completer !== undefined && typeof completer !== "function") {
    throw new ERR_INVALID_ARG_VALUE("completer", completer);
  }

  // Backwards compat; check the isTTY prop of the output stream
  //  when `terminal` was not specified
  if (terminal === undefined && !(output === null || output === undefined)) {
    terminal = !!output.isTTY;
  }

  const self = this;

  this.line = "";
  this[kIsMultiline] = false;
  this[kLastCommandErrored] = false;
  this[kPreviousCursorCols] = -1;
  this[kSubstringSearch] = null;
  this.output = output;
  this.input = input;
  this.crlfDelay = crlfDelay
    ? MathMax(kMincrlfDelay, crlfDelay)
    : kMincrlfDelay;
  this.completer = completer;
  this[kKillRing] = [];
  this[kKillRingCursor] = 0;
  this[kUndoStack] = [];
  this[kRedoStack] = [];

  this.setPrompt(prompt);

  this.terminal = !!terminal;

  function onerror(err) {
    self.emit("error", err);
  }

  function ondata(data) {
    self[kNormalWrite](data);
  }

  function onend() {
    if (
      typeof self[kLineBuffer] === "string" &&
      self[kLineBuffer].length > 0
    ) {
      self.emit("line", self[kLineBuffer]);
    }
    self.close();
  }

  function ontermend() {
    if (typeof self.line === "string" && self.line.length > 0) {
      self.emit("line", self.line);
    }
    self.close();
  }

  function onkeypress(s, key) {
    self[kTtyWrite](s, key);
    if (key && key.sequence) {
      // If the key.sequence is half of a surrogate pair
      // (>= 0xd800 and <= 0xdfff), refresh the line so
      // the character is displayed appropriately.
      const ch = StringPrototypeCodePointAt(key.sequence, 0);
      if (ch >= 0xd800 && ch <= 0xdfff) self[kRefreshLine]();
    }
  }

  function onresize() {
    self[kRefreshLine]();
  }

  this[kLineObjectStream] = undefined;

  input.on("error", onerror);

  if (!this.terminal) {
    function onSelfCloseWithoutTerminal() {
      input.removeListener("data", ondata);
      input.removeListener("error", onerror);
      input.removeListener("end", onend);
    }

    input.on("data", ondata);
    input.on("end", onend);
    self.once("close", onSelfCloseWithoutTerminal);
    this[kDecoder] = new StringDecoder("utf8");
  } else {
    function onSelfCloseWithTerminal() {
      input.removeListener("keypress", onkeypress);
      input.removeListener("error", onerror);
      input.removeListener("end", ontermend);
      if (output !== null && output !== undefined) {
        output.removeListener("resize", onresize);
      }
    }

    emitKeypressEvents(input, this);

    // `input` usually refers to stdin
    input.on("keypress", onkeypress);
    input.on("end", ontermend);

    this[kSetRawMode](true);
    this.terminal = true;

    // Cursor position on the line.
    this.cursor = 0;

    if (output !== null && output !== undefined) {
      output.on("resize", onresize);
    }

    self.once("close", onSelfCloseWithTerminal);
  }

  if (signal) {
    const process = lazyProcess().default;
    const onAborted = () => self.close();
    if (signal.aborted) {
      process.nextTick(onAborted);
    } else {
      signal.addEventListener("abort", onAborted, { once: true });
      self.once(
        "close",
        () => signal.removeEventListener("abort", onAborted),
      );
    }
  }

  // Current line
  this[kSetLine]("");

  input.resume();
}

ObjectSetPrototypeOf(InterfaceConstructor.prototype, EventEmitter.prototype);
ObjectSetPrototypeOf(InterfaceConstructor, EventEmitter);

class Interface extends InterfaceConstructor {
  // eslint-disable-next-line no-useless-constructor
  constructor(input, output, completer, terminal) {
    super(input, output, completer, terminal);
  }
  get columns() {
    if (this.output && this.output.columns) return this.output.columns;
    return Infinity;
  }

  /**
   * Sets the prompt written to the output.
   * @param {string} prompt
   * @returns {void}
   */
  setPrompt(prompt) {
    this[kPrompt] = prompt;
  }

  /**
   * Returns the current prompt used by `rl.prompt()`.
   * @returns {string}
   */
  getPrompt() {
    return this[kPrompt];
  }

  setupHistoryManager(options) {
    this.historyManager = new ReplHistory(this, options);

    if (options && options.onHistoryFileLoaded) {
      this.historyManager.initialize(options.onHistoryFileLoaded);
    }

    ObjectDefineProperties(this, kHistoryAccessorDescriptors);
  }

  [kSetLine](line = "") {
    this.line = line;
    this[kIsMultiline] = StringPrototypeIncludes(line, "\n");
  }

  [kBeforeEdit]() {
    this[kPushToUndoStack]();
  }

  [kSetRawMode](mode) {
    const wasInRawMode = this.input.isRaw;

    if (typeof this.input.setRawMode === "function") {
      this.input.setRawMode(mode);
    }

    return wasInRawMode;
  }

  /**
   * Writes the configured `prompt` to a new line in `output`.
   * @param {boolean} [preserveCursor]
   * @returns {void}
   */
  prompt(preserveCursor) {
    if (this.paused) this.resume();
    if (this.terminal && op_get_env_no_permission_check("TERM") !== "dumb") {
      if (!preserveCursor) this.cursor = 0;
      this[kRefreshLine]();
    } else {
      this[kWriteToOutput](this[kPrompt]);
    }
  }

  [kQuestion](query, cb) {
    if (this.closed) {
      throw new ERR_USE_AFTER_CLOSE("readline");
    }
    if (this[kQuestionCallback]) {
      this.prompt();
    } else {
      this[kOldPrompt] = this[kPrompt];
      this.setPrompt(query);
      this[kQuestionCallback] = cb;
      this.prompt();
    }
  }

  [kOnLine](line) {
    if (this[kQuestionCallback]) {
      const cb = this[kQuestionCallback];
      this[kQuestionCallback] = null;
      this.setPrompt(this[kOldPrompt]);
      cb(line);
    } else {
      this.emit("line", line);
    }
  }

  [kQuestionCancel]() {
    if (this[kQuestionCallback]) {
      this[kQuestionCallback] = null;
      this.setPrompt(this[kOldPrompt]);
      this.clearLine();
    }
  }

  [kWriteToOutput](stringToWrite) {
    validateString(stringToWrite, "stringToWrite");

    if (this.output !== null && this.output !== undefined) {
      this.output.write(stringToWrite);
    }
  }

  [kAddHistory]() {
    return this.historyManager.addHistory(
      this[kIsMultiline],
      this[kLastCommandErrored],
    );
  }

  [kRefreshLine]() {
    // line length
    const line = this[kPrompt] + this.line;
    const dispPos = this[kGetDisplayPos](line);
    const lineCols = dispPos.cols;
    const lineRows = dispPos.rows;

    // cursor position
    const cursorPos = this.getCursorPos();

    // First move to the bottom of the current line, based on cursor pos
    const prevRows = this.prevRows || 0;
    if (prevRows > 0) {
      moveCursor(this.output, 0, -prevRows);
    }

    // Cursor to left edge.
    cursorTo(this.output, 0);
    // erase data
    clearScreenDown(this.output);

    if (this[kIsMultiline]) {
      const lines = StringPrototypeSplit(this.line, "\n");
      this[kWriteToOutput](this[kPrompt] + lines[0]);
      const kMultilinePromptStr = "| ";

      for (let i = 1; i < lines.length; i++) {
        this[kWriteToOutput](`\n${kMultilinePromptStr}${lines[i]}`);
      }
    } else {
      // Write the prompt and the current buffer content.
      this[kWriteToOutput](line);
    }

    // Force terminal to allocate a new line
    if (lineCols === 0) {
      this[kWriteToOutput](" ");
    }

    // Move cursor to original position.
    cursorTo(this.output, cursorPos.cols);

    const diff = lineRows - cursorPos.rows;
    if (diff > 0) {
      moveCursor(this.output, 0, -diff);
    }

    this.prevRows = cursorPos.rows;
  }

  /**
   * Closes the `readline.Interface` instance.
   * @returns {void}
   */
  close() {
    if (this.closed) return;
    this.pause();
    if (this.terminal) {
      this[kSetRawMode](false);
    }
    this.closed = true;
    this.emit("close");
  }

  /**
   * Pauses the `input` stream.
   * @returns {void | Interface}
   */
  pause() {
    if (this.closed) {
      throw new ERR_USE_AFTER_CLOSE("readline");
    }
    if (this.paused) return;
    this.input.pause();
    this.paused = true;
    this.emit("pause");
    return this;
  }

  /**
   * Resumes the `input` stream if paused.
   * @returns {void | Interface}
   */
  resume() {
    if (this.closed) {
      throw new ERR_USE_AFTER_CLOSE("readline");
    }
    if (!this.paused) return;
    this.input.resume();
    this.paused = false;
    this.emit("resume");
    return this;
  }

  /**
   * Writes either `data` or a `key` sequence identified by
   * `key` to the `output`.
   * @param {string} d
   * @param {{
   *   ctrl?: boolean;
   *   meta?: boolean;
   *   shift?: boolean;
   *   name?: string;
   *   }} [key]
   * @returns {void}
   */
  write(d, key) {
    if (this.closed) {
      throw new ERR_USE_AFTER_CLOSE("readline");
    }
    if (this.paused) this.resume();
    if (this.terminal) {
      this[kTtyWrite](d, key);
    } else {
      this[kNormalWrite](d);
    }
  }

  [kNormalWrite](b) {
    if (b === undefined) {
      return;
    }
    let string = this[kDecoder].write(b);
    if (
      this[kSawReturnAt] &&
      DateNow() - this[kSawReturnAt] <= this.crlfDelay
    ) {
      string = StringPrototypeReplace(string, kLeadingNewline, "");
      this[kSawReturnAt] = 0;
    }

    // Run test() on the new string chunk, not on the entire line buffer.
    let newPartContainsEnding = RegExpPrototypeExec(lineEnding, string);
    if (newPartContainsEnding !== null) {
      if (this[kLineBuffer]) {
        string = this[kLineBuffer] + string;
        this[kLineBuffer] = null;
        lineEnding.lastIndex = 0; // Start the search from the beginning of the string.
        newPartContainsEnding = RegExpPrototypeExec(lineEnding, string);
      }
      this[kSawReturnAt] = StringPrototypeEndsWith(string, "\r")
        ? DateNow()
        : 0;

      const indexes = [0, newPartContainsEnding.index, lineEnding.lastIndex];
      let nextMatch;
      while ((nextMatch = RegExpPrototypeExec(lineEnding, string)) !== null) {
        ArrayPrototypePush(indexes, nextMatch.index, lineEnding.lastIndex);
      }
      const lastIndex = indexes.length - 1;
      // Either '' or (conceivably) the unfinished portion of the next line
      this[kLineBuffer] = StringPrototypeSlice(string, indexes[lastIndex]);
      for (let i = 1; i < lastIndex; i += 2) {
        this[kOnLine](
          StringPrototypeSlice(string, indexes[i - 1], indexes[i]),
        );
      }
    } else if (string) {
      // No newlines this time, save what we have for next time
      if (this[kLineBuffer]) {
        this[kLineBuffer] += string;
      } else {
        this[kLineBuffer] = string;
      }
    }
  }

  [kInsertString](c) {
    if (!this.isCompletionEnabled) {
      if (this.cursor < this.line.length) {
        const beg = StringPrototypeSlice(this.line, 0, this.cursor);
        const end = StringPrototypeSlice(
          this.line,
          this.cursor,
          this.line.length,
        );
        this.line = beg + c + end;
      } else {
        this.line += c;
      }
      this.cursor += c.length;
      this[kWriteToOutput](c);
      return;
    }
    if (this.cursor < this.line.length) {
      const beg = StringPrototypeSlice(this.line, 0, this.cursor);
      const end = StringPrototypeSlice(
        this.line,
        this.cursor,
        this.line.length,
      );
      this[kSetLine](beg + c + end);
      this.cursor += c.length;
      this[kRefreshLine]();
    } else {
      const oldPos = this.getCursorPos();
      this.line += c;
      this.cursor += c.length;
      const newPos = this.getCursorPos();

      if (oldPos.rows < newPos.rows) {
        this[kRefreshLine]();
      } else {
        this[kWriteToOutput](c);
      }
    }
  }

  async [kTabComplete](lastKeypressWasTab) {
    this.pause();
    const string = StringPrototypeSlice(this.line, 0, this.cursor);
    let value;
    try {
      value = await this.completer(string);
    } catch (err) {
      // TODO(bartlomieju): inspect is not ported yet
      // this[kWriteToOutput](`Tab completion error: ${inspect(err)}`);
      this[kWriteToOutput](`Tab completion error: ${err}`);
      return;
    } finally {
      this.resume();
    }
    this[kTabCompleter](lastKeypressWasTab, value);
  }

  [kTabCompleter](lastKeypressWasTab, { 0: completions, 1: completeOn }) {
    // Result and the text that was completed.

    if (!completions || completions.length === 0) {
      return;
    }

    // If there is a common prefix to all matches, then apply that portion.
    const prefix = commonPrefix(
      ArrayPrototypeFilter(completions, (e) => e !== ""),
    );
    if (
      StringPrototypeStartsWith(prefix, completeOn) &&
      prefix.length > completeOn.length
    ) {
      this[kInsertString](StringPrototypeSlice(prefix, completeOn.length));
      return;
    } else if (!StringPrototypeStartsWith(completeOn, prefix)) {
      this[kSetLine](
        StringPrototypeSlice(this.line, 0, this.cursor - completeOn.length) +
          prefix +
          StringPrototypeSlice(this.line, this.cursor, this.line.length),
      );
      this.cursor = this.cursor - completeOn.length + prefix.length;
      this._refreshLine();
      return;
    }

    if (!lastKeypressWasTab) {
      return;
    }

    // Apply/show completions.
    const completionsWidth = ArrayPrototypeMap(
      completions,
      (e) => getStringWidth(e),
    );
    const width = MathMaxApply(completionsWidth) + 2; // 2 space padding
    let maxColumns = MathFloor(this.columns / width) || 1;
    if (maxColumns === Infinity) {
      maxColumns = 1;
    }
    let output = "\r\n";
    let lineIndex = 0;
    let whitespace = 0;
    for (let i = 0; i < completions.length; i++) {
      const completion = completions[i];
      if (completion === "" || lineIndex === maxColumns) {
        output += "\r\n";
        lineIndex = 0;
        whitespace = 0;
      } else {
        output += StringPrototypeRepeat(" ", whitespace);
      }
      if (completion !== "") {
        output += completion;
        whitespace = width - completionsWidth[i];
        lineIndex++;
      } else {
        output += "\r\n";
      }
    }
    if (lineIndex !== 0) {
      output += "\r\n\r\n";
    }
    this[kWriteToOutput](output);
    this[kRefreshLine]();
  }

  [kWordLeft]() {
    if (this.cursor > 0) {
      // Reverse the string and match a word near beginning
      // to avoid quadratic time complexity
      const leading = StringPrototypeSlice(this.line, 0, this.cursor);
      const reversed = ArrayPrototypeJoin(
        ArrayPrototypeReverse(ArrayFrom(leading)),
        "",
      );
      const match = StringPrototypeMatch(reversed, kWordLeftRegex);
      this[kMoveCursor](-match[0].length);
    }
  }

  [kWordRight]() {
    if (this.cursor < this.line.length) {
      const trailing = StringPrototypeSlice(this.line, this.cursor);
      const match = StringPrototypeMatch(trailing, kWordRightRegex);
      this[kMoveCursor](match[0].length);
    }
  }

  [kDeleteLeft]() {
    if (this.cursor > 0 && this.line.length > 0) {
      this[kPushToUndoStack]();
      // The number of UTF-16 units comprising the character to the left
      const charSize = charLengthLeft(this.line, this.cursor);
      this.line = StringPrototypeSlice(this.line, 0, this.cursor - charSize) +
        StringPrototypeSlice(this.line, this.cursor, this.line.length);

      this.cursor -= charSize;
      this[kRefreshLine]();
    }
  }

  [kDeleteRight]() {
    if (this.cursor < this.line.length) {
      this[kPushToUndoStack]();
      // The number of UTF-16 units comprising the character to the left
      const charSize = charLengthAt(this.line, this.cursor);
      this.line = StringPrototypeSlice(this.line, 0, this.cursor) +
        StringPrototypeSlice(
          this.line,
          this.cursor + charSize,
          this.line.length,
        );
      this[kRefreshLine]();
    }
  }

  [kDeleteWordLeft]() {
    if (this.cursor > 0) {
      this[kPushToUndoStack]();
      // Reverse the string and match a word near beginning
      // to avoid quadratic time complexity
      let leading = StringPrototypeSlice(this.line, 0, this.cursor);
      const reversed = ArrayPrototypeJoin(
        ArrayPrototypeReverse(ArrayFrom(leading)),
        "",
      );
      const match = StringPrototypeMatch(reversed, kWordLeftRegex);
      leading = StringPrototypeSlice(
        leading,
        0,
        leading.length - match[0].length,
      );
      const killed = StringPrototypeSlice(
        this.line,
        leading.length,
        this.cursor,
      );
      this.line = leading +
        StringPrototypeSlice(this.line, this.cursor, this.line.length);
      this.cursor = leading.length;
      ArrayPrototypePush(this[kKillRing], killed);
      this[kKillRingCursor] = this[kKillRing].length - 1;
      this[kRefreshLine]();
    }
  }

  [kDeleteWordRight]() {
    if (this.cursor < this.line.length) {
      this[kPushToUndoStack]();
      const trailing = StringPrototypeSlice(this.line, this.cursor);
      const match = StringPrototypeMatch(trailing, kDeleteWordRightRegex);
      const killed = StringPrototypeSlice(trailing, 0, match[0].length);
      this.line = StringPrototypeSlice(this.line, 0, this.cursor) +
        StringPrototypeSlice(trailing, match[0].length);
      ArrayPrototypePush(this[kKillRing], killed);
      this[kKillRingCursor] = this[kKillRing].length - 1;
      this[kRefreshLine]();
    }
  }

  [kDeleteLineLeft]() {
    this[kPushToUndoStack]();
    const killed = StringPrototypeSlice(this.line, 0, this.cursor);
    this[kSetLine](StringPrototypeSlice(this.line, this.cursor));
    this.cursor = 0;
    ArrayPrototypePush(this[kKillRing], killed);
    this[kKillRingCursor] = this[kKillRing].length - 1;
    this[kRefreshLine]();
  }

  [kDeleteLineRight]() {
    this[kPushToUndoStack]();
    const killed = StringPrototypeSlice(this.line, this.cursor);
    this[kSetLine](StringPrototypeSlice(this.line, 0, this.cursor));
    ArrayPrototypePush(this[kKillRing], killed);
    this[kKillRingCursor] = this[kKillRing].length - 1;
    this[kRefreshLine]();
  }

  [kYank]() {
    if (this[kKillRing].length > 0) {
      this[kKillRingCursor] = this[kKillRing].length - 1;
      const killed = this[kKillRing][this[kKillRingCursor]];
      this[kInsertString](killed);
    }
  }

  [kYankPop]() {
    if (this[kKillRing].length > 1) {
      // Remove previously yanked text
      const prev = this[kKillRing][this[kKillRingCursor]];
      this.line =
        StringPrototypeSlice(this.line, 0, this.cursor - prev.length) +
        StringPrototypeSlice(this.line, this.cursor);
      this.cursor -= prev.length;

      // Cycle to previous entry in kill ring
      this[kKillRingCursor]--;
      if (this[kKillRingCursor] < 0) {
        this[kKillRingCursor] = this[kKillRing].length - 1;
      }
      const killed = this[kKillRing][this[kKillRingCursor]];
      this[kInsertString](killed);
    }
  }

  [kPushToUndoStack]() {
    ArrayPrototypePush(this[kUndoStack], {
      line: this.line,
      cursor: this.cursor,
    });
    this[kRedoStack] = [];
  }

  [kUndo]() {
    if (this[kUndoStack].length > 0) {
      ArrayPrototypePush(this[kRedoStack], {
        line: this.line,
        cursor: this.cursor,
      });
      const state = ArrayPrototypePop(this[kUndoStack]);
      this[kSetLine](state.line);
      this.cursor = state.cursor;
      this[kRefreshLine]();
    }
  }

  [kRedo]() {
    if (this[kRedoStack].length > 0) {
      ArrayPrototypePush(this[kUndoStack], {
        line: this.line,
        cursor: this.cursor,
      });
      const state = ArrayPrototypePop(this[kRedoStack]);
      this[kSetLine](state.line);
      this.cursor = state.cursor;
      this[kRefreshLine]();
    }
  }

  [kSavePreviousState]() {
    this[kPreviousLine] = this.line;
    this[kPreviousCursor] = this.cursor;
    this[kPreviousPrevRows] = this.prevRows;
  }

  [kRestorePreviousState]() {
    this[kSetLine](this[kPreviousLine]);
    this.cursor = this[kPreviousCursor];
    this.prevRows = this[kPreviousPrevRows];
  }

  clearLine() {
    this[kMoveCursor](+Infinity);
    this[kWriteToOutput]("\r\n");
    this[kSetLine]("");
    this.cursor = 0;
    this.prevRows = 0;
  }

  [kLine]() {
    this[kSavePreviousState]();
    const line = this[kAddHistory]();
    this[kUndoStack] = [];
    this[kRedoStack] = [];
    this.clearLine();
    this[kOnLine](line);
  }

  [kAddNewLineOnTTY]() {
    this[kRestorePreviousState]();
    const originalLine = this.line;

    const beforeCursor = StringPrototypeSlice(this.line, 0, this.cursor);
    let afterCursor = StringPrototypeSlice(
      this.line,
      this.cursor,
      this.line.length,
    );

    this[kSetLine](`${beforeCursor}\n${afterCursor}`);
    this.cursor += 1;

    const hasContentAfterCursor = afterCursor.length > 0;
    const cursorIsNotOnFirstLine = this.prevRows > 0;
    let needsRewriteFirstLine = false;

    if (hasContentAfterCursor) {
      const splitBeg = StringPrototypeSplit(beforeCursor, "\n");
      needsRewriteFirstLine = splitBeg.length < 2;

      if (cursorIsNotOnFirstLine) {
        const splitEnd = StringPrototypeSplit(afterCursor, "\n");
        const dy = splitEnd.length + 1;
        const dxEndOfLineAbove = (splitBeg[splitBeg.length - 2] || "").length +
          2;
        moveCursor(this.output, dxEndOfLineAbove, -dy);
        afterCursor = `${splitBeg[splitBeg.length - 1]}\n${afterCursor}`;
      } else {
        const dy = StringPrototypeSplit(originalLine, "\n").length;
        moveCursor(this.output, 0, -dy);
      }

      clearScreenDown(this.output);

      if (cursorIsNotOnFirstLine) {
        this[kWriteToOutput]("\n");
      }
    }

    if (needsRewriteFirstLine) {
      this[kWriteToOutput](
        `${this[kPrompt]}${beforeCursor}\n| `,
      );
    } else {
      this[kWriteToOutput]("| ");
    }

    if (hasContentAfterCursor) {
      const oldCursor = this.getCursorPos();
      const formattedEndContent = StringPrototypeReplaceAll(
        afterCursor,
        "\n",
        "\n| ",
      );
      this[kWriteToOutput](formattedEndContent);
      const newCursor = this[kGetDisplayPos](this.line);
      moveCursor(
        this.output,
        oldCursor.cols - newCursor.cols,
        oldCursor.rows - newCursor.rows,
      );
      this.prevRows = oldCursor.rows;
    } else {
      this.prevRows = StringPrototypeSplit(this.line, "\n").length - 1;
    }
  }

  [kMultilineMove](direction, splitLines, { rows, cols }) {
    const curr = splitLines[rows];
    const down = direction === 1;
    const adj = splitLines[rows + direction];
    const promptLen = 2;
    let amountToMove;
    const clamp = down
      ? curr.length - cols + promptLen + adj.length + 1
      : -cols + 1;
    const shouldClamp = cols > adj.length + 1;

    if (shouldClamp) {
      if (this[kPreviousCursorCols] === -1) {
        this[kPreviousCursorCols] = cols;
      }
      amountToMove = clamp;
    } else {
      if (down) {
        amountToMove = curr.length + 1;
      } else {
        amountToMove = -adj.length - 1;
      }
      if (this[kPreviousCursorCols] !== -1) {
        if (this[kPreviousCursorCols] <= adj.length) {
          amountToMove += this[kPreviousCursorCols] - cols;
          this[kPreviousCursorCols] = -1;
        } else {
          amountToMove = clamp;
        }
      }
    }

    this[kMoveCursor](amountToMove);
  }

  [kMoveDownOrHistoryNext]() {
    const cursorPos = this.getCursorPos();
    const splitLines = StringPrototypeSplit(this.line, "\n");
    if (this[kIsMultiline] && cursorPos.rows < splitLines.length - 1) {
      this[kMultilineMove](1, splitLines, cursorPos);
      return;
    }
    this[kPreviousCursorCols] = -1;
    this[kHistoryNext]();
  }

  [kHistoryNext]() {
    if (!this.historyManager.canNavigateToNext()) return;

    this[kBeforeEdit]();
    this[kSetLine](this.historyManager.navigateToNext(this[kSubstringSearch]));
    this.cursor = this.line.length;
    this[kRefreshLine]();
  }

  [kMoveUpOrHistoryPrev]() {
    const cursorPos = this.getCursorPos();
    if (this[kIsMultiline] && cursorPos.rows > 0) {
      const splitLines = StringPrototypeSplit(this.line, "\n");
      this[kMultilineMove](-1, splitLines, cursorPos);
      return;
    }
    this[kPreviousCursorCols] = -1;
    this[kHistoryPrev]();
  }

  [kHistoryPrev]() {
    if (!this.historyManager.canNavigateToPrevious()) return;

    this[kBeforeEdit]();
    this[kSetLine](
      this.historyManager.navigateToPrevious(this[kSubstringSearch]),
    );
    this.cursor = this.line.length;
    this[kRefreshLine]();
  }

  // Returns the last character's display position of the given string
  [kGetDisplayPos](str) {
    let offset = 0;
    const col = this.columns;
    let rows = 0;
    str = stripVTControlCharacters(str);
    for (const char of new SafeStringIterator(str)) {
      if (char === "\n") {
        // Rows must be incremented by 1 even if offset = 0 or col = +Infinity.
        rows += MathCeil(offset / col) || 1;
        offset = this[kIsMultiline] ? 2 : 0;
        continue;
      }
      // Tabs must be aligned by an offset of the tab size.
      if (char === "\t") {
        offset += this.tabSize - (offset % this.tabSize);
        continue;
      }
      const width = getStringWidth(char);
      if (width === 0 || width === 1) {
        offset += width;
      } else {
        // width === 2
        if ((offset + 1) % col === 0) {
          offset++;
        }
        offset += 2;
      }
    }
    const cols = offset % col;
    rows += (offset - cols) / col;
    return { cols, rows };
  }

  /**
   * Returns the real position of the cursor in relation
   * to the input prompt + string.
   * @returns {{
   *   rows: number;
   *   cols: number;
   *   }}
   */
  getCursorPos() {
    const strBeforeCursor = this[kPrompt] +
      StringPrototypeSlice(this.line, 0, this.cursor);
    return this[kGetDisplayPos](strBeforeCursor);
  }

  // This function moves cursor dx places to the right
  // (-dx for left) and refreshes the line if it is needed.
  [kMoveCursor](dx) {
    if (dx === 0) {
      return;
    }
    const oldPos = this.getCursorPos();
    this.cursor += dx;

    // Bounds check
    if (this.cursor < 0) {
      this.cursor = 0;
    } else if (this.cursor > this.line.length) {
      this.cursor = this.line.length;
    }

    const newPos = this.getCursorPos();

    // Check if cursor stayed on the line.
    if (oldPos.rows === newPos.rows) {
      const diffWidth = newPos.cols - oldPos.cols;
      moveCursor(this.output, diffWidth, 0);
    } else {
      this[kRefreshLine]();
    }
  }

  // Handle a write from the tty
  [kTtyWrite](s, key) {
    const previousKey = this[kPreviousKey];
    key = key || {};
    this[kPreviousKey] = key;
    let shouldResetPreviousCursorCols = true;

    // Activate or deactivate substring search.
    if (
      (key.name === "up" || key.name === "down") &&
      !key.ctrl &&
      !key.meta &&
      !key.shift
    ) {
      if (this[kSubstringSearch] === null && !this[kIsMultiline]) {
        this[kSubstringSearch] = StringPrototypeSlice(
          this.line,
          0,
          this.cursor,
        );
      }
    } else if (this[kSubstringSearch] !== null) {
      this[kSubstringSearch] = null;
      // Reset the index in case there's no match.
      if (this.history.length === this.historyIndex) {
        this.historyIndex = -1;
      }
    }

    // Undo (Ctrl+_) and Redo (Ctrl+^)
    if (key.sequence === "\x1F") {
      this[kUndo]();
      return;
    }
    if (key.sequence === "\x1E") {
      this[kRedo]();
      return;
    }

    // Ignore escape key, fixes
    // https://github.com/nodejs/node-v0.x-archive/issues/2876.
    if (key.name === "escape") return;

    if (key.ctrl && key.shift) {
      /* Control and shift pressed */
      switch (key.name) {
        // TODO(BridgeAR): The transmitted escape sequence is `\b` and that is
        // identical to <ctrl>-h. It should have a unique escape sequence.
        case "backspace":
          this[kDeleteLineLeft]();
          break;

        case "delete":
          this[kDeleteLineRight]();
          break;
      }
    } else if (key.ctrl) {
      /* Control key pressed */

      switch (key.name) {
        case "c":
          if (this.listenerCount("SIGINT") > 0) {
            this.emit("SIGINT");
          } else {
            // This readline instance is finished
            this.close();
          }
          break;

        case "h": // delete left
          this[kDeleteLeft]();
          break;

        case "d": // delete right or EOF
          if (this.cursor === 0 && this.line.length === 0) {
            // This readline instance is finished
            this.close();
          } else if (this.cursor < this.line.length) {
            this[kDeleteRight]();
          }
          break;

        case "u": // Delete from current to start of line
          this[kDeleteLineLeft]();
          break;

        case "k": // Delete from current to end of line
          this[kDeleteLineRight]();
          break;

        case "a": // Go to the start of the line
          this[kMoveCursor](-Infinity);
          break;

        case "e": // Go to the end of the line
          this[kMoveCursor](+Infinity);
          break;

        case "b": // back one character
          this[kMoveCursor](-charLengthLeft(this.line, this.cursor));
          break;

        case "f": // Forward one character
          this[kMoveCursor](+charLengthAt(this.line, this.cursor));
          break;

        case "l": // Clear the whole screen
          cursorTo(this.output, 0, 0);
          clearScreenDown(this.output);
          this[kRefreshLine]();
          break;

        case "n": // next history item
          this[kHistoryNext]();
          break;

        case "p": // Previous history item
          this[kHistoryPrev]();
          break;

        case "y": // Yank killed text
          this[kYank]();
          break;

        case "z": {
          const process = lazyProcess().default;
          if (process.platform === "win32") break;
          if (this.listenerCount("SIGTSTP") > 0) {
            this.emit("SIGTSTP");
          } else {
            process.once("SIGCONT", () => {
              // Don't raise events if stream has already been abandoned.
              if (!this.paused) {
                // Stream must be paused and resumed after SIGCONT to catch
                // SIGINT, SIGTSTP, and EOF.
                this.pause();
                this.emit("SIGCONT");
              }
              // Explicitly re-enable "raw mode" and move the cursor to
              // the correct position.
              // See https://github.com/joyent/node/issues/3295.
              this[kSetRawMode](true);
              this[kRefreshLine]();
            });
            this[kSetRawMode](false);
            process.kill(process.pid, "SIGTSTP");
          }
          break;
        }

        case "w": // Delete backwards to a word boundary
        // TODO(BridgeAR): The transmitted escape sequence is `\b` and that is
        // identical to <ctrl>-h. It should have a unique escape sequence.
        // Falls through
        case "backspace":
          this[kDeleteWordLeft]();
          break;

        case "delete": // Delete forward to a word boundary
          this[kDeleteWordRight]();
          break;

        case "left":
          this[kWordLeft]();
          break;

        case "right":
          this[kWordRight]();
          break;
      }
    } else if (key.meta) {
      /* Meta key pressed */

      switch (key.name) {
        case "b": // backward word
          this[kWordLeft]();
          break;

        case "f": // forward word
          this[kWordRight]();
          break;

        case "d": // delete forward word
        case "delete":
          this[kDeleteWordRight]();
          break;

        case "backspace": // Delete backwards to a word boundary
          this[kDeleteWordLeft]();
          break;

        case "y": // Yank pop
          this[kYankPop]();
          break;
      }
    } else {
      /* No modifier keys used */

      // \r bookkeeping is only relevant if a \n comes right after.
      if (this[kSawReturnAt] && key.name !== "enter") this[kSawReturnAt] = 0;

      switch (key.name) {
        case "return": // Carriage return, i.e. \r
          this[kSawReturnAt] = DateNow();
          this[kLine]();
          break;

        case "enter":
          // When key interval > crlfDelay
          if (
            this[kSawReturnAt] === 0 ||
            DateNow() - this[kSawReturnAt] > this.crlfDelay
          ) {
            this[kLine]();
          }
          this[kSawReturnAt] = 0;
          break;

        case "backspace":
          this[kDeleteLeft]();
          break;

        case "delete":
          this[kDeleteRight]();
          break;

        case "left":
          // Obtain the code point to the left
          this[kMoveCursor](-charLengthLeft(this.line, this.cursor));
          break;

        case "right":
          this[kMoveCursor](+charLengthAt(this.line, this.cursor));
          break;

        case "home":
          this[kMoveCursor](-Infinity);
          break;

        case "end":
          this[kMoveCursor](+Infinity);
          break;

        case "up":
          shouldResetPreviousCursorCols = false;
          this[kMoveUpOrHistoryPrev]();
          break;

        case "down":
          shouldResetPreviousCursorCols = false;
          this[kMoveDownOrHistoryNext]();
          break;

        case "tab":
          // If tab completion enabled, do that...
          if (
            typeof this.completer === "function" &&
            this.isCompletionEnabled
          ) {
            const lastKeypressWasTab = previousKey &&
              previousKey.name === "tab";
            this[kTabComplete](lastKeypressWasTab);
            break;
          }
        // falls through
        default:
          if (typeof s === "string" && s) {
            // Erase state of previous searches.
            lineEnding.lastIndex = 0;
            let nextMatch;
            // Keep track of the end of the last match.
            let lastIndex = 0;
            while (
              (nextMatch = RegExpPrototypeExec(lineEnding, s)) !== null
            ) {
              this[kInsertString](
                StringPrototypeSlice(s, lastIndex, nextMatch.index),
              );
              ({ lastIndex } = lineEnding);
              this[kLine]();
              // Restore lastIndex as the call to kLine could have mutated it.
              lineEnding.lastIndex = lastIndex;
            }
            // This ensures that the last line is written if it doesn't end in a newline.
            // Note that the last line may be the first line, in which case this still works.
            this[kInsertString](StringPrototypeSlice(s, lastIndex));
          }
      }
    }
    if (shouldResetPreviousCursorCols) {
      this[kPreviousCursorCols] = -1;
    }
  }

  /**
   * Creates an `AsyncIterator` object that iterates through
   * each line in the input stream as a string.
   * @typedef {{
   *   [Symbol.asyncIterator]: () => InterfaceAsyncIterator,
   *   next: () => Promise<string>
   * }} InterfaceAsyncIterator
   * @returns {InterfaceAsyncIterator}
   */
  [SymbolAsyncIterator]() {
    if (this[kLineObjectStream] === undefined) {
      this[kLineObjectStream] = EventEmitter.on(
        this,
        "line",
        {
          close: ["close"],
          highWaterMark: 1024,
          [kFirstEventParam]: true,
        },
      );
    }
    return this[kLineObjectStream];
  }
}

return {
  Interface,
  InterfaceConstructor,
  kAddHistory,
  kAddNewLineOnTTY,
  kDecoder,
  kDeleteLeft,
  kDeleteLineLeft,
  kDeleteLineRight,
  kDeleteRight,
  kDeleteWordLeft,
  kDeleteWordRight,
  kGetDisplayPos,
  kHistoryNext,
  kHistoryPrev,
  kInsertString,
  kIsMultiline,
  kLastCommandErrored,
  kLine,
  kLineBuffer,
  kMoveCursor,
  kMultilinePrompt,
  kNormalWrite,
  kOldPrompt,
  kOnLine,
  kPreviousKey,
  kPrompt,
  kQuestion,
  kQuestionCallback,
  kQuestionCancel,
  kRefreshLine,
  kSawKeyPress,
  kSawReturnAt,
  kSetLine,
  kSetRawMode,
  kTabComplete,
  kTabCompleter,
  kTtyWrite,
  kWordLeft,
  kWordRight,
  kWriteToOutput,
};
})();
