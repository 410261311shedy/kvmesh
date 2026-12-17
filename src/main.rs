#![cfg_attr(windows, windows_subsystem = "windows")]
mod client;
mod core;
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
}

impl App {
    fn new(cc: &eframe::CreationContext, shared: Shared) -> Self {
        load_cjk_font(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        shared.lock().repaint = Some(Box::new(move || ctx.request_repaint()));
        let cfg = shared.lock().cfg.clone();
        let mut app = App { shared, cfg, manual_ip: String::new(), drag: None, started: false };
        if app.cfg.autostart { app.start(); }
        app
    }

    fn start(&mut self) {
        if self.started { return; }
        self.cfg.autostart = true;
        self.commit();
        files::init();
        files::start_receiver(self.shared.clone());
        let r = match self.cfg.role {
            Role::Server => server::start(self.shared.clone()),
            Role::Client => client::start(self.shared.clone()),
        };
        match r {
            Ok(()) => {
                self.started = true;
                self.shared.lock().running = true;
                self.shared.log(format!("已啟動：{}（{}）", self.cfg.name,
                    if self.cfg.role == Role::Server { "主控端" } else { "被控端" }));
            }
            Err(e) => self.shared.log(format!("啟動失敗：{e}")),
        }
    }

    fn commit(&mut self) {
        let mut st = self.shared.lock();
        if st.cfg != self.cfg {
            st.cfg = self.cfg.clone();
            save_config(&self.cfg);
        }
    }

    fn layout_ui(&mut self, ui: &mut egui::Ui) {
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
            let icon = match os { "mac" => "", "win" => "⊞", _ => "" };
            painter.text(rect.center() - Vec2::new(0.0, 9.0), Align2::CENTER_CENTER, n, FontId::proportional(14.0), Color32::WHITE);
            let sub = if me { "本機".to_string() } else if online { format!("{icon} 已連線") } else { format!("{icon} 離線") };
            painter.text(rect.center() + Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, sub, FontId::proportional(11.0), Color32::from_gray(220));
            if !me && !online { resp.context_menu(|ui| { if ui.button("從佈局移除").clicked() { remove = Some(n.clone()); ui.close(); } }); }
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
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("KVMesh");
                    ui.label("跨電腦共用鍵盤滑鼠");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.started {
                            ui.colored_label(Color32::from_rgb(80, 200, 120), "● 執行中");
                        } else {
                            ui.colored_label(Color32::GRAY, "○ 未啟動");
                        }
                    });
                });
                ui.separator();

                egui::Grid::new("basic").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("本機名稱");
                    ui.add_enabled(!self.started, egui::TextEdit::singleline(&mut self.cfg.name).desired_width(200.0));
                    ui.end_row();
                    ui.label("角色");
                    ui.add_enabled_ui(!self.started, |ui| {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut self.cfg.role, Role::Server, "主控端（這台的鍵鼠控制別台）");
                            ui.radio_value(&mut self.cfg.role, Role::Client, "被控端");
                        });
                    });
                    ui.end_row();
                    ui.label("區網配對碼");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.cfg.pin).password(true).desired_width(140.0).hint_text("留空＝區網免驗證"));
                        ui.weak("Tailscale 連線一律免驗證");
                    });
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    if !self.started {
                        if ui.button("▶ 啟動").clicked() { self.start(); }
                    } else if ui.button("⟳ 重新啟動（套用角色/名稱）").clicked() {
                        self.commit();
                        if let Ok(exe) = std::env::current_exe() { let _ = std::process::Command::new(exe).spawn(); }
                        std::process::exit(0);
                    }
                    ui.checkbox(&mut self.cfg.autostart, "開啟程式時自動啟動");
                });

                ui.add_space(6.0);
                ui.collapsing("偵測到的電腦", |ui| {
                    let peers = self.shared.lock().peers.clone();
                    if peers.is_empty() { ui.weak("搜尋中…（同區網或 Tailscale 上開著 KVMesh 的電腦會自動出現）"); }
                    egui::Grid::new("peers").striped(true).num_columns(5).show(ui, |ui| {
                        let mut v: Vec<_> = peers.into_iter().collect();
                        v.sort_by(|a, b| a.0.cmp(&b.0));
                        for (n, p) in v {
                            ui.label(if p.connected { "🟢" } else { "⚪" });
                            ui.label(&n);
                            ui.label(match p.os.as_str() { "mac" => "macOS", "win" => "Windows", o => o });
                            ui.label(if p.role == "server" { "主控" } else { "被控" });
                            ui.label(format!("{}{}", p.ip, if p.tailscale { "  (Tailscale)" } else { "" }));
                            ui.end_row();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.manual_ip).hint_text("手動加入 IP").desired_width(140.0));
                        if ui.button("加入").clicked() && self.manual_ip.trim().parse::<std::net::IpAddr>().is_ok() {
                            self.cfg.manual_peers.push(self.manual_ip.trim().into());
                            self.manual_ip.clear();
                        }
                        let mut rm = None;
                        for (i, ip) in self.cfg.manual_peers.iter().enumerate() {
                            if ui.small_button(format!("{ip} ✕")).clicked() { rm = Some(i); }
                        }
                        if let Some(i) = rm { self.cfg.manual_peers.remove(i); }
                    });
                });

                if self.cfg.role == Role::Server {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("螢幕佈局").strong());
                    ui.weak("拖動方塊排列位置，滑鼠移到相鄰的邊就會切過去。緊急回到本機：Ctrl + Alt(Option) + Q");
                    self.layout_ui(ui);

                    ui.add_space(6.0);
                    ui.collapsing("修飾鍵對應", |ui| {
                        ui.horizontal(|ui| {
                            ui.label("快速套用：");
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
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.cfg.sync_clipboard, "同步文字剪貼簿");
                    ui.checkbox(&mut self.cfg.send_files, "跨電腦傳檔（複製檔案或拖著檔案越過邊緣）");
                    if ui.button("開啟收件夾").clicked() {
                        let d = home_dir().join("Downloads").join("KVMesh");
                        let _ = std::fs::create_dir_all(&d);
                        plat::open_folder(&d);
                    }
                });

                ui.add_space(6.0);
                ui.label(egui::RichText::new("紀錄").strong());
                let log: Vec<String> = self.shared.lock().log.iter().rev().take(60).cloned().collect();
                egui::Frame::new().fill(ui.visuals().extreme_bg_color).inner_margin(6.0).corner_radius(6.0).show(ui, |ui| {
                    ui.set_min_height(120.0);
                    ui.set_width(ui.available_width());
                    for l in log { ui.monospace(l); }
                });
            });
        });
        self.commit();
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

fn main() {
    plat::init();
    let shared = Shared::new(load_config());
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([780.0, 760.0]).with_title("KVMesh"),
        ..Default::default()
    };
    let _ = eframe::run_native("KVMesh", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, shared)))));
}
