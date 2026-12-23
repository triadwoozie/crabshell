//! Turning elements into nodes, binding their properties, and removing
//! them again.

use std::rc::Rc;

use crabshell_reactive::Signal;

use super::node::{
  Axis, ButtonNode, Flex, GridNode, IconNode, ImageNode, Node, NodeKind, ScrollNode,
};
use super::{Change, NodeId, Tree, add_damage, borrow, replace};
use crate::animation::Transition;
use crate::canvas::CanvasNode;
use crate::cx::{Anchor, Cx};
use crate::input::{CursorShape, DragValue};
use crate::keyed::KeyedSlot;
use crate::natural::Natural;
use crate::prop::{IntoProp, Prop, PropKind};
use crate::screencopy::CaptureNode;
use crate::scroll::PIXELS_PER_NOTCH;
use crate::style::Style;
use crate::text::TextNode;
use crate::text_input::InputNode;
use crate::widgets::{Align, Element, ElementChild, ElementKind, GridProps, Justify};
use crate::window::{Hints, PanelWindow};

impl Tree {
  /// Applies the window's own properties and adds its child, which the
  /// caller already turned into an element.
  pub(crate) fn mount_panel(&mut self, panel: PanelWindow, child: Option<Element>) {
    let root = self.root;
    let PanelWindow {
      output: _,
      anchors,
      width,
      height,
      fit_content,
      mask_content,
      exclusive_zone,
      layer,
      margins,
      keyboard_focus,
      namespace,
      hints,
      on_key,
      on_key_release,
      focused,
      position,
      popover: _,
      visible: _,
      exit: _,
      shown,
      mapped,
      style,
      child: _,
      pointer_inside,
    } = panel;
    self.keyboard.handler = on_key;
    self.keyboard.release = on_key_release;
    self.keyboard.entered_signal = focused;
    self.pointer.window_inside = pointer_inside;
    // A dragged panel hangs from the top-left corner instead.
    let (anchors, margins) = match position {
      Some(signal) => {
        self.surface.anchors = crate::Edge::Top | crate::Edge::Left;
        self.surface.position_signal = Some(signal);
        let at = (move || signal.get()).into_prop();
        self.bind(root, at, "position", |tree, _, at| {
          tree.surface.set(|s| &mut s.position, Some(at));
        });
        (None, None)
      }
      None => (anchors, margins),
    };
    self.bind_opt(root, anchors, "anchors", |tree, _, value| {
      tree.surface.set(|s| &mut s.anchors, value);
      if tree.surface.fit_content {
        tree.needs_layout = true;
      }
    });
    self.bind_opt(root, width, "width", |tree, _, value| {
      tree.surface.set(|s| &mut s.width, value);
      if tree.surface.fit_content {
        tree.needs_layout = true;
      }
    });
    self.bind_opt(root, height, "height", |tree, _, value| {
      tree.surface.set(|s| &mut s.height, value);
      if tree.surface.fit_content {
        tree.needs_layout = true;
      }
    });
    self.bind_opt(root, fit_content, "fit_content", |tree, _, value| {
      if tree.surface.fit_content != value {
        tree.surface.fit_content = value;
        tree.surface.changed = true;
        tree.needs_layout = true;
      }
    });
    self.surface.shown = shown;
    if let Some(mapped) = mapped {
      let mapped = (move || mapped.get()).into_prop();
      self.bind(root, mapped, "visible", |tree, _, value| {
        tree.surface.set(|s| &mut s.mapped, value);
      });
    }
    self.bind_opt(root, mask_content, "mask_content", |tree, _, value| {
      tree.surface.set(|s| &mut s.mask_content, value);
    });
    self.bind_opt(root, exclusive_zone, "exclusive_zone", |tree, _, value| {
      tree.surface.set(|s| &mut s.exclusive_zone, Some(value));
    });
    self.bind_opt(root, layer, "layer", |tree, _, value| {
      tree.surface.set(|s| &mut s.layer, value);
    });
    self.bind_opt(root, margins, "margins", |tree, _, value| {
      tree.surface.set(|s| &mut s.margins, value);
    });
    self.bind_opt(root, keyboard_focus, "keyboard_focus", |tree, _, value| {
      tree.surface.set(|s| &mut s.keyboard_focus, value);
    });
    self.bind_opt(root, namespace, "namespace", |tree, _, value| {
      tree.surface.set(|s| &mut s.namespace, value);
    });
    self.bind_compositor_hints(hints);
    self.mount_root(style, child);
    self.surface.changed = true;
  }

