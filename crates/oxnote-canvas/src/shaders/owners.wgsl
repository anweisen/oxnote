// Per-stroke coverage for thin and translucent ink: a pixel is drawn only by the stroke's segment nearest to it, so
// segments that overlap at a joint do not blend twice. Appended to shapes.wgsl where storage buffers are available.

struct Stored {
  a: vec2<f32>,
  b: vec2<f32>,
  r: vec2<f32>,
  kind: u32,
  group: u32,
  color: vec4<f32>,
};
@group(1) @binding(0) var<storage, read> stored: array<Stored>;

// Most neighbouring segments of the same stroke a pixel is checked against, each way.
const NEIGHBOURS: u32 = 8u;

struct Seg {
  a: vec2<f32>,
  b: vec2<f32>,
  r: vec2<f32>,
};

// Segment `j` in pixels, with the hairline widening of `vs`.
fn seg(j: u32) -> Seg {
  let s = stored[j];
  var r = s.r * u.k;
  let rmax = max(r.x, r.y);
  if (rmax < 0.5) {
    r = r * (0.5 / max(rmax, 1e-6));
  }
  return Seg(to_px(s.a), to_px(s.b), r);
}

// Distance to the segment minus its radius there: ranks segments like `sd_capsule` (exactly for an even radius) at a
// fraction of the cost.
fn seg_dist(s: Seg, p: vec2<f32>) -> f32 {
  let ab = s.b - s.a;
  let pa = p - s.a;
  let h = clamp(dot(pa, ab) / max(dot(ab, ab), 1e-12), 0.0, 1.0);
  return length(pa - ab * h) - mix(s.r.x, s.r.y, h);
}

// `kind >> 8` holds how many segments of the stroke come before (low byte) and after (next byte).
// Ties go to the earlier segment. A neighbour is skipped once the segments between it and this one are longer than
// both reach: on a stroke that does not curl back within a few pixels, it cannot cover the pixel.
fn owns(i: Out) -> bool {
  if ((i.tag & (1u << 30u)) == 0u) {
    return true;
  }
  let index = i.tag & 0x3fffffffu;
  let links = stored[index].kind >> 8u;
  let back = min(links & 255u, NEIGHBOURS);
  let ahead = min((links >> 8u) & 255u, NEIGHBOURS);
  // the same arithmetic and the exact pixel centre (not the interpolated `p`) for every segment, so two segments
  // never both give way at a tie
  let p = i.pos.xy;
  let own = seg(index);
  let dist = seg_dist(own, p);
  let reach = max(own.r.x, own.r.y) + 1.0;
  var gap = 0.0;
  for (var k = 1u; k <= back; k++) {
    let s = seg(index - k);
    if (gap >= reach + max(s.r.x, s.r.y)) {
      break;
    }
    if (seg_dist(s, p) <= dist) {
      return false;
    }
    gap += distance(s.a, s.b);
  }
  gap = 0.0;
  for (var k = 1u; k <= ahead; k++) {
    let s = seg(index + k);
    if (gap >= reach + max(s.r.x, s.r.y)) {
      break;
    }
    if (seg_dist(s, p) < dist) {
      return false;
    }
    gap += distance(s.a, s.b);
  }
  return true;
}
