use super::*;
use crate::anim::{
    item_reveal_progress, item_reveal_start, DraftAnimation, FormAnimation, RevealRole,
};
use crate::draft::{draft_box_height, draft_layout, DraftLayout};
use crate::layout::{layout_overlay, layout_overlay_animated, HANDLE_HIT_SIZE};
use crate::metrics::{inline_item_width, INLINE_GAP};
use crate::model::{
    build_panel, parse_overlay_items, snapshot_from_reply, InlineItem, OverlayForm, PanelModel,
};
use crate::test_support::test_layout;
use serde_json::json;
use std::time::{Duration, Instant};
use sttpipe_protocol::display::DisplayPrimitive;

fn pixel(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
    let index = ((y * pixmap.width() + x) * 4) as usize;
    let data = pixmap.data();
    [
        data[index],
        data[index + 1],
        data[index + 2],
        data[index + 3],
    ]
}

#[test]
fn indicator_dots_scale_with_output_scale() {
    let fonts = OverlayFonts::load().unwrap();
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.5,
        "display": {"silence.speaking": {"type": "light", "on": true}}
    }));
    assert!(snapshot.connected);
    let items = parse_overlay_items(&[
        "state".to_string(),
        "tag".to_string(),
        "silence.speaking".to_string(),
    ])
    .items;
    let panel = build_panel(&snapshot, &items);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let layout = test_layout(row_width, false);
    let (width, height) = layout.surface_size;
    let scale = 2.0_f32;
    let mut pixmap = Pixmap::new(width * 2, height * 2).unwrap();
    render_overlay(
        &mut pixmap,
        &fonts,
        &panel,
        None,
        &layout,
        scale,
        1.0,
        false,
    );

    let pill_x = layout.handle_rect.x as f32;
    let dot_y =
        ((layout.handle_rect.y as f32 + layout.handle_rect.height as f32 / 2.0) * scale) as u32;
    let recording_x = ((pill_x + SIDE_PADDING + DOT_DIAMETER / 2.0) * scale) as u32;
    let recording = pixel(&pixmap, recording_x, dot_y);
    assert!(
        recording[0] > 200 && recording[1] < 160 && recording[2] < 160,
        "recording dot should be red at its scaled position: {recording:?}"
    );

    let corner = pixel(&pixmap, 0, 0);
    assert_eq!(
        corner[3], 0,
        "envelope corner must stay transparent: {corner:?}"
    );

    let state_width = inline_item_width(&fonts.ui, &panel.items[0]);
    let tag_width = inline_item_width(&fonts.ui, &panel.items[1]);
    let light_center =
        SIDE_PADDING + state_width + INLINE_GAP + tag_width + INLINE_GAP + DOT_DIAMETER / 2.0;
    let light_x = ((pill_x + light_center) * scale) as u32;
    let speech = pixel(&pixmap, light_x, dot_y);
    assert!(
        speech[1] > 180 && speech[0] < 160,
        "speech light should be green: {speech:?}"
    );
}

#[test]
fn collapsed_dot_has_dark_background_and_gray_inner_dot() {
    let fonts = OverlayFonts::load().unwrap();
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "idle",
        "tag": null,
        "input_level": 0.0,
        "display": {}
    }));
    let items = parse_overlay_items(&["state".to_string()]).items;
    let panel = build_panel(&snapshot, &items);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let layout = layout_overlay((100, 100), (4000, 4000), OverlayForm::Dot, row_width, false);
    assert_eq!(layout.handle_rect.width, HANDLE_HIT_SIZE);
    let (width, height) = layout.surface_size;
    let mut pixmap = Pixmap::new(width, height).unwrap();
    render_overlay(&mut pixmap, &fonts, &panel, None, &layout, 1.0, 0.0, false);
    let cx = (layout.handle_rect.x + layout.handle_rect.width / 2) as u32;
    let cy = (layout.handle_rect.y + layout.handle_rect.height / 2) as u32;
    let center = pixel(&pixmap, cx, cy);
    assert!(
        center[0] > 80
            && center[0] < 140
            && center[1] > 90
            && center[1] < 140
            && center[2] > 100
            && center[2] < 160
            && center[3] > 240,
        "inner dot should be opaque gray: {center:?}"
    );
    let ring = pixel(&pixmap, cx + 7, cy);
    assert!(
        ring[0] < 60 && ring[1] < 60 && ring[2] < 60 && ring[3] > 200,
        "dot background should be opaque dark pill colour: {ring:?}"
    );
}

