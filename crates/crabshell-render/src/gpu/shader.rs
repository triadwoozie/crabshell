//! Custom WGSL fragment shader execution on the GPU backend.
//!
//! Wraps user-supplied `fn shade(uv: vec2<f32>) -> vec4<f32>` bodies with a
//! full-screen triangle vertex shader and a fixed bind group layout
//! (`Uniforms`, `tex0`, `tex1`, `samp`), compiles inside a `wgpu` validation
//! error scope so invalid WGSL logs once and skips cleanly, and renders into
//! an `Rgba8Unorm` texture registered directly with Vello (zero extra CPU
//! readback).

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crabshell_ui::{Color, Projective, ShaderView};
use vello::peniko::{Color as PenikoColor, ImageData};
use vello::{AaConfig, RenderParams, Scene};

use super::scene::{BlurredAt, BlurredKey};
use super::{IMAGE_RECENT, block_on, preserve_image_atlas};
use crate::draw::effects::MAX_SHADOW_RADIUS;
use crate::picture::Ready;

/// Maximum WGSL source length accepted from a config (64 KiB).
const MAX_WGSL_BYTES: usize = 64 * 1024;

/// Maximum compiled shader pipelines kept in memory before clearing.
const MAX_PIPELINES: usize = 64;

/// Maximum offscreen shader target dimension and total pixels (16 MiB).
const MAX_SHADER_SIDE: u32 = 4096;
const MAX_SHADER_PIXELS: u64 = 4_194_304;

/// Maximum cached input textures uploaded for `tex0` / `tex1`.
const MAX_INPUT_TEXTURES: usize = 32;

/// Uniform buffer size in bytes (`vec2 + 2*f32 + 4*vec4 = 20 f32s = 80 bytes`).
const UNIFORM_BYTES: usize = 80;

/// Uniform buffer size for `ProjUniforms` (`6 * vec4<f32> = 96 bytes`).
const PROJ_UNIFORM_BYTES: usize = 96;

/// Built-in WGSL shader that warps a Vello-rendered subtree texture by an
/// inverse 3x3 planar homography with premultiplied bilinear filtering.
const PROJECTIVE_WGSL: &str = r#"
struct ProjUniforms {
  inv0: vec4<f32>,
  inv1: vec4<f32>,
  inv2: vec4<f32>,
  origins: vec4<f32>, // dst_left, dst_top, src_left, src_top
  scales: vec4<f32>,  // scale, layer_scale, opacity, 0
  bounds: vec4<f32>,  // src_w, src_h, dst_w, dst_h
};

