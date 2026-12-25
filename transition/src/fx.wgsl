// The transitions without pieces. Every pixel of both games is a small quad in the world; a style says where it goes at a
// moment. Styles that break the finished picture itself get both pictures first and lay them out again.
struct Cam { pos: vec4f, fwd: vec4f, right: vec4f, up: vec4f }      // pos is relative to the shared eye; w of fwd/right = tan of half fov x/y
// eye: place in the world, style   focus: point of the kill, relative to the eye, and the size of the scene
// size: width, height, a pixel of a 720p picture, width of the video for its height   spot: the focus on the picture, HUD of the sides in linear light
struct G { side: array<Cam, 2>, eye: vec4f, focus: vec4f, size: vec4f, spot: vec4f, tint: vec4f }
struct Sub { jit: vec2f, t: f32, pad: f32, drift: vec4f, cam: Cam }
@group(0) @binding(0) var<uniform> g: G;
@group(0) @binding(1) var<uniform> sub: Sub;
@group(1) @binding(0) var col: texture_2d_array<f32>;
@group(1) @binding(1) var smp: sampler;
@group(1) @binding(2) var<storage, read> px: array<vec2u>;           // 1/depth (below zero: weapon), normal

const SCAN = 1u; const TILES = 2u; const GYRO = 3u; const CUBES = 4u;
const PI = 3.14159265;
const OUT = vec4f(2.0, 2.0, 2.0, 1.0);

fn sat(x: f32) -> f32 { return clamp(x, 0.0, 1.0); }
fn ease(x: f32) -> f32 { let t = sat(x); return t * t * (3.0 - 2.0 * t); }
fn hash(p: vec3f) -> f32 { var q = fract(p * vec3f(0.1031, 0.1030, 0.0973)); q += dot(q, q.yxz + 33.33); return fract((q.x + q.y) * q.z); }
fn light(c: vec3f) -> vec3f { return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045)); }
fn stored(c: vec3f) -> vec3f { return select(1.055 * pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308)); }
fn turn(v: vec3f, k: vec3f, a: f32) -> vec3f { let c = cos(a); let s = sin(a); return v * c + cross(k, v) * s + k * dot(k, v) * (1.0 - c); }
fn style() -> u32 { return u32(g.eye.w); }

// ---- the world ----

struct Point { p: vec3f, n: vec3f, wpn: bool, sky: bool }
fn at(s: u32, pix: vec2i) -> vec2u { let m = vec2i(g.size.xy) - 1; let q = clamp(pix, vec2i(0), m); return px[u32(q.y) * u32(g.size.x) + u32(q.x) + s * u32(g.size.x * g.size.y)]; }
fn normal(v: u32) -> vec3f {
  let e = unpack2x16snorm(v); var n = vec3f(e, 1.0 - abs(e.x) - abs(e.y));
  if (n.z < 0.0) { n = vec3f((1.0 - abs(n.yx)) * select(vec2f(-1.0), vec2f(1.0), n.xy >= vec2f(0.0)), n.z); }
  return normalize(n);
}
// the weapon goes with the camera of the pass and has a space of its own: right, ahead, up
fn aside(r: vec3f) -> vec3f { return vec3f(dot(r, sub.cam.right.xyz), dot(r, sub.cam.fwd.xyz), dot(r, sub.cam.up.xyz)); }
fn back(p: vec3f) -> vec3f { return sub.cam.pos.xyz + sub.cam.right.xyz * p.x + sub.cam.fwd.xyz * p.y + sub.cam.up.xyz * p.z; }
fn home(q: Point) -> vec3f { return select(g.eye.xyz, vec3f(0.0), q.wpn); }
// a point of a recorded picture in the world, relative to the shared eye, or in the space of the weapon
fn unproject(s: u32, uv: vec2f, iz: f32) -> vec3f {
  let c = g.side[s]; var k = vec2f((uv.x * 2.0 - 1.0) * c.fwd.w, (1.0 - uv.y * 2.0) * c.right.w);
  if (iz < 0.0) { k += select(sub.drift.xy, sub.drift.zw, s == 1u); return vec3f(k.x, 1.0, k.y) / -iz; }
  return c.pos.xyz + (c.fwd.xyz + c.right.xyz * k.x + c.up.xyz * k.y) / iz;
}
fn project(p: vec3f, wpn: bool) -> vec4f {
  let q = select(p, back(p), wpn) - sub.cam.pos.xyz; let z = dot(q, sub.cam.fwd.xyz);
  return vec4f(vec2f(dot(q, sub.cam.right.xyz) / sub.cam.fwd.w, dot(q, sub.cam.up.xyz) / sub.cam.right.w) + sub.jit * z, select(0.45, 0.45 + 0.5 * z, wpn), z);
}
fn point(s: u32, pix: vec2i) -> Point {
  let d = at(s, pix); let iz = bitcast<f32>(d.x);
  let n = normal(d.y); return Point(unproject(s, (vec2f(pix) + 0.5) / g.size.xy, iz), select(n, aside(n), iz < 0.0), iz < 0.0, iz > 0.0 && iz < 1.0 / 6500.0);
}
// how far from the kill, 0 there to about 1 at the edge of the scene. The weapon has its own time: from the muzzle to the hands
fn far(q: Point, p: vec3f) -> f32 {
  if (q.wpn) { return 0.55 - 0.3 * sat(p.y / 40.0); }
  if (q.sky) { return 0.95 + 0.2 * normalize(p).z; }
  return min(length(p - g.focus.xyz) / g.focus.w, 1.15);
}
// size of a cell, so that it looks about equally big near and far
fn cell(q: Point, share: f32, least: f32) -> f32 { return max(exp2(round(log2(length(q.p - select(sub.cam.pos.xyz, vec3f(0.0), q.wpn)) * share))), select(least, 1.5, q.wpn)); }

