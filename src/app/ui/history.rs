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

/// One connection: who, when, and how it went.
pub(crate) fn draw_record(ui: &mut Ui, record: &Record, en: bool) {
    let rect = equal_row(ui, 1, 64.0)[0];
    if !ui.is_rect_visible(rect) {
        return;
    }
    paint_card(ui, rect);
    let inner = rect.shrink2(vec2(16.0, 9.0));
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
    let mut about: Vec<String> = Vec::new();
    about.extend(id.filter(|id| *id != name));
    about.extend(record.address.clone());
    let mut how: Vec<&str> = Vec::new();
    how.extend(record.by_password.map(|password| match password {
        true => tr(en, "密碼", "Password"),
        false => tr(en, "現場確認", "Confirmed"),
    }));
    if record.outcome == Outcome::Connected {
        how.push(if record.control {
            tr(en, "可操控", "Control")
        } else {
            tr(en, "僅觀看", "View only")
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
            lower.on_hover_text(if en {
                format!("Ended: {}", record.reason)
            } else {
                format!("結束原因：{}", record.reason)
            });
        }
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
