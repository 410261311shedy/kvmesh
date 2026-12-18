// 延伸螢幕：
//   主控（Mac）：啟動 kvmesh-display，建虛擬螢幕並把畫面串流到被控端
//   被控端：在 UDP 24804 收串流、解碼，全螢幕顯示；回報顯示時間讓主控量延遲
// 封包格式見 display/main.swift
use crate::core::Shared;
use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::process::Child;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::spawn;
use std::time::{Duration, Instant};

pub const PORT: u16 = 24804;

// ---------------- 被控端 ----------------

pub struct Frame {
    pub w: usize,
    pub h: usize,
    /// 已轉成 RGBA 的像素，直接交給 egui，不再複製
    pub px: Vec<eframe::egui::Color32>,
    /// px 裡裝的是 NV12（Mac 硬體解碼）：前 w×h 位元組是亮度，後面是色度，要用顯示卡轉色
    pub nv12: bool,
    /// NV12 是完整範圍（0～255）
    pub full: bool,
    /// 解碼完成的時間：算它在佇列裡等了多久才畫出來
    pub at: Instant,
    pub id: u32,
    pub ts: u64,
}

pub struct Rx {
    /// 解碼好、等著畫的畫格（最多 4 張：Wi-Fi 常把好幾張一起送到；畫面每秒更新比 60 快，排的很快就消化掉）
    pub frame: Mutex<std::collections::VecDeque<Frame>>,
    pub last: Mutex<Option<Instant>>,
    /// 最後收到任何串流封包（含每秒的 Ping）的時間：畫面靜止時用它判斷串流還在
    pub alive: Mutex<Option<Instant>>,
    sock: UdpSocket,
    from: Mutex<Option<SocketAddr>>,
    /// 每秒顯示的畫格數、解碼時間
    pub stat: Mutex<(u32, f32)>,
    /// 用顯示卡路徑自己開視窗顯示（介面那邊就不用畫）
    pub native: std::sync::atomic::AtomicBool,
    /// 送出端每秒傳來的統計（fps=… mbps=… latency=… rtt=… loss=… res=…）
    pub remote: Mutex<String>,
    /// 收端每秒：FEC 補回的張數、缺封包壞掉的張數
    pub fixed: Mutex<(u32, u32)>,
}

/// 從統計字串取一個值
pub fn stat_get(s: &str, k: &str) -> String {
    s.split_whitespace().find_map(|p| p.strip_prefix(&format!("{k}="))).unwrap_or("").to_string()
}

static RX: std::sync::OnceLock<Arc<Rx>> = std::sync::OnceLock::new();

pub fn rx() -> Option<Arc<Rx>> { RX.get().cloned() }

/// 這台主動停止顯示（取得畫面時游標離開對方）：串流還在也不顯示，等下次 CastStart
/// 最後一次解出畫面距今多久（沒有串流時為 None）：判斷對方是否還活著時參考
pub fn last_frame_age() -> Option<Duration> {
    RX.get().and_then(|r| *r.last.lock().unwrap()).map(|t| t.elapsed())
}
/// 解碼完到畫出來平均等多久（微秒，平滑過）：靈動島顯示用
pub static SHOW_US: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// 解碼方式（見 Config::disp_dec）；改了接收端會在下一張重建解碼器
pub static DEC_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// 測試用：暫時指定編碼方式（-1＝照設定）
pub static ENC_TEST: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);
pub static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 前向錯誤更正（Reed-Solomon，見 fec.rs）：一張畫格的封包每 fec::GROUP 個一組，每組配幾個同位封包（type 7，idx = 組號<<8 | 第幾個）。
/// 某組缺的資料封包數 ≤ 收到的同位封包數：補回來
fn fec_recover(parts: &mut std::collections::HashMap<u16, Vec<u8>>, parities: &std::collections::HashMap<u16, Vec<u8>>, cnt: u16) -> bool {
    let g = crate::fec::GROUP;
    let mut got = false;
    for b in 0..(cnt as usize).div_ceil(g) {
        let (s, e) = (b * g, ((b + 1) * g).min(cnt as usize));
        if (s..e).all(|i| parts.contains_key(&(i as u16))) { continue; }
        let m = crate::fec::parity_count(e - s);
        let par: Vec<Option<Vec<u8>>> = (0..m).map(|j| parities.get(&(((b << 8) | j) as u16)).cloned()).collect();
        let mut d: Vec<Option<Vec<u8>>> = (s..e).map(|i| parts.get(&(i as u16)).cloned()).collect();
        if crate::fec::recover(&mut d, &par) {
            for (k, v) in d.into_iter().enumerate() { parts.entry((s + k) as u16).or_insert_with(|| v.unwrap()); }
            got = true;
        }
    }
    got
}

