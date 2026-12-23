//! The widgets that place others: [`Row`], [`Column`], [`Grid`],
//! [`Stack`] and [`Spacer`].

use std::hash::Hash;
use std::time::Duration;

use crabshell_reactive::Memo;

use super::{
  Child, Common, Element, ElementKind, Widget, container_methods, describe, style_method,
};
use crate::cx::Cx;
use crate::keyed;
use crate::prop::{IntoProp, Prop};
#[cfg(doc)]
use crate::style::Style;

pub(crate) struct FlexProps {
  pub(crate) column: bool,
  /// Takes the room left in its parent, like a spacer. Only `Menu` sets
  /// it, so an entry's row fills its button.
  pub(crate) grow: bool,
  pub(crate) gap: Option<Prop<u32>>,
  pub(crate) padding_vertical: Option<Prop<u32>>,
  pub(crate) padding_horizontal: Option<Prop<u32>>,
  pub(crate) align: Option<Prop<Align>>,
  pub(crate) justify: Option<Prop<Justify>>,
  pub(crate) wrap: Option<Prop<bool>>,
  pub(crate) reverse: Option<Prop<bool>>,
  /// Overrides `column` with a binding, for a list that turns.
  pub(crate) column_binding: Option<Prop<bool>>,
}

pub(crate) struct GridProps {
  pub(crate) columns: Option<Prop<u32>>,
  pub(crate) gap: Option<Prop<u32>>,
  pub(crate) row_gap: Option<Prop<u32>>,
  pub(crate) column_gap: Option<Prop<u32>>,
  pub(crate) padding_vertical: Option<Prop<u32>>,
  pub(crate) padding_horizontal: Option<Prop<u32>>,
}

/// How a [`Row`] or [`Column`] places children across its direction: up and
/// down in a row, left and right in a column. As a child's own
/// [`Style::align_self`] and [`Style::justify_self`], it also places the
/// child in a [`Stack`]'s or grid's cell: start is the top or the left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
  /// At the start: the top of a row, the left of a column.
  Start,
  /// In the middle.
  Center,
  /// At the end: the bottom of a row, the right of a column.
  End,
  /// Stretched to fill. The default, as in CSS.
  #[default]
  Stretch,
}

/// How a [`Row`] or [`Column`] places children along its direction when
/// they don't fill it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Justify {
  /// Packed at the start. The default.
  #[default]
  Start,
  /// Packed in the middle.
  Center,
  /// Packed at the end.
  End,
  /// The first child at the start, the last at the end, equal space between.
  SpaceBetween,
  /// Equal space around each child.
  SpaceAround,
  /// Equal space between children and at both ends.
  SpaceEvenly,
}

/// Defines `Row` and `Column`, which differ only in direction.
macro_rules! flex_widget {
  ($name:ident, $column:literal, $doc:literal) => {
    #[doc = $doc]
    ///
    /// `gap`, `padding`, `align`, `justify`, `wrap` and `reverse` change
    /// the layout. Each takes a value or a closure.
    pub struct $name {
      flex: FlexProps,
      common: Common,
      children: Vec<Child>,
    }

    impl $name {
      /// An empty container.
      pub fn new() -> Self {
        $name {
          flex: FlexProps {
            column: $column,
            grow: false,
            gap: None,
            padding_vertical: None,
            padding_horizontal: None,
            align: None,
            justify: None,
            wrap: None,
            reverse: None,
            column_binding: None,
          },
          common: Common::default(),
          children: Vec::new(),
        }
      }

      /// Sets the space between children in logical pixels.
      pub fn gap(mut self, gap: impl IntoProp<u32>) -> Self {
        self.flex.gap = Some(gap.into_prop());
        self
      }

      /// Sets the padding: `vertical` above and below, `horizontal`
      /// left and right, in logical pixels. It wins over the padding
      /// of the container's [`Style`].
      pub fn padding(
        mut self,
        vertical: impl IntoProp<u32>,
        horizontal: impl IntoProp<u32>,
      ) -> Self {
        self.flex.padding_vertical = Some(vertical.into_prop());
        self.flex.padding_horizontal = Some(horizontal.into_prop());
        self
      }

      /// Sets how children are placed across the direction.
      pub fn align(mut self, align: impl IntoProp<Align>) -> Self {
        self.flex.align = Some(align.into_prop());
        self
      }

      /// Sets how children are placed along the direction.
      pub fn justify(mut self, justify: impl IntoProp<Justify>) -> Self {
        self.flex.justify = Some(justify.into_prop());
        self
      }

      /// When on, children that don't fit start a new line, `gap` apart
      /// like the children, and the lines pack at the start. Off by
      /// default.
      pub fn wrap(mut self, wrap: impl IntoProp<bool>) -> Self {
        self.flex.wrap = Some(wrap.into_prop());
        self
      }

      /// When on, a row runs right to left and a column bottom to top, so
      /// [`Justify::Start`] packs children at the right or the bottom.
      /// Tab still moves through them in child order. Off by default.
      pub fn reverse(mut self, reverse: impl IntoProp<bool>) -> Self {
        self.flex.reverse = Some(reverse.into_prop());
        self
      }

      container_methods!();
      style_method!();
    }

    impl Default for $name {
      fn default() -> Self {
        Self::new()
      }
    }

    impl Widget for $name {
      fn into_element(self: Box<Self>) -> Element {
        Element {
          name: stringify!($name),
          common: self.common,
          kind: ElementKind::Flex(self.flex),
          children: describe(self.children),
        }
      }
    }
  };
}

