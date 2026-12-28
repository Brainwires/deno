// Copyright 2026 the Denext authors. MIT license.

//! Thin CLI bridge over `deno_supply_chain`, supplying `HttpClientProvider`,
//! runtime hooks (`deno_process::pin_child_env_var`, `current_deno_exe`,
//! `DrawThread`), `WINDOWS_SYMBOL_EXPORTS_DEF`, and the jailed child's
//! `task_runner` entrypoint.

use std::sync::Arc;
use std::time::Duration;

use deno_core::anyhow::anyhow;
use deno_core::error::AnyError;
use deno_core::serde_json;
use deno_core::url::Url;
pub use deno_supply_chain::gate_refused;

use crate::http_util;
use crate::http_util::HttpClientProvider;

/// Wires CLI/runtime hooks into `deno_supply_chain` (idempotent).
pub fn init_runtime_hooks() {
  deno_supply_chain::set_runtime_hooks(deno_supply_chain::RuntimeHooks {
    pin_child_env_var: deno_runtime::deno_process::pin_child_env_var,
    current_deno_exe: crate::node_compat_shim::current_deno_exe,
    draw_thread_hide: crate::util::draw_thread::DrawThread::hide,
    draw_thread_show: crate::util::draw_thread::DrawThread::show,
  });
}

/// Adapts the CLI's [`HttpClientProvider`] to
/// [`deno_supply_chain::SupplyChainHttpClient`].
#[derive(Debug, Clone)]
pub struct CliSupplyChainHttp(pub Arc<HttpClientProvider>);

#[async_trait::async_trait(?Send)]
impl deno_supply_chain::SupplyChainHttpClient for CliSupplyChainHttp {
  async fn get_text(
    &self,
    url: Url,
    timeout: Duration,
  ) -> Result<deno_supply_chain::HttpTextResponse, AnyError> {
    let client = self.0.get_or_create()?;
    let response = tokio::time::timeout(timeout, client.get(url)?.send())
      .await
      .map_err(|_| anyhow!("timed out after {}s", timeout.as_secs()))??;
    let status = response.status();
    let retry_after = response
      .headers()
      .get(http::header::RETRY_AFTER)
      .and_then(|value| value.to_str().ok())
      .map(str::to_owned);
    let body = if status.is_success() {
      http_util::body_to_string(response).await?
    } else {
      String::new()
    };
    Ok(deno_supply_chain::HttpTextResponse {
      status,
      retry_after,
      body,
    })
  }

  async fn post_json(
    &self,
    url: Url,
    body: &serde_json::Value,
    timeout: Duration,
  ) -> Result<deno_supply_chain::HttpTextResponse, AnyError> {
    let client = self.0.get_or_create()?;
    let request = client.post_json(url, body)?;
    let response = tokio::time::timeout(timeout, request.send())
      .await
      .map_err(|_| anyhow!("timed out after {}s", timeout.as_secs()))??;
    let status = response.status();
    let body = if status.is_success() {
      http_util::body_to_string(response).await?
    } else {
      String::new()
    };
    Ok(deno_supply_chain::HttpTextResponse {
      status,
      retry_after: None,
      body,
    })
  }

  async fn download(&self, url: Url) -> Result<Vec<u8>, AnyError> {
    let client = self.0.get_or_create()?;
    Ok(client.download(url).await?)
  }
}

pub mod advisories {
  use std::path::PathBuf;
  use std::sync::Arc;

  use deno_npmrc::AdvisoryCheck;
  pub use deno_supply_chain::advisories::*;

  use super::CliSupplyChainHttp;
  use crate::http_util::HttpClientProvider;

  pub fn new_osv_install_gate(
    http_client_provider: Arc<HttpClientProvider>,
    npmrc: Arc<deno_npmrc::ResolvedNpmRc>,
    mode: AdvisoryCheck,
    cache_path: Option<PathBuf>,
    offline: bool,
  ) -> OsvInstallGate {
    super::init_runtime_hooks();
    OsvInstallGate::new(
      Arc::new(CliSupplyChainHttp(http_client_provider)),
      npmrc,
      mode,
      cache_path,
      offline,
    )
  }
}

pub mod downloads {
  use std::sync::Arc;

  use deno_core::error::AnyError;
  use deno_npmrc::ResolvedNpmRc;
  use deno_npmrc::SupplyChainConfig;
  pub use deno_supply_chain::downloads::*;

  use super::CliSupplyChainHttp;
  use crate::http_util::HttpClientProvider;

  pub async fn check_added_packages(
    http_client_provider: &Arc<HttpClientProvider>,
    npmrc: &ResolvedNpmRc,
    config: &SupplyChainConfig,
    options: LowDownloadsOptions<'_>,
    packages: &[AddedNpmPackage],
    is_in_lockfile: impl Fn(&str) -> bool,
  ) -> Result<(), AnyError> {
    super::init_runtime_hooks();
    let http = CliSupplyChainHttp(http_client_provider.clone());
    deno_supply_chain::downloads::check_added_packages(
      &http,
      npmrc,
      config,
      options,
      packages,
      is_in_lockfile,
    )
    .await
  }
}

pub mod node_headers {
  use std::path::Path;
  use std::sync::Arc;

  pub use deno_supply_chain::node_headers::*;

