//! Higher-level collection views: [`SwipeView`], [`PathView`], and
//! [`TableView`] (with [`TableColumn`]).
//!
//! Each builds on the existing widget tree and reactive runtime through the
//! same single-keyed-child pattern [`GridView`](crate::GridView) and
//! [`ListView`] use, so signals and child views are disposed cleanly with
//! their owner and nothing ticks while idle.

use std::cell::RefCell;
use std::hash::Hash;
use std::rc::Rc;

use crabshell_reactive::{Memo, Signal, untrack};

use crate::animation::{Easing, Transition};
use crate::canvas::Path;
use crate::cx::Cx;
use crate::geometry::{Point, Size};
use crate::input::{CursorShape, DragPhase};
use crate::prop::{IntoProp, Prop};
use crate::scroll::{Built, ListView, prop_fn};
use crate::style::Style;
use crate::widgets::{
  Align, Button, Column, Common, Element, ElementKind, Row, Stack, Text, Widget, visibility_methods,
};

const DEFAULT_TRANSITION: Transition = Transition::new(260).easing(Easing::OutCubic);

/// A paged container that slides between child pages on drag, wheel or
/// [`current`](Self::current) signal changes, as Qt's `SwipeView`.
///
/// Only the transform animates when changing pages, so switching pages does
/// not re-run layout on every frame and wakes nothing once settled.
pub struct SwipeView {
  pages: Vec<Box<dyn Widget>>,
  props: SwipeProps,
  common: Common,
}

struct SwipeProps {
  current: Option<Signal<usize>>,
  transition: Option<Prop<Transition>>,
  horizontal: Option<Prop<bool>>,
  interactive: Option<Prop<bool>>,
  style: Option<Prop<Style>>,
}

impl Default for SwipeView {
  fn default() -> SwipeView {
    SwipeView::new()
  }
}

impl SwipeView {
  /// An empty swipe view. Add pages with [`page`](Self::page).
  pub fn new() -> SwipeView {
    SwipeView {
      pages: Vec::new(),
      props: SwipeProps {
        current: None,
        transition: None,
        horizontal: None,
        interactive: None,
        style: None,
      },
      common: Common::default(),
    }
  }

  /// Appends a page to the view.
  pub fn page(mut self, page: impl Widget) -> SwipeView {
    self.pages.push(Box::new(page));
    self
  }

  /// Shares the active page index (0-based). Swiping writes to this signal,
  /// and setting it slides to that page.
  pub fn current(mut self, current: Signal<usize>) -> SwipeView {
    self.props.current = Some(current);
    self
  }

  /// Sets the slide transition between pages (260 ms `OutCubic` by default).
  pub fn transition(mut self, transition: impl IntoProp<Transition>) -> SwipeView {
    self.props.transition = Some(transition.into_prop());
    self
  }

  /// Swipes horizontally when `true` (the default), or vertically when `false`.
  pub fn horizontal(mut self, horizontal: impl IntoProp<bool>) -> SwipeView {
    self.props.horizontal = Some(horizontal.into_prop());
    self
  }

  /// Enables or disables pointer drag and wheel swiping (`true` by default).
  /// Buttons inside pages remain clickable either way.
  pub fn interactive(mut self, interactive: impl IntoProp<bool>) -> SwipeView {
    self.props.interactive = Some(interactive.into_prop());
    self
  }

  /// Sets the swipe view's style. Children are always clipped to its box.
  pub fn style(mut self, style: impl IntoProp<Style>) -> SwipeView {
    crate::prop::add_style(&mut self.props.style, style.into_prop());
    self
  }

  visibility_methods!();
}

impl Widget for SwipeView {
  fn into_element(self: Box<Self>) -> Element {
    let SwipeView {
      pages,
      props,
      common,
    } = *self;
    let mut once = Some((pages, props));
    let mut element = Box::new(Stack::new().children_keyed(
      || vec![()],
      |_| (),
      move |cx, _| {
        Built(
          once
            .take()
            .map(|(pages, props)| build_swipe(cx, pages, props)),
        )
      },
    ))
    .into_element();
    element.name = "SwipeView";
    element.common = common;
    element
  }
}

