// Up to BEND_LO_PX (`STRAIGHT_PX` in render.rs) of screen-space deviation from the chord, a piece draws on the straight
// path, as shapes_cpu.wgsl draws it; from there to BEND_HI_PX the bend fades in smoothly so zooming never jumps.
const BEND_HI_PX: f32 = 0.40;

fn bend_weight(bend: vec2<f32>, len: f32, delta: f32) -> f32 {
  let err_px = 0.5 * (abs(bend.y) * len + abs(bend.x) * abs(delta) * u.k);
  return clamp((err_px - BEND_LO_PX) / (BEND_HI_PX - BEND_LO_PX), 0.0, 1.0);
}

// Initial curve parameter from chord projection `s` (0..1) and normalized longitudinal bend `k` (|k| <= 0.3).
fn init_bend_t(s: f32, k: f32) -> f32 {
  return clamp(s - 2.0 * k * s * (1.0 - s) * (1.0 - 2.0 * k * (1.0 - 2.0 * s)), 0.0, 1.0);
}

struct Seg {
  a: vec2<f32>,
  b: vec2<f32>,
  r: vec2<f32>,
  bend: u32,
  delta: f32,
};

struct Inst {
  @location(0) a: vec2<f32>,
  @location(1) b: vec2<f32>,
  @location(2) r: vec2<f32>,
  @location(3) kind: u32,
  // normalized chord-frame bend (ka, kp) in [-1, 1], see `oxnote_core::curve::Piece` and `Shape::bend`
  @location(4) bend: vec2<f32>,
  @location(5) color: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32, s: Inst) -> Out {
  return place(vi, ii, s);
}

// Signed distance to a capsule whose radius goes from ra at a to rb at b.
fn sd_capsule(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, ra: f32, rb: f32) -> f32 {
  let pb = b - a;
  let pa = p - a;
  let h = dot(pb, pb);
  let bd = ra - rb;
  if (h <= bd * bd + 1e-4) {
    return min(length(p - a) - ra, length(p - b) - rb);
  }
  let q = vec2<f32>(abs(dot(pa, vec2<f32>(pb.y, -pb.x))), dot(pa, pb)) / h;
  let c = vec2<f32>(sqrt(h - bd * bd), bd);
  let k = c.x * q.y - c.y * q.x;
  let m = dot(c, q);
  let n = dot(q, q);
  if (k < 0.0) {
    return sqrt(h * n) - ra;
  }
  if (k > c.x) {
    return sqrt(h * (n + 1.0 - 2.0 * q.y)) - rb;
  }
  return m - ra;
}

// Signed distance to the rectangle around a..b with half-height r.
fn sd_box(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
  let d = b - a;
  let len = length(d);
  var dir = vec2<f32>(1.0, 0.0);
  if (len > 1e-4) {
    dir = d / len;
  }
  let l = p - (a + b) * 0.5;
  let q = abs(vec2<f32>(dot(l, dir), dot(l, vec2<f32>(-dir.y, dir.x)))) - vec2<f32>(len * 0.5, r);
  return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
}

// Signed distance to a segment with one or both ends flat (multi-segment or tapered flat-ended strokes).
fn sd_flat_capsule(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, ra: f32, rb: f32, kind: u32) -> f32 {
  let d = b - a;
  let len = length(d);
  var dir = vec2<f32>(1.0, 0.0);
  if (len > 1e-4) {
    dir = d / len;
  }
  let n = vec2<f32>(-dir.y, dir.x);
  let pa = p - a;
  let x = dot(pa, dir);
  let y = abs(dot(pa, n));
  if (ra == rb) {
    let u = select(len - x, x, kind == 3u);
    if (u < 0.0) {
      return length(vec2<f32>(-u, max(y - ra, 0.0)));
    }
    if (u > len) {
      return length(vec2<f32>(u - len, y)) - ra;
    }
    return max(y - ra, -u);
  }
  var dist = sd_capsule(p, a, b, ra, rb);
  if (kind == 2u || kind == 3u) {
    dist = max(dist, -x);
  }
  if (kind == 2u || kind == 4u) {
    dist = max(dist, x - len);
  }
  return dist;
}

// Every segment by itself; `fs` in owners.wgsl draws one coverage per stroke.
@fragment
fn fs_plain(i: Out) -> @location(0) vec4<f32> {
  let c = coverage(i);
  if (c < 0.001) {
    discard;
  }
  return vec4<f32>(i.color.rgb, i.color.a * c);
}
