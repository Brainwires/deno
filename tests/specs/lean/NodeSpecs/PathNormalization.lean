/-
  Formal specification and machine-checked proofs for POSIX path normalization
  (`node:path` `path.posix.normalize`) and VFS root confinement (`vfsResolve`).

  Zero external dependencies; all theorems fully machine-checked by Lean 4.20.0.
-/

namespace NodeSpecs.PathNormalization

def hasChar (s : String) (c : Char) : Bool :=
  s.toList.contains c

def strStartsWith (s pfx : String) : Bool :=
  pfx.toList.isPrefixOf s.toList

def strEndsWith (s sfx : String) : Bool :=
  sfx.toList.reverse.isPrefixOf s.toList.reverse

def splitSlashAux : List Char → List Char → List String
  | [], acc => [String.mk acc.reverse]
  | c :: rest, acc =>
    if c == '/' then
      String.mk acc.reverse :: splitSlashAux rest []
    else
      splitSlashAux rest (c :: acc)

def splitSlash (s : String) : List String :=
  splitSlashAux s.toList []

/-- Core segment-stack normalization matching Node.js `path.posix.normalize`. -/
def normalizeSegsAux (allowAboveRoot : Bool) : List String → List String → List String
  | [], acc => acc.reverse
  | seg :: rest, acc =>
    if seg == "" || seg == "." then
      normalizeSegsAux allowAboveRoot rest acc
    else if seg == ".." then
      match acc with
      | top :: tail =>
        if top != ".." then
          normalizeSegsAux allowAboveRoot rest tail
        else if allowAboveRoot then
          normalizeSegsAux allowAboveRoot rest (".." :: acc)
        else
          normalizeSegsAux allowAboveRoot rest acc
      | [] =>
        if allowAboveRoot then
          normalizeSegsAux allowAboveRoot rest [".."]
        else
          normalizeSegsAux allowAboveRoot rest []
    else
      normalizeSegsAux allowAboveRoot rest (seg :: acc)

def normalizeSegs (allowAboveRoot : Bool) (segs : List String) : List String :=
  normalizeSegsAux allowAboveRoot segs []

/-- Executable formal spec for `path.posix.normalize`. -/
def normalizePosix (p : String) : String :=
  if p.isEmpty then "."
  else
    let isAbs := strStartsWith p "/"
    let hasTrailing := strEndsWith p "/"
    let norm := normalizeSegs (!isAbs) (splitSlash p)
    let joined := String.intercalate "/" norm
    let body0 := if joined.isEmpty && !isAbs then "." else joined
    let body := if !body0.isEmpty && hasTrailing then body0 ++ "/" else body0
    if isAbs then "/" ++ body else body

/-- Strict VFS relative segment resolver: returns `none` if any `..` underflows root. -/
def resolveVfsSegs : List String → List String → Option (List String)
  | [], acc => some acc.reverse
  | seg :: rest, acc =>
    if seg == "" || seg == "." then
      resolveVfsSegs rest acc
    else if seg == ".." then
      match acc with
      | [] => none
      | _ :: tail => resolveVfsSegs rest tail
    else
      resolveVfsSegs rest (seg :: acc)

/-- Canonical absolute root path with no trailing slash (except `"/"` itself). -/
def cleanRoot (root : String) : String :=
  let segs := normalizeSegs false (splitSlash root)
  "/" ++ String.intercalate "/" segs

/--
  Confined VFS path resolution: resolves relative path `rel` strictly inside
  absolute directory `root`, rejecting NUL bytes, backslashes, absolute `rel`,
  non-absolute `root`, and any `..` traversal escaping `root`.
-/
def vfsResolve (root rel : String) : Option String :=
  if !strStartsWith root "/" || hasChar root '\x00' then none
  else if hasChar rel '\x00' || hasChar rel '\\' || strStartsWith rel "/" then none
  else
    match resolveVfsSegs (splitSlash rel) [] with
    | none => none
    | some relSegs =>
      let cr := cleanRoot root
      if relSegs.isEmpty then
        some cr
      else if cr == "/" then
        some ("/" ++ String.intercalate "/" relSegs)
      else
        some (cr ++ "/" ++ String.intercalate "/" relSegs)

-- ============================================================================
-- Helper predicates & lemmas
-- ============================================================================

def IsCleanSeg (s : String) : Prop :=
  s ≠ "" ∧ s ≠ "." ∧ s ≠ ".."