/// 串流視窗不在前面（三指滑到別的桌面、切到別的程式）：滑鼠鍵盤暫時交回本機，回來再鎖回去
pub static AWAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 串流選單開著（主控端：暫停把鍵鼠送到對方，游標回到本機可以點選單）
pub static MENU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 選單面板展開中（MENU 開著但面板沒展開 = 游標只是停在浮動列上）
/// 交回本機游標的時間（剛交回時不要馬上判斷「離開浮動列」）
pub static MENU_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
pub static PANEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 介面每一幀更新：串流畫面、浮動列在本機螢幕上的位置 [x, y, w, h]（點座標）
pub static VIEW_RECT: std::sync::Mutex<[f32; 4]> = std::sync::Mutex::new([0.0; 4]);
pub static PILL_RECT: std::sync::Mutex<[f32; 4]> = std::sync::Mutex::new([0.0; 4]);
#[allow(dead_code)]
fn in_rect(r: [f32; 4], x: f32, y: f32, pad: f32) -> bool { r[2] > 0.0 && x >= r[0] - pad && x <= r[0] + r[2] + pad && y >= r[1] - pad && y <= r[1] + r[3] + pad }
/// 遠端座標（0..w, 0..h）對應到本機畫面上的點
pub fn to_local(vx: f64, vy: f64, w: f64, h: f64) -> (f32, f32) {
    let v = *VIEW_RECT.lock().unwrap();
    (v[0] + (vx / w) as f32 * v[2], v[1] + (vy / h) as f32 * v[3])
}
/// 本機畫面上的點對應回遠端座標
pub fn to_remote(x: f32, y: f32, w: f64, h: f64) -> (f64, f64) {
    let v = *VIEW_RECT.lock().unwrap();
    if v[2] <= 0.0 { return (w / 2.0, h / 2.0); }
    ((((x - v[0]) / v[2]) as f64 * w).clamp(0.0, w - 1.0), (((y - v[1]) / v[3]) as f64 * h).clamp(0.0, h - 1.0))
}
/// 在浮動列上：浮動列上方（往上推過頭、瀏海那一條）也算，只有往下或往左右離開才算離開
pub fn on_pill(x: f32, y: f32) -> bool {
    let r = *PILL_RECT.lock().unwrap();
    // 串流畫面上下有黑邊時，畫面上緣比靈動島低：游標推到畫面上緣也算碰到
    let v = *VIEW_RECT.lock().unwrap();
    let bottom = (r[1] + r[3]).max(if v[2] > 0.0 { v[1] } else { 0.0 });
    r[2] > 0.0 && x >= r[0] - 2.0 && x <= r[0] + r[2] + 2.0 && y <= bottom + 2.0
}

/// 有串流進來（2 秒內有畫面）
pub fn receiving() -> bool {
    !HOLD.load(std::sync::atomic::Ordering::Relaxed) && rx().map_or(false, |r| r.last.lock().unwrap().is_some() && r.alive.lock().unwrap().map_or(false, |t| t.elapsed() < Duration::from_secs(3)))
}

fn header(ty: u8, frame: u32, ts: u64) -> [u8; 20] {
    let mut p = [0u8; 20];
    p[0] = b'K'; p[1] = b'V'; p[2] = ty;
    p[4..8].copy_from_slice(&frame.to_le_bytes());
    p[12..20].copy_from_slice(&ts.to_le_bytes());
    p
}

