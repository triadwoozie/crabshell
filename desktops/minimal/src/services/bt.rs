use crabshell::prelude::*;

#[derive(Clone, Copy)]
pub struct Bt {
  adapters: ReadSignal<Vec<BluetoothAdapter>>,
  pub available: Memo<bool>,
  pub enabled: Memo<bool>,
}

impl Bt {
  pub fn new(cx: &Cx) -> Bt {
    let adapters = cx.bluetooth().adapters();
    let enabled = cx.memo(move || adapters.with(|a| a.first().is_some_and(|a| a.powered)));
    Bt {
      adapters,
      available: cx.memo(move || adapters.with(|a| !a.is_empty())),
      enabled,
    }
  }

  pub fn set_enabled(self, cx: &Cx, on: bool) {
    if let Some(path) = self
      .adapters
      .with_untracked(|a| a.first().map(|a| a.path.clone()))
    {
      cx.bluetooth().set_powered(&path, on);
    }
  }
}
