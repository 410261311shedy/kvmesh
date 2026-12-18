//! Mac 硬體解碼：VideoToolbox 解 H.264，輸出 RGBA 直接寫進畫面用的緩衝。
//! 輸入是 Annex-B（00 00 00 01 開頭）的一整張畫格；關鍵畫格帶 SPS/PPS，換解析度時重建解碼工作階段。
use std::ffi::c_void;

type Ref = *mut c_void;
type OSStatus = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime { value: i64, timescale: i32, flags: u32, epoch: i64 }

#[repr(C)]
struct Dims { w: i32, h: i32 }

type OutputCb = extern "C" fn(Ref, Ref, OSStatus, u32, Ref, CMTime, CMTime);

#[repr(C)]
struct CbRecord { cb: OutputCb, refcon: Ref }

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFAllocatorNull: Ref;
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(a: Ref, k: *const Ref, v: *const Ref, n: isize, kc: *const c_void, vc: *const c_void) -> Ref;
    fn CFNumberCreate(a: Ref, ty: isize, v: *const c_void) -> Ref;
    fn CFRelease(r: Ref);
    fn CFDictionaryCreateMutableCopy(a: Ref, cap: isize, d: Ref) -> Ref;
    fn CFDictionarySetValue(d: Ref, k: Ref, v: Ref);
}
#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: Ref;
    static kCVImageBufferYCbCrMatrixKey: Ref;
    static kCVImageBufferYCbCrMatrix_ITU_R_601_4: Ref;
    fn CVPixelBufferLockBaseAddress(b: Ref, f: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(b: Ref, f: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(b: Ref) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(b: Ref) -> usize;
    fn CVPixelBufferGetWidth(b: Ref) -> usize;
    fn CVPixelBufferGetHeight(b: Ref) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(b: Ref, i: usize) -> *const u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(b: Ref, i: usize) -> usize;
}
#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(a: Ref, n: usize, p: *const *const u8, s: *const usize, nal_len: i32, out: *mut Ref) -> OSStatus;
    fn CMFormatDescriptionGetExtensions(f: Ref) -> Ref;
    fn CMFormatDescriptionGetExtension(f: Ref, k: Ref) -> Ref;
    static kCMFormatDescriptionExtension_FullRangeVideo: Ref;
    fn CMFormatDescriptionGetMediaSubType(f: Ref) -> u32;
    fn CMVideoFormatDescriptionGetDimensions(f: Ref) -> Dims;
    fn CMVideoFormatDescriptionCreate(a: Ref, codec: u32, w: i32, h: i32, ext: Ref, out: *mut Ref) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(a: Ref, mem: *mut c_void, len: usize, ba: Ref, cs: *const c_void, off: usize, dlen: usize, flags: u32, out: *mut Ref) -> OSStatus;
    fn CMSampleBufferCreateReady(a: Ref, data: Ref, fmt: Ref, n: isize, nt: isize, t: *const c_void, ns: isize, sizes: *const usize, out: *mut Ref) -> OSStatus;
}
#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTDecompressionSessionCreate(a: Ref, fmt: Ref, spec: Ref, attrs: Ref, cb: *const CbRecord, out: *mut Ref) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(s: Ref, sb: Ref, flags: u32, refcon: Ref, info: *mut u32) -> OSStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(s: Ref) -> OSStatus;

    fn VTDecompressionSessionInvalidate(s: Ref);
}

const FMT_BGRA: u32 = 0x4247_5241; // 'BGRA'
const FMT_RGBA: u32 = 0x5247_4241; // 'RGBA'：直接就是畫面要的順序，不用換色序

/// 解碼回呼寫到這裡
struct Out { px: *mut Vec<eframe::egui::Color32>, w: usize, h: usize, ok: bool, rgba: bool, nv12: bool, full: bool }

/// 解碼後複製像素累計花的微秒（量測用）
pub static COPY_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

