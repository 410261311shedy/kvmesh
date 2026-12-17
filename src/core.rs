// 共用：設定、協定、按鍵對應、驗證、自動發現、Tailscale
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const CTRL_PORT: u16 = 24800;
pub const DISC_PORT: u16 = 24801;
pub const FILE_PORT: u16 = 24802;
pub const APP_ID: &str = "kvmesh1";

pub fn this_os() -> &'static str {
    if cfg!(target_os = "macos") { "mac" } else if cfg!(windows) { "win" } else { "linux" }
}

// ---------------- 修飾鍵 ----------------
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mod { Ctrl, Alt, Meta }

impl Mod {
    pub const ALL: [Mod; 3] = [Mod::Ctrl, Mod::Alt, Mod::Meta];
    pub fn label(self, os: &str) -> &'static str {
        match (self, os) {
            (Mod::Ctrl, "mac") => "Control ⌃",
            (Mod::Alt, "mac") => "Option ⌥",
            (Mod::Meta, "mac") => "Command ⌘",
            (Mod::Ctrl, _) => "Ctrl",
            (Mod::Alt, _) => "Alt",
            (Mod::Meta, _) => "Win (開始)",
        }
    }
    fn of_vk(vk: u16) -> Option<(Mod, bool)> {
        Some(match vk {
            0xA2 | 0x11 => (Mod::Ctrl, false), 0xA3 => (Mod::Ctrl, true),
            0xA4 | 0x12 => (Mod::Alt, false), 0xA5 => (Mod::Alt, true),
            0x5B => (Mod::Meta, false), 0x5C => (Mod::Meta, true),
            _ => return None,
        })
    }
    fn vk(self, right: bool) -> u16 {
        match (self, right) {
            (Mod::Ctrl, false) => 0xA2, (Mod::Ctrl, true) => 0xA3,
            (Mod::Alt, false) => 0xA4, (Mod::Alt, true) => 0xA5,
            (Mod::Meta, false) => 0x5B, (Mod::Meta, true) => 0x5C,
        }
    }
}

/// 一個方向的修飾鍵對應：來源的 Ctrl / Alt / Meta 各變成目標的哪個鍵
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct ModMap { pub ctrl: Mod, pub alt: Mod, pub meta: Mod }

impl ModMap {
    pub fn apply(&self, vk: u16) -> u16 {
        match Mod::of_vk(vk) {
            Some((m, r)) => match m { Mod::Ctrl => self.ctrl, Mod::Alt => self.alt, Mod::Meta => self.meta }.vk(r),
            None => vk,
        }
    }
}

// ---------------- 設定 ----------------
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Role { Server, Client }

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub name: String,
    pub role: Role,
    pub pin: String,
    pub autostart: bool,
    pub layout: HashMap<String, (i32, i32)>,
    pub manual_peers: Vec<String>,
    /// Mac 鍵盤控制 Windows
    pub mac_to_win: ModMap,
    /// Windows 鍵盤控制 Mac
    pub win_to_mac: ModMap,
    pub sync_clipboard: bool,
    pub send_files: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            name: hostname(),
            role: Role::Client,
            pin: String::new(),
            autostart: false,
            layout: HashMap::new(),
            manual_peers: vec![],
            // 預設：Cmd→Alt、Control→Ctrl、Option→Win
            mac_to_win: ModMap { ctrl: Mod::Ctrl, alt: Mod::Meta, meta: Mod::Alt },
            // 反向：Alt→Cmd、Ctrl→Control、Win→Option
            win_to_mac: ModMap { ctrl: Mod::Ctrl, alt: Mod::Meta, meta: Mod::Alt },
            sync_clipboard: true,
            send_files: true,
        }
    }
}

pub fn hostname() -> String {
    let h = std::env::var("COMPUTERNAME").ok().or_else(|| {
        std::process::Command::new("hostname").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    });
    h.filter(|s| !s.is_empty()).unwrap_or_else(|| "pc".into()).replace(".local", "")
}

pub fn config_path() -> PathBuf {
    // 免安裝：優先放在執行檔旁；Mac .app 內或不可寫時放使用者目錄
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let s = dir.to_string_lossy();
            if !s.contains(".app/Contents") {
                let p = dir.join("kvmesh.json");
                if std::fs::OpenOptions::new().create(true).append(true).open(&p).is_ok() {
                    return p;
                }
            }
        }
    }
    home_dir().join(".kvmesh.json")
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| ".".into())
}

