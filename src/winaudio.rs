//! 聲音串流（送出端，Windows）：用 WASAPI loopback 擷取「正在播放的聲音」，
//! 轉成 16 位元立體聲 PCM，每 10 ms 一包（type 8）用畫面的同一個 UDP 送出。
//! 封包：標頭 frame＝序號、idx＝取樣率/100、cnt＝聲道數（固定 2），後面是 i16 交錯的樣本。
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

pub fn start(sock: UdpSocket, stop: Arc<AtomicBool>, mute: bool, log: impl Fn(String) + Send + 'static) {
    std::thread::spawn(move || {
        crate::plat::boost_thread();
        if let Err(e) = unsafe { run(&sock, &stop, mute, &log) } { log(format!("聲音串流無法使用：{}", e.message())); }
    });
}

/// 串流期間把這台的喇叭靜音（聲音只在看的那台播），結束時還原成原本的狀態。
/// loopback 擷取的是混音結果，不受喇叭靜音影響，所以傳過去的聲音照樣有。
struct MuteGuard(Option<(windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume, bool)>);
impl Drop for MuteGuard {
    fn drop(&mut self) {
        if let Some((v, was)) = self.0.take() { unsafe { let _ = v.SetMute(was, std::ptr::null()); } }
    }
}

unsafe fn run(sock: &UdpSocket, stop: &AtomicBool, mute: bool, log: &dyn Fn(String)) -> windows::core::Result<()> {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let _guard = MuteGuard(if mute {
        match dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
            Ok(v) => {
                let was = v.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                let _ = v.SetMute(true, std::ptr::null());
                log("聲音：這台的喇叭先靜音，聲音只在看畫面的那台播（結束會還原）".into());
                Some((v, was))
            }
            Err(_) => None,
        }
    } else { None });
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let fmt = client.GetMixFormat()?;
    let (rate, ch, bits) = ((*fmt).nSamplesPerSec, (*fmt).nChannels as usize, (*fmt).wBitsPerSample);
    // 混音格式幾乎都是 32 位元浮點；16 位元整數也處理
    let float = bits == 32;
    // 20 ms 的緩衝
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 200_000, 0, fmt, None)?;
    let cap: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    let per = (rate / 100) as usize; // 10 ms 的樣本數
    let mut pcm: Vec<i16> = Vec::with_capacity(per * 4);
    let mut seq = 0u32;
    let t0 = Instant::now();
    let mut pkt = Vec::with_capacity(20 + per * 4);
    let mut last_data = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(3));
        loop {
            let n = cap.GetNextPacketSize()?;
            if n == 0 { break; }
            let mut p: *mut u8 = std::ptr::null_mut();
            let (mut frames, mut flags) = (0u32, 0u32);
            cap.GetBuffer(&mut p, &mut frames, &mut flags, None, None)?;
            let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            for i in 0..frames as usize {
                for c in 0..2 {
                    let cc = c.min(ch - 1);
                    let v = if silent || p.is_null() { 0 } else if float {
                        (*(p as *const f32).add(i * ch + cc) * 32767.0).clamp(-32768.0, 32767.0) as i16
                    } else { *(p as *const i16).add(i * ch + cc) };
                    pcm.push(v);
                }
            }
            cap.ReleaseBuffer(frames)?;
            last_data = Instant::now();
        }
        // 沒有聲音在播放時 loopback 不給資料：不送（Mac 端緩衝自己會補靜音）
        let _ = last_data;
        while pcm.len() >= per * 2 {
            pkt.clear();
            pkt.extend_from_slice(b"KV");
            pkt.push(8);
            pkt.push(0);
            pkt.extend_from_slice(&seq.to_le_bytes());
            pkt.extend_from_slice(&((rate / 100) as u16).to_le_bytes());
            pkt.extend_from_slice(&2u16.to_le_bytes());
            pkt.extend_from_slice(&(t0.elapsed().as_micros() as u64).to_le_bytes());
            for s in pcm.drain(..per * 2) { pkt.extend_from_slice(&s.to_le_bytes()); }
            let _ = sock.send(&pkt);
            seq = seq.wrapping_add(1);
        }
    }
    let _ = client.Stop();
    Ok(())
}
