//! The power profile on laptops, from `power-profiles-daemon`, which is only
//! asked when the machine is a laptop.

use crabshell::prelude::*;

use crate::services::session::run_hook;
use crate::settings;

#[derive(Clone, Copy)]
pub struct Power {
  pub available: Memo<bool>,
  pub active: Memo<Option<PowerProfile>>,
  pub profiles: Memo<Vec<PowerProfile>>,
}

/// Orders available profiles consistently: Battery Saver, Balanced, Performance.
pub fn ordered_profiles(raw: &[PowerProfile]) -> Vec<PowerProfile> {
  [
    PowerProfile::PowerSaver,
    PowerProfile::Balanced,
    PowerProfile::Performance,
  ]
  .into_iter()
  .filter(|p| raw.contains(p))
  .collect()
}

/// What `settings::ON_POWER_PROFILE` gets.
pub fn name_of(profile: PowerProfile) -> &'static str {
  match profile {
    PowerProfile::PowerSaver => "power-saver",
    PowerProfile::Performance => "performance",
    _ => "balanced",
  }
}

/// Compact TUI label for Minimal's Control Center row.
pub fn label_for(profile: PowerProfile) -> &'static str {
  match profile {
    PowerProfile::PowerSaver => "SAVER",
    PowerProfile::Balanced => "BAL",
    PowerProfile::Performance => "PERF",
    _ => "AUTO",
  }
}

impl Power {
  pub fn new(cx: &Cx) -> Power {
    let info = cx.system_info();
    let is_laptop = cx.memo(move || info.with(|i| i.is_laptop));
    let active_sig: Signal<Option<ReadSignal<Option<PowerProfile>>>> = cx.signal(None);
    let avail_sig: Signal<Option<ReadSignal<Vec<PowerProfile>>>> = cx.signal(None);
    let shell = cx.clone();
    cx.effect(move || {
      if is_laptop.get() && active_sig.with_untracked(Option::is_none) {
        let pp = shell.power_profiles();
        active_sig.set(Some(pp.active()));
        avail_sig.set(Some(pp.available()));
      }
    });

    let profiles = cx.memo(move || {
      avail_sig
        .get()
        .map_or_else(Vec::new, |sig| sig.with(|all| ordered_profiles(all)))
    });
    let available = cx.memo(move || is_laptop.get() && !profiles.with(Vec::is_empty));
    let active = cx.memo(move || active_sig.get().and_then(|sig| sig.get()));

    cx.on_change(
      move || active.get(),
      |cx, profile| run_hook(cx, settings::ON_POWER_PROFILE, name_of(*profile)),
    );

    Power {
      available,
      active,
      profiles,
    }
  }

  pub fn set(self, cx: &Cx, profile: PowerProfile) {
    cx.power_profiles().set(profile);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn orders_available_profiles() {
    let raw = vec![
      PowerProfile::Performance,
      PowerProfile::Balanced,
      PowerProfile::PowerSaver,
    ];
    assert_eq!(
      ordered_profiles(&raw),
      vec![
        PowerProfile::PowerSaver,
        PowerProfile::Balanced,
        PowerProfile::Performance,
      ]
    );
  }
}
