#![cfg_attr(windows, windows_subsystem = "windows")]
#[macro_use]
mod i18n;
mod i18n_table;
mod client;
mod core;
mod display;
mod fec;
#[cfg(windows)]
mod mfdec;
#[cfg(windows)]
mod d3dview;
#[cfg(windows)]
mod winsend;
#[cfg(windows)]
mod mfenc;
#[cfg(windows)]
mod amfenc;
#[cfg(windows)]
mod nvenc;
#[cfg(windows)]
mod nvenc_abi;
#[cfg(windows)]
mod encbench;
#[cfg(windows)]
mod winaudio;
#[cfg(target_os = "macos")]
mod macaudio;
#[cfg(target_os = "macos")]
mod macvt;
mod fast;
mod yuvgl;
mod files;
mod plat;
#[cfg(target_os = "macos")]
mod plat_mac;
#[cfg(windows)]
mod plat_win;
#[cfg(windows)]
mod overlay_win;
mod server;

use crate::core::*;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use std::sync::Arc;

const COLS: i32 = 6;
const ROWS: i32 = 4;

struct App {
    shared: Shared,
    cfg: Config,
    manual_ip: String,
    drag: Option<(String, Vec2)>,
    started: bool,
    layout_rev: u64,
    waiting_perm: bool,
    last_try: std::time::Instant,
    _tray: Option<tray_icon::TrayIcon>,
    tray_hint: bool,
    disp_tex: Option<egui::TextureHandle>,
    /// NV12 畫格（Mac 硬體解碼）用顯示卡轉色畫；yuv_dims 有值代表現在畫的是這條
    disp_yuv: yuvgl::YuvView,
    yuv_dims: Option<[usize; 2]>,
    disp_full: bool,
    disp_last: Option<std::time::Instant>,
    disp_gap: f32,
    ui_prev: Option<std::time::Instant>, ui_sum: f32, ui_n: u32, up_sum: f32,
    disp_fps: f32,
    /// 靈動島展開後的內容高度（量到後記住）
    island_h: f32,
    /// 介面兩次重畫之間最長隔多久（Mac 自己卡住）
    ui_max: f32,
    /// 靈動島彈簧動畫：目前位置（0 收合～1 展開）與速度
    isl_x: f32,
    isl_v: f32,
    /// 串流前主視窗的位置大小（串流結束還原；Mac 才用）
    #[allow(dead_code)]
    disp_restore: Option<egui::Rect>,
    /// Mac：串流開始後還要把視窗推到螢幕最上面幾次
    #[allow(dead_code)]
    disp_fix: u32,
    disp_rect: egui::Rect,
    disp_n: u32,
    disp_win: std::time::Instant,
    tab: u8,
    hk_msg: Option<String>,
}

/// 系統托盤：關閉視窗後留在背景執行
fn make_tray(ctx: egui::Context) -> Option<tray_icon::TrayIcon> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    let menu = Menu::new();
    let show = MenuItem::new(t!("顯示 KVMesh"), true, None);
    let master = MenuItem::new(t!("成為主控"), true, None);
    let quit = MenuItem::new(t!("結束 KVMesh"), true, None);
    menu.append_items(&[&show, &master, &PredefinedMenuItem::separator(), &quit]).ok()?;
    let (show_id, master_id, quit_id) = (show.id().clone(), master.id().clone(), quit.id().clone());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        if e.id == show_id { show_window(&ctx); }
        else if e.id == master_id { server::become_master(); ctx.request_repaint(); }
        else if e.id == quit_id { plat::set_game_accel(false); plat::net_boost_restore(); std::process::exit(0); }
    }));
    // 32×32 圖示：圓角方塊裡兩個小螢幕
    let n = 32usize;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..n { for x in 0..n {
        let (fx, fy) = (x as f32, y as f32);
        let r = 6.0f32;
        let (cx, cy) = (fx.clamp(r, n as f32 - 1.0 - r), fy.clamp(r, n as f32 - 1.0 - r));
        let inside = (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r;
        if !inside { continue; }
        let screen = (y >= 9 && y <= 20) && ((x >= 5 && x <= 14) || (x >= 17 && x <= 26));
        let c: [u8; 4] = if screen { [255, 255, 255, 255] } else { [46, 140, 90, 255] };
        px[(y * n + x) * 4..][..4].copy_from_slice(&c);
    }}
    let icon = tray_icon::Icon::from_rgba(px, n as u32, n as u32).ok()?;
    tray_icon::TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("KVMesh").with_icon(icon).build().ok()
}

fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    plat::show_main_window();
    ctx.request_repaint();
}

