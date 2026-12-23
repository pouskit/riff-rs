// Single-pass fullscreen shader for the 320x180 immersive album background:
// GPU ContentFit::Cover, 1000 ms crossfade, linear brightness, and native screen-space triangular dither.
struct Uniforms {
  fallback: vec4<f32>,
  // width, height (physical px), tex_aspect (320 / 180), is_srgb (0.0 or 1.0)
  area: vec4<f32>,
  // mix_t, brightness, has_from, has_to
  params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var tex_from: texture_2d<f32>;
@group(0) @binding(2) var tex_to: texture_2d<f32>;
@group(0) @binding(3) var tex_sampler: sampler;

struct VertexOut {
  @builtin(position) position: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) index: u32) -> VertexOut {
  let x = f32((index << 1u) & 2u);
  let y = f32(index & 2u);
  var out: VertexOut;
  out.position = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
  out.uv = vec2<f32>(x, y);
  return out;
}

fn cover_uv(uv: vec2<f32>, size: vec2<f32>, tex_aspect: f32) -> vec2<f32> {
  let view_aspect = size.x / max(size.y, 1.0);
  if (view_aspect > tex_aspect) {
    let scale_y = tex_aspect / max(view_aspect, 1e-4);
    return vec2<f32>(uv.x, (uv.y - 0.5) * scale_y + 0.5);
  } else {
    let scale_x = view_aspect / max(tex_aspect, 1e-4);
    return vec2<f32>((uv.x - 0.5) * scale_x + 0.5, uv.y);
  }
}

fn ign(pixel: vec2<f32>) -> f32 {
  let magic = vec3<f32>(0.06711056, 0.00583715, 52.9829189);
  return fract(magic.z * fract(dot(pixel, magic.xy)));
}

fn srgb_to_linear_channel(c: f32) -> f32 {
  let clamped = clamp(c, 0.0, 1.0);
  return select(
    clamped / 12.92,
    pow((clamped + 0.055) / 1.055, 2.4),
    clamped > 0.04045
  );
}

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
  return vec3<f32>(
    srgb_to_linear_channel(rgb.r),
    srgb_to_linear_channel(rgb.g),
    srgb_to_linear_channel(rgb.b)
  );
}

@fragment
fn fs(in: VertexOut) -> @location(0) vec4<f32> {
  let uv = cover_uv(in.uv, uniforms.area.xy, uniforms.area.z);
  let mix_t = clamp(uniforms.params.x, 0.0, 1.0);
  let brightness = uniforms.params.y;

  var from_col = uniforms.fallback.rgb;
  if (uniforms.params.z > 0.5 && mix_t < 1.0) {
    from_col = textureSampleLevel(tex_from, tex_sampler, uv, 0.0).rgb * brightness;
  }

  var to_col = uniforms.fallback.rgb;
  if (uniforms.params.w > 0.5 && mix_t > 0.0) {
    to_col = textureSampleLevel(tex_to, tex_sampler, uv, 0.0).rgb * brightness;
  }

  var color = mix(from_col, to_col, mix_t);

  // Triangular Interleaved Gradient Noise dither in sRGB space (~±0.75 LSB).
  let n1 = ign(in.position.xy);
  let n2 = ign(in.position.xy + vec2<f32>(17.0, 59.0));
  let tri = (n1 + n2 - 1.0) * (0.75 / 255.0);
  color = clamp(color + vec3<f32>(tri), vec3<f32>(0.0), vec3<f32>(1.0));

  if (uniforms.area.w > 0.5) {
    color = srgb_to_linear(color);
  }
  return vec4<f32>(color, 1.0);
}
