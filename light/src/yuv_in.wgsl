// The recording comes as it lies in the file: brightness, and colour at half the size (BT.601, 16..235)
@group(0) @binding(0) var yt: texture_2d<f32>;
@group(0) @binding(1) var ut: texture_2d<f32>;
@group(0) @binding(2) var vt: texture_2d<f32>;
@group(0) @binding(3) var s: sampler;
@group(0) @binding(4) var out: texture_storage_2d<rgba8unorm, write>;
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let uv = (vec2f(g.xy) + vec2f(1.0, 0.5)) / vec2f(textureDimensions(yt)); // colour sits at the left pixel
    let y = (textureLoad(yt, g.xy, 0).r * 255.0 - 16.0) / 219.0;
    let u = (textureSampleLevel(ut, s, uv, 0.0).r * 255.0 - 128.0) / 224.0;
    let v = (textureSampleLevel(vt, s, uv, 0.0).r * 255.0 - 128.0) / 224.0;
    textureStore(out, g.xy, vec4f(clamp(vec3f(y + 1.402 * v, y - 0.344136 * u - 0.714136 * v, y + 1.772 * u), vec3f(0.0), vec3f(1.0)), 1.0));
}
