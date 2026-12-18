//! 被取得畫面時，在這台（被控的 Windows）右上角顯示一個浮動的圓形「結束」按鈕。
//! 從主控那邊透過串流點它，或直接在這台點它，都會結束這次取得畫面。
//! 另外回報這台的游標有沒有被隱藏（FPS 遊戲會藏游標、鎖滑鼠）。
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const SIZE: i32 = 44;
const KEY: COLORREF = COLORREF(0x00FF00FF); // 洋紅色＝透明（圓形以外的部分）

static HWND_NOW: AtomicIsize = AtomicIsize::new(0);
static ON_CLICK: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

/// 顯示按鈕（已經顯示就不動）；on_click 在按鈕被點時呼叫
pub fn show(on_click: Box<dyn Fn() + Send>) {
    *ON_CLICK.lock().unwrap() = Some(on_click);
    if HWND_NOW.load(Ordering::SeqCst) != 0 { return; }
    std::thread::spawn(|| unsafe { run() });
}

/// 收起按鈕
pub fn hide() {
    let h = HWND_NOW.swap(0, Ordering::SeqCst);
    if h != 0 { unsafe { let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)); } }
}

/// 這台的游標目前是否被隱藏（遊戲藏起來或鎖住）
pub fn cursor_hidden() -> bool {
    unsafe {
        let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        if GetCursorInfo(&mut ci).is_err() { return false; }
        // flags 0＝沒顯示；CURSOR_SUPPRESSED（2）是觸控模式的系統隱藏，不算遊戲鎖定
        if ci.flags.0 == 0 { return true; }
        // 游標被限制在很小的範圍（遊戲把滑鼠鎖在視窗中央）也算
        let mut r = RECT::default();
        if GetClipCursor(&mut r).is_ok() {
            let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
            if (r.right - r.left) < w / 4 && (r.bottom - r.top) < h / 4 { return true; }
        }
        false
    }
}

unsafe fn run() {
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let class = w!("KVMeshExitButton");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc_), hInstance: inst.into(), lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(), ..Default::default()
    };
    RegisterClassW(&wc);
    // 主螢幕右上角
    let sw = GetSystemMetrics(SM_CXSCREEN);
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
        class, w!("KVMesh"), WS_POPUP, sw - SIZE - 16, 16, SIZE, SIZE, None, None, Some(inst.into()), None,
    ) else { return };
    let _ = SetLayeredWindowAttributes(hwnd, KEY, 235, LWA_COLORKEY | LWA_ALPHA);
    HWND_NOW.store(hwnd.0 as isize, Ordering::SeqCst);
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    // 每半秒重新貼齊右上角並保持最上層：串流開始時螢幕解析度可能會切換（配合主控比例）
    SetTimer(Some(hwnd), 1, 500, None);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    let _ = HWND_NOW.compare_exchange(hwnd.0 as isize, 0, Ordering::SeqCst, Ordering::SeqCst);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let bg = CreateSolidBrush(KEY);
            FillRect(dc, &RECT { left: 0, top: 0, right: SIZE, bottom: SIZE }, bg);
            let _ = DeleteObject(bg.into());
            // 深色圓底＋白色 X
            let fill = CreateSolidBrush(COLORREF(0x00302A26));
            let ring = CreatePen(PS_SOLID, 2, COLORREF(0x00FFFFFF));
            let ob = SelectObject(dc, fill.into());
            let op = SelectObject(dc, ring.into());
            let _ = Ellipse(dc, 2, 2, SIZE - 2, SIZE - 2);
            let x = CreatePen(PS_SOLID, 4, COLORREF(0x00FFFFFF));
            SelectObject(dc, x.into());
            let (a, b) = (15, SIZE - 15);
            let _ = MoveToEx(dc, a, a, None); let _ = LineTo(dc, b, b);
            let _ = MoveToEx(dc, b, a, None); let _ = LineTo(dc, a, b);
            SelectObject(dc, ob); SelectObject(dc, op);
            let _ = DeleteObject(fill.into()); let _ = DeleteObject(ring.into()); let _ = DeleteObject(x.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER => {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), sw - SIZE - 16, 16, SIZE, SIZE, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP => {
            if let Some(f) = ON_CLICK.lock().unwrap().as_ref() { f(); }
            LRESULT(0)
        }
        WM_CLOSE => { let _ = DestroyWindow(hwnd); LRESULT(0) }
        WM_DESTROY => { PostQuitMessage(0); LRESULT(0) }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