  /// Binds what a window asks of the compositor: its input mask, opacity,
  /// visible mask, blur region, whether it inhibits idle and shortcuts,
  /// and the signals the platform writes, and the renderer it asks for.
  pub(crate) fn bind_compositor_hints(&mut self, hints: Hints) {
    let Hints {
      renderer,
      mask,
      compositor_opacity,
      visible_mask,
      blur,
      inhibit_idle,
      inhibit_shortcuts,
      shortcuts_inhibited,
      focus_grab,
    } = hints;
    self.bind_opt(self.root, mask, "mask", |tree, _, value| {
      tree.surface.set(|s| &mut s.mask, value);
    });
    self.bind_opt(
      self.root,
      compositor_opacity,
      "compositor_opacity",
      |tree, id, asked| {
        // Hyprland ends the connection on a value outside 0 to 1.
        let opacity = if asked.is_nan() {
          1.0
        } else {
          asked.clamp(0.0, 1.0)
        };
        if opacity != asked && !std::mem::replace(&mut tree.surface.opacity_logged, true) {
          let path = tree.node(id).map_or("", |node| &node.path);
          tracing::warn!(
            "{path}.compositor_opacity of {asked} is outside 0 to 1, so {opacity} is used"
          );
        }
        tree.surface.set(|s| &mut s.compositor_opacity, opacity);
      },
    );
    self.bind_opt(self.root, visible_mask, "visible_mask", |tree, _, value| {
      tree.surface.set(|s| &mut s.visible_mask, value);
    });
    self.bind_opt(self.root, blur, "blur", |tree, _, value| {
      tree.surface.set(|s| &mut s.blur, value);
    });
    self.bind_opt(self.root, inhibit_idle, "inhibit_idle", |tree, _, value| {
      tree.surface.set(|s| &mut s.inhibit_idle, value);
    });
    self.bind_opt(
      self.root,
      inhibit_shortcuts,
      "inhibit_shortcuts",
      |tree, _, value| tree.surface.set(|s| &mut s.inhibit_shortcuts, value),
    );
    self.surface.shortcuts_inhibited = shortcuts_inhibited;
    self.surface.focus_grab = focus_grab;
    self.bind_renderer(renderer);
  }

  /// Binds the renderer a window asks for. The compositor hears nothing:
  /// a change repaints the window whole, for the platform to draw it with
  /// the other renderer.
  pub(crate) fn bind_renderer(&mut self, renderer: Option<Prop<crate::RenderBackend>>) {
    self.bind_opt(self.root, renderer, "renderer", |tree, id, value| {
      if tree.surface.renderer != Some(value) {
        tree.surface.renderer = Some(value);
        tree.invalidate(id, Change::Paint);
      }
    });
  }

  /// Applies the root's style and adds its child, as a panel's or a
  /// popup's.
  pub(crate) fn mount_root(&mut self, style: Option<Prop<Style>>, child: Option<Element>) {
    let root = self.root;
    self.bind_opt(root, style, "style", set_style);
    if let Some(child) = child {
      let cx = self.node(root).map(|node| node.cx.clone());
      let cx = cx.expect("invariant: the root node exists while the tree does");
      let child = self.mount(child, &cx, root);
      self.set_group(root, 0, vec![child]);
    }
  }