fn build_swipe(cx: &Cx, pages: Vec<Box<dyn Widget>>, props: SwipeProps) -> Element {
  let SwipeProps {
    current,
    transition,
    horizontal,
    interactive,
    style,
  } = props;
  let count = pages.len();
  let current = current.unwrap_or_else(|| cx.signal(0));
  let horizontal = cx.memo(prop_fn(horizontal, true));
  let interactive = cx.memo(prop_fn(interactive, true));
  let transition = transition
    .unwrap_or_else(|| DEFAULT_TRANSITION.into_prop())
    .shared();
  let style = style.map(Prop::shared);
  let outer = cx.signal(Size::default());
  // Fractional page index while the user drags; `None` at rest.
  let drag_page = cx.signal(None::<f32>);
  let drag_base = cx.signal(0_usize);

  let clamped = move || {
    if count == 0 {
      0
    } else {
      current.get().min(count - 1)
    }
  };
  let position = cx.animate(
    move || drag_page.get().unwrap_or(clamped() as f32),
    move || {
      if drag_page.get().is_some() {
        Transition::new(0)
      } else {
        transition()
      }
    },
  );

  let mut strip = Row::new();
  for page in pages {
    let page_box = Stack::new()
      .style(move || {
        let size = outer.get();
        Style::new()
          .width(size.width)
          .height(size.height)
          .shrink(0.0)
      })
      .child(Built(Some(page.into_element())));
    strip = strip.child(page_box);
  }
  let strip = strip.style(move || {
    let size = outer.get();
    let pos = position.get();
    let base = Style::new().left(0.0).top(0.0);
    if horizontal.get() {
      base.translate(-pos * size.width, 0.0)
    } else {
      base.translate(0.0, -pos * size.height)
    }
  });
  let mut strip = Box::new(strip).into_element();
  if let ElementKind::Flex(flex) = &mut strip.kind {
    flex.column_binding = Some((move || !horizontal.get()).into_prop());
  }

  let gesture = Button::new(Built(Some(strip)))
    .cursor(CursorShape::Default)
    .enabled(move || interactive.get())
    .style(move || {
      let own = style.as_ref().map(|s| s()).unwrap_or_default();
      own.clip(true)
    })
    .on_drag(move |_cx, drag| {
      if count <= 1 {
        return;
      }
      let horiz = untrack(|| horizontal.get());
      let extent = if horiz {
        drag.size.width
      } else {
        drag.size.height
      };
      if extent <= 0.0 {
        return;
      }
      let delta = if horiz {
        drag.position.x - drag.start.x
      } else {
        drag.position.y - drag.start.y
      };
      match drag.phase {
        DragPhase::Start => {
          let base = untrack(clamped);
          drag_base.set(base);
          drag_page.set(Some(rubber_band(base as f32 - delta / extent, count)));
        }
        DragPhase::Move => {
          let base = untrack(|| drag_base.get());
          drag_page.set(Some(rubber_band(base as f32 - delta / extent, count)));
        }
        DragPhase::End => {
          let base = untrack(|| drag_base.get());
          let threshold = (extent * 0.2).max(20.0);
          let next = if delta <= -threshold && base + 1 < count {
            base + 1
          } else if delta >= threshold && base > 0 {
            base - 1
          } else {
            base
          };
          if next != untrack(|| current.get()) {
            current.set(next);
          }
          drag_page.set(None);
        }
      }
    })
    .on_wheel(move |_cx, wheel| {
      if count <= 1 {
        return;
      }
      let horiz = untrack(|| horizontal.get());
      let notch = if horiz && wheel.x.notches != 0.0 {
        wheel.x.notches
      } else {
        wheel.y.notches
      };
      if notch.abs() < 0.5 {
        return;
      }
      let cur = untrack(clamped);
      let next = if notch > 0.0 {
        (cur + 1).min(count - 1)
      } else {
        cur.saturating_sub(1)
      };
      if next != cur {
        current.set(next);
      }
    });

  let mut element = Box::new(gesture).into_element();
  element.common.measure = Some(Rc::new(move |size: Size| {
    if outer.try_get() != Some(size) {
      outer.try_set(size);
    }
  }));
  element
}

/// Applies gentle resistance when dragging past page 0 or `count - 1`.
fn rubber_band(page: f32, count: usize) -> f32 {
  let max = count.saturating_sub(1) as f32;
  if page < 0.0 {
    page * 0.35
  } else if page > max {
    max + (page - max) * 0.35
  } else {
    page
  }
}

/// Arranges keyed items along a [`Path`], mounting only the visible slice
/// around [`current`](Self::current), as Qt's `PathView`.
///
/// Items move via paint-only transforms along the arc-length parameterized
/// path, so scrolling or animating never re-runs layout.
pub struct PathView {
  build: PathViewBuild,
  props: PathViewProps,
  common: Common,
}

