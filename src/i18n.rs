// 介面多國語言：原文（繁體中文）當作鍵，查表換成目前的語言；查不到就顯示原文。
// 用法：t!("由 {} 控制", name) —— 只支援依序填入的 {}。
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

/// 0 中文、1 English、2 日本語、3 한국어、4 Español
static LANG: AtomicU8 = AtomicU8::new(0);

pub const CODES: [&str; 5] = ["zh", "en", "ja", "ko", "es"];
pub const NAMES: [&str; 5] = ["中文（繁體）", "English", "日本語", "한국어", "Español"];

#[macro_export]
macro_rules! t {
    ($s:literal) => { $crate::i18n::tr($s) };
    ($s:literal, $($a:expr),+ $(,)?) => { $crate::i18n::fill($crate::i18n::tr($s), &[$(&$a as &dyn std::fmt::Display),+]) };
}

/// 設定語言；空字串＝跟隨系統
pub fn set(code: &str) {
    let c = if code.is_empty() { system() } else { code.to_string() };
    LANG.store(CODES.iter().position(|x| *x == c).unwrap_or(1) as u8, Ordering::Relaxed);
}

pub fn current() -> usize { LANG.load(Ordering::Relaxed) as usize }

/// 系統語言（找不到對應的就用英文）
pub fn system() -> String {
    let raw = sys_locale().to_lowercase();
    for c in CODES { if raw.starts_with(c) { return c.into(); } }
    "en".into()
}

#[cfg(target_os = "macos")]
fn sys_locale() -> String {
    std::process::Command::new("defaults").args(["read", "-g", "AppleLanguages"]).output().ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.split('"').nth(1).map(|x| x.to_string()))
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default()
}

#[cfg(windows)]
fn sys_locale() -> String {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { String::new() }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn sys_locale() -> String { std::env::var("LANG").unwrap_or_default() }

pub fn tr(s: &'static str) -> &'static str {
    let l = current();
    if l == 0 { return s; }
    static MAP: OnceLock<HashMap<&'static str, &'static [&'static str; 4]>> = OnceLock::new();
    let m = MAP.get_or_init(|| crate::i18n_table::TABLE.iter().map(|(k, v)| (*k, v)).collect());
    m.get(s).map(|v| v[l - 1]).filter(|x| !x.is_empty()).unwrap_or(s)
}

pub fn fill(tpl: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut it = args.iter();
    let mut rest = tpl;
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        if let Some(a) = it.next() { out.push_str(&a.to_string()); }
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}