@group(0) @binding(0) var<uniform> p: ProjUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
  let x = f32((idx & 1u) * 2u);
  let y = f32(((idx >> 1u) & 1u) * 2u);
  return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn fetch_premul(ix: i32, iy: i32, dims: vec2<i32>) -> vec4<f32> {
  if (ix < 0 || iy < 0 || ix >= dims.x || iy >= dims.y) {
    return vec4<f32>(0.0);
  }
  let c = textureLoad(src_tex, vec2<i32>(ix, iy), 0);
  return vec4<f32>(c.rgb * c.a, c.a);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
  if (pos.x >= p.bounds.z || pos.y >= p.bounds.w) {
    return vec4<f32>(0.0);
  }
  let lx = (p.origins.x + pos.x) / p.scales.x;
  let ly = (p.origins.y + pos.y) / p.scales.x;
  let w = p.inv2.x * lx + p.inv2.y * ly + p.inv2.z;
  if (w <= 1e-4) {
    return vec4<f32>(0.0);
  }
  let ux = (p.inv0.x * lx + p.inv0.y * ly + p.inv0.z) / w;
  let uy = (p.inv1.x * lx + p.inv1.y * ly + p.inv1.z) / w;
  let sx = ux * p.scales.y - p.origins.z - 0.5;
  let sy = uy * p.scales.y - p.origins.w - 0.5;
  let dims = vec2<i32>(i32(p.bounds.x), i32(p.bounds.y));
  if (sx <= -1.0 || sy <= -1.0 || sx >= f32(dims.x) || sy >= f32(dims.y)) {
    return vec4<f32>(0.0);
  }
  let x0 = i32(floor(sx));
  let y0 = i32(floor(sy));
  let fx = sx - f32(x0);
  let fy = sy - f32(y0);
  let p00 = fetch_premul(x0, y0, dims);
  let p10 = fetch_premul(x0 + 1, y0, dims);
  let p01 = fetch_premul(x0, y0 + 1, dims);
  let p11 = fetch_premul(x0 + 1, y0 + 1, dims);
  let pm = (p00 * ((1.0 - fx) * (1.0 - fy))
    + p10 * (fx * (1.0 - fy))
    + p01 * ((1.0 - fx) * fy)
    + p11 * (fx * fy)) * p.scales.z;
  if (pm.a <= 0.001) {
    return vec4<f32>(0.0);
  }
  return vec4<f32>(clamp(pm.rgb / pm.a, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(pm.a, 0.0, 1.0));
}
"#;

/// Bytes between two passes' uniforms in a content shadow's buffer, the
/// widest offset alignment wgpu asks for.
const SHADOW_SLOT: u64 = 256;

/// One content shadow pass's uniforms (`4 * vec4<f32>`).
const SHADOW_UNIFORM_BYTES: u64 = 64;

/// One pass of a content shadow over a Vello-rendered subtree's alpha, a
/// line at a time across or down, as the CPU renderer's cast does: a
/// spread takes the most or least alpha within `radius`, a blur a Gaussian
/// of deviation `sigma`. The first pass reads the subtree `offset` back,
/// and the last tints the alpha with the shadow's color, cut out under the
/// subtree's own alpha when asked.
const SHADOW_WGSL: &str = r#"
struct Pass {
  step: vec4<f32>,  // direction x, y; offset x, y
  args: vec4<f32>,  // radius, sigma, kind (0 grow, 1 shrink, 2 blur), cut out
  size: vec4<f32>,  // width, height, last pass, 0
  color: vec4<f32>, // straight shadow color
};

@group(0) @binding(0) var<uniform> p: Pass;
@group(0) @binding(1) var input: texture_2d<f32>;
@group(0) @binding(2) var source: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
  let x = f32((idx & 1u) * 2u);
  let y = f32(((idx >> 1u) & 1u) * 2u);
  return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn inside(at: vec2<i32>) -> bool {
  return at.x >= 0 && at.y >= 0 && f32(at.x) < p.size.x && f32(at.y) < p.size.y;
}

fn alpha(at: vec2<i32>) -> f32 {
  if (!inside(at)) {
    return 0.0;
  }
  return textureLoad(input, at, 0).a;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
  let here = vec2<i32>(floor(pos.xy));
  if (!inside(here)) {
    return vec4<f32>(0.0);
  }
  let dir = vec2<i32>(p.step.xy);
  let start = here - vec2<i32>(p.step.zw);
  let radius = clamp(i32(p.args.x), 0, 256);
  var value = 0.0;
  if (p.args.z < 0.5) {
    for (var k = -radius; k <= radius; k++) {
      value = max(value, alpha(start + dir * k));
    }
  } else if (p.args.z < 1.5) {
    value = 1.0;
    for (var k = -radius; k <= radius; k++) {
      value = min(value, alpha(start + dir * k));
    }
  } else {
    let sigma = max(p.args.y, 0.001);
    var total = 0.0;
    for (var k = -radius; k <= radius; k++) {
      let weight = exp(-f32(k * k) / (2.0 * sigma * sigma));
      value += weight * alpha(start + dir * k);
      total += weight;
    }
    value /= total;
  }
  if (p.size.z < 0.5) {
    return vec4<f32>(value);
  }
  if (p.args.w > 0.5) {
    value *= 1.0 - textureLoad(source, here, 0).a;
  }
  return vec4<f32>(p.color.rgb, p.color.a * value);
}
"#;

const SHADER_PRELUDE: &str = r#"
struct Uniforms {
  resolution: vec2<f32>,
  time: f32,
  progress: f32,
  params: vec4<f32>,
  params2: vec4<f32>,
  color: vec4<f32>,
  color2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var tex0: texture_2d<f32>;
@group(0) @binding(2) var tex1: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;

struct VsOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
  let x = f32((idx & 1u) * 2u);
  let y = f32(((idx >> 1u) & 1u) * 2u);
  var out: VsOut;
  out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
  out.uv = vec2<f32>(x, y);
  return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
  let c = shade(in.uv);
  return clamp(c, vec4<f32>(0.0), vec4<f32>(1.0));
}
"#;

/// Lazily initialized shared GPU resources for all `ShaderEffect` passes.
struct SharedResources {
  bind_layout: wgpu::BindGroupLayout,
  pipeline_layout: wgpu::PipelineLayout,
  sampler: wgpu::Sampler,
  _fallback_tex: wgpu::Texture,
  fallback_view: wgpu::TextureView,
}

struct ShaderTarget {
  width: u32,
  height: u32,
  _texture: wgpu::Texture,
  view: wgpu::TextureView,
  image: ImageData,
  uniform: wgpu::Buffer,
  used: u64,
}

struct InputTexture {
  _texture: wgpu::Texture,
  view: wgpu::TextureView,
  used: u64,
  /// The picture uploaded, by its id.
  picture: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum InputKey {
  Image(u64),
  Capture(u64),
}

/// Lazily initialized pipeline for 3D projective warping.
struct ProjectivePipeline {
  bind_layout: wgpu::BindGroupLayout,
  pipeline: wgpu::RenderPipeline,
}

/// Reusable offscreen source + warped target pair for one 3D projected node.
struct ProjectiveTarget {
  src_size: (u32, u32),
  _src_tex: wgpu::Texture,
  src_view: wgpu::TextureView,
  dst_size: (u32, u32),
  _dst_tex: wgpu::Texture,
  dst_view: wgpu::TextureView,
  dst_image: ImageData,
  uniform: wgpu::Buffer,
  used: u64,
}

/// How a content shadow is cast, in buffer pixels: the offset and spread
/// rounded as the CPU rounds them, and the blur's deviation.
pub(crate) struct ShadowCast {
  pub(crate) offset: (f32, f32),
  pub(crate) spread: f32,
  pub(crate) sigma: f32,
  pub(crate) color: Color,
  pub(crate) cut_out: bool,
}

/// One separable shadow shader pass: `(direction, radius, sigma, kind)`.
pub(crate) type ShadowPass = ([f32; 2], f32, f32, f32);

/// Validates and clamps `cast`'s parameters into the ordered separable passes
/// run by `SHADOW_WGSL`, returning `None` if any input is non-finite or
/// negative where invalid.
pub(crate) fn shadow_passes(cast: &ShadowCast) -> Option<Vec<ShadowPass>> {
  if ![cast.offset.0, cast.offset.1, cast.spread, cast.sigma]
    .iter()
    .all(|n| n.is_finite())
    || cast.sigma < 0.0
    || cast.offset.0.abs() > 1e9
    || cast.offset.1.abs() > 1e9
  {
    return None;
  }
  let spread = cast.spread.clamp(-MAX_SHADOW_RADIUS, MAX_SHADOW_RADIUS);
  let sigma = cast.sigma.min(MAX_SHADOW_RADIUS / 3.0);
  let mut passes = Vec::with_capacity(4);
  if spread != 0.0 {
    let kind = if spread > 0.0 { 0.0 } else { 1.0 };
    passes.push(([1.0, 0.0], spread.abs(), 0.0, kind));
    passes.push(([0.0, 1.0], spread.abs(), 0.0, kind));
  }
  let radius = if sigma >= 0.25 {
    (3.0 * sigma).ceil().min(MAX_SHADOW_RADIUS)
  } else {
    0.0
  };
  passes.push(([1.0, 0.0], radius, sigma, 2.0));
  passes.push(([0.0, 1.0], radius, sigma, 2.0));
  Some(passes)
}

/// Lazily initialized pipeline for content shadow passes.
struct ShadowPipeline {
  bind_layout: wgpu::BindGroupLayout,
  pipeline: wgpu::RenderPipeline,
}

/// Reusable textures for one widget's content shadow: the subtree Vello
/// renders, two to pass the alpha between, and the tinted shadow
/// registered with Vello.
struct ShadowTarget {
  size: (u32, u32),
  _textures: [wgpu::Texture; 4],
  source: wgpu::TextureView,
  between: [wgpu::TextureView; 2],
  out: wgpu::TextureView,
  image: ImageData,
  uniform: wgpu::Buffer,
  used: u64,
}

/// A blurred box the CPU drew.
struct Blurred {
  /// The picture and its top-left corner, or `None` for one too large.
  picture: Option<(Ready, (f64, f64))>,
  used: u64,
}

/// How many GPU draws an unused blurred box stays: few, as one whose size is
/// animated is a new one every draw, and a panel's takes several MB.
const BLURRED_RECENT: u64 = 4;

/// Manages custom WGSL pipelines, offscreen targets registered with Vello,
/// 3D projective warp targets, and uploaded input textures (`tex0` / `tex1`).
/// Allocates nothing until the first `ShaderEffect` or 3D widget draws.
#[derive(Default)]
pub(super) struct ShaderEngine {
  shared: Option<SharedResources>,
  /// `Ok(pipeline)` or `Err(())` for invalid WGSL (logged once per source hash).
  pipelines: HashMap<u64, Result<wgpu::RenderPipeline, ()>>,
  targets: HashMap<u64, ShaderTarget>,
  inputs: HashMap<InputKey, InputTexture>,
  proj_pipeline: Option<ProjectivePipeline>,
  proj_targets: HashMap<u64, ProjectiveTarget>,
  shadow_pipeline: Option<ShadowPipeline>,
  shadow_targets: HashMap<u64, ShadowTarget>,
  blurred: HashMap<BlurredKey, Blurred>,
  frame: u64,
}

impl ShaderEngine {
  /// Uploads `pixmap` (unpremultiplied to straight RGBA) into a cached `wgpu`
  /// texture for `tex0` / `tex1` sampling in WGSL.
  pub(super) fn upload_input(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pixmap: &Ready,
  ) -> wgpu::TextureView {
    self.ensure_input(device, queue, pixmap, InputKey::Image(pixmap.id()))
  }

  pub(super) fn upload_capture(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    id: u64,
    pixels: &Ready,
  ) -> wgpu::TextureView {
    // Replacing the previous upload prevents live frames piling up in the cache.
    self.ensure_input(device, queue, pixels, InputKey::Capture(id))
  }

  pub(super) fn forget_captures(&mut self, gone: &[u64]) {
    for &id in gone {
      self.inputs.remove(&InputKey::Capture(id));
    }
  }

  pub(super) fn supports_size((width, height): (u32, u32)) -> bool {
    width != 0
      && height != 0
      && width <= MAX_SHADER_SIDE
      && height <= MAX_SHADER_SIDE
      && u64::from(width) * u64::from(height) <= MAX_SHADER_PIXELS
  }

  /// Renders `shader` into a `(width, height)` `Rgba8Unorm` texture registered
  /// with `vello`, at a size accepted by `supports_size`. Returns its
  /// `ImageData` handle, or `None` if the WGSL failed validation.
  pub(super) fn render(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    vello: &mut vello::Renderer,
    shader: &ShaderView<'_>,
    (width, height): (u32, u32),
    [input0, input1]: [Option<&wgpu::TextureView>; 2],
  ) -> Option<ImageData> {
    let hash = hash_wgsl(shader.wgsl);
    if !self.pipelines.contains_key(&hash) {
      if self.pipelines.len() >= MAX_PIPELINES {
        self.pipelines.clear();
      }
      let compiled = {
        let shared = ensure_shared(&mut self.shared, device, queue);
        compile_pipeline(device, &shared.pipeline_layout, shader.wgsl)
      };
      self.pipelines.insert(hash, compiled);
    }
    let Ok(pipeline) = self.pipelines.get(&hash)? else {
      return None;
    };

    ensure_shared(&mut self.shared, device, queue);

    let frame = self.frame;
    let needs_alloc = self
      .targets
      .get(&shader.id)
      .is_none_or(|t| t.width != width || t.height != height);
    if needs_alloc {
      if let Some(old) = self.targets.remove(&shader.id) {
        vello.unregister_texture(old.image);
      }
      let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("crabshell-shader-target"),
        size: wgpu::Extent3d {
          width,
          height,
          depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
      });
      let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
      let image = vello.register_texture(texture.clone());
      let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("crabshell-shader-uniforms"),
        size: UNIFORM_BYTES as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
      });
      self.targets.insert(
        shader.id,
        ShaderTarget {
          width,
          height,
          _texture: texture,
          view,
          image,
          uniform,
          used: frame,
        },
      );
    }

    let target = self.targets.get_mut(&shader.id)?;
    target.used = frame;
    let uniform_bytes = pack_uniforms(shader, width, height);
    queue.write_buffer(&target.uniform, 0, &uniform_bytes);

    let shared = self
      .shared
      .as_ref()
      .expect("shared resources initialized above");
    let view0 = input0.unwrap_or(&shared.fallback_view);
    let view1 = input1.unwrap_or(&shared.fallback_view);

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("crabshell-shader-bg"),
      layout: &shared.bind_layout,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: target.uniform.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: wgpu::BindingResource::TextureView(view0),
        },
        wgpu::BindGroupEntry {
          binding: 2,
          resource: wgpu::BindingResource::TextureView(view1),
        },
        wgpu::BindGroupEntry {
          binding: 3,
          resource: wgpu::BindingResource::Sampler(&shared.sampler),
        },
      ],
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
      label: Some("crabshell-shader-encoder"),
    });
    {
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("crabshell-shader-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view: &target.view,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
      });
      pass.set_pipeline(pipeline);
      pass.set_bind_group(0, &bind_group, &[]);
      pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
    vello.mark_override_image_dirty(&target.image);
    Some(target.image.clone())
  }

  /// Renders `sub_scene` into an offscreen `(src_w, src_h)` texture and warps
  /// it via inverse homography `inv` into a `(dst_w, dst_h)` texture registered
  /// with `vello`.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn render_projective(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    vello: &mut vello::Renderer,
    path: &str,
    sub_scene: &mut Scene,
    (src_w, src_h): (u32, u32),
    (dst_w, dst_h): (u32, u32),
    origins: [f32; 4],
    (scale, layer_scale, opacity): (f32, f32, f32),
    inv: Projective,
  ) -> Option<ImageData> {
    let fits = |w: u32, h: u32| {
      w > 0
        && h > 0
        && w <= MAX_SHADER_SIDE
        && h <= MAX_SHADER_SIDE
        && u64::from(w) * u64::from(h) <= MAX_SHADER_PIXELS
    };
    if !fits(src_w, src_h) || !fits(dst_w, dst_h) {
      return None;
    }
    let key = hash_wgsl(path);
    let frame = self.frame;
    let needs_alloc = self.proj_targets.get(&key).is_none_or(|t| {
      src_w > t.src_size.0 || src_h > t.src_size.1 || dst_w > t.dst_size.0 || dst_h > t.dst_size.1
    });
    if needs_alloc {
      let prev = self.proj_targets.remove(&key);
      let (prev_src, prev_dst) = match prev {
        Some(old) => {
          let sizes = (old.src_size, old.dst_size);
          vello.unregister_texture(old.dst_image);
          sizes
        }
        None => ((0, 0), (0, 0)),
      };
      let grow = |need: (u32, u32), prev: (u32, u32)| -> (u32, u32) {
        let w = need.0.max(prev.0).next_multiple_of(64).min(MAX_SHADER_SIDE);
        let h = need.1.max(prev.1).next_multiple_of(64).min(MAX_SHADER_SIDE);
        if u64::from(w) * u64::from(h) <= MAX_SHADER_PIXELS {
          (w, h)
        } else {
          need
        }
      };
      let (alloc_src_w, alloc_src_h) = grow((src_w, src_h), prev_src);
      let (alloc_dst_w, alloc_dst_h) = grow((dst_w, dst_h), prev_dst);
      let src_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("crabshell-proj-src"),
        size: wgpu::Extent3d {
          width: alloc_src_w,
          height: alloc_src_h,
          depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
      });
      let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());
      let dst_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("crabshell-proj-dst"),
        size: wgpu::Extent3d {
          width: alloc_dst_w,
          height: alloc_dst_h,
          depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
      });
      let dst_view = dst_tex.create_view(&wgpu::TextureViewDescriptor::default());
      let dst_image = vello.register_texture(dst_tex.clone());
      let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("crabshell-proj-uniforms"),
        size: PROJ_UNIFORM_BYTES as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
      });
      self.proj_targets.insert(
        key,
        ProjectiveTarget {
          src_size: (alloc_src_w, alloc_src_h),
          _src_tex: src_tex,
          src_view,
          dst_size: (alloc_dst_w, alloc_dst_h),
          _dst_tex: dst_tex,
          dst_view,
          dst_image,
          uniform,
          used: frame,
        },
      );
    }

    let proj_pipe = self.proj_pipeline.get_or_insert_with(|| {
      let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("crabshell-proj-bgl"),
        entries: &[
          wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
              ty: wgpu::BufferBindingType::Uniform,
              has_dynamic_offset: false,
              min_binding_size: wgpu::BufferSize::new(PROJ_UNIFORM_BYTES as u64),
            },
            count: None,
          },
          wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
              sample_type: wgpu::TextureSampleType::Float { filterable: false },
              view_dimension: wgpu::TextureViewDimension::D2,
              multisampled: false,
            },
            count: None,
          },
        ],
      });
      let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("crabshell-proj-pl"),
        bind_group_layouts: &[Some(&bind_layout)],
        immediate_size: 0,
      });
      let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("crabshell-proj-shader"),
        source: wgpu::ShaderSource::Wgsl(PROJECTIVE_WGSL.into()),
      });
      let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("crabshell-proj-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
          module: &module,
          entry_point: Some("vs_main"),
          compilation_options: Default::default(),
          buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
          module: &module,
          entry_point: Some("fs_main"),
          compilation_options: Default::default(),
          targets: &[Some(wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8Unorm,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
          })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
      });
      ProjectivePipeline {
        bind_layout,
        pipeline,
      }
    });

    let target = self.proj_targets.get_mut(&key)?;
    target.used = frame;
    preserve_image_atlas(sub_scene);
    if let Err(error) = vello.render_to_texture(
      device,
      queue,
      sub_scene,
      &target.src_view,
      &RenderParams {
        base_color: PenikoColor::TRANSPARENT,
        width: src_w,
        height: src_h,
        antialiasing_method: AaConfig::Area,
      },
    ) {
      tracing::warn!(%error, "vello projective subtree render failed");
      return None;
    }

    let m = inv.m;
    let floats: [f32; 24] = [
      m[0][0],
      m[0][1],
      m[0][2],
      0.0,
      m[1][0],
      m[1][1],
      m[1][2],
      0.0,
      m[2][0],
      m[2][1],
      m[2][2],
      0.0,
      origins[0],
      origins[1],
      origins[2],
      origins[3],
      scale,
      layer_scale,
      opacity,
      0.0,
      src_w as f32,
      src_h as f32,
      dst_w as f32,
      dst_h as f32,
    ];
    let mut bytes = [0u8; PROJ_UNIFORM_BYTES];
    for (slot, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(floats) {
      *slot = value.to_le_bytes();
    }
    queue.write_buffer(&target.uniform, 0, &bytes);

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("crabshell-proj-bg"),
      layout: &proj_pipe.bind_layout,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: target.uniform.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: wgpu::BindingResource::TextureView(&target.src_view),
        },
      ],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
      label: Some("crabshell-proj-encoder"),
    });
    {
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("crabshell-proj-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view: &target.dst_view,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
      });
      pass.set_pipeline(&proj_pipe.pipeline);
      pass.set_bind_group(0, &bind_group, &[]);
      pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
    vello.mark_override_image_dirty(&target.dst_image);
    Some(target.dst_image.clone())
  }

  /// Renders `sub_scene`, the subtree at `path` over a `(width, height)`
  /// area, offscreen and casts `cast` from its alpha: spread across then
  /// down when it has a spread, blurred across then down, then tinted.
  /// Returns the shadow over the same area, registered with `vello`, or
  /// `None` when the area is too large or Vello fails.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn render_shadow(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    vello: &mut vello::Renderer,
    path: &str,
    sub_scene: &mut Scene,
    (width, height): (u32, u32),
    cast: &ShadowCast,
  ) -> Option<ImageData> {
    if !Self::supports_size((width, height)) {
      return None;
    }
    let passes = shadow_passes(cast)?;
    let key = hash_wgsl(path);
    let frame = self.frame;
    if self
      .shadow_targets
      .get(&key)
      .is_none_or(|t| width > t.size.0 || height > t.size.1)
    {
      if let Some(old) = self.shadow_targets.remove(&key) {
        vello.unregister_texture(old.image);
      }
      let grown = (
        width.next_multiple_of(64).min(MAX_SHADER_SIDE),
        height.next_multiple_of(64).min(MAX_SHADER_SIDE),
      );
      let size = if Self::supports_size(grown) {
        grown
      } else {
        (width, height)
      };
      let texture = |usage| {
        device.create_texture(&wgpu::TextureDescriptor {
          label: Some("crabshell-shadow"),
          size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
          },
          mip_level_count: 1,
          sample_count: 1,
          dimension: wgpu::TextureDimension::D2,
          format: wgpu::TextureFormat::Rgba8Unorm,
          usage,
          view_formats: &[],
        })
      };
      let pass = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
      let textures = [
        texture(wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING),
        texture(pass),
        texture(pass),
        texture(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC),
      ];
      let view =
        |index: usize| textures[index].create_view(&wgpu::TextureViewDescriptor::default());
      let (source, between, out) = (view(0), [view(1), view(2)], view(3));
      let image = vello.register_texture(textures[3].clone());
      let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("crabshell-shadow-uniforms"),
        size: 4 * SHADOW_SLOT,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
      });
      self.shadow_targets.insert(
        key,
        ShadowTarget {
          size,
          _textures: textures,
          source,
          between,
          out,
          image,
          uniform,
          used: frame,
        },
      );
    }
    let pipe = self
      .shadow_pipeline
      .get_or_insert_with(|| shadow_pipeline(device));
    let target = self.shadow_targets.get_mut(&key)?;
    target.used = frame;
    preserve_image_atlas(sub_scene);
    if let Err(error) = vello.render_to_texture(
      device,
      queue,
      sub_scene,
      &target.source,
      &RenderParams {
        base_color: PenikoColor::TRANSPARENT,
        width,
        height,
        antialiasing_method: AaConfig::Area,
      },
    ) {
      tracing::warn!(%error, "vello content shadow render failed");
      return None;
    }

    let last = passes.len() - 1;
    let color = cast.color;
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
      label: Some("crabshell-shadow-encoder"),
    });
    for (index, ([x, y], radius, sigma, kind)) in passes.into_iter().enumerate() {
      let (dx, dy) = if index == 0 { cast.offset } else { (0.0, 0.0) };
      let floats: [f32; 16] = [
        x,
        y,
        dx,
        dy,
        radius,
        sigma,
        kind,
        if cast.cut_out { 1.0 } else { 0.0 },
        width as f32,
        height as f32,
        if index == last { 1.0 } else { 0.0 },
        0.0,
        f32::from(color.r) / 255.0,
        f32::from(color.g) / 255.0,
        f32::from(color.b) / 255.0,
        f32::from(color.a) / 255.0,
      ];
      let mut bytes = [0u8; SHADOW_UNIFORM_BYTES as usize];
      for (slot, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(floats) {
        *slot = value.to_le_bytes();
      }
      let offset = index as u64 * SHADOW_SLOT;
      queue.write_buffer(&target.uniform, offset, &bytes);
      let input = match index {
        0 => &target.source,
        _ => &target.between[(index - 1) % 2],
      };
      let output = match index {
        _ if index == last => &target.out,
        _ => &target.between[index % 2],
      };
      let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("crabshell-shadow-bg"),
        layout: &pipe.bind_layout,
        entries: &[
          wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
              buffer: &target.uniform,
              offset,
              size: wgpu::BufferSize::new(SHADOW_UNIFORM_BYTES),
            }),
          },
          wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::TextureView(input),
          },
          wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::TextureView(&target.source),
          },
        ],
      });
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("crabshell-shadow-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view: output,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
      });
      pass.set_pipeline(&pipe.pipeline);
      pass.set_bind_group(0, &bind_group, &[]);
      pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
    vello.mark_override_image_dirty(&target.image);
    Some(target.image.clone())
  }

  /// Evicts unused shader targets (unregistering them from Vello) and stale
  /// uploaded input textures.
  pub(super) fn finish_frame(&mut self, vello: &mut vello::Renderer) {
    self.drop_unused(self.frame.saturating_sub(IMAGE_RECENT), vello);
    self.frame = self.frame.wrapping_add(1);
  }

  /// Frees every target and input texture, which the next draw makes again.
  pub(super) fn trim_idle(&mut self, vello: &mut vello::Renderer) {
    self.drop_unused(u64::MAX, vello);
  }

  /// Whether it holds a target or an input texture, for tests.
  #[cfg(test)]
  pub(super) fn holds_targets(&self) -> bool {
    !(self.targets.is_empty()
      && self.proj_targets.is_empty()
      && self.shadow_targets.is_empty()
      && self.inputs.is_empty()
      && self.blurred.is_empty())
  }

  /// How many blurred boxes it holds, for tests.
  #[cfg(test)]
  pub(super) fn blurred_boxes(&self) -> usize {
    self.blurred.len()
  }

  /// Frees what no draw since `keep_since` used.
  fn drop_unused(&mut self, keep_since: u64, vello: &mut vello::Renderer) {
    let stale: Vec<u64> = self
      .targets
      .iter()
      .filter(|(_, t)| t.used < keep_since)
      .map(|(&id, _)| id)
      .collect();
    for id in stale {
      if let Some(old) = self.targets.remove(&id) {
        vello.unregister_texture(old.image);
      }
    }
    let stale_proj: Vec<u64> = self
      .proj_targets
      .iter()
      .filter(|(_, t)| t.used < keep_since)
      .map(|(&id, _)| id)
      .collect();
    for id in stale_proj {
      if let Some(old) = self.proj_targets.remove(&id) {
        vello.unregister_texture(old.dst_image);
      }
    }
    let stale_shadows: Vec<u64> = self
      .shadow_targets
      .iter()
      .filter(|(_, t)| t.used < keep_since)
      .map(|(&id, _)| id)
      .collect();
    for id in stale_shadows {
      if let Some(old) = self.shadow_targets.remove(&id) {
        vello.unregister_texture(old.image);
      }
    }
    self.inputs.retain(|_, tex| tex.used >= keep_since);
    let keep_since = keep_since.max(self.frame.saturating_sub(BLURRED_RECENT));
    self.blurred.retain(|_, blurred| blurred.used >= keep_since);
  }

  /// The blurred box `at` names and where it goes, drawn unless a recent
  /// frame drew it.
  pub(super) fn blurred_box(&mut self, at: BlurredAt) -> Option<(&Ready, (f64, f64))> {
    let BlurredAt { key, by } = at;
    let blurred = self.blurred.entry(key).or_insert_with_key(|key| Blurred {
      picture: key
        .draw()
        .map(|(pixmap, x, y)| (Ready::from(pixmap), (f64::from(x), f64::from(y)))),
      used: 0,
    });
    blurred.used = self.frame;
    let (picture, (x, y)) = blurred.picture.as_ref()?;
    Some((picture, (x + by.0, y + by.1)))
  }

  /// Uploads `pixmap` (unpremultiplied to straight RGBA) into a cached `wgpu`
  /// texture for sampling in WGSL.
  fn ensure_input(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pixmap: &Ready,
    key: InputKey,
  ) -> wgpu::TextureView {
    let data = pixmap.data();
    let frame = self.frame;
    if let Some(entry) = self.inputs.get_mut(&key)
      && entry.picture == pixmap.id()
    {
      entry.used = frame;
      return entry.view.clone();
    }
    if self.inputs.len() >= MAX_INPUT_TEXTURES && !self.inputs.contains_key(&key) {
      self.inputs.clear();
    }
    let width = pixmap.width();
    let height = pixmap.height();
    let straight = unpremultiply(data);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("crabshell-shader-input"),
      size: wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format: wgpu::TextureFormat::Rgba8Unorm,
      usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
      view_formats: &[],
    });
    queue.write_texture(
      wgpu::TexelCopyTextureInfo {
        texture: &texture,
        mip_level: 0,
        origin: wgpu::Origin3d::ZERO,
        aspect: wgpu::TextureAspect::All,
      },
      &straight,
      wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(width * 4),
        rows_per_image: Some(height),
      },
      wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
      },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    self.inputs.insert(
      key,
      InputTexture {
        _texture: texture,
        view: view.clone(),
        used: frame,
        picture: pixmap.id(),
      },
    );
    view
  }
}

