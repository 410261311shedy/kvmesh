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
            (Mod::Meta, _) => "Win",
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
    /// 碰到這台的實體鍵鼠就自動變成主控
    pub auto_takeover: bool,
    /// 上次是這台當主控：啟動時若網路上還沒有主控就自動接回
    pub prefer_master: bool,
    /// 「遊戲電腦」：游標一進入就自動鎖定並送相對移動
    pub game_peers: Vec<String>,
    /// 遊戲模式效能浮層
    pub overlay_on: bool,
    /// 0 左上 1 右上 2 左下 3 右下
    pub overlay_pos: u8,
    /// 遊戲模式時，按住這個修飾鍵把滑鼠推向邊緣才會換到相鄰的電腦：0 Command／Win、1 Option／Alt、2 Control、3 Shift
    #[serde(default)]
    pub cross_mod: u8,
    /// 遊戲模式時全速網路（Mac：暫停 AirDrop 掃描，要輸入一次密碼）
    #[serde(default)]
    pub game_fullnet: bool,
    /// 關閉視窗時縮到托盤
    pub tray: bool,
    /// 開啟時不顯示視窗
    pub start_hidden: bool,
    /// 當作延伸螢幕的電腦（Mac 主控串流畫面過去）
    pub display_peers: Vec<String>,
    /// 游標進入時把它的畫面顯示在這台的電腦（取得畫面）
    pub view_peers: Vec<String>,
    /// 延伸螢幕畫質：0 自動（依網路）1 流暢優先 2 畫質優先 3 靜態畫面（放歌、看文件，省流量）
    pub disp_preset: u8,
    /// 編碼解析度：0 依畫質自動 1 跟對方螢幕 2 1080p 3 900p 4 720p
    pub disp_res: u8,
    /// 幀率上限：0＝依畫質
    pub disp_fps: u32,
    /// 碼率（Mbps）：0＝依用途自動；其他＝固定從這個碼率開始（網路塞住時仍會暫時降）
    pub disp_mbps: u32,
    /// 取得畫面時的聲音：0＝只在這台播、對方喇叭靜音；1＝兩邊都響；2＝不傳聲音
    #[serde(default)]
    pub disp_audio: u8,
    /// 解碼方式（Mac）：0＝硬體（解碼器轉成 RGB）；1＝硬體＋顯示卡轉色（實驗）；2＝軟體
    #[serde(default)]
    pub disp_dec: u8,
    /// 編碼方式（送出端）：0＝自動（顯示卡直接編碼）；1＝Media Foundation；2＝軟體
    #[serde(default)]
    pub disp_enc: u8,
    /// 靈動島收合時顯示哪些數字（位元：1 張數、2 碼率、4 延遲、8 網路來回、16 解析度、32 解碼時間、64 掉包）
    #[serde(default = "default_hud")]
    pub disp_hud: u32,
    /// 介面語言：空字串＝跟隨系統；zh、en、ja、ko、es
    pub lang: String,
    /// 自訂快捷鍵
    pub hotkeys: Hotkeys,
}

/// 一組快捷鍵：修飾鍵＋一個按鍵（Windows VK 碼；0＝停用）
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(default)]
pub struct Hotkey { pub ctrl: bool, pub alt: bool, pub shift: bool, pub meta: bool, pub vk: u16 }

