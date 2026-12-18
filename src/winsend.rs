// Windows 當主控時的「投屏」發送端：把 Windows 主螢幕的畫面串流給被控端（例如 Mac）全螢幕顯示。
//   擷取：DXGI Desktop Duplication（鏡像主螢幕，不需要虛擬螢幕驅動）
//   編碼：openh264（軟體，螢幕內容模式）
//   封包：跟 display/main.swift 完全相同，被控端不用改
// 第一版的限制：鏡像而非延伸、碼率固定不自動調整、游標用簡單箭頭畫上去。
#![cfg(windows)]
use crate::core::Shared;
use crate::display::PORT;
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode, UsageType};
use openh264::formats::{BgraSliceU8, YUVBuffer};
use openh264::OpenH264API;
use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;

pub struct Sender { stop: Arc<AtomicBool> }

impl Drop for Sender {
    fn drop(&mut self) { self.stop.store(true, Ordering::SeqCst); }
}

fn arg(a: &[String], k: &str, d: f64) -> f64 {
    a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn header(ty: u8, flags: u8, frame: u32, idx: u16, cnt: u16, ts: u64) -> [u8; 20] {
    let mut p = [0u8; 20];
    p[0] = b'K'; p[1] = b'V'; p[2] = ty; p[3] = flags;
    p[4..8].copy_from_slice(&frame.to_le_bytes());
    p[8..10].copy_from_slice(&idx.to_le_bytes());
    p[10..12].copy_from_slice(&cnt.to_le_bytes());
    p[12..20].copy_from_slice(&ts.to_le_bytes());
    p
}

#[derive(Default)]
struct Stat { frames: u32, bytes: usize, e2e_sum: f64, e2e_n: u32, rtt: f64, loss: u32 }

pub fn start(shared: &Shared, peer: &str, ip: IpAddr, args: &[String]) -> Option<Sender> {
    let fps = arg(args, "--fps", 60.0).clamp(5.0, 60.0);
    let rate = arg(args, "--start", 6.0).max(1.0) * 1e6;
    let max_px = arg(args, "--maxpx", 1600.0 * 900.0);
    let idle = Duration::from_millis(arg(args, "--idle", 200.0) as u64);
    let sock = match UdpSocket::bind(("0.0.0.0", 0)).and_then(|s| s.connect((ip, PORT)).map(|_| s)) {
        Ok(s) => s,
        Err(e) => { shared.log(t!("無法啟動延伸螢幕：{}", e)); return None; }
    };
    crate::plat::no_inherit(&sock);
    let stop = Arc::new(AtomicBool::new(false));
    let need_key = Arc::new(AtomicBool::new(true));
    let stat = Arc::new(Mutex::new(Stat::default()));
    let t0 = Instant::now();
    let now_us = move || t0.elapsed().as_micros() as u64;

    // 收被控端回報：已顯示（量延遲）、要關鍵畫格、Pong
    {
        let (sock, stop, need_key, stat) = (sock.try_clone().ok()?, stop.clone(), need_key.clone(), stat.clone());
        let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
        std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            while !stop.load(Ordering::SeqCst) {
                let Ok(n) = sock.recv(&mut buf) else { continue };
                if n < 20 || &buf[..2] != b"KV" { continue; }
                let ts = u64::from_le_bytes(buf[12..20].try_into().unwrap());
                let ms = now_us().saturating_sub(ts) as f64 / 1000.0;
                let mut s = stat.lock().unwrap();
                match buf[2] {
                    2 => { s.e2e_sum += ms; s.e2e_n += 1; }
                    3 => { need_key.store(true, Ordering::SeqCst); s.loss += 1; }
                    5 => s.rtt = ms,
                    _ => {}
                }
            }
        });
    }

    let sh = shared.clone();
    let name = peer.to_string();
    let st = stop.clone();
    std::thread::spawn(move || {
        crate::plat::boost_thread();
        let mut dup: Option<Dup> = None;
        let (mut enc, mut ew, mut eh) = (None::<Encoder>, 0usize, 0usize);
        let mut full: Vec<u8> = Vec::new();
        let mut small: Vec<u8> = Vec::new();
        let mut yuv = YUVBuffer::new(2, 2);
        let mut frame_no = 0u32;
        let (mut last_enc, mut last_stat, mut have) = (Instant::now() - idle, Instant::now(), false);
        let interval = Duration::from_secs_f64(1.0 / fps);
        let mut warned = false;
        while !st.load(Ordering::SeqCst) {
            let tick = Instant::now();
            if dup.is_none() {
                match unsafe { Dup::new() } {
                    Ok(d) => dup = Some(d),
                    Err(e) => {
                        if !warned { sh.log(t!("延伸螢幕錯誤：{}", e)); warned = true; }
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                }
            }
            let d = dup.as_mut().unwrap();
            let fresh = match unsafe { d.grab(interval.as_millis() as u32, &mut full) } {
                Ok(f) => f,
                Err(_) => { dup = None; continue; } // 解析度改變、UAC 畫面等：重建
            };
            let (w, h) = (d.w, d.h);
            // 編碼解析度：依設定的像素上限縮小，保持比例、偶數
            let scale = (max_px / (w * h) as f64).sqrt().min(1.0);
            let (nw, nh) = (((w as f64 * scale) as usize) & !1, ((h as f64 * scale) as usize) & !1);
            if enc.is_none() || nw != ew || nh != eh {
                ew = nw; eh = nh;
                let cfg = EncoderConfig::new()
                    .usage_type(UsageType::ScreenContentRealTime)
                    .rate_control_mode(RateControlMode::Bitrate)
                    .bitrate(BitRate::from_bps(rate as u32))
                    .max_frame_rate(FrameRate::from_hz(fps as f32))
                    .skip_frames(false)
                    .intra_frame_period(IntraFramePeriod::from_num_frames((fps * 10.0) as u32))
                    .num_threads(4);
                match Encoder::with_api_config(OpenH264API::from_source(), cfg) {
                    Ok(e) => enc = Some(e),
                    Err(e) => { sh.log(t!("無法建立硬體編碼器 {}", e)); return; }
                }
                yuv = YUVBuffer::new(ew, eh);
                small = vec![0; ew * eh * 4];
                need_key.store(true, Ordering::SeqCst);
                sh.log(t!("延伸螢幕 {}：已開始串流（{}×{}）。在「系統設定 → 顯示器」可調整位置", name, ew, eh));
            }
            if fresh { have = true; }
            let key = need_key.load(Ordering::SeqCst);
            // 畫面沒變：只在要關鍵畫格或超過靜止重送間隔時重送
            if !have || !(fresh || key || last_enc.elapsed() >= idle) { continue; }
            if fresh || small.is_empty() {
                downscale(&full, w, h, d.pitch, &mut small, ew, eh);
                let (cx, cy) = crate::plat::cursor();
                draw_cursor(&mut small, ew, eh, (cx as f64 * ew as f64 / w as f64) as i64, (cy as f64 * eh as f64 / h as f64) as i64);
                yuv.read_bgra8(BgraSliceU8::new(&small, (ew, eh)));
            }
            let e = enc.as_mut().unwrap();
            if need_key.swap(false, Ordering::SeqCst) { e.force_intra_frame(); }
            let ts = now_us();
            let Ok(bs) = e.encode(&yuv) else { need_key.store(true, Ordering::SeqCst); continue };
            let is_key = matches!(bs.frame_type(), FrameType::IDR | FrameType::I);
            let data = bs.to_vec();
            last_enc = Instant::now();
            if data.is_empty() { continue; }
            frame_no = frame_no.wrapping_add(1);
            send_frame(&sock, &data, frame_no, is_key, ts, rate);
            { let mut s = stat.lock().unwrap(); s.frames += 1; s.bytes += data.len(); }
            // 每秒：Ping、統計
            if last_stat.elapsed() >= Duration::from_secs(1) {
                last_stat = Instant::now();
                let _ = sock.send(&header(4, 0, 0, 0, 0, now_us()));
                let mut s = stat.lock().unwrap();
                let e2e = if s.e2e_n > 0 { s.e2e_sum / s.e2e_n as f64 - s.rtt / 2.0 } else { -1.0 };
                let line = format!("fps={} mbps={:.1} target={:.1} latency={:.0} rtt={:.0} loss={} res={}x{}",
                    s.frames, s.bytes as f64 * 8.0 / 1e6, rate / 1e6, e2e, s.rtt, s.loss, ew, eh);
                *s = Stat { rtt: s.rtt, ..Default::default() };
                drop(s);
                sh.lock().display_stat = Some(line);
                sh.repaint();
            }
            if let Some(rest) = interval.checked_sub(tick.elapsed()) { std::thread::sleep(rest.min(Duration::from_millis(2))); }
        }
        sh.lock().display_stat = None;
        sh.repaint();
    });
    Some(Sender { stop })
}

