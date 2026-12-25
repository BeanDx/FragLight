use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// Data folder: %LOCALAPPDATA%\clipforge.
// CLIPFORGE_DATA points somewhere else, for tests that shouldn't touch the real one.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("CLIPFORGE_DATA") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("clipforge")
}

pub fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW, no console flashing
    }
    let _ = cmd;
}

pub fn process_running(image: &str) -> bool {
    let mut cmd = Command::new("tasklist");
    cmd.args(["/FI", &format!("IMAGENAME eq {image}"), "/NH", "/FO", "CSV"]);
    no_window(&mut cmd);
    cmd.output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains(&image.to_lowercase()))
        .unwrap_or(false)
}

/// Command line of a running program, None when it isn't running (or doesn't let itself be asked)
#[cfg(windows)]
pub fn command_line(image: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, UNICODE_STRING};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(process: *mut core::ffi::c_void, class: i32, out: *mut core::ffi::c_void, size: u32, used: *mut u32) -> i32;
    }
    const COMMAND_LINE: i32 = 60;
    let pid = unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE { return None; }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more && found.is_none() {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            if String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case(image) { found = Some(e.th32ProcessID); }
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found?
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() { return None; }
        // the header is followed by the text it points to; at most 64 KB, u64 keeps the header aligned
        let mut buf = vec![0u64; 8300];
        let mut used = 0;
        let status = NtQueryInformationProcess(h, COMMAND_LINE, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut used);
        CloseHandle(h);
        if status < 0 { return None; }
        let s = &*buf.as_ptr().cast::<UNICODE_STRING>();
        if s.Buffer.is_null() { return None; }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(s.Buffer, s.Length as usize / 2)))
    }
}
#[cfg(not(windows))]
pub fn command_line(_: &str) -> Option<String> { None }

// Time zone offset in seconds, read from Windows once
pub fn tz_offset() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", "[int][TimeZoneInfo]::Local.GetUtcOffset([DateTime]::Now).TotalSeconds"]);
        no_window(&mut cmd);
        cmd.output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub day: i64, // days since 1970-01-01
    pub y: i64,
    pub mo: u32,
    pub d: u32,
    pub h: u32,
    pub mi: u32,
    pub wd: u32, // 0 is Sunday
}

impl Local {
    pub fn at(ms: u64) -> Local {
        let secs = (ms / 1000) as i64 + tz_offset();
        let day = secs.div_euclid(86400);
        let sod = secs.rem_euclid(86400);
        // date from day number (Hinnant's algorithm)
        let z = day + 719468;
        let era = z.div_euclid(146097);
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        Local {
            day,
            y: if m <= 2 { y + 1 } else { y },
            mo: m as u32,
            d: d as u32,
            h: (sod / 3600) as u32,
            mi: (sod % 3600 / 60) as u32,
        wd: (day + 4).rem_euclid(7) as u32, // 1970-01-01 was a Thursday
        }
    }
    pub fn day_key(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.y, self.mo, self.d)
    }
}

// Opens a link in the default browser, or a Steam page in Steam
pub fn open_url(url: &str) {
    if !url.starts_with("https://") && !url.starts_with("steam://install/") {
        return;
    }
    let mut cmd = Command::new("rundll32");
    cmd.args(["url.dll,FileProtocolHandler", url]);
    no_window(&mut cmd);
    let _ = cmd.spawn();
}
