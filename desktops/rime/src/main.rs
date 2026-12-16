//! Rime: frosted-glass floating islands desktop shell for Hyprland and Sway.
//! Started by the compositor via `crabshell run`.

#![allow(
  clippy::type_complexity,
  reason = "builders keep shared closures as Rc<dyn Fn> fields"
)]

mod bar;
mod catcher;
mod components;
mod ipc;
mod panels;
mod services;
mod theme;
mod ui;

use crabshell::prelude::*;

/// The root context, for work that must outlive the panel that started it.
pub struct Root(pub Cx);

fn main() {
  crabshell::run(|cx| {
    cx.set_text_hinting(TextHinting::Normal);
    cx.set_subpixel_order(SubpixelOrder::Auto);
    cx.provide(Root(cx.clone()));
    theme::Theme::provide(cx);
    ui::Ui::provide(cx);
    services::Services::provide(cx);
    ipc::register(cx);
    panels::polkit::provide(cx);
    panels::bt_agent::provide(cx);
    panels::switcher::provide(cx);
    panels::osd::provide(cx);
    panels::lock::lock(cx);
    cx.per_output(|cx, output| {
      let panels = components::Panels::new(cx);
      catcher::catcher(cx, output, panels);
      panels::dash::dashboard(cx, output, panels);
      panels::cc::control_center(cx, output, panels);
      panels::notif_center::notif_center(cx, output, panels);
      panels::launcher::launcher(cx, output, panels);
      panels::picker::picker(cx, output);
      panels::switcher::switcher(cx, output);
      panels::polkit::polkit(cx, output);
      panels::bt_agent::bt_agent(cx, output);
      vec![
        services::walls::background(cx, output),
        bar::bar(cx, output),
        panels::toasts::toasts(cx, output),
        panels::osd::osd(cx, output),
      ]
    });
  });
}
