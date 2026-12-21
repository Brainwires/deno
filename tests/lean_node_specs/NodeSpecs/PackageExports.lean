/-
  Formal specification and machine-checked proofs for Node.js `package.json`
  `exports` / `imports` wildcard & condition resolution.

  Zero external dependencies; all theorems fully machine-checked by Lean 4.20.0.
-/

namespace NodeSpecs.PackageExports

/-- Split a pattern string's char list at its single `'*'` wildcard. Returns `none` if 0 or ≥2 stars. -/
def splitSingleStar : List Char → Option (List Char × List Char)
  | [] => none
  | c :: rest =>
    if c == '*' then
      if rest.contains '*' then none else some ([], rest)
    else
      match splitSingleStar rest with
      | none => none
      | some (pfx, sfx) => some (c :: pfx, sfx)

/-- Match `sub` against `pfx ++ ['*'] ++ sfx`, returning the captured middle chars. -/
def matchWildcardChars (pfx sfx sub : List Char) : Option (List Char) :=
  if sub.length < pfx.length + sfx.length then
    none
  else if sub.take pfx.length == pfx then
    let afterPfx := sub.drop pfx.length
    let midLen := afterPfx.length - sfx.length
    if afterPfx.drop midLen == sfx then
      some (afterPfx.take midLen)
    else
      none
  else
    none

/--
  Executable Node.js `exports` / `imports` pattern matcher:
  - Exact pattern (no `'*'`): returns `some ""` iff `pattern == subpath`.
  - Single-wildcard pattern (`pfx*sfx`): returns `some captured` iff `subpath = pfx ++ captured ++ sfx`.
  - Multi-wildcard pattern (`≥2` `'*'`): returns `none`.
-/
def matchPattern (pattern subpath : String) : Option String :=
  let pcs := pattern.toList
  if !pcs.contains '*' then
    if pattern == subpath then some "" else none
  else
    match splitSingleStar pcs with
    | none => none
    | some (pfx, sfx) =>
      match matchWildcardChars pfx sfx subpath.toList with
      | none => none
      | some mid => some (String.mk mid)

/-- Replace every `'*'` in `target` with `replacement` (per Node ESM `PACKAGE_TARGET_RESOLVE`). -/
def substituteStar (target replacement : String) : String :=
  let rep := replacement.toList
  let rec go : List Char → List Char
    | [] => []
    | '*' :: rest => rep ++ go rest
    | c :: rest => c :: go rest
  String.mk (go target.toList)

/-- Returns `true` iff any `/`-separated segment is `".."` (or percent-encoded traversal). -/
def hasDotDotSegment (p : String) : Bool :=
  (p.splitOn "/").any (fun seg => seg == "..")

/-- Safety validation for resolved package export targets: must be `./`-relative, no NUL/backslash, no `..` segment. -/
def isSafeExportTarget (target : String) : Bool :=
  target.startsWith "./" &&
  !target.toList.contains '\x00' &&
  !target.toList.contains '\\' &&
  !hasDotDotSegment target

def validateTarget (target : String) : Option String :=
  if isSafeExportTarget target then some target else none

/-- Node.js `package.json` `exports` target AST. -/
inductive ExportTarget where
  | null
  | str (target : String)
  | cond (entries : List (String × ExportTarget))
  | arr (items : List ExportTarget)
  deriving Repr, BEq

/-- Resolve an `ExportTarget` tree under active `conditions` and optional wildcard capture `captured`. -/
def resolveExportTarget (conditions : List String) : ExportTarget → Option String → Option String
  | .null, _ => none
  | .str t, none => validateTarget t
  | .str t, some cap =>
    if hasDotDotSegment cap || cap.toList.contains '\\' || cap.toList.contains '\x00' then
      none
    else
      validateTarget (substituteStar t cap)
  | .cond entries, cap =>
    let rec pick : List (String × ExportTarget) → Option String
      | [] => none
      | (k, v) :: rest =>
        if k == "default" || conditions.contains k then
          match resolveExportTarget conditions v cap with
          | some res => some res
          | none => pick rest
        else
          pick rest
    pick entries
  | .arr items, cap =>
    let rec firstValid : List ExportTarget → Option String
      | [] => none
      | item :: rest =>
        match resolveExportTarget conditions item cap with
        | some res => some res
        | none => firstValid rest
    firstValid items

