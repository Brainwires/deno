// Copyright 2026 the Denext authors. MIT license.

#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]

use std::borrow::Cow;
use std::sync::Arc;

use deno_core::OpState;
use deno_core::op2;
use deno_desktop_api::DesktopApi;
use deno_desktop_api::check_baked_or_sys;
pub use deno_desktop_api::windows_visibility;
use deno_error::JsErrorBox;

pub mod system_stats;

/// The `Deno.desktop.systemStats` sampling gate: the baked `systemStats`
/// capability, else unscoped `--allow-sys`. No other permission: the
/// sampling is native code inside the runtime (no file reads under
/// `--allow-read`, no subprocess, no FFI).
fn check_system_stats(state: &OpState) -> Result<(), deno_error::JsErrorBox> {
  check_baked_or_sys(
    state,
    "systemStats",
    |c| c.system_stats,
    "Deno.desktop.systemStats",
  )
}

/// A `Deno.desktop.systemStats` sampler: its previous CPU snapshot (and, on
/// Windows, its PDH query). Shared with the blocking task that samples.
struct SystemStatsSamplerResource(
  Arc<std::sync::Mutex<system_stats::Sampler>>,
);

impl deno_core::Resource for SystemStatsSamplerResource {
  fn name(&self) -> Cow<'_, str> {
    "desktopSystemStatsSampler".into()
  }
}

/// `Deno.desktop.systemStats.supported`: whether this runtime samples on
/// this OS.
#[op2(fast)]
fn op_desktop_system_stats_supported() -> bool {
  system_stats::SUPPORTED
}

/// `Deno.desktop.systemStats.createSampler()`. Opens nothing of the OS's
/// (the first sample does); needs no permission.
#[op2(fast)]
#[smi]
fn op_desktop_system_stats_open(state: &mut OpState) -> deno_core::ResourceId {
  state
    .resource_table
    .add(SystemStatsSamplerResource(Default::default()))
}

/// `SystemStatsSampler.close()`.
#[op2(fast)]
fn op_desktop_system_stats_close(
  state: &mut OpState,
  #[smi] rid: deno_core::ResourceId,
) -> Result<(), JsErrorBox> {
  state
    .resource_table
    .take::<SystemStatsSamplerResource>(rid)
    .map(drop)
    .map_err(JsErrorBox::from_err)
}

/// The sampling gate on its own, so `onStats` refuses when subscribing
/// rather than on every tick.
#[op2(fast)]
fn op_desktop_system_stats_check(state: &OpState) -> Result<(), JsErrorBox> {
  check_system_stats(state)
}

/// `SystemStatsSampler.stats()` and each `onStats` tick: one sample, on the
/// blocking pool (the first sample of a sampler sleeps between its two
/// snapshots). With `only_if_visible` (a tick), `null` without sampling
/// while every app window is hidden.
#[op2]
#[serde]
async fn op_desktop_system_stats(
  state: std::rc::Rc<std::cell::RefCell<OpState>>,
  #[smi] rid: deno_core::ResourceId,
  per_core: bool,
  only_if_visible: bool,
) -> Result<Option<system_stats::SystemStats>, JsErrorBox> {
  let (sampler, api) = {
    let s = state.borrow();
    check_system_stats(&s)?;
    let sampler = s
      .resource_table
      .get::<SystemStatsSamplerResource>(rid)
      .map_err(JsErrorBox::from_err)?;
    (
      sampler.0.clone(),
      s.try_borrow::<Arc<dyn DesktopApi>>().cloned(),
    )
  };
  if only_if_visible
    && api.is_some_and(|api| api.any_window_visible() == Some(false))
  {
    return Ok(None);
  }
  let stats = deno_core::unsync::spawn_blocking(move || {
    sampler
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .sample(per_core)
  })
  .await
  .map_err(|_| JsErrorBox::generic("sampling the system stats failed"))?;
  Ok(Some(stats))
}



deno_core::extension!(
  deno_desktop_system_stats,
  ops = [
    op_desktop_system_stats_supported,
    op_desktop_system_stats_open,
    op_desktop_system_stats_close,
    op_desktop_system_stats_check,
    op_desktop_system_stats,
  ],
);

#[cfg(test)]
mod tests {
  use super::*;

  fn baked_capability_state(
    allow_sys: bool,
    baked: Option<deno_desktop_api::DesktopBakedCapabilities>,
  ) -> deno_core::OpState {
    use deno_permissions::Permissions;
    use deno_permissions::PermissionsContainer;
    use deno_permissions::PermissionsOptions;
    use deno_permissions::RuntimePermissionDescriptorParser;

    let parser =
      RuntimePermissionDescriptorParser::new(sys_traits::impls::RealSys);
    let perms = Permissions::from_options(
      &parser,
      &PermissionsOptions {
        allow_sys: allow_sys.then(Vec::new),
        ..Default::default()
      },
    )
    .unwrap();
    let mut state = deno_core::OpState::new(None);
    state.put(PermissionsContainer::new(Arc::new(parser), perms));
    if let Some(baked) = baked {
      state.put(baked);
    }
    state
  }

  #[test]
  fn windows_visibility_pauses_only_when_every_open_window_is_hidden() {
    // A tray-only app (no window) keeps sampling.
    assert!(windows_visibility([]));
    assert!(windows_visibility([true]));
    assert!(windows_visibility([false, true]));
    assert!(!windows_visibility([false]));
    assert!(!windows_visibility([false, false]));
  }

  #[test]
  fn system_stats_gate_takes_the_baked_capability_or_allow_sys() {
    use deno_desktop_api::DesktopBakedCapabilities;
    use deno_error::JsErrorClass;

    let system_stats = DesktopBakedCapabilities {
      system_stats: true,
      ..Default::default()
    };
    let other = DesktopBakedCapabilities {
      secure_store: true,
      ..Default::default()
    };
    assert!(
      check_system_stats(&baked_capability_state(false, Some(system_stats)))
        .is_ok()
    );
    assert!(check_system_stats(&baked_capability_state(true, None)).is_ok());
    for state in [
      baked_capability_state(false, None),
      baked_capability_state(false, Some(other)),
    ] {
      let err = check_system_stats(&state).unwrap_err();
      assert_eq!(err.get_class(), "NotCapable");
      let message = err.get_message();
      assert!(
        message.contains("desktop.capabilities.systemStats"),
        "{message}"
      );
      assert!(message.contains("--allow-sys"), "{message}");
    }
  }
}
