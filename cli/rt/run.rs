// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;

use deno_cache_dir::npm::NpmCacheDir;
use deno_config::workspace::ResolverWorkspaceJsrPackage;
use deno_core::FastString;
use deno_core::ModuleLoadOptions;
use deno_core::ModuleLoadReferrer;
use deno_core::ModuleLoader;
use deno_core::ModuleSourceCode;
use deno_core::ModuleSpecifier;
use deno_core::ModuleType;
use deno_core::RequestedModuleType;
use deno_core::ResolutionKind;
use deno_core::SourceCodeCacheInfo;
use deno_core::error::AnyError;
use deno_core::error::ModuleLoaderError;
use deno_core::futures::FutureExt;
use deno_core::futures::future::LocalBoxFuture;
use deno_core::url::Url;
use deno_core::v8_set_flags;
use deno_error::JsErrorBox;
use deno_lib::args::CaData;
use deno_lib::args::RootCertStoreLoadError;
use deno_lib::args::get_root_cert_store;
use deno_lib::args::npm_pkg_req_ref_to_binary_command;
use deno_lib::loader::as_deno_resolver_requested_module_type;
use deno_lib::loader::loaded_module_source_to_module_source_code;
use deno_lib::loader::module_format_from_requested_type;
use deno_lib::loader::module_type_from_media_and_requested_type;
use deno_lib::npm::DenyReadPackageJsonFilter;
use deno_lib::npm::NpmRegistryReadPermissionChecker;
use deno_lib::npm::NpmRegistryReadPermissionCheckerMode;
use deno_lib::npm::create_npm_process_state_provider;
use deno_lib::standalone::binary::NodeModules;
use deno_lib::util::hash::FastInsecureHasher;
use deno_lib::util::text_encoding::from_utf8_lossy_cow;
use deno_lib::util::text_encoding::from_utf8_lossy_owned;
use deno_lib::util::v8::construct_v8_flags;
use deno_lib::worker::CreateModuleLoaderResult;
use deno_lib::worker::LibMainWorkerFactory;
use deno_lib::worker::LibMainWorkerOptions;
use deno_lib::worker::ModuleLoaderFactory;
use deno_lib::worker::StorageKeyResolver;
use deno_media_type::MediaType;
use deno_npm::resolution::NpmResolutionSnapshot;
use deno_npmrc::ResolvedNpmRc;
use deno_package_json::PackageJsonDepValue;
use deno_resolver::DenoResolveErrorKind;
use deno_resolver::cjs::CjsTracker;
use deno_resolver::cjs::IsCjsResolutionMode;
use deno_resolver::loader::NpmModuleLoader;
use deno_resolver::npm::ByonmNpmResolverCreateOptions;
use deno_resolver::npm::CreateInNpmPkgCheckerOptions;
use deno_resolver::npm::DenoInNpmPackageChecker;
use deno_resolver::npm::NpmReqResolver;
use deno_resolver::npm::NpmReqResolverOptions;
use deno_resolver::npm::NpmResolver;
use deno_resolver::npm::NpmResolverCreateOptions;
use deno_resolver::npm::managed::ManagedInNpmPkgCheckerCreateOptions;
use deno_resolver::npm::managed::ManagedNpmResolverCreateOptions;
use deno_resolver::npm::managed::NpmResolutionCell;
use deno_resolver::workspace::MappedResolution;
use deno_resolver::workspace::SloppyImportsOptions;
use deno_resolver::workspace::WorkspaceResolver;
use deno_runtime::FeatureChecker;
use deno_runtime::WorkerExecutionMode;
use deno_runtime::WorkerLogLevel;
use deno_runtime::code_cache::CodeCache;
use deno_runtime::deno_fs::FileSystem;
use deno_runtime::deno_node::NodeRequireLoader;
use deno_runtime::deno_node::create_host_defined_options;
use deno_runtime::deno_node::ops::module_hooks::LoaderHookRegistry;
use deno_runtime::deno_permissions::CheckSpecifierKind;
use deno_runtime::deno_permissions::Permissions;
use deno_runtime::deno_permissions::PermissionsContainer;
use deno_runtime::deno_permissions::desktop_ipc;
use deno_runtime::deno_permissions::desktop_ipc::DesktopIpcNamespace;
use deno_runtime::deno_tls::RootCertStoreProvider;
use deno_runtime::deno_tls::rustls::RootCertStore;
use deno_runtime::deno_web::Blob;
use deno_runtime::deno_web::BlobStore;
use deno_runtime::permissions::RuntimePermissionDescriptorParser;
use deno_semver::npm::NpmPackageReqReference;
use node_resolver::DenoIsBuiltInNodeModuleChecker;
use node_resolver::NodeResolutionKind;
use node_resolver::NodeResolver;
use node_resolver::PackageJsonResolver;
use node_resolver::PackageJsonThreadLocalCache;
use node_resolver::ResolutionMode;
use node_resolver::analyze::CjsAnalysisSourceProvider;
use node_resolver::analyze::CjsModuleExportAnalyzer;
use node_resolver::analyze::NodeCodeTranslator;
use node_resolver::cache::NodeResolutionSys;
use node_resolver::errors::PackageJsonLoadError;
use sys_traits::EnvCurrentDir;
use sys_traits::EnvVar;

use crate::binary::DenoCompileModuleSource;
use crate::binary::StandaloneData;
use crate::binary::StandaloneModules;
use crate::binary::transpile_runtime_module;
use crate::code_cache::DenoCompileCodeCache;
use crate::file_system::DenoRtSys;
use crate::file_system::FileBackedVfs;
use crate::node::CjsCodeAnalyzer;
use crate::node::DenoRtCjsTracker;
use crate::node::DenoRtNodeCodeTranslator;
use crate::node::DenoRtNodeResolver;
use crate::node::DenoRtNpmModuleLoader;
use crate::node::DenoRtNpmReqResolver;

struct SharedModuleLoaderState {
  blob_store: Arc<BlobStore>,
  cjs_tracker: Arc<DenoRtCjsTracker>,
  code_cache: Option<Arc<DenoCompileCodeCache>>,
  modules: Arc<StandaloneModules>,
  node_code_translator: Arc<DenoRtNodeCodeTranslator>,
  node_resolver: Arc<DenoRtNodeResolver>,
  npm_module_loader: Arc<DenoRtNpmModuleLoader>,
  npm_registry_permission_checker: NpmRegistryReadPermissionChecker<DenoRtSys>,
  npm_req_resolver: Arc<DenoRtNpmReqResolver>,
  vfs: Arc<FileBackedVfs>,
  workspace_resolver: WorkspaceResolver<DenoRtSys>,
}

impl SharedModuleLoaderState {
  fn get_code_cache(
    &self,
    specifier: &Url,
    source: &[u8],
  ) -> Option<SourceCodeCacheInfo> {
    let Some(code_cache) = &self.code_cache else {
      return None;
    };
    if !code_cache.enabled() {
      return None;
    }
    // deno version is already included in the root cache key
    let hash = FastInsecureHasher::new_without_deno_version()
      .write_hashable(source)
      .finish();
    let data = code_cache.get_sync(
      specifier,
      deno_runtime::code_cache::CodeCacheType::EsModule,
      hash,
    );
    Some(SourceCodeCacheInfo {
      hash,
      data: data.map(Cow::Owned),
    })
  }
}

#[derive(Clone)]
struct EmbeddedModuleLoader {
  shared: Arc<SharedModuleLoaderState>,
  hook_registry: LoaderHookRegistry,
  permissions: PermissionsContainer,
  /// Whether this loader belongs to a web worker. A worker's main module is
  /// checked against read permissions like a dynamic import (as in `deno run`).
  is_worker: bool,
  sys: DenoRtSys,
  /// For blob/object-URL module workers, the captured root blob and its
  /// specifier. Used so the worker's root module load resolves from the
  /// synchronously-captured blob even if `URL.revokeObjectURL` has since
  /// removed it from the blob store.
  maybe_main_module_blob: Option<(ModuleSpecifier, Arc<Blob>)>,
}

impl std::fmt::Debug for EmbeddedModuleLoader {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EmbeddedModuleLoader").finish()
  }
}

struct StandaloneCjsAnalysisSourceProvider<'a> {
  loader: &'a EmbeddedModuleLoader,
  permissions: PermissionsContainer,
}

impl<'a> StandaloneCjsAnalysisSourceProvider<'a> {
  fn new(loader: &'a EmbeddedModuleLoader) -> Self {
    Self {
      loader,
      permissions: loader.permissions.deep_clone_without_prompt(),
    }
  }
}

impl CjsAnalysisSourceProvider for StandaloneCjsAnalysisSourceProvider<'_> {
  fn load_source<'a>(&'a self, specifier: &Url) -> Option<Cow<'a, str>> {
    let path = deno_path_util::url_to_file_path(specifier).ok()?;
    let mut permissions = self.permissions.clone();
    let path = self
      .loader
      .ensure_read_permission(&mut permissions, Cow::Owned(path))
      .ok()?;
    self
      .loader
      .load_text_file_lossy(&path)
      .ok()
      .map(|source| Cow::Owned(source.to_string()))
  }
}

impl EmbeddedModuleLoader {
  /// Local files that aren't embedded in the binary are read from the host
  /// file system. When loaded via `import()` or as a worker's main module,
  /// they must pass the read permission check, the same as in `deno run`.
  fn check_host_fs_read_permission(
    &self,
    specifier: &Url,
    is_dynamic_import: bool,
  ) -> Result<(), JsErrorBox> {
    if specifier.scheme() != "file" || !(is_dynamic_import || self.is_worker) {
      return Ok(());
    }
    if let Ok(path) = deno_path_util::url_to_file_path(specifier)
      && self.shared.vfs.file_entry(&path).is_ok()
    {
      return Ok(());
    }
    self
      .permissions
      .check_specifier(specifier, CheckSpecifierKind::Dynamic)
      .map_err(JsErrorBox::from_err)
  }

  fn resolve_inner(
    &self,
    raw_specifier: &str,
    referrer: &str,
    _kind: ResolutionKind,
  ) -> Result<Url, ModuleLoaderError> {
    let referrer = if referrer == "." {
      #[allow(
        clippy::disallowed_methods,
        reason = "ok to use current_dir here"
      )]
      let current_dir =
        self.sys.env_current_dir().map_err(JsErrorBox::from_err)?;
      deno_core::resolve_path(".", &current_dir)
        .map_err(JsErrorBox::from_err)?
    } else {
      Url::parse(referrer).map_err(|err| {
        JsErrorBox::type_error(format!(
          "Referrer uses invalid specifier: {}",
          err
        ))
      })?
    };
    let resolution_mode = if self
      .shared
      .cjs_tracker
      .is_maybe_cjs(&referrer, MediaType::from_specifier(&referrer))
      .map_err(JsErrorBox::from_err)?
    {
      ResolutionMode::Require
    } else {
      ResolutionMode::Import
    };

    if self.shared.node_resolver.in_npm_package(&referrer) {
      return self
        .shared
        .node_resolver
        .resolve(
          raw_specifier,
          &referrer,
          resolution_mode,
          NodeResolutionKind::Execution,
        )
        .and_then(|res| res.into_url())
        .map_err(JsErrorBox::from_err);
    }

    let mapped_resolution = self.shared.workspace_resolver.resolve(
      raw_specifier,
      &referrer,
      deno_resolver::workspace::ResolutionKind::Execution,
    );

    match mapped_resolution {
      Ok(MappedResolution::WorkspaceJsrPackage { specifier, .. }) => {
        Ok(specifier)
      }
      Ok(MappedResolution::WorkspaceNpmPackage {
        target_pkg_json: pkg_json,
        sub_path,
        ..
      }) => Ok(
        self
          .shared
          .node_resolver
          .resolve_package_subpath_from_deno_module(
            pkg_json.dir_path(),
            sub_path.as_deref(),
            Some(&referrer),
            resolution_mode,
            NodeResolutionKind::Execution,
          )
          .map_err(JsErrorBox::from_err)
          .and_then(|url_or_path| {
            url_or_path.into_url().map_err(JsErrorBox::from_err)
          })?,
      ),
      Ok(MappedResolution::PackageJson {
        dep_result,
        sub_path,
        alias,
        ..
      }) => match dep_result
        .as_ref()
        .map_err(|e| JsErrorBox::from_err(e.clone()))?
      {
        PackageJsonDepValue::File(_) => Err(JsErrorBox::from_err(
          DenoResolveErrorKind::UnsupportedPackageJsonFileSpecifier.into_box(),
        )),
        PackageJsonDepValue::Remote(_) => Err(JsErrorBox::from_err(
          DenoResolveErrorKind::UnsupportedPackageJsonRemoteSpecifier
            .into_box(),
        )),
        PackageJsonDepValue::Req(req) => Ok(
          self
            .shared
            .npm_req_resolver
            .resolve_req_with_sub_path(
              req,
              sub_path.as_deref(),
              &referrer,
              resolution_mode,
              NodeResolutionKind::Execution,
            )
            .map_err(JsErrorBox::from_err)
            .and_then(|url_or_path| {
              url_or_path.into_url().map_err(JsErrorBox::from_err)
            })?,
        ),
        PackageJsonDepValue::Workspace { name, version_req } => {
          let pkg_folder = self
            .shared
            .workspace_resolver
            .resolve_workspace_pkg_json_folder_for_pkg_json_dep(
              name.as_deref().unwrap_or(alias),
              version_req,
            )
            .map_err(JsErrorBox::from_err)?;
          Ok(
            self
              .shared
              .node_resolver
              .resolve_package_subpath_from_deno_module(
                pkg_folder,
                sub_path.as_deref(),
                Some(&referrer),
                resolution_mode,
                NodeResolutionKind::Execution,
              )
              .map_err(JsErrorBox::from_err)
              .and_then(|url_or_path| {
                url_or_path.into_url().map_err(JsErrorBox::from_err)
              })?,
          )
        }
        PackageJsonDepValue::Catalog(catalog_name) => {
          match self
            .shared
            .workspace_resolver
            .resolve_catalog_dep(alias, catalog_name)
          {
            Some(req) => Ok(
              self
                .shared
                .npm_req_resolver
                .resolve_req_with_sub_path(
                  &req,
                  sub_path.as_deref(),
                  &referrer,
                  resolution_mode,
                  NodeResolutionKind::Execution,
                )
                .map_err(JsErrorBox::from_err)
                .and_then(|url_or_path| {
                  url_or_path.into_url().map_err(JsErrorBox::from_err)
                })?,
            ),
            None => Err(JsErrorBox::generic(format!(
              "Package '{}' not found in catalog",
              alias
            ))),
          }
        }
      },
      Ok(MappedResolution::PackageJsonImport { pkg_json }) => self
        .shared
        .node_resolver
        .resolve_package_import(
          raw_specifier,
          Some(&node_resolver::UrlOrPathRef::from_url(&referrer)),
          Some(pkg_json),
          resolution_mode,
          NodeResolutionKind::Execution,
        )
        .map_err(JsErrorBox::from_err)
        .and_then(|url_or_path| {
          url_or_path.into_url().map_err(JsErrorBox::from_err)
        }),
      Ok(MappedResolution::Normal { specifier, .. }) => {
        if let Ok(reference) =
          NpmPackageReqReference::from_specifier(&specifier)
        {
          return self
            .shared
            .npm_req_resolver
            .resolve_req_reference(
              &reference,
              &referrer,
              resolution_mode,
              NodeResolutionKind::Execution,
            )
            .map_err(JsErrorBox::from_err)
            .and_then(|url_or_path| {
              url_or_path.into_url().map_err(JsErrorBox::from_err)
            });
        }

        if specifier.scheme() == "jsr"
          && let Some(specifier) = self
            .shared
            .modules
            .resolve_specifier(&specifier)
            .map_err(JsErrorBox::from_err)?
        {
          return Ok(specifier.clone());
        }

        Ok(
          self
            .shared
            .node_resolver
            .handle_if_in_node_modules(&specifier)
            .unwrap_or(specifier),
        )
      }
      Err(err)
        if err.is_unmapped_bare_specifier() && referrer.scheme() == "file" =>
      {
        let maybe_res = self
          .shared
          .npm_req_resolver
          .resolve_if_for_npm_pkg(
            raw_specifier,
            &referrer,
            resolution_mode,
            NodeResolutionKind::Execution,
          )
          .map_err(JsErrorBox::from_err)?;
        if let Some(res) = maybe_res {
          return res.into_url().map_err(JsErrorBox::from_err);
        }
        Err(JsErrorBox::from_err(err))
      }
      Err(err) => Err(JsErrorBox::from_err(err)),
    }
  }

  /// Load a module using the default embedded/filesystem logic, including
  /// the async npm-package path. Used both by `ModuleLoader::load` after
  /// data-URL/hook routing and by the hook-fallthrough branch when a load
  /// hook calls `nextLoad()` without short-circuiting.
  fn load_default(
    &self,
    original_specifier: &Url,
    maybe_referrer: Option<&ModuleLoadReferrer>,
    options: ModuleLoadOptions,
  ) -> deno_core::ModuleLoadResponse {
    if let Err(err) = self.check_host_fs_read_permission(
      original_specifier,
      options.is_dynamic_import,
    ) {
      return deno_core::ModuleLoadResponse::Sync(Err(err));
    }

    if self.shared.node_resolver.in_npm_package(original_specifier) {
      let loader = self.clone();
      let shared = self.shared.clone();
      let original_specifier = original_specifier.clone();
      let maybe_referrer = maybe_referrer.map(|r| r.specifier.clone());
      return deno_core::ModuleLoadResponse::Async(
        async move {
          let source_provider =
            StandaloneCjsAnalysisSourceProvider::new(&loader);
          let code_source = shared
            .npm_module_loader
            .load(
              Cow::Borrowed(&original_specifier),
              maybe_referrer.as_ref(),
              &as_deno_resolver_requested_module_type(
                &options.requested_module_type,
              ),
              Some(&source_provider),
            )
            .await
            .map_err(JsErrorBox::from_err)?;
          let module_type = module_type_from_media_and_requested_type(
            code_source.media_type,
            &options.requested_module_type,
          );
          // Only JavaScript modules produce a V8 code cache. Requesting one
          // for other module types (JSON, Wasm, etc.) bumps the `FirstRun`
          // strategy's pending counter via `get_sync` without a matching
          // `set_sync`, preventing the cache from ever being serialized.
          // See https://github.com/denoland/deno/issues/31766
          let code_cache_entry = if module_type == ModuleType::JavaScript {
            shared.get_code_cache(
              &code_source.specifier,
              code_source.source.as_bytes(),
            )
          } else {
            None
          };
          Ok(deno_core::ModuleSource::new_with_redirect(
            module_type,
            loaded_module_source_to_module_source_code(code_source.source),
            &original_specifier,
            &code_source.specifier,
            code_cache_entry,
          ))
        }
        .boxed_local(),
      );
    }

    match self.shared.modules.read(original_specifier) {
      Ok(Some(module)) => {
        match options.requested_module_type {
          RequestedModuleType::Text | RequestedModuleType::Bytes => {
            let module_source = DenoCompileModuleSource::Bytes(module.data);
            return deno_core::ModuleLoadResponse::Sync(Ok(
              deno_core::ModuleSource::new_with_redirect(
                match options.requested_module_type {
                  RequestedModuleType::Text => ModuleType::Text,
                  RequestedModuleType::Bytes => ModuleType::Bytes,
                  _ => unreachable!(),
                },
                match options.requested_module_type {
                  RequestedModuleType::Text => module_source.into_for_v8(),
                  RequestedModuleType::Bytes => {
                    ModuleSourceCode::Bytes(module_source.into_bytes_for_v8())
                  }
                  _ => unreachable!(),
                },
                original_specifier,
                module.specifier,
                None,
              ),
            ));
          }
          RequestedModuleType::Other(_)
          | RequestedModuleType::None
          | RequestedModuleType::Json => {
            // ignore
          }
        }

        let media_type = module.media_type;
        let (module_specifier, module_type, module_source) =
          module.into_parts();
        let is_maybe_cjs = match self
          .shared
          .cjs_tracker
          .is_maybe_cjs(original_specifier, media_type)
        {
          Ok(is_maybe_cjs) => is_maybe_cjs,
          Err(err) => {
            return deno_core::ModuleLoadResponse::Sync(Err(
              JsErrorBox::type_error(format!("{:?}", err)),
            ));
          }
        };
        if is_maybe_cjs {
          let original_specifier = original_specifier.clone();
          let module_specifier = module_specifier.clone();
          let loader = self.clone();
          let shared = self.shared.clone();
          deno_core::ModuleLoadResponse::Async(
            async move {
              let source = match module_source {
                DenoCompileModuleSource::String(string) => {
                  Cow::Borrowed(string)
                }
                DenoCompileModuleSource::Bytes(module_code_bytes) => {
                  match module_code_bytes {
                    Cow::Owned(bytes) => {
                      Cow::Owned(from_utf8_lossy_owned(bytes))
                    }
                    Cow::Borrowed(bytes) => String::from_utf8_lossy(bytes),
                  }
                }
              };
              let source_provider =
                StandaloneCjsAnalysisSourceProvider::new(&loader);
              let source = shared
                .node_code_translator
                .translate_cjs_to_esm_with_source_provider(
                  &module_specifier,
                  Some(source),
                  Some(&source_provider),
                )
                .await
                .map_err(JsErrorBox::from_err)?
                .into_owned();
              let module_source = ModuleSourceCode::String(source.into());
              // CJS modules are always JavaScript, but gate on the module
              // type anyway to keep the code cache contract uniform across all
              // load paths: only JavaScript produces a V8 code cache.
              // See https://github.com/denoland/deno/issues/31766
              let code_cache_entry = if module_type == ModuleType::JavaScript {
                shared
                  .get_code_cache(&module_specifier, module_source.as_bytes())
              } else {
                None
              };
              Ok(deno_core::ModuleSource::new_with_redirect(
                module_type,
                module_source,
                &original_specifier,
                &module_specifier,
                code_cache_entry,
              ))
            }
            .boxed_local(),
          )
        } else {
          let module_source = module_source.into_for_v8();
          // Only JavaScript modules produce a V8 code cache. Requesting the
          // code cache for other module types (JSON, Wasm, etc.) would still
          // bump the `FirstRun` strategy's pending counter via `get_sync`
          // without a matching `set_sync`, preventing the cache from ever
          // being serialized. See https://github.com/denoland/deno/issues/31766
          let code_cache_entry = if module_type == ModuleType::JavaScript {
            self
              .shared
              .get_code_cache(module_specifier, module_source.as_bytes())
          } else {
            None
          };
          deno_core::ModuleLoadResponse::Sync(Ok(
            deno_core::ModuleSource::new_with_redirect(
              module_type,
              module_source,
              original_specifier,
              module_specifier,
              code_cache_entry,
            ),
          ))
        }
      }
      Ok(None) => {
        // Fall back to reading from disk (used by dev entrypoint in HMR mode).
        if original_specifier.scheme() == "file"
          && let Ok(path) = original_specifier.to_file_path()
          && let Ok(source) = std::fs::read_to_string(&path)
        {
          let media_type = MediaType::from_specifier(original_specifier);
          let (module_type, should_transpile) = match media_type {
            MediaType::JavaScript | MediaType::Mjs | MediaType::Cjs => {
              (ModuleType::JavaScript, false)
            }
            MediaType::TypeScript
            | MediaType::Mts
            | MediaType::Cts
            | MediaType::Jsx
            | MediaType::Tsx => (ModuleType::JavaScript, true),
            MediaType::Json => (ModuleType::Json, false),
            _ => (ModuleType::JavaScript, false),
          };
          let code = if should_transpile {
            match deno_ast::parse_module(deno_ast::ParseParams {
              specifier: original_specifier.clone(),
              text: source.into(),
              media_type,
              capture_tokens: false,
              scope_analysis: false,
              maybe_syntax: None,
            }) {
              Ok(parsed) => match parsed.transpile(
                &deno_ast::TranspileOptions::default(),
                &deno_ast::TranspileModuleOptions::default(),
                &deno_ast::EmitOptions::default(),
              ) {
                Ok(transpiled) => {
                  ModuleSourceCode::String(transpiled.into_source().text.into())
                }
                Err(e) => {
                  return deno_core::ModuleLoadResponse::Sync(Err(
                    JsErrorBox::type_error(format!("Transpile error: {e}")),
                  ));
                }
              },
              Err(e) => {
                return deno_core::ModuleLoadResponse::Sync(Err(
                  JsErrorBox::type_error(format!("Parse error: {e}")),
                ));
              }
            }
          } else {
            ModuleSourceCode::String(source.into())
          };
          return deno_core::ModuleLoadResponse::Sync(Ok(
            deno_core::ModuleSource::new(
              module_type,
              code,
              original_specifier,
              None,
            ),
          ));
        }
        deno_core::ModuleLoadResponse::Sync(Err(JsErrorBox::type_error(
          format!("Module not found: {}", original_specifier),
        )))
      }
      Err(err) => deno_core::ModuleLoadResponse::Sync(Err(
        JsErrorBox::type_error(format!("{:?}", err)),
      )),
    }
  }
}