type PathViewBuild = Box<dyn FnOnce(&Cx, PathViewProps) -> Element>;

struct PathViewProps {
  current: Option<Signal<usize>>,
  visible_count: Option<Prop<usize>>,
  wrap: Option<Prop<bool>>,
  rotate_items: Option<Prop<bool>>,
  transition: Option<Prop<Transition>>,
  wheel: Option<Prop<bool>>,
  style: Option<Prop<Style>>,
}

impl PathView {
  /// Default number of items mounted along the path at once.
  pub const DEFAULT_VISIBLE: usize = 5;

  /// A path view laying out `items` along `path`, keyed by `key` and built by
  /// `view`.
  pub fn new<T, K, W>(
    path: impl IntoProp<Path>,
    items: impl FnMut() -> Vec<T> + 'static,
    key: impl FnMut(&T) -> K + 'static,
    view: impl FnMut(&Cx, Memo<T>) -> W + 'static,
  ) -> PathView
  where
    T: Clone + PartialEq + 'static,
    K: Eq + Hash + 'static,
    W: Widget,
  {
    let path = path.into_prop();
    PathView {
      build: Box::new(move |cx, props| build_path_view(cx, path, props, items, key, view)),
      props: PathViewProps {
        current: None,
        visible_count: None,
        wrap: None,
        rotate_items: None,
        transition: None,
        wheel: None,
        style: None,
      },
      common: Common::default(),
    }
  }

  /// Shares the focused item index (placed at `t = 0.5` along the path).
  /// Scrolling writes to this signal, and setting it moves the view there.
  pub fn current(mut self, current: Signal<usize>) -> PathView {
    self.props.current = Some(current);
    self
  }

  /// How many items are mounted and spaced along the path at once (5 by
  /// default, at least 1).
  pub fn visible_count(mut self, count: impl IntoProp<usize>) -> PathView {
    self.props.visible_count = Some(count.into_prop());
    self
  }

  /// Wraps around from the last item back to the first (`true` by default).
  pub fn wrap(mut self, wrap: impl IntoProp<bool>) -> PathView {
    self.props.wrap = Some(wrap.into_prop());
    self
  }

  /// Rotates each item to match the path's tangent angle (`false` by default).
  pub fn rotate_items(mut self, rotate: impl IntoProp<bool>) -> PathView {
    self.props.rotate_items = Some(rotate.into_prop());
    self
  }

  /// Sets how items slide along the path when [`current`](Self::current)
  /// changes (260 ms `OutCubic` by default).
  pub fn transition(mut self, transition: impl IntoProp<Transition>) -> PathView {
    self.props.transition = Some(transition.into_prop());
    self
  }

  /// Enables mouse wheel stepping through items (`true` by default).
  pub fn wheel(mut self, wheel: impl IntoProp<bool>) -> PathView {
    self.props.wheel = Some(wheel.into_prop());
    self
  }

  /// Sets the path view's style.
  pub fn style(mut self, style: impl IntoProp<Style>) -> PathView {
    crate::prop::add_style(&mut self.props.style, style.into_prop());
    self
  }

  visibility_methods!();
}

impl Widget for PathView {
  fn into_element(self: Box<Self>) -> Element {
    let PathView {
      build,
      props,
      common,
    } = *self;
    let mut once = Some((build, props));
    let mut element = Box::new(Stack::new().children_keyed(
      || vec![()],
      |_| (),
      move |cx, _| Built(once.take().map(|(build, props)| build(cx, props))),
    ))
    .into_element();
    element.name = "PathView";
    element.common = common;
    element
  }
}

#[derive(Clone, PartialEq)]
struct PathSlot<T> {
  index: usize,
  item: T,
}