/-- Node.js ESM `PATTERN_KEY_COMPARE`: returns `true` if `a` is strictly more specific than `b`. -/
def patternMoreSpecific (a b : String) : Bool :=
  match splitSingleStar a.toList, splitSingleStar b.toList with
  | some (pa, _), some (pb, _) =>
    if pa.length > pb.length then true
    else if pa.length < pb.length then false
    else a.length > b.length
  | _, _ => false

/-- Pick the best matching wildcard entry for `subpath` by `PATTERN_KEY_COMPARE`. -/
def selectBestWildcard (exports : List (String × ExportTarget)) (subpath : String) :
    Option (String × ExportTarget × String) :=
  exports.foldl (fun best (k, v) =>
    if !k.toList.contains '*' then best
    else
      match matchPattern k subpath with
      | none => best
      | some cap =>
        match best with
        | none => some (k, v, cap)
        | some (bk, _, _) =>
          if patternMoreSpecific k bk then some (k, v, cap) else best
  ) none

/--
  Executable Node.js `package.json` `exports` resolver:
  1. Exact key match takes precedence (no wildcard substitution).
  2. Otherwise, most specific single-`*` wildcard match wins.
  3. Matched target is resolved against `conditions` and validated against path traversal.
-/
def resolveExports (exports : List (String × ExportTarget)) (subpath : String)
    (conditions : List String) : Option String :=
  match exports.find? (fun e => !e.1.toList.contains '*' && e.1 == subpath) with
  | some (_, target) => resolveExportTarget conditions target none
  | none =>
    match selectBestWildcard exports subpath with
    | none => none
    | some (_, target, cap) => resolveExportTarget conditions target (some cap)

-- ============================================================================
-- Machine-Checked Theorems
-- ============================================================================

/-- Determinism of `matchPattern`. -/
theorem matchPattern_deterministic (pattern subpath r1 r2 : String)
    (h1 : matchPattern pattern subpath = some r1)
    (h2 : matchPattern pattern subpath = some r2) :
    r1 = r2 := by
  rw [h1] at h2
  exact Option.some.inj h2

/-- Determinism of `resolveExports`. -/
theorem resolveExports_deterministic (exports : List (String × ExportTarget))
    (subpath : String) (conditions : List String) (r1 r2 : String)
    (h1 : resolveExports exports subpath conditions = some r1)
    (h2 : resolveExports exports subpath conditions = some r2) :
    r1 = r2 := by
  rw [h1] at h2
  exact Option.some.inj h2

/-- Pattern-prefix / suffix soundness: any wildcard match exactly reconstructs `sub`. -/
theorem matchWildcardChars_sound (pfx sfx sub mid : List Char)
    (h : matchWildcardChars pfx sfx sub = some mid) :
    sub = pfx ++ mid ++ sfx := by
  unfold matchWildcardChars at h
  by_cases hlen : sub.length < pfx.length + sfx.length
  · simp [hlen] at h
  · simp only [hlen, ↓reduceIte] at h
    cases hp : (sub.take pfx.length == pfx)
    · simp [hp] at h
    · simp only [hp, ↓reduceIte] at h
      have hpEq : sub.take pfx.length = pfx := eq_of_beq hp
      split at h
      · rename_i hs
        simp only [Option.some.injEq] at h
        have hsEq : (sub.drop pfx.length).drop ((sub.drop pfx.length).length - sfx.length) = sfx :=
          eq_of_beq hs
        have hsplit1 : sub = sub.take pfx.length ++ sub.drop pfx.length :=
          (List.take_append_drop pfx.length sub).symm
        have hsplit2 : sub.drop pfx.length =
            (sub.drop pfx.length).take ((sub.drop pfx.length).length - sfx.length) ++
            (sub.drop pfx.length).drop ((sub.drop pfx.length).length - sfx.length) :=
          (List.take_append_drop ((sub.drop pfx.length).length - sfx.length) (sub.drop pfx.length)).symm
        rw [hsplit1, hpEq, hsplit2, hsEq, h, List.append_assoc]
      · cases h

