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
    lan,
    peers::{self, Computer},
    protocol::ClientMessage,
    session,
};

use super::{BOLD, Page, RemoteDeskApp, media::lock, video_settings};

const BACKGROUND: Color32 = Color32::from_rgb(255, 255, 255);
const BAR: Color32 = Color32::from_rgb(248, 249, 246);
/// Behind the cards, a little darker than them.
const PAGE: Color32 = Color32::from_rgb(250, 251, 248);
const SHADOW: egui::Shadow = egui::Shadow {
    offset: [0, 3],
    blur: 14,
    spread: 0,
    color: Color32::from_black_alpha(34),
};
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
const SESSION_BAR: Color32 = Color32::from_rgb(30, 31, 34);
const SESSION_TAB: Color32 = Color32::from_rgb(52, 54, 58);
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

        let in_session = self.controller_started_at.is_some();
        // The fullscreen toggle lives in the session bar, so leave fullscreen
        // when the session that showed it is gone.
        if self.fullscreen && !in_session {
            self.set_fullscreen(&ctx, false);
        }
        let show_session = in_session && self.page == Page::Control;
        let dark = if show_session {
            egui::SystemTheme::Dark
        } else {
            egui::SystemTheme::Light
        };
        if self.window_theme != Some(dark) {
            self.window_theme = Some(dark);
            ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(dark));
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
        if self.page == Page::Control {
            self.draw_address_bar(ui);
        }
        let page = egui::CentralPanel::default()
            .frame(Frame::new().fill(PAGE))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(self.page as u8)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Inside of the scroll area, which would cut off shadows.
                        let margin = Frame::new().inner_margin(PAGE_MARGIN as f32);
                        margin.show(ui, |ui| match self.page {
                            Page::Control => self.draw_home(ui),
                            Page::History => self.draw_history(ui),
                            Page::Settings => self.draw_settings(ui),
                        });
                    });
            });
        edge_shadows(ui, page.response.rect);
    }

    fn draw_sidebar(&mut self, ui: &mut Ui) {
        Panel::left("navigation")
            .exact_size(220.0)
            .resizable(false)
            .frame(Frame::new().fill(BAR).inner_margin(16.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    logo(ui, 36.0);
                    wordmark(ui, 138.0);
                });
                ui.add_space(30.0);
                for (page, label) in [(Page::Control, "我的工作區"), (Page::History, "連線紀錄")]
                {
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
            });
    }

    pub(super) fn current_id(&self) -> Option<&str> {
        // It also answers to the other one in the local network.
        let server = !self.config.server_url.is_empty();
        let known = self.config.device_id.as_deref().filter(|_| server);
        known.or(self.config.lan_device_id.as_deref())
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
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .corner_radius(10.0)
                    .stroke(Stroke::new(1.0, BORDER))
                    .shadow(SHADOW),
            )
            .show(ctx, |ui| {
                ui.set_width(460.0);
                Frame::new()
                    .fill(SESSION_BAR)
                    .corner_radius(CornerRadius { nw: 9, ne: 9, sw: 0, se: 0 })
                    .inner_margin(Margin::symmetric(24, 16))
                    .show(ui, |ui| {
                        ui.set_width(412.0);
                        ui.horizontal(|ui| {
                            dot(ui, ONLINE);
                            ui.label(RichText::new("連線請求").size(18.0).strong().color(Color32::WHITE));
                        });
                    });
                Frame::new().inner_margin(Margin::symmetric(24, 22)).show(ui, |ui| {
                    ui.set_width(412.0);
                    ui.horizontal(|ui| {
                        let (icon, _) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::hover());
                        ui.painter().rect_filled(icon, 10.0, RAISED);
                        monitor_icon(ui.painter(), icon.center(), MUTED);
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("遠端裝置").size(13.0).color(MUTED));
                            ui.add(egui::Label::new(
                                RichText::new(&offer.controller_name).size(22.0).strong().color(TEXT)
                            ).truncate());
                            ui.label(RichText::new("想要連線到這台電腦").size(14.0).color(MUTED));
                        });
                    });
                    ui.add_space(20.0);
                    ui.label(RichText::new("接受後，對方可以觀看畫面並操作滑鼠和鍵盤。").color(MUTED));
                    ui.add_space(20.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let width = (ui.available_width() - 10.0) / 2.0;
                        if ui.add_sized([width, 42.0], danger("拒絕", width)).clicked() {
                            action = Some(None);
                        }
                        if ui.add_sized([width, 42.0], primary("接受連線", width)).clicked() {
                            action = Some(Some(true));
                        }
                    });
                });
            });
        match action {
            Some(Some(allow_control)) => self.start_host_auth(offer, allow_control),
            Some(None) => self.reject_offer(&offer.session_id, "被控端拒絕了連線"),
            None => {}
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        self.fullscreen_since = on.then(std::time::Instant::now);
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn draw_status_bar(&mut self, ui: &mut Ui) {
        bar(Panel::bottom("status"), BAR, 0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(32.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                dot(ui, self.host_color());
                ui.label(RichText::new(&self.host_status).small().color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !self.notice.is_empty() {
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
        if self.host_session.is_none() {
            return;
        }
        bar(Panel::top("host-banner"), RAISED, 10).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(CONTROL_HEIGHT);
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
                } else {
                    ui.label(format!("{name} 正在連線"));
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
                    self.add_computer();
                }
            });
            if !self.connecting && self.controller_status != "尚未連線" {
                ui.label(RichText::new(&self.controller_status).color(MUTED));
            }
        });
    }

    /// Shows how the connection proceeds, and takes the password.
    fn draw_connect_dialog(&mut self, ctx: &egui::Context) {
        if !self.connecting {
            return;
        }
        let idle = self.controller_client.is_none();
        // Unknown until the other side answered.
        let (password, confirm) = self.controller_options.unwrap_or((true, true));
        // Once they agreed, or the password is being checked, nothing is left to do.
        let asking = !idle && !self.controller_unattended && self.controller_ready.is_none();
        let password_field = password && (idle || asking);
        let target = &self.controller_target;
        let name = self.computer_name(target).or_else(|| {
            let mut around = self.computers.found.iter();
            let found = around.find(|found| found.id == *target)?;
            Some(found.name.clone()).filter(|name| !name.is_empty())
        });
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
                if idle {
                    ui.label(RichText::new(&self.controller_status).color(DANGER));
                } else if confirm || !asking {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0).color(ACCENT_TEXT));
                        ui.label(if asking && self.controller_options.is_some() {
                            "等待對方在那台電腦上確認…"
                        } else {
                            &self.controller_status
                        });
                    });
                }
                if !password {
                    let text = "對方沒有設定密碼，只能由對方在那台電腦上確認。";
                    ui.label(RichText::new(text).color(DANGER));
                } else if password_field {
                    ui.label(if asking && confirm {
                        "知道密碼的話，直接輸入就能連線："
                    } else {
                        "請輸入對方電腦的密碼："
                    });
                }
                if password_field {
                    let secret = ui.add(
                        input(&mut self.controller_secret, "密碼")
                            .password(true)
                            .desired_width(ui.available_width()),
                    );
                    submit = secret.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if !submit && ui.memory(|m| m.focused().is_none()) {
                        secret.request_focus();
                    }
                    english_only(ui, &secret);
                    ui.checkbox(&mut self.remember_password, "記住密碼，下次直接連線");
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let width = (ui.available_width() - 8.0) / 2.0;
                    if password_field || idle {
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
        let rect = equal_row(ui, 1, 162.0)[0];
        card_at(ui, rect, |ui| {
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new("這台電腦的 ID").color(MUTED));
                let (line, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
                if let Some(id) = self.current_id().map(str::to_owned) {
                    let text = group_id(&id);
                    let font = bold(ui.ctx(), 42.0);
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
        self.draw_tiles(ui);
        self.draw_found(ui);
        if cfg!(windows) && !self.starts_with_windows {
            let text = "開機後自動在背景執行，不用打開程式也能連到這台電腦";
            if offer_row(ui, text, "啟用", true) {
                self.change_start_with_windows(true);
            }
        }
        if self.config.server_url.is_empty() {
            let text = "目前只能連到同一個區域網路的電腦，填入伺服器網址就能跨網路連線";
            if offer_row(ui, text, "填入網址", true) {
                self.page = Page::Settings;
                self.settings_tab = SettingsTab::Connection;
            }
        }
        // Declined before, or not answered yet.
        let known = self.take_over_known.load(Ordering::Relaxed);
        if cfg!(windows) && known && !self.can_take_over.load(Ordering::Relaxed) {
            let waiting = self.changing_take_over.is_some();
            let label = if waiting {
                "請按「是」…"
            } else {
                "授權"
            };
            let text = "這台電腦用過 Windows 遠端桌面後也能連進來，需要授權一次";
            if offer_row(ui, text, label, !waiting) {
                self.change_take_over(true);
            }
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

    /// Keeps the typed ID in the list, and asks for a name.
    pub(super) fn add_computer(&mut self) {
        let Some(store) = &self.computers.store else {
            return;
        };
        let added = peers::normalize_id(&self.controller_target).and_then(|id| {
            let known = store.computers()?.into_iter();
            if let Some(computer) = known.into_iter().find(|c| c.device_id == id) {
                return Ok((id, Some(computer.name)));
            }
            store.save_computer(&id, "")?;
            Ok((id, None))
        });
        match added {
            Ok((_, Some(name))) => {
                self.controller_status = format!("已經在清單中：{name}");
            }
            Ok((id, None)) => {
                self.computers.message.clear();
                self.computers.last_refresh = None;
                self.controller_status = "已加入清單".to_owned();
                self.computers.renaming = Some(super::Renaming {
                    id,
                    name: String::new(),
                    opened: false,
                });
            }
            Err(error) => self.controller_status = format!("{error:#}"),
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
            if let Some(store) = &self.computers.store {
                self.computers.message = match store.save_computer(&renaming.id, &renaming.name) {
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
                    let text = format!("{} 連線時的資料", display_time(Some(at)));
                    ui.label(RichText::new(text).size(13.0).color(MUTED));
                } else {
                    ui.label(
                        "還沒有這台電腦的配備資料。兩台都更新到新版後，連線一次就會自動取得。",
                    );
                }
                ui.add_space(4.0);
                close = ui.add(secondary("關閉", ui.available_width())).clicked();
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
            let text = format!("最近 30 天有 {count} 次密碼輸入錯誤。");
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

    fn draw_tiles(&mut self, ui: &mut Ui) {
        let mut computers = match self.computers.store.as_ref().map(|s| s.computers()) {
            Some(Ok(computers)) => computers,
            Some(Err(error)) => {
                ui.label(format!("無法讀取清單：{error:#}"));
                return;
            }
            None => return,
        };
        let empty = computers.is_empty();
        // Only worth the space in a long list.
        let search = computers.len() > 8;
        section_header(ui, "我的電腦", |ui| {
            if search {
                ui.add(input(&mut self.computers.search, "搜尋名稱或 ID").desired_width(240.0));
            }
        });
        if !self.computers.message.is_empty() {
            ui.label(RichText::new(&self.computers.message).color(MUTED));
        }
        if search {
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
            let rects = equal_row(ui, columns, tile_width * PREVIEW_SHAPE + 98.0);
            for (computer, rect) in row.iter().zip(rects) {
                self.draw_tile(ui, rect, computer);
            }
        }
    }

    /// Whoever runs this app in the same local network.
    fn draw_found(&mut self, ui: &mut Ui) {
        self.search_nearby();
        ui.add_space(12.0);
        section_header(ui, "已發現的電腦", |ui| {
            // It goes on by itself, which need not be seen all the time.
            let searching = self.computers.searching.is_some() && self.computers.found.is_empty();
            let label = if searching { "搜尋中…" } else { "重新搜尋" };
            if ui.add_enabled(!searching, secondary(label, 104.0)).clicked() {
                self.computers.searched = None;
            }
        });
        if self.computers.found.is_empty() {
            let rect = equal_row(ui, 1, 72.0)[0];
            paint_card(ui, rect);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "同一個區域網路中，開著 Open-MyDesk 的電腦會自動出現在這裡。",
                egui::FontId::proportional(15.0),
                MUTED,
            );
            return;
        }
        let gap = GAP;
        let columns = (((ui.available_width() + gap) / (190.0 + gap)) as usize).clamp(1, 6);
        ui.spacing_mut().item_spacing.y = gap;
        for row in self.computers.found.clone().chunks(columns) {
            let rects = equal_row(ui, columns, 132.0);
            for (found, rect) in row.iter().zip(rects) {
                self.draw_found_card(ui, rect, found);
            }
        }
    }

    fn draw_found_card(&mut self, ui: &mut Ui, rect: Rect, found: &lan::Found) {
        let idle = self.controller_client.is_none();
        let card = ui
            .interact(rect, ui.scope_id().with(("found", &found.id)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("按一下就連線");
        // The same computer always has the same color.
        let shades = [
            [(66, 62, 158), (38, 36, 92)],
            [(52, 92, 160), (30, 52, 98)],
            [(52, 112, 92), (30, 66, 56)],
            [(122, 106, 52), (72, 62, 32)],
            [(122, 58, 104), (72, 34, 62)],
            [(44, 104, 122), (26, 60, 72)],
        ];
        let mix = |sum: usize, byte: u8| sum * 31 % 1009 + usize::from(byte);
        let [light, dark] = shades[found.id.bytes().fold(7, mix) % shades.len()];
        let color = |(red, green, blue): (u8, u8, u8)| Color32::from_rgb(red, green, blue);
        let middle = color(light).lerp_to_gamma(color(dark), 0.5);
        let painter = ui.painter();
        painter.add(SHADOW.as_shape(rect, CornerRadius::ZERO));
        painter.add(gradient(rect, [color(light), middle, middle, color(dark)]));
        if card.hovered() {
            let edge = Stroke::new(2.0, ACCENT);
            painter.rect_stroke(rect, 0.0, edge, egui::StrokeKind::Inside);
        }
        let status = if found.busy { BUSY } else { ONLINE };
        painter.circle_filled(rect.min + vec2(18.0, 23.0), 5.5, status);
        let white = Color32::WHITE;
        let name = if found.name.is_empty() { "未命名" } else { &found.name };
        let line = |text: &str, font: egui::FontId, width: f32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, white);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            painter.layout_job(job)
        };
        let title = line(name, bold(ui.ctx(), 17.0), rect.width() - 62.0);
        painter.galley(rect.min + vec2(34.0, 12.0), title, white);
        let state = if found.busy { "使用中" } else { "可連線" };
        let small = egui::FontId::proportional(13.0);
        let pale = Color32::from_white_alpha(200);
        let at = rect.min + vec2(34.0, 36.0);
        painter.text(at, egui::Align2::LEFT_TOP, state, small, pale);
        let foot = rect.left_bottom();
        let windows = found.system == "Windows";
        if windows {
            for (x, y) in [(0.0, 0.0), (8.0, 0.0), (0.0, 8.0), (8.0, 8.0)] {
                let pane = foot + vec2(13.0 + x, -33.0 + y);
                painter.rect_filled(Rect::from_min_size(pane, vec2(7.0, 7.0)), 0.0, white);
            }
        }
        let left = if windows { 38.0 } else { 14.0 };
        let font = egui::FontId::proportional(14.0);
        let at = foot + vec2(left, -32.0);
        painter.text(at, egui::Align2::LEFT_BOTTOM, &found.system, font, white);
        let at = foot + vec2(left, -10.0);
        let id = group_id(&found.id);
        painter.text(at, egui::Align2::LEFT_BOTTOM, id, bold(ui.ctx(), 16.0), white);

        let more = Rect::from_center_size(rect.right_top() + vec2(-19.0, 23.0), vec2(28.0, 30.0));
        for y in [-5.5, 0.0, 5.5] {
            painter.circle_filled(more.center() + vec2(0.0, y), 1.8, white);
        }
        let mut corner = ui.new_child(UiBuilder::new().id_salt(&found.id).max_rect(more));
        let button = Button::new("")
            .frame(false)
            .min_size(more.size());
        let (_, menu) = egui::containers::menu::MenuButton::from_button(button).ui(&mut corner, |ui| {
            ui.set_min_width(120.0);
            let connect = ui.add_enabled(idle, Button::new("連線")).clicked();
            if ui.button("加入清單").clicked() {
                self.controller_target = found.id.clone();
                self.add_computer();
                // It said its name, which is a good one to start from.
                if let Some(renaming) = &mut self.computers.renaming {
                    renaming.name.clone_from(&found.name);
                }
            }
            if ui.button("複製 ID").clicked() {
                ui.ctx().copy_text(found.id.clone());
            }
            connect
        });
        let chosen = menu.is_some_and(|menu| menu.inner);
        if idle && (card.clicked() || chosen) {
            self.controller_target = found.id.clone();
            self.page = Page::Control;
            self.connect();
        }
    }

    fn draw_tile(&mut self, ui: &mut Ui, rect: Rect, computer: &Computer) {
        let (status, color) = match self
            .computers
            .states
            .get(&computer.device_id)
            .filter(|s| s.checked.elapsed() < Duration::from_secs(25))
        {
            Some(s) if s.online && s.busy => ("使用中", BUSY),
            Some(s) if s.online => ("在線", ONLINE),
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
        let key = computer.device_id.clone();
        let texture = self.computers.thumbnails.entry(key).or_insert_with(|| {
            let bytes = self
                .computers
                .store
                .as_ref()?
                .thumbnail(&computer.device_id)
                .ok()??;
            let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            Some(ui.ctx().load_texture(
                format!("computer-thumbnail-{}", computer.device_id),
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
            monitor_icon(ui.painter(), preview.center() - vec2(0.0, 8.0), color);
        }
        // Dark towards the bottom, for the ID to be readable on any picture.
        let shade = Rect::from_min_max(
            pos2(preview.left(), preview.bottom() - preview.height() * 0.55),
            preview.max,
        );
        let (clear, dark) = (Color32::TRANSPARENT, Color32::from_black_alpha(190));
        ui.painter()
            .add(gradient(shade, [clear, clear, dark, dark]));
        ui.painter().text(
            preview.left_bottom() + vec2(12.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            group_id(&computer.device_id),
            bold(ui.ctx(), 18.0),
            Color32::WHITE,
        );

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

        let badge = Rect::from_min_size(
            pos2(rect.right() - 38.0, rect.top() + 6.0),
            vec2(32.0, 32.0),
        );
        ui.painter()
            .circle_filled(badge.center(), 15.0, Color32::from_white_alpha(235));
        if status == "離線" {
            let stroke = Stroke::new(2.0, DANGER);
            ui.painter().circle_stroke(badge.center(), 8.0, stroke);
            ui.painter().line_segment([
                badge.center() + vec2(-5.5, 5.5),
                badge.center() + vec2(5.5, -5.5),
            ], stroke);
        } else if status == "狀態未知" {
            ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, "?", egui::FontId::proportional(18.0), MUTED);
        } else {
            ui.painter().circle_filled(badge.center(), 8.0, color);
        }
        ui.interact(badge, ui.scope_id().with("status"), Sense::hover())
            .on_hover_text(format!("{}（上線狀態，實際連線仍受網路影響）", status));

        ui.horizontal(|ui| {
            ui.set_height(28.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(status).size(14.0).color(color))
                    .on_hover_text(format!(
                        "最後在線：{}",
                        display_time(computer.last_seen.as_deref())
                    ));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    // Without a name of its own it shows its ID.
                    let named = computer.name != computer.device_id;
                    let name = if named { &computer.name } else { "未命名" };
                    let name = RichText::new(name).font(bold(ui.ctx(), 19.0)).color(TEXT);
                    ui.add(egui::Label::new(name).truncate());
                });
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
                            && let Err(error) = store.set_password(&computer.device_id, None)
                        {
                            self.computers.message = format!("{error:#}");
                        }
                    }
                    if ui.button("移出清單").clicked() {
                        if let Some(store) = &self.computers.store {
                            if let Err(error) = store.forget(&computer.device_id) {
                                self.computers.message = format!("{error:#}");
                            }
                        }
                        self.computers.states.remove(&computer.device_id);
                        self.computers.thumbnails.remove(&computer.device_id);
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
        row(ui, "裝置 ID", |ui| {
            match self.current_id().map(group_id) {
                Some(id) => {
                    let font = bold(ui.ctx(), 17.0);
                    ui.label(RichText::new(&id).font(font).color(DEVICE_ID));
                    let (icon, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    if copy_button(ui, icon).clicked() {
                        ui.ctx().copy_text(id.replace(' ', ""));
                        self.notice = "已複製裝置 ID".to_owned();
                    }
                }
                None => {
                    ui.label("尚未取得");
                }
            }
        });
        row(ui, "本機名稱", |ui| {
            ui.add(input(&mut self.config.display_name, "").desired_width(280.0));
            if ui.add(primary("儲存", 88.0)).clicked() {
                self.save_config();
            }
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
    }

    fn settings_connection(&mut self, ui: &mut Ui) {
        settings_title(ui, "連線");
        let idle = !self.in_session() && self.checking_server.is_none();
        row(ui, "伺服器網址", |ui| {
            let width = (ui.available_width() - 120.0 - 12.0).clamp(160.0, 420.0);
            let field = ui.add_enabled(
                idle,
                input(&mut self.server_input, "貼上 wss:// 開頭的網址")
                    .id(egui::Id::unique("settings-server"))
                    .desired_width(width),
            );
            english_only(ui, &field);
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let label = if self.checking_server.is_some() {
                "測試中…"
            } else {
                "連線並儲存"
            };
            let clicked = ui.add_enabled(idle, primary(label, 120.0)).clicked();
            if clicked || (entered && idle) {
                self.check_server();
            }
        });
        match &self.server_result {
            Some(Ok(text)) => {
                ui.label(RichText::new(text).color(CONNECTED));
            }
            Some(Err(text)) => {
                ui.label(RichText::new(format!("沒有儲存：{text}")).color(DANGER));
            }
            None => {}
        }
        bullets(
            ui,
            &[
                "連線時會先找同一個區域網路，找不到再自動透過伺服器跨網路連線。",
                "只在同一個區域網路使用時，不需要填伺服器網址。",
                "跨網路時，兩台電腦要填相同的網址；清空後儲存就會停用。",
                "伺服器只幫兩台電腦找到彼此，畫面與操作資料走加密直連。",
                "網址裡有金鑰，請只交給信任的人。",
            ],
        );
        if self.in_session() {
            note(ui, "連線使用中，中斷後才能變更。");
        }
    }

    fn settings_security(&mut self, ui: &mut Ui) {
        settings_title(ui, "安全性");
        let configured = self.config.protected_password.is_some();
        row(ui, "區域網路", |ui| {
            let text = "讓同一個網路的電腦看到這台的名稱和 ID";
            if ui.checkbox(&mut self.config.discoverable, text).changed() {
                self.update_card();
                self.save_config();
            }
        });
        row(ui, "永久密碼", |ui| {
            dot(ui, if configured { ONLINE } else { DANGER });
            ui.label(if configured {
                RichText::new("已設定，一直有效")
            } else {
                RichText::new("尚未設定").color(DANGER)
            });
            if configured && ui.add(secondary("移除密碼", 104.0)).clicked() {
                match self.config.set_password(None) {
                    Ok(()) => self.notice = "已移除密碼".to_owned(),
                    Err(error) => self.notice = format!("移除密碼失敗：{error:#}"),
                }
            }
        });
        row(
            ui,
            if configured {
                "更改密碼"
            } else {
                "設定密碼"
            },
            |ui| {
                let field = ui.add(
                    input(&mut self.new_password, "至少 8 個字元")
                        .id(egui::Id::unique("settings-new-password"))
                        .password(!self.show_password)
                        .desired_width(280.0),
                );
                english_only(ui, &field);
                ui.checkbox(&mut self.show_password, "顯示密碼");
            },
        );
        row(ui, "再次確認", |ui| {
            let field = ui.add(
                input(&mut self.confirm_password, "再次輸入新密碼")
                    .id(egui::Id::unique("settings-confirm-password"))
                    .password(!self.show_password)
                    .desired_width(280.0),
            );
            english_only(ui, &field);
            if ui.add(primary("儲存密碼", 104.0)).clicked() {
                self.store_password();
            }
        });
        bullets(
            ui,
            &[
                "對方輸入這台電腦的 ID 後，在這裡按「接受連線」就會直接連上。",
                "設定密碼後，知道密碼的人也可以直接輸入密碼連線，兩種方式都能用。",
                "密碼設定一次就永久有效，直到更改或移除；可用英文、數字和符號，會區分大小寫。",
            ],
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
        bullets(
            ui,
            &[
                "套用於別人連到這台電腦時。",
                "網路跟不上會自動降低流量。",
                "每秒張數超過螢幕更新率時沒有作用。",
            ],
        );
    }

    pub(super) fn draw_session(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        self.session_bar = None;
        if !self.fullscreen {
            Panel::top("session-bar")
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::new().fill(SESSION_BAR))
                .show(ui, |ui| self.draw_session_bar(ui, ctx));
        }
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
            .frame(Frame::new().fill(Color32::BLACK))
            .show(ui, |ui| {
                let area = ui.max_rect();
                self.draw_remote_screen(ui, ctx);
                self.draw_traffic(ui, area);
            });
        if self.fullscreen {
            self.draw_floating_bar(ctx);
        }
        self.forward_controller_input(ctx);
    }

    /// One slim line above the picture: which computer it is, and its controls.
    fn draw_session_bar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let height = 44.0;
        ui.horizontal(|ui| {
            ui.set_height(height);
            ui.spacing_mut().item_spacing.x = 0.0;
            // Which computer it is, with the way out beside it.
            let name = self.computer_name(&self.controller_target);
            let name = name.unwrap_or_else(|| "遠端電腦".to_owned());
            let white = Color32::from_gray(245);
            let mut job =
                egui::text::LayoutJob::simple_singleline(name, bold(ui.ctx(), 17.0), white);
            job.wrap = egui::text::TextWrapping::truncate_at_width(220.0);
            let galley = ui.painter().layout_job(job);
            let size = vec2(galley.size().x + 82.0, height);
            let (tab, _) = ui.allocate_exact_size(size, Sense::hover());
            let pill = tab.shrink2(vec2(4.0, 4.0));
            ui.painter().rect_filled(pill, 8.0, SESSION_TAB);
            ui.painter()
                .circle_filled(tab.left_center() + vec2(20.0, 0.0), 5.0, ONLINE);
            let start = tab.left_center() + vec2(34.0, -galley.size().y / 2.0);
            ui.painter().galley(start, galley, white);
            let close =
                Rect::from_center_size(tab.right_center() - vec2(22.0, 0.0), vec2(26.0, 26.0));
            if bar_button(ui, close, Icon::Close, false, "中斷連線").clicked() {
                self.stop_controller();
            }

            // Its ID, like the address of a page.
            ui.add_space(8.0);
            let (field, _) = ui.allocate_exact_size(vec2(206.0, height), Sense::hover());
            let field = field.shrink2(vec2(0.0, 7.0));
            let edge = Stroke::new(1.0, Color32::from_gray(88));
            let fill = Color32::from_rgb(18, 19, 21);
            ui.painter()
                .rect(field, 6.0, fill, edge, egui::StrokeKind::Inside);
            ui.painter().text(
                field.left_center() + vec2(12.0, 0.0),
                egui::Align2::LEFT_CENTER,
                group_id(&self.controller_target),
                egui::FontId::proportional(15.0),
                white,
            );
            let copy =
                Rect::from_center_size(field.right_center() - vec2(17.0, 0.0), vec2(26.0, 24.0));
            if bar_button(ui, copy, Icon::Copy, false, "複製 ID").clicked() {
                ui.ctx().copy_text(self.controller_target.clone());
            }

            // For how long.
            if let Some(start) = self.controller_started_at {
                ui.add_space(16.0);
                let (clock, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                let stroke = Stroke::new(1.5, Color32::from_gray(190));
                let center = clock.center();
                ui.painter().circle_stroke(center, 7.0, stroke);
                for hand in [vec2(0.0, -4.5), vec2(3.5, 0.0)] {
                    ui.painter().line_segment([center, center + hand], stroke);
                }
                ui.add_space(7.0);
                let text = format!("已連線 {}", clock_time(start.elapsed().as_secs()));
                ui.label(RichText::new(text).size(14.0).color(Color32::from_gray(215)));
                ui.ctx().request_repaint_after(Duration::from_secs(1));
            }
            if !self.controller_allow_control {
                ui.add_space(12.0);
                ui.label(RichText::new("僅觀看").color(Color32::from_gray(180)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                let on = self.fullscreen;
                let hint = if on { "離開全螢幕" } else { "全螢幕" };
                if bar_icon(ui, Icon::Fullscreen, on, hint).clicked() {
                    self.set_fullscreen(ctx, !on);
                }
                let on = self.actual_size;
                let hint = if on {
                    "符合視窗大小"
                } else {
                    "實際尺寸"
                };
                if bar_icon(ui, Icon::ActualSize, on, hint).clicked() {
                    self.actual_size = !on;
                }
                let on = self.show_traffic;
                let hint = if on {
                    "隱藏傳輸數據"
                } else {
                    "顯示傳輸數據"
                };
                if bar_icon(ui, Icon::Traffic, on, hint).clicked() {
                    self.show_traffic = !on;
                }
                if bar_icon(ui, Icon::Computer, false, "電腦配備").clicked() {
                    self.show_specs(&self.controller_target.clone());
                }
                let bare = self.bare_keys;
                let hint = if bare {
                    "鍵盤直接傳到對方，用對方的輸入法\n按一下改用這台電腦的輸入法"
                } else {
                    "使用這台電腦的輸入法\n按一下改成鍵盤直接傳到對方"
                };
                if self.controller_allow_control
                    && bar_icon(ui, Icon::Keyboard, bare, hint).clicked()
                {
                    self.use_bare_keys(!bare);
                }
            });
        });
    }

    /// What is being composed, as the other computer gets it only when it is
    /// finished.
    fn draw_composing(&self, ui: &Ui, spot: Pos2) {
        if self.composing.is_empty() {
            return;
        }
        let white = Color32::WHITE;
        let font = egui::FontId::proportional(20.0);
        let galley = ui
            .painter()
            .layout_no_wrap(self.composing.clone(), font, white);
        let size = galley.size() + vec2(20.0, 12.0);
        let rect = Rect::from_min_size(spot - vec2(0.0, size.y + 4.0), size);
        ui.painter()
            .rect_filled(rect, 6.0, Color32::from_black_alpha(215));
        ui.painter().galley(rect.min + vec2(10.0, 6.0), galley, white);
    }

    /// In fullscreen the picture has all of the space. The bar comes when the
    /// pointer touches the upper edge, and at first to show that it is there.
    fn draw_floating_bar(&mut self, ctx: &egui::Context) {
        let screen = ctx.content_rect();
        let width = 820.0f32.min(screen.width());
        let place = Rect::from_min_size(
            pos2(screen.center().x - width / 2.0, screen.top()),
            vec2(width, 44.0),
        );
        let new = self
            .fullscreen_since
            .is_some_and(|since| since.elapsed() < Duration::from_secs(3));
        let pointer = ctx.input(|input| input.pointer.hover_pos());
        let near = pointer.is_some_and(|pointer| {
            let height = if self.bar_shown { 52.0 } else { 3.0 };
            place.x_range().contains(pointer.x) && pointer.y < screen.top() + height
        });
        self.bar_shown = new || near;
        if !self.bar_shown {
            return;
        }
        self.session_bar = Some(place);
        ctx.request_repaint_after(Duration::from_millis(500));
        egui::Area::new(egui::Id::unique("session-floating-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(place.min)
            .show(ctx, |ui| {
                ui.set_width(width);
                Frame::new()
                    .fill(SESSION_BAR)
                    .corner_radius(CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: 8,
                        se: 8,
                    })
                    .show(ui, |ui| self.draw_session_bar(ui, ctx));
            });
    }

    /// How fast the session is. In the black beside or below the picture if it
    /// fits there, or else in the lower right corner above the taskbar of the
    /// other computer. Only drawn, so clicks go through.
    fn draw_traffic(&mut self, ui: &Ui, area: Rect) {
        let received = self.viewer.received.load(Ordering::Relaxed);
        self.traffic
            .update(received, super::media::SENT.load(Ordering::Relaxed));
        let (size, fps, video) = {
            let mut screen = lock(&self.viewer.screen);
            (screen.size, screen.frames_per_second(), screen.video)
        };
        if !self.show_traffic || size.1 == 0 {
            return;
        }
        let (down, up) = self.traffic.rates;
        let mut lines = vec![
            format!("Download  {}", bit_rate(down)),
            format!("Upload     {}", bit_rate(up)),
            format!("{}p  |  {fps} FPS", size.1),
        ];
        let way = match self.controller_lan {
            Some(true) => "LAN",
            _ => "P2P",
        };
        lines.push(match self.relay_rtt_ms {
            Some(delay) => format!("{way}  |  Latency {delay} ms"),
            None => way.to_owned(),
        });
        if !video {
            lines.push("Compatibility mode".to_owned());
        }
        let font = egui::FontId::proportional(13.0);
        let galley =
            ui.painter()
                .layout_no_wrap(lines.join("\n"), font, Color32::from_white_alpha(235));
        let size = galley.size() + vec2(20.0, 14.0);
        let picture = self.remote_rect.unwrap_or(area);
        let gap = 12.0;
        let beside = area.right() - picture.right() >= size.x + gap;
        let below = area.bottom() - picture.bottom() >= size.y + gap;
        let taskbar = if beside || below {
            0.0
        } else {
            (area.bottom() - picture.bottom()).max(0.0) + picture.height() * 0.05
        };
        let right = if beside || below {
            area.right()
        } else {
            picture.right().min(area.right())
        };
        let corner = pos2(right - gap, area.bottom() - gap - taskbar);
        let rect = Rect::from_min_size(corner - size, size);
        ui.painter()
            .rect_filled(rect, 6.0, Color32::from_black_alpha(130));
        ui.painter()
            .galley(rect.min + vec2(10.0, 7.0), galley, Color32::WHITE);
        ui.ctx().request_repaint_after(Duration::from_secs(1));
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
            let note = lock(&self.viewer.screen).note.clone();
            let text = match (slow, note.is_empty()) {
                (false, _) => "等待安全畫面串流…".to_owned(),
                (true, true) => "還沒收到對方的畫面，請確認對方電腦沒有鎖定。".to_owned(),
                (true, false) => format!("還沒收到對方的畫面。對方回報：{note}"),
            };
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(text).color(Color32::from_gray(200)));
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
        // Neither the picture nor a sharp edge of it may fade.
        ui.spacing_mut().scroll.fade.strength = 0.0;
        egui::ScrollArea::new([self.actual_size; 2])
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
                // The choices of the input method appear below it, so near where
                // the text most likely goes.
                let visible = rect.intersect(ui.clip_rect()).shrink(60.0);
                let spot = self.typing_spot.unwrap_or(visible.center_bottom());
                let spot = spot.clamp(visible.min, visible.max.max(visible.min));
                let ime_rect = Rect::from_min_size(spot, vec2(1.0, 20.0));
                self.draw_composing(ui, spot);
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
                if self.bare_keys {
                    // Nothing is composed here.
                    ui.output_mut(|output| output.ime = None);
                }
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
        .shadow(SHADOW)
        .inner_margin(20.0)
}

/// The bars beside and above a page lie over it.
fn edge_shadows(ui: &Ui, page: Rect) {
    let (dark, clear) = (Color32::from_black_alpha(20), Color32::TRANSPARENT);
    let depth = 10.0;
    let beside = Rect::from_min_size(page.min, vec2(depth, page.height()));
    let above = Rect::from_min_size(page.min, vec2(page.width(), depth));
    for (rect, colors) in [
        (beside, [dark, clear, dark, clear]),
        (above, [dark, dark, clear, clear]),
    ] {
        ui.painter().add(gradient(rect, colors));
    }
}

/// The colors are those of the corners: top left, top right, and the bottom.
fn gradient(rect: Rect, colors: [Color32; 4]) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    ];
    for (corner, color) in corners.into_iter().zip(colors) {
        mesh.colored_vertex(corner, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    mesh
}

fn paint_card(ui: &Ui, rect: Rect) {
    ui.painter()
        .add(SHADOW.as_shape(rect, CornerRadius::same(8)));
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
        Outcome::Wrong => ("密碼錯誤".to_owned(), DANGER),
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

/// Something that is still to be switched on. Returns whether it was clicked.
fn offer_row(ui: &mut Ui, text: &str, button: &str, enabled: bool) -> bool {
    ui.add_space(12.0);
    let rect = equal_row(ui, 1, 64.0)[0];
    paint_card(ui, rect);
    let mut line = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(20.0, 12.0)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    let clicked = line
        .add_enabled(enabled, secondary(button, 136.0))
        .clicked();
    line.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.add(egui::Label::new(text).truncate());
    });
    clicked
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

/// Explanations below the settings, one under the other.
fn bullets(ui: &mut Ui, items: &[&str]) {
    ui.add_space(6.0);
    for item in items {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            // Further lines of an item stay beside its dot.
            let (mark, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            ui.painter().circle_filled(
                pos2(mark.left() + 5.0, mark.center().y),
                2.5,
                Color32::from_rgb(120, 160, 20),
            );
            ui.add(egui::Label::new(RichText::new(*item).size(14.0).color(MUTED)).wrap());
        });
    }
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

#[derive(Clone, Copy)]
enum Icon {
    Close,
    Copy,
    Fullscreen,
    ActualSize,
    Traffic,
    Computer,
    Keyboard,
}

/// A button of the session bar, in the next place.
fn bar_icon(ui: &mut Ui, icon: Icon, on: bool, hint: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(38.0, 30.0), Sense::hover());
    bar_button(ui, rect, icon, on, hint)
}

fn bar_button(ui: &mut Ui, rect: Rect, icon: Icon, on: bool, hint: &str) -> egui::Response {
    let id = ui.scope_id().with(("bar-button", icon as u8));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        let fill = match icon {
            Icon::Close => Color32::from_rgb(200, 50, 60),
            _ => Color32::from_gray(75),
        };
        painter.rect_filled(rect, 4.0, fill);
    }
    let color = if on { ACCENT } else { Color32::from_gray(225) };
    let stroke = Stroke::new(1.6, color);
    let center = rect.center();
    match icon {
        Icon::Close => {
            for (from, to) in [((-5.0, -5.0), (5.0, 5.0)), ((-5.0, 5.0), (5.0, -5.0))] {
                let points = [center + from.into(), center + to.into()];
                painter.line_segment(points, stroke);
            }
        }
        Icon::Copy => {
            let back = if response.hovered() {
                Color32::from_gray(75)
            } else {
                Color32::from_rgb(18, 19, 21)
            };
            for offset in [vec2(2.0, -2.0), vec2(-2.0, 2.0)] {
                let sheet = Rect::from_center_size(center + offset, vec2(9.0, 11.0));
                painter.rect(sheet, 2.0, back, stroke, egui::StrokeKind::Middle);
            }
        }
        Icon::Fullscreen => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = center + vec2(8.0 * x, 6.0 * y);
                painter.line_segment([corner, corner - vec2(5.0 * x, 0.0)], stroke);
                painter.line_segment([corner, corner - vec2(0.0, 4.0 * y)], stroke);
            }
        }
        Icon::ActualSize => {
            let font = bold(ui.ctx(), 13.0);
            painter.text(center, egui::Align2::CENTER_CENTER, "1:1", font, color);
        }
        Icon::Traffic => {
            for (x, height) in [(-6.0, 5.0), (0.0, 9.0), (6.0, 13.0)] {
                let foot = center + vec2(x, 6.5);
                let stroke = Stroke::new(3.0, color);
                painter.line_segment([foot, foot - vec2(0.0, height)], stroke);
            }
        }
        Icon::Keyboard => {
            let board = Rect::from_center_size(center, vec2(20.0, 13.0));
            painter.rect_stroke(board, 2.0, stroke, egui::StrokeKind::Middle);
            for (x, y) in [(-6.0, -2.5), (-2.0, -2.5), (2.0, -2.5), (6.0, -2.5)] {
                painter.circle_filled(center + vec2(x, y), 1.1, color);
            }
            painter.hline(center.x - 5.0..=center.x + 5.0, center.y + 2.5, stroke);
        }
        Icon::Computer => {
            let screen = Rect::from_center_size(center - vec2(0.0, 2.0), vec2(17.0, 11.0));
            painter.rect_stroke(screen, 1.5, stroke, egui::StrokeKind::Middle);
            let foot = center.y + 7.0;
            painter.hline(center.x - 5.0..=center.x + 5.0, foot, stroke);
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hint)
}

/// Like a stopwatch.
fn clock_time(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn bit_rate(bits: f64) -> String {
    if bits >= 1e6 {
        format!("{:.1} Mbps", bits / 1e6)
    } else {
        format!("{:.0} Kbps", bits / 1e3)
    }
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
    let picture = include_bytes!("../assets/open-mydesk-icon.png");
    let texture = embedded(ui, "open-mydesk-brand", picture);
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    show_embedded(ui, &texture, rect);
}

/// The name in its own letters.
fn wordmark(ui: &mut Ui, width: f32) {
    let picture = include_bytes!("../assets/open-mydesk-wordmark.png");
    let texture = embedded(ui, "open-mydesk-wordmark", picture);
    let shape = texture.size_vec2();
    let size = vec2(width, width * shape.y / shape.x);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Open-MyDesk"));
    show_embedded(ui, &texture, rect);
}

fn embedded(ui: &Ui, name: &'static str, picture: &[u8]) -> egui::TextureHandle {
    let id = egui::Id::unique(name);
    let cached: Option<egui::TextureHandle> = ui.ctx().data_mut(|data| data.get_temp(id));
    cached.unwrap_or_else(|| {
        let image = image::load_from_memory(picture)
            .expect("embedded brand image")
            .into_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
        // The picture is far larger than it is shown.
        let options =
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
        let texture = ui.ctx().load_texture(name, image, options);
        ui.ctx()
            .data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    })
}

fn show_embedded(ui: &Ui, texture: &egui::TextureHandle, rect: Rect) {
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
        assert_eq!(clock_time(65), "01:05");
        assert_eq!(clock_time(3725), "1:02:05");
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
