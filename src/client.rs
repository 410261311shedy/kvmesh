// 被控端：接受主控端連線，注入鍵鼠
use crate::core::*;
use crate::fast;
use crate::files;
use crate::plat;
use std::io::BufReader;
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static GEN: AtomicU64 = AtomicU64::new(0);
/// 目前有效的 UDP token 與主控端 IP
static SESSION: Mutex<Option<(u64, IpAddr)>> = Mutex::new(None);
/// 送訊息給目前的主控（佈局、遊戲模式）
static MASTER: Mutex<Option<TcpStream>> = Mutex::new(None);

pub fn send_to_master(m: &Msg) -> bool {
    let mut g = MASTER.lock().unwrap();
    match g.as_mut() { Some(s) => send_msg(s, m).is_ok(), None => false }
}

type Inj = Arc<Mutex<plat::Injector>>;

pub fn start(shared: Shared) -> Result<(), String> {
    let l = TcpListener::bind(("0.0.0.0", CTRL_PORT)).map_err(|e| t!("控制埠 {} 綁定失敗：{}", CTRL_PORT, e))?;
    let u = UdpSocket::bind(("0.0.0.0", CTRL_PORT)).map_err(|e| t!("UDP {} 綁定失敗：{}", CTRL_PORT, e))?;
    crate::plat::no_inherit(&l); crate::plat::no_inherit(&u);
    let inj: Inj = Arc::new(Mutex::new(plat::Injector::new()));

    // UDP 快速通道：最高優先執行緒，收到就注入
    let inj2 = inj.clone();
    let sh_perf = shared.clone();
    spawn(move || {
        plat::boost_thread();
        let mut buf = [0u8; 64];
        let mut dedup = fast::Dedup::new();
        let (mut win, mut cnt, mut last_seq, mut lost, mut last_t, mut gap) = (std::time::Instant::now(), 0u32, 0u32, 0u32, std::time::Instant::now(), 0f32);
        loop {
            let Ok((n, from)) = u.recv_from(&mut buf) else { continue };
            let Some((token, seq, m)) = fast::decode(&buf[..n]) else { continue };
            let ok = matches!(*SESSION.lock().unwrap(), Some((t, ip)) if t == token && ip == from.ip());
            if !ok { continue; }
            if fast::copies(&m) > 1 && dedup.seen(seq) { continue; }
            if let Some(r) = MOVE_REPORT.lock().unwrap().take() { sh_perf.log(format!("滑鼠收到：{r}")); }
            // 效能統計：每秒更新一次
            let now = std::time::Instant::now();
            if !matches!(m, Msg::UPing { .. }) {
                cnt += 1;
                if last_seq != 0 && seq > last_seq + 1 && seq - last_seq < 1000 { lost += seq - last_seq - 1; }
                if seq > last_seq { last_seq = seq; }
                gap = gap.max(now.duration_since(last_t).as_secs_f32() * 1000.0);
                last_t = now;
            }
            if now.duration_since(win).as_millis() >= 1000 {
                let mut st = sh_perf.lock();
                st.perf.pps = cnt;
                st.perf.loss = if cnt + lost > 0 { lost as f32 * 100.0 / (cnt + lost) as f32 } else { 0.0 };
                st.perf.gap_ms = if cnt > 1 { gap } else { 0.0 };
                drop(st);
                sh_perf.repaint();
                win = now; cnt = 0; lost = 0; gap = 0.0;
            }
            if let Msg::UPing { ts: t } = m {
                if let Some(p) = fast::encode(&Msg::UPong { ts: t }, token, seq) { let _ = u.send_to(&p, from); }
                continue;
            }
            if let Msg::Btn { b, down } = m { sh_perf.log(format!("DBG udp btn {b} {down}")); }
            apply(&mut inj2.lock().unwrap(), m);
        }
    });

    let sh = shared.clone();
    spawn(move || {
        for s in l.incoming().flatten() {
            let sh = sh.clone();
            let inj = inj.clone();
            spawn(move || {
                let ip = s.peer_addr().map(|a| a.ip()).unwrap_or(IpAddr::from([0, 0, 0, 0]));
                if let Err(e) = handle(&sh, s, &inj, ip) { sh.log(t!("主控端 {} 連線結束：{}", ip, e)); }
                {
                    let mut st = sh.lock();
                    if st.links.get("主控") == Some(&ip) { st.links.remove("主控"); }
                    let ips = ip.to_string();
                    for p in st.peers.values_mut() { if p.ip == ips || p.role == "server" { p.connected = false; } }
                }
                sh.repaint();
                if let Ok(mut i) = inj.lock() { i.release_all(); }
                #[cfg(windows)]
                { *CAST.lock().unwrap() = None; crate::overlay_win::hide(); } // 主控斷線：停止串流
            });
        }
    });
    Ok(())
}

