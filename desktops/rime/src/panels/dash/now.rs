//! Big clock, the long date and weather for the saved location.

use crabshell::prelude::*;

use super::card::dash_card;
use crate::components::{Shell, boxed, glyph, label, text_style};
use crate::services::{
  Services,
  weather::{self, describe, glyph_for},
};
use crate::theme::{self, Theme};

const TNUM: &[FontFeature] = &[FontFeature::TABULAR_NUMBERS];

pub fn card(cx: &Cx, shell: Shell, order: u32, width: f32) -> Column {
  let (t, s) = (Theme::get(cx), Services::get(cx));
  let clock = cx.clock(Precision::Minute);
  let p = move || t.pal.get();
  let location = s.weather_location;
  let editing = cx.signal(false);
  let draft = cx.signal(String::new());
  let place = cx.memo(move || weather::active_place(&location.get()));

  cx.effect(move || {
    if !shell.shown.get() && editing.get_untracked() {
      editing.set(false);
    }
  });

  let start_edit = move |_: &Cx| {
    let cur = place.get_untracked().unwrap_or_default();
    draft.set(cur);
    editing.set(true);
  };
  let save_edit = move |raw: &str| {
    location.set(weather::normalize_setting(raw));
    editing.set(false);
  };

  let editor = Column::new()
    .gap(8)
    .justify(Justify::Center)
    .visible(move || editing.get())
    .style(Style::new().height(122.0))
    .child(label("Weather location (blank to unset)", move || {
      text_style(t, 13.0, p().muted)
    }))
    .child(
      Row::new()
        .gap(8)
        .align(Align::Center)
        .child(
          TextInput::new(draft)
            .placeholder("City, e.g. Tel Aviv")
            .focus(move || editing.get())
            .style(move || {
              text_style(t, 14.0, p().fg_bright)
                .grow(1.0)
                .padding(6, 10)
                .radius(8.0)
                .background(p().mantle)
                .border(1.0, p().blue.with_alpha(0.7))
            })
            .on_accept(move |_, text: &str| save_edit(text)),
        )
        .child(
          Button::new(label("Save", move || text_style(t, 13.0, p().fg_bright)))
            .style(move || {
              Style::new()
                .padding(6, 10)
                .radius(8.0)
                .background(p().accent_soft)
                .border(1.0, p().blue.with_alpha(0.5))
            })
            .on_click(move |_| save_edit(&draft.get_untracked())),
        )
        .child(
          Button::new(label("Clear", move || text_style(t, 13.0, p().muted)))
            .style(move || Style::new().padding(6, 10).radius(8.0).background(p().card2))
            .on_click(move |_| save_edit("")),
        ),
    );

  let weather_view = Column::new()
    .visible(move || !editing.get())
    .child(forecast_view(cx, shell, t, place, start_edit).visible(move || place.with(Option::is_some)))
    .child(unset_view(cx, t, start_edit).visible(move || place.with(Option::is_none)));

  let content = Column::new()
    .child(boxed(
      62.0,
      label(
        move || clock.get().strftime("%H:%M").to_string(),
        move || {
          let font = theme::font(62.0).weight(300).letter_spacing(-1.9).features(TNUM);
          text_style(t, 62.0, p().fg_bright).font(font)
        },
      ),
    ))
    .child(Row::new().style(Style::new().height(6.0)))
    .child(boxed(
      20.0,
      label(
        move || clock.get().strftime("%A, %-d %B").to_string(),
        move || text_style(t, 14.0, p().muted),
      ),
    ))
    .child(Row::new().style(Style::new().height(16.0)))
    .child(Row::new().style(move || Style::new().height(1.0).background(p().line).transition(t.canim())))
    .child(Row::new().style(Style::new().height(14.0)))
    .child(
      Stack::new()
        .style(Style::new().height(122.0))
        .child(weather_view)
        .child(editor),
    )
    // The card keeps the height it had with the hourly tiles (42 + 14 + 68).
    .child(Row::new().style(Style::new().height(2.0)));
  dash_card(cx, shell, order, width, content)
}

