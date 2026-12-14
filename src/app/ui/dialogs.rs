//! Windows that ask or tell something before anything else goes on.
use super::*;

impl OpenMyDeskApp {
    pub(crate) fn draw_host_verification_code(&mut self, ctx: &egui::Context) {
        let en = self.en();
        let Some(code) = self
            .host_pake
            .as_ref()
            .and_then(|pake| pake.verification_code.as_ref())
        else {
            return;
        };
        egui::Window::new(tr(en, "連線驗證碼", "Verification code"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(340.0);
                ui.label(tr(
                    en,
                    "請將以下一次性驗證碼提供給控制端：",
                    "Give this one-time code to the connecting person:",
                ));
                ui.add_space(12.0);
                ui.label(RichText::new(code).size(32.0).strong().color(ACCENT_TEXT));
                ui.add_space(12.0);
                ui.label(tr(
                    en,
                    "對方輸入正確後才會建立連線。驗證碼將在驗證結束後失效。",
                    "The connection starts once they enter it. The code expires after verification.",
                ));
            });
    }

    pub(crate) fn draw_incoming_offer(&mut self, ctx: &egui::Context) {
        let en = self.en();
        let Some(offer) = self.incoming_offer.clone() else {
            return;
        };
        let mut action = None;
        let title = if offer.file_drop {
            tr(en, "收到檔案傳送請求", "Incoming file transfer")
        } else {
            tr(en, "收到遠端連線請求", "Incoming connection request")
        };
        egui::Window::new(title)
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
                    .corner_radius(CornerRadius {
                        nw: 9,
                        ne: 9,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(Margin::symmetric(24, 16))
                    .show(ui, |ui| {
                        ui.set_width(412.0);
                        ui.horizontal(|ui| {
                            dot(ui, ONLINE);
                            ui.label(
                                RichText::new(if offer.file_drop {
                                    tr(en, "檔案傳送請求", "File transfer request")
                                } else {
                                    tr(en, "連線請求", "Connection request")
                                })
                                    .size(18.0)
                                    .strong()
                                    .color(Color32::WHITE),
                            );
                        });
                    });
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 22))
                    .show(ui, |ui| {
                        ui.set_width(412.0);
                        ui.horizontal(|ui| {
                            let (icon, _) =
                                ui.allocate_exact_size(vec2(72.0, 72.0), Sense::hover());
                            ui.painter().rect_filled(icon, 10.0, RAISED);
                            monitor_icon(ui.painter(), icon.center(), MUTED);
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(if offer.file_drop {
                                        tr(en, "傳送裝置", "Sending device")
                                    } else {
                                        tr(en, "遠端裝置", "Remote device")
                                    })
                                        .size(13.0)
                                        .color(MUTED),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&offer.controller_name)
                                            .size(22.0)
                                            .strong()
                                            .color(TEXT),
                                    )
                                    .truncate(),
                                );
                                ui.label(
                                    RichText::new(tr(
                                        en,
                                        if offer.file_drop {
                                            "想傳送檔案到這台電腦"
                                        } else {
                                            "想要連線到這台電腦"
                                        },
                                        if offer.file_drop {
                                            "wants to send files to this computer"
                                        } else {
                                            "wants to connect to this computer"
                                        },
                                    ))
                                    .size(14.0)
                                    .color(MUTED),
                                );
                            });
                        });
                        ui.add_space(20.0);
                        ui.label(
                            RichText::new(tr(
                                en,
                                if offer.file_drop {
                                    "接受後，對方只能傳送檔案；檔案會存入下載資料夾。"
                                } else {
                                    "接受後，對方可以觀看畫面並操作滑鼠和鍵盤。"
                                },
                                if offer.file_drop {
                                    "If accepted, they can only send files, which will be saved to Downloads."
                                } else {
                                    "If accepted, they can view your screen and control your mouse and keyboard."
                                },
                            ))
                            .color(MUTED),
                        );
                        ui.add_space(20.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let width = (ui.available_width() - 10.0) / 2.0;
                            if ui
                                .add_sized([width, 42.0], danger(tr(en, "拒絕", "Decline"), width))
                                .clicked()
                            {
                                action = Some(None);
                            }
                            if ui
                                .add_sized(
                                    [width, 42.0],
                                    primary(
                                        if offer.file_drop {
                                            tr(en, "接受檔案", "Accept files")
                                        } else {
                                            tr(en, "接受連線", "Accept")
                                        },
                                        width,
                                    ),
                                )
                                .clicked()
                            {
                                action = Some(Some(true));
                            }
                        });
                    });
            });
        match action {
            Some(Some(allow_control)) => self.start_host_auth(offer.clone(), allow_control),
            Some(None) => self.reject_offer(
                &offer.session_id,
                tr(en, "被控端拒絕了連線", "Declined by host"),
            ),
            None => {}
        }
    }

    /// Shows how the connection proceeds, and takes the password.
    pub(crate) fn draw_connect_dialog(&mut self, ctx: &egui::Context) {
        if !self.connecting {
            return;
        }
        let en = self.en();
        let idle = self.controller_client.is_none();
        // Unknown until the other side answered.
        let (password, confirm) = self.controller_options.unwrap_or((true, true));
        // Once they agreed, or the password is being checked, nothing is left to do.
        let asking = !idle && !self.controller_unattended && self.controller_ready.is_none();
        let code_field = self.controller_ready.as_ref().is_some_and(|ready| {
            matches!(
                ready.secret_kind,
                remotedesk::protocol::SecretKind::OneTimeCode
            )
        });
        let password_field = code_field || (password && (idle || asking));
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
                let title = if en {
                    format!("Connect to {}", name.as_ref().unwrap_or(&id))
                } else {
                    format!("連線到 {}", name.as_ref().unwrap_or(&id))
                };
                ui.label(RichText::new(title).size(20.0).strong());
                if name.is_some() {
                    ui.label(RichText::new(id).color(MUTED));
                }
                if idle {
                    ui.label(RichText::new(&self.controller_status).color(DANGER));
                } else if confirm || !asking {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0).color(ACCENT_TEXT));
                        ui.label(if asking && self.controller_options.is_some() {
                            tr(en, "等待對方在那台電腦上確認…", "Waiting for confirmation on the remote PC…")
                        } else {
                            &self.controller_status
                        });
                    });
                }
                if code_field {
                    ui.label(tr(
                        en,
                        "請輸入被控端顯示的一次性驗證碼：",
                        "Enter the one-time code shown on the remote PC:",
                    ));
                } else if !password {
                    let text = tr(
                        en,
                        "對方沒有設定密碼，只能由對方在那台電腦上確認。",
                        "No password is set on the remote PC; someone there must accept.",
                    );
                    ui.label(RichText::new(text).color(DANGER));
                } else if password_field {
                    ui.label(if asking && confirm {
                        tr(en, "知道密碼的話，直接輸入就能連線：", "Or enter the password to connect directly:")
                    } else {
                        tr(en, "請輸入對方電腦的密碼：", "Enter the remote computer's password:")
                    });
                }
                if password_field {
                    let secret = Frame::new()
                        .stroke(Stroke::new(1.0, ACCENT))
                        .corner_radius(6.0)
                        .inner_margin(1.0)
                        .show(ui, |ui| ui.add(
                        input(
                            &mut self.controller_secret,
                            if code_field {
                                tr(en, "驗證碼", "Verification code")
                            } else {
                                tr(en, "密碼", "Password")
                            },
                        )
                        .password(true)
                        .desired_width(ui.available_width()),
                    )).inner;
                    submit = secret.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if !submit && ui.memory(|m| m.focused().is_none()) {
                        secret.request_focus();
                    }
                    english_only(ui, &secret);
                    if !code_field {
                        ui.checkbox(
                            &mut self.remember_password,
                            tr(en, "記住密碼，下次直接連線", "Remember password for next time"),
                        );
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let width = (ui.available_width() - 8.0) / 2.0;
                    if password_field || idle {
                        // Without a password, only asking once more is left.
                        let ready = idle || !self.controller_secret.is_empty();
                        submit |= ui
                            .add_enabled(ready, primary(tr(en, "連線", "Connect"), width))
                            .clicked();
                    }
                    cancel = ui.add(secondary(tr(en, "取消", "Cancel"), width)).clicked();
                });
                cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        if cancel {
            self.cancel_connecting();
        } else if submit {
            self.submit_secret();
        }
    }

    pub(crate) fn draw_rename_dialog(&mut self, ctx: &egui::Context) {
        let en = self.en();
        let Some(renaming) = &mut self.computers.renaming else {
            return;
        };
        let (mut save, mut cancel) = (false, false);
        egui::Modal::new(egui::Id::unique("rename-dialog"))
            .frame(card().inner_margin(24.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(RichText::new(tr(en, "編輯名稱", "Rename computer")).size(20.0).strong());
                ui.label(RichText::new(group_id(&renaming.id)).color(MUTED));
                let name = ui.add(
                    input(
                        &mut renaming.name,
                        tr(en, "電腦名稱，例如：家裡桌機", "Computer name, e.g. Home Desktop"),
                    )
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
                    save |= ui.add(primary(tr(en, "儲存", "Save"), width)).clicked();
                    cancel = ui.add(secondary(tr(en, "取消", "Cancel"), width)).clicked();
                });
                cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        if cancel {
            self.computers.renaming = None;
        } else if save && let Some(renaming) = self.computers.renaming.take() {
            if let Some(store) = &self.computers.store {
                self.computers.message = match store.save_computer(&renaming.id, &renaming.name) {
                    Ok(()) => String::new(),
                    Err(error) => {
                        if en {
                            format!("Failed to save name: {error:#}")
                        } else {
                            format!("無法儲存名稱：{error:#}")
                        }
                    }
                };
            }
        }
    }

    pub(crate) fn draw_specs_dialog(&mut self, ctx: &egui::Context) {
        let en = self.en();
        let Some(shown) = &self.computers.showing else {
            return;
        };
        let mut close = false;
        let dialog = egui::Modal::new(egui::Id::unique("specs-dialog"))
            .frame(card().inner_margin(24.0))
            .show(ctx, |ui| {
                ui.set_width(540.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(RichText::new(tr(en, "電腦配備", "System specs")).size(20.0).strong());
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
                    let text = if en {
                        format!("Recorded at {}", display_time(Some(at)))
                    } else {
                        format!("{} 連線時的資料", display_time(Some(at)))
                    };
                    ui.label(RichText::new(text).size(13.0).color(MUTED));
                } else {
                    ui.label(tr(
                        en,
                        "還沒有這台電腦的配備資料。兩台都更新到新版後，連線一次就會自動取得。",
                        "No hardware specs yet. Connect once with both computers updated to collect them automatically.",
                    ));
                }
                ui.add_space(4.0);
                close = ui
                    .add(secondary(tr(en, "關閉", "Close"), ui.available_width()))
                    .clicked();
            });
        if close || dialog.should_close() {
            self.computers.showing = None;
            self.remote_focus = self.controller_started_at.is_some() && self.page == Page::Control;
        }
    }
}