fn ensure_shared<'a>(
  slot: &'a mut Option<SharedResources>,
  device: &wgpu::Device,
  queue: &wgpu::Queue,
) -> &'a SharedResources {
  slot.get_or_insert_with(|| {
    let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("crabshell-shader-bgl"),
      entries: &[
        wgpu::BindGroupLayoutEntry {
          binding: 0,
          visibility: wgpu::ShaderStages::FRAGMENT,
          ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(UNIFORM_BYTES as u64),
          },
          count: None,
        },
        wgpu::BindGroupLayoutEntry {
          binding: 1,
          visibility: wgpu::ShaderStages::FRAGMENT,
          ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
          },
          count: None,
        },
        wgpu::BindGroupLayoutEntry {
          binding: 2,
          visibility: wgpu::ShaderStages::FRAGMENT,
          ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
          },
          count: None,
        },
        wgpu::BindGroupLayoutEntry {
          binding: 3,
          visibility: wgpu::ShaderStages::FRAGMENT,
          ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
          count: None,
        },
      ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
      label: Some("crabshell-shader-pl"),
      bind_group_layouts: &[Some(&bind_layout)],
      immediate_size: 0,
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
      label: Some("crabshell-shader-sampler"),
      address_mode_u: wgpu::AddressMode::ClampToEdge,
      address_mode_v: wgpu::AddressMode::ClampToEdge,
      mag_filter: wgpu::FilterMode::Linear,
      min_filter: wgpu::FilterMode::Linear,
      ..Default::default()
    });
    let fallback_tex = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("crabshell-shader-empty-tex"),
      size: wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format: wgpu::TextureFormat::Rgba8Unorm,
      usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
      view_formats: &[],
    });
    queue.write_texture(
      wgpu::TexelCopyTextureInfo {
        texture: &fallback_tex,
        mip_level: 0,
        origin: wgpu::Origin3d::ZERO,
        aspect: wgpu::TextureAspect::All,
      },
      &[0, 0, 0, 0],
      wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(4),
        rows_per_image: Some(1),
      },
      wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
      },
    );
    let fallback_view = fallback_tex.create_view(&wgpu::TextureViewDescriptor::default());
    SharedResources {
      bind_layout,
      pipeline_layout,
      sampler,
      _fallback_tex: fallback_tex,
      fallback_view,
    }
  })
}

