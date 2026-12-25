// The average of all passes, with a soft light around everything that glows.
struct Info { w: u32, h: u32, n: u32, step: i32, radius: f32, last: u32, a: u32, b: u32 }
@group(0) @binding(0) var<uniform> info: Info;
@group(0) @binding(1) var<storage, read_write> picture: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> glow: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> small: array<vec4f>;   // two pictures of a quarter of the size
@group(0) @binding(4) var<storage, read_write> outp: array<u32>;
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var lit: texture_2d<f32>;
fn light(c: vec3f) -> vec3f { return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045)); }
fn stored(c: vec3f) -> vec3f { return select(1.055 * pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308)); }

@compute @workgroup_size(8, 8) fn add(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= info.w || id.y >= info.h) { return; }
  let i = id.y * info.w + id.x; let p = vec2i(id.xy); picture[i] += vec4f(light(clamp(textureLoad(src, p, 0).rgb, vec3f(0.0), vec3f(1.0))), 1.0); glow[i] += max(textureLoad(lit, p, 0), vec4f(0.0));
}
fn sw() -> u32 { return (info.w + 3u) / 4u; }
fn sh() -> u32 { return (info.h + 3u) / 4u; }
@compute @workgroup_size(8, 8) fn shrink(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= sw() || id.y >= sh()) { return; }
  var s = vec3f(0.0); var n = 0.0;
  for (var k = 0u; k < 16u; k++) { let q = id.xy * 4u + vec2u(k % 4u, k / 4u); if (q.x < info.w && q.y < info.h) { s += glow[q.y * info.w + q.x].rgb; n += 1.0; } }
  small[id.y * sw() + id.x] = vec4f(s / n / f32(info.n), 1.0);
}
// step 0 along the rows from the first small picture into the second one, step 1 along the columns back
@compute @workgroup_size(8, 8) fn soften(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= sw() || id.y >= sh()) { return; }
  let n = sw() * sh(); let r = i32(info.radius * 2.4); var s = vec3f(0.0); var sum = 0.0;
  for (var k = -r; k <= r; k++) {
    var q = vec2i(id.xy); if (info.step == 0) { q.x += k; } else { q.y += k; } if (q.x < 0 || q.y < 0 || q.x >= i32(sw()) || q.y >= i32(sh())) { continue; }
    // a narrow light and a wide one
    let x = f32(k) / info.radius; let w = exp(-x * x * 9.0) + 0.35 * exp(-x * x); s += small[u32(q.y) * sw() + u32(q.x) + select(n, 0u, info.step == 0)].rgb * w; sum += w;
  }
  small[id.y * sw() + id.x + select(0u, n, info.step == 0)] = vec4f(s / sum, 1.0);
}
fn bloom(p: vec2f) -> vec3f {
  let q = clamp(p / 4.0 - 0.5, vec2f(0.0), vec2f(f32(sw()) - 1.001, f32(sh()) - 1.001)); let i = vec2u(q); let f = fract(q); let a = i.y * sw() + i.x;
  return mix(mix(small[a].rgb, small[a + 1u].rgb, f.x), mix(small[a + sw()].rgb, small[a + sw() + 1u].rgb, f.x), f.y);
}
@compute @workgroup_size(8, 8) fn resolve(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= info.w || id.y >= info.h) { return; }
  let i = id.y * info.w + id.x; let c = picture[i].rgb / picture[i].a; let l = glow[i].rgb / f32(info.n) + bloom(vec2f(id.xy) + 0.5) * 1.5;
  outp[i] = pack4x8unorm(vec4f(stored(1.0 - (1.0 - c) * exp(-l * 1.6)), 1.0));
}
