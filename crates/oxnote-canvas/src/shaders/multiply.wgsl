@group(0) @binding(0) var layer: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
  let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
  return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

// the factor for what is below: on white the same colour as blending the layer over it, and black stays black
@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
  // the layer is one empty pixel on a page without highlighter ink
  let c = textureLoad(layer, min(vec2<i32>(pos.xy), vec2<i32>(textureDimensions(layer)) - 1), 0);
  return vec4<f32>(mix(vec3<f32>(1.0), c.rgb, c.a), 1.0);
}