impl ModuleLoader for EmbeddedModuleLoader {
  fn resolve(
    &self,
    raw_specifier: &str,
    referrer: &str,
    kind: ResolutionKind,
  ) -> Result<ModuleSpecifier, JsErrorBox> {
    self.resolve_inner(raw_specifier, referrer, kind)
  }

  fn resolve_with_scope(
    &self,
    scope: &mut deno_core::v8::PinScope,
    raw_specifier: &str,
    referrer: &str,
    kind: ResolutionKind,
    import_attributes: &std::collections::HashMap<String, String>,
  ) -> Result<ModuleSpecifier, JsErrorBox> {
    // CJS modules generated by Deno import `node:module` internally. Node does
    // not expose that implementation detail to resolve hooks, so only bypass
    // hooks for CJS referrers. User ESM imports of `node:module` still go
    // through hooks.
    if raw_specifier == "node:module"
      && let Ok(referrer) = Url::parse(referrer)
      && self.shared.cjs_tracker.get_referrer_kind(&referrer)
        == ResolutionMode::Require
    {
      return self.resolve_inner(raw_specifier, referrer.as_str(), kind);
    }
    if raw_specifier == "node:module"
      && let Ok(referrer) = Url::parse(referrer)
      && self.is_maybe_cjs(&referrer).unwrap_or(false)
    {
      return self.resolve_inner(raw_specifier, referrer.as_str(), kind);
    }
    let resolved = if let Some(url) = self.hook_registry.resolve(
      scope,
      raw_specifier,
      referrer,
      import_attributes,
    )? {
      ModuleSpecifier::parse(&url).map_err(JsErrorBox::from_err)
    } else {
      self.resolve_inner(raw_specifier, referrer, kind)
    };
    // Stash the full import attributes against the resolved URL so the load
    // hook (which V8 only hands the `type` attribute) can recover them.
    if let Ok(resolved) = &resolved {
      self
        .hook_registry
        .record_resolved_attributes(resolved.as_str(), import_attributes);
    }
    resolved
  }

  fn pump_event_loop_during_load(&self) -> bool {
    // Load hooks respond through the async bridge, so the event loop must be
    // pumped during the recursive load or the load deadlocks.
    self.hook_registry.load_active.get()
  }

  fn import_meta_resolve_with_scope(
    &self,
    scope: &mut deno_core::v8::PinScope,
    specifier: &str,
    referrer: &str,
  ) -> Result<ModuleSpecifier, JsErrorBox> {
    if let Some(url) = self.hook_registry.resolve(
      scope,
      specifier,
      referrer,
      &Default::default(),
    )? {
      return ModuleSpecifier::parse(&url).map_err(JsErrorBox::from_err);
    }
    self.import_meta_resolve(specifier, referrer)
  }

  fn get_host_defined_options<'s>(
    &self,
    scope: &mut deno_core::v8::PinScope<'s, '_>,
    name: &str,
  ) -> Option<deno_core::v8::Local<'s, deno_core::v8::Data>> {
    let name = Url::parse(name).ok()?;
    if self.shared.node_resolver.in_npm_package(&name) {
      Some(create_host_defined_options(scope))
    } else {
      None
    }
  }

  fn load(
    &self,
    original_specifier: &Url,
    maybe_referrer: Option<&ModuleLoadReferrer>,
    options: ModuleLoadOptions,
  ) -> deno_core::ModuleLoadResponse {
    if original_specifier.scheme() == "data" {
      let raw_data_url = match deno_media_type::data_url::RawDataUrl::parse(
        original_specifier,
      ) {
        Ok(raw) => raw,
        Err(err) => {
          return deno_core::ModuleLoadResponse::Sync(Err(
            JsErrorBox::type_error(format!("{:#}", err)),
          ));
        }
      };
      let media_type = raw_data_url.media_type();
      let data_url_text = match raw_data_url.decode() {
        Ok(text) => text,
        Err(err) => {
          return deno_core::ModuleLoadResponse::Sync(Err(
            JsErrorBox::type_error(format!("{:#}", err)),
          ));
        }
      };
      // Transpile when the data URL carries TypeScript/JSX, so compiled
      // programs can dynamically import TypeScript built at runtime.
      let code = match transpile_runtime_module(
        original_specifier,
        media_type,
        data_url_text,
      ) {
        Ok(code) => code,
        Err(err) => {
          return deno_core::ModuleLoadResponse::Sync(Err(err));
        }
      };
      return deno_core::ModuleLoadResponse::Sync(Ok(
        deno_core::ModuleSource::new(
          deno_core::ModuleType::JavaScript,
          ModuleSourceCode::String(code.into()),
          original_specifier,
          None,
        ),
      ));
    }

    if original_specifier.scheme() == "blob" {
      let specifier = original_specifier.clone();
      // Prefer the synchronously-captured root blob (if this is the worker's
      // main module) so a racing `URL.revokeObjectURL` can't make the load
      // fail; otherwise look the object URL up in the blob store.
      let maybe_blob = self
        .maybe_main_module_blob
        .as_ref()
        .filter(|(blob_specifier, _)| *blob_specifier == specifier)
        .map(|(_, blob)| blob.clone())
        .or_else(|| self.shared.blob_store.get_object_url(specifier.clone()));
      let Some(blob) = maybe_blob else {
        return deno_core::ModuleLoadResponse::Sync(Err(
          JsErrorBox::type_error(format!("Blob URL not found: {specifier}")),
        ));
      };
      let requested_module_type = options.requested_module_type.clone();
      return deno_core::ModuleLoadResponse::Async(
        async move {
          let bytes = blob.read_all().await;
          let (media_type, maybe_charset) =
            deno_media_type::resolve_media_type_and_charset_from_content_type(
              &specifier,
              Some(&blob.media_type),
            );
          let module_type = module_type_from_media_and_requested_type(
            media_type,
            &requested_module_type,
          );
          let source = match module_type {
            ModuleType::Bytes | ModuleType::Wasm => {
              ModuleSourceCode::Bytes(bytes.into_boxed_slice().into())
            }
            _ => {
              // Mirror `deno run`'s charset-aware decoding (see
              // `TextDecodedFile::decode` in cli/file_fetcher.rs) so blob
              // sources honor the content-type charset and have a leading BOM
              // stripped, instead of blindly assuming UTF-8.
              let charset = maybe_charset.unwrap_or_else(|| {
                deno_media_type::encoding::detect_charset(&specifier, &bytes)
              });
              let text =
                deno_media_type::encoding::decode_owned_source(charset, bytes)
                  .map_err(|err| {
                    JsErrorBox::type_error(format!(
                      "Failed decoding \"{specifier}\": {err}"
                    ))
                  })?;
              // Transpile when the blob carries TypeScript/JSX, so compiled
              // programs can dynamically import TypeScript built at runtime.
              let text =
                transpile_runtime_module(&specifier, media_type, text)?;
              ModuleSourceCode::String(text.into())
            }
          };
          Ok(deno_core::ModuleSource::new(
            module_type,
            source,
            &specifier,
            None,
          ))
        }
        .boxed_local(),
      );
    }

    // When load hooks are active, delegate to JS hooks first.
    // Only route through hooks for files that are NOT embedded in the binary
    // (i.e., external files that may need transformation like TS stripping).
    // Embedded files load directly from VFS without needing hooks.
    let is_embedded = if original_specifier.scheme() == "file" {
      deno_path_util::url_to_file_path(original_specifier)
        .map(|path| self.shared.vfs.file_entry(&path).is_ok())
        .unwrap_or(false)
    } else {
      // Remote modules in the binary are always embedded
      self
        .shared
        .modules
        .resolve_specifier(original_specifier)
        .ok()
        .flatten()
        .is_some()
    };
    if self.hook_registry.load_active.get()
      && !options.is_synchronous
      && !is_embedded
    {
      // The hook function itself is synchronous, but this load path has no V8
      // scope. The async bridge lets the JS event loop run the hook; blocking
      // here waiting for JS would deadlock the same runtime.
      let import_attributes = hook_load_import_attributes(
        &self.hook_registry,
        original_specifier.as_str(),
        &options.requested_module_type,
      );
      let media_type = MediaType::from_specifier(original_specifier);
      let receiver = self.hook_registry.push_load(
        original_specifier.to_string(),
        module_format_from_requested_type(
          &options.requested_module_type,
          media_type,
          self
            .shared
            .cjs_tracker
            .is_maybe_cjs(original_specifier, media_type)
            .unwrap_or(false),
        ),
        import_attributes,
      );
      let this = self.clone();
      let specifier = original_specifier.clone();
      let maybe_referrer = maybe_referrer.cloned();
      let is_dynamic_import = options.is_dynamic_import;
      let is_synchronous = options.is_synchronous;
      let requested_module_type = options.requested_module_type.clone();
      return deno_core::ModuleLoadResponse::Async(
        async move {
          let hook_result = match receiver.await {
            Ok(r) => r,
            Err(_) => {
              return Err(JsErrorBox::generic("module load hook cancelled"));
            }
          };
          match hook_result {
            Ok((Some(source), format, _effective_url)) => {
              // Hook provided transformed source. Honor a hook-supplied
              // `format` (Node's hook contract) first, then fall back to
              // the importer's `with { type: "..." }` attribute, so e.g.
              // a passthrough hook on a JSON import still parses as JSON.
              if format.as_deref() == Some("commonjs") {
                return Ok(deno_core::ModuleSource::new(
                  deno_core::ModuleType::JavaScript,
                  ModuleSourceCode::String(
                    hooked_commonjs_module_source(&specifier, &source).into(),
                  ),
                  &specifier,
                  None,
                ));
              }
              let module_type = pick_hook_module_type(
                format.as_deref(),
                &requested_module_type,
              );
              Ok(deno_core::ModuleSource::new(
                module_type,
                ModuleSourceCode::String(source.into()),
                &specifier,
                None,
              ))
            }
            Ok((None, _, effective_url)) => {
              // Fallthrough: hooks didn't intercept; route through the same
              // default loader that an un-hooked load would use, so npm
              // packages and embedded modules resolve correctly. If the
              // user's load hook chain delegated via `nextLoad(newUrl)`,
              // fetch source from that URL while keeping the module's
              // identity at the original specifier (matches Node).
              let fetch_specifier = effective_url
                .as_deref()
                .and_then(|u| deno_core::ModuleSpecifier::parse(u).ok())
                .filter(|u| u != &specifier);
              let load_url = fetch_specifier.as_ref().unwrap_or(&specifier);
              let response = this.load_default(
                load_url,
                maybe_referrer.as_ref(),
                ModuleLoadOptions {
                  is_dynamic_import,
                  is_synchronous,
                  requested_module_type,
                },
              );
              let source = match response {
                deno_core::ModuleLoadResponse::Sync(r) => r?,
                deno_core::ModuleLoadResponse::Async(fut) => fut.await?,
              };
              if fetch_specifier.is_some() {
                Ok(deno_core::ModuleSource::new(
                  source.module_type,
                  source.code,
                  &specifier,
                  source.code_cache,
                ))
              } else {
                Ok(source)
              }
            }
            Err(err) => Err(JsErrorBox::from_err(err)),
          }
        }
        .boxed_local(),
      );
    }

    self.load_default(original_specifier, maybe_referrer, options)
  }

  fn get_code_cache(
    &self,
    specifier: &ModuleSpecifier,
    source: &str,
  ) -> Option<SourceCodeCacheInfo> {
    let code_cache = self.shared.code_cache.as_ref()?;
    if !code_cache.enabled() {
      return None;
    }
    // Residual ext-scripts (the node polyfill closure, etc.) don't go through
    // `load()`, so they can't ride their cache on a `ModuleSource`. Read the
    // shared on-disk cache directly here. The deno version is already part of
    // the root cache key.
    //
    // Hash the source *bytes*, not the `&str`: that's what
    // `SharedModuleLoaderState::get_code_cache` hashes for the same specifier,
    // and `&[u8]`/`&str` do not hash alike. Keep the two in sync or a module
    // reached through both paths silently misses the cache on every run.
    let hash = FastInsecureHasher::new_without_deno_version()
      .write_hashable(source.as_bytes())
      .finish();
    let data = code_cache.get_sync(
      specifier,
      deno_runtime::code_cache::CodeCacheType::EsModule,
      hash,
    );
    Some(SourceCodeCacheInfo {
      hash,
      data: data.map(Cow::Owned),
    })
  }

  fn code_cache_ready(
    &self,
    specifier: Url,
    source_hash: u64,
    code_cache_data: &[u8],
  ) -> LocalBoxFuture<'static, ()> {
    if let Some(code_cache) = &self.shared.code_cache {
      code_cache.set_sync(
        specifier,
        deno_runtime::code_cache::CodeCacheType::EsModule,
        source_hash,
        code_cache_data,
      );
    }
    std::future::ready(()).boxed_local()
  }

  fn get_source_map(&self, file_name: &str) -> Option<Cow<'_, [u8]>> {
    let url = Url::parse(file_name).ok()?;
    let data = self.shared.modules.read(&url).ok()??;
    data.source_map
  }

  fn load_external_source_map(
    &self,
    source_map_url: &str,
  ) -> Option<Cow<'_, [u8]>> {
    let url = Url::parse(source_map_url).ok()?;
    let data = self.shared.modules.read(&url).ok()??;
    Some(Cow::Owned(data.data.to_vec()))
  }

  fn source_map_source_exists(&self, source_url: &str) -> Option<bool> {
    use sys_traits::FsMetadata;
    let specifier = Url::parse(source_url).ok()?;
    // only bother checking this for npm packages that might depend on this
    if self.shared.node_resolver.in_npm_package(&specifier)
      && let Ok(path) = deno_path_util::url_to_file_path(&specifier)
    {
      return self.sys.fs_is_file(path).ok();
    }

    Some(true)
  }

  fn get_source_mapped_source_line(
    &self,
    file_name: &str,
    line_number: usize,
  ) -> Option<String> {
    let specifier = Url::parse(file_name).ok()?;
    let data = self.shared.modules.read(&specifier).ok()??;

    let source = String::from_utf8_lossy(&data.data);
    // Do NOT use .lines(): it skips the terminating empty line.
    // (due to internally using_terminator() instead of .split())
    let lines: Vec<&str> = source.split('\n').collect();
    if line_number >= lines.len() {
      Some(format!(
        "{} Couldn't format source line: Line {} is out of bounds (source may have changed at runtime)",
        crate::colors::yellow("Warning"),
        line_number + 1,
      ))
    } else {
      Some(lines[line_number].to_string())
    }
  }
}

