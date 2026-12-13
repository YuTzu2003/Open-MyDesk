//! Desktop interface: light neutral surfaces with lime brand accents,
//! and an evenly divided grid of saved computers.
use std::{sync::atomic::Ordering, time::Duration};

use eframe::egui::{
    self, Align, Button, Color32, CornerRadius, Frame, Layout, Margin, Panel, Pos2, Rect, RichText,
    Sense, Stroke, TextEdit, Ui, UiBuilder, pos2, vec2,
};
use remotedesk::{
    config::AppConfig,
    history::{Outcome, Record},
    peers::Computer,
    protocol::{ClientMessage, SecretKind},
    session,
    specs::Specs,
};

use super::{BOLD, Page, RemoteDeskApp, ShownSpecs, media::lock, video_settings};

const BACKGROUND: Color32 = Color32::from_rgb(255, 255, 255);
const BAR: Color32 = Color32::from_rgb(248, 249, 246);
const SURFACE: Color32 = Color32::from_rgb(255, 255, 255);
const RAISED: Color32 = Color32::from_rgb(246, 247, 243);
const HOVER: Color32 = Color32::from_rgb(241, 248, 224);
const BORDER: Color32 = Color32::from_rgb(201, 207, 190);
const ACCENT: Color32 = Color32::from_rgb(177, 232, 22);
const ACCENT_TEXT: Color32 = Color32::from_rgb(24, 29, 25);
const TEXT: Color32 = Color32::from_rgb(18, 20, 19);
const MUTED: Color32 = Color32::from_rgb(46, 49, 46);
const ONLINE: Color32 = Color32::from_rgb(52, 199, 137);
/// `ONLINE`, dark enough for text.
const CONNECTED: Color32 = Color32::from_rgb(20, 128, 84);
const BUSY: Color32 = Color32::from_rgb(245, 178, 70);
const DANGER: Color32 = Color32::from_rgb(185, 45, 60);
const DEVICE_ID: Color32 = Color32::from_rgb(218, 30, 40);

const GAP: f32 = 16.0;
const PAGE_MARGIN: i8 = 24;
const CONTROL_HEIGHT: f32 = 36.0;
const LABEL_WIDTH: f32 = 120.0;
/// Height of a saved computer's picture compared to its width.
const PREVIEW_SHAPE: f32 = 9.0 / 16.0;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Connection,
    Security,
    Display,
}

impl RemoteDeskApp {
    pub fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.draw_incoming_offer(&ctx);

