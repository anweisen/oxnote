// Per-stroke coverage for thin and translucent ink: a pixel is drawn only by the stroke's segment nearest to it, so
// segments that overlap at a joint do not blend twice. Appended to shapes.wgsl with owners_buffer.wgsl or
// owners_tex.wgsl, which read instance `j` (`seg`, `links`).

// Most neighbouring segments of the same stroke a pixel is checked against, each way.
const NEIGHBOURS: u32 = 8u;

struct Seg {
  a: vec2<f32>,
  b: vec2<f32>,
  r: vec2<f32>,
};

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
  if ((i.tag & (1u << 28u)) == 0u) {
    return true;
  }
  let index = i.tag & 0x0fffffffu;
  let links = links_of(index);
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

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
  let c = coverage(i);
  if (c < 0.001 || !owns(i)) {
    discard;
  }
  return vec4<f32>(i.color.rgb, i.color.a * c);
}
