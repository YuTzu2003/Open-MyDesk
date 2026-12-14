//! Who connected to this computer, and where it connected to.
use super::*;

impl OpenMyDeskApp {
    pub(crate) fn draw_history(&mut self, ui: &mut Ui) {
        let en = self.en();
        ui.add_space(8.0);
        let mut clear = false;
        section_header(ui, tr(en, "連線紀錄", "History"), |ui| {
            if self.history.clearing {
                if ui.add(secondary(tr(en, "取消", "Cancel"), 88.0)).clicked() {
                    self.history.clearing = false;
                }
                clear = ui.add(danger(tr(en, "確定清除", "Confirm"), 104.0)).clicked();
            } else if ui
                .add_enabled(
                    !self.history.records.is_empty(),
                    secondary(tr(en, "清除紀錄", "Clear history"), 120.0),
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
            for (incoming, label) in [
                (true, tr(en, "誰連到這台", "Incoming")),
                (false, tr(en, "我連過誰", "Outgoing")),
            ] {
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
            let text = if en {
                format!("{count} wrong password attempts in the last 30 days.")
            } else {
                format!("最近 30 天有 {count} 次密碼輸入錯誤。")
            };
            ui.label(RichText::new(text).color(DANGER));
        }
        ui.add_space(4.0);
        draw_history_header(ui, en);
        if self.history.records.is_empty() {
            let rect = equal_row(ui, 1, 96.0)[0];
            paint_card(ui, rect);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if self.history.incoming {
                    tr(en, "還沒有人連線到這台電腦。", "No one has connected to this computer yet.")
                } else {
                    tr(en, "還沒有從這台電腦連線出去。", "No outgoing connections from this computer yet.")
                },
                egui::FontId::proportional(15.0),
                MUTED,
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = 8.0;
        for record in &self.history.records {
            draw_record(ui, record, en);
        }
        if self.history.incoming {
            note(
                ui,
                tr(
                    en,
                    "名稱和 ID 由對方電腦提供，只能用來辨認，不能當作身分證明。",
                    "Names and IDs are reported by the remote computer for recognition only, not as proof of identity.",
                ),
            );
        }
    }
}

const HISTORY_COLUMNS: [f32; 5] = [0.22, 0.20, 0.22, 0.20, 0.16];

fn draw_history_header(ui: &mut Ui, en: bool) {
    let rect = equal_row(ui, 1, 38.0)[0];
    ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(224, 230, 239));
    ui.painter().rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink2(vec2(14.0, 0.0));
    let labels = if en {
        ["Time", "User", "IP address", "Action", "Status"]
    } else {
        ["時間", "使用者", "IP 位址", "動作", "狀態內容"]
    };
    let mut x = inner.left();
    for (fraction, label) in HISTORY_COLUMNS.into_iter().zip(labels) {
        let width = inner.width() * fraction;
        ui.painter().text(
            pos2(x, inner.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            bold(ui.ctx(), 14.0),
            ACCENT_TEXT,
        );
        x += width;
    }
}

/// One connection: who, when, and how it went.
pub(crate) fn draw_record(ui: &mut Ui, record: &Record, en: bool) {
    let rect = equal_row(ui, 1, 54.0)[0];
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter().rect_filled(rect, 0.0, SURFACE);
    ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, BORDER));
    let inner = rect.shrink2(vec2(14.0, 0.0));
    let (result, color) = match record.outcome {
        Outcome::Waiting => (tr(en, "等待確認", "Waiting").to_owned(), BUSY),
        Outcome::Connected if record.open => {
            let length = record.connected.map(|start| chrono::Utc::now() - start);
            (
                if en {
                    format!("Connected {}", duration(length))
                } else {
                    format!("連線中 {}", duration(length))
                },
                CONNECTED,
            )
        }
        Outcome::Connected => {
            let length = record.connected.zip(record.ended);
            let length = duration(length.map(|(start, end)| end - start));
            (
                if en {
                    format!("Connected {length}")
                } else {
                    format!("已連線 {length}")
                },
                TEXT,
            )
        }
        Outcome::Rejected => (tr(en, "未獲同意", "Rejected").to_owned(), DANGER),
        Outcome::Wrong => (tr(en, "密碼錯誤", "Wrong password").to_owned(), DANGER),
        Outcome::Cancelled => (tr(en, "未完成", "Cancelled").to_owned(), MUTED),
        Outcome::Failed => (tr(en, "連線失敗", "Failed").to_owned(), DANGER),
    };
    let id = record.device_id.as_deref().map(group_id);
    let name = match (&id, record.name.is_empty()) {
        (_, false) => record.name.clone(),
        (Some(id), true) => id.clone(),
        (None, true) => tr(en, "未提供名稱", "Unnamed").to_owned(),
    };
    let mut how: Vec<&str> = Vec::new();
    if record.file_drop {
        how.push(tr(en, "傳輸檔案", "File transfer"));
    } else {
        how.extend(record.by_password.map(|password| match password {
            true => tr(en, "密碼", "Password"),
            false => tr(en, "現場確認", "Confirmed"),
        }));
    }
    if record.outcome == Outcome::Connected && !record.file_drop {
        how.push(if record.control {
            tr(en, "可操控", "Control")
        } else {
            tr(en, "僅觀看", "View only")
        });
    } else if record.outcome != Outcome::Connected && record.outcome != Outcome::Wrong && !record.reason.is_empty() {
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
    let ip = record.address.clone().unwrap_or_default();
    let action = if record.file_drop {
        tr(en, "傳輸檔案", "File transfer").to_owned()
    } else {
        how.join(" · ")
    };
    let detail = if record.outcome == Outcome::Connected {
        if record.file_drop { tr(en, "完成", "Completed").to_owned() } else { result }
    } else {
        result
    };
    let values = [
        format!("{}  {}", began.0, began.1),
        name,
        ip,
        action,
        detail,
    ];
    let mut x = inner.left();
    for (index, (fraction, value)) in HISTORY_COLUMNS.into_iter().zip(values).enumerate() {
        let width = inner.width() * fraction;
        let value_color = if index == 4 { color } else { TEXT };
        let label = egui::Label::new(
            RichText::new(value)
                .size(14.0)
                .strong()
                .color(value_color),
        )
        .halign(Align::Min)
        .truncate();
        let row = Rect::from_min_size(pos2(x, inner.top()), vec2(width, inner.height()));
        let mut cell = ui.new_child(
            UiBuilder::new()
                .max_rect(row)
                .layout(Layout::left_to_right(Align::Center)),
        );
        cell.add(label);
        x += width;
    }
}

pub(crate) fn duration(length: Option<chrono::TimeDelta>) -> String {
    let Some(seconds) = length.map(|length| length.num_seconds().max(0)) else {
        return String::new();
    };
    let en = remotedesk::i18n::current_is_english();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => {
            if en {
                format!("{seconds}s")
            } else {
                format!("{seconds} 秒")
            }
        }
        (0, minutes, seconds) => {
            if en {
                format!("{minutes}m {seconds}s")
            } else {
                format!("{minutes} 分 {seconds} 秒")
            }
        }
        (hours, minutes, _) => {
            if en {
                format!("{hours}h {minutes}m")
            } else {
                format!("{hours} 小時 {minutes} 分")
            }
        }
    }
}