impl Rx {
    /// 畫面真的畫上去之後呼叫：回報給主控量延遲
    pub fn shown(&self, id: u32, ts: u64) {
        if let Some(a) = *self.from.lock().unwrap() { let _ = self.sock.send_to(&header(2, id, ts), a); }
    }
}

pub fn start_receiver(shared: Shared) {
    let sock = match UdpSocket::bind(("0.0.0.0", PORT)) {
        Ok(s) => s,
        Err(e) => { shared.log(t!("延伸螢幕埠 {} 無法使用：{}", PORT, e)); return; }
    };
    crate::plat::no_inherit(&sock);
    crate::plat::high_priority(&sock);
    let rx = Arc::new(Rx {
        frame: Mutex::new(std::collections::VecDeque::new()), last: Mutex::new(None), alive: Mutex::new(None),
        sock: sock.try_clone().unwrap(), from: Mutex::new(None), stat: Mutex::new((0, 0.0)), native: std::sync::atomic::AtomicBool::new(false),
        remote: Mutex::new(String::new()), fixed: Mutex::new((0, 0)),
    });
    let _ = RX.set(rx.clone());
    spawn(move || {
        crate::plat::boost_thread();
        #[cfg(windows)]
        let viewer = crate::d3dview::start(rx.clone(), shared.clone());
        DEC_MODE.store(shared.lock().cfg.disp_dec, std::sync::atomic::Ordering::SeqCst);
        let mut dec_mode = DEC_MODE.load(std::sync::atomic::Ordering::SeqCst);
        let Some(mut dec) = Dec::new(&shared) else { return };
        let mut buf = vec![0u8; 8192];
        // 正在組的畫格：片段
        let mut cur: u32 = 0;
        let mut parts: HashMap<u16, Vec<u8>> = HashMap::new();
        let (mut cnt, mut key, mut ts) = (0u16, false, 0u64);
        let mut need_key = true;
        let mut last_req = Instant::now() - Duration::from_secs(1);
        let mut started = false;
        let (mut nshown, mut dsum, mut win) = (0u32, 0f32, Instant::now());
        // 每 5 秒記一次收端各段的張數：收齊、等關鍵畫格而丟掉、解碼出來
        let (mut n_full, mut n_wait, mut n_dec, mut n_broken, mut win5) = (0u32, 0u32, 0u32, 0u32, Instant::now());
        let (mut n_over, mut n_bunch, mut last_dec) = (0u32, 0u32, Instant::now());
        let mut n_fixed = 0u32;
        let (mut last_full, mut gap_full) = (Instant::now(), 0f32);
        // 目前這一格已經收齊交出去了（後面晚到的同位封包、重複封包直接丟）
        let mut done = false;
        let mut parities: std::collections::HashMap<u16, Vec<u8>> = std::collections::HashMap::new();
        let mut px: Vec<eframe::egui::Color32> = Vec::new();
        loop {
            // 換了解碼方式：重建解碼器，從下一張關鍵畫格開始
            if DEC_MODE.load(std::sync::atomic::Ordering::SeqCst) != dec_mode {
                dec_mode = DEC_MODE.load(std::sync::atomic::Ordering::SeqCst);
                if let Some(d) = Dec::new(&shared) { dec = d; need_key = true; }
            }
            let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
            if n < 20 || &buf[..2] != b"KV" { continue; }
            *rx.from.lock().unwrap() = Some(from);
            let gap = rx.alive.lock().unwrap().map_or(Duration::MAX, |t| t.elapsed());
            *rx.alive.lock().unwrap() = Some(Instant::now());
            let ty = buf[2];
            let frame = u32::from_le_bytes(buf[4..8].try_into().unwrap());
            let idx = u16::from_le_bytes(buf[8..10].try_into().unwrap());
            let c = u16::from_le_bytes(buf[10..12].try_into().unwrap());
            let t = u64::from_le_bytes(buf[12..20].try_into().unwrap());
            if ty == 4 { let _ = sock.send_to(&header(5, 0, t), from); continue; }
            if ty == 9 { *rx.remote.lock().unwrap() = String::from_utf8_lossy(&buf[20..n]).into_owned(); continue; }
            // 聲音（idx＝取樣率/100）
            if ty == 8 {
                #[cfg(target_os = "macos")]
                crate::macaudio::push(frame, idx as u32 * 100, &buf[20..n]);
                continue;
            }
            if ty != 1 && ty != 7 { continue; }
            // 新的串流（第一次、換了來源、或停過 3 秒以上）都記一筆
            if !started || gap > Duration::from_secs(3) { started = true; shared.log(t!("延伸螢幕：收到 {} 的畫面串流", from.ip())); }
            if frame != cur {
                if !parts.is_empty() && frame > cur { need_key = true; n_broken += 1; } // 上一格沒收齊：畫面壞了，要關鍵畫格
                // 舊的封包就丟；但主控重開串流時編號會從頭算：關鍵畫格或停了一秒以上就當新串流
                let restart = buf[3] & 1 != 0 || gap > Duration::from_secs(1);
                if frame < cur && cur - frame < 1000 && !restart { continue; }
                cur = frame; parts.clear(); parities.clear(); done = false; cnt = c; key = buf[3] & 1 != 0; ts = t;
            }
            if done { continue; }
            if ty == 7 { parities.insert(idx, buf[20..n].to_vec()); } else { parts.insert(idx, buf[20..n].to_vec()); }
            if parts.len() < cnt as usize {
                if !fec_recover(&mut parts, &parities, cnt) || parts.len() < cnt as usize { continue; }
                n_fixed += 1;
            }
            // 收齊一格
            let mut data = Vec::with_capacity(parts.values().map(|v| v.len()).sum());
            for i in 0..cnt { if let Some(p) = parts.get(&i) { data.extend_from_slice(p); } }
            parts.clear();
            parities.clear();
            done = true;
            n_full += 1;
            // 收齊一張的間隔：跟送出端的間隔比，就知道停頓是不是網路造成的
            { let now = Instant::now(); let g = now.duration_since(last_full).as_secs_f32() * 1000.0; if g < 500.0 { gap_full = gap_full.max(g); } last_full = now; }
            if need_key && !key {
                n_wait += 1;
                if last_req.elapsed() > Duration::from_millis(150) { let _ = sock.send_to(&header(3, 0, 0), from); last_req = Instant::now(); }
                continue;
            }
            need_key = false;
            #[cfg(windows)]
            if let Some(v) = &viewer {
                if crate::d3dview::NEED_KEY.swap(false, std::sync::atomic::Ordering::SeqCst) { need_key = true; }
                *rx.last.lock().unwrap() = Some(Instant::now());
                // 顯示執行緒忙不過來時丟掉會讓畫面壞掉，所以改要關鍵畫格
                if v.try_send(crate::d3dview::Packet { data, id: frame, ts }).is_err() { need_key = true; }
                continue;
            }
            let t0 = Instant::now();
            match dec.decode(&data, &mut px) {
                Ok(Some((w, h))) => {
                    dsum += t0.elapsed().as_secs_f32() * 1000.0;
                    nshown += 1;
                    n_dec += 1;
                    // 交給畫面：舊的那張若還沒畫，就直接換掉（只顯示最新的，不排隊）
                    let mut f = rx.frame.lock().unwrap();
                    let (nv12, full) = (dec.is_nv12(), dec.is_full());
                    f.push_back(Frame { w, h, px: std::mem::take(&mut px), nv12, full, at: Instant::now(), id: frame, ts });
                    // 排太多就丟最舊的：寧可跳一張，也不要整體越來越慢
                    let old = if f.len() > 2 { f.pop_front() } else { None };
                    drop(f);
                    // 被蓋掉＝上一張還沒畫出來新的就到了；擠在一起到＝跟上一張解碼完相隔不到 8 ms
                    if old.is_some() { n_over += 1; }
                    if last_dec.elapsed() < Duration::from_millis(8) { n_bunch += 1; }
                    last_dec = Instant::now();
                    if let Some(o) = old { px = o.px; }
                    *rx.last.lock().unwrap() = Some(Instant::now());
                    shared.repaint();
                }
                Ok(None) => {}
                Err(_) => { need_key = true; }
            }
            if win5.elapsed() >= Duration::from_secs(5) {
                let s = win5.elapsed().as_secs_f32();
                shared.log(format!("延伸螢幕接收：收齊 {:.0}/s（其中 FEC 補回 {:.0}/s）、缺封包 {:.0}/s、等關鍵畫格丟掉 {:.0}/s、解碼 {:.0}/s（來不及畫被蓋掉 {:.0}/s、擠在一起到 {:.0}/s）", n_full as f32 / s, n_fixed as f32 / s, n_broken as f32 / s, n_wait as f32 / s, n_dec as f32 / s, n_over as f32 / s, n_bunch as f32 / s));
                #[cfg(target_os = "macos")]
                { let (ms, lost) = crate::macaudio::stat(); if ms > 0.0 || lost > 0 { shared.log(format!("聲音：緩衝 {ms:.0} ms，累計掉包 {lost}")); } }
                *rx.fixed.lock().unwrap() = (n_fixed, n_broken);
                shared.log(format!("延伸螢幕接收最長間隔 {gap_full:.0} ms"));
                gap_full = 0.0;
                n_over = 0; n_bunch = 0;
                n_fixed = 0; n_full = 0; n_wait = 0; n_dec = 0; n_broken = 0; win5 = Instant::now();
            }
            if win.elapsed() >= Duration::from_secs(1) {
                *rx.stat.lock().unwrap() = (nshown, if nshown > 0 { dsum / nshown as f32 } else { 0.0 });
                nshown = 0; dsum = 0.0; win = Instant::now();
            }
        }
    });
}

