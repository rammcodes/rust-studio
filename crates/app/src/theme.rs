use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Response,
    RichText, Stroke, TextStyle, Ui, Vec2,
};

pub const BG: Color32 = Color32::from_rgb(17, 18, 21);
pub const PANEL: Color32 = Color32::from_rgb(25, 26, 30);
pub const RAISED: Color32 = Color32::from_rgb(38, 40, 46);
pub const LINE: Color32 = Color32::from_rgb(45, 47, 54);
pub const TEXT: Color32 = Color32::from_rgb(232, 233, 237);
pub const DIM: Color32 = Color32::from_rgb(150, 153, 163);
pub const ACCENT: Color32 = Color32::from_rgb(92, 124, 250);
pub const RECORD: Color32 = Color32::from_rgb(235, 74, 74);
pub const CLIP: Color32 = Color32::from_rgb(196, 137, 54);
pub const ZOOM: Color32 = Color32::from_rgb(92, 104, 224);

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let regular = FontData::from_static(include_bytes!("../assets/Inter-Regular.otf"));
    let bold = FontData::from_static(include_bytes!("../assets/Inter-SemiBold.otf"));
    fonts.font_data.insert("inter".into(), Arc::new(regular));
    fonts
        .font_data
        .insert("inter-semibold".into(), Arc::new(bold));
    // The built-in fonts stay as a fallback for symbols and icons.
    let mut fallback = fonts.families[&FontFamily::Proportional].clone();
    fallback.insert(0, "inter-semibold".into());
    fonts.families.insert(semibold(), fallback);
    fonts
        .families
        .get_mut(&FontFamily::Proportional)
        .unwrap()
        .insert(0, "inter".into());
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(12.0));
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::new(22.0, semibold()));
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 7.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.slider_width = 150.0;
        style.spacing.window_margin = Margin::same(22);
        style.interaction.selectable_labels = false;
        let v = &mut style.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(10);
        v.extreme_bg_color = Color32::from_rgb(13, 14, 16);
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.slider_trailing_fill = true;
        v.override_text_color = Some(TEXT);
        let w = &mut v.widgets;
        for (state, fill) in [
            (&mut w.inactive, RAISED),
            (&mut w.hovered, Color32::from_rgb(50, 53, 61)),
            (&mut w.active, Color32::from_rgb(60, 63, 72)),
            (&mut w.open, Color32::from_rgb(50, 53, 61)),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.corner_radius = CornerRadius::same(8);
            state.expansion = 0.0;
        }
        // Checkboxes and slider rails need to stand out from the panel.
        w.inactive.bg_fill = Color32::from_rgb(62, 65, 75);
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    });
}

pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).family(semibold())
}

pub fn dim(text: impl Into<String>) -> RichText {
    RichText::new(text).color(DIM)
}

/// The one main action on a screen.
pub fn primary(ui: &mut Ui, text: &str, fill: Color32, size: Vec2) -> Response {
    let label = strong(text).color(Color32::WHITE).size(15.0);
    ui.add_sized(size, egui::Button::new(label).fill(fill).corner_radius(9))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Play,
    Pause,
    Split,
    Delete,
    Undo,
    Redo,
    Back,
}

/// A button with an icon, and optionally a word next to it. `name` is always
/// given so that screen readers can announce icon-only buttons.
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    name: &str,
    show_name: bool,
    enabled: bool,
) -> Response {
    const ICON: f32 = 17.0;
    const GAP: f32 = 7.0;
    ui.add_enabled_ui(enabled, |ui| {
        let font = TextStyle::Button.resolve(ui.style());
        let text = ui.painter().layout_no_wrap(name.to_owned(), font, TEXT);
        let words = if show_name { GAP + text.size().x } else { 0.0 };
        let pad = if show_name { 11.0 } else { 10.0 };
        let size = Vec2::new(ICON + words + 2.0 * pad, 32.0);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
        let look = ui.style().interact(&response);
        let p = ui.painter();
        p.rect_filled(rect, look.corner_radius, look.weak_bg_fill);
        let corner = rect.left_center() + Vec2::new(pad, -ICON / 2.0);
        let area = egui::Rect::from_min_size(corner, Vec2::splat(ICON));
        draw_icon(p, area, icon);
        if show_name {
            let at = egui::pos2(area.right() + GAP, rect.center().y - text.size().y / 2.0);
            p.galley(at, text, TEXT);
        }
        response
    })
    .inner
}

/// Icons are drawn as shapes, so they are sharp at any display scale.
fn draw_icon(p: &egui::Painter, area: egui::Rect, icon: Icon) {
    // Designed on a 24 x 24 grid.
    let k = area.width() / 24.0;
    let at = |x: f32, y: f32| area.min + Vec2::new(x, y) * k;
    let stroke = Stroke::new(2.2 * k, TEXT);
    let line = |points: &[(f32, f32)]| {
        p.line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke);
        // Round ends.
        for &(x, y) in [points.first(), points.last()].into_iter().flatten() {
            p.circle_filled(at(x, y), stroke.width / 2.0, TEXT);
        }
    };
    match icon {
        Icon::Play => {
            let points = vec![at(7.0, 4.0), at(20.0, 12.0), at(7.0, 20.0)];
            // The outline softens the corners.
            p.add(egui::Shape::convex_polygon(points, TEXT, stroke));
        }
        Icon::Pause => {
            for x in [5.0, 14.0] {
                let bar = egui::Rect::from_min_max(at(x, 3.5), at(x + 5.0, 20.5));
                p.rect_filled(bar, CornerRadius::same(1), TEXT);
            }
        }
        Icon::Split => {
            line(&[(12.0, 2.5), (12.0, 21.5)]);
            line(&[(8.0, 6.0), (3.0, 6.0), (3.0, 18.0), (8.0, 18.0)]);
            line(&[(16.0, 6.0), (21.0, 6.0), (21.0, 18.0), (16.0, 18.0)]);
        }
        Icon::Delete => {
            line(&[(3.5, 6.5), (20.5, 6.5)]);
            line(&[(9.0, 6.5), (9.0, 3.0), (15.0, 3.0), (15.0, 6.5)]);
            line(&[(5.5, 6.5), (6.5, 21.0), (17.5, 21.0), (18.5, 6.5)]);
            line(&[(10.0, 11.0), (10.0, 16.5)]);
            line(&[(14.0, 11.0), (14.0, 16.5)]);
        }
        Icon::Undo | Icon::Redo => {
            let flip = |x: f32| if icon == Icon::Redo { 24.0 - x } else { x };
            line(&[(flip(9.0), 14.0), (flip(4.0), 9.0), (flip(9.0), 4.0)]);
            let mut path = vec![(flip(4.0), 9.0)];
            path.extend((0..=16).map(|i| {
                let a = i as f32 / 16.0 * std::f32::consts::PI;
                (flip(14.5 + 5.5 * a.sin()), 14.5 - 5.5 * a.cos())
            }));
            path.push((flip(11.0), 20.0));
            line(&path);
        }
        Icon::Back => line(&[(15.0, 5.0), (8.0, 12.0), (15.0, 19.0)]),
    }
}

pub fn dialog(ctx: &egui::Context, name: &str) -> egui::Modal {
    let frame = egui::Frame::window(&ctx.global_style()).inner_margin(24);
    egui::Modal::new(egui::Id::unique(name)).frame(frame)
}

/// `1:05.3`
pub fn clock(t: f64) -> String {
    let tenths = (t.max(0.0) * 10.0).floor() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}
