//! Minimal TUI Bluetooth pairing agent: centered flat hairline dialog
//! (`[BLUETOOTH PAIR]`, optional PIN/passkey prompt, `[REJECT]` / `[ACCEPT]`).

use std::rc::Rc;

use crabshell::prelude::*;

use crate::components::{label, screen_size, section_header, surface, text_style, tui_button};
use crate::theme::{self, Theme};

const WIDTH: u32 = 500;

#[derive(Clone, Copy)]
struct BtAgentState {
  code: Signal<String>,
  error: Signal<String>,
  target_output: Memo<Option<String>>,
}

pub fn provide(cx: &Cx) {
  let agent = cx.bluetooth_agent();
  let request = agent.request();
  let target_output = cx.focused_output();
  let state = BtAgentState {
    code: cx.signal(String::new()),
    error: cx.signal(String::new()),
    target_output,
  };
  cx.provide(state);

  cx.effect(move || {
    request.get();
    state.code.set(String::new());
    state.error.set(String::new());
  });
}

pub fn bt_agent(cx: &Cx, output: &Output) {
  let agent = cx.bluetooth_agent();
  let request = agent.request();
  let polkit_req = cx.polkit_agent().request();
  let state = *cx
    .service::<BtAgentState>()
    .expect("the root closure provides the Bluetooth agent state");
  let out_name = output.name();
  let active = cx.memo(move || {
    request.with(Option::is_some)
      && polkit_req.with(Option::is_none)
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
  agent: BluetoothAgent,
  request: ReadSignal<Option<PairingRequest>>,
  state: BtAgentState,
) -> PanelWindow {
  let t = Theme::get(cx);
  let p = move || t.pal.get();
  let devices = cx.bluetooth().devices();
  let card_rect = cx.signal(Rect::new(0.0, 0.0, WIDTH as f32, 180.0));

  let dev_name = cx.memo(move || {
    let path = request.with(|r| r.as_ref().map(|r| r.device.clone()).unwrap_or_default());
    devices.with(|all| {
      all
        .iter()
        .find(|d| d.path == path)
        .map(|d| d.name.clone())
        .unwrap_or(path)
    })
  });
  let needs_input = cx.memo(move || {
    request.with(|r| {
      matches!(
        r.as_ref().map(|r| &r.kind),
        Some(PairingKind::PinCode | PairingKind::Passkey)
      )
    })
  });
  let is_display_only = cx.memo(move || {
    request.with(|r| {
      matches!(
        r.as_ref().map(|r| &r.kind),
        Some(PairingKind::DisplayPinCode { .. } | PairingKind::DisplayPasskey { .. })
      )
    })
  });
  let subtitle = cx.memo(move || {
    let name = dev_name.get();
    request.with(|r| match r.as_ref().map(|r| &r.kind) {
      Some(PairingKind::Confirmation { passkey }) => {
        format!("Confirm passkey {passkey:06} matches {name}.")
      }
      Some(PairingKind::PinCode) => format!("Enter the PIN code for {name}."),
      Some(PairingKind::Passkey) => format!("Enter the 6-digit passkey shown on {name}."),
      Some(PairingKind::DisplayPinCode { pin_code }) => format!("Type PIN {pin_code} on {name}."),
      Some(PairingKind::DisplayPasskey { passkey, entered }) => {
        if *entered > 0 {
          format!("Type {passkey:06} on {name} ({entered}/6 entered).")
        } else {
          format!("Type {passkey:06} on {name} and press Enter.")
        }
      }
      Some(PairingKind::Authorization) => format!("Allow {name} to pair with this computer?"),
      Some(PairingKind::Service { uuid }) => format!("Allow {name} to use service {uuid}?"),
      _ => String::new(),
    })
  });

  let submit: Rc<dyn Fn()> = Rc::new({
    let agent = agent.clone();
    move || {
      let text = state.code.get_untracked();
      let trimmed = text.trim();
      match request.with_untracked(|r| r.as_ref().map(|r| r.kind.clone())) {
        Some(PairingKind::PinCode) => {
          let valid =
            (1..=16).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_alphanumeric());
          if !valid {
            state
              .error
              .set("PIN must be 1 to 16 letters and digits.".into());
            return;
          }
          state.error.set(String::new());
          state.code.set(String::new());
          agent.answer_pin_code(trimmed);
        }
        Some(PairingKind::Passkey) => {
          let parsed = trimmed.parse::<u32>().ok().filter(|n| *n <= 999_999);
          let Some(n) = parsed else {
            state.error.set("Passkey must be 000000 to 999999.".into());
            return;
          };
          state.error.set(String::new());
          state.code.set(String::new());
          agent.answer_passkey(n);
        }
        _ => agent.accept(),
      }
    }
  });

  let reject_key = agent.clone();
  let reject_btn = agent.clone();
  let submit_enter = submit.clone();
  let submit_btn = submit.clone();

  let card = Column::new()
    .geometry(card_rect)
    .style(move || {
      let mut st = surface(t, true, false).width(WIDTH as f32);
      if !state.error.with(String::is_empty) {
        st = st.border(1.0, p().red);
      }
      st
    })
    .child(section_header(t, "[BLUETOOTH PAIR]", move || {
      dev_name.get()
    }))
    .child(
      Column::new()
        .gap(8)
        .style(Style::new().padding(14, 16))
        .child(
          Text::new(move || subtitle.get())
            .max_lines(3)
            .elide(Elide::End)
            .style(move || text_style(theme::FONT_SIZE, p().fg_bright)),
        ),
    )
    .child(
      Row::new()
        .visible(move || needs_input.get())
        .align(Align::Center)
        .gap(10)
        .style(Style::new().height(44.0).padding(0, 16))
        .child(label("CODE >", move || {
          text_style(theme::FONT_SIZE, p().blue)
        }))
        .child(
          TextInput::new(state.code)
            .focus(move || needs_input.get())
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
      Row::new()
        .visible(move || !state.error.with(String::is_empty))
        .style(Style::new().padding(6, 12))
        .child(label(
          move || state.error.get(),
          move || text_style(theme::FONT_TINY, p().red),
        )),
    )
    .child(
      Row::new()
        .align(Align::Center)
        .justify(Justify::SpaceBetween)
        .style(Style::new().height(40.0).padding(0, 12))
        .child(
          tui_button(
            move || {
              String::from(if is_display_only.get() {
                "[CLOSE]"
              } else {
                "[REJECT]"
              })
            },
            move |h| if h { p().red } else { p().muted },
          )
          .on_click(move |_| reject_btn.reject()),
        )
        .child(
          tui_button("[ACCEPT]", move |_| p().blue)
            .visible(move || !is_display_only.get())
            .on_click(move |_| submit_btn()),
        ),
    );

  PanelWindow::new(output)
    .width(WIDTH)
    .height(move || (card_rect.get().height.ceil() as u32).max(130))
    .exclusive_zone(-1)
    .layer(Layer::Overlay)
    .namespace("minimal-panel")
    .keyboard_focus(KeyboardFocus::Exclusive)
    .on_key(move |_, event| {
      if event.key == Key::Escape {
        reject_key.reject();
        return true;
      }
      if event.key == Key::Enter && !needs_input.get_untracked() && !is_display_only.get_untracked()
      {
        submit();
        return true;
      }
      false
    })
    .child(card)
}