  use super::CliSupplyChainHttp;
  use crate::http_util::HttpClientProvider;

  pub fn new_node_headers(
    deno_dir: &Path,
    http_client_provider: Arc<HttpClientProvider>,
  ) -> NodeHeaders {
    super::init_runtime_hooks();
    NodeHeaders::new(
      deno_dir,
      Arc::new(CliSupplyChainHttp(http_client_provider)),
      deno_runtime::deno_napi::WINDOWS_SYMBOL_EXPORTS_DEF,
    )
  }
}

pub mod jail {
  use std::ffi::OsString;

  use deno_core::error::AnyError;
  pub use deno_supply_chain::jail::*;
  use deno_task_shell::KillSignal;

  use crate::args::Flags;
  use crate::colors;
  use crate::task_runner::TaskResult;

  pub fn jail_from_env() -> Option<JailPermissions> {
    super::init_runtime_hooks();
    deno_supply_chain::jail::jail_from_env()
  }

  pub fn check_subcommand(flags: &Flags) -> Result<(), AnyError> {
    super::init_runtime_hooks();
    deno_supply_chain::jail::check_subcommand(flags)
  }

  pub async fn run_jailed_script(
    config: &JailConfig,
    s: JailedScript<'_>,
  ) -> Result<TaskResult, AnyError> {
    super::init_runtime_hooks();
    let res = deno_supply_chain::jail::run_jailed_script(config, s).await?;
    Ok(TaskResult {
      exit_code: res.exit_code,
      stdout: res.stdout,
      stderr: res.stderr,
    })
  }

  /// The jailed script's process: reads the script from stdin and runs it with
  /// the task shell, as the lifecycle-script executor would in-process.
  pub async fn run_child() -> i32 {
    match run_child_inner().await {
      Ok(code) => code,
      Err(err) => {
        log::error!("{} {err:#}", colors::red_bold("error:"));
        1
      }
    }
  }

  async fn run_child_inner() -> Result<i32, AnyError> {
    super::init_runtime_hooks();
    let spec = deno_supply_chain::jail::read_child_spec().await?;
    let mut commands = crate::task_runner::TaskCustomCommands::new();
    commands.insert(
      "npx".to_string(),
      std::rc::Rc::new(crate::task_runner::NpxCommand),
    );
    commands.insert(
      "npm".to_string(),
      std::rc::Rc::new(crate::task_runner::NpmCommand),
    );
    commands.insert(
      "node".to_string(),
      std::rc::Rc::new(crate::task_runner::NodeCommand),
    );
    commands.insert(
      "node-gyp".to_string(),
      std::rc::Rc::new(crate::task_runner::NodeGypCommand),
    );
    for (name, path) in spec.bins {
      commands.insert(
        name.clone(),
        std::rc::Rc::new(crate::task_runner::NodeModulesFileRunCommand {
          command_name: name,
          path,
        }),
      );
    }
    let env_vars = spec
      .env
      .into_iter()
      .map(|(k, v)| (OsString::from(k), OsString::from(v)))
      .collect();
    let result =
      crate::task_runner::run_task(crate::task_runner::RunTaskOptions {
        task_name: &spec.task_name,
        script: &spec.script,
        cwd: spec.cwd,
        env_vars,
        custom_commands: commands,
        init_cwd: &spec.init_cwd,
        argv: &[],
        node_modules_bin_dirs: &spec.node_modules_bin_dirs,
        stdio: None,
        kill_signal: KillSignal::default(),
      })
      .await?;
    Ok(result.exit_code)
  }
}

#[cfg(test)]
mod tests {
  #[test]
  fn pinned_version_is_the_runtime_node_version() {
    assert_eq!(
      deno_supply_chain::node_headers::NODE_HEADERS_VERSION,
      deno_runtime::deno_node::NODE_VERSION
    );
    assert_eq!(
      deno_supply_chain::node_headers::NODE_HEADERS_SHA256.len(),
      64
    );
  }

  #[test]
  fn npm_resolution_state_fd_env_var_matches_process() {
    assert_eq!(
      deno_supply_chain::node_headers::NPM_RESOLUTION_STATE_FD_ENV_VAR_NAME,
      deno_runtime::deno_process::NPM_RESOLUTION_STATE_FD_ENV_VAR_NAME
    );
  }

  #[test]
  fn node_lib_imports_every_napi_symbol_from_node_exe() {
    use deno_supply_chain::node_headers::MachineTypes;
    use deno_supply_chain::node_headers::def_exports;
    use deno_supply_chain::node_headers::node_import_library;
    let def = deno_runtime::deno_napi::WINDOWS_SYMBOL_EXPORTS_DEF;
    let expected = def_exports(def);
    assert!(expected.contains(&"napi_create_function"));
    assert!(expected.contains(&"napi_module_register"));
    assert!(expected.contains(&"node_api_create_syntax_error"));
    assert!(!expected.contains(&"EXPORTS"));
    for machine in [MachineTypes::AMD64, MachineTypes::ARM64] {
      let lib = node_import_library(machine, def).unwrap();
      let text = String::from_utf8_lossy(&lib);
      assert!(text.contains("__IMPORT_DESCRIPTOR_node"));
      assert!(text.contains("__NULL_IMPORT_DESCRIPTOR"));
    }
  }
}