impl App {
    fn new(cc: &eframe::CreationContext, shared: Shared) -> Self {
        load_cjk_font(&cc.egui_ctx);
        let tray = make_tray(cc.egui_ctx.clone());
        let ctx = cc.egui_ctx.clone();
        shared.lock().repaint = Some(Box::new(move || ctx.request_repaint()));
        let cfg = shared.lock().cfg.clone();
        let mut app = App { shared, cfg, manual_ip: String::new(), drag: None, started: false, layout_rev: 0, waiting_perm: false, last_try: std::time::Instant::now(), _tray: tray, tray_hint: false, disp_tex: None, disp_yuv: Default::default(), yuv_dims: None, disp_full: false, disp_last: None, disp_gap: 0.0, ui_prev: None, ui_sum: 0.0, ui_n: 0, up_sum: 0.0, disp_fps: 0.0, island_h: 300.0, ui_max: 0.0, isl_x: 0.0, isl_v: 0.0, disp_restore: None, disp_fix: 0, disp_rect: egui::Rect::NOTHING, disp_n: 0, disp_win: std::time::Instant::now(), tab: PREVIEW_TAB.load(std::sync::atomic::Ordering::Relaxed), hk_msg: None };
        if app.cfg.start_hidden && app._tray.is_some() { cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false)); }
        if app.cfg.autostart { app.start(); }
        app
    }

    fn start(&mut self) {
        if self.started { return; }
        self.last_try = std::time::Instant::now();
        // 先確認權限，沒權限就不要綁任何連接埠（之後自動重試）
        if let Err(e) = plat::capture_ready() {
            if !self.waiting_perm { self.shared.log(e); }
            self.waiting_perm = true;
            return;
        }
        self.waiting_perm = false;
        self.cfg.autostart = true;
        self.commit();
        files::init();
        files::start_receiver(self.shared.clone());
        display::start_receiver(self.shared.clone());
        files::start_clip_watcher(self.shared.clone());
        // 每台都同時待命：被控端一直開著，主控引擎平時只監看搶主控快捷鍵
        let r = client::start(self.shared.clone()).and_then(|_| server::init(self.shared.clone()));
        if r.is_ok() {
            start_discovery(self.shared.clone(), Arc::new(server::on_peer));
            server::resume_master_if_preferred(self.shared.clone());
        }
        match r {
            Ok(()) => {
                self.started = true;
                self.shared.lock().running = true;
                self.shared.log(t!("已啟動：{}（隨時可按 {} 搶主控）", self.cfg.name, self.cfg.hotkeys.master.label()));
            }
            Err(e) => self.shared.log(t!("啟動失敗：{}", e)),
        }
    }

    /// 遊戲模式效能浮層：顯示在遊戲電腦（被控端）的螢幕角落，滑鼠可穿透
    fn overlay(&self, ctx: &egui::Context) {
        let (game, is_master, perf) = { let st = self.shared.lock(); (st.game, st.is_master, st.perf) };
        if !(self.cfg.overlay_on && game && !is_master) { return; }
        let (sw, sh) = plat::screen_size();
        let (w, h) = (190.0, 92.0);
        let m = 12.0;
        let x = if self.cfg.overlay_pos % 2 == 0 { m } else { sw as f32 - w - m };
        let y = if self.cfg.overlay_pos < 2 { m } else { sh as f32 - h - m - 40.0 };
        let b = egui::ViewportBuilder::default()
            .with_title(t!("KVMesh 效能")).with_decorations(false).with_transparent(true)
            .with_always_on_top().with_mouse_passthrough(true).with_taskbar(false).with_resizable(false)
            .with_position([x, y]).with_inner_size([w, h]);
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("kvmesh_overlay"), b, |ui, _| {
            let frame = egui::Frame::NONE.fill(Color32::from_black_alpha(170)).corner_radius(6.0).inner_margin(8.0);
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                let col = |good: bool, ok: bool| if good { Color32::from_rgb(120, 220, 120) } else if ok { Color32::from_rgb(240, 200, 80) } else { Color32::from_rgb(240, 100, 90) };
                let line = |ui: &mut egui::Ui, k: &str, v: String, c: Color32| {
                    ui.horizontal(|ui| { ui.label(egui::RichText::new(k).size(12.0).color(Color32::LIGHT_GRAY)); ui.label(egui::RichText::new(v).size(12.0).monospace().color(c)); });
                };
                ui.spacing_mut().item_spacing.y = 1.0;
                line(ui, t!("延遲 RTT"), format!("{:.1} ms", perf.rtt), col(perf.rtt < 5.0, perf.rtt < 15.0));
                line(ui, t!("輸入頻率"), t!("{} /秒", perf.pps), Color32::WHITE);
                line(ui, t!("最長間隔"), format!("{:.1} ms", perf.gap_ms), col(perf.gap_ms < 20.0, perf.gap_ms < 60.0));
                line(ui, t!("掉包"), format!("{:.1} %", perf.loss), col(perf.loss < 0.5, perf.loss < 3.0));
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    /// 被控端：收到延伸螢幕串流時，主視窗直接全螢幕顯示畫面（不另開視窗，避免兩個視窗互相等待造成卡頓）
    fn display_view(&mut self, ui: &mut egui::Ui) -> bool {
        let ctx = ui.ctx().clone();
        let on = display::receiving() && !display::rx().map_or(false, |r| r.native.load(std::sync::atomic::Ordering::Relaxed));
        if on != self.disp_full {
            self.disp_full = on;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            #[cfg(target_os = "macos")]
            {
                // Mac：不用系統全螢幕（它會把畫面放在瀏海下面、瀏海那條不歸我們）；
                // 改成無邊框視窗蓋滿整個螢幕並隱藏選單列和 Dock，瀏海兩邊用來顯示狀態
                plat::set_kiosk(on);
                if on {
                    self.disp_restore = ctx.input(|i| i.viewport().outer_rect);
                    self.disp_fix = 30;
                    let (w, h) = plat::screen_size();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(0.0, 0.0)));
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w as f32, h as f32)));
                } else if let Some(r) = self.disp_restore.take() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(r.min));
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(r.size()));
                }
            }
            #[cfg(not(target_os = "macos"))]
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
            // 串流畫面要在最前面：被別的視窗蓋住時 macOS 會停止更新它，畫面就卡住
            if on { ctx.send_viewport_cmd(egui::ViewportCommand::Focus); }
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(!on));
            if !on { self.disp_tex = None; self.yuv_dims = None; }
        }
        if !on { return false; }
        // 選單列剛隱藏時 macOS 還會把視窗限制在選單列下面：前幾個畫面持續把視窗推到最上面
        #[cfg(target_os = "macos")]
        {
            // 任務控制、切桌面回來時 macOS 可能把視窗挪開：串流期間視窗不在螢幕原點就拉回來蓋滿
            let (w, h) = plat::screen_size();
            let off = ctx.input(|i| i.viewport().outer_rect).map_or(true, |r| r.min.x.abs() > 0.5 || r.min.y.abs() > 0.5 || (r.width() - w as f32).abs() > 1.0);
            if self.disp_fix > 0 { self.disp_fix -= 1; }
            if off && (self.disp_fix > 0 || plat::app_active()) {
                plat::set_kiosk(true);
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(0.0, 0.0)));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w as f32, h as f32)));
                ctx.request_repaint();
            }
        }
        let Some(rx) = display::rx() else { return false };
        // 每次畫面更新畫一張；後面還有排隊的就馬上要求下一次更新
        // 遊戲模式：只畫最新的一張（排隊的舊畫格直接丟），操作到畫面的延遲最短；平常照順序畫比較順
        let latest = self.shared.lock().game;
        let (fresh, more) = { let mut q = rx.frame.lock().unwrap(); if latest { while q.len() > 1 { q.pop_front(); } } let f = q.pop_front(); (f, !q.is_empty()) };
        if more { ctx.request_repaint(); }
        let mut shown = None;
        // 量：兩次畫面更新的間隔、上傳畫格到顯示卡花的時間
        let tnow = std::time::Instant::now();
        if let Some(p) = self.ui_prev { let d = tnow.duration_since(p).as_secs_f32() * 1000.0; self.ui_max = self.ui_max.max(d); if d < 200.0 { self.ui_sum += d; self.ui_n += 1; } }
        self.ui_prev = Some(tnow);
        if let Some(f) = fresh.as_ref() {
            // 解碼完到現在畫：等了多久（加上螢幕下一次更新大約再半格）
            let us = f.at.elapsed().as_micros() as f32;
            let old = display::SHOW_US.load(std::sync::atomic::Ordering::Relaxed) as f32;
            display::SHOW_US.store(if old == 0.0 { us } else { old * 0.9 + us * 0.1 } as u32, std::sync::atomic::Ordering::Relaxed);
        }
        let fresh = match fresh {
            Some(f) if f.nv12 => {
                self.yuv_dims = Some([f.w, f.h]);
                shown = Some((f.id, f.ts));
                static RANGE: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);
                if RANGE.swap(f.full as i8, std::sync::atomic::Ordering::Relaxed) != f.full as i8 {
                    self.shared.log(format!("Mac 硬體解碼：NV12 {}×{}，{}，由顯示卡轉色", f.w, f.h, if f.full { "完整範圍 0～255" } else { "影像範圍 16～235" }));
                }
                self.disp_yuv.set(f.w, f.h, f.full, f.px);
                self.up_sum += self.disp_yuv.up_ms();
                None
            }
            x => x,
        };
        if let Some(f) = fresh {
            self.yuv_dims = None;
            let tu = std::time::Instant::now();
            let img = egui::ColorImage::new([f.w, f.h], f.px);
            match self.disp_tex.as_mut() {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.disp_tex = Some(ctx.load_texture("kvmesh_display", img, egui::TextureOptions::LINEAR)),
            }
            shown = Some((f.id, f.ts));
            self.up_sum += tu.elapsed().as_secs_f32() * 1000.0;
        }
        let r = ui.max_rect().expand(20.0);
        ui.painter().rect_filled(r, 0.0, Color32::BLACK);
        let dims = self.yuv_dims.or_else(|| self.disp_tex.as_ref().map(|t| t.resolution()));
        if let Some([tw, th]) = dims {
            // 等比例置中（Windows 16:9 投到 Mac 16:10 時不拉伸）；有瀏海時從黑帶下面開始，狀態顯示在瀏海兩邊
            let mut full = ctx.content_rect();
            full.min.y += plat::notch().0;
            let s = (full.width() / tw as f32).min(full.height() / th as f32);
            let dst = egui::Rect::from_center_size(full.center(), Vec2::new(tw as f32 * s, th as f32 * s));
            self.disp_rect = dst;
            *display::VIEW_RECT.lock().unwrap() = [dst.left(), dst.top(), dst.width(), dst.height()];
            match (&self.disp_tex, self.yuv_dims) {
                (_, Some(_)) => self.disp_yuv.paint(ui.painter(), dst),
                (Some(t), None) => { ui.painter().image(t.id(), dst, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE); }
                _ => {}
            }
        }
        // 量畫面間隔（卡頓）
        let now = std::time::Instant::now();
        if shown.is_some() {
            if let Some(t) = self.disp_last { self.disp_gap = self.disp_gap.max(now.duration_since(t).as_secs_f32() * 1000.0); }
            self.disp_last = Some(now);
            self.disp_n += 1;
        }
        if now.duration_since(self.disp_win).as_secs() >= 5 {
            let (_, dec) = *rx.stat.lock().unwrap();
            #[cfg(windows)]
            let split = { use std::sync::atomic::Ordering::Relaxed; t!("（送入 {}、取出 {}、轉色 {} ms）", format!("{:.1}", mfdec::T_IN.load(Relaxed) as f32 / 1000.0), format!("{:.1}", mfdec::T_OUT.load(Relaxed) as f32 / 1000.0), format!("{:.1}", mfdec::T_CONV.load(Relaxed) as f32 / 1000.0)) };
            #[cfg(not(windows))]
            let split = String::new();
            self.shared.log(t!("延伸螢幕顯示：{} fps，解碼 {} ms{}，最長間隔 {} ms", format!("{:.0}", self.disp_n as f32 / now.duration_since(self.disp_win).as_secs_f32()), format!("{dec:.1}"), split, format!("{:.0}", self.disp_gap)));
            self.shared.log(format!("延伸螢幕畫面更新：平均每 {:.1} ms 一次，最長 {:.0} ms，上傳畫格 {:.1} ms", self.ui_sum / self.ui_n.max(1) as f32, self.ui_max, self.up_sum / self.disp_n.max(1) as f32));
            self.ui_max = 0.0;
            self.ui_sum = 0.0; self.ui_n = 0; self.up_sum = 0.0;
            self.disp_fps = self.disp_n as f32 / now.duration_since(self.disp_win).as_secs_f32();
            self.disp_n = 0; self.disp_gap = 0.0; self.disp_win = now;
        }
        if let Some((id, ts)) = shown { rx.shown(id, ts); }
        // 游標：主控端直接用自己知道的位置畫，沒有網路與編碼延遲
        if let Some((x, y)) = server::view_cursor() {
            let p = egui::pos2(x, y);
            let s = 1.25;
            let pts: Vec<egui::Pos2> = [(0.0, 0.0), (0.0, 17.0), (4.5, 13.0), (7.5, 19.5), (10.0, 18.5), (7.0, 12.0), (12.5, 12.0)]
                .iter().map(|(dx, dy)| p + Vec2::new(dx * s, dy * s)).collect();
            // 箭頭不是凸多邊形：分成箭頭（三角形）和尾巴（四邊形）兩塊填色，再描白邊
            ui.painter().add(egui::Shape::convex_polygon(vec![pts[0], pts[1], pts[6]], Color32::BLACK, egui::Stroke::NONE));
            ui.painter().add(egui::Shape::convex_polygon(vec![pts[2], pts[3], pts[4], pts[5]], Color32::BLACK, egui::Stroke::NONE));
            ui.painter().add(egui::Shape::closed_line(pts, egui::Stroke::new(1.2, Color32::WHITE)));
            ctx.request_repaint();
        }
        self.stream_overlay(ui);
        true
    }

    #[allow(deprecated)]
    /// 串流中的靈動島：平常是畫面上方正中間的黑色膠囊（名稱、張數、連線狀態），
    /// 點一下用彈簧動畫展開成選項卡片；Esc 或點上方標題收合。主控端也可以按 Ctrl+Alt+S 叫出
    fn stream_overlay(&mut self, ui: &mut egui::Ui) {
        use std::sync::atomic::Ordering::SeqCst;
        let ctx = ui.ctx().clone();
        let (is_master, peer) = { let st = self.shared.lock(); (st.is_master, st.active.clone().filter(|a| a != "本機")) };
        let name = peer.clone().unwrap_or_else(|| t!("對方").to_string());
        let panel = display::PANEL.load(SeqCst);
        // 彈簧動畫（參考 boring.notch 的手感：展開反應 0.42 秒、阻尼 0.8 會稍微彈一下；收合 0.45 秒、阻尼 1 不回彈）
        let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.05);
        let target = if panel { 1.0 } else { 0.0 };
        let (resp, damp) = if panel { (0.42f32, 0.8f32) } else { (0.45, 1.0) };
        let k = (2.0 * std::f32::consts::PI / resp).powi(2);
        let c = 4.0 * std::f32::consts::PI * damp / resp;
        for _ in 0..4 {
            let h = dt / 4.0;
            let a = -k * (self.isl_x - target) - c * self.isl_v;
            self.isl_v += a * h;
            self.isl_x += self.isl_v * h;
        }
        if (self.isl_x - target).abs() < 0.001 && self.isl_v.abs() < 0.01 { self.isl_x = target; self.isl_v = 0.0; } else { ctx.request_repaint(); }
        let s = self.isl_x.max(0.0);
        let content_a = ((s - 0.6) / 0.4).clamp(0.0, 1.0);
        // 瀏海：黑帶高度、瀏海左右緣（沒有瀏海時高度 0：平常完全隱藏，游標碰到上緣才滑出來）
        let (nh, nl, nr) = plat::notch();
        let has_notch = nh > 0.0;
        let scr = ctx.content_rect();
        let cx = if has_notch { (nl + nr) / 2.0 } else { scr.center().x };
        // 右邊狀態文字多長，收合的黑帶就多寬（最寬到螢幕邊）；還是放不下就排成兩行、字小一點
        let hud = hud_text(self.cfg.disp_hud, self.disp_fps);
        let max_side = ((scr.width() - (nr - nl)) / 2.0 - 8.0).max(150.0);
        let one_w = ctx.fonts_mut(|f| f.layout_no_wrap(hud.clone(), egui::FontId::monospace(12.0), Color32::WHITE).size().x);
        let (hud, hud_font, hud_w) = if one_w + 24.0 <= max_side || !has_notch { (hud, 12.0, one_w) } else {
            let parts: Vec<&str> = hud.split(" · ").collect();
            let mid = (parts.len() + 1) / 2;
            let two = format!("{}\n{}", parts[..mid].join(" · "), parts[mid..].join(" · "));
            let w2 = ctx.fonts_mut(|f| f.layout_no_wrap(two.clone(), egui::FontId::monospace(10.5), Color32::WHITE).size().x);
            (two, 10.5, w2)
        };
        let side = (hud_w + 24.0).clamp(150.0, max_side);
        // 收合時佔用的區域：瀏海加左右兩邊的狀態文字（Windows：上緣一條細區域，碰到才出現）
        let (cw, ch) = if has_notch { (nr - nl + side * 2.0, nh) } else { (260.0f32, 30.0f32) };
        let shown = has_notch || display::MENU.load(SeqCst) || s > 0.01;
        let ew = 420.0f32;
        let eh = (if has_notch { nh } else { 0.0 }) + self.island_h.max(120.0);
        let w = cw + (ew - cw) * s;
        let h = ch + (eh - ch) * s;
        let top = scr.top();
        let rect = egui::Rect::from_min_size(egui::pos2(cx - w / 2.0, top), Vec2::new(w, h.max(1.0)));
        let radius = (h / 2.0).min(10.0 + 18.0 * s);
        let corners = egui::CornerRadius { nw: 0, ne: 0, sw: radius as u8, se: radius as u8 };
        // 偵測區：游標碰到這裡就把游標交回本機（Windows 沒顯示時是上緣 6 點高的一條）
        let hot_h = if shown { if panel { h } else { ch } } else { 6.0 };
        *display::PILL_RECT.lock().unwrap() = [cx - cw / 2.0, top, cw, hot_h];
        let mut close = false;
        let mut changed = false;
        let mut stop = false;
        let mut home = false;
        let mut toggle = false;
        let mut hud_changed = false;
        if !shown { return; }
        egui::Area::new(egui::Id::new("kv_island_area")).order(egui::Order::Foreground).fixed_pos(rect.min).show(&ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(rect.size(), egui::Sense::click());
            let p = ui.painter();
            // 純黑本體：上緣貼齊螢幕頂端、只有下面圓角，跟瀏海連成一塊；有瀏海時收合狀態就是那條黑帶本身
            if s > 0.02 { p.rect_filled(r.translate(Vec2::new(0.0, 5.0)), corners, Color32::from_black_alpha((70.0 * s) as u8)); }
            if !has_notch || s > 0.001 { p.rect_filled(r, corners, Color32::BLACK); }
            // 收合時的內容：燈號＋名稱在瀏海左邊、張數在右邊（沒有瀏海時排在膠囊裡）
            let pill_a = (1.0 - s / 0.35).clamp(0.0, 1.0);
            if pill_a > 0.0 {
                let a = (pill_a * 255.0) as u8;
                let fps = self.disp_fps;
                let dot = if fps >= 50.0 { Color32::from_rgb(52, 199, 89) } else if fps >= 20.0 { Color32::from_rgb(255, 204, 0) } else { Color32::from_rgb(255, 69, 58) };
                let cy = top + ch / 2.0;
                let (lx, rx) = if has_notch { (nl - 12.0, nr + 12.0) } else { (r.center().x - 6.0, r.center().x + 6.0) };
                let ng = p.layout_no_wrap(name.clone(), egui::FontId::proportional(13.0), Color32::from_white_alpha(a));
                let nx = if has_notch { lx - ng.size().x } else { r.left() + 30.0 };
                p.galley(egui::pos2(nx, cy - ng.size().y / 2.0), ng, Color32::WHITE);
                p.circle_filled(egui::pos2(nx - 10.0, cy), 4.0, dot.gamma_multiply(pill_a));
                let fx = if has_notch { rx } else { r.right() - 16.0 };
                let al = if has_notch { egui::Align2::LEFT_CENTER } else { egui::Align2::RIGHT_CENTER };
                p.text(egui::pos2(fx, cy), al, hud.clone(), egui::FontId::monospace(hud_font), Color32::from_white_alpha((a as f32 * 0.8) as u8));
                let _ = (lx, rx);
            }
            if !panel && resp.clicked() { toggle = true; }
            // 展開時的內容
            if content_a > 0.0 {
                let mut inner = r.shrink2(Vec2::new(18.0, 14.0));
                if has_notch { inner.min.y += nh - 6.0; }
                let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
                cui.multiply_opacity(content_a);
                cui.visuals_mut().override_text_color = Some(Color32::from_gray(235));
                cui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::from_gray(38);
                cui.visuals_mut().widgets.hovered.weak_bg_fill = Color32::from_gray(55);
                cui.visuals_mut().widgets.active.weak_bg_fill = Color32::from_gray(70);
                cui.visuals_mut().selection.bg_fill = Color32::from_rgb(10, 132, 255);
                cui.visuals_mut().window_fill = Color32::from_gray(28);
                cui.visuals_mut().extreme_bg_color = Color32::from_gray(28);
                let y0 = cui.cursor().top();
                let head = cui.horizontal(|ui| {
                    ui.label(egui::RichText::new(t!("{} 的畫面", name)).strong().size(16.0).color(Color32::WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let dec = display::rx().map_or(0.0, |r| r.stat.lock().unwrap().1);
                        ui.label(egui::RichText::new(format!("{:.0} fps · {dec:.1} ms", self.disp_fps)).monospace().size(12.0).color(Color32::from_gray(160)));
                    });
                }).response;
                if head.interact(egui::Sense::click()).clicked() { close = true; }
                if is_master {
                    cui.add_space(10.0);
                    cui.horizontal_wrapped(|ui| {
                        for (i, n) in [t!("自動"), t!("遊戲"), t!("流暢優先"), t!("畫質優先"), t!("靜態畫面")].iter().enumerate() {
                            let i = PRESET_ORDER[i];
                            let b = egui::Button::selectable(self.cfg.disp_preset == i, egui::RichText::new(*n).size(13.0)).corner_radius(12.0).min_size(Vec2::new(66.0, 26.0));
                            if ui.add(b).clicked() && self.cfg.disp_preset != i {
                                // 「遊戲」就是遊戲模式：選它就開，換成別的就關
                                if i == 4 { server::set_game_from_ui(true); } else if self.cfg.disp_preset == 4 { server::set_game_from_ui(false); }
                                self.cfg.disp_preset = i; changed = true;
                            }
                        }
                    });
                    cui.add_space(8.0);
                    egui::Grid::new("island_opts").num_columns(2).spacing([12.0, 8.0]).show(&mut cui, |ui| {
                        let auto = t!("依用途自動").to_string();
                        let res = [auto.clone(), t!("原生").to_string(), "1080p".into(), "900p".into(), "720p".into()];
                        ui.label(t!("解析度"));
                        egui::ComboBox::from_id_salt("i_res").width(150.0).selected_text(res[self.cfg.disp_res.min(4) as usize].clone()).show_ui(ui, |ui| {
                            for (i, r) in res.iter().enumerate() { changed |= ui.selectable_value(&mut self.cfg.disp_res, i as u8, r.clone()).changed(); }
                        });
                        ui.end_row();
                        let fl = |f: u32| if f == 0 { auto.clone() } else { format!("{f} fps") };
                        ui.label(t!("幀率"));
                        egui::ComboBox::from_id_salt("i_fps").width(150.0).selected_text(fl(self.cfg.disp_fps)).show_ui(ui, |ui| {
                            for f in [0u32, 120, 60, 30, 15] { changed |= ui.selectable_value(&mut self.cfg.disp_fps, f, fl(f)).changed(); }
                        });
                        ui.end_row();
                        let ml = |m: u32| if m == 0 { auto.clone() } else { format!("{m} Mbps") };
                        ui.label(t!("碼率"));
                        egui::ComboBox::from_id_salt("i_mbps").width(150.0).selected_text(ml(self.cfg.disp_mbps)).show_ui(ui, |ui| {
                            for m in MBPS { changed |= ui.selectable_value(&mut self.cfg.disp_mbps, m, ml(m)).changed(); }
                        });
                        ui.end_row();
                        ui.label(t!("聲音"));
                        egui::ComboBox::from_id_salt("i_audio").width(150.0).selected_text(audio_label(self.cfg.disp_audio)).show_ui(ui, |ui| {
                            for v in [0u8, 1, 2] { changed |= ui.selectable_value(&mut self.cfg.disp_audio, v, audio_label(v)).changed(); }
                        });
                        ui.end_row();
                        ui.label(t!("編碼"));
                        egui::ComboBox::from_id_salt("i_enc").width(150.0).selected_text(enc_label(self.cfg.disp_enc)).show_ui(ui, |ui| {
                            for v in [0u8, 1, 2] { changed |= ui.selectable_value(&mut self.cfg.disp_enc, v, enc_label(v)).changed(); }
                        });
                        ui.end_row();
                        ui.label(t!("解碼"));
                        egui::ComboBox::from_id_salt("i_dec").width(150.0).selected_text(dec_label(self.cfg.disp_dec)).show_ui(ui, |ui| {
                            for v in [0u8, 1, 2] { if ui.selectable_value(&mut self.cfg.disp_dec, v, dec_label(v)).changed() { display::DEC_MODE.store(v, std::sync::atomic::Ordering::SeqCst); hud_changed = true; } }
                        });
                        ui.end_row();
                    });
                    // 遊戲：在這裡直接開關遊戲模式、把這台設成遊戲電腦、效能浮層
                    cui.add_space(6.0);
                    cui.label(egui::RichText::new(t!("遊戲")).size(12.0).color(Color32::from_gray(160)));
                    cui.horizontal_wrapped(|ui| {
                        let g = self.shared.lock().game;
                        if ui.add(egui::Button::selectable(g, if g { t!("遊戲模式：開") } else { t!("遊戲模式：關") })).clicked() { server::set_game_from_ui(!g); }
                        if let Some(v) = server::viewing() {
                            let mut on = self.cfg.game_peers.contains(&v);
                            if ui.checkbox(&mut on, t!("設為遊戲電腦")).changed() {
                                if on { self.cfg.game_peers.push(v.clone()); self.cfg.display_peers.retain(|x| x != &v); } else { self.cfg.game_peers.retain(|x| x != &v); }
                                hud_changed = true;
                            }
                        }
                        if ui.checkbox(&mut self.cfg.overlay_on, t!("效能浮層")).changed() { hud_changed = true; }
                        if ui.checkbox(&mut self.cfg.game_fullnet, t!("全速網路")).changed() { hud_changed = true; }
                    });
                    cui.add_space(6.0);
                    cui.label(egui::RichText::new(t!("收合時顯示")).size(12.0).color(Color32::from_gray(160)));
                    cui.horizontal_wrapped(|ui| {
                        if ui.small_button(t!("各環節毫秒")).clicked() { self.cfg.disp_hud ^= HUD_STAGES; if self.cfg.disp_hud & HUD_STAGES != 0 { self.cfg.disp_hud |= HUD_STAGES; } hud_changed = true; }
                        let all = HUD_ITEMS.iter().fold(0, |m, (b, _)| m | b);
                        if ui.small_button(if self.cfg.disp_hud & all == all { t!("全不選") } else { t!("全選") }).clicked() { self.cfg.disp_hud = if self.cfg.disp_hud & all == all { 1 } else { all }; hud_changed = true; }
                        for (bit, name) in HUD_ITEMS {
                            let mut on = self.cfg.disp_hud & bit != 0;
                            if ui.checkbox(&mut on, crate::i18n::tr(name)).changed() {
                                if on { self.cfg.disp_hud |= bit } else { self.cfg.disp_hud &= !bit }
                                hud_changed = true;
                            }
                        }
                    });
                    cui.add_space(2.0);
                    cui.label(egui::RichText::new(t!("改了立刻套用，畫面會重新連一下")).size(11.0).color(Color32::from_gray(130)));
                }
                cui.add_space(10.0);
                cui.horizontal(|ui| {
                    let pillb = |s: String| egui::Button::new(egui::RichText::new(s).size(13.0)).corner_radius(13.0).min_size(Vec2::new(0.0, 28.0));
                    if ui.add(pillb(t!("繼續操作（Esc）").to_string())).clicked() { close = true; }
                    if is_master && peer.is_some() && ui.add(pillb(t!("回到本機").to_string())).clicked() { home = true; }
                    if is_master && peer.is_some() && ui.add(pillb(t!("停止取得畫面").to_string()).fill(Color32::from_rgb(120, 30, 30))).clicked() { stop = true; }
                });
                // 記下內容實際高度，下次展開剛好包住
                let used = cui.min_rect().bottom() - y0 + 30.0;
                if panel && s >= 0.99 && (used - self.island_h).abs() > 1.0 { self.island_h = used; ctx.request_repaint(); }
            }
        });
        if toggle {
            if is_master && !display::MENU.load(SeqCst) { server::stream_menu(true); }
            if !is_master { display::MENU.store(true, SeqCst); }
            display::PANEL.store(true, SeqCst);
        }
        // 用系統的游標位置：游標剛被移過來時 egui 還沒收到移動事件，位置是舊的
        let pointer = { let (x, y) = plat::cursor(); Some(egui::pos2(x as f32, y as f32)) };
        let settled = display::MENU_AT.lock().unwrap().map_or(true, |t| t.elapsed().as_millis() > 250);
        // 游標只是停在靈動島上（沒展開）：一離開就回到對方畫面繼續操作
        if is_master && display::MENU.load(SeqCst) && !display::PANEL.load(SeqCst) && !display::AWAY.load(SeqCst) {
            if let Some(p) = pointer { if settled && !display::on_pill(p.x, p.y) { server::resume_at(p.x, p.y); } }
            ctx.request_repaint();
            return;
        }
        if !panel { return; }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { close = true; }
        if changed {
            self.commit();
            server::recast();
        } else if hud_changed { self.commit(); }
        if home {
            let (w, h) = plat::screen_size();
            server::leave_to_local(w / 2, h / 2);
        } else if stop {
            server::end_view();
        } else if close {
            if is_master {
                match pointer { Some(p) => server::resume_at(p.x, p.y), None => server::stream_menu(false) }
            } else { display::MENU.store(false, SeqCst); display::PANEL.store(false, SeqCst); }
        }
    }

    fn commit(&mut self) {
        let (layout_changed, is_master) = {
            let mut st = self.shared.lock();
            if st.cfg == self.cfg { return; }
            let changed = st.cfg.layout != self.cfg.layout;
            st.cfg = self.cfg.clone();
            save_config(&self.cfg);
            (changed, st.is_master)
        };
        // 佈局改了就同步給其他電腦（被控端先送到主控，主控再轉給大家）
        if layout_changed && self.started {
            if is_master { server::broadcast_layout(None); }
            else { client::send_to_master(&Msg::Layout { layout: self.cfg.layout.clone() }); }
        }
    }

    fn layout_ui(&mut self, ui: &mut egui::Ui) {
        {
            let st = self.shared.lock();
            if st.layout_rev != self.layout_rev {
                self.layout_rev = st.layout_rev;
                self.cfg.layout = st.cfg.layout.clone();
            }
        }
        let cell = Vec2::new(120.0, 72.0);
        let (resp, painter) = ui.allocate_painter(Vec2::new(cell.x * COLS as f32, cell.y * ROWS as f32), Sense::hover());
        let o = resp.rect.min;
        painter.rect_filled(resp.rect, 8.0, ui.visuals().extreme_bg_color);
        for c in 0..=COLS {
            let x = o.x + c as f32 * cell.x;
            painter.line_segment([Pos2::new(x, o.y), Pos2::new(x, resp.rect.max.y)], Stroke::new(1.0, Color32::from_gray(60)));
        }
        for r in 0..=ROWS {
            let y = o.y + r as f32 * cell.y;
            painter.line_segment([Pos2::new(o.x, y), Pos2::new(resp.rect.max.x, y)], Stroke::new(1.0, Color32::from_gray(60)));
        }

        // 畫面上要出現的機器：本機 + 所有被控端 + 佈局裡已存在的
        let (peers, active) = { let st = self.shared.lock(); (st.peers.clone(), st.active.clone()) };
        let mut names: Vec<String> = vec![self.cfg.name.clone()];
        for (n, p) in &peers { if p.role == "client" && !names.contains(n) { names.push(n.clone()); } }
        for n in self.cfg.layout.keys() { if !names.contains(n) { names.push(n.clone()); } }
        for n in &names {
            if !self.cfg.layout.contains_key(n) {
                let free = free_cell(&self.cfg.layout, if *n == self.cfg.name { (2, 1) } else { (3, 1) });
                self.cfg.layout.insert(n.clone(), free);
            }
        }

        let mut drop_to: Option<(String, (i32, i32))> = None;
        let mut remove: Option<String> = None;
        for n in &names {
            let (c, r) = self.cfg.layout[n];
            let mut rect = Rect::from_min_size(o + Vec2::new(c as f32 * cell.x, r as f32 * cell.y), cell).shrink(6.0);
            if let Some((d, off)) = &self.drag { if d == n { rect = rect.translate(*off); } }
            let resp = ui.interact(rect, ui.scope_id().with(("cell", n)), Sense::click_and_drag());
            if resp.drag_started() { self.drag = Some((n.clone(), Vec2::ZERO)); }
            if resp.dragged() { if let Some((_, off)) = &mut self.drag { *off += resp.drag_delta(); } }
            if resp.drag_stopped() {
                let p = rect.center() - o;
                let cell_pos = ((p.x / cell.x).floor() as i32, (p.y / cell.y).floor() as i32);
                if (0..COLS).contains(&cell_pos.0) && (0..ROWS).contains(&cell_pos.1) { drop_to = Some((n.clone(), cell_pos)); }
                self.drag = None;
            }
            let me = *n == self.cfg.name;
            let p = peers.get(n);
            let online = me || p.map_or(false, |p| p.connected);
            let is_active = if me { active.is_none() } else { active.as_deref() == Some(n.as_str()) };
            let fill = if is_active { Color32::from_rgb(40, 140, 90) } else if online { Color32::from_rgb(45, 90, 160) } else { Color32::from_gray(70) };
            painter.rect_filled(rect, 8.0, fill);
            if is_active { painter.rect_stroke(rect, 8.0, Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside); }
            let os = if me { this_os() } else { p.map_or("", |p| p.os.as_str()) };
            let icon = match os { "mac" => "Mac", "win" => "Win", _ => "" };
            // 名稱放得下就一行，太長自動換行（最多兩行，再長才用 … 收尾）
            let lay = |size: f32| {
                let mut job = egui::text::LayoutJob::simple(n.clone(), FontId::proportional(size), Color32::WHITE, rect.width() - 10.0);
                job.wrap.max_rows = 2;
                job.wrap.break_anywhere = true;
                job.halign = egui::Align::Center;
                ui.fonts_mut(|f| f.layout_job(job))
            };
            // 一行放得下用 13 號字；要換行就縮成 11.5 號，兩行加狀態列才塞得進方塊
            let mut name_g = lay(13.0);
            if name_g.rows.len() > 1 { name_g = lay(11.5); }
            let total = name_g.size().y + 13.0;
            // 上面一排留給標識（主控、延伸螢幕、遊戲），名稱從標識下面開始，但不超出方塊底部
            let top = (rect.center().y - total / 2.0 + 4.0).max(rect.top() + 16.0).min(rect.bottom() - total - 2.0);
            painter.galley(egui::pos2(rect.center().x, top), name_g.clone(), Color32::WHITE);
            // 主控標識
            let is_ctrl = if me { self.shared.lock().is_master } else { p.map_or(false, |p| p.role == "server") };
            if is_ctrl {
                let tg = ui.fonts_mut(|f| f.layout_no_wrap(t!("主控").into(), FontId::proportional(10.0), Color32::from_rgb(40, 30, 0)));
                let br = Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + 9.0), tg.size() + Vec2::new(10.0, 2.0));
                painter.rect_filled(br, 6.0, GOLD);
                painter.galley(br.center() - tg.size() / 2.0, tg, Color32::BLACK);
            }
            let seen = p.map_or(false, |p| p.last_seen.map_or(false, |t| t.elapsed().as_secs() < 8));
            let any_master = self.shared.lock().is_master || peers.values().any(|p| p.role == "server");
            let sub = if me { t!("本機").to_string() } else if online { format!("{icon} {}", t!("已連線")) }
                else if seen && !any_master { format!("{icon} {}", t!("待命（等待主控）")) }
                else if seen { format!("{icon} {}", t!("連線中…")) } else { format!("{icon} {}", t!("離線")) };
            painter.text(egui::pos2(rect.center().x, top + name_g.size().y + 1.0), Align2::CENTER_TOP, sub, FontId::proportional(11.0), Color32::from_gray(220));
            if !me {
                let mut is_game = self.cfg.game_peers.contains(n);
                resp.context_menu(|ui| {
                    let mut is_disp = self.cfg.display_peers.contains(n);
                    if ui.checkbox(&mut is_disp, if cfg!(windows) { t!("投屏（把這台的畫面串流過去，用這台鍵鼠）") } else { t!("延伸螢幕（Mac 主控把畫面串流過去，用主控鍵鼠）") }).changed() {
                        if is_disp { self.cfg.display_peers.push(n.clone()); self.cfg.game_peers.retain(|g| g != n); } else { self.cfg.display_peers.retain(|g| g != n); }
                        ui.close();
                    }
                    // 取得畫面是一次性的動作：按下去就開始，結束按鈕或熱鍵結束
                    if server::viewing().as_ref() == Some(n) {
                        if ui.button(t!("結束取得畫面")).clicked() { server::end_view(); ui.close(); }
                    } else if ui.add_enabled(online, egui::Button::new(t!("取得畫面（串流過來，滑鼠鎖在它的畫面裡）"))).clicked() {
                        server::view_now(n);
                        ui.close();
                    }
                    if ui.checkbox(&mut is_game, t!("遊戲電腦（取得畫面時自動鎖定）")).changed() {
                        if is_game { self.cfg.game_peers.push(n.clone()); self.cfg.display_peers.retain(|g| g != n); } else { self.cfg.game_peers.retain(|g| g != n); }
                        ui.close();
                    }
                    if !online && ui.button(t!("從佈局移除")).clicked() { remove = Some(n.clone()); ui.close(); }
                });
                if self.cfg.display_peers.contains(n) { painter.text(rect.left_top() + Vec2::new(6.0, 6.0), Align2::LEFT_TOP, t!("延伸螢幕"), FontId::proportional(10.0), Color32::from_rgb(140, 200, 255)); }
                if server::viewing().as_ref() == Some(n) { painter.text(rect.left_top() + Vec2::new(6.0, 6.0), Align2::LEFT_TOP, t!("取得畫面中"), FontId::proportional(10.0), Color32::from_rgb(140, 200, 255)); }
                if is_game { painter.text(rect.right_top() + Vec2::new(-6.0, 6.0), Align2::RIGHT_TOP, t!("遊戲"), FontId::proportional(10.0), Color32::from_rgb(255, 210, 120)); }
            }
        }
        if let Some((n, pos)) = drop_to {
            let old = self.cfg.layout[&n];
            if let Some(other) = self.cfg.layout.iter().find(|(k, v)| **v == pos && **k != n).map(|(k, _)| k.clone()) {
                self.cfg.layout.insert(other, old); // 交換位置
            }
            self.cfg.layout.insert(n, pos);
        }
        if let Some(n) = remove { self.cfg.layout.remove(&n); }
    }
}

