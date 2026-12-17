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

static LAST_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_TEXT: Mutex<String> = Mutex::new(String::new());

#[derive(Serialize, Deserialize)]
struct Hdr { path: String, size: u64, #[serde(default)] reveal: bool }

pub fn init() {
    LAST_SEQ.store(plat::clip_seq(), Ordering::SeqCst);
    *LAST_TEXT.lock().unwrap() = get_text();
}

pub fn get_text() -> String { arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default() }

pub fn set_text(t: &str) {
    if t.is_empty() { return; }
    *LAST_TEXT.lock().unwrap() = t.to_string();
    if let Ok(mut c) = arboard::Clipboard::new() { let _ = c.set_text(t.to_string()); }
    LAST_SEQ.store(plat::clip_seq(), Ordering::SeqCst);
}

/// 取得離開本機時要帶走的文字（沒變就不帶）
pub fn take_text_if_changed(shared: &Shared) -> Option<String> {
    if !shared.lock().cfg.sync_clipboard { return None; }
    let t = get_text();
    let mut last = LAST_TEXT.lock().unwrap();
    if t.is_empty() || *last == t { return None; }
    *last = t.clone();
    Some(t)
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
            if !d.is_empty() { (d, true) } else {
                let (seq, f) = plat::clip_files(false);
                if seq == LAST_SEQ.swap(seq, Ordering::SeqCst) { return; }
                (f, false)
            }
        };
        if files.is_empty() { return; }
        if let Err(e) = send_files(&shared, target, &files, reveal) {
            shared.log(format!("傳送檔案失敗：{e}"));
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
    let mut list = vec![];
    for f in files { walk(f.parent().unwrap_or(Path::new("")), f, &mut list); }
    let total: u64 = list.iter().filter_map(|(_, p)| p.metadata().ok()).map(|m| m.len()).sum();
    shared.log(format!("傳送 {} 個檔案（{:.1} MB）→ {ip}", list.len(), total as f64 / 1e6));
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
    shared.log(format!("傳送完成，{:.1} 秒，{:.1} MB/s", secs, total as f64 / 1e6 / secs));
    Ok(())
}

pub fn start_receiver(shared: Shared) {
    let l = match TcpListener::bind(("0.0.0.0", FILE_PORT)) {
        Ok(l) => l,
        Err(e) => { shared.log(format!("檔案埠 {FILE_PORT} 綁定失敗：{e}")); return; }
    };
    spawn(move || {
        for s in l.incoming().flatten() {
            let sh = shared.clone();
            spawn(move || { if let Err(e) = receive(&sh, s) { sh.log(format!("接收檔案失敗：{e}")); } });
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
            shared.log(format!("拒絕來自 {ip} 的檔案（配對碼不符）"));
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
            if count > 0 {
                let seq = plat::set_clip_files(&tops);
                LAST_SEQ.store(seq, Ordering::SeqCst);
                shared.log(format!("收到 {count} 個檔案 → {}（已放進剪貼簿，按 Cmd/Ctrl+V 貼上）", dir.display()));
                if h.reveal { plat::open_folder(&dir); }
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
