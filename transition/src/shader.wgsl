// Drawing the pieces. `side` = the cameras of the recorded frame, `sub.cam` = the camera of this pass.
struct Cam { pos: vec4f, fwd: vec4f, right: vec4f, up: vec4f }      // pos is relative to the shared eye; w of fwd/right = tan of half fov x/y
struct G { eye: vec4f, side: array<Cam, 2>, size: vec4f, opt: vec4f }
struct Piece { model: mat4x4f, fit: vec4f, ext: vec4f, a: vec4f, b: vec4f }
// a: alpha, moving, weapon, outline   b: flash, hole fill, hole line, grid step
struct Sub { jit: vec2f, base: u32, pad: u32, cam: Cam }
@group(0) @binding(0) var<uniform> g: G;
@group(0) @binding(1) var<storage, read> pieces: array<Piece>;
@group(0) @binding(2) var<storage, read> sides: array<vec2u>;
@group(1) @binding(0) var<uniform> sub: Sub;
@group(2) @binding(0) var col: texture_2d_array<f32>;
@group(2) @binding(1) var smp: sampler;
@group(2) @binding(2) var<storage, read> corners: array<vec4f>;
@group(2) @binding(3) var<storage, read> quads: array<vec2u>;
@group(2) @binding(4) var<storage, read> fills: array<vec4u>;

struct VO { @builtin(position) p: vec4f, @location(0) uv: vec2f, @location(1) w: vec3f, @location(2) @interpolate(flat) i: vec4u, @location(3) @interpolate(flat) c: vec3f }
const SKIP = 0xffffffffu; // cables and other thin things: no outline
const OUT = vec4f(2.0, 2.0, 2.0, 1.0);
fn cxy(c: u32) -> vec2f { return array<vec2f, 4>(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0))[c]; }
fn pxy(pix: u32) -> vec2f { let w = u32(g.size.x); return vec2f(f32(pix % w), f32(pix / w)); }
// point on the side's picture and 1/depth -> eye-relative world, or view space for the weapon
fn unproject(s: u32, uv: vec2f, iz: f32, wpn: bool) -> vec3f {
  let c = g.side[s]; let k = vec2f((uv.x * 2.0 - 1.0) * c.fwd.w, (1.0 - uv.y * 2.0) * c.right.w);
  if (wpn) { return vec3f(k, 1.0) / iz; }
  return c.pos.xyz + (c.fwd.xyz + c.right.xyz * k.x + c.up.xyz * k.y) / iz;
}
fn project(at: vec3f, s: u32, wpn: bool) -> vec4f {
  var q: vec4f; var p = at;
  if (wpn) { let c = g.side[s]; q = vec4f(p.x / c.fwd.w, p.y / c.right.w, 0.5 * p.z + 0.5, p.z); }
  else { p -= sub.cam.pos.xyz; let z = dot(p, sub.cam.fwd.xyz); q = vec4f(dot(p, sub.cam.right.xyz) / sub.cam.fwd.w, dot(p, sub.cam.up.xyz) / sub.cam.right.w, 0.5, z); }
  return vec4f(q.xy + sub.jit * q.w, q.zw);
}

@vertex fn vs_quad(@builtin(vertex_index) vi: u32) -> VO {
  var o: VO; let q = quads[vi / 4u]; let pix = q.x & 0x3fffffu; let s = (q.x >> 22u) & 1u;
  let pc = pieces[sub.base + q.y]; o.p = OUT;
  if (pc.a.x <= 0.0) { return o; }
  let c = vi % 4u; let wpn = pc.a.z > 0.5;
  let xy = pxy(pix) + cxy(c); o.uv = xy / g.size.xy;
  // the border of the picture goes on outside, so that a moved slab has no cut edge
  let ov = select(vec2f(0.0), vec2f(-0.02), xy < vec2f(0.5)) + select(vec2f(0.0), vec2f(0.02), xy > g.size.xy - 0.5);
  var w = unproject(s, o.uv + ov, corners[pix + s * u32(g.size.z)][c], wpn);
  if (pc.a.y > 0.5) { w = (pc.model * vec4f(w, 1.0)).xyz; }
  o.w = w; o.p = project(w, s, wpn); o.p.z *= 1.0 + pc.ext.w; o.i = vec4u(pix, s, q.y, q.x >> 23u); return o;
}
struct FO { @location(0) c: vec4f, @location(1) id: u32 }
@fragment fn fs_quad(v: VO) -> FO {
  let pc = pieces[sub.base + v.i.z];
  var c: vec3f;
  if (pc.a.y > 0.5) { c = textureSampleLevel(col, smp, v.uv, v.i.y, 0.0).rgb; } else { let w = u32(g.size.x); c = textureLoad(col, vec2u(v.i.x % w, v.i.x / w), v.i.y, 0).rgb; }
  c += (vec3f(1.0, 0.93, 0.8) - c * 0.4) * pc.b.x;
  return FO(vec4f(c, 1.0), select(v.i.z + 1u, SKIP, (v.i.w & 2u) != 0u));
}