/// 解碼器：Windows 用系統內建（Media Foundation，快），其他或失敗時用 openh264
enum Dec {
    #[cfg(windows)]
    Mf(crate::mfdec::MfDecoder),
    Oh(openh264::decoder::Decoder),
    /// Mac：VideoToolbox 硬體解碼（連續失敗就換回軟體解碼）
    #[cfg(target_os = "macos")]
    Vt(crate::macvt::VtDecoder, u32),
}

impl Dec {
    fn new(shared: &Shared) -> Option<Dec> {
        #[cfg(windows)]
        match crate::mfdec::MfDecoder::new() {
            Ok(d) => { shared.log(t!("延伸螢幕：使用 Windows 內建 H.264 解碼器")); return Some(Dec::Mf(d)); }
            Err(e) => shared.log(t!("Windows 內建解碼器無法使用（{}），改用軟體解碼", e)),
        }
        #[cfg(target_os = "macos")]
        match DEC_MODE.load(std::sync::atomic::Ordering::SeqCst) {
            2 => shared.log(t!("延伸螢幕：使用軟體解碼")),
            1 => { shared.log(t!("延伸螢幕：使用 Mac 硬體解碼＋顯示卡轉色（實驗）")); return Some(Dec::Vt(crate::macvt::VtDecoder::new(), 0)); }
            _ => { shared.log(t!("延伸螢幕：使用 Mac 硬體解碼（VideoToolbox）")); return Some(Dec::Vt(crate::macvt::VtDecoder::new_rgb(), 0)); }
        }
        match openh264::decoder::Decoder::new() {
            Ok(d) => Some(Dec::Oh(d)),
            Err(e) => { shared.log(t!("無法建立 H.264 解碼器：{}", e)); None }
        }
    }