flex_widget!(
  Row,
  false,
  "Lays its children out left to right, like a CSS flexbox row."
);
flex_widget!(
  Column,
  true,
  "Lays its children out top to bottom, like a CSS flexbox column."
);

/// Places its children row by row into equal-width columns, each row as
/// tall as its tallest child. A child takes several cells with
/// [`Style::span`], and places itself in its cell with
/// [`Style::align_self`] and [`Style::justify_self`]; it fills the cell by
/// default.
///
/// `columns`, `gap`, `row_gap`, `column_gap` and `padding` change the
/// layout. Each takes a value or a closure.
///
/// ```
/// use crabshell_ui::{Grid, Style, Text};
///
/// let days = (1..=31).fold(Grid::new().columns(7).gap(4), |grid, day| {
///     grid.child(Text::new(day.to_string()))
/// });
/// let wide = Grid::new()
///     .columns(2)
///     .child(Text::new("title").style(Style::new().span(2, 1)));
/// ```
pub struct Grid {
  grid: GridProps,
  common: Common,
  children: Vec<Child>,
}

impl Grid {
  /// An empty grid of one column.
  pub fn new() -> Grid {
    Grid {
      grid: GridProps {
        columns: None,
        gap: None,
        row_gap: None,
        column_gap: None,
        padding_vertical: None,
        padding_horizontal: None,
      },
      common: Common::default(),
      children: Vec::new(),
    }
  }

  /// Sets the number of columns, all as wide. 1 by default, and 0
  /// counts as 1.
  pub fn columns(mut self, columns: impl IntoProp<u32>) -> Grid {
    self.grid.columns = Some(columns.into_prop());
    self
  }

  /// Sets the space between rows and between columns in logical pixels.
  /// `row_gap` and `column_gap` win over it.
  pub fn gap(mut self, gap: impl IntoProp<u32>) -> Grid {
    self.grid.gap = Some(gap.into_prop());
    self
  }

  /// Sets the space between rows in logical pixels.
  pub fn row_gap(mut self, gap: impl IntoProp<u32>) -> Grid {
    self.grid.row_gap = Some(gap.into_prop());
    self
  }

  /// Sets the space between columns in logical pixels.
  pub fn column_gap(mut self, gap: impl IntoProp<u32>) -> Grid {
    self.grid.column_gap = Some(gap.into_prop());
    self
  }

  /// Sets the padding: `vertical` above and below, `horizontal` left and
  /// right, in logical pixels. It wins over the padding of the grid's
  /// [`Style`], as a [`Row`]'s does.
  pub fn padding(mut self, vertical: impl IntoProp<u32>, horizontal: impl IntoProp<u32>) -> Grid {
    self.grid.padding_vertical = Some(vertical.into_prop());
    self.grid.padding_horizontal = Some(horizontal.into_prop());
    self
  }

  container_methods!();
  style_method!();
}

impl Default for Grid {
  fn default() -> Self {
    Self::new()
  }
}

impl Widget for Grid {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Grid",
      common: self.common,
      kind: ElementKind::Grid(self.grid),
      children: describe(self.children),
    }
  }
}

/// Draws its children on top of each other in one cell, each stretched to
/// the size of the largest. Later children are on top.
pub struct Stack {
  common: Common,
  children: Vec<Child>,
}

impl Stack {
  /// An empty stack.
  pub fn new() -> Stack {
    Stack {
      common: Common::default(),
      children: Vec::new(),
    }
  }

  container_methods!();
  style_method!();
}

impl Default for Stack {
  fn default() -> Self {
    Self::new()
  }
}

impl Widget for Stack {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Stack",
      common: self.common,
      kind: ElementKind::Stack,
      children: describe(self.children),
    }
  }
}

/// Takes the space left over in a [`Row`] or [`Column`]. Several spacers
/// share it equally, or by their styles' [`grow`](Style::grow).
pub struct Spacer {
  common: Common,
}

impl Spacer {
  /// A spacer.
  pub fn new() -> Spacer {
    Spacer {
      common: Common::default(),
    }
  }

  style_method!();
}

impl Default for Spacer {
  fn default() -> Self {
    Self::new()
  }
}

impl Widget for Spacer {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "Spacer",
      common: self.common,
      kind: ElementKind::Spacer,
      children: Vec::new(),
    }
  }
}
