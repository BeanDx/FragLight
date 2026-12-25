// What the player sees of a game while it records: its picture over the whole screen, like a game that was started by
// hand. It comes up with the game and when its icon is clicked. The game itself stays behind the other windows and never keeps the focus: a
// click or a key in it would change what is recorded. CS2 is shown live. CS:GO draws nothing on the screen while
// frames are recorded, so its finished frames are shown instead.
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// A game that has just started takes the focus by itself, later only a click on its icon does that
const START: Duration = Duration::from_secs(60);
/// Time between two finished frames on the screen
const EVERY: Duration = Duration::from_millis(120);

/// The player hasn't gone to another window
static SHOWN: AtomicBool = AtomicBool::new(true);
static ESC: AtomicBool = AtomicBool::new(false);
/// Where the picture is on the screen, while it is in front
static PLACE: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);
static VIEW: Mutex<View> = Mutex::new(View { open: false, aspect: (16, 9), last: None, fresh: false, pic: None });

struct View {
    open: bool,
    aspect: (u32, u32),
    /// when the last frame came
    last: Option<Instant>,
    /// it isn't drawn yet
    fresh: bool,
    /// width, height, blue-green-red-0
    pic: Option<(i32, i32, Vec<u8>)>,
}

/// Left, top, width and height of the picture in screen pixels. None: the player is in another window
pub fn place_now() -> Option<(i32, i32, i32, i32)> {
    PLACE.lock().ok().and_then(|p| *p)
}

/// A new render: its games come to the front
pub fn begin() {
    SHOWN.store(true, SeqCst);
}

/// Whether it is time for another finished frame. The one who gets a yes shows it
pub fn due() -> bool {
    let Ok(mut v) = VIEW.lock() else { return false };
    let due = v.open && v.last.is_none_or(|t| t.elapsed() >= EVERY);
    if due { v.last = Some(Instant::now()); }
    due
}

/// Shows a finished frame, RGB or RGBA from the top
pub fn show(w: usize, h: usize, ch: usize, px: &[u8]) {
    let bgr: Vec<u8> = px.chunks_exact(ch).flat_map(|p| [p[2], p[1], p[0], 0]).collect();
    if let Ok(mut v) = VIEW.lock() {
        v.pic = Some((w as i32, h as i32, bgr));
        v.fresh = true;
    }
}

pub struct Screen {
    /// the game, 0 before it runs
    pid: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    work: Option<JoinHandle<()>>,
}

impl Screen {
    /// `aspect`: shape of the finished video
    pub fn open(aspect: (u32, u32)) -> Screen {
        if let Ok(mut v) = VIEW.lock() { *v = View { open: true, aspect, last: None, fresh: false, pic: None }; }
        let (pid, stop) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
        let (p, s) = (pid.clone(), stop.clone());
        Screen { pid, stop, work: Some(std::thread::spawn(move || watch(&p, &s))) }
    }

    pub fn game(&self, pid: u32) {
        self.pid.store(pid, SeqCst);
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        if let Some(w) = self.work.take() { let _ = w.join(); }
        if let Ok(mut v) = VIEW.lock() { (v.open, v.pic) = (false, None); }
        if let Ok(mut p) = PLACE.lock() { *p = None; }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn owner(h: HWND) -> u32 {
    let mut pid = 0;
    if !h.is_null() { unsafe { GetWindowThreadProcessId(h, &mut pid) }; }
    pid
}

/// The windows of a program that can be seen, the biggest one first
fn windows_of(pid: u32) -> Vec<HWND> {
    struct Find(u32, Vec<(i64, HWND)>);
    unsafe extern "system" fn each(h: HWND, to: LPARAM) -> i32 {
        unsafe {
            let find = &mut *(to as *mut Find);
            if IsWindowVisible(h) != 0 && owner(h) == find.0 {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(h, &mut r);
                find.1.push(((r.right - r.left) as i64 * (r.bottom - r.top) as i64, h));
            }
        }
        1
    }
    let mut f = Find(pid, Vec::new());
    unsafe { EnumWindows(Some(each), &mut f as *mut Find as LPARAM) };
    f.1.sort_by_key(|w| -w.0);
    f.1.into_iter().map(|w| w.1).collect()
}

/// The taskbar and the list of Alt+Tab: what has the focus while the player picks a window
fn picking(h: HWND) -> bool {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) }.max(0) as usize;
    let class = String::from_utf16_lossy(&b[..n]);
    ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "XamlExplorerHostIslandWindow", "MultitaskingViewFrame", "TaskListThumbnailWnd", "ForegroundStaging", "TopLevelWindowForOverflowXamlIsland"].contains(&class.as_str())
}

fn focus(h: HWND) {
    unsafe {
        if h.is_null() || IsWindow(h) == 0 { return; }
        // Windows gives the focus only to the program with the last input: a mouse move by nothing counts as one
        let mut nothing: INPUT = std::mem::zeroed();
        nothing.r#type = INPUT_MOUSE;
        SendInput(1, &nothing, size_of::<INPUT>() as i32);
        SetForegroundWindow(h);
        if GetForegroundWindow() != h { SwitchToThisWindow(h, 1); }
    }
}

