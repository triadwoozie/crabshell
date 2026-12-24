//! [`ShaderEffect`], a custom WGSL fragment shader widget with optional
//! texture inputs and built-in visual presets. Runs on the GPU backend
//! (`--features gpu`); falls back to its style background and children on
//! the CPU backend.

use std::hash::Hash;
use std::time::Duration;

use crabshell_reactive::Memo;

use crate::cx::Cx;
use crate::geometry::Rect;
use crate::keyed;
use crate::prop::{IntoProp, Prop};
use crate::screencopy::{CaptureFrame, CaptureNode};
use crate::style::Color;
use crate::tree::{Change, NodeId, NodeKind, Tree, replace};
use crate::widgets::{
  Child, Common, Element, ElementKind, IconSource, Widget, container_methods, describe,
  style_method,
};

/// Built-in liquid glass shader: subtle edge refraction, fresnel rim and
/// diagonal highlight over an optional `tex0` backdrop or translucent tint.
const LIQUID_GLASS_WGSL: &str = r#"
fn shade(uv: vec2<f32>) -> vec4<f32> {
  let refract_amt = u.params.x;
  let fresnel_amt = u.params.y;
  let sheen_amt = u.params.z;
  let centered = uv * 2.0 - vec2<f32>(1.0);
  let edge = length(centered);
  let dir = select(vec2<f32>(0.0), normalize(centered), edge > 0.001);
  let offset = dir * refract_amt * edge * edge;
  let dims = textureDimensions(tex0);
  var base = u.color;
  if (dims.x > 1u || dims.y > 1u) {
    let r = textureSample(tex0, samp, clamp(uv + offset * 1.15, vec2<f32>(0.0), vec2<f32>(1.0))).r;
    let g = textureSample(tex0, samp, clamp(uv + offset, vec2<f32>(0.0), vec2<f32>(1.0))).g;
    let b = textureSample(tex0, samp, clamp(uv + offset * 0.85, vec2<f32>(0.0), vec2<f32>(1.0))).b;
    let a = textureSample(tex0, samp, uv).a;
    let refracted = vec3<f32>(r, g, b);
    let tint = mix(refracted, u.color.rgb, u.color.a);
    base = vec4<f32>(tint, max(a, u.color.a));
  }
  let rim = pow(clamp(edge, 0.0, 1.0), 3.0) * fresnel_amt;
  let diag = clamp(1.0 - abs((uv.x * 0.7 + uv.y) - 0.55) * 3.0, 0.0, 1.0);
  let sheen = diag * diag * sheen_amt;
  let top_edge = pow(clamp(1.0 - uv.y * 6.0, 0.0, 1.0), 2.0) * fresnel_amt * 0.7;
  let highlight = rim + sheen + top_edge;
  let rgb = clamp(base.rgb + vec3<f32>(highlight), vec3<f32>(0.0), vec3<f32>(1.0));
  let alpha = clamp(base.a + highlight * 0.5, 0.0, 1.0);
  return vec4<f32>(rgb, alpha);
}
"#;

/// Built-in expanding circular ink ripple driven by `progress` (0..1).
const INK_RIPPLE_WGSL: &str = r#"
fn shade(uv: vec2<f32>) -> vec4<f32> {
  let p = clamp(u.progress, 0.0, 1.0);
  if (p <= 0.0 || p >= 1.0) {
    return vec4<f32>(0.0);
  }
  let origin = u.params.xy;
  let band = max(u.params.z, 0.02);
  let aspect = u.resolution.x / max(u.resolution.y, 1.0);
  let delta = vec2<f32>((uv.x - origin.x) * aspect, uv.y - origin.y);
  let dist = length(delta);
  let max_r = length(vec2<f32>(aspect, 1.0));
  let radius = p * max_r;
  let fill = smoothstep(radius + band, radius - band, dist);
  let ring = exp(-pow((dist - radius) / band, 2.0)) * 0.45;
  let fade = (1.0 - p) * (1.0 - p * 0.4);
  let alpha = clamp((fill * 0.65 + ring) * fade * u.color.a, 0.0, 1.0);
  return vec4<f32>(u.color.rgb, alpha);
}
"#;