impl NodeRequireLoader for EmbeddedModuleLoader {
  fn ensure_read_permission<'a>(
    &self,
    permissions: &mut PermissionsContainer,
    path: Cow<'a, Path>,
  ) -> Result<Cow<'a, Path>, JsErrorBox> {
    // A file embedded in the binary is part of the program: no check. A
    // path under the root that the binary doesn't hold (a self-extracting
    // binary's root is a real directory, so a link made there leads
    // anywhere) is read from the host file system and checked like any
    // other read (DENEXT.md item 438).
    if self.shared.modules.path_in_root(&path)
      && self.shared.vfs.file_entry(&path).is_ok()
    {
      return Ok(path);
    }

    self
      .shared
      .npm_registry_permission_checker
      .ensure_read_permission(permissions, path)
      .map_err(JsErrorBox::from_err)
  }

  fn load_text_file_lossy(
    &self,
    path: &std::path::Path,
  ) -> Result<FastString, JsErrorBox> {
    match self.shared.vfs.file_entry(path) {
      Ok(file_entry) => {
        let file_bytes = self
          .shared
          .vfs
          .read_file_offset_with_len(
            file_entry.transpiled_offset.unwrap_or(file_entry.offset),
          )
          .map_err(JsErrorBox::from_err)?;
        Ok(match from_utf8_lossy_cow(file_bytes) {
          Cow::Borrowed(s) => FastString::from_static(s),
          Cow::Owned(s) => s.into(),
        })
      }
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
        // Fall back to the host filesystem. Mirrors the fallback
        // `StandaloneModules::read` does for the ESM loader path.
        // Without it, a CJS `require()` that resolves to a file
        // outside the embedded VFS (HMR / dev mode, or a dynamic
        // import that landed on a host-FS path) would fail with
        // "path not found" even though the file exists on disk and
        // the permission layer already allowed reading it.
        use sys_traits::FsRead;
        #[allow(
          clippy::disallowed_types,
          reason = "use real file system because not in vfs"
        )]
        let bytes = sys_traits::impls::RealSys
          .fs_read(path)
          .map_err(JsErrorBox::from_err)?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        // Mirror the ESM loader path: TypeScript/JSX read from disk at
        // runtime hasn't been transpiled at compile time, so transpile
        // here. Non-TS media types are returned verbatim.
        let specifier = deno_path_util::url_from_file_path(path)
          .map_err(JsErrorBox::from_err)?;
        let media_type = MediaType::from_specifier(&specifier);
        let text = transpile_runtime_module(&specifier, media_type, text)?;
        Ok(text.into())
      }
      Err(err) => Err(JsErrorBox::from_err(err)),
    }
  }

  fn is_maybe_cjs(
    &self,
    specifier: &Url,
  ) -> Result<bool, PackageJsonLoadError> {
    let media_type = MediaType::from_specifier(specifier);
    self.shared.cjs_tracker.is_maybe_cjs(specifier, media_type)
  }

  fn is_maybe_cjs_from_require(
    &self,
    specifier: &Url,
  ) -> Result<bool, PackageJsonLoadError> {
    let media_type = MediaType::from_specifier(specifier);
    self
      .shared
      .cjs_tracker
      .is_maybe_cjs_from_require(specifier, media_type)
  }
}

struct StandaloneModuleLoaderFactory {
  shared: Arc<SharedModuleLoaderState>,
  sys: DenoRtSys,
}

impl StandaloneModuleLoaderFactory {
  pub fn create_result(
    &self,
    permissions: PermissionsContainer,
    is_worker: bool,
    maybe_main_module_blob: Option<(ModuleSpecifier, Arc<Blob>)>,
  ) -> CreateModuleLoaderResult {
    let hook_registry = LoaderHookRegistry::default();
    let loader = Rc::new(EmbeddedModuleLoader {
      shared: self.shared.clone(),
      hook_registry: hook_registry.clone(),
      permissions,
      is_worker,
      sys: self.sys.clone(),
      maybe_main_module_blob,
    });
    {
      let loader = loader.clone();
      hook_registry.set_default_resolve(Rc::new(
        move |specifier: &str, referrer: &str| {
          loader
            .resolve_inner(specifier, referrer, ResolutionKind::Import)
            .map(|s| s.to_string())
            .map_err(|e| JsErrorBox::generic(e.to_string()))
        },
      ));
    }
    CreateModuleLoaderResult {
      module_loader: loader.clone(),
      node_require_loader: loader,
      hook_registry: Some(hook_registry),
      op_state_init: None,
    }
  }
}

impl ModuleLoaderFactory for StandaloneModuleLoaderFactory {
  fn create_for_main(
    &self,
    root_permissions: PermissionsContainer,
  ) -> CreateModuleLoaderResult {
    self.create_result(root_permissions, false, None)
  }

  fn create_for_worker(
    &self,
    _parent_permissions: PermissionsContainer,
    permissions: PermissionsContainer,
    maybe_main_module_blob: Option<(ModuleSpecifier, Arc<Blob>)>,
  ) -> CreateModuleLoaderResult {
    self.create_result(permissions, true, maybe_main_module_blob)
  }
}

struct StandaloneRootCertStoreProvider {
  sys: DenoRtSys,
  ca_stores: Option<Vec<String>>,
  ca_data: Option<CaData>,
  cell: OnceLock<Result<RootCertStore, RootCertStoreLoadError>>,
}

impl RootCertStoreProvider for StandaloneRootCertStoreProvider {
  fn get_or_try_init(&self) -> Result<&RootCertStore, JsErrorBox> {
    self
      .cell
      // get_or_try_init was not stable yet when this was written
      .get_or_init(|| {
        get_root_cert_store(
          &self.sys,
          None,
          self.ca_stores.clone(),
          self.ca_data.clone(),
        )
      })
      .as_ref()
      .map_err(|err| JsErrorBox::from_err(err.clone()))
  }
}

/// Callback to initialize additional `OpState` during worker creation.
pub type OpStateInitFn = Box<dyn FnOnce(&mut deno_core::OpState) + Send>;

/// Error raised while a compiled desktop app's main module is still loading or
/// first evaluating (e.g. a failed import, a link error, or a top-level
/// throw/await rejection during evaluation).
///
/// Such failures happen before the app's own `error` / `unhandledrejection`
/// listeners can observe them (the event loop hasn't started yet), so the
/// desktop shell can't rely on the app to report them. It carries a
/// pre-formatted, user-facing message so the shell can surface it in a native
/// dialog: a GUI-launched app (Finder/Dock) has no visible stderr, so an
/// unsurfaced startup error otherwise presents as a window that blinks open and
/// immediately closes (deno#35544).
///
/// The original error is retained as the [`std::error::Error::source`] so the
/// `{:?}` debug logs in the desktop shell still print the full cause chain.
#[derive(Debug)]
pub struct DesktopStartupError {
  /// Pre-formatted, user-facing error message.
  pub message: String,
  /// The original error, kept so the cause chain survives in debug logs.
  source: AnyError,
}

impl std::fmt::Display for DesktopStartupError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.message)
  }
}

impl std::error::Error for DesktopStartupError {
  fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
    Some(self.source.as_ref())
  }
}

/// Wrap a desktop main-module load/evaluation failure as a
/// [`DesktopStartupError`], formatting JS errors the same way the runtime would
/// print them to stderr while retaining the original error as the source.
fn desktop_startup_error<E: Into<AnyError>>(err: E) -> AnyError {
  let err: AnyError = err.into();
  let message = match deno_lib::util::result::js_error_downcast_ref(&err) {
    Some(js_error) => deno_runtime::fmt_errors::format_js_error(js_error, None),
    None => format!("{err:?}"),
  };
  AnyError::new(DesktopStartupError {
    message,
    source: err,
  })
}

/// Options to override default standalone runtime behavior.
/// Used by the desktop runtime to enable auto_serve and set the port.
#[derive(Default)]
pub struct RunOptions {
  pub auto_serve: bool,
  pub serve_port: Option<u16>,
  pub serve_host: Option<String>,
  /// Enable HMR file watching from this directory.
  pub hmr_watch_dir: Option<PathBuf>,
  /// Callback invoked after each successful HMR replacement.
  #[cfg(feature = "desktop")]
  pub hmr_on_reload: Option<crate::hmr::HmrReloadCallback>,
  /// Callback to initialize additional OpState (e.g. desktop APIs).
  /// Called during worker creation to inject state without adding extensions.
  pub op_state_init: Option<OpStateInitFn>,
  /// Override the main module to execute instead of the embedded entrypoint.
  /// Used by desktop runtime for forked worker processes (child_process.fork)
  /// where the child should run a specific script, not the embedded entrypoint.
  pub override_main_module: Option<deno_core::url::Url>,
  /// Version and rollback state for desktop auto-update JS initialization.
  pub auto_update_version: Option<String>,
  pub auto_update_rolled_back: bool,
  /// Whether the app has a `desktop.release.publicKey` baked in. Without one
  /// `Deno.autoUpdate` can't verify any patch, so it doesn't check at all.
  pub auto_update_has_key: bool,
  /// Error reporting URL from deno.json `desktop.errorReporting.url`.
  pub error_reporting_url: Option<String>,
  /// Auto-update release base URL from deno.json `desktop.release.baseUrl`.
  /// Used as the default `url` for `Deno.autoUpdate` when none is passed.
  pub release_base_url: Option<String>,
  /// Stop on the first line of user code. Mirrors `--inspect-brk`.
  pub inspect_brk: bool,
  /// Wait for a DevTools session to attach before running user code.
  /// Mirrors `--inspect-wait`.
  pub inspect_wait: bool,
  /// Enables inspector-related setup in the worker (registers the runtime
  /// with the global inspector server). Mirrors `--inspect`/`-brk`/`-wait`.
  pub is_inspecting: bool,
}

/// Read NODE_CHANNEL_FD from the environment to initialize IPC for
/// forked child processes (e.g. child_process.fork()).
pub async fn run(
  fs: Arc<dyn FileSystem>,
  sys: DenoRtSys,
  data: StandaloneData,
) -> Result<i32, AnyError> {
  run_with_options(fs, sys, data, RunOptions::default()).await
}

