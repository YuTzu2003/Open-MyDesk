//! Desktop interface: light neutral surfaces with dark blue accents,
//! and an evenly divided grid of saved computers.
mod dialogs;
mod history;
mod home;
mod remote;
mod settings;
mod transfer;
#[cfg(test)]
mod tests;
mod widgets;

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

use widgets::*;

use super::{BOLD, Page, OpenMyDeskApp, media::lock, video_settings};

pub(crate) fn tr(english: bool, zh: &'static str, en: &'static str) -> &'static str {
    remotedesk::i18n::tr_bool(english, zh, en)
}

impl OpenMyDeskApp {
    pub(crate) fn en(&self) -> bool {
        self.config.language == "en"
    }

    pub(crate) fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        tr(self.en(), zh, en)
    }
}

const BACKGROUND: Color32 = Color32::from_rgb(255, 255, 255);
const BAR: Color32 = Color32::from_rgb(248, 249, 251);
/// Behind the cards, a little darker than them.
const PAGE: Color32 = Color32::from_rgb(250, 251, 253);
const SHADOW: egui::Shadow = egui::Shadow {
    offset: [0, 3],
    blur: 14,
    spread: 0,
    color: Color32::from_black_alpha(34),
};
const SURFACE: Color32 = Color32::from_rgb(255, 255, 255);
const RAISED: Color32 = Color32::from_rgb(246, 247, 249);
const HOVER: Color32 = Color32::from_black_alpha(16);
const BORDER: Color32 = Color32::from_rgb(205, 211, 220);
const ACCENT: Color32 = Color32::from_rgb(25, 42, 67);
const ACCENT_TEXT: Color32 = Color32::from_rgb(25, 42, 67);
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
const LABEL_WIDTH: f32 = 140.0;
/// Height of a saved computer's picture compared to its width.
const PREVIEW_SHAPE: f32 = 9.0 / 16.0;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Connection,
    Security,
    Display,
}

impl OpenMyDeskApp {
    pub fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.draw_incoming_offer(&ctx);
        self.draw_host_verification_code(&ctx);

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
        self.draw_receive_dialog(&ctx);
        self.draw_sidebar(ui);
        self.draw_status_bar(ui);
        if self.page == Page::Control {
            self.draw_address_bar(ui);
        }
        let page = egui::CentralPanel::default()
            .frame(Frame::new().fill(PAGE))
            .show(ui, |ui| {
                egui::ScrollArea::both()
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
        let width = if ui.available_width() < 700.0 { 150.0 } else { 220.0 };
        Panel::left("navigation")
            .exact_size(width)
            .resizable(false)
            .frame(Frame::new().fill(BAR).inner_margin(16.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    logo(ui, 36.0);
                    if width > 180.0 { wordmark(ui, 138.0); }
                });
                ui.add_space(30.0);
                let en = self.config.language == "en";
                for (page, label) in [(Page::Control, if en { "Workspace" } else { "我的工作區" }), (Page::History, if en { "History" } else { "連線紀錄" })]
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
                if ui
                    .add_sized([ui.available_width(), 40.0], egui::Button::selectable(self.receiving, if en { "Transfer files" } else { "傳輸檔案" }))
                    .on_hover_text(if en { "Scan the QR code to send files to this computer" } else { "用手機掃 QR Code，把檔案傳到這台電腦" })
                    .clicked()
                {
                    self.receiving = true;
                }
                ui.add_space(22.0);
                if ui
                    .add_sized(
                        [ui.available_width(), 40.0],
                        egui::Button::selectable(self.page == Page::Settings, if en { "Settings" } else { "設定" }),
                    )
                    .clicked()
                {
                    self.page = Page::Settings;
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add(egui::Hyperlink::from_label_and_url(
                        RichText::new("github.com/YuTzu2003/Open-MyDesk").size(11.0).color(MUTED),
                        "https://github.com/YuTzu2003/Open-MyDesk",
                    ));
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        let p = ui.painter();
                        let c = rect.center();
                        p.circle_filled(c, 7.0, ACCENT);
                        p.add(egui::Shape::convex_polygon(
                            vec![c + vec2(-6.0, -3.0), c + vec2(-6.0, -8.0), c + vec2(-1.0, -5.0), c + vec2(4.0, -8.0), c + vec2(6.0, -3.0)],
                            ACCENT,
                            Stroke::NONE,
                        ));
                        ui.label(RichText::new("GitHub · YuTzu2003").size(12.0).strong().color(ACCENT_TEXT));
                    });
                });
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
        } else if [
            "失敗",
            "錯誤",
            "中…",
            "重試",
            "中斷",
            "不相容",
            "Failed",
            "Error",
            "...",
            "…",
            "Retry",
            "Disconnected",
            "Incompatible",
        ]
        .iter()
        .any(|word| self.host_status.contains(word))
        {
            BUSY
        } else {
            ONLINE
        }
    }

    fn draw_status_bar(&mut self, ui: &mut Ui) {
        bar(Panel::bottom("status"), BAR, 0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(32.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                dot(ui, self.host_color());
                if self.host_status != "在線（僅限區域網路）" {
                    ui.label(RichText::new(&self.host_status).small().color(MUTED));
                }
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
                let en = self.en();
                if started {
                    dot(ui, ONLINE);
                    let text = if en {
                        if control {
                            format!("{name} is controlling this computer")
                        } else {
                            format!("{name} is viewing this computer")
                        }
                    } else {
                        format!(
                            "{name} 正在{}這台電腦",
                            if control { "操控" } else { "觀看" }
                        )
                    };
                    ui.label(text);
                } else {
                    let text = if en {
                        format!("{name} is connecting")
                    } else {
                        format!("{name} 正在連線")
                    };
                    ui.label(text);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (label, reason) = if started {
                        (tr(en, "中斷連線", "Disconnect"), tr(en, "被控端中斷", "Disconnected by host"))
                    } else {
                        (tr(en, "取消驗證", "Cancel"), tr(en, "被控端取消驗證", "Cancelled by host"))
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
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    for (widget, fill, border) in [
        (&mut visuals.widgets.noninteractive, SURFACE, BORDER),
        (&mut visuals.widgets.inactive, RAISED, BORDER),
        (&mut visuals.widgets.hovered, HOVER, ACCENT),
        (&mut visuals.widgets.active, RAISED, ACCENT_TEXT),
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