#[test]
fn collapsed_dot_inner_dot_stays_concentric_with_background() {
    let fonts = OverlayFonts::load().unwrap();
    let panel = PanelModel {
        style: "idle".to_string(),
        items: vec![InlineItem::State {
            text: String::new(),
            style: "idle".to_string(),
        }],
        draft: None,
    };
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let output = (1280, 800);
    let cases = [
        (0.0_f32, 1.0_f32, (120, 100)),
        (0.0_f32, 2.0_f32, (301, 181)),
        (0.5_f32, 1.0_f32, (400, 220)),
        (0.5_f32, 2.0_f32, (401, 221)),
    ];
    for (expansion, scale, anchor) in cases {
        let layout = layout_overlay_animated(
            anchor,
            output,
            OverlayForm::Pill,
            row_width,
            false,
            expansion,
        );
        let (width, height) = layout.surface_size;
        let mut pixmap = Pixmap::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        )
        .unwrap();
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            None,
            &layout,
            scale,
            expansion,
            false,
        );
        let handle_x = layout.handle_rect.x as f32;
        let handle_y = layout.handle_rect.y as f32;
        let handle_w = layout.handle_rect.width as f32;
        let handle_h = layout.handle_rect.height as f32;
        let x0 = (handle_x * scale).floor().max(0.0) as u32;
        let y0 = (handle_y * scale).floor().max(0.0) as u32;
        let x1 = ((handle_x + handle_w) * scale).ceil() as u32;
        let y1 = ((handle_y + handle_h) * scale).ceil() as u32;
        let mut bounds: Option<(u32, u32, u32, u32)> = None;
        for y in y0..y1.min(pixmap.height()) {
            for x in x0..x1.min(pixmap.width()) {
                let p = pixel(&pixmap, x, y);
                let is_inner_dot = p[3] > 200
                    && p[0] > 70
                    && p[0] < 170
                    && p[1] > 75
                    && p[1] < 170
                    && p[2] > 85
                    && p[2] < 190;
                if is_inner_dot {
                    bounds = Some(match bounds {
                        Some((min_x, min_y, max_x, max_y)) => {
                            (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y))
                        }
                        None => (x, y, x, y),
                    });
                }
            }
        }
        let (min_x, min_y, max_x, max_y) =
            bounds.unwrap_or_else(|| panic!("no inner dot found at expansion {expansion}"));
        let observed_cx = (min_x as f32 + max_x as f32 + 1.0) / 2.0;
        let observed_cy = (min_y as f32 + max_y as f32 + 1.0) / 2.0;
        let expected_cx = (handle_x + handle_w / 2.0) * scale;
        let expected_cy = (handle_y + handle_h / 2.0) * scale;
        assert!(
            (observed_cx - expected_cx).abs() <= 1.0,
            "inner dot not horizontally centred at expansion {expansion} scale {scale}: \
                 observed {observed_cx}, expected {expected_cx} \
                 (bounds {min_x}..={max_x}, {min_y}..={max_y})"
        );
        assert!(
            (observed_cy - expected_cy).abs() <= 1.0,
            "inner dot not vertically centred at expansion {expansion} scale {scale}: \
                 observed {observed_cy}, expected {expected_cy} \
                 (bounds {min_x}..={max_x}, {min_y}..={max_y})"
        );
        let top_extent = expected_cy - min_y as f32;
        let bottom_extent = max_y as f32 + 1.0 - expected_cy;
        assert!(
            (top_extent - bottom_extent).abs() <= 1.0,
            "inner dot vertical extents asymmetric at expansion {expansion} scale {scale}: \
                 top {top_extent}, bottom {bottom_extent}"
        );
    }
}

