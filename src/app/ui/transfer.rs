//! The "receive files" window: shows a QR code a phone scans to send files to
//! this computer over the local network, and the progress of what arrives.
//!
//! The endpoint itself lives in [`remotedesk::receive`]; this only drives it
//! from the interface — starting it when the window opens and dropping it (which
//! stops it and voids the token) when the window closes.
use std::time::Duration;

use super::*;

impl OpenMyDeskApp {
    pub(crate) fn draw_receive_dialog(&mut self, ctx: &egui::Context) {
        if !self.receiving {
            // Expire credentials when the transfer window closes.
            // Closing the window stops the endpoint and voids its token.
            if self.receiver.take().is_some() {
                self.qr = None;
            }
            if let Some(offer) = self.incoming_offer.as_ref().filter(|offer| offer.file_drop).cloned() {
                self.reject_offer(&offer.session_id, "檔案接收視窗已關閉");
            }
            self.file_drop.code = None;
            self.file_drop.used = false;
            self.receive_mode = super::super::ReceiveMode::Lan;
            return;
        }

        // Open the endpoint the first time the window shows.
        let en = self.en();
        if self.receiver.is_none() {
            let dir = remotedesk::config::AppConfig::download_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("Open-MyDesk"));
            match remotedesk::receive::Receiver::start(
                dir,
                self.config.display_name.clone(),
                remotedesk::receive::Limits::default(),
            ) {
                Ok(receiver) => self.receiver = Some(receiver),
                Err(error) => {
                    self.notice = if en {
                        format!("Failed to start file receiver: {error:#}")
                    } else {
                        format!("無法開啟接收服務：{error:#}")
                    };
                    self.receiving = false;
                    return;
                }
            }
        }

