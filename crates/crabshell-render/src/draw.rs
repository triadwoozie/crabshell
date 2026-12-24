//! Drawing a window's view into a buffer.
//!
//! The areas to repaint are drawn from scratch, one tile of a fixed grid at
//! a time, into an RGBA pixmap of the tile's size, then copied into the
//! buffer. The pixmap clips the drawing to the tile, and the copy converts
//! the pixels to the buffer's byte order, so tiny-skia, glyph masks, resvg
//! and PNG decoding all work in the RGBA order they share.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use cosmic_text::SwashCache;
use crabshell_ui::{Affine, Rect, RenderBackend, Size, SubpixelOrder, TextSystem, WindowView};
use tiny_skia::{PixmapMut, Transform};

use crate::damage::{BufferAge, DamageHistory, PixelRect};
use crate::icons::Icons;
use crate::theme::IconLookup;

mod blend;
pub(crate) mod canvas;
pub(crate) mod effects;
pub(crate) mod glyphs;
mod gradient;
mod kept;
mod painter;
mod patched;
mod shapes;
pub(crate) mod sides;
mod transition;

pub(crate) use blend::BlurredBox;
#[cfg(test)]
pub(crate) use blend::{blend_transformed, composite, composite_within, floor_byte, over_word};
use blend::{mul, over};
use glyphs::SwashGlyphs;
pub(crate) use kept::Kept;
#[cfg(test)]
pub(crate) use kept::{KEPT_LIMIT, PATCHES};
use painter::Painter;
pub(crate) use shapes::{Corners, corner_points, fit_dash, rounded_rect, straight_inside};
#[cfg(feature = "gpu")]
pub(crate) use shapes::{border_widths, clip_within, inset, spread_corners};
#[cfg(test)]
pub(crate) use shapes::{fill_all, fill_opaque, straight_rows};
use shapes::{fit, visible};
#[cfg(feature = "gpu")]
pub(crate) use transition::draw as draw_transition;

/// The side of a tile, in buffer pixels. tiny-skia cuts a curve where it
/// leaves the pixmap, which changes the antialiasing beside the cut, so
/// every pixel is drawn in the same tile whatever the damage, and a repaint
/// matches drawing everything.
const TILE: u32 = 64;

#[cfg(test)]
thread_local! {
  /// The tile side for this thread's draws, which a test sets larger to
  /// draw a reference with no seams.
  pub(crate) static TILE_SIDE: std::cell::Cell<u32> = const { std::cell::Cell::new(TILE) };
}

/// The side of a tile: [`TILE`], or what a test set.
fn tile_side() -> u32 {
  #[cfg(test)]
  return TILE_SIDE.get();
  #[cfg(not(test))]
  TILE
}

/// How many glyph images cosmic-text's cache may hold after a draw before
/// it is cleared. A bar needs a few hundred; the cache never shrinks itself.
const GLYPH_CACHE_LIMIT: usize = 2048;

/// The most pixels a transformed layer may hold, 16 MiB. Only a widget
/// shrunk to a sliver of its size, so that a tile shows much of it, comes
/// near; past this it isn't drawn.
const LAYER_LIMIT: u64 = 1 << 22;

/// Buffer pixels a transformed layer reaches past what it samples, so the
/// edges where tiny-skia cuts its curves stay out of the picture.
const LAYER_MARGIN: f32 = 2.0;

/// How a buffer stores each pixel, as `wl_shm` names the formats. Both are
/// 32 bits per pixel with premultiplied alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
  /// Bytes B, G, R, A in memory. Every compositor supports it.
  Argb8888,
  /// Bytes R, G, B, A in memory, as tiny-skia draws. Copied as is.
  Abgr8888,
}

/// A buffer to draw a window into.
pub struct Canvas<'a> {
  /// The buffer's memory: `width * height` pixels of 4 bytes, row by row.
  pub pixels: &'a mut [u8],
  /// The width in pixels: the window's logical width times `scale`,
  /// rounded halfway away from zero, as `wp_fractional_scale_v1` says.
  /// The window's edge is drawn at the buffer's edge either way.
  pub width: u32,
  /// The height in pixels, likewise.
  pub height: u32,
  /// Physical pixels per logical pixel.
  pub scale: f32,
  /// How the buffer stores pixels.
  pub format: PixelFormat,
  /// The frame the buffer last held, updated by the draw.
  pub age: &'a mut BufferAge,
}