  /// Turns `element` and everything in it into nodes under a new child
  /// owner of `parent_cx`. The caller adds the returned node to `parent`.
  pub(crate) fn mount(&mut self, element: Element, parent_cx: &Cx, parent: NodeId) -> NodeId {
    let Element {
      name,
      common,
      mut kind,
      children,
    } = element;
    let index = self.next_index(parent);
    let parent_path = self.node(parent).map_or("", |node| &node.path);
    let path: Rc<str> = match index {
      Some(index) => format!("{parent_path}/{name}[{index}]"),
      None => format!("{parent_path}/{name}"),
    }
    .into();
    let anchor = Rc::new(Anchor::default());
    let cx = parent_cx
      .child()
      .named(path.to_string())
      .at(Rc::clone(&anchor));

    // The node starts with defaults; the properties are applied below.
    let node_kind = match &mut kind {
      ElementKind::Flex(props) => NodeKind::Flex(Flex {
        column: props.column,
        grow: props.grow,
        wrap: false,
        reverse: false,
        gap: 0,
        padding_vertical: None,
        padding_horizontal: None,
        align: Align::default(),
        justify: Justify::default(),
      }),
      ElementKind::Grid(_) => NodeKind::Grid(GridNode {
        columns: 1,
        gap: 0,
        row_gap: None,
        column_gap: None,
        padding_vertical: None,
        padding_horizontal: None,
      }),
      ElementKind::Stack => NodeKind::Stack,
      ElementKind::Spacer => NodeKind::Spacer,
      ElementKind::Text(props) => {
        let mut text = TextNode::new();
        text.on_link = props.on_link.take();
        text.overflows = props.overflows.map(|signal| (signal, None));
        NodeKind::Text(Box::new(text))
      }
      ElementKind::Input(props) => NodeKind::Input(Box::new(InputNode::new(
        props.text,
        cx.signal(props.on_accept.take()),
        props.multiline,
      ))),
      ElementKind::Scroll(props) => {
        let main = props.offset.unwrap_or_else(|| cx.signal(0.0));
        // Without `both`, the sideways axis never scrolls, so it needs no
        // signal of its own.
        let cross = props
          .offset_x
          .or_else(|| props.both.is_some().then(|| cx.signal(0.0)))
          .unwrap_or(main);
        NodeKind::Scroll(Box::new(ScrollNode {
          axes: [Axis::new(main, false), Axis::new(cross, true)],
          horizontal: false,
          both: false,
          bar: None,
          kinetic: true,
          overshoots: true,
          mouse_drag: true,
          shifts: props.shifts.take(),
          moving: props.moving.take(),
          repeat: None,
          transition: Transition::new(0),
          wheel_step: PIXELS_PER_NOTCH,
          reveal: None,
        }))
      }
      ElementKind::Image(_) => NodeKind::Image(ImageNode::new()),
      ElementKind::Capture(_) => NodeKind::Capture(CaptureNode::new()),
      ElementKind::Canvas(_) => NodeKind::Canvas(CanvasNode::default()),
      ElementKind::Shader(_) => NodeKind::Shader(crate::shader::ShaderNode::default()),
      ElementKind::Icon(_) => NodeKind::Icon(IconNode {
        source: None,
        fallback: None,
        size: crate::Icon::DEFAULT_SIZE,
        tint: None,
      }),
      ElementKind::Button(props) => NodeKind::Button(Box::new(ButtonNode {
        hover_style: None,
        pressed_style: None,
        focus_style: None,
        handlers: cx.signal(std::mem::take(&mut props.handlers)),
        hover_signal: props.hovered,
        pressed_signal: props.pressed,
        position_signal: props.position,
        drag_data: props
          .drag_data
          .take()
          .map(|data| drag_data_signal(&cx, &path, data)),
        drop_hovered: props.drop_hovered,
        value: props.value,
        enabled: true,
        cursor: CursorShape::Pointer,
        long_press: None,
        hovered: false,
        pressed: false,
        focused: false,
      })),
    };
    let id = self
      .taffy
      .new_leaf_with_context(
        taffy::Style::default(),
        Node::new(name, Rc::clone(&path), cx.clone(), node_kind),
      )
      .expect("invariant: adding a leaf to taffy never fails");
    anchor.set(self.this.clone(), id);
    if let Some(node) = self.node_mut(id) {
      node.geometry = common.geometry;
      node.mapped = common.mapped_geometry;
      node.measure = common.measure;
    }
    if let Some(signal) = common.measured {
      self.naturals.push(Natural::new(id, signal));
    }

    self.bind_opt(id, common.style, "style", set_style);
    self.bind_opt(id, common.visible, "visible", set_visible);
    self.bind_opt(
      id,
      common.accessible_name,
      "accessible_name",
      set_accessible_name,
    );
    self.bind_opt(id, common.mask_region, "mask_region", |tree, id, region| {
      tree.update(id, |node| {
        if node.mask_region == region {
          Change::None
        } else {
          node.mask_region = region;
          Change::Paint
        }
      });
    });
    self.bind_kind(id, kind);
    self.mount_children(id, children, &cx, &path);
    id
  }

