// Two games in one picture with a line between them. Places are measured in picture heights from the middle, up is up.
struct Info { w: u32, h: u32, n: u32, wide: f32, linear: vec4f, turn: mat3x3f, at: array<vec4f, 32> } // at: direction to the second game, how far from the middle, brightness
@group(0) @binding(0) var<uniform> info: Info;
@group(0) @binding(1) var clean: texture_2d_array<f32>;
@group(0) @binding(2) var hud: texture_2d_array<f32>;                // colour times opacity, opacity
@group(0) @binding(3) var scope: texture_2d_array<f32>;              // the black of a sniper scope
@group(0) @binding(4) var smp: sampler;
@group(0) @binding(5) var<storage, read_write> outp: array<u32>;

fn light(c: vec3f) -> vec3f { return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045)); }
fn stored(c: vec3f) -> vec3f { return select(1.055 * pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308)); }

// the finished picture of a game, in linear light. Its world is taken from `seen`, the HUD stays where it is
fn game(s: u32, u: vec2f, seen: vec2f) -> vec3f {
  let c = textureSampleLevel(clean, smp, seen, s, 0.0).rgb; let h = textureSampleLevel(hud, smp, u, s, 0.0); let open = 1.0 - textureSampleLevel(scope, smp, u, s, 0.0).r;
  if (info.linear[s] > 0.5) { return light(c) * open * (1.0 - h.a) + light(h.rgb); }
  return light(min(c * open * (1.0 - h.a) + h.rgb, vec3f(1.0)));
}

@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= info.w || id.y >= info.h) { return; }
  let u = (vec2f(id.xy) + 0.5) / vec2f(f32(info.w), f32(info.h)); let p = vec2f((u.x - 0.5) * info.wide, 0.5 - u.y); let px = 1.0 / f32(info.h);
  var second = 0.0; var glow = vec3f(0.0);
  for (var i = 0u; i < info.n; i++) {
    let m = info.at[i]; let off = dot(p, m.xy) - m.z; second += clamp(off / px + 0.5, 0.0, 1.0);
    let d = abs(off) * 720.0; glow += vec3f(1.0) * exp(-d * d / 2.6) * 1.1 + vec3f(0.55, 0.75, 1.0) * (exp(-d / 7.0) * 0.16 + exp(-d / 40.0) * 0.035 * m.w);
  }
  let q = info.turn * vec3f(u.x * 2.0 - 1.0, 1.0 - u.y * 2.0, 1.0); let other = vec2f(q.x / q.z + 1.0, 1.0 - q.y / q.z) * 0.5;
  // no line across the crosshair: that is where the enemies are
  let n = f32(info.n); let sum = mix(game(0u, u, u), game(1u, u, other), second / n) + glow / n * smoothstep(0.03, 0.085, length(p));
  outp[id.y * info.w + id.x] = pack4x8unorm(vec4f(stored(min(sum, vec3f(1.0))), 1.0));
}
