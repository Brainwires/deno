// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent and Node contributors. All rights reserved. MIT license.

// deno-lint-ignore-file no-this-alias no-unused-vars no-explicit-any

import { core, primordials } from "ext:core/mod.js";
const {
  ArrayIsArray,
  ArrayPrototypeFilter,
  ArrayPrototypeForEach,
  ArrayPrototypeIncludes,
  ArrayPrototypeIndexOf,
  ArrayPrototypeJoin,
  ArrayPrototypeMap,
  ArrayPrototypePop,
  ArrayPrototypePush,
  ArrayPrototypeShift,
  ArrayPrototypeSlice,
  ArrayPrototypeSome,
  ArrayPrototypeSort,
  ArrayPrototypeSplice,
  ArrayPrototypeUnshift,
  ArrayBufferIsView,
  Boolean,
  Error: MainContextError,
  ErrorPrototype,
  FunctionPrototypeBind,
  FunctionPrototypeCall,
  MathMax,
  MathMin,
  NumberIsNaN,
  NumberParseFloat,
  ObjectCreate,
  ObjectDefineProperty,
  ObjectGetOwnPropertyDescriptor,
  ObjectGetOwnPropertyNames,
  ObjectGetPrototypeOf,
  ObjectKeys,
  ObjectPrototypeHasOwnProperty,
  ObjectPrototypeIsPrototypeOf,
  PromisePrototypeThen,
  ReflectApply,
  RegExpPrototypeExec,
  RegExpPrototypeTest,
  SafeArrayIterator,
  SafeRegExp,
  SafeSet,
  SafeSetIterator,
  SafeStringIterator,
  SetPrototypeAdd,
  SetPrototypeDelete,
  SetPrototypeHas,
  String,
  StringPrototypeCharAt,
  StringPrototypeCharCodeAt,
  StringPrototypeEndsWith,
  StringPrototypeIncludes,
  StringPrototypeIndexOf,
  StringPrototypeRepeat,
  StringPrototypeReplace,
  StringPrototypeSearch,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeStartsWith,
  StringPrototypeToLowerCase,
  StringPrototypeTrim,
  StringPrototypeTrimStart,
  Symbol,
  SymbolFor,
  SyntaxError,
} = primordials;

import { Interface } from "ext:deno_node/_readline.mjs";
const {
  kAddNewLineOnTTY,
  kIsMultiline,
  kLastCommandErrored,
  kMultilinePrompt: kMultilinePromptSym,
} = core.loadExtScript("ext:deno_node/internal/readline/symbols.mjs");
const { commonPrefix } = core.loadExtScript(
  "ext:deno_node/internal/readline/utils.mjs",
);
const { getStringWidth, inspect } = core.loadExtScript(
  "ext:deno_node/internal/util/inspect.mjs",
);
const {
  ERR_INVALID_REPL_EVAL_CONFIG,
  ERR_INVALID_REPL_INPUT,
  ERR_INVALID_STATE,
  ERR_MISSING_ARGS,
} = core.loadExtScript("ext:deno_node/internal/errors.ts");
const { isNativeError, isProxy } = core.loadExtScript(
  "ext:deno_node/internal/util/types.ts",
);
const { validateFunction } = core.loadExtScript(
  "ext:deno_node/internal/validators.mjs",
);
const { shouldColorize } = core.loadExtScript(
  "ext:deno_node/internal/util.mjs",
);
const vm = core.loadExtScript("ext:deno_node/vm.js").default;
import domain from "node:domain";
import process from "node:process";
import path from "node:path";
import fs from "node:fs";
import { Console } from "node:console";
import Module from "node:module";

export const REPL_MODE_SLOPPY = Symbol("repl-sloppy");
export const REPL_MODE_STRICT = Symbol("repl-strict");

const kBufferedCommandSymbol = Symbol("bufferedCommand");
const kLoadingSymbol = Symbol("loading");
const kContextId = Symbol("contextId");
const kStandaloneREPL = SymbolFor("nodejs.repl.kStandaloneREPL");
function _isV8StrictMode(): boolean {
  const execArgv = (process as any).execArgv;
  return ArrayIsArray(execArgv) && (
    ArrayPrototypeIncludes(execArgv, "--use-strict") ||
    ArrayPrototypeIncludes(execArgv, "--use_strict")
  );
}

// Multiline prompt indicator (matches Node's `| `).
const kMultilinePrompt = "| ";

// Per-instance unique resource name, matching Node's `REPL{n}` scheme so that
// stack traces reproduce the resource ID expected by node_compat tests.
let nextREPLResourceNumber = 1;
function getREPLResourceName(): string {
  return `REPL${nextREPLResourceNumber++}`;
}

// Track domains created by non-standalone REPL instances so the
// `newListener` guard only rejects `process.on('uncaughtException', ...)`
// when called from inside a REPL evaluation context.
const _replDomains = new SafeSet<any>();

let _newListenerGuardCount = 0;
function _newListenerGuard(event: string, listener: any) {
  if (
    event === "uncaughtException" &&
    listener &&
    listener.name !== "_replUncaughtHandler" &&
    listener.name !== "domainUncaughtExceptionClear" &&
    SetPrototypeHas(_replDomains, (process as any).domain)
  ) {
    throw new ERR_INVALID_REPL_INPUT(
      "Listeners for `uncaughtException` cannot be used in the REPL",
    );
  }
}
function _addNewListenerGuard() {
  if (_newListenerGuardCount++ === 0) {
    process.prependListener("newListener", _newListenerGuard);
  }
}
function _removeNewListenerGuard() {
  if (_newListenerGuardCount > 0 && --_newListenerGuardCount === 0) {
    process.removeListener("newListener", _newListenerGuard);
  }
}

