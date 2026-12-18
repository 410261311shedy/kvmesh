// Windows 硬體 H.264 編碼：Media Foundation 的硬體編碼器（AMD AMF／NVIDIA NVENC／Intel QuickSync）
// 硬體編碼器都是「非同步 MFT」：要用事件（需要輸入／有輸出）驅動。這裡包成同步介面：
// 送一張 NV12 進去，等它吐出這張的 H.264（Annex B）再回傳。開不起來時由呼叫端退回 openh264。
#![cfg(windows)]
use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::*;

pub struct MfEncoder {
    mft: IMFTransform,
    ev: IMFMediaEventGenerator,
    api: Option<ICodecAPI>,
    pub name: String,
    need_input: u32,
    out: Vec<(Vec<u8>, bool)>,
    fps: u32,
    n: i64,
}

fn var_u32(v: u32) -> VARIANT {
    let mut x = VARIANT::default();
    unsafe {
        let inner = &mut *x.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = v;
    }
    x
}

fn var_bool(v: bool) -> VARIANT {
    let mut x = VARIANT::default();
    unsafe {
        let inner = &mut *x.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = windows::Win32::Foundation::VARIANT_BOOL(if v { -1 } else { 0 });
    }
    x
}

impl MfEncoder {
    pub fn new(w: usize, h: usize, fps: u32, bps: u32) -> windows::core::Result<MfEncoder> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
            let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
            let mut acts: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut n = 0u32;
            MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input), Some(&output), &mut acts, &mut n)?;
            if n == 0 || acts.is_null() { return Err(windows::core::Error::from(MF_E_NOT_FOUND)); }
            let list = std::slice::from_raw_parts_mut(acts, n as usize);
            let act = list[0].take();
            for a in list.iter_mut() { let _ = a.take(); }
            CoTaskMemFree(Some(acts as *const _));
            let act = act.ok_or_else(|| windows::core::Error::from(MF_E_NOT_FOUND))?;
            let mut name = String::from("硬體編碼器");
            {
                let mut p = windows::core::PWSTR::null();
                let mut len = 0u32;
                if act.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).is_ok() && !p.is_null() {
                    name = p.to_string().unwrap_or(name);
                    CoTaskMemFree(Some(p.0 as *const _));
                }
            }
            let mft: IMFTransform = act.ActivateObject()?;
            let attrs = mft.GetAttributes()?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let api: Option<ICodecAPI> = mft.cast().ok();
            if let Some(a) = &api {
                // 碼率控制要在設定畫面格式「之前」先選模式，否則有些編碼器（AMD）建好後就不能換
                let _ = a.SetValue(&CODECAPI_AVLowLatencyMode, &var_bool(true));
                let _ = a.SetValue(&CODECAPI_AVEncCommonRateControlMode, &var_u32(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32));
                let _ = a.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &var_u32(0));
            }
            let size = ((w as u64) << 32) | h as u64;
            let rate = ((fps as u64) << 32) | 1;
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bps)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            // Baseline：Mac 端的 openh264 解碼器最穩
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
            mft.SetOutputType(0, &out, 0)?;
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            inp.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &inp, 0)?;
            // 格式設好之後再設碼率與 GOP（設格式會把這些重設掉）
            if let Some(a) = &api {
                let _ = a.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(bps));
                let _ = a.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &var_u32(bps * 3 / 2));
                let _ = a.SetValue(&CODECAPI_AVEncMPVGOPSize, &var_u32(fps * 10));
            }
            let ev: IMFMediaEventGenerator = mft.cast()?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(MfEncoder { mft, ev, api, name, need_input: 0, out: Vec::new(), fps: fps.max(1), n: 0 })
        }
    }

    /// 串流中改碼率（網路變差時降、穩定時升）
    pub fn set_rate(&self, bps: u32) {
        if let Some(a) = &self.api { unsafe {
            let _ = a.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(bps));
            let _ = a.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &var_u32(bps * 3 / 2));
        } }
    }

    pub fn force_key(&self) {
        if let Some(a) = &self.api { unsafe { let _ = a.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var_u32(1)); } }
    }

    /// 處理一個事件；wait=false 時沒有事件就回傳 false
    unsafe fn pump(&mut self, wait: bool) -> windows::core::Result<bool> {
        let flags = if wait { MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0) } else { MF_EVENT_FLAG_NO_WAIT };
        let e = match self.ev.GetEvent(flags) {
            Ok(e) => e,
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(false),
            Err(e) => return Err(e),
        };
        let t = e.GetType()?;
        if t == METransformNeedInput.0 as u32 { self.need_input += 1; }
        else if t == METransformHaveOutput.0 as u32 { self.pull()?; }
        Ok(true)
    }

    unsafe fn pull(&mut self) -> windows::core::Result<()> {
        let info = self.mft.GetOutputStreamInfo(0)?;
        let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
        let sample = if provides { None } else {
            let b = MFCreateMemoryBuffer(info.cbSize.max(1 << 20))?;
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
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // 編碼器要求重新設定輸出格式：沿用第一個可用格式
                let t = self.mft.GetOutputAvailableType(0, 0)?;
                self.mft.SetOutputType(0, &t, 0)?;
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        let Some(s) = sample else { return Ok(()) };
        let key = s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        let b = s.ConvertToContiguousBuffer()?;
        let mut p = std::ptr::null_mut();
        let mut len = 0u32;
        b.Lock(&mut p, None, Some(&mut len))?;
        let data = std::slice::from_raw_parts(p, len as usize).to_vec();
        b.Unlock()?;
        self.out.push((data, key));
        Ok(())
    }

    /// 送一張 NV12（寬×高，Y 平面後接 UV 交錯），回傳編好的畫面（Annex B, 是否關鍵畫格）
    pub fn encode(&mut self, nv12: &[u8]) -> windows::core::Result<Option<(Vec<u8>, bool)>> {
        unsafe {
            // 先收掉已經在排隊的事件
            while self.pump(false)? {}
            // 等編碼器要輸入（最多 100ms，避免卡死）
            let t0 = std::time::Instant::now();
            while self.need_input == 0 {
                if !self.pump(false)? {
                    if t0.elapsed() > std::time::Duration::from_millis(100) { return Ok(self.out.pop()); }
                    std::thread::sleep(std::time::Duration::from_micros(300));
                }
            }
            let buf = MFCreateMemoryBuffer(nv12.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), p, nv12.len());
            buf.Unlock()?;
            buf.SetCurrentLength(nv12.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            let dur = 10_000_000i64 / self.fps as i64;
            s.SetSampleTime(self.n * dur)?;
            s.SetSampleDuration(dur)?;
            self.n += 1;
            self.mft.ProcessInput(0, &s, 0)?;
            self.need_input -= 1;
            // 等這張的輸出（硬體低延遲模式通常 1～5ms）
            let t0 = std::time::Instant::now();
            while self.out.is_empty() && t0.elapsed() < std::time::Duration::from_millis(40) {
                if !self.pump(false)? { std::thread::sleep(std::time::Duration::from_micros(300)); }
            }
            if self.out.is_empty() { return Ok(None); }
            // 一次可能有多張：合併送出，關鍵畫格旗標取任一
            let mut data = Vec::new();
            let mut key = false;
            for (d, k) in self.out.drain(..) { data.extend_from_slice(&d); key |= k; }
            Ok(Some((data, key)))
        }
    }
}