#[test]
fn collapsed_dot_colours_and_scales_around_anchor() {
    let fonts = OverlayFonts::load().unwrap();
    let cases: [(&str, [u8; 3]); 3] = [
        ("recording", [248, 113, 113]),
        ("error", [251, 191, 36]),
        ("offline", [251, 191, 36]),
    ];
    let anchor = (300, 180);
    let scale = 2.0_f32;
    for (style, expected) in cases {
        let panel = PanelModel {
            style: style.to_string(),
            items: vec![InlineItem::State {
                text: String::new(),
                style: style.to_string(),
            }],
            draft: None,
        };
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let layout = layout_overlay(anchor, (1280, 800), OverlayForm::Dot, row_width, false);
        let (width, height) = layout.surface_size;
        let mut pixmap = Pixmap::new(width * 2, height * 2).unwrap();
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            None,
            &layout,
            scale,
            0.0,
            false,
        );
        let cx = ((layout.handle_rect.x as f32 + layout.handle_rect.width as f32 / 2.0) * scale)
            .round() as u32;
        let cy = ((layout.handle_rect.y as f32 + layout.handle_rect.height as f32 / 2.0) * scale)
            .round() as u32;
        let center = pixel(&pixmap, cx, cy);
        for channel in 0..3 {
            assert!(
                (center[channel] as i32 - expected[channel] as i32).abs() <= 3,
                "style {style} inner colour mismatch: {center:?}"
            );
        }
        assert!(center[3] > 240, "style {style} inner dot not opaque");
        let ring_offset = (7.0 * scale).round() as i32;
        for (dx, dy) in [
            (-ring_offset, 0),
            (ring_offset, 0),
            (0, -ring_offset),
            (0, ring_offset),
        ] {
            let ring = pixel(&pixmap, (cx as i32 + dx) as u32, (cy as i32 + dy) as u32);
            assert!(
                ring[0] < 60 && ring[1] < 60 && ring[2] < 60 && ring[3] > 200,
                "style {style} dark ring missing at ({dx},{dy}): {ring:?}"
            );
        }
        let screen_cx = layout.surface_pos.0 as f32 + cx as f32 / scale;
        let screen_cy = layout.surface_pos.1 as f32 + cy as f32 / scale;
        assert!(
            (screen_cx - anchor.0 as f32).abs() <= 0.75
                && (screen_cy - anchor.1 as f32).abs() <= 0.75,
            "style {style} dot not centred on anchor: ({screen_cx},{screen_cy})"
        );
    }
}

fn reveal_onset_time(role: RevealRole, now: Instant) -> Instant {
    let mut form = FormAnimation::new(false);
    form.update(true, now);
    for step in 1..=240_000u64 {
        let t = now + Duration::from_micros(step * 10);
        if item_reveal_progress(form.expansion(t), role) > 1e-6 {
            return t;
        }
    }
    panic!("item with role {role:?} never started revealing");
}

fn draft_text_onset_time(now: Instant) -> Instant {
    let mut draft = DraftAnimation::new();
    draft.update(true, 80.0, now);
    for step in 1..=240_000u64 {
        let t = now + Duration::from_micros(step * 10);
        if draft.text_alpha(t) > 1e-6 {
            return t;
        }
    }
    panic!("draft text never started fading in");
}

#[test]
fn item_reveal_never_lets_later_items_lead_and_reverses_on_close() {
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.5,
        "display": {"silence.speaking": {"type": "light", "on": true}}
    }));
    assert!(snapshot.connected);
    let items = parse_overlay_items(&[
        "state".to_string(),
        "tag".to_string(),
        "silence.speaking".to_string(),
    ])
    .items;
    let panel = build_panel(&snapshot, &items);
    assert_eq!(panel.items.len(), 3);
    assert!(matches!(
        panel.items.last(),
        Some(InlineItem::Plugin {
            primitive: DisplayPrimitive::Light(_),
            ..
        })
    ));
    let roles = crate::metrics::inline_item_reveal_roles(&panel.items);
    assert_eq!(
        roles,
        vec![RevealRole::State, RevealRole::Tag, RevealRole::Display(0)]
    );
    let progress = |expansion: f32| -> Vec<f32> {
        panel
            .items
            .iter()
            .enumerate()
            .map(|(index, _)| item_reveal_progress(expansion, roles[index]))
            .collect()
    };
    let mut saw_strict_order = false;
    for step in 0..=100 {
        let expansion = step as f32 / 100.0;
        let p = progress(expansion);
        for index in 1..p.len() {
            assert!(
                p[index] <= p[index - 1] + 1e-6,
                "later item led earlier item at expansion {expansion}: {p:?}"
            );
        }
        if p[0] > p[1] + 0.01 && p[1] > p[2] + 0.01 {
            saw_strict_order = true;
        }
    }
    assert!(
        saw_strict_order,
        "items should reveal with a strict stagger"
    );

    // Closing walks expansion back down; the silence light retracts before
    // the earlier state text reappears.
    let closing = progress(0.2);
    assert!(
        closing[0] > 0.0 && closing[2] == 0.0,
        "silence light should retract before state text: {closing:?}"
    );
    let mut onset: Vec<Option<f32>> = vec![None; 3];
    for step in (0..=100).rev() {
        let expansion = step as f32 / 100.0;
        let p = progress(expansion);
        for index in 0..3 {
            if p[index] > 1e-6 {
                onset[index] = Some(expansion);
            }
        }
    }
    let onset: Vec<f32> = onset.into_iter().map(|value| value.unwrap()).collect();
    assert!(
        onset[0] < onset[1] && onset[1] < onset[2],
        "close order should reverse open onset: {onset:?}"
    );

    // Explicit roles still put state first and tag second when tag is
    // configured before state.
    let reordered = parse_overlay_items(&[
        "tag".to_string(),
        "state".to_string(),
        "silence.speaking".to_string(),
    ])
    .items;
    let reordered_panel = build_panel(&snapshot, &reordered);
    assert_eq!(
        crate::metrics::inline_item_reveal_roles(&reordered_panel.items),
        vec![RevealRole::Tag, RevealRole::State, RevealRole::Display(0)]
    );
}

