//! Pieces that the pages are made of.
use super::*;

pub(crate) fn bar(panel: Panel, fill: Color32, vertical: i8) -> Panel {
    panel.resizable(false).frame(
        Frame::new()
            .fill(fill)
            .inner_margin(Margin::symmetric(PAGE_MARGIN, vertical)),
    )
}

pub(crate) fn card() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(8)
        .shadow(SHADOW)
        .inner_margin(20.0)
}

pub(crate) fn paint_card(ui: &Ui, rect: Rect) {
    ui.painter()
        .add(SHADOW.as_shape(rect, CornerRadius::same(8)));
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        SURFACE,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
}

pub(crate) fn card_at(ui: &mut Ui, rect: Rect, contents: impl FnOnce(&mut Ui)) {
    paint_card(ui, rect);
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink(20.0))
            .layout(Layout::top_down(Align::Min)),
    );
    child.spacing_mut().item_spacing.y = 4.0;
    contents(&mut child);
}

/// Reserves one row and divides it into `count` rectangles of identical size.
pub(crate) fn equal_row(ui: &mut Ui, count: usize, height: f32) -> Vec<Rect> {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let width = (row.width() - GAP * (count - 1) as f32) / count as f32;
    (0..count)
        .map(|i| {
            Rect::from_min_size(
                row.min + vec2(i as f32 * (width + GAP), 0.0),
                vec2(width, height),
            )
        })
        .collect()
}

pub(crate) fn section_header(ui: &mut Ui, title: &str, actions: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_height(CONTROL_HEIGHT);
        ui.label(RichText::new(title).size(19.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            actions(ui);
        });
    });
}

/// The colors are those of the corners: top left, top right, and the bottom.
pub(crate) fn gradient(rect: Rect, colors: [Color32; 4]) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    ];
    for (corner, color) in corners.into_iter().zip(colors) {
        mesh.colored_vertex(corner, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    mesh
}

pub(crate) fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(MUTED));
}

pub(crate) fn input<'a>(text: &'a mut String, hint: &'static str) -> TextEdit<'a> {
    TextEdit::singleline(text)
        .hint_text(RichText::new(hint).color(MUTED))
        .margin(Margin::symmetric(12, 4))
        .align(egui::Align2::LEFT_CENTER)
        .min_size(vec2(0.0, CONTROL_HEIGHT))
}

/// For IDs and passwords: switches Chinese input off while the field is in use,
/// so that keys type what is printed on them.
pub(crate) fn english_only(ui: &Ui, field: &egui::Response) {
    if field.has_focus() {
        ui.output_mut(|output| output.ime = None);
    }
}

pub(crate) fn filled(label: &str, width: f32, fill: Color32) -> Button<'_> {
    let color = if fill == DANGER { Color32::WHITE } else { TEXT };
    centered(RichText::new(label).color(color))
        .fill(fill)
        .stroke(Stroke::new(
            1.0,
            if fill == DANGER {
                DANGER
            } else {
                Color32::from_rgb(79, 106, 28)
            },
        ))
        .min_size(vec2(width, CONTROL_HEIGHT))
}

pub(crate) fn primary(label: &str, width: f32) -> Button<'_> {
    filled(label, width, ACCENT)
}

pub(crate) fn danger(label: &str, width: f32) -> Button<'_> {
    filled(label, width, DANGER)
}

pub(crate) fn secondary(label: &str, width: f32) -> Button<'_> {
    centered(RichText::new(label)).min_size(vec2(width, CONTROL_HEIGHT))
}

/// Buttons wider than their label would otherwise align it to the left.
pub(crate) fn centered<'a>(label: RichText) -> Button<'a> {
    Button::new((egui::Atom::grow(), label, egui::Atom::grow()))
}

pub(crate) fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

pub(crate) fn logo(ui: &mut Ui, size: f32) {
    let picture = include_bytes!("../../../assets/open-mydesk-icon.png");
    let texture = embedded(ui, "open-mydesk-brand", picture);
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    show_embedded(ui, &texture, rect);
}

/// The name in its own letters.
pub(crate) fn wordmark(ui: &mut Ui, width: f32) {
    let picture = include_bytes!("../../../assets/open-mydesk-wordmark.png");
    let texture = embedded(ui, "open-mydesk-wordmark", picture);
    let shape = texture.size_vec2();
    let size = vec2(width, width * shape.y / shape.x);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Open-MyDesk"));
    show_embedded(ui, &texture, rect);
}

pub(crate) fn embedded(ui: &Ui, name: &'static str, picture: &[u8]) -> egui::TextureHandle {
    let id = egui::Id::unique(name);
    let cached: Option<egui::TextureHandle> = ui.ctx().data_mut(|data| data.get_temp(id));
    cached.unwrap_or_else(|| {
        let image = image::load_from_memory(picture)
            .expect("embedded brand image")
            .into_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
        // The picture is far larger than it is shown.
        let options =
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
        let texture = ui.ctx().load_texture(name, image, options);
        ui.ctx()
            .data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    })
}

pub(crate) fn show_embedded(ui: &Ui, texture: &egui::TextureHandle, rect: Rect) {
    ui.painter().image(
        texture.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Thicker letters, which `RichText::strong` does not give.
pub(crate) fn bold(ctx: &egui::Context, size: f32) -> egui::FontId {
    let family = egui::FontFamily::Name(BOLD.into());
    if ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)) {
        egui::FontId::new(size, family)
    } else {
        egui::FontId::proportional(size)
    }
}

/// Two sheets of paper.
pub(crate) fn copy_button(ui: &mut Ui, rect: Rect) -> egui::Response {
    let copy_label = remotedesk::i18n::tr("複製 ID", "Copy ID");
    let response = ui
        .interact(rect, ui.scope_id().with("copy-id"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(copy_label);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, copy_label));
    let fill = if response.hovered() || response.has_focus() {
        HOVER
    } else {
        SURFACE
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 6.0, fill);
    let stroke = Stroke::new(1.8, TEXT);
    let sheet = |offset| Rect::from_center_size(rect.center() + offset, vec2(12.0, 14.0));
    for offset in [vec2(2.5, -2.5), vec2(-2.5, 2.5)] {
        painter.rect(sheet(offset), 2.5, fill, stroke, egui::StrokeKind::Middle);
    }
    response
}

pub(crate) fn monitor_icon(painter: &egui::Painter, center: egui::Pos2, color: Color32) {
    let stroke = Stroke::new(2.0, color);
    let screen = Rect::from_center_size(center - vec2(0.0, 4.0), vec2(46.0, 30.0));
    let foot = screen.bottom() + 7.0;
    painter.rect_stroke(screen, 3.0, stroke, egui::StrokeKind::Middle);
    painter.vline(center.x, screen.bottom()..=foot, stroke);
    painter.hline(center.x - 10.0..=center.x + 10.0, foot, stroke);
}

pub(crate) fn group_id(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    chars
        .chunks(4)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn display_time(value: Option<&str>) -> String {
    value
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%Y/%m/%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| remotedesk::i18n::tr("未知", "Unknown").into())
}
