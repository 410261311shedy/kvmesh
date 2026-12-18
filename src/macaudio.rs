//! 聲音串流（接收端，Mac）：收 type 8 的 PCM 封包，放進緩衝，用 AudioQueue 播放。
//! 緩衝目標約 40 ms（吸收 Wi-Fi 抖動）；累積超過 150 ms 就丟掉舊的，讓聲音跟上畫面。
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::Mutex;

#[repr(C)]
struct Asbd { rate: f64, format: u32, flags: u32, bytes_per_packet: u32, frames_per_packet: u32, bytes_per_frame: u32, channels: u32, bits: u32, reserved: u32 }

#[repr(C)]
struct AqBuf { capacity: u32, data: *mut c_void, size: u32, user: *mut c_void, pd_capacity: u32, pd: *mut c_void, pd_count: u32 }

type Aq = *mut c_void;
type Cb = extern "C" fn(*mut c_void, Aq, *mut AqBuf);

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioQueueNewOutput(f: *const Asbd, cb: Cb, user: *mut c_void, rl: *const c_void, mode: *const c_void, flags: u32, out: *mut Aq) -> i32;
    fn AudioQueueAllocateBuffer(q: Aq, size: u32, out: *mut *mut AqBuf) -> i32;
    fn AudioQueueEnqueueBuffer(q: Aq, b: *mut AqBuf, n: u32, pd: *const c_void) -> i32;
    fn AudioQueueStart(q: Aq, t: *const c_void) -> i32;
    fn AudioQueueDispose(q: Aq, immediate: bool) -> i32;
}

struct State {
    /// 交錯的立體聲樣本
    ring: VecDeque<i16>,
    rate: u32,
    /// 緩衝剛空掉：先累積到目標量再開始播，避免斷斷續續
    priming: bool,
    q: usize,
    last_seq: Option<u32>,
    lost: u32,
}

static S: Mutex<State> = Mutex::new(State { ring: VecDeque::new(), rate: 0, priming: true, q: 0, last_seq: None, lost: 0 });

/// 每次 AudioQueue 要一塊資料：10 ms
const CHUNK_MS: u32 = 10;

extern "C" fn fill(_u: *mut c_void, q: Aq, b: *mut AqBuf) {
    unsafe {
        let b = &mut *b;
        let n = (b.capacity / 2) as usize;
        let out = std::slice::from_raw_parts_mut(b.data as *mut i16, n);
        let mut s = S.lock().unwrap();
        let target = (s.rate as usize / 1000) * 2 * 40;
        if s.priming && s.ring.len() >= target { s.priming = false; }
        if s.priming || s.ring.len() < n {
            out.fill(0);
            if s.ring.len() < n { s.priming = true; }
        } else {
            for v in out.iter_mut() { *v = s.ring.pop_front().unwrap_or(0); }
        }
        b.size = (n * 2) as u32;
        AudioQueueEnqueueBuffer(q, b, 0, std::ptr::null());
    }
}

unsafe fn open(rate: u32) -> usize {
    let f = Asbd { rate: rate as f64, format: 0x6C70_636D, flags: 4 | 8, bytes_per_packet: 4, frames_per_packet: 1, bytes_per_frame: 4, channels: 2, bits: 16, reserved: 0 };
    let mut q: Aq = std::ptr::null_mut();
    if AudioQueueNewOutput(&f, fill, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), 0, &mut q) != 0 || q.is_null() { return 0; }
    let bytes = rate / 1000 * CHUNK_MS * 4;
    for _ in 0..3 {
        let mut b: *mut AqBuf = std::ptr::null_mut();
        if AudioQueueAllocateBuffer(q, bytes, &mut b) == 0 {
            std::ptr::write_bytes((*b).data as *mut u8, 0, bytes as usize);
            (*b).size = bytes;
            AudioQueueEnqueueBuffer(q, b, 0, std::ptr::null());
        }
    }
    AudioQueueStart(q, std::ptr::null());
    q as usize
}

/// 收到一包聲音：rate＝取樣率，data＝i16 交錯立體聲
pub fn push(seq: u32, rate: u32, data: &[u8]) {
    if rate < 8000 || rate > 192_000 { return; }
    let mut s = S.lock().unwrap();
    if s.rate != rate || s.q == 0 {
        if s.q != 0 { unsafe { AudioQueueDispose(s.q as Aq, true); } }
        s.rate = rate;
        s.ring.clear();
        s.priming = true;
        drop(s);
        let q = unsafe { open(rate) };
        s = S.lock().unwrap();
        s.q = q;
    }
    // 掉包：補一段靜音，讓後面的聲音時間對得上
    if let Some(l) = s.last_seq {
        let gap = seq.wrapping_sub(l);
        if gap > 1 && gap < 10 { s.lost += gap - 1; let pad = (gap - 1) as usize * data.len() / 2; s.ring.extend(std::iter::repeat(0).take(pad)); }
    }
    s.last_seq = Some(seq);
    s.ring.extend(data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
    // 落後太多（例如 Wi-Fi 卡了一下又一次湧進來）：丟掉舊的，只留目標量
    let max = (rate as usize / 1000) * 2 * 150;
    let keep = (rate as usize / 1000) * 2 * 40;
    if s.ring.len() > max { let drop_n = s.ring.len() - keep; s.ring.drain(..drop_n); }
}

/// 串流停了：停止播放並清空
pub fn stop() {
    let mut s = S.lock().unwrap();
    if s.q != 0 { unsafe { AudioQueueDispose(s.q as Aq, true); } s.q = 0; }
    s.ring.clear();
    s.rate = 0;
    s.last_seq = None;
}

/// 統計：緩衝裡有幾 ms、累計掉了幾包
pub fn stat() -> (f32, u32) {
    let s = S.lock().unwrap();
    let ms = if s.rate > 0 { s.ring.len() as f32 / 2.0 / s.rate as f32 * 1000.0 } else { 0.0 };
    (ms, s.lost)
}
