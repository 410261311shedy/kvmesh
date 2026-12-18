//! 編碼器測試（不需要螢幕）：kvmesh.exe --bench-enc 廠商 [張數] [寬] [高]
//! 廠商：intel / amd / nvidia。在那顆顯示卡上做會動的合成畫面，交給它的硬體編碼器，統計寫進 kvmesh.log。
//! 用來測沒接螢幕的顯示卡（例如 AI001 的 Intel 內顯 QuickSync）。
use crate::core::Shared;
use std::time::Instant;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

enum E { Mf(crate::mfenc::MfEncoder), Amf(crate::amfenc::AmfEncoder), Nv(crate::nvenc::NvEncoder) }

pub fn run(sh: &Shared, vendor: &str, n: usize, w: usize, h: usize) {
    if let Err(e) = unsafe { go(sh, vendor, n, w, h) } { sh.log(format!("編碼測試失敗：{}", e.message())); }
}

unsafe fn go(sh: &Shared, vendor: &str, n: usize, w: usize, h: usize) -> windows::core::Result<()> {
    let want = match vendor { "intel" => 0x8086, "amd" => 0x1002, _ => 0x10DE };
    let f: IDXGIFactory1 = CreateDXGIFactory1()?;
    let mut i = 0;
    let adapter = loop {
        let a = f.EnumAdapters1(i).map_err(|_| windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), format!("找不到 {vendor} 顯示卡")))?;
        if a.GetDesc1()?.VendorId == want { break a; }
        i += 1;
    };
    let ad = adapter.GetDesc1()?;
    let name = String::from_utf16_lossy(&ad.Description).trim_end_matches('\0').to_string();
    let mut luid = [0u8; 8];
    luid[..4].copy_from_slice(&ad.AdapterLuid.LowPart.to_le_bytes());
    luid[4..].copy_from_slice(&ad.AdapterLuid.HighPart.to_le_bytes());
    let (mut dev, mut ctx) = (None, None);
    D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
    let dev: ID3D11Device = dev.unwrap();
    let ctx: ID3D11DeviceContext = ctx.unwrap();
    if let Ok(mt) = dev.cast::<ID3D11Multithread>() { let _ = mt.SetMultithreadProtected(true); }
    let fps = 120u32;
    let bps = 20_000_000u32;
    let mut enc = match want {
        0x1002 => E::Amf(crate::amfenc::AmfEncoder::new(&dev, w, h, fps, bps)?),
        0x10DE => E::Nv(crate::nvenc::NvEncoder::new(&dev, w, h, fps, bps)?),
        _ => E::Mf(crate::mfenc::MfEncoder::new_gpu(w, h, fps, bps, &dev, luid)?),
    };
    let ename = match &enc { E::Mf(e) => e.name.clone(), E::Amf(e) => e.name.clone(), E::Nv(e) => e.name.clone() };
    sh.log(format!("編碼測試：{name}，編碼器 {ename}，{w}×{h}，{n} 張"));
    let desc = D3D11_TEXTURE2D_DESC { Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..Default::default() };
    let mut pool = Vec::new();
    for _ in 0..6 { let mut t = None; dev.CreateTexture2D(&desc, None, Some(&mut t))?; pool.push(t.unwrap()); }
    // 合成畫面：灰階漸層＋一條每張移動的亮條（讓編碼器每張都有東西要編）
    let mut buf = vec![0u8; w * h * 3 / 2];
    for y in 0..h { for x in 0..w { buf[y * w + x] = (16 + (x * 200 / w) as u32) as u8; } }
    for v in &mut buf[w * h..] { *v = 128; }
    let (mut times, mut bytes, mut outs) = (Vec::new(), 0usize, 0usize);
    let t_all = Instant::now();
    for k in 0..n {
        let bar = (k * 16) % w;
        let mut b = buf.clone();
        for y in 0..h { for x in bar..(bar + 64).min(w) { b[y * w + x] = 235; } }
        let t = &pool[k % pool.len()];
        ctx.UpdateSubresource(t, 0, None, b.as_ptr() as _, w as u32, 0);
        let t0 = Instant::now();
        let r = match &mut enc { E::Mf(e) => e.encode_tex(t), E::Amf(e) => e.encode_tex(t), E::Nv(e) => e.encode_tex(t) }?;
        times.push(t0.elapsed().as_secs_f64() * 1000.0);
        if let Some((d, _)) = r { bytes += d.len(); outs += 1; }
    }
    let total = t_all.elapsed().as_secs_f64();
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = times.iter().sum::<f64>() / times.len() as f64;
    sh.log(format!("編碼測試結果：{ename}：每張平均 {avg:.2} ms、中位數 {:.2} ms、最慢 5% {:.2} ms；編碼器最快可達約 {:.0} fps（含上傳合成畫面 {:.0} fps）；輸出 {outs} 張、平均 {:.1} KB",
        times[times.len() / 2], times[times.len() * 95 / 100], 1000.0 / avg, n as f64 / total, bytes as f64 / outs.max(1) as f64 / 1024.0));
    Ok(())
}
