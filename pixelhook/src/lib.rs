// Pixel world: swaps weapon models, HUD resources and sounds inside CS2 while a demo is being recorded.
// The game reads its pak files as usual, and the bytes of the listed entries are replaced in memory on the
// way; nothing on disk changes. The list (pixel.cfg) is written by the app before every launch, see
// core/src/rec/pixel.rs. Works only in a game started with -insecure.
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

type Handle = *mut c_void;

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}

extern "system" {
    fn CreateThread(a: *mut c_void, s: usize, f: unsafe extern "system" fn(*mut c_void) -> u32, p: *mut c_void, fl: u32, id: *mut u32) -> Handle;
    fn GetCurrentProcess() -> Handle;
    fn K32EnumProcessModules(p: Handle, m: *mut Handle, cb: u32, needed: *mut u32) -> i32;
    fn VirtualProtect(a: *mut c_void, s: usize, new: u32, old: *mut u32) -> i32;
    fn GetLastError() -> u32;
    fn RtlPcToFileHeader(pc: *mut c_void, base: *mut *mut c_void) -> *mut c_void;
    fn GetModuleFileNameA(m: Handle, buf: *mut u8, n: u32) -> u32;
    fn GetModuleFileNameW(m: Handle, buf: *mut u16, n: u32) -> u32;
    fn GetCommandLineW() -> *const u16;
    fn SetLastError(e: u32);
    fn SetFilePointerEx(h: Handle, dist: i64, newpos: *mut i64, method: u32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetProcAddress(m: Handle, name: *const u8) -> *mut c_void;
}

/// folder of this DLL: pixel.cfg, fonts.conf and the log are next to it
static DIR: OnceLock<PathBuf> = OnceLock::new();

fn beside(name: &str) -> PathBuf {
    DIR.get().map(|d| d.join(name)).unwrap_or_default()
}

fn log(s: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(beside("pixelhook.log")) {
        let _ = writeln!(f, "{s}");
    }
}

/// one replaced range inside a pak file: bytes [off, off+len) of `pak` become `data` padded with zeros
struct Patch {
    pak: String,
    off: u64,
    len: u64,
    data: std::sync::Arc<Vec<u8>>,
    /// CRC32 the entry had originally (kept by forging its last 4 bytes)
    crc: u32,
    /// streamed sound: keeps its own size field
    sound: bool,
}

fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        t[i as usize] = c;
    }
    t
}

fn crc_feed(t: &[u32; 256], mut reg: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        reg = t[((reg ^ b as u32) & 0xFF) as usize] ^ (reg >> 8);
    }
    reg
}

/// four bytes x so that crc32(prefix + x) == target
fn forge4(t: &[u32; 256], prefix_reg: u32, target: u32) -> [u8; 4] {
    let a = crc_feed(t, prefix_reg, &[0, 0, 0, 0]);
    let want = (target ^ 0xFFFF_FFFF) ^ a;
    let mut cols = [0u32; 32];
    for (i, c) in cols.iter_mut().enumerate() {
        *c = crc_feed(t, 0, &(1u32 << i).to_le_bytes());
    }
    // Gaussian elimination over GF(2): find x with XOR(cols[i] for set bits) == want
    let mut basis: Vec<(u32, u32)> = Vec::new();
    for (i, &c) in cols.iter().enumerate() {
        let (mut v, mut m) = (c, 1u32 << i);
        for &(bv, bm) in &basis {
            if (v ^ bv) < v {
                v ^= bv;
                m ^= bm;
            }
        }
        if v != 0 {
            basis.push((v, m));
            basis.sort_by(|a, b| b.0.cmp(&a.0));
        }
    }
    let (mut w, mut x) = (want, 0u32);
    for &(bv, bm) in &basis {
        if (w ^ bv) < w {
            w ^= bv;
            x ^= bm;
        }
    }
    x.to_le_bytes()
}

static PATCHES: Mutex<Vec<Patch>> = Mutex::new(Vec::new());
// handle -> lowercase file name of pak files we care about (empty string = other file)
static HANDLES: Mutex<Option<HashMap<usize, String>>> = Mutex::new(None);
static mut REAL_READ: usize = 0;
static mut REAL_CLOSE: usize = 0;
static LOGGED: Mutex<usize> = Mutex::new(0);

