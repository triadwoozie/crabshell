//! Minimal TUI Polkit authentication agent: centered flat hairline dialog
//! (`[POLKIT AUTH]`, plain `PASSWORD >` prompt, `[CANCEL]` / `[AUTHENTICATE]`).

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{label, screen_size, section_header, surface, text_style, tui_button};
use crate::theme::{self, Theme};
use crate::ui::Ui;

const WIDTH: u32 = 520;

#[derive(Clone, Copy)]
struct PolkitState {
  text: Signal<String>,
  target_output: Memo<Option<String>>,
}

pub fn provide(cx: &Cx) {
  let agent = cx.polkit_agent();
  let request = agent.request();
  let ui = Ui::get(cx);
  let target_output = cx.focused_output();
  let state = PolkitState {
    text: cx.signal(String::new()),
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
      if last_key.as_ref() != Some(&key) || (waiting && !last_waiting) {
        state.text.set(String::new());
        last_failed = false;
        last_key = Some(key);
      }
      last_waiting = waiting;
      let failed = matches!(req.state, AuthState::Failed { .. });
      if failed && !last_failed {
        state.text.set(String::new());
      }
      last_failed = failed;
    }
  });
}

pub fn polkit(cx: &Cx, output: &Output) {
  let agent = cx.polkit_agent();
  let request = agent.request();
  let state = *cx
    .service::<PolkitState>()
    .expect("the root closure provides the polkit state");
  let out_name = output.name();
  let active = cx.memo(move || {
    request.with(Option::is_some)
      && state
        .target_output
        .with(|t| t.as_deref().is_none_or(|n| n == out_name))
  });

  let output = output.clone();
  cx.lazy_window(
    move || active.get(),
    move |cx| {
      vec![
        scrim_surface(cx, &output),
        dialog_surface(cx, &output, agent.clone(), request, state),
      ]
    },
  );
}

fn scrim_surface(cx: &Cx, output: &Output) -> PanelWindow {
  let size = screen_size(cx, output);
  PanelWindow::new(output)
    .anchors(Edge::Top | Edge::Bottom | Edge::Left | Edge::Right)
    .exclusive_zone(-1)
    .layer(Layer::Overlay)
    .namespace("minimal-catcher")
    .keyboard_focus(KeyboardFocus::None)
    .child(Row::new().style(move || {
      Style::new()
        .width(size.get().0)
        .height(size.get().1)
        .background(Color::rgba(0, 0, 0, 0))
    }))
}

fn dialog_surface(
  cx: &Cx,
  output: &Output,
  agent: PolkitAgent,
  request: ReadSignal<Option<AuthRequest>>,
  state: PolkitState,
) -> PanelWindow {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let card_rect = cx.signal(Rect::new(0.0, 0.0, WIDTH as f32, 220.0));

  let waiting = cx.memo(move || {
    request.with(|r| matches!(r.as_ref().map(|r| &r.state), Some(AuthState::Waiting)))
  });
  let checking = cx
    .memo(move || request.with(|r| matches!(r.as_ref().map(|r| &r.state), Some(AuthState::Busy))));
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
        if m.is_empty() {
          "PASSWORD".into()
        } else {
          m.to_ascii_uppercase()
        }
      }
      _ => "PASSWORD".into(),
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
  let info_text = cx.memo(move || {
    request.with(|r| {
      r.as_ref()
        .and_then(|r| r.info.last().cloned())
        .unwrap_or_default()
    })
  });

  let submit: Rc<dyn Fn()> = Rc::new({
    let agent = agent.clone();
    move || {
      if waiting.get_untracked() || checking.get_untracked() {
        return;
      }
      let answer = state.text.get_untracked();
      if answer.is_empty() {
        return;
      }
      state.text.set(String::new());
      agent.respond(answer);
    }
  });
  let cancel_key = agent.clone();
  let cancel_btn = agent.clone();
  let pick_agent = agent.clone();

  let identities = Row::new()
    .wrap(true)
    .gap(6)
    .visible(move || request.with(|r| r.as_ref().is_some_and(|r| r.identities.len() > 1)))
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
      move |_, item| {
        let agent = pick_agent.clone();
        let active = move || item.get().1;
        tui_button(
          move || {
            let (u, on) = item.get();
            if on {
              format!("[*{u}]")
            } else {
              format!("[{u}]")
            }
          },
          move |h| {
            if active() {
              p().blue
            } else if h {
              p().fg_bright
            } else {
              p().muted
            }
          },
        )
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
  let submit_btn = submit.clone();

  let card = Column::new()
    .geometry(card_rect)
    .style(move || {
      let has_err = !error_text.with(String::is_empty);
      let mut st = surface(t, true, false).width(WIDTH as f32);
      if has_err {
        st = st.border(1.0, p().red);
      }
      st
    })
    .child(section_header(t, "[POLKIT AUTH]", move || {
      request.with(|r| {
        r.as_ref()
          .and_then(|r| r.identities.first().cloned())
          .unwrap_or_default()
      })
    }))
    .child(
      Column::new()
        .gap(8)
        .style(Style::new().padding(14, 16))
        .child(
          Text::new(move || {
            request.with(|r| r.as_ref().map(|r| r.message.clone()).unwrap_or_default())
          })
          .max_lines(3)
          .elide(Elide::End)
          .style(move || text_style(theme::FONT_SIZE, p().fg_bright)),
        )
        .child(
          label(
            move || request.with(|r| r.as_ref().map(|r| r.action_id.clone()).unwrap_or_default()),
            move || text_style(theme::FONT_TINY, p().comment),
          )
          .visible(move || request.with(|r| r.as_ref().is_some_and(|r| !r.action_id.is_empty()))),
        )
        .child(identities),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .gap(10)
        .style(Style::new().height(44.0).padding(0, 16))
        .child(label(
          move || format!("{} >", prompt.get()),
          move || text_style(theme::FONT_SIZE, p().blue),
        ))
        .child(
          TextInput::new(state.text)
            .password(move || !visible.get())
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
        ),
    )
    .child(
      Column::new()
        .gap(2)
        .visible(move || !info_text.with(String::is_empty) || !error_text.with(String::is_empty))
        .style(Style::new().padding(6, 12))
        .child(
          Text::new(move || info_text.get())
            .visible(move || !info_text.with(String::is_empty))
            .style(move || text_style(theme::FONT_TINY, p().cyan)),
        )
        .child(
          Text::new(move || error_text.get())
            .visible(move || !error_text.with(String::is_empty))
            .style(move || text_style(theme::FONT_TINY, p().red)),
        ),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::SpaceBetween)
        .style(Style::new().height(40.0).padding(0, 12))
        .child(
          tui_button(
            "[CANCEL]",
            move |h| if h { p().fg_bright } else { p().muted },
          )
          .on_click(move |_| {
            state.text.set(String::new());
            cancel_btn.cancel();
          }),
        )
        .child(
          tui_button(
            move || {
              String::from(if checking.get() {
                "[CHECKING...]"
              } else {
                "[AUTHENTICATE]"
              })
            },
            move |_| if can_submit() { p().blue } else { p().comment },
          )
          .enabled(can_submit)
          .on_click(move |_| submit_btn()),
        ),
    );

  PanelWindow::new(output)
    .width(WIDTH)
    .height(move || (card_rect.get().height.ceil() as u32).max(160))
    .exclusive_zone(-1)
    .layer(Layer::Overlay)
    .namespace("minimal-panel")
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
