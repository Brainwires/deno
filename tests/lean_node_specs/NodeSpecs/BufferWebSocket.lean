/-
  Formal specification and machine-checked proofs for RFC 6455
  `websocketMask` / `websocketUnmask` and `Buffer` slice bounds.

  Proves:
  1. Mask involutivity (`wsMask (wsMask src k) k = src` for any 4-byte key `k`).
  2. Length preservation (`(wsMask src k).size = src.size`).
  3. Slice-bounds non-overflow (`checkSliceBounds bufLen off len = true → off + len ≤ bufLen`).
  4. `wsMaskInto` preserves all bytes outside `[offset, offset + length)`.

  Zero external dependencies; all theorems fully machine-checked by Lean 4.20.0.
-/

namespace NodeSpecs.BufferWebSocket

/--
  RFC 6455 §5.3 WebSocket XOR payload masking (`dst[i] = src[i] ^ key[i % 4]`).
  For any 4-byte key `key`, masks every byte of `src`. (If `key.size ≠ 4`, returns `src`.)
-/
def wsMask (src key : ByteArray) : ByteArray :=
  ByteArray.mk (Array.ofFn (fun (i : Fin src.data.size) =>
    if h : key.data.size = 4 then
      src.data[i] ^^^ key.data[i.val % 4]'(by omega)
    else
      src.data[i]))

/-- Alias highlighting that RFC 6455 unmasking is identical to masking. -/
def wsUnmask (src key : ByteArray) : ByteArray :=
  wsMask src key

/-- Overflow-safe slice bounds check (`offset ≤ bufLen` and `len ≤ bufLen - offset`). -/
def checkSliceBounds (bufLen offset len : Nat) : Bool :=
  decide (offset ≤ bufLen ∧ len ≤ bufLen - offset)

/-- Bounds validation for Node.js 5-argument `websocketMask(source, key, output, offset, length)`. -/
def checkMaskBounds (srcLen keyLen outLen offset len : Nat) : Bool :=
  decide (keyLen = 4 ∧ offset ≤ outLen ∧ len ≤ srcLen ∧ len ≤ outLen - offset)

/--
  Executable formal spec of Node.js `http.websocketMask(source, key, output, offset, length)`:
  writes `source[i] ^ key[i % 4]` into `output[offset + i]` for `0 ≤ i < length`,
  leaving all bytes outside `[offset, offset + length)` untouched.
-/
def wsMaskInto (src key output : ByteArray) (offset length : Nat) : Option ByteArray :=
  if h : key.data.size = 4 ∧ offset ≤ output.data.size ∧ length ≤ src.data.size ∧
      length ≤ output.data.size - offset then
    some (ByteArray.mk (Array.ofFn (fun (j : Fin output.data.size) =>
      if hj : offset ≤ j.val ∧ j.val < offset + length then
        let idx := j.val - offset
        src.data[idx]'(by omega) ^^^ key.data[idx % 4]'(by omega)
      else
        output.data[j])))
  else
    none

-- ============================================================================
-- Machine-Checked Theorems
-- ============================================================================

private theorem uint8_xor_involutive (a k : UInt8) : (a ^^^ k) ^^^ k = a := by
  apply UInt8.eq_of_toBitVec_eq
  simp only [UInt8.toBitVec_xor, BitVec.xor_assoc, BitVec.xor_self, BitVec.xor_zero]

/-- Length preservation: `wsMask` always preserves the payload byte length. -/
theorem wsMask_size (src key : ByteArray) :
    (wsMask src key).size = src.size := by
  simp [wsMask, ByteArray.size]

/-- Elementwise specification of `wsMask` for any 4-byte masking key. -/
theorem wsMask_get (src key : ByteArray) (hk : key.size = 4) (i : Nat) (hi : i < src.size) :
    (wsMask src key).data[i]'(by simpa [wsMask, ByteArray.size] using hi) =
      src.data[i]'hi ^^^ key.data[i % 4]'(by
        have hks : key.data.size = 4 := hk
        omega) := by
  have hks : key.data.size = 4 := hk
  simp [wsMask, hks]

/--
  RFC 6455 Mask Involutivity:
  Masking any payload twice with the same 4-byte key recovers the exact original `ByteArray`.
-/
theorem wsMask_involutive (src key : ByteArray) (hk : key.size = 4) :
    wsMask (wsMask src key) key = src := by
  have hks : key.data.size = 4 := hk
  cases src with
  | mk sdata =>
    unfold wsMask
    congr 1
    apply Array.ext
    · simp
    · intro i hi1 hi2
      simp only [Array.size_ofFn] at hi1
      simp only [Array.getElem_ofFn, Fin.getElem_fin, hks, ↓reduceDIte]
      exact uint8_xor_involutive sdata[i] (key.data[i % 4]'(by omega))

/-- `wsUnmask (wsMask src k) k = src` for every 4-byte key `k`. -/
theorem wsUnmask_wsMask (src key : ByteArray) (hk : key.size = 4) :
    wsUnmask (wsMask src key) key = src :=
  wsMask_involutive src key hk

/-- Slice-bounds non-overflow soundness: `checkSliceBounds bufLen off len = true → off + len ≤ bufLen`. -/
theorem checkSliceBounds_sound (bufLen off len : Nat)
    (h : checkSliceBounds bufLen off len = true) :
    off + len ≤ bufLen := by
  unfold checkSliceBounds at h
  simp only [decide_eq_true_eq] at h
  omega

/-- Exact biconditional characterization of `checkSliceBounds`. -/
theorem checkSliceBounds_iff (bufLen off len : Nat) :
    checkSliceBounds bufLen off len = true ↔ off + len ≤ bufLen := by
  unfold checkSliceBounds
  simp only [decide_eq_true_eq]
  omega

/-- Mask-bounds soundness for 5-argument `websocketMask`. -/
theorem checkMaskBounds_sound (srcLen keyLen outLen off len : Nat)
    (h : checkMaskBounds srcLen keyLen outLen off len = true) :
    keyLen = 4 ∧ len ≤ srcLen ∧ off + len ≤ outLen := by
  unfold checkMaskBounds at h
  simp only [decide_eq_true_eq] at h
  omega

/-- `wsMaskInto` preserves output buffer length. -/
theorem wsMaskInto_size (src key output res : ByteArray) (offset length : Nat)
    (h : wsMaskInto src key output offset length = some res) :
    res.size = output.size := by
  unfold wsMaskInto at h
  split at h
  · simp only [Option.some.injEq] at h
    subst h
    simp [ByteArray.size]
  · cases h

/-- `wsMaskInto` leaves all output bytes outside `[offset, offset + length)` unmodified. -/
theorem wsMaskInto_preserves_outside (src key output res : ByteArray) (offset length : Nat)
    (h : wsMaskInto src key output offset length = some res)
    (j : Nat) (hj : j < output.size)
    (hout : j < offset ∨ offset + length ≤ j) :
    res.data[j]'(by rw [← ByteArray.size, wsMaskInto_size src key output res offset length h]; exact hj) =
      output.data[j]'hj := by
  unfold wsMaskInto at h
  split at h
  · simp only [Option.some.injEq] at h
    subst h
    have hnot : ¬(offset ≤ j ∧ j < offset + length) := by omega
    simp [hnot]
  · cases h

end NodeSpecs.BufferWebSocket