/// Built-in brushed metallic sheen sweeping across the surface.
const METALLIC_SHEEN_WGSL: &str = r#"
fn shade(uv: vec2<f32>) -> vec4<f32> {
  let angle = u.params.x;
  let width = max(u.params.y, 0.05);
  let intensity = u.params.z;
  let sweep = fract(u.progress + u.time * 0.35) * 2.4 - 0.7;
  let dir = vec2<f32>(cos(angle), sin(angle));
  let proj = dot(uv - vec2<f32>(0.5), dir) + 0.5;
  let band = exp(-pow((proj - sweep) / width, 2.0));
  let brush = 0.94 + 0.06 * sin(uv.y * u.resolution.y * 1.5);
  let rgb = mix(u.color.rgb * brush, u.color2.rgb, clamp(band * intensity, 0.0, 1.0));
  let alpha = clamp(max(u.color.a, band * intensity * u.color2.a), 0.0, 1.0);
  return vec4<f32>(rgb, alpha);
}
"#;

/// Built-in soft phosphor CRT/OLED scanline and bloom glow.
const PHOSPHOR_GLOW_WGSL: &str = r#"
fn shade(uv: vec2<f32>) -> vec4<f32> {
  let scan_amt = u.params.x;
  let glow_amt = u.params.y;
  let flicker_amt = u.params.z;
  let scan = 1.0 - scan_amt * (0.5 + 0.5 * sin(uv.y * u.resolution.y * 3.14159265));
  let centered = uv * 2.0 - vec2<f32>(1.0);
  let glow = exp(-dot(centered, centered) * max(glow_amt, 0.25));
  let flicker = 1.0 + flicker_amt * sin(u.time * 24.0);
  let rgb = mix(u.color2.rgb, u.color.rgb * glow * flicker, 0.75) * scan;
  let alpha = clamp(max(u.color2.a, glow * u.color.a), 0.0, 1.0);
  return vec4<f32>(rgb, alpha);
}
"#;

/// Built-in 8-band audio ribbon driven by `params` (bands 0..3) and `params2` (bands 4..7).
const AUDIO_RIBBON_WGSL: &str = r#"
fn band_at(idx: f32) -> f32 {
  let i = clamp(i32(idx), 0, 7);
  switch i {
    case 0: { return u.params.x; }
    case 1: { return u.params.y; }
    case 2: { return u.params.z; }
    case 3: { return u.params.w; }
    case 4: { return u.params2.x; }
    case 5: { return u.params2.y; }
    case 6: { return u.params2.z; }
    default: { return u.params2.w; }
  }
}

fn shade(uv: vec2<f32>) -> vec4<f32> {
  let pos = clamp(uv.x, 0.0, 1.0) * 7.0;
  let lo = floor(pos);
  let hi = min(lo + 1.0, 7.0);
  let frac = smoothstep(0.0, 1.0, pos - lo);
  let amp = clamp(mix(band_at(lo), band_at(hi), frac), 0.02, 1.0);
  let wave = 0.5 + sin(uv.x * 9.0 + u.time * 2.5) * 0.38 * amp;
  let dist = abs(uv.y - wave);
  let core = exp(-dist * dist * 160.0);
  let halo = exp(-dist * 10.0) * 0.45 * amp;
  let grad = mix(u.color.rgb, u.color2.rgb, uv.x);
  let intensity = clamp(core + halo, 0.0, 1.0);
  let alpha = clamp(intensity * max(u.color.a, u.color2.a), 0.0, 1.0);
  return vec4<f32>(grad * (0.65 + 0.35 * core), alpha);
}
"#;

pub(crate) struct ShaderProps {
  pub(crate) wgsl: Prop<String>,
  pub(crate) time: Option<Prop<f32>>,
  pub(crate) progress: Option<Prop<f32>>,
  pub(crate) params: Option<Prop<[f32; 4]>>,
  pub(crate) params2: Option<Prop<[f32; 4]>>,
  pub(crate) color: Option<Prop<Color>>,
  pub(crate) color2: Option<Prop<Color>>,
  pub(crate) image: Option<Prop<Option<IconSource>>>,
  pub(crate) image2: Option<Prop<Option<IconSource>>>,
  pub(crate) capture: Option<Prop<Option<CaptureFrame>>>,
  pub(crate) capture_crop: Option<Prop<Option<Rect>>>,
}

