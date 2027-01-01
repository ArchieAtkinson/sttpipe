    use super::*;
    use crate::draw::items::animated_row_offset;
    use crate::draw::OverlayFonts;
    use crate::metrics::{
        inline_item_width, inline_row_width, inline_state_slot_center, text_width, DOT_DIAMETER,
        DOT_TEXT_GAP, HEADLINE_FONT_PX, INLINE_GAP, SIDE_PADDING,
    };
    use crate::model::{build_panel, parse_overlay_items, snapshot_from_reply, InlineItem};
    use serde_json::json;

    fn test_layout(row_width: f32, reserve_card: bool) -> OverlayLayout {
        layout_overlay(
            (100, 100),
            (4000, 4000),
            OverlayForm::Pill,
            row_width,
            reserve_card,
        )
    }

    fn assert_layout_within_output(layout: &OverlayLayout) {
        let (output_width, output_height) = layout.output_size;
        assert!(layout.surface_pos.0 >= 0);
        assert!(layout.surface_pos.1 >= 0);
        assert!(
            layout.surface_pos.0 + layout.surface_size.0 as i32 <= output_width,
            "surface overflows output horizontally: {layout:?}"
        );
        assert!(
            layout.surface_pos.1 + layout.surface_size.1 as i32 <= output_height,
            "surface overflows output vertically: {layout:?}"
        );
        assert_eq!(
            (
                layout.surface_pos.0 + layout.handle_rect.x + layout.handle_rect.width / 2,
                layout.surface_pos.1 + layout.handle_rect.y + layout.handle_rect.height / 2,
            ),
            layout.anchor
        );
        assert_eq!(layout.hit_rect, layout.handle_rect);
        for rect in [Some(layout.handle_rect), layout.card_rect]
            .into_iter()
            .flatten()
        {
            assert!(rect.x >= 0 && rect.y >= 0);
            assert!(rect.x + rect.width <= layout.surface_size.0 as i32);
            assert!(rect.y + rect.height <= layout.surface_size.1 as i32);
        }
    }

    fn handle_center(layout: &OverlayLayout) -> (i32, i32) {
        (
            layout.surface_pos.0 + layout.handle_rect.x + layout.handle_rect.width / 2,
            layout.surface_pos.1 + layout.handle_rect.y + layout.handle_rect.height / 2,
        )
    }

    #[test]
    fn envelope_reserves_card_space_only_for_the_draft_item() {
        let row_width = 160.0;
        let (pill_w, pill_h) = test_layout(row_width, false).surface_size;
        let (draft_w, draft_h) = test_layout(row_width, true).surface_size;
        assert_eq!(pill_w, 160 + ENVELOPE_PAD as u32 * 2);
        assert_eq!(pill_h, ROW_HEIGHT + ENVELOPE_PAD as u32 * 2);
        assert_eq!(draft_w, DRAFT_MAX_WIDTH + ENVELOPE_PAD as u32 * 2);
        assert!(draft_h > pill_h);
        assert!(
            draft_h
                >= (ROW_HEIGHT as f32 + DRAFT_GAP + draft_box_height(DRAFT_MAX_LINES)) as u32
        );
    }

    #[test]
    fn layout_keeps_handle_anchored_when_form_or_draft_changes() {
        let output = (1280, 800);
        let anchor = (300, 400);
        let dot = layout_overlay(anchor, output, OverlayForm::Dot, 80.0, false);
        assert_eq!(dot.form, OverlayForm::Dot);
        assert_eq!(dot.card_rect, None);
        assert_eq!(dot.anchor, anchor);
        assert_eq!(handle_center(&dot), anchor);
        let pill = layout_overlay(anchor, output, OverlayForm::Pill, 180.0, true);
        assert_eq!(pill.anchor, anchor);
        assert_eq!(handle_center(&pill), anchor);
        let pill_no_draft = layout_overlay(anchor, output, OverlayForm::Pill, 180.0, false);
        assert_eq!(pill_no_draft.anchor, anchor);
        assert_eq!(handle_center(&pill_no_draft), anchor);
        assert!(dot.surface_size != pill.surface_size);
        assert_eq!(dot.handle_rect.width, HANDLE_HIT_SIZE);
        assert_eq!(dot.handle_rect.height, HANDLE_HIT_SIZE);
    }

    #[test]
    fn animated_layout_grows_symmetrically_with_stable_anchor_and_hit_region() {
        let output = (1280, 800);
        let anchor = (640, 300);
        let row_width = 180.0;
        let layouts: Vec<OverlayLayout> = [0.0, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .map(|expansion| {
                layout_overlay_animated(
                    anchor,
                    output,
                    OverlayForm::Pill,
                    row_width,
                    true,
                    expansion,
                )
            })
            .collect();
        assert_eq!(layouts[0].handle_rect.width, HANDLE_HIT_SIZE);
        assert_eq!(layouts[4].handle_rect.width, 180);
        let widths: Vec<i32> = layouts
            .iter()
            .map(|layout| layout.handle_rect.width)
            .collect();
        assert!(widths.windows(2).all(|pair| pair[1] > pair[0]), "{widths:?}");
        let heights: Vec<i32> = layouts
            .iter()
            .map(|layout| layout.handle_rect.height)
            .collect();
        assert!(heights.windows(2).all(|pair| pair[1] >= pair[0]), "{heights:?}");
        assert_eq!(heights.first(), Some(&(HANDLE_HIT_SIZE)));
        assert_eq!(heights.last(), Some(&(ROW_HEIGHT as i32)));

        let bare_sizes: Vec<(u32, u32)> = [0.0, 0.5, 1.0]
            .into_iter()
            .map(|expansion| {
                layout_overlay_animated(
                    anchor,
                    output,
                    OverlayForm::Pill,
                    row_width,
                    false,
                    expansion,
                )
                .surface_size
            })
            .collect();
        assert!(bare_sizes.windows(2).all(|pair| pair[1].0 > pair[0].0));

        for layout in &layouts {
            assert_eq!(layout.anchor, anchor);
            assert_eq!(handle_center(layout), anchor);
            assert_eq!(layout.hit_rect, layout.handle_rect);
            assert_layout_within_output(layout);
            if let Some(card) = layout.card_rect {
                assert!(!layout
                    .hit_rect
                    .contains(((card.x + 2) as f64, (card.y + 2) as f64)));
            }
            assert!(layout
                .hit_rect
                .contains(((layout.handle_rect.x + 1) as f64, (layout.handle_rect.y + 1) as f64)));
        }
    }

    #[test]
    fn closing_draft_keeps_card_geometry_after_form_collapses_to_dot() {
        let output = (1280, 800);
        let anchor = (400, 300);
        let row_width = 180.0;
        assert!(draft_card_reserved(true, OverlayForm::Pill, false));
        assert!(draft_card_reserved(true, OverlayForm::Dot, true));
        assert!(!draft_card_reserved(true, OverlayForm::Dot, false));
        assert!(!draft_card_reserved(false, OverlayForm::Pill, true));

        let closing = layout_overlay_animated(
            anchor,
            output,
            OverlayForm::Dot,
            row_width,
            true,
            0.0,
        );
        assert_eq!(closing.form, OverlayForm::Dot);
        assert_eq!(closing.handle_rect.width, HANDLE_HIT_SIZE);
        assert_eq!(closing.hit_rect, closing.handle_rect);
        assert_layout_within_output(&closing);
        assert!(closing.card_rect.is_some());

        let closed = layout_overlay_animated(
            anchor,
            output,
            OverlayForm::Dot,
            row_width,
            false,
            0.0,
        );
        assert_eq!(closed.card_rect, None);
    }

    #[test]
    fn state_dot_and_label_share_row_offset_without_overlap_at_midpoint() {
        let fonts = OverlayFonts::load().unwrap();
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "a".repeat(40),
            "input_level": 0.5,
            "display": {}
        }));
        let items = parse_overlay_items(&["state".to_string(), "tag".to_string()]).items;
        let panel = build_panel(&snapshot, &items);
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let output = (1280, 800);
        let anchor = (640, 300);
        let expansion = 0.5;
        let layout = layout_overlay_animated(
            anchor,
            output,
            OverlayForm::Pill,
            row_width,
            false,
            expansion,
        );
        let pill_x = layout.handle_rect.x as f32;
        let handle_center_x = pill_x + layout.handle_rect.width as f32 / 2.0;
        let slot = inline_state_slot_center(&fonts.ui, &panel.items, pill_x).unwrap();
        let offset = animated_row_offset(expansion, handle_center_x, Some(slot));
        let state_start = pill_x + SIDE_PADDING + offset;
        let state_text = match &panel.items[0] {
            InlineItem::State { text, .. } => text.as_str(),
            other => panic!("expected state item, got {other:?}"),
        };
        let state_text_end = state_start
            + DOT_DIAMETER
            + DOT_TEXT_GAP
            + text_width(&fonts.ui, state_text, HEADLINE_FONT_PX);
        let state_width = inline_item_width(&fonts.ui, &panel.items[0]);
        let next_start = state_start + state_width + INLINE_GAP;
        assert!(state_text_end < next_start, "state text overlaps next item");
        assert!(
            (next_start - state_text_end - INLINE_GAP).abs() < 0.01,
            "row slot gap changed: {next_start} - {state_text_end}"
        );

        let centers: Vec<f32> = [0.0, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .map(|t| {
                let offset = animated_row_offset(t, handle_center_x, Some(slot));
                slot + offset
            })
            .collect();
        assert_eq!(centers[0], handle_center_x);
        assert_eq!(*centers.last().unwrap(), slot);
        assert!(
            centers.windows(2).all(|pair| pair[1] < pair[0]),
            "dot centres should move monotonically left: {centers:?}"
        );
    }

    #[test]
    fn layout_defaults_top_centre_and_clamps_handle_to_output() {
        let output = (1000, 600);
        let handle = (120, 28);
        let default = clamp_anchor(default_anchor(output, handle), handle, output);
        assert_eq!(
            default,
            (output.0 / 2, OVERLAY_TOP_MARGIN as i32 + handle.1 / 2)
        );

        let clamped = clamp_anchor((-40, -10), handle, output);
        assert_eq!(clamped, (handle.0 / 2, handle.1 / 2));
        let clamped = clamp_anchor((950, 590), handle, output);
        assert_eq!(
            clamped,
            (output.0 - handle.0 / 2, output.1 - handle.1 / 2)
        );

        let layout = layout_overlay((-40, -10), output, OverlayForm::Pill, 120.0, false);
        assert_eq!(layout.anchor, (handle.0 / 2, handle.1 / 2));
        assert_eq!(
            (
                layout.surface_pos.0 + layout.handle_rect.x,
                layout.surface_pos.1 + layout.handle_rect.y,
            ),
            (0, 0)
        );
    }

    #[test]
    fn draft_placement_uses_available_space_above_or_below() {
        let handle = (40, 28);
        let output = (800, 600);
        let card_height = 140;
        assert_eq!(
            draft_placement((100, 300), handle, card_height, output),
            DraftPlacement::Below
        );
        assert_eq!(
            draft_placement((100, 500), handle, card_height, output),
            DraftPlacement::Above
        );
        // Near neither edge: prefer below when both fit, above when below does not.
        assert_eq!(
            draft_placement((100, 180), handle, card_height, output),
            DraftPlacement::Below
        );
        assert_eq!(
            draft_placement((100, 430), handle, card_height, output),
            DraftPlacement::Above
        );
        let below = layout_overlay((100, 300), output, OverlayForm::Pill, 40.0, true);
        assert_eq!(below.placement, DraftPlacement::Below);
        let above = layout_overlay((100, 500), output, OverlayForm::Pill, 40.0, true);
        assert_eq!(above.placement, DraftPlacement::Above);
        assert!(above.card_rect.unwrap().y < above.handle_rect.y);
        assert!(below.card_rect.unwrap().y > below.handle_rect.y);
    }

    #[test]
    fn draft_card_clamps_horizontally_near_output_edges() {
        let output = (1280, 800);
        let row_width = 180.0;
        let left_anchor = (90, 200);
        let left = layout_overlay(left_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(left.anchor, left_anchor);
        assert_layout_within_output(&left);
        let left_card = left.card_rect.unwrap();
        assert_eq!(left.surface_pos.0 + left_card.x, 0);
        assert_eq!(left.hit_rect, left.handle_rect);

        let right_anchor = (1280 - 90, 200);
        let right = layout_overlay(right_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(right.anchor, right_anchor);
        assert_layout_within_output(&right);
        let right_card = right.card_rect.unwrap();
        assert_eq!(
            right.surface_pos.0 + right_card.x + right_card.width,
            1280
        );
        assert_eq!(right.hit_rect, right.handle_rect);

        // With room on both sides the card stays centred on the handle.
        let center = layout_overlay((550, 200), output, OverlayForm::Pill, row_width, true);
        assert_layout_within_output(&center);
        let center_card = center.card_rect.unwrap();
        let card_center = center.surface_pos.0 + center_card.x + center_card.width / 2;
        let handle_center = center.anchor.0;
        assert!((card_center - handle_center).abs() <= 1);
    }

    #[test]
    fn draft_card_clamps_vertically_when_neither_side_fits() {
        let output = (800, 130);
        let row_width = 180.0;

        // Near the top: more space below, capped to that side instead of overlapping.
        let below_anchor = (200, 14);
        let below = layout_overlay(below_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(below.placement, DraftPlacement::Below);
        assert_eq!(below.anchor, below_anchor);
        assert_layout_within_output(&below);
        let card = below.card_rect.unwrap();
        let card_top = below.surface_pos.1 + card.y;
        let card_bottom = card_top + card.height;
        let handle_bottom =
            below.surface_pos.1 + below.handle_rect.y + below.handle_rect.height;
        assert_eq!(card_top, handle_bottom + DRAFT_GAP.ceil() as i32);
        assert_eq!(card_bottom, 130);
        assert!(card_top >= handle_bottom, "card overlaps handle: {below:?}");

        // Near the bottom: more space above, capped to that side.
        let above_anchor = (200, 102);
        let above = layout_overlay(above_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(above.placement, DraftPlacement::Above);
        assert_eq!(above.anchor, above_anchor);
        assert_layout_within_output(&above);
        let card = above.card_rect.unwrap();
        let card_top = above.surface_pos.1 + card.y;
        let card_bottom = card_top + card.height;
        assert_eq!(card_top, 0);
        let handle_top = above.surface_pos.1 + above.handle_rect.y;
        assert!(card_bottom < handle_top, "card overlaps handle: {above:?}");
        assert_eq!(above.hit_rect, above.handle_rect);

        // Too little room on either side: hide the card instead of overlapping.
        let short = layout_overlay((200, 0), (800, 50), OverlayForm::Pill, row_width, true);
        assert_eq!(short.card_rect, None);
        assert_layout_within_output(&short);
        assert_eq!(short.hit_rect, short.handle_rect);
    }

    #[test]
    fn saved_anchor_survives_until_entered_output_is_known() {
        let saved = (2000, 900);
        let handle = (180, 28);
        let first_output = (1280, 800);
        let initial = resolve_anchor(Some(saved), handle, first_output);
        assert_eq!(initial, (1280 - 90, 800 - 14));

        let entered_output = (2560, 1440);
        let actual = resolve_anchor(Some(saved), handle, entered_output);
        assert_eq!(actual, saved);
        assert_eq!(
            resolve_anchor(Some(saved), handle, first_output),
            initial
        );
        assert_eq!(resolve_anchor(Some(saved), handle, entered_output), saved);
    }

    #[test]
    fn selected_entered_output_drives_geometry() {
        let entered = Some((1280, 800));
        let first_output = Some((2560, 1440));
        assert_eq!(resolve_output_size(entered, first_output), (1280, 800));
        assert_eq!(
            resolve_output_size(Some((0, 0)), first_output),
            (2560, 1440)
        );
        assert_eq!(resolve_output_size(None, None), FALLBACK_OUTPUT_SIZE);

        let output_size = resolve_output_size(entered, first_output);
        let layout = layout_overlay(
            (1200, 300),
            output_size,
            OverlayForm::Pill,
            180.0,
            true,
        );
        assert_eq!(layout.output_size, (1280, 800));
        assert_eq!(layout.anchor, (1280 - 90, 300));
        assert_layout_within_output(&layout);
    }

    #[test]
    fn input_region_covers_only_the_handle() {
        let pill = layout_overlay((200, 200), (1200, 800), OverlayForm::Pill, 180.0, true);
        assert_eq!(pill.hit_rect, pill.handle_rect);
        let card = pill.card_rect.unwrap();
        assert!(!pill
            .hit_rect
            .contains(((card.x + 2) as f64, (card.y + 2) as f64)));
        assert!(!pill.hit_rect.contains((0.0, 0.0)));
        assert!(pill
            .hit_rect
            .contains(((pill.handle_rect.x + 2) as f64, (pill.handle_rect.y + 2) as f64)));

        let dot = layout_overlay((200, 200), (1200, 800), OverlayForm::Dot, 180.0, true);
        assert_eq!(dot.hit_rect, dot.handle_rect);
        assert_eq!((dot.hit_rect.width, dot.hit_rect.height), (24, 24));
        assert!(!dot.hit_rect.contains((0.0, 0.0)));
    }