impl Hotkey {
    pub const fn ctrl_alt(vk: u16) -> Self { Hotkey { ctrl: true, alt: true, shift: false, meta: false, vk } }
    /// 遊戲模式開關：Mac 用 Command + G；Windows 的 Win + G 是系統的 Xbox Game Bar，維持 Ctrl + Alt + G
    pub const fn game_default() -> Self {
        if cfg!(target_os = "macos") { Hotkey { ctrl: false, alt: false, shift: false, meta: true, vk: 0x47 } } else { Hotkey::ctrl_alt(0x47) }
    }
    /// 這次按鍵是否符合（修飾鍵要完全一樣，避免 Ctrl+Alt+Shift+Q 也觸發）
    pub fn hit(&self, vk: u16, ctrl: bool, alt: bool, shift: bool, meta: bool) -> bool {
        self.vk != 0 && self.vk == vk && self.ctrl == ctrl && self.alt == alt && self.shift == shift && self.meta == meta
    }
    pub fn label(&self) -> String {
        if self.vk == 0 { return crate::i18n::tr("未設定").into(); }
        let mac = cfg!(target_os = "macos");
        let mut v: Vec<String> = vec![];
        if self.ctrl { v.push(if mac { "Control" } else { "Ctrl" }.into()); }
        if self.alt { v.push(if mac { "Option" } else { "Alt" }.into()); }
        if self.shift { v.push("Shift".into()); }
        if self.meta { v.push(if mac { "Cmd" } else { "Win" }.into()); }
        v.push(vk_name(self.vk));
        v.join(" + ")
    }
}

/// VK 碼轉成看得懂的按鍵名稱
pub fn vk_name(vk: u16) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x08 => "Backspace".into(), 0x09 => "Tab".into(), 0x0D => "Enter".into(), 0x1B => "Esc".into(),
        0x20 => "Space".into(), 0x21 => "PageUp".into(), 0x22 => "PageDown".into(), 0x23 => "End".into(), 0x24 => "Home".into(),
        0x25 => "Left".into(), 0x26 => "Up".into(), 0x27 => "Right".into(), 0x28 => "Down".into(),
        0x2D => "Insert".into(), 0x2E => "Delete".into(), 0x13 => "Pause".into(), 0x91 => "ScrollLock".into(), 0x2C => "PrintScreen".into(),
        0xBA => ";".into(), 0xBB => "=".into(), 0xBC => ",".into(), 0xBD => "-".into(), 0xBE => ".".into(), 0xBF => "/".into(),
        0xC0 => "`".into(), 0xDB => "[".into(), 0xDC => "\\".into(), 0xDD => "]".into(), 0xDE => "'".into(),
        _ => format!("0x{vk:02X}"),
    }
}

/// 三個快捷動作
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct Hotkeys { pub home: Hotkey, pub master: Hotkey, pub game: Hotkey }

impl Default for Hotkeys {
    fn default() -> Self { Hotkeys { home: Hotkey::ctrl_alt(0x51), master: Hotkey::ctrl_alt(0x4D), game: Hotkey::game_default() } }
}

