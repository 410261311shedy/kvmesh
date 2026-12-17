// 主控端：擷取本機鍵鼠，依佈局在螢幕邊緣切換到其他電腦
use crate::core::*;
use crate::files;
use crate::plat::{self, Ev};
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Client { tx: Sender<Msg>, os: String, w: i32, h: i32, ip: IpAddr }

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
    last_switch: Instant,
}

type E = Arc<Mutex<Engine>>;

pub fn start(shared: Shared) -> Result<(), String> {
    let me = shared.lock().cfg.name.clone();
    let eng: E = Arc::new(Mutex::new(Engine {
        shared: shared.clone(), me, size: plat::screen_size(), clients: HashMap::new(), connecting: HashSet::new(),
        active: None, vx: 0.0, vy: 0.0, held: HashSet::new(), last_switch: Instant::now(),
    }));
    let e2 = eng.clone();
    plat::start_capture(Box::new(move |ev| e2.lock().map(|mut e| e.on_event(ev)).unwrap_or(false)))?;

    let e3 = eng.clone();
    start_discovery(shared.clone(), Arc::new(move |name, role, ip| {
        if role != "client" { return; }
        let mut e = e3.lock().unwrap();
        if e.clients.contains_key(&name) || !e.connecting.insert(name.clone()) { return; }
        drop(e);
        let e4 = e3.clone();
        spawn(move || connect(e4, name, ip));
    }));
    Ok(())
}