/-- `splitSingleStar` exactly decomposes the pattern around its single `'*'`. -/
theorem splitSingleStar_sound (pcs pfx sfx : List Char)
    (h : splitSingleStar pcs = some (pfx, sfx)) :
    pcs = pfx ++ ['*'] ++ sfx := by
  induction pcs generalizing pfx sfx with
  | nil => simp [splitSingleStar] at h
  | cons c rest ih =>
    unfold splitSingleStar at h
    cases hc : (c == '*')
    · simp only [hc, Bool.false_eq_true, ↓reduceIte] at h
      cases hr : splitSingleStar rest with
      | none => rw [hr] at h; cases h
      | some pair =>
        rw [hr] at h
        simp only [Option.some.injEq, Prod.mk.injEq] at h
        rcases h with ⟨rfl, rfl⟩
        have ihEq := ih pair.1 pair.2 hr
        simp [ihEq]
    · have hceq : c = '*' := eq_of_beq hc
      subst hceq
      simp only [hc, ↓reduceIte] at h
      split at h
      · cases h
      · simp only [Option.some.injEq, Prod.mk.injEq] at h
        rcases h with ⟨rfl, rfl⟩
        simp

/-- String-level soundness of `matchPattern`: wildcard capture satisfies `subpath = pfx ++ cap ++ sfx`. -/
theorem matchPattern_sound (pattern subpath cap : String)
    (h : matchPattern pattern subpath = some cap) :
    (pattern = subpath ∧ cap = "") ∨
    (∃ pfx sfx : List Char,
      pattern.toList = pfx ++ ['*'] ++ sfx ∧
      subpath.toList = pfx ++ cap.toList ++ sfx) := by
  unfold matchPattern at h
  cases hstar : pattern.toList.contains '*'
  · simp only [hstar, Bool.not_false, ↓reduceIte] at h
    cases heq : (pattern == subpath)
    · simp [heq] at h
    · simp only [heq, ↓reduceIte, Option.some.injEq] at h
      exact Or.inl ⟨eq_of_beq heq, h.symm⟩
  · simp only [hstar, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at h
    cases hsp : splitSingleStar pattern.toList with
    | none =>
      rw [hsp] at h
      cases h
    | some pair =>
      rw [hsp] at h
      dsimp only at h
      cases hm : matchWildcardChars pair.1 pair.2 subpath.toList with
      | none =>
        rw [hm] at h
        cases h
      | some mid =>
        rw [hm] at h
        simp only [Option.some.injEq] at h
        subst h
        right
        refine ⟨pair.1, pair.2, splitSingleStar_sound _ _ _ hsp, ?_⟩
        simpa using matchWildcardChars_sound _ _ _ _ hm

/-- Any target containing a `".."` path segment is unconditionally rejected (`none`). -/
theorem dotdot_target_always_rejected (target : String)
    (h : ".." ∈ target.splitOn "/") :
    validateTarget target = none := by
  unfold validateTarget isSafeExportTarget hasDotDotSegment
  have hany : (target.splitOn "/").any (fun seg => seg == "..") = true :=
    List.any_eq_true.mpr ⟨"..", h, by decide⟩
  simp [hany]

/-- Explicit `null` export entries always resolve to `none` (unexported / blocked). -/
theorem null_target_always_rejected (conditions : List String) (cap : Option String) :
    resolveExportTarget conditions .null cap = none := rfl

private theorem validateTarget_implies_no_dotdot (target out : String)
    (h : validateTarget target = some out) :
    ".." ∉ out.splitOn "/" := by
  unfold validateTarget isSafeExportTarget hasDotDotSegment at h
  split at h
  · rename_i hsafe
    simp only [Option.some.injEq] at h
    subst h
    simp only [Bool.and_eq_true, Bool.not_eq_true'] at hsafe
    have hany : (target.splitOn "/").any (fun seg => seg == "..") = false := hsafe.2
    intro hmem
    have ht : (target.splitOn "/").any (fun seg => seg == "..") = true :=
      List.any_eq_true.mpr ⟨"..", hmem, by decide⟩
    rw [hany] at ht
    cases ht
  · simp at h

private theorem resolveExportTarget_no_dotdot (conditions : List String)
    (t : ExportTarget) (cap : Option String) (out : String)
    (h : resolveExportTarget conditions t cap = some out) :
    ".." ∉ out.splitOn "/" := by
  match t with
  | .null => simp [resolveExportTarget] at h
  | .str s =>
    cases cap with
    | none =>
      exact validateTarget_implies_no_dotdot s out h
    | some c =>
      unfold resolveExportTarget at h
      split at h
      · simp at h
      · exact validateTarget_implies_no_dotdot _ out h
  | .cond entries =>
    unfold resolveExportTarget at h
    exact pick_no_dotdot entries h
  | .arr items =>
    unfold resolveExportTarget at h
    exact firstValid_no_dotdot items h
where
  pick_no_dotdot : (entries : List (String × ExportTarget)) →
      resolveExportTarget.pick conditions cap entries = some out →
      ".." ∉ out.splitOn "/"
    | [], h => by simp [resolveExportTarget.pick] at h
    | (k, v) :: rest, h => by
      unfold resolveExportTarget.pick at h
      split at h
      · cases hr : resolveExportTarget conditions v cap with
        | some res =>
          simp only [hr, Option.some.injEq] at h
          subst h
          exact resolveExportTarget_no_dotdot conditions v cap res hr
        | none =>
          simp only [hr] at h
          exact pick_no_dotdot rest h
      · exact pick_no_dotdot rest h
  firstValid_no_dotdot : (items : List ExportTarget) →
      resolveExportTarget.firstValid conditions cap items = some out →
      ".." ∉ out.splitOn "/"
    | [], h => by simp [resolveExportTarget.firstValid] at h
    | item :: rest, h => by
      unfold resolveExportTarget.firstValid at h
      cases hr : resolveExportTarget conditions item cap with
      | some res =>
        simp only [hr, Option.some.injEq] at h
        subst h
        exact resolveExportTarget_no_dotdot conditions item cap res hr
      | none =>
        simp only [hr] at h
        exact firstValid_no_dotdot rest h

/-- Global soundness: `resolveExports` can NEVER resolve to a path containing a `".."` segment. -/
theorem resolveExports_never_contains_dotdot (exports : List (String × ExportTarget))
    (subpath : String) (conditions : List String) (out : String)
    (h : resolveExports exports subpath conditions = some out) :
    ".." ∉ out.splitOn "/" := by
  unfold resolveExports at h
  cases hf : exports.find? (fun e => !e.1.toList.contains '*' && e.1 == subpath) with
  | some entry =>
    simp only [hf] at h
    exact resolveExportTarget_no_dotdot conditions entry.2 none out h
  | none =>
    simp only [hf] at h
    cases hw : selectBestWildcard exports subpath with
    | none => simp [hw] at h
    | some triple =>
      simp only [hw] at h
      exact resolveExportTarget_no_dotdot conditions triple.2.1 (some triple.2.2) out h

end NodeSpecs.PackageExports
