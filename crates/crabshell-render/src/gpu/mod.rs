//! Optional GPU rendering backend built on `vello` and `wgpu`.
//!
//! Renders the dirty area of each window on the GPU into an `Rgba8Unorm`
//! target texture, premultiplies and packs it into Wayland's `Argb8888` or
//! `Abgr8888` byte order in a WGSL compute pass, and copies only the dirty
//! rectangle into the caller's shared-memory canvas. Every call is safe Rust
//! (`#![forbid(unsafe_code)]`) and runs only during `Renderer::draw`, so an
//! idle shell stays asleep.

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use cosmic_text::fontdb;
use cosmic_text::{FontSystem, SwashCache};
use crabshell_ui::{Rect, TextSystem, WindowView};
use tiny_skia::Pixmap;
use vello::peniko::{Blob, Color, FontData, ImageAlphaType, ImageData, ImageFormat};
use vello::{AaConfig, AaSupport, RenderParams, RendererOptions, Scene};

use crate::damage::{BufferAge, DamageHistory, PixelRect};
use crate::draw::{CanvasError, PixelFormat};
use crate::icons::Icons;

mod opening;
mod scene;
pub(crate) mod shader;

pub(crate) use opening::{Opening, join_threads};

/// How many GPU draws an uploaded image blob stays cached before eviction.
pub(super) const IMAGE_RECENT: u64 = 64;

/// Workaround for Vello 0.12's `resolve_solid_paths_only` early return:
/// a scene with no patches (no text, gradients, or images) returns an empty
/// `0x0` `Images::default()`, causing `vello` to free and replace its
/// persistent GPU image atlas with a `1x1` texture while its `ImageCache`
/// keeps previously uploaded entries marked non-dirty. Adding a 0-alpha
/// gradient patch keeps the atlas alive with zero visual output. Remove
/// when upgrading to a Vello release that includes linebender/vello#2090.
pub(super) fn preserve_image_atlas(scene: &mut Scene) {
  if scene.encoding().resources.patches.is_empty() {
    let clear = vello::peniko::Gradient::new_linear((0.0, 0.0), (1.0, 0.0))
      .with_stops([Color::TRANSPARENT, Color::TRANSPARENT]);
    scene.fill(
      vello::peniko::Fill::NonZero,
      vello::kurbo::Affine::IDENTITY,
      &clear,
      None,
      &vello::kurbo::Rect::new(0.0, 0.0, 1.0, 1.0),
    );
  }
}

/// The most font blobs kept cached for Vello glyph runs before clearing.
const FONT_CACHE_LIMIT: usize = 256;

/// The most glyph images kept in `SwashCache` for fallback glyphs.
const GLYPH_CACHE_LIMIT: usize = 2048;

/// Converts Vello's unpremultiplied `rgba8unorm` output into tightly packed
/// premultiplied `Argb8888` (`bgra == 1`) or `Abgr8888` (`bgra == 0`) words.
const PACK_WGSL: &str = r#"
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> dst_buf: array<u32>;
@group(0) @binding(2) var<uniform> params: vec4<u32>; // x=width, y=height, z=bgra, w=0

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= params.x || id.y >= params.y) {
    return;
  }
  let c = textureLoad(src_tex, vec2<i32>(id.xy), 0);
  let a = clamp(c.a, 0.0, 1.0);
  let au = u32(round(a * 255.0));
  let r = min(u32(round(clamp(c.r * a, 0.0, 1.0) * 255.0)), au);
  let g = min(u32(round(clamp(c.g * a, 0.0, 1.0) * 255.0)), au);
  let b = min(u32(round(clamp(c.b * a, 0.0, 1.0) * 255.0)), au);
  var packed: u32;
  if (params.z != 0u) {
    packed = b | (g << 8u) | (r << 16u) | (au << 24u);
  } else {
    packed = r | (g << 8u) | (b << 16u) | (au << 24u);
  }
  dst_buf[id.y * params.x + id.x] = packed;
}
"#;

/// Reusable GPU target texture and readback buffers for a `(width, height)`
/// render area. Kept across frames and resized only when a draw grows past
/// the current dimensions.
struct Target {
  width: u32,
  height: u32,
  _texture: wgpu::Texture,
  view: wgpu::TextureView,
  packed: wgpu::Buffer,
  readback: wgpu::Buffer,
  uniform: wgpu::Buffer,
  bind_group: wgpu::BindGroup,
}

