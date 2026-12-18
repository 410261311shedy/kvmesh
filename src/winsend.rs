// Windows 當主控時的「投屏」發送端：把 Windows 主螢幕的畫面串流給被控端（例如 Mac）全螢幕顯示。
//   擷取：DXGI Desktop Duplication（鏡像主螢幕，不需要虛擬螢幕驅動）
//   編碼：openh264（軟體，螢幕內容模式）
//   封包：跟 display/main.swift 完全相同，被控端不用改
// 第一版的限制：鏡像而非延伸、碼率固定不自動調整、游標用簡單箭頭畫上去。
#![cfg(windows)]
use crate::core::Shared;
use crate::display::PORT;
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, QpRange, RateControlMode, UsageType};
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

/// 硬體編碼優先，開不起來才用 openh264
enum Enc { Hw(crate::mfenc::MfEncoder), Amf(crate::amfenc::AmfEncoder), Nv(crate::nvenc::NvEncoder), Sw(Encoder) }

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
struct Stat { frames: u32, bytes: usize, age: f64, age_n: u32, gap: f64, last: Option<Instant>, e2e_sum: f64, e2e_n: u32, rtt: f64, loss: u32, cap: f64, conv: f64, enc: f64, send: f64, miss: u32, loops: u32 }

pub fn start(shared: &Shared, peer: &str, ip: IpAddr, args: &[String]) -> Option<Sender> {
    // 上限 120：實際送出的張數不會超過這台螢幕的更新率
    let fps = arg(args, "--fps", 120.0).clamp(5.0, 120.0);
    // 沒有自動調碼率，直接用該用途的最高碼率（區網內畫質優先）
    let rate = arg(args, "--mbps", 20.0).max(2.0) * 1e6;
    let mut max_px = arg(args, "--maxpx", 1600.0 * 900.0);
    // 「自動」「畫質優先」（碼率 ≥ 20）至少保留 1080p 不縮：縮放是文字變糊的主因
    if rate >= 20e6 { max_px = max_px.max(1920.0 * 1080.0); }
    let idle = Duration::from_millis(arg(args, "--idle", 200.0) as u64);
    // 起始碼率（手動指定碼率時就是它）
    let start_rate = (arg(args, "--start", rate / 2e6) * 1e6).clamp(2e6, rate);
    // 對方螢幕大小（取得畫面時才有）：鏡像主螢幕時把解析度切成對方的比例
    // 主控端自己畫游標（取得畫面）：這邊不要再畫，免得出現兩個游標
    let no_cursor = args.iter().any(|x| x == "--nocursor");
    // 編碼方式：0＝自動（顯示卡直接編碼）、1＝Media Foundation、2＝軟體
    let enc_mode = arg(args, "--enc", 0.0) as u8;
    let fit_to = args.iter().position(|x| x == "--fit").and_then(|i| Some((args.get(i + 1)?.parse::<f64>().ok()?, args.get(i + 2)?.parse::<f64>().ok()?)));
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

    // 聲音：擷取這台正在播放的聲音，跟畫面走同一條 UDP
    // --audio：0＝傳過去、這台喇叭靜音（預設）；1＝兩邊都響；2＝不傳
    let audio = arg(args, "--audio", 0.0) as u8;
    if audio != 2 {
        if let Ok(asock) = sock.try_clone() {
            let sh = shared.clone();
            crate::winaudio::start(asock, stop.clone(), audio == 0, move |m| sh.log(m));
        }
    }
    // 送出執行緒：平滑送出要花時間，不能卡住下一張的擷取與編碼
    let (send_tx, send_rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, u32, bool, u64)>(3);
    // 目前的目標碼率（bps）：送出速度跟著它走，不用設定的最高碼率（慢的網路一次灌太快會整串掉包）
    let pace_rate = Arc::new(std::sync::atomic::AtomicU64::new((rate * 0.5).max(4e6) as u64));
    {
        let sock = sock.try_clone().ok()?;
        let stat = stat.clone();
        let pace_rate = pace_rate.clone();
        let gsh = shared.clone();
        std::thread::spawn(move || {
            crate::plat::boost_thread();
            while let Ok((data, fno, key, ts)) = send_rx.recv() {
                let t = Instant::now();
                // 用目前碼率的 3 倍送，但至少 20 Mbps：碼率低時關鍵畫格不能慢慢送（會多好幾百毫秒延遲）
                // 遊戲模式：至少 200 Mbps，一張幾乎一次送完（省掉約 5 ms），偶爾掉的靠 FEC 補
                let floor = if gsh.lock().game { 200e6 } else { 20e6 };
                let r = (pace_rate.load(Ordering::Relaxed) as f64 * 3.0).max(floor) / 3.0;
                send_frame(&sock, &data, fno, key, ts, r);
                stat.lock().unwrap().send += t.elapsed().as_secs_f64() * 1000.0;
            }
        });
    }
    let sh = shared.clone();
    let name = peer.to_string();
    let st = stop.clone();
    std::thread::spawn(move || {
        crate::plat::boost_thread();
        let mut dup: Option<Dup> = None;
        let (mut enc, mut ew, mut eh) = (None::<Enc>, 0usize, 0usize);
        let mut nv12: Vec<u8> = Vec::new();
        let mut full: Vec<u8> = Vec::new();
        let mut small: Vec<u8> = Vec::new();
        let mut yuv = YUVBuffer::new(2, 2);
        let mut frame_no = 0u32;
        let (mut last_enc, mut last_stat, mut have) = (Instant::now() - idle, Instant::now(), false);
        let interval = Duration::from_secs_f64(1.0 / fps);
        let mut warned = false;
        let mut nstat = 0u32;
        let mut pending = false;
        let mut next_due = Instant::now();
        #[allow(unused_assignments)]
        let mut fit: Option<Fit> = None;
        let mut fit_tried = false;
        // 從用途的起始碼率開始，依網路升降
        let (mut cur_rate, mut calm) = (start_rate, 0u32);
        // 目前硬體編碼器建立時用的碼率
        let mut enc_rate = cur_rate;
        let mut base_lat = f64::MAX;
        let mut last_rebuild = Instant::now();
        // GPU 路線：擷取、縮放、轉色、編碼都在同一顆顯示卡上（None＝CPU 路線）
        let mut gpu: Option<crate::mfenc::GpuConv> = None;
        // GPU 路線出過錯：這次串流之後都走 CPU，不要一直重試
        let mut no_cursor_gpu_failed = false;
        // AMF 直接編碼失敗過：這次串流改用 Media Foundation
        let mut amf_failed = enc_mode == 1;
        // 實際張數比設定少時，給編碼器的碼率要放大幾倍（見每秒統計）
        let mut per_frame = 1.0f64;
        while !st.load(Ordering::SeqCst) {
            let tick = Instant::now();
            stat.lock().unwrap().loops += 1;
            if dup.is_none() {
                match unsafe { Dup::new() } {
                    Ok(d) => {
                        if d.extended {
                            sh.log(t!("投屏：擷取第二個螢幕 {}（{}×{}，位置 {},{}）。視窗拖過去就會出現在對方畫面", d.name, d.w, d.h, d.ox, d.oy));
                        } else {
                            sh.log(t!("投屏：只有一個螢幕，鏡像主螢幕。要延伸螢幕請先安裝虛擬顯示器驅動（例如 Virtual Display Driver），再到 Windows 顯示設定選「延伸這些顯示器」"));
                        }
                        if !d.extended && !fit_tried {
                            fit_tried = true;
                            if fit_to.is_none() { sh.log("投屏：對方沒有提供螢幕大小（舊版主控？）"); }
                            if let Some((tw, th)) = fit_to {
                                let shl = sh.clone();
                                fit = Fit::apply(&d.name, tw, th, &move |m| shl.log(m));
                                // 解析度換了：重新建立擷取
                                if fit.is_some() { std::thread::sleep(Duration::from_millis(800)); continue; }
                            }
                        }
                        // 擷取裝置換了：GPU 路線的編碼器綁在舊裝置上，要重建
                        if gpu.is_some() { gpu = None; enc = None; }
                        dup = Some(d)
                    }
                    Err(e) => {
                        if !warned { sh.log(t!("延伸螢幕錯誤：{}", e)); warned = true; }
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                }
            }
            let d = dup.as_mut().unwrap();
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
                    .qp(QpRange::new(10, 36)) // 不讓畫質掉到糊成一片：字要清楚
                    .num_threads(4);
                enc_rate = cur_rate;
                gpu = None;
                // 先試 GPU 路線：要求 (1) 不用把游標畫進畫面（Mac 自己畫）(2) 擷取那顆顯示卡上就有硬體編碼器 (3) 它能直接吃顯示卡紋理
                let gpu_try = if enc_mode == 2 { Err("選了軟體編碼".into()) } else if no_cursor && !no_cursor_gpu_failed {
                    crate::mfenc::GpuConv::new(&d._dev, &d.ctx, w as u32, h as u32, ew as u32, eh as u32)
                        .and_then(|c| {
                            // AMD：先直接呼叫 AMF（編碼器裡能同時排好幾張、碼率即時生效）；不行再用 Media Foundation
                            if d.vendor == 0x1002 && !amf_failed {
                                match crate::amfenc::AmfEncoder::new(&d._dev, ew, eh, fps as u32, cur_rate as u32) {
                                    Ok(e) => return Ok((c, Enc::Amf(e))),
                                    Err(e) => { sh.log(format!("投屏：AMF 直接編碼無法使用（{}），改用 Media Foundation", e.message())); amf_failed = true; }
                                }
                            }
                            // NVIDIA：直接呼叫 NVENC（碼率即時生效）
                            if d.vendor == 0x10DE && !amf_failed {
                                match crate::nvenc::NvEncoder::new(&d._dev, ew, eh, fps as u32, cur_rate as u32) {
                                    Ok(e) => return Ok((c, Enc::Nv(e))),
                                    Err(e) => { sh.log(format!("投屏：NVENC 直接編碼無法使用（{}），改用 Media Foundation", e.message())); amf_failed = true; }
                                }
                            }
                            crate::mfenc::MfEncoder::new_gpu(ew, eh, fps as u32, cur_rate as u32, &d._dev, d.luid).map(|e| (c, Enc::Hw(e)))
                        })
                        .map_err(|e| e.message())
                } else if no_cursor_gpu_failed { Err("GPU 路線剛才出錯".into()) } else { Err("要把游標畫進畫面，只能在 CPU 上畫".into()) };
                let hw = match gpu_try {
                    Ok((c, e)) => {
                        let n = match &e { Enc::Hw(m) => m.name.clone(), Enc::Amf(a) => a.name.clone(), Enc::Nv(a) => a.name.clone(), Enc::Sw(_) => String::new() };
                        sh.log(format!("投屏：全程 GPU（{n}：擷取、縮放、轉色、編碼都在同一顆顯示卡上）"));
                        let gp = GPU_PRIO.load(Ordering::Relaxed);
                        sh.log(format!("投屏：顯示卡優先權 {}，執行緒優先權 {}", match gp / 10 { 5 => "即時", 4 => "高", _ => "沒設成功（一般）" }, if gp % 10 == 1 { "最高" } else { "沒設成功" }));
                        gpu = Some(c);
                        Ok(e)
                    }
                    Err(_) if enc_mode == 2 => Err(windows::core::Error::new(windows::Win32::Foundation::E_FAIL, "選了軟體編碼")),
                    Err(why) => {
                        sh.log(format!("投屏：改走 CPU 轉色（{why}）；擷取用的顯示卡：{}", d.gpu_name));
                        crate::mfenc::MfEncoder::new(ew, eh, fps as u32, cur_rate as u32).map(Enc::Hw)
                    }
                };
                match hw {
                    Ok(e) => { if let (None, Enc::Hw(m)) = (&gpu, &e) { sh.log(format!("投屏：使用硬體編碼（{}）", m.name)); } enc = Some(e); }
                    Err(err) => {
                        sh.log(format!("投屏：硬體編碼無法使用（{err}），改用軟體編碼"));
                        match Encoder::with_api_config(OpenH264API::from_source(), cfg) {
                            Ok(e) => enc = Some(Enc::Sw(e)),
                            Err(e) => { sh.log(t!("無法建立硬體編碼器 {}", e)); return; }
                        }
                    }
                }
                yuv = YUVBuffer::new(ew, eh);
                small = vec![0; ew * eh * 4];
                need_key.store(true, Ordering::SeqCst);
                sh.log(t!("延伸螢幕 {}：已開始串流（{}×{}）。在「系統設定 → 顯示器」可調整位置", name, ew, eh));
            }
            let t_cap = Instant::now();
            // 有畫面在等送出時，只等到下一個送出時間點
            let wait = if pending { interval.saturating_sub(last_enc.elapsed()).as_millis().max(1) as u32 } else { interval.as_millis() as u32 };
            let got = match &gpu {
                Some(g) => unsafe { d.grab_gpu(wait, &g.src) },
                None => unsafe { d.grab(wait, &mut full) },
            };
            let fresh = match got {
                Ok(f) => f,
                Err(_) => { dup = None; continue; } // 解析度改變、UAC 畫面等：重建
            };
            let cap_ms = t_cap.elapsed().as_secs_f64() * 1000.0;
            if fresh { have = true; pending = true; }
            let key = need_key.load(Ordering::SeqCst);
            // 畫面沒變：只在要關鍵畫格或超過靜止重送間隔時重送
            if !have || !(pending || key || last_enc.elapsed() >= idle) { continue; }
            // 不超過設定的幀率：太早到的新畫面先留著（pending），時間到再送，不要丟掉
            // 依固定時間表送（每 1/fps 秒一格），不是「離上一張夠久」：螢幕 144 Hz 時後者只能送 48 張
            let now = Instant::now();
            if !key && now + Duration::from_millis(3) < next_due { continue; }
            next_due = (next_due + interval).max(now - interval);
            let t_conv = Instant::now();
            // 畫面從畫到螢幕上，到開始轉色編碼，已經過了多久（真正的擷取延遲，不含等下一張的時間）
            let age_ms = if d.present > 0 { qpc_ms(d.present) } else { -1.0 };
            let mut tex: Option<ID3D11Texture2D> = None;
            if let Some(g) = gpu.as_mut() {
                let r = if pending || g.last().is_none() { pending = false; g.convert() } else { Ok(g.last().unwrap()) };
                match r {
                    Ok(t) => tex = Some(t),
                    Err(e) => { sh.log(format!("投屏：GPU 轉色失敗（{e}），改走 CPU")); gpu = None; enc = None; no_cursor_gpu_failed = true; continue; }
                }
            } else if pending || small.is_empty() {
                pending = false;
                downscale(&full, w, h, d.pitch, &mut small, ew, eh);
                let (cx, cy) = crate::plat::cursor();
                let (rx, ry) = ((cx - d.ox) as f64, (cy - d.oy) as f64);
                if !no_cursor && rx >= 0.0 && ry >= 0.0 && rx < w as f64 && ry < h as f64 {
                    draw_cursor(&mut small, ew, eh, (rx * ew as f64 / w as f64) as i64, (ry * eh as f64 / h as f64) as i64);
                }
                match enc { Some(Enc::Hw(_)) => crate::mfenc::bgra_to_nv12(&small, ew, eh, &mut nv12), _ => yuv.read_bgra8(BgraSliceU8::new(&small, (ew, eh))) }
            }
            let conv_ms = t_conv.elapsed().as_secs_f64() * 1000.0;
            let t_enc = Instant::now();
            let ts = now_us();
            let force = need_key.swap(false, Ordering::SeqCst);
            let (data, is_key) = match enc.as_mut().unwrap() {
                Enc::Hw(e) => {
                    if force { e.force_key(); }
                    let r = match &tex { Some(t) => e.encode_tex(t), None => e.encode(&nv12) };
                    match r {
                        Ok(Some(v)) => v,
                        Ok(None) => { stat.lock().unwrap().miss += 1; last_enc = Instant::now(); continue; }
                        Err(err) => {
                            sh.log(format!("投屏：硬體編碼出錯（{err}），重建編碼器"));
                            // GPU 路線出錯就不再試，之後走 CPU
                            if gpu.take().is_some() { no_cursor_gpu_failed = true; }
                            enc = None; continue;
                        }
                    }
                }
                Enc::Amf(e) => {
                    if force { e.force_key(); }
                    let r = match &tex { Some(t) => e.encode_tex(t), None => Err(windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), "AMF 只走 GPU 路線")) };
                    match r {
                        Ok(Some(v)) => v,
                        Ok(None) => { stat.lock().unwrap().miss += 1; last_enc = Instant::now(); continue; }
                        Err(err) => {
                            sh.log(format!("投屏：AMF 編碼出錯（{err}），改用 Media Foundation"));
                            amf_failed = true;
                            enc = None; continue;
                        }
                    }
                }
                Enc::Nv(e) => {
                    if force { e.force_key(); }
                    let r = match &tex { Some(t) => e.encode_tex(t), None => Err(windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), "NVENC 只走 GPU 路線")) };
                    match r {
                        Ok(Some(v)) => v,
                        Ok(None) => { stat.lock().unwrap().miss += 1; last_enc = Instant::now(); continue; }
                        Err(err) => {
                            sh.log(format!("投屏：NVENC 編碼出錯（{err}），改用 Media Foundation"));
                            amf_failed = true;
                            enc = None; continue;
                        }
                    }
                }
                Enc::Sw(e) => {
                    if force { e.force_intra_frame(); }
                    let Ok(bs) = e.encode(&yuv) else { need_key.store(true, Ordering::SeqCst); continue };
                    (bs.to_vec(), matches!(bs.frame_type(), FrameType::IDR | FrameType::I))
                }
            };
            last_enc = Instant::now();
            if data.is_empty() { continue; }
            frame_no = frame_no.wrapping_add(1);
            let enc_ms = t_enc.elapsed().as_secs_f64() * 1000.0;
            let len = data.len();
            // 送出排隊滿了（網路跟不上）：丟掉這張並要關鍵畫格，不要越積越慢
            if send_tx.try_send((data, frame_no, is_key, ts)).is_err() { need_key.store(true, Ordering::SeqCst); continue; }
            {
                let mut s = stat.lock().unwrap();
                s.frames += 1; s.bytes += len;
                // 送出端每張之間最長隔多久（畫面靜止時本來就不送，靜止超過 0.5 秒不算）
                let now = Instant::now();
                if let Some(l) = s.last { let g = now.duration_since(l).as_secs_f64() * 1000.0; if g < 500.0 { s.gap = s.gap.max(g); } }
                s.last = Some(now);
                // 擷取時間只算有新畫面的那次（沒變化時是在等畫面，不算成本）
                if fresh { s.cap += cap_ms; }
                if (0.0..200.0).contains(&age_ms) { s.age += age_ms; s.age_n += 1; }
                s.conv += conv_ms; s.enc += enc_ms;
            }
            // 每秒：Ping、統計
            if last_stat.elapsed() >= Duration::from_secs(1) {
                last_stat = Instant::now();
                let _ = sock.send(&header(4, 0, 0, 0, 0, now_us()));
                let mut s = stat.lock().unwrap();
                let e2e = if s.e2e_n > 0 { s.e2e_sum / s.e2e_n as f64 - s.rtt / 2.0 } else { -1.0 };
                // 自動調碼率：掉包或延遲明顯變大 → 降 30%；連續 3 秒穩定 → 升 10%（上限是用途的最高碼率）
                // 延遲基準：這條連線目前看過的最低延遲（慢慢往上放，網路變慢時基準也會跟上）
                if e2e > 0.0 { base_lat = base_lat.min(e2e) * 0.98 + e2e.min(base_lat * 1.5) * 0.02; }
                // 偶爾掉一張不是壅塞（隨機掉包靠 FEC 和關鍵畫格處理）；一秒內掉 2 張以上才降碼率
                // 遊戲模式：只有真的掉包才降碼率，延遲偶爾變大不降（畫質不被網路抖動壓低）
                let game_now = sh.lock().game;
                let congested = s.loss >= 2 || (!game_now && e2e > 0.0 && e2e > base_lat * 2.0 + 80.0);
                // 碼率上限也看解析度：每個像素 0.4 位元（720p60 約 22 Mbps、1080p60 約 50、4K30 約 100）。
                // 再高畫質幾乎看不出差別，但每張變很大，光送出一張就要十幾毫秒、把網路塞滿（720p 開 120 Mbps 時實測送一張 15～21 ms）
                let ceil = if ew > 0 { rate.min((ew as f64 * eh as f64 * fps.min(60.0) * 0.4).max(4e6)) } else { rate };
                if congested { cur_rate = (cur_rate * 0.7).max(2e6); calm = 0; }
                else { calm += 1; if calm >= 3 { cur_rate = (cur_rate * 1.1).min(ceil); calm = 0; } }
                cur_rate = cur_rate.min(ceil);
                pace_rate.store(cur_rate as u64, Ordering::Relaxed);
                // 編碼器以為每秒 fps 張，會把碼率平均分給每張；實際張數少（例如 4K 螢幕只有 30 Hz）時
                // 每張分到的太少、整體只用到一小部分碼率。照實際張數放大給編碼器的碼率（畫面在動時才算）
                if s.frames >= 10 { per_frame = (fps / s.frames as f64).clamp(1.0, 4.0); }
                let eff = cur_rate * per_frame;
                if let Some(Enc::Amf(e)) = &mut enc { e.set_rate(eff as u32); enc_rate = cur_rate; }
                if let Some(Enc::Nv(e)) = &mut enc { e.set_rate(eff as u32); enc_rate = cur_rate; }
                if let Some(Enc::Hw(e)) = &enc {
                    // 有些硬體編碼器（NVIDIA）串流中改碼率不會生效：差距大就重建編碼器
                    let far = cur_rate / enc_rate > 2.0 || enc_rate / cur_rate > 2.0;
                    if far && last_rebuild.elapsed() > Duration::from_secs(10) { enc = None; enc_rate = cur_rate; last_rebuild = Instant::now(); }
                    else { e.set_rate(eff as u32); }
                }
                let n = s.frames.max(1) as f64;
                use std::sync::atomic::Ordering::Relaxed as R;
                let line = format!("fps={} mbps={:.1} target={:.1} latency={:.0} rtt={:.0} loss={} res={}x{} age={:.1} cap={:.1} conv={:.1} enc={:.1} send={:.1} miss={} loops={} win={:.1} pin={:.1} wrap={:.1} wout={:.1} fly={}",
                    s.frames, s.bytes as f64 * 8.0 / 1e6, cur_rate / 1e6, e2e, s.rtt, s.loss, ew, eh, if s.age_n > 0 { s.age / s.age_n as f64 } else { -1.0 }, s.cap / n, s.conv / n, s.enc / n, s.send / n, s.miss, s.loops,
                    crate::mfenc::T_WAIT_IN.load(R) as f64 / 1000.0, crate::mfenc::T_PIN.load(R) as f64 / 1000.0, crate::mfenc::T_WRAP.load(R) as f64 / 1000.0, crate::mfenc::T_WAIT_OUT.load(R) as f64 / 1000.0, crate::mfenc::IN_FLIGHT.load(R));
                if s.gap > 40.0 { sh.log(format!("投屏送出最長間隔 {:.0} ms", s.gap)); }
                *s = Stat { rtt: s.rtt, last: s.last, ..Default::default() };
                drop(s);
                nstat += 1;
                if nstat % 3 == 1 { sh.log(format!("投屏統計 {name}：{line}")); }
                // 把統計也傳給看畫面的那台（靈動島顯示碼率、延遲用）
                let mut sp = header(9, 0, 0, 0, 0, now_us()).to_vec();
                sp.extend_from_slice(line.as_bytes());
                let _ = sock.send(&sp);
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

/// 分片送出，並以 3 倍碼率的速度平滑送，避免大的關鍵畫格瞬間塞爆網路。
/// 前向錯誤更正（Reed-Solomon）：每 fec::GROUP 個資料封包一組，組後面送約 25% 的同位封包（type 7）。
/// 一組裡掉的封包數不超過同位封包數，收端就能自己補回來，不用等關鍵畫格
fn send_frame(sock: &UdpSocket, data: &[u8], fno: u32, key: bool, ts: u64, rate: f64) {
    const CHUNK: usize = 1180;
    let g = crate::fec::GROUP;
    let parts: Vec<&[u8]> = data.chunks(CHUNK).collect();
    let cnt = parts.len();
    let total: usize = parts.chunks(g).map(|b| b.len() + crate::fec::parity_count(b.len())).sum();
    // 3 倍碼率的速度送完全部（含同位封包）
    let pace = (CHUNK * 8) as f64 / (rate * 3.0) * cnt as f64 / total.max(1) as f64;
    let t0 = Instant::now();
    let mut pkt = Vec::with_capacity(22 + CHUNK);
    let mut sent = 0usize;
    let send = |pkt: &[u8], sent: &mut usize| {
        let _ = sock.send(pkt);
        *sent += 1;
        let due = Duration::from_secs_f64(*sent as f64 * pace);
        if let Some(wait) = due.checked_sub(t0.elapsed()) { if wait > Duration::from_micros(200) { std::thread::sleep(wait); } }
    };
    for (b, blk) in parts.chunks(g).enumerate() {
        for (k, part) in blk.iter().enumerate() {
            pkt.clear();
            pkt.extend_from_slice(&header(1, key as u8, fno, (b * g + k) as u16, cnt as u16, ts));
            pkt.extend_from_slice(part);
            send(&pkt, &mut sent);
        }
        for (j, par) in crate::fec::encode(blk, crate::fec::parity_count(blk.len())).iter().enumerate() {
            pkt.clear();
            pkt.extend_from_slice(&header(7, key as u8, fno, ((b << 8) | j) as u16, cnt as u16, ts));
            pkt.extend_from_slice(par);
            send(&pkt, &mut sent);
        }
    }
}

/// BGRA 縮放：同尺寸直接複製；否則雙線性（最近鄰會讓文字破碎）
fn downscale(src: &[u8], w: usize, h: usize, pitch: usize, dst: &mut [u8], dw: usize, dh: usize) {
    if src.len() < pitch * h { return; }
    if dw == w && dh == h {
        for y in 0..h { dst[y * w * 4..(y + 1) * w * 4].copy_from_slice(&src[y * pitch..y * pitch + w * 4]); }
        return;
    }
    // 每個目的欄的來源位置與權重（8 位元定點）
    let xs: Vec<(usize, usize, u32)> = (0..dw).map(|x| {
        let f = ((x as f64 + 0.5) * w as f64 / dw as f64 - 0.5).max(0.0);
        let x0 = (f as usize).min(w - 1);
        (x0 * 4, (x0 + 1).min(w - 1) * 4, ((f - x0 as f64) * 256.0) as u32)
    }).collect();
    // 分 8 條執行緒，各做一段連續的列（單執行緒時 2560×1440 縮小要 20～30ms，是最大的延遲來源）
    let per = dh.div_ceil(8).max(1);
    let xs = &xs;
    std::thread::scope(|sc| {
        for (i, chunk) in dst[..dw * dh * 4].chunks_mut(per * dw * 4).enumerate() {
            sc.spawn(move || {
                for (r, out) in chunk.chunks_mut(dw * 4).enumerate() {
                    let y = i * per + r;
                    let f = ((y as f64 + 0.5) * h as f64 / dh as f64 - 0.5).max(0.0);
                    let y0 = (f as usize).min(h - 1);
                    let wy = ((f - y0 as f64) * 256.0) as u32;
                    let (r0, r1) = (&src[y0 * pitch..], &src[(y0 + 1).min(h - 1) * pitch..]);
                    for (x, &(a, b, wx)) in xs.iter().enumerate() {
                        for c in 0..4 {
                            let top = r0[a + c] as u32 * (256 - wx) + r0[b + c] as u32 * wx;
                            let bot = r1[a + c] as u32 * (256 - wx) + r1[b + c] as u32 * wx;
                            out[x * 4 + c] = ((top * (256 - wy) + bot * wy) >> 16) as u8;
                        }
                    }
                }
            });
        }
    });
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
    /// 這張顯示卡的 LUID（找同一顆卡上的硬體編碼器用）
    luid: [u8; 8],
    /// 擷取用的顯示卡名稱
    gpu_name: String,
    /// 顯示卡廠商（0x1002＝AMD、0x10DE＝NVIDIA、0x8086＝Intel）
    vendor: u32,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    stage: Option<ID3D11Texture2D>,
    w: usize,
    h: usize,
    pitch: usize,
    /// 這個螢幕在桌面座標的左上角（游標換算用）
    ox: i32,
    oy: i32,
    name: String,
    /// 最新一張畫面被畫到螢幕的時間（QPC），0＝還沒有
    present: i64,
    /// 擷取的是第二個（延伸）螢幕
    extended: bool,
}

impl Dup {
    unsafe fn new() -> windows::core::Result<Dup> {
        // 找所有顯示卡上的所有螢幕：有第二個螢幕（實體或虛擬）就擷取它＝延伸；否則擷取主螢幕＝鏡像
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut pick: Option<(IDXGIAdapter1, IDXGIOutput, DXGI_OUTPUT_DESC)> = None;
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                j += 1;
                let d = o.GetDesc()?;
                if !d.AttachedToDesktop.as_bool() { continue; }
                let primary = d.DesktopCoordinates.left == 0 && d.DesktopCoordinates.top == 0;
                // 非主螢幕優先；同類取後找到的（虛擬螢幕通常是最後加的）
                let better = match &pick { None => true, Some((_, _, p)) => !primary || (p.DesktopCoordinates.left == 0 && p.DesktopCoordinates.top == 0) };
                if better { pick = Some((a.clone(), o, d)); }
            }
        }
        let Some((adapter, out, od)) = pick else { return Err(windows::core::Error::from(DXGI_ERROR_NOT_FOUND)) };
        let (mut dev, mut ctx) = (None, None);
        // VIDEO_SUPPORT：GPU 轉色要用顯示卡的影像處理器
        D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
        let dev: ID3D11Device = dev.unwrap();
        let ctx = ctx.unwrap();
        // 硬體編碼器會在別的執行緒用這個裝置
        if let Ok(mt) = dev.cast::<ID3D11Multithread>() { let _ = mt.SetMultithreadProtected(true); }
        gpu_priority(&dev);
        let ad = adapter.GetDesc1()?;
        let gpu_name = String::from_utf16_lossy(&ad.Description).trim_end_matches('\0').to_string();
        let vendor = ad.VendorId;
        let l = ad.AdapterLuid;
        let mut luid = [0u8; 8];
        luid[..4].copy_from_slice(&l.LowPart.to_le_bytes());
        luid[4..].copy_from_slice(&l.HighPart.to_le_bytes());
        let out1: IDXGIOutput1 = out.cast()?;
        let dup = out1.DuplicateOutput(&dev)?;
        let d = dup.GetDesc();
        let r = od.DesktopCoordinates;
        let name = String::from_utf16_lossy(&od.DeviceName).trim_end_matches('\0').to_string();
        Ok(Dup { _dev: dev, luid, gpu_name, vendor, ctx, dup, stage: None, w: d.ModeDesc.Width as usize, h: d.ModeDesc.Height as usize, pitch: 0,
                 ox: r.left, oy: r.top, name, present: 0, extended: !(r.left == 0 && r.top == 0) })
    }

    /// GPU 路線：取一張新畫面，直接在顯示卡上複製到 dst；沒有新畫面回傳 false
    unsafe fn grab_gpu(&mut self, timeout_ms: u32, dst: &ID3D11Texture2D) -> windows::core::Result<bool> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        if let Err(e) = self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res) {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT { return Ok(false); }
            return Err(e);
        }
        let r = (|| {
            if info.LastPresentTime == 0 { return Ok(false); }
            self.present = info.LastPresentTime;
            let tex: ID3D11Texture2D = res.as_ref().unwrap().cast()?;
            self.ctx.CopyResource(dst, &tex);
            Ok(true)
        })();
        let _ = self.dup.ReleaseFrame();
        r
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
            if info.LastPresentTime != 0 { self.present = info.LastPresentTime; }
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