/// Draws windows. One serves every window; it holds the glyph and icon
/// caches.
pub struct Renderer {
  glyphs: SwashCache,
  /// Lazily allocated cache for 1x LCD subpixel masks and synthetic bold.
  swash_glyphs: SwashGlyphs,
  /// Subpixel antialiasing layout for 1x CPU text on opaque surfaces.
  subpixel: SubpixelOrder,
  icons: Icons,
  /// Where each tile is drawn before it is copied into the buffer, kept
  /// between frames.
  scratch: Vec<u8>,
  work: Work,
  /// The bytes every window's kept layers hold, against
  /// [`kept::KEPT_LIMIT`].
  kept: Arc<AtomicU64>,
  /// Counts icon theme changes, which no kept layer outlives.
  theme: u64,
  /// Active rendering engine.
  backend: RenderBackend,
  /// The GPU device and its caches, opened on a helper thread once
  /// [`RenderBackend::Gpu`] is asked for with the `gpu` feature, and
  /// closed by [`close_gpu`](Renderer::close_gpu).
  #[cfg(feature = "gpu")]
  gpu: Option<crate::gpu::GpuRenderer>,
  /// The helper opening the device, until it is done.
  #[cfg(feature = "gpu")]
  opening: Option<crate::gpu::Opening>,
  /// Set once the GPU couldn't be used, which is logged then.
  gpu_unavailable: bool,
  /// Logs a `ShaderEffect` drawn on the CPU backend once per renderer.
  warned_shader_cpu: bool,
}

/// What drawing has cost so far, for tests to check that a draw stays
/// small.
#[derive(Default)]
#[cfg_attr(not(test), allow(dead_code, reason = "only tests read it"))]
struct Work {
  /// Pixels of opacity, clip and transform layers allocated.
  layer_pixels: u64,
  /// Nodes drawn.
  nodes: u64,
  /// Nodes looked through for images a draw skips.
  skipped: u64,
  /// Pixels of alpha content shadows were blurred over.
  blurred: u64,
  /// Pixels gradients were worked out for. A `Cell`, since a ramp is
  /// worked out while painting reads the rest.
  gradient_pixels: std::cell::Cell<u64>,
  /// Canvas paths built and stroked.
  canvas_paths: u64,
  /// Path verbs canvases prepared to fill, once a draw.
  canvas_verbs_prepared: u64,
  /// Path verbs canvases filled, in every tile.
  canvas_verbs_filled: u64,
  /// Lines of text walked and glyphs drawn, in every tile.
  text_steps: u64,
}

impl Renderer {
  /// A renderer with empty caches, looking icons up in the `hicolor`
  /// theme, using the default CPU backend.
  pub fn new() -> Renderer {
    Renderer {
      glyphs: SwashCache::new(),
      swash_glyphs: SwashGlyphs::default(),
      subpixel: SubpixelOrder::None,
      icons: Icons::new(),
      scratch: Vec::new(),
      work: Work::default(),
      kept: Arc::default(),
      theme: 0,
      backend: RenderBackend::Cpu,
      #[cfg(feature = "gpu")]
      gpu: None,
      #[cfg(feature = "gpu")]
      opening: None,
      gpu_unavailable: false,
      warned_shader_cpu: false,
    }
  }

  /// A renderer initialized with `backend`, waiting for the GPU device
  /// to open. Asking for [`RenderBackend::Gpu`] without the `gpu` Cargo
  /// feature, or when no compatible GPU adapter is available, logs once
  /// and falls back to [`RenderBackend::Cpu`].
  pub fn with_backend(backend: RenderBackend) -> Renderer {
    let mut renderer = Renderer::new();
    renderer.set_backend_now(backend);
    renderer
  }

  /// Sets the engine the next draws use and returns the one in use.
  /// [`RenderBackend::Gpu`] starts opening the GPU device on a helper
  /// thread if nothing opens it, and draws on the CPU until it is open:
  /// [`wake_when_gpu_opens`](Self::wake_when_gpu_opens) says when to ask
  /// again. Without the `gpu` feature or a compatible adapter it stays on
  /// [`RenderBackend::Cpu`], logged once: a device that failed to open is
  /// never asked for again, since each try costs a Vulkan instance.
  pub fn set_backend(&mut self, backend: RenderBackend) -> RenderBackend {
    self.backend = RenderBackend::Cpu;
    if backend == RenderBackend::Gpu && !self.gpu_unavailable {
      #[cfg(feature = "gpu")]
      {
        self.open_gpu();
        if self.gpu.is_some() {
          self.backend = RenderBackend::Gpu;
        }
      }
      #[cfg(not(feature = "gpu"))]
      {
        tracing::warn!(
          "RenderBackend::Gpu requested without the `gpu` feature enabled; falling back to CPU"
        );
        self.gpu_unavailable = true;
      }
    }
    self.backend
  }

