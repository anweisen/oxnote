// Lifted highlighter ink (lift.wgsl) on see-through pictures over the bare page.
@group(1) @binding(0) var page: texture_2d<f32>;
@group(1) @binding(1) var layer: texture_2d<f32>;
@group(1) @binding(2) var lifted: texture_2d<f32>;
@group(2) @binding(0) var tex: texture_2d<f32>;
@group(2) @binding(1) var samp: sampler;

struct Out {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
  @location(1) color: vec4<f32>,
  @location(2) @interpolate(flat) step: vec2<f32>,
};

fn corner(vi: u32) -> vec2<f32> {
  var corners = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
  return corners[vi];
}

// `rect` in pixels with the bare page's `color`, `picture` where the picture is on the page
@vertex
fn vs(
  @builtin(vertex_index) vi: u32,
  @location(0) rect: vec4<f32>,
  @location(1) color: vec4<f32>,
  @location(2) picture: vec4<f32>,
) -> Out {
  let px = rect.xy + rect.zw * corner(vi);
  let step = 1.0 / (picture.zw * u.k);
  return Out(to_clip(px), (px - to_px(picture.xy)) * step, color, step);
}

struct Ink {
  // of the page and its layer without the lifted ink
  p: vec4<f32>,
  before: vec4<f32>,
  after: vec4<f32>,
  any: bool,
};

fn ink_at(at: vec2<i32>, lifted_ink: vec4<f32>) -> Ink {
  let before = textureLoad(layer, min(at, vec2<i32>(textureDimensions(layer)) - 1), 0);
  return Ink(textureLoad(page, at, 0), before, max(before, lifted_ink), any(lifted_ink != vec4<f32>(0.0)));
}

fn ink(pos: vec4<f32>) -> Ink {
  let at = vec2<i32>(pos.xy);
  return ink_at(at, textureLoad(lifted, at, 0));
}

// what the ink changes in the colour of the bare page, and in the light of a picture
fn paper_change(k: Ink, color: vec4<f32>) -> vec3<f32> {
  let base = out_color(color).rgb;
  return mix(base, k.after.rgb, k.after.a) - mix(base, k.before.rgb, k.before.a);
}

fn light_change(k: Ink, light: vec3<f32>) -> vec3<f32> {
  return light * (mix(vec3<f32>(1.0), k.after.rgb, k.after.a) - mix(vec3<f32>(1.0), k.before.rgb, k.before.a));
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
  // most of the area has no ink: nothing else is read there
  let at = vec2<i32>(i.pos.xy);
  let lifted_ink = textureLoad(lifted, at, 0);
  if (all(lifted_ink == vec4<f32>(0.0))) {
    discard;
  }
  let t = textureSampleGrad(tex, samp, i.uv, vec2<f32>(i.step.x, 0.0), vec2<f32>(0.0, i.step.y));
  let k = ink_at(at, lifted_ink);
  let change = (1.0 - t.a) * paper_change(k, i.color) + light_change(k, t.rgb);
  return vec4<f32>(k.p.rgb + (1.0 - k.p.a) * change, 1.0);
}

// Where such pictures overlap, each and then the page add what their own share of the pixel changes by, top first. The
// target's alpha is the share that is left. It cannot take a negative colour, so each is drawn twice: `_less` for what
// gets darker, then the rest.
fn picture(i: Out) -> vec4<f32> {
  let t = textureSample(tex, samp, i.uv);
  let k = ink(i.pos);
  return select(vec4<f32>(0.0), vec4<f32>((1.0 - k.p.a) * light_change(k, t.rgb), t.a), k.any);
}

fn paper(i: Out) -> vec4<f32> {
  let k = ink(i.pos);
  return select(vec4<f32>(0.0), vec4<f32>((1.0 - k.p.a) * paper_change(k, i.color), 1.0), k.any);
}

@fragment
fn fs_picture(i: Out) -> @location(0) vec4<f32> {
  return max(picture(i), vec4<f32>(0.0));
}

@fragment
fn fs_picture_less(i: Out) -> @location(0) vec4<f32> {
  return vec4<f32>(max(-picture(i).rgb, vec3<f32>(0.0)), 0.0);
}

@fragment
fn fs_paper(i: Out) -> @location(0) vec4<f32> {
  return max(paper(i), vec4<f32>(0.0));
}

@fragment
fn fs_paper_less(i: Out) -> @location(0) vec4<f32> {
  return vec4<f32>(max(-paper(i).rgb, vec3<f32>(0.0)), 0.0);
}