// watertight copy of the resting pieces, pushed back: closes the cracks when the two cameras differ
@vertex fn vs_under(@builtin(vertex_index) vi: u32) -> VO {
  var o: VO; let q = quads[vi / 4u]; let pix = q.x & 0x3fffffu; let s = (q.x >> 22u) & 1u;
  let pc = pieces[sub.base + q.y]; o.p = OUT;
  if (pc.a.x < 1.0 || pc.a.y > 0.5 || pc.a.z > 0.5) { return o; }
  let c = vi % 4u; let xy = pxy(pix) + cxy(c); o.uv = xy / g.size.xy;
  // the border of the picture is stretched outwards
  let ov = select(vec2f(0.0), vec2f(-0.08), xy < vec2f(0.5)) + select(vec2f(0.0), vec2f(0.08), xy > g.size.xy - 0.5);
  var iz = 1e9;
  for (var k = 0u; k < 4u; k++) { let n = clamp(xy - cxy(k), vec2f(0.0), g.size.xy - 1.0); iz = min(iz, corners[u32(n.y) * u32(g.size.x) + u32(n.x) + s * u32(g.size.z)][k]); }
  o.w = unproject(s, o.uv + ov, iz, false); o.p = project(o.w, s, false); o.p.z *= 0.97; o.i = vec4u(pix, s, q.y, 0u); return o;
}
@fragment fn fs_under(v: VO) -> FO {
  let w = i32(g.size.x); let p = vec2i(i32(v.i.x) % w, i32(v.i.x) / w); var best = 1e9; var at = p;
  for (var y = -2; y <= 2; y++) { for (var x = -2; x <= 2; x++) { let n = clamp(p + vec2i(x, y), vec2i(0), vec2i(g.size.xy) - 1); let z = corners[u32(n.y * w + n.x) + v.i.y * u32(g.size.z)].x; if (z < best) { best = z; at = n; } } }
  return FO(vec4f(textureLoad(col, at, v.i.y, 0).rgb, 1.0), v.i.z + 1u);
}

// parts of a slab hidden behind things in front of it
@vertex fn vs_fill(@builtin(vertex_index) vi: u32) -> VO {
  var o: VO; let q = fills[vi / 4u]; let pix = q.x & 0x3fffffu; let s = (q.x >> 22u) & 1u;
  let pc = pieces[sub.base + q.y]; o.p = OUT;
  if (pc.a.x <= 0.0) { return o; }
  o.uv = (pxy(pix) + cxy(vi % 4u)) / g.size.xy; let cm = g.side[s];
  let iz = pc.fit.x * (o.uv.x * 2.0 - 1.0) * cm.fwd.w + pc.fit.y * (1.0 - o.uv.y * 2.0) * cm.right.w + pc.fit.z;
  if (iz <= 1e-5) { return o; }
  // never in front of what is really seen here
  let cr = corners[pix + s * u32(g.size.z)]; let iz2 = min(iz, min(min(cr.x, cr.y), min(cr.z, cr.w)) * 0.997);
  var w = unproject(s, o.uv, select(iz2, iz, pc.a.y > 0.5), false);
  if (pc.a.y > 0.5) { w = (pc.model * vec4f(w, 1.0)).xyz; }
  o.w = w; o.p = project(w, s, false); o.p.z *= 1.0 + pc.ext.w; o.i = vec4u(pix, s, q.y, 0u); o.c = unpack4x8unorm(q.z).rgb; return o;
}
@fragment fn fs_fill(v: VO) -> FO {
  let pc = pieces[sub.base + v.i.z];
  return FO(vec4f(v.c + (vec3f(1.0, 0.93, 0.8) - v.c * 0.4) * pc.b.x, 1.0), v.i.z + 1u);
}

