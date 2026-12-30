// The instance buffer bound as storage: for owners.wgsl on WebGPU and native.

struct Stored {
  a: vec2<f32>,
  b: vec2<f32>,
  r: vec2<f32>,
  kind: u32,
  bend: u32,
  color: vec4<f32>,
};
@group(1) @binding(0) var<storage, read> stored: array<Stored>;

// Segment `j` in pixels, with the hairline widening of `vs`.
fn seg(j: u32) -> Seg {
  let s = stored[j];
  return Seg(to_px(s.a), to_px(s.b), px_radius(s.r), s.bend, s.r.x - s.r.y);
}

fn links_of(j: u32) -> u32 {
  return stored[j].kind >> 8u;
}