/// 串流時暫時把這個螢幕切到最接近對方比例的解析度（例如 16:9 掌機 → MacBook 的 16:10），結束時切回
struct Fit { dev: Vec<u16>, orig: windows::Win32::Graphics::Gdi::DEVMODEW }

impl Fit {
    /// 回傳 None 代表不用換（比例已經接近）或找不到合適的模式
    fn apply(name: &str, tw: f64, th: f64, log: &dyn Fn(String)) -> Option<Fit> {
        use windows::Win32::Graphics::Gdi::*;
        use windows::core::PCWSTR;
        log(format!("投屏：對方螢幕 {tw}×{th}，本機螢幕 {name}"));
        if tw <= 0.0 || th <= 0.0 { return None; }
        let want = tw / th;
        let dev: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let p = PCWSTR(dev.as_ptr());
        unsafe {
            let mut cur = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
            if !EnumDisplaySettingsW(p, ENUM_CURRENT_SETTINGS, &mut cur).as_bool() { log("投屏：讀不到目前解析度".into()); return None; }
            let (cw, ch) = (cur.dmPelsWidth as f64, cur.dmPelsHeight as f64);
            if (cw / ch - want).abs() < 0.03 { return None; }
            let landscape = cw >= ch;
            // 找比例最接近的；比例一樣時取像素最多、更新率跟現在一樣的
            let mut best: Option<(f64, f64, f64, DEVMODEW)> = None;
            let mut seen: Vec<String> = Vec::new();
            let mut i = 0u32;
            loop {
                let mut m = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
                if !EnumDisplaySettingsW(p, ENUM_DISPLAY_SETTINGS_MODE(i), &mut m).as_bool() { break; }
                i += 1;
                let (w, h) = (m.dmPelsWidth as f64, m.dmPelsHeight as f64);
                let k = format!("{}x{}", w, h);
                if !seen.contains(&k) { seen.push(k); }
                if h == 0.0 || (w >= h) != landscape || m.dmBitsPerPel != cur.dmBitsPerPel || h < 600.0 { continue; }
                // 不為了比例犧牲解析度：像素比現在少太多（例如 4K 換成 1920×1200）寧可留黑邊
                if w * h < cw * ch * 0.7 { continue; }
                let d = (w / h - want).abs();
                // 同解析度取更新率最高的（螢幕只更新 30 次，串流就不可能超過 30 張）
                let hz = m.dmDisplayFrequency as f64;
                let better = match &best {
                    None => true,
                    Some((bd, bpx, bhz, _)) => d < bd - 0.005 || ((d - bd).abs() <= 0.005 && (w * h > *bpx || (w * h == *bpx && hz > *bhz))),
                };
                if better { best = Some((d, w * h, hz, m)); }
            }
            log(format!("投屏：可用解析度 {}", seen.join(" ")));
            let (d, _, _, mut m) = best?;
            if d >= (cw / ch - want).abs() - 0.01 { log(format!("投屏：這個螢幕沒有更接近對方比例的解析度，維持 {}×{}", cw, ch)); return None; }
            m.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
            let r = ChangeDisplaySettingsExW(p, Some(&m), None, CDS_FULLSCREEN, None);
            if r != DISP_CHANGE_SUCCESSFUL { log(format!("投屏：切換解析度失敗（{}）", r.0)); return None; }
            log(format!("投屏：螢幕暫時切到 {}×{} {} Hz，配合對方的比例（串流結束會切回 {}×{} {} Hz）", m.dmPelsWidth, m.dmPelsHeight, m.dmDisplayFrequency, cw, ch, cur.dmDisplayFrequency));
            Some(Fit { dev, orig: cur })
        }
    }
}

