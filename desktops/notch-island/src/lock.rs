//! The lock screen: the wallpaper, blurred and dimmed, the date over a large
//! time, and the island at the top holding the password. `lock lock`, the
//! Lock button and the machine going to sleep lock it; only the right
//! password unlocks it.

use std::rc::Rc;

use crate::notch::{self, Shape};
use crate::theme::*;
use crate::wallpaper::catalog::ALL;
use crate::{Mode, State};
use crabshell::prelude::*;

/// The island while locked.
const ISLAND: (f32, f32) = (340.0, 52.0);
const ISLAND_R: f32 = 24.0;

/// Shared by the surfaces on every output.
#[derive(Clone, Copy)]
struct Lock {
  text: Signal<String>,
  busy: Signal<bool>,
  /// What the empty field says: what went wrong, or PAM's question.
  notice: Signal<Option<String>>,
  /// Bumped on a wrong password, to shake the island.
  shakes: Signal<u32>,
}

/// The signal that locks the screen while true. A shell that reloads or
/// crashes while locked locks again, and a reboot starts unlocked.
pub fn locked(cx: &Cx) -> Signal<bool> {
  cx.runtime_state("locked", false)
}

pub fn setup(cx: &Cx, s: State) {
  let pam = cx.pam("crabshell");
  let state = pam.state();
  let lock = Lock {
    text: cx.signal(String::new()),
    busy: cx.signal(false),
    notice: cx.signal(None),
    shakes: cx.signal(0),
  };
  let fail = move |message: String| {
    lock.notice.set(Some(message));
    lock.shakes.update(|n| *n += 1);
  };
  cx.effect(move || match state.get() {
    // Another question than the password's, such as a one-time code.
    PamState::Asking { message, .. } => {
      lock.busy.set(false);
      lock.text.set(String::new());
      lock.notice.set(Some(message));
    }
    PamState::Done(result) => {
      lock.busy.set(false);
      lock.text.set(String::new());
      match result {
        PamResult::Success => s.locked.set(false),
        PamResult::Failure => fail("Wrong password".into()),
        PamResult::Error { message, .. } => fail(message),
        _ => fail("Authentication failed".into()),
      }
    }
    _ => {}
  });
  // A fresh field each time it locks, and the island closed under it.
  cx.effect(move || {
    if s.locked.get() {
      untrack(|| s.close());
      lock.text.set(String::new());
      lock.notice.set(None);
    }
  });
  let submit: Rc<dyn Fn()> = Rc::new(move || {
    if lock.busy.get_untracked() {
      return;
    }
    let password = lock.text.get_untracked();
    if password.is_empty() {
      lock.shakes.update(|n| *n += 1);
      return;
    }
    lock.busy.set(true);
    lock.notice.set(None);
    if matches!(state.get_untracked(), PamState::Asking { .. }) {
      pam.respond(password);
    } else {
      pam.check(password);
    }
  });

  // Lock as the machine goes to sleep, and hold the sleep until the
  // compositor shows the lock.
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
      .style(Style::new().background(BLACK))
      .on_key(move |_, e| {
        if e.key == Key::Escape && !lock.busy.get_untracked() {
          lock.text.set(String::new());
          return true;
        }
        false
      })
      .surface(move |cx, o| view(cx, o, s, lock, submit.clone())),
  );
  logind.delay_sleep_until(move || shown.get() || refused.get());
  // Another locker holds the session: don't pretend to be locked.
  cx.effect(move || {
    if refused.get() {
      s.locked.set(false);
    }
  });
  cx.ipc("lock", "lock", move |_| {
    s.locked.set(true);
    Ok(String::new())
  });
}

