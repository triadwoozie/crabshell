//! Tests for the optional GPU backend (`vello` on `wgpu`) and CPU fallback.

use crate::{RenderBackend, Renderer};

#[cfg(feature = "gpu")]
mod accelerated;

#[test]
fn default_renderer_is_cpu_and_backend_switch_respects_feature() {
  let renderer = Renderer::new();
  assert_eq!(renderer.backend(), RenderBackend::Cpu);

  #[cfg(not(feature = "gpu"))]
  {
    let mut gpu = None;
    let logs = super::capture_logs(|| {
      gpu = Some(Renderer::with_backend(RenderBackend::Gpu));
    });
    let gpu = gpu.unwrap();
    assert_eq!(gpu.backend(), RenderBackend::Cpu);
    assert!(
      logs.contains("gpu"),
      "missing gpu feature should log why it fell back to CPU: {logs:?}"
    );
  }

  #[cfg(feature = "gpu")]
  {
    let mut renderer = Renderer::with_backend(RenderBackend::Gpu);
    assert_eq!(
      renderer.backend(),
      RenderBackend::Gpu,
      "expected a Vulkan GPU adapter when built with --features gpu"
    );
    assert_eq!(renderer.set_backend(RenderBackend::Cpu), RenderBackend::Cpu);
    assert_eq!(renderer.backend(), RenderBackend::Cpu);
    assert_eq!(renderer.set_backend(RenderBackend::Gpu), RenderBackend::Gpu);
    assert_eq!(renderer.backend(), RenderBackend::Gpu);
  }
}

/// A 40 by 20 panel in one color, and its pixels drawn on the CPU.
fn plain_scene() -> (super::Scene, crabshell_ui::Window, Vec<u8>) {
  use crabshell_ui::{Color, Style};

  let mut scene = super::Scene::new();
  let window = scene.window(
    scene
      .panel()
      .style(Style::new().background(Color::rgb(10, 20, 30))),
    40.0,
    20.0,
  );
  let cpu = scene.full(&window, 1.0).pixels;
  (scene, window, cpu)
}

#[test]
fn the_gpu_device_opens_when_asked_and_closes_when_asked() {
  let (mut scene, window, cpu) = plain_scene();
  assert!(!scene.renderer.gpu_open(), "a CPU draw opens nothing");

  let logs = super::capture_logs(|| {
    for _ in 0..3 {
      let backend = scene.renderer.set_backend_now(RenderBackend::Gpu);
      assert_eq!(scene.renderer.gpu_open(), backend == RenderBackend::Gpu);
      let _ = scene.full(&window, 1.0);
      scene.renderer.close_gpu();
      assert!(!scene.renderer.gpu_open());
      assert_eq!(scene.renderer.backend(), RenderBackend::Cpu);
      // Closed, it draws on the CPU again.
      assert_eq!(scene.full(&window, 1.0).pixels, cpu);
    }
  });
  #[cfg(feature = "gpu")]
  assert_eq!(
    logs.matches("closed the GPU renderer").count(),
    3,
    "it opens again after each close: {logs}"
  );
  assert!(
    logs.matches("falling back to CPU").count() <= 1,
    "an unavailable GPU is logged once, however often it is asked for: {logs}"
  );
}

#[cfg(feature = "gpu")]
#[test]
fn a_gpu_ask_draws_on_the_cpu_until_one_helper_has_opened_the_device() {
  let (mut scene, window, cpu) = plain_scene();
  let logs = super::capture_logs(|| {
    assert_eq!(
      scene.renderer.set_backend(RenderBackend::Gpu),
      RenderBackend::Cpu,
      "the device opens on a helper thread"
    );
    let helper = scene
      .renderer
      .gpu_opening_watch()
      .expect("a helper opens it");
    assert_eq!(scene.full(&window, 1.0).pixels, cpu, "drawn on the CPU");
    let (woken, wake) = std::sync::mpsc::channel();
    scene.renderer.wake_when_gpu_opens(move || {
      let _ = woken.send(());
    });
    // Asked for again, by this window or another, nothing new opens.
    for _ in 0..3 {
      if scene.renderer.set_backend(RenderBackend::Gpu) == RenderBackend::Cpu
        && scene.renderer.gpu_opening()
      {
        let asked = scene.renderer.gpu_opening_watch().expect("still opening");
        assert!(asked.ptr_eq(&helper), "one helper");
      }
    }
    wake
      .recv_timeout(std::time::Duration::from_secs(30))
      .expect("the helper wakes the shell when done");
    let backend = scene.renderer.set_backend(RenderBackend::Gpu);
    assert!(!scene.renderer.gpu_opening());
    assert_eq!(scene.renderer.gpu_open(), backend == RenderBackend::Gpu);
    // A failed open stays on the CPU, and isn't tried again.
    assert_eq!(scene.renderer.set_backend(RenderBackend::Gpu), backend);
    assert!(!scene.renderer.gpu_opening());
  });
  assert!(logs.matches("falling back to CPU").count() <= 1, "{logs}");
}