fn free_cell(layout: &std::collections::HashMap<String, (i32, i32)>, start: (i32, i32)) -> (i32, i32) {
    let used: Vec<_> = layout.values().collect();
    for i in 0..(COLS * ROWS) {
        let idx = (start.1 * COLS + start.0 + i) % (COLS * ROWS);
        let p = (idx % COLS, idx / COLS);
        if !used.contains(&&p) { return p; }
    }
    start
}

fn mod_combo(ui: &mut egui::Ui, id: &str, from: Mod, src_os: &str, dst_os: &str, val: &mut Mod) {
    ui.label(from.label(src_os));
    ui.label("→");
    egui::ComboBox::from_id_salt(id).selected_text(val.label(dst_os)).show_ui(ui, |ui| {
        for m in Mod::ALL { ui.selectable_value(val, m, m.label(dst_os)); }
    });
    ui.end_row();
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // 按關閉：有托盤就縮到背景，不結束
        if self._tray.is_some() && self.cfg.tray && ui.ctx().input(|i| i.viewport().close_requested()) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Visible(false));
            if !self.tray_hint { self.tray_hint = true; self.shared.log(t!("已縮到系統托盤，在背景繼續執行；從托盤圖示可重新打開或結束")); }
        }
        self.overlay(ui.ctx());
        if self.display_view(ui) { return; }
        // 主控狀態由引擎改寫，介面這邊跟著同步，避免存設定時蓋回舊值
        self.cfg.prefer_master = self.shared.lock().cfg.prefer_master;
        // 等使用者在系統設定勾選權限：每 2 秒自動重試
        if self.waiting_perm {
            if self.last_try.elapsed() > std::time::Duration::from_secs(2) { self.start(); }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            self.header(ui);
            ui.add_space(8.0);
            self.status_card(ui);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                for (i, n) in [t!("佈局"), t!("延伸螢幕"), t!("遊戲"), t!("設定"), t!("紀錄")].iter().enumerate() {
                    let b = egui::Button::selectable(self.tab == i as u8, egui::RichText::new(*n).size(15.0)).min_size(Vec2::new(78.0, 28.0));
                    if ui.add(b).clicked() { self.tab = i as u8; }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                match self.tab {
                    0 => self.tab_layout(ui),
                    1 => self.tab_display(ui),
                    2 => self.tab_game(ui),
                    3 => self.tab_settings(ui),
                    _ => self.tab_log(ui),
                }
            });
        });
        self.commit();
    }
}