/// Stored state of a [`ShaderEffect`] node in the UI tree.
pub(crate) struct ShaderNode {
  pub(crate) wgsl: String,
  pub(crate) time: f32,
  pub(crate) progress: f32,
  pub(crate) params: [f32; 4],
  pub(crate) params2: [f32; 4],
  pub(crate) color: Color,
  pub(crate) color2: Color,
  pub(crate) image: Option<IconSource>,
  pub(crate) image2: Option<IconSource>,
  pub(crate) capture: Option<Box<CaptureNode>>,
}

impl Default for ShaderNode {
  fn default() -> Self {
    ShaderNode {
      wgsl: String::new(),
      time: 0.0,
      progress: 0.0,
      params: [0.0; 4],
      params2: [0.0; 4],
      color: Color::rgba(0, 0, 0, 0),
      color2: Color::rgba(0, 0, 0, 0),
      image: None,
      image2: None,
      capture: None,
    }
  }
}

/// Runs a custom WGSL fragment shader over its box and draws its children
/// on top.
///
/// The shader defines `fn shade(uv: vec2<f32>) -> vec4<f32>`, where `uv`
/// runs from `(0, 0)` at top-left to `(1, 1)` at bottom-right. Uniforms are
/// exposed in `u` (`resolution`, `time`, `progress`, `params`, `params2`,
/// `color`, `color2`) and optional textures in `tex0`, `tex1` with sampler
/// `samp`.
///
/// `ShaderEffect` never ticks on its own: bind [`time`](Self::time) or
/// [`progress`](Self::progress) to `cx.animate` or `cx.frames` only when
/// motion is active so idle windows stay asleep. Runs on the GPU backend
/// (`--features gpu`); on the CPU backend it logs once and renders its
/// style background and children.
///
/// An animated shader redraws its box every frame. A full-screen 1080p
/// shader animated at 20 to 30 fps took about 16% of a CPU core on an
/// RTX 3080 Ti, on top of the GPU backend's memory. Animate small areas, and
/// use a still picture for a wallpaper.
pub struct ShaderEffect {
  props: ShaderProps,
  children: Vec<Child>,
  common: Common,
}

impl ShaderEffect {
  /// A custom WGSL fragment shader defining `fn shade(uv: vec2<f32>) -> vec4<f32>`.
  pub fn new(wgsl: impl IntoProp<String>) -> ShaderEffect {
    ShaderEffect {
      props: ShaderProps {
        wgsl: wgsl.into_prop(),
        time: None,
        progress: None,
        params: None,
        params2: None,
        color: None,
        color2: None,
        image: None,
        image2: None,
        capture: None,
        capture_crop: None,
      },
      children: Vec::new(),
      common: Common::default(),
    }
  }

  /// Built-in liquid glass effect with subtle refraction, fresnel edge
  /// highlight and diagonal sheen. Bind an optional backdrop with
  /// [`image`](Self::image) or [`capture`](Self::capture) and tint with
  /// [`color`](Self::color).
  pub fn liquid_glass() -> ShaderEffect {
    ShaderEffect::new(LIQUID_GLASS_WGSL)
      .params([0.02, 0.45, 0.22, 0.0])
      .color(Color::rgba(255, 255, 255, 42))
  }

  /// Built-in expanding circular ink ripple driven by [`progress`](Self::progress)
  /// (`0.0..=1.0`), centered at `params.xy` (default `[0.5, 0.5, 0.14, 0.0]`).
  pub fn ink_ripple() -> ShaderEffect {
    ShaderEffect::new(INK_RIPPLE_WGSL)
      .params([0.5, 0.5, 0.14, 0.0])
      .color(Color::rgba(255, 255, 255, 160))
  }

