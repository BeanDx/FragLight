// The interface goes back on the lit picture: what of a pixel is the interface itself and how much it darkens what is
// behind it is seen from the two recordings, without the interface and with it.
@group(0) @binding(0) var clean: texture_2d<f32>;
@group(0) @binding(1) var screen: texture_2d<f32>;
@group(0) @binding(2) var lit: texture_2d<f32>;
@group(0) @binding(3) var out: texture_storage_2d<rgba8unorm, write>;
fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.299, 0.587, 0.114)); }
@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) g: vec3u) {
    let c = textureLoad(clean, g.xy, 0).rgb;
    let s = textureLoad(screen, g.xy, 0).rgb;
    let share = (lum(s) + 0.01) / (lum(c) + 0.01);
    let dark = clamp(share, 0.45, 1.0);
    let d = abs(s - c * dark);
    var k = smoothstep(0.035, 0.105, max(d.r, max(d.g, d.b)));
    // the black around a scope hides everything, also what the light made brighter
    k = max(k, (1.0 - smoothstep(0.10, 0.30, share)) * smoothstep(0.02, 0.06, lum(c)));
    // the two recordings are never quite the same, that isn't a shadow
    let shade = mix(dark, 1.0, smoothstep(0.92, 0.98, dark));
    textureStore(out, g.xy, vec4f(mix(textureLoad(lit, g.xy, 0).rgb * shade, s, k), 1.0));
}
