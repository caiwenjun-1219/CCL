//! 液态玻璃的绘制原语。
//!
//! 没有真实的后台模糊（egui 拿不到已绘制的像素），所以用「低透明度底 +
//! 边缘高光 + 内部光斑 + 极轻噪点」去模拟折射质感。关键是克制：
//! 玻璃只在有内容的地方出现，其余留给背景。

use egui::epaint::Mesh;
use egui::{Color32, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::theme;

/// 铺满窗口的背景。
///
/// `tex` 存在时按 cover 方式裁切（等比放大到铺满，溢出部分裁掉），永远不会
/// 出现黑边；`parallax` 是 -1..1 的鼠标偏移，用来做一点点纵深。
pub fn backdrop(
    painter: &egui::Painter,
    rect: Rect,
    tex: Option<&egui::TextureHandle>,
    parallax: Vec2,
    t: f64,
) {
    match tex {
        Some(tex) => {
            let size = tex.size_vec2();
            let img_aspect = size.x / size.y;
            let win_aspect = rect.width() / rect.height();
            // 只取图片中间能填满窗口的那一块
            let uv = if win_aspect > img_aspect {
                let vis = img_aspect / win_aspect;
                let k = (1.0 - vis) * 0.5;
                Rect::from_min_max(Pos2::new(0.0, k), Pos2::new(1.0, 1.0 - k))
            } else {
                let vis = win_aspect / img_aspect;
                let k = (1.0 - vis) * 0.5;
                Rect::from_min_max(Pos2::new(k, 0.0), Pos2::new(1.0 - k, 1.0))
            };
            // 先放大一圈再平移，视差不会把边缘露出来
            let dest = rect
                .expand(16.0)
                .translate(Vec2::new(parallax.x * 7.0, parallax.y * 5.0));
            painter.image(tex.id(), dest, uv, Color32::WHITE);
        }
        None => procedural(painter, rect, t),
    }

    // 整体压暗：照片是背景，不是主角
    painter.rect_filled(rect, 0.0, theme::black(0.22));

    scrims(painter, rect);
}

/// 没有背景图时的兜底：压暗的底 + 三团几乎看不出来的光。
fn procedural(painter: &egui::Painter, rect: Rect, t: f64) {
    painter.rect_filled(rect, 0.0, theme::BG);

    let w = rect.width();
    let h = rect.height();
    let drift = |phase: f64| -> Vec2 {
        Vec2::new(
            (t * 0.045 + phase).sin() as f32 * w * 0.06,
            (t * 0.037 + phase * 1.7).cos() as f32 * h * 0.05,
        )
    };

    let cool = Pos2::new(rect.left() + w * 0.22, rect.top() + h * 0.18) + drift(0.0);
    glow(painter, cool, w * 0.52, Color32::from_rgb(44, 96, 92), 0.85);

    let warm = Pos2::new(rect.left() + w * 0.82, rect.top() + h * 0.80) + drift(2.1);
    glow(painter, warm, w * 0.46, Color32::from_rgb(86, 66, 48), 0.60);

    let deep = Pos2::new(rect.left() + w * 0.66, rect.top() + h * 0.14) + drift(4.3);
    glow(painter, deep, w * 0.40, Color32::from_rgb(34, 48, 86), 0.75);
}

/// 压暗层：保证文字在任何背景上都读得清，同时把注意力收到左边。
fn scrims(painter: &egui::Painter, rect: Rect) {
    // 左侧（导航栏 + 主内容）压得更暗
    hgrad(
        painter,
        Rect::from_min_max(
            rect.left_top(),
            Pos2::new(rect.left() + rect.width() * 0.70, rect.bottom()),
        ),
        theme::black(0.80),
        theme::black(0.0),
    );
    // 顶部
    vgrad(
        painter,
        Rect::from_min_max(
            rect.left_top(),
            Pos2::new(rect.right(), rect.top() + rect.height() * 0.22),
        ),
        theme::black(0.42),
        theme::black(0.0),
    );
    // 底部
    vgrad(
        painter,
        Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - rect.height() * 0.34),
            rect.right_bottom(),
        ),
        theme::black(0.0),
        theme::black(0.46),
    );
    // 右边缘轻收一点，避免画面被窗口边缘切断
    hgrad(
        painter,
        Rect::from_min_max(
            Pos2::new(rect.right() - rect.width() * 0.16, rect.top()),
            rect.right_bottom(),
        ),
        theme::black(0.0),
        theme::black(0.46),
    );
}

/// 横向渐变（左 → 右）。
pub fn hgrad(painter: &egui::Painter, rect: Rect, left: Color32, right: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(rect.left_top(), left);
    m.colored_vertex(rect.right_top(), right);
    m.colored_vertex(rect.right_bottom(), right);
    m.colored_vertex(rect.left_bottom(), left);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    painter.add(m);
}

/// 纵向渐变（上 → 下）。
pub fn vgrad(painter: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(rect.left_top(), top);
    m.colored_vertex(rect.right_top(), top);
    m.colored_vertex(rect.right_bottom(), bottom);
    m.colored_vertex(rect.left_bottom(), bottom);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    painter.add(m);
}

/// 一团径向柔光。用扇形网格做，中心不透明、边缘全透明。
pub fn glow(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32, strength: f32) {
    const SEG: usize = 40;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, theme::fade(color, strength));
    for i in 0..=SEG {
        let a = i as f32 / SEG as f32 * std::f32::consts::TAU;
        let p = center + Vec2::new(a.cos(), a.sin()) * radius;
        mesh.colored_vertex(p, theme::fade(color, 0.0));
        if i > 0 {
            mesh.add_triangle(0, i as u32, i as u32 + 1);
        }
    }
    painter.add(mesh);
}