struct Moved { p: vec3f, show: bool, moved: bool, glow: f32, shade: f32 }
fn front() -> f32 { return 1.36 * (1.0 - pow(1.0 - sub.t, 1.35)) - 0.02; }

// `v` = a corner of the pixel whose middle is `q`
fn warp(s: u32, q: Point, v: vec3f) -> Moved {
  let old = s == 0u; let t = sub.t; let a = far(q, q.p); let world = q.p + home(q);
  var m = Moved(v, true, false, 0.0, 1.0);
  switch style() {
    case SCAN: {
      let x = front() - a; let c = cell(q, 0.045, 4.0); let h = hash(floor(world / c));
      let push = exp(-(x * x) / 0.0028) * h * h * c * 1.1;
      m.p = v + q.n * push; m.moved = push > 0.02 * c;
    }
    case TILES: {
      let c = cell(q, 0.14, 8.0); let b = abs(q.n);
      // tiles lie in the plane that the surface is closest to
      var n = vec3f(0.0, 0.0, 1.0); var u = vec3f(1.0, 0.0, 0.0); var w = vec3f(0.0, 1.0, 0.0);
      if (b.x > b.y && b.x > b.z) { n = vec3f(1.0, 0.0, 0.0); u = vec3f(0.0, 0.0, 1.0); } else if (b.y > b.z) { n = vec3f(0.0, 1.0, 0.0); w = vec3f(0.0, 0.0, 1.0); }
      let id = floor(vec2f(dot(world, u), dot(world, w)) / c); let h = hash(vec3f(id, dot(n, vec3f(1.0, 2.0, 3.0)) + c));
      let k = ease((t - a * 0.46 - h * 0.12) / 0.32); let turned = PI * k;
      let mid = v + u * ((id.x + 0.5) * c - dot(v + home(q), u)) + w * ((id.y + 0.5) * c - dot(v + home(q), w));
      m.p = mid + turn(v - mid, select(u, w, h > 0.5), select(turned - PI, turned, old)) + n * sign(dot(n, q.n) + 1e-4) * sin(turned) * c * 0.5;
      m.show = (k < 0.5) == old; m.moved = k > 0.0 && k < 1.0; m.glow = sin(turned); m.shade = mix(1.0, 0.3 + 0.7 * abs(cos(turned)), m.glow);
    }
    case CUBES: {
      let c = cell(q, 0.15, 10.0); let id = floor(world / c); let h = hash(id + c); let mid = (id + 0.5) * c - home(q);
      let axis = normalize(vec3f(h - 0.5, hash(id.zxy) - 0.5, 0.35)); let out = normalize(vec3f(select(mid.xy - g.focus.xy, vec2f(0.0), q.wpn), 1.0));
      if (old) {
        let u = sat((t - a * 0.34 - h * 0.13) / 0.3); let k = 1.0 - u * u;
        m.p = mid + turn(v - mid, axis, u * u * 3.5) * k + (vec3f(0.0, 0.0, 2.4) + out * 0.8) * c * u * u; m.show = k > 0.02; m.moved = u > 0.0; m.glow = u;
      } else {
        let u = sat((t - 0.2 - a * 0.33 - h * 0.13) / 0.28); let b = 1.0 - u; let k = 1.0 - b * b * b;
        m.p = mid + turn(v - mid, axis, -b * b * 3.0) * k + vec3f(0.0, 0.0, 2.6) * c * b * b; m.show = u > 0.0; m.moved = u < 1.0; m.glow = b;
      }
    }
    default: {}
  }
  return m;
}

