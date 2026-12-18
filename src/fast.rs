// UDP 快速通道：鍵鼠事件用小型二進位封包傳送，不排隊、不受 TCP 重送拖累
//
// 封包格式（小端序）：
//   0..2   "KM"
//   2      類型
//   3      保留
//   4..12  session token（u64，TCP 握手時由被控端產生）
//   12..16 序號 u32
//   16..   內容
use crate::core::Msg;

pub const T_REL: u8 = 1;
pub const T_POS: u8 = 2;
pub const T_BTN: u8 = 3;
pub const T_WHEEL: u8 = 4;
pub const T_KEY: u8 = 5;
pub const T_PING: u8 = 6;
pub const T_PONG: u8 = 7;

pub fn encode(m: &Msg, token: u64, seq: u32) -> Option<Vec<u8>> {
    let (ty, body): (u8, Vec<u8>) = match *m {
        Msg::Rel { dx, dy } => (T_REL, [dx.to_le_bytes(), dy.to_le_bytes()].concat()),
        Msg::Pos { x, y } => (T_POS, [x.to_le_bytes(), y.to_le_bytes()].concat()),
        Msg::Btn { b, down } => (T_BTN, vec![b, down as u8]),
        Msg::Wheel { dx, dy } => (T_WHEEL, [dx.to_le_bytes(), dy.to_le_bytes()].concat()),
        Msg::Key { vk, down } => (T_KEY, [&vk.to_le_bytes()[..], &[down as u8]].concat()),
        Msg::UPing { ts: t } => (T_PING, t.to_le_bytes().to_vec()),
        Msg::UPong { ts: t } => (T_PONG, t.to_le_bytes().to_vec()),
        _ => return None,
    };
    let mut v = Vec::with_capacity(16 + body.len());
    v.extend_from_slice(b"KM");
    v.push(ty);
    v.push(0);
    v.extend_from_slice(&token.to_le_bytes());
    v.extend_from_slice(&seq.to_le_bytes());
    v.extend_from_slice(&body);
    Some(v)
}

pub fn decode(b: &[u8]) -> Option<(u64, u32, Msg)> {
    if b.len() < 16 || &b[..2] != b"KM" { return None; }
    let token = u64::from_le_bytes(b[4..12].try_into().ok()?);
    let seq = u32::from_le_bytes(b[12..16].try_into().ok()?);
    let p = &b[16..];
    let i32at = |o: usize| -> Option<i32> { Some(i32::from_le_bytes(p.get(o..o + 4)?.try_into().ok()?)) };
    let m = match b[2] {
        T_REL => Msg::Rel { dx: i32at(0)?, dy: i32at(4)? },
        T_POS => Msg::Pos { x: i32at(0)?, y: i32at(4)? },
        T_BTN => Msg::Btn { b: *p.first()?, down: *p.get(1)? != 0 },
        T_WHEEL => Msg::Wheel { dx: i32at(0)?, dy: i32at(4)? },
        T_KEY => Msg::Key { vk: u16::from_le_bytes(p.get(0..2)?.try_into().ok()?), down: *p.get(2)? != 0 },
        T_PING => Msg::UPing { ts: u64::from_le_bytes(p.get(0..8)?.try_into().ok()?) },
        T_PONG => Msg::UPong { ts: u64::from_le_bytes(p.get(0..8)?.try_into().ok()?) },
        _ => return None,
    };
    Some((token, seq, m))
}

/// 按鍵與點擊一定要送到：送三份，收端用序號去重
pub fn copies(m: &Msg) -> usize { if matches!(m, Msg::Btn { .. } | Msg::Key { .. }) { 3 } else { 1 } }

/// 去重用的最近序號
pub struct Dedup { ring: [u32; 32], i: usize }
impl Dedup {
    pub fn new() -> Self { Dedup { ring: [u32::MAX; 32], i: 0 } }
    pub fn seen(&mut self, seq: u32) -> bool {
        if self.ring.contains(&seq) { return true; }
        self.ring[self.i] = seq;
        self.i = (self.i + 1) % 32;
        false
    }
}

pub fn now_us() -> u64 {
    use std::sync::OnceLock;
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// 滑鼠移動的節奏統計：每 5 秒回報一次「每秒幾次、最長間隔、處理平均耗時」
pub struct MoveStat { n: u32, last: Option<std::time::Instant>, gap_max: f64, gaps_over_20: u32, work: f64, win: std::time::Instant }
impl MoveStat {
    pub const fn new() -> Self { MoveStat { n: 0, last: None, gap_max: 0.0, gaps_over_20: 0, work: 0.0, win: unsafe { std::mem::zeroed() } } }
    /// 記一次移動（work_ms：處理這次花的時間）；到 5 秒就回傳一行報告
    pub fn hit(&mut self, work_ms: f64) -> Option<String> {
        let now = std::time::Instant::now();
        if self.n == 0 && self.last.is_none() { self.win = now; }
        if let Some(l) = self.last {
            let g = now.duration_since(l).as_secs_f64() * 1000.0;
            // 停手超過 0.3 秒不算（那是沒在動，不是卡頓）
            if g < 300.0 { self.gap_max = self.gap_max.max(g); if g > 20.0 { self.gaps_over_20 += 1; } }
        }
        self.last = Some(now);
        self.n += 1;
        self.work += work_ms;
        let el = now.duration_since(self.win).as_secs_f64();
        if el >= 5.0 {
            let r = format!("{:.0} 次/秒，最長間隔 {:.1} ms，超過 20 ms 的間隔 {} 次，處理平均 {:.2} ms", self.n as f64 / el, self.gap_max, self.gaps_over_20, self.work / self.n as f64);
            *self = MoveStat { n: 0, last: self.last, gap_max: 0.0, gaps_over_20: 0, work: 0.0, win: now };
            return Some(r);
        }
        None
    }
}