        if self.login.account.is_none() && !self.login.guest {
            page_panel().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.draw_login(ui, &ctx));
            });
            return;
        }

        let in_session = self.controller_started_at.is_some();
        // The fullscreen toggle lives in the session toolbar, so leave
        // fullscreen when the session that showed it is gone.
        if self.fullscreen && !in_session {
            self.fullscreen = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        let show_session = in_session && self.page == Page::Control;
        if show_session && !self.fullscreen {
            self.draw_header(ui);
        }
        // A sign-out clicked in the header takes effect immediately.
        if self.login.account.is_none() && !self.login.guest {
            return;
        }
        self.draw_host_banner(ui);
        self.draw_specs_dialog(&ctx);
        if show_session {
            self.draw_session(ui, &ctx);
            return;
        }
        self.draw_connect_dialog(&ctx);
        self.draw_rename_dialog(&ctx);
        self.draw_sidebar(ui);
        self.draw_status_bar(ui);
        if matches!(self.page, Page::Control | Page::Computers) {
            self.draw_address_bar(ui);
        }
        page_panel().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(self.page as u8)
                .auto_shrink([false, false])
                .show(ui, |ui| match self.page {
                    Page::Control => self.draw_home(ui),
                    Page::Computers => self.draw_computers(ui),
                    Page::History => self.draw_history(ui),
                    Page::Settings => self.draw_settings(ui),
                });
        });
    }

    fn draw_sidebar(&mut self, ui: &mut Ui) {
        Panel::left("navigation")
            .exact_size(220.0)
            .resizable(false)
            .frame(Frame::new().fill(BAR).inner_margin(16.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    logo(ui, 36.0);
                    ui.label(RichText::new("Open-MyDesk").size(18.0).strong());
                });
                ui.add_space(30.0);
                for (page, label) in [
                    (Page::Control, "我的工作區"),
                    (Page::Computers, "所有裝置"),
                    (Page::History, "連線紀錄"),
                ] {
                    if ui
                        .add_sized(
                            [ui.available_width(), 40.0],
                            egui::Button::selectable(self.page == page, label),
                        )
                        .clicked()
                    {
                        self.page = page;
                    }
                }
                ui.add_space(22.0);
                if ui
                    .add_sized(
                        [ui.available_width(), 40.0],
                        egui::Button::selectable(self.page == Page::Settings, "設定"),
                    )
                    .clicked()
                {
                    self.page = Page::Settings;
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    if ui.add(secondary("登出", ui.available_width())).clicked() {
                        self.sign_out();
                    }
                    ui.label(
                        RichText::new(
                            self.login
                                .account
                                .as_ref()
                                .map(|a| a.email.as_str())
                                .unwrap_or("訪客模式"),
                        )
                        .color(MUTED),
                    );
                });
            });
    }

    pub(super) fn current_id(&self) -> Option<&str> {
        if self.config.lan_mode {
            self.config.lan_device_id.as_deref()
        } else {
            self.config.device_id.as_deref()
        }
    }

    fn host_color(&self) -> Color32 {
        if self.host_client.is_none() {
            MUTED
        } else if ["失敗", "錯誤", "中…", "重試", "中斷", "不相容"]
            .iter()
            .any(|word| self.host_status.contains(word))
        {
            BUSY
        } else {
            ONLINE
        }
    }

    fn draw_incoming_offer(&mut self, ctx: &egui::Context) {
        let Some(offer) = self.incoming_offer.clone() else {
            return;
        };
        let mut action = None;
        egui::Window::new("收到遠端連線請求")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(RichText::new(&offer.controller_name).size(20.0).strong());
                ui.label("想要連線到這台電腦。接受後，對方可以操作滑鼠與鍵盤。");
                ui.add_space(12.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                let width = (ui.available_width() - 8.0) / 2.0;
                ui.horizontal(|ui| {
                    if ui.add(primary("接受連線", width)).clicked() {
                        action = Some(Some(true));
                    }
                    if ui.add(danger("拒絕", width)).clicked() {
                        action = Some(None);
                    }
                });
            });
        match action {
            Some(Some(allow_control)) => self.start_host_auth(offer, allow_control),
            Some(None) => self.reject_offer(&offer.session_id, "被控端拒絕了連線"),
            None => {}
        }
    }

    fn draw_header(&mut self, ui: &mut Ui) {
        bar(Panel::top("header"), BAR, 0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(48.0);
                logo(ui, 22.0);
                ui.label(RichText::new("Open-MyDesk").size(17.0).strong());
                ui.add_space(16.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                let home = if self.controller_started_at.is_some() {
                    format!("遠端 {}", group_id(&self.controller_target))
                } else {
                    "新連線".to_owned()
                };
                for (page, label) in [
                    (Page::Control, home.as_str()),
                    (Page::Computers, "電腦清單"),
                    (Page::History, "連線紀錄"),
                    (Page::Settings, "設定"),
                ] {
                    if tab(ui, label, self.page == page) {
                        self.page = page;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if ui.add(secondary("登出", 72.0)).clicked() {
                        self.sign_out();
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    }
                    if let Some(account) = &self.login.account {
                        ui.add(egui::Label::new(&account.email).truncate())
                            .on_hover_text(format!("帳號 ID：{}", account.uid));
                    } else {
                        ui.label(RichText::new("訪客模式").color(MUTED));
                    }
                });
            });
        });
    }

    fn draw_status_bar(&mut self, ui: &mut Ui) {
        bar(Panel::bottom("status"), BAR, 0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(32.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                dot(ui, self.host_color());
                ui.label(RichText::new(&self.host_status).small().color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(if self.config.lan_mode {
                            "區網直連"
                        } else {
                            "跨網路 P2P"
                        })
                        .small()
                        .color(MUTED),
                    );
                    if !self.notice.is_empty() {
                        ui.separator();
                        ui.add(
                            egui::Label::new(RichText::new(&self.notice).small().color(TEXT))
                                .truncate(),
                        );
                    }
                });
            });
        });
    }

    /// Anything the person at this computer must see or be able to stop, on
    /// every page.
    fn draw_host_banner(&mut self, ui: &mut Ui) {
        if self.host_session.is_none() && self.host_code.is_none() {
            return;
        }
        bar(Panel::top("host-banner"), RAISED, 10).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(CONTROL_HEIGHT);
                if let Some(code) = &self.host_code {
                    ui.label("本次驗證碼");
                    ui.label(
                        RichText::new(code)
                            .monospace()
                            .size(24.0)
                            .strong()
                            .color(ACCENT_TEXT),
                    );
                    ui.label(RichText::new("請告知連線對方").color(MUTED));
                }
                let Some((id, name, control, started)) = self.host_session.as_ref().map(|s| {
                    (
                        s.session_id.clone(),
                        s.controller_name.clone(),
                        s.allow_control,
                        s.started_at.is_some(),
                    )
                }) else {
                    return;
                };
                if started {
                    dot(ui, ONLINE);
                    ui.label(format!(
                        "{name} 正在{}這台電腦",
                        if control { "操控" } else { "觀看" }
                    ));
                } else if self.host_code.is_none() {
                    ui.label(format!("{name} 正在驗證密碼"));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (label, reason) = if started {
                        ("中斷連線", "被控端中斷")
                    } else {
                        ("取消驗證", "被控端取消驗證")
                    };
                    if ui.add(danger(label, 112.0)).clicked() {
                        self.send_host_control(ClientMessage::CloseSession {
                            session_id: id.clone(),
                            reason: reason.to_owned(),
                        });
                        self.host_auth_deadline = None;
                        self.host_status = reason.to_owned();
                        self.finish_host_session(&id, reason);
                    }
                });
            });
        });
    }

    fn draw_address_bar(&mut self, ui: &mut Ui) {
        bar(Panel::top("address"), SURFACE, 14).show(ui, |ui| {
            let idle = self.controller_client.is_none();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let field_width = ui.available_width() - 2.0 * (120.0 + 8.0);
                let field = ui.add_enabled(
                    idle,
                    input(&mut self.controller_target, "輸入遠端電腦的 12 位裝置 ID")
                        .font(egui::FontId::proportional(18.0))
                        .desired_width(field_width)
                        .min_size(vec2(field_width, 44.0)),
                );
                english_only(ui, &field);
                let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let size = vec2(120.0, 44.0);
                if idle {
                    if ui.add(primary("連線", 120.0).min_size(size)).clicked() || submitted {
                        self.connect();
                    }
                } else if ui.add(danger("取消連線", 120.0).min_size(size)).clicked() {
                    self.stop_controller();
                }
                if ui
                    .add(secondary("加入清單", 120.0).min_size(size))
                    .clicked()
                {
                    self.computers.id = self.controller_target.trim().to_owned();
                    self.computers.name.clear();
                    self.page = Page::Computers;
                }
            });
            if !self.connecting && self.controller_status != "尚未連線" {
                ui.label(RichText::new(&self.controller_status).color(MUTED));
            }
        });
    }

    /// Shows how the connection proceeds, and takes the password or code.
    fn draw_connect_dialog(&mut self, ctx: &egui::Context) {
        if !self.connecting {
            return;
        }
        let idle = self.controller_client.is_none();
        let code = self
            .controller_ready
            .as_ref()
            .is_some_and(|ready| matches!(ready.secret_kind, SecretKind::OneTimeCode));
        // Unknown until the other side answered.
        let (password, confirm) = self.controller_options.unwrap_or((true, true));
        let asking = !idle && !code && !self.controller_unattended;
        let password_field = password && (idle || asking);
        let network = self.network_scope();
        let name = self
            .computers
            .store
            .as_ref()
            .and_then(|store| store.computers(&network).ok())
            .and_then(|computers| {
                let target = &self.controller_target;
                computers.into_iter().find(|c| c.device_id == *target)
            })
            .map(|computer| computer.name)
            .filter(|name| *name != self.controller_target);
        let (mut submit, mut cancel) = (false, false);
        egui::Modal::new(egui::Id::unique("connect-dialog"))
            .frame(card().inner_margin(24.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                let id = group_id(&self.controller_target);
                ui.label(
                    RichText::new(format!("連線到 {}", name.as_ref().unwrap_or(&id)))
                        .size(20.0)
                        .strong(),
                );
                if name.is_some() {
                    ui.label(RichText::new(id).color(MUTED));
                }
                if code {
                    ui.label("對方已同意。請輸入對方電腦顯示的 6 位驗證碼");
                } else if idle {
                    ui.label(RichText::new(&self.controller_status).color(DANGER));
                } else if confirm || self.controller_unattended {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0).color(ACCENT_TEXT));
                        ui.label(if asking && self.controller_options.is_some() {
                            "等待對方在那台電腦上確認…"
                        } else {
                            &self.controller_status
                        });
                    });
                }
                if !password && !code {
                    let text = "對方沒有設定密碼，只能由對方在那台電腦上確認。";
                    ui.label(RichText::new(text).color(DANGER));
                } else if password_field {
                    ui.label(if asking && confirm {
                        "知道密碼的話，直接輸入就能連線："
                    } else {
                        "請輸入對方電腦的密碼："
                    });
                }
                if code || password_field {
                    let hint = if code { "驗證碼" } else { "密碼" };
                    let secret = ui.add(
                        input(&mut self.controller_secret, hint)
                            .password(!code)
                            .desired_width(ui.available_width()),
                    );
                    submit = secret.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if !submit && ui.memory(|m| m.focused().is_none()) {
                        secret.request_focus();
                    }
                    english_only(ui, &secret);
                    if !code {
                        ui.checkbox(&mut self.remember_password, "記住密碼，下次直接連線");
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let width = (ui.available_width() - 8.0) / 2.0;
                    if code || password_field || idle {
                        // Without a password, only asking once more is left.
                        let ready = idle || !self.controller_secret.is_empty();
                        submit |= ui.add_enabled(ready, primary("連線", width)).clicked();
                    }
                    cancel = ui.add(secondary("取消", width)).clicked();
                });
                cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        if cancel {
            self.cancel_connecting();
        } else if submit {
            self.submit_secret();
        }
    }

    fn draw_home(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            dot(ui, self.host_color());
            ui.label(RichText::new(&self.config.display_name).size(25.0).strong());
            // A long message must not make the page wider than the window.
            ui.add(egui::Label::new(RichText::new(&self.host_status).color(MUTED)).truncate());
        });
        ui.add_space(16.0);
        let rect = equal_row(ui, 1, 152.0)[0];
        card_at(ui, rect, |ui| {
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new("這台電腦的 ID").color(MUTED));
                let (line, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
                if let Some(id) = self.current_id().map(str::to_owned) {
                    let text = group_id(&id);
                    let font = bold(ui.ctx(), 34.0);
                    let size = ui
                        .painter()
                        .layout_no_wrap(text.clone(), font.clone(), DEVICE_ID)
                        .size();
                    // The number and the icon are centered together.
                    let (button, gap) = (36.0, 8.0);
                    let left = line.center().x - (size.x + gap + button) / 2.0;
                    let number =
                        Rect::from_min_size(pos2(left, line.center().y - size.y / 2.0), size);
                    let text = RichText::new(text).font(font).color(DEVICE_ID);
                    ui.place(number, egui::Label::new(text).extend());
                    let icon = Rect::from_center_size(
                        pos2(number.right() + gap + button / 2.0, line.center().y),
                        vec2(button, button),
                    );
                    if copy_button(ui, icon).clicked() {
                        ui.ctx().copy_text(id);
                        self.notice = "已複製裝置 ID".to_owned();
                    }
                } else {
                    ui.painter().text(
                        line.center(),
                        egui::Align2::CENTER_CENTER,
                        "啟用遠端存取後會取得 ID",
                        egui::FontId::proportional(20.0),
                        MUTED,
                    );
                }
                self.host_toggle(ui, 136.0);
            });
        });
        ui.add_space(12.0);
        section_header(ui, "我的電腦", |ui| {
            if ui.add(secondary("管理清單", 104.0)).clicked() {
                self.page = Page::Computers;
            }
        });
        self.draw_tiles(ui, false);
        if cfg!(windows) && !self.starts_with_windows {
            ui.add_space(12.0);
            let rect = equal_row(ui, 1, 64.0)[0];
            paint_card(ui, rect);
            let mut line = ui.new_child(
                UiBuilder::new()
                    .max_rect(rect.shrink2(vec2(20.0, 12.0)))
                    .layout(Layout::right_to_left(Align::Center)),
            );
            if line.add(secondary("啟用", 136.0)).clicked() {
                self.change_start_with_windows(true);
            }
            line.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label("開機後自動在背景執行，不用打開程式也能連到這台電腦");
            });
        }
    }

    fn change_start_with_windows(&mut self, enabled: bool) {
        self.notice = match session::set_start_with_windows(enabled) {
            Ok(()) if enabled => "已啟用，下次登入 Windows 會自動執行".to_owned(),
            Ok(()) => "已停用開機自動執行".to_owned(),
            Err(error) => format!("無法變更設定：{error:#}"),
        };
        self.starts_with_windows = session::starts_with_windows();
    }

    fn host_toggle(&mut self, ui: &mut Ui, width: f32) {
        if self.host_client.is_none() {
            if ui.add(secondary("啟用遠端存取", width)).clicked() {
                self.start_host();
            }
        } else if ui.add(secondary("暫停遠端存取", width)).clicked() {
            self.stop_host();
        }
    }

    fn draw_computers(&mut self, ui: &mut Ui) {
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("新增或更新電腦").size(17.0).strong());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let width = (ui.available_width() - 104.0 - 16.0) / 2.0;
                let id = ui.add(input(&mut self.computers.id, "裝置 ID").desired_width(width));
                english_only(ui, &id);
                ui.add(
                    input(&mut self.computers.name, "自訂名稱，例如：家裡桌機")
                        .desired_width(width),
                );
                if ui
                    .add_enabled(self.computers.store.is_some(), primary("儲存", 104.0))
                    .clicked()
                {
                    self.save_computer();
                }
            });
        });
        ui.add_space(12.0);
        section_header(ui, "電腦清單", |ui| {
            if ui.add(secondary("重新整理", 104.0)).clicked() {
                self.computers.last_refresh = None;
                self.refresh_computer_status();
            }
            ui.add(input(&mut self.computers.search, "搜尋名稱或 ID").desired_width(240.0));
        });
        self.draw_tiles(ui, true);
    }

    fn save_computer(&mut self) {
        let network = self.network_scope();
        let Some(store) = &self.computers.store else {
            return;
        };
        match store.save_computer(&network, &self.computers.id, &self.computers.name) {
            Ok(()) => {
                self.computers.id.clear();
                self.computers.name.clear();
                self.computers.message = "電腦已儲存".into();
                self.computers.last_refresh = None;
            }
            Err(error) => self.computers.message = format!("{error:#}"),
        }
    }

    fn draw_rename_dialog(&mut self, ctx: &egui::Context) {
        let Some(renaming) = &mut self.computers.renaming else {
            return;
        };
        let (mut save, mut cancel) = (false, false);
        egui::Modal::new(egui::Id::unique("rename-dialog"))
            .frame(card().inner_margin(24.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(RichText::new("編輯名稱").size(20.0).strong());
                ui.label(RichText::new(group_id(&renaming.id)).color(MUTED));
                let name = ui.add(
                    input(&mut renaming.name, "電腦名稱，例如：家裡桌機")
                        .char_limit(80)
                        .desired_width(ui.available_width()),
                );
                save = name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !renaming.opened {
                    renaming.opened = true;
                    name.request_focus();
                    // Typing replaces the old name.
                    let mut state = egui::text_edit::TextEditState::default();
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(renaming.name.chars().count()),
                        )));
                    state.store(ui.ctx(), name.id);
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let width = (ui.available_width() - 8.0) / 2.0;
                    save |= ui.add(primary("儲存", width)).clicked();
                    cancel = ui.add(secondary("取消", width)).clicked();
                });
                cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        if cancel {
            self.computers.renaming = None;
        } else if save && let Some(renaming) = self.computers.renaming.take() {
            let network = self.network_scope();
            if let Some(store) = &self.computers.store {
                self.computers.message =
                    match store.save_computer(&network, &renaming.id, &renaming.name) {
                        Ok(()) => String::new(),
                        Err(error) => format!("無法儲存名稱：{error:#}"),
                    };
            }
        }
    }

    fn draw_specs_dialog(&mut self, ctx: &egui::Context) {
        let Some(shown) = &self.computers.showing else {
            return;
        };
        let mut close = false;
        let dialog = egui::Modal::new(egui::Id::unique("specs-dialog"))
            .frame(card().inner_margin(24.0))
            .show(ctx, |ui| {
                ui.set_width(540.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(RichText::new("電腦配備").size(20.0).strong());
                ui.add(egui::Label::new(RichText::new(&shown.title).color(MUTED)).truncate());
                ui.add_space(4.0);
                if let Some((specs, at)) = &shown.specs {
                    for (label, value) in specs.lines() {
                        ui.horizontal_top(|ui| {
                            let (label_rect, _) =
                                ui.allocate_exact_size(vec2(88.0, 20.0), Sense::hover());
                            ui.painter().text(
                                label_rect.left_top(),
                                egui::Align2::LEFT_TOP,
                                label,
                                egui::FontId::proportional(15.0),
                                MUTED,
                            );
                            ui.add(egui::Label::new(value).wrap());
                        });
                    }
                    if let Some(at) = at {
                        let text = format!("{} 連線時的資料", display_time(Some(at)));
                        ui.label(RichText::new(text).size(13.0).color(MUTED));
                    }
                } else {
                    ui.label(
                        "還沒有這台電腦的配備資料。兩台都更新到新版後，連線一次就會自動取得；對方也可以在「設定 → 安全性」關閉。",
                    );
                }
                ui.add_space(4.0);
                close = ui
                    .add(secondary("關閉", ui.available_width()))
                    .clicked();
            });
        if close || dialog.should_close() {
            self.computers.showing = None;
            self.remote_focus = self.controller_started_at.is_some() && self.page == Page::Control;
        }
    }

    fn draw_history(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        let mut clear = false;
        section_header(ui, "連線紀錄", |ui| {
            if self.history.clearing {
                if ui.add(secondary("取消", 88.0)).clicked() {
                    self.history.clearing = false;
                }
                clear = ui.add(danger("確定清除", 104.0)).clicked();
            } else if ui
                .add_enabled(
                    !self.history.records.is_empty(),
                    secondary("清除紀錄", 104.0),
                )
                .clicked()
            {
                self.history.clearing = true;
            }
        });
        if clear {
            let incoming = self.history.incoming;
            self.history.clearing = false;
            self.history.note(|history| history.clear(incoming));
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (incoming, label) in [(true, "誰連到這台"), (false, "我連過誰")] {
                let selected = self.history.incoming == incoming;
                let choice = if selected {
                    primary(label, 136.0)
                } else {
                    secondary(label, 136.0)
                };
                if ui.add(choice.selected(selected)).clicked() && !selected {
                    self.history.incoming = incoming;
                    self.history.clearing = false;
                    self.history.loaded = None;
                }
            }
        });
        self.history.refresh();
        // How long a connection lasts, and what others do in the meantime.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        if !self.history.message.is_empty() {
            ui.label(RichText::new(&self.history.message).color(DANGER));
        }
        if self.history.incoming && self.history.wrong_attempts > 0 {
            let count = self.history.wrong_attempts;
            let text = format!("最近 30 天有 {count} 次密碼或驗證碼輸入錯誤。");
            ui.label(RichText::new(text).color(DANGER));
        }
        ui.add_space(4.0);
        if self.history.records.is_empty() {
            let rect = equal_row(ui, 1, 96.0)[0];
            paint_card(ui, rect);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if self.history.incoming {
                    "還沒有人連線到這台電腦。"
                } else {
                    "還沒有從這台電腦連線出去。"
                },
                egui::FontId::proportional(15.0),
                MUTED,
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = 8.0;
        for record in &self.history.records {
            draw_record(ui, record);
        }
        if self.history.incoming {
            note(
                ui,
                "名稱和 ID 由對方電腦提供，只能用來辨認，不能當作身分證明。",
            );
        }
    }

    fn draw_tiles(&mut self, ui: &mut Ui, use_search: bool) {
        if !self.computers.message.is_empty() {
            ui.label(RichText::new(&self.computers.message).color(MUTED));
        }
        let network = self.network_scope();
        let mut computers = match self.computers.store.as_ref().map(|s| s.computers(&network)) {
            Some(Ok(computers)) => computers,
            Some(Err(error)) => {
                ui.label(format!("無法讀取清單：{error:#}"));
                return;
            }
            None => return,
        };
        let empty = computers.is_empty();
        if use_search {
            let query = self.computers.search.trim().to_lowercase();
            computers.retain(|c| {
                c.name.to_lowercase().contains(&query)
                    || c.device_id.to_lowercase().contains(&query)
            });
        }
        if computers.is_empty() {
            let rect = equal_row(ui, 1, 96.0)[0];
            paint_card(ui, rect);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if empty {
                    "連線過的電腦會自動出現在這裡，下次直接按「連線」即可。"
                } else {
                    "沒有符合的電腦"
                },
                egui::FontId::proportional(15.0),
                MUTED,
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = GAP;
        let columns = (((ui.available_width() + GAP) / (200.0 + GAP)) as usize).clamp(1, 6);
        let tile_width = (ui.available_width() - GAP * (columns - 1) as f32) / columns as f32;
        for row in computers.chunks(columns) {
            let rects = equal_row(ui, columns, tile_width * PREVIEW_SHAPE + 112.0);
            for (computer, rect) in row.iter().zip(rects) {
                self.draw_tile(ui, rect, computer, &network);
            }
        }
    }

    fn draw_tile(&mut self, ui: &mut Ui, rect: Rect, computer: &Computer, network: &str) {
        let (status, color) = match self
            .computers
            .states
            .get(&computer.device_id)
            .filter(|s| s.checked.elapsed() < Duration::from_secs(25))
        {
            Some(s) if s.online && s.busy => ("使用中", BUSY),
            Some(s) if s.online => ("在線", ONLINE),
            Some(_) if self.config.lan_mode => ("未回應", MUTED),
            Some(_) => ("離線", MUTED),
            None => ("狀態未知", MUTED),
        };
        paint_card(ui, rect);
        let preview =
            Rect::from_min_size(rect.min, vec2(rect.width(), rect.width() * PREVIEW_SHAPE))
                .shrink(1.0);
        let top_corners = CornerRadius {
            nw: 7,
            ne: 7,
            sw: 0,
            se: 0,
        };
        ui.painter().rect_filled(preview, top_corners, RAISED);
        let key = (network.to_owned(), computer.device_id.clone());
        let texture = self.computers.thumbnails.entry(key).or_insert_with(|| {
            let bytes = self
                .computers
                .store
                .as_ref()?
                .thumbnail(network, &computer.device_id)
                .ok()??;
            let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            Some(ui.ctx().load_texture(
                format!("computer-thumbnail-{network}-{}", computer.device_id),
                egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()),
                egui::TextureOptions::LINEAR,
            ))
        });
        if let Some(texture) = texture {
            let size = texture.size_vec2();
            // Other screen shapes lose a little at the edges and leave no gap.
            let scale = (preview.width() / size.x).max(preview.height() / size.y);
            let shown = preview.size() / (size * scale);
            ui.painter().add(
                egui::epaint::RectShape::filled(preview, top_corners, Color32::WHITE)
                    .with_texture(texture.id(), Rect::from_center_size(pos2(0.5, 0.5), shown)),
            );
        } else {
            monitor_icon(ui.painter(), preview.center(), color);
        }

        // Keyed by device so an open menu stays with its computer when the
        // list is filtered or reordered.
        let mut tile = ui.new_child(
            UiBuilder::new()
                .id_salt(&computer.device_id)
                .max_rect(
                    Rect::from_min_max(pos2(rect.left(), preview.bottom()), rect.max).shrink(12.0),
                )
                .layout(Layout::top_down(Align::Min)),
        );
        let ui = &mut tile;
        ui.spacing_mut().item_spacing = vec2(8.0, 4.0);

        let star = Rect::from_min_size(
            pos2(rect.right() - 38.0, rect.top() + 6.0),
            vec2(32.0, 32.0),
        );
        // Readable on any picture.
        ui.painter()
            .circle_filled(star.center(), 15.0, Color32::from_white_alpha(225));
        let (star_text, star_color, star_hint) = if computer.favorite {
            ("★", BUSY, "取消收藏")
        } else {
            ("☆", MUTED, "加入收藏")
        };
        if ui
            .place(
                star,
                Button::new(RichText::new(star_text).size(18.0).color(star_color)).frame(false),
            )
            .on_hover_text(star_hint)
            .clicked()
        {
            if let Some(store) = &self.computers.store {
                if let Err(error) = store.favorite(network, &computer.device_id, !computer.favorite)
                {
                    self.computers.message = format!("{error:#}");
                }
            }
        }

        ui.add(egui::Label::new(RichText::new(&computer.name).strong()).truncate());
        ui.horizontal(|ui| {
            ui.set_height(18.0);
            let id = group_id(&computer.device_id);
            ui.label(RichText::new(id).size(13.0).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(status).size(13.0).color(color))
                    .on_hover_text(format!(
                        "最後在線：{}",
                        display_time(computer.last_seen.as_deref())
                    ));
            });
        });
        bottom_row(ui, |ui, width| {
            if ui
                .add_enabled(self.controller_client.is_none(), primary("連線", width))
                .clicked()
            {
                self.controller_target = computer.device_id.clone();
                self.page = Page::Control;
                self.connect();
            }
            egui::containers::menu::MenuButton::from_button(secondary("更多", width)).ui(
                ui,
                |ui| {
                    ui.set_min_width(120.0);
                    if ui.button("編輯名稱").clicked() {
                        // Without a name of its own it shows its ID.
                        let named = computer.name != computer.device_id;
                        self.computers.renaming = Some(super::Renaming {
                            id: computer.device_id.clone(),
                            name: named.then(|| computer.name.clone()).unwrap_or_default(),
                            opened: false,
                        });
                    }
                    if ui.button("電腦配備").clicked() {
                        self.show_specs(&computer.device_id);
                    }
                    if ui.button("複製 ID").clicked() {
                        ui.ctx().copy_text(computer.device_id.clone());
                    }
                    if computer.has_password && ui.button("忘記密碼").clicked() {
                        if let Some(store) = &self.computers.store
                            && let Err(error) =
                                store.set_password(network, &computer.device_id, None)
                        {
                            self.computers.message = format!("{error:#}");
                        }
                    }
                    if ui.button("移出清單").clicked() {
                        if let Some(store) = &self.computers.store {
                            if let Err(error) = store.forget(network, &computer.device_id) {
                                self.computers.message = format!("{error:#}");
                            }
                        }
                        self.computers.states.remove(&computer.device_id);
                        self.computers
                            .thumbnails
                            .remove(&(network.to_owned(), computer.device_id.clone()));
                    }
                },
            );
        });
    }

    fn draw_settings(&mut self, ui: &mut Ui) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            ui.vertical(|ui| {
                ui.set_width(168.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                for (tab, label) in [
                    (SettingsTab::General, "一般"),
                    (SettingsTab::Connection, "連線"),
                    (SettingsTab::Security, "安全性"),
                    (SettingsTab::Display, "畫質"),
                ] {
                    if settings_tab(ui, label, self.settings_tab == tab) {
                        self.settings_tab = tab;
                    }
                }
            });
            card().show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    match self.settings_tab {
                        SettingsTab::General => self.settings_general(ui),
                        SettingsTab::Connection => self.settings_connection(ui),
                        SettingsTab::Security => self.settings_security(ui),
                        SettingsTab::Display => self.settings_display(ui),
                    }
                });
            });
        });
    }

    fn settings_general(&mut self, ui: &mut Ui) {
        settings_title(ui, "一般");
        let idle = self.host_client.is_none() && self.controller_client.is_none();
        row(ui, "裝置 ID", |ui| {
            match self.current_id().map(group_id) {
                Some(id) => {
                    let (icon, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    if copy_button(ui, icon).clicked() {
                        ui.ctx().copy_text(id.replace(' ', ""));
                        self.notice = "已複製裝置 ID".to_owned();
                    }
                    let font = bold(ui.ctx(), 17.0);
                    ui.label(RichText::new(id).font(font).color(DEVICE_ID));
                }
                None => {
                    ui.label("尚未註冊");
                }
            }
        });
        row(ui, "遠端存取", |ui| {
            self.host_toggle(ui, 128.0);
            dot(ui, self.host_color());
            ui.add(egui::Label::new(RichText::new(&self.host_status).color(MUTED)).truncate());
        });
        row(ui, "本機名稱", |ui| {
            ui.add_enabled_ui(idle, |ui| {
                ui.add(input(&mut self.config.display_name, "").desired_width(280.0));
                if ui.add(primary("儲存", 88.0)).clicked() {
                    self.save_config();
                }
            });
        });
        #[cfg(windows)]
        row(ui, "開機自動執行", |ui| {
            let mut enabled = self.starts_with_windows;
            if ui
                .checkbox(&mut enabled, "登入 Windows 後在背景待命")
                .changed()
            {
                self.change_start_with_windows(enabled);
            }
        });
        #[cfg(windows)]
        row(ui, "關閉視窗時", |ui| {
            let text = "留在背景，讓別人可以繼續連線";
            if ui
                .checkbox(&mut self.config.run_in_background, text)
                .changed()
            {
                self.save_config();
            }
        });
        if let Ok(dir) = AppConfig::data_dir() {
            row(ui, "資料位置", |ui| {
                if ui.add(secondary("開啟資料夾", 128.0)).clicked() {
                    let opener = if cfg!(windows) {
                        "explorer"
                    } else if cfg!(target_os = "macos") {
                        "open"
                    } else {
                        "xdg-open"
                    };
                    let _ = std::process::Command::new(opener).arg(&dir).spawn();
                }
                let path = RichText::new(dir.display().to_string()).color(MUTED);
                ui.add(egui::Label::new(path).truncate()).on_hover_text(
                    if AppConfig::is_portable() {
                        "可攜模式（資料存於程式旁）"
                    } else {
                        "本機模式（資料存於目前使用者帳號）"
                    },
                );
            });
        }
        row(ui, "疑難排解", |ui| {
            if ui.add(secondary("匯出診斷檔", 128.0)).clicked() {
                self.export_diagnostics();
            }
            ui.add(egui::Label::new(RichText::new(&self.export_status).color(MUTED)).truncate());
        });
        if !idle {
            locked_hint(ui);
        }
    }

    fn settings_connection(&mut self, ui: &mut Ui) {
        settings_title(ui, "連線");
        let idle = self.host_client.is_none() && self.controller_client.is_none();
        ui.add_enabled_ui(idle, |ui| {
            row(ui, "連線方式", |ui| {
                for (lan_mode, label) in [(true, "區網直連"), (false, "跨網路 P2P")] {
                    let selected = self.config.lan_mode == lan_mode;
                    let choice = if selected {
                        primary(label, 136.0)
                    } else {
                        secondary(label, 136.0)
                    };
                    if ui.add(choice.selected(selected)).clicked() && !selected {
                        self.config.lan_mode = lan_mode;
                        self.save_config();
                    }
                }
            });
            if !self.config.lan_mode {
                row(ui, "ID 協調服務", |ui| {
                    let url =
                        ui.add(input(&mut self.config.server_url, "wss://").desired_width(280.0));
                    english_only(ui, &url);
                    if ui.add(primary("儲存", 88.0)).clicked() {
                        self.save_config();
                    }
                });
            }
        });
        note(
            ui,
            if self.config.lan_mode {
                "兩台電腦需在同一個區域網路。"
            } else {
                "協調服務只交換連線資訊，畫面與操作資料走加密直連。"
            },
        );
        if !idle {
            locked_hint(ui);
        }
    }

    fn settings_security(&mut self, ui: &mut Ui) {
        settings_title(ui, "安全性");
        let configured = self.config.protected_password.is_some();
        let before = (self.config.accept_confirmed, self.config.accept_password);
        row(ui, "連線方式", |ui| {
            let config = &mut self.config;
            ui.checkbox(&mut config.accept_confirmed, "由這台電腦確認");
            ui.checkbox(&mut config.accept_password, "輸入密碼");
        });
        let (confirmed, password) = (self.config.accept_confirmed, self.config.accept_password);
        if (confirmed, password) != before {
            self.save_config();
        }
        let problem = match (confirmed, password && configured) {
            (true, true) => None,
            (true, false) if password => Some("尚未設定密碼，別人只能等這台電腦確認後才能連線。"),
            (true, false) => None,
            (false, true) => None,
            (false, false) => {
                Some("目前沒有人能連線到這台電腦，請設定密碼或勾選「由這台電腦確認」。")
            }
        };
        match problem {
            Some(problem) => {
                ui.label(RichText::new(problem).color(DANGER));
            }
            None => note(
                ui,
                "對方輸入 ID 後，這台電腦會詢問是否同意；知道密碼的人可以直接連線。",
            ),
        }
        row(ui, "密碼狀態", |ui| {
            dot(ui, if configured { ONLINE } else { DANGER });
            ui.label(if configured {
                RichText::new("已設定")
            } else {
                RichText::new("尚未設定").color(DANGER)
            });
        });
        row(ui, "新密碼", |ui| {
            let field = ui.add(
                input(&mut self.new_password, "至少 8 個字元")
                    .id(egui::Id::unique("settings-new-password"))
                    .password(!self.show_password)
                    .desired_width(280.0),
            );
            english_only(ui, &field);
        });
        row(ui, "再次確認", |ui| {
            let field = ui.add(
                input(&mut self.confirm_password, "再次輸入新密碼")
                    .id(egui::Id::unique("settings-confirm-password"))
                    .password(!self.show_password)
                    .desired_width(280.0),
            );
            english_only(ui, &field);
        });
        row(ui, "", |ui| {
            ui.checkbox(&mut self.show_password, "顯示密碼");
            if ui.add(primary("設定密碼", 136.0)).clicked() {
                self.store_password();
            }
            if ui
                .add_enabled(configured, secondary("停用密碼", 136.0))
                .clicked()
            {
                match self.config.set_password(None) {
                    Ok(()) => {
                        self.new_password.clear();
                        self.confirm_password.clear();
                        self.notice = "已停用密碼".to_owned();
                    }
                    Err(error) => self.notice = format!("停用密碼失敗：{error:#}"),
                }
            }
        });
        note(
            ui,
            if cfg!(windows) {
                "密碼以 Windows DPAPI 加密。"
            } else {
                "密碼以目前使用者的本機金鑰加密。"
            },
        );
        note(ui, "密碼可使用英文、數字及符號，大小寫和空白都會保留。");
        ui.add_space(12.0);
        row(ui, "電腦配備", |ui| {
            let text = "讓連線進來的人看到這台電腦的配備";
            if ui.checkbox(&mut self.config.share_specs, text).changed() {
                self.save_config();
            }
            if ui.add(secondary("查看內容", 104.0)).clicked() {
                self.computers.showing = Some(ShownSpecs {
                    title: self.config.display_name.clone(),
                    specs: Some((Specs::of_this_computer(), None)),
                });
            }
        });
        note(
            ui,
            "只在驗證通過後提供，不包含序號、使用者帳號和已安裝的軟體。",
        );
        if !cfg!(windows) {
            return;
        }
        row(ui, "複製與貼上", |ui| {
            let text = "連線時共用剪貼簿，可互相複製檔案和文字";
            if ui
                .checkbox(&mut self.config.share_clipboard, text)
                .changed()
            {
                let enabled = self.config.share_clipboard;
                self.share.enabled.store(enabled, Ordering::Relaxed);
                self.save_config();
            }
        });
        let enabled = self.can_take_over.load(Ordering::Relaxed);
        let waiting = self.changing_take_over.is_some();
        row(ui, "接手遠端桌面", |ui| {
            dot(ui, if enabled { ONLINE } else { MUTED });
            ui.label(if enabled { "已啟用" } else { "未啟用" });
            let label = match (waiting, enabled) {
                (true, _) => "請在 Windows 按「是」…",
                (false, true) => "停用",
                (false, false) => "啟用",
            };
            if ui.add_enabled(!waiting, secondary(label, 180.0)).clicked() {
                self.change_take_over(!enabled);
            }
        });
        note(
            ui,
            "啟用後，別人操控這台電腦時會自動中斷 Windows 遠端桌面，改在實體螢幕繼續；實體螢幕會保持未鎖定。需要系統管理員授權一次。",
        );
    }

    fn settings_display(&mut self, ui: &mut Ui) {
        settings_title(ui, "畫質");
        let before = video_settings(&self.config);
        choices(
            ui,
            "解析度上限",
            &mut self.config.video_height,
            &[
                (720, "720p"),
                (1080, "1080p"),
                (1440, "1440p"),
                (0, "原始解析度"),
            ],
        );
        choices(
            ui,
            "每秒張數",
            &mut self.config.video_fps,
            &[(30, "30"), (60, "60"), (144, "144")],
        );
        let settings = video_settings(&self.config);
        if settings != before {
            *lock(&self.host_media.settings) = settings;
            self.save_config();
        }
        note(
            ui,
            "套用於別人連到這台電腦時。網路跟不上會自動降低流量；超過螢幕更新率的張數沒有作用。",
        );
    }

    pub(super) fn draw_session(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        bar(Panel::top("session-toolbar"), SURFACE, 8).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(CONTROL_HEIGHT);
                ui.spacing_mut().item_spacing.x = 8.0;
                dot(ui, ONLINE);
                ui.label(if self.controller_allow_control {
                    "可操控"
                } else {
                    "僅觀看"
                });
                let (size, fps) = {
                    let mut screen = lock(&self.viewer.screen);
                    (screen.size, screen.frames_per_second())
                };
                if size.1 > 0 {
                    ui.label(RichText::new(format!("{}p · {fps} 張/秒", size.1)).color(MUTED));
                }
                if let Some(rtt) = self.relay_rtt_ms {
                    let label = ui.label(RichText::new(format!("{rtt} ms")).color(MUTED));
                    if let Some(peer) = &self.direct_peer {
                        label.on_hover_text(format!("P2P 加密直連 · {peer} · 未使用中繼"));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(danger("中斷", 104.0)).clicked() {
                        self.stop_controller();
                    }
                    let label = if self.fullscreen {
                        "離開全螢幕"
                    } else {
                        "全螢幕"
                    };
                    if ui.add(secondary(label, 104.0)).clicked() {
                        self.fullscreen = !self.fullscreen;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                    }
                    let label = if self.actual_size {
                        "符合視窗"
                    } else {
                        "實際尺寸"
                    };
                    if ui.add(secondary(label, 104.0)).clicked() {
                        self.actual_size = !self.actual_size;
                    }
                    if ui.add(secondary("電腦配備", 104.0)).clicked() {
                        self.show_specs(&self.controller_target.clone());
                    }
                });
            });
        });
        let blocked = lock(&self.viewer.screen).blocked;
        if blocked {
            bar(Panel::top("session-blocked"), RAISED, 10).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(CONTROL_HEIGHT);
                    dot(ui, BUSY);
                    ui.label("對方電腦停在鎖定畫面或系統管理員確認視窗，解除後即可繼續操控。");
                });
            });
        }
        self.remote_rect = None;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BACKGROUND))
            .show(ui, |ui| self.draw_remote_screen(ui, ctx));
        self.forward_controller_input(ctx);
    }

    fn draw_remote_screen(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let (desktop, cursor) = {
            let mut screen = lock(&self.viewer.screen);
            if let Some(image) = screen.jpeg.take() {
                let options = egui::TextureOptions::LINEAR;
                self.jpeg_texture = Some(ctx.load_texture("remote-screen", image, options));
            } else if screen.video {
                self.jpeg_texture = None;
            }
            if let Some(shape) = screen.shape.take() {
                let size = [shape.width as usize, shape.height as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &shape.rgba);
                let options = egui::TextureOptions::LINEAR;
                let hot = vec2(shape.hot_x as f32, shape.hot_y as f32);
                self.cursor_texture =
                    Some((ctx.load_texture("remote-cursor", image, options), hot));
            }
            (screen.desktop, screen.cursor)
        };
        if desktop.0 == 0 || desktop.1 == 0 {
            // Hosts that cannot say why they send nothing.
            let slow = self
                .controller_started_at
                .is_some_and(|start| start.elapsed() > Duration::from_secs(5));
            let text = if slow {
                "還沒收到對方的畫面，請確認對方電腦沒有鎖定。"
            } else {
                "等待安全畫面串流…"
            };
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(text).color(MUTED));
            });
            return;
        }
        // One remote pixel is at most one local pixel, whatever size the
        // picture was sent in.
        let desktop = vec2(desktop.0 as f32, desktop.1 as f32);
        let available = ui.available_size();
        let native = 1.0 / ctx.pixels_per_point().max(1.0);
        let scale = if self.actual_size {
            native
        } else {
            (available.x / desktop.x).min(available.y / desktop.y)
        };
        let size = desktop * scale;
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Center the picture when it is smaller than the window.
                let (area, _) = ui.allocate_exact_size(size.max(available), Sense::hover());
                let rect = Rect::from_center_size(area.center(), size);
                let id = ui.scope_id().with("remote-screen");
                let response = ui.interact(rect, id, Sense::click_and_drag());
                if let Some(texture) = &self.jpeg_texture {
                    egui::Image::new((texture.id(), size)).paint_at(ui, rect);
                } else {
                    ui.painter()
                        .add(self.video_painter.shape(&self.viewer, rect));
                }
                self.remote_rect = Some(rect);
                self.draw_remote_cursor(ui, &response, cursor, scale);
                // An invisible, focused text widget gives Windows IME a real
                // composition target while typing remains on the desktop.
                let ime_rect = Rect::from_min_size(rect.min, vec2(1.0, 1.0));
                // It keeps the focus for as long as the keyboard belongs to the
                // remote desktop; Enter, Tab, Esc and arrows must not move it.
                let id = egui::Id::unique("remote-ime-input");
                ctx.memory_mut(|memory| match memory.has_focus(id) {
                    false if self.remote_focus => memory.request_focus(id),
                    true if !self.remote_focus => memory.surrender_focus(id),
                    _ => {}
                });
                ui.put(
                    ime_rect,
                    egui::TextEdit::singleline(&mut self.local_ime_text)
                        .id(id)
                        .return_key(None)
                        .event_filter(egui::EventFilter {
                            tab: true,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: true,
                        })
                        .frame(Frame::NONE)
                        .text_color(egui::Color32::TRANSPARENT),
                );
            });
    }

    /// Video carries no pointer. While controlling, its shape follows the local
    /// mouse, which feels immediate on any connection.
    fn draw_remote_cursor(
        &self,
        ui: &Ui,
        response: &egui::Response,
        cursor: Option<Option<(i32, i32)>>,
        scale: f32,
    ) {
        let (Some((texture, hot)), Some(Some((x, y)))) = (&self.cursor_texture, cursor) else {
            return;
        };
        let size_scale = scale.max(0.6 / ui.ctx().pixels_per_point());
        let local = response
            .hover_pos()
            .filter(|_| self.controller_allow_control);
        let corner = match local {
            Some(position) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                position - *hot * size_scale
            }
            None => response.rect.min + vec2(x as f32, y as f32) * scale,
        };
        let rect = Rect::from_min_size(corner, texture.size_vec2() * size_scale);
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter()
            .image(texture.id(), rect, whole, Color32::WHITE);
    }

    fn draw_login(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let width = 420.0;
        let left = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.add_space(((ui.available_height() - 560.0) / 2.0).max(0.0));
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(left);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.vertical_centered(|ui| {
                    logo(ui, 44.0);
                    ui.label(RichText::new("Open-MyDesk").size(26.0).strong());
                });
                ui.add_space(8.0);
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.login_form(ui, ctx);
                });
            });
        });
    }

    fn login_form(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let full = ui.available_width();
        let busy = self.login.pending.is_some();
        ui.label(
            RichText::new(if self.login.register {
                "建立帳號"
            } else {
                "登入"
            })
            .size(19.0)
            .strong(),
        );
        ui.add_enabled_ui(!busy, |ui| {
            let email = ui.add(input(&mut self.login.email, "電子郵件").desired_width(full));
            english_only(ui, &email);
            let password = ui.add(
                input(&mut self.login.password, "密碼")
                    .password(true)
                    .desired_width(full),
            );
            english_only(ui, &password);
            if self.login.register {
                let again = ui.add(
                    input(
                        &mut self.login.confirmation,
                        "再次輸入密碼（至少 8 個字元）",
                    )
                    .password(true)
                    .desired_width(full),
                );
                english_only(ui, &again);
            }
            let ready = self.login.settings.email_ready();
            let label = if self.login.register {
                "建立帳號並開始"
            } else {
                "登入"
            };
            let submit = ui.add_enabled(ready, primary(label, full)).clicked();
            let entered = password.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if submit || (ready && entered) {
                self.begin_login(false, false, ctx);
            }
            if ui
                .add_enabled(
                    self.login.settings.google_ready(),
                    secondary("使用 Google 帳號繼續", full),
                )
                .clicked()
            {
                self.begin_login(true, false, ctx);
            }
            ui.horizontal(|ui| {
                if ui
                    .link(if self.login.register {
                        "已有帳號？登入"
                    } else {
                        "還沒有帳號？立即註冊"
                    })
                    .clicked()
                {
                    self.login.register = !self.login.register;
                    self.login.password.clear();
                    self.login.confirmation.clear();
                    self.login.message.clear();
                }
                if !self.login.register {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(ready, egui::Link::new("忘記密碼")).clicked() {
                            self.begin_login(false, true, ctx);
                        }
                    });
                }
            });
        });
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.add(secondary("取消登入", 104.0)).clicked() {
                    self.login.cancel.store(true, Ordering::Relaxed);
                    self.login.pending = None;
                    self.login.message.clear();
                }
            });
        }
        if !self.login.message.is_empty() {
            ui.label(&self.login.message);
        }
        if !self.login.settings.email_ready() || !self.login.settings.google_ready() {
            note(
                ui,
                "帳號服務尚未完成設定，可先不登入直接使用。啟用方式請見 docs/AUTH_SETUP.md。",
            );
        }
        ui.separator();
        let guest_label = if self.config.lan_mode {
            "不登入，使用區網連線"
        } else {
            "不登入，使用現有 P2P 設定"
        };
        if ui
            .add_enabled(!busy, secondary(guest_label, full))
            .clicked()
        {
            // Respect an existing relay configuration; guest mode only
            // changes the account gate, never the user's network settings.
            self.login.guest = true;
            self.config.guest = true;
            self.save_config();
            self.start_host();
        }
    }
}

