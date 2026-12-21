import Lean.Data.Json
import NodeSpecs

open Lean (Json ToJson toJson)
open NodeSpecs.PathNormalization
open NodeSpecs.HttpFraming
open NodeSpecs.PackageExports
open NodeSpecs.NetBlockList
open NodeSpecs.PermissionSoundness
open NodeSpecs.BufferWebSocket

private def getStr (j : Json) (k : String) : Except String String :=
  match j.getObjVal? k with
  | .ok v => v.getStr?
  | .error e => .error e

private def getBool (j : Json) (k : String) : Except String Bool :=
  match j.getObjVal? k with
  | .ok v => v.getBool?
  | .error e => .error e

private def getNat (j : Json) (k : String) : Except String Nat :=
  match j.getObjVal? k with
  | .ok v => v.getNat?
  | .error e => .error e

private def getStrList (j : Json) (k : String) : Except String (List String) := do
  match j.getObjVal? k with
  | .error _ => return []
  | .ok Json.null => return []
  | .ok v =>
    let arr ← v.getArr?
    arr.toList.mapM (fun el => el.getStr?)

private def getByteArray (j : Json) (k : String) : Except String ByteArray := do
  let arr ← (← j.getObjVal? k).getArr?
  let mut out := ByteArray.emptyWithCapacity arr.size
  for el in arr do
    let n ← el.getNat?
    if n > 255 then
      throw s!"byte out of range: {n}"
    out := out.push (UInt8.ofNat n)
  return out

private def byteArrayToJson (ba : ByteArray) : Json :=
  Json.arr (ba.data.map (fun b => toJson b.toNat))

private def parseIpv4Field (j : Json) (k : String) : Except String UInt32 := do
  let v ← j.getObjVal? k
  match v.getNat? with
  | .ok n =>
    if n < 4294967296 then
      return UInt32.ofNat n
    else
      throw s!"ipv4 uint32 out of range: {n}"
  | .error _ =>
    let s ← v.getStr?
    match parseIpv4 s with
    | some ip => return ip
    | none => throw s!"invalid ipv4 address: {s}"

private def parseH2State (s : String) : Except String H2State :=
  match s with
  | "idle" => .ok .idle
  | "reservedLocal" => .ok .reservedLocal
  | "reservedRemote" => .ok .reservedRemote
  | "open" => .ok .open_
  | "halfClosedLocal" => .ok .halfClosedLocal
  | "halfClosedRemote" => .ok .halfClosedRemote
  | "closed" => .ok .closed
  | other => .error s!"unknown H2State: {other}"

private def h2StateToStr : H2State → String
  | .idle => "idle"
  | .reservedLocal => "reservedLocal"
  | .reservedRemote => "reservedRemote"
  | .open_ => "open"
  | .halfClosedLocal => "halfClosedLocal"
  | .halfClosedRemote => "halfClosedRemote"
  | .closed => "closed"

private def parseH2Event (s : String) : Except String H2Event :=
  match s with
  | "sendHeaders" => .ok .sendHeaders
  | "recvHeaders" => .ok .recvHeaders
  | "sendHeadersEndStream" => .ok .sendHeadersEndStream
  | "recvHeadersEndStream" => .ok .recvHeadersEndStream
  | "sendPushPromise" => .ok .sendPushPromise
  | "recvPushPromise" => .ok .recvPushPromise
  | "sendEndStream" => .ok .sendEndStream
  | "recvEndStream" => .ok .recvEndStream
  | "sendRstStream" => .ok .sendRstStream
  | "recvRstStream" => .ok .recvRstStream
  | other => .error s!"unknown H2Event: {other}"

private partial def parseExportTarget (j : Json) : Except String ExportTarget :=
  match j with
  | Json.null => .ok .null
  | Json.str s => .ok (.str s)
  | Json.arr items => do
    let parsed ← items.toList.mapM parseExportTarget
    return .arr parsed
  | Json.obj kvs => do
    match j.getObjVal? "$cond" with
    | .ok (Json.arr pairs) =>
      let entries ← pairs.toList.mapM (fun el => do
        let pair ← el.getArr?
        if h : pair.size = 2 then
          let k ← pair[0].getStr?
          let v ← parseExportTarget pair[1]
          return (k, v)
        else
          throw "$cond entry must have length 2")
      return .cond entries
    | _ =>
      let entries ← kvs.foldM (init := ([] : List (String × ExportTarget))) (fun acc k v => do
        let pv ← parseExportTarget v
        return acc ++ [(k, pv)])
      return .cond entries
  | _ => .error "invalid ExportTarget JSON"

