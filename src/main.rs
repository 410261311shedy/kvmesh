#![cfg_attr(windows, windows_subsystem = "windows")]
mod client;
mod core;
mod display;
#[cfg(windows)]
mod mfdec;
#[cfg(windows)]
mod d3dview;
mod fast;
mod files;
mod plat;
#[cfg(target_os = "macos")]
mod plat_mac;
#[cfg(windows)]
mod plat_win;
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
    disp_full: bool,
    disp_last: Option<std::time::Instant>,
    disp_gap: f32,
    disp_n: u32,
    disp_win: std::time::Instant,
    tab: u8,
}

/// 系統托盤：關閉視窗後留在背景執行
fn make_tray(ctx: egui::Context) -> Option<tray_icon::TrayIcon> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    let menu = Menu::new();
    let show = MenuItem::new("顯示 KVMesh", true, None);
    let master = MenuItem::new("成為主控", true, None);
    let quit = MenuItem::new("結束 KVMesh", true, None);
    menu.append_items(&[&show, &master, &PredefinedMenuItem::separator(), &quit]).ok()?;
    let (show_id, master_id, quit_id) = (show.id().clone(), master.id().clone(), quit.id().clone());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        if e.id == show_id { show_window(&ctx); }
        else if e.id == master_id { server::become_master(); ctx.request_repaint(); }
        else if e.id == quit_id { plat::set_game_accel(false); std::process::exit(0); }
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
        let mut app = App { shared, cfg, manual_ip: String::new(), drag: None, started: false, layout_rev: 0, waiting_perm: false, last_try: std::time::Instant::now(), _tray: tray, tray_hint: false, disp_tex: None, disp_full: false, disp_last: None, disp_gap: 0.0, disp_n: 0, disp_win: std::time::Instant::now(), tab: 0 };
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
                self.shared.log(format!("已啟動：{}（隨時可按 Ctrl+Alt(Option)+M 搶主控）", self.cfg.name));
            }
            Err(e) => self.shared.log(format!("啟動失敗：{e}")),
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
            .with_title("KVMesh 效能").with_decorations(false).with_transparent(true)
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
                line(ui, "延遲 RTT", format!("{:.1} ms", perf.rtt), col(perf.rtt < 5.0, perf.rtt < 15.0));
                line(ui, "輸入頻率", format!("{} /秒", perf.pps), Color32::WHITE);
                line(ui, "最長間隔", format!("{:.1} ms", perf.gap_ms), col(perf.gap_ms < 20.0, perf.gap_ms < 60.0));
                line(ui, "掉包", format!("{:.1} %", perf.loss), col(perf.loss < 0.5, perf.loss < 3.0));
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
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(!on));
            if !on { self.disp_tex = None; }
        }
        if !on { return false; }
        let Some(rx) = display::rx() else { return false };
        let fresh = rx.frame.lock().unwrap().take();
        let mut shown = None;
        if let Some(f) = fresh {
            let img = egui::ColorImage::new([f.w, f.h], f.px);
            match self.disp_tex.as_mut() {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.disp_tex = Some(ctx.load_texture("kvmesh_display", img, egui::TextureOptions::LINEAR)),
            }
            shown = Some((f.id, f.ts));
        }
        let r = ui.max_rect().expand(20.0);
        ui.painter().rect_filled(r, 0.0, Color32::BLACK);
        if let Some(t) = &self.disp_tex {
            ui.painter().image(t.id(), ctx.content_rect(), egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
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
            let split = { use std::sync::atomic::Ordering::Relaxed; format!("（送入 {:.1}、取出 {:.1}、轉色 {:.1} ms）", mfdec::T_IN.load(Relaxed) as f32 / 1000.0, mfdec::T_OUT.load(Relaxed) as f32 / 1000.0, mfdec::T_CONV.load(Relaxed) as f32 / 1000.0) };
            #[cfg(not(windows))]
            let split = String::new();
            self.shared.log(format!("延伸螢幕顯示：{:.0} fps，解碼 {dec:.1} ms{split}，最長間隔 {:.0} ms", self.disp_n as f32 / now.duration_since(self.disp_win).as_secs_f32(), self.disp_gap));
            self.disp_n = 0; self.disp_gap = 0.0; self.disp_win = now;
        }
        if let Some((id, ts)) = shown { rx.shown(id, ts); }
        true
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
            painter.text(rect.center() - Vec2::new(0.0, 9.0), Align2::CENTER_CENTER, n, FontId::proportional(14.0), Color32::WHITE);
            let seen = p.map_or(false, |p| p.last_seen.map_or(false, |t| t.elapsed().as_secs() < 8));
            let any_master = self.shared.lock().is_master || peers.values().any(|p| p.role == "server");
            let sub = if me { "本機".to_string() } else if online { format!("{icon} 已連線") }
                else if seen && !any_master { format!("{icon} 待命（等待主控）") }
                else if seen { format!("{icon} 連線中…") } else { format!("{icon} 離線") };
            painter.text(rect.center() + Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, sub, FontId::proportional(11.0), Color32::from_gray(220));
            if !me {
                let mut is_game = self.cfg.game_peers.contains(n);
                resp.context_menu(|ui| {
                    let mut is_disp = self.cfg.display_peers.contains(n);
                    if ui.checkbox(&mut is_disp, "延伸螢幕（Mac 主控把畫面串流過去，用主控鍵鼠）").changed() {
                        if is_disp { self.cfg.display_peers.push(n.clone()); self.cfg.game_peers.retain(|g| g != n); } else { self.cfg.display_peers.retain(|g| g != n); }
                        ui.close();
                    }
                    if ui.checkbox(&mut is_game, "遊戲電腦（游標進入後自動鎖定）").changed() {
                        if is_game { self.cfg.game_peers.push(n.clone()); self.cfg.display_peers.retain(|g| g != n); } else { self.cfg.game_peers.retain(|g| g != n); }
                        ui.close();
                    }
                    if !online && ui.button("從佈局移除").clicked() { remove = Some(n.clone()); ui.close(); }
                });
                if self.cfg.display_peers.contains(n) { painter.text(rect.left_top() + Vec2::new(6.0, 6.0), Align2::LEFT_TOP, "延伸螢幕", FontId::proportional(10.0), Color32::from_rgb(140, 200, 255)); }
                if is_game { painter.text(rect.right_top() + Vec2::new(-6.0, 6.0), Align2::RIGHT_TOP, "遊戲", FontId::proportional(10.0), Color32::from_rgb(255, 210, 120)); }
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
            if !self.tray_hint { self.tray_hint = true; self.shared.log("已縮到系統托盤，在背景繼續執行；從托盤圖示可重新打開或結束"); }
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
                for (i, n) in ["佈局", "延伸螢幕", "遊戲", "設定", "紀錄"].iter().enumerate() {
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
    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("KVMesh").size(22.0).strong());
            ui.label(egui::RichText::new(&self.cfg.name).size(15.0).weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.started { ui.colored_label(GOOD, "● 執行中"); }
                else if self.waiting_perm { ui.colored_label(WARN, "● 等待權限（請到系統設定允許輔助使用）"); }
                else {
                    if ui.button("啟動").clicked() { self.start(); }
                    ui.colored_label(Color32::GRAY, "○ 未啟動");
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
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    let (title, color) = if receiving { ("這台正在當延伸螢幕".to_string(), BLUE) }
                        else if is_master { ("這台是主控".to_string(), GOLD) }
                        else if let Some(m) = &master { (format!("由 {m} 控制"), GOOD) }
                        else { ("還沒有主控".to_string(), WARN) };
                    ui.label(egui::RichText::new(title).size(18.0).strong().color(color));
                    let sub = if receiving {
                        let (fps, _) = display::rx().map(|r| *r.stat.lock().unwrap()).unwrap_or((0, 0.0));
                        format!("顯示主控的畫面 · {fps} fps · 用主控的鍵盤滑鼠操作")
                    } else if is_master {
                        match &active {
                            Some(a) => format!("游標目前在 {a}{}", if game { "（遊戲模式鎖定中）" } else { "" }),
                            None => format!("游標在本機 · 已連線 {n_conn} 台 · 滑鼠移到相鄰的邊就切過去"),
                        }
                    } else if master.is_some() { "這台的鍵盤滑鼠照常可用；想改用這台控制別台，按右邊的按鈕".into() }
                    else { "在有實體鍵盤滑鼠的那台按「成為主控」".into() };
                    hint(ui, &sub);
                    if let Some(s) = &dstat { ui.label(egui::RichText::new(format!("延伸螢幕：{}", display::pretty_stat(s))).size(12.0).color(BLUE)); }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.started && !is_master && !receiving {
                        let b = egui::Button::new(egui::RichText::new("成為主控").size(15.0).strong()).min_size(Vec2::new(110.0, 34.0));
                        if ui.add(b).on_hover_text("快捷鍵 Ctrl + Alt(Option) + M").clicked() { server::become_master(); }
                    }
                    if is_master && active.is_some() && ui.button("回到本機").on_hover_text("Ctrl + Alt(Option) + Q").clicked() { server::go_home(); }
                });
            });
        });
    }

    fn tab_layout(&mut self, ui: &mut egui::Ui) {
        hint(ui, "拖動方塊排列位置，滑鼠移到相鄰的邊就切過去。方塊上按右鍵：設為延伸螢幕、遊戲電腦，或移除。");
        ui.add_space(4.0);
        self.layout_ui(ui);
        hint(ui, "緊急回到本機：Ctrl + Alt(Option) + Q");
        section(ui, "電腦清單");
        let peers = self.shared.lock().peers.clone();
        if peers.is_empty() { hint(ui, "搜尋中…同區網或 Tailscale 上開著 KVMesh 的電腦會自動出現"); }
        egui::Grid::new("peers").striped(true).num_columns(5).spacing([14.0, 6.0]).show(ui, |ui| {
            let mut v: Vec<_> = peers.into_iter().collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            for (n, p) in v {
                let seen = p.last_seen.map_or(false, |t| t.elapsed().as_secs() < 8);
                let (t, c) = if p.connected { ("已連線", GOOD) } else if seen { ("找到了", WARN) } else { ("離線", Color32::GRAY) };
                ui.colored_label(c, t);
                ui.label(egui::RichText::new(&n).strong());
                ui.label(format!("{}{}", os_name(&p.os), if p.role == "server" { "（主控）" } else { "" }));
                ui.label(format!("{}{}", p.ip, if p.tailscale { "（Tailscale）" } else { "" }));
                match p.rtt_ms {
                    Some(r) => { ui.colored_label(if r < 5.0 { GOOD } else if r < 30.0 { WARN } else { BAD }, format!("{r:.0} ms")); }
                    None => { ui.label(""); }
                }
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.manual_ip).hint_text("找不到？輸入對方 IP").desired_width(180.0));
            if ui.button("加入").clicked() && self.manual_ip.trim().parse::<std::net::IpAddr>().is_ok() {
                self.cfg.manual_peers.push(self.manual_ip.trim().into());
                self.manual_ip.clear();
            }
            let mut rm = None;
            for (i, ip) in self.cfg.manual_peers.iter().enumerate() {
                if ui.small_button(format!("{ip}  ×")).on_hover_text("移除").clicked() { rm = Some(i); }
            }
            if let Some(i) = rm { self.cfg.manual_peers.remove(i); }
        });
    }

    fn tab_display(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            ui.label(egui::RichText::new("把另一台電腦當這台 Mac 的第二個螢幕").strong());
            hint(ui, "Mac 會多一個虛擬螢幕，畫面串流到那台全螢幕顯示；視窗可以直接拖過去，用這台的鍵盤滑鼠操作。目前只支援 Mac 當主控。");
        });
        section(ui, "要當延伸螢幕的電腦");
        let peers: Vec<(String, bool, String)> = {
            let st = self.shared.lock();
            let mut v: Vec<_> = st.peers.iter().filter(|(n, _)| **n != st.cfg.name).map(|(n, p)| (n.clone(), p.connected, p.os.clone())).collect();
            v.sort();
            v
        };
        if peers.is_empty() { hint(ui, "還沒有找到其他電腦"); }
        for (n, conn, os) in peers {
            let mut on = self.cfg.display_peers.contains(&n);
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, egui::RichText::new(&n).strong()).changed() {
                    if on { self.cfg.display_peers.push(n.clone()); self.cfg.game_peers.retain(|g| g != &n); } else { self.cfg.display_peers.retain(|g| g != &n); }
                }
                hint(ui, &format!("{} · {}", os_name(&os), if conn { "已連線" } else { "未連線" }));
            });
        }
        section(ui, "用途");
        let presets = [
            ("自動", "依網路自動調整，適合大多數情況"),
            ("流暢優先", "解析度降到 720p，網路差也順；適合打字、一般操作"),
            ("畫質優先", "原生解析度、高碼率；適合同一個區網、看設計稿或影片"),
            ("靜態畫面", "放歌、看文件、儀表板：字清楚、低幀率，畫面不動時幾乎不佔頻寬"),
        ];
        ui.horizontal_wrapped(|ui| {
            for (i, (n, _)) in presets.iter().enumerate() {
                let b = egui::Button::selectable(self.cfg.disp_preset == i as u8, egui::RichText::new(*n).size(14.0)).min_size(Vec2::new(92.0, 30.0));
                if ui.add(b).clicked() { self.cfg.disp_preset = i as u8; }
            }
        });
        hint(ui, presets[self.cfg.disp_preset.min(3) as usize].1);
        ui.add_space(6.0);
        egui::Grid::new("dispopt").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("解析度");
            let res = ["依用途自動", "跟對方螢幕一樣（最清楚）", "1080p", "900p", "720p（最省）"];
            egui::ComboBox::from_id_salt("dres").selected_text(res[self.cfg.disp_res.min(4) as usize]).show_ui(ui, |ui| {
                for (i, r) in res.iter().enumerate() { ui.selectable_value(&mut self.cfg.disp_res, i as u8, *r); }
            });
            ui.end_row();
            ui.label("幀率上限");
            let fl = |f: u32| if f == 0 { "依用途自動".to_string() } else { format!("{f} fps") };
            egui::ComboBox::from_id_salt("dfps").selected_text(fl(self.cfg.disp_fps)).show_ui(ui, |ui| {
                for f in [0u32, 60, 30, 15, 5] { ui.selectable_value(&mut self.cfg.disp_fps, f, fl(f)); }
            });
            ui.end_row();
        });
        hint(ui, "改了會立刻套用，串流會重新連一下。走網際網路建議「自動」或「流暢優先」。");
        if let Some(s) = self.shared.lock().display_stat.clone() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(format!("目前：{}", display::pretty_stat(&s))).color(BLUE));
        }
    }

    fn tab_game(&mut self, ui: &mut egui::Ui) {
        let (g, is_master, active) = { let st = self.shared.lock(); (st.game, st.is_master, st.active.clone()) };
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("遊戲模式").strong());
                    hint(ui, "游標鎖在一台電腦，送原始相對移動、走最快的通道，FPS 遊戲可用。快捷鍵 Ctrl + Alt(Option) + G");
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if is_master { if g { "已開啟" } else { "開啟" } } else if g { "已鎖在這台" } else { "鎖在這台" };
                    let b = egui::Button::selectable(g, egui::RichText::new(label).size(14.0)).min_size(Vec2::new(100.0, 32.0));
                    let can = !is_master || active.is_some() || g;
                    let r = ui.add_enabled(can, b);
                    if !can { r.on_disabled_hover_text("先把游標移到要玩的那台，或在下面勾選遊戲電腦"); }
                    else if r.clicked() {
                        if is_master { server::set_game_from_ui(!g); }
                        else if client::send_to_master(&Msg::GameMode { on: !g }) { self.shared.lock().game = !g; }
                        else { self.shared.log("還沒有主控連進來，無法開啟遊戲模式"); }
                    }
                });
            });
        });
        section(ui, "遊戲電腦（游標一進去就自動鎖定）");
        let names: Vec<String> = { let st = self.shared.lock(); let mut v: Vec<_> = st.peers.keys().filter(|n| **n != st.cfg.name).cloned().collect(); v.sort(); v };
        if names.is_empty() { hint(ui, "還沒有找到其他電腦"); }
        for n in names {
            let mut on = self.cfg.game_peers.contains(&n);
            if ui.checkbox(&mut on, &n).changed() {
                if on { self.cfg.game_peers.push(n.clone()); self.cfg.display_peers.retain(|g| g != &n); } else { self.cfg.game_peers.retain(|g| g != &n); }
            }
        }
        section(ui, "效能浮層");
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cfg.overlay_on, "遊戲模式時顯示");
            ui.add_enabled_ui(self.cfg.overlay_on, |ui| {
                egui::ComboBox::from_id_salt("ovpos").selected_text(["左上", "右上", "左下", "右下"][self.cfg.overlay_pos.min(3) as usize])
                    .show_ui(ui, |ui| { for (i, n) in ["左上", "右上", "左下", "右下"].iter().enumerate() { ui.selectable_value(&mut self.cfg.overlay_pos, i as u8, *n); } });
            });
        });
        hint(ui, "顯示在遊戲電腦的螢幕上：延遲、輸入頻率、最長間隔、掉包；滑鼠可穿透");
    }

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        section(ui, "基本");
        egui::Grid::new("basic").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("本機名稱");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.cfg.name).desired_width(180.0));
                if self.started && ui.small_button("套用（重新啟動）").clicked() {
                    self.commit();
                    if let Ok(exe) = std::env::current_exe() { let _ = std::process::Command::new(exe).spawn(); }
                    std::process::exit(0);
                }
            });
            ui.end_row();
            ui.label("區網配對碼");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.pin).password(true).desired_width(180.0).hint_text("留空＝不驗證"));
            ui.end_row();
        });
        hint(ui, "Tailscale 上的電腦一律免驗證；同一個區網的電腦要填相同的配對碼。");
        section(ui, "啟動與背景");
        ui.checkbox(&mut self.cfg.autostart, "打開程式就自動連線");
        ui.checkbox(&mut self.cfg.tray, "關閉視窗時縮到系統托盤，在背景繼續執行");
        ui.checkbox(&mut self.cfg.start_hidden, "打開時直接在背景執行（不顯示視窗）");
        section(ui, "剪貼簿與檔案");
        ui.checkbox(&mut self.cfg.sync_clipboard, "同步剪貼簿（文字與圖片）");
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cfg.send_files, "跨電腦傳檔（複製後貼上，或拖著檔案越過邊緣）");
            if ui.small_button("開啟收件夾").clicked() {
                let d = home_dir().join("Downloads").join("KVMesh");
                let _ = std::fs::create_dir_all(&d);
                plat::open_folder(&d);
            }
        });
        section(ui, "修飾鍵對應");
        ui.horizontal(|ui| {
            if ui.button("Cmd→Alt（預設）").clicked() {
                self.cfg.mac_to_win = ModMap { ctrl: Mod::Ctrl, alt: Mod::Meta, meta: Mod::Alt };
                self.cfg.win_to_mac = ModMap { ctrl: Mod::Ctrl, alt: Mod::Meta, meta: Mod::Alt };
            }
            if ui.button("Cmd→Ctrl（Mac 習慣）").clicked() {
                self.cfg.mac_to_win = ModMap { ctrl: Mod::Meta, alt: Mod::Alt, meta: Mod::Ctrl };
                self.cfg.win_to_mac = ModMap { ctrl: Mod::Meta, alt: Mod::Alt, meta: Mod::Ctrl };
            }
            if ui.button("不轉換").clicked() {
                self.cfg.mac_to_win = ModMap { ctrl: Mod::Ctrl, alt: Mod::Alt, meta: Mod::Meta };
                self.cfg.win_to_mac = ModMap { ctrl: Mod::Ctrl, alt: Mod::Alt, meta: Mod::Meta };
            }
        });
        ui.collapsing("逐鍵自訂", |ui| {
            ui.columns(2, |cols| {
                cols[0].label(egui::RichText::new("Mac 鍵盤 → 控制 Windows").strong());
                egui::Grid::new("m2w").show(&mut cols[0], |ui| {
                    let m = &mut self.cfg.mac_to_win;
                    mod_combo(ui, "m2w_meta", Mod::Meta, "mac", "win", &mut m.meta);
                    mod_combo(ui, "m2w_ctrl", Mod::Ctrl, "mac", "win", &mut m.ctrl);
                    mod_combo(ui, "m2w_alt", Mod::Alt, "mac", "win", &mut m.alt);
                });
                cols[1].label(egui::RichText::new("Windows 鍵盤 → 控制 Mac").strong());
                egui::Grid::new("w2m").show(&mut cols[1], |ui| {
                    let m = &mut self.cfg.win_to_mac;
                    mod_combo(ui, "w2m_ctrl", Mod::Ctrl, "win", "mac", &mut m.ctrl);
                    mod_combo(ui, "w2m_alt", Mod::Alt, "win", "mac", &mut m.alt);
                    mod_combo(ui, "w2m_meta", Mod::Meta, "win", "mac", &mut m.meta);
                });
            });
        });
        section(ui, "快捷鍵");
        egui::Grid::new("keys").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            for (k, d) in [("Ctrl + Alt(Option) + Q", "緊急回到本機"), ("Ctrl + Alt(Option) + M", "讓這台成為主控"), ("Ctrl + Alt(Option) + G", "遊戲模式開關")] {
                ui.monospace(k); ui.label(d); ui.end_row();
            }
        });
    }

    fn tab_log(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("複製全部").clicked() {
                let all: Vec<String> = self.shared.lock().log.iter().cloned().collect();
                ui.ctx().copy_text(all.join("\n"));
            }
            if ui.button("清除").clicked() { self.shared.lock().log.clear(); }
            hint(ui, "回報問題時按「複製全部」貼上");
        });
        let log: Vec<String> = self.shared.lock().log.iter().rev().take(200).cloned().collect();
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).inner_margin(8.0).corner_radius(8.0).show(ui, |ui| {
            ui.set_min_height(300.0);
            ui.set_width(ui.available_width());
            for l in log { ui.label(egui::RichText::new(l).monospace().size(12.0)); }
        });
    }
}

