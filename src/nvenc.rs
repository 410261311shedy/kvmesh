//! NVIDIA 硬體編碼：直接呼叫 NVENC（nvEncodeAPI64.dll，隨 NVIDIA 驅動安裝），不經過 Media Foundation。
//! 好處：碼率即時生效（MF 版的 NVIDIA 編碼器會忽略串流中改碼率）、超低延遲調校、
//! 輸入直接用顯示卡上的 NV12 紋理。
//! 結構欄位位置見 nvenc_abi.rs（由官方標頭算出）。
use crate::nvenc_abi::*;
use std::collections::HashMap;
use std::ffi::c_void;
use windows::core::{s, w, Interface};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// 8 位元組對齊的結構緩衝區，依位置讀寫欄位
struct Buf(Vec<u64>);
impl Buf {
    fn new(size: usize, version: u32) -> Buf { let mut b = Buf(vec![0; size.div_ceil(8)]); b.u32(0, version); b }
    fn p(&mut self) -> *mut c_void { self.0.as_mut_ptr() as *mut c_void }
    fn bytes(&mut self) -> &mut [u8] { unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr() as *mut u8, self.0.len() * 8) } }
    fn u32(&mut self, off: usize, v: u32) { self.bytes()[off..off + 4].copy_from_slice(&v.to_le_bytes()); }
    fn u64(&mut self, off: usize, v: u64) { self.bytes()[off..off + 8].copy_from_slice(&v.to_le_bytes()); }
    fn ptr(&mut self, off: usize, v: *mut c_void) { self.u64(off, v as u64); }
    fn guid(&mut self, off: usize, g: [u8; 16]) { self.bytes()[off..off + 16].copy_from_slice(&g); }
    fn get_u32(&mut self, off: usize) -> u32 { u32::from_le_bytes(self.bytes()[off..off + 4].try_into().unwrap()) }
    fn get_ptr(&mut self, off: usize) -> *mut c_void { u64::from_le_bytes(self.bytes()[off..off + 8].try_into().unwrap()) as *mut c_void }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid([u8; 16]);

type Pv = *mut c_void;
type St = i32;

fn err(m: String) -> windows::core::Error { windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), m) }

pub struct NvEncoder {
    fl: Buf,
    enc: Pv,
    /// 編碼設定與初始化參數：之後改碼率要用（初始化參數裡有指向設定的指標，兩個都要留著、位置不能動）
    cfg: Box<Buf>,
    init: Box<Buf>,
    bs: Pv,
    reg: HashMap<usize, (Pv, ID3D11Texture2D)>,
    pub name: String,
    w: u32,
    h: u32,
    fps: u32,
    n: u32,
    key_next: bool,
}

unsafe impl Send for NvEncoder {}

impl NvEncoder {
    unsafe fn f<F: Copy>(&mut self, off: usize) -> F { let p = self.fl.get_ptr(off); std::mem::transmute_copy(&p) }

    unsafe fn check(&mut self, r: St, what: &str) -> windows::core::Result<()> {
        if r == 0 { return Ok(()); }
        let ge: unsafe extern "system" fn(Pv) -> *const i8 = self.f(FN_nvEncGetLastErrorString);
        let m = if self.enc.is_null() { String::new() } else {
            let p = ge(self.enc);
            if p.is_null() { String::new() } else { std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned() }
        };
        Err(err(format!("NVENC {what} 失敗（{r}）{m}")))
    }