struct VO { @builtin(position) p: vec4f, @location(0) uv: vec2f, @location(1) w: vec3f, @location(2) @interpolate(flat) i: vec4u, @location(3) @interpolate(flat) s: vec2f }
// instances: 0, 1 = the sides as the style moves them, 2, 3 = as they are
@vertex fn vs_mesh(@builtin(vertex_index) vi: u32, @builtin(instance_index) inst: u32) -> VO {
  var o: VO; o.p = OUT; let pix = vi / 4u; let w = u32(g.size.x); let xy = vec2i(i32(pix % w), i32(pix / w)); let s = inst & 1u;
  let q = point(s, xy); let c = array<vec2i, 4>(vec2i(0, 0), vec2i(1, 0), vec2i(1, 1), vec2i(0, 1))[vi % 4u];
  // depth of the corner: the mean of the pixels around it on the same surface
  let own = bitcast<f32>(at(s, xy).x); var sum = 0.0; var n = 0.0;
  for (var k = 0; k < 4; k++) {
    let a = xy + c - vec2i(k & 1, k >> 1u); if (a.x < 0 || a.y < 0 || a.x >= i32(g.size.x) || a.y >= i32(g.size.y)) { continue; }
    let z = bitcast<f32>(at(s, a).x); if (abs(z / own - 1.0) < 0.08) { sum += z; n += 1.0; }
  }
  o.uv = (vec2f(xy) + vec2f(c)) / g.size.xy; let v = unproject(s, o.uv, sum / n);
  var m = Moved(v, true, false, 0.0, 1.0);
  if (inst < 2u) { m = warp(s, q, v); }
  if (!m.show) { return o; }
  // the border of a resting picture goes on outside: the cameras are not quite the same
  if (!m.moved) { let ov = select(vec2f(0.0), vec2f(-0.03), xy + c == vec2i(0)) + select(vec2f(0.0), vec2f(0.03), xy + c == vec2i(g.size.xy)); m.p = unproject(s, o.uv + ov, sum / n); }
  o.p = project(m.p, q.wpn); o.w = v + home(q); o.i = vec4u(pix, inst, u32(q.wpn) | (u32(q.sky) << 1u) | (u32(m.moved) << 2u), 0u); o.s = vec2f(m.glow, m.shade); return o;
}