impl Hotkeys {
    pub fn get_mut(&mut self, i: u8) -> &mut Hotkey { match i { 0 => &mut self.home, 1 => &mut self.master, _ => &mut self.game } }
    pub fn get(&self, i: u8) -> Hotkey { match i { 0 => self.home, 1 => self.master, _ => self.game } }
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
            auto_takeover: false,
            prefer_master: false,
            game_peers: vec![],
            overlay_on: true,
            overlay_pos: 1,
            cross_mod: 0,
            game_fullnet: false,
            tray: true,
            start_hidden: false,
            display_peers: vec![],
            view_peers: vec![],
            disp_preset: 0,
            disp_res: 0,
            disp_fps: 0,
            disp_mbps: 0,
            disp_audio: 0,
            disp_dec: 0,
            disp_enc: 0,
            disp_hud: 1,
            lang: String::new(),
            hotkeys: Hotkeys::default(),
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
    let mut c: Config = std::fs::read_to_string(config_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    // 延伸螢幕和遊戲電腦不能同時成立：延伸螢幕優先
    let d = c.display_peers.clone();
    c.game_peers.retain(|g| !d.contains(g));
    // 舊版預設的遊戲快捷鍵（Control + Option + G）在 Mac 上換成新預設 Command + G
    if cfg!(target_os = "macos") && c.hotkeys.game == Hotkey::ctrl_alt(0x47) { c.hotkeys.game = Hotkey::game_default(); }
    c
}
pub fn save_config(c: &Config) {
    let _ = std::fs::write(config_path(), serde_json::to_string_pretty(c).unwrap());
}

// ---------------- 協定（控制連線，一行一個 JSON） ----------------
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "t")]
pub enum Msg {
    /// mons：每個螢幕在桌面座標的 [x, y, w, h]（舊版沒有，就當成只有一個 w×h 螢幕）
    Hello { name: String, os: String, w: i32, h: i32, challenge: Option<String>, #[serde(default)] mons: Vec<[i32; 4]> },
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
    /// 被控端產生的 UDP 快速通道 token
    Session { token: u64 },
    /// 主控端同步佈局給被控端
    Layout { layout: HashMap<String, (i32, i32)> },
    /// 被控端要求主控把遊戲模式鎖在它身上（或解鎖）
    GameMode { on: bool },
    /// 主控每秒送給遊戲電腦的延遲
    Stats { rtt: f64 },
    /// 相對移動（遊戲模式）
    Rel { dx: i32, dy: i32 },
    UPing { ts: u64 },
    UPong { ts: u64 },
    /// 被控端本機的滑鼠動了：回報目前游標位置（桌面座標），讓主控同步，兩邊鍵鼠可以同時用
    Cursor { x: i32, y: i32 },
    /// 主控要被控端把畫面串流過來（取得畫面）；args 同 stream_args
    CastStart { args: Vec<String> },
    CastStop,
    /// 被控端回報：游標被隱藏／鎖住了（FPS 遊戲），主控改送相對移動、不畫游標
    CursorHidden { hidden: bool },
    /// 被控端螢幕大小變了（換解析度、遊戲切全螢幕）：主控要用新的大小換算座標
    Screen { w: i32, h: i32, mons: Vec<[i32; 4]> },
    /// 被控端的浮動結束按鈕被點了：結束這次取得畫面
    ViewExit,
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
#[derive(Clone, Copy, Default, Debug)]
pub struct Perf {
    /// 每秒收到的輸入封包
    pub pps: u32,
    /// 掉包率（%）
    pub loss: f32,
    /// 最長封包間隔（ms），越小越順
    pub gap_ms: f32,
    /// 來回延遲（ms，主控量）
    pub rtt: f64,
}

#[derive(Clone, Debug, Default)]
pub struct PeerView {
    pub ip: String,
    pub os: String,
    pub role: String,
    pub connected: bool,
    pub tailscale: bool,
    pub size: (i32, i32),
    pub last_seen: Option<Instant>,
    pub rtt_ms: Option<f64>,
}

pub struct State {
    pub cfg: Config,
    pub log: VecDeque<String>,
    pub peers: HashMap<String, PeerView>,
    pub ts_ips: HashSet<IpAddr>,
    pub running: bool,
    pub active: Option<String>,
    /// 遊戲模式：鎖定在目前畫面、送相對移動
    pub game: bool,
    /// 遊戲模式效能數據（遊戲電腦這端量）
    pub perf: Perf,
    /// 延伸螢幕串流統計（主控端）
    pub display_stat: Option<String>,
    /// 目前這台是不是主控
    pub is_master: bool,
    /// 成為主控的時間（毫秒），較新的勝出
    pub epoch: u64,
    /// 看過的最大主控序號：搶主控時一定比它大，不依賴各台時鐘
    pub max_epoch: u64,
    /// 佈局被遠端更新時遞增，讓介面重新讀取
    pub layout_rev: u64,
    /// 目前連著的電腦（名稱 → IP），剪貼簿即時同步用
    pub links: HashMap<String, IpAddr>,
    pub repaint: Option<Box<dyn Fn() + Send>>,
    /// 正在錄製哪個快捷鍵（0 回到本機、1 成為主控、2 遊戲模式）
    pub recording: Option<u8>,
    /// 錄到的結果：(哪一個, 組合鍵；None＝取消)
    pub recorded: Option<(u8, Option<Hotkey>)>,
}

#[derive(Clone)]
pub struct Shared(pub Arc<Mutex<State>>);

impl Shared {
    pub fn new(cfg: Config) -> Self {
        Shared(Arc::new(Mutex::new(State {
            cfg, log: VecDeque::new(), peers: HashMap::new(), ts_ips: HashSet::new(),
            running: false, active: None, game: false, perf: Perf::default(), display_stat: None, is_master: false, epoch: 0, max_epoch: 0, layout_rev: 0, links: HashMap::new(), repaint: None, recording: None, recorded: None,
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
        // 同時寫一份到 kvmesh.log（放在設定檔旁），方便除錯
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(config_path().with_extension("log")) {
            let _ = writeln!(f, "[{t}] {s}");
        }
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
struct Announce { app: String, name: String, role: String, os: String, #[serde(default)] epoch: u64, #[serde(default)] reply: bool }

/// 設為 true 會讓下一次公告立刻送出（搶主控時用）
pub static ANNOUNCE_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub type OnPeer = Arc<dyn Fn(String, String, IpAddr, u64) + Send + Sync>;

fn my_announce(st: &State) -> Announce {
    Announce { app: APP_ID.into(), name: st.cfg.name.clone(),
        role: if st.is_master { "server" } else { "client" }.into(), os: this_os().into(), epoch: st.epoch, reply: false }
}

pub fn start_discovery(shared: Shared, on_peer: OnPeer) {
    // 舊行程剛被結束時埠可能還沒釋放，重試幾秒
    let mut tries = 0;
    let bound = loop {
        match UdpSocket::bind(("0.0.0.0", DISC_PORT)) {
            Err(_) if tries < 20 => { tries += 1; std::thread::sleep(std::time::Duration::from_millis(250)); }
            r => break r,
        }
    };
    if let Ok(s) = &bound { crate::plat::no_inherit(s); }
    let sock = match bound {
        Ok(s) => s,
        Err(e) => { shared.log(t!("UDP {} 綁定失敗：{}（已有另一個實例在跑？）", DISC_PORT, e)); return; }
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
                let a = my_announce(&st);
                let mut t: Vec<String> = vec!["255.255.255.255".into()];
                t.extend(st.ts_ips.iter().map(|i| i.to_string()));
                t.extend(st.cfg.manual_peers.iter().cloned());
                // 直接送給所有找到過的電腦（廣播過不了 Tailscale，對方也不一定讀得到 Tailscale 清單）
                t.extend(st.peers.values().map(|p| p.ip.clone()).filter(|i| !i.is_empty()));
                t.sort();
                t.dedup();
                (serde_json::to_vec(&a).unwrap(), t)
            };
            for t in targets {
                if let Ok(ip) = t.trim().parse::<IpAddr>() {
                    let _ = send_sock.send_to(&pkt, SocketAddr::new(ip, DISC_PORT));
                }
            }
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(100));
                if ANNOUNCE_NOW.swap(false, std::sync::atomic::Ordering::SeqCst) { break; }
            }
        }
    });

    // 接收公告
    let reply_sock = sock.try_clone().unwrap();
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
            // 收到主控端公告時直接回報自己（Android 等讀不到 Tailscale 清單的裝置靠這個被找到）
            // 收到公告一律回覆自己的狀態，讓雙方都看得到對方（回覆不再回覆，避免無限互傳）
            if !a.reply {
                let mut me = my_announce(&shared.lock());
                me.reply = true;
                let _ = reply_sock.send_to(&serde_json::to_vec(&me).unwrap(), from);
            }
            let ip = shared.lock().peers[&a.name].ip.parse().unwrap_or(ip);
            on_peer(a.name, a.role, ip, a.epoch);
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

fn default_hud() -> u32 { 1 }