  /// Applies the properties only one kind of widget has.
  fn bind_kind(&mut self, id: NodeId, kind: ElementKind) {
    match kind {
      ElementKind::Flex(props) => {
        self.bind_opt(id, props.gap, "gap", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.gap, value))
        });
        self.bind_opt(id, props.padding_vertical, "padding", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.padding_vertical, Some(value)))
        });
        self.bind_opt(
          id,
          props.padding_horizontal,
          "padding",
          |tree, id, value| {
            tree.update_flex(id, |flex| {
              replace(&mut flex.padding_horizontal, Some(value))
            })
          },
        );
        self.bind_opt(id, props.align, "align", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.align, value))
        });
        self.bind_opt(id, props.justify, "justify", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.justify, value))
        });
        self.bind_opt(id, props.wrap, "wrap", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.wrap, value))
        });
        self.bind_opt(id, props.reverse, "reverse", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.reverse, value))
        });
        self.bind_opt(id, props.column_binding, "horizontal", |tree, id, value| {
          tree.update_flex(id, |flex| replace(&mut flex.column, value))
        });
      }
      ElementKind::Grid(props) => self.bind_grid(id, props),
      ElementKind::Text(props) => {
        // The old selection's bytes may not be in the new text.
        self.bind_opt(id, props.text, "text", |tree, id, value| {
          let mut renamed = false;
          tree.update_text(id, |text| {
            renamed = text.set_content(value);
            text.forget_selection_if(renamed)
          });
          if renamed {
            tree.text_renamed(id);
          }
        });
        self.bind_opt(id, props.spans, "spans", |tree, id, value| {
          let mut renamed = false;
          tree.update_text(id, |text| {
            renamed = text.set_spans(value);
            renamed
          });
          if renamed {
            tree.text_renamed(id);
          }
          tree.drop_stale_link_focus(id);
        });
        self.bind_opt(id, props.glyph, "glyph", |tree, id, name| {
          let mut renamed = false;
          tree.update_text(id, |text| {
            renamed = text.set_glyph(Some(name));
            renamed
          });
          if renamed {
            tree.text_renamed(id);
          }
        });
        self.bind_opt(id, props.selectable, "selectable", Tree::set_selectable);
        let hover = props.link_hover_color;
        self.bind_opt(id, hover, "link_hover_color", |tree, id, color| {
          tree.update(id, |node| match &mut node.kind {
            NodeKind::Text(text) if text.link_hover_color != color => {
              text.link_hover_color = color;
              Change::Paint
            }
            _ => Change::None,
          });
        });
        self.bind_opt(id, props.elide, "elide", |tree, id, value| {
          tree.update_text(id, |text| text.set_elide(value))
        });
        self.bind_opt(id, props.max_lines, "max_lines", |tree, id, value| {
          tree.update_text(id, |text| text.set_max_lines(value))
        });
        self.bind_opt(id, props.trim, "trim", |tree, id, value| {
          tree.update_text(id, |text| text.set_trim(value))
        });
      }
      ElementKind::Input(props) => {
        let signal = props.text;
        self.bind(
          id,
          (move || signal.get()).into_prop(),
          "text",
          |tree, id, value| {
            let mut cut = false;
            tree.update_input(id, |input| {
              cut = input.edit.set_text(value);
              input.refresh();
            });
            if cut {
              tree.write_back(id);
            }
          },
        );
        self.bind_opt(id, props.max_length, "max_length", |tree, id, value| {
          let mut cut = false;
          tree.update_input(id, |input| {
            input.edit.max_length = value;
            cut = input.edit.fit();
            input.refresh();
          });
          if cut {
            tree.write_back(id);
          }
        });
        self.bind_opt(
          id,
          props.selection_color,
          "selection_color",
          |tree, id, color| {
            tree.update(id, |node| match &mut node.kind {
              NodeKind::Input(input) if input.selection_color != color => {
                input.selection_color = color;
                Change::Paint
              }
              _ => Change::None,
            });
          },
        );
        let selected = props.selected_text_color;
        self.bind_opt(id, selected, "selected_text_color", |tree, id, color| {
          tree.update(id, |node| match &mut node.kind {
            NodeKind::Input(input) if input.selected_text_color != color => {
              input.selected_text_color = color;
              Change::Paint
            }
            _ => Change::None,
          });
        });
        self.bind_opt(id, props.read_only, "read_only", |tree, id, value| {
          tree.update_input(id, |input| {
            input.edit.read_only = value;
            // What an input method was composing goes with its edits.
            if value {
              input.preedit = None;
              input.refresh();
            }
          });
        });
        self.bind_opt(id, props.placeholder, "placeholder", |tree, id, value| {
          let mut renamed = false;
          tree.update_input(id, |input| {
            renamed = input.placeholder != value;
            input.placeholder = value;
            input.refresh();
          });
          if renamed {
            tree.node_event(id, crate::AccessEvent::NameChanged);
          }
        });
        self.bind_opt(id, props.wrap, "wrap", |tree, id, value| {
          tree.update_input(id, |input| {
            input.text.set_wrap(value);
          });
        });
        self.bind_opt(id, props.password, "password", |tree, id, value| {
          tree.update_input(id, |input| {
            input.password = value;
            input.refresh();
          });
        });
        self.bind_opt(id, props.focus, "focus", |tree, id, value| {
          if let Some(NodeKind::Input(input)) = tree.node_mut(id).map(|node| &mut node.kind) {
            input.wants_focus = value;
          }
          if value {
            tree.focus(Some(id));
          }
        });
      }
      ElementKind::Scroll(props) => {
        self.bind_opt(id, props.horizontal, "horizontal", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            let change = replace(&mut scroll.horizontal, value);
            scroll.orient();
            change
          });
        });
        self.bind_opt(id, props.kinetic, "kinetic", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            scroll.kinetic = value;
            Change::None
          });
        });
        self.bind_opt(id, props.overshoot, "overshoot", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            scroll.overshoots = value;
            scroll.stop_overshoot()
          });
        });
        self.bind_opt(id, props.mouse_drag, "mouse_drag", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            scroll.mouse_drag = value;
            Change::None
          });
        });
        self.bind_opt(id, props.scroll_bar, "scroll_bar", |tree, id, value| {
          // Placed again to find the handle, which repaints it.
          tree.update_scroll(id, |scroll| match replace(&mut scroll.bar, value) {
            Change::None => Change::None,
            _ => Change::Place,
          });
        });
        self.bind_opt(id, props.both, "both", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            if replace(&mut scroll.both, value) == Change::None {
              return Change::None;
            }
            scroll.orient();
            scroll.stop_overshoot();
            Change::Layout
          });
        });
        self.bind_opt(
          id,
          props.transition,
          "scroll_transition",
          |tree, id, value| {
            tree.update_scroll(id, |scroll| {
              scroll.transition = value;
              Change::None
            });
          },
        );
        self.bind_opt(id, props.wheel_step, "wheel_step", |tree, id, value| {
          tree.update_scroll(id, |scroll| {
            let positive = value.is_finite() && value > 0.0;
            scroll.wheel_step = if positive { value } else { PIXELS_PER_NOTCH };
            Change::None
          });
        });
        self.bind_opt(
          id,
          props.ensure_visible,
          "ensure_visible",
          |tree, id, value| {
            let drawn = tree.node(id).is_some_and(|node| node.rect.is_some());
            tree.update_scroll(id, |scroll| {
              scroll.reveal = value;
              if value.is_some() {
                Change::Place
              } else {
                Change::None
              }
            });
            if value.is_some() {
              tree.revealing.push((id, drawn));
            }
          },
        );
        if let Some(NodeKind::Scroll(scroll)) = self.node(id).map(|node| &node.kind) {
          let [main, cross] = [scroll.axes[0].signal, scroll.axes[1].signal];
          self.bind(
            id,
            (move || main.get()).into_prop(),
            "offset",
            set_offset::<0>,
          );
          if cross != main {
            self.bind(
              id,
              (move || cross.get()).into_prop(),
              "offset_x",
              set_offset::<1>,
            );
          }
        }
      }
      ElementKind::Image(props) => self.bind_image(id, *props),
      ElementKind::Capture(props) => self.bind_capture(id, props),
      ElementKind::Canvas(paint) => self.bind_canvas(id, paint),
      ElementKind::Shader(props) => self.bind_shader(id, *props),
      ElementKind::Icon(props) => self.bind_icon(id, props),
      ElementKind::Button(props) => {
        self.bind_opt(id, props.hover_style, "hover_style", |tree, id, value| {
          tree.update_button_style(id, |button| button.hover_style = Some(Box::new(value)));
        });
        self.bind_opt(
          id,
          props.pressed_style,
          "pressed_style",
          |tree, id, value| {
            tree.update_button_style(id, |button| button.pressed_style = Some(Box::new(value)));
          },
        );
        self.bind_opt(id, props.focus_style, "focus_style", |tree, id, value| {
          tree.update_button_style(id, |button| button.focus_style = Some(Box::new(value)));
        });
        self.bind_opt(id, props.cursor, "cursor", |tree, id, value| {
          if let Some(NodeKind::Button(button)) = tree.node_mut(id).map(|node| &mut node.kind) {
            button.cursor = value;
          }
        });
        if let Some(range) = props.value {
          let value = move || range.value.try_get();
          self.bind(id, value.into_prop(), "value", |tree, id, _| {
            tree.node_event(id, crate::AccessEvent::ValueChanged);
          });
        }
        // Before `focus`, so a button made disabled never takes it.
        if let Some(enabled) = props.enabled {
          self.bind_enabled(id, enabled);
        }
        self.bind_opt(id, props.focus, "focus", |tree, id, value| {
          if value && tree.enabled(id) {
            tree.focus(Some(id));
          }
        });
      }
      ElementKind::Stack | ElementKind::Spacer => {}
    }
  }

  fn bind_grid(&mut self, id: NodeId, props: GridProps) {
    self.bind_opt(id, props.columns, "columns", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.columns, value))
    });
    self.bind_opt(id, props.gap, "gap", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.gap, value))
    });
    self.bind_opt(id, props.row_gap, "row_gap", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.row_gap, Some(value)))
    });
    self.bind_opt(id, props.column_gap, "column_gap", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.column_gap, Some(value)))
    });
    self.bind_opt(id, props.padding_vertical, "padding", |tree, id, value| {
      tree.update_grid(id, |grid| replace(&mut grid.padding_vertical, Some(value)))
    });
    self.bind_opt(
      id,
      props.padding_horizontal,
      "padding",
      |tree, id, value| {
        tree.update_grid(id, |grid| {
          replace(&mut grid.padding_horizontal, Some(value))
        })
      },
    );
  }

  /// Mounts a container's children, each `child` call as one group and
  /// each `children_keyed` call as a group its effect fills.
  fn mount_children(&mut self, id: NodeId, children: Vec<ElementChild>, cx: &Cx, path: &Rc<str>) {
    for child in children {
      let Some(node) = self.node(id) else {
        return;
      };
      let group = node.groups.len();
      match child {
        ElementChild::One(element) => {
          let child = self.mount(*element, cx, id);
          self.add_child(id, child);
        }
        ElementChild::Keyed(mount) => {
          self.set_group(id, group, Vec::new());
          mount(KeyedSlot {
            tree: self.this.clone(),
            container: id,
            group,
            cx: cx.clone(),
            path: Rc::clone(path),
          });
        }
      }
    }
  }

  /// The number in the path of `parent`'s next child, such as the 2 in
  /// `Row/Button[2]`. `None` for the only child of a window or button.
  fn next_index(&mut self, parent: NodeId) -> Option<usize> {
    let node = self.node_mut(parent)?;
    if !matches!(
      node.kind,
      NodeKind::Flex(_) | NodeKind::Grid(_) | NodeKind::Stack
    ) {
      return None;
    }
    let index = node.next_child;
    node.next_child += 1;
    Some(index)
  }

  /// Adds `child` to `parent`, which is being mounted, as its next group.
  /// `set_group` would go through all its children again for each.
  fn add_child(&mut self, parent: NodeId, child: NodeId) {
    let Some(node) = self.node_mut(parent) else {
      return;
    };
    node.groups.push(vec![child]);
    self
      .taffy
      .add_child(parent, child)
      .expect("invariant: a parent being mounted and its new child are in the tree");
    self.touch(parent, true);
    self.needs_layout = true;
  }

  /// Replaces the nodes of one child group of `parent`, adding the group if
  /// it is the next one.
  pub(crate) fn set_group(&mut self, parent: NodeId, group: usize, nodes: Vec<NodeId>) {
    let before = self.access_children(parent);
    let Some(node) = self.node_mut(parent) else {
      return;
    };
    if group == node.groups.len() {
      node.groups.push(nodes);
    } else if let Some(slot) = node.groups.get_mut(group) {
      *slot = nodes;
    }
    let children: Vec<NodeId> = node.groups.iter().flatten().copied().collect();
    self
      .taffy
      .set_children(parent, &children)
      .expect("invariant: every node in a child group is in the tree");
    // A reorder may move nothing, yet draws the children in a new order.
    self.touch(parent, true);
    self.needs_layout = true;
    if let Some(before) = before {
      self.children_changed(parent, &before, &children);
    }
  }

  /// Removes `ids` and everything under them, and repaints where they
  /// were. Their owners are disposed by whoever owns them, after the tree
  /// is released.
  pub(crate) fn unmount(&mut self, ids: &[NodeId]) {
    if ids.is_empty() {
      return;
    }
    for id in ids {
      if let Some(node) = self.taffy.get_node_context(*id)
        && node.rect.is_some()
      {
        add_damage(&mut self.damage, node.window_bounds);
      }
    }
    let mut removed = Vec::new();
    let mut pending = ids.to_vec();
    while let Some(next) = pending.pop() {
      removed.push(next);
      if let Ok(children) = self.taffy.children(next) {
        pending.extend(children);
      }
    }
    self.pointer.forget(&removed);
    for node in &removed {
      if let Some(NodeKind::Capture(capture)) = self.node(*node).map(|node| &node.kind) {
        capture.gone();
      }
    }
    self.keyboard.forget(&removed);
    // A parent goes before its children, which then have no list to be
    // searched for in.
    for node in removed {
      // `remove` only fails for a node that isn't in the tree.
      let _ = self.taffy.remove(node);
    }
    let taffy = &self.taffy;
    let here = |node: NodeId| taffy.get_node_context(node).is_some();
    self.captures.retain(|&node| here(node));
    self.images.retain(|&node| here(node));
    self.naturals.retain(|natural| here(natural.node()));
    self.shown_since_layout.retain(|&node| here(node));
    self.revealing.retain(|&(node, _)| here(node));
    self.reveal = self.reveal.filter(|&node| here(node));
    self.needs_layout = true;
  }

  /// Applies `prop` to node `id` with `apply`: once now for a value, or
  /// from an effect under the node's owner for a binding. The effect is
  /// named after the widget path and `name`, for log lines.
  pub(crate) fn bind<T: 'static>(
    &mut self,
    id: NodeId,
    prop: Prop<T>,
    name: &str,
    apply: fn(&mut Tree, NodeId, T),
  ) {
    match prop.0 {
      PropKind::Value(value) => apply(self, id, value),
      PropKind::Binding(mut compute) => {
        let Some(node) = self.node(id) else {
          return;
        };
        let label = format!("{}.{name}", node.path);
        let tree = self.this.clone();
        node
          .cx
          .effect(move || {
            // The user's closure runs before the tree is borrowed.
            let value = compute();
            if let Some(tree) = tree.upgrade() {
              apply(&mut borrow(&tree), id, value);
            }
          })
          .named(label);
      }
    }
  }

  pub(crate) fn bind_opt<T: 'static>(
    &mut self,
    id: NodeId,
    prop: Option<Prop<T>>,
    name: &str,
    apply: fn(&mut Tree, NodeId, T),
  ) {
    if let Some(prop) = prop {
      self.bind(id, prop, name, apply);
    }
  }
}