fn page_panel() -> egui::CentralPanel {
    egui::CentralPanel::default().frame(
        Frame::new()
            .fill(BACKGROUND)
            .inner_margin(Margin::same(PAGE_MARGIN)),
    )
}

fn bar(panel: Panel, fill: Color32, vertical: i8) -> Panel {
    panel.resizable(false).frame(
        Frame::new()
            .fill(fill)
            .inner_margin(Margin::symmetric(PAGE_MARGIN, vertical)),
    )
}

fn card() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(8)
        .inner_margin(20.0)
}

fn paint_card(ui: &Ui, rect: Rect) {
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        SURFACE,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
}

/// One connection: who, when, and how it went.
fn draw_record(ui: &mut Ui, record: &Record) {
    let rect = equal_row(ui, 1, 64.0)[0];
    if !ui.is_rect_visible(rect) {
        return;
    }
    paint_card(ui, rect);
    let inner = rect.shrink2(vec2(16.0, 9.0));
    let (result, color) = match record.outcome {
        Outcome::Waiting => ("等待確認".to_owned(), BUSY),
        Outcome::Connected if record.open => {
            let length = record.connected.map(|start| chrono::Utc::now() - start);
            (format!("連線中 {}", duration(length)), CONNECTED)
        }
        Outcome::Connected => {
            let length = record.connected.zip(record.ended);
            let length = duration(length.map(|(start, end)| end - start));
            (format!("已連線 {length}"), TEXT)
        }
        Outcome::Rejected => ("未獲同意".to_owned(), DANGER),
        Outcome::Wrong => ("密碼或驗證碼錯誤".to_owned(), DANGER),
        Outcome::Cancelled => ("未完成".to_owned(), MUTED),
        Outcome::Failed => ("連線失敗".to_owned(), DANGER),
    };
    let id = record.device_id.as_deref().map(group_id);
    let name = match (&id, record.name.is_empty()) {
        (_, false) => record.name.clone(),
        (Some(id), true) => id.clone(),
        (None, true) => "未提供名稱".to_owned(),
    };
    let mut about: Vec<String> = Vec::new();
    about.extend(id.filter(|id| *id != name));
    about.extend(record.address.clone());
    let mut how: Vec<&str> = Vec::new();
    how.extend(record.by_password.map(|password| match password {
        true => "密碼",
        false => "現場確認",
    }));
    if record.outcome == Outcome::Connected {
        how.push(if record.control {
            "可操控"
        } else {
            "僅觀看"
        });
    } else if record.outcome != Outcome::Wrong && !record.reason.is_empty() {
        how.push(&record.reason);
    }
    let began = record
        .began
        .map(|time| time.with_timezone(&chrono::Local))
        .map(|time| {
            (
                time.format("%Y/%m/%d").to_string(),
                time.format("%H:%M").to_string(),
            )
        })
        .unwrap_or_default();
    let time_width = 92.0;
    let half = (inner.width() - time_width - 2.0 * GAP) / 2.0;
    let mut left = inner.left();
    for (width, upper, lower, color) in [
        (time_width, began.1, began.0, TEXT),
        (half, name, about.join(" · "), TEXT),
        (half, result, how.join(" · "), color),
    ] {
        let column = Rect::from_min_size(pos2(left, inner.top()), vec2(width, inner.height()));
        left += width + GAP;
        let mut column = ui.new_child(
            UiBuilder::new()
                .max_rect(column)
                .layout(Layout::top_down(Align::Min)),
        );
        column.spacing_mut().item_spacing.y = 4.0;
        column.add(egui::Label::new(RichText::new(upper).color(color)).truncate());
        let lower = RichText::new(lower).size(13.0).color(MUTED);
        let lower = column.add(egui::Label::new(lower).truncate());
        if record.outcome == Outcome::Connected && !record.reason.is_empty() {
            lower.on_hover_text(format!("結束原因：{}", record.reason));
        }
    }
}

