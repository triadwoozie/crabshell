//! `CRABSHELL_RENDERER`, `cx.set_renderer` and each window's own
//! renderer: which wins, the fallback without a GPU, and a call outside a
//! running shell.

use std::time::Duration;

use crabshell_reactive::Runtime;
use crabshell_ui::{Cx, Edge, Output, PanelWindow};
use crabshell_wayland::EventLoop;
use smithay_client_toolkit::reexports::client::Connection;

use super::fake::{Fake, Globals};

use crate::prelude::*;
use crate::shell::{Shell, renderer_backend};

#[test]
fn crabshell_renderer_names_cpu_or_gpu() {
  assert_eq!(renderer_backend(None), (None, None));
  assert_eq!(renderer_backend(Some("")), (None, None));
  assert_eq!(renderer_backend(Some("  ")), (None, None));
  assert_eq!(
    renderer_backend(Some("cpu")),
    (Some(RenderBackend::Cpu), None)
  );
  assert_eq!(
    renderer_backend(Some(" GPU ")),
    (Some(RenderBackend::Gpu), None)
  );
  let (backend, problem) = renderer_backend(Some("vulkan"));
  assert_eq!(backend, None);
  assert_eq!(
    problem.as_deref(),
    Some("CRABSHELL_RENDERER=\"vulkan\" isn't a renderer (cpu or gpu); keeping the default")
  );
}

#[test]
fn set_renderer_outside_shell_logs_an_error() {
  let cx = Cx::new(Runtime::current().new_owner());
  let logs = super::capture_logs(|| cx.set_renderer(RenderBackend::Gpu));
  assert!(
    logs.contains("cx.set_renderer needs the shell crabshell::run starts"),
    "{logs}"
  );
  cx.owner().dispose();
}

/// A shell on a fake compositor running `root`, forced to `forced` as
/// `CRABSHELL_RENDERER` would, after its first turns.
fn shell(forced: Option<RenderBackend>, root: impl FnOnce(&Cx)) -> (Fake, Shell) {
  let (fake, stream) = Fake::start(Globals::default());
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let mut shell = Shell::build(
    event_loop,
    serde_json::Map::new(),
    [None, None],
    None,
    false,
    forced,
    root,
  )
  .expect("root runs");
  let deadline = std::time::Instant::now() + Duration::from_secs(5);
  loop {
    let platform = shell.platform();
    let ids: Vec<_> = platform.windows().map(|(id, _)| id).collect();
    let drawn = ids.iter().all(|&id| {
      platform
        .window_info(id)
        .is_some_and(|info| info.commits > 0)
    });
    if !ids.is_empty() && drawn {
      break;
    }
    assert!(std::time::Instant::now() < deadline, "first frames");
    shell
      .dispatch(Some(Duration::from_millis(5)))
      .expect("the connection works");
  }
  (fake, shell)
}

/// What each window asked to be drawn with, by namespace.
fn renderers(shell: &mut Shell) -> Vec<(String, Option<RenderBackend>)> {
  let platform = shell.platform();
  let mut all: Vec<_> = platform
    .windows()
    .map(|(id, window)| {
      let info = platform.window_info(id).expect("the window");
      (window.surface().namespace, info.renderer)
    })
    .collect();
  all.sort_by(|a, b| a.0.cmp(&b.0));
  all
}

/// A bar named `name`, drawn with `renderer` when given.
fn bar(output: &Output, name: &str, renderer: Option<RenderBackend>) -> PanelWindow {
  let bar = PanelWindow::new(output)
    .anchors(Edge::Top | Edge::Left)
    .width(100)
    .height(20)
    .namespace(name);
  match renderer {
    Some(renderer) => bar.renderer(renderer),
    None => bar,
  }
}

#[test]
fn windows_without_a_renderer_take_the_default_and_the_others_keep_theirs() {
  let (_fake, mut shell) = shell(None, |cx| {
    cx.set_renderer(RenderBackend::Gpu);
    cx.per_output(|_cx, output| {
      vec![
        bar(output, "bar", None),
        bar(output, "picker", Some(RenderBackend::Cpu)),
      ]
    });
  });
  assert_eq!(
    renderers(&mut shell),
    [
      ("bar".into(), Some(RenderBackend::Gpu)),
      ("picker".into(), Some(RenderBackend::Cpu)),
    ]
  );
}

#[test]
fn crabshell_renderer_beats_the_default_and_every_windows_own() {
  let (_fake, mut shell) = shell(Some(RenderBackend::Cpu), |cx| {
    cx.set_renderer(RenderBackend::Gpu);
    cx.per_output(|_cx, output| {
      vec![
        bar(output, "bar", None),
        bar(output, "picker", Some(RenderBackend::Gpu)),
      ]
    });
  });
  assert_eq!(
    renderers(&mut shell),
    [
      ("bar".into(), Some(RenderBackend::Cpu)),
      ("picker".into(), Some(RenderBackend::Cpu)),
    ]
  );
  assert!(!shell.platform().gpu_open());
}

#[test]
fn a_gpu_window_without_the_feature_or_an_adapter_falls_back_with_one_warning() {
  let mut logs = String::new();
  let mut built = None;
  logs.push_str(&super::capture_logs(|| {
    built = Some(shell(None, |cx| {
      cx.per_output(|_cx, output| {
        vec![
          bar(output, "one", Some(RenderBackend::Gpu)),
          bar(output, "two", Some(RenderBackend::Gpu)),
        ]
      });
    }));
  }));
  let _ = built.expect("the shell");
  // With the feature, the device opens on a helper thread, which
  // crabshell-render's tests follow.
  #[cfg(not(feature = "gpu"))]
  {
    assert_eq!(
      logs.matches("falling back to CPU").count(),
      1,
      "logged once for every window: {logs}"
    );
    assert!(logs.contains("without the `gpu` feature"), "{logs}");
  }
}

#[test]
fn text_hinting_and_subpixel_order_reach_the_platform() {
  let cx = Cx::new(Runtime::current().new_owner());
  let logs = super::capture_logs(|| {
    cx.set_text_hinting(TextHinting::Normal);
    cx.set_subpixel_order(SubpixelOrder::Auto);
  });
  assert!(
    logs.contains("cx.set_text_hinting needs the shell crabshell::run starts"),
    "{logs}"
  );
  assert!(
    logs.contains("cx.set_subpixel_order needs the shell crabshell::run starts"),
    "{logs}"
  );
  cx.owner().dispose();

  let (_fake, stream) = Fake::start(Globals::default());
  let connection = Connection::from_socket(stream).expect("a connection");
  let event_loop = EventLoop::with_connection(connection).expect("the platform starts");
  let mut shell = Shell::new(event_loop, |cx| {
    cx.set_text_hinting(TextHinting::Normal);
    cx.set_subpixel_order(SubpixelOrder::Auto);
  })
  .expect("root runs");
  shell
    .dispatch(Some(Duration::from_millis(10)))
    .expect("the connection works");
  assert_eq!(shell.platform().subpixel_order(), SubpixelOrder::Auto);
  assert_eq!(
    shell.platform().text_system().hinting(),
    TextHinting::Normal
  );
}