#[test]
fn reveal_timing_puts_draft_before_plugin_display_items() {
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.5,
        "display": {"silence.speaking": {"type": "light", "on": true}}
    }));
    let cases: [(&[&str], usize); 2] = [
        (&["state", "silence.speaking"], 1),
        (&["state", "tag", "silence.speaking"], 2),
    ];
    for (configured, display_index) in cases {
        let configured: Vec<String> = configured.iter().map(|s| s.to_string()).collect();
        let items = parse_overlay_items(&configured).items;
        let panel = build_panel(&snapshot, &items);
        assert!(matches!(
            &panel.items[display_index],
            InlineItem::Plugin {
                primitive: DisplayPrimitive::Light(_),
                ..
            }
        ));
        let roles = crate::metrics::inline_item_reveal_roles(&panel.items);
        let display_role = roles[display_index];
        let state_role = roles[0];
        assert_eq!(state_role, RevealRole::State);
        let tag_index = panel
            .items
            .iter()
            .position(|item| matches!(item, InlineItem::Tag { .. }));

        let mut display_onset = None;
        for step in 0..=1000 {
            let expansion = step as f32 / 1000.0;
            if item_reveal_progress(expansion, display_role) > 1e-6 {
                display_onset = Some(expansion);
                break;
            }
        }
        let display_onset = display_onset.expect("display item should eventually reveal");
        assert!(
            item_reveal_progress(display_onset, state_role) > 0.01,
            "display item led the state/tag text: onset {display_onset}"
        );
        if let Some(tag_index) = tag_index {
            let tag_role = roles[tag_index];
            let tag_onset = (0..=1000)
                .map(|step| step as f32 / 1000.0)
                .find(|e| item_reveal_progress(*e, tag_role) > 1e-6)
                .expect("tag should reveal");
            assert!(
                tag_onset < display_onset,
                "tag must reveal before display item: tag {tag_onset}, display {display_onset}"
            );
        }
        assert_eq!(
            item_reveal_progress(display_onset * 0.5, display_role),
            0.0,
            "display item should have zero progress early in open"
        );

        let now = Instant::now();
        let mut form = FormAnimation::new(false);
        form.update(true, now);
        let mut draft = DraftAnimation::new();
        draft.update(true, 80.0, now);
        let mut state_on = None;
        let mut tag_on = None;
        let mut draft_on = None;
        let mut display_on = None;
        let mut display_before_draft = false;
        for step in 1..=240_000u64 {
            let t = now + Duration::from_micros(step * 10);
            let expansion = form.expansion(t);
            let state_progress = item_reveal_progress(expansion, state_role);
            let display_progress = item_reveal_progress(expansion, display_role);
            let draft_alpha = draft.text_alpha(t);
            if state_on.is_none() && state_progress > 1e-6 {
                state_on = Some(t);
            }
            if tag_on.is_none() {
                if let Some(tag_index) = tag_index {
                    let tag_progress = item_reveal_progress(expansion, roles[tag_index]);
                    if tag_progress > 1e-6 {
                        tag_on = Some(t);
                    }
                }
            }
            if draft_on.is_none() && draft_alpha > 1e-6 {
                draft_on = Some(t);
            }
            if display_on.is_none() && display_progress > 1e-6 {
                display_on = Some(t);
                display_before_draft = draft_alpha <= 1e-6;
                break;
            }
        }
        let state_on = state_on.expect("state should start");
        let draft_on = draft_on.expect("draft text should start");
        let display_on = display_on.expect("display item should start");
        assert!(
            !display_before_draft,
            "display item began before draft text"
        );
        assert!(
            draft_on > state_on,
            "draft text should start after state text: state {state_on:?}, draft {draft_on:?}"
        );
        assert!(
                display_on > draft_on,
                "display item should start after draft text: draft {draft_on:?}, display {display_on:?}"
            );
        if let Some(tag_on) = tag_on {
            assert!(
                tag_on > state_on && tag_on < draft_on,
                "tag should start between state and draft text: \
                     state {state_on:?}, tag {tag_on:?}, draft {draft_on:?}"
            );
        }
    }
}