def AllClean (l : List String) : Prop :=
  ∀ s ∈ l, IsCleanSeg s

/-- A normalized relative segment list has zero or more leading `".."` followed by clean segments. -/
def IsNormRel : List String → Prop
  | [] => True
  | s :: rest =>
    if s = ".." then IsNormRel rest
    else IsCleanSeg s ∧ AllClean rest

/-- Accumulator invariant for `normalizeSegsAux true`: reversed `IsNormRel`. -/
def IsNormRelAcc : List String → Prop
  | [] => True
  | s :: rest =>
    if s = ".." then ∀ x ∈ rest, x = ".."
    else IsCleanSeg s ∧ IsNormRelAcc rest

private theorem isCleanSeg_of_branches {s : String}
    (h1 : (s == "" || s == ".") = false) (h2 : (s == "..") = false) :
    IsCleanSeg s := by
  refine ⟨?_, ?_, ?_⟩
  · intro heq; subst heq; simp at h1
  · intro heq; subst heq; simp at h1
  · intro heq; subst heq; simp at h2

private theorem normalizeSegsAux_false_clean (segs acc : List String)
    (hacc : AllClean acc) :
    AllClean (normalizeSegsAux false segs acc) := by
  induction segs generalizing acc with
  | nil =>
    simp only [normalizeSegsAux, AllClean, List.mem_reverse]
    exact hacc
  | cons s rest ih =>
    unfold normalizeSegsAux
    cases h1 : (s == "" || s == ".")
    · simp only [Bool.false_eq_true, ↓reduceIte]
      cases h2 : (s == "..")
      · simp only [Bool.false_eq_true, ↓reduceIte]
        apply ih
        intro x hx
        simp [List.mem_cons] at hx
        cases hx with
        | inl heq => subst heq; exact isCleanSeg_of_branches h1 h2
        | inr hmem => exact hacc x hmem
      · simp only [↓reduceIte]
        cases acc with
        | nil =>
          simp only [Bool.false_eq_true, ↓reduceIte]
          exact ih [] hacc
        | cons top tail =>
          have htop : IsCleanSeg top := hacc top (by simp)
          have hne : (top != "..") = true := by
            simp only [bne_iff_ne, ne_eq]
            exact htop.2.2
          simp only [hne, ↓reduceIte]
          apply ih
          intro x hx
          exact hacc x (by simp [hx])
    · simp only [↓reduceIte]
      exact ih acc hacc

theorem normalizeSegs_abs_all_clean (segs : List String) :
    AllClean (normalizeSegs false segs) :=
  normalizeSegsAux_false_clean segs [] (by intro _ h; cases h)

private theorem normalizeSegsAux_clean_id (allowAboveRoot : Bool) (segs acc : List String)
    (hclean : AllClean segs) :
    normalizeSegsAux allowAboveRoot segs acc = acc.reverse ++ segs := by
  induction segs generalizing acc with
  | nil =>
    simp [normalizeSegsAux]
  | cons s rest ih =>
    have hs : IsCleanSeg s := hclean s (by simp)
    have hrest : AllClean rest := fun x hx => hclean x (by simp [hx])
    have h1 : (s == "" || s == ".") = false := by
      simp only [Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq]
      exact ⟨hs.1, hs.2.1⟩
    have h2 : (s == "..") = false := by
      simp only [beq_eq_false_iff_ne, ne_eq]
      exact hs.2.2
    unfold normalizeSegsAux
    simp only [h1, h2, Bool.false_eq_true, ↓reduceIte]
    rw [ih (s :: acc) hrest]
    simp [List.reverse_cons, List.append_assoc]

/-- Idempotence of segment normalization on any already-clean segment list. -/
theorem normalizeSegs_idempotent_on_clean (allowAboveRoot : Bool) (segs : List String)
    (hclean : AllClean segs) :
    normalizeSegs allowAboveRoot segs = segs := by
  unfold normalizeSegs
  rw [normalizeSegsAux_clean_id allowAboveRoot segs [] hclean]
  simp

/-- Full idempotence of absolute POSIX segment normalization. -/
theorem normalizeSegs_abs_idempotent (segs : List String) :
    normalizeSegs false (normalizeSegs false segs) = normalizeSegs false segs :=
  normalizeSegs_idempotent_on_clean false (normalizeSegs false segs) (normalizeSegs_abs_all_clean segs)