    fn is_nv12(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Dec::Vt(d, _) = self { return d.is_nv12(); }
        false
    }

    fn is_full(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Dec::Vt(d, _) = self { return d.is_full(); }
        false
    }

    fn decode(&mut self, data: &[u8], px: &mut Vec<eframe::egui::Color32>) -> Result<Option<(usize, usize)>, ()> {
        #[cfg(target_os = "macos")]
        if let Dec::Vt(d, fails) = self {
            let r = d.decode(data, px);
            // 連續收到畫面卻解不出來（例如對方解析度來回切換後解碼器卡住），也當作失敗處理
            let r = match r { Ok(None) if !data.is_empty() => Err(0), x => x };
            match r {
                Ok(r) => { *fails = 0; return Ok(r); }
                Err(_) => {
                    *fails += 1;
                    // 第 5 次：整個重建硬體解碼器，從下一張關鍵畫格重新開始
                    if *fails == 5 { *d = if d.is_nv12() { crate::macvt::VtDecoder::new() } else { crate::macvt::VtDecoder::new_rgb() }; }
                    // 硬體解碼一直失敗：換回軟體解碼（下一張關鍵畫格開始）
                    if *fails >= 40 { if let Ok(o) = openh264::decoder::Decoder::new() { *self = Dec::Oh(o); } }
                    return Err(());
                }
            }
        }
        match self {
            #[cfg(target_os = "macos")]
            Dec::Vt(..) => Err(()),
            #[cfg(windows)]
            Dec::Mf(d) => d.decode(data, px).map_err(|_| ()),
            Dec::Oh(d) => match d.decode(data) {
                Ok(Some(yuv)) => {
                    use openh264::formats::YUVSource;
                    let (w, h) = yuv.dimensions();
                    px.resize(w * h, eframe::egui::Color32::BLACK);
                    // Color32 就是 4 個位元組的 RGBA，解碼直接寫進去
                    let bytes = unsafe { std::slice::from_raw_parts_mut(px.as_mut_ptr() as *mut u8, px.len() * 4) };
                    yuv.write_rgba8(bytes);
                    Ok(Some((w, h)))
                }
                Ok(None) => Ok(None),
                Err(_) => Err(()),
            },
        }
    }
}

