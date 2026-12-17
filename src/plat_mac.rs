// macOS：CGEventTap 擷取、CGEventPost 注入、NSPasteboard（經 JXA）檔案剪貼簿
#![allow(non_upper_case_globals, non_snake_case)]
use crate::plat::Ev;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[repr(C)] #[derive(Clone, Copy)] struct CGPoint { x: f64, y: f64 }
#[repr(C)] #[derive(Clone, Copy)] struct CGSize { w: f64, h: f64 }
#[repr(C)] #[derive(Clone, Copy)] struct CGRect { o: CGPoint, s: CGSize }
type Ref = *mut c_void;
type TapCb = extern "C" fn(Ref, u32, Ref, *mut c_void) -> Ref;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, opts: u32, mask: u64, cb: TapCb, info: *mut c_void) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGEventGetIntegerValueField(e: Ref, f: u32) -> i64;
    fn CGEventSetIntegerValueField(e: Ref, f: u32, v: i64);
    fn CGEventGetLocation(e: Ref) -> CGPoint;
    fn CGEventGetFlags(e: Ref) -> u64;
    fn CGEventSetFlags(e: Ref, f: u64);
    fn CGEventCreate(src: Ref) -> Ref;
    fn CGEventCreateMouseEvent(src: Ref, t: u32, p: CGPoint, b: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(src: Ref, kc: u16, down: bool) -> Ref;
    fn CGEventCreateScrollWheelEvent2(src: Ref, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
    fn CGEventPost(tap: u32, e: Ref);
    fn CGWarpMouseCursorPosition(p: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(b: bool) -> i32;
    fn CGDisplayHideCursor(d: u32) -> i32;
    fn CGDisplayShowCursor(d: u32) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(d: u32) -> CGRect;
    fn CGEventSourceButtonState(state: i32, b: u32) -> bool;
    fn AXIsProcessTrusted() -> bool;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFMachPortCreateRunLoopSource(a: Ref, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(rl: Ref, src: Ref, mode: Ref);
    fn CFRunLoopRun();
    fn CFRelease(r: Ref);
    static kCFRunLoopCommonModes: Ref;
}

const F_DX: u32 = 4; const F_DY: u32 = 5; const F_KEYCODE: u32 = 9; const F_CLICK: u32 = 1;
const F_SCROLL_Y: u32 = 11; const F_SCROLL_X: u32 = 12;
const FL_SHIFT: u64 = 0x20000; const FL_CTRL: u64 = 0x40000; const FL_ALT: u64 = 0x80000; const FL_CMD: u64 = 0x100000;

// Mac 虛擬鍵碼 ↔ Windows VK（協定上統一用 VK）
const KEYMAP: &[(u16, u16)] = &[
    (0, 0x41), (1, 0x53), (2, 0x44), (3, 0x46), (4, 0x48), (5, 0x47), (6, 0x5A), (7, 0x58), (8, 0x43), (9, 0x56),
    (11, 0x42), (12, 0x51), (13, 0x57), (14, 0x45), (15, 0x52), (16, 0x59), (17, 0x54), (18, 0x31), (19, 0x32),
    (20, 0x33), (21, 0x34), (22, 0x36), (23, 0x35), (24, 0xBB), (25, 0x39), (26, 0x37), (27, 0xBD), (28, 0x38),
    (29, 0x30), (30, 0xDD), (31, 0x4F), (32, 0x55), (33, 0xDB), (34, 0x49), (35, 0x50), (36, 0x0D), (37, 0x4C),
    (38, 0x4A), (39, 0xDE), (40, 0x4B), (41, 0xBA), (42, 0xDC), (43, 0xBC), (44, 0xBF), (45, 0x4E), (46, 0x4D),
    (47, 0xBE), (48, 0x09), (49, 0x20), (50, 0xC0), (51, 0x08), (53, 0x1B), (54, 0x5C), (55, 0x5B), (56, 0xA0),
    (57, 0x14), (58, 0xA4), (59, 0xA2), (60, 0xA1), (61, 0xA5), (62, 0xA3), (65, 0x6E), (67, 0x6A), (69, 0x6B),
    (71, 0x0C), (75, 0x6F), (78, 0x6D), (82, 0x60), (83, 0x61), (84, 0x62), (85, 0x63), (86, 0x64), (87, 0x65),
    (88, 0x66), (89, 0x67), (91, 0x68), (92, 0x69), (96, 0x74), (97, 0x75), (98, 0x76), (99, 0x72), (100, 0x77),
    (101, 0x78), (103, 0x7A), (109, 0x79), (111, 0x7B), (114, 0x2D), (115, 0x24), (116, 0x21), (117, 0x2E),
    (118, 0x73), (119, 0x23), (120, 0x71), (121, 0x22), (122, 0x70), (123, 0x25), (124, 0x27), (125, 0x28), (126, 0x26),
    (105, 0x7C), (107, 0x7D), (113, 0x7E), (76, 0x0D),
];
fn mac_to_vk(kc: u16) -> Option<u16> { KEYMAP.iter().find(|p| p.0 == kc).map(|p| p.1) }
fn vk_to_mac(vk: u16) -> Option<u16> {
    let vk = match vk { 0x10 => 0xA0, 0x11 => 0xA2, 0x12 => 0xA4, v => v };
    KEYMAP.iter().find(|p| p.1 == vk).map(|p| p.0)
}
fn mod_flag(vk: u16) -> u64 {
    match vk { 0xA0 | 0xA1 => FL_SHIFT, 0xA2 | 0xA3 => FL_CTRL, 0xA4 | 0xA5 => FL_ALT, 0x5B | 0x5C => FL_CMD, _ => 0 }
}

// ---------------- 擷取 ----------------
type Cb = Box<dyn Fn(Ev) -> bool + Send + Sync>;
static CB: OnceLock<Cb> = OnceLock::new();
static TAP: Mutex<usize> = Mutex::new(0);

extern "C" fn tap_cb(_p: Ref, t: u32, e: Ref, _i: *mut c_void) -> Ref {
    unsafe {
        if t == 0xFFFFFFFE || t == 0xFFFFFFFF {
            let tap = *TAP.lock().unwrap() as Ref;
            if !tap.is_null() { CGEventTapEnable(tap, true); }
            return e;
        }
        let Some(cb) = CB.get() else { return e };
        let ev = match t {
            5 | 6 | 7 | 27 => {
                let p = CGEventGetLocation(e);
                Ev::Move { x: p.x as i32, y: p.y as i32,
                    dx: CGEventGetIntegerValueField(e, F_DX) as i32, dy: CGEventGetIntegerValueField(e, F_DY) as i32 }
            }
            1 | 2 => Ev::Btn { b: 0, down: t == 1 },
            3 | 4 => Ev::Btn { b: 1, down: t == 3 },
            25 | 26 => Ev::Btn { b: 2, down: t == 25 },
            22 => Ev::Wheel { dx: CGEventGetIntegerValueField(e, F_SCROLL_X) as i32, dy: CGEventGetIntegerValueField(e, F_SCROLL_Y) as i32 },
            10 | 11 | 12 => {
                let kc = CGEventGetIntegerValueField(e, F_KEYCODE) as u16;
                let Some(vk) = mac_to_vk(kc) else { return e };
                let down = if t == 12 {
                    let f = mod_flag(vk);
                    if f == 0 { return e; }
                    CGEventGetFlags(e) & f != 0
                } else { t == 10 };
                Ev::Key { vk, down }
            }
            _ => return e,
        };
        if cb(ev) { std::ptr::null_mut() } else { e }
    }
}

pub fn start_capture(cb: Cb) -> Result<(), String> {
    if !unsafe { AXIsProcessTrusted() } {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility").spawn();
        return Err("需要「輔助使用」權限：請在 系統設定 → 隱私權與安全性 → 輔助使用 勾選 KVMesh，然後重新開啟".into());
    }
    let _ = CB.set(cb);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let mask: u64 = [1u32, 2, 3, 4, 5, 6, 7, 10, 11, 12, 22, 25, 26, 27].iter().fold(0, |m, t| m | (1u64 << t));
        let tap = CGEventTapCreate(1, 0, 0, mask, tap_cb, std::ptr::null_mut());
        if tap.is_null() { let _ = tx.send(false); return; }
        *TAP.lock().unwrap() = tap as usize;
        let src = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        let _ = tx.send(true);
        CFRunLoopRun();
    });
    match rx.recv() {
        Ok(true) => Ok(()),
        _ => Err("無法建立事件監聽：請在 系統設定 → 隱私權與安全性 → 輔助使用 與 輸入監控 允許 KVMesh".into()),
    }
}

pub fn screen_size() -> (i32, i32) {
    let r = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    (r.s.w as i32, r.s.h as i32)
}

/// 進入/離開遠端模式：凍結並隱藏本機游標
pub fn set_remote(on: bool) {
    unsafe {
        CGAssociateMouseAndMouseCursorPosition(!on);
        if on { CGDisplayHideCursor(0); } else { CGDisplayShowCursor(0); }
    }
}

pub fn warp(x: i32, y: i32) {
    unsafe { CGWarpMouseCursorPosition(CGPoint { x: x as f64, y: y as f64 }); }
}

pub fn left_button_down() -> bool { unsafe { CGEventSourceButtonState(1, 0) } }

// ---------------- 注入 ----------------
pub struct Injector { buttons: [bool; 3], flags: u64, keys: Vec<u16>, pos: CGPoint, last_click: (std::time::Instant, u8, i64) }

impl Injector {
    pub fn new() -> Self {
        let pos = unsafe { let e = CGEventCreate(std::ptr::null_mut()); let p = CGEventGetLocation(e); CFRelease(e); p };
        Injector { buttons: [false; 3], flags: 0, keys: vec![], pos, last_click: (std::time::Instant::now(), 9, 0) }
    }
    fn post(&self, e: Ref) {
        unsafe { CGEventSetFlags(e, self.flags); CGEventPost(0, e); CFRelease(e); }
    }
    pub fn mouse_to(&mut self, x: i32, y: i32) {
        self.pos = CGPoint { x: x as f64, y: y as f64 };
        let (t, b) = if self.buttons[0] { (6, 0) } else if self.buttons[1] { (7, 1) } else if self.buttons[2] { (27, 2) } else { (5, 0) };
        unsafe { self.post(CGEventCreateMouseEvent(std::ptr::null_mut(), t, self.pos, b)); }
    }
    pub fn button(&mut self, b: u8, down: bool) {
        let b = b.min(2);
        self.buttons[b as usize] = down;
        let t = match (b, down) { (0, true) => 1, (0, false) => 2, (1, true) => 3, (1, false) => 4, (_, true) => 25, (_, false) => 26 };
        if down {
            let (at, lb, n) = self.last_click;
            let n = if lb == b && at.elapsed().as_millis() < 450 { n + 1 } else { 1 };
            self.last_click = (std::time::Instant::now(), b, n);
        }
        unsafe {
            let e = CGEventCreateMouseEvent(std::ptr::null_mut(), t, self.pos, b as u32);
            CGEventSetIntegerValueField(e, F_CLICK, self.last_click.2);
            self.post(e);
        }
    }
    pub fn wheel(&mut self, dx: i32, dy: i32) {
        unsafe { self.post(CGEventCreateScrollWheelEvent2(std::ptr::null_mut(), 1, 2, dy, dx, 0)); }
    }
    pub fn key(&mut self, vk: u16, down: bool) {
        let Some(kc) = vk_to_mac(vk) else { return };
        let f = mod_flag(match vk { 0x10 => 0xA0, 0x11 => 0xA2, 0x12 => 0xA4, v => v });
        if f != 0 { if down { self.flags |= f } else { self.flags &= !f } }
        if down { if !self.keys.contains(&vk) { self.keys.push(vk) } } else { self.keys.retain(|k| *k != vk) }
        unsafe { self.post(CGEventCreateKeyboardEvent(std::ptr::null_mut(), kc, down)); }
    }
    pub fn release_all(&mut self) {
        for k in std::mem::take(&mut self.keys) { self.key(k, false); }
        for b in 0..3 { if self.buttons[b] { self.button(b as u8, false); } }
        self.flags = 0;
    }
}

// ---------------- 檔案剪貼簿 ----------------
fn jxa(script: &str) -> String {
    std::process::Command::new("osascript").args(["-l", "JavaScript", "-e", script]).output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// 回傳 (變更序號, 檔案)。drag=true 讀「拖曳中」的剪貼板
pub fn clip_files(drag: bool) -> (u64, Vec<PathBuf>) {
    let name = if drag { "$.NSPasteboardNameDrag" } else { "$.NSPasteboardNameGeneral" };
    let out = jxa(&format!(
        "ObjC.import('AppKit');var pb=$.NSPasteboard.pasteboardWithName({name});\
         var a=pb.readObjectsForClassesOptions($([$.NSURL]),$({{NSPasteboardURLReadingFileURLsOnlyKey:true}}));\
         var r=[String(pb.changeCount)];if(a)for(var i=0;i<a.count;i++)r.push(a.objectAtIndex(i).path.js);r.join('\\n')"));
    let mut lines = out.lines();
    let seq = lines.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (seq, lines.map(PathBuf::from).filter(|p| p.exists()).collect())
}

pub fn set_clip_files(paths: &[PathBuf]) -> u64 {
    let arr = serde_json::to_string(&paths.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>()).unwrap();
    jxa(&format!(
        "ObjC.import('AppKit');var pb=$.NSPasteboard.generalPasteboard;pb.clearContents;\
         pb.writeObjects($({arr}.map(function(p){{return $.NSURL.fileURLWithPath(p)}})));String(pb.changeCount)"))
        .parse().unwrap_or(0)
}

pub fn clip_seq() -> u64 {
    jxa("ObjC.import('AppKit');String($.NSPasteboard.generalPasteboard.changeCount)").parse().unwrap_or(0)
}

pub fn open_folder(p: &std::path::Path) { let _ = std::process::Command::new("open").arg(p).spawn(); }

pub fn init() {}