pub async fn run_with_options(
  fs: Arc<dyn FileSystem>,
  sys: DenoRtSys,
  data: StandaloneData,
  options: RunOptions,
) -> Result<i32, AnyError> {
  let hmr_watch_dir = options.hmr_watch_dir;
  #[cfg(feature = "desktop")]
  let hmr_on_reload = options.hmr_on_reload;
  let op_state_init = options.op_state_init;
  let override_main_module = options.override_main_module;
  let StandaloneData {
    metadata,
    modules,
    npm_snapshot,
    root_path,
    vfs,
  } = data;

  let root_cert_store_provider = Arc::new(StandaloneRootCertStoreProvider {
    sys: sys.clone(),
    ca_stores: metadata.ca_stores,
    ca_data: metadata.ca_data.map(CaData::Bytes),
    cell: Default::default(),
  });
  // use a dummy npm registry url
  let npm_registry_url = Url::parse("https://localhost/").unwrap();
  let root_dir_url = Arc::new(Url::from_directory_path(&root_path).unwrap());
  let workspace_root_path =
    hmr_watch_dir.clone().unwrap_or_else(|| root_path.clone());
  let workspace_root_dir_url =
    Arc::new(Url::from_directory_path(&workspace_root_path).unwrap());
  let entrypoint = root_dir_url.join(&metadata.entrypoint_key).unwrap();
  // When this process was spawned by node:child_process.fork() from a compiled
  // binary, the parent asks us to run a specific embedded module instead of the
  // baked-in entrypoint (see ext/node/polyfills/child_process.ts). Otherwise a
  // fork() would just re-run the parent's entrypoint (issue #26304).
  let child_entrypoint = std::env::var(INTERNAL_CHILD_ENTRYPOINT_ENV_VAR)
    .ok()
    .filter(|module_path| !module_path.is_empty());
  if child_entrypoint.is_some() {
    // Always strip the internal var so it does not leak into any grandchild
    // processes that inherit this environment, even if we end up ignoring it.
    // SAFETY: single-threaded during startup, before the runtime is created.
    unsafe { std::env::remove_var(INTERNAL_CHILD_ENTRYPOINT_ENV_VAR) };
  }
  let main_module = if let Some(url) = override_main_module {
    url
  } else {
    match child_entrypoint {
      // Only honor the override for a genuine fork() child, which always wires
      // up an IPC channel (NODE_CHANNEL_FD). This is defense in depth against an
      // accidental collision with a stray DENO_INTERNAL_CHILD_ENTRYPOINT, not a
      // security boundary: an attacker who can set one env var can set both, and
      // resolve_child_entrypoint's cwd-relative fallback will then run an
      // on-disk module with the binary's baked-in permissions. That on-disk
      // fallback is intentional (it matches fork() semantics outside a compiled
      // binary), so a hostile environment is out of scope here. NODE_CHANNEL_FD
      // is still present because node_ipc_init() consumes it later.
      Some(module_path) if std::env::var("NODE_CHANNEL_FD").is_ok() => {
        resolve_child_entrypoint(&module_path, &entrypoint, &vfs, &sys)
      }
      _ => entrypoint,
    }
  };
  let npm_global_cache_dir = root_path.join(".deno_compile_node_modules");
  let pkg_json_resolver = Arc::new(PackageJsonResolver::new(
    sys.clone(),
    Some(Arc::new(PackageJsonThreadLocalCache)),
  ));
  let npm_registry_permission_checker = {
    let mode = match &metadata.node_modules {
      Some(NodeModules::Managed {
        node_modules_dir: Some(path),
      }) => NpmRegistryReadPermissionCheckerMode::Local(PathBuf::from(path)),
      Some(NodeModules::Byonm { .. }) => {
        NpmRegistryReadPermissionCheckerMode::Byonm
      }
      Some(NodeModules::Managed {
        node_modules_dir: None,
      })
      | None => NpmRegistryReadPermissionCheckerMode::Global(
        npm_global_cache_dir.clone(),
      ),
    };
    NpmRegistryReadPermissionChecker::new(sys.clone(), mode)
  };
  let node_resolution_sys = NodeResolutionSys::new(sys.clone(), None);
  let (in_npm_pkg_checker, npm_resolver) = match metadata.node_modules {
    Some(NodeModules::Managed { node_modules_dir }) => {
      // create an npmrc that uses the fake npm_registry_url to resolve packages
      let npmrc = Arc::new(ResolvedNpmRc {
        default_config: deno_npmrc::RegistryConfigWithUrl {
          registry_url: npm_registry_url.clone(),
          config: Default::default(),
        },
        scopes: Default::default(),
        registry_configs: Default::default(),
        replace_registry_host: Default::default(),
        min_release_age_days: None,
        trust_policy: Default::default(),
        trust_policy_ignore_after_minutes: None,
        trust_policy_exclude: Vec::new(),
        node_linker: None,
        ignore_scripts: false,
        supply_chain: Default::default(),
      });
      let npm_cache_dir = Arc::new(NpmCacheDir::new(
        &sys,
        npm_global_cache_dir,
        npmrc.get_all_known_registries_urls(),
      ));
      let snapshot = npm_snapshot.unwrap();
      let maybe_node_modules_path = node_modules_dir
        .map(|node_modules_dir| workspace_root_path.join(node_modules_dir));
      let in_npm_pkg_checker =
        DenoInNpmPackageChecker::new(CreateInNpmPkgCheckerOptions::Managed(
          ManagedInNpmPkgCheckerCreateOptions {
            root_cache_dir_url: npm_cache_dir.root_dir_url(),
            maybe_node_modules_path: maybe_node_modules_path.as_deref(),
          },
        ));
      let npm_resolution =
        Arc::new(NpmResolutionCell::new(NpmResolutionSnapshot::new(snapshot)));
      let npm_resolver = NpmResolver::<DenoRtSys>::new::<DenoRtSys>(
        NpmResolverCreateOptions::Managed(ManagedNpmResolverCreateOptions {
          npm_resolution,
          npm_cache_dir,
          sys: node_resolution_sys.clone(),
          maybe_node_modules_path,
          npm_system_info: Default::default(),
          npmrc,
          linker_mode: deno_config::deno_json::NodeModulesLinkerMode::default(),
        }),
      );
      (in_npm_pkg_checker, npm_resolver)
    }
    Some(NodeModules::Byonm {
      root_node_modules_dir,
    }) => {
      let root_node_modules_dir =
        root_node_modules_dir.map(|p| workspace_root_path.join(p));
      let in_npm_pkg_checker =
        DenoInNpmPackageChecker::new(CreateInNpmPkgCheckerOptions::Byonm);
      let npm_resolver = NpmResolver::<DenoRtSys>::new::<DenoRtSys>(
        NpmResolverCreateOptions::Byonm(ByonmNpmResolverCreateOptions {
          sys: node_resolution_sys.clone(),
          pkg_json_resolver: pkg_json_resolver.clone(),
          root_node_modules_dir,
          search_stop_dir: Some(workspace_root_path.clone()),
        }),
      );
      (in_npm_pkg_checker, npm_resolver)
    }
    None => {
      // Packages from different registries are already inlined in the binary,
      // so no need to create actual `.npmrc` configuration.
      let npmrc = create_default_npmrc();
      let npm_cache_dir = Arc::new(NpmCacheDir::new(
        &sys,
        npm_global_cache_dir,
        npmrc.get_all_known_registries_urls(),
      ));
      let in_npm_pkg_checker =
        DenoInNpmPackageChecker::new(CreateInNpmPkgCheckerOptions::Managed(
          ManagedInNpmPkgCheckerCreateOptions {
            root_cache_dir_url: npm_cache_dir.root_dir_url(),
            maybe_node_modules_path: None,
          },
        ));
      let npm_resolution = Arc::new(NpmResolutionCell::default());
      let npm_resolver = NpmResolver::<DenoRtSys>::new::<DenoRtSys>(
        NpmResolverCreateOptions::Managed(ManagedNpmResolverCreateOptions {
          npm_resolution,
          sys: node_resolution_sys.clone(),
          npm_cache_dir,
          maybe_node_modules_path: None,
          npm_system_info: Default::default(),
          npmrc: create_default_npmrc(),
          linker_mode: deno_config::deno_json::NodeModulesLinkerMode::default(),
        }),
      );
      (in_npm_pkg_checker, npm_resolver)
    }
  };

  let has_node_modules_dir = npm_resolver.root_node_modules_path().is_some();
  let node_resolver = Arc::new(NodeResolver::new(
    in_npm_pkg_checker.clone(),
    DenoIsBuiltInNodeModuleChecker,
    npm_resolver.clone(),
    pkg_json_resolver.clone(),
    node_resolution_sys,
    node_resolver::NodeResolverOptions::default(),
  ));
  let require_modules = metadata
    .require_modules
    .iter()
    .map(|key| root_dir_url.join(key).unwrap())
    .collect::<Vec<_>>();
  let cjs_tracker = Arc::new(CjsTracker::new(
    in_npm_pkg_checker.clone(),
    pkg_json_resolver.clone(),
    if metadata.unstable_config.detect_cjs {
      IsCjsResolutionMode::ImplicitTypeCommonJs
    } else if metadata.workspace_resolver.package_jsons.is_empty() {
      IsCjsResolutionMode::Disabled
    } else {
      IsCjsResolutionMode::ExplicitTypeCommonJs
    },
    require_modules.clone(),
  ));
  let npm_req_resolver = Arc::new(NpmReqResolver::new(NpmReqResolverOptions {
    sys: sys.clone(),
    in_npm_pkg_checker: in_npm_pkg_checker.clone(),
    node_resolver: node_resolver.clone(),
    npm_resolver: npm_resolver.clone(),
  }));
  let cjs_esm_code_analyzer =
    CjsCodeAnalyzer::new(cjs_tracker.clone(), modules.clone(), sys.clone());
  let cjs_module_export_analyzer = Arc::new(CjsModuleExportAnalyzer::new(
    cjs_esm_code_analyzer,
    in_npm_pkg_checker.clone(),
    node_resolver.clone(),
    npm_resolver.clone(),
    pkg_json_resolver.clone(),
    sys.clone(),
  ));
  let node_code_translator = Arc::new(NodeCodeTranslator::new(
    cjs_module_export_analyzer,
    node_resolver::analyze::NodeCodeTranslatorMode::ModuleLoader,
  ));
  let workspace_resolver = {
    let import_map = match metadata.workspace_resolver.import_map {
      Some(import_map) => Some(
        import_map::parse_from_json_with_options(
          workspace_root_dir_url.join(&import_map.specifier).unwrap(),
          &import_map.json,
          import_map::ImportMapOptions {
            address_hook: None,
            expand_imports: true,
          },
        )?
        .import_map,
      ),
      None => None,
    };
    let pkg_jsons = metadata
      .workspace_resolver
      .package_jsons
      .into_iter()
      .map(|(relative_path, json)| {
        let path = workspace_root_dir_url
          .join(&relative_path)
          .unwrap()
          .to_file_path()
          .unwrap();
        let pkg_json =
          deno_package_json::PackageJson::load_from_value(path, json)?;
        Ok(Arc::new(pkg_json))
      })
      .collect::<Result<Vec<_>, AnyError>>()?;
    WorkspaceResolver::new_raw(
      workspace_root_dir_url.clone(),
      import_map,
      metadata
        .workspace_resolver
        .jsr_pkgs
        .iter()
        .map(|pkg| ResolverWorkspaceJsrPackage {
          is_link: false, // only used for enhancing the diagnostic, which isn't shown in deno compile
          base: root_dir_url.join(&pkg.relative_base).unwrap(),
          name: pkg.name.clone(),
          version: pkg.version.clone(),
          exports: pkg.exports.clone(),
        })
        .collect(),
      pkg_jsons,
      metadata.workspace_resolver.pkg_json_resolution,
      if metadata.unstable_config.sloppy_imports {
        SloppyImportsOptions::Enabled
      } else {
        SloppyImportsOptions::Unspecified
      },
      Default::default(),
      sys.clone(),
      metadata.workspace_resolver.catalogs,
    )
  };
  // denext (DENEXT.md item 473): a program confined by its kernel sandbox
  // keeps its code cache in its own cache folder (the only place it may
  // write for itself), or has none where that folder couldn't be made
  let code_cache_path = if crate::kernel::enforcing() {
    crate::kernel::cache_dir().map(|dir| dir.join("code.cache"))
  } else {
    Some(root_path.with_file_name(format!(
      "{}.cache",
      root_path.file_name().unwrap().to_string_lossy()
    )))
  };
  let code_cache = match (metadata.code_cache_key, code_cache_path) {
    (Some(code_cache_key), Some(path)) => {
      Some(Arc::new(DenoCompileCodeCache::new(path, code_cache_key)))
    }
    _ => {
      log::debug!("Code cache disabled.");
      None
    }
  };
  let blob_store = Arc::new(BlobStore::default());
  let module_loader_factory = StandaloneModuleLoaderFactory {
    shared: Arc::new(SharedModuleLoaderState {
      blob_store: blob_store.clone(),
      cjs_tracker: cjs_tracker.clone(),
      code_cache: code_cache.clone(),
      modules,
      node_code_translator: node_code_translator.clone(),
      node_resolver: node_resolver.clone(),
      npm_module_loader: Arc::new(NpmModuleLoader::new(
        cjs_tracker.clone(),
        in_npm_pkg_checker.clone(),
        node_code_translator,
        sys.clone(),
      )),
      npm_registry_permission_checker,
      npm_req_resolver,
      vfs: vfs.clone(),
      workspace_resolver,
    }),
    sys: sys.clone(),
  };

  // Desktop runtimes get a baseline set of permissions: the desktop init JS
  // and the app read `DENO_DESKTOP_*` env vars to discover the inspector
  // mux, HMR watch dir, page origin, etc. (without them the first
  // `Deno.env.get(...)` throws NotCapable before the event-loop IIFE
  // registers: a blank window where nothing works), and loopback net on any
  // port for the app's own loopback servers and clients (see
  // `DESKTOP_LOOPBACK_HOSTS` for why it is not port-scoped). Granting them up
  // front avoids forcing every `deno desktop` user to remember `-A`.
  let has_desktop = op_state_init.is_some();
  // denext (DENEXT.md items 422 and 473): the baked kernel-sandbox mode. A
  // mode that fails closed runs only when the sandbox was applied at startup
  // (`kernel::startup`, in `main`); a path that got here without it refuses
  let kernel_resolution = deno_lib::kernel_sandbox::check_compiled(
    metadata.kernel_sandbox,
    metadata.desktop_dev,
    &metadata.permissions,
  )?;
  let permissions = {
    let mut permissions = metadata.permissions;
    if kernel_resolution.mode.fails_closed()
      && !kernel_resolution.deny_ceiling()
    {
      // the set is fixed: a prompt could only grant what the kernel refuses.
      // Where one could have been shown (a terminal, prompting on), each is
      // refused and the first refusal says once why, naming the switch
      // (review D4); elsewhere prompting is simply off
      if permissions.prompt
        && deno_runtime::deno_permissions::prompter::can_prompt(true)
      {
        deno_runtime::deno_permissions::prompter::set_prompter(Box::new(
          deno_runtime::deno_permissions::prompter::KernelSandboxPrompter,
        ));
      } else {
        permissions.prompt = false;
      }
    }
    // grant read access to the vfs
    grant_vfs_read_access(&mut permissions, &root_path);

    if has_desktop {
      apply_desktop_permission_defaults(&mut permissions);
      // denext (DENEXT.md items 190, 191): a grant baked as
      // `$DENO_DESKTOP_CACHE/...` or `$DENO_DESKTOP_DATA/...` names a file in
      // this app's cache or data folder, known only now (the user's home, the
      // app's identifier).
      let dirs = DesktopTokenDirs::for_app(metadata.app_identifier.as_deref());
      // denext (DENEXT.md item 232): a run grant that records its program's
      // SHA-256 runs only those bytes, from the copy embedded in this binary.
      let embedded = take_desktop_embedded_programs(&mut permissions, &dirs);
      expand_desktop_path_tokens(&mut permissions, &dirs);
      // denext (DENEXT.md item 619): `unix:$DENO_DESKTOP_IPC` names this
      // app's local IPC namespace (its sockets' folder, or its pipe prefix)
      if let Some(namespace) = apply_desktop_ipc_token(&mut permissions, &dirs)
        && let Err(registered) =
          desktop_ipc::register_desktop_ipc_namespace(namespace.clone())
      {
        return Err(AnyError::msg(format!(
          "the desktop IPC namespace {namespace:?} differs from the one already registered in this process ({registered:?})"
        )));
      }
      register_desktop_embedded_programs(
        embedded,
        &vfs,
        &entrypoint_dir(&root_path, &metadata.entrypoint_key),
      );
    }

    // denext (DENEXT.md item 450): started inside a kernel sandbox, the
    // baked grant is intersected with the grants the sandbox holds it to
    // (so its checks answer NotCapable where the kernel would refuse), or
    // refused entirely when they couldn't be read; its own files stay
    // readable
    let inherited = deno_lib::kernel_inherit::inherited_layers();
    if !inherited.is_empty() {
      #[allow(clippy::disallowed_methods, reason = "the process's real cwd")]
      let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
      deno_lib::kernel_inherit::clamp(&mut permissions, inherited, &cwd);
      grant_vfs_read_access(&mut permissions, &root_path);
    }

    let desc_parser =
      Arc::new(RuntimePermissionDescriptorParser::new(sys.clone()));
    let permissions =
      Permissions::from_options(desc_parser.as_ref(), &permissions)?;
    PermissionsContainer::new(desc_parser, permissions)
  };
  // denext (DENEXT.md item 439): a package.json a read deny covers is
  // missing to module resolution
  pkg_json_resolver.set_read_filter(Arc::new(DenyReadPackageJsonFilter::new(
    sys.clone(),
    permissions.clone(),
  )));
  // denext (DENEXT.md item 102): a compiled app's `request.signal` is free of
  // the legacy abort on a sent response, as `deno run`'s, unless it was
  // compiled with `--unstable-legacy-abort` (or `"unstable": ["legacy-abort"]`
  // in the config), or runs with `DENO_LEGACY_ABORT=1`.
  // `--unstable-no-legacy-abort` is a no-op.
  let no_legacy_abort = !(metadata
    .unstable_config
    .features
    .iter()
    .any(|f| f == "legacy-abort")
    || deno_lib::args::legacy_abort_from_env(&sys));
  // denext (DENEXT.md items 104, 278): `--unstable-idle-trim` at compile
  // time, or `DENO_UNSTABLE_IDLE_TRIM=1` when the binary runs;
  // `DENO_UNSTABLE_IDLE_TRIM=0` turns a baked one off.
  let idle_trim = idle_trim_enabled(
    metadata
      .unstable_config
      .features
      .iter()
      .any(|f| f == "idle-trim"),
    sys
      .env_var_os(deno_runtime::UNSTABLE_ENV_VAR_NAMES.idle_trim)
      .as_deref(),
  );
  let feature_checker = Arc::new({
    let mut checker = FeatureChecker::default();
    checker.set_exit_cb(Box::new(crate::unstable_exit_cb));
    for feature in metadata.unstable_config.features {
      // `metadata` is valid for the whole lifetime of the program, so we
      // can leak the string here.
      checker.enable_feature(feature.leak());
    }
    // Mirror cli/factory.rs: force-enable the unstable KV feature when
    // DENO_KV_REQUIRES_DISTRIBUTED_DATABASE=error so Deno.openKv() is exposed
    // and surfaces a clear "no database attached" error.
    if std::env::var("DENO_KV_REQUIRES_DISTRIBUTED_DATABASE").as_deref()
      == Ok("error")
      && !checker.check("kv")
    {
      checker.enable_feature("kv");
    }
    checker
  });
  // Resolve a persistent, per-app data directory so origin-bound storage such
  // as the default `Deno.openKv()`, `localStorage` and `caches` persists to
  // disk instead of silently falling back to an in-memory database. A compiled
  // binary is a standalone app, so we store under the platform's app data
  // directory (`%LOCALAPPDATA%`, `~/Library/Application Support`,
  // `$XDG_DATA_HOME`) keyed by the app name, rather than polluting `DENO_DIR`.
  //
  // The app name is baked in at compile time (`--app-name`, otherwise the
  // output file name), so it is stable across runs and even if the binary is
  // later renamed. Recompiling with a different `--output`/`--app-name` starts
  // a fresh store. If we can't resolve a data directory we leave both pieces
  // unset and keep the in-memory fallback.
  //
  // `metadata.app_name` is always set by binaries this version produces; the
  // fallback to the executable file stem only matters for binaries compiled
  // before the field existed.
  let app_name = metadata.app_name.unwrap_or_else(|| {
    std::env::current_exe()
      .ok()
      .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
      .unwrap_or_else(|| "deno-compile".to_string())
  });
  // `--app-name` is validated at compile time (see `validate_app_name`), so it
  // is safe to use directly as a single directory component here.
  let origin_data_folder_path =
    crate::binary::get_data_local_dir().map(|dir| dir.join(&app_name));
  // Only enable persistent storage when we resolved a data directory. The
  // storage key resolver must stay empty otherwise, because the worker unwraps
  // `origin_data_folder_path` whenever the key resolves to a value.
  let storage_key_resolver = if origin_data_folder_path.is_some() {
    StorageKeyResolver::from_compile_app_name(&app_name)
  } else {
    StorageKeyResolver::empty()
  };
  let lib_main_worker_options = LibMainWorkerOptions {
    argv: metadata.argv,
    log_level: WorkerLogLevel::Info,
    enable_testing_features: false,
    has_node_modules_dir,
    inspect_brk: options.inspect_brk,
    inspect_wait: options.inspect_wait,
    trace_ops: None,
    is_inspecting: options.is_inspecting,
    is_standalone: true,
    auto_serve: options.auto_serve,
    skip_op_registration: true,
    location: metadata.location,
    argv0: NpmPackageReqReference::from_specifier(&main_module)
      .ok()
      .map(|req_ref| npm_pkg_req_ref_to_binary_command(&req_ref).to_string())
      .or(std::env::args().next()),
    // denext (DENEXT.md item 189): a compiled program's flags are baked in;
    // `process.execArgv` stays empty, as upstream's.
    exec_argv: Vec::new(),
    node_major: None,
    node_debug: std::env::var("NODE_DEBUG").ok(),
    node_cluster_unique_id: std::env::var("NODE_UNIQUE_ID").ok(),
    node_cluster_sched_policy: std::env::var("NODE_CLUSTER_SCHED_POLICY").ok(),
    origin_data_folder_path,
    // `--deterministic` seeds only `Math.random` (V8's `--random-seed`).
    seed: if metadata.deterministic {
      None
    } else {
      metadata.seed
    },
    unsafely_ignore_certificate_errors: metadata
      .unsafely_ignore_certificate_errors,
    node_ipc_init: deno_lib::args::node_ipc_init(&sys)?,
    serve_port: options.serve_port,
    serve_host: options.serve_host,
    otel_config: metadata.otel_config,
    no_legacy_abort,
    idle_trim,
    startup_snapshot: deno_snapshots::CLI_SNAPSHOT,
    residual_lazy_js_sources: deno_snapshots::RESIDUAL_LAZY_JS,
    residual_lazy_esm_sources: deno_snapshots::RESIDUAL_LAZY_ESM,
    enable_raw_imports: metadata.unstable_config.raw_imports,
    close_on_idle: !options.auto_serve,
    maybe_initial_cwd: None,
    disable_offscreen_canvas: matches!(
      std::env::var("DENO_DISABLE_OFFSCREEN_CANVAS").as_deref(),
      Ok("1") | Ok("true")
    ),
    // `--max-memory` / `--max-cpu-time` / `--max-time` given to
    // `deno compile`: the compiled program enforces them as `deno run` does.
    resource_limits: deno_lib::resource_limits::ResourceLimits {
      max_memory_bytes: metadata.max_memory,
      max_cpu_time_secs: metadata.max_cpu_time,
      max_time_secs: metadata.max_time,
    },
    maybe_heap_prof_config: None,
  };
  let worker_factory = LibMainWorkerFactory::new(
    blob_store,
    code_cache.map(|c| c.for_deno_core()),
    sys.maybe_native_addon_loader(),
    feature_checker,
    fs,
    None, // maybe_coverage_dir
    None, // maybe_cpu_prof_config
    Box::new(module_loader_factory),
    node_resolver.clone(),
    create_npm_process_state_provider(&npm_resolver),
    pkg_json_resolver,
    root_cert_store_provider,
    storage_key_resolver,
    sys.clone(),
    lib_main_worker_options,
    Default::default(),
    None,
  );

  // Initialize v8 once from the main thread.
  v8_set_flags(construct_v8_flags(&[], &metadata.v8_flags, vec![]));
  let is_single_threaded = metadata
    .v8_flags
    .contains(&String::from("--single-threaded"));
  let v8_platform = if is_single_threaded {
    Some(::deno_core::v8::Platform::new_single_threaded(true).make_shared())
  } else {
    None
  };
  deno_core::JsRuntime::init_platform(v8_platform);
  // A binary compiled with `--seed` keeps its time zone and locale pinned.
  deno_lib::util::v8::apply_deterministic_environment(metadata.seed);

  let main_module = match NpmPackageReqReference::from_specifier(&main_module) {
    Ok(package_ref) => {
      let pkg_folder = npm_resolver.resolve_pkg_folder_from_deno_module_req(
        package_ref.req(),
        &deno_path_util::url_from_file_path(&vfs.root().join("package.json"))?,
      )?;
      worker_factory
        .resolve_npm_binary_entrypoint(&pkg_folder, package_ref.sub_path())?
    }
    Err(_) => main_module,
  };

  let preload_modules = metadata
    .preload_modules
    .iter()
    .map(|key| root_dir_url.join(key).unwrap())
    .collect::<Vec<_>>();

  let mut worker = worker_factory.create_custom_worker(
    WorkerExecutionMode::Run,
    main_module,
    preload_modules,
    require_modules,
    permissions,
    vec![],
    Default::default(),
    None,
  )?;

  // Inject desktop API state into OpState after worker creation.
  if let Some(init_fn) = op_state_init {
    let op_state = worker.js_runtime().op_state();
    init_fn(&mut op_state.borrow_mut());
  }

  // Initialize desktop APIs (Deno.desktop.*).
  #[cfg(feature = "desktop")]
  if has_desktop {
    worker
      .js_runtime()
      .execute_script("ext:deno_desktop/init", crate::desktop::DESKTOP_JS)?;

    // Initialize auto-update JS (DesktopUpdater cppgc object is already
    // registered via the desktop extension's objects).
    let js = crate::desktop::desktop_auto_update_js(
      options.auto_update_version.as_deref(),
      options.auto_update_rolled_back,
      options.release_base_url.as_deref(),
      options.auto_update_has_key,
    );
    worker
      .js_runtime()
      .execute_script("ext:deno_desktop/auto_update", js)?;

    // Deno.desktop.updater: full-app self-update.
    worker.js_runtime().execute_script(
      "ext:deno_desktop/app_updater",
      deno_runtime::ops::desktop_update::APP_UPDATER_JS,
    )?;

    // Make the operator-configured reporting URL available to the native
    // op (and the panic hook) via `ERROR_REPORT_CONFIG`. The op reads the
    // destination from here rather than trusting a JS-supplied URL, so an
    // untrusted caller can't retarget it. `OnceLock::set` is a no-op if a
    // path that already knows the URL (e.g. `run_desktop`) set it first.
    if let Some(url) = options.error_reporting_url.as_deref() {
      deno_runtime::ops::desktop::set_error_report_config(
        url.to_string(),
        options.auto_update_version.clone(),
      );
    }

    let js = crate::desktop::desktop_error_reporting_js(
      options.error_reporting_url.as_deref(),
      options.auto_update_version.as_deref(),
    );
    worker
      .js_runtime()
      .execute_script("ext:deno_desktop/error_reporting", js)?;
  }

  #[cfg(feature = "desktop")]
  if let Some(watch_dir) = hmr_watch_dir {
    let mut hmr_runner =
      crate::hmr::setup_desktop_hmr(&mut worker, watch_dir, root_path.clone())?;
    if let Some(cb) = hmr_on_reload {
      hmr_runner.set_on_reload(cb);
    }

    // Run one event loop tick so the inspector processes the
    // Debugger.enable / Runtime.enable messages before we load modules.
    // This ensures scriptParsed notifications are emitted during module load.
    worker.run_event_loop(false).await?;

    worker.execute_load_phase().await?;

    loop {
      let hmr_fut = hmr_runner.run();
      let event_loop_fut = worker.run_event_loop(false);

      tokio::select! {
        hmr_result = hmr_fut => {
          if let Err(e) = hmr_result {
            log::error!("HMR error: {:?}", e);
          }
        }
        event_loop_result = event_loop_fut => {
          event_loop_result?;
          let web_continue = worker.dispatch_beforeunload_event()?;
          if !web_continue {
            let node_continue =
              worker.dispatch_process_beforeexit_event()?;
            if !node_continue {
              break;
            }
          }
        }
      }
    }

    worker.dispatch_unload_event()?;
    worker.dispatch_process_exit_event()?;
    return Ok(worker.exit_code());
  }

  #[cfg(not(feature = "desktop"))]
  let _ = &hmr_watch_dir;

  if has_desktop {
    // Same as `LibMainWorker::run()`, but tag any failure from the load phase
    // (main module still loading or first evaluating) as a
    // `DesktopStartupError` (see its docs for why these otherwise vanish). The
    // tag lets the desktop shell surface them in a native dialog. Errors raised
    // later, during the steady-state event loop, are left untagged: those are
    // already reported by the app's JS listeners, and tagging them would
    // produce a duplicate dialog.
    worker
      .execute_load_phase()
      .await
      .map_err(desktop_startup_error)?;
    Ok(worker.run_event_loop_to_completion().await?)
  } else {
    let exit_code = worker.run().await?;
    Ok(exit_code)
  }
}

