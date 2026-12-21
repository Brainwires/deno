/-
  Formal specification and machine-checked proofs for `node:net` `BlockList`:
  IPv4 / IPv6 CIDR subnet matching, inclusive IP ranges, and IPv4-mapped IPv6
  (`::ffff:a.b.c.d`) equivalence.

  Zero external dependencies; all theorems fully machine-checked by Lean 4.20.0.
-/

namespace NodeSpecs.NetBlockList

/-- IPv4 CIDR subnet match: compares the top `prefixLen` bits of `ip` and `net`. -/
def ipv4MatchesCidr (ip net : UInt32) (prefixLen : Nat) : Bool :=
  if prefixLen > 32 then false
  else decide (ip.toNat / (2 ^ (32 - prefixLen)) = net.toNat / (2 ^ (32 - prefixLen)))

/-- IPv6 CIDR subnet match on 128-bit unsigned integers (`Nat` < 2^128). -/
def ipv6MatchesCidr (ip net : Nat) (prefixLen : Nat) : Bool :=
  if prefixLen > 128 then false
  else decide (ip / (2 ^ (128 - prefixLen)) = net / (2 ^ (128 - prefixLen)))

/-- Inclusive IPv4 range check (matches `BlockList.addRange` + `check`). -/
def ipv4InRange (ip start end_ : UInt32) : Bool :=
  decide (start.toNat ≤ end_.toNat ∧ start.toNat ≤ ip.toNat ∧ ip.toNat ≤ end_.toNat)

/-- Convert an IPv4 address to its canonical RFC 4291 IPv4-mapped IPv6 string `::ffff:a.b.c.d`. -/
def ipv4ToMappedIpv6 (ip : UInt32) : String :=
  let n := ip.toNat
  let a := (n / 16777216) % 256
  let b := (n / 65536) % 256
  let c := (n / 256) % 256
  let d := n % 256
  s!"::ffff:{a}.{b}.{c}.{d}"

/-- Convert an IPv4 address to its 128-bit IPv4-mapped IPv6 integer (`0x0000_0000_0000_0000_0000_ffff_aabb_ccdd`). -/
def ipv4ToMappedIpv6Bits (ip : UInt32) : Nat :=
  0xffff * (2 ^ 32) + ip.toNat

/-- Format a UInt32 IPv4 address as dotted-quad `a.b.c.d`. -/
def formatIpv4 (ip : UInt32) : String :=
  let n := ip.toNat
  let a := (n / 16777216) % 256
  let b := (n / 65536) % 256
  let c := (n / 256) % 256
  let d := n % 256
  s!"{a}.{b}.{c}.{d}"

/-- Parse a dotted-quad IPv4 string into `UInt32`. -/
def parseIpv4 (s : String) : Option UInt32 :=
  match s.splitOn "." with
  | [a, b, c, d] => do
    let oa ← a.toNat?
    let ob ← b.toNat?
    let oc ← c.toNat?
    let od ← d.toNat?
    if oa ≤ 255 && ob ≤ 255 && oc ≤ 255 && od ≤ 255 then
      some (UInt32.ofNat (oa * 16777216 + ob * 65536 + oc * 256 + od))
    else
      none
  | _ => none

/-- A `BlockList` rule over IPv4 addresses. -/
inductive BlockRule where
  | address (addr : UInt32)
  | range (start end_ : UInt32)
  | subnet (net : UInt32) (prefixLen : Nat)
  deriving Repr, DecidableEq, BEq

def ruleMatchesIpv4 (ip : UInt32) : BlockRule → Bool
  | .address a => ip == a
  | .range s e => ipv4InRange ip s e
  | .subnet net p => ipv4MatchesCidr ip net p

def blockListCheck (rules : List BlockRule) (ip : UInt32) : Bool :=
  rules.any (ruleMatchesIpv4 ip)

-- ============================================================================
-- Machine-Checked Theorems
-- ============================================================================