  /// Built-in diagonal brushed metallic sheen sweep driven by
  /// [`progress`](Self::progress) or [`time`](Self::time).
  pub fn metallic_sheen() -> ShaderEffect {
    ShaderEffect::new(METALLIC_SHEEN_WGSL)
      .params([0.6, 0.22, 0.55, 0.0])
      .color(Color::rgba(45, 50, 62, 230))
      .color2(Color::rgba(255, 255, 255, 240))
  }

  /// Built-in CRT/OLED phosphor glow and scanline overlay.
  pub fn phosphor_glow() -> ShaderEffect {
    ShaderEffect::new(PHOSPHOR_GLOW_WGSL)
      .params([0.25, 1.4, 0.03, 0.0])
      .color(Color::rgba(110, 240, 175, 220))
      .color2(Color::rgba(14, 24, 20, 210))
  }

  /// Built-in 8-band reactive audio ribbon driven by [`params`](Self::params)
  /// (bands 0..3) and [`params2`](Self::params2) (bands 4..7).
  pub fn audio_ribbon() -> ShaderEffect {
    ShaderEffect::new(AUDIO_RIBBON_WGSL)
      .params([0.25, 0.5, 0.75, 0.45])
      .params2([0.6, 0.8, 0.4, 0.2])
      .color(Color::rgba(90, 210, 255, 235))
      .color2(Color::rgba(195, 120, 255, 235))
  }

  /// Time uniform `u.time`, in seconds. Never ticks automatically.
  pub fn time(mut self, time: impl IntoProp<f32>) -> ShaderEffect {
    self.props.time = Some(time.into_prop());
    self
  }

  /// Progress uniform `u.progress` (typically `0.0..=1.0`).
  pub fn progress(mut self, progress: impl IntoProp<f32>) -> ShaderEffect {
    self.props.progress = Some(progress.into_prop());
    self
  }

  /// First 4-float parameter uniform `u.params`.
  pub fn params(mut self, params: impl IntoProp<[f32; 4]>) -> ShaderEffect {
    self.props.params = Some(params.into_prop());
    self
  }

  /// Second 4-float parameter uniform `u.params2`.
  pub fn params2(mut self, params2: impl IntoProp<[f32; 4]>) -> ShaderEffect {
    self.props.params2 = Some(params2.into_prop());
    self
  }

  /// Primary tint color uniform `u.color` (normalized `0.0..=1.0` RGBA).
  pub fn color(mut self, color: impl IntoProp<Color>) -> ShaderEffect {
    self.props.color = Some(color.into_prop());
    self
  }

  /// Secondary tint color uniform `u.color2` (normalized `0.0..=1.0` RGBA).
  pub fn color2(mut self, color2: impl IntoProp<Color>) -> ShaderEffect {
    self.props.color2 = Some(color2.into_prop());
    self
  }

  /// Optional image bound to `tex0` in WGSL, in any format an `Image` shows,
  /// stretched to the box.
  pub fn image(mut self, source: impl IntoProp<Option<IconSource>>) -> ShaderEffect {
    self.props.image = Some(source.into_prop());
    self
  }

  /// Optional second image bound to `tex1` in WGSL.
  pub fn image2(mut self, source: impl IntoProp<Option<IconSource>>) -> ShaderEffect {
    self.props.image2 = Some(source.into_prop());
    self
  }

  /// Binds a captured frame to `tex0`. [`image`](Self::image) supplies
  /// `tex0` while the capture has no drawable pixels. The shader reads
  /// frames supplied by the config and never requests screencopy itself.
  ///
  /// Bind `move || capture.frame()` to a handle made by
  /// [`Cx::capture`]. The compositor must offer output or toplevel
  /// capture, and an output frame can include the shader's own window.
  pub fn capture(mut self, frame: impl IntoProp<Option<CaptureFrame>>) -> ShaderEffect {
    self.props.capture = Some(frame.into_prop());
    self
  }

  /// The part of [`capture`](Self::capture) sampled by `tex0`, in the
  /// source's logical pixels. The rectangle is clipped to the frame and
  /// stretched to the shader box. `None` uses the whole frame.
  pub fn capture_crop(mut self, rect: impl IntoProp<Option<Rect>>) -> ShaderEffect {
    self.props.capture_crop = Some(rect.into_prop());
    self
  }