#[test]
fn reveal_roles_follow_item_kind_not_rank_count() {
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.5,
        "display": {
            "silence.speaking": {"type": "light", "on": true},
            "demo.text": {"type": "text", "text": "hi"}
        },
        "draft": {"text": "hello", "preview": ""}
    }));
    assert!(snapshot.connected);

    // State + tag with a draft: tag keeps its own early role rather than
    // being mistaken for a display item because there are only two items.
    let state_tag_items =
        parse_overlay_items(&["state".to_string(), "tag".to_string(), "draft".to_string()]).items;
    let state_tag = build_panel(&snapshot, &state_tag_items);
    assert_eq!(state_tag.items.len(), 2);
    assert!(state_tag.draft.is_some());
    let roles = crate::metrics::inline_item_reveal_roles(&state_tag.items);
    assert_eq!(roles, vec![RevealRole::State, RevealRole::Tag]);
    assert_eq!(item_reveal_start(roles[0]), 0.04);
    assert_eq!(item_reveal_start(roles[1]), 0.06);
    let now = Instant::now();
    let state_on = reveal_onset_time(roles[0], now);
    let tag_on = reveal_onset_time(roles[1], now);
    let draft_on = draft_text_onset_time(now);
    assert!(state_on < tag_on && tag_on < draft_on);

    // Two plugins without a tag both use the display threshold, staggered
    // among themselves.
    let no_tag_items = parse_overlay_items(&[
        "state".to_string(),
        "silence.speaking".to_string(),
        "demo.text".to_string(),
    ])
    .items;
    let no_tag = build_panel(&snapshot, &no_tag_items);
    assert_eq!(no_tag.items.len(), 3);
    let roles = crate::metrics::inline_item_reveal_roles(&no_tag.items);
    assert_eq!(
        roles,
        vec![
            RevealRole::State,
            RevealRole::Display(0),
            RevealRole::Display(1)
        ]
    );
    assert_eq!(item_reveal_start(roles[1]), 0.22);
    assert_eq!(item_reveal_start(roles[2]), 0.28);
    assert_eq!(item_reveal_progress(0.1, roles[1]), 0.0);
    assert_eq!(item_reveal_progress(0.1, roles[2]), 0.0);
    let now = Instant::now();
    let state_on = reveal_onset_time(roles[0], now);
    let first_plugin_on = reveal_onset_time(roles[1], now);
    let second_plugin_on = reveal_onset_time(roles[2], now);
    let draft_on = draft_text_onset_time(now);
    assert!(state_on < draft_on && draft_on < first_plugin_on);
    assert!(first_plugin_on < second_plugin_on);

    // Plugin-only config (no state or tag) still starts at the display
    // threshold, not at the state/tag thresholds.
    let plugin_only_items =
        parse_overlay_items(&["silence.speaking".to_string(), "demo.text".to_string()]).items;
    let plugin_only = build_panel(&snapshot, &plugin_only_items);
    assert_eq!(plugin_only.items.len(), 2);
    let roles = crate::metrics::inline_item_reveal_roles(&plugin_only.items);
    assert_eq!(roles, vec![RevealRole::Display(0), RevealRole::Display(1)]);
    assert_eq!(item_reveal_start(roles[0]), 0.22);
    assert_eq!(item_reveal_start(roles[1]), 0.28);
    assert_eq!(item_reveal_progress(0.1, roles[0]), 0.0);
    assert_eq!(item_reveal_progress(0.2, roles[0]), 0.0);
    let now = Instant::now();
    let first_plugin_on = reveal_onset_time(roles[0], now);
    let second_plugin_on = reveal_onset_time(roles[1], now);
    let draft_on = draft_text_onset_time(now);
    assert!(draft_on < first_plugin_on && first_plugin_on < second_plugin_on);
}

