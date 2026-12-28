// Copyright 2018-2026 the Deno authors. MIT license.

pub mod augmentations;
pub mod npm_compat;

use std::sync::Arc;

use deno_cli_core::args::Flags;
use deno_cli_core::args::SyncTypesFlags;
use deno_cli_core::factory::CliFactory;
use deno_cli_core::graph_container::CollectSpecifiersOptions;
use deno_core::anyhow::bail;
use deno_core::error::AnyError;
use deno_core::url::Url;

pub use augmentations::graph_augmentation_names;
pub use npm_compat::npm_compat_dir;

/// `deno sync-types`: generate a tsconfig + type mappings so stock TypeScript
/// tooling can type-check the project. Assumes dependencies are already
/// installed (run `deno install` first); materializes `jsr:`/`http(s):` types
/// and writes `.deno/tsconfig.json`.
/// How `sync_types_command` should treat the root `tsconfig.json`.
#[derive(Debug, Clone, Copy)]
pub enum RootTsConfigMode {
  /// Always create/update a root `tsconfig.json` extending `.deno/tsconfig.json`
  /// (used by the standalone `deno sync-types` command, for IDE setup).
  Always,
  /// Only manage the root `tsconfig.json` when Deno is honoring a user's
  /// tsconfig (a deno.json/package.json is present and config isn't disabled).
  /// Used by `deno check`, which otherwise points tsc at `.deno/tsconfig.json`
  /// directly and must not rewrite a tsconfig Deno is ignoring, and by the
  /// language server's tsgo backend ([`SYNC_TYPES_FOR_EDITOR_ENV`], denext),
  /// which never writes the root config at all.
  CheckMode,
}

/// The language server's tsgo backend (`cli/lsp/src/tsgo.rs`) runs `deno
/// sync-types` for a project whose editor buffers import packages no file on
/// disk imports yet; it names them here, one per line (internal).
pub const SYNC_TYPES_EXTRA_SPECIFIERS_ENV: &str =
  "DENO_INTERNAL_SYNC_TYPES_SPECIFIERS";

/// The language server's tsgo backend runs `deno sync-types` with this set
/// (internal): the root `tsconfig.json` is then left alone (neither created
/// nor rewritten), because the backend gives tsgo the root config as an open
/// document instead (`tsconfig_gen::build_editor_root_config`), so an editor
/// session never changes a file in the user's repository besides `.deno/`.
pub const SYNC_TYPES_FOR_EDITOR_ENV: &str =
  "DENO_INTERNAL_SYNC_TYPES_FOR_EDITOR";

/// How `deno sync-types` treats the root `tsconfig.json`: managed, unless the
/// language server runs it ([`SYNC_TYPES_FOR_EDITOR_ENV`]).
pub fn sync_types_root_tsconfig_mode() -> RootTsConfigMode {
  match std::env::var_os(SYNC_TYPES_FOR_EDITOR_ENV) {
    Some(value) if value == "1" => RootTsConfigMode::CheckMode,
    _ => RootTsConfigMode::Always,
  }
}

/// The extra specifiers [`SYNC_TYPES_EXTRA_SPECIFIERS_ENV`] names.
pub fn sync_types_extra_specifiers_from_env() -> Vec<String> {
  std::env::var(SYNC_TYPES_EXTRA_SPECIFIERS_ENV)
    .map(|value| {
      value
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
    })
    .unwrap_or_default()
}

