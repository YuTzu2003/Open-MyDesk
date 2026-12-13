//! The settings.
use super::*;

impl OpenMyDeskApp {
    pub(crate) fn draw_settings(&mut self, ui: &mut Ui) {
        ui.vertical(|ui| {
            ui.label(RichText::new("設定").size(26.0).strong().color(TEXT));
            ui.add_space(16.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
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
            ui.add_space(12.0);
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

    pub(crate) fn settings_general(&mut self, ui: &mut Ui) {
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
        if !AppConfig::is_portable() {
            row(ui, "開機自動執行", |ui| {
                let mut enabled = self.starts_at_login;
                if ui
                    .checkbox(
                        &mut enabled,
                        if cfg!(windows) {
                            "登入 Windows 後在背景待命"
                        } else {
                            "登入後自動開啟，縮到最小待命"
                        },
                    )
                    .changed()
                {
                    self.change_start_at_login(enabled);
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
        }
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

    pub(crate) fn settings_connection(&mut self, ui: &mut Ui) {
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

    pub(crate) fn settings_security(&mut self, ui: &mut Ui) {
        settings_title(ui, "安全性");
        let configured = self.config.protected_password.is_some();
        row(ui, "區域網路", |ui| {
            let text = "讓同一個網路的電腦看到這台的名稱和 ID";
            if ui.checkbox(&mut self.config.discoverable, text).changed() {
                self.update_card();
                self.save_config();
            }
        });
        row(ui, "自動鎖定", |ui| {
            let text = "遠端連線結束後自動鎖定這台電腦的螢幕";
            if ui
                .checkbox(&mut self.config.lock_on_disconnect, text)
                .changed()
            {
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

    pub(crate) fn settings_display(&mut self, ui: &mut Ui) {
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
        row(ui, "系統音訊", |ui| {
            let text = "連線時傳送這台電腦的系統聲音";
            if ui.checkbox(&mut self.config.share_audio, text).changed() {
                self.host_media.share_audio.store(
                    self.config.share_audio,
                    std::sync::atomic::Ordering::Relaxed,
                );
                self.save_config();
            }
        });
        bullets(
            ui,
            &[
                "套用於別人連到這台電腦時。",
                "網路跟不上會自動降低流量。",
                "每秒張數超過螢幕更新率時沒有作用。",
            ],
        );
    }
}

pub(crate) fn settings_title(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).size(19.0).strong());
    ui.separator();
}

pub(crate) fn settings_tab(ui: &mut Ui, label: &str, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(80.0, 40.0), Sense::click());
    describe_tab(&response, label, selected);
    if selected || response.hovered() {
        let fill = if selected { RAISED } else { SURFACE };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    if selected {
        let marker = Rect::from_min_size(rect.left_bottom() + vec2(22.0, -3.0), vec2(36.0, 3.0));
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

pub(crate) fn describe_tab(response: &egui::Response, label: &str, selected: bool) {
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
}

/// One settings line with a fixed label column.
pub(crate) fn row(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui)) {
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
pub(crate) fn choices(ui: &mut Ui, label: &str, value: &mut u32, options: &[(u32, &str)]) {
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

/// Explanations below the settings, one under the other.
pub(crate) fn bullets(ui: &mut Ui, items: &[&str]) {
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
