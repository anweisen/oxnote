// Highlighter ink being dragged, put into the page as drawn before, as if it had been in the highlighter layer below
// the page's own ink. The page's alpha is the share of a pixel that ink, text and lines above that layer cover.
@group(1) @binding(0) var page: texture_2d<f32>;
@group(2) @binding(0) var layer: texture_2d<f32>;
@group(3) @binding(0) var lifted: texture_2d<f32>;

struct Out {
  @builtin(position) pos: vec4<f32>,
  @location(0) color: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, @location(0) rect: vec4<f32>, @location(1) color: vec4<f32>) -> Out {
  var corners = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
  var o: Out;
  o.pos = to_clip(rect.xy + rect.zw * corners[vi]);
  o.color = color;
  return o;
}

// `color`: the bare page below the layer, or alpha 0 where a picture takes the ink
@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
  let at = vec2<i32>(i.pos.xy);
  let ink = textureLoad(lifted, at, 0);
  if (all(ink == vec4<f32>(0.0))) {
    discard;
  }
  let p = textureLoad(page, at, 0);
  // a page without a layer has one empty pixel for it; a load outside of a texture may return black
  let before = textureLoad(layer, min(at, vec2<i32>(textureDimensions(layer)) - 1), 0);
  let after = max(before, ink);
  let open = 1.0 - p.a;
  if (i.color.a > 0.0) {
    let base = out_color(i.color).rgb;
    return vec4<f32>(p.rgb + open * (mix(base, after.rgb, after.a) - mix(base, before.rgb, before.a)), 1.0);
  }
  let was = mix(vec3<f32>(1.0), before.rgb, before.a);
  let tint = mix(vec3<f32>(1.0), after.rgb, after.a) / was;
  // the light of the picture in a pixel that ink covers in part: exact for dark ink and for white paper
  let light = min(p.rgb, open * was);
  return vec4<f32>(p.rgb + light * (tint - 1.0), 1.0);
}
