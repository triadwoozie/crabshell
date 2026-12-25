//! The lock screen (replaces gtklock): ext-session-lock with one surface per
//! screen. ui.lock() (keybind: `crabshell ipc lock lock`, the control center,
//! session::suspend) sets ui.locked; a successful PAM check clears it. There
//! is deliberately no unlock IPC.
//!
//! PAM uses the "crabshell" service, which `sudo crabshell setup lock` writes.

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{boxed, glyph, label, rise_steps, screen_size, text_style};
use crate::services::Services;
use crate::theme::{self, Theme};
use crate::ui::Ui;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
  Idle,
  Busy,
  Fail,
  Ok,
}

/// Shared by the surfaces on every screen.
#[derive(Clone, Copy)]
struct Lock {
  text: Signal<String>,
  phase: Signal<Phase>,
  message: Signal<String>,
  shakes: Signal<u32>,
}

pub fn lock(cx: &Cx) {
  let (t, ui) = (Theme::get(cx), Ui::get(cx));
  let pam = cx.pam("crabshell");
  let state = pam.state();
  let lock = Lock {
    text: cx.signal(String::new()),
    phase: cx.signal(Phase::Idle),
    message: cx.signal(String::new()),
    shakes: cx.signal(0),
  };
  let fail = move |msg: &str| {
    lock.phase.set(Phase::Fail);
    lock.message.set(msg.to_owned());
    lock.text.set(String::new());
    lock.shakes.update(|n| *n += 1);
  };
  cx.effect(move || match state.get() {
    // something else than the password, such as a one-time code
    PamState::Asking { message, .. } => {
      lock.text.set(String::new());
      lock.phase.set(Phase::Idle);
      lock.message.set(message);
    }
    PamState::Done(PamResult::Success) => lock.phase.set(Phase::Ok),
    PamState::Done(PamResult::Failure) => fail("Wrong password"),
    PamState::Done(PamResult::Error { .. }) => fail("Couldn't check the password"),
    _ => {}
  });
  {
    let pam = pam.clone();
    cx.effect(move || {
      if ui.locked.get() {
        // a fresh start each time it locks
        if matches!(state.get_untracked(), PamState::Asking { .. } | PamState::Busy) {
          pam.abort();
        }
        lock.text.set(String::new());
        lock.phase.set(Phase::Idle);
        lock.message.set(String::new());
      }
    });
  }
  let submit = Rc::new(move || {
    if matches!(lock.phase.get_untracked(), Phase::Busy | Phase::Ok) {
      return;
    }
    if lock.text.with_untracked(String::is_empty) {
      lock.shakes.update(|n| *n += 1);
      return;
    }
    let password = lock.text.get_untracked();
    lock.phase.set(Phase::Busy);
    lock.message.set(String::new());
    match state.get_untracked() {
      PamState::Asking { .. } => pam.respond(password),
      _ => pam.check(password),
    }
  });
  // typing again clears what went wrong; `fail` emptying the field doesn't
  cx.effect(move || {
    let typed = lock.text.with(|text| !text.is_empty());
    if typed && lock.phase.get_untracked() == Phase::Fail {
      lock.phase.set(Phase::Idle);
      lock.message.set(String::new());
    }
  });

  // Lock whenever the machine is about to sleep (lid close, suspend button,
  // loginctl) and hold sleep off until the compositor confirms the lock surface.
  let logind = cx.logind();
  let sleeping = logind.preparing_for_sleep();
  cx.effect(move || {
    if sleeping.get() {
      ui.lock();
    }
  });

  let refused = cx.signal(false);
  let shown = cx.session_lock(
    SessionLock::new()
      .locked(move || ui.locked.get())
      .refused(refused)
      .style(move || Style::new().background(t.pal.get().base))
      .on_key(move |_, key| {
        let read_only = matches!(lock.phase.get_untracked(), Phase::Busy | Phase::Ok);
        if key.key == Key::Escape && !read_only {
          lock.text.set(String::new());
          return true;
        }
        false
      })
      .surface(move |cx, output| view(cx, output, lock, submit.clone())),
  );
  logind.delay_sleep_until(move || shown.get() || refused.get());
  // the compositor refused or ended the lock: keep ui in step
  cx.effect(move || {
    if refused.get() {
      ui.locked.set(false);
    }
  });
  cx.ipc("lock", "lock", move |_| {
    ui.lock();
    Ok(String::new())
  });
}

