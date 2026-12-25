//! Native polkit authentication agent (replaces polkit-gnome-authentication-agent-1).
//! Registers with polkit on startup and shows a centered Rime glass modal on the
//! active output while a request is pending. Uses two surfaces (an unblurred scrim
//! and shadow on `rime-catcher`, plus a card-sized glass card on `rime-panel`) so
//! SwayFX blurs only the glass card and never the scrim or drop shadow. No surface
//! exists while idle.

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{ShadowLook, app_icon, boxed, glyph, label, panel_shadow, screen_size, surface, text_style};
use crate::theme::{self, Theme};
use crate::ui::Ui;

const WIDTH: u32 = 380;

#[derive(Clone, Copy)]
struct PolkitState {
  text: Signal<String>,
  shakes: Signal<u32>,
  /// Output that hosts the modal when multiple outputs are connected.
  target_output: Memo<Option<String>>,
}

/// Registers the shell's polkit agent once in the root closure.
pub fn provide(cx: &Cx) {
  let agent = cx.polkit_agent();
  let request = agent.request();
  let ui = Ui::get(cx);
  let target_output = cx.focused_output();
  let state = PolkitState {
    text: cx.signal(String::new()),
    shakes: cx.signal(0),
    target_output,
  };
  cx.provide(state);

  let bt_req = cx.bluetooth_agent().request();
  cx.effect(move || {
    let active = request.with(Option::is_some) || bt_req.with(Option::is_some);
    ui.modal_active.set(active);
    if active {
      ui.close();
    }
  });

  let mut last_failed = false;
  let mut last_waiting = false;
  let mut last_key: Option<(String, String)> = None;
  cx.effect(move || match request.get() {
    None => {
      state.text.set(String::new());
      last_failed = false;
      last_waiting = false;
      last_key = None;
    }
    Some(req) => {
      let key = (req.action_id.clone(), req.message.clone());
      let waiting = matches!(req.state, AuthState::Waiting);
      // Clear input on a new request, or when an identical queued request starts
      // after the previous one was cancelled externally (transition into Waiting).
      if last_key.as_ref() != Some(&key) || (waiting && !last_waiting) {
        state.text.set(String::new());
        last_failed = false;
        last_key = Some(key);
      }
      last_waiting = waiting;
      let failed = matches!(req.state, AuthState::Failed { .. });
      if failed && !last_failed {
        state.text.set(String::new());
        state.shakes.update(|n| *n += 1);
      }
      last_failed = failed;
    }
  });
}

/// Maps the polkit modal on `output` only while an auth request is pending on it.
pub fn polkit(cx: &Cx, output: &Output) {
  let agent = cx.polkit_agent();
  let request = agent.request();
  let state = *cx
    .service::<PolkitState>()
    .expect("the root closure provides the polkit state");
  let out_name = output.name();
  let active = cx.memo(move || {
    request.with(Option::is_some) && state.target_output.with(|t| t.as_deref().is_none_or(|n| n == out_name))
  });
  let card_rect = cx.signal(Rect::new(0.0, 0.0, WIDTH as f32, 260.0));

  let output = output.clone();
  cx.lazy_window(
    move || active.get(),
    move |cx| {
      vec![
        // Unblurred full-screen scrim and cut-out drop shadow, then the
        // card-sized blurred glass modal with exclusive keyboard focus.
        scrim_surface(cx, &output, card_rect),
        card_surface(cx, &output, agent.clone(), request, state, card_rect),
      ]
    },
  );
}

fn scrim_surface(cx: &Cx, output: &Output, card_rect: Signal<Rect>) -> PanelWindow {
  let t = Theme::get(cx);
  let size = screen_size(cx, output);
  PanelWindow::new(output)
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .exclusive_zone(-1)
    .layer(Layer::Overlay)
    .namespace("rime-catcher")
    .keyboard_focus(KeyboardFocus::None)
    .child(
      Stack::new()
        .style(move || {
          Style::new()
            .width(size.get().0)
            .height(size.get().1)
            .background(t.pal.get().scrim)
        })
        .child(panel_shadow(
          t,
          move || {
            let (sw, sh) = size.get();
            let r = card_rect.get();
            let h = r.height.max(1.0);
            let x = ((sw - WIDTH as f32) / 2.0).round();
            let y = ((sh - h) / 2.0).round();
            Some(Rect::new(x, y, WIDTH as f32, h))
          },
          ShadowLook {
            radius: theme::PANEL_RADIUS,
            blur: 32.0,
            offset_y: 10.0,
            dark_alpha: 0.55,
            light_alpha: 0.25,
          },
          || 1.0,
        )),
    )
}