struct FO { @location(0) c: vec4f, @location(1) glow: vec4f }
// lines of a grid on a surface
fn lines(w: vec3f, n: vec3f, s: f32, wide: f32) -> f32 {
  let fw = max(fwidth(w), vec3f(1e-4)); let d = abs(fract(w / s - 0.5) - 0.5) * s / fw; var l = 0.0;
  if (abs(n.x) < 0.8) { l = max(l, sat(wide + 0.5 - d.x)); } if (abs(n.y) < 0.8) { l = max(l, sat(wide + 0.5 - d.y)); } if (abs(n.z) < 0.8) { l = max(l, sat(wide + 0.5 - d.z)); }
  return l * (1.0 - sat(max(fw.x, max(fw.y, fw.z)) / s * 3.0 - 0.6));
}
fn scanned(c: vec3f, s: u32, a: f32, l: f32) -> FO {
  // the light runs ahead: first lines over the old world, then only lines, then the new one fills them
  let x = front() - a; let k = select(1.0 - ease(x / 0.2), ease((x + 0.17) / 0.17), s == 0u); let hot = exp(-x * x / 0.00006) + 0.06 * exp(-abs(x) / 0.025);
  let dark = mix(c, vec3f(0.02, 0.035, 0.05) + c * 0.16, k * 0.92);
  return FO(vec4f(dark, 1.0), vec4f(g.tint.rgb * (l * k * k * 0.5 + hot * 0.75), 1.0));
}
@fragment fn fs_mesh(v: VO) -> FO {
  let s = v.i.y & 1u; let w = u32(g.size.x); var c: vec3f;
  if ((v.i.z & 4u) != 0u) { c = textureSampleLevel(col, smp, v.uv, s, 0.0).rgb; } else { c = textureLoad(col, vec2u(v.i.x % w, v.i.x / w), s, 0).rgb; }
  let xy = vec2i(vec2u(v.i.x % w, v.i.x / w)); let q = point(s, xy); let size = max(length(q.p) * select(0.045, 0.09, q.wpn), select(4.0, 0.5, q.wpn));
  let l = lines(v.w, q.n, exp2(round(log2(size))), 0.7 * g.size.z) * f32(!q.sky);
  if (v.i.y >= 2u) { return FO(vec4f(c, 1.0), vec4f(0.0)); }
  if (style() == SCAN) {
    let a = far(q, v.w - home(q)); if ((front() > a) != (s == 1u)) { discard; }
    return scanned(c, s, a, l);
  }
  var rim = 0.0;
  if (style() == TILES || style() == CUBES) {
    let b = cell(q, select(0.15, 0.14, style() == TILES), select(10.0, 8.0, style() == TILES)); rim = lines(v.w, q.n, b, 1.1 * g.size.z);
  }
  let k = v.s.x; let f = c * v.s.y;
  return FO(vec4f(mix(f, f * (1.0 + g.tint.rgb * 0.5), k), 1.0), vec4f(g.tint.rgb * (rim * k * 0.75 + pow(k, 3.0) * 0.06), 1.0));
}

// what is behind everything: where a side lies still, its own picture (closes the cracks between two cameras), else the empty world
struct FS { @builtin(position) p: vec4f, @location(0) uv: vec2f, @location(1) @interpolate(flat) i: u32 }
@vertex fn vs_full(@builtin(vertex_index) vi: u32, @builtin(instance_index) i: u32) -> FS { let q = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u)); return FS(vec4f(q * 2.0 - 1.0, 0.0, 1.0), vec2f(q.x, 1.0 - q.y), i); }
@fragment fn fs_under(v: FS) -> FO {
  let xy = vec2i(v.p.xy);
  if (v.i >= 2u) { return FO(vec4f(textureLoad(col, xy, i32(v.i & 1u), 0).rgb, 1.0), vec4f(0.0)); }
  let q0 = point(0u, xy); let q1 = point(1u, xy); let c0 = textureLoad(col, xy, 0, 0).rgb; let c1 = textureLoad(col, xy, 1, 0).rgb;
  if (style() == SCAN) { let a = far(q0, q0.p); if (a > front()) { return scanned(c0, 0u, a, 0.0); } return scanned(c1, 1u, far(q1, q1.p), 0.0); }
  let m0 = warp(0u, q0, q0.p); if (m0.show && !m0.moved) { return FO(vec4f(c0, 1.0), vec4f(0.0)); }
  let m1 = warp(1u, q1, q1.p); if (m1.show && !m1.moved) { return FO(vec4f(c1, 1.0), vec4f(0.0)); }
  let r = normalize(sub.cam.fwd.xyz + sub.cam.right.xyz * (v.uv.x * 2.0 - 1.0) * sub.cam.fwd.w + sub.cam.up.xyz * (1.0 - v.uv.y * 2.0) * sub.cam.right.w);
  let c = mix(vec3f(0.035, 0.038, 0.05), vec3f(0.085, 0.09, 0.115), pow(1.0 - abs(r.z), 5.0)); var glow = vec3f(0.0);
  let t = select(-(g.focus.z * 0.0 + 64.0) / r.z, 1e5, r.z > -0.002); let w = (g.eye.xyz + sub.cam.pos.xyz + r * t).xy; let fw = max(fwidth(w), vec2f(1e-4)); let d = abs(fract(w / 64.0 - 0.5) - 0.5) * 64.0 / fw;
  if (t < 9e4) { glow = g.tint.rgb * max(sat(1.0 - d.x), sat(1.0 - d.y)) * exp(-t / 900.0) * 0.16; }
  return FO(vec4f(c, 1.0), vec4f(glow, 1.0));
}

// ---- the finished picture ----

@group(2) @binding(0) var scene0: texture_2d<f32>;
@group(2) @binding(1) var scene1: texture_2d<f32>;
@group(2) @binding(2) var glow0: texture_2d<f32>;
@group(2) @binding(3) var hud: texture_2d_array<f32>;
@group(2) @binding(4) var near: sampler;