#[test]
fn reveal_close_reverses_order_around_draft() {
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.5,
        "display": {"silence.speaking": {"type": "light", "on": true}},
        "draft": {"text": "hello", "preview": ""}
    }));
    let items = parse_overlay_items(&[
        "state".to_string(),
        "tag".to_string(),
        "silence.speaking".to_string(),
        "draft".to_string(),
    ])
    .items;
    let panel = build_panel(&snapshot, &items);
    assert!(panel.draft.is_some());
    let roles = crate::metrics::inline_item_reveal_roles(&panel.items);
    assert_eq!(
        roles,
        vec![RevealRole::State, RevealRole::Tag, RevealRole::Display(0)]
    );
    let now = Instant::now();
    let mut form = FormAnimation::new(true);
    let mut draft = DraftAnimation::new();
    draft.update(true, 80.0, now);
    let closed_at = now + Duration::from_millis(300);
    form.update(false, closed_at);
    draft.update(false, 0.0, closed_at);

    let mut display_off = None;
    let mut draft_off = None;
    let mut tag_off = None;
    let mut state_off = None;
    for step in 1..=240_000u64 {
        let t = closed_at + Duration::from_micros(step * 10);
        let expansion = form.expansion(t);
        let display_progress = item_reveal_progress(expansion, roles[2]);
        let tag_progress = item_reveal_progress(expansion, roles[1]);
        let state_progress = item_reveal_progress(expansion, roles[0]);
        let draft_alpha = draft.text_alpha(t);
        if display_off.is_none() && display_progress <= 1e-6 {
            display_off = Some(t);
        }
        if draft_off.is_none() && draft_alpha <= 1e-6 {
            draft_off = Some(t);
        }
        if tag_off.is_none() && tag_progress <= 1e-6 {
            tag_off = Some(t);
        }
        if state_off.is_none() && state_progress <= 1e-6 {
            state_off = Some(t);
        }
        if display_off.is_some() && draft_off.is_some() && tag_off.is_some() && state_off.is_some()
        {
            break;
        }
    }
    let display_off = display_off.expect("display item should retract");
    let draft_off = draft_off.expect("draft text should fade out");
    let tag_off = tag_off.expect("tag should retract");
    let state_off = state_off.expect("state should retract");
    assert!(
            display_off < draft_off,
            "display item should retract before draft text: display {display_off:?}, draft {draft_off:?}"
        );
    assert!(
        draft_off < tag_off && tag_off < state_off,
        "close should reverse state/tag/draft order: \
             draft {draft_off:?}, tag {tag_off:?}, state {state_off:?}"
    );
}

#[test]
fn draft_block_grows_panel_and_render_preview_png() {
    let fonts = OverlayFonts::load().unwrap();
    let items =
        parse_overlay_items(&["state".to_string(), "tag".to_string(), "draft".to_string()]).items;
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.3,
        "display": {"silence.speaking": {"type": "light", "on": true}},
        "draft": {
            "text": "Hello world, this is the accepted draft so far and it wraps onto another line when long. ",
            "preview": "and this is the committed text",
            "tentative": " with the tentative tail"
        }
    }));
    let panel = build_panel(&snapshot, &items);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let overlay_layout = test_layout(row_width, true);
    let (width, height) = overlay_layout.surface_size;
    assert!(width >= DRAFT_MAX_WIDTH);
    assert!(height > ROW_HEIGHT);
    let layout = draft_layout(
        &fonts.draft,
        panel.draft.as_ref().unwrap(),
        DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0,
    );
    let draft_height = draft_box_height(layout.lines.len().max(1));
    let draft = DraftRender {
        layout: &layout,
        open: 1.0,
        height: draft_height,
        text_alpha: 1.0,
        cursor_visible: false,
    };
    let mut pixmap = Pixmap::new(width, height).unwrap();
    render_overlay(
        &mut pixmap,
        &fonts,
        &panel,
        Some(&draft),
        &overlay_layout,
        1.0,
        1.0,
        false,
    );
    if let Ok(path) = std::env::var("STTPIPE_PREVIEW_PNG") {
        pixmap.save_png(path).unwrap();
    }

    let empty_recording = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.3,
        "display": {"silence.speaking": {"type": "light", "on": true}},
        "draft": {"text": "", "preview": ""}
    }));
    let active = build_panel(&empty_recording, &items);
    assert!(active.draft.is_none());

    let row_only = snapshot_from_reply(&json!({
        "ok": true,
        "state": "idle",
        "tag": "prose",
        "input_level": 0.0,
        "display": {"silence.speaking": {"type": "light", "on": false}},
        "draft": {"text": "", "preview": ""}
    }));
    let collapsed = build_panel(&row_only, &items);
    assert_eq!(collapsed.draft, None);
    let (_, pill_height) = test_layout(row_width, false).surface_size;
    assert!(pill_height < height);
}