/// What one lock surface shows: the blurred wallpaper under a scrim, a big
/// clock and the date, and at the bottom the avatar, the user name and the
/// password pill. Keys go to a hidden field; state is shared.
fn view(cx: &Cx, output: &Output, lock: Lock, submit: Rc<dyn Fn()>) -> Stack {
  let (t, ui, s) = (Theme::get(cx), Ui::get(cx), Services::get(cx));
  let p = move || t.pal.get();
  let size = screen_size(cx, output);
  let ok = move || lock.phase.get() == Phase::Ok;
  let busy = move || lock.phase.get() == Phase::Busy;
  let clock = cx.clock(Precision::Minute);

  // ---- motion: fade in, the clock drops in, the rest rises ----
  let enter = |delay: u32, transition: Transition| {
    let value = cx.sequence_now(0.0, rise_steps(delay, transition)).value();
    move || value.get()
  };
  let fade = enter(0, t.spring(Spring::new(390.0, 0.82)));
  let clock_in = enter(t.ms(80), t.panel());
  let date_in = enter(t.ms(140), t.panel());
  let lower_in = enter(t.ms(180), t.panel());
  // success: a beat on the green pill, then everything slides up and goes
  let leave = cx.sequence(0.0, ok, move || {
    if lock.phase.get_untracked() == Phase::Ok {
      vec![
        Step::hold(t.ms(260)),
        Step::to(1.0, Transition::new(t.ms(220)).easing(Easing::InCubic)),
      ]
    } else {
      vec![Step::to(0.0, Transition::new(0))]
    }
  });
  let leaving = leave.running();
  cx.effect(move || {
    if !leaving.get() && untrack(ok) && leave.value().get() >= 1.0 {
      ui.locked.set(false);
    }
  });
  // a horizontal shake: wrong password, or Enter with nothing typed
  let shake = cx.sequence(
    0.0,
    move || lock.shakes.get(),
    move || {
      let q = |ms, to: f32, e| Step::to(to, Transition::new(t.ms(ms)).easing(e));
      vec![
        q(70, -14.0, Easing::OutQuad),
        q(90, 12.0, Easing::InOutQuad),
        q(85, -8.0, Easing::InOutQuad),
        q(80, 5.0, Easing::InOutQuad),
        q(95, 0.0, Easing::OutQuad),
      ]
    },
  );

  // ---- background ----
  let walls = s.walls;
  let wall_status = cx.signal(ImageStatus::Empty);
  let wall = Image::new(move || walls.current.get().unwrap_or_default())
    .width(move || size.get().0 as u32)
    .height(move || size.get().1 as u32)
    .decode_size(move || {
      let (w, h) = size.get();
      Some(((w * 0.5).round() as u32, (h * 0.5).round() as u32))
    })
    .fit(Fit::Cover)
    .blur(32.0)
    .status(wall_status)
    .visible(move || wall_status.get() == ImageStatus::Ready);
  let scrim = Row::new().style(move || {
    let p = p();
    Style::new()
      .background(p.base.with_alpha(if p.dark { 0.38 } else { 0.30 }))
      .transition(t.canim())
  });

  let submit2 = submit.clone();
  let input = TextInput::new(lock.text)
    .password(true)
    .max_length(Some(256))
    .read_only(move || busy() || ok())
    .focus(true)
    .on_accept(move |_, _| submit2())
    .style(Style::new().width(1.0).height(1.0).opacity(0.0).left(0.0).top(0.0));

  let user = std::env::var("USER")
    .ok()
    .filter(|u| !u.is_empty())
    .unwrap_or_else(|| "user".into());
  let dots_fit = ((340.0 - 2.0 * (14.0 + 30.0_f32.max(20.0) + 12.0) + 8.0) / 18.0)
    .floor()
    .max(0.0) as usize;
  let count = cx.memo(move || lock.text.with(|t| t.chars().count()));
  let dim = cx.animate(
    move || if busy() { 0.45 } else { 1.0 },
    move || Transition::new(t.ms(160)).easing(Easing::Linear),
  );
  let dots = Row::new()
    .gap(9)
    .align(Align::Center)
    .style(move || Style::new().opacity(dim.get()))
    .children_keyed(
      move || (0..count.get().min(dots_fit)).collect::<Vec<_>>(),
      |i| *i,
      move |cx, _| {
        let grow = cx.sequence_now(0.0, rise_steps(0, t.bouncy())).value();
        Row::new().style(move || {
          Style::new()
            .width(11.0)
            .height(11.0)
            .radius(5.5)
            .background(p().fg_bright)
            .scale(grow.get())
        })
      },
    );
  let kbd = s.kbd;
  let chip = Row::new()
    .align(Align::Center)
    .justify(Justify::Center)
    .style(move || {
      Style::new()
        .min_width(34.0)
        .padding(0, 8)
        .height(22.0)
        .radius(6.0)
        .background(p().accent_soft)
        .transition(t.canim())
    })
    .child(label(
      move || kbd.layout.get(),
      move || text_style(t, 13.0, p().blue).font(theme::font(13.0).weight(theme::DEMI_BOLD)),
    ));
  let pill = Row::new()
    .align(Align::Center)
    .gap(12)
    .style(move || {
      Style::new()
        .width(340.0)
        .height(48.0)
        .padding(0, 14)
        .radius(11.0)
        .background(p().glass_strong)
        // the lock surface always holds the keyboard, so the field always looks focused
        .border(1.5, if ok() { p().green } else { p().blue })
        .translate(shake.value().get(), 0.0)
    })
    .child(
      Row::new()
        .justify(Justify::Center)
        .style(Style::new().width(20.0))
        .child(glyph(
          cx,
          move || if ok() { 0xF012C } else { 0xF033E },
          18.0,
          move || if ok() { p().green } else { p().muted },
        )),
    )
    .child(
      Stack::new()
        .style(Style::new().grow(1.0).height(48.0).clip(true))
        .child(
          Row::new()
            .align(Align::Center)
            .justify(Justify::Center)
            .visible(move || count.get() == 0)
            .child(label("Password", move || text_style(t, 13.0, p().comment))),
        )
        .child(Row::new().align(Align::Center).justify(Justify::Center).child(dots)),
    )
    .child(chip);
  let message_fade = cx.animate(
    move || if lock.message.with(String::is_empty) { 0.0 } else { 1.0 },
    move || Transition::new(t.ms(160)).easing(Easing::Linear),
  );
  let lower = Column::new()
    .gap(13)
    .align(Align::Center)
    .style(move || {
      Style::new()
        .opacity(lower_in() * fade())
        .translate(0.0, 40.0 * (1.0 - lower_in()))
    })
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .style(move || {
          Style::new()
            .width(64.0)
            .height(64.0)
            .radius(18.0)
            .background(p().glass_strong)
            .border(1.0, p().highlight)
            .transition(t.canim())
        })
        .child(glyph(cx, 0xF0004, 32.0, move || p().fg)),
    )
    .child(label(user, move || {
      text_style(t, 16.0, p().fg_bright).font(theme::font(16.0).weight(theme::DEMI_BOLD))
    }))
    .child(pill)
    .child(boxed(
      20.0,
      label(
        move || lock.message.get(),
        move || text_style(t, 13.0, p().red).opacity(message_fade.get()),
      ),
    ));

  let tnum = theme::font(152.0)
    .weight(300)
    .letter_spacing(-6.0)
    .features(&[FontFeature::TABULAR_NUMBERS]);
  let content = Column::new()
    .align(Align::Center)
    .style(move || {
      let out = leave.value().get();
      Style::new()
        .width(size.get().0)
        .height(size.get().1)
        .translate(0.0, -60.0 * out)
        .opacity(1.0 - out)
    })
    .child(Row::new().style(Style::new().height(200.0)))
    .child(
      boxed(
        200.0,
        Text::new(move || clock.get().strftime("%H:%M").to_string())
          .style(move || Style::new().font(tnum).color(p().fg_bright)),
      )
      .style(move || {
        Style::new()
          .height(200.0)
          .opacity(clock_in() * fade())
          .translate(0.0, -40.0 * (1.0 - clock_in()))
      }),
    )
    .child(Row::new().style(Style::new().height(18.0)))
    .child(
      Text::new(move || clock.get().strftime("%A, %-d %B").to_string()).style(move || {
        text_style(t, 24.0, p().fg)
          .opacity(date_in() * fade())
          .translate(0.0, -20.0 * (1.0 - date_in()))
      }),
    )
    .child(Spacer::new())
    .child(lower)
    .child(Row::new().style(Style::new().height(170.0)));

  let backdrop = Stack::new()
    .style(move || {
      Style::new()
        .width(size.get().0)
        .height(size.get().1)
        .clip(true)
        .opacity(fade())
    })
    .child(Row::new().child(wall))
    .child(scrim);

  Stack::new().child(backdrop).child(input).child(content)
}
