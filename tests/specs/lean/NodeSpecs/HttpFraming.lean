/-
  Formal specification and machine-checked proofs for RFC 9110 / RFC 9112
  HTTP/1.1 header validation, request-smuggling body framing classification,
  and RFC 9113 HTTP/2 stream state machine.

  Matches Node.js `validateHeaderName` / `validateHeaderValue` (ext/node `_http_common.js`).
  Zero external dependencies; all theorems fully machine-checked by Lean 4.20.0.
-/

namespace NodeSpecs.HttpFraming

-- ============================================================================
-- 1. RFC 9110 Header Name & Value Validation
-- ============================================================================

/-- RFC 9110 §5.6.2 `tchar` predicate (exact match with Node's `validTokenChars`). -/
def isHttpTokenChar (c : Char) : Bool :=
  let n := c.toNat
  (0x30 ≤ n && n ≤ 0x39) || -- 0-9
  (0x41 ≤ n && n ≤ 0x5A) || -- A-Z
  (0x61 ≤ n && n ≤ 0x7A) || -- a-z
  c == '!' || c == '#' || c == '$' || c == '%' || c == '&' || c == '\'' ||
  c == '*' || c == '+' || c == '-' || c == '.' || c == '^' || c == '_' ||
  c == '`' || c == '|' || c == '~'

/-- Matches Node.js `validateHeaderName` (`checkIsHttpToken`). -/
def isValidHeaderName (name : String) : Bool :=
  !name.isEmpty && name.toList.all isHttpTokenChar

/--
  Matches Node.js strict `validateHeaderValue` (`!checkInvalidHeaderChar`):
  permits HTAB (0x09), SP..~ (0x20..0x7E), and obs-text (0x80..0xFF).
  Rejects NUL (0x00), LF (0x0A), CR (0x0D), DEL (0x7F), other CTLs, and > 0xFF.
-/
def isValidHeaderValueChar (c : Char) : Bool :=
  let n := c.toNat
  n == 0x09 || (0x20 ≤ n && n ≤ 0x7E) || (0x80 ≤ n && n ≤ 0xFF)

/-- Matches Node.js `validateHeaderValue` (for a string value). -/
def isValidHeaderValue (val : String) : Bool :=
  val.toList.all isValidHeaderValueChar

-- ============================================================================
-- 2. RFC 9112 Request-Smuggling Body Framing Classifier
-- ============================================================================

inductive BodyFraming where
  | none
  | contentLength (n : Nat)
  | chunked
  | invalid (reason : String)
  deriving Repr, DecidableEq, BEq

def asciiLowerChar (c : Char) : Char :=
  let n := c.toNat
  if 0x41 ≤ n && n ≤ 0x5A then Char.ofNat (n + 32) else c

def asciiLower (s : String) : String :=
  String.mk (s.toList.map asciiLowerChar)

def isOws (c : Char) : Bool :=
  c == ' ' || c == '\t'

def trimOwsList (cs : List Char) : List Char :=
  (cs.dropWhile isOws).reverse.dropWhile isOws |>.reverse

def trimOws (s : String) : String :=
  String.mk (trimOwsList s.toList)

def parseAsciiNatChars : List Char → Nat → Option Nat
  | [], acc => some acc
  | c :: rest, acc =>
    let n := c.toNat
    if 0x30 ≤ n && n ≤ 0x39 then
      parseAsciiNatChars rest (acc * 10 + (n - 0x30))
    else
      none

def parseContentLengthSingle (s : String) : Option Nat :=
  let t := trimOws s
  if t.isEmpty then none
  else parseAsciiNatChars t.toList 0

def parseContentLengthHeader (val : String) : Option (List Nat) :=
  let parts := val.splitOn ","
  parts.mapM parseContentLengthSingle

def allEqualNat : List Nat → Option Nat
  | [] => none
  | x :: xs =>
    if xs.all (fun y => y == x) then some x else none

def classifyContentLengths (clValues : List String) : BodyFraming :=
  match clValues.mapM parseContentLengthHeader with
  | none => .invalid "invalid_content_length"
  | some nested =>
    let flat := nested.flatten
    match flat with
    | [] => .invalid "invalid_content_length"
    | x :: xs =>
      if xs.all (fun y => y == x) then .contentLength x
      else .invalid "conflicting_content_length"

def isKnownTransferCoding (c : String) : Bool :=
  c == "chunked" || c == "compress" || c == "deflate" || c == "gzip" || c == "x-gzip"

def classifyTransferEncodings (teValues : List String) : BodyFraming :=
  let codings := (teValues.map (fun v => (v.splitOn ",").map (fun s => asciiLower (trimOws s)))).flatten
  if codings.isEmpty then
    .invalid "empty_transfer_encoding"
  else if !codings.all isKnownTransferCoding then
    .invalid "invalid_transfer_encoding"
  else
    let chunkedCount := (codings.filter (fun c => c == "chunked")).length
    if codings.getLast? == some "chunked" && chunkedCount == 1 then
      .chunked
    else
      .invalid "transfer_encoding_not_final_chunked"

def headerNameIs (h : String × String) (lowerTarget : String) : Bool :=
  asciiLower h.1 == lowerTarget

/--
  RFC 9112 §6.1 / §6.3 body framing classification:
  - Rejects any invalid header name or value.
  - Rejects any request containing BOTH `Content-Length` and `Transfer-Encoding`.
  - Rejects invalid or conflicting `Content-Length` values.
  - Rejects invalid `Transfer-Encoding` or non-final / duplicate `chunked`.
-/
def classifyBodyFraming (headers : List (String × String)) : BodyFraming :=
  if !headers.all (fun h => isValidHeaderName h.1 && isValidHeaderValue h.2) then
    .invalid "invalid_header"
  else
    let cls := (headers.filter (fun h => headerNameIs h "content-length")).map Prod.snd
    let tes := (headers.filter (fun h => headerNameIs h "transfer-encoding")).map Prod.snd
    if !cls.isEmpty && !tes.isEmpty then
      .invalid "cl_and_te_conflict"
    else if !tes.isEmpty then
      classifyTransferEncodings tes
    else if !cls.isEmpty then
      classifyContentLengths cls
    else
      .none

-- ============================================================================
-- 3. RFC 9113 §5.1 HTTP/2 Stream State Machine
-- ============================================================================

inductive H2State where
  | idle
  | reservedLocal
  | reservedRemote
  | open_
  | halfClosedLocal
  | halfClosedRemote
  | closed
  deriving Repr, DecidableEq, BEq

inductive H2Event where
  | sendHeaders
  | recvHeaders
  | sendHeadersEndStream
  | recvHeadersEndStream
  | sendPushPromise
  | recvPushPromise
  | sendEndStream
  | recvEndStream
  | sendRstStream
  | recvRstStream
  deriving Repr, DecidableEq, BEq

/-- RFC 9113 §5.1 HTTP/2 stream transition function. -/
def h2Transition (state : H2State) (ev : H2Event) : Option H2State :=
  match state, ev with
  | .idle, .sendHeaders => some .open_
  | .idle, .recvHeaders => some .open_
  | .idle, .sendHeadersEndStream => some .halfClosedLocal
  | .idle, .recvHeadersEndStream => some .halfClosedRemote
  | .idle, .sendPushPromise => some .reservedLocal
  | .idle, .recvPushPromise => some .reservedRemote
  | .reservedLocal, .sendHeaders => some .halfClosedRemote
  | .reservedLocal, .sendHeadersEndStream => some .closed
  | .reservedLocal, .sendRstStream => some .closed
  | .reservedLocal, .recvRstStream => some .closed
  | .reservedRemote, .recvHeaders => some .halfClosedLocal
  | .reservedRemote, .recvHeadersEndStream => some .closed
  | .reservedRemote, .sendRstStream => some .closed
  | .reservedRemote, .recvRstStream => some .closed
  | .open_, .sendHeaders => some .open_
  | .open_, .recvHeaders => some .open_
  | .open_, .sendHeadersEndStream => some .halfClosedLocal
  | .open_, .recvHeadersEndStream => some .halfClosedRemote
  | .open_, .sendEndStream => some .halfClosedLocal
  | .open_, .recvEndStream => some .halfClosedRemote
  | .open_, .sendRstStream => some .closed
  | .open_, .recvRstStream => some .closed
  | .halfClosedLocal, .recvHeaders => some .halfClosedLocal
  | .halfClosedLocal, .recvHeadersEndStream => some .closed
  | .halfClosedLocal, .recvEndStream => some .closed
  | .halfClosedLocal, .sendRstStream => some .closed
  | .halfClosedLocal, .recvRstStream => some .closed
  | .halfClosedRemote, .sendHeaders => some .halfClosedRemote
  | .halfClosedRemote, .sendHeadersEndStream => some .closed
  | .halfClosedRemote, .sendEndStream => some .closed
  | .halfClosedRemote, .sendRstStream => some .closed
  | .halfClosedRemote, .recvRstStream => some .closed
  | .closed, _ => none
  | _, _ => none

def h2RunTrace (init : H2State) : List H2Event → Option H2State
  | [] => some init
  | ev :: rest =>
    match h2Transition init ev with
    | none => none
    | some next => h2RunTrace next rest

-- ============================================================================
-- Machine-Checked Theorems
-- ============================================================================

private theorem list_all_false_of_mem {α : Type} (p : α → Bool) (l : List α) (x : α)
    (hm : x ∈ l) (hp : p x = false) : l.all p = false := by
  induction l with
  | nil => cases hm
  | cons a rest ih =>
    simp only [List.all_cons]
    simp [List.mem_cons] at hm
    cases hm with
    | inl heq => subst heq; simp [hp]
    | inr htail => simp [ih htail]

theorem cr_not_valid_header_value_char : isValidHeaderValueChar '\r' = false := by decide
theorem lf_not_valid_header_value_char : isValidHeaderValueChar '\n' = false := by decide
theorem nul_not_valid_header_value_char : isValidHeaderValueChar '\x00' = false := by decide

theorem cr_not_valid_header_name_char : isHttpTokenChar '\r' = false := by decide
theorem lf_not_valid_header_name_char : isHttpTokenChar '\n' = false := by decide
theorem nul_not_valid_header_name_char : isHttpTokenChar '\x00' = false := by decide

/-- Any header value containing `\r`, `\n`, or `\0` is unconditionally rejected. -/
theorem header_value_rejects_cr_lf_nul (val : String)
    (h : '\r' ∈ val.toList ∨ '\n' ∈ val.toList ∨ '\x00' ∈ val.toList) :
    isValidHeaderValue val = false := by
  unfold isValidHeaderValue
  rcases h with hcr | hlf | hnul
  · exact list_all_false_of_mem isValidHeaderValueChar val.toList '\r' hcr cr_not_valid_header_value_char
  · exact list_all_false_of_mem isValidHeaderValueChar val.toList '\n' hlf lf_not_valid_header_value_char
  · exact list_all_false_of_mem isValidHeaderValueChar val.toList '\x00' hnul nul_not_valid_header_value_char

/-- Any header name containing `\r`, `\n`, or `\0` is unconditionally rejected. -/
theorem header_name_rejects_cr_lf_nul (name : String)
    (h : '\r' ∈ name.toList ∨ '\n' ∈ name.toList ∨ '\x00' ∈ name.toList) :
    isValidHeaderName name = false := by
  unfold isValidHeaderName
  have hall : name.toList.all isHttpTokenChar = false := by
    rcases h with hcr | hlf | hnul
    · exact list_all_false_of_mem isHttpTokenChar name.toList '\r' hcr cr_not_valid_header_name_char
    · exact list_all_false_of_mem isHttpTokenChar name.toList '\n' hlf lf_not_valid_header_name_char
    · exact list_all_false_of_mem isHttpTokenChar name.toList '\x00' hnul nul_not_valid_header_name_char
  simp only [hall, Bool.and_false]

/-- Empty header names are always rejected. -/
theorem header_name_rejects_empty : isValidHeaderName "" = false := by decide

/-- Presence of both `Content-Length` and `Transfer-Encoding` is always rejected (CL.TE / TE.CL smuggling defense). -/
theorem dual_cl_and_te_always_rejected (headers : List (String × String))
    (hcl : ∃ h ∈ headers, headerNameIs h "content-length" = true)
    (hte : ∃ h ∈ headers, headerNameIs h "transfer-encoding" = true) :
    ∃ reason, classifyBodyFraming headers = .invalid reason := by
  unfold classifyBodyFraming
  by_cases hvalid : headers.all (fun h => isValidHeaderName h.1 && isValidHeaderValue h.2) = true
  · simp only [hvalid, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
    rcases hcl with ⟨h1, hm1, hn1⟩
    rcases hte with ⟨h2, hm2, hn2⟩
    have hclNonEmpty : ((headers.filter (fun h => headerNameIs h "content-length")).map Prod.snd).isEmpty = false := by
      have hm : h1.snd ∈ (headers.filter (fun h => headerNameIs h "content-length")).map Prod.snd :=
        List.mem_map.mpr ⟨h1, List.mem_filter.mpr ⟨hm1, hn1⟩, rfl⟩
      cases hL : (headers.filter (fun h => headerNameIs h "content-length")).map Prod.snd with
      | nil => rw [hL] at hm; cases hm
      | cons _ _ => rfl
    have hteNonEmpty : ((headers.filter (fun h => headerNameIs h "transfer-encoding")).map Prod.snd).isEmpty = false := by
      have hm : h2.snd ∈ (headers.filter (fun h => headerNameIs h "transfer-encoding")).map Prod.snd :=
        List.mem_map.mpr ⟨h2, List.mem_filter.mpr ⟨hm2, hn2⟩, rfl⟩
      cases hL : (headers.filter (fun h => headerNameIs h "transfer-encoding")).map Prod.snd with
      | nil => rw [hL] at hm; cases hm
      | cons _ _ => rfl
    simp [hclNonEmpty, hteNonEmpty]
  · simp only [Bool.not_eq_true'] at hvalid
    simp [hvalid]

/-- Conflicting `Content-Length` headers are always rejected. -/
theorem conflicting_content_lengths_rejected (clValues : List String)
    (nested : List (List Nat)) (n1 n2 : Nat)
    (hp : clValues.mapM parseContentLengthHeader = some nested)
    (h1 : n1 ∈ nested.flatten) (h2 : n2 ∈ nested.flatten) (hne : n1 ≠ n2) :
    classifyContentLengths clValues = .invalid "conflicting_content_length" := by
  unfold classifyContentLengths
  rw [hp]
  cases hflat : nested.flatten with
  | nil => rw [hflat] at h1; cases h1
  | cons x xs =>
    rw [hflat] at h1 h2
    have hfalse : xs.all (fun y => y == x) = false := by
      simp [List.mem_cons] at h1 h2
      rcases h1 with rfl | hm1
      · rcases h2 with rfl | hm2
        · exact False.elim (hne rfl)
        · exact list_all_false_of_mem (fun y => y == n1) xs n2 hm2 (by simp [Ne.symm hne])
      · by_cases hx : n1 = x
        · subst hx
          rcases h2 with rfl | hm2
          · exact False.elim (hne rfl)
          · exact list_all_false_of_mem (fun y => y == n1) xs n2 hm2 (by simp [Ne.symm hne])
        · exact list_all_false_of_mem (fun y => y == x) xs n1 hm1 (by simp [hx])
    dsimp only
    rw [hflat]
    simp only [hfalse, Bool.false_eq_true, ↓reduceIte]

/-- HTTP/2 `closed` state is strictly absorbing: no event can transition out of `closed`. -/
theorem h2_closed_is_absorbing (ev : H2Event) :
    h2Transition .closed ev = none := by
  cases ev <;> rfl

/-- HTTP/2 `closed` state cannot transition back to `open_` or `halfClosed*`. -/
theorem h2_closed_cannot_reopen (ev : H2Event) (next : H2State) :
    h2Transition .closed ev ≠ some next := by
  rw [h2_closed_is_absorbing]
  simp

/-- Any non-empty event trace starting in `H2State.closed` fails immediately. -/
theorem h2_closed_trace_absorbing (ev : H2Event) (rest : List H2Event) :
    h2RunTrace .closed (ev :: rest) = none := by
  simp [h2RunTrace, h2_closed_is_absorbing]

/-- `RST_STREAM` (sent or received) closes every active (non-idle, non-closed) stream. -/
theorem h2_rst_closes_active (s : H2State) (h1 : s ≠ .idle) (h2 : s ≠ .closed) :
    h2Transition s .sendRstStream = some .closed ∧
    h2Transition s .recvRstStream = some .closed := by
  cases s <;> simp_all [h2Transition]

end NodeSpecs.HttpFraming
