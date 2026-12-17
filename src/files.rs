// 檔案傳輸（像 Logitech Flow）：複製檔案或拖著檔案越過螢幕邊緣，到另一台後直接貼上
use crate::core::*;
use crate::plat;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// 剪貼簿即時同步看到的最後序號
static WATCH_SEQ: AtomicU64 = AtomicU64::new(0);
/// 「複製檔案 → 到另一台貼上」看到的最後序號
static FILE_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_TEXT: Mutex<String> = Mutex::new(String::new());

const CLIP_IMG: &str = "__kvmesh_clip__.png";
const CLIP_TXT: &str = "__kvmesh_clip__.txt";

#[derive(Serialize, Deserialize)]
struct Hdr { path: String, size: u64, #[serde(default)] reveal: bool }

pub fn init() {
    let seq = plat::clip_seq();
    WATCH_SEQ.store(seq, Ordering::SeqCst);
    FILE_SEQ.store(seq, Ordering::SeqCst);
    *LAST_TEXT.lock().unwrap() = get_text();
}

/// 自己寫入剪貼簿後呼叫，避免把剛收到的內容又送回去
fn mark_own_write() {
    let seq = plat::clip_seq();
    WATCH_SEQ.store(seq, Ordering::SeqCst);
    FILE_SEQ.store(seq, Ordering::SeqCst);
}

pub fn get_text() -> String { arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default() }

pub fn set_text(t: &str) {
    if t.is_empty() { return; }
    *LAST_TEXT.lock().unwrap() = t.to_string();
    if let Ok(mut c) = arboard::Clipboard::new() { let _ = c.set_text(t.to_string()); }
    mark_own_write();
}

/// 文字已改成即時同步，離開時不再另外帶
pub fn take_text_if_changed(_shared: &Shared) -> Option<String> { None }

// ---------------- 剪貼簿即時同步：任一台複製文字或圖片，馬上送到其他台 ----------------
pub fn start_clip_watcher(shared: Shared) {
    spawn(move || loop {
        std::thread::sleep(Duration::from_millis(250));
        let seq = plat::clip_seq();
        if seq == WATCH_SEQ.swap(seq, Ordering::SeqCst) { continue; }
        if !shared.lock().cfg.sync_clipboard { continue; }
        // 複製的是檔案：等到另一台貼上前（滑鼠移過去時）才傳
        if !plat::clip_files(false).1.is_empty() { continue; }
        let text = get_text();
        if !text.is_empty() {
            {
                let mut last = LAST_TEXT.lock().unwrap();
                if *last == text { continue; }
                *last = text.clone();
            }
            broadcast(&shared, CLIP_TXT, text.into_bytes(), None);
            continue;
        }
        match encode_clip_image() {
            Some((png, w, h)) => {
                shared.log(t!("同步剪貼簿圖片 {}×{}（{} MB）", w, h, format!("{:.1}", png.len() as f64 / 1e6)));
                broadcast(&shared, CLIP_IMG, png, None);
            }
            None => {}
        }
    });
}

fn encode_clip_image() -> Option<(Vec<u8>, usize, usize)> {
    let img = arboard::Clipboard::new().and_then(|mut c| c.get_image()).ok()?;
    let mut out = vec![];
    {
        let mut enc = png::Encoder::new(&mut out, img.width as u32, img.height as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().ok()?;
        w.write_image_data(&img.bytes).ok()?;
    }
    Some((out, img.width, img.height))
}

/// 把一段剪貼簿內容送給所有連著的電腦（except：不送回來源）
fn broadcast(shared: &Shared, name: &'static str, data: Vec<u8>, except: Option<IpAddr>) {
    let ips: Vec<IpAddr> = shared.lock().links.values().copied().filter(|ip| Some(*ip) != except).collect();
    if ips.is_empty() { return; }
    let data = std::sync::Arc::new(data);
    for ip in ips {
        let (sh, data) = (shared.clone(), data.clone());
        spawn(move || {
            let dir = std::env::temp_dir().join("kvmesh").join(nonce());
            let path = dir.join(name);
            let r = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &*data))
                .and_then(|_| send_files_quiet(&sh, ip, &[path.clone()], false, true));
            let _ = std::fs::remove_dir_all(&dir);
            if let Err(e) = r { sh.log(t!("剪貼簿同步到 {} 失敗：{}", ip, e)); }
        });
    }
}