fn build_path_view<T, K, W>(
  cx: &Cx,
  path: Prop<Path>,
  props: PathViewProps,
  mut items: impl FnMut() -> Vec<T> + 'static,
  mut key: impl FnMut(&T) -> K + 'static,
  mut view: impl FnMut(&Cx, Memo<T>) -> W + 'static,
) -> Element
where
  T: Clone + PartialEq + 'static,
  K: Eq + Hash + 'static,
  W: Widget,
{
  let PathViewProps {
    current,
    visible_count,
    wrap,
    rotate_items,
    transition,
    wheel,
    style,
  } = props;
  let current = current.unwrap_or_else(|| cx.signal(0));
  let visible_count = cx.memo(prop_fn(visible_count, PathView::DEFAULT_VISIBLE));
  let wrap = cx.memo(prop_fn(wrap, true));
  let rotate_items = cx.memo(prop_fn(rotate_items, false));
  let wheel_on = cx.memo(prop_fn(wheel, true));
  let transition = transition
    .unwrap_or_else(|| DEFAULT_TRANSITION.into_prop())
    .shared();
  let path = path.shared();
  let sampled = cx.memo(move || path().sampled());

  let all = cx.signal(Vec::<T>::new());
  cx.effect(move || {
    all.set(items());
  });
  let count = cx.memo(move || all.with(Vec::len));

  let clamped = move || {
    let n = count.get();
    if n == 0 {
      0
    } else if wrap.get() {
      current.get() % n
    } else {
      current.get().min(n - 1)
    }
  };
  // Where the center goes counts on past the ends while it wraps, so from
  // the last item to the first is one place, not all the way back.
  let mut place = 0.0_f32;
  let center = cx.animate(
    move || {
      let to = clamped() as f32;
      place = if wrap.get() {
        place + short_way(to - place, count.get())
      } else {
        to
      };
      place
    },
    move || transition(),
  );

  let visible = move || {
    let n = count.get();
    if n == 0 {
      return Vec::new();
    }
    let vis = visible_count.get().max(1).min(n);
    let cur = clamped() as isize;
    let half = (vis / 2) as isize;
    let wrapping = wrap.get();
    all.with(|list| {
      let mut out = Vec::with_capacity(vis);
      for slot in 0..vis {
        let pos = cur + slot as isize - half;
        let idx = if wrapping {
          pos.rem_euclid(n as isize) as usize
        } else if pos >= 0 && (pos as usize) < n {
          pos as usize
        } else {
          continue;
        };
        out.push(PathSlot {
          index: idx,
          item: list[idx].clone(),
        });
      }
      out
    })
  };

  let layer = Stack::new().children_keyed(
    visible,
    move |slot: &PathSlot<T>| key(&slot.item),
    move |cx, slot| {
      let value = cx.memo(move || slot.with(|s| s.item.clone()));
      let widget = view(cx, value);
      Stack::new()
        .style(move || {
          let n = count.get();
          let vis = visible_count.get().max(1).min(n.max(1));
          let idx = slot.with(|s| s.index);
          let mut diff = idx as f32 - center.get();
          if wrap.get() {
            diff = short_way(diff, n);
          }
          let t = if vis <= 1 {
            0.5
          } else {
            (0.5 + diff / vis as f32).clamp(0.0, 1.0)
          };
          let (point, angle) = sampled
            .with(|p| p.sample(t))
            .unwrap_or((Point::default(), 0.0));
          let base = Style::new().left(0.0).top(0.0).translate(point.x, point.y);
          if rotate_items.get() {
            base.rotate(angle)
          } else {
            base
          }
        })
        .child(widget)
    },
  );

  let mut container = Button::new(layer)
    .cursor(CursorShape::Default)
    .enabled(move || wheel_on.get())
    .on_scroll(move |_cx, steps| {
      let n = untrack(|| count.get());
      if n <= 1 || steps == 0 {
        return;
      }
      let cur = untrack(clamped) as isize;
      let delta = -(steps as isize);
      let next = if untrack(|| wrap.get()) {
        (cur + delta).rem_euclid(n as isize) as usize
      } else {
        (cur + delta).clamp(0, (n - 1) as isize) as usize
      };
      if next != untrack(|| current.get()) {
        current.set(next);
      }
    });
  if let Some(style) = style {
    container = container.style(style);
  }
  Box::new(container).into_element()
}

/// `places` along a ring of `count` items, as the shorter way round.
fn short_way(places: f32, count: usize) -> f32 {
  let count = count.max(1) as f32;
  (places + count * 0.5).rem_euclid(count) - count * 0.5
}

/// Column definition for [`TableView`]: header title, fixed width or flex
/// grow weight, and horizontal cell alignment.
#[derive(Clone, Debug, PartialEq)]
#[must_use]
pub struct TableColumn {
  /// Header text shown at the top of the column.
  pub title: String,
  /// Fixed width in logical pixels, or `None` to share remaining space by
  /// [`grow`](Self::grow).
  pub width: Option<f32>,
  /// Flex grow factor when [`width`](Self::width) is `None` (1.0 by default).
  pub grow: f32,
  /// Horizontal alignment of header and cell contents (`Align::Start` by default).
  pub align: Align,
}