/// Generate the stock `tsconfig.json` and `.deno/` types (`deno sync-types`,
/// and the native type check). `extra_specifiers` are external specifiers
/// (`jsr:`, `npm:`, import-map keys) to map besides those the roots' graph
/// imports: a doc test's code blocks, which live in the caller's memory only.
pub async fn sync_types_command(
  flags: Arc<Flags>,
  sync_types_flags: SyncTypesFlags,
  root_tsconfig_mode: RootTsConfigMode,
  extra_specifiers: Vec<String>,
) -> Result<(), AnyError> {
  let factory = CliFactory::from_flags(flags);
  let cli_options = factory.cli_options()?;
  let file_fetcher = factory.file_fetcher()?.clone();
  let http_client = factory.http_client_provider().get_or_create()?;
  let permissions = factory.root_permissions_container()?.clone();

  // Generate at the workspace/config root, not the current working directory,
  // so running `deno sync-types` from a subdirectory still writes the config
  // next to deno.json and picks up the root import map.
  let project_root = cli_options
    .workspace()
    .root_dir_url()
    .to_file_path()
    .map_err(|_| {
      deno_core::anyhow::anyhow!("workspace root is not a local directory")
    })?;

  let has_explicit_roots = !sync_types_flags.roots.is_empty();
  let root_patterns = if has_explicit_roots {
    sync_types_flags.roots
  } else {
    vec![".".to_string()]
  };

  // Build the module graph over either the requested roots or the whole
  // project to discover every external (npm:/jsr:/http(s):) specifier the code
  // actually uses — including specifiers written directly in source and across
  // workspace members, not just those declared in the root import map.
  let (graph_specifiers, local_wasm_modules, augmented_modules) = {
    let graph_container = factory.main_module_graph_container().await?;
    let roots = graph_container.collect_specifiers(
      &root_patterns,
      CollectSpecifiersOptions {
        include_ignored_specified: has_explicit_roots,
      },
    )?;
    let deno_dir_root = factory.deno_dir().ok().map(|d| d.root.clone());
    let roots: Vec<_> = roots
      .into_iter()
      .filter(|u| {
        let Ok(path) = u.to_file_path() else {
          return true;
        };
        if let Some(root) = &deno_dir_root
          && path.starts_with(root)
        {
          return false;
        }
        let rel = path.strip_prefix(&project_root).unwrap_or(&path);
        !rel.components().any(|c| {
          matches!(c.as_os_str().to_str(), Some("node_modules") | Some(".deno"))
        })
      })
      .collect();
    if has_explicit_roots && roots.is_empty() {
      bail!("No matching module graph roots found.");
    }

    let graph_creator = factory.module_graph_creator().await?;
    let quiet = deno_lib::util::logger::quiet_below_error();
    let graph_result = graph_creator
      .create_graph_with_options(
        deno_cli_core::graph_util::CreateGraphOptions {
          graph_kind: deno_graph::GraphKind::All,
          roots: roots.clone(),
          imports: vec![],
          is_dynamic: false,
          loader: None,
          npm_caching: cli_options.default_npm_caching_strategy(),
        },
      )
      .await;
    drop(quiet);
    let graph = match graph_result {
      Ok(graph) => graph,
      Err(e) => {
        log::debug!("sync-types: graph build failed (continuing): {e}");
        deno_graph::ModuleGraph::new(deno_graph::GraphKind::All)
      }
    };

    let mut specifiers = std::collections::BTreeSet::new();
    for root in &roots {
      if matches!(root.scheme(), "http" | "https") {
        specifiers.insert(root.to_string());
      }
    }
    let mut local_wasm_modules: Vec<(Url, String)> = Vec::new();
    for module in graph.modules() {
      if let deno_graph::Module::Wasm(wasm) = module
        && wasm.specifier.scheme() == "file"
      {
        let dts = if !wasm.source_dts.is_empty() {
          wasm.source_dts.to_string()
        } else {
          match deno_graph::source::wasm::wasm_module_to_dts(&wasm.source) {
            Ok(dts) => dts,
            Err(e) => {
              log::debug!(
                "wasm dts generation failed for {}: {e}",
                wasm.specifier
              );
              continue;
            }
          }
        };
        local_wasm_modules.push((wasm.specifier.clone(), dts));
      }
      for (raw, _dep) in module.dependencies() {
        if raw.starts_with('.')
          || raw.starts_with('/')
          || raw.starts_with("node:")
        {
          continue;
        }
        specifiers.insert(raw.clone());
      }
    }
    let augmented_modules = augmentations::graph_augmentation_names(&graph);
    specifiers.extend(augmented_modules.iter().cloned());
    specifiers.extend(extra_specifiers);
    (
      specifiers.into_iter().collect::<Vec<_>>(),
      local_wasm_modules,
      augmented_modules,
    )
  };

  let npm_resolver = factory.npm_resolver().await?.clone();

  let root_specifier = cli_options
    .workspace()
    .root_dir_url()
    .join("__deno_root__.ts")
    .ok();
  let resolved_compiler_options = root_specifier.as_ref().and_then(|spec| {
    factory
      .compiler_options_resolver()
      .ok()
      .and_then(|resolver| {
        resolver
          .for_specifier(spec)
          .compiler_options_for_lib(cli_options.ts_type_lib_window())
          .ok()
      })
      .map(|opts| opts.0.clone())
  });

  let manage_root_tsconfig = match root_tsconfig_mode {
    RootTsConfigMode::Always => true,
    RootTsConfigMode::CheckMode => false,
  };

  let type_check_remote =
    cli_options.type_check_mode() == deno_cli_core::args::TypeCheckMode::All;

  let root_config = cli_options
    .workspace()
    .root_deno_json()
    .and_then(|config| config.specifier.to_file_path().ok());
  let import_map_flag = cli_options
    .resolve_specified_import_map_specifier()
    .ok()
    .flatten()
    .and_then(|specifier| specifier.to_file_path().ok());
  let vitest_compat = cli_options
    .resolve_workspace_test_options(&Default::default())
    .vitest_compat;
  if vitest_compat {
    deno_cli_core::vitest::write_native_check_types(&project_root)?;
  }
  let npm_compat_dir = npm_compat::npm_compat_dir(
    factory.deno_dir().ok().map(|d| d.root.as_path()),
    &project_root,
  );
  let installed = npm_compat::setup_npm_compat(
    &project_root,
    &npm_compat_dir,
    root_config.as_deref(),
    import_map_flag.as_deref(),
    &file_fetcher,
    &http_client,
    &permissions,
    &graph_specifiers,
    &local_wasm_modules,
    &npm_resolver,
    resolved_compiler_options.as_ref(),
    manage_root_tsconfig,
    type_check_remote,
  )
  .await?;
  if vitest_compat {
    deno_cli_core::vitest::add_native_check_type_paths(
      &project_root,
      &project_root.join(".deno").join("tsconfig.json"),
    )?;
  }
  augmentations::add_augmented_module_imports(
    &project_root,
    &project_root.join(".deno").join("tsconfig.json"),
    &augmented_modules,
  )?;

  log::info!(
    "{} tsconfig for stock TypeScript at {}",
    deno_terminal::colors::green("Synced"),
    if manage_root_tsconfig {
      project_root.join("tsconfig.json")
    } else {
      project_root.join(".deno").join("tsconfig.json")
    }
    .display(),
  );
  for pkg in &installed {
    log::debug!("  installed jsr package {}@{}", pkg.name, pkg.version);
  }
  if !installed.is_empty() {
    log::info!("  installed {} jsr package(s)", installed.len());
  }
  Ok(())
}