fn card_surface(
  cx: &Cx,
  output: &Output,
  agent: PolkitAgent,
  request: ReadSignal<Option<AuthRequest>>,
  state: PolkitState,
  card_rect: Signal<Rect>,
) -> PanelWindow {
  let t = Theme::get(cx);
  let p = move || t.pal.get();

  let waiting = cx.memo(move || request.with(|r| matches!(r.as_ref().map(|r| &r.state), Some(AuthState::Waiting))));
  let checking = cx.memo(move || request.with(|r| matches!(r.as_ref().map(|r| &r.state), Some(AuthState::Busy))));
  let can_submit = move || !waiting.get() && !checking.get();
  let visible = cx.memo(move || {
    request.with(|r| {
      matches!(
        r.as_ref().map(|r| &r.state),
        Some(AuthState::Asking { visible: true, .. })
      )
    })
  });
  let prompt = cx.memo(move || {
    request.with(|r| match r.as_ref().map(|r| &r.state) {
      Some(AuthState::Asking { message, .. }) => {
        let m = message.trim().trim_end_matches(':').trim();
        if m.is_empty() { "Password".into() } else { m.to_owned() }
      }
      _ => "Password".into(),
    })
  });
  let error_text = cx.memo(move || {
    request.with(|r| {
      let Some(r) = r else { return String::new() };
      if let AuthState::Failed { message } = &r.state {
        return if message.is_empty() {
          "Authentication failed".into()
        } else {
          message.clone()
        };
      }
      r.errors.last().cloned().unwrap_or_default()
    })
  });
  let info_text =
    cx.memo(move || request.with(|r| r.as_ref().and_then(|r| r.info.last().cloned()).unwrap_or_default()));

  let shake = cx.sequence(
    0.0,
    move || state.shakes.get(),
    move || {
      let q = |ms, to: f32, e| Step::to(to, Transition::new(t.ms(ms)).easing(e));
      vec![
        q(70, -12.0, Easing::OutQuad),
        q(85, 10.0, Easing::InOutQuad),
        q(80, -7.0, Easing::InOutQuad),
        q(75, 4.0, Easing::InOutQuad),
        q(90, 0.0, Easing::OutQuad),
      ]
    },
  );

  let submit: Rc<dyn Fn()> = Rc::new({
    let agent = agent.clone();
    move || {
      if waiting.get_untracked() || checking.get_untracked() {
        return;
      }
      let answer = state.text.get_untracked();
      if answer.is_empty() {
        state.shakes.update(|n| *n += 1);
        return;
      }
      state.text.set(String::new());
      agent.respond(answer);
    }
  });
  let cancel_key = agent.clone();
  let cancel_btn = agent.clone();
  let pick_agent = agent.clone();

  let icon = cx.memo({
    let cx = cx.clone();
    move || request.with(|r| cx.app_icon(&r.as_ref()?.icon_name, 24))
  });

  let badge = Stack::new()
    .style(move || {
      Style::new()
        .width(44.0)
        .height(44.0)
        .radius(12.0)
        .shrink(0.0)
        .background(p().accent_soft)
        .transition(t.canim())
    })
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .visible(move || icon.with(Option::is_some))
        .child(app_icon(icon, 24, move || p().blue)),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::Center)
        .visible(move || icon.with(Option::is_none))
        .child(glyph(cx, 0xF0483, 22.0, move || p().blue)), // md-shield_key
    );

  let header = Row::new().gap(14).align(Align::Start).child(badge).child(
    Column::new()
      .gap(4)
      .style(Style::new().grow(1.0).shrink(1.0).min_width(0.0))
      .child(boxed(
        22.0,
        label("Authentication required", move || {
          text_style(t, 16.0, p().fg_bright).font(theme::font(16.0).weight(theme::DEMI_BOLD))
        }),
      ))
      .child(
        Text::new(move || request.with(|r| r.as_ref().map(|r| r.message.clone()).unwrap_or_default()))
          .max_lines(3)
          .elide(Elide::End)
          .style(move || text_style(t, theme::FONT_SMALL, p().fg).line_height(1.35)),
      )
      .child(
        label(
          move || request.with(|r| r.as_ref().map(|r| r.action_id.clone()).unwrap_or_default()),
          move || text_style(t, theme::FONT_TINY, p().comment),
        )
        .visible(move || request.with(|r| r.as_ref().is_some_and(|r| !r.action_id.is_empty()))),
      ),
  );

  let identities = Row::new()
    .wrap(true)
    .gap(6)
    .visible(move || request.with(|r| r.as_ref().is_some_and(|r| !r.identities.is_empty())))
    .children_keyed(
      move || {
        request.with(|r| {
          r.as_ref()
            .map(|r| {
              r.identities
                .iter()
                .enumerate()
                .map(|(i, u)| (u.clone(), i == 0))
                .collect::<Vec<_>>()
            })
            .unwrap_or_default()
        })
      },
      |(u, _): &(String, bool)| u.clone(),
      move |cx, item| {
        let agent = pick_agent.clone();
        let active = move || item.get().1;
        Button::new(
          Row::new()
            .gap(6)
            .align(Align::Center)
            .child(glyph(cx, 0xF0004, 14.0, move || {
              if active() { p().on_accent } else { p().muted }
            }))
            .child(label(
              move || item.get().0,
              move || {
                text_style(t, theme::FONT_TINY, if active() { p().on_accent } else { p().fg })
                  .font(theme::font(theme::FONT_TINY).weight(theme::DEMI_BOLD))
              },
            )),
        )
        .style(move || {
          Style::new()
            .height(26.0)
            .padding(0, 10)
            .radius(8.0)
            .background(if active() { p().blue } else { p().card2 })
            .transition(t.canim())
        })
        .on_click(move |_| {
          let (user, is_current) = item.get_untracked();
          if !is_current {
            state.text.set(String::new());
            agent.pick_identity(&user);
          }
        })
      },
    );

  let submit_enter = submit.clone();
  let field = Row::new()
    .align(Align::Center)
    .gap(10)
    .style(move || {
      let has_err = !error_text.with(String::is_empty);
      Style::new()
        .height(48.0)
        .padding(0, 14)
        .radius(10.0)
        .background(p().card)
        .border(1.5, if has_err { p().red } else { p().blue })
        .opacity(if checking.get() { 0.55 } else { 1.0 })
        .translate(shake.value().get(), 0.0)
    })
    .child(glyph(cx, 0xF033E, 18.0, move || p().muted))
    .child(
      TextInput::new(state.text)
        .password(move || !visible.get())
        .placeholder(move || prompt.get())
        .read_only(move || checking.get())
        .focus(true)
        .selection_color(move || Some(p().blue.with_alpha(0.32)))
        .selected_text_color(move || Some(p().fg_bright))
        .on_accept(move |_, _| submit_enter())
        .style(move || {
          Style::new()
            .grow(1.0)
            .font(theme::font(theme::FONT_SIZE))
            .color(p().fg_bright)
            .clip(true)
        }),
    );

  let status = Column::new()
    .gap(4)
    .visible(move || !info_text.with(String::is_empty) || !error_text.with(String::is_empty))
    .child(
      Text::new(move || info_text.get())
        .visible(move || !info_text.with(String::is_empty))
        .style(move || text_style(t, theme::FONT_SMALL, p().cyan)),
    )
    .child(
      Text::new(move || error_text.get())
        .visible(move || !error_text.with(String::is_empty))
        .style(move || text_style(t, theme::FONT_SMALL, p().red)),
    );

  let submit_btn = submit.clone();
  let actions = Row::new()
    .gap(10)
    .justify(Justify::End)
    .child(action_button(
      cx,
      "Cancel",
      false,
      || true,
      move |_| {
        state.text.set(String::new());
        cancel_btn.cancel();
      },
    ))
    .child(action_button(
      cx,
      move || {
        if checking.get() {
          "Checking…"
        } else if waiting.get() {
          "Starting…"
        } else {
          "Authenticate"
        }
        .to_owned()
      },
      true,
      can_submit,
      move |_| submit_btn(),
    ));

  let card = Column::new()
    .gap(14)
    .geometry(card_rect)
    .style(move || {
      surface(t, true, true)
        .width(WIDTH as f32)
        .shrink(0.0)
        .radius(theme::PANEL_RADIUS)
        .padding(18, 20)
    })
    .child(header)
    .child(identities)
    .child(field)
    .child(status)
    .child(actions);

  // Card-sized layer surface, centered on the output (anchors empty = centered).
  // `fit_content(true)` sizes the surface to `card`; `card_rect` still feeds
  // the shadow rect on `scrim_surface`.
  PanelWindow::new(output)
    .exclusive_zone(-1)
    .layer(Layer::Overlay)
    .namespace("rime-panel")
    .width(WIDTH)
    .fit_content(true)
    .keyboard_focus(KeyboardFocus::Exclusive)
    .on_key(move |_, event| {
      if event.key == Key::Escape {
        state.text.set(String::new());
        cancel_key.cancel();
        return true;
      }
      false
    })
    .child(card)
}

