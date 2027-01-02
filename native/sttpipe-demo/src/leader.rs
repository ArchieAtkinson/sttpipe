//! Renders the `sttpipe leader` palette with the real overlay renderer, so the
//! README GIF shows the palette exactly as it is drawn on screen: the overlay
//! pill, then the palette growing out of it.

use std::collections::BTreeMap;
use std::path::Path;

use sttpipe_overlay::draw::{render_leader, render_overlay, OverlayFonts};
use sttpipe_overlay::layout::{layout_overlay, stable_handle_size, Rect};
use sttpipe_overlay::metrics::inline_row_width;
use sttpipe_overlay::model::{build_panel, OverlayForm, OverlayItem, OverlaySnapshot};
use sttpipe_overlay::{layout_leader_for, LeaderLayout, LeaderOrigin, LeaderRow, LeaderSection};
use tiny_skia::{Paint, Pixmap, PixmapPaint, Transform};

use crate::export::{export_frames, Encoder};

/// Canvas and background match the other README demos.
const CANVAS_WIDTH: u32 = 960;
const CANVAS_HEIGHT: u32 = 540;
const CANVAS: [u8; 3] = [14, 16, 20];
/// Where the overlay pill sits in the canvas, as in `frame.rs`.
const PILL_TOP: i32 = 16;

const FPS: u32 = 30;
/// Frames of pill-only before the palette starts, so the pill reads as the
/// thing the palette comes out of.
const LEAD_START_MS: u64 = 400;
/// The palette's opening animation, matching `leader::OPEN_DURATION`.
const OPEN_MS: u64 = 220;
/// How long the open palette is held before the GIF loops: long enough to read
/// all twelve default binds.
const HOLD_MS: u64 = 2800;

/// The binds the bundled plugins declare, which is what the palette shows out of
/// the box.
fn default_sections() -> Vec<LeaderSection> {
    fn section(title: &str, rows: &[(&str, &str)]) -> LeaderSection {
        LeaderSection {
            title: title.to_string(),
            rows: rows
                .iter()
                .map(|(key, label)| LeaderRow {
                    key: (*key).to_string(),
                    label: (*label).to_string(),
                    submenu: false,
                })
                .collect(),
        }
    }
    vec![
        section(
            "dictation",
            &[
                ("enter", "end paragraph"),
                ("s", "session toggle"),
                ("1", "prose"),
                ("2", "comment"),
                ("3", "thought"),
            ],
        ),
        section(
            "markdown",
            &[
                ("m", "marker"),
                ("b", "bullet"),
                ("n", "numbered"),
                ("q", "quote"),
                ("h", "heading"),
            ],
        ),
        section("helix", &[("j", "jumplist"), ("t", "type marker")]),
    ]
}

fn frame_count() -> usize {
    let total_ms = LEAD_START_MS + OPEN_MS + HOLD_MS;
    (total_ms * FPS as u64).div_ceil(1000) as usize
}

/// Opening fraction for a frame: 0 until the palette starts, then the same
/// 220 ms ease the leader itself runs.
fn open_at(index: usize) -> f32 {
    let time_ms = index as u64 * 1000 / FPS as u64;
    if time_ms < LEAD_START_MS {
        return 0.0;
    }
    ((time_ms - LEAD_START_MS) as f32 / OPEN_MS as f32).clamp(0.0, 1.0)
}

struct LeaderScene {
    fonts: OverlayFonts,
    sections: Vec<LeaderSection>,
    pill: Pixmap,
    pill_pos: (i32, i32),
    layout: LeaderLayout,
}

