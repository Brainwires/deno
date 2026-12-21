/-
  Formal specification and machine-checked proofs for `node_shim` `--permission`
  to Deno permission flag translation soundness.

  Proves:
  1. Path-segment boundary safety (`/tmp/a` NEVER authorizes `/tmp/ab`).
  2. No privilege widening: every access granted by Deno under translated flags
     was authorized by Node's `--permission` configuration.

  Zero external dependencies; all theorems fully machine-checked by Lean 4.20.0.
-/

namespace NodeSpecs.PermissionSoundness

/-- Strip all trailing `'/'` characters while preserving root `"/"`. -/
def stripTrailingSlashesChars (cs : List Char) : List Char :=
  let trimmed := (cs.reverse.dropWhile (fun c => c == '/')).reverse
  if trimmed.isEmpty && !cs.isEmpty then ['/'] else trimmed

def stripTrailingSlashes (s : String) : String :=
  String.mk (stripTrailingSlashesChars s.toList)

def strStartsWith (s pfx : String) : Bool :=
  pfx.toList.isPrefixOf s.toList

def splitSlashAux : List Char → List Char → List String
  | [], acc => [String.mk acc.reverse]
  | c :: rest, acc =>
    if c == '/' then
      String.mk acc.reverse :: splitSlashAux rest []
    else
      splitSlashAux rest (c :: acc)

def splitSlash (s : String) : List String :=
  splitSlashAux s.toList []

def hasDotDot (p : String) : Bool :=
  (splitSlash p).any (fun seg => seg == "..")

/--
  Segment-boundary-safe allowlist matcher:
  - Rejects empty `allowed`, empty `target`, NUL bytes, or unnormalized `".."` segments.
  - Root `"/"` matches any absolute normalized path starting with `"/"`.
  - Otherwise, `target` matches `allowed` iff `strip(target) == strip(allowed)` or
    `strip(target)` starts with `strip(allowed) ++ "/"`.
  - Crucially, `"/tmp/a"` NEVER matches `"/tmp/ab"`.
-/
def pathMatchesAllowlist (target allowed : String) : Bool :=
  if target.isEmpty || allowed.isEmpty then false
  else if target.toList.contains '\x00' || allowed.toList.contains '\x00' then false
  else if hasDotDot target || hasDotDot allowed then false
  else
    let a := stripTrailingSlashes allowed
    let t := stripTrailingSlashes target
    if a == "/" then
      strStartsWith t "/"
    else
      t == a || strStartsWith t (a ++ "/")

/-- Scope for path-based permissions (filesystem read / write). -/
inductive PathScope where
  | deny
  | allowAll
  | allowPaths (paths : List String)
  deriving Repr, DecidableEq, BEq

def scopeGrantsPath (scope : PathScope) (target : String) : Bool :=
  match scope with
  | .deny => false
  | .allowAll => true
  | .allowPaths paths => paths.any (fun allowed => pathMatchesAllowlist target allowed)

/-- Node.js `--permission` CLI configuration. -/
structure NodePermConfig where
  permissionEnabled : Bool
  fsRead : PathScope
  fsWrite : PathScope
  allowChildProcess : Bool
  allowWorker : Bool
  allowAddons : Bool
  allowWasi : Bool
  allowNet : Bool
  allowEnv : Bool
  deriving Repr, DecidableEq, BEq

/-- Translated Deno permission flags emitted by `node_shim`. -/
structure DenoPermFlags where
  allowRead : PathScope
  allowWrite : PathScope
  allowRun : Bool
  allowFfi : Bool
  allowNet : Bool
  allowEnv : Bool
  allowSys : Bool
  deriving Repr, DecidableEq, BEq

/-- Runtime capability access request. -/
inductive AccessRequest where
  | fsRead (path : String)
  | fsWrite (path : String)
  | childProcess
  | nativeAddon
  | netAccess
  | envAccess
  | sysInfo
  deriving Repr, DecidableEq, BEq

/--
  Translate Node.js `--permission` flags into Deno permission flags.
  When `--permission` is off, Node grants unrestricted access.
  When `--permission` is on, every Deno flag is strictly bounded by the
  corresponding Node permission (and `allowSys` is never widened).
-/
def translateNodePerms (cfg : NodePermConfig) : DenoPermFlags :=
  if !cfg.permissionEnabled then
    {
      allowRead := .allowAll
      allowWrite := .allowAll
      allowRun := true
      allowFfi := true
      allowNet := true
      allowEnv := true
      allowSys := true
    }
  else
    {
      allowRead := cfg.fsRead
      allowWrite := cfg.fsWrite
      allowRun := cfg.allowChildProcess
      allowFfi := cfg.allowAddons
      allowNet := cfg.allowNet
      allowEnv := cfg.allowEnv
      allowSys := false
    }

/-- Ground-truth authorization predicate under Node's permission model. -/
def nodeGrants (cfg : NodePermConfig) (req : AccessRequest) : Bool :=
  if !cfg.permissionEnabled then true
  else
    match req with
    | .fsRead p => scopeGrantsPath cfg.fsRead p
    | .fsWrite p => scopeGrantsPath cfg.fsWrite p
    | .childProcess => cfg.allowChildProcess
    | .nativeAddon => cfg.allowAddons
    | .netAccess => cfg.allowNet
    | .envAccess => cfg.allowEnv
    | .sysInfo => false

