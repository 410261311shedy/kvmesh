// 主控端：擷取本機鍵鼠，依佈局在螢幕邊緣切換到其他電腦
use crate::core::*;
use crate::fast;
use crate::files;
use crate::plat::{self, Ev};
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Client {
    tx: Sender<Msg>, os: String,
    /// 對方整個桌面（所有螢幕的外框）的大小；游標座標以外框左上角為 0,0
    w: i32, h: i32,
    /// 外框左上角在對方桌面座標的位置（送 Pos 時加回去）
    ox: i32, oy: i32,
    /// 每個螢幕 [x, y, w, h]，相對外框
    mons: Vec<[i32; 4]>,
    ip: IpAddr, token: u64, stream: TcpStream, last_pong: Instant,
}

/// 把點放進最近的螢幕裡（螢幕之間有空隙、或從外框角落進來時用）
fn snap(mons: &[[i32; 4]], x: f64, y: f64) -> (f64, f64) {
    let mut best = (x, y, f64::MAX);
    for m in mons {
        let cx = x.clamp(m[0] as f64, (m[0] + m[2] - 1) as f64);
        let cy = y.clamp(m[1] as f64, (m[1] + m[3] - 1) as f64);
        let d = (cx - x).powi(2) + (cy - y).powi(2);
        if d < best.2 { best = (cx, cy, d); }
    }
    (best.0, best.1)
}

fn inside(mons: &[[i32; 4]], x: f64, y: f64) -> bool {
    mons.iter().any(|m| x >= m[0] as f64 && y >= m[1] as f64 && x < (m[0] + m[2]) as f64 && y < (m[1] + m[3]) as f64)
}

/// 從 Hello 的螢幕清單算外框：回傳 (外框寬, 高, 左, 上, 相對外框的螢幕清單)
fn desktop(w: i32, h: i32, mons: &[[i32; 4]]) -> (i32, i32, i32, i32, Vec<[i32; 4]>) {
    if mons.is_empty() { return (w, h, 0, 0, vec![[0, 0, w, h]]); }
    let l = mons.iter().map(|m| m[0]).min().unwrap();
    let t = mons.iter().map(|m| m[1]).min().unwrap();
    let r = mons.iter().map(|m| m[0] + m[2]).max().unwrap();
    let b = mons.iter().map(|m| m[1] + m[3]).max().unwrap();
    (r - l, b - t, l, t, mons.iter().map(|m| [m[0] - l, m[1] - t, m[2], m[3]]).collect())
}

type Desk = (i32, i32, i32, i32, Vec<[i32; 4]>);

/// 本機所有螢幕合起來的桌面外框（寬, 高, 左, 上, 各螢幕相對外框）。
/// 邊緣判斷每個滑鼠事件都會用，所以每 2 秒才重新向系統查一次（拔插螢幕後最多 2 秒生效）。
fn local_desk() -> Desk {
    static CACHE: std::sync::OnceLock<Mutex<Option<(Instant, Desk)>>> = std::sync::OnceLock::new();
    let mut c = CACHE.get_or_init(|| Mutex::new(None)).lock().unwrap();
    if let Some((t, d)) = c.as_ref() {
        if t.elapsed() < Duration::from_secs(2) { return d.clone(); }
    }
    let (w, h) = plat::screen_size();
    let d = desktop(w, h, &plat::monitors());
    *c = Some((Instant::now(), d.clone()));
    d
}

struct Engine {
    shared: Shared,
    me: String,
    size: (i32, i32),
    clients: HashMap<String, Client>,
    connecting: HashSet<String>,
    active: Option<String>,
    vx: f64,
    vy: f64,
    held: HashSet<u16>,
    move_stat: crate::fast::MoveStat,
    /// 遊戲模式按住穿越鍵時累積的推力（往哪個邊推了多遠）
    push: (f64, f64),
    last_switch: Instant,
    udp: UdpSocket,
    seq: u32,
    /// 這台目前是不是主控（不是的話只看搶主控快捷鍵，其他事件放行）
    enabled: bool,
    /// 延伸螢幕串流（每台一個）
    streams: HashMap<String, crate::display::Streamer>,
    /// 正在取得畫面的電腦（右鍵「取得畫面」發起，結束前滑鼠鎖在它的畫面裡）
    viewing: Option<String>,
    /// 目前正在串流過來的電腦
    casting: Option<String>,
    /// 取得畫面中，對方的游標被遊戲藏起來／鎖住了：送相對移動、不畫游標
    remote_hidden: bool,
}

type E = Arc<Mutex<Engine>>;
static ENGINE: std::sync::OnceLock<E> = std::sync::OnceLock::new();

fn now_ms() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 }

/// 佈局改了：送給所有被控端
pub fn broadcast_layout(except: Option<&str>) {
    let Some(e) = ENGINE.get() else { return };
    let e = e.lock().unwrap();
    if !e.enabled { return; }
    let layout = e.shared.lock().cfg.layout.clone();
    for (n, c) in &e.clients {
        if Some(n.as_str()) != except { let _ = c.tx.send(Msg::Layout { layout: layout.clone() }); }
    }
}

/// 串流選單：開關（游標在「取得畫面」的電腦上時才有效）
pub fn stream_menu(open: bool) {
    if let Some(e) = ENGINE.get() { e.lock().unwrap().set_menu(open); }
}

/// 游標離開浮動列／選單：回到對方畫面上對應的位置繼續操作
pub fn resume_at(x: f32, y: f32) {
    if let Some(e) = ENGINE.get() {
        let mut e = e.lock().unwrap();
        let Some(a) = e.active.clone() else { return };
        let Some((w, h, ox, oy)) = e.clients.get(&a).map(|c| (c.w as f64, c.h as f64, c.ox, c.oy)) else { return };
        let (mut vx, mut vy) = crate::display::to_remote(x, y, w, h);
        // 還在浮動列上（例如按 Esc 關掉）：放到浮動列下方，免得馬上又被交回本機
        let p = *crate::display::PILL_RECT.lock().unwrap();
        if crate::display::on_pill(x, y) { vy = crate::display::to_remote(x, p[1] + p[3] + 12.0, w, h).1; }
        vx = vx.clamp(0.0, w - 1.0);
        e.vx = vx; e.vy = vy;
        e.set_menu(false);
        let c = e.clients.get(&a).map(|c| c.tx.clone());
        if let Some(tx) = c { let _ = tx.send(Msg::Pos { x: vx as i32 + ox, y: vy as i32 + oy }); }
    }
}