/// Stable GPU image blob keyed by a pixmap's pointer, size, and a quick
/// content sample so Vello's image atlas hits warm across animated frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct BlobKey {
  pub(super) ptr: usize,
  pub(super) width: u32,
  pub(super) height: u32,
  pub(super) sample: u64,
}

struct CachedBlob {
  image: ImageData,
  used: u64,
}

/// Caches `peniko::ImageData` and `FontData` handles across GPU frames.
pub(super) struct GpuCache {
  images: HashMap<BlobKey, CachedBlob>,
  fonts: HashMap<fontdb::ID, FontData>,
  frame: u64,
}

impl GpuCache {
  fn new() -> GpuCache {
    GpuCache {
      images: HashMap::new(),
      fonts: HashMap::new(),
      frame: 0,
    }
  }

  /// Wraps a premultiplied `Pixmap` into a stable `ImageData` whose `Blob`
  /// id stays identical while the pixmap stays cached.
  pub(super) fn image(&mut self, pixmap: &Pixmap) -> ImageData {
    let data = pixmap.data();
    let key = BlobKey {
      ptr: data.as_ptr() as usize,
      width: pixmap.width(),
      height: pixmap.height(),
      sample: sample_hash(data),
    };
    let frame = self.frame;
    if let Some(entry) = self.images.get_mut(&key) {
      entry.used = frame;
      return entry.image.clone();
    }
    let image = ImageData {
      data: Blob::new(Arc::new(data.to_vec())),
      format: ImageFormat::Rgba8,
      alpha_type: ImageAlphaType::AlphaPremultiplied,
      width: pixmap.width(),
      height: pixmap.height(),
    };
    self.images.insert(
      key,
      CachedBlob {
        image: image.clone(),
        used: frame,
      },
    );
    image
  }

  /// A one-shot premultiplied `ImageData` that isn't kept across frames
  /// (used for ephemeral shadows or pixelate frames).
  pub(super) fn transient_image(&self, pixmap: &Pixmap) -> ImageData {
    ImageData {
      data: Blob::new(Arc::new(pixmap.data().to_vec())),
      format: ImageFormat::Rgba8,
      alpha_type: ImageAlphaType::AlphaPremultiplied,
      width: pixmap.width(),
      height: pixmap.height(),
    }
  }

  /// Looks up or caches the `FontData` for `id` from `fonts`'s database.
  pub(super) fn font(&mut self, fonts: &FontSystem, id: fontdb::ID) -> Option<FontData> {
    if let Some(cached) = self.fonts.get(&id) {
      return Some(cached.clone());
    }
    let face = fonts.db().face(id)?;
    let bytes: Arc<dyn AsRef<[u8]> + Send + Sync> = match &face.source {
      fontdb::Source::Binary(data) => Arc::clone(data),
      fontdb::Source::SharedFile(_, data) => Arc::clone(data),
      fontdb::Source::File(path) => {
        let raw = std::fs::read(path).ok()?;
        Arc::new(raw)
      }
    };
    let data = FontData::new(Blob::new(bytes), face.index);
    if self.fonts.len() >= FONT_CACHE_LIMIT {
      self.fonts.clear();
    }
    self.fonts.insert(id, data.clone());
    Some(data)
  }

  fn finish_frame(&mut self) {
    let keep_since = self.frame.saturating_sub(IMAGE_RECENT);
    self.images.retain(|_, entry| entry.used >= keep_since);
    self.frame = self.frame.wrapping_add(1);
  }

  fn trim_idle_images(&mut self) {
    self
      .images
      .retain(|_, entry| entry.image.data.data().len() < crate::icons::IDLE_IMAGE_BYTES);
  }
}

/// wgpu's instance flags: its release defaults whatever the build, since
/// wgpu turns on validation layers wherever debug assertions are, plus
/// what `WGPU_VALIDATION` and `WGPU_DEBUG` ask for.
pub(crate) fn instance_flags() -> wgpu::InstanceFlags {
  wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL.with_env()
}

/// Makes the Vulkan instance a device is opened from, one at a time.
pub(crate) fn new_instance() -> wgpu::Instance {
  static ONE: Mutex<()> = Mutex::new(());
  // NVIDIA's driver crashes when two threads set it up at once.
  let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
  wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::VULKAN,
    flags: instance_flags(),
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  })
}

