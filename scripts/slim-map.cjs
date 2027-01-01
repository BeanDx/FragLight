// Сжимает карту, выгруженную Source 2 Viewer (glb, сотни МБ: UV, тангенты, цвета), в простой
// бинарный файл для 3D-превью: позиции, нормали и цвет, уже в координатах Source (дюймы, z вверх),
// все меши слиты в один. Читает его src/features/scene3d/engine.js.
// Цвет — из настоящей текстуры материала: она уменьшается до 16×16 и берётся в точке UV вершины.
// Так карта выглядит как макет в своих цветах (песок Dust2, синие двери), а самих текстур в файле нет.
// argv: <in.glb> <out.bin>
// Формат: "S3D2", uint32 вершин, uint32 индексов, uint32 из них сплошных (они первые); float32[3V] позиции; int8[4V] нормали;
// uint8[4V] цвет (линейный RGB, 4-й байт 0); uint32[I] индексы.
// Без текстур (glb без материалов) — цвет серый.
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");

// PNG → RGBA 8 бит (Source 2 Viewer пишет обычные PNG: 8 бит, без чересстрочности)
function decodePng(buf) {
  if (buf.readUInt32BE(0) !== 0x89504e47) throw new Error("не png");
  let o = 8, w = 0, h = 0, depth = 0, type = 0, inter = 0, pal = null, trns = null;
  const idat = [];
  while (o < buf.length) {
    const len = buf.readUInt32BE(o), t = buf.toString("ascii", o + 4, o + 8), d = buf.subarray(o + 8, o + 8 + len);
    if (t === "IHDR") { w = d.readUInt32BE(0); h = d.readUInt32BE(4); depth = d[8]; type = d[9]; inter = d[12]; }
    else if (t === "PLTE") pal = d;
    else if (t === "tRNS") trns = d;
    else if (t === "IDAT") idat.push(d);
    else if (t === "IEND") break;
    o += 12 + len;
  }
  if (depth !== 8 || inter) throw new Error("png: формат");
  const ch = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 }[type];
  if (!ch) throw new Error("png: тип");
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const stride = w * ch, out = Buffer.alloc(w * h * 4);
  let prev = Buffer.alloc(stride), cur = Buffer.alloc(stride);
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)], row = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let x = 0; x < stride; x++) {
      const a = x >= ch ? cur[x - ch] : 0, b = prev[x], c = x >= ch ? prev[x - ch] : 0;
      let v = row[x];
      if (f === 1) v += a;
      else if (f === 2) v += b;
      else if (f === 3) v += (a + b) >> 1;
      else if (f === 4) { const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c); v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c; }
      cur[x] = v & 255;
    }
    for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4, s = x * ch;
      if (type === 6) { out[i] = cur[s]; out[i + 1] = cur[s + 1]; out[i + 2] = cur[s + 2]; out[i + 3] = cur[s + 3]; }
      else if (type === 2) { out[i] = cur[s]; out[i + 1] = cur[s + 1]; out[i + 2] = cur[s + 2]; out[i + 3] = 255; }
      else if (type === 3) { const k = cur[s]; out[i] = pal[k * 3]; out[i + 1] = pal[k * 3 + 1]; out[i + 2] = pal[k * 3 + 2]; out[i + 3] = trns && k < trns.length ? trns[k] : 255; }
      else { out[i] = out[i + 1] = out[i + 2] = cur[s]; out[i + 3] = type === 4 ? cur[s + 1] : 255; }
    }
    [prev, cur] = [cur, prev];
  }
  return { w, h, data: out };
}