  /// As [`set_backend`](Self::set_backend), but blocks until the GPU
  /// device opening is done, for tools that draw one picture.
  pub fn set_backend_now(&mut self, backend: RenderBackend) -> RenderBackend {
    let set = self.set_backend(backend);
    #[cfg(feature = "gpu")]
    if let Some(opening) = self.opening.take() {
      self.opened(opening.wait());
      return self.set_backend(backend);
    }
    set
  }

  /// Starts opening the GPU device, or takes it once the helper is done.
  #[cfg(feature = "gpu")]
  fn open_gpu(&mut self) {
    if self.gpu.is_some() {
      return;
    }
    match &self.opening {
      None => match crate::gpu::Opening::start() {
        Ok(opening) => self.opening = Some(opening),
        Err(error) => self.opened(Err(error)),
      },
      Some(opening) => {
        if let Some(opened) = opening.take() {
          self.opening = None;
          self.opened(opened);
        }
      }
    }
  }

  #[cfg(feature = "gpu")]
  fn opened(&mut self, opened: Result<crate::gpu::GpuRenderer, String>) {
    match opened {
      Ok(gpu) => self.gpu = Some(gpu),
      Err(error) => {
        tracing::warn!(%error, "GPU renderer unavailable; falling back to CPU");
        self.gpu_unavailable = true;
      }
    }
  }

  /// Whether a helper thread is opening the GPU device.
  pub fn gpu_opening(&self) -> bool {
    #[cfg(feature = "gpu")]
    let opening = self.opening.is_some();
    #[cfg(not(feature = "gpu"))]
    let opening = false;
    opening
  }

  /// Calls `wake` once, from the helper thread, when it is done opening
  /// the GPU device, or at once if it is done or nothing opens it. It
  /// replaces a `wake` given before.
  pub fn wake_when_gpu_opens(&mut self, wake: impl FnOnce() + Send + 'static) {
    #[cfg(feature = "gpu")]
    if let Some(opening) = &self.opening {
      opening.wake_when_done(Box::new(wake));
      return;
    }
    wake();
  }

  /// Closes the GPU device, or gives up on the one opening, which its
  /// helper thread then closes before it ends, and draws on the CPU until
  /// [`set_backend`](Self::set_backend) asks for the GPU again, which
  /// opens a new one. The driver's threads end with the device.
  pub fn close_gpu(&mut self) {
    self.backend = RenderBackend::Cpu;
    #[cfg(feature = "gpu")]
    if self.opening.take().is_some() {
      tracing::info!("gave up opening the GPU renderer");
    }
    #[cfg(feature = "gpu")]
    if self.gpu.take().is_some() {
      tracing::info!("closed the GPU renderer");
      crate::trim::heap();
    }
  }

  /// Whether the open GPU device holds what draws render through, for tests.
  #[cfg(all(test, feature = "gpu"))]
  pub(crate) fn gpu_holds_targets(&self) -> bool {
    self.gpu.as_ref().is_some_and(|gpu| gpu.holds_targets())
  }

  /// How many blurred boxes the GPU renderer keeps, for tests.
  #[cfg(all(test, feature = "gpu"))]
  pub(crate) fn gpu_blurred_boxes(&self) -> usize {
    self.gpu.as_ref().map_or(0, |gpu| gpu.blurred_boxes())
  }

  /// Whether the GPU device is open.
  pub fn gpu_open(&self) -> bool {
    #[cfg(feature = "gpu")]
    let open = self.gpu.is_some();
    #[cfg(not(feature = "gpu"))]
    let open = false;
    open
  }

  /// Dies once the device being opened is closed and its helper is done
  /// with it, for tests.
  #[cfg(all(test, feature = "gpu"))]
  pub(crate) fn gpu_opening_watch(&self) -> Option<std::sync::Weak<impl Sized + use<>>> {
    self.opening.as_ref().map(crate::gpu::Opening::watch)
  }

