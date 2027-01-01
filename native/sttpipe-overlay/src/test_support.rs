use crate::layout::{layout_overlay, OverlayLayout};
use crate::model::OverlayForm;

pub(crate) fn test_layout(row_width: f32, reserve_card: bool) -> OverlayLayout {
    layout_overlay(
        (100, 100),
        (4000, 4000),
        OverlayForm::Pill,
        row_width,
        reserve_card,
    )
}