fn duration(length: Option<chrono::TimeDelta>) -> String {
    let Some(seconds) = length.map(|length| length.num_seconds().max(0)) else {
        return String::new();
    };
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} 秒"),
        (0, minutes, seconds) => format!("{minutes} 分 {seconds} 秒"),
        (hours, minutes, _) => format!("{hours} 小時 {minutes} 分"),
    }
}

/// Reserves one row and divides it into `count` rectangles of identical size.
fn equal_row(ui: &mut Ui, count: usize, height: f32) -> Vec<Rect> {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let width = (row.width() - GAP * (count - 1) as f32) / count as f32;
    (0..count)
        .map(|i| {
            Rect::from_min_size(
                row.min + vec2(i as f32 * (width + GAP), 0.0),
                vec2(width, height),
            )
        })
        .collect()
}

fn card_at(ui: &mut Ui, rect: Rect, contents: impl FnOnce(&mut Ui)) {
    paint_card(ui, rect);
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink(20.0))
            .layout(Layout::top_down(Align::Min)),
    );
    child.spacing_mut().item_spacing.y = 4.0;
    contents(&mut child);
}

/// Equal-width slots for two buttons, pinned to the bottom edge of a card.
fn bottom_row(ui: &mut Ui, contents: impl FnOnce(&mut Ui, f32)) {
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let width = (ui.available_width() - 8.0) / 2.0;
            contents(ui, width);
        });
    });
}