  /// The rendering engine currently in use.
  pub fn backend(&self) -> RenderBackend {
    self.backend
  }

  /// Sets the subpixel antialiasing layout for 1x CPU text on opaque
  /// backgrounds. `Auto` behaves as `None` unless resolved per output by
  /// the Wayland platform.
  pub fn set_subpixel_order(&mut self, order: SubpixelOrder) {
    self.subpixel = order;
  }

  /// The active subpixel antialiasing layout.
  pub fn subpixel_order(&self) -> SubpixelOrder {
    self.subpixel
  }

  /// The bytes kept layers hold for every window, for tests.
  #[cfg(test)]
  pub(crate) fn kept_bytes(&self) -> u64 {
    self.kept.load(std::sync::atomic::Ordering::Relaxed)
  }

  /// Counts `bytes` as kept, for tests of the budget.
  #[cfg(test)]
  pub(crate) fn spend_kept(&self, bytes: u64) {
    self
      .kept
      .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
  }

  /// How many times an image's file was looked up, for tests.
  #[cfg(test)]
  pub(crate) fn image_lookups(&self) -> usize {
    self.icons.lookups()
  }

  /// The largest block of GPU memory reserved, or `None` without a GPU
  /// renderer, for tests.
  #[cfg(all(test, feature = "gpu"))]
  pub(crate) fn gpu_largest_block(&self) -> Option<u64> {
    self.gpu.as_ref()?.largest_block()
  }

  /// The number of glyph images cached, for tests.
  #[cfg(test)]
  pub(crate) fn cached_glyphs(&self) -> usize {
    self.glyphs.image_cache.len()
  }

  /// The pixels of opacity layers allocated and the nodes drawn so far,
  /// for tests.
  #[cfg(test)]
  pub(crate) fn work(&self) -> (u64, u64, u64) {
    (self.work.layer_pixels, self.work.nodes, self.work.blurred)
  }

  /// The nodes looked through for images a draw skips so far, for tests.
  #[cfg(test)]
  pub(crate) fn skipped_nodes(&self) -> u64 {
    self.work.skipped
  }

  /// The pixels gradients were worked out for so far, for tests.
  #[cfg(test)]
  pub(crate) fn gradient_pixels(&self) -> u64 {
    self.work.gradient_pixels.get()
  }

  /// The canvas paths built and stroked so far, for tests.
  #[cfg(test)]
  pub(crate) fn canvas_paths(&self) -> u64 {
    self.work.canvas_paths
  }

  /// The path verbs canvases prepared to fill once a draw, and filled in
  /// every tile, so far, for tests.
  #[cfg(test)]
  pub(crate) fn canvas_verbs(&self) -> (u64, u64) {
    (
      self.work.canvas_verbs_prepared,
      self.work.canvas_verbs_filled,
    )
  }

  /// The lines of text walked and glyphs drawn in every tile so far, for
  /// tests.
  #[cfg(test)]
  pub(crate) fn text_steps(&self) -> u64 {
    self.work.text_steps
  }

  /// A renderer that looks icon names up in `bases` instead of the
  /// environment's directories, for tests.
  #[cfg(test)]
  pub(crate) fn with_icon_dirs(bases: Vec<std::path::PathBuf>) -> Renderer {
    let mut renderer = Renderer::new();
    renderer.icons = Icons::with_themes(crate::theme::Themes::new(bases));
    renderer
  }

  /// Sets the icon theme names are looked up in. Every window's kept
  /// layers are dropped at its next draw, so a fade shows the new icons.
  pub fn set_icon_theme(&mut self, theme: impl Into<String>) {
    self.icons.set_theme(theme.into());
    self.theme += 1;
  }

  /// The lookup icon names go through, which follows
  /// [`set_icon_theme`](Renderer::set_icon_theme).
  pub fn icon_lookup(&self) -> IconLookup {
    self.icons.lookup()
  }

  /// The bytes the icon cache keeps, for tests.
  #[cfg(test)]
  pub(crate) fn cached_bytes(&self) -> usize {
    self.icons.cached_bytes()
  }

  /// The number of rasterized icons cached, for tests.
  #[cfg(test)]
  pub(crate) fn cached_icons(&self) -> usize {
    self.icons.cached()
  }