/-- Ground-truth authorization predicate under Deno's permission model. -/
def denoGrants (flags : DenoPermFlags) (req : AccessRequest) : Bool :=
  match req with
  | .fsRead p => scopeGrantsPath flags.allowRead p
  | .fsWrite p => scopeGrantsPath flags.allowWrite p
  | .childProcess => flags.allowRun
  | .nativeAddon => flags.allowFfi
  | .netAccess => flags.allowNet
  | .envAccess => flags.allowEnv
  | .sysInfo => flags.allowSys

-- ============================================================================
-- Machine-Checked Theorems
-- ============================================================================

/--
  Main security theorem — **No Privilege Widening**:
  If Deno grants an access under `translateNodePerms cfg`, then Node's
  permission model ALSO grants that access.
-/
theorem no_privilege_widening (cfg : NodePermConfig) (req : AccessRequest)
    (h : denoGrants (translateNodePerms cfg) req = true) :
    nodeGrants cfg req = true := by
  cases he : cfg.permissionEnabled with
  | false =>
    simp [nodeGrants, he]
  | true =>
    cases req <;> simp_all [translateNodePerms, denoGrants, nodeGrants]

/-- Exact equivalence: `translateNodePerms` preserves every Node permission decision without widening or losing semantics. -/
theorem translateNodePerms_exact (cfg : NodePermConfig) (req : AccessRequest) :
    denoGrants (translateNodePerms cfg) req = nodeGrants cfg req := by
  cases he : cfg.permissionEnabled with
  | false =>
    cases req <;> simp [translateNodePerms, denoGrants, nodeGrants, scopeGrantsPath, he]
  | true =>
    cases req <;> simp [translateNodePerms, denoGrants, nodeGrants, he]

/-- Concrete path-boundary safety: `"/tmp/a"` NEVER authorizes `"/tmp/ab"`. -/
theorem path_boundary_tmp_a_not_tmp_ab :
    pathMatchesAllowlist "/tmp/ab" "/tmp/a" = false := by decide

/-- Concrete path-boundary safety with trailing slash: `"/tmp/a/"` NEVER authorizes `"/tmp/ab"`. -/
theorem path_boundary_tmp_a_slash_not_tmp_ab :
    pathMatchesAllowlist "/tmp/ab" "/tmp/a/" = false := by decide

/-- Concrete child authorization: `"/tmp/a"` DOES authorize `"/tmp/a/file.txt"`. -/
theorem path_boundary_tmp_a_allows_child :
    pathMatchesAllowlist "/tmp/a/file.txt" "/tmp/a" = true := by decide

/-- General path-prefix boundary safety: non-root match must be exact or separated by `"/"`. -/
theorem pathMatchesAllowlist_boundary_invariant (target allowed : String)
    (hNotRoot : stripTrailingSlashes allowed ≠ "/")
    (h : pathMatchesAllowlist target allowed = true) :
    stripTrailingSlashes target = stripTrailingSlashes allowed ∨
    strStartsWith (stripTrailingSlashes target) (stripTrailingSlashes allowed ++ "/") = true := by
  unfold pathMatchesAllowlist at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · have hne : (stripTrailingSlashes allowed == "/") = false := by
          simp [hNotRoot]
        simp only [hne, Bool.false_eq_true, ↓reduceIte, Bool.or_eq_true, beq_iff_eq] at h
        exact h

/-- Any unnormalized target containing a `".."` segment is always rejected. -/
theorem pathMatchesAllowlist_rejects_dotdot (target allowed : String)
    (h : ".." ∈ splitSlash target) :
    pathMatchesAllowlist target allowed = false := by
  unfold pathMatchesAllowlist
  have hdd : hasDotDot target = true :=
    List.any_eq_true.mpr ⟨"..", h, by decide⟩
  by_cases h1 : (target.isEmpty || allowed.isEmpty) = true
  · simp only [h1, ↓reduceIte]
  · simp only [h1, Bool.false_eq_true, ↓reduceIte]
    by_cases h2 : (target.toList.contains '\x00' || allowed.toList.contains '\x00') = true
    · simp only [h2, ↓reduceIte]
    · simp only [h2, Bool.false_eq_true, ↓reduceIte, hdd, Bool.true_or, ↓reduceIte]

/-- Under `--permission` with all defaults closed, every restricted access is denied. -/
theorem strict_permission_denies_all (req : AccessRequest) :
    let strictCfg : NodePermConfig := {
      permissionEnabled := true
      fsRead := .deny
      fsWrite := .deny
      allowChildProcess := false
      allowWorker := false
      allowAddons := false
      allowWasi := false
      allowNet := false
      allowEnv := false
    }
    denoGrants (translateNodePerms strictCfg) req = false := by
  cases req <;> rfl

end NodeSpecs.PermissionSoundness
