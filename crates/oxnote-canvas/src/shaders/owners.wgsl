// Per-stroke coverage for thin and translucent ink: a pixel is drawn only by the stroke's segment nearest to it, so
// segments that overlap at a joint do not blend twice. Appended to shapes.wgsl or shapes_cpu.wgsl with owners_buffer.wgsl
// or owners_tex.wgsl, which read instance `j` (`seg`, `links_of`).

// Most neighbouring segments of the same stroke a pixel is checked against, each way.
const NEIGHBOURS: u32 = 8u;

// Distance to segment `(sa, sb, r, bend_bits)` minus its radius (in .x) and its squared chord length (in .y):
// projecting `p` into the normalized chord frame `(u, v)` frees `a`, `ab`, and `pa` before the curve step (keeping
// SIMD32) while staying at a single `sqrt` on straight ink and deferring `sqrt(h)` until `gap` advances.
fn seg_dist(sa: vec2<f32>, sb: vec2<f32>, r: vec2<f32>, bend_bits: u32, delta: f32, p: vec2<f32>) -> vec2<f32> {
  let a = sa;
  let ab = sb - a;
  let pa = p - a;
  let h = dot(ab, ab);
  let inv_h = 1.0 / max(h, 1e-8);
  let u = dot(pa, ab) * inv_h;
  let v = (pa.y * ab.x - pa.x * ab.y) * inv_h;
  let s = clamp(u, 0.0, 1.0);
  let du = u - s;
  // a pause is as wide as its widest place; without a branch, which costs every pixel
  let pause = h <= 1e-8;
  var d = sqrt(select(h * (du * du + v * v), dot(pa, pa), pause)) - select(mix(r.x, r.y, s), max(r.x, r.y), pause);
  // Even the maximum packed bend (0.64 chord) is below the fade at this length.
  if (BENDS && bend_bits != 0u && h > 0.2) {
    let raw = unpack2x16snorm(bend_bits);
    let b2 = 0.5 * dot(raw, raw) * h;
    let c = d + 0.2;
    if (b2 > 0.5 * BEND_LO_PX * BEND_LO_PX && c * c < b2 + 1.3) {
      // the line that is drawn, or the segments would be ranked by another one
      let k = raw * bend_weight(raw, sqrt(h), delta);
      let t0 = init_bend_t(s, k.x);
      let w0 = (2.0 - 2.0 * t0) * t0;
      let ox = u - t0 - k.x * w0;
      let oy = v - k.y * w0;
      let w1 = 2.0 - 4.0 * t0;
      let tx = 1.0 + k.x * w1;
      let ty = k.y * w1;
      let t1 = clamp(t0 + (ox * tx + oy * ty) / max(tx * tx + ty * ty + 4.0 * (ox * k.x + oy * k.y), 0.25), 0.0, 1.0);
      let w2 = (2.0 - 2.0 * t1) * t1;
      let rx = u - t1 - k.x * w2;
      let ry = v - k.y * w2;
      d = sqrt(h * (rx * rx + ry * ry)) - mix(r.x, r.y, t1);
    }
  }
  return vec2<f32>(d, h);
}

// `kind >> 8` holds how many segments of the stroke come before (low byte) and after (next byte).
// Ties go to the earlier segment. A neighbour is skipped once the segments between it and this one are longer than
// both reach: on a stroke that does not curl back within a few pixels, it cannot cover the pixel.
fn owns(i: Out) -> bool {
  if ((i.tag & (1u << 28u)) == 0u) {
    return true;
  }
  let index = i.tag & 0x0fffffffu;
  let p = i.pos.xy;
  let links = links_of(index);
  if (BENDS) {
    let own = seg(index).r;
    let reach = max(own.x, own.y) + 1.0;
    // Check the nearer end first on broad strokes where many neighbours overlap.
    let later = reach > 2.0 && nearer_end(i);
    let shift = select(0u, 8u, later);
    let first = min((links >> shift) & 255u, NEIGHBOURS);
    let all = first + min((links >> (8u - shift)) & 255u, NEIGHBOURS);
    var gap = 0.0;
    var dist = 0.0;
    // this segment, those on one side, those on the other: one loop, as the driver compiles `seg_dist` again wherever it
    // is called
    for (var n = 0u; n <= all; n++) {
      let second = n > first;
      let k = select(n, n - first, second);
      gap = select(gap, 0.0, k == 1u);
      let before = later == second;
      let s = seg(select(index + k, index - k, before));
      if (gap >= reach + max(s.r.x, s.r.y)) {
        if (second) {
          break;
        }
        n = first;
        continue;
      }
      let res = seg_dist(s.a, s.b, s.r, s.bend, s.delta, p);
      if (n == 0u) {
        dist = res.x;
        continue;
      }
      if (res.x < dist || (before && res.x == dist)) {
        return false;
      }
      gap += sqrt(res.y);
    }
    return true;
  }
  let own = seg(index);
  let dist = seg_dist(own.a, own.b, own.r, own.bend, own.delta, p).x;
  let reach = max(own.r.x, own.r.y) + 1.0;
  let before = min(links & 255u, NEIGHBOURS);
  var gap = 0.0;
  for (var k = 1u; k <= before; k++) {
    let s = seg(index - k);
    if (gap >= reach + max(s.r.x, s.r.y)) {
      break;
    }
    let res = seg_dist(s.a, s.b, s.r, s.bend, s.delta, p);
    if (res.x <= dist) {
      return false;
    }
    gap += sqrt(res.y);
  }
  let after = min((links >> 8u) & 255u, NEIGHBOURS);
  gap = 0.0;
  for (var k = 1u; k <= after; k++) {
    let s = seg(index + k);
    if (gap >= reach + max(s.r.x, s.r.y)) {
      break;
    }
    let res = seg_dist(s.a, s.b, s.r, s.bend, s.delta, p);
    if (res.x < dist) {
      return false;
    }
    gap += sqrt(res.y);
  }
  return true;
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
  let c = coverage(i);
  if (c < 0.001 || !owns(i)) {
    discard;
  }
  return vec4<f32>(i.color.rgb, i.color.a * c);
}
