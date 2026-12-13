//! The start page: this computer, the known ones, and those around.
use super::*;

impl OpenMyDeskApp {
    pub(crate) fn draw_address_bar(&mut self, ui: &mut Ui) {
        let en = self.en();
        bar(Panel::top("address"), SURFACE, 14).show(ui, |ui| {
            let idle = self.controller_client.is_none();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let field_width = (ui.available_width() - 2.0 * (120.0 + 8.0)).max(100.0);
                let field = ui.add_enabled(
                    idle,
                    input(
                        &mut self.controller_target,
                        tr(en, "輸入遠端電腦的 12 位裝置 ID", "Enter remote computer's 12-digit device ID"),
                    )
                    .font(egui::FontId::proportional(18.0))
                    .desired_width(field_width)
                    .min_size(vec2(field_width, 44.0)),
                );
                english_only(ui, &field);
                let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let size = vec2(120.0, 44.0);
                if idle {
                    if ui
                        .add(primary(tr(en, "連線", "Connect"), 120.0).min_size(size))
                        .clicked()
                        || submitted
                    {
                        self.connect();
                    }
                } else if ui
                    .add(danger(tr(en, "取消連線", "Cancel"), 120.0).min_size(size))
                    .clicked()
                {
                    self.stop_controller();
                }
                if ui
                    .add(secondary(tr(en, "加入清單", "Save"), 120.0).min_size(size))
                    .clicked()
                {
                    self.add_computer();
                }
            });
            if !self.connecting
                && self.controller_status != "尚未連線"
                && self.controller_status != "Not connected"
            {
                ui.label(RichText::new(&self.controller_status).color(MUTED));
            }
        });
    }

    pub(crate) fn draw_home(&mut self, ui: &mut Ui) {
        let en = self.en();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            dot(ui, self.host_color());
            ui.label(RichText::new(&self.config.display_name).size(25.0).strong());
            // A long message must not make the page wider than the window.
            if self.host_status != "在線（僅限區域網路）" {
                ui.add(egui::Label::new(RichText::new(&self.host_status).color(MUTED)).truncate());
            }
        });
        ui.add_space(16.0);
        let rect = equal_row(ui, 1, 162.0)[0];
        card_at(ui, rect, |ui| {
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new(tr(en, "這台電腦的 ID", "This computer's ID")).color(MUTED));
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
                        self.notice = tr(en, "已複製裝置 ID", "Copied device ID").to_owned();
                    }
                } else {
                    ui.painter().text(
                        line.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(en, "啟用遠端存取後會取得 ID", "Enable remote access to get an ID"),
                        egui::FontId::proportional(20.0),
                        MUTED,
                    );
                }
                self.host_toggle(ui, 168.0);
            });
        });
        ui.add_space(12.0);
        self.draw_tiles(ui);
        self.draw_found(ui);
        if let Some((text, can_ask)) = session::obstacle() {
            let label = if can_ask {
                tr(en, "開啟設定", "Open settings")
            } else {
                tr(en, "知道了", "Got it")
            };
            if !self.obstacle_seen && offer_row(ui, text, label, true) {
                if can_ask {
                    session::ask_permission();
                } else {
                    self.obstacle_seen = true;
                }
            }
        }
        if !AppConfig::is_portable() && !self.starts_at_login {
            let text = tr(
                en,
                "開機後自動執行，不用打開程式也能連到這台電腦",
                "Start at login so this computer stays reachable without opening the app",
            );
            if offer_row(ui, text, tr(en, "啟用", "Enable"), true) {
                self.change_start_at_login(true);
            }
        }
        if self.config.server_url.is_empty() {
            let text = tr(
                en,
                "目前只能連到同一個區域網路的電腦，填入伺服器網址就能跨網路連線",
                "Currently limited to the local network. Add a server URL to connect over the internet.",
            );
            if offer_row(ui, text, tr(en, "填入網址", "Set URL"), true) {
                self.page = Page::Settings;
                self.settings_tab = SettingsTab::Connection;
            }
        }
        // Declined before, or not answered yet.
        let known = self.take_over_known.load(Ordering::Relaxed);
        if cfg!(windows) && known && !self.can_take_over.load(Ordering::Relaxed) {
            let waiting = self.changing_take_over.is_some();
            let label = if waiting {
                tr(en, "請按「是」…", "Click Yes…")
            } else {
                tr(en, "授權", "Authorize")
            };
            let text = tr(
                en,
                "這台電腦用過 Windows 遠端桌面後也能連進來，需要授權一次",
                "Authorize once so this PC remains reachable after Windows Remote Desktop",
            );
            if offer_row(ui, text, label, !waiting) {
                self.change_take_over(true);
            }
        }
    }

    pub(crate) fn change_start_at_login(&mut self, enabled: bool) {
        if AppConfig::is_portable() {
            return;
        }
        let en = self.en();
        self.notice = match session::set_start_at_login(enabled) {
            Ok(()) if enabled => tr(en, "已啟用，下次登入會自動執行", "Enabled: will start at next login").to_owned(),
            Ok(()) => tr(en, "已停用開機自動執行", "Disabled start at login").to_owned(),
            Err(error) => {
                if en {
                    format!("Failed to update setting: {error:#}")
                } else {
                    format!("無法變更設定：{error:#}")
                }
            }
        };
        self.starts_at_login = session::starts_at_login();
    }

    pub(crate) fn host_toggle(&mut self, ui: &mut Ui, width: f32) {
        let en = self.en();
        if self.host_client.is_none() {
            if ui
                .add(secondary(tr(en, "啟用遠端存取", "Enable remote access"), width))
                .clicked()
            {
                self.start_host();
            }
        } else if ui
            .add(secondary(tr(en, "暫停遠端存取", "Pause remote access"), width))
            .clicked()
        {
            self.stop_host();
        }
    }

    /// Keeps the typed ID in the list, and asks for a name.
    pub(crate) fn add_computer(&mut self) {
        let en = self.en();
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
                self.controller_status = if en {
                    format!("Already in list: {name}")
                } else {
                    format!("已經在清單中：{name}")
                };
            }
            Ok((id, None)) => {
                self.computers.message.clear();
                self.computers.last_refresh = None;
                self.controller_status = tr(en, "已加入清單", "Added to list").to_owned();
                self.computers.renaming = Some(crate::Renaming {
                    id,
                    name: String::new(),
                    opened: false,
                });
            }
            Err(error) => self.controller_status = format!("{error:#}"),
        }
    }

    pub(crate) fn draw_tiles(&mut self, ui: &mut Ui) {
        let en = self.en();
        let mut computers = match self.computers.store.as_ref().map(|s| s.computers()) {
            Some(Ok(computers)) => computers,
            Some(Err(error)) => {
                ui.label(if en {
                    format!("Failed to load list: {error:#}")
                } else {
                    format!("無法讀取清單：{error:#}")
                });
                return;
            }
            None => return,
        };
        let empty = computers.is_empty();
        // Only worth the space in a long list.
        let search = computers.len() > 8;
        section_header(ui, tr(en, "我的電腦", "My computers"), |ui| {
            if search {
                ui.add(
                    input(&mut self.computers.search, tr(en, "搜尋名稱或 ID", "Search name or ID"))
                        .desired_width(240.0),
                );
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
                    tr(
                        en,
                        "連線過的電腦會自動出現在這裡，下次直接按「連線」即可。",
                        "Computers you connect to appear here automatically for one-click reconnect.",
                    )
                } else {
                    tr(en, "沒有符合的電腦", "No matching computers")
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

    pub(crate) fn draw_tile(&mut self, ui: &mut Ui, rect: Rect, computer: &Computer) {
        let en = self.en();
        let (offline, unknown) = (false, false);
        let (status, color, is_offline, is_unknown) = match self
            .computers
            .states
            .get(&computer.device_id)
            .filter(|s| s.checked.elapsed() < Duration::from_secs(25))
        {
            Some(s) if s.online && s.busy => (tr(en, "使用中", "Busy"), BUSY, offline, unknown),
            Some(s) if s.online => (tr(en, "在線", "Online"), ONLINE, offline, unknown),
            Some(_) => (tr(en, "離線", "Offline"), MUTED, true, unknown),
            None => (tr(en, "狀態未知", "Unknown"), MUTED, offline, true),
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
        if is_offline {
            let stroke = Stroke::new(2.0, DANGER);
            ui.painter().circle_stroke(badge.center(), 8.0, stroke);
            ui.painter().line_segment(
                [
                    badge.center() + vec2(-5.5, 5.5),
                    badge.center() + vec2(5.5, -5.5),
                ],
                stroke,
            );
        } else if is_unknown {
            ui.painter().text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::proportional(18.0),
                MUTED,
            );
        } else {
            ui.painter().circle_filled(badge.center(), 8.0, color);
        }
        ui.interact(badge, ui.scope_id().with("status"), Sense::hover())
            .on_hover_text(if en {
                format!("{status} (reported status; actual connection depends on network)")
            } else {
                format!("{status}（上線狀態，實際連線仍受網路影響）")
            });

        ui.horizontal(|ui| {
            ui.set_height(28.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(status).size(14.0).color(color))
                    .on_hover_text(if en {
                        format!("Last seen: {}", display_time(computer.last_seen.as_deref()))
                    } else {
                        format!("最後在線：{}", display_time(computer.last_seen.as_deref()))
                    });
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    // Without a name of its own it shows its ID.
                    let named = computer.name != computer.device_id;
                    let name = if named {
                        &computer.name
                    } else {
                        tr(en, "未命名", "Unnamed")
                    };
                    let name = RichText::new(name).font(bold(ui.ctx(), 19.0)).color(TEXT);
                    ui.add(egui::Label::new(name).truncate());
                });
            });
        });
        bottom_row(ui, |ui, width| {
            if ui
                .add_enabled(
                    self.controller_client.is_none(),
                    primary(tr(en, "連線", "Connect"), width),
                )
                .clicked()
            {
                self.controller_target = computer.device_id.clone();
                self.page = Page::Control;
                self.connect();
            }
            egui::containers::menu::MenuButton::from_button(secondary(
                tr(en, "更多", "More"),
                width,
            ))
            .ui(ui, |ui| {
                ui.set_min_width(120.0);
                if ui.button(tr(en, "編輯名稱", "Rename")).clicked() {
                    // Without a name of its own it shows its ID.
                    let named = computer.name != computer.device_id;
                    self.computers.renaming = Some(crate::Renaming {
                        id: computer.device_id.clone(),
                        name: named.then(|| computer.name.clone()).unwrap_or_default(),
                        opened: false,
                    });
                }
                if ui.button(tr(en, "電腦配備", "System specs")).clicked() {
                    self.show_specs(&computer.device_id);
                }
                if ui.button(tr(en, "複製 ID", "Copy ID")).clicked() {
                    ui.ctx().copy_text(computer.device_id.clone());
                }
                if computer.has_password
                    && ui.button(tr(en, "忘記密碼", "Forget password")).clicked()
                {
                    if let Some(store) = &self.computers.store
                        && let Err(error) = store.set_password(&computer.device_id, None)
                    {
                        self.computers.message = format!("{error:#}");
                    }
                }
                if ui.button(tr(en, "移出清單", "Remove")).clicked() {
                    if let Some(store) = &self.computers.store {
                        if let Err(error) = store.forget(&computer.device_id) {
                            self.computers.message = format!("{error:#}");
                        }
                    }
                    self.computers.states.remove(&computer.device_id);
                    self.computers.thumbnails.remove(&computer.device_id);
                }
            });
        });
    }

    /// Whoever runs this app in the same local network.
    pub(crate) fn draw_found(&mut self, ui: &mut Ui) {
        let en = self.en();
        self.search_nearby();
        ui.add_space(12.0);
        section_header(ui, tr(en, "已發現的電腦", "Discovered on LAN"), |ui| {
            // It goes on by itself, which need not be seen all the time.
            let searching = self.computers.searching.is_some() && self.computers.found.is_empty();
            let label = if searching {
                tr(en, "搜尋中…", "Searching…")
            } else {
                tr(en, "重新搜尋", "Refresh")
            };
            if ui
                .add_enabled(!searching, secondary(label, 104.0))
                .clicked()
            {
                self.computers.searched = None;
            }
        });
        if self.computers.found.is_empty() {
            let rect = equal_row(ui, 1, 72.0)[0];
            paint_card(ui, rect);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                tr(
                    en,
                    "同一個區域網路中，開著 Open-MyDesk 的電腦會自動出現在這裡。",
                    "Computers running Open-MyDesk on the same local network appear here automatically.",
                ),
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

    pub(crate) fn draw_found_card(&mut self, ui: &mut Ui, rect: Rect, found: &lan::Found) {
        let en = self.en();
        let idle = self.controller_client.is_none();
        let card = ui
            .interact(
                rect,
                ui.scope_id().with(("found", &found.id)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tr(en, "按一下就連線", "Click to connect"));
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
        let name = if found.name.is_empty() {
            tr(en, "未命名", "Unnamed")
        } else {
            &found.name
        };
        let line = |text: &str, font: egui::FontId, width: f32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, white);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            painter.layout_job(job)
        };
        let title = line(name, bold(ui.ctx(), 17.0), rect.width() - 62.0);
        painter.galley(rect.min + vec2(34.0, 12.0), title, white);
        let state = if found.busy {
            tr(en, "使用中", "Busy")
        } else {
            tr(en, "可連線", "Available")
        };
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
        painter.text(
            at,
            egui::Align2::LEFT_BOTTOM,
            id,
            bold(ui.ctx(), 16.0),
            white,
        );

        let more = Rect::from_center_size(rect.right_top() + vec2(-19.0, 23.0), vec2(28.0, 30.0));
        for y in [-5.5, 0.0, 5.5] {
            painter.circle_filled(more.center() + vec2(0.0, y), 1.8, white);
        }
        let mut corner = ui.new_child(UiBuilder::new().id_salt(&found.id).max_rect(more));
        let button = Button::new("").frame(false).min_size(more.size());
        let (_, menu) =
            egui::containers::menu::MenuButton::from_button(button).ui(&mut corner, |ui| {
                ui.set_min_width(120.0);
                let connect = ui
                    .add_enabled(idle, Button::new(tr(en, "連線", "Connect")))
                    .clicked();
                if ui.button(tr(en, "加入清單", "Save")).clicked() {
                    self.controller_target = found.id.clone();
                    self.add_computer();
                    // It said its name, which is a good one to start from.
                    if let Some(renaming) = &mut self.computers.renaming {
                        renaming.name.clone_from(&found.name);
                    }
                }
                if ui.button(tr(en, "複製 ID", "Copy ID")).clicked() {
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
}

/// Something that is still to be switched on. Returns whether it was clicked.
pub(crate) fn offer_row(ui: &mut Ui, text: &str, button: &str, enabled: bool) -> bool {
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

/// Equal-width slots for two buttons, pinned to the bottom edge of a card.
pub(crate) fn bottom_row(ui: &mut Ui, contents: impl FnOnce(&mut Ui, f32)) {
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let width = (ui.available_width() - 8.0) / 2.0;
            contents(ui, width);
        });
    });
}