private theorem isNormRel_of_all_dotdot (l : List String) (h : ∀ x ∈ l, x = "..") :
    IsNormRel l := by
  induction l with
  | nil => simp [IsNormRel]
  | cons y ys ih =>
    have hy : y = ".." := h y (by simp)
    have hys : ∀ x ∈ ys, x = ".." := fun x hx => h x (by simp [hx])
    simp only [IsNormRel, hy, ↓reduceIte]
    exact ih hys

private theorem all_dotdot_reverse_isNormRel (l : List String) (h : ∀ x ∈ l, x = "..") :
    IsNormRel l.reverse :=
  isNormRel_of_all_dotdot l.reverse (fun x hx => h x (List.mem_reverse.mp hx))

private theorem isNormRel_append_clean (l : List String) (x : String)
    (hl : IsNormRel l) (hx : IsCleanSeg x) :
    IsNormRel (l ++ [x]) := by
  induction l with
  | nil =>
    simp only [List.nil_append, IsNormRel]
    have hne : x ≠ ".." := hx.2.2
    simp only [hne, ↓reduceIte]
    exact ⟨hx, by intro _ h; cases h⟩
  | cons a rest ih =>
    simp only [List.cons_append, IsNormRel]
    by_cases ha : a = ".."
    · simp only [ha, ↓reduceIte]
      simp only [IsNormRel, ha, ↓reduceIte] at hl
      exact ih hl
    · simp only [ha, ↓reduceIte]
      simp only [IsNormRel, ha, ↓reduceIte] at hl
      refine ⟨hl.1, ?_⟩
      intro y hy
      simp only [List.mem_append, List.mem_singleton] at hy
      cases hy with
      | inl hm => exact hl.2 y hm
      | inr heq => subst heq; exact hx

private theorem isNormRelAcc_reverse (acc : List String) (h : IsNormRelAcc acc) :
    IsNormRel acc.reverse := by
  induction acc with
  | nil => simp [IsNormRel]
  | cons a rest ih =>
    simp only [IsNormRelAcc] at h
    by_cases ha : a = ".."
    · simp only [ha, ↓reduceIte] at h
      apply all_dotdot_reverse_isNormRel (a :: rest)
      intro x hx
      simp [List.mem_cons] at hx
      cases hx with
      | inl heq => exact heq.trans ha
      | inr hm => exact h x hm
    · simp only [ha, ↓reduceIte] at h
      rw [List.reverse_cons]
      exact isNormRel_append_clean rest.reverse a (ih h.2) h.1

private theorem normalizeSegsAux_true_inv (segs acc : List String)
    (hacc : IsNormRelAcc acc) :
    IsNormRel (normalizeSegsAux true segs acc) := by
  induction segs generalizing acc with
  | nil =>
    simp only [normalizeSegsAux]
    exact isNormRelAcc_reverse acc hacc
  | cons s rest ih =>
    unfold normalizeSegsAux
    cases h1 : (s == "" || s == ".")
    · simp only [Bool.false_eq_true, ↓reduceIte]
      cases h2 : (s == "..")
      · simp only [Bool.false_eq_true, ↓reduceIte]
        have hs : IsCleanSeg s := isCleanSeg_of_branches h1 h2
        apply ih
        simp only [IsNormRelAcc, hs.2.2, ↓reduceIte]
        exact ⟨hs, hacc⟩
      · simp only [↓reduceIte]
        cases acc with
        | nil =>
          simp only [↓reduceIte]
          apply ih
          simp [IsNormRelAcc]
        | cons top tail =>
          by_cases htop : top = ".."
          · have hne : (top != "..") = false := by simp [htop]
            simp only [hne, Bool.false_eq_true, ↓reduceIte]
            apply ih
            simp only [IsNormRelAcc, ↓reduceIte]
            simp only [IsNormRelAcc, htop, ↓reduceIte] at hacc
            intro x hx
            simp [List.mem_cons] at hx
            cases hx with
            | inl heq => exact heq.trans htop
            | inr hm => exact hacc x hm
          · have hne : (top != "..") = true := by simp [htop]
            simp only [hne, ↓reduceIte]
            simp only [IsNormRelAcc, htop, ↓reduceIte] at hacc
            exact ih tail hacc.2
    · simp only [↓reduceIte]
      exact ih acc hacc