/// 串流選單「回到 Mac」：離開對方，游標回到本機原來的位置
pub fn leave_to_local(x: i32, y: i32) {
    if let Some(e) = ENGINE.get() {
        let mut e = e.lock().unwrap();
        if let Some(c) = e.active.as_ref().and_then(|a| e.clients.get(a)) { let _ = c.tx.send(Msg::Leave { to_ip: None }); }
        e.go_local(x, y);
    }
}

/// 取得畫面中、游標在對方那邊時：游標在本機畫面上的位置（主控自己畫游標，不用等畫面傳回來）
pub fn view_cursor() -> Option<(f32, f32)> {
    let e = ENGINE.get()?.try_lock().ok()?;
    let a = e.active.as_ref()?;
    if crate::display::MENU.load(std::sync::atomic::Ordering::SeqCst) { return None; }
    if e.viewing.as_ref() != Some(a) || e.remote_hidden { return None; }
    let c = e.clients.get(a)?;
    Some(crate::display::to_local(e.vx, e.vy, c.w as f64, c.h as f64))
}

/// 串流選單改了設定：重新開始串流套用
pub fn recast() {
    if let Some(e) = ENGINE.get() {
        let mut e = e.lock().unwrap();
        let a = e.active.clone();
        e.cast_follow(a.clone(), None);
        e.cast_follow(None, a);
    }
}

/// 右鍵「取得畫面」：請這台串流過來，游標進到它畫面正中央並鎖在裡面
pub fn view_now(name: &str) {
    if let Some(e) = ENGINE.get() { e.lock().unwrap().start_view(name.to_string()); }
}

/// 取得畫面時盯著串流視窗是否在前面：不在前面（滑到別的桌面、切程式）就把滑鼠鍵盤交回本機，
/// 串流照常；回到串流視窗時再鎖回對方畫面。只要呼叫一次
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
static PANEL_WAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "macos")]
pub fn watch_focus() {
    std::thread::spawn(|| {
        use std::sync::atomic::Ordering::SeqCst;
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let Some(e) = ENGINE.get() else { continue };
            let (viewing_here, elsewhere) = { let e = e.lock().unwrap(); (e.viewing.is_some() && e.active == e.viewing, e.active.is_some()) };
            // 三指往上滑（任務控制）：游標在別台（滑過邊緣過去的、遊戲模式鎖著的）就一律回到 Mac，
            // 不然任務控制畫面什麼都點不到。取得畫面中則照下面的方式先交回本機、回來再鎖回去
            if elsewhere && !viewing_here && plat::mission_control() {
                let mut e = e.lock().unwrap();
                e.shared.log("任務控制：游標回到本機");
                if e.game() { e.set_game(false); }
                if let Some(c) = e.active.as_ref().and_then(|a| e.clients.get(a)) { let _ = c.tx.send(Msg::Leave { to_ip: None }); }
                let (x, y) = plat::cursor();
                e.go_local(x, y);
                continue;
            }
            let away = crate::display::AWAY.load(SeqCst);
            if !viewing_here { if away { crate::display::AWAY.store(false, SeqCst); } continue; }
            // 在前面＝程式是前景、而且串流視窗真的佔滿眼前（不是在任務控制縮圖、也不是切到別的桌面）
            let front = plat::app_active() && plat::stream_visible();
            if !front && !away {
                crate::display::AWAY.store(true, SeqCst);
                PANEL_WAS.store(crate::display::PANEL.load(SeqCst), SeqCst);
                let mut e = e.lock().unwrap();
                e.shared.log("取得畫面：串流視窗不在前面，滑鼠鍵盤先交回本機");
                e.set_menu(true);
            } else if front && away {
                crate::display::AWAY.store(false, SeqCst);
                // 離開前選單是開著的：回來時選單照樣開著、游標留在本機，可以繼續點
                if PANEL_WAS.load(SeqCst) { continue; }
                let (x, y) = plat::cursor();
                { e.lock().unwrap().shared.log("取得畫面：回到串流視窗，滑鼠鎖回對方畫面"); }
                resume_at(x as f32, y as f32);
            }
        }
    });
}

/// 取得畫面中把滑鼠鍵盤交回本機（串流照常，選單打開）
pub fn release_to_local() {
    if let Some(e) = ENGINE.get() { e.lock().unwrap().set_menu(true); }
}

/// 結束取得畫面：停串流、游標回本機正中央
pub fn end_view() {
    if let Some(e) = ENGINE.get() { e.lock().unwrap().end_view(); }
}

/// 目前正在取得哪台的畫面
pub fn viewing() -> Option<String> { ENGINE.get()?.try_lock().ok()?.viewing.clone() }

/// 主控端介面上的遊戲模式開關：只在游標位於其他電腦時有效
pub fn set_game_from_ui(on: bool) {
    if let Some(e) = ENGINE.get() {
        let mut e = e.lock().unwrap();
        if e.active.is_some() || !on { e.set_game(on); }
    }
}

/// 成為主控（按鈕或 Ctrl+Alt+M）
pub fn go_home() { if let Some(e) = ENGINE.get() { let mut e = e.lock().unwrap(); if e.active.is_some() { e.set_game(false); let (w, h) = e.size; e.go_local(w / 2, h / 2); } } }
pub fn become_master() { if let Some(e) = ENGINE.get() { e.lock().unwrap().become_master(); } }

/// 啟動後若上次是主控、且 3 秒內沒看到別的主控，就自動接回
pub fn resume_master_if_preferred(shared: Shared) {
    if !shared.lock().cfg.prefer_master { return; }
    spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        let other = shared.lock().peers.values().any(|p| p.role == "server" && p.last_seen.map_or(false, |t| t.elapsed() < Duration::from_secs(5)));
        if !other { become_master(); }
    });
}