/// NVIDIA's driver crashes the process when two threads start it at once,
/// which takes a third closing the last instance in between.
#[cfg(feature = "gpu")]
#[test]
fn threads_make_and_close_vulkan_instances_at_the_same_time() {
  std::thread::scope(|scope| {
    for _ in 0..4 {
      scope.spawn(|| {
        for _ in 0..8 {
          drop(crate::gpu::new_instance());
        }
      });
    }
  });
}

#[cfg(feature = "gpu")]
#[test]
fn giving_up_on_an_opening_device_closes_it_on_the_helper_thread() {
  let (mut scene, _window, _cpu) = plain_scene();
  scene.renderer.set_backend(RenderBackend::Gpu);
  let helper = scene
    .renderer
    .gpu_opening_watch()
    .expect("a helper opens it");
  scene.renderer.close_gpu();
  assert!(!scene.renderer.gpu_opening());
  assert!(!scene.renderer.gpu_open());
  let started = std::time::Instant::now();
  while helper.upgrade().is_some() {
    assert!(
      started.elapsed() < std::time::Duration::from_secs(30),
      "the helper never let the device go"
    );
    std::thread::sleep(std::time::Duration::from_millis(10));
  }

  // Asked for later, a new helper opens a new device.
  scene.renderer.set_backend(RenderBackend::Gpu);
  let again = scene.renderer.gpu_opening_watch().expect("a new helper");
  assert!(!again.ptr_eq(&helper));
  let backend = scene.renderer.set_backend_now(RenderBackend::Gpu);
  assert_eq!(scene.renderer.gpu_open(), backend == RenderBackend::Gpu);
}

#[test]
fn shader_effect_on_cpu_logs_once_and_renders_style_and_children() {
  use crabshell_ui::{Color, Row, ShaderEffect, Style};

  let mut scene = super::Scene::new();
  let panel = scene.panel().child(
    ShaderEffect::liquid_glass()
      .style(
        Style::new()
          .width(80.0)
          .height(40.0)
          .background(Color::rgb(20, 40, 80)),
      )
      .child(
        Row::new().style(
          Style::new()
            .width(20.0)
            .height(20.0)
            .background(Color::rgb(220, 60, 40)),
        ),
      ),
  );
  let window = scene.window(panel, 100.0, 60.0);
  let mut buf = None;
  let logs = super::capture_logs(|| {
    buf = Some(scene.full(&window, 1.0));
    let _ = scene.full(&window, 1.0);
  });
  let buf = buf.unwrap();
  assert_eq!(
    logs
      .matches("ShaderEffect requires RenderBackend::Gpu")
      .count(),
    1,
    "CPU warning should log once per renderer: {logs}"
  );
  // Child box at top-left and shader background beside it both render cleanly.
  assert_eq!(buf.pixel(10, 10), [220, 60, 40, 255]);
  assert_eq!(buf.pixel(50, 20), [20, 40, 80, 255]);
}

/// Set in the children of the test below: `drop`, `exit` or `exit-open`.
#[cfg(feature = "gpu")]
const EXIT_CHILD: &str = "CRABSHELL_TEST_GPU_EXIT";
/// How long the child waits before it gives the device up, in ms.
#[cfg(feature = "gpu")]
const EXIT_DELAY: &str = "CRABSHELL_TEST_GPU_EXIT_DELAY";

/// Run by the test below in a child process: asks for a device, gives it
/// up while it opens or once it is open, or keeps it, and ends the
/// process, by dropping the renderer or as the shell does, with
/// `std::process::exit`.
#[cfg(feature = "gpu")]
#[test]
fn a_child_that_gives_up_a_device_then_ends() {
  let Ok(how) = std::env::var(EXIT_CHILD) else {
    return;
  };
  let delay = std::env::var(EXIT_DELAY)
    .ok()
    .and_then(|delay| delay.parse().ok())
    .unwrap_or(0);
  let mut renderer = Renderer::new();
  renderer.set_backend(RenderBackend::Gpu);
  std::thread::sleep(std::time::Duration::from_millis(delay));
  if how != "exit-open" {
    renderer.close_gpu();
  }
  if how.starts_with("exit") {
    crate::join_gpu_threads();
    std::process::exit(0);
  }
}