fn set_clip_image(path: &Path) -> std::io::Result<()> {
    let mut dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut r = dec.read_info().map_err(std::io::Error::other)?;
    let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
    let info = r.next_frame(&mut buf).map_err(std::io::Error::other)?;
    buf.truncate(info.buffer_size());
    let img = arboard::ImageData { width: info.width as usize, height: info.height as usize, bytes: buf.into() };
    arboard::Clipboard::new().and_then(|mut c| c.set_image(img)).map_err(std::io::Error::other)?;
    mark_own_write();
    Ok(())
}

/// 控制權離開本機時呼叫：若正在拖曳檔案、或剪貼簿裡有新複製的檔案，就送到下一台
pub fn on_leave(shared: Shared, target: IpAddr) {
    let dragging = plat::left_button_down();
    on_leave_with(shared, target, dragging);
}

pub fn on_leave_with(shared: Shared, target: IpAddr, dragging: bool) {
    if !shared.lock().cfg.send_files { return; }
    spawn(move || {
        let (files, reveal) = {
            let (_, d) = if dragging { plat::clip_files(true) } else { (0, vec![]) };
            if dragging { plat::cancel_local_drag(); }
            if !d.is_empty() { (d, true) } else {
                let (seq, f) = plat::clip_files(false);
                if seq == FILE_SEQ.swap(seq, Ordering::SeqCst) { return; }
                (f, false)
            }
        };
        if files.is_empty() { return; }
        if let Err(e) = send_files(&shared, target, &files, reveal) {
            shared.log(t!("傳送檔案失敗：{}", e));
        }
    });
}

fn walk(base: &Path, p: &Path, out: &mut Vec<(String, PathBuf)>) {
    if p.is_dir() {
        if let Ok(rd) = std::fs::read_dir(p) { for e in rd.flatten() { walk(base, &e.path(), out); } }
    } else if p.is_file() {
        let rel = p.strip_prefix(base).unwrap_or(p).to_string_lossy().replace('\\', "/");
        out.push((rel, p.to_path_buf()));
    }
}

pub fn send_files(shared: &Shared, ip: IpAddr, files: &[PathBuf], reveal: bool) -> std::io::Result<()> {
    send_files_quiet(shared, ip, files, reveal, false)
}

fn send_files_quiet(shared: &Shared, ip: IpAddr, files: &[PathBuf], reveal: bool, quiet: bool) -> std::io::Result<()> {
    let mut list = vec![];
    for f in files { walk(f.parent().unwrap_or(Path::new("")), f, &mut list); }
    let total: u64 = list.iter().filter_map(|(_, p)| p.metadata().ok()).map(|m| m.len()).sum();
    if !quiet { shared.log(t!("傳送 {} 個檔案（{} MB）→ {}", list.len(), format!("{:.1}", total as f64 / 1e6), ip)); }
    let mut s = TcpStream::connect_timeout(&SocketAddr::new(ip, FILE_PORT), Duration::from_secs(4))?;
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let ch: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
    if let Some(n) = ch.get("challenge").and_then(|c| c.as_str()) {
        let pin = shared.lock().cfg.pin.clone();
        writeln!(s, "{}", serde_json::json!({ "mac": hmac_hex(&pin, n) }))?;
    }
    let t0 = std::time::Instant::now();
    let mut buf = vec![0u8; 1 << 20];
    for (rel, p) in &list {
        let mut f = std::fs::File::open(p)?;
        let size = f.metadata()?.len();
        writeln!(s, "{}", serde_json::to_string(&Hdr { path: rel.clone(), size, reveal: false }).unwrap())?;
        let mut left = size;
        while left > 0 {
            let cap = left.min(buf.len() as u64) as usize; let n = f.read(&mut buf[..cap])?;
            if n == 0 { break; }
            s.write_all(&buf[..n])?;
            left -= n as u64;
        }
    }
    writeln!(s, "{}", serde_json::to_string(&Hdr { path: String::new(), size: 0, reveal }).unwrap())?;
    s.flush()?;
    line.clear();
    r.read_line(&mut line)?; // 等對方確認
    let secs = t0.elapsed().as_secs_f64().max(0.001);
    if !quiet { shared.log(t!("傳送完成，{} 秒，{} MB/s", format!("{:.1}", secs), format!("{:.1}", total as f64 / 1e6 / secs))); }
    Ok(())
}

