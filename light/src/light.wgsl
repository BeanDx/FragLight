struct U {
    vp: mat4x4f,
    sun_vp: mat4x4f,
    pos: vec4f,   // camera, time in seconds
    fwd: vec4f,   // w = tangent of half the width
    right: vec4f, // w = tangent of half the height
    up: vec4f,    // w = frame number
    sun: vec4f,   // to the sun, w = units per texel of the shadow map
    sun_col: vec4f, // w = depth range of the shadow map
    size: vec4f,
    a: vec4f,     // sun boost, shade, occlusion, bounce
    b: vec4f,     // shafts, haze, bloom, exposure
    c: vec4f,     // clouds, saturation, contrast, debug
    d: vec4f,     // how many lights, how many clouds of smoke, rain, height of the floor under the camera
    e: vec4f,     // light of smoke, glow of lights, is there fire, how much of a new frame goes into the averages
    mir_vp: mat4x4f,  // the camera under that floor, looking up
    rain_vp: mat4x4f, // from the sky straight down
    prev_vp: mat4x4f, // the camera of the frame before
    f: vec4f,     // may there be smoke or dust that the list of smokes does not know, seconds since the frame before, how long a shadow may be missing, -
}
@group(0) @binding(0) var<uniform> u: U;

const PI = 3.14159265;

fn hash(p: vec2f) -> f32 {
    // interleaved gradient noise, another one on every frame
    let q = p + 5.588238 * (u.up.w % 64.0);
    return fract(52.9829189 * fract(dot(q, vec2f(0.06711056, 0.00583715))));
}
// kind of a pixel: 0 sky, 1 map, 2 thing, 3 weapon; between 1 and 2 it is a little of both, so that a board on a wall
// doesn't jump from one to the other with the steps of the recorded depth
fn thing(k: f32) -> f32 { return clamp(k - 1.0, 0.0, 1.0); }
fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
fn ray(uv: vec2f) -> vec3f {
    let n = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    return u.fwd.xyz + u.right.xyz * n.x * u.fwd.w + u.up.xyz * n.y * u.right.w;
}
const WIDE_MIR = 1.5;
fn world(uv: vec2f, z: f32) -> vec3f { return u.pos.xyz + ray(uv) * z; }
fn to_lin(c: vec3f) -> vec3f { return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045)); }
fn to_srgb(c: vec3f) -> vec3f { return select(1.055 * pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308)); }

// ---------------------------------------------------------------- the map as the camera and as the sun see it
struct VO { @builtin(position) p: vec4f, @location(0) n: vec3f, @location(1) z: f32 }
@vertex fn vs_cam(@location(0) p: vec3f, @location(1) n: vec4f) -> VO {
    var o: VO;
    o.p = u.vp * vec4f(p, 1.0);
    o.n = n.xyz;
    o.z = dot(p - u.pos.xyz, u.fwd.xyz);
    return o;
}
// what the game didn't draw there (holes in leaves, glass, painted signs) is looked through: the recorded depth knows
@group(0) @binding(1) var seen: texture_2d<f32>;
@fragment fn fs_cam(i: VO) -> @location(0) vec4f {
    let zr = textureLoad(seen, vec2i(i.p.xy), 0).r * 255.0 * 8.0;
    if i.z < zr - 5.5 - 0.0015 * zr - min(fwidth(i.z), 12.0) { discard; }
    return vec4f(normalize(i.n), i.z);
}
@vertex fn vs_rain(@location(0) p: vec3f) -> @builtin(position) vec4f { return u.rain_vp * vec4f(p, 1.0); }
// one light, one side of its cube
@group(0) @binding(2) var<uniform> side: mat4x4f;
@vertex fn vs_lamp(@location(0) p: vec3f) -> @builtin(position) vec4f { return side * vec4f(p, 1.0); }
// the map in the mirror of a puddle, for what the screen itself doesn't show
@group(0) @binding(3) var sun_t: texture_depth_2d;
@group(0) @binding(4) var sun_s: sampler_comparison;
struct MO { @builtin(position) p: vec4f, @location(0) n: vec3f, @location(1) w: vec3f, @location(2) c: vec3f }
@vertex fn vs_mir(@location(0) p: vec3f, @location(1) n: vec4f, @location(2) c: vec4f) -> MO { return MO(u.mir_vp * vec4f(p, 1.0), n.xyz, p, c.rgb); }
@fragment fn fs_mir(i: MO) -> @location(0) vec4f {
    if i.w.z < u.d.w + 1.0 { discard; }
    let eye = vec3f(u.pos.xy, 2.0 * u.d.w - u.pos.z);
    var n = normalize(i.n);
    if dot(n, i.w - eye) > 0.0 { n = -n; }
    let q = u.sun_vp * vec4f(i.w + n * 2.0 + u.sun.xyz * 2.0, 1.0);
    let s = textureSampleCompareLevel(sun_t, sun_s, vec2f(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5), q.z) * max(dot(n, u.sun.xyz), 0.0);
    let c = i.c * (u.sun_col.rgb * s * 3.4 + vec3f(0.62, 0.70, 0.80) * (0.75 + 0.25 * n.z));
    return vec4f(c, length(i.w - eye));
}
@vertex fn vs_sun(@location(0) p: vec3f) -> @builtin(position) vec4f { return u.sun_vp * vec4f(p, 1.0); }
