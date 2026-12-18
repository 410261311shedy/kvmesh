// Windows 硬體 H.264 編碼：Media Foundation 的硬體編碼器（AMD AMF／NVIDIA NVENC／Intel QuickSync）
// 硬體編碼器都是「非同步 MFT」：要用事件（需要輸入／有輸出）驅動。這裡包成同步介面：
// 送一張 NV12 進去，等它吐出這張的 H.264（Annex B）再回傳。開不起來時由呼叫端退回 openh264。
#![cfg(windows)]
use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Foundation::RECT;

/// 編碼時間拆解（微秒，最近一次）：等編碼器要輸入、等輸出、管線裡的張數
pub static T_WAIT_IN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static T_WAIT_OUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static T_PIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static T_WRAP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static IN_FLIGHT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub struct MfEncoder {
    mft: IMFTransform,
    ev: IMFMediaEventGenerator,
    api: Option<ICodecAPI>,
    pub name: String,
    need_input: u32,
    out: Vec<(Vec<u8>, bool)>,
    /// 已經取出的輸出張數；n - outs ＝ 還在編碼器裡的張數
    outs: i64,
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
        Self::create(w, h, fps, bps, None)
    }

    /// GPU 模式：編碼器必須在擷取畫面的同一顆顯示卡上，而且能直接吃顯示卡上的 NV12 紋理
    pub fn new_gpu(w: usize, h: usize, fps: u32, bps: u32, dev: &ID3D11Device, luid: [u8; 8]) -> windows::core::Result<MfEncoder> {
        Self::create(w, h, fps, bps, Some((dev, luid)))
    }

    fn create(w: usize, h: usize, fps: u32, bps: u32, gpu: Option<(&ID3D11Device, [u8; 8])>) -> windows::core::Result<MfEncoder> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
            let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
            let mut acts: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut n = 0u32;
            match gpu {
                // GPU 模式：請系統只列出這顆顯示卡上的編碼器（編碼器本身多半不回報自己在哪顆卡上）
                Some((_, luid)) => {
                    let mut at: Option<IMFAttributes> = None;
                    MFCreateAttributes(&mut at, 1)?;
                    let at = at.unwrap();
                    at.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid)?;
                    MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                        Some(&input), Some(&output), &at, &mut acts, &mut n)?;
                }
                None => MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                    Some(&input), Some(&output), &mut acts, &mut n)?,
            }
            if n == 0 || acts.is_null() { return Err(windows::core::Error::from(MF_E_NOT_FOUND)); }
            let list = std::slice::from_raw_parts_mut(acts, n as usize);
            // GPU 模式：挑跟擷取同一顆顯示卡的編碼器（筆電、AI001 這種內顯＋獨顯的機器會有兩個）
            // 已經依顯示卡篩過：有回報顯示卡的話再核對一次，沒回報就相信篩選結果
            let pick = match gpu {
                None => 0,
                Some((_, luid)) => list.iter().position(|a| {
                    let Some(a) = a else { return false };
                    let mut b = [0u8; 8];
                    let mut got = 0u32;
                    match a.GetBlob(&MFT_ENUM_ADAPTER_LUID, &mut b, Some(&mut got)) { Ok(()) => got == 8 && b == luid, Err(_) => true }
                }).unwrap_or(usize::MAX),
            };
            if pick == usize::MAX {
                // 記下每個編碼器回報的顯示卡，方便判斷是「卡不同」還是「編碼器沒回報」
                let desc: Vec<String> = list.iter().map(|a| {
                    let Some(a) = a else { return "?".into() };
                    let mut b = [0u8; 8];
                    let mut got = 0u32;
                    let l = if a.GetBlob(&MFT_ENUM_ADAPTER_LUID, &mut b, Some(&mut got)).is_ok() { format!("{:02x?}", &b[..got as usize]) } else { "未回報".into() };
                    let mut p = windows::core::PWSTR::null();
                    let mut len = 0u32;
                    let n = if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).is_ok() && !p.is_null() { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as *const _)); s } else { "?".into() };
                    format!("{n}@{l}")
                }).collect();
                for a in list.iter_mut() { let _ = a.take(); }
                CoTaskMemFree(Some(acts as *const _));
                let want = gpu.map(|(_, l)| format!("{:02x?}", l)).unwrap_or_default();
                return Err(windows::core::Error::new(MF_E_NOT_FOUND, format!("擷取畫面的顯示卡（{want}）上沒有硬體編碼器；編碼器：{}", desc.join("、"))));
            }
            let act = list[pick].take();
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
            if let Some((dev, _)) = gpu {
                if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                    return Err(windows::core::Error::new(MF_E_NOT_FOUND, "這個編碼器不能直接吃顯示卡上的畫面"));
                }
                let mut token = 0u32;
                let mut mgr: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
                let mgr = mgr.unwrap();
                mgr.ResetDevice(dev, token)?;
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)?;
            }
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let api: Option<ICodecAPI> = mft.cast().ok();
            if let Some(a) = &api {
                // 碼率控制要在設定畫面格式「之前」先選模式，否則有些編碼器（AMD）建好後就不能換
                let _ = a.SetValue(&CODECAPI_AVLowLatencyMode, &var_bool(true));
                let _ = a.SetValue(&CODECAPI_AVEncCommonRateControlMode, &var_u32(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32));
                let _ = a.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &var_u32(0));
                // 速度優先（0＝最快）：串流要的是每張都快，不是每張都最省位元
                let _ = a.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &var_u32(0));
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
            Ok(MfEncoder { mft, ev, api, name, need_input: 0, out: Vec::new(), outs: 0, fps: fps.max(1), n: 0 })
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
        self.outs += 1;
        self.out.push((data, key));
        Ok(())
    }

    /// 送一張顯示卡上的 NV12 紋理（GPU 模式）
    pub fn encode_tex(&mut self, tex: &ID3D11Texture2D) -> windows::core::Result<Option<(Vec<u8>, bool)>> {
        unsafe {
            let tw = std::time::Instant::now();
            let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
            if let Ok(b2) = buf.cast::<IMF2DBuffer>() { buf.SetCurrentLength(b2.GetContiguousLength()?)?; }
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            T_WRAP.store(tw.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
            self.run(s)
        }
    }

    /// 送一張 NV12（寬×高，Y 平面後接 UV 交錯），回傳編好的畫面（Annex B, 是否關鍵畫格）
    pub fn encode(&mut self, nv12: &[u8]) -> windows::core::Result<Option<(Vec<u8>, bool)>> {
        unsafe {
            let buf = MFCreateMemoryBuffer(nv12.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), p, nv12.len());
            buf.Unlock()?;
            buf.SetCurrentLength(nv12.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            self.run(s)
        }
    }

    fn run(&mut self, s: IMFSample) -> windows::core::Result<Option<(Vec<u8>, bool)>> {
        unsafe {
            // 先收掉已經在排隊的事件
            while self.pump(false)? {}
            // 等編碼器要輸入（最多 100ms，避免卡死）
            let t0 = std::time::Instant::now();
            let tin = std::time::Instant::now();
            while self.need_input == 0 {
                if !self.pump(false)? {
                    if t0.elapsed() > std::time::Duration::from_millis(100) { return Ok(self.out.pop()); }
                    std::thread::sleep(std::time::Duration::from_micros(300));
                }
            }
            T_WAIT_IN.store(tin.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
            let dur = 10_000_000i64 / self.fps as i64;
            s.SetSampleTime(self.n * dur)?;
            s.SetSampleDuration(dur)?;
            self.n += 1;
            let tp = std::time::Instant::now();
            self.mft.ProcessInput(0, &s, 0)?;
            T_PIN.store(tp.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
            self.need_input -= 1;
            // 管線：同時最多 2 張在編碼器裡。編碼一張要 20 ms 時（內顯同時在跑遊戲），
            // 不等它編完就先去擷取下一張，每秒張數才不會被編碼時間卡住。
            // 已經有 2 張在裡面才等，等到剩 1 張為止
            let t0 = std::time::Instant::now();
            while self.n - self.outs >= 2 && t0.elapsed() < std::time::Duration::from_millis(40) {
                if !self.pump(false)? { std::thread::sleep(std::time::Duration::from_micros(200)); }
            }
            // 編碼器很快的話（NVIDIA 3 ms）這張多半馬上就好：稍等一下下，不要白白晚一格送
            let t1 = std::time::Instant::now();
            while self.out.is_empty() && t1.elapsed() < std::time::Duration::from_millis(4) {
                if !self.pump(false)? { std::thread::sleep(std::time::Duration::from_micros(200)); }
            }
            while self.pump(false)? {}
            T_WAIT_OUT.store(t0.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
            IN_FLIGHT.store((self.n - self.outs).max(0) as u64, std::sync::atomic::Ordering::Relaxed);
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

/// 在顯示卡上把桌面畫面（BGRA）縮放並轉成 NV12，交給硬體編碼器；畫面全程不經過 CPU
pub struct GpuConv {
    vctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    /// 擷取時把桌面畫面複製到這裡（桌面那張在 ReleaseFrame 後就不能用）
    pub src: ID3D11Texture2D,
    inview: ID3D11VideoProcessorInputView,
    pool: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next: usize,
    last: Option<usize>,
}

impl GpuConv {
    pub fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, w: u32, h: u32, ow: u32, oh: u32) -> windows::core::Result<GpuConv> {
        unsafe {
            let vdev: ID3D11VideoDevice = dev.cast()?;
            let vctx: ID3D11VideoContext = ctx.cast()?;
            let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
            let cd = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, InputFrameRate: rate, InputWidth: w, InputHeight: h,
                OutputFrameRate: rate, OutputWidth: ow, OutputHeight: oh, Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let en = vdev.CreateVideoProcessorEnumerator(&cd)?;
            let vp = vdev.CreateVideoProcessor(&en, 0)?;
            let tex = |tw: u32, th: u32, fmt: DXGI_FORMAT, bind: u32| -> windows::core::Result<ID3D11Texture2D> {
                let d = D3D11_TEXTURE2D_DESC { Width: tw, Height: th, MipLevels: 1, ArraySize: 1, Format: fmt,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: bind, CPUAccessFlags: 0, MiscFlags: 0 };
                let mut t = None;
                dev.CreateTexture2D(&d, None, Some(&mut t))?;
                Ok(t.unwrap())
            };
            let src = tex(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32)?;
            let mut ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            ivd.Anonymous.Texture2D = D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 };
            let mut inview = None;
            vdev.CreateVideoProcessorInputView(&src, &en, &ivd, Some(&mut inview))?;
            let mut pool = Vec::new();
            // 6 張輪流：AMF 編碼器裡最多同時排 3 張還沒編完的
            for _ in 0..6 {
                let t = tex(ow, oh, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0 as u32)?;
                let mut ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
                ovd.Anonymous.Texture2D = D3D11_TEX2D_VPOV { MipSlice: 0 };
                let mut ov = None;
                vdev.CreateVideoProcessorOutputView(&t, &en, &ovd, Some(&mut ov))?;
                pool.push((t, ov.unwrap()));
            }
            // 輸入：RGB 全範圍；輸出：BT.601、16–235（跟 CPU 路線的轉色一致，Mac 端解出來顏色才對）
            let cin = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let cout = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 4 };
            vctx.VideoProcessorSetStreamColorSpace(&vp, 0, &cin);
            vctx.VideoProcessorSetOutputColorSpace(&vp, &cout);
            // 新版介面再明確指定一次：AMD 驅動會忽略上面舊的設定，自己對高畫質改用 BT.709，Mac 照 BT.601 解就偏色
            if let Ok(v1) = vctx.cast::<ID3D11VideoContext1>() {
                v1.VideoProcessorSetStreamColorSpace1(&vp, 0, windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
                v1.VideoProcessorSetOutputColorSpace1(&vp, windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601);
            }
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            let sr = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            let dr = RECT { left: 0, top: 0, right: ow as i32, bottom: oh as i32 };
            vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&sr));
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dr));
            vctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&dr));
            Ok(GpuConv { vctx, vp, src, inview: inview.unwrap(), pool, next: 0, last: None })
        }
    }

    /// 把 src 縮放轉成 NV12，回傳這張的紋理（輪流用 4 張，編碼器還在讀的那張不會被蓋掉）
    pub fn convert(&mut self) -> windows::core::Result<ID3D11Texture2D> {
        unsafe {
            let i = self.next;
            self.next = (i + 1) % self.pool.len();
            let st = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(), pInputSurface: ManuallyDrop::new(Some(self.inview.clone())), ..Default::default()
            };
            let r = self.vctx.VideoProcessorBlt(&self.vp, &self.pool[i].1, 0, std::slice::from_ref(&st));
            let _ = ManuallyDrop::into_inner(st.pInputSurface);
            r?;
            self.last = Some(i);
            Ok(self.pool[i].0.clone())
        }
    }

    /// 最近一次轉好的那張（畫面沒變、只是重送時用）
    pub fn last(&self) -> Option<ID3D11Texture2D> { self.last.map(|i| self.pool[i].0.clone()) }
}
