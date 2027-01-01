use crate::metrics::{DIVIDER_COLOR, DIVIDER_HEIGHT, DIVIDER_WIDTH};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};

pub(crate) fn rounded_rect_path(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
) -> Option<Path> {
    let r = radius.max(0.0).min(width / 2.0).min(height / 2.0);
    let k = 0.552_284_8 * r;
    let mut builder = PathBuilder::new();
    builder.move_to(x + r, y);
    builder.line_to(x + width - r, y);
    builder.cubic_to(x + width - r + k, y, x + width, y + r - k, x + width, y + r);
    builder.line_to(x + width, y + height - r);
    builder.cubic_to(
        x + width,
        y + height - r + k,
        x + width - r + k,
        y + height,
        x + width - r,
        y + height,
    );
    builder.line_to(x + r, y + height);
    builder.cubic_to(
        x + r - k,
        y + height,
        x,
        y + height - r + k,
        x,
        y + height - r,
    );
    builder.line_to(x, y + r);
    builder.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    builder.close();
    builder.finish()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_rounded(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    color: Color,
    scale: f32,
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let Some(path) = rounded_rect_path(x, y, width, height, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::from_scale(scale, scale),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_shadow(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    strength: f32,
    scale: f32,
) {
    let strength = strength.clamp(0.0, 1.0);
    if strength <= 0.0 {
        return;
    }
    for (grow, alpha, offset_y) in [(6.0, 10.0, 3.0), (3.0, 15.0, 2.0), (1.0, 18.0, 1.0)] {
        fill_rounded(
            pixmap,
            x - grow,
            y - grow + offset_y,
            width + grow * 2.0,
            height + grow * 2.0,
            radius + grow,
            Color::from_rgba8(0, 0, 0, (alpha * strength).round() as u8),
            scale,
        );
    }
}

pub(crate) fn draw_panel_frame(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    scale: f32,
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let w = (width - 1.0).max(1.0);
    let h = (height - 1.0).max(1.0);
    let Some(path) = rounded_rect_path(x + 0.5, y + 0.5, w, h, radius) else {
        return;
    };
    let transform = Transform::from_scale(scale, scale);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(21, 23, 29, 235));
    pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
    let mut border = Paint::default();
    border.set_color(Color::from_rgba8(255, 255, 255, 26));
    let stroke = Stroke {
        width: 1.0,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &border, &stroke, transform, None);
    if width > 3.0 && height > 3.0 {
        let Some(highlight) = rounded_rect_path(
            x + 1.5,
            y + 1.5,
            width - 3.0,
            height - 3.0,
            (radius - 1.0).max(0.0),
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(255, 255, 255, 12));
        let stroke = Stroke {
            width: 1.0,
            ..Default::default()
        };
        pixmap.stroke_path(&highlight, &paint, &stroke, transform, None);
    }
}

pub(crate) fn draw_top_fade(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    scale: f32,
) {
    if width <= 2.0 || height <= 2.0 {
        return;
    }
    let fade_height = 10.0_f32.min(height - 2.0);
    let Some(shader) = LinearGradient::new(
        Point::from_xy(x, y + 0.5),
        Point::from_xy(x, y + 0.5 + fade_height),
        vec![
            GradientStop::new(0.0, Color::from_rgba8(21, 23, 29, 248)),
            GradientStop::new(1.0, Color::from_rgba8(21, 23, 29, 0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return;
    };
    let Some(path) = rounded_rect_path(
        x + 0.5,
        y + 0.5,
        (width - 1.0).max(1.0),
        (height - 1.0).max(1.0),
        radius,
    ) else {
        return;
    };
    let paint = Paint {
        shader,
        ..Default::default()
    };
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::from_scale(scale, scale),
        None,
    );
}

pub(crate) fn draw_divider(
    pixmap: &mut Pixmap,
    center_x: f32,
    center_y: f32,
    alpha: f32,
    scale: f32,
) {
    fill_rounded(
        pixmap,
        center_x - DIVIDER_WIDTH / 2.0,
        center_y - DIVIDER_HEIGHT / 2.0,
        DIVIDER_WIDTH,
        DIVIDER_HEIGHT,
        DIVIDER_WIDTH / 2.0,
        Color::from_rgba8(
            DIVIDER_COLOR.0,
            DIVIDER_COLOR.1,
            DIVIDER_COLOR.2,
            (DIVIDER_COLOR.3 as f32 * alpha.clamp(0.0, 1.0)).round() as u8,
        ),
        scale,
    );
}