        let p2p_ready = !self.config.server_url.trim().is_empty()
            && self
                .config
                .device_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty());
        if !p2p_ready && self.file_drop.session_id.is_none() {
            self.file_drop.code = None;
        }
        if self.receive_mode == super::super::ReceiveMode::P2p
            && p2p_ready
            && !self.file_drop.used
            && self.file_drop.session_id.is_none()
            && self.file_drop.code.is_none()
        {
            self.file_drop.code = self.receiver.as_ref().map(|receiver| receiver.code.clone());
        }

        // Take an owned snapshot so the window closure borrows no `self`.
        let (qr_data, port, host, name, verification_code, current, count, recent, last_error);
        {
            let receiver = self.receiver.as_ref().expect("receiver was just set");
            qr_data = match self.receive_mode {
                super::super::ReceiveMode::Lan => Some(receiver.qr()),
                super::super::ReceiveMode::P2p if p2p_ready => self
                    .file_drop
                    .code
                    .as_deref()
                    .map(|_| {
                        receiver.combined_qr(
                            &remotedesk::receive::signaling_url(&self.config.server_url),
                            self.config.device_id.as_deref().unwrap_or_default(),
                        )
                    }),
                super::super::ReceiveMode::P2p => None,
            };
            port = receiver.port;
            host = receiver.host;
            name = receiver.name.clone();
            verification_code = receiver.code.clone();
            let shared = receiver
                .shared
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            current = shared.current.clone();
            count = shared.count;
            last_error = shared.last_error.clone();
            recent = shared
                .done
                .iter()
                .rev()
                .take(6)
                .map(|received| (received.name.clone(), received.bytes))
                .collect::<Vec<_>>();
        }
        // Refresh the QR texture only when the string behind it changes.
        if let Some(qr_data) = qr_data.as_deref() {
            self.ensure_qr(ctx, qr_data);
        } else {
            self.qr = None;
        }
        let qr_texture = self.qr.as_ref().map(|(_, texture)| texture.clone());
        let folder = remotedesk::config::AppConfig::download_dir().ok();
        let p2p_used = self.file_drop.used;
        let p2p_session = self.file_drop.session_id.as_deref();
        let p2p_active = p2p_session.is_some_and(|id| {
            self.host_session.as_ref().is_some_and(|session| {
                session.session_id == id && session.started_at.is_some() && session.file_drop
            })
        });
        let p2p_connecting = p2p_session.is_some() && !p2p_active;
        let p2p_progress = lock(&self.file_drop.progress).clone();
        let mode = self.receive_mode;
        // Keep progress ticking while files arrive.
        ctx.request_repaint_after(Duration::from_millis(300));

        let mut close = false;
        let mut selected_mode = None;
        egui::Window::new(tr(en, "接收檔案", "Receive files"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .corner_radius(10.0)
                    .stroke(Stroke::new(1.0, BORDER))
                    .shadow(SHADOW)
                    .inner_margin(Margin::symmetric(24, 22)),
            )
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new(tr(en, "接收檔案", "Receive files"))
                        .size(20.0)
                        .strong()
                        .color(TEXT),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::selectable(
                            mode == super::super::ReceiveMode::Lan,
                            tr(en, "區域網路", "LAN"),
                        ))
                        .clicked()
                    {
                        selected_mode = Some(super::super::ReceiveMode::Lan);
                    }
                    if ui
                        .add(egui::Button::selectable(
                            mode == super::super::ReceiveMode::P2p,
                            tr(en, "跨網路 P2P", "Cross-network P2P"),
                        ))
                        .clicked()
                    {
                        selected_mode = Some(super::super::ReceiveMode::P2p);
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        en,
                        if mode == super::super::ReceiveMode::Lan {
                            "1. 掃描 QR Code　2. 輸入驗證碼　3. 選擇檔案。兩台裝置須使用相同 Wi‑Fi。"
                        } else {
                            "1. 掃描 QR Code　2. 輸入驗證碼　3. 選擇檔案。"
                        },
                        if mode == super::super::ReceiveMode::Lan {
                            "1. Scan the QR code  2. Enter the code  3. Select files. Use the same Wi-Fi."
                        } else {
                            "1. Scan the QR code  2. Enter the code  3. Select files."
                        },
                    ))
                        .size(13.0)
                        .color(MUTED),
                );
                ui.add_space(16.0);

                if let Some(texture) = &qr_texture {
                    let side = 232.0;
                    ui.vertical_centered(|ui| {
                        Frame::new()
                            .fill(Color32::WHITE)
                            .corner_radius(8.0)
                            .inner_margin(10.0)
                            .stroke(Stroke::new(1.0, BORDER))
                            .show(ui, |ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(vec2(side, side), Sense::hover());
                                show_embedded(ui, texture, rect);
                            });
                    });
                } else if mode == super::super::ReceiveMode::P2p && !p2p_ready {
                    note(
                        ui,
                        tr(
                            en,
                            "請先在設定 -> 連線設定伺服器網址，再啟用跨網路接收。",
                            "Please set the server URL first in Settings -> Connection.",
                        ),
                    );
                } else if mode == super::super::ReceiveMode::P2p && p2p_used {
                    note(
                        ui,
                        tr(
                            en,
                            "這組一次性驗證碼已使用。切換到區域網路再切回 P2P 可產生新碼。",
                            "This one-time code was used. Switch to LAN and back to P2P to make a new one.",
                        ),
                    );
                } else {
                    note(ui, tr(en, "無法產生 QR Code", "Failed to generate QR code"));
                }

                ui.add_space(14.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(tr(en, "傳送者輸入此驗證碼", "Enter this code on the sending device")).size(13.0).color(MUTED));
                    if mode == super::super::ReceiveMode::Lan || !p2p_used {
                        ui.label(RichText::new(&verification_code).size(30.0).strong().color(ACCENT_TEXT));
                    }
                    ui.label(RichText::new(tr(en, "驗證碼未包含在 QR Code 中", "The code is not included in the QR code")).size(12.0).color(MUTED));
                });
                ui.add_space(12.0);
                if mode == super::super::ReceiveMode::Lan {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(en, "這台電腦", "This computer"))
                                .size(13.0)
                                .color(MUTED),
                        );
                        ui.add(egui::Label::new(RichText::new(&name).strong().color(TEXT)).truncate());
                    });
                    match host {
                        Some(ip) => ui.label(
                            RichText::new(if en {
                                format!("Address {ip}:{port}")
                            } else {
                                format!("位址 {ip}:{port}")
                            })
                            .size(13.0)
                            .color(MUTED),
                        ),
                        None => ui.label(
                            RichText::new(if en {
                                format!("Port {port} (no LAN address found; check Wi-Fi connection)")
                            } else {
                                format!("連接埠 {port}（找不到區網位址，請確認已連上 Wi‑Fi）")
                            })
                            .size(13.0)
                            .color(BUSY),
                        ),
                    };
                } else {
                    if let Some((file, done, total)) = &p2p_progress.current {
                        ui.separator();
                        ui.add(
                            egui::Label::new(
                                RichText::new(if en {
                                    format!("Receiving {file} ({})", human(*done))
                                } else {
                                    format!("正在接收 {file}（{}）", human(*done))
                                })
                                .size(13.0)
                                .color(TEXT),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::ProgressBar::new(if *total == 0 {
                                0.0
                            } else {
                                (*done as f32 / *total as f32).clamp(0.0, 1.0)
                            })
                            .text(format!("{} / {}", human(*done), human(*total))),
                        );
                    } else if p2p_active {
                        note(
                            ui,
                            tr(
                                en,
                                "已連線，等待手機傳送檔案。",
                                "Connected; waiting for the phone to send files.",
                            ),
                        );
                    } else if p2p_connecting {
                        note(ui, tr(en, "正在驗證 P2P 工作階段。", "Authenticating the P2P session."));
                    }
                    if p2p_progress.received_files > 0 {
                        ui.label(
                            RichText::new(if en {
                                format!("Received {} file(s)", p2p_progress.received_files)
                            } else {
                                format!("已收到 {} 個檔案", p2p_progress.received_files)
                            })
                            .size(13.0)
                            .strong()
                            .color(CONNECTED),
                        );
                        ui.label(
                            RichText::new(human(p2p_progress.received_bytes))
                                .size(12.0)
                                .color(MUTED),
                        );
                    }
                    if let Some(error) = &p2p_progress.last_error {
                        ui.label(RichText::new(error).size(12.0).color(DANGER));
                    }
                }

                ui.add_space(12.0);
                if mode == super::super::ReceiveMode::Lan
                    && let Some((file, done, total)) = &current
                {
                    ui.separator();
                    let shown = match total {
                        Some(total) if *total > 0 => {
                            if en {
                                format!("Receiving {file} ({} / {})", human(*done), human(*total))
                            } else {
                                format!("正在接收 {file}（{} / {}）", human(*done), human(*total))
                            }
                        }
                        _ => {
                            if en {
                                format!("Receiving {file} ({})", human(*done))
                            } else {
                                format!("正在接收 {file}（{}）", human(*done))
                            }
                        }
                    };
                    ui.add(egui::Label::new(RichText::new(shown).size(13.0).color(TEXT)).truncate());
                    ui.add(egui::Spinner::new());
                }

                if mode == super::super::ReceiveMode::Lan && count > 0 {
                    ui.separator();
                    ui.label(
                        RichText::new(if en {
                            format!("Received {count} file(s)")
                        } else {
                            format!("已收到 {count} 個檔案")
                        })
                            .size(13.0)
                            .strong()
                            .color(CONNECTED),
                    );
                    for (file, bytes) in &recent {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("• {file} ({})", human(*bytes)))
                                    .size(12.0)
                                    .color(MUTED),
                            )
                            .truncate(),
                        );
                    }
                }

                if mode == super::super::ReceiveMode::Lan
                    && let Some(error) = &last_error
                {
                    ui.add_space(6.0);
                    ui.label(RichText::new(error).size(12.0).color(DANGER));
                }

                if let Some(folder) = &folder {
                    ui.add_space(8.0);
                    note(
                        ui,
                        &if en {
                            format!("Saved to: {}", folder.display())
                        } else {
                            format!("檔案存到：{}", folder.display())
                        },
                    );
                }

                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    if ui.add(secondary(tr(en, "關閉", "Close"), 140.0)).clicked() {
                        close = true;
                    }
                });
            });

        if close {
            self.receiving = false;
        }
        if let Some(mode) = selected_mode.filter(|mode| *mode != self.receive_mode) {
            if mode == super::super::ReceiveMode::Lan
                && let Some(offer) = self
                    .incoming_offer
                    .as_ref()
                    .filter(|offer| offer.file_drop)
                    .cloned()
            {
                self.reject_offer(&offer.session_id, "已切換接收方式");
            }
            self.receiver.take();
            self.receive_mode = mode;
            self.file_drop.code = None;
            self.file_drop.used = false;
            self.qr = None;
        }
        if close {
            if let Some(offer) = self
                .incoming_offer
                .as_ref()
                .filter(|offer| offer.file_drop)
                .cloned()
            {
                self.reject_offer(&offer.session_id, "檔案接收視窗已關閉");
            }
            self.file_drop.code = None;
            self.file_drop.used = false;
            self.receive_mode = super::super::ReceiveMode::Lan;
            self.qr = None;
        }
    }

    /// Builds the QR texture when the encoded string first appears or changes.
    fn ensure_qr(&mut self, ctx: &egui::Context, data: &str) {
        if self.qr.as_ref().map(|(text, _)| text.as_str()) == Some(data) {
            return;
        }
        if let Some(image) = qr_image(data) {
            let texture = ctx.load_texture("receive-qr", image, egui::TextureOptions::NEAREST);
            self.qr = Some((data.to_owned(), texture));
        }
    }
}

/// Renders a QR of `data` to a black-on-white image, each module 6 px with a
/// 4-module quiet zone, which readers need around the code.
fn qr_image(data: &str) -> Option<egui::ColorImage> {
    let code = qrcode::QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    const QUIET: usize = 4;
    const SCALE: usize = 6;
    let side = (width + QUIET * 2) * SCALE;
    let mut rgba = vec![255u8; side * side * 4];
    for y in 0..width {
        for x in 0..width {
            if colors[y * width + x] != qrcode::Color::Dark {
                continue;
            }
            for dy in 0..SCALE {
                for dx in 0..SCALE {
                    let px = (x + QUIET) * SCALE + dx;
                    let py = (y + QUIET) * SCALE + dy;
                    let i = (py * side + px) * 4;
                    rgba[i] = 0;
                    rgba[i + 1] = 0;
                    rgba[i + 2] = 0;
                }
            }
        }
    }
    Some(egui::ColorImage::from_rgba_unmultiplied([side, side], &rgba))
}

/// A short, human byte count: 1.2 MB, 340 KB, 12 B.
fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