pub fn load_config() -> Config {
    std::fs::read_to_string(config_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}
pub fn save_config(c: &Config) {
    let _ = std::fs::write(config_path(), serde_json::to_string_pretty(c).unwrap());
}

// ---------------- 協定（控制連線，一行一個 JSON） ----------------
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "t")]
pub enum Msg {
    Hello { name: String, os: String, w: i32, h: i32, challenge: Option<String> },
    Auth { mac: String },
    Ok,
    Deny,
    Enter,
    /// 離開此機器。to_ip=None 代表檔案/剪貼簿要送回主控端
    Leave { to_ip: Option<String> },
    Pos { x: i32, y: i32 },
    Btn { b: u8, down: bool },
    Wheel { dx: i32, dy: i32 },
    Key { vk: u16, down: bool },
    Clip { text: String },
    Ping,
}

pub fn send_msg(s: &mut TcpStream, m: &Msg) -> std::io::Result<()> {
    let mut v = serde_json::to_vec(m).unwrap();
    v.push(b'\n');
    s.write_all(&v)
}

pub fn read_msg(r: &mut BufReader<TcpStream>) -> std::io::Result<Msg> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "closed"));
    }
    serde_json::from_str(&line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

// ---------------- 驗證 ----------------
pub fn hmac_hex(key: &str, msg: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    let kb = key.as_bytes();
    if kb.len() > 64 { k[..32].copy_from_slice(&Sha256::digest(kb)); } else { k[..kb.len()].copy_from_slice(kb); }
    let mut ipad = Sha256::new();
    ipad.update(k.map(|b| b ^ 0x36));
    ipad.update(msg.as_bytes());
    let inner = ipad.finalize();
    let mut opad = Sha256::new();
    opad.update(k.map(|b| b ^ 0x5c));
    opad.update(inner);
    opad.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        h.write_u64(i);
        out += &format!("{:016x}", h.finish());
    }
    out
}

/// Tailscale 上的對端直接信任（不需驗證）
pub fn is_trusted(shared: &Shared, ip: IpAddr) -> bool {
    let ip = match ip { IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)), x => x };
    let st = shared.lock();
    if st.ts_ips.contains(&ip) { return true; }
    if st.ts_ips.is_empty() {
        // 讀不到 tailscale 指令時，退而用 Tailscale 網段判斷
        match ip {
            IpAddr::V4(v4) => { let o = v4.octets(); if o[0] == 100 && (o[1] & 0xC0) == 64 { return true; } }
            IpAddr::V6(v6) => { if v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0] { return true; } }
        }
    }
    st.cfg.pin.is_empty()
}

// ---------------- 共用狀態 ----------------
#[derive(Clone, Debug, Default)]
pub struct PeerView {
    pub ip: String,
    pub os: String,
    pub role: String,
    pub connected: bool,
    pub tailscale: bool,
    pub size: (i32, i32),
    pub last_seen: Option<Instant>,
}

pub struct State {
    pub cfg: Config,
    pub log: VecDeque<String>,
    pub peers: HashMap<String, PeerView>,
    pub ts_ips: HashSet<IpAddr>,
    pub running: bool,
    pub active: Option<String>,
    pub repaint: Option<Box<dyn Fn() + Send>>,
}

#[derive(Clone)]
pub struct Shared(pub Arc<Mutex<State>>);

impl Shared {
    pub fn new(cfg: Config) -> Self {
        Shared(Arc::new(Mutex::new(State {
            cfg, log: VecDeque::new(), peers: HashMap::new(), ts_ips: HashSet::new(),
            running: false, active: None, repaint: None,
        })))
    }
    pub fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn log(&self, s: impl Into<String>) {
        let s = s.into();
        eprintln!("{s}");
        let mut st = self.lock();
        let t = chrono_like();
        st.log.push_back(format!("[{t}] {s}"));
        while st.log.len() > 200 { st.log.pop_front(); }
        if let Some(r) = &st.repaint { r(); }
    }
    pub fn repaint(&self) {
        if let Some(r) = &self.lock().repaint { r(); }
    }
}

fn chrono_like() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    format!("{:02}:{:02}:{:02}", (s / 3600 + 8) % 24, (s / 60) % 60, s % 60)
}

