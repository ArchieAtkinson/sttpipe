use fontdue::{Font, FontSettings};
use tiny_skia::{Paint, Pixmap, Rect, Transform};

const MONO_FONT: &[u8] = include_bytes!("../assets/LiberationMono-Regular.ttf");

const CANVAS: [u8; 3] = [14, 16, 20];
const PANE: [u8; 3] = [27, 30, 36];
const TITLE_BAR: [u8; 3] = [36, 40, 50];
const STATUS_BAR: [u8; 3] = [32, 36, 44];
const BORDER: [u8; 3] = [56, 62, 75];
const CARET_ROW: [u8; 3] = [34, 39, 48];
const TEXT: [u8; 3] = [222, 226, 232];
const MUTED: [u8; 3] = [128, 136, 150];
const ACCENT: [u8; 3] = [126, 211, 160];
const CARET: [u8; 3] = [240, 244, 248];
const CARET_TEXT: [u8; 3] = [24, 26, 31];

const FONT_PX: f32 = 15.0;
const TITLE_HEIGHT: f32 = 32.0;
const STATUS_HEIGHT: f32 = 24.0;
const GUTTER_WIDTH: f32 = 46.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualLine {
    pub text: String,
    pub source_line: usize,
    pub first: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrapped {
    pub lines: Vec<VisualLine>,
    pub caret_line: usize,
    pub caret_col: usize,
}

/// Wraps on terminal cell boundaries. The caret is always at the end of the
/// buffer, so a full final line leaves it on a new empty visual line.
pub fn wrap_text(text: &str, columns: usize) -> Wrapped {
    let columns = columns.max(1);
    let mut lines = Vec::new();
    for (index, paragraph) in text.split('\n').enumerate() {
        let source_line = index + 1;
        let chars: Vec<char> = paragraph.chars().collect();
        if chars.is_empty() {
            lines.push(VisualLine {
                text: String::new(),
                source_line,
                first: true,
            });
            continue;
        }
        let mut start = 0;
        let mut first = true;
        while start < chars.len() {
            let remaining = chars.len() - start;
            let take = if remaining <= columns {
                remaining
            } else {
                let window = &chars[start..start + columns];
                window
                    .iter()
                    .rposition(|character| character.is_whitespace())
                    .map_or(columns, |space| space + 1)
            };
            lines.push(VisualLine {
                text: chars[start..start + take].iter().collect(),
                source_line,
                first,
            });
            first = false;
            start += take;
        }
    }

    let mut caret_line = lines.len().saturating_sub(1);
    let mut caret_col = lines.last().map_or(0, |line| line.text.chars().count());
    if caret_col >= columns {
        let source_line = lines.last().map_or(1, |line| line.source_line);
        lines.push(VisualLine {
            text: String::new(),
            source_line,
            first: false,
        });
        caret_line += 1;
        caret_col = 0;
    }

    Wrapped {
        lines,
        caret_line,
        caret_col,
    }
}

pub fn scroll_start(caret_line: usize, rows: usize) -> usize {
    if rows == 0 {
        0
    } else {
        (caret_line + 1).saturating_sub(rows)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EditorArea {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub struct EditorRenderer {
    font: Font,
    title: String,
    cell_width: f32,
    line_height: f32,
}

impl EditorRenderer {
    pub fn load(title: &str) -> Result<Self, String> {
        let font = Font::from_bytes(MONO_FONT, FontSettings::default())
            .map_err(|error| format!("failed to load embedded demo font: {error}"))?;
        let cell_width = font
            .metrics('M', FONT_PX)
            .advance_width
            .ceil()
            .max(1.0);
        Ok(Self {
            font,
            title: title.to_string(),
            cell_width,
            line_height: (FONT_PX * 1.5).round(),
        })
    }

    pub fn draw(&self, pixmap: &mut Pixmap, text: &str, area: EditorArea) {
        let pane_right = area.x + area.width;
        let pane_bottom = area.y + area.height;
        if area.width < 160.0 || area.height < 100.0 {
            fill_rect(pixmap, area.x, area.y, area.width, area.height, CANVAS);
            return;
        }

        fill_rect(pixmap, area.x, area.y, area.width, area.height, PANE);
        fill_rect(pixmap, area.x, area.y, area.width, TITLE_HEIGHT, TITLE_BAR);
        fill_rect(
            pixmap,
            area.x,
            pane_bottom - STATUS_HEIGHT,
            area.width,
            STATUS_HEIGHT,
            STATUS_BAR,
        );
        fill_rect(pixmap, area.x, area.y, area.width, 1.0, BORDER);
        fill_rect(
            pixmap,
            area.x,
            pane_bottom - 1.0,
            area.width,
            1.0,
            BORDER,
        );
        fill_rect(
            pixmap,
            area.x,
            area.y + TITLE_HEIGHT,
            area.width,
            1.0,
            BORDER,
        );
        fill_rect(
            pixmap,
            area.x,
            pane_bottom - STATUS_HEIGHT,
            area.width,
            1.0,
            BORDER,
        );

        let inner_left = area.x + 14.0;
        let inner_right = pane_right - 14.0;
        let max_title_chars = ((area.width - 28.0 - 78.0) / self.cell_width).floor().max(1.0) as usize;
        let title: String = self.title.chars().take(max_title_chars).collect();
        self.draw_text(
            pixmap,
            &title,
            inner_left,
            area.y + 21.0,
            TEXT,
        );
        self.draw_text(
            pixmap,
            "INSERT",
            inner_right - 6.0 * self.cell_width,
            area.y + 21.0,
            ACCENT,
        );

        let text_x = area.x + GUTTER_WIDTH + 10.0;
        let text_right = pane_right - 14.0;
        let columns = ((text_right - text_x) / self.cell_width).floor().max(1.0) as usize;
        let body_top = area.y + TITLE_HEIGHT + 10.0;
        let body_bottom = pane_bottom - STATUS_HEIGHT - 8.0;
        let rows = ((body_bottom - body_top) / self.line_height)
            .floor()
            .max(1.0) as usize;

        let wrapped = wrap_text(text, columns);
        let start = scroll_start(wrapped.caret_line, rows);
        let end = (start + rows).min(wrapped.lines.len());
        let caret_row = wrapped.caret_line.saturating_sub(start);
        let caret_visible = wrapped.caret_line >= start && wrapped.caret_line < end;

        if caret_visible {
            let row_top = body_top + caret_row as f32 * self.line_height;
            fill_rect(
                pixmap,
                area.x + 1.0,
                row_top - 2.0,
                area.width - 2.0,
                self.line_height,
                CARET_ROW,
            );
            let caret_x = text_x + wrapped.caret_col as f32 * self.cell_width;
            fill_rect(
                pixmap,
                caret_x,
                row_top - 1.0,
                self.cell_width,
                FONT_PX + 5.0,
                CARET,
            );
        }

        for (visible_row, line) in wrapped.lines[start..end].iter().enumerate() {
            let row_top = body_top + visible_row as f32 * self.line_height;
            let baseline = row_top + FONT_PX;
            if line.first {
                let number = line.source_line.to_string();
                let number_x =
                    area.x + GUTTER_WIDTH - number.chars().count() as f32 * self.cell_width;
                self.draw_text(pixmap, &number, number_x, baseline, MUTED);
            }
            for (column, character) in line.text.chars().enumerate() {
                let color = if caret_visible
                    && visible_row == caret_row
                    && column == wrapped.caret_col
                {
                    CARET_TEXT
                } else {
                    TEXT
                };
                draw_char(
                    pixmap,
                    &self.font,
                    character,
                    text_x + column as f32 * self.cell_width,
                    baseline,
                    color,
                );
            }
        }

        let status_left = "-- INSERT --";
        self.draw_text(
            pixmap,
            status_left,
            inner_left,
            pane_bottom - 8.0,
            ACCENT,
        );
        let source_line = wrapped
            .lines
            .get(wrapped.caret_line)
            .map_or(1, |line| line.source_line);
        let position = format!("Ln {}, Col {}", source_line, wrapped.caret_col + 1);
        let position_x = inner_right - position.chars().count() as f32 * self.cell_width;
        self.draw_text(
            pixmap,
            &position,
            position_x,
            pane_bottom - 8.0,
            MUTED,
        );
    }

    fn draw_text(&self, pixmap: &mut Pixmap, text: &str, x: f32, baseline: f32, color: [u8; 3]) {
        for (index, character) in text.chars().enumerate() {
            draw_char(
                pixmap,
                &self.font,
                character,
                x + index as f32 * self.cell_width,
                baseline,
                color,
            );
        }
    }
}

fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, width: f32, height: f32, color: [u8; 3]) {
    let Some(rect) = Rect::from_xywh(x, y, width.max(0.0), height.max(0.0)) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], 255);
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

fn draw_char(pixmap: &mut Pixmap, font: &Font, character: char, x: f32, baseline: f32, color: [u8; 3]) {
    let (metrics, bitmap) = font.rasterize(character, FONT_PX);
    if metrics.width == 0 || metrics.height == 0 {
        return;
    }
    let origin_x = x.round() as i32 + metrics.xmin;
    let origin_y = (baseline.round() as i32) - metrics.height as i32 - metrics.ymin;
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let pixels = pixmap.data_mut();

    for row in 0..metrics.height {
        let py = origin_y + row as i32;
        if py < 0 || py >= height {
            continue;
        }
        for column in 0..metrics.width {
            let px = origin_x + column as i32;
            if px < 0 || px >= width {
                continue;
            }
            let coverage = bitmap[row * metrics.width + column] as f32 / 255.0;
            if coverage == 0.0 {
                continue;
            }
            let index = ((py * width + px) * 4) as usize;
            for channel in 0..3 {
                let under = pixels[index + channel] as f32;
                pixels[index + channel] =
                    (color[channel] as f32 * coverage + under * (1.0 - coverage)).round() as u8;
            }
            pixels[index + 3] = 255;
        }
    }
}