/-- Prefix length `0` (`0.0.0.0/0`) matches every IPv4 address. -/
theorem ipv4MatchesCidr_zero (ip net : UInt32) :
    ipv4MatchesCidr ip net 0 = true := by
  unfold ipv4MatchesCidr
  have h1 : ip.toNat < 2 ^ 32 := ip.toBitVec.isLt
  have h2 : net.toNat < 2 ^ 32 := net.toBitVec.isLt
  have hd1 : ip.toNat / 2 ^ 32 = 0 := Nat.div_eq_of_lt h1
  have hd2 : net.toNat / 2 ^ 32 = 0 := Nat.div_eq_of_lt h2
  simp [hd1, hd2]

/-- Prefix length `32` (`/32`) matches iff `ip == net`. -/
theorem ipv4MatchesCidr_32 (ip net : UInt32) :
    ipv4MatchesCidr ip net 32 = (ip == net) := by
  unfold ipv4MatchesCidr
  simp only [Nat.lt_irrefl, ↓reduceIte, Nat.sub_self, Nat.pow_zero, Nat.div_one]
  cases h : (ip == net)
  · simp only [decide_eq_false_iff_not]
    intro heq
    have hEq : ip = net := UInt32.eq_of_toBitVec_eq (BitVec.eq_of_toNat_eq heq)
    subst hEq
    simp at h
  · simp only [decide_eq_true_eq]
    have hEq : ip = net := eq_of_beq h
    rw [hEq]

/-- CIDR monotonicity: a more specific subnet match (`p2`) implies every broader subnet match (`p1 ≤ p2`). -/
theorem ipv4MatchesCidr_monotone (ip net : UInt32) (p1 p2 : Nat)
    (h12 : p1 ≤ p2) (hm : ipv4MatchesCidr ip net p2 = true) :
    ipv4MatchesCidr ip net p1 = true := by
  unfold ipv4MatchesCidr at hm ⊢
  by_cases hp2 : p2 > 32
  · simp [hp2] at hm
  · have hp2le : p2 ≤ 32 := Nat.le_of_not_lt hp2
    have hp1le : p1 ≤ 32 := Nat.le_trans h12 hp2le
    have hp1 : ¬(p1 > 32) := Nat.not_lt.mpr hp1le
    simp only [hp2, ↓reduceIte, decide_eq_true_eq] at hm
    simp only [hp1, ↓reduceIte, decide_eq_true_eq]
    have hexp : 32 - p1 = (32 - p2) + (p2 - p1) := by omega
    rw [hexp, Nat.pow_add, ← Nat.div_div_eq_div_mul, ← Nat.div_div_eq_div_mul, hm]

/-- Reflexivity: every IPv4 address matches its own `/p` subnet for `p ≤ 32`. -/
theorem ipv4MatchesCidr_refl (ip : UInt32) (p : Nat) (hp : p ≤ 32) :
    ipv4MatchesCidr ip ip p = true := by
  unfold ipv4MatchesCidr
  have hnot : ¬(p > 32) := Nat.not_lt.mpr hp
  simp [hnot]

/-- Symmetry of CIDR matching. -/
theorem ipv4MatchesCidr_symm (ip net : UInt32) (p : Nat) :
    ipv4MatchesCidr ip net p = ipv4MatchesCidr net ip p := by
  unfold ipv4MatchesCidr
  by_cases hp : p > 32
  · simp [hp]
  · simp only [hp, ↓reduceIte]
    by_cases heq : ip.toNat / 2 ^ (32 - p) = net.toNat / 2 ^ (32 - p)
    · simp [heq]
    · have hne : net.toNat / 2 ^ (32 - p) ≠ ip.toNat / 2 ^ (32 - p) := Ne.symm heq
      simp [heq, hne]

