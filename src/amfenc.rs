//! AMD 硬體編碼：直接呼叫 AMF（amfrt64.dll，隨 AMD 驅動安裝），不經過 Media Foundation。
//! 好處：編碼器裡可以同時排好幾張（MF 一次只收一張，Ally 因此卡在約 50 fps）、
//! 碼率即時生效、可以用超低延遲模式。
//! 介面依 AMD AMF SDK 公開標頭（MIT）的 C 版 vtable 排列呼叫。
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{s, Interface};

type Res = i32;
const AMF_OK: Res = 0;
const AMF_REPEAT: Res = 24;
const AMF_INPUT_FULL: Res = 25;
const AMF_NEED_MORE_INPUT: Res = 44;
const AMF_FULL_VERSION: u64 = (1u64 << 48) | (5u64 << 32) | (3u64 << 16);
const AMF_DX11_0: i32 = 110;
const AMF_SURFACE_NV12: i32 = 1;

// 變數型別
const V_BOOL: i32 = 1;
const V_INT64: i32 = 2;
const V_SIZE: i32 = 5;
const V_RATE: i32 = 7;

// 編碼設定的值
const USAGE_ULTRA_LOW_LATENCY: i64 = 1;
const QUALITY_SPEED: i64 = 1;
const RC_CBR: i64 = 1;
const PICTURE_TYPE_IDR: i64 = 2;
const PROFILE_HIGH: i64 = 100;
const OUTPUT_IDR: i64 = 0;

/// AMFVariantStruct：型別＋16 位元組的聯合
#[repr(C)]
#[derive(Clone, Copy)]
struct Variant { ty: i32, _pad: i32, v: [u64; 2] }
fn vbool(b: bool) -> Variant { Variant { ty: V_BOOL, _pad: 0, v: [b as u64, 0] } }
fn vi64(x: i64) -> Variant { Variant { ty: V_INT64, _pad: 0, v: [x as u64, 0] } }
fn vsize(w: i32, h: i32) -> Variant { Variant { ty: V_SIZE, _pad: 0, v: [(w as u32 as u64) | ((h as u32 as u64) << 32), 0] } }
fn vrate(n: u32, d: u32) -> Variant { Variant { ty: V_RATE, _pad: 0, v: [(n as u64) | ((d as u64) << 32), 0] } }

/// AMF 物件：第一個欄位是 vtable 指標；用 slot 編號取函式
#[repr(C)]
struct Obj { vtbl: *const *const c_void }
unsafe fn slot<F: Copy>(o: *mut Obj, i: usize) -> F { std::mem::transmute_copy(&*(*o).vtbl.add(i)) }

// 共用 slot（AMFInterface / AMFPropertyStorage）
const S_RELEASE: usize = 1;
const S_SET_PROPERTY: usize = 3;
const S_GET_PROPERTY: usize = 4;
// AMFFactory
const F_CREATE_CONTEXT: usize = 0;
const F_CREATE_COMPONENT: usize = 1;
// AMFContext
const C_TERMINATE: usize = 13;
const C_INIT_DX11: usize = 18;
const C_SURFACE_FROM_DX11: usize = 49;
// AMFComponent
const E_INIT: usize = 17;
const E_TERMINATE: usize = 19;
const E_SUBMIT: usize = 22;
const E_QUERY: usize = 23;
// AMFBuffer
const B_GET_SIZE: usize = 24;
const B_GET_NATIVE: usize = 25;

type FnRelease = unsafe extern "system" fn(*mut Obj) -> i64;
type FnSetProp = unsafe extern "system" fn(*mut Obj, PCWSTR, Variant) -> Res;
type FnGetProp = unsafe extern "system" fn(*mut Obj, PCWSTR, *mut Variant) -> Res;

unsafe fn release(o: *mut Obj) { if !o.is_null() { let f: FnRelease = slot(o, S_RELEASE); f(o); } }
unsafe fn set(o: *mut Obj, name: PCWSTR, v: Variant) -> Res { let f: FnSetProp = slot(o, S_SET_PROPERTY); f(o, name, v) }

/// 編碼時間拆解（給統計用）
pub static IN_FLIGHT: AtomicU64 = AtomicU64::new(0);

pub struct AmfEncoder {
    ctx: *mut Obj,
    enc: *mut Obj,
    pub name: String,
    n_in: u64,
    n_out: u64,
    key_next: bool,
    out: Vec<(Vec<u8>, bool)>,
    /// 送進編碼器但還沒編完的紋理：編完前不能放掉
    held: std::collections::VecDeque<(*mut Obj, ID3D11Texture2D)>,
}

unsafe impl Send for AmfEncoder {}

fn err(m: &str) -> windows::core::Error { windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), m) }

