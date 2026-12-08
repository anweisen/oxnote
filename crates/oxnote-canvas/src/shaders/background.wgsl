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

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
  return out_color(i.color);
}
