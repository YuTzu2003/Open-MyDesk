//! Who connected to this computer, and where it connected to.
use super::*;

impl RemoteDeskApp {
    pub(crate) fn draw_history(&mut self, ui: &mut Ui) {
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
}

/// One connection: who, when, and how it went.
pub(crate) fn draw_record(ui: &mut Ui, record: &Record) {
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

pub(crate) fn duration(length: Option<chrono::TimeDelta>) -> String {
    let Some(seconds) = length.map(|length| length.num_seconds().max(0)) else {
        return String::new();
    };
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} 秒"),
        (0, minutes, seconds) => format!("{minutes} 分 {seconds} 秒"),
        (hours, minutes, _) => format!("{hours} 小時 {minutes} 分"),
    }
}