private def parsePathScope (j : Json) (k : String) : Except String PathScope := do
  match j.getObjVal? k with
  | .error _ => return .deny
  | .ok Json.null => return .deny
  | .ok (Json.bool false) => return .deny
  | .ok (Json.bool true) => return .allowAll
  | .ok (Json.str "*") => return .allowAll
  | .ok (Json.arr items) => do
    let paths ← items.toList.mapM (fun el => el.getStr?)
    return .allowPaths paths
  | .ok _ => throw s!"invalid PathScope for field {k}"

private def parseAccessRequest (j : Json) : Except String AccessRequest := do
  let kind ← getStr j "kind"
  match kind with
  | "fsRead" => return .fsRead (← getStr j "path")
  | "fsWrite" => return .fsWrite (← getStr j "path")
  | "childProcess" => return .childProcess
  | "nativeAddon" => return .nativeAddon
  | "netAccess" => return .netAccess
  | "envAccess" => return .envAccess
  | "sysInfo" => return .sysInfo
  | other => throw s!"unknown AccessRequest kind: {other}"

private def handleNormalizePosix (input : Json) : Except String Json := do
  let p ← getStr input "path"
  return toJson (normalizePosix p)

private def handleVfsResolve (input : Json) : Except String Json := do
  let root ← getStr input "root"
  let rel ← getStr input "rel"
  match vfsResolve root rel with
  | none => return Json.null
  | some p => return toJson p

private def handleIsValidHeaderName (input : Json) : Except String Json := do
  let name ← getStr input "name"
  return toJson (isValidHeaderName name)

private def handleIsValidHeaderValue (input : Json) : Except String Json := do
  let val ← getStr input "value"
  return toJson (isValidHeaderValue val)

private def handleClassifyBodyFraming (input : Json) : Except String Json := do
  let hdrArr ← (← input.getObjVal? "headers").getArr?
  let hdrs ← hdrArr.toList.mapM (fun el => do
    let pair ← el.getArr?
    if h : pair.size = 2 then
      let n ← pair[0].getStr?
      let v ← pair[1].getStr?
      return (n, v)
    else
      throw "header pair must have length 2")
  match classifyBodyFraming hdrs with
  | .none => return Json.mkObj [("kind", toJson "none")]
  | .contentLength n => return Json.mkObj [("kind", toJson "contentLength"), ("length", toJson n)]
  | .chunked => return Json.mkObj [("kind", toJson "chunked")]
  | .invalid reason => return Json.mkObj [("kind", toJson "invalid"), ("reason", toJson reason)]

private def handleH2Transition (input : Json) : Except String Json := do
  let st ← parseH2State (← getStr input "state")
  let ev ← parseH2Event (← getStr input "event")
  match h2Transition st ev with
  | none => return Json.null
  | some next => return toJson (h2StateToStr next)

private def handleH2RunTrace (input : Json) : Except String Json := do
  let init ← parseH2State (← getStr input "init")
  let evStrs ← getStrList input "events"
  let evs ← evStrs.mapM parseH2Event
  match h2RunTrace init evs with
  | none => return Json.null
  | some next => return toJson (h2StateToStr next)

private def handleMatchPattern (input : Json) : Except String Json := do
  let pat ← getStr input "pattern"
  let sub ← getStr input "subpath"
  match matchPattern pat sub with
  | none => return Json.null
  | some cap => return toJson cap

private def handleResolveExports (input : Json) : Except String Json := do
  let expArr ← (← input.getObjVal? "exports").getArr?
  let exports ← expArr.toList.mapM (fun el => do
    let pair ← el.getArr?
    if h : pair.size = 2 then
      let k ← pair[0].getStr?
      let t ← parseExportTarget pair[1]
      return (k, t)
    else
      throw "export entry must have length 2")
  let subpath ← getStr input "subpath"
  let conditions ← getStrList input "conditions"
  match resolveExports exports subpath conditions with
  | none => return Json.null
  | some resolved => return toJson resolved

private def handleIpv4MatchesCidr (input : Json) : Except String Json := do
  let ip ← parseIpv4Field input "ip"
  let net ← parseIpv4Field input "net"
  let p ← getNat input "prefix"
  return toJson (ipv4MatchesCidr ip net p)

private def handleIpv4InRange (input : Json) : Except String Json := do
  let ip ← parseIpv4Field input "ip"
  let start ← parseIpv4Field input "start"
  let end_ ← parseIpv4Field input "end"
  return toJson (ipv4InRange ip start end_)

private def handleIpv4ToMappedIpv6 (input : Json) : Except String Json := do
  let ip ← parseIpv4Field input "ip"
  return toJson (ipv4ToMappedIpv6 ip)