/// 分片送出，並以 3 倍碼率的速度平滑送，避免大的關鍵畫格瞬間塞爆網路
fn send_frame(sock: &UdpSocket, data: &[u8], fno: u32, key: bool, ts: u64, rate: f64) {
    const CHUNK: usize = 1180;
    let cnt = data.len().div_ceil(CHUNK);
    let pace = (CHUNK * 8) as f64 / (rate * 3.0);
    let t0 = Instant::now();
    let mut pkt = Vec::with_capacity(20 + CHUNK);
    for (i, part) in data.chunks(CHUNK).enumerate() {
        pkt.clear();
        pkt.extend_from_slice(&header(1, key as u8, fno, i as u16, cnt as u16, ts));
        pkt.extend_from_slice(part);
        let _ = sock.send(&pkt);
        let due = Duration::from_secs_f64((i + 1) as f64 * pace);
        if let Some(wait) = due.checked_sub(t0.elapsed()) { if wait > Duration::from_micros(200) { std::thread::sleep(wait); } }
    }
}

/// BGRA 縮小（最近鄰）
fn downscale(src: &[u8], w: usize, h: usize, pitch: usize, dst: &mut [u8], dw: usize, dh: usize) {
    if src.len() < pitch * h { return; }
    for y in 0..dh {
        let sy = y * h / dh;
        let row = &src[sy * pitch..];
        let out = &mut dst[y * dw * 4..(y + 1) * dw * 4];
        for x in 0..dw {
            let sx = (x * w / dw) * 4;
            out[x * 4..x * 4 + 4].copy_from_slice(&row[sx..sx + 4]);
        }
    }
}

