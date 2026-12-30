struct Out {
  @builtin(position) pos: vec4<f32>,
  @location(0) @interpolate(flat) a: vec2<f32>,
  @location(1) @interpolate(flat) b: vec2<f32>,
  @location(2) @interpolate(flat) r: vec2<f32>,
  // bits 29-31: shape kind (0 capsule, 1 box, 2 flat box, 3 flat_a, 4 flat_b);
  // bit 28: check the stroke's other segments (`owns`); bits 0-27: the instance index
  @location(3) @interpolate(flat) tag: u32,
  @location(4) @interpolate(flat) color: vec4<f32>,
};

// Ink narrower than this on screen, in pixels, is drawn with one coverage per stroke (`owns`).
const OWNED_BELOW_PX: f32 = 2.0;

fn place(vi: u32, ii: u32, s: Inst) -> Out {
  let kind = s.kind & 127u;
  var a = to_px(s.a);
  var b = to_px(s.b);
  if (kind == 2u) {
    // Axis-aligned flat ends snap to pixel edges, so adjacent marks neither overlap nor leave a half-coverage seam
    // under max blending. A mark whose ends snap to the same edge stays as it is, or it would vanish.
    let ea = floor(a + 0.5);
    let eb = floor(b + 0.5);
    if (abs(a.y - b.y) < 1e-4 && ea.x != eb.x) {
      a.x = ea.x;
      b.x = eb.x;
    } else if (abs(a.x - b.x) < 1e-4 && ea.y != eb.y) {
      a.y = ea.y;
      b.y = eb.y;
    }
  }
  let r = px_radius(s.r);
  var color = out_color(s.color);
  // hairlines fade instead of breaking up
  let rmax = max(s.r.x, s.r.y) * u.k;
  if (rmax < 0.5) {
    color.a = color.a * rmax / 0.5;
  }
  let d = b - a;
  let len = length(d);
  var dir = vec2<f32>(1.0, 0.0);
  if (len > 1e-4) {
    dir = d / len;
  }
  let n = vec2<f32>(-dir.y, dir.x);
  // Half a pixel of antialiasing and a guard for rasterizer rounding.
  let m = max(r.x, r.y) + select(1.0, 0.505, kind == 0u);
  let ma = select(m, 1.0, kind == 1u || kind == 2u || kind == 3u);
  let mb = select(m, 1.0, kind == 1u || kind == 2u || kind == 4u);
  var corners = array<vec2<f32>, 6>(
    vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
  let c = corners[vi];
  let p = mix(a - dir * ma, b + dir * mb, c.x) + n * (m * c.y);
  var o: Out;
  o.pos = to_clip(p);
  o.a = a;
  o.b = b;
  o.r = r;
  o.tag = (kind << 29u) | (ii & 0x0fffffffu);
  o.color = color;
  // only thin or translucent ink shows overlapping segments; wider opaque ink skips the per-stroke check
  if ((s.kind >> 8u) != 0u && (max(r.x, r.y) * 2.0 < OWNED_BELOW_PX || color.a < 1.0)) {
    o.tag = o.tag | (1u << 28u);
  }
  return o;
}

// Whether the pixel lies beside the second half of the segment.
fn nearer_end(i: Out) -> bool {
  return dot(i.pos.xy - 0.5 * (i.a + i.b), i.b - i.a) > 0.0;
}

fn coverage(i: Out) -> f32 {
  let p = i.pos.xy;
  let kind = i.tag >> 29u;
  var dist: f32;
  if (kind == 0u) {
    dist = sd_capsule(p, i.a, i.b, i.r.x, i.r.y);
  } else if (kind <= 2u && i.r.x == i.r.y) {
    dist = sd_box(p, i.a, i.b, i.r.x);
  } else {
    dist = sd_flat_capsule(p, i.a, i.b, i.r.x, i.r.y, kind);
  }
  return clamp(0.5 - dist, 0.0, 1.0);
}