fn connect(eng: E, name: String, ip: IpAddr) {
    let shared = eng.lock().unwrap().shared.clone();
    let res = (|| -> std::io::Result<(TcpStream, BufReader<TcpStream>, String, String, i32, i32)> {
        let mut s = TcpStream::connect_timeout(&SocketAddr::new(ip, CTRL_PORT), Duration::from_secs(3))?;
        s.set_nodelay(true)?;
        let mut r = BufReader::new(s.try_clone()?);
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let Msg::Hello { name, os, w, h, challenge } = read_msg(&mut r)? else { return Err(std::io::ErrorKind::InvalidData.into()) };
        if let Some(n) = challenge {
            let pin = shared.lock().cfg.pin.clone();
            send_msg(&mut s, &Msg::Auth { mac: hmac_hex(&pin, &n) })?;
        }
        match read_msg(&mut r)? {
            Msg::Ok => {}
            _ => return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "配對碼不符")),
        }
        s.set_read_timeout(None)?;
        Ok((s, r, name, os, w, h))
    })();
    let (s, mut r, name2, os, w, h) = match res {
        Ok(v) => v,
        Err(e) => {
            shared.log(format!("連線 {name} ({ip}) 失敗：{e}"));
            eng.lock().unwrap().connecting.remove(&name);
            return;
        }
    };
    let (tx, rx) = channel::<Msg>();
    {
        let mut e = eng.lock().unwrap();
        e.connecting.remove(&name);
        e.clients.insert(name2.clone(), Client { tx, os: os.clone(), w, h, ip });
    }
    {
        let mut st = shared.lock();
        let p = st.peers.entry(name2.clone()).or_default();
        p.connected = true;
        p.size = (w, h);
    }
    shared.log(format!("已連線 {name2}（{os} {w}×{h}，{ip}）"));

    // 寫入執行緒
    let sh = shared.clone();
    let n2 = name2.clone();
    let mut ws = s.try_clone().unwrap();
    spawn(move || loop {
        let m = match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => Msg::Ping,
            Err(_) => break,
        };
        if send_msg(&mut ws, &m).is_err() { break; }
        let _ = &sh;
        let _ = &n2;
    });
    // 讀取（剪貼簿回傳）
    loop {
        match read_msg(&mut r) {
            Ok(Msg::Clip { text }) => eng.lock().unwrap().route_clip(&name2, text),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = s.shutdown(std::net::Shutdown::Both);
    let mut e = eng.lock().unwrap();
    e.clients.remove(&name2);
    if e.active.as_deref() == Some(name2.as_str()) {
        let (w, h) = e.size;
        e.go_local(w / 2, h / 2);
    }
    if let Some(p) = shared.lock().peers.get_mut(&name2) { p.connected = false; }
    shared.log(format!("{name2} 已中斷"));
}

impl Engine {
    fn route_clip(&mut self, from: &str, text: String) {
        match self.active.clone() {
            None => files::set_text(&text),
            Some(a) if a != from => { if let Some(c) = self.clients.get(&a) { let _ = c.tx.send(Msg::Clip { text }); } }
            _ => {}
        }
    }

    fn size_of(&self, n: &str) -> Option<(i32, i32)> {
        if n == self.me { Some(self.size) } else { self.clients.get(n).map(|c| (c.w, c.h)) }
    }

    fn neighbor(&self, from: &str, d: (i32, i32)) -> Option<String> {
        let st = self.shared.lock();
        let p = st.cfg.layout.get(from)?;
        let want = (p.0 + d.0, p.1 + d.1);
        st.cfg.layout.iter()
            .find(|(n, pos)| **pos == want && (**n == self.me || self.clients.contains_key(*n)))
            .map(|(n, _)| n.clone())
    }

    fn go_local(&mut self, x: i32, y: i32) {
        self.active = None;
        plat::set_remote(false);
        plat::warp(x, y);
        self.shared.lock().active = None;
        self.shared.repaint();
    }

    /// 從目前畫面往 d 方向離開，frac 為沿邊的相對位置
    fn switch(&mut self, to: String, d: (i32, i32), frac: f64) {
        let Some((w, h)) = self.size_of(&to) else { return };
        let (x, y) = match d {
            (1, _) => (1.0, frac * h as f64),
            (-1, _) => ((w - 2) as f64, frac * h as f64),
            (_, 1) => (frac * w as f64, 1.0),
            _ => (frac * w as f64, (h - 2) as f64),
        };
        let to_ip = self.clients.get(&to).map(|c| c.ip);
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
                        if let Some(t) = files::take_text_if_changed(&sh) { let _ = tx.send(Msg::Clip { text: t }); }
                        files::on_leave_with(sh, ip, dragging);
                    });
                }
            }
        }
        self.last_switch = Instant::now();
        if to == self.me {
            self.go_local(x as i32, y as i32);
        } else {
            self.active = Some(to.clone());
            self.vx = x;
            self.vy = y;
            let c = &self.clients[&to];
            let _ = c.tx.send(Msg::Enter);
            let _ = c.tx.send(Msg::Pos { x: x as i32, y: y as i32 });
            self.shared.lock().active = Some(to);
            self.shared.repaint();
        }
    }

    fn on_event(&mut self, ev: Ev) -> bool {
        if let Ev::Key { vk, down } = ev {
            if down { self.held.insert(vk); } else { self.held.remove(&vk); }
            // 緊急回到本機：Ctrl + Alt(Option) + Q
            let ctrl = self.held.contains(&0xA2) || self.held.contains(&0xA3);
            let alt = self.held.contains(&0xA4) || self.held.contains(&0xA5);
            if down && vk == 0x51 && ctrl && alt && self.active.is_some() {
                if let Some(c) = self.active.as_ref().and_then(|a| self.clients.get(a)) {
                    let _ = c.tx.send(Msg::Leave { to_ip: None });
                }
                let (w, h) = self.size;
                self.go_local(w / 2, h / 2);
                return true;
            }
        }
        let Some(cur) = self.active.clone() else {
            // 本機模式：偵測碰到螢幕邊緣
            if let Ev::Move { x, y, dx, dy } = ev {
                if self.last_switch.elapsed() < Duration::from_millis(250) { return false; }
                let (w, h) = self.size;
                let d = if x <= 0 && dx <= 0 { (-1, 0) } else if x >= w - 1 && dx >= 0 { (1, 0) }
                    else if y <= 0 && dy <= 0 { (0, -1) } else if y >= h - 1 && dy >= 0 { (0, 1) } else { return false };
                if let Some(n) = self.neighbor(&self.me.clone(), d) {
                    if n != self.me {
                        let frac = if d.0 != 0 { y as f64 / h as f64 } else { x as f64 / w as f64 };
                        self.switch(n, d, frac.clamp(0.0, 1.0));
                    }
                }
            }
            return false;
        };
        let Some(c) = self.clients.get(&cur) else { return true };
        match ev {
            Ev::Move { dx, dy, .. } => {
                if dx == 0 && dy == 0 { return true; }
                self.vx += dx as f64;
                self.vy += dy as f64;
                let (w, h) = (c.w as f64, c.h as f64);
                let d = if self.vx < 0.0 { Some((-1, 0)) } else if self.vx >= w { Some((1, 0)) }
                    else if self.vy < 0.0 { Some((0, -1)) } else if self.vy >= h { Some((0, 1)) } else { None };
                if let Some(d) = d {
                    if let Some(n) = self.neighbor(&cur, d) {
                        let frac = if d.0 != 0 { self.vy / h } else { self.vx / w };
                        self.switch(n, d, frac.clamp(0.0, 1.0));
                        return true;
                    }
                    self.vx = self.vx.clamp(0.0, w - 1.0);
                    self.vy = self.vy.clamp(0.0, h - 1.0);
                }
                let _ = c.tx.send(Msg::Pos { x: self.vx as i32, y: self.vy as i32 });
            }
            Ev::Btn { b, down } => { let _ = c.tx.send(Msg::Btn { b, down }); }
            Ev::Wheel { dx, dy } => { let _ = c.tx.send(Msg::Wheel { dx, dy }); }
            Ev::Key { vk, down } => {
                let st = self.shared.lock();
                let vk = match (this_os(), c.os.as_str()) {
                    ("mac", "win") => st.cfg.mac_to_win.apply(vk),
                    ("win", "mac") => st.cfg.win_to_mac.apply(vk),
                    _ => vk,
                };
                let _ = c.tx.send(Msg::Key { vk, down });
            }
        }
        true
    }
}
