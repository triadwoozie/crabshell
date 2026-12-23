//! [`FloatingWindow`], an ordinary window that the compositor places and
//! the user can move, and what a widget in one can ask of it.

use std::cell::RefCell;
use std::rc::Rc;

use crabshell_reactive::{Signal, untrack};

use crate::access::AccessEvent;
use crate::cx::{Anchor, Cx};
use crate::input::{CursorShape, Handler, run_isolated};
use crate::keyboard::{KeyEvent, KeyHandler};
use crate::prop::{IntoProp, Prop};
use crate::region::Region;
use crate::style::Style;
use crate::tree::{Tree, borrow};
use crate::widgets::{Button, Column, Stack, Widget};
use crate::window::{Anchors, DEFAULT_NAMESPACE, Hints, Output, Window};

pub(crate) type CloseHandler = Rc<Handler<dyn Fn(&Cx)>>;

/// A window like an application's, which the compositor places, tiles or
/// floats: a launcher, a settings panel, a picture viewer. Show one with
/// `cx.floating` from the `crabshell` crate. Every property takes a value
/// or a closure.
///
/// The compositor decides where it goes: xdg-shell lets a client neither
/// choose nor learn its window's position, so it opens where the
/// compositor puts it and can't reopen where it was. Hyprland tiles it
/// unless its size is fixed, by [`fit_content`](Self::fit_content) or a
/// [`min_size`](Self::min_size) equal to its
/// [`max_size`](Self::max_size) on a side, or a window rule floats it.
/// Hyprland also animates it and draws its border, corners and shadow
/// unless a rule matching its [`app_id`](Self::app_id) turns them off.
///
/// ```
/// use crabshell_ui::{FloatingWindow, Text};
///
/// let about = FloatingWindow::new()
///     .title("About")
///     .width(320)
///     .height(200)
///     .child(Text::new("hello"));
/// ```
pub struct FloatingWindow {
  pub(crate) title: Option<Prop<String>>,
  pub(crate) app_id: Option<Prop<String>>,
  pub(crate) width: Option<Prop<u32>>,
  pub(crate) height: Option<Prop<u32>>,
  pub(crate) min_size: Option<Prop<(u32, u32)>>,
  pub(crate) max_size: Option<Prop<(u32, u32)>>,
  pub(crate) maximized: Option<Prop<bool>>,
  pub(crate) fullscreen: Option<Prop<bool>>,
  pub(crate) visible: Option<Prop<bool>>,
  pub(crate) fit_content: Option<Prop<bool>>,
  pub(crate) hints: Hints,
  pub(crate) on_key: Option<KeyHandler>,
  pub(crate) on_key_release: Option<KeyHandler>,
  pub(crate) on_close: Option<CloseHandler>,
  pub(crate) focused: Option<Signal<bool>>,
  pub(crate) style: Option<Prop<Style>>,
  pub(crate) title_bar: Option<Box<dyn Widget>>,
  pub(crate) child: Option<Box<dyn Widget>>,
}

impl Default for FloatingWindow {
  fn default() -> FloatingWindow {
    FloatingWindow::new()
  }
}

impl FloatingWindow {
  /// The default width and height in logical pixels.
  pub const DEFAULT_SIZE: (u32, u32) = (400, 300);

  /// A visible, empty window of the default size.
  pub fn new() -> FloatingWindow {
    FloatingWindow {
      title: None,
      app_id: None,
      width: None,
      height: None,
      min_size: None,
      max_size: None,
      maximized: None,
      fullscreen: None,
      visible: None,
      fit_content: None,
      hints: Hints::default(),
      on_key: None,
      on_key_release: None,
      on_close: None,
      focused: None,
      style: None,
      title_bar: None,
      child: None,
    }
  }

  /// Sets the title the compositor shows, as in a title bar or task list.
  pub fn title(mut self, title: impl IntoProp<String>) -> FloatingWindow {
    self.title = Some(title.into_prop());
    self
  }

  /// Sets the app id, which compositors match window rules on and task
  /// lists group by, such as Hyprland's `class` and Sway's `app_id`. The
  /// default is `"crabshell"`, which also replaces an id holding a NUL
  /// byte. Give each kind of window its own, such as
  /// `"my-shell.settings"`, to tell them apart.
  pub fn app_id(mut self, app_id: impl IntoProp<String>) -> FloatingWindow {
    self.app_id = Some(app_id.into_prop());
    self
  }