/// The GPU renderer state owned by [`crate::Renderer`] when active.
pub(crate) struct GpuRenderer {
  device: wgpu::Device,
  queue: wgpu::Queue,
  vello: vello::Renderer,
  pack_pipeline: wgpu::ComputePipeline,
  pack_layout: wgpu::BindGroupLayout,
  target: Option<Target>,
  scene: Scene,
  cache: GpuCache,
  shaders: shader::ShaderEngine,
}

impl GpuRenderer {
  /// Initializes `wgpu` + `vello` on an available GPU adapter.
  pub(crate) fn try_new() -> Result<GpuRenderer, String> {
    let started = std::time::Instant::now();
    let instance = new_instance();
    let adapter = request_adapter(&instance, wgpu::PowerPreference::LowPower)
      .or_else(|_| request_adapter(&instance, wgpu::PowerPreference::HighPerformance))?;
    let info = adapter.get_info();
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
      label: Some("crabshell-gpu"),
      required_features: wgpu::Features::empty(),
      required_limits: wgpu::Limits::default(),
      // The default, `Performance`, reserves memory in 128 MiB blocks.
      memory_hints: wgpu::MemoryHints::MemoryUsage,
      ..Default::default()
    }))
    .map_err(|error| format!("couldn't open GPU device: {error}"))?;
    let vello = vello::Renderer::new(
      &device,
      RendererOptions {
        use_cpu: false,
        antialiasing_support: AaSupport::area_only(),
        num_init_threads: None,
        pipeline_cache: None,
      },
    )
    .map_err(|error| format!("couldn't initialize vello renderer: {error}"))?;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
      label: Some("crabshell-pack"),
      source: wgpu::ShaderSource::Wgsl(PACK_WGSL.into()),
    });
    let pack_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
      label: Some("crabshell-pack"),
      layout: None,
      module: &shader,
      entry_point: Some("main"),
      compilation_options: Default::default(),
      cache: None,
    });
    let pack_layout = pack_pipeline.get_bind_group_layout(0);
    tracing::info!(
      adapter = %info.name,
      backend = ?info.backend,
      device_type = ?info.device_type,
      ms = started.elapsed().as_secs_f64() * 1000.0,
      "opened the GPU renderer"
    );
    Ok(GpuRenderer {
      device,
      queue,
      vello,
      pack_pipeline,
      pack_layout,
      target: None,
      scene: Scene::new(),
      cache: GpuCache::new(),
      shaders: shader::ShaderEngine::default(),
    })
  }

  /// The largest block of GPU memory wgpu has reserved, for tests.
  #[cfg(test)]
  pub(crate) fn largest_block(&self) -> Option<u64> {
    let report = self.device.generate_allocator_report()?;
    report.blocks.iter().map(|block| block.size).max()
  }

  pub(crate) fn forget_captures(&mut self, gone: &[u64]) {
    self.shaders.forget_captures(gone);
  }

  pub(crate) fn trim_idle_images(&mut self) {
    self.cache.trim_idle_images();
  }

  /// Draws `view`'s dirty area into `pixels` and returns the areas to report
  /// with `wl_surface.damage_buffer`.
  #[allow(clippy::too_many_arguments)]
  pub(crate) fn draw(
    &mut self,
    view: &WindowView<'_>,
    damage: &[Rect],
    text: &mut TextSystem,
    glyphs: &mut SwashCache,
    icons: &mut Icons,
    history: &mut DamageHistory,
    pixels: &mut [u8],
    (width, height): (u32, u32),
    scale: f32,
    format: PixelFormat,
    age: &mut BufferAge,
  ) -> Result<Vec<PixelRect>, CanvasError> {
    if pixels.len() as u64 != u64::from(width) * u64::from(height) * 4
      || !(scale.is_finite() && scale > 0.0)
    {
      return Err(CanvasError {
        width,
        height,
        scale,
        bytes: pixels.len(),
      });
    }
    icons.start_frame(history.id(), view.has_images());
    let plan = history.plan(damage, scale, width, height, age);
    let Some(dirty) = dirty_union(&plan.repaint, width, height) else {
      icons.end_frame();
      return Ok(plan.report);
    };

    icons.start_tile((0, 0));
    self.scene.reset();
    let mut fonts = text.font_system();
    let mut shader_ctx = scene::ShaderCtx {
      device: &self.device,
      queue: &self.queue,
      vello: &mut self.vello,
      engine: &mut self.shaders,
    };
    scene::encode(
      &mut self.scene,
      view,
      dirty,
      (width, height),
      scale,
      &mut fonts,
      glyphs,
      icons,
      &mut self.cache,
      &mut shader_ctx,
    );
    drop(fonts);

    self.render_and_copy(dirty, format, pixels, width);

    icons.repainted(&[(0, 0)]);
    icons.end_frame();
    self.cache.finish_frame();
    self.shaders.finish_frame(&mut self.vello);
    if glyphs.image_cache.len() > GLYPH_CACHE_LIMIT {
      glyphs.image_cache.clear();
      glyphs.outline_command_cache.clear();
    }
    Ok(plan.report)
  }

  /// Renders `self.scene` over `dirty`, runs the premul+format pack compute
  /// shader, maps the readback buffer, and copies into `pixels`.
  fn render_and_copy(
    &mut self,
    dirty: PixelRect,
    format: PixelFormat,
    pixels: &mut [u8],
    canvas_width: u32,
  ) {
    let (w, h) = (dirty.width, dirty.height);
    self.ensure_target(w, h);
    let target = self
      .target
      .as_ref()
      .expect("ensure_target allocates a target for non-empty dirty rects");

    preserve_image_atlas(&mut self.scene);
    if let Err(error) = self.vello.render_to_texture(
      &self.device,
      &self.queue,
      &self.scene,
      &target.view,
      &RenderParams {
        base_color: Color::TRANSPARENT,
        width: w,
        height: h,
        antialiasing_method: AaConfig::Area,
      },
    ) {
      tracing::warn!(%error, "vello render_to_texture failed");
      return;
    }

    let bgra = u32::from(matches!(format, PixelFormat::Argb8888));
    let mut uniform_bytes = [0_u8; 16];
    uniform_bytes[0..4].copy_from_slice(&w.to_le_bytes());
    uniform_bytes[4..8].copy_from_slice(&h.to_le_bytes());
    uniform_bytes[8..12].copy_from_slice(&bgra.to_le_bytes());
    self.queue.write_buffer(&target.uniform, 0, &uniform_bytes);

    let byte_len = u64::from(w) * u64::from(h) * 4;
    let mut encoder = self
      .device
      .create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("crabshell-pack-encoder"),
      });
    {
      let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("crabshell-pack-pass"),
        ..Default::default()
      });
      pass.set_pipeline(&self.pack_pipeline);
      pass.set_bind_group(0, &target.bind_group, &[]);
      pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
    }
    encoder.copy_buffer_to_buffer(&target.packed, 0, &target.readback, 0, byte_len);
    self.queue.submit([encoder.finish()]);

    let slice = target.readback.slice(0..byte_len);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
      let _ = tx.send(res);
    });
    if let Err(error) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
      tracing::warn!(%error, "wgpu poll failed");
      return;
    }
    match rx.recv() {
      Ok(Ok(())) => {
        if let Ok(mapped) = slice.get_mapped_range() {
          copy_packed(&mapped, dirty, pixels, canvas_width);
        }
        target.readback.unmap();
      }
      Ok(Err(error)) => tracing::warn!(%error, "wgpu readback map failed"),
      Err(_) => tracing::warn!("wgpu readback channel dropped"),
    }
  }

  /// Ensures `self.target` holds at least `width` by `height` pixels.
  fn ensure_target(&mut self, width: u32, height: u32) {
    let fits = self
      .target
      .as_ref()
      .is_some_and(|t| t.width >= width && t.height >= height);
    if fits {
      return;
    }
    // Grow slightly to avoid reallocating on tiny incremental resizes.
    let alloc_w = self.target.as_ref().map_or(width, |t| t.width.max(width));
    let alloc_h = self
      .target
      .as_ref()
      .map_or(height, |t| t.height.max(height));
    let texture = self.device.create_texture(&wgpu::TextureDescriptor {
      label: Some("crabshell-target"),
      size: wgpu::Extent3d {
        width: alloc_w,
        height: alloc_h,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format: wgpu::TextureFormat::Rgba8Unorm,
      usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
      view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let byte_len = u64::from(alloc_w) * u64::from(alloc_h) * 4;
    let packed = self.device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("crabshell-packed"),
      size: byte_len,
      usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
      mapped_at_creation: false,
    });
    let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("crabshell-readback"),
      size: byte_len,
      usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
      mapped_at_creation: false,
    });
    let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("crabshell-pack-params"),
      size: 16,
      usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("crabshell-pack-bg"),
      layout: &self.pack_layout,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: wgpu::BindingResource::TextureView(&view),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: packed.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
          binding: 2,
          resource: uniform.as_entire_binding(),
        },
      ],
    });
    self.target = Some(Target {
      width: alloc_w,
      height: alloc_h,
      _texture: texture,
      view,
      packed,
      readback,
      uniform,
      bind_group,
    });
  }
}