  /// The number of times an icon was rasterized, for tests.
  #[cfg(test)]
  pub(crate) fn rasterized_icons(&self) -> usize {
    self.icons.rasterized()
  }

  /// Drops the scaled frames kept for capture consumers `gone`, at once:
  /// each is as large as its view, and an idle shell may draw nothing
  /// for a long while.
  pub fn forget_captures(&mut self, gone: &[u64]) {
    self.icons.forget_captures(gone);
    #[cfg(feature = "gpu")]
    if let Some(gpu) = &mut self.gpu {
      gpu.forget_captures(gone);
    }
  }

  /// From now on, decodes image files on a worker thread, which starts
  /// with the first and ends once none is left: a GIF's frames, a blurred
  /// picture, and any file past 64 KiB or drawn past 256 by 256 pixels,
  /// for an image or a shader. Raw pixels an image draws blurred or that
  /// large are scaled there too. Until its picture comes in, an image draws
  /// the picture its transition leaves, or the one it drew before at its
  /// size, or nothing. Without this, as for a snapshot, each is decoded as
  /// it is first drawn.
  ///
  /// The platform then follows [`decoding`](Self::decoding), and while it
  /// holds asks to be woken with
  /// [`wake_when_decoded`](Self::wake_when_decoded) and calls
  /// [`take_decoded`](Self::take_decoded) when it is.
  pub fn decode_off_thread(&mut self) {
    self.icons.decode_off_thread();
  }

  /// Keeps filtered pictures of image files, and of image bytes compiled
  /// into the config, such as a dithered or washed wallpaper, under `home`,
  /// an XDG cache home such as `~/.cache`, in `crabshell/images`, so a later
  /// start reads them instead of decoding and filtering again; `None`, the
  /// default, keeps none on disk. A picture is kept when it has a filter
  /// and at least 256 by 256 pixels, keyed by the file's path,
  /// modification time and length, or the bytes' MD5 and length, and the
  /// size, fit, filters and scale. The pictures kept take at most 256 MiB,
  /// the ones used longest ago going first.
  pub fn set_cache_home(&mut self, home: Option<PathBuf>) {
    self.icons.set_cache_home(home);
  }

  /// Loads the images of `view` whose status still waits, drawn or not,
  /// at their laid-out size at `scale`, or one pixel without one, and its
  /// preload images at their own size, and tells each status: at once, or
  /// when the worker is done with it. A preload image's picture stays
  /// cached while it preloads. The
  /// platform calls it for every window, drawn or not, whenever
  /// [`image_sources_changed`](crabshell_ui::image_sources_changed) says
  /// a source changed.
  pub fn load_images(&mut self, view: &WindowView<'_>, scale: f32) {
    self.icons.load_unseen(&view.loading_images(), scale);
  }

  /// Whether pictures are being decoded for images drawn, or came in and
  /// weren't taken with [`take_decoded`](Self::take_decoded) yet.
  pub fn decoding(&self) -> bool {
    self.icons.decoding()
  }

  /// Calls `wake` once, from the worker thread, when a picture is
  /// decoded, or at once if one waits to be taken. It replaces a `wake`
  /// given before.
  pub fn wake_when_decoded(&mut self, wake: impl FnOnce() + Send + 'static) {
    self.icons.wake_when_decoded(Box::new(wake));
  }

  /// Whether the last draw drew an image or a shader whose picture is still
  /// being decoded, so the platform can hold a window's first frame for it.
  pub fn waits_for_pictures(&self) -> bool {
    self.icons.waited()
  }

  /// Whether the last draw had a decoding image or shader with no fallback
  /// picture cached, so the platform can hold a commit instead of flashing
  /// blank.
  pub fn blank_wait(&self) -> bool {
    self.icons.blank_wait()
  }

  /// Drops large cached images (>= 1 MiB) once the shell is idle, keeping
  /// small icons, preloaded images, playing GIFs and failure markers, and
  /// what the GPU renders through.
  pub fn trim_idle_images(&mut self) {
    self.trim_idle_at(std::time::Instant::now());
  }

  /// [`trim_idle_images`](Self::trim_idle_images) at `now`.
  #[cfg_attr(not(feature = "gpu"), allow(unused_variables))]
  pub(crate) fn trim_idle_at(&mut self, now: std::time::Instant) {
    let evicted = self.icons.trim_idle_images();
    #[cfg(feature = "gpu")]
    if let Some(gpu) = &mut self.gpu {
      gpu.trim_idle(now);
    }
    if evicted {
      crate::trim::heap();
    }
  }

