//! Minimal system panel: centered flush beneath the top bar, showing only
//! CPU, RAM, and temperature meters with no uptime or extra sections.

mod system;

use crabshell::prelude::*;

use crate::components::PanelShell;
use crate::ui::Panel;

const WIDTH: u32 = 440;

pub fn dashboard(cx: &Cx, output: &Output) {
  let shell = PanelShell {
    ..PanelShell::new(Panel::Dash, WIDTH)
  };
  shell.build(cx, output, move |cx, _shell| {
    system::section(cx, WIDTH as f32)
  });
}