const reAtFrame = new SafeRegExp(/^\s+at\s/);
const reInternalDenoFrame = new SafeRegExp(
  /\b(?:ext:core\/|ext:runtime|ext:deno_node\/internal\/|ext:deno_node\/_|ext:deno_node\/vm\.js|ext:deno_node\/repl\.ts)/,
);
const reInternalNodeParenFrame = new SafeRegExp(
  /\(node:(?:vm|repl|module|domain|process):/,
);
const reInternalNodeFrame = new SafeRegExp(
  /\bnode:(?:vm|repl|module|domain|process):\d+:\d+\)?$/,
);
const reOpenParen = new SafeRegExp(/\(/);

function _isReplEvalBoundaryFile(fileName: string | null | undefined): boolean {
  if (!fileName) return false;
  return (
    fileName === "ext:deno_node/vm.js" ||
    fileName === "node:vm" ||
    fileName === "ext:deno_node/repl.ts" ||
    fileName === "node:repl"
  );
}

function _isInternalStackFrame(frame: any): boolean {
  const fnName = typeof frame.getFunctionName === "function"
    ? frame.getFunctionName()
    : null;
  if (
    typeof fnName === "string" &&
    StringPrototypeStartsWith(fnName, "__node_internal_")
  ) {
    return true;
  }
  const fileName = typeof frame.getFileName === "function"
    ? frame.getFileName()
    : null;
  if (typeof fileName === "string") {
    if (
      StringPrototypeStartsWith(fileName, "ext:core/") ||
      StringPrototypeStartsWith(fileName, "ext:runtime") ||
      StringPrototypeStartsWith(fileName, "ext:deno_node/internal/") ||
      StringPrototypeStartsWith(fileName, "ext:deno_node/_") ||
      _isReplEvalBoundaryFile(fileName)
    ) {
      return true;
    }
  }
  return false;
}

function _prepareReplErrorStack(e: any, contextError: any): boolean {
  const userPrepareStackTrace = (MainContextError as any).prepareStackTrace;
  let hookCalled = false;

  const hook = (error: any, stackFrames: any) => {
    hookCalled = true;
    let frames = stackFrames;
    if (ArrayIsArray(stackFrames)) {
      let boundIdx = stackFrames.length;
      for (let i = 0; i < stackFrames.length; i++) {
        const f = stackFrames[i];
        const fileName = typeof f?.getFileName === "function"
          ? f.getFileName()
          : null;
        if (_isReplEvalBoundaryFile(fileName)) {
          boundIdx = i;
          break;
        }
      }
      frames = ArrayPrototypeSlice(stackFrames, 0, boundIdx);
      let lastNullIdx = -1;
      for (let i = frames.length - 1; i >= 0; i--) {
        const f = frames[i];
        if (
          typeof f?.getFunctionName === "function" &&
          f.getFunctionName() === null
        ) {
          lastNullIdx = i;
          break;
        }
      }
      if (lastNullIdx !== -1) {
        frames = ArrayPrototypeSlice(frames, 0, lastNullIdx);
      }
      frames = ArrayPrototypeFilter(
        frames,
        (f: any) => !_isInternalStackFrame(f),
      );
    }
    if (typeof userPrepareStackTrace === "function") {
      return userPrepareStackTrace(error, frames);
    }
    const name = error?.name === undefined ? "Error" : String(error.name);
    const msg = error?.message === undefined ? "" : String(error.message);
    let out = msg ? `${name}: ${msg}` : name;
    if (ArrayIsArray(frames)) {
      for (const frame of new SafeArrayIterator(frames)) {
        out += `\n    at ${frame}`;
      }
    }
    return out;
  };

  const savedMainDesc = ObjectGetOwnPropertyDescriptor(
    MainContextError,
    "prepareStackTrace",
  );
  const canHookMain = !savedMainDesc || savedMainDesc.configurable;
  const hasDistinctCtxErr = contextError && contextError !== MainContextError;
  const savedCtxDesc = hasDistinctCtxErr
    ? ObjectGetOwnPropertyDescriptor(contextError, "prepareStackTrace")
    : undefined;
  const canHookCtx = hasDistinctCtxErr &&
    (!savedCtxDesc || savedCtxDesc.configurable);

  try {
    if (canHookMain) {
      ObjectDefineProperty(MainContextError, "prepareStackTrace", {
        __proto__: null,
        value: hook,
        writable: true,
        enumerable: false,
        configurable: true,
      });
    }
    if (canHookCtx) {
      ObjectDefineProperty(contextError, "prepareStackTrace", {
        __proto__: null,
        value: hook,
        writable: true,
        enumerable: false,
        configurable: true,
      });
    }
    // Trigger lazy V8 stack formatting while our hook is active.
    void e.stack;
  } finally {
    if (canHookMain) {
      if (savedMainDesc === undefined) {
        delete (MainContextError as any).prepareStackTrace;
      } else {
        ObjectDefineProperty(MainContextError, "prepareStackTrace", {
          __proto__: null,
          ...savedMainDesc,
        });
      }
    }
    if (canHookCtx) {
      if (savedCtxDesc === undefined) {
        delete contextError.prepareStackTrace;
      } else {
        ObjectDefineProperty(contextError, "prepareStackTrace", {
          __proto__: null,
          ...savedCtxDesc,
        });
      }
    }
  }
  return hookCalled;
}

// Fallback stack filter when `e.stack` was already materialized before
// `_handleError` ran.
function filterReplStack(stack: string): string {
  const rawLines = StringPrototypeSplit(stack, "\n");
  const filtered: string[] = [];
  for (const line of new SafeArrayIterator(rawLines)) {
    if (!RegExpPrototypeTest(reAtFrame, line)) {
      ArrayPrototypePush(filtered, line);
      continue;
    }
    if (RegExpPrototypeTest(reInternalDenoFrame, line)) continue;
    if (RegExpPrototypeTest(reInternalNodeParenFrame, line)) continue;
    if (RegExpPrototypeTest(reInternalNodeFrame, line)) continue;
    ArrayPrototypePush(filtered, line);
  }
  let lastAnon = -1;
  for (let i = filtered.length - 1; i >= 0; i--) {
    const ln = filtered[i];
    if (!RegExpPrototypeTest(reAtFrame, ln)) continue;
    if (!RegExpPrototypeTest(reOpenParen, ln)) {
      lastAnon = i;
      break;
    }
  }
  if (lastAnon !== -1) {
    filtered.length = lastAnon;
  }
  return ArrayPrototypeJoin(filtered, "\n");
}

// This is the default "writer" value
const writer: any = (obj: unknown) => inspect(obj, writer.options);
const replDefaultInspectOptions: Record<string, any> = {
  ...inspect.defaultOptions,
  showProxy: true,
};
if ((inspect as any).replDefaults === undefined) {
  ObjectDefineProperty(inspect, "replDefaults", {
    __proto__: null,
    get() {
      return replDefaultInspectOptions;
    },
    set(options: Record<string, any>) {
      if (options !== null && typeof options === "object") {
        const keys = ObjectKeys(options);
        for (let i = 0; i < keys.length; i++) {
          replDefaultInspectOptions[keys[i]] = options[keys[i]];
        }
      }
    },
    enumerable: true,
    configurable: true,
  });
}
ObjectDefineProperty(writer, "options", {
  __proto__: null,
  get() {
    return (inspect as any).replDefaults;
  },
  set(value: Record<string, any>) {
    (inspect as any).replDefaults = value;
  },
  enumerable: true,
  configurable: true,
});

// ANSI cursor control helpers for preview
function _cursorTo(stream: any, x: number) {
  stream.write(`\x1b[${x + 1}G`);
}

function _moveCursor(stream: any, dx: number, dy: number) {
  let data = "";
  if (dx < 0) data += `\x1b[${-dx}D`;
  else if (dx > 0) data += `\x1b[${dx}C`;
  if (dy < 0) data += `\x1b[${-dy}A`;
  else if (dy > 0) data += `\x1b[${dy}B`;
  if (data) stream.write(data);
}

function _clearLine(stream: any, dir?: number) {
  if (dir !== undefined && dir < 0) stream.write("\x1b[1K");
  else if (dir !== undefined && dir > 0) stream.write("\x1b[0K");
  else stream.write("\x1b[2K");
}

// Match Node's REPL: hide the legacy `__define*Getter|Setter__` and
// `__lookup*Getter|Setter__` prototype helpers from completion. `__proto__`
// is intentionally kept since it is widely used.
const _replHiddenProtoNames = new SafeSet([
  "__defineGetter__",
  "__defineSetter__",
  "__lookupGetter__",
  "__lookupSetter__",
]);

const reDigits = new SafeRegExp(/^\d+$/);
const reIdentifier = new SafeRegExp(/^[a-zA-Z_$][\w$]*$/);

function _getPropertyNames(obj: any): string[] {
  if (!obj) return [];
  try {
    // Skip getOwnPropertyNames for huge indexed collections; arrays and
    // typed arrays with millions of elements would otherwise allocate
    // millions of name strings and trip a v8 internal assertion.
    const len = (obj as any)?.length;
    const tooBigIndexed = typeof len === "number" && len > 100_000 &&
      (ArrayIsArray(obj) || ArrayBufferIsView(obj));
    if (tooBigIndexed) {
      const symbolKeyed = ArrayPrototypeFilter(
        ObjectKeys(obj),
        (k: string) => !RegExpPrototypeTest(reDigits, k),
      );
      return ArrayPrototypeFilter(symbolKeyed, (name: string) => {
        if (SetPrototypeHas(_replHiddenProtoNames, name)) return false;
        return RegExpPrototypeTest(reIdentifier, name);
      });
    }
    return ArrayPrototypeFilter(
      ObjectGetOwnPropertyNames(obj),
      (name: string) => {
        if (SetPrototypeHas(_replHiddenProtoNames, name)) return false;
        return RegExpPrototypeTest(reIdentifier, name);
      },
    );
  } catch {
    return [];
  }
}

export class Recoverable extends SyntaxError {
  err: Error;
  constructor(err: Error) {
    super();
    this.err = err;
  }
}

/**
 * Check if code looks like it might be an object literal
 * that needs to be wrapped in parens to eval as an expression.
 */
function isObjectLiteral(code: string): boolean {
  const trimmed = StringPrototypeTrim(code);
  return StringPrototypeStartsWith(trimmed, "{") &&
    !StringPrototypeStartsWith(trimmed, "{\\") &&
    !RegExpPrototypeTest(reTrailingSemicolon, trimmed);
}

function isValidSyntax(input: string): boolean {
  try {
    new vm.Script(input, { filename: "repl" });
    return true;
  } catch {
    try {
      new vm.Script(`_=${input}`, { filename: "repl" });
      return true;
    } catch {
      return false;
    }
  }
}

interface PreviewSession {
  isSafe(expression: string): boolean;
  evaluate(
    expression: string,
    context: any,
    inspectFn: (v: unknown, isPrimitive: boolean) => string,
    opts: { hasCompletions: boolean; isStrictMode: boolean },
  ): { ok: boolean; value: string | null };
  close(): void;
}

// The actual implementation lives in an IIFE-loaded script so it can
// see the snapshot-time `core.ops` capture -- ES-module polyfills like
// this file only see the post-`removeImportedOps` view, which doesn't
// include `op_node_repl_inspector_connect`. See `_repl_preview.js`.
const { createPreviewSession: _createPreviewSession } = core.loadExtScript(
  "ext:deno_node/_repl_preview.js",
) as { createPreviewSession(): PreviewSession | null };

const reUnexpectedEndOfInput = new SafeRegExp(/Unexpected end of input/);
const reUnexpectedToken = new SafeRegExp(/Unexpected token/);
const reMissingClosingParen = new SafeRegExp(
  /^missing \) after argument list/,
);
const reUnterminatedString = new SafeRegExp(/Unterminated string/);
const reUnterminatedTemplate = new SafeRegExp(/Unterminated template/);
const reTrailingLineContinuation = new SafeRegExp(
  /\\(?:\r\n?|\n|\u2028|\u2029)$/,
);
const reTrailingSemicolon = new SafeRegExp(/;\s*$/);
const reBlankString = new SafeRegExp(/^\s*$/);
const reTrailingNewline = new SafeRegExp(/\n$/);
const reReplCommand = new SafeRegExp(/^\s*\.(\w*)$/);
const reVarDeclaration = new SafeRegExp(
  /^\s*(?:let|const|var)\s+[a-zA-Z_$][\w$]*$/,
);
const reImport = new SafeRegExp(
  /\bimport\s*\(\s*['"`](([\w@./:-]+\/)?(?:[\w@./:-]*))(?![^'"`])$/,
);
const reRequire = new SafeRegExp(
  /\brequire\s*\(\s*['"`](([\w@./:-]+\/)?(?:[\w@./:-]*))(?![^'"`])$/,
);
const reFsAutoComplete = new SafeRegExp(
  /fs(?:\.promises)?\.\s*[a-z][a-zA-Z]+\(\s*["'](.*)/,
);
const reVersionedFileNames = new SafeRegExp(/-\d+\.\d+/);
const reRelativePath = new SafeRegExp(/^\.\.?\//);
const kImportExtensions = [
  ".cjs",
  ".js",
  ".json",
  ".mjs",
  ".wasm",
  ".ts",
  ".mts",
  ".cts",
];
const reNewlineChars = new SafeRegExp(/[\r\n\v]/);
const reLeadingWhitespace = new SafeRegExp(/^\s+/);
const reReplKeyword = new SafeRegExp(/^\.([^\s]+)\s*(.*)$/);
const reStackFrames = new SafeRegExp(/^\s+at\s.*\n?/gm);
const reReplFilename = new SafeRegExp(/^REPL\d+:\d+\r?\n/);
const reReplLowerFilename = new SafeRegExp(/^repl:\d+\r?\n/);
const reUnexpectedTokenName = new SafeRegExp(
  /Unexpected (?:token|identifier|string|number|keyword|reserved\s+word) '(.+?)'/,
);
const reErrorBracesWithProps = new SafeRegExp(/^\[([\s\S]*)\] (\{[\s\S]*\})$/);
const reLineSplit = new SafeRegExp(/(?<=\n)/);
const reErrorName = new SafeRegExp(/^\[?([A-Z][a-z0-9_]*)*Error/);

const reIdentChar = new SafeRegExp(/^[\w$]$/);
const reIdentStart = new SafeRegExp(/^[a-zA-Z_$]$/);
const reTopLevelLexical = new SafeRegExp(
  /^\s*(?:let|const|class)\s+([a-zA-Z_$][\w$]*)/,
);

function _isIdentChar(ch: string): boolean {
  return ch.length === 1 && RegExpPrototypeTest(reIdentChar, ch);
}

function _isIdentStart(ch: string): boolean {
  return ch.length === 1 && RegExpPrototypeTest(reIdentStart, ch);
}

function _recordTopLevelLexicals(code: string, target: Set<string>) {
  // Scan top-level statements (brace/paren/bracket depth 0) for `let`,
  // `const`, and `class` declarations so tab completion can surface them.
  let depth = 0;
  let inSingle = false;
  let inDouble = false;
  let inTemplate = false;
  let stmtStart = 0;
  const checkSlice = (slice: string) => {
    const m = RegExpPrototypeExec(reTopLevelLexical, slice);
    if (m) {
      SetPrototypeAdd(target, m[1]);
    }
  };
  for (let i = 0; i < code.length; i++) {
    const c = code[i];
    if (inSingle) {
      if (c === "\\") i++;
      else if (c === "'") inSingle = false;
      continue;
    }
    if (inDouble) {
      if (c === "\\") i++;
      else if (c === '"') inDouble = false;
      continue;
    }
    if (inTemplate) {
      if (c === "\\") i++;
      else if (c === "`") inTemplate = false;
      continue;
    }
    if (c === "'") inSingle = true;
    else if (c === '"') inDouble = true;
    else if (c === "`") inTemplate = true;
    else if (c === "{" || c === "(" || c === "[") depth++;
    else if (c === "}" || c === ")" || c === "]") {
      if (depth > 0) depth--;
    } else if (depth === 0 && (c === ";" || c === "\n")) {
      checkSlice(StringPrototypeSlice(code, stmtStart, i));
      stmtStart = i + 1;
    }
  }
  if (depth === 0 && stmtStart < code.length) {
    checkSlice(StringPrototypeSlice(code, stmtStart));
  }
}

type MemberStep =
  | { kind: "prop"; name: string }
  | { kind: "computed"; expr: string };

interface ParsedCompletion {
  completeOn: string;
  expr: string;
  filter: string;
  root: string;
  steps: MemberStep[];
}

function _findMatchingOpen(
  str: string,
  closeIdx: number,
  openCh: string,
  closeCh: string,
): number {
  let depth = 0;
  let inQuote = "";
  for (let i = closeIdx; i >= 0; i--) {
    const c = str[i];
    if (inQuote) {
      if (c === inQuote) {
        let bs = 0;
        let k = i - 1;
        while (k >= 0 && str[k] === "\\") {
          bs++;
          k--;
        }
        if (bs % 2 === 0) inQuote = "";
      }
      continue;
    }
    if (c === "'" || c === '"' || c === "`") {
      inQuote = c;
      continue;
    }
    if (c === closeCh) depth++;
    else if (c === openCh) {
      depth--;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function _findMatchingQuote(str: string, closeIdx: number, q: string): number {
  for (let i = closeIdx - 1; i >= 0; i--) {
    if (str[i] === q) {
      let bs = 0;
      let k = i - 1;
      while (k >= 0 && str[k] === "\\") {
        bs++;
        k--;
      }
      if (bs % 2 === 0) return i;
    }
  }
  return -1;
}

function _isExprBoundaryBefore(str: string, idx: number): boolean {
  if (idx < 0) return true;
  const c = str[idx];
  return !_isIdentChar(c) &&
    c !== "." && c !== "]" && c !== ")" && c !== "}" &&
    c !== "(" && c !== "[" && c !== "{" && c !== "=" && c !== "," && c !== ":";
}

function parseCompletionExpression(line: string): ParsedCompletion | null {
  if (line.length === 0) {
    return { completeOn: "", expr: "", filter: "", root: "", steps: [] };
  }

  // Read trailing identifier (the partial member/global name being completed).
  let pos = line.length;
  while (pos > 0 && _isIdentChar(line[pos - 1])) {
    pos--;
  }
  const trailing = StringPrototypeSlice(line, pos);
  if (trailing.length > 0 && !_isIdentStart(trailing[0])) {
    // Trailing token starts with a digit unless it follows a dot (e.g. obj.1a).
    if (pos === 0 || line[pos - 1] !== ".") {
      return null;
    }
  }

  // If there is no dot immediately before the trailing identifier, this is a
  // simple global identifier completion.
  if (pos === 0 || line[pos - 1] !== ".") {
    if (trailing.length === 0) return null;
    if (!_isExprBoundaryBefore(line, pos - 1)) return null;
    return {
      completeOn: trailing,
      expr: "",
      filter: trailing,
      root: "",
      steps: [],
    };
  }

  // Member expression ending with `.` (or `?.`) + optional `trailing` filter.
  const filter = trailing;
  const dotPos = pos - 1; // points to '.'
  const exprEnd = dotPos;
  // Support optional chaining `?.` at the final dot.
  let scan = dotPos - 1;
  if (scan >= 0 && line[scan] === "?") {
    scan--;
  }
  if (scan < 0) return null;

  // Walk backwards through member segments (`[expr]`, `.ident`, `?.ident`)
  // until we reach the root expression.
  const revSteps: MemberStep[] = [];
  let root = "";
  let chainStart = 0;

  while (scan >= 0) {
    const ch = line[scan];
    if (ch === "]") {
      const openIdx = _findMatchingOpen(line, scan, "[", "]");
      if (openIdx === -1) return null;
      const inner = StringPrototypeTrim(
        StringPrototypeSlice(line, openIdx + 1, scan),
      );
      // Could be an array literal root like `[].a` if nothing precedes `[`.
      if (openIdx === 0 || _isExprBoundaryBefore(line, openIdx - 1)) {
        if (inner.length === 0) {
          root = "[]";
          chainStart = openIdx;
          break;
        }
        return null;
      }
      // Reject malformed `foo.["bar"]` (dot directly before `[`).
      if (line[openIdx - 1] === ".") return null;
      if (inner.length === 0) return null;
      ArrayPrototypePush(revSteps, { kind: "computed", expr: inner });
      scan = openIdx - 1;
      continue;
    }

    if (ch === "'" || ch === '"' || ch === "`") {
      const openIdx = _findMatchingQuote(line, scan, ch);
      if (openIdx === -1) return null;
      if (!_isExprBoundaryBefore(line, openIdx - 1)) return null;
      root = StringPrototypeSlice(line, openIdx, scan + 1);
      chainStart = openIdx;
      break;
    }

    if (ch === ")") {
      const openIdx = _findMatchingOpen(line, scan, "(", ")");
      if (openIdx === -1) return null;
      // Reject function calls like `a().b.`!
      if (!_isExprBoundaryBefore(line, openIdx - 1)) return null;
      const inner = StringPrototypeTrim(
        StringPrototypeSlice(line, openIdx + 1, scan),
      );
      // Only allow simple parenthesized string/template/array literals.
      if (
        (StringPrototypeStartsWith(inner, '"') &&
          StringPrototypeEndsWith(inner, '"')) ||
        (StringPrototypeStartsWith(inner, "'") &&
          StringPrototypeEndsWith(inner, "'")) ||
        (StringPrototypeStartsWith(inner, "`") &&
          StringPrototypeEndsWith(inner, "`")) ||
        inner === "[]"
      ) {
        root = StringPrototypeSlice(line, openIdx, scan + 1);
        chainStart = openIdx;
        break;
      }
      return null;
    }

    if (ch === "}") {
      // Do not complete on object literals like `{}.a`.
      return null;
    }

    if (_isIdentChar(ch)) {
      let idStart = scan;
      while (idStart > 0 && _isIdentChar(line[idStart - 1])) {
        idStart--;
      }
      const ident = StringPrototypeSlice(line, idStart, scan + 1);
      if (!_isIdentStart(ident[0])) return null;

      if (idStart > 0 && line[idStart - 1] === ".") {
        ArrayPrototypePush(revSteps, { kind: "prop", name: ident });
        scan = idStart - 2;
        if (scan >= 0 && line[scan] === "?") {
          scan--;
        }
        continue;
      }
      if (!_isExprBoundaryBefore(line, idStart - 1)) return null;
      root = ident;
      chainStart = idStart;
      break;
    }

    return null;
  }

  if (!root) return null;

  const steps: MemberStep[] = [];
  for (let i = revSteps.length - 1; i >= 0; i--) {
    ArrayPrototypePush(steps, revSteps[i]);
  }
  const completeOn = StringPrototypeSlice(line, chainStart);
  const expr = StringPrototypeSlice(line, chainStart, exprEnd);
  return { completeOn, expr, filter, root, steps };
}

function _safeGetPropertyValue(
  obj: any,
  key: string,
  allowedLazyGetters?: Set<string>,
): { ok: boolean; value: any } {
  if (obj === null || obj === undefined) {
    return { ok: false, value: undefined };
  }
  if (isProxy(obj)) {
    return { ok: false, value: undefined };
  }
  let cur: any = typeof obj === "object" || typeof obj === "function"
    ? obj
    : ObjectGetPrototypeOf(obj);
  let depth = 0;
  while (cur !== null && cur !== undefined && depth++ < 16) {
    if (isProxy(cur)) {
      return { ok: false, value: undefined };
    }
    const desc = ObjectGetOwnPropertyDescriptor(cur, key);
    if (desc !== undefined) {
      if (typeof desc.get === "function" || desc.get !== undefined) {
        if (
          depth === 1 &&
          allowedLazyGetters !== undefined &&
          SetPrototypeHas(allowedLazyGetters, key)
        ) {
          try {
            return { ok: true, value: cur[key] };
          } catch {
            return { ok: false, value: undefined };
          }
        }
        return { ok: false, value: undefined };
      }
      return { ok: true, value: desc.value };
    }
    cur = ObjectGetPrototypeOf(cur);
  }
  return { ok: false, value: undefined };
}

/**
 * Check if a syntax error is recoverable (i.e., the user might continue typing).
 */
const _nonCallKeywords = new SafeSet([
  "if",
  "for",
  "while",
  "switch",
  "return",
  "throw",
  "typeof",
  "void",
  "delete",
  "in",
  "instanceof",
  "case",
  "yield",
  "await",
  "of",
]);

function _hasSideEffectSyntax(expr: string): boolean {
  let inSingle = false;
  let inDouble = false;
  let inTemplate = false;
  let prevTokenKind: "none" | "ident" | "close" | "other" = "none";
  let prevIdent = "";
  for (let i = 0; i < expr.length; i++) {
    const c = expr[i];
    if (inSingle) {
      if (c === "\\") i++;
      else if (c === "'") {
        inSingle = false;
        prevTokenKind = "other";
      }
      continue;
    }
    if (inDouble) {
      if (c === "\\") i++;
      else if (c === '"') {
        inDouble = false;
        prevTokenKind = "other";
      }
      continue;
    }
    if (inTemplate) {
      if (c === "\\") i++;
      else if (c === "$" && expr[i + 1] === "{") {
        // Scan inside template interpolation conservatively: reject any calls/writes.
        let depth = 1;
        let j = i + 2;
        while (j < expr.length && depth > 0) {
          if (expr[j] === "{") depth++;
          else if (expr[j] === "}") depth--;
          j++;
        }
        const inner = StringPrototypeSlice(expr, i + 2, j - 1);
        if (_hasSideEffectSyntax(inner)) return true;
        i = j - 1;
      } else if (c === "`") {
        inTemplate = false;
        prevTokenKind = "other";
      }
      continue;
    }
    if (c === " " || c === "\t" || c === "\r" || c === "\n") continue;
    if (c === "'") {
      inSingle = true;
      continue;
    }
    if (c === '"') {
      inDouble = true;
      continue;
    }
    if (c === "`") {
      if (
        prevTokenKind === "close" ||
        (prevTokenKind === "ident" &&
          !SetPrototypeHas(_nonCallKeywords, prevIdent))
      ) {
        return true;
      }
      inTemplate = true;
      continue;
    }
    if (c === "(") {
      if (
        prevTokenKind === "close" ||
        (prevTokenKind === "ident" &&
          !SetPrototypeHas(_nonCallKeywords, prevIdent))
      ) {
        return true;
      }
      prevTokenKind = "other";
      continue;
    }
    if (c === ")" || c === "]") {
      prevTokenKind = "close";
      continue;
    }
    if (
      (c === "+" && expr[i + 1] === "+") || (c === "-" && expr[i + 1] === "-")
    ) {
      return true;
    }
    if (c === "=") {
      const prev = i > 0 ? expr[i - 1] : "";
      const next = expr[i + 1] || "";
      if (
        next !== "=" &&
        next !== ">" &&
        prev !== "=" &&
        prev !== "!" &&
        prev !== "<" &&
        prev !== ">"
      ) {
        return true;
      }
      prevTokenKind = "other";
      continue;
    }
    if (_isIdentStart(c)) {
      let end = i + 1;
      while (end < expr.length && _isIdentChar(expr[end])) end++;
      const ident = StringPrototypeSlice(expr, i, end);
      if (ident === "new" || ident === "delete") return true;
      prevTokenKind = "ident";
      prevIdent = ident;
      i = end - 1;
      continue;
    }
    prevTokenKind = "other";
  }
  return false;
}

function gracefulReaddir(...args: any[]): any {
  try {
    return ReflectApply(fs.readdirSync, null, args);
  } catch {
    return undefined;
  }
}

function completeFSFunctions(match: RegExpExecArray): [string[][], string] {
  let baseName = "";
  let filePath = match[1];
  let fileList = gracefulReaddir(filePath, { withFileTypes: true });

  if (!fileList) {
    baseName = path.basename(filePath);
    filePath = path.dirname(filePath);
    fileList = gracefulReaddir(filePath, { withFileTypes: true }) || [];
  }

  const completions = ArrayPrototypeMap(
    ArrayPrototypeFilter(
      fileList,
      (dirent: any) => StringPrototypeStartsWith(dirent.name, baseName),
    ),
    (d: any) => d.name,
  );

  return [[completions], baseName];
}

function _endsInContinuedString(code: string): boolean {
  let inSingle = false;
  let inDouble = false;
  let inTemplate = false;
  let inLineComment = false;
  let inBlockComment = false;
  let endedWithContinuation = false;
  for (let i = 0; i < code.length; i++) {
    const c = code[i];
    endedWithContinuation = false;
    if (inLineComment) {
      if (c === "\n" || c === "\r" || c === "\u2028" || c === "\u2029") {
        inLineComment = false;
      }
      continue;
    }
    if (inBlockComment) {
      if (c === "*" && code[i + 1] === "/") {
        inBlockComment = false;
        i++;
      }
      continue;
    }
    if (inSingle || inDouble) {
      const q = inSingle ? "'" : '"';
      if (c === "\\") {
        const next = code[i + 1];
        if (next === undefined) {
          endedWithContinuation = true;
          break;
        }
        if (next === "\r" && code[i + 2] === "\n") {
          i += 2;
          if (i === code.length - 1) endedWithContinuation = true;
        } else if (
          next === "\n" || next === "\r" || next === "\u2028" ||
          next === "\u2029"
        ) {
          i++;
          if (i === code.length - 1) endedWithContinuation = true;
        } else {
          i++;
        }
        continue;
      }
      if (c === "\n" || c === "\r") {
        return false;
      }
      if (c === q) {
        inSingle = false;
        inDouble = false;
      }
      continue;
    }
    if (inTemplate) {
      if (c === "\\") i++;
      else if (c === "`") inTemplate = false;
      continue;
    }
    if (c === "/" && code[i + 1] === "/") {
      inLineComment = true;
      i++;
    } else if (c === "/" && code[i + 1] === "*") {
      inBlockComment = true;
      i++;
    } else if (c === "'") {
      inSingle = true;
    } else if (c === '"') {
      inDouble = true;
    } else if (c === "`") {
      inTemplate = true;
    }
  }
  return (inSingle || inDouble) && endedWithContinuation;
}

function isRecoverableError(e: unknown, code: string): boolean {
  if (!e || typeof e !== "object" || (e as Error).name !== "SyntaxError") {
    return false;
  }
  const message = (e as Error).message;

  // Match Node's behavior for inputs starting with `{` (e.g. `{}),({}` or
  // `{ "a": `): test whether prefixing `(` yields an end-of-input syntax error.
  const trimmed = StringPrototypeTrim(code);
  if (StringPrototypeStartsWith(trimmed, "{")) {
    try {
      new vm.Script(`(${code}`, { filename: "repl" });
    } catch (wrappedErr) {
      if (
        wrappedErr &&
        typeof wrappedErr === "object" &&
        (wrappedErr as Error).name === "SyntaxError" &&
        RegExpPrototypeTest(
          reUnexpectedEndOfInput,
          (wrappedErr as Error).message,
        )
      ) {
        return true;
      }
    }
  }

  // Check for common recoverable patterns
  if (RegExpPrototypeTest(reUnexpectedEndOfInput, message)) return true;
  if (RegExpPrototypeTest(reMissingClosingParen, message)) {
    try {
      new vm.Script(`${code})`, { filename: "repl" });
      return true;
    } catch (closedErr) {
      if (
        closedErr &&
        typeof closedErr === "object" &&
        (closedErr as Error).name === "SyntaxError" &&
        (RegExpPrototypeTest(
          reUnexpectedEndOfInput,
          (closedErr as Error).message,
        ) ||
          RegExpPrototypeTest(
            reMissingClosingParen,
            (closedErr as Error).message,
          ))
      ) {
        return true;
      }
    }
  }
  if (RegExpPrototypeTest(reUnexpectedToken, message)) {
    // Check if the code has unbalanced braces/brackets/parens
    let depth = 0;
    for (let i = 0; i < code.length; i++) {
      const c = code[i];
      if (c === "{" || c === "(" || c === "[") depth++;
      else if (c === "}" || c === ")" || c === "]") depth--;
    }
    if (depth > 0) return true;
  }
  if (
    RegExpPrototypeTest(reUnterminatedString, message) ||
    message === "Invalid or unexpected token"
  ) {
    if (
      RegExpPrototypeTest(reUnterminatedString, message) &&
      RegExpPrototypeTest(reTrailingLineContinuation, code)
    ) {
      return true;
    }
    return _endsInContinuedString(code);
  }
  if (RegExpPrototypeTest(reUnterminatedTemplate, message)) return true;

  return false;
}

function _turnOnEditorMode(repl: REPLServer) {
  repl.editorMode = true;
  FunctionPrototypeCall(Interface.prototype.setPrompt, repl, "");
}

function _turnOffEditorMode(repl: REPLServer) {
  repl.editorMode = false;
  repl.setPrompt(repl._initialPrompt);
}

function defineDefaultCommands(repl: REPLServer) {
  repl.defineCommand("break", {
    help: "Sometimes you get stuck, this gets you out",
    action: function (this: REPLServer) {
      this.clearBufferedCommand();
      this.displayPrompt();
    },
  });

  let clearMessage: string;
  if (repl.useGlobal) {
    clearMessage = "Alias for .break";
  } else {
    clearMessage = "Break, and also clear the local context";
  }
  repl.defineCommand("clear", {
    help: clearMessage,
    action: function (this: REPLServer) {
      this.clearBufferedCommand();
      if (!this.useGlobal) {
        this.output.write("Clearing context...\n");
        this.resetContext();
      }
      this.displayPrompt();
    },
  });

  repl.defineCommand("exit", {
    help: "Exit the REPL",
    action: function (this: REPLServer) {
      this.close();
    },
  });

  repl.defineCommand("help", {
    help: "Print this help message",
    action: function (this: REPLServer) {
      const names = ArrayPrototypeSort(ObjectKeys(this.commands));
      const longestNameLength = MathMax(
        ...new SafeArrayIterator(
          ArrayPrototypeMap(names, (name) => name.length),
        ),
      );
      ArrayPrototypeForEach(names, (name) => {
        const cmd = this.commands[name];
        const spaces = StringPrototypeRepeat(
          " ",
          longestNameLength - name.length + 3,
        );
        const line = `.${name}${cmd.help ? spaces + cmd.help : ""}\n`;
        this.output.write(line);
      });
      this.output.write(
        "\nPress Ctrl+C to abort current expression, " +
          "Ctrl+D to exit the REPL\n",
      );
      this.displayPrompt();
    },
  });

  repl.defineCommand("save", {
    help: "Save all evaluated commands in this REPL session to a file",
    action: function (this: REPLServer, file: string) {
      try {
        if (file === "") {
          throw new ERR_MISSING_ARGS("file");
        }
        fs.writeFileSync(file, ArrayPrototypeJoin(this.lines, "\n"));
        this.output.write(`Session saved to: ${file}\n`);
      } catch (error) {
        if ((error as { code?: string })?.code === "ERR_MISSING_ARGS") {
          this.output.write(`${(error as Error).message}\n`);
        } else {
          this.output.write(`Failed to save: ${file}\n`);
        }
      }
      this.displayPrompt();
    },
  });

  repl.defineCommand("load", {
    help: "Load JS from a file into the REPL session",
    action: function (this: REPLServer, file: string) {
      try {
        if (file === "") {
          throw new ERR_MISSING_ARGS("file");
        }
        const stats = fs.statSync(file);
        if (stats && stats.isFile()) {
          _turnOnEditorMode(this);
          this[kLoadingSymbol] = true;
          const data = fs.readFileSync(file, "utf8");
          this.write(data);
          this[kLoadingSymbol] = false;
          _turnOffEditorMode(this);
          this.write("\n");
        } else {
          this.output.write(
            `Failed to load: ${file} is not a valid file\n`,
          );
        }
      } catch (error) {
        if ((error as { code?: string })?.code === "ERR_MISSING_ARGS") {
          this.output.write(`${(error as Error).message}\n`);
        } else {
          this.output.write(`Failed to load: ${file}\n`);
        }
      }
      this.displayPrompt();
    },
  });

  repl.defineCommand("editor", {
    help: "Enter editor mode",
    action: function (this: REPLServer) {
      if (!this.terminal) {
        this.displayPrompt();
        return;
      }
      _turnOnEditorMode(this);
      this.output.write(
        "// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)\n",
      );
    },
  });
}

function _memory(this: REPLServer, cmd: string) {
  this.lines = this.lines || [];
  this.lines.level = this.lines.level || [];

  if (cmd) {
    const len = this.lines.level.length ? this.lines.level.length - 1 : 0;
    ArrayPrototypePush(this.lines, StringPrototypeRepeat("  ", len) + cmd);
  } else {
    ArrayPrototypePush(this.lines, "");
  }

  if (!cmd) {
    this.lines.level = [];
    return;
  }

  const countMatches = (regex: RegExp, str: string) => {
    let count = 0;
    while (RegExpPrototypeExec(regex, str) !== null) count++;
    return count;
  };

  const dw = countMatches(new SafeRegExp(/[{(]/g), cmd);
  const up = countMatches(new SafeRegExp(/[})]/g), cmd);
  let depth = dw - up;

  if (depth) {
    FunctionPrototypeCall(function workIt() {
      const self = this as REPLServer;
      if (depth > 0) {
        ArrayPrototypePush(self.lines.level, {
          line: self.lines.length - 1,
          depth: depth,
        });
      } else if (depth < 0) {
        const curr = ArrayPrototypePop(self.lines.level);
        if (curr) {
          const tmp = curr.depth + depth;
          if (tmp < 0) {
            depth += curr.depth;
            FunctionPrototypeCall(workIt, self);
          } else if (tmp > 0) {
            curr.depth += depth;
            ArrayPrototypePush(self.lines.level, curr);
          }
        }
      }
    }, this);
  }
}

type REPLCommand = {
  help?: string;
  action: (this: REPLServer, ...args: any[]) => void;
};

export class REPLServer extends (Interface as any) {
  constructor(
    prompt?: any,
    stream?: any,
    eval_?: any,
    useGlobal?: boolean,
    ignoreUndefined?: boolean,
    replMode?: symbol,
  ) {
    let options: Record<string, unknown>;
    if (prompt !== null && typeof prompt === "object") {
      options = { ...prompt };
      stream = options.stream || options.socket;
      eval_ = options.eval;
      useGlobal = options.useGlobal as boolean | undefined;
      ignoreUndefined = options.ignoreUndefined as boolean | undefined;
      prompt = options.prompt;
      replMode = options.replMode as symbol | undefined;
    } else {
      options = {};
    }

    if (!options.input && !options.output) {
      stream = stream || process;
      options.input = stream.stdin || stream;
      options.output = stream.stdout || stream;
    }

    if (options.terminal === undefined) {
      options.terminal = !!(options.output as { isTTY?: boolean })?.isTTY;
    }
    options.terminal = !!options.terminal;
    // The preview re-runs the typed input on every keystroke. To match
    // Node's behavior and avoid visibly firing side effects (e.g. typing
    // the closing paren of `console.log("hi")` printing "hi" before
    // Enter), the preview path is gated by the V8 inspector's
    // `Runtime.evaluate({ throwOnSideEffect: true })` -- see
    // `_createPreviewSession`. If the inspector probe isn't available
    // (`previewSession` ends up null below), preview stays off rather
    // than falling back to an unprotected `vm.Script` eval.
    // See: https://github.com/denoland/deno/issues/34360
    //
    // The `preview` default matches Node: off when a custom `eval` is
    // supplied (consumers like `@babel/node` get clean output), on
    // otherwise. A consumer that wants previews with a custom eval can
    // pass `preview: true` explicitly.
    const previewRequested = !!options.terminal &&
      (options.preview !== undefined ? !!options.preview : !eval_);
    const previewSession = previewRequested ? _createPreviewSession() : null;
    const usePreview = previewSession !== null;

    if (options.terminal && options.useColors === undefined) {
      options.useColors = shouldColorize(options.output);
    }

    // Default prompt
    if (prompt === undefined) {
      prompt = "> ";
    }

    super({
      input: options.input,
      output: options.output,
      completer: options.completer || completer,
      terminal: options.terminal,
      historySize: options.historySize,
      prompt,
    });

    if (options.handleError !== undefined) {
      validateFunction(options.handleError, "options.handleError");
    }
    this._userErrorHandler = options.handleError;
    this._lexicalNames = new SafeSet<string>();
    this._lazyBuiltinNames = new SafeSet<string>();

    // Use a real Node domain so async errors scheduled inside REPL eval
    // (such as `setImmediate(() => { throw ... })`) are routed back to this
    // REPL even after input has ended, and nested user `domain.create()`
    // calls coexist cleanly without colliding on
    // `process.setUncaughtExceptionCaptureCallback`.
    this._domain = domain.create();
    this._domain.on("error", (err: any) => {
      const result = this._handleError(err);
      if (result === "unhandled") {
        if (process.listenerCount("uncaughtException") > 0) {
          process.emit("uncaughtException", err);
        } else {
          throw err;
        }
      }
    });

    // Deprecated inputStream/outputStream properties (DEP0141)
    ObjectDefineProperty(this, "inputStream", {
      __proto__: null,
      get: () => this.input,
      set: (val: any) => {
        this.input = val;
      },
      enumerable: false,
      configurable: true,
    });
    ObjectDefineProperty(this, "outputStream", {
      __proto__: null,
      get: () => this.output,
      set: (val: any) => {
        this.output = val;
      },
      enumerable: false,
      configurable: true,
    });

    this.allowBlockingCompletions = !!options.allowBlockingCompletions;
    this.useColors = !!options.useColors;
    this._isStandalone =
      !!(options as Record<symbol, unknown>)[kStandaloneREPL];
    this.useGlobal = !!useGlobal;
    this.ignoreUndefined = !!ignoreUndefined;
    this.replMode = replMode || REPL_MODE_SLOPPY;
    this.underscoreAssigned = false;
    this.last = undefined;
    this.underscoreErrAssigned = false;
    this.lastError = undefined;
    this.breakEvalOnSigint = !!options.breakEvalOnSigint;
    this.editorMode = false;
    this[kContextId] = undefined;
    this[kLastCommandErrored] = false;
    this._initialPrompt = prompt as string;
    // Stable resource name like Node's "REPL1"/"REPL2"/... - used as the
    // filename for compiled scripts so stack traces match Node's output.
    this._resourceName = getREPLResourceName();

    if (this.breakEvalOnSigint && eval_) {
      throw new ERR_INVALID_REPL_EVAL_CONFIG();
    }

    if ((options as Record<symbol, unknown>)[kStandaloneREPL]) {
      _module.exports.repl = this;
    } else {
      SetPrototypeAdd(_replDomains, this._domain);
      _addNewListenerGuard();
      this._processListenersAttached = true;
      this.once("exit", () => {
        SetPrototypeDelete(_replDomains, this._domain);
        if (this._processListenersAttached) {
          this._processListenersAttached = false;
          _removeNewListenerGuard();
        }
      });
    }

    eval_ = eval_ || defaultEval;

    const self = this;

    // Pause taking in new input, and store the keys in a buffer.

    const pausedBuffer: any[] = [];
    let paused = false;
    function pause() {
      paused = true;
    }

    function unpause() {
      if (!paused) return;
      paused = false;

      let entry: any;
      const tmpCompletionEnabled = self.isCompletionEnabled;
      while ((entry = ArrayPrototypeShift(pausedBuffer)) !== undefined) {
        const type = entry[0];
        const payload = entry[1];
        const isCompletionEnabled = entry[2];
        switch (type) {
          case "key": {
            const d = payload[0];
            const key = payload[1];
            self.isCompletionEnabled = isCompletionEnabled;
            self._ttyWrite(d, key);
            break;
          }
          case "close":
            self.emit("exit");
            break;
        }
        if (paused) {
          break;
        }
      }
      self.isCompletionEnabled = tmpCompletionEnabled;
    }

    function defaultEval(
      code: string,
      context: any,
      _file: string,
      cb: (err: Error | null, result?: any) => void,
    ) {
      let result;
      let err: Error | null = null;
      let wrappedCmd = false;
      const input = code;

      // Empty input
      if (code === "\n") return cb(null);

      // If it looks like an object literal, wrap in parens to evaluate as an expression.
      if (isObjectLiteral(code) && isValidSyntax(code)) {
        code = `(${StringPrototypeTrim(code)})\n`;
        wrappedCmd = true;
      }

      if (err === null) {
        let script: any;
        while (true) {
          try {
            let compileCode = code;
            if (
              self.replMode === REPL_MODE_STRICT &&
              !RegExpPrototypeTest(reBlankString, compileCode)
            ) {
              compileCode = `'use strict'; void 0;\n${compileCode}`;
            }
            script = new vm.Script(compileCode, {
              filename: _file,
              importModuleDynamically:
                vm.constants.USE_MAIN_CONTEXT_DEFAULT_LOADER,
            });
          } catch (e) {
            if (wrappedCmd) {
              // Wrapped version failed, try original
              wrappedCmd = false;
              code = input;
              continue;
            }
            const error = e as Error;
            if (isRecoverableError(error, code)) {
              err = new Recoverable(error);
            } else {
              // Attach source context for compile-time SyntaxErrors so
              // _handleError can display source lines like Node.js does.
              if (
                error != null && typeof error === "object" &&
                error.name === "SyntaxError"
              ) {
                (error as any)._replSourceCode = StringPrototypeReplace(
                  input,
                  reTrailingNewline,
                  "",
                );
              }
              err = error;
            }
          }
          break;
        }

        if (err === null && script !== undefined) {
          try {
            if (self.useGlobal) {
              result = script.runInThisContext({ displayErrors: false });
            } else {
              result = script.runInContext(context, {
                displayErrors: false,
              });
            }
            _recordTopLevelLexicals(input, self._lexicalNames);
          } catch (e) {
            const activeDomain = (process as any).domain;
            if (activeDomain && activeDomain !== self._domain) {
              while (
                (process as any).domain &&
                (process as any).domain !== self._domain
              ) {
                (process as any).domain.exit();
              }
              self.clearBufferedCommand();
              activeDomain.emit("error", e);
              return;
            }
            // Runtime errors (including runtime SyntaxErrors from eval() or
            // JSON.parse()) are never recoverable and do not get source caret
            // preambles.
            err = e as Error;
          }
        }
      }

      cb(err, result);
    }

    self.eval = function REPLEval(
      code: string,
      context: any,
      file: string,
      cb: (err: Error | null, result?: any) => void,
    ) {
      eval_(code, context, file, cb);
    };

    self.clearBufferedCommand();

    function completer(text: string, cb: any) {
      const callback = self.editorMode ? self.completeOnEditorMode(cb) : cb;
      _doComplete(text, callback);
    }

    // Wire the real completer into both `this.completer` (used by readline
    // and by user code via `replServer.completer(...)`) and the local
    // `completer` reference. `super(...)` set this to the outer stub.
    if (!options.completer) {
      self.completer = completer;
    }

    function _doComplete(
      line: string,
      callback: (err: Error | null, result: [string[], string]) => void,
    ) {
      let completionGroups: string[][] = [];
      let completeOn: any;
      let filter = "";

      // Ignore left whitespace (matches Node's completion.js).
      line = StringPrototypeTrimStart(line);

      // Handle REPL commands (.break, .clear, etc.).
      const cmdMatch = RegExpPrototypeExec(reReplCommand, line);
      if (cmdMatch) {
        ArrayPrototypePush(completionGroups, ObjectKeys(self.commands));
        completeOn = cmdMatch[1];
        if (cmdMatch[1].length) {
          filter = cmdMatch[1];
        }
        completionGroupsLoaded();
        return;
      }

      // Variable declarations like `let a`, `const x`, `var foo` should
      // not produce identifier completions for the binding name.
      if (RegExpPrototypeTest(reVarDeclaration, line)) {
        callback(null, [[], line]);
        return;
      }

      // Module-name completions for `require('...` and `import('...`.
      const reqMatch = RegExpPrototypeExec(reRequire, line);
      const impMatch = reqMatch === null
        ? RegExpPrototypeExec(reImport, line)
        : null;
      const modMatch = reqMatch || impMatch;
      if (modMatch) {
        const isRequire = reqMatch !== null;
        completeOn = modMatch[1];
        filter = completeOn;
        if (self.allowBlockingCompletions) {
          const subdir = modMatch[2] || "";
          const extensions = isRequire
            ? ObjectKeys(
              (Module as any)._extensions || { ".js": 1, ".json": 1 },
            )
            : kImportExtensions;
          const indexes = ArrayPrototypeMap(
            extensions,
            (ext: string) => `index${ext}`,
          );
          if (isRequire) {
            ArrayPrototypePush(indexes, "package.json", "index");
          } else {
            ArrayPrototypePush(indexes, "package.json");
          }

          let group: string[] = [];
          let paths: string[] = [];
          if (completeOn === ".") {
            group = ["./", "../"];
          } else if (completeOn === "..") {
            group = ["../"];
          } else if (RegExpPrototypeTest(reRelativePath, completeOn)) {
            paths = [process.cwd()];
          } else {
            const modPaths = self.context?.module?.paths;
            if (ArrayIsArray(modPaths)) {
              ArrayPrototypePush(paths, ...new SafeArrayIterator(modPaths));
            } else {
              try {
                ArrayPrototypePush(
                  paths,
                  ...new SafeArrayIterator(
                    (Module as any)._nodeModulePaths(process.cwd()),
                  ),
                );
              } catch { /* ignore */ }
            }
            if (isRequire && ArrayIsArray((Module as any).globalPaths)) {
              ArrayPrototypePush(
                paths,
                ...new SafeArrayIterator((Module as any).globalPaths),
              );
            }
          }

          ArrayPrototypeForEach(paths, (rawDir: string) => {
            const dir = path.resolve(rawDir, subdir);
            const isInNodeModules = path.basename(dir) === "node_modules";
            const dirents = gracefulReaddir(dir, { withFileTypes: true }) || [];
            ArrayPrototypeForEach(dirents, (dirent: any) => {
              const name = dirent.name;
              if (
                RegExpPrototypeTest(reVersionedFileNames, name) ||
                name === ".npm"
              ) {
                return;
              }
              if (!dirent.isDirectory()) {
                const extension = path.extname(name);
                if (ArrayPrototypeIncludes(extensions, extension)) {
                  if (isRequire) {
                    const base = StringPrototypeSlice(
                      name,
                      0,
                      -extension.length,
                    );
                    if (!subdir || base !== "index") {
                      ArrayPrototypePush(group, `${subdir}${base}`);
                    }
                  } else {
                    ArrayPrototypePush(group, `${subdir}${name}`);
                  }
                }
                return;
              }
              ArrayPrototypePush(group, `${subdir}${name}/`);
              if (isRequire || (!subdir && isInNodeModules)) {
                const absolute = path.resolve(dir, name);
                const subfiles = gracefulReaddir(absolute) || [];
                if (
                  ArrayPrototypeSome(
                    subfiles,
                    (subfile: string) =>
                      ArrayPrototypeIncludes(indexes, subfile),
                  )
                ) {
                  ArrayPrototypePush(group, `${subdir}${name}`);
                }
              }
            });
          });
          if (group.length) {
            ArrayPrototypePush(completionGroups, group);
          }
        }

        const fromModule: string[] =
          ArrayIsArray((Module as any).builtinModules)
            ? (Module as any).builtinModules
            : [];
        const fromModulePublic = ArrayPrototypeFilter(
          fromModule,
          (m: string) => !StringPrototypeStartsWith(m, "_"),
        );
        const unprefixed = ArrayPrototypeFilter(
          fromModulePublic,
          (m: string) => !StringPrototypeStartsWith(m, "node:"),
        );
        const alreadyPrefixed = ArrayPrototypeFilter(
          fromModulePublic,
          (m: string) => StringPrototypeStartsWith(m, "node:"),
        );
        const knownInModule = new SafeSet(fromModule);
        const replExtras = ArrayPrototypeFilter(
          builtinModules as string[],
          (m: string) =>
            !SetPrototypeHas(knownInModule, m) &&
            !StringPrototypeStartsWith(m, "_"),
        );
        ArrayPrototypePush(completionGroups, [
          ...new SafeArrayIterator(unprefixed),
          ...new SafeArrayIterator(replExtras),
        ]);
        ArrayPrototypePush(completionGroups, [
          ...new SafeArrayIterator(
            ArrayPrototypeMap(unprefixed, (m: string) => `node:${m}`),
          ),
          ...new SafeArrayIterator(alreadyPrefixed),
        ]);
        completionGroupsLoaded();
        return;
      }

      // File/directory completions for `fs.readFileSync("...` etc.
      const fsMatch = self.allowBlockingCompletions
        ? RegExpPrototypeExec(reFsAutoComplete, line)
        : null;
      if (fsMatch !== null) {
        const res = completeFSFunctions(fsMatch);
        completionGroups = res[0];
        completeOn = res[1];
        completionGroupsLoaded();
        return;
      }

      // Parse member chains (including computed properties & literals) or
      // simple global identifier completions.
      const parsed = parseCompletionExpression(line);
      if (parsed === null) {
        callback(null, [[], undefined as any]);
        return;
      }
      completeOn = parsed.completeOn;
      filter = parsed.filter;
      const expr = parsed.expr;

      if (expr) {
        // Member expression completion (getter-safe and proxy-safe).
        const chaining = ".";
        const rootExpr = parsed.root;
        const steps = parsed.steps;

        const evalSafeInContext = (
          src: string,
        ): { ok: boolean; value: any } => {
          try {
            const script = new vm.Script(`(${src})`, { filename: "repl" });
            const val = self.useGlobal
              ? script.runInThisContext({ displayErrors: false })
              : script.runInContext(self.context, { displayErrors: false });
            return { ok: true, value: val };
          } catch {
            return { ok: false, value: undefined };
          }
        };

        const resolveObjectChain = (
          root: string,
          chainSteps: MemberStep[],
        ): { ok: boolean; value: any } => {
          // If the root is a simple identifier, verify it is not a user-defined
          // getter on self.context before evaluating it.
          if (RegExpPrototypeTest(reIdentifier, root)) {
            const ctxDesc = ObjectGetOwnPropertyDescriptor(self.context, root);
            if (
              ctxDesc !== undefined &&
              typeof ctxDesc.get === "function" &&
              !SetPrototypeHas(self._lazyBuiltinNames, root)
            ) {
              return { ok: false, value: undefined };
            }
          }
          const rootRes = evalSafeInContext(root);
          if (!rootRes.ok) return { ok: false, value: undefined };
          let cur = rootRes.value;
          for (const step of new SafeArrayIterator(chainSteps)) {
            if (cur === null || cur === undefined || isProxy(cur)) {
              return { ok: false, value: undefined };
            }
            let propName: string;
            if (step.kind === "prop") {
              propName = step.name;
            } else {
              // Bail out if the computed key expression contains potential
              // side effects (function calls, assignments, updates).
              if (_hasSideEffectSyntax(step.expr)) {
                return { ok: false, value: undefined };
              }
              // If the computed key expression itself looks like a member
              // access (e.g. `keys['foo key']`), resolve it getter-safely too.
              // Only treat it as a nested chain when the parsed expression
              // spans the entire computed key (not just a trailing operand of
              // a binary expression like `'f' + 'oo'`).
              const trimmedKey = StringPrototypeTrim(step.expr);
              const nestedKey = parseCompletionExpression(`${trimmedKey}.`);
              let keyRes: { ok: boolean; value: any };
              if (
                nestedKey !== null &&
                nestedKey.expr === trimmedKey
              ) {
                keyRes = resolveObjectChain(nestedKey.root, nestedKey.steps);
              } else {
                keyRes = evalSafeInContext(step.expr);
              }
              if (!keyRes.ok) return { ok: false, value: undefined };
              propName = String(keyRes.value);
            }
            const next = _safeGetPropertyValue(cur, propName);
            if (!next.ok) return { ok: false, value: undefined };
            cur = next.value;
          }
          if (cur !== null && cur !== undefined && isProxy(cur)) {
            return { ok: false, value: undefined };
          }
          return { ok: true, value: cur };
        };

        const resolved = resolveObjectChain(rootExpr, steps);
        const obj = resolved.ok ? resolved.value : null;
        if (obj != null && !isProxy(obj)) {
          const memberGroups: string[][] = [];
          try {
            let p;
            if (
              (typeof obj === "object" && obj !== null) ||
              typeof obj === "function"
            ) {
              ArrayPrototypePush(memberGroups, _getPropertyNames(obj));
              p = ObjectGetPrototypeOf(obj);
            } else {
              p = obj.constructor ? obj.constructor.prototype : null;
            }
            let sentinel = 5;
            while (p !== null && !isProxy(p) && sentinel-- > 0) {
              ArrayPrototypePush(memberGroups, _getPropertyNames(p));
              p = ObjectGetPrototypeOf(p);
            }
          } catch {
            // Proxy without getOwnPropertyNames
          }

          if (memberGroups.length) {
            const prefix = expr + chaining;
            for (const group of new SafeArrayIterator(memberGroups)) {
              ArrayPrototypePush(
                completionGroups,
                ArrayPrototypeMap(group, (m: string) => `${prefix}${m}`),
              );
            }
            if (filter) {
              filter = `${prefix}${filter}`;
            }
          }
        }
        completionGroupsLoaded();
      } else {
        // Global completion: keep prototype chain entries in the lowest-priority
        // group (pushed first -> appears last after unshift), then own context +
        // VM global intrinsics + lexical bindings in one unified group, then JS
        // keywords on top.
        const protoGroups: string[][] = [];
        const ownGlobalSet = new SafeSet<string>();
        const ownGlobals: string[] = [];
        const addOwn = (name: string) => {
          if (
            !SetPrototypeHas(ownGlobalSet, name) &&
            !SetPrototypeHas(_replHiddenProtoNames, name) &&
            RegExpPrototypeTest(reIdentifier, name)
          ) {
            SetPrototypeAdd(ownGlobalSet, name);
            ArrayPrototypePush(ownGlobals, name);
          }
        };

        if (self.context) {
          try {
            for (
              const name of new SafeArrayIterator(
                _getPropertyNames(self.context),
              )
            ) {
              addOwn(name);
            }
            let obj = ObjectGetPrototypeOf(self.context);
            let sentinel = 5;
            while (obj !== null && sentinel-- > 0) {
              try {
                ArrayPrototypePush(protoGroups, _getPropertyNames(obj));
              } catch {
                // ignore
              }
              obj = ObjectGetPrototypeOf(obj);
            }
          } catch {
            // ignore
          }
        }
        if (!self.useGlobal && self.context) {
          try {
            const vmGlobals = vm.runInContext(
              "Object.getOwnPropertyNames(globalThis)",
              self.context,
              { displayErrors: false },
            );
            if (ArrayIsArray(vmGlobals)) {
              for (const name of new SafeArrayIterator(vmGlobals)) {
                if (typeof name === "string") addOwn(name);
              }
            }
          } catch {
            // ignore
          }
        }
        for (const name of new SafeSetIterator(self._lexicalNames)) {
          addOwn(name);
        }

        // Push prototype groups FIRST (so unshift places them AFTER own globals).
        for (let i = protoGroups.length - 1; i >= 0; i--) {
          ArrayPrototypePush(completionGroups, protoGroups[i]);
        }
        if (ownGlobals.length > 0) {
          ArrayPrototypePush(completionGroups, ownGlobals);
        }

        // JS keywords
        if (filter !== "") {
          ArrayPrototypePush(completionGroups, [
            "async",
            "await",
            "break",
            "case",
            "catch",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "let",
            "new",
            "null",
            "return",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "with",
            "yield",
          ]);
        }

        completionGroupsLoaded();
      }

      function completionGroupsLoaded() {
        // Filter by prefix
        if (completionGroups.length && filter) {
          const lowerFilter = StringPrototypeToLowerCase(filter);
          const filtered: string[][] = [];
          for (const group of new SafeArrayIterator(completionGroups)) {
            const fg = ArrayPrototypeFilter(
              group,
              (str) =>
                StringPrototypeStartsWith(
                  StringPrototypeToLowerCase(str),
                  lowerFilter,
                ),
            );
            if (fg.length) ArrayPrototypePush(filtered, fg);
          }
          completionGroups.length = 0;
          ArrayPrototypePush(
            completionGroups,
            ...new SafeArrayIterator(filtered),
          );
        }

        // Deduplicate and collect
        const completions: string[] = [];
        const seen = new SafeSet<string>();
        SetPrototypeAdd(seen, "");

        for (const group of new SafeArrayIterator(completionGroups)) {
          ArrayPrototypeSort(group, (a, b) => (b > a ? 1 : -1));
          const prevSize = seen.size;
          for (const item of new SafeArrayIterator(group)) {
            if (!SetPrototypeHas(seen, item)) {
              ArrayPrototypeUnshift(completions, item);
              SetPrototypeAdd(seen, item);
            }
          }
          if (seen.size !== prevSize) {
            ArrayPrototypeUnshift(completions, "");
          }
        }

        if (completions.length > 0 && completions[0] === "") {
          ArrayPrototypeShift(completions);
        }

        callback(null, [completions, completeOn]);
      }
    }

    // Preview state
    let inputPreview: string | null = null;
    let completionPreview: string | null = null;
    let previewCompletionCounter = 0;
    let hasCompletions = false;
    let escaped: string | null = null;

    function _getDisplayPosHelper(str: string) {
      if (typeof self._getDisplayPos === "function") {
        return self._getDisplayPos(str);
      }
      return { rows: 0, cols: str.length };
    }

    function getPreviewPos() {
      const displayPos = _getDisplayPosHelper(
        `${self.getPrompt()}${self.line}`,
      );
      const cursorPos = self.line.length !== self.cursor
        ? (typeof self.getCursorPos === "function"
          ? self.getCursorPos()
          : { rows: 0, cols: self.getPrompt().length + self.cursor })
        : displayPos;
      return { displayPos, cursorPos };
    }

    function isCursorAtInputEnd() {
      const { cursorPos, displayPos } = getPreviewPos();
      return cursorPos.rows === displayPos.rows &&
        cursorPos.cols === displayPos.cols;
    }

    function showCompletionPreview(line: string, insertPreview = false) {
      previewCompletionCounter++;
      const count = previewCompletionCounter;

      self.completer(line, (err: any, data: any) => {
        if (count !== previewCompletionCounter) return;
        if (err) return;

        const rawCompletions = data[0];
        const completeOn = data[1];
        if (!rawCompletions || rawCompletions.length === 0) return;

        hasCompletions = true;

        const completions = ArrayPrototypeFilter(rawCompletions, Boolean);
        if (completions.length === 0) return;

        const prefix = commonPrefix(completions);
        if (prefix.length <= completeOn.length) return;

        const suffix = StringPrototypeSlice(prefix, completeOn.length);
        if (insertPreview) {
          self._insertString(suffix);
          return;
        }
        completionPreview = suffix;

        const result = self.useColors
          ? `\x1b[90m${suffix}\x1b[39m`
          : ` // ${suffix}`;

        const { cursorPos, displayPos } = getPreviewPos();
        if (self.line.length !== self.cursor) {
          _cursorTo(self.output, displayPos.cols);
          _moveCursor(self.output, 0, displayPos.rows - cursorPos.rows);
        }
        self.output.write(result);
        _cursorTo(self.output, cursorPos.cols);
        const totalLine = `${self.getPrompt()}${self.line}${suffix}`;
        const newPos = _getDisplayPosHelper(totalLine);
        const rows = newPos.rows - cursorPos.rows -
          (newPos.cols === 0 ? 1 : 0);
        if (rows > 0) _moveCursor(self.output, 0, -rows);
      });
    }

    function showPreview(showCompletion = true) {
      if (!usePreview) return;
      if (
        inputPreview !== null ||
        self[kIsMultiline] ||
        !self.isCompletionEnabled
      ) {
        return;
      }

      const line = StringPrototypeTrim(self.line);
      if (line === "") return;

      hasCompletions = false;

      // Show completion preview (inline dim suffix)
      if (showCompletion) {
        showCompletionPreview(self.line, false);
      }

      // Don't show eval preview in multiline mode
      if (self[kBufferedCommandSymbol]) return;

      // Evaluate for input preview
      let previewLine = line;
      if (
        completionPreview !== null &&
        isCursorAtInputEnd() &&
        escaped !== self.line
      ) {
        previewLine += completionPreview;
      }

      let wrapped = false;
      const evalPreviewOnce = (input: string): string | null => {
        if (
          !wrapped &&
          input[0] === "{" &&
          input[input.length - 1] !== ";" &&
          isValidSyntax(input)
        ) {
          input = `(${input})`;
          wrapped = true;
        }
        const res = previewSession!.evaluate(
          input,
          self.useGlobal ? globalThis : self.context,
          (v: unknown, isPrimitive: boolean) =>
            isPrimitive
              ? inspect(v, { colors: false, depth: 1, showHidden: false })
              : inspect(v, {
                ...self.writer.options,
                colors: false,
                depth: 1,
                compact: true,
                breakLength: Infinity,
              }),
          {
            hasCompletions,
            isStrictMode: self.replMode === REPL_MODE_STRICT ||
              _isV8StrictMode(),
          },
        );
        if (!res.ok || res.value == null) return null;
        wrapped = false;
        return res.value;
      };

      let inspected = evalPreviewOnce(previewLine);
      if (inspected === null && wrapped) {
        inspected = evalPreviewOnce(previewLine);
      }
      wrapped = false;

      if (inspected === null) return;
      if (inspected === line) return;
      if (
        inspected === "undefined" &&
        (!self.useColors || self.ignoreUndefined)
      ) {
        return;
      }

      inputPreview = inspected;

      // Limit length using visual display width (matches Node's setupPreview)
      let maxCols = MathMin((self as any).columns || 80, 250);
      if (
        inspected.length * 2 >= maxCols &&
        getStringWidth(inspected) > maxCols
      ) {
        maxCols -= 4 + (self.useColors ? 0 : 3);
        let res = "";
        for (const char of new SafeStringIterator(inspected)) {
          maxCols -= getStringWidth(char);
          if (maxCols < 0) break;
          res += char;
        }
        inspected = `${res}...`;
      }

      // Truncate at newline (e.g. error messages with line breaks)
      const nlIdx = StringPrototypeSearch(inspected, reNewlineChars);
      if (nlIdx !== -1) inspected = StringPrototypeSlice(inspected, 0, nlIdx);

      const preview = self.useColors
        ? `\x1b[90m${inspected}\x1b[39m`
        : `// ${inspected}`;

      const { cursorPos, displayPos } = getPreviewPos();
      const rows = displayPos.rows - cursorPos.rows;
      if (rows > 0) _moveCursor(self.output, 0, rows);
      self.output.write(`\n${preview}`);
      _cursorTo(self.output, cursorPos.cols);
      _moveCursor(self.output, 0, -rows - 1);
    }

    if (usePreview) {
      const originalRefresh = FunctionPrototypeBind(self._refreshLine, self);
      self._refreshLine = () => {
        inputPreview = null;
        originalRefresh();
        showPreview();
      };

      let insertCompletionPreview = true;
      const originalMoveCursor = FunctionPrototypeBind(self._moveCursor, self);
      self._moveCursor = (dx: number) => {
        const currentCursor = self.cursor;
        originalMoveCursor(dx);
        if (
          currentCursor + dx > self.line.length &&
          typeof self.completer === "function" &&
          insertCompletionPreview
        ) {
          showCompletionPreview(self.line, true);
        }
      };

      const originalClearLine = FunctionPrototypeBind(self.clearLine, self);
      self.clearLine = () => {
        insertCompletionPreview = false;
        originalClearLine();
        insertCompletionPreview = true;
      };
    }

    function clearPreview(key: any) {
      if (!usePreview) return;

      // Clear input preview
      if (inputPreview !== null) {
        const { displayPos, cursorPos } = getPreviewPos();
        const rows = displayPos.rows - cursorPos.rows + 1;
        _moveCursor(self.output, 0, rows);
        _clearLine(self.output);
        _moveCursor(self.output, 0, -rows);
        inputPreview = null;
      }

      // Clear completion preview
      if (completionPreview !== null) {
        const move = self.line.length !== self.cursor;
        let pos: any;
        let rows = 0;
        if (move) {
          pos = getPreviewPos();
          _cursorTo(self.output, pos.displayPos.cols);
          rows = pos.displayPos.rows - pos.cursorPos.rows;
          _moveCursor(self.output, 0, rows);
        }
        const totalLine = `${self.getPrompt()}${self.line}${completionPreview}`;
        const newPos = _getDisplayPosHelper(totalLine);
        if (
          newPos.rows === 0 ||
          (move && pos.displayPos.rows === newPos.rows)
        ) {
          _clearLine(self.output, 1);
        } else {
          self.output.write("\x1b[0J");
        }
        if (move) {
          _cursorTo(self.output, pos.cursorPos.cols);
          _moveCursor(self.output, 0, -rows);
        }

        // Auto-accept completion on Enter
        if (key && !key.ctrl && !key.shift) {
          if (key.name === "escape") {
            if (escaped === null && key.meta) {
              escaped = self.line;
            }
          } else if (
            (key.name === "return" || key.name === "enter") &&
            !key.meta &&
            escaped !== self.line &&
            isCursorAtInputEnd()
          ) {
            self._insertString(completionPreview);
          }
        }

        completionPreview = null;
      }

      if (escaped !== self.line) {
        escaped = null;
      }
    }

    self.resetContext();

    this.commands = ObjectCreate(null);
    defineDefaultCommands(this);

    // Figure out which "writer" function to use
    self.writer = options.writer || writer;

    if (self.writer === writer) {
      writer.options.colors = self.useColors;
    }

    function _parseREPLKeyword(
      this: REPLServer,
      keyword: string,
      rest: string,
    ): boolean {
      const cmd = this.commands[keyword];
      if (cmd) {
        FunctionPrototypeCall(cmd.action, this, rest);
        return true;
      }
      return false;
    }

    self.on("close", function emitExit() {
      if (paused) {
        ArrayPrototypePush(pausedBuffer, ["close"]);
        return;
      }
      if (previewSession !== null) {
        try {
          previewSession.close();
        } catch { /* ignore */ }
      }
      self.emit("exit");
    });

    let sawSIGINT = false;
    let sawCtrlD = false;
    self.on("SIGINT", function onSigInt() {
      const empty = self.line.length === 0;
      self.clearLine();
      _turnOffEditorMode(self);

      const cmd = self[kBufferedCommandSymbol];
      if (!(cmd && cmd.length > 0) && empty) {
        if (sawSIGINT) {
          self.close();
          sawSIGINT = false;
          return;
        }
        self.output.write(
          "(To exit, press Ctrl+C again or Ctrl+D or type .exit)\n",
        );
        sawSIGINT = true;
      } else {
        sawSIGINT = false;
      }

      self.clearBufferedCommand();
      self.lines.level = [];
      self.displayPrompt();
    });

    self.on("line", function onLine(cmd: string) {
      cmd = cmd || "";
      sawSIGINT = false;

      if (self.editorMode) {
        self[kBufferedCommandSymbol] += cmd + "\n";

        // code alignment
        const matches = self._sawKeyPress && !self[kLoadingSymbol]
          ? RegExpPrototypeExec(reLeadingWhitespace, cmd)
          : null;
        if (matches) {
          const prefix = matches[0];
          self.write(prefix);
          self.line = prefix;
          self.cursor = prefix.length;
        }
        FunctionPrototypeCall(_memory, self, cmd);
        return;
      }

      // Check REPL keywords and empty lines against a trimmed line input.
      const trimmedCmd = StringPrototypeTrim(cmd);

      if (trimmedCmd) {
        if (
          StringPrototypeCharAt(trimmedCmd, 0) === "." &&
          StringPrototypeCharAt(trimmedCmd, 1) !== "." &&
          NumberIsNaN(NumberParseFloat(trimmedCmd))
        ) {
          const matches = RegExpPrototypeExec(reReplKeyword, trimmedCmd);
          const keyword = matches?.[1];
          const rest = matches?.[2];
          if (
            keyword &&
            FunctionPrototypeCall(
                _parseREPLKeyword,
                self,
                keyword,
                rest || "",
              ) === true
          ) {
            return;
          }
          if (!self[kBufferedCommandSymbol]) {
            self.output.write("Invalid REPL keyword\n");
            finish(null);
            return;
          }
        }
      }

      const evalCmd = self[kBufferedCommandSymbol] + cmd + "\n";

      let syncFinished = false;
      let syncFinishArgs: any[] | null = null;
      let inSyncEval = true;
      self._domain.run(() => {
        self.eval(
          evalCmd,
          self.context,
          self._resourceName,
          function (...args: any[]) {
            if (inSyncEval) {
              syncFinished = true;
              syncFinishArgs = args;
            } else {
              ReflectApply(finish, undefined, args);
            }
          },
        );
      });
      inSyncEval = false;
      if (syncFinished && syncFinishArgs !== null) {
        ReflectApply(finish, undefined, syncFinishArgs);
      }

      function finish(e: Error | null, ret?: any) {
        FunctionPrototypeCall(_memory, self, cmd);

        if (
          e !== null && e !== undefined &&
          !self[kBufferedCommandSymbol] &&
          StringPrototypeStartsWith(StringPrototypeTrim(cmd), "npm ") &&
          !ObjectPrototypeIsPrototypeOf(Recoverable.prototype, e)
        ) {
          self.output.write(
            "npm should be run outside of the " +
              "Node.js REPL, in your normal shell.\n" +
              "(Press Ctrl+D to exit.)\n",
          );
          self.displayPrompt();
          return;
        }

        // If error was SyntaxError and not JSON.parse error
        if (
          ObjectPrototypeIsPrototypeOf(Recoverable.prototype, e) && !sawCtrlD
        ) {
          if (self.terminal) {
            self[kAddNewLineOnTTY]();
          } else {
            self[kBufferedCommandSymbol] += cmd + "\n";
            self.displayPrompt();
          }
          return;
        }

        if (e !== null && e !== undefined) {
          self._handleError((e as Recoverable).err || e);
          self[kLastCommandErrored] = true;
        }

        // Clear buffer if no SyntaxErrors
        self.clearBufferedCommand();
        sawCtrlD = false;

        // If we got any output - print it (if no error)
        if (
          (e === null || e === undefined) &&
          arguments.length === 2 &&
          (!self.ignoreUndefined || ret !== undefined)
        ) {
          if (!self.underscoreAssigned) {
            self.last = ret;
          }
          self.output.write(self.writer(ret) + "\n");
        }

        if (!self.closed && (e === null || e === undefined)) {
          self[kLastCommandErrored] = false;
          self.displayPrompt();
        }
      }
    });

    self.on("SIGCONT", function onSigCont() {
      if (self.editorMode) {
        self.output.write(`${self._initialPrompt}.editor\n`);
        self.output.write(
          "// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)\n",
        );
        self.output.write(`${self[kBufferedCommandSymbol]}\n`);
        self.prompt(true);
      } else {
        self.displayPrompt(true);
      }
    });

    // Wrap readline tty to enable editor mode and pausing.
    const ttyWrite = FunctionPrototypeBind(self._ttyWrite, self);

    self._ttyWrite = (d: any, key: any) => {
      key = key || {};
      if (
        paused &&
        !(self.breakEvalOnSigint && key.ctrl && key.name === "c")
      ) {
        ArrayPrototypePush(pausedBuffer, [
          "key",
          [d, key],
          self.isCompletionEnabled,
        ]);
        return;
      }
      if (!self.editorMode || !self.terminal) {
        // Before exiting, make sure to clear the line.
        if (
          key.ctrl &&
          key.name === "d" &&
          self.cursor === 0 &&
          self.line.length === 0
        ) {
          self.clearLine();
        }
        clearPreview(key);
        ttyWrite(d, key);
        const showCompletion = key.name !== "escape";
        showPreview(showCompletion);
        return;
      }

      // Editor mode
      if (key.ctrl && !key.shift) {
        switch (key.name) {
          case "d": // End editor mode
            _turnOffEditorMode(self);
            sawCtrlD = true;
            ttyWrite(d, { name: "return" });
            break;
          case "n": // Override next history item
          case "p": // Override previous history item
            break;
          default:
            ttyWrite(d, key);
        }
      } else {
        switch (key.name) {
          case "up": // Override previous history item
          case "down": // Override next history item
            break;
          case "tab":
            // Prevent double tab behavior
            self._previousKey = null;
            ttyWrite(d, key);
            break;
          default:
            ttyWrite(d, key);
        }
      }
    };

    self.displayPrompt();
  }

  setupHistory(
    historyConfig: any = undefined,
    cb?: (err: Error | null, repl: REPLServer) => void,
  ) {
    const options = typeof historyConfig === "string"
      ? { __proto__: null, filePath: historyConfig }
      : (historyConfig ?? { __proto__: null });
    if (typeof cb === "function") {
      options.onHistoryFileLoaded = cb;
    }
    this.setupHistoryManager(options);
  }

  clearBufferedCommand() {
    this[kBufferedCommandSymbol] = "";
  }

  _handleError(e: Error) {
    if (typeof this._userErrorHandler === "function") {
      const action = this._userErrorHandler(e);
      if (action === "ignore") {
        if (!this.underscoreErrAssigned) {
          this.lastError = e;
        }
        this.clearBufferedCommand();
        this.lines.level = [];
        if (!this.closed) {
          this.displayPrompt();
        }
        return "ignore";
      }
      if (action === "unhandled") {
        this.clearBufferedCommand();
        this.lines.level = [];
        if (!this.closed) {
          this.displayPrompt();
        }
        return "unhandled";
      }
      if (action !== "print") {
        throw new ERR_INVALID_STATE(
          `Invalid return value from handleError: ${String(action)}`,
        );
      }
    }

    let errStack = "";

    if (typeof e === "object" && e !== null) {
      // Check error status without triggering lazy `e.stack` getters before
      // `_prepareReplErrorStack` installs our `Error.prepareStackTrace` hook.
      const isError = isNativeError(e) ||
        ObjectPrototypeIsPrototypeOf(ErrorPrototype, e) ||
        (this._contextError !== undefined &&
          ObjectPrototypeIsPrototypeOf(this._contextError.prototype, e)) ||
        (typeof (e as any).name === "string" &&
          ObjectGetOwnPropertyDescriptor(e, "stack") !== undefined);
      if (isError) {
        if (e.name === "SyntaxError") {
          if ((e as any).stack) {
            // Remove stack trace
            errStack = StringPrototypeReplace(
              StringPrototypeReplace(
                StringPrototypeReplace(e.stack, reStackFrames, ""),
                reReplFilename,
                "",
              ),
              reReplLowerFilename,
              "",
            );

            // Deno's V8 doesn't include source context in SyntaxError stacks
            // like Node.js does. Add it if we have the source code attached.
            if ((e as any)._replSourceCode) {
              const srcLine = (e as any)._replSourceCode;
              let col = 0;
              const tokenMatch = RegExpPrototypeExec(
                reUnexpectedTokenName,
                e.message,
              );
              if (tokenMatch) {
                const idx = StringPrototypeIndexOf(srcLine, tokenMatch[1]);
                if (idx !== -1) col = idx;
              }
              const caret = StringPrototypeRepeat(" ", col) + "^";
              errStack = `${srcLine}\n${caret}\n\n${errStack}`;
            }
          }
        } else {
          // Prepare the stack via a temporary Error.prepareStackTrace hook
          // (honoring any user-defined Error.prepareStackTrace on the main
          // realm, and filtering REPL/internal frames cleanly). If the error's
          // stack was already materialized before reaching _handleError, fall
          // back to string filtering.
          const preparedViaHook = _prepareReplErrorStack(e, this._contextError);
          if (!preparedViaHook && typeof (e as any).stack === "string") {
            (e as any).stack = filterReplStack(e.stack);
          }

          // Some node-style Errors install `toString` as an own property;
          // temporarily hide it during `writer(e)` so inspect stays clean.
          const hidden: { key: string; desc: PropertyDescriptor }[] = [];
          for (const key of new SafeArrayIterator(["toString"])) {
            const desc = ObjectGetOwnPropertyDescriptor(e, key);
            if (desc) {
              ArrayPrototypePush(hidden, { key, desc });
              delete (e as any)[key];
            }
          }
          try {
            errStack = this.writer(e);
          } finally {
            for (const { key, desc } of new SafeArrayIterator(hidden)) {
              ObjectDefineProperty(e, key, { __proto__: null, ...desc });
            }
          }
        }
      }

      if (!errStack) {
        errStack = this.writer(e);
      }

      // Remove one line error braces to keep the old style in place.
      if (errStack[0] === "[") {
        if (errStack[errStack.length - 1] === "]") {
          errStack = StringPrototypeSlice(errStack, 1, -1);
        } else {
          const m = RegExpPrototypeExec(reErrorBracesWithProps, errStack);
          if (m) {
            errStack = `${m[1]} ${m[2]}`;
          }
        }
      }
    }

    if (!this.underscoreErrAssigned) {
      this.lastError = e;
    }

    if (errStack === "") {
      errStack = this.writer(e);
    }

    const lines = StringPrototypeSplit(errStack, reLineSplit);
    let matched = false;

    errStack = "";
    ArrayPrototypeForEach(lines, (line: string) => {
      if (
        !matched &&
        RegExpPrototypeTest(reErrorName, line)
      ) {
        errStack += writer.options.breakLength >= line.length
          ? `Uncaught ${line}`
          : `Uncaught:\n${line}`;
        matched = true;
      } else {
        errStack += line;
      }
    });
    if (!matched) {
      const ln = lines.length === 1 ? " " : ":\n";
      errStack = `Uncaught${ln}${errStack}`;
    }
    // Normalize line endings.
    errStack += StringPrototypeEndsWith(errStack, "\n") ? "" : "\n";
    this.output.write(errStack);
    this.clearBufferedCommand();
    this.lines.level = [];
    if (!this.closed) {
      this.displayPrompt();
    }
  }

  close() {
    if (this.closed || this._closing) return;
    if (
      this.terminal &&
      this.historyManager?.isFlushing &&
      !this._closingOnFlush
    ) {
      this._closingOnFlush = true;
      this.once("flushHistory", () => this.close());
      return;
    }
    if (
      this.terminal &&
      this.historyManager?.hasOpenHandle &&
      !this._historyHandleClosed
    ) {
      this._historyHandleClosed = true;
      PromisePrototypeThen(
        this.historyManager.closeHandle(),
        () => this.close(),
      );
      return;
    }
    this._closing = true;
    // Drop the `newListener` guard synchronously so user code can register
    // its own `uncaughtException` listener on the closed REPL (matches
    // Node, which removes the guard via 'exit'). The capture-callback
    // hook stays installed so async errors that were already pending in
    // the user's REPL eval still flow through `_handleError` to the REPL
    // output stream.
    if (this._processListenersAttached) {
      this._processListenersAttached = false;
      _removeNewListenerGuard();
    }
    const self = this;
    process.nextTick(() => {
      try {
        // @ts-ignore - calling parent close
        FunctionPrototypeCall(Interface.prototype.close, self);
      } catch {
        // May fail if input stream already destroyed
      }
      self._closing = false;
    });
  }

  createContext() {
    let context: any;
    if (this.useGlobal) {
      context = globalThis;
      this._contextError = MainContextError;
    } else {
      context = vm.createContext();
      try {
        this._contextError = vm.runInContext("Error", context, {
          displayErrors: false,
        });
      } catch {
        this._contextError = undefined;
      }
      // Match Node: copy non-builtin own properties from globalThis into the
      // new context so user-defined globals are visible at REPL start.
      const builtinNames = new SafeSet(
        (vm as any).runInNewContext?.(
          "Object.getOwnPropertyNames(globalThis)",
        ) ?? [],
      );
      for (
        const name of new SafeArrayIterator(
          ObjectGetOwnPropertyNames(globalThis),
        )
      ) {
        if (SetPrototypeHas(builtinNames, name)) continue;
        try {
          const desc = ObjectGetOwnPropertyDescriptor(globalThis, name);
          if (desc) {
            ObjectDefineProperty(context, name, {
              __proto__: null,
              ...desc,
            });
          }
        } catch {
          // Non-configurable / non-writable props just get skipped.
        }
      }
      context.global = context;
      let _console;
      try {
        _console = new Console(this.output);
      } catch {
        _console = console;
      }
      ObjectDefineProperty(context, "console", {
        __proto__: null,
        configurable: true,
        writable: true,
        value: _console,
      });
    }

    // Set up module and require in the context matching Node's `<repl>`
    // module so relative requires do not search `node_modules` and
    // `err.requireStack` reports `['<repl>']`.
    const replModule = new (Module as any)("<repl>");
    try {
      replModule.paths = (Module as any)._nodeModulePaths(process.cwd());
    } catch {
      replModule.paths = [];
    }
    const replRequire: any = FunctionPrototypeBind(
      replModule.require,
      replModule,
    );
    replRequire.resolve = (request: string, options?: any) =>
      (Module as any)._resolveFilename(request, replModule, false, options);
    replRequire.resolve.paths = (request: string) =>
      (Module as any)._resolveLookupPaths(request, replModule);
    replRequire.main = (process as any).mainModule;
    replRequire.extensions = (Module as any)._extensions;
    replRequire.cache = (Module as any)._cache;

    ObjectDefineProperty(context, "require", {
      __proto__: null,
      configurable: true,
      writable: true,
      value: replRequire,
    });

    ObjectDefineProperty(context, "module", {
      __proto__: null,
      configurable: true,
      writable: true,
      value: replModule,
    });

    // Mirror Node's addBuiltinLibsToObject: expose each non-underscored,
    // non-slashed builtin module as a lazy getter on the REPL context. This
    // is what makes `util.inspect(...)` work in the REPL without requiring
    // an explicit `require('util')`.
    this._lazyBuiltinNames = new SafeSet<string>();
    const ctxRequire = (context as any).require;
    if (typeof ctxRequire === "function") {
      for (const name of new SafeArrayIterator(builtinModules)) {
        if (
          name[0] === "_" || StringPrototypeIncludes(name, "/") ||
          ObjectPrototypeHasOwnProperty(context, name)
        ) {
          continue;
        }
        const setReal = (val: unknown) => {
          SetPrototypeDelete(this._lazyBuiltinNames, name);
          delete (context as any)[name];
          (context as any)[name] = val;
        };
        try {
          ObjectDefineProperty(context, name, {
            __proto__: null,
            get: () => {
              try {
                const mod = ctxRequire(name);
                SetPrototypeDelete(this._lazyBuiltinNames, name);
                ObjectDefineProperty(context, name, {
                  __proto__: null,
                  configurable: true,
                  writable: true,
                  value: mod,
                });
                return mod;
              } catch {
                return undefined;
              }
            },
            set: setReal,
            configurable: true,
            enumerable: false,
          });
          SetPrototypeAdd(this._lazyBuiltinNames, name);
        } catch {
          // Property may already be non-configurable; skip silently.
        }
      }
    }

    return context;
  }

  resetContext() {
    this._lexicalNames = new SafeSet<string>();
    this.context = this.createContext();
    this.underscoreAssigned = false;
    this.underscoreErrAssigned = false;
    this.lines = [];
    this.lines.level = [];

    ObjectDefineProperty(this.context, "_", {
      __proto__: null,
      configurable: true,
      get: () => this.last,
      set: (value) => {
        this.last = value;
        if (!this.underscoreAssigned) {
          this.underscoreAssigned = true;
          this.output.write("Expression assignment to _ now disabled.\n");
        }
      },
    });

    ObjectDefineProperty(this.context, "_error", {
      __proto__: null,
      configurable: true,
      get: () => this.lastError,
      set: (value) => {
        this.lastError = value;
        if (!this.underscoreErrAssigned) {
          this.underscoreErrAssigned = true;
          this.output.write(
            "Expression assignment to _error now disabled.\n",
          );
        }
      },
    });

    // Allow REPL extensions to extend the new context
    this.emit("reset", this.context);
  }

  displayPrompt(preserveCursor?: boolean) {
    let prompt = this._initialPrompt;
    if (this[kBufferedCommandSymbol].length) {
      prompt = kMultilinePrompt;
    }

    super.setPrompt(prompt);
    this.prompt(preserveCursor);
  }

  setPrompt(prompt: string) {
    this._initialPrompt = prompt;
    super.setPrompt(prompt);
  }

  complete(...args: any[]) {
    ReflectApply(this.completer, this, args);
  }

  completeOnEditorMode(callback: any) {
    return (err: Error | null, results: any) => {
      if (err) return callback(err);

      const completions = results[0];
      const completeOn = results[1] ?? "";
      let result = ArrayPrototypeFilter(completions, Boolean);

      if (completeOn && result.length !== 0) {
        result = [commonPrefix(result)];
      }

      callback(null, [result, completeOn]);
    };
  }

  defineCommand(
    keyword: string,
    cmd: REPLCommand | ((this: REPLServer, ...args: unknown[]) => void),
  ) {
    if (typeof cmd === "function") {
      cmd = { action: cmd };
    } else {
      validateFunction(cmd.action, "cmd.action");
    }
    this.commands[keyword] = cmd;
  }
}

function completer(this: REPLServer, _text: string, cb: any) {
  cb(null, [[], _text]);
}

export function start(
  prompt?: any,
  source?: any,
  eval_?: any,
  useGlobal?: boolean,
  ignoreUndefined?: boolean,
  replMode?: symbol,
) {
  return new REPLServer(
    prompt,
    source,
    eval_,
    useGlobal,
    ignoreUndefined,
    replMode,
  );
}

export const builtinModules = [
  "assert",
  "async_hooks",
  "buffer",
  "child_process",
  "cluster",
  "console",
  "constants",
  "crypto",
  "dgram",
  "diagnostics_channel",
  "dns",
  "domain",
  "events",
  "fs",
  "http",
  "http2",
  "https",
  "inspector",
  "module",
  "net",
  "os",
  "path",
  "perf_hooks",
  "process",
  "punycode",
  "querystring",
  "readline",
  "repl",
  "stream",
  "string_decoder",
  "sys",
  "timers",
  "tls",
  "trace_events",
  "tty",
  "url",
  "util",
  "v8",
  "vm",
  "wasi",
  "worker_threads",
  "zlib",
];

export const _builtinLibs = builtinModules;

// Module-level reference for standalone REPL tracking
const _module = { exports: {} as Record<string, unknown> };

export default {
  REPLServer,
  builtinModules,
  _builtinLibs,
  start,
  writer,
  REPL_MODE_SLOPPY,
  REPL_MODE_STRICT,
  Recoverable,
};