/// Desktop Duplication 不含游標：畫一個簡單的箭頭
fn draw_cursor(px: &mut [u8], w: usize, h: usize, cx: i64, cy: i64) {
    for y in 0..18i64 {
        let span = (y * 11 / 17).min(11);
        for x in 0..=span {
            let (px_x, px_y) = (cx + x, cy + y);
            if px_x < 0 || px_y < 0 || px_x >= w as i64 || px_y >= h as i64 { continue; }
            let edge = x == 0 || x == span || y == 17;
            let c = if edge { 0u8 } else { 255u8 };
            let i = (px_y as usize * w + px_x as usize) * 4;
            px[i..i + 4].copy_from_slice(&[c, c, c, 255]);
        }
    }
}

struct Dup {
    _dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    stage: Option<ID3D11Texture2D>,
    w: usize,
    h: usize,
    pitch: usize,
}

impl Dup {
    unsafe fn new() -> windows::core::Result<Dup> {
        let (mut dev, mut ctx) = (None, None);
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
        let dev: ID3D11Device = dev.unwrap();
        let ctx = ctx.unwrap();
        let adapter = dev.cast::<IDXGIDevice>()?.GetAdapter()?;
        let out: IDXGIOutput1 = adapter.EnumOutputs(0)?.cast()?;
        let dup = out.DuplicateOutput(&dev)?;
        let d = dup.GetDesc();
        Ok(Dup { _dev: dev, ctx, dup, stage: None, w: d.ModeDesc.Width as usize, h: d.ModeDesc.Height as usize, pitch: 0 })
    }

    /// 取一張新畫面複製到 buf；沒有新畫面回傳 false
    unsafe fn grab(&mut self, timeout_ms: u32, buf: &mut Vec<u8>) -> windows::core::Result<bool> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        if let Err(e) = self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res) {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT { return Ok(false); }
            return Err(e);
        }
        let r = (|| {
            if info.LastPresentTime == 0 && info.LastMouseUpdateTime == 0 { return Ok(false); }
            let tex: ID3D11Texture2D = res.as_ref().unwrap().cast()?;
            if self.stage.is_none() {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut d);
                d.Usage = D3D11_USAGE_STAGING; d.BindFlags = 0; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32; d.MiscFlags = 0;
                d.MipLevels = 1; d.ArraySize = 1;
                let mut t = None;
                self._dev.CreateTexture2D(&d, None, Some(&mut t))?;
                self.stage = t;
            }
            let stage = self.stage.as_ref().unwrap();
            self.ctx.CopyResource(stage, &tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(stage, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            self.pitch = m.RowPitch as usize;
            let n = self.pitch * self.h;
            buf.resize(n, 0);
            std::ptr::copy_nonoverlapping(m.pData as *const u8, buf.as_mut_ptr(), n);
            self.ctx.Unmap(stage, 0);
            Ok(true)
        })();
        let _ = self.dup.ReleaseFrame();
        r
    }
}
