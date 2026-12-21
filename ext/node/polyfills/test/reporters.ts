// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  ArrayPrototypeFilter,
  ArrayPrototypeJoin,
  ArrayPrototypeMap,
  ArrayPrototypePop,
  ArrayPrototypePush,
  ArrayPrototypeShift,
  ArrayPrototypeSlice,
  ArrayPrototypeSome,
  ArrayPrototypeSort,
  ArrayPrototypeUnshift,
  Date,
  DateNow,
  DatePrototypeToISOString,
  DatePrototypeToLocaleString,
  ErrorPrototype,
  MathMax,
  NumberPrototypeToFixed,
  ObjectAssign,
  ObjectEntries,
  ObjectPrototypeIsPrototypeOf,
  ReflectConstruct,
  ReflectHas,
  RegExpPrototypeSymbolReplace,
  RegExpPrototypeSymbolSplit,
  SafeArrayIterator,
  SafeRegExp,
  SafeSet,
  String,
  StringPrototypeRepeat,
  StringPrototypeTrim,
  SymbolAsyncIterator,
} = primordials;

const {
  inspect,
  stripVTControlCharacters,
} = core.loadExtScript("ext:deno_node/internal/util/inspect.mjs");
const { shouldColorize } = core.loadExtScript(
  "ext:deno_node/internal/util/colorize.mjs",
);
const {
  tapEscape,
  tapIndent,
} = core.loadExtScript("ext:deno_node/internal/test/reporters.ts");

