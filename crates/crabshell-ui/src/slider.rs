//! [`Slider`], a handle dragged along a track, made of a [`Button`] and
//! boxes that share the track's free space by `grow`, so the handle sits
//! at its fraction of the way with no size worked out by hand.

use std::cell::Cell;
use std::rc::Rc;

use crabshell_reactive::{Memo, Signal, untrack};

use crate::animation::Transition;
use crate::cx::Cx;
use crate::input::{Drag, DragPhase, PIXELS_PER_STEP, Wheel};
use crate::keyboard::{Key, KeyEvent};
use crate::prop::{IntoProp, Prop};
use crate::scroll::Built;
use crate::style::Style;
use crate::widgets::{Align, Button, Column, Common, Element, Row, Stack, Widget};

/// A shared style property, or the empty style when unset.
type StyleFn = Rc<dyn Fn() -> Style>;

/// Builds a widget a slider lays over one of its parts.
type Part = Rc<dyn Fn(&Cx) -> Box<dyn Widget>>;

/// A value picked by dragging a handle along a track, as Qt's `Slider`.
/// The slider writes the value back to its signal, and setting the signal
/// moves the handle.
///
/// A press anywhere on the slider moves the value there and drags it from
/// there. The wheel moves it one wheel step a notch, by default the step,
/// or a twentieth of the range when it has no step, and a touchpad in
/// proportion; so do the arrow keys while it has the keyboard focus, which
/// Tab gives it. The value written is always within the range, at or under
/// the limit, and on a step, and only a change is written. A value set
/// from outside the range shows at that end, and NaN at the start.
///
/// It draws nothing until styled: `style` sets the track, 4 logical
/// pixels thick unless it sets a size across, `fill_style` the part from
/// the start to the handle, and `handle_style` the handle, 16 by 16
/// unless it sets a size. The slider places itself as any widget does
/// from `style`'s size along the track, 120 by default, and its `grow`,
/// `shrink`, `basis`, alignment and absolute place, and the track
/// stretches along it, so `grow(1.0)` fills a row's free space as Qt's
/// `Layout.fillWidth` does. Across, it is as thick as the track or the
/// handle, whichever is larger. [`track`](Self::track),
/// [`fill`](Self::fill) and [`handle`](Self::handle) lay widgets of your
/// own over those parts.
///
/// ```
/// use crabshell_ui::{Color, Cx, Slider, Style};
///
/// const TRACK: Style = Style::new().width(200.0).height(4.0).radius(2.0)
///     .background(Color::rgb(0x45, 0x47, 0x5a));
/// const FILL: Style = Style::new().radius(2.0).background(Color::rgb(0x89, 0xb4, 0xfa));
/// const HANDLE: Style = Style::new().radius(8.0).background(Color::rgb(0xcd, 0xd6, 0xf4));
///
/// fn volume(cx: &Cx) -> Slider {
///     let volume = cx.signal(50.0);
///     Slider::new(volume).range(0.0, 100.0).step(5.0)
///         .style(TRACK).fill_style(FILL).handle_style(HANDLE)
/// }
/// ```
pub struct Slider {
  props: SliderProps,
  common: Common,
}

struct SliderProps {
  value: Signal<f32>,
  min: Option<Prop<f32>>,
  max: Option<Prop<f32>>,
  step: Option<Prop<f32>>,
  limit: Option<Prop<Option<f32>>>,
  wheel_step: Option<Prop<f32>>,
  vertical: Option<Prop<bool>>,
  enabled: Option<Prop<bool>>,
  style: Option<Prop<Style>>,
  fill_style: Option<Prop<Style>>,
  handle_style: Option<Prop<Style>>,
  dragging: Option<Signal<bool>>,
  transition: Option<Prop<Transition>>,
  parts: [Option<Part>; 3],
}

/// The track's size when its style sets none, along and across.
const TRACK: (f32, f32) = (120.0, 4.0);

/// The handle's size when its style sets none.
const HANDLE: f32 = 16.0;

/// The parts of the range the wheel and the keys move a slider without a
/// step.
const PARTS: f32 = 20.0;