/-- Range reflexivity at start endpoint (`start ≤ end_ → ipv4InRange start start end_ = true`). -/
theorem ipv4InRange_refl (start end_ : UInt32) (h : start ≤ end_) :
    ipv4InRange start start end_ = true := by
  unfold ipv4InRange
  have hle : start.toNat ≤ end_.toNat := h
  simp [hle]

/-- Range reflexivity at end endpoint (`start ≤ end_ → ipv4InRange end_ start end_ = true`). -/
theorem ipv4InRange_refl_end (start end_ : UInt32) (h : start ≤ end_) :
    ipv4InRange end_ start end_ = true := by
  unfold ipv4InRange
  have hle : start.toNat ≤ end_.toNat := h
  simp [hle]

/-- Inverted ranges (`end_ < start`) match no IPv4 address. -/
theorem ipv4InRange_inverted_empty (ip start end_ : UInt32) (h : end_ < start) :
    ipv4InRange ip start end_ = false := by
  unfold ipv4InRange
  have hlt : end_.toNat < start.toNat := h
  have hnot : ¬(start.toNat ≤ end_.toNat) := Nat.not_le.mpr hlt
  simp [hnot]

/-- IPv4-to-mapped-IPv6 bit embedding is injective. -/
theorem ipv4ToMappedIpv6Bits_injective (a b : UInt32)
    (h : ipv4ToMappedIpv6Bits a = ipv4ToMappedIpv6Bits b) :
    a = b := by
  unfold ipv4ToMappedIpv6Bits at h
  have hnat : a.toNat = b.toNat := by omega
  exact UInt32.eq_of_toBitVec_eq (BitVec.eq_of_toNat_eq hnat)

/-- IPv4 CIDR `/p` is bit-for-bit equivalent to IPv4-mapped IPv6 CIDR `/(96 + p)`. -/
theorem ipv6_mapped_cidr_equiv_ipv4 (ip net : UInt32) (p : Nat) (hp : p ≤ 32) :
    ipv6MatchesCidr (ipv4ToMappedIpv6Bits ip) (ipv4ToMappedIpv6Bits net) (96 + p) =
      ipv4MatchesCidr ip net p := by
  unfold ipv6MatchesCidr ipv4MatchesCidr ipv4ToMappedIpv6Bits
  have hnot1 : ¬(96 + p > 128) := by omega
  have hnot2 : ¬(p > 32) := by omega
  have hsub : 128 - (96 + p) = 32 - p := by omega
  simp only [hnot1, hnot2, ↓reduceIte, hsub]
  have hpow : 2 ^ 32 = 2 ^ p * 2 ^ (32 - p) := by
    rw [← Nat.pow_add]
    congr 1
    omega
  have hpos : 0 < 2 ^ (32 - p) := Nat.pow_pos (by decide : 0 < 2)
  have hdiv1 : (0xffff * 2 ^ 32 + ip.toNat) / 2 ^ (32 - p) =
      0xffff * 2 ^ p + ip.toNat / 2 ^ (32 - p) := by
    rw [hpow, ← Nat.mul_assoc, Nat.mul_comm (0xffff * 2 ^ p), Nat.mul_add_div hpos]
  have hdiv2 : (0xffff * 2 ^ 32 + net.toNat) / 2 ^ (32 - p) =
      0xffff * 2 ^ p + net.toNat / 2 ^ (32 - p) := by
    rw [hpow, ← Nat.mul_assoc, Nat.mul_comm (0xffff * 2 ^ p), Nat.mul_add_div hpos]
  rw [hdiv1, hdiv2]
  by_cases heq : ip.toNat / 2 ^ (32 - p) = net.toNat / 2 ^ (32 - p)
  · simp [heq]
  · have hne : 0xffff * 2 ^ p + ip.toNat / 2 ^ (32 - p) ≠
        0xffff * 2 ^ p + net.toNat / 2 ^ (32 - p) := by omega
    simp [heq, hne]

end NodeSpecs.NetBlockList