impl TableColumn {
  /// A flexible column titled `title` (`grow = 1.0`, `Align::Start`).
  pub fn new(title: impl Into<String>) -> TableColumn {
    TableColumn {
      title: title.into(),
      width: None,
      grow: 1.0,
      align: Align::Start,
    }
  }

  /// Sets a fixed width in logical pixels.
  pub fn width(mut self, width: f32) -> TableColumn {
    self.width = Some(width);
    self
  }

  /// Sets the flex grow weight for a flexible column (clears any fixed width).
  pub fn grow(mut self, grow: f32) -> TableColumn {
    self.width = None;
    self.grow = grow;
    self
  }

  /// Sets horizontal alignment of the column's header and cells.
  pub fn align(mut self, align: Align) -> TableColumn {
    self.align = align;
    self
  }

  fn cell_style(&self) -> Style {
    match self.width {
      Some(w) => Style::new().width(w).shrink(0.0),
      None => Style::new()
        .grow(self.grow.max(0.0))
        .basis(0.0)
        .min_width(0.0),
    }
  }
}

/// A multi-column virtualized table with a fixed header row and scrolling body
/// backed by [`ListView`], as Qt's `TableView`.
///
/// Only visible rows are mounted, so a table of thousands of rows costs what a
/// single viewport does.
pub struct TableView {
  build: TableBuild,
  props: TableProps,
  common: Common,
}

type TableBuild = Box<dyn FnOnce(&Cx, TableProps) -> Element>;

struct TableProps {
  row_height: Option<Prop<u32>>,
  height: Option<Prop<u32>>,
  current: Option<Prop<Option<usize>>>,
  highlight: Option<Prop<Option<Style>>>,
  offset: Option<Signal<f32>>,
  scroll_bar: Option<Prop<Option<Style>>>,
  header_style: Option<Prop<Style>>,
  row_style: Option<Prop<Style>>,
  alternate_row_style: Option<Prop<Option<Style>>>,
  style: Option<Prop<Style>>,
}

impl TableView {
  /// A table with `columns`, `rows`, keyed by `key`, where `cell(cx, row, col)`
  /// builds the widget for column `col` (`0..columns.len()`) of `row`.
  pub fn new<T, K, W>(
    columns: Vec<TableColumn>,
    rows: impl FnMut() -> Vec<T> + 'static,
    key: impl FnMut(&T) -> K + 'static,
    cell: impl FnMut(&Cx, Memo<T>, usize) -> W + 'static,
  ) -> TableView
  where
    T: Clone + PartialEq + 'static,
    K: Eq + Hash + 'static,
    W: Widget,
  {
    TableView {
      build: Box::new(move |cx, props| build_table(cx, columns, props, rows, key, cell)),
      props: TableProps {
        row_height: None,
        height: None,
        current: None,
        highlight: None,
        offset: None,
        scroll_bar: None,
        header_style: None,
        row_style: None,
        alternate_row_style: None,
        style: None,
      },
      common: Common::default(),
    }
  }

  /// Sets the minimum/estimated row height in logical pixels (24 by default).
  pub fn row_height(mut self, height: impl IntoProp<u32>) -> TableView {
    self.props.row_height = Some(height.into_prop());
    self
  }

  /// Sets the scrollable body's height in logical pixels (240 by default).
  pub fn height(mut self, height: impl IntoProp<u32>) -> TableView {
    self.props.height = Some(height.into_prop());
    self
  }

  /// Keeps the row at this index in view, as [`ListView::current`] does.
  pub fn current(mut self, index: impl IntoProp<Option<usize>>) -> TableView {
    self.props.current = Some(index.into_prop());
    self
  }

  /// Draws a highlight behind the [`current`](Self::current) row.
  pub fn highlight(mut self, style: impl IntoProp<Option<Style>>) -> TableView {
    self.props.highlight = Some(style.into_prop());
    self
  }

  /// Shares the vertical scroll offset, as [`ListView::offset`] does.
  pub fn offset(mut self, offset: Signal<f32>) -> TableView {
    self.props.offset = Some(offset);
    self
  }

  /// Draws a scroll bar for the body, as [`ListView::scroll_bar`] does.
  pub fn scroll_bar(mut self, style: impl IntoProp<Option<Style>>) -> TableView {
    self.props.scroll_bar = Some(style.into_prop());
    self
  }

  /// Sets the style of the header row.
  pub fn header_style(mut self, style: impl IntoProp<Style>) -> TableView {
    self.props.header_style = Some(style.into_prop());
    self
  }