  /// Sets the width it asks for, in logical pixels. The compositor may
  /// give it another, as when tiling it.
  pub fn width(mut self, width: impl IntoProp<u32>) -> FloatingWindow {
    self.width = Some(width.into_prop());
    self
  }

  /// Sets the height it asks for, in logical pixels.
  pub fn height(mut self, height: impl IntoProp<u32>) -> FloatingWindow {
    self.height = Some(height.into_prop());
    self
  }

  /// Sets the smallest size the user may make it, as `(width, height)`;
  /// 0 leaves a side free.
  pub fn min_size(mut self, size: impl IntoProp<(u32, u32)>) -> FloatingWindow {
    self.min_size = Some(size.into_prop());
    self
  }

  /// Sets the largest size the user may make it, as `(width, height)`;
  /// 0 leaves a side free.
  pub fn max_size(mut self, size: impl IntoProp<(u32, u32)>) -> FloatingWindow {
    self.max_size = Some(size.into_prop());
    self
  }

  /// Sizes each side whose [`width`](Self::width) or
  /// [`height`](Self::height) is unset from the window's content, title
  /// bar included, and pins that side's minimum and maximum to it, so
  /// the user can't resize it and Sway and Hyprland float the window
  /// when both sides fit. The window grows and shrinks when its content
  /// does. Maximized or fullscreen, it takes the compositor's size.
  /// `false` by default.
  pub fn fit_content(mut self, fit: impl IntoProp<bool>) -> FloatingWindow {
    self.fit_content = Some(fit.into_prop());
    self
  }

  /// Sets whether it asks to fill the screen but for panels.
  pub fn maximized(mut self, maximized: impl IntoProp<bool>) -> FloatingWindow {
    self.maximized = Some(maximized.into_prop());
    self
  }

  /// Sets whether it asks to cover the whole screen.
  pub fn fullscreen(mut self, fullscreen: impl IntoProp<bool>) -> FloatingWindow {
    self.fullscreen = Some(fullscreen.into_prop());
    self
  }

  /// Sets whether it is shown. Hidden, it has no surface at all; shown
  /// again, it is a new window to the compositor.
  pub fn visible(mut self, visible: impl IntoProp<bool>) -> FloatingWindow {
    self.visible = Some(visible.into_prop());
    self
  }

  /// Sets the part of the window that takes pointer input, as
  /// [`PanelWindow::mask`](crate::PanelWindow::mask) does: clicks outside
  /// it reach whatever is below, and `None`, the default, is the whole
  /// window.
  pub fn mask(mut self, mask: impl IntoProp<Option<Region>>) -> FloatingWindow {
    self.hints.mask = Some(mask.into_prop());
    self
  }

  /// Asks the compositor to blur what is behind this part of the window,
  /// as [`PanelWindow::blur`](crate::PanelWindow::blur) does.
  pub fn blur(mut self, region: impl IntoProp<Option<Region>>) -> FloatingWindow {
    self.hints.blur = Some(region.into_prop());
    self
  }

  /// Keeps the screen from idling while `true` and the window is shown,
  /// as [`PanelWindow::inhibit_idle`](crate::PanelWindow::inhibit_idle)
  /// does.
  pub fn inhibit_idle(mut self, inhibit: impl IntoProp<bool>) -> FloatingWindow {
    self.hints.inhibit_idle = Some(inhibit.into_prop());
    self
  }

  /// Takes the compositor's shortcuts while `true` and the window has the
  /// keyboard, as
  /// [`PanelWindow::inhibit_shortcuts`](crate::PanelWindow::inhibit_shortcuts)
  /// does.
  pub fn inhibit_shortcuts(mut self, inhibit: impl IntoProp<bool>) -> FloatingWindow {
    self.hints.inhibit_shortcuts = Some(inhibit.into_prop());
    self
  }

  /// Has the compositor write whether it honors `inhibit_shortcuts`, as
  /// [`PanelWindow::shortcuts_inhibited`](crate::PanelWindow::shortcuts_inhibited)
  /// does.
  pub fn shortcuts_inhibited(mut self, signal: Signal<bool>) -> FloatingWindow {
    self.hints.shortcuts_inhibited = Some(signal);
    self
  }