// ---------------- 介面各區塊 ----------------
const GOOD: Color32 = Color32::from_rgb(90, 200, 130);
const WARN: Color32 = Color32::from_rgb(235, 190, 70);
const BAD: Color32 = Color32::from_rgb(230, 95, 85);
const GOLD: Color32 = Color32::from_rgb(240, 200, 80);
const BLUE: Color32 = Color32::from_rgb(140, 200, 255);

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(ui.visuals().faint_bg_color).stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(10.0).inner_margin(12.0).show(ui, |ui| { ui.set_width(ui.available_width()); add(ui); });
}

fn hint(ui: &mut egui::Ui, t: &str) { ui.label(egui::RichText::new(t).weak().size(12.0)); }
fn section(ui: &mut egui::Ui, t: &str) { ui.add_space(10.0); ui.label(egui::RichText::new(t).strong().size(15.0)); }
fn os_name(os: &str) -> &str { match os { "mac" => "Mac", "win" => "Windows", "android" => "Android", o => o } }

impl App {
    fn hk(&self, i: u8) -> String { self.cfg.hotkeys.get(i).label() }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("KVMesh").size(22.0).strong());
            ui.label(egui::RichText::new(&self.cfg.name).size(15.0).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.started { ui.colored_label(GOOD, t!("● 執行中")); }
                else if self.waiting_perm { ui.colored_label(WARN, t!("● 等待權限（請到系統設定允許輔助使用）")); }
                else {
                    if ui.button(t!("啟動")).clicked() { self.start(); }
                    ui.colored_label(Color32::GRAY, t!("○ 未啟動"));
                }
            });
        });
    }

    /// 最重要的放最上面：這台現在是什麼角色、在做什麼、一個主要按鈕
    fn status_card(&mut self, ui: &mut egui::Ui) {
        let (is_master, master, active, n_conn, dstat, game) = {
            let st = self.shared.lock();
            let master = st.peers.iter().find(|(_, p)| p.role == "server").map(|(n, _)| n.clone());
            let n_conn = st.peers.values().filter(|p| p.connected).count();
            (st.is_master, master, st.active.clone(), n_conn, st.display_stat.clone(), st.game)
        };
        let receiving = display::receiving();
        let (hk_home, hk_master) = (self.hk(0), self.hk(1));
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    let (title, color) = if receiving { (t!("這台正在當延伸螢幕").to_string(), BLUE) }
                        else if is_master { (t!("這台是主控").to_string(), GOLD) }
                        else if let Some(m) = &master { (t!("由 {} 控制", m), GOOD) }
                        else { (t!("還沒有主控").to_string(), WARN) };
                    ui.label(egui::RichText::new(title).size(18.0).strong().color(color));
                    let sub = if receiving {
                        let (fps, _) = display::rx().map(|r| *r.stat.lock().unwrap()).unwrap_or((0, 0.0));
                        t!("顯示主控的畫面 · {} fps · 用主控的鍵盤滑鼠操作", fps)
                    } else if is_master {
                        match &active {
                            Some(a) => format!("{}{}", t!("游標目前在 {}", a), if game { t!("（遊戲模式鎖定中）") } else { "" }),
                            None => t!("游標在本機 · 已連線 {} 台 · 滑鼠移到相鄰的邊就切過去", n_conn),
                        }
                    } else if master.is_some() { t!("這台的鍵盤滑鼠照常可用；想改用這台控制別台，按右邊的按鈕").into() }
                    else { t!("在有實體鍵盤滑鼠的那台按「成為主控」").into() };
                    hint(ui, &sub);
                    if let Some(s) = &dstat { ui.label(egui::RichText::new(t!("延伸螢幕：{}", display::pretty_stat(s))).size(12.0).color(BLUE)); }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.started && !is_master && !receiving {
                        let b = egui::Button::new(egui::RichText::new(t!("成為主控")).size(15.0).strong()).min_size(Vec2::new(110.0, 34.0));
                        if ui.add(b).on_hover_text(t!("快捷鍵 {}", hk_master)).clicked() { server::become_master(); }
                    }
                    if is_master && active.is_some() && ui.button(t!("回到本機")).on_hover_text(hk_home.as_str()).clicked() { server::go_home(); }
                });
            });
        });
    }

    fn tab_layout(&mut self, ui: &mut egui::Ui) {
        hint(ui, t!("拖動方塊排列位置，滑鼠移到相鄰的邊就切過去。方塊上按右鍵：設為延伸螢幕、遊戲電腦，或移除。"));
        ui.add_space(4.0);
        self.layout_ui(ui);
        hint(ui, &t!("緊急回到本機：{}", self.hk(0)));
        section(ui, t!("電腦清單"));
        let peers = self.shared.lock().peers.clone();
        if peers.is_empty() { hint(ui, t!("搜尋中…同區網或 Tailscale 上開著 KVMesh 的電腦會自動出現")); }
        egui::Grid::new("peers").striped(true).num_columns(5).spacing([14.0, 6.0]).show(ui, |ui| {
            let mut v: Vec<_> = peers.into_iter().collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            for (n, p) in v {
                let seen = p.last_seen.map_or(false, |t| t.elapsed().as_secs() < 8);
                let (t, c) = if p.connected { (t!("已連線"), GOOD) } else if seen { (t!("找到了"), WARN) } else { (t!("離線"), Color32::GRAY) };
                ui.colored_label(c, t);
                ui.label(egui::RichText::new(&n).strong());
                ui.label(format!("{}{}", os_name(&p.os), if p.role == "server" { t!("（主控）") } else { "" }));
                ui.label(format!("{}{}", p.ip, if p.tailscale { " (Tailscale)" } else { "" }));
                match p.rtt_ms {
                    Some(r) => { ui.colored_label(if r < 5.0 { GOOD } else if r < 30.0 { WARN } else { BAD }, format!("{r:.0} ms")); }
                    None => { ui.label(""); }
                }
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.manual_ip).hint_text(t!("找不到？輸入對方 IP")).desired_width(180.0));
            if ui.button(t!("加入")).clicked() && self.manual_ip.trim().parse::<std::net::IpAddr>().is_ok() {
                self.cfg.manual_peers.push(self.manual_ip.trim().into());
                self.manual_ip.clear();
            }
            let mut rm = None;
            for (i, ip) in self.cfg.manual_peers.iter().enumerate() {
                if ui.small_button(format!("{ip}  ×")).on_hover_text(t!("移除")).clicked() { rm = Some(i); }
            }
            if let Some(i) = rm { self.cfg.manual_peers.remove(i); }
        });
    }

    fn tab_display(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            if cfg!(windows) {
                ui.label(egui::RichText::new(t!("把這台 Windows 的畫面投到另一台電腦")).strong());
                hint(ui, t!("這台當主控時，主螢幕的畫面（鏡像）會串流到勾選的電腦全螢幕顯示，用這台的鍵盤滑鼠操作。目前用軟體編碼，畫面卡的話選「流暢優先」。"));
            } else {
                ui.label(egui::RichText::new(t!("把另一台電腦當這台 Mac 的第二個螢幕")).strong());
                hint(ui, t!("Mac 會多一個虛擬螢幕，畫面串流到那台全螢幕顯示；視窗可以直接拖過去，用這台的鍵盤滑鼠操作。目前只支援 Mac 當主控。"));
            }
        });
        section(ui, t!("要當延伸螢幕的電腦"));
        let peers: Vec<(String, bool, String)> = {
            let st = self.shared.lock();
            let mut v: Vec<_> = st.peers.iter().filter(|(n, _)| **n != st.cfg.name).map(|(n, p)| (n.clone(), p.connected, p.os.clone())).collect();
            v.sort();
            v
        };
        if peers.is_empty() { hint(ui, t!("還沒有找到其他電腦")); }
        for (n, conn, os) in peers {
            let mut on = self.cfg.display_peers.contains(&n);
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, egui::RichText::new(&n).strong()).changed() {
                    if on { self.cfg.display_peers.push(n.clone()); self.cfg.game_peers.retain(|g| g != &n); } else { self.cfg.display_peers.retain(|g| g != &n); }
                }
                hint(ui, &format!("{} · {}", os_name(&os), if conn { t!("已連線") } else { t!("未連線") }));
            });
        }
        section(ui, t!("用途"));
        let presets = [
            (t!("自動"), t!("依網路自動調整，適合大多數情況")),
            (t!("流暢優先"), t!("解析度 900p，網路差也順；適合打字、一般操作")),
            (t!("畫質優先"), t!("原生解析度、高碼率；適合同一個區網、看設計稿或影片")),
            (t!("靜態畫面"), t!("放歌、看文件、儀表板：字清楚、低幀率，畫面不動時幾乎不佔頻寬")),
            (t!("遊戲"), t!("開遊戲模式：最低延遲、只畫最新一張，滑鼠鎖在那台畫面；1080p、碼率 20～30 Mbps")),
        ];
        ui.horizontal_wrapped(|ui| {
            for i in PRESET_ORDER {
                let n = presets[i as usize].0;
                let b = egui::Button::selectable(self.cfg.disp_preset == i, egui::RichText::new(n).size(14.0)).min_size(Vec2::new(92.0, 30.0));
                if ui.add(b).clicked() { self.cfg.disp_preset = i; }
            }
        });
        hint(ui, presets[self.cfg.disp_preset.min(4) as usize].1);
        ui.add_space(6.0);
        egui::Grid::new("dispopt").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(t!("解析度"));
            let res = [t!("依用途自動"), t!("跟對方螢幕一樣（最清楚）"), "1080p", "900p", t!("720p（最省）")];
            egui::ComboBox::from_id_salt("dres").selected_text(res[self.cfg.disp_res.min(4) as usize]).show_ui(ui, |ui| {
                for (i, r) in res.iter().enumerate() { ui.selectable_value(&mut self.cfg.disp_res, i as u8, *r); }
            });
            ui.end_row();
            ui.label(t!("幀率上限"));
            let fl = |f: u32| if f == 0 { t!("依用途自動").to_string() } else { format!("{f} fps") };
            egui::ComboBox::from_id_salt("dfps").selected_text(fl(self.cfg.disp_fps)).show_ui(ui, |ui| {
                for f in [0u32, 120, 60, 30, 15, 5] { ui.selectable_value(&mut self.cfg.disp_fps, f, fl(f)); }
            });
            ui.end_row();
            ui.label(t!("碼率"));
            let ml = |m: u32| if m == 0 { t!("依用途自動").to_string() } else { format!("{m} Mbps") };
            egui::ComboBox::from_id_salt("dmbps").selected_text(ml(self.cfg.disp_mbps)).show_ui(ui, |ui| {
                for m in MBPS { ui.selectable_value(&mut self.cfg.disp_mbps, m, ml(m)); }
            });
            ui.end_row();
            ui.label(t!("聲音"));
            egui::ComboBox::from_id_salt("daudio").selected_text(audio_label(self.cfg.disp_audio)).show_ui(ui, |ui| {
                for v in [0u8, 1, 2] { ui.selectable_value(&mut self.cfg.disp_audio, v, audio_label(v)); }
            });
            ui.end_row();
            ui.label(t!("編碼"));
            egui::ComboBox::from_id_salt("denc").selected_text(enc_label(self.cfg.disp_enc)).show_ui(ui, |ui| {
                for v in [0u8, 1, 2] { ui.selectable_value(&mut self.cfg.disp_enc, v, enc_label(v)); }
            });
            ui.end_row();
            ui.label(t!("解碼"));
            egui::ComboBox::from_id_salt("ddec").selected_text(dec_label(self.cfg.disp_dec)).show_ui(ui, |ui| {
                for v in [0u8, 1, 2] { if ui.selectable_value(&mut self.cfg.disp_dec, v, dec_label(v)).changed() { display::DEC_MODE.store(v, std::sync::atomic::Ordering::SeqCst); } }
            });
            ui.end_row();
            ui.label(t!("靈動島顯示"));
            ui.horizontal_wrapped(|ui| {
                let all = HUD_ITEMS.iter().fold(0, |m, (b, _)| m | b);
                if ui.small_button(if self.cfg.disp_hud & all == all { t!("全不選") } else { t!("全選") }).clicked() { self.cfg.disp_hud = if self.cfg.disp_hud & all == all { 1 } else { all }; }
                if ui.small_button(t!("各環節毫秒")).clicked() { self.cfg.disp_hud |= HUD_STAGES; }
                for (bit, name) in HUD_ITEMS {
                    let mut on = self.cfg.disp_hud & bit != 0;
                    if ui.checkbox(&mut on, crate::i18n::tr(name)).changed() { if on { self.cfg.disp_hud |= bit } else { self.cfg.disp_hud &= !bit } }
                }
            });
            ui.end_row();
        });
        hint(ui, t!("改了會立刻套用，串流會重新連一下。走網際網路建議「自動」或「流暢優先」。"));
        if let Some(s) = self.shared.lock().display_stat.clone() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(t!("目前：{}", display::pretty_stat(&s))).color(BLUE));
        }
    }

    fn tab_game(&mut self, ui: &mut egui::Ui) {
        let (g, is_master, active) = { let st = self.shared.lock(); (st.game, st.is_master, st.active.clone()) };
        let hk_game = self.hk(2);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(t!("遊戲模式")).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if is_master { if g { t!("已開啟") } else { t!("開啟") } } else if g { t!("已鎖在這台") } else { t!("鎖在這台") };
                    let b = egui::Button::selectable(g, egui::RichText::new(label).size(14.0)).min_size(Vec2::new(100.0, 32.0));
                    let can = !is_master || active.is_some() || g;
                    let r = ui.add_enabled(can, b);
                    if !can { r.on_disabled_hover_text(t!("先把游標移到要玩的那台，或在下面勾選遊戲電腦")); }
                    else if r.clicked() {
                        if is_master { server::set_game_from_ui(!g); }
                        else if client::send_to_master(&Msg::GameMode { on: !g }) { self.shared.lock().game = !g; }
                        else { self.shared.log(t!("還沒有主控連進來，無法開啟遊戲模式")); }
                    }
                });
            });
            hint(ui, &t!("游標鎖在一台電腦，送原始相對移動、走最快的通道，FPS 遊戲可用。快捷鍵 {}", hk_game));
        });
        section(ui, t!("全速網路"));
        ui.checkbox(&mut self.cfg.game_fullnet, t!("遊戲模式時全速網路"));
        hint(ui, t!("開遊戲模式時暫停 AirDrop 掃描（它每隔幾秒會讓 Wi-Fi 停約 0.1 秒），碼率只在真的掉包時才降。第一次會請你輸入 Mac 密碼，關掉遊戲模式就恢復。"));
        section(ui, t!("穿越鍵"));
        ui.horizontal(|ui| {
            let names = if cfg!(target_os = "macos") { ["Command", "Option", "Control", "Shift"] } else { ["Win", "Alt", "Ctrl", "Shift"] };
            egui::ComboBox::from_id_salt("crossmod").selected_text(names[self.cfg.cross_mod.min(3) as usize])
                .show_ui(ui, |ui| { for (i, n) in names.iter().enumerate() { ui.selectable_value(&mut self.cfg.cross_mod, i as u8, *n); } });
        });
        hint(ui, t!("遊戲模式時滑鼠鎖在那台的畫面裡；按住穿越鍵、把滑鼠往某一邊推，才會換到那一邊的電腦。穿越鍵不會送到遊戲。"));
        section(ui, t!("遊戲電腦（取得畫面時自動鎖定）"));
        let names: Vec<String> = { let st = self.shared.lock(); let mut v: Vec<_> = st.peers.keys().filter(|n| **n != st.cfg.name).cloned().collect(); v.sort(); v };
        if names.is_empty() { hint(ui, t!("還沒有找到其他電腦")); }
        for n in names {
            let mut on = self.cfg.game_peers.contains(&n);
            if ui.checkbox(&mut on, &n).changed() {
                if on { self.cfg.game_peers.push(n.clone()); self.cfg.display_peers.retain(|g| g != &n); } else { self.cfg.game_peers.retain(|g| g != &n); }
            }
        }
        section(ui, t!("效能浮層"));
        let pos = [t!("左上"), t!("右上"), t!("左下"), t!("右下")];
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cfg.overlay_on, t!("遊戲模式時顯示"));
            ui.add_enabled_ui(self.cfg.overlay_on, |ui| {
                egui::ComboBox::from_id_salt("ovpos").selected_text(pos[self.cfg.overlay_pos.min(3) as usize])
                    .show_ui(ui, |ui| { for (i, n) in pos.iter().enumerate() { ui.selectable_value(&mut self.cfg.overlay_pos, i as u8, *n); } });
            });
        });
        hint(ui, t!("顯示在遊戲電腦的螢幕上：延遲、輸入頻率、最長間隔、掉包；滑鼠可穿透"));
    }

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        section(ui, t!("基本"));
        egui::Grid::new("basic").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Language / 語言");
            let cur = if self.cfg.lang.is_empty() { t!("自動（跟隨系統）").to_string() }
                else { i18n::CODES.iter().position(|c| *c == self.cfg.lang).map(|i| i18n::NAMES[i].to_string()).unwrap_or_default() };
            let before = self.cfg.lang.clone();
            let open = egui::ComboBox::from_id_salt("lang").selected_text(cur).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.cfg.lang, String::new(), t!("自動（跟隨系統）"));
                for (c, n) in i18n::CODES.iter().zip(i18n::NAMES) { ui.selectable_value(&mut self.cfg.lang, c.to_string(), n); }
            }).inner.is_some();
            // 選單裡有「한국어」：第一次打開時補載韓文字型
            if open && !WANT_KO.swap(true, std::sync::atomic::Ordering::Relaxed) { load_cjk_font(ui.ctx()); }
            if self.cfg.lang != before { i18n::set(&self.cfg.lang); load_cjk_font(ui.ctx()); }
            ui.end_row();
            ui.label(t!("本機名稱"));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.cfg.name).desired_width(180.0));
                if self.started && ui.small_button(t!("套用（重新啟動）")).clicked() {
                    self.commit();
                    if let Ok(exe) = std::env::current_exe() { let _ = std::process::Command::new(exe).spawn(); }
                    std::process::exit(0);
                }
            });
            ui.end_row();
            ui.label(t!("區網配對碼"));
            ui.add(egui::TextEdit::singleline(&mut self.cfg.pin).password(true).desired_width(180.0).hint_text(t!("留空＝不驗證")));
            ui.end_row();
        });
        hint(ui, t!("Tailscale 上的電腦一律免驗證；同一個區網的電腦要填相同的配對碼。"));

        section(ui, t!("快捷鍵"));
        self.hotkeys_ui(ui);

        section(ui, t!("啟動與背景"));
        ui.checkbox(&mut self.cfg.autostart, t!("打開程式就自動連線"));
        ui.checkbox(&mut self.cfg.tray, t!("關閉視窗時縮到系統托盤，在背景繼續執行"));
        ui.checkbox(&mut self.cfg.start_hidden, t!("打開時直接在背景執行（不顯示視窗）"));
        section(ui, t!("剪貼簿與檔案"));
        ui.checkbox(&mut self.cfg.sync_clipboard, t!("同步剪貼簿（文字與圖片）"));
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cfg.send_files, t!("跨電腦傳檔（複製後貼上，或拖著檔案越過邊緣）"));
            if ui.small_button(t!("開啟收件夾")).clicked() {
                let d = home_dir().join("Downloads").join("KVMesh");
                let _ = std::fs::create_dir_all(&d);
                plat::open_folder(&d);
            }
        });
        section(ui, t!("修飾鍵對應"));
        ui.horizontal(|ui| {
            if ui.button(t!("Cmd→Alt（預設）")).clicked() {
                self.cfg.mac_to_win = ModMap { ctrl: Mod::Ctrl, alt: Mod::Meta, meta: Mod::Alt };
                self.cfg.win_to_mac = ModMap { ctrl: Mod::Ctrl, alt: Mod::Meta, meta: Mod::Alt };
            }
            if ui.button(t!("Cmd→Ctrl（Mac 習慣）")).clicked() {
                self.cfg.mac_to_win = ModMap { ctrl: Mod::Meta, alt: Mod::Alt, meta: Mod::Ctrl };
                self.cfg.win_to_mac = ModMap { ctrl: Mod::Meta, alt: Mod::Alt, meta: Mod::Ctrl };
            }
            if ui.button(t!("不轉換")).clicked() {
                self.cfg.mac_to_win = ModMap { ctrl: Mod::Ctrl, alt: Mod::Alt, meta: Mod::Meta };
                self.cfg.win_to_mac = ModMap { ctrl: Mod::Ctrl, alt: Mod::Alt, meta: Mod::Meta };
            }
        });
        ui.collapsing(t!("逐鍵自訂"), |ui| {
            ui.columns(2, |cols| {
                cols[0].label(egui::RichText::new(t!("Mac 鍵盤 → 控制 Windows")).strong());
                egui::Grid::new("m2w").show(&mut cols[0], |ui| {
                    let m = &mut self.cfg.mac_to_win;
                    mod_combo(ui, "m2w_meta", Mod::Meta, "mac", "win", &mut m.meta);
                    mod_combo(ui, "m2w_ctrl", Mod::Ctrl, "mac", "win", &mut m.ctrl);
                    mod_combo(ui, "m2w_alt", Mod::Alt, "mac", "win", &mut m.alt);
                });
                cols[1].label(egui::RichText::new(t!("Windows 鍵盤 → 控制 Mac")).strong());
                egui::Grid::new("w2m").show(&mut cols[1], |ui| {
                    let m = &mut self.cfg.win_to_mac;
                    mod_combo(ui, "w2m_ctrl", Mod::Ctrl, "win", "mac", &mut m.ctrl);
                    mod_combo(ui, "w2m_alt", Mod::Alt, "win", "mac", &mut m.alt);
                    mod_combo(ui, "w2m_meta", Mod::Meta, "win", "mac", &mut m.meta);
                });
            });
        });
    }

    /// 快捷鍵設定：按「變更」後直接按下新的組合鍵（由鍵鼠監聽攔截，不會觸發系統功能）
    fn hotkeys_ui(&mut self, ui: &mut egui::Ui) {
        // 收下錄好的結果
        let (recording, got) = { let mut st = self.shared.lock(); (st.recording, st.recorded.take()) };
        if let Some((i, Some(k))) = got {
            let names = [t!("緊急回到本機"), t!("讓這台成為主控"), t!("遊戲模式開關")];
            let need_mod = k.vk != 0 && !(k.ctrl || k.alt || k.shift || k.meta) && !(0x70..=0x87).contains(&k.vk);
            let clash = (0..3u8).find(|j| *j != i && k.vk != 0 && self.cfg.hotkeys.get(*j) == k);
            if need_mod { self.hk_msg = Some(t!("要搭配至少一個修飾鍵（Ctrl、Alt、Shift、Cmd/Win），F1–F24 除外").to_string()); }
            else if let Some(j) = clash { self.hk_msg = Some(t!("{} 已經用在「{}」", k.label(), names[j as usize])); }
            else { *self.cfg.hotkeys.get_mut(i) = k; self.hk_msg = None; }
        }
        if recording.is_some() { ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)); }
        let names = [t!("緊急回到本機"), t!("讓這台成為主控"), t!("遊戲模式開關")];
        egui::Grid::new("keys").num_columns(3).spacing([14.0, 6.0]).show(ui, |ui| {
            for i in 0..3u8 {
                ui.label(names[i as usize]);
                if recording == Some(i) {
                    ui.colored_label(GOLD, t!("請按下新的組合鍵…（Esc 取消、Delete 停用）"));
                    if ui.small_button(t!("取消")).clicked() { self.shared.lock().recording = None; }
                } else {
                    ui.monospace(self.cfg.hotkeys.get(i).label());
                    ui.horizontal(|ui| {
                        if ui.add_enabled(self.started, egui::Button::new(t!("變更")).small()).on_disabled_hover_text(t!("要先啟動才能錄製")).clicked() {
                            let mut st = self.shared.lock();
                            st.recording = Some(i);
                            st.recorded = None;
                        }
                        let def = crate::core::Hotkeys::default().get(i);
                        if self.cfg.hotkeys.get(i) != def && ui.small_button(t!("還原")).clicked() { *self.cfg.hotkeys.get_mut(i) = def; }
                    });
                }
                ui.end_row();
            }
        });
        if let Some(m) = &self.hk_msg { ui.colored_label(BAD, m); }
    }

    fn tab_log(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button(t!("複製全部")).clicked() {
                let all: Vec<String> = self.shared.lock().log.iter().cloned().collect();
                ui.ctx().copy_text(all.join("\n"));
            }
            if ui.button(t!("清除")).clicked() { self.shared.lock().log.clear(); }
            hint(ui, t!("回報問題時按「複製全部」貼上"));
        });
        let log: Vec<String> = self.shared.lock().log.iter().rev().take(200).cloned().collect();
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).inner_margin(8.0).corner_radius(8.0).show(ui, |ui| {
            ui.set_min_height(300.0);
            ui.set_width(ui.available_width());
            for l in log { ui.label(egui::RichText::new(l).monospace().size(12.0)); }
        });
    }
}