  /// Caches the pictures decoded since the last call, logging each
  /// failure once, and returns the ids of the images and shaders that wait
  /// for them, for the platform to repaint with
  /// [`Window::repaint_image`](crabshell_ui::Window::repaint_image) in
  /// every window.
  pub fn take_decoded(&mut self) -> Vec<u64> {
    self.icons.take_decoded()
  }

  /// When the next frame of an animated GIF is due, counting from `now`
  /// for one drawn since the last call. `None` while no GIF drawn plays.
  /// The platform wakes then and calls
  /// [`advance_images`](Self::advance_images).
  pub fn next_image_frame(&mut self, now: std::time::Instant) -> Option<std::time::Instant> {
    self.icons.next_frame(now)
  }

  /// Moves each GIF whose next frame is due by `now` on to it, and returns
  /// their image ids for the platform to repaint with
  /// [`Window::repaint_image`](crabshell_ui::Window::repaint_image). A
  /// GIF waits for its next frame only once that one is drawn, so one no
  /// longer shown wakes nothing more.
  pub fn advance_images(&mut self, now: std::time::Instant) -> Vec<u64> {
    self.icons.advance(now)
  }

  /// How many jobs the decoding thread did, for tests.
  #[cfg(test)]
  pub(crate) fn decoded_off_thread(&self) -> usize {
    self.icons.worker_work().0
  }

  /// The decoding worker, for tests to hold.
  #[cfg(test)]
  pub(crate) fn decoder(&mut self) -> &mut crate::worker::Worker {
    self.icons.worker()
  }

  /// Whether the decoding thread runs, for tests.
  #[cfg(test)]
  pub(crate) fn decoder_running(&self) -> bool {
    self.icons.worker_work().1
  }

  /// The number of screencopy frames kept scaled, for tests.
  #[cfg(test)]
  pub(crate) fn cached_captures(&self) -> usize {
    self.icons.captures()
  }

  /// Draws the laid-out window `view` into `canvas` and returns the areas
  /// to report with `wl_surface.damage_buffer`.
  ///
  /// `damage` is what the window reported since the last draw, from
  /// [`Window::take_damage`](crabshell_ui::Window::take_damage). The draw
  /// repaints that, plus what changed in frames this buffer missed
  /// according to `history`, or the whole buffer when that is more than
  /// half of it or the buffer is new. Text and glyphs come from `text`.
  /// An image in that area it skips, at opacity 0 or cut out by its mask
  /// region, still has its picture loaded at the size drawing it would
  /// give, once a draw, so revealing it draws it on its first frame.
  ///
  /// Commit the buffer after every successful draw, in order: the history
  /// counts each one as a frame the compositor showed.
  ///
  /// # Errors
  ///
  /// If `canvas` holds the wrong number of bytes for its size, or its
  /// scale isn't a positive number. Nothing is drawn and the history
  /// doesn't advance.
  pub fn draw(
    &mut self,
    view: &WindowView<'_>,
    damage: &[Rect],
    text: &mut TextSystem,
    history: &mut DamageHistory,
    canvas: Canvas<'_>,
  ) -> Result<Vec<PixelRect>, CanvasError> {
    let Canvas {
      pixels,
      width,
      height,
      scale,
      format,
      age,
    } = canvas;
    #[cfg(feature = "gpu")]
    if self.backend == RenderBackend::Gpu
      && let Some(gpu) = self.gpu.as_mut()
    {
      history.kept.clear();
      return gpu.draw(
        view,
        damage,
        text,
        &mut self.glyphs,
        &mut self.icons,
        history,
        pixels,
        (width, height),
        scale,
        format,
        age,
      );
    }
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
    self.icons.start_frame(history.id(), view.has_images());
    let plan = history.plan(damage, scale, width, height, age);
    history.kept.start(&self.kept, self.theme);
    let tile = tile_side();
    let mut tiles: Vec<(u32, u32)> = Vec::new();
    for area in plan.repaint.iter().filter(|area| area.area() > 0) {
      for row in area.y / tile..=(area.y + area.height - 1) / tile {
        tiles
          .extend((area.x / tile..=(area.x + area.width - 1) / tile).map(|column| (row, column)));
      }
    }
    tiles.sort_unstable();
    tiles.dedup();
    let mut casts = HashMap::new();
    let mut projected = HashMap::new();
    let mut canvases = HashMap::new();
    let mut fonts = text.font_system();
    for &(row, column) in &tiles {
      self.icons.start_tile((row, column));
      let (x, y) = (column * tile, row * tile);
      let size = (width.saturating_sub(x), height.saturating_sub(y));
      let area = PixelRect::new(x, y, tile.min(size.0), tile.min(size.1));
      self.scratch.clear();
      self.scratch.resize(area.area() as usize * 4, 0);
      let Some(mut pixmap) = PixmapMut::from_bytes(&mut self.scratch, area.width, area.height)
      else {
        continue;
      };
      let mut painter = Painter {
        grid: Grid {
          scale,
          zoom: 1.0,
          linear: Affine {
            sx: 1.0,
            ky: 0.0,
            kx: 0.0,
            sy: 1.0,
            tx: 0.0,
            ty: 0.0,
          },
          window: view.size(),
          width,
          height,
          left: area.x as f32,
          top: area.y as f32,
        },
        glyphs: &mut self.glyphs,
        swash_glyphs: &mut self.swash_glyphs,
        subpixel: self.subpixel,
        icons: &mut self.icons,
        fonts: &mut fonts,
        work: &mut self.work,
        casts: &mut casts,
        projected: &mut projected,
        canvases: &mut canvases,
        kept: &mut history.kept,
        warned_shader_cpu: &mut self.warned_shader_cpu,
        clip: Some(Rect::new(0.0, 0.0, view.size().width, view.size().height)),
        extent: [0, 0, width, height],
      };
      painter.node(&mut pixmap, view.root());
      copy(&self.scratch, area, pixels, width, format);
    }
    history.kept.end();
    self.icons.repainted(&tiles);
    self.icons.end_frame();
    if self.glyphs.image_cache.len() > GLYPH_CACHE_LIMIT {
      self.glyphs.image_cache.clear();
      self.glyphs.outline_command_cache.clear();
    }
    if self.swash_glyphs.images.len() > GLYPH_CACHE_LIMIT {
      self.swash_glyphs.images.clear();
    }
    Ok(plan.report)
  }
}

