// Windows 內建的 H.264 解碼器（Media Foundation），比軟體 openh264 快很多，且開啟低延遲模式。
// 輸出 I420，再用多執行緒轉成 RGBA。
#![cfg(windows)]
use std::mem::ManuallyDrop;
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

/// 最近一次：送進解碼器、取出畫面、轉 RGBA 各花多少微秒（除錯用）
pub static T_IN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static T_OUT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static T_CONV: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub struct MfDecoder {
    mft: IMFTransform,
    out_size: u32,
    w: usize,
    h: usize,
    stride: usize,
    provides: bool,
}

// I420（也叫 IYUV）
const I420: GUID = GUID::from_u128(0x30323449_0000_0010_8000_00aa00389b71);

impl MfDecoder {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            if let Ok(a) = mft.GetAttributes() { let _ = a.SetUINT32(&MF_LOW_LATENCY, 1); }
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            mft.SetInputType(0, &t, 0)?;
            let mut d = MfDecoder { mft, out_size: 0, w: 0, h: 0, stride: 0, provides: false };
            d.set_output()?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    unsafe fn set_output(&mut self) -> windows::core::Result<()> {
        let mut i = 0;
        loop {
            let t = self.mft.GetOutputAvailableType(0, i)?;
            if t.GetGUID(&MF_MT_SUBTYPE)? == I420 {
                self.mft.SetOutputType(0, &t, 0)?;
                let fs = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                self.w = (fs >> 32) as usize;
                self.h = (fs & 0xffff_ffff) as usize;
                self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32 as isize).unwrap_or(0).unsigned_abs();
                if self.stride == 0 { self.stride = self.w; }
                let info = self.mft.GetOutputStreamInfo(0)?;
                self.out_size = info.cbSize;
                self.provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
                return Ok(());
            }
            i += 1;
        }
    }

    /// 送進一張 Annex B 畫面，若有新畫面就轉成 RGBA 寫進 out，回傳 (寬, 高)
    pub fn decode(&mut self, data: &[u8], out: &mut Vec<eframe::egui::Color32>) -> windows::core::Result<Option<(usize, usize)>> {
        unsafe {
            let buf = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buf.Unlock()?;
            buf.SetCurrentLength(data.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            let t0 = std::time::Instant::now();
            self.mft.ProcessInput(0, &s, 0)?;
            T_IN.store(t0.elapsed().as_micros() as u32, std::sync::atomic::Ordering::Relaxed);
            let t1 = std::time::Instant::now();
            let mut got = None;
            loop {
                let sample = if self.provides { None } else {
                    let b = MFCreateMemoryBuffer(self.out_size.max((self.stride * self.h * 3 / 2) as u32))?;
                    let s = MFCreateSample()?;
                    s.AddBuffer(&b)?;
                    Some(s)
                };
                let mut ob = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
                let mut status = 0u32;
                let r = self.mft.ProcessOutput(0, &mut ob, &mut status);
                let sample = ManuallyDrop::take(&mut ob[0].pSample);
                let _ = ManuallyDrop::take(&mut ob[0].pEvents);
                match r {
                    Ok(()) => {
                        if let Some(s) = sample {
                            let b = s.ConvertToContiguousBuffer()?;
                            let mut p = std::ptr::null_mut();
                            let mut len = 0u32;
                            b.Lock(&mut p, None, Some(&mut len))?;
                            let src = std::slice::from_raw_parts(p, len as usize);
                            // 解碼器的高度會對齊到 16：用緩衝區大小推回實際的平面高度
                            let ah = (len as usize * 2 / 3) / self.stride.max(1);
                            T_OUT.store(t1.elapsed().as_micros() as u32, std::sync::atomic::Ordering::Relaxed);
                            let t2 = std::time::Instant::now();
                            i420_to_rgba(src, self.w, self.h, self.stride, ah.max(self.h), out);
                            T_CONV.store(t2.elapsed().as_micros() as u32, std::sync::atomic::Ordering::Relaxed);
                            b.Unlock()?;
                            got = Some((self.w, self.h));
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => { self.set_output()?; }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(got)
        }
    }
}

/// I420 → RGBA（BT.709 有限範圍），分 4 條執行緒
pub fn i420_to_rgba(src: &[u8], w: usize, h: usize, stride: usize, ah: usize, out: &mut Vec<eframe::egui::Color32>) {
    out.resize(w * h, eframe::egui::Color32::BLACK);
    let ysz = stride * ah;
    let cs = stride / 2;
    let (yp, rest) = src.split_at(ysz.min(src.len()));
    let (up, vp) = rest.split_at((cs * ah / 2).min(rest.len()));
    let bytes = unsafe { std::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut u8, out.len() * 4) };
    let rows_per = ((h + 7) / 8) * 2; // 偶數列
    std::thread::scope(|sc| {
        for (ci, chunk) in bytes.chunks_mut(rows_per * w * 4).enumerate() {
            let y0 = ci * rows_per;
            sc.spawn(move || {
                let rows = chunk.len() / (w * 4);
                for r in 0..rows {
                    let y = y0 + r;
                    let yrow = &yp[y * stride..];
                    let urow = &up[(y / 2) * cs..];
                    let vrow = &vp[(y / 2) * cs..];
                    let o = &mut chunk[r * w * 4..(r + 1) * w * 4];
                    for x in 0..w {
                        let c = (yrow[x] as i32 - 16) * 298;
                        let d = urow[x / 2] as i32 - 128;
                        let e = vrow[x / 2] as i32 - 128;
                        let px = &mut o[x * 4..x * 4 + 4];
                        px[0] = ((c + 459 * e + 128) >> 8).clamp(0, 255) as u8;
                        px[1] = ((c - 55 * d - 136 * e + 128) >> 8).clamp(0, 255) as u8;
                        px[2] = ((c + 541 * d + 128) >> 8).clamp(0, 255) as u8;
                        px[3] = 255;
                    }
                }
            });
        }
    });
}

