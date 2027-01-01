use fontdue::{Font, FontSettings};
use tiny_skia::Pixmap;

pub(crate) const FONT_BYTES: &[u8] = include_bytes!("../../../sttpipe/assets/Inter-SemiBold.ttf");
pub(crate) const FONT_REGULAR_BYTES: &[u8] =
    include_bytes!("../../../sttpipe/assets/Inter-Regular.ttf");

pub struct OverlayFonts {
    pub ui: Font,
    pub draft: Font,
}

impl OverlayFonts {
    pub fn load() -> Result<Self, String> {
        let ui = Font::from_bytes(FONT_BYTES, FontSettings::default())
            .map_err(|error| format!("failed to load embedded overlay font: {error}"))?;
        let draft = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default())
            .map_err(|error| format!("failed to load embedded draft font: {error}"))?;
        Ok(Self { ui, draft })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: (u8, u8, u8),
    alpha: f32,
    scale: f32,
) {
    draw_text_clipped(
        pixmap, font, text, x, baseline, px, color, alpha, scale, None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text_clipped(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: (u8, u8, u8),
    alpha: f32,
    scale: f32,
    clip: Option<(f32, f32, f32, f32)>,
) {
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let clip = clip.map(|(cx, cy, cw, ch)| {
        (
            (cx * scale).floor() as i32,
            (cy * scale).floor() as i32,
            (cw * scale).ceil() as i32,
            (ch * scale).ceil() as i32,
        )
    });
    let mut pen = x * scale;
    let baseline_px = baseline * scale;
    let font_px = px * scale;
    for ch in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch, font_px);
        let gx = pen + metrics.xmin as f32;
        let gy = baseline_px - metrics.height as f32 - metrics.ymin as f32;
        for row in 0..metrics.height {
            let py = gy.round() as i32 + row as i32;
            if py < 0 || py >= height {
                continue;
            }
            for col in 0..metrics.width {
                let px_x = gx.round() as i32 + col as i32;
                if px_x < 0 || px_x >= width {
                    continue;
                }
                if let Some((cx, cy, cw, ch)) = clip {
                    if px_x < cx || px_x >= cx + cw || py < cy || py >= cy + ch {
                        continue;
                    }
                }
                let coverage = bitmap[row * metrics.width + col] as f32 / 255.0 * alpha;
                if coverage <= 0.0 {
                    continue;
                }
                let index = ((py * width + px_x) * 4) as usize;
                let data = pixmap.data_mut();
                let inv = 1.0 - coverage;
                let rgb = [color.0, color.1, color.2];
                for channel in 0..3 {
                    let source = rgb[channel] as f32 * coverage;
                    let dest = data[index + channel] as f32 * inv;
                    data[index + channel] = (source + dest).round().clamp(0.0, 255.0) as u8;
                }
                let dest_alpha = data[index + 3] as f32;
                data[index + 3] = (coverage * 255.0 + dest_alpha * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
        pen += metrics.advance_width;
    }
}