impl Drop for Fit {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            let mut o = self.orig;
            o.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
            let _ = ChangeDisplaySettingsExW(windows::core::PCWSTR(self.dev.as_ptr()), Some(&o), None, CDS_FULLSCREEN, None);
        }
    }
}

/// 現在距離某個 QPC 時間點幾毫秒
fn qpc_ms(t: i64) -> f64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut now, mut f) = (0i64, 0i64);
    unsafe { let _ = QueryPerformanceCounter(&mut now); let _ = QueryPerformanceFrequency(&mut f); }
    if f == 0 { return -1.0; }
    (now - t) as f64 * 1000.0 / f as f64
}

/// 擷取、轉色、編碼用的顯示卡工作排在遊戲前面（跟 Sunshine 一樣）：
/// 遊戲把顯示卡吃滿時，我們的工作不用排隊等遊戲的畫面畫完
fn gpu_priority(dev: &ID3D11Device) {
    #[link(name = "gdi32")]
    extern "system" { fn D3DKMTSetProcessSchedulingPriorityClass(p: windows::Win32::Foundation::HANDLE, c: i32) -> i32; }
    unsafe {
        let me = windows::Win32::Foundation::HANDLE(-1isize as *mut std::ffi::c_void); // 目前這個程式
        // 5＝即時（要系統管理員）、4＝高
        let class = [5, 4].into_iter().find(|&c| D3DKMTSetProcessSchedulingPriorityClass(me, c) >= 0);
        let thr = dev.cast::<IDXGIDevice>().map(|d| d.SetGPUThreadPriority(7).is_ok()).unwrap_or(false);
        GPU_PRIO.store(class.unwrap_or(0) * 10 + thr as i32, Ordering::Relaxed);
    }
}
/// 顯示卡優先權設定結果（十位數：排程等級 5 即時／4 高／0 失敗；個位數：執行緒優先權是否成功）
pub static GPU_PRIO: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
