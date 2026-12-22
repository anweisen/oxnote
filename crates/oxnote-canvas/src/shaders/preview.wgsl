// The tip of a hovering pointer with two thin rings around it, one light and one dark, so that it shows on any page.
struct Inst {
  @location(0) at: vec2<f32>,
  @location(1) radius: f32,
  @location(2) line: f32,
  @location(3) kind: u32,
  @location(4) color: vec4<f32>,
};

struct Out {
  @builtin(position) pos: vec4<f32>,
  @location(0) p: vec2<f32>,
  @location(1) @interpolate(flat) radius: f32,
  @location(2) @interpolate(flat) line: f32,
  @location(3) @interpolate(flat) kind: u32,
  @location(4) @interpolate(flat) color: vec4<f32>,
};

const LIGHT = vec4<f32>(1.0, 1.0, 1.0, 1.0);
const DARK = vec4<f32>(0.2, 0.2, 0.2, 1.0);

@vertex
fn vs(@builtin(vertex_index) vi: u32, s: Inst) -> Out {
  var corners = array<vec2<f32>, 6>(
    vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0));
  var o: Out;
  o.p = corners[vi] * (s.radius + 2.0 * s.line + 1.0);
  o.pos = to_clip(s.at + o.p);
  o.radius = s.radius;
  o.line = s.line;
  o.kind = s.kind;
  o.color = s.color;
  return o;
}

fn cover(d: f32) -> f32 {
  return clamp(0.5 - d, 0.0, 1.0);
}

fn sd_box(p: vec2<f32>, half: vec2<f32>) -> f32 {
  let q = abs(p) - half;
  return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
}

fn premultiplied(c: vec4<f32>, share: f32) -> vec4<f32> {
  let o = out_color(c);
  return vec4<f32>(o.rgb, 1.0) * (o.a * share);
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
  // distance to the inner area; the rings follow outwards, each `line` wide
  var d = length(i.p) - i.radius;
  var inner = i.color;
  var ring = LIGHT;
  var outer = DARK;
  if (i.kind == 1u) {
    // the dark ring lies on the eraser's edge, what it covers stays visible
    d = d + i.line * 0.5;
    inner = vec4<f32>(0.0);
    ring = DARK;
    outer = LIGHT;
  } else if (i.kind == 2u) {
    let half = i.line * 0.5;
    d = min(sd_box(i.p, vec2<f32>(i.radius, half)), sd_box(i.p, vec2<f32>(half, i.radius)));
    inner = DARK;
    outer = vec4<f32>(0.0);
  }
  let a = cover(d);
  let b = cover(d - i.line);
  let c = cover(d - 2.0 * i.line);
  return premultiplied(inner, a) + premultiplied(ring, b - a) + premultiplied(outer, c - b);
}