    pub fn new(dev: &ID3D11Device, w: usize, h: usize, fps: u32, bps: u32) -> windows::core::Result<NvEncoder> {
        unsafe {
            let lib = LoadLibraryW(w!("nvEncodeAPI64.dll")).map_err(|_| err("找不到 nvEncodeAPI64.dll（不是 NVIDIA 顯示卡或驅動太舊）".into()))?;
            let ci = GetProcAddress(lib, s!("NvEncodeAPICreateInstance")).ok_or_else(|| err("沒有 NvEncodeAPICreateInstance".into()))?;
            let ci: unsafe extern "system" fn(Pv) -> St = std::mem::transmute(ci);
            let mut fl = Buf::new(SZ_NV_ENCODE_API_FUNCTION_LIST, FUNCLIST_VER);
            let r = ci(fl.p());
            if r != 0 { return Err(err(format!("NVENC 建立實例失敗（{r}），驅動可能太舊"))); }
            let mut me = NvEncoder {
                fl, enc: std::ptr::null_mut(), cfg: Box::new(Buf::new(SZ_NV_ENC_CONFIG, CONFIG_VER)),
                init: Box::new(Buf::new(SZ_NV_ENC_INITIALIZE_PARAMS, INIT_VER)), bs: std::ptr::null_mut(),
                reg: HashMap::new(), name: "NVIDIA NVENC（直接）".into(), w: w as u32, h: h as u32, fps: fps.max(1), n: 0, key_next: true,
            };
            // 開編碼工作階段（用擷取畫面的同一個 D3D11 裝置）
            let mut op = Buf::new(SZ_NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, OPEN_VER);
            op.u32(OPEN_DEVICE_TYPE, DEV_DX);
            op.ptr(OPEN_DEVICE, dev.as_raw());
            op.u32(OPEN_API, API_VERSION);
            let open: unsafe extern "system" fn(Pv, *mut Pv) -> St = me.f(FN_nvEncOpenEncodeSessionEx);
            let mut enc: Pv = std::ptr::null_mut();
            let r = open(op.p(), &mut enc);
            me.enc = enc;
            me.check(r, "開工作階段")?;
            // 取「最快＋超低延遲」的預設設定，再改需要的幾項
            let mut pc = Buf::new(SZ_NV_ENC_PRESET_CONFIG, PRESET_VER);
            pc.u32(PRESET_CFG, CONFIG_VER);
            let gp: unsafe extern "system" fn(Pv, Guid, Guid, u32, Pv) -> St = me.f(FN_nvEncGetEncodePresetConfigEx);
            let r = gp(me.enc, Guid(GUID_H264), Guid(GUID_P1), TUNING_ULL, pc.p());
            me.check(r, "取預設設定")?;
            let src = pc.bytes()[PRESET_CFG..PRESET_CFG + SZ_NV_ENC_CONFIG].to_vec();
            me.cfg.bytes()[..SZ_NV_ENC_CONFIG].copy_from_slice(&src);
            me.cfg.u32(0, CONFIG_VER);
            let gop = me.fps * 10;
            me.cfg.u32(CFG_GOP, gop);
            me.cfg.u32(CFG_FRAME_INTERVAL_P, 1); // 不用 B 畫格
            me.cfg.u32(CFG_CODEC + H264_IDR, gop);
            me.apply_rate(bps);
            // 初始化
            let cfgp = me.cfg.p();
            let i = &mut me.init;
            i.guid(INIT_GUID, GUID_H264);
            i.guid(INIT_PRESET, GUID_P1);
            i.u32(INIT_W, w as u32); i.u32(INIT_H, h as u32);
            i.u32(INIT_DARW, w as u32); i.u32(INIT_DARH, h as u32);
            i.u32(INIT_FPSN, fps.max(1)); i.u32(INIT_FPSD, 1);
            i.u32(INIT_ASYNC, 0);
            i.u32(INIT_PTD, 1);
            i.ptr(INIT_CFG, cfgp);
            i.u32(INIT_MAXW, w as u32); i.u32(INIT_MAXH, h as u32);
            i.u32(INIT_TUNING, TUNING_ULL);
            let ie: unsafe extern "system" fn(Pv, Pv) -> St = me.f(FN_nvEncInitializeEncoder);
            let ip = me.init.p();
            let r = ie(me.enc, ip);
            me.check(r, "初始化")?;
            // 輸出緩衝區
            let mut b = Buf::new(SZ_NV_ENC_CREATE_BITSTREAM_BUFFER, BS_VER);
            let cb: unsafe extern "system" fn(Pv, Pv) -> St = me.f(FN_nvEncCreateBitstreamBuffer);
            let r = cb(me.enc, b.p());
            me.check(r, "建立輸出緩衝區")?;
            me.bs = b.get_ptr(BS_OUT);
            Ok(me)
        }
    }

    /// 把碼率寫進設定（CBR；VBV 約一張畫格的量：關鍵畫格不會一次塞爆網路）
    fn apply_rate(&mut self, bps: u32) {
        let rc = CFG_RC;
        self.cfg.u32(rc + RC_MODE, RC_CBR);
        self.cfg.u32(rc + RC_AVG, bps);
        self.cfg.u32(rc + RC_MAX, bps);
        let vbv = (bps / self.fps).max(1) * 2;
        self.cfg.u32(rc + RC_VBV, vbv);
        self.cfg.u32(rc + RC_VBV_INIT, vbv);
    }

