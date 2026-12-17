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
    fn ShowCursor(show: i32) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(n: *const u16) -> H;
    fn GlobalAlloc(f: u32, n: usize) -> H;
    fn GlobalLock(h: H) -> *mut c_void;
    fn GlobalUnlock(h: H) -> i32;
}
#[link(name = "shell32")]
extern "system" { fn DragQueryFileW(h: H, i: u32, buf: *mut u16, n: u32) -> u32; }

type Cb = Box<dyn Fn(Ev) -> bool + Send + Sync>;
static CB: OnceLock<Cb> = OnceLock::new();
static LAST: Mutex<(i32, i32)> = Mutex::new((0, 0));
static REMOTE: Mutex<Option<(i32, i32)>> = Mutex::new(None);

pub fn init() {
    unsafe { SetProcessDpiAwarenessContext(-4); } // Per-monitor v2，避免高 DPI 座標錯位
}

unsafe extern "system" fn mouse_proc(code: i32, w: usize, l: isize) -> isize {
    if code >= 0 {
        let d = &*(l as *const MSLL);
        if d.flags & 1 == 0 {
            // 非自行注入的事件
            if let Some(cb) = CB.get() {
                let ev = match w as u32 {
                    0x200 => {
                        let park = *REMOTE.lock().unwrap();
                        let (dx, dy) = match park {
                            Some((px, py)) => (d.pt.x - px, d.pt.y - py),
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
        if d.flags & 0x10 == 0 {
            if let Some(cb) = CB.get() {
                let down = matches!(w as u32, 0x100 | 0x104);
                if cb(Ev::Key { vk: d.vk as u16, down }) { return 1; }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}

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
    if rx.recv().unwrap_or(false) { Ok(()) } else { Err("無法安裝鍵鼠 Hook".into()) }
}

pub fn screen_size() -> (i32, i32) { unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) } }

pub fn set_remote(on: bool) {
    let (w, h) = screen_size();
    let park = (w / 2, h / 2);
    *REMOTE.lock().unwrap() = if on { Some(park) } else { None };
    unsafe {
        if on { SetCursorPos(park.0, park.1); ShowCursor(0); } else { ShowCursor(1); }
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
fn mouse(flags: u32, data: u32) {
    send(INPUT { ty: 0, u: IU { mi: MI { dx: 0, dy: 0, data, flags, time: 0, extra: 0 } } });
}

impl Injector {
    pub fn new() -> Self { Injector { keys: vec![], buttons: [false; 3] } }
    pub fn mouse_to(&mut self, x: i32, y: i32) { unsafe { SetCursorPos(x, y); } }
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
    if drag { return (seq, vec![]); } // Windows 的拖曳資料無法從外部程式讀取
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

#[allow(dead_code)]
pub fn cursor() -> (i32, i32) { let mut p = POINT::default(); unsafe { GetCursorPos(&mut p); } (p.x, p.y) }
