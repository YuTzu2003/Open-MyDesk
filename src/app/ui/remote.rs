//! The screen of the other computer, with a slim bar above it.
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Close,
    Copy,
    Fullscreen,
    ActualSize,
    Traffic,
    Computer,
    Keyboard,
    Audio,
    Record,
    AutoLock,
    LockNow,
    Privacy,
}

impl OpenMyDeskApp {
    pub(crate) fn draw_session(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        self.session_bar = None;
        if !self.fullscreen {
            Panel::top("session-bar")
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::new().fill(SESSION_BAR))
                .show(ui, |ui| self.draw_session_bar(ui, ctx));
        }
        let en = self.en();
        if self.privacy_pending.is_some_and(|time| time.elapsed() > Duration::from_secs(3)) {
            self.privacy_pending = None;
            self.privacy_failed = true;
            self.privacy_error = Some(tr(en, "等待被控端回應逾時", "Timed out waiting for the remote PC").to_owned());
        }
        if self.privacy_failed {
            bar(Panel::top("privacy-unavailable"), RAISED, 10).show(ui, |ui| {
                let reason = self.privacy_error.as_deref().unwrap_or(tr(
                    en,
                    "被控端未提供失敗原因，請更新被控端程式",
                    "The remote PC did not provide a reason. Update its app.",
                ));
                ui.label(format!("{}：{reason}", tr(en, "無法切換隱私模式", "Could not switch privacy mode")));
            });
        }
        if self.privacy_local_notice.is_some_and(|when| when.elapsed() < Duration::from_secs(20)) {
            bar(Panel::top("local-privacy-release"), RAISED, 10).show(ui, |ui| {
                ui.label(tr(
                    en,
                    "現場使用者已解除隱私畫面；遠端連線仍保持，現在雙方都能看到並操作桌面。",
                    "Someone at the host removed the privacy screen. The connection is still active and both sides can use the desktop.",
                ));
            });
        }
        let blocked = lock(&self.viewer.screen).blocked;
        if blocked {
            bar(Panel::top("session-blocked"), RAISED, 10).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(CONTROL_HEIGHT);
                    dot(ui, BUSY);
                    ui.label(tr(
                        en,
                        "暫時收不到 Windows 登入畫面或管理員確認視窗。若提示持續，請在對方電腦解鎖或關閉確認視窗。",
                        "Waiting for the Windows sign-in screen or admin prompt. If it stays unavailable, unlock the remote PC or close the prompt there.",
                    ));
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
    pub(crate) fn draw_session_bar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let en = self.en();
        let height = 44.0;
        ui.horizontal(|ui| {
            ui.set_height(height);
            ui.spacing_mut().item_spacing.x = 0.0;
            // Which computer it is, with the way out beside it.
            let name = self.computer_name(&self.controller_target);
            let name = name.unwrap_or_else(|| tr(en, "遠端電腦", "Remote PC").to_owned());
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
            if bar_button(ui, close, Icon::Close, false, tr(en, "中斷連線", "Disconnect")).clicked() {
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
            if bar_button(ui, copy, Icon::Copy, false, tr(en, "複製 ID", "Copy ID")).clicked() {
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
                let elapsed = clock_time(start.elapsed().as_secs());
                let text = if en {
                    format!("Connected {elapsed}")
                } else {
                    format!("已連線 {elapsed}")
                };
                ui.label(
                    RichText::new(text)
                        .size(14.0)
                        .color(Color32::from_gray(215)),
                );
                ui.ctx().request_repaint_after(Duration::from_secs(1));
            }
            if !self.controller_allow_control {
                ui.add_space(12.0);
                ui.label(RichText::new(tr(en, "僅觀看", "View only")).color(Color32::from_gray(180)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                let on = self.fullscreen;
                let hint = if on {
                    tr(en, "離開全螢幕", "Exit fullscreen")
                } else {
                    tr(en, "全螢幕", "Fullscreen")
                };
                if bar_icon(ui, Icon::Fullscreen, on, hint).clicked() {
                    self.set_fullscreen(ctx, !on);
                }
                let on = self.actual_size;
                let hint = if on {
                    tr(en, "符合視窗大小", "Fit to window")
                } else {
                    tr(en, "實際尺寸", "Actual size")
                };
                if bar_icon(ui, Icon::ActualSize, on, hint).clicked() {
                    self.actual_size = !on;
                }
                let on = self.show_traffic;
                let hint = if on {
                    tr(en, "隱藏傳輸數據", "Hide stats")
                } else {
                    tr(en, "顯示傳輸數據", "Show stats")
                };
                if bar_icon(ui, Icon::Traffic, on, hint).clicked() {
                    self.show_traffic = !on;
                }
                if bar_icon(ui, Icon::Computer, false, tr(en, "電腦配備", "System specs")).clicked() {
                    self.show_specs(&self.controller_target.clone());
                }
                let bare = self.bare_keys;
                let hint = if bare {
                    tr(
                        en,
                        "鍵盤直接傳到對方，用對方的輸入法\n按一下改用這台電腦的輸入法",
                        "Raw keys sent to remote (uses remote IME)\nClick to use local input method",
                    )
                } else {
                    tr(
                        en,
                        "使用這台電腦的輸入法\n按一下改成鍵盤直接傳到對方",
                        "Using local input method\nClick to send raw keys to remote",
                    )
                };
                if self.controller_allow_control
                    && bar_icon(ui, Icon::Keyboard, bare, hint).clicked()
                {
                    self.use_bare_keys(!bare);
                }
                if let Some(err) = lock(&self.viewer.recording_error).take() {
                    self.notice = if en {
                        format!("Recording stopped: {err}")
                    } else {
                        format!("錄影中斷：{err}")
                    };
                }
                let recording = self.viewer.is_recording();
                let rec_hint = if recording {
                    tr(en, "停止螢幕錄影並儲存 MP4", "Stop recording and save MP4")
                } else {
                    tr(en, "開始螢幕錄影（儲存為 MP4）", "Start screen recording (MP4)")
                };
                if bar_icon(ui, Icon::Record, recording, rec_hint).clicked() {
                    if recording {
                        if let Some(res) = self.viewer.stop_recording() {
                            match res {
                                Ok(path) => {
                                    self.notice = if en {
                                        format!("Saved recording: {}", path.display())
                                    } else {
                                        format!("已儲存錄影：{}", path.display())
                                    }
                                }
                                Err(err) => {
                                    self.notice = if en {
                                        format!("Failed to save recording: {err:#}")
                                    } else {
                                        format!("儲存錄影失敗：{err:#}")
                                    }
                                }
                            }
                        }
                    } else {
                        let fallback = AppConfig::data_dir().ok();
                        match self.viewer.start_recording(fallback.as_deref()) {
                            Ok(path) => {
                                self.notice = if en {
                                    format!("Recording started: {}", path.display())
                                } else {
                                    format!("開始錄影：{}", path.display())
                                }
                            }
                            Err(err) => {
                                self.notice = if en {
                                    format!("Cannot start recording: {err:#}")
                                } else {
                                    format!("無法開始錄影：{err:#}")
                                }
                            }
                        }
                    }
                }
                let audio_on = !self.audio_muted;
                let audio_hint = if audio_on {
                    tr(en, "遠端音訊開啟中（按一下靜音）", "Remote audio on (click to mute)")
                } else {
                    tr(en, "遠端音訊已靜音（按一下開啟）", "Remote audio muted (click to unmute)")
                };
                if bar_icon(ui, Icon::Audio, audio_on, audio_hint).clicked() {
                    self.audio_muted = !self.audio_muted;
                    self.viewer.set_audio_muted(self.audio_muted);
                }
                if self.controller_allow_control {
                    if self.controller_about.as_ref().is_some_and(|about| about.privacy_mode) {
                        let hint = if self.privacy_pending.is_some() {
                            tr(en, "正在切換隱私模式…", "Switching privacy mode…")
                        } else if self.privacy_enabled {
                            tr(en, "隱私畫面已開啟，按一下關閉", "Privacy screen is on. Click to turn it off.")
                        } else {
                            tr(en, "開啟隱私畫面，隱藏被控端實體螢幕", "Show a privacy wallpaper on the host screen")
                        };
                        if bar_icon(ui, Icon::Privacy, self.privacy_enabled, hint).clicked()
                            && self.privacy_pending.is_none()
                        {
                            self.toggle_privacy();
                        }
                    }
                    let auto_lock = self.lock_remote_on_disconnect;
                    let auto_hint = if auto_lock {
                        tr(
                            en,
                            "已啟用：中斷連線後自動鎖定對方螢幕",
                            "Enabled: auto-lock remote screen on disconnect",
                        )
                    } else {
                        tr(
                            en,
                            "中斷連線後自動鎖定對方螢幕",
                            "Auto-lock remote screen on disconnect",
                        )
                    };
                    if bar_icon(ui, Icon::AutoLock, auto_lock, auto_hint).clicked() {
                        let next = !auto_lock;
                        self.lock_remote_on_disconnect = next;
                        self.send_controller_payload(
                            &remotedesk::protocol::SecurePayload::SetLockOnDisconnect(next),
                        );
                    }
                    if bar_icon(
                        ui,
                        Icon::LockNow,
                        false,
                        tr(en, "立即鎖定對方電腦螢幕", "Lock remote screen now"),
                    )
                    .clicked()
                    {
                        self.send_controller_payload(
                            &remotedesk::protocol::SecurePayload::LockScreen,
                        );
                    }
                }
            });
        });
    }

    /// In fullscreen the picture has all of the space. The bar comes when the
    /// pointer touches the upper edge, and at first to show that it is there.
    pub(crate) fn draw_floating_bar(&mut self, ctx: &egui::Context) {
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
    pub(crate) fn draw_traffic(&mut self, ui: &Ui, area: Rect) {
        let received = self.viewer.received.load(Ordering::Relaxed);
        self.traffic
            .update(received, crate::media::SENT.load(Ordering::Relaxed));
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

    pub(crate) fn draw_remote_screen(&mut self, ui: &mut Ui, ctx: &egui::Context) {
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
                ui.scope(|ui| {
                    // The IME target needs focus, but its insertion caret must not
                    // be painted over the remote desktop after every click.
                    ui.visuals_mut().text_cursor.stroke = egui::Stroke::NONE;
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
                if self.bare_keys {
                    // Nothing is composed here.
                    ui.output_mut(|output| output.ime = None);
                }
            });
    }

    /// What is being composed, as the other computer gets it only when it is
    /// finished.
    pub(crate) fn draw_composing(&self, ui: &Ui, spot: Pos2) {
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
        ui.painter()
            .galley(rect.min + vec2(10.0, 6.0), galley, white);
    }

    /// Video carries no pointer. While controlling, its shape follows the local
    /// mouse, which feels immediate on any connection.
    pub(crate) fn draw_remote_cursor(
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

    pub(crate) fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        self.fullscreen_since = on.then(std::time::Instant::now);
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }
}

/// A button of the session bar, in the next place.
pub(crate) fn bar_icon(ui: &mut Ui, icon: Icon, on: bool, hint: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(38.0, 30.0), Sense::hover());
    bar_button(ui, rect, icon, on, hint)
}

pub(crate) fn bar_button(
    ui: &mut Ui,
    rect: Rect,
    icon: Icon,
    on: bool,
    hint: &str,
) -> egui::Response {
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
    let color = if on { Color32::from_rgb(150, 185, 220) } else { Color32::from_gray(225) };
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
        Icon::Audio => {
            let box_rect = Rect::from_center_size(center - vec2(4.0, 0.0), vec2(5.0, 6.0));
            painter.rect_filled(box_rect, 1.0, color);
            let cone = [
                center + vec2(-2.0, -3.0),
                center + vec2(3.0, -6.0),
                center + vec2(3.0, 6.0),
                center + vec2(-2.0, 3.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                cone.to_vec(),
                color,
                Stroke::NONE,
            ));
            if on {
                painter.line_segment([center + vec2(6.0, -3.0), center + vec2(6.0, 3.0)], stroke);
                painter.line_segment([center + vec2(9.0, -5.0), center + vec2(9.0, 5.0)], stroke);
            } else {
                painter.line_segment(
                    [center + vec2(5.0, -4.0), center + vec2(10.0, 4.0)],
                    Stroke::new(1.8, DANGER),
                );
            }
        }
        Icon::Record => {
            let outer = 7.0;
            painter.circle_stroke(center, outer, stroke);
            let dot_color = if on { DANGER } else { color };
            painter.circle_filled(center, 4.0, dot_color);
        }
        Icon::AutoLock | Icon::LockNow => {
            let body = Rect::from_center_size(center + vec2(0.0, 2.5), vec2(12.0, 9.0));
            painter.rect_stroke(body, 2.0, stroke, egui::StrokeKind::Middle);
            let shackle = Rect::from_center_size(center - vec2(0.0, 4.0), vec2(7.0, 6.0));
            painter.rect_stroke(shackle, 3.5, stroke, egui::StrokeKind::Middle);
            if matches!(icon, Icon::AutoLock) {
                painter.circle_filled(center + vec2(0.0, 2.5), 1.8, color);
            }
        }
        Icon::Privacy => {
            let screen = Rect::from_center_size(center, vec2(17.0, 12.0));
            painter.rect_stroke(screen, 2.0, stroke, egui::StrokeKind::Middle);
            painter.line_segment([center + vec2(-8.0, 7.0), center + vec2(8.0, -7.0)], stroke);
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hint)
}

/// Like a stopwatch.
pub(crate) fn clock_time(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

pub(crate) fn bit_rate(bits: f64) -> String {
    if bits >= 1e6 {
        format!("{:.1} Mbps", bits / 1e6)
    } else {
        format!("{:.0} Kbps", bits / 1e3)
    }
}
