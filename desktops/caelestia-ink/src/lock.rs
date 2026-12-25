//! The lock screen: one session-lock surface per output, drawn on the CPU,
//! with the wallpaper under a paper wash and a card holding the time, the
//! date and the password pill. `lock lock`, the session menu and the
//! control center lock; the machine locks before it sleeps. A right
//! password, checked by PAM, is the only way out.

use crate::dashboard::seal;
use crate::shape::RADIUS;
use crate::theme::*;
use crate::{State, wallpaper};
use crabshell::prelude::*;
use std::rc::Rc;

/// The PAM service, `/etc/pam.d/crabshell` from `sudo crabshell setup lock`.
const SERVICE: &str = "crabshell";
const FIELD_W: f32 = 320.0;
const FIELD_H: f32 = 44.0;

/// Whether the session is locked. A shell that restarts or crashes while
/// locked locks again, and a reboot starts unlocked.
pub fn locked(cx: &Cx) -> Signal<bool> {
  cx.runtime_state("locked", false)
}

pub fn lock_screen(cx: &Cx, s: State) {
  let pam = cx.pam(SERVICE);
  let state = pam.state();
  let entry = cx.signal(String::new());
  let notice = cx.signal(String::new());
  cx.effect(move || {
    let state = state.get();
    if let Some(text) = notice_for(&state) {
      entry.set(String::new());
      notice.set(text);
    }
    if state == PamState::Done(PamResult::Success) {
      s.locked.set(false);
    }
  });
  let accept = Rc::new(move |text: &str| match state.get_untracked() {
    PamState::Asking { .. } => {
      pam.respond(text);
      entry.set(String::new());
    }
    PamState::Busy => {}
    _ if text.is_empty() => {}
    _ => {
      pam.check(text);
      entry.set(String::new());
    }
  });
  // Typing again clears what went wrong.
  cx.effect(move || {
    if entry.with(|e| !e.is_empty()) {
      untrack(|| notice.set(String::new()));
    }
  });

  let logind = cx.logind();
  let sleeping = logind.preparing_for_sleep();
  cx.effect(move || {
    if sleeping.get() {
      s.locked.set(true);
    }
  });
  let refused = cx.signal(false);
  let shown = cx.session_lock(
    SessionLock::new()
      .locked(move || s.locked.get())
      .refused(refused)
      .renderer(RenderBackend::Cpu)
      .style(ROOT.background(SURFACE))
      .surface(move |cx, o| view(cx, o, s, entry, notice, accept.clone())),
  );
  // Sleep waits until the lock shows, or the compositor refused it.
  logind.delay_sleep_until(move || shown.get() || refused.get());
  cx.effect(move || {
    if refused.get() {
      s.locked.set(false);
    }
  });
}

/// What the card says once `state` needs an answer or has a result, and
/// `None` while PAM works.
fn notice_for(state: &PamState) -> Option<String> {
  match state {
    // Another question than the password's, such as a one-time code.
    PamState::Asking { message, .. } => Some(message.clone()),
    PamState::Done(PamResult::Success) => Some(String::new()),
    PamState::Done(PamResult::Failure) => Some("Wrong password, try again".into()),
    PamState::Done(PamResult::Error { message, .. }) => Some(message.clone()),
    PamState::Done(_) => Some("Authentication failed".into()),
    _ => None,
  }
}

fn view(
  cx: &Cx,
  o: &Output,
  s: State,
  entry: Signal<String>,
  notice: Signal<String>,
  accept: Rc<dyn Fn(&str)>,
) -> Stack {
  let size = crate::output_size(cx, o);
  let now = cx.clock(Precision::Minute);
  let full = move || {
    let (w, h) = size.get();
    Style::new().left(0.0).top(0.0).width(w).height(h)
  };
  let wall = Image::from_source(move || {
    let i = wallpaper::find(&s.wall.get());
    Some(IconSource::Bytes(wallpaper::WALLS[i].bytes))
  })
  .width(move || size.get().0 as u32)
  .height(move || size.get().1 as u32)
  .fit(Fit::Cover)
  .style(full);
  let wash = Row::new().style(move || full().background(SURFACE.with_alpha(0.45)));

  let field = Row::new()
    .align(Align::Center)
    .gap(10)
    .padding(0, 16)
    .style(
      Style::new()
        .width(FIELD_W)
        .height(FIELD_H)
        .radius(FIELD_H / 2.0)
        .background(CARD),
    )
    .child(icon("system-lock-screen-symbolic", 18, MUTED))
    .child(
      TextInput::new(entry)
        .password(true)
        .max_length(Some(256))
        .placeholder("Password")
        .focus(true)
        .on_accept(move |_, text| accept(text))
        .style(Style::new().grow(1.0).font(sans(15.0)).color(INK)),
    );
  let card = Column::new()
    .align(Align::Center)
    .gap(14)
    .padding(32, 40)
    .style(
      Style::new()
        .background(SURFACE)
        .radius(RADIUS)
        .shadow(Shadow::new(0.0, 8.0, 32.0, INK.with_alpha(0.16))),
    )
    .child(seal("静", 44.0))
    .child(
      Text::new(move || now.get().strftime("%H:%M").to_string()).style(
        Style::new()
          .font(mono(76.0).features(&[FontFeature::TABULAR_NUMBERS]))
          .color(INK),
      ),
    )
    .child(
      Text::new(move || now.get().strftime("%A, %-d %B").to_string()).style(LABEL.color(MUTED)),
    )
    .child(Row::new().style(Style::new().height(6.0)))
    .child(field)
    .child(
      Text::new(move || notice.get())
        .style(CAPTION.color(ACCENT).height(18.0))
        .max_lines(1),
    );
  Stack::new()
    .style(move || {
      let (w, h) = size.get();
      Style::new().width(w).height(h)
    })
    .child(wall)
    .child(wash)
    .child(
      Column::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(full)
        .child(card),
    )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_later_question_and_each_result_show_and_working_shows_nothing() {
    let question = PamState::Asking {
      message: "One-time code:".into(),
      visible: true,
    };
    assert_eq!(notice_for(&question).as_deref(), Some("One-time code:"));
    let done = |result| notice_for(&PamState::Done(result));
    assert_eq!(
      done(PamResult::Failure).as_deref(),
      Some("Wrong password, try again")
    );
    assert_eq!(done(PamResult::Success).as_deref(), Some(""));
    assert_eq!(notice_for(&PamState::Busy), None);
    assert_eq!(notice_for(&PamState::Idle), None);
  }
}