static WANT_KO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn load_cjk_font(ctx: &egui::Context) {
    // 依目前語言排字型順序：主要字型放最前面，其他 CJK 字型當後援（人名、電腦名稱可能是任何語言）
    const ZH: &[&str] = &["C:\\Windows\\Fonts\\msjh.ttc", "C:\\Windows\\Fonts\\msyh.ttc", "C:\\Windows\\Fonts\\mingliu.ttc",
        "/System/Library/Fonts/PingFang.ttc", "/System/Library/Fonts/STHeiti Medium.ttc", "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/Library/Fonts/Arial Unicode.ttf", "/System/Library/Fonts/Supplemental/Arial Unicode.ttf"];
    const JA: &[&str] = &["C:\\Windows\\Fonts\\YuGothM.ttc", "C:\\Windows\\Fonts\\meiryo.ttc", "C:\\Windows\\Fonts\\msgothic.ttc",
        "/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc", "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"];
    const KO: &[&str] = &["C:\\Windows\\Fonts\\malgun.ttf", "C:\\Windows\\Fonts\\gulim.ttc", "/System/Library/Fonts/AppleSDGothicNeo.ttc"];
    let order: [(&str, &[&str]); 3] = match i18n::current() { 2 => [("ja", JA), ("zh", ZH), ("ko", KO)], 3 => [("ko", KO), ("zh", ZH), ("ja", JA)], _ => [("zh", ZH), ("ko", KO), ("ja", JA)] };
    let mut fonts = egui::FontDefinitions::default();
    for (name, cands) in order {
        // 日文字型只在日文介面才載入（中文字型已含假名），省記憶體
        if name == "ja" && i18n::current() != 2 { continue; }
        // 韓文字型很大（Mac 上 55 MB）：只有韓文介面或打開語言選單時才載入
        if name == "ko" && i18n::current() != 3 && !WANT_KO.load(std::sync::atomic::Ordering::Relaxed) { continue; }
        let Some(bytes) = cands.iter().find_map(|p| std::fs::read(p).ok()) else { continue };
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
        for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(fam).or_default().push(name.into());
        }
    }
    ctx.set_fonts(fonts);
}