fn load_cjk_font(ctx: &egui::Context) {
    let cands = [
        "C:\\Windows\\Fonts\\msjh.ttc", "C:\\Windows\\Fonts\\msyh.ttc", "C:\\Windows\\Fonts\\mingliu.ttc",
        "/System/Library/Fonts/PingFang.ttc", "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc", "/Library/Fonts/Arial Unicode.ttf",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ];
    let Some(bytes) = cands.iter().find_map(|p| std::fs::read(p).ok()) else { return };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("cjk".into(), Arc::new(egui::FontData::from_owned(bytes)));
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("cjk".into());
    }
    ctx.set_fonts(fonts);
}

/// 單一實例：新開的程式會請舊的退出（換版本時不用手動結束舊版）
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
                    if s.read_exact(&mut b).is_ok() && &b == b"QUIT" { std::process::exit(0); }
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

fn main() {
    // 先禮貌地請舊版退出，再把還在的 KVMesh 強制結束，確保連接埠是空的
    let _ = std::fs::remove_file(config_path().with_extension("log"));
    single_instance();
    let killed = plat::kill_other_instances();
    plat::init();
    let args: Vec<String> = std::env::args().collect();
    let mut cfg = load_config();
    // 測試用參數：--start 直接啟動、--master 啟動後當主控、--name X 指定名稱
    if args.iter().any(|a| a == "--start") { cfg.autostart = true; }
    if let Some(i) = args.iter().position(|a| a == "--name") { if let Some(n) = args.get(i + 1) { cfg.name = n.clone(); } }
    #[cfg(windows)]
    if args.iter().any(|a| a == "--test-injected") { plat::ACCEPT_INJECTED.store(true, std::sync::atomic::Ordering::SeqCst); }
    let want_master = args.iter().any(|a| a == "--master");
    let shared = Shared::new(cfg);
    if killed > 0 { shared.log(format!("已結束 {killed} 個舊的 KVMesh")); }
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
    let _ = eframe::run_native("KVMesh", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, shared)))));
    // 關掉視窗就整個結束（背景執行緒、Hook、連接埠一起釋放）
    plat::set_game_accel(false);
    std::process::exit(0);
}