/// 收到其他電腦的公告
pub fn on_peer(name: String, role: String, ip: IpAddr, epoch: u64) {
    let Some(eng) = ENGINE.get() else { return };
    let mut e = eng.lock().unwrap();
    if role == "server" {
        let mut st = e.shared.lock();
        st.max_epoch = st.max_epoch.max(epoch);
    }
    if !e.enabled { return; }
    if role == "server" {
        // 有更新的主控出現：讓位
        let mine = e.shared.lock().epoch;
        if epoch > mine || (epoch == mine && name > e.me) {
            e.shared.log(t!("{} 搶走了主控，這台改為被控端", name));
            e.shared.lock().cfg.prefer_master = false;
            e.demote();
        }
        return;
    }
    if role != "client" || e.clients.contains_key(&name) || !e.connecting.insert(name.clone()) { return; }
    drop(e);
    let e4 = eng.clone();
    spawn(move || connect(e4, name, ip));
}

/// 每台都會啟動：安裝鍵鼠監聽，但在成為主控前都不攔截
pub fn init(shared: Shared) -> Result<(), String> {
    let me = shared.lock().cfg.name.clone();
    let udp = UdpSocket::bind(("0.0.0.0", 0)).map_err(|e| t!("UDP 失敗：{}", e))?;
    crate::plat::no_inherit(&udp);
    crate::plat::high_priority(&udp);
    let eng: E = Arc::new(Mutex::new(Engine {
        shared: shared.clone(), me, size: plat::screen_size(), clients: HashMap::new(), connecting: HashSet::new(),
        active: None, vx: 0.0, vy: 0.0, held: HashSet::new(), move_stat: crate::fast::MoveStat::new(), push: (0.0, 0.0), last_switch: Instant::now(), viewing: None, casting: None, remote_hidden: false,
        udp: udp.try_clone().unwrap(), seq: 0, enabled: false, streams: HashMap::new(),
    }));
    let _ = ENGINE.set(eng.clone());
    let e2 = eng.clone();
    plat::start_capture(Box::new(move |ev| e2.lock().map(|mut e| e.on_event(ev)).unwrap_or(false)))?;

    // UDP：收 Pong 算延遲
    let e5 = eng.clone();
    spawn(move || {
        let mut buf = [0u8; 64];
        loop {
            let Ok((n, _)) = udp.recv_from(&mut buf) else { continue };
            let Some((token, _, Msg::UPong { ts: t })) = fast::decode(&buf[..n]) else { continue };
            let rtt = (fast::now_us().saturating_sub(t)) as f64 / 1000.0;
            let mut e = e5.lock().unwrap();
            let sh = e.shared.clone();
            if let Some((name, c)) = e.clients.iter_mut().find(|(_, c)| c.token == token) {
                c.last_pong = Instant::now();
                if let Some(p) = sh.lock().peers.get_mut(name) { p.rtt_ms = Some(rtt); }
                if sh.lock().game { let _ = c.tx.send(Msg::Stats { rtt }); }
            }
        }
    });
    // 每秒量一次延遲
    let e6 = eng.clone();
    spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let mut e = e6.lock().unwrap();
        let names: Vec<String> = e.clients.keys().cloned().collect();
        for n in names { e.fast(&n, Msg::UPing { ts: fast::now_us() }); }
        // 安全：正在控制的那台超過 3 秒沒回應，就斷開並回到本機，避免本機輸入一直被吞掉
        if let Some(a) = e.active.clone() {
            // 正在看它的畫面、畫面還在進來：就算回應封包偶爾掉了也不算斷線（串流中 Wi-Fi 很忙）
            let video_ok = e.viewing.as_deref() == Some(a.as_str()) && crate::display::last_frame_age().map_or(false, |d| d < Duration::from_secs(2));
            let limit = if e.viewing.as_deref() == Some(a.as_str()) { 6 } else { 3 };
            let quiet = e.clients.get(&a).map(|c| c.last_pong.elapsed());
            if let Some(q) = quiet { if q > Duration::from_millis(1500) && q < Duration::from_millis(2500) { e.shared.log(format!("{a} 已 {:.1} 秒沒回應（畫面{}）", q.as_secs_f32(), if video_ok { "還在進來" } else { "也停了" })); } }
            let dead = !video_ok && e.clients.get(&a).map_or(true, |c| c.token != 0 && c.last_pong.elapsed() > Duration::from_secs(limit));
            if dead {
                if let Some(c) = e.clients.remove(&a) { let _ = c.stream.shutdown(std::net::Shutdown::Both); }
                let (w, h) = e.size;
                e.go_local(w / 2, h / 2);
                e.shared.log(t!("{} 沒有回應，已回到本機", a));
            }
        }
        e.sync_streams();
        drop(e);
        e6.lock().unwrap().shared.repaint();
    });

    Ok(())
}

