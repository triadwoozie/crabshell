//! [`Button`] and its handlers.

use std::rc::Rc;

use crabshell_reactive::Signal;

use super::{Common, Element, ElementChild, ElementKind, Widget, style_method};
use crate::cx::Cx;
use crate::dnd::DragContent;
use crate::geometry::Point;
use crate::input::{
  CursorShape, Drag, DragValue, DropTarget, Handler, Handlers, Pinch, PointerButton, Wheel,
};
use crate::keyboard::KeyEvent;
use crate::prop::{IntoProp, Prop};
use crate::style::Style;

pub(crate) struct ButtonProps {
  pub(crate) hover_style: Option<Prop<Style>>,
  pub(crate) pressed_style: Option<Prop<Style>>,
  pub(crate) focus_style: Option<Prop<Style>>,
  pub(crate) hovered: Option<Signal<bool>>,
  pub(crate) pressed: Option<Signal<bool>>,
  pub(crate) position: Option<Signal<Option<Point>>>,
  pub(crate) enabled: Option<Prop<bool>>,
  pub(crate) focus: Option<Prop<bool>>,
  pub(crate) cursor: Option<Prop<CursorShape>>,
  pub(crate) drag_data: Option<Prop<Option<DragValue>>>,
  pub(crate) drop_hovered: Option<Signal<bool>>,
  pub(crate) handlers: Handlers,
  /// Set by a slider on its body, for a screen reader.
  pub(crate) value: Option<crate::slider::Range>,
}

/// A clickable box around one child, which it centers.
///
/// While the pointer is over it, `hover_style` is laid over its style, and
/// while it is also held down, `pressed_style` on top of that. Handlers run
/// on the main thread and receive the button's [`Cx`]. A handler that panics
/// is logged and never called again.
pub struct Button {
  pub(crate) button: ButtonProps,
  common: Common,
  child: Box<dyn Widget>,
}

impl Button {
  /// A button around `child`.
  pub fn new(child: impl Widget) -> Button {
    Button {
      child: Box::new(child),
      button: ButtonProps {
        hover_style: None,
        pressed_style: None,
        focus_style: None,
        hovered: None,
        pressed: None,
        position: None,
        enabled: None,
        focus: None,
        cursor: None,
        drag_data: None,
        drop_hovered: None,
        handlers: Handlers::default(),
        value: None,
      },
      common: Common::default(),
    }
  }

  /// Sets the style laid over the normal one while the pointer is over the
  /// button.
  pub fn hover_style(mut self, style: impl IntoProp<Style>) -> Button {
    self.button.hover_style = Some(style.into_prop());
    self
  }

  /// Shares whether the pointer is over the button: the button sets
  /// `hovered` to `true` while the pointer is over it or anything inside
  /// it, buttons too, and back to `false` when it leaves, the window loses
  /// it, or the button goes. Unlike `hover_style`, which only the deepest
  /// button under the pointer shows, an outer button stays hovered while
  /// the pointer is over one inside it, so it can show controls on hover.
  /// A drag of this button or one inside it keeps it hovered until the
  /// release.
  pub fn hovered(mut self, hovered: Signal<bool>) -> Button {
    self.button.hovered = Some(hovered);
    self
  }

  /// Shares whether the button is held: the button sets `pressed` to
  /// `true` at a left press or touch on it and back to `false` at the
  /// release, wherever the pointer is then, as Qt's `MouseArea.pressed`,
  /// so a config can scale what is inside it while it is held. A press
  /// that is cancelled lets go too: the pointer leaves the window, a
  /// scroll view takes the drag, or the button is turned off, hidden or
  /// removed. The button's own drag keeps it held. A press on a button
  /// inside it holds that one instead. Written only on a change; the
  /// signal belongs to the config, and the button repaints nothing for
  /// it.
  pub fn pressed(mut self, pressed: Signal<bool>) -> Button {
    self.button.pressed = Some(pressed);
    self
  }

  /// Sets the style laid over the hover style while the button is held
  /// down.
  pub fn pressed_style(mut self, style: impl IntoProp<Style>) -> Button {
    self.button.pressed_style = Some(style.into_prop());
    self
  }

  /// Sets the style laid over the normal one while the button has the
  /// keyboard focus, which Tab moves between buttons.
  pub fn focus_style(mut self, style: impl IntoProp<Style>) -> Button {
    self.button.focus_style = Some(style.into_prop());
    self
  }