fn pak_name(h: Handle) -> String {
    if let Some(n) = HANDLES.lock().unwrap().as_ref().and_then(|m| m.get(&(h as usize))) {
        return n.clone();
    }
    String::new()
}

fn remember(h: Handle, path: &str) {
    if h as isize == -1 || h.is_null() {
        return;
    }
    let p = path.to_lowercase().replace('/', "\\");
    if let Some(i) = p.rfind('\\') {
        let f = &p[i + 1..];
        if f.starts_with("pak01_") && f.ends_with(".vpk") {
            HANDLES.lock().unwrap().get_or_insert_with(HashMap::new).insert(h as usize, f.to_string());
            log(&format!("open {f} -> {:#x}", h as usize));
        }
    }
}

type CreateWFn = unsafe extern "system" fn(*const u16, u32, u32, *mut c_void, u32, u32, Handle) -> Handle;
type CreateAFn = unsafe extern "system" fn(*const u8, u32, u32, *mut c_void, u32, u32, Handle) -> Handle;
static mut REAL_CREATE_W: usize = 0;
static mut REAL_CREATE_A: usize = 0;

/// our copy of the panorama font list (one more allowed system font), opened instead of the game's one;
/// empty when the app didn't write it
static FONTS: OnceLock<Vec<u16>> = OnceLock::new();
fn is_font_list(p: &str) -> bool {
    let p = p.to_ascii_lowercase().replace('/', "\\");
    p.ends_with("csgo\\panorama\\fonts\\fonts.conf") && FONTS.get().is_some_and(|f| !f.is_empty())
}

