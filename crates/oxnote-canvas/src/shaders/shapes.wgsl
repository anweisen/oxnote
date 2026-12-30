struct Out {
  @builtin(position) pos: vec4<f32>,
  // pixel position in the chord frame: a is (0, 0), b is (len, 0)
  @location(0) q: vec2<f32>,
  // straight: (len, ra, sin_a, cos_a); bent: (len, ra, rb, inv_len); flat: (a, b)
  @location(1) @interpolate(flat) geom: vec4<f32>,
  // bend in the chord pixel frame (bx, by), or radii for flat ends
  @location(2) @interpolate(flat) bend: vec2<f32>,
  // bits 29-31: kind (5 bent); bit 28: check neighbours; bits 0-27: instance index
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
  let is_box = kind != 0u;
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
  var bent = false;
  var bend_px = vec2<f32>(0.0);
  if (!is_box && len > 1e-4 && (s.bend.x != 0.0 || s.bend.y != 0.0)) {
    let raw_bend = s.bend * len;
    let bw = bend_weight(s.bend, len, s.r.x - s.r.y);
    if (bw > 0.0) {
      bent = true;
      bend_px = raw_bend * bw;
    }
  }

  var origin = a;
  var eff_len = len;
  var geom: vec4<f32>;
  // Half a pixel of antialiasing and a guard for rasterizer rounding.
  var m = max(r.x, r.y) + 0.505;
  if (is_box) {
    geom = vec4<f32>(a, b);
    bend_px = r;
    m = max(r.x, r.y) + 1.0;
  } else if (bent) {
    geom = vec4<f32>(len, r.x, r.y, 1.0 / len);
  } else {
    let bd = r.x - r.y;
    if (bd == 0.0) {
      geom = vec4<f32>(len, r.x, 0.0, 1.0);
    } else if (len <= abs(bd) + 1e-4) {
      let big = max(r.x, r.y);
      origin = select(b, a, r.x >= r.y);
      eff_len = 0.0;
      m = big + 0.505;
      geom = vec4<f32>(0.0, big, 0.0, 1.0);
    } else {
      let sin_a = bd / len;
      let cos_a = sqrt(max(1.0 - sin_a * sin_a, 0.0));
      geom = vec4<f32>(len, r.x, sin_a, cos_a);
    }
  }

  var corners = array<vec2<f32>, 6>(
    vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
  let c = corners[vi];
  // a bent piece stays in [0, len] along the chord and goes at most half its normal bend to one side
  let side = select(0.0, 0.5 * bend_px.y, bent);
  let ma = select(m, 1.0, kind == 1u || kind == 2u || kind == 3u);
  let mb = select(m, 1.0, kind == 1u || kind == 2u || kind == 4u);
  let q = vec2<f32>(mix(-ma, eff_len + mb, c.x), m * c.y + select(min(side, 0.0), max(side, 0.0), c.y > 0.0));
  let p = origin + dir * q.x + n * q.y;

  var tag = (select(kind, 5u, bent) << 29u) | (ii & 0x0fffffffu);
  // only thin or translucent ink shows overlapping segments; wider opaque ink skips the per-stroke check
  if ((s.kind >> 8u) != 0u && (max(r.x, r.y) * 2.0 < OWNED_BELOW_PX || color.a < 1.0)) {
    tag = tag | (1u << 28u);
  }

  var o: Out;
  o.pos = to_clip(p);
  o.q = q;
  o.geom = geom;
  o.bend = bend_px;
  o.tag = tag;
  o.color = color;
  return o;
}

// Signed distance to a bent capsule in its chord frame (a = (0, 0), b = (len, 0)).
// Pixels guaranteed deep inside or far outside return early without Newton or sqrt.
fn sd_bent(q: vec2<f32>, geom: vec4<f32>, bend: vec2<f32>) -> f32 {
  let len = geom.x;
  let ra = geom.y;
  let rb = geom.z;
  let inv_len = geom.w;
  let qx_c = clamp(q.x, 0.0, len);
  let dx_c = q.x - qx_c;
  let d_chord2 = dx_c * dx_c + q.y * q.y;
  let ax = abs(bend.x);
  let ay = abs(bend.y);
  let hb = 0.5 * (max(ax, ay) + 0.42 * min(ax, ay));
  let outer = max(ra, rb) + 0.5 + hb;
  if (d_chord2 >= outer * outer) {
    return 1.0;
  }
  let inner = min(ra, rb) - 0.5 - hb;
  if (inner > 0.0 && d_chord2 <= inner * inner) {
    return -1.0;
  }

  let s = qx_c * inv_len;
  var t = init_bend_t(s, bend.x * inv_len);
  let dr = rb - ra;
  let dr2 = dr * dr;
  let len2 = len * len;
  let min_den = 0.25 * len2;
  // Envelope shift is ~0.5 * (dr / len)^2 * max(ra, rb); skip taper Newton terms when that is below 0.02 px.
  let tapered = dr2 * max(ra, rb) > 0.04 * len2;
  let w1 = 2.0 - 2.0 * t;
  let off1 = vec2<f32>(q.x - (len + bend.x * w1) * t, q.y - bend.y * w1 * t);
  let w2 = 2.0 - 4.0 * t;
  let tan1 = vec2<f32>(len + bend.x * w2, bend.y * w2);
  var num1 = dot(off1, tan1);
  var den1 = dot(tan1, tan1) + 4.0 * dot(off1, bend);
  if (tapered) {
    // At the narrow end the first guess can be far from the envelope, where -dr² would overshoot.
    let distance = length(off1);
    den1 += dr * num1 / max(distance, 1e-6);
    num1 += dr * distance;
  }
  let step1 = num1 / max(den1, min_den);
  t = clamp(t + step1, 0.0, 1.0);
  if (tapered && (abs(step1) > 0.02 || abs(dr) > 0.15 * len)) {
    let u1 = 2.0 - 2.0 * t;
    let off2 = vec2<f32>(q.x - (len + bend.x * u1) * t, q.y - bend.y * u1 * t);
    let u2 = 2.0 - 4.0 * t;
    let tan2 = vec2<f32>(len + bend.x * u2, bend.y * u2);
    let num2 = dot(off2, tan2) + dr * length(off2);
    t = clamp(t + num2 / max(dot(tan2, tan2) + 4.0 * dot(off2, bend) - dr2, min_den), 0.0, 1.0);
  }
  let w3 = 2.0 - 2.0 * t;
  let off = vec2<f32>(q.x - (len + bend.x * w3) * t, q.y - bend.y * w3 * t);
  var dist = length(off) - (ra + dr * t);
  if (dist > -0.5 && (tapered || dot(off, bend) < 0.0)) {
    let ends = min(length(q) - ra, length(vec2<f32>(q.x - len, q.y)) - rb);
    dist = min(dist, ends);
  }
  return dist;
}

// Whether the pixel lies beside the second half of a round segment.
fn nearer_end(i: Out) -> bool {
  return i.q.x > 0.5 * i.geom.x;
}

fn coverage(i: Out) -> f32 {
  let p = i.pos.xy;
  let kind = i.tag >> 29u;
  var dist: f32;
  if (kind == 0u) {
    let len = i.geom.x;
    let ra = i.geom.y;
    let sin_a = i.geom.z;
    let cos_a = i.geom.w;
    let ay = abs(i.q.y);
    let k = cos_a * i.q.x - sin_a * ay;
    if (k <= 0.0) {
      dist = length(i.q) - ra;
    } else if (k >= cos_a * len) {
      let rb = ra - sin_a * len;
      dist = length(vec2<f32>(i.q.x - len, i.q.y)) - rb;
    } else {
      dist = cos_a * ay + sin_a * i.q.x - ra;
    }
  } else if (kind == 5u) {
    dist = sd_bent(i.q, i.geom, i.bend);
  } else if (kind <= 2u && i.bend.x == i.bend.y) {
    dist = sd_box(p, i.geom.xy, i.geom.zw, i.bend.x);
  } else {
    dist = sd_flat_capsule(p, i.geom.xy, i.geom.zw, i.bend.x, i.bend.y, kind);
  }
  return clamp(0.5 - dist, 0.0, 1.0);
}
