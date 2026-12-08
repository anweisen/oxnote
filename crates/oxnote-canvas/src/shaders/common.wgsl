struct U {
  size: vec2<f32>,
  origin: vec2<f32>,
  k: f32,
  linear: f32,
  pad: vec2<f32>,
};
@group(0) @binding(0) var<uniform> u: U;

fn to_px(p: vec2<f32>) -> vec2<f32> {
  return (p - u.origin) * u.k;
}

// Ink radius `r` (page points) in pixels; hairlines keep half a pixel of radius (and fade, in `vs`).
fn px_radius(r: vec2<f32>) -> vec2<f32> {
  let px = r * u.k;
  let rmax = max(px.x, px.y);
  if (rmax < 0.5) {
    return px * (0.5 / max(rmax, 1e-6));
  }
  return px;
}

fn to_clip(px: vec2<f32>) -> vec4<f32> {
  return vec4<f32>(px.x / u.size.x * 2.0 - 1.0, 1.0 - px.y / u.size.y * 2.0, 0.0, 1.0);
}

fn out_color(c: vec4<f32>) -> vec4<f32> {
  if (u.linear < 0.5) {
    return c;
  }
  let lo = c.rgb / 12.92;
  let hi = pow((c.rgb + 0.055) / 1.055, vec3<f32>(2.4));
  return vec4<f32>(select(hi, lo, c.rgb <= vec3<f32>(0.04045)), c.a);
}
