// Copyright 2018-2026 the Deno authors. MIT license.

use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use deno_cli_desktop::DesktopAppIdentity;
use deno_cli_desktop::DesktopHost;
use deno_config::deno_json::DesktopConfig;
use deno_core::anyhow::Context;
use deno_core::error::AnyError;
use deno_core::url::Url;

use deno_cli_core::args::CliOptions;
use deno_cli_core::args::CompileFlags;
use deno_cli_core::args::DesktopFlags;
use deno_cli_core::args::Flags;
use deno_cli_core::factory::CliFactory;
use deno_cli_core::util::progress_bar::ProgressBar;
use deno_cli_core::util::progress_bar::ProgressBarStyle;

struct CliDesktopHost {
  factory: CliFactory,
  cli_options: Arc<CliOptions>,
}

#[async_trait::async_trait(?Send)]
impl DesktopHost for CliDesktopHost {
  fn initial_cwd(&self) -> &Path {
    self.cli_options.initial_cwd()
  }

  fn start_dir(&self) -> PathBuf {
    self.cli_options.start_dir.dir_path().to_path_buf()
  }

  fn deno_dir_root(&self) -> Result<PathBuf, AnyError> {
    Ok(self.factory.deno_dir()?.root.clone())
  }

  fn desktop_config(&self) -> Result<DesktopConfig, AnyError> {
    Ok(self.cli_options.start_dir.to_desktop_config()?.clone())
  }

  fn config_package_version(&self) -> Option<String> {
    self
      .cli_options
      .workspace()
      .root_deno_json()
      .and_then(|c| c.json.version.clone())
      .filter(|v| !v.is_empty())
  }

  fn config_package_license(&self) -> Option<String> {
    self
      .cli_options
      .workspace()
      .root_deno_json()
      .and_then(|c| c.json.license.as_ref())
      .and_then(|v| v.as_str().map(str::to_string))
      .filter(|v| !v.is_empty())
  }

  fn resolve_desktop_app_identity(
    &self,
  ) -> Result<DesktopAppIdentity, AnyError> {
    let identity =
      deno_cli_bundle::standalone::binary::resolve_desktop_app_identity(
        &self.cli_options,
      )?;
    Ok(DesktopAppIdentity {
      origin: identity.origin,
      identifier: identity.identifier,
    })
  }

  fn resolve_desktop_app_origin(&self) -> Result<Option<String>, AnyError> {
    deno_cli_bundle::standalone::binary::resolve_desktop_app_origin(
      &self.cli_options,
    )
  }

  fn format_display_path(&self, path: &Path) -> String {
    if let Ok(initial_cwd) =
      deno_path_util::url_from_directory_path(self.cli_options.initial_cwd())
      && let Ok(bundle_url) = deno_path_util::url_from_file_path(path)
    {
      deno_cli_core::util::path::relative_specifier_path_for_display(
        &initial_cwd,
        &bundle_url,
      )
    } else {
      path.display().to_string()
    }
  }

  async fn download_with_progress(
    &self,
    url: Url,
    headers: &http::HeaderMap,
    label: &str,
  ) -> Result<Vec<u8>, AnyError> {
    let client = self.factory.http_client_provider().get_or_create()?;
    let progress_bar = ProgressBar::new(ProgressBarStyle::DownloadBars);
    let progress = progress_bar.update(label);
    let response = client
      .download_with_progress_and_retries(url.clone(), headers, &progress)
      .await
      .with_context(|| format!("failed to download {url}"))?;
    response
      .into_maybe_bytes()?
      .ok_or_else(|| deno_core::anyhow::anyhow!("empty response from {url}"))
  }

  async fn compile_desktop_binary(
    &self,
    flags: Arc<Flags>,
    compile_flags: CompileFlags,
  ) -> Result<PathBuf, AnyError> {
    Box::pin(deno_cli_bundle::compile::compile_binary(
      flags,
      compile_flags,
      true,
      None,
    ))
    .await
  }
}

pub async fn desktop(
  flags: Flags,
  desktop_flags: DesktopFlags,
) -> Result<(), AnyError> {
  let factory = CliFactory::from_flags(Arc::new(flags.clone()));
  let cli_options = factory.cli_options()?.clone();
  let host = Rc::new(CliDesktopHost {
    factory,
    cli_options,
  });
  Box::pin(deno_cli_desktop::desktop(flags, desktop_flags, host)).await
}