// ---------------- 自動發現 ----------------
#[derive(Serialize, Deserialize)]
struct Announce { app: String, name: String, role: String, os: String }

pub fn start_discovery(shared: Shared, on_peer: Arc<dyn Fn(String, String, IpAddr) + Send + Sync>) {
    let sock = match UdpSocket::bind(("0.0.0.0", DISC_PORT)) {
        Ok(s) => s,
        Err(e) => { shared.log(format!("UDP {DISC_PORT} 綁定失敗：{e}（已有另一個實例在跑？）")); return; }
    };
    let _ = sock.set_broadcast(true);
    let send_sock = sock.try_clone().unwrap();

    // 送出公告
    let sh = shared.clone();
    std::thread::spawn(move || {
        let mut last_ts = Instant::now() - Duration::from_secs(60);
        loop {
            if last_ts.elapsed() > Duration::from_secs(15) {
                refresh_tailscale(&sh);
                last_ts = Instant::now();
            }
            let (pkt, targets) = {
                let st = sh.lock();
                let a = Announce {
                    app: APP_ID.into(), name: st.cfg.name.clone(),
                    role: if st.cfg.role == Role::Server { "server" } else { "client" }.into(),
                    os: this_os().into(),
                };
                let mut t: Vec<String> = vec!["255.255.255.255".into()];
                t.extend(st.ts_ips.iter().map(|i| i.to_string()));
                t.extend(st.cfg.manual_peers.iter().cloned());
                (serde_json::to_vec(&a).unwrap(), t)
            };
            for t in targets {
                if let Ok(ip) = t.trim().parse::<IpAddr>() {
                    let _ = send_sock.send_to(&pkt, SocketAddr::new(ip, DISC_PORT));
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });

    // 接收公告
    std::thread::spawn(move || {
        let mut buf = [0u8; 1500];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
            let Ok(a) = serde_json::from_slice::<Announce>(&buf[..n]) else { continue };
            if a.app != APP_ID { continue; }
            let ip = from.ip();
            {
                let mut st = shared.lock();
                if a.name == st.cfg.name { continue; }
                let ts = st.ts_ips.contains(&ip);
                let p = st.peers.entry(a.name.clone()).or_default();
                // 同一台同時從區網與 Tailscale 出現時，優先用區網位址（較快）
                if p.ip.is_empty() || !ts || p.tailscale || p.last_seen.map_or(true, |t| t.elapsed() > Duration::from_secs(8)) {
                    p.ip = ip.to_string();
                    p.tailscale = ts;
                }
                p.os = a.os.clone();
                p.role = a.role.clone();
                p.last_seen = Some(Instant::now());
            }
            shared.repaint();
            let ip = shared.lock().peers[&a.name].ip.parse().unwrap_or(ip);
            on_peer(a.name, a.role, ip);
        }
    });
}

pub fn tailscale_cli() -> Option<String> {
    let cands: &[&str] = if cfg!(target_os = "macos") {
        &["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"]
    } else if cfg!(windows) {
        &["C:\\Program Files\\Tailscale\\tailscale.exe", "C:\\Program Files (x86)\\Tailscale\\tailscale.exe"]
    } else { &["/usr/bin/tailscale", "/usr/local/bin/tailscale"] };
    cands.iter().find(|p| std::path::Path::new(p).exists()).map(|s| s.to_string())
}

fn refresh_tailscale(shared: &Shared) {
    let Some(cli) = tailscale_cli() else { return };
    let mut cmd = std::process::Command::new(cli);
    cmd.args(["status", "--json"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let Ok(out) = cmd.output() else { return };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return };
    let mut ips = HashSet::new();
    if let Some(peers) = v.get("Peer").and_then(|p| p.as_object()) {
        for p in peers.values() {
            if p.get("Online").and_then(|o| o.as_bool()) != Some(true) { continue; }
            if let Some(arr) = p.get("TailscaleIPs").and_then(|a| a.as_array()) {
                for ip in arr.iter().filter_map(|i| i.as_str()?.parse::<IpAddr>().ok()) {
                    if ip.is_ipv4() { ips.insert(ip); }
                }
            }
        }
    }
    shared.lock().ts_ips = ips;
}

pub fn spawn<F: FnOnce() + Send + 'static>(f: F) { std::thread::spawn(f); }
