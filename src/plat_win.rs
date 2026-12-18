// Windows：低階鍵鼠 Hook 擷取、SendInput 注入、CF_HDROP 檔案剪貼簿
#![allow(non_snake_case, clippy::upper_case_acronyms)]
use crate::plat::Ev;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

type H = *mut c_void;
#[repr(C)] #[derive(Clone, Copy, Default)] struct POINT { x: i32, y: i32 }
#[repr(C)] struct MSG { hwnd: H, message: u32, wparam: usize, lparam: isize, time: u32, pt: POINT, private: u32 }
#[repr(C)] struct MSLL { pt: POINT, data: u32, flags: u32, time: u32, extra: usize }
#[repr(C)] struct KBLL { vk: u32, scan: u32, flags: u32, time: u32, extra: usize }
#[repr(C)] #[derive(Clone, Copy)] struct MI { dx: i32, dy: i32, data: u32, flags: u32, time: u32, extra: usize }
#[repr(C)] #[derive(Clone, Copy)] struct KI { vk: u16, scan: u16, flags: u32, time: u32, extra: usize }
#[repr(C)] #[derive(Clone, Copy)] union IU { mi: MI, ki: KI }
#[repr(C)] #[derive(Clone, Copy)] struct INPUT { ty: u32, u: IU }
type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

#[link(name = "user32")]
extern "system" {
    fn SetWindowsHookExW(id: i32, f: HookProc, m: H, t: u32) -> H;
    fn CallNextHookEx(h: H, c: i32, w: usize, l: isize) -> isize;
    fn GetMessageW(m: *mut MSG, h: H, a: u32, b: u32) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn GetCursorPos(p: *mut POINT) -> i32;
    fn GetSystemMetrics(i: i32) -> i32;
    fn SendInput(n: u32, i: *const INPUT, sz: i32) -> u32;
    fn MapVirtualKeyW(c: u32, t: u32) -> u32;
    fn OpenClipboard(h: H) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(f: u32) -> H;
    fn SetClipboardData(f: u32, h: H) -> H;
    fn GetClipboardSequenceNumber() -> u32;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn SetProcessDpiAwarenessContext(v: isize) -> i32;
    fn GetForegroundWindow() -> H;
    fn ShowCursor(show: i32) -> i32;
    fn SystemParametersInfoW(a: u32, b: u32, p: *mut c_void, f: u32) -> i32;
}
#[link(name = "winmm")]
extern "system" { fn timeBeginPeriod(p: u32) -> u32; }
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(n: *const u16) -> H;
    fn GlobalAlloc(f: u32, n: usize) -> H;
    fn GlobalLock(h: H) -> *mut c_void;
    fn GlobalUnlock(h: H) -> i32;
    fn GetCurrentThread() -> H;
    fn SetThreadPriority(t: H, p: i32) -> i32;
}
#[repr(C)] struct PE32 { size: u32, usage: u32, pid: u32, heap: usize, module: u32, threads: u32, parent: u32, prio: i32, flags: u32, exe: [u16; 260] }
#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(f: u32, pid: u32) -> H;
    fn Process32FirstW(h: H, e: *mut PE32) -> i32;
    fn Process32NextW(h: H, e: *mut PE32) -> i32;
    fn OpenProcess(acc: u32, inh: i32, pid: u32) -> H;
    fn TerminateProcess(h: H, code: u32) -> i32;
    fn WaitForSingleObject(h: H, ms: u32) -> u32;
    fn CloseHandle(h: H) -> i32;
}

/// 強制結束其他 KVMesh（含下載時被改名的 KVMesh (1).exe 等）
/// 讓 socket 不被子行程繼承（否則「重新啟動」產生的新行程會卡住舊的埠）
pub fn no_inherit<T: std::os::windows::io::AsRawSocket>(s: &T) {
    #[link(name = "kernel32")]
    extern "system" { fn SetHandleInformation(h: *mut core::ffi::c_void, mask: u32, flags: u32) -> i32; }
    unsafe { SetHandleInformation(s.as_raw_socket() as usize as *mut core::ffi::c_void, 1, 0); }
}