impl AmfEncoder {
    /// dev：擷取畫面用的同一個 D3D11 裝置（必須是 AMD 顯示卡）
    pub fn new(dev: &ID3D11Device, w: usize, h: usize, fps: u32, bps: u32) -> windows::core::Result<AmfEncoder> {
        unsafe {
            let lib: HMODULE = LoadLibraryW(w!("amfrt64.dll")).map_err(|_| err("找不到 amfrt64.dll（不是 AMD 顯示卡或驅動太舊）"))?;
            let init = GetProcAddress(lib, s!("AMFInit")).ok_or_else(|| err("amfrt64.dll 沒有 AMFInit"))?;
            let init: unsafe extern "C" fn(u64, *mut *mut Obj) -> Res = std::mem::transmute(init);
            let mut factory: *mut Obj = std::ptr::null_mut();
            let r = init(AMF_FULL_VERSION, &mut factory);
            if r != AMF_OK || factory.is_null() { return Err(err(&format!("AMFInit 失敗（{r}）"))); }
            let mut ctx: *mut Obj = std::ptr::null_mut();
            let f: unsafe extern "system" fn(*mut Obj, *mut *mut Obj) -> Res = slot(factory, F_CREATE_CONTEXT);
            let r = f(factory, &mut ctx);
            if r != AMF_OK { return Err(err(&format!("AMF 建立 context 失敗（{r}）"))); }
            let f: unsafe extern "system" fn(*mut Obj, *mut c_void, i32) -> Res = slot(ctx, C_INIT_DX11);
            let r = f(ctx, dev.as_raw(), AMF_DX11_0);
            if r != AMF_OK { release(ctx); return Err(err(&format!("AMF 接上 D3D11 失敗（{r}）"))); }
            let mut enc: *mut Obj = std::ptr::null_mut();
            let f: unsafe extern "system" fn(*mut Obj, *mut Obj, PCWSTR, *mut *mut Obj) -> Res = slot(factory, F_CREATE_COMPONENT);
            let r = f(factory, ctx, w!("AMFVideoEncoderVCE_AVC"), &mut enc);
            if r != AMF_OK || enc.is_null() { release(ctx); return Err(err(&format!("AMF 建立 H.264 編碼器失敗（{r}）"))); }
            // 用途要最先設：它決定其他設定的預設值
            set(enc, w!("Usage"), vi64(USAGE_ULTRA_LOW_LATENCY));
            set(enc, w!("Profile"), vi64(PROFILE_HIGH));
            set(enc, w!("QualityPreset"), vi64(QUALITY_SPEED));
            set(enc, w!("LowLatencyInternal"), vbool(true));
            set(enc, w!("FrameSize"), vsize(w as i32, h as i32));
            set(enc, w!("FrameRate"), vrate(fps, 1));
            set(enc, w!("BPicturesPattern"), vi64(0));
            set(enc, w!("MaxNumRefFrames"), vi64(1));
            set(enc, w!("RateControlMethod"), vi64(RC_CBR));
            set(enc, w!("TargetBitrate"), vi64(bps as i64));
            set(enc, w!("PeakBitrate"), vi64(bps as i64 * 3 / 2));
            // 一張畫格的量：關鍵畫格不會一次塞爆網路
            set(enc, w!("VBVBufferSize"), vi64((bps / fps.max(1)) as i64 * 2));
            set(enc, w!("FillerDataEnable"), vbool(false));
            set(enc, w!("EnforceHRD"), vbool(false));
            set(enc, w!("IDRPeriod"), vi64(fps as i64 * 10));
            set(enc, w!("HeaderInsertionSpacing"), vi64(fps as i64 * 10));
            set(enc, w!("RateControlPreanalysisEnable"), vi64(0));
            let f: unsafe extern "system" fn(*mut Obj, i32, i32, i32) -> Res = slot(enc, E_INIT);
            let r = f(enc, AMF_SURFACE_NV12, w as i32, h as i32);
            if r != AMF_OK { release(enc); release(ctx); return Err(err(&format!("AMF 編碼器初始化失敗（{r}）"))); }
            Ok(AmfEncoder { ctx, enc, name: "AMD AMF（直接）".into(), n_in: 0, n_out: 0, key_next: true, out: Vec::new(), held: Default::default() })
        }
    }

    /// 即時改碼率（AMF 編碼中改就生效）
    pub fn set_rate(&mut self, bps: u32) {
        unsafe {
            set(self.enc, w!("TargetBitrate"), vi64(bps as i64));
            set(self.enc, w!("PeakBitrate"), vi64(bps as i64 * 3 / 2));
        }
    }

    pub fn force_key(&mut self) { self.key_next = true; }