#[test]
fn clipped_draft_fade_stays_inside_rounded_card() {
    let fonts = OverlayFonts::load().unwrap();
    let items =
        parse_overlay_items(&["state".to_string(), "tag".to_string(), "draft".to_string()]).items;
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.3,
        "display": {},
        "draft": {
            "text": "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight",
            "preview": "",
            "tentative": ""
        }
    }));
    let panel = build_panel(&snapshot, &items);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let overlay_layout = test_layout(row_width, true);
    let (width, height) = overlay_layout.surface_size;
    let layout = draft_layout(
        &fonts.draft,
        panel.draft.as_ref().unwrap(),
        DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0,
    );
    assert!(layout.clipped);
    let draft_height = draft_box_height(layout.lines.len().max(1));
    let draft = DraftRender {
        layout: &layout,
        open: 1.0,
        height: draft_height,
        text_alpha: 1.0,
        cursor_visible: false,
    };
    let mut pixmap = Pixmap::new(width, height).unwrap();
    render_overlay(
        &mut pixmap,
        &fonts,
        &panel,
        Some(&draft),
        &overlay_layout,
        1.0,
        1.0,
        false,
    );
    let card = overlay_layout.card_rect.unwrap();
    let card_x = card.x as u32;
    let card_y = card.y as u32;
    let corner = pixel(&pixmap, card_x + 1, card_y + 1);
    assert!(
        corner[3] < 20,
        "fade must not draw outside the rounded corner: {corner:?}"
    );
}

#[test]
fn empty_recording_card_draws_a_blank_box() {
    let fonts = OverlayFonts::load().unwrap();
    let items =
        parse_overlay_items(&["state".to_string(), "tag".to_string(), "draft".to_string()]).items;
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.0,
        "display": {}
    }));
    let panel = build_panel(&snapshot, &items);
    assert!(panel.draft.is_none());
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let overlay_layout = test_layout(row_width, true);
    let (width, height) = overlay_layout.surface_size;
    let mut pixmap = Pixmap::new(width, height).unwrap();
    let layout = DraftLayout {
        lines: Vec::new(),
        clipped: false,
    };
    let draft = DraftRender {
        layout: &layout,
        open: 1.0,
        height: draft_box_height(1),
        text_alpha: 0.0,
        cursor_visible: false,
    };
    render_overlay(
        &mut pixmap,
        &fonts,
        &panel,
        Some(&draft),
        &overlay_layout,
        1.0,
        1.0,
        false,
    );
    let card = overlay_layout.card_rect.unwrap();
    let card_x = card.x as u32;
    let card_y = card.y as u32;
    let inside = pixel(&pixmap, card_x + 20, card_y + 20);
    assert!(
        inside[3] > 200,
        "an empty recording card should still draw its frame: {inside:?}"
    );
}