private def handlePathMatchesAllowlist (input : Json) : Except String Json := do
  let target ← getStr input "target"
  let allowed ← getStr input "allowed"
  return toJson (pathMatchesAllowlist target allowed)

private def handleCheckPermission (input : Json) : Except String Json := do
  let cfgJson ← input.getObjVal? "config"
  let cfg : NodePermConfig := {
    permissionEnabled := ← getBool cfgJson "permissionEnabled"
    fsRead := ← parsePathScope cfgJson "fsRead"
    fsWrite := ← parsePathScope cfgJson "fsWrite"
    allowChildProcess := ← getBool cfgJson "allowChildProcess"
    allowWorker := ← getBool cfgJson "allowWorker"
    allowAddons := ← getBool cfgJson "allowAddons"
    allowWasi := ← getBool cfgJson "allowWasi"
    allowNet := ← getBool cfgJson "allowNet"
    allowEnv := ← getBool cfgJson "allowEnv"
  }
  let req ← parseAccessRequest (← input.getObjVal? "request")
  let denoFlags := translateNodePerms cfg
  return Json.mkObj [
    ("nodeGrants", toJson (nodeGrants cfg req)),
    ("denoGrants", toJson (denoGrants denoFlags req))
  ]

private def handleWsMask (input : Json) : Except String Json := do
  let src ← getByteArray input "src"
  let key ← getByteArray input "key"
  return byteArrayToJson (wsMask src key)

private def handleWsMaskInto (input : Json) : Except String Json := do
  let src ← getByteArray input "src"
  let key ← getByteArray input "key"
  let output ← getByteArray input "output"
  let offset ← getNat input "offset"
  let length ← getNat input "length"
  match wsMaskInto src key output offset length with
  | none => return Json.null
  | some res => return byteArrayToJson res

private def handleCheckSliceBounds (input : Json) : Except String Json := do
  let bufLen ← getNat input "bufLen"
  let offset ← getNat input "offset"
  let len ← getNat input "len"
  return toJson (checkSliceBounds bufLen offset len)

private def dispatchSingle (req : Json) : Json :=
  let res : Except String Json := do
    let op ← getStr req "op"
    let input ← req.getObjVal? "input"
    match op with
    | "normalizePosix" => handleNormalizePosix input
    | "vfsResolve" => handleVfsResolve input
    | "isValidHeaderName" => handleIsValidHeaderName input
    | "isValidHeaderValue" => handleIsValidHeaderValue input
    | "classifyBodyFraming" => handleClassifyBodyFraming input
    | "h2Transition" => handleH2Transition input
    | "h2RunTrace" => handleH2RunTrace input
    | "matchPattern" => handleMatchPattern input
    | "resolveExports" => handleResolveExports input
    | "ipv4MatchesCidr" => handleIpv4MatchesCidr input
    | "ipv4InRange" => handleIpv4InRange input
    | "ipv4ToMappedIpv6" => handleIpv4ToMappedIpv6 input
    | "pathMatchesAllowlist" => handlePathMatchesAllowlist input
    | "checkPermission" => handleCheckPermission input
    | "wsMask" => handleWsMask input
    | "wsMaskInto" => handleWsMaskInto input
    | "checkSliceBounds" => handleCheckSliceBounds input
    | other => throw s!"unknown op: {other}"
  match res with
  | .ok value => Json.mkObj [("ok", toJson true), ("result", value)]
  | .error err => Json.mkObj [("ok", toJson false), ("error", toJson err)]

private def dispatchLine (line : String) : Json :=
  match Json.parse line with
  | .error e => Json.mkObj [("ok", toJson false), ("error", toJson s!"json parse error: {e}")]
  | .ok req =>
    match req.getObjVal? "op" with
    | .ok (Json.str "batch") =>
      match req.getObjVal? "queries" with
      | .ok (Json.arr queries) =>
        Json.mkObj [("ok", toJson true), ("results", Json.arr (queries.map dispatchSingle))]
      | _ =>
        Json.mkObj [("ok", toJson false), ("error", toJson "batch requires 'queries' array")]
    | _ => dispatchSingle req

def main (args : List String) : IO Unit := do
  if args.contains "--serve" then
    let stdin ← IO.getStdin
    let stdout ← IO.getStdout
    while true do
      let line ← stdin.getLine
      if line.isEmpty then
        break
      let trimmed := line.trim
      if !trimmed.isEmpty then
        stdout.putStrLn (dispatchLine trimmed).compress
        stdout.flush
  else
    IO.println "node-spec-oracle ready"
