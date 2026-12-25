// The average of all passes of a frame.
// Motion blur adds up light, as in the recordings of the games; the few passes of a sharp frame are averaged as stored.
fn light(c: vec3f) -> vec3f { return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045)); }
fn stored(c: vec3f) -> vec3f { return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308)); }

struct Mode { kind: u32 }
const PICTURE = 1u;
const LINES = 2u;
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> sum: array<vec4f>;
@group(0) @binding(2) var<uniform> mode: Mode;
@compute @workgroup_size(8, 8) fn add(@builtin(global_invocation_id) id: vec3u) {
  let d = textureDimensions(src); if (id.x >= d.x || id.y >= d.y) { return; }
  var a = textureLoad(src, vec2i(id.xy), 0);
  // lines keep their opacity; a picture counts in full, or, where this pass knows nothing about the pixel, hardly at all
  if (mode.kind == PICTURE) { let k = clamp(a.a * 3.0, 0.002, 1.0); a = vec4f(light(a.rgb) * k, k); }
  else if (mode.kind != LINES) { a = vec4f(a.rgb, 1.0); }
  sum[id.y * d.x + id.x] += a;
}

struct Info { w: u32, h: u32, lines: u32, blurred: u32 }
@group(0) @binding(0) var<storage, read_write> picture: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> lines: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> outp: array<u32>;
@group(0) @binding(3) var<uniform> info: Info;
@compute @workgroup_size(8, 8) fn resolve(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= info.w || id.y >= info.h) { return; }
  let i = id.y * info.w + id.x; let a = picture[i]; var c = a.rgb / a.a;
  if (info.blurred == 1u) { c = stored(c); }
  if (info.lines > 0u) { let l = lines[i] / f32(info.lines); c = c * (1.0 - l.a) + l.rgb; }
  outp[i] = pack4x8unorm(vec4f(c, 1.0));
}
