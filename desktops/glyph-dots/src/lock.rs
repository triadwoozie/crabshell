//! The lock screen: one surface per output, the time on the big dot matrix,
//! the date, and the password as a row of dots. PAM's "crabshell" service
//! checks it. `lock lock`, the power menu and the machine going to sleep
//! lock it; nothing over IPC unlocks it.

use crate::dots::{self, COLS, RIPPLE_MS};
use crate::theme::*;
use crate::wallpaper::{WALLS, find, saved};
use crabshell::prelude::*;
use std::rc::Rc;

const PITCH: f32 = 22.0;
const DOT: f32 = 19.0;
pub const FIELD_W: f32 = 340.0;

/// Whether the session is locked. A shell that crashed or reloaded while
/// locked locks again, and a reboot starts unlocked.
pub fn locked(cx: &Cx) -> Signal<bool> {
  cx.runtime_state("locked", false)
}

pub fn lock(cx: &Cx, locked: Signal<bool>) {
  let pam = cx.pam("crabshell");
  let state = pam.state();
  let entry = cx.signal(String::new());
  let notice = cx.signal(String::new());
  let asking = cx.memo(move || matches!(state.get(), PamState::Asking { .. }));
  cx.effect(move || match state.get() {
    // Not the password, which `check` answers: a one-time code, say.
    PamState::Asking { message, .. } => {
      entry.set(String::new());
      notice.set(message.trim().to_uppercase());
    }
    PamState::Busy => notice.set(String::new()),
    PamState::Done(result) => {
      entry.set(String::new());
      match result {
        PamResult::Success => {
          notice.set(String::new());
          locked.set(false);
        }
        PamResult::Failure => notice.set("WRONG PASSWORD".into()),
        _ => notice.set("COULDN'T CHECK THE PASSWORD".into()),
      }
    }
    _ => {}
  });
  // Each lock starts clean.
  {
    let pam = pam.clone();
    cx.effect(move || {
      if locked.get() {
        untrack(|| {
          if matches!(state.get(), PamState::Asking { .. } | PamState::Busy) {
            pam.abort();
          }
          entry.set(String::new());
          notice.set(String::new());
        });
      }
    });
  }
  // Typing again clears what went wrong, but not a question.
  cx.effect(move || {
    if !entry.with(String::is_empty) && !asking.get_untracked() {
      untrack(|| notice.set(String::new()));
    }
  });
  let accept = Rc::new(move |text: &str| match state.get_untracked() {
    _ if text.is_empty() => {}
    PamState::Asking { .. } => {
      pam.respond(text);
      entry.set(String::new());
    }
    PamState::Busy => {}
    _ => {
      pam.check(text);
      entry.set(String::new());
    }
  });

  let logind = cx.logind();
  let sleeping = logind.preparing_for_sleep();
  cx.effect(move || {
    if sleeping.get() {
      locked.set(true);
    }
  });
  let refused = cx.signal(false);
  let shown = cx.session_lock(
    SessionLock::new()
      .locked(move || locked.get())
      .refused(refused)
      .style(Style::new().background(BLACK))
      .surface(move |cx, o| {
        let accept = Rc::clone(&accept);
        view(cx, o, entry, notice, asking, move |text| accept(text))
      }),
  );
  // Sleep waits until the lock shows, or the compositor refused it.
  logind.delay_sleep_until(move || shown.get() || refused.get());
  cx.effect(move || {
    if refused.get() {
      locked.set(false);
    }
  });
  cx.ipc("lock", "lock", move |_| {
    locked.set(true);
    Ok(String::new())
  });
}

fn view(
  cx: &Cx,
  o: &Output,
  entry: Signal<String>,
  notice: Signal<String>,
  asking: Memo<bool>,
  accept: impl Fn(&str) + 'static,
) -> Stack {
  let screen = crate::screen(cx, o);
  let now = cx.clock(Precision::Minute);
  let digits = cx.memo(move || now.get().strftime("%H%M").to_string());
  let wall = saved(cx);
  let clock = dots::matrix(
    move || {
      let g = dots::grid(&digits.get());
      (g, g)
    },
    || RIPPLE_MS,
    0..COLS,
    PITCH,
    DOT,
  );
  let field = secret(
    cx,
    entry,
    move || !asking.get() && notice.with(|n| !n.is_empty()),
    accept,
  );
  let content = Column::new()
    .align(Align::Center)
    .gap(0)
    .style(move || Style::new().width(screen.get().0).height(screen.get().1))
    .child(Spacer::new())
    .child(clock)
    .child(
      Text::new(move || now.get().strftime("%A · %-d %B").to_string().to_uppercase()).style(
        Style::new()
          .font(caps(15.0, 4.0))
          .color(MUTED)
          .padding_top(34),
      ),
    )
    .child(Spacer::new())
    .child(icon("system-lock-screen-symbolic", 18, MUTED).style(Style::new().padding_bottom(16)))
    .child(field)
    .child(Text::new(move || notice.get()).style(move || {
      Style::new()
        .font(caps(11.0, 2.2))
        .color(if asking.get() { INK } else { RED })
        .height(18.0)
        .padding_top(14)
    }))
    .child(Row::new().style(Style::new().height(140.0)));
  let (w, h) = (move || screen.get().0, move || screen.get().1);
  Stack::new()
    .style(move || Style::new().width(w()).height(h()).clip(true))
    .child(
      Image::from_source(move || Some(IconSource::Bytes(WALLS[find(&wall.get())].1)))
        .fit(Fit::Cover)
        .width(move || w() as u32)
        .height(move || h() as u32)
        .style(Style::new().opacity(0.35)),
    )
    .child(content)
}

/// A password field drawn as dots, one per character typed. Keys go to a
/// field nobody sees, which takes the keyboard focus; `wrong` rings it red.
pub fn secret(
  cx: &Cx,
  entry: Signal<String>,
  wrong: impl Fn() -> bool + 'static,
  accept: impl Fn(&str) + 'static,
) -> Stack {
  let count = cx.memo(move || entry.with(|t| t.chars().count()));
  // The password as dots, at most as many as fit the field.
  let typed = Canvas::new(move |pen| {
    let size = pen.size();
    let fit = ((size.width - 8.0) / 16.0) as usize;
    let n = count.get().min(fit);
    let x0 = (size.width - (n as f32 - 1.0) * 16.0) / 2.0;
    for i in 0..n {
      let at = Point::new(x0 + i as f32 * 16.0, size.height / 2.0);
      pen.fill(&Path::circle(at, 4.5), INK);
    }
  })
  .style(Style::new().left(0.0).top(0.0).width(FIELD_W).height(52.0));
  Stack::new()
    .style(move || {
      Style::new()
        .width(FIELD_W)
        .height(52.0)
        .radius(26.0)
        .background(CARD)
        .border(1.0, if wrong() { RED } else { LINE })
        .transition(FADE)
    })
    .child(
      Row::new()
        .justify(Justify::Center)
        .align(Align::Center)
        .style(Style::new().left(0.0).top(0.0).width(FIELD_W).height(52.0))
        .visible(move || count.get() == 0)
        .child(Text::new("PASSWORD").style(LABEL.color(FAINT))),
    )
    .child(typed)
    // Keys go to a field nobody sees; the dots show what it holds.
    .child(
      TextInput::new(entry)
        .password(true)
        .max_length(Some(256))
        .focus(true)
        .on_accept(move |_, text| accept(text))
        .style(
          Style::new()
            .left(0.0)
            .top(0.0)
            .width(1.0)
            .height(1.0)
            .opacity(0.0),
        ),
    )
}