fn unset_view(cx: &Cx, t: Theme, start_edit: impl Fn(&Cx) + Clone + 'static) -> Column {
  let p = move || t.pal.get();
  Column::new()
    .gap(10)
    .child(boxed(
      64.0,
      Row::new()
        .align(Align::Center)
        .child(glyph(cx, 0xF18F6, 56.0, move || p().comment)),
    ))
    .child(
      Column::new()
        .child(boxed(
          24.0,
          label("Weather location: UNSET", move || text_style(t, 16.0, p().muted)),
        ))
        .child(boxed(
          24.0,
          Button::new(label("Set location...", move || text_style(t, 14.0, p().blue))).on_click(start_edit),
        )),
    )
}

fn forecast_view(
  cx: &Cx,
  shell: Shell,
  t: Theme,
  place: Memo<Option<String>>,
  start_edit: impl Fn(&Cx) + Clone + 'static,
) -> Column {
  let p = move || t.pal.get();
  // fetched while the dashboard is open and a place is set, at most every 30 minutes
  let forecast = cx.weather(move || place.get().map(Location::Place), Units::Metric);
  let now = move || forecast.with(|w| w.current.clone());
  let today = move || forecast.with(|w| w.daily.first().cloned());
  let ready = move || forecast.with(|w| w.current.is_some());
  // calm loading state: a dim glyph breathing until the first fetch lands
  let breathing = move || place.with(Option::is_some) && !ready() && shell.shown.get() && !t.solid.get();
  const SINE: fn(u32) -> Transition = |ms| Transition::new(ms).easing(Easing::InOutSine);
  let breath = cx.sequence_loop(
    1.0,
    breathing,
    vec![Step::to(0.45, SINE(1100)), Step::to(1.0, SINE(1100))],
  );
  let fade = cx.animate(
    move || if ready() { 1.0 } else { 0.0 },
    move || Transition::new(t.ms(260)).easing(Easing::Linear),
  );

  let city = move || place.get().unwrap_or_default();
  let now_weather = Column::new()
    .gap(10)
    .visible(ready)
    .style(move || Style::new().opacity(fade.get()))
    .child(
      Row::new()
        .gap(16)
        .align(Align::Center)
        .child(glyph(
          cx,
          move || now().map_or(0, |n| glyph_for(n.condition, n.is_day)),
          56.0,
          move || p().yellow,
        ))
        .child(boxed(
          64.0,
          label(
            move || now().map(|n| format!("{}°", n.temperature.round())).unwrap_or_default(),
            move || text_style(t, 52.0, p().fg_bright).font(theme::font(52.0).weight(300)),
          ),
        )),
    )
    .child(
      Column::new()
        .child(boxed(
          24.0,
          Button::new(label(
            move || {
              now()
                .map(|n| format!("{} · {}", describe(n.condition), city()))
                .unwrap_or_default()
            },
            move || text_style(t, 16.0, p().muted),
          ))
          .on_click(start_edit.clone()),
        ))
        .child(boxed(
          24.0,
          label(
            move || {
              now()
                .zip(today())
                .map(|(n, d)| {
                  let (high, low) = (d.temperature_max.round(), d.temperature_min.round());
                  format!("H {high}° L {low}° · humidity {:.0}%", n.humidity)
                })
                .unwrap_or_default()
            },
            move || text_style(t, 16.0, p().muted),
          ),
        )),
    );
  let loading = Column::new()
    .gap(10)
    .visible(move || !ready())
    .child(boxed(
      64.0,
      Row::new()
        .style(move || Style::new().opacity(breath.value().get()))
        .child(glyph(cx, 0xF18F6, 56.0, move || p().comment)),
    ))
    .child(
      Column::new()
        .child(boxed(
          24.0,
          label("Checking the sky…", move || text_style(t, 16.0, p().muted)),
        ))
        .child(boxed(
          24.0,
          Button::new(label(city, move || text_style(t, 16.0, p().comment))).on_click(start_edit),
        )),
    );

  Column::new().child(
    Stack::new()
      .style(Style::new().height(122.0))
      .child(now_weather)
      .child(loading),
  )
}