// текстура → 16×16 средних цветов в линейном RGB (прозрачные пиксели листвы не в счёт)
const TS = 16;
const toLin = (c) => { c /= 255; return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4); };
const LIN = Float32Array.from({ length: 256 }, (_, i) => toLin(i));
function tiny(img) {
  const acc = new Float64Array(TS * TS * 4);
  const sx = Math.max(1, Math.floor(img.w / 64)), sy = Math.max(1, Math.floor(img.h / 64));
  for (let y = 0; y < img.h; y += sy) {
    const ty = Math.min(TS - 1, Math.floor((y / img.h) * TS));
    for (let x = 0; x < img.w; x += sx) {
      const i = (y * img.w + x) * 4, a = img.data[i + 3] / 255;
      if (a < 0.3) continue;
      const k = (ty * TS + Math.min(TS - 1, Math.floor((x / img.w) * TS))) * 4;
      acc[k] += LIN[img.data[i]]; acc[k + 1] += LIN[img.data[i + 1]]; acc[k + 2] += LIN[img.data[i + 2]]; acc[k + 3]++;
    }
  }
  // пустые клетки (всё прозрачно) — среднее по текстуре
  let r = 0, g = 0, b = 0, n = 0;
  for (let k = 0; k < acc.length; k += 4) { r += acc[k]; g += acc[k + 1]; b += acc[k + 2]; n += acc[k + 3]; }
  const avg = n ? [r / n, g / n, b / n] : [0.5, 0.5, 0.5];
  const t = new Float32Array(TS * TS * 3);
  for (let c = 0; c < TS * TS; c++) {
    const m = acc[c * 4 + 3];
    for (let q = 0; q < 3; q++) t[c * 3 + q] = m ? acc[c * 4 + q] / m : avg[q];
  }
  return t;
}

const K = 1 / 0.0254; // glTF Source 2 Viewer — метры и (y, z, x) от осей Source

function mul(a, b) {
  const o = new Array(16).fill(0);
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) for (let k = 0; k < 4; k++) o[c * 4 + r] += a[k * 4 + r] * b[c * 4 + k];
  return o;
}

function trs(n) {
  if (n.matrix) return n.matrix;
  const [tx, ty, tz] = n.translation || [0, 0, 0];
  const [x, y, z, w] = n.rotation || [0, 0, 0, 1];
  const [sx, sy, sz] = n.scale || [1, 1, 1];
  return [
    (1 - 2 * (y * y + z * z)) * sx, 2 * (x * y + z * w) * sx, 2 * (x * z - y * w) * sx, 0,
    2 * (x * y - z * w) * sy, (1 - 2 * (x * x + z * z)) * sy, 2 * (y * z + x * w) * sy, 0,
    2 * (x * z + y * w) * sz, 2 * (y * z - x * w) * sz, (1 - 2 * (x * x + y * y)) * sz, 0,
    tx, ty, tz, 1,
  ];
}