pub(crate) fn action_button(
  cx: &Cx,
  text: impl IntoProp<String>,
  primary: bool,
  enabled: impl Fn() -> bool + 'static,
  click: impl Fn(&Cx) + 'static,
) -> Button {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let (hovered, held) = (cx.signal(false), cx.signal(false));
  let scale = cx.animate(move || if held.get() { 0.94 } else { 1.0 }, move || t.bouncy());
  let enabled = Rc::new(enabled);
  let e2 = enabled.clone();
  Button::new(label(text, move || {
    let ink = if primary {
      p().on_accent
    } else if hovered.get() {
      p().fg_bright
    } else {
      p().fg
    };
    text_style(t, theme::FONT_SMALL, ink).font(theme::font(theme::FONT_SMALL).weight(theme::DEMI_BOLD))
  }))
  .style(move || {
    let bg = if primary {
      p().blue
    } else if hovered.get() {
      p().card2
    } else {
      p().card
    };
    Style::new()
      .height(36.0)
      .padding(0, 16)
      .radius(9.0)
      .background(bg)
      .opacity(if e2() { 1.0 } else { 0.45 })
      .scale(scale.get())
      .transition(t.canim())
  })
  .enabled(move || enabled())
  .hovered(hovered)
  .pressed(held)
  .on_click(click)
}
