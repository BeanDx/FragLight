// Hint shown over the game while rendering. This holds the state and where the CS2 window is;
// the hint window itself is a separate process of the app (--overlay).
use super::host::{Ev, Sink};

#[derive(Debug, Clone, PartialEq)]
pub struct OverlayState {
    /// wait: waiting for the key, rec: recording, done: recording finished
    pub phase: &'static str,
    pub key: String,
    /// what is recorded, instead of the number of the clip; empty: that number
    pub title: String,
    pub clip: usize,
    pub total: usize,
    pub pct: f32,
}

/// Client area of the CS2 window in screen pixels: x, y, width, height
pub type Rect = (i32, i32, i32, i32);

#[cfg(windows)]
fn cs2_rect() -> Option<Rect> {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClientRect, GetForegroundWindow, IsIconic};
    let title: Vec<u16> = "Counter-Strike 2".encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        // game minimized or you alt-tabbed: the hint shouldn't hang over another window
        if hwnd.is_null() || IsIconic(hwnd) != 0 || GetForegroundWindow() != hwnd {
            return None;
        }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetClientRect(hwnd, &mut r) == 0 {
            return None;
        }
        let mut p = POINT { x: 0, y: 0 };
        ClientToScreen(hwnd, &mut p);
        Some((p.x, p.y, r.right - r.left, r.bottom - r.top))
    }
}
#[cfg(not(windows))]
fn cs2_rect() -> Option<Rect> {
    None
}

pub fn show(app: &Sink, state: OverlayState) {
    app(Ev::Overlay(cs2_rect().map(|r| (state, r))));
}

pub fn hide(app: &Sink) {
    app(Ev::Overlay(None));
}

pub fn close(app: &Sink) {
    app(Ev::Overlay(None));
}