/// 從托盤打開時把視窗叫回來（隱藏的視窗 eframe 不一定會處理指令）
pub fn show_main_window() {
    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(c: *const u16, t: *const u16) -> H;
        fn ShowWindow(h: H, cmd: i32) -> i32;
        fn SetForegroundWindow(h: H) -> i32;
    }
    let t: Vec<u16> = "KVMesh\0".encode_utf16().collect();
    unsafe {
        let h = FindWindowW(std::ptr::null(), t.as_ptr());
        if !h.is_null() { ShowWindow(h, 9); SetForegroundWindow(h); }
    }
}

pub fn kill_other_instances() -> usize {
    let me = std::process::id();
    let mut n = 0;
    unsafe {
        let snap = CreateToolhelp32Snapshot(2, 0);
        if snap as isize == -1 { return 0; }
        let mut e: PE32 = std::mem::zeroed();
        e.size = std::mem::size_of::<PE32>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let len = e.exe.iter().position(|c| *c == 0).unwrap_or(260);
            let name = String::from_utf16_lossy(&e.exe[..len]).to_lowercase();
            if e.pid != me && name.starts_with("kvmesh") && name.ends_with(".exe") {
                let h = OpenProcess(0x0001 | 0x00100000, 0, e.pid); // TERMINATE | SYNCHRONIZE
                if !h.is_null() {
                    if TerminateProcess(h, 0) != 0 { WaitForSingleObject(h, 2000); n += 1; }
                    CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    n
}

#[link(name = "shell32")]
extern "system" { fn DragQueryFileW(h: H, i: u32, buf: *mut u16, n: u32) -> u32; }

type Cb = Box<dyn Fn(Ev) -> bool + Send + Sync>;
static CB: OnceLock<Cb> = OnceLock::new();
static LAST: Mutex<(i32, i32)> = Mutex::new((0, 0));
/// 測試用：接受程式模擬的輸入（正常使用時關閉，避免自己注入的事件被重複處理）
pub static ACCEPT_INJECTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn accept_injected() -> bool { ACCEPT_INJECTED.load(std::sync::atomic::Ordering::Relaxed) }
static REMOTE: Mutex<Option<(i32, i32)>> = Mutex::new(None);

pub fn init() {
    unsafe {
        SetProcessDpiAwarenessContext(-4); // Per-monitor v2，避免高 DPI 座標錯位
        timeBeginPeriod(1); // 系統計時器 1ms
    }
}

pub fn boost_thread() { unsafe { SetThreadPriority(GetCurrentThread(), 15); } } // TIME_CRITICAL

static ACCEL: Mutex<Option<[i32; 3]>> = Mutex::new(None);
/// 遊戲模式時暫時關閉本機「增強指標準確度」，讓送出去的位移是原始值
pub fn set_game_accel(off: bool) {
    let mut saved = ACCEL.lock().unwrap();
    unsafe {
        if off && saved.is_none() {
            let mut cur = [0i32; 3];
            SystemParametersInfoW(3, 0, cur.as_mut_ptr() as *mut c_void, 0);
            *saved = Some(cur);
            let mut z = [0i32; 3];
            SystemParametersInfoW(4, 0, z.as_mut_ptr() as *mut c_void, 0);
        } else if !off {
            if let Some(mut cur) = saved.take() { SystemParametersInfoW(4, 0, cur.as_mut_ptr() as *mut c_void, 0); }
        }
    }
}

unsafe extern "system" fn mouse_proc(code: i32, w: usize, l: isize) -> isize {
    if code >= 0 {
        let d = &*(l as *const MSLL);
        if d.flags & 1 == 0 || accept_injected() {
            // 非自行注入的事件
            if let Some(cb) = CB.get() {
                let ev = match w as u32 {
                    0x200 => {
                        let park = *REMOTE.lock().unwrap();
                        let (dx, dy) = match park {
                            // 遠端模式：移動事件都被攔下，游標不會動，所以「這次位置 − 游標實際位置」就是位移
                            Some(_) => { let c = cursor(); (d.pt.x - c.0, d.pt.y - c.1) }
                            None => { let mut l = LAST.lock().unwrap(); let r = (d.pt.x - l.0, d.pt.y - l.1); *l = (d.pt.x, d.pt.y); r }
                        };
                        Some(Ev::Move { x: d.pt.x, y: d.pt.y, dx, dy })
                    }
                    0x201 => Some(Ev::Btn { b: 0, down: true }), 0x202 => Some(Ev::Btn { b: 0, down: false }),
                    0x204 => Some(Ev::Btn { b: 1, down: true }), 0x205 => Some(Ev::Btn { b: 1, down: false }),
                    0x207 => Some(Ev::Btn { b: 2, down: true }), 0x208 => Some(Ev::Btn { b: 2, down: false }),
                    0x20A => Some(Ev::Wheel { dx: 0, dy: ((d.data >> 16) as i16 as i32) / 120 }),
                    0x20E => Some(Ev::Wheel { dx: ((d.data >> 16) as i16 as i32) / 120, dy: 0 }),
                    _ => None,
                };
                if let Some(ev) = ev { if cb(ev) { return 1; } }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

unsafe extern "system" fn kb_proc(code: i32, w: usize, l: isize) -> isize {
    if code >= 0 {
        let d = &*(l as *const KBLL);
        if d.flags & 0x10 == 0 || accept_injected() {
            if let Some(cb) = CB.get() {
                let down = matches!(w as u32, 0x100 | 0x104);
                if cb(Ev::Key { vk: d.vk as u16, down }) { return 1; }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

pub fn capture_ready() -> Result<(), String> { Ok(()) }

pub fn ensure_cursor_visible() { unsafe { while ShowCursor(1) < 0 {} } }

pub fn start_capture(cb: Cb) -> Result<(), String> {
    let _ = CB.set(cb);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let m = GetModuleHandleW(std::ptr::null());
        let a = SetWindowsHookExW(14, mouse_proc, m, 0);
        let b = SetWindowsHookExW(13, kb_proc, m, 0);
        let _ = tx.send(!a.is_null() && !b.is_null());
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
    });
    if rx.recv().unwrap_or(false) { Ok(()) } else { Err(t!("無法安裝鍵鼠 Hook").into()) }
}

/// 實際像素是點的幾倍：Windows 這裡回報的就是像素
pub fn screen_scale() -> f64 { 1.0 }

/// 更新率上限：Windows 主控不限制（0）
pub fn refresh_hz() -> u32 { 0 }

/// Windows 的封包優先權要靠 QoS 原則設定，程式裡設了也會被忽略
pub fn high_priority(_s: &std::net::UdpSocket) {}
pub fn net_boost(_on: bool, _log: impl Fn(String) + Send + 'static) {}
pub fn net_boost_restore() {}

/// 瀏海：Windows 沒有
pub fn notch() -> (f32, f32, f32) { (0.0, 0.0, 0.0) }

pub fn screen_size() -> (i32, i32) { unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) } }

#[repr(C)] struct RECTI { l: i32, t: i32, r: i32, b: i32 }
#[link(name = "user32")]
extern "system" { fn EnumDisplayMonitors(hdc: H, clip: *const RECTI, cb: unsafe extern "system" fn(H, H, *mut RECTI, isize) -> i32, data: isize) -> i32; }
unsafe extern "system" fn mon_cb(_: H, _: H, r: *mut RECTI, d: isize) -> i32 {
    let v = &mut *(d as *mut Vec<[i32; 4]>);
    let r = &*r;
    v.push([r.l, r.t, r.r - r.l, r.b - r.t]);
    1
}
/// 所有螢幕在桌面座標的 [x, y, w, h]（主螢幕左上角是 0,0，其他螢幕可能是負座標）
pub fn monitors() -> Vec<[i32; 4]> {
    let mut v: Vec<[i32; 4]> = Vec::new();
    unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), mon_cb, &mut v as *mut _ as isize); }
    if v.is_empty() { let (w, h) = screen_size(); v.push([0, 0, w, h]); }
    v
}

pub fn set_remote(on: bool) {
    let (w, h) = screen_size();
    let park = (w / 2, h / 2);
    *REMOTE.lock().unwrap() = if on { Some(park) } else { None };
    unsafe {
        // 不用 ShowCursor：它只對呼叫的執行緒有效，跨執行緒會讓游標一直隱藏
        if on { SetCursorPos(park.0, park.1); }
    }
}

pub fn warp(x: i32, y: i32) {
    unsafe { SetCursorPos(x, y); }
    *LAST.lock().unwrap() = (x, y);
}

pub fn left_button_down() -> bool { unsafe { GetAsyncKeyState(1) as u16 & 0x8000 != 0 } }

// ---------------- 注入 ----------------
pub struct Injector { keys: Vec<u16>, buttons: [bool; 3] }

fn send(i: INPUT) { unsafe { SendInput(1, &i, std::mem::size_of::<INPUT>() as i32); } }
fn mouse(flags: u32, data: u32) { mouse_d(flags, data, 0, 0) }
fn mouse_d(flags: u32, data: u32, dx: i32, dy: i32) {
    send(INPUT { ty: 0, u: IU { mi: MI { dx, dy, data, flags, time: 0, extra: 0 } } });
}

impl Injector {
    pub fn new() -> Self { Injector { keys: vec![], buttons: [false; 3] } }
    /// 用 SendInput 送真正的移動事件（SetCursorPos 不產生事件，按住拖曳、框選截圖會失效）
    pub fn mouse_to(&mut self, x: i32, y: i32) {
        let (vx, vy, vw, vh) = unsafe { (GetSystemMetrics(76), GetSystemMetrics(77), GetSystemMetrics(78), GetSystemMetrics(79)) };
        let nx = ((x - vx) as i64 * 65535 / (vw - 1).max(1) as i64) as i32;
        let ny = ((y - vy) as i64 * 65535 / (vh - 1).max(1) as i64) as i32;
        mouse_d(0x0001 | 0x8000 | 0x4000, 0, nx, ny); // MOVE | ABSOLUTE | VIRTUALDESK
    }
    /// 相對移動（遊戲模式）：遊戲的 Raw Input 讀得到
    pub fn mouse_rel(&mut self, dx: i32, dy: i32) { mouse_d(0x1, 0, dx, dy); }
    pub fn button(&mut self, b: u8, down: bool) {
        let b = b.min(2);
        self.buttons[b as usize] = down;
        let f = [[0x4u32, 0x2], [0x10, 0x8], [0x40, 0x20]][b as usize][down as usize];
        mouse(f, 0);
    }
    pub fn wheel(&mut self, dx: i32, dy: i32) {
        if dy != 0 { mouse(0x800, (dy * 120) as u32); }
        if dx != 0 { mouse(0x1000, (-dx * 120) as u32); }
    }
    pub fn key(&mut self, vk: u16, down: bool) {
        let ext = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0xA3 | 0xA5 | 0x5B | 0x5C | 0x6F | 0x90);
        let scan = unsafe { MapVirtualKeyW(vk as u32, 0) } as u16;
        let flags = (ext as u32) | if down { 0 } else { 2 };
        if down { if !self.keys.contains(&vk) { self.keys.push(vk) } } else { self.keys.retain(|k| *k != vk) }
        send(INPUT { ty: 1, u: IU { ki: KI { vk, scan, flags, time: 0, extra: 0 } } });
    }
    pub fn release_all(&mut self) {
        for k in std::mem::take(&mut self.keys) { self.key(k, false); }
        for b in 0..3 { if self.buttons[b] { self.button(b as u8, false); } }
    }
}

// ---------------- 檔案剪貼簿 ----------------
pub fn clip_files(drag: bool) -> (u64, Vec<PathBuf>) {
    let seq = clip_seq();
    if drag {
        // Windows 不讓外部程式讀拖曳中的資料；改讀前景檔案總管視窗裡選取的檔案（被拖的通常就是這些）
        let out = explorer_ps("$w.Document.SelectedItems() | ForEach-Object { $_.Path }", "");
        return (seq, out.lines().map(|l| PathBuf::from(l.trim())).filter(|p| p.exists()).collect());
    }
    let mut out = vec![];
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 { return (seq, out); }
        let h = GetClipboardData(15);
        if !h.is_null() {
            let n = DragQueryFileW(h, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            for i in 0..n {
                let len = DragQueryFileW(h, i, std::ptr::null_mut(), 0);
                let mut buf = vec![0u16; len as usize + 1];
                DragQueryFileW(h, i, buf.as_mut_ptr(), len + 1);
                out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
            }
        }
        CloseClipboard();
    }
    (seq, out)
}

pub fn set_clip_files(paths: &[PathBuf]) -> u64 {
    let mut wide: Vec<u16> = vec![];
    for p in paths { wide.extend(p.to_string_lossy().encode_utf16()); wide.push(0); }
    wide.push(0);
    let header: [u32; 5] = [20, 0, 0, 0, 1]; // DROPFILES { pFiles=20, pt, fNC, fWide=1 }
    let size = 20 + wide.len() * 2;
    unsafe {
        let h = GlobalAlloc(0x42, size);
        let p = GlobalLock(h) as *mut u8;
        std::ptr::copy_nonoverlapping(header.as_ptr() as *const u8, p, 20);
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p.add(20), wide.len() * 2);
        GlobalUnlock(h);
        if OpenClipboard(std::ptr::null_mut()) != 0 {
            EmptyClipboard();
            SetClipboardData(15, h);
            CloseClipboard();
        }
    }
    clip_seq()
}

pub fn clip_seq() -> u64 { unsafe { GetClipboardSequenceNumber() as u64 } }

pub fn open_folder(p: &std::path::Path) { let _ = std::process::Command::new("explorer").arg(p).spawn(); }

/// 對前景的檔案總管視窗執行一段 PowerShell（$w 為該視窗）；找不到時執行 fallback
fn explorer_ps(body: &str, fallback: &str) -> String {
    use std::os::windows::process::CommandExt;
    let hwnd = unsafe { GetForegroundWindow() } as isize;
    let script = format!(
        "$sh=New-Object -ComObject Shell.Application; foreach($w in $sh.Windows()){{ if($w.HWND -eq {hwnd}){{ {body}; exit }} }}; {fallback}");
    std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x08000000).output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// 拖放的目的地：前景檔案總管視窗的資料夾，否則桌面
pub fn front_folder() -> PathBuf {
    let out = explorer_ps("$w.Document.Folder.Self.Path", "[Environment]::GetFolderPath('Desktop')");
    let p = PathBuf::from(out.lines().next().unwrap_or("").trim());
    if p.is_dir() { p } else { crate::core::home_dir().join("Desktop") }
}

/// 本機送一個 Esc，取消越過邊緣時卡住的拖曳
pub fn cancel_local_drag() {
    let mut i = Injector::new();
    i.key(0x1B, true);
    i.key(0x1B, false);
}

#[allow(dead_code)]
pub fn cursor() -> (i32, i32) { let mut p = POINT::default(); unsafe { GetCursorPos(&mut p); } (p.x, p.y) }
