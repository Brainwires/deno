// Copyright 2018-2026 the Deno authors. MIT license.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use deno_cli_parser::flags::CompileFlags;
use deno_cli_parser::flags::Flags;
use deno_config::deno_json::DesktopConfig;
use deno_core::anyhow::Context;
use deno_core::anyhow::bail;
use deno_core::error::AnyError;
use deno_core::url::Url;

mod desktop;
pub mod desktop_devtools;
pub mod desktop_renderer_inspect;
#[cfg(windows)]
pub mod job_object;

pub use desktop::desktop;

/// Validated desktop app identity (`desktop.app.origin` + `desktop.app.identifier`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopAppIdentity {
  pub origin: Option<String>,
  pub identifier: Option<String>,
}

/// Host services provided by the Deno CLI (`CliFactory` / `CliOptions` /
/// `tools::compile`) so `deno_cli_desktop` compiles independently of `cli/`.
#[async_trait::async_trait(?Send)]
pub trait DesktopHost {
  /// The user's initial working directory (`cli_options.initial_cwd()`).
  fn initial_cwd(&self) -> &Path;

  /// The start directory path (`cli_options.start_dir.dir_path()`).
  fn start_dir(&self) -> PathBuf;

  /// Root of the Deno cache directory (`factory.deno_dir()?.root`).
  fn deno_dir_root(&self) -> Result<PathBuf, AnyError>;

  /// Parsed `desktop` section from `deno.json`.
  fn desktop_config(&self) -> Result<DesktopConfig, AnyError>;

  /// Workspace root `deno.json` `version` field (when non-empty).
  fn config_package_version(&self) -> Option<String>;

  /// Workspace root `deno.json` `license` field (when a non-empty string).
  fn config_package_license(&self) -> Option<String>;

  /// Validated desktop app identity (origin + identifier).
  fn resolve_desktop_app_identity(
    &self,
  ) -> Result<DesktopAppIdentity, AnyError>;

  /// Validated desktop app origin (normalized), if configured.
  fn resolve_desktop_app_origin(&self) -> Result<Option<String>, AnyError>;

  /// Format a bundle output path for display relative to `initial_cwd`.
  fn format_display_path(&self, path: &Path) -> String;

  /// Download a remote file with progress reporting and retries.
  async fn download_with_progress(
    &self,
    url: Url,
    headers: &http::HeaderMap,
    label: &str,
  ) -> Result<Vec<u8>, AnyError>;

  /// Compile the desktop dylib binary (`tools::compile::compile_binary`).
  async fn compile_desktop_binary(
    &self,
    flags: Arc<Flags>,
    compile_flags: CompileFlags,
  ) -> Result<PathBuf, AnyError>;
}

pub(crate) fn canonicalize_path(
  path: &Path,
) -> Result<PathBuf, std::io::Error> {
  #[allow(clippy::disallowed_methods, reason = "implementation")]
  Ok(deno_path_util::strip_unc_prefix(path.canonicalize()?))
}

/// Convert a PNG image to macOS .icns format using `sips` and `iconutil`.
pub fn convert_png_to_icns(
  png_path: &Path,
  icns_path: &Path,
) -> Result<(), AnyError> {
  let iconset_dir = icns_path.with_extension("iconset");
  std::fs::create_dir_all(&iconset_dir)?;

  let sizes: &[(u32, &str)] = &[
    (16, "icon_16x16.png"),
    (32, "icon_16x16@2x.png"),
    (32, "icon_32x32.png"),
    (64, "icon_32x32@2x.png"),
    (128, "icon_128x128.png"),
    (256, "icon_128x128@2x.png"),
    (256, "icon_256x256.png"),
    (512, "icon_256x256@2x.png"),
    (512, "icon_512x512.png"),
    (1024, "icon_512x512@2x.png"),
  ];

  for (size, name) in sizes {
    let dest = iconset_dir.join(name);
    let status = std::process::Command::new("sips")
      .args([
        "-z",
        &size.to_string(),
        &size.to_string(),
        &png_path.display().to_string(),
        "--out",
        &dest.display().to_string(),
      ])
      .stdout(std::process::Stdio::null())
      .stderr(std::process::Stdio::null())
      .status();
    if status.map_or(true, |s| !s.success()) {
      std::fs::copy(png_path, &dest)?;
    }
  }

  let status = std::process::Command::new("iconutil")
    .args([
      "-c",
      "icns",
      &iconset_dir.display().to_string(),
      "-o",
      &icns_path.display().to_string(),
    ])
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .status()?;

  let _ = std::fs::remove_dir_all(&iconset_dir);

  if !status.success() {
    bail!(
      "Failed to convert PNG to ICNS. Provide an .icns file directly or ensure iconutil is available."
    );
  }

  Ok(())
}

pub fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), AnyError> {
  std::fs::create_dir_all(dst)?;
  for entry in std::fs::read_dir(src)
    .with_context(|| format!("Reading directory '{}'", src.display()))?
  {
    let entry = entry?;
    let ty = entry.file_type()?;
    let dest = dst.join(entry.file_name());
    if ty.is_dir() {
      copy_dir_all(&entry.path(), &dest)?;
    } else if ty.is_symlink() {
      let target = std::fs::read_link(entry.path())?;
      #[cfg(unix)]
      std::os::unix::fs::symlink(&target, &dest)?;
      #[cfg(windows)]
      {
        if target.is_dir() {
          std::os::windows::fs::symlink_dir(&target, &dest)?;
        } else {
          std::os::windows::fs::symlink_file(&target, &dest)?;
        }
      }
    } else {
      std::fs::copy(entry.path(), &dest)?;
      // Ensure the copied file is writable (nix store files are read-only).
      #[cfg(unix)]
      {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(&dest)?;
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o200);
        std::fs::set_permissions(&dest, perms)?;
      }
    }
  }
  Ok(())
}