try {
  const [inp, out] = process.argv.slice(2);
  const b = fs.readFileSync(inp);
  if (b.readUInt32LE(0) !== 0x46546c67) throw new Error("не glb");
  const jlen = b.readUInt32LE(12);
  const j = JSON.parse(b.subarray(20, 20 + jlen).toString("utf8"));
  const binStart = 20 + jlen + 8;
  const bin = b.subarray(binStart, binStart + b.readUInt32LE(20 + jlen));

  // материал → маленькая текстура цвета и оттенок из vmat
  const dir = path.dirname(inp);
  const tinyByImage = new Map();
  const matColor = (mi) => {
    const m = j.materials?.[mi];
    if (!m) return null;
    const tint = m.extras?.vmat?.VectorParams?.g_vColorTint || [1, 1, 1];
    const f = m.pbrMetallicRoughness?.baseColorFactor || [1, 1, 1, 1];
    const tl = [0, 1, 2].map((q) => toLin(Math.max(0, Math.min(1, tint[q] ?? 1)) * 255) * (f[q] ?? 1));
    const ti = m.pbrMetallicRoughness?.baseColorTexture?.index;
    const src = ti != null ? j.textures?.[ti]?.source : null;
    const img = src != null ? j.images?.[src] : null;
    let tex = null;
    if (img?.uri) {
      if (!tinyByImage.has(img.uri)) {
        let t = null;
        try { t = tiny(decodePng(fs.readFileSync(path.join(dir, decodeURIComponent(img.uri))))); } catch { /* нет файла — серый */ }
        tinyByImage.set(img.uri, t);
      }
      tex = tinyByImage.get(img.uri);
    }
    return { tex, tint: tl };
  };
  const mats = new Map();
  const colorOf = (mi) => { if (!mats.has(mi)) mats.set(mi, matColor(mi)); return mats.get(mi); };

  const view = (acc) => {
    const bv = j.bufferViews[acc.bufferView];
    return { off: (bv.byteOffset || 0) + (acc.byteOffset || 0), stride: bv.byteStride || 0 };
  };
  const readIndex = (acc) => {
    const { off } = view(acc);
    const n = acc.count;
    if (acc.componentType === 5125) return new Uint32Array(bin.buffer.slice(bin.byteOffset + off, bin.byteOffset + off + n * 4));
    if (acc.componentType === 5123) return Uint32Array.from(new Uint16Array(bin.buffer.slice(bin.byteOffset + off, bin.byteOffset + off + n * 2)));
    if (acc.componentType === 5121) return Uint32Array.from(bin.subarray(off, off + n));
    throw new Error("индексы " + acc.componentType);
  };

  // мировые матрицы узлов
  const world = new Array(j.nodes.length);
  const walk = (i, parent) => {
    world[i] = parent ? mul(parent, trs(j.nodes[i])) : trs(j.nodes[i]);
    for (const c of j.nodes[i].children || []) walk(c, world[i]);
  };
  for (const r of j.scenes[j.scene || 0].nodes) walk(r, null);

  // I — то, сквозь что свет не проходит, T — стекло, листва, сетки: новый свет (light/) берёт только первое
  const P = [], N = [], C = [], I = [], T = [];
  let base = 0;
  for (let ni = 0; ni < j.nodes.length; ni++) {
    const node = j.nodes[ni];
    if (node.mesh == null || !world[ni]) continue;
    // то, чего в игре не видно или почти не видно, а без текстур рисуется сплошными плитами:
    // затенители для запекания света (toolsblocklight), лучи света, объёмы пыли в лучах и пар
    if (/blocklight|lightshaft|_dust_\d{3}\.meshset|steam_\d{3}\.meshset/i.test(j.meshes[node.mesh].name || node.name || "")) continue;
    const m = world[ni];
    // нормали: обратная транспонированная 3x3 (для поворотов и равномерного масштаба хватает самой матрицы)
    for (const prim of j.meshes[node.mesh].primitives) {
      if (prim.mode != null && prim.mode !== 4) continue;
      // наклейки поверх стен (overlay) и эффекты (лучи, дымка) без текстур мерцают и лежат плитами
      const shader = j.materials?.[prim.material]?.extras?.vmat?.ShaderName || "";
      if (/overlay|effects/i.test(shader)) continue;
      const see = ["MASK", "BLEND"].includes(j.materials?.[prim.material]?.alphaMode) ? T : I;
      const mc = colorOf(prim.material);
      const ua = prim.attributes.TEXCOORD_0 != null ? j.accessors[prim.attributes.TEXCOORD_0] : null;
      const uv = ua && ua.componentType === 5126 ? view(ua) : null;
      const ca = prim.attributes.COLOR_0 != null ? j.accessors[prim.attributes.COLOR_0] : null;
      // у листвы (csgo_foliage: пальмы, тенты) в цвете вершин — сила ветра, а не оттенок: красило бы в розовый
      const cv = ca && !/foliage/i.test(shader) ? view(ca) : null;
      const pa = j.accessors[prim.attributes.POSITION];
      if (!pa || pa.componentType !== 5126) continue;
      const na = prim.attributes.NORMAL != null ? j.accessors[prim.attributes.NORMAL] : null;
      const idx = prim.indices != null ? readIndex(j.accessors[prim.indices]) : Uint32Array.from({ length: pa.count }, (_, i) => i);
      const pv = view(pa), nv = na && na.componentType === 5126 ? view(na) : null;
      const remap = new Map();
      for (let k = 0; k < idx.length; k++) {
        const v = idx[k];
        let r = remap.get(v);
        if (r === undefined) {
          r = base + remap.size;
          remap.set(v, r);
          const po = pv.off + v * (pv.stride || 12);
          const x = bin.readFloatLE(po), y = bin.readFloatLE(po + 4), z = bin.readFloatLE(po + 8);
          const gx = m[0] * x + m[4] * y + m[8] * z + m[12];
          const gy = m[1] * x + m[5] * y + m[9] * z + m[13];
          const gz = m[2] * x + m[6] * y + m[10] * z + m[14];
          P.push(gz * K, gx * K, gy * K);
          if (nv) {
            const no = nv.off + v * (nv.stride || 12);
            const a = bin.readFloatLE(no), bb = bin.readFloatLE(no + 4), c = bin.readFloatLE(no + 8);
            let hx = m[0] * a + m[4] * bb + m[8] * c, hy = m[1] * a + m[5] * bb + m[9] * c, hz = m[2] * a + m[6] * bb + m[10] * c;
            const l = Math.hypot(hx, hy, hz) || 1;
            hx /= l; hy /= l; hz /= l;
            N.push(Math.round(hz * 127), Math.round(hx * 127), Math.round(hy * 127), 0);
          } else N.push(0, 0, 127, 0);
          // цвет: текстура в точке UV (билинейно, с повтором) × оттенок материала × цвет вершины
          let cr = 0.42, cg = 0.42, cb = 0.42;
          if (mc?.tex && uv) {
            const uo = uv.off + v * (uv.stride || 8);
            let u = bin.readFloatLE(uo), w = bin.readFloatLE(uo + 4);
            u = (u - Math.floor(u)) * TS - 0.5; w = (w - Math.floor(w)) * TS - 0.5;
            const x0 = Math.floor(u), y0 = Math.floor(w), fx = u - x0, fy = w - y0;
            const at = (x, y, q) => mc.tex[((((y % TS) + TS) % TS) * TS + (((x % TS) + TS) % TS)) * 3 + q];
            const bil = (q) => (at(x0, y0, q) * (1 - fx) + at(x0 + 1, y0, q) * fx) * (1 - fy) + (at(x0, y0 + 1, q) * (1 - fx) + at(x0 + 1, y0 + 1, q) * fx) * fy;
            cr = bil(0); cg = bil(1); cb = bil(2);
          }
          if (mc) { cr *= mc.tint[0]; cg *= mc.tint[1]; cb *= mc.tint[2]; }
          if (cv && ca.type?.startsWith("VEC")) {
            const co = cv.off + v * (cv.stride || (ca.componentType === 5126 ? (ca.type === "VEC4" ? 16 : 12) : ca.componentType === 5123 ? (ca.type === "VEC4" ? 8 : 6) : (ca.type === "VEC4" ? 4 : 3)));
            const rd = (q) => ca.componentType === 5126 ? bin.readFloatLE(co + q * 4) : ca.componentType === 5123 ? bin.readUInt16LE(co + q * 2) / 65535 : bin[co + q] / 255;
            cr *= rd(0); cg *= rd(1); cb *= rd(2);
          }
          C.push(Math.round(Math.min(1, cr) * 255), Math.round(Math.min(1, cg) * 255), Math.round(Math.min(1, cb) * 255), 0);
        }
        see.push(r);
      }
      base += remap.size;
    }
  }

  const V = P.length / 3;
  const head = Buffer.alloc(16);
  head.write("S3D2", 0, "ascii");
  head.writeUInt32LE(V, 4);
  head.writeUInt32LE(I.length + T.length, 8);
  head.writeUInt32LE(I.length, 12);
  const fd = fs.openSync(out + ".tmp", "w");
  fs.writeSync(fd, head);
  fs.writeSync(fd, Buffer.from(Float32Array.from(P).buffer));
  fs.writeSync(fd, Buffer.from(Int8Array.from(N).buffer));
  fs.writeSync(fd, Buffer.from(Uint8Array.from(C).buffer));
  fs.writeSync(fd, Buffer.from(Uint32Array.from(I).buffer));
  fs.writeSync(fd, Buffer.from(Uint32Array.from(T).buffer));
  fs.closeSync(fd);
  fs.renameSync(out + ".tmp", out);
  process.stdout.write(JSON.stringify({ vertices: V, triangles: (I.length + T.length) / 3 }));
} catch (e) {
  process.stderr.write(String(e && e.message ? e.message : e));
  process.exit(1);
}