impl Slider {
  /// A slider showing `value` and writing it back as it is dragged.
  pub fn new(value: Signal<f32>) -> Slider {
    Slider {
      props: SliderProps {
        value,
        min: None,
        max: None,
        step: None,
        limit: None,
        wheel_step: None,
        vertical: None,
        enabled: None,
        style: None,
        fill_style: None,
        handle_style: None,
        dragging: None,
        transition: None,
        parts: [None, None, None],
      },
      common: Common::default(),
    }
  }

  /// Sets the values at the start and the end, 0 and 1 by default. A range
  /// whose end isn't above its start holds only the start.
  pub fn range(mut self, min: impl IntoProp<f32>, max: impl IntoProp<f32>) -> Slider {
    self.props.min = Some(min.into_prop());
    self.props.max = Some(max.into_prop());
    self
  }

  /// Snaps the value to whole steps from the start of the range. 0, the
  /// default, or a step that isn't a number above 0, slides freely.
  pub fn step(mut self, step: impl IntoProp<f32>) -> Slider {
    self.props.step = Some(step.into_prop());
    self
  }

  /// Caps what a drag, the wheel, the keys or a screen reader can set,
  /// below the range's end, as a brightness slider held to half in a power
  /// saver mode; the track still shows the whole range. `None`, the
  /// default, a cap that isn't a number or one past the end is the end,
  /// and one under the start is the start. With a step, a cap between
  /// steps stops at the step under it. A value set from outside past the
  /// cap shows where it is, and the next move from there lands at or
  /// under the cap.
  pub fn limit(mut self, max: impl IntoProp<Option<f32>>) -> Slider {
    self.props.limit = Some(max.into_prop());
    self
  }

  /// Sets how far one wheel notch or arrow key moves the value, so a
  /// slider of whole steps can move 5 a notch. By default, or when it
  /// isn't a number above 0, it is the step, or a twentieth of the range
  /// without one. With a step, it is rounded to a whole number of steps,
  /// at least one, so 4 on a step of 10 moves 10 and 25 moves 30 (half
  /// rounds away from zero).
  pub fn wheel_step(mut self, step: impl IntoProp<f32>) -> Slider {
    self.props.wheel_step = Some(step.into_prop());
    self
  }

  /// Makes the slider run from the bottom up instead of left to right.
  pub fn vertical(mut self, vertical: impl IntoProp<bool>) -> Slider {
    self.props.vertical = Some(vertical.into_prop());
    self
  }

  /// Turns the slider on or off, as [`Button::enabled`]: off, nothing
  /// moves it and Tab skips it.
  pub fn enabled(mut self, enabled: impl IntoProp<bool>) -> Slider {
    self.props.enabled = Some(enabled.into_prop());
    self
  }

  /// Sets the track's style and the slider's place: the size along the
  /// track, `grow`, `shrink`, `basis`, alignment and an absolute place are
  /// the slider's own, and the rest is the track's.
  pub fn style(mut self, style: impl IntoProp<Style>) -> Slider {
    crate::prop::add_style(&mut self.props.style, style.into_prop());
    self
  }

  /// Sets the style of the part of the track from the start to the
  /// handle's middle. Its size comes from the value.
  pub fn fill_style(mut self, style: impl IntoProp<Style>) -> Slider {
    self.props.fill_style = Some(style.into_prop());
    self
  }

  /// Sets the handle's style, its width and height included.
  pub fn handle_style(mut self, style: impl IntoProp<Style>) -> Slider {
    self.props.handle_style = Some(style.into_prop());
    self
  }

  /// Lays the widget `part` builds over the track, under the fill and the
  /// handle, stretched to the track's box: a dotted line, tick marks or
  /// an icon at the start. It is built with the slider's context for the
  /// body shown, and again when [`vertical`](Self::vertical) turns it, so
  /// its state starts over then. It never changes the track's size, and
  /// it takes no pointer events of its own: the slider gets them. A panic
  /// in `part` is logged with its path, and the part shows nothing.
  pub fn track<W: Widget>(mut self, part: impl Fn(&Cx) -> W + 'static) -> Slider {
    self.props.parts[0] = Some(boxed(part));
    self
  }