// thickness of the slab
@vertex fn vs_side(@builtin(vertex_index) vi: u32) -> VO {
  var o: VO; let q = sides[vi / 4u]; let pix = q.x & 0x3fffffu; let s = (q.x >> 22u) & 1u; let d = (q.x >> 23u) & 3u;
  let pc = pieces[sub.base + q.y]; o.p = OUT;
  if (pc.a.x <= 0.0 || pc.a.y < 0.5) { return o; }
  let k = vi % 4u; let c = select((d + 1u) & 3u, d, k == 0u || k == 3u); let wpn = pc.a.z > 0.5;
  let uv = (pxy(pix) + cxy(c)) / g.size.xy;
  var w = unproject(s, uv, corners[pix + s * u32(g.size.z)][c], wpn);
  if (k >= 2u) { w += pc.ext.xyz; }
  w = (pc.model * vec4f(w, 1.0)).xyz;
  o.uv = (pxy(pix) + 0.5) / g.size.xy; o.w = w; o.p = project(w, s, wpn); o.p.z *= 0.985 * (1.0 + pc.ext.w); /* where a wall stands exactly at the side of the slab, the wall is seen */ o.i = vec4u(pix, s, q.y, d); o.c = vec3f(f32(k >= 2u)); return o;
}
@fragment fn fs_side(v: VO) -> FO {
  let pc = pieces[sub.base + v.i.z];
  let c = textureSampleLevel(col, smp, v.uv, v.i.y, 0.0).rgb;
  let k = array<f32, 4>(0.80, 0.50, 0.34, 0.58)[v.i.w];
  return FO(vec4f(mix(c, vec3f(0.62, 0.55, 0.46), 0.35) * k, 1.0), v.i.z + 1u);
}

// empty viewport: dark, with a floor grid
struct FS { @builtin(position) p: vec4f, @location(0) uv: vec2f }
@vertex fn vs_full(@builtin(vertex_index) vi: u32) -> FS { let q = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u)); return FS(vec4f(q * 2.0 - 1.0, 0.0, 1.0), vec2f(q.x, 1.0 - q.y)); }
fn grid(c: vec2f, s: f32, wd: vec2f, px: f32) -> f32 { let d = abs(fract(c / s - 0.5) - 0.5) * s / max(wd, vec2f(1e-5)); let l = clamp(vec2f(px) + 0.5 - d, vec2f(0.0), vec2f(1.0)); return max(l.x, l.y); }
@fragment fn fs_void(v: FS) -> FO {
  let uv = v.uv - sub.jit * vec2f(0.5, -0.5);
  let r = sub.cam.fwd.xyz + sub.cam.right.xyz * (uv.x * 2.0 - 1.0) * sub.cam.fwd.w + sub.cam.up.xyz * (1.0 - uv.y * 2.0) * sub.cam.right.w;
  var c = mix(vec3f(0.215, 0.22, 0.235), vec3f(0.12, 0.122, 0.13), uv.y);
  let t = g.opt.x / -r.z; let w = g.eye.xy + sub.cam.pos.xy + r.xy * max(t, 0.0); let fw = fwidth(w);
  if (r.z < -0.002) { let fade = exp(-t / 2200.0); c += vec3f(0.12, 0.125, 0.14) * (grid(w, 64.0, fw, 0.5 * g.opt.y) * 0.6 + grid(w, 512.0, fw, 0.8 * g.opt.y)) * fade; }
  return FO(vec4f(c, 0.0), 0u); // no opacity: nothing is known about this pixel
}