  /// Holds the focus while `signal` is `true`, with the other windows
  /// given it, as [`PanelWindow::focus_grab`](crate::PanelWindow::focus_grab)
  /// does.
  pub fn focus_grab(mut self, signal: Signal<bool>) -> FloatingWindow {
    self.hints.focus_grab = Some(signal);
    self
  }

  /// Sets the opacity the compositor shows the whole window at, blur
  /// included, as
  /// [`PanelWindow::compositor_opacity`](crate::PanelWindow::compositor_opacity)
  /// does.
  pub fn compositor_opacity(mut self, opacity: impl IntoProp<f32>) -> FloatingWindow {
    self.hints.compositor_opacity = Some(opacity.into_prop());
    self
  }

  /// Tells the compositor which part of the window holds anything to
  /// see, as [`PanelWindow::visible_mask`](crate::PanelWindow::visible_mask)
  /// does.
  pub fn visible_mask(mut self, region: impl IntoProp<Option<Region>>) -> FloatingWindow {
    self.hints.visible_mask = Some(region.into_prop());
    self
  }

  /// Draws the window on the CPU or the GPU, as
  /// [`PanelWindow::renderer`](crate::PanelWindow::renderer) does.
  pub fn renderer(mut self, renderer: impl IntoProp<crate::RenderBackend>) -> FloatingWindow {
    self.hints.renderer = Some(renderer.into_prop());
    self
  }

  /// Runs `handler` for each key the window gets that its focused button
  /// didn't use, as [`PanelWindow::on_key`](crate::PanelWindow::on_key)
  /// does: it returns `true` when it used the key, and otherwise Tab,
  /// Enter and Space do what they do by default. For Escape to close,
  /// call [`Cx::close_window`] from it.
  ///
  /// ```
  /// use crabshell_ui::{FloatingWindow, Key};
  ///
  /// let dialog = FloatingWindow::new().on_key(|cx, event| {
  ///     let escape = event.key == Key::Escape;
  ///     if escape {
  ///         cx.close_window();
  ///     }
  ///     escape
  /// });
  /// ```
  pub fn on_key(mut self, handler: impl Fn(&Cx, &KeyEvent) -> bool + 'static) -> FloatingWindow {
    self.on_key = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Runs `handler` for each key let go while the window has the
  /// keyboard, as
  /// [`PanelWindow::on_key_release`](crate::PanelWindow::on_key_release)
  /// does.
  pub fn on_key_release(mut self, handler: impl Fn(&Cx, &KeyEvent) + 'static) -> FloatingWindow {
    self.on_key_release = Some(Rc::new(Handler::new(move |cx: &Cx, event: &KeyEvent| {
      handler(cx, event);
      false
    })));
    self
  }

  /// Shares whether the window has the keyboard: the window sets
  /// `focused` to `true` when the compositor gives it the keyboard and
  /// back to `false` when the keyboard goes elsewhere, the window hides
  /// or it goes, so a taskbar can tell which of the shell's dialogs is
  /// active. Written only on a change; a shell window that takes the
  /// keyboard, such as a popover, takes it from this one.
  pub fn focused(mut self, focused: Signal<bool>) -> FloatingWindow {
    self.focused = Some(focused);
    self
  }

  /// Runs `handler` when the user or compositor asks the window to close,
  /// as with a title bar's close button. Without one, the window hides
  /// until `visible` turns false and true again.
  pub fn on_close(mut self, handler: impl Fn(&Cx) + 'static) -> FloatingWindow {
    self.on_close = Some(Rc::new(Handler::new(handler)));
    self
  }

  /// Sets the window's style. Its color and font are inherited by every
  /// [`Text`](crate::Text) in it that doesn't set its own.
  pub fn style(mut self, style: impl IntoProp<Style>) -> FloatingWindow {
    crate::prop::add_style(&mut self.style, style.into_prop());
    self
  }

  /// Draws the window's own title bar: `bar` goes above the child, and a
  /// press on it that no button inside takes lets the user drag the
  /// window, as [`Cx::start_move`] does. The window then asks the
  /// compositor for no title bar of its own. Put a close button in it
  /// with [`Cx::close_window`]; the child keeps its own height unless its
  /// style grows.
  ///
  /// The bar has no resize edges, minimize or maximize buttons; add
  /// buttons calling [`Cx::start_resize`] or [`Cx::minimize`]. A compositor
  /// without `zxdg_decoration_manager_v1` may still draw its own bar above
  /// this one.
  ///
  /// ```
  /// use crabshell_ui::{Button, FloatingWindow, Row, Spacer, Text};
  ///
  /// let notes = FloatingWindow::new().title("Notes").title_bar(
  ///     Row::new()
  ///         .child(Text::new("Notes"))
  ///         .child(Spacer::new())
  ///         .child(Button::new(Text::new("X")).on_click(|cx| cx.close_window())),
  /// );
  /// ```
  pub fn title_bar(mut self, bar: impl Widget) -> FloatingWindow {
    self.title_bar = Some(Box::new(bar));
    self
  }

  /// Sets the window's one child, which fills the window, or with a
  /// [`title_bar`](Self::title_bar) goes below it.
  pub fn child(mut self, child: impl Widget) -> FloatingWindow {
    self.child = Some(Box::new(child));
    self
  }
}

/// What the platform needs to show a floating window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FloatingConfig {
  /// The title.
  pub title: String,
  /// The size asked for, in logical pixels.
  pub width: u32,
  /// The size asked for, in logical pixels.
  pub height: u32,
  /// The smallest size; 0 leaves a side free.
  pub min_size: (u32, u32),
  /// The largest size; 0 leaves a side free.
  pub max_size: (u32, u32),
  /// Whether it asks to be maximized.
  pub maximized: bool,
  /// Whether it asks to be fullscreen.
  pub fullscreen: bool,
  /// Whether it should have a surface: visible, and not closed since.
  pub shown: bool,
  /// Whether it draws its own title bar, so it asks for none from the
  /// compositor.
  pub title_bar: bool,
  /// The app id.
  pub app_id: String,
  /// Which sides, width then height, fit the content: the window keeps
  /// its own size on them whatever size the compositor gives.
  pub fits: (bool, bool),
}

