// Windows 延伸螢幕的快速路徑：
//   Media Foundation 用顯示卡解碼（D3D11）→ 畫面留在顯示卡上（NV12 貼圖）
//   → 自己的全螢幕視窗用著色器轉色畫出來 → Present
// 整個過程畫面不經過 CPU。初始化失敗時由呼叫端退回軟體解碼。
#![cfg(windows)]
use crate::core::Shared;
use crate::display::Rx;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{s, w, Interface, GUID};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Packet { pub data: Vec<u8>, pub id: u32, pub ts: u64 }

/// 解碼出錯：請接收端要關鍵畫格
pub static NEED_KEY: AtomicBool = AtomicBool::new(false);

/// 啟動顯示執行緒；成功回傳送畫面用的通道
pub fn start(rx: Arc<Rx>, shared: Shared) -> Option<SyncSender<Packet>> {
    let (tx, prx) = sync_channel::<Packet>(4);
    let (ok_tx, ok_rx) = sync_channel::<Result<(), String>>(1);
    let sh = shared.clone();
    std::thread::spawn(move || {
        crate::plat::boost_thread();
        let mut v = match unsafe { Viewer::new() } {
            Ok(v) => { let _ = ok_tx.send(Ok(())); v }
            Err(e) => { let _ = ok_tx.send(Err(e.to_string())); return; }
        };
        v.run(prx, rx, sh);
    });
    match ok_rx.recv() {
        Ok(Ok(())) => Some(tx),
        Ok(Err(e)) => { shared.log(t!("顯示卡解碼無法使用（{}），改用軟體解碼", e)); None }
        Err(_) => None,
    }
}

const NV12: GUID = GUID::from_u128(0x3231564e_0000_0010_8000_00aa00389b71);

const SHADER: &str = r#"
cbuffer C : register(b0) { float2 scale; float2 pad; };
struct O { float4 p : SV_Position; float2 t : TEXCOORD; };
O vs(uint id : SV_VertexID) {
    O o;
    float2 t = float2((id << 1) & 2, id & 2);
    o.p = float4(t * float2(2, -2) + float2(-1, 1), 0, 1);
    o.t = t * scale;
    return o;
}
Texture2D<float> Y : register(t0);
Texture2D<float2> UV : register(t1);
SamplerState S : register(s0);
float4 ps(O i) : SV_Target {
    float y = (Y.Sample(S, i.t) - 0.0625) * 1.1644;
    float2 c = UV.Sample(S, i.t) - 0.5;
    return float4(y + 1.7927 * c.y, y - 0.2132 * c.x - 0.5329 * c.y, y + 2.1124 * c.x, 1);
}
"#;

struct Viewer {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    samp: ID3D11SamplerState,
    cb: ID3D11Buffer,
    mft: IMFTransform,
    _mgr: IMFDXGIDeviceManager,
    w: u32,
    h: u32,
    // 視窗與交換鏈（有畫面時才建立）
    hwnd: Option<HWND>,
    swap: Option<IDXGISwapChain1>,
    rtv: Option<ID3D11RenderTargetView>,
    sw: u32,
    sh: u32,
    // 自己的 NV12 貼圖（從解碼器的貼圖陣列複製一份，才能給著色器讀）
    tex: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, ID3D11ShaderResourceView, u32, u32)>,
}

fn blob(b: &ID3DBlob) -> &[u8] { unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) } }

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_SETCURSOR { SetCursor(None); return LRESULT(1); }
        if m == WM_CLOSE { return LRESULT(0); }
        DefWindowProcW(h, m, wp, lp)
    }
}

impl Viewer {
    unsafe fn new() -> windows::core::Result<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let mut dev = None;
            let mut ctx = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
            let dev: ID3D11Device = dev.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            // 解碼器與畫面共用同一個裝置，要開多執行緒保護
            if let Ok(mt) = dev.cast::<ID3D11Multithread>() { let _ = mt.SetMultithreadProtected(true); }
            if let Ok(d) = dev.cast::<IDXGIDevice1>() { let _ = d.SetMaximumFrameLatency(1); }