/// A canvas whose bytes don't fit its size, or whose scale isn't a positive
/// number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasError {
  /// The canvas's width in pixels.
  pub width: u32,
  /// The canvas's height in pixels.
  pub height: u32,
  /// The canvas's scale.
  pub scale: f32,
  /// How many bytes the canvas held.
  pub bytes: usize,
}

impl std::fmt::Display for CanvasError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "a {}x{} canvas at scale {} needs {} bytes, but has {}",
      self.width,
      self.height,
      self.scale,
      u64::from(self.width) * u64::from(self.height) * 4,
      self.bytes
    )
  }
}

impl std::error::Error for CanvasError {}

impl Default for Renderer {
  fn default() -> Self {
    Self::new()
  }
}

impl Drop for Renderer {
  fn drop(&mut self) {
    // Its helper, and any it gave up on, may still be in the driver.
    #[cfg(feature = "gpu")]
    {
      self.opening.take();
      join_gpu_threads();
    }
  }
}

/// How long [`join_gpu_threads`] waits: an open took up to 6.4 s on a
/// loaded machine, and a supervisor or session manager waits longer than
/// this for a shell told to end.
#[cfg(feature = "gpu")]
const GPU_THREADS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Waits, at most 5 s, for every thread still opening a GPU device or
/// closing one given up on, and says whether they all ended. Call it
/// before `std::process::exit`, which skips drops: a thread still in the
/// driver while the process exits crashes or hangs the exit. Dropping a
/// [`Renderer`] calls it too.
pub fn join_gpu_threads() -> bool {
  #[cfg(feature = "gpu")]
  let joined = crate::gpu::join_threads(GPU_THREADS_WAIT);
  #[cfg(not(feature = "gpu"))]
  let joined = true;
  joined
}