    /// 即時改碼率（重新設定，不重建編碼器、不插關鍵畫格）
    pub fn set_rate(&mut self, bps: u32) {
        unsafe {
            if self.cfg.get_u32(CFG_RC + RC_AVG) == bps { return; }
            self.apply_rate(bps);
            let mut rp = Buf::new(SZ_NV_ENC_RECONFIGURE_PARAMS, RECONF_VER);
            let src = self.init.bytes()[..SZ_NV_ENC_INITIALIZE_PARAMS].to_vec();
            rp.bytes()[RECONF_INIT..RECONF_INIT + SZ_NV_ENC_INITIALIZE_PARAMS].copy_from_slice(&src);
            let f: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncReconfigureEncoder);
            let _ = f(self.enc, rp.p());
        }
    }

    pub fn force_key(&mut self) { self.key_next = true; }

    /// 送一張顯示卡上的 NV12 紋理，回傳編好的畫格（NVIDIA 編一張只要 1～3 ms，直接等它）
    pub fn encode_tex(&mut self, tex: &ID3D11Texture2D) -> windows::core::Result<Option<(Vec<u8>, bool)>> {
        unsafe {
            let key = tex.as_raw() as usize;
            if !self.reg.contains_key(&key) {
                let mut rr = Buf::new(SZ_NV_ENC_REGISTER_RESOURCE, REG_VER);
                rr.u32(REG_TYPE, RES_DX);
                rr.u32(REG_W, self.w); rr.u32(REG_H, self.h); rr.u32(REG_PITCH, 0);
                rr.ptr(REG_RES, tex.as_raw());
                rr.u32(REG_FMT, FMT_NV12);
                rr.u32(REG_USAGE, USAGE_IN);
                let f: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncRegisterResource);
                let r = f(self.enc, rr.p());
                self.check(r, "登記紋理")?;
                let h = rr.get_ptr(REG_OUT);
                self.reg.insert(key, (h, tex.clone()));
            }
            let regd = self.reg[&key].0;
            let mut mp = Buf::new(SZ_NV_ENC_MAP_INPUT_RESOURCE, MAP_VER);
            mp.ptr(MAP_IN, regd);
            let f: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncMapInputResource);
            let r = f(self.enc, mp.p());
            self.check(r, "對應紋理")?;
            let mapped = mp.get_ptr(MAP_OUT);
            let mut pp = Buf::new(SZ_NV_ENC_PIC_PARAMS, PIC_VER);
            pp.u32(PIC_W, self.w); pp.u32(PIC_H, self.h); pp.u32(PIC_PITCH, self.w);
            if self.key_next { pp.u32(PIC_FLAGS, FLAG_IDR | FLAG_SPSPPS); self.key_next = false; }
            pp.u32(PIC_IDX, self.n);
            pp.u64(PIC_TS, self.n as u64);
            self.n = self.n.wrapping_add(1);
            pp.ptr(PIC_IN, mapped);
            pp.ptr(PIC_OUT, self.bs);
            pp.u32(PIC_FMT, FMT_NV12);
            pp.u32(PIC_STRUCT, PIC_FRAME);
            let f: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncEncodePicture);
            let r = f(self.enc, pp.p());
            let unmap: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncUnmapInputResource);
            if r == ERR_NEED_MORE_INPUT as i32 { unmap(self.enc, mapped); return Ok(None); }
            if r != 0 { unmap(self.enc, mapped); self.check(r, "編碼")?; }
            let mut lk = Buf::new(SZ_NV_ENC_LOCK_BITSTREAM, LOCK_VER);
            lk.ptr(LOCK_OUT, self.bs);
            let f: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncLockBitstream);
            let r = f(self.enc, lk.p());
            if r != 0 { unmap(self.enc, mapped); self.check(r, "取輸出")?; }
            let n = lk.get_u32(LOCK_SIZE) as usize;
            let p = lk.get_ptr(LOCK_PTR) as *const u8;
            let data = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, n).to_vec() };
            let is_key = lk.get_u32(LOCK_PICTYPE) == PICTYPE_IDR;
            let f: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncUnlockBitstream);
            f(self.enc, self.bs);
            unmap(self.enc, mapped);
            Ok(Some((data, is_key)))
        }
    }
}

impl Drop for NvEncoder {
    fn drop(&mut self) {
        unsafe {
            if self.enc.is_null() { return; }
            if !self.bs.is_null() { let f: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncDestroyBitstreamBuffer); f(self.enc, self.bs); }
            let un: unsafe extern "system" fn(Pv, Pv) -> St = self.f(FN_nvEncUnregisterResource);
            for (_, (h, _)) in self.reg.drain() { un(self.enc, h); }
            let d: unsafe extern "system" fn(Pv) -> St = self.f(FN_nvEncDestroyEncoder);
            d(self.enc);
        }
    }
}