/// The content shadow pipeline: a uniform slot and two unfilterable
/// textures, the pass's input and the subtree for cutting out.
fn shadow_pipeline(device: &wgpu::Device) -> ShadowPipeline {
  let texture = |binding| wgpu::BindGroupLayoutEntry {
    binding,
    visibility: wgpu::ShaderStages::FRAGMENT,
    ty: wgpu::BindingType::Texture {
      sample_type: wgpu::TextureSampleType::Float { filterable: false },
      view_dimension: wgpu::TextureViewDimension::D2,
      multisampled: false,
    },
    count: None,
  };
  let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
    label: Some("crabshell-shadow-bgl"),
    entries: &[
      wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
          ty: wgpu::BufferBindingType::Uniform,
          has_dynamic_offset: false,
          min_binding_size: wgpu::BufferSize::new(SHADOW_UNIFORM_BYTES),
        },
        count: None,
      },
      texture(1),
      texture(2),
    ],
  });
  let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
    label: Some("crabshell-shadow-pl"),
    bind_group_layouts: &[Some(&bind_layout)],
    immediate_size: 0,
  });
  let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
    label: Some("crabshell-shadow-shader"),
    source: wgpu::ShaderSource::Wgsl(SHADOW_WGSL.into()),
  });
  let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
    label: Some("crabshell-shadow-pipeline"),
    layout: Some(&pipeline_layout),
    vertex: wgpu::VertexState {
      module: &module,
      entry_point: Some("vs_main"),
      compilation_options: Default::default(),
      buffers: &[],
    },
    fragment: Some(wgpu::FragmentState {
      module: &module,
      entry_point: Some("fs_main"),
      compilation_options: Default::default(),
      targets: &[Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
      })],
    }),
    primitive: wgpu::PrimitiveState::default(),
    depth_stencil: None,
    multisample: wgpu::MultisampleState::default(),
    multiview_mask: None,
    cache: None,
  });
  ShadowPipeline {
    bind_layout,
    pipeline,
  }
}