fn section_header(ui: &mut Ui, title: &str, actions: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_height(CONTROL_HEIGHT);
        ui.label(RichText::new(title).size(19.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            actions(ui);
        });
    });
}

fn settings_title(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).size(19.0).strong());
    ui.separator();
}

/// One settings line with a fixed label column.
fn row(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_height(CONTROL_HEIGHT);
        ui.spacing_mut().item_spacing.x = 8.0;
        let (rect, _) = ui.allocate_exact_size(vec2(LABEL_WIDTH, CONTROL_HEIGHT), Sense::hover());
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(15.0),
            MUTED,
        );
        contents(ui);
    });
}

/// A settings line with one equally wide button per value.
fn choices(ui: &mut Ui, label: &str, value: &mut u32, options: &[(u32, &str)]) {
    row(ui, label, |ui| {
        for (option, text) in options {
            let selected = value == option;
            let button = if selected {
                primary(text, 112.0)
            } else {
                secondary(text, 112.0)
            };
            if ui.add(button.selected(selected)).clicked() {
                *value = *option;
            }
        }
    });
}

fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(MUTED));
}

fn locked_hint(ui: &mut Ui) {
    note(ui, "反灰的項目需先暫停遠端存取，並中斷遠端連線後才能變更。");
}

fn input<'a>(text: &'a mut String, hint: &'static str) -> TextEdit<'a> {
    TextEdit::singleline(text)
        .hint_text(RichText::new(hint).color(MUTED))
        .margin(Margin::symmetric(12, 4))
        .align(egui::Align2::LEFT_CENTER)
        .min_size(vec2(0.0, CONTROL_HEIGHT))
}

