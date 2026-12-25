//! The lock screen: the desktop with an "Enter Password" dialog on every monitor. The
//! password is checked with PAM's `crabshell` service, and it locks before the machine
//! sleeps. `crabshell ipc lock lock` locks; nothing over IPC unlocks.

use std::rc::Rc;

use crabshell::prelude::*;

use crate::theme::{self, BIG, Bevel, TEAL, UI};
use crate::{Ui, WALLPAPER, frame, icons};

/// Where `locked` is kept, so a shell that crashes or reloads while locked locks again,
/// and a reboot starts unlocked.
pub fn locked_signal(cx: &Cx) -> Signal<bool> {
  cx.runtime_state("locked", false)
}

pub fn setup(cx: &Cx, ui: Ui) {
  let pam = cx.pam("crabshell");
  let state = pam.state();
  // One password field's text, shared by every monitor's dialog.
  let entry = cx.signal(String::new());
  let notice = cx.signal(String::new());
  cx.effect(move || match state.get() {
    // Another question than the password's, such as a one-time code.
    PamState::Asking { message, .. } => {
      entry.set(String::new());
      notice.set(message);
    }
    PamState::Done(result) => {
      entry.set(String::new());
      match result {
        PamResult::Success => {
          notice.set(String::new());
          ui.locked.set(false);
        }
        PamResult::Failure => notice.set("The password is incorrect. Try again.".into()),
        PamResult::Error { message, .. } => notice.set(message),
        _ => notice.set("Authentication failed.".into()),
      }
    }
    _ => {}
  });
  let accept = Rc::new(move || match state.get_untracked() {
    PamState::Asking { .. } => {
      pam.respond(entry.get_untracked());
      entry.set(String::new());
    }
    PamState::Busy => {}
    _ => {
      pam.check(entry.get_untracked());
      entry.set(String::new());
    }
  });
  // Lock as the machine goes to sleep; logind waits until the lock shows.
  let logind = cx.logind();
  let sleeping = logind.preparing_for_sleep();
  cx.effect(move || {
    if sleeping.get() {
      ui.locked.set(true);
    }
  });
  let refused = cx.signal(false);
  let shown = cx.session_lock(
    SessionLock::new()
      .locked(move || ui.locked.get())
      .refused(refused)
      .style(Style::new().background(TEAL))
      .surface(move |cx, output| screen(cx, output, ui, entry, notice, accept.clone())),
  );
  logind.delay_sleep_until(move || shown.get() || refused.get());
  cx.ipc("lock", "lock", move |_| {
    ui.locked.set(true);
    Ok(String::new())
  });
}

/// One monitor: the desktop picture, or the teal, under the dialog.
fn screen(
  cx: &Cx,
  output: &Output,
  ui: Ui,
  entry: Signal<String>,
  notice: Signal<String>,
  accept: Rc<dyn Fn()>,
) -> Stack {
  let info = cx.output_info(output.name());
  let size = move || info.with(|o| o.as_ref().map_or((0, 0), |o| (o.width, o.height)));
  let picture = move || ui.prefs.with(|p| p.desktop != "teal");
  Stack::new()
    .child(
      Image::from_source(IconSource::Bytes(WALLPAPER))
        .width(move || size().0)
        .height(move || size().1)
        .fit(Fit::Cover)
        .visible(picture),
    )
    .child(
      Column::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(move || {
          let (w, h) = size();
          Style::new().width(w as f32).height(h as f32)
        })
        .child(dialog(cx, ui, entry, notice, accept)),
    )
}

fn dialog(
  cx: &Cx,
  ui: Ui,
  entry: Signal<String>,
  notice: Signal<String>,
  accept: Rc<dyn Fn()>,
) -> Column {
  let pal = move || ui.pal();
  let clock = cx.clock(Precision::Minute);
  let user = std::env::var("USER").unwrap_or_default();
  let ok = accept.clone();
  let label = |text: &'static str| Text::new(text).style(Style::new().width(90.0));
  let form = Column::new()
    .gap(8)
    .child(
      Row::new()
        .align(Align::End)
        .gap(10)
        .child(
          Text::new(move || clock.get().strftime("%H:%M").to_string())
            .style(Style::new().font(BIG)),
        )
        .child(
          Text::new(move || clock.get().strftime("%A, %B %-d, %Y").to_string())
            .style(Style::new().padding_bottom(5)),
        ),
    )
    .child(Text::new(
      "This computer is locked. Type your password to unlock it.",
    ))
    .child(
      Row::new()
        .align(Align::Center)
        .child(label("User name:"))
        .child(theme::bevel(
          pal,
          || Bevel::Sunken,
          move || pal().face,
          (3, 4),
          Text::new(user).style(Style::new().width(220.0)),
        )),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .child(label("Password:"))
        .child(theme::field(
          pal,
          TextInput::new(entry)
            .password(true)
            .max_length(Some(256))
            .focus(true)
            .on_accept(move |_, _| accept()),
          220.0,
        )),
    )
    .child(
      Text::new(move || notice.get())
        .style(move || Style::new().color(Color::hex("#c00000")))
        .visible(move || notice.with(|n| !n.is_empty())),
    )
    .child(
      Row::new().justify(Justify::End).child(
        theme::button(cx, pal, "OK", true)
          .accessible_name("Unlock")
          .on_click(move |_| ok()),
      ),
    );
  let body = Row::new()
    .gap(14)
    .padding(14, 14)
    .align(Align::Start)
    .child(icons::icon("key", 2))
    .child(form);
  Column::new()
    .style(move || Style::new().font(UI).color(pal().text))
    .child(frame::panel(
      ui,
      frame::title_bar("key", "Enter Password", ui, Row::new()),
      body,
    ))
}