/// The games lock the mouse into their window
fn free_cursor() {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClipCursor(&mut r);
        if (r.right - r.left, r.bottom - r.top) != (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) { ClipCursor(null()); }
    }
}

/// Where the picture goes in a window of this size
fn place((w, h): (i32, i32), (a, b): (u32, u32)) -> RECT {
    let (w, h, a, b) = (w.max(1) as i64, h.max(1) as i64, a.max(1) as i64, b.max(1) as i64);
    let (pw, ph) = if w * b > h * a { (h * a / b, h) } else { (w, w * b / a) };
    let (x, y) = ((w - pw) / 2, (h - ph) / 2);
    RECT { left: x as i32, top: y as i32, right: (x + pw) as i32, bottom: (y + ph) as i32 }
}

fn size(h: HWND) -> (i32, i32) {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut r) };
    (r.right, r.bottom)
}

fn draw(dc: HDC, h: HWND, v: &View) {
    let Some((w, hi, px)) = &v.pic else { return };
    let r = place(size(h), v.aspect);
    unsafe {
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: *w, biHeight: -hi, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
        SetStretchBltMode(dc, HALFTONE as _);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        StretchDIBits(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, 0, 0, *w, *hi, px.as_ptr().cast(), &info, DIB_RGB_COLORS, SRCCOPY);
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut p: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(h, &mut p);
                let (cw, ch) = size(h);
                let all = RECT { left: 0, top: 0, right: cw, bottom: ch };
                FillRect(dc, &all, GetStockObject(BLACK_BRUSH) as HBRUSH);
                if let Ok(v) = VIEW.lock() {
                    draw(dc, h, &v);
                }
                EndPaint(h, &p);
                0
            }
            WM_ERASEBKGND => 1,
            WM_KEYDOWN if w == VK_ESCAPE as usize => {
                ESC.store(true, SeqCst);
                0
            }
            // Alt+F4
            WM_CLOSE => {
                ESC.store(true, SeqCst);
                0
            }
            _ => DefWindowProcW(h, msg, w, l),
        }
    }
}

/// Our window; it belongs to the thread that makes it
fn window() -> HWND {
    unsafe {
        let (module, class) = (GetModuleHandleW(null()), wide("FragLightScreen"));
        let mut c: WNDCLASSW = std::mem::zeroed();
        c.lpfnWndProc = Some(proc);
        c.hInstance = module;
        c.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        c.lpszClassName = class.as_ptr();
        // the second time it is there already
        RegisterClassW(&c);
        // no icon of its own: the one of the game brings it up
        CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), wide("FragLight").as_ptr(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), module, null())
    }
}

/// The live picture of a game in our window
struct Live {
    id: isize,
    of: HWND,
}

impl Live {
    fn new(ours: HWND, game: HWND) -> Option<Live> {
        let mut id = 0;
        (unsafe { DwmRegisterThumbnail(ours, game, &mut id) } == 0).then_some(Live { id, of: game })
    }

    fn lay(&self, r: RECT, visible: bool) -> bool {
        let p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: r,
            rcSource: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            opacity: 255,
            fVisible: visible as i32,
            fSourceClientAreaOnly: 1,
        };
        unsafe { DwmUpdateThumbnailProperties(self.id, &p) == 0 }
    }

    /// Size of the picture that comes from the game
    fn size(&self) -> (i32, i32) {
        let mut s = SIZE { cx: 0, cy: 0 };
        unsafe { DwmQueryThumbnailSourceSize(self.id, &mut s) };
        (s.cx, s.cy)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        unsafe { DwmUnregisterThumbnail(self.id) };
    }
}

