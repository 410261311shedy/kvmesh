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
    fn CGDisplayCopyDisplayMode(d: u32) -> *mut std::ffi::c_void;
    fn CGDisplayModeGetPixelWidth(m: *mut std::ffi::c_void) -> usize;
    fn CGDisplayModeRelease(m: *mut std::ffi::c_void);
    fn CGEventSourceButtonState(state: i32, b: u32) -> bool;
    fn AXIsProcessTrusted() -> bool;
    fn CGSetLocalEventsSuppressionInterval(s: f64) -> i32;
    fn _CGSDefaultConnection() -> i32;
    fn CGSSetConnectionProperty(c: i32, t: i32, key: Ref, val: Ref) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFMachPortCreateRunLoopSource(a: Ref, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(rl: Ref, src: Ref, mode: Ref);
    fn CFRunLoopRun();
    fn CFRelease(r: Ref);
    fn CFStringCreateWithCString(a: Ref, s: *const i8, enc: u32) -> Ref;
    static kCFRunLoopCommonModes: Ref;
    static kCFBooleanTrue: Ref;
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
/// 遠端模式時游標固定的位置；每次移動後都把游標拉回這裡（背景執行時也有效）
static PARK: Mutex<Option<(f64, f64)>> = Mutex::new(None);
static ENTERED: Mutex<Option<std::time::Instant>> = Mutex::new(None);

extern "C" fn tap_cb(_p: Ref, t: u32, e: Ref, _i: *mut c_void) -> Ref {
    unsafe {
        if t == 0xFFFFFFFE || t == 0xFFFFFFFF {
            let tap = *TAP.lock().unwrap() as Ref;
            if !tap.is_null() { CGEventTapEnable(tap, true); }
            return e;
        }
        let Some(cb) = CB.get() else { return e };
        // 自己（被控時）注入的事件不處理
        if CGEventGetIntegerValueField(e, 41) == std::process::id() as i64 { return e; }
        let ev = match t {
            5 | 6 | 7 | 27 => {
                let p = CGEventGetLocation(e);
                // 遠端模式：游標每次都被拉回中央，位移直接用「目前位置 − 中央」算。
                // 系統的 delta 欄位會把拉回中央那一跳也算進去，造成一進去就被彈回來
                // 用系統的原始位移；剛把游標拉回中央後的 40ms 內忽略（那一跳會被算進位移，造成彈回）
                if PARK.lock().unwrap().is_some() && ENTERED.lock().unwrap().map_or(false, |t| t.elapsed().as_millis() < 40) {
                    return std::ptr::null_mut();
                }
                let (dx, dy) = (CGEventGetIntegerValueField(e, F_DX) as i32, CGEventGetIntegerValueField(e, F_DY) as i32);
                Ev::Move { x: p.x as i32, y: p.y as i32, dx, dy }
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
        let is_move = matches!(ev, Ev::Move { .. });
        if cb(ev) {
            // 遠端模式下游標已經跟滑鼠脫鉤、停在原地，不用再拉回中央
            let _ = is_move;
            std::ptr::null_mut()
        } else { e }
    }
}

/// 檢查「輔助使用」權限；第一次沒有時打開系統設定頁
pub fn capture_ready() -> Result<(), String> {
    static OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if unsafe { AXIsProcessTrusted() } { return Ok(()); }
    if !OPENED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility").spawn();
    }
    Err(t!("需要「輔助使用」權限：請在 系統設定 → 隱私權與安全性 → 輔助使用 勾選 KVMesh（勾選後會自動啟動，不用重開）。\n每次換新版本都要重新勾選一次").into())
}

pub fn start_capture(cb: Cb) -> Result<(), String> {
    capture_ready()?;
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
        _ => Err(t!("無法建立事件監聽：請在 系統設定 → 隱私權與安全性 → 輔助使用 與 輸入監控 允許 KVMesh").into()),
    }
}

/// 目前游標位置（點座標）
pub fn cursor() -> (i32, i32) {
    unsafe {
        let e = CGEventCreate(std::ptr::null_mut());
        if e.is_null() { return (0, 0); }
        let p = CGEventGetLocation(e);
        CFRelease(e);
        (p.x as i32, p.y as i32)
    }
}

pub fn screen_size() -> (i32, i32) {
    let r = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    (r.s.w as i32, r.s.h as i32)
}

/// 主螢幕實際像素是點的幾倍（Retina 通常是 2）：串流解析度要照像素算，字才清楚
/// 主螢幕更新率（Hz）；內建螢幕有時回報 0，就當 60
pub fn refresh_hz() -> u32 {
    extern "C" { fn CGDisplayModeGetRefreshRate(m: *mut std::ffi::c_void) -> f64; }
    unsafe {
        let m = CGDisplayCopyDisplayMode(CGMainDisplayID());
        if m.is_null() { return 60; }
        let hz = CGDisplayModeGetRefreshRate(m as _);
        CGDisplayModeRelease(m);
        if hz >= 30.0 { hz.round() as u32 } else { 60 }
    }
}

pub fn screen_scale() -> f64 {
    unsafe {
        let d = CGMainDisplayID();
        let m = CGDisplayCopyDisplayMode(d);
        if m.is_null() { return 1.0; }
        let px = CGDisplayModeGetPixelWidth(m) as f64;
        CGDisplayModeRelease(m);
        let w = CGDisplayBounds(d).s.w;
        if w > 0.0 { (px / w).max(1.0) } else { 1.0 }
    }
}

/// 螢幕清單：Mac 目前只回報主螢幕（多螢幕之後再做）
pub fn monitors() -> Vec<[i32; 4]> { let (w, h) = screen_size(); vec![[0, 0, w, h]] }

/// 進入/離開遠端模式：凍結並隱藏本機游標
pub fn set_remote(on: bool) {
    let (w, h) = screen_size();
    *PARK.lock().unwrap() = if on { Some((w as f64 / 2.0, h as f64 / 2.0)) } else { None };
    if on { *ENTERED.lock().unwrap() = Some(std::time::Instant::now()); }
    unsafe {
        if on { CGWarpMouseCursorPosition(CGPoint { x: w as f64 / 2.0, y: h as f64 / 2.0 }); }
        // 遠端模式：游標跟滑鼠脫鉤（游標停在中央不動，事件照樣帶移動量）。
        // 以前是每次移動都把游標拉回中央，但 macOS 每次被程式移動游標後會短暫不送滑鼠事件，
        // 移動就會一頓一頓（紀錄裡最長間隔 160～290 ms）
        CGAssociateMouseAndMouseCursorPosition(!on);
        // 記住是否已隱藏，避免隱藏/顯示次數對不上導致游標消失
        if on != HIDDEN.swap(on, std::sync::atomic::Ordering::SeqCst) {
            if on { CGDisplayHideCursor(0); } else { CGDisplayShowCursor(0); }
        }
    }
}

static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 被控時確保游標看得到
pub fn ensure_cursor_visible() {
    unsafe { if HIDDEN.swap(false, std::sync::atomic::Ordering::SeqCst) { CGDisplayShowCursor(0); } CGDisplayShowCursor(0); }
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
    /// 相對移動（遊戲模式）：帶上 delta 欄位，遊戲讀得到
    pub fn mouse_rel(&mut self, dx: i32, dy: i32) {
        let (w, h) = screen_size();
        self.pos = CGPoint { x: (self.pos.x + dx as f64).clamp(0.0, w as f64 - 1.0), y: (self.pos.y + dy as f64).clamp(0.0, h as f64 - 1.0) };
        let (t, b) = if self.buttons[0] { (6, 0) } else if self.buttons[1] { (7, 1) } else if self.buttons[2] { (27, 2) } else { (5, 0) };
        unsafe {
            let e = CGEventCreateMouseEvent(std::ptr::null_mut(), t, self.pos, b);
            CGEventSetIntegerValueField(e, F_DX, dx as i64);
            CGEventSetIntegerValueField(e, F_DY, dy as i64);
            self.post(e);
        }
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
    // 注意：JXA 裡 $.NSPasteboardNameDrag 不是字串，要用實際名稱
    let pb = if drag { "$.NSPasteboard.pasteboardWithName('Apple CF Drag')" } else { "$.NSPasteboard.generalPasteboard" };
    let out = jxa(&format!(
        "ObjC.import('AppKit');var pb={pb};\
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

#[link(name = "AppKit", kind = "framework")]
extern "C" {}
extern "C" {
    fn objc_getClass(n: *const i8) -> Ref;
    fn sel_registerName(n: *const i8) -> Ref;
    fn objc_msgSend();
}

/// 關掉 App Nap：視窗不在最前面時 macOS 會把重繪降速，串流畫面只剩十幾 fps、輸入也變慢
pub fn no_app_nap() {
    unsafe {
        let send_id: extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_str: extern "C" fn(Ref, Ref, *const i8) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_act: extern "C" fn(Ref, Ref, u64, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_ret: extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let info = send_id(objc_getClass(c"NSProcessInfo".as_ptr()), sel_registerName(c"processInfo".as_ptr()));
        let reason = send_str(objc_getClass(c"NSString".as_ptr()), sel_registerName(c"stringWithUTF8String:".as_ptr()), c"KVMesh realtime input and streaming".as_ptr());
        // NSActivityUserInitiated | NSActivityLatencyCritical
        let tok = send_act(info, sel_registerName(c"beginActivityWithOptions:reason:".as_ptr()), 0x00FF_FFFF | 0xFF_0000_0000, reason);
        // 一直留著（retain），整個程式執行期間都有效
        send_ret(tok, sel_registerName(c"retain".as_ptr()));
    }
}

/// 瀏海：(上方黑帶高度, 瀏海左緣 x, 瀏海右緣 x)，單位是點；沒有瀏海時高度是 0
pub fn notch() -> (f32, f32, f32) {
    #[repr(C)] #[derive(Clone, Copy, Default)] struct Ins { top: f64, left: f64, bottom: f64, right: f64 }
    #[repr(C)] #[derive(Clone, Copy, Default)] struct R { x: f64, y: f64, w: f64, h: f64 }
    unsafe {
        let send_id: extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_bool: extern "C" fn(Ref, Ref, Ref) -> bool = std::mem::transmute(objc_msgSend as *const ());
        let send_ins: extern "C" fn(Ref, Ref) -> Ins = std::mem::transmute(objc_msgSend as *const ());
        let send_r: extern "C" fn(Ref, Ref) -> R = std::mem::transmute(objc_msgSend as *const ());
        let scr = send_id(objc_getClass(c"NSScreen".as_ptr()), sel_registerName(c"mainScreen".as_ptr()));
        if scr.is_null() { return (0.0, 0.0, 0.0); }
        // macOS 12 以前沒有這些屬性
        if !send_bool(scr, sel_registerName(c"respondsToSelector:".as_ptr()), sel_registerName(c"auxiliaryTopLeftArea".as_ptr())) { return (0.0, 0.0, 0.0); }
        let ins = send_ins(scr, sel_registerName(c"safeAreaInsets".as_ptr()));
        if ins.top <= 0.0 { return (0.0, 0.0, 0.0); }
        let l = send_r(scr, sel_registerName(c"auxiliaryTopLeftArea".as_ptr()));
        let r = send_r(scr, sel_registerName(c"auxiliaryTopRightArea".as_ptr()));
        let fr = send_r(scr, sel_registerName(c"frame".as_ptr()));
        let (nl, nr) = if l.w > 0.0 && r.w > 0.0 { (l.w, fr.w - r.w) } else { (fr.w / 2.0 - 100.0, fr.w / 2.0 + 100.0) };
        (ins.top as f32, nl as f32, nr as f32)
    }
}

/// 畫面上看得到的視窗：(程式 pid, 層級, 寬, 高)
fn onscreen_windows() -> Vec<(i32, i32, f64, f64)> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGWindowListCopyWindowInfo(opt: u32, rel: u32) -> Ref;
        fn CGRectMakeWithDictionaryRepresentation(d: Ref, r: *mut CGRect) -> bool;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFArrayGetCount(a: Ref) -> isize;
        fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
        fn CFDictionaryGetValue(d: Ref, k: Ref) -> Ref;
        fn CFNumberGetValue(n: Ref, ty: isize, out: *mut i32) -> bool;
        fn CFRelease(r: Ref);
    }
    #[repr(C)] #[derive(Default)] struct CGRect { x: f64, y: f64, w: f64, h: f64 }
    let mut out = Vec::new();
    unsafe {
        let key = |s: &[u8]| CFStringCreateWithCString(std::ptr::null_mut(), s.as_ptr() as *const i8, 0x08000100);
        let (kpid, klayer, kbounds) = (key(b"kCGWindowOwnerPID\0"), key(b"kCGWindowLayer\0"), key(b"kCGWindowBounds\0"));
        let list = CGWindowListCopyWindowInfo(1, 0); // 只列畫面上看得到的
        if !list.is_null() {
            for i in 0..CFArrayGetCount(list) {
                let d = CFArrayGetValueAtIndex(list, i);
                let (mut pid, mut layer) = (0i32, 0i32);
                let p = CFDictionaryGetValue(d, kpid);
                if !p.is_null() { CFNumberGetValue(p, 3, &mut pid); }
                let l = CFDictionaryGetValue(d, klayer);
                if !l.is_null() { CFNumberGetValue(l, 3, &mut layer); }
                let b = CFDictionaryGetValue(d, kbounds);
                let mut r = CGRect::default();
                if !b.is_null() { CGRectMakeWithDictionaryRepresentation(b, &mut r); }
                out.push((pid, layer, r.w, r.h));
            }
            CFRelease(list);
        }
        for k in [kpid, klayer, kbounds] { CFRelease(k); }
    }
    out
}

/// 串流視窗是不是真的在眼前：在目前的桌面上、而且佔滿畫面。
/// 任務控制（向上掃）時視窗會縮成縮圖；切到別的桌面時它不在畫面上。這兩種都算「不在眼前」。
pub fn stream_visible() -> bool {
    let me = std::process::id() as i32;
    let (sw, _) = screen_size();
    onscreen_windows().iter().any(|&(pid, layer, w, _)| pid == me && layer == 0 && w >= sw as f64 * 0.9)
}

/// 任務控制（三指往上滑）開著：系統會蓋一層全螢幕、層級 19 的視窗
pub fn mission_control() -> bool {
    let (sw, sh) = screen_size();
    onscreen_windows().iter().any(|&(_, layer, w, h)| layer == 19 && w >= sw as f64 * 0.9 && h >= sh as f64 * 0.9)
}

/// 串流時：隱藏選單列和 Dock（只在 KVMesh 是前景程式時有效，切走就自動恢復）
pub fn set_kiosk(on: bool) {
    unsafe {
        let send_id: extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_u: extern "C" fn(Ref, Ref, u64) = std::mem::transmute(objc_msgSend as *const ());
        let app = send_id(objc_getClass(c"NSApplication".as_ptr()), sel_registerName(c"sharedApplication".as_ptr()));
        // NSApplicationPresentationHideDock(2) | HideMenuBar(8)
        send_u(app, sel_registerName(c"setPresentationOptions:".as_ptr()), if on { 2 | 8 } else { 0 });
    }
}

/// KVMesh 是不是目前的前景程式（三指滑到別的桌面、點了別的程式時會變成 false）
pub fn app_active() -> bool {
    unsafe {
        let send_id: extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_bool: extern "C" fn(Ref, Ref) -> bool = std::mem::transmute(objc_msgSend as *const ());
        let app = send_id(objc_getClass(c"NSRunningApplication".as_ptr()), sel_registerName(c"currentApplication".as_ptr()));
        send_bool(app, sel_registerName(c"isActive".as_ptr()))
    }
}

/// 剪貼簿變更序號（直接呼叫 NSPasteboard，夠快可以每 250ms 輪詢）
pub fn clip_seq() -> u64 {
    unsafe {
        let send_id: extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_int: extern "C" fn(Ref, Ref) -> isize = std::mem::transmute(objc_msgSend as *const ());
        let cls = objc_getClass(c"NSPasteboard".as_ptr());
        let pb = send_id(cls, sel_registerName(c"generalPasteboard".as_ptr()));
        if pb.is_null() { return 0; }
        send_int(pb, sel_registerName(c"changeCount".as_ptr())) as u64
    }
}

pub fn open_folder(p: &std::path::Path) { let _ = std::process::Command::new("open").arg(p).spawn(); }

/// 拖放的目的地：最前面的 Finder 視窗所在資料夾，否則桌面
pub fn front_folder() -> PathBuf {
    let script = r#"tell application "System Events" to set fa to name of first process whose frontmost is true
if fa is "Finder" then
  tell application "Finder"
    if (count of Finder windows) > 0 then return POSIX path of (target of front Finder window as alias)
  end tell
end if
return POSIX path of (path to desktop folder)"#;
    let out = std::process::Command::new("osascript").args(["-e", script]).output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    if out.is_empty() { crate::core::home_dir().join("Desktop") } else { PathBuf::from(out) }
}

/// 本機送一個 Esc，取消越過邊緣時卡住的拖曳
pub fn cancel_local_drag() {
    let mut i = Injector::new();
    i.key(0x1B, true);
    i.key(0x1B, false);
}

/// 強制結束其他 KVMesh
pub fn no_inherit<T>(_s: &T) {}

/// UDP 封包標成最高優先（DSCP EF＝語音等級）：Wi-Fi 會用最優先的佇列送，不跟下載、同步排隊
pub fn high_priority(s: &std::net::UdpSocket) {
    use std::os::fd::AsRawFd;
    extern "C" { fn setsockopt(fd: i32, level: i32, name: i32, v: *const std::ffi::c_void, len: u32) -> i32; }
    let tos: i32 = 0xB8;
    // IPPROTO_IP＝0、IP_TOS＝3
    unsafe { setsockopt(s.as_raw_fd(), 0, 3, &tos as *const i32 as *const _, 4); }
}

static AWDL_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 全速網路：暫停 AirDrop／接續互通的無線掃描（awdl0）。它會定期把 Wi-Fi 切去別的頻道，
/// 串流每隔幾秒就停約 100 ms。要管理員權限：macOS 會跳出視窗請使用者輸入密碼
pub fn net_boost(on: bool, log: impl Fn(String) + Send + 'static) {
    if AWDL_DOWN.load(std::sync::atomic::Ordering::SeqCst) == on { return; }
    AWDL_DOWN.store(on, std::sync::atomic::Ordering::SeqCst);
    std::thread::spawn(move || {
        let cmd = format!("do shell script \"/sbin/ifconfig awdl0 {}\" with administrator privileges", if on { "down" } else { "up" });
        let ok = std::process::Command::new("osascript").args(["-e", &cmd]).status().map_or(false, |s| s.success());
        if ok { log(if on { "全速網路：已暫停 AirDrop 掃描（關掉遊戲模式就恢復）".into() } else { "全速網路：AirDrop 掃描已恢復".into() }); }
        else {
            AWDL_DOWN.store(!on, std::sync::atomic::Ordering::SeqCst);
            log("全速網路：沒有取得管理員權限，AirDrop 掃描維持原狀".into());
        }
    });
}

/// 程式結束時：若還暫停著就恢復（不跳密碼視窗就做不到，所以只在有暫停時才問）
pub fn net_boost_restore() {
    if AWDL_DOWN.load(std::sync::atomic::Ordering::SeqCst) {
        let _ = std::process::Command::new("osascript").args(["-e", "do shell script \"/sbin/ifconfig awdl0 up\" with administrator privileges"]).status();
    }
}

/// 把 App 帶到前景（從托盤打開時）
pub fn show_main_window() {
    unsafe {
        let send_id: extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(objc_msgSend as *const ());
        let send_b: extern "C" fn(Ref, Ref, bool) = std::mem::transmute(objc_msgSend as *const ());
        let app = send_id(objc_getClass(c"NSApplication".as_ptr()), sel_registerName(c"sharedApplication".as_ptr()));
        send_b(app, sel_registerName(c"activateIgnoringOtherApps:".as_ptr()), true);
    }
}

pub fn kill_other_instances() -> usize {
    let me = std::process::id();
    let out = std::process::Command::new("ps").args(["-axo", "pid=,comm="]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let mut n = 0;
    for l in out.lines() {
        let l = l.trim();
        let Some((pid, comm)) = l.split_once(' ') else { continue };
        let Ok(pid) = pid.parse::<u32>() else { continue };
        let base = comm.trim().rsplit('/').next().unwrap_or("").to_lowercase();
        if pid != me && base == "kvmesh" {
            if std::process::Command::new("kill").args(["-9", &pid.to_string()]).status().map_or(false, |s| s.success()) { n += 1; }
        }
    }
    if n > 0 { std::thread::sleep(std::time::Duration::from_millis(300)); }
    n
}

pub fn init() {
    no_app_nap();
    unsafe {
        // 拉回游標後不要有 0.25 秒的輸入凍結
        CGSetLocalEventsSuppressionInterval(0.0);
        // 允許在背景隱藏游標
        let k = CFStringCreateWithCString(std::ptr::null_mut(), b"SetsCursorInBackground\0".as_ptr() as *const i8, 0x08000100);
        let c = _CGSDefaultConnection();
        CGSSetConnectionProperty(c, c, k, kCFBooleanTrue);
    }
}

extern "C" { fn pthread_set_qos_class_self_np(q: u32, p: i32) -> i32; }
/// 目前執行緒設為最高優先（使用者互動 QoS）
pub fn boost_thread() { unsafe { pthread_set_qos_class_self_np(0x21, 0); } }

pub fn set_game_accel(_off: bool) {}