private theorem normalizeSegsAux_true_id (segs acc : List String)
    (hsegs : IsNormRel segs) (hacc : ∀ x ∈ acc, x = "..") :
    normalizeSegsAux true segs acc = acc.reverse ++ segs := by
  induction segs generalizing acc with
  | nil => simp [normalizeSegsAux]
  | cons s rest ih =>
    simp only [IsNormRel] at hsegs
    by_cases hs : s = ".."
    · subst hs
      simp only [↓reduceIte] at hsegs
      have h1 : ((".." : String) == "" || (".." : String) == ".") = false := by decide
      have h2 : ((".." : String) == "..") = true := by decide
      unfold normalizeSegsAux
      simp only [h1, h2, Bool.false_eq_true, ↓reduceIte]
      cases acc with
      | nil =>
        rw [ih [".."] hsegs (by intro x hx; simp at hx; exact hx)]
        simp
      | cons top tail =>
        have htop : top = ".." := hacc top (by simp)
        have hne : (top != "..") = false := by simp [htop]
        simp only [hne, Bool.false_eq_true, ↓reduceIte]
        rw [ih (".." :: top :: tail) hsegs (by
          intro x hx
          simp [List.mem_cons] at hx
          rcases hx with rfl | rfl | hm
          · rfl
          · exact htop
          · exact hacc x (by simp [hm]))]
        simp [List.reverse_cons, List.append_assoc]
    · simp only [hs, ↓reduceIte] at hsegs
      have hall : AllClean (s :: rest) := by
        intro x hx
        simp [List.mem_cons] at hx
        cases hx with
        | inl heq => subst heq; exact hsegs.1
        | inr hm => exact hsegs.2 x hm
      exact normalizeSegsAux_clean_id true (s :: rest) acc hall

/-- Full idempotence of POSIX segment normalization for both absolute and relative paths. -/
theorem normalizeSegs_idempotent (allowAboveRoot : Bool) (segs : List String) :
    normalizeSegs allowAboveRoot (normalizeSegs allowAboveRoot segs) =
      normalizeSegs allowAboveRoot segs := by
  cases allowAboveRoot with
  | false => exact normalizeSegs_abs_idempotent segs
  | true =>
    have hnorm : IsNormRel (normalizeSegs true segs) :=
      normalizeSegsAux_true_inv segs [] (by simp [IsNormRelAcc])
    unfold normalizeSegs
    rw [normalizeSegsAux_true_id (normalizeSegsAux true segs []) [] hnorm (by intro _ h; cases h)]
    simp

-- ============================================================================
-- VFS Confinement Theorems
-- ============================================================================

private theorem resolveVfsSegs_all_clean (segs acc out : List String)
    (hacc : AllClean acc) (h : resolveVfsSegs segs acc = some out) :
    AllClean out := by
  induction segs generalizing acc out with
  | nil =>
    simp only [resolveVfsSegs, Option.some.injEq] at h
    subst h
    intro x hx
    exact hacc x (List.mem_reverse.mp hx)
  | cons s rest ih =>
    unfold resolveVfsSegs at h
    cases h1 : (s == "" || s == ".")
    · simp only [h1, Bool.false_eq_true, ↓reduceIte] at h
      cases h2 : (s == "..")
      · simp only [h2, Bool.false_eq_true, ↓reduceIte] at h
        apply ih (s :: acc) out _ h
        intro x hx
        simp [List.mem_cons] at hx
        cases hx with
        | inl heq => subst heq; exact isCleanSeg_of_branches h1 h2
        | inr hm => exact hacc x hm
      · simp only [h2, ↓reduceIte] at h
        cases acc with
        | nil => simp at h
        | cons top tail =>
          exact ih tail out (fun x hx => hacc x (by simp [hx])) h
    · simp only [h1, ↓reduceIte] at h
      exact ih acc out hacc h

/-- No `".."`, `"."`, or empty segment can ever appear in resolved VFS segments. -/
theorem resolveVfsSegs_no_dot_or_dotdot (segs out : List String)
    (h : resolveVfsSegs segs [] = some out) :
    ∀ s ∈ out, s ≠ "" ∧ s ≠ "." ∧ s ≠ ".." :=
  resolveVfsSegs_all_clean segs [] out (by intro _ h; cases h) h

/-- Leading `".."` immediately fails VFS resolution (cannot escape root). -/
theorem resolveVfsSegs_dotdot_at_root_rejected (rest : List String) :
    resolveVfsSegs (".." :: rest) [] = none := by
  have h1 : ((".." : String) == "" || (".." : String) == ".") = false := by decide
  have h2 : ((".." : String) == "..") = true := by decide
  simp [resolveVfsSegs, h1, h2]