// ---------------- 主控（Mac） ----------------

pub struct Streamer {
    child: Option<Child>,
    /// Windows 主控：程序內的發送執行緒（drop 時停止）
    #[cfg(windows)]
    _win: Option<crate::winsend::Sender>,
    pub sig: Vec<String>,
}

impl Drop for Streamer {
    fn drop(&mut self) { if let Some(c) = &mut self.child { let _ = c.kill(); let _ = c.wait(); } }
}

/// 開始把虛擬螢幕串流給 peer；side 是虛擬螢幕放在主螢幕的哪一邊
/// 依設定算出串流參數（解析度上限、幀率、碼率、靜止時重送間隔）
pub fn stream_args(cfg: &crate::core::Config, w: i32, h: i32) -> Vec<String> {
    let native = (w as i64 * h as i64).max(1) as u64;
    // (幀率, 起始碼率, 最高碼率, 自動解析度像素數, 靜止重送 ms)
    let (fps, start, max, auto_px, idle) = match cfg.disp_preset {
        1 => (120, 8, 20, 1600 * 900, 200),         // 流暢優先：900p，網路差也順
        2 => (120, 30, 80, native, 200),             // 畫質優先：原生解析度、高碼率
        3 => (15, 3, 8, native, 1000),               // 靜態畫面：原生解析度、低幀率、省流量
        4 => (120, 20, 30, 1920 * 1080, 200),        // 遊戲：1080p、碼率穩定在 20～30，不會一張太大塞住網路
        _ => (120, 15, 40, 1920 * 1080, 200),        // 自動：1080p，碼率依網路升降（120 張：送出端螢幕更新率不到就照它的）
    };
    // 手動指定碼率：從這個碼率開始，最高也是它
    let (start, max) = if cfg.disp_mbps > 0 { (cfg.disp_mbps, cfg.disp_mbps) } else { (start, max) };
    let px = match cfg.disp_res { 1 => native, 2 => 1920 * 1080, 3 => 1600 * 900, 4 => 1280 * 720, _ => auto_px }.min(native);
    let fps = if cfg.disp_fps == 0 { fps } else { cfg.disp_fps.clamp(5, 120) };
    vec!["--fps".into(), fps.to_string(), "--start".into(), start.to_string(), "--mbps".into(), max.to_string(),
         "--maxpx".into(), px.to_string(), "--idle".into(), idle.to_string(), "--audio".into(), cfg.disp_audio.to_string(), "--enc".into(), { let t = ENC_TEST.load(std::sync::atomic::Ordering::SeqCst); if t >= 0 { t as u8 } else { cfg.disp_enc } }.to_string()]
}

