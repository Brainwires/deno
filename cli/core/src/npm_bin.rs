// Copyright 2018-2026 the Deno authors. MIT license.

use std::collections::BTreeMap;

use deno_core::anyhow::Context;
use deno_core::error::AnyError;
use deno_runtime::deno_permissions::PathQueryDescriptor;
use node_resolver::BinValue;

use crate::args::Flags;
use crate::args::FlagsExt;
use crate::factory::CliFactory;
use crate::npm::CliNpmResolver;

pub fn run_js_file(
  main_module: &deno_core::url::Url,
  deno_args: &[String],
  argv: &[String],
  npm_process_state: Option<String>,
  npm: bool,
) -> Result<i32, AnyError> {
  use deno_runtime::deno_io::FromRawIoHandle;

  let deno_exe = crate::node_compat_shim::current_deno_exe()
    .context("Failed to get current executable path")?;

  let mut args: Vec<std::ffi::OsString> = vec!["run".into()];
  args.extend(deno_args.iter().map(|s| s.into()));
  args.push(main_module.as_str().into());
  args.extend(argv.iter().map(|s| s.into()));

  let mut command = std::process::Command::new(deno_exe);
  command.args(&args);

  let _temp_file = if let Some(state) = &npm_process_state {
    let fd =
      deno_runtime::deno_process::npm_process_state_tempfile(state.as_bytes())
        .context("Failed to create npm process state tempfile")?;
    command.env(
      deno_runtime::deno_process::NPM_RESOLUTION_STATE_FD_ENV_VAR_NAME,
      (fd as usize).to_string(),
    );
    // Keep the file alive until the subprocess completes
    // SAFETY: fd is valid
    Some(unsafe { std::fs::File::from_raw_io_handle(fd) })
  } else {
    None
  };

  if npm {
    crate::npm::set_npm_user_agent();
  }

  #[cfg(unix)]
  {
    use std::os::unix::process::CommandExt;
    Err(command.exec().into())
  }
  #[cfg(not(unix))]
  {
    let mut child =
      command.spawn().context("Failed to spawn deno subprocess")?;
    let status = child.wait().context("Failed to wait for deno subprocess")?;
    Ok(status.code().unwrap_or(1))
  }
}

pub fn get_npm_process_state(npm_resolver: &CliNpmResolver) -> Option<String> {
  match npm_resolver {
    deno_resolver::npm::NpmResolver::Managed(managed) => {
      let linker_mode = match managed.linker_mode() {
        deno_config::deno_json::NodeModulesLinkerMode::Hoisted => {
          deno_npm_installer::process_state::NpmProcessStateLinkerMode::Hoisted
        }
        deno_config::deno_json::NodeModulesLinkerMode::Isolated => {
          deno_npm_installer::process_state::NpmProcessStateLinkerMode::Isolated
        }
      };
      Some(
        deno_npm_installer::process_state::NpmProcessState::new_managed(
          managed.resolution().serialized_valid_snapshot(),
          managed.root_node_modules_path(),
          linker_mode,
        )
        .as_serialized(),
      )
    }
    deno_resolver::npm::NpmResolver::Byonm(_) => None,
  }
}

/// The flag that keeps `Object.prototype.__proto__`, which Node mode turns on.
const UNSAFE_PROTO_FLAG: &str = "--unstable-unsafe-proto";

pub fn run_bin_value(
  factory: &CliFactory,
  flags: &Flags,
  bin_value: BinValue,
  npm_process_state: Option<String>,
  unstable_args: &[String],
  // Extra `deno run` args carrying the user's ORIGINAL CLI selections (config,
  // minimum-dependency-age, permission-set). Computed by the caller from the
  // original flags/cwd via `forwarded_run_args`, NOT from `flags` here: in the
  // npm auto-install path `flags` is the internal runner flags whose
  // `config_flag` points at a generated temp `deno.json` (issue #35991).
  forwarded_args: &[String],
) -> Result<i32, AnyError> {
  match bin_value {
    BinValue::JsFile(path_buf) => {
      let path = deno_path_util::url_from_file_path(path_buf.as_ref())?;
      let mut deno_args = flags.to_permission_args();
      deno_args.extend(unstable_args.iter().cloned());
      // denext: an npm package's bin is Node code, run as `node` runs it:
      // with `Object.prototype.__proto__` (pm2's dependencies assign it).
      if !deno_args.iter().any(|a| a == UNSAFE_PROTO_FLAG) {
        deno_args.push(UNSAFE_PROTO_FLAG.to_string());
      }
      deno_args.extend(forwarded_args.iter().cloned());

      run_js_file(&path, &deno_args, &flags.argv, npm_process_state, true)
    }
    BinValue::Executable(mut path_buf) => {
      if cfg!(windows) && path_buf.extension().is_none() {
        // prefer cmd shim over sh
        path_buf.set_extension("cmd");
        if !path_buf.exists() {
          //  just fall back to original path
          path_buf.set_extension("");
        }
      }
      // denext: a native executable runs directly, outside the kernel
      // sandbox a `deno run` child would apply
      crate::sandbox::refuse_unconfined_program(
        factory.cli_options()?,
        &format!("the native executable {}", path_buf.display()),
      )?;
      let permissions = factory.root_permissions_container()?;
      permissions.check_run(
        &deno_runtime::deno_permissions::RunQueryDescriptor::Path(
          PathQueryDescriptor::new(
            &factory.sys(),
            std::borrow::Cow::Borrowed(path_buf.as_ref()),
          )?,
        ),
        "entrypoint",
      )?;
      let mut child = std::process::Command::new(path_buf)
        .args(&flags.argv)
        .spawn()
        .context("Failed to spawn command")?;
      let status = child.wait()?;
      Ok(status.code().unwrap_or(1))
    }
  }
}

/// Try to find a bin value from a map of bins, with fallbacks for scoped package names
/// and single-bin packages.
pub fn find_bin_value(
  bins: &BTreeMap<String, BinValue>,
  bin_name: &str,
) -> Option<BinValue> {
  bins
    .get(bin_name)
    .or_else(|| {
      // Try the package name without scope as fallback
      if bin_name.starts_with('@') && bin_name.contains('/') {
        bin_name
          .split('/')
          .next_back()
          .and_then(|name| bins.get(name))
      } else {
        None
      }
    })
    .or_else(|| {
      // If there's only one bin, use it
      if bins.len() == 1 {
        bins.values().next()
      } else {
        None
      }
    })
    .cloned()
}