fn compile_pipeline(
  device: &wgpu::Device,
  layout: &wgpu::PipelineLayout,
  body: &str,
) -> Result<wgpu::RenderPipeline, ()> {
  if body.len() > MAX_WGSL_BYTES {
    tracing::warn!(
      bytes = body.len(),
      limit = MAX_WGSL_BYTES,
      "ShaderEffect WGSL exceeds size limit; skipping"
    );
    return Err(());
  }
  let source = format!("{SHADER_PRELUDE}\n{body}");
  let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
  let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
    label: Some("crabshell-user-shader"),
    source: wgpu::ShaderSource::Wgsl(source.into()),
  });
  let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
    label: Some("crabshell-user-shader-pipeline"),
    layout: Some(layout),
    vertex: wgpu::VertexState {
      module: &module,
      entry_point: Some("vs_main"),
      compilation_options: Default::default(),
      buffers: &[],
    },
    fragment: Some(wgpu::FragmentState {
      module: &module,
      entry_point: Some("fs_main"),
      compilation_options: Default::default(),
      targets: &[Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
      })],
    }),
    primitive: wgpu::PrimitiveState::default(),
    depth_stencil: None,
    multisample: wgpu::MultisampleState::default(),
    multiview_mask: None,
    cache: None,
  });
  if let Some(error) = block_on(scope.pop()) {
    tracing::warn!(%error, "ShaderEffect WGSL failed validation; skipping");
    return Err(());
  }
  Ok(pipeline)
}