fn view(cx: &Cx, o: &Output, s: State, lock: Lock, submit: Rc<dyn Fn()>) -> Stack {
  let info = cx.output_info(o.name());
  let size = cx.memo(move || {
    info.with(|o| {
      o.as_ref()
        .map_or((1920.0, 1080.0), |o| (o.width as f32, o.height as f32))
    })
  });
  let clock = cx.clock(Precision::Minute);
  // The island springs open from its resting size as the lock shows.
  let open = |from: f32, to: f32| {
    cx.sequence_now(from, [Step::to(to, Transition::spring(spring()))])
      .value()
  };
  let sh = Shape {
    w: open(notch::REST_W, ISLAND.0),
    h: open(notch::REST_H, ISLAND.1),
    r: open(notch::REST_R, ISLAND_R),
    mode: cx.memo(|| Mode::Rest),
  };
  let shake = cx.sequence(
    0.0_f32,
    move || lock.shakes.get(),
    [-14.0, 11.0, -7.0, 4.0, 0.0]
      .map(|x| Step::to(x, Transition::new(70).easing(Easing::InOutQuad))),
  );
  let content = cx.sequence_now(
    0.0_f32,
    [
      Step::hold(120),
      Step::to(1.0, Transition::new(220).easing(Easing::OutCubic)),
    ],
  );

  let field = Row::new()
    .gap(12)
    .padding(0, 18)
    .align(Align::Center)
    .style(move || {
      Style::new()
        .left(sh.pin(ISLAND.0))
        .top(0.0)
        .width(ISLAND.0)
        .height(ISLAND.1)
        .opacity(content.value().get())
    })
    .child(symbol("lock-simple-fill", 17.0).style(move || {
      Style::new()
        .font(Font::new(SYMBOLS, 17.0))
        .color(if lock.notice.with(Option::is_some) {
          RED
        } else {
          TEXT2
        })
    }))
    .child(
      TextInput::new(lock.text)
        .password(true)
        .max_length(Some(256))
        .read_only(move || lock.busy.get())
        .placeholder(move || lock.notice.get().unwrap_or_else(|| "Enter Password".into()))
        .focus(true)
        .on_accept(move |_, _| submit())
        .style(Style::new().grow(1.0).font(text(15.0, 500)).color(TEXT)),
    )
    .child(
      Text::glyph(move || {
        if lock.busy.get() {
          "dots-three-fill"
        } else {
          "arrow-circle-right-fill"
        }
        .to_string()
      })
      .style(move || {
        Style::new()
          .font(Font::new(SYMBOLS, 22.0))
          .color(if lock.text.with(String::is_empty) {
            TEXT3
          } else {
            TEXT
          })
      }),
    );
  let island = Stack::new()
    .style(move || {
      Style::new()
        .width(notch::WIN_W)
        .height(ISLAND.1 + notch::SHOULDER)
        .translate(shake.value().get(), 0.0)
    })
    .child(notch::shoulder(sh, false))
    .child(notch::shoulder(sh, true))
    .child(
      Stack::new()
        .style(move || {
          let r = sh.r.get();
          Style::new()
            .left(sh.left())
            .top(0.0)
            .width(sh.width())
            .height(sh.h.get().round())
            .background(BLACK)
            .radii(0.0, 0.0, r, r)
            .clip(true)
        })
        .child(field),
    );

  let time = Column::new()
    .gap(2)
    .align(Align::Center)
    .style(Style::new().padding_top(110))
    .child(
      Text::new(move || clock.get().strftime("%A %-d %B").to_string())
        .style(Style::new().font(text(20.0, 600)).color(TEXT)),
    )
    .child(
      Text::new(move || clock.get().strftime("%H:%M").to_string())
        .style(Style::new().font(display(112.0, 600)).color(TEXT)),
    );

  Stack::new()
    .child(
      Image::from_source(move || Some(IconSource::Bytes(ALL[s.wallpaper.get()].jpeg)))
        .width(move || size.get().0 as u32)
        .height(move || size.get().1 as u32)
        .decode_size(move || {
          let (w, h) = size.get();
          Some(((w / 2.0) as u32, (h / 2.0) as u32))
        })
        .fit(Fit::Cover)
        .blur(28.0)
        .brightness(0.72),
    )
    .child(Column::new().align(Align::Center).child(island).child(time))
}