/// 取得畫面：送給主控的串流（斷線或 CastStop 時清掉）
#[cfg(windows)]
static CAST: Mutex<Option<crate::winsend::Sender>> = Mutex::new(None);

/// 最後一次由主控送來的游標位置：本機游標離它太遠，代表本機滑鼠動過
pub static BTN_N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static LAST_INJ: Mutex<(i32, i32)> = Mutex::new((i32::MIN, i32::MIN));

static MOVES: Mutex<fast::MoveStat> = Mutex::new(fast::MoveStat::new());
/// 收到的滑鼠移動統計要寫進紀錄（apply 拿不到 shared）
pub static MOVE_REPORT: Mutex<Option<String>> = Mutex::new(None);

fn apply(i: &mut plat::Injector, m: Msg) {
    let is_move = matches!(m, Msg::Pos { .. } | Msg::Rel { .. });
    let t = std::time::Instant::now();
    match m {
        Msg::Pos { x, y } => { *LAST_INJ.lock().unwrap() = (x, y); i.mouse_to(x, y) }
        Msg::Rel { dx, dy } => i.mouse_rel(dx, dy),
        Msg::Btn { b, down } => { eprintln!("DBG btn {b} {down}"); BTN_N.fetch_add(1, Ordering::Relaxed); i.button(b, down) }
        Msg::Wheel { dx, dy } => i.wheel(dx, dy),
        Msg::Key { vk, down } => i.key(vk, down),
        _ => {}
    }
    if is_move {
        if let Some(r) = MOVES.lock().unwrap().hit(t.elapsed().as_secs_f64() * 1000.0) { *MOVE_REPORT.lock().unwrap() = Some(r); }
    }
}