impl LeaderScene {
    fn load() -> Result<Self, String> {
        let fonts = OverlayFonts::load()?;
        let output = (CANVAS_WIDTH as i32, CANVAS_HEIGHT as i32);

        // Build the pill the way the overlay itself builds it, so the demo shows
        // the real thing.
        let snapshot = OverlaySnapshot {
            connected: true,
            state: "idle".to_string(),
            tag: Some("prose".to_string()),
            input_level: 0.0,
            display: BTreeMap::new(),
            draft: None,
            error: None,
        };
        let items = vec![OverlayItem::State, OverlayItem::Tag];
        let panel = build_panel(&snapshot, &items);
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let stable = stable_handle_size(row_width);
        let anchor = (((output.0 - stable.0) / 2).max(0), PILL_TOP);
        let pill_layout = layout_overlay(anchor, output, OverlayForm::Pill, row_width, false);
        let mut pill = Pixmap::new(
            pill_layout.surface_size.0.max(1),
            pill_layout.surface_size.1.max(1),
        )
        .ok_or_else(|| "cannot allocate the overlay pill".to_string())?;
        render_overlay(
            &mut pill,
            &fonts,
            &panel,
            None,
            &pill_layout,
            1.0,
            1.0,
            false,
        );

        // The pill's own rect in canvas coordinates: `handle_rect` is
        // surface-local, so the surface position has to be added back.
        let handle = pill_layout.handle_rect;
        let pill_rect = Rect {
            x: pill_layout.surface_pos.0 + handle.x,
            y: pill_layout.surface_pos.1 + handle.y,
            width: handle.width,
            height: handle.height,
        };
        let sections = default_sections();
        let layout = layout_leader_for(
            &fonts.ui,
            &sections,
            output,
            Some(LeaderOrigin {
                pill: pill_rect,
                occupied: pill_rect,
            }),
        );
        Ok(Self {
            fonts,
            sections,
            pill,
            pill_pos: pill_layout.surface_pos,
            layout,
        })
    }

    fn frame(&self, index: usize) -> Result<Pixmap, String> {
        let mut canvas = Pixmap::new(CANVAS_WIDTH, CANVAS_HEIGHT)
            .ok_or_else(|| "cannot allocate the demo canvas".to_string())?;
        fill_canvas(&mut canvas, CANVAS);
        canvas.draw_pixmap(
            self.pill_pos.0,
            self.pill_pos.1,
            self.pill.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let open = open_at(index);
        if open > 0.0 {
            let (width, height) = self.layout.surface_size;
            let mut palette = Pixmap::new(width.max(1), height.max(1))
                .ok_or_else(|| "cannot allocate the palette surface".to_string())?;
            render_leader(
                &mut palette,
                &self.fonts,
                &self.sections,
                &self.layout,
                1.0,
                open,
            );
            canvas.draw_pixmap(
                self.layout.surface_pos.0,
                self.layout.surface_pos.1,
                palette.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }

        Ok(canvas)
    }
}

/// Renders `docs/demos/leader.gif`: the overlay pill, then the palette growing
/// out of it and holding open.
pub fn export_leader_gif(output: &Path, encoder: &Encoder<'_>) -> Result<(), String> {
    let scene = LeaderScene::load()?;
    export_frames(
        frame_count(),
        FPS,
        |index| scene.frame(index),
        output,
        encoder,
    )
}

fn fill_canvas(pixmap: &mut Pixmap, color: [u8; 3]) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], 255);
    pixmap.fill_rect(
        tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32)
            .unwrap(),
        &paint,
        Transform::identity(),
        None,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_starts_with_the_pill_and_finishes_open() {
        assert_eq!(open_at(0), 0.0, "the first frame shows the pill alone");
        let last = frame_count() - 1;
        assert_eq!(open_at(last), 1.0, "the GIF ends on the open palette");
    }

    #[test]
    fn the_palette_opens_on_the_frame_timeline() {
        let frames = frame_count();
        let first_open = (0..frames).find(|index| open_at(*index) > 0.0);
        assert!(
            first_open.is_some(),
            "the palette should open before the GIF ends"
        );
        let opening = first_open.unwrap();
        assert!(
            open_at(opening - 1) == 0.0,
            "the pill is shown alone before the palette opens"
        );
    }

    #[test]
    fn the_demo_sections_match_the_bundled_plugin_binds() {
        let sections = default_sections();
        let keys: Vec<&str> = sections
            .iter()
            .flat_map(|section| section.rows.iter().map(|row| row.key.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec!["enter", "s", "1", "2", "3", "m", "b", "n", "q", "h", "j", "t"]
        );
    }
}
