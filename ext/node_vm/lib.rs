// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![allow(
  clippy::too_many_arguments,
  reason = "op macro expansion causes issues"
)]

use deno_core::v8::ExternalReference;

pub mod v8;
pub mod vm;

pub use vm::ContextInitMode;
pub use vm::VM_CONTEXT_INDEX;
pub use vm::create_v8_context;
pub use vm::init_global_template;

/// Build host-defined options that mark a script as having been compiled
/// by `node:vm` (e.g. via `vm.Script`, `vm.runInThisContext`,
/// `vm.compileFunction`, `vm.SourceTextModule`) without an
/// `importModuleDynamically` callback. When V8 invokes the dynamic-import
/// host callback for such a script, the runtime rejects the import with
/// `ERR_VM_DYNAMIC_IMPORT_CALLBACK_MISSING`, matching Node.js. Without
/// this marker, sandboxed `vm` code could escape via `import()`.
pub fn create_vm_dynamic_import_missing_host_defined_options<'s>(
  scope: &mut deno_core::v8::PinScope<'s, '_>,
) -> deno_core::v8::Local<'s, deno_core::v8::Data> {
  deno_core::create_host_defined_options_with_kind(
    scope,
    deno_core::host_defined_options_kind::VM_DYNAMIC_IMPORT_MISSING,
  )
}

pub fn create_vm_dynamic_import_callback_host_defined_options<'s>(
  scope: &mut deno_core::v8::PinScope<'s, '_>,
  callback_key: deno_core::v8::Local<'s, deno_core::v8::Symbol>,
) -> deno_core::v8::Local<'s, deno_core::v8::Data> {
  deno_core::create_host_defined_options_with_kind_and_symbol(
    scope,
    deno_core::host_defined_options_kind::VM_DYNAMIC_IMPORT_CALLBACK,
    callback_key,
  )
}

deno_core::extension!(
  deno_node_vm,
  ops = [
    v8::op_v8_cached_data_version_tag,
    v8::op_v8_is_string_one_byte_representation,
    v8::op_v8_set_flags_from_string,
    v8::op_v8_get_heap_statistics,
    v8::op_v8_number_of_heap_spaces,
    v8::op_v8_force_gc,
    v8::op_v8_update_heap_space_statistics,
    v8::op_v8_get_heap_code_statistics,
    v8::op_v8_take_heap_snapshot,
    v8::op_v8_set_heap_snapshot_near_heap_limit,
    v8::op_v8_query_objects_count,
    v8::op_v8_get_wire_format_version,
    v8::op_v8_new_deserializer,
    v8::op_v8_new_serializer,
    v8::op_v8_read_double,
    v8::op_v8_read_header,
    v8::op_v8_read_raw_bytes,
    v8::op_v8_read_uint32,
    v8::op_v8_read_uint64,
    v8::op_v8_read_value,
    v8::op_v8_release_buffer,
    v8::op_v8_set_treat_array_buffer_views_as_host_objects,
    v8::op_v8_transfer_array_buffer,
    v8::op_v8_transfer_array_buffer_de,
    v8::op_v8_write_double,
    v8::op_v8_write_header,
    v8::op_v8_write_raw_bytes,
    v8::op_v8_write_uint32,
    v8::op_v8_write_uint64,
    v8::op_v8_write_value,
    v8::op_v8_gc_profiler_new,
    v8::op_v8_gc_profiler_start,
    v8::op_v8_gc_profiler_stop,
    vm::op_vm_create_script,
    vm::op_vm_create_context,
    vm::op_vm_create_context_without_contextify,
    vm::op_vm_script_run_in_context,
    vm::op_vm_is_context,
    vm::op_vm_compile_function,
    vm::op_vm_script_get_source_map_url,
    vm::op_vm_script_create_cached_data,
    vm::op_node_compile_cjs_function,
    vm::op_node_create_function_code_cache,
    vm::op_vm_dynamic_import_dispatcher_register,
    vm::op_vm_module_create_source_text_module,
    vm::op_vm_module_create_synthetic_module,
    vm::op_vm_module_set_synthetic_export,
    vm::op_vm_module_link,
    vm::op_vm_module_instantiate,
    vm::op_vm_module_evaluate,
    vm::op_vm_module_get_status,
    vm::op_vm_module_get_namespace,
    vm::op_vm_module_get_exception,
    vm::op_vm_module_get_module_requests,
    vm::op_vm_module_get_identifier,
    vm::op_vm_module_create_cached_data,
    vm::op_vm_module_has_async_graph,
    vm::op_vm_module_has_top_level_await,
    vm::op_vm_measure_memory,
  ],
  customizer = |ext: &mut deno_core::Extension| {
    let external_references = [
      vm::QUERY_MAP_FN.with(|query| ExternalReference {
        named_query: *query,
      }),
      vm::GETTER_MAP_FN.with(|getter| ExternalReference {
        named_getter: *getter,
      }),
      vm::SETTER_MAP_FN.with(|setter| ExternalReference {
        named_setter: *setter,
      }),
      vm::DESCRIPTOR_MAP_FN.with(|descriptor| ExternalReference {
        named_getter: *descriptor,
      }),
      vm::DELETER_MAP_FN.with(|deleter| ExternalReference {
        named_deleter: *deleter,
      }),
      vm::ENUMERATOR_MAP_FN.with(|enumerator| ExternalReference {
        enumerator: *enumerator,
      }),
      vm::DEFINER_MAP_FN.with(|definer| ExternalReference {
        named_definer: *definer,
      }),
      vm::INDEXED_QUERY_MAP_FN.with(|query| ExternalReference {
        indexed_query: *query,
      }),
      vm::INDEXED_GETTER_MAP_FN.with(|getter| ExternalReference {
        indexed_getter: *getter,
      }),
      vm::INDEXED_SETTER_MAP_FN.with(|setter| ExternalReference {
        indexed_setter: *setter,
      }),
      vm::INDEXED_DESCRIPTOR_MAP_FN.with(|descriptor| ExternalReference {
        indexed_getter: *descriptor,
      }),
      vm::INDEXED_DELETER_MAP_FN.with(|deleter| ExternalReference {
        indexed_deleter: *deleter,
      }),
      vm::INDEXED_DEFINER_MAP_FN.with(|definer| ExternalReference {
        indexed_definer: *definer,
      }),
      vm::INDEXED_ENUMERATOR_MAP_FN.with(|enumerator| ExternalReference {
        enumerator: *enumerator,
      }),
    ];

    ext.external_references.to_mut().extend(external_references);
  },
);