/// 單一實例：新開的程式會請舊的退出（換版本時不用手動結束舊版）
static PREVIEW_TAB: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn single_instance() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    const PORT: u16 = 24803;
    for i in 0..30 {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", PORT)) {
            crate::plat::no_inherit(&l);
            std::thread::spawn(move || {
                for mut s in l.incoming().flatten() {
                    let mut b = [0u8; 4];
                    if s.read_exact(&mut b).is_err() { continue; }
                    // 只有本機連得進來（127.0.0.1）：測試用指令，不用點滑鼠就能取得畫面、交回滑鼠、結束
                    let mut rest = String::new();
                    match &b {
                        b"QUIT" => std::process::exit(0),
                        b"VIEW" => { let _ = s.read_to_string(&mut rest); server::view_now(rest.trim()); }
                        b"MENU" => server::release_to_local(),
                        b"ENDV" => server::end_view(),
                        // ENC0／ENC1／ENC2：測試時暫時換編碼方式（不存設定），串流重連
                        [b'E', b'N', b'C', d] if d.is_ascii_digit() => { display::ENC_TEST.store((d - b'0') as i8, std::sync::atomic::Ordering::SeqCst); server::recast(); }
                        _ => {}
                    }
                }
            });
            return;
        }
        if i == 0 {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", PORT)) { let _ = s.write_all(b"QUIT"); }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// 碼率選項（Mbps）；0＝依用途自動
/// 靈動島收合時可以顯示的數字（位元, 名稱）
const HUD_ITEMS: [(u32, &str); 12] = [(1, "張數"), (2, "碼率"), (4, "延遲"), (8, "網路來回"), (16, "解析度"), (64, "掉包"),
    (128, "擷取"), (256, "編碼"), (512, "送出"), (1024, "網路單程"), (32, "解碼時間"), (2048, "等待顯示")];
/// 各環節毫秒（依畫面經過的順序）
const HUD_STAGES: u32 = 128 | 256 | 512 | 1024 | 32 | 2048;

/// 依勾選組出收合時右邊那一行
fn hud_text(mask: u32, fps: f32) -> String {
    let rx = display::rx();
    let remote = rx.as_ref().map(|r| r.remote.lock().unwrap().clone()).unwrap_or_default();
    let get = |k: &str| display::stat_get(&remote, k);
    let dec = rx.as_ref().map(|r| r.stat.lock().unwrap().1).unwrap_or(0.0);
    let (fixed, broken) = rx.as_ref().map(|r| *r.fixed.lock().unwrap()).unwrap_or((0, 0));
    let mut v: Vec<String> = Vec::new();
    for (bit, _) in HUD_ITEMS {
        if mask & bit == 0 { continue; }
        v.push(match bit {
            1 => format!("{fps:.0} fps"),
            2 => { let m = get("mbps"); if m.is_empty() { "-- Mbps".into() } else { format!("{m} Mbps") } }
            4 => { let l = get("latency"); if l.is_empty() || l.starts_with('-') { "-- ms".into() } else { format!("{l} ms") } }
            8 => { let r = get("rtt"); if r.is_empty() { "RTT --".into() } else { format!("RTT {r} ms") } }
            16 => { let r = get("res"); if r.is_empty() { "--".into() } else { r.replace('x', "×") } }
            32 => format!("{} {dec:.1}ms", t!("解碼")),
            128 => { let a = get("age"); format!("{} {}ms", t!("擷取"), if a.is_empty() || a.starts_with('-') { "--".into() } else { a }) }
            256 => { let e = get("enc").parse::<f32>().ok().zip(get("conv").parse::<f32>().ok()).map(|(e, c)| format!("{:.1}", e + c)); format!("{} {}ms", t!("編碼"), e.unwrap_or("--".into())) }
            512 => { let s = get("send"); format!("{} {}ms", t!("送出"), if s.is_empty() { "--".into() } else { s }) }
            1024 => { let r = get("rtt").parse::<f32>().ok().map(|r| format!("{:.1}", r / 2.0)); format!("{} {}ms", t!("網路"), r.unwrap_or("--".into())) }
            2048 => format!("{} {:.1}ms", t!("等待顯示"), display::SHOW_US.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0),
            _ => format!("{} {broken} / {} {fixed}", t!("掉"), t!("補")),
        });
    }
    v.join(" · ")
}

/// 編碼方式（送出端）
fn enc_label(v: u8) -> String {
    match v { 1 => t!("Media Foundation").to_string(), 2 => t!("軟體（CPU）").to_string(), _ => t!("自動（顯示卡直接編碼）").to_string() }
}
/// 解碼方式（這台）
fn dec_label(v: u8) -> String {
    match v { 1 => t!("硬體＋顯示卡轉色（實驗）").to_string(), 2 => t!("軟體（CPU）").to_string(), _ => t!("硬體").to_string() }
}
/// 取得畫面時的聲音選項
fn audio_label(v: u8) -> String {
    match v { 1 => t!("兩邊都響").to_string(), 2 => t!("不傳聲音").to_string(), _ => t!("只在這台播（對方靜音）").to_string() }
}
/// 用途按鈕的排列順序（數字是存檔用的編號：4＝遊戲，後來加的）
const PRESET_ORDER: [u8; 5] = [0, 4, 1, 2, 3];
const MBPS: [u32; 8] = [0, 5, 10, 20, 30, 50, 80, 120];

fn main() {
    // 測編碼效能：kvmesh.exe --bench-cast 秒數 [fps] —— 把畫面串流給自己（127.0.0.1），統計寫進 kvmesh.log。
    // 不搶單一實例、不結束正在跑的 KVMesh。
    #[cfg(windows)]
    {
        let a: Vec<String> = std::env::args().collect();
        if let Some(i) = a.iter().position(|x| x == "--bench-enc") {
            let g = |k: usize, d: usize| a.get(i + k).and_then(|v| v.parse().ok()).unwrap_or(d);
            plat::init();
            let shared = Shared::new(load_config());
            encbench::run(&shared, a.get(i + 1).map(|s| s.as_str()).unwrap_or("intel"), g(2, 600), g(3, 1920), g(4, 1080));
            return;
        }
        if let Some(i) = a.iter().position(|x| x == "--bench-cast") {
            let secs: u64 = a.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(15);
            let fps = a.get(i + 2).cloned().unwrap_or_else(|| "120".into());
            plat::init();
            let shared = Shared::new(load_config());
            // 第三個參數 game：模擬遊戲模式（一張一次送完）
            if a.get(i + 3).map_or(false, |v| v == "game") { shared.lock().game = true; }
            shared.log(format!("編碼測試開始：{secs} 秒、{fps} fps、遊戲模式 {}", shared.lock().game));
            let args: Vec<String> = ["--fps", &fps, "--mbps", "20", "--start", "10", "--maxpx", "2073600", "--idle", "200", "--nocursor"].iter().map(|v| v.to_string()).collect();
            let s = winsend::start(&shared, "測試", std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), &args);
            std::thread::sleep(std::time::Duration::from_secs(secs));
            drop(s);
            shared.log("編碼測試結束");
            return;
        }
    }
    // 測 Mac 解碼：kvmesh --bench-dec 檔案.h264（每張前面有 AUD）——硬體與軟體各解一次，印出每張平均毫秒
    #[cfg(target_os = "macos")]
    {
        let a: Vec<String> = std::env::args().collect();
        if let Some(i) = a.iter().position(|x| x == "--bench-dec") {
            display::bench_dec(&std::fs::read(&a[i + 1]).expect("read"));
            return;
        }
    }
    // 先禮貌地請舊版退出，再把還在的 KVMesh 強制結束，確保連接埠是空的
    // --preview：只開介面看樣子（不搶單一實例、不啟動共享），可加 --lang xx、--tab n
    let preview = std::env::args().any(|a| a == "--preview");
    if !preview { let _ = std::fs::remove_file(config_path().with_extension("log")); single_instance(); }
    let killed = if preview { 0 } else { plat::kill_other_instances() };
    plat::init();
    let args: Vec<String> = std::env::args().collect();
    let mut cfg = load_config();
    if preview {
        cfg.autostart = false;
        if let Some(i) = args.iter().position(|a| a == "--lang") { if let Some(l) = args.get(i + 1) { cfg.lang = l.clone(); } }
        if let Some(i) = args.iter().position(|a| a == "--tab") { PREVIEW_TAB.store(args.get(i + 1).and_then(|t| t.parse().ok()).unwrap_or(0), std::sync::atomic::Ordering::Relaxed); }
    }
    i18n::set(&cfg.lang);
    // 測試用參數：--start 直接啟動、--master 啟動後當主控、--name X 指定名稱
    if args.iter().any(|a| a == "--start") { cfg.autostart = true; }
    if let Some(i) = args.iter().position(|a| a == "--name") { if let Some(n) = args.get(i + 1) { cfg.name = n.clone(); } }
    #[cfg(windows)]
    if args.iter().any(|a| a == "--test-injected") { plat::ACCEPT_INJECTED.store(true, std::sync::atomic::Ordering::SeqCst); }
    let want_master = args.iter().any(|a| a == "--master");
    let shared = Shared::new(cfg);
    if preview { shared.lock().is_master = true; } // 預覽時當作主控，才看得到主控標識
    if killed > 0 { shared.log(t!("已結束 {} 個舊的 KVMesh", killed)); }
    // 取得畫面時，串流視窗不在前面就把滑鼠交回 Mac（三指滑到別的桌面也能操作 Mac）
    #[cfg(target_os = "macos")]
    if !preview { server::watch_focus(); }
    if want_master {
        let sh = shared.clone();
        std::thread::spawn(move || {
            for _ in 0..100 {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if sh.lock().running { server::become_master(); return; }
            }
        });
    }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([780.0, 760.0]).with_title("KVMesh"),
        ..Default::default()
    };
    let sh_err = shared.clone();
    if let Err(e) = eframe::run_native("KVMesh", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, shared))))) {
        // 視窗建不起來（例如沒有 OpenGL）：記下原因，不要無聲結束
        sh_err.log(format!("無法開啟視窗：{e}"));
    }
    // 關掉視窗就整個結束（背景執行緒、Hook、連接埠一起釋放）
    plat::set_game_accel(false);
    std::process::exit(0);
}