  /// Runs `handler` for each key pressed while the button has the
  /// keyboard focus. It returns `true` when it used the key; otherwise the
  /// window's `on_key` gets it, and then Tab, Enter and Space do what
  /// they do by default.
  pub fn on_key(mut self, handler: impl Fn(&Cx, &KeyEvent) -> bool + 'static) -> Button {
    self.button.handlers.key = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` as soon as the left button goes down over this
  /// button, while it is held: the time to call
  /// [`Cx::start_move`](crate::Cx::start_move), as a title bar does.
  pub fn on_press(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.press = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` with the button as soon as any pointer button goes
  /// down over this button, as a `MouseArea` taking every button: a click
  /// catcher that closes a panel at the first press. A left press or a
  /// touch runs it after `on_press`. It runs only for the press that
  /// starts a hold, not for a second button pressed while one is held, and
  /// not for a left press or a touch on a scroll bar, which the bar takes;
  /// the other buttons reach the button under it. Only the innermost
  /// enabled button under the pointer gets it, and a disabled one lets it
  /// through to the button around it.
  pub fn on_any_press(mut self, handler: impl Fn(&Cx, PointerButton) + 'static) -> Button {
    self.button.handlers.any_press = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` when the left button comes up after going down on
  /// this button, wherever the pointer is by then, before `on_click`.
  pub fn on_release(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.release = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` when the left button is pressed and released over this
  /// button, unless that ended a drag or a long press, or made a double
  /// click.
  pub fn on_click(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.click = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` instead of a second `on_click` when a click comes
  /// within 400 ms and 5 logical pixels of the one before, as Qt's
  /// defaults say. A third click starts over. Without it, every click
  /// runs `on_click`.
  pub fn on_double_click(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.double_click = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` once the left button has been held on this button for
  /// 800 ms without moving 10 logical pixels, as Qt's press and hold. The
  /// release after it doesn't click, though moving on can still drag.
  pub fn on_long_press(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.long_press = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` when the pointer moves onto this button or anything
  /// inside it by itself, once until it leaves. A button that a layout,
  /// a scroll or a window opening brings under a still pointer gets it at
  /// the pointer's next move, so a list's pick can follow the pointer
  /// without jumping to whatever row slides under it as the list changes.
  /// [`hovered`](Self::hovered) still follows every change.
  pub fn on_hover(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.hover = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` as the left button drags this button: a
  /// [`DragPhase::Start`](crate::DragPhase::Start) once it moves 10
  /// logical pixels from where it went down, a `Move` for each motion
  /// after, and an `End` when it comes up, the pointer leaves the window,
  /// or the button is disabled. A button with no `on_click`,
  /// `on_double_click` or `on_long_press` starts at the press instead, so
  /// a slider moves from the first touch.
  ///
  /// While it drags, the button gets every motion, even outside itself or
  /// the window, stays hovered, and doesn't click.
  pub fn on_drag(mut self, handler: impl Fn(&Cx, Drag) + 'static) -> Button {
    self.button.handlers.drag = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` when the right button is pressed and released over this
  /// button.
  pub fn on_right_click(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.right_click = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` when the middle button is pressed and released over
  /// this button.
  pub fn on_middle_click(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.middle_click = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` when the mouse's back side button is pressed and
  /// released over this button.
  pub fn on_back(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.back = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` when the mouse's forward side button is pressed and
  /// released over this button.
  pub fn on_forward(mut self, handler: impl Fn(&Cx) + 'static) -> Button {
    self.button.handlers.forward = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` with whole scroll steps while the pointer is over this
  /// button: positive for up, negative for down. A mouse wheel gives one
  /// step per notch; touchpad scrolling gives one step per 15 logical
  /// pixels. Sideways scrolling gives none.
  pub fn on_scroll(mut self, handler: impl Fn(&Cx, i32) + 'static) -> Button {
    self.button.handlers.scroll = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` with every scroll event while the pointer is over
  /// this button, on both axes: a wheel's notches, a touchpad's pixels,
  /// where it came from, and the `stop` when the fingers lift. Positive
  /// is down and right. With `on_scroll` too, both run.
  pub fn on_wheel(mut self, handler: impl Fn(&Cx, Wheel) + 'static) -> Button {
    self.button.handlers.wheel = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` for touchpad pinch gestures (`zwp_pointer_gestures_v1`)
  /// started while the pointer is over this button or anything inside it.
  /// Reports `Begin`, `Update` (with scale, cumulative clockwise rotation in
  /// degrees, and center delta), and `End` or `Cancel`.
  pub fn on_pinch(mut self, handler: impl Fn(&Cx, Pinch) + 'static) -> Button {
    self.button.handlers.pinch = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Shares where the pointer is: the button writes `position`, in its
  /// own coordinates with (0, 0) at its top-left, while the pointer is
  /// over it or anything inside it, and `None` when it leaves. While a
  /// button inside it, or this one, is dragged, it follows the pointer
  /// wherever it goes, even outside the button. It is written only on a
  /// change.
  pub fn pointer_position(mut self, position: Signal<Option<Point>>) -> Button {
    self.button.position = Some(position);
    self
  }

  /// Turns the button on or off; it is on by default. Off, none of its
  /// handlers run, it shows no hover, pressed or focus style and the
  /// default cursor, and Tab skips it. The pointer passes through it to
  /// the button around it, as through a disabled Qt `MouseArea`. Turning
  /// it off while it is held lets go, ending a drag with its `End`, and
  /// drops its focus.
  pub fn enabled(mut self, enabled: impl IntoProp<bool>) -> Button {
    self.button.enabled = Some(enabled.into_prop());
    self
  }

  /// Takes the keyboard focus whenever this turns true, as
  /// [`TextInput::focus`](crate::TextInput::focus) does. Tab and a field
  /// may take it away again.
  pub fn focus(mut self, focus: impl IntoProp<bool>) -> Button {
    self.button.focus = Some(focus.into_prop());
    self
  }

  /// Makes a drag of this button carry `data`, which a button whose
  /// [`on_drop`](Self::on_drop) takes a `T` is given when the drag is
  /// released over it. A closure is read as it changes, and a drop gets
  /// the value it holds at the release. While it holds a value, the button
  /// drags as one with [`on_drag`](Self::on_drag) does, and its `on_drag`
  /// still runs, so it can follow the pointer with a translate; its `End`
  /// says whether it was dropped. While it holds `None`, the button acts as
  /// if it had no data: it clicks, and drags only with its own `on_drag`,
  /// so `editing.get().then_some(id)` drags only in an edit mode. Once
  /// the pointer leaves the window, the drag reaches buttons in the
  /// shell's other windows too, and other programs see one they can't
  /// take.
  pub fn drag_data<T: Clone + 'static>(mut self, data: impl IntoProp<Option<T>>) -> Button {
    let data = data
      .into_prop()
      .map(|data| data.map(|value| Rc::new(value) as DragValue));
    self.button.drag_data = Some(data);
    self
  }

  /// Runs `handler` with a copy of the [`drag_data`](Self::drag_data) of a
  /// drag released over this button, or over anything inside it, when
  /// that data is a `T`. Data of any other type passes over it, as if it
  /// weren't there. The deepest button under the pointer that takes it is
  /// the one dropped on, and the dragged button never takes its own.
  pub fn on_drop<T: Clone + 'static>(mut self, handler: impl Fn(&Cx, T) + 'static) -> Button {
    let take = move |cx: &Cx, value: &dyn std::any::Any| {
      if let Some(value) = value.downcast_ref::<T>() {
        handler(cx, value.clone());
      }
    };
    self.button.handlers.drop = Some(DropTarget {
      accepts: std::any::TypeId::of::<T>(),
      handler: Rc::new(Handler::new(take)),
      name: "on_drop",
    });
    self
  }

  /// Makes a drag of this button carry `content`, as
  /// [`drag_data`](Self::drag_data) does, to buttons in any of the
  /// shell's windows and, once the pointer leaves the window, to other
  /// programs, as text or a URI list. It replaces any `drag_data`.
  pub fn drag_content(self, content: impl IntoProp<Option<DragContent>>) -> Button {
    self.drag_data(content)
  }

  /// Runs `handler` with what a drag from another program, or a
  /// [`drag_content`](Self::drag_content) of the shell's, carries when it
  /// is released over this button: URIs when the program offers them,
  /// else text. It replaces any [`on_drop`](Self::on_drop).
  pub fn on_drop_content(mut self, handler: impl Fn(&Cx, DragContent) + 'static) -> Button {
    self = self.on_drop(handler);
    if let Some(target) = &mut self.button.handlers.drop {
      target.name = "on_drop_content";
    }
    self
  }

  /// Shares whether a drop is waiting: the button writes `hovered` true
  /// while a drag whose data its [`on_drop`](Self::on_drop) would take is
  /// over it, as Qt's `DropArea.containsDrag`, and false when the drag
  /// leaves, ends, or either button goes, is hidden or is turned off.
  pub fn drop_hovered(mut self, hovered: Signal<bool>) -> Button {
    self.button.drop_hovered = Some(hovered);
    self
  }

  /// Sets the cursor shown over the button, instead of the pointing hand.
  /// While the button drags, the pointing hand and the open hand show as
  /// the grabbing hand until the release; any other shape stays.
  pub fn cursor(mut self, cursor: impl IntoProp<CursorShape>) -> Button {
    self.button.cursor = Some(cursor.into_prop());
    self
  }

  style_method!();
}

impl Widget for Button {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Button",
      common: self.common,
      kind: ElementKind::Button(Box::new(self.button)),
      children: vec![ElementChild::One(Box::new(self.child.into_element()))],
    }
  }
}