// Internal env var carrying the module a fork()ed child of a compiled binary
// should run. Kept in sync with ext/node/polyfills/child_process.ts.
pub const INTERNAL_CHILD_ENTRYPOINT_ENV_VAR: &str =
  "DENO_INTERNAL_CHILD_ENTRYPOINT";

/// Resolves the module path passed to `node:child_process.fork()` to the module
/// that a compiled-binary child should run as its main module.
///
/// A relative path is first resolved against the parent entrypoint's directory
/// so it points at a sibling module embedded in the compile VFS; if no such
/// module is embedded there, it falls back to a path relative to the real cwd
/// so an on-disk module can still be loaded (matching how fork() resolves a
/// relative path outside a compiled binary). Absolute paths are used as-is: the
/// module loader consults the VFS first and falls back to disk. Falls back to
/// the entrypoint if resolution fails entirely.
pub fn resolve_child_entrypoint(
  module_path: &str,
  entrypoint: &Url,
  vfs: &FileBackedVfs,
  sys: &DenoRtSys,
) -> Url {
  // Falling back to the entrypoint silently would re-run the parent's
  // entrypoint, i.e. the very symptom of #26304. Warn so the failure is
  // diagnosable instead of looking like a successful fork.
  //
  // Re-running the entrypoint risks a re-fork loop if the entrypoint
  // unconditionally fork()s the same bad path. In practice this almost never
  // fires: the common "missing module" case takes the cwd branch below, where
  // resolve_path() builds a URL without an existence check, so the bad path
  // surfaces as a module load error rather than reaching here. fallback() only
  // triggers on an unparseable path or an unreadable cwd, which a re-fork would
  // hit identically (and thus surface) rather than spinning silently.
  let fallback = || {
    log::warn!(
      "Could not resolve module {:?} passed to child_process.fork(); running the compiled entrypoint instead.",
      module_path
    );
    entrypoint.clone()
  };
  let path = std::path::Path::new(module_path);
  if path.is_absolute() {
    return deno_path_util::url_from_file_path(path)
      .unwrap_or_else(|_| fallback());
  }
  // Prefer the sibling module embedded next to the entrypoint in the VFS.
  if let Ok(candidate) = entrypoint.join(module_path)
    && let Ok(candidate_path) = deno_path_util::url_to_file_path(&candidate)
    && vfs.stat(&candidate_path).is_ok()
  {
    return candidate;
  }
  // Otherwise resolve against the real cwd to load an on-disk module. fork()
  // resolves a relative module path against the process's current working
  // directory, so reading the real cwd is the intended behavior here even
  // though the lint discourages ambient cwd access elsewhere.
  #[allow(
    clippy::disallowed_methods,
    reason = "fork() resolves relative module paths against the process cwd"
  )]
  let cwd = sys.env_current_dir();
  match cwd {
    Ok(cwd) => {
      deno_core::resolve_path(module_path, &cwd).unwrap_or_else(|_| fallback())
    }
    Err(_) => fallback(),
  }
}

/// Build the `importAttributes` object handed to a `module.registerHooks()`
/// load hook. V8 only surfaces the `type` attribute at load time, so recover
/// the full `with { ... }` clause recorded during resolution and make sure
/// `type` is present for the common JSON/text/bytes case.
fn hook_load_import_attributes(
  registry: &LoaderHookRegistry,
  specifier: &str,
  requested_module_type: &RequestedModuleType,
) -> std::collections::HashMap<String, String> {
  let mut attrs = registry.take_resolved_attributes(specifier);
  if let Some(ty) = requested_module_type.as_str() {
    attrs
      .entry("type".to_string())
      .or_insert_with(|| ty.to_string());
  }
  attrs
}

/// The ES module source for a module whose `module.registerHooks()` load hook
/// returned `format: "commonjs"` with a `source`. As Node's ESM translator for
/// CommonJS does, the source runs as a CommonJS module (`require()` inside it
/// goes through the hooks) and the wrapper re-exports `module.exports` as the
/// default export, under `"module.exports"`, and by the names a static CommonJS
/// export analysis finds (Node uses cjs-module-lexer).
fn hooked_commonjs_module_source(
  specifier: &deno_core::ModuleSpecifier,
  source: &str,
) -> String {
  let mut names = std::collections::BTreeSet::new();
  if let Ok(parsed) = deno_ast::parse_program(deno_ast::ParseParams {
    specifier: specifier.clone(),
    text: source.into(),
    media_type: deno_ast::MediaType::Cjs,
    capture_tokens: true,
    scope_analysis: false,
    maybe_syntax: None,
  }) {
    for name in parsed.analyze_cjs().exports {
      if name != "default" && name != "module.exports" {
        names.insert(name);
      }
    }
  }
  let quote = |text: &str| {
    deno_core::serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
  };
  let mut code = format!(
    "const __denoHookedCjs = Deno[Deno.internal].loadHookedCommonJS({}, {});\n\
     export default __denoHookedCjs;\n\
     export {{ __denoHookedCjs as \"module.exports\" }};\n",
    quote(specifier.as_str()),
    quote(source),
  );
  for (i, name) in names.iter().enumerate() {
    code.push_str(&format!(
      "const __denoHookedCjs{i} = __denoHookedCjs[{0}];\n\
       export {{ __denoHookedCjs{i} as {0} }};\n",
      quote(name),
    ));
  }
  code
}

/// Pick the `ModuleType` for source returned by a `module.registerHooks()`
/// load hook. Honors a hook-supplied `format` first (Node's hook contract),
/// then falls back to the importer's `with { type: "..." }` attribute.
fn pick_hook_module_type(
  format: Option<&str>,
  requested: &deno_core::RequestedModuleType,
) -> deno_core::ModuleType {
  if let Some(format) = format {
    match format {
      "json" => return deno_core::ModuleType::Json,
      "text" => return deno_core::ModuleType::Text,
      "bytes" => return deno_core::ModuleType::Bytes,
      "wasm" => return deno_core::ModuleType::Wasm,
      _ => {}
    }
  }
  match requested {
    deno_core::RequestedModuleType::Json => deno_core::ModuleType::Json,
    deno_core::RequestedModuleType::Text => deno_core::ModuleType::Text,
    deno_core::RequestedModuleType::Bytes => deno_core::ModuleType::Bytes,
    _ => deno_core::ModuleType::JavaScript,
  }
}

fn create_default_npmrc() -> Arc<ResolvedNpmRc> {
  // this is fine because multiple registries are combined into
  // one when compiling the binary
  Arc::new(ResolvedNpmRc {
    default_config: deno_npmrc::RegistryConfigWithUrl {
      registry_url: Url::parse(deno_npmrc::NPM_DEFAULT_REGISTRY).unwrap(),
      config: Default::default(),
    },
    scopes: Default::default(),
    registry_configs: Default::default(),
    replace_registry_host: Default::default(),
    min_release_age_days: None,
    trust_policy: Default::default(),
    trust_policy_ignore_after_minutes: None,
    trust_policy_exclude: Vec::new(),
    node_linker: None,
    ignore_scripts: false,
    supply_chain: Default::default(),
  })
}

/// Grant read access to the embedded VFS root so the compiled binary
/// can read the files it shipped with. Preserves the `Some(vec![])`
/// allow-all sentinel and avoids duplicating an already-present entry.
pub(crate) fn grant_vfs_read_access(
  permissions: &mut deno_runtime::deno_permissions::PermissionsOptions,
  root_path: &std::path::Path,
) {
  let entry = root_path.to_string_lossy().into_owned();
  match &mut permissions.allow_read {
    Some(vec) if vec.is_empty() => {
      // already wide-open (--allow-read with no args / -A); nothing to
      // extend.
    }
    Some(vec) => {
      if !vec.contains(&entry) {
        vec.push(entry);
      }
    }
    None => {
      permissions.allow_read = Some(vec![entry]);
    }
  }
}

/// Loopback hosts a desktop app may listen on and connect to, on any port.
///
/// The runtime itself needs none of this: the app's first `Deno.serve()` is
/// the in-process memory transport (`op_net_listen_memory`, no net check),
/// and the WebSocket relay (`DENO_DESKTOP_WS_ORIGIN`) and the DevTools mux are
/// bound and served in Rust, outside the permission checks. The grant is for
/// the app's own loopback servers and clients, whose ports are chosen at
/// launch (a second `Deno.serve` or a worker's, a sidecar's `port: "auto"`, a
/// loopback OAuth redirect listener and the probes that reach them), and a
/// packaged app can't prompt for a port it learns at run time. It is not
/// narrowed to ports for that reason; see DENEXT.md item 142.
const DESKTOP_LOOPBACK_HOSTS: &[&str] = &["127.0.0.1", "localhost", "[::1]"];

/// Env vars the DESKTOP_JS init script reads, plus the two the desktop
/// runtime publishes FOR the app: its page origin (`DENO_DESKTOP_APP_ORIGIN`,
/// `<scheme>://<host>`) and the WebSocket relay it must dial to reach its own
/// `Deno.serve` over `ws://` (`DENO_DESKTOP_WS_ORIGIN`, `ws://127.0.0.1:PORT`).
/// Granting only these (instead of blanket `allow-env`) keeps the user's shell
/// environment off-limits to arbitrary `Deno.env.get` calls in their app code
/// while still letting the framework boot.
const DESKTOP_ENV_KEYS: &[&str] = &[
  "DENO_DESKTOP_MUX_WS",
  "DENO_DESKTOP_HMR",
  "DENO_DESKTOP_INSPECT_INTERNAL_PORT",
  "DENO_DESKTOP_INSPECT_BRK",
  "DENO_DESKTOP_INSPECT_WAIT",
  "DENO_DESKTOP_APP_ORIGIN",
  "DENO_DESKTOP_WS_ORIGIN",
  "LAUFEY_RUNTIME_PATH",
  "LAUFEY_REMOTE_DEBUGGING_PORT",
];

/// Grant the baseline net (loopback) and env (DESKTOP_JS read keys)
/// access a desktop runtime needs to boot. Idempotent: re-applying
/// preserves any wider grants the user already had.
///
/// `Some(vec)` with `vec.is_empty()` represents allow-all (e.g. `-A`)
/// and is left untouched. `Some(vec)` with entries gets the missing
/// loopback/key entries appended. `None` is replaced with the baseline
/// vec.
pub(crate) fn apply_desktop_permission_defaults(
  permissions: &mut deno_runtime::deno_permissions::PermissionsOptions,
) {
  fn extend(slot: &mut Option<Vec<String>>, defaults: &[&str]) {
    match slot {
      Some(vec) if vec.is_empty() => {
        // already allow-all — wider than our baseline; don't narrow.
      }
      Some(vec) => {
        for entry in defaults {
          let s = (*entry).to_string();
          if !vec.contains(&s) {
            vec.push(s);
          }
        }
      }
      None => {
        *slot = Some(defaults.iter().map(|s| (*s).to_string()).collect());
      }
    }
  }

  // An app compiled with the direction-specific net flags keeps that model:
  // adding the loopback hosts to the legacy `allow_net` would switch the
  // runtime back to the legacy model and drop every `--deny-net-connect` /
  // `--deny-net-listen` rule. The loopback server is listened on and
  // connected to, so both directions get the baseline.
  let directional = permissions.allow_net_connect.is_some()
    || permissions.deny_net_connect.is_some()
    || permissions.allow_net_listen.is_some()
    || permissions.deny_net_listen.is_some();
  if directional {
    extend(&mut permissions.allow_net_connect, DESKTOP_LOOPBACK_HOSTS);
    extend(&mut permissions.allow_net_listen, DESKTOP_LOOPBACK_HOSTS);
  } else {
    extend(&mut permissions.allow_net, DESKTOP_LOOPBACK_HOSTS);
  }
  extend(&mut permissions.allow_env, DESKTOP_ENV_KEYS);
}

/// denext (DENEXT.md item 190): the token a baked `--allow-read` /
/// `--allow-write` / `--allow-run` (or deny) value of a desktop app may start
/// with: the app's own cache folder ([`desktop_app_cache_dir`]), which the
/// packager cannot know (it is under the user's home). denext bakes
/// `--allow-run=$DENO_DESKTOP_CACHE/sidecars/<name>/<file>` for a sidecar
/// program it copies there at launch, instead of an unscoped `--allow-run`.
/// That scope limits what the app's code may run BY NAME; it is not
/// containment: the copy takes a `--allow-write` on the same folder, under
/// which the app's own code can write that file and then run it, and the
/// copy sits in a user-writable folder another process of the user can
/// replace between the app's check of it and the spawn.
const DESKTOP_CACHE_TOKEN: &str = "$DENO_DESKTOP_CACHE";

/// denext (DENEXT.md item 191): the token a baked `--allow-read` /
/// `--allow-write` / `--allow-run` (or deny) value of a desktop app may start
/// with for the app's own per-user data folder ([`desktop_app_data_dir`]),
/// so denext can bake `--allow-read=$DENO_DESKTOP_DATA` (and the matching
/// `--allow-write`) instead of an unscoped `--allow-read`.
const DESKTOP_DATA_TOKEN: &str = "$DENO_DESKTOP_DATA";

/// The per-user folders a desktop app's baked path tokens expand to; `None`
/// for a folder that cannot be known (no identifier, no home folder).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct DesktopTokenDirs {
  /// [`DESKTOP_CACHE_TOKEN`]: [`desktop_app_cache_dir`].
  pub cache: Option<PathBuf>,
  /// [`DESKTOP_DATA_TOKEN`]: [`desktop_app_data_dir`].
  pub data: Option<PathBuf>,
  /// `unix:$DENO_DESKTOP_IPC` (DENEXT.md item 619):
  /// [`desktop_app_ipc_namespace`].
  pub ipc: Option<DesktopIpcNamespace>,
}

impl DesktopTokenDirs {
  /// The folders of the app with the identifier `app_id` (`None`: none).
  pub(crate) fn for_app(app_id: Option<&str>) -> Self {
    Self {
      cache: app_id.and_then(desktop_app_cache_dir),
      data: app_id.and_then(desktop_app_data_dir),
      ipc: app_id.and_then(desktop_app_ipc_namespace),
    }
  }