/// For IDs and passwords: switches Chinese input off while the field is in use,
/// so that keys type what is printed on them.
fn english_only(ui: &Ui, field: &egui::Response) {
    if field.has_focus() {
        ui.output_mut(|output| output.ime = None);
    }
}

fn filled(label: &str, width: f32, fill: Color32) -> Button<'_> {
    let color = if fill == DANGER { Color32::WHITE } else { TEXT };
    centered(RichText::new(label).color(color))
        .fill(fill)
        .stroke(Stroke::new(
            1.0,
            if fill == DANGER {
                DANGER
            } else {
                Color32::from_rgb(79, 106, 28)
            },
        ))
        .min_size(vec2(width, CONTROL_HEIGHT))
}

fn primary(label: &str, width: f32) -> Button<'_> {
    filled(label, width, ACCENT)
}

fn danger(label: &str, width: f32) -> Button<'_> {
    filled(label, width, DANGER)
}

fn secondary(label: &str, width: f32) -> Button<'_> {
    centered(RichText::new(label)).min_size(vec2(width, CONTROL_HEIGHT))
}

/// Buttons wider than their label would otherwise align it to the left.
fn centered<'a>(label: RichText) -> Button<'a> {
    Button::new((egui::Atom::grow(), label, egui::Atom::grow()))
}