  container_methods!();
  style_method!();
}

impl Widget for ShaderEffect {
  fn into_element(self: Box<Self>) -> Element {
    Element {
      name: "ShaderEffect",
      common: self.common,
      kind: ElementKind::Shader(Box::new(self.props)),
      children: describe(self.children),
    }
  }
}

fn clean_f32(v: f32) -> f32 {
  if v.is_finite() { v } else { 0.0 }
}

fn clean_vec4(v: [f32; 4]) -> [f32; 4] {
  [
    clean_f32(v[0]),
    clean_f32(v[1]),
    clean_f32(v[2]),
    clean_f32(v[3]),
  ]
}

impl Tree {
  pub(crate) fn bind_shader(&mut self, id: NodeId, props: ShaderProps) {
    self.bind(id, props.wgsl, "wgsl", |tree, id, value| {
      tree.update_shader(id, |shader| {
        if shader.wgsl == value {
          return false;
        }
        shader.wgsl = value;
        true
      });
    });
    self.bind_opt(id, props.time, "time", |tree, id, value| {
      let value = clean_f32(value);
      tree.update_shader(id, |shader| {
        if shader.time.to_bits() == value.to_bits() {
          return false;
        }
        shader.time = value;
        true
      });
    });
    self.bind_opt(id, props.progress, "progress", |tree, id, value| {
      let value = clean_f32(value);
      tree.update_shader(id, |shader| {
        if shader.progress.to_bits() == value.to_bits() {
          return false;
        }
        shader.progress = value;
        true
      });
    });
    self.bind_opt(id, props.params, "params", |tree, id, value| {
      let value = clean_vec4(value);
      tree.update_shader(id, |shader| {
        if shader.params == value {
          return false;
        }
        shader.params = value;
        true
      });
    });
    self.bind_opt(id, props.params2, "params2", |tree, id, value| {
      let value = clean_vec4(value);
      tree.update_shader(id, |shader| {
        if shader.params2 == value {
          return false;
        }
        shader.params2 = value;
        true
      });
    });
    self.bind_opt(id, props.color, "color", |tree, id, value| {
      tree.update_shader(id, |shader| {
        if shader.color == value {
          return false;
        }
        shader.color = value;
        true
      });
    });
    self.bind_opt(id, props.color2, "color2", |tree, id, value| {
      tree.update_shader(id, |shader| {
        if shader.color2 == value {
          return false;
        }
        shader.color2 = value;
        true
      });
    });
    self.bind_opt(id, props.image, "image", |tree, id, value| {
      tree.update_shader(id, |shader| {
        if shader.image == value {
          return false;
        }
        shader.image = value;
        true
      });
    });
    self.bind_opt(id, props.image2, "image2", |tree, id, value| {
      tree.update_shader(id, |shader| {
        if shader.image2 == value {
          return false;
        }
        shader.image2 = value;
        true
      });
    });
    if props.capture.is_some() {
      self.update_shader(id, |shader| {
        shader.capture = Some(Box::new(CaptureNode::new()));
        false
      });
      self.bind_opt(id, props.capture, "capture", |tree, id, value| {
        tree.update_shader(id, |shader| {
          shader
            .capture
            .as_mut()
            .is_some_and(|capture| capture.show(value))
        });
      });
      self.bind_opt(id, props.capture_crop, "capture_crop", |tree, id, value| {
        tree.update_shader(id, |shader| {
          shader.capture.as_mut().is_some_and(|capture| {
            replace(&mut capture.crop, value) != Change::None && capture.frame.is_some()
          })
        });
      });
    }
  }

  fn update_shader(&mut self, id: NodeId, f: impl FnOnce(&mut ShaderNode) -> bool) {
    self.update(id, |node| match &mut node.kind {
      NodeKind::Shader(shader) => {
        if f(shader) {
          Change::Paint
        } else {
          Change::None
        }
      }
      _ => Change::None,
    });
  }
}