fn connect(eng: E, name: String, ip: IpAddr) {
    let shared = eng.lock().unwrap().shared.clone();
    let res = (|| -> std::io::Result<(TcpStream, BufReader<TcpStream>, String, String, i32, i32, u64, Vec<[i32; 4]>)> {
        let mut s = TcpStream::connect_timeout(&SocketAddr::new(ip, CTRL_PORT), Duration::from_secs(3))?;
        s.set_nodelay(true)?;
        let mut r = BufReader::new(s.try_clone()?);
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let Msg::Hello { name, os, w, h, challenge, mons } = read_msg(&mut r)? else { return Err(std::io::ErrorKind::InvalidData.into()) };
        if let Some(n) = challenge {
            let pin = shared.lock().cfg.pin.clone();
            send_msg(&mut s, &Msg::Auth { mac: hmac_hex(&pin, &n) })?;
        }
        match read_msg(&mut r)? {
            Msg::Ok => {}
            _ => return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, t!("配對碼不符"))),
        }
        let token = match read_msg(&mut r)? { Msg::Session { token } => token, _ => 0 };
        s.set_read_timeout(None)?;
        Ok((s, r, name, os, w, h, token, mons))
    })();
    let (s, mut r, name2, os, w, h, token, mons) = match res {
        Ok(_) if !eng.lock().unwrap().enabled => { eng.lock().unwrap().connecting.remove(&name); return; }
        Ok(v) => v,
        Err(e) => {
            shared.log(t!("連線 {} ({}) 失敗：{}", name, ip, e));
            eng.lock().unwrap().connecting.remove(&name);
            return;
        }
    };
    let (tx, rx) = channel::<Msg>();
    {
        let mut e = eng.lock().unwrap();
        e.connecting.remove(&name);
        let layout = e.shared.lock().cfg.layout.clone();
        let _ = tx.send(Msg::Layout { layout });
        // 同名電腦重新連上（對方重開）：如果游標正在那台，先回本機，避免輸入被送到新連線
        if e.active.as_deref() == Some(name2.as_str()) { let (w, h) = e.size; e.go_local(w / 2, h / 2); e.shared.log(t!("{} 重新連線，游標先回本機", name2)); }
        let (dw, dh, ox, oy, rel) = desktop(w, h, &mons);
        if rel.len() > 1 { e.shared.log(t!("{} 有 {} 個螢幕，整個桌面 {}×{}：游標可以在它們之間移動", name2, rel.len(), dw, dh)); }
        e.clients.insert(name2.clone(), Client { tx, os: os.clone(), w: dw, h: dh, ox, oy, mons: rel, ip, token, stream: s.try_clone().unwrap(), last_pong: Instant::now() });
    }
    {
        let mut st = shared.lock();
        st.links.insert(name2.clone(), ip);
        let p = st.peers.entry(name2.clone()).or_default();
        p.connected = true;
        p.size = (w, h);
    }
    shared.log(t!("已連線 {}（{} {}×{}，{}{}）", name2, os, w, h, ip, if token != 0 { t!("，UDP 快速通道") } else { "" }));

    // 寫入執行緒（控制訊息走 TCP）
    let mut ws = s.try_clone().unwrap();
    spawn(move || loop {
        let m = match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => Msg::Ping,
            Err(_) => break,
        };
        if send_msg(&mut ws, &m).is_err() { break; }
    });
    // 讀取（剪貼簿回傳）
    loop {
        match read_msg(&mut r) {
            Ok(Msg::Clip { text }) => eng.lock().unwrap().route_clip(&name2, text),
            Ok(Msg::Layout { layout }) => {
                // 被控端改了佈局：套用並轉給其他被控端
                {
                    let mut st = shared.lock();
                    if st.cfg.layout != layout {
                        st.cfg.layout = layout;
                        st.layout_rev += 1;
                        save_config(&st.cfg);
                    }
                }
                broadcast_layout(Some(&name2));
                shared.repaint();
            }
            Ok(Msg::Cursor { x, y }) => {
                // 被控端本機滑鼠動了：同步主控記的位置，之後從那裡繼續移動
                let mut e = eng.lock().unwrap();
                if e.active.as_deref() == Some(name2.as_str()) {
                    if let Some(c) = e.clients.get(&name2) { let (ox, oy) = (c.ox, c.oy); e.vx = (x - ox) as f64; e.vy = (y - oy) as f64; }
                }
            }
            Ok(Msg::Screen { w, h, mons }) => {
                let mut e = eng.lock().unwrap();
                if let Some(c) = e.clients.get_mut(&name2) {
                    c.w = w; c.h = h; c.mons = mons;
                    e.shared.log(t!("{} 換了解析度：{}×{}，座標改用新的大小", name2, w, h));
                }
                e.vx = e.vx.min(w as f64 - 1.0).max(0.0);
                e.vy = e.vy.min(h as f64 - 1.0).max(0.0);
            }
            Ok(Msg::CursorHidden { hidden }) => {
                let mut e = eng.lock().unwrap();
                // 取得畫面中，或游標正在這台（從邊緣滑過去的）都算
                let here = e.viewing.as_deref() == Some(name2.as_str()) || e.active.as_deref() == Some(name2.as_str());
                if here && e.remote_hidden != hidden {
                    e.remote_hidden = hidden;
                    e.shared.log(if hidden { t!("{} 的游標被遊戲鎖住：改送相對移動", name2) } else { t!("{} 的游標恢復：改回絕對位置", name2) });
                    e.shared.repaint();
                }
            }
            Ok(Msg::ViewExit) => {
                let mut e = eng.lock().unwrap();
                if e.viewing.as_deref() == Some(name2.as_str()) { e.end_view(); }
            }
            Ok(Msg::GameMode { on }) => {
                let mut e = eng.lock().unwrap();
                if !on || e.active.as_deref() == Some(name2.as_str()) { e.set_game(on); }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = s.shutdown(std::net::Shutdown::Both);
    let mut e = eng.lock().unwrap();
    if e.clients.get(&name2).map_or(false, |c| c.token == token) { e.clients.remove(&name2); }
    if e.active.as_deref() == Some(name2.as_str()) {
        let (w, h) = e.size;
        e.go_local(w / 2, h / 2);
    }
    {
        let mut st = shared.lock();
        if st.links.get(&name2) == Some(&ip) { st.links.remove(&name2); }
        if let Some(p) = st.peers.get_mut(&name2) { p.connected = false; p.rtt_ms = None; }
    }
    shared.log(t!("{} 已中斷", name2));
}

impl Engine {
    /// 鍵鼠事件：有 UDP 通道就直接從呼叫端送出（不經過任何佇列），否則走 TCP
    fn fast(&mut self, name: &str, m: Msg) {
        let Some(c) = self.clients.get(name) else { return };
        if c.token == 0 { let _ = c.tx.send(m); return; }
        self.seq = self.seq.wrapping_add(1);
        if let Some(pkt) = fast::encode(&m, c.token, self.seq) {
            let to = SocketAddr::new(c.ip, CTRL_PORT);
            for _ in 0..fast::copies(&m) { let _ = self.udp.send_to(&pkt, to); }
        } else {
            let _ = c.tx.send(m);
        }
    }

    fn route_clip(&mut self, from: &str, text: String) {
        match self.active.clone() {
            None => files::set_text(&text),
            Some(a) if a != from => { if let Some(c) = self.clients.get(&a) { let _ = c.tx.send(Msg::Clip { text }); } }
            _ => {}
        }
    }

    fn size_of(&self, n: &str) -> Option<(i32, i32)> {
        // 本機用整個桌面外框（多螢幕），不是只有主螢幕
        if n == self.me { let (w, h, ..) = local_desk(); Some((w, h)) } else { self.clients.get(n).map(|c| (c.w, c.h)) }
    }

    fn neighbor(&self, from: &str, d: (i32, i32)) -> Option<String> {
        let st = self.shared.lock();
        let p = st.cfg.layout.get(from)?;
        let want = (p.0 + d.0, p.1 + d.1);
        st.cfg.layout.iter()
            .find(|(n, pos)| **pos == want && (**n == self.me || (self.clients.contains_key(*n) && !st.cfg.display_peers.contains(*n))))
            .map(|(n, _)| n.clone())
    }

    fn game(&self) -> bool { self.shared.lock().game }

    /// 延伸螢幕：是主控、對方已連線、設為延伸螢幕 → 串流；否則停止
    fn sync_streams(&mut self) {
        let (want, layout, cfg) = { let st = self.shared.lock(); (st.cfg.display_peers.clone(), st.cfg.layout.clone(), st.cfg.clone()) };
        // 畫質設定改了：重開串流
        let clients = &self.clients;
        self.streams.retain(|n, s| clients.get(n).map_or(false, |c| crate::display::stream_args(&cfg, c.w, c.h) == s.sig));
        let me = self.me.clone();
        self.streams.retain(|n, _| want.contains(n));
        if !self.enabled { self.streams.clear(); return; }
        self.streams.retain(|n, _| self.clients.contains_key(n));
        for n in want {
            if self.streams.contains_key(&n) { continue; }
            let Some(c) = self.clients.get(&n) else { continue };
            let side = match (layout.get(&me), layout.get(&n)) {
                (Some(a), Some(b)) if b.0 < a.0 => "left",
                (Some(a), Some(b)) if b.1 < a.1 && b.0 == a.0 => "top",
                (Some(a), Some(b)) if b.1 > a.1 && b.0 == a.0 => "bottom",
                _ => "right",
            };
            let extra = crate::display::stream_args(&cfg, c.w, c.h);
            if let Some(s) = crate::display::start_stream(&self.shared, &n, c.ip, c.w, c.h, side, &extra) {
                self.streams.insert(n, s);
            } else {
                // 啟動不了就不要每秒重試洗版
                self.shared.lock().cfg.display_peers.retain(|p| p != &n);
            }
        }
    }

    fn become_master(&mut self) {
        if self.enabled { return; }
        self.enabled = true;
        self.shared.lock().cfg.prefer_master = true;
        {
            let mut st = self.shared.lock();
            st.is_master = true;
            st.epoch = now_ms().max(st.max_epoch + 1);
            st.max_epoch = st.epoch;
            st.active = None;
        }
        ANNOUNCE_NOW.store(true, std::sync::atomic::Ordering::SeqCst);
        self.shared.log(t!("這台成為主控"));
    }

    fn demote(&mut self) {
        if !self.enabled { return; }
        if let Some(a) = self.active.clone() {
            if let Some(c) = self.clients.get(&a) { let _ = c.tx.send(Msg::Leave { to_ip: None }); }
            let (w, h) = self.size;
            self.go_local(w / 2, h / 2);
        }
        self.enabled = false;
        for (_, c) in self.clients.drain() { let _ = c.stream.shutdown(std::net::Shutdown::Both); }
        self.connecting.clear();
        {
            let mut st = self.shared.lock();
            st.is_master = false;
            st.game = false;
            st.active = None;
            st.links.clear();
            for p in st.peers.values_mut() { p.connected = false; p.rtt_ms = None; }
        }
        ANNOUNCE_NOW.store(true, std::sync::atomic::Ordering::SeqCst);
        self.shared.repaint();
    }

    fn start_view(&mut self, name: String) {
        if !self.enabled || !self.clients.contains_key(&name) || name == self.me { return; }
        if self.viewing.as_ref() == Some(&name) { return; }
        if self.viewing.is_some() { self.end_view(); }
        self.viewing = Some(name.clone());
        self.remote_hidden = false;
        // 先取出熱鍵名稱再記錄：同一行裡鎖兩次 shared 會卡死
        let home = self.shared.lock().cfg.hotkeys.home.label();
        self.shared.log(t!("取得畫面：{}（滑鼠鎖在它的畫面裡；按結束按鈕或 {} 回到本機）", name, home));
        // 從右邊進去、再把游標放到畫面正中央
        self.switch(name.clone(), (1, 0), 0.5);
        if let Some(c) = self.clients.get(&name) {
            let (w, h, ox, oy) = (c.w as f64, c.h as f64, c.ox, c.oy);
            let (x, y) = snap(&c.mons, w / 2.0, h / 2.0);
            self.vx = x; self.vy = y;
            self.fast(&name, Msg::Pos { x: x as i32 + ox, y: y as i32 + oy });
        }
    }

    fn end_view(&mut self) {
        let Some(n) = self.viewing.take() else { return };
        self.shared.log(t!("結束取得畫面：{}", n));
        #[cfg(target_os = "macos")]
        crate::macaudio::stop();
        if self.active.as_ref() == Some(&n) {
            if let Some(c) = self.clients.get(&n) { let _ = c.tx.send(Msg::Leave { to_ip: None }); }
            if self.game() { self.set_game(false); }
            let (w, h) = self.size;
            self.go_local(w / 2, h / 2);
        } else {
            self.cast_follow(Some(n), None);
        }
    }

    /// 取得畫面的串流：只有 viewing 那台、游標在它身上時才串流
    fn cast_follow(&mut self, old: Option<String>, new: Option<String>) {
        let args = {
            let st = self.shared.lock();
            // 解析度上限照本機螢幕的實際像素（Retina 是點的 2 倍）
            let k = crate::plat::screen_scale();
            let mut a = crate::display::stream_args(&st.cfg, (self.size.0 as f64 * k) as i32, (self.size.1 as f64 * k) as i32);
            // 送的張數不要超過本機螢幕的更新率：多送的畫不出來，只會在排隊時被蓋掉、讓畫面忽快忽慢
            let hz = crate::plat::refresh_hz();
            if hz > 0 { if let Some(i) = a.iter().position(|v| v == "--fps") { if let Some(f) = a.get(i + 1).and_then(|v| v.parse::<u32>().ok()) { a[i + 1] = f.min(hz).to_string(); } } }
            a
        };
        // 告訴對方本機螢幕大小，讓它切成一樣的比例（全螢幕不留黑邊）
        let mut args = args;
        // 串流畫面在瀏海那條黑帶下面：比例要扣掉黑帶
        let notch_h = crate::plat::notch().0 as i32;
        args.extend(["--fit".into(), self.size.0.to_string(), (self.size.1 - notch_h).to_string(), "--nocursor".into()]);
        if old.is_some() && self.casting == old {
            crate::display::HOLD.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(c) = old.as_ref().and_then(|o| self.clients.get(o)) { let _ = c.tx.send(Msg::CastStop); }
            self.casting = None;
            self.remote_hidden = false;
            self.shared.repaint();
        }
        if let Some(n) = new.filter(|n| self.viewing.as_ref() == Some(n)) {
            crate::display::HOLD.store(false, std::sync::atomic::Ordering::SeqCst);
            if let Some(c) = self.clients.get(&n) { let _ = c.tx.send(Msg::CastStart { args }); }
            self.casting = Some(n);
            self.shared.repaint();
        }
    }

    fn set_menu(&mut self, open: bool) {
        use std::sync::atomic::Ordering::SeqCst;
        if crate::display::MENU.load(SeqCst) == open { return; }
        // 只有游標在別台時才需要暫停；在本機時選單本來就點得到
        if open && self.active.is_none() { return; }
        crate::display::MENU.store(open, SeqCst);
        *crate::display::MENU_AT.lock().unwrap() = if open { Some(Instant::now()) } else { None };
        self.shared.log(format!("串流選單：{}（vx={:.0} vy={:.0} pill={:?} view={:?}）", if open { "交回本機游標" } else { "回到遠端" }, self.vx, self.vy, *crate::display::PILL_RECT.lock().unwrap(), *crate::display::VIEW_RECT.lock().unwrap()));
        if !open { crate::display::PANEL.store(false, SeqCst); }
        if self.active.is_some() {
            if open {
                // 放開對方那邊按著的修飾鍵（叫出選單的 Ctrl+Alt）
                self.release_remote_mods();
            }
            plat::set_remote(!open);
        }
        self.shared.repaint();
    }

    /// 快捷鍵按下時，組合裡的修飾鍵已經先送到對方（Mac 的 Option 對到 Windows 的 Win 鍵）。
    /// 快捷鍵被本機吃掉後要把對方的修飾鍵全部放開，不然對方會以為 Win、Ctrl 一直按著
    fn release_remote_mods(&self) {
        if let Some(c) = self.active.as_ref().and_then(|a| self.clients.get(a)) {
            for vk in [0xA0u16, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x10, 0x11, 0x12, 0x5B, 0x5C] { let _ = c.tx.send(Msg::Key { vk, down: false }); }
        }
    }

    fn go_local(&mut self, x: i32, y: i32) {
        crate::display::MENU.store(false, std::sync::atomic::Ordering::SeqCst);
        // 選單展開狀態也要清掉：不然下次取得畫面時靈動島還是展開的、游標又被鎖住，點不到也收不回
        crate::display::PANEL.store(false, std::sync::atomic::Ordering::SeqCst);
        crate::display::AWAY.store(false, std::sync::atomic::Ordering::SeqCst);
        self.remote_hidden = false;
        let old = self.active.take();
        let c = self.casting.clone();
        self.cast_follow(c, None);
        let _ = old;
        // 回到本機＝這次取得畫面結束
        if self.viewing.take().is_some() { self.shared.log(t!("結束取得畫面")); }
        self.active = None;
        plat::set_game_accel(false);
        plat::set_remote(false);
        plat::warp(x, y);
        self.shared.lock().active = None;
        self.shared.repaint();
    }

    /// 從目前畫面往 d 方向離開，frac 為沿邊的相對位置
    fn switch(&mut self, to: String, d: (i32, i32), frac: f64) {
        // 換到另一台：游標有沒有被遊戲藏起來要由那台重新回報
        self.remote_hidden = false;
        let Some((w, h)) = self.size_of(&to) else { return };
        let (x, y) = match d {
            (1, _) => (1.0, frac * h as f64),
            (-1, _) => ((w - 2) as f64, frac * h as f64),
            (_, 1) => (frac * w as f64, 1.0),
            _ => (frac * w as f64, (h - 2) as f64),
        };
        let to_ip = self.clients.get(&to).map(|c| c.ip);
        if to != self.me { let old = self.casting.clone(); self.cast_follow(old, Some(to.clone())); }
        self.shared.log(t!("切換 {} → {}：進入點 ({}, {})，對方螢幕 {}×{}",
            self.active.clone().unwrap_or_else(|| self.me.clone()), to, format!("{x:.0}"), format!("{y:.0}"), w, h));
        // 離開舊畫面：帶走剪貼簿與檔案
        match self.active.clone() {
            Some(old) => {
                if let Some(c) = self.clients.get(&old) {
                    let _ = c.tx.send(Msg::Leave { to_ip: to_ip.map(|i| i.to_string()) });
                }
            }
            None => {
                plat::set_remote(true);
                if let Some(ip) = to_ip {
                    // 不可在 Hook 回呼裡做慢動作，丟到背景執行緒
                    let tx = self.clients[&to].tx.clone();
                    let sh = self.shared.clone();
                    let dragging = plat::left_button_down();
                    spawn(move || {
                        if dragging {
                            // 先讀出拖曳中的檔案再取消本機拖曳
                            std::thread::sleep(Duration::from_millis(30));
                        }
                        if let Some(t) = files::take_text_if_changed(&sh) { let _ = tx.send(Msg::Clip { text: t }); }
                        files::on_leave_with(sh, ip, dragging);
                    });
                }
            }
        }
        self.last_switch = Instant::now();
        if to == self.me {
            // 回到本機：進入點是外框座標，放進最近的螢幕，再加回外框左上角的桌面座標
            let (_, _, ox, oy, rel) = local_desk();
            let (x, y) = snap(&rel, x, y);
            self.go_local(x as i32 + ox, y as i32 + oy);
        } else {
            self.active = Some(to.clone());
            // 外框角落可能沒有螢幕：放進最近的螢幕
            let (x, y, ox, oy) = { let c = &self.clients[&to]; let (x, y) = snap(&c.mons, x, y); (x, y, c.ox, c.oy) };
            self.vx = x;
            self.vy = y;
            let _ = self.clients[&to].tx.send(Msg::Enter);
            self.fast(&to, Msg::Pos { x: x as i32 + ox, y: y as i32 + oy });
            // 遊戲電腦只在「取得畫面」時自動鎖定：滑鼠不小心碰到螢幕邊緣滑過去時不鎖，
            // 不然游標會被困在另一台，本機什麼都點不到
            let auto_game = self.shared.lock().cfg.game_peers.contains(&to) && self.viewing.as_ref() == Some(&to);
            self.shared.lock().active = Some(to.clone());
            if auto_game {
                self.set_game(true);
                { let k = self.shared.lock().cfg.hotkeys.game.label(); self.shared.log(t!("進入遊戲電腦 {}：已自動鎖定，按 {} 解鎖", to, k)); }
            }
            self.shared.repaint();
        }
    }

    fn set_game(&mut self, on: bool) {
        self.shared.lock().game = on;
        // 全速網路（設定裡打開時）：遊戲模式開著就暫停 AirDrop 掃描
        if self.shared.lock().cfg.game_fullnet || !on {
            let sh = self.shared.clone();
            plat::net_boost(on, move |m| sh.log(m));
        }
        // 通知遊戲電腦顯示/關閉效能浮層
        if let Some(c) = self.active.as_ref().and_then(|a| self.clients.get(a)) { let _ = c.tx.send(Msg::GameMode { on }); }
        if !on { for c in self.clients.values() { let _ = c.tx.send(Msg::GameMode { on: false }); } }
        plat::set_game_accel(on && self.active.is_some());
        self.shared.log(if on { t!("遊戲模式：開（鎖定目前畫面、送原始相對移動）") } else { t!("遊戲模式：關") });
    }

    fn on_event(&mut self, ev: Ev) -> bool {
        // 除錯：KVMESH_DEBUG=1 時記錄前幾個事件與之後每 300 個
        if std::env::var_os("KVMESH_DEBUG").is_some() {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n < 5 || n % 300 == 0 {
                self.shared.log(format!("除錯 事件#{n} {ev:?} enabled={} active={:?} size={:?}", self.enabled, self.active, self.size));
            }
        }
        if let Ev::Key { vk, down } = ev {
            if down { self.held.insert(vk); } else { self.held.remove(&vk); }
            let h = |k: &[u16]| k.iter().any(|v| self.held.contains(v));
            let (ctrl, alt, shift, meta) = (h(&[0xA2, 0xA3, 0x11]), h(&[0xA4, 0xA5, 0x12]), h(&[0xA0, 0xA1, 0x10]), h(&[0x5B, 0x5C]));
            let is_mod = matches!(vk, 0xA0..=0xA5 | 0x10..=0x12 | 0x5B | 0x5C | 0x14);
            // 介面要求錄製快捷鍵：攔下下一個非修飾鍵
            let (rec, hk) = { let st = self.shared.lock(); (st.recording, st.cfg.hotkeys) };
            if let Some(i) = rec {
                if down && !is_mod {
                    let none = !ctrl && !alt && !shift && !meta;
                    let res = if vk == 0x1B && none { None }                       // Esc：取消
                        else if (vk == 0x08 || vk == 0x2E) && none { Some(Hotkey::default()) } // Backspace／Delete：停用
                        else { Some(Hotkey { ctrl, alt, shift, meta, vk }) };
                    let mut st = self.shared.lock();
                    st.recording = None;
                    st.recorded = Some((i, res));
                    drop(st);
                    self.shared.repaint();
                }
                return !is_mod;
            }
            // 緊急回到本機
            if down && hk.home.hit(vk, ctrl, alt, shift, meta) && self.active.is_some() {
                if let Some(c) = self.active.as_ref().and_then(|a| self.clients.get(a)) {
                    let _ = c.tx.send(Msg::Leave { to_ip: None });
                }
                if self.game() { self.set_game(false); }
                let (w, h) = self.size;
                self.go_local(w / 2, h / 2);
                return true;
            }
            // 串流選單：Ctrl+Alt+S（M 已經是搶主控）（游標在取得畫面的電腦上時）
            if down && vk == 0x53 && ctrl && alt && !shift && !meta {
                self.release_remote_mods();
                let viewing = self.active.is_some() && self.active == self.viewing;
                if viewing || crate::display::MENU.load(std::sync::atomic::Ordering::SeqCst) {
                    let open = !crate::display::PANEL.load(std::sync::atomic::Ordering::SeqCst);
                    if open {
                        self.set_menu(true);
                        crate::display::PANEL.store(true, std::sync::atomic::Ordering::SeqCst);
                        // 游標放在面板上方的浮動列，馬上就能點
                        let p = *crate::display::PILL_RECT.lock().unwrap();
                        plat::warp((p[0] + p[2] / 2.0) as i32, (p[1] + p[3] / 2.0) as i32);
                    } else {
                        // 收合：選單狀態不一致（例如重新連線後）時也一定收得回去
                        crate::display::PANEL.store(false, std::sync::atomic::Ordering::SeqCst);
                        if crate::display::MENU.load(std::sync::atomic::Ordering::SeqCst) { self.set_menu(false); }
                    }
                    return true;
                }
            }
            // 選單開著：Esc 關掉，其他按鍵給本機（選單）用
            if crate::display::MENU.load(std::sync::atomic::Ordering::SeqCst) {
                if down && vk == 0x1B { self.set_menu(false); return true; }
                return false;
            }
            // 搶主控
            if down && hk.master.hit(vk, ctrl, alt, shift, meta) {
                self.release_remote_mods();
                if !self.enabled { self.become_master(); }
                return true;
            }
            if !self.enabled { return false; }
            // 切換遊戲模式
            if down && hk.game.hit(vk, ctrl, alt, shift, meta) {
                self.release_remote_mods();
                let g = !self.game();
                self.set_game(g);
                return true;
            }
        }
        if !self.enabled { return false; }
        // 選單開著：滑鼠留在本機操作選單
        if crate::display::MENU.load(std::sync::atomic::Ordering::SeqCst) { return false; }
        let game = self.game();
        let Some(cur) = self.active.clone() else {
            // 本機模式：偵測碰到螢幕邊緣（遊戲模式時鎖定不切換）
            if let Ev::Move { x, y, dx, dy } = ev {
                if game || self.last_switch.elapsed() < Duration::from_millis(250) { return false; }
                // 邊界用「所有螢幕合起來的桌面外框」，螢幕之間的交界不算邊緣
                let (w, h, ox, oy, _) = local_desk();
                let (x, y) = (x - ox, y - oy);
                let d = if x <= 0 && dx <= 0 { (-1, 0) } else if x >= w - 1 && dx >= 0 { (1, 0) }
                    else if y <= 0 && dy <= 0 { (0, -1) } else if y >= h - 1 && dy >= 0 { (0, 1) } else { return false };
                if let Some(n) = self.neighbor(&self.me.clone(), d) {
                    if n != self.me {
                        let frac = if d.0 != 0 { y as f64 / h as f64 } else { x as f64 / w as f64 };
                        self.switch(n, d, frac.clamp(0.0, 1.0));
                        // 觸發切換的這個事件也要攔下，否則系統會把游標推回邊緣
                        return true;
                    }
                }
            }
            return false;
        };
        let Some(c) = self.clients.get(&cur) else {
            // 控制中的那台已經不在了：立刻回到本機，不要吞掉輸入
            let (w, h) = self.size;
            self.go_local(w / 2, h / 2);
            return false;
        };
        let (cw, ch, cos, ox, oy, mons) = (c.w as f64, c.h as f64, c.os.clone(), c.ox, c.oy, c.mons.clone());
        match ev {
            Ev::Move { dx, dy, .. } => {
                if dx == 0 && dy == 0 { return true; }
                // 本機事件攔截收到移動的節奏：跟對方「滑鼠收到」比對，看間隔是本機來的還是網路造成的
                if let Some(r) = self.move_stat.hit(0.0) { self.shared.log(format!("滑鼠送出：{r}")); }
                let locked = self.viewing.as_ref() == Some(&cur);
                // 遊戲模式：滑鼠鎖在這台。按住穿越鍵、把滑鼠往某一邊推一段距離，才換到那一邊相鄰的電腦
                // （推的這段不送給遊戲，視角不會亂轉）。取得畫面中不穿越（用靈動島或快捷鍵回本機）
                if game && !locked {
                    let cm = self.shared.lock().cfg.cross_mod;
                    let keys: &[u16] = match cm { 1 => &[0xA4, 0xA5, 0x12], 2 => &[0xA2, 0xA3, 0x11], 3 => &[0xA0, 0xA1, 0x10], _ => &[0x5B, 0x5C] };
                    if keys.iter().any(|k| self.held.contains(k)) {
                        self.push.0 += dx as f64;
                        self.push.1 += dy as f64;
                        const FAR: f64 = 300.0;
                        let d = if self.push.0 <= -FAR { Some((-1, 0)) } else if self.push.0 >= FAR { Some((1, 0)) }
                            else if self.push.1 <= -FAR { Some((0, -1)) } else if self.push.1 >= FAR { Some((0, 1)) } else { None };
                        if let Some(d) = d {
                            self.push = (0.0, 0.0);
                            if let Some(n) = self.neighbor(&cur, d) {
                                self.set_game(false);
                                self.release_remote_mods();
                                self.switch(n, d, 0.5);
                            }
                        }
                        return true;
                    }
                    self.push = (0.0, 0.0);
                }
                // 遊戲模式，或對方的游標被遊戲藏起來（FPS）：送原始相對移動
                if game || self.remote_hidden {
                    plat::set_game_accel(true);
                    self.fast(&cur, Msg::Rel { dx, dy });
                    return true;
                }
                plat::set_game_accel(false);
                let (px, py) = (self.vx, self.vy);
                self.vx += dx as f64;
                self.vy += dy as f64;
                let d = if self.vx < 0.0 { Some((-1, 0)) } else if self.vx >= cw { Some((1, 0)) }
                    else if self.vy < 0.0 { Some((0, -1)) } else if self.vy >= ch { Some((0, 1)) } else { None };
                if let Some(d) = d {
                    // 取得畫面中：滑鼠鎖在這台的畫面裡，碰到邊緣不切到別台
                    if let Some(n) = self.neighbor(&cur, d).filter(|_| !locked) {
                        let frac = if d.0 != 0 { self.vy / ch } else { self.vx / cw };
                        self.switch(n, d, frac.clamp(0.0, 1.0));
                        return true;
                    }
                    self.vx = self.vx.clamp(0.0, cw - 1.0);
                    self.vy = self.vy.clamp(0.0, ch - 1.0);
                }
                // 在外框裡但不在任何螢幕上（螢幕大小不同、上下錯開的空隙）：
                // 只沿著還在螢幕上的那個方向移動，像 Windows 本身一樣被邊擋住
                if !inside(&mons, self.vx, self.vy) {
                    if inside(&mons, self.vx, py) { self.vy = py; }
                    else if inside(&mons, px, self.vy) { self.vx = px; }
                    else { let (sx, sy) = snap(&mons, self.vx, self.vy); self.vx = sx; self.vy = sy; }
                }
                let (x, y) = (self.vx as i32 + ox, self.vy as i32 + oy);
                self.fast(&cur, Msg::Pos { x, y });
                // 取得畫面中，游標碰到上緣的浮動列：交回本機游標，讓浮動列可以直接點（像 Parsec）
                if locked {
                    let (lx, ly) = crate::display::to_local(self.vx, self.vy, cw, ch);
                    if crate::display::on_pill(lx, ly) {
                        self.set_menu(true);
                        plat::warp(lx as i32, ly as i32);
                    }
                }
            }
            Ev::Btn { b, down } => self.fast(&cur, Msg::Btn { b, down }),
            Ev::Wheel { dx, dy } => self.fast(&cur, Msg::Wheel { dx, dy }),
            Ev::Key { vk, down } => {
                // 遊戲模式：穿越鍵只給 KVMesh 用，不送到遊戲（不然按著它會在遊戲裡變成蹲下之類的動作）
                if game && self.viewing.as_ref() != Some(&cur) {
                    let cm = self.shared.lock().cfg.cross_mod;
                    let keys: &[u16] = match cm { 1 => &[0xA4, 0xA5, 0x12], 2 => &[0xA2, 0xA3, 0x11], 3 => &[0xA0, 0xA1, 0x10], _ => &[0x5B, 0x5C] };
                    if keys.contains(&vk) { return true; }
                }
                let vk = {
                    let st = self.shared.lock();
                    match (this_os(), cos.as_str()) {
                        ("mac", "win") => st.cfg.mac_to_win.apply(vk),
                        ("win", "mac") => st.cfg.win_to_mac.apply(vk),
                        _ => vk,
                    }
                };
                self.fast(&cur, Msg::Key { vk, down });
            }
        }
        true
    }
}