// the HUD of a side over a colour
fn over(c: vec3f, h: vec4f, s: u32) -> vec3f {
  if (select(g.spot.z, g.spot.w, s == 1u) > 0.5) { return stored(light(c) * (1.0 - h.a) + light(h.rgb)); }
  return mix(c, h.rgb, h.a);
}
fn whole(s: u32, uv: vec2f) -> vec3f {
  let q = 1.0 - abs(1.0 - fract(uv * 0.5) * 2.0); // the picture goes on mirrored
  let c = select(textureSampleLevel(scene0, near, q, 0.0).rgb, textureSampleLevel(scene1, near, q, 0.0).rgb, s == 1u);
  return over(c, textureSampleLevel(hud, near, q, s, 0.0), s);
}

// the world with the HUD: its rows turn over like the letters of an old station board
@fragment fn fs_world(v: FS) -> FO {
  let c = textureLoad(scene0, vec2i(v.p.xy), 0).rgb; let glow = textureLoad(glow0, vec2i(v.p.xy), 0).rgb;
  let d = (v.uv - g.spot.xy) * vec2f(g.size.w, 1.0); let l = length(d); var uv = v.uv;
  let row = 1.0 / 36.0; let at = 0.2 + 0.42 * l; let k = sat((sub.t - at) / 0.13); let f = cos(PI * k); let s = u32(k > 0.5);
  let mid = (floor(v.uv.y / row) + 0.5) * row; uv.y = mid + (v.uv.y - mid) / max(abs(f), 0.02); let a = f32(abs(uv.y - mid) <= 0.5 * row || k == 0.0 || k == 1.0);
  let h = textureSampleLevel(hud, near, uv, s, 0.0); return FO(vec4f(select(c, over(c, h, s), a > 0.5), 1.0), vec4f(glow, 1.0));
}

// rings that turn over, each around its own axis, seen from in front
@fragment fn fs_gyro(v: FS) -> FO {
  let edge = array<f32, 8>(0.0, 0.1, 0.21, 0.34, 0.49, 0.66, 0.86, 4.0); let p = vec3f((v.uv.x - 0.5) * g.size.w + sub.jit.x * 0.0, 0.5 - v.uv.y, 0.0);
  let eye = vec3f(0.0, 0.0, -1.9); var best = 1e9; var glow = vec3f(0.0); let after = ease((sub.t - 0.35) / 0.3);
  // behind the rings the games go over dark and out of focus
  var c = vec3f(0.0); for (var k = 0; k < 12; k++) { let a = f32(k) * 2.4; let o = vec2f(cos(a), sin(a)) * sqrt(f32(k) + 0.5) * 0.006; c += mix(whole(0u, v.uv + o), whole(1u, v.uv + o), after); }
  c = c / 12.0 * vec3f(0.2, 0.22, 0.27);
  for (var i = 0; i < 7; i++) {
    let j = f32(i); let x = ease((sub.t - 0.02 - j * 0.07) / 0.5); let a = PI * x; let axis = vec3f(cos(j * 0.62 + 0.5), sin(j * 0.62 + 0.5), 0.0);
    let n = turn(vec3f(0.0, 0.0, 1.0), axis, a); let ray = p - eye; let under = dot(n, ray); if (abs(under) < 1e-4) { continue; }
    let l = dot(n, -eye) / under; if (l <= 0.02 || l >= best) { continue; }
    let hit = eye + ray * l; let r = length(hit); if (r < edge[i] || r >= edge[i + 1]) { continue; }
    let s = u32(under < 0.0); let q = turn(hit, axis, select(-a, PI - a, s == 1u)); let m = sin(a); let f = abs(normalize(ray).z * n.z + dot(normalize(ray).xy, n.xy));
    let rim = min(r - edge[i], edge[i + 1] - r) * g.size.y / g.size.z / 1.5; let on = sat(sin(PI * x) * 4.0);
    best = l; c = whole(s, vec2f(q.x / g.size.w + 0.5, 0.5 - q.y)) * mix(1.0, 0.35 + 0.65 * f, on) + exp(-rim * 0.45) * 0.2 * on; glow = g.tint.rgb * sat(1.7 - rim) * on;
  }
  return FO(vec4f(c, 1.0), vec4f(glow, 1.0));
}