    /// 收編好的輸出（不等）
    unsafe fn drain(&mut self) -> windows::core::Result<()> {
        loop {
            let mut data: *mut Obj = std::ptr::null_mut();
            let f: unsafe extern "system" fn(*mut Obj, *mut *mut Obj) -> Res = slot(self.enc, E_QUERY);
            let r = f(self.enc, &mut data);
            if data.is_null() {
                if r == AMF_OK || r == AMF_REPEAT || r == AMF_NEED_MORE_INPUT { return Ok(()); }
                return Err(err(&format!("AMF 取輸出失敗（{r}）")));
            }
            // 編碼器輸出就是 AMFBuffer（單一繼承：同一個物件、AMFBuffer 的 vtable）
            let gs: unsafe extern "system" fn(*mut Obj) -> usize = slot(data, B_GET_SIZE);
            let gn: unsafe extern "system" fn(*mut Obj) -> *const u8 = slot(data, B_GET_NATIVE);
            let (n, p) = (gs(data), gn(data));
            let bytes = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, n).to_vec() };
            let mut v = Variant { ty: 0, _pad: 0, v: [0, 0] };
            let gp: FnGetProp = slot(data, S_GET_PROPERTY);
            let key = gp(data, w!("OutputDataType"), &mut v) == AMF_OK && v.v[0] as i64 == OUTPUT_IDR;
            release(data);
            self.n_out += 1;
            // 最舊的那張紋理編完了，可以放掉
            if let Some((s, _t)) = self.held.pop_front() { release(s); }
            self.out.push((bytes, key));
        }
    }

    /// 送一張顯示卡上的 NV12 紋理；回傳目前編好的（可能是前一張：編碼器裡同時有好幾張）
    pub fn encode_tex(&mut self, tex: &ID3D11Texture2D) -> windows::core::Result<Option<(Vec<u8>, bool)>> {
        unsafe {
            let mut surf: *mut Obj = std::ptr::null_mut();
            let f: unsafe extern "system" fn(*mut Obj, *mut c_void, *mut *mut Obj, *mut c_void) -> Res = slot(self.ctx, C_SURFACE_FROM_DX11);
            let r = f(self.ctx, tex.as_raw(), &mut surf, std::ptr::null_mut());
            if r != AMF_OK || surf.is_null() { return Err(err(&format!("AMF 包裝紋理失敗（{r}）"))); }
            if self.key_next {
                set(surf, w!("ForcePictureType"), vi64(PICTURE_TYPE_IDR));
                set(surf, w!("InsertSPS"), vbool(true));
                set(surf, w!("InsertPPS"), vbool(true));
                self.key_next = false;
            }
            let submit: unsafe extern "system" fn(*mut Obj, *mut Obj) -> Res = slot(self.enc, E_SUBMIT);
            let t0 = std::time::Instant::now();
            loop {
                let r = submit(self.enc, surf);
                if r == AMF_OK || r == AMF_NEED_MORE_INPUT { break; }
                if r != AMF_INPUT_FULL { release(surf); return Err(err(&format!("AMF 送入失敗（{r}）"))); }
                // 編碼器滿了：先收輸出騰位置
                self.drain()?;
                if t0.elapsed() > std::time::Duration::from_millis(50) { release(surf); return Ok(self.take()); }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            self.n_in += 1;
            self.held.push_back((surf, tex.clone()));
            // 同時最多 3 張在編碼器裡；多了就等最舊的編完
            let t1 = std::time::Instant::now();
            while self.n_in - self.n_out >= 3 && t1.elapsed() < std::time::Duration::from_millis(40) {
                self.drain()?;
                if self.n_in - self.n_out >= 3 { std::thread::sleep(std::time::Duration::from_micros(200)); }
            }
            // 編碼器快的話這張馬上就好：稍等一下，不要白白晚一格送
            let t2 = std::time::Instant::now();
            loop {
                self.drain()?;
                if !self.out.is_empty() || t2.elapsed() > std::time::Duration::from_millis(3) { break; }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            IN_FLIGHT.store(self.n_in - self.n_out, Ordering::Relaxed);
            Ok(self.take())
        }
    }

    fn take(&mut self) -> Option<(Vec<u8>, bool)> {
        if self.out.is_empty() { return None; }
        let mut data = Vec::new();
        let mut key = false;
        for (d, k) in self.out.drain(..) { data.extend_from_slice(&d); key |= k; }
        Some((data, key))
    }
}

impl Drop for AmfEncoder {
    fn drop(&mut self) {
        unsafe {
            for (s, _) in self.held.drain(..) { release(s); }
            let t: unsafe extern "system" fn(*mut Obj) -> Res = slot(self.enc, E_TERMINATE);
            t(self.enc);
            release(self.enc);
            let t: unsafe extern "system" fn(*mut Obj) -> Res = slot(self.ctx, C_TERMINATE);
            t(self.ctx);
            release(self.ctx);
        }
    }
}