/// Copies a tightly-packed `dirty` rectangle from GPU readback memory into
/// `pixels`. Uses a single `copy_from_slice` when `dirty` spans full rows.
fn copy_packed(mapped: &[u8], dirty: PixelRect, pixels: &mut [u8], canvas_width: u32) {
  let row_bytes = dirty.width as usize * 4;
  let stride = canvas_width as usize * 4;
  if dirty.x == 0 && dirty.width == canvas_width {
    let start = dirty.y as usize * stride;
    let len = dirty.height as usize * row_bytes;
    pixels[start..start + len].copy_from_slice(&mapped[..len]);
    return;
  }
  for row in 0..dirty.height as usize {
    let src_start = row * row_bytes;
    let dst_start = (dirty.y as usize + row) * stride + dirty.x as usize * 4;
    pixels[dst_start..dst_start + row_bytes]
      .copy_from_slice(&mapped[src_start..src_start + row_bytes]);
  }
}

/// Bounding union of non-empty damage rectangles, clamped to the canvas.
fn dirty_union(rects: &[PixelRect], width: u32, height: u32) -> Option<PixelRect> {
  let mut left = width;
  let mut top = height;
  let mut right = 0_u32;
  let mut bottom = 0_u32;
  for rect in rects {
    if rect.width == 0 || rect.height == 0 {
      continue;
    }
    left = left.min(rect.x);
    top = top.min(rect.y);
    right = right.max(rect.x.saturating_add(rect.width).min(width));
    bottom = bottom.max(rect.y.saturating_add(rect.height).min(height));
  }
  (left < right && top < bottom).then(|| PixelRect::new(left, top, right - left, bottom - top))
}