#[cfg(feature = "gpu")]
#[test]
fn every_exit_waits_for_the_threads_opening_or_closing_a_device() {
  use std::process::{Command, Stdio};
  use std::time::{Duration, Instant};

  if std::env::var_os(EXIT_CHILD).is_some() {
    return;
  }
  if Renderer::with_backend(RenderBackend::Gpu).backend() != RenderBackend::Gpu {
    eprintln!("no GPU adapter, so no device to give up; skipped");
    return;
  }
  let exe = std::env::current_exe().expect("the test binary");
  for run in 0..21_u64 {
    let how = ["drop", "exit", "exit-open"][run as usize % 3];
    // From giving it up at once, mid-open, to once it is open.
    let delay = run * 23 % 400;
    let mut child = Command::new(&exe)
      .args([
        "--exact",
        "tests::gpu::a_child_that_gives_up_a_device_then_ends",
        "--test-threads=1",
        "-q",
      ])
      .env(EXIT_CHILD, how)
      .env(EXIT_DELAY, delay.to_string())
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .spawn()
      .expect("the child starts");
    let started = Instant::now();
    let status = loop {
      if let Some(status) = child.try_wait().expect("the child is waited for") {
        break status;
      }
      if started.elapsed() > Duration::from_secs(30) {
        let _ = child.kill();
        let _ = child.wait();
        panic!("run {run} ({how}, {delay} ms) hung at its exit");
      }
      std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
      status.success(),
      "run {run} ({how}, {delay} ms) ended with {status}"
    );
  }
}

#[cfg(feature = "gpu")]
#[test]
fn gpu_shadow_passes_reject_non_finite_and_clamp_radius() {
  use crabshell_ui::Color;

  use crate::gpu::shader::{ShadowCast, shadow_passes};

  let base = ShadowCast {
    offset: (0.0, 0.0),
    spread: 0.0,
    sigma: 2.0,
    color: Color::rgb(0, 0, 0),
    cut_out: false,
  };
  for bad in [
    ShadowCast {
      sigma: f32::NAN,
      ..base
    },
    ShadowCast {
      sigma: f32::INFINITY,
      ..base
    },
    ShadowCast {
      sigma: -1.0,
      ..base
    },
    ShadowCast {
      spread: f32::NAN,
      ..base
    },
    ShadowCast {
      spread: f32::INFINITY,
      ..base
    },
    ShadowCast {
      offset: (f32::NAN, 0.0),
      ..base
    },
    ShadowCast {
      offset: (0.0, f32::INFINITY),
      ..base
    },
    ShadowCast {
      offset: (1e20, 0.0),
      ..base
    },
    ShadowCast {
      offset: (0.0, -1e20),
      ..base
    },
  ] {
    assert!(
      shadow_passes(&bad).is_none(),
      "non-finite or negative sigma shadow cast must be rejected"
    );
  }

  // Huge finite spread and sigma clamp to the 256 px GPU tap limit.
  let huge = ShadowCast {
    spread: 10_000.0,
    sigma: 10_000.0,
    ..base
  };
  let passes = shadow_passes(&huge).expect("huge finite shadow clamps cleanly");
  assert_eq!(passes.len(), 4);
  for (_, radius, _, _) in passes {
    assert!(
      radius <= 256.0,
      "GPU shadow pass radius {radius} exceeded 256 px tap cap"
    );
  }
}

#[cfg(feature = "gpu")]
#[test]
fn gpu_skips_non_finite_content_shadow_and_oversized_widgets() {
  use crabshell_ui::{Align, Color, Output, PanelWindow, Row, Shadow, Style};

  let mut gpu = super::Scene::new();
  gpu.renderer.set_backend_now(RenderBackend::Gpu);
  if gpu.renderer.backend() != RenderBackend::Gpu {
    return;
  }
  let build = |shadow: Option<Shadow>| {
    let mut style = Style::new()
      .width(40.0)
      .height(40.0)
      .background(Color::rgb(255, 255, 255));
    if let Some(shadow) = shadow {
      style = style.shadow(shadow);
    }
    PanelWindow::new(&Output::new("DP-1"))
      .style(Style::new().background(Color::rgb(20, 20, 30)))
      .child(
        Row::new()
          .padding(10, 10)
          .align(Align::Start)
          .child(Row::new().style(style)),
      )
  };
  let plain_win = gpu.window(build(None), 80.0, 60.0);
  let plain = gpu.full(&plain_win, 1.0);
  let nan_shadow = Shadow::new(20.0, 0.0, f32::NAN, Color::rgb(255, 0, 0)).follow_content();
  let nan_win = gpu.window(build(Some(nan_shadow)), 80.0, 60.0);
  let nan_buf = gpu.full(&nan_win, 1.0);
  assert!(
    nan_buf.pixels == plain.pixels,
    "NaN content shadow must not draw on GPU"
  );

  // Oversized Image and Icon widgets must be skipped before rasterizing on GPU too.
  let too_wide = crate::images::MAX_SIDE + 1;
  let before = gpu.renderer.rasterized_icons();
  let big_win = gpu.window(
    PanelWindow::new(&Output::new("DP-1"))
      .child(
        crabshell_ui::Image::new(super::fixture("stripes.png"))
          .width(too_wide)
          .height(1),
      )
      .child(crabshell_ui::Icon::new(super::fixture("shapes.svg")).size(5000)),
    64.0,
    64.0,
  );
  let _ = gpu.full(&big_win, 1.0);
  assert_eq!(
    gpu.renderer.rasterized_icons(),
    before,
    "oversized Image and Icon widgets must not rasterize on GPU"
  );
}