  /// Lays the widget `part` builds over the fill, the part of the track
  /// from the start to the handle's middle, stretched to its box as it
  /// grows and shrinks with the value. Built as [`track`](Self::track)'s.
  pub fn fill<W: Widget>(mut self, part: impl Fn(&Cx) -> W + 'static) -> Slider {
    self.props.parts[1] = Some(boxed(part));
    self
  }

  /// Lays the widget `part` builds over the handle, stretched to its box,
  /// such as an icon in a round knob. Built as [`track`](Self::track)'s.
  pub fn handle<W: Widget>(mut self, part: impl Fn(&Cx) -> W + 'static) -> Slider {
    self.props.parts[2] = Some(boxed(part));
    self
  }

  /// Shares whether the slider is being dragged: `true` from the press
  /// until the release, as Qt's `pressed`. Written only on a change.
  pub fn dragging(mut self, dragging: Signal<bool>) -> Slider {
    self.props.dragging = Some(dragging);
    self
  }

  /// Glides the handle and the fill to a value set from outside, such as
  /// a volume changed by a key, the wheel or the arrow keys, over
  /// `transition`, a spring keeping its speed when the value changes
  /// again. While held, they follow the pointer at once. By default, or
  /// when `transition` panics, they jump.
  pub fn transition(mut self, transition: impl IntoProp<Transition>) -> Slider {
    self.props.transition = Some(transition.into_prop());
    self
  }

  crate::widgets::visibility_methods!();
}

impl Widget for Slider {
  fn into_element(self: Box<Self>) -> Element {
    let Slider {
      mut props,
      mut common,
    } = *self;
    let style = shared_style(props.style.take());
    let vertical: Rc<dyn Fn() -> bool> = match props.vertical.take() {
      Some(vertical) => vertical.shared(),
      None => Rc::new(|| false),
    };
    // The slider's own box takes what places it, so it grows and shrinks
    // in its row as any widget does, and the track stretches along it.
    let (place, shared) = (Rc::clone(&style), Rc::clone(&vertical));
    common.style = Some((move || placement(place(), shared())).into_prop());
    let mut once = Some((props, style, vertical));
    // A keyed list of one gives the slider a context for its memos.
    let mut element = Box::new(Stack::new().children_keyed(
      || vec![()],
      |_| (),
      move |cx, _| {
        Built(once.take().map(|(props, style, vertical)| {
          Box::new(build(cx, props, style, vertical)).into_element()
        }))
      },
    ))
    .into_element();
    element.name = "Slider";
    element.common = common;
    element
  }
}

/// Where a slider is and how it moves, shared by its handlers.
#[derive(Clone, Copy)]
pub(crate) struct Range {
  pub(crate) value: Signal<f32>,
  min: Memo<f32>,
  max: Memo<f32>,
  step: Memo<f32>,
  limit: Memo<Option<f32>>,
  wheel_step: Memo<f32>,
}

impl Range {
  /// The start and end, the end never below the start. A bound that
  /// isn't a number, or whose closure panicked first, is 0.
  fn bounds(self) -> (f32, f32) {
    let number = |n: Option<f32>| n.filter(|n| !n.is_nan()).unwrap_or(0.0);
    let min = number(self.min.try_get());
    (min, number(self.max.try_get()).max(min))
  }

  /// The range and value as a screen reader reads them, the value within
  /// the range.
  pub(crate) fn access(self) -> crate::access::AccessValue {
    untrack(|| {
      let (min, max) = self.bounds();
      crate::access::AccessValue {
        min: f64::from(min),
        max: f64::from(max),
        current: f64::from(self.now().clamp(min, max)),
        increment: f64::from(self.unit()),
      }
    })
  }