fn tab(ui: &mut Ui, label: &str, selected: bool) -> bool {
    let color = if selected { TEXT } else { MUTED };
    let font = egui::FontId::proportional(15.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let size = vec2(galley.size().x + 32.0, 48.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    describe_tab(&response, label, selected);
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, 0.0, SURFACE);
    }
    if selected {
        let underline = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 2.0), rect.max);
        ui.painter().rect_filled(underline, 0.0, ACCENT_TEXT);
    }
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    response.clicked()
}

fn settings_tab(ui: &mut Ui, label: &str, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(168.0, 40.0), Sense::click());
    describe_tab(&response, label, selected);
    if selected || response.hovered() {
        let fill = if selected { RAISED } else { SURFACE };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    if selected {
        let marker = Rect::from_min_size(rect.min + vec2(0.0, 10.0), vec2(3.0, 20.0));
        ui.painter().rect_filled(marker, 2.0, ACCENT_TEXT);
    }
    ui.painter().text(
        rect.left_center() + vec2(16.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(15.0),
        if selected { TEXT } else { MUTED },
    );
    response.clicked()
}

fn describe_tab(response: &egui::Response, label: &str, selected: bool) {
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
}

fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

fn logo(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let id = egui::Id::unique("open-mydesk-brand-texture");
    let cached: Option<egui::TextureHandle> = ui.ctx().data_mut(|data| data.get_temp(id));
    let texture = cached.unwrap_or_else(|| {
        let image = image::load_from_memory(include_bytes!("../assets/open-mydesk-icon.png"))
            .expect("embedded brand image")
            .into_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
        // The picture is far larger than it is shown.
        let options =
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
        let texture = ui.ctx().load_texture("open-mydesk-brand", image, options);
        ui.ctx()
            .data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    });
    ui.painter().image(
        texture.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Thicker letters, which `RichText::strong` does not give.
fn bold(ctx: &egui::Context, size: f32) -> egui::FontId {
    let family = egui::FontFamily::Name(BOLD.into());
    if ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)) {
        egui::FontId::new(size, family)
    } else {
        egui::FontId::proportional(size)
    }
}

/// Two sheets of paper.
fn copy_button(ui: &mut Ui, rect: Rect) -> egui::Response {
    let response = ui
        .interact(rect, ui.scope_id().with("copy-id"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("複製 ID");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "複製 ID"));
    let fill = if response.hovered() || response.has_focus() {
        HOVER
    } else {
        SURFACE
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 6.0, fill);
    let stroke = Stroke::new(1.8, TEXT);
    let sheet = |offset| Rect::from_center_size(rect.center() + offset, vec2(12.0, 14.0));
    for offset in [vec2(2.5, -2.5), vec2(-2.5, 2.5)] {
        painter.rect(sheet(offset), 2.5, fill, stroke, egui::StrokeKind::Middle);
    }
    response
}

fn monitor_icon(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(2.0, color);
    let screen = Rect::from_center_size(center - vec2(0.0, 4.0), vec2(46.0, 30.0));
    let foot = screen.bottom() + 7.0;
    painter.rect_stroke(screen, 3.0, stroke, egui::StrokeKind::Middle);
    painter.vline(center.x, screen.bottom()..=foot, stroke);
    painter.hline(center.x - 10.0..=center.x + 10.0, foot, stroke);
}

fn group_id(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    chars
        .chunks(4)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_time(value: Option<&str>) -> String {
    value
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%Y/%m/%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "未知".into())
}

pub fn clear_color() -> [f32; 4] {
    egui::Rgba::from(BACKGROUND).to_array()
}

pub fn configure_theme(ctx: &egui::Context) {
    let mut style = egui::Style::default();
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = SURFACE;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.extreme_bg_color = BACKGROUND;
    visuals.faint_bg_color = SURFACE;
    visuals.hyperlink_color = ACCENT_TEXT;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    for (widget, fill, border) in [
        (&mut visuals.widgets.noninteractive, SURFACE, BORDER),
        (&mut visuals.widgets.inactive, RAISED, BORDER),
        (&mut visuals.widgets.hovered, HOVER, ACCENT),
        (&mut visuals.widgets.active, ACCENT, ACCENT_TEXT),
        (&mut visuals.widgets.open, HOVER, BORDER),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, border);
        widget.fg_stroke = Stroke::new(1.0, TEXT);
        widget.corner_radius = CornerRadius::same(6);
        // Growing on hover would push buttons out of line with each other.
        widget.expansion = 0.0;
    }
    style.visuals = visuals;
    style.spacing.item_spacing = vec2(12.0, 10.0);
    style.spacing.button_padding = vec2(12.0, 6.0);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.interact_size.y = CONTROL_HEIGHT;
    for (text_style, size) in [
        (egui::TextStyle::Body, 15.0),
        (egui::TextStyle::Button, 15.0),
        (egui::TextStyle::Small, 13.0),
    ] {
        style
            .text_styles
            .insert(text_style, egui::FontId::proportional(size));
    }
    ctx.set_theme(egui::Theme::Light);
    ctx.set_style_of(egui::Theme::Light, style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_short() {
        let text = |seconds| duration(Some(chrono::TimeDelta::seconds(seconds)));
        assert_eq!(text(-3), "0 秒");
        assert_eq!(text(125), "2 分 5 秒");
        assert_eq!(text(7384), "2 小時 3 分");
        assert_eq!(duration(None), "");
    }

    #[test]
    fn device_ids_are_grouped_in_fours() {
        assert_eq!(group_id("ABCD1234EF56"), "ABCD 1234 EF56");
        assert_eq!(group_id(""), "");
    }

    #[test]
    fn chinese_input_is_off_for_ids_and_passwords_only() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut ime = |english: bool| {
            let mut output = None;
            for _ in 0..3 {
                let mut result = ctx.run_ui(Default::default(), |ui| {
                    let field = ui.add(input(&mut text, ""));
                    field.request_focus();
                    if english {
                        english_only(ui, &field);
                    }
                });
                result.textures_delta.clear();
                output = result.platform_output.ime;
            }
            output.is_some()
        };
        assert!(ime(false));
        assert!(!ime(true));
    }
}