#[test]
fn draft_cursor_bar_is_painted_only_when_visible() {
    let fonts = OverlayFonts::load().unwrap();
    let items = parse_overlay_items(&["state".to_string(), "draft".to_string()]).items;
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.3,
        "display": {},
        "draft": {
            "text": "Hello cursor",
            "preview": "",
            "tentative": ""
        }
    }));
    let panel = build_panel(&snapshot, &items);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let overlay_layout = test_layout(row_width, true);
    let (width, height) = overlay_layout.surface_size;
    let layout = draft_layout(
        &fonts.draft,
        panel.draft.as_ref().unwrap(),
        DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0,
    );
    let draft_height = draft_box_height(layout.lines.len().max(1));
    let render = |cursor_visible: bool| {
        let mut pixmap = Pixmap::new(width, height).unwrap();
        let draft = DraftRender {
            layout: &layout,
            open: 1.0,
            height: draft_height,
            text_alpha: 1.0,
            cursor_visible,
        };
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            Some(&draft),
            &overlay_layout,
            1.0,
            1.0,
            false,
        );
        pixmap
    };
    let hidden = render(false);
    let shown = render(true);

    let card = overlay_layout.card_rect.unwrap();
    let target_width = (DRAFT_MAX_WIDTH as f32)
        .max(row_width)
        .min(card.width as f32);
    let card_x = card.x as f32 + card.width as f32 / 2.0 - target_width / 2.0;
    let card_y = match overlay_layout.placement {
        DraftPlacement::Above => card.y as f32 + card.height as f32 - draft_height,
        DraftPlacement::Below => card.y as f32,
    };
    let last_line = layout.lines.last().unwrap();
    let end_x = card_x
        + SIDE_PADDING
        + last_line
            .spans
            .iter()
            .map(|span| text_width(&fonts.draft, &span.text, DRAFT_FONT_PX))
            .sum::<f32>();
    let center_y =
        card_y + DRAFT_PADDING_TOP + (layout.lines.len() as f32 - 1.0 + 0.5) * DRAFT_LINE_HEIGHT;
    let band_x0 = end_x.floor() as u32;
    let band_x1 = (end_x + CURSOR_WIDTH).ceil() as u32;
    let band_y0 = (center_y - CURSOR_HEIGHT / 2.0).floor() as u32;
    let band_y1 = (center_y + CURSOR_HEIGHT / 2.0).ceil() as u32;

    let mut shown_lit = false;
    let mut hidden_lit = false;
    for y in band_y0..band_y1 {
        for x in band_x0..band_x1 {
            let off = pixel(&hidden, x, y);
            let on = pixel(&shown, x, y);
            let off_sum: u32 = off[..3].iter().map(|c| *c as u32).sum();
            let on_sum: u32 = on[..3].iter().map(|c| *c as u32).sum();
            if on_sum > off_sum + 60 {
                shown_lit = true;
            }
            if off_sum > 150 {
                hidden_lit = true;
            }
        }
    }
    assert!(
        shown_lit,
        "cursor bar should be lit when cursor_visible is true"
    );
    assert!(!hidden_lit, "cursor bar area should be dark when hidden");
}

#[test]
fn empty_draft_cursor_sits_at_text_start_on_line_zero() {
    let fonts = OverlayFonts::load().unwrap();
    let items = parse_overlay_items(&["state".to_string(), "draft".to_string()]).items;
    let snapshot = snapshot_from_reply(&json!({
        "ok": true,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.0,
        "display": {}
    }));
    let panel = build_panel(&snapshot, &items);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let overlay_layout = test_layout(row_width, true);
    let (width, height) = overlay_layout.surface_size;
    let layout = DraftLayout {
        lines: Vec::new(),
        clipped: false,
    };
    let draft_height = draft_box_height(1);
    let render = |cursor_visible: bool| {
        let mut pixmap = Pixmap::new(width, height).unwrap();
        let draft = DraftRender {
            layout: &layout,
            open: 1.0,
            height: draft_height,
            text_alpha: 1.0,
            cursor_visible,
        };
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            Some(&draft),
            &overlay_layout,
            1.0,
            1.0,
            false,
        );
        pixmap
    };
    let hidden = render(false);
    let shown = render(true);
    let card = overlay_layout.card_rect.unwrap();
    let target_width = (DRAFT_MAX_WIDTH as f32)
        .max(row_width)
        .min(card.width as f32);
    let card_x = card.x as f32 + card.width as f32 / 2.0 - target_width / 2.0;
    let card_y = match overlay_layout.placement {
        DraftPlacement::Above => card.y as f32 + card.height as f32 - draft_height,
        DraftPlacement::Below => card.y as f32,
    };
    let end_x = card_x + SIDE_PADDING;
    let center_y = card_y + DRAFT_PADDING_TOP + 0.5 * DRAFT_LINE_HEIGHT;
    let band_x0 = end_x.floor() as u32;
    let band_x1 = (end_x + CURSOR_WIDTH).ceil() as u32;
    let band_y0 = (center_y - CURSOR_HEIGHT / 2.0).floor() as u32;
    let band_y1 = (center_y + CURSOR_HEIGHT / 2.0).ceil() as u32;
    let mut shown_lit = false;
    for y in band_y0..band_y1 {
        for x in band_x0..band_x1 {
            let off = pixel(&hidden, x, y);
            let on = pixel(&shown, x, y);
            let off_sum: u32 = off[..3].iter().map(|c| *c as u32).sum();
            let on_sum: u32 = on[..3].iter().map(|c| *c as u32).sum();
            if on_sum > off_sum + 60 {
                shown_lit = true;
            }
        }
    }
    assert!(
        shown_lit,
        "empty card cursor should be lit at the text start on line zero"
    );
}