fn watch(pid: &AtomicU32, stop: &AtomicBool) {
    let ours = window();
    if ours.is_null() { log::warn!("no window for the recording: {}", std::io::Error::last_os_error()); }
    let mut back = unsafe { GetForegroundWindow() };
    let mut before = back;
    let (mut took, mut started, mut low) = (0, None, Instant::now());
    let mut live: Option<Live> = None;
    ESC.store(false, SeqCst);
    while !stop.load(SeqCst) {
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        let game = pid.load(SeqCst);
        let front = unsafe { GetForegroundWindow() };
        if ESC.swap(false, SeqCst) {
            SHOWN.store(false, SeqCst);
            unsafe { ShowWindow(ours, SW_HIDE) };
            focus(back);
        } else if game != 0 && owner(front) == game {
            took += 1;
            let young = started.is_none_or(|t: Instant| t.elapsed() < START);
            if !young || picking(before) { SHOWN.store(true, SeqCst); }
            free_cursor();
            if SHOWN.load(SeqCst) && !ours.is_null() { raise(ours, front) } else { focus(back) }
        } else if !front.is_null() && front != ours && !picking(front) {
            // the player went to another window. Before the game is there that is where they start from
            if game != 0 && started.is_some() && before == ours { SHOWN.store(false, SeqCst); }
            back = front;
        }
        if front != before && owner(front) != game { before = front; }
        let seen = !ours.is_null() && unsafe { IsWindowVisible(ours) } != 0;
        let front = unsafe { GetForegroundWindow() };
        if seen && (game == 0 || owner(front) != game) { layer(ours, front); }
        if let Ok(mut p) = PLACE.lock() {
            let mut r: RECT = unsafe { std::mem::zeroed() };
            unsafe { GetWindowRect(ours, &mut r) };
            *p = (seen && front == ours).then_some((r.left, r.top, r.right - r.left, r.bottom - r.top));
        }
        if game != 0 && low.elapsed() > Duration::from_millis(500) {
            low = Instant::now();
            let list = windows_of(game);
            for h in &list {
                unsafe {
                    // a game that is an icon draws nothing
                    if IsIconic(*h) != 0 { ShowWindowAsync(*h, SW_SHOWNOACTIVATE); }
                    SetWindowPos(*h, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                }
            }
            if let Some(h) = list.first() {
                if started.is_none() {
                    started = Some(Instant::now());
                    if SHOWN.load(SeqCst) && !ours.is_null() { raise(ours, *h); }
                }
                if live.as_ref().is_none_or(|l| l.of != *h) && !ours.is_null() { live = Live::new(ours, *h); }
            }
        }
        if let Ok(mut v) = VIEW.lock() {
            if let Some(l) = &live { l.lay(place(size(ours), v.aspect), v.pic.is_none()); }
            if v.fresh && unsafe { IsWindowVisible(ours) } != 0 {
                unsafe {
                    let dc = GetDC(ours);
                    draw(dc, ours, &v);
                    ReleaseDC(ours, dc);
                }
            }
            v.fresh = false;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    if let Some(l) = live.take() { log::info!("recording on the screen: {:?}, the game took the focus {took} times", l.size()); }
    if !ours.is_null() { unsafe { DestroyWindow(ours) }; }
}

/// In front it covers the taskbar too, and lets everything else be over it when the player goes to another window
fn layer(ours: HWND, front: HWND) {
    let top = |h: HWND| unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST != 0;
    let to = if front == ours {
        if top(ours) { return; }
        HWND_TOPMOST
    } else if front.is_null() || !top(ours) {
        return;
    } else if picking(front) || top(front) {
        HWND_NOTOPMOST
    } else {
        front
    };
    unsafe { SetWindowPos(ours, to, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

/// Our window over everything on the screen of the game, with the focus
fn raise(ours: HWND, game: HWND) {
    unsafe {
        let mut m: MONITORINFO = std::mem::zeroed();
        m.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(game, MONITOR_DEFAULTTOPRIMARY), &mut m);
        let r = m.rcMonitor;
        SetWindowPos(ours, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        InvalidateRect(ours, null(), 0);
    }
    focus(ours);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_fills_the_screen() {
        let r = place((1920, 1080), (1280, 720));
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1920, 1080));
        let r = place((800, 1032), (16, 9));
        assert_eq!((r.right - r.left, r.bottom - r.top), (800, 450));
        assert!(place((0, 0), (0, 0)).right >= 0);
    }

    /// Comes up over the screen for two seconds: SCREEN_PID=<a program with a window>
    #[test]
    #[ignore]
    fn on_the_screen() {
        let nap = |ms| std::thread::sleep(Duration::from_millis(ms));
        let front = || unsafe { GetForegroundWindow() };
        let was = front();
        begin();
        let s = Screen::open((16, 9));
        s.game(std::env::var("SCREEN_PID").unwrap().parse().unwrap());
        nap(1300);
        let ours = unsafe { FindWindowW(wide("FragLightScreen").as_ptr(), null()) };
        let visible = || unsafe { IsWindowVisible(ours) } != 0;
        println!("size {:?}, focus {}, visible {}", size(ours), front() == ours, visible());
        assert!(visible() && size(ours).0 > 1000 && front() == ours);
        assert_eq!(place_now().map(|p| (p.2, p.3)), Some(size(ours)));
        // the game takes the focus: ours gets it back at once
        let game = windows_of(std::env::var("SCREEN_PID").unwrap().parse().unwrap())[0];
        focus(game);
        let had = front() == game;
        nap(300);
        println!("the game had the focus {had}, now ours {}", front() == ours);
        assert!(had && front() == ours);
        assert!(due() && !due());
        show(4, 2, 3, &[200, 30, 10].repeat(8));
        nap(300);
        let r = place(size(ours), (16, 9));
        let color = unsafe {
            let dc = GetDC(ours);
            let c = GetPixel(dc, (r.left + r.right) / 2, r.bottom / 2);
            ReleaseDC(ours, dc);
            c
        };
        println!("picture {color:06x}");
        assert_eq!(color, 0x0a1ec8);
        unsafe { PostMessageW(ours, WM_KEYDOWN, VK_ESCAPE as usize, 0) };
        nap(200);
        println!("after Esc: visible {}, focus back {}", visible(), front() == was);
        assert!(!visible() && place_now().is_none());
        drop(s);
        assert_eq!(unsafe { IsWindow(ours) }, 0);
    }
}