/// 玻璃面板。`cursor` 用来做跟随鼠标的内部光斑（传 None 就没有）。
pub fn glass(painter: &egui::Painter, rect: Rect, radius: u8, cursor: Option<Pos2>) {
    // 外阴影：几层逐渐扩散的圆角矩形，透明度递减
    for i in 0..8 {
        let grow = i as f32 * 2.6;
        let a = 0.050 * (1.0 - i as f32 / 8.0);
        let r = rect.expand(grow).translate(Vec2::new(0.0, 4.0 + grow * 0.5));
        painter.rect_filled(
            r,
            egui::CornerRadius::same(radius.saturating_add(i as u8 * 2)),
            theme::black(a),
        );
    }

    // 主体：先压一层深底保证可读性，再叠一层偏冷白做出玻璃的厚度
    painter.rect_filled(rect, egui::CornerRadius::same(radius), theme::black(0.58));
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(radius),
        Color32::from_rgba_unmultiplied(226, 236, 240, 16),
    );

    // 顶部内高光（从上往下衰减）
    let top = Rect::from_min_max(
        rect.min,
        Pos2::new(rect.right(), rect.min.y + rect.height() * 0.6),
    );
    vgrad(painter, top, theme::white(0.075), theme::white(0.0));

    // 鼠标处的一团柔光，玻璃「被摸到」的感觉
    if let Some(c) = cursor {
        if rect.contains(c) {
            glow(
                painter,
                c,
                rect.width().min(rect.height()) * 0.6,
                Color32::WHITE,
                0.045,
            );
        }
    }

    // 描边：整体一圈很淡，顶部再补一段流动的高光
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(radius),
        Stroke::new(1.0, theme::white(0.14)),
        StrokeKind::Inside,
    );
    // 底边一点点冷色反光，模拟环境色渗透
    painter.line_segment(
        [
            Pos2::new(rect.left() + radius as f32, rect.bottom() - 0.5),
            Pos2::new(rect.right() - radius as f32, rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(140, 210, 200, 26)),
    );
    liquid_edge(painter, rect, radius);
}

/// 顶边一段缓慢移动的高光，让玻璃看起来是湿的。
fn liquid_edge(painter: &egui::Painter, rect: Rect, radius: u8) {
    let inset = radius as f32;
    let left = rect.left() + inset;
    let right = rect.right() - inset;
    if right <= left {
        return;
    }
    let y = rect.top() + 0.75;
    let mid = (left + right) * 0.5;
    let half = (right - left) * 0.28;

    let mut mesh = Mesh::default();
    let pts = [
        (left, 0.0f32),
        (mid - half, 0.10),
        (mid, 0.30),
        (mid + half, 0.10),
        (right, 0.0),
    ];
    for (x, a) in pts {
        mesh.colored_vertex(Pos2::new(x, y - 0.5), theme::white(a * 0.5));
        mesh.colored_vertex(Pos2::new(x, y + 0.5), theme::white(a));
    }
    for i in 0..pts.len() as u32 - 1 {
        let b = i * 2;
        mesh.add_triangle(b, b + 1, b + 2);
        mesh.add_triangle(b + 1, b + 2, b + 3);
    }
    painter.add(mesh);
}

/// 细噪点。密度按面积算，屏幕级别的颗粒感，压掉「纯色渐变」的塑料味。
pub fn grain(painter: &egui::Painter, rect: Rect, seed: u32, count: usize) {
    let mut state = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state as f32) / (u32::MAX as f32)
    };
    for _ in 0..count {
        let x = rect.left() + next() * rect.width();
        let y = rect.top() + next() * rect.height();
        let a = 0.010 + next() * 0.020;
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(x, y), Vec2::splat(1.0)),
            0.0,
            theme::white(a),
        );
    }
}

/// 一条细分隔线。
pub fn hairline(painter: &egui::Painter, from: Pos2, to: Pos2) {
    painter.line_segment([from, to], Stroke::new(1.0, theme::white(0.07)));
}

/// 圆角矩形内嵌一层更暗的底，用来做输入框、列表行。
pub fn well(painter: &egui::Painter, rect: Rect, radius: u8, active: bool) {
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(radius),
        theme::black(if active { 0.30 } else { 0.20 }),
    );
    // 顶部一道内阴影、底部一道反光，做出「凹进去」的感觉
    let r = radius as f32;
    painter.line_segment(
        [
            Pos2::new(rect.left() + r, rect.top() + 0.5),
            Pos2::new(rect.right() - r, rect.top() + 0.5),
        ],
        Stroke::new(1.0, theme::black(0.45)),
    );
    painter.line_segment(
        [
            Pos2::new(rect.left() + r, rect.bottom() - 0.5),
            Pos2::new(rect.right() - r, rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::white(0.05)),
    );
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(radius),
        Stroke::new(
            1.0,
            if active {
                theme::fade(theme::ACCENT, 0.45)
            } else {
                theme::white(0.06)
            },
        ),
        StrokeKind::Inside,
    );
}

/// 玻璃上的一层斜向反光，很淡，只是让表面不平。
pub fn sheen(painter: &egui::Painter, rect: Rect) {
    let inner = rect.shrink(1.0);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(inner.left_top(), theme::white(0.030));
    mesh.colored_vertex(inner.right_top(), theme::white(0.010));
    mesh.colored_vertex(inner.right_bottom(), theme::white(0.0));
    mesh.colored_vertex(inner.left_bottom(), theme::white(0.012));
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}
