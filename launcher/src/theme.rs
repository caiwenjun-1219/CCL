//! 配色与排版。刻意压得很低：只有一档强调色，其余全是灰阶，
//! 避免出现「渐变 + 发光 + 大标题」那种一眼假的界面。

use egui::{Color32, CornerRadius, FontFamily, FontId, TextStyle};

pub const BG: Color32 = Color32::from_rgb(11, 13, 16);
pub const BG_LIFT: Color32 = Color32::from_rgb(17, 20, 25);

/// 强调色：偏灰的青，不抢眼。
pub const ACCENT: Color32 = Color32::from_rgb(122, 205, 190);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(74, 128, 120);
pub const WARN: Color32 = Color32::from_rgb(214, 158, 104);

pub const TEXT: Color32 = Color32::from_rgb(232, 236, 238);
pub const TEXT_DIM: Color32 = Color32::from_rgb(148, 156, 163);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(128, 136, 144);

pub const RADIUS_LG: u8 = 18;
pub const RADIUS_MD: u8 = 12;
pub const RADIUS_SM: u8 = 8;

pub fn lg() -> CornerRadius {
    CornerRadius::same(RADIUS_LG)
}
pub fn md() -> CornerRadius {
    CornerRadius::same(RADIUS_MD)
}
pub fn sm() -> CornerRadius {
    CornerRadius::same(RADIUS_SM)
}

/// 半透明白，`a` 是 0..1 的透明度。
pub fn white(a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

pub fn black(a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// 给颜色乘一个透明度。
pub fn fade(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// 线性插值，用来做缓慢呼吸的高光。
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgba_unmultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        lerp(a.a(), b.a()),
    )
}

/// 加载系统字体：英文用 Segoe UI，中文用等线。
/// 不用内置的 Noto/Ubuntu，那个组合一眼就能看出是 egui 默认皮肤。
pub fn install_fonts(ctx: &egui::Context) {
    use std::sync::Arc;

    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        ("deng", r"C:\Windows\Fonts\Deng.ttf"),
        ("segoe", r"C:\Windows\Fonts\segoeui.ttf"),
    ];
    for (name, path) in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, name.to_owned());
        }
    }
    // 等宽字体也用等线，代码/坐标看起来更整齐
    if fonts.font_data.contains_key("deng") {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "deng".to_owned());
    }
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::proportional(26.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Small, FontId::proportional(12.0)),
        ]
        .into();
        style.visuals.override_text_color = Some(TEXT);
        style.visuals.extreme_bg_color = Color32::TRANSPARENT;
        style.visuals.widgets.noninteractive.bg_stroke = egui::Stroke::NONE;
        style.visuals.selection.bg_fill = fade(ACCENT, 0.28);
        style.visuals.selection.stroke = egui::Stroke::new(1.0, ACCENT);
    });
}