/// BGRA（已縮放好的 w×h）→ NV12（BT.601 有限範圍，跟 openh264 的轉換一致），分 8 條執行緒
pub fn bgra_to_nv12(src: &[u8], w: usize, h: usize, dst: &mut Vec<u8>) {
    dst.resize(w * h * 3 / 2, 0);
    let (yp, uv) = dst.split_at_mut(w * h);
    // 每條執行緒負責連續的 per 組「兩列 Y＋一列 UV」
    let per = (h / 2).div_ceil(8).max(1);
    std::thread::scope(|sc| {
        for (i, (yc, uc)) in yp.chunks_mut(per * 2 * w).zip(uv.chunks_mut(per * w)).enumerate() {
            sc.spawn(move || {
                let y0 = i * per * 2;
                for (r, yo) in yc.chunks_mut(w).enumerate() {
                    let row = &src[(y0 + r) * w * 4..(y0 + r + 1) * w * 4];
                    for x in 0..w {
                        let (b, g, rr) = (row[x * 4] as i32, row[x * 4 + 1] as i32, row[x * 4 + 2] as i32);
                        yo[x] = (((66 * rr + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                    }
                }
                for (r, uo) in uc.chunks_mut(w).enumerate() {
                    let y = y0 + r * 2;
                    let r0 = &src[y * w * 4..];
                    let r1 = &src[(y + 1).min(h - 1) * w * 4..];
                    for x in (0..w).step_by(2) {
                        let mut s = [0i32; 3];
                        for row in [r0, r1] {
                            for dx in 0..2 {
                                let k = (x + dx).min(w - 1) * 4;
                                s[0] += row[k] as i32; s[1] += row[k + 1] as i32; s[2] += row[k + 2] as i32;
                            }
                        }
                        let (b, g, rr) = (s[0] / 4, s[1] / 4, s[2] / 4);
                        uo[x] = (((-38 * rr - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
                        uo[x + 1] = (((112 * rr - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
                    }
                }
            });
        }
    });
}
