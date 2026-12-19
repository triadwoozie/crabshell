//! Crabshell's widgets, styles, layout, text layout, hit testing and
//! invalidation.
//!
//! A bar is described with widgets and turned into a live [`Window`]:
//!
//! ```
//! use crabshell_reactive::Runtime;
//! use crabshell_ui::prelude::*;
//!
//! const BAR: Style = Style::new()
//!     .background(Color::rgb(0x1e, 0x1e, 0x2e))
//!     .color(Color::rgb(0xcd, 0xd6, 0xf4));
//!
//! let runtime = Runtime::current();
//! let cx = Cx::new(runtime.new_owner());
//! let count = cx.signal(0);
//!
//! let bar = PanelWindow::new(&Output::new("DP-1"))
//!     .anchors(Edge::Top | Edge::Left | Edge::Right)
//!     .height(30)
//!     .style(BAR)
//!     .child(
//!         Row::new().gap(8).padding(4, 8).child(
//!             Button::new(Text::new(move || format!("clicked {} times", count.get())))
//!                 .on_click(move |_cx| count.update(|n| *n += 1)),
//!         ),
//!     );
//!
//! // The platform does the rest once per event-loop iteration.
//! let window = Window::new(&cx, bar);
//! let mut text = TextSystem::new();
//! window.set_size(Size::new(1920.0, 30.0));
//! runtime.flush(); // bindings run
//! window.layout(&mut text);
//! let _damage = window.take_damage(); // what the renderer repaints
//! ```
//!
//! # How it fits together
//!
//! - Widgets are descriptions. [`Window::new`] turns them into a tree of
//!   nodes, each with its own reactive owner. A property given a closure
//!   becomes an effect that writes the node when a signal it read changes.
//! - Each property is a layout property (text, font, padding, gap, size,
//!   children) or a paint property (colors, background, border, opacity,
//!   radius). A paint change records the widget's area as damage. A layout
//!   change marks the window for [`Window::layout`], which records the old
//!   and new area of every widget that moved or changed.
//! - [`TextSystem`] loads only the fonts fontconfig matches for the families
//!   styles name, plus fallbacks for missing characters. Each `Text` keeps
//!   one cosmic-text buffer that layout measures and the renderer draws.
//! - Pointer events go to [`Window::pointer_motion`] and friends. Hit testing
//!   finds the deepest [`Button`] under the pointer, and its handlers run
//!   with no borrow held, inside `catch_unwind`.
//! - Dropping a [`Window`] disposes its owner, freeing every node, binding
//!   and handler it made.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod access;
mod animation;
mod canvas;
mod capture;
mod content_mask;
mod cx;
mod dnd;
mod edit;
mod floating;
mod geometry;
mod grid_view;
mod hot_edge;
mod image;
mod input;
mod keyboard;
mod keyed;
mod layout;
mod lifetime;
mod lock;
mod menu;
mod natural;
mod panel_move;
mod popover;
mod popup;
mod prop;
mod region;
mod rich;
mod screen_corners;
mod screencopy;
mod scroll;
mod scrolling;
mod select;
mod shader;
mod slider;
mod style;
mod text;
mod text_area;
mod text_input;
mod timer;
mod tree;
mod view;
mod views;
mod wall_picker;
mod widgets;
mod window;

#[cfg(test)]
mod tests;

#[doc(hidden)]
pub use access::{
  AccessEvent, AccessId, AccessNode, AccessRole, AccessText, AccessValue, Accessibility,
};
pub use animation::{
  Animate, Animation, AnimationController, Easing, PathAnimation, Spring, Step, Transition,
  advance_animations, animating,
};
pub use canvas::{Canvas, CanvasOp, Cap, FillRule, Join, Paint, Path, PathCommand, Pen, Stroke};
pub use capture::{Capture, CaptureCapabilities, CaptureStatus};
#[doc(hidden)]
pub use capture::{deliver_capture, finish_capture, wanted_captures};
pub use cx::{Cx, OnScreen};
pub use dnd::{DragContent, DragOut, DropSpot};
pub use floating::{FloatingConfig, FloatingWindow, WindowRequest};
pub use geometry::{Affine, Matrix4, Point, Projective, Rect, Size};
pub use grid_view::GridView;
pub use hot_edge::HotEdge;
pub use image::{
  ImageStatus, ImageTransition, dropped_images, image_preloads, image_source_decoding,
  image_source_failed, image_sources_changed, image_status, image_status_changed,
};
pub use input::{
  CursorShape, Drag, DragPhase, Pinch, PinchPhase, PointerButton, ScrollSource, Wheel, WheelAxis,
};
pub use keyboard::{Clipboard, Key, KeyEvent, Modifiers};
#[doc(hidden)]
pub use lifetime::linger;
pub use lock::{Lock, SessionLock};
pub use menu::{Menu, MenuEntry, MenuToggle};
pub use popover::Reveal;
pub use popup::{Adjust, Placement, PopupWindow};
pub use prop::{IntoProp, Prop};
pub use region::{Region, RegionOp, RegionShape};
pub use rich::{MARKUP_CAP, Span, parse_markup};
pub use screen_corners::ScreenCorners;
#[doc(hidden)]
pub use screencopy::dropped_captures;
pub use screencopy::{CaptureFrame, CaptureRequest, CaptureSource, ScreencopyView};
pub use scroll::{ListView, ScrollView};
pub use shader::ShaderEffect;
pub use slider::Slider;
pub use style::{
  Border, BorderSide, Color, ColorParseError, Font, FontAxis, FontFeature, Gradient, GradientShape,
  Mask, Padding, Property, Quarter, Radii, Shadow, Style, SubpixelOrder, TextAlign, TextHinting,
};
#[doc(hidden)]
pub use text::synthetic_bold;
pub use text::{TextMetrics, TextRun, TextSystem};
pub use text_area::TextArea;
pub use text_input::{FieldState, Preedit, TextInput};
pub use timer::{Timer, fire_timers, next_timer};
pub use view::{
  CanvasView, CaptureView, Content, IconView, ImageView, InputView, NodeView, ShaderView, TextView,
  WindowView,
};
pub use views::{PathView, SwipeView, TableColumn, TableView};
pub use wall_picker::{WallPicker, WallPickerKeys, WallPickerStyle};
pub use widgets::{
  Align, Button, Column, Dither, Element, Elide, Fit, Grid, Icon, IconPixels, IconSource, Image,
  ImageFilters, Justify, Row, Spacer, Stack, Text, Trim, Widget,
};
pub use window::{
  Anchors, Edge, KeyboardFocus, Layer, Margins, Output, PanelWindow, RenderBackend, SurfaceConfig,
  Window,
};

/// What a bar's code needs, in one `use`.
pub mod prelude {
  pub use crate::{
    Align, AnimationController, Button, Canvas, Cap, Color, Column, CursorShape, Cx, Drag,
    DragContent, DragPhase, Edge, Elide, Font, FontAxis, FontFeature, Grid, GridView, Icon,
    IconSource, ImageTransition, Join, Justify, Layer, Mask, Matrix4, Menu, Output, Paint,
    PanelWindow, Path, PathAnimation, PathView, Pen, Pinch, PinchPhase, Point, PopupWindow, Radii,
    Rect, Row, ScrollSource, ShaderEffect, Size, Slider, Spacer, Span, Stack, Stroke, Style,
    SubpixelOrder, SwipeView, TableColumn, TableView, Text, TextAlign, TextHinting, TextMetrics,
    TextSystem, Timer, Trim, Wheel, WheelAxis, Widget, Window, parse_markup,
  };
}