/// 把串流統計轉成好讀的一句話
pub fn pretty_stat(s: &str) -> String {
    let get = |k: &str| s.split_whitespace().find_map(|p| p.strip_prefix(&format!("{k}="))).unwrap_or("").to_string();
    let (fps, mbps, lat, rtt, loss, res) = (get("fps"), get("mbps"), get("latency"), get("rtt"), get("loss"), get("res"));
    let rtt_v: f32 = rtt.parse().unwrap_or(0.0);
    let loss_v: u32 = loss.parse().unwrap_or(0);
    let net = if loss_v > 0 || rtt_v > 120.0 { t!("網路不穩") } else if rtt_v > 40.0 { t!("網路普通") } else { t!("網路良好") };
    let lat = if lat.starts_with('-') { "—".into() } else { format!("{lat} ms") };
    t!("{} fps · {} Mbps · 延遲 {} · {} · {}", fps, mbps, lat, res.replace('x', "×"), net)
}

pub fn start_stream(shared: &Shared, peer: &str, ip: std::net::IpAddr, w: i32, h: i32, side: &str, extra: &[String]) -> Option<Streamer> {
    // Windows 主控：鏡像主螢幕，程序內擷取＋編碼（不需要 kvmesh-display）
    #[cfg(windows)]
    {
        let _ = (w, h, side);
        let s = crate::winsend::start(shared, peer, ip, extra)?;
        return Some(Streamer { child: None, _win: Some(s), sig: extra.to_vec() });
    }
    #[cfg(not(windows))]
    {
    let exe = std::env::current_exe().ok()?.with_file_name("kvmesh-display");
    if !exe.exists() { shared.log(t!("找不到 kvmesh-display（延伸螢幕只支援 Mac 主控）")); return None; }
    let mut child = Command::new(&exe)
        .args(["--to", &ip.to_string(), "--w", &w.to_string(), "--h", &h.to_string(), "--side", side]).args(extra)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|e| shared.log(t!("無法啟動延伸螢幕：{}", e))).ok()?;
    let out = child.stdout.take()?;
    let sh = shared.clone();
    let name = peer.to_string();
    spawn(move || {
        use std::io::BufRead;
        let mut n = 0u32;
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(s) = line.strip_prefix("STAT ") {
                sh.lock().display_stat = Some(s.to_string());
                n += 1;
                if n % 10 == 1 { sh.log(t!("延伸螢幕 {}：{}", name, s)); }
                sh.repaint();
            } else if let Some(e) = line.strip_prefix("ERR ") {
                sh.log(t!("延伸螢幕錯誤：{}", e));
            } else if line.starts_with("READY") {
                sh.log(t!("延伸螢幕 {}：已開始串流（{}×{}）。在「系統設定 → 顯示器」可調整位置", name, w, h));
            }
        }
        sh.lock().display_stat = None;
        sh.repaint();
    });
    Some(Streamer { child: Some(child), sig: extra.to_vec() })
    }
}

