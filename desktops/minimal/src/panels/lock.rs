//! Minimal flat lock screen (ext-session-lock): solid backdrop with
//! the clock and date above, the username directly above
//! the compact floating `190x34` transparent password input with inline keyboard
//! layout.

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{boxed, label, screen_size, text_style};
use crate::services::Services;
use crate::theme::{self, Theme};
use crate::ui::Ui;

const INPUT_W: f32 = 190.0;
const INPUT_H: f32 = 34.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
  Idle,
  Busy,
  Fail,
  Ok,
}

#[derive(Clone, Copy)]
struct Lock {
  text: Signal<String>,
  phase: Signal<Phase>,
  message: Signal<String>,
}

pub fn lock(cx: &Cx) {
  let (t, ui) = (Theme::get(cx), Ui::get(cx));
  let pam = cx.pam("crabshell");
  let state = pam.state();
  let lock = Lock {
    text: cx.signal(String::new()),
    phase: cx.signal(Phase::Idle),
    message: cx.signal(String::new()),
  };
  let fail = move |msg: &str| {
    lock.phase.set(Phase::Fail);
    lock.message.set(msg.to_owned());
    lock.text.set(String::new());
  };
  cx.effect(move || match state.get() {
    // A question other than the password's, such as a one-time code.
    PamState::Asking { message, .. } => {
      lock.text.set(String::new());
      lock.phase.set(Phase::Idle);
      lock.message.set(message);
    }
    PamState::Done(PamResult::Success) => {
      lock.phase.set(Phase::Ok);
      ui.locked.set(false);
    }
    PamState::Done(PamResult::Failure) => fail("WRONG PASSWORD"),
    PamState::Done(PamResult::Error { .. }) => fail("AUTH ERROR"),
    _ => {}
  });
  {
    let pam = pam.clone();
    cx.effect(move || {
      if ui.locked.get() {
        if matches!(
          state.get_untracked(),
          PamState::Asking { .. } | PamState::Busy
        ) {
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
  cx.effect(move || {
    // Only typing clears a failure, not the emptying that comes with it.
    let typed = lock.text.with(|text| !text.is_empty());
    if typed && lock.phase.get_untracked() == Phase::Fail {
      lock.phase.set(Phase::Idle);
      lock.message.set(String::new());
    }
  });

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
      .style(move || Style::new().background(t.pal.get().mantle))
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

fn view(cx: &Cx, output: &Output, lock: Lock, submit: Rc<dyn Fn()>) -> Stack {
  let (t, s) = (Theme::get(cx), Services::get(cx));
  let p = move || t.pal.get();
  let size = screen_size(cx, output);
  let ok = move || lock.phase.get() == Phase::Ok;
  let busy = move || lock.phase.get() == Phase::Busy;
  let clock = cx.clock(Precision::Minute);
  let kbd = s.kbd;

  let user = std::env::var("USER")
    .ok()
    .filter(|u| !u.is_empty())
    .unwrap_or_else(|| "user".into());

  let submit2 = submit.clone();
  let input = TextInput::new(lock.text)
    .password(true)
    .max_length(Some(256))
    .read_only(move || busy() || ok())
    .focus(true)
    .on_accept(move |_, _| submit2())
    .style(
      Style::new()
        .width(1.0)
        .height(1.0)
        .opacity(0.0)
        .left(0.0)
        .top(0.0),
    );

  let masked = cx.memo(move || {
    let n = lock.text.with(|t| t.chars().count()).min(14);
    if n == 0 { String::new() } else { "*".repeat(n) }
  });

  let kbd_btn = Button::new(label(
    move || kbd.layout.get(),
    move || text_style(theme::FONT_SMALL, p().blue),
  ))
  .style(
    Style::new()
      .height(INPUT_H)
      .padding(0, 2)
      .radius(0.0)
      .shrink(0.0),
  )
  .cursor(CursorShape::Pointer)
  .on_click(move |cx| kbd.next(cx));

  let input_box = Row::new()
    .align(Align::Center)
    .gap(8)
    .style(move || {
      let border = if lock.phase.get() == Phase::Fail {
        p().red
      } else if ok() {
        p().green
      } else {
        p().line
      };
      Style::new()
        .width(INPUT_W)
        .height(INPUT_H)
        .padding(0, 10)
        .radius(0.0)
        .border(1.0, border)
    })
    .child(label(">", move || {
      text_style(theme::FONT_SIZE, if ok() { p().green } else { p().blue })
    }))
    .child(label(
      move || {
        if busy() {
          "checking...".into()
        } else if masked.with(String::is_empty) {
          "password".into()
        } else {
          format!("{}_", masked.get())
        }
      },
      move || {
        let c = if busy() || masked.with(String::is_empty) {
          p().comment
        } else {
          p().fg_bright
        };
        text_style(theme::FONT_SIZE, c)
          .grow(1.0)
          .shrink(1.0)
          .min_width(0.0)
      },
    ))
    .child(kbd_btn);

  let lower = Column::new()
    .gap(13)
    .align(Align::Center)
    .child(label(
      move || user.clone(),
      move || text_style(22.0, p().fg_bright).font(theme::font(22.0).weight(theme::DEMI_BOLD)),
    ))
    .child(input_box)
    .child(boxed(
      20.0,
      label(
        move || lock.message.get(),
        move || text_style(theme::FONT_SMALL, p().red),
      )
      .visible(move || !lock.message.with(String::is_empty)),
    ));

  let tnum = theme::font(128.0)
    .weight(theme::DEMI_BOLD)
    .features(&[FontFeature::TABULAR_NUMBERS]);

  let content = Column::new()
    .align(Align::Center)
    .style(move || {
      Style::new()
        .width(size.get().0)
        .height(size.get().1)
        .background(p().mantle)
    })
    .child(Row::new().style(Style::new().height(190.0)))
    .child(boxed(
      180.0,
      Text::new(move || clock.get().strftime("%H:%M").to_string())
        .style(move || Style::new().font(tnum).color(p().fg_bright)),
    ))
    .child(Row::new().style(Style::new().height(14.0)))
    .child(
      Text::new(move || clock.get().strftime("%A, %-d %B").to_string())
        .style(move || text_style(22.0, p().muted)),
    )
    .child(Spacer::new())
    .child(lower)
    .child(Row::new().style(Style::new().height(160.0)));

  Stack::new().child(content).child(input)
}
