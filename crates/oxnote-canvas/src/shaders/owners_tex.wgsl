// Instances in a texture, three texels each as they are in `Shape`: for owners.wgsl where fragment shaders have no
// storage buffers (WebGL2). The vertex shader reads the same texture, so ink is sent once.

@group(1) @binding(0) var stored: texture_2d_array<u32>;

// 512 instances per row, 8 rows per layer (`ROW`, `ROWS` in owners.rs)
fn texel(j: u32, i: u32) -> vec4<u32> {
  return textureLoad(stored, vec2<u32>((j & 511u) * 3u + i, (j >> 9u) & 7u), j >> 12u, 0);
}

// Segment `j` in pixels, with the hairline widening of `vs`.
fn seg(j: u32) -> Seg {
  let ab = bitcast<vec4<f32>>(texel(j, 0u));
  let rk = texel(j, 1u);
  return Seg(to_px(ab.xy), to_px(ab.zw), px_radius(bitcast<vec2<f32>>(rk.xy)), rk.w, bitcast<f32>(rk.x) - bitcast<f32>(rk.y));
}

fn links_of(j: u32) -> u32 {
  return texel(j, 1u).z >> 8u;
}

@vertex
fn vs_tex(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> Out {
  let ab = bitcast<vec4<f32>>(texel(ii, 0u));
  let rk = texel(ii, 1u);
  let color = bitcast<vec4<f32>>(texel(ii, 2u));
  return place(vi, ii, Inst(ab.xy, ab.zw, bitcast<vec2<f32>>(rk.xy), rk.z, unpack2x16snorm(rk.w), color));
}