static FOREIGN_W: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
thread_local! { static INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// CreateFileW through the hook that was there before ours (if any), never twice on one thread
unsafe extern "system" fn next_create_w(p: *const u16, a: u32, b: u32, c: *mut c_void, d: u32, e: u32, f: Handle) -> Handle {
    let sys: CreateWFn = std::mem::transmute(REAL_CREATE_W);
    let other = FOREIGN_W.load(std::sync::atomic::Ordering::SeqCst);
    if other == 0 || INSIDE.with(|i| i.replace(true)) {
        return sys(p, a, b, c, d, e, f);
    }
    let other: CreateWFn = std::mem::transmute(other);
    let h = other(p, a, b, c, d, e, f);
    let err = GetLastError();
    INSIDE.with(|i| i.set(false));
    SetLastError(err);
    h
}

unsafe extern "system" fn hook_create_w(p: *const u16, a: u32, b: u32, c: *mut c_void, d: u32, e: u32, f: Handle) -> Handle {
    let real: CreateWFn = next_create_w;
    if !p.is_null() && a == 0x8000_0000 {
        let l = (0..1024).take_while(|&i| *p.add(i) != 0).count();
        if l > 10 && *p.add(l - 1) == b'f' as u16 && is_font_list(&String::from_utf16_lossy(std::slice::from_raw_parts(p, l))) {
            log("font list replaced");
            return real(FONTS.get().unwrap().as_ptr(), a, b, c, d, e, f);
        }
    }
    let h = real(p, a, b, c, d, e, f);
    let err = GetLastError();
    if !p.is_null() {
        let mut l = 0;
        while *p.add(l) != 0 && l < 1024 {
            l += 1;
        }
        remember(h, &String::from_utf16_lossy(std::slice::from_raw_parts(p, l)));
    }
    SetLastError(err);
    h
}

unsafe extern "system" fn hook_create_a(p: *const u8, a: u32, b: u32, c: *mut c_void, d: u32, e: u32, f: Handle) -> Handle {
    let real: CreateAFn = std::mem::transmute(REAL_CREATE_A);
    if !p.is_null() && a == 0x8000_0000 {
        let l = (0..1024).take_while(|&i| *p.add(i) != 0).count();
        if l > 10 && *p.add(l - 1) == b'f' && is_font_list(&String::from_utf8_lossy(std::slice::from_raw_parts(p, l))) {
            log("font list replaced");
            return next_create_w(FONTS.get().unwrap().as_ptr(), a, b, c, d, e, f);
        }
    }
    let h = real(p, a, b, c, d, e, f);
    let err = GetLastError();
    if !p.is_null() {
        let mut l = 0;
        while *p.add(l) != 0 && l < 1024 {
            l += 1;
        }
        remember(h, &String::from_utf8_lossy(std::slice::from_raw_parts(p, l)));
    }
    SetLastError(err);
    h
}

type ReadFileFn = unsafe extern "system" fn(Handle, *mut u8, u32, *mut u32, *mut Overlapped) -> i32;
type CloseFn = unsafe extern "system" fn(Handle) -> i32;

unsafe extern "system" fn hook_read(h: Handle, buf: *mut u8, n: u32, got: *mut u32, ov: *mut Overlapped) -> i32 {
    let real: ReadFileFn = std::mem::transmute(REAL_READ);
    // position before the read for sequential handles
    let mut before = -1i64;
    let overlapped = !ov.is_null();
    let name = pak_name(h);
    if !name.is_empty() && !overlapped {
        SetFilePointerEx(h, 0, &mut before, 1);
    }
    let r = real(h, buf, n, got, ov);
    if name.is_empty() {
        return r;
    }
    let err = GetLastError();
    let r = hook_read_after(r, name, h, buf, n, got, ov, overlapped, before);
    SetLastError(err);
    r
}

unsafe fn hook_read_after(r: i32, name: String, _h: Handle, buf: *mut u8, n: u32, got: *mut u32, ov: *mut Overlapped, overlapped: bool, before: i64) -> i32 {
    let off = if overlapped { ((*ov).offset_high as u64) << 32 | (*ov).offset as u64 } else { before.max(0) as u64 };
    let done = if !got.is_null() && r != 0 { *got as u64 } else { n as u64 };
    {
        let mut c = LOGGED.lock().unwrap();
        if *c < 40 {
            *c += 1;
            log(&format!("read {name} off {off} n {n} got {done} overlapped {overlapped} ret {r}"));
        }
    }
    let ps = PATCHES.lock().unwrap();
    for p in ps.iter() {
        if p.pak != name {
            continue;
        }
        let (a0, a1) = (off.max(p.off), (off + done).min(p.off + p.len));
        if a0 >= a1 {
            continue;
        }
        // archive verification reads whole aligned 1 MiB chunks: those must see the original bytes
        let verify = off % (1 << 20) == 0 && !(off == p.off && n as u64 == p.len);
        {
            let mut c = LOGGED.lock().unwrap();
            if *c < 400 && !verify {
                *c += 1;
                log(&format!("hit {name} off {off} n {n} verify {verify} entry {}..{}", p.off, p.off + p.len));
            }
        }
        if verify {
            continue;
        }
        // only the beginning (our model) and the last 4 bytes (CRC fix) differ from the original:
        // the middle must stay as it is, the game checks 1 MiB chunks lying fully inside an entry
        let head = p.data.len() as u64;
        // sounds: the size field says where the streamed samples start, it must stay ours
        let streamed = p.sound;
        for pos in a0..a1 {
            let i = pos - p.off;
            let dst = buf.add((pos - off) as usize);
            if i < 4 && !streamed {
                *dst = (p.len as u32).to_le_bytes()[i as usize];
            } else if i < head {
                *dst = p.data[i as usize];
            }
        }
        if off <= p.off && off + done >= p.off + p.len && p.crc != 0 {
            // whole entry in the buffer: make its CRC32 equal to the original one
            let table = crc_table();
            let start = (p.off - off) as usize;
            let body = std::slice::from_raw_parts(buf.add(start), (p.len - 4) as usize);
            let reg = crc_feed(&table, 0xFFFF_FFFF, body);
            let f = forge4(&table, reg, p.crc);
            for k in 0..4 {
                *buf.add(start + (p.len - 4) as usize + k) = f[k];
            }
        }
    }
    r
}

unsafe extern "system" fn hook_close(h: Handle) -> i32 {
    if let Some(m) = HANDLES.lock().unwrap().as_mut() {
        m.remove(&(h as usize));
    }
    let real: CloseFn = std::mem::transmute(REAL_CLOSE);
    real(h)
}

/// true while the import still points at the system function itself
unsafe fn is_system(cur: usize, func: &[u8]) -> bool {
    let mut f = func.to_vec();
    f.push(0);
    ["kernel32.dll\0", "kernelbase.dll\0"].iter().any(|m| {
        let w: Vec<u16> = m.encode_utf16().collect();
        GetProcAddress(GetModuleHandleW(w.as_ptr()), f.as_ptr()) as usize == cur
    })
}

/// points a module's import at our function; returns how many slots were changed
unsafe fn patch_iat(base: usize, func: &[u8], new: usize) -> usize {
    let rd32 = |o: usize| *((base + o) as *const u32) as usize;
    if *(base as *const u16) != 0x5a4d {
        return 0;
    }
    let nt = rd32(0x3c);
    if rd32(nt) as u32 != 0x4550 {
        return 0;
    }
    let imp = rd32(nt + 24 + 120);
    if imp == 0 {
        return 0;
    }
    let mut count = 0usize;
    let mut d = base + imp;
    while *(d as *const u32).add(3) != 0 {
        let oft = *(d as *const u32) as usize;
        let ft = *(d as *const u32).add(4) as usize;
        let thunk_lookup = base + if oft != 0 { oft } else { ft };
        let mut i = 0;
        loop {
            let e = *((thunk_lookup + i * 8) as *const u64);
            if e == 0 {
                break;
            }
            if e >> 63 == 0 {
                let nm = (base + e as usize + 2) as *const u8;
                let mut l = 0;
                while *nm.add(l) != 0 {
                    l += 1;
                }
                if std::slice::from_raw_parts(nm, l) == func {
                    let slot = (base + ft + i * 8) as *mut usize;
                    // somebody else (HLAE's wav capture in engine2) already sits here: leave it alone
                    if !is_system(*slot, func) && func == b"CreateFileW" {
                        // HLAE (movie wav capture) was first in this module: go through it instead of dropping it
                        FOREIGN_W.store(*slot, std::sync::atomic::Ordering::SeqCst);
                        log(&format!("  chained CreateFileW of {}: {}", describe(base + 1), describe(*slot)));
                    } else if !is_system(*slot, func) {
                        log(&format!("  kept foreign {} in {}", String::from_utf8_lossy(func), describe(base + 1)));
                        i += 1;
                        continue;
                    }
                    let mut old = 0u32;
                    VirtualProtect(slot as *mut c_void, 8, 0x40, &mut old);
                    *slot = new;
                    VirtualProtect(slot as *mut c_void, 8, old, &mut old);
                    count += 1;
                }
            }
            i += 1;
        }
        d += 20;
    }
    count
}

fn load_cfg() {
    let Ok(txt) = std::fs::read_to_string(beside("pixel.cfg")) else { log("no cfg"); return };
    let mut files: HashMap<String, std::sync::Arc<Vec<u8>>> = HashMap::new();
    for line in txt.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 5 {
            continue;
        }
        let (Ok(off), Ok(len), Ok(crc)) = (f[1].parse::<u64>(), f[2].parse::<u64>(), f[3].parse::<u32>()) else { continue };
        let file = f[4..].join(" ");
        let data = match files.get(&file) {
            Some(d) => d.clone(),
            None => match std::fs::read(&file) {
                Ok(d) => {
                    let d = std::sync::Arc::new(d);
                    files.insert(file.clone(), d.clone());
                    d
                }
                Err(e) => {
                    log(&format!("{file}: {e}"));
                    continue;
                }
            },
        };
        if data.len() as u64 + 4 > len || len < 8 {
            log(&format!("{file} is too big ({}) for the entry ({len})", data.len()));
            continue;
        }
        let p = Patch { pak: f[0].to_lowercase(), off, len, data, crc, sound: file.ends_with("vsnd_c") };
        PATCHES.lock().unwrap().push(p);
    }
    log(&format!("{} patches loaded", PATCHES.lock().unwrap().len()));
}