/// Fast strided 64-bit FNV-1a sample hash over pixmap bytes so reused
/// allocations never collide in `GpuCache`.
pub(super) fn sample_hash(bytes: &[u8]) -> u64 {
  let mut h = 0xcbf2_9ce4_8422_2325_u64;
  let len = bytes.len();
  if len == 0 {
    return h;
  }
  let step = (len / 32).max(1);
  let mut i = 0;
  while i < len {
    h ^= u64::from(bytes[i]);
    h = h.wrapping_mul(0x0100_0000_01b3);
    i += step;
  }
  h ^= u64::from(bytes[len - 1]);
  h.wrapping_mul(0x0100_0000_01b3)
}

fn request_adapter(
  instance: &wgpu::Instance,
  power_preference: wgpu::PowerPreference,
) -> Result<wgpu::Adapter, String> {
  block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
    power_preference,
    compatible_surface: None,
    force_fallback_adapter: false,
    ..Default::default()
  }))
  .map_err(|error| format!("no compatible GPU adapter: {error}"))
}

struct ThreadWake(std::thread::Thread);

impl Wake for ThreadWake {
  fn wake(self: Arc<Self>) {
    self.0.unpark();
  }

  fn wake_by_ref(self: &Arc<Self>) {
    self.0.unpark();
  }
}

/// Polls a one-shot `wgpu` future synchronously without pulling in an async
/// executor crate.
pub(super) fn block_on<F: Future>(fut: F) -> F::Output {
  let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
  let mut cx = Context::from_waker(&waker);
  let mut fut = pin!(fut);
  loop {
    match fut.as_mut().poll(&mut cx) {
      Poll::Ready(value) => return value,
      Poll::Pending => std::thread::park(),
    }
  }
}
