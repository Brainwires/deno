// Copyright 2026 the Denext authors. MIT license.

//! Full-app self-update for desktop apps (`Deno.desktop.updater`).
//!
//! The whole signed app is replaced, never patched in place: patching a file
//! inside a signed macOS bundle breaks its code signature (and
//! notarization), so a real update swaps the entire bundle. The flow:
//!
//! 1. `check(manifestUrl)` fetches the signed manifest and verifies it
//!    ([`manifest`]): ECDSA P-256 against the public key BAKED INTO THE APP
//!    at package time (there is no unsigned path), this app's identifier, a
//!    version strictly newer than the running one (no downgrade, no
//!    reinstall), not a version that was rolled back, not expired and not
//!    older (`sequence`) than a manifest already accepted, this platform's
//!    entry, an https URL.
//! 2. `download()` streams the archive into a staging directory next to the
//!    install, refusing a byte past the manifest's size, then matches size
//!    and SHA-256 ([`archive::DownloadSink`]).
//! 3. `stage()` extracts it with the safe extractor ([`archive`]) from one
//!    open handle, hashing the bytes as they are extracted and requiring the
//!    download's SHA-256 of them, checks it is the same app shape and the
//!    version the manifest offers ([`embedded`]), and runs the OS
//!    code-signature check against the running app ([`oscheck`]; on Windows
//!    also the signed tree manifest of the app's files, [`treecheck`]). Only
//!    then is the update `staged`.
//! 4. `applyAndRelaunch()` starts the helper, which waits for the app to
//!    exit, swaps the install atomically and relaunches ([`swap`]).
//! 5. The new version calls `confirm()`; an update that is not confirmed by
//!    its next launch is rolled back.
//!
//! Nothing is written to the install location before step 4, and the helper
//! only ever moves what step 3 verified.

#![allow(
  clippy::disallowed_methods,
  reason = "the updater stages and swaps the app install, outside any user \
            permission sandbox, by design"
)]

pub mod archive;
pub mod embedded;
pub mod error;
pub mod layout;
pub mod manifest;
pub mod oscheck;
pub mod staging;
pub mod swap;
pub mod treecheck;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use deno_core::OpState;
use deno_core::op2;
use deno_error::JsErrorBox;
use serde::Serialize;

use self::archive::DownloadSink;
use self::error::UpdateError;
use self::error::UpdateErrorCode as Code;
use self::layout::AppImageEnv;
use self::layout::InstallKind;
use self::layout::InstallLayout;
use self::manifest::ManifestVerdict;
use self::manifest::VerifiedUpdate;
use self::oscheck::SignatureReport;
use self::swap::Phase;
use self::swap::UpdateState;

/// The `Deno.desktop.updater` JavaScript, run after the desktop API is up.
pub const APP_UPDATER_JS: &str = include_str!("updater.js");

/// What the runtime knows about this app, put into `OpState` at startup.
#[derive(Debug, Clone, Default)]
pub struct AppUpdateConfig {
  /// `desktop.app.identifier`.
  pub app_id: Option<String>,
  /// deno.json `version`.
  pub version: Option<String>,
  /// The baked update public key (base64 SPKI or PEM, ECDSA P-256 or ML-DSA).
  pub public_key: Option<String>,
  /// Optional baked post-quantum co-verifying public key (base64 SPKI or PEM,
  /// ML-DSA-44/65/87) for hybrid classical + PQC verification.
  pub pqc_public_key: Option<String>,
  /// The running executable (`None`: `std::env::current_exe()`).
  pub current_exe: Option<PathBuf>,
  /// This launch's arguments, for the relaunch (markers removed).
  pub launch_args: Vec<String>,
  /// `--denext-updated-from=<v>`: launched by the helper after an update.
  pub updated_from: Option<String>,
  /// `--denext-update-rolled-back=<v>`: launched after a rollback.
  pub rolled_back_from: Option<String>,
  /// This is the new version's trial launch (unconfirmed).
  pub trial: bool,
}

/// One update at a time, per process.
#[derive(Default)]
struct Session {
  /// What the last `check()` offered: what the next `download()` fetches.
  verified: Option<VerifiedUpdate>,
  /// The update `download()` began with, which the download and the stage
  /// stay bound to. A `check()` while they run (a periodic check, another
  /// window) replaces `verified`, and used to make the stage label the
  /// archive downloaded for one version with another version.
  in_flight: Option<VerifiedUpdate>,
  sink: Option<DownloadSink>,
  archive: Option<PathBuf>,
  staged: Option<String>,
  staging: bool,
  /// An apply helper was started for this process and not withdrawn.
  applying: bool,
}

#[derive(Default)]
struct SessionCell(RefCell<Session>);

/// Everything an update step needs, or the reason it cannot run.
struct Ready {
  layout: InstallLayout,
  platform: String,
  app_id: String,
  version: String,
  public_key: String,
  pqc_public_key: Option<String>,
}

fn current_exe(config: &AppUpdateConfig) -> Result<PathBuf, UpdateError> {
  match &config.current_exe {
    Some(p) => Ok(p.clone()),
    None => std::env::current_exe()
      .map_err(|e| UpdateError::io("the running executable", e)),
  }
}

fn layout_of(config: &AppUpdateConfig) -> Result<InstallLayout, UpdateError> {
  layout::detect_install(&current_exe(config)?, &AppImageEnv::from_env())
}

fn ready(config: &AppUpdateConfig) -> Result<Ready, UpdateError> {
  let Some(app_id) = config.app_id.clone() else {
    return error::err(
      Code::NotConfigured,
      "the app has no identifier (desktop.app.identifier)",
    );
  };
  let Some(version) = config.version.clone() else {
    return error::err(
      Code::NotConfigured,
      "the app has no version (deno.json \"version\")",
    );
  };
  let Some(public_key) = config.public_key.clone() else {
    return error::err(
      Code::NotConfigured,
      "no update public key is baked into the app (desktop.update.publicKey \
       in deno.json, or \"update\": { \"publicKey\" } in \
       .deno-desktop/app.json); full-app updates are always signed",
    );
  };
  let exe = current_exe(config)?;
  let layout = layout::detect_install(&exe, &AppImageEnv::from_env())?;
  let backend = layout::detect_backend(&exe);
  let Some(mut platform) = layout::platform_key(backend) else {
    return error::err(Code::NotConfigured, "unsupported platform");
  };
  if layout.kind == InstallKind::AppImage {
    platform.push_str("-appimage");
  }
  Ok(Ready {
    layout,
    platform,
    app_id,
    version,
    public_key,
    pqc_public_key: config.pqc_public_key.clone(),
  })
}

/// Now, in Unix seconds (a clock before 1970 reads as 0).
fn unix_now() -> i64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    .unwrap_or(0)
}

fn js(e: UpdateError) -> JsErrorBox {
  JsErrorBox::generic(e.to_string())
}

/// The update configuration of the packaged desktop app this runtime runs.
///
/// Only the desktop runtime (`cli/rt_desktop`) puts an [`AppUpdateConfig`]
/// into the `OpState`. Everywhere else (a plain `deno run`, `deno serve`, a
/// worker) the `Deno.desktop.updater` ops are still reachable through
/// `Deno[Deno.internal].core.ops`, so they must not touch the running
/// executable's install (its path, its update state file, its staging
/// directory) there: that would read and delete files with no permission.
fn host(state: &OpState) -> Result<AppUpdateConfig, UpdateError> {
  state
    .try_borrow::<AppUpdateConfig>()
    .cloned()
    .ok_or_else(|| {
      UpdateError::new(
        Code::NotConfigured,
        "full-app updates are only available in a packaged desktop app",
      )
    })
}

/// [`host`] plus everything an update step needs ([`ready`]): an identifier,
/// a version and a baked update public key. Every step that reads or writes
/// the install goes through this gate.
fn gate(state: &OpState) -> Result<(AppUpdateConfig, Ready), UpdateError> {
  let config = host(state)?;
  let ready = ready(&config)?;
  Ok((config, ready))
}