unsafe fn describe(addr: usize) -> String {
    let mut base = std::ptr::null_mut();
    RtlPcToFileHeader(addr as *mut c_void, &mut base);
    if base.is_null() {
        return format!("{addr:#x}");
    }
    let mut b = [0u8; 260];
    let l = GetModuleFileNameA(base, b.as_mut_ptr(), 260) as usize;
    let n = String::from_utf8_lossy(&b[..l]).to_string();
    format!("{}+{:#x}", n.rsplit('\\').next().unwrap_or(""), addr - base as usize)
}

static ME: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

unsafe fn patch_module(base: usize) {
    use std::sync::atomic::Ordering::SeqCst;
    if base == ME.load(SeqCst) {
        return;
    }
    {
        let mut s = SEEN.lock().unwrap();
        if s.contains(&base) {
            return;
        }
        s.push(base);
    }
    let mname = describe(base + 1).split('+').next().unwrap_or("").to_lowercase();
    if ["kernel32.dll", "kernelbase.dll", "ntdll.dll"].contains(&mname.as_str()) {
        return;
    }
    let r = patch_iat(base, b"ReadFile", hook_read as *const () as usize);
    let c = patch_iat(base, b"CreateFileW", hook_create_w as *const () as usize) + patch_iat(base, b"CreateFileA", hook_create_a as *const () as usize) + patch_iat(base, b"CloseHandle", hook_close as *const () as usize);
    if r + c > 0 {
        log(&format!("patched {mname}: read x{r} other x{c}"));
    }
}