  /// How far along the value is, from 0 to 1.
  fn fraction(self) -> f32 {
    let (min, max) = self.bounds();
    let value = self.value.get();
    if max > min && !value.is_nan() {
      ((value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
      0.0
    }
  }

  /// One step of the wheel or the keys: the wheel step in whole steps,
  /// at least one, when there is a step.
  fn unit(self) -> f32 {
    let (min, max) = self.bounds();
    let wheel =
      untrack(|| self.wheel_step.try_get()).filter(|step| step.is_finite() && *step > 0.0);
    match (wheel, self.snap()) {
      (Some(wheel), Some(step)) => (wheel / step).round().max(1.0) * step,
      (Some(wheel), None) => wheel,
      (None, Some(step)) => step,
      (None, None) => (max - min) / PARTS,
    }
  }

  /// The highest value a move can write: the limit within the range,
  /// down to a step when there is one, so the value stays on a step.
  fn cap(self) -> f32 {
    let (min, max) = self.bounds();
    match untrack(|| self.limit.try_get()).flatten() {
      Some(limit) if limit < max => match self.snap() {
        Some(step) => (min + ((limit - min) / step).floor() * step).max(min),
        None => limit.max(min),
      },
      _ => max,
    }
  }

  /// The step, unless it slides freely.
  fn snap(self) -> Option<f32> {
    untrack(|| self.step.try_get()).filter(|step| step.is_finite() && *step > 0.0)
  }

  /// The value read now, NaN as the start, outside any binding.
  fn now(self) -> f32 {
    untrack(|| {
      let (min, _) = self.bounds();
      self.value.try_get().filter(|v| !v.is_nan()).unwrap_or(min)
    })
  }

  /// Writes `value`, within the range, at or under the cap and on a
  /// step, if that changes it.
  pub(crate) fn write(self, value: f32) {
    untrack(|| {
      let (min, _) = self.bounds();
      let mut value = if value.is_nan() { min } else { value };
      if let Some(step) = self.snap() {
        value = min + ((value - min) / step).round() * step;
      }
      let value = value.max(min).min(self.cap());
      if self.value.try_get() != Some(value) {
        self.value.try_set(value);
      }
    });
  }

  /// Writes the value `t` of the way along.
  fn write_fraction(self, t: f32) {
    let (min, max) = untrack(|| self.bounds());
    self.write(min + t.clamp(0.0, 1.0) * (max - min));
  }
}

/// The fields of a slider's `style` that place the slider in its parent:
/// its size along the track, at least, at most and by default 120, how it
/// grows and shrinks, its alignment and an absolute place.
fn placement(style: Style, vertical: bool) -> Style {
  let place = Style {
    grow: style.grow,
    shrink: style.shrink,
    basis: style.basis,
    align_self: style.align_self,
    justify_self: style.justify_self,
    left: style.left,
    top: style.top,
    right: style.right,
    bottom: style.bottom,
    ..Style::new()
  };
  if vertical {
    Style {
      height: Some(style.height.unwrap_or(TRACK.0)),
      min_height: style.min_height,
      max_height: style.max_height,
      ..place
    }
  } else {
    Style {
      width: Some(style.width.unwrap_or(TRACK.0)),
      min_width: style.min_width,
      max_width: style.max_width,
      ..place
    }
  }
}

/// The track's own style: `style` without what places the slider, as
/// long as the slider and as thick as `style` says, by default 4.
fn track_style(style: Style, column: bool) -> Style {
  let style = Style {
    grow: None,
    shrink: None,
    basis: None,
    left: None,
    top: None,
    right: None,
    bottom: None,
    ..style
  };
  let across = TRACK.1;
  if column {
    Style {
      width: Some(style.width.unwrap_or(across)),
      height: None,
      min_height: None,
      max_height: None,
      align_self: Some(Align::Stretch),
      justify_self: Some(Align::Center),
      ..style
    }
  } else {
    Style {
      height: Some(style.height.unwrap_or(across)),
      width: None,
      min_width: None,
      max_width: None,
      align_self: Some(Align::Center),
      justify_self: Some(Align::Stretch),
      ..style
    }
  }
}

fn build(cx: &Cx, props: SliderProps, style: StyleFn, vertical: Rc<dyn Fn() -> bool>) -> Button {
  let SliderProps {
    value,
    min,
    max,
    step,
    limit,
    wheel_step,
    enabled,
    style: _,
    vertical: _,
    fill_style,
    handle_style,
    dragging,
    transition,
    parts,
  } = props;
  let range = Range {
    value,
    min: cx.memo(shared_or(min, 0.0)),
    max: cx.memo(shared_or(max, 1.0)),
    step: cx.memo(shared_or(step, 0.0)),
    limit: cx.memo(shared_or(limit, None)),
    wheel_step: cx.memo(shared_or(wheel_step, 0.0)),
  };
  if let Some(dragging) = dragging {
    // Kept under the slider's context, so it drops when the slider goes.
    cx.signal(LetGo(dragging));
  }
  let vertical = cx.memo(move || vertical());
  let fill_style = shared_style(fill_style);
  let handle = {
    let handle_style = shared_style(handle_style);
    cx.memo(move || {
      Style::new()
        .width(HANDLE)
        .height(HANDLE)
        .merge(handle_style())
        .shrink(0.0)
    })
  };
  let held = cx.signal(false);
  let fraction = match transition {
    None => cx.memo(move || range.fraction()),
    Some(transition) => {
      let transition = transition.shared();
      let transition = cx.memo(move || transition());
      let instant = Transition::new(0);
      let glide = cx.animate(
        move || range.fraction(),
        move || {
          if held.get_untracked() {
            instant
          } else {
            transition.try_get().unwrap_or(instant)
          }
        },
      );
      cx.memo(move || glide.get())
    }
  };

  let on_drag = move |_: &Cx, drag: Drag| {
    held.set(drag.phase != DragPhase::End);
    if let Some(dragging) = dragging {
      let held = drag.phase != DragPhase::End;
      if untrack(|| dragging.try_get()) != Some(held) {
        dragging.try_set(held);
      }
    }
    if drag.phase == DragPhase::End {
      return;
    }
    let vertical = untrack(|| vertical.try_get()) == Some(true);
    let handle = untrack(|| handle.get());
    let (at, length, size) = if vertical {
      (drag.position.y, drag.size.height, handle.height)
    } else {
      (drag.position.x, drag.size.width, handle.width)
    };
    let size = size.unwrap_or(HANDLE).max(0.0);
    // The handle's middle follows the pointer.
    let travel = length - size;
    let t = if travel > 0.0 {
      (at - size / 2.0) / travel
    } else if length > 0.0 {
      at / length
    } else {
      0.0
    };
    range.write_fraction(if vertical { 1.0 - t } else { t });
  };
  // Whole steps of a wheel or touchpad that haven't added up yet.
  let partial = Cell::new(0.0_f32);
  let on_wheel = move |_: &Cx, wheel: Wheel| {
    // Up and right move it up.
    let notches = wheel.x.notches - wheel.y.notches;
    let steps = if notches != 0.0 {
      notches
    } else {
      (wheel.x.pixels - wheel.y.pixels) / PIXELS_PER_STEP
    };
    if !steps.is_finite() {
      return;
    }
    let unit = untrack(|| range.unit());
    if range.snap().is_some() {
      let total = partial.get() + steps;
      let whole = total.trunc();
      partial.set(total - whole);
      if whole != 0.0 {
        range.write(range.now() + whole * unit);
      }
    } else if steps != 0.0 {
      range.write(range.now() + steps * unit);
    }
    if wheel.x.stop || wheel.y.stop {
      partial.set(0.0);
    }
  };
  let on_key = move |_: &Cx, event: &KeyEvent| {
    let steps = match event.key {
      Key::Left | Key::Down => -1.0,
      Key::Right | Key::Up => 1.0,
      _ => return false,
    };
    range.write(range.now() + steps * untrack(|| range.unit()));
    true
  };

  // A button centers its child, so the body stretches to it by hand.
  const FILL: Style = Style::new().grow(1.0).align_self(Align::Stretch);
  // Keyed by the orientation, so only the shown body is built. It lies
  // flat when `vertical` panicked.
  let body = Stack::new().style(FILL).children_keyed(
    move || vec![vertical.try_get() == Some(true)],
    |column| *column,
    move |_, column| {
      let parts = Parts {
        style: Rc::clone(&style),
        fill_style: Rc::clone(&fill_style),
        handle,
        fraction,
        column: column.get_untracked(),
        layers: parts.clone().map(layer),
      };
      parts.area()
    },
  );
  let mut button = Button::new(body)
    .on_drag(on_drag)
    .on_wheel(on_wheel)
    .on_key(on_key);
  if let Some(enabled) = enabled {
    button = button.enabled(enabled);
  }
  button.button.value = Some(range);
  button
}

/// Writes `false` to a slider's `dragging` signal when the slider goes
/// while held, as no drag `End` comes then.
struct LetGo(Signal<bool>);

impl Drop for LetGo {
  fn drop(&mut self) {
    if untrack(|| self.0.try_get()) == Some(true) {
      self.0.try_set(false);
    }
  }
}

/// What one orientation of a slider is drawn from.
struct Parts {
  style: StyleFn,
  fill_style: StyleFn,
  handle: Memo<Style>,
  fraction: Memo<f32>,
  /// Bottom to top, rather than left to right.
  column: bool,
  /// What lies over the track, the fill and the handle, when set.
  layers: [Option<Stack>; 3],
}

impl Parts {
  /// The track with its fill, and over it the handle, in one cell.
  fn area(self) -> Stack {
    let Parts {
      style,
      fill_style,
      handle,
      fraction,
      column,
      layers: [track, over_fill, over_handle],
    } = self;
    let half = move || {
      let handle = handle.get();
      let size = if column { handle.height } else { handle.width };
      size.unwrap_or(HANDLE).max(0.0) / 2.0
    };
    // The free space past both halves of the handle goes before and after
    // it by the fraction, as it does around the handle below.
    let fill = Stack::new().style(move || fill_style().basis(half()).grow(fraction.get()));
    let fill = match over_fill {
      Some(layer) => fill.child(layer),
      None => fill,
    };
    let rest = Stack::new().style(move || Style::new().basis(half()).grow(1.0 - fraction.get()));
    let track_style = move || track_style(style(), column);
    let before = Stack::new().style(move || Style::new().basis(0.0).grow(fraction.get()));
    let after = Stack::new().style(move || Style::new().basis(0.0).grow(1.0 - fraction.get()));
    let knob = Stack::new().style(move || handle.get());
    let knob = match over_handle {
      Some(layer) => knob.child(layer),
      None => knob,
    };
    if column {
      Stack::new()
        .child(
          match track {
            Some(layer) => Column::new().child(layer),
            None => Column::new(),
          }
          .reverse(true)
          .style(track_style)
          .child(fill)
          .child(rest),
        )
        .child(
          Column::new()
            .reverse(true)
            .align(Align::Center)
            .child(before)
            .child(knob)
            .child(after),
        )
    } else {
      Stack::new()
        .child(
          match track {
            Some(layer) => Row::new().child(layer),
            None => Row::new(),
          }
          .style(track_style)
          .child(fill)
          .child(rest),
        )
        .child(
          Row::new()
            .align(Align::Center)
            .child(before)
            .child(knob)
            .child(after),
        )
    }
  }
}

fn boxed<W: Widget>(part: impl Fn(&Cx) -> W + 'static) -> Part {
  Rc::new(move |cx| Box::new(part(cx)))
}

/// A box stretched over its parent's, out of its flow, holding what
/// `part` builds. A track's goes first among its parent's children, so it
/// draws under the fill.
fn layer(part: Option<Part>) -> Option<Stack> {
  const OVER: Style = Style::new().left(0.0).top(0.0).right(0.0).bottom(0.0);
  let part = part?;
  // A list of one, so a part that panics takes only itself down.
  Some(
    Stack::new()
      .style(OVER)
      .children_keyed(|| vec![()], |_| (), move |cx, _| part(cx)),
  )
}

/// `prop` as a closure for a memo, or `default` when unset.
fn shared_or<T: Clone + 'static>(prop: Option<Prop<T>>, default: T) -> impl FnMut() -> T + 'static {
  let prop = prop.map(Prop::shared);
  move || prop.as_ref().map_or_else(|| default.clone(), |prop| prop())
}

fn shared_style(prop: Option<Prop<Style>>) -> StyleFn {
  match prop {
    Some(prop) => prop.shared(),
    None => Rc::new(Style::new),
  }
}