fn session(state: &mut OpState) -> &SessionCell {
  if state.try_borrow::<SessionCell>().is_none() {
    state.put(SessionCell::default());
  }
  state.borrow::<SessionCell>()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InfoOut {
  configured: bool,
  reason: Option<String>,
  version: Option<String>,
  app_id: Option<String>,
  platform: Option<String>,
  install: Option<String>,
  kind: Option<InstallKind>,
  phase: Option<Phase>,
  pending_version: Option<String>,
  staged_version: Option<String>,
  /// The last rejected version (what older runtimes reported).
  rejected: Option<String>,
  /// Every rejected version, oldest first.
  rejected_versions: Vec<String>,
  /// The highest manifest `sequence` this install has accepted.
  manifest_sequence: Option<u64>,
  last_error: Option<String>,
  updated_from: Option<String>,
  rolled_back_from: Option<String>,
  trial: bool,
}

#[op2]
#[serde]
pub fn op_desktop_app_update_info(state: &mut OpState) -> InfoOut {
  update_info(state)
}

fn update_info(state: &mut OpState) -> InfoOut {
  let config = host(state).unwrap_or_default();
  let staged_version = session(state).0.borrow().staged.clone();
  let ready = gate(state).map(|(_, ready)| ready);
  // The install (its path, kind and update state) is reported only to an
  // app the updater can act for: outside a packaged, configured app this
  // would hand out the running executable's location and read files next to
  // it without a read permission.
  let layout = ready.as_ref().ok().map(|r| r.layout.clone());
  let st = layout.as_ref().and_then(swap::read_state);
  InfoOut {
    configured: ready.is_ok(),
    reason: ready.as_ref().err().map(|e| e.to_string()),
    version: config.version.clone(),
    app_id: config.app_id.clone(),
    platform: ready.as_ref().ok().map(|r| r.platform.clone()),
    install: layout
      .as_ref()
      .map(|l| l.install.to_string_lossy().into_owned()),
    kind: layout.as_ref().map(|l| l.kind),
    phase: st.as_ref().map(|s| s.phase),
    pending_version: st
      .as_ref()
      .filter(|s| s.phase == Phase::Swapped)
      .and_then(|s| s.to.clone()),
    staged_version,
    rejected: st.as_ref().and_then(|s| s.all_rejected().last().cloned()),
    rejected_versions: st
      .as_ref()
      .map(|s| s.all_rejected())
      .unwrap_or_default(),
    manifest_sequence: st.as_ref().and_then(|s| s.manifest_sequence),
    last_error: st.as_ref().and_then(|s| s.last_error.clone()),
    updated_from: config.updated_from,
    rolled_back_from: config.rolled_back_from,
    trial: config.trial,
  }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckOut {
  available: bool,
  version: String,
  current_version: String,
  update: Option<VerifiedUpdate>,
}

/// Verify a fetched manifest (the raw bytes) and remember the update it
/// offers for `download()`.
#[op2]
#[serde]
pub fn op_desktop_app_update_check(
  state: &mut OpState,
  #[buffer] manifest_bytes: &[u8],
  allow_insecure_loopback: bool,
) -> Result<CheckOut, JsErrorBox> {
  update_check(state, manifest_bytes, allow_insecure_loopback)
}

fn update_check(
  state: &mut OpState,
  manifest_bytes: &[u8],
  allow_insecure_loopback: bool,
) -> Result<CheckOut, JsErrorBox> {
  let (_, ready) = gate(state).map_err(js)?;
  let st = swap::read_state(&ready.layout);
  let rejected = st.as_ref().map(|s| s.all_rejected()).unwrap_or_default();
  let verdict = manifest::verify_manifest(
    manifest_bytes,
    &manifest::Expectations {
      public_key: &ready.public_key,
      pqc_public_key: ready.pqc_public_key.as_deref(),
      app_id: &ready.app_id,
      running_version: &ready.version,
      platform: &ready.platform,
      rejected_versions: &rejected,
      sequence_floor: st.as_ref().and_then(|s| s.manifest_sequence),
      now_unix: unix_now(),
      allow_insecure_loopback,
    },
  )
  .map_err(js)?;
  // The high-water mark, best effort: an install this user can't write is
  // refused at download() anyway, and stage() records it again.
  let sequence = match &verdict {
    ManifestVerdict::Available(u) => u.sequence,
    ManifestVerdict::UpToDate { sequence, .. } => *sequence,
  };
  let _ = swap::record_manifest_sequence(&ready.layout, sequence);
  let mut session = session(state).0.borrow_mut();
  match verdict {
    ManifestVerdict::Available(update) => {
      session.verified = Some(update.clone());
      Ok(CheckOut {
        available: true,
        version: update.version.clone(),
        current_version: ready.version,
        update: Some(update),
      })
    }
    ManifestVerdict::UpToDate { version, .. } => {
      session.verified = None;
      Ok(CheckOut {
        available: false,
        version,
        current_version: ready.version,
        update: None,
      })
    }
  }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BeginOut {
  url: String,
  size: f64,
  version: String,
}

/// Prepare the staging directory and open the download sink for the
/// verified update.
#[op2]
#[serde]
pub fn op_desktop_app_update_begin(
  state: &mut OpState,
) -> Result<BeginOut, JsErrorBox> {
  update_begin(state)
}

fn update_begin(state: &mut OpState) -> Result<BeginOut, JsErrorBox> {
  let (_, ready) = gate(state).map_err(js)?;
  let mut session = session(state).0.borrow_mut();
  if session.sink.is_some() || session.staging {
    return Err(js(UpdateError::new(
      Code::Busy,
      "an update is already downloading or staging",
    )));
  }
  let Some(update) = session.verified.clone() else {
    return Err(js(UpdateError::new(
      Code::NotStaged,
      "no verified update: call check() first",
    )));
  };
  let layout = &ready.layout;
  layout::check_writable(layout).map_err(js)?;
  let mut st =
    swap::read_state(layout).unwrap_or_else(|| UpdateState::new(layout));
  match st.phase {
    Phase::Swapped | Phase::Swapping | Phase::RollingBack => {
      return Err(js(UpdateError::new(
        Code::Busy,
        "an installed update is awaiting confirmation; confirm() it first",
      )));
    }
    Phase::Staged => {
      // A stage from an earlier run is never applied blind: start over.
      st.phase = Phase::Idle;
      st.entry = None;
      st.staged_digest = None;
      st.apply_pid = None;
      swap::write_state(layout, &st).map_err(js)?;
    }
    Phase::Idle => {}
  }
  let staging = layout.staging_dir();
  if !swap::discard_path(layout, &staging) {
    return Err(js(UpdateError::io(staging.display(), "cannot clear")));
  }
  // Fresh and private to this user: the install's parent may be writable
  // by others (see `staging`).
  staging::PrivateDir::create(&staging).map_err(|e| {
    js(UpdateError::new(
      Code::InstallNotWritable,
      format!("{}: {e}", staging.display()),
    ))
  })?;
  let sink = DownloadSink::create(
    staging.join("download.part"),
    update.size,
    &update.sha256,
  )
  .map_err(js)?;
  session.sink = Some(sink);
  session.in_flight = Some(update.clone());
  session.archive = None;
  session.staged = None;
  Ok(BeginOut {
    url: update.url,
    size: update.size as f64,
    version: update.version,
  })
}

fn abort_download(state: &mut OpState) {
  let gated = gate(state);
  let mut session = session(state).0.borrow_mut();
  session.sink = None;
  session.in_flight = None;
  session.archive = None;
  session.staged = None;
  // Only a configured app has a staging directory of its own: never delete
  // anything next to a plain `deno` executable.
  if let Ok((_, ready)) = gated {
    swap::discard_path(&ready.layout, &ready.layout.staging_dir());
  }
}

/// Append a chunk; past the declared size the download is aborted.
#[op2(fast)]
pub fn op_desktop_app_update_write(
  state: &mut OpState,
  #[buffer] chunk: &[u8],
) -> Result<f64, JsErrorBox> {
  update_write(state, chunk)
}

fn update_write(state: &mut OpState, chunk: &[u8]) -> Result<f64, JsErrorBox> {
  let result = {
    let mut session = session(state).0.borrow_mut();
    match session.sink.as_mut() {
      Some(sink) => sink.write(chunk).map(|_| sink.written() as f64),
      None => Err(UpdateError::new(Code::NotStaged, "no download in progress")),
    }
  };
  result.map_err(|e| {
    if e.code != Code::NotStaged {
      abort_download(state);
    }
    js(e)
  })
}

/// Close the download and match size + SHA-256. The file is synced to disk
/// and hashed on the blocking pool, not the JavaScript thread.
#[op2]
pub async fn op_desktop_app_update_finish(
  state: Rc<RefCell<OpState>>,
) -> Result<(), JsErrorBox> {
  let sink = session(&mut state.borrow_mut()).0.borrow_mut().sink.take();
  let Some(sink) = sink else {
    return Err(js(UpdateError::new(
      Code::NotStaged,
      "no download in progress",
    )));
  };
  let finished = deno_core::unsync::spawn_blocking(move || sink.finish())
    .await
    .map_err(|e| UpdateError::io("finish", e))
    .and_then(|r| r);
  let mut s = state.borrow_mut();
  match finished {
    Ok(path) => {
      session(&mut s).0.borrow_mut().archive = Some(path);
      Ok(())
    }
    Err(e) => {
      abort_download(&mut s);
      Err(js(e))
    }
  }
}

/// Drop a download (or a stage) and its staging directory.
#[op2(fast)]
pub fn op_desktop_app_update_abort(state: &mut OpState) {
  abort_download(state);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageOut {
  version: String,
  signature: SignatureReport,
}

/// Extract the verified archive and check the staged app (shape + OS code
/// signature). Only a staged app can be applied.
#[op2]
#[serde]
pub async fn op_desktop_app_update_stage(
  state: Rc<RefCell<OpState>>,
  allow_unsigned_dev: bool,
) -> Result<StageOut, JsErrorBox> {
  let (ready, update, archive) =
    stage_start(&mut state.borrow_mut()).map_err(js)?;
  let layout = ready.layout.clone();
  let app_id = ready.app_id.clone();
  let from = ready.version.clone();
  let to = update.version.clone();
  let size = update.size;
  let sha256 = update.sha256.clone();
  let sequence = update.sequence;
  let result = deno_core::unsync::spawn_blocking(move || {
    stage_blocking(&StageRequest {
      layout: &layout,
      archive: &archive,
      size,
      sha256: &sha256,
      app_id: &app_id,
      from: &from,
      to: &to,
      sequence,
      allow_unsigned_dev,
    })
  })
  .await
  .map_err(|e| UpdateError::io("stage", e))
  .and_then(|r| r);
  let mut s = state.borrow_mut();
  let cell = session(&mut s);
  let mut session = cell.0.borrow_mut();
  session.staging = false;
  session.archive = None;
  match result {
    Ok(signature) => {
      session.staged = Some(update.version.clone());
      Ok(StageOut {
        version: update.version,
        signature,
      })
    }
    Err(e) => {
      session.staged = None;
      drop(session);
      swap::discard_path(&ready.layout, &ready.layout.staging_dir());
      Err(js(e))
    }
  }
}

/// The synchronous half of [`op_desktop_app_update_stage`]: one stage at a
/// time, only of a verified and fully downloaded update; marks the session
/// as staging.
fn stage_start(
  s: &mut OpState,
) -> Result<(Ready, VerifiedUpdate, PathBuf), UpdateError> {
  let (_, ready) = gate(s)?;
  let cell = session(s);
  let mut session = cell.0.borrow_mut();
  if session.staging {
    return Err(UpdateError::new(Code::Busy, "already staging"));
  }
  let (Some(update), Some(archive)) =
    (session.in_flight.clone(), session.archive.clone())
  else {
    return Err(UpdateError::new(
      Code::NotStaged,
      "nothing downloaded: call check() and download() first",
    ));
  };
  session.staging = true;
  Ok((ready, update, archive))
}

/// What [`stage_blocking`] stages: the downloaded archive, what `download()`
/// verified it against, and what the staged app must be.
struct StageRequest<'a> {
  layout: &'a InstallLayout,
  /// The downloaded archive (`download.part` in the staging directory).
  archive: &'a std::path::Path,
  /// Its size, as the signed manifest declares it.
  size: u64,
  /// Its SHA-256 (lowercase hex), as the signed manifest declares it and
  /// `download()` matched it.
  sha256: &'a str,
  /// This app's identifier.
  app_id: &'a str,
  /// The running version.
  from: &'a str,
  /// The version offered.
  to: &'a str,
  /// The manifest's sequence.
  sequence: Option<u64>,
  allow_unsigned_dev: bool,
}

fn stage_blocking(
  r: &StageRequest<'_>,
) -> Result<SignatureReport, UpdateError> {
  let layout = r.layout;
  let (from, to) = (r.from, r.to);
  // The directory begin() created, private to this user, held from here to
  // the digest recorded below.
  let staging =
    staging::PrivateDir::open(&layout.staging_dir()).map_err(|e| {
      UpdateError::new(
        Code::BundleMismatch,
        format!("the staging directory is not private to this user ({e})"),
      )
    })?;
  const REPLACED: &str =
    "the staging directory was replaced while the update was staged";
  let extract = layout.extract_dir();
  swap::remove_path(&extract);
  let max = r
    .size
    .saturating_mul(32)
    .saturating_add(64 * 1024 * 1024)
    .min(archive::MAX_EXTRACTED_BYTES);
  // One open handle: the bytes extracted are hashed as they are read, and
  // must be the bytes `download()` matched against the manifest's SHA-256.
  // The path is opened once; what it names afterwards does not matter.
  let file = std::fs::File::open(r.archive)
    .map_err(|e| UpdateError::io(r.archive.display(), e))?;
  let (x, digest) = archive::extract_tar_gz_from(file, &extract, max)?;
  if digest != r.sha256 {
    swap::remove_path(&extract);
    return error::err(
      Code::Integrity,
      format!(
        "the archive extracted is not the one the download verified: its \
         SHA-256 is {digest}, the manifest declares {}",
        r.sha256
      ),
    );
  }
  if !staging.still_at_path() {
    return error::err(Code::BundleMismatch, REPLACED);
  }
  let staged = extract.join(&x.top);
  let exe = layout.exe_in(&staged);
  // Before the shape check: a case-insensitive file system would find the
  // executable under its new name, a case-sensitive one would call it missing.
  if x.top_is_dir {
    treecheck::refuse_case_only_exe_rename(
      &layout.install,
      &staged,
      &layout.exe_rel,
    )?;
  }
  let shape_ok = match layout.kind {
    InstallKind::MacBundle => {
      x.top_is_dir
        && x.top.ends_with(".app")
        && exe.is_file()
        && layout::is_install_copy(InstallKind::MacBundle, &staged)
    }
    InstallKind::AppDir => {
      x.top_is_dir
        && exe.is_file()
        && layout::is_install_copy(InstallKind::AppDir, &staged)
    }
    InstallKind::AppImage => !x.top_is_dir,
  };
  if !shape_ok {
    return error::err(
      Code::BundleMismatch,
      format!(
        "the archive does not hold this app (expected {} with {})",
        match layout.kind {
          InstallKind::MacBundle =>
            "a packaged .app bundle (with \
                                     Contents/Resources/.deno-desktop-app)",
          InstallKind::AppDir =>
            "a packaged app directory (with \
                                  .deno-desktop-app)",
          InstallKind::AppImage => "a single AppImage file",
        },
        layout.exe_rel.display()
      ),
    );
  }
  #[cfg(unix)]
  if layout.kind == InstallKind::AppImage {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
      .map_err(|e| UpdateError::io(staged.display(), e))?;
  } else if !is_executable(&exe) {
    // The archive's modes are kept as packed. An executable packed without
    // its execute bit would be swapped in and then fail to start at all, so
    // not even the trial's rollback could run: refuse it here.
    return error::err(
      Code::BundleMismatch,
      format!(
        "{} in the archive is not executable (packed without its mode bits?)",
        layout.exe_rel.display()
      ),
    );
  }
  // The app's own version is the one the manifest offers (an older build
  // signed by the same identity, served as a newer version, is refused).
  embedded::check_embedded_version(layout, &staged, to)?;
  let signature =
    verify_os_signature(layout, &staged, r.allow_unsigned_dev, true)?;
  // What the helper re-checks before it swaps (the tree verified above),
  // read through the held directory.
  if !staging.still_at_path() {
    return error::err(Code::BundleMismatch, REPLACED);
  }
  let (staged_digest, entries) = staging
    .staged("extract", std::ffi::OsStr::new(&x.top))
    .and_then(|s| s.listing())
    .map_err(|e| UpdateError::io(staged.display(), e))?;
  // Windows: the app's files must be the ones the signed executable's tree
  // manifest lists, as that same walk read them, for this app and version.
  treecheck::verify_for_platform(
    layout,
    &staged,
    &entries,
    Some(r.app_id),
    Some(to),
  )?;
  let _ = std::fs::remove_file(r.archive);
  let previous = swap::read_state(layout);
  let mut st = UpdateState::carried_from(layout, previous);
  st.phase = Phase::Staged;
  st.from = Some(from.to_string());
  st.to = Some(to.to_string());
  st.entry = Some(x.top);
  st.staged_digest = Some(staged_digest);
  st.record_sequence(r.sequence);
  swap::write_state(layout, &st)?;
  Ok(signature)
}

/// The helper's re-check of a staged app before it swaps it in (see
/// `swap::run_helper`): the state file is writable by anything running as
/// the user, so what it names is verified again here, as `stage()` did.
/// The OS check runs with the unsigned-development opt-out, which only ever
/// relaxes it for an unsigned running app: a signed app still requires the
/// same signer (an app with no signature has no identity to protect).
fn verify_staged_for_helper(
  layout: &InstallLayout,
  state: &UpdateState,
) -> Result<(), UpdateError> {
  let Some(staged) = state.staged_path(layout) else {
    return error::err(Code::NotStaged, "the state names no staged app");
  };
  let Some(to) = state.to.as_deref() else {
    return error::err(Code::NotStaged, "the state names no version");
  };
  let to_v = manifest::parse_version(to, "version")?;
  if state.all_rejected().iter().any(|r| {
    manifest::parse_version(r, "a rejected version")
      .is_ok_and(|r| manifest::compare_versions(&r, &to_v).is_eq())
  }) {
    return error::err(
      Code::Rejected,
      format!("{to} was rolled back before; it is not swapped in again"),
    );
  }
  verify_newer_than_installed(layout, &to_v)?;
  embedded::check_embedded_version(layout, &staged, to)?;
  verify_os_signature(layout, &staged, true, true)?;
  Ok(())
}

/// The helper's check of the tree a rollback would put back at the install
/// path (see `swap::rollback_verified`): `.old`, or the previous app still
/// in the staging directory, both where anything running as the user can
/// write, named by a state file it can write too. The checks the apply runs
/// on a staged app, for what the rollback claims that tree is: the install
/// marker; its embedded version equal to the state's `from` (the version
/// the rollback goes back to); its OS code signature against the installed
/// app (the version on trial, which passed the same check against the app
/// before it), with the unsigned-development opt-out as for the apply, and
/// on Windows without the online revocation lookup: a rollback must work
/// offline, and the identity match is what keeps a planted tree out.
fn verify_previous_for_helper(
  layout: &InstallLayout,
  from: &str,
  tree: &std::path::Path,
) -> Result<(), UpdateError> {
  if !layout::is_install_copy(layout.kind, tree) {
    return error::err(
      Code::UnsupportedLayout,
      format!(
        "{} is not a packaged app (no install marker)",
        tree.display()
      ),
    );
  }
  embedded::check_embedded_version(layout, tree, from)?;
  verify_os_signature(layout, tree, true, false)?;
  Ok(())
}

/// The version compiled into the installed app (the one on trial), which a
/// rollback marks rejected; an AppImage's runtime sits inside a compressed
/// squashfs, so there the state's `to` stands (see `swap::TrialRecord`).
fn installed_app_version(
  layout: &InstallLayout,
  state: &UpdateState,
) -> Option<String> {
  if layout.kind == InstallKind::AppImage {
    return state.to.clone();
  }
  embedded::installed_metadata(layout).and_then(|m| m.app_version)
}

/// The helper's rollback checks (see `swap::rollback_verified`).
const PREVIOUS_CHECKS: swap::PreviousChecks<'static> = swap::PreviousChecks {
  verify: &verify_previous_for_helper,
  installed_version: &installed_app_version,
};

/// `to` must be newer than the version compiled into the installed app.
fn verify_newer_than_installed(
  layout: &InstallLayout,
  to: &deno_semver::Version,
) -> Result<(), UpdateError> {
  if layout.kind == InstallKind::AppImage {
    // Its runtime sits inside a compressed squashfs (see `embedded`).
    return Ok(());
  }
  let installed = embedded::runtime_libraries(layout.kind, &layout.exe())
    .iter()
    .find_map(|lib| embedded::read_metadata(lib).ok().flatten())
    .and_then(|m| m.app_version);
  let Some(installed) = installed else {
    return error::err(
      Code::VersionMismatch,
      "the installed app's own version can't be read; nothing is swapped",
    );
  };
  let installed = manifest::parse_version(&installed, "the installed version")?;
  if manifest::compare_versions(to, &installed).is_le() {
    return error::err(
      Code::Downgrade,
      format!("{to} is not newer than the installed {installed}"),
    );
  }
  Ok(())
}

/// Whether the owner may execute `path` (Unix).
#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
  use std::os::unix::fs::PermissionsExt;
  std::fs::metadata(path)
    .map(|m| m.is_file() && m.permissions().mode() & 0o100 != 0)
    .unwrap_or(false)
}

/// The OS code-signature check of `staged` against the installed app (see
/// [`oscheck`]). `revocation`: on Windows, look each staged image's
/// certificate up online (a stage and an apply); without it the images are
/// checked by identity alone, as the running app is (a rollback).
fn verify_os_signature(
  layout: &InstallLayout,
  staged: &std::path::Path,
  allow_unsigned_dev: bool,
  revocation: bool,
) -> Result<SignatureReport, UpdateError> {
  if cfg!(target_os = "macos") {
    oscheck::verify_macos(
      &oscheck::SystemRunner,
      &layout.install,
      staged,
      allow_unsigned_dev,
    )
  } else if cfg!(windows) {
    // Every PE image the app holds, not only the executable and its runtime
    // DLL: any DLL in the tree is loadable by name.
    let exe = layout.exe_in(staged);
    let files = oscheck::pe_files(staged)
      .map_err(|e| UpdateError::io(staged.display(), e))?;
    if !files.contains(&exe) {
      // The executable packed under a name that differs only in case: the
      // file system finds it, the walk spells it as packed.
      let rel = |f: &std::path::PathBuf| {
        f.strip_prefix(staged)
          .ok()
          .map(treecheck::walk_rel)
          .unwrap_or_default()
      };
      let names: Vec<String> = files.iter().map(rel).collect();
      let exe_rel = treecheck::walk_rel(&layout.exe_rel);
      if let Some(found) =
        treecheck::case_only_rename(&exe_rel, names.iter().map(String::as_str))
      {
        return error::err(
          Code::BundleMismatch,
          treecheck::case_only_rename_message(&exe_rel, found),
        );
      }
      return error::err(
        Code::BundleMismatch,
        format!(
          "{} in the archive is not a PE image",
          layout.exe_rel.display()
        ),
      );
    }
    let lookup: &dyn Fn(&std::path::Path) -> Option<oscheck::Signer> =
      if revocation {
        &oscheck::authenticode_signer
      } else {
        &oscheck::authenticode_identity
      };
    oscheck::verify_windows(
      &oscheck::authenticode_identity,
      lookup,
      &layout.exe(),
      &files,
      allow_unsigned_dev,
    )
  } else {
    Ok(SignatureReport {
      mode: "none",
      identity: None,
    })
  }
}

/// Record the relaunch arguments and start the helper; the caller then
/// quits the app (the helper waits for it to exit). With `withdraw` (the
/// quit was refused), withdraw this process's request instead: the waiting
/// helper stands down rather than swap whenever the app exits later.
#[op2(fast)]
pub fn op_desktop_app_update_apply(
  state: &mut OpState,
  withdraw: bool,
) -> Result<(), JsErrorBox> {
  if withdraw {
    return update_withdraw(state);
  }
  update_apply(state)
}

fn update_withdraw(state: &mut OpState) -> Result<(), JsErrorBox> {
  let (_, ready) = gate(state).map_err(js)?;
  session(state).0.borrow_mut().applying = false;
  if let Some(mut st) = swap::read_state(&ready.layout)
    && st.apply_pid == Some(std::process::id())
  {
    st.apply_pid = None;
    swap::write_state(&ready.layout, &st).map_err(js)?;
  }
  Ok(())
}

fn update_apply(state: &mut OpState) -> Result<(), JsErrorBox> {
  let (config, ready) = gate(state).map_err(js)?;
  if session(state).0.borrow().applying {
    return Err(js(UpdateError::new(
      Code::Busy,
      "the update is already being applied: the app is quitting",
    )));
  }
  let staged = session(state).0.borrow().staged.clone();
  let Some(version) = staged else {
    return Err(js(UpdateError::new(
      Code::NotStaged,
      "nothing staged in this run: call check(), download() and stage()",
    )));
  };
  let layout = ready.layout;
  let Some(mut st) = swap::read_state(&layout)
    .filter(|s| s.phase == Phase::Staged && s.to.as_deref() == Some(&version))
  else {
    return Err(js(UpdateError::new(
      Code::NotStaged,
      "the staged update is gone",
    )));
  };
  st.relaunch_args = config
    .launch_args
    .iter()
    .filter(|a| !swap::is_update_marker(a))
    .cloned()
    .collect();
  st.last_error = None;
  st.apply_pid = Some(std::process::id());
  swap::write_state(&layout, &st).map_err(js)?;
  swap::spawn_helper(&layout, swap::HelperMode::Apply)
    .map_err(|e| js(UpdateError::io("starting the update helper", e)))?;
  session(state).0.borrow_mut().applying = true;
  Ok(())
}

/// Confirm the running version after an update (deletes the previous app).
#[op2(fast)]
pub fn op_desktop_app_update_confirm(
  state: &mut OpState,
) -> Result<bool, JsErrorBox> {
  update_confirm(state)
}

fn update_confirm(state: &mut OpState) -> Result<bool, JsErrorBox> {
  // Confirming needs the app (its identity), not the update key: an updated
  // version that no longer bakes a key must still be able to confirm itself,
  // or the next launch would roll it back. Outside a packaged app, nothing
  // was ever swapped by this runtime and nothing next to the executable is
  // touched.
  let Ok(config) = host(state) else {
    return Ok(false);
  };
  if config.app_id.is_none() {
    return Ok(false);
  }
  let layout = match layout_of(&config) {
    Ok(l) => l,
    // Not a replaceable install: nothing was ever swapped here.
    Err(_) => return Ok(false),
  };
  // The state is recorded, and the previous app renamed away, before this
  // returns; nothing that can block (deleting it, waiting on Windows for
  // processes of a failed install) runs on the JavaScript thread: the
  // deletion is a background thread's, and what can't be moved now is the
  // next start's (`cleanup` stays set).
  match swap::mark_confirmed(&layout).map_err(js)? {
    Some(mut st) => {
      swap::cleanup_without_waiting(&layout, &mut st);
      Ok(true)
    }
    None => Ok(false),
  }
}

/// Run at the very start of a desktop app's process (before the runtime or
/// any window): handle the helper's argv, then the startup watchdog. Returns
/// `Some(exit_code)` when the process must exit now; `None` to start
/// normally. `trial` is set on the first launch of a new version.
pub fn early_startup(args: &[String], trial: &mut bool) -> Option<i32> {
  let exe = std::env::current_exe().ok()?;
  if let Some((mode, pid)) = swap::parse_helper_args(args) {
    return Some(
      match layout::detect_install(&exe, &AppImageEnv::from_env()) {
        Ok(layout) => swap::run_helper(
          &layout,
          mode,
          pid,
          &verify_staged_for_helper,
          &PREVIOUS_CHECKS,
        ),
        Err(_) => 1,
      },
    );
  }
  // Not an installed app (a dev run, a translocated copy, ...): nothing to
  // watch.
  let layout = layout::detect_install(&exe, &AppImageEnv::from_env()).ok()?;
  match swap::startup_action(&layout) {
    swap::StartupAction::Continue { trial: t } => {
      *trial = t;
      None
    }
    swap::StartupAction::RollBack => {
      swap::log_line(
        &layout,
        "unconfirmed or interrupted update: rolling back",
      );
      match swap::spawn_helper(&layout, swap::HelperMode::Rollback) {
        Ok(()) => Some(0),
        Err(e) => {
          swap::log_line(&layout, &format!("could not start the helper: {e}"));
          None
        }
      }
    }
  }
}

/// Split this launch's arguments into the relaunch arguments and the
/// updater's markers: `(args, updated_from, rolled_back_from)`.
pub fn split_launch_markers(
  args: &[String],
) -> (Vec<String>, Option<String>, Option<String>) {
  let mut out = Vec::new();
  let mut from = None;
  let mut rolled = None;
  // Only before a `--`: after it every argument is positional (a deep link
  // delivered as `"<exe>" -- "%1"` can't pose as a marker).
  let mut options_ended = false;
  for a in args {
    if options_ended {
      out.push(a.clone());
    } else if a == "--" {
      options_ended = true;
      out.push(a.clone());
    } else if let Some(v) = a.strip_prefix(swap::UPDATED_FROM_ARG) {
      from = Some(v.to_string());
    } else if let Some(v) = a.strip_prefix(swap::ROLLED_BACK_ARG) {
      rolled = Some(v.to_string());
    } else {
      out.push(a.clone());
    }
  }
  (out, from, rolled)
}

deno_core::extension!(
  deno_desktop_update,
  ops = [
    op_desktop_app_update_info,
    op_desktop_app_update_check,
    op_desktop_app_update_begin,
    op_desktop_app_update_write,
    op_desktop_app_update_finish,
    op_desktop_app_update_abort,
    op_desktop_app_update_stage,
    op_desktop_app_update_apply,
    op_desktop_app_update_confirm,
  ],
);

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn splits_markers() {
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (args, from, rolled) = split_launch_markers(&a(&[
      "myapp://x",
      "--denext-updated-from=1.0.0",
      "file.txt",
    ]));
    assert_eq!(args, a(&["myapp://x", "file.txt"]));
    assert_eq!(from.as_deref(), Some("1.0.0"));
    assert_eq!(rolled, None);
    let (_, _, rolled) =
      split_launch_markers(&a(&["--denext-update-rolled-back=2.0.0"]));
    assert_eq!(rolled.as_deref(), Some("2.0.0"));
  }

  #[test]
  fn markers_after_the_terminator_are_positional() {
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (args, from, rolled) = split_launch_markers(&a(&[
      "--denext-updated-from=1.0.0",
      "--",
      "myapp://x",
      "--denext-update-rolled-back=9.9.9",
    ]));
    assert_eq!(from.as_deref(), Some("1.0.0"));
    assert_eq!(rolled, None);
    assert_eq!(
      args,
      a(&["--", "myapp://x", "--denext-update-rolled-back=9.9.9"])
    );
  }

  #[test]
  fn not_configured_without_key_id_or_version() {
    let base = AppUpdateConfig {
      app_id: Some("com.example.app".into()),
      version: Some("1.0.0".into()),
      public_key: Some("x".into()),
      ..Default::default()
    };
    for broken in [
      AppUpdateConfig {
        app_id: None,
        ..base.clone()
      },
      AppUpdateConfig {
        version: None,
        ..base.clone()
      },
      AppUpdateConfig {
        public_key: None,
        ..base.clone()
      },
    ] {
      assert_eq!(ready(&broken).err().unwrap().code, Code::NotConfigured);
    }
  }

  /// A fake packaged app under a temp dir: the executable's path, and the
  /// install layout `detect_install` derives from it.
  fn fake_app(tmp: &tempfile::TempDir) -> (PathBuf, InstallLayout) {
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let exe = if cfg!(target_os = "macos") {
      root.join("Fake.app/Contents/MacOS/fake")
    } else {
      root
        .join("Fake")
        .join(if cfg!(windows) { "fake.exe" } else { "fake" })
    };
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"").unwrap();
    if cfg!(target_os = "macos") {
      let resources = root.join("Fake.app/Contents/Resources");
      std::fs::create_dir_all(&resources).unwrap();
      std::fs::write(resources.join(layout::INSTALL_MARKER), b"").unwrap();
    } else {
      std::fs::write(exe.with_file_name(layout::INSTALL_MARKER), b"").unwrap();
    }
    let layout = layout::detect_install(&exe, &AppImageEnv::default()).unwrap();
    (exe, layout)
  }

  /// Pack a copy of the fake app (`layout`) as an update archive: its
  /// executable with `mode` holding `body`, and its install marker. Returns
  /// the archive's path and size.
  #[cfg(unix)]
  fn pack_fake_app(
    tmp: &tempfile::TempDir,
    layout: &InstallLayout,
    mode: u32,
    body: &[u8],
  ) -> (PathBuf, u64) {
    let top = layout.install.file_name().unwrap().to_owned();
    {
      let archive = tmp
        .path()
        .join(format!("app-{mode:o}-{}.tar.gz", body.len()));
      let gz = flate2::write::GzEncoder::new(
        std::fs::File::create(&archive).unwrap(),
        flate2::Compression::fast(),
      );
      let mut tar = tar::Builder::new(gz);
      let mut added = std::collections::HashSet::new();
      let mut add_dirs = |tar: &mut tar::Builder<_>, of: &std::path::Path| {
        let mut dirs = PathBuf::new();
        for c in of.parent().unwrap().components() {
          dirs.push(c);
          if !added.insert(dirs.clone()) {
            continue;
          }
          let mut h = tar::Header::new_gnu();
          h.set_entry_type(tar::EntryType::Directory);
          h.set_mode(0o755);
          h.set_size(0);
          h.set_cksum();
          tar.append_data(&mut h, &dirs, std::io::empty()).unwrap();
        }
      };
      let exe_rel = std::path::Path::new(&top).join(&layout.exe_rel);
      add_dirs(&mut tar, &exe_rel);
      let mut h = tar::Header::new_gnu();
      h.set_mode(mode);
      h.set_size(body.len() as u64);
      h.set_cksum();
      tar.append_data(&mut h, &exe_rel, body).unwrap();
      // A packaged app carries its install marker (the shape check wants it).
      let marker = layout::marker_path(layout.kind);
      if !marker.is_empty() {
        let marker_rel = marker
          .iter()
          .fold(std::path::Path::new(&top).to_path_buf(), |p, c| p.join(c));
        add_dirs(&mut tar, &marker_rel);
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o644);
        h.set_size(0);
        h.set_cksum();
        tar
          .append_data(&mut h, &marker_rel, std::io::empty())
          .unwrap();
      }
      tar.into_inner().unwrap().finish().unwrap();
      let size = std::fs::metadata(&archive).unwrap().len();
      (archive, size)
    }
  }

  #[cfg(unix)]
  #[test]
  fn stage_refuses_an_executable_without_its_mode_bits() {
    let tmp = tempfile::tempdir().unwrap();
    let (_exe, layout) = fake_app(&tmp);
    let pack = |mode: u32| pack_fake_app(&tmp, &layout, mode, b"#!/x");
    // download() made the staging directory the extraction goes into.
    staging::PrivateDir::create(&layout.staging_dir()).unwrap();
    let (archive, size) = pack(0o644);
    let sha = sha256_of_file(&archive);
    let e = stage_blocking(&stage_request(&layout, &archive, size, &sha))
      .unwrap_err();
    assert_eq!(e.code, Code::BundleMismatch, "{}", e.message);
    assert!(e.message.contains("not executable"), "{}", e.message);
    // The same app with its execute bit passes that check (whatever the
    // OS signature check then says about a fake app).
    let (archive, size) = pack(0o755);
    let sha = sha256_of_file(&archive);
    if let Err(e) =
      stage_blocking(&stage_request(&layout, &archive, size, &sha))
    {
      assert!(!e.message.contains("not executable"), "{}", e.message);
    }
  }

  /// A new version whose executable differs only in the case of its name is
  /// refused for that reason, on a case-insensitive file system (where the
  /// file is found under either name) and a case-sensitive one alike.
  #[cfg(unix)]
  #[test]
  fn stage_refuses_a_case_only_rename_of_the_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let (_exe, layout) = fake_app(&tmp);
    staging::PrivateDir::create(&layout.staging_dir()).unwrap();
    let mut packed = layout.clone();
    packed.exe_rel = layout.exe_rel.with_file_name("FAKE");
    let (archive, size) = pack_fake_app(&tmp, &packed, 0o755, b"#!/x");
    let sha = sha256_of_file(&archive);
    let e = stage_blocking(&stage_request(&layout, &archive, size, &sha))
      .unwrap_err();
    assert_eq!(e.code, Code::BundleMismatch, "{}", e.message);
    assert!(
      e.message.contains("renames the app's executable")
        && e.message.contains("only the case differs"),
      "{}",
      e.message
    );
    // The same name passes this check (whatever the later ones say about a
    // fake app).
    let (archive, size) = pack_fake_app(&tmp, &layout, 0o755, b"#!/xy");
    let sha = sha256_of_file(&archive);
    if let Err(e) =
      stage_blocking(&stage_request(&layout, &archive, size, &sha))
    {
      assert!(!e.message.contains("renames"), "{}", e.message);
    }
  }

  /// The helper's check of the tree a rollback would put back
  /// (`verify_previous_for_helper`), in order: the install marker first, then
  /// the embedded version against the trial marker's `from`, then the OS
  /// signature. The fake app has no compiled metadata, so a marked tree stops
  /// at the version (the real helper reads the runtime library's), and an
  /// unmarked one before it.
  #[cfg(unix)]
  #[test]
  fn the_rollback_check_runs_the_apply_checks_on_what_goes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (_exe, layout) = fake_app(&tmp);
    let old = layout.old_path();
    // Nothing at `.old` at all, then a tree without the marker.
    let e = verify_previous_for_helper(&layout, "1.0.0", &old).unwrap_err();
    assert_eq!(e.code, Code::UnsupportedLayout, "{}", e.message);
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("version"), "1.0.0").unwrap();
    let e = verify_previous_for_helper(&layout, "1.0.0", &old).unwrap_err();
    assert_eq!(e.code, Code::UnsupportedLayout, "{}", e.message);
    assert!(e.message.contains("no install marker"), "{}", e.message);
    // A marked copy of the fake app: the version check reads its (absent)
    // compiled metadata.
    std::fs::remove_dir_all(&old).unwrap();
    copy_tree(&layout.install, &old);
    assert!(layout::is_install_copy(layout.kind, &old));
    let e = verify_previous_for_helper(&layout, "1.0.0", &old).unwrap_err();
    assert_eq!(e.code, Code::VersionMismatch, "{}", e.message);
    assert!(e.message.contains("compiled app metadata"), "{}", e.message);
    // The installed version an AppImage reports is the state's `to`; an app
    // directory's is its compiled metadata (absent on the fake app).
    let mut state = UpdateState::new(&layout);
    state.to = Some("2.0.0".into());
    assert_eq!(installed_app_version(&layout, &state), None);
  }

  /// Copy a directory tree (the fake app, a few files).
  #[cfg(unix)]
  fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
      let entry = entry.unwrap();
      let target = to.join(entry.file_name());
      if entry.file_type().unwrap().is_dir() {
        copy_tree(&entry.path(), &target);
      } else {
        std::fs::copy(entry.path(), target).unwrap();
      }
    }
  }

  /// The SHA-256 (lowercase hex) of the file at `path`.
  #[cfg(unix)]
  fn sha256_of_file(path: &std::path::Path) -> String {
    use sha2::Digest;
    faster_hex::hex_string(&sha2::Sha256::digest(std::fs::read(path).unwrap()))
  }

  /// A stage of `archive` (1.0.0 → 2.0.0, unsigned development allowed)
  /// whose download verified bytes hashing to `sha256`.
  #[cfg(unix)]
  fn stage_request<'a>(
    layout: &'a InstallLayout,
    archive: &'a std::path::Path,
    size: u64,
    sha256: &'a str,
  ) -> StageRequest<'a> {
    StageRequest {
      layout,
      archive,
      size,
      sha256,
      app_id: "com.example.fake",
      from: "1.0.0",
      to: "2.0.0",
      sequence: None,
      allow_unsigned_dev: true,
    }
  }

  /// The archive `stage()` extracts is the one `download()` matched against
  /// the manifest's SHA-256, byte for byte: the staged tree comes from the
  /// bytes read through one open handle, hashed as they are extracted, and
  /// the digest must be the download's. An archive replaced between the
  /// download's check and the extraction (the staging directory renamed
  /// away and back around `stage()`'s open, by someone who can write the
  /// install's parent) is refused, and nothing of it is staged.
  #[cfg(unix)]
  #[test]
  fn stage_extracts_only_the_bytes_the_download_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let (_exe, layout) = fake_app(&tmp);
    staging::PrivateDir::create(&layout.staging_dir()).unwrap();
    let (verified, _) = pack_fake_app(&tmp, &layout, 0o755, b"#!/verified");
    let (other, size) = pack_fake_app(&tmp, &layout, 0o755, b"#!/other!!");
    let verified_sha = sha256_of_file(&verified);
    assert_ne!(verified_sha, sha256_of_file(&other));
    // What the download verified was `verified`; what is at the path when
    // the stage opens it is `other`.
    let archive = layout.staging_dir().join("download.part");
    std::fs::copy(&other, &archive).unwrap();
    let e =
      stage_blocking(&stage_request(&layout, &archive, size, &verified_sha))
        .unwrap_err();
    assert_eq!(e.code, Code::Integrity, "{}", e.message);
    assert!(
      !layout.extract_dir().exists(),
      "nothing of the replaced archive stays staged"
    );
    // The verified bytes pass that check (whatever the OS signature check
    // then says about a fake app).
    std::fs::copy(&verified, &archive).unwrap();
    if let Err(e) =
      stage_blocking(&stage_request(&layout, &archive, size, &verified_sha))
    {
      assert_ne!(e.code, Code::Integrity, "{}", e.message);
    }
  }

  fn host_config(exe: PathBuf, public_key: Option<&str>) -> AppUpdateConfig {
    AppUpdateConfig {
      app_id: Some("com.example.fake".into()),
      version: Some("1.0.0".into()),
      public_key: public_key.map(str::to_string),
      current_exe: Some(exe),
      ..Default::default()
    }
  }

  fn code_of(e: JsErrorBox) -> String {
    e.to_string()
  }

  // Outside a packaged desktop app (a plain `deno run`, where the ops are
  // still reachable through `Deno[Deno.internal].core.ops`) every step
  // refuses before it looks at the running executable's install.
  #[test]
  fn ops_refuse_without_a_desktop_host() {
    let mut state = OpState::new(None);
    let info = update_info(&mut state);
    assert!(!info.configured);
    assert!(
      info
        .reason
        .as_deref()
        .unwrap()
        .contains("packaged desktop app")
    );
    assert_eq!(info.install, None);
    assert_eq!(info.kind, None);
    assert_eq!(info.phase, None);
    assert_eq!(info.app_id, None);

    let refused = |r: Result<(), JsErrorBox>| {
      let msg = code_of(r.unwrap_err());
      assert!(msg.contains("not_configured"), "{msg}");
    };
    refused(update_check(&mut state, b"{}", false).map(|_| ()));
    refused(update_begin(&mut state).map(|_| ()));
    refused(update_apply(&mut state));
    assert!(!update_confirm(&mut state).unwrap());
    abort_download(&mut state);
  }

  // A packaged app without an update key: the updater is off, and neither
  // the install's path nor its update state is reported or touched.
  #[test]
  fn unconfigured_app_keeps_its_install_private() {
    let tmp = tempfile::tempdir().unwrap();
    let (exe, layout) = fake_app(&tmp);
    let staging = layout.staging_dir();
    std::fs::create_dir_all(&staging).unwrap();
    let mut st = UpdateState::new(&layout);
    st.phase = Phase::Swapped;
    st.to = Some("2.0.0".into());
    swap::write_state(&layout, &st).unwrap();

    let mut state = OpState::new(None);
    state.put(host_config(exe, None));
    let info = update_info(&mut state);
    assert!(!info.configured);
    assert!(info.reason.as_deref().unwrap().contains("public key"));
    assert_eq!(info.app_id.as_deref(), Some("com.example.fake"));
    assert_eq!(info.install, None);
    assert_eq!(info.phase, None);
    assert_eq!(info.pending_version, None);

    abort_download(&mut state);
    assert!(
      staging.exists(),
      "abort deleted an unconfigured app's files"
    );
    let msg = code_of(update_begin(&mut state).err().unwrap());
    assert!(msg.contains("not_configured"), "{msg}");
  }

  // Confirming needs only the app's identity: an updated version that no
  // longer bakes a key still confirms itself instead of rolling back.
  #[test]
  fn confirm_needs_the_app_not_the_key() {
    let tmp = tempfile::tempdir().unwrap();
    let (exe, layout) = fake_app(&tmp);
    let mut st = UpdateState::new(&layout);
    st.phase = Phase::Swapped;
    st.to = Some("2.0.0".into());
    swap::write_state(&layout, &st).unwrap();

    let mut state = OpState::new(None);
    state.put(AppUpdateConfig {
      app_id: None,
      ..host_config(exe.clone(), None)
    });
    assert!(!update_confirm(&mut state).unwrap());
    assert_eq!(swap::read_state(&layout).unwrap().phase, Phase::Swapped);

    let mut state = OpState::new(None);
    state.put(host_config(exe, None));
    assert!(update_confirm(&mut state).unwrap());
    assert_eq!(swap::read_state(&layout).unwrap().phase, Phase::Idle);
  }

  // A check() while a download runs offers another version; the download
  // (and its stage) stay bound to the version they began with.
  #[test]
  fn a_check_during_a_download_does_not_relabel_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (exe, _layout) = fake_app(&tmp);
    let mut state = OpState::new(None);
    state.put(host_config(exe, Some("key")));
    let update = |version: &str| VerifiedUpdate {
      version: version.into(),
      min_version: None,
      required: false,
      platform: "x".into(),
      url: format!("https://u.example/{version}.tar.gz"),
      sha256: "0".repeat(64),
      size: 10,
      release_notes: None,
      published_at: "2026-01-01T00:00:00Z".into(),
      sequence: None,
      expires_at: None,
    };
    session(&mut state).0.borrow_mut().verified = Some(update("2.0.0"));
    let begun = update_begin(&mut state).unwrap();
    assert_eq!(begun.version, "2.0.0");
    // A periodic check() finds 3.0.0 meanwhile.
    session(&mut state).0.borrow_mut().verified = Some(update("3.0.0"));
    let cell = session(&mut state);
    let s = cell.0.borrow();
    assert_eq!(s.in_flight.as_ref().unwrap().version, "2.0.0");
    drop(s);
    // Dropping the download unbinds it.
    abort_download(&mut state);
    assert!(session(&mut state).0.borrow().in_flight.is_none());
  }

  fn verified(size: u64) -> VerifiedUpdate {
    VerifiedUpdate {
      version: "2.0.0".into(),
      min_version: None,
      required: false,
      platform: "test".into(),
      url: "https://example.com/app.tar.gz".into(),
      sha256: "00".repeat(32),
      size,
      release_notes: None,
      published_at: "2026-10-02T00:00:00Z".into(),
      sequence: None,
      expires_at: None,
    }
  }

  fn configured(tmp: &tempfile::TempDir) -> (OpState, InstallLayout) {
    let (exe, layout) = fake_app(tmp);
    let mut state = OpState::new(None);
    state.put(host_config(exe, Some("key")));
    (state, layout)
  }

  fn expect_code<T>(r: Result<T, JsErrorBox>, code: &str) {
    let msg = match r {
      Ok(_) => panic!("expected {code}, got Ok"),
      Err(e) => code_of(e),
    };
    assert!(msg.contains(code), "expected {code}: {msg}");
  }

  // begin(): only a verified update; one download or stage at a time; never
  // while an installed update awaits confirmation.
  #[test]
  fn begin_needs_a_verified_update_and_an_idle_session() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut state, layout) = configured(&tmp);
    expect_code(update_begin(&mut state), "not_staged");

    session(&mut state).0.borrow_mut().verified = Some(verified(4));
    let out = update_begin(&mut state).unwrap();
    assert_eq!(out.version, "2.0.0");
    assert!(layout.staging_dir().join("download.part").exists());
    // A second begin() while that download is open is busy, and leaves it.
    expect_code(update_begin(&mut state), "busy");
    assert!(session(&mut state).0.borrow().sink.is_some());

    // So is begin() while a stage runs.
    abort_download(&mut state);
    session(&mut state).0.borrow_mut().staging = true;
    expect_code(update_begin(&mut state), "busy");
    session(&mut state).0.borrow_mut().staging = false;

    for phase in [Phase::Swapped, Phase::Swapping, Phase::RollingBack] {
      let mut st = UpdateState::new(&layout);
      st.phase = phase;
      st.to = Some("2.0.0".into());
      swap::write_state(&layout, &st).unwrap();
      expect_code(update_begin(&mut state), "busy");
      // The awaiting install is left as it was.
      assert_eq!(swap::read_state(&layout).unwrap().phase, phase);
    }
  }

  // begin() makes the staging directory fresh and private to this user: it
  // sits next to the install, whose parent other users may write.
  #[cfg(unix)]
  #[test]
  fn begin_makes_a_fresh_private_staging_directory() {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let (mut state, layout) = configured(&tmp);
    // Something left (or planted) at the name, readable by everyone.
    let staging = layout.staging_dir();
    std::fs::create_dir_all(staging.join("extract/App")).unwrap();
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o777))
      .unwrap();
    session(&mut state).0.borrow_mut().verified = Some(verified(4));
    update_begin(&mut state).unwrap();
    let meta = std::fs::symlink_metadata(&staging).unwrap();
    assert!(meta.is_dir());
    assert_eq!(meta.mode() & 0o777, 0o700);
    // SAFETY: geteuid has no preconditions.
    assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    // Nothing that was there before is in it.
    assert!(!staging.join("extract").exists());
  }

  // A stage left by an earlier run is never applied blind: begin() starts
  // over from Idle.
  #[test]
  fn begin_resets_an_earlier_runs_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut state, layout) = configured(&tmp);
    let mut st = UpdateState::new(&layout);
    st.phase = Phase::Staged;
    st.to = Some("1.5.0".into());
    st.entry = Some("old-entry".into());
    swap::write_state(&layout, &st).unwrap();

    session(&mut state).0.borrow_mut().verified = Some(verified(4));
    update_begin(&mut state).unwrap();
    let st = swap::read_state(&layout).unwrap();
    assert_eq!(st.phase, Phase::Idle);
    assert_eq!(st.entry, None);
    let session = session(&mut state).0.borrow();
    assert!(session.sink.is_some());
    assert_eq!(session.archive, None);
    assert_eq!(session.staged, None);
  }

  // write() / finish() without a download: not_staged, and the session is
  // left alone; a write past the declared size aborts the download.
  #[test]
  fn write_and_finish_need_a_download() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut state, layout) = configured(&tmp);
    let write = update_write;
    expect_code(write(&mut state, b"x"), "not_staged");
    session(&mut state).0.borrow_mut().verified = Some(verified(4));
    update_begin(&mut state).unwrap();
    assert_eq!(write(&mut state, b"ab").unwrap(), 2.0);
    // Past the declared size: refused, and the download is dropped.
    assert!(write(&mut state, b"cdefg").is_err());
    assert!(session(&mut state).0.borrow().sink.is_none());
    assert!(!layout.staging_dir().exists());
    expect_code(write(&mut state, b"x"), "not_staged");
  }

  // stage(): one at a time, only of a downloaded update.
  #[test]
  fn stage_needs_a_download_and_no_other_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut state, _layout) = configured(&tmp);
    let code = |r: Result<_, UpdateError>| r.err().unwrap().code;
    assert_eq!(code(stage_start(&mut state)), Code::NotStaged);
    // What a download began with, not what the last check() offered.
    session(&mut state).0.borrow_mut().verified = Some(verified(4));
    session(&mut state).0.borrow_mut().archive =
      Some(tmp.path().join("download.part"));
    assert_eq!(code(stage_start(&mut state)), Code::NotStaged);
    session(&mut state).0.borrow_mut().archive = None;
    session(&mut state).0.borrow_mut().in_flight = Some(verified(4));
    assert_eq!(code(stage_start(&mut state)), Code::NotStaged);
    session(&mut state).0.borrow_mut().archive =
      Some(tmp.path().join("download.part"));
    let (_, update, _) = stage_start(&mut state).unwrap();
    assert_eq!(update.version, "2.0.0");
    assert!(session(&mut state).0.borrow().staging);
    // A second stage while the first runs is busy.
    assert_eq!(code(stage_start(&mut state)), Code::Busy);
  }

  // apply(): only what this run staged, and only while the install still
  // records that stage.
  #[test]
  fn apply_needs_this_runs_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut state, layout) = configured(&tmp);
    expect_code(update_apply(&mut state), "not_staged");

    session(&mut state).0.borrow_mut().staged = Some("2.0.0".into());
    // Nothing recorded on disk: the stage is gone.
    expect_code(update_apply(&mut state), "not_staged");
    // A stage of another version, or a phase other than Staged, is not it.
    for (phase, to) in [
      (Phase::Staged, "3.0.0"),
      (Phase::Idle, "2.0.0"),
      (Phase::Swapped, "2.0.0"),
    ] {
      let mut st = UpdateState::new(&layout);
      st.phase = phase;
      st.to = Some(to.into());
      swap::write_state(&layout, &st).unwrap();
      expect_code(update_apply(&mut state), "not_staged");
      assert_eq!(swap::read_state(&layout).unwrap().phase, phase);
    }
  }

  /// A manifest signed with a throwaway key for the fake app, with extra
  /// payload fields.
  fn signed_manifest(
    key: &p256::ecdsa::SigningKey,
    platform: &str,
    version: &str,
    extra: serde_json::Value,
  ) -> Vec<u8> {
    use base64::Engine;
    use p256::ecdsa::signature::Signer;
    let mut payload = serde_json::json!({
      "schema": 1,
      "app": "com.example.fake",
      "version": version,
      "platforms": { platform: {
        "url": "https://u.example/app.tar.gz",
        "sha256": "0".repeat(64),
        "size": 10,
        "kind": "bundle",
      } },
      "publishedAt": "2026-10-01T00:00:00Z",
      "expiresAt": "2999-01-01T00:00:00Z",
      "sequence": 1,
    });
    // A null in `extra` removes the key.
    for (k, v) in extra.as_object().unwrap() {
      if v.is_null() {
        payload.as_object_mut().unwrap().remove(k);
      } else {
        payload[k] = v.clone();
      }
    }
    let signed = payload.to_string();
    let mut msg = manifest::SIGNATURE_DOMAIN.to_vec();
    msg.extend_from_slice(signed.as_bytes());
    let sig: p256::ecdsa::Signature = key.sign(&msg);
    serde_json::to_vec(&serde_json::json!({
      "signed": signed,
      "signature": base64::engine::general_purpose::STANDARD
        .encode(sig.to_bytes()),
    }))
    .unwrap()
  }

  // check() records a manifest's sequence next to the install and refuses an
  // older one (or an expired manifest) afterwards; the status reports it.
  #[test]
  fn check_records_the_sequence_and_refuses_a_replay() {
    use base64::Engine;
    use p256::pkcs8::EncodePublicKey;
    let key = p256::ecdsa::SigningKey::from_bytes(&[7u8; 32].into()).unwrap();
    let public = base64::engine::general_purpose::STANDARD
      .encode(key.verifying_key().to_public_key_der().unwrap().as_bytes());
    let tmp = tempfile::tempdir().unwrap();
    let (exe, layout) = fake_app(&tmp);
    let config = host_config(exe, Some(&public));
    let platform = ready(&config).unwrap().platform;
    let mut state = OpState::new(None);
    state.put(config);
    let check = |state: &mut OpState, v: &str, extra: serde_json::Value| {
      update_check(state, &signed_manifest(&key, &platform, v, extra), false)
    };
    // Without a sequence or an expiry (what publishers wrote before them):
    // malformed, and nothing is recorded.
    for missing in [
      serde_json::json!({ "sequence": null }),
      serde_json::json!({ "expiresAt": null }),
    ] {
      expect_code(check(&mut state, "2.0.0", missing), "invalid_manifest");
    }
    assert_eq!(swap::read_state(&layout), None, "nothing to record");
    let out = check(&mut state, "2.0.0", serde_json::json!({ "sequence": 10 }))
      .unwrap();
    assert!(out.available);
    assert_eq!(
      swap::read_state(&layout).unwrap().manifest_sequence,
      Some(10)
    );
    // An up-to-date manifest still raises the mark.
    assert!(
      !check(&mut state, "1.0.0", serde_json::json!({ "sequence": 12 }))
        .unwrap()
        .available
    );
    assert_eq!(update_info(&mut state).manifest_sequence, Some(12));
    for extra in [
      serde_json::json!({ "sequence": 11 }),
      serde_json::json!({ "sequence": 1 }),
    ] {
      expect_code(check(&mut state, "2.0.0", extra), "replayed");
    }
    expect_code(
      check(
        &mut state,
        "2.0.0",
        serde_json::json!({ "sequence": 12, "expiresAt": "2001-01-01T00:00:00Z" }),
      ),
      "expired",
    );
    // A refused manifest records nothing.
    assert_eq!(
      swap::read_state(&layout).unwrap().manifest_sequence,
      Some(12)
    );
  }

  // The helper verifies a staged app again before swapping it in: the state
  // file naming it is writable by anything running as the user.
  #[cfg(target_os = "linux")]
  #[test]
  fn the_helper_reverifies_what_the_state_names() {
    use super::embedded::tests::library;
    use super::embedded::tests::metadata;
    let tmp = tempfile::tempdir().unwrap();
    let (exe, layout) = fake_app(&tmp);
    std::fs::write(
      exe.with_extension("so"),
      library(&metadata(Some("1.0.0")), 10),
    )
    .unwrap();
    let entry = layout.install.file_name().unwrap().to_owned();
    let staged = layout.extract_dir().join(&entry);
    let staged_exe = layout.exe_in(&staged);
    std::fs::create_dir_all(staged_exe.parent().unwrap()).unwrap();
    std::fs::write(&staged_exe, b"").unwrap();
    let stage_version = |v: &str| {
      std::fs::write(
        staged_exe.with_extension("so"),
        library(&metadata(Some(v)), 10),
      )
      .unwrap();
    };
    let state = |to: Option<&str>, rejected: &[&str]| {
      let mut s = UpdateState::new(&layout);
      s.phase = Phase::Staged;
      s.entry = Some(entry.to_string_lossy().into_owned());
      s.to = to.map(String::from);
      s.rejected_versions = rejected.iter().map(|r| r.to_string()).collect();
      s
    };
    let code = |r: Result<(), UpdateError>| r.unwrap_err().code;
    stage_version("2.0.0");
    verify_staged_for_helper(&layout, &state(Some("2.0.0"), &[])).unwrap();
    // A version the state claims but the staged app doesn't carry.
    assert_eq!(
      code(verify_staged_for_helper(
        &layout,
        &state(Some("3.0.0"), &[])
      )),
      Code::VersionMismatch
    );
    // An older (or the same) build than the installed one.
    stage_version("0.9.0");
    assert_eq!(
      code(verify_staged_for_helper(
        &layout,
        &state(Some("0.9.0"), &[])
      )),
      Code::Downgrade
    );
    stage_version("1.0.0");
    assert_eq!(
      code(verify_staged_for_helper(
        &layout,
        &state(Some("1.0.0"), &[])
      )),
      Code::Downgrade
    );
    // A version rolled back before.
    stage_version("2.0.0");
    assert_eq!(
      code(verify_staged_for_helper(
        &layout,
        &state(Some("2.0.0"), &["2.0.0"])
      )),
      Code::Rejected
    );
    // No version, no entry, an entry that is a path.
    assert_eq!(
      code(verify_staged_for_helper(&layout, &state(None, &[]))),
      Code::NotStaged
    );
    let mut s = state(Some("2.0.0"), &[]);
    s.entry = Some("../elsewhere".into());
    assert_eq!(code(verify_staged_for_helper(&layout, &s)), Code::NotStaged);
    // The installed app's version can't be read.
    std::fs::write(exe.with_extension("so"), b"not a runtime").unwrap();
    assert_eq!(
      code(verify_staged_for_helper(
        &layout,
        &state(Some("2.0.0"), &[])
      )),
      Code::VersionMismatch
    );
  }

  // A configured app sees its own install and owns its staging directory.
  #[test]
  fn configured_app_reports_its_install_and_clears_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let (exe, layout) = fake_app(&tmp);
    let staging = layout.staging_dir();
    std::fs::create_dir_all(&staging).unwrap();

    let mut state = OpState::new(None);
    state.put(host_config(exe, Some("key")));
    let info = update_info(&mut state);
    assert!(info.configured, "{:?}", info.reason);
    assert_eq!(
      info.install.as_deref(),
      Some(layout.install.to_string_lossy().as_ref())
    );
    abort_download(&mut state);
    assert!(!staging.exists());
  }
}