/-- `vfsResolve` always rejects non-absolute roots. -/
theorem vfsResolve_rejects_relative_root (root rel : String)
    (h : strStartsWith root "/" = false) :
    vfsResolve root rel = none := by
  simp [vfsResolve, h]

/-- `vfsResolve` always rejects absolute relative-path arguments. -/
theorem vfsResolve_rejects_absolute_rel (root rel : String)
    (h : strStartsWith rel "/" = true) :
    vfsResolve root rel = none := by
  unfold vfsResolve
  by_cases h1 : (!strStartsWith root "/" || hasChar root '\x00') = true
  · simp [h1]
  · simp [h1, h]

/-- `vfsResolve` always rejects NUL bytes in `rel`. -/
theorem vfsResolve_rejects_nul (root rel : String)
    (h : hasChar rel '\x00' = true) :
    vfsResolve root rel = none := by
  unfold vfsResolve
  by_cases h1 : (!strStartsWith root "/" || hasChar root '\x00') = true
  · simp [h1]
  · simp [h1, h]

/-- `vfsResolve` always rejects backslashes in `rel`. -/
theorem vfsResolve_rejects_backslash (root rel : String)
    (h : hasChar rel '\\' = true) :
    vfsResolve root rel = none := by
  unfold vfsResolve
  by_cases h1 : (!strStartsWith root "/" || hasChar root '\x00') = true
  · simp [h1]
  · simp [h1, h]

/-- `vfsResolve` rejects `".."` escaping root. -/
theorem vfsResolve_rejects_parent_escape (root : String) :
    vfsResolve root ".." = none := by
  unfold vfsResolve
  by_cases h1 : (!strStartsWith root "/" || hasChar root '\x00') = true
  · simp [h1]
  · simp only [h1, Bool.false_eq_true, ↓reduceIte]
    have hrel : (hasChar ".." '\x00' || hasChar ".." '\\' || strStartsWith ".." "/") = false := by decide
    have hsplit : splitSlash ".." = [".."] := by decide
    simp only [hrel, Bool.false_eq_true, ↓reduceIte, hsplit, resolveVfsSegs_dotdot_at_root_rejected]

/--
  Absolute-prefix confinement invariant: every path returned by `vfsResolve root rel`
  is either `cleanRoot root` itself, or strictly underneath `cleanRoot root` separated by `"/"`,
  with clean relative segments (no `".."`, `"."`, or empty segments).
-/
theorem vfsResolve_confined_to_root (root rel out : String)
    (h : vfsResolve root rel = some out) :
    out = cleanRoot root ∨
    (∃ relSegs : List String,
      relSegs ≠ [] ∧
      AllClean relSegs ∧
      out = (if cleanRoot root == "/" then "/" else cleanRoot root ++ "/") ++
              String.intercalate "/" relSegs) := by
  unfold vfsResolve at h
  by_cases h1 : (!strStartsWith root "/" || hasChar root '\x00') = true
  · simp [h1] at h
  · simp only [h1, Bool.false_eq_true, ↓reduceIte] at h
    by_cases h2 : (hasChar rel '\x00' || hasChar rel '\\' || strStartsWith rel "/") = true
    · simp [h2] at h
    · simp only [h2, Bool.false_eq_true, ↓reduceIte] at h
      cases hres : resolveVfsSegs (splitSlash rel) [] with
      | none => simp [hres] at h
      | some relSegs =>
        simp only [hres] at h
        have hclean := resolveVfsSegs_all_clean _ [] relSegs (by intro _ hm; cases hm) hres
        cases hEmpty : relSegs.isEmpty with
        | true =>
          simp only [hEmpty, ↓reduceIte, Option.some.injEq] at h
          exact Or.inl h.symm
        | false =>
          simp only [hEmpty, Bool.false_eq_true, ↓reduceIte] at h
          have hne : relSegs ≠ [] := by
            intro heq; subst heq; simp at hEmpty
          right
          refine ⟨relSegs, hne, hclean, ?_⟩
          cases hcr : (cleanRoot root == "/") with
          | true =>
            simp only [hcr, ↓reduceIte, Option.some.injEq] at h
            exact h.symm
          | false =>
            simp only [hcr, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at h
            exact h.symm

end NodeSpecs.PathNormalization