fn handle(shared: &Shared, mut s: TcpStream, inj: &Inj, ip: IpAddr) -> std::io::Result<()> {
    let my_gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    s.set_nodelay(true)?;
    let mut r = BufReader::new(s.try_clone()?);
    let trusted = is_trusted(shared, ip);
    let challenge = if trusted { None } else { Some(nonce()) };
    let (w, h) = plat::screen_size();
    let name = shared.lock().cfg.name.clone();
    send_msg(&mut s, &Msg::Hello { name, os: this_os().into(), w, h, challenge: challenge.clone(), mons: plat::monitors() })?;
    if let Some(n) = challenge {
        let pin = shared.lock().cfg.pin.clone();
        match read_msg(&mut r)? {
            Msg::Auth { mac } if mac == hmac_hex(&pin, &n) => {}
            _ => {
                let _ = send_msg(&mut s, &Msg::Deny);
                shared.log(t!("拒絕 {}：配對碼不符", ip));
                return Ok(());
            }
        }
    }
    send_msg(&mut s, &Msg::Ok)?;
    let token = u64::from_str_radix(&nonce()[..16], 16).unwrap_or(1) | 1;
    *SESSION.lock().unwrap() = Some((token, ip));
    {
        let mut st = shared.lock();
        st.links.retain(|_, v| *v != ip);
        st.links.insert("主控".into(), ip);
        // 主控可能用 Tailscale IP 連進來、卻用區網 IP 廣播，所以用角色判斷
        let ips = ip.to_string();
        for p in st.peers.values_mut() { p.connected = p.ip == ips || p.role == "server"; }
    }
    send_msg(&mut s, &Msg::Session { token })?;
    shared.log(t!("主控端已連入：{}{}", ip, if trusted { t!("（Tailscale／信任）") } else { t!("（已驗證配對碼）") }));
    *MASTER.lock().unwrap() = s.try_clone().ok();
    let wr = Arc::new(Mutex::new(s));
    // 被控中本機滑鼠也能用：本機游標跟主控送來的位置不同時，回報給主控同步
    #[cfg(windows)]
    {
        let (wr, sh) = (wr.clone(), shared.clone());
        std::thread::spawn(move || {
            let mut sent = (i32::MIN, i32::MIN);
            let mut prev = plat::cursor();
            let mut since: Option<std::time::Instant> = None;
            let mut hid = false;
            while GEN.load(Ordering::SeqCst) == my_gen {
                std::thread::sleep(std::time::Duration::from_millis(30));
                let c = plat::cursor();
                let moved = c != prev;
                prev = c;
                if sh.lock().active.as_deref() != Some("本機") { sent = (i32::MIN, i32::MIN); since = None; hid = false; continue; }
                // 遊戲把游標藏起來（FPS）：請主控改送相對移動。遊戲會一直把游標拉回中央，
                // 這時不能回報游標位置，否則主控會改送絕對位置，FPS 遊戲不吃絕對位置，視角就不動
                let h = crate::overlay_win::cursor_hidden();
                if h != hid {
                    hid = h;
                    if send_msg(&mut wr.lock().unwrap(), &Msg::CursorHidden { hidden: h }).is_err() { break; }
                    if !h { let _ = send_msg(&mut wr.lock().unwrap(), &Msg::Cursor { x: c.0, y: c.1 }); }
                }
                if hid { continue; }
                // 剛被切進來的半秒內不回報：游標還停在舊位置，回報會把主控拉回去
                let t = *since.get_or_insert_with(std::time::Instant::now);
                if t.elapsed() < std::time::Duration::from_millis(500) { continue; }
                let inj = *LAST_INJ.lock().unwrap();
                let far = (c.0 - inj.0).abs() > 2 || (c.1 - inj.1).abs() > 2;
                // 只有本機游標真的在動、而且不是主控送來的位置，才算本機滑鼠
                if moved && far && c != sent {
                    if send_msg(&mut wr.lock().unwrap(), &Msg::Cursor { x: c.0, y: c.1 }).is_err() { break; }
                    sent = c;
                    *LAST_INJ.lock().unwrap() = c;
                }
            }
        });
    }
    loop {
        let m = read_msg(&mut r)?;
        if GEN.load(Ordering::SeqCst) != my_gen { return Ok(()); } // 被新連線取代
        let mut i = inj.lock().unwrap();
        match m {
            Msg::Clip { text } => files::set_text(&text),
            Msg::GameMode { on } => { shared.lock().game = on; shared.repaint(); }
            // 主控要取得這台的畫面：串流給主控（目前只有 Windows 能送）
            Msg::CastStart { args } => {
                #[cfg(windows)]
                {
                    let mut c = CAST.lock().unwrap();
                    if c.is_none() { *c = crate::winsend::start(shared, "主控", ip, &args); }
                    drop(c);
                    // 浮動結束按鈕：點了就請主控結束取得畫面
                    let w2 = wr.clone();
                    crate::overlay_win::show(Box::new(move || { let _ = send_msg(&mut w2.lock().unwrap(), &Msg::ViewExit); }));
                    // 回報游標有沒有被遊戲藏起來（變了才送）
                    let (w3, g) = (wr.clone(), my_gen);
                    std::thread::spawn(move || {
                        let mut last = None;
                        let mut size = plat::screen_size();
                        let mut tick = 0u32;
                        while GEN.load(Ordering::SeqCst) == g && CAST.lock().unwrap().is_some() {
                            let h = crate::overlay_win::cursor_hidden();
                            if last != Some(h) {
                                if send_msg(&mut w3.lock().unwrap(), &Msg::CursorHidden { hidden: h }).is_err() { break; }
                                // 游標重新出現：遊戲期間主控送的是相對移動，它記的位置已經不準，告訴它實際位置
                                if !h { let c = plat::cursor(); let _ = send_msg(&mut w3.lock().unwrap(), &Msg::Cursor { x: c.0, y: c.1 }); }
                                last = Some(h);
                            }
                            // 每半秒看螢幕大小有沒有變
                            tick += 1;
                            if tick % 10 == 0 {
                                let now = plat::screen_size();
                                if now != size {
                                    size = now;
                                    if send_msg(&mut w3.lock().unwrap(), &Msg::Screen { w: now.0, h: now.1, mons: plat::monitors() }).is_err() { break; }
                                }
                            }
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                    });
                }
                #[cfg(not(windows))]
                { let _ = args; shared.log(t!("這台還不能送出畫面（取得畫面目前只支援 Windows）")); }
            }
            Msg::CastStop => {
                #[cfg(windows)]
                { *CAST.lock().unwrap() = None; crate::overlay_win::hide(); }
            }
            Msg::Stats { rtt } => { shared.lock().perf.rtt = rtt; }
            Msg::Layout { layout } => {
                let mut st = shared.lock();
                if st.cfg.layout != layout {
                    st.cfg.layout = layout;
                    st.layout_rev += 1;
                    save_config(&st.cfg);
                }
            }
            Msg::Enter => { plat::ensure_cursor_visible(); shared.lock().active = Some("本機".into()); shared.repaint(); }
            Msg::Leave { to_ip } => {
                i.release_all();
                shared.lock().active = None;
                shared.repaint();
                if let Some(t) = files::take_text_if_changed(shared) {
                    let _ = send_msg(&mut wr.lock().unwrap(), &Msg::Clip { text: t });
                }
                let target = to_ip.and_then(|t| t.parse().ok()).unwrap_or(ip);
                files::on_leave(shared.clone(), target);
            }
            other => { if let Msg::Btn { b, down } = other { shared.log(format!("DBG tcp btn {b} {down}")); } apply(&mut i, other) }
        }
    }
}