            // 著色器
            let mut vsb = None;
            let mut psb = None;
            let mut err = None;
            D3DCompile(SHADER.as_ptr() as _, SHADER.len(), None, None, None, s!("vs"), s!("vs_4_0"), 0, 0, &mut vsb, Some(&mut err))?;
            D3DCompile(SHADER.as_ptr() as _, SHADER.len(), None, None, None, s!("ps"), s!("ps_4_0"), 0, 0, &mut psb, Some(&mut err))?;
            let mut vs = None;
            let mut ps = None;
            dev.CreateVertexShader(blob(vsb.as_ref().unwrap()), None, Some(&mut vs))?;
            dev.CreatePixelShader(blob(psb.as_ref().unwrap()), None, Some(&mut ps))?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX, ..Default::default()
            };
            let mut samp = None;
            dev.CreateSamplerState(&sd, Some(&mut samp))?;
            let bd = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            let mut cb = None;
            dev.CreateBuffer(&bd, None, Some(&mut cb))?;

            // 解碼器接上顯示卡
            let mut token = 0u32;
            let mut mgr = None;
            MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
            let mgr = mgr.unwrap();
            mgr.ResetDevice(&dev, token)?;
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            if let Ok(a) = mft.GetAttributes() { let _ = a.SetUINT32(&MF_LOW_LATENCY, 1); }
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            mft.SetInputType(0, &t, 0)?;
            let mut v = Viewer {
                dev, ctx, vs: vs.unwrap(), ps: ps.unwrap(), samp: samp.unwrap(), cb: cb.unwrap(), mft, _mgr: mgr,
                w: 0, h: 0, hwnd: None, swap: None, rtv: None, sw: 0, sh: 0, tex: None,
            };
            v.set_output()?;
            v.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            v.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(v)
        }
    }

    unsafe fn set_output(&mut self) -> windows::core::Result<()> {
        unsafe {
            let mut i = 0;
            loop {
                let t = self.mft.GetOutputAvailableType(0, i)?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == NV12 {
                    self.mft.SetOutputType(0, &t, 0)?;
                    let fs = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                    self.w = (fs >> 32) as u32;
                    self.h = (fs & 0xffff_ffff) as u32;
                    return Ok(());
                }
                i += 1;
            }
        }
    }

    fn run(&mut self, prx: Receiver<Packet>, rx: Arc<Rx>, shared: Shared) {
        shared.log(t!("延伸螢幕：使用顯示卡解碼（D3D11），畫面不經 CPU"));
        rx.native.store(true, Ordering::SeqCst);
        let (mut n, mut dsum, mut psum, mut win) = (0u32, 0f32, 0f32, Instant::now());
        loop {
            unsafe { self.pump(); }
            let p = match prx.recv_timeout(Duration::from_millis(15)) {
                Ok(p) => p,
                Err(RecvTimeoutError::Timeout) => {
                    // 2 秒沒畫面：關掉視窗
                    if self.hwnd.is_some() && rx.alive.lock().unwrap().map_or(true, |t| t.elapsed() > Duration::from_secs(3)) {
                        unsafe { self.close_window(); }
                        shared.log(t!("延伸螢幕：串流停止，關閉顯示"));
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // 落後時只處理最新的：前面的照樣送進解碼器（參考畫格要用），但不畫
            let mut latest = p;
            let t0 = Instant::now();
            let mut ok = true;
            loop {
                match prx.try_recv() {
                    Ok(next) => {
                        if unsafe { self.decode(&latest.data, false) }.is_err() { ok = false; }
                        latest = next;
                    }
                    Err(_) => break,
                }
            }
            match unsafe { self.decode(&latest.data, true) } {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => ok = false,
            }
            if !ok { NEED_KEY.store(true, Ordering::SeqCst); continue; }
            let t1 = Instant::now();
            if unsafe { self.present() }.is_err() { NEED_KEY.store(true, Ordering::SeqCst); continue; }
            dsum += (t1 - t0).as_secs_f32() * 1000.0;
            psum += t1.elapsed().as_secs_f32() * 1000.0;
            n += 1;
            *rx.last.lock().unwrap() = Some(Instant::now());
            rx.shown(latest.id, latest.ts);
            if win.elapsed() >= Duration::from_secs(5) {
                let secs = win.elapsed().as_secs_f32();
                shared.log(t!("延伸螢幕顯示（顯示卡）：{} fps，解碼 {} ms，畫面送出 {} ms", format!("{:.0}", n as f32 / secs),
                    format!("{:.1}", if n > 0 { dsum / n as f32 } else { 0.0 }), format!("{:.1}", if n > 0 { psum / n as f32 } else { 0.0 })));
                *rx.stat.lock().unwrap() = ((n as f32 / secs) as u32, if n > 0 { dsum / n as f32 } else { 0.0 });
                n = 0; dsum = 0.0; psum = 0.0; win = Instant::now();
            }
        }
    }

    unsafe fn pump(&self) {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    /// 送進一張畫面；keep＝true 時把解出的畫面複製到自己的貼圖。回傳有沒有新畫面
    unsafe fn decode(&mut self, data: &[u8], keep: bool) -> windows::core::Result<bool> {
        unsafe {
            let buf = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buf.Unlock()?;
            buf.SetCurrentLength(data.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            self.mft.ProcessInput(0, &s, 0)?;
            let mut got = false;
            loop {
                let mut ob = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(None), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
                let mut status = 0u32;
                let r = self.mft.ProcessOutput(0, &mut ob, &mut status);
                let sample = ManuallyDrop::take(&mut ob[0].pSample);
                let _ = ManuallyDrop::take(&mut ob[0].pEvents);
                match r {
                    Ok(()) => {
                        let Some(s) = sample else { continue };
                        got = true;
                        if !keep { continue; }
                        let b = s.GetBufferByIndex(0)?;
                        let db: IMFDXGIBuffer = b.cast()?;
                        let mut raw = std::ptr::null_mut();
                        db.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
                        let src = ID3D11Texture2D::from_raw(raw);
                        let idx = db.GetSubresourceIndex()?;
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        src.GetDesc(&mut desc);
                        self.ensure_tex(desc.Width, desc.Height)?;
                        let (t, ..) = self.tex.as_ref().unwrap();
                        self.ctx.CopySubresourceRegion(t, 0, 0, 0, 0, &src, idx, None);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => { self.set_output()?; }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(got)
        }
    }

    unsafe fn ensure_tex(&mut self, tw: u32, th: u32) -> windows::core::Result<()> {
        unsafe {
            if let Some((_, _, _, w, h)) = &self.tex { if *w == tw && *h == th { return Ok(()); } }
            let d = D3D11_TEXTURE2D_DESC {
                Width: tw, Height: th, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default()
            };
            let mut t = None;
            self.dev.CreateTexture2D(&d, None, Some(&mut t))?;
            let t = t.unwrap();
            let view = |f: DXGI_FORMAT| -> windows::core::Result<ID3D11ShaderResourceView> {
                let vd = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: f, ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } },
                };
                let mut v = None;
                self.dev.CreateShaderResourceView(&t, Some(&vd), Some(&mut v))?;
                Ok(v.unwrap())
            };
            let y = view(DXGI_FORMAT_R8_UNORM)?;
            let uv = view(DXGI_FORMAT_R8G8_UNORM)?;
            self.tex = Some((t, y, uv, tw, th));
            Ok(())
        }
    }

    unsafe fn open_window(&mut self) -> windows::core::Result<()> {
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let cls = w!("KVMeshDisplay");
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: cls, ..Default::default() };
            RegisterClassW(&wc);
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, cls, w!("KVMesh Display"),
                WS_POPUP | WS_VISIBLE, 0, 0, sw, sh, None, None, Some(inst), None)?;
            let factory: IDXGIFactory2 = CreateDXGIFactory1()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: sw as u32, Height: sh as u32, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2, Scaling: DXGI_SCALING_STRETCH, SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD, ..Default::default()
            };
            let swap = factory.CreateSwapChainForHwnd(&self.dev, hwnd, &desc, None, None)?;
            let back: ID3D11Texture2D = swap.GetBuffer(0)?;
            let mut rtv = None;
            self.dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            self.hwnd = Some(hwnd);
            self.swap = Some(swap);
            self.rtv = rtv;
            self.sw = sw as u32;
            self.sh = sh as u32;
            Ok(())
        }
    }

    unsafe fn close_window(&mut self) {
        unsafe {
            self.rtv = None;
            self.swap = None;
            if let Some(h) = self.hwnd.take() { let _ = DestroyWindow(h); }
        }
    }

    unsafe fn present(&mut self) -> windows::core::Result<()> {
        unsafe {
            if self.hwnd.is_none() { self.open_window()?; }
            let Some((_, y, uv, tw, th)) = self.tex.as_ref() else { return Ok(()) };
            let scale = [self.w as f32 / *tw as f32, self.h as f32 / *th as f32, 0.0, 0.0];
            self.ctx.UpdateSubresource(&self.cb, 0, None, scale.as_ptr() as _, 0, 0);
            let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: self.sw as f32, Height: self.sh as f32, MinDepth: 0.0, MaxDepth: 1.0 };
            self.ctx.OMSetRenderTargets(Some(&[self.rtv.clone()]), None);
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx.PSSetShaderResources(0, Some(&[Some(y.clone()), Some(uv.clone())]));
            self.ctx.PSSetSamplers(0, Some(&[Some(self.samp.clone())]));
            self.ctx.Draw(3, 0);
            // 不等垂直同步：畫好就送，延遲最低
            self.swap.as_ref().unwrap().Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}

