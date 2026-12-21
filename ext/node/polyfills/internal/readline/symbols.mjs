// Copyright 2018-2026 the Deno authors. MIT license.
// Copyright Joyent, Inc. and Node.js contributors. All rights reserved. MIT license.

(function () {
const { primordials } = __bootstrap;
const {
  Symbol,
} = primordials;
const kAddHistory = Symbol("_addHistory");
const kAddNewLineOnTTY = Symbol("_addNewLineOnTTY");
const kBeforeEdit = Symbol("_beforeEdit");
const kDecoder = Symbol("_decoder");
const kDeleteLeft = Symbol("_deleteLeft");
const kDeleteLineLeft = Symbol("_deleteLineLeft");
const kDeleteLineRight = Symbol("_deleteLineRight");
const kDeleteRight = Symbol("_deleteRight");
const kDeleteWordLeft = Symbol("_deleteWordLeft");
const kDeleteWordRight = Symbol("_deleteWordRight");
const kGetDisplayPos = Symbol("_getDisplayPos");
const kHistoryNext = Symbol("_historyNext");
const kHistoryPrev = Symbol("_historyPrev");
const kInsertString = Symbol("_insertString");
const kIsMultiline = Symbol("_isMultiline");
const kLastCommandErrored = Symbol("_lastCommandErrored");
const kLine = Symbol("_line");
const kLineBuffer = Symbol("_line_buffer");
const kMoveCursor = Symbol("_moveCursor");
const kMoveDownOrHistoryNext = Symbol("_moveDownOrHistoryNext");
const kMoveUpOrHistoryPrev = Symbol("_moveUpOrHistoryPrev");
const kMultilineMove = Symbol("_multilineMove");
const kMultilinePrompt = Symbol("| ");
const kNormalWrite = Symbol("_normalWrite");
const kOldPrompt = Symbol("_oldPrompt");
const kOnLine = Symbol("_onLine");
const kPreviousCursor = Symbol("_previousCursor");
const kPreviousCursorCols = Symbol("_previousCursorCols");
const kPreviousKey = Symbol("_previousKey");
const kPreviousLine = Symbol("_previousLine");
const kPreviousPrevRows = Symbol("_previousPrevRows");
const kPrompt = Symbol("_prompt");
const kQuestionCallback = Symbol("_questionCallback");
const kRefreshLine = Symbol("_refreshLine");
const kRestorePreviousState = Symbol("_restorePreviousState");
const kSavePreviousState = Symbol("_savePreviousState");
const kSawKeyPress = Symbol("_sawKeyPress");
const kSawReturnAt = Symbol("_sawReturnAt");
const kSetLine = Symbol("_setLine");
const kSetRawMode = Symbol("_setRawMode");
const kTabComplete = Symbol("_tabComplete");
const kTabCompleter = Symbol("_tabCompleter");
const kTtyWrite = Symbol("_ttyWrite");
const kWordLeft = Symbol("_wordLeft");
const kWordRight = Symbol("_wordRight");
const kWriteToOutput = Symbol("_writeToOutput");

return {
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
};
})();