// the place of a piece that is out: dark glass with the wireframe of the surface
@vertex fn vs_hole(@builtin(vertex_index) vi: u32) -> VO { return hole(vi); }
fn hole(vi: u32) -> VO {
  var o: VO; let q = quads[vi / 4u]; let pix = q.x & 0x3fffffu; let s = (q.x >> 22u) & 1u;
  let pc = pieces[sub.base + q.y]; o.p = OUT;
  if (pc.b.y <= 0.0 && pc.b.z <= 0.0) { return o; }
  let c = vi % 4u; let wpn = pc.a.z > 0.5; o.uv = (pxy(pix) + cxy(c)) / g.size.xy;
  o.w = unproject(s, o.uv, corners[pix + s * u32(g.size.z)][c], wpn);
  o.p = project(o.w, s, wpn); o.p.z *= select(0.98, 1.02, s == 1u); o.i = vec4u(pix, s, q.y, q.x >> 23u); return o;
}
@fragment fn fs_hole(v: VO) -> @location(0) vec4f {
  let pc = pieces[sub.base + v.i.z]; let n = normalize(cross(dpdx(v.w), dpdy(v.w)));
  var w = v.w + g.eye.xyz; if (pc.a.z > 0.5) { w = v.w; }
  let fw = fwidth(w); let s = pc.b.w;
  let d = abs(fract(w / s - 0.5) - 0.5) * s / max(fw, vec3f(1e-5));
  var l = 0.0;
  if (abs(n.x) < 0.8) { l = max(l, clamp(g.opt.y + 0.1 - d.x, 0.0, 1.0)); } if (abs(n.y) < 0.8) { l = max(l, clamp(g.opt.y + 0.1 - d.y, 0.0, 1.0)); } if (abs(n.z) < 0.8) { l = max(l, clamp(g.opt.y + 0.1 - d.z, 0.0, 1.0)); }
  l *= 0.42; if ((v.i.w & 1u) == 1u) { l = 1.0; } else if ((v.i.w & 4u) != 0u) { l = max(l, clamp(g.opt.y - 1.0, 0.0, 1.0)); }
  let la = l * pc.b.z * 0.85; let fa = pc.b.y * select(0.80, 0.0, pc.a.z > 0.5) * (1.0 - la);
  let shade = 0.115 + 0.05 * abs(dot(n, normalize(vec3f(0.4, 0.3, 0.85))));
  return vec4f(vec3f(shade, shade * 1.03, shade * 1.12) * fa + vec3f(0.62, 0.70, 0.82) * la, fa + la);
}

// the place of the weapon: solid, nothing behind it shines through
@vertex fn vs_solid(@builtin(vertex_index) vi: u32) -> VO { var o = hole(vi); if (pieces[sub.base + quads[vi / 4u].y].b.y <= 0.0) { o.p = OUT; } return o; }
@fragment fn fs_solid(v: VO) -> FO {
  let fw = max(fwidth(v.w), vec3f(1e-5)); let s = pieces[sub.base + v.i.z].b.w; let d = abs(fract(v.w / s - 0.5) - 0.5) * s / fw;
  let l = max(clamp(g.opt.y + 0.1 - d.x, 0.0, 1.0), clamp(g.opt.y + 0.1 - d.y, 0.0, 1.0));
  return FO(vec4f(mix(vec3f(0.125, 0.13, 0.142), vec3f(0.62, 0.70, 0.82), l * 0.36), 1.0), 0u);
}

// thin selection outline
@group(3) @binding(0) var ids: texture_2d<u32>;
@fragment fn fs_outline(v: FS) -> @location(0) vec4f {
  let p = vec2i(v.p.xy); let m = vec2i(g.size.xy) - 1; let me = textureLoad(ids, p, 0).x;
  if (me == SKIP) { discard; }
  var a = 0.0; var o = array<vec2i, 8>(vec2i(1, 0), vec2i(-1, 0), vec2i(0, 1), vec2i(0, -1), vec2i(1, 1), vec2i(-1, 1), vec2i(1, -1), vec2i(-1, -1));
  var mine = 0.0; if (me > 0u) { mine = pieces[sub.base + me - 1u].a.w; }
  let r = i32(ceil(max(1.0, g.opt.y) - 0.01));
  for (var k = 0; k < 8 * r; k++) { let id = textureLoad(ids, clamp(p + o[k % 8] * (k / 8 + 1), vec2i(0), m), 0).x; let f = clamp(max(1.0, g.opt.y) - f32(k / 8), 0.0, 1.0);
    if (id != me && id != SKIP) { a = max(a, mine * f); if (id > 0u) { a = max(a, pieces[sub.base + id - 1u].a.w * f); } } }
  if (a <= 0.0) { discard; }
  return vec4f(vec3f(1.0, 0.56, 0.12) * a, a);
}

struct GV { @builtin(position) p: vec4f, @location(0) c: vec4f }
@vertex fn vs_giz(@location(0) p: vec4f, @location(1) c: vec4f) -> GV { return GV(vec4f(p.xy + sub.jit * p.w, p.zw), c); }
@fragment fn fs_giz(v: GV) -> @location(0) vec4f { return vec4f(v.c.rgb * v.c.a, v.c.a); }
