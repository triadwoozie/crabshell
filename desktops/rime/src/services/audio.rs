use crabshell::prelude::*;

#[derive(Clone, Copy)]
pub struct Audio {
  sink: ReadSignal<Option<Sink>>,
  pub ready: Memo<bool>,
  pub percent: Memo<u32>,
  pub muted: Memo<bool>,
}

impl Audio {
  pub fn new(cx: &Cx) -> Audio {
    let audio = cx.audio();
    let sink = audio.default_sink();
    Audio {
      sink,
      ready: cx.memo(move || sink.with(Option::is_some)),
      percent: cx.memo(move || sink.with(|s| s.as_ref().map_or(0, |s| s.volume_percent))),
      muted: cx.memo(move || sink.with(|s| s.as_ref().is_some_and(|s| s.muted))),
    }
  }

  pub fn glyph(self) -> u32 {
    let percent = self.percent.get();
    if self.muted.get() || percent == 0 {
      0xF075F
    } else if percent < 34 {
      0xF057F
    } else if percent < 67 {
      0xF0580
    } else {
      0xF057E
    }
  }

  fn sink_name(self) -> Option<String> {
    self.sink.with_untracked(|s| s.as_ref().map(|s| s.name.clone()))
  }

  /// v from 0 to 1. Unmutes, as rime's setVolume does.
  pub fn set_volume(self, cx: &Cx, v: f32) {
    let Some(name) = self.sink_name() else { return };
    cx.audio().set_sink_mute(&name, false);
    cx.audio()
      .set_sink_volume(&name, (v.clamp(0.0, 1.0) * 100.0).round() as u32);
  }

  /// Steps by d (0.05 is 5 %), landing on a multiple of 5 %.
  pub fn step(self, cx: &Cx, d: f32) {
    let volume = self.percent.get_untracked() as f32 / 100.0;
    self.set_volume(cx, ((volume + d) * 20.0).round() / 20.0);
  }

  pub fn toggle_mute(self, cx: &Cx) {
    cx.audio().toggle_mute();
  }
}