const kLineBreakRegExp = new SafeRegExp(/\r?\n/);
const kInvalidXMLChars = new SafeRegExp(
  /[^\t\n\r\x20-\uD7FF\uE000-\uFFFD\u{10000}-\u{10FFFF}]/gu,
);
const kAmpRegExp = new SafeRegExp(/&/g);
const kLtRegExp = new SafeRegExp(/</g);
const kNewlineRegExp = new SafeRegExp(/\n/g);
const kQuoteRegExp = new SafeRegExp(/"/g);
const kDoubleDashRegExp = new SafeRegExp(/--/g);
const kSubtestsFailed = "subtestsFailed";

const reporterUnicodeSymbolMap = {
  __proto__: null,
  "test:fail": "\u2716 ",
  "test:pass": "\u2714 ",
  "test:diagnostic": "\u2139 ",
  "test:log": "\u2139 ",
  "test:coverage": "\u2139 ",
  "arrow:right": "\u25B6 ",
  "hyphen:minus": "\uFE63 ",
  "warning:alert": "\u26A0 ",
};

function getColors() {
  const colorize = shouldColorize(globalThis.process?.stdout);
  if (colorize) {
    return {
      __proto__: null,
      blue: "\u001b[34m",
      green: "\u001b[32m",
      white: "\u001b[39m",
      yellow: "\u001b[33m",
      red: "\u001b[31m",
      gray: "\u001b[90m",
      reset: "\u001b[0m",
      hasColors: true,
    };
  }
  return {
    __proto__: null,
    blue: "",
    green: "",
    white: "",
    yellow: "",
    red: "",
    gray: "",
    reset: "",
    hasColors: false,
  };
}

let _Transform = null;
function getTransform() {
  if (_Transform === null) {
    _Transform = core.loadExtScript(
      "ext:deno_node/internal/streams/transform.js",
    ).Transform;
  }
  return _Transform;
}

function getCoverageModule() {
  return core.loadExtScript("ext:deno_node/internal/test/coverage.ts");
}

function specIndent(nesting) {
  return StringPrototypeRepeat("  ", nesting || 0);
}

function formatSpecError(error, indent, colors) {
  const err = error?.code === "ERR_TEST_FAILURE" ? error.cause : error;
  const inspected = inspect(err, {
    __proto__: null,
    colors: colors.hasColors,
    breakLength: Infinity,
  });
  const message = ArrayPrototypeJoin(
    RegExpPrototypeSymbolSplit(kLineBreakRegExp, inspected),
    `\n${indent}  `,
  );
  return `\n${indent}  ${message}\n`;
}

function formatTestReport(
  colors,
  type,
  data,
  showErrorDetails = true,
  prefix = "",
  indent = "",
) {
  let color = type === "test:fail"
    ? colors.red
    : type === "test:pass"
    ? colors.green
    : colors.white;
  let symbol = reporterUnicodeSymbolMap[type] ?? " ";
  const { skip, todo, expectFailure } = data;
  const durationMs = data.details?.duration_ms
    ? ` ${colors.gray}(${data.details.duration_ms}ms)${colors.white}`
    : "";
  const replayed = data.details?.passed_on_attempt !== undefined
    ? ` ${colors.gray}(passed on attempt ${data.details.passed_on_attempt})${colors.white}`
    : "";
  let title = `${data.name}${durationMs}${replayed}`;

  if (skip !== undefined) {
    title += ` # ${typeof skip === "string" && skip.length ? skip : "SKIP"}`;
    color = colors.gray;
    symbol = reporterUnicodeSymbolMap["hyphen:minus"];
  } else if (todo !== undefined) {
    title += ` # ${typeof todo === "string" && todo.length ? todo : "TODO"}`;
    if (type === "test:fail") {
      color = colors.yellow;
      symbol = reporterUnicodeSymbolMap["warning:alert"];
    }
  } else if (expectFailure !== undefined) {
    title += " # EXPECTED FAILURE";
  }

  const err = showErrorDetails && data.details?.error
    ? formatSpecError(data.details.error, indent, colors)
    : "";

  return `${prefix}${indent}${color}${symbol}${title}${colors.white}${err}`;
}

function tapJsToYaml(indent, name, value, seen) {
  if (value === undefined) return "";
  const prefix = `${indent}  ${name}:`;
  if (value === null) return `${prefix} ~\n`;
  if (typeof value !== "object") {
    if (typeof value !== "string") {
      return `${prefix} ${
        inspect(value, {
          __proto__: null,
          colors: false,
          breakLength: Infinity,
        })
      }\n`;
    }
    const lines = RegExpPrototypeSymbolSplit(kLineBreakRegExp, value);
    if (lines.length === 1) {
      return `${prefix} ${
        inspect(value, {
          __proto__: null,
          colors: false,
          breakLength: Infinity,
        })
      }\n`;
    }
    let str = `${prefix} |-\n`;
    for (let i = 0; i < lines.length; i++) {
      str += `${indent}    ${lines[i]}\n`;
    }
    return str;
  }
  if (seen.has(value)) return "";
  seen.add(value);
  let res = "";
  if (
    ObjectPrototypeIsPrototypeOf(ErrorPrototype, value) ||
    (typeof value.message === "string" && ReflectHas(value, "stack"))
  ) {
    res += tapJsToYaml(indent, "error", value.message, seen);
    if (value.code !== undefined) {
      res += tapJsToYaml(indent, "code", value.code, seen);
    }
    if (value.name !== undefined) {
      res += tapJsToYaml(indent, "name", value.name, seen);
    }
    if (value.failureType !== undefined) {
      res += tapJsToYaml(indent, "failureType", value.failureType, seen);
    }
    if (typeof value.stack === "string") {
      res += tapJsToYaml(indent, "stack", value.stack, seen);
    }
    return res;
  }
  return `${prefix} ${
    inspect(value, { __proto__: null, colors: false, breakLength: Infinity })
  }\n`;
}

function reportTapDetails(nesting, details, location) {
  const indent = tapIndent(nesting || 0);
  let out = `${indent}  ---\n`;
  if (details !== undefined && details !== null) {
    out += tapJsToYaml(
      indent,
      "duration_ms",
      details.duration_ms,
      new SafeSet(),
    );
    out += tapJsToYaml(indent, "type", details.type, new SafeSet());
  }
  if (location) {
    out += tapJsToYaml(indent, "location", location, new SafeSet());
  }
  if (details?.error !== undefined) {
    out += tapJsToYaml(indent, null, details.error, new SafeSet());
  }
  out += `${indent}  ...\n`;
  return out;
}

function reportTest(status, data) {
  const nesting = data.nesting || 0;
  let line = `${tapIndent(nesting)}${status} ${data.testNumber ?? ""}`;
  if (data.name) {
    line += ` ${tapEscape(`- ${data.name}`)}`;
  }
  if (data.skip !== undefined) {
    line += ` # SKIP${
      typeof data.skip === "string" && data.skip.length
        ? ` ${tapEscape(data.skip)}`
        : ""
    }`;
  } else if (data.todo !== undefined) {
    line += ` # TODO${
      typeof data.todo === "string" && data.todo.length
        ? ` ${tapEscape(data.todo)}`
        : ""
    }`;
  } else if (data.expectFailure !== undefined) {
    line += ` # EXPECTED FAILURE${
      typeof data.expectFailure === "string"
        ? ` ${tapEscape(data.expectFailure)}`
        : ""
    }`;
  }
  return `${line}\n`;
}

async function* tap(source) {
  yield "TAP version 13\n";
  const tapIterator = source[SymbolAsyncIterator]();
  while (true) {
    // deno-lint-ignore deno-internal/prefer-primordials
    const { done, value: event } = await tapIterator.next();
    if (done) break;
    const { type, data } = event;
    switch (type) {
      case "test:plan":
        yield `${tapIndent(data.nesting)}1..${data.count}\n`;
        break;
      case "test:start":
        yield `${tapIndent(data.nesting)}# Subtest: ${tapEscape(data.name)}\n`;
        break;
      case "test:pass":
        yield reportTest("ok", data);
        yield reportTapDetails(data.nesting, data.details, null);
        break;
      case "test:fail": {
        yield reportTest("not ok", data);
        const location = data.file
          ? `${data.file}:${data.line}:${data.column}`
          : null;
        yield reportTapDetails(data.nesting, data.details, location);
        break;
      }
      case "test:diagnostic":
      case "test:log":
        yield `${tapIndent(data.nesting)}# ${tapEscape(data.message)}\n`;
        break;
      case "test:stdout":
      case "test:stderr": {
        const lines = RegExpPrototypeSymbolSplit(
          kLineBreakRegExp,
          String(data.message ?? data),
        );
        for (let i = 0; i < lines.length; i++) {
          if (lines[i].length === 0) continue;
          yield `# ${tapEscape(lines[i])}\n`;
        }
        break;
      }
      case "test:coverage":
        yield getCoverageModule().getCoverageReport(
          tapIndent(data.nesting || 0),
          data.summary,
          "# ",
          "",
          {},
        );
        break;
    }
  }
}

function dotLineLength() {
  return MathMax(globalThis.process?.stdout?.columns ?? 20, 20);
}

async function* dot(source) {
  const colors = getColors();
  let count = 0;
  let columns = dotLineLength();
  const failedTests = [];
  const diagnostics = [];
  let coverage;
  const dotIterator = source[SymbolAsyncIterator]();
  while (true) {
    // deno-lint-ignore deno-internal/prefer-primordials
    const { done, value } = await dotIterator.next();
    if (done) break;
    const { type, data } = value;
    if (type === "test:pass") {
      yield `${colors.green}.${colors.reset}`;
    }
    if (type === "test:fail") {
      yield `${colors.red}X${colors.reset}`;
      ArrayPrototypePush(failedTests, data);
    }
    if ((type === "test:fail" || type === "test:pass") && ++count === columns) {
      yield "\n";
      columns = dotLineLength();
      count = 0;
    }
    if (type === "test:diagnostic" && data.level === "error") {
      ArrayPrototypePush(diagnostics, data);
    }
    if (type === "test:coverage") {
      coverage = data;
    }
  }
  yield "\n";
  if (diagnostics.length > 0) {
    for (const diagnostic of new SafeArrayIterator(diagnostics)) {
      const color = diagnostic.level === "error"
        ? colors.red
        : diagnostic.level === "warn"
        ? colors.yellow
        : colors.blue;
      yield `${color}${
        reporterUnicodeSymbolMap["test:diagnostic"]
      }${diagnostic.message}${colors.white}\n`;
    }
    if (coverage) {
      yield getCoverageModule().getCoverageReport(
        "",
        coverage.summary,
        reporterUnicodeSymbolMap["test:coverage"],
        colors.blue,
        colors,
      );
    }
  }
  if (failedTests.length > 0) {
    yield `\n${colors.red}Failed tests:${colors.white}\n\n`;
    for (const test of new SafeArrayIterator(failedTests)) {
      yield formatTestReport(colors, "test:fail", test);
    }
  }
}

function junitSanitize(s = "") {
  return RegExpPrototypeSymbolReplace(
    kInvalidXMLChars,
    stripVTControlCharacters(s),
    "\uFFFD",
  );
}

function junitEscapeContent(s = "") {
  return RegExpPrototypeSymbolReplace(
    kLtRegExp,
    RegExpPrototypeSymbolReplace(kAmpRegExp, junitSanitize(s), "&amp;"),
    "&lt;",
  );
}

function junitEscapeAttribute(s = "") {
  return RegExpPrototypeSymbolReplace(
    kQuoteRegExp,
    RegExpPrototypeSymbolReplace(
      kNewlineRegExp,
      junitEscapeContent(s),
      "&#10;",
    ),
    "&quot;",
  );
}

function junitEscapeComment(s = "") {
  return RegExpPrototypeSymbolReplace(
    kDoubleDashRegExp,
    junitSanitize(s),
    "&#45;&#45;",
  );
}

function junitTreeToXML(tree) {
  if (typeof tree === "string") {
    return `${junitEscapeContent(tree)}\n`;
  }
  const { tag, attrs, nesting, children, comment } = tree;
  const indent = StringPrototypeRepeat("\t", (nesting || 0) + 1);
  if (comment != null) {
    return `${indent}<!-- ${junitEscapeComment(comment)} -->\n`;
  }
  const attrsString = ArrayPrototypeJoin(
    ArrayPrototypeMap(
      ObjectEntries(attrs),
      ({ 0: key, 1: value }) =>
        `${key}="${junitEscapeAttribute(String(value))}"`,
    ),
    " ",
  );
  if (!children?.length) {
    return `${indent}<${tag} ${attrsString}/>\n`;
  }
  let childrenString = "";
  for (const child of new SafeArrayIterator(children)) {
    childrenString += junitTreeToXML(child);
  }
  return `${indent}<${tag} ${attrsString}>\n${childrenString}${indent}</${tag}>\n`;
}

function junitIsFailure(node) {
  return (node?.children &&
    ArrayPrototypeSome(node.children, (c) => c.tag === "failure")) ||
    node?.attrs?.failures;
}

function junitIsSkipped(node) {
  return (node?.children &&
    ArrayPrototypeSome(node.children, (c) => c.tag === "skipped")) ||
    node?.attrs?.skipped;
}

function junitHostname() {
  try {
    return core.loadExtScript("ext:deno_node/os.ts").hostname();
  } catch {
    return "";
  }
}

function junitSetSuiteAttrs(node, tests) {
  node.tag = "testsuite";
  node.attrs.disabled = 0;
  node.attrs.errors = 0;
  node.attrs.tests = tests;
  node.attrs.failures = ArrayPrototypeFilter(node.children, junitIsFailure)
    .length;
  node.attrs.skipped = ArrayPrototypeFilter(node.children, junitIsSkipped)
    .length;
}

function junitCloseIncomplete(node, host) {
  const tests = ArrayPrototypeFilter(
    node.children,
    (c) => c.comment == null,
  ).length;
  if (tests > 0) {
    junitSetSuiteAttrs(node, tests);
    node.attrs.hostname = host;
    return;
  }
  const message = "test did not report a result";
  node.tag = "testcase";
  node.attrs.classname = "test";
  node.attrs.failure = message;
  ArrayPrototypePush(node.children, {
    __proto__: null,
    nesting: (node.nesting || 0) + 1,
    tag: "failure",
    attrs: { __proto__: null, type: "incomplete", message },
  });
}

async function* junit(source) {
  const host = junitHostname();
  yield '<?xml version="1.0" encoding="utf-8"?>\n';
  yield "<testsuites>\n";
  let currentSuite = null;
  const roots = [];

  function closeUnfinished(nesting) {
    while (currentSuite != null && currentSuite.nesting >= nesting) {
      junitCloseIncomplete(currentSuite, host);
      currentSuite = currentSuite.parent;
    }
  }

  function startTest(event) {
    closeUnfinished(event.data.nesting);
    const originalSuite = currentSuite;
    currentSuite = {
      __proto__: null,
      attrs: { __proto__: null, name: event.data.name },
      nesting: event.data.nesting,
      parent: currentSuite,
      children: [],
    };
    if (originalSuite?.children) {
      ArrayPrototypePush(originalSuite.children, currentSuite);
    }
    if (!currentSuite.parent) {
      ArrayPrototypePush(roots, currentSuite);
    }
  }

  const junitIterator = source[SymbolAsyncIterator]();
  while (true) {
    // deno-lint-ignore deno-internal/prefer-primordials
    const { done, value: event } = await junitIterator.next();
    if (done) break;
    switch (event.type) {
      case "test:start":
        startTest(event);
        break;
      case "test:pass":
      case "test:fail": {
        closeUnfinished(event.data.nesting + 1);
        if (
          currentSuite == null ||
          currentSuite.attrs.name !== event.data.name ||
          currentSuite.nesting !== event.data.nesting
        ) {
          startTest(event);
        }
        const currentTest = currentSuite;
        if (currentSuite?.nesting === event.data.nesting) {
          currentSuite = currentSuite.parent;
        }
        const durationMs = event.data.details?.duration_ms ?? 0;
        currentTest.attrs.time = NumberPrototypeToFixed(durationMs / 1000, 6);
        const nonCommentChildren = ArrayPrototypeFilter(
          currentTest.children,
          (c) => c.comment == null,
        );
        if (nonCommentChildren.length > 0) {
          junitSetSuiteAttrs(currentTest, nonCommentChildren.length);
          currentTest.attrs.timestamp = DatePrototypeToISOString(
            new Date(DateNow() - durationMs),
          );
          currentTest.attrs.hostname = host;
        } else {
          currentTest.tag = "testcase";
          currentTest.attrs.classname = event.data.classname ?? "test";
          if (event.data.file) {
            currentTest.attrs.file = event.data.file;
          }
          if (event.data.skip) {
            ArrayPrototypePush(currentTest.children, {
              __proto__: null,
              nesting: event.data.nesting + 1,
              tag: "skipped",
              attrs: {
                __proto__: null,
                type: "skipped",
                message: event.data.skip,
              },
            });
          }
          if (event.data.todo) {
            ArrayPrototypePush(currentTest.children, {
              __proto__: null,
              nesting: event.data.nesting + 1,
              tag: "skipped",
              attrs: {
                __proto__: null,
                type: "todo",
                message: event.data.todo,
              },
            });
          }
          if (event.type === "test:fail") {
            const error = event.data.details?.error;
            const message = typeof error?.message === "string"
              ? StringPrototypeTrim(error.message)
              : "";
            ArrayPrototypePush(currentTest.children, {
              __proto__: null,
              nesting: event.data.nesting + 1,
              tag: "failure",
              attrs: {
                __proto__: null,
                type: error?.failureType || error?.code,
                message,
              },
              children: [
                inspect(error, {
                  __proto__: null,
                  colors: false,
                  breakLength: Infinity,
                }),
              ],
            });
            currentTest.failures = 1;
          }
        }
        break;
      }
      case "test:diagnostic":
      case "test:log": {
        const parent = currentSuite?.children ?? roots;
        ArrayPrototypePush(parent, {
          __proto__: null,
          nesting: event.data.nesting,
          comment: event.data.message,
        });
        break;
      }
      default:
        break;
    }
  }
  closeUnfinished(0);
  for (const suite of new SafeArrayIterator(roots)) {
    yield junitTreeToXML(suite);
  }
  yield "</testsuites>\n";
}

class SpecReporter extends getTransform() {
  #stack = [];
  #reported = [];
  #failedTests = [];
  #cwd = "";
  #colors;

  constructor(options = undefined) {
    super(ObjectAssign({ __proto__: null, writableObjectMode: true }, options));
    this.#colors = getColors();
    try {
      this.#cwd = globalThis.process?.cwd() ?? "";
    } catch {
      this.#cwd = "";
    }
  }

  #formatFailedTestResults() {
    if (this.#failedTests.length === 0) return "";
    const c = this.#colors;
    const path = globalThis.process?.getBuiltinModule?.("node:path");
    const results = [
      `\n${c.red}${
        reporterUnicodeSymbolMap["test:fail"]
      }failing tests:${c.white}\n`,
    ];
    for (let i = 0; i < this.#failedTests.length; i++) {
      const test = this.#failedTests[i];
      const formattedErr = formatTestReport(c, "test:fail", test);
      if (test.file) {
        const relPath = path && this.#cwd
          ? path.relative(this.#cwd, test.file)
          : test.file;
        ArrayPrototypePush(
          results,
          `test at ${relPath}:${test.line}:${test.column}`,
        );
      }
      ArrayPrototypePush(results, formattedErr);
    }
    this.#failedTests = [];
    return ArrayPrototypeJoin(results, "\n");
  }

  #handleTestReportEvent(type, data) {
    ArrayPrototypeShift(this.#stack);
    let prefix = "";
    while (this.#stack.length) {
      const parent = ArrayPrototypePop(this.#stack);
      const msg = parent.data;
      ArrayPrototypeUnshift(this.#reported, msg);
      prefix += `${specIndent(msg.nesting)}${
        reporterUnicodeSymbolMap["arrow:right"]
      }${msg.name}\n`;
    }
    const indentation = specIndent(data.nesting);
    return `${
      formatTestReport(this.#colors, type, data, false, prefix, indentation)
    }\n`;
  }

  #handleEvent({ type, data }) {
    const c = this.#colors;
    switch (type) {
      case "test:fail":
        if (data?.details?.error?.failureType !== kSubtestsFailed) {
          ArrayPrototypePush(this.#failedTests, data);
        }
        return this.#handleTestReportEvent(type, data);
      case "test:pass":
        return this.#handleTestReportEvent(type, data);
      case "test:start":
        ArrayPrototypeUnshift(this.#stack, { __proto__: null, data, type });
        break;
      case "test:stderr":
      case "test:stdout":
        return data.message;
      case "test:diagnostic":
      case "test:log": {
        const level = data?.level;
        const diagnosticColor = level === "error"
          ? c.red
          : level === "warn"
          ? c.yellow
          : c.blue;
        return `${diagnosticColor}${specIndent(data?.nesting)}${
          reporterUnicodeSymbolMap[type]
        }${data?.message}${c.white}\n`;
      }
      case "test:coverage":
        return getCoverageModule().getCoverageReport(
          specIndent(data?.nesting),
          data.summary,
          reporterUnicodeSymbolMap["test:coverage"],
          c.blue,
          c,
        );
      case "test:summary":
        if (data?.file === undefined) {
          return this.#formatFailedTestResults();
        }
        break;
      case "test:watch:restarted":
        return `\nRestarted at ${DatePrototypeToLocaleString(new Date())}\n`;
      case "test:interrupted": {
        const tests = data?.tests ?? [];
        if (tests.length === 0) return "";
        const path = globalThis.process?.getBuiltinModule?.("node:path");
        const results = [`\n${c.yellow}Interrupted while running:${c.white}\n`];
        for (let i = 0; i < tests.length; i++) {
          const test = tests[i];
          let msg = `${specIndent(test.nesting)}${
            reporterUnicodeSymbolMap["warning:alert"]
          }${test.name}`;
          if (test.file) {
            const relPath = path && this.#cwd
              ? path.relative(this.#cwd, test.file)
              : test.file;
            msg +=
              ` ${c.gray}(${relPath}:${test.line}:${test.column})${c.white}`;
          }
          ArrayPrototypePush(results, msg);
        }
        return `${ArrayPrototypeJoin(results, "\n")}\n`;
      }
    }
  }

  _transform(event, _encoding, callback) {
    try {
      callback(null, this.#handleEvent(event));
    } catch (err) {
      callback(err);
    }
  }

  _flush(callback) {
    try {
      callback(null, this.#formatFailedTestResults());
    } catch (err) {
      callback(err);
    }
  }
}

class LcovReporter extends getTransform() {
  constructor(options = undefined) {
    super(ObjectAssign({ __proto__: null, writableObjectMode: true }, options));
  }

  // Node's `lib/internal/test_runner/reporter/lcov.js`.
  _transform(event, _encoding, callback) {
    if (event.type !== "test:coverage") {
      return callback(null);
    }
    let lcov = "";
    lcov += "TN:\n";
    const {
      data: {
        summary: { workingDirectory },
      },
    } = event;
    try {
      for (let i = 0; i < event.data.summary.files.length; i++) {
        const file = event.data.summary.files[i];
        lcov += `SF:${
          globalThis.process.getBuiltinModule("node:path").relative(
            workingDirectory,
            file.path,
          )
        }\n`;
        let fnda = "";
        for (let j = 0; j < file.functions.length; j++) {
          const func = file.functions[j];
          const name = func.name || `anonymous_${j}`;
          lcov += `FN:${func.line},${name}\n`;
          fnda += `FNDA:${func.count},${name}\n`;
        }
        lcov += fnda;
        lcov += `FNF:${file.totalFunctionCount}\n`;
        lcov += `FNH:${file.coveredFunctionCount}\n`;
        for (let j = 0; j < file.branches.length; j++) {
          lcov += `BRDA:${file.branches[j].line},${j},0,${
            file.branches[j].count
          }\n`;
        }
        lcov += `BRF:${file.totalBranchCount}\n`;
        lcov += `BRH:${file.coveredBranchCount}\n`;
        const sortedLines = ArrayPrototypeSort(
          ArrayPrototypeSlice(file.lines),
          (a, b) => a.line - b.line,
        );
        for (let j = 0; j < sortedLines.length; j++) {
          lcov += `DA:${sortedLines[j].line},${sortedLines[j].count}\n`;
        }
        lcov += `LH:${file.coveredLineCount}\n`;
        lcov += `LF:${file.totalLineCount}\n`;
        lcov += "end_of_record\n";
      }
    } catch (error) {
      return callback(error);
    }
    return callback(null, lcov);
  }
}

function makeConstructorWrapper(ctor) {
  return function reporterConstructorWrapper() {
    if (new.target) {
      return ReflectConstruct(ctor, arguments, new.target);
    }
    return ReflectConstruct(ctor, arguments);
  };
}

const spec = makeConstructorWrapper(SpecReporter);
spec.prototype = SpecReporter.prototype;
const lcov = makeConstructorWrapper(LcovReporter);
lcov.prototype = LcovReporter.prototype;

const defaultExport = {
  __proto__: null,
  dot,
  junit,
  lcov,
  spec,
  tap,
};

return {
  dot,
  junit,
  lcov,
  spec,
  tap,
  default: defaultExport,
};
})();