pub fn start_receiver(shared: Shared) {
    let l = match TcpListener::bind(("0.0.0.0", FILE_PORT)).inspect(|l| crate::plat::no_inherit(l)) {
        Ok(l) => l,
        Err(e) => { shared.log(t!("檔案埠 {} 綁定失敗：{}", FILE_PORT, e)); return; }
    };
    spawn(move || {
        for s in l.incoming().flatten() {
            let sh = shared.clone();
            spawn(move || { if let Err(e) = receive(&sh, s) { sh.log(t!("接收檔案失敗：{}", e)); } });
        }
    });
}

fn receive(shared: &Shared, mut s: TcpStream) -> std::io::Result<()> {
    let ip = s.peer_addr()?.ip();
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    if !is_trusted(shared, ip) {
        let n = nonce();
        writeln!(s, "{}", serde_json::json!({ "challenge": n }))?;
        r.read_line(&mut line)?;
        let v: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
        let pin = shared.lock().cfg.pin.clone();
        if v.get("mac").and_then(|m| m.as_str()) != Some(hmac_hex(&pin, &n).as_str()) {
            shared.log(t!("拒絕來自 {} 的檔案（配對碼不符）", ip));
            return Ok(());
        }
    } else {
        writeln!(s, "{{}}")?;
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let dir = home_dir().join("Downloads").join("KVMesh").join(stamp.to_string());
    let mut tops: Vec<PathBuf> = vec![];
    let mut count = 0;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 { break; }
        let h: Hdr = serde_json::from_str(&line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if h.path.is_empty() {
            writeln!(s, "{{\"ok\":true}}")?;
            let special = if count == 1 && tops.len() == 1 { tops[0].file_name().and_then(|n| n.to_str()).map(|n| n.to_string()) } else { None };
            if special.as_deref() == Some(CLIP_IMG) || special.as_deref() == Some(CLIP_TXT) {
                let path = &tops[0];
                let data = std::fs::read(path).unwrap_or_default();
                let r = if special.as_deref() == Some(CLIP_TXT) {
                    let t = String::from_utf8_lossy(&data).to_string();
                    set_text(&t);
                    Ok(())
                } else { set_clip_image(path) };
                let _ = std::fs::remove_file(path);
                let _ = std::fs::remove_dir(&dir);
                match r {
                    Ok(()) => if special.as_deref() == Some(CLIP_IMG) { shared.log(t!("收到剪貼簿圖片，可以直接貼上")) },
                    Err(e) => shared.log(t!("設定剪貼簿失敗：{}", e)),
                }
                // 主控端轉送給其他被控端
                if shared.lock().is_master {
                    let name = if special.as_deref() == Some(CLIP_TXT) { CLIP_TXT } else { CLIP_IMG };
                    broadcast(shared, name, data, Some(ip));
                }
            } else if count > 0 && h.reveal {
                // 拖放：移到前景資料夾視窗（沒有就桌面）
                let dest = plat::front_folder();
                let mut moved = 0;
                for t in &tops {
                    let Some(name) = t.file_name() else { continue };
                    let mut target = dest.join(name);
                    let mut i = 2;
                    while target.exists() {
                        let stem = std::path::Path::new(name).file_stem().unwrap_or_default().to_string_lossy().to_string();
                        let ext = std::path::Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
                        target = dest.join(format!("{stem} ({i}){ext}"));
                        i += 1;
                    }
                    if std::fs::rename(t, &target).is_ok() { moved += 1; }
                }
                let _ = std::fs::remove_dir(&dir);
                shared.log(t!("拖放收到 {} 個檔案 → {}（{} 項）", count, dest.display(), moved));
            } else if count > 0 {
                plat::set_clip_files(&tops);
                mark_own_write();
                shared.log(t!("收到 {} 個檔案 → {}（已放進剪貼簿，按 Cmd/Ctrl+V 貼上）", count, dir.display()));
            }
            return Ok(());
        }
        // 防止路徑穿越
        let rel: PathBuf = h.path.split('/').filter(|c| !c.is_empty() && *c != "." && *c != ".." && !c.contains(':')).collect();
        let dest = dir.join(&rel);
        if let Some(first) = rel.components().next() {
            let t = dir.join(first);
            if !tops.contains(&t) { tops.push(t); }
        }
        if let Some(p) = dest.parent() { std::fs::create_dir_all(p)?; }
        let mut f = std::fs::File::create(&dest)?;
        let mut left = h.size;
        while left > 0 {
            let cap = left.min(buf.len() as u64) as usize; let n = r.read(&mut buf[..cap])?;
            if n == 0 { return Err(std::io::ErrorKind::UnexpectedEof.into()); }
            f.write_all(&buf[..n])?;
            left -= n as u64;
        }
        count += 1;
    }
    Ok(())
}