extern "C" fn on_frame(refcon: Ref, _src: Ref, status: OSStatus, _flags: u32, img: Ref, _pts: CMTime, _dur: CMTime) {
    unsafe {
        let out = &mut *(refcon as *mut Out);
        if status != 0 || img.is_null() { return; }
        let t0 = std::time::Instant::now();
        CVPixelBufferLockBaseAddress(img, 1);
        let (w, h, stride) = (CVPixelBufferGetWidth(img), CVPixelBufferGetHeight(img), CVPixelBufferGetBytesPerRow(img));
        // YUV（NV12）輸出：亮度一整面 + 色度半解析度交錯一面，原樣複製，轉色交給顯示卡
        if out.nv12 {
            let (y0, y1) = (CVPixelBufferGetBaseAddressOfPlane(img, 0), CVPixelBufferGetBaseAddressOfPlane(img, 1));
            if !y0.is_null() && !y1.is_null() {
                let (s0, s1) = (CVPixelBufferGetBytesPerRowOfPlane(img, 0), CVPixelBufferGetBytesPerRowOfPlane(img, 1));
                let (cw, ch) = ((w + 1) / 2 * 2, (h + 1) / 2);
                let total = w * h + cw * ch;
                let px = &mut *out.px;
                px.resize((total + 3) / 4, eframe::egui::Color32::BLACK);
                let dst = px.as_mut_ptr() as *mut u8;
                for y in 0..h { std::ptr::copy_nonoverlapping(y0.add(y * s0), dst.add(y * w), w); }
                let uv = dst.add(w * h);
                for y in 0..ch { std::ptr::copy_nonoverlapping(y1.add(y * s1), uv.add(y * cw), cw); }
                out.w = w; out.h = h; out.ok = true;
            }
            CVPixelBufferUnlockBaseAddress(img, 1);
            COPY_US.fetch_add(t0.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        let base = CVPixelBufferGetBaseAddress(img);
        if !base.is_null() {
            let px = &mut *out.px;
            px.resize(w * h, eframe::egui::Color32::BLACK);
            let dst = px.as_mut_ptr() as *mut u32;
            if out.rgba {
                for y in 0..h { std::ptr::copy_nonoverlapping(base.add(y * stride) as *const u32, dst.add(y * w), w); }
            } else {
            // BGRA → RGBA：交換 B 和 R（一次處理 4 個位元組）
            for y in 0..h {
                let src = base.add(y * stride) as *const u32;
                let d = dst.add(y * w);
                for x in 0..w {
                    let v = *src.add(x);
                    *d.add(x) = (v & 0xff00_ff00) | ((v & 0xff) << 16) | ((v >> 16) & 0xff);
                }
            }
            }
            out.w = w; out.h = h; out.ok = true;
        }
        CVPixelBufferUnlockBaseAddress(img, 1);
        COPY_US.fetch_add(t0.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

pub struct VtDecoder {
    /// RGBA 輸出試過不行，之後都用 BGRA
    no_rgba: bool,
    session: Ref,
    fmt: Ref,
    sps: Vec<u8>,
    pps: Vec<u8>,
    out: Box<Out>,
    avcc: Vec<u8>,
}

unsafe impl Send for VtDecoder {}

/// 切出 Annex-B 裡的每個 NAL
fn nals(data: &[u8]) -> Vec<&[u8]> {
    let mut v = Vec::new();
    let mut i = 0;
    let mut start = None;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if let Some(s) = start {
                let mut e = i;
                if e > s && data[e - 1] == 0 { e -= 1; }
                v.push(&data[s..e]);
            }
            i += 3;
            start = Some(i);
        } else { i += 1; }
    }
    if let Some(s) = start { if s < data.len() { v.push(&data[s..]); } }
    v
}

impl VtDecoder {
    /// 輸出 YUV（NV12），由顯示卡轉色（串流用，最快）
    pub fn new() -> VtDecoder { Self::with(std::env::var("KVMESH_VTRGB").is_err()) }
    /// 輸出 RGBA（測試比對畫面用）
    pub fn new_rgb() -> VtDecoder { Self::with(false) }
    fn with(nv12: bool) -> VtDecoder {
        VtDecoder { no_rgba: false, session: std::ptr::null_mut(), fmt: std::ptr::null_mut(), sps: vec![], pps: vec![], out: Box::new(Out { px: std::ptr::null_mut(), w: 0, h: 0, ok: false, rgba: !nv12, nv12, full: false }), avcc: Vec::new() }
    }
    /// 輸出的是不是 NV12（不是 RGBA）
    pub fn is_nv12(&self) -> bool { self.out.nv12 }
    /// NV12 是完整範圍（0～255）還是影像範圍（16～235）：照串流裡的標記
    pub fn is_full(&self) -> bool { self.out.full }

    fn reset(&mut self) {
        unsafe {
            if !self.session.is_null() { VTDecompressionSessionInvalidate(self.session); CFRelease(self.session); }
            if !self.fmt.is_null() { CFRelease(self.fmt); }
        }
        self.session = std::ptr::null_mut();
        self.fmt = std::ptr::null_mut();
    }

    fn open(&mut self) -> Result<(), OSStatus> {
        // 影像範圍的 NV12（'420v'）：BT.601 矩陣已在格式描述裡指定，顯示卡照同一套公式轉
        if self.out.nv12 { return self.open_fmt(0x3432_3076); }
        // 先要 RGBA；這台不支援就改 BGRA 自己換色序
        self.out.rgba = !self.no_rgba;
        if self.out.rgba && self.open_fmt(FMT_RGBA).is_ok() { return Ok(()); }
        self.out.rgba = false;
        self.open_fmt(FMT_BGRA)
    }

    fn open_fmt(&mut self, f: u32) -> Result<(), OSStatus> {
        self.reset();
        unsafe {
            let ps = [self.sps.as_ptr(), self.pps.as_ptr()];
            let sz = [self.sps.len(), self.pps.len()];
            let st = CMVideoFormatDescriptionCreateFromH264ParameterSets(std::ptr::null_mut(), 2, ps.as_ptr(), sz.as_ptr(), 4, &mut self.fmt);
            if st != 0 { return Err(st); }
            // NV12：串流標成完整範圍就要 '420f'，否則 '420v'。像素原樣輸出、範圍不轉換，著色器照這個選公式
            let mut f = f;
            if self.out.nv12 {
                let fr = CMFormatDescriptionGetExtension(self.fmt, kCMFormatDescriptionExtension_FullRangeVideo);
                self.out.full = !fr.is_null() && fr == kCFBooleanTrue;
                f = if self.out.full { 0x3432_3066 } else { 0x3432_3076 };
            }
            // 我們的編碼器沒有在串流裡標色彩矩陣：VideoToolbox 對高畫質會當 BT.709，
            // 其他解碼器（ffmpeg、openh264）當 BT.601，顏色會偏（純紅帶綠）。這裡明確指定 BT.601
            let ext = CMFormatDescriptionGetExtensions(self.fmt);
            let m = CFDictionaryCreateMutableCopy(std::ptr::null_mut(), 0, ext);
            if !m.is_null() {
                CFDictionarySetValue(m, kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_601_4);
                let Dims { w, h } = CMVideoFormatDescriptionGetDimensions(self.fmt);
                let mut f2: Ref = std::ptr::null_mut();
                if CMVideoFormatDescriptionCreate(std::ptr::null_mut(), CMFormatDescriptionGetMediaSubType(self.fmt), w, h, m, &mut f2) == 0 && !f2.is_null() {
                    CFRelease(self.fmt);
                    self.fmt = f2;
                }
                CFRelease(m);
            }
            let num = CFNumberCreate(std::ptr::null_mut(), 3, &f as *const u32 as *const c_void);
            let k = [kCVPixelBufferPixelFormatTypeKey];
            let v = [num];
            let attrs = CFDictionaryCreate(std::ptr::null_mut(), k.as_ptr(), v.as_ptr(), 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            CFRelease(num);
            let rec = CbRecord { cb: on_frame, refcon: &mut *self.out as *mut Out as Ref };
            let st = VTDecompressionSessionCreate(std::ptr::null_mut(), self.fmt, std::ptr::null_mut(), attrs, &rec, &mut self.session);
            CFRelease(attrs);
            if st != 0 { self.session = std::ptr::null_mut(); return Err(st); }
        }
        Ok(())
    }

    /// 解一張：Ok(Some(寬,高)) 有畫面；Ok(None) 還在等關鍵畫格；Err 解碼失敗（要關鍵畫格）
    pub fn decode(&mut self, data: &[u8], px: &mut Vec<eframe::egui::Color32>) -> Result<Option<(usize, usize)>, OSStatus> {
        let r = self.decode_once(data, px);
        // RGBA 解不出畫面：這台不支援，換 BGRA 重開、同一張再解一次
        if self.out.rgba && !matches!(r, Ok(Some(_))) && !self.session.is_null() {
            self.no_rgba = true;
            self.sps.clear();
            return self.decode_once(data, px);
        }
        r
    }

    fn decode_once(&mut self, data: &[u8], px: &mut Vec<eframe::egui::Color32>) -> Result<Option<(usize, usize)>, OSStatus> {
        self.avcc.clear();
        let (mut sps, mut pps) = (None, None);
        for n in nals(data) {
            if n.is_empty() { continue; }
            match n[0] & 0x1f {
                7 => sps = Some(n),
                8 => pps = Some(n),
                9 => {}
                _ => { self.avcc.extend_from_slice(&(n.len() as u32).to_be_bytes()); self.avcc.extend_from_slice(n); }
            }
        }
        if let (Some(s), Some(p)) = (sps, pps) {
            if s != self.sps.as_slice() || p != self.pps.as_slice() || self.session.is_null() {
                self.sps = s.to_vec();
                self.pps = p.to_vec();
                self.open()?;
            }
        }
        if self.session.is_null() || self.avcc.is_empty() { return Ok(None); }
        unsafe {
            let mut bb: Ref = std::ptr::null_mut();
            let len = self.avcc.len();
            let st = CMBlockBufferCreateWithMemoryBlock(std::ptr::null_mut(), self.avcc.as_mut_ptr() as *mut c_void, len, kCFAllocatorNull, std::ptr::null(), 0, len, 0, &mut bb);
            if st != 0 { return Err(st); }
            let mut sb: Ref = std::ptr::null_mut();
            let st = CMSampleBufferCreateReady(std::ptr::null_mut(), bb, self.fmt, 1, 0, std::ptr::null(), 1, &len, &mut sb);
            CFRelease(bb);
            if st != 0 { return Err(st); }
            self.out.px = px as *mut _;
            self.out.ok = false;
            let mut info = 0u32;
            // 旗標 0＝同步解碼：回呼在這個函式回傳前就跑完
            let st = VTDecompressionSessionDecodeFrame(self.session, sb, 0, std::ptr::null_mut(), &mut info);
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            CFRelease(sb);
            self.out.px = std::ptr::null_mut();
            if st != 0 {
                // 工作階段失效（例如睡眠喚醒）：下次關鍵畫格重建
                self.sps.clear();
                return Err(st);
            }
            if self.out.ok { Ok(Some((self.out.w, self.out.h))) } else { Ok(None) }
        }
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) { self.reset(); }
}