#[repr(C)]
struct NotifyData {
    flags: u32,
    full: *const c_void,
    base_name: *const c_void,
    dll_base: usize,
    size: u32,
}

unsafe extern "system" fn dll_notify(reason: u32, data: *const NotifyData, _: *mut c_void) {
    if reason == 1 {
        patch_module((*data).dll_base);
    }
}

unsafe extern "system" fn run(me: *mut c_void) -> u32 {
    let mut b = [0u16; 1024];
    let l = GetModuleFileNameW(me, b.as_mut_ptr(), 1024) as usize;
    let _ = DIR.set(PathBuf::from(String::from_utf16_lossy(&b[..l])).parent().map(|p| p.to_path_buf()).unwrap_or_default());
    // demos only: without -insecure (VAC on, online play possible) the hook stays out of the game
    let cl = GetCommandLineW();
    let n = (0..32768).take_while(|&i| *cl.add(i) != 0).count();
    if !String::from_utf16_lossy(std::slice::from_raw_parts(cl, n)).split_whitespace().any(|a| a == "-insecure") {
        return 0;
    }
    let _ = std::fs::remove_file(beside("pixelhook.log"));
    load_cfg();
    let fonts = beside("fonts.conf");
    let _ = FONTS.set(if fonts.is_file() { fonts.to_string_lossy().encode_utf16().chain([0]).collect() } else { Vec::new() });
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let base = GetModuleHandleW(wide("kernelbase.dll").as_ptr());
    REAL_READ = GetProcAddress(base, b"ReadFile\0".as_ptr()) as usize;
    REAL_CLOSE = GetProcAddress(base, b"CloseHandle\0".as_ptr()) as usize;
    REAL_CREATE_W = GetProcAddress(base, b"CreateFileW\0".as_ptr()) as usize;
    REAL_CREATE_A = GetProcAddress(base, b"CreateFileA\0".as_ptr()) as usize;
    if REAL_READ == 0 || REAL_CLOSE == 0 || REAL_CREATE_W == 0 || REAL_CREATE_A == 0 {
        log("system functions not found");
        return 0;
    }
    ME.store(me as usize, std::sync::atomic::Ordering::SeqCst);
    // modules loaded later get the hook as they come
    let f = GetProcAddress(GetModuleHandleW(wide("ntdll.dll").as_ptr()), b"LdrRegisterDllNotification\0".as_ptr());
    if !f.is_null() {
        type Reg = unsafe extern "system" fn(u32, unsafe extern "system" fn(u32, *const NotifyData, *mut c_void), *mut c_void, *mut *mut c_void) -> i32;
        let reg: Reg = std::mem::transmute(f);
        let mut cookie = std::ptr::null_mut();
        reg(0, dll_notify, std::ptr::null_mut(), &mut cookie);
    }
    let mut mods = vec![std::ptr::null_mut::<c_void>(); 2048];
    let mut need = 0u32;
    K32EnumProcessModules(GetCurrentProcess(), mods.as_mut_ptr(), (mods.len() * 8) as u32, &mut need);
    for &m in &mods[..(need as usize / 8).min(mods.len())] {
        patch_module(m as usize);
    }
    log("ready");
    0
}

#[no_mangle]
pub extern "system" fn DllMain(me: Handle, reason: u32, _: *mut c_void) -> i32 {
    if reason == 1 {
        unsafe { CreateThread(std::ptr::null_mut(), 0, run, me, 0, std::ptr::null_mut()) };
    }
    1
}