/// What a widget asked of the floating window it is in. Moving and
/// resizing need a pointer button held, so ask from a button's
/// `on_press`; asked otherwise, they are ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRequest {
  /// Let the user drag the window, as by its title bar.
  Move,
  /// Let the user resize the window from these edges.
  Resize(Anchors),
  /// Minimize it; the compositor may do nothing.
  Minimize,
}

/// A floating window's settings in its tree.
pub(crate) struct FloatingState {
  title: String,
  app_id: String,
  /// As set; 0 is unset, which the default size or the content fills.
  pub(crate) width: u32,
  pub(crate) height: u32,
  min_size: (u32, u32),
  max_size: (u32, u32),
  pub(crate) maximized: bool,
  pub(crate) fullscreen: bool,
  visible: bool,
  title_bar: bool,
  /// Closed with no `on_close`: hidden until `visible` turns false.
  dismissed: bool,
  /// Kept in the reactive runtime, which drops the user's closure when the
  /// window's owner goes.
  on_close: Signal<Option<CloseHandler>>,
  pub(crate) requests: Vec<WindowRequest>,
}

impl FloatingState {
  /// Shown now: `visible`, and not closed by the compositor since.
  pub(crate) fn shown(&self) -> bool {
    self.visible && !self.dismissed
  }

  pub(crate) fn title(&self) -> &str {
    &self.title
  }
}

impl Window {
  /// Builds `window` under a new child owner of `cx`, as
  /// [`Window::new`] does for a panel.
  pub fn floating(cx: &Cx, mut window: FloatingWindow) -> Window {
    let title_bar = window.title_bar.is_some();
    let child = match window.title_bar.take() {
      Some(bar) => {
        // A button centers its child, so the Stack stretches the bar across.
        let bar = Stack::new().style(Style::new().grow(1.0)).child(bar);
        let bar = Button::new(bar)
          .cursor(CursorShape::Default)
          .on_press(|cx| cx.start_move());
        let column = Column::new().child(bar);
        Some(Box::new(match window.child.take() {
          Some(child) => column.child(child),
          None => column,
        }) as Box<dyn Widget>)
      }
      None => window.child.take(),
    };
    let child = untrack(|| child.map(|child| child.into_element()));
    let path: Rc<str> = "FloatingWindow".into();
    let on_screen = cx.on_screen();
    let cx = cx
      .child()
      .named(path.to_string())
      .in_window(Rc::new(Anchor::default()));
    // Track whether the floating window's surface is actually shown.
    let shown = cx.signal(false);
    on_screen.add(shown);
    let owner = cx.owner();
    let on_close = cx.signal(window.on_close.take());
    let tree = Rc::new_cyclic(|this| {
      RefCell::new(Tree::new(
        this.clone(),
        "FloatingWindow",
        Output::new(""),
        cx,
        path,
      ))
    });
    borrow(&tree).mount_floating(window, child, on_close, shown, title_bar);
    Window { tree, owner }
  }

