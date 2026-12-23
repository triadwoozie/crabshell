//! Tests for the optional GPU backend (`vello` on `wgpu`) and CPU fallback.

use crate::{RenderBackend, Renderer};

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

#[cfg(feature = "gpu")]
mod accelerated {
  use crabshell_ui::{
    Align, Canvas as UiCanvas, Color, Cx, Fit, Font, Gradient, Image, Mask, Output, PanelWindow,
    Path, Point, Region, Row, Shadow, Stack, Stroke, Style, Text,
  };

  use super::super::{Buffer, Scene, fixture};
  use crate::{BufferAge, Canvas, DamageHistory, PixelFormat, RenderBackend};

  fn gpu_scene() -> Scene {
    let mut scene = Scene::new();
    assert_eq!(
      scene.renderer.set_backend_now(RenderBackend::Gpu),
      RenderBackend::Gpu
    );
    scene
  }

  fn close(a: [u8; 4], b: [u8; 4], tol: u8) -> bool {
    a.into_iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tol)
  }

  #[test]
  fn gpu_draws_boxes_gradients_borders_and_premultiplied_argb8888() {
    let build = |cx: &Cx| {
      let _ = cx;
      PanelWindow::new(&Output::new("DP-1"))
        .style(Style::new().background(Color::rgba(0x20, 0x40, 0x60, 0x80)))
        .child(
          Row::new()
            .padding(8, 8)
            .gap(8)
            .child(
              Row::new().style(
                Style::new()
                  .width(60.0)
                  .height(40.0)
                  .radius(8.0)
                  .background(Color::rgb(0xe0, 0x40, 0x30))
                  .border(2.0, Color::rgb(0xff, 0xff, 0xff)),
              ),
            )
            .child(
              Row::new().style(
                Style::new()
                  .width(60.0)
                  .height(40.0)
                  .gradient(Gradient::linear(
                    90.0,
                    Color::rgb(0xff, 0x00, 0x00),
                    Color::rgb(0x00, 0x00, 0xff),
                  ))
                  .border(2.0, Color::rgb(0xee, 0xee, 0x00))
                  .border_dash(6.0, 4.0),
              ),
            )
            .child(
              Row::new().style(
                Style::new()
                  .width(60.0)
                  .height(40.0)
                  .gradient(Gradient::sweep(
                    0.0,
                    Color::rgb(0x00, 0xff, 0x00),
                    Color::rgb(0xff, 0x00, 0xff),
                  )),
              ),
            ),
        )
    };

    let mut cpu = Scene::new();
    let cpu_win = cpu.window(build(&cpu.cx), 220.0, 60.0);
    let cpu_buf = cpu.full(&cpu_win, 1.0);

    let mut gpu = gpu_scene();
    let gpu_win = gpu.window(build(&gpu.cx), 220.0, 60.0);
    let gpu_buf = gpu.full(&gpu_win, 1.0);

    // Translucent background must be premultiplied identically to CPU.
    let bg_cpu = cpu_buf.pixel(2, 2);
    let bg_gpu = gpu_buf.pixel(2, 2);
    assert!(
      close(bg_cpu, bg_gpu, 2),
      "background mismatch: cpu={bg_cpu:?} gpu={bg_gpu:?}"
    );
    // Solid box interior.
    assert!(
      close(cpu_buf.pixel(38, 28), gpu_buf.pixel(38, 28), 2),
      "solid box mismatch: cpu={:?} gpu={:?}",
      cpu_buf.pixel(38, 28),
      gpu_buf.pixel(38, 28)
    );
    // Linear gradient left vs right.
    let left_gpu = gpu_buf.pixel(82, 28);
    let right_gpu = gpu_buf.pixel(130, 28);
    assert!(
      left_gpu[0] > left_gpu[2] && right_gpu[2] > right_gpu[0],
      "linear gradient should run red -> blue: left={left_gpu:?} right={right_gpu:?}"
    );
    assert!(
      close(cpu_buf.pixel(106, 28), gpu_buf.pixel(106, 28), 4),
      "linear gradient midpoint mismatch: cpu={:?} gpu={:?}",
      cpu_buf.pixel(106, 28),
      gpu_buf.pixel(106, 28)
    );
    // Sweep gradient top-right vs top-left should match CPU direction.
    assert!(
      close(cpu_buf.pixel(185, 20), gpu_buf.pixel(185, 20), 6),
      "sweep gradient mismatch: cpu={:?} gpu={:?}",
      cpu_buf.pixel(185, 20),
      gpu_buf.pixel(185, 20)
    );

    // Check PixelFormat::Argb8888 (Wayland BGRA premultiplied order) directly.
    let mut argb = vec![0_u8; 220 * 60 * 4];
    gpu
      .renderer
      .draw(
        &gpu_win.view(),
        &[],
        &mut gpu.text,
        &mut DamageHistory::new(),
        Canvas {
          pixels: &mut argb,
          width: 220,
          height: 60,
          scale: 1.0,
          format: PixelFormat::Argb8888,
          age: &mut BufferAge::default(),
        },
      )
      .expect("draw argb");
    let at = (2 * 220 + 2) * 4;
    let bgra = [argb[at], argb[at + 1], argb[at + 2], argb[at + 3]];
    assert!(
      close(bgra, [bg_gpu[2], bg_gpu[1], bg_gpu[0], bg_gpu[3]], 1),
      "ARGB8888 should swap R and B channels: bgra={bgra:?} rgba={bg_gpu:?}"
    );
  }

  #[test]
  fn gpu_draws_shadows_clips_transforms_and_opacity() {
    let build = || {
      PanelWindow::new(&Output::new("DP-1"))
        .style(Style::new().background(Color::rgb(0x18, 0x1a, 0x22)))
        .child(
          Stack::new()
            .style(Style::new().width(240.0).height(120.0))
            .child(
              // Outer blurred shadow + inset shadow + rounded clip.
              Row::new()
                .style(
                  Style::new()
                    .left(20.0)
                    .top(20.0)
                    .width(80.0)
                    .height(60.0)
                    .radius(12.0)
                    .background(Color::rgb(0x30, 0x60, 0xa0))
                    .shadow(Shadow::new(0.0, 6.0, 12.0, Color::rgba(0, 0, 0, 180)).cut_out())
                    .clip(true),
                )
                .child(
                  Row::new().style(
                    Style::new()
                      .width(80.0)
                      .height(60.0)
                      .background(Color::rgb(0x40, 0x80, 0xc0))
                      .shadow(Shadow::new(0.0, 2.0, 6.0, Color::rgba(0, 0, 0, 160)).inset()),
                  ),
                ),
            )
            .child(
              // Transformed + translucent card.
              Row::new().style(
                Style::new()
                  .left(130.0)
                  .top(30.0)
                  .width(60.0)
                  .height(40.0)
                  .background(Color::rgb(0xfa, 0x80, 0x20))
                  .opacity(0.5)
                  .translate(10.0, 5.0),
              ),
            ),
        )
    };

    let mut cpu = Scene::new();
    let cpu_win = cpu.window(build(), 240.0, 120.0);
    let cpu_buf = cpu.full(&cpu_win, 1.0);

    let mut gpu = gpu_scene();
    let gpu_win = gpu.window(build(), 240.0, 120.0);
    let gpu_buf = gpu.full(&gpu_win, 1.0);

    // Shadow pixel below the card should be darker than the plain background.
    let shadow_gpu = gpu_buf.pixel(60, 84);
    let plain_gpu = gpu_buf.pixel(2, 2);
    assert!(
      shadow_gpu[0] < plain_gpu[0] && shadow_gpu[2] < plain_gpu[2],
      "blurred drop shadow should darken below the card: shadow={shadow_gpu:?} bg={plain_gpu:?}"
    );
    // Transformed + 50% opacity card lands at (140..200, 35..75) and blends over bg.
    let card_cpu = cpu_buf.pixel(170, 55);
    let card_gpu = gpu_buf.pixel(170, 55);
    assert!(
      close(card_cpu, card_gpu, 4),
      "transformed translucent card mismatch: cpu={card_cpu:?} gpu={card_gpu:?}"
    );
    // Outside the translated card's original box (left=132, top=32) stays background.
    assert!(close(gpu_buf.pixel(132, 32), plain_gpu, 2));
  }

  #[test]
  fn gpu_draws_masks_and_boolean_mask_regions() {
    let quad = Region::quad([(20.0, 0.0), (80.0, 0.0), (60.0, 60.0), (0.0, 60.0)]);
    let punched = Region::rect(0, 0, 80, 60).subtract(Region::rect(20, 15, 40, 30).radius(6.0));
    let build = move || {
      PanelWindow::new(&Output::new("DP-1"))
        .style(Style::new().background(Color::rgb(0x10, 0x10, 0x14)))
        .child(
          Row::new()
            .gap(10)
            .padding(10, 10)
            // Slanted quad card (like WallPicker).
            .child(
              Row::new()
                .style(
                  Style::new()
                    .width(80.0)
                    .height(60.0)
                    .background(Color::rgb(0x30, 0xd0, 0x80)),
                )
                .mask_region(Some(quad.clone())),
            )
            // Subtracted hole mask region.
            .child(
              Row::new()
                .style(
                  Style::new()
                    .width(80.0)
                    .height(60.0)
                    .background(Color::rgb(0xd0, 0x50, 0x90)),
                )
                .mask_region(Some(punched.clone())),
            )
            // Style::mask(Mask::gradient) fading left -> right.
            .child(
              Row::new().style(
                Style::new()
                  .width(60.0)
                  .height(60.0)
                  .background(Color::rgb(0x40, 0x90, 0xf0))
                  .mask(Mask::gradient(Gradient::linear(
                    90.0,
                    Color::rgba(255, 255, 255, 0),
                    Color::rgba(255, 255, 255, 255),
                  ))),
              ),
            ),
        )
    };

    let mut cpu = Scene::new();
    let cpu_win = cpu.window(build(), 260.0, 80.0);
    let cpu_buf = cpu.full(&cpu_win, 1.0);

    let mut gpu = gpu_scene();
    let gpu_win = gpu.window(build(), 260.0, 80.0);
    let gpu_buf = gpu.full(&gpu_win, 1.0);

    // Slanted quad: top-left corner (12, 12) is outside quad -> bg; center (50, 40) is green.
    assert!(close(gpu_buf.pixel(12, 12), cpu_buf.pixel(12, 12), 3));
    assert!(close(gpu_buf.pixel(50, 40), cpu_buf.pixel(50, 40), 3));
    // Subtracted hole: border (105, 15) is pink; inside hole (140, 40) is dark bg!
    assert!(
      close(gpu_buf.pixel(105, 15), cpu_buf.pixel(105, 15), 3),
      "outer frame of subtracted region mismatch: gpu={:?} cpu={:?}",
      gpu_buf.pixel(105, 15),
      cpu_buf.pixel(105, 15)
    );
    assert!(
      close(gpu_buf.pixel(140, 40), cpu_buf.pixel(140, 40), 3),
      "punched hole of subtracted region should show bg: gpu={:?} cpu={:?}",
      gpu_buf.pixel(140, 40),
      cpu_buf.pixel(140, 40)
    );
    // Gradient mask: right side brighter blue than left side.
    let left_m = gpu_buf.pixel(194, 40);
    let right_m = gpu_buf.pixel(245, 40);
    assert!(
      right_m[2] > left_m[2] + 100,
      "gradient mask should fade in from left to right: left={left_m:?} right={right_m:?}"
    );
  }

  #[test]
  fn gpu_draws_canvas_text_and_images() {
    let icon_path = fixture("stripes.png");
    let build = move || {
      PanelWindow::new(&Output::new("DP-1"))
        .style(
          Style::new()
            .background(Color::rgb(0x18, 0x18, 0x20))
            .color(Color::rgb(0xf0, 0xf0, 0xf8)),
        )
        .child(
          Row::new()
            .padding(8, 8)
            .gap(10)
            .align(Align::Center)
            .child(
              UiCanvas::new(|pen| {
                let size = pen.size();
                let ring = Path::new().arc(
                  Point::new(size.width / 2.0, size.height / 2.0),
                  14.0,
                  0.0,
                  360.0,
                );
                pen.stroke(&ring, &Stroke::new(4.0, Color::rgb(0x40, 0xe0, 0x90)));
              })
              .style(Style::new().width(40.0).height(40.0)),
            )
            .child(
              Text::new("Hello GPU").style(
                Style::new()
                  .font(Font::new("sans-serif", 16.0))
                  .underline(true),
              ),
            )
            .child(
              Image::new(icon_path.clone())
                .width(32)
                .height(32)
                .fit(Fit::Cover),
            ),
        )
    };

    let mut cpu = Scene::new();
    let cpu_win = cpu.window(build(), 240.0, 56.0);
    let cpu_buf = cpu.full(&cpu_win, 1.0);

    let mut gpu = gpu_scene();
    let win = gpu.window(build(), 240.0, 56.0);
    let buf = gpu.full(&win, 1.0);
    let bg = buf.pixel(1, 1);

    // Canvas ring drew green pixels inside (8..48, 8..48).
    let has_green = (8..48).any(|y| {
      (8..48).any(|x| {
        let p = buf.pixel(x, y);
        p[1] > 180 && p[0] < 100
      })
    });
    assert!(has_green, "canvas stroke ring should render green pixels");

    // Text drew bright glyph pixels inside (58..170, 8..48).
    let buf_ref = &buf;
    let bright_text_pixels = (8..48)
      .flat_map(|y| (58..170).map(move |x| buf_ref.pixel(x, y)))
      .filter(|p| p[0] > 150 && p[1] > 150 && p[2] > 150)
      .count();
    assert!(
      bright_text_pixels > 40,
      "expected rendered text pixels on GPU, found {bright_text_pixels}"
    );

    // Image fixture matches CPU pixels inside the image slot.
    let view = win.view();
    let img_node = crate::tests::node_at(view.root(), &[0, 2]);
    let img_rect = img_node.rect();
    let cx = (img_rect.x + img_rect.width / 2.0) as u32;
    let cy = (img_rect.y + img_rect.height / 2.0) as u32;
    let cpu_px = cpu_buf.pixel(cx, cy);
    let gpu_px = buf.pixel(cx, cy);
    assert_ne!(
      gpu_px, bg,
      "image fixture stripes.png should draw over background"
    );
    assert!(
      close(cpu_px, gpu_px, 4),
      "image pixel mismatch: cpu={cpu_px:?} gpu={gpu_px:?}"
    );
  }

  /// Cards laid out past the window's edge and translated into view draw
  /// as the same cards laid out there, through 2D and 3D layers.
  #[test]
  fn gpu_draws_cards_translated_in_from_past_the_window_edge() {
    use super::super::transform::far_cards;
    for (depth, scale) in [0.0, 1.0]
      .into_iter()
      .flat_map(|depth| [1.0, 1.25, 1.5, 1.75, 2.0].map(|scale| (depth, scale)))
    {
      let mut gpu = gpu_scene();
      let panel = far_cards(&gpu, 0, move || {
        Style::new().translate(-200.0, 0.0).translate_z(depth)
      });
      let window = gpu.window(panel, 200.0, 40.0);
      let panel = far_cards(&gpu, 2, Style::new);
      let there = gpu.window(panel, 200.0, 40.0);
      let (drawn, want) = (gpu.full(&window, scale), gpu.full(&there, scale));
      let worst = drawn
        .pixels
        .iter()
        .zip(&want.pixels)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
      assert!(
        worst <= Some(4),
        "{worst:?} off the cards laid out in view at {scale}, depth {depth}"
      );
    }
  }

  /// A repaint whose edge crosses a moved card's rounded corner draws the
  /// corner as a full draw does, through 2D and 3D layers.
  #[test]
  fn gpu_repaints_a_corner_of_a_moved_card_as_a_full_draw() {
    for (depth, scale) in [0.0, 1.0]
      .into_iter()
      .flat_map(|depth| [1.0, 1.25, 1.5, 1.75, 2.0].map(|scale| (depth, scale)))
    {
      let mut gpu = gpu_scene();
      let lit = gpu.cx.signal(false);
      // A card laid out past the window's edge and moved to 62.5, 0.
      let card = Style::new()
        .width(80.0)
        .height(40.0)
        .shrink(0.0)
        .radius(6.0)
        .background(Color::hex("#45475a"))
        .border(2.0, Color::hex("#fab387"));
      let cards = Row::new()
        .padding(0, 200)
        .align(Align::Start)
        .style(move || Style::new().translate(-137.5, 0.0).translate_z(depth))
        .child(Row::new().style(card));
      // A faint box over the card's top-left corner.
      let faint = Row::new()
        .padding(3, 66)
        .align(Align::Start)
        .child(Row::new().style(move || {
          let alpha = if lit.get() { 40 } else { 20 };
          Style::new()
            .width(8.0)
            .height(8.0)
            .background(Color::rgba(255, 255, 255, alpha))
        }));
      let panel = gpu.panel().child(Stack::new().child(cards).child(faint));
      let window = gpu.window(panel, 200.0, 40.0);
      let mut history = DamageHistory::new();
      let mut buffer = Buffer::new(&window, scale);
      gpu.draw(&window, &mut history, &mut buffer);
      lit.set(true);
      gpu.frame(&window);
      let report = gpu.draw(&window, &mut history, &mut buffer);
      assert!(
        report.iter().all(|rect| rect.width < 40),
        "only the faint box repaints: {report:?}"
      );
      let full = gpu.full(&window, scale);
      let worst = buffer
        .pixels
        .iter()
        .zip(&full.pixels)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
      assert!(
        worst <= Some(1),
        "{worst:?} off a full draw at {scale}, depth {depth}"
      );
    }
  }

  #[test]
  fn gpu_partial_damage_repaint_matches_full_draw_across_scales() {
    for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
      let mut gpu = gpu_scene();
      let lit = gpu.cx.signal(false);
      let panel = PanelWindow::new(&Output::new("DP-1"))
        .style(Style::new().background(Color::rgb(0x1e, 0x1e, 0x2e)))
        .child(
          Row::new()
            .padding(6, 6)
            .gap(8)
            .child(Row::new().style(move || {
              Style::new()
                .width(40.0)
                .height(24.0)
                .radius(6.0)
                .background(if lit.get() {
                  Color::rgb(0x80, 0xe0, 0x60)
                } else {
                  Color::rgb(0x45, 0x47, 0x5a)
                })
            }))
            .child(
              Row::new().style(
                Style::new()
                  .width(40.0)
                  .height(24.0)
                  .radius(6.0)
                  .background(Color::rgb(0x7a, 0xa4, 0xe4)),
              ),
            ),
        );
      let window = gpu.window(panel, 120.0, 36.0);
      let mut history = DamageHistory::new();
      let mut incremental = Buffer::new(&window, scale);
      let first = gpu.draw(&window, &mut history, &mut incremental);
      assert_eq!(first.len(), 1);

      // Flip only the first pill: GPU must repaint the dirty rect cleanly.
      lit.set(true);
      gpu.frame(&window);
      let report = gpu.draw(&window, &mut history, &mut incremental);
      assert!(
        !report.is_empty(),
        "changing the pill color should report damage at scale {scale}"
      );

      let fresh = gpu.full(&window, scale);
      let max_diff = incremental
        .pixels
        .iter()
        .zip(&fresh.pixels)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
      assert!(
        max_diff <= 2,
        "partial GPU repaint drifted from full draw at scale {scale}: max_diff={max_diff}"
      );
    }
  }

  #[test]
  fn gpu_draws_wall_picker_slanted_cards() {
    use crabshell_ui::WallPicker;

    let pics = vec![
      fixture("stripes.png"),
      fixture("bands.png"),
      fixture("swatches.png"),
    ];
    let build = |cx: &Cx| {
      let open = cx.signal(true);
      let shown = cx.signal(false);
      let pics = pics.clone();
      WallPicker::new(&Output::new("DP-1"), move || pics.clone())
        .open(move || open.get())
        .shown(shown)
        .window(cx)
    };

    let t0 = std::time::Instant::now();
    let mut cpu = Scene::new();
    let cpu_panel = build(&cpu.cx);
    let cpu_win = cpu.window(cpu_panel, 960.0, 540.0);
    // WallPicker's bloom starts once its stage has a layout, then finishes over open transition.
    crabshell_ui::advance_animations(t0 + std::time::Duration::from_millis(16));
    cpu.frame(&cpu_win);
    crabshell_ui::advance_animations(t0 + std::time::Duration::from_secs(2));
    cpu.frame(&cpu_win);
    let cpu_buf = cpu.full(&cpu_win, 1.0);

    let mut gpu = gpu_scene();
    let gpu_panel = build(&gpu.cx);
    let gpu_win = gpu.window(gpu_panel, 960.0, 540.0);
    crabshell_ui::advance_animations(t0 + std::time::Duration::from_secs(3));
    gpu.frame(&gpu_win);
    crabshell_ui::advance_animations(t0 + std::time::Duration::from_secs(5));
    gpu.frame(&gpu_win);
    let gpu_buf = gpu.full(&gpu_win, 1.0);

    // Focused center card and backdrop pixels must agree with CPU (and not be empty!).
    assert!(
      cpu_buf.pixel(10, 10)[3] > 200,
      "WallPicker backdrop should be visible"
    );
    assert!(
      close(cpu_buf.pixel(10, 10), gpu_buf.pixel(10, 10), 2),
      "WallPicker backdrop mismatch: cpu={:?} gpu={:?}",
      cpu_buf.pixel(10, 10),
      gpu_buf.pixel(10, 10)
    );
    assert!(
      close(cpu_buf.pixel(480, 270), gpu_buf.pixel(480, 270), 4),
      "WallPicker focused center card mismatch: cpu={:?} gpu={:?}",
      cpu_buf.pixel(480, 270),
      gpu_buf.pixel(480, 270)
    );
  }

  #[test]
  fn gpu_shader_effect_samples_cropped_compositor_capture_and_reacts_to_refresh() {
    use crabshell_ui::{
      CaptureFrame, CaptureSource, IconPixels, IconSource, Rect, ShaderEffect, deliver_capture,
      wanted_captures,
    };
    use std::rc::Rc;

    let mut gpu = gpu_scene();
    let capture = gpu.cx.capture(CaptureSource::Output(String::from("DP-1")));
    let crop = gpu.cx.signal(Some(Rect::new(16.0, 0.0, 16.0, 16.0)));
    let tex1_blue = IconSource::Pixels(IconPixels::new(1, 1, Rc::from([255, 0, 0, 255])));
    let tex0_red = IconSource::Pixels(IconPixels::new(1, 1, Rc::from([255, 255, 0, 0])));
    let wgsl = r#"
      fn shade(uv: vec2<f32>) -> vec4<f32> {
        let first = textureSample(tex0, samp, uv);
        let second = textureSample(tex1, samp, uv);
        return vec4<f32>(first.r, first.g, second.b, 1.0);
      }
    "#;
    let panel = gpu.panel().child(
      ShaderEffect::new(wgsl)
        .image(Some(tex0_red))
        .image2(Some(tex1_blue))
        .capture(move || capture.frame())
        .capture_crop(move || crop.get())
        .style(Style::new().width(24.0).height(24.0)),
    );
    let window = gpu.window(panel, 48.0, 24.0);
    assert_eq!(gpu.full(&window, 1.0).pixel(12, 12), [255, 0, 255, 255]);

    let deliver = |right: [u8; 4]| {
      let wanted = wanted_captures();
      assert_eq!(wanted.len(), 1);
      let mut pixels = Vec::new();
      for _ in 0..32 {
        pixels.extend([255, 0, 0, 255].repeat(32));
        pixels.extend(right.repeat(32));
      }
      assert!(deliver_capture(
        wanted[0].0,
        CaptureFrame::new(64, 32, Rc::from(pixels)).logical_size(32, 16),
      ));
    };
    deliver([0, 128, 0, 128]);
    gpu.frame(&window);
    for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
      let center = (12.0 * scale).round() as u32;
      assert_eq!(
        gpu.full(&window, scale).pixel(center, center),
        [0, 255, 255, 255],
        "logical crop must select green at scale {scale}",
      );
    }
    assert!(wanted_captures().is_empty());
    crop.set(Some(Rect::new(4.5, 0.0, 11.5, 11.5)));
    gpu.frame(&window);
    assert_eq!(
      gpu.full(&window, 1.0).pixel(23, 12),
      [255, 0, 255, 255],
      "the right edge of a crop must not sample the adjacent green column",
    );

    crop.set(Some(Rect::new(16.0, 0.0, 16.0, 16.0)));
    capture.refresh();
    gpu.frame(&window);
    assert_eq!(gpu.full(&window, 1.0).pixel(12, 12), [0, 255, 255, 255]);
    deliver([255, 255, 0, 255]);
    gpu.frame(&window);
    assert_eq!(gpu.full(&window, 1.0).pixel(12, 12), [255, 255, 255, 255]);

    crop.set(Some(Rect::new(100.0, 0.0, 16.0, 16.0)));
    gpu.frame(&window);
    assert_eq!(gpu.full(&window, 1.0).pixel(12, 12), [255, 0, 255, 255]);

    crop.set(None);
    capture.refresh();
    assert!(deliver_capture(
      wanted_captures()[0].0,
      CaptureFrame::new(64, 32, Rc::from([0, 0, 0, 255])).logical_size(32, 16),
    ));
    gpu.frame(&window);
    let logs = super::super::capture_logs(|| {
      assert_eq!(gpu.full(&window, 1.0).pixel(12, 12), [255, 0, 255, 255]);
    });
    assert!(logs.contains("invalid capture pixels"), "{logs}");
  }

  /// A photo is no icon: any format an `Image` shows, stretched to the box.
  #[test]
  fn gpu_shader_images_load_as_an_image_does() {
    use crabshell_ui::{IconSource, ShaderEffect};

    let mut gpu = gpu_scene();
    for name in ["stripes.jpg", "stripes.png"] {
      let build = |shader: bool| {
        let style = Style::new().width(96.0).height(48.0);
        let source = IconSource::File(super::super::fixture(name));
        let panel = PanelWindow::new(&Output::new("DP-1"));
        match shader {
          true => panel.child(
            ShaderEffect::new(
              "fn shade(uv: vec2<f32>) -> vec4<f32> { return textureSample(tex0, samp, uv); }",
            )
            .image(Some(source))
            .style(style),
          ),
          false => panel.child(
            crabshell_ui::Image::from_source(source)
              .width(96)
              .height(48)
              .fit(crabshell_ui::Fit::Fill),
          ),
        }
      };
      let (shader, image) = (
        gpu.window(build(true), 96.0, 48.0),
        gpu.window(build(false), 96.0, 48.0),
      );
      let (shader, image) = (gpu.full(&shader, 1.0), gpu.full(&image, 1.0));
      for (x, y) in [(3, 3), (48, 24), (90, 5), (20, 44)] {
        let (got, want) = (shader.pixel(x, y), image.pixel(x, y));
        assert!(want[3] > 0, "{name} is blank at {x},{y}");
        assert!(
          close(got, want, 3),
          "{name} at {x},{y}: {got:?}, not {want:?}"
        );
      }
    }
  }

  /// A `side` by `side` shader blending `image` and `image2` half and half.
  fn blend(
    image: impl crabshell_ui::IntoProp<Option<crabshell_ui::IconSource>>,
    image2: impl crabshell_ui::IntoProp<Option<crabshell_ui::IconSource>>,
    side: f32,
  ) -> crabshell_ui::ShaderEffect {
    crabshell_ui::ShaderEffect::new(
      "fn shade(uv: vec2<f32>) -> vec4<f32> {
         return mix(textureSample(tex0, samp, uv), textureSample(tex1, samp, uv), 0.5);
       }",
    )
    .image(image)
    .image2(image2)
    .style(Style::new().width(side).height(side))
  }

  fn photo(name: &str) -> Option<crabshell_ui::IconSource> {
    Some(crabshell_ui::IconSource::File(fixture(name)))
  }

  fn shader_id(window: &crabshell_ui::Window) -> u64 {
    match super::super::node_at(window.view().root(), &[0]).content() {
      crabshell_ui::Content::Shader(shader) => shader.id,
      _ => panic!("no shader"),
    }
  }

  #[test]
  fn gpu_shader_photos_decode_on_the_worker_and_repaint_it_once() {
    let build = |gpu: &mut Scene| {
      let shader = blend(photo("stripes.png"), photo("bands.png"), 300.0);
      let panel = gpu.panel().child(shader);
      gpu.window(panel, 300.0, 300.0)
    };
    let mut gpu = gpu_scene();
    gpu.renderer.decode_off_thread();
    // Both pictures wait, so the test sees the state before either is in.
    gpu.renderer.decoder().hold();
    let window = build(&mut gpu);
    let mut history = DamageHistory::new();
    let mut buffer = Buffer::new(&window, 1.0);
    gpu.draw(&window, &mut history, &mut buffer);
    assert!(gpu.renderer.decoding());
    assert!(gpu.renderer.waits_for_pictures() && gpu.renderer.blank_wait());
    assert_eq!(gpu.renderer.rasterized_icons(), 0, "nothing decoded here");

    gpu.renderer.decoder().release();
    let id = shader_id(&window);
    while gpu.renderer.decoding() {
      assert_eq!(super::super::wait(&mut gpu), [id]);
      assert!(window.repaint_image(id));
    }
    assert_eq!(gpu.renderer.decoded_off_thread(), 2, "image and image2");
    gpu.draw(&window, &mut history, &mut buffer);
    let mut at_once = gpu_scene();
    let other = build(&mut at_once);
    assert!(buffer.pixels == at_once.full(&other, 1.0).pixels);
    assert!(buffer.pixel(150, 150)[3] > 0);

    // Then it sleeps: nothing to draw, decode or wait for.
    gpu.frame(&window);
    assert!(!window.has_damage());
    assert!(!gpu.renderer.decoding());
    assert!(!gpu.renderer.waits_for_pictures());
    assert_eq!(
      gpu.renderer.next_image_frame(std::time::Instant::now()),
      None
    );
  }

  #[test]
  fn gpu_shader_photo_that_fails_is_decoded_and_logged_once() {
    let mut gpu = gpu_scene();
    gpu.renderer.decode_off_thread();
    let missing = || {
      Some(crabshell_ui::IconSource::File(
        "/nonexistent/photo.png".into(),
      ))
    };
    let panel = gpu.panel().child(blend(missing(), None, 300.0));
    let window = gpu.window(panel, 300.0, 300.0);
    let logs = super::super::capture_logs(|| {
      gpu.full(&window, 1.0);
      assert_eq!(super::super::wait(&mut gpu), [shader_id(&window)]);
      for _ in 0..3 {
        gpu.full(&window, 1.0);
        assert!(!gpu.renderer.decoding(), "not asked for again");
        assert!(!gpu.renderer.waits_for_pictures());
      }
    });
    assert_eq!(gpu.renderer.decoded_off_thread(), 1);
    assert_eq!(logs.matches("couldn't draw").count(), 1, "{logs}");
  }

  #[test]
  fn gpu_shader_keeps_each_textures_photo_while_its_next_one_decodes() {
    let mut gpu = gpu_scene();
    gpu.renderer.decode_off_thread();
    let (first, second) = (gpu.cx.signal("stripes.png"), gpu.cx.signal("bands.png"));
    let side = gpu.cx.signal(300.0);
    let shader = blend(
      move || photo(first.get()),
      move || photo(second.get()),
      300.0,
    )
    .style(move || Style::new().width(side.get()).height(300.0));
    let panel = gpu.panel().child(Row::new().child(shader));
    let window = gpu.window(panel, 400.0, 300.0);
    // One history, as a window keeps: it tells windows apart.
    let mut history = DamageHistory::new();
    let mut draw = |gpu: &mut Scene| {
      let mut buffer = Buffer::new(&window, 1.0);
      gpu.draw(&window, &mut history, &mut buffer);
      buffer
    };
    draw(&mut gpu);
    while gpu.renderer.decoding() {
      super::super::wait(&mut gpu);
    }
    let before = draw(&mut gpu);
    for (texture, old, new) in [
      (first, "stripes.png", "swatches.png"),
      (second, "bands.png", "disc.png"),
    ] {
      texture.set(new);
      gpu.frame(&window);
      let meanwhile = draw(&mut gpu);
      assert!(gpu.renderer.waits_for_pictures());
      assert!(!gpu.renderer.blank_wait(), "the old photo shows");
      assert!(meanwhile.pixels == before.pixels);
      super::super::wait(&mut gpu);
      let after = draw(&mut gpu);
      assert!(after.pixels != before.pixels, "the new one came in");
      texture.set(old);
      gpu.frame(&window);
      draw(&mut gpu);
      while gpu.renderer.decoding() {
        super::super::wait(&mut gpu);
      }
    }
    // Another size of the same photos shows stretched meanwhile.
    side.set(400.0);
    gpu.frame(&window);
    draw(&mut gpu);
    assert!(gpu.renderer.waits_for_pictures() && !gpu.renderer.blank_wait());
  }

  #[test]
  fn gpu_shaders_with_one_id_in_two_windows_dont_cancel_each_others_decode() {
    let mut gpu = gpu_scene();
    gpu.renderer.decode_off_thread();
    gpu.renderer.decoder().hold();
    let windows = [300.0, 400.0].map(|side| {
      let panel = gpu.panel().child(blend(photo("stripes.png"), None, side));
      gpu.window(panel, side, side)
    });
    assert_eq!(shader_id(&windows[0]), shader_id(&windows[1]));
    // Both animate, so each draws again while the other's photo waits.
    let mut histories = [DamageHistory::new(), DamageHistory::new()];
    for _ in 0..2 {
      for (window, history) in windows.iter().zip(&mut histories) {
        let mut buffer = Buffer::new(window, 1.0);
        gpu.draw(window, history, &mut buffer);
      }
    }
    gpu.renderer.decoder().release();
    while gpu.renderer.decoding() {
      super::super::wait(&mut gpu);
    }
    assert_eq!(gpu.renderer.decoded_off_thread(), 2);
    for window in &windows {
      gpu.full(window, 1.0);
      assert!(!gpu.renderer.waits_for_pictures(), "each has its photo");
    }
  }

  #[test]
  fn gpu_emoji_fade_with_the_texts_color() {
    let mut gpu = gpu_scene();
    let mut cpu = Scene::new();
    // A bitmap, and a glyph of color layers.
    let glyphs = [
      ("Noto Color Emoji", "\u{1F600}"),
      ("Noto Znamenny Musical Notation", "\u{1CF01}"),
    ];
    for ((family, glyph), alpha) in glyphs.into_iter().flat_map(|g| [(g, 255), (g, 128)]) {
      // Room for a combining mark, which hangs left.
      let build = || {
        let color = Color::rgba(0, 0, 255, alpha);
        let font = crabshell_ui::Font::new(family, 48.0);
        PanelWindow::new(&Output::new("DP-1")).child(
          Row::new()
            .padding(20, 40)
            .child(Text::new(glyph).style(Style::new().font(font).color(color))),
        )
      };
      let on_gpu = gpu.window(build(), 160.0, 100.0);
      let on_cpu = cpu.window(build(), 160.0, 100.0);
      // The two smooth edges differently, so all the ink is compared, by
      // channel, and how solid it gets.
      let ink = |buffer: Buffer| {
        let pixels = (0..100).flat_map(|y| (0..160).map(move |x| (x, y)));
        pixels.fold(([0_u32; 4], 0), |(sums, most), (x, y)| {
          let pixel = buffer.pixel(x, y);
          let sums = std::array::from_fn(|at| sums[at] + u32::from(pixel[at]));
          (sums, most.max(pixel[3]))
        })
      };
      let (got, solid) = ink(gpu.full(&on_gpu, 1.0));
      let (want, _) = ink(cpu.full(&on_cpu, 1.0));
      assert!(want[3] > 1_000, "{family}: no glyph drawn");
      assert!(solid.abs_diff(alpha) <= 2, "{family}: {solid} for {alpha}");
      for (got, want) in got.into_iter().zip(want) {
        assert!(
          got.abs_diff(want) <= want / 20 + 2_000,
          "{family} at {alpha}: {got}, not {want}"
        );
      }
    }
  }

  #[test]
  fn gpu_shader_capture_rescales_shared_pixels_when_the_source_changes_shape() {
    use crabshell_ui::{CaptureFrame, ShaderEffect};
    use std::rc::Rc;

    let mut gpu = gpu_scene();
    let rgba: Rc<[u8]> = Rc::from(
      [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
      ]
      .into_iter()
      .flat_map(|color| [color, color].into_iter().flatten())
      .collect::<Vec<_>>(),
    );
    let captured = |width, height| CaptureFrame::new(width, height, Rc::clone(&rgba));
    let frame = gpu.cx.signal(Some(captured(4, 2)));
    let panel = gpu.panel().child(
      ShaderEffect::new(
        "fn shade(uv: vec2<f32>) -> vec4<f32> { return textureSample(tex0, samp, uv); }",
      )
      .capture(move || frame.get())
      .style(Style::new().width(16.0).height(16.0)),
    );
    let window = gpu.window(panel, 16.0, 16.0);
    assert_eq!(gpu.full(&window, 1.0).pixel(14, 0), [0, 255, 0, 255]);
    frame.set(Some(captured(2, 4)));
    gpu.frame(&window);
    assert_eq!(gpu.full(&window, 1.0).pixel(14, 0), [255, 0, 0, 255]);
  }

  #[test]
  fn gpu_shader_effect_renders_custom_wgsl_textures_presets_and_handles_invalid_wgsl() {
    use crabshell_ui::{IconPixels, IconSource, ShaderEffect};

    let mut gpu = gpu_scene();

    // 1. Custom WGSL sampling uniforms, color, and tex0, with rounded corners and a child overlay.
    // IconPixels uses ARGB32 byte order: [255, 0, 255, 0] is opaque green.
    let tex_pixels = IconSource::Pixels(IconPixels::new(
      2,
      2,
      std::rc::Rc::from([
        255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0,
      ]),
    ));
    let custom_wgsl = r#"
      fn shade(uv: vec2<f32>) -> vec4<f32> {
        let sampled = textureSample(tex0, samp, uv);
        return vec4<f32>(u.color.r * uv.x, sampled.g * u.params.x, u.progress, 1.0);
      }
    "#;
    let progress = gpu.cx.signal(0.25_f32);
    let panel = PanelWindow::new(&Output::new("DP-1")).child(
      ShaderEffect::new(custom_wgsl)
        .color(Color::rgb(255, 0, 0))
        .params([0.5, 0.0, 0.0, 0.0])
        .progress(move || progress.get())
        .image(Some(tex_pixels))
        .style(Style::new().width(100.0).height(60.0).radius(12.0))
        .child(
          Row::new().style(
            Style::new()
              .width(20.0)
              .height(20.0)
              .background(Color::rgb(240, 240, 10)),
          ),
        ),
    );
    let win = gpu.window(panel, 100.0, 60.0);
    let buf1 = gpu.full(&win, 1.0);
    // Corner pixel clipped outside radius 12 stays transparent (check bottom-right,
    // away from the unclipped child at top-left).
    assert_eq!(
      buf1.pixel(99, 59)[3],
      0,
      "rounded corner should clip shader"
    );
    // Child renders on top of shader at (10, 10).
    assert!(
      close(buf1.pixel(10, 10), [240, 240, 10, 255], 2),
      "child should render above shader: {:?}",
      buf1.pixel(10, 10)
    );
    // Shader interior at x=80 (uv.x ~ 0.8), g=0.5 (~128), b=0.25 (~64).
    let px = buf1.pixel(80, 30);
    assert!(
      px[0] > 180 && (115..=140).contains(&px[1]) && (55..=75).contains(&px[2]) && px[3] == 255,
      "unexpected custom shader pixel: {px:?}"
    );
    // Updating reactive progress updates the rendered GPU pixels on next frame.
    progress.set(0.85);
    gpu.frame(&win);
    let buf2 = gpu.full(&win, 1.0);
    let px2 = buf2.pixel(80, 30);
    assert!(
      px2[2] > 200 && px2[2] > px[2] + 100,
      "reactive progress update did not change shader output: before={px:?} after={px2:?}"
    );

    // 2. All five built-in presets compile and produce non-empty output without warnings.
    let presets = PanelWindow::new(&Output::new("DP-1"))
      .style(Style::new().background(Color::rgb(12, 14, 20)))
      .child(
        Row::new()
          .child(ShaderEffect::liquid_glass().style(Style::new().width(40.0).height(40.0)))
          .child(
            ShaderEffect::ink_ripple()
              .progress(0.4)
              .style(Style::new().width(40.0).height(40.0)),
          )
          .child(
            ShaderEffect::metallic_sheen()
              .progress(0.5)
              .style(Style::new().width(40.0).height(40.0)),
          )
          .child(
            ShaderEffect::phosphor_glow()
              .time(1.0)
              .style(Style::new().width(40.0).height(40.0)),
          )
          .child(
            ShaderEffect::audio_ribbon()
              .time(0.5)
              .style(Style::new().width(40.0).height(40.0)),
          ),
      );
    let preset_win = gpu.window(presets, 200.0, 40.0);
    let mut preset_buf = None;
    let preset_logs = super::super::capture_logs(|| {
      preset_buf = Some(gpu.full(&preset_win, 1.0));
    });
    assert!(
      !preset_logs.contains("failed validation"),
      "built-in presets must validate cleanly: {preset_logs}"
    );
    let preset_buf = preset_buf.unwrap();
    for slot in 0..5u32 {
      let x = slot * 40 + 20;
      let sample = preset_buf.pixel(x, 20);
      assert_ne!(
        sample,
        [12, 14, 20, 255],
        "preset {slot} drew nothing over background"
      );
    }

    // 3. Invalid WGSL is caught in validation error scope, logged once, and never crashes.
    let bad_panel = PanelWindow::new(&Output::new("DP-1")).child(
      ShaderEffect::new("fn shade(uv: vec2<f32>) -> vec4<f32> { this is invalid wgsl }").style(
        Style::new()
          .width(40.0)
          .height(40.0)
          .background(Color::rgb(30, 60, 90)),
      ),
    );
    let bad_win = gpu.window(bad_panel, 40.0, 40.0);
    let mut bad_buf = None;
    let bad_logs = super::super::capture_logs(|| {
      bad_buf = Some(gpu.full(&bad_win, 1.0));
      let _ = gpu.full(&bad_win, 1.0);
    });
    assert_eq!(
      bad_logs
        .matches("ShaderEffect WGSL failed validation")
        .count(),
      1,
      "invalid WGSL should log once per shader hash: {bad_logs}"
    );
    assert!(
      close(bad_buf.unwrap().pixel(20, 20), [30, 60, 90, 255], 2),
      "fallback style background should still draw when WGSL fails"
    );
  }

  #[test]
  fn gpu_perspective_3d_matches_cpu_foreshortening() {
    let mut cpu = Scene::new();
    let mut gpu = gpu_scene();

    let build = |scene: &mut Scene| {
      let panel = PanelWindow::new(&Output::new("DP-1"))
        .style(Style::new().background(Color::rgb(20, 20, 30)))
        .child(
          Row::new().padding(30, 50).align(Align::Start).child(
            Row::new().style(
              Style::new()
                .width(120.0)
                .height(60.0)
                .background(Color::rgb(220, 90, 60))
                .perspective(300.0)
                .rotate_y(40.0),
            ),
          ),
        );
      scene.window(panel, 240.0, 140.0)
    };

    let cpu_win = build(&mut cpu);
    let gpu_win = build(&mut gpu);
    let cpu_buf = cpu.full(&cpu_win, 1.0);
    let gpu_buf = gpu.full(&gpu_win, 1.0);

    let column_height = |buf: &super::super::Buffer, x: u32| -> u32 {
      (0..buf.height)
        .filter(|&y| buf.pixel(x, y)[0] > 150)
        .count() as u32
    };
    let gpu_left = column_height(&gpu_buf, 70);
    let gpu_right = column_height(&gpu_buf, 145);
    assert!(
      gpu_left > gpu_right + 8,
      "GPU 3D card should foreshorten: left={gpu_left} right={gpu_right}"
    );
    // Interior center and background pixels match CPU within 2/255.
    assert!(
      close(cpu_buf.pixel(110, 60), gpu_buf.pixel(110, 60), 2),
      "center mismatch: cpu={:?} gpu={:?}",
      cpu_buf.pixel(110, 60),
      gpu_buf.pixel(110, 60)
    );
    assert!(
      close(cpu_buf.pixel(10, 10), gpu_buf.pixel(10, 10), 2),
      "background mismatch: cpu={:?} gpu={:?}",
      cpu_buf.pixel(10, 10),
      gpu_buf.pixel(10, 10)
    );
    // Count pixels differing by > 4/255 across the whole 240x140 image:
    // only thin subpixel boundary edges may differ slightly.
    let mut big_diffs = 0;
    for y in 0..cpu_buf.height {
      for x in 0..cpu_buf.width {
        if !close(cpu_buf.pixel(x, y), gpu_buf.pixel(x, y), 6) {
          big_diffs += 1;
        }
      }
    }
    assert!(
      big_diffs < 250,
      "too many CPU vs GPU 3D pixel differences: {big_diffs}"
    );
  }

  #[test]
  fn a_picture_shares_its_pixels_with_the_gpu_under_an_id_of_its_own() {
    use crate::picture::Ready;

    let picture = || Ready::from(tiny_skia::Pixmap::new(4, 4).expect("a pixmap"));
    let (one, other) = (picture(), picture());
    let image = one.image();
    assert_eq!(image.data.data().as_ptr(), one.data().as_ptr(), "no copy");
    assert_eq!(image.data.id(), one.clone().id());
    assert_ne!(one.id(), other.id(), "alike, but two pictures");
  }

  #[test]
  fn an_idle_gpu_renderer_frees_its_targets_and_draws_the_same_after() {
    use crabshell_ui::ShaderEffect;

    let mut gpu = gpu_scene();
    let panel = PanelWindow::new(&Output::new("DP-1")).child(
      ShaderEffect::new("fn shade(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(uv, 0.5, 1.0); }")
        .style(Style::new().width(32.0).height(32.0)),
    );
    let window = gpu.window(panel, 32.0, 32.0);
    let first = gpu.full(&window, 1.0);
    assert!(gpu.renderer.gpu_holds_targets());

    gpu.renderer.trim_idle_images();
    assert!(!gpu.renderer.gpu_holds_targets());
    assert_eq!(gpu.full(&window, 1.0).pixels, first.pixels);
  }

  /// Vello can't blur a box whose corners differ, so the CPU does, once.
  #[test]
  fn gpu_shadows_of_uneven_corners_are_drawn_once_and_only_while_shown() {
    let card = |inset: bool, left: f32, height: f32| {
      let shadow = Shadow::new(0.0, 4.0, 12.0, Color::rgb(0, 0, 0));
      let style = Style::new()
        .left(left)
        .top(30.0)
        .width(60.0)
        .height(height)
        .radii(4.0, 20.0, 0.0, 12.0)
        .shadow(if inset { shadow.inset() } else { shadow });
      PanelWindow::new(&Output::new("DP-1"))
        .style(Style::new().background(Color::rgb(0xff, 0xff, 0xff)))
        .child(
          Stack::new()
            .style(Style::new().width(120.0).height(100.0))
            .child(Row::new().style(style)),
        )
    };
    let mut gpu = gpu_scene();
    let mut cpu = Scene::new();
    for inset in [false, true] {
      gpu.renderer.trim_idle_images();
      for left in [30.0, 37.0, 30.0] {
        let window = gpu.window(card(inset, left, 40.0), 120.0, 100.0);
        let got = gpu.full(&window, 1.0);
        assert_eq!(gpu.renderer.gpu_blurred_boxes(), 1, "{inset} {left}");
        let window = cpu.window(card(inset, left, 40.0), 120.0, 100.0);
        let want = cpu.full(&window, 1.0);
        for at in [(60, 72), (60, 50), (28, 50), (40, 36), (88, 33), (60, 32)] {
          let (got, want) = (got.pixel(at.0, at.1), want.pixel(at.0, at.1));
          assert!(
            close(got, want, 4),
            "{inset} {left} {at:?}: {got:?}, not {want:?}"
          );
        }
      }
    }

    // One that grows is another picture each time.
    for step in 0..20 {
      let window = gpu.window(card(false, 30.0, 20.0 + step as f32), 120.0, 100.0);
      gpu.full(&window, 1.0);
    }
    assert!(gpu.renderer.gpu_blurred_boxes() <= 5);
    gpu.renderer.trim_idle_images();
    assert_eq!(gpu.renderer.gpu_blurred_boxes(), 0);
  }

  #[test]
  fn a_gpu_draw_drops_the_layers_cpu_draws_kept() {
    let mut scene = Scene::new();
    let opacity = scene.cx.signal(0.9_f32);
    let panel = PanelWindow::new(&Output::new("DP-1")).child(Row::new().style(move || {
      Style::new()
        .width(32.0)
        .height(32.0)
        .background(Color::rgb(200, 0, 0))
        .opacity(opacity.get())
    }));
    let window = scene.window(panel, 32.0, 32.0);
    let mut history = DamageHistory::new();
    let mut buffer = Buffer::new(&window, 1.0);
    scene.draw(&window, &mut history, &mut buffer);
    for step in [0.8, 0.7] {
      opacity.set(step);
      scene.frame(&window);
      scene.draw(&window, &mut history, &mut buffer);
    }
    assert!(scene.renderer.kept_bytes() > 0, "the CPU keeps the layer");

    scene.renderer.set_backend_now(RenderBackend::Gpu);
    opacity.set(0.6);
    scene.frame(&window);
    scene.draw(&window, &mut history, &mut buffer);
    assert_eq!(scene.renderer.kept_bytes(), 0);
  }

  #[test]
  fn gpu_preserves_cached_images_across_solid_only_frames() {
    use crabshell_ui::{CaptureFrame, CaptureSource, Icon, IconPixels, IconSource, ScreencopyView};

    let mut gpu = gpu_scene();

    // Window 1: draws an Image, an Icon (ARGB32 red), and a ScreencopyView
    // (RGBA blue) so every GPU image-atlas consumer is verified together.
    let red_icon = IconSource::Pixels(IconPixels::new(
      16,
      16,
      std::rc::Rc::from([255, 255, 0, 0].repeat(16 * 16)),
    ));
    let img_panel = PanelWindow::new(&Output::new("DP-1"))
      .style(Style::new().background(Color::rgb(0x10, 0x10, 0x14)))
      .child(
        Row::new()
          .gap(4)
          .child(
            Image::new(fixture("stripes.png"))
              .width(32)
              .height(32)
              .fit(Fit::Cover),
          )
          .child(Icon::new(red_icon).size(16))
          .child(
            ScreencopyView::new(CaptureSource::Output(String::from("DP-1")))
              .style(Style::new().width(24.0).height(24.0)),
          ),
      );
    let img_win = gpu.window(img_panel, 96.0, 48.0);
    let cap_id = img_win.captures()[0].id;
    img_win.show_capture(
      cap_id,
      CaptureFrame::new(8, 8, std::rc::Rc::from([0, 40, 240, 255].repeat(64))),
    );
    gpu.frame(&img_win);

    let first = gpu.full(&img_win, 1.0);
    let view = img_win.view();
    let center = |path: &[usize]| {
      let r = crate::tests::node_at(view.root(), path).rect();
      ((r.x + r.width / 2.0) as u32, (r.y + r.height / 2.0) as u32)
    };
    let (ix, iy) = center(&[0, 0]);
    let (kx, ky) = center(&[0, 1]);
    let (cx, cy) = center(&[0, 2]);
    let bg = first.pixel(90, 44);
    let first_img = first.pixel(ix, iy);
    let first_icon = first.pixel(kx, ky);
    let first_cap = first.pixel(cx, cy);
    assert_ne!(first_img, bg, "first draw must render the image");
    assert!(
      first_icon[0] > 240 && first_icon[1] < 10,
      "first draw must render the red icon: {first_icon:?}"
    );
    assert!(
      first_cap[2] > 220 && first_cap[0] < 10,
      "first draw must render the blue capture: {first_cap:?}"
    );

    // Window 2: solid paths only (no images, no gradients, no text) - hits
    // Vello's `resolve_solid_paths_only` path, which must NOT wipe Vello's
    // persistent image atlas while `ImageCache` keeps entries resident.
    let solid_panel = PanelWindow::new(&Output::new("DP-1"))
      .style(Style::new().background(Color::rgb(0x20, 0x24, 0x2c)))
      .child(
        Row::new().style(
          Style::new()
            .width(20.0)
            .height(20.0)
            .background(Color::rgb(0x40, 0x60, 0x90)),
        ),
      );
    let solid_win = gpu.window(solid_panel, 48.0, 48.0);
    let _ = gpu.full(&solid_win, 1.0);

    // Window 1 redrawn with the exact same cached ImageData must still render
    // all three (Image, Icon, and ScreencopyView).
    let second = gpu.full(&img_win, 1.0);
    assert_eq!(
      second.pixel(ix, iy),
      first_img,
      "cached image vanished after an interleaved solid-only GPU frame"
    );
    assert_eq!(
      second.pixel(kx, ky),
      first_icon,
      "cached icon vanished after an interleaved solid-only GPU frame"
    );
    assert_eq!(
      second.pixel(cx, cy),
      first_cap,
      "cached capture vanished after an interleaved solid-only GPU frame"
    );

    // Also verify an animated 3D solid-only subtree (changing tilt across frames
    // exercises grow-only projective targets AND solid-only `sub_scene` atlas safety).
    let angle = gpu.cx.signal(18.0_f32);
    let proj_panel = PanelWindow::new(&Output::new("DP-1"))
      .style(Style::new().background(Color::rgb(0x10, 0x10, 0x14)))
      .child(Row::new().style(move || {
        Style::new()
          .width(32.0)
          .height(32.0)
          .background(Color::rgb(0x90, 0x40, 0x60))
          .perspective(400.0)
          .rotate_x(angle.get())
      }));
    let proj_win = gpu.window(proj_panel, 64.0, 64.0);
    let _ = gpu.full(&proj_win, 1.0);
    angle.set(6.0);
    gpu.frame(&proj_win);
    let _ = gpu.full(&proj_win, 1.0);

    let third = gpu.full(&img_win, 1.0);
    assert_eq!(
      third.pixel(ix, iy),
      first_img,
      "cached image vanished after a 3D solid-only GPU frame"
    );
    assert_eq!(
      third.pixel(kx, ky),
      first_icon,
      "cached icon vanished after a 3D solid-only GPU frame"
    );
    assert_eq!(
      third.pixel(cx, cy),
      first_cap,
      "cached capture vanished after a 3D solid-only GPU frame"
    );
  }

  /// A content shadow is cast by the glyphs and the icon, not their
  /// boxes: the GPU draws `content_shadows` as the CPU's goldens show it,
  /// up to the edges where Vello's antialiasing differs.
  #[test]
  fn gpu_content_shadows_follow_glyphs_like_the_cpu_goldens() {
    super::super::golden::check_fonts();
    for (scale, suffix) in [(1.0, "1x"), (1.5, "1.5x"), (2.0, "2x")] {
      let mut gpu = gpu_scene();
      let panel = super::super::golden::content_shadows_panel(&gpu);
      let window = gpu.window(panel, 220.0, 48.0);
      let drawn = gpu.full(&window, scale);
      let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/golden/content_shadows@{suffix}.png"));
      let (golden, width, height) = super::super::read_png(&path).expect("the CPU's golden");
      assert_eq!((width, height), (drawn.width, drawn.height));
      let golden = super::super::premultiplied(&golden);
      let far = drawn
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(golden.as_chunks::<4>().0)
        .filter(|(a, b)| !close(**a, **b, 48))
        .count();
      let share = far as f64 / f64::from(width * height);
      assert!(
        share < 0.01,
        "{:.1}% of pixels at {suffix} are far from the CPU's content shadows",
        share * 100.0
      );
    }
  }

  /// The GPU blurs a canvas's shadows as the CPU's goldens show them, up
  /// to the edges where Vello's antialiasing differs.
  #[test]
  fn gpu_canvas_shadows_match_the_cpu_goldens() {
    for suffix in ["1x", "1.25x", "1.5x", "1.75x", "2x"] {
      let scale: f32 = suffix.trim_end_matches('x').parse().expect("a scale");
      let mut gpu = gpu_scene();
      let panel = super::super::canvas::shadows_panel(&gpu);
      let window = gpu.window(panel, 300.0, 84.0);
      let drawn = gpu.full(&window, scale);
      let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/golden/canvas_shadows@{suffix}.png"));
      let (golden, width, height) = super::super::read_png(&path).expect("the CPU's golden");
      assert_eq!((width, height), (drawn.width, drawn.height));
      let golden = super::super::premultiplied(&golden);
      let far = drawn
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(golden.as_chunks::<4>().0)
        .filter(|(a, b)| !close(**a, **b, 12))
        .count();
      let share = far as f64 / f64::from(width * height);
      assert!(
        share < 0.01,
        "{:.1}% of pixels at {suffix} are far from the CPU's canvas shadows",
        share * 100.0
      );
    }
  }

  /// Pixel art is placed from the same pixmaps on the GPU, so it keeps
  /// the CPU goldens' hard edges at every scale.
  #[test]
  fn gpu_pixel_art_matches_the_cpu_goldens() {
    for (scale, suffix) in [
      (1.0, "1x"),
      (1.25, "1.25x"),
      (1.5, "1.5x"),
      (1.75, "1.75x"),
      (2.0, "2x"),
    ] {
      let mut gpu = gpu_scene();
      let panel = super::super::golden::pixel_art_panel(&gpu);
      let window = gpu.window(panel, 140.0, 40.0);
      let drawn = gpu.full(&window, scale);
      let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/golden/pixel_art@{suffix}.png"));
      let (golden, width, height) = super::super::read_png(&path).expect("the CPU's golden");
      assert_eq!((width, height), (drawn.width, drawn.height));
      let golden = super::super::premultiplied(&golden);
      let far = drawn
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(golden.as_chunks::<4>().0)
        .filter(|(a, b)| !close(**a, **b, 2))
        .count();
      assert_eq!(far, 0, "pixels at {suffix} differ from the CPU's pixel art");
    }
  }

  /// Trimmed text is laid out before drawing, so the GPU puts its boxes
  /// where the CPU goldens do. Glyphs cover more of this panel than of
  /// `content_shadows`, so Vello's antialiased glyph edges are 1 to 2%.
  #[test]
  fn gpu_text_trim_matches_the_cpu_goldens() {
    super::super::golden::check_fonts();
    for (scale, suffix) in [(1.0, "1x"), (1.5, "1.5x"), (2.0, "2x")] {
      let mut gpu = gpu_scene();
      let panel = super::super::golden::text_trim_panel(&gpu);
      let window = gpu.window(panel, 120.0, 40.0);
      let drawn = gpu.full(&window, scale);
      let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/golden/text_trim@{suffix}.png"));
      let (golden, width, height) = super::super::read_png(&path).expect("the CPU's golden");
      assert_eq!((width, height), (drawn.width, drawn.height));
      let golden = super::super::premultiplied(&golden);
      let far = drawn
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(golden.as_chunks::<4>().0)
        .filter(|(a, b)| !close(**a, **b, 48))
        .count();
      let share = far as f64 / f64::from(width * height);
      assert!(
        share < 0.03,
        "{:.1}% of pixels at {suffix} differ",
        share * 100.0
      );
    }
  }

  /// A cut out content shadow leaves the translucent content that casts
  /// it clear, and still shows past it, as on the CPU.
  #[test]
  fn gpu_cut_out_content_shadow_leaves_its_content_clear() {
    let build = || {
      PanelWindow::new(&Output::new("DP-1"))
        .style(Style::new().background(Color::rgb(20, 20, 30)))
        .child(
          Row::new().padding(10, 10).align(Align::Start).child(
            Row::new().style(
              Style::new()
                .width(40.0)
                .height(20.0)
                .background(Color::rgba(255, 255, 255, 60))
                .shadow(
                  Shadow::new(6.0, 6.0, 0.0, Color::rgb(255, 0, 0))
                    .follow_content()
                    .cut_out(),
                ),
            ),
          ),
        )
    };
    let mut cpu = Scene::new();
    let cpu_win = cpu.window(build(), 80.0, 50.0);
    let mut gpu = gpu_scene();
    let gpu_win = gpu.window(build(), 80.0, 50.0);
    for scale in [1.0, 1.5, 2.0] {
      let cpu_buf = cpu.full(&cpu_win, scale);
      let gpu_buf = gpu.full(&gpu_win, scale);
      // Inside the box over its shadow, then the shadow past the box.
      for (x, y) in [(40.0, 25.0), (52.0, 33.0)] {
        let (x, y) = ((x * scale) as u32, (y * scale) as u32);
        let (want, got) = (cpu_buf.pixel(x, y), gpu_buf.pixel(x, y));
        assert!(
          close(want, got, 3),
          "at ({x}, {y}) and {scale}x: cpu={want:?} gpu={got:?}"
        );
      }
    }
  }

  /// A window's draw reserves GPU memory in small blocks: wgpu's default
  /// hints reserve 64 MiB blocks of host memory and 128 MiB of device
  /// memory, which NVIDIA's driver partly maps into the shell's.
  #[test]
  fn a_gpu_draw_reserves_memory_in_small_blocks() {
    let mut scene = gpu_scene();
    let panel = scene.panel().child(
      Stack::new()
        .child(Image::new(fixture("stripes.jpg")).style(Style::new().width(1920.0).height(1080.0)))
        .child(Text::new("12:34")),
    );
    let window = scene.window(panel, 1920.0, 1080.0);
    scene.full(&window, 1.0);
    let Some(largest) = scene.renderer.gpu_largest_block() else {
      return;
    };
    assert!(largest < 128 << 20, "a {} MiB block", largest >> 20);
  }

  /// A debug build of a config doesn't turn on wgpu's validation layers,
  /// which cost memory and time; `WGPU_VALIDATION=1` still does.
  #[test]
  fn the_gpu_instance_validates_only_when_asked() {
    let flags = crate::gpu::instance_flags();
    assert!(
      !flags.intersects(wgpu::InstanceFlags::VALIDATION | wgpu::InstanceFlags::DEBUG)
        || std::env::var_os("WGPU_VALIDATION").is_some()
        || std::env::var_os("WGPU_DEBUG").is_some(),
      "{flags:?}"
    );
  }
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