/// Copies an area drawn in RGBA into the buffer, converting byte order.
fn copy(scratch: &[u8], area: PixelRect, pixels: &mut [u8], width: u32, format: PixelFormat) {
  let stride = width as usize * 4;
  let row_bytes = area.width as usize * 4;
  for (row, source) in scratch.chunks_exact(row_bytes).enumerate() {
    let start = (area.y as usize + row) * stride + area.x as usize * 4;
    let target = &mut pixels[start..start + row_bytes];
    match format {
      PixelFormat::Abgr8888 => target.copy_from_slice(source),
      PixelFormat::Argb8888 => {
        let (to, _) = target.as_chunks_mut::<4>();
        let (from, _) = source.as_chunks::<4>();
        // Red and blue swapped in a whole word, which vectorizes, unlike
        // moving the bytes one by one.
        for (to, from) in to.iter_mut().zip(from) {
          let pixel = u32::from_le_bytes(*from);
          *to = (pixel & 0xff00_ff00 | (pixel >> 16) & 0xff | (pixel & 0xff) << 16).to_le_bytes();
        }
      }
    }
  }
}

/// Turns logical coordinates into pixels of the area being drawn.
#[derive(Clone, Copy)]
struct Grid {
  /// Pixels a logical pixel: the output's scale times `zoom`.
  scale: f32,
  /// How many times its own resolution a transformed layer is drawn at,
  /// from [`Affine::layer_zoom`]; 1 outside one.
  zoom: f32,
  /// The transforms around what is drawn, from its coordinates to the
  /// window's, without their moves.
  linear: Affine,
  /// The window's logical size, unbounded in a transformed layer.
  window: Size,
  /// The buffer's size in pixels, likewise.
  width: u32,
  height: u32,
  /// Where the area being drawn starts in the buffer.
  left: f32,
  top: f32,
}

impl Grid {
  /// A logical x coordinate on the pixel grid. The window's right edge is
  /// the buffer's, even where rounding would leave a column out.
  fn x(&self, x: f32) -> f32 {
    let pixel = if x >= self.window.width {
      self.width as f32
    } else {
      (x * self.scale).round()
    };
    pixel - self.left
  }

  /// A logical y coordinate on the pixel grid, likewise.
  fn y(&self, y: f32) -> f32 {
    let pixel = if y >= self.window.height {
      self.height as f32
    } else {
      (y * self.scale).round()
    };
    pixel - self.top
  }

  /// The pixels of a `width` by `height` area that `rect`, in logical
  /// pixels, touches: rounded outward, a pixel added around for
  /// antialiasing, and cut to the area. `None` if it misses the area.
  fn cover(&self, rect: Rect, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
    if !(rect.width > 0.0 && rect.height > 0.0) {
      return None;
    }
    // `as` saturates, so huge or negative values stay in range.
    let left = ((rect.x * self.scale).floor() - self.left - 1.0).max(0.0) as u32;
    let top = ((rect.y * self.scale).floor() - self.top - 1.0).max(0.0) as u32;
    let right = (((rect.right() * self.scale).ceil() - self.left + 1.0).max(0.0) as u32).min(width);
    let bottom =
      (((rect.bottom() * self.scale).ceil() - self.top + 1.0).max(0.0) as u32).min(height);
    (left < right && top < bottom).then(|| (left, top, right - left, bottom - top))
  }

  /// The transforms around a node moved by `transform`, without their
  /// moves, and the zoom and scale its layer is drawn at.
  fn through(&self, transform: Affine) -> (Affine, f32, f32) {
    let (outer, inner) = (self.linear, transform);
    let linear = Transform::from_row(outer.sx, outer.ky, outer.kx, outer.sy, 0.0, 0.0).pre_concat(
      Transform::from_row(inner.sx, inner.ky, inner.kx, inner.sy, 0.0, 0.0),
    );
    let linear = Affine {
      sx: linear.sx,
      ky: linear.ky,
      kx: linear.kx,
      sy: linear.sy,
      tx: 0.0,
      ty: 0.0,
    };
    let zoom = linear.layer_zoom();
    (linear, zoom, self.scale / self.zoom * zoom)
  }

  /// This grid for a pixmap placed at `x`, `y` within this one.
  fn moved(&self, x: u32, y: u32) -> Grid {
    Grid {
      left: self.left + x as f32,
      top: self.top + y as f32,
      ..*self
    }
  }

  /// A logical rectangle on the pixel grid, or `None` if it covers no
  /// pixel.
  fn rect(&self, rect: Rect) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_ltrb(
      self.x(rect.x),
      self.y(rect.y),
      self.x(rect.right()),
      self.y(rect.bottom()),
    )
    .filter(|rect| rect.width() >= 1.0 && rect.height() >= 1.0)
  }
}