  /// Each token with the folder it expands to.
  fn tokens(&self) -> [(&'static str, Option<&Path>); 2] {
    [
      (DESKTOP_CACHE_TOKEN, self.cache.as_deref()),
      (DESKTOP_DATA_TOKEN, self.data.as_deref()),
    ]
  }
}

/// Whether `app_id` can be one folder name.
fn is_desktop_app_id(app_id: &str) -> bool {
  !(app_id.is_empty()
    || app_id.contains(['/', '\\'])
    || app_id == "."
    || app_id == "..")
}

/// The user's home folder, for [`desktop_app_cache_dir`] and
/// [`desktop_app_data_dir`].
#[allow(clippy::disallowed_types, reason = "setup code")]
fn desktop_real_home() -> Option<PathBuf> {
  sys_traits::EnvHomeDir::env_home_dir(&sys_traits::impls::RealSys)
}

/// An env var through `env`, unset when it is empty or only whitespace (as
/// denext's `nonEmpty`).
fn desktop_env_dir(
  env: &impl Fn(&str) -> Option<std::ffi::OsString>,
  name: &str,
) -> Option<PathBuf> {
  env(name)
    .filter(|v| !v.to_string_lossy().trim().is_empty())
    .map(PathBuf::from)
}

/// The folder a desktop app with the identifier `app_id` keeps its own
/// cached files in, inside the OS cache folder for the app (the web engine
/// keeps its caches beside it, so never that folder itself):
///
/// - macOS: `~/Library/Caches/<id>/denext`
/// - Windows: `%LOCALAPPDATA%\<id>\Cache` (`~\AppData\Local` without it)
/// - Linux and others: `$XDG_CACHE_HOME/<id>/denext` (`~/.cache` without it)
///
/// The same folder as denext's `desktopAppDirs(id).cache`. `None` when the
/// home folder (or `%LOCALAPPDATA%`) is unknown.
fn desktop_app_cache_dir(app_id: &str) -> Option<PathBuf> {
  desktop_app_cache_dir_for(
    std::env::consts::OS,
    app_id,
    |name| std::env::var_os(name),
    desktop_real_home(),
  )
}

/// [`desktop_app_cache_dir`] for `os` (`std::env::consts::OS` spelling),
/// reading the environment through `env`.
fn desktop_app_cache_dir_for(
  os: &str,
  app_id: &str,
  env: impl Fn(&str) -> Option<std::ffi::OsString>,
  home: Option<PathBuf>,
) -> Option<PathBuf> {
  if !is_desktop_app_id(app_id) {
    return None;
  }
  match os {
    "macos" => Some(
      home?
        .join("Library")
        .join("Caches")
        .join(app_id)
        .join("denext"),
    ),
    "windows" => {
      let base = desktop_env_dir(&env, "LOCALAPPDATA")
        .or_else(|| home.map(|h| h.join("AppData").join("Local")))?;
      Some(base.join(app_id).join("Cache"))
    }
    _ => {
      let base = desktop_env_dir(&env, "XDG_CACHE_HOME")
        .or_else(|| home.map(|h| h.join(".cache")))?;
      Some(base.join(app_id).join("denext"))
    }
  }
}

/// denext (DENEXT.md item 191): the per-user folder a desktop app with the
/// identifier `app_id` keeps its data in (state that survives relaunch, the
/// UI updates, the sidecar logs):
///
/// - macOS: `~/Library/Application Support/<id>`
/// - Windows: `%APPDATA%\<id>` (`~\AppData\Roaming` without it)
/// - Linux and others: `$XDG_DATA_HOME/<id>` (`~/.local/share` without it)
///
/// The same folder as denext's `osDataDir(id)` (`desktopAppDirs(id).data`).
/// `None` when the home folder (or `%APPDATA%`) is unknown.
fn desktop_app_data_dir(app_id: &str) -> Option<PathBuf> {
  desktop_app_data_dir_for(
    std::env::consts::OS,
    app_id,
    |name| std::env::var_os(name),
    desktop_real_home(),
  )
}

/// [`desktop_app_data_dir`] for `os` (`std::env::consts::OS` spelling),
/// reading the environment through `env`.
fn desktop_app_data_dir_for(
  os: &str,
  app_id: &str,
  env: impl Fn(&str) -> Option<std::ffi::OsString>,
  home: Option<PathBuf>,
) -> Option<PathBuf> {
  if !is_desktop_app_id(app_id) {
    return None;
  }
  let base = match os {
    "macos" => home?.join("Library").join("Application Support"),
    "windows" => desktop_env_dir(&env, "APPDATA")
      .or_else(|| home.map(|h| h.join("AppData").join("Roaming")))?,
    _ => desktop_env_dir(&env, "XDG_DATA_HOME")
      .or_else(|| home.map(|h| h.join(".local").join("share")))?,
  };
  Some(base.join(app_id))
}

/// denext (DENEXT.md item 619): the local IPC namespace of the app with the
/// identifier `app_id`, where denext's `localIpcPath(name)` puts its channels
/// for this user:
///
/// - macOS / Linux: the folder `ipc` in [`desktop_app_data_dir`] of the
///   sanitized identifier ([`desktop_ipc::sanitize_app_id`]; the same folder
///   as `$DENO_DESKTOP_DATA/ipc` for an identifier it leaves alone);
/// - Windows: the pipe prefix `\\.\pipe\<sanitized id>.<user token>.`
///   ([`desktop_ipc::user_token`] of `USERPROFILE` / `HOME` / `USERNAME`).
///
/// `None` when the identifier sanitizes to nothing or the folder is unknown.
fn desktop_app_ipc_namespace(app_id: &str) -> Option<DesktopIpcNamespace> {
  desktop_app_ipc_namespace_for(
    std::env::consts::OS,
    app_id,
    |name| std::env::var_os(name),
    desktop_real_home(),
  )
}

/// [`desktop_app_ipc_namespace`] for `os` (`std::env::consts::OS`
/// spelling), reading the environment through `env`.
fn desktop_app_ipc_namespace_for(
  os: &str,
  app_id: &str,
  env: impl Fn(&str) -> Option<std::ffi::OsString>,
  home: Option<PathBuf>,
) -> Option<DesktopIpcNamespace> {
  let app_id = desktop_ipc::sanitize_app_id(app_id)?;
  if os == "windows" {
    let user = desktop_ipc::user_token_from_env(&env);
    return Some(DesktopIpcNamespace::windows(&app_id, &user));
  }
  desktop_app_data_dir_for(os, &app_id, env, home)
    .map(|data| DesktopIpcNamespace::unix(&data))
}

/// denext (DENEXT.md item 619): readies the app's local IPC namespace when
/// one of its net, net-connect or net-listen grants holds
/// `unix:$DENO_DESKTOP_IPC`, and returns it for
/// [`desktop_ipc::register_desktop_ipc_namespace`] (the descriptor parser
/// then reads the entry as that namespace). On macOS and Linux a socket is a
/// file the socket check also needs read and write access to, so the
/// namespace's folder is added to the read and write grants (an unscoped
/// grant stays unscoped). `None` (nothing to register) when no grant holds
/// the entry, or when the namespace can't be known (no identifier): the
/// entry is then refused when the grants are parsed, with the reason, and
/// the app doesn't start.
pub(crate) fn apply_desktop_ipc_token(
  permissions: &mut deno_runtime::deno_permissions::PermissionsOptions,
  dirs: &DesktopTokenDirs,
) -> Option<DesktopIpcNamespace> {
  let granted = [
    &permissions.allow_net,
    &permissions.allow_net_connect,
    &permissions.allow_net_listen,
  ]
  .into_iter()
  .flatten()
  .flatten()
  .any(|entry| entry == desktop_ipc::DESKTOP_IPC_NET_ENTRY);
  if !granted {
    return None;
  }
  let namespace = dirs.ipc.clone()?;
  if let DesktopIpcNamespace::Folder(dir) = &namespace {
    let dir = dir.to_string_lossy().into_owned();
    for slot in [&mut permissions.allow_read, &mut permissions.allow_write] {
      match slot {
        // unscoped already
        Some(list) if list.is_empty() => {}
        Some(list) => {
          if !list.contains(&dir) {
            list.push(dir.clone());
          }
        }
        None => *slot = Some(vec![dir.clone()]),
      }
    }
  }
  Some(namespace)
}

/// `entry` with a leading path token ([`DESKTOP_CACHE_TOKEN`],
/// [`DESKTOP_DATA_TOKEN`]) replaced by its folder: `Some(entry)` unchanged
/// when it has no token, `None` when it has one that cannot be expanded (no
/// folder, a `..` component, or the token followed by anything but a
/// separator). `/` and `\` both separate the rest, which is joined with the
/// OS's own separator.
fn expand_desktop_path_entry(
  entry: &str,
  dirs: &DesktopTokenDirs,
) -> Option<String> {
  let Some((rest, dir)) = dirs
    .tokens()
    .into_iter()
    .find_map(|(token, dir)| entry.strip_prefix(token).map(|r| (r, dir)))
  else {
    return Some(entry.to_string());
  };
  if !(rest.is_empty() || rest.starts_with(['/', '\\'])) {
    return None;
  }
  let mut path = dir?.to_path_buf();
  for component in rest.split(['/', '\\']) {
    match component {
      "" | "." => {}
      ".." => return None,
      name => path.push(name),
    }
  }
  Some(path.to_string_lossy().into_owned())
}

/// Whether `entry` starts with a desktop path token.
fn has_desktop_path_token(entry: &str) -> bool {
  entry.starts_with(DESKTOP_CACHE_TOKEN)
    || entry.starts_with(DESKTOP_DATA_TOKEN)
}

/// What a `--allow-net` / `--allow-net-connect` / `--allow-net-listen` (or
/// deny) value naming a Unix socket starts with.
const UNIX_SOCKET_NET_PREFIX: &str = "unix:";

/// denext (DENEXT.md item 501): `entry` of a net grant or denial with a
/// desktop path token after `unix:` expanded as [`expand_desktop_path_entry`]
/// does (`unix:$DENO_DESKTOP_DATA/ipc.sock` names the socket in the app's
/// data folder): `Some(entry)` unchanged when it is not a `unix:` value with
/// a token, `None` when its token cannot be expanded.
fn expand_desktop_net_entry(
  entry: &str,
  dirs: &DesktopTokenDirs,
) -> Option<String> {
  match entry.strip_prefix(UNIX_SOCKET_NET_PREFIX) {
    Some(path) if has_desktop_path_token(path) => {
      expand_desktop_path_entry(path, dirs)
        .map(|path| format!("{UNIX_SOCKET_NET_PREFIX}{path}"))
    }
    _ => Some(entry.to_string()),
  }
}

/// Whether `entry` is a net value with a desktop path token after `unix:`.
fn has_desktop_net_token(entry: &str) -> bool {
  entry
    .strip_prefix(UNIX_SOCKET_NET_PREFIX)
    .is_some_and(has_desktop_path_token)
}

/// The folder of the entrypoint in the embedded file system: what a program
/// sidecar's project-relative path is relative to (its `new URL(exec, base)`).
fn entrypoint_dir(root: &std::path::Path, entrypoint_key: &str) -> PathBuf {
  let mut dir = root.to_path_buf();
  dir.extend(entrypoint_key.split('/').filter(|s| !s.is_empty()));
  dir.pop();
  dir
}

/// What separates the path of a `--allow-run` value from the program's recorded
/// hash, then that from its path in the embedded file system:
/// `$DENO_DESKTOP_CACHE/sidecars/x/<hash>/prog#sha256=<64 hex>#embedded=bin/prog`.
const EMBEDDED_PROGRAM_HASH: &str = "#sha256=";
const EMBEDDED_PROGRAM_SOURCE: &str = "#embedded=";

/// A run grant's program, from its baked value.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DesktopEmbeddedProgram {
  /// Where it runs from.
  path: PathBuf,
  sha256: [u8; 32],
  /// `/`-separated, relative to the entrypoint's folder.
  source: String,
}

/// `<token path>`, the hash and the source of a baked value, or `None` when it
/// is not exactly that shape (a source outside the embedded file system is left
/// to the lookup, which finds nothing).
fn parse_embedded_program(value: &str) -> Option<(&str, [u8; 32], &str)> {
  let (path, rest) = value.split_once(EMBEDDED_PROGRAM_HASH)?;
  let (hex, source) = rest.split_once(EMBEDDED_PROGRAM_SOURCE)?;
  if source.is_empty()
    || hex.len() != 64
    || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    || !has_desktop_path_token(path)
  {
    return None;
  }
  let mut sha256 = [0u8; 32];
  for (byte, pair) in sha256.iter_mut().zip(hex.as_bytes().chunks(2)) {
    *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
  }
  Some((path, sha256, source))
}

/// denext (DENEXT.md item 232): takes the programs out of the baked
/// `--allow-run` values, leaving their plain paths as the grant, and denies
/// writes to each one's folder (a denial wins over any grant, so the app's own
/// code cannot change the file through the Deno APIs between a check and a
/// spawn). A value with the marker that does not parse, or whose path cannot be
/// expanded, grants nothing: never a wider grant, never one without its check.
pub(crate) fn take_desktop_embedded_programs(
  permissions: &mut deno_runtime::deno_permissions::PermissionsOptions,
  dirs: &DesktopTokenDirs,
) -> Vec<DesktopEmbeddedProgram> {
  let Some(entries) = &mut permissions.allow_run else {
    return Vec::new();
  };
  if !entries.iter().any(|e| e.contains(EMBEDDED_PROGRAM_HASH)) {
    return Vec::new();
  }
  let mut programs = Vec::new();
  let mut grants = Vec::with_capacity(entries.len());
  let mut denied = Vec::new();
  for entry in entries.drain(..) {
    if !entry.contains(EMBEDDED_PROGRAM_HASH) {
      grants.push(entry);
      continue;
    }
    let Some((token_path, sha256, source)) = parse_embedded_program(&entry)
    else {
      continue;
    };
    let Some(expanded) = expand_desktop_path_entry(token_path, dirs) else {
      continue;
    };
    let path = PathBuf::from(&expanded);
    let Some(folder) = path.parent() else {
      continue;
    };
    denied.push(folder.to_string_lossy().into_owned());
    programs.push(DesktopEmbeddedProgram {
      path,
      sha256,
      source: source.to_string(),
    });
    grants.push(expanded);
  }
  permissions.allow_run = if grants.is_empty() {
    None
  } else {
    Some(grants)
  };
  if !denied.is_empty() {
    permissions
      .deny_write
      .get_or_insert_with(Vec::new)
      .extend(denied);
  }
  programs
}

/// Hands the programs to the spawn path, each reading its bytes from `vfs`.
fn register_desktop_embedded_programs(
  programs: Vec<DesktopEmbeddedProgram>,
  vfs: &Arc<FileBackedVfs>,
  base: &std::path::Path,
) {
  if programs.is_empty() {
    return;
  }
  let programs = programs
    .into_iter()
    .map(|program| {
      let mut source = base.to_path_buf();
      source.extend(program.source.split('/').filter(|s| !s.is_empty()));
      let source =
        deno_path_util::normalize_path(std::borrow::Cow::Owned(source))
          .into_owned();
      let vfs = vfs.clone();
      deno_runtime::deno_process::EmbeddedProgram {
        path: program.path,
        sha256: program.sha256,
        read: Arc::new(move || {
          let file = vfs.file_entry(&source)?;
          Ok(vfs.read_file_all(file)?.into_owned())
        }),
      }
    })
    .collect();
  deno_runtime::deno_process::set_embedded_programs(programs);
}

/// denext (DENEXT.md items 190, 191, 501): expands the desktop path tokens
/// ([`DESKTOP_CACHE_TOKEN`], [`DESKTOP_DATA_TOKEN`]) in the read, write and
/// run grants and denials of a desktop app, and after `unix:` in its net,
/// net-connect and net-listen grants and denials (a Unix socket in the app's
/// own folder). An allow entry that cannot be expanded is dropped (never
/// widened): a list left empty becomes no grant at all, not `Some(vec![])`,
/// which would allow everything. A deny entry that cannot be expanded stays
/// as it is (a relative path that names nothing the app uses).
pub(crate) fn expand_desktop_path_tokens(
  permissions: &mut deno_runtime::deno_permissions::PermissionsOptions,
  dirs: &DesktopTokenDirs,
) {
  let path = (
    has_desktop_path_token as fn(&str) -> bool,
    expand_desktop_path_entry as fn(&str, &DesktopTokenDirs) -> Option<String>,
  );
  let net = (
    has_desktop_net_token as fn(&str) -> bool,
    expand_desktop_net_entry as fn(&str, &DesktopTokenDirs) -> Option<String>,
  );
  for (slot, (has_token, expand)) in [
    (&mut permissions.allow_read, path),
    (&mut permissions.allow_write, path),
    (&mut permissions.allow_run, path),
    (&mut permissions.allow_net, net),
    (&mut permissions.allow_net_connect, net),
    (&mut permissions.allow_net_listen, net),
  ] {
    let Some(entries) = slot else { continue };
    if entries.is_empty() || !entries.iter().any(|e| has_token(e)) {
      continue;
    }
    let expanded: Vec<String> =
      entries.iter().filter_map(|e| expand(e, dirs)).collect();
    *slot = if expanded.is_empty() {
      None
    } else {
      Some(expanded)
    };
  }
  for (slot, expand) in [
    (&mut permissions.deny_read, path.1),
    (&mut permissions.deny_write, path.1),
    (&mut permissions.deny_run, path.1),
    (&mut permissions.deny_net, net.1),
    (&mut permissions.deny_net_connect, net.1),
    (&mut permissions.deny_net_listen, net.1),
  ] {
    let Some(entries) = slot else { continue };
    for entry in entries.iter_mut() {
      if let Some(expanded) = expand(entry, dirs) {
        *entry = expanded;
      }
    }
  }
}

/// denext (DENEXT.md item 278): whether a compiled program runs the idle trim
/// (item 104). `baked`: compiled with `--unstable-idle-trim` (or
/// `"unstable": ["idle-trim"]`); `env`: `DENO_UNSTABLE_IDLE_TRIM` at start.
/// `1` turns it on and `0` off, whatever was baked; any other value (or none)
/// leaves the baked choice.
fn idle_trim_enabled(baked: bool, env: Option<&std::ffi::OsStr>) -> bool {
  match env {
    Some(value) if value == "0" => false,
    Some(value) if value == "1" => true,
    _ => baked,
  }
}

#[cfg(test)]
mod tests {
  use deno_runtime::deno_permissions::PermissionsOptions;

  use super::DESKTOP_ENV_KEYS;
  use super::DESKTOP_LOOPBACK_HOSTS;
  use super::DesktopStartupError;
  use super::DesktopTokenDirs;
  use super::apply_desktop_permission_defaults;
  use super::desktop_app_cache_dir_for;
  use super::desktop_app_data_dir_for;
  use super::desktop_startup_error;
  use super::expand_desktop_path_tokens;
  use super::grant_vfs_read_access;
  use super::idle_trim_enabled;

  fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
  }

  // --- the idle trim switch (DENEXT.md item 278) ---

  #[test]
  fn idle_trim_env_zero_turns_a_baked_flag_off() {
    use std::ffi::OsStr;
    // baked in: on, unless the environment says `0`
    assert!(idle_trim_enabled(true, None));
    assert!(!idle_trim_enabled(true, Some(OsStr::new("0"))));
    assert!(idle_trim_enabled(true, Some(OsStr::new("1"))));
    // not baked in: only `1` turns it on
    assert!(!idle_trim_enabled(false, None));
    assert!(idle_trim_enabled(false, Some(OsStr::new("1"))));
    assert!(!idle_trim_enabled(false, Some(OsStr::new("0"))));
    // anything else leaves the baked choice
    for other in ["", "true", "false", "yes", " 0", "00"] {
      assert!(
        idle_trim_enabled(true, Some(OsStr::new(other))),
        "{other:?}"
      );
      assert!(
        !idle_trim_enabled(false, Some(OsStr::new(other))),
        "{other:?}"
      );
    }
  }

  /// Item 190's expansion: the cache folder only.
  fn expand_desktop_cache_token(
    p: &mut PermissionsOptions,
    cache: Option<&std::path::Path>,
  ) {
    let dirs = DesktopTokenDirs {
      cache: cache.map(|c| c.to_path_buf()),
      data: None,
      ipc: None,
    };
    expand_desktop_path_tokens(p, &dirs);
  }

  // --- a program the app carries (DENEXT.md item 232) ---

  const PROGRAM_HEX: &str =
    "ab00000000000000000000000000000000000000000000000000000000000001";

  #[test]
  fn a_recorded_program_is_taken_out_of_the_run_grant_and_its_folder_denied() {
    let mut p = PermissionsOptions {
      allow_run: Some(vec![
        "git".to_string(),
        format!(
          "$DENO_DESKTOP_CACHE/sidecars/x/h/prog#sha256={PROGRAM_HEX}#embedded=bin/prog"
        ),
      ]),
      allow_write: Some(vec!["$DENO_DESKTOP_CACHE".to_string()]),
      ..Default::default()
    };
    let dirs = DesktopTokenDirs {
      cache: Some(std::path::PathBuf::from("/c")),
      data: None,
      ipc: None,
    };
    let programs = super::take_desktop_embedded_programs(&mut p, &dirs);
    let path = std::path::Path::new("/c")
      .join("sidecars")
      .join("x")
      .join("h");
    let program = path.join("prog");
    assert_eq!(
      p.allow_run,
      Some(vec![
        "git".to_string(),
        program.to_string_lossy().into_owned()
      ])
    );
    assert_eq!(
      p.deny_write,
      Some(vec![path.to_string_lossy().into_owned()])
    );
    assert_eq!(programs.len(), 1);
    assert_eq!(programs[0].path, program);
    assert_eq!(programs[0].sha256[0], 0xab);
    assert_eq!(programs[0].sha256[31], 0x01);
    assert_eq!(programs[0].source, "bin/prog");
  }

  #[test]
  fn a_malformed_recorded_program_grants_nothing() {
    let dirs = DesktopTokenDirs {
      cache: Some(std::path::PathBuf::from("/c")),
      data: None,
      ipc: None,
    };
    for value in [
      // A hash too short, in capitals, no source, an empty source, no token.
      "$DENO_DESKTOP_CACHE/x/p#sha256=ab#embedded=p".to_string(),
      format!(
        "$DENO_DESKTOP_CACHE/x/p#sha256={}#embedded=p",
        PROGRAM_HEX.to_uppercase()
      ),
      format!("$DENO_DESKTOP_CACHE/x/p#sha256={PROGRAM_HEX}"),
      format!("$DENO_DESKTOP_CACHE/x/p#sha256={PROGRAM_HEX}#embedded="),
      format!("/x/p#sha256={PROGRAM_HEX}#embedded=p"),
      // A `..` in the path.
      format!("$DENO_DESKTOP_CACHE/../p#sha256={PROGRAM_HEX}#embedded=p"),
    ] {
      let mut p = PermissionsOptions {
        allow_run: Some(vec![value.clone()]),
        ..Default::default()
      };
      assert!(
        super::take_desktop_embedded_programs(&mut p, &dirs).is_empty(),
        "{value}"
      );
      // None, never Some(vec![]), which would allow everything.
      assert_eq!(p.allow_run, None, "{value}");
      assert_eq!(p.deny_write, None, "{value}");
    }
    // A folder that cannot be known takes the grant with it, too.
    let mut p = PermissionsOptions {
      allow_run: Some(vec![format!(
        "$DENO_DESKTOP_CACHE/x/p#sha256={PROGRAM_HEX}#embedded=p"
      )]),
      ..Default::default()
    };
    let none = DesktopTokenDirs {
      cache: None,
      data: None,
      ipc: None,
    };
    assert!(super::take_desktop_embedded_programs(&mut p, &none).is_empty());
    assert_eq!(p.allow_run, None);
    // An unscoped grant and plain values are left as they are.
    for run in [Some(vec![]), Some(vec!["git".to_string()]), None] {
      let mut p = PermissionsOptions {
        allow_run: run.clone(),
        ..Default::default()
      };
      assert!(super::take_desktop_embedded_programs(&mut p, &dirs).is_empty());
      assert_eq!(p.allow_run, run);
    }
  }

  #[test]
  fn a_programs_source_is_relative_to_the_entrypoint() {
    assert_eq!(
      super::entrypoint_dir(std::path::Path::new("/vfs"), "app/desktop.ts"),
      std::path::Path::new("/vfs").join("app")
    );
    assert_eq!(
      super::entrypoint_dir(std::path::Path::new("/vfs"), "desktop.ts"),
      std::path::Path::new("/vfs")
    );
  }

  // --- $DENO_DESKTOP_CACHE (DENEXT.md item 190) ---

  #[test]
  fn desktop_app_cache_dir_per_os() {
    use std::ffi::OsString;
    use std::path::PathBuf;
    let home = || Some(PathBuf::from("/home/u"));
    let no_env = |_: &str| None::<OsString>;
    assert_eq!(
      desktop_app_cache_dir_for("macos", "com.acme.notes", no_env, home()),
      Some(PathBuf::from(
        "/home/u/Library/Caches/com.acme.notes/denext"
      ))
    );
    assert_eq!(
      desktop_app_cache_dir_for("linux", "com.acme.notes", no_env, home()),
      Some(PathBuf::from("/home/u/.cache/com.acme.notes/denext"))
    );
    let xdg = |name: &str| {
      (name == "XDG_CACHE_HOME").then(|| OsString::from("/xdg/cache"))
    };
    assert_eq!(
      desktop_app_cache_dir_for("linux", "com.acme.notes", xdg, home()),
      Some(PathBuf::from("/xdg/cache/com.acme.notes/denext"))
    );
    // An empty XDG_CACHE_HOME is unset.
    let empty = |_: &str| Some(OsString::new());
    assert_eq!(
      desktop_app_cache_dir_for("linux", "com.acme.notes", empty, home()),
      Some(PathBuf::from("/home/u/.cache/com.acme.notes/denext"))
    );
    let local =
      |name: &str| (name == "LOCALAPPDATA").then(|| OsString::from("/local"));
    assert_eq!(
      desktop_app_cache_dir_for("windows", "com.acme.notes", local, home()),
      Some(PathBuf::from("/local").join("com.acme.notes").join("Cache"))
    );
    assert_eq!(
      desktop_app_cache_dir_for("windows", "com.acme.notes", no_env, home()),
      Some(
        PathBuf::from("/home/u/AppData/Local")
          .join("com.acme.notes")
          .join("Cache")
      )
    );
    // No home folder, or an id that is not one folder name: nothing.
    assert_eq!(
      desktop_app_cache_dir_for("macos", "com.acme.notes", no_env, None),
      None
    );
    for id in ["", "..", "a/b", "a\\b"] {
      assert_eq!(desktop_app_cache_dir_for("linux", id, no_env, home()), None);
    }
  }

  #[test]
  fn desktop_cache_token_expands_to_the_app_cache() {
    use std::path::Path;
    let cache = Path::new("/home/u/.cache/com.acme.notes/denext");
    let program = cache.join("sidecars").join("srv").join("server");
    let mut p = PermissionsOptions {
      allow_run: Some(strs(&[
        "$DENO_DESKTOP_CACHE/sidecars/srv/server",
        "/usr/bin/git",
      ])),
      allow_write: Some(strs(&["$DENO_DESKTOP_CACHE/sidecars/srv"])),
      allow_read: Some(strs(&["/data"])),
      deny_write: Some(strs(&["$DENO_DESKTOP_CACHE/secret"])),
      ..Default::default()
    };
    expand_desktop_cache_token(&mut p, Some(cache));
    assert_eq!(
      p.allow_run,
      Some(vec![
        program.to_string_lossy().into_owned(),
        "/usr/bin/git".to_string()
      ])
    );
    assert_eq!(
      p.allow_write,
      Some(vec![
        cache
          .join("sidecars")
          .join("srv")
          .to_string_lossy()
          .into_owned()
      ])
    );
    assert_eq!(p.allow_read, Some(strs(&["/data"])));
    assert_eq!(
      p.deny_write,
      Some(vec![cache.join("secret").to_string_lossy().into_owned()])
    );
  }

  #[test]
  fn desktop_cache_token_never_widens_a_grant() {
    use std::path::Path;
    // No cache folder (no identifier, no home): a token-only grant becomes
    // no grant, never `Some(vec![])` (allow-all).
    let mut p = PermissionsOptions {
      allow_run: Some(strs(&["$DENO_DESKTOP_CACHE/sidecars/srv/server"])),
      allow_write: Some(strs(&["$DENO_DESKTOP_CACHE/x", "/tmp/out"])),
      deny_run: Some(strs(&["$DENO_DESKTOP_CACHE/y"])),
      ..Default::default()
    };
    expand_desktop_cache_token(&mut p, None);
    assert_eq!(p.allow_run, None);
    assert_eq!(p.allow_write, Some(strs(&["/tmp/out"])));
    // A deny entry is kept as it is.
    assert_eq!(p.deny_run, Some(strs(&["$DENO_DESKTOP_CACHE/y"])));

    // An entry that would leave the folder, or a token that is only a
    // prefix of a longer name, is dropped.
    let cache = Path::new("/c");
    let mut p = PermissionsOptions {
      allow_run: Some(strs(&[
        "$DENO_DESKTOP_CACHE/../../bin/sh",
        "$DENO_DESKTOP_CACHEX/a",
        "$DENO_DESKTOP_CACHE/ok",
      ])),
      ..Default::default()
    };
    expand_desktop_cache_token(&mut p, Some(cache));
    assert_eq!(
      p.allow_run,
      Some(vec![cache.join("ok").to_string_lossy().into_owned()])
    );

    // Allow-all and lists without the token are untouched.
    let mut p = PermissionsOptions {
      allow_run: Some(vec![]),
      allow_read: Some(strs(&["/a"])),
      ..Default::default()
    };
    expand_desktop_cache_token(&mut p, Some(cache));
    assert_eq!(p.allow_run, Some(vec![]));
    assert_eq!(p.allow_read, Some(strs(&["/a"])));
  }

  // --- $DENO_DESKTOP_DATA (DENEXT.md item 191) ---

  #[test]
  fn desktop_app_data_dir_per_os() {
    use std::ffi::OsString;
    use std::path::PathBuf;
    let home = || Some(PathBuf::from("/home/u"));
    let no_env = |_: &str| None::<OsString>;
    let id = "com.acme.notes";
    assert_eq!(
      desktop_app_data_dir_for("macos", id, no_env, home()),
      Some(PathBuf::from(
        "/home/u/Library/Application Support/com.acme.notes"
      ))
    );
    assert_eq!(
      desktop_app_data_dir_for("linux", id, no_env, home()),
      Some(PathBuf::from("/home/u/.local/share/com.acme.notes"))
    );
    // Other Unix systems take the Linux layout.
    assert_eq!(
      desktop_app_data_dir_for("freebsd", id, no_env, home()),
      Some(PathBuf::from("/home/u/.local/share/com.acme.notes"))
    );
    let xdg = |name: &str| {
      (name == "XDG_DATA_HOME").then(|| OsString::from("/xdg/data"))
    };
    assert_eq!(
      desktop_app_data_dir_for("linux", id, xdg, home()),
      Some(PathBuf::from("/xdg/data/com.acme.notes"))
    );
    // XDG_DATA_HOME means nothing on macOS (denext's osDataDir).
    assert_eq!(
      desktop_app_data_dir_for("macos", id, xdg, home()),
      Some(PathBuf::from(
        "/home/u/Library/Application Support/com.acme.notes"
      ))
    );
    // An empty or blank XDG_DATA_HOME / APPDATA is unset.
    for blank in ["", "  "] {
      let env = |_: &str| Some(OsString::from(blank));
      assert_eq!(
        desktop_app_data_dir_for("linux", id, env, home()),
        Some(PathBuf::from("/home/u/.local/share/com.acme.notes"))
      );
      assert_eq!(
        desktop_app_data_dir_for("windows", id, env, home()),
        Some(PathBuf::from("/home/u/AppData/Roaming").join(id))
      );
    }
    let roaming =
      |name: &str| (name == "APPDATA").then(|| OsString::from("/roaming"));
    assert_eq!(
      desktop_app_data_dir_for("windows", id, roaming, home()),
      Some(PathBuf::from("/roaming").join(id))
    );
    // %APPDATA% alone is enough; without it and a home folder, nothing.
    assert_eq!(
      desktop_app_data_dir_for("windows", id, roaming, None),
      Some(PathBuf::from("/roaming").join(id))
    );
    assert_eq!(desktop_app_data_dir_for("windows", id, no_env, None), None);
    // %LOCALAPPDATA% is the cache's, never the data folder's.
    let local =
      |name: &str| (name == "LOCALAPPDATA").then(|| OsString::from("/local"));
    assert_eq!(
      desktop_app_data_dir_for("windows", id, local, home()),
      Some(PathBuf::from("/home/u/AppData/Roaming").join(id))
    );
    assert_eq!(desktop_app_data_dir_for("macos", id, no_env, None), None);
    assert_eq!(desktop_app_data_dir_for("linux", id, no_env, None), None);
    for bad in ["", ".", "..", "a/b", "a\\b"] {
      for os in ["macos", "windows", "linux"] {
        assert_eq!(desktop_app_data_dir_for(os, bad, no_env, home()), None);
      }
    }
  }

  #[test]
  fn desktop_data_token_expands_to_the_app_data() {
    use std::path::Path;
    let data = Path::new("/home/u/.local/share/com.acme.notes");
    let cache = Path::new("/home/u/.cache/com.acme.notes/denext");
    let dirs = DesktopTokenDirs {
      cache: Some(cache.to_path_buf()),
      data: Some(data.to_path_buf()),
      ipc: None,
    };
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut p = PermissionsOptions {
      allow_read: Some(strs(&["/app/vfs", "$DENO_DESKTOP_DATA"])),
      allow_write: Some(strs(&[
        "$DENO_DESKTOP_DATA/",
        "$DENO_DESKTOP_CACHE/sidecars/srv",
      ])),
      allow_run: Some(strs(&["$DENO_DESKTOP_DATA/bin/tool"])),
      deny_read: Some(strs(&["$DENO_DESKTOP_DATA/secret"])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(p.allow_read, Some(vec!["/app/vfs".to_string(), s(data)]));
    assert_eq!(
      p.allow_write,
      Some(vec![s(data), s(&cache.join("sidecars").join("srv"))])
    );
    assert_eq!(p.allow_run, Some(vec![s(&data.join("bin").join("tool"))]));
    assert_eq!(p.deny_read, Some(vec![s(&data.join("secret"))]));
  }

  #[test]
  fn desktop_data_token_never_widens_a_grant() {
    use std::path::Path;
    // No data folder: a token-only grant becomes no grant (never
    // `Some(vec![])`, allow-all); a cache folder does not stand in for it.
    let dirs = DesktopTokenDirs {
      cache: Some(Path::new("/c").to_path_buf()),
      data: None,
      ipc: None,
    };
    let mut p = PermissionsOptions {
      allow_read: Some(strs(&["$DENO_DESKTOP_DATA"])),
      allow_write: Some(strs(&["$DENO_DESKTOP_DATA/logs", "/tmp/out"])),
      deny_write: Some(strs(&["$DENO_DESKTOP_DATA/y"])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(p.allow_read, None);
    assert_eq!(p.allow_write, Some(strs(&["/tmp/out"])));
    assert_eq!(p.deny_write, Some(strs(&["$DENO_DESKTOP_DATA/y"])));

    // An entry that would leave the folder, or a token that is only a
    // prefix of a longer name, is dropped.
    let data = Path::new("/d");
    let dirs = DesktopTokenDirs {
      cache: None,
      data: Some(data.to_path_buf()),
      ipc: None,
    };
    let mut p = PermissionsOptions {
      allow_read: Some(strs(&[
        "$DENO_DESKTOP_DATA/../other.app",
        "$DENO_DESKTOP_DATA\\..\\other.app",
        "$DENO_DESKTOP_DATAX",
        "$DENO_DESKTOP_DATA_2/a",
        "$DENO_DESKTOP_DATA/ok",
      ])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(
      p.allow_read,
      Some(vec![data.join("ok").to_string_lossy().into_owned()])
    );

    // A token anywhere but the start is not one.
    let mut p = PermissionsOptions {
      allow_read: Some(strs(&["/x/$DENO_DESKTOP_DATA"])),
      allow_write: Some(vec![]),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(p.allow_read, Some(strs(&["/x/$DENO_DESKTOP_DATA"])));
    assert_eq!(p.allow_write, Some(vec![]));
  }

  #[test]
  fn desktop_path_tokens_take_either_separator() {
    use std::path::Path;
    // denext bakes `/` after the token on every OS; `\` works too, and the
    // value is rebuilt with the OS's own separator (on Windows,
    // `%APPDATA%\<id>\logs\a.log`, never a `/` in it).
    let data = Path::new("/d");
    let cache = Path::new("/c");
    let dirs = DesktopTokenDirs {
      cache: Some(cache.to_path_buf()),
      data: Some(data.to_path_buf()),
      ipc: None,
    };
    for (raw, want) in [
      (
        "$DENO_DESKTOP_DATA/logs/a.log",
        data.join("logs").join("a.log"),
      ),
      (
        "$DENO_DESKTOP_DATA\\logs\\a.log",
        data.join("logs").join("a.log"),
      ),
      (
        "$DENO_DESKTOP_DATA/logs\\./a.log",
        data.join("logs").join("a.log"),
      ),
      ("$DENO_DESKTOP_DATA//logs//", data.join("logs")),
      (
        "$DENO_DESKTOP_CACHE\\sidecars/srv\\server",
        cache.join("sidecars").join("srv").join("server"),
      ),
    ] {
      let mut p = PermissionsOptions {
        allow_read: Some(strs(&[raw])),
        ..Default::default()
      };
      expand_desktop_path_tokens(&mut p, &dirs);
      assert_eq!(
        p.allow_read,
        Some(vec![want.to_string_lossy().into_owned()]),
        "{raw}"
      );
    }
  }

  // --- unix: sockets in the app's folders (DENEXT.md item 501) ---

  #[test]
  fn desktop_path_tokens_expand_in_unix_socket_net_grants() {
    use std::path::Path;
    let data = Path::new("/home/u/.local/share/com.acme.notes");
    let cache = Path::new("/home/u/.cache/com.acme.notes/denext");
    let dirs = DesktopTokenDirs {
      cache: Some(cache.to_path_buf()),
      data: Some(data.to_path_buf()),
      ipc: None,
    };
    let unix = |p: &Path| format!("unix:{}", p.to_string_lossy());
    let mut p = PermissionsOptions {
      allow_net: Some(strs(&[
        "unix:$DENO_DESKTOP_DATA/ipc.sock",
        "127.0.0.1:8080",
      ])),
      allow_net_connect: Some(strs(&["unix:$DENO_DESKTOP_CACHE/s/a.sock"])),
      allow_net_listen: Some(strs(&[
        "unix:$DENO_DESKTOP_DATA\\run\\b.sock",
        "unix:/run/app.sock",
      ])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(
      p.allow_net,
      Some(vec![unix(&data.join("ipc.sock")), "127.0.0.1:8080".into()])
    );
    assert_eq!(
      p.allow_net_connect,
      Some(vec![unix(&cache.join("s").join("a.sock"))])
    );
    assert_eq!(
      p.allow_net_listen,
      Some(vec![
        unix(&data.join("run").join("b.sock")),
        "unix:/run/app.sock".into()
      ])
    );

    // A token that is not right after `unix:` is not one, and a net value
    // with no `unix:` is never a path.
    let mut p = PermissionsOptions {
      allow_net: Some(strs(&[
        "$DENO_DESKTOP_DATA/ipc.sock",
        "unix:/x/$DENO_DESKTOP_DATA",
      ])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(
      p.allow_net,
      Some(strs(&[
        "$DENO_DESKTOP_DATA/ipc.sock",
        "unix:/x/$DENO_DESKTOP_DATA"
      ]))
    );
  }

  #[test]
  fn desktop_unix_socket_net_tokens_never_widen_a_grant() {
    use std::path::Path;
    // No data folder: the entry is dropped; a list left empty is no grant
    // (never `Some(vec![])`, allow-all); the rest of a list stays.
    let dirs = DesktopTokenDirs {
      cache: Some(Path::new("/c").to_path_buf()),
      data: None,
      ipc: None,
    };
    let mut p = PermissionsOptions {
      allow_net: Some(strs(&["unix:$DENO_DESKTOP_DATA/ipc.sock"])),
      allow_net_connect: Some(strs(&[
        "unix:$DENO_DESKTOP_DATA/a.sock",
        "example.com:443",
      ])),
      allow_net_listen: Some(strs(&[
        "unix:$DENO_DESKTOP_CACHE/../../etc/x.sock",
        "unix:$DENO_DESKTOP_CACHEX/y.sock",
        "unix:$DENO_DESKTOP_CACHE",
      ])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(p.allow_net, None);
    assert_eq!(p.allow_net_connect, Some(strs(&["example.com:443"])));
    let c = std::path::Path::new("/c").to_string_lossy().into_owned();
    assert_eq!(p.allow_net_listen, Some(vec![format!("unix:{c}")]));

    // Every entry unexpandable: no grant at all.
    let mut p = PermissionsOptions {
      allow_net_listen: Some(strs(&[
        "unix:$DENO_DESKTOP_DATA/a.sock",
        "unix:$DENO_DESKTOP_CACHE/../b.sock",
      ])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(p.allow_net_listen, None);

    // An empty list (allow-all) and an unset one are left as they are.
    let mut p = PermissionsOptions {
      allow_net: Some(vec![]),
      allow_net_connect: None,
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(p.allow_net, Some(vec![]));
    assert_eq!(p.allow_net_connect, None);
  }

  #[test]
  fn desktop_path_tokens_expand_in_unix_socket_net_denials() {
    use std::path::Path;
    let data = Path::new("/d");
    let dirs = DesktopTokenDirs {
      cache: None,
      data: Some(data.to_path_buf()),
      ipc: None,
    };
    let unix = |p: &Path| format!("unix:{}", p.to_string_lossy());
    let mut p = PermissionsOptions {
      deny_net: Some(strs(&["unix:$DENO_DESKTOP_DATA/admin.sock", "a.com"])),
      deny_net_connect: Some(strs(&["unix:$DENO_DESKTOP_DATA/c.sock"])),
      // No cache folder: a denial stays as it was (it names nothing the
      // app uses), never dropped.
      deny_net_listen: Some(strs(&[
        "unix:$DENO_DESKTOP_DATA/l.sock",
        "unix:$DENO_DESKTOP_CACHE/x.sock",
      ])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(
      p.deny_net,
      Some(vec![unix(&data.join("admin.sock")), "a.com".into()])
    );
    assert_eq!(p.deny_net_connect, Some(vec![unix(&data.join("c.sock"))]));
    assert_eq!(
      p.deny_net_listen,
      Some(vec![
        unix(&data.join("l.sock")),
        "unix:$DENO_DESKTOP_CACHE/x.sock".into()
      ])
    );
  }

  #[cfg(windows)]
  #[test]
  fn desktop_path_tokens_use_backslashes_on_windows() {
    use std::path::PathBuf;
    let dirs = DesktopTokenDirs {
      cache: Some(PathBuf::from(r"C:\Users\u\AppData\Local\com.acme\Cache")),
      data: Some(PathBuf::from(r"C:\Users\u\AppData\Roaming\com.acme")),
      ipc: None,
    };
    let mut p = PermissionsOptions {
      allow_read: Some(strs(&["$DENO_DESKTOP_DATA/logs/a.log"])),
      allow_run: Some(strs(&["$DENO_DESKTOP_CACHE/sidecars/srv/server.exe"])),
      ..Default::default()
    };
    expand_desktop_path_tokens(&mut p, &dirs);
    assert_eq!(
      p.allow_read,
      Some(strs(&[r"C:\Users\u\AppData\Roaming\com.acme\logs\a.log"]))
    );
    assert_eq!(
      p.allow_run,
      Some(strs(&[
        r"C:\Users\u\AppData\Local\com.acme\Cache\sidecars\srv\server.exe"
      ]))
    );
  }

  #[test]
  fn desktop_startup_error_tags_and_carries_message() {
    // A desktop main-module load/eval failure is wrapped so the shell can
    // recognize it (downcast) and show the carried message in a dialog,
    // instead of letting it exit silently (deno#35544).
    let original =
      deno_error::JsErrorBox::generic("could not load workspace member");
    let wrapped = desktop_startup_error(original);
    let startup = wrapped
      .downcast_ref::<DesktopStartupError>()
      .expect("must be tagged as a startup error");
    assert!(startup.message.contains("could not load workspace member"));
    // Display delegates to the carried message.
    assert_eq!(startup.to_string(), startup.message);
    // The original error is retained as the source so `{:?}` debug logs keep
    // the full cause chain.
    let source =
      std::error::Error::source(startup).expect("source must be retained");
    assert!(
      source
        .to_string()
        .contains("could not load workspace member")
    );
  }

  #[test]
  fn defaults_populate_empty_options() {
    let mut p = PermissionsOptions::default();
    apply_desktop_permission_defaults(&mut p);
    assert_eq!(p.allow_net, Some(strs(DESKTOP_LOOPBACK_HOSTS)));
    assert_eq!(p.allow_env, Some(strs(DESKTOP_ENV_KEYS)));
    // Other permission categories must remain untouched.
    assert_eq!(p.allow_read, None);
    assert_eq!(p.allow_write, None);
  }

  #[test]
  fn defaults_keep_the_directional_net_model() {
    // Adding the loopback hosts to `allow_net` would switch the runtime back
    // to the legacy model and drop the directional deny rules.
    let mut p = PermissionsOptions {
      allow_net_connect: Some(vec!["example.com".to_string()]),
      deny_net_listen: Some(vec!["0.0.0.0".to_string()]),
      ..Default::default()
    };
    apply_desktop_permission_defaults(&mut p);
    assert_eq!(p.allow_net, None);
    let mut connect = vec!["example.com".to_string()];
    connect.extend(strs(DESKTOP_LOOPBACK_HOSTS));
    assert_eq!(p.allow_net_connect, Some(connect));
    assert_eq!(p.allow_net_listen, Some(strs(DESKTOP_LOOPBACK_HOSTS)));
    assert_eq!(p.deny_net_listen, Some(vec!["0.0.0.0".to_string()]));
  }

  #[test]
  fn defaults_extend_existing_allowlist_without_duplicating() {
    let mut p = PermissionsOptions {
      allow_net: Some(vec![
        "example.com".to_string(),
        "127.0.0.1".to_string(), // already present — must not duplicate
      ]),
      allow_env: Some(vec!["MY_VAR".to_string()]),
      ..Default::default()
    };
    apply_desktop_permission_defaults(&mut p);

    let net = p.allow_net.unwrap();
    // Original entries preserved.
    assert!(net.contains(&"example.com".to_string()));
    // 127.0.0.1 still appears exactly once.
    assert_eq!(net.iter().filter(|s| *s == "127.0.0.1").count(), 1);
    // Missing loopback entries appended.
    assert!(net.contains(&"localhost".to_string()));
    assert!(net.contains(&"[::1]".to_string()));

    let env = p.allow_env.unwrap();
    assert!(env.contains(&"MY_VAR".to_string()));
    for key in DESKTOP_ENV_KEYS {
      assert!(env.contains(&key.to_string()), "missing {key}");
    }
  }

  #[test]
  fn defaults_preserve_allow_all_sentinel() {
    // `Some(vec![])` is the allow-all sentinel (-A / --allow-net with
    // no args). Narrowing it down to a specific allowlist would silently
    // break user code that depends on broader access — leave it alone.
    let mut p = PermissionsOptions {
      allow_net: Some(vec![]),
      allow_env: Some(vec![]),
      ..Default::default()
    };
    apply_desktop_permission_defaults(&mut p);
    assert_eq!(p.allow_net, Some(vec![]));
    assert_eq!(p.allow_env, Some(vec![]));
  }

  #[test]
  fn defaults_are_idempotent() {
    let mut p = PermissionsOptions::default();
    apply_desktop_permission_defaults(&mut p);
    let after_once = p.clone();
    apply_desktop_permission_defaults(&mut p);
    assert_eq!(p, after_once);
  }

  // --- unix:$DENO_DESKTOP_IPC (DENEXT.md item 619) ---

  #[test]
  fn desktop_app_ipc_namespace_per_os() {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::DesktopIpcNamespace;
    use super::desktop_app_ipc_namespace_for;
    let home = || Some(PathBuf::from("/home/u"));
    let no_env = |_: &str| None::<OsString>;
    assert_eq!(
      desktop_app_ipc_namespace_for("macos", "com.acme.notes", no_env, home()),
      Some(DesktopIpcNamespace::Folder(PathBuf::from(
        "/home/u/Library/Application Support/com.acme.notes/ipc"
      )))
    );
    assert_eq!(
      desktop_app_ipc_namespace_for("linux", "com.acme.notes", no_env, home()),
      Some(DesktopIpcNamespace::Folder(PathBuf::from(
        "/home/u/.local/share/com.acme.notes/ipc"
      )))
    );
    // the folder of the sanitized identifier, as denext's localIpcPath
    assert_eq!(
      desktop_app_ipc_namespace_for("linux", "Acme Notes", no_env, home()),
      Some(DesktopIpcNamespace::Folder(PathBuf::from(
        "/home/u/.local/share/Acme-Notes/ipc"
      )))
    );
    // Windows: the pipe prefix, the user token from USERPROFILE (the
    // vector `user_token_matches_denext_vectors` pins)
    let win_env = |name: &str| match name {
      "USERPROFILE" => Some(OsString::from(r"C:\Users\Alice")),
      "USERNAME" => Some(OsString::from("bob")),
      _ => None,
    };
    assert_eq!(
      desktop_app_ipc_namespace_for("windows", "com.acme.notes", win_env, None),
      Some(DesktopIpcNamespace::PipePrefix(
        r"\\.\pipe\com.acme.notes.9a57d239a892.".to_string()
      ))
    );
    // nothing to name: an identifier with no letter or digit, no home
    assert_eq!(
      desktop_app_ipc_namespace_for("linux", "...", no_env, home()),
      None
    );
    assert_eq!(
      desktop_app_ipc_namespace_for("linux", "com.acme.notes", no_env, None),
      None
    );
  }

  #[test]
  fn desktop_ipc_token_adds_the_folder_grants_on_unix() {
    use std::path::PathBuf;

    use super::DesktopIpcNamespace;
    use super::apply_desktop_ipc_token;
    let folder = DesktopIpcNamespace::Folder(PathBuf::from("/d/app/ipc"));
    let dirs = DesktopTokenDirs {
      ipc: Some(folder.clone()),
      ..Default::default()
    };
    // no entry: nothing changes, nothing to register
    let mut p = PermissionsOptions {
      allow_net_listen: Some(strs(&["unix:/x.sock"])),
      ..Default::default()
    };
    assert_eq!(apply_desktop_ipc_token(&mut p, &dirs), None);
    assert_eq!(p.allow_read, None);
    assert_eq!(p.allow_write, None);

    let mut p = PermissionsOptions {
      allow_net_connect: Some(strs(&["unix:$DENO_DESKTOP_IPC"])),
      allow_read: Some(strs(&["/etc"])),
      ..Default::default()
    };
    assert_eq!(apply_desktop_ipc_token(&mut p, &dirs), Some(folder.clone()));
    assert_eq!(p.allow_read, Some(strs(&["/etc", "/d/app/ipc"])));
    assert_eq!(p.allow_write, Some(strs(&["/d/app/ipc"])));
    // the net entry stays: the parser reads it as the registered namespace
    assert_eq!(p.allow_net_connect, Some(strs(&["unix:$DENO_DESKTOP_IPC"])));
    // idempotent, and an unscoped grant stays unscoped
    assert_eq!(apply_desktop_ipc_token(&mut p, &dirs), Some(folder.clone()));
    assert_eq!(p.allow_read, Some(strs(&["/etc", "/d/app/ipc"])));
    let mut p = PermissionsOptions {
      allow_net: Some(strs(&["unix:$DENO_DESKTOP_IPC"])),
      allow_read: Some(vec![]),
      allow_write: Some(vec![]),
      ..Default::default()
    };
    apply_desktop_ipc_token(&mut p, &dirs);
    assert_eq!(p.allow_read, Some(vec![]));
    assert_eq!(p.allow_write, Some(vec![]));
    // a denial alone registers nothing
    let mut p = PermissionsOptions {
      deny_net: Some(strs(&["unix:$DENO_DESKTOP_IPC"])),
      ..Default::default()
    };
    assert_eq!(apply_desktop_ipc_token(&mut p, &dirs), None);
  }

  #[test]
  fn desktop_ipc_token_on_windows_and_without_an_identifier() {
    use super::DesktopIpcNamespace;
    use super::apply_desktop_ipc_token;
    // Windows: no file grant (a pipe is no file)
    let pipe = DesktopIpcNamespace::PipePrefix(r"\\.\pipe\a.b.".to_string());
    let dirs = DesktopTokenDirs {
      ipc: Some(pipe.clone()),
      ..Default::default()
    };
    let mut p = PermissionsOptions {
      allow_net_listen: Some(strs(&["unix:$DENO_DESKTOP_IPC"])),
      ..Default::default()
    };
    assert_eq!(apply_desktop_ipc_token(&mut p, &dirs), Some(pipe));
    assert_eq!(p.allow_read, None);
    assert_eq!(p.allow_write, None);
    // no identifier: nothing registered, so the parser refuses the entry
    // and the app doesn't start
    let mut p = PermissionsOptions {
      allow_net_listen: Some(strs(&["unix:$DENO_DESKTOP_IPC"])),
      ..Default::default()
    };
    assert_eq!(
      apply_desktop_ipc_token(&mut p, &DesktopTokenDirs::default()),
      None
    );
    assert!(
      deno_runtime::deno_permissions::NetDescriptor::parse_for_list(
        "unix:$DENO_DESKTOP_IPC"
      )
      .is_err()
    );
    // the folder tokens leave it alone
    expand_desktop_path_tokens(
      &mut p,
      &DesktopTokenDirs::for_app(Some("com.acme.notes")),
    );
    assert_eq!(p.allow_net_listen, Some(strs(&["unix:$DENO_DESKTOP_IPC"])));
  }

  // --- grant_vfs_read_access ---

  #[test]
  fn vfs_grant_populates_empty_options() {
    let mut p = PermissionsOptions::default();
    grant_vfs_read_access(&mut p, std::path::Path::new("/data/vfs"));
    assert_eq!(p.allow_read, Some(vec!["/data/vfs".to_string()]));
    // Net / env / write must remain None.
    assert_eq!(p.allow_net, None);
    assert_eq!(p.allow_env, None);
    assert_eq!(p.allow_write, None);
  }

  #[test]
  fn vfs_grant_preserves_allow_all_sentinel() {
    // `Some(vec![])` means --allow-read with no args (allow-all). The
    // compiled binary should keep its broader privilege; narrowing it
    // to a single path here would silently break user code that reads
    // outside the VFS.
    let mut p = PermissionsOptions {
      allow_read: Some(vec![]),
      ..Default::default()
    };
    grant_vfs_read_access(&mut p, std::path::Path::new("/data/vfs"));
    assert_eq!(p.allow_read, Some(vec![]));
  }

  #[test]
  fn vfs_grant_extends_existing_allowlist() {
    let mut p = PermissionsOptions {
      allow_read: Some(vec!["/etc".to_string()]),
      ..Default::default()
    };
    grant_vfs_read_access(&mut p, std::path::Path::new("/data/vfs"));
    let v = p.allow_read.unwrap();
    assert!(
      v.contains(&"/etc".to_string()),
      "original entries preserved"
    );
    assert!(v.contains(&"/data/vfs".to_string()));
  }

  #[test]
  fn vfs_grant_is_idempotent() {
    let mut p = PermissionsOptions::default();
    grant_vfs_read_access(&mut p, std::path::Path::new("/data/vfs"));
    grant_vfs_read_access(&mut p, std::path::Path::new("/data/vfs"));
    // Same path twice must not duplicate.
    assert_eq!(p.allow_read, Some(vec!["/data/vfs".to_string()]));
  }

  #[test]
  fn vfs_grant_handles_path_with_unicode() {
    let mut p = PermissionsOptions::default();
    grant_vfs_read_access(&mut p, std::path::Path::new("/Users/café/My App"));
    assert_eq!(p.allow_read, Some(vec!["/Users/café/My App".to_string()]));
  }
}