fn pack_uniforms(shader: &ShaderView<'_>, width: u32, height: u32) -> [u8; UNIFORM_BYTES] {
  let color = |c: Color| {
    [
      f32::from(c.r) / 255.0,
      f32::from(c.g) / 255.0,
      f32::from(c.b) / 255.0,
      f32::from(c.a) / 255.0,
    ]
  };
  let c1 = color(shader.color);
  let c2 = color(shader.color2);
  let floats: [f32; 20] = [
    width as f32,
    height as f32,
    shader.time,
    shader.progress,
    shader.params[0],
    shader.params[1],
    shader.params[2],
    shader.params[3],
    shader.params2[0],
    shader.params2[1],
    shader.params2[2],
    shader.params2[3],
    c1[0],
    c1[1],
    c1[2],
    c1[3],
    c2[0],
    c2[1],
    c2[2],
    c2[3],
  ];
  let mut bytes = [0u8; UNIFORM_BYTES];
  for (slot, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(floats) {
    *slot = value.to_le_bytes();
  }
  bytes
}

fn unpremultiply(premul: &[u8]) -> Vec<u8> {
  let mut out = Vec::with_capacity(premul.len());
  for px in premul.as_chunks::<4>().0 {
    let a = px[3];
    if a == 0 || a == 255 {
      out.extend_from_slice(px);
    } else {
      let un = |c: u8| ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8;
      out.extend_from_slice(&[un(px[0]), un(px[1]), un(px[2]), a]);
    }
  }
  out
}

fn hash_wgsl(source: &str) -> u64 {
  let mut hasher = DefaultHasher::new();
  source.hash(&mut hasher);
  hasher.finish()
}