/// 解碼測速（Mac）：檔案是 Annex-B，用 AUD（00 00 00 01 09）切成一張一張
#[cfg(target_os = "macos")]
pub fn bench_dec(data: &[u8]) {
    let mut cuts: Vec<usize> = (0..data.len().saturating_sub(5)).filter(|&i| data[i..i + 5] == [0, 0, 0, 1, 9]).collect();
    cuts.push(data.len());
    let frames: Vec<&[u8]> = cuts.windows(2).map(|w| &data[w[0]..w[1]]).collect();
    let mut px = Vec::new();
    let mut last: Vec<Vec<eframe::egui::Color32>> = Vec::new();
    for hw in [true, false] {
        let mut d = if hw { Dec::Vt(crate::macvt::VtDecoder::new_rgb(), 0) } else { Dec::Oh(openh264::decoder::Decoder::new().unwrap()) };
        let (mut n, mut sum, mut worst, mut fail) = (0u32, 0f64, 0f64, 0u32);
        for f in &frames {
            let t = std::time::Instant::now();
            match d.decode(f, &mut px) {
                Ok(Some(_)) => { let ms = t.elapsed().as_secs_f64() * 1000.0; n += 1; sum += ms; worst = worst.max(ms); }
                Ok(None) => {}
                Err(_) => fail += 1,
            }
        }
        last.push(px.clone());
        if hw { println!("  其中複製像素平均 {:.2} ms", crate::macvt::COPY_US.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0 / n.max(1) as f64); }
        println!("{}: {} 張，平均 {:.2} ms，最慢 {:.2} ms，失敗 {}", if hw { "硬體 VideoToolbox" } else { "軟體 openh264" }, n, sum / n.max(1) as f64, worst, fail);
    }
    // NV12 輸出：用跟著色器同一套公式在 CPU 轉，跟軟體解碼比
    {
        let mut d = Dec::Vt(crate::macvt::VtDecoder::new(), 0);
        let (mut n, mut sum, mut dims) = (0u32, 0f64, (0, 0));
        crate::macvt::COPY_US.swap(0, std::sync::atomic::Ordering::Relaxed);
        for f in &frames {
            let t = std::time::Instant::now();
            if let Ok(Some(wh)) = d.decode(f, &mut px) { n += 1; sum += t.elapsed().as_secs_f64() * 1000.0; dims = wh; }
        }
        println!("硬體 NV12（顯示卡轉色）: {} 張，平均 {:.2} ms，其中複製 {:.2} ms", n, sum / n.max(1) as f64, crate::macvt::COPY_US.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0 / n.max(1) as f64);
        let (w, h) = dims;
        let b = unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) };
        if w > 0 && last.len() == 2 && last[1].len() == w * h {
            let cw = (w + 1) / 2 * 2;
            let mut diff = 0f64;
            for y in 0..h { for x in 0..w {
                let yy = (b[y * w + x] as f64 - 16.0) * 1.164383;
                let o = w * h + (y / 2) * cw + (x / 2) * 2;
                let (u, v) = (b[o] as f64 - 128.0, b[o + 1] as f64 - 128.0);
                let rgb = [yy + 1.596027 * v, yy - 0.391762 * u - 0.812968 * v, yy + 2.017232 * u].map(|c| c.clamp(0.0, 255.0));
                let s = last[1][y * w + x];
                diff += (rgb[0] - s.r() as f64).abs() + (rgb[1] - s.g() as f64).abs() + (rgb[2] - s.b() as f64).abs();
            } }
            println!("NV12 轉色與軟體畫面平均差：{:.2}（每通道）", diff / (w * h * 3) as f64);
        }
    }
    // 兩種解碼結果的最後一張：每個色彩通道的平均差（0～255）
    if last.len() == 2 && last[0].len() == last[1].len() && !last[0].is_empty() {
        let d: u64 = last[0].iter().zip(&last[1]).map(|(a, b)| (a.r() as i32 - b.r() as i32).unsigned_abs() as u64 + (a.g() as i32 - b.g() as i32).unsigned_abs() as u64 + (a.b() as i32 - b.b() as i32).unsigned_abs() as u64).sum();
        for &(x, y) in &[(100usize, 100usize), (960, 540), (1500, 900)] { let i = y * 1920 + x; if i < last[0].len() { println!("({x},{y}) 硬體 {:?} 軟體 {:?}", last[0][i], last[1][i]); } }
        println!("硬體與軟體畫面平均差：{:.2}（每通道，0～255）", d as f64 / (last[0].len() * 3) as f64);
    }
}