  /// Sets the base style of every body row.
  pub fn row_style(mut self, style: impl IntoProp<Style>) -> TableView {
    self.props.row_style = Some(style.into_prop());
    self
  }

  /// Sets a style merged over [`row_style`](Self::row_style) for odd-numbered
  /// rows (zebra striping).
  pub fn alternate_row_style(mut self, style: impl IntoProp<Option<Style>>) -> TableView {
    self.props.alternate_row_style = Some(style.into_prop());
    self
  }

  /// Sets the outer table container's style.
  pub fn style(mut self, style: impl IntoProp<Style>) -> TableView {
    crate::prop::add_style(&mut self.props.style, style.into_prop());
    self
  }

  visibility_methods!();
}

impl Widget for TableView {
  fn into_element(self: Box<Self>) -> Element {
    let TableView {
      build,
      props,
      common,
    } = *self;
    let mut once = Some((build, props));
    let mut element = Box::new(Stack::new().children_keyed(
      || vec![()],
      |_| (),
      move |cx, _| Built(once.take().map(|(build, props)| build(cx, props))),
    ))
    .into_element();
    element.name = "TableView";
    element.common = common;
    element
  }
}

#[derive(Clone, PartialEq)]
struct IndexedRow<T> {
  index: usize,
  value: T,
}

fn build_table<T, K, W>(
  cx: &Cx,
  columns: Vec<TableColumn>,
  props: TableProps,
  mut rows: impl FnMut() -> Vec<T> + 'static,
  mut key: impl FnMut(&T) -> K + 'static,
  cell: impl FnMut(&Cx, Memo<T>, usize) -> W + 'static,
) -> Element
where
  T: Clone + PartialEq + 'static,
  K: Eq + Hash + 'static,
  W: Widget,
{
  let TableProps {
    row_height,
    height,
    current,
    highlight,
    offset,
    scroll_bar,
    header_style,
    row_style,
    alternate_row_style,
    style,
  } = props;
  let _ = cx;
  let columns = Rc::new(columns);
  let row_style = row_style.map(Prop::shared);
  let alt_style = alternate_row_style.map(Prop::shared);
  let cell = Rc::new(RefCell::new(cell));

  let mut header = Row::new();
  for col in columns.iter() {
    let cell_style = col.cell_style().justify_self(col.align);
    header = header.child(
      Stack::new()
        .style(cell_style)
        .child(Text::new(col.title.clone()).style(Style::new().justify_self(col.align))),
    );
  }
  if let Some(header_style) = header_style {
    header = header.style(header_style);
  }

  let cols_for_rows = Rc::clone(&columns);
  let mut body = ListView::new(
    move || {
      rows()
        .into_iter()
        .enumerate()
        .map(|(index, value)| IndexedRow { index, value })
        .collect()
    },
    move |row: &IndexedRow<T>| key(&row.value),
    move |cx, item| {
      let value = cx.memo(move || item.with(|r| r.value.clone()));
      let mut row = Row::new();
      for (col_idx, col) in cols_for_rows.iter().enumerate() {
        let built = (cell.borrow_mut())(cx, value, col_idx);
        let cell_style = col.cell_style();
        row = row.child(
          Stack::new().style(cell_style).child(
            Row::new()
              .justify(match col.align {
                Align::Start => crate::Justify::Start,
                Align::Center => crate::Justify::Center,
                Align::End => crate::Justify::End,
                Align::Stretch => crate::Justify::Start,
              })
              .child(built),
          ),
        );
      }
      if row_style.is_some() || alt_style.is_some() {
        let row_style = row_style.clone();
        let alt_style = alt_style.clone();
        row = row.style(move || {
          let base = row_style.as_ref().map(|s| s()).unwrap_or_default();
          let odd = item.with(|r| r.index % 2 == 1);
          if odd && let Some(alt) = alt_style.as_ref().and_then(|s| s()) {
            base.merge(alt)
          } else {
            base
          }
        });
      }
      row
    },
  );
  if let Some(row_height) = row_height {
    body = body.row_height(row_height);
  }
  if let Some(height) = height {
    body = body.height(height);
  }
  if let Some(current) = current {
    body = body.current(current);
  }
  if let Some(highlight) = highlight {
    body = body.highlight(highlight);
  }
  if let Some(offset) = offset {
    body = body.offset(offset);
  }
  if let Some(scroll_bar) = scroll_bar {
    body = body.scroll_bar(scroll_bar);
  }

  let mut table = Column::new().child(header).child(body);
  if let Some(style) = style {
    table = table.style(style);
  }
  Box::new(table).into_element()
}
