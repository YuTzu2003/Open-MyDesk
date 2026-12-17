//! The settings.
use super::*;
#[cfg(windows)]
use std::sync::atomic::Ordering;

impl OpenMyDeskApp {
    pub(crate) fn draw_settings(&mut self, ui: &mut Ui) {
        let en = self.config.language == "en";
        ui.vertical(|ui| {
            ui.label(RichText::new(if en { "Settings" } else { "設定" }).size(26.0).strong().color(TEXT));
            ui.add_space(16.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for (tab, label) in [
                    (SettingsTab::General, if en { "General" } else { "一般" }),
                    (SettingsTab::Connection, if en { "Connection" } else { "連線" }),
                    (SettingsTab::Security, if en { "Security" } else { "安全性" }),
                    (SettingsTab::Display, if en { "Display" } else { "畫質" }),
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
        let en = self.config.language == "en";
        settings_title(ui, if self.config.language == "en" { "General" } else { "一般" });
        row(ui, "語言 / Language", |ui| {
            let mut selected = self.config.language.clone();
            egui::ComboBox::from_id_salt("language")
                .selected_text(if selected == "en" { "English" } else { "繁體中文" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selected, "zh-TW".to_owned(), "繁體中文");
                    ui.selectable_value(&mut selected, "en".to_owned(), "English");
                });
            if selected != self.config.language {
                self.config.language = selected;
                remotedesk::i18n::set_language_code(&self.config.language);
                self.save_config();
            }
        });
        row(ui, tr(en, "裝置 ID", "Device ID"), |ui| {
            match self.current_id().map(group_id) {
                Some(id) => {
                    let font = bold(ui.ctx(), 17.0);
                    ui.label(RichText::new(&id).font(font).color(DEVICE_ID));
                    let (icon, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    if copy_button(ui, icon).clicked() {
                        ui.ctx().copy_text(id.replace(' ', ""));
                        self.notice = tr(en, "已複製裝置 ID", "Copied device ID").to_owned();
                    }
                }
                None => {
                    ui.label(tr(en, "尚未取得", "Not assigned yet"));
                }
            }
        });
        row(ui, tr(en, "本機名稱", "Device name"), |ui| {
            ui.add(input(&mut self.config.display_name, "").desired_width(280.0));
            if ui.add(primary(tr(en, "儲存", "Save"), 88.0)).clicked() {
                self.save_config();
            }
        });
        if !AppConfig::is_portable() {
            row(ui, tr(en, "開機自動執行", "Start at login"), |ui| {
                let mut enabled = self.starts_at_login;
                if ui
                    .checkbox(
                        &mut enabled,
                        if cfg!(windows) {
                            tr(en, "登入 Windows 後在背景待命", "Run in background after signing in to Windows")
                        } else {
                            tr(en, "登入後自動開啟，縮到最小待命", "Start minimized after login")
                        },
                    )
                    .changed()
                {
                    self.change_start_at_login(enabled);
                }
            });
            #[cfg(windows)]
            row(ui, tr(en, "關閉視窗時", "When closing"), |ui| {
                let text = tr(en, "留在背景，讓別人可以繼續連線", "Stay in background so others can still connect");
                if ui
                    .checkbox(&mut self.config.run_in_background, text)
                    .changed()
                {
                    self.save_config();
                }
            });
        }
        if let Ok(dir) = AppConfig::data_dir() {
            row(ui, tr(en, "資料位置", "Data folder"), |ui| {
                if ui.add(secondary(tr(en, "開啟資料夾", "Open folder"), 128.0)).clicked() {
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
                        tr(en, "可攜模式（資料存於程式旁）", "Portable mode (stored beside the executable)")
                    } else {
                        tr(en, "本機模式（資料存於目前使用者帳號）", "Local mode (stored under the current user account)")
                    },
                );
            });
        }
        #[cfg(windows)]
        if self.service_known.load(Ordering::Relaxed) {
            let installed = self.service_installed.load(Ordering::Relaxed);
            let waiting = self.changing_service.is_some();
            row(
                ui,
                tr(en, "鎖定畫面遠端控制", "Lock-screen remote control"),
                |ui| {
                    let label = if installed {
                        tr(en, "停用", "Disable")
                    } else {
                        tr(en, "啟用（需管理員）", "Enable (admin)")
                    };
                    if ui.add_enabled(!waiting, secondary(label, 160.0)).clicked() {
                        self.change_service(!installed);
                    }
                    let hint = if installed {
                        tr(
                            en,
                            "服務已安裝；若手機仍顯示鎖定提示，請檢查服務是否執行。",
                            "Service installed; if the viewer reports a locked screen, check that the service is running.",
                        )
                    } else {
                        tr(
                            en,
                            "啟用後背景服務會在 Windows 鎖定畫面或 UAC 時接手擷取與輸入，像 AnyDesk 一樣。",
                            "Enables a background service that keeps capture/input working on the Windows lock screen and UAC prompts.",
                        )
                    };
                    ui.add(egui::Label::new(RichText::new(hint).color(MUTED)).truncate());
                },
            );
        }
        row(ui, tr(en, "疑難排解", "Diagnostics"), |ui| {
            if ui.add(secondary(tr(en, "匯出診斷檔", "Export diagnostics"), 150.0)).clicked() {
                self.export_diagnostics();
            }
            ui.add(egui::Label::new(RichText::new(&self.export_status).color(MUTED)).truncate());
        });
    }

    pub(crate) fn settings_connection(&mut self, ui: &mut Ui) {
        let en = self.config.language == "en";
        settings_title(ui, tr(en, "連線", "Connection"));
        let idle = !self.in_session() && self.checking_server.is_none();
        row(ui, tr(en, "伺服器網址", "Server URL"), |ui| {
            let width = (ui.available_width() - 140.0 - 12.0).clamp(160.0, 420.0);
            let field = ui.add_enabled(
                idle,
                input(&mut self.server_input, tr(en, "貼上 wss:// 開頭的網址", "Paste wss:// server URL"))
                    .id(egui::Id::unique("settings-server"))
                    .desired_width(width),
            );
            english_only(ui, &field);
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let label = if self.checking_server.is_some() {
                tr(en, "測試中…", "Testing…")
            } else {
                tr(en, "連線並儲存", "Connect & Save")
            };
            let clicked = ui.add_enabled(idle, primary(label, 140.0)).clicked();
            if clicked || (entered && idle) {
                self.check_server();
            }
        });
        match &self.server_result {
            Some(Ok(text)) => {
                ui.label(RichText::new(text).color(CONNECTED));
            }
            Some(Err(text)) => {
                let msg = if en {
                    format!("Not saved: {text}")
                } else {
                    format!("沒有儲存：{text}")
                };
                ui.label(RichText::new(msg).color(DANGER));
            }
            None => {}
        }
        bullets(
            ui,
            if en {
                &[
                    "Connections search the local network first, then fall back to the server across networks.",
                    "If you only connect on the same local network, leave the server URL empty.",
                    "For cross-network use, both computers must use the same URL; clearing and saving disables it.",
                    "The server only helps computers find each other; screen and input travel over encrypted direct/relay channels.",
                    "The URL contains a secret key—share it only with people you trust.",
                ]
            } else {
                &[
                    "連線時會先找同一個區域網路，找不到再自動透過伺服器跨網路連線。",
                    "只在同一個區域網路使用時，不需要填伺服器網址。",
                    "跨網路時，兩台電腦要填相同的網址；清空後儲存就會停用。",
                    "伺服器只幫兩台電腦找到彼此，畫面與操作資料走加密直連。",
                    "網址裡有金鑰，請只交給信任的人。",
                ]
            },
        );
        if self.in_session() {
            note(ui, tr(en, "連線使用中，中斷後才能變更。", "Disconnect the active session before changing this."));
        }
    }

    pub(crate) fn settings_security(&mut self, ui: &mut Ui) {
        let en = self.config.language == "en";
        settings_title(ui, tr(en, "安全性", "Security"));
        let configured = self.config.protected_password.is_some();
        row(ui, tr(en, "區域網路", "Local network"), |ui| {
            let text = tr(en, "讓同一個網路的電腦看到這台的名稱和 ID", "Let computers on the same LAN see this device's name and ID");
            if ui.checkbox(&mut self.config.discoverable, text).changed() {
                self.update_card();
                self.save_config();
            }
        });
        row(ui, tr(en, "自動鎖定", "Auto-lock"), |ui| {
            let text = tr(en, "遠端連線結束後自動鎖定這台電腦的螢幕", "Automatically lock this computer's screen when a remote session ends");
            if ui
                .checkbox(&mut self.config.lock_on_disconnect, text)
                .changed()
            {
                self.save_config();
            }
        });
        row(ui, tr(en, "永久密碼", "Permanent password"), |ui| {
            dot(ui, if configured { ONLINE } else { DANGER });
            ui.label(if configured {
                RichText::new(tr(en, "已設定，一直有效", "Set (always active)"))
            } else {
                RichText::new(tr(en, "尚未設定", "Not set")).color(DANGER)
            });
            if configured && ui.add(secondary(tr(en, "移除密碼", "Remove"), 104.0)).clicked() {
                match self.config.set_password(None) {
                    Ok(()) => self.notice = tr(en, "已移除密碼", "Password removed").to_owned(),
                    Err(error) => {
                        self.notice = if en {
                            format!("Failed to remove password: {error:#}")
                        } else {
                            format!("移除密碼失敗：{error:#}")
                        }
                    }
                }
            }
        });
        row(
            ui,
            if configured {
                tr(en, "更改密碼", "Change password")
            } else {
                tr(en, "設定密碼", "Set password")
            },
            |ui| {
                let field = ui.add(
                    input(&mut self.new_password, tr(en, "至少 8 個字元", "At least 8 characters"))
                        .id(egui::Id::unique("settings-new-password"))
                        .password(!self.show_password)
                        .desired_width(280.0),
                );
                english_only(ui, &field);
                ui.checkbox(&mut self.show_password, tr(en, "顯示密碼", "Show password"));
            },
        );
        row(ui, tr(en, "再次確認", "Confirm"), |ui| {
            let field = ui.add(
                input(&mut self.confirm_password, tr(en, "再次輸入新密碼", "Re-enter new password"))
                    .id(egui::Id::unique("settings-confirm-password"))
                    .password(!self.show_password)
                    .desired_width(280.0),
            );
            english_only(ui, &field);
            if ui.add(primary(tr(en, "儲存密碼", "Save password"), 128.0)).clicked() {
                self.store_password();
            }
        });
        bullets(
            ui,
            if en {
                &[
                    "When someone enters this computer's ID, clicking \"Accept\" connects immediately.",
                    "Once a password is set, anyone who knows it can connect directly—both ways work.",
                    "A password stays valid until changed or removed; letters, digits, and symbols are case-sensitive.",
                ]
            } else {
                &[
                    "對方輸入這台電腦的 ID 後，在這裡按「接受連線」就會直接連上。",
                    "設定密碼後，知道密碼的人也可以直接輸入密碼連線，兩種方式都能用。",
                    "密碼設定一次就永久有效，直到更改或移除；可用英文、數字和符號，會區分大小寫。",
                ]
            },
        );
    }

    pub(crate) fn settings_display(&mut self, ui: &mut Ui) {
        let en = self.config.language == "en";
        settings_title(ui, tr(en, "畫質", "Display"));
        let before = video_settings(&self.config);
        choices(
            ui,
            tr(en, "解析度上限", "Max resolution"),
            &mut self.config.video_height,
            &[
                (720, "720p"),
                (1080, "1080p"),
                (1440, "1440p"),
                (0, tr(en, "原始解析度", "Native")),
            ],
        );
        choices(
            ui,
            tr(en, "每秒張數", "Frame rate"),
            &mut self.config.video_fps,
            &[(30, "30"), (60, "60"), (144, "144")],
        );
        let settings = video_settings(&self.config);
        if settings != before {
            *lock(&self.host_media.settings) = settings;
            self.save_config();
        }
        row(ui, tr(en, "系統音訊", "System audio"), |ui| {
            let text = tr(en, "連線時傳送這台電腦的系統聲音", "Stream this computer's system audio during sessions");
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
            if en {
                &[
                    "Applies when someone connects to this computer.",
                    "Bitrate automatically scales down if the network cannot keep up.",
                    "Frame rates higher than your display's refresh rate have no effect.",
                ]
            } else {
                &[
                    "套用於別人連到這台電腦時。",
                    "網路跟不上會自動降低流量。",
                    "每秒張數超過螢幕更新率時沒有作用。",
                ]
            },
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
                ACCENT,
            );
            ui.add(egui::Label::new(RichText::new(*item).size(14.0).color(MUTED)).wrap());
        });
    }
}
