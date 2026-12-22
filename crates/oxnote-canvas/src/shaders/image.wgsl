@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
@group(2) @binding(0) var layer: texture_2d<f32>;

struct Out {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, @location(0) rect: vec4<f32>) -> Out {
  var corners = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
  let c = corners[vi];
  var o: Out;
  o.pos = to_clip(to_px(rect.xy + rect.zw * c));
  o.uv = c;
  return o;
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
  return textureSample(tex, samp, i.uv);
}

// under highlighter ink: the picture's own colour times the ink's factor, as in multiply.wgsl. What shows through its
// transparent parts is below and has the ink already
@fragment
fn fs_tinted(i: Out) -> @location(0) vec4<f32> {
  let c = textureLoad(layer, vec2<i32>(i.pos.xy), 0);
  return textureSample(tex, samp, i.uv) * vec4<f32>(mix(vec3<f32>(1.0), c.rgb, c.a), 1.0);
}

// the factor for highlighter ink below the picture: none left where it is solid, all where it is clear. In between,
// one layer has to serve the page seen through the picture and the picture's own light, which has no ink on it: exact
// for a grey picture over white
@fragment
fn fs_hide(i: Out) -> @location(0) vec4<f32> {
  let p = textureSample(tex, samp, i.uv);
  let through = 1.0 - p.a;
  let light = (p.r + p.g + p.b) / 3.0;
  let keep = through / max(through + light, 1e-4);
  // the layer blends by maximum: colour without ink would mix into ink above the picture
  if (keep < 0.02) {
    return vec4<f32>(0.0);
  }
  return vec4<f32>(1.0, 1.0, 1.0, keep);
}