  /// A floating window's settings; `None` for a panel or popup. Read
  /// them only after the first flush, as [`surface`](Self::surface).
  pub fn floating_config(&self) -> Option<FloatingConfig> {
    let tree = self.tree.borrow();
    let floating = tree.floating.as_ref()?;
    let (default_width, default_height) = FloatingWindow::DEFAULT_SIZE;
    // Before the first layout, nothing is fitted yet.
    let (fit_width, fit_height) = tree.fit_axes();
    let (fitted_width, fitted_height) = tree.surface.fitted;
    let fit_width = fit_width && fitted_width > 0;
    let fit_height = fit_height && fitted_height > 0;
    let side = |fit: bool, fitted: u32, asked: u32, default: u32| match () {
      _ if fit => fitted,
      _ if asked == 0 => default,
      _ => asked,
    };
    let pin = |limit: (u32, u32)| {
      (
        if fit_width { fitted_width } else { limit.0 },
        if fit_height { fitted_height } else { limit.1 },
      )
    };
    Some(FloatingConfig {
      title: floating.title.clone(),
      width: side(fit_width, fitted_width, floating.width, default_width),
      height: side(fit_height, fitted_height, floating.height, default_height),
      min_size: pin(floating.min_size),
      max_size: pin(floating.max_size),
      maximized: floating.maximized,
      fullscreen: floating.fullscreen,
      shown: floating.visible && !floating.dismissed,
      title_bar: floating.title_bar,
      app_id: floating.app_id.clone(),
      fits: (fit_width, fit_height),
    })
  }

  /// The user or compositor asked this floating window to close: its
  /// `on_close` runs, or without one it hides.
  pub fn request_close(&self) {
    close(&self.tree);
  }

  /// Takes what the window's widgets asked of it since the last call.
  pub fn take_requests(&self) -> Vec<WindowRequest> {
    let mut tree = borrow(&self.tree);
    tree
      .floating
      .as_mut()
      .map(|floating| std::mem::take(&mut floating.requests))
      .unwrap_or_default()
  }
}

/// Closes the floating window `tree` is: its `on_close` runs, or it hides.
fn close(tree: &RefCell<Tree>) {
  let call = {
    let mut tree = borrow(tree);
    let root = tree.root;
    let Some(floating) = tree.floating.as_mut() else {
      return tracing::warn!("close_window works only in a floating window");
    };
    let handler = untrack(|| floating.on_close.try_with(Option::clone)).flatten();
    let Some(handler) = handler else {
      floating.dismissed = true;
      tree.surface.changed = true;
      tree.access_event(|_| AccessEvent::WindowsChanged);
      return;
    };
    let Some(node) = tree.node(root) else {
      return;
    };
    (node.cx.clone(), Rc::clone(&node.path), handler)
  };
  let (cx, path, handler) = call;
  run_isolated(&path, "on_close", handler, |f| f(&cx));
}

impl Cx {
  /// Closes the floating window this widget is in, as the compositor's
  /// close does: its `on_close` runs, or without one it hides until
  /// `visible` turns false and true again. For a title bar's close button.
  pub fn close_window(&self) {
    match self.anchor.as_ref().and_then(|anchor| anchor.get()) {
      Some((tree, _)) => close(&tree),
      None => tracing::warn!("close_window needs a widget's context in a floating window"),
    }
  }

  /// Lets the user drag the floating window this widget is in, as by a
  /// title bar. Call it from a button's `on_press`, while the pointer
  /// button is held.
  pub fn start_move(&self) {
    self.request(WindowRequest::Move);
  }

  /// Lets the user resize the floating window this widget is in from
  /// `edges`, such as `Edge::Bottom | Edge::Right`. Call it from a
  /// button's `on_press`.
  pub fn start_resize(&self, edges: impl Into<Anchors>) {
    self.request(WindowRequest::Resize(edges.into()));
  }

  /// Asks to minimize the floating window this widget is in. Sway and
  /// Hyprland leave the window where it is.
  pub fn minimize(&self) {
    self.request(WindowRequest::Minimize);
  }

