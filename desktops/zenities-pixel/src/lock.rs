//! The lock screen: the wallpaper in big pixel blocks behind the time, the
//! date and a password field that PAM checks. It locks before the machine
//! sleeps.

use crate::pixel;
use crate::theme::*;
use crate::walls;
use crabshell::prelude::*;
use std::rc::Rc;

/// The PAM service: `/etc/pam.d/crabshell`, from `sudo crabshell setup lock`.
const SERVICE: &str = "crabshell";
/// Scaled 0.8x from 88 px and 33 px.
const CLOCK: Font = Font::new(FAMILY, 70.4);
const DATE: Font = Font::new(FAMILY, 26.4);

/// Locks the session while the returned signal is true: `crabshell ipc
/// lock lock`, the control center, or the machine going to sleep. It is
/// kept until a reboot, so a reload or a crash locks again.
pub fn setup(cx: &Cx, wallpaper: Signal<String>) -> Signal<bool> {
  let locked = cx.runtime_state("locked", false);
  cx.ipc("lock", "lock", move |_| {
    locked.set(true);
    Ok(String::new())
  });

  let pam = cx.pam(SERVICE);
  let state = pam.state();
  // One field's text, shared by every output's surface.
  let entry = cx.signal(String::new());
  let notice = cx.signal(String::new());
  cx.effect(move || match state.get() {
    // Another question than the password's, such as a one-time code.
    PamState::Asking { message, .. } => notice.set(message),
    PamState::Done(result) => {
      entry.set(String::new());
      match result {
        PamResult::Success => {
          notice.set(String::new());
          locked.set(false);
        }
        PamResult::Failure => notice.set("wrong password, try again".into()),
        PamResult::Error { message, .. } => notice.set(message),
        _ => notice.set("authentication failed".into()),
      }
    }
    _ => {}
  });
  let accept = Rc::new(move |text: &str| match state.get_untracked() {
    PamState::Asking { .. } => {
      pam.respond(text);
      entry.set(String::new());
    }
    PamState::Busy => {}
    _ if text.is_empty() => {}
    _ => {
      notice.set(String::new());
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
      .style(Style::new().background(INK).color(TEXT).font(BODY))
      .on_key(move |_, key| {
        if key.key == Key::Escape {
          entry.set(String::new());
          return true;
        }
        false
      })
      .surface(move |cx, output| {
        let accept = Rc::clone(&accept);
        screen(cx, output, wallpaper, entry, notice, accept)
      }),
  );
  // Sleep waits until the lock shows, or the compositor refused it.
  logind.delay_sleep_until(move || shown.get() || refused.get());
  cx.effect(move || {
    if refused.get() {
      locked.set(false);
    }
  });
  locked
}

/// One output's lock surface.
fn screen(
  cx: &Cx,
  output: &Output,
  wallpaper: Signal<String>,
  entry: Signal<String>,
  notice: Signal<String>,
  accept: Rc<dyn Fn(&str)>,
) -> Stack {
  let clock = cx.clock(Precision::Minute);
  let info = cx.output_info(output.name());
  let size =
    cx.memo(move || info.with(|o| o.as_ref().map_or((1920, 1080), |o| (o.width, o.height))));
  Stack::new()
    .child(
      Image::new(move || walls::path(wallpaper.with(|w| walls::find(w))))
        .width(move || size.get().0)
        .height(move || size.get().1)
        .decode_size(move || Some((size.get().0 / 4, size.get().1 / 4)))
        .fit(Fit::Cover)
        .pixelate(13.0)
        .brightness(0.45),
    )
    .child(
      Column::new()
        .style(move || {
          Style::new()
            .width(size.get().0 as f32)
            .height(size.get().1 as f32)
        })
        .align(Align::Center)
        .justify(Justify::Center)
        .gap(px(4))
        .child(
          Text::new(move || clock.get().strftime("%H:%M").to_string())
            .style(Style::new().font(CLOCK).color(PEACH)),
        )
        .child(
          Text::new(move || clock.get().strftime("%A %d %B").to_string().to_lowercase())
            .style(Style::new().font(DATE).color(TEAL)),
        )
        .child(Row::new().style(Style::new().height(pxf(12.0))))
        .child(
          Row::new()
            .gap(px(5))
            .align(Align::Center)
            .style(CARD.width(pxf(150.0)).padding(px(4), px(6)))
            .child(pixel::fixed(pixel::LOCK, pxf(1.0), TAN))
            .child(
              TextInput::new(entry)
                .password(true)
                .placeholder("password")
                .focus(true)
                .selection_color(TEAL.with_alpha(0.4))
                .on_accept(move |_, text| accept(text))
                .style(Style::new().grow(1.0).color(TEXT)),
            ),
        )
        .child(Text::new(move || notice.get()).style(ink(PEACH).height(pxf(14.0)))),
    )
}