/// Sets scroll view `id`'s offset along its axis number `AXIS`. The child
/// keeps its layout; only where it is drawn moves.
fn set_offset<const AXIS: usize>(tree: &mut Tree, id: NodeId, value: f32) {
  let change = tree.update(id, |node| match &mut node.kind {
    NodeKind::Scroll(scroll) if scroll.axes[AXIS].offset != value => {
      scroll.axes[AXIS].offset = value;
      Change::Place
    }
    _ => Change::None,
  });
  tree.scrolled |= change == Change::Place;
}

fn set_style(tree: &mut Tree, id: NodeId, style: Style) {
  tree.update_style(id, |node| node.style = style);
}

fn set_accessible_name(tree: &mut Tree, id: NodeId, name: String) {
  let Some(node) = tree.node_mut(id) else {
    return;
  };
  if node.accessible_name.as_ref() != Some(&name) {
    node.accessible_name = Some(name);
    tree.node_event(id, crate::AccessEvent::NameChanged);
  }
}

/// Shows or hides node `id`. Hidden, it and everything in it let go of
/// the keyboard focus and the pointer at once; the next layout frees its
/// space and repaints where it was.
fn set_visible(tree: &mut Tree, id: NodeId, visible: bool) {
  // Seen by a screen reader if laid out, or hidden after it was, which
  // drops its rectangle.
  let seen = tree
    .node(id)
    .is_some_and(|node| node.rect.is_some() || !node.visible);
  if tree.update(id, |node| replace(&mut node.visible, visible)) == Change::None {
    return;
  }
  if seen {
    tree.access_event(|window| crate::AccessEvent::Shown(tree.access_id(window, id), visible));
  }
  // A text that shows or hides changes the name of the button around it.
  tree.button_renamed(id);
  if visible {
    // Once the flush is over, so the fields' `focus` bindings have run.
    tree.shown_since_layout.push(id);
    return;
  }
  let mut hidden = Vec::new();
  let mut pending = vec![id];
  while let Some(next) = pending.pop() {
    hidden.push(next);
    pending.extend(tree.taffy.children(next).unwrap_or_default());
  }
  if tree
    .keyboard
    .focused
    .is_some_and(|focused| hidden.contains(&focused))
  {
    tree.focus(None);
  }
  tree.pointer_hide(&hidden);
}

/// The signal holding what a drag of a button carries: `data` itself, or
/// what its binding last gave, from an effect that never touches the tree.
fn drag_data_signal(
  cx: &Cx,
  path: &str,
  data: Prop<Option<DragValue>>,
) -> Signal<Option<DragValue>> {
  match data.0 {
    PropKind::Value(value) => cx.signal(value),
    PropKind::Binding(mut compute) => {
      let signal = cx.signal(None);
      cx.effect(move || signal.set(compute()))
        .named(format!("{path}.drag_data"));
      signal
    }
  }
}