  fn request(&self, request: WindowRequest) {
    let Some((tree, _)) = self.anchor.as_ref().and_then(|anchor| anchor.get()) else {
      return tracing::warn!("{request:?} needs a widget's context in a floating window");
    };
    let mut tree = borrow(&tree);
    // A panel with a position moves itself.
    if request == WindowRequest::Move
      && tree.floating.is_none()
      && tree.surface.position_signal.is_some()
    {
      return tree.start_panel_move();
    }
    match tree.floating.as_mut() {
      Some(floating) => floating.requests.push(request),
      None => tracing::warn!("{request:?} works only in a floating window"),
    }
  }
}

impl Tree {
  /// Applies a floating window's own properties and adds its child.
  fn mount_floating(
    &mut self,
    window: FloatingWindow,
    child: Option<crate::widgets::Element>,
    on_close: Signal<Option<CloseHandler>>,
    shown: Signal<bool>,
    title_bar: bool,
  ) {
    self.surface.shown = Some(shown);
    self.floating = Some(FloatingState {
      title: String::new(),
      app_id: String::from(DEFAULT_NAMESPACE),
      width: 0,
      height: 0,
      min_size: (0, 0),
      max_size: (0, 0),
      maximized: false,
      fullscreen: false,
      visible: true,
      title_bar,
      dismissed: false,
      on_close,
      requests: Vec::new(),
    });
    let root = self.root;
    let FloatingWindow {
      title,
      app_id,
      width,
      height,
      min_size,
      max_size,
      maximized,
      fullscreen,
      visible,
      fit_content,
      hints,
      on_key,
      on_key_release,
      on_close: _,
      focused,
      style,
      title_bar: _,
      child: _,
    } = window;
    self.bind_opt(root, title, "title", |tree, root, value| {
      if tree.set_floating(|f| &mut f.title, value) {
        tree.node_event(root, AccessEvent::NameChanged);
      }
    });
    self.keyboard.handler = on_key;
    self.keyboard.release = on_key_release;
    self.keyboard.entered_signal = focused;
    self.bind_opt(root, app_id, "app_id", |tree, _, value| {
      tree.set_floating(|f| &mut f.app_id, value);
    });
    // Which sides fit depends on the size settings, so each lays out again.
    self.bind_opt(root, width, "width", |tree, _, value| {
      tree.needs_layout |= tree.set_floating(|f| &mut f.width, value);
    });
    self.bind_opt(root, height, "height", |tree, _, value| {
      tree.needs_layout |= tree.set_floating(|f| &mut f.height, value);
    });
    self.bind_opt(root, fit_content, "fit_content", |tree, _, value| {
      if tree.surface.fit_content != value {
        tree.surface.fit_content = value;
        tree.surface.changed = true;
        tree.needs_layout = true;
      }
    });
    self.bind_opt(root, min_size, "min_size", |tree, _, value| {
      tree.set_floating(|f| &mut f.min_size, value);
    });
    self.bind_opt(root, max_size, "max_size", |tree, _, value| {
      tree.set_floating(|f| &mut f.max_size, value);
    });
    self.bind_opt(root, maximized, "maximized", |tree, _, value| {
      tree.needs_layout |= tree.set_floating(|f| &mut f.maximized, value);
    });
    self.bind_opt(root, fullscreen, "fullscreen", |tree, _, value| {
      tree.needs_layout |= tree.set_floating(|f| &mut f.fullscreen, value);
    });
    self.bind_opt(root, visible, "visible", |tree, _, value| {
      // Hiding forgets a close, so showing again shows.
      let mut changed = !value && tree.set_floating(|f| &mut f.dismissed, false);
      changed |= tree.set_floating(|f| &mut f.visible, value);
      if changed {
        tree.access_event(|_| AccessEvent::WindowsChanged);
      }
    });
    self.bind_compositor_hints(hints);
    self.mount_root(style, child);
    self.surface.changed = true;
  }

  /// Sets one floating setting and remembers that the settings changed,
  /// and says whether it did.
  fn set_floating<T: PartialEq>(
    &mut self,
    field: impl FnOnce(&mut FloatingState) -> &mut T,
    value: T,
  ) -> bool {
    let Some(floating) = self.floating.as_mut() else {
      return false;
    };
    let slot = field(floating);
    if *slot == value {
      return false;
    }
    *slot = value;
    self.surface.changed = true;
    true
  }
}
