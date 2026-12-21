// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Node.js contributors. All rights reserved. MIT License.

(function () {
"use strict";

const { core, primordials } = __bootstrap;
const {
  ArrayPrototypePush,
  ObjectFreeze,
  RegExpPrototypeExec,
  SafeRegExp,
  SafeSet,
  SafeSetIterator,
  SetPrototypeAdd,
  SetPrototypeHas,
  StringPrototypeCharCodeAt,
  StringPrototypeSlice,
  StringPrototypeSplit,
  StringPrototypeToLowerCase,
  StringPrototypeTrim,
} = primordials;

const { ERR_INVALID_ARG_VALUE } = core.loadExtScript(
  "ext:deno_node/internal/errors.ts",
);
const {
  validateArray,
  validateString,
} = core.loadExtScript("ext:deno_node/internal/validators.mjs");

const kCharAmpersand = 0x26;
const kCharBackslash = 0x5C;
const kCharCarriageReturn = 0x0D;
const kCharCaret = 0x5E;
const kCharDollar = 0x24;
const kCharDot = 0x2E;
const kCharExclaim = 0x21;
const kCharFormFeed = 0x0C;
const kCharLBrace = 0x7B;
const kCharLBracket = 0x5B;
const kCharLineFeed = 0x0A;
const kCharLParen = 0x28;
const kCharPipe = 0x7C;
const kCharPlus = 0x2B;
const kCharQuestion = 0x3F;
const kCharRBrace = 0x7D;
const kCharRBracket = 0x5D;
const kCharRParen = 0x29;
const kCharSpace = 0x20;
const kCharStar = 0x2A;
const kCharTab = 0x09;
const kCharVerticalTab = 0x0B;

const kTagForbiddenChars = new SafeSet([
  kCharTab,
  kCharLineFeed,
  kCharVerticalTab,
  kCharFormFeed,
  kCharCarriageReturn,
  kCharSpace,
  kCharAmpersand,
  kCharExclaim,
  kCharLParen,
  kCharPipe,
  kCharRParen,
  kCharStar,
]);

const kReservedWords = new SafeSet(["and", "or", "not"]);
const kEmptyTagArray = ObjectFreeze([]);

let tagsWarningEmitted = false;
function emitTagsExperimentalWarning() {
  if (tagsWarningEmitted) return;
  tagsWarningEmitted = true;
  globalThis.process?.emitWarning?.(
    "Test tags is an experimental feature and might change at any time",
    "ExperimentalWarning",
  );
}

function isWhitespace(ch) {
  return ch === kCharTab || ch === kCharLineFeed || ch === kCharVerticalTab ||
    ch === kCharFormFeed || ch === kCharCarriageReturn || ch === kCharSpace;
}

function isIdentBreak(ch) {
  return isWhitespace(ch) ||
    ch === kCharAmpersand || ch === kCharPipe ||
    ch === kCharExclaim || ch === kCharLParen || ch === kCharRParen;
}

function validateAndCanonicalizeTagValues(tags, optName) {
  validateArray(tags, optName);
  if (tags.length === 0) {
    return kEmptyTagArray;
  }
  emitTagsExperimentalWarning();
  const seen = new SafeSet();
  const result = [];

  for (let i = 0; i < tags.length; i++) {
    const tag = tags[i];
    const elemName = `${optName}[${i}]`;
    validateString(tag, elemName);

    if (tag.length === 0) {
      throw new ERR_INVALID_ARG_VALUE(elemName, tag, "must not be empty");
    }

    for (let j = 0; j < tag.length; j++) {
      const ch = StringPrototypeCharCodeAt(tag, j);
      if (SetPrototypeHas(kTagForbiddenChars, ch)) {
        throw new ERR_INVALID_ARG_VALUE(
          elemName,
          tag,
          "contains a forbidden character. Tags must not contain whitespace, " +
            "operator characters (&, |, !, (, ), *), or be the reserved words " +
            "'and', 'or', or 'not'",
        );
      }
    }

    const lower = StringPrototypeToLowerCase(tag);
    if (SetPrototypeHas(kReservedWords, lower)) {
      throw new ERR_INVALID_ARG_VALUE(
        elemName,
        tag,
        "must not be the reserved word 'and', 'or', or 'not'",
      );
    }

    if (!SetPrototypeHas(seen, lower)) {
      SetPrototypeAdd(seen, lower);
      ArrayPrototypePush(result, lower);
    }
  }

  return ObjectFreeze(result);
}

const T_AND = "AND";
const T_OR = "OR";
const T_NOT = "NOT";
const T_LPAREN = "LPAREN";
const T_RPAREN = "RPAREN";
const T_IDENT = "IDENT";
const T_EOF = "EOF";

function lex(expr, name) {
  const tokens = [];
  let i = 0;
  const len = expr.length;

  while (i < len) {
    const ch = StringPrototypeCharCodeAt(expr, i);
    if (isWhitespace(ch)) {
      i++;
      continue;
    }
    if (ch === kCharAmpersand) {
      if (
        i + 1 < len && StringPrototypeCharCodeAt(expr, i + 1) === kCharAmpersand
      ) {
        ArrayPrototypePush(tokens, { __proto__: null, type: T_AND, pos: i });
        i += 2;
      } else {
        throw new ERR_INVALID_ARG_VALUE(
          name,
          expr,
          `unexpected '&' at position ${i}; use '&&' or 'and'`,
        );
      }
      continue;
    }
    if (ch === kCharPipe) {
      if (i + 1 < len && StringPrototypeCharCodeAt(expr, i + 1) === kCharPipe) {
        ArrayPrototypePush(tokens, { __proto__: null, type: T_OR, pos: i });
        i += 2;
      } else {
        throw new ERR_INVALID_ARG_VALUE(
          name,
          expr,
          `unexpected '|' at position ${i}; use '||' or 'or'`,
        );
      }
      continue;
    }
    if (ch === kCharExclaim) {
      ArrayPrototypePush(tokens, { __proto__: null, type: T_NOT, pos: i });
      i++;
      continue;
    }
    if (ch === kCharLParen) {
      ArrayPrototypePush(tokens, { __proto__: null, type: T_LPAREN, pos: i });
      i++;
      continue;
    }
    if (ch === kCharRParen) {
      ArrayPrototypePush(tokens, { __proto__: null, type: T_RPAREN, pos: i });
      i++;
      continue;
    }

    const start = i;
    while (i < len && !isIdentBreak(StringPrototypeCharCodeAt(expr, i))) {
      i++;
    }
    const ident = StringPrototypeSlice(expr, start, i);
    const lower = StringPrototypeToLowerCase(ident);

    if (lower === "and") {
      ArrayPrototypePush(tokens, { __proto__: null, type: T_AND, pos: start });
    } else if (lower === "or") {
      ArrayPrototypePush(tokens, { __proto__: null, type: T_OR, pos: start });
    } else if (lower === "not") {
      ArrayPrototypePush(tokens, { __proto__: null, type: T_NOT, pos: start });
    } else {
      ArrayPrototypePush(tokens, {
        __proto__: null,
        type: T_IDENT,
        value: ident,
        pos: start,
      });
    }
  }

  ArrayPrototypePush(tokens, { __proto__: null, type: T_EOF, pos: len });
  return tokens;
}

function escapeForRegExp(str) {
  let result = "";
  for (let i = 0; i < str.length; i++) {
    const ch = StringPrototypeCharCodeAt(str, i);
    if (
      ch === kCharLBracket || ch === kCharRBracket ||
      ch === kCharLParen || ch === kCharRParen ||
      ch === kCharLBrace || ch === kCharRBrace ||
      ch === kCharCaret || ch === kCharDollar ||
      ch === kCharDot || ch === kCharPlus ||
      ch === kCharQuestion || ch === kCharBackslash ||
      ch === kCharPipe
    ) {
      result += "\\";
    }
    result += StringPrototypeSlice(str, i, i + 1);
  }
  return result;
}

function buildWildcardRegex(ident) {
  const parts = StringPrototypeSplit(StringPrototypeToLowerCase(ident), "*");
  let pattern = "^";
  for (let i = 0; i < parts.length; i++) {
    if (i > 0) {
      pattern += ".*";
    }
    pattern += escapeForRegExp(parts[i]);
  }
  pattern += "$";
  return new SafeRegExp(pattern);
}

function makeTagNode(ident) {
  for (let i = 0; i < ident.length; i++) {
    if (StringPrototypeCharCodeAt(ident, i) === kCharStar) {
      return {
        __proto__: null,
        type: "wildcard",
        re: buildWildcardRegex(ident),
      };
    }
  }
  return {
    __proto__: null,
    type: "tag",
    value: StringPrototypeToLowerCase(ident),
  };
}

function parseTagFilterExpression(expr, name) {
  validateString(expr, name);
  if (StringPrototypeTrim(expr).length === 0) {
    throw new ERR_INVALID_ARG_VALUE(name, expr, "must not be empty");
  }

  const tokens = lex(expr, name);
  let pos = 0;
  const peek = () => tokens[pos];
  const consume = () => tokens[pos++];

  function parseOr() {
    let left = parseAnd();
    while (peek().type === T_OR) {
      consume();
      const right = parseAnd();
      left = { __proto__: null, type: "or", left, right };
    }
    return left;
  }

  function parseAnd() {
    let left = parseNot();
    while (peek().type === T_AND) {
      consume();
      const right = parseNot();
      left = { __proto__: null, type: "and", left, right };
    }
    return left;
  }

  function parseNot() {
    if (peek().type === T_NOT) {
      const { pos: notPos } = consume();
      if (peek().type === T_EOF) {
        throw new ERR_INVALID_ARG_VALUE(
          name,
          expr,
          `expected operand after 'not' at position ${notPos}`,
        );
      }
      const operand = parseNot();
      return { __proto__: null, type: "not", operand };
    }

    if (peek().type === T_LPAREN) {
      const { pos: lPos } = consume();
      if (peek().type === T_EOF) {
        throw new ERR_INVALID_ARG_VALUE(
          name,
          expr,
          `unmatched '(' at position ${lPos}`,
        );
      }
      const inner = parseOr();
      if (peek().type !== T_RPAREN) {
        throw new ERR_INVALID_ARG_VALUE(
          name,
          expr,
          `expected ')' at position ${peek().pos}`,
        );
      }
      consume();
      return inner;
    }

    if (peek().type === T_IDENT) {
      const { value } = consume();
      return makeTagNode(value);
    }

    const tok = peek();
    throw new ERR_INVALID_ARG_VALUE(
      name,
      expr,
      `unexpected token '${tok.type}' at position ${tok.pos}`,
    );
  }

  const ast = parseOr();
  if (peek().type !== T_EOF) {
    const tok = peek();
    throw new ERR_INVALID_ARG_VALUE(
      name,
      expr,
      `unexpected token at position ${tok.pos}`,
    );
  }
  return ast;
}

function evaluateTagFilter(ast, tags) {
  const { type } = ast;
  if (type === "or") {
    return evaluateTagFilter(ast.left, tags) ||
      evaluateTagFilter(ast.right, tags);
  }
  if (type === "and") {
    return evaluateTagFilter(ast.left, tags) &&
      evaluateTagFilter(ast.right, tags);
  }
  if (type === "not") {
    return !evaluateTagFilter(ast.operand, tags);
  }
  if (type === "tag") {
    return SetPrototypeHas(tags, ast.value);
  }
  for (const tag of new SafeSetIterator(tags)) {
    if (RegExpPrototypeExec(ast.re, tag) !== null) {
      return true;
    }
  }
  return false;
}

function evaluateTagFilters(asts, tags) {
  for (let i = 0; i < asts.length; i++) {
    if (!evaluateTagFilter(asts[i], tags)) {
      return false;
    }
  }
  return true;
}

const defaultExport = {
  __proto__: null,
  evaluateTagFilters,
  kEmptyTagArray,
  parseTagFilterExpression,
  validateAndCanonicalizeTagValues,
};

return {
  evaluateTagFilters,
  kEmptyTagArray,
  parseTagFilterExpression,
  validateAndCanonicalizeTagValues,
  default: defaultExport,
};
})();
